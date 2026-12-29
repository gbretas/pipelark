use anyhow::{Context, Result, ensure};
use serde_json::Value;
use std::{env, path::Path, process::Stdio, time::Duration};

use tokio::{io::AsyncWriteExt, process::Command};

pub fn record(root: &Path, event: Value) -> Result<()> {
    if env::var_os("PIPELARK_PG_SERVICE").is_none() {
        return crate::history::record(root, event);
    }
    // Trace also records the terminal event synchronously from Drop.
    tokio::task::block_in_place(|| {
        tokio::runtime::Handle::current().block_on(query(root, Some(event)))
    })
    .map(|_| ())
}

pub async fn recent(root: &Path) -> Result<Value> {
    if env::var_os("PIPELARK_PG_SERVICE").is_none() {
        return crate::history::recent(root);
    }
    Ok(serde_json::json!({"events":query(root,None).await?}))
}

async fn query(root: &Path, event: Option<Value>) -> Result<Value> {
    tokio::time::timeout(Duration::from_secs(7), query_postgres(root, event))
        .await
        .context("PostgreSQL history operation timed out after 7s")?
}

async fn query_postgres(root: &Path, event: Option<Value>) -> Result<Value> {
    let service = env::var("PIPELARK_PG_SERVICE")?;
    ensure!(!service.is_empty(), "Missing PostgreSQL service name");
    let project = env::var("PIPELARK_PROJECT_ID").unwrap_or_else(|_| root.display().to_string());
    let mut cmd = Command::new("psql");
    cmd.kill_on_drop(true)
        .args([
            "-X",
            "-qAtw",
            "-v",
            "ON_ERROR_STOP=1",
            "-v",
            &format!("project={project}"),
        ])
        .env("PGSERVICE", service)
        .env("PGCONNECT_TIMEOUT", "3")
        .env(
            "PGOPTIONS",
            "-c statement_timeout=3000 -c lock_timeout=1000",
        )
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    let sql = if let Some(value) = event {
        cmd.args(["-v", &format!("event={value}")]);
        "INSERT INTO public.pipelark_events(project,event) VALUES (:'project',:'event'::jsonb);"
    } else {
        "SELECT coalesce(jsonb_agg(event ORDER BY id DESC),'[]'::jsonb) FROM
        (SELECT event,id FROM public.pipelark_events WHERE project=:'project' ORDER BY id DESC LIMIT 50) AS recent;"
    };
    let mut child = cmd.spawn().context("Install the PostgreSQL psql client")?;
    child
        .stdin
        .take()
        .context("Missing psql input")?
        .write_all(sql.as_bytes())
        .await?;
    let output = child.wait_with_output().await?;
    ensure!(
        output.status.success(),
        "Check PostgreSQL service, schema and permissions"
    );
    if output.stdout.is_empty() {
        Ok(Value::Null)
    } else {
        Ok(serde_json::from_slice(&output.stdout)?)
    }
}
