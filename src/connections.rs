use crate::Project;
use anyhow::{Context, Result, ensure};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{collections::BTreeMap, env, process::Stdio, time::Duration};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Alias {
    driver: String,
    env: String,
    reuse: Option<bool>,
    require_existing: Option<bool>,
}

fn registry() -> Result<BTreeMap<String, Alias>> {
    let raw = env::var("PIPELARK_CONNECTIONS").unwrap_or_else(|_| "{}".into());
    let entries: BTreeMap<String, Alias> =
        serde_json::from_str(&raw).context("Check PIPELARK_CONNECTIONS")?;
    for (name, entry) in &entries {
        ensure!(
            entry.require_existing.is_none() || entry.driver == "sqlite",
            "require_existing applies only to SQLite"
        );
        ensure!(
            !name.is_empty()
                && name
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"_-".contains(&b))
                && !entry.env.is_empty()
                && matches!(
                    entry.driver.as_str(),
                    "mysql" | "postgresql" | "sqlite" | "sqlalchemy" | "bigquery"
                ),
            "Expected a valid connection alias, driver and environment reference"
        );
    }
    Ok(entries)
}

pub fn list() -> Result<Value> {
    let entries = registry()?;
    let aliases: Vec<_> = entries
        .iter()
        .map(|(name, s)| {
            let mut item = json!({
                "name":name,"driver":s.driver,"reuse":s.reuse.unwrap_or(false),
                "can_check":matches!(s.driver.as_str(),"mysql"|"postgresql")
            });
            if s.driver == "sqlite" {
                item["require_existing"] = json!(s.require_existing.unwrap_or(false));
            }
            item
        })
        .collect();
    Ok(json!({"scope":"controller","connections":aliases}))
}

// Use the same drivers and secret references as native execution. No client SQL.
pub async fn check(project: &Project, alias: &str) -> Result<Value> {
    static LIMIT: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(2);
    let _permit = LIMIT.try_acquire().context("Connection checks are busy")?;
    let entries = registry()?;
    let entry = entries.get(alias).context("Unknown connection alias")?;
    ensure!(
        matches!(entry.driver.as_str(), "mysql" | "postgresql"),
        "Choose a PostgreSQL or MySQL alias"
    );
    let script = concat!(
        "__name__ = 'connection_check'\n",
        include_str!("../secret_files.py"),
        "\n",
        include_str!("../sql_blocks.py"),
        r#"
import time
load_secret_files(only=_sql_registry(os.environ['PIPELARK_CONNECTIONS'])[sys.argv[1]]['env'])
driver,value,_,_ = _sql_connection({'configuration':{'connection':sys.argv[1]}})
if driver not in ('mysql','postgresql'):
    raise SystemExit(1)
try:
    query = _sql_runner(driver,value,'SELECT 1 AS probe')
except ImportError:
    raise SystemExit(2)
begin = time.perf_counter_ns()
if query({}) != [{'probe':1}]:
    raise SystemExit(1)
print((time.perf_counter_ns()-begin)//1000)
"#
    );
    let mut cmd = project.python();
    cmd.args(["-I", "-c", script, alias])
        .current_dir("/")
        .stdin(Stdio::null())
        .stderr(Stdio::null());
    for key in [
        "PIPELARK_ACCESS_FILE",
        "PIPELARK_INTERNAL_TOKEN",
        "PIPELARK_TOKEN_FILE",
        "PIPELARK_SMTP_PASSWORD_FILE",
        "PIPELARK_SMTP_CA_FILE",
        "PIPELARK_TWILIO_TOKEN_FILE",
        "PIPELARK_SSH_HOME",
    ] {
        cmd.env_remove(key);
    }
    let output = tokio::time::timeout(Duration::from_secs(15), cmd.output())
        .await
        .context("Connection check timed out after 15 seconds")??;
    ensure!(
        output.status.code() != Some(2),
        "Install the database driver in PIPELARK_PYTHON"
    );
    ensure!(
        output.status.success(),
        "Connection check failed. Verify the secret reference, DNS, route, TLS and database permissions."
    );
    let micros = String::from_utf8_lossy(&output.stdout)
        .trim()
        .parse::<u64>()
        .context("Unexpected response from the connection check")?;
    Ok(
        json!({"scope":"controller","alias":alias,"driver":entry.driver,"ok":true,"connect_and_query_ms":micros as f64/1000.0}),
    )
}
