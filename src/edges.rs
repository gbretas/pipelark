use crate::{Project, access::Access, plan, runs::Runs, studio};
use anyhow::{Context, Result, ensure};
use axum::{
    Extension, Json,
    extract::{Path, State},
    http::StatusCode,
    response::{IntoResponse, Response},
};
use serde::Deserialize;
use serde_json::json;
use serde_yaml_ng::Value;
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, HashMap},
    env, fs,
    io::Write,
    path::PathBuf,
};
use tempfile::NamedTempFile;

type App = (Project, Runs);

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Edit {
    version: String,
    /// Complete ordered inputs of each changed block.
    upstream: BTreeMap<String, Vec<String>>,
}

fn metadata(project: &Project, id: &str) -> Result<PathBuf> {
    ensure!(!studio::recovery(), "Recovery mode blocks edits");
    ensure!(
        env::var_os("PIPELARK_GIT_BRANCH").is_none() && project.revision.is_none(),
        "Edit dependencies in the source repository when Git sync is enabled"
    );
    metadata_file(project, id)
}

fn metadata_file(project: &Project, id: &str) -> Result<PathBuf> {
    plan::validate_id(id)?;
    let path = project
        .root
        .join("pipelines")
        .join(id)
        .join("metadata.yaml");
    ensure!(
        path.canonicalize()? == path && path.is_file(),
        "Expected a regular local metadata file"
    );
    Ok(path)
}

fn version(text: &str) -> String {
    format!("{:x}", Sha256::digest(text))
}

/// Applies the planner rules to text that is not in the project yet.
fn validate(id: &str, text: &str) -> Result<Vec<plan::Block>> {
    let root = tempfile::tempdir()?;
    let dir = root.path().join("pipelines").join(id);
    fs::create_dir_all(&dir)?;
    fs::write(root.path().join("metadata.yaml"), "{}\n")?;
    fs::write(dir.join("metadata.yaml"), text)?;
    plan::load(root.path(), id)
}

fn names(list: &Value) -> Vec<String> {
    list.as_sequence()
        .into_iter()
        .flatten()
        .filter_map(|v| v.as_str().map(str::to_owned))
        .collect()
}

fn indent(line: &str) -> usize {
    line.len() - line.trim_start_matches(' ').len()
}

fn is_item(line: &str) -> bool {
    let line = line.trim();
    line == "-" || line.starts_with("- ")
}

fn is_blank(line: &str) -> bool {
    let line = line.trim();
    line.is_empty() || line.starts_with('#')
}

/// Rewrites one list inside `blocks`, leaving every other line untouched.
/// Returns `None` for layouts it does not recognize.
fn set_list(lines: &mut Vec<String>, block: usize, key: &str, ids: &[String]) -> Option<()> {
    let header = lines
        .iter()
        .position(|l| l.strip_prefix("blocks:").is_some_and(is_blank))?;
    let first = (header + 1..lines.len()).find(|&i| !is_blank(&lines[i]))?;
    let dash = indent(&lines[first]);
    let at_dash = |i: usize| !is_blank(&lines[i]) && indent(&lines[i]) <= dash;
    let item = |i: usize| indent(&lines[i]) == dash && is_item(&lines[i]);
    let end = (first..lines.len())
        .find(|&i| at_dash(i) && !item(i))
        .unwrap_or(lines.len());
    let starts: Vec<_> = (first..end).filter(|&i| at_dash(i)).collect();
    let from = *starts.get(block)?;
    let to = starts.get(block + 1).copied().unwrap_or(end);
    let column = dash + 1 + indent(&lines[from][dash + 1..]);

    let found = (from..to).find(|&i| {
        (i == from || indent(&lines[i]) == column)
            && lines[i]
                .get(column..)
                .and_then(|l| l.strip_prefix(key))
                .is_some_and(|l| l.starts_with(':'))
    });
    let (range, head, nested) = if let Some(i) = found {
        let last = (i + 1..to)
            .take_while(|&j| {
                let depth = indent(&lines[j]);
                is_blank(&lines[j]) || depth > column || (depth == column && is_item(&lines[j]))
            })
            .filter(|&j| !is_blank(&lines[j]))
            .last()
            .unwrap_or(i);
        // Refuse instead of dropping a comment written beside the old list.
        if lines[i..=last].iter().any(|l| l.contains('#')) {
            return None;
        }
        let nested = lines[i + 1..=last]
            .iter()
            .find(|l| !is_blank(l))
            .filter(|l| is_item(l))
            .map(|l| indent(l));
        let head = lines[i][..column + key.len() + 1].to_owned();
        (i..last + 1, head, nested)
    } else {
        let last = (from + 1..to)
            .filter(|&j| !lines[j].trim().is_empty() && indent(&lines[j]) >= column)
            .last()
            .unwrap_or(from);
        let head = format!("{}{key}:", " ".repeat(column));
        (last + 1..last + 1, head, None)
    };
    let mut text = match nested {
        Some(depth) if !ids.is_empty() => {
            let items = ids.iter().map(|id| format!("{}- {id}", " ".repeat(depth)));
            std::iter::once(head).chain(items).collect()
        }
        _ => vec![format!("{head} [{}]", ids.join(", "))],
    };
    if lines[from].ends_with('\r') {
        text.iter_mut().for_each(|l| l.push('\r'));
    }
    lines.splice(range, text);
    Some(())
}

fn rewrite(id: &str, text: &str, upstream: &BTreeMap<String, Vec<String>>) -> Result<String> {
    let current = validate(id, text).context("Unable to load pipeline blocks")?;
    let mut doc: Value = serde_yaml_ng::from_str(text)?;
    doc.apply_merge()?;
    let blocks = doc["blocks"].as_sequence().context("Expected blocks")?;
    let positions: HashMap<_, _> = blocks
        .iter()
        .enumerate()
        .filter_map(|(i, b)| Some((b["uuid"].as_str()?, i)))
        .collect();

    let mut lists = BTreeMap::new();
    for (child, parents) in upstream {
        let before = &current
            .iter()
            .find(|b| b.uuid == *child)
            .with_context(|| format!("Unknown block {child}"))?
            .upstream_blocks;
        if before == parents {
            continue;
        }
        lists.insert(
            (positions[child.as_str()], "upstream_blocks"),
            parents.clone(),
        );
        // Mage reads both directions, so mirror each added or removed edge.
        for parent in before.iter().chain(parents) {
            if before.contains(parent) == parents.contains(parent) {
                continue;
            }
            let at = *positions
                .get(parent.as_str())
                .with_context(|| format!("Unknown block {parent}"))?;
            let children = lists
                .entry((at, "downstream_blocks"))
                .or_insert_with(|| names(&blocks[at]["downstream_blocks"]));
            children.retain(|c| c != child);
            if parents.contains(parent) {
                children.push(child.clone());
            }
        }
    }
    ensure!(!lists.is_empty(), "No dependency changes to save");

    let mut lines: Vec<_> = text.split('\n').map(str::to_owned).collect();
    let manual = "This metadata layout needs a manual edit. Check for comments, anchors or inline mappings around the dependency lists";
    for ((at, key), ids) in lists {
        let scalars = ids
            .iter()
            .map(|id| Ok(serde_yaml_ng::to_string(id)?.trim_end().to_owned()))
            .collect::<Result<Vec<_>>>()?;
        set_list(&mut lines, at, key, &scalars).context(manual)?;
        doc["blocks"][at][key] = Value::from(ids);
    }
    let text = lines.join("\n");
    // The text edit must equal the intended change, with no side effects elsewhere.
    let mut saved: Value = serde_yaml_ng::from_str(&text).context(manual)?;
    saved.apply_merge().context(manual)?;
    ensure!(saved == doc, manual);
    validate(id, &text)?;
    Ok(text)
}

/// With Git sync, reads a temporary snapshot of the accepted commit, never the checkout.
async fn load(project: &Project, id: &str) -> Result<serde_json::Value> {
    ensure!(
        !studio::recovery(),
        "Recovery mode blocks dependency access"
    );
    plan::validate_id(id)?;
    let revision = project.plan_revision(id).await?;
    let text = fs::read_to_string(metadata_file(&revision.project, id)?)?;
    let blocks: Vec<_> = validate(id, &text)
        .context("Unable to load pipeline blocks")?
        .into_iter()
        .map(|b| json!({"uuid":b.uuid,"upstream":b.upstream_blocks}))
        .collect();
    Ok(json!({"pipeline":id,"revision":revision.sha,"version":version(&text),"blocks":blocks}))
}

fn store(project: &Project, id: &str, edit: &Edit) -> Result<()> {
    let path = metadata(project, id)?;
    let parent = path.parent().context("Expected a pipeline directory")?;
    let dir = fs::File::open(parent)?;
    dir.try_lock()
        .context("Pipeline is being edited or locking is unavailable")?;
    // A rename ignores the file mode, so check write permission explicitly.
    let mode = fs::OpenOptions::new()
        .write(true)
        .open(&path)
        .context("Pipeline metadata is not writable")?
        .metadata()?;
    let text = fs::read_to_string(&path)?;
    let changed = "Pipeline changed since opening. Reload before saving.";
    ensure!(version(&text) == edit.version, changed);
    let next = rewrite(id, &text, &edit.upstream)?;

    let mut temp = NamedTempFile::new_in(parent)?;
    temp.write_all(next.as_bytes())?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::{MetadataExt, fchown};
        let own = temp.as_file().metadata()?;
        if (own.uid(), own.gid()) != (mode.uid(), mode.gid()) {
            fchown(temp.as_file(), Some(mode.uid()), Some(mode.gid()))
                .context("Cannot preserve the owner of the pipeline metadata")?;
        }
    }
    temp.as_file().set_permissions(mode.permissions())?;
    temp.as_file().sync_all()?;
    // shortcut: editors that ignore the lock can still write between this check and the rename.
    ensure!(fs::read_to_string(&path)? == text, changed);
    temp.persist(&path)?;
    dir.sync_all()
        .context("Dependencies saved, but the directory could not be synced. Reload the plan.")
}

fn refuse(error: anyhow::Error) -> Response {
    (StatusCode::UNPROCESSABLE_ENTITY, error.to_string()).into_response()
}

pub async fn read(
    State((project, _)): State<App>,
    Path(id): Path<String>,
    access: Option<Extension<Access>>,
) -> Response {
    // Studio actions carry the ID in the body, where the route guard cannot check it.
    if access.is_some_and(|a| !a.allows(&id, "view")) {
        return StatusCode::FORBIDDEN.into_response();
    }
    load(&project, &id)
        .await
        .map_or_else(refuse, |data| Json(data).into_response())
}

pub async fn save(
    State((project, runs)): State<App>,
    Path(id): Path<String>,
    access: Option<Extension<Access>>,
    Json(edit): Json<Edit>,
) -> Response {
    if access.is_some_and(|a| !a.allows(&id, "view") || !a.allows(&id, "edit")) {
        return StatusCode::FORBIDDEN.into_response();
    }
    let Ok(_guard) = runs.edit() else {
        return (StatusCode::CONFLICT, "A run or edit is active").into_response();
    };
    store(&project, &id, &edit).map_or_else(refuse, |()| StatusCode::NO_CONTENT.into_response())
}
