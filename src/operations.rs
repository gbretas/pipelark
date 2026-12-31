// The Studio CLI and HTTP Code Mode share the running controller and its locks.
use super::*;
use axum::{body::to_bytes, http::HeaderMap};
use serde_json::{Map, Value};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct HistoryFilter {
    scheduled_minute: i64,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct BlockRead {
    block: String,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct BlockWrite {
    block: String,
    edit: Edit,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct BatchStop {
    batch: String,
}
#[derive(Deserialize, Default)]
#[serde(deny_unknown_fields)]
struct Starter {
    language: Option<String>,
    connection: Option<String>,
}

#[derive(Deserialize)]
#[serde(tag = "action", deny_unknown_fields)]
enum Action {
    #[serde(rename = "runs.active")]
    Active {},
    #[serde(rename = "runs.history")]
    History {
        pipeline: Option<String>,
        input: Option<HistoryFilter>,
    },
    #[serde(rename = "runs.status")]
    Status { pipeline: String },
    #[serde(rename = "runs.start")]
    Start {
        pipeline: String,
        revision: Option<String>,
        parameters: Option<Map<String, Value>>,
    },
    #[serde(rename = "runs.stop")]
    Stop { pipeline: String, partition: String },
    #[serde(rename = "backfills.get")]
    Backfills { pipeline: String },
    #[serde(rename = "backfills.run")]
    Backfill {
        pipeline: String,
        input: Box<crate::backfill::Request>,
    },
    #[serde(rename = "backfills.stop")]
    StopBackfill { pipeline: String, input: BatchStop },
    #[serde(rename = "schedules.get")]
    Schedule { pipeline: String },
    #[serde(rename = "schedules.set")]
    SetSchedule {
        pipeline: String,
        input: Box<crate::schedule::Schedule>,
    },
    #[serde(rename = "pipelines.list")]
    List {},
    #[serde(rename = "pipelines.check")]
    Check {},
    #[serde(rename = "pipelines.plan")]
    Plan { pipeline: String },
    #[serde(rename = "pipelines.create")]
    Create {
        pipeline: String,
        #[serde(default)]
        input: Starter,
    },
    #[serde(rename = "edges.get")]
    Edges { pipeline: String },
    #[serde(rename = "edges.set")]
    SetEdges {
        pipeline: String,
        input: Box<crate::edges::Edit>,
    },
    #[serde(rename = "blocks.impact")]
    Impact { pipeline: String, input: BlockRead },
    #[serde(rename = "blocks.propose")]
    Propose { pipeline: String, input: BlockWrite },
    #[serde(rename = "maintenance.get")]
    Maintenance {},
    #[serde(rename = "maintenance.set")]
    SetMaintenance {
        input: crate::schedule::MaintenanceUpdate,
    },
    #[serde(rename = "blocks.show")]
    Show { pipeline: String, input: BlockRead },
    #[serde(rename = "blocks.edit")]
    Save { pipeline: String, input: BlockWrite },
    #[serde(rename = "connections.list")]
    Connections {},
    #[serde(rename = "connections.check")]
    Probe { alias: String },
    #[serde(rename = "alerts.get")]
    Alerts {},
    #[serde(rename = "alerts.retry")]
    RetryAlert { input: RetryInput },
    #[serde(rename = "alerts.set")]
    UpdateAlerts { input: crate::alerts::Update },
    #[serde(rename = "ssh.list")]
    Keys {},
    #[serde(rename = "ssh.generate")]
    Generate { input: crate::keys::Generate },
    #[serde(rename = "ssh.register")]
    Register { input: crate::keys::Host },
    #[serde(rename = "git.sync")]
    Sync {},
}

pub fn operate() -> bool {
    env::var("PIPELARK_MCP_OPERATE").as_deref() == Ok("1")
}
#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct RetryInput {
    id: String,
}

pub fn admin() -> bool {
    env::var("PIPELARK_MCP_ADMIN").as_deref() == Ok("1")
        && env::var_os("PIPELARK_ACCESS_FILE").is_none()
}

pub async fn http(
    State(app): State<App>,
    access: Option<Extension<Access>>,
    Json(args): Json<Value>,
) -> Response {
    respond(call(app, access, args, false).await.map(Json))
}

pub async fn call(
    app: App,
    access: Option<Extension<Access>>,
    args: Value,
    mcp: bool,
) -> Result<Value> {
    use Action::*;
    let action: Action =
        serde_json::from_value(args).context("Invalid Studio action or arguments")?;
    if recovery() {
        ensure!(
            matches!(
                &action,
                Active {}
                    | History { .. }
                    | Status { .. }
                    | Schedule { .. }
                    | SetSchedule { .. }
                    | List {}
                    | Plan { .. }
                    | Show { .. }
                    | Impact { .. }
                    | Maintenance {}
            ),
            "Recovery mode allows inspection and schedule pauses only"
        );
    }
    let scope = match &action {
        Status { pipeline }
        | Impact { pipeline, .. }
        | Plan { pipeline }
        | Edges { pipeline }
        | History {
            pipeline: Some(pipeline),
            ..
        } => Some((pipeline, "view")),
        Start { pipeline, .. } | Stop { pipeline, .. } => Some((pipeline, "run")),
        Backfills { pipeline }
        | Backfill { pipeline, .. }
        | StopBackfill { pipeline, .. }
        | Schedule { pipeline }
        | SetSchedule { pipeline, .. } => Some((pipeline, "schedule")),
        Propose { pipeline, .. }
        | Show { pipeline, .. }
        | Save { pipeline, .. }
        | SetEdges { pipeline, .. } => Some((pipeline, "edit")),
        Create { pipeline, .. } => Some((pipeline, "create")),
        _ => None,
    };
    if let Some((id, permission)) = scope {
        ensure!(
            !id.is_empty() && id.chars().all(|c| c.is_alphanumeric() || "_-".contains(c)),
            "Invalid pipeline ID"
        );
        ensure!(
            access
                .as_ref()
                .is_none_or(|a| a.allows(id, "view") && a.allows(id, permission)),
            "Access denied"
        );
    }
    match &action {
        Connections {}
        | Probe { .. }
        | Alerts {}
        | RetryAlert { .. }
        | UpdateAlerts { .. }
        | Keys {}
        | Generate { .. }
        | Register { .. }
        | SetMaintenance { .. }
        | Sync {} => {
            ensure!(
                access.is_none() && (!mcp || admin()),
                "Operator access required"
            )
        }
        Propose { .. } if mcp => {
            ensure!(crate::code_mode::can_propose(), "MCP branch edits disabled")
        }
        Show { .. } if mcp && crate::code_mode::can_propose() => (),
        Show { .. } | Save { .. } | SetEdges { .. } | Create { .. } if mcp => {
            ensure!(crate::code_mode::writable(), "MCP editing disabled")
        }
        _ => (),
    }
    let state = State(app);
    let response = match action {
        Active {} => runs::active(state, access).await,
        History {
            pipeline,
            input: None,
        } => {
            history(
                axum::extract::Query(super::HistoryFilter { pipeline }),
                access,
                state,
            )
            .await
        }
        History {
            pipeline: Some(id),
            input: Some(filter),
        } => {
            return storage::scheduled_history(&state.0.0.root, &id, filter.scheduled_minute).await;
        }
        History { .. } => anyhow::bail!("Supply pipeline when using input.scheduled_minute"),
        Status { pipeline } => runs::status(state, Path(pipeline)).await,
        Start {
            pipeline,
            parameters,
            revision,
        } => {
            let mut h = HeaderMap::new();
            h.insert("x-pipelark", "run".parse()?);
            if let Some(sha) = revision {
                ensure!(
                    crate::source::valid_commit(&sha),
                    "Expected a full Git commit ID"
                );
                h.insert("x-pipelark-revision", sha.parse()?);
            }
            runs::start(state, Path(pipeline), h, access, parameters.map(Json)).await
        }
        Stop {
            pipeline,
            partition,
        } => {
            let mut h = HeaderMap::new();
            h.insert("x-pipelark", "stop".parse()?);
            runs::cancel(state, Path((pipeline, partition)), h)
                .await
                .into_response()
        }
        Backfills { pipeline } => crate::backfill::history(state, Path(pipeline), access).await,
        Backfill { pipeline, input } => {
            crate::backfill::request(state, Path(pipeline), access, Json(*input)).await
        }
        StopBackfill { pipeline, input } => {
            crate::backfill::stop(state, Path(pipeline), access, input.batch).await
        }
        Schedule { pipeline } => {
            crate::schedule::settings(state, Path(pipeline), access, None).await
        }
        SetSchedule { pipeline, input } => {
            crate::schedule::settings(state, Path(pipeline), access, Some(Json(*input))).await
        }
        Edges { pipeline } => crate::edges::read(state, Path(pipeline), access).await,
        SetEdges { pipeline, input } => {
            crate::edges::save(state, Path(pipeline), access, Json(*input)).await
        }
        List {} => inspect(access, state).await,
        Check {} => check(access, state).await,
        Plan { pipeline } => graph(state, Path(pipeline)).await,
        Create { pipeline, input } => {
            create_pipeline(
                state,
                access,
                Json(NewPipeline {
                    pipeline,
                    language: input.language,
                    connection: input.connection.unwrap_or_default(),
                }),
            )
            .await
        }
        Maintenance {} => crate::schedule::maintenance(state, access, None).await,
        SetMaintenance { input } => {
            crate::schedule::maintenance(state, access, Some(Json(input))).await
        }
        Impact { pipeline, input } => {
            return crate::impact::read(&state.0.0, &pipeline, &input.block, access.as_deref())
                .await;
        }
        Propose { pipeline, input } => {
            crate::branch::http(
                state,
                Path((pipeline, input.block)),
                access,
                Json(input.edit),
            )
            .await
        }
        Show { pipeline, input } => return read_source(&state.0.0, &pipeline, &input.block).await,
        Save { pipeline, input } => {
            save_block(
                state,
                Path((pipeline, input.block)),
                access,
                Json(input.edit),
            )
            .await
        }
        Connections {} => return crate::connections::list(),
        Probe { alias } => return crate::connections::check(&state.0.0, &alias).await,
        Alerts {} => crate::alerts::settings(state).await,
        RetryAlert { input } => return crate::alerts::retry(&state.0.0, &input.id),
        UpdateAlerts { input } => crate::alerts::save(state, Json(input))
            .await
            .into_response(),
        Keys {} => crate::keys::list(state).await,
        Generate { input } => crate::keys::generate(state, Json(input)).await,
        Register { input } => crate::keys::register(state, Json(input)).await,
        Sync {} => {
            let branch = env::var("PIPELARK_GIT_BRANCH").context("Git sync is disabled")?;
            let project = &state.0.0;
            let sha = crate::source::refresh(project, &branch).await?;
            return Ok(json!({"revision":sha}));
        }
    };
    let status = response.status();
    let body = to_bytes(response.into_body(), 8 * 1024 * 1024).await?;
    ensure!(
        status.is_success(),
        "Studio returned {status} {}",
        String::from_utf8_lossy(&body)
    );
    if body.is_empty() {
        return Ok(json!({"status":status.as_u16()}));
    }
    Ok(serde_json::from_slice(&body)?)
}
