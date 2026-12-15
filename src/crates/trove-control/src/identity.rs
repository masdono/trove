//! Identity bootstrap

use uuid::Uuid;

/// Identity bootstrap for cluster nodes
pub struct IdentityBootstrap {
    pub node_id: Uuid,
    pub cluster_id: Option<Uuid>,
}

impl IdentityBootstrap {
    pub fn new() -> Self {
        Self {
            node_id: Uuid::new_v4(),
            cluster_id: None,
        }
    }

    pub fn with_cluster(cluster_id: Uuid) -> Self {
        Self {
            node_id: Uuid::new_v4(),
            cluster_id: Some(cluster_id),
        }
    }
}

impl Default for IdentityBootstrap {
    fn default() -> Self {
        Self::new()
    }
}
