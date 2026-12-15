//! Management API server (HTTP)

use crate::server::Core;
use anyhow::Result;
use axum::{Router, routing::get, http::StatusCode};
use std::net::SocketAddr;
use std::sync::Arc;
use tokio::net::TcpListener;
use tower_http::cors::CorsLayer;
use tower_http::trace::TraceLayer;
use tracing::{info, warn};

pub struct ManagementServer {
    core: Arc<Core>,
    addr: SocketAddr,
    enable_console: bool,
}

impl ManagementServer {
    pub fn new(core: Arc<Core>, addr: SocketAddr, enable_console: bool) -> Self {
        Self { core, addr, enable_console }
    }

    pub async fn run(&self) -> Result<()> {
        let app = self.create_router();
        
        let listener = TcpListener::bind(self.addr).await?;
        info!("Management API listening on {}", self.addr);
        
        axum::serve(listener, app).await?;
        Ok(())
    }

    fn create_router(&self) -> Router {
        let mut router = Router::new()
            .route("/health", get(health_check))
            .route("/health/ready", get(readiness_check))
            .route("/health/live", get(liveness_check))
            .route("/health/startup", get(startup_check))
            .route("/api/v1/cluster/status", get(cluster_status))
            .route("/api/v1/nodes", get(list_nodes))
            .route("/api/v1/config", get(get_config).put(update_config))
            .route("/api/v1/operations", get(list_operations).post(create_operation))
            .route("/api/v1/keys", get(scan_keys).post(inspect_key).delete(delete_keys))
            .route("/api/v1/metrics", get(get_metrics))
            .route("/api/v1/alert-rules", get(list_alert_rules).post(create_alert_rule))
            .route("/api/v1/alerts", get(list_alerts))
            .route("/api/v1/backups", get(list_backups).post(create_backup))
            .layer(TraceLayer::new_for_http())
            .layer(CorsLayer::permissive())
            .with_state(self.core.clone());

        if self.enable_console {
            // Serve static files for Svelte console
            router = router.fallback(console_fallback);
        }

        router
    }
}

// Health check endpoints
async fn health_check() -> &'static str {
    "OK"
}

async fn readiness_check() -> (StatusCode, &'static str) {
    // TODO: Check if server can accept traffic
    (StatusCode::OK, "Ready")
}

async fn liveness_check() -> (StatusCode, &'static str) {
    // TODO: Check if process is alive
    (StatusCode::OK, "Alive")
}

async fn startup_check() -> (StatusCode, &'static str) {
    // TODO: Check if startup complete
    (StatusCode::OK, "Started")
}

// Cluster endpoints
async fn cluster_status() -> axum::Json<serde_json::Value> {
    // TODO: Return actual cluster status
    axum::Json(serde_json::json!({
        "clusterId": "example-cluster",
        "status": "healthy",
        "leaderId": "node-1",
        "term": 1,
        "voters": { "configured": 3, "reachable": 3, "required": 2 },
        "replicas": { "desired": 2, "ready": 2 },
        "writeAvailable": true,
        "controlDb": "available",
        "openIncidents": { "critical": 0, "warning": 0 },
        "reasons": []
    }))
}

async fn list_nodes() -> axum::Json<Vec<serde_json::Value>> {
    // TODO: Return actual nodes
    axum::Json(vec![
        serde_json::json!({
            "id": "node-1",
            "role": "leader",
            "health": "healthy",
            "endpoints": { "data": "localhost:6379", "management": "localhost:8080" }
        })
    ])
}

// Config endpoints
async fn get_config() -> axum::Json<serde_json::Value> {
    axum::Json(serde_json::json!({}))
}

async fn update_config(axum::Json(_config): axum::Json<serde_json::Value>) -> axum::Json<serde_json::Value> {
    axum::Json(serde_json::json!({ "status": "updated" }))
}

// Operations endpoints
async fn list_operations() -> axum::Json<Vec<serde_json::Value>> {
    axum::Json(vec![])
}

async fn create_operation(axum::Json(_op): axum::Json<serde_json::Value>) -> axum::Json<serde_json::Value> {
    axum::Json(serde_json::json!({ "id": "op-1", "status": "queued" }))
}

// Keys endpoints
async fn scan_keys() -> axum::Json<serde_json::Value> {
    axum::Json(serde_json::json!({ "cursor": 0, "keys": [], "complete": true }))
}

async fn inspect_key(axum::Json(_req): axum::Json<serde_json::Value>) -> axum::Json<serde_json::Value> {
    axum::Json(serde_json::json!({ "key": "example", "type": "string", "value": "test" }))
}

async fn delete_keys(axum::Json(_req): axum::Json<serde_json::Value>) -> axum::Json<serde_json::Value> {
    axum::Json(serde_json::json!({ "deleted": 1 }))
}

// Metrics endpoints
async fn get_metrics() -> &'static str {
    "# HELP trove_memory_used_bytes Memory used\n# TYPE trove_memory_used_bytes gauge\ntrove_memory_used_bytes 1024\n"
}

// Alert endpoints
async fn list_alert_rules() -> axum::Json<Vec<serde_json::Value>> {
    axum::Json(vec![])
}

async fn create_alert_rule(axum::Json(_rule): axum::Json<serde_json::Value>) -> axum::Json<serde_json::Value> {
    axum::Json(serde_json::json!({ "id": "rule-1" }))
}

async fn list_alerts() -> axum::Json<Vec<serde_json::Value>> {
    axum::Json(vec![])
}

// Backup endpoints
async fn list_backups() -> axum::Json<Vec<serde_json::Value>> {
    axum::Json(vec![])
}

async fn create_backup(axum::Json(_req): axum::Json<serde_json::Value>) -> axum::Json<serde_json::Value> {
    axum::Json(serde_json::json!({ "id": "backup-1", "status": "pending" }))
}

// Console fallback for SPA
async fn console_fallback() -> axum::response::Html<&'static str> {
    axum::response::Html(include_str!("../../../../console/assets/index.html"))
}