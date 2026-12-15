//! Transactions

/// Transaction manager
pub struct TransactionManager;

impl TransactionManager {
    pub fn new() -> Self {
        Self
    }
}

impl Default for TransactionManager {
    fn default() -> Self {
        Self::new()
    }
}
