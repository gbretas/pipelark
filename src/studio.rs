use crate::access::{Access, Policy};
use crate::{Project, control, inventory, plan, runs, storage};
use anyhow::{Context, Result, ensure};
use axum::{
    Extension, Json, Router,
    extract::{Path, Request, State},
    http::{StatusCode, header},
    middleware::{self, Next},
    response::{Html, IntoResponse, Response},
    routing::{get, post},
};
use serde::Deserialize;
use serde_json::json;
use std::{env, fs, io::Write, path::PathBuf};
use tempfile::NamedTempFile;

#[path = "operations.rs"]
pub mod operations;

type App = (Project, runs::Runs);

pub fn recovery() -> bool {
    env::var("PIPELARK_ROLE").as_deref() == Ok("recovery")
}

pub fn local_workspace() -> Result<PathBuf> {
    let root = PathBuf::from(env::var_os("HOME").context("Set HOME")?)
        .join(".local/share/pipelark/studio");
    ensure!(!root.is_symlink(), "Expected a local Studio workspace");
    if !root.exists() {
        fs::create_dir_all(root.parent().unwrap())?;
        let temp = tempfile::tempdir_in(root.parent().unwrap())?;
        fs::create_dir(temp.path().join("pipelines"))?;
        fs::write(
            temp.path().join("metadata.yaml"),
            "project_type: standalone\n",
        )?;
        fs::rename(temp.path(), &root)?;
    }
    Ok(root)
}

async fn protect(
    State((policy, port)): State<(Option<Policy>, u16)>,
    Path(params): Path<std::collections::HashMap<String, String>>,
    mut req: Request,
    next: Next,
) -> Response {
    let h = req.headers();
    if !h
        .get(header::HOST)
        .is_some_and(|v| v == &format!("127.0.0.1:{port}"))
        || h.get(header::ORIGIN).is_some_and(|v| {
            if crate::auth::enabled() {
                v != crate::auth::origin().as_str()
            } else {
                v != &format!("http://127.0.0.1:{port}")
            }
        })
        || (req.uri().path() != "/"
            && (h
                .get("sec-fetch-site")
                .is_some_and(|v| v != "same-origin" && v != "none")
                || (req.uri().path() != "/mcp" && !h.contains_key("x-pipelark"))))
    {
        return StatusCode::FORBIDDEN.into_response();
    }
    if let Some(policy) = policy
        && req.uri().path() != "/"
    {
        let Some(access) = policy.authorize(h) else {
            return (StatusCode::UNAUTHORIZED, "Studio access token required").into_response();
        };
        req.extensions_mut().insert(access);
    }
    if let Some(access) = req.extensions().get::<Access>()
        && let Some(id) = params.get("id")
    {
        let action = match *req.method() {
            _ if req.uri().path().starts_with("/api/schedule/") => "schedule",
            axum::http::Method::PUT => "edit",
            axum::http::Method::POST => "run",
            _ => "view",
        };
        if !access.allows(id, "view") || !access.allows(id, action) {
            return StatusCode::FORBIDDEN.into_response();
        }
    }
    if recovery()
        && req.method() != axum::http::Method::GET
        && !matches!(req.uri().path(), "/api/operate" | "/mcp")
        && !req.uri().path().starts_with("/api/schedule/")
    {
        return (
            StatusCode::CONFLICT,
            "Recovery mode blocks changes and starts",
        )
            .into_response();
    }
    let mut response = next.run(req).await;
    let headers = response.headers_mut();
    headers.insert(header::CACHE_CONTROL, "no-store".parse().unwrap());
    headers.insert(header::CONTENT_SECURITY_POLICY,"default-src 'none'; script-src 'unsafe-inline'; style-src 'unsafe-inline'; img-src data:; connect-src 'self'; frame-ancestors 'none'; base-uri 'none'; form-action 'none'".parse().unwrap());
    response
}

fn respond<T: IntoResponse>(result: Result<T>) -> Response {
    match result {
        Ok(data) => data.into_response(),
        Err(e) => (StatusCode::UNPROCESSABLE_ENTITY, e.to_string()).into_response(),
    }
}

fn create(project: &Project, id: &str, language: &str, connection: &str) -> Result<()> {
    ensure!(!recovery(), "Recovery mode blocks edits");
    ensure!(
        env::var_os("PIPELARK_GIT_BRANCH").is_none() || (git_write() && project.revision.is_some()),
        "Cannot create in a live Git checkout"
    );
    ensure!(
        !id.is_empty()
            && id.len() <= 96
            && id.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'_'),
        "Use letters, numbers or underscores"
    );
    let pipelines = project.root.join("pipelines");
    let loaders = project.root.join("data_loaders");
    ensure!(
        !pipelines.is_symlink() && !loaders.is_symlink(),
        "Expected local project folders"
    );
    let target = pipelines.join(id);
    ensure!(
        !target.try_exists()? && !target.is_symlink(),
        "Pipeline already exists"
    );
    fs::create_dir_all(&loaders)?;
    let block = format!("load_{id}");
    let mut source = NamedTempFile::new_in(&loaders)?;
    let ext = plan::extension(language)?;
    let mut config = String::new();
    let example = match language {
        "go" => "package main\nimport \"fmt\"\nfunc main() { fmt.Println(42) }\n",
        "rust" => "fn main() { println!(\"42\"); }\n",
        "typescript" => "const value: number = 42;\nconsole.log(JSON.stringify(value));\n",
        "shell" => "printf '%s\\n' 42\n",
        "sql" => {
            ensure!(
                !connection.is_empty()
                    && connection
                        .bytes()
                        .all(|c| c.is_ascii_alphanumeric() || b"_-".contains(&c)),
                "Enter a connection alias"
            );
            config = format!("    configuration:\n      connection: '{connection}'\n");
            "SELECT 42 AS value;\n"
        }
        _ => "@data_loader\ndef load(**kwargs):\n    return {'message': 'Hello from Pipelark'}\n",
    };
    source.write_all(example.as_bytes())?;
    let temp = tempfile::tempdir_in(&pipelines)?;
    fs::write(
        temp.path().join("metadata.yaml"),
        format!(
            "uuid: '{id}'\nname: '{id}'\ntype: python\nblocks:\n  - uuid: {block}\n    name: {block}\n    type: data_loader\n    language: {language}\n{config}    upstream_blocks: []\n    downstream_blocks: []\n"
        ),
    )?;
    source
        .persist_noclobber(loaders.join(format!("{block}.{ext}")))
        .context("Cannot create loader. Check for a conflicting name.")?;
    fs::rename(temp.path(), target)?;
    Ok(())
}

pub(crate) fn block_path(project: &Project, id: &str, uuid: &str) -> Result<PathBuf> {
    let blocks = plan::load(&project.root, id).context("Unable to load pipeline blocks")?;
    let block = blocks
        .iter()
        .find(|b| b.uuid == uuid)
        .context("Unknown block")?;
    ensure!(
        !uuid.contains(['/', '\\']) && !block.external_file(),
        "Only standard local block paths are editable"
    );
    let folder = match block.kind() {
        "custom" => "custom".to_owned(),
        kind => format!("{kind}s"),
    };
    let path = project
        .root
        .join(folder)
        .join(format!("{uuid}.{}", plan::extension(block.language())?));
    ensure!(
        path.canonicalize()? == path && path.is_file(),
        "Expected a regular local block file"
    );
    Ok(path)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Edit {
    pub(crate) revision: Option<String>,
    pub(crate) code: String,
    pub(crate) original: String,
}

pub fn git_write() -> bool {
    !recovery()
        && env::var("PIPELARK_GIT_WRITE").as_deref() == Ok("1")
        && env::var_os("PIPELARK_GIT_BRANCH").is_some()
}

pub async fn read_source(project: &Project, id: &str, uuid: &str) -> Result<serde_json::Value> {
    let rev = project.revision().await?;
    let path = block_path(&rev.project, id, uuid)?;
    Ok(json!({"original":fs::read_to_string(path)?,"revision":rev.sha}))
}

pub async fn save(
    project: &Project,
    id: &str,
    uuid: &str,
    edit: Edit,
    access: Option<&Access>,
) -> Result<serde_json::Value> {
    ensure!(!recovery(), "Recovery mode blocks edits");
    let branch = env::var("PIPELARK_GIT_BRANCH").ok();
    ensure!(
        branch.is_none() || git_write(),
        "Git publishing is disabled"
    );
    ensure!(edit.code != edit.original, "No changes to save");
    let rev = project.revision().await?;
    ensure!(
        edit.revision == rev.sha,
        "Revision changed. Reload the block before saving."
    );
    let path = block_path(&rev.project, id, uuid)?;
    let root = &rev.project.root;
    crate::publish::authorize(
        &rev.project,
        id,
        uuid,
        &path,
        access,
        if branch.is_some() {
            &["view", "edit", "publish"]
        } else {
            &["view", "edit"]
        },
    )?;
    if let Some(branch) = branch {
        let base = rev.sha.as_deref().context("Missing Git revision")?;
        let sha = crate::publish::push(
            project,
            &branch,
            base,
            path.strip_prefix(root)?,
            &edit.original,
            &edit.code,
        )
        .await?;
        let active = crate::source::refresh(project, &branch).await.ok();
        return Ok(json!({"published":sha,"revision":active,"synced":active.as_ref()==Some(&sha)}));
    }
    let mut temp = NamedTempFile::new_in(path.parent().unwrap())?;
    temp.write_all(edit.code.as_bytes())?;
    temp.as_file()
        .set_permissions(path.metadata()?.permissions())?;
    ensure!(
        fs::read_to_string(&path)? == edit.original,
        "File changed since opening. Reload before saving."
    );
    temp.persist(path)?;
    Ok(json!({"revision":null,"saved":true}))
}

pub fn scope(data: &mut serde_json::Value, access: &Access) {
    if let Some(rows) = data
        .get_mut("pipelines")
        .and_then(serde_json::Value::as_array_mut)
    {
        rows.retain(|row| {
            row["uuid"]
                .as_str()
                .is_some_and(|id| access.allows(id, "view"))
        });
        for row in rows.iter_mut() {
            let id = row["uuid"].as_str().unwrap().to_owned();
            row["groups"] = json!(access.groups(&id));
            row["edit"] = json!(access.allows(&id, "edit"));
            row["publish"] = json!(access.allows(&id, "publish"));
            row["schedule"] = json!(access.allows(&id, "schedule") && access.allows(&id, "run"));
            row["run"] = json!(access.allows(&id, "run"));
        }
        let total = rows.len();
        let ready = rows.iter().filter(|p| p["verdict"] == "plannable").count();
        data["summary"] = json!({"total":total,"plannable":ready,"not_plannable":total-ready});
        data["config_files"] = json!([]);
    }
    if let Some(rows) = data
        .get_mut("events")
        .and_then(serde_json::Value::as_array_mut)
    {
        rows.retain(|row| {
            row["pipeline"]
                .as_str()
                .is_some_and(|id| access.allows(id, "view"))
        });
    }
    if let Some(event) = data.get_mut("last_event")
        && !event["pipeline"]
            .as_str()
            .is_some_and(|id| access.allows(id, "view"))
    {
        *event = json!(null);
    }
}

async fn readiness(access: Option<Extension<Access>>) -> Response {
    if access.is_some() {
        return StatusCode::FORBIDDEN.into_response();
    }
    axum::Json(crate::readiness::report()).into_response()
}

async fn inspect(access: Option<Extension<Access>>, State((project, _)): State<App>) -> Response {
    respond(
        inventory::inventory(&project.root, project.runtime == "native").map(|mut data| {
            data["version"] = json!(env!("CARGO_PKG_VERSION"));
            if crate::auth::enabled() {
                data["mcp_resource"] = json!(crate::auth::resource());
            }
            data["team_access"] = json!(access.is_some());
            data["role"] = json!(env::var("PIPELARK_ROLE").unwrap_or_else(|_| "combined".into()));
            data["runtime"] = json!(project.runtime);
            data["block_limit_seconds"] = json!(project.block_limit);
            data["mcp_operate"] = json!(operations::operate());
            data["mcp_admin"] = json!(!recovery() && operations::operate() && operations::admin());
            data["mcp_write"] = json!(crate::code_mode::writable());
            data["preview"] = json!(env::var("PIPELARK_PREVIEW").as_deref() == Ok("1"));
            data["runs_disabled"] = json!(env::var("PIPELARK_DISABLE_RUNS").as_deref() == Ok("1"));
            data["scheduling"] = json!(env::var_os("PIPELARK_SCHEDULE_FILE").is_some());
            data["can_check"] = json!(
                !recovery()
                    && !crate::auth::enabled()
                    && access.is_none()
                    && project.runtime == "native"
                    && env::var_os("PIPELARK_GIT_BRANCH").is_none()
            );
            if let Some(Extension(a)) = &access {
                scope(&mut data, a);
            }
            data["can_create"] = json!(
                !recovery()
                    && (env::var_os("PIPELARK_GIT_BRANCH").is_none() || git_write())
                    && access.as_ref().is_none_or(|a| a.can_create())
            );
            data["git_revision"] = json!(project.sync.lock().unwrap().revision);
            data["git_display_name"] = json!(
                env::var("PIPELARK_GIT_DISPLAY_NAME")
                    .ok()
                    .filter(|s| !s.trim().is_empty()
                        && s.len() <= 96
                        && s.bytes()
                            .all(|b| b.is_ascii_alphanumeric() || b" _./-".contains(&b)))
                    .unwrap_or_else(|| "origin".into())
            );
            data["git_propose"] = json!(crate::branch::enabled());
            data["git_write"] = json!(git_write());
            data["git_branch"] = json!(env::var("PIPELARK_GIT_BRANCH").ok());
            Json(data)
        }),
    )
}

async fn check(access: Option<Extension<Access>>, State((project, _)): State<App>) -> Response {
    if access.is_some()
        || project.runtime != "native"
        || env::var_os("PIPELARK_GIT_BRANCH").is_some()
    {
        return StatusCode::FORBIDDEN.into_response();
    }
    static SLOT: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(1);
    let Ok(_permit) = SLOT.try_acquire() else {
        return StatusCode::CONFLICT.into_response();
    };
    match tokio::time::timeout(
        std::time::Duration::from_secs(30),
        inventory::check(&project),
    )
    .await
    {
        Ok(Ok(data)) => Json(data).into_response(),
        Ok(Err(_)) => (
            StatusCode::UNPROCESSABLE_ENTITY,
            "Check project files and the Python interpreter.",
        )
            .into_response(),
        Err(_) => StatusCode::REQUEST_TIMEOUT.into_response(),
    }
}

pub async fn visible_history(
    project: &Project,
    access: Option<&Access>,
) -> Result<serde_json::Value> {
    match access {
        Some(a) => storage::recent_for(&project.root, &a.visible_pipelines()).await,
        None => storage::recent(&project.root).await,
    }
}

#[derive(Deserialize)]
struct HistoryFilter {
    pipeline: Option<String>,
}
async fn history(
    axum::extract::Query(filter): axum::extract::Query<HistoryFilter>,
    access: Option<Extension<Access>>,
    State((project, _)): State<App>,
) -> Response {
    respond(
        match filter.pipeline {
            Some(id) => {
                if access.as_ref().is_some_and(|a| !a.0.allows(&id, "view")) {
                    return StatusCode::FORBIDDEN.into_response();
                }
                storage::recent_for(&project.root, &[id]).await
            }
            None => visible_history(&project, access.as_ref().map(|a| &a.0)).await,
        }
        .map(|mut data| {
            if let Some(Extension(a)) = access {
                scope(&mut data, &a);
            }
            Json(data)
        }),
    )
}

async fn graph(State((project, _)): State<App>, Path(id): Path<String>) -> Response {
    respond(
        control::call(&project, "plan", json!({"pipeline":id}))
            .await
            .map(Json),
    )
}

#[derive(Deserialize)]
struct NewPipeline {
    pipeline: String,
    language: Option<String>,
    #[serde(default)]
    connection: String,
}

async fn create_pipeline(
    state: State<App>,
    access: Option<Extension<Access>>,
    body: Json<NewPipeline>,
) -> Response {
    create_at_revision(state, access, axum::http::HeaderMap::new(), body).await
}

async fn create_at_revision(
    State((project, runs)): State<App>,
    access: Option<Extension<Access>>,
    headers: axum::http::HeaderMap,
    Json(body): Json<NewPipeline>,
) -> Response {
    let git = env::var_os("PIPELARK_GIT_BRANCH").is_some();
    if recovery()
        || (git && !git_write())
        || access.as_ref().is_some_and(|a| {
            !a.allows(&body.pipeline, "create")
                || (git
                    && ["view", "edit", "publish"]
                        .iter()
                        .any(|action| !a.allows(&body.pipeline, action)))
        })
    {
        return StatusCode::FORBIDDEN.into_response();
    }
    let Ok(_guard) = runs.edit() else {
        return (StatusCode::CONFLICT, "A run or edit is active").into_response();
    };
    let revision = headers
        .get("x-pipelark-revision")
        .and_then(|v| v.to_str().ok());
    if git && revision.is_none_or(|v| !crate::source::valid_commit(v)) {
        return (
            StatusCode::PRECONDITION_REQUIRED,
            "Refresh to select a synchronized Git revision.",
        )
            .into_response();
    }
    respond(create_and_publish(&project, body, revision, access.is_some()).await)
}

async fn create_and_publish(
    project: &Project,
    body: NewPipeline,
    revision: Option<&str>,
    team_access: bool,
) -> Result<Response> {
    let id = &body.pipeline;
    let language = body.language.as_deref().unwrap_or("python");
    let rev = project.revision().await?;
    ensure!(
        rev.sha.as_deref() == revision,
        "Revision changed. Reload the workspace before creating."
    );
    create(&rev.project, id, language, &body.connection)?;
    let Some(base) = rev.sha else {
        return Ok(StatusCode::NO_CONTENT.into_response());
    };
    let branch = env::var("PIPELARK_GIT_BRANCH")?;
    let root = &rev.project.root;
    let loader = format!("data_loaders/load_{id}.{}", plan::extension(language)?);
    plan::load(root, id).context("Check the starter pipeline metadata")?;
    if team_access {
        let block = format!("load_{id}");
        let report = inventory::report(root)?;
        for row in report["pipelines"]
            .as_array()
            .context("Missing inventory")?
        {
            let other = row["uuid"].as_str().context("Missing pipeline ID")?;
            if other != id {
                let blocks = plan::load(root, other).context("Cannot verify loader ownership")?;
                ensure!(
                    !blocks
                        .iter()
                        .any(|b| b.uuid == block && b.kind() == "data_loader"),
                    "Another pipeline references this loader. Choose a different ID."
                );
            }
        }
    }
    let metadata = fs::read_to_string(root.join("pipelines").join(id).join("metadata.yaml"))?;
    let code = fs::read_to_string(root.join(&loader))?;
    let sha =
        crate::publish::create(project, &branch, &base, id, &loader, &metadata, &code).await?;
    let active = crate::source::refresh(project, &branch).await.ok();
    Ok(Json(json!({"published":sha,"synced":active.as_ref()==Some(&sha)})).into_response())
}

async fn read_block(
    State((project, _)): State<App>,
    Path((id, uuid)): Path<(String, String)>,
) -> Response {
    respond(
        async {
            let rev = project.revision().await?;
            let path = block_path(&rev.project, &id, &uuid)?;
            Ok(Json(
                json!({"code":fs::read_to_string(path)?,"revision":rev.sha}),
            ))
        }
        .await,
    )
}

async fn save_block(
    State((project, runs)): State<App>,
    Path((id, uuid)): Path<(String, String)>,
    access: Option<Extension<Access>>,
    Json(edit): Json<Edit>,
) -> Response {
    let Ok(_guard) = runs.edit() else {
        return (StatusCode::CONFLICT, "A run or edit is active").into_response();
    };
    respond(
        save(&project, &id, &uuid, edit, access.as_deref())
            .await
            .map(Json),
    )
}

fn page() -> String {
    let (panel, script) = include_str!("overview.html")
        .split_once("<script>")
        .unwrap();
    include_str!("studio.html")
        .replace(
            "<script type=\"module\">",
            &format!("{panel}<script type=\"module\">"),
        )
        .replacen(
            "</script>",
            &format!(
                "{}\n{}\n{}\n{}\n{}\n{}\n{}\n{}\n{}\n{}\n{script}",
                include_str!("shortcuts.js"),
                include_str!("palette.js"),
                include_str!("diagnostics.js"),
                include_str!("backfill.js"),
                include_str!("edges.js"),
                include_str!("lineage.js"),
                include_str!("costs.js"),
                include_str!("advisor.js"),
                include_str!("calendar_view.js"),
                concat!(
                    include_str!("compare.js"),
                    "\n",
                    include_str!("readiness.js"),
                    "\n",
                    include_str!("shadow_review.js")
                )
            ),
            1,
        )
}

pub async fn serve(project: Project) -> Result<()> {
    let bind = env::var("PIPELARK_BIND").unwrap_or_else(|_| "127.0.0.1:7788".into());
    let bind = bind
        .parse::<std::net::SocketAddrV4>()
        .context("Invalid bind address")?;
    ensure!(
        *bind.ip() == std::net::Ipv4Addr::LOCALHOST || bind.to_string() == "0.0.0.0:7788",
        "Invalid bind address"
    );
    let limit = env::var("PIPELARK_MAX_RUNS")
        .unwrap_or_else(|_| "1".into())
        .parse::<u32>()?;
    ensure!(
        (1..=64).contains(&limit),
        "PIPELARK_MAX_RUNS must be 1 to 64"
    );
    crate::auth::init(&project.root)?;
    crate::audit::init(&project.root)?;
    ensure!(
        !crate::auth::enabled() || (project.runtime == "native" && bind.ip().is_loopback()),
        "Native authentication requires native runtime behind a local HTTPS proxy"
    );
    let policy = crate::access::load()?;
    if let Some(path) = env::var_os("PIPELARK_ACCESS_FILE") {
        ensure!(
            !PathBuf::from(path)
                .canonicalize()?
                .starts_with(&project.root),
            "Keep access policy outside the project"
        );
    }
    let role = env::var("PIPELARK_ROLE").unwrap_or_else(|_| "combined".into());
    ensure!(
        matches!(role.as_str(), "combined" | "scheduler" | "web" | "recovery"),
        "Expected PIPELARK_ROLE=combined, web, scheduler or recovery"
    );
    if matches!(role.as_str(), "web" | "scheduler") {
        ensure!(
            env::var_os("PIPELARK_SCHEDULE_FILE").is_some(),
            "Split roles require PIPELARK_SCHEDULE_FILE"
        );
        ensure!(
            env::var_os("PIPELARK_EXECUTORS").is_some() || crate::keys::enabled(),
            "Split roles require PIPELARK_EXECUTORS or managed SSH"
        );
    }
    let drain_limit = runs::drain_limit()?;
    let mut runs = runs::Runs::new(limit);
    runs.schedule =
        crate::schedule::Store::open(&project, if recovery() { "combined" } else { &role })?;
    #[cfg(unix)]
    if role == "scheduler" {
        let store = runs.schedule.clone().context("Missing schedule")?;
        crate::outbox::start(&project)?;
        eprintln!("Scheduler ready without HTTP");
        tokio::select! {
            _ = store.watch(project, runs.clone()) => {
                runs.stop_active().await;
                anyhow::bail!("Scheduler lost leadership. Review unconfirmed runs before retrying")
            },
            result = shutdown(&runs, drain_limit) => result?,
        }
        return Ok(());
    }
    let (user_policy, token_policy) = if crate::auth::enabled() {
        (policy, None)
    } else {
        (None, policy)
    };
    let hooks = crate::webhook::load(&project, token_policy.is_some())?;
    let listener = tokio::net::TcpListener::bind(bind).await?;
    let port = listener.local_addr()?.port();
    if recovery() {
        if let Ok(branch) = env::var("PIPELARK_GIT_BRANCH") {
            let sha = crate::source::accepted(&project.root, &branch).await?;
            project.sync.lock().unwrap().revision = Some(sha);
        }
    } else {
        crate::source::start_watch(&project)?;
        crate::outbox::start(&project)?;
        crate::backfill::recover(&project).await?;
    }
    let app = Router::new()
        .route(
            "/api/schedule/{id}",
            get(|state, path, access| crate::schedule::settings(state, path, access, None)).put(
                |state, path, access, body: Json<crate::schedule::Schedule>| {
                    crate::schedule::settings(state, path, access, Some(body))
                },
            ),
        )
        .route("/", get(|| async { Html(page()) }))
        .route("/mcp", post(crate::mcp::http))
        .route("/api/operate", post(operations::http))
        .route(
            "/api/edges/{id}",
            get(crate::edges::read).put(crate::edges::save),
        )
        .route(
            "/api/backfill/{id}",
            get(crate::backfill::history).post(crate::backfill::request),
        )
        .route("/api/impact/{id}/{uuid}", get(crate::impact::http))
        .route(
            "/api/block/{id}/{uuid}/branch",
            axum::routing::put(crate::branch::http),
        )
        .route(
            "/api/maintenance",
            get(|state, access| crate::schedule::maintenance(state, access, None)).put(
                |state, access, body: Json<crate::schedule::MaintenanceUpdate>| {
                    crate::schedule::maintenance(state, access, Some(body))
                },
            ),
        )
        .route("/api/readiness", get(readiness))
        .route("/api/inspect", get(inspect))
        .route("/api/report/{id}/{report}", get(crate::reports::http))
        .route("/api/check", post(check))
        .route("/api/history", get(history))
        .route("/api/runs/active", get(runs::active))
        .route(
            "/api/alerts",
            get(crate::alerts::settings).put(crate::alerts::save),
        )
        .route(
            "/api/ssh",
            get(crate::keys::list).post(crate::keys::generate),
        )
        .route("/api/ssh/hosts", post(crate::keys::register))
        .route("/api/plan/{id}", get(graph))
        .route("/api/create", post(create_at_revision))
        .route("/api/block/{id}/{uuid}", get(read_block).put(save_block))
        .route("/_pipelark/run/{id}", post(runs::start))
        .route("/_pipelark/status/{id}", get(runs::status))
        .route("/_pipelark/cancel/{id}/{partition}", post(runs::cancel));
    let app = if let Some(hooks) = hooks {
        app.route(
            "/api/webhooks/{id}",
            post(crate::webhook::receive)
                .layer::<_, std::convert::Infallible>(Extension(hooks))
                .layer(axum::extract::DefaultBodyLimit::max(0)),
        )
    } else {
        app
    };
    let closing = runs.clone();
    let app = app
        .with_state((project.clone(), runs))
        .route_layer(middleware::from_fn_with_state(
            (token_policy.clone(), port),
            protect,
        ))
        .route_layer(middleware::from_fn_with_state(
            token_policy,
            crate::audit::record,
        ));
    let app = if crate::auth::enabled() {
        app.route_layer(middleware::from_fn_with_state(
            user_policy,
            crate::auth::guard,
        ))
        .merge(crate::auth::routes())
    } else {
        app
    };
    eprintln!("Pipe Studio ready at http://127.0.0.1:{port}");
    eprintln!("MCP Code Mode at http://127.0.0.1:{port}/mcp");
    // Announce the bound port before recovery notices from the scheduler.
    #[cfg(unix)]
    if role == "combined"
        && let Some(store) = closing.schedule.clone()
    {
        tokio::spawn(store.watch(project, closing.clone()));
    }
    tokio::select! {
        result = async { axum::serve(listener, app).await } => result?,
        result = shutdown(&closing, drain_limit) => result?,
    }
    Ok(())
}

async fn shutdown(runs: &runs::Runs, limit: std::time::Duration) -> Result<()> {
    #[cfg(not(unix))]
    tokio::signal::ctrl_c().await?;
    #[cfg(not(unix))]
    let finished = runs.drain(limit).await;
    #[cfg(unix)]
    let finished = {
        use tokio::signal::unix::{SignalKind, signal};
        let mut term = signal(SignalKind::terminate())?;
        let mut int = signal(SignalKind::interrupt())?;
        tokio::select! { _ = term.recv() => {}, _ = int.recv() => {} }
        tokio::select! {
            done = runs.drain(limit) => done,
            _ = term.recv() => runs.stop_active().await,
            _ = int.recv() => runs.stop_active().await,
        }
    };
    if !finished {
        crate::FORCED_SHUTDOWN.store(true, std::sync::atomic::Ordering::Release);
    }
    Ok(())
}

pub fn init(root: &std::path::Path, empty: bool) -> Result<()> {
    ensure!(
        !root.try_exists()? && !root.is_symlink(),
        "Choose a new project directory"
    );
    fs::create_dir(root).context("Cannot create project directory")?;
    fs::write(root.join("metadata.yaml"), "project_type: standalone\n")?;
    if empty {
        fs::create_dir(root.join("pipelines"))?;
        fs::write(
            root.join("pipelines/.gitignore"),
            "# Keep this directory in Git before the first pipeline is created.\n",
        )?;
        fs::write(root.join(".gitignore"), include_str!("project.gitignore"))?;
        eprintln!(
            "Created an empty project. Open with pipelark serve '{}'",
            root.display()
        );
        return Ok(());
    }
    for folder in ["pipelines/daily_sales", "data_loaders", "transformers"] {
        fs::create_dir_all(root.join(folder))?;
    }
    fs::write(
        root.join("pipelines/daily_sales/metadata.yaml"),
        r#"uuid: daily_sales
name: Daily sales
type: python
variables:
  currency: USD
blocks:
  - uuid: orders
    type: data_loader
    language: python
    upstream_blocks: []
    downstream_blocks: [revenue, customers]
  - uuid: revenue
    type: transformer
    language: python
    upstream_blocks: [orders]
    downstream_blocks: [summary]
  - uuid: customers
    type: transformer
    language: python
    upstream_blocks: [orders]
    downstream_blocks: [summary]
  - uuid: summary
    type: transformer
    language: python
    upstream_blocks: [revenue, customers]
    downstream_blocks: []
"#,
    )?;
    fs::write(
        root.join("data_loaders/orders.py"),
        r#"@data_loader
def load_orders(**kwargs):
    return {"orders": [
        {"customer": "A", "amount": 42},
        {"customer": "B", "amount": 28},
        {"customer": "A", "amount": 15},
    ]}
"#,
    )?;
    fs::write(
        root.join("transformers/revenue.py"),
        r#"@transformer
def revenue(data):
    return sum(order["amount"] for order in data["orders"])
"#,
    )?;
    fs::write(
        root.join("transformers/customers.py"),
        r#"@transformer
def customers(data):
    return len({order["customer"] for order in data["orders"]})
"#,
    )?;
    fs::write(
        root.join("transformers/summary.py"),
        r#"@transformer
def summary(revenue, customers, **kwargs):
    report = f"{customers} customers · {revenue} {kwargs['currency']}"
    print(report)
    return report
"#,
    )?;
    eprintln!(
        "Created daily_sales. Open with pipelark serve '{}'",
        root.display()
    );
    Ok(())
}
