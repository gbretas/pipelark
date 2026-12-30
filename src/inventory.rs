use anyhow::{Result, ensure};
use serde_json::json;
use std::{
    fs,
    path::{Path, PathBuf},
};

fn regular_file(path: &Path) -> bool {
    path.symlink_metadata().is_ok_and(|m| m.is_file())
}

// Inventory is also exposed to agents. Avoid echoing raw metadata or parser context.
pub(crate) fn reason(error: &anyhow::Error) -> &'static str {
    let message = error.to_string();
    if message.contains("uses file_source") {
        return "File source differs from the standard block path. Review the project files.";
    }
    if message.contains("retries require the Mage runtime") {
        return "Review the retry policy on the project or block before switching runtimes.";
    }
    if message.starts_with("Rename reserved variable pipelark_scheduled_minute") {
        return "Rename pipelark_scheduled_minute in pipeline variables. The scheduler supplies this value.";
    }
    for (prefix, hint) in [
        (
            "Unresolved merge conflict",
            "Resolve Git conflict markers in the pipeline metadata.yaml.",
        ),
        (
            "Use Mage for pipeline-level retries",
            "Pipeline retries require review. Keep the retry policy until recovery is configured.",
        ),
        (
            "Use Mage for pipelines with callbacks",
            "Callbacks require review. Check success, failure and cancellation handlers before replacing notifications.",
        ),
        (
            "Use Mage for pipelines with conditionals",
            "Conditionals require review. Check when each block should run.",
        ),
        (
            "Use Mage for the executor",
            "Review the executor. Map the target to an available worker pool.",
        ),
        (
            "Dependency cycle",
            "Dependency cycle. Check upstream_blocks for a loop.",
        ),
        (
            "Duplicate block",
            "Duplicate block UUID. Assign each block a unique UUID.",
        ),
        (
            "Duplicate input",
            "Duplicate input. List each upstream block only once.",
        ),
        (
            "In-memory outputs require",
            "In-memory outputs require run_pipeline_in_one_process.",
        ),
        (
            "Unknown downstream block",
            "Unknown downstream block. Check downstream_blocks for stale IDs.",
        ),
        (
            "Block ",
            "Invalid block dependency. Check upstream and downstream IDs.",
        ),
        (
            "Use Mage",
            "Unsupported execution settings. Review this pipeline with pipelark plan before migrating.",
        ),
        (
            "Pipeline UUID mismatch",
            "Pipeline UUID must match its directory name.",
        ),
        (
            "Only Python pipelines",
            "Unsupported pipeline type. Mixed languages belong on the individual blocks.",
        ),
    ] {
        if message.starts_with(prefix) {
            return hint;
        }
    }
    "Invalid or unreadable metadata. Review metadata.yaml and run pipelark plan."
}

pub fn report(root: &Path) -> Result<serde_json::Value> {
    inventory(root, false)
}

pub fn inventory(root: &Path, native: bool) -> Result<serde_json::Value> {
    scan(root, native, None, &[])
}

fn scan(
    root: &Path,
    native: bool,
    mut inputs: Option<&mut serde_json::Map<String, serde_json::Value>>,
    only: &[&str],
) -> Result<serde_json::Value> {
    // Check each component before looking below it, including in the supplied path.
    let mut prefix = PathBuf::new();
    for component in root.components() {
        prefix.push(component);
        ensure!(
            prefix.symlink_metadata().is_ok_and(|m| m.is_dir()),
            "Expected a project directory without symbolic links"
        );
    }
    let pipelines = root.join("pipelines");
    ensure!(
        !root.as_os_str().is_empty()
            && regular_file(&root.join("metadata.yaml"))
            && pipelines.symlink_metadata().is_ok_and(|m| m.is_dir()),
        "Expected a Mage project with regular metadata.yaml and a pipelines directory"
    );

    let mut entries = fs::read_dir(&pipelines)?.collect::<std::io::Result<Vec<_>>>()?;
    entries.sort_by_key(|entry| entry.file_name());

    let metadata = crate::plan::project_metadata(root);
    let mut reports = Vec::new();
    let mut plannable = 0usize;
    for entry in entries {
        let Ok(id) = entry.file_name().into_string() else {
            continue;
        };
        if !only.is_empty() && !only.contains(&id.as_str()) {
            continue;
        }
        let dir = entry.path();
        if id == "__pycache__" || id.starts_with('.') || !dir.symlink_metadata()?.is_dir() {
            continue;
        }
        let mut exporters = Vec::new();
        let (blocks, reason) = if regular_file(&dir.join("metadata.yaml")) {
            match metadata.as_ref().map_err(reason).and_then(|project| {
                crate::plan::inspect(root, &id, project, native).map_err(|err| reason(&err))
            }) {
                Ok((plan, _)) => {
                    if let Some(map) = inputs.as_deref_mut() {
                        let sources: Vec<_> = plan
                            .iter()
                            .map(|b| {
                                if b.kind() == "data_exporter" {
                                    exporters.push(b.uuid.clone());
                                }
                                json!({
                                    "uuid": b.uuid, "type": b.kind(), "language": b.language(),
                                    "connection": b.has_connection()
                                })
                            })
                            .collect();
                        map.insert(id.clone(), json!(sources));
                    }
                    plannable += 1;
                    (Some(plan.len()), None)
                }
                Err(error) => (None, Some(error)),
            }
        } else {
            (
                None,
                Some("Missing, inaccessible or non-regular metadata.yaml"),
            )
        };
        let mut row = json!({
            "uuid": id,
            "verdict": if blocks.is_some() { "plannable" } else { "not_plannable" },
            "executable_blocks": blocks,
            "reason": reason,
            "triggers_file": regular_file(&dir.join("triggers.yaml")),
        });
        if !exporters.is_empty() {
            row["exporters_to_review"] = json!(exporters);
        }
        reports.push(row);
    }

    let config_files: Vec<_> = [
        ".env",
        ".preferences.yaml",
        "global_data_products.yaml",
        "io_config.yaml",
        "metadata.yaml",
        "pyproject.toml",
        "requirements.txt",
    ]
    .into_iter()
    .filter(|name| regular_file(&root.join(name)))
    .collect();
    let git = root
        .join(".git")
        .symlink_metadata()
        .is_ok_and(|m| m.is_dir() || m.is_file());
    let report = json!({
        "summary": {
            "total": reports.len(),
            "plannable": plannable,
            "not_plannable": reports.len() - plannable,
        },
        "pipelines": reports,
        "config_files": config_files,
        "git": git,
        "limitations": [
            "Planner checks only. Block code, dependencies and credentials are not verified.",
            "Git and trigger flags only indicate the presence of .git and triggers.yaml. Git state and the Mage database are not checked.",
            "Symbolic links, hidden directories, __pycache__ and non-UTF-8 directory names are skipped.",
        ],
    });
    Ok(report)
}

pub async fn check(project: &crate::Project) -> Result<serde_json::Value> {
    check_selected(project, &[]).await
}

pub async fn check_selected(project: &crate::Project, only: &[&str]) -> Result<serde_json::Value> {
    use std::process::Stdio;
    use tokio::io::AsyncWriteExt;
    let mut inputs = serde_json::Map::new();
    let mut report = scan(&project.root, true, Some(&mut inputs), only)?;
    // Exclude the secret loader, project imports and interpreter startup hooks.
    let script = concat!(
        "__name__ = 'preflight'\n",
        include_str!("../native.py"),
        "\ncheck_sources(sys.argv[1])"
    );
    let mut child = tokio::process::Command::new(&project.python)
        .args(["-I", "-S", "-B", "-W", "ignore", "-c", script])
        .arg(&project.root)
        .kill_on_drop(true)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()?;
    child
        .stdin
        .take()
        .unwrap()
        .write_all(&serde_json::to_vec(&inputs)?)
        .await?;
    let output = child.wait_with_output().await?;
    ensure!(
        output.status.success(),
        "Source check failed. Verify PIPELARK_PYTHON."
    );
    let findings: serde_json::Map<String, serde_json::Value> =
        serde_json::from_slice(&output.stdout)?;
    report["summary"]["source_issues"] = json!(findings.len());
    report["source_issues"] = json!(findings);
    report["limitations"] = json!([
        "Checks local native plans, block files, Python compilation and SQL alias presence only. Dependencies, data, credentials and external systems are not tested.",
        "Before replay, verify committed rows, audits and watermarks for each exporter. Only declared data_exporter blocks in valid plans are listed. Other blocks can also write."
    ]);
    Ok(report)
}
