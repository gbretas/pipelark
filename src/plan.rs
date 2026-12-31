use anyhow::{Context, Result, ensure};
use serde::Deserialize;
use serde_yaml_ng::Value;
use std::{
    cmp::Reverse,
    collections::{BinaryHeap, HashMap, HashSet},
    fs,
    path::Path,
};

#[derive(Deserialize)]
pub struct Block {
    pub uuid: String,
    pub timeout: Option<u32>,
    #[serde(default)]
    pub upstream_blocks: Vec<String>,
    #[serde(flatten)]
    meta: Value,
}

pub fn extension(language: &str) -> Result<&'static str> {
    Ok(match language {
        "python" => "py",
        "rust" => "rs",
        "go" => "go",
        "typescript" => "ts",
        "shell" => "sh",
        "sql" => "sql",
        _ => anyhow::bail!("Unsupported block language"),
    })
}

impl Block {
    pub fn language(&self) -> &str {
        self.meta["language"]
            .as_str()
            .filter(|s| !s.is_empty())
            .unwrap_or("python")
    }
    pub fn output_policy(&self) -> &str {
        self.meta["pipelark_output"].as_str().unwrap_or("shared")
    }
    pub fn kind(&self) -> &str {
        self.meta["type"].as_str().unwrap_or_default()
    }
    pub fn has_connection(&self) -> bool {
        let config = &self.meta["configuration"];
        config.as_mapping().is_some_and(|m| {
            m.len() == 1
                || (self.kind() == "data_exporter"
                    && m.len() == 2
                    && config["idempotency"].is_mapping())
        }) && config["connection"]
            .as_str()
            .is_some_and(|s| !s.trim().is_empty())
    }
    pub fn external_file(&self) -> bool {
        let source = &self.meta["configuration"]["file_source"];
        if !enabled(source) {
            return false;
        }
        let Ok(ext) = extension(self.language()) else {
            return true;
        };
        let folder = if self.kind() == "custom" {
            "custom".to_string()
        } else {
            format!("{}s", self.kind())
        };
        let local = format!("{folder}/{}.{ext}", self.uuid);
        self.uuid.contains(['/', '\\'])
            || source.as_mapping().is_none_or(|m| m.len() != 1)
            || source["path"] != local
    }
}

pub fn project_metadata(root: &Path) -> Result<Value> {
    let mut project: Value =
        serde_yaml_ng::from_str(&fs::read_to_string(root.join("metadata.yaml"))?)
            .context("Project metadata requires manual review")?;
    project.apply_merge()?;
    validate_retry(&project["retry_config"])?;
    Ok(project)
}

pub fn load(root: &Path, id: &str) -> Result<Vec<Block>> {
    project_metadata(root)?;
    pipeline(root, id).map(|(blocks, _)| blocks)
}

pub fn inspect(
    root: &Path,
    id: &str,
    project: &Value,
    native: bool,
) -> Result<(Vec<Block>, Option<NativeSettings>)> {
    let (blocks, doc) = pipeline(root, id)?;
    let settings = native
        .then(|| parameters(project, &doc, &blocks))
        .transpose()?;
    Ok((blocks, settings))
}

pub fn validate_id(id: &str) -> Result<()> {
    ensure!(
        !id.is_empty() && id.chars().all(|c| c.is_alphanumeric() || "_-".contains(c)),
        "Invalid pipeline UUID"
    );
    Ok(())
}

fn pipeline(root: &Path, id: &str) -> Result<(Vec<Block>, Value)> {
    validate_id(id)?;
    if let Ok(executor) = std::env::var("DEFAULT_EXECUTOR_TYPE") {
        ensure!(
            matches!(
                executor.to_ascii_lowercase().as_str(),
                "" | "local_python" | "local_python_force"
            ),
            "Use Mage for the inherited executor"
        );
    }
    let path = root.join("pipelines").join(id).join("metadata.yaml");
    let text = fs::read_to_string(path).context("Cannot read pipeline metadata")?;
    ensure!(
        !text.lines().any(|line| line.starts_with("<<<<<<< ")),
        "Unresolved merge conflict in pipeline metadata"
    );
    let mut doc: Value = serde_yaml_ng::from_str(&text)?;
    doc.apply_merge()?;
    ensure!(
        doc["uuid"].is_null() || doc["uuid"] == id,
        "Pipeline UUID mismatch"
    );
    ensure!(
        doc["type"].is_null() || doc["type"] == "" || doc["type"] == "python",
        "Only Python pipelines are supported"
    );
    validate_execution(&doc, id)?;
    ensure!(
        !enabled(&doc["retry_config"]["retries"]),
        "Use Mage for pipeline-level retries"
    );
    for key in [
        "cache_block_output_in_memory",
        "run_pipeline_in_one_process",
    ] {
        ensure!(
            doc[key].is_null() || doc[key].is_bool(),
            "Expected a boolean for {key}"
        );
    }
    ensure!(
        !enabled(&doc["cache_block_output_in_memory"])
            || enabled(&doc["run_pipeline_in_one_process"]),
        "In-memory outputs require run_pipeline_in_one_process"
    );
    for key in [
        "callbacks",
        "conditionals",
        "execution_framework",
        "data_integration",
    ] {
        ensure!(!enabled(&doc[key]), "Use Mage for pipelines with {key}");
    }
    if let Some(extensions) = doc.get("extensions") {
        let extensions = extensions
            .as_mapping()
            .context("Expected an extensions mapping")?;
        ensure!(
            extensions
                .values()
                .all(|e| e.is_mapping() && !enabled(&e["blocks"])),
            "Use Mage for pipelines with extension blocks"
        );
    }

    let mut ids = HashSet::new();
    let mut pending = Vec::new();
    for key in ["blocks", "widgets"] {
        if doc[key].is_null() {
            continue;
        }
        let blocks = doc[key]
            .as_sequence()
            .with_context(|| format!("Expected a list of {key}"))?;
        for raw in blocks {
            let uuid = raw["uuid"]
                .as_str()
                .filter(|s| !s.trim().is_empty())
                .context("Invalid block UUID")?;
            ensure!(ids.insert(uuid), "Duplicate block {uuid}");
            for field in ["upstream_blocks", "downstream_blocks"] {
                ensure!(
                    raw.get(field).is_none_or(Value::is_sequence),
                    "Expected a list for {field} in block {uuid}"
                );
            }
            if key == "widgets"
                || matches!(
                    raw["type"].as_str(),
                    Some("chart" | "markdown" | "scratchpad")
                )
            {
                continue;
            }
            let b = Block::deserialize(raw).with_context(|| format!("Invalid block {uuid}"))?;
            validate_block(&b)?;
            pending.push(b);
        }
    }
    ensure!(!pending.is_empty(), "No executable blocks");
    validate_dependencies(&pending, &ids)?;

    // Select the earliest declared ready block, preserving Mage input order.
    let positions: HashMap<_, _> = pending
        .iter()
        .enumerate()
        .map(|(i, b)| (b.uuid.as_str(), i))
        .collect();
    let mut children = vec![Vec::new(); pending.len()];
    let mut remaining = Vec::with_capacity(pending.len());
    let mut ready = BinaryHeap::new();
    for (i, b) in pending.iter().enumerate() {
        remaining.push(b.upstream_blocks.len());
        if b.upstream_blocks.is_empty() {
            ready.push(Reverse(i));
        }
        for parent in &b.upstream_blocks {
            children[positions[parent.as_str()]].push(i);
        }
    }
    let mut ordered = Vec::with_capacity(pending.len());
    let mut slots: Vec<_> = pending.into_iter().map(Some).collect();
    while let Some(Reverse(i)) = ready.pop() {
        ordered.push(slots[i].take().unwrap());
        for &child in &children[i] {
            remaining[child] -= 1;
            if remaining[child] == 0 {
                ready.push(Reverse(child));
            }
        }
    }
    if let Some(b) = slots.iter().flatten().next() {
        anyhow::bail!("Dependency cycle near {}", b.uuid);
    }
    Ok((ordered, doc))
}

fn validate_execution(meta: &Value, id: &str) -> Result<()> {
    let executor = &meta["executor_type"];
    ensure!(
        executor.is_null()
            || matches!(
                executor.as_str(),
                Some("" | "local_python" | "local_python_force")
            ),
        "Use Mage for the executor configured on {id}"
    );
    validate_retry(&meta["retry_config"])
}

fn validate_retry(config: &Value) -> Result<()> {
    if config.is_null() {
        return Ok(());
    }
    let fields = config
        .as_mapping()
        .context("Expected a retry_config mapping")?;
    for (key, value) in fields {
        let valid = match key.as_str() {
            Some("retries" | "delay" | "max_delay") => value.as_u64().is_some(),
            Some("exponential_backoff") => value.is_bool(),
            _ => false,
        };
        ensure!(valid, "Unsupported retry_config field or value");
    }
    Ok(())
}

fn validate_block(b: &Block) -> Result<()> {
    let m = &b.meta;
    validate_execution(m, &b.uuid)?;
    if let Some(policy) = m.get("pipelark_output") {
        ensure!(
            b.language() == "python"
                && matches!(policy.as_str(), Some("shared" | "copy" | "parquet")),
            "Block {} requires a Python producer and pipelark_output shared, copy or parquet",
            b.uuid
        );
    }
    let config = &m["configuration"];
    let dynamic = &config["dynamic"];
    let is_dynamic = match dynamic {
        Value::Mapping(settings) => settings.values().any(enabled),
        _ => enabled(dynamic),
    };
    ensure!(
        matches!(
            m["type"].as_str(),
            Some("data_loader" | "transformer" | "data_exporter" | "custom")
        ) && (m["language"].is_null()
            || m["language"].is_string() && extension(b.language()).is_ok())
            && (config.is_null() || config.is_mapping())
            && config.get("data_integration").is_none()
            && !is_dynamic
            && !enabled(&config["reduce_output"]),
        "Use Mage for unsupported block {}",
        b.uuid
    );
    for key in [
        "replicated_block",
        "has_callback",
        "callback_blocks",
        "conditional_blocks",
    ] {
        ensure!(
            !enabled(&m[key]),
            "Use Mage for block {} with {key}",
            b.uuid
        );
    }
    Ok(())
}

fn validate_dependencies(blocks: &[Block], ids: &HashSet<&str>) -> Result<()> {
    let by_id: HashMap<_, _> = blocks.iter().map(|b| (b.uuid.as_str(), b)).collect();
    for b in blocks {
        let mut seen = HashSet::new();
        for parent in &b.upstream_blocks {
            ensure!(
                seen.insert(parent),
                "Duplicate input {parent} for {}",
                b.uuid
            );
            ensure!(
                by_id.contains_key(parent.as_str()),
                "Block {} requires missing or non-executable block {parent}",
                b.uuid
            );
        }
        // Mage passes inputs in upstream_blocks order. A downstream edge alone cannot supply one.
        let Some(children) = b.meta["downstream_blocks"].as_sequence() else {
            continue;
        };
        for child in children {
            let id = child.as_str().context("Expected a downstream block UUID")?;
            ensure!(
                ids.contains(id),
                "Unknown downstream block {id} for {}",
                b.uuid
            );
            if let Some(target) = by_id.get(id) {
                ensure!(
                    target.upstream_blocks.contains(&b.uuid),
                    "Block {id} is missing {} in upstream_blocks",
                    b.uuid
                );
            }
        }
    }
    Ok(())
}

fn enabled(v: &Value) -> bool {
    match v {
        Value::Null | Value::Bool(false) => false,
        Value::Sequence(a) => !a.is_empty(),
        Value::Mapping(o) => !o.is_empty(),
        Value::Number(n) => n.as_f64() != Some(0.0),
        Value::String(s) => !s.is_empty(),
        _ => true,
    }
}

pub struct NativeSettings {
    pub toolchains: HashMap<String, String>,
    pub executor: Option<String>,
    pub defaults: Value,
    pub specs: HashMap<String, Value>,
}

pub fn fingerprint(root: &Path, id: &str, blocks: &[Block]) -> Result<String> {
    use sha2::{Digest, Sha256};
    let mut hash = Sha256::new();
    let mut add = |path: std::path::PathBuf| -> Result<()> {
        ensure!(
            path.canonicalize()?.starts_with(root) && path.is_file(),
            "Expected a local project file"
        );
        hash.update(Sha256::digest(fs::read(path)?));
        Ok(())
    };
    add(root.join("metadata.yaml"))?;
    add(root.join("pipelines").join(id).join("metadata.yaml"))?;
    for b in blocks {
        ensure!(!b.external_file(), "External sources cannot be verified");
        let folder = if b.kind() == "custom" {
            "custom".to_owned()
        } else {
            format!("{}s", b.kind())
        };
        add(root
            .join(folder)
            .join(format!("{}.{}", b.uuid, extension(b.language())?)))?;
    }
    Ok(format!("{:x}", hash.finalize()))
}

pub fn native_parameters(root: &Path, id: &str, blocks: &[Block]) -> Result<NativeSettings> {
    let project = project_metadata(root)?;
    let mut doc: Value = serde_yaml_ng::from_str(&fs::read_to_string(
        root.join("pipelines").join(id).join("metadata.yaml"),
    )?)?;
    doc.apply_merge()?;
    parameters(&project, &doc, blocks)
}

fn parameters(project: &Value, doc: &Value, blocks: &[Block]) -> Result<NativeSettings> {
    ensure!(
        !enabled(&project["retry_config"]["retries"]),
        "Project retries require the Mage runtime"
    );
    let mut specs = HashMap::new();
    for b in blocks {
        ensure!(
            !b.external_file(),
            "Block {} uses file_source. Move it to a local block file or use the Mage runtime",
            b.uuid
        );
        ensure!(
            !enabled(&b.meta["retry_config"]["retries"]),
            "Block retries require the Mage runtime"
        );
        let mut spec = b.meta.clone();
        spec["uuid"] = Value::String(b.uuid.clone());
        specs.insert(b.uuid.clone(), spec);
    }
    let defaults = doc["variables"].clone();
    ensure!(
        defaults.is_null() || defaults.is_mapping(),
        "Expected a variables mapping"
    );
    ensure!(
        defaults.get("pipelark_scheduled_minute").is_none(),
        "Rename reserved variable pipelark_scheduled_minute in pipeline metadata.yaml"
    );
    let mut toolchains = HashMap::new();
    let mut executor = std::env::var("PIPELARK_DEFAULT_EXECUTOR")
        .ok()
        .filter(|v| v != "local");
    for settings in [project, doc] {
        if let Some(raw) = settings.get("toolchains") {
            let versions: HashMap<String, String> = serde_yaml_ng::from_value(raw.clone())?;
            ensure!(
                versions.keys().all(|k| matches!(k.as_str(), "go" | "rust")),
                "Unknown toolchain"
            );
            toolchains.extend(versions);
        }
        if let Some(value) = settings.get("pipelark_executor") {
            let name = value
                .as_str()
                .filter(|s| !s.is_empty())
                .context("Expected an executor alias")?;
            executor = (name != "local").then(|| name.to_owned());
        }
    }
    if matches!(
        std::env::var("PIPELARK_ROLE").as_deref(),
        Ok("web" | "scheduler")
    ) {
        ensure!(
            executor.is_some(),
            "Split roles require a remote executor pool"
        );
    }
    Ok(NativeSettings {
        toolchains,
        executor,
        defaults,
        specs,
    })
}
