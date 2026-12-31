use crate::source::{self, file_git as git, output};
use anyhow::{Context, Result, ensure};
use std::{
    io::{Seek, Write},
    path::Path,
};
use tokio::process::Command;

async fn check_base(root: &Path, branch: &str, base: &str) -> Result<()> {
    let checked = output(
        git(root).args(["check-ref-format", "--branch", branch]),
        "branch validation",
    )
    .await?;
    ensure!(checked == branch, "Expected a literal Git branch name");
    ensure!(
        source::accepted(root, branch).await? == base,
        "The accepted revision changed, so nothing was published. Keep your draft, sync, then compare it with the latest version."
    );
    let status = output(
        git(root).args([
            "status",
            "--porcelain",
            "--untracked-files=normal",
            "--ignore-submodules=none",
        ]),
        "status",
    )
    .await?;
    ensure!(
        status.is_empty(),
        "The Git checkout has local edits, so nothing was published. Ask its operator to review git status there."
    );
    Ok(())
}

fn input(contents: &str) -> Result<std::fs::File> {
    // Use raw bytes, including trailing newlines, without putting code in argv.
    let mut file = tempfile::tempfile()?;
    file.write_all(contents.as_bytes())?;
    file.rewind()?;
    Ok(file)
}

async fn check_python(project: &crate::Project, code: &str) -> Result<()> {
    let script = r#"import sys
try:
    compile(sys.stdin.buffer.read().decode('utf-8'), '<block>', 'exec')
except SyntaxError as error:
    print(error.lineno or 0)
    sys.exit(1)
"#;
    let mut cmd = Command::new(&project.python);
    cmd.args(["-I", "-S", "-B", "-W", "ignore", "-c", script])
        .stdin(input(code)?)
        .kill_on_drop(true);
    let result = tokio::time::timeout(std::time::Duration::from_secs(10), cmd.output())
        .await
        .context("Python source check timed out")?
        .context("Cannot start Python source check. Verify PIPELARK_PYTHON.")?;
    if !result.status.success() {
        let line = String::from_utf8_lossy(&result.stdout)
            .trim()
            .parse::<usize>()
            .context("Python source check failed. Verify PIPELARK_PYTHON.")?;
        ensure!(line > 0, "Python syntax error. Nothing was published.");
        anyhow::bail!("Python syntax error at line {line}. Nothing was published.");
    }
    Ok(())
}

async fn blob(root: &Path, contents: &str, write: bool) -> Result<String> {
    let mut cmd = git(root);
    cmd.args(["hash-object", "--no-filters", "--stdin"])
        .stdin(input(contents)?);
    if write {
        cmd.arg("-w");
    }
    output(&mut cmd, "block hashing").await
}

pub async fn restore(
    project: &crate::Project,
    id: &str,
    uuid: &str,
    revision: &str,
    expected_revision: &str,
    access: Option<&crate::access::Access>,
) -> Result<serde_json::Value> {
    ensure!(crate::studio::git_write(), "Git publishing is disabled");
    ensure!(
        source::valid_commit(expected_revision),
        "Supply the complete current revision from the block comparison"
    );
    let edit =
        source::historical_edit(project, id, uuid, revision, Some(expected_revision)).await?;
    crate::studio::save(project, id, uuid, edit, access).await
}

/// Checks every pipeline that shares the block. `actions` are required on each of them.
pub(crate) fn authorize(
    project: &crate::Project,
    id: &str,
    uuid: &str,
    path: &Path,
    access: Option<&crate::access::Access>,
    actions: &[&str],
) -> Result<()> {
    let Some(access) = access else {
        return Ok(());
    };
    let permitted = |name: &str| actions.iter().all(|action| access.allows(name, action));
    ensure!(permitted(id), "Access denied");
    let inventory = crate::inventory::report(&project.root)?;
    for row in inventory["pipelines"]
        .as_array()
        .context("Missing inventory")?
    {
        let other = row["uuid"].as_str().context("Missing pipeline ID")?;
        if other == id || permitted(other) {
            continue;
        }
        let blocks = crate::plan::load(&project.root, other)
            .context("Cannot verify shared block permissions")?;
        ensure!(
            !blocks.iter().any(|b| b.uuid == uuid
                && crate::studio::block_path(project, other, uuid).is_ok_and(|p| p == path)),
            "Cannot edit a shared block without access to all its pipelines"
        );
    }
    Ok(())
}

pub async fn push(
    project: &crate::Project,
    branch: &str,
    base: &str,
    relative: &Path,
    original: &str,
    code: &str,
) -> Result<String> {
    update(project, branch, None, base, relative, original, code).await
}

/// Pushes the edit to `new_branch`, which must not exist on origin. `branch` stays untouched.
pub(crate) async fn propose(
    project: &crate::Project,
    branch: &str,
    new_branch: &str,
    base: &str,
    relative: &Path,
    original: &str,
    code: &str,
) -> Result<String> {
    update(
        project,
        branch,
        Some(new_branch),
        base,
        relative,
        original,
        code,
    )
    .await
}

async fn update(
    project: &crate::Project,
    branch: &str,
    new_branch: Option<&str>,
    base: &str,
    relative: &Path,
    original: &str,
    code: &str,
) -> Result<String> {
    let root = &project.root;
    check_base(root, branch, base).await?;

    let path = relative.to_str().context("Invalid block path")?;
    let (mode, oid) = source::tracked_block(root, base, path).await?;
    ensure!(
        blob(root, original, false).await? == oid,
        "The original block differs from its raw Git blob. Check for checkout filters."
    );
    ensure!(original != code, "No block changes to publish");
    if relative.extension().is_some_and(|ext| ext == "py") {
        check_python(project, code).await?;
    }
    publish(
        project,
        branch,
        new_branch,
        base,
        &[(&mode, path, code)],
        "chore: update pipeline block",
    )
    .await
}

pub async fn create(
    project: &crate::Project,
    branch: &str,
    base: &str,
    id: &str,
    loader: &str,
    metadata: &str,
    code: &str,
) -> Result<String> {
    let root = &project.root;
    check_base(root, branch, base).await?;
    let pipeline = format!("pipelines/{id}");
    let entries = output(
        git(root).args(["ls-tree", "-z", base, "--", &pipeline, loader]),
        "new file check",
    )
    .await?;
    ensure!(entries.is_empty(), "Pipeline or loader already exists");
    let folder = output(
        git(root).args(["ls-tree", "-z", base, "--", "data_loaders"]),
        "loader directory check",
    )
    .await?;
    ensure!(
        folder.is_empty() || folder.starts_with("040000 tree "),
        "Expected a regular loader directory"
    );
    if loader.ends_with(".py") {
        check_python(project, code).await?;
    }
    let path = format!("{pipeline}/metadata.yaml");
    publish(
        project,
        branch,
        None,
        base,
        &[("100644", &path, metadata), ("100644", loader, code)],
        "feat: create pipeline",
    )
    .await
}

/// A failed push can still have reached origin. Read the branch before reporting a failure.
/// `base` is the tip before the push, or None for a new branch.
async fn confirm_push(root: &Path, target: &str, base: Option<&str>, commit: &str) -> Result<()> {
    let short = &commit[..12];
    // Stay below the 90 second Studio client limit even after a push timeout.
    let refs = tokio::time::timeout(
        std::time::Duration::from_secs(10),
        output(git(root).args(["ls-remote", "origin", target]), "push check"),
    )
    .await
    .ok()
    .and_then(Result::ok)
    .with_context(|| {
        format!(
            "Git push was not confirmed and origin could not be read. Keep your draft, check Git credentials and network access, then sync and look for commit {short} before publishing again."
        )
    })?;
    let tip = refs
        .lines()
        .filter_map(|line| line.split_once('\t'))
        .find_map(|(sha, name)| (name == target).then_some(sha));
    let Some(base) = base else {
        let tip = tip.context(
            "The new branch did not reach origin. Keep your draft, check write access, branch rules and Git hooks, then try again.",
        )?;
        ensure!(
            tip == commit,
            "{target} already exists on origin, usually from an earlier attempt at the same edit. Keep your draft and review that branch before trying again."
        );
        return Ok(());
    };
    let tip = tip.context(
        "The branch is missing on origin. Keep your draft and ask the repository owner to restore it.",
    )?;
    ensure!(
        tip != base,
        "Origin still has the revision you edited. Keep your draft, check write access, branch protection and Git hooks, then sync and publish again."
    );
    ensure!(
        tip == commit,
        "Origin has a different commit, so this change was not confirmed. Keep your draft, sync, then compare it with the latest version. Look for commit {short} before publishing again."
    );
    Ok(())
}

async fn publish(
    project: &crate::Project,
    branch: &str,
    new_branch: Option<&str>,
    base: &str,
    files: &[(&str, &str, &str)],
    message: &str,
) -> Result<String> {
    let root = &project.root;
    let destinations = output(
        git(root).args(["remote", "get-url", "--push", "--all", "origin"]),
        "origin lookup",
    )
    .await?
    .lines()
    .count();
    ensure!(
        destinations == 1,
        "Configure one push destination for origin"
    );

    let temp = tempfile::tempdir()?;
    let index = temp.path().join("index");
    let staged = || {
        let mut cmd = git(root);
        cmd.env("GIT_INDEX_FILE", &index);
        cmd
    };
    output(
        staged().args(["read-tree", "--no-sparse-checkout", base]),
        "temporary index setup",
    )
    .await?;
    for &(mode, path, code) in files {
        let new_blob = blob(root, code, true).await?;
        output(
            staged().args([
                "update-index",
                "--add",
                "--cacheinfo",
                mode,
                &new_blob,
                path,
            ]),
            "file staging",
        )
        .await?;
    }
    let tree = output(staged().arg("write-tree"), "tree creation").await?;
    let commit = output(
        staged().args([
            "-c",
            "user.useConfigOnly=true",
            "commit-tree",
            "--no-gpg-sign",
            &tree,
            "-p",
            base,
            "-m",
            message,
        ]),
        "commit creation",
    )
    .await
    .context("Cannot create a commit. Check the publisher's Git user.name and user.email.")?;

    source::validate_candidate(project, &commit).await?;
    check_base(root, branch, base).await?;
    // The only parent is base. The explicit lease also rejects remote rewinds.
    // An empty lease requires that the new branch does not exist on origin.
    let target = format!("refs/heads/{}", new_branch.unwrap_or(branch));
    let (lease, accepted) = match new_branch {
        Some(_) => ("", "*\t"),
        None => (base, " \t"),
    };
    let pushed = output(
        staged().args([
            "-c",
            "remote.origin.mirror=false",
            "push",
            "--porcelain",
            "--no-follow-tags",
            "--no-recurse-submodules",
            "--no-signed",
            &format!("--force-with-lease={target}:{lease}"),
            "origin",
            &format!("{commit}:{target}"),
        ]),
        "push",
    )
    .await;
    if !pushed.is_ok_and(|report| report.lines().any(|line| line.starts_with(accepted))) {
        confirm_push(root, &target, new_branch.is_none().then_some(base), &commit).await?;
    }
    Ok(commit)
}
