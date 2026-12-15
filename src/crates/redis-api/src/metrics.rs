//! Metrics module

use axum::{routing::get, Router};

pub fn create_metrics_router() -> Router {
    Router::new().route("/metrics", get(metrics_handler))
}

async fn metrics_handler() -> &'static str {
    "# HELP redis_up Redis is up\nredis_up 1\n"
}
