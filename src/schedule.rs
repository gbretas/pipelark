use crate::{
    Project,
    access::Access,
    runs::{self, Runs},
};
use anyhow::{Context, Result, ensure};
use axum::{
    Extension, Json,
    extract::{Path, State},
    http::StatusCode,
    response::{IntoResponse, Response},
};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use std::{
    collections::{BTreeMap, BTreeSet, HashMap, VecDeque},
    env, fs,
    io::Write,
    path::PathBuf,
    sync::{Arc, Mutex},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};
use tempfile::NamedTempFile;

#[path = "leader.rs"]
mod leader;

const WINDOW_MINUTES: i64 = 24 * 60;
// Longer gaps are reported without checking whether any start was due.
const MAX_GAP_SCAN: i64 = 7 * WINDOW_MINUTES;
const PER_PIPELINE: usize = 24;
const MAX_PENDING: usize = 1024;
const TICK: Duration = Duration::from_secs(5);
// A slow worker delays the next pipeline by this long, never by the whole SSH timeout.
// After losing a slot, it may also use the time its last successful check took.
const HEDGE: Duration = Duration::from_secs(2);
const MAX_PREFLIGHTS: usize = 8;
const MIN_BACKOFF: i64 = 30;
const MAX_BACKOFF: i64 = 15 * 60;
// Unlike a worker failure, only a real start attempt can tell that this one is over.
const CLAIM_STORAGE: &str = "Claim storage unavailable";
const HELD_RETRY: Duration = Duration::from_secs(5 * 60);
// Kept outside the schedule file, whose format rejects unknown fields after a rollback.
const MAINTENANCE: &str = ".pipelark-maintenance";
const MAINTENANCE_LOCK: &str = ".pipelark-maintenance-lock";

fn now_seconds() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs() as i64
}

// Raw errors can carry hosts and paths. Only these texts may reach clients.
fn preflight_reason(error: &anyhow::Error) -> &'static str {
    let text = error.to_string();
    [
        "Remote worker unavailable",
        "Remote project differs",
        "Remote quality settings differ",
    ]
    .into_iter()
    .find(|known| *known == text)
    .unwrap_or("Cannot prepare this start. Check Git sync, the pipeline plan and executor settings")
}

// The response body can carry project details. Only these texts may reach clients.
fn rejection_reason(status: StatusCode) -> &'static str {
    match status {
        StatusCode::UNPROCESSABLE_ENTITY => {
            "Pipeline missing, or its plan or schedule parameters are invalid"
        }
        StatusCode::FORBIDDEN => "Runs are disabled on this controller",
        StatusCode::SERVICE_UNAVAILABLE => "Cannot share live progress. Check schedule storage",
        _ => "Start rejected. Check the controller log",
    }
}

#[derive(Clone, Serialize, Deserialize, Default)]
#[serde(deny_unknown_fields, default)]
struct Queue {
    checked_through: Option<i64>,
    pending: VecDeque<i64>,
    last_attempt_at: Option<i64>,
    last_status: Option<u16>,
    last_accepted: Option<i64>,
    last_rejected: Option<i64>,
    last_uncertain: Option<i64>,
    dropped: u64,
    cancelled: u64,
    // Omitted when empty, so a rollback can still read a healthy queue.
    #[serde(skip_serializing_if = "Option::is_none")]
    preflight_error: Option<String>,
    // Set while rejections continue. An accepted start or a saved schedule clears it.
    #[serde(skip_serializing_if = "Option::is_none")]
    last_rejection_reason: Option<String>,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    rejection_notice_pending: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    retry_at: Option<i64>,
    // First and last minute never checked because the scheduler was down too long.
    // Another outage before the review extends it, so no unchecked minute is hidden.
    // Starts due then are not in `dropped`, because their number is unknown.
    #[serde(skip_serializing_if = "Option::is_none")]
    coverage_gap: Option<(i64, i64)>,
}

impl Queue {
    // Ignore a retry time left in the far future by a clock change.
    fn retry_due(&self, seconds: i64) -> bool {
        self.retry_at
            .is_none_or(|at| at <= seconds || at > seconds + MAX_BACKOFF)
    }

    // Keeps the minute queued with a longer wait. Returns true when this opens an incident.
    fn defer(&mut self, reason: &str) -> bool {
        let waited = self
            .retry_at
            .zip(self.last_attempt_at)
            .map_or(0, |(retry, last)| retry.saturating_sub(last));
        let now = now_seconds();
        self.last_attempt_at = Some(now);
        self.last_status = None;
        self.retry_at = Some(now + waited.saturating_mul(2).clamp(MIN_BACKOFF, MAX_BACKOFF));
        self.preflight_error.replace(reason.to_owned()).is_none()
    }
}

#[derive(Clone, Serialize, Deserialize, Default)]
#[serde(deny_unknown_fields)]
pub struct Schedule {
    #[serde(default, skip_serializing)]
    acknowledge_minute: Option<i64>,
    #[serde(default, skip_serializing)]
    expected_pending: Option<VecDeque<i64>>,
    // Requests, never stored. They keep the revision, so a running backfill continues.
    #[serde(default, skip_serializing)]
    check_now: bool,
    #[serde(default, skip_serializing)]
    review_gap: Option<(i64, i64)>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    hold_on_failure: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    schedule_name: Option<String>,
    enabled: bool,
    times: Vec<String>,
    days: Vec<i32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    calendar: Option<crate::calendar::Calendar>,
    parameters: Map<String, Value>,
    #[serde(default)]
    revision: u64,
    #[serde(default)]
    last: Option<i64>,
    #[serde(default)]
    queue: Queue,
}

#[cfg(unix)]
impl Schedule {
    fn due(&self, minute: i64) -> Result<bool> {
        if self.last.is_some_and(|last| minute <= last) {
            return Ok(false);
        }
        let stamp = (minute * 60) as libc::time_t;
        let mut local = unsafe { std::mem::zeroed::<libc::tm>() };
        ensure!(
            !unsafe { libc::localtime_r(&stamp, &mut local) }.is_null(),
            "Cannot read local time"
        );
        Ok(self.calendar.as_ref().map_or_else(
            || self.days.contains(&local.tm_wday),
            |rule| rule.matches(local.tm_year + 1900, local.tm_mon + 1, local.tm_mday),
        ) && self
            .times
            .contains(&format!("{:02}:{:02}", local.tm_hour, local.tm_min)))
    }

    fn scan(&mut self, now: i64, available: &mut usize) -> Result<()> {
        // Legacy schedules have no cursor. Start at this minute on upgrade.
        let first = self.queue.checked_through.map_or(now, |m| m + 1);
        let oldest = now - WINDOW_MINUTES + 1;
        if first < oldest {
            let mut missed = oldest - first > MAX_GAP_SCAN;
            for minute in first..oldest {
                if missed {
                    break;
                }
                missed = self.due(minute)?;
            }
            if missed {
                let start = self
                    .queue
                    .coverage_gap
                    .map_or(first, |gap| gap.0.min(first));
                self.queue.coverage_gap = Some((start, oldest - 1));
            }
        }
        for minute in first.max(oldest)..=now {
            if !self.due(minute)? {
                continue;
            }
            self.last = Some(minute);
            let q = &mut self.queue;
            if q.pending.len() < PER_PIPELINE && *available > 0 {
                q.pending.push_back(minute);
                *available -= 1;
            } else {
                q.dropped += 1;
            }
        }
        self.queue.checked_through = Some(now);
        Ok(())
    }
}

#[derive(Serialize, Deserialize)]
struct Maintenance {
    since_ms: u64,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MaintenanceUpdate {
    enabled: bool,
}

struct ScheduleState {
    entries: BTreeMap<String, Schedule>,
    unsaved: bool,
}

#[derive(Clone)]
pub struct Store {
    path: PathBuf,
    directory: Arc<fs::File>,
    leader: Arc<leader::Guard>,
    split: bool,
    review_through: Option<i64>,
    state: Arc<Mutex<ScheduleState>>,
    dispatch: Arc<tokio::sync::Mutex<()>>,
}

fn open_lock(path: &std::path::Path, create: bool) -> Result<fs::File> {
    let mut options = fs::File::options();
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600).custom_flags(libc::O_NOFOLLOW);
    }
    Ok(options.create(create).read(true).write(true).open(path)?)
}

fn lock_file(path: &std::path::Path, shared: bool) -> Result<fs::File> {
    let file = open_lock(path, true)?;
    if shared {
        file.try_lock_shared()?;
    } else {
        file.try_lock()?;
    }
    Ok(file)
}

impl Store {
    fn location(project: &Project) -> Result<Option<(PathBuf, fs::File)>> {
        let Some(path) = env::var_os("PIPELARK_SCHEDULE_FILE").map(PathBuf::from) else {
            return Ok(None);
        };
        ensure!(cfg!(unix), "Schedules require Unix");
        let name = path.file_name().context("Expected a schedule file")?;
        // Keep the lock and every later write on the same resolved directory.
        let parent = path
            .parent()
            .context("Expected a schedule file")?
            .canonicalize()?;
        ensure!(
            path.is_absolute() && !path.is_symlink() && !parent.starts_with(&project.root),
            "Keep schedules outside the project"
        );
        let path = parent.join(name);
        // The schedule inode changes on every atomic replacement.
        let directory = fs::File::open(&parent)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            ensure!(
                directory.metadata()?.permissions().mode() & 0o077 == 0,
                "The schedule directory must be private. Set its mode to 0700"
            );
        }
        ensure!(
            !name.to_string_lossy().starts_with(".pipelark-"),
            "Reserved schedule file name"
        );
        Ok(Some((path, directory)))
    }

    pub fn cli_locks(project: &Project, id: &str) -> Result<Vec<fs::File>> {
        let Some((path, _directory)) = Self::location(project)? else {
            return Ok(Vec::new());
        };
        // Held until the run lock is taken, which then reports this run as active.
        let _gate = Self::gate(&path).map_err(anyhow::Error::msg)?;
        let project_lock = lock_file(&path.with_file_name(".pipelark-project"), true)
            .context("Project is busy or locking is unavailable")?;
        let run_lock =
            Self::lock_pipeline(&path, id).context("Pipeline is busy or locking is unavailable")?;
        // Read after locking so dispatch cannot start this pipeline between check and spawn.
        let entries = Self::read(&path, false)?;
        ensure!(
            !entries
                .get(id)
                .is_some_and(|s| s.queue.last_uncertain.is_some()),
            "Scheduled start in progress or awaiting review. Check the schedule."
        );
        Ok(vec![project_lock, run_lock])
    }

    pub fn open(project: &Project, role: &str) -> Result<Option<Self>> {
        let ha = leader::enabled(role)?;
        let Some((path, directory)) = Self::location(project)? else {
            return Ok(None);
        };
        let parent = path.parent().context("Expected a schedule directory")?;
        if role == "combined" && env::var_os("PIPELARK_ROLE").is_none() {
            directory
                .try_lock()
                .context("Cannot lock the schedule directory. Use one Studio per directory")?;
        }
        let review_through = env::var_os("PIPELARK_REVIEW_THROUGH_MINUTE")
            .map(|value| {
                value.to_str().and_then(|v| v.parse::<i64>().ok())
                    .filter(|minute| (1..=now_seconds() / 60).contains(minute))
                    .context("PIPELARK_REVIEW_THROUGH_MINUTE must be a positive Unix minute no later than now")
            }).transpose()?;
        let leader = leader::Guard::acquire(parent, &directory, role, ha)?;
        let entries = Self::read(&path, true)?;
        Ok(Some(Self {
            path,
            directory: Arc::new(directory),
            leader: Arc::new(leader),
            split: role != "combined",
            review_through,
            state: Arc::new(Mutex::new(ScheduleState {
                entries,
                unsaved: false,
            })),
            dispatch: Default::default(),
        }))
    }
    fn read(path: &std::path::Path, startup: bool) -> Result<BTreeMap<String, Schedule>> {
        let exists = path.try_exists()?;
        ensure!(
            !path.is_symlink() && (!exists || path.is_file()),
            "Expected a regular schedule file"
        );
        let entries: BTreeMap<String, Schedule> = if exists {
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                ensure!(
                    path.metadata()?.permissions().mode() & 0o077 == 0,
                    "The schedule file must be private. Set its mode to 0600"
                );
            }
            serde_json::from_slice(&fs::read(path)?)?
        } else {
            BTreeMap::new()
        };
        let mut count = 0;
        for (id, s) in &entries {
            ensure!(
                s.calendar
                    .as_ref()
                    .is_none_or(|c| c.valid() && s.days.is_empty()),
                "Invalid schedule calendar"
            );
            let pending = &s.queue.pending;
            count += pending.len();
            ensure!(
                pending.len() <= PER_PIPELINE
                    && count <= MAX_PENDING
                    && (s.enabled || pending.is_empty())
                    && pending.iter().is_sorted_by(|a, b| a < b)
                    && pending
                        .back()
                        .is_none_or(|&m| Some(m) <= s.last && Some(m) <= s.queue.checked_through),
                "Invalid schedule queue"
            );
            if startup && let Some(minute) = s.queue.last_uncertain {
                eprintln!("Unconfirmed scheduled start for {id} at minute {minute}. Check History");
            }
        }
        Ok(entries)
    }
    fn maintenance_since(path: &std::path::Path) -> Result<Option<u64>> {
        let read = || -> Result<Option<u64>> {
            let file = path.with_file_name(MAINTENANCE);
            if !crate::history::private_file_exists(&file)? {
                return Ok(None);
            }
            let state: Maintenance = serde_json::from_slice(&fs::read(file)?)?;
            Ok(Some(state.since_ms))
        };
        read().context("Cannot read maintenance mode. Starts stay blocked")
    }

    /// True during maintenance, or when its state cannot be read. Only `start_gate` is
    /// safe against a concurrent change. Use this to avoid work that would be refused.
    pub fn paused(&self) -> bool {
        !matches!(Self::maintenance_since(&self.path), Ok(None))
    }

    fn gate(path: &std::path::Path) -> std::result::Result<fs::File, &'static str> {
        let Ok(guard) = lock_file(&path.with_file_name(MAINTENANCE_LOCK), true) else {
            return Err(
                "Maintenance mode is changing or locking is unavailable. Nothing was started.",
            );
        };
        match Self::maintenance_since(path) {
            Ok(None) => Ok(guard),
            Ok(Some(_)) => Err("Maintenance mode is on. Nothing was started."),
            Err(error) => {
                eprintln!("{error:#}");
                Err("Cannot read maintenance mode. Nothing was started.")
            }
        }
    }

    /// Refuses a start during maintenance. Hold the guard until the run is registered under
    /// its run lock, so that no start can slip in after maintenance is confirmed.
    pub fn start_gate(&self) -> std::result::Result<fs::File, &'static str> {
        Self::gate(&self.path)
    }

    async fn set_maintenance(path: &std::path::Path, enabled: bool) -> Result<()> {
        let lock = path.with_file_name(MAINTENANCE_LOCK);
        let mut attempts = 0;
        let _guard = loop {
            match lock_file(&lock, false) {
                Ok(guard) => break guard,
                // Starts hold the gate briefly while they are admitted.
                Err(_) if attempts < 200 => attempts += 1,
                Err(error) => return Err(error).context("Cannot lock maintenance mode"),
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        };
        let file = path.with_file_name(MAINTENANCE);
        let parent = path.parent().context("Expected a schedule directory")?;
        if !enabled {
            if let Err(error) = fs::remove_file(&file)
                && error.kind() != std::io::ErrorKind::NotFound
            {
                return Err(error.into());
            }
        } else if !matches!(Self::maintenance_since(path), Ok(Some(_))) {
            let mut next = NamedTempFile::new_in(parent)?;
            next.write_all(&serde_json::to_vec(&Maintenance {
                since_ms: runs::now(),
            })?)?;
            next.as_file().sync_all()?;
            next.persist(file)?;
        }
        fs::File::open(parent)?.sync_all()?;
        Ok(())
    }

    fn maintenance_report(path: &std::path::Path, visible: impl Fn(&str) -> bool) -> Result<Value> {
        let since = Self::maintenance_since(path)?;
        // Probing a run lock can refuse a start, so do it only while starts are blocked.
        let active = if since.is_some() {
            let mut ids = Vec::new();
            for entry in fs::read_dir(path.parent().context("Expected a schedule directory")?)? {
                let entry = entry?;
                let name = entry.file_name();
                let Some(id) = name.to_str().and_then(|n| n.strip_prefix(".pipelark-run-")) else {
                    continue;
                };
                if !visible(id) {
                    continue;
                }
                match open_lock(&entry.path(), false)?.try_lock_shared() {
                    Ok(()) => {}
                    Err(fs::TryLockError::WouldBlock) => ids.push(id.to_owned()),
                    Err(fs::TryLockError::Error(error)) => return Err(error.into()),
                }
            }
            ids.sort_unstable();
            Some(ids)
        } else {
            None
        };
        let entries = Self::read(path, false)?;
        let queued: Vec<i64> = entries
            .iter()
            .filter(|(id, _)| visible(id))
            .flat_map(|(_, s)| s.queue.pending.iter().copied())
            .collect();
        Ok(json!({
            "enabled": since.is_some(),
            "since_ms": since,
            "active": active,
            "queued": queued.len(),
            "oldest_queued_minute": queued.iter().min(),
        }))
    }

    /// Reads or changes maintenance from the host, also while the controllers are stopped.
    /// The caller needs the controllers' `PIPELARK_SCHEDULE_FILE` and file access.
    pub async fn cli_maintenance(project: &Project, enabled: Option<bool>) -> Result<Value> {
        let (path, _directory) =
            Self::location(project)?.context("Maintenance requires PIPELARK_SCHEDULE_FILE")?;
        if let Some(enabled) = enabled {
            Self::set_maintenance(&path, enabled).await?;
        }
        Self::maintenance_report(&path, |_| true)
    }

    fn check_leader(&self) -> Result<()> {
        self.leader
            .check(self.path.parent().unwrap(), &self.directory)
    }

    // Open a fresh descriptor per transaction. The schedule itself is atomically replaced.
    pub fn transaction(&self) -> Result<Option<fs::File>> {
        if !self.split {
            return Ok(None);
        }
        let guard = open_lock(
            &self.path.with_file_name(leader::TRANSACTION),
            !self.leader.elected(),
        )?;
        guard.try_lock()?;
        self.check_leader()?;
        let entries = Self::read(&self.path, false)?;
        *self.state.lock().unwrap() = ScheduleState {
            entries,
            unsaved: false,
        };
        Ok(Some(guard))
    }
    pub fn project_lock(&self, shared: bool) -> Result<Option<fs::File>> {
        if !self.split {
            return Ok(None);
        }
        Ok(Some(lock_file(
            &self.path.with_file_name(".pipelark-project"),
            shared,
        )?))
    }
    pub fn live_ids(&self) -> Result<Vec<String>> {
        if !self.split {
            return Ok(Vec::new());
        }
        let mut ids = Vec::new();
        for entry in fs::read_dir(self.path.parent().unwrap())? {
            let name = entry?.file_name();
            if let Some(id) = name
                .to_str()
                .and_then(|n| n.strip_prefix(".pipelark-status-"))
                && self.live_path(id).is_some()
            {
                ids.push(id.to_owned());
            }
        }
        Ok(ids)
    }
    pub fn live_path(&self, id: &str) -> Option<PathBuf> {
        (self.split
            && !id.is_empty()
            && id.chars().all(|c| c.is_alphanumeric() || "_-".contains(c)))
        .then(|| self.path.with_file_name(format!(".pipelark-status-{id}")))
    }
    pub fn run_lock(&self, id: &str) -> Result<Option<fs::File>> {
        Self::lock_pipeline(&self.path, id).map(Some)
    }
    fn lock_pipeline(path: &std::path::Path, id: &str) -> Result<fs::File> {
        ensure!(
            id.chars().all(|c| c.is_alphanumeric() || "_-".contains(c)),
            "Invalid pipeline"
        );
        lock_file(&path.with_file_name(format!(".pipelark-run-{id}")), false)
    }
    // Called under the pipeline lock before launching a scheduled worker.
    // History retention can remove both events while the minute is still eligible.
    pub fn claim_minute(&self, id: &str, minute: i64) -> Result<()> {
        let path = self.path.with_file_name(format!(".pipelark-minutes-{id}"));
        let mut minutes: Vec<i64> = if crate::history::private_file_exists(&path)? {
            serde_json::from_slice(&fs::read(&path)?)?
        } else {
            Vec::new()
        };
        ensure!(
            !minutes.contains(&minute),
            "Scheduled minute already claimed"
        );
        let cutoff = now_seconds() / 60 - WINDOW_MINUTES;
        minutes.retain(|&m| m > cutoff);
        minutes.push(minute);
        let mut file = NamedTempFile::new_in(self.path.parent().unwrap())?;
        file.write_all(&serde_json::to_vec(&minutes)?)?;
        file.as_file().sync_all()?;
        self.check_leader()?;
        file.persist(path)?;
        self.directory.sync_all()?;
        self.check_leader()
    }
    fn save(&self, state: &mut ScheduleState) -> Result<()> {
        state.unsaved = true;
        let mut file = NamedTempFile::new_in(self.path.parent().unwrap())?;
        file.write_all(&serde_json::to_vec_pretty(&state.entries)?)?;
        file.as_file().sync_all()?;
        self.check_leader()?;
        file.persist(&self.path)?;
        self.directory.sync_all()?;
        state.unsaved = false;
        Ok(())
    }
    pub fn held(&self, id: &str) -> bool {
        self.state
            .lock()
            .unwrap()
            .entries
            .get(id)
            .is_some_and(|s| s.queue.last_uncertain.is_some())
    }

    /// True while a backfill of `id` should leave the next slot to a scheduled start.
    /// Split roles must refresh the state with `transaction()` or `settings()` first.
    /// Starts that cannot proceed never count: held, busy, failing their worker check,
    /// or left behind by a scheduler that stopped scanning. After a failed check, `id`
    /// still yields to its own start once the retry is due. Another failure postpones it.
    /// Claim storage is shared, so a due retry blocked by it counts for every pipeline.
    pub fn should_yield(&self, id: &str) -> bool {
        let seconds = now_seconds();
        let now = seconds / 60;
        let ready: Vec<String> = {
            let state = self.state.lock().unwrap();
            if state.unsaved {
                return false;
            }
            state
                .entries
                .iter()
                // Split roles have separate slots and only share the pipeline lock.
                .filter(|(other, s)| {
                    (!self.split || *other == id)
                        && s.enabled
                        && s.queue.last_uncertain.is_none()
                        && (s.queue.preflight_error.is_none()
                            || ((*other == id
                                || s.queue.preflight_error.as_deref() == Some(CLAIM_STORAGE))
                                && s.queue.retry_due(seconds)))
                        && s.queue.checked_through.is_some_and(|m| m >= now - 2)
                        && s.queue
                            .pending
                            .front()
                            .is_some_and(|&m| m <= now && m > now - WINDOW_MINUTES)
                })
                .map(|(other, _)| other.clone())
                .collect()
        };
        ready.iter().any(|other| self.run_lock(other).is_ok())
    }

    pub async fn finish(&self, id: &str, minute: i64) {
        let _guard = self.dispatch.lock().await;
        for _ in 0..20 {
            if self.leader.lost() {
                break;
            }
            if let Ok(_transaction) = self.transaction() {
                let mut state = self.state.lock().unwrap();
                if let Some(s) = state.entries.get_mut(id)
                    && s.queue.last_uncertain == Some(minute)
                {
                    s.queue.last_uncertain = None;
                    if let Err(error) = self.save(&mut state) {
                        eprintln!("Cannot persist schedule completion for {id}: {error}");
                    }
                }
                return;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        eprintln!("Cannot clear scheduled start for {id} at minute {minute}. Check History");
    }

    pub(crate) async fn admission_guard(&self) -> tokio::sync::MutexGuard<'_, ()> {
        self.dispatch.lock().await
    }

    pub(crate) fn revision(&self, id: &str) -> Option<u64> {
        self.state
            .lock()
            .unwrap()
            .entries
            .get(id)
            .map(|s| s.revision)
    }

    pub fn defaults(&self, id: &str) -> (Map<String, Value>, bool, Option<String>) {
        self.state
            .lock()
            .unwrap()
            .entries
            .get(id)
            .map(|s| {
                (
                    s.parameters.clone(),
                    s.hold_on_failure.unwrap_or(false),
                    s.schedule_name.clone(),
                )
            })
            .unwrap_or_default()
    }
    #[cfg(unix)]
    fn next(
        &self,
        runs: &Runs,
        tried: &HashMap<String, Instant>,
        yielded: &HashMap<String, Duration>,
        expired: &mut BTreeSet<String>,
    ) -> Result<Option<(String, u64)>> {
        let _transaction = self.transaction()?;
        let seconds = now_seconds();
        let now = seconds / 60;
        let mut state = self.state.lock().unwrap();
        let mut available = MAX_PENDING;
        let mut changed = state.unsaved;
        for (id, s) in &mut state.entries {
            let q = &mut s.queue;
            while q
                .pending
                .front()
                .is_some_and(|&m| m <= now - WINDOW_MINUTES)
            {
                q.pending.pop_front();
                q.dropped += 1;
                expired.insert(id.clone());
                changed = true;
            }
            if q.pending.is_empty() && (q.retry_at.is_some() || q.preflight_error.is_some()) {
                q.retry_at = None;
                q.preflight_error = None;
                changed = true;
            }
            available -= q.pending.len();
        }
        let mut ready = Vec::new();
        for (id, s) in &mut state.entries {
            if !s.enabled {
                continue;
            }
            if s.queue.checked_through.is_none_or(|m| m < now) {
                let before = (s.queue.dropped, s.queue.coverage_gap);
                s.scan(now, &mut available)?;
                if (s.queue.dropped, s.queue.coverage_gap) != before {
                    expired.insert(id.clone());
                }
                changed = true;
            }
            if s.queue.last_uncertain.is_none()
                && s.queue.retry_due(seconds)
                && !tried.contains_key(id)
                && let Some(&minute) = s.queue.pending.front()
                && minute <= now
            {
                ready.push((
                    !yielded.contains_key(id),
                    s.queue.last_attempt_at,
                    minute,
                    id.clone(),
                    s.revision,
                    s.queue
                        .preflight_error
                        .as_ref()
                        .is_some_and(|reason| reason != CLAIM_STORAGE),
                ));
            }
        }
        if changed {
            self.save(&mut state)?;
        }
        // Due minutes were queued above. Leave them there and contact no worker.
        if Self::maintenance_since(&self.path)?.is_some() {
            return Ok(None);
        }
        ready.sort_unstable();
        // Another process may hold the run lock. Skip it before opening SSH.
        // An open incident needs no slot to check whether its worker is back.
        Ok(ready
            .into_iter()
            .find(|(_, _, _, id, _, incident)| {
                (runs.can_start(id) || (*incident && !runs.active(id))) && self.run_lock(id).is_ok()
            })
            .map(|(_, _, _, id, revision, _)| (id, revision)))
    }

    // The other controller holds the transaction briefly. Do not waste a preflight on that.
    #[cfg(unix)]
    async fn wait_transaction(&self) -> Result<Option<fs::File>> {
        for _ in 0..20 {
            if let Ok(guard) = self.transaction() {
                return Ok(guard);
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        self.transaction()
    }

    #[cfg(unix)]
    async fn preflight(project: Project, id: String) -> Result<crate::source::Revision> {
        let mut revision = project.revision().await?;
        // admit() rejects an invalid plan with 422, before the durable claim.
        if crate::plan::load(&revision.project.root, &id).is_ok() {
            revision.session = revision.project.prepare_remote(&id).await?;
        }
        Ok(revision)
    }

    // Returns true when this failure opens a new incident.
    #[cfg(unix)]
    async fn postpone(&self, id: &str, expected: u64, reason: &str) -> Result<bool> {
        let _guard = self.dispatch.lock().await;
        let _transaction = self.wait_transaction().await?;
        let mut state = self.state.lock().unwrap();
        let Some(s) = state
            .entries
            .get_mut(id)
            .filter(|s| s.revision == expected && !s.queue.pending.is_empty())
        else {
            return Ok(false);
        };
        let q = &mut s.queue;
        let before = q.clone();
        let opened = q.defer(reason);
        if let Err(error) = self.save(&mut state) {
            state.entries.get_mut(id).unwrap().queue = before;
            return Err(error);
        }
        Ok(opened)
    }

    // The worker answered but no slot was free. Close the incident so backfills yield to it.
    #[cfg(unix)]
    async fn recovered(&self, id: &str, expected: u64) -> Result<()> {
        let _guard = self.dispatch.lock().await;
        let _transaction = self.wait_transaction().await?;
        let mut state = self.state.lock().unwrap();
        let Some(s) = state.entries.get_mut(id).filter(|s| {
            s.revision == expected
                && s.queue
                    .preflight_error
                    .as_ref()
                    .is_some_and(|reason| reason != CLAIM_STORAGE)
        }) else {
            return Ok(());
        };
        s.queue.preflight_error = None;
        s.queue.retry_at = None;
        self.save(&mut state)
    }

    // Returns false when every run slot was taken during the preflight.
    #[cfg(unix)]
    async fn dispatch_one(
        &self,
        project: &Project,
        runs: &Runs,
        id: &str,
        expected: u64,
        mut revision: crate::source::Revision,
        previous: &crate::storage::LatestMinutes,
    ) -> Result<bool> {
        // Maintenance can begin during the preflight. The minute is still queued here.
        if runs.active(id) || self.paused() {
            return Ok(true);
        }
        let Ok(permit) = runs.reserve() else {
            return Ok(false);
        };
        self.check_leader()?;
        // Serialize edits with admission. admit() reads defaults under the state lock.
        let _guard = self.dispatch.lock().await;
        project.verify_revision(&revision).await?;
        let _transaction = self.wait_transaction().await?;
        if let Some(session) = revision.session.as_mut()
            && !matches!(session.child.try_wait(), Ok(None))
        {
            drop(_transaction);
            drop(_guard);
            drop(permit);
            if self
                .postpone(id, expected, "Remote worker unavailable")
                .await?
            {
                crate::alerts::preflight(project, id);
            }
            return Ok(true);
        }
        let (minute, before) = {
            let mut state = self.state.lock().unwrap();
            let Some(s) = state.entries.get_mut(id) else {
                return Ok(true);
            };
            let q = &mut s.queue;
            let Some(&minute) = q
                .pending
                .front()
                .filter(|_| s.enabled && s.revision == expected && q.last_uncertain.is_none())
            else {
                return Ok(true);
            };
            let now = now_seconds();
            if minute <= now / 60 - WINDOW_MINUTES || minute > now / 60 {
                return Ok(true);
            }
            let before = q.clone();
            q.pending.pop_front();
            q.last_attempt_at = Some(now);
            q.last_status = None;
            q.preflight_error = None;
            q.retry_at = None;
            // A crash after this write cannot safely distinguish a start from a rejection.
            q.last_uncertain = Some(minute);
            if let Err(error) = self.save(&mut state) {
                state.entries.get_mut(id).unwrap().queue = before;
                return Err(error);
            }
            // FIFO dispatch cannot normally go backwards, even if retention removed the exact slot.
            if let Some(latest) = previous
                .get(id)
                .copied()
                .max(self.review_through)
                .filter(|&seen| minute <= seen)
            {
                eprintln!(
                    "Restored minute {minute} for {id} is at or before the review cutoff {latest}. Review the destination before releasing the queue."
                );
                return Ok(true);
            }
            (minute, before)
        };
        self.check_leader()?;
        let status = runs::admit(
            runs.clone(),
            id.to_owned(),
            revision,
            permit,
            None,
            None,
            Some(minute),
        )
        .status();
        let mut state = self.state.lock().unwrap();
        let q = &mut state.entries.get_mut(id).unwrap().queue;
        if status == StatusCode::PRECONDITION_FAILED {
            // Keep the hold persisted before admission, including on a storage error.
            return Ok(true);
        }
        if status == StatusCode::INSUFFICIENT_STORAGE {
            // Nothing was claimed. Restoring the queue also keeps the backoff growing.
            *q = before;
            let opened = q.defer(CLAIM_STORAGE);
            q.last_status = Some(status.as_u16());
            let saved = self.save(&mut state);
            drop(state);
            if opened {
                crate::alerts::preflight(project, id);
            }
            return saved.map(|()| true);
        }
        if status != StatusCode::ACCEPTED {
            q.last_uncertain = None;
        }
        q.last_status = Some(status.as_u16());
        let mut opened = false;
        match status {
            StatusCode::CONFLICT => q.pending.push_front(minute),
            StatusCode::ACCEPTED => {
                q.last_accepted = Some(minute);
                q.last_rejection_reason = None;
                q.rejection_notice_pending = false;
            }
            _ => {
                let reason = rejection_reason(status);
                q.last_rejected = Some(minute);
                opened = q.last_rejection_reason.replace(reason.to_owned()).is_none()
                    || q.rejection_notice_pending;
                q.rejection_notice_pending = false;
                eprintln!("Schedule rejected for {id} at minute {minute} ({status}): {reason}");
            }
        }
        let saved = self.save(&mut state);
        drop(state);
        if opened
            && std::env::var_os("PIPELARK_ALERTS_FILE").is_some()
            && !crate::alerts::rejected(project, id)
        {
            // The transaction still excludes schedule edits. Retry on the next rejection.
            let mut state = self.state.lock().unwrap();
            state
                .entries
                .get_mut(id)
                .unwrap()
                .queue
                .rejection_notice_pending = true;
            self.save(&mut state)?;
        }
        saved.map(|()| true)
    }

    // Announces each held minute once, however the hold began. A run still in progress
    // keeps its lock. The marker file prevents another notice after a restart.
    // A notice that was not queued keeps the time of its last attempt and is retried.
    #[cfg(unix)]
    fn announce_held(
        &self,
        project: &Project,
        runs: &Runs,
        announced: &mut HashMap<String, (i64, Option<Instant>)>,
    ) {
        let holds: Vec<(String, i64)> = {
            let state = self.state.lock().unwrap();
            let held = |(id, s): (&String, &Schedule)| Some((id.clone(), s.queue.last_uncertain?));
            state.entries.iter().filter_map(held).collect()
        };
        for (id, minute) in holds {
            let known = announced.get(&id).filter(|(seen, _)| *seen == minute);
            let repeated = known.is_some();
            // Check the hold again after the lock. The run may have just finished.
            if known.is_some_and(|(_, tried)| tried.is_none_or(|at| at.elapsed() < HELD_RETRY))
                || runs.active(&id)
                || self.run_lock(&id).is_err()
                || !self.held(&id)
            {
                continue;
            }
            let path = self.path.with_file_name(format!(".pipelark-held-{id}"));
            let text = minute.to_string();
            if fs::read_to_string(&path).is_ok_and(|seen| seen == text) {
                announced.insert(id, (minute, None));
                continue;
            }
            if !repeated {
                eprintln!("Review required for {id} at minute {minute}. Later starts stay queued");
            }
            if !crate::alerts::held(project, &id) {
                announced.insert(id, (minute, Some(Instant::now())));
                continue;
            }
            announced.insert(id.clone(), (minute, None));
            let mark = || -> Result<()> {
                let mut file = NamedTempFile::new_in(self.path.parent().unwrap())?;
                file.write_all(text.as_bytes())?;
                file.as_file().sync_all()?;
                file.persist(&path)?;
                Ok(())
            };
            if let Err(error) = mark() {
                eprintln!("Review notice for {id} may repeat after a restart: {error}");
            }
        }
    }

    #[cfg(unix)]
    pub async fn watch(self, project: Project, runs: Runs) {
        // A standby may have waited since the initial restore check in main.
        let previous = loop {
            if self.check_leader().is_err() {
                return;
            }
            let snapshot = async {
                if self.leader.elected() {
                    crate::storage::verify_restore(&project.workspace).await?;
                }
                crate::storage::latest_minutes_since(
                    &project.workspace,
                    now_seconds() / 60 - WINDOW_MINUTES,
                )
                .await
            };
            match snapshot.await {
                Ok(slots) => break slots,
                Err(error) => {
                    eprintln!("Scheduled starts paused. Cannot check run history: {error}")
                }
            }
            tokio::time::sleep(Duration::from_secs(5)).await;
        };
        // Dropping the set on return also kills its SSH sessions.
        let mut preflights = tokio::task::JoinSet::new();
        let mut active: HashMap<tokio::task::Id, (String, u64, Instant)> = HashMap::new();
        let mut tried: HashMap<String, Instant> = HashMap::new();
        // Ready pipelines that lost the slot go first. Others wait for them, but only for as
        // long as the last successful check took, in case the worker fails now.
        let mut yielded: HashMap<String, Duration> = HashMap::new();
        // Kept until the drop is on disk, even if a save fails in between.
        let mut expired = BTreeSet::new();
        let mut announced = HashMap::new();
        while self.check_leader().is_ok() {
            tried.retain(|id, at| at.elapsed() < TICK || active.values().any(|(a, _, _)| a == id));
            let turn = active
                .values()
                .any(|(a, _, since)| yielded.get(a).is_some_and(|limit| since.elapsed() < *limit));
            let mut pause = if turn { HEDGE } else { TICK };
            let next = self.next(&runs, &tried, &yielded, &mut expired);
            if next.is_ok() {
                self.announce_held(&project, &runs, &mut announced);
                for id in std::mem::take(&mut expired) {
                    crate::alerts::expired(&project, &id);
                    eprintln!(
                        "Scheduled starts dropped or never checked for {id}. Review its queue, then preview a backfill"
                    );
                }
            }
            match next {
                Ok(Some((id, revision)))
                    if !runs.is_draining()
                        && active.len() < MAX_PREFLIGHTS
                        && (!turn || yielded.contains_key(&id)) =>
                {
                    let task = preflights.spawn(Self::preflight(project.clone(), id.clone()));
                    tried.insert(id.clone(), Instant::now());
                    active.insert(task.id(), (id, revision, Instant::now()));
                    pause = HEDGE;
                }
                Ok(_) => {}
                Err(error) => eprintln!("Cannot update schedule queue: {error}"),
            }
            let finished = tokio::select! {
                Some(finished) = preflights.join_next_with_id() => finished,
                _ = tokio::time::sleep(pause) => continue,
            };
            let (task, result) = match finished {
                Ok(done) => done,
                Err(error) => (error.id(), Err(error.into())),
            };
            let Some((id, expected, since)) = active.remove(&task) else {
                continue;
            };
            let limit = since.elapsed() + HEDGE;
            yielded.remove(&id);
            let revision = match result {
                Ok(revision) => revision,
                Err(error) => {
                    eprintln!("Scheduled minute still pending for {id}: {error}");
                    match self.postpone(&id, expected, preflight_reason(&error)).await {
                        Ok(true) => {
                            crate::alerts::preflight(&project, &id);
                            eprintln!("Preflight incident opened for {id}. Retrying with backoff");
                        }
                        Ok(false) => {}
                        Err(error) => eprintln!("Cannot record preflight for {id}: {error}"),
                    }
                    continue;
                }
            };
            match self
                .dispatch_one(&project, &runs, &id, expected, revision, &previous)
                .await
            {
                Ok(true) => {}
                Ok(false) => {
                    if let Err(error) = self.recovered(&id, expected).await {
                        eprintln!("Cannot record recovery for {id}: {error}");
                    }
                    yielded.insert(id, limit);
                }
                Err(error) => eprintln!("Cannot dispatch scheduled start for {id}: {error}"),
            }
        }
    }
}

/// Reports maintenance for the pipelines the caller can view. Only an operator can change it,
/// and Studio has no operator role when team access or native sign-in is configured.
pub async fn maintenance(
    State((_, runs)): State<(Project, Runs)>,
    access: Option<Extension<Access>>,
    update: Option<Json<MaintenanceUpdate>>,
) -> Response {
    let Some(store) = &runs.schedule else {
        return (
            StatusCode::NOT_FOUND,
            "Maintenance requires PIPELARK_SCHEDULE_FILE",
        )
            .into_response();
    };
    if let Some(Json(update)) = update {
        if access.is_some()
            || env::var_os("PIPELARK_ACCESS_FILE").is_some()
            || crate::auth::enabled()
        {
            return (StatusCode::FORBIDDEN, "Operator access required").into_response();
        }
        if crate::studio::recovery() {
            return (
                StatusCode::CONFLICT,
                "Recovery mode blocks maintenance changes",
            )
                .into_response();
        }
        if let Err(error) = Store::set_maintenance(&store.path, update.enabled).await {
            eprintln!("Cannot change maintenance mode: {error:#}");
            return (
                StatusCode::SERVICE_UNAVAILABLE,
                "Maintenance change unconfirmed. Reload its state before continuing.",
            )
                .into_response();
        }
    }
    let visible = |id: &str| access.as_ref().is_none_or(|a| a.allows(id, "view"));
    match Store::maintenance_report(&store.path, visible) {
        Ok(data) => Json(data).into_response(),
        Err(error) => {
            eprintln!("Cannot report maintenance mode: {error:#}");
            (
                StatusCode::SERVICE_UNAVAILABLE,
                "Cannot read maintenance mode. Check schedule storage.",
            )
                .into_response()
        }
    }
}

pub async fn settings(
    State((project, runs)): State<(Project, Runs)>,
    Path(id): Path<String>,
    access: Option<Extension<Access>>,
    update: Option<Json<Schedule>>,
) -> Response {
    let Some(store) = &runs.schedule else {
        return StatusCode::NOT_FOUND.into_response();
    };
    if access.is_some_and(|a| !a.allows(&id, "run") || !a.allows(&id, "schedule")) {
        return StatusCode::FORBIDDEN.into_response();
    }
    if crate::studio::recovery() && update.as_ref().is_some_and(|s| s.enabled) {
        return (
            StatusCode::CONFLICT,
            "Recovery mode blocks schedule activation",
        )
            .into_response();
    }
    if update.as_ref().is_some_and(|s| s.enabled) {
        let Ok(revision) = project.revision().await else {
            return (
                StatusCode::CONFLICT,
                "Sync a revision before enabling this schedule.",
            )
                .into_response();
        };
        if crate::plan::load(&revision.project.root, &id).is_err() {
            return (
                StatusCode::UNPROCESSABLE_ENTITY,
                "Review the pipeline plan before scheduling.",
            )
                .into_response();
        }
    }
    let _guard = store.dispatch.lock().await;
    let Ok(_transaction) = store.transaction() else {
        return (
            StatusCode::SERVICE_UNAVAILABLE,
            "Schedule is busy or unavailable. Reload settings.",
        )
            .into_response();
    };
    let mut state = store.state.lock().unwrap();
    let mut current = state.entries.get(&id).cloned().unwrap_or_default();
    let review = current
        .queue
        .last_uncertain
        .filter(|_| !runs.active(&id) && store.run_lock(&id).is_ok());
    if let Some(Json(mut s)) = update {
        if s.revision != current.revision {
            return (StatusCode::CONFLICT, "Schedule changed. Reopen settings.").into_response();
        }
        s.schedule_name = s
            .schedule_name
            .or_else(|| current.schedule_name.clone())
            .map(|name| name.trim().to_owned())
            .filter(|name| !name.is_empty());
        if s.schedule_name
            .as_ref()
            .is_some_and(|name| name.chars().count() > 96 || name.chars().any(char::is_control))
        {
            return (
                StatusCode::UNPROCESSABLE_ENTITY,
                "Use a single line of up to 96 characters for the schedule name.",
            )
                .into_response();
        }
        if crate::studio::recovery()
            && (!current.enabled
                || s.schedule_name != current.schedule_name
                || s.acknowledge_minute.is_some()
                || s.times != current.times
                || s.days != current.days
                || s.calendar != current.calendar
                || s.parameters != current.parameters
                || s.hold_on_failure != current.hold_on_failure)
        {
            return (
                StatusCode::CONFLICT,
                "Recovery mode only permits pausing an existing schedule",
            )
                .into_response();
        }
        let releasing = s.acknowledge_minute.take();
        if let Some(minute) = releasing {
            if review != Some(minute) {
                return (
                    StatusCode::CONFLICT,
                    "Review the current scheduled start first.",
                )
                    .into_response();
            }
            current.queue.last_uncertain = None;
        }
        s.times.sort();
        s.times.dedup();
        s.days.sort();
        s.days.dedup();
        if (s.enabled && (s.times.is_empty() || (s.days.is_empty() && s.calendar.is_none())))
            || s.calendar
                .as_ref()
                .is_some_and(|c| !c.valid() || !s.days.is_empty())
            || s.days.iter().any(|d| !(0..=6).contains(d))
            || s.times.len() > 24
            || s.times.iter().any(|t| {
                !matches!(
                    t.as_bytes(),
                    [b'0'..=b'1', b'0'..=b'9', b':', b'0'..=b'5', b'0'..=b'9']
                        | [b'2', b'0'..=b'3', b':', b'0'..=b'5', b'0'..=b'9']
                )
            })
            || s.parameters.keys().any(|k| {
                matches!(
                    k.as_str(),
                    "execution_partition"
                        | "retry"
                        | "pipelark_scheduled_minute"
                        | "__pipelark_trigger"
                )
            })
            || !id.chars().all(|c| c.is_alphanumeric() || "_-".contains(c))
        {
            return (
                StatusCode::UNPROCESSABLE_ENTITY,
                "Check the plan, calendar, days, times and reserved parameters.",
            )
                .into_response();
        }
        let now = now_seconds() / 60;
        let edited = s.times != current.times
            || s.days != current.days
            || s.calendar != current.calendar
            || s.parameters != current.parameters;
        if s.check_now || s.review_gap.is_some() {
            if edited
                || releasing.is_some()
                || s.enabled != current.enabled
                || s.schedule_name != current.schedule_name
                || s.hold_on_failure
                    .is_some_and(|hold| hold != current.hold_on_failure.unwrap_or(false))
            {
                return (
                    StatusCode::UNPROCESSABLE_ENTITY,
                    "Send check_now or review_gap without other schedule changes.",
                )
                    .into_response();
            }
            if s.review_gap.is_some() && s.review_gap != current.queue.coverage_gap {
                return (
                    StatusCode::CONFLICT,
                    "The unchecked interval changed or was already reviewed. Reopen the schedule.",
                )
                    .into_response();
            }
            if s.check_now && current.queue.last_uncertain.is_some() {
                return (
                    StatusCode::CONFLICT,
                    "A scheduled start is in progress or awaiting review. Check it first.",
                )
                    .into_response();
            }
            if s.check_now && (current.queue.pending.is_empty() || current.queue.retry_at.is_none())
            {
                return (StatusCode::CONFLICT, "No worker retry is waiting.").into_response();
            }
            let old = current.clone();
            if s.review_gap.is_some() {
                current.queue.coverage_gap = None;
            }
            // Only the wait ends. The scheduler still runs every check before the start.
            if s.check_now {
                current.queue.retry_at = None;
            }
            state.entries.insert(id.clone(), current);
            if store.save(&mut state).is_err() {
                state.entries.insert(id, old);
                return (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "Could not save schedule.",
                )
                    .into_response();
            }
            return StatusCode::NO_CONTENT.into_response();
        }
        let reset = !s.enabled || !current.enabled || edited;
        let expected = s.expected_pending.take();
        if (reset || releasing.is_some())
            && expected
                .as_ref()
                .is_some_and(|seen| *seen != current.queue.pending)
        {
            return (
                StatusCode::CONFLICT,
                "Queued starts changed. Reopen the schedule and review the pending times.",
            )
                .into_response();
        }
        // Pausing or replacing the rule clears a gap already shown. The scan below can find a new one.
        if reset {
            current.queue.coverage_gap = None;
        }
        // Count starts that came due since the last pass before cancelling them.
        #[cfg(unix)]
        if reset && current.enabled && current.queue.checked_through.is_none_or(|m| m < now) {
            let mut available = PER_PIPELINE;
            if current.scan(now, &mut available).is_err() {
                return StatusCode::INTERNAL_SERVER_ERROR.into_response();
            }
            if !crate::studio::recovery()
                && expected.is_some_and(|seen| seen != current.queue.pending)
            {
                return (
                    StatusCode::CONFLICT,
                    "A start just came due. Wait for the next scheduler pass and reopen the schedule.",
                ).into_response();
            }
        }
        s.hold_on_failure = s.hold_on_failure.or(current.hold_on_failure);
        s.last = current.last;
        s.queue = current.queue;
        // Saving without changes is how an operator asks for a check right after a repair.
        s.queue.retry_at = None;
        s.queue.last_rejection_reason = None;
        s.queue.rejection_notice_pending = false;
        if reset {
            s.queue.cancelled += s.queue.pending.len() as u64;
            s.queue.pending.clear();
            s.queue.preflight_error = None;
            // Recover from a clock that ran far ahead. Smaller steps keep the replay guard.
            if s.last.is_some_and(|m| m > now + WINDOW_MINUTES) {
                s.last = Some(now);
            }
            s.queue.checked_through = Some(if s.enabled && !state.entries.contains_key(&id) {
                now - 1
            } else {
                now
            });
        }
        s.revision += 1;
        let old = state.entries.insert(id.clone(), s);
        if store.save(&mut state).is_err() {
            if let Some(old) = old {
                state.entries.insert(id, old);
            } else {
                state.entries.remove(&id);
            }
            return (
                StatusCode::INTERNAL_SERVER_ERROR,
                "Could not save schedule.",
            )
                .into_response();
        }
        return StatusCode::NO_CONTENT.into_response();
    }
    #[cfg(unix)]
    let clock = {
        let stamp = now_seconds() as libc::time_t;
        let mut local: libc::tm = unsafe { std::mem::zeroed() };
        (!unsafe { libc::localtime_r(&stamp, &mut local) }.is_null()).then(|| {
            (
                format!(
                    "{:04}-{:02}-{:02}",
                    local.tm_year + 1900,
                    local.tm_mon + 1,
                    local.tm_mday
                ),
                format!("{:02}:{:02}", local.tm_hour, local.tm_min),
            )
        })
    };
    #[cfg(not(unix))]
    let clock: Option<(String, String)> = None;
    let mut settings = json!(current);
    let mut queue = settings.as_object_mut().unwrap().remove("queue").unwrap();
    queue["review_minute"] = json!(review);
    queue["depth"] = json!(current.queue.pending.len());
    queue["unsaved"] = json!(state.unsaved);
    queue["preflight_error"] = json!(current.queue.preflight_error);
    queue["last_rejection_reason"] = json!(current.queue.last_rejection_reason);
    queue["retry_at"] = json!(current.queue.retry_at);
    queue["coverage_gap"] = json!(current.queue.coverage_gap);
    Json(json!({
        "settings": settings,
        "server_minute": now_seconds() / 60,
        "server_date": clock.as_ref().map(|c| &c.0),
        "server_time": clock.as_ref().map(|c| &c.1),
        "zone": env::var("TZ").unwrap_or_else(|_| "Server local time".to_owned()),
        "queue": queue,
    }))
    .into_response()
}

#[cfg(all(test, unix))]
#[test]
fn calendar_queue_replay() {
    let end = 29_000_000;
    let mut s = Schedule {
        enabled: true,
        calendar: Some(crate::calendar::Calendar::Interval {
            every: 1,
            start: "2000-01-01".into(),
        }),
        times: (0..24).map(|hour| format!("{hour:02}:00")).collect(),
        ..Default::default()
    };
    s.queue.checked_through = Some(end - 7 * WINDOW_MINUTES);
    let mut capacity = 3;
    s.scan(end, &mut capacity).unwrap();
    assert_eq!(s.queue.pending.len(), 3);
    assert_eq!(s.queue.dropped, 21);
    assert_eq!(capacity, 0);
    assert!(s.queue.pending.iter().all(|&m| m > end - WINDOW_MINUTES));
    let snapshot = serde_json::to_vec(&s).unwrap();
    let mut restored: Schedule = serde_json::from_slice(&snapshot).unwrap();
    restored.scan(end, &mut capacity).unwrap();
    assert_eq!(serde_json::to_vec(&restored).unwrap(), snapshot);
}
