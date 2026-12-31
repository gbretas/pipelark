use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
#[cfg(unix)]
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt};
use std::{
    env, fs,
    io::{ErrorKind, Write},
    path::{self, Component, Path, PathBuf},
};
use tempfile::NamedTempFile;

// Only run metadata crosses the storage boundary, even if the caller adds fields.
#[derive(Deserialize, Serialize)]
pub(crate) struct WorkerUsage {
    cpu_ms: u64,
    peak_rss_bytes: u64,
    phase: Phase,
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
enum Phase {
    Before,
    After,
}

#[derive(Deserialize, Serialize)]
struct Event {
    #[serde(default)]
    quality_failed: bool,
    worker_usage: Option<WorkerUsage>,
    pipeline: String,
    partition: String,
    state: String,
    revision: Option<String>,
    completed: u64,
    block: Option<String>,
    error_line: Option<u32>,
    error_kind: Option<String>,
    attempts: u64,
    timestamp_ms: u64,
    started_ms: Option<u64>,
    schedule_delay_ms: Option<u64>,
    schedule_elapsed_ms: Option<u64>,
    scheduled_minute: Option<i64>,
    schedule_name: Option<String>,
    duration_ms: u64,
    #[serde(default)]
    blocks: Vec<String>,
    #[serde(default)]
    stage_ms: Vec<u64>,
}

pub(crate) fn history_path(root: &Path) -> Result<PathBuf> {
    let root = root.canonicalize()?;
    let base = env::var_os("PIPELARK_STATE_DIR")
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
        .or_else(|| {
            env::var_os("HOME")
                .filter(|s| !s.is_empty())
                .map(|home| PathBuf::from(home).join(".local/state/pipelark"))
        })
        .context("Set PIPELARK_STATE_DIR or HOME to store run history")?;
    let dir = path::absolute(base.join("history"))?;
    let mut existing = dir.as_path();
    while !existing.try_exists()? {
        existing = existing.parent().context("Invalid history directory")?;
    }
    let resolved = existing.canonicalize()?;
    ensure!(
        !dir.is_symlink()
            && !dir
                .strip_prefix(existing)?
                .components()
                .any(|c| c == Component::ParentDir)
            && !resolved.starts_with(&root)
            && !resolved.ancestors().any(|p| p.join(".git").exists()),
        "Choose a history directory outside the project and Git checkouts"
    );
    #[cfg(unix)]
    if existing == dir.as_path() {
        ensure!(
            dir.metadata()?.permissions().mode() & 0o077 == 0,
            "The history directory must be private"
        );
    }

    // Stable FNV-1a key for the canonical workspace, independent of Rust's default hasher.
    let mut key = 0xcbf29ce484222325_u64;
    for &byte in root.as_os_str().as_encoded_bytes() {
        key = (key ^ u64::from(byte)).wrapping_mul(0x100000001b3);
    }
    Ok(dir.join(format!("{key:016x}.json")))
}

pub(crate) fn private_file_exists(path: &Path) -> Result<bool> {
    let meta = match path.symlink_metadata() {
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(false),
        Err(e) => return Err(e.into()),
        Ok(meta) => meta,
    };
    ensure!(meta.is_file(), "Expected a regular history file");
    #[cfg(unix)]
    ensure!(
        meta.permissions().mode() & 0o077 == 0,
        "The history file must be private"
    );
    Ok(true)
}

fn read(path: &Path) -> Result<Vec<Event>> {
    if !private_file_exists(path)? {
        return Ok(Vec::new());
    }
    serde_json::from_slice(&fs::read(path)?).context("Invalid run history")
}

pub fn record(root: &Path, event: Value, max_events: usize) -> Result<()> {
    let event: Event = serde_json::from_value(event).context("Invalid run event")?;
    let path = history_path(root)?;
    let dir = path.parent().context("Missing history directory")?;
    let mut builder = fs::DirBuilder::new();
    #[cfg(unix)]
    builder.mode(0o700);
    builder.recursive(true).create(dir)?;

    // The lock must outlive replacement of the JSON file.
    let lock_path = path.with_extension("lock");
    private_file_exists(&lock_path)?;
    let mut options = fs::File::options();
    #[cfg(unix)]
    options.mode(0o600);
    let lock = options
        .write(true)
        .create(true)
        .truncate(false)
        .open(lock_path)?;
    lock.lock()?;
    let mut events = read(&path)?;
    events.insert(0, event);
    events.truncate(max_events);
    let mut next = NamedTempFile::new_in(dir)?;
    next.write_all(&serde_json::to_vec(&events)?)?;
    next.as_file().sync_all()?;
    next.persist(&path)?;
    #[cfg(unix)]
    fs::File::open(dir)?.sync_all()?;
    Ok(())
}

pub fn latest_minutes_since(root: &Path, first: i64) -> Result<crate::storage::LatestMinutes> {
    let mut latest = crate::storage::LatestMinutes::new();
    for event in read(&history_path(root)?)? {
        if let Some(minute) = event.scheduled_minute.filter(|&m| m >= first) {
            let seen = latest.entry(event.pipeline).or_insert(minute);
            *seen = (*seen).max(minute);
        }
    }
    Ok(latest)
}

pub fn recent(root: &Path, limit: usize, slot: Option<(&str, i64)>) -> Result<Value> {
    let mut events = read(&history_path(root)?)?;
    if let Some((pipeline, minute)) = slot {
        events.retain(|e| e.pipeline == pipeline && e.scheduled_minute == Some(minute));
    }
    events.truncate(limit);
    Ok(json!({"events":events}))
}

pub fn recent_for(root: &Path, limit: usize, pipelines: &[String]) -> Result<Value> {
    let mut events = read(&history_path(root)?)?;
    events.retain(|e| pipelines.contains(&e.pipeline));
    events.truncate(limit);
    Ok(json!({"events":events}))
}
