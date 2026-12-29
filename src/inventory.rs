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
fn reason(error: &anyhow::Error) -> &'static str {
    let message = error.to_string();
    for (prefix, hint) in [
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

    let mut reports = Vec::new();
    let mut plannable = 0usize;
    for entry in entries {
        let Ok(id) = entry.file_name().into_string() else {
            continue;
        };
        let dir = entry.path();
        if id == "__pycache__" || id.starts_with('.') || !dir.symlink_metadata()?.is_dir() {
            continue;
        }
        let (blocks, reason) = if regular_file(&dir.join("metadata.yaml")) {
            match crate::plan::load(root, &id) {
                Ok(plan) => {
                    plannable += 1;
                    (Some(plan.len()), None)
                }
                Err(error) => (None, Some(reason(&error))),
            }
        } else {
            (
                None,
                Some("Missing, inaccessible or non-regular metadata.yaml"),
            )
        };
        reports.push(json!({
            "uuid": id,
            "verdict": if blocks.is_some() { "plannable" } else { "not_plannable" },
            "executable_blocks": blocks,
            "reason": reason,
            "triggers_file": regular_file(&dir.join("triggers.yaml")),
        }));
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
