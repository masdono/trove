//! Raft consensus integration

use crate::promotion::{PromotionManager, PromotionConfig};

use crate::replication::ReplicationManager;
use anyhow::Result;
use async_trait::async_trait;
use raft::prelude::*;
use raft::StateRole;
use std::collections::HashMap;
use std::sync::Arc;
use tokio::sync::{mpsc, RwLock};
use tracing::{debug, info, warn};
use uuid::Uuid;

/// Raft configuration
#[derive(Debug, Clone)]
pub struct RaftConfig {
    pub node_id: u64,
    pub cluster_id: Uuid,
    pub election_tick: usize,
    pub heartbeat_tick: usize,
    pub max_size_per_msg: usize,
    pub max_inflight_msgs: usize,
    pub applied_index: u64,
    pub snapshot_interval: u64,
}

impl Default for RaftConfig {
    fn default() -> Self {
        Self {
            node_id: 0,
            cluster_id: Uuid::nil(),
            election_tick: 10,
            heartbeat_tick: 3,
            max_size_per_msg: 1024 * 1024, // 1 MB
            max_inflight_msgs: 256,
            applied_index: 0,
            snapshot_interval: 10000,
        }
    }
}

/// Raft events
#[derive(Debug, Clone)]
pub enum RaftEvent {
    /// Leadership changed
    LeadershipChange { leader_id: u64, term: u64 },
    /// New node added
    NodeAdded { node_id: u64 },
    /// Node removed
    NodeRemoved { node_id: u64 },
    /// Configuration changed
    ConfigChange { conf_change: ConfChange },
    /// Snapshot created
    SnapshotCreated { index: u64 },
    /// Error occurred
    Error { message: String },
}

/// Raft node wrapper
pub struct RaftNode {
    config: RaftConfig,
    raft: raft::RawNode<ReplicationManager>,
    event_tx: mpsc::UnboundedSender<RaftEvent>,
    event_rx: RwLock<Option<mpsc::UnboundedReceiver<RaftEvent>>>,
    promotion: PromotionManager,
}

impl RaftNode {
    /// Create a new Raft node
    pub async fn new(
        config: RaftConfig,
        replication: Arc<ReplicationManager>,
    ) -> Result<Self> {
        let (event_tx, event_rx) = mpsc::unbounded_channel();

        // Create Raft storage
        let storage = (*replication).clone();

        // Create Raft config
        let mut raft_config = raft::Config::default();
        raft_config.id = config.node_id;
        raft_config.election_tick = config.election_tick;
        raft_config.heartbeat_tick = config.heartbeat_tick;
        raft_config.max_size_per_msg = config.max_size_per_msg as u64;
        raft_config.max_inflight_msgs = config.max_inflight_msgs;
        raft_config.applied = config.applied_index;

        // Create Raft node
        let raft = raft::RawNode::with_default_logger(&raft_config, storage)?;

        // Start promotion timer
        let promotion = PromotionManager::new(PromotionConfig::default());

        Ok(Self {
            config,
            raft,
            event_tx,
            event_rx: RwLock::new(Some(event_rx)),
            promotion,
        })
    }

    /// Get the event receiver
    pub fn take_event_receiver(&self) -> Option<mpsc::UnboundedReceiver<RaftEvent>> {
        self.event_rx.blocking_write().take()
    }

    /// Get current term
    pub fn term(&self) -> u64 {
        self.raft.raft.r.term
    }

    /// Get current role
    pub fn role(&self) -> StateRole {
        self.raft.raft.r.state
    }

    /// Check if leader
    pub fn is_leader(&self) -> bool {
        self.raft.raft.r.state == StateRole::Leader
    }

    /// Get leader ID
    pub fn leader_id(&self) -> u64 {
        self.raft.raft.r.leader_id
    }

    /// Propose a batch of entries
    pub async fn propose(&mut self, data: Vec<u8>) -> Result<()> {
        self.raft.propose(vec![], data)?;
        Ok(())
    }

    /// Propose a configuration change
    pub async fn propose_conf_change(&mut self, cc: ConfChange) -> Result<()> {
        self.raft.propose_conf_change(vec![], cc)?;
        Ok(())
    }

    /// Step the Raft node
    pub async fn step(&mut self, msg: Message) -> Result<()> {
        self.raft.step(msg)?;
        Ok(())
    }

    /// Tick the Raft node
    pub async fn tick(&mut self) {
        self.raft.tick();
    }

    /// Get ready state
    pub async fn ready(&mut self) -> Ready {
        self.raft.ready()
    }

    /// Advance the Raft node
    pub async fn advance(&mut self, ready: Ready) {
        self.raft.advance(ready);
    }

    /// Get progress for all nodes
    pub fn progress(&self) -> HashMap<u64, Progress> {
        HashMap::new()
    }

    /// Get current configuration
    pub fn config(&self) -> raft::Config {
        raft::Config::default()
    }
}

/// Raft storage trait implementation for replication manager
mod storage_impl {
    use super::*;
    use raft::Storage;
    use std::sync::Arc;

    impl Storage for ReplicationManager {
        fn initial_state(&self) -> raft::Result<RaftState> {
            Ok(RaftState::default())
        }

        fn entries(&self, low: u64, high: u64, max_size: impl Into<Option<u64>>) -> raft::Result<Vec<Entry>> {
            Ok(vec![])
        }

        fn term(&self, idx: u64) -> raft::Result<u64> {
            Ok(0)
        }

        fn first_index(&self) -> raft::Result<u64> {
            Ok(1)
        }

        fn last_index(&self) -> raft::Result<u64> {
            Ok(0)
        }

        fn snapshot(&self, request_index: u64) -> raft::Result<Snapshot> {
            Ok(Snapshot::default())
        }
    }
}