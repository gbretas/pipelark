use crate::{Project, inventory, plan, source, storage};
use anyhow::{Context, Result, bail};
use serde_json::{Value, json};
use std::env;

pub async fn call(project: &Project, name: &str, args: Value) -> Result<Value> {
    let branch = env::var("PIPELARK_GIT_BRANCH").ok();
    match name {
        "inspect" => return inventory::report(&project.root),
        "history" => return storage::recent(&project.root),
        "status" => {
            let revision = match &branch {
                Some(b) => source::accepted(&project.root, b).await.ok(),
                None => None,
            };
            let events = storage::recent(&project.root);
            let latest = events
                .as_ref()
                .ok()
                .and_then(|v| v["events"].as_array())
                .and_then(|rows| rows.iter().max_by_key(|row| row["timestamp_ms"].as_u64()));
            return Ok(json!({
                "history_available":events.is_ok(),
                "history_backend":if env::var_os("PIPELARK_PG_SERVICE").is_some() {"postgresql"}else{"local"},
                "last_event":latest,
                "version": env!("CARGO_PKG_VERSION"),
                "runtime": project.runtime, "block_limit_seconds":project.block_limit,
                "branch": branch, "revision": revision,
                "mcp_write":false,
                "sync_required": branch.is_some() && revision.is_none()
            }));
        }
        "plan" => (),
        _ => bail!("Unknown operation"),
    }
    let id = args["pipeline"].as_str().context("Expected pipeline")?;
    let revision = project.revision().await?;
    let blocks = plan::load(&revision.project.root, id)?;

    let graph: Vec<_> = blocks
            .iter()
            .map(|b| {
                json!({
                    "uuid": b.uuid, "kind":b.kind(), "language":b.language(), "extension":plan::extension(b.language()).ok(), "upstream": b.upstream_blocks, "timeout": b.timeout
                })
            })
            .collect();
    let mut result = json!({"pipeline":id,"revision":revision.sha,"blocks":graph});
    if project.runtime == "native" {
        let config = plan::native_parameters(&project.root, id, &blocks)?;
        result["toolchains"] = json!(config.toolchains);
        result["executor"] = json!(config.executor.as_deref().unwrap_or("local"));
    }
    Ok(result)
}
