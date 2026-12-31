use crate::{Project, access::Access, publish, runs, source, studio};
use anyhow::{Context, Result, ensure};
use axum::{
    Extension, Json,
    extract::{Path, State},
    http::StatusCode,
    response::{IntoResponse, Response},
};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::env;

/// Independent of PIPELARK_GIT_WRITE, so the configured branch can stay read-only.
pub fn enabled() -> bool {
    !studio::recovery()
        && env::var("PIPELARK_GIT_PROPOSE").as_deref() == Ok("1")
        && env::var_os("PIPELARK_GIT_BRANCH").is_some()
}

// The same edit on the same base gets the same name, so a retry cannot push it twice.
fn branch_name(uuid: &str, base: &str, path: &str, code: &str) -> String {
    let slug: String = uuid
        .chars()
        .take(60)
        .map(|c| match c {
            'a'..='z' | 'A'..='Z' | '0'..='9' | '_' => c,
            _ => '-',
        })
        .collect();
    let digest = format!(
        "{:x}",
        Sha256::digest(format!("{base}\0{path}\0{code}").as_bytes())
    );
    format!("pipelark/{slug}-{}", &digest[..12])
}

// Rebuild the link from owner and repository. The remote URL can hold credentials.
fn pull_request(remote: &str, base: &str, branch: &str) -> Option<String> {
    let path = match remote.strip_prefix("git@github.com:") {
        Some(path) => path.to_owned(),
        None => {
            let url = url::Url::parse(remote).ok()?;
            if !matches!(url.host_str()?, "github.com" | "ssh.github.com") {
                return None;
            }
            url.path().to_owned()
        }
    };
    let path = path.trim_matches('/');
    let (owner, repo) = path.strip_suffix(".git").unwrap_or(path).split_once('/')?;
    if [owner, repo].iter().any(|part| {
        part.is_empty()
            || !part
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b))
    }) {
        return None;
    }
    let mut url = url::Url::parse("https://github.com/?expand=1").ok()?;
    url.path_segments_mut().ok()?.clear().extend([
        owner,
        repo,
        "compare",
        &format!("{base}...{branch}"),
    ]);
    Some(url.into())
}

pub async fn propose(
    project: &Project,
    id: &str,
    uuid: &str,
    edit: studio::Edit,
    access: Option<&Access>,
) -> Result<Value> {
    ensure!(
        enabled(),
        "Branch edits are disabled. Ask the operator about PIPELARK_GIT_PROPOSE."
    );
    static SLOT: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(1);
    let _permit = SLOT
        .try_acquire()
        .context("Another branch edit is in progress. Nothing was published. Try again.")?;
    let target = env::var("PIPELARK_GIT_BRANCH")?;
    let rev = project.revision().await?;
    let base = rev.sha.as_deref().context("Missing Git revision")?;
    ensure!(
        edit.revision.as_deref() == Some(base),
        "Revision changed. Reload the block before creating a branch."
    );
    let path = studio::block_path(&rev.project, id, uuid)?;
    publish::authorize(
        &rev.project,
        id,
        uuid,
        &path,
        access,
        &["view", "edit", "publish"],
    )?;
    let relative = path.strip_prefix(&rev.project.root)?;
    let branch = branch_name(
        uuid,
        base,
        relative.to_str().context("Invalid block path")?,
        &edit.code,
    );
    let commit = publish::propose(
        project,
        &target,
        &branch,
        base,
        relative,
        &edit.original,
        &edit.code,
    )
    .await?;
    // The push succeeded. A missing link must not look like a failed edit.
    let link = source::output(
        source::file_git(&project.root).args(["remote", "get-url", "--push", "origin"]),
        "origin lookup",
    )
    .await
    .ok()
    .and_then(|remote| pull_request(&remote, &target, &branch));
    Ok(json!({
        "proposed": commit, "branch": branch, "base": target,
        "revision": base, "pull_request": link,
    }))
}

/// Runs keep their own snapshot and the checkout does not change, so no edit lock is needed.
pub async fn http(
    State((project, _)): State<(Project, runs::Runs)>,
    Path((id, uuid)): Path<(String, String)>,
    access: Option<Extension<Access>>,
    Json(edit): Json<studio::Edit>,
) -> Response {
    if !enabled() {
        return StatusCode::FORBIDDEN.into_response();
    }
    match propose(&project, &id, &uuid, edit, access.as_deref()).await {
        Ok(data) => Json(data).into_response(),
        Err(e) => (StatusCode::UNPROCESSABLE_ENTITY, e.to_string()).into_response(),
    }
}
