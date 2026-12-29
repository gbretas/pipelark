use crate::{BlockEvent, Project, inventory, plan, source, storage};
use anyhow::{Context, Result, bail};
use serde_json::{Value, json};
use std::{env, time::Instant};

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
                "mcp_write": env::var("PIPELARK_MCP_MODE").as_deref()==Ok("tools") && env::var("PIPELARK_MCP_WRITE").as_deref()==Ok("1"),
                "sync_required": branch.is_some() && revision.is_none()
            }));
        }
        "sync" => {
            let branch = branch.context("Set PIPELARK_GIT_BRANCH before syncing")?;
            let sha = source::sync(&project.root, &branch).await?;
            return Ok(json!({"branch":branch,"revision":sha}));
        }
        "plan" | "run" => (),
        _ => bail!("Unknown operation"),
    }
    let id = args["pipeline"].as_str().context("Expected pipeline")?;
    let revision = project.revision().await?;
    let blocks = plan::load(&revision.project.root, id)?;
    if name == "plan" {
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
        return Ok(result);
    }
    let vars = match args.get("variables") {
        Some(v) => v.as_object().context("Expected variables object")?.clone(),
        None => Default::default(),
    };
    let partition = crate::partition();
    let start = Instant::now();
    let count = blocks.len();
    revision
        .project
        .execute(id, blocks, &partition, vars, |b, event| match event {
            BlockEvent::Attempt(n) => eprintln!("Running {b} · attempt {n}"),
            BlockEvent::Completed => eprintln!("Completed {b}"),
        })
        .await?;
    Ok(
        json!({"pipeline":id,"partition":partition,"revision":revision.sha,
        "completed":count,"state":"completed","duration_ms":start.elapsed().as_millis()}),
    )
}
