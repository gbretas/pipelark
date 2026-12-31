use anyhow::{Context, Result, bail, ensure};
use serde_json::Value;
use std::{env, path::Path, process::Stdio, time::Duration};

use tokio::{io::AsyncWriteExt, process::Command};

const DEFAULT_LIMIT: usize = 50;

fn event_limit(name: &str) -> Result<Option<usize>> {
    env::var_os(name)
        .map(|value| {
            value
                .to_str()
                .and_then(|s| s.parse::<usize>().ok())
                .filter(|n| (1..=100_000).contains(n))
                .with_context(|| format!("{name} must be 1 to 100000"))
        })
        .transpose()
}

pub fn validate_retention() -> Result<()> {
    let name = if env::var_os("PIPELARK_PG_SERVICE").is_some() {
        "PIPELARK_PG_HISTORY_MAX_EVENTS"
    } else {
        "PIPELARK_HISTORY_MAX_EVENTS"
    };
    event_limit(name)?;
    Ok(())
}

pub async fn verify_restore(root: &Path) -> Result<()> {
    let Some(partition) = env::var_os("PIPELARK_PG_REQUIRED_PARTITION") else {
        return Ok(());
    };
    ensure!(
        partition
            .to_str()
            .is_some_and(|s| !s.trim().is_empty() && s.len() <= 256)
            && env::var_os("PIPELARK_PG_SERVICE").is_some(),
        "Set PIPELARK_PG_SERVICE and a nonempty PIPELARK_PG_REQUIRED_PARTITION"
    );
    let sql = "SELECT to_json(EXISTS (
        SELECT 1 FROM public.pipelark_events
        WHERE project=:'project' AND event->>'partition'=:'required_partition'
        AND event->>'state' IN ('completed','failed','cancelled')
    ));";
    ensure!(
        query(root, sql, None, &[]).await? == true,
        "Required terminal event missing from PostgreSQL history. Check the restored project in recovery mode."
    );
    Ok(())
}

pub fn record(root: &Path, event: Value) -> Result<()> {
    if env::var_os("PIPELARK_PG_SERVICE").is_none() {
        let max_events = event_limit("PIPELARK_HISTORY_MAX_EVENTS")?.unwrap_or(1000);
        return tokio::task::block_in_place(|| crate::history::record(root, event, max_events));
    }
    // The terminal event prunes, so cleanup never delays a run's start.
    let max_events =
        event_limit("PIPELARK_PG_HISTORY_MAX_EVENTS")?.filter(|_| event["state"] != "running");
    // Trace also records the terminal event synchronously from Drop.
    tokio::task::block_in_place(|| {
        tokio::runtime::Handle::current().block_on(async {
            let insert = "INSERT INTO public.pipelark_events(project,event) VALUES (:'project',:'event'::jsonb);";
            query(root, insert, Some(&event), &[]).await?;
            // The event is committed. A cleanup failure must not report it as unconfirmed.
            if let Some(max_events) = max_events
                && let Err(error) = prune(root, max_events).await
            {
                eprintln!("Run event recorded. Older PostgreSQL history was not pruned: {error}");
            }
            Ok(())
        })
    })
}

async fn prune(root: &Path, max_events: usize) -> Result<()> {
    // Serialize cleanup per project so concurrent writers see each other's events.
    let sql = format!(
        "BEGIN;
        SELECT pg_advisory_xact_lock(hashtextextended(:'project', 0));
        DELETE FROM public.pipelark_events
        WHERE project=:'project' AND id <= (
            SELECT id FROM public.pipelark_events
            WHERE project=:'project' ORDER BY id DESC LIMIT 1 OFFSET {max_events}
        );
        COMMIT;
        SELECT 'null'::jsonb;"
    );
    query(root, &sql, None, &[]).await?;
    Ok(())
}

pub type LatestMinutes = std::collections::HashMap<String, i64>;

pub async fn latest_minutes_since(root: &Path, first: i64) -> Result<LatestMinutes> {
    if env::var_os("PIPELARK_PG_SERVICE").is_none() {
        return crate::history::latest_minutes_since(root, first);
    }
    let sql = format!(
        "SELECT coalesce(jsonb_object_agg(pipeline, latest), '{{}}'::jsonb) FROM (
            SELECT event->>'pipeline' AS pipeline, max((event->>'scheduled_minute')::bigint) AS latest
            FROM public.pipelark_events WHERE project=:'project'
            AND (event->>'scheduled_minute')::bigint >= {first}
            GROUP BY event->>'pipeline'
         ) AS scheduled;"
    );
    Ok(serde_json::from_value(query(root, &sql, None, &[]).await?)?)
}

pub async fn recent(root: &Path) -> Result<Value> {
    read(root, DEFAULT_LIMIT, None).await
}

/// Newest events of the given pipelines only. An empty list returns no events.
pub async fn recent_for(root: &Path, pipelines: &[String]) -> Result<Value> {
    if pipelines.is_empty() {
        return Ok(serde_json::json!({"events":[]}));
    }
    if env::var_os("PIPELARK_PG_SERVICE").is_none() {
        return crate::history::recent_for(root, DEFAULT_LIMIT, pipelines);
    }
    // Literal values let the planner use pipeline statistics, unlike an array built at run time.
    let names: Vec<_> = (0..pipelines.len())
        .map(|i| format!("pipeline_{i}"))
        .collect();
    let list: Vec<_> = names.iter().map(|name| format!(":'{name}'")).collect();
    let vars: Vec<_> = names
        .iter()
        .map(String::as_str)
        .zip(pipelines.iter().map(String::as_str))
        .collect();
    read_postgres(
        root,
        DEFAULT_LIMIT,
        &format!("AND event->>'pipeline' IN ({})", list.join(",")),
        &vars,
    )
    .await
}

pub async fn cli_history(root: &Path) -> Result<Value> {
    let limit = event_limit("PIPELARK_HISTORY_LIMIT")?.unwrap_or(DEFAULT_LIMIT);
    read(root, limit, None).await
}

pub async fn scheduled_history(root: &Path, pipeline: &str, minute: i64) -> Result<Value> {
    read(root, DEFAULT_LIMIT, Some((pipeline, minute))).await
}

async fn read(root: &Path, limit: usize, slot: Option<(&str, i64)>) -> Result<Value> {
    if env::var_os("PIPELARK_PG_SERVICE").is_none() {
        return crate::history::recent(root, limit, slot);
    }
    let Some((pipeline, minute)) = slot else {
        return read_postgres(root, limit, "", &[]).await;
    };
    read_postgres(
        root,
        limit,
        "AND event->>'pipeline' = :'pipeline' AND (event->>'scheduled_minute')::bigint = :'minute'::bigint",
        &[("pipeline", pipeline), ("minute", &minute.to_string())],
    )
    .await
}

async fn read_postgres(
    root: &Path,
    limit: usize,
    predicate: &str,
    vars: &[(&str, &str)],
) -> Result<Value> {
    let sql = format!(
        "SELECT coalesce(jsonb_agg(event ORDER BY id DESC),'[]'::jsonb) FROM (
            SELECT event,id FROM public.pipelark_events
            WHERE project=:'project' {predicate} ORDER BY id DESC LIMIT {limit}
        ) AS recent;"
    );
    let mut result = serde_json::json!({});
    result["events"] = query(root, &sql, None, vars).await?;
    Ok(result)
}

async fn query(
    root: &Path,
    sql: &str,
    event: Option<&Value>,
    vars: &[(&str, &str)],
) -> Result<Value> {
    tokio::time::timeout(
        Duration::from_secs(7),
        query_postgres(root, sql, event, vars),
    )
    .await
    .context("PostgreSQL history operation timed out after 7s")?
}

async fn query_postgres(
    root: &Path,
    sql: &str,
    event: Option<&Value>,
    vars: &[(&str, &str)],
) -> Result<Value> {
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
    if let Ok(partition) = env::var("PIPELARK_PG_REQUIRED_PARTITION") {
        cmd.args(["-v", &format!("required_partition={partition}")]);
    }
    for (name, value) in vars {
        cmd.args(["-v", &format!("{name}={value}")]);
    }
    if let Some(value) = event {
        cmd.args(["-v", &format!("event={value}")]);
    }
    let mut child = cmd.spawn().context("Install the PostgreSQL psql client")?;
    child
        .stdin
        .take()
        .context("Missing psql input")?
        .write_all(sql.as_bytes())
        .await?;
    let output = child.wait_with_output().await?;
    // psql stderr can name private hosts, so report only its documented exit codes.
    match output.status.code() {
        Some(0) => {}
        Some(2) => bail!(
            "PostgreSQL connection failed or was lost. Check the libpq service, password file and network"
        ),
        Some(3) => bail!(
            "PostgreSQL rejected the history operation. Check events.sql, grants, locks and whether the server is read-only"
        ),
        _ => bail!("psql stopped unexpectedly. Check the PostgreSQL client and service"),
    }
    if event.is_some() {
        Ok(Value::Null)
    } else {
        Ok(serde_json::from_slice(&output.stdout)?)
    }
}
