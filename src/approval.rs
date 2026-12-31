// Opt-in human approval for MCP changes. An approval adds a gate and never grants a permission.
use crate::{Project, access::Access, code_mode, history, studio, studio::operations};
use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::BTreeSet,
    env, fs,
    io::{self, IsTerminal, Write},
    time::{SystemTime, UNIX_EPOCH},
};

const TTL: u64 = 15 * 60;
const MAX_PROPOSALS: usize = 20;
const MAX_BYTES: usize = 1024 * 1024;

#[derive(Serialize, Deserialize, Clone, PartialEq)]
struct Proposal {
    id: String,
    action: String,
    // Serialized once with sorted keys, so storage round trips cannot alter numbers.
    args: String,
    created: u64,
    expires: u64,
    approved: bool,
    // Blocks that can repeat current data in a backfill. None when they were not checked.
    #[serde(default)]
    risk_blocks: Option<Vec<String>>,
    // Accepted Git revision those blocks were read from. None for local files and other actions.
    #[serde(default)]
    revision: Option<String>,
    // What a schedule change does to the state it was checked against. Empty for other actions.
    #[serde(default)]
    effects: String,
}

// Any value except 0 enables the gate, so a typo cannot silently disable it.
pub fn enabled() -> bool {
    env::var_os("PIPELARK_MCP_APPROVAL").is_some_and(|v| !v.is_empty() && v != "0")
}

fn now() -> Result<u64> {
    Ok(SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs())
}

fn update<T>(project: &Project, edit: impl FnOnce(&mut Vec<Proposal>) -> Result<T>) -> Result<T> {
    let path = history::history_path(&project.workspace)?.with_extension("approvals.json");
    let dir = path.parent().context("Missing state directory")?;
    let mut builder = fs::DirBuilder::new();
    let mut options = fs::File::options();
    #[cfg(unix)]
    {
        use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
        builder.mode(0o700);
        options.mode(0o600).custom_flags(libc::O_NOFOLLOW);
    }
    builder.recursive(true).create(dir)?;
    // The lock must outlive replacement of the JSON file.
    let lock = options
        .write(true)
        .create(true)
        .truncate(false)
        .open(path.with_extension("lock"))?;
    lock.lock()?;
    let mut items: Vec<Proposal> = if history::private_file_exists(&path)? {
        serde_json::from_slice(&fs::read(&path)?).context("Invalid approval file")?
    } else {
        vec![]
    };
    let time = now()?;
    items.retain(|p| (p.created..p.expires).contains(&time));
    let result = edit(&mut items)?;
    let mut next = tempfile::NamedTempFile::new_in(dir)?;
    next.write_all(&serde_json::to_vec(&items)?)?;
    next.as_file().sync_all()?;
    next.persist(&path)?;
    #[cfg(unix)]
    fs::File::open(dir)?.sync_all()?;
    Ok(result)
}

// Refuse callers who could not run the change, before an operator sees it. Returns false for reads.
fn authorize(action: &str, args: &Value, access: Option<&Access>) -> Result<bool> {
    let permission = match action {
        "runs.active" | "runs.history" | "runs.status" | "schedules.get" | "pipelines.list"
        | "pipelines.check" | "pipelines.plan" | "blocks.impact" | "maintenance.get"
        | "blocks.show" | "connections.list" | "connections.check" | "alerts.get" | "ssh.list" => {
            return Ok(false);
        }
        "runs.start" | "runs.stop" => Some("run"),
        "backfills.get" => return Ok(false),
        // The Studio parser also accepts arrays, so only an object can prove this is a preview.
        "backfills.run" if args["input"].is_object() && args["input"]["confirm"].is_null() => {
            return Ok(false);
        }
        "schedules.set" | "backfills.run" | "backfills.stop" => Some("schedule"),
        "edges.get" => return Ok(false),
        "edges.set" | "blocks.edit" | "blocks.propose" => Some("edit"),
        "pipelines.create" => Some("create"),
        "alerts.set" | "alerts.retry" | "ssh.generate" | "ssh.register" | "maintenance.set"
        | "git.sync" => None,
        _ => bail!("Unknown Studio action"),
    };
    ensure!(
        !crate::auth::enabled(),
        "Native sign-in keeps MCP read-only"
    );
    ensure!(
        !studio::recovery() || action == "schedules.set",
        "Recovery mode allows inspection and schedule pauses only"
    );
    let Some(permission) = permission else {
        ensure!(
            access.is_none() && operations::admin(),
            "Operator access required"
        );
        return Ok(true);
    };
    ensure!(
        match action {
            "blocks.propose" => code_mode::can_propose(),
            _ => !matches!(permission, "edit" | "create") || code_mode::writable(),
        },
        "MCP editing disabled"
    );
    let id = args["pipeline"].as_str().context("Expected pipeline")?;
    ensure!(
        !id.is_empty() && id.chars().all(|c| c.is_alphanumeric() || "_-".contains(c)),
        "Invalid pipeline ID"
    );
    ensure!(
        access.is_none_or(|a| a.allows(id, "view")
            && a.allows(id, permission)
            && (!matches!(action, "backfills.run" | "backfills.stop") || a.allows(id, "run"))),
        "Access denied"
    );
    ensure!(
        action != "backfills.run" || selected_minutes(args).is_some_and(|m| !m.is_empty()),
        "Set input.minutes to the selected minutes from the preview, so the operator can review them"
    );
    Ok(true)
}

/// Returns the pipeline and batch. Refuses extra fields, which would fail only after the approval is spent.
fn stop_target(args: &Value) -> Result<(&str, &str)> {
    let id = args["pipeline"].as_str().context("Expected pipeline")?;
    let batch = args["input"]["batch"]
        .as_str()
        .filter(|batch| !batch.is_empty())
        .context("Set input.batch to a batch ID from backfills.get")?;
    ensure!(
        *args == json!({"action": "backfills.stop", "pipeline": id, "input": {"batch": batch}}),
        "Use only action, pipeline and input.batch to stop a backfill"
    );
    Ok((id, batch))
}

fn minute_line(minute: &Value) -> String {
    let time = minute.as_i64().and_then(local_time);
    format!(
        "  {minute}  {}\n",
        time.as_deref().unwrap_or("unknown time")
    )
}

/// Refuses settings that `schedules.set` would reject as stale, using the same read as `schedules.get`.
/// Returns the effects of the change on that state, for the operator's review.
async fn check_schedule(
    project: &Project,
    runs: &crate::runs::Runs,
    access: Option<&Access>,
    args: &Value,
) -> Result<String> {
    let id = args["pipeline"].as_str().context("Expected pipeline")?;
    let input = &args["input"];
    ensure!(
        *args == json!({"action": "schedules.set", "pipeline": id, "input": input}),
        "Use only action, pipeline and input to change a schedule"
    );
    let parsed: crate::schedule::Schedule = serde_json::from_value(input.clone())
        .map_err(|e| anyhow::anyhow!("Invalid schedule settings: {e}"))?;
    let wanted = json!(parsed);
    ensure!(
        !studio::recovery() || wanted["enabled"] != true,
        "Recovery mode allows schedule pauses only"
    );
    let report = operations::call(
        (project.clone(), runs.clone()),
        access.cloned().map(axum::Extension),
        json!({"action": "schedules.get", "pipeline": id}),
        true,
    )
    .await?;
    let (current, queue) = (&report["settings"], &report["queue"]);
    ensure!(
        wanted["revision"] == current["revision"],
        "Schedule revision is {}, not {}. If this change was already approved, check whether it ran. Otherwise read schedules.get and propose it again",
        current["revision"],
        wanted["revision"]
    );
    let release = &input["acknowledge_minute"];
    ensure!(
        release.is_null() || *release == queue["review_minute"],
        "Minute {release} is not awaiting review. Read schedules.get and review the current scheduled start"
    );
    // Other edits keep the queue, so schedules.set ignores expected_pending for them.
    let set = |value: &Value| -> BTreeSet<String> {
        let items = value.as_array().into_iter().flatten();
        items.map(Value::to_string).collect()
    };
    let changed: Vec<&str> = [
        "enabled",
        "times",
        "days",
        "calendar",
        "parameters",
        "hold_on_failure",
        "schedule_name",
    ]
    .into_iter()
    .filter(|&k| match k {
        "times" | "days" => set(&wanted[k]) != set(&current[k]),
        // Omitting these keeps the saved value.
        "hold_on_failure" => !wanted[k].is_null() && wanted[k] != json!(current[k] == true),
        "schedule_name" => !wanted[k].is_null() && wanted[k] != current[k],
        _ => wanted[k] != current[k],
    })
    .collect();
    let clears = wanted["enabled"] != true
        || changed
            .iter()
            .any(|k| !matches!(*k, "hold_on_failure" | "schedule_name"));
    let check = input["check_now"] == true;
    let gap = &input["review_gap"];
    let quick = check || !gap.is_null();
    ensure!(
        !quick || (changed.is_empty() && release.is_null()),
        "Send check_now or review_gap with the current settings unchanged and without acknowledge_minute"
    );
    let pending = queue["pending"].as_array().map_or(&[][..], Vec::as_slice);
    ensure!(
        !check
            || (!pending.is_empty()
                && !queue["retry_at"].is_null()
                && queue["last_uncertain"].is_null()),
        "No start is waiting for a retry, or another one is in progress or held. Read schedules.get and check queue"
    );
    ensure!(
        gap.is_null() || *gap == queue["coverage_gap"],
        "Interval {gap} is not the current queue.coverage_gap. Read schedules.get and review it again"
    );
    let expected = &input["expected_pending"];
    ensure!(
        expected.is_null() || !(clears || !release.is_null()) || *expected == queue["pending"],
        "Queued starts changed. Read schedules.get, review queue.pending and propose the change again"
    );
    let mut effects = String::new();
    for k in changed {
        if k == "parameters" {
            // Names only. The new values are in the arguments and old ones are not copied to disk.
            let (old, new) = (current[k].as_object(), wanted[k].as_object());
            let names: BTreeSet<&String> = old
                .into_iter()
                .chain(new)
                .flat_map(|map| map.keys())
                .filter(|name| old.and_then(|m| m.get(*name)) != new.and_then(|m| m.get(*name)))
                .collect();
            effects.push_str(&format!("Changes parameters {names:?}\n"));
        } else {
            effects.push_str(&format!(
                "Changes {k} from {} to {}\n",
                current[k], wanted[k]
            ));
        }
    }
    if clears && !pending.is_empty() {
        effects.push_str(&format!("Cancels waiting starts: {}\n", pending.len()));
        effects.extend(pending.iter().map(minute_line));
        if expected.is_null() {
            effects.push_str("Starts that join the queue after this proposal are cancelled too\n");
        }
    }
    if !release.is_null() {
        effects.push_str("Releases this held start without running it again\n");
        effects.push_str(&minute_line(release));
    }
    if check {
        effects.push_str("Retries the oldest waiting start on the next scheduler pass. It runs if its checks pass\n");
        effects.extend(pending.first().map(minute_line));
    }
    if let Some(range) = queue["coverage_gap"].as_array()
        && (clears || !gap.is_null())
    {
        effects
            .push_str("Dismisses the warning for this unchecked interval. Runs nothing for it\n");
        effects.extend(range.iter().map(minute_line));
    }
    if quick {
        effects.push_str("Keeps the settings, waiting starts and schedule revision\n");
    } else if effects.is_empty() {
        effects.push_str(
            "Changes no setting. Advances the schedule revision and retries a postponed start\n",
        );
    }
    Ok(effects)
}

fn selected_minutes(args: &Value) -> Option<BTreeSet<i64>> {
    let minutes = args["input"]["minutes"].as_array()?;
    minutes.iter().map(Value::as_i64).collect()
}

async fn accepted_revision(project: &Project) -> Result<Option<String>> {
    let Ok(branch) = env::var("PIPELARK_GIT_BRANCH") else {
        return Ok(None);
    };
    Ok(Some(crate::source::accepted(&project.root, &branch).await?))
}

/// Refuses a backfill whose risks were read from another revision. Local files have none to compare.
fn check_revision(proposal: &Proposal, current: Option<&str>) -> Result<()> {
    ensure!(
        proposal.action != "backfills.run" || proposal.revision.as_deref() == current,
        "Accepted Git revision changed from {} to {} after the proposal. Preview the backfill again and propose it again",
        proposal.revision.as_deref().unwrap_or("none"),
        current.unwrap_or("none")
    );
    Ok(())
}

fn risk_summary(blocks: Option<&[String]>) -> String {
    match blocks {
        None => "Blocks that can repeat current data: not checked. Compare current_data_blocks in the preview\n".into(),
        Some([]) => "Blocks that can repeat current data: none found by text search\n".into(),
        Some(blocks) => {
            let mut text = format!("Blocks that can repeat current data: {}\n", blocks.len());
            for block in blocks {
                // Quoted, so a line break in a name cannot forge a line of the review.
                text.push_str(&format!("  {block:?}\n"));
            }
            text
        }
    }
}

/// Returns a proposal for the client, or None when the call can continue to its own checks.
/// Spends a matching approval and removes its ID from `args`.
pub async fn gate(
    runs: Option<&crate::runs::Runs>,
    project: &Project,
    access: Option<&Access>,
    action: &str,
    args: &mut Value,
) -> Result<Option<Value>> {
    if !enabled() || !authorize(action, args, access)? {
        return Ok(None);
    }
    let approval = args
        .as_object_mut()
        .context("Expected an arguments object")?
        .remove("approval");
    let payload = args.to_string();
    ensure!(payload.len() <= MAX_BYTES, "Proposal exceeds 1 MB");
    if action == "backfills.stop" {
        let (id, batch) = stop_target(args)?;
        crate::backfill::validate_stop(id, batch)?;
    }
    let effects = if action == "schedules.set" {
        check_schedule(project, runs.context("Missing Studio")?, access, args).await?
    } else {
        String::new()
    };
    let (risk_blocks, revision) = if action == "backfills.run" {
        let id = args["pipeline"].as_str().context("Expected pipeline")?;
        let (blocks, sha) =
            crate::backfill::proposal(project, runs.context("Missing Studio")?, id, &args["input"])
                .await?;
        (Some(blocks), sha)
    } else {
        (None, None)
    };
    if let Some(id) = approval {
        let id = id.as_str().context("Expected a proposal ID")?;
        // Spend it before acting. A crash must not leave a reusable approval.
        update(project, |items| {
            let index = items.iter().position(|p| p.id == id).context(
                "Proposal unknown, expired, rejected or already used. Check whether the change ran before proposing it again.",
            )?;
            ensure!(
                items[index].action == action && items[index].args == payload,
                "Arguments differ from the proposal. Repeat them exactly or propose the new change."
            );
            ensure!(
                items[index].approved,
                "The operator has not approved this proposal"
            );
            check_revision(&items[index], revision.as_deref())?;
            items.remove(index);
            Ok(())
        })?;
        crate::audit::spent(id);
        return Ok(None);
    }
    let mut random = [0_u8; 16];
    getrandom::fill(&mut random)
        .map_err(|e| anyhow::anyhow!("Cannot create a proposal ID: {e}"))?;
    let id = format!("{:032x}", u128::from_be_bytes(random));
    let created = now()?;
    let expires = created + TTL;
    update(project, |items| {
        ensure!(
            items.len() < MAX_PROPOSALS,
            "Too many open proposals. Ask the operator to review them."
        );
        items.push(Proposal {
            id: id.clone(),
            action: action.to_owned(),
            args: payload,
            created,
            expires,
            approved: false,
            risk_blocks,
            revision,
            effects,
        });
        Ok(())
    })?;
    Ok(Some(json!({
        "status": "approval_required",
        "executed": false,
        "proposal": id,
        "expires_at": expires,
        "next": format!("Nothing changed. Ask the operator to review it with: pipelark approve {id}. Never approve it yourself. After they confirm, repeat the same arguments and add approval with this proposal ID."),
    })))
}

// Agents control this text. Escape anything that could hide or rewrite what the operator reads.
fn printable(text: &str) -> String {
    text.chars()
        .map(|c| match c {
            '\n' | '\t' | ' '..='~' => c.to_string(),
            _ => c.escape_unicode().to_string(),
        })
        .collect()
}

fn diff(original: &str, code: &str) -> String {
    let old: Vec<_> = original.split('\n').collect();
    let new: Vec<_> = code.split('\n').collect();
    let head = old.iter().zip(&new).take_while(|(a, b)| a == b).count();
    let tail = old[head..]
        .iter()
        .rev()
        .zip(new[head..].iter().rev())
        .take_while(|(a, b)| a == b)
        .count();
    let mut text = format!("Changes from line {}\n", head + 1);
    for (sign, lines) in [
        ('-', &old[head..old.len() - tail]),
        ('+', &new[head..new.len() - tail]),
    ] {
        for line in lines {
            text.push_str(&format!("{sign} {line}\n"));
        }
    }
    text
}

#[cfg(unix)]
fn local_time(minute: i64) -> Option<String> {
    let stamp = minute.checked_mul(60)? as libc::time_t;
    let mut local = unsafe { std::mem::zeroed::<libc::tm>() };
    let mut text = [0_u8; 64];
    let size = unsafe {
        if libc::localtime_r(&stamp, &mut local).is_null() {
            return None;
        }
        libc::strftime(
            text.as_mut_ptr().cast(),
            text.len(),
            c"%Y-%m-%d %H:%M %z".as_ptr(),
            &local,
        )
    };
    (size > 0).then(|| String::from_utf8_lossy(&text[..size]).into_owned())
}

#[cfg(not(unix))]
fn local_time(_: i64) -> Option<String> {
    None
}

fn review_revision(project: &Project, proposal: &Proposal) -> Result<()> {
    if proposal.action != "backfills.run" {
        return Ok(());
    }
    ensure!(
        proposal.revision.is_none() || env::var_os("PIPELARK_GIT_BRANCH").is_some(),
        "Set PIPELARK_GIT_BRANCH in this terminal as on the server, so the proposed revision can be checked"
    );
    let current = tokio::task::block_in_place(|| {
        tokio::runtime::Handle::current().block_on(accepted_revision(project))
    })?;
    check_revision(proposal, current.as_deref())
}

fn describe(proposal: &Proposal) -> Result<String> {
    let mut args: Value = serde_json::from_str(&proposal.args)?;
    let mut changes = String::new();
    for path in ["/edit", "/input/edit"] {
        if let Some(edit) = args.pointer_mut(path)
            && let (Some(original), Some(code)) = (edit["original"].as_str(), edit["code"].as_str())
        {
            changes.push_str(&diff(original, code));
            edit["original"] = json!("(compared below)");
            edit["code"] = json!("(compared below)");
        }
    }
    if proposal.action == "backfills.run"
        && let Some(minutes) = selected_minutes(&args)
    {
        for minute in &minutes {
            changes.push_str(&minute_line(&json!(minute)));
        }
        changes.push_str(&format!(
            "Backfill {} scheduled minutes, one run each, oldest first\n",
            minutes.len()
        ));
        changes.push_str(&risk_summary(proposal.risk_blocks.as_deref()));
        args["input"]["minutes"] = json!("(listed below)");
    }
    changes.push_str(&proposal.effects);
    Ok(printable(&format!("{args:#}\n{changes}")))
}

pub fn list(project: &Project) -> Result<()> {
    let items = update(project, |items| Ok(items.clone()))?;
    if items.is_empty() {
        println!("No open proposals");
    }
    let time = now()?;
    for p in items {
        let args: Value = serde_json::from_str(&p.args)?;
        println!(
            "{}  {}  {} {}  expires in {}s",
            p.id,
            if p.approved { "approved" } else { "pending" },
            p.action,
            printable(args["pipeline"].as_str().unwrap_or("-")),
            p.expires.saturating_sub(time)
        );
    }
    Ok(())
}

pub fn approve(project: &Project, id: &str) -> Result<()> {
    ensure!(
        io::stdin().is_terminal() && io::stdout().is_terminal(),
        "Approve from an interactive terminal"
    );
    let shown = update(project, |items| {
        let proposal = items.iter().find(|p| p.id == id);
        proposal
            .cloned()
            .context("Proposal unknown, expired, rejected or already used")
    })?;
    ensure!(!shown.approved, "Proposal already approved");
    review_revision(project, &shown)?;
    println!("{}", describe(&shown)?);
    println!(
        "Action   {}\nProject  {}\nExpires  in {}s",
        shown.action,
        project.workspace.display(),
        shown.expires.saturating_sub(now()?)
    );
    if shown.action == "backfills.run" {
        println!(
            "Revision {}",
            shown.revision.as_deref().unwrap_or("local files")
        );
    }
    print!("Type approve to allow this exact change once: ");
    io::stdout().flush()?;
    let mut answer = String::new();
    io::stdin().read_line(&mut answer)?;
    ensure!(answer.trim() == "approve", "Not approved");
    // The review can stay open for minutes, so check again before recording the answer.
    review_revision(project, &shown)?;
    update(project, |items| {
        let proposal = items.iter_mut().find(|p| **p == shown);
        proposal
            .context("Proposal changed or expired during review")?
            .approved = true;
        Ok(())
    })?;
    println!("Approved. The agent can now submit this change once.");
    Ok(())
}

/// Discards a proposal, including an approved one that has not been used.
pub fn reject(project: &Project, id: &str) -> Result<()> {
    update(project, |items| {
        let index = items.iter().position(|p| p.id == id);
        items.remove(index.context("Proposal unknown, expired, rejected or already used")?);
        Ok(())
    })?;
    println!("Rejected");
    Ok(())
}
