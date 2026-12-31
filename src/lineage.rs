use crate::{Project, inventory, plan};
use anyhow::{Context, Result, anyhow, ensure};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet, HashMap},
    fs,
};

#[derive(Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct Declaration {
    reads: Vec<Read>,
    writes: Vec<Write>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Read {
    table: String,
    #[serde(default)]
    columns: Vec<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Write {
    table: String,
    #[serde(default)]
    columns: BTreeMap<String, Vec<String>>,
}

type Links = Vec<BTreeSet<usize>>;
/// Columns used by each block. `None` covers the whole table.
type Uses = BTreeMap<usize, Option<BTreeSet<String>>>;
type Column = (String, String);

#[derive(Default)]
struct Table {
    reads: Uses,
    writes: Uses,
}

fn record(uses: &mut Uses, block: usize, columns: Vec<String>) {
    let entry = uses.entry(block).or_insert_with(|| Some(BTreeSet::new()));
    if columns.is_empty() {
        *entry = None;
    } else if let Some(names) = entry {
        names.extend(columns);
    }
}

fn using(uses: &Uses, column: &str) -> BTreeSet<usize> {
    uses.iter()
        .filter(|(_, names)| names.as_ref().is_none_or(|n| n.contains(column)))
        .map(|(block, _)| *block)
        .collect()
}

fn valid(name: &str, max_parts: usize) -> bool {
    name.split('.').count() <= max_parts
        && name.split('.').all(|part| {
            !part.is_empty()
                && part
                    .chars()
                    .all(|c| c.is_alphanumeric() || "_-$".contains(c))
        })
}

fn source(name: &str) -> Option<Column> {
    let (table, column) = name.rsplit_once('.')?;
    (valid(table, 4) && valid(column, 1)).then(|| (table.to_owned(), column.to_owned()))
}

fn declaration(raw: &serde_yaml_ng::Value) -> Option<Declaration> {
    let found = Declaration::deserialize(raw).ok()?;
    let reads = found
        .reads
        .iter()
        .all(|r| valid(&r.table, 4) && r.columns.iter().all(|c| valid(c, 1)));
    let writes = found.writes.iter().all(|w| {
        valid(&w.table, 4)
            && w.columns
                .iter()
                .all(|(c, from)| valid(c, 1) && from.iter().all(|s| source(s).is_some()))
    });
    (reads && writes).then_some(found)
}

/// Everything reachable from `starts`, including the starts. Table links can form cycles.
fn reach(links: &[BTreeSet<usize>], starts: &BTreeSet<usize>) -> BTreeSet<usize> {
    let mut seen = starts.clone();
    let mut pending: Vec<_> = starts.iter().copied().collect();
    while let Some(i) = pending.pop() {
        for &next in &links[i] {
            if seen.insert(next) {
                pending.push(next);
            }
        }
    }
    seen
}

/// The caller authorizes the pipeline and pins the project to a revision.
pub fn analyze(project: &Project, id: &str) -> Result<Value> {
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
        "Lineage requires local project and pipeline metadata without symbolic links"
    );
    let (blocks, _) = plan::project_metadata(&project.root)
        .and_then(|meta| plan::inspect(&project.root, id, &meta, project.runtime == "native"))
        .map_err(|e| anyhow!(inventory::reason(&e)))?;
    // Parser errors can quote metadata, so report a fixed message instead.
    let doc = fs::read_to_string(dir.join("metadata.yaml"))
        .ok()
        .and_then(|text| {
            let mut doc: serde_yaml_ng::Value = serde_yaml_ng::from_str(&text).ok()?;
            doc.apply_merge().ok()?;
            Some(doc)
        })
        .context("Invalid or unreadable pipeline metadata")?;
    let specs: HashMap<_, _> = doc["blocks"]
        .as_sequence()
        .into_iter()
        .flatten()
        .filter_map(|raw| Some((raw["uuid"].as_str()?, raw.get("pipelark_lineage")?)))
        .collect();

    let count = blocks.len();
    let mut tables = BTreeMap::<String, Table>::new();
    let mut columns = BTreeSet::<Column>::new();
    let mut derivations = Vec::<(Column, usize, Column)>::new();
    for (i, block) in blocks.iter().enumerate() {
        let Some(raw) = specs.get(block.uuid.as_str()) else {
            continue;
        };
        let found = declaration(raw).with_context(|| {
            format!(
                "Invalid pipelark_lineage in block {}. Expected reads and writes with table and column names",
                block.uuid
            )
        })?;
        for read in found.reads {
            columns.extend(read.columns.iter().map(|c| (read.table.clone(), c.clone())));
            record(
                &mut tables.entry(read.table).or_default().reads,
                i,
                read.columns,
            );
        }
        for write in found.writes {
            let mut names = Vec::new();
            for (name, from) in write.columns {
                let target = (write.table.clone(), name.clone());
                for origin in from.iter().filter_map(|s| source(s)) {
                    tables.entry(origin.0.clone()).or_default();
                    columns.insert(origin.clone());
                    derivations.push((origin, i, target.clone()));
                }
                columns.insert(target);
                names.push(name);
            }
            record(&mut tables.entry(write.table).or_default().writes, i, names);
        }
    }

    // Blocks occupy 0..count in execution order. Tables follow in name order.
    let positions: HashMap<_, _> = blocks
        .iter()
        .enumerate()
        .map(|(i, b)| (b.uuid.as_str(), i))
        .collect();
    let table_ids: HashMap<_, _> = tables
        .keys()
        .enumerate()
        .map(|(i, name)| (name.as_str(), count + i))
        .collect();
    let columns: Vec<Column> = columns.into_iter().collect();
    let column_ids: HashMap<_, _> = columns.iter().enumerate().map(|(i, c)| (c, i)).collect();
    let mut links: Links = vec![BTreeSet::new(); count + tables.len()];
    let mut levels = vec![1usize; count];
    for (i, block) in blocks.iter().enumerate() {
        for parent in &block.upstream_blocks {
            let parent = positions[parent.as_str()];
            links[parent].insert(i);
            levels[i] = levels[i].max(levels[parent] + 1);
        }
    }
    for (name, table) in &tables {
        let node = table_ids[name.as_str()];
        links[node].extend(table.reads.keys());
        for &writer in table.writes.keys() {
            links[writer].insert(node);
        }
    }
    let mut consumers: Links = vec![BTreeSet::new(); columns.len()];
    let mut derived = consumers.clone();
    let mut sources = consumers.clone();
    for (origin, block, target) in &derivations {
        let (from, to) = (column_ids[origin], column_ids[target]);
        links[table_ids[origin.0.as_str()]].insert(*block);
        consumers[from].insert(*block);
        derived[from].insert(to);
        sources[to].insert(from);
    }

    let table_names: Vec<_> = tables.keys().map(String::as_str).collect();
    let block_names = |nodes: &BTreeSet<usize>| -> Vec<&str> {
        nodes
            .range(..count)
            .map(|&i| blocks[i].uuid.as_str())
            .collect()
    };
    let affected_tables = |nodes: &BTreeSet<usize>| -> Vec<&str> {
        nodes
            .range(count..)
            .map(|&i| table_names[i - count])
            .collect()
    };
    let column_names = |ids: &BTreeSet<usize>| -> Vec<String> {
        ids.iter()
            .map(|&i| format!("{}.{}", columns[i].0, columns[i].1))
            .collect()
    };
    let impact = |node: usize| {
        let mut nodes = reach(&links, &links[node]);
        nodes.remove(&node);
        json!({"blocks": block_names(&nodes), "tables": affected_tables(&nodes)})
    };

    let block_rows: Vec<_> = blocks
        .iter()
        .enumerate()
        .map(|(i, block)| {
            let used = |pick: fn(&Table) -> &Uses| -> Vec<Value> {
                tables
                    .iter()
                    .filter_map(|(name, table)| {
                        let names = pick(table).get(&i)?;
                        Some(json!({"table": name, "columns": names}))
                    })
                    .collect()
            };
            json!({
                "uuid": block.uuid, "kind": block.kind(), "language": block.language(),
                "level": levels[i], "upstream": block.upstream_blocks,
                "declared": specs.contains_key(block.uuid.as_str()),
                "reads": used(|t| &t.reads), "writes": used(|t| &t.writes),
                "impact": impact(i),
            })
        })
        .collect();
    let table_rows: Vec<_> = tables
        .iter()
        .map(|(name, table)| {
            json!({
                "name": name,
                "readers": block_names(&table.reads.keys().copied().collect()),
                "writers": block_names(&table.writes.keys().copied().collect()),
                "impact": impact(table_ids[name.as_str()]),
            })
        })
        .collect();
    let mut unresolved = Vec::new();
    let mut column_rows = Vec::with_capacity(columns.len());
    for (i, (table, name)) in columns.iter().enumerate() {
        let readers = using(&tables[table].reads, name);
        let writers = using(&tables[table].writes, name);
        if readers.is_empty() && writers.is_empty() {
            unresolved.push(format!("{table}.{name}"));
        }
        let nodes = reach(&links, &(&readers | &consumers[i]));
        let mut targets = reach(&derived, &derived[i]);
        targets.remove(&i);
        column_rows.push(json!({
            "table": table, "name": name,
            "readers": block_names(&readers), "writers": block_names(&writers),
            "sources": column_names(&sources[i]),
            "impact": {
                "blocks": block_names(&nodes), "tables": affected_tables(&nodes),
                "columns": column_names(&targets),
            },
        }));
    }
    let undeclared: Vec<_> = blocks
        .iter()
        .map(|b| b.uuid.as_str())
        .filter(|uuid| !specs.contains_key(uuid))
        .collect();
    Ok(json!({
        "pipeline": id, "revision": project.revision, "mode": "declared", "executed": false,
        "blocks": block_rows, "tables": table_rows, "columns": column_rows,
        "undeclared_blocks": undeclared, "unresolved_sources": unresolved,
        "limitations": [
            "Only upstream_blocks and pipelark_lineage declarations are used. Source code, databases and query results are not read.",
            "Impact covers this pipeline only. Other pipelines and external consumers of the same tables are not listed.",
            "Impact shows what could be affected, including on a later run. It cannot confirm that data changes."
        ]
    }))
}
