use crate::{BlockEvent, Project, plan};
use axum::{
    Json,
    extract::{Path, State},
    http::{HeaderMap, StatusCode, header},
    response::{IntoResponse, Response},
};
use serde::Serialize;
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::{fs, io::Write, path::PathBuf, time::Duration};
use tempfile::NamedTempFile;
use tokio::sync::{OwnedSemaphorePermit, RwLock, Semaphore, TryAcquireError, oneshot};

#[path = "claims.rs"]
mod claims;

/// Extra time for stopped runs to end their workers and record it, while the runtime is alive.
const STOP_LIMIT: Duration = Duration::from_secs(2);
const CLOSING: &str = "Controller shutting down. Nothing was started. Try again after it restarts.";

#[derive(Default, Serialize)]
struct Run {
    pipeline: String,
    revision: Option<String>,
    partition: String,
    blocks: Vec<String>,
    attempts: Vec<u64>,
    completed: usize,
    started_ms: u64,
    scheduled_minute: Option<i64>,
    schedule_name: Option<String>,
    stage_ms: Vec<u64>,
    stage_start_ms: Option<u64>,
    progress_ms: u64,
    state: &'static str,
    message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    error_line: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    error_kind: Option<String>,
    #[serde(skip)]
    stop: Option<oneshot::Sender<()>>,
    // Stopped by the shutdown, not by a person. Its scheduled minute stays held.
    #[serde(skip)]
    interrupted: bool,
}

// The two controllers share one latest snapshot per pipeline. Only the
// holder of the run lock publishes status. Stop requests carry the partition.
struct Live(PathBuf);

impl Live {
    fn write(path: &std::path::Path, value: &impl Serialize) -> anyhow::Result<()> {
        let file = NamedTempFile::new_in(path.parent().unwrap())?;
        file.as_file().write_all(&serde_json::to_vec(value)?)?;
        file.persist(path)?;
        Ok(())
    }
    fn publish(&self, run: &Run) {
        if let Err(error) = Self::write(&self.0, run) {
            eprintln!("Cannot share run progress: {error}");
        }
    }
    fn read(
        &self,
        store: &crate::schedule::Store,
        id: &str,
    ) -> anyhow::Result<Option<serde_json::Value>> {
        if !self.0.try_exists()? {
            return Ok(None);
        }
        let mut data: serde_json::Value = serde_json::from_slice(&fs::read(&self.0)?)?;
        anyhow::ensure!(data["pipeline"] == id, "Unexpected shared pipeline");
        if matches!(data["state"].as_str(), Some("running" | "stopping"))
            && store.run_lock(id).is_ok()
        {
            data["state"] = serde_json::json!("unknown");
            data["message"] = serde_json::json!(
                "Controller disconnected. Check the worker and destination before retrying."
            );
        } else if data["state"] == "running"
            && let Ok(bytes) = fs::read(self.stop_path())
            && serde_json::from_slice::<String>(&bytes).is_ok_and(|p| data["partition"] == p)
        {
            data["state"] = serde_json::json!("stopping");
            data["message"] = serde_json::json!("Waiting for the executor to confirm shutdown");
        }
        Ok(Some(data))
    }
    fn stop_path(&self) -> PathBuf {
        self.0.with_extension("stop")
    }
    async fn stopped(&self, partition: &str) {
        let path = self.stop_path();
        loop {
            tokio::time::sleep(Duration::from_millis(350)).await;
            if let Ok(contents) = tokio::fs::read(&path).await
                && serde_json::from_slice::<String>(&contents).is_ok_and(|s| s == partition)
            {
                return;
            }
        }
    }
}

#[derive(Clone)]
pub struct Runs {
    pub schedule: Option<crate::schedule::Store>,
    latest: Arc<Mutex<HashMap<String, Run>>>,
    permits: Arc<Semaphore>,
    // Each run task holds a read guard until its final notification.
    tasks: Arc<RwLock<()>>,
    limit: u32,
}

impl Default for Runs {
    fn default() -> Self {
        Self::new(1)
    }
}

/// Reads the shutdown limit. The default plus `STOP_LIMIT` is Docker's 10 second stop timeout.
pub fn drain_limit() -> anyhow::Result<Duration> {
    let seconds = std::env::var("PIPELARK_DRAIN_SECONDS")
        .unwrap_or_else(|_| "8".into())
        .parse::<u64>()
        .ok()
        .filter(|seconds| *seconds <= 86_400);
    anyhow::ensure!(
        seconds.is_some(),
        "PIPELARK_DRAIN_SECONDS must be 0 to 86400"
    );
    Ok(Duration::from_secs(seconds.unwrap_or_default()))
}

impl Runs {
    pub fn new(limit: u32) -> Self {
        Self {
            schedule: None,
            latest: Default::default(),
            permits: Arc::new(Semaphore::new(limit as usize)),
            tasks: Default::default(),
            limit,
        }
    }
    fn live(&self, id: &str) -> Option<Live> {
        self.schedule.as_ref()?.live_path(id).map(Live)
    }
    pub fn can_start(&self, id: &str) -> bool {
        !self.is_draining()
            && self.permits.available_permits() > 0
            && !self.active(id)
            && !self.paused()
    }

    /// True while maintenance blocks new starts. Active runs and source edits continue.
    pub fn paused(&self) -> bool {
        self.schedule.as_ref().is_some_and(|store| store.paused())
    }

    /// True once a shutdown began. No start is accepted until the controller restarts.
    pub fn is_draining(&self) -> bool {
        self.permits.is_closed()
    }

    fn slots_held(&self) -> bool {
        self.permits.available_permits() < self.limit as usize
    }

    async fn idle(&self) {
        // A held slot is a run, a start being checked or a source edit.
        while self.slots_held() {
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        // Only accepted runs remain. They release the slot before notifying.
        drop(self.tasks.write().await);
    }

    /// Refuses new starts and source edits, then waits up to `limit` for accepted work.
    /// At the limit it calls `stop_active` and returns its result. Keep serving HTTP
    /// meanwhile, so progress and Stop still work. Then return from main. `process::exit`
    /// could cut off a refused start before the scheduler puts its minute back in the queue.
    pub async fn drain(&self, limit: Duration) -> bool {
        self.permits.close();
        let deadline = tokio::time::Instant::now() + limit;
        let waited = self.slots_held() || self.tasks.try_write().is_err();
        if waited {
            eprintln!(
                "Shutting down. Waiting up to {}s for active work. {}",
                limit.as_secs(),
                self.running()
            );
        }
        if tokio::time::timeout_at(deadline, self.idle())
            .await
            .is_err()
        {
            eprintln!("Shutdown limit reached.");
            return self.stop_active().await;
        }
        if waited {
            // shortcut: a backfill polls once a second to record its finished minute. Track it
            // here if its history query can take longer than this pause.
            let settled = tokio::time::Instant::now() + Duration::from_secs(2);
            tokio::time::sleep_until(settled.min(deadline)).await;
        }
        true
    }

    /// Stops every active run and waits up to `STOP_LIMIT` for it to end. Call while the
    /// runtime is alive, also when a second signal cuts `drain` short. Returns false when work
    /// is still active. Its end is then unconfirmed and must not be recorded on exit.
    pub async fn stop_active(&self) -> bool {
        // Simultaneous signals can get here before `drain` is polled.
        self.permits.close();
        eprintln!(
            "Stopping active work. {} Check the destination before retrying.",
            self.running()
        );
        for run in self.latest.lock().unwrap().values_mut() {
            if run.request_stop(self.live(&run.pipeline).as_ref()) {
                run.interrupted = true;
            }
        }
        let done = tokio::time::timeout(STOP_LIMIT, self.idle()).await.is_ok();
        if !done {
            eprintln!("Stop unconfirmed. {}", self.running());
        }
        done
    }

    fn running(&self) -> String {
        let latest = self.latest.lock().unwrap();
        let mut ids: Vec<_> = latest
            .values()
            .filter(|run| matches!(run.state, "running" | "stopping"))
            .map(|run| run.pipeline.as_str())
            .collect();
        ids.sort_unstable();
        if ids.is_empty() {
            "No run in progress.".into()
        } else {
            format!("Runs in progress: {}.", ids.join(", "))
        }
    }

    pub fn active(&self, id: &str) -> bool {
        self.latest
            .lock()
            .unwrap()
            .get(id)
            .is_some_and(|run| matches!(run.state, "running" | "stopping"))
    }

    pub fn reserve(&self) -> Result<OwnedSemaphorePermit, TryAcquireError> {
        self.permits.clone().try_acquire_owned()
    }

    pub fn edit(&self) -> anyhow::Result<(OwnedSemaphorePermit, Option<std::fs::File>)> {
        let permit = self.permits.clone().try_acquire_many_owned(self.limit)?;
        let guard = self
            .schedule
            .as_ref()
            .map(|s| s.project_lock(false))
            .transpose()?
            .flatten();
        Ok((permit, guard))
    }
}

pub async fn start(
    State((project, runs)): State<(Project, Runs)>,
    Path(id): Path<String>,
    headers: HeaderMap,
    access: Option<axum::Extension<crate::access::Access>>,
    values: Option<Json<serde_json::Map<String, serde_json::Value>>>,
) -> Response {
    if !headers.get("x-pipelark").is_some_and(|v| v == "run") {
        return StatusCode::FORBIDDEN.into_response();
    }
    let Ok(permit) = runs.reserve() else {
        let reason = if runs.is_draining() {
            CLOSING
        } else {
            "All run slots are busy"
        };
        return (StatusCode::CONFLICT, reason).into_response();
    };
    let revision = match project.revision().await {
        Ok(r) => r,
        Err(e) => return (StatusCode::UNPROCESSABLE_ENTITY, e.to_string()).into_response(),
    };
    if revision.sha.as_deref()
        != headers
            .get("x-pipelark-revision")
            .and_then(|v| v.to_str().ok())
    {
        return (
            StatusCode::PRECONDITION_FAILED,
            "The selected revision changed. Review the new commit before starting.",
        )
            .into_response();
    }
    admit(runs, id, revision, permit, access, values, None)
}

pub fn admit(
    runs: Runs,
    id: String,
    revision: crate::source::Revision,
    permit: OwnedSemaphorePermit,
    access: Option<axum::Extension<crate::access::Access>>,
    values: Option<Json<serde_json::Map<String, serde_json::Value>>>,
    scheduled_minute: Option<i64>,
) -> Response {
    if std::env::var("PIPELARK_DISABLE_RUNS").as_deref() == Ok("1") {
        return (StatusCode::FORBIDDEN, "Runs disabled on this controller").into_response();
    }
    // The caller may have reserved its slot before the shutdown began. Schedules and
    // backfills keep the minute on a conflict.
    let task = match runs.tasks.clone().try_read_owned() {
        Ok(task) if !runs.is_draining() => task,
        _ => return (StatusCode::CONFLICT, CLOSING).into_response(),
    };
    // Kept until the run is registered. A conflict preserves scheduled and backfill minutes.
    let _gate = match runs.schedule.as_ref().map(|s| s.start_gate()).transpose() {
        Ok(gate) => gate,
        Err(reason) => return (StatusCode::CONFLICT, reason).into_response(),
    };
    let mut locks = Vec::new();
    if let Some(store) = &runs.schedule {
        let Ok(project) = store.project_lock(true) else {
            return StatusCode::CONFLICT.into_response();
        };
        let Ok(lock) = store.run_lock(&id) else {
            return StatusCode::CONFLICT.into_response();
        };
        locks.extend(project);
        locks.extend(lock);
    }
    let _transaction = if scheduled_minute.is_none() {
        let Ok(guard) = runs.schedule.as_ref().map(|s| s.transaction()).transpose() else {
            return StatusCode::SERVICE_UNAVAILABLE.into_response();
        };
        guard.flatten()
    } else {
        None
    };
    if scheduled_minute.is_none() && runs.schedule.as_ref().is_some_and(|s| s.held(&id)) {
        return (
            StatusCode::CONFLICT,
            "Scheduled start in progress or awaiting review. Check the schedule.",
        )
            .into_response();
    }
    let (mut overrides, hold_on_failure, name) = runs
        .schedule
        .as_ref()
        .map(|s| s.defaults(&id))
        .unwrap_or_default();
    let schedule_name = scheduled_minute.and(name);
    if let Some(Json(values)) = values {
        overrides.extend(values);
    }
    if overrides.contains_key("execution_partition")
        || overrides.contains_key("retry")
        || overrides.contains_key("pipelark_scheduled_minute")
    {
        return (
            StatusCode::UNPROCESSABLE_ENTITY,
            "execution_partition, retry and pipelark_scheduled_minute are assigned by the runtime",
        )
            .into_response();
    }
    if let Some(minute) = scheduled_minute {
        overrides.insert("pipelark_scheduled_minute".into(), minute.into());
    }
    let blocks = match plan::load(&revision.project.root, &id) {
        Ok(blocks) => blocks,
        Err(e) => return (StatusCode::UNPROCESSABLE_ENTITY, e.to_string()).into_response(),
    };
    let partition = revision
        .session
        .as_ref()
        .map_or_else(crate::partition, |s| s.partition.clone());
    let prepared = match scheduled_minute.filter(|_| runs.schedule.is_some()) {
        Some(minute) => match claims::prepare(&revision, &id, minute, &partition) {
            Ok(claim) => claim,
            Err(error) => {
                eprintln!(
                    "Claim storage unavailable. Minute {minute} for {id} not started: {error:#}"
                );
                // Nothing was claimed. Unlike a conflict, this needs an operator.
                return (
                    StatusCode::INSUFFICIENT_STORAGE,
                    "Claim storage unavailable. Nothing was started.",
                )
                    .into_response();
            }
        },
        None => None,
    };
    let durable_claim = prepared.is_some();
    let mut latest = runs.latest.lock().unwrap();
    // The checks above can outlast the drain limit. `stop_active` takes this lock after closing
    // admission, so a run is either listed for it to stop or refused here, before the claim.
    if runs.is_draining() {
        return (StatusCode::CONFLICT, CLOSING).into_response();
    }
    if latest
        .get(&id)
        .is_some_and(|run| matches!(run.state, "running" | "stopping"))
    {
        return (StatusCode::CONFLICT, "This pipeline is already running").into_response();
    }
    if let (Some(minute), Some(store)) = (scheduled_minute, &runs.schedule)
        && let Err(error) = store
            .claim_minute(&id, minute)
            .and_then(|()| prepared.map_or(Ok(()), claims::Claim::commit))
    {
        eprintln!("Cannot claim {id} at minute {minute}: {error:#}. Review the destination.");
        return StatusCode::PRECONDITION_FAILED.into_response();
    }
    let (stop, cancel) = oneshot::channel();
    let started_ms = now();
    let started = std::time::Instant::now();
    latest.insert(
        id.clone(),
        Run {
            pipeline: id.clone(),
            revision: revision.sha.clone(),
            partition: partition.clone(),
            blocks: blocks.iter().map(|b| b.uuid.clone()).collect(),
            attempts: vec![0; blocks.len()],
            completed: 0,
            started_ms,
            scheduled_minute,
            schedule_name: schedule_name.clone(),
            stage_ms: Vec::new(),
            stage_start_ms: None,
            progress_ms: started_ms,
            state: "running",
            message: format!("Starting {id}"),
            error_line: None,
            error_kind: None,
            stop: Some(stop),
            interrupted: false,
        },
    );
    let live = runs.live(&id);
    if let Some(ref shared) = live
        && Live::write(&shared.0, &latest[&id]).is_err()
    {
        latest.remove(&id);
        if durable_claim {
            eprintln!(
                "Cannot share progress for claimed partition {partition}. Review the schedule."
            );
            return StatusCode::PRECONDITION_FAILED.into_response();
        }
        return (
            StatusCode::SERVICE_UNAVAILABLE,
            "Cannot share live progress",
        )
            .into_response();
    }
    drop(latest);
    let accepted = Json(
        serde_json::json!({"pipeline":id,"partition":partition,"revision":revision.sha,"status":202}),
    );
    tokio::spawn(async move {
        let _task = task;
        let _permit = permit;
        let mut snapshot = revision;
        let session = snapshot.session.take();
        let project = &snapshot.project;
        let progress = |block: &str, event, duration: Option<u64>| {
            let mut latest = runs.latest.lock().unwrap();
            let run = latest.get_mut(&id).unwrap();
            let index = run.completed;
            run.progress_ms = now();
            match event {
                BlockEvent::FailureLine(line, kind) => {
                    run.error_line = Some(line);
                    run.error_kind = Some(kind);
                }
                BlockEvent::Attempt(attempt) => {
                    run.error_line = None;
                    run.error_kind = None;
                    run.stage_start_ms.get_or_insert(run.progress_ms);
                    run.attempts[index] = attempt;
                    run.message = format!("Running {id} · {block} · attempt {attempt}");
                }
                BlockEvent::Completed => {
                    run.error_line = None;
                    run.error_kind = None;
                    if run.stage_start_ms.is_none() {
                        // Restored blocks complete without a fresh attempt.
                        run.stage_ms.push(0);
                    } else {
                        run.finish_stage(duration);
                    }
                    run.completed += 1;
                    run.message = format!("Completed {block}");
                }
            }
            if let Some(ref shared) = live {
                shared.publish(run);
            }
        };
        let (result, recorded) = {
            let execution = project.execute(
                &id,
                blocks,
                crate::RunInput {
                    session,
                    locks: &locks,
                    started_ms,
                    started,
                    partition: &partition,
                    scheduled_minute,
                    schedule_name: schedule_name.as_deref(),
                    overrides,
                },
                async {
                    if let Some(ref shared) = live {
                        tokio::select! {
                            _=cancel=>{},
                            _=shared.stopped(&partition)=>{},
                        }
                    } else {
                        let _ = cancel.await;
                    }
                },
                progress,
            );
            tokio::pin!(execution);
            let mut alerted = None;
            loop {
                tokio::select! {
                    result=&mut execution=>break result,
                    _=tokio::time::sleep(Duration::from_secs(1))=>{
                        let seconds=crate::alerts::threshold(&project.workspace);
                        let block={
                            let latest=runs.latest.lock().unwrap();
                            let r=&latest[&id];
                            if now().saturating_sub(r.progress_ms)<seconds*1000 || alerted==Some(r.completed) {
                                continue;
                            }
                            alerted=Some(r.completed);
                            r.blocks.get(r.completed).cloned()
                        };
                        crate::alerts::send(project,&id,&partition,"stalled",block.as_deref(),false);
                    }
                }
            }
        };
        let mut outcome = match &result {
            Ok(crate::Outcome::Completed) => ("completed", format!("Completed {id}")),
            Ok(crate::Outcome::Cancelled) => ("cancelled", format!("Stopped {id}")),
            Err(e) => ("failed", format!("{id} · {e:#}")),
        };
        let interrupted = runs.latest.lock().unwrap()[&id].interrupted
            && !matches!(result, Ok(crate::Outcome::Completed));
        if interrupted {
            outcome.1.push_str(
                " · Interrupted by a controller shutdown. Check the destination before retrying.",
            );
        }
        if scheduled_minute.is_some() && !recorded {
            outcome.1.push_str(" · History unconfirmed. Review the scheduled minute and destination before resuming.");
        }
        if recorded
            && !interrupted
            && (!hold_on_failure || matches!(result, Ok(crate::Outcome::Completed)))
            && let (Some(store), Some(minute)) = (&runs.schedule, scheduled_minute)
        {
            store.finish(&id, minute).await;
        }
        let state = outcome.0;
        let last_block = {
            let mut latest = runs.latest.lock().unwrap();
            let run = latest.get_mut(&id).unwrap();
            run.finish_stage(None);
            run.stop = None;
            (run.state, run.message) = outcome;
            if let Some(ref shared) = live {
                shared.publish(run);
            }
            run.blocks.get(run.completed).cloned()
        };
        drop(locks);
        drop(_permit);
        if matches!(state, "failed" | "cancelled") {
            crate::alerts::send(
                project,
                &id,
                &partition,
                state,
                last_block.as_deref(),
                result
                    .as_ref()
                    .is_err_and(|e| e.to_string().ends_with(". QUALITY_FAILED")),
            );
        }
        if let Some(axum::Extension(access)) = access {
            notify(&id, &partition, state, access.recipients(&id)).await;
        }
    });
    (StatusCode::ACCEPTED, accepted).into_response()
}

pub async fn cancel(
    State((_, runs)): State<(Project, Runs)>,
    Path((id, partition)): Path<(String, String)>,
    headers: HeaderMap,
) -> StatusCode {
    if !headers.get("x-pipelark").is_some_and(|v| v == "stop") {
        return StatusCode::FORBIDDEN;
    }
    let mut latest = runs.latest.lock().unwrap();
    if let Some(run) = latest.get_mut(&id)
        && run.partition == partition
        && run.request_stop(runs.live(&id).as_ref())
    {
        return StatusCode::ACCEPTED;
    }
    drop(latest);
    if let (Some(shared), Some(store)) = (runs.live(&id), &runs.schedule) {
        match shared.read(store, &id) {
            Ok(Some(data)) if data["partition"] == partition && data["state"] == "running" => {
                return if Live::write(&shared.stop_path(), &partition).is_ok() {
                    StatusCode::ACCEPTED
                } else {
                    StatusCode::SERVICE_UNAVAILABLE
                };
            }
            Err(_) => return StatusCode::SERVICE_UNAVAILABLE,
            _ => {}
        }
    }
    StatusCode::CONFLICT
}

pub async fn status(
    State((project, runs)): State<(Project, Runs)>,
    Path(id): Path<String>,
) -> Response {
    let mut data = if let (Some(shared), Some(store)) = (runs.live(&id), &runs.schedule) {
        match shared.read(store, &id) {
            Ok(data) => data.unwrap_or_else(|| serde_json::json!(Run::default())),
            Err(_) => return StatusCode::SERVICE_UNAVAILABLE.into_response(),
        }
    } else {
        let latest = runs.latest.lock().unwrap();
        serde_json::json!(latest.get(&id).unwrap_or(&Run::default()))
    };
    augment(
        &mut data,
        now(),
        crate::alerts::threshold(&project.workspace),
    );
    let available = runs.permits.available_permits();
    let active = matches!(data["state"].as_str(), Some("running" | "stopping"));
    if crate::studio::recovery() {
        data["role"] = serde_json::json!("recovery");
    }
    let draining = runs.is_draining();
    data["draining"] = serde_json::json!(draining);
    data["maintenance"] = serde_json::json!(runs.paused());
    data["editing_locked"] = serde_json::json!(
        crate::studio::recovery() || active || draining || available < runs.limit as usize
    );
    data["busy"] = serde_json::json!((draining || available == 0) && !active);
    data["sync"] = serde_json::json!(&*project.sync.lock().unwrap());
    data["git_branch"] = serde_json::json!(std::env::var("PIPELARK_GIT_BRANCH").ok());

    ([(header::CACHE_CONTROL, "no-store")], Json(data)).into_response()
}

async fn notify(id: &str, partition: &str, state: &str, recipients: Vec<String>) {
    use std::process::Stdio;
    use tokio::io::AsyncWriteExt;
    let Some(program) = std::env::var_os("PIPELARK_NOTIFY") else {
        return;
    };
    if recipients.is_empty() || !std::path::Path::new(&program).is_absolute() {
        return;
    }
    let event = serde_json::json!({"pipeline":id,"partition":partition,"state":state,"recipients":recipients,"environment":std::env::var("PIPELARK_ENVIRONMENT").ok()});
    let send = async {
        let mut child = tokio::process::Command::new(program)
            .env_clear()
            .kill_on_drop(true)
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()?;
        if let Some(mut input) = child.stdin.take() {
            input.write_all(event.to_string().as_bytes()).await?;
        }
        child.wait().await
    };
    if !matches!(tokio::time::timeout(Duration::from_secs(10),send).await,Ok(Ok(status)) if status.success())
    {
        eprintln!("Notification delivery failed for {id}");
    }
}

pub(crate) fn now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}
impl Run {
    /// Returns false when the run already ended or was asked to stop.
    fn request_stop(&mut self, shared: Option<&Live>) -> bool {
        let Some(stop) = self.stop.take() else {
            return false;
        };
        self.state = "stopping";
        self.message = format!("Stopping {}", self.pipeline);
        if let Some(shared) = shared {
            shared.publish(self);
        }
        let _ = stop.send(());
        true
    }
    fn finish_stage(&mut self, duration: Option<u64>) {
        if let Some(start) = self.stage_start_ms.take() {
            self.stage_ms
                .push(duration.unwrap_or_else(|| now().saturating_sub(start)));
        }
    }
}
fn augment(data: &mut serde_json::Value, time: u64, seconds: u64) {
    let live = matches!(data["state"].as_str(), Some("running" | "stopping"));
    if live
        && let Some(start) = data["stage_start_ms"].as_u64()
        && let Some(v) = data["stage_ms"].as_array_mut()
    {
        v.push(serde_json::json!(time.saturating_sub(start)));
    }
    data["stalled"] = serde_json::json!(
        live && data["progress_ms"]
            .as_u64()
            .is_some_and(|ms| time.saturating_sub(ms) >= seconds * 1000)
    );
}
pub async fn active(
    State((p, runs)): State<(Project, Runs)>,
    access: Option<axum::Extension<crate::access::Access>>,
) -> Response {
    use serde_json::json;
    let seconds = crate::alerts::threshold(&p.workspace);
    let mut ids = std::collections::BTreeSet::new();
    if let Some(store) = &runs.schedule {
        let Ok(shared) = store.live_ids() else {
            return StatusCode::SERVICE_UNAVAILABLE.into_response();
        };
        ids.extend(shared);
    }
    ids.extend(runs.latest.lock().unwrap().keys().cloned());
    let time = now();
    let mut rows = Vec::new();
    for id in ids {
        let allowed = |action| access.as_ref().is_none_or(|a| a.allows(&id, action));
        if !allowed("view") {
            continue;
        }
        let mut data = if let (Some(live), Some(store)) = (runs.live(&id), &runs.schedule) {
            match live.read(store, &id) {
                Ok(Some(data)) => data,
                Ok(None) => continue,
                Err(_) => return StatusCode::SERVICE_UNAVAILABLE.into_response(),
            }
        } else {
            json!(runs.latest.lock().unwrap().get(&id))
        };
        if !matches!(
            data["state"].as_str(),
            Some("running" | "stopping" | "unknown")
        ) {
            continue;
        }
        augment(&mut data, time, seconds);
        data["can_stop"] = json!(data["state"] == "running" && allowed("run"));
        rows.push(data);
    }
    Json(json!({
        "runs": rows,
        "now_ms": time,
        "stall_seconds": seconds,
        "draining": runs.is_draining(),
        "maintenance": runs.paused(),
    }))
    .into_response()
}
