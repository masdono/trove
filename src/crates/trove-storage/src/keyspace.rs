//! Keyspace implementation with ordered mutation executor
//! Implements F009: Build ordered mutation executor, dictionary and expiry metadata

use bytes::Bytes;
use indexmap::{IndexMap, IndexSet};
use parking_lot::{Mutex, RwLock, RwLockWriteGuard};
use rand::{seq::IteratorRandom, Rng};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;
use std::time::Instant;

use crate::eviction::{EvictionConfig, EvictionPolicy};
use crate::expiry::Deadline;
use crate::journal::{Appended, Batch, BatchEntry, Journal, JournalError};
use crate::value::TroveValue;

/// Database index (0-15)
pub type DbIndex = u8;

/// Keyspace configuration
#[derive(Debug, Clone)]
pub struct KeyspaceConfig {
    pub max_databases: u8,
    pub default_database: DbIndex,
    pub max_key_size: usize,
    pub max_value_size: usize,
}

impl Default for KeyspaceConfig {
    fn default() -> Self {
        Self {
            max_databases: 16,
            default_database: 0,
            max_key_size: 512 * 1024 * 1024, // 512 MB
            max_value_size: 512 * 1024 * 1024, // 512 MB
        }
    }
}

/// Key entry with metadata
#[derive(Debug, Clone)]
pub struct KeyEntry {
    pub value: TroveValue,
    pub expiry: Option<Deadline>, // Absolute deadline
    pub version: u64,             // For optimistic locking (WATCH)
    pub last_access: Instant,     // For LRU/LFU
    pub access_count: u64,        // For LFU
    pub created_at: Instant,
    pub flags: u32,               // Key flags
}

impl KeyEntry {
    pub fn new(value: TroveValue) -> Self {
        let now = Instant::now();
        Self {
            value,
            expiry: None,
            version: 1,
            last_access: now,
            access_count: 1,
            created_at: now,
            flags: 0,
        }
    }

    pub fn with_expiry(value: TroveValue, deadline: Deadline) -> Self {
        let mut entry = Self::new(value);
        entry.expiry = Some(deadline);
        entry
    }

    pub fn is_expired(&self, now: u64) -> bool {
        self.expiry.is_some_and(|d| d.is_expired(now))
    }

    pub fn touch(&mut self) {
        self.last_access = Instant::now();
        self.access_count += 1;
    }
}

/// Estimated bytes used by a key, its value and the index entry
fn entry_size(key: &Bytes, entry: &KeyEntry) -> usize {
    key.len() + entry.value.memory_usage() + 64
}

#[derive(Debug, Default)]
struct Data {
    // ponytail: insertion order doubles as the SCAN and random-sampling index.
    keys: IndexMap<Bytes, KeyEntry>,
    deadlines: BTreeSet<(Deadline, Bytes)>,
    /// The same keys by position, for fair random sampling
    volatile: IndexSet<Bytes>,
    /// Of all `deadlines`, for their average
    deadline_sum: u128,
    memory: usize,
}

impl Data {
    fn insert(&mut self, key: Bytes, entry: KeyEntry) -> Option<KeyEntry> {
        self.memory += entry_size(&key, &entry);
        if let Some(deadline) = entry.expiry {
            if self.deadlines.insert((deadline, key.clone())) {
                self.deadline_sum += u128::from(deadline.as_millis());
            }
            self.volatile.insert(key.clone());
        }
        let new_deadline = entry.expiry;
        let old = self.keys.insert(key.clone(), entry)?;
        self.memory -= entry_size(&key, &old);
        if new_deadline.is_none() {
            self.volatile.swap_remove(&key);
        }
        if old.expiry != new_deadline {
            self.forget_deadline(key, &old);
        }
        Some(old)
    }

    fn remove(&mut self, key: &[u8]) -> Option<KeyEntry> {
        // swap_remove moves the last key down; see `Database::scan` for why that is safe.
        let (key, old) = self.keys.swap_remove_entry(key)?;
        self.memory -= entry_size(&key, &old);
        self.volatile.swap_remove(&key);
        self.forget_deadline(key, &old);
        Some(old)
    }

    fn forget_deadline(&mut self, key: Bytes, entry: &KeyEntry) {
        if let Some(deadline) = entry.expiry {
            if self.deadlines.remove(&(deadline, key)) {
                self.deadline_sum -= u128::from(deadline.as_millis());
            }
        }
    }
}

/// Database within keyspace
#[derive(Debug)]
pub struct Database {
    index: DbIndex,
    data: RwLock<Data>,
}

impl Database {
    pub fn new(index: DbIndex) -> Self {
        Self { index, data: RwLock::default() }
    }

    pub fn index(&self) -> DbIndex {
        self.index
    }

    /// Get a live key and record the access for LRU/LFU
    pub fn get(&self, key: &[u8], now: u64) -> Option<KeyEntry> {
        let mut data = self.data.write();
        let entry = data.keys.get_mut(key).filter(|e| !e.is_expired(now))?;
        entry.touch();
        Some(entry.clone())
    }

    /// Get a live key without counting it as an access
    pub fn peek(&self, key: &[u8], now: u64) -> Option<KeyEntry> {
        self.data.read().keys.get(key).filter(|e| !e.is_expired(now)).cloned()
    }

    /// Check if a live key exists
    pub fn exists(&self, key: &[u8], now: u64) -> bool {
        self.data.read().keys.get(key).is_some_and(|e| !e.is_expired(now))
    }

    /// Set a key and return the old entry, expired or not, so the caller can account for it.
    /// Not public: a write that skips `Keyspace::commit` is not journaled.
    pub(crate) fn set(&self, key: Bytes, entry: KeyEntry) -> Option<KeyEntry> {
        self.data.write().insert(key, entry)
    }

    /// Delete a key and return the old entry, expired or not. Not public, for the same reason as `set`.
    pub(crate) fn delete(&self, key: &[u8]) -> Option<KeyEntry> {
        self.data.write().remove(key)
    }

    /// Examine about `count` keys and return those that match the pattern and that `keep` accepts,
    /// plus the next cursor. The pattern `*` is no pattern. Expired keys are left to `keep`, which
    /// sees only keys that match.
    ///
    /// The walk goes from the last position down to 0. Removing a key moves the last key
    /// into its place, and new keys go to the end, so a key that exists for the whole
    /// scan is never moved out of the part that is still to be visited.
    pub fn scan(&self, cursor: u64, pattern: Option<&[u8]>, count: usize, mut keep: impl FnMut(&KeyEntry) -> bool) -> (u64, Vec<Bytes>) {
        let pattern = pattern.filter(|p| *p != b"*");
        let data = self.data.read();
        let end = match cursor {
            0 => data.keys.len(),
            c => data.keys.len().min(usize::try_from(c).unwrap_or(usize::MAX)),
        };
        let start = end.saturating_sub(count.max(1));
        let keys = (start..end)
            .rev()
            .filter_map(|i| data.keys.get_index(i))
            .filter(|(key, entry)| pattern.is_none_or(|p| glob_match(key, p)) && keep(entry))
            .map(|(key, _)| key.clone())
            .collect();
        (start as u64, keys)
    }

    /// Pick a random live key
    pub fn random_key(&self, now: u64) -> Option<Bytes> {
        let data = self.data.read();
        let len = data.keys.len();
        if len == 0 {
            return None;
        }
        let mut rng = rand::thread_rng();
        // Probing is fast; walking all keys is only needed when nearly all have expired.
        (0..100)
            .filter_map(|_| data.keys.get_index(rng.gen_range(0..len)))
            .find(|(_, entry)| !entry.is_expired(now))
            .or_else(|| data.keys.iter().filter(|(_, entry)| !entry.is_expired(now)).choose(&mut rng))
            .map(|(key, _)| key.clone())
    }

    /// Number of keys, including expired ones that are not pruned yet (like DBSIZE)
    pub fn len(&self) -> usize {
        self.data.read().keys.len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Number of keys with a deadline
    pub fn keys_with_expiry(&self) -> usize {
        self.data.read().deadlines.len()
    }

    /// Average time left of the live keys with a deadline in ms, 0 without any
    pub fn average_ttl(&self, now: u64) -> u64 {
        let data = self.data.read();
        let (mut sum, mut count) = (data.deadline_sum, data.deadlines.len() as u128);
        // ponytail: walks the keys that are expired but not swept yet; sum them in the sweep if INFO gets slow
        for (deadline, _) in data.deadlines.iter().take_while(|(d, _)| d.is_expired(now)) {
            sum -= u128::from(deadline.as_millis());
            count -= 1;
        }
        sum.checked_div(count).map_or(0, |average| average as u64 - now)
    }

    /// Get memory usage estimate
    pub fn memory_usage(&self) -> usize {
        self.data.read().memory
    }

    /// Copy all live entries (for snapshotting)
    pub fn iter(&self, now: u64) -> impl Iterator<Item = (Bytes, KeyEntry)> {
        let data = self.data.read();
        let entries: Vec<_> = data.keys.iter().filter(|(_, e)| !e.is_expired(now)).map(|(k, e)| (k.clone(), e.clone())).collect();
        entries.into_iter()
    }

    fn due_keys(&self, limit: usize, now: u64) -> Vec<Bytes> {
        self.data.read().deadlines.iter().take_while(|(d, _)| d.is_expired(now)).take(limit).map(|(_, k)| k.clone()).collect()
    }

    /// Sample keys and return the one the policy would drop first, with its score (higher goes first)
    fn eviction_candidate(&self, policy: EvictionPolicy, samples: usize) -> Option<(f64, Bytes)> {
        let data = self.data.read();
        let len = data.keys.len();
        let samples = samples.max(1);
        let mut rng = rand::thread_rng();
        let sampled: Vec<&Bytes> = if policy == EvictionPolicy::VolatileTTL {
            data.deadlines.iter().take(1).map(|(_, k)| k).collect()
        } else if policy.is_volatile() {
            let len = data.volatile.len();
            if len <= samples {
                data.volatile.iter().collect()
            } else {
                (0..samples).filter_map(|_| data.volatile.get_index(rng.gen_range(0..len))).collect()
            }
        } else if len <= samples {
            data.keys.keys().collect()
        } else {
            (0..samples).filter_map(|_| data.keys.get_index(rng.gen_range(0..len))).map(|(k, _)| k).collect()
        };
        sampled
            .into_iter()
            .filter_map(|key| Some((policy.score(data.keys.get(key)?), key.clone())))
            .max_by(|a, b| a.0.total_cmp(&b.0))
    }
}

/// Redis glob matching on raw bytes: `*`, `?`, `[a-z]`, `[^a]` and `\` escapes
pub fn glob_match(text: &[u8], pattern: &[u8]) -> bool {
    matches(text, pattern, |byte| byte)
}

/// The same in any case
pub fn glob_match_nocase(text: &[u8], pattern: &[u8]) -> bool {
    matches(text, pattern, |byte| byte.to_ascii_lowercase())
}

fn matches(text: &[u8], pattern: &[u8], fold: fn(u8) -> u8) -> bool {
    // As in Redis, empty text matches only the empty pattern, not even `*`.
    if text.is_empty() {
        return pattern.is_empty();
    }
    let (mut t, mut p) = (0, 0);
    let mut star: Option<(usize, usize)> = None;
    let mut stars = 0;
    while t < text.len() {
        let step = match pattern.get(p) {
            Some(b'*') => {
                // As in Redis, a pattern with more than 1,000 stars matches nothing; repeated ones and the last one do not count.
                stars += usize::from(pattern.get(p + 1).is_some_and(|next| *next != b'*'));
                if stars > 1000 {
                    return false;
                }
                star = Some((p, t));
                p += 1;
                continue;
            }
            Some(b'?') => Some(1),
            Some(b'[') => {
                let (matched, used) = match_class(&pattern[p..], text[t], fold);
                matched.then_some(used)
            }
            Some(b'\\') if p + 1 < pattern.len() => (fold(pattern[p + 1]) == fold(text[t])).then_some(2),
            Some(c) => (fold(*c) == fold(text[t])).then_some(1),
            None => None,
        };
        match (step, star) {
            (Some(used), _) => {
                p += used;
                t += 1;
            }
            // Let the last star swallow one more byte and retry.
            (None, Some((star_p, star_t))) => {
                star = Some((star_p, star_t + 1));
                p = star_p + 1;
                t = star_t + 1;
            }
            (None, None) => return false,
        }
    }
    pattern[p..].iter().all(|c| *c == b'*')
}

/// Match one byte against a `[...]` class; returns the result and the class length
fn match_class(pattern: &[u8], byte: u8, fold: fn(u8) -> u8) -> (bool, usize) {
    let mut i = 1;
    let negate = pattern.get(i) == Some(&b'^');
    if negate {
        i += 1;
    }
    let mut matched = false;
    while i < pattern.len() && pattern[i] != b']' {
        if pattern[i] == b'\\' && i + 1 < pattern.len() {
            // As in Redis, an escaped one counts only in its own case.
            matched |= pattern[i + 1] == byte;
            i += 2;
        } else if i + 2 < pattern.len() && pattern[i + 1] == b'-' {
            // As in Redis, chars are signed, so a bound of 0x80 or more is below 'a'.
            // It puts them in order before it folds them.
            let (a, b) = (pattern[i] as i8, pattern[i + 2] as i8);
            let fold = |byte: i8| fold(byte as u8) as i8;
            matched |= (fold(a.min(b))..=fold(a.max(b))).contains(&fold(byte as i8));
            i += 3;
        } else {
            matched |= fold(pattern[i]) == fold(byte);
            i += 1;
        }
    }
    (matched != negate, (i + 1).min(pattern.len()))
}

/// Keyspace - manages multiple databases
pub struct Keyspace {
    config: KeyspaceConfig,
    databases: Vec<Arc<Database>>,
    journal: Arc<Journal>,
    /// Keeps journal order and memory order identical
    commit_lock: Mutex<()>,
}

impl Keyspace {
    /// Create a keyspace and rebuild its contents from the journal
    pub fn new(config: KeyspaceConfig, journal: Arc<Journal>) -> Result<Self, JournalError> {
        let databases = (0..config.max_databases).map(|i| Arc::new(Database::new(i))).collect();
        let keyspace = Self { config, databases, journal, commit_lock: Mutex::new(()) };
        keyspace.journal.replay(1, |batch| {
            keyspace.check(&batch)?;
            keyspace.apply(batch.index, &batch.entries);
            Ok(true)
        })?;
        Ok(keyspace)
    }

    fn check(&self, batch: &Batch) -> Result<(), JournalError> {
        match batch.entries.iter().find(|e| e.db as usize >= self.databases.len()) {
            Some(entry) => Err(JournalError::InvalidDatabase(entry.db)),
            None => Ok(()),
        }
    }

    fn apply(&self, index: u64, entries: &[BatchEntry]) {
        // Lock every touched database first, so readers see all of the batch or none of it.
        let touched: BTreeSet<u8> = entries.iter().map(|e| e.db).collect();
        let mut locked: BTreeMap<u8, RwLockWriteGuard<'_, Data>> =
            touched.into_iter().map(|i| (i, self.databases[i as usize].data.write())).collect();
        for entry in entries {
            let db = locked.get_mut(&entry.db).expect("locked above");
            if entry.is_flush() {
                **db = Data::default();
            } else if let Some(value) = &entry.value {
                let mut key_entry = KeyEntry::new(value.detached());
                key_entry.expiry = entry.expiry_ms.map(Deadline::at_millis);
                key_entry.version = index;
                db.insert(Bytes::copy_from_slice(&entry.key), key_entry);
            } else {
                db.remove(&entry.key);
            }
        }
    }

    /// Journal a batch and apply it as one step. The write must not be acknowledged
    /// until `journal().wait_durable(appended)` returns.
    pub fn commit(&self, batch: Batch) -> Result<Appended, JournalError> {
        let _guard = self.commit_lock.lock();
        self.commit_locked(batch)
    }

    fn commit_locked(&self, batch: Batch) -> Result<Appended, JournalError> {
        self.check(&batch)?;
        let entries = batch.entries.clone();
        let appended = self.journal.append(batch)?;
        self.apply(appended.index, &entries);
        Ok(appended)
    }

    /// Execute a mutation batch (ordered, serialized) and wait until it is durable
    pub async fn execute_batch(&self, batch: Batch) -> Result<(), JournalError> {
        let appended = self.commit(batch)?;
        self.journal.wait_durable(appended).await
    }

    /// Delete up to `limit` expired keys per database. Returns how many were deleted, and
    /// whether any database reached `limit`, so that more may be due.
    pub fn sweep_expired(&self, limit: usize, now: u64) -> Result<(usize, bool), JournalError> {
        self.sweep_in_batches(limit, now, 16 << 20)
    }

    /// The deletes go out in batches of at most `batch_bytes` of keys (a larger key gets a batch
    /// of its own), so that a huge sweep is not one huge journal entry.
    fn sweep_in_batches(&self, limit: usize, now: u64, batch_bytes: usize) -> Result<(usize, bool), JournalError> {
        // Commits are blocked meanwhile, so a key renewed just now is never in the list.
        // The public `commit` takes this lock too, hence `commit_locked`.
        let _guard = self.commit_lock.lock();
        let (mut count, mut reached) = (0, false);
        let (mut batch, mut size) = (Batch::new(0, 0), 0);
        for db in &self.databases {
            let due = db.due_keys(limit, now);
            reached |= limit > 0 && due.len() >= limit;
            for key in due {
                if !batch.is_empty() && size + key.len() > batch_bytes {
                    // Not acknowledged to anyone, so there is nothing to wait for.
                    let _ = self.commit_locked(std::mem::replace(&mut batch, Batch::new(0, 0)))?;
                    size = 0;
                }
                size += key.len();
                count += 1;
                batch.add_entry(BatchEntry::delete(key, 0).in_db(db.index));
            }
        }
        if !batch.is_empty() {
            let _ = self.commit_locked(batch)?;
        }
        Ok((count, reached))
    }

    /// Evict keys until `needed` more bytes fit in `maxmemory`.
    /// Returns false when the policy has nothing left to evict.
    ///
    /// Like in Redis this runs before a command, not as part of it: writers that are not
    /// serialized by the caller can together overshoot `maxmemory` by what they write.
    pub fn make_room(&self, config: &EvictionConfig, needed: usize) -> Result<bool, JournalError> {
        if config.maxmemory == 0 {
            return Ok(true);
        }
        // Never empty the database for a request that cannot fit anyway.
        let Some(target) = config.maxmemory.checked_sub(needed) else { return Ok(false) };
        let _guard = self.commit_lock.lock();
        while self.total_memory() > target {
            if config.policy == EvictionPolicy::NoEviction {
                return Ok(false);
            }
            let victim = self
                .databases
                .iter()
                .filter_map(|db| Some((db.index, db.eviction_candidate(config.policy, config.maxmemory_samples)?)))
                .max_by(|a, b| a.1 .0.total_cmp(&b.1 .0));
            let Some((db, (_, key))) = victim else { return Ok(false) };
            let mut batch = Batch::new(0, 0);
            batch.add_entry(BatchEntry::delete(key, 0).in_db(db));
            let _ = self.commit_locked(batch)?;
        }
        Ok(true)
    }

    /// Get database by index
    pub fn database(&self, index: DbIndex) -> Option<Arc<Database>> {
        self.databases.get(index as usize).cloned()
    }

    /// Get default database
    pub fn default_database(&self) -> Arc<Database> {
        self.databases[self.config.default_database as usize].clone()
    }

    /// Get total keys across all databases
    pub fn total_keys(&self) -> usize {
        self.databases.iter().map(|db| db.len()).sum()
    }

    /// Get total memory usage
    pub fn total_memory(&self) -> usize {
        self.databases.iter().map(|db| db.memory_usage()).sum()
    }

    /// Get database count
    pub fn db_count(&self) -> usize {
        self.databases.len()
    }

    /// Get journal reference
    pub fn journal(&self) -> &Arc<Journal> {
        &self.journal
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::journal::JournalConfig;

    #[test]
    fn scan_returns_every_key_that_stays_while_others_come_and_go() {
        let db = Database::new(0);
        for i in 0..200 {
            db.set(Bytes::from(format!("stay{i}")), KeyEntry::new(TroveValue::Integer(i)));
            db.set(Bytes::from(format!("gone{i}")), KeyEntry::new(TroveValue::Integer(i)));
        }
        let mut seen = std::collections::HashSet::new();
        let (mut cursor, mut round) = (0, 0);
        loop {
            let (next, keys) = db.scan(cursor, Some(b"stay*"), 7, |_| true);
            seen.extend(keys);
            for i in 0..4 {
                db.delete(format!("gone{}", round * 4 + i).as_bytes());
            }
            db.set(Bytes::from(format!("new{round}")), KeyEntry::new(TroveValue::Integer(0)));
            round += 1;
            cursor = next;
            if cursor == 0 {
                break;
            }
        }
        assert_eq!(seen.len(), 200);
    }

    #[test]
    fn random_key_is_fair_next_to_expired_keys() {
        let db = Database::new(0);
        for i in 0..2000 {
            let dead = KeyEntry::with_expiry(TroveValue::Integer(i), Deadline::at_millis(1));
            db.set(Bytes::from(format!("dead{i}")), dead);
        }
        db.set(Bytes::from("a"), KeyEntry::new(TroveValue::Integer(1)));
        db.set(Bytes::from("b"), KeyEntry::new(TroveValue::Integer(1)));
        let a = (0..1000).filter(|_| db.random_key(1000).unwrap() == "a").count();
        assert!((350..650).contains(&a), "{a} of 1000");
    }

    #[tokio::test]
    async fn memory_and_deadlines_return_to_zero() {
        let dir = tempfile::tempdir().unwrap();
        let journal = Journal::new(JournalConfig { directory: dir.path().to_path_buf(), ..Default::default() }).unwrap();
        let keyspace = Keyspace::new(Default::default(), Arc::new(journal)).unwrap();
        let db = keyspace.default_database();
        let far = Deadline::at_millis(u64::MAX);
        db.set(Bytes::from("a"), KeyEntry::with_expiry(TroveValue::Integer(1), far));
        db.set(Bytes::from("a"), KeyEntry::with_expiry(TroveValue::Integer(2), far));
        assert_eq!(db.keys_with_expiry(), 1);
        assert_eq!(db.average_ttl(5), u64::MAX - 5);
        db.set(Bytes::from("a"), KeyEntry::new(TroveValue::String(Bytes::from("longer value"))));
        assert_eq!(db.keys_with_expiry(), 0);
        assert_eq!(db.average_ttl(5), 0);
        db.delete(b"a");
        assert_eq!(db.memory_usage(), 0);

        let volatile = |deadline| KeyEntry::with_expiry(TroveValue::Integer(1), Deadline::at_millis(deadline));
        db.set(Bytes::from("a"), volatile(100));
        db.set(Bytes::from("a"), volatile(300));
        assert_eq!(db.average_ttl(5), 295);
        db.set(Bytes::from("b"), volatile(500));
        assert_eq!(db.average_ttl(5), 395);
        db.delete(b"a");
        assert_eq!(db.average_ttl(5), 495);
        let mut flush = Batch::new(0, 0);
        flush.add_entry(BatchEntry::flush(0));
        let _ = keyspace.commit(flush).unwrap();
        assert_eq!(db.memory_usage(), 0);
        assert_eq!(db.average_ttl(5), 0);
        db.set(Bytes::from("a"), volatile(100));
        assert_eq!(db.average_ttl(5), 95);
        db.delete(b"a");
        assert_eq!(db.memory_usage(), 0);
    }

    #[test]
    fn test_glob_match() {
        let matches = |text: &str, pattern: &str| glob_match(text.as_bytes(), pattern.as_bytes());
        for pattern in ["hello", "he*", "*lo", "h?llo", "*", "h[a-e]llo", "h[^x]llo", "h\\ello", "*l*l*", "hello**"] {
            assert!(matches("hello", pattern), "{pattern}");
        }
        for pattern in ["hell", "world", "h[^e]llo", "h[xyz]llo", "hello?", "", "*x*"] {
            assert!(!matches("hello", pattern), "{pattern}");
        }
        assert!(matches("a*b", "a\\*b") && !matches("axb", "a\\*b"));
        assert!(glob_match(&[0xff, 0x00], &[0xff, b'?']));
        assert!(!glob_match(b"z", b"[a-\xff]")); // measured on 7.2.17: bounds are signed
        assert!(glob_match(b"\xff", b"[a-\xff]"));
        assert!(!glob_match(b"", b"**") && !glob_match(b"", b"*") && glob_match(b"", b""));
        assert!(!glob_match(&[b'a'; 5000], "a*".repeat(50).as_bytes().iter().copied().chain(*b"b").collect::<Vec<_>>().as_slice()));
        // Measured on 7.2.17 with CONFIG GET: in any case, but not a range from Z to a, nor an escaped byte in brackets
        for (pattern, found) in [("MEM*", true), ("[M]EM", true), ("[L-N]em", true), ("[^M]em", false), ("\\Mem", true), ("[Z-a]em", false), ("[\\M]em", false), ("[\\m]em", true)] {
            assert_eq!(glob_match_nocase(b"mem", pattern.as_bytes()), found, "{pattern}");
        }
        assert!(!glob_match(b"mem", b"MEM"));
        // Measured on 7.2.17: at most 1,000 stars, without one at the end and repeated ones
        for (part, end, count) in [("*a", "", 1000), ("*a", "*", 1000), ("**a", "", 1000), ("a*", "", 1001), ("a*", "a", 1000)] {
            let found = |count| matches(&"a".repeat(3000), &[&part.repeat(count), end].concat());
            assert!(found(count) && !found(count + 1), "{part} {end}");
        }
    }

    #[tokio::test]
    async fn sweep_works_in_batches() {
        let dir = tempfile::tempdir().unwrap();
        let open = || Keyspace::new(Default::default(), Arc::new(Journal::new(JournalConfig { directory: dir.path().to_path_buf(), ..Default::default() }).unwrap())).unwrap();
        let keyspace = open();
        let dead = |len: usize| Bytes::from(vec![b'k'; len]);
        let mut batch = Batch::new(0, 0);
        for i in 0..5u8 {
            let key = Bytes::from([vec![i], vec![b'k'; 99]].concat());
            batch.add_entry(BatchEntry::set(key, TroveValue::Integer(1), Some(1), 1));
        }
        batch.add_entry(BatchEntry::set(dead(400), TroveValue::Integer(1), Some(1), 1).in_db(1));
        keyspace.commit(batch).unwrap();
        let before = keyspace.journal().index();
        assert_eq!(keyspace.sweep_in_batches(100, 1000, 250).unwrap().0, 6);
        // 2 + 2 + 1 keys of 100 bytes, then the key of 400 bytes alone
        assert_eq!(keyspace.journal().index() - before, 4);
        drop(keyspace);
        assert_eq!(open().total_keys(), 0);
    }
}
