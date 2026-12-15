//! Quorum durability

pub struct QuorumDurability {
    pub quorum_size: usize,
}

impl QuorumDurability {
    pub fn new() -> Self {
        Self { quorum_size: 2 }
    }
}

impl Default for QuorumDurability {
    fn default() -> Self {
        Self::new()
    }
}
