//! Busy handling for long-running scripts

use anyhow::Result;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::RwLock;
use tracing::{debug, warn};

/// Busy configuration
#[derive(Debug, Clone)]
pub struct BusyConfig {
    pub max_execution_time: Duration,
    pub check_interval: Duration,
    pub kill_after: Duration,
}

impl Default for BusyConfig {
    fn default() -> Self {
        Self {
            max_execution_time: Duration::from_secs(5),
            check_interval: Duration::from_millis(100),
            kill_after: Duration::from_secs(10),
        }
    }
}

/// Script execution context
#[derive(Debug, Clone)]
struct ExecutionContext {
    start_time: Instant,
    script_name: String,
    killed: bool,
    write_operations: bool,
}

/// Busy manager
pub struct BusyManager {
    config: BusyConfig,
    current_execution: Arc<RwLock<Option<ExecutionContext>>>,
}

impl BusyManager {
    /// Create a new busy manager
    pub fn new(config: BusyConfig) -> Self {
        Self {
            config,
            current_execution: Arc::new(RwLock::new(None)),
        }
    }

    /// Start tracking a script execution
    pub async fn start_execution(&self, script_name: &str) {
        let ctx = ExecutionContext {
            start_time: Instant::now(),
            script_name: script_name.to_string(),
            killed: false,
            write_operations: false,
        };
        *self.current_execution.write().await = Some(ctx);
    }

    /// End script execution
    pub async fn end_execution(&self) {
        *self.current_execution.write().await = None;
    }

    /// Mark that a write operation occurred
    pub async fn mark_write(&self) {
        if let Some(ctx) = self.current_execution.write().await.as_mut() {
            ctx.write_operations = true;
        }
    }

    /// Check if script is busy
    pub async fn is_busy(&self) -> bool {
        self.current_execution.read().await.is_some()
    }

    /// Check if execution exceeded time limit
    pub async fn check_timeout(&self) -> bool {
        if let Some(ctx) = self.current_execution.read().await.as_ref() {
            ctx.start_time.elapsed() > self.config.max_execution_time
        } else {
            false
        }
    }

    /// Kill the current script
    pub async fn kill_script(&self, force: bool) -> Result<bool> {
        let mut exec = self.current_execution.write().await;
        if let Some(ctx) = exec.as_mut() {
            if ctx.write_operations && !force {
                // Cannot kill script that has performed writes
                return Ok(false);
            }
            ctx.killed = true;
            warn!("Script '{}' killed", ctx.script_name);
            Ok(true)
        } else {
            Ok(false)
        }
    }

    /// Get current execution info
    pub async fn get_execution_info(&self) -> Option<ExecutionInfo> {
        self.current_execution.read().await.as_ref().map(|ctx| ExecutionInfo {
            script_name: ctx.script_name.clone(),
            elapsed: ctx.start_time.elapsed(),
            killed: ctx.killed,
            write_operations: ctx.write_operations,
        })
    }
}

/// Execution information
#[derive(Debug, Clone)]
pub struct ExecutionInfo {
    pub script_name: String,
    pub elapsed: std::time::Duration,
    pub killed: bool,
    pub write_operations: bool,
}