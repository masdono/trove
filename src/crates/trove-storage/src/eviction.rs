//! Eviction policies for memory pressure handling
//! Implements F029: Implement noeviction and reference eviction policies

use serde::{Deserialize, Serialize};

use crate::keyspace::KeyEntry;

/// Eviction policy
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum EvictionPolicy {
    #[default]
    NoEviction,
    AllKeysLRU,
    AllKeysLFU,
    AllKeysRandom,
    VolatileLRU,
    VolatileLFU,
    VolatileRandom,
    VolatileTTL,
}

impl EvictionPolicy {
    pub fn from_str(s: &str) -> Option<Self> {
        match s.to_lowercase().as_str() {
            "noeviction" => Some(EvictionPolicy::NoEviction),
            "allkeys-lru" => Some(EvictionPolicy::AllKeysLRU),
            "allkeys-lfu" => Some(EvictionPolicy::AllKeysLFU),
            "allkeys-random" => Some(EvictionPolicy::AllKeysRandom),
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
            EvictionPolicy::VolatileLRU => "volatile-lru",
            EvictionPolicy::VolatileLFU => "volatile-lfu",
            EvictionPolicy::VolatileRandom => "volatile-random",
            EvictionPolicy::VolatileTTL => "volatile-ttl",
        }
    }

    /// Only keys with a deadline may be evicted
    pub fn is_volatile(&self) -> bool {
        matches!(
            self,
            EvictionPolicy::VolatileLRU
                | EvictionPolicy::VolatileLFU
                | EvictionPolicy::VolatileRandom
                | EvictionPolicy::VolatileTTL
        )
    }

    /// How strongly the policy wants this key gone; the highest score is evicted first
    pub(crate) fn score(&self, entry: &KeyEntry) -> f64 {
        match self {
            EvictionPolicy::NoEviction => 0.0,
            EvictionPolicy::AllKeysLRU | EvictionPolicy::VolatileLRU => entry.last_access.elapsed().as_secs_f64(),
            // ponytail: plain counter without decay; add Redis' logarithmic decay if old hot keys linger.
            EvictionPolicy::AllKeysLFU | EvictionPolicy::VolatileLFU => -(entry.access_count as f64),
            EvictionPolicy::AllKeysRandom | EvictionPolicy::VolatileRandom => rand::random(),
            EvictionPolicy::VolatileTTL => -(entry.expiry.map_or(u64::MAX, |d| d.as_millis()) as f64),
        }
    }
}

/// Eviction configuration
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EvictionConfig {
    pub policy: EvictionPolicy,
    pub maxmemory: usize,         // 0 = no limit
    pub maxmemory_samples: usize, // Keys to sample per eviction
}

impl Default for EvictionConfig {
    fn default() -> Self {
        Self { policy: EvictionPolicy::NoEviction, maxmemory: 0, maxmemory_samples: 5 }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_eviction_policy() {
        for name in ["noeviction", "allkeys-lru", "allkeys-lfu", "allkeys-random", "volatile-lru", "volatile-lfu", "volatile-random", "volatile-ttl"] {
            assert_eq!(EvictionPolicy::from_str(name).unwrap().as_str(), name);
        }
        assert_eq!(EvictionPolicy::from_str("invalid"), None);
        assert!(EvictionPolicy::VolatileLRU.is_volatile());
        assert!(!EvictionPolicy::AllKeysLRU.is_volatile());
    }
}
