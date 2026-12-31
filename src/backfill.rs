use crate::{
    Project,
    access::Access,
    runs::{self, Runs},
    source::Revision,
};
use anyhow::{Context, Result, bail, ensure};
use axum::{
    Extension, Json,
    body::to_bytes,
    extract::{Path, State},
    http::StatusCode,
    response::{IntoResponse, Response},
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet, HashMap},
    env,
    fs::{self, File, TryLockError},
    io::{ErrorKind, Write},
    path::{Path as FilePath, PathBuf},
    time::Duration,
};
use tempfile::NamedTempFile;

const MAX_SPAN: i64 = 366 * 24 * 60;
const MAX_SLOTS: usize = 200;
const RECENT_BATCHES: usize = 20;
const RETRY: Duration = Duration::from_secs(5);
// Seconds to wait after each failed connection or claim storage check for the same minute.
const BACKOFF: [u64; 6] = [5, 15, 30, 60, 120, 240];
// The message check_worker() gives when the worker does not answer.
const UNAVAILABLE: &str = "Remote worker unavailable";
const CLAIMS_UNAVAILABLE: &str = "Claim storage unavailable. Check PIPELARK_SCHEDULE_CLAIM_DIR.";
const SLOTS_BUSY: &str = "Waiting for a free run slot";
const PIPELINE_BUSY: &str = "Waiting for another run of this pipeline to finish";
const SCHEDULE_BUSY: &str = "Waiting for access to the schedule";

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Request {
    from: i64,
    to: i64,
    minutes: Option<BTreeSet<i64>>,
    confirm: Option<String>,
    #[serde(default)]
    accept_current_data: bool,
}

// Attempts are never pruned. They outlive run history and the 24-hour minute file.
#[derive(Default, Deserialize, Serialize)]
struct Ledger {
    attempts: BTreeMap<i64, Attempt>,
    batches: Vec<Batch>,
}

#[derive(Deserialize, Serialize)]
struct Attempt {
    batch: String,
    state: String,
    partition: Option<String>,
    updated_ms: u64,
}

#[derive(Deserialize, Serialize)]
struct Batch {
    id: String,
    confirm: String,
    revision: Option<String>,
    minutes: BTreeSet<i64>,
    // None in batches saved before these fields existed.
    accept_current_data: Option<bool>,
    current_data_blocks: Option<Vec<String>>,
    state: String,
    reason: Option<String>,
    // Unix seconds of the next connection. Short waits for a slot only set the reason.
    #[serde(skip_serializing_if = "Option::is_none")]
    retry_at: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    retry_reason: Option<String>,
    started_ms: u64,
    finished_ms: Option<u64>,
}

impl Batch {
    fn clear_retry(&mut self) {
        self.retry_at = None;
        self.retry_reason = None;
    }
}

enum Start {
    Accepted(String),
    // Clients see this text, so it never comes from an error.
    Wait(&'static str),
}

struct Slot {
    minute: i64,
    local: String,
    status: &'static str,
    evidence: BTreeSet<String>,
}

impl Slot {
    fn open(&self) -> bool {
        matches!(self.status, "gap" | "unverified")
    }
}

struct Plan {
    revision: Revision,
    context: String,
    schedule_revision: Value,
    current_data_blocks: Vec<String>,
    slots: Vec<Slot>,
    queue: Value,
    zone: Value,
    history_since_ms: Option<u64>,
}

fn directory() -> Result<PathBuf> {
    let path = PathBuf::from(
        env::var_os("PIPELARK_SCHEDULE_FILE").context("Backfills require a schedule file")?,
    );
    Ok(path
        .parent()
        .context("Missing schedule directory")?
        .canonicalize()?)
}

fn ledger_path(dir: &FilePath, id: &str) -> PathBuf {
    dir.join(format!(".pipelark-backfill-{id}.json"))
}

fn load(dir: &FilePath, id: &str) -> Result<Ledger> {
    let path = ledger_path(dir, id);
    if !crate::history::private_file_exists(&path)? {
        return Ok(Ledger::default());
    }
    serde_json::from_slice(&fs::read(path)?).context("Invalid backfill record")
}

// Only the holder of the batch lock writes.
// shortcut: rewrites the whole file, move to one file per batch if it reaches several MiB.
fn update(dir: &FilePath, id: &str, change: impl FnOnce(&mut Ledger)) -> Result<()> {
    let mut ledger = load(dir, id)?;
    change(&mut ledger);
    let mut file = NamedTempFile::new_in(dir)?;
    file.write_all(&serde_json::to_vec(&ledger)?)?;
    file.as_file().sync_all()?;
    file.persist(ledger_path(dir, id))?;
    #[cfg(unix)]
    File::open(dir)?.sync_all()?;
    Ok(())
}

// A batch holds the exclusive lock. Readers share it, so they never look like a batch.
fn batch_lock(dir: &FilePath, id: &str, shared: bool) -> Result<Option<File>> {
    let mut options = File::options();
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600).custom_flags(libc::O_NOFOLLOW);
    }
    let file = options
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(dir.join(format!(".pipelark-backfill-{id}.lock")))?;
    let locked = if shared {
        file.try_lock_shared()
    } else {
        file.try_lock()
    };
    match locked {
        Ok(()) => Ok(Some(file)),
        Err(TryLockError::WouldBlock) => Ok(None),
        Err(TryLockError::Error(error)) => Err(error.into()),
    }
}

async fn start_lock(dir: &FilePath, id: &str) -> Result<File> {
    // Reading recent batches holds this lock for a moment.
    for _ in 0..20 {
        if let Some(lock) = batch_lock(dir, id, false)? {
            return Ok(lock);
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    bail!("Another backfill is active for this pipeline")
}

// Closes the batch of a controller that exited. Only the holder of the batch lock can tell.
// Returns its ID and the minute that may have partial output.
fn interrupt(ledger: &mut Ledger) -> Option<(String, Option<i64>)> {
    let batch = ledger.batches.iter_mut().find(|b| b.state == "running")?;
    let uncertain = batch.minutes.iter().copied().find(|minute| {
        ledger.attempts.get(minute).is_some_and(|attempt| {
            attempt.batch == batch.id
                && matches!(
                    attempt.state.as_str(),
                    "reserved" | "started" | "unconfirmed"
                )
        })
    });
    batch.state = "interrupted".into();
    batch.reason = Some(match uncertain {
        Some(minute) => format!(
            "The controller exited during minute {minute}. Its output may be partial, so check the destination before previewing the remaining minutes"
        ),
        None => "The controller exited between runs. Preview the remaining minutes".into(),
    });
    batch.clear_retry();
    Some((batch.id.clone(), uncertain))
}

/// Closes batches left by a controller that exited and alerts once for each. Never resumes them.
/// Call at startup, after the alert queue starts and before serving requests.
pub async fn recover(project: &Project) -> Result<()> {
    if env::var_os("PIPELARK_SCHEDULE_FILE").is_none() {
        return Ok(());
    }
    let dir = directory()?;
    for entry in fs::read_dir(&dir)? {
        let name = entry?.file_name();
        let Some(id) = name
            .to_str()
            .and_then(|name| name.strip_prefix(".pipelark-backfill-"))
            .and_then(|name| name.strip_suffix(".json"))
            .filter(|id| crate::plan::validate_id(id).is_ok())
        else {
            continue;
        };
        // One damaged record must not keep the controller down.
        if let Err(error) = recover_batch(project, &dir, id).await {
            eprintln!("Cannot recover backfills of {id}: {error:#}");
        }
    }
    Ok(())
}

async fn recover_batch(project: &Project, dir: &FilePath, id: &str) -> Result<()> {
    if !load(dir, id)?.batches.iter().any(|b| b.state == "running") {
        return Ok(());
    }
    // Fails while another process still runs the batch.
    let _lock = start_lock(dir, id).await?;
    let mut closed = None;
    update(dir, id, |ledger| closed = interrupt(ledger))?;
    let Some((batch, uncertain)) = closed else {
        return Ok(());
    };
    eprintln!("Backfill {batch} for {id} was interrupted. Check its reason under Backfill");
    let marker = stop_path(dir, id, &batch);
    // Saved first, so another restart cannot repeat the alert. A requested stop is expected.
    if uncertain.is_some() || !marker.exists() {
        crate::alerts::backfill_stopped(project, id);
    }
    let _ = fs::remove_file(marker);
    Ok(())
}

fn stop_path(dir: &FilePath, id: &str, batch: &str) -> PathBuf {
    dir.join(format!(".pipelark-backfill-{id}.{batch}.stop"))
}

#[cfg(unix)]
fn due(settings: &Value, from: i64, to: i64) -> Result<Vec<(i64, String)>> {
    #[derive(Deserialize)]
    struct Rule {
        times: Vec<String>,
        days: Vec<i32>,
        calendar: Option<crate::calendar::Calendar>,
    }
    let rule: Rule = serde_json::from_value(settings.clone())?;
    let times = rule
        .times
        .iter()
        .map(|time| {
            let (hour, minute) = time.split_once(':')?;
            Some(hour.parse::<i32>().ok()? * 60 + minute.parse::<i32>().ok()?)
        })
        .collect::<Option<BTreeSet<_>>>()
        .context("Invalid schedule time")?;
    ensure!(
        !times.is_empty(),
        "Save a schedule for this pipeline before planning a backfill"
    );
    let mut slots = Vec::new();
    for minute in from..=to {
        let stamp = (minute * 60) as libc::time_t;
        let mut local = unsafe { std::mem::zeroed::<libc::tm>() };
        ensure!(
            !unsafe { libc::localtime_r(&stamp, &mut local) }.is_null(),
            "Cannot read local time"
        );
        let (year, month, day) = (local.tm_year + 1900, local.tm_mon + 1, local.tm_mday);
        if !times.contains(&(local.tm_hour * 60 + local.tm_min))
            || !rule.calendar.as_ref().map_or_else(
                || rule.days.contains(&local.tm_wday),
                |calendar| calendar.matches(year, month, day),
            )
        {
            continue;
        }
        ensure!(
            slots.len() < MAX_SLOTS,
            "More than {MAX_SLOTS} scheduled minutes. Use a shorter interval"
        );
        slots.push((
            minute,
            format!(
                "{year:04}-{month:02}-{day:02} {:02}:{:02}",
                local.tm_hour, local.tm_min
            ),
        ));
    }
    Ok(slots)
}

#[cfg(not(unix))]
fn due(_: &Value, _: i64, _: i64) -> Result<Vec<(i64, String)>> {
    bail!("Backfills require Unix")
}

async fn read_schedule(project: &Project, runs: &Runs, id: &str) -> Result<Value> {
    // A split scheduler holds the transaction lock for a moment on each pass.
    for _ in 0..20 {
        let response = crate::schedule::settings(
            State((project.clone(), runs.clone())),
            Path(id.to_owned()),
            None,
            None,
        )
        .await;
        let status = response.status();
        if status.is_success() {
            let body = to_bytes(response.into_body(), 8 * 1024 * 1024).await?;
            return Ok(serde_json::from_slice(&body)?);
        }
        ensure!(
            status == StatusCode::SERVICE_UNAVAILABLE,
            "Cannot read the schedule ({status})"
        );
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    bail!("Schedule is busy. Try again")
}

/// Lists blocks that can read or write the same data for every minute. Unreadable sources count.
/// With Git sync, pass the project of an accepted `Revision`, not the checkout.
// shortcut: a text match cannot prove correct use, replace it if blocks declare their time window.
pub(crate) fn risk_blocks(project: &Project, id: &str) -> Result<Vec<String>> {
    ensure!(
        project.revision.is_some() || env::var_os("PIPELARK_GIT_BRANCH").is_none(),
        "Read backfill risks from the accepted Git revision"
    );
    Ok(crate::plan::load(&project.root, id)?
        .iter()
        .filter(|b| b.kind() != "transformer" || b.upstream_blocks.is_empty())
        .filter(|b| {
            !crate::studio::block_path(project, id, &b.uuid)
                .and_then(|path| Ok(fs::read_to_string(path)?))
                .is_ok_and(|code| code.contains("pipelark_scheduled_minute"))
        })
        .map(|b| b.uuid.clone())
        .collect())
}

async fn inspect(project: &Project, runs: &Runs, id: &str, from: i64, to: i64) -> Result<Plan> {
    let now = (runs::now() / 60_000) as i64;
    ensure!(
        from > 0 && from <= to && to <= now && to - from < MAX_SPAN,
        "Expected from and to as past Unix minutes, at most 366 days apart"
    );
    let revision = project.revision().await?;
    let root = &revision.project.root;
    let blocks = crate::plan::load(root, id)?;
    // A Git revision already pins the code. Local files need their own digest.
    let source = match &revision.sha {
        Some(sha) => sha.clone(),
        None => crate::plan::fingerprint(root, id, &blocks)?,
    };

    let current_data_blocks = risk_blocks(&revision.project, id)?;

    // Read the queue before the evidence. A start that lands in between leaves a record.
    let mut schedule = read_schedule(project, runs, id).await?;
    let queue = schedule["queue"].take();
    let settings = &mut schedule["settings"];
    let slots = due(settings, from, to)?;
    // The scheduler moves `last`. Every edit moves `revision`.
    if let Some(fields) = settings.as_object_mut() {
        fields.remove("last");
    }
    let context = format!(
        "{:x}",
        Sha256::digest(json!([id, source, settings]).to_string())
    );
    let schedule_revision = settings["revision"].clone();
    // An active scheduler can still catch up on anything after its cursor.
    let cutoff = if settings["enabled"] == true {
        queue["checked_through"].as_i64().unwrap_or(now - 1)
    } else {
        now
    };
    let pending: BTreeSet<i64> = serde_json::from_value(queue["pending"].clone())?;

    let mut evidence = HashMap::<i64, BTreeSet<String>>::new();
    let mut note = |minute: i64, source: String| {
        evidence.entry(minute).or_default().insert(source);
    };
    for key in ["last_accepted", "last_uncertain"] {
        if let Some(minute) = queue[key].as_i64() {
            note(minute, "scheduler".into());
        }
    }
    let dir = directory()?;
    for (minute, attempt) in load(&dir, id)?.attempts {
        note(minute, format!("backfill:{}", attempt.state));
    }
    let claimed = dir.join(format!(".pipelark-minutes-{id}"));
    if crate::history::private_file_exists(&claimed)? {
        for minute in serde_json::from_slice::<Vec<i64>>(&fs::read(claimed)?)? {
            note(minute, "minute_record".into());
        }
    }
    if let Some(claims) = env::var_os("PIPELARK_SCHEDULE_CLAIM_DIR").map(PathBuf::from) {
        ensure!(claims.is_dir(), CLAIMS_UNAVAILABLE);
        for (minute, _) in &slots {
            if claims
                .join(format!("{minute}-{id}.claim"))
                .try_exists()
                .context(CLAIMS_UNAVAILABLE)?
            {
                note(*minute, "claim".into());
            }
        }
    }
    let postgres = env::var_os("PIPELARK_PG_SERVICE").is_some();
    let history = if postgres {
        crate::storage::cli_history(&project.workspace).await?
    } else {
        crate::history::recent(&project.workspace, usize::MAX, None)?
    };
    let events = history["events"].as_array().context("Missing history")?;
    for event in events.iter().filter(|event| event["pipeline"] == id) {
        if let Some(minute) = event["scheduled_minute"].as_i64() {
            note(
                minute,
                format!("history:{}", event["state"].as_str().unwrap_or("unknown")),
            );
        }
    }
    // Retention can remove proof of a delivery older than the oldest event read here.
    let since = events
        .last()
        .and_then(|event| event["timestamp_ms"].as_u64());

    let mut rows = Vec::with_capacity(slots.len());
    for (minute, local) in slots {
        let mut evidence = evidence.remove(&minute).unwrap_or_default();
        if postgres && evidence.is_empty() {
            let found = crate::storage::scheduled_history(&project.workspace, id, minute).await?;
            for event in found["events"].as_array().context("Missing history")? {
                evidence.insert(format!(
                    "history:{}",
                    event["state"].as_str().unwrap_or("unknown")
                ));
            }
        }
        let status = if !evidence.is_empty() {
            "recorded"
        } else if minute > cutoff || pending.contains(&minute) {
            "pending"
        } else if since.is_some_and(|ms| minute as u64 * 60_000 >= ms) {
            "gap"
        } else {
            "unverified"
        };
        rows.push(Slot {
            minute,
            local,
            status,
            evidence,
        });
    }
    Ok(Plan {
        revision,
        context,
        schedule_revision,
        current_data_blocks,
        slots: rows,
        queue,
        zone: schedule["zone"].take(),
        history_since_ms: since,
    })
}

fn select(plan: &Plan, minutes: Option<BTreeSet<i64>>) -> Result<BTreeSet<i64>> {
    let Some(minutes) = minutes else {
        return Ok(plan
            .slots
            .iter()
            .filter(|slot| slot.status == "gap")
            .map(|slot| slot.minute)
            .collect());
    };
    for minute in &minutes {
        let status = plan
            .slots
            .iter()
            .find(|slot| slot.minute == *minute)
            .map_or(
                "not scheduled",
                |slot| {
                    if slot.open() { "" } else { slot.status }
                },
            );
        ensure!(
            status.is_empty(),
            "Minute {minute} cannot be selected ({status})"
        );
    }
    Ok(minutes)
}

struct Job {
    project: Project,
    runs: Runs,
    id: String,
    access: Option<Extension<Access>>,
    dir: PathBuf,
    batch: String,
    context: String,
    revision: Option<String>,
    _lock: File,
}

impl Job {
    fn record(&self, minute: i64, state: &str, partition: Option<&str>) -> Result<()> {
        update(&self.dir, &self.id, |ledger| {
            if let Some(batch) = ledger.batches.iter_mut().find(|b| b.id == self.batch) {
                batch.clear_retry();
            }
            ledger.attempts.insert(
                minute,
                Attempt {
                    batch: self.batch.clone(),
                    state: state.to_owned(),
                    partition: partition.map(str::to_owned),
                    updated_ms: runs::now(),
                },
            );
        })
    }

    fn release(&self, minute: i64) -> Result<()> {
        update(&self.dir, &self.id, |ledger| {
            ledger.attempts.remove(&minute);
        })
    }

    fn record_wait(&self, retry_at: Option<i64>, reason: &str) -> Result<()> {
        // Polling repeats the same wait every few seconds. Write only changes.
        if load(&self.dir, &self.id)?.batches.iter().any(|b| {
            b.id == self.batch
                && b.retry_at == retry_at
                && b.retry_reason.as_deref() == Some(reason)
        }) {
            return Ok(());
        }
        update(&self.dir, &self.id, |ledger| {
            if let Some(batch) = ledger.batches.iter_mut().find(|b| b.id == self.batch) {
                batch.retry_at = retry_at;
                batch.retry_reason = Some(reason.to_owned());
            }
        })
    }

    // Call after refreshing the store, through check() or transaction().
    fn blocked(&self, store: &crate::schedule::Store) -> Option<&'static str> {
        if store.should_yield(&self.id) {
            return Some("Waiting for a scheduled start to go first");
        }
        // Another process can own the run.
        (store.held(&self.id) || store.run_lock(&self.id).is_err()).then_some(PIPELINE_BUSY)
    }

    fn check_stop(&self) -> Result<()> {
        ensure!(
            !stop_path(&self.dir, &self.id, &self.batch).try_exists()?,
            "Stop requested before this minute started"
        );
        Ok(())
    }

    async fn stopped(&self) -> anyhow::Error {
        loop {
            if let Err(error) = self.check_stop() {
                return error;
            }
            tokio::time::sleep(Duration::from_secs(1)).await;
        }
    }

    async fn check(&self, minute: i64) -> Result<Plan> {
        let plan = inspect(&self.project, &self.runs, &self.id, minute, minute).await?;
        ensure!(
            plan.revision.sha == self.revision,
            "Accepted Git revision changed from {} to {}. Preview the remaining minutes again",
            self.revision.as_deref().unwrap_or("none"),
            plan.revision.sha.as_deref().unwrap_or("none")
        );
        ensure!(
            plan.context == self.context,
            "Schedule or pipeline changed after confirmation"
        );
        ensure!(
            plan.slots.first().is_some_and(Slot::open),
            "Another start already recorded this minute"
        );
        ensure!(
            plan.queue["review_minute"].is_null(),
            "A scheduled start is awaiting review"
        );
        Ok(plan)
    }

    async fn start(&self, minute: i64) -> Result<Start> {
        self.check_stop()?;
        let (runs, id) = (&self.runs, &self.id);
        if runs.active(id) {
            return Ok(Start::Wait(PIPELINE_BUSY));
        }
        if runs.paused() {
            return Ok(Start::Wait("Workspace maintenance"));
        }
        if !runs.can_start(id) {
            return Ok(Start::Wait(SLOTS_BUSY));
        }
        let mut plan = self.check(minute).await?;
        let store = runs.schedule.as_ref().context("Missing schedule")?;
        // Do not open SSH for a start that cannot be admitted.
        if let Some(reason) = self.blocked(store) {
            return Ok(Start::Wait(reason));
        }
        // Connecting can take a while. Hold no run slot, and give up on a stop request.
        plan.revision.session = tokio::select! {
            session = plan.revision.project.prepare_remote(id) => session?,
            error = self.stopped() => return Err(error),
        };
        if plan.revision.session.is_some() {
            self.check(minute).await?;
        }
        let Ok(permit) = runs.reserve() else {
            return Ok(Start::Wait(SLOTS_BUSY));
        };
        let guard = store.admission_guard().await;
        self.project.verify_revision(&plan.revision).await?;
        // admit() leaves this check to its caller when it receives a scheduled minute.
        let Ok(transaction) = store.transaction() else {
            return Ok(Start::Wait(SCHEDULE_BUSY));
        };
        if let Some(reason) = self.blocked(store) {
            return Ok(Start::Wait(reason));
        }
        // Planning can take a while, so check again before reserving the minute.
        ensure!(
            store
                .revision(id)
                .is_some_and(|revision| Some(revision) == plan.schedule_revision.as_u64()),
            "Schedule changed after confirmation"
        );
        if let Some(session) = &mut plan.revision.session {
            ensure!(session.child.try_wait()?.is_none(), UNAVAILABLE);
        }
        self.check_stop()?;
        // A crash after this write leaves the minute recorded, never open for another batch.
        self.record(minute, "reserved", None)?;
        let response = runs::admit(
            runs.clone(),
            id.clone(),
            plan.revision,
            permit,
            self.access.clone(),
            None,
            Some(minute),
        );
        drop(transaction);
        drop(guard);
        let status = response.status();
        let body = to_bytes(response.into_body(), 64 * 1024)
            .await
            .unwrap_or_default();
        match status {
            StatusCode::ACCEPTED => {
                let accepted: Value = serde_json::from_slice(&body)?;
                let partition = accepted["partition"]
                    .as_str()
                    .context("Missing partition")?;
                self.record(minute, "started", Some(partition))?;
                Ok(Start::Accepted(partition.to_owned()))
            }
            // These responses all precede the durable claim and the worker.
            StatusCode::CONFLICT => {
                self.release(minute)?;
                Ok(Start::Wait(PIPELINE_BUSY))
            }
            StatusCode::INSUFFICIENT_STORAGE => {
                self.release(minute)?;
                bail!(CLAIMS_UNAVAILABLE)
            }
            StatusCode::FORBIDDEN | StatusCode::UNPROCESSABLE_ENTITY => {
                self.release(minute)?;
                bail!("Start rejected: {}", String::from_utf8_lossy(&body))
            }
            _ => bail!("Start unconfirmed ({status}). Check claims and the destination"),
        }
    }

    // Retries until the minute starts. An error means that no run was confirmed.
    async fn launch(&self, minute: i64) -> Result<String> {
        let mut delays = BACKOFF.into_iter();
        loop {
            let (delay, retry_at, reason) = match self.start(minute).await {
                Ok(Start::Accepted(partition)) => return Ok(partition),
                Ok(Start::Wait(reason)) => (RETRY, None, reason),
                Err(error) => {
                    let text = error.to_string();
                    // After these, nothing was sent and the minute is still open.
                    let Some(reason) = [UNAVAILABLE, CLAIMS_UNAVAILABLE]
                        .into_iter()
                        .find(|known| *known == text)
                    else {
                        return Err(error);
                    };
                    let seconds = delays.next().ok_or(error)?;
                    let at = (runs::now() / 1000 + seconds) as i64;
                    (Duration::from_secs(seconds), Some(at), reason)
                }
            };
            if let Err(error) = self.record_wait(retry_at, reason) {
                eprintln!("Cannot record the wait of {}: {error:#}", self.batch);
            }
            tokio::select! {
                _ = tokio::time::sleep(delay) => (),
                error = self.stopped() => return Err(error),
            }
        }
    }

    async fn finish(&self, minute: i64, partition: &str) -> Result<()> {
        while self.runs.active(&self.id) {
            tokio::time::sleep(Duration::from_secs(1)).await;
        }
        let history =
            crate::storage::scheduled_history(&self.project.workspace, &self.id, minute).await;
        let state = history
            .as_ref()
            .ok()
            .and_then(|history| history["events"].as_array())
            .into_iter()
            .flatten()
            .filter(|event| event["partition"] == partition)
            .filter_map(|event| event["state"].as_str())
            .find(|state| *state != "running")
            .unwrap_or("unconfirmed");
        self.record(minute, state, Some(partition))?;
        ensure!(
            state == "completed",
            "Partition {partition} ended as {state}. Check the destination"
        );
        Ok(())
    }

    async fn run(self, minutes: BTreeSet<i64>) {
        let mut reason = None;
        let mut launched = true;
        for minute in minutes {
            let result = match self.launch(minute).await {
                Ok(partition) => self.finish(minute, &partition).await,
                Err(error) => {
                    launched = false;
                    Err(error)
                }
            };
            if let Err(error) = result {
                reason = Some(format!("Stopped at minute {minute}. {error:#}"));
                break;
            }
        }
        if let Some(reason) = &reason {
            eprintln!("Backfill {} for {}: {reason}", self.batch, self.id);
        }
        let saved = update(&self.dir, &self.id, |ledger| {
            if let Some(batch) = ledger.batches.iter_mut().find(|b| b.id == self.batch) {
                batch.state = if reason.is_none() {
                    "completed"
                } else {
                    "stopped"
                }
                .into();
                batch.reason = reason;
                batch.clear_retry();
                batch.finished_ms = Some(runs::now());
            }
        });
        if let Err(error) = saved {
            eprintln!("Cannot record backfill {}: {error:#}", self.batch);
        }
        let marker = stop_path(&self.dir, &self.id, &self.batch);
        // Run alerts cannot cover this stop, because no run was confirmed.
        if !launched && !marker.exists() {
            crate::alerts::backfill_stopped(&self.project, &self.id);
            eprintln!(
                "Backfill {} for {} needs review. It stopped before confirming its next run",
                self.batch, self.id
            );
        }
        // Remove after saving the state. request_stop() relies on this order.
        let _ = fs::remove_file(marker);
    }
}

async fn checked_plan(
    project: &Project,
    runs: &Runs,
    id: &str,
    input: &Request,
) -> Result<(Plan, BTreeSet<i64>, String, Option<File>)> {
    // Lock before planning, so another batch cannot change the evidence after the check.
    let lock = if input.confirm.is_some() {
        ensure!(
            !crate::studio::recovery() && env::var("PIPELARK_DISABLE_RUNS").as_deref() != Ok("1"),
            "This controller blocks starts"
        );
        Some(start_lock(&directory()?, id).await?)
    } else {
        None
    };
    let plan = inspect(project, runs, id, input.from, input.to).await?;
    let selected = select(&plan, input.minutes.clone())?;
    let confirm = format!(
        "{:x}",
        Sha256::digest(json!([plan.context, input.from, input.to, selected]).to_string())
    );
    if let Some(given) = &input.confirm {
        ensure!(!selected.is_empty(), "No scheduled minutes selected");
        ensure!(
            given == &confirm,
            "Confirmation does not match the current plan. Preview again"
        );
        ensure!(
            input.accept_current_data || plan.current_data_blocks.is_empty(),
            "Blocks without pipelark_scheduled_minute can repeat current data: {}. Fix them, or set accept_current_data to true after review",
            plan.current_data_blocks.join(", ")
        );
        ensure!(
            plan.queue["review_minute"].is_null(),
            "Review the held scheduled start first"
        );
    }
    Ok((plan, selected, confirm, lock))
}

pub(crate) async fn proposal(
    project: &Project,
    runs: &Runs,
    id: &str,
    value: &Value,
) -> Result<(Vec<String>, Option<String>)> {
    let input: Request = serde_json::from_value(value.clone())?;
    ensure!(input.confirm.is_some(), "Expected a backfill confirmation");
    let (plan, ..) = checked_plan(project, runs, id, &input).await?;
    Ok((plan.current_data_blocks, plan.revision.sha))
}

async fn plan_or_start(
    project: Project,
    runs: Runs,
    id: String,
    access: Option<Extension<Access>>,
    input: Request,
) -> Result<Value> {
    let (plan, selected, confirm, lock) = checked_plan(&project, &runs, &id, &input).await?;
    if let Some(lock) = lock {
        let now = runs::now();
        let job = Job {
            batch: format!("backfill_{now}"),
            dir: directory()?,
            context: plan.context,
            revision: plan.revision.sha.clone(),
            project,
            runs,
            id,
            access,
            _lock: lock,
        };
        update(&job.dir, &job.id, |ledger| {
            interrupt(ledger);
            ledger.batches.push(Batch {
                id: job.batch.clone(),
                confirm,
                revision: plan.revision.sha.clone(),
                minutes: selected.clone(),
                accept_current_data: Some(input.accept_current_data),
                current_data_blocks: Some(plan.current_data_blocks),
                state: "running".into(),
                reason: None,
                retry_at: None,
                retry_reason: None,
                started_ms: now,
                finished_ms: None,
            });
        })?;
        let accepted = json!({
            "mode": "execute", "pipeline": job.id, "batch": job.batch,
            "revision": plan.revision.sha, "selected": selected
        });
        tokio::spawn(job.run(selected));
        return Ok(accepted);
    }
    let count = |status| plan.slots.iter().filter(|s| s.status == status).count();
    Ok(json!({
        "mode": "preview", "pipeline": id, "revision": plan.revision.sha,
        "from": input.from, "to": input.to, "zone": plan.zone,
        "history_since_ms": plan.history_since_ms,
        "review_minute": plan.queue["review_minute"],
        "current_data_blocks": plan.current_data_blocks,
        "summary": {
            "gap": count("gap"), "unverified": count("unverified"),
            "pending": count("pending"), "recorded": count("recorded")
        },
        "slots": plan.slots.iter().map(|slot| json!({
            "scheduled_minute": slot.minute, "local": slot.local,
            "status": slot.status, "evidence": slot.evidence
        })).collect::<Vec<_>>(),
        "confirm": (!selected.is_empty()).then_some(confirm),
        "selected": selected,
    }))
}

fn permitted(access: &Option<Extension<Access>>, id: &str) -> bool {
    access.as_ref().is_none_or(|access| {
        ["view", "run", "schedule"]
            .iter()
            .all(|action| access.allows(id, action))
    })
}

fn guard(runs: &Runs, id: &str, access: &Option<Extension<Access>>) -> Result<(), StatusCode> {
    if !permitted(access, id) {
        return Err(StatusCode::FORBIDDEN);
    }
    if runs.schedule.is_none() || crate::plan::validate_id(id).is_err() {
        return Err(StatusCode::NOT_FOUND);
    }
    Ok(())
}

/// Previews by default. Starts a batch only with the `confirm` value of an identical preview.
pub async fn request(
    State((project, runs)): State<(Project, Runs)>,
    Path(id): Path<String>,
    access: Option<Extension<Access>>,
    Json(input): Json<Request>,
) -> Response {
    if let Err(status) = guard(&runs, &id, &access) {
        return status.into_response();
    }
    let (success, failure) = if input.confirm.is_some() {
        (StatusCode::ACCEPTED, StatusCode::CONFLICT)
    } else {
        (StatusCode::OK, StatusCode::UNPROCESSABLE_ENTITY)
    };
    match plan_or_start(project, runs, id, access, input).await {
        Ok(data) => (success, Json(data)).into_response(),
        Err(error) => (failure, format!("{error:#}")).into_response(),
    }
}

/// Prevents the remaining minutes of an active batch from starting. The current run continues.
pub async fn stop(
    State((_, runs)): State<(Project, Runs)>,
    Path(id): Path<String>,
    access: Option<Extension<Access>>,
    batch: String,
) -> Response {
    if let Err(status) = guard(&runs, &id, &access) {
        return status.into_response();
    }
    match request_stop(&id, &batch) {
        Ok(()) => (
            StatusCode::ACCEPTED,
            Json(json!({"pipeline": id, "batch": batch, "state": "stopping"})),
        )
            .into_response(),
        Err(error) => (StatusCode::CONFLICT, format!("{error:#}")).into_response(),
    }
}

/// Checks that `batch` can still be stopped, without requesting it.
pub(crate) fn validate_stop(id: &str, batch: &str) -> Result<()> {
    crate::plan::validate_id(id)?;
    // The batch ID becomes part of a file name.
    ensure!(
        batch
            .strip_prefix("backfill_")
            .is_some_and(|ms| !ms.is_empty() && ms.bytes().all(|b| b.is_ascii_digit())),
        "Invalid batch ID"
    );
    let dir = directory()?;
    let running = load(&dir, id)?
        .batches
        .iter()
        .any(|b| b.id == batch && b.state == "running");
    // A free lock means the controller running this batch has exited.
    ensure!(
        running && batch_lock(&dir, id, true)?.is_none(),
        "Batch {batch} is not active"
    );
    Ok(())
}

fn request_stop(id: &str, batch: &str) -> Result<()> {
    validate_stop(id, batch)?;
    let marker = stop_path(&directory()?, id, batch);
    match File::options().write(true).create_new(true).open(&marker) {
        Err(error) if error.kind() == ErrorKind::AlreadyExists => (),
        result => drop(result?),
    }
    // Check again after marking, so a batch that finishes meanwhile leaves no marker behind.
    validate_stop(id, batch).inspect_err(|_| {
        let _ = fs::remove_file(&marker);
    })
}

/// Returns the most recent batches from the durable record, newest first.
pub async fn history(
    State((_, runs)): State<(Project, Runs)>,
    Path(id): Path<String>,
    access: Option<Extension<Access>>,
) -> Response {
    if let Err(status) = guard(&runs, &id, &access) {
        return status.into_response();
    }
    match recent(&id) {
        Ok(data) => Json(data).into_response(),
        Err(error) => (StatusCode::UNPROCESSABLE_ENTITY, format!("{error:#}")).into_response(),
    }
}

fn recent(id: &str) -> Result<Value> {
    let dir = directory()?;
    // Hold the lock while reading, so a finishing batch is not reported as interrupted.
    let lock = batch_lock(&dir, id, true)?;
    let ledger = load(&dir, id)?;
    let batches: Vec<_> = ledger
        .batches
        .iter()
        .rev()
        .take(RECENT_BATCHES)
        .map(|batch| {
            let minutes: Vec<_> = batch
                .minutes
                .iter()
                .map(|minute| {
                    let attempt = ledger
                        .attempts
                        .get(minute)
                        .filter(|attempt| attempt.batch == batch.id);
                    json!({
                        "scheduled_minute": minute,
                        "state": attempt.map_or("not_started", |a| a.state.as_str()),
                        "partition": attempt.and_then(|a| a.partition.as_deref())
                    })
                })
                .collect();
            let state = if batch.state == "running" && lock.is_some() {
                "interrupted"
            } else {
                batch.state.as_str()
            };
            // A controller that exited while waiting leaves these fields behind.
            let retry = (state == "running").then_some(batch);
            let stop_requested =
                state == "running" && stop_path(&dir, id, &batch.id).try_exists()?;
            Ok(json!({
                "batch": batch.id, "state": state, "reason": batch.reason,
                "retry_at": retry.and_then(|b| b.retry_at),
                "retry_reason": retry.and_then(|b| b.retry_reason.as_deref()),
                "stop_requested": stop_requested,
                "revision": batch.revision,
                "accept_current_data": batch.accept_current_data,
                "current_data_blocks": batch.current_data_blocks,
                "started_ms": batch.started_ms,
                "finished_ms": batch.finished_ms, "minutes": minutes
            }))
        })
        .collect::<Result<_>>()?;
    Ok(json!({"pipeline": id, "active": lock.is_none(), "batches": batches}))
}
