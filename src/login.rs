use crate::auth::{allowed, csrf, db, digest, now, origin, random, session};
use anyhow::{Result, anyhow, ensure};
use argon2::{Argon2, PasswordHash, PasswordHasher, PasswordVerifier, password_hash::SaltString};
use axum::{
    Json, Router,
    extract::DefaultBodyLimit,
    http::{HeaderMap, StatusCode, header},
    response::{Html, IntoResponse, Redirect, Response},
    routing::{get, post},
};
use lettre::{Message, SmtpTransport, Transport, transport::smtp::authentication::Credentials};
use rusqlite::{Connection, OptionalExtension, params};
use serde::Deserialize;
use std::{env, time::Duration};
use tokio::{sync::Semaphore, task::spawn_blocking};

const LOGIN: &str = include_str!("login.html");
const COOKIE: &str = "__Host-pipelark";
const RECENT: i64 = 600;
const SESSION_SECONDS: i64 = 8 * 3600;
static WORK: Semaphore = Semaphore::const_new(4);
static MAIL: Semaphore = Semaphore::const_new(4);

pub fn schema(c: &Connection) -> Result<()> {
    c.execute_batch(
        "CREATE TABLE IF NOT EXISTS passwords(email TEXT PRIMARY KEY, hash TEXT NOT NULL);
         CREATE TABLE IF NOT EXISTS login_codes(email TEXT PRIMARY KEY, hash TEXT NOT NULL, expires INTEGER NOT NULL);
         CREATE TABLE IF NOT EXISTS login_limits(bucket TEXT PRIMARY KEY, until_ts INTEGER NOT NULL, attempts INTEGER NOT NULL);",
    )?;
    Ok(())
}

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

fn limit(c: &Connection, bucket: &str, seconds: i64, max: i64) -> Result<bool> {
    let t = now();
    let changed = c.execute(
        "INSERT INTO login_limits VALUES (?1,?2,1) ON CONFLICT(bucket) DO UPDATE SET
         attempts=CASE WHEN until_ts<=?3 THEN 1 ELSE attempts+1 END,
         until_ts=CASE WHEN until_ts<=?3 THEN ?2 ELSE until_ts END
         WHERE until_ts<=?3 OR attempts<?4",
        params![bucket, t + seconds, t, max],
    )?;
    Ok(changed == 1)
}

fn request_code(email: String) -> Result<()> {
    if !allowed(&email) {
        return Ok(());
    }
    let c = db()?;
    if !limit(&c, &format!("email:{email}"), 60, 1)?
        || !limit(&c, &format!("hour:{email}"), 3600, 6)?
    {
        return Ok(());
    }
    let code = random()[..16].to_owned();
    let hash = digest(&code);
    c.execute(
        "INSERT OR REPLACE INTO login_codes VALUES (?1,?2,?3)",
        params![email, hash, now() + RECENT],
    )?;
    drop(c);
    if send(&email, &code).is_err() {
        db()?.execute(
            "DELETE FROM login_codes WHERE email=? AND hash=?",
            params![email, hash],
        )?;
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

fn authenticate(body: Login) -> Result<String> {
    let email = body.email;
    let mut c = db()?;
    ensure!(limit(&c, "login", 60, 120)?, "Too many attempts");
    let eligible = allowed(&email);
    let key = if eligible {
        format!("{}:{email}", body.method)
    } else {
        "unknown".into()
    };
    ensure!(limit(&c, &key, 300, 8)?, "Too many attempts");
    let mut verified = None;
    if body.method == "password" {
        let stored: Option<String> = c
            .query_row("SELECT hash FROM passwords WHERE email=?", [&email], |r| {
                r.get(0)
            })
            .optional()?;
        let Some(hash) = stored else {
            let _ = password_hash(&body.value);
            return Err(anyhow!("Invalid credentials"));
        };
        let phc = PasswordHash::new(&hash).map_err(|_| anyhow!("Invalid credential"))?;
        ensure!(
            Argon2::default()
                .verify_password(body.value.as_bytes(), &phc)
                .is_ok(),
            "Invalid password"
        );
        verified = Some(hash);
    }
    ensure!(eligible, "Not permitted");
    let tx = c.transaction()?;
    if let Some(hash) = verified {
        ensure!(
            tx.query_row(
                "SELECT EXISTS(SELECT 1 FROM passwords WHERE email=? AND hash=?)",
                params![email, hash],
                |r| r.get::<_, bool>(0)
            )?,
            "Password changed"
        );
    } else {
        let hash = digest(&body.value.trim().to_ascii_lowercase());
        ensure!(
            tx.execute(
                "DELETE FROM login_codes WHERE email=? AND hash=? AND expires>?",
                params![email, hash, now()]
            )? == 1,
            "Invalid code"
        );
    }
    let token = random();
    let t = now();
    tx.execute("DELETE FROM sessions WHERE expires<=?", [t])?;
    tx.execute(
        "INSERT INTO sessions(hash,email,expires,created) VALUES (?,?,?,?)",
        params![digest(&token), email, t + SESSION_SECONDS, t],
    )?;
    tx.execute("DELETE FROM login_limits WHERE bucket=?", [key])?;
    tx.commit()?;
    Ok(token)
}

fn cookie(value: &str, ttl: i64) -> Response {
    let cookie = format!("{COOKIE}={value}; HttpOnly; Secure; SameSite=Lax; Path=/; Max-Age={ttl}");
    (StatusCode::NO_CONTENT, [(header::SET_COOKIE, cookie)]).into_response()
}

async fn login(h: HeaderMap, Json(mut body): Json<Login>) -> Response {
    if !csrf(&h) {
        return StatusCode::FORBIDDEN.into_response();
    }
    body.email = body.email.trim().to_ascii_lowercase();
    if body.method == "email" {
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
    {
        return StatusCode::BAD_REQUEST.into_response();
    }
    let Ok(permit) = WORK.try_acquire() else {
        return StatusCode::TOO_MANY_REQUESTS.into_response();
    };
    match spawn_blocking(move || {
        let _permit = permit;
        authenticate(body)
    })
    .await
    {
        Ok(Ok(token)) => cookie(&token, SESSION_SECONDS),
        _ => StatusCode::UNAUTHORIZED.into_response(),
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

fn recent(c: &Connection, email: &str, hash: &str) -> Result<bool> {
    Ok(c.query_row("SELECT EXISTS(SELECT 1 FROM sessions WHERE hash=? AND email=? AND created>? AND expires>?)",params![hash,email,now()-RECENT,now()],|r|r.get(0))?)
}

async fn password_page(h: HeaderMap) -> Response {
    if let (Some(email), Some(hash)) = (session(&h), session_hash(&h))
        && db()
            .and_then(|c| recent(&c, &email, &hash))
            .unwrap_or(false)
    {
        return Html(LOGIN).into_response();
    }
    Redirect::to("/auth/login?next=/auth/password").into_response()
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

async fn change_password(h: HeaderMap, Json(input): Json<Password>) -> StatusCode {
    if !csrf(&h) {
        return StatusCode::FORBIDDEN;
    }
    let (Some(email), Some(hash)) = (session(&h), session_hash(&h)) else {
        return StatusCode::UNAUTHORIZED;
    };
    if input.password.chars().count() < 15 || input.password.len() > 1024 {
        return StatusCode::BAD_REQUEST;
    }
    let Ok(permit) = WORK.try_acquire() else {
        return StatusCode::TOO_MANY_REQUESTS;
    };
    let result = spawn_blocking(move || -> Result<()> {
        let _permit = permit;
        let mut c = db()?;
        ensure!(recent(&c, &email, &hash)?, "Sign in again");
        let phc = password_hash(&input.password)?;
        let tx = c.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        ensure!(recent(&tx, &email, &hash)?, "Sign in again");
        tx.execute(
            "INSERT OR REPLACE INTO passwords VALUES (?,?)",
            params![email, phc],
        )?;
        tx.execute("DELETE FROM login_codes WHERE email=?", [&email])?;
        tx.execute("DELETE FROM sessions WHERE email=?", [&email])?;
        tx.commit()?;
        Ok(())
    })
    .await;
    if matches!(result, Ok(Ok(()))) {
        StatusCode::NO_CONTENT
    } else {
        StatusCode::UNAUTHORIZED
    }
}

async fn logout(h: HeaderMap) -> Response {
    if !csrf(&h) {
        return StatusCode::FORBIDDEN.into_response();
    }
    if let Some(hash) = session_hash(&h)
        && db()
            .and_then(|c| Ok(c.execute("DELETE FROM sessions WHERE hash=?", [hash])?))
            .is_err()
    {
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    }
    cookie("", 0)
}
