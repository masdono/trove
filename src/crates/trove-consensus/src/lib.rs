//! Consensus layer with Raft integration
//! Implements F035-F040: Replica bootstrap, voting membership, automatic promotion

pub mod raft;
pub mod forwarding;
pub mod trusted_join;
pub mod coordinated;
pub mod quorum;
pub mod replication;
pub mod membership;
pub mod promotion;
pub mod fencing;

pub use raft::{RaftNode, RaftConfig, RaftEvent};
pub use replication::{ReplicationManager, ReplicationConfig};
pub use membership::{MembershipManager, MembershipConfig};
pub use promotion::{PromotionManager, PromotionConfig};
pub use fencing::{FencingManager, FencingConfig};