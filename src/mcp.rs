use crate::{Project, access::Access, control};
use axum::{
    Json,
    extract::State,
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
};
use serde_json::{Value, json};
use tokio::io::{self, AsyncBufReadExt, AsyncWriteExt, BufReader};

const TOOLS: [(&str, &str); 7] = [
    (
        "configure",
        "Select the runtime and optionally tighten block timeout for this MCP session. Requires PIPELARK_MCP_WRITE=1.",
    ),
    (
        "inspect",
        "List project pipelines and check planner compatibility.",
    ),
    (
        "plan",
        "Show block dependencies and execution order without running code.",
    ),
    (
        "status",
        "Read the runtime, Git revision, sync requirements and MCP write access.",
    ),
    ("history", "Read recent pipeline runs."),
    (
        "run",
        "Execute project code. Blocks may write to external systems. Requires PIPELARK_MCP_WRITE=1.",
    ),
    (
        "sync",
        "Fetch and fast-forward the configured Git branch. Changes local code. Requires PIPELARK_MCP_WRITE=1.",
    ),
];

fn writes(name: &str) -> bool {
    matches!(name, "run" | "sync" | "configure")
}

fn definition((name, description): (&str, &str)) -> Value {
    let mut schema = json!({"type": "object", "properties": {}, "additionalProperties": false});
    if matches!(name, "plan" | "run") {
        schema["properties"]["pipeline"] = json!({"type": "string", "minLength": 1});
        schema["required"] = json!(["pipeline"]);
    }
    if name == "run" {
        schema["properties"]["variables"] = json!({
            "type": "object", "description": "Non-secret overrides for this run only."
        });
    }
    if name == "configure" {
        schema["properties"] = json!({"runtime":{"type":"string","enum":["native","mage"]},
            "block_limit_seconds":{"type":"integer","minimum":1,"maximum":86400}});
        schema["minProperties"] = json!(1);
    }
    let write = writes(name);
    json!({
        "name": name,
        "description": description,
        "inputSchema": schema,
        "annotations": {
            "readOnlyHint": !write,
            "destructiveHint": write,
            "idempotentHint": !write,
            "openWorldHint": write
        }
    })
}

fn tool_error(message: &str) -> Value {
    json!({"content": [{"type": "text", "text": message}], "isError": true})
}

async fn call(
    access: Option<&Access>,
    studio: bool,
    project: &mut Project,
    params: &Value,
) -> Result<Value, &'static str> {
    let name = params["name"].as_str().ok_or("Expected a tool name")?;
    if !TOOLS.iter().any(|(tool, _)| *tool == name) {
        return Err("Unknown tool");
    }
    let args = params
        .get("arguments")
        .cloned()
        .unwrap_or_else(|| json!({}));
    let fields = args.as_object().ok_or("Expected an arguments object")?;
    let needs_pipeline = matches!(name, "plan" | "run");
    if fields.keys().any(|key| match key.as_str() {
        "pipeline" => !needs_pipeline,
        "variables" => name != "run",
        "runtime" | "block_limit_seconds" => name != "configure",
        _ => true,
    }) {
        return Ok(tool_error("Unexpected tool argument"));
    }
    if needs_pipeline
        && args["pipeline"]
            .as_str()
            .is_none_or(|s| s.trim().is_empty())
    {
        return Ok(tool_error("Expected a non-empty pipeline string"));
    }
    if args.get("variables").is_some_and(|v| !v.is_object()) {
        return Ok(tool_error("Expected variables to be an object"));
    }
    if writes(name) && std::env::var("PIPELARK_MCP_WRITE").as_deref() != Ok("1") {
        return Ok(tool_error(
            "Write tools are disabled. Start the server with PIPELARK_MCP_WRITE=1 to enable them.",
        ));
    }
    if name == "configure" {
        if fields.is_empty()
            || fields
                .get("runtime")
                .is_some_and(|v| !matches!(v.as_str(), Some("mage" | "native")))
        {
            return Ok(tool_error(
                "Specify native or mage, or a positive block limit",
            ));
        }
        if let Some(value) = fields.get("block_limit_seconds") {
            let Some(n @ 1..=86400) = value.as_u64() else {
                return Ok(tool_error("Expected 1 to 86400 seconds"));
            };
            if project
                .block_limit
                .is_some_and(|limit| limit > 0 && n > u64::from(limit))
            {
                return Ok(tool_error(
                    "The block limit cannot be increased in this session",
                ));
            }
            project.block_limit = Some(n as u32);
        }
        if let Some(runtime) = args["runtime"].as_str() {
            project.runtime = runtime.into();
        }
    }
    if let Some(a) = access
        && name == "plan"
        && !a.allows(args["pipeline"].as_str().unwrap_or_default(), "view")
    {
        return Ok(tool_error("Access denied"));
    }
    let operation = if name == "configure" { "status" } else { name };
    match control::call(project, operation, args).await {
        Ok(mut data) => {
            if let Some(a) = access {
                crate::studio::scope(&mut data, a);
            }
            if studio && name == "status" {
                data["mcp_write"] = json!(false);
            }
            let mut result = json!({
                "content": [{"type": "text", "text": data.to_string()}],
                "isError": false
            });
            if data.is_object() {
                result["structuredContent"] = data;
            }
            Ok(result)
        }
        Err(error) => Ok(tool_error(&error.to_string())),
    }
}

fn error(id: &Value, code: i32, message: &str) -> Value {
    json!({"jsonrpc": "2.0", "id": id, "error": {"code": code, "message": message}})
}

enum Transport {
    Stdio { initialized: bool, code: bool },
    Studio(Option<Access>),
    Code(Option<Access>),
}

async fn respond(project: &mut Project, transport: &mut Transport, line: &str) -> Option<Value> {
    let Ok(request) = serde_json::from_str::<Value>(line) else {
        return Some(error(&Value::Null, -32700, "Parse error"));
    };
    let studio = !matches!(transport, Transport::Stdio { .. });
    let code = matches!(
        transport,
        Transport::Code(_) | Transport::Stdio { code: true, .. }
    );
    let access = match &*transport {
        Transport::Studio(a) | Transport::Code(a) => a.as_ref(),
        _ => None,
    };
    if request["jsonrpc"] != "2.0" || !request["method"].is_string() {
        return Some(error(&Value::Null, -32600, "Invalid request"));
    }
    // Notifications have no ID and must never dispatch a tool.
    let id = request.get("id")?;
    if !id.is_string() && !id.is_i64() && !id.is_u64() {
        return Some(error(&Value::Null, -32600, "Invalid request ID"));
    }
    if request.get("params").is_some_and(|p| !p.is_object()) {
        return Some(error(id, -32602, "Expected a params object"));
    }
    let params = &request["params"];
    let result = match request["method"].as_str()? {
        "ping" => json!({}),
        "initialize" => {
            let Some(version) = params["protocolVersion"].as_str() else {
                return Some(error(id, -32602, "Expected a protocolVersion string"));
            };
            let version = match version {
                "2024-11-05" if !studio => version,
                "2025-03-26" | "2025-06-18" => version,
                _ => "2025-11-25",
            };
            if let Transport::Stdio { initialized, .. } = transport {
                *initialized = true;
            }
            json!({
                "protocolVersion": version,
                "capabilities": {"tools": {"listChanged": false}},
                "serverInfo": {"name": "pipelark", "version": env!("CARGO_PKG_VERSION")}
            })
        }
        _ if matches!(
            transport,
            Transport::Stdio {
                initialized: false,
                ..
            }
        ) =>
        {
            return Some(error(id, -32002, "Server not initialized"));
        }
        "tools/list" if code => crate::code_mode::tools(),
        "tools/call" if code => match crate::code_mode::call(project, access, params).await {
            Ok(value) => json!({"content":[{"type":"text","text":value.to_string()}]}),
            Err(e) => tool_error(&e.to_string()),
        },
        "tools/list" => {
            json!({"tools": TOOLS.into_iter().filter(|(name,_)| !studio || !writes(name)).map(definition).collect::<Vec<_>>()})
        }
        "tools/call" if studio && params["name"].as_str().is_some_and(writes) => {
            return Some(error(id, -32602, "Studio MCP is read-only"));
        }
        "tools/call" => match call(access, studio, project, params).await {
            Ok(result) => result,
            Err(message) => return Some(error(id, -32602, message)),
        },
        _ => return Some(error(id, -32601, "Method not found")),
    };
    Some(json!({"jsonrpc": "2.0", "id": id, "result": result}))
}

pub async fn serve(mut project: Project) -> anyhow::Result<()> {
    let mut input = BufReader::new(io::stdin()).lines();
    let mut output = io::stdout();
    let code = match std::env::var("PIPELARK_MCP_MODE").as_deref() {
        Ok("code") | Err(std::env::VarError::NotPresent) => true,
        Ok("tools") => false,
        _ => anyhow::bail!("PIPELARK_MCP_MODE must be code or tools"),
    };
    let mut transport = Transport::Stdio {
        initialized: false,
        code,
    };
    while let Some(line) = input.next_line().await? {
        if let Some(response) = respond(&mut project, &mut transport, &line).await {
            output.write_all(format!("{response}\n").as_bytes()).await?;
            output.flush().await?;
        }
    }
    Ok(())
}

// Stateless Streamable HTTP. The Studio listener supplies the project and origin checks.
pub async fn http(
    State((mut project, _)): State<(Project, crate::runs::Runs)>,
    access: Option<axum::Extension<Access>>,
    uri: axum::http::Uri,
    headers: HeaderMap,
    body: String,
) -> Response {
    if !headers
        .get("content-type")
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| {
            v.split(';')
                .next()
                .unwrap_or_default()
                .trim()
                .eq_ignore_ascii_case("application/json")
        })
    {
        return StatusCode::UNSUPPORTED_MEDIA_TYPE.into_response();
    }
    if headers
        .get("mcp-protocol-version")
        .is_some_and(|v| !matches!(v.to_str(), Ok("2025-03-26" | "2025-06-18" | "2025-11-25")))
    {
        return StatusCode::BAD_REQUEST.into_response();
    }
    let access = access.map(|a| a.0);
    let mut transport = if uri.path() != "/mcp/tools" {
        Transport::Code(access)
    } else {
        Transport::Studio(access)
    };
    match respond(&mut project, &mut transport, &body).await {
        None => StatusCode::ACCEPTED.into_response(),
        Some(value) if matches!(value["error"]["code"].as_i64(), Some(-32700 | -32600)) => {
            (StatusCode::BAD_REQUEST, Json(value)).into_response()
        }
        Some(value) => Json(value).into_response(),
    }
}
