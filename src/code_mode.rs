use crate::{Project, access::Access, control, studio};
use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
use std::{
    process::Stdio,
    time::{Duration, Instant},
};
use tokio::{io::AsyncWriteExt, process::Command};

pub fn tools() -> Value {
    json!({"tools":[
        {"name":"search","description":"Find available fields for execute by keyword, or omit query for all.","annotations":{"readOnlyHint":true},"inputSchema":{"type":"object","properties":{"query":{"type":"string"}},"additionalProperties":false}},
        {"name":"execute","description":"Run a synchronous JavaScript expression against visible pipelines, history, status and optional plan. Example: history.filter(e => e.state === 'failed'). No I/O or mutations of the project.","annotations":{"readOnlyHint":true},"inputSchema":{"type":"object","properties":{"code":{"type":"string","maxLength":8192},"pipeline":{"type":"string","description":"Load this pipeline's plan"}},"required":["code"],"additionalProperties":false}}
    ]})
}

static SLOTS: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(2);

pub async fn call(project: &Project, access: Option<&Access>, params: &Value) -> Result<Value> {
    let args = &params["arguments"];
    if params["name"] == "search" {
        let query = args["query"].as_str().unwrap_or("").to_lowercase();
        let fields = [
            "pipelines: Array<{uuid, verdict, executable_blocks, reason, groups?}>",
            "history: Array<{pipeline, partition, state, completed, attempts, duration_ms, timestamp_ms, revision, block}>. Recent run events including failed and completed.",
            "status: {runtime, version, branch, revision, last_event, history_backend, sync_required}",
            "plan: null or {pipeline, revision, executor, toolchains, blocks: Array<{uuid, kind, language, extension, upstream, timeout}>}. Supply pipeline to execute.",
        ];
        return Ok(json!(
            fields
                .iter()
                .filter(|f| f.to_lowercase().contains(&query))
                .collect::<Vec<_>>()
        ));
    }
    ensure!(params["name"] == "execute", "Unknown Code Mode tool");
    let _slot = SLOTS.try_acquire().context("Code Mode busy")?;
    let code = args["code"].as_str().context("Expected an expression")?;
    ensure!(
        !code.is_empty() && code.len() <= 8192,
        "Expected 1 to 8192 bytes"
    );
    let mut data = json!({"plan":null});
    for name in ["inspect", "history", "status", "plan"] {
        if name == "plan" {
            if args.get("pipeline").is_none() {
                continue;
            }
            let id = args["pipeline"]
                .as_str()
                .context("Expected a pipeline ID")?;
            ensure!(access.is_none_or(|a| a.allows(id, "view")), "Access denied");
        }
        let mut row = control::call(project, name, json!({"pipeline":args["pipeline"]})).await?;
        if let Some(a) = access {
            studio::scope(&mut row, a);
        }
        match name {
            "inspect" => data["pipelines"] = row["pipelines"].take(),
            "history" => data["history"] = row["events"].take(),
            "status" => {
                row["mcp_write"] = json!(false);
                data[name] = row;
            }
            _ => data[name] = row,
        }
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
