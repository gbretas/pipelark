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
        };
        let outcome = tokio::select! {
            biased;
            _ = cancel => ("cancelled",format!("Stopped {id}")),
            result = project.execute(&id,blocks,&partition,scheduled_minute,overrides,progress) => match result {
                Ok(())=>("completed",format!("Completed {id}")),
                Err(e)=>("failed",format!("{id} · {e:#}")),
            }
        };
        let state = outcome.0;
        {
            let mut latest = runs.latest.lock().unwrap();
            let run = latest.get_mut(&id).unwrap();
            run.stop = None;
            (run.state, run.message) = outcome;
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
        let _ = stop.send(());
        return StatusCode::ACCEPTED;
    }
    StatusCode::CONFLICT
}

pub async fn status(
    State((project, runs)): State<(Project, Runs)>,
    Path(id): Path<String>,
) -> Response {
    let latest = runs.latest.lock().unwrap();
    let current = latest.get(&id);
    let mut data = serde_json::json!(current.unwrap_or(&Run::default()));
    let available = runs.permits.available_permits();
    data["editing_locked"] = serde_json::json!(available < runs.limit as usize);
    data["busy"] = serde_json::json!(
        available == 0 && !current.is_some_and(|r| matches!(r.state, "running" | "stopping"))
    );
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
