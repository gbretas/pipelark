use crate::{BlockEvent, Project, plan};
use axum::{
    Json,
    extract::{Path, State},
    http::{HeaderMap, StatusCode, header},
    response::{IntoResponse, Response},
};
use serde::Serialize;
use std::sync::{Arc, Mutex};
use tokio::sync::oneshot;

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

#[derive(Clone, Default)]
pub struct Runs(Arc<Mutex<Run>>, Arc<tokio::sync::Mutex<()>>);

impl Runs {
    pub fn edit(&self) -> Result<tokio::sync::OwnedMutexGuard<()>, tokio::sync::TryLockError> {
        self.1.clone().try_lock_owned()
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
    let overrides = values.map(|Json(values)| values).unwrap_or_default();
    if overrides.contains_key("execution_partition") || overrides.contains_key("retry") {
        return (
            StatusCode::UNPROCESSABLE_ENTITY,
            "execution_partition and retry are assigned by the runtime",
        )
            .into_response();
    }
    let Ok(permit) = runs.edit() else {
        return (StatusCode::CONFLICT, "Another run is active").into_response();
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
    let blocks = match plan::load(&revision.project.root, &id) {
        Ok(blocks) => blocks,
        Err(e) => return (StatusCode::UNPROCESSABLE_ENTITY, e.to_string()).into_response(),
    };
    let mut current = runs.0.lock().unwrap();
    let (stop, cancel) = oneshot::channel();
    let partition = crate::partition();
    *current = Run {
        pipeline: id.clone(),
        revision: revision.sha.clone(),
        partition: partition.clone(),
        blocks: blocks.iter().map(|b| b.uuid.clone()).collect(),
        attempts: vec![0; blocks.len()],
        completed: 0,
        state: "running",
        message: format!("Starting {id}"),
        stop: Some(stop),
    };
    drop(current);
    tokio::spawn(async move {
        let _permit = permit;
        let snapshot = revision;
        let project = &snapshot.project;
        let progress = |block: &str, event| {
            let mut run = runs.0.lock().unwrap();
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
            result = project.execute(&id,blocks,&partition,overrides,progress) => match result {
                Ok(())=>("completed",format!("Completed {id}")),
                Err(e)=>("failed",format!("{id} · {e:#}")),
            }
        };
        let state = outcome.0;
        {
            let mut run = runs.0.lock().unwrap();
            run.stop = None;
            (run.state, run.message) = outcome;
        }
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
    let mut run = runs.0.lock().unwrap();
    if run.pipeline == id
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
    let run = runs.0.lock().unwrap();
    let mut data = if run.pipeline == id {
        serde_json::json!(&*run)
    } else {
        serde_json::json!(Run::default())
    };
    data["sync"] = serde_json::json!(&*project.sync.lock().unwrap());
    data["git_branch"] = serde_json::json!(std::env::var("PIPELARK_GIT_BRANCH").ok());
    data["busy"] =
        serde_json::json!(run.pipeline != id && matches!(run.state, "running" | "stopping"));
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
