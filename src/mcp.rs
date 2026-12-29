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
        return Some(error(id, -32002, "Server not initialized"));
    }
    let Some(project) = project else {
        let Ok(reply) = crate::studio_client::mcp(&request).await else {
            return Some(error(
                id,
                -32000,
                "Check Studio, port and token. Verify the operation before retrying.",
            ));
        };
        if reply["jsonrpc"] != "2.0" || reply["id"] != *id {
            return Some(error(id, -32603, "Unexpected Studio response"));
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
        "tools/list" => crate::code_mode::tools(studio),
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
        return StatusCode::UNSUPPORTED_MEDIA_TYPE.into_response();
    }
    if headers
        .get("mcp-protocol-version")
        .is_some_and(|v| !matches!(v.to_str(), Ok("2025-03-26" | "2025-06-18" | "2025-11-25")))
    {
        return StatusCode::BAD_REQUEST.into_response();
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
