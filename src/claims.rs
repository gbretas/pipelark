use anyhow::{Context, Result, ensure};
use std::{
    env, fs,
    io::{ErrorKind, Write},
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

/// A synced claim that is not published yet. Dropping it leaves no trace of the minute.
pub(super) struct Claim {
    file: NamedTempFile,
    path: PathBuf,
    directory: fs::File,
}

/// Checks the storage and writes the claim without publishing it. On error nothing was
/// claimed, so the minute can stay pending.
pub(super) fn prepare(
    revision: &crate::source::Revision,
    id: &str,
    minute: i64,
    partition: &str,
) -> Result<Option<Claim>> {
    let Some(path) = env::var_os("PIPELARK_SCHEDULE_CLAIM_DIR").map(PathBuf::from) else {
        return Ok(None);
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

    let mut file = NamedTempFile::new_in(&dir).context("Cannot write to claim storage")?;
    file.write_all(&serde_json::to_vec(&serde_json::json!({
        "pipeline": id,
        "scheduled_minute": minute,
        "partition": partition,
        "revision": revision.sha,
    }))?)?;
    file.as_file().sync_all()?;
    Ok(Some(Claim {
        file,
        // The validated pipeline ID and original minute are stable across retries and revisions.
        path: dir.join(format!("{minute}-{id}.claim")),
        directory,
    }))
}

impl Claim {
    /// Publishes the claim. On error the minute may be claimed and must be held for review.
    pub(super) fn commit(self) -> Result<()> {
        if let Err(error) = self.file.persist_noclobber(&self.path) {
            ensure!(
                error.error.kind() != ErrorKind::AlreadyExists,
                "Scheduled minute already claimed by {}",
                owner(&self.path)
            );
            return Err(error.error).context("Claim unconfirmed");
        }
        self.directory
            .sync_all()
            .context("Claim saved but not confirmed on disk")
    }
}

fn owner(path: &Path) -> String {
    fs::read(path)
        .ok()
        .and_then(|bytes| serde_json::from_slice::<serde_json::Value>(&bytes).ok())
        .filter(|claim| claim["partition"].is_string())
        .map_or_else(
            || "an unreadable claim".into(),
            |claim| {
                format!(
                    "partition {} at revision {}",
                    claim["partition"], claim["revision"]
                )
            },
        )
}
