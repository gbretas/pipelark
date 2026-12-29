use crate::{Project, executor, runs::Runs};
use anyhow::{Context, Result, ensure};
use axum::{
    Json,
    extract::State,
    http::StatusCode,
    response::{IntoResponse, Response},
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
#[cfg(unix)]
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::{
    env, fs,
    path::{Path, PathBuf},
    process::Command,
};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Generate {
    name: String,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Host {
    name: String,
    key: String,
    host: String,
    user: String,
    port: u16,
    project: String,
    #[serde(default, skip_serializing)]
    host_key: String,
}

pub fn enabled() -> bool {
    cfg!(unix)
        && env::var_os("PIPELARK_SSH_HOME").is_some()
        && env::var_os("PIPELARK_ACCESS_FILE").is_none()
}

fn private(path: &Path, directory: bool) -> Result<()> {
    let meta = path
        .symlink_metadata()
        .context("Missing SSH file or directory")?;
    ensure!(
        if directory {
            meta.is_dir()
        } else {
            meta.is_file()
        },
        "Invalid SSH path"
    );
    #[cfg(unix)]
    ensure!(
        meta.uid() == unsafe { libc::geteuid() }
            && meta.mode() & 0o077 == 0
            && (directory || meta.nlink() == 1),
        "Use private SSH directories (0700) and files (0600) owned by the controller"
    );
    Ok(())
}

fn home(workspace: &Path) -> Result<PathBuf> {
    ensure!(enabled(), "Unknown executor pool");
    let dir = PathBuf::from(env::var_os("PIPELARK_SSH_HOME").context("Set PIPELARK_SSH_HOME")?);
    ensure!(
        dir.is_absolute() && !dir.is_symlink(),
        "Use an absolute SSH directory without symlinks"
    );
    let dir = dir
        .canonicalize()
        .context("Create PIPELARK_SSH_HOME with mode 0700")?;
    ensure!(
        !dir.starts_with(workspace)
            && !dir.components().any(|c| c.as_os_str() == ".ssh")
            && !dir.ancestors().any(|p| p.join(".git").exists()),
        "Keep PIPELARK_SSH_HOME outside the project, Git checkouts and .ssh"
    );
    private(&dir, true)?;
    Ok(dir)
}

fn name(value: &str) -> Result<()> {
    ensure!(
        (1..=64).contains(&value.len())
            && !value.starts_with('-')
            && value
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"_-".contains(&b)),
        "Use 1–64 ASCII letters, digits, underscores or hyphens without a leading hyphen"
    );
    Ok(())
}

impl Host {
    fn validate(&self) -> Result<()> {
        name(&self.name)?;
        name(&self.key)?;
        ensure!(self.name != "local", "The local executor name is reserved");
        let plain = |s: &str| {
            s.starts_with(|c: char| c.is_ascii_alphanumeric() || c == '_')
                && s.bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
        };
        ensure!(
            self.host.parse::<std::net::IpAddr>().is_ok()
                || (self.host.len() <= 253 && plain(&self.host)),
            "Enter a hostname or IP address"
        );
        ensure!(
            self.port > 0 && self.user.len() <= 64 && plain(&self.user),
            "Invalid SSH user or port"
        );
        ensure!(
            executor::valid_project(&self.project),
            "Expected a safe absolute remote project path"
        );
        Ok(())
    }

    fn load(home: &Path, alias: &str) -> Result<Self> {
        name(alias)?;
        let dir = home.join(format!("host-{alias}"));
        private(&dir, true).context("Unknown executor pool or unsafe SSH host directory")?;
        let config = dir.join("target.json");
        private(&config, false)?;
        private(&dir.join("known_hosts"), false)?;
        let host: Self = serde_json::from_slice(&fs::read(config)?).context("Invalid SSH host")?;
        host.validate()?;
        ensure!(host.name == alias, "SSH host name mismatch");
        check_key(&home.join(format!("key-{}", host.key)))?;
        Ok(host)
    }

    fn details(&self, dir: &Path) -> Result<Value> {
        let mut data = json!(self);
        data["fingerprint"] = json!(fingerprint(&dir.join("known_hosts"))?);
        Ok(data)
    }
}

fn check_key(dir: &Path) -> Result<()> {
    private(dir, true).context("Unknown or unsafe SSH key directory")?;
    private(&dir.join("id_ed25519"), false)?;
    private(&dir.join("id_ed25519.pub"), false)
}

fn public_key(input: &str) -> Result<String> {
    let line = input.trim();
    let mut fields = line.split_ascii_whitespace();
    let algorithm = fields.next();
    let encoded = fields.next().unwrap_or_default();
    ensure!(
        !line.chars().any(char::is_control)
            && algorithm == Some("ssh-ed25519")
            && encoded.len() == 68
            && encoded
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"+/".contains(&b)),
        "Paste one verified ssh-ed25519 public key"
    );
    Ok(format!("ssh-ed25519 {encoded}"))
}

fn fingerprint(path: &Path) -> Result<String> {
    let result = Command::new("ssh-keygen")
        .args(["-l", "-E", "sha256", "-f"])
        .arg(path)
        .output()
        .context("Install OpenSSH ssh-keygen")?;
    let text = String::from_utf8_lossy(&result.stdout);
    ensure!(
        result.status.success()
            && text.lines().count() == 1
            && text.trim_end().ends_with("(ED25519)"),
        "Invalid Ed25519 public key"
    );
    let value = text
        .split_whitespace()
        .nth(1)
        .context("Missing SSH fingerprint")?;
    ensure!(value.starts_with("SHA256:"), "Invalid SSH fingerprint");
    Ok(value.into())
}

fn key_details(dir: &Path, name: &str) -> Result<Value> {
    check_key(dir)?;
    let path = dir.join("id_ed25519.pub");
    let public_key = public_key(&fs::read_to_string(&path)?)?;
    Ok(json!({"name":name, "public_key":public_key, "fingerprint":fingerprint(&path)?}))
}

// Publish complete, nonempty entries in one rename. A concurrent winner cannot be replaced.
fn create(home: &Path, entry: String, fill: impl FnOnce(&Path) -> Result<Value>) -> Result<Value> {
    let target = home.join(entry);
    ensure!(
        !target.is_symlink() && !target.try_exists()?,
        "SSH name already exists"
    );
    let tmp = tempfile::tempdir_in(home)?;
    #[cfg(unix)]
    fs::set_permissions(tmp.path(), fs::Permissions::from_mode(0o700))?;
    let result = fill(tmp.path())?;
    fs::rename(tmp.path(), target)
        .context("Cannot create SSH entry. Check for duplicate names.")?;
    Ok(result)
}

async fn operate(
    project: Project,
    action: impl FnOnce(&Path) -> Result<Value> + Send + 'static,
) -> Response {
    if !enabled() {
        return (StatusCode::FORBIDDEN, "SSH management is disabled").into_response();
    }
    match tokio::task::spawn_blocking(move || action(&home(&project.workspace)?)).await {
        Ok(Ok(data)) => Json(data).into_response(),
        Ok(Err(error)) => (StatusCode::UNPROCESSABLE_ENTITY, error.to_string()).into_response(),
        Err(_) => (StatusCode::INTERNAL_SERVER_ERROR, "SSH operation failed").into_response(),
    }
}

pub async fn list(State((project, _)): State<(Project, Runs)>) -> Response {
    if env::var_os("PIPELARK_ACCESS_FILE").is_some() {
        return StatusCode::FORBIDDEN.into_response();
    }
    if !enabled() {
        return Json(json!({"enabled":false, "keys":[], "hosts":[]})).into_response();
    }
    operate(project, |home| {
        let mut entries = fs::read_dir(home)?.collect::<std::io::Result<Vec<_>>>()?;
        entries.sort_by_key(|item| item.file_name());
        let (mut keys, mut hosts) = (Vec::new(), Vec::new());
        for item in entries {
            let file = item.file_name();
            let Some(label) = file.to_str() else { continue };
            if let Some(id) = label.strip_prefix("key-") {
                name(id)?;
                keys.push(key_details(&item.path(), id)?);
            } else if let Some(alias) = label.strip_prefix("host-") {
                hosts.push(Host::load(home, alias)?.details(&item.path())?);
            }
        }
        Ok(json!({"enabled": true, "keys":keys, "hosts":hosts}))
    })
    .await
}

pub async fn generate(
    State((project, _)): State<(Project, Runs)>,
    Json(input): Json<Generate>,
) -> Response {
    operate(project, move |home| {
        name(&input.name)?;
        create(home, format!("key-{}", input.name), |dir| {
            let result = Command::new("ssh-keygen")
                .args(["-q", "-t", "ed25519", "-N", "", "-C", &input.name, "-f"])
                .arg(dir.join("id_ed25519"))
                .output()
                .context("Install OpenSSH ssh-keygen")?;
            ensure!(result.status.success(), "Could not generate SSH identity");
            #[cfg(unix)]
            fs::set_permissions(
                dir.join("id_ed25519.pub"),
                fs::Permissions::from_mode(0o600),
            )?;
            key_details(dir, &input.name)
        })
    })
    .await
}

pub async fn register(
    State((project, _)): State<(Project, Runs)>,
    Json(host): Json<Host>,
) -> Response {
    operate(project, move |home| {
        host.validate()?;
        ensure!(
            !executor::has_pool(&host.name)?,
            "An environment pool already uses this name"
        );
        check_key(&home.join(format!("key-{}", host.key)))?;
        let key = public_key(&host.host_key)?;
        create(home, format!("host-{}", host.name), |dir| {
            for (file, data) in [
                ("target.json", serde_json::to_vec(&host)?),
                ("known_hosts", format!("pipelark {key}\n").into_bytes()),
            ] {
                let path = dir.join(file);
                fs::write(&path, data)?;
                #[cfg(unix)]
                fs::set_permissions(path, fs::Permissions::from_mode(0o600))?;
            }
            host.details(dir)
        })
    })
    .await
}

pub fn configure(
    ssh: &mut tokio::process::Command,
    workspace: &Path,
    alias: &str,
) -> Result<String> {
    let home = home(workspace)?;
    let host = Host::load(&home, alias)?;
    // Relative paths keep operator-supplied directory names out of ssh_config expansion.
    ssh.current_dir(home).args([
        "-F",
        "none",
        "-oIdentityAgent=none",
        "-oIdentitiesOnly=yes",
        "-oCertificateFile=none",
        "-oHostKeyAlgorithms=ssh-ed25519",
        "-oHostKeyAlias=pipelark",
        "-oCheckHostIP=no",
        "-oGlobalKnownHostsFile=none",
        "-oUpdateHostKeys=no",
        &format!("-oUserKnownHostsFile=host-{alias}/known_hosts"),
        &format!("-oIdentityFile=key-{}/id_ed25519", host.key),
        "-p",
        &host.port.to_string(),
        "-l",
        &host.user,
        "--",
        &host.host,
    ]);
    Ok(host.project)
}
