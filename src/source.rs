use crate::{Project, plan, studio};
use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
use std::{
    env,
    num::NonZeroU32,
    path::{Path, PathBuf},
    process::Stdio,
    sync::{Arc, Mutex},
    time::{Duration, SystemTime, UNIX_EPOCH},
};
use tempfile::TempDir;
use tokio::process::Command;

#[derive(Default, serde::Serialize)]
pub struct SyncStatus {
    pub(crate) revision: Option<String>,
    error: Option<String>,
    checked_at: Option<u64>,
    checking: bool,
}

pub type SyncState = Arc<Mutex<SyncStatus>>;

pub struct Revision {
    pub(crate) session: Option<crate::RemoteSession>,
    pub project: Project,
    pub sha: Option<String>,
    _snapshot: Option<TempDir>,
}

pub(crate) fn git(root: &Path) -> Command {
    let mut cmd = Command::new("git");
    cmd.current_dir(root)
        .args(["-c", "credential.interactive=false"])
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_ASKPASS", "")
        .env("GCM_INTERACTIVE", "false")
        .env("SSH_ASKPASS_REQUIRE", "never")
        .env("SSH_ASKPASS", "")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true);
    #[cfg(unix)]
    // setsid is async-signal-safe. It detaches /dev/tty and groups Git with its helpers.
    unsafe {
        cmd.pre_exec(|| {
            if libc::setsid() == -1 {
                return Err(std::io::Error::last_os_error());
            }
            Ok(())
        });
    }
    cmd
}

pub(crate) async fn output(cmd: &mut Command, operation: &str) -> Result<String> {
    Ok(raw_output(cmd, operation, 60)
        .await?
        .trim_end_matches('\n')
        .to_string())
}

async fn raw_output(cmd: &mut Command, operation: &str, seconds: u32) -> Result<String> {
    let child = cmd
        .spawn()
        .with_context(|| format!("Cannot start Git {operation}"))?;
    #[cfg(unix)]
    let _group = child.id().map(|pid| crate::WorkerGroup(pid as i32));
    let result = tokio::time::timeout(
        Duration::from_secs(seconds.into()),
        child.wait_with_output(),
    )
    .await
    .with_context(|| format!("Git {operation} timed out after {seconds}s"))??;
    ensure!(
        result.status.success(),
        "Git {operation} failed. Check the branch, credentials and local changes."
    );
    Ok(String::from_utf8(result.stdout)?)
}

pub(crate) fn file_git(root: &Path) -> Command {
    let mut cmd = git(root);
    cmd.env_remove("GIT_INDEX_FILE").args([
        "--no-optional-locks",
        "--no-replace-objects",
        "--literal-pathspecs",
    ]);
    cmd
}

pub(crate) async fn tracked_block(root: &Path, sha: &str, path: &str) -> Result<(String, String)> {
    let entry = output(
        file_git(root).args(["ls-tree", "-z", sha, "--", path]),
        "block lookup",
    )
    .await?;
    let (info, name) = entry
        .strip_suffix('\0')
        .and_then(|entry| entry.split_once('\t'))
        .context("Block is not tracked in this revision")?;
    let (mode, oid) = info.split_once(" blob ").context("Expected a Git blob")?;
    ensure!(
        name == path && matches!(mode, "100644" | "100755"),
        "Expected one tracked regular block file"
    );
    Ok((mode.to_owned(), oid.to_owned()))
}

async fn check_tree(root: &Path, sha: &str) -> Result<()> {
    let tracked = output(
        file_git(root).args(["ls-tree", "-r", "-z", sha]),
        "tracked path inventory",
    )
    .await?;
    let mut metadata = false;
    let mut pipelines = false;
    for entry in tracked.split_terminator('\0') {
        let (info, path) = entry.split_once('\t').context("Invalid Git tree entry")?;
        if path == "metadata.yaml"
            || (path.starts_with("pipelines/") && path.ends_with("/metadata.yaml"))
        {
            ensure!(
                info.starts_with("100644 ") || info.starts_with("100755 "),
                "Project and pipeline metadata must be a regular file in Git"
            );
        }
        metadata |= path == "metadata.yaml";
        pipelines |= path.starts_with("pipelines/");
        ensure!(
            !path.split('/').any(|part| matches!(
                part,
                ".env" | ".pipelark" | "secrets" | "id_rsa" | "id_ed25519" | "mage-ai.db"
            )),
            "Remove tracked secret or local state files from the deployment revision before synchronizing"
        );
    }
    ensure!(
        metadata && pipelines,
        "Revision lacks a Mage project at the repository root"
    );
    Ok(())
}

pub(crate) fn valid_commit(sha: &str) -> bool {
    matches!(sha.len(), 40 | 64) && sha.bytes().all(|c| c.is_ascii_hexdigit())
}

pub(crate) async fn checkout(root: &Path, sha: &str) -> Result<(TempDir, PathBuf)> {
    snapshot(root, sha, None).await
}

async fn snapshot(root: &Path, sha: &str, plan_id: Option<&str>) -> Result<(TempDir, PathBuf)> {
    ensure!(valid_commit(sha), "Expected a full Git commit ID");
    check_tree(root, sha).await?;
    let dir = tempfile::tempdir()?;
    let path = dir
        .path()
        .join(root.file_name().context("Missing project directory name")?);
    std::fs::create_dir(&path)?;
    let index = dir.path().join(".index");
    output(
        file_git(root)
            .env("GIT_INDEX_FILE", &index)
            .args(["read-tree", sha]),
        "read-tree",
    )
    .await?;
    let mut checkout = file_git(root);
    checkout
        .env("GIT_INDEX_FILE", &index)
        .arg("checkout-index")
        .arg(format!("--prefix={}/", path.display()));
    if let Some(id) = plan_id {
        crate::plan::validate_id(id)?;
        checkout
            .args(["--", "metadata.yaml"])
            .arg(format!("pipelines/{id}/metadata.yaml"));
    } else {
        checkout.arg("--all");
    }
    output(&mut checkout, "checkout-index").await?;
    ensure!(
        path.join("metadata.yaml").is_file() && path.join("pipelines").is_dir(),
        "Revision lacks a Mage project at the repository root"
    );
    Ok((dir, path.canonicalize()?))
}

async fn branch_head(root: &Path, branch: &str) -> Result<String> {
    // Read the repository prefix, commit and full branch name in one Git process.
    let head = output(
        git(root).args([
            "rev-parse",
            "--show-prefix",
            "HEAD",
            "--symbolic-full-name",
            "HEAD",
        ]),
        "current branch",
    )
    .await?;
    let (sha, name) = head
        .strip_prefix('\n')
        .context("Git sync requires the repository root")?
        .split_once('\n')
        .context("Cannot resolve the current branch")?;
    ensure!(
        name == format!("refs/heads/{branch}"),
        "Check out the configured branch first"
    );
    Ok(sha.to_owned())
}

async fn ensure_clean(root: &Path) -> Result<()> {
    ensure!(
        output(
            git(root).args(["status", "--porcelain", "--untracked-files=normal"]),
            "status"
        )
        .await?
        .is_empty(),
        "Local edits present. Git sync paused."
    );
    Ok(())
}

static REFRESH: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

pub(crate) async fn validate_candidate(project: &Project, sha: &str) -> Result<()> {
    let Some(required) = env::var_os("PIPELARK_GIT_REQUIRED_PIPELINES") else {
        return Ok(());
    };
    let required = required
        .to_str()
        .context("Invalid PIPELARK_GIT_REQUIRED_PIPELINES")?;
    let ids: Vec<_> = required.split(',').map(str::trim).collect();
    ensure!(
        project.runtime == "native"
            && ids
                .iter()
                .all(|id| !id.is_empty()
                    && id.chars().all(|c| c.is_alphanumeric() || "_-".contains(c))),
        "PIPELARK_GIT_REQUIRED_PIPELINES requires native mode and comma-separated pipeline IDs"
    );
    let (_snapshot, root) = checkout(&project.root, sha).await?;
    let candidate = Project {
        root,
        ..project.clone()
    };
    let report = tokio::time::timeout(
        Duration::from_secs(60),
        crate::inventory::check_selected(&candidate, &ids),
    )
    .await
    .context("Git preflight timed out")?
    .map_err(|_| anyhow::anyhow!("Git preflight failed. Check the project and PIPELARK_PYTHON."))?;
    let rows = report["pipelines"]
        .as_array()
        .context("Missing Git preflight report")?;
    // Sync status is visible to users with access to different subsets of the project.
    for id in ids {
        let message = if let Some(row) = rows.iter().find(|row| row["uuid"] == id) {
            if row["verdict"] != "plannable" {
                "invalid native plan"
            } else if let Some(issue) = report["source_issues"][id]
                .as_array()
                .and_then(|v| v.first())
            {
                match issue["reason"].as_str() {
                    Some("Python syntax error") => "Python syntax error",
                    Some("Expected a regular local source file") => {
                        "missing or non-regular block file"
                    }
                    _ => "invalid block source",
                }
            } else {
                continue;
            }
        } else {
            "missing required pipeline"
        };
        anyhow::bail!(
            "Git preflight rejected {} ({message}). Run pipelark pipelines check on the candidate checkout.",
            &sha[..12]
        );
    }
    Ok(())
}

pub async fn sync(project: &Project, branch: &str) -> Result<String> {
    ensure!(!crate::studio::recovery(), "Recovery mode blocks Git sync");
    let root = &project.root;
    let fetch_timeout = env::var("PIPELARK_GIT_FETCH_TIMEOUT_SECONDS")
        .unwrap_or_else(|_| "60".into())
        .parse::<NonZeroU32>()
        .context("PIPELARK_GIT_FETCH_TIMEOUT_SECONDS must be a positive integer")?;
    let before = branch_head(root, branch).await?;
    // Mirror origin even after a rewrite. The ancestor check below protects the checkout.
    let remote = format!("+refs/heads/{branch}:refs/pipelark/{branch}");
    raw_output(
        git(root).args([
            "fetch",
            "--no-tags",
            "--no-write-fetch-head",
            "origin",
            &remote,
        ]),
        "fetch",
        fetch_timeout.get(),
    )
    .await?;
    let sha = output(
        git(root).args(["rev-parse", &format!("refs/pipelark/{branch}")]),
        "remote revision",
    )
    .await?;
    if before != sha {
        ensure_clean(root).await?;
        output(
            git(root).args(["merge-base", "--is-ancestor", &before, &sha]),
            "fast-forward check",
        )
        .await
        .with_context(|| {
            format!(
                "Git sync paused. Origin does not contain local commit {}. Restore it on origin and revert it there if needed, or ask the operator to realign the checkout.",
                &before[..12]
            )
        })?;
        if env::var_os("PIPELARK_GIT_REQUIRED_PIPELINES").is_some() {
            validate_candidate(project, &sha).await?;
        } else {
            checkout(root, &sha).await?;
        }
        ensure!(
            branch_head(root, branch).await? == before,
            "Local revision changed during fetch"
        );
        ensure_clean(root).await?;
        output(
            git(root).args(["merge", "--ff-only", "--no-overwrite-ignore", &sha]),
            "fast-forward",
        )
        .await?;
        eprintln!("Updated {branch} to {sha}");
    } else {
        // A restored ready ref alone is not evidence of validation in this process.
        let verified = {
            let last = project.sync.lock().unwrap();
            last.checked_at.is_some()
                && last.error.is_none()
                && last.revision.as_ref() == Some(&sha)
        };
        if !verified && env::var_os("PIPELARK_GIT_REQUIRED_PIPELINES").is_some() {
            validate_candidate(project, &sha).await?;
        } else {
            check_tree(root, &sha).await?;
        }
    }
    ensure!(
        branch_head(root, branch).await? == sha,
        "Checkout changed before the fetched revision could be accepted"
    );
    output(
        git(root).args(["update-ref", &format!("refs/pipelark-ready/{branch}"), &sha]),
        "record accepted revision",
    )
    .await?;
    Ok(sha)
}

impl Project {
    pub async fn revision(&self) -> Result<Revision> {
        self.read_revision(None).await
    }

    pub async fn plan_revision(&self, id: &str) -> Result<Revision> {
        self.read_revision(Some(id)).await
    }

    /// Call on the original project, not on `revision.project`, whose root is a snapshot.
    pub(crate) async fn verify_revision(&self, revision: &Revision) -> Result<()> {
        let Some(sha) = &revision.sha else {
            return Ok(());
        };
        let branch = env::var("PIPELARK_GIT_BRANCH").context("Git sync is no longer configured")?;
        ensure!(
            accepted(&self.root, &branch).await? == *sha,
            "The accepted revision changed before the run started"
        );
        Ok(())
    }

    async fn read_revision(&self, plan_id: Option<&str>) -> Result<Revision> {
        let Ok(branch) = env::var("PIPELARK_GIT_BRANCH") else {
            return Ok(Revision {
                session: None,
                project: self.clone(),
                sha: None,
                _snapshot: None,
            });
        };
        let sha = accepted(&self.root, &branch).await?;
        let (dir, root) = snapshot(&self.root, &sha, plan_id).await?;
        if let Ok(files) = env::var("PIPELARK_LOCAL_FILES") {
            for name in files.split(',').map(str::trim).filter(|s| !s.is_empty()) {
                ensure!(
                    matches!(name, "io_config.yaml" | ".env"),
                    "Only io_config.yaml and .env may be linked"
                );
                let local = self.root.join(name);
                ensure!(local.is_file(), "Configured local file is missing: {name}");
                #[cfg(unix)]
                std::os::unix::fs::symlink(&local, root.join(name))
                    .with_context(|| format!("Cannot link {name}. It must be absent from Git."))?;
                #[cfg(not(unix))]
                anyhow::bail!("Local file links require macOS or Linux");
            }
        }
        Ok(Revision {
            session: None,
            project: Project {
                root,
                revision: Some(sha.clone()),
                ..self.clone()
            },
            sha: Some(sha),
            _snapshot: Some(dir),
        })
    }
}

pub(crate) async fn accepted(root: &Path, branch: &str) -> Result<String> {
    let head = branch_head(root, branch).await?;
    let sha = output(
        git(root).args([
            "rev-parse",
            "--verify",
            &format!("refs/pipelark-ready/{branch}"),
        ]),
        "sync required before running",
    )
    .await?;
    ensure!(
        head == sha,
        "Local HEAD differs from the last synchronized revision"
    );
    Ok(sha)
}

fn local_block(block: &plan::Block) -> Option<String> {
    if block.uuid.contains(['/', '\\', '\0']) || block.external_file() {
        return None;
    }
    let folder = match block.kind() {
        "custom" => "custom".to_owned(),
        kind => format!("{kind}s"),
    };
    let ext = plan::extension(block.language()).ok()?;
    Some(format!("{folder}/{}.{ext}", block.uuid))
}

pub async fn pipeline_history(project: &Project, id: &str) -> Result<Value> {
    let current = project.plan_revision(id).await?;
    let head = current.sha.context("Pipeline history requires Git sync")?;
    let blocks = plan::load(&current.project.root, id).context("Unable to load pipeline blocks")?;
    let log = output(
        file_git(&project.root)
            .args([
                "log",
                "--first-parent",
                "--max-count=50",
                "--no-patch",
                "--no-show-signature",
                "--format=%H %ct",
                &head,
                "--",
            ])
            .arg(format!("pipelines/{id}/metadata.yaml"))
            .args(blocks.iter().filter_map(local_block)),
        "pipeline history",
    )
    .await?;
    let mut revisions = Vec::new();
    for line in log.lines() {
        let (revision, seconds) = line.split_once(' ').context("Invalid Git history entry")?;
        ensure!(valid_commit(revision), "Invalid Git history revision");
        let timestamp_ms = seconds
            .parse::<i64>()?
            .checked_mul(1000)
            .context("Invalid Git timestamp")?;
        revisions.push(json!({"revision":revision,"timestamp_ms":timestamp_ms}));
    }
    Ok(json!({"pipeline":id,"revision":head,"revisions":revisions}))
}

pub(crate) async fn historical_edit(
    project: &Project,
    id: &str,
    uuid: &str,
    revision: &str,
    expected_revision: Option<&str>,
) -> Result<studio::Edit> {
    ensure!(valid_commit(revision), "Expected a full Git commit ID");
    let current = project.revision().await?;
    let head = current.sha.context("Block history requires Git sync")?;
    ensure!(
        expected_revision.is_none_or(|expected| expected == head),
        "Revision changed. Compare the latest block before restoring."
    );
    let path = studio::block_path(&current.project, id, uuid)?;
    let root = &project.root;
    let ancestor = output(
        file_git(root).args(["merge-base", revision, &head]),
        "block history lookup",
    )
    .await?;
    ensure!(
        ancestor == revision,
        "Select a commit in the accepted revision's history"
    );

    // Validate membership in both plans before reading the historical blob.
    let (_dir, previous) = snapshot(root, revision, Some(id)).await?;
    let old_path = plan::load(&previous, id)
        .context("Unable to load historical pipeline blocks")?
        .iter()
        .find(|block| block.uuid == uuid)
        .and_then(local_block)
        .context("No local block with this ID in that revision")?;
    ensure!(
        path.strip_prefix(&current.project.root)? == Path::new(&old_path),
        "Block type or language changed. Review the change in Git."
    );
    let (_, oid) = tracked_block(root, revision, &old_path).await?;
    let code = raw_output(
        file_git(root).args(["cat-file", "blob", &oid]),
        "historical block read",
        60,
    )
    .await?;
    Ok(studio::Edit {
        original: std::fs::read_to_string(path)?,
        revision: Some(head),
        code,
    })
}

pub async fn block_at(project: &Project, id: &str, uuid: &str, revision: &str) -> Result<Value> {
    let edit = historical_edit(project, id, uuid, revision, None).await?;
    Ok(json!({
        "pipeline": id, "block": uuid, "revision": revision, "code": edit.code,
        "current_revision": edit.revision, "original": edit.original,
    }))
}

async fn usable_revision(root: &Path, branch: &str) -> Option<String> {
    let sha = accepted(root, branch).await.ok()?;
    check_tree(root, &sha).await.ok()?;
    Some(sha)
}

pub async fn watch(project: Project, branch: String, seconds: u64) {
    let previous = usable_revision(&project.root, &branch).await;
    project.sync.lock().unwrap().revision = previous;
    loop {
        let _ = refresh(&project, &branch).await;
        tokio::time::sleep(Duration::from_secs(seconds)).await;
    }
}

pub async fn refresh(project: &Project, branch: &str) -> Result<String> {
    let (project, branch) = (project.clone(), branch.to_owned());
    // A dropped Studio request must not kill Git halfway through a checkout update.
    tokio::spawn(async move {
        let _guard = REFRESH.lock().await;
        project.sync.lock().unwrap().checking = true;
        let result = sync(&project, &branch).await;
        let (revision, error) = match &result {
            Ok(sha) => (Some(sha.clone()), None),
            Err(e) => {
                eprintln!("Git sync: {e:#}");
                (
                    usable_revision(&project.root, &branch).await,
                    Some(e.to_string()),
                )
            }
        };
        *project.sync.lock().unwrap() = SyncStatus {
            revision,
            error,
            checking: false,
            checked_at: SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .ok()
                .map(|d| d.as_secs()),
        };
        result
    })
    .await?
}

pub fn start_watch(project: &Project) -> Result<()> {
    if let Ok(branch) = env::var("PIPELARK_GIT_BRANCH") {
        let seconds = env::var("PIPELARK_SYNC_SECONDS")
            .unwrap_or_else(|_| "60".into())
            .parse()?;
        ensure!(seconds >= 10, "Use a sync interval of at least 10 seconds");
        tokio::spawn(watch(project.clone(), branch, seconds));
    }
    Ok(())
}
