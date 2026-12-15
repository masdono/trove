//! Membership management for voting configuration changes

use anyhow::Result;
use std::collections::HashMap;
use std::sync::Arc;
use tokio::sync::RwLock;
use uuid::Uuid;

/// Membership configuration
#[derive(Debug, Clone)]
pub struct MembershipConfig {
    pub target_voters: u32,
    pub min_voters: u32,
    pub max_voters: u32,
    pub failure_domains: Vec<String>,
}

impl Default for MembershipConfig {
    fn default() -> Self {
        Self {
            target_voters: 3,
            min_voters: 3,
            max_voters: 5,
            failure_domains: vec![],
        }
    }
}

/// Voter information
#[derive(Debug, Clone)]
pub struct Voter {
    pub id: Uuid,
    pub node_id: Uuid,
    pub zone: String,
    pub added_at: chrono::DateTime<chrono::Utc>,
    pub status: VoterStatus,
}

/// Voter status
#[derive(Debug, Clone, PartialEq)]
pub enum VoterStatus {
    Active,
    Joining,
    Leaving,
    Removed,
}

/// Membership change request
#[derive(Debug, Clone)]
pub struct MembershipChange {
    pub change_type: MembershipChangeType,
    pub voter: Voter,
    pub joint_consensus: bool,
}

/// Membership change type
#[derive(Debug, Clone, PartialEq)]
pub enum MembershipChangeType {
    AddVoter,
    RemoveVoter,
    PromoteLearner,
    DemoteVoter,
}

/// Membership manager
pub struct MembershipManager {
    config: MembershipConfig,
    voters: RwLock<HashMap<Uuid, Voter>>,
    learners: RwLock<HashMap<Uuid, Voter>>,
    pending_changes: RwLock<Vec<MembershipChange>>,
}

impl MembershipManager {
    /// Create a new membership manager
    pub fn new(config: MembershipConfig) -> Self {
        Self {
            config,
            voters: RwLock::new(HashMap::new()),
            learners: RwLock::new(HashMap::new()),
            pending_changes: RwLock::new(Vec::new()),
        }
    }

    /// Add initial voters
    pub async fn initialize_voters(&self, voters: Vec<Voter>) {
        let mut voters_map = self.voters.write().await;
        for voter in voters {
            voters_map.insert(voter.id, voter);
        }
    }

    /// Get current voters
    pub async fn get_voters(&self) -> Vec<Voter> {
        self.voters.read().await.values().cloned().collect()
    }

    /// Get current learners
    pub async fn get_learners(&self) -> Vec<Voter> {
        self.learners.read().await.values().cloned().collect()
    }

    /// Get voter count
    pub async fn voter_count(&self) -> usize {
        self.voters.read().await.len()
    }

    /// Check if we have quorum
    pub async fn has_quorum(&self) -> bool {
        let voters = self.voters.read().await;
        let active = voters.values().filter(|v| v.status == VoterStatus::Active).count();
        active >= self.config.min_voters as usize
    }

    /// Get majority count
    pub async fn majority(&self) -> usize {
        let voters = self.voters.read().await;
        let active = voters.values().filter(|v| v.status == VoterStatus::Active).count();
        (active / 2) + 1
    }

    /// Propose adding a voter
    pub async fn propose_add_voter(&self, voter: Voter) -> Result<()> {
        if self.voters.read().await.len() >= self.config.max_voters as usize {
            return Err(anyhow::anyhow!("Maximum voter count reached"));
        }

        let change = MembershipChange {
            change_type: MembershipChangeType::AddVoter,
            voter: voter.clone(),
            joint_consensus: true,
        };

        self.pending_changes.write().await.push(change);
        Ok(())
    }

    /// Propose removing a voter
    pub async fn propose_remove_voter(&self, voter_id: Uuid) -> Result<()> {
        if self.voters.read().await.len() <= self.config.min_voters as usize {
            return Err(anyhow::anyhow!("Cannot remove voter: below minimum"));
        }

        let voter = self.voters.read().await.get(&voter_id).cloned()
            .ok_or_else(|| anyhow::anyhow!("Voter not found"))?;

        let change = MembershipChange {
            change_type: MembershipChangeType::RemoveVoter,
            voter,
            joint_consensus: true,
        };

        self.pending_changes.write().await.push(change);
        Ok(())
    }

    /// Apply a membership change (after consensus)
    pub async fn apply_change(&self, change: MembershipChange) -> Result<()> {
        match change.change_type {
            MembershipChangeType::AddVoter => {
                let mut voters = self.voters.write().await;
                voters.insert(change.voter.id, change.voter);
            }
            MembershipChangeType::RemoveVoter => {
                let mut voters = self.voters.write().await;
                voters.remove(&change.voter.id);
            }
            MembershipChangeType::PromoteLearner => {
                let mut learners = self.learners.write().await;
                if let Some(voter) = learners.remove(&change.voter.id) {
                    let mut voters = self.voters.write().await;
                    voters.insert(voter.id, voter);
                }
            }
            MembershipChangeType::DemoteVoter => {
                let mut voters = self.voters.write().await;
                if let Some(voter) = voters.remove(&change.voter.id) {
                    let mut learners = self.learners.write().await;
                    learners.insert(voter.id, voter);
                }
            }
        }

        // Remove from pending
        let mut pending = self.pending_changes.write().await;
        pending.retain(|c| true);

        Ok(())
    }

    /// Get pending changes
    pub async fn get_pending_changes(&self) -> Vec<MembershipChange> {
        self.pending_changes.read().await.clone()
    }

    /// Validate membership configuration
    pub async fn validate_config(&self) -> Result<()> {
        let voters = self.voters.read().await;
        let active_count = voters.values().filter(|v| v.status == VoterStatus::Active).count();

        if active_count < self.config.min_voters as usize {
            return Err(anyhow::anyhow!(
                "Active voters ({}) below minimum ({})",
                active_count, self.config.min_voters
            ));
        }

        if active_count > self.config.max_voters as usize {
            return Err(anyhow::anyhow!(
                "Active voters ({}) exceeds maximum ({})",
                active_count, self.config.max_voters
            ));
        }

        // Check failure domain distribution
        if !self.config.failure_domains.is_empty() {
            let mut domain_counts: HashMap<String, usize> = HashMap::new();
            for voter in voters.values() {
                if voter.status == VoterStatus::Active {
                    *domain_counts.entry(voter.zone.clone()).or_default() += 1;
                }
            }

            // Check if any domain has too many voters
            for (domain, count) in domain_counts {
                if count > (active_count + 1) / 2 {
                    return Err(anyhow::anyhow!(
                        "Domain '{}' has too many voters ({})",
                        domain, count
                    ));
                }
            }
        }

        Ok(())
    }
}