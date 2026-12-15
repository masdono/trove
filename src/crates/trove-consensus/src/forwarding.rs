//! Forwarding

pub struct Forwarder {
    pub target: Option<String>,
}

impl Forwarder {
    pub fn new() -> Self {
        Self { target: None }
    }
}

impl Default for Forwarder {
    fn default() -> Self {
        Self::new()
    }
}
