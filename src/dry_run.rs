use crate::{Project, inventory, plan};
use anyhow::{Context, Result, anyhow, ensure};
use serde_json::{Value, json};
use std::collections::{BTreeSet, HashMap};

fn requirements(spec: &serde_yaml_ng::Value) -> Result<BTreeSet<&str>> {
    let mut names = BTreeSet::new();
    if let Some(raw) = spec.get("pipelark_required_parameters") {
        let message = "Expected pipelark_required_parameters to list parameter names";
        for item in raw.as_sequence().context(message)? {
            let name = item.as_str().context(message)?;
            ensure!(plan::validate_id(name).is_ok(), "{message}");
            names.insert(name);
        }
    }
    Ok(names)
}

fn diagnose(project: &Project, id: &str, error: &anyhow::Error) -> &'static str {
    let message = error.to_string();
    if message == "Split roles require a remote executor pool" {
        return "No worker pool for this controller role. Set pipelark_executor in metadata.yaml or PIPELARK_DEFAULT_EXECUTOR.";
    }
    if message.contains("requires a Python producer and pipelark_output") {
        return "Invalid pipelark_output. Use shared, copy or parquet on a Python block.";
    }
    let hint = inventory::reason(error);
    // `pipelark plan` skips native settings. It would pass and hide this failure.
    if hint.starts_with("Invalid or unreadable metadata") && plan::load(&project.root, id).is_ok() {
        return "Invalid native settings. Review variables, toolchains (quoted versions) and pipelark_executor in the project and pipeline metadata.yaml.";
    }
    hint
}

pub fn simulate(project: &Project, id: &str) -> Result<Value> {
    plan::validate_id(id)?;
    let pipelines = project.root.join("pipelines");
    let dir = pipelines.join(id);
    ensure!(
        pipelines.symlink_metadata().is_ok_and(|m| m.is_dir())
            && dir.symlink_metadata().is_ok_and(|m| m.is_dir())
            && [&project.root, &dir].iter().all(|p| p
                .join("metadata.yaml")
                .symlink_metadata()
                .is_ok_and(|m| m.is_file())),
        "Dry run requires local project and pipeline metadata without symbolic links"
    );
    let (blocks, settings) = plan::project_metadata(&project.root)
        .and_then(|meta| plan::inspect(&project.root, id, &meta, project.runtime == "native"))
        .map_err(|e| anyhow!(diagnose(project, id, &e)))?;
    let settings = settings.context("Dry run requires the native runtime")?;

    let mut downstream = HashMap::<&str, Vec<&str>>::new();
    let mut levels = HashMap::new();
    for block in &blocks {
        let mut level = 1usize;
        for parent in &block.upstream_blocks {
            downstream.entry(parent).or_default().push(&block.uuid);
            level = level.max(levels[parent.as_str()] + 1);
        }
        levels.insert(block.uuid.as_str(), level);
    }

    let mut required = BTreeSet::<&str>::new();
    let mut steps = Vec::with_capacity(blocks.len());
    for (index, block) in blocks.iter().enumerate() {
        let uuid = block.uuid.as_str();
        let names = requirements(&settings.specs[uuid])?;
        required.extend(names.iter().copied());
        let (risk, reason) = match (block.kind(), block.language()) {
            ("data_exporter", _) => (
                "expected",
                "Declared exporter. Review the destination and replay safety.",
            ),
            (_, "sql") => (
                "possible",
                "SQL statements can modify data even in a loader.",
            ),
            _ => ("possible", "Any block can make external writes."),
        };
        let timeout = block
            .timeout
            .into_iter()
            .chain(project.block_limit)
            .filter(|s| *s > 0)
            .min();
        let mut step = json!({
            "order": index + 1, "level": levels[uuid], "uuid": uuid,
            "kind": block.kind(), "language": block.language(),
            "upstream": block.upstream_blocks,
            "downstream": downstream.remove(uuid).unwrap_or_default(),
            "timeout_seconds": timeout, "required_parameters": names,
            "write_risk": risk, "write_reason": reason,
        });
        if block.language() == "sql" && !block.has_connection() {
            step["warning"] =
                json!("SQL requires a connection alias as its only configuration field.");
        }
        steps.push(step);
    }
    let defaults: BTreeSet<_> = settings
        .defaults
        .as_mapping()
        .into_iter()
        .flatten()
        .filter_map(|(key, _)| key.as_str())
        .collect();
    let without_defaults: Vec<_> = required.difference(&defaults).collect();
    Ok(json!({
        "pipeline": id, "revision": project.revision, "mode": "static", "executed": false,
        "steps": steps, "required_parameters": required, "default_parameter_names": defaults,
        "parameters_without_defaults": without_defaults,
        "limitations": [
            "Static plan only. No worker runs or connects to external services. Source files, packages and credentials are unchecked.",
            "Only declared parameters and pipeline default names are compared. Worker variables, schedules and run overrides are excluded.",
            "Any block may write. The plan cannot predict data, failures or side effects."
        ]
    }))
}
