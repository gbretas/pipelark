use crate::auth::{
    allowed, checked_session, csrf, digest, issuer, now, origin, random, resource, stored,
};
use crate::identity_db::write;
use axum::{
    Form, Json, Router,
    extract::{OriginalUri, Query, rejection::FormRejection},
    http::{HeaderMap, StatusCode, header},
    response::{Html, IntoResponse, Redirect, Response, Result},
    routing::{get, post},
};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use serde::Deserialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use url::Url;

const CLIENT: &str = "pipelark-claude";
const CALLBACK: &str = "https://claude.ai/api/mcp/auth_callback";
const SCOPE: &str = "mcp:read";
const ACCESS_TTL: i64 = 900;
const GRANT_TTL: i64 = 30 * 86400;

pub fn routes() -> Router {
    Router::new()
        .route("/.well-known/oauth-protected-resource/mcp", get(protected))
        .route("/.well-known/oauth-protected-resource", get(protected))
        .route("/.well-known/oauth-authorization-server", get(metadata))
        .route("/oauth/authorize", get(authorize).post(consent))
        .route("/oauth/token", post(token))
}

async fn protected() -> Json<Value> {
    Json(
        json!({"resource":resource(),"authorization_servers":[issuer()],
        "scopes_supported":[SCOPE],"bearer_methods_supported":["header"]}),
    )
}
async fn metadata() -> Json<Value> {
    Json(
        json!({"issuer":issuer(),"authorization_endpoint":format!("{}/oauth/authorize",origin()),
        "token_endpoint":format!("{}/oauth/token",issuer()),
        "response_types_supported":["code"],"response_modes_supported":["query"],
        "grant_types_supported":["authorization_code","refresh_token"],
        "token_endpoint_auth_methods_supported":["none"],"code_challenge_methods_supported":["S256"],
        "scopes_supported":[SCOPE],"authorization_response_iss_parameter_supported":true}),
    )
}

#[derive(Deserialize)]
struct Authorization {
    client_id: String,
    redirect_uri: String,
    response_type: String,
    resource: String,
    scope: Option<String>,
    code_challenge_method: String,
    code_challenge: String,
    state: String,
}

const UNAVAILABLE: StatusCode = StatusCode::SERVICE_UNAVAILABLE;
async fn authorize(
    h: HeaderMap,
    OriginalUri(uri): OriginalUri,
    Query(q): Query<Authorization>,
) -> Result<Response> {
    if q.client_id != CLIENT
        || q.redirect_uri != CALLBACK
        || q.response_type != "code"
        || q.resource != resource()
        || q.scope.as_deref().unwrap_or(SCOPE) != SCOPE
        || q.code_challenge_method != "S256"
        || q.code_challenge.len() != 43
        || URL_SAFE_NO_PAD.decode(&q.code_challenge).is_err()
        || q.state.is_empty()
        || q.state.len() > 1024
        // PostgreSQL rejects NUL in text, which would look like an outage.
        || q.state.contains('\0')
        || uri.query().unwrap_or_default().len() > 1800
    {
        return Err(StatusCode::BAD_REQUEST.into());
    }
    let Some(email) = checked_session(&h)? else {
        let mut login = Url::parse(&format!("{}/auth/login", origin())).map_err(|_| UNAVAILABLE)?;
        login.query_pairs_mut().append_pair(
            "next",
            &format!("/oauth/authorize?{}", uri.query().unwrap_or_default()),
        );
        return Ok(Redirect::to(login.as_str()).into_response());
    };
    let nonce = random();
    stored(write(|tx| {
        let t = now();
        tx.execute("DELETE FROM oauth_grants WHERE expires<=$1", &[&t])?;
        tx.execute(
            "INSERT INTO oauth_grants(hash,stage,email,audience,expires,challenge,state,family)
             VALUES($1,'consent',$2,$3,$4,$5,$6,$7)",
            &[
                &digest(&nonce),
                &email,
                &q.resource,
                &(t + 300),
                &q.code_challenge,
                &q.state,
                &random(),
            ],
        )
    }))?;
    let escaped = email
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;");
    let html = include_str!("consent.html")
        .replace("{{nonce}}", &nonce)
        .replace("{{email}}", &escaped);
    Ok(([(header::CONTENT_SECURITY_POLICY,"default-src 'none'; style-src 'unsafe-inline'; form-action 'self' https://claude.ai; frame-ancestors 'none'; base-uri 'none'")],Html(html)).into_response())
}

#[derive(Deserialize)]
struct Decision {
    nonce: String,
    decision: String,
}

async fn consent(h: HeaderMap, Form(form): Form<Decision>) -> Result<Redirect> {
    if !csrf(&h) || !matches!(form.decision.as_str(), "allow" | "deny") {
        return Err(StatusCode::FORBIDDEN.into());
    }
    let email = checked_session(&h)?.ok_or(StatusCode::UNAUTHORIZED)?;
    let code = random();
    let stage = if form.decision == "allow" {
        "code"
    } else {
        "denied"
    };
    let state: String = stored(write(|tx| {
        let t = now();
        tx.optional(
            "UPDATE oauth_grants SET hash=$1, stage=$2, expires=$3 WHERE hash=$4 AND stage='consent'
             AND email=$5 AND audience=$6 AND expires>$7 RETURNING state",
            &[&digest(&code), &stage, &(t + 60), &digest(&form.nonce), &email, &resource(), &t],
            |r| r.get(0),
        )
    }))?
    .ok_or(StatusCode::BAD_REQUEST)?;
    let mut target = Url::parse(CALLBACK).map_err(|_| UNAVAILABLE)?;
    let (key, value) = if stage == "code" {
        ("code", code.as_str())
    } else {
        ("error", "access_denied")
    };
    target
        .query_pairs_mut()
        .append_pair(key, value)
        .append_pair("state", &state)
        .append_pair("iss", &issuer());
    Ok(Redirect::to(target.as_str()))
}

#[derive(Deserialize)]
struct Exchange {
    grant_type: String,
    client_id: String,
    redirect_uri: Option<String>,
    resource: String,
    scope: Option<String>,
    code: Option<String>,
    code_verifier: Option<String>,
    refresh_token: Option<String>,
    client_secret: Option<String>,
}

fn error(reason: &str) -> Response {
    (StatusCode::BAD_REQUEST, Json(json!({"error":reason}))).into_response()
}

async fn token(h: HeaderMap, form: Result<Form<Exchange>, FormRejection>) -> Response {
    let Ok(Form(f)) = form else {
        return error("invalid_request");
    };
    if f.client_id != CLIENT || h.contains_key(header::AUTHORIZATION) || f.client_secret.is_some() {
        return error("invalid_client");
    }
    if f.resource != resource() {
        return error("invalid_target");
    }
    if f.scope.as_deref().unwrap_or(SCOPE) != SCOPE {
        return error("invalid_scope");
    }
    let (stage, secret, challenge) = match f.grant_type.as_str() {
        "authorization_code" => {
            let (Some(code), Some(v)) = (f.code, f.code_verifier) else {
                return error("invalid_request");
            };
            if f.redirect_uri.as_deref() != Some(CALLBACK)
                || !(43..=128).contains(&v.len())
                || !v
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"-._~".contains(&b))
            {
                return error("invalid_grant");
            }
            (
                "code",
                code,
                URL_SAFE_NO_PAD.encode(Sha256::digest(v.as_bytes())),
            )
        }
        "refresh_token" => {
            let Some(refresh) = f.refresh_token else {
                return error("invalid_request");
            };
            ("refresh", refresh, String::new())
        }
        _ => return error("unsupported_grant_type"),
    };
    let result = tokio::task::spawn_blocking(move || exchange(stage, &secret, &challenge)).await;
    match stored(result.unwrap_or_else(|e| Err(e.into()))) {
        Ok(Some(body)) => Json(body).into_response(),
        Ok(None) => error("invalid_grant"),
        Err(_) => (
            UNAVAILABLE,
            [(header::RETRY_AFTER, "5")],
            Json(json!({"error":"temporarily_unavailable"})),
        )
            .into_response(),
    }
}

fn exchange(stage: &str, secret: &str, challenge: &str) -> anyhow::Result<Option<Value>> {
    let hash = digest(secret);
    write(|tx| {
        // Recheck the grant under the family lock shared with revocation and replay.
        let Some(family): Option<String> = tx.optional(
            "SELECT family FROM oauth_grants WHERE hash=$1",
            &[&hash],
            |r| r.get(0),
        )?
        else {
            return Ok(None);
        };
        tx.lock(&family)?;
        let time = now();
        let Some((email, expires, used)) = tx.optional(
            "SELECT email,expires,used FROM oauth_grants WHERE hash=$1 AND stage=$2
             AND audience=$3 AND challenge=$4 AND expires>$5 AND family=$6",
            &[&hash, &stage, &resource(), &challenge, &time, &family],
            |r| Ok((r.get::<String>(0)?, r.get::<i64>(1)?, r.get::<i64>(2)?)),
        )?
        else {
            return Ok(None);
        };
        if !allowed(&email) {
            return Ok(None);
        }
        // A spent code or refresh token voids the whole grant, including its replacement.
        let previous = tx.execute(
            "DELETE FROM tokens WHERE email=$1 AND kind='oauth' AND family=$2",
            &[&email, &family],
        )?;
        if used != 0 || (stage == "refresh" && previous == 0) {
            return Ok(None);
        }
        if tx.execute(
            "UPDATE oauth_grants SET used=1 WHERE hash=$1 AND used=0",
            &[&hash],
        )? != 1
        {
            return Ok(None);
        }
        let deadline = if stage == "code" {
            time + GRANT_TTL
        } else {
            expires
        };
        let ttl = ACCESS_TTL.min(deadline - time);
        let access = random();
        let refresh = random();
        tx.execute(
            "INSERT INTO oauth_grants(hash,stage,email,audience,expires,challenge,state,family)
             VALUES($1,'refresh',$2,$3,$4,'','',$5)",
            &[&digest(&refresh), &email, &resource(), &deadline, &family],
        )?;
        tx.execute(
            "INSERT INTO tokens(hash,email,expires,kind,label,created,family)
             VALUES($1,$2,$3,'oauth','Claude',$4,$5)",
            &[&digest(&access), &email, &(time + ttl), &time, &family],
        )?;
        Ok(Some(
            json!({"access_token":access,"token_type":"Bearer","expires_in":ttl,"refresh_token":refresh,"scope":SCOPE}),
        ))
    })
}
