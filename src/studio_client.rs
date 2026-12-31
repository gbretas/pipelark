use anyhow::{Context, Result, bail, ensure};
use axum::{
    body::{Body, to_bytes},
    http::{HeaderValue, Request, StatusCode, header},
};
use hyper_util::{client::legacy::Client, rt::TokioExecutor};
use serde_json::{Map, Value};
use std::{env, fs, io, num::NonZeroU16, time::Duration};

const HELP: &str = r#"Usage: pipelark studio <action> [pipeline] [--input] [--json]

Use the workspace served by native Pipe Studio at 127.0.0.1:7788.
  runs.active                  runs.history [<id> --input]
  runs.status <id>             runs.start <id> [--input]
  runs.stop <id> --input
  pipelines.list               pipelines.check
  pipelines.plan <id>          pipelines.create <id> [--input]
  maintenance.get              maintenance.set --input
  blocks.impact <id> --input   blocks.propose <id> --input
  blocks.show <id> --input     blocks.edit <id> --input
  edges.get <id>               edges.set <id> --input
  backfills.stop <id> --input
  backfills.get <id>           backfills.run <id> --input
  schedules.get <id>           schedules.set <id> --input
  connections.list             connections.check --input
  alerts.get                   alerts.set --input           alerts.retry --input
  ssh.list                     ssh.generate --input
  ssh.register --input         git.sync

Read extra fields as one JSON object from stdin with --input. Output is JSON.
For runs.history <id> --input use {"input":{"scheduled_minute":30000000}} to filter before the 50-event limit.
In runs.history, running records a start. Check runs.active and match the partition.
If no outcome is recorded, check the worker and destination before retrying.
For schedules.set use weekdays or days=[] with calendar kind monthly, last_day or interval.
Use hold_on_failure=true in schedule settings to require review after failure or cancellation.
Before releasing a hold, stop outstanding writes and reconcile missing deliveries.
Send acknowledge_minute=queue.review_minute and expected_pending=queue.pending with settings.
Releasing skips that minute and may immediately start queued work.
Set PIPELARK_STUDIO_PORT for another local port and PIPELARK_TOKEN_FILE for team access.

Examples:
  pipelark studio runs.active
  printf '%s\n' '{"parameters":{"batch_size":100}}' | pipelark studio runs.start daily_sales --input"#;

pub async fn run(args: &[String]) -> Result<()> {
    if args.is_empty()
        || args
            .iter()
            .any(|arg| matches!(arg.as_str(), "-h" | "--help"))
    {
        println!("{HELP}");
        return Ok(());
    }
    let mut words = Vec::new();
    let mut input = false;
    for arg in args {
        match arg.as_str() {
            "--input" => input = true,
            "--json" => (),
            word if word.starts_with('-') => bail!("Unknown option. Try pipelark studio --help"),
            word => words.push(word),
        }
    }
    let [action, rest @ ..] = words.as_slice() else {
        bail!("{HELP}");
    };
    ensure!(
        rest.len() <= 1
            && action
                .split_once('.')
                .is_some_and(|(group, verb)| !group.is_empty()
                    && !verb.is_empty()
                    && !verb.contains('.')),
        "Expected <group>.<action> [pipeline]. Try pipelark studio --help"
    );
    let mut fields = if input {
        let Value::Object(fields) =
            serde_json::from_reader(io::stdin()).context("Invalid JSON on stdin")?
        else {
            bail!("Expected one JSON object on stdin");
        };
        fields
    } else {
        Map::new()
    };
    ensure!(
        !fields.contains_key("action") && !fields.contains_key("pipeline"),
        "Pass action and pipeline on the command line only"
    );
    fields.insert("action".into(), Value::from(*action));
    if let [id] = rest {
        fields.insert("pipeline".into(), Value::from(*id));
    }
    let result = post("/api/operate", &Value::Object(fields)).await?;
    println!("{result:#}");
    Ok(())
}

pub async fn mcp(request: &Value) -> Result<Value> {
    post("/mcp", request).await
}

async fn post(path: &str, payload: &Value) -> Result<Value> {
    let port = env::var_os("PIPELARK_STUDIO_PORT").unwrap_or_else(|| "7788".into());
    let port = port
        .to_str()
        .filter(|s| s.bytes().all(|b| b.is_ascii_digit()))
        .and_then(|s| s.parse::<NonZeroU16>().ok())
        .context("PIPELARK_STUDIO_PORT must be a number from 1 to 65535")?;
    let host = format!("127.0.0.1:{port}");
    let mut request = Request::post(format!("http://{host}{path}"))
        .header(header::HOST, host)
        .header(header::ACCEPT, "application/json, text/event-stream")
        .header("X-Pipelark", "studio")
        .header(header::CONTENT_TYPE, "application/json");
    if let Some(path) = env::var_os("PIPELARK_TOKEN_FILE") {
        let token = fs::read_to_string(path).context("Cannot read PIPELARK_TOKEN_FILE")?;
        let token = token.trim();
        ensure!(
            !token.is_empty() && !token.contains(char::is_whitespace),
            "Expected a single token in PIPELARK_TOKEN_FILE"
        );
        let mut bearer = HeaderValue::from_str(&format!("Bearer {token}"))?;
        bearer.set_sensitive(true);
        request = request.header(header::AUTHORIZATION, bearer);
    }
    let request = request.body(Body::from(serde_json::to_vec(payload)?))?;
    tokio::time::timeout(Duration::from_secs(90), send(request))
        .await
        .context("Pipe Studio timed out after 90 seconds. Check the operation before retrying.")?
}

async fn send(request: Request<Body>) -> Result<Value> {
    let client = Client::builder(TokioExecutor::new())
        .retry_canceled_requests(false)
        .build_http();
    let response = client
        .request(request)
        .await
        .context("Cannot reach Pipe Studio. Check the server and PIPELARK_STUDIO_PORT")?;
    let status = response.status();
    let bytes = to_bytes(Body::new(response.into_body()), 16 * 1024 * 1024).await?;
    if status != StatusCode::OK {
        bail!(
            "Pipe Studio returned {status}: {}",
            String::from_utf8_lossy(&bytes).trim()
        );
    }
    serde_json::from_slice(&bytes).context("Expected JSON from Pipe Studio")
}
