use anyhow::{Context, Result, ensure};
use std::{
    env, fs,
    io::Write,
    path::{Path, PathBuf},
};
use tempfile::NamedTempFile;

fn separate(dir: &Path, state: &Path) -> Result<()> {
    // Local history may not have been created before the first scheduled run.
    let mut existing = state;
    while !existing.try_exists()? {
        existing = existing.parent().context("Invalid state directory")?;
    }
    let state = existing.canonicalize()?.join(state.strip_prefix(existing)?);
    ensure!(
        !dir.starts_with(&state) && !state.starts_with(dir),
        "Keep PIPELARK_SCHEDULE_CLAIM_DIR separate from schedules and history"
    );
    Ok(())
}

pub(super) fn reserve(
    revision: &crate::source::Revision,
    id: &str,
    minute: i64,
    partition: &str,
) -> Result<bool> {
    let Some(path) = env::var_os("PIPELARK_SCHEDULE_CLAIM_DIR").map(PathBuf::from) else {
        return Ok(false);
    };
    ensure!(
        path.is_absolute()
            && path
                .symlink_metadata()
                .context("Cannot access PIPELARK_SCHEDULE_CLAIM_DIR")?
                .is_dir(),
        "Use an existing absolute directory for PIPELARK_SCHEDULE_CLAIM_DIR"
    );
    let dir = path.canonicalize()?;
    let project = &revision.project;
    ensure!(
        !dir.starts_with(&project.workspace)
            && !dir.starts_with(&project.root)
            && !dir.ancestors().any(|p| p.join(".git").exists()),
        "Keep PIPELARK_SCHEDULE_CLAIM_DIR outside the project and Git checkouts"
    );
    let schedule =
        PathBuf::from(env::var_os("PIPELARK_SCHEDULE_FILE").context("Missing schedule file")?);
    separate(
        &dir,
        schedule.parent().context("Missing schedule directory")?,
    )?;
    if env::var_os("PIPELARK_PG_SERVICE").is_none() {
        let history = crate::history::history_path(&project.workspace)?;
        separate(&dir, history.parent().context("Missing history directory")?)?;
    }
    let directory = fs::File::open(&dir)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        ensure!(
            directory.metadata()?.permissions().mode() & 0o077 == 0,
            "Set PIPELARK_SCHEDULE_CLAIM_DIR permissions to 0700"
        );
    }

    let mut claim = NamedTempFile::new_in(&dir)?;
    claim.write_all(&serde_json::to_vec(&serde_json::json!({
        "pipeline": id,
        "scheduled_minute": minute,
        "partition": partition,
        "revision": revision.sha,
    }))?)?;
    claim.as_file().sync_all()?;
    // The validated pipeline ID and original minute are stable across retries and revisions.
    claim
        .persist_noclobber(dir.join(format!("{minute}-{id}.claim")))
        .context("Scheduled minute already claimed or claim storage unavailable")?;
    directory.sync_all()?;
    Ok(true)
}
