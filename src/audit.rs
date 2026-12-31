// Opt-in trail of Studio and MCP actions and CLI approvals. Never store code, parameters, tokens or error text.
use crate::{access::Policy, approval, auth, history};
use anyhow::{Context, Result, anyhow, ensure};
use axum::{
    body::{Body, to_bytes},
    extract::{MatchedPath, Path as Params, Request, State},
    http::StatusCode,
    middleware::Next,
    response::{IntoResponse, Response},
};
use rusqlite::{Connection, OpenFlags, params};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    env, fs,
    path::{Path, PathBuf},
    sync::OnceLock,
};

const FILE: &str = "PIPELARK_AUDIT_FILE";
// Matches the default limit of the Axum body extractors behind this middleware.
const MAX_BODY: usize = 2 * 1024 * 1024;
static LOG: OnceLock<PathBuf> = OnceLock::new();
tokio::task_local! {
    static EVENT: Option<i64>;
}

/// Pseudonymous caller, set by the native sign-in guard.
#[derive(Clone)]
pub struct Actor(String);

impl Actor {
    pub fn user(email: &str) -> Self {
        Self::new("user", &auth::digest(&email.to_ascii_lowercase()))
    }
    fn new(kind: &str, digest: &str) -> Self {
        Self(format!("{kind}:{}", &digest[..16]))
    }
}

fn location() -> Result<Option<PathBuf>> {
    let Some(path) = env::var_os(FILE).map(PathBuf::from) else {
        return Ok(None);
    };
    ensure!(path.is_absolute(), "Set {FILE} to an absolute path");
    let name = path.file_name().context("Expected an audit file")?;
    let parent = path.parent().context("Expected an audit file")?;
    let parent = parent
        .canonicalize()
        .with_context(|| format!("Cannot resolve the {FILE} directory"))?;
    Ok(Some(parent.join(name)))
}

fn connect(path: &Path) -> Result<Connection> {
    // No CREATE flag: a deleted trail must block actions instead of restarting empty.
    Ok(Connection::open_with_flags(
        path,
        OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NOFOLLOW,
    )?)
}

/// Call once at Studio startup. Does nothing unless PIPELARK_AUDIT_FILE is set.
pub fn init(root: &Path) -> Result<()> {
    let Some(path) = location()? else {
        return Ok(());
    };
    ensure!(
        !path.starts_with(root.canonicalize()?),
        "Keep {FILE} outside the project"
    );
    if !history::private_file_exists(&path)? {
        let mut options = fs::File::options();
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        options.write(true).create_new(true).open(&path)?;
    }
    connect(&path)?.execute_batch(
        "CREATE TABLE IF NOT EXISTS audit(
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            timestamp_ms INTEGER NOT NULL DEFAULT (CAST(unixepoch('subsec') * 1000 AS INTEGER)),
            actor TEXT NOT NULL, surface TEXT NOT NULL, action TEXT NOT NULL,
            target TEXT NOT NULL, result TEXT NOT NULL DEFAULT 'pending', status INTEGER
        );",
    )?;
    LOG.set(path)
        .map_err(|_| anyhow!("The audit trail is already initialized"))
}

fn insert(
    db: &Connection,
    actor: &str,
    surface: &str,
    action: &str,
    target: &str,
) -> rusqlite::Result<i64> {
    db.execute(
        "INSERT INTO audit(actor,surface,action,target) VALUES(?1,?2,?3,?4)",
        params![actor, surface, action, target],
    )?;
    Ok(db.last_insert_rowid())
}

/// Records an operator decision around `act`. Does nothing unless PIPELARK_AUDIT_FILE is set.
/// Use the action `proposals.approve` or `proposals.reject`.
pub fn decision(
    action: &'static str,
    proposal: &str,
    act: impl FnOnce() -> Result<()>,
) -> Result<()> {
    let event = (|| {
        let Some(path) = location()? else {
            return Ok(None);
        };
        ensure!(
            history::private_file_exists(&path)?,
            "No audit trail at {FILE}. Start Studio to create it"
        );
        let db = connect(&path)?;
        let id = insert(&db, "local", "cli", action, &target([Some(proposal)]))?;
        Ok(Some((db, id)))
    })();
    let event = match event {
        // A broken trail must not keep a dangerous proposal open.
        Err(e) if action == "proposals.reject" => {
            eprintln!("Cannot record audit event: {e}");
            None
        }
        event => event.context("Audit trail unavailable. The decision was not started")?,
    };
    let outcome = act();
    let result = if outcome.is_ok() {
        "succeeded"
    } else {
        "failed"
    };
    if let Some((db, id)) = event
        && let Err(e) = db.execute(
            "UPDATE audit SET result=?1 WHERE id=?2",
            params![result, id],
        )
    {
        eprintln!("Cannot record audit result for event {id}: {e}");
    }
    outcome
}

/// Links the current MCP event to the approval it just spent. Does nothing without a trail.
/// Pass only an ID that matched a stored proposal, because callers can submit anything.
pub fn spent(proposal: &str) {
    let (Some(path), Ok(Some(id))) = (LOG.get(), EVENT.try_with(|id| *id)) else {
        return;
    };
    // Saved before the change starts, so an interrupted call keeps the link.
    let saved = connect(path).and_then(|db| {
        Ok(db.execute(
            "UPDATE audit SET target=target||'/'||?1 WHERE id=?2",
            params![proposal, id],
        )?)
    });
    if let Err(e) = saved {
        eprintln!("Cannot link audit event {id} to its proposal: {e}");
    }
}

/// Newest events first, for the CLI. Reads PIPELARK_AUDIT_FILE without a running Studio.
pub fn recent(limit: u32) -> Result<Value> {
    let path = location()?.with_context(|| format!("Set {FILE}"))?;
    ensure!(
        history::private_file_exists(&path)?,
        "No audit trail at {FILE}"
    );
    let db = connect(&path)?;
    let mut query = db.prepare(
        "SELECT id,timestamp_ms,actor,surface,action,target,result,status
         FROM audit ORDER BY id DESC LIMIT ?1",
    )?;
    let events = query
        .query_map([limit], |r| {
            Ok(json!({
                "id": r.get::<_, i64>(0)?, "timestamp_ms": r.get::<_, i64>(1)?,
                "actor": r.get::<_, String>(2)?, "surface": r.get::<_, String>(3)?,
                "action": r.get::<_, String>(4)?, "target": r.get::<_, String>(5)?,
                "result": r.get::<_, String>(6)?, "status": r.get::<_, Option<u16>>(7)?
            }))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(json!({"events": events}))
}

// Callers control these fields, so anything unlike an ID could be a misplaced secret.
fn target<'a>(parts: impl IntoIterator<Item = Option<&'a str>>) -> String {
    let parts: Vec<_> = parts
        .into_iter()
        .flatten()
        .map(|id| {
            let valid = (1..=128).contains(&id.len())
                && id.chars().all(|c| c.is_alphanumeric() || "_-".contains(c));
            if valid { id } else { "invalid" }
        })
        .collect();
    parts.join("/")
}

// Separates previews and hold releases from ordinary runs and edits. Unclear input keeps the general name.
fn variant<'a>(action: &'a str, input: &Value) -> &'a str {
    match action {
        "backfills.run" if input.is_object() && input["confirm"].is_null() => "backfills.preview",
        "schedules.set" if !input["acknowledge_minute"].is_null() => "schedules.release_hold",
        "schedules.set" if input["check_now"] == true => "schedules.check_now",
        "schedules.set" if !input["review_gap"].is_null() => "schedules.review_gap",
        _ => action,
    }
}

fn operation(args: &Value) -> (String, String) {
    let action = args["action"].as_str().filter(|a| {
        (1..=32).contains(&a.len()) && a.bytes().all(|b| b.is_ascii_lowercase() || b == b'.')
    });
    let item = ["partition", "alias"]
        .iter()
        .find_map(|key| args[*key].as_str())
        .or_else(|| args["input"]["block"].as_str())
        .or_else(|| args["input"]["batch"].as_str());
    (
        variant(action.unwrap_or("invalid"), &args["input"]).to_owned(),
        target([args["pipeline"].as_str(), item]),
    )
}

// Follows the dispatch order in code_mode::call. Discovery calls are not actions.
fn tool(request: &Value) -> Option<(String, String)> {
    let params = &request["params"];
    if request.get("id").is_none()
        || request["method"] != "tools/call"
        || params["name"] != "execute"
    {
        return None;
    }
    let args = &params["arguments"];
    let action = if args.get("report").is_some() {
        "reports.read"
    } else if args.get("action").is_some() {
        return Some(operation(args));
    } else if args.get("block").is_none() {
        "code.evaluate"
    } else if args.get("edit").is_some() {
        "blocks.edit"
    } else {
        "blocks.show"
    };
    let ids = target([args["pipeline"].as_str(), args["block"].as_str()]);
    Some((action.to_owned(), ids))
}

async fn write<T: Send + 'static>(
    path: &'static Path,
    f: impl FnOnce(Connection) -> rusqlite::Result<T> + Send + 'static,
) -> Result<T> {
    tokio::task::spawn_blocking(move || Ok(f(connect(path)?)?)).await?
}

#[derive(Deserialize)]
struct Reply {
    result: Option<ToolResult>,
}
#[derive(Deserialize)]
struct ToolResult {
    #[serde(default, rename = "isError")]
    is_error: bool,
    #[serde(default)]
    content: Vec<Content>,
}
#[derive(Deserialize)]
struct Content {
    #[serde(default)]
    text: String,
}

// The ID of a proposal created by approval::gate instead of running the change.
fn proposed(result: &ToolResult) -> Option<String> {
    let reply: Value = serde_json::from_str(&result.content.first()?.text).ok()?;
    (reply["status"] == "approval_required" && reply["executed"] == false)
        .then(|| target([reply["proposal"].as_str()]))
}

/// Middleware for identified callers. Apply it outside `studio::protect` and inside `auth::guard`.
pub async fn record(
    State(tokens): State<Option<Policy>>,
    route: MatchedPath,
    Params(ids): Params<HashMap<String, String>>,
    mut req: Request,
    next: Next,
) -> Response {
    let Some(path) = LOG.get().map(PathBuf::as_path) else {
        return next.run(req).await;
    };
    let route = route.as_str();
    if req.method().is_safe() {
        return next.run(req).await;
    }
    let actor = if let Some(actor) = req.extensions().get::<Actor>() {
        Some(actor.clone())
    } else if let Some(policy) = &tokens {
        policy
            .digest(req.headers())
            .map(|digest| Actor::new("token", &digest))
    } else if auth::enabled() {
        auth::session(req.headers()).map(|email| Actor::user(&email))
    } else {
        Some(Actor("local".into()))
    };
    // Unidentified requests are rejected further in. Recording them would let anyone fill the disk.
    let Some(Actor(actor)) = actor else {
        return next.run(req).await;
    };

    let mcp = route == "/mcp";
    let mut body = Value::Null;
    if mcp
        || matches!(
            route,
            "/api/operate" | "/api/create" | "/api/backfill/{id}" | "/api/schedule/{id}"
        )
    {
        let (parts, stream) = req.into_parts();
        let Ok(bytes) = to_bytes(stream, MAX_BODY).await else {
            return StatusCode::PAYLOAD_TOO_LARGE.into_response();
        };
        body = serde_json::from_slice(&bytes).unwrap_or_default();
        req = Request::from_parts(parts, Body::from(bytes));
    }
    let ids = || target(["id", "uuid", "partition"].map(|key| ids.get(key).map(String::as_str)));
    let (action, target) = match (req.method().as_str(), route) {
        (_, "/mcp") => match tool(&body) {
            Some(call) => call,
            None => return next.run(req).await,
        },
        (_, "/api/operate") => operation(&body),
        (_, "/api/create") => (
            "pipelines.create".into(),
            target([body["pipeline"].as_str()]),
        ),
        (method, route) => {
            let action = match (method, route) {
                ("POST", "/api/check") => "pipelines.check",
                ("PUT", "/api/maintenance") => "maintenance.set",
                ("PUT", "/api/block/{id}/{uuid}/branch") => "blocks.propose",
                ("PUT", "/api/block/{id}/{uuid}") => "blocks.edit",
                ("PUT", "/api/edges/{id}") => "edges.set",
                ("POST", "/api/backfill/{id}") => "backfills.run",
                ("PUT", "/api/schedule/{id}") => "schedules.set",
                ("PUT", "/api/alerts") => "alerts.set",
                ("POST", "/api/ssh") => "ssh.generate",
                ("POST", "/api/ssh/hosts") => "ssh.register",
                ("POST", "/_pipelark/run/{id}" | "/api/webhooks/{id}") => "runs.start",
                ("POST", "/_pipelark/cancel/{id}/{partition}") => "runs.stop",
                ("POST", "/auth/keys") => "keys.issue",
                ("DELETE", "/auth/keys/{id}") => "keys.revoke",
                _ => route,
            };
            (variant(action, &body).to_owned(), ids())
        }
    };
    let surface = match route {
        "/mcp" => "mcp",
        "/api/webhooks/{id}" => "webhook",
        _ => "studio",
    };

    // Commit before acting: a crash or disconnect leaves a pending event, never a silent action.
    let stop = action == "runs.stop";
    // Expressions return caller-controlled values that could imitate a proposal.
    let gated = mcp && action != "code.evaluate" && approval::enabled();
    let event = write(path, move |db| {
        insert(&db, &actor, surface, &action, &target)
    })
    .await;
    let id = match event {
        Ok(id) => Some(id),
        Err(e) => {
            eprintln!("Cannot record audit event: {e}");
            // A full disk must not prevent an operator from stopping a run.
            if !stop {
                return (
                    StatusCode::SERVICE_UNAVAILABLE,
                    "Audit trail unavailable. The action was not started.",
                )
                    .into_response();
            }
            None
        }
    };

    let mut response = EVENT.scope(id, next.run(req)).await;
    let status = response.status();
    let mut failed = !status.is_success();
    let mut proposal = None;
    if mcp && !failed {
        // Tool failures travel inside a 200 response that is already in memory.
        let (parts, stream) = response.into_parts();
        let Ok(bytes) = to_bytes(stream, usize::MAX).await else {
            return StatusCode::INTERNAL_SERVER_ERROR.into_response();
        };
        let reply = serde_json::from_slice::<Reply>(&bytes)
            .ok()
            .and_then(|reply| reply.result);
        failed = reply.as_ref().is_none_or(|result| result.is_error);
        if gated && !failed {
            proposal = reply.as_ref().and_then(proposed);
        }
        response = Response::from_parts(parts, Body::from(bytes));
    }
    let result = match status {
        StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN => "denied",
        _ if failed => "failed",
        _ if proposal.is_some() => "proposed",
        _ => "succeeded",
    };
    if let Some(id) = id
        && let Err(e) = write(path, move |db| {
            db.execute(
                "UPDATE audit SET result=?1,status=?2,target=target||coalesce('/'||?4,'')
                 WHERE id=?3",
                params![result, status.as_u16(), id, proposal],
            )
        })
        .await
    {
        eprintln!("Cannot record audit result for event {id}: {e}");
    }
    response
}
