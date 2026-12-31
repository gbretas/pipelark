use crate::auth::{
    Unavailable, allowed, checked_session, csrf, digest, now, origin, random, stored,
};
use crate::identity_db::{Transaction, read, write};
use anyhow::{Result, anyhow};
use argon2::{Argon2, PasswordHash, PasswordHasher, PasswordVerifier, password_hash::SaltString};
use axum::{
    Json, Router,
    extract::DefaultBodyLimit,
    http::{HeaderMap, StatusCode, header},
    response::{Html, IntoResponse, Redirect, Response},
    routing::{get, post},
};
use lettre::{Message, SmtpTransport, Transport, transport::smtp::authentication::Credentials};
use serde::Deserialize;
use std::{env, time::Duration};
use tokio::{
    sync::{Semaphore, SemaphorePermit},
    task::spawn_blocking,
};

const LOGIN: &str = include_str!("login.html");
const COOKIE: &str = "__Host-pipelark";
const RECENT: i64 = 600;
const SESSION_SECONDS: i64 = 8 * 3600;
static WORK: Semaphore = Semaphore::const_new(4);
static MAIL: Semaphore = Semaphore::const_new(4);

pub fn routes() -> Router {
    Router::new()
        .route("/auth/login", get(|| async { Html(LOGIN) }).post(login))
        .route("/auth/password", get(password_page).post(change_password))
        .route("/auth/logout", post(logout))
        .layer(DefaultBodyLimit::max(4096))
}

#[derive(Deserialize)]
struct Smtp {
    host: String,
    port: u16,
    user: String,
    password: String,
    sender: String,
}

fn send(email: &str, code: &str) -> Result<()> {
    let config: Smtp = serde_json::from_slice(&std::fs::read(env::var("PIPELARK_SMTP_FILE")?)?)?;
    let client = match config.port {
        465 => SmtpTransport::relay(&config.host)?,
        587 => SmtpTransport::starttls_relay(&config.host)?,
        _ => return Err(anyhow!("Expected SMTP 465 or 587")),
    }
    .credentials(Credentials::new(config.user, config.password))
    .timeout(Some(Duration::from_secs(15)))
    .build();
    let message = Message::builder()
        .from(config.sender.parse()?)
        .to(email.parse()?)
        .subject("Your Pipe Studio sign-in code")
        .body(format!(
            "Enter this code at {} to sign in to Pipe Studio.\n\n{code}\n\nIt expires in 10 minutes. Do not share this code. If you did not request it, ignore this email.",
            origin()
        ))?;
    client.send(&message)?;
    Ok(())
}

fn limit(tx: &mut Transaction<'_>, bucket: &str, seconds: i64, max: i64) -> Result<bool> {
    let t = now();
    let changed = tx.execute(
        "INSERT INTO login_limits(bucket,until_ts,attempts) VALUES ($1,$2,1)
         ON CONFLICT(bucket) DO UPDATE SET
         attempts=CASE WHEN login_limits.until_ts<=$3 THEN 1 ELSE login_limits.attempts+1 END,
         until_ts=CASE WHEN login_limits.until_ts<=$3 THEN $2 ELSE login_limits.until_ts END
         WHERE login_limits.until_ts<=$3 OR login_limits.attempts<$4",
        &[&bucket, &(t + seconds), &t, &max],
    )?;
    Ok(changed == 1)
}

fn request_code(email: String) -> Result<()> {
    if !allowed(&email) {
        return Ok(());
    }
    let code = random()[..16].to_owned();
    let hash = digest(&code);
    let issued = write(|tx| {
        tx.lock(&email)?;
        if !limit(tx, &format!("email:{email}"), 60, 1)?
            || !limit(tx, &format!("hour:{email}"), 3600, 6)?
        {
            return Ok(false);
        }
        tx.execute(
            "INSERT INTO login_codes(email,hash,expires) VALUES ($1,$2,$3)
             ON CONFLICT(email) DO UPDATE SET hash=excluded.hash, expires=excluded.expires",
            &[&email, &hash, &(now() + RECENT)],
        )?;
        Ok(true)
    })?;
    if issued && send(&email, &code).is_err() {
        write(|tx| {
            tx.execute(
                "DELETE FROM login_codes WHERE email=$1 AND hash=$2",
                &[&email, &hash],
            )
        })?;
        return Err(anyhow!("SMTP delivery failed"));
    }
    Ok(())
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Login {
    email: String,
    method: String,
    #[serde(default)]
    value: String,
}

// None means refused. An error always means the service failed, never the credential.
fn authenticate(body: Login) -> Result<Option<String>> {
    let email = body.email;
    let eligible = allowed(&email);
    let key = if eligible {
        format!("{}:{email}", body.method)
    } else {
        "unknown".into()
    };
    // Commit rate limits even if credential verification fails.
    let permitted = write(|tx| Ok(limit(tx, "login", 60, 120)? && limit(tx, &key, 300, 8)?))?;
    if !permitted {
        return Ok(None);
    }
    let mut verified = None;
    if body.method == "password" {
        let stored: Option<String> = read(|tx| {
            tx.optional(
                "SELECT hash FROM passwords WHERE email=$1",
                &[&email],
                |r| r.get(0),
            )
        })?;
        let Some(hash) = stored else {
            let _ = password_hash(&body.value);
            return Ok(None);
        };
        if !PasswordHash::new(&hash).is_ok_and(|phc| {
            Argon2::default()
                .verify_password(body.value.as_bytes(), &phc)
                .is_ok()
        }) {
            return Ok(None);
        }
        verified = Some(hash);
    }
    write(|tx| {
        tx.lock(&email)?;
        let valid = if let Some(hash) = verified {
            tx.optional(
                "SELECT 1 FROM passwords WHERE email=$1 AND hash=$2",
                &[&email, &hash],
                |_| Ok(()),
            )?
            .is_some()
        } else {
            let hash = digest(&body.value.trim().to_ascii_lowercase());
            tx.execute(
                "DELETE FROM login_codes WHERE email=$1 AND hash=$2 AND expires>$3",
                &[&email, &hash, &now()],
            )? == 1
        };
        // Check the allowlist after storage, so an outage looks the same for every address.
        if !valid || !eligible {
            return Ok(None);
        }
        let token = random();
        let t = now();
        tx.execute("DELETE FROM sessions WHERE expires<=$1", &[&t])?;
        tx.execute(
            "INSERT INTO sessions(hash,email,expires,created) VALUES ($1,$2,$3,$4)",
            &[&digest(&token), &email, &(t + SESSION_SECONDS), &t],
        )?;
        tx.execute("DELETE FROM login_limits WHERE bucket=$1", &[&key])?;
        Ok(Some(token))
    })
}

fn cookie(value: &str, ttl: i64) -> Response {
    let cookie = format!("{COOKIE}={value}; HttpOnly; Secure; SameSite=Lax; Path=/; Max-Age={ttl}");
    (StatusCode::NO_CONTENT, [(header::SET_COOKIE, cookie)]).into_response()
}

// Writes without using the address, so the answer cannot reveal who has access.
fn accepts_codes() -> Result<()> {
    write(|tx| tx.execute("DELETE FROM login_codes WHERE expires<=$1", &[&now()]))?;
    Ok(())
}

async fn work<T: Send + 'static>(
    permit: SemaphorePermit<'static>,
    f: impl FnOnce() -> Result<T> + Send + 'static,
) -> Result<T, Unavailable> {
    let result = spawn_blocking(move || {
        let _permit = permit;
        f()
    })
    .await;
    stored(result.unwrap_or_else(|e| Err(e.into())))
}

async fn login(h: HeaderMap, Json(mut body): Json<Login>) -> Response {
    if !csrf(&h) {
        return StatusCode::FORBIDDEN.into_response();
    }
    body.email = body.email.trim().to_ascii_lowercase();
    if body.method == "email" {
        let Ok(permit) = WORK.try_acquire() else {
            return StatusCode::TOO_MANY_REQUESTS.into_response();
        };
        if let Err(e) = work(permit, accepts_codes).await {
            return e.into_response();
        }
        if let Ok(permit) = MAIL.try_acquire() {
            spawn_blocking(move || {
                let _permit = permit;
                if request_code(body.email).is_err() {
                    eprintln!("Pipe Studio could not deliver a sign-in code")
                }
            });
        }
        return StatusCode::ACCEPTED.into_response();
    }
    if !matches!(body.method.as_str(), "code" | "password")
        || body.value.is_empty()
        || body.value.len() > 1024
        // PostgreSQL rejects NUL in text, which would look like an outage.
        || body.email.contains('\0')
    {
        return StatusCode::BAD_REQUEST.into_response();
    }
    let Ok(permit) = WORK.try_acquire() else {
        return StatusCode::TOO_MANY_REQUESTS.into_response();
    };
    match work(permit, move || authenticate(body)).await {
        Ok(Some(token)) => cookie(&token, SESSION_SECONDS),
        Ok(None) => StatusCode::UNAUTHORIZED.into_response(),
        Err(e) => e.into_response(),
    }
}

fn session_hash(h: &HeaderMap) -> Option<String> {
    let mut found = None;
    for value in h.get_all(header::COOKIE) {
        for entry in value.to_str().ok()?.split(';') {
            let (key, val) = entry.trim().split_once('=')?;
            if key == COOKIE && found.replace(digest(val)).is_some() {
                return None;
            }
        }
    }
    found
}

fn recent(email: &str, hash: &str) -> Result<bool> {
    read(|tx| {
        let t = now();
        Ok(tx
            .optional(
                "SELECT 1 FROM sessions WHERE hash=$1 AND email=$2 AND created>$3 AND expires>$4",
                &[&hash, &email, &(t - RECENT), &t],
                |_| Ok(()),
            )?
            .is_some())
    })
}

async fn password_page(h: HeaderMap) -> Result<Response, Unavailable> {
    if let (Some(email), Some(hash)) = (checked_session(&h)?, session_hash(&h))
        && stored(recent(&email, &hash))?
    {
        return Ok(Html(LOGIN).into_response());
    }
    Ok(Redirect::to("/auth/login?next=/auth/password").into_response())
}

fn password_hash(password: &str) -> Result<String> {
    let salt = SaltString::encode_b64(&random().as_bytes()[..32])
        .map_err(|_| anyhow!("Salt generation failed"))?;
    Argon2::default()
        .hash_password(password.as_bytes(), &salt)
        .map(|h| h.to_string())
        .map_err(|_| anyhow!("Hashing failed"))
}

#[derive(Deserialize)]
struct Password {
    password: String,
}

async fn change_password(
    h: HeaderMap,
    Json(input): Json<Password>,
) -> Result<StatusCode, StatusCode> {
    if !csrf(&h) {
        return Err(StatusCode::FORBIDDEN);
    }
    let (Some(email), Some(hash)) = (checked_session(&h)?, session_hash(&h)) else {
        return Err(StatusCode::UNAUTHORIZED);
    };
    if input.password.chars().count() < 15 || input.password.len() > 1024 {
        return Err(StatusCode::BAD_REQUEST);
    }
    let Ok(permit) = WORK.try_acquire() else {
        return Err(StatusCode::TOO_MANY_REQUESTS);
    };
    let changed = work(permit, move || {
        if !recent(&email, &hash)? {
            return Ok(false);
        }
        let phc = password_hash(&input.password)?;
        write(|tx| {
            tx.lock(&email)?;
            let t = now();
            if tx.execute(
                "DELETE FROM sessions WHERE hash=$1 AND email=$2 AND created>$3 AND expires>$4",
                &[&hash, &email, &(t - RECENT), &t],
            )? != 1
            {
                return Ok(false);
            }
            tx.execute(
                "INSERT INTO passwords(email,hash) VALUES ($1,$2)
                 ON CONFLICT(email) DO UPDATE SET hash=excluded.hash",
                &[&email, &phc],
            )?;
            tx.execute("DELETE FROM login_codes WHERE email=$1", &[&email])?;
            tx.execute("DELETE FROM sessions WHERE email=$1", &[&email])?;
            Ok(true)
        })
    })
    .await?;
    if changed {
        Ok(StatusCode::NO_CONTENT)
    } else {
        Err(StatusCode::UNAUTHORIZED)
    }
}

async fn logout(h: HeaderMap) -> Response {
    if !csrf(&h) {
        return StatusCode::FORBIDDEN.into_response();
    }
    if let Some(hash) = session_hash(&h)
        && let Err(e) = stored(write(|tx| {
            tx.execute("DELETE FROM sessions WHERE hash=$1", &[&hash])
        }))
    {
        return e.into_response();
    }
    cookie("", 0)
}
