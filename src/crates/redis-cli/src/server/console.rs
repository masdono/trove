//! Embedded Svelte console server

use crate::server::Core;
use anyhow::Result;
use axum::{Router, routing::get, http::StatusCode, response::Html};
use std::net::SocketAddr;
use std::sync::Arc;
use tokio::net::TcpListener;
use tracing::info;

pub struct ConsoleServer {
    core: Arc<Core>,
    addr: SocketAddr,
}

impl ConsoleServer {
    pub fn new(core: Arc<Core>, addr: SocketAddr) -> Self {
        Self { core, addr }
    }

    pub async fn run(&self) -> Result<()> {
        let app = Router::new()
            .route("/", get(console_index))
            .route("/assets/*path", get(serve_assets))
            .fallback(console_index);

        let listener = TcpListener::bind(self.addr).await?;
        info!("Console server listening on {}", self.addr);
        
        axum::serve(listener, app).await?;
        Ok(())
    }
}

async fn console_index() -> Html<&'static str> {
    // In production, this would serve the built Svelte app
    // For now, return a simple HTML page
    Html(r#"
<!DOCTYPE html>
<html>
<head>
    <title>Redis-Svelte Console</title>
    <meta charset="utf-8">
    <meta name="viewport" content="width=device-width, initial-scale=1">
    <style>
        body { font-family: system-ui; margin: 0; padding: 20px; background: #f8fafc; }
        .container { max-width: 800px; margin: 0 auto; }
        .card { background: white; border-radius: 8px; padding: 24px; box-shadow: 0 1px 3px rgba(0,0,0,0.1); }
        h1 { color: #0f172a; }
        .status { display: inline-flex; align-items: center; gap: 8px; padding: 8px 16px; border-radius: 9999px; font-size: 14px; }
        .status.healthy { background: #dcfce7; color: #166534; }
    </style>
</head>
<body>
    <div class="container">
        <div class="card">
            <h1>Redis-Svelte Management Console</h1>
            <p class="text-surface-500">The embedded management console will be available here once the Svelte frontend is built.</p>
            <div class="mt-6">
                <span class="status healthy">● Server Running</span>
            </div>
            <div class="mt-6 text-sm text-surface-500">
                <p>API Endpoints:</p>
                <ul>
                    <li><a href="/api/v1/cluster/status">Cluster Status</a></li>
                    <li><a href="/api/v1/nodes">Nodes</a></li>
                    <li><a href="/api/v1/config">Configuration</a></li>
                    <li><a href="/api/v1/keys">Keys</a></li>
                    <li><a href="/health">Health Check</a></li>
                </ul>
            </div>
        </div>
    </div>
</body>
</html>
    "#)
}

async fn serve_assets(axum::extract::Path(path): axum::extract::Path<String>) -> (StatusCode, String) {
    // In production, serve actual built assets
    (StatusCode::NOT_FOUND, format!("Asset not found: {}", path))
}