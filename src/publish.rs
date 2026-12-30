use crate::source::{self, output};
use anyhow::{Context, Result, ensure};
use std::{
    io::{Seek, Write},
    path::Path,
};
use tokio::process::Command;

fn git(root: &Path) -> Command {
    let mut cmd = source::git(root);
    cmd.env_remove("GIT_INDEX_FILE").args([
        "--no-optional-locks",
        "--no-replace-objects",
        "--literal-pathspecs",
    ]);
    cmd
}

async fn check_base(root: &Path, branch: &str, base: &str) -> Result<()> {
    let checked = output(
        git(root).args(["check-ref-format", "--branch", branch]),
        "branch validation",
    )
    .await?;
    ensure!(checked == branch, "Expected a literal Git branch name");
    ensure!(
        source::accepted(root, branch).await? == base,
        "The accepted revision changed. Sync and reload the workspace."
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
    ensure!(status.is_empty(), "Local edits present. Cannot publish.");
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

pub async fn push(
    project: &crate::Project,
    branch: &str,
    base: &str,
    relative: &Path,
    original: &str,
    code: &str,
) -> Result<String> {
    let root = &project.root;
    check_base(root, branch, base).await?;

    let path = relative.to_str().context("Invalid block path")?;
    let entry = output(
        git(root).args(["ls-tree", "-z", base, "--", path]),
        "block lookup",
    )
    .await?;
    let (info, name) = entry
        .strip_suffix('\0')
        .and_then(|entry| entry.split_once('\t'))
        .context("Block is not tracked in the accepted revision")?;
    let (mode, oid) = info.split_once(" blob ").context("Expected a Git blob")?;
    ensure!(
        name == path && matches!(mode, "100644" | "100755"),
        "Expected one tracked regular block file"
    );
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
        base,
        &[(mode, path, code)],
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
        base,
        &[("100644", &path, metadata), ("100644", loader, code)],
        "feat: create pipeline",
    )
    .await
}

async fn publish(
    project: &crate::Project,
    branch: &str,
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
    let target = format!("refs/heads/{branch}");
    let pushed = output(
        staged().args([
            "-c",
            "remote.origin.mirror=false",
            "push",
            "--porcelain",
            "--no-follow-tags",
            "--no-recurse-submodules",
            "--no-signed",
            &format!("--force-with-lease={target}:{base}"),
            "origin",
            &format!("{commit}:{target}"),
        ]),
        "push",
    )
    .await
    .map_err(|err| {
        if err.is::<tokio::time::error::Elapsed>() {
            err.context("Git push timed out. Sync to check whether origin accepted the commit.")
        } else {
            err.context(
                "Git push failed. Sync to check for remote changes and verify write access.",
            )
        }
    })?;
    ensure!(
        pushed.lines().any(|line| line.starts_with(" \t")),
        "Git did not report a fast-forward. Sync and reload the workspace."
    );
    Ok(commit)
}
