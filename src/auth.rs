use crate::access::Policy;
use crate::identity_db;
use anyhow::{Context, Result, ensure};
use axum::{
    Json, Router,
    extract::{MatchedPath, Request, State},
    http::{HeaderMap, StatusCode, header},
    middleware::Next,
    response::{IntoResponse, Redirect, Response},
    routing::get,
};
use serde_json::json;
use sha2::{Digest, Sha256};
use std::{
    env,
    path::Path,
    sync::atomic::{AtomicBool, Ordering},
    time::{SystemTime, UNIX_EPOCH},
};

pub fn enabled() -> bool {
    identity_db::enabled()
}
pub fn origin() -> String {
    env::var("PIPELARK_STUDIO_ORIGIN").expect("Studio origin")
}
pub fn issuer() -> String {
    env::var("PIPELARK_MCP_ORIGIN").unwrap_or_else(|_| origin())
}
pub fn resource() -> String {
    format!("{}/mcp", issuer())
}
pub fn now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs() as i64
}
pub fn random() -> String {
    let mut bytes = [0u8; 32];
    getrandom::fill(&mut bytes).expect("OS randomness");
    bytes.iter().map(|x| format!("{x:02x}")).collect()
}
pub fn digest(s: &str) -> String {
    format!("{:x}", Sha256::digest(s.as_bytes()))
}
pub fn allowed(email: &str) -> bool {
    !email.is_empty()
        && env::var("PIPELARK_AUTH_USERS")
            .unwrap_or_default()
            .split(',')
            .any(|user| user.trim().eq_ignore_ascii_case(email))
}
pub fn init(root: &Path) -> Result<()> {
    if !enabled() {
        ensure!(
            [
                "PIPELARK_AUTH_USERS",
                "PIPELARK_STUDIO_ORIGIN",
                "PIPELARK_MCP_ORIGIN",
                "PIPELARK_SMTP_FILE"
            ]
            .iter()
            .all(|k| env::var_os(k).is_none()),
            "Incomplete native authentication configuration"
        );
        return Ok(());
    }
    ensure!(
        [
            "PIPELARK_MCP_WRITE",
            "PIPELARK_MCP_OPERATE",
            "PIPELARK_MCP_ADMIN"
        ]
        .iter()
        .all(|key| env::var(*key).as_deref() != Ok("1")),
        "Native MCP access is read-only"
    );
    let role = env::var("PIPELARK_ROLE").unwrap_or_else(|_| "combined".into());
    match env::var("PIPELARK_DISABLE_RUNS").as_deref() {
        Ok("1") => ensure!(
            role == "combined" && env::var_os("PIPELARK_SCHEDULE_FILE").is_none(),
            "Editor-only sign-in requires combined Studio without a schedule file"
        ),
        Ok("0") => ensure!(
            role == "web" && env::var_os("PIPELARK_ACCESS_FILE").is_some(),
            "Authenticated runs require PIPELARK_ROLE=web and an email access policy"
        ),
        _ => anyhow::bail!(
            "Set PIPELARK_DISABLE_RUNS=1 for editor-only sign-in or 0 for split execution"
        ),
    }
    let smtp = std::path::PathBuf::from(env::var("PIPELARK_SMTP_FILE")?);
    ensure!(
        smtp.is_absolute()
            && smtp.is_file()
            && !smtp.canonicalize()?.starts_with(root.canonicalize()?),
        "Keep SMTP credentials outside the project"
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        ensure!(
            smtp.metadata()?.permissions().mode() & 0o077 == 0,
            "Require private SMTP file (0600)"
        );
    }
    env::var("PIPELARK_STUDIO_ORIGIN").context("Set PIPELARK_STUDIO_ORIGIN")?;
    for base in [origin(), issuer()] {
        let url = url::Url::parse(&base)?;
        ensure!(
            url.scheme() == "https" && url.origin().ascii_serialization() == base,
            "Expected HTTPS origin without path"
        );
    }
    ensure!(
        env::var("PIPELARK_AUTH_USERS")?
            .split(',')
            .all(|s| s.trim().contains('@')),
        "List authorized emails"
    );
    identity_db::init(root)
}
pub fn csrf(h: &HeaderMap) -> bool {
    h.get_all(header::ORIGIN).iter().count() == 1
        && h.get(header::ORIGIN)
            .is_some_and(|o| o == origin().as_str())
}

/// Identity storage failed, so the caller's access is unknown. Never treat it as a refusal or a pass.
pub struct Unavailable;
impl IntoResponse for Unavailable {
    fn into_response(self) -> Response {
        (
            StatusCode::SERVICE_UNAVAILABLE,
            [(header::RETRY_AFTER, "5")],
            "Sign-in service unavailable. No pipeline action was started. Wait a moment and try again.",
        )
            .into_response()
    }
}
impl From<Unavailable> for StatusCode {
    fn from(_: Unavailable) -> Self {
        Self::SERVICE_UNAVAILABLE
    }
}
static DOWN: AtomicBool = AtomicBool::new(false);
// Log transitions only. Driver errors can carry emails, so their text stays out.
pub fn stored<T>(result: Result<T>) -> Result<T, Unavailable> {
    let down = result.is_err();
    if DOWN.swap(down, Ordering::Relaxed) != down {
        eprintln!(
            "Pipe Studio identity storage {}",
            if down { "is unavailable" } else { "recovered" }
        );
    }
    result.map_err(|_| Unavailable)
}
fn session_cookie(h: &HeaderMap) -> Option<&str> {
    let mut value = None;
    for line in h.get_all(header::COOKIE) {
        for pair in line.to_str().ok()?.split(';') {
            if let Some(key) = pair.trim().strip_prefix("__Host-pipelark=")
                && value.replace(key).is_some()
            {
                return None;
            }
        }
    }
    value
}
pub fn checked_session(h: &HeaderMap) -> Result<Option<String>, Unavailable> {
    let Some(value) = session_cookie(h) else {
        return Ok(None);
    };
    Ok(stored(identity_db::session(&digest(value)))?.filter(|email| allowed(email)))
}
pub fn session(h: &HeaderMap) -> Option<String> {
    checked_session(h).ok().flatten()
}
fn bearer(h: &HeaderMap) -> Option<&str> {
    let mut headers = h.get_all(header::AUTHORIZATION).iter();
    let (scheme, token) = headers.next()?.to_str().ok()?.split_once(' ')?;
    if headers.next().is_some() || !scheme.eq_ignore_ascii_case("Bearer") || token.len() < 32 {
        return None;
    }
    Some(token)
}
fn authenticate_mcp(h: &HeaderMap) -> Result<Option<(String, String)>, Unavailable> {
    let Some(token) = bearer(h) else {
        return Ok(None);
    };
    Ok(stored(identity_db::token(&digest(token)))?.filter(|(email, _)| allowed(email)))
}
pub async fn guard(
    State(policy): State<Option<Policy>>,
    route: MatchedPath,
    mut req: Request,
    next: Next,
) -> Response {
    let h = req.headers();
    let path = route.as_str();
    let mcp = path == "/mcp";
    let email = if mcp {
        let identity = match authenticate_mcp(h) {
            Ok(identity) => identity,
            Err(e) => return e.into_response(),
        };
        let Some((email, family)) = identity else {
            return (StatusCode::UNAUTHORIZED,[(header::WWW_AUTHENTICATE,format!("Bearer resource_metadata=\"{}/.well-known/oauth-protected-resource/mcp\", scope=\"mcp:read\"",issuer()))]).into_response();
        };
        eprintln!("MCP access actor={} family={}", digest(&email), family);
        email
    } else {
        let operate = policy.is_some() && env::var("PIPELARK_DISABLE_RUNS").as_deref() == Ok("0");
        let permitted = match (req.method().as_str(), path) {
            (
                "GET",
                "/"
                | "/api/inspect"
                | "/api/readiness"
                | "/api/history"
                | "/api/runs/active"
                | "/api/maintenance"
                | "/api/impact/{id}/{uuid}"
                | "/api/plan/{id}"
                | "/api/edges/{id}"
                | "/api/report/{id}/{report}"
                | "/api/block/{id}/{uuid}"
                | "/_pipelark/status/{id}",
            ) => true,
            ("POST", "/api/create")
            | ("PUT", "/api/block/{id}/{uuid}/branch")
            | ("PUT", "/api/block/{id}/{uuid}")
            | ("PUT", "/api/edges/{id}") => csrf(h),
            ("GET", "/api/schedule/{id}" | "/api/backfill/{id}") => operate,
            (
                "POST",
                "/api/backfill/{id}"
                | "/api/operate"
                | "/_pipelark/run/{id}"
                | "/_pipelark/cancel/{id}/{partition}",
            )
            | ("PUT", "/api/schedule/{id}") => operate && csrf(h),
            _ => false,
        };
        if !permitted {
            return StatusCode::FORBIDDEN.into_response();
        }
        let identity = match checked_session(h) {
            Ok(identity) => identity,
            Err(e) => return e.into_response(),
        };
        let Some(email) = identity else {
            return if path == "/" {
                Redirect::to("/auth/login").into_response()
            } else {
                StatusCode::UNAUTHORIZED.into_response()
            };
        };
        email
    };
    req.extensions_mut()
        .insert(crate::audit::Actor::user(&email));
    if let Some(policy) = policy
        && path != "/"
    {
        let Some(access) = policy.user(&email, mcp) else {
            return StatusCode::FORBIDDEN.into_response();
        };
        req.extensions_mut().insert(access);
    }
    next.run(req).await
}
#[derive(serde::Deserialize)]
struct Key {
    label: String,
    days: u32,
}
type Reply = Result<Json<serde_json::Value>, StatusCode>;
fn user(h: &HeaderMap) -> Result<String, StatusCode> {
    if !csrf(h) {
        return Err(StatusCode::FORBIDDEN);
    }
    checked_session(h)?.ok_or(StatusCode::UNAUTHORIZED)
}
async fn issue(h: HeaderMap, Json(k): Json<Key>) -> Reply {
    let email = user(&h)?;
    if !(1..=90).contains(&k.days)
        || k.label.trim().is_empty()
        || k.label.len() > 64
        || k.label.chars().any(char::is_control)
    {
        return Err(StatusCode::BAD_REQUEST);
    }
    let token = format!("plk_{}", random());
    if !stored(identity_db::issue(
        &digest(&token),
        &email,
        now() + 86400 * i64::from(k.days),
        k.label.trim(),
        &random(),
    ))? {
        return Err(StatusCode::TOO_MANY_REQUESTS);
    }
    Ok(Json(json!({"token":token})))
}
async fn list(h: HeaderMap) -> Reply {
    let email = checked_session(&h)?.ok_or(StatusCode::UNAUTHORIZED)?;
    let keys = stored(identity_db::keys(&email))?;
    Ok(Json(
        json!({"email":email,"keys":keys,"resource":resource()}),
    ))
}
async fn revoke(
    h: HeaderMap,
    axum::extract::Path(id): axum::extract::Path<String>,
) -> Result<StatusCode, StatusCode> {
    let email = user(&h)?;
    stored(identity_db::revoke(&email, &id))?;
    Ok(StatusCode::NO_CONTENT)
}
pub fn routes() -> Router {
    Router::new()
        .route("/auth/keys", get(list).post(issue))
        .route("/auth/keys/{id}", axum::routing::delete(revoke))
        .route_layer(axum::middleware::from_fn_with_state(
            None::<Policy>,
            crate::audit::record,
        ))
        .merge(crate::login::routes())
        .merge(crate::oauth::routes())
        .layer(axum::extract::DefaultBodyLimit::max(16384))
        .layer(axum::middleware::from_fn(
            |req: Request, next: Next| async move {
                let mut res = next.run(req).await;
                for (name, value) in [
                    (header::CACHE_CONTROL, "no-store"),
                    (header::REFERRER_POLICY, "same-origin"),
                    (header::X_FRAME_OPTIONS, "DENY"),
                    (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
                ] {
                    res.headers_mut().insert(name, value.parse().unwrap());
                }
                res
            },
        ))
}
