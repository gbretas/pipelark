use super::{lock_file, open_lock};
use anyhow::{Context, Result, bail, ensure};
use std::{
    env,
    fs::{File, TryLockError},
    io::{Read, Write},
    path::Path,
    sync::atomic::{AtomicBool, Ordering},
};

const SCHEDULER: &str = ".pipelark-scheduler";
const TOPOLOGY: &str = ".pipelark-topology";
pub(super) const TRANSACTION: &str = ".pipelark-transaction";

pub(super) fn enabled(role: &str) -> Result<bool> {
    match env::var("PIPELARK_SCHEDULER_HA").as_deref() {
        Err(env::VarError::NotPresent) | Ok("0") => Ok(false),
        Ok("1") if role == "scheduler" => Ok(true),
        Ok("1") => bail!("PIPELARK_SCHEDULER_HA=1 requires PIPELARK_ROLE=scheduler"),
        _ => bail!("PIPELARK_SCHEDULER_HA must be 0 or 1"),
    }
}

// PID 1 ignores stop signals that have no handler. A standby told to stop could then be
// elected when the leader finishes draining, and start runs just before SIGKILL.
#[cfg(unix)]
fn wait_for_lock(file: &File) -> std::io::Result<()> {
    extern "C" fn stop(_: libc::c_int) {
        unsafe { libc::_exit(0) }
    }
    let handler = stop as *const () as libc::sighandler_t;
    let previous = [libc::SIGTERM, libc::SIGINT]
        .map(|signal| (signal, unsafe { libc::signal(signal, handler) }));
    let result = file.lock();
    // Tokio chains earlier handlers. Leaving this one would skip the leader's drain.
    for (signal, handler) in previous {
        unsafe { libc::signal(signal, handler) };
    }
    result
}

#[cfg(not(unix))]
fn wait_for_lock(file: &File) -> std::io::Result<()> {
    file.lock()
}

pub(super) struct Guard {
    role: File,
    topology: File,
    term: Option<Term>,
    lost: AtomicBool,
}

struct Term {
    owner: [u8; 16],
    transaction: File,
}

impl Guard {
    pub(super) fn acquire(parent: &Path, directory: &File, role: &str, ha: bool) -> Result<Self> {
        let topology = lock_file(&parent.join(TOPOLOGY), role != "combined")
            .context("Stop the previous topology before switching controller roles")?;
        let name = if role == "web" {
            ".pipelark-web"
        } else {
            SCHEDULER
        };
        let mut guard = Self {
            role: open_lock(&parent.join(name), true)?,
            topology,
            term: None,
            lost: AtomicBool::new(false),
        };
        if !ha {
            guard
                .role
                .try_lock()
                .context("Another controller owns this role or locking is unavailable")?;
            return Ok(guard);
        }

        // Wait at startup, before reading the queue or starting any background work.
        match guard.role.try_lock() {
            Ok(()) => {}
            Err(TryLockError::WouldBlock) => {
                eprintln!(
                    "Scheduler standby. Waiting for the leader lock. A stopping leader keeps it until its runs finish or its drain limit passes"
                );
                wait_for_lock(&guard.role).context("Cannot acquire scheduler leadership")?;
            }
            Err(TryLockError::Error(error)) => return Err(error.into()),
        }
        // Serialize a change of owner with queue mutations and worker admission.
        let mut term = Term {
            owner: [0; 16],
            transaction: open_lock(&parent.join(TRANSACTION), true)?,
        };
        term.transaction.lock()?;
        guard.probe(parent, directory, &term)?;
        getrandom::fill(&mut term.owner).map_err(|e| anyhow::anyhow!("{e}"))?;
        guard.role.write_all(&term.owner)?;
        guard.role.set_len(term.owner.len() as u64)?;
        guard.role.sync_all()?;
        // Keep the inode pinned. Each queue operation locks a fresh descriptor.
        term.transaction.unlock()?;
        guard.term = Some(term);
        guard.check(parent, directory)?;
        eprintln!("Scheduler elected leader. Loading current schedules and history");
        Ok(guard)
    }

    // Probe a separate open file description. Relocking the owner itself is not portable.
    fn probe(&self, parent: &Path, directory: &File, term: &Term) -> Result<File> {
        let probe = open_lock(&parent.join(SCHEDULER), false)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            let same = |file: &File, current: std::fs::Metadata| -> Result<bool> {
                let held = file.metadata()?;
                Ok((held.dev(), held.ino()) == (current.dev(), current.ino()))
            };
            let meta = probe.metadata()?;
            ensure!(
                meta.is_file()
                    && meta.nlink() == 1
                    && same(&self.role, meta)?
                    && same(directory, parent.symlink_metadata()?)?
                    && same(&self.topology, parent.join(TOPOLOGY).symlink_metadata()?)?
                    && same(
                        &term.transaction,
                        parent.join(TRANSACTION).symlink_metadata()?
                    )?,
                "Schedule directory or lock file replaced"
            );
        }
        match probe.try_lock_shared() {
            Err(TryLockError::WouldBlock) => Ok(probe),
            Err(TryLockError::Error(error)) => Err(error.into()),
            Ok(()) => bail!("Scheduler lock is no longer exclusive"),
        }
    }

    pub(super) fn elected(&self) -> bool {
        self.term.is_some()
    }

    pub(super) fn lost(&self) -> bool {
        self.lost.load(Ordering::Acquire)
    }

    pub(super) fn check(&self, parent: &Path, directory: &File) -> Result<()> {
        let Some(term) = &self.term else {
            return Ok(());
        };
        ensure!(!self.lost(), "Scheduler leadership lost");
        let result = self.probe(parent, directory, term).and_then(|mut probe| {
            let mut current = [0; 16];
            probe.read_exact(&mut current)?;
            ensure!(
                current == term.owner && probe.metadata()?.len() == current.len() as u64,
                "Scheduler owner changed"
            );
            Ok(())
        });
        if let Err(error) = &result {
            self.lost.store(true, Ordering::Release);
            eprintln!("Scheduler leadership lost. Stopping dispatch: {error}");
        }
        result
    }
}
