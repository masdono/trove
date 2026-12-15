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

    /// Expired only after its deadline, as in the reference: at exactly the deadline the key is still there.
    pub fn is_expired(&self, now: u64) -> bool {
        self.ms < now
    }

    pub fn ttl(&self, now: u64) -> Option<Duration> {
        (!self.is_expired(now)).then(|| Duration::from_millis(self.ms - now))
    }

    pub fn pttl(&self, now: u64) -> i64 {
        // Key doesn't exist: -2
        self.ttl(now).map_or(-2, |d| d.as_millis() as i64)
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
        assert!(!Deadline::at_millis(1000).is_expired(1000));
        assert!(Deadline::at_millis(1000).is_expired(1001));
        assert_eq!(Deadline::at_millis(1000).pttl(1000), 0);
        assert_eq!(Deadline::at_millis(1000).pttl(1001), -2);
        assert_eq!(Deadline::at_millis(1000).ttl(900), Some(Duration::from_millis(100)));
        assert_eq!(Deadline::at_millis(1000).ttl(1001), None);

        let soon = Deadline::from_now(Duration::from_secs(60));
        let now = current_time_ms();
        assert!(!soon.is_expired(now));
        assert!(soon.pttl(now) > 0 && soon.pttl(now) <= 60_000);
    }
}
