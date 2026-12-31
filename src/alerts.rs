use crate::{Project, runs::Runs};
use anyhow::{Result, ensure};
use axum::{
    Json,
    extract::State,
    http::StatusCode,
    response::{IntoResponse, Response},
};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::{
    collections::BTreeMap,
    env, fs,
    path::{Path, PathBuf},
    process::Stdio,
    sync::Mutex,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};
use tokio::io::AsyncWriteExt;

// A schedule can expire every minute. Keep that from flooding SMS and the shared queue.
const EXPIRED_INTERVAL: Duration = Duration::from_secs(6 * 60 * 60);

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Smtp {
    host: String,
    port: u16,
    tls: String,
    user: String,
    from: String,
    to: String,
}
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Sms {
    account_sid: String,
    from: String,
    to: String,
}
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Config {
    #[serde(default)]
    notify_cancelled: bool,
    stall_seconds: u64,
    smtp: Option<Smtp>,
    sms: Option<Sms>,
}
fn file(root: &Path) -> Result<Option<(PathBuf, Config)>> {
    let Some(path) = env::var_os("PIPELARK_ALERTS_FILE").map(PathBuf::from) else {
        return Ok(None);
    };
    ensure!(
        path.is_absolute() && path.symlink_metadata()?.is_file(),
        "Invalid alerts file"
    );
    let path = path.canonicalize()?;
    ensure!(
        !path.starts_with(root.canonicalize()?)
            && !path.ancestors().any(|p| p.join(".git").exists()),
        "Choose a private alerts file outside the workspace"
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        ensure!(
            path.metadata()?.permissions().mode() & 0o077 == 0,
            "Expected mode 0600"
        );
    }
    let config: Config = serde_json::from_slice(&fs::read(&path)?)?;
    ensure!(
        (1..=604800).contains(&config.stall_seconds),
        "Invalid stall threshold"
    );
    Ok(Some((path, config)))
}
pub fn threshold(root: &Path) -> u64 {
    file(root)
        .ok()
        .flatten()
        .map_or(900, |(_, c)| c.stall_seconds)
}
pub async fn settings(State((p, _)): State<(Project, Runs)>) -> Response {
    if env::var_os("PIPELARK_ACCESS_FILE").is_some() {
        return StatusCode::FORBIDDEN.into_response();
    }
    match file(&p.workspace) {
        Ok(Some((_, c))) => {
            let queue = crate::outbox::status(&p, &target(&c)).ok();
            Json(json!({"enabled":true,"config":{"stall_seconds":c.stall_seconds,"notify_cancelled":c.notify_cancelled,"smtp":c.smtp.map(|s|json!({"to":s.to})),"sms":c.sms.map(|s|json!({"to":s.to}))},
          "queue":queue,
          "smtp_secret":env::var_os("PIPELARK_SMTP_PASSWORD_FILE").is_some(),
          "sms_secret":env::var_os("PIPELARK_TWILIO_TOKEN_FILE").is_some()}))
        .into_response()
        }
        Ok(None) => Json(json!({"enabled":false})).into_response(),
        Err(_) => (
            StatusCode::UNPROCESSABLE_ENTITY,
            "Check PIPELARK_ALERTS_FILE, permissions and JSON.",
        )
            .into_response(),
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Update {
    notify_cancelled: Option<bool>,
    stall_seconds: u64,
    email: Option<String>,
    phone: Option<String>,
}
pub async fn save(State((p, _)): State<(Project, Runs)>, Json(update): Json<Update>) -> StatusCode {
    if env::var_os("PIPELARK_ACCESS_FILE").is_some() {
        return StatusCode::FORBIDDEN;
    }
    let Ok(Some((path, mut config))) = file(&p.workspace) else {
        return StatusCode::FORBIDDEN;
    };
    if !(1..=604800).contains(&update.stall_seconds) {
        return StatusCode::UNPROCESSABLE_ENTITY;
    }
    config.stall_seconds = update.stall_seconds;
    if let Some(enabled) = update.notify_cancelled {
        config.notify_cancelled = enabled;
    }
    if let Some(smtp) = config.smtp.as_mut() {
        let Some(to) = update.email.filter(|v| {
            v.len() <= 254
                && v.split('@').count() == 2
                && v.split('@').all(|part| !part.is_empty())
                && v.bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b".-_+@".contains(&b))
        }) else {
            return StatusCode::UNPROCESSABLE_ENTITY;
        };
        smtp.to = to;
    }
    if let Some(sms) = config.sms.as_mut() {
        let Some(to) = update.phone.filter(|v| {
            (9..=16).contains(&v.len())
                && v.starts_with('+')
                && !v.starts_with("+0")
                && v[1..].bytes().all(|b| b.is_ascii_digit())
        }) else {
            return StatusCode::UNPROCESSABLE_ENTITY;
        };
        sms.to = to;
    }
    let write = || -> Result<()> {
        let tmp = tempfile::NamedTempFile::new_in(path.parent().unwrap())?;
        serde_json::to_writer_pretty(tmp.as_file(), &config)?;
        tmp.as_file().sync_all()?;
        tmp.persist(&path)?;
        Ok(())
    };
    if write().is_ok() {
        StatusCode::NO_CONTENT
    } else {
        StatusCode::SERVICE_UNAVAILABLE
    }
}

/// Returns true once the alert is saved in the delivery queue.
pub fn send(
    p: &Project,
    id: &str,
    partition: &str,
    state: &str,
    block: Option<&str>,
    quality_failed: bool,
) -> bool {
    let config = match file(&p.workspace) {
        Ok(Some((_, c))) if c.smtp.is_some() || c.sms.is_some() => c,
        Err(_) => {
            eprintln!("Invalid alert configuration. Check PIPELARK_ALERTS_FILE.");
            return false;
        }
        _ => return false,
    };
    if state == "cancelled" && !config.notify_cancelled {
        return false;
    }
    // Delivery can lag behind retries or a restart, so the message carries its own time.
    let recorded_at = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs();
    let event = json!({"pipeline":id,"partition":partition,"state":state,"block":block,"quality_failed":quality_failed,"stall_seconds":config.stall_seconds,"recorded_at":recorded_at});
    let channels = u8::from(config.smtp.is_some()) | (u8::from(config.sms.is_some()) << 1);
    let queued = crate::outbox::enqueue(p, event, target(&config), channels).is_ok();
    if !queued {
        eprintln!("Alert was not queued. Check storage, permissions and the 1000 alert limit.");
    }
    queued
}

/// Queues one notice that a scheduled minute is waiting after a failed preflight check.
/// Callers deduplicate per incident.
pub fn preflight(p: &Project, id: &str) {
    // No run exists yet, so the partition is a fixed label.
    send(p, id, "not_started", "preflight", None, false);
}

/// Queues a notice that a scheduled minute was refused at admission and skipped.
/// Callers deduplicate per incident. Returns true once the notice is queued.
pub fn rejected(p: &Project, id: &str) -> bool {
    send(p, id, "not_started", "rejected", None, false)
}

/// Queues a notice that scheduled minutes left the queue without starting.
/// Call after saving the schedule state. Repeats per pipeline are limited here.
pub fn expired(p: &Project, id: &str) {
    static SENT: Mutex<BTreeMap<String, Instant>> = Mutex::new(BTreeMap::new());
    let mut sent = SENT.lock().unwrap();
    if sent
        .get(id)
        .is_some_and(|at| at.elapsed() < EXPIRED_INTERVAL)
    {
        return;
    }
    // A notice that was not queued must not silence the next one.
    if send(p, id, "not_started", "expired", None, false) {
        sent.insert(id.to_owned(), Instant::now());
    }
}

/// Queues a notice that a backfill stopped before confirming its next run.
/// Callers skip requested stops and runs that already started, which alert on their own.
pub fn backfill_stopped(p: &Project, id: &str) {
    send(p, id, "not_started", "backfill_stopped", None, false);
}

/// Queues a notice that scheduled starts are on hold until an operator reviews the last one.
/// Callers send it once per hold found at startup and skip runs that are still active.
pub fn held(p: &Project, id: &str) -> bool {
    // The start is unconfirmed, so do not claim that it never ran.
    send(p, id, "unconfirmed", "held", None, false)
}

fn target(config: &Config) -> String {
    use sha2::{Digest, Sha256};
    let bytes = serde_json::to_vec(&(&config.smtp, &config.sms)).unwrap();
    format!("{:x}", Sha256::digest(bytes))
}

pub fn retry(p: &Project, id: &str) -> Result<serde_json::Value> {
    let Some((_, config)) = file(&p.workspace)? else {
        anyhow::bail!("Delivery is disabled");
    };
    crate::outbox::retry(p, id, &target(&config))
}

pub async fn deliver(p: &Project, item: &crate::outbox::Alert) -> u8 {
    let Ok(Some((_, mut config))) = file(&p.workspace) else {
        return item.channels;
    };
    if target(&config) != item.target {
        return item.channels;
    }
    if item.channels & 1 == 0 {
        config.smtp = None;
    }
    if item.channels & 2 == 0 {
        config.sms = None;
    }
    let mut payload = item.event.clone();
    // Stable across automatic retries, so mail systems can recognize a duplicate.
    payload["id"] = json!(item.id);
    payload["config"] =
        json!({"smtp":config.smtp, "sms":config.sms, "stall_seconds":config.stall_seconds});
    let mut cmd = tokio::process::Command::new(&p.python);
    cmd.env_clear()
        .args(["-I", "-c", include_str!("../alerts.py")])
        .kill_on_drop(true)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    for key in [
        "PATH",
        "PIPELARK_SMTP_PASSWORD_FILE",
        "PIPELARK_SMTP_CA_FILE",
        "PIPELARK_TWILIO_TOKEN_FILE",
    ] {
        if let Some(value) = env::var_os(key) {
            cmd.env(key, value);
        }
    }
    let delivery = async {
        let mut child = cmd.spawn()?;
        child
            .stdin
            .take()
            .unwrap()
            .write_all(payload.to_string().as_bytes())
            .await?;
        child.wait().await
    };
    match tokio::time::timeout(Duration::from_secs(12), delivery).await {
        Ok(Ok(status)) => match status.code() {
            Some(0) => 0,
            Some(code @ 1..=3) if code as u8 & item.channels != 0 => code as u8 & item.channels,
            _ => item.channels,
        },
        _ => item.channels,
    }
}
