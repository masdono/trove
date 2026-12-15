//! Replication manager for data synchronization

use anyhow::Result;
use std::sync::Arc;
use tokio::sync::RwLock;
use uuid::Uuid;

/// Replication configuration
#[derive(Debug, Clone)]
pub struct ReplicationConfig {
    pub max_chunk_size: usize,
    pub max_concurrent_chunks: usize,
    pub sync_timeout: std::time::Duration,
    pub retry_interval: std::time::Duration,
    pub max_retries: u32,
}

impl Default for ReplicationConfig {
    fn default() -> Self {
        Self {
            max_chunk_size: 64 * 1024 * 1024, // 64 MB
            max_concurrent_chunks: 4,
            sync_timeout: std::time::Duration::from_secs(30),
            retry_interval: std::time::Duration::from_secs(5),
            max_retries: 3,
        }
    }
}

/// Replication state for a follower
#[derive(Debug, Clone)]
pub struct ReplicationState {
    pub follower_id: Uuid,
    pub leader_id: Uuid,
    pub received_index: u64,
    pub durable_index: u64,
    pub applied_index: u64,
    pub last_sync: std::time::Instant,
    pub status: ReplicationStatus,
}

/// Replication status
#[derive(Debug, Clone, PartialEq)]
pub enum ReplicationStatus {
    Connecting,
    Syncing { progress: f64 },
    CatchingUp { lag: u64 },
    UpToDate,
    Failed { error: String },
}

/// Replication manager

#[derive(Clone)]
pub struct ReplicationManager {
    config: ReplicationConfig,
    states: Arc<RwLock<std::collections::HashMap<Uuid, ReplicationState>>>,
}

impl ReplicationManager {
    /// Create a new replication manager
    pub fn new(config: ReplicationConfig) -> Self {
        Self {
            config,
            states: Arc::new(RwLock::new(std::collections::HashMap::new())),
        }
    }

    /// Add a follower to replicate to
    pub async fn add_follower(&self, follower_id: Uuid, leader_id: Uuid) {
        let state = ReplicationState {
            follower_id,
            leader_id,
            received_index: 0,
            durable_index: 0,
            applied_index: 0,
            last_sync: std::time::Instant::now(),
            status: ReplicationStatus::Connecting,
        };
        self.states.write().await.insert(follower_id, state);
    }

    /// Remove a follower
    pub async fn remove_follower(&self, follower_id: Uuid) {
        self.states.write().await.remove(&follower_id);
    }

    /// Get replication state for a follower
    pub async fn get_state(&self, follower_id: Uuid) -> Option<ReplicationState> {
        self.states.read().await.get(&follower_id).cloned()
    }

    /// Update follower progress
    pub async fn update_progress(
        &self,
        follower_id: Uuid,
        received_index: u64,
        durable_index: u64,
        applied_index: u64,
    ) {
        let mut states = self.states.write().await;
        if let Some(state) = states.get_mut(&follower_id) {
            state.received_index = received_index;
            state.durable_index = durable_index;
            state.applied_index = applied_index;
            state.last_sync = std::time::Instant::now();
            
            if applied_index >= durable_index {
                state.status = ReplicationStatus::UpToDate;
            } else {
                state.status = ReplicationStatus::CatchingUp { 
                    lag: durable_index - applied_index 
                };
            }
        }
    }

    /// Get all replication states
    pub async fn get_all_states(&self) -> Vec<ReplicationState> {
        self.states.read().await.values().cloned().collect()
    }

    /// Send snapshot to follower (chunked)
    pub async fn send_snapshot(&self, follower_id: Uuid, snapshot_data: Vec<u8>) -> Result<()> {
        // TODO: Implement chunked snapshot transfer
        Ok(())
    }

    /// Send log entries to follower
    pub async fn send_entries(
        &self,
        follower_id: Uuid,
        entries: Vec<Vec<u8>>,
    ) -> Result<()> {
        // TODO: Implement log entry replication
        Ok(())
    }
}