use crate::{Project, access::Access, runs};
use anyhow::{Context, Result, ensure};
use axum::{
    Extension,
    body::Bytes,
    extract::{Path, State},
    http::{HeaderMap, StatusCode, header},
    response::{IntoResponse, Response},
};
use sha2::{Digest, Sha256};
use std::{collections::HashSet, env, fs, io, path::PathBuf, sync::Arc};

#[derive(Clone)]
pub struct Hooks {
    pipelines: Arc<HashSet<String>>,
    directory: PathBuf,
}

pub fn load(project: &Project, authenticated: bool) -> Result<Option<Hooks>> {
    if crate::studio::recovery()
        || (env::var_os("PIPELARK_WEBHOOK_PIPELINES").is_none()
            && env::var_os("PIPELARK_WEBHOOK_DIR").is_none())
    {
        return Ok(None);
    }
    ensure!(authenticated, "Webhooks require PIPELARK_ACCESS_FILE");
    let names = env::var("PIPELARK_WEBHOOK_PIPELINES").context("Set PIPELARK_WEBHOOK_PIPELINES")?;
    let mut pipelines = HashSet::new();
    for id in names.split(',').map(str::trim) {
        ensure!(
            (1..=96).contains(&id.len())
                && id
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"_-".contains(&b))
                && pipelines.insert(id.to_owned()),
            "Expected distinct, explicit pipeline IDs in PIPELARK_WEBHOOK_PIPELINES"
        );
    }
    let path =
        PathBuf::from(env::var_os("PIPELARK_WEBHOOK_DIR").context("Set PIPELARK_WEBHOOK_DIR")?);
    ensure!(path.is_absolute(), "Use an absolute PIPELARK_WEBHOOK_DIR");
    let directory = path
        .canonicalize()
        .context("Cannot resolve PIPELARK_WEBHOOK_DIR")?;
    ensure!(
        directory.is_dir()
            && !directory.starts_with(&project.root)
            && !path.starts_with(&project.root),
        "Keep PIPELARK_WEBHOOK_DIR outside the project"
    );
    Ok(Some(Hooks {
        pipelines: Arc::new(pipelines),
        directory,
    }))
}

fn claim(path: &std::path::Path) -> io::Result<()> {
    // Persist before dispatch. A crash here requires review rather than a second start.
    fs::File::create_new(path)?.sync_all()?;
    fs::File::open(path.parent().unwrap())?.sync_all()
}

pub async fn receive(
    State((project, runs)): State<(Project, runs::Runs)>,
    Path(id): Path<String>,
    Extension(hooks): Extension<Hooks>,
    Extension(access): Extension<Access>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    if crate::studio::recovery()
        || !hooks.pipelines.contains(&id)
        || !headers.contains_key(header::AUTHORIZATION)
        || headers.contains_key(header::COOKIE)
        || !headers.get("x-pipelark").is_some_and(|v| v == "webhook")
        || !access.allows(&id, "view")
        || !access.allows(&id, "run")
    {
        return StatusCode::FORBIDDEN.into_response();
    }
    let mut keys = headers.get_all("idempotency-key").iter();
    let Some(key) = keys.next().map(|value| value.as_bytes()) else {
        return StatusCode::BAD_REQUEST.into_response();
    };
    if !body.is_empty()
        || keys.next().is_some()
        || !(1..=128).contains(&key.len())
        || !key
            .iter()
            .all(|b| b.is_ascii_alphanumeric() || b"._:-".contains(b))
        || headers.get_all("x-pipelark-revision").iter().count() > 1
    {
        return StatusCode::BAD_REQUEST.into_response();
    }
    let digest = Sha256::new()
        .chain_update(&id)
        .chain_update([0])
        .chain_update(key)
        .finalize();
    let path = hooks.directory.join(format!("{digest:x}.claim"));
    let duplicate = || {
        (
            StatusCode::CONFLICT,
            "Event already claimed. Review run history.",
        )
            .into_response()
    };
    if path.exists() {
        return duplicate();
    }
    let Ok(permit) = runs.reserve() else {
        return (StatusCode::TOO_MANY_REQUESTS, "Run capacity exhausted").into_response();
    };
    let Ok(revision) = project.revision().await else {
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    };
    if revision.sha.as_deref().map(str::as_bytes)
        != headers.get("x-pipelark-revision").map(|v| v.as_bytes())
    {
        return StatusCode::PRECONDITION_FAILED.into_response();
    }
    let marker = path.clone();
    match tokio::task::spawn_blocking(move || claim(&marker)).await {
        Ok(Ok(())) => {}
        Ok(Err(e)) if e.kind() == io::ErrorKind::AlreadyExists => return duplicate(),
        _ => return StatusCode::SERVICE_UNAVAILABLE.into_response(),
    }
    let response = runs::admit(
        runs,
        id,
        revision,
        permit,
        Some(Extension(access)),
        None,
        None,
    );
    if response.status() == StatusCode::ACCEPTED {
        return response;
    }
    // Admission returned before spawning a worker. Only this claim can be released.
    if fs::remove_file(path).is_err() {
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    }
    response.status().into_response()
}
