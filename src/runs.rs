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
use std::{fs, path::PathBuf};
use tempfile::NamedTempFile;
use tokio::sync::{OwnedSemaphorePermit, Semaphore, TryAcquireError, oneshot};

#[derive(Default, Serialize)]
struct Run {
    pipeline: String,
    revision: Option<String>,
    partition: String,
    blocks: Vec<String>,
    attempts: Vec<u64>,
    completed: usize,
    state: &'static str,
    message: String,
    #[serde(skip)]
    stop: Option<oneshot::Sender<()>>,
}

// The two controllers share one latest snapshot per pipeline. Only the
// holder of the run lock publishes status. Stop requests carry the partition.
struct Live(PathBuf);

impl Live {
    fn write(path: &std::path::Path, value: &impl Serialize) -> anyhow::Result<()> {
        let file = NamedTempFile::new_in(path.parent().unwrap())?;
        serde_json::to_writer(file.as_file(), value)?;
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
            tokio::time::sleep(std::time::Duration::from_millis(350)).await;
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
    limit: u32,
}

impl Default for Runs {
    fn default() -> Self {
        Self::new(1)
    }
}

impl Runs {
    pub fn new(limit: u32) -> Self {
        Self {
            schedule: None,
            latest: Default::default(),
            permits: Arc::new(Semaphore::new(limit as usize)),
            limit,
        }
    }
    fn live(&self, id: &str) -> Option<Live> {
        self.schedule.as_ref()?.live_path(id).map(Live)
    }
    pub fn can_start(&self, id: &str) -> bool {
        self.permits.available_permits() > 0
            && !self
                .latest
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
        return (StatusCode::CONFLICT, "All run slots are busy").into_response();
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
    let mut overrides = runs
        .schedule
        .as_ref()
        .map(|s| s.defaults(&id))
        .unwrap_or_default();
    if let Some(Json(values)) = values {
        overrides.extend(values);
    }
    if overrides.contains_key("execution_partition") || overrides.contains_key("retry") {
        return (
            StatusCode::UNPROCESSABLE_ENTITY,
            "execution_partition and retry are assigned by the runtime",
        )
            .into_response();
    }
    let blocks = match plan::load(&revision.project.root, &id) {
        Ok(blocks) => blocks,
        Err(e) => return (StatusCode::UNPROCESSABLE_ENTITY, e.to_string()).into_response(),
    };
    let mut latest = runs.latest.lock().unwrap();
    if latest
        .get(&id)
        .is_some_and(|run| matches!(run.state, "running" | "stopping"))
    {
        return (StatusCode::CONFLICT, "This pipeline is already running").into_response();
    }
    let (stop, cancel) = oneshot::channel();
    let partition = crate::partition();
    latest.insert(
        id.clone(),
        Run {
            pipeline: id.clone(),
            revision: revision.sha.clone(),
            partition: partition.clone(),
            blocks: blocks.iter().map(|b| b.uuid.clone()).collect(),
            attempts: vec![0; blocks.len()],
            completed: 0,
            state: "running",
            message: format!("Starting {id}"),
            stop: Some(stop),
        },
    );
    let live = runs.live(&id);
    if let Some(ref shared) = live {
        if Live::write(&shared.0, &latest[&id]).is_err() {
            latest.remove(&id);
            return (
                StatusCode::SERVICE_UNAVAILABLE,
                "Cannot share live progress",
            )
                .into_response();
        }
    }
    drop(latest);
    tokio::spawn(async move {
        let _permit = permit;
        let _locks = locks;
        let snapshot = revision;
        let project = &snapshot.project;
        let progress = |block: &str, event| {
            let mut latest = runs.latest.lock().unwrap();
            let run = latest.get_mut(&id).unwrap();
            let index = run.completed;
            match event {
                BlockEvent::Attempt(attempt) => {
                    run.attempts[index] = attempt;
                    run.message = format!("Running {id} · {block} · attempt {attempt}");
                }
                BlockEvent::Completed => {
                    run.completed += 1;
                    run.message = format!("Completed {block}");
                }
            }
            if let Some(ref shared) = live {
                shared.publish(run);
            }
        };
        let outcome = match project
            .execute(
                &id,
                blocks,
                &partition,
                scheduled_minute,
                overrides,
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
            )
            .await
        {
            Ok(crate::Outcome::Completed) => ("completed", format!("Completed {id}")),
            Ok(crate::Outcome::Cancelled) => ("cancelled", format!("Stopped {id}")),
            Err(e) => ("failed", format!("{id} · {e:#}")),
        };
        let state = outcome.0;
        {
            let mut latest = runs.latest.lock().unwrap();
            let run = latest.get_mut(&id).unwrap();
            run.stop = None;
            (run.state, run.message) = outcome;
            if let Some(ref shared) = live {
                shared.publish(run);
            }
        }
        drop(_locks);
        drop(_permit);
        if let Some(axum::Extension(access)) = access {
            notify(&id, &partition, state, access.recipients(&id)).await;
        }
    });
    StatusCode::ACCEPTED.into_response()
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
        && let Some(stop) = run.stop.take()
    {
        run.state = "stopping";
        run.message = format!("Stopping {}", run.pipeline);
        if let Some(shared) = runs.live(&id) {
            shared.publish(run);
        }
        let _ = stop.send(());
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
    let available = runs.permits.available_permits();
    let active = matches!(data["state"].as_str(), Some("running" | "stopping"));
    data["editing_locked"] = serde_json::json!(active || available < runs.limit as usize);
    data["busy"] = serde_json::json!(available == 0 && !active);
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
    if !matches!(tokio::time::timeout(std::time::Duration::from_secs(10),send).await,Ok(Ok(status)) if status.success())
    {
        eprintln!("Notification delivery failed for {id}");
    }
}
