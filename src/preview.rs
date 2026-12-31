use crate::source::{self, file_git, output};
use anyhow::{Context, Result, ensure};
use std::{env, fs, path::Path, process::Stdio, time::Duration};
use tokio::process::Command;

const HELP: &str = "Usage: pipelark preview <project> <revision>
       pipelark preview <project> --branch <name>

Open Pipe Studio on a private, disposable copy of a local Git revision.
Edits stay in the copy and are deleted when the preview stops.
Only block code and pipeline metadata are kept. Data and config files are left out.
Runs, schedules, Git publishing and configured credentials are unavailable.

--branch accepts only the exact name of a local branch, never a tag,
remote branch or expression.

Examples:
  pipelark preview ./sales-demo HEAD~1
  pipelark preview ./sales-demo --branch feat/daily-sales";

pub async fn run(args: &[String]) -> Result<()> {
    if args
        .iter()
        .any(|arg| matches!(arg.as_str(), "-h" | "--help"))
    {
        println!("{HELP}");
        return Ok(());
    }
    let (project, revision, branch) = match args {
        [project, flag, name] if flag == "--branch" => (project, name, true),
        [project, revision] if revision != "--branch" => (project, revision, false),
        _ => anyhow::bail!("{HELP}"),
    };
    let work = tempfile::tempdir()?;
    // Keep the Git snapshot in here too, so one removal covers every file.
    tempfile::env::override_temp_dir(work.path())
        .map_err(|_| anyhow::anyhow!("Preview directory already set"))?;
    // Poll signals first so an interrupted checkout also removes its files.
    let result = tokio::select! {
        biased;
        result = stopped() => result,
        result = serve(Path::new(project), revision, branch, work.path()) => result,
    };
    discard(work.path()).await.and(result)
}

// Killed processes can still finish one write, which makes a single removal fail.
async fn discard(path: &Path) -> Result<()> {
    for _ in 0..100 {
        if fs::remove_dir_all(path).is_ok() || !path.exists() {
            return Ok(());
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    fs::remove_dir_all(path)
        .with_context(|| format!("Cannot delete the preview copy. Remove {}", path.display()))
}

#[cfg(unix)]
async fn stopped() -> Result<()> {
    use tokio::signal::unix::{SignalKind, signal};
    let mut interrupt = signal(SignalKind::interrupt())?;
    let mut terminate = signal(SignalKind::terminate())?;
    let mut hangup = signal(SignalKind::hangup())?;
    tokio::select! {
        _ = interrupt.recv() => (),
        _ = terminate.recv() => (),
        _ = hangup.recv() => (),
    }
    Ok(())
}

#[cfg(not(unix))]
async fn stopped() -> Result<()> {
    Ok(tokio::signal::ctrl_c().await?)
}

// Share only objects. Source hooks, filters, remotes and partial-clone settings stay behind.
async fn isolate(root: &Path, repo: &Path) -> Result<()> {
    let info = output(
        file_git(root).args([
            "rev-parse",
            "--show-prefix",
            "--show-object-format",
            "--path-format=absolute",
            "--git-path",
            "objects",
        ]),
        "repository lookup",
    )
    .await?;
    let (format, objects) = info
        .strip_prefix('\n')
        .context("Preview requires the repository root")?
        .split_once('\n')
        .context("Cannot locate Git objects")?;
    fs::create_dir_all(repo)?;
    output(
        file_git(repo).args([
            "init",
            "--quiet",
            "--template=",
            &format!("--object-format={format}"),
        ]),
        "preview setup",
    )
    .await?;
    let git = repo.join(".git");
    fs::write(git.join("objects/info/alternates"), format!("{objects}\n"))?;
    for (key, value) in [("core.hooksPath", "/dev/null"), ("core.fsmonitor", "false")] {
        output(
            file_git(repo).args(["config", "--local", key, value]),
            "preview setup",
        )
        .await?;
    }
    // These rules outrank .gitattributes, so global filters such as LFS never start.
    fs::create_dir_all(git.join("info"))?;
    fs::write(
        git.join("info/attributes"),
        "* -text !filter !ident !working-tree-encoding\n",
    )?;
    Ok(())
}

// Studio reads nothing else. Keep the extensions in step with plan::extension.
fn needed(path: &str) -> bool {
    let (dir, file) = path.rsplit_once('/').unwrap_or(("", path));
    // Mage saves block outputs and old versions in hidden directories.
    !dir.split('/').any(|part| part.starts_with('.'))
        && (matches!(file, "metadata.yaml" | "triggers.yaml")
            || matches!(
                file.rsplit_once('.'),
                Some((_, "py" | "rs" | "go" | "ts" | "sh" | "sql"))
            ))
}

async fn leave_out(repo: &Path, sha: &str, copy: &Path) -> Result<usize> {
    let tracked = output(
        file_git(repo).args(["ls-tree", "-r", "-z", "--name-only", sha]),
        "file inventory",
    )
    .await?;
    let mut removed = 0;
    for name in tracked.split_terminator('\0').filter(|name| !needed(name)) {
        let file = copy.join(name);
        // Submodules are empty directories here.
        if file.symlink_metadata().is_ok_and(|m| !m.is_dir()) {
            fs::remove_file(&file).with_context(|| format!("Cannot leave out {name:?}"))?;
            removed += 1;
        }
    }
    Ok(removed)
}

async fn resolve(root: &Path, revision: &str, branch: bool) -> Result<String> {
    if branch {
        // show-ref takes a literal ref name, so tags and expressions such as main~1 never match.
        return output(
            file_git(root)
                .args(["show-ref", "--verify", "--hash", "--"])
                .arg(format!("refs/heads/{revision}")),
            "branch lookup",
        )
        .await
        .with_context(|| {
            format!("Cannot find local branch {revision:?}. Run git branch to list local names")
        });
    }
    ensure!(
        !revision.is_empty() && !revision.starts_with('-'),
        "Expected a Git revision"
    );
    output(
        file_git(root)
            .env("GIT_NO_LAZY_FETCH", "1")
            .args(["rev-parse", "--verify", "--quiet"])
            .arg(format!("{revision}^{{commit}}")),
        "revision lookup",
    )
    .await
    .with_context(|| {
        format!("Cannot find commit {revision:?} locally. Check the name or run git fetch first")
    })
}

async fn serve(project: &Path, revision: &str, branch: bool, work: &Path) -> Result<()> {
    for name in [
        "GIT_DIR",
        "GIT_WORK_TREE",
        "GIT_COMMON_DIR",
        "GIT_OBJECT_DIRECTORY",
        // Git ranks these above the preview's own config, so they could restore hooks.
        "GIT_CONFIG_COUNT",
        "GIT_CONFIG_PARAMETERS",
    ] {
        ensure!(env::var_os(name).is_none(), "Unset {name} before a preview");
    }
    let root = project
        .canonicalize()
        .context("Cannot open the project directory")?;
    let name = root.file_name().context("Missing project directory name")?;
    // Applies to every file below, including the snapshot and the Studio process.
    #[cfg(unix)]
    unsafe {
        libc::umask(0o077);
    }

    // Everything below uses this commit, even if the branch moves.
    let sha = resolve(&root, revision, branch).await?;
    let repo = work.join("repo").join(name);
    isolate(&root, &repo).await?;
    let (_snapshot, path) = source::checkout(&repo, &sha).await?;
    let removed = leave_out(&repo, &sha, &path).await?;
    let home = work.join("home");
    fs::create_dir(&home)?;

    let exe = env::current_exe()?;
    let mut cmd = Command::new(&exe);
    // The supervisor stops Studio if this process dies without cleanup.
    #[cfg(unix)]
    cmd.arg("__supervise")
        .arg(std::process::id().to_string())
        .arg(&exe)
        .process_group(0);
    // An allowlist keeps schedules, executors, connections and secrets out of Studio.
    cmd.arg("serve")
        .arg(&path)
        .env_clear()
        .env("HOME", &home)
        .env("TMPDIR", &home)
        .env("PIPELARK_PREVIEW", "1")
        .env("PIPELARK_RUNTIME", "native")
        .env("PIPELARK_DISABLE_RUNS", "1")
        .env("PIPELARK_BIND", "127.0.0.1:0")
        .stdin(Stdio::null())
        .kill_on_drop(true);
    for key in ["PATH", "LANG", "PIPELARK_PYTHON"] {
        if let Some(value) = env::var_os(key) {
            cmd.env(key, value);
        }
    }
    if branch {
        eprintln!("Previewing local branch {revision} at {sha}");
    } else {
        eprintln!("Previewing {sha}");
    }
    eprintln!("Temporary copy: {}", path.display());
    if removed > 0 {
        eprintln!("Left out {removed} tracked files that are not block code or pipeline metadata.");
    }
    eprintln!("Edits are deleted when you press Ctrl+C. Copy anything you want to keep first.");
    let mut studio = cmd.spawn().context("Cannot start the preview")?;
    #[cfg(unix)]
    let _group = studio.id().map(|pid| crate::WorkerGroup(pid as i32));
    ensure!(
        studio.wait().await?.success(),
        "Preview Studio exited with an error"
    );
    Ok(())
}
