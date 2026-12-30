use anyhow::{Context, Result, ensure};
use axum::{
    Json, Router,
    extract::Request,
    http::{HeaderMap, StatusCode, header},
    middleware::Next,
    response::{IntoResponse, Redirect, Response},
    routing::get,
};
use rusqlite::{Connection, params};
use serde_json::json;
use sha2::{Digest, Sha256};
use std::{
    env,
    path::Path,
    time::{SystemTime, UNIX_EPOCH},
};

pub fn enabled() -> bool {
    env::var_os("PIPELARK_AUTH_DIR").is_some()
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
pub fn db() -> Result<Connection> {
    let path = env::var("PIPELARK_AUTH_DIR")?;
    let c = Connection::open(Path::new(&path).join("auth.sqlite3"))?;
    c.busy_timeout(std::time::Duration::from_millis(800))?;
    c.execute_batch("PRAGMA foreign_keys=ON; PRAGMA synchronous=FULL;")?;
    Ok(c)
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
        env::var_os("PIPELARK_ACCESS_FILE").is_none(),
        "Choose native authentication or a team token file"
    );
    ensure!(
        !crate::code_mode::writable()
            && !crate::studio::operations::operate()
            && !crate::studio::operations::admin(),
        "Native MCP access is read-only"
    );
    ensure!(
        env::var("PIPELARK_DISABLE_RUNS").as_deref() == Ok("1")
            && env::var_os("PIPELARK_SCHEDULE_FILE").is_none()
            && env::var("PIPELARK_ROLE").unwrap_or_else(|_| "combined".into()) == "combined",
        "Native authentication requires editor-only Studio with PIPELARK_DISABLE_RUNS=1"
    );
    let smtp = std::path::PathBuf::from(env::var("PIPELARK_SMTP_FILE")?);
    ensure!(
        smtp.is_absolute()
            && smtp.is_file()
            && !smtp.canonicalize()?.starts_with(root.canonicalize()?),
        "Keep SMTP credentials outside the project"
    );
    let path = std::path::PathBuf::from(env::var("PIPELARK_AUTH_DIR")?);
    ensure!(
        path.is_absolute()
            && path.is_dir()
            && !path.canonicalize()?.starts_with(root.canonicalize()?)
            && !path.join("auth.sqlite3").is_symlink(),
        "Use a dedicated private authentication directory outside the project"
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        ensure!(
            path.metadata()?.permissions().mode() & 0o077 == 0
                && smtp.metadata()?.permissions().mode() & 0o077 == 0,
            "Require private auth directory (0700) and SMTP file (0600)"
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
    let c = db()?;
    c.execute_batch("CREATE TABLE IF NOT EXISTS sessions(hash TEXT PRIMARY KEY,email TEXT NOT NULL,expires INTEGER NOT NULL,created INTEGER NOT NULL);
 CREATE TABLE IF NOT EXISTS tokens(hash TEXT PRIMARY KEY,email TEXT NOT NULL,expires INTEGER NOT NULL,kind TEXT NOT NULL,label TEXT NOT NULL,created INTEGER NOT NULL,family TEXT NOT NULL);
 CREATE INDEX IF NOT EXISTS token_family ON tokens(email,family);")?;
    crate::login::schema(&c)?;
    crate::oauth::schema(&c)?;
    Ok(())
}
pub fn csrf(h: &HeaderMap) -> bool {
    h.get_all(header::ORIGIN).iter().count() == 1
        && h.get(header::ORIGIN)
            .is_some_and(|o| o == origin().as_str())
}
pub fn session(h: &HeaderMap) -> Option<String> {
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
    let email: String = db()
        .ok()?
        .query_row(
            "SELECT email FROM sessions WHERE hash=? AND expires>?",
            params![digest(value?), now()],
            |r| r.get(0),
        )
        .ok()?;
    allowed(&email).then_some(email)
}
fn authenticate_mcp(h: &HeaderMap) -> Option<(String, String)> {
    let mut headers = h.get_all(header::AUTHORIZATION).iter();
    let (scheme, token) = headers.next()?.to_str().ok()?.split_once(' ')?;
    if headers.next().is_some() || !scheme.eq_ignore_ascii_case("Bearer") || token.len() < 32 {
        return None;
    }
    let (email, family): (String, String) = db()
        .ok()?
        .query_row(
            "SELECT email,family FROM tokens WHERE hash=? AND expires>?",
            params![digest(token), now()],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .ok()?;
    allowed(&email).then_some((email, family))
}
pub async fn guard(req: Request, next: Next) -> Response {
    let h = req.headers();
    let path = req.uri().path();
    if path == "/mcp" {
        let Some((email, family)) = authenticate_mcp(h) else {
            return (StatusCode::UNAUTHORIZED,[(header::WWW_AUTHENTICATE,format!("Bearer resource_metadata=\"{}/.well-known/oauth-protected-resource/mcp\", scope=\"mcp:read\"",issuer()))]).into_response();
        };
        eprintln!("MCP access actor={} family={}", digest(&email), family);
    } else {
        let permitted = match req.method().as_str() {
            "GET" => true,
            "POST" => path == "/api/create" && csrf(h),
            "PUT" => path.starts_with("/api/block/") && csrf(h),
            _ => false,
        };
        if !permitted {
            return StatusCode::FORBIDDEN.into_response();
        }
        if session(h).is_none() {
            return if path == "/" {
                Redirect::to("/auth/login").into_response()
            } else {
                StatusCode::UNAUTHORIZED.into_response()
            };
        }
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
    session(h).ok_or(StatusCode::UNAUTHORIZED)
}
const FAIL: StatusCode = StatusCode::SERVICE_UNAVAILABLE;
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
    let rows=db().map_err(|_|FAIL)?.execute("INSERT INTO tokens SELECT ?,?,?,'key',?,?,? WHERE (SELECT count(*) FROM tokens WHERE email=? AND kind='key' AND expires>?)<20",params![digest(&token),email,now()+86400*i64::from(k.days),k.label.trim(),now(),random(),email,now()]).map_err(|_|FAIL)?;
    if rows == 0 {
        return Err(StatusCode::TOO_MANY_REQUESTS);
    }
    Ok(Json(json!({"token":token})))
}
async fn list(h: HeaderMap) -> Reply {
    let email = session(&h).ok_or(StatusCode::UNAUTHORIZED)?;
    let c = db().map_err(|_| FAIL)?;
    let mut stmt=c.prepare("SELECT family,kind,label,coalesce((SELECT max(g.expires) FROM oauth_grants g WHERE g.family=tokens.family AND g.stage='refresh' AND g.used=0),expires) AS deadline FROM tokens WHERE email=? AND deadline>? ORDER BY created DESC").map_err(|_|FAIL)?;
    let keys=stmt.query_map(params![email,now()],|r|Ok(json!({"id":r.get::<_,String>(0)?,"kind":r.get::<_,String>(1)?,"label":r.get::<_,String>(2)?,"expires":r.get::<_,i64>(3)?}))).map_err(|_|FAIL)?.collect::<rusqlite::Result<Vec<_>>>().map_err(|_|FAIL)?;
    Ok(Json(
        json!({"email":email,"keys":keys,"resource":resource()}),
    ))
}
async fn revoke(
    h: HeaderMap,
    axum::extract::Path(id): axum::extract::Path<String>,
) -> Result<StatusCode, StatusCode> {
    let email = user(&h)?;
    db().map_err(|_| FAIL)?
        .execute(
            "DELETE FROM tokens WHERE email=? AND family=?",
            params![email, id],
        )
        .map_err(|_| FAIL)?;
    Ok(StatusCode::NO_CONTENT)
}
pub fn routes() -> Router {
    Router::new()
        .route("/auth/keys", get(list).post(issue))
        .route("/auth/keys/{id}", axum::routing::delete(revoke))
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
