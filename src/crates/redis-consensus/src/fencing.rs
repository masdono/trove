//! Write fencing for split-brain prevention

use anyhow::Result;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::RwLock;
use tracing::{debug, warn};
use uuid::Uuid;

/// Fencing configuration
#[derive(Debug, Clone)]
pub struct FencingConfig {
    pub quorum_required: usize,
    pub lease_duration: Duration,
    pub fence_check_interval: Duration,
    pub grace_period: Duration,
}

impl Default for FencingConfig {
    fn default() -> Self {
        Self {
            quorum_required: 2,
            lease_duration: Duration::from_secs(10),
            fence_check_interval: Duration::from_secs(1),
            grace_period: Duration::from_secs(5),
        }
    }
}

/// Fencing token for write operations
#[derive(Debug, Clone)]
pub struct FenceToken {
    pub term: u64,
    pub index: u64,
    pub leader_id: Uuid,
    pub issued_at: Instant,
    pub expires_at: Instant,
}

/// Fencing manager
pub struct FencingManager {
    config: FencingConfig,
    current_token: RwLock<Option<FenceToken>>,
    acknowledged_index: RwLock<u64>,
    quorum_acks: RwLock<std::collections::HashMap<Uuid, u64>>,
}

impl FencingManager {
    /// Create a new fencing manager
    pub fn new(config: FencingConfig) -> Self {
        Self {
            config,
            current_token: RwLock::new(None),
            acknowledged_index: RwLock::new(0),
            quorum_acks: RwLock::new(std::collections::HashMap::new()),
        }
    }

    /// Issue a new fence token (called by leader)
    pub async fn issue_token(&self, term: u64, index: u64, leader_id: Uuid) -> FenceToken {
        let now = Instant::now();
        let token = FenceToken {
            term,
            index,
            leader_id,
            issued_at: now,
            expires_at: now + self.config.lease_duration,
        };

        *self.current_token.write().await = Some(token.clone());
        *self.acknowledged_index.write().await = 0;
        self.quorum_acks.write().await.clear();

        token
    }

    /// Get current fence token
    pub async fn get_token(&self) -> Option<FenceToken> {
        self.current_token.read().await.clone()
    }

    /// Check if token is valid
    pub async fn validate_token(&self, token: &FenceToken) -> bool {
        let current = self.current_token.read().await;
        if let Some(ref ct) = *current {
            ct.term == token.term 
                && ct.index == token.index 
                && ct.leader_id == token.leader_id
                && Instant::now() < ct.expires_at
        } else {
            false
        }
    }

    /// Record acknowledgment from quorum member
    pub async fn record_ack(&self, node_id: Uuid, index: u64) -> bool {
        let mut acks = self.quorum_acks.write().await;
        acks.insert(node_id, index);

        // Check if we have quorum
        let ack_count = acks.len();
        if ack_count >= self.config.quorum_required {
            // Find the minimum acknowledged index among quorum
            let min_ack = *acks.values().min().unwrap_or(&0);
            *self.acknowledged_index.write().await = min_ack;
            true
        } else {
            false
        }
    }

    /// Get acknowledged index (committed)
    pub async fn acknowledged_index(&self) -> u64 {
        *self.acknowledged_index.read().await
    }

    /// Check if index is committed
    pub async fn is_committed(&self, index: u64) -> bool {
        *self.acknowledged_index.read().await >= index
    }

    /// Check if we can serve writes (leader with valid lease)
    pub async fn can_serve_writes(&self) -> bool {
        let token = self.current_token.read().await;
        if let Some(ref t) = *token {
            Instant::now() < t.expires_at
        } else {
            false
        }
    }

    /// Invalidate current token (leader stepping down)
    pub async fn invalidate_token(&self) {
        *self.current_token.write().await = None;
    }

    /// Wait for index to be committed
    pub async fn wait_for_commit(&self, index: u64, timeout: Duration) -> Result<bool> {
        let start = Instant::now();
        while start.elapsed() < timeout {
            if self.is_committed(index).await {
                return Ok(true);
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        Ok(false)
    }

    /// Get quorum status
    pub async fn quorum_status(&self) -> QuorumStatus {
        let acks = self.quorum_acks.read().await;
        QuorumStatus {
            acked_count: acks.len(),
            required: self.config.quorum_required,
            committed_index: *self.acknowledged_index.read().await,
        }
    }
}

/// Quorum status
#[derive(Debug, Clone)]
pub struct QuorumStatus {
    pub acked_count: usize,
    pub required: usize,
    pub committed_index: u64,
}