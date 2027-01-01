use crate::studio::operations;
use crate::{Project, access::Access, approval, control, inventory, studio};
use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
use std::{
    process::Stdio,
    time::{Duration, Instant},
};
use tokio::{io::AsyncWriteExt, process::Command};

pub fn writable() -> bool {
    !studio::recovery()
        && std::env::var("PIPELARK_MCP_WRITE").as_deref() == Ok("1")
        && (std::env::var_os("PIPELARK_GIT_BRANCH").is_none() || studio::git_write())
}

pub fn can_propose() -> bool {
    crate::branch::enabled() && std::env::var("PIPELARK_MCP_WRITE").as_deref() == Ok("1")
}

pub fn tools(studio: bool, access: Option<&Access>) -> Value {
    let mut schema = json!({"tools":[
        {"name":"search","description":"Find fields, actions and failure diagnosis for execute. Returns entries matching the most query words, or all without a query.","annotations":{"readOnlyHint":true},"inputSchema":{"type":"object","properties":{"query":{"type":"string"}},"additionalProperties":false}},
        {"name":"execute","description":"Run a synchronous JavaScript expression against visible pipelines, history, status and optional plan. Example: history.filter(e => e.state === 'failed'). No I/O or mutations of the project.","annotations":{"readOnlyHint":true},"inputSchema":{"type":"object","properties":{"code":{"type":"string","maxLength":8192},"pipeline":{"type":"string","description":"Load this pipeline's plan"}},"required":["code"],"additionalProperties":false}}
    ]});
    if writable() {
        let tool = &mut schema["tools"][1];
        tool["description"] = json!(
            "Evaluate read-only JavaScript with code, or send pipeline and block to read source. Include edit to save that block and publish it to origin in Git mode. Never combine code with block."
        );
        tool["annotations"] =
            json!({"readOnlyHint":false,"destructiveHint":true,"openWorldHint":true});
        let input = &mut tool["inputSchema"];
        input.as_object_mut().unwrap().remove("required");
        input["oneOf"] = json!([{"required":["code"]},{"required":["pipeline","block"]}]);
        input["properties"]["block"] = json!({"type":"string"});
        input["properties"]["edit"] = json!({"type":"object","additionalProperties":false,"required":["original","code","revision"],"properties":{"code":{"type":"string"},"original":{"type":"string"},"revision":{"type":["string","null"]}}});
    }
    if studio && operations::operate() {
        let tool = &mut schema["tools"][1];
        tool["description"] = json!(if studio::recovery() {
            "Recovery mode. Inspect restored state or pause an enabled schedule. Pausing cancels queued starts. Use search for parameters."
        } else {
            "Evaluate a read-only JS expression, or submit one structured Studio action. Use search for parameters and permissions. Actions can start real workloads. Do not combine action with code or block."
        });
        tool["annotations"] =
            json!({"readOnlyHint":false,"destructiveHint":true,"openWorldHint":true});
        let input = &mut tool["inputSchema"];
        input.as_object_mut().unwrap().remove("required");
        let mut variants = vec![json!({"required":["code"]}), json!({"required":["action"]})];
        if writable() {
            variants.push(json!({"required":["pipeline","block"]}));
        }
        input["oneOf"] = json!(variants);
        input["properties"]["action"] = json!({"type":"string","enum":actions(access).iter().map(|a|a.split_whitespace().next().unwrap()).collect::<Vec<_>>()});
        for field in ["parameters", "input"] {
            input["properties"][field] = json!({"type":"object"});
        }
        input["properties"]["alias"] = json!({"type":"string"});
        input["properties"]["partition"] = json!({"type":"string"});
        input["properties"]["revision"] = json!({"type":["string","null"]});
    }
    let input = &mut schema["tools"][1]["inputSchema"];
    input.as_object_mut().unwrap().remove("required");
    if input.get("oneOf").is_none() {
        input["oneOf"] = json!([{"required":["code"]}]);
    }
    input["oneOf"]
        .as_array_mut()
        .unwrap()
        .push(json!({"required":["pipeline","report"]}));
    input["properties"]["report"] = json!({"type":"string","enum":["dry-run","inspector","revisions","lineage","costs"],"description":"Read a report for pipeline without running it. Never combine with code, block or action."});
    input["properties"]["hourly_rate"] =
        json!({"type":"number","minimum":0,"description":"Optional, for inspector and costs only"});
    if writable() {
        input["properties"]["at"] = json!({"type":"string"});
    }
    if approval::enabled() && (writable() || studio && operations::operate()) {
        input["properties"]["approval"] = json!({"type":"string","description":"Proposal ID the operator approved. Repeat every other argument exactly."});
        let tool = &mut schema["tools"][1];
        tool["description"] = json!(format!(
            "{} Changes return a proposal for an operator to approve and do not run until you repeat the call with approval.",
            tool["description"].as_str().unwrap_or_default()
        ));
    }
    schema
}

fn actions(access: Option<&Access>) -> Vec<&'static str> {
    if studio::recovery() {
        return vec![
            "runs.active lists live jobs on this controller",
            "runs.history lists the latest 50 events. Supply pipeline and optionally input {scheduled_minute: integer} to filter retained history before limiting results",
            "runs.status requires pipeline",
            "pipelines.list returns visible pipelines and permissions",
            "blocks.impact requires pipeline and input {block}. Lists visible downstream dependencies without running code.",
            "maintenance.get reports held starts for this workspace",
            "pipelines.plan requires pipeline",
            "schedules.get requires pipeline, returns settings and queue. queue.last_rejection_reason explains a skipped start, if present. queue.preflight_error is null or why the last start failed before running. queue.retry_at is null or the earliest retry in Unix seconds, but recovery mode does not start queued runs.",
            "schedules.set requires pipeline and input. Recovery mode only allows pausing an enabled schedule with unchanged settings except enabled=false. Pausing cancels queued starts. Send expected_pending from queue.pending to reject stale cancellations. Starts due since the last scan are also cancelled.",
        ];
    }
    let mut fields = vec![
        "runs.active lists live jobs, progress, stage_ms, stalled and can_stop",
        "runs.history lists the latest 50 events. Supply pipeline and optionally input {scheduled_minute: integer} to filter retained history before limiting results",
        "runs.status requires pipeline",
        "edges.get requires pipeline and returns dependencies, revision and version",
        "backfills.stop requires pipeline and input {batch}. Stops after the current run.",
        "backfills.get requires pipeline and returns recent batches. retry_reason explains a wait. retry_at is Unix seconds or null when waiting for capacity. stop_requested is true while a running batch waits to stop after its current run. Do not send backfills.stop again.",
        "backfills.run requires pipeline and input {from,to,minutes?,confirm?,accept_current_data?}. Preview first. Confirmation can write externally.",
        "runs.start requires pipeline, optional parameters object and revision (required full SHA in Git mode). Returns partition. Can write external data.",
        "runs.stop requires pipeline and exact partition, does not undo writes",
        "schedules.get requires pipeline, returns settings and queue. queue.last_rejection_reason explains a skipped start, if present. queue.preflight_error is null or why the last start failed before running. The minute stays queued for up to 24 hours. queue.retry_at is null or the earliest automatic retry in Unix seconds.",
        "To retry a worker check or mark a gap reviewed, pass unchanged settings plus check_now:true or review_gap:queue.coverage_gap. A queued run can start immediately. schedules.set requires pipeline and input containing settings from schedules.get with revision, enabled, days, times and parameters. For weekdays use days [0..6] (Sunday 0) and omit calendar. For calendar schedules use days [] and calendar {kind:monthly,day:1..31}, {kind:last_day} or {kind:interval,every:1..65535,start:YYYY-MM-DD} in controller time. Send expected_pending from queue.pending to reject stale cancellations or hold releases. Optional schedule_name labels scheduled runs in history (up to 96 characters, empty string clears it). Optional hold_on_failure=true requires review after a scheduled failure or cancellation. A disconnected worker can still write after lock expiry. Never automatically release a hold. After an operator confirms the previous writer and database sessions cannot commit and reconciles the destination, include acknowledge_minute equal to queue.review_minute to release a held schedule without retrying the interrupted start",
        "pipelines.list returns visible pipelines and permissions",
        "blocks.impact requires pipeline and input {block}. Lists visible downstream dependencies without running code.",
        "maintenance.get reports held starts for this workspace",
        "pipelines.plan requires pipeline",
        "pipelines.check validates local sources offline",
    ];
    if writable() {
        fields.extend([
            "pipelines.create requires pipeline and optional input {language,connection}",
            "edges.set requires pipeline and input {version,upstream} for a local project",

            "blocks.edit requires pipeline and input {block,edit:{original,code,revision}}. If published is set and synced is false, the push succeeded. Check runs.status and sync before starting. Do not publish the edit again.",
        ]);
    }
    if writable() || can_propose() {
        fields.push("blocks.show requires pipeline and input {block}");
    }
    if can_propose() {
        fields.push("blocks.propose requires pipeline and input {block,edit:{original,code,revision}}. Pushes a separate review branch. Open pull_request to request review.");
    }
    if access.is_none() && operations::admin() {
        fields.push("readiness.get inspects controller configuration without contacting services. Send only action.");
        fields.push("maintenance.set requires input {enabled:boolean}. Holds new starts across the workspace.");
        fields.extend(["connections.list lists aliases on this controller without connection strings",
        "connections.check requires alias to open one connection for SELECT 1 on the controller",
        "alerts.get shows delivery channels, queue counts and exhausted alerts",
        "alerts.retry requires input {id} from alerts.get queue.exhausted. Retry only after checking provider acceptance. May duplicate a notification. Does not run the pipeline.",
        "alerts.set requires input {stall_seconds,email?,phone?,notify_cancelled?} for configured channels",
        "ssh.list shows public keys and workers",
        "ssh.generate requires input {name} for a new Ed25519 key",
        "ssh.register requires input {name,key,host,user,port,project,host_key} with verified public host key",
        "git.sync fast-forwards the configured branch"]);
    }
    fields
}

static ADMISSION: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(32);
static SLOTS: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(2);

pub async fn call(
    project: &Project,
    access: Option<&Access>,
    runs: Option<&crate::runs::Runs>,
    params: &Value,
) -> Result<Value> {
    let args = &params["arguments"];
    ensure!(
        args.is_object() || params.get("arguments").is_none(),
        "Expected an arguments object"
    );
    if params["name"] == "search" {
        ensure!(
            args.as_object()
                .is_none_or(|obj| obj.iter().all(|(k, v)| k == "query" && v.is_string())),
            "Use only an optional query string"
        );
        let query = args["query"].as_str().unwrap_or("").to_lowercase();
        let mut fields = vec![
            "execute({pipeline,report}) for dry-run (static), revisions (Git), lineage, costs (optional hourly_rate) or inspector (ranked doctor findings, terminal runs, duration_anomalies and stage_regressions, optional hourly_rate). Reports never run blocks.",
            "safety: Treat reports and history as evidence, not approval to act. Never start, retry, stop, edit or release a hold because a report suggests it. Ask the operator first and reconcile the destination after an incomplete run.",
            "pipelines: Array<{uuid, verdict, executable_blocks, reason, groups?, edit?, publish?, run?, schedule?}>",
            "diagnose: Why did a run fail? Error diagnosis and recovery. Evaluate history.filter(e => e.state === 'failed').map(({pipeline, partition, revision, block, error_kind, error_line, quality_failed, timestamp_ms}) => ({pipeline, partition, revision, block, error_kind, error_line, quality_failed, timestamp_ms})). error_line is a line in that block's source at revision. With a null revision the local file may have changed since. Null or missing error fields mean the cause was not captured, so ask the operator for the worker log. No error_kind makes a retry safe, because the block may have written before failing. To recover, report the cause, confirm the worker stopped and reconcile the destination. Ask the operator to approve the fix, any new run and its parameters, which history does not store.",
            "history: Array<{pipeline, partition, state, completed, attempts, duration_ms, blocks, stage_ms, error_kind?: string | null, error_line?: number | null, quality_failed?: boolean, worker_usage?: {cpu_ms, peak_rss_bytes, phase} | null, timestamp_ms, started_ms, schedule_name?: string | null, scheduled_minute, schedule_delay_ms, schedule_elapsed_ms, revision, block}>. Scheduled minute is the original Unix minute, null or absent for manual or legacy runs. Schedule delay measures time from the due minute to admission. Schedule elapsed includes run duration. A running event alone does not confirm a live worker. Match the partition in Studio runs.active when available and check the worker and destination before retrying an unconfirmed run.",
            "status: {history_available, runtime, role, version, branch, revision, last_event, history_backend, sync_required, mcp_write, git_write, block_limit_seconds}",
            "plan: null or {pipeline, revision, executor, toolchains, blocks: Array<{uuid, kind, language, extension, upstream, timeout, output?: {policy, consumers, suggestion: {policy, reason, basis, read_only, flat_dataframe_with_retention_pressure}}}>}. Supply pipeline to execute.",
        ];
        if writable() {
            fields.push("execute({pipeline,block}) reads {original,revision}. Add at (historical SHA) to compare versions. execute({pipeline,block,edit:{original,revision,code}}) saves or pushes to Git. Requires edit and Git publish privileges.");
            fields.push("diagnose source: In Git mode, execute({pipeline,block,at:revision}) with values from the failed event returns code as it ran. Find error_line there, then compare it with original, the current source, before proposing a fix.");
        }
        if runs.is_some() && operations::operate() {
            fields.push("action: execute({action, pipeline?, input?, parameters?, revision?, partition?}) separately from JavaScript");
            fields.extend(actions(access));
        }
        if approval::enabled() {
            fields.push("approval: Changes return {status:'approval_required', proposal, expires_at} and do not run. Ask the operator to review the proposal in the CLI. Then repeat the same arguments plus approval: proposal. Each approval works once. Reads need no approval.");
        }
        let score = |field: &str| {
            let field = field.to_lowercase();
            query
                .split_whitespace()
                .filter(|word| field.contains(word))
                .count()
        };
        let best = fields.iter().map(|f| score(f)).max().unwrap_or(0);
        fields.retain(|f| score(f) == best && (best > 0 || query.trim().is_empty()));
        return Ok(json!(fields));
    }
    ensure!(params["name"] == "execute", "Unknown Code Mode tool");
    if let Some(report) = args.get("report") {
        ensure!(
            args.as_object()
                .unwrap()
                .keys()
                .all(|k| matches!(k.as_str(), "pipeline" | "report" | "hourly_rate")),
            "Report cannot be combined with other operations"
        );
        let rate = args
            .get("hourly_rate")
            .map(|v| v.as_f64().context("Expected hourly rate"))
            .transpose()?;
        let _permit = ADMISSION.try_acquire().context("Code Mode queue full")?;
        return crate::reports::read(
            project,
            args["pipeline"].as_str().context("Expected pipeline")?,
            report.as_str().context("Expected report")?,
            access,
            crate::reports::Options {
                hourly_rate: rate,
                ..Default::default()
            },
        )
        .await;
    }
    if args.get("action").is_some() {
        ensure!(operations::operate(), "Studio operations are disabled");
        let runs = runs.context("Connect to Pipe Studio over HTTP for live actions")?;
        let mut args = args.clone();
        let action = args["action"]
            .as_str()
            .context("Expected an action name")?
            .to_owned();
        if action == "readiness.get" {
            ensure!(
                !studio::recovery() && access.is_none() && operations::admin(),
                "Operator access required"
            );
            ensure!(
                args.as_object().is_some_and(|obj| obj.len() == 1),
                "readiness.get accepts only action"
            );
            return Ok(crate::readiness::report());
        }
        if let Some(proposal) =
            approval::gate(Some(runs), project, access, &action, &mut args).await?
        {
            return Ok(proposal);
        }
        return operations::call(
            (project.clone(), runs.clone()),
            access.cloned().map(axum::Extension),
            args,
            true,
        )
        .await;
    }
    if writable() && args.get("block").is_some() {
        let gated = approval::enabled() && args.get("edit").is_some();
        ensure!(
            args.as_object()
                .is_some_and(|o| o.keys().all(|k| match k.as_str() {
                    "pipeline" | "block" | "edit" | "at" => true,
                    "approval" => gated,
                    _ => false,
                })),
            "Use pipeline, block and optional edit only"
        );
        let id = args["pipeline"].as_str().context("Expected pipeline")?;
        let block = args["block"].as_str().context("Expected block")?;
        ensure!(
            access.is_none_or(|a| a.allows(id, "view") && a.allows(id, "edit")),
            "Access denied"
        );
        if let Some(at) = args.get("at") {
            ensure!(args.get("edit").is_none(), "Compare before editing");
            return crate::source::block_at(
                project,
                id,
                block,
                at.as_str().context("Expected historical SHA")?,
            )
            .await;
        }
        let Some(edit) = args.get("edit") else {
            return studio::read_source(project, id, block).await;
        };
        ensure!(
            edit.get("revision").is_some(),
            "Supply the revision returned by the block read"
        );
        let edit =
            serde_json::from_value(edit.clone()).context("Expected original, revision and code")?;
        let _permit = runs
            .map(|r| r.edit())
            .transpose()
            .context("A run or edit is active")?;
        if let Some(proposal) =
            approval::gate(runs, project, access, "blocks.edit", &mut args.clone()).await?
        {
            return Ok(proposal);
        }
        return studio::save(project, id, block, edit, access).await;
    }
    ensure!(
        args.as_object().is_some_and(|obj| obj
            .keys()
            .all(|k| matches!(k.as_str(), "code" | "pipeline"))),
        "Expected code and optional pipeline"
    );
    let code = args["code"].as_str().context("Expected an expression")?;
    ensure!(
        !code.is_empty() && code.len() <= 8192,
        "Expected 1 to 8192 bytes"
    );
    let pipeline = args
        .get("pipeline")
        .map(|v| {
            v.as_str()
                .filter(|s| !s.is_empty())
                .context("Expected a pipeline ID")
        })
        .transpose()?;
    if let Some(id) = pipeline {
        ensure!(access.is_none_or(|a| a.allows(id, "view")), "Access denied");
    }
    let _admission = ADMISSION.try_acquire().context("Code Mode queue full")?;
    let _slot = tokio::time::timeout(Duration::from_secs(2), SLOTS.acquire())
        .await
        .context("Code Mode queue timed out")??;
    let root = project.root.clone();
    let native = project.runtime == "native";
    let (report, events) = tokio::join!(
        tokio::task::spawn_blocking(move || inventory::inventory(&root, native)),
        studio::visible_history(project, access)
    );
    let mut report = report??;
    let mut events = events.ok();
    if let Some(a) = access {
        studio::scope(&mut report, a);
        if let Some(history) = &mut events {
            studio::scope(history, a);
        }
    }
    let status = control::status(project, events.as_ref()).await;
    let history = events
        .map(|mut h| h["events"].take())
        .unwrap_or_else(|| json!([]));
    let mut data = json!({"plan":null,"history":history,"status":status});
    data["pipelines"] = report["pipelines"].take();
    if let Some(id) = pipeline {
        data["plan"] = control::call(project, "plan", json!({"pipeline":id})).await?;
    }
    let payload = serde_json::to_vec(&(code, data))?;
    ensure!(
        payload.len() <= 2_000_000,
        "Workspace snapshot exceeds 2 MB"
    );
    let work = async {
        let mut child = Command::new(std::env::current_exe()?)
            .arg("__expression")
            .env_clear()
            .current_dir("/")
            .kill_on_drop(true)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()?;
        let mut input = child.stdin.take().context("Missing evaluator input")?;
        input.write_all(&payload).await?;
        drop(input);
        let out = child.wait_with_output().await?;
        ensure!(
            out.status.success(),
            "Invalid JavaScript expression or resource limit exceeded"
        );
        Ok::<Value, anyhow::Error>(serde_json::from_slice(&out.stdout)?)
    };
    tokio::time::timeout(Duration::from_secs(2), work)
        .await
        .context("Expression timed out")?
}

pub fn evaluate() -> Result<()> {
    let (code, data): (String, Value) = serde_json::from_reader(std::io::stdin())?;
    let rt = rquickjs::Runtime::new()?;
    rt.set_memory_limit(16 * 1024 * 1024);
    rt.set_max_stack_size(256 * 1024);
    let start = Instant::now();
    rt.set_interrupt_handler(Some(Box::new(move || {
        start.elapsed() > Duration::from_millis(300)
    })));
    let ctx = rquickjs::Context::full(&rt)?;
    let result=ctx.with(|ctx|{
        ctx.globals().set("snapshot",data.to_string())?;
        ctx.eval::<String,_>(format!("'use strict'; const {{pipelines,history,status,plan}} = JSON.parse(snapshot); JSON.stringify((\n{code}\n))"))
    })?;
    ensure!(result.len() <= 65536, "Result too large");
    println!("{result}");
    Ok(())
}
