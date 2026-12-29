use crate::{Project, inventory, plan, source, storage};
use anyhow::{Context, Result, bail};
use serde_json::{Value, json};
use std::env;

pub async fn call(project: &Project, name: &str, args: Value) -> Result<Value> {
    match name {
        "inspect" => return inventory::report(&project.root),
        "history" => return storage::recent(&project.root).await,
        "status" => {
            return Ok(status(project, storage::recent(&project.root).await.ok().as_ref()).await);
        }
        "plan" => (),
        _ => bail!("Unknown operation"),
    }
    let id = args["pipeline"].as_str().context("Expected pipeline")?;
    let revision = project.revision().await?;
    graph(&revision.project, id).map_err(|e| anyhow::anyhow!(inventory::reason(&e)))
}

pub fn graph(project: &Project, id: &str) -> Result<Value> {
    let blocks = plan::load(&project.root, id)?;

    let mut consumers = std::collections::HashMap::new();
    for parent in blocks.iter().flat_map(|b| &b.upstream_blocks) {
        *consumers.entry(parent).or_insert(0usize) += 1;
    }
    let graph: Vec<_> = blocks
            .iter()
            .map(|b| {
                let mut entry = json!({
                    "uuid": b.uuid, "kind":b.kind(), "language":b.language(), "extension":plan::extension(b.language()).ok(), "upstream": b.upstream_blocks, "timeout": b.timeout
                });
                if project.runtime == "native" && b.language() == "python"
                    && let Some(count) = consumers.get(&b.uuid) {
                    entry["output"] = json!({"policy":b.output_policy(),"consumers":count});
                }
                entry
            })
            .collect();
    let mut result = json!({"pipeline":id,"revision":project.revision,"blocks":graph});
    if project.runtime == "native" {
        let config = plan::native_parameters(&project.root, id, &blocks)?;
        result["toolchains"] = json!(config.toolchains);
        result["executor"] = json!(config.executor.as_deref().unwrap_or("local"));
    }
    Ok(result)
}

pub async fn status(project: &Project, events: Option<&Value>) -> Value {
    let branch = env::var("PIPELARK_GIT_BRANCH").ok();
    let revision = match &branch {
        Some(b) => source::accepted(&project.root, b).await.ok(),
        None => None,
    };

    let latest = events
        .and_then(|v| v["events"].as_array())
        .and_then(|rows| rows.iter().max_by_key(|row| row["timestamp_ms"].as_u64()));
    json!({
        "history_available":events.is_some(),
        "history_backend":if env::var_os("PIPELARK_PG_SERVICE").is_some() {"postgresql"}else{"local"},
        "last_event":latest,
        "version": env!("CARGO_PKG_VERSION"),
        "role":env::var("PIPELARK_ROLE").unwrap_or_else(|_| "combined".into()),
        "runtime": project.runtime, "block_limit_seconds":project.block_limit,
        "branch": branch, "revision": revision,
        "mcp_write":crate::code_mode::writable(), "git_write":crate::studio::git_write(),
        "sync_required": branch.is_some() && revision.is_none()
    })
}
