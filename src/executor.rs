use anyhow::{Context, Result, anyhow, ensure};
use serde::Deserialize;
use std::{collections::BTreeMap, env, sync::Mutex};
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

pub fn command(alias: &str, id: &str, partition: &str) -> Result<Command> {
    static NEXT: Mutex<BTreeMap<String, usize>> = Mutex::new(BTreeMap::new());

    // OpenSSH joins the remote arguments into a command for the login shell.
    ensure!(
        alias.is_ascii() && identifier(alias),
        "Invalid executor pool"
    );
    ensure!(identifier(id), "Invalid remote pipeline UUID");
    ensure!(identifier(partition), "Invalid remote partition");
    let config =
        env::var("PIPELARK_EXECUTORS").context("Set PIPELARK_EXECUTORS for remote runs")?;
    let pools: BTreeMap<String, Vec<Target>> = serde_json::from_str(&config)
        .map_err(|_| anyhow!("Invalid PIPELARK_EXECUTORS. Expected a JSON map of target lists"))?;
    let pool = pools.get(alias).context("Unknown executor pool")?;
    ensure!(!pool.is_empty(), "Empty executor pool");
    for target in pool {
        ensure!(
            target.host.is_ascii() && identifier(&target.host),
            "Expected an SSH host alias in PIPELARK_EXECUTORS"
        );
        ensure!(
            target.project.starts_with('/')
                && !target.project.split('/').any(|part| part == "..")
                && target
                    .project
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"/._-".contains(&b)),
            "Expected a safe absolute project path in PIPELARK_EXECUTORS"
        );
    }

    let target = {
        let mut next = NEXT
            .lock()
            .map_err(|_| anyhow!("Executor pool lock poisoned"))?;
        let index = next.entry(alias.to_owned()).or_default();
        let target = &pool[*index % pool.len()];
        *index = (*index + 1) % pool.len();
        target
    };
    let mut ssh = Command::new("ssh");
    ssh.kill_on_drop(true).args([
        "-T",
        "-S",
        "none",
        "-oBatchMode=yes",
        "-oPreferredAuthentications=publickey",
        "-oStrictHostKeyChecking=yes",
        "-oVerifyHostKeyDNS=no",
        "-oClearAllForwardings=yes",
        "-oForwardAgent=no",
        "-oForwardX11=no",
        "-oTunnel=no",
        "--",
        &target.host,
        "pipelark",
        "worker",
        &target.project,
        id,
        partition,
    ]);
    Ok(ssh)
}
