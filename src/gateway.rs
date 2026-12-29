use crate::{Project, runs};
use anyhow::{Context, Result};
use axum::{
    Router,
    body::{Body, to_bytes},
    extract::{Path, Request, State},
    http::{HeaderValue, StatusCode, header},
    response::{IntoResponse, Response},
    routing::{get, post},
};
use hyper_util::{
    client::legacy::{Client, connect::HttpConnector},
    rt::{TokioExecutor, TokioIo},
};

use tokio::net::TcpListener;

const PUBLIC: &str = "127.0.0.1:6789";
const MAGE: &str = "127.0.0.1:6790";

#[derive(Clone)]
struct Proxy {
    client: Client<HttpConnector, Body>,
    token: HeaderValue,
}

async fn authorize(
    State(upstream): State<Proxy>,
    Path(params): Path<std::collections::HashMap<String, String>>,
    req: Request,
    next: axum::middleware::Next,
) -> Response {
    let Some(id) = params.get("id") else {
        return StatusCode::BAD_REQUEST.into_response();
    };
    if !id
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || "_-".contains(c))
    {
        return StatusCode::BAD_REQUEST.into_response();
    }
    let action = match req.uri().path().split('/').nth(2) {
        Some(action @ ("run" | "cancel" | "status")) => action,
        _ => return StatusCode::FORBIDDEN.into_response(),
    };
    let mut auth = axum::http::Request::builder()
        .uri(format!("http://{MAGE}/_pipelark/authorize/{action}/{id}"))
        .header("x-pipelark-internal", &upstream.token);
    for h in [
        "cookie",
        "authorization",
        "oauth-token",
        "x-api-key",
        "x-mage-api-key",
    ] {
        if let Some(value) = req.headers().get(h) {
            auth = auth.header(h, value);
        }
    }
    match upstream
        .client
        .request(auth.body(Body::empty()).unwrap())
        .await
    {
        Ok(r) if r.status() == StatusCode::NO_CONTENT => next.run(req).await,
        Ok(_) => (
            StatusCode::FORBIDDEN,
            "Pipeline edit and run permissions required",
        )
            .into_response(),
        Err(_) => StatusCode::BAD_GATEWAY.into_response(),
    }
}

pub async fn serve(project: Project) -> Result<()> {
    let bind = std::env::var("PIPELARK_BIND").unwrap_or_else(|_| PUBLIC.into());
    anyhow::ensure!(
        bind == PUBLIC || bind == "0.0.0.0:6789",
        "Unsupported bind address"
    );
    let listener = TcpListener::bind(bind)
        .await
        .context("Pipelark needs port 6789")?;
    drop(
        TcpListener::bind(MAGE)
            .await
            .context("Mage needs port 6790")?,
    );
    let mut secret = [0u8; 32];
    getrandom::fill(&mut secret).map_err(|e| anyhow::anyhow!("{e}"))?;
    let token: String = secret.iter().map(|b| format!("{b:02x}")).collect();
    let startup = tempfile::tempdir()?;
    let ready = startup.path().join("ready");
    let mut mage = project
        .python()
        .args([
            "-c",
            concat!(
                include_str!("../secret_files.py"),
                "\n",
                include_str!("../server.py")
            ),
            "start",
        ])
        .env("PIPELARK_INTERNAL_TOKEN", &token)
        .env("PIPELARK_READY_FILE", &ready)
        .env("MAGE_PUBLIC_HOST", format!("http://{PUBLIC}"))
        .env_remove("MAGE_BASE_PATH")
        .env_remove("MAGE_REQUESTS_BASE_PATH")
        .env_remove("MAGE_ROUTES_BASE_PATH")
        .arg(&project.root)
        .args(["--host", "127.0.0.1", "--port", "6790"])
        .env("DISABLE_AUTO_BROWSER_OPEN", "True")
        .env("INSTANCE_TYPE", "web_server")
        .spawn()?;
    let mut internal = HeaderValue::from_str(&token)?;
    internal.set_sensitive(true);
    let client = Proxy {
        client: Client::builder(TokioExecutor::new()).build_http(),
        token: internal,
    };
    let router = Router::new()
        .route("/_pipelark/run/{id}", post(runs::start))
        .route("/_pipelark/status/{id}", get(runs::status))
        .route("/_pipelark/cancel/{id}/{partition}", post(runs::cancel))
        .route_layer(axum::middleware::from_fn_with_state(
            client.clone(),
            authorize,
        ))
        .with_state((project, runs::Runs::default()))
        .route(
            "/_pipelark/editor.js",
            get(|| async {
                (
                    [
                        (header::CONTENT_TYPE, "text/javascript"),
                        (header::CACHE_CONTROL, "no-store"),
                    ],
                    include_str!("editor.js"),
                )
            }),
        )
        .fallback(proxy)
        .with_state(client)
        .layer(axum::middleware::from_fn(local_only));
    eprintln!("Starting Mage on loopback…");
    tokio::select! {
        _ = async {
            while !ready.is_file() {
                tokio::time::sleep(std::time::Duration::from_millis(100)).await;
            }
        } => {},
        status = mage.wait() => anyhow::bail!("Mage stopped during startup: {}",status?),
        _ = tokio::signal::ctrl_c() => return Ok(()),
    }
    drop(startup);
    eprintln!("Pipelark is ready at http://{PUBLIC}. Use Ctrl+C to stop.");
    tokio::select! {
        result = axum::serve(listener,router) => result?,
        status = mage.wait() => anyhow::bail!("Mage stopped: {}",status?),
        _ = tokio::signal::ctrl_c() => {mage.kill().await?;}
    }
    Ok(())
}

async fn local_only(req: Request, next: axum::middleware::Next) -> Response {
    let h = req.headers();
    if !h.get(header::HOST).is_some_and(|v| v == PUBLIC)
        || h.get(header::ORIGIN)
            .is_some_and(|v| v != "http://127.0.0.1:6789")
    {
        return StatusCode::FORBIDDEN.into_response();
    }
    next.run(req).await
}

async fn proxy(State(client): State<Proxy>, mut req: Request) -> Result<Response, StatusCode> {
    if req.uri().path().starts_with("/_pipelark/") {
        return Err(StatusCode::NOT_FOUND);
    }
    req.headers_mut()
        .insert("x-pipelark-internal", client.token);
    let path = req.uri().path_and_query().map_or("/", |v| v.as_str());
    *req.uri_mut() = format!("http://{MAGE}{path}")
        .parse()
        .map_err(|_| StatusCode::BAD_REQUEST)?;
    let page = req.method() == "GET"
        && !req.headers().contains_key(header::UPGRADE)
        && !req.uri().path().starts_with("/api/")
        && req
            .headers()
            .get(header::ACCEPT)
            .is_some_and(|v| v.to_str().unwrap_or("").contains("text/html"));
    if page {
        req.headers_mut().remove(header::ACCEPT_ENCODING);
        req.headers_mut().remove(header::IF_NONE_MATCH);
        req.headers_mut().remove(header::IF_MODIFIED_SINCE);
    }
    let upgrade = hyper::upgrade::on(&mut req);
    let mut res = client
        .client
        .request(req)
        .await
        .map_err(|_| StatusCode::BAD_GATEWAY)?;
    if res.status() == StatusCode::SWITCHING_PROTOCOLS {
        let upstream = hyper::upgrade::on(&mut res);
        tokio::spawn(async move {
            if let Ok((a, b)) = tokio::try_join!(upgrade, upstream) {
                let _ =
                    tokio::io::copy_bidirectional(&mut TokioIo::new(a), &mut TokioIo::new(b)).await;
            }
        });
    }
    if page
        && res.status() == StatusCode::OK
        && !res.headers().contains_key(header::CONTENT_DISPOSITION)
        && !res.headers().contains_key(header::CONTENT_ENCODING)
        && res
            .headers()
            .get(header::CONTENT_TYPE)
            .is_some_and(|v| v.to_str().unwrap_or("").starts_with("text/html"))
    {
        let (mut parts, body) = res.into_parts();
        let bytes = to_bytes(Body::new(body), 16 * 1024 * 1024)
            .await
            .map_err(|_| StatusCode::BAD_GATEWAY)?;
        let html = std::str::from_utf8(&bytes).map_err(|_| StatusCode::BAD_GATEWAY)?;
        let html = html.replacen(
            "</body>",
            r#"<script src="/_pipelark/editor.js" defer></script></body>"#,
            1,
        );
        for h in [
            header::CONTENT_LENGTH,
            header::ETAG,
            header::TRANSFER_ENCODING,
        ] {
            parts.headers.remove(h);
        }
        return Ok(Response::from_parts(parts, Body::from(html)));
    }
    Ok(res.map(Body::new))
}
