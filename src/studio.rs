use crate::{Project, control, inventory, plan, runs, storage};
use anyhow::{Context, Result, ensure};
use axum::{
    Json, Router,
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

type App = (Project, runs::Runs);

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

async fn protect(req: Request, next: Next) -> Response {
    let h = req.headers();
    if !h.get(header::HOST).is_some_and(|v| v == "127.0.0.1:7788")
        || h.get(header::ORIGIN)
            .is_some_and(|v| v != "http://127.0.0.1:7788")
        || (req.uri().path() != "/"
            && (h
                .get("sec-fetch-site")
                .is_some_and(|v| v != "same-origin" && v != "none")
                || (req.uri().path() != "/mcp" && !h.contains_key("x-pipelark"))))
    {
        return StatusCode::FORBIDDEN.into_response();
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

fn writable() -> Result<()> {
    ensure!(
        env::var_os("PIPELARK_GIT_BRANCH").is_none(),
        "Git mode is read-only. Edit the source repository."
    );
    Ok(())
}

fn create(project: &Project, id: &str) -> Result<StatusCode> {
    writable()?;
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
    source.write_all(
        b"@data_loader\ndef load(**kwargs):\n    return {'message': 'Hello from Pipelark'}\n",
    )?;
    let temp = tempfile::tempdir_in(&pipelines)?;
    fs::write(
        temp.path().join("metadata.yaml"),
        format!(
            "uuid: '{id}'\nname: '{id}'\ntype: python\nblocks:\n  - uuid: {block}\n    name: {block}\n    type: data_loader\n    language: python\n    upstream_blocks: []\n    downstream_blocks: []\n"
        ),
    )?;
    source
        .persist_noclobber(loaders.join(format!("{block}.py")))
        .context("Cannot create loader. Check for a conflicting name.")?;
    fs::rename(temp.path(), target)?;
    Ok(StatusCode::NO_CONTENT)
}

fn block_path(project: &Project, id: &str, uuid: &str) -> Result<PathBuf> {
    let blocks = plan::load(&project.root, id)?;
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
    let path = project.root.join(folder).join(format!("{uuid}.py"));
    ensure!(
        path.canonicalize()? == path && path.is_file(),
        "Expected a regular local Python file"
    );
    Ok(path)
}

#[derive(Deserialize)]
struct Edit {
    code: String,
    original: String,
}

fn save(project: &Project, id: &str, uuid: &str, edit: Edit) -> Result<StatusCode> {
    writable()?;
    let path = block_path(project, id, uuid)?;
    let mut temp = NamedTempFile::new_in(path.parent().unwrap())?;
    temp.write_all(edit.code.as_bytes())?;
    temp.as_file()
        .set_permissions(path.metadata()?.permissions())?;
    ensure!(
        fs::read_to_string(&path)? == edit.original,
        "File changed since opening. Reload before saving."
    );
    temp.persist(path)?;
    Ok(StatusCode::NO_CONTENT)
}

async fn inspect(State((project, _)): State<App>) -> Response {
    respond(inventory::report(&project.root).map(|mut data| {
        data["git_branch"] = json!(env::var("PIPELARK_GIT_BRANCH").ok());
        Json(data)
    }))
}

async fn history(State((project, _)): State<App>) -> Response {
    respond(storage::recent(&project.root).map(Json))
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
}

async fn create_pipeline(
    State((project, runs)): State<App>,
    Json(body): Json<NewPipeline>,
) -> Response {
    let Ok(_guard) = runs.edit() else {
        return (StatusCode::CONFLICT, "A run or edit is active").into_response();
    };
    respond(create(&project, &body.pipeline))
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
    Json(edit): Json<Edit>,
) -> Response {
    let Ok(_guard) = runs.edit() else {
        return (StatusCode::CONFLICT, "A run or edit is active").into_response();
    };
    respond(save(&project, &id, &uuid, edit))
}

pub async fn serve(project: Project) -> Result<()> {
    let bind = env::var("PIPELARK_BIND").unwrap_or_else(|_| "127.0.0.1:7788".into());
    ensure!(
        matches!(bind.as_str(), "127.0.0.1:7788" | "0.0.0.0:7788"),
        "Invalid bind address"
    );
    let listener = tokio::net::TcpListener::bind(bind).await?;
    let app = Router::new()
        .route("/", get(|| async { Html(include_str!("studio.html")) }))
        .route("/mcp", post(crate::mcp::http))
        .route("/api/inspect", get(inspect))
        .route("/api/history", get(history))
        .route("/api/plan/{id}", get(graph))
        .route("/api/create", post(create_pipeline))
        .route("/api/block/{id}/{uuid}", get(read_block).put(save_block))
        .route("/_pipelark/run/{id}", post(runs::start))
        .route("/_pipelark/status/{id}", get(runs::status))
        .route("/_pipelark/cancel/{id}/{partition}", post(runs::cancel))
        .with_state((project, runs::Runs::default()))
        .layer(middleware::from_fn(protect));
    eprintln!("Pipelark Studio ready at http://127.0.0.1:7788");
    eprintln!("Read-only MCP at http://127.0.0.1:7788/mcp");
    axum::serve(listener, app).await?;
    Ok(())
}

pub fn init(root: &std::path::Path) -> Result<()> {
    ensure!(
        !root.try_exists()? && !root.is_symlink(),
        "Choose a new project directory"
    );
    fs::create_dir(root).context("Cannot create project directory")?;
    fs::write(root.join("metadata.yaml"), "project_type: standalone\n")?;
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
