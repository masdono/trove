//! Expiry manager for key expiration
//! Implements F027: Store absolute millisecond deadlines and implement TTL command options

use bytes::Bytes;
use dashmap::DashMap;
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use tokio::sync::{mpsc, Notify};
use tokio::time::{interval, Duration as TokioDuration};

/// Expiry configuration
#[derive(Debug, Clone)]
pub struct ExpiryConfig {
    pub active_expire_enabled: bool,
    pub active_expire_cycle_slow: Duration,   // Slow cycle interval
    pub active_expire_cycle_fast: Duration,   // Fast cycle interval
    pub active_expire_effort: u32,            // Keys per cycle
    pub max_expire_per_cycle: usize,          // Max keys to expire per cycle
}

impl Default for ExpiryConfig {
    fn default() -> Self {
        Self {
            active_expire_enabled: true,
            active_expire_cycle_slow: Duration::from_millis(100),
            active_expire_cycle_fast: Duration::from_millis(10),
            active_expire_effort: 100,
            max_expire_per_cycle: 1000,
        }
    }
}

/// Absolute deadline for key expiration
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Deadline {
    /// Absolute timestamp in milliseconds since epoch
    ms: u64,
}

impl Deadline {
    pub fn at_millis(ms: u64) -> Self {
        Self { ms }
    }

    pub fn from_now(duration: Duration) -> Self {
        let now = current_time_ms();
        Self { ms: now + duration.as_millis() as u64 }
    }

    pub fn as_millis(&self) -> u64 {
        self.ms
    }

    pub fn as_instant(&self) -> Instant {
        let now = Instant::now();
        let now_ms = current_time_ms();
        if self.ms <= now_ms {
            return now;
        }
        now + Duration::from_millis(self.ms - now_ms)
    }

    pub fn is_expired(&self, _now: Instant) -> bool {
        let now_ms = current_time_ms();
        self.ms <= now_ms
    }

    pub fn ttl(&self) -> Option<Duration> {
        let now_ms = current_time_ms();
        if self.ms <= now_ms {
            None
        } else {
            Some(Duration::from_millis(self.ms - now_ms))
        }
    }

    pub fn pttl(&self) -> i64 {
        let now_ms = current_time_ms();
        if self.ms <= now_ms {
            -2 // Key doesn't exist
        } else {
            (self.ms - now_ms) as i64
        }
    }
}

fn current_time_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}

/// Expiry manager for handling key expiration
#[derive(Debug)]
pub struct ExpiryManager {
    config: ExpiryConfig,
    /// Deadline -> set of keys (for efficient expiry scanning)
    deadlines: Arc<DashMap<Deadline, Vec<Bytes>>>,
    /// Key -> deadline (for O(1) lookup)
    key_deadlines: Arc<DashMap<Bytes, Deadline>>,
    /// Keys that have expired and been cleaned up (for is_expired checks)
    expired_keys: Arc<DashMap<Bytes, ()>>,
    /// Pending expirations to process
    pending: Mutex<Vec<Bytes>>,
    /// Shutdown signal
    shutdown: Arc<Notify>,
    /// Background task handle
    _task: tokio::task::JoinHandle<()>,
}

impl ExpiryManager {
    /// Create a new expiry manager
    pub fn new(config: ExpiryConfig) -> Self {
        let shutdown = Arc::new(Notify::new());
        let shutdown_clone = shutdown.clone();

        let deadlines = Arc::new(DashMap::new());
        let key_deadlines = Arc::new(DashMap::new());
        let expired_keys = Arc::new(DashMap::new());

        let task = tokio::spawn(Self::run_expiry_loop(
            config.clone(),
            deadlines.clone(),
            key_deadlines.clone(),
            expired_keys.clone(),
            shutdown_clone,
        ));

        Self {
            config,
            deadlines,
            key_deadlines,
            expired_keys,
            pending: Mutex::new(Vec::new()),
            shutdown,
            _task: task,
        }
    }

    /// Set expiry for a key
    pub fn set_expiry(&self, key: Bytes, deadline: Deadline) {
        // Remove old deadline if exists
        if let Some((_, old_deadline)) = self.key_deadlines.remove(&key) {
            if let Some(mut keys) = self.deadlines.get_mut(&old_deadline) {
                keys.retain(|k| k != &key);
                if keys.is_empty() {
                    drop(keys);
                    self.deadlines.remove(&old_deadline);
                }
            }
        }

        // Add new deadline
        self.key_deadlines.insert(key.clone(), deadline);
        self.deadlines.entry(deadline).or_default().push(key);
    }

    /// Remove expiry for a key
    pub fn remove_expiry(&self, key: &Bytes) -> Option<Deadline> {
        if let Some((_, deadline)) = self.key_deadlines.remove(key) {
            if let Some(mut keys) = self.deadlines.get_mut(&deadline) {
                keys.retain(|k| k != key);
                if keys.is_empty() {
                    drop(keys);
                    self.deadlines.remove(&deadline);
                }
            }
            Some(deadline)
        } else {
            None
        }
    }

    /// Get expiry for a key
    pub fn get_expiry(&self, key: &Bytes) -> Option<Deadline> {
        self.key_deadlines.get(key).map(|d| *d)
    }

    /// Check if key is expired
    pub fn is_expired(&self, key: &Bytes) -> bool {
        // Check if key was already expired and cleaned up
        if self.expired_keys.contains_key(key) {
            return true;
        }
        self.key_deadlines.get(key)
            .map(|d| d.is_expired(Instant::now()))
            .unwrap_or(false)
    }

    /// Get TTL for a key
    pub fn ttl(&self, key: &Bytes) -> Option<Duration> {
        self.key_deadlines.get(key).and_then(|d| d.ttl())
    }

    /// Get PTTL for a key (milliseconds, -2 if not exist, -1 if no expiry)
    pub fn pttl(&self, key: &Bytes) -> i64 {
        self.key_deadlines.get(key)
            .map(|d| d.pttl())
            .unwrap_or(-2)
    }

    /// Get keys expiring before the given deadline
    pub fn keys_expiring_before(&self, deadline: Deadline) -> Vec<Bytes> {
        let mut result = Vec::new();
        for entry in self.deadlines.iter() {
            if *entry.key() <= deadline {
                result.extend(entry.value().clone());
            }
        }
        result
    }

    /// Process expired keys (called by active expiry cycle)
    pub fn process_expired(&self, limit: usize) -> Vec<Bytes> {
        let _now = Instant::now();
        let now_deadline = Deadline::at_millis(current_time_ms());
        let mut expired = Vec::new();

        // Collect expired deadlines
        let mut to_remove = Vec::new();
        for entry in self.deadlines.iter() {
            if *entry.key() <= now_deadline {
                expired.extend(entry.value().clone());
                to_remove.push(*entry.key());
            }
        }

        // Remove expired deadlines
        for deadline in to_remove {
            if let Some((_, keys)) = self.deadlines.remove(&deadline) {
                for key in keys {
                    self.key_deadlines.remove(&key);
                }
            }
        }

        // Limit results
        expired.truncate(limit);
        expired
    }

    /// Active expiry cycle - processes expired keys
    async fn run_expiry_loop(
        config: ExpiryConfig,
        deadlines: Arc<DashMap<Deadline, Vec<Bytes>>>,
        key_deadlines: Arc<DashMap<Bytes, Deadline>>,
        expired_keys: Arc<DashMap<Bytes, ()>>,
        shutdown: Arc<Notify>,
    ) {
        let mut slow_interval = interval(config.active_expire_cycle_slow);
        let mut fast_interval = interval(config.active_expire_cycle_fast);
        let mut in_fast_mode = false;
        let mut consecutive_fast = 0;

        loop {
            tokio::select! {
                _ = shutdown.notified() => break,
                _ = slow_interval.tick(), if !in_fast_mode => {
                    let processed = Self::run_expiry_cycle(
                        &config,
                        &deadlines,
                        &key_deadlines,
                        &expired_keys,
                        false,
                    ).await;

                    if processed > config.active_expire_effort as usize {
                        in_fast_mode = true;
                        fast_interval = interval(config.active_expire_cycle_fast);
                        consecutive_fast = 0;
                    }
                }
                _ = fast_interval.tick(), if in_fast_mode => {
                    let processed = Self::run_expiry_cycle(
                        &config,
                        &deadlines,
                        &key_deadlines,
                        &expired_keys,
                        true,
                    ).await;

                    consecutive_fast += 1;
                    if processed < config.active_expire_effort as usize || consecutive_fast >= 100 {
                        in_fast_mode = false;
                        slow_interval = interval(config.active_expire_cycle_slow);
                    }
                }
            }
        }
    }

    /// Run a single expiry cycle
    async fn run_expiry_cycle(
        config: &ExpiryConfig,
        deadlines: &DashMap<Deadline, Vec<Bytes>>,
        key_deadlines: &DashMap<Bytes, Deadline>,
        expired_keys: &DashMap<Bytes, ()>,
        fast: bool,
    ) -> usize {
        let _now = Instant::now();
        let now_deadline = Deadline::at_millis(current_time_ms());
        let mut processed = 0;
        let mut to_remove = Vec::new();

        // Find expired deadlines
        for entry in deadlines.iter() {
            if *entry.key() <= now_deadline {
                processed += entry.value().len();
                to_remove.push(*entry.key());
            }
        }

        // Remove expired deadlines
        for deadline in to_remove {
            if let Some((_, keys)) = deadlines.remove(&deadline) {
                for key in keys {
                    key_deadlines.remove(&key);
                    expired_keys.insert(key, ());
                }
            }
        }

        // If we processed a lot, we might be in fast mode
        if fast && processed < config.max_expire_per_cycle / 10 {
            // We're catching up
        }

        processed
    }

    /// Get number of keys with expiry
    pub fn keys_with_expiry(&self) -> usize {
        self.key_deadlines.len()
    }

    /// Get stats
    pub fn stats(&self) -> ExpiryStats {
        let now = current_time_ms();
        let mut expired_count = 0;
        let mut soonest = u64::MAX;

        for entry in self.deadlines.iter() {
            if entry.key().ms <= now {
                expired_count += entry.value().len();
            } else if entry.key().ms < soonest {
                soonest = entry.key().ms;
            }
        }

        ExpiryStats {
            keys_with_expiry: self.key_deadlines.len(),
            expired_pending: expired_count,
            soonest_expiry_ms: if soonest == u64::MAX { None } else { Some(soonest) },
        }
    }

    /// Shutdown the expiry manager
    pub fn shutdown(&self) {
        self.shutdown.notify_waiters();
    }
}

/// Expiry statistics
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ExpiryStats {
    pub keys_with_expiry: usize,
    pub expired_pending: usize,
    pub soonest_expiry_ms: Option<u64>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[tokio::test]
    async fn test_expiry_manager_basic() {
        let manager = ExpiryManager::new(Default::default());

        let key = Bytes::from("test_key");
        let deadline = Deadline::from_now(Duration::from_millis(100));

        manager.set_expiry(key.clone(), deadline);
        assert_eq!(manager.keys_with_expiry(), 1);
        assert!(manager.get_expiry(&key).is_some());
        assert!(!manager.is_expired(&key));

        // Wait for expiry
        tokio::time::sleep(Duration::from_millis(150)).await;

        assert!(manager.is_expired(&key));
        assert_eq!(manager.pttl(&key), -2);
        assert_eq!(manager.pttl(&key), -2);
    }

    #[test]
    fn test_deadline() {
        let deadline = Deadline::at_millis(1000);
        assert_eq!(deadline.as_millis(), 1000);

        let now = Deadline::from_now(Duration::from_millis(0));
        assert!(now.as_millis() > 0);
    }

    #[tokio::test]
    async fn test_remove_expiry() {
        let manager = ExpiryManager::new(Default::default());

        let key = Bytes::from("test_key");
        let deadline = Deadline::from_now(Duration::from_secs(60));

        manager.set_expiry(key.clone(), deadline);
        assert_eq!(manager.keys_with_expiry(), 1);

        manager.remove_expiry(&key);
        assert_eq!(manager.keys_with_expiry(), 0);
        assert!(manager.get_expiry(&key).is_none());
    }

    #[tokio::test]
    async fn test_pttl() {
        let manager = ExpiryManager::new(Default::default());

        let key = Bytes::from("test_key");
        let deadline = Deadline::from_now(Duration::from_millis(1000));

        manager.set_expiry(key.clone(), deadline);

        let pttl = manager.pttl(&key);
        assert!(pttl > 0 && pttl <= 1000);
    }
}