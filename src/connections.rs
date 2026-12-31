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

// Fixed text only. Driver messages can contain hosts, users and paths.
fn failure_hint(code: Option<i32>) -> &'static str {
    match code {
        Some(10) => {
            "Could not read the secret. Check its reference, file permissions and the route to its provider."
        }
        Some(11) => {
            "The connection settings are missing or invalid. Check the variable named by this alias and any SQL proxy entry."
        }
        Some(12) => {
            "The database hostname did not resolve. Check the name, private DNS zone and forwarding rules."
        }
        Some(13) => {
            "No answer in time or no route. Check the DNS resolver, routes in both directions, firewall rules for the port and any proxy upstream."
        }
        Some(14) => {
            "The address refused the connection. Check the port and that the database or proxy is listening on that address."
        }
        Some(15) => {
            "TLS failed. Check the CA file, that the certificate covers this hostname and that the server accepts TLS."
        }
        Some(16) => {
            "The server answered but refused the session. Check the user, password, database, server access rules and connection limit."
        }
        Some(17) => {
            "The session opened, but the test query failed. Check the server and any proxy upstream."
        }
        _ => "Verify the secret reference, DNS, route, TLS and database permissions.",
    }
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
import errno, re, socket, ssl, threading, time
SECRET, SETTINGS, DNS, UNREACHABLE, REFUSED, TLS, LOGIN, QUERY = range(10, 18)

def _check_failure(error):
    if getattr(error, 'pipelark_sql_stage', None) != 'connect':
        return QUERY
    # PyMySQL keeps the socket error. libpq reports only text, so drop quoted names.
    wrapped = getattr(error, 'original_exception', None)
    cause = wrapped or error
    code = error.args[0] if error.args else None
    text = '' if wrapped else re.sub(r'"[^"]*"', '', str(error)).lower()
    if isinstance(cause, ssl.SSLError) or code in (2026, 3159):
        return TLS
    if 'fatal:' in text or 'no password supplied' in text or (type(code) is int and code // 1000 in (1, 3, 4)):
        return LOGIN
    if 'ssl' in text or 'certificate' in text or (not wrapped and isinstance(error, (FileNotFoundError, PermissionError))):
        return TLS
    if isinstance(cause, socket.gaierror) or 'could not translate host name' in text or 'failed to resolve host' in text:
        return DNS
    if isinstance(cause, ConnectionRefusedError) or 'connection refused' in text:
        return REFUSED
    if (isinstance(cause, TimeoutError) or getattr(cause, 'errno', None) in (errno.EHOSTUNREACH, errno.ENETUNREACH)
            or any(part in text for part in ('timeout expired', 'timed out', 'no route to host', 'network is unreachable'))):
        return UNREACHABLE
    return SETTINGS if type(error).__name__ == 'ProgrammingError' else 1

# Dropped packets can outlast the driver timeout. Report the stalled step before the controller deadline.
stalled = SECRET
watchdog = threading.Timer(12, lambda: os._exit(stalled))
watchdog.daemon = True
watchdog.start()
try:
    name = _sql_registry(os.environ['PIPELARK_CONNECTIONS'])[sys.argv[1]]['env']
    load_secret_files(only=name)
except (Exception, SystemExit):
    raise SystemExit(SECRET)
try:
    driver,value,_,_ = _sql_connection({'configuration':{'connection':sys.argv[1]}})
    if driver not in ('mysql','postgresql'):
        raise SystemExit(1)
    query = _sql_runner(driver,value,'SELECT 1 AS probe')
except ImportError:
    raise SystemExit(2)
except Exception:
    raise SystemExit(SETTINGS)
stalled = UNREACHABLE
begin = time.perf_counter_ns()
try:
    rows = query({})
except Exception as error:
    raise SystemExit(_check_failure(error))
elapsed = (time.perf_counter_ns()-begin)//1000
watchdog.cancel()
if rows != [{'probe':1}]:
    raise SystemExit(QUERY)
print(elapsed)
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
        "Connection check failed. {}",
        failure_hint(output.status.code())
    );
    let micros = String::from_utf8_lossy(&output.stdout)
        .trim()
        .parse::<u64>()
        .context("Unexpected response from the connection check")?;
    Ok(
        json!({"scope":"controller","alias":alias,"driver":entry.driver,"ok":true,"connect_and_query_ms":micros as f64/1000.0}),
    )
}
