//! Unattended trusted join/rejoin

pub struct TrustedJoin {
    pub trusted: bool,
}

impl TrustedJoin {
    pub fn new() -> Self {
        Self { trusted: false }
    }
}

impl Default for TrustedJoin {
    fn default() -> Self {
        Self::new()
    }
}
