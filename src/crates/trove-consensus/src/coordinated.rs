//! Three PostgreSQL-coordinated nodes

pub struct CoordinatedCluster {
    pub node_count: usize,
}

impl CoordinatedCluster {
    pub fn new() -> Self {
        Self { node_count: 3 }
    }
}

impl Default for CoordinatedCluster {
    fn default() -> Self {
        Self::new()
    }
}
