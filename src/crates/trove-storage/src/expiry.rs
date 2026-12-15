//! Absolute expiry deadlines
//! Implements F027: Store absolute millisecond deadlines and implement TTL command options

use std::time::{Duration, SystemTime, UNIX_EPOCH};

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

    pub fn is_expired(&self) -> bool {
        self.ms <= current_time_ms()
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

pub fn current_time_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_deadline() {
        assert!(Deadline::at_millis(1000).is_expired());
        assert_eq!(Deadline::at_millis(1000).pttl(), -2);

        let soon = Deadline::from_now(Duration::from_secs(60));
        assert!(!soon.is_expired());
        assert!(soon.pttl() > 0 && soon.pttl() <= 60_000);
    }
}
