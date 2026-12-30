use crate::{Project, inventory, plan, source, storage};
use anyhow::{Context, Result, bail};
use serde_json::{Value, json};
use std::env;

pub async fn call(project: &Project, name: &str, args: Value) -> Result<Value> {
    match name {
        "inspect" => return inventory::report(&project.root),
        "history" => return storage::cli_history(&project.root).await,
        "status" => {
            return Ok(status(project, storage::recent(&project.root).await.ok().as_ref()).await);
        }
        "plan" => (),
        _ => bail!("Unknown operation"),
    }
    let id = args["pipeline"].as_str().context("Expected pipeline")?;
    let revision = project.plan_revision(id).await?;
    graph(&revision.project, id).map_err(|e| anyhow::anyhow!(inventory::reason(&e)))
}

pub fn graph(project: &Project, id: &str) -> Result<Value> {
    let metadata = plan::project_metadata(&project.root)?;
    let (blocks, settings) =
        plan::inspect(&project.root, id, &metadata, project.runtime == "native")?;

    let mut consumers = std::collections::HashMap::new();
    for child in &blocks {
        for parent in &child.upstream_blocks {
            let (count, python) = consumers.entry(parent).or_insert((0usize, 0usize));
            *count += 1;
            *python += usize::from(child.language() == "python");
        }
    }
    let graph: Vec<_> = blocks.iter().map(|b| {
        let mut entry = json!({
            "uuid": b.uuid, "kind":b.kind(), "language":b.language(),
            "extension":plan::extension(b.language()).ok(),
            "upstream": b.upstream_blocks, "timeout": b.timeout
        });
        if project.runtime == "native" && b.language() == "python"
            && let Some(&(count, python)) = consumers.get(&b.uuid) {
            let (policy, reason) = if count == 1 {
                ("shared", "One consumer uses this output. Sharing avoids a redundant copy.")
            } else if python == 0 {
                ("shared", "No downstream Python block receives this object directly.")
            } else {
                ("copy", "Multiple blocks read this output. Until you verify that Python readers leave it unchanged, copies protect later readers from mutations.")
            };
            entry["output"] = json!({
                "policy":b.output_policy(), "consumers":count,
                "suggestion":{"policy":policy,"reason":reason,
                    "basis":"graph", "read_only":"shared", "flat_dataframe_with_retention_pressure":"parquet"}
            });
        }
        entry
    }).collect();
    let mut result = json!({"pipeline":id,"revision":project.revision,"blocks":graph});
    if let Some(config) = settings {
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
    let mut status = json!({
        "history_available":events.is_some(),
        "history_backend":if env::var_os("PIPELARK_PG_SERVICE").is_some() {"postgresql"}else{"local"},
        "last_event":latest,
        "version": env!("CARGO_PKG_VERSION"),
        "role":env::var("PIPELARK_ROLE").unwrap_or_else(|_| "combined".into()),
        "runtime": project.runtime, "block_limit_seconds":project.block_limit,
        "branch": branch, "revision": revision,
        "mcp_write":crate::code_mode::writable(), "git_write":crate::studio::git_write(),
        "sync_required": branch.is_some() && revision.is_none()
    });
    if env::var_os("PIPELARK_PG_REQUIRED_PARTITION").is_some() {
        status["required_partition_verified"] =
            json!(events.is_some() && storage::verify_restore(&project.root).await.is_ok());
    }
    status
}
