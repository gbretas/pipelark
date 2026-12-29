use crate::{
    Project,
    access::Access,
    runs::{self, Runs},
};
use anyhow::{Result, ensure};
use axum::{
    Extension, Json,
    extract::{Path, State},
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use std::{
    collections::BTreeMap,
    env, fs,
    path::PathBuf,
    sync::{Arc, Mutex},
    time::Duration,
};
use tempfile::NamedTempFile;

#[derive(Clone, Serialize, Deserialize, Default)]
#[serde(deny_unknown_fields)]
pub struct Schedule {
    enabled: bool,
    times: Vec<String>,
    days: Vec<i32>,
    parameters: Map<String, Value>,
    #[serde(default)]
    revision: u64,
    #[serde(default)]
    last: Option<i64>,
}

#[derive(Clone)]
pub struct Store {
    path: PathBuf,
    entries: Arc<Mutex<BTreeMap<String, Schedule>>>,
}

impl Store {
    pub fn open(project: &Project) -> Result<Option<Self>> {
        let Some(path) = env::var_os("PIPELARK_SCHEDULE_FILE").map(PathBuf::from) else {
            return Ok(None);
        };
        ensure!(
            cfg!(unix) && env::var_os("PIPELARK_GIT_BRANCH").is_none(),
            "Schedules require a local Unix workspace"
        );
        ensure!(
            path.is_absolute()
                && !path.is_symlink()
                && !path
                    .parent()
                    .unwrap()
                    .canonicalize()?
                    .starts_with(&project.root),
            "Keep schedules outside the project"
        );
        let entries: BTreeMap<String, Schedule> = if path.try_exists()? {
            serde_json::from_slice(&fs::read(&path)?)?
        } else {
            BTreeMap::new()
        };
        Ok(Some(Self {
            path,
            entries: Arc::new(Mutex::new(entries)),
        }))
    }
    fn save(&self, entries: &BTreeMap<String, Schedule>) -> Result<()> {
        let mut file = NamedTempFile::new_in(self.path.parent().unwrap())?;
        serde_json::to_writer_pretty(&mut file, entries)?;
        file.as_file().sync_all()?;
        file.persist(&self.path)?;
        Ok(())
    }
    pub fn defaults(&self, id: &str) -> Map<String, Value> {
        self.entries
            .lock()
            .unwrap()
            .get(id)
            .map(|s| s.parameters.clone())
            .unwrap_or_default()
    }
    #[cfg(unix)]
    pub async fn watch(self, project: Project, runs: Runs) {
        loop {
            let stamp = unsafe { libc::time(std::ptr::null_mut()) };
            let local = {
                let mut now = unsafe { std::mem::zeroed::<libc::tm>() };
                if !unsafe { libc::localtime_r(&stamp, &mut now) }.is_null() {
                    Some((now.tm_wday, format!("{:02}:{:02}", now.tm_hour, now.tm_min)))
                } else {
                    None
                }
            };
            if let Some((day, clock)) = local {
                let minute = stamp as i64 / 60;
                let due = {
                    let mut entries = self.entries.lock().unwrap();
                    let mut ids = vec![];
                    for (id, s) in entries.iter_mut() {
                        if s.enabled
                            && s.days.contains(&day)
                            && s.times.contains(&clock)
                            && s.last != Some(minute)
                        {
                            s.last = Some(minute);
                            ids.push(id.clone());
                        }
                    }
                    if !ids.is_empty() && self.save(&entries).is_err() {
                        eprintln!("Cannot persist schedule claims. Skipping dispatch.");
                        ids.clear();
                    }
                    ids
                };
                for id in due {
                    let mut headers = HeaderMap::new();
                    headers.insert("x-pipelark", "run".parse().unwrap());
                    let response = runs::start(
                        State((project.clone(), runs.clone())),
                        Path(id.clone()),
                        headers,
                        None,
                        None,
                    )
                    .await;
                    if !response.status().is_success() {
                        eprintln!("Scheduled run skipped for {id} ({})", response.status());
                    }
                }
            }
            tokio::time::sleep(Duration::from_secs(5)).await;
        }
    }
}

pub async fn settings(
    State((project, runs)): State<(Project, Runs)>,
    Path(id): Path<String>,
    access: Option<Extension<Access>>,
    method: axum::http::Method,
    update: Option<Json<Schedule>>,
) -> Response {
    if (method == axum::http::Method::PUT) != update.is_some() {
        return StatusCode::BAD_REQUEST.into_response();
    }
    let Some(store) = runs.schedule else {
        return StatusCode::NOT_FOUND.into_response();
    };
    if access.is_some_and(|a| !a.allows(&id, "run") || !a.allows(&id, "schedule")) {
        return StatusCode::FORBIDDEN.into_response();
    }
    let mut entries = store.entries.lock().unwrap();
    let current = entries.get(&id).cloned().unwrap_or_default();
    if let Some(Json(mut s)) = update {
        if s.revision != current.revision {
            return (StatusCode::CONFLICT, "Schedule changed. Reopen settings.").into_response();
        }
        s.times.sort();
        s.times.dedup();
        s.days.sort();
        s.days.dedup();
        if (s.enabled
            && (s.times.is_empty()
                || s.days.is_empty()
                || crate::plan::load(&project.root, &id).is_err()))
            || s.days.iter().any(|d| !(0..=6).contains(d))
            || s.times.len() > 24
            || s.times.iter().any(|t| {
                !matches!(
                    t.as_bytes(),
                    [b'0'..=b'1', b'0'..=b'9', b':', b'0'..=b'5', b'0'..=b'9']
                        | [b'2', b'0'..=b'3', b':', b'0'..=b'5', b'0'..=b'9']
                )
            })
            || s.parameters.keys().any(|k| {
                matches!(
                    k.as_str(),
                    "execution_partition" | "retry" | "__pipelark_trigger"
                )
            })
            || !id.chars().all(|c| c.is_alphanumeric() || "_-".contains(c))
        {
            return (
                StatusCode::UNPROCESSABLE_ENTITY,
                "Check the plan, days, times and reserved parameters.",
            )
                .into_response();
        }
        s.last = current.last;
        s.revision += 1;
        let mut next = entries.clone();
        next.insert(id, s);
        if store.save(&next).is_err() {
            return (
                StatusCode::INTERNAL_SERVER_ERROR,
                "Could not save schedule.",
            )
                .into_response();
        }
        *entries = next;
        return StatusCode::NO_CONTENT.into_response();
    }
    Json(json!({"settings":current,"zone":env::var("TZ").unwrap_or_else(|_|"Server local time".to_owned())})).into_response()
}
