//! What the server remembers about one connection

use bytes::Bytes;
use std::sync::atomic::Ordering;
use std::sync::Arc;
use trove_protocol::RespVersion;

use crate::engine::Stats;

/// Made by `Engine::connect`; counts as a connected client until it is dropped
pub struct Session {
    pub(crate) id: u64,
    pub(crate) db: u8,
    pub(crate) version: RespVersion,
    /// Empty: none
    pub(crate) name: Bytes,
    pub(crate) logged_in: bool,
    stats: Arc<Stats>,
}

impl Session {
    pub(crate) fn new(id: u64, logged_in: bool, stats: Arc<Stats>) -> Self {
        stats.connected_clients.fetch_add(1, Ordering::Relaxed);
        Self { id, db: 0, version: RespVersion::V2, name: Bytes::new(), logged_in, stats }
    }

    /// Decides about the limits for the next request
    pub fn logged_in(&self) -> bool {
        self.logged_in
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        self.stats.connected_clients.fetch_sub(1, Ordering::Relaxed);
    }
}
