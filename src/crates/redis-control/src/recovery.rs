//! Recovery and fleet view

/// Recovery manager
pub struct RecoveryManager {
    pub nodes: Vec<String>,
}

impl RecoveryManager {
    pub fn new() -> Self {
        Self { nodes: Vec::new() }
    }
}

impl Default for RecoveryManager {
    fn default() -> Self {
        Self::new()
    }
}
