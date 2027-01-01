use crate::{Project, access::Access};
use axum::{
    Json,
    extract::State,
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
};
use serde_json::{Value, json};
use tokio::io::{self, AsyncBufReadExt, AsyncWriteExt, BufReader};

fn tool_error(message: &str) -> Value {
    json!({"content": [{"type": "text", "text": message}], "isError": true})
}

fn error(id: &Value, code: i32, message: &str) -> Value {
    json!({"jsonrpc": "2.0", "id": id, "error": {"code": code, "message": message}})
}

fn reject(status: StatusCode, message: &str) -> Response {
    (status, Json(error(&Value::Null, -32600, message))).into_response()
}

// Tell the client whether Studio may have acted, so it does not repeat a write blindly.
fn bridge_error(e: &anyhow::Error, call: bool) -> String {
    if e.downcast_ref::<hyper_util::client::legacy::Error>()
        .is_some_and(|e| e.is_connect())
    {
        return "Cannot connect to Pipe Studio. Nothing was sent. Start it with pipelark local or pipelark serve PROJECT, or set PIPELARK_STUDIO_PORT to its port.".into();
    }
    // Another service may own the port. Keep the status and drop its response body.
    let message = e.to_string();
    let message = message.split(": ").next().unwrap_or_default();
    let hint = match message.strip_prefix("Pipe Studio returned ") {
        Some(s) if s.starts_with("401") => {
            "Nothing ran. Point PIPELARK_TOKEN_FILE at a file with a current access token."
        }
        Some(s) if s.starts_with("403") => {
            "Nothing ran. Ask the operator to check this token's access."
        }
        Some(s) if s.starts_with("413") => "Nothing ran. Send a smaller request.",
        Some(s) if s.starts_with('4') => {
            "Nothing ran. Check that PIPELARK_STUDIO_PORT points to Pipe Studio and that both use the same version."
        }
        // Studio answers 503 only when it refuses to act without an audit record.
        Some(s) if s.starts_with("503") => {
            "The action was not started. Ask the operator to check the audit log storage."
        }
        None if message.contains("PIPELARK_TOKEN_FILE")
            || message.starts_with("PIPELARK_STUDIO_PORT") =>
        {
            "Nothing was sent. Fix the client environment and reconnect."
        }
        _ if call => {
            "The operation may have run. Check runs.active and runs.history before retrying."
        }
        _ => "Check the Studio server, then reconnect.",
    };
    format!("{}. {hint}", message.trim_end_matches('.'))
}

enum Transport {
    Stdio { initialized: bool },
    Code(Option<Access>, crate::runs::Runs),
}

async fn respond(
    project: Option<&Project>,
    transport: &mut Transport,
    line: &str,
) -> Option<Value> {
    let Ok(request) = serde_json::from_str::<Value>(line) else {
        return Some(error(&Value::Null, -32700, "Parse error"));
    };
    let studio = !matches!(transport, Transport::Stdio { .. });
    let access = match &*transport {
        Transport::Code(a, _) => a.as_ref(),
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
    if matches!(transport, Transport::Stdio { initialized: false })
        && !matches!(request["method"].as_str(), Some("initialize" | "ping"))
    {
        return Some(error(
            id,
            -32002,
            "Server not initialized. Send initialize first.",
        ));
    }
    let Some(project) = project else {
        let reply = match crate::studio_client::mcp(&request).await {
            Ok(reply) => reply,
            Err(e) => {
                let message = bridge_error(&e, request["method"] == "tools/call");
                return Some(error(id, -32000, &message));
            }
        };
        if reply["jsonrpc"] != "2.0" || reply["id"] != *id {
            return Some(error(
                id,
                -32603,
                "Unexpected Studio response. Check that PIPELARK_STUDIO_PORT points to Pipe Studio.",
            ));
        }
        if request["method"] == "initialize" && reply.get("result").is_some() {
            *transport = Transport::Stdio { initialized: true };
        }
        return Some(reply);
    };
    let runs = match &*transport {
        Transport::Code(_, r) => Some(r),
        _ => None,
    };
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
        "tools/list" => crate::code_mode::tools(studio, access),
        // Agents often call an action such as runs.start as if it were a tool.
        "tools/call" if params["name"] != "search" && params["name"] != "execute" => tool_error(
            "Unknown tool. Only search and execute exist. Pass an action such as runs.active to execute as {\"action\":\"runs.active\"}. Call search to list what this server allows.",
        ),
        "tools/call" => match crate::code_mode::call(project, access, runs, params).await {
            Ok(value) => json!({"content":[{"type":"text","text":value.to_string()}]}),
            Err(e) => tool_error(&e.to_string()),
        },
        _ => return Some(error(id, -32601, "Method not found")),
    };
    Some(json!({"jsonrpc": "2.0", "id": id, "result": result}))
}

pub async fn serve(project: Option<Project>) -> anyhow::Result<()> {
    let mut input = BufReader::new(io::stdin()).lines();
    let mut output = io::stdout();
    let mut transport = Transport::Stdio { initialized: false };
    while let Some(line) = input.next_line().await? {
        if let Some(response) = respond(project.as_ref(), &mut transport, &line).await {
            output.write_all(format!("{response}\n").as_bytes()).await?;
            output.flush().await?;
        }
    }
    Ok(())
}

// Stateless Streamable HTTP. The Studio listener supplies the project and origin checks.
pub async fn http(
    State((project, runs)): State<(Project, crate::runs::Runs)>,
    access: Option<axum::Extension<Access>>,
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
        return reject(
            StatusCode::UNSUPPORTED_MEDIA_TYPE,
            "Set Content-Type to application/json",
        );
    }
    if headers
        .get("mcp-protocol-version")
        .is_some_and(|v| !matches!(v.to_str(), Ok("2025-03-26" | "2025-06-18" | "2025-11-25")))
    {
        return reject(
            StatusCode::BAD_REQUEST,
            "Unsupported MCP-Protocol-Version. Use 2025-11-25, 2025-06-18 or 2025-03-26, or reconnect to negotiate.",
        );
    }
    let access = access.map(|a| a.0);
    let mut transport = Transport::Code(access, runs);
    match respond(Some(&project), &mut transport, &body).await {
        None => StatusCode::ACCEPTED.into_response(),
        Some(value) if matches!(value["error"]["code"].as_i64(), Some(-32700 | -32600)) => {
            (StatusCode::BAD_REQUEST, Json(value)).into_response()
        }
        Some(value) => Json(value).into_response(),
    }
}
