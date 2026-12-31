use crate::{Project, access::Access, inventory, plan, runs::Runs, studio};
use anyhow::{Context, Result, ensure};
use axum::{
    Extension, Json,
    extract::{Path, State},
    http::StatusCode,
    response::{IntoResponse, Response},
};
use serde_json::{Value, json};
use std::collections::HashSet;

/// Expects a project pinned to a full revision, since every local plan is read.
fn analyze(project: &Project, id: &str, uuid: &str, access: Option<&Access>) -> Result<Value> {
    let root = &project.root;
    let path = studio::block_path(project, id, uuid)?;
    let report = inventory::report(root)?;
    let (mut pipelines, mut unverified) = (Vec::new(), Vec::new());
    let (mut total, mut exporters) = (0, 0);
    for row in report["pipelines"]
        .as_array()
        .context("Missing inventory")?
    {
        let other = row["uuid"].as_str().context("Missing pipeline ID")?;
        // Skip hidden pipelines before reading more, so neither results nor errors reveal them.
        if access.is_some_and(|a| !a.allows(other, "view")) {
            continue;
        }
        if row["verdict"] != "plannable" {
            unverified.push(json!({"pipeline": other, "reason": row["reason"]}));
            continue;
        }
        let blocks = plan::load(root, other)
            .with_context(|| format!("Pipeline {other} changed during the analysis. Try again."))?;
        if blocks.iter().any(plan::Block::external_file) {
            unverified.push(json!({
                "pipeline": other,
                "reason": "A block uses a custom file_source, which may point to this file.",
            }));
        }
        // Same rule as the shared block check in studio::save.
        if !blocks.iter().any(|b| b.uuid == uuid)
            || studio::block_path(project, other, uuid).ok().as_ref() != Some(&path)
        {
            continue;
        }
        // Plans are in execution order, so parents always come before their consumers.
        let mut reached = HashSet::new();
        let mut affected = Vec::new();
        for b in &blocks {
            if b.uuid == uuid
                || b.upstream_blocks
                    .iter()
                    .any(|p| reached.contains(p.as_str()))
            {
                reached.insert(b.uuid.as_str());
                exporters += usize::from(b.kind() == "data_exporter");
                affected.push(json!({"uuid": b.uuid, "kind": b.kind()}));
            }
        }
        total += affected.len();
        pipelines.push(json!({
            "uuid": other, "executable_blocks": blocks.len(), "affected": affected,
        }));
    }
    Ok(json!({
        "pipeline": id, "block": uuid, "revision": project.revision,
        "source": path.strip_prefix(root)?.to_string_lossy(),
        "mode": "static", "executed": false, "restricted": access.is_some(),
        "summary": {
            "pipelines": pipelines.len(), "affected_blocks": total, "exporters": exporters,
        },
        "pipelines": pipelines, "unverified": unverified,
        "limitations": [
            "Only pipeline metadata in the active revision is read. Unsaved code, imports between files and block results are not analyzed.",
            "When restricted is true, pipelines outside your access are omitted without a count. Publishing can still be refused if one of them uses this block.",
            "Use Lineage to review declared tables. Other pipelines that read the same tables are not listed.",
        ],
    }))
}

pub async fn read(
    project: &Project,
    id: &str,
    uuid: &str,
    access: Option<&Access>,
) -> Result<Value> {
    ensure!(access.is_none_or(|a| a.allows(id, "view")), "Access denied");
    // plan_revision checks out a single pipeline, which would hide the others.
    let revision = project.revision().await?;
    analyze(&revision.project, id, uuid, access)
}

pub async fn http(
    State((project, _)): State<(Project, Runs)>,
    Path((id, uuid)): Path<(String, String)>,
    access: Option<Extension<Access>>,
) -> Response {
    if access.as_ref().is_some_and(|a| !a.allows(&id, "view")) {
        return StatusCode::FORBIDDEN.into_response();
    }
    match read(&project, &id, &uuid, access.as_deref()).await {
        Ok(data) => Json(data).into_response(),
        Err(e) => (StatusCode::UNPROCESSABLE_ENTITY, e.to_string()).into_response(),
    }
}
