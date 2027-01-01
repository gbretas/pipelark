mod access;
mod alerts;
mod approval;
mod audit;
mod auth;
mod backfill;
mod branch;
mod calendar;
mod cli;
mod code_mode;
mod connections;
mod control;
mod costs;
mod dry_run;
mod edges;
mod executor;
mod gateway;
mod history;
mod identity_db;
mod impact;
mod inspector;
mod inventory;
mod keys;
mod lineage;
mod login;
mod mcp;
mod oauth;
mod outbox;
mod plan;
mod preview;
mod publish;
mod readiness;
mod reports;
mod runs;
mod schedule;
mod setup;
mod source;
mod storage;
mod studio;
mod studio_client;
mod webhook;

use anyhow::{Context, Result, bail, ensure};
use std::process::Stdio;
use std::{
    env,
    path::PathBuf,
    time::{SystemTime, UNIX_EPOCH},
};
use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader},
    process::Command,
};

#[derive(Clone)]
struct Project {
    root: PathBuf,
    workspace: PathBuf,
    revision: Option<String>,
    python: String,
    runtime: String,
    block_limit: Option<u32>,
    sync: source::SyncState,
}

fn partition() -> String {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    format!("pipelark_{}_{nanos}", std::process::id())
}

enum Outcome {
    Completed,
    Cancelled,
}

enum BlockEvent {
    FailureLine(u32, String),
    Attempt(u64),
    Completed,
}

struct Trace<'a> {
    project: &'a Project,
    pipeline: &'a str,
    partition: &'a str,
    scheduled_minute: Option<i64>,
    schedule_name: Option<&'a str>,
    started: std::time::Instant,
    started_ms: u64,
    finished: bool,
    completed: usize,
    attempts: usize,
    block: Option<String>,
    blocks: Vec<String>,
    worker_usage: Option<history::WorkerUsage>,
    quality_failed: bool,
    failure: Option<(u32, String)>,
    stage_ms: Vec<u64>,
    stage_start: Option<std::time::Instant>,
}

impl Trace<'_> {
    fn emit(&self, state: &str) -> bool {
        let mut durations = self.stage_ms.clone();
        if let Some(start) = self.stage_start {
            durations.push(start.elapsed().as_millis() as u64);
        }
        let duration_ms = self.started.elapsed().as_millis() as u64;
        let schedule_delay_ms = self
            .scheduled_minute
            .and_then(|m| u64::try_from(m).ok())
            .and_then(|m| m.checked_mul(60_000))
            .and_then(|due| self.started_ms.checked_sub(due));
        let failure = self.failure.as_ref().filter(|_| state == "failed");
        let event = serde_json::json!({
            "error_line":failure.map(|f| f.0), "error_kind":failure.map(|f| &f.1),
            "started_ms": self.started_ms, "schedule_delay_ms": schedule_delay_ms,
            "schedule_elapsed_ms": schedule_delay_ms.and_then(|delay| delay.checked_add(duration_ms)),
            "worker_usage": self.worker_usage, "quality_failed": self.quality_failed,
            "blocks": self.blocks, "stage_ms":durations,
            "pipeline": self.pipeline, "partition": self.partition, "state":state,
            "schedule_name":self.schedule_name, "scheduled_minute":self.scheduled_minute, "revision":self.project.revision, "completed": self.completed,
            "block":self.block, "attempts":self.attempts,
            "timestamp_ms":SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_millis(),
            "duration_ms": duration_ms
        });
        if let Err(e) = storage::record(&self.project.workspace, event) {
            eprintln!("Cannot record run history: {e}");
            return false;
        }
        true
    }
}

static FORCED_SHUTDOWN: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

impl Drop for Trace<'_> {
    fn drop(&mut self) {
        if !self.finished && !FORCED_SHUTDOWN.load(std::sync::atomic::Ordering::Acquire) {
            self.emit("cancelled");
        }
    }
}

#[cfg(unix)]
struct WorkerGroup(i32);

#[cfg(unix)]
impl Drop for WorkerGroup {
    fn drop(&mut self) {
        // The worker is the leader of a private process group, including its compilers.
        unsafe {
            libc::killpg(self.0, libc::SIGKILL);
        }
    }
}

struct RemoteSession {
    child: tokio::process::Child,
    partition: String,
    alias: String,
    expected: String,
}

fn spawn_worker(mut command: Command) -> Result<tokio::process::Child> {
    #[cfg(unix)]
    command.process_group(0);
    command
        .kill_on_drop(true)
        .env_remove("PIPELARK_ACCESS_FILE")
        .env_remove("PIPELARK_SMTP_FILE")
        .env_remove("PIPELARK_AUTH_DIR")
        .env_remove("PIPELARK_AUTH_POSTGRES_FILE")
        .env_remove("PIPELARK_AUTH_USERS")
        .env_remove("PIPELARK_SCHEDULE_CLAIM_DIR")
        .env_remove("PIPELARK_NOTIFY")
        .env_remove("PIPELARK_TOKEN_FILE")
        .env_remove("PIPELARK_TWILIO_TOKEN_FILE")
        .env_remove("PIPELARK_SMTP_PASSWORD_FILE")
        .env_remove("PIPELARK_SMTP_CA_FILE")
        .env_remove("PIPELARK_ALERTS_FILE")
        .env_remove("PIPELARK_SSH_HOME")
        .env_remove("PIPELARK_INTERNAL_TOKEN")
        .env_remove("DEFAULT_OWNER_PASSWORD")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .context("Could not start the selected worker")
}

async fn check_worker(child: &mut tokio::process::Child, expected: &str) -> Result<()> {
    let stdout = child.stdout.as_mut().context("Missing worker stdout")?;
    let digest = tokio::time::timeout(std::time::Duration::from_secs(30), async {
        BufReader::new(stdout).lines().next_line().await
    })
    .await
    .context("Remote worker unavailable")?
    .context("Remote worker unavailable")?
    .context("Remote worker unavailable")?;
    ensure!(
        digest.split(':').next() == expected.split(':').next(),
        "Remote project differs"
    );
    ensure!(digest == expected, "Remote quality settings differ");
    Ok(())
}

impl Project {
    fn remote_command(&self, alias: &str, id: &str, partition: &str) -> Result<Command> {
        let pinned = matches!(
            env::var("PIPELARK_ROLE").as_deref(),
            Ok("web" | "scheduler")
        );
        executor::command(
            alias,
            id,
            partition,
            self.revision.as_deref().filter(|_| pinned),
            &self.workspace,
        )
    }
    async fn prepare_remote(&self, id: &str) -> Result<Option<RemoteSession>> {
        if self.runtime != "native" {
            return Ok(None);
        }
        let blocks = plan::load(&self.root, id)?;
        let Some(alias) = plan::native_parameters(&self.root, id, &blocks)?.executor else {
            return Ok(None);
        };
        let partition = partition();
        let expected = worker_fingerprint(plan::fingerprint(&self.root, id, &blocks)?)?;
        let mut child = spawn_worker(self.remote_command(&alias, id, &partition)?)?;
        check_worker(&mut child, &expected).await?;
        Ok(Some(RemoteSession {
            child,
            partition,
            alias,
            expected,
        }))
    }
}

struct RunInput<'a> {
    session: Option<RemoteSession>,
    locks: &'a [std::fs::File],
    started_ms: u64,
    started: std::time::Instant,
    partition: &'a str,
    scheduled_minute: Option<i64>,
    schedule_name: Option<&'a str>,
    overrides: serde_json::Map<String, serde_json::Value>,
}

#[cfg(unix)]
fn supervised_worker(python: &std::ffi::OsStr, locks: &[std::fs::File]) -> Result<Command> {
    use std::os::fd::AsRawFd;
    let mut cmd = Command::new(env::current_exe()?);
    cmd.arg("__supervise")
        .arg(std::process::id().to_string())
        .arg(python)
        .arg("-u");
    let descriptors: Vec<_> = locks.iter().map(AsRawFd::as_raw_fd).collect();
    // Keep the run locked across exec, even if the controller is killed.
    unsafe {
        cmd.pre_exec(move || {
            for fd in &descriptors {
                if libc::fcntl(*fd, libc::F_SETFD, 0) < 0 {
                    return Err(std::io::Error::last_os_error());
                }
            }
            Ok(())
        });
    }
    Ok(cmd)
}

impl Project {
    fn local_worker(&self, locks: &[std::fs::File]) -> Result<Command> {
        #[cfg(unix)]
        if !locks.is_empty() {
            return supervised_worker(self.python.as_ref(), locks);
        }
        Ok(self.python())
    }

    fn python(&self) -> Command {
        let mut cmd = Command::new(&self.python);
        cmd.kill_on_drop(true).arg("-u");
        cmd
    }

    async fn execute(
        &self,
        id: &str,
        blocks: Vec<plan::Block>,
        input: RunInput<'_>,
        cancel: impl Future<Output = ()>,
        mut progress: impl FnMut(&str, BlockEvent, Option<u64>),
    ) -> (Result<Outcome>, bool) {
        let partition = input.partition;
        let scheduled_minute = input.scheduled_minute;
        let mut trace = Trace {
            project: self,
            pipeline: id,
            partition,
            scheduled_minute,
            schedule_name: input.schedule_name,
            started: input.started,
            started_ms: input.started_ms,
            finished: false,
            completed: 0,
            attempts: 0,
            block: None,
            blocks: blocks.iter().map(|b| b.uuid.clone()).collect(),
            worker_usage: None,
            quality_failed: false,
            failure: None,
            stage_ms: Vec::new(),
            stage_start: None,
        };
        if !trace.emit("running") && scheduled_minute.is_some() {
            trace.finished = true;
            return (
                Err(anyhow::anyhow!(
                    "Cannot confirm start in history. Worker not started."
                )),
                false,
            );
        }
        let result = self
            .dispatch(
                id,
                blocks,
                input,
                cancel,
                &mut trace.worker_usage,
                |block, event| {
                    trace.block = Some(block.to_owned());
                    match event {
                        BlockEvent::FailureLine(line, ref kind) => {
                            trace.failure = Some((line, kind.clone()))
                        }
                        BlockEvent::Attempt(_) => {
                            trace.failure = None;
                            trace.attempts += 1;
                            trace
                                .stage_start
                                .get_or_insert_with(std::time::Instant::now);
                        }
                        BlockEvent::Completed => {
                            trace.failure = None;
                            trace.completed += 1;
                            trace.stage_ms.push(
                                trace
                                    .stage_start
                                    .take()
                                    .map_or(0, |t| t.elapsed().as_millis() as u64),
                            );
                        }
                    }
                    progress(block, event, trace.stage_ms.last().copied());
                },
            )
            .await;
        let state = match result {
            Ok(Outcome::Completed) => "completed",
            Ok(Outcome::Cancelled) => "cancelled",
            Err(_) => "failed",
        };
        trace.quality_failed = result
            .as_ref()
            .is_err_and(|e| e.to_string().ends_with(". QUALITY_FAILED"));
        trace.finished = true;
        (result, trace.emit(state))
    }

    async fn dispatch(
        &self,
        id: &str,
        blocks: Vec<plan::Block>,
        input: RunInput<'_>,
        cancel: impl Future<Output = ()>,
        usage: &mut Option<history::WorkerUsage>,
        mut progress: impl FnMut(&str, BlockEvent),
    ) -> Result<Outcome> {
        let RunInput {
            partition,
            overrides,
            locks,
            ..
        } = input;
        eprintln!("Running {id} in {partition}");
        let native = match self.runtime.as_str() {
            "native" => true,
            "mage" => false,
            _ => bail!("PIPELARK_RUNTIME must be native or mage"),
        };
        let inputs: Vec<_> = blocks
            .iter()
            .map(|b| (&b.uuid, &b.upstream_blocks))
            .collect();
        let mut remote = None;
        let payload = if native {
            let mut settings = plan::native_parameters(&self.root, id, &blocks)?;
            settings
                .toolchains
                .insert("__block_failure".into(), "1".into());
            // Older workers ignore unknown keys here. Project toolchains only allow Go and Rust.
            settings
                .toolchains
                .insert("__worker_usage".into(), "1".into());
            if let Some(sha) = &self.revision {
                settings.toolchains.insert("__revision".into(), sha.clone());
            }
            remote = settings.executor;
            serde_json::to_string(&(
                overrides,
                inputs,
                settings.defaults,
                settings.specs,
                settings.toolchains,
            ))?
        } else {
            ensure!(
                blocks.iter().all(|b| b.language() == "python"),
                "Mixed pipelines require the native runtime"
            );
            serde_json::to_string(&(overrides, inputs))?
        };
        let checkpointed = env::var("PIPELARK_CHECKPOINTS").is_ok_and(|raw| {
            serde_json::from_str::<serde_json::Value>(&raw).is_ok_and(|map| !map[id].is_null())
        });
        ensure!(
            !checkpointed || (native && remote.is_none()),
            "Checkpoints require a local native worker"
        );
        let mut worker = if let Some(session) = input.session {
            ensure!(
                remote.as_ref() == Some(&session.alias)
                    && session.expected
                        == worker_fingerprint(plan::fingerprint(&self.root, id, &blocks)?)?,
                "Remote configuration changed after validation"
            );
            session.child
        } else {
            let command = if let Some(alias) = &remote {
                self.remote_command(alias, id, partition)?
            } else {
                let mut cmd = self.local_worker(locks)?;
                cmd.arg("-c")
                    .arg(if native {
                        NATIVE
                    } else {
                        concat!(
                            include_str!("../secret_files.py"),
                            "\n",
                            include_str!("../worker.py")
                        )
                    })
                    .arg(&self.root)
                    .args([id, partition]);
                cmd
            };
            let mut child = spawn_worker(command)?;
            if remote.is_some() {
                check_worker(
                    &mut child,
                    &worker_fingerprint(plan::fingerprint(&self.root, id, &blocks)?)?,
                )
                .await?;
            }
            child
        };
        #[cfg(unix)]
        let _group = worker.id().map(|pid| WorkerGroup(pid as i32));
        let mut input = worker.stdin.take().context("Missing worker stdin")?;
        let mut replies =
            BufReader::new(worker.stdout.take().context("Missing worker stdout")?).lines();
        let protocol = async {
            tokio::time::timeout(std::time::Duration::from_secs(60), async {
                input.write_all(payload.as_bytes()).await?;
                input.write_all(b"\n").await?;
                ensure!(
                    replies.next_line().await?.as_deref() == Some("ready"),
                    "Python worker initialization failed. See terminal for details."
                );
                if remote.is_some() {
                    input.write_all(b"!watch\n").await?;
                    ensure!(
                        replies.next_line().await?.as_deref() == Some("watching"),
                        "Remote executor lacks heartbeat support. Upgrade the worker before running."
                    );
                }
                Ok::<(), anyhow::Error>(())
            })
            .await
            .context("Worker startup timed out after 60s")??;
            let mut heartbeat = tokio::time::interval(std::time::Duration::from_secs(2));
            heartbeat.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
            for block in blocks {
                let command = format!("{}\n", serde_json::to_string(&block.uuid)?);
                let wait_for_block = async {
                    let mut failure = String::new();
                    input.write_all(command.as_bytes()).await?;
                    loop {
                        let event = tokio::select! {
                            line = replies.next_line() => line?,
                            _ = heartbeat.tick(), if remote.is_some() => {
                                input.write_all(b"!ping\n").await?;
                                continue;
                            }
                        }.with_context(|| {
                            if remote.is_some() {
                                format!("Remote block {} ended without confirmation.{failure} Check the executor and destination before retrying.", block.uuid)
                            } else {
                                format!("Block {} failed.{failure} See terminal for details.", block.uuid)
                            }
                        })?;
                        if native && let Some(raw) = event.strip_prefix("failure ") {
                            if let Ok(info) = serde_json::from_str::<serde_json::Value>(raw)
                                && let Some(line @ 1..=4294967295) = info["line"].as_u64()
                                && let Some(kind) = info["kind"].as_str()
                                && matches!(
                                    kind,
                                    "exit"
                                        | "import"
                                        | "syntax"
                                        | "name"
                                        | "attribute"
                                        | "key"
                                        | "index"
                                        | "type"
                                        | "encoding"
                                        | "value"
                                        | "arithmetic"
                                        | "assertion"
                                        | "memory"
                                        | "file_not_found"
                                        | "permission"
                                        | "timeout"
                                        | "connection"
                                        | "io"
                                        | "runtime"
                                        | "other"
                                )
                            {
                                progress(
                                    &block.uuid,
                                    BlockEvent::FailureLine(line as u32, kind.to_owned()),
                                );
                                failure = format!(" Python error ({kind}) at line {line}.");
                            }
                            continue;
                        }
                        if native && let Some(sample) = event.strip_prefix("usage ") {
                            *usage =
                                Some(serde_json::from_str(sample).context("Invalid worker usage")?);
                            continue;
                        }
                        if native && event == "QUALITY_FAILED" {
                            bail!("Block {} failed. QUALITY_FAILED", block.uuid);
                        }
                        if event == "done" {
                            progress(&block.uuid, BlockEvent::Completed);
                            return Ok::<(), anyhow::Error>(());
                        }
                        progress(
                            &block.uuid,
                            BlockEvent::Attempt(event.parse().context("Invalid worker event")?),
                        );
                    }
                };
                if let Some(seconds) = block
                    .timeout
                    .into_iter()
                    .chain(self.block_limit)
                    .filter(|s| *s > 0)
                    .min()
                {
                    tokio::time::timeout(
                        std::time::Duration::from_secs(seconds.into()),
                        wait_for_block,
                    )
                    .await
                    .with_context(|| {
                        format!("Block {} timed out after {seconds}s", block.uuid)
                    })??;
                } else {
                    wait_for_block.await?;
                }
            }
            Ok::<(), anyhow::Error>(())
        };
        tokio::select! {
            biased;
            _ = cancel => {
                if remote.is_some() {
                    tokio::time::timeout(std::time::Duration::from_secs(8), async {
                        input.write_all(b"!stop\n").await?;
                        while let Some(line) = replies.next_line().await? {
                            if line=="stopped" {
                                ensure!(worker.wait().await?.success(),"Executor shutdown failed");
                                return Ok::<(),anyhow::Error>(());
                            }
                        }
                        bail!("Missing executor acknowledgement")
                    }).await.context("Stop unconfirmed. Check the remote worker and destination.")?
                    .context("Stop unconfirmed. Check the remote worker and destination.")?;
                } else {
                    #[cfg(unix)]
                    drop(_group);
                    worker.kill().await?;
                }
                return Ok(Outcome::Cancelled);
            }
            result = protocol => {
                if result.as_ref().is_err_and(|e| e.to_string().ends_with(". QUALITY_FAILED")) {
                    let _ = tokio::time::timeout(std::time::Duration::from_secs(2), worker.wait()).await;
                }
                result?;
            },
        }
        if remote.is_some() {
            // Older workers may already have closed stdin after the final result.
            let _ = input.write_all(b"!finish\n").await;
        }
        drop(input);
        ensure!(
            tokio::time::timeout(std::time::Duration::from_secs(30), worker.wait())
                .await
                .context(
                    "Worker shutdown timed out after 30s. Check external writes before retrying."
                )??
                .success(),
            "Worker shutdown failed"
        );
        Ok(Outcome::Completed)
    }
}

const NATIVE: &str = concat!(
    include_str!("../secret_files.py"),
    "\n",
    include_str!("../sql_blocks.py"),
    "\n",
    include_str!("../quality.py"),
    "\n",
    include_str!("../block_cache.py"),
    "\n",
    include_str!("../native.py")
);

fn worker_fingerprint(project: String) -> Result<String> {
    use sha2::{Digest, Sha256};
    let Some(raw) = env::var_os("PIPELARK_QUALITY") else {
        return Ok(project);
    };
    let rules = raw.to_str().context("Invalid PIPELARK_QUALITY encoding")?;
    Ok(format!(
        "{project}:{:x}",
        Sha256::digest(rules.trim().as_bytes())
    ))
}

async fn remote_worker(
    root: &str,
    id: &str,
    partition: &str,
    revision: Option<&str>,
) -> Result<()> {
    let path = PathBuf::from(root).canonicalize()?;
    // Keep the snapshot alive until the supervised Python process exits.
    let snapshot = match revision {
        Some(sha) => Some(source::checkout(&path, sha).await?),
        None => None,
    };
    let path = snapshot.as_ref().map_or(&path, |(_, root)| root);
    let blocks = plan::load(path, id)?;
    println!(
        "{}",
        worker_fingerprint(plan::fingerprint(path, id, &blocks)?)?
    );
    let python = env::var_os("PIPELARK_PYTHON").unwrap_or_else(|| "python3".into());
    #[cfg(unix)]
    let mut cmd = supervised_worker(&python, &[])?;
    #[cfg(not(unix))]
    let mut cmd = {
        let mut command = Command::new(python);
        command.arg("-u");
        command
    };
    cmd.args(["-c", NATIVE])
        .arg(path)
        .args([id, partition])
        .env_remove("PIPELARK_ACCESS_FILE")
        .env_remove("PIPELARK_SMTP_FILE")
        .env_remove("PIPELARK_AUTH_DIR")
        .env_remove("PIPELARK_AUTH_POSTGRES_FILE")
        .env_remove("PIPELARK_AUTH_USERS")
        .env_remove("PIPELARK_SCHEDULE_CLAIM_DIR")
        .env_remove("PIPELARK_NOTIFY")
        .env_remove("PIPELARK_TOKEN_FILE")
        .env_remove("PIPELARK_TWILIO_TOKEN_FILE")
        .env_remove("PIPELARK_SMTP_PASSWORD_FILE")
        .env_remove("PIPELARK_SMTP_CA_FILE")
        .env_remove("PIPELARK_ALERTS_FILE")
        .env_remove("PIPELARK_SSH_HOME")
        .env_remove("PIPELARK_INTERNAL_TOKEN")
        .env_remove("DEFAULT_OWNER_PASSWORD");
    #[cfg(unix)]
    cmd.process_group(0);
    let mut worker = cmd.stdin(Stdio::piped()).kill_on_drop(true).spawn()?;
    #[cfg(unix)]
    let group = worker.id().map(|pid| WorkerGroup(pid as i32));
    let mut pipe = worker.stdin.take().context("Missing worker input")?;
    // A blocking stdin task in the Tokio pool would hold up shutdown on worker failure.
    let (tx, mut rx) = tokio::sync::mpsc::channel(2);
    std::thread::spawn(move || {
        for line in std::io::stdin().lines() {
            let Ok(line) = line else { break };
            if tx.blocking_send(line).is_err() {
                break;
            }
        }
    });
    let mut watching = false;
    loop {
        tokio::select! {
            _ = tokio::time::sleep(std::time::Duration::from_secs(8)), if watching => {
                bail!("Controller heartbeat expired. Check the destination before retrying.");
            }
            status = worker.wait() => {
                ensure!(status?.success(), "Remote worker failed");
                return Ok(());
            }
            command = rx.recv() => match command.as_deref() {
                Some("!watch") => {
                    watching = true;
                    println!("watching");
                }
                Some("!ping") if watching => (),
                Some("!finish") => {
                    drop(pipe);
                    let status=tokio::time::timeout(std::time::Duration::from_secs(30),worker.wait())
                        .await.context("Remote shutdown timed out")??;
                    ensure!(status.success(),"Remote worker failed");
                    return Ok(());
                }
                Some("!stop") => {
                    #[cfg(unix)]
                    drop(group);
                    worker.kill().await?;
                    println!("stopped");
                    return Ok(());
                }
                Some(line) => {
                    pipe.write_all(line.as_bytes()).await?;
                    pipe.write_all(b"\n").await?;
                }
                None if watching => bail!("Lost controller connection"),
                None => {
                    drop(pipe);
                    let status = tokio::time::timeout(std::time::Duration::from_secs(2), worker.wait()).await
                        .context("Lost controller connection")??;
                    ensure!(status.success(), "Remote worker failed");
                    return Ok(());
                }
            }
        }
    }
}

fn main() -> Result<()> {
    let args: Vec<_> = env::args().skip(1).collect();
    #[cfg(unix)]
    if let [mode, parent, python, rest @ ..] = args.as_slice()
        && mode == "__supervise"
    {
        let parent = parent.parse::<libc::pid_t>()?;
        let group = std::process::id() as libc::pid_t;
        ensure!(
            unsafe { libc::getpgrp() == group && libc::getppid() == parent },
            "Controller disconnected"
        );
        // Run outside Python so a blocked extension cannot delay parent-loss detection.
        std::thread::spawn(move || {
            while unsafe { libc::getppid() } == parent {
                std::thread::sleep(std::time::Duration::from_millis(25));
            }
            unsafe {
                libc::killpg(group, libc::SIGKILL);
            }
        });
        let status = std::process::Command::new(python).args(rest).status()?;
        std::process::exit(status.code().unwrap_or(1));
    }
    if args.as_slice() == ["__expression"] {
        return code_mode::evaluate();
    }
    let runtime = tokio::runtime::Runtime::new()?;
    let result = runtime.block_on(run_cli(args));
    // Remaining tasks cannot rely on async history I/O once teardown starts.
    FORCED_SHUTDOWN.store(true, std::sync::atomic::Ordering::Release);
    runtime.shutdown_timeout(std::time::Duration::from_millis(500));
    result
}

async fn run_cli(args: Vec<String>) -> Result<()> {
    let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
    if let [cmd, root, id, partition, revision @ ..] = args.as_slice()
        && cmd == "worker"
        && revision.len() <= 1
    {
        return remote_worker(root, id, partition, revision.first().map(String::as_str)).await;
    }
    if let [cmd, rest @ ..] = args.as_slice() {
        match cmd.as_str() {
            "preview" => return preview::run(rest).await,
            "setup" => return setup::run(rest),
            "audit" => {
                ensure!(rest.len() <= 1, "Usage: pipelark audit [limit]");
                let limit = rest
                    .first()
                    .map(|n| n.parse::<u32>())
                    .transpose()?
                    .unwrap_or(50);
                ensure!((1..=1000).contains(&limit), "Audit limit must be 1 to 1000");
                println!("{:#}", audit::recent(limit)?);
                return Ok(());
            }
            #[cfg(unix)]
            "retry" => {
                use std::os::unix::process::CommandExt;
                let [_, id, directory, batch] = rest else {
                    bail!("Usage: pipelark retry <project> <pipeline> <directory> <batch>");
                };
                ensure!(
                    !rest[0].starts_with('-') && !id.starts_with('-'),
                    "Use a project path and a pipeline ID, not options"
                );
                let spec = serde_json::json!({(id.as_str()): {"directory": directory, "batch": batch, "resume": "auto"}});
                return Err(std::process::Command::new(env::current_exe()?)
                    .arg("run")
                    .args(&rest[..2])
                    .env("PIPELARK_CHECKPOINTS", spec.to_string())
                    .exec()
                    .into());
            }
            "timeline" | "recovery" | "checkpoint" | "migration-gate" | "autoscale" => {
                let mut child = Command::new(
                    env::var_os("PIPELARK_PYTHON").unwrap_or_else(|| "python3".into()),
                );
                child.args(["-I", "-B", "-c"]);
                if cmd == "recovery" {
                    child.arg(include_str!("../scripts/recovery.py"));
                } else if cmd == "timeline" {
                    child.arg(concat!(
                        "__name__ = 'timeline'\n",
                        include_str!("../native.py"),
                        "\n",
                        include_str!("../scripts/timeline.py"),
                        "\ntimeline(*sys.argv[1:])"
                    ));
                } else if cmd == "checkpoint" {
                    ensure!(
                        rest.len() == 3,
                        "Usage: pipelark checkpoint <directory> <pipeline> <batch>"
                    );
                    child.arg(concat!(
                        "__name__ = 'checkpoint'\n",
                        include_str!("../native.py"),
                        "\ncheckpoint_status(*sys.argv[1:])"
                    ));
                } else if cmd == "migration-gate" {
                    child
                        .arg(include_str!("../scripts/migration_gate.py"))
                        .arg("--pipelark")
                        .arg(env::current_exe()?);
                } else {
                    child.arg(include_str!("../scripts/autoscale.py"));
                    #[cfg(unix)]
                    {
                        use std::os::unix::process::CommandExt;
                        return Err(child.args(rest).as_std_mut().exec().into());
                    }
                }
                std::process::exit(child.args(rest).status().await?.code().unwrap_or(2));
            }
            _ => (),
        }
    }
    if args.as_slice() == ["mcp", "--studio"] {
        return mcp::serve(None).await;
    }
    if args.first().is_some_and(|s| s == "studio") {
        return studio_client::run(&args[1..]).await;
    }
    if let [cmd, rest @ ..] = args.as_slice()
        && matches!(cmd.as_str(), "parity" | "shadow")
    {
        let status =
            Command::new(env::var_os("PIPELARK_PYTHON").unwrap_or_else(|| "python3".into()))
                .args([
                    "-I",
                    "-B",
                    "-c",
                    concat!(
                        include_str!("../scripts/reconcile.py"),
                        "\nSHADOW_MODE = sys.argv.pop(1) == 'shadow'\n",
                        include_str!("../scripts/parity.py")
                    ),
                    cmd.as_str(),
                ])
                .args(rest)
                .status()
                .await
                .context("Cannot start Python for parity")?;
        std::process::exit(status.code().unwrap_or(2));
    }
    if args.first().is_some_and(|s| s == "workspace") {
        if args.len() == 1 || matches!(args[1].as_str(), "--help" | "-h") {
            println!(
                "Usage: pipelark workspace push ALIAS SOURCE\n       pipelark workspace pull ALIAS DEST [SHA256]\n\nConfigure PIPELARK_WORKSPACES outside the project. Pull requires a new destination and a trusted digest."
            );
            return Ok(());
        }
        let status =
            Command::new(env::var_os("PIPELARK_PYTHON").unwrap_or_else(|| "python3".into()))
                .args(["-I", "-c", include_str!("../workspace.py")])
                .args(&args[1..])
                .status()
                .await?;
        ensure!(status.success(), "Workspace operation failed");
        return Ok(());
    }
    let json_plan = args
        .iter()
        .take_while(|arg| arg.as_str() != "--")
        .any(|arg| arg == "--json");
    let Some(args) = cli::parse(args)? else {
        return Ok(());
    };
    let local = args.as_slice() == ["local"];
    if local {
        ensure!(
            !auth::enabled() && env::var_os("PIPELARK_AUTH_USERS").is_none(),
            "Use pipelark serve PROJECT for native sign-in. Local mode clears authentication settings."
        );
        #[cfg(unix)]
        use std::os::unix::process::CommandExt;
        let mut cmd = std::process::Command::new(env::current_exe()?);
        cmd.env_clear().arg("serve").arg(studio::local_workspace()?);
        for key in [
            "HOME",
            "PATH",
            "LANG",
            "PIPELARK_PYTHON",
            "PIPELARK_TOOLCHAINS",
            "PIPELARK_OUTPUT_MEMORY_BYTES",
            "PIPELARK_SQL_POOL_SIZE",
            "PIPELARK_MAX_RUNS",
            "PIPELARK_HISTORY_MAX_EVENTS",
            "PIPELARK_MCP_OPERATE",
            "PIPELARK_MCP_APPROVAL",
            "PIPELARK_QUALITY",
            "PIPELARK_BLOCK_CACHE",
            "PIPELARK_AUDIT_FILE",
            "PIPELARK_MCP_WRITE",
            "PIPELARK_MCP_ADMIN",
            "PIPELARK_TWILIO_TOKEN_FILE",
            "PIPELARK_SMTP_PASSWORD_FILE",
            "PIPELARK_SMTP_CA_FILE",
            "PIPELARK_ALERTS_FILE",
            "PIPELARK_SSH_HOME",
            "PIPELARK_ACCESS_FILE",
            "PIPELARK_ENVIRONMENT",
        ] {
            if let Some(value) = env::var_os(key) {
                cmd.env(key, value);
            }
        }
        #[cfg(unix)]
        return Err(cmd.exec().into());
        #[cfg(not(unix))]
        {
            ensure!(cmd.status()?.success(), "Studio exited with an error");
            return Ok(());
        }
    }
    let usage = "Usage: pipelark local | pipelark init PROJECT [--empty] | pipelark <inspect|status|history|agent-config|mcp> PROJECT | pipelark serve PROJECT | pipelark sync PROJECT BRANCH | pipelark <plan|run> PROJECT PIPELINE";
    if matches!(args.as_slice(),[cmd] if cmd=="--help" || cmd=="-h") {
        println!("{usage}");
        return Ok(());
    }
    if let [cmd, root] = args.as_slice()
        && cmd == "inspect"
    {
        println!("{:#}", inventory::report(std::path::Path::new(root))?);
        return Ok(());
    }
    let root = PathBuf::from(args.get(1).context(usage)?).canonicalize()?;
    ensure!(
        root.join("metadata.yaml").is_file() && root.join("pipelines").is_dir(),
        "Expected a project with metadata.yaml and pipelines/"
    );
    if matches!(args[0].as_str(), "run" | "serve") {
        storage::validate_retention()?;
        if !studio::recovery() {
            storage::verify_restore(&root).await?;
        }
    }
    let project = Project {
        runtime: env::var("PIPELARK_RUNTIME").unwrap_or_else(|_| "native".into()),
        block_limit: env::var("PIPELARK_BLOCK_LIMIT")
            .ok()
            .map(|v| v.parse())
            .transpose()?,
        workspace: root.clone(),
        revision: None,
        root,
        sync: Default::default(),
        python: env::var("PIPELARK_PYTHON").unwrap_or_else(|_| "python3".into()),
    };
    match args.as_slice() {
        [cmd, _, mode @ ..] if cmd == "maintenance" => {
            ensure!(
                mode.is_empty() || !studio::recovery(),
                "Recovery mode blocks maintenance changes"
            );
            let enabled = match mode {
                [] => None,
                [value] if value == "on" => Some(true),
                [value] if value == "off" => Some(false),
                _ => anyhow::bail!("Expected on or off"),
            };
            println!(
                "{:#}",
                schedule::Store::cli_maintenance(&project, enabled).await?
            );
            Ok(())
        }
        [cmd, _] if cmd == "approvals" => approval::list(&project),
        [cmd, _, id] if cmd == "approve" => {
            audit::decision("proposals.approve", id, || approval::approve(&project, id))
        }
        [cmd, _, id] if cmd == "reject" => {
            audit::decision("proposals.reject", id, || approval::reject(&project, id))
        }
        [cmd, _] if cmd == "agent-config" => {
            let config = serde_json::json!({"mcpServers":{"pipelark":{
                "command":env::current_exe()?, "args":["mcp",project.root],
                "env":{"PIPELARK_RUNTIME":"native",
                    "PIPELARK_PYTHON":project.python}
            }}});
            println!("{config:#}");
            Ok(())
        }
        [cmd, _] if cmd == "check" => {
            println!("{:#}", inventory::check(&project).await?);
            Ok(())
        }
        [cmd, _] if cmd == "mcp" => mcp::serve(Some(project)).await,
        [cmd, _] if matches!(cmd.as_str(), "status" | "history") => {
            println!(
                "{:#}",
                control::call(&project, cmd, serde_json::json!({})).await?
            );
            Ok(())
        }
        [cmd, _] if cmd == "serve" => {
            let role = env::var("PIPELARK_ROLE").unwrap_or_else(|_| "combined".into());
            if role != "combined" {
                ensure!(
                    project.runtime == "native",
                    "Split roles require native execution"
                );
                ensure!(
                    env::var_os("PIPELARK_GIT_BRANCH").is_none()
                        || env::var_os("PIPELARK_LOCAL_FILES").is_none(),
                    "Use executor secret references instead of linking local files in split Git mode"
                );
            }
            match project.runtime.as_str() {
                "native" => studio::serve(project).await,
                "mage" => {
                    ensure!(
                        env::var_os("PIPELARK_ACCESS_FILE").is_none() && !auth::enabled(),
                        "Authentication requires native Studio"
                    );
                    source::start_watch(&project)?;
                    gateway::serve(project).await
                }
                _ => bail!("PIPELARK_RUNTIME must be native or mage"),
            }
        }
        [cmd, _, id]
            if matches!(
                cmd.as_str(),
                "dry-run" | "inspector" | "revisions" | "lineage" | "costs"
            ) =>
        {
            println!(
                "{:#}",
                reports::read(
                    &project,
                    id,
                    cmd,
                    None,
                    reports::Options {
                        hourly_rate: if matches!(cmd.as_str(), "costs" | "inspector") {
                            env::var("PIPELARK_HOURLY_RATE")
                                .ok()
                                .map(|v| v.parse())
                                .transpose()?
                        } else {
                            None
                        },
                        ..Default::default()
                    }
                )
                .await?
            );
            Ok(())
        }
        [cmd, _, id, block, sha] if cmd == "snapshot" => {
            println!("{:#}", source::block_at(&project, id, block, sha).await?);
            Ok(())
        }
        [cmd, _, id, block, sha, expected] if cmd == "restore" => {
            println!(
                "{:#}",
                publish::restore(&project, id, block, sha, expected, None).await?
            );
            Ok(())
        }
        [cmd, _, id, block] if matches!(cmd.as_str(), "show" | "edit" | "impact" | "propose") => {
            let result = if cmd == "impact" {
                impact::read(&project, id, block, None).await?
            } else if cmd == "show" {
                studio::read_source(&project, id, block).await?
            } else {
                let edit = serde_json::from_reader(std::io::stdin())
                    .context("Expected {original,code,revision} JSON on stdin")?;
                if cmd == "propose" {
                    branch::propose(&project, id, block, edit, None).await?
                } else {
                    studio::save(&project, id, block, edit, None).await?
                }
            };
            println!("{result:#}");
            Ok(())
        }
        [cmd, _, branch] if cmd == "sync" => {
            println!("{}", source::sync(&project, branch).await?);
            Ok(())
        }
        [cmd, _, id] if cmd == "run" || cmd == "plan" => {
            let locks = if cmd == "run" {
                ensure!(!studio::recovery(), "Recovery mode blocks starts");
                schedule::Store::cli_locks(&project, id)?
            } else {
                Vec::new()
            };
            let revision = if cmd == "plan" {
                project.plan_revision(id).await?
            } else {
                project.revision().await?
            };
            if cmd == "plan" && json_plan {
                println!("{}", control::graph(&revision.project, id)?);
                return Ok(());
            }
            if let Some(sha) = &revision.sha {
                eprintln!("Revision {sha}");
            }
            let project = &revision.project;
            let blocks = plan::load(&project.root, id)?;
            if cmd == "plan" {
                for b in blocks {
                    println!("{} <- {}", b.uuid, b.upstream_blocks.join(", "));
                }
                return Ok(());
            }
            project
                .execute(
                    id,
                    blocks,
                    RunInput {
                        session: None,
                        locks: &locks,
                        started_ms: runs::now(),
                        started: std::time::Instant::now(),
                        partition: &partition(),
                        scheduled_minute: None,
                        schedule_name: None,
                        overrides: Default::default(),
                    },
                    std::future::pending(),
                    |b, event, _| match event {
                        BlockEvent::Attempt(attempt) => {
                            eprintln!("Running {b} · attempt {attempt}")
                        }
                        BlockEvent::FailureLine(..) => {}
                        BlockEvent::Completed => eprintln!("Completed {b}"),
                    },
                )
                .await
                .0
                .map(|_| ())
        }
        _ => bail!(usage),
    }
}
