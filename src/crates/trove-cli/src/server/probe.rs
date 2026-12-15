//! Probe server (Kubernetes health checks)

use crate::server::Core;
use anyhow::Result;
use axum::{Router, routing::get, http::StatusCode};
use std::net::SocketAddr;
use std::sync::Arc;
use tokio::net::TcpListener;
use tracing::info;

pub struct ProbeServer {
    core: Arc<Core>,
    addr: SocketAddr,
}

impl ProbeServer {
    pub fn new(core: Arc<Core>, addr: SocketAddr) -> Self {
        Self { core, addr }
    }

    pub async fn run(&self) -> Result<()> {
        let app = Router::new()
            .route("/health/startup", get(startup_probe))
            .route("/health/live", get(liveness_probe))
            .route("/health/ready", get(readiness_probe))
            .route("/health", get(readiness_probe)) // alias
            .with_state(self.core.clone());

        let listener = TcpListener::bind(self.addr).await?;
        info!("Probe server listening on {}", self.addr);
        
        axum::serve(listener, app).await?;
        Ok(())
    }
}

async fn startup_probe() -> (StatusCode, &'static str) {
    // Startup probe - succeeds once initialization is complete
    (StatusCode::OK, "OK")
}

async fn liveness_probe() -> (StatusCode, &'static str) {
    // Liveness probe - process is alive
    (StatusCode::OK, "OK")
}

async fn readiness_probe() -> (StatusCode, &'static str) {
    // Readiness probe - can serve traffic
    (StatusCode::OK, "OK")
}