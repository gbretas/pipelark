use anyhow::{Context, Result, anyhow, ensure};
use serde::Deserialize;
use std::{collections::BTreeMap, env, path::Path, sync::Mutex};
use tokio::process::Command;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Target {
    host: String,
    project: String,
}

fn identifier(value: &str) -> bool {
    !value.is_empty()
        && !value.starts_with('-')
        && value
            .chars()
            .all(|c| c.is_alphanumeric() || "_-".contains(c))
}

pub fn valid_project(path: &str) -> bool {
    path.starts_with('/')
        && !path.split('/').any(|part| part == "..")
        && path
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"/._-".contains(&b))
}

fn pools() -> Result<BTreeMap<String, Vec<Target>>> {
    if env::var_os("PIPELARK_EXECUTORS").is_none() {
        return Ok(BTreeMap::new());
    }
    let config = env::var("PIPELARK_EXECUTORS").context("Invalid PIPELARK_EXECUTORS")?;
    serde_json::from_str(&config)
        .map_err(|_| anyhow!("Invalid PIPELARK_EXECUTORS. Expected a JSON map of target lists"))
}

pub fn has_pool(alias: &str) -> Result<bool> {
    Ok(pools()?.contains_key(alias))
}

fn pick<'a>(alias: &str, id: &str, pool: &'a [Target]) -> Result<&'a Target> {
    // Rotate per pipeline. Other starts must not steer a retry back to the same dead worker.
    static NEXT: Mutex<BTreeMap<(String, String), usize>> = Mutex::new(BTreeMap::new());

    ensure!(!pool.is_empty(), "Empty executor pool");
    for target in pool {
        ensure!(
            target.host.is_ascii() && identifier(&target.host),
            "Expected an SSH host alias in PIPELARK_EXECUTORS"
        );
        ensure!(
            valid_project(&target.project),
            "Expected a safe absolute project path in PIPELARK_EXECUTORS"
        );
    }

    let mut next = NEXT
        .lock()
        .map_err(|_| anyhow!("Executor pool lock poisoned"))?;
    let start = next.keys().filter(|(pool, _)| pool == alias).count();
    let index = next
        .entry((alias.to_owned(), id.to_owned()))
        .or_insert(start);
    let target = &pool[*index % pool.len()];
    *index = (*index + 1) % pool.len();
    Ok(target)
}

pub fn command(
    alias: &str,
    id: &str,
    partition: &str,
    revision: Option<&str>,
    workspace: &Path,
) -> Result<Command> {
    // OpenSSH joins the remote arguments into a command for the login shell.
    ensure!(
        alias.is_ascii() && identifier(alias),
        "Invalid executor pool"
    );
    ensure!(identifier(id), "Invalid remote pipeline UUID");
    ensure!(identifier(partition), "Invalid remote partition");
    let mut ssh = Command::new("ssh");
    ssh.kill_on_drop(true).args([
        "-T",
        "-S",
        "none",
        "-oBatchMode=yes",
        "-oConnectTimeout=10",
        "-oConnectionAttempts=1",
        "-oServerAliveInterval=3",
        "-oServerAliveCountMax=3",
        "-oPreferredAuthentications=publickey",
        "-oStrictHostKeyChecking=yes",
        "-oVerifyHostKeyDNS=no",
        "-oClearAllForwardings=yes",
        "-oForwardAgent=no",
        "-oForwardX11=no",
        "-oTunnel=no",
    ]);
    let pools = pools()?;
    let project = if let Some(pool) = pools.get(alias) {
        let target = pick(alias, id, pool)?;
        ssh.args(["--", &target.host]);
        target.project.clone()
    } else {
        crate::keys::configure(&mut ssh, workspace, alias)?
    };
    ssh.args(["pipelark", "worker", &project, id, partition]);
    if let Some(sha) = revision {
        ensure!(
            crate::source::valid_commit(sha),
            "Expected a full Git commit ID"
        );
        ssh.arg(sha);
    }
    Ok(ssh)
}
