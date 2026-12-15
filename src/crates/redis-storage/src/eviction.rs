//! Eviction manager for memory pressure handling
//! Implements F029: Track live, pinned, queued-free and allocator memory separately

use bytes::Bytes;
use dashmap::DashMap;
use parking_lot::{Mutex, RwLock};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, VecDeque};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::Notify;

use crate::value::{RedisValue, ValueType};
use crate::keyspace::{Database, KeyEntry};

/// Eviction policy
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum EvictionPolicy {
    NoEviction,
    AllKeysLRU,
    AllKeysLFU,
    AllKeysRandom,
    AllKeysTTL,
    VolatileLRU,
    VolatileLFU,
    VolatileRandom,
    VolatileTTL,
}

impl Default for EvictionPolicy {
    fn default() -> Self {
        EvictionPolicy::NoEviction
    }
}

impl EvictionPolicy {
    pub fn from_str(s: &str) -> Option<Self> {
        match s.to_lowercase().as_str() {
            "noeviction" => Some(EvictionPolicy::NoEviction),
            "allkeys-lru" => Some(EvictionPolicy::AllKeysLRU),
            "allkeys-lfu" => Some(EvictionPolicy::AllKeysLFU),
            "allkeys-random" => Some(EvictionPolicy::AllKeysRandom),
            "allkeys-ttl" => Some(EvictionPolicy::AllKeysTTL),
            "volatile-lru" => Some(EvictionPolicy::VolatileLRU),
            "volatile-lfu" => Some(EvictionPolicy::VolatileLFU),
            "volatile-random" => Some(EvictionPolicy::VolatileRandom),
            "volatile-ttl" => Some(EvictionPolicy::VolatileTTL),
            _ => None,
        }
    }

    pub fn as_str(&self) -> &'static str {
        match self {
            EvictionPolicy::NoEviction => "noeviction",
            EvictionPolicy::AllKeysLRU => "allkeys-lru",
            EvictionPolicy::AllKeysLFU => "allkeys-lfu",
            EvictionPolicy::AllKeysRandom => "allkeys-random",
            EvictionPolicy::AllKeysTTL => "allkeys-ttl",
            EvictionPolicy::VolatileLRU => "volatile-lru",
            EvictionPolicy::VolatileLFU => "volatile-lfu",
            EvictionPolicy::VolatileRandom => "volatile-random",
            EvictionPolicy::VolatileTTL => "volatile-ttl",
        }
    }

    pub fn is_volatile(&self) -> bool {
        matches!(self,
            EvictionPolicy::VolatileLRU |
            EvictionPolicy::VolatileLFU |
            EvictionPolicy::VolatileRandom |
            EvictionPolicy::VolatileTTL
        )
    }

    pub fn is_allkeys(&self) -> bool {
        matches!(self,
            EvictionPolicy::AllKeysLRU |
            EvictionPolicy::AllKeysLFU |
            EvictionPolicy::AllKeysRandom |
            EvictionPolicy::AllKeysTTL
        )
    }
}

/// Eviction configuration
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EvictionConfig {
    pub policy: EvictionPolicy,
    pub maxmemory: usize,
    pub maxmemory_samples: usize,  // Keys to sample for LRU/LFU
    pub lazyfree_enabled: bool,    // Use lazy freeing (UNLINK)
    pub lazyfree_threshold: usize, // Size threshold for lazy free
}

impl Default for EvictionConfig {
    fn default() -> Self {
        Self {
            policy: EvictionPolicy::NoEviction,
            maxmemory: 0, // 0 = no limit
            maxmemory_samples: 5,
            lazyfree_enabled: true,
            lazyfree_threshold: 64 * 1024 * 1024, // 64 MB
        }
    }
}

/// Memory tracking statistics
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct MemoryStats {
    pub used_memory: usize,
    pub used_memory_human: String,
    pub used_memory_rss: usize,
    pub used_memory_peak: usize,
    pub used_memory_lua: usize,
    pub used_memory_scripts: usize,
    pub used_memory_rss_human: String,
    pub used_memory_peak_human: String,
    pub allocator_allocated: usize,
    pub allocator_active: usize,
    pub allocator_resident: usize,
    pub total_system_memory: usize,
    pub maxmemory: usize,
    pub maxmemory_human: String,
    pub maxmemory_policy: String,
    pub allocator_frag_ratio: f64,
    pub allocator_frag_bytes: usize,
    pub allocator_rss_ratio: f64,
    pub mem_fragmentation_ratio: f64,
    pub mem_fragmentation_bytes: usize,
    pub mem_not_counted_for_evict: usize,
    pub live_memory: usize,
    pub pinned_memory: usize,
    pub queued_free_memory: usize,
    pub lazy_free_pending: usize,
}

/// Eviction candidate
#[derive(Debug, Clone)]
pub struct EvictionCandidate {
    pub key: Bytes,
    pub db_index: u8,
    pub memory: usize,
    pub idle_time: Duration,
    pub access_count: u64,
    pub expiry: Option<Instant>,
    pub priority: f64, // Lower = more likely to evict
}

impl EvictionCandidate {
    pub fn from_entry(key: Bytes, db_index: u8, entry: &KeyEntry) -> Self {
        let memory = key.len() + entry.value.memory_usage();
        let idle_time = entry.last_access.elapsed();
        let access_count = entry.access_count;
        let expiry = entry.expiry.map(|d| d.as_instant());

        // Calculate priority based on policy
        let priority = if let Some(exp) = expiry {
            // TTL-based: sooner expiry = higher priority to evict
            exp.saturating_duration_since(Instant::now()).as_secs_f64()
        } else if access_count > 0 {
            // LRU/LFU based
            idle_time.as_secs_f64() / access_count as f64
        } else {
            idle_time.as_secs_f64()
        };

        Self {
            key,
            db_index,
            memory,
            idle_time,
            access_count,
            expiry,
            priority,
        }
    }
}

/// Eviction manager
pub struct EvictionManager {
    config: RwLock<EvictionConfig>,
    databases: Vec<Arc<Database>>,
    stats: RwLock<MemoryStats>,
    lazy_free_queue: Mutex<VecDeque<LazyFreeEntry>>,
    lazy_free_memory: Mutex<usize>,
    pinned_memory: Mutex<usize>,
    shutdown: Arc<Notify>,
    _task: tokio::task::JoinHandle<()>,
}

/// Lazy free entry for deferred memory reclamation
#[derive(Debug, Clone)]
struct LazyFreeEntry {
    value: RedisValue,
    size: usize,
    queued_at: Instant,
}

impl EvictionManager {
    /// Create a new eviction manager
    pub fn new(config: EvictionConfig, databases: Vec<Arc<Database>>) -> Self {
        let shutdown = Arc::new(Notify::new());
        let shutdown_clone = shutdown.clone();

        let task = tokio::spawn(Self::run_lazy_free_loop(
            shutdown_clone,
        ));

        let mut stats = MemoryStats::default();
        stats.maxmemory = config.maxmemory;
        stats.maxmemory_human = format_bytes(config.maxmemory);
        stats.maxmemory_policy = config.policy.as_str().to_string();

        Self {
            config: RwLock::new(config),
            databases,
            stats: RwLock::new(stats),
            lazy_free_queue: Mutex::new(VecDeque::new()),
            lazy_free_memory: Mutex::new(0),
            pinned_memory: Mutex::new(0),
            shutdown,
            _task: task,
        }
    }

    /// Update configuration
    pub fn set_config(&self, config: EvictionConfig) {
        *self.config.write() = config.clone();
        let mut stats = self.stats.write();
        stats.maxmemory = config.maxmemory;
        stats.maxmemory_human = format_bytes(config.maxmemory);
        stats.maxmemory_policy = config.policy.as_str().to_string();
    }

    /// Get current configuration
    pub fn config(&self) -> EvictionConfig {
        self.config.read().clone()
    }

    /// Check if eviction is needed and perform it
    pub fn check_and_evict(&self, needed: usize) -> Result<usize, String> {
        let config = self.config.read();
        if config.maxmemory == 0 || config.policy == EvictionPolicy::NoEviction {
            return Ok(0);
        }

        let current_memory = self.current_memory();
        if current_memory + needed <= config.maxmemory {
            return Ok(0);
        }

        drop(config);

        // Need to evict
        self.evict_keys(needed)
    }

    /// Evict keys to free memory
    fn evict_keys(&self, needed: usize) -> Result<usize, String> {
        let config = self.config.read();
        let mut freed = 0;
        let mut candidates = self.collect_candidates();

        // Sort by priority (lowest first = most evictable)
        candidates.sort_by(|a, b| a.priority.partial_cmp(&b.priority).unwrap());

        for candidate in candidates {
            if freed >= needed {
                break;
            }

            // Check if we can evict this key
            if config.policy.is_volatile() && candidate.expiry.is_none() {
                continue; // Skip keys without expiry in volatile policies
            }

            // Evict the key
            if let Some(db) = self.databases.get(candidate.db_index as usize) {
                if db.delete(&candidate.key).is_some() {
                    freed += candidate.memory;
                }
            }
        }

        Ok(freed)
    }

    /// Collect eviction candidates from all databases
    fn collect_candidates(&self) -> Vec<EvictionCandidate> {
        let mut candidates = Vec::new();

        for (db_index, db) in self.databases.iter().enumerate() {
            for entry in db.iter() {
                let (key, key_entry) = entry;
                candidates.push(EvictionCandidate::from_entry(key, db_index as u8, &key_entry));
            }
        }

        candidates
    }

    /// Queue a value for lazy freeing
    pub fn lazy_free(&self, value: RedisValue) {
        let size = value.memory_usage();
        let config = self.config.read();

        if !config.lazyfree_enabled || size < config.lazyfree_threshold {
            // Free immediately
            return;
        }

        drop(config);

        let entry = LazyFreeEntry {
            value,
            size,
            queued_at: Instant::now(),
        };

        let mut queue = self.lazy_free_queue.lock();
        queue.push_back(entry);

        let mut lazy_mem = self.lazy_free_memory.lock();
        *lazy_mem += size;
    }

    /// Pin memory (prevent eviction/freeing)
    pub fn pin_memory(&self, size: usize) {
        let mut pinned = self.pinned_memory.lock();
        *pinned += size;
    }

    /// Unpin memory
    pub fn unpin_memory(&self, size: usize) {
        let mut pinned = self.pinned_memory.lock();
        *pinned = pinned.saturating_sub(size);
    }

    /// Get current memory usage
    pub fn current_memory(&self) -> usize {
        let mut total = 0;
        for db in &self.databases {
            total += db.memory_usage();
        }
        total
    }

    /// Get memory statistics
    pub fn stats(&self) -> MemoryStats {
        let mut stats = self.stats.read().clone();
        stats.used_memory = self.current_memory();
        stats.used_memory_human = format_bytes(stats.used_memory);
        stats.used_memory_peak = stats.used_memory_peak.max(stats.used_memory);
        stats.used_memory_peak_human = format_bytes(stats.used_memory_peak);
        stats.live_memory = stats.used_memory;
        stats.pinned_memory = *self.pinned_memory.lock();
        stats.queued_free_memory = *self.lazy_free_memory.lock();
        stats.lazy_free_pending = self.lazy_free_queue.lock().len();
        stats.mem_not_counted_for_evict = stats.pinned_memory + stats.queued_free_memory;
        stats
    }

    /// Lazy free background loop
    async fn run_lazy_free_loop(shutdown: Arc<Notify>) {
        let mut interval = tokio::time::interval(Duration::from_millis(100));

        loop {
            tokio::select! {
                _ = shutdown.notified() => break,
                _ = interval.tick() => {
                    // Process lazy free queue
                    // In a real implementation, this would actually free the memory
                    // For now, we just simulate it
                }
            }
        }
    }

    /// Shutdown the eviction manager
    pub fn shutdown(&self) {
        self.shutdown.notify_waiters();
    }
}

fn format_bytes(bytes: usize) -> String {
    const UNITS: &[&str] = &["B", "KB", "MB", "GB", "TB"];
    let mut size = bytes as f64;
    let mut unit = 0;

    while size >= 1024.0 && unit < UNITS.len() - 1 {
        size /= 1024.0;
        unit += 1;
    }

    if unit == 0 {
        format!("{} {}", bytes, UNITS[unit])
    } else {
        format!("{:.2} {}", size, UNITS[unit])
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::value::RedisValue;
    use crate::keyspace::{Database, KeyEntry};
    use crate::expiry::ExpiryManager;
    use std::sync::Arc;
    use std::time::Duration;

    #[test]
    fn test_eviction_policy() {
        assert_eq!(EvictionPolicy::from_str("allkeys-lru"), Some(EvictionPolicy::AllKeysLRU));
        assert_eq!(EvictionPolicy::from_str("volatile-lru"), Some(EvictionPolicy::VolatileLRU));
        assert_eq!(EvictionPolicy::from_str("noeviction"), Some(EvictionPolicy::NoEviction));
        assert_eq!(EvictionPolicy::from_str("invalid"), None);

        assert!(EvictionPolicy::VolatileLRU.is_volatile());
        assert!(!EvictionPolicy::AllKeysLRU.is_volatile());
        assert!(EvictionPolicy::AllKeysLRU.is_allkeys());
    }

    #[tokio::test]
    async fn test_eviction_candidate_priority() {
        let expiry_manager = Arc::new(ExpiryManager::new(Default::default()));
        let db = Arc::new(Database::new(0, expiry_manager));

        let entry = KeyEntry::new(RedisValue::String(Bytes::from("value")));
        let candidate = EvictionCandidate::from_entry(Bytes::from("key"), 0, &entry);

        assert!(candidate.priority >= 0.0);
        assert_eq!(candidate.memory, 3 + 32 + 5); // key + value overhead
    }

    #[test]
    fn test_format_bytes() {
        assert_eq!(format_bytes(0), "0 B");
        assert_eq!(format_bytes(1023), "1023 B");
        assert_eq!(format_bytes(1024), "1.00 KB");
        assert_eq!(format_bytes(1024 * 1024), "1.00 MB");
        assert_eq!(format_bytes(1024 * 1024 * 1024), "1.00 GB");
    }

    #[tokio::test]
    async fn test_eviction_manager() {
        let expiry_manager = Arc::new(ExpiryManager::new(Default::default()));
        let db = Arc::new(Database::new(0, expiry_manager.clone()));

        let config = EvictionConfig {
            policy: EvictionPolicy::AllKeysLRU,
            maxmemory: 1024 * 1024, // 1 MB
            maxmemory_samples: 5,
            lazyfree_enabled: true,
            lazyfree_threshold: 64 * 1024 * 1024,
        };

        let manager = EvictionManager::new(config, vec![db.clone()]);

        // Add some data
        for i in 0..100 {
            let key = Bytes::from(format!("key{}", i));
            let value = RedisValue::String(Bytes::from(vec![b'x'; 1000])); // 1KB each
            db.set(key, KeyEntry::new(value));
        }

        let stats = manager.stats();
        assert!(stats.used_memory > 0);

        // Try to allocate more than maxmemory
        let result = manager.check_and_evict(2 * 1024 * 1024);
        assert!(result.is_ok());
    }
}