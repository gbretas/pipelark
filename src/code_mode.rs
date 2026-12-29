use crate::{Project, access::Access, control, inventory, storage, studio};
use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
use std::{
    process::Stdio,
    time::{Duration, Instant},
};
use tokio::{io::AsyncWriteExt, process::Command};

pub fn writable() -> bool {
    std::env::var("PIPELARK_MCP_WRITE").as_deref() == Ok("1")
        && (std::env::var_os("PIPELARK_GIT_BRANCH").is_none() || studio::git_write())
}

pub fn tools() -> Value {
    let mut schema = json!({"tools":[
        {"name":"search","description":"Find available fields for execute by keyword, or omit query for all.","annotations":{"readOnlyHint":true},"inputSchema":{"type":"object","properties":{"query":{"type":"string"}},"additionalProperties":false}},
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
    schema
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
            "pipelines: Array<{uuid, verdict, executable_blocks, reason, groups?, edit?, publish?, run?, schedule?}>",
            "history: Array<{pipeline, partition, state, completed, attempts, duration_ms, timestamp_ms, scheduled_minute, revision, block}>. Scheduled minute is the original Unix minute, null or absent for manual or legacy runs. A running event alone does not confirm a live worker.",
            "status: {history_available, runtime, role, version, branch, revision, last_event, history_backend, sync_required, mcp_write, git_write, block_limit_seconds}",
            "plan: null or {pipeline, revision, executor, toolchains, blocks: Array<{uuid, kind, language, extension, upstream, timeout}>}. Supply pipeline to execute.",
        ];
        if writable() {
            fields.push("execute({pipeline,block}) reads {original,revision}. execute({pipeline,block,edit:{original,revision,code}}) saves or pushes to Git. Requires edit and Git publish privileges.");
        }
        return Ok(json!(
            fields
                .iter()
                .filter(|f| f.to_lowercase().contains(&query))
                .collect::<Vec<_>>()
        ));
    }
    ensure!(params["name"] == "execute", "Unknown Code Mode tool");
    if writable() && args.get("block").is_some() {
        ensure!(
            args.as_object().is_some_and(|o| o
                .keys()
                .all(|k| matches!(k.as_str(), "pipeline" | "block" | "edit"))),
            "Use pipeline, block and optional edit only"
        );
        let id = args["pipeline"].as_str().context("Expected pipeline")?;
        let block = args["block"].as_str().context("Expected block")?;
        ensure!(
            access.is_none_or(|a| a.allows(id, "view") && a.allows(id, "edit")),
            "Access denied"
        );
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
        storage::recent(&project.root)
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
