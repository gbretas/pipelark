use crate::{Project, history};
use anyhow::{Result, ensure};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    fs,
    path::Path,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

const MAX_ATTEMPTS: usize = 5;
const DELAYS: [u64; MAX_ATTEMPTS] = [15, 60, 300, 900, 0];

#[derive(Serialize, Deserialize, Clone)]
pub struct Alert {
    pub id: String,
    pub event: Value,
    pub target: String,
    pub channels: u8,
    pub attempts: usize,
    pub due: u64,
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

fn lock(path: &Path) -> Result<fs::File> {
    let mut opts = fs::File::options();
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600).custom_flags(libc::O_NOFOLLOW);
    }
    Ok(opts.read(true).write(true).create(true).open(path)?)
}

fn load(path: &Path) -> Result<Vec<Alert>> {
    if !history::private_file_exists(path)? {
        return Ok(vec![]);
    }
    Ok(serde_json::from_slice(&fs::read(path)?)?)
}

fn update<T>(path: &Path, edit: impl FnOnce(&mut Vec<Alert>) -> Result<T>) -> Result<T> {
    let guard = lock(&path.with_extension("queue-lock"))?;
    guard.lock()?;
    let mut items = load(path)?;
    let result = edit(&mut items)?;
    let dir = path.parent().unwrap();
    let tmp = tempfile::NamedTempFile::new_in(dir)?;
    serde_json::to_writer(tmp.as_file(), &items)?;
    tmp.as_file().sync_all()?;
    tmp.persist(path)?;
    #[cfg(unix)]
    fs::File::open(dir)?.sync_all()?;
    Ok(result)
}

pub fn status(p: &Project, target: &str) -> Result<Value> {
    let items = load(&history::history_path(&p.workspace)?.with_extension("alerts.json"))?;
    let failed: Vec<_> = items.iter().filter(|a| a.attempts >= MAX_ATTEMPTS).map(|a| json!({
        "id":a.id, "pipeline":a.event["pipeline"], "partition":a.event["partition"],
        "state":a.event["state"], "block":a.event["block"], "same_destination":a.target==target,
        "smtp":a.channels & 1 != 0, "sms":a.channels & 2 != 0
    })).collect();
    Ok(json!({"pending":items.len()-failed.len(),"failed":failed.len(),"exhausted":failed}))
}

pub fn retry(p: &Project, id: &str, target: &str) -> Result<Value> {
    let path = history::history_path(&p.workspace)?.with_extension("alerts.json");
    let owner = lock(&path.with_extension("sender-lock"))?;
    ensure!(
        owner.try_lock().is_ok(),
        "Delivery in progress. Refresh alerts and try again."
    );
    update(&path, |items| {
        let item = items
            .iter_mut()
            .find(|a| a.id == id && a.attempts >= MAX_ATTEMPTS)
            .ok_or_else(|| anyhow::anyhow!("Alert is no longer exhausted. Refresh alerts."))?;
        ensure!(
            item.target == target,
            "Delivery destination changed. Check the original configuration."
        );
        item.id = crate::partition();
        item.attempts = 0;
        item.due = now();
        Ok(json!({"queued":true,"id":item.id}))
    })
}

pub fn enqueue(p: &Project, event: Value, target: String, channels: u8) -> Result<()> {
    let path = history::history_path(&p.workspace)?.with_extension("alerts.json");
    update(&path, |items| {
        ensure!(items.len() < 1000, "Alert queue full");
        items.push(Alert {
            id: crate::partition(),
            event,
            target,
            channels,
            attempts: 0,
            due: now(),
        });
        Ok(())
    })
}

/// Sends the given channels and saves their result without touching the others.
async fn send(p: &Project, path: &Path, item: &Alert, channels: u8) -> Result<()> {
    let mut part = item.clone();
    part.channels = channels;
    let remaining = crate::alerts::deliver(p, &part).await;
    update(path, |items| {
        if let Some(a) = items.iter_mut().find(|a| a.id == item.id) {
            a.channels &= !channels | remaining;
            if remaining != 0 {
                let name = ["email", "SMS", "email and SMS"][usize::from(remaining.min(3)) - 1];
                eprintln!(
                    "Alert delivery failed, attempt {} of {MAX_ATTEMPTS}: {name}",
                    a.attempts
                );
            }
        }
        items.retain(|a| a.id != item.id || a.channels != 0);
        Ok(())
    })
}

async fn drain(p: &Project, path: &Path) -> Result<()> {
    if !path.try_exists()? {
        return Ok(());
    }
    let owner = lock(&path.with_extension("sender-lock"))?;
    match owner.try_lock() {
        Err(std::fs::TryLockError::WouldBlock) => return Ok(()),
        Err(std::fs::TryLockError::Error(e)) => return Err(e.into()),
        Ok(()) => {}
    }
    // Reserve an attempt before calling the provider. A crash cannot reset the retry budget.
    for item in load(path)?
        .into_iter()
        .filter(|a| a.attempts < MAX_ATTEMPTS && a.due <= now())
        .take(16)
    {
        update(path, |items| {
            let a = items
                .iter_mut()
                .find(|a| a.id == item.id)
                .ok_or_else(|| anyhow::anyhow!("Alert changed"))?;
            a.due = now() + DELAYS[a.attempts];
            a.attempts += 1;
            Ok(())
        })?;
        // One slow channel hides the other's success at the shared deadline. Retry them apart.
        if item.attempts > 0 && item.channels == 3 {
            let (smtp, sms) = tokio::join!(send(p, path, &item, 1), send(p, path, &item, 2));
            smtp.and(sms)?;
        } else {
            send(p, path, &item, item.channels).await?;
        }
    }
    Ok(())
}

pub fn start(p: &Project) -> Result<()> {
    if std::env::var_os("PIPELARK_ALERTS_FILE").is_none() {
        return Ok(());
    }
    let path = history::history_path(&p.workspace)?.with_extension("alerts.json");
    let mut dir = fs::DirBuilder::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        dir.mode(0o700);
    }
    dir.recursive(true).create(path.parent().unwrap())?;
    load(&path)?;
    let p = p.clone();
    tokio::spawn(async move {
        loop {
            if drain(&p, &path).await.is_err() {
                eprintln!("Alert queue unavailable. Check private state storage.");
            }
            tokio::time::sleep(Duration::from_secs(1)).await;
        }
    });
    Ok(())
}
