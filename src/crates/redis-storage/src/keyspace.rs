//! Keyspace implementation with ordered mutation executor
//! Implements F009: Build ordered mutation executor, dictionary and expiry metadata

use bytes::Bytes;
use dashmap::DashMap;
use parking_lot::{RwLock, Mutex};
use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::{mpsc, oneshot, Notify};
use uuid::Uuid;

use crate::value::{RedisValue, ValueType};
use crate::expiry::{ExpiryManager, Deadline};
use crate::journal::{Journal, Batch, BatchEntry};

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
    pub value: RedisValue,
    pub expiry: Option<Deadline>, // Absolute deadline
    pub version: u64,             // For optimistic locking (WATCH)
    pub last_access: Instant,     // For LRU/LFU
    pub access_count: u64,        // For LFU
    pub created_at: Instant,
    pub flags: u32,               // Key flags
}

impl KeyEntry {
    pub fn new(value: RedisValue) -> Self {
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

    pub fn with_expiry(value: RedisValue, deadline: Deadline) -> Self {
        let mut entry = Self::new(value);
        entry.expiry = Some(deadline);
        entry
    }

    pub fn is_expired(&self, now: Instant) -> bool {
        self.expiry.map(|d| d.is_expired(now)).unwrap_or(false)
    }

    pub fn touch(&mut self) {
        self.last_access = Instant::now();
        self.access_count += 1;
    }

    pub fn increment_version(&mut self) {
        self.version += 1;
    }
}

/// Database within keyspace
#[derive(Debug)]
pub struct Database {
    index: DbIndex,
    data: DashMap<Bytes, KeyEntry>,
    expiry_manager: Arc<ExpiryManager>,
    version_counter: Mutex<u64>,
    keyspace_notify: Arc<Notify>,
}

impl Database {
    pub fn new(index: DbIndex, expiry_manager: Arc<ExpiryManager>) -> Self {
        Self {
            index,
            data: DashMap::new(),
            expiry_manager,
            version_counter: Mutex::new(0),
            keyspace_notify: Arc::new(Notify::new()),
        }
    }

    pub fn index(&self) -> DbIndex {
        self.index
    }

    /// Get a key entry
    pub fn get(&self, key: &[u8]) -> Option<KeyEntry> {
        self.data.get(key).map(|entry| {
            let mut cloned = entry.clone();
            cloned.touch();
            cloned
        })
    }

    /// Get a key entry with mutable access
    pub fn get_mut(&self, key: &[u8]) -> Option<dashmap::mapref::one::RefMut<'_, Bytes, KeyEntry>> {
        self.data.get_mut(key)
    }

    /// Set a key
    pub fn set(&self, key: Bytes, entry: KeyEntry) -> Option<KeyEntry> {
        self.keyspace_notify.notify_waiters();
        self.data.insert(key, entry)
    }

    /// Delete a key
    pub fn delete(&self, key: &[u8]) -> Option<KeyEntry> {
        self.keyspace_notify.notify_waiters();
        self.data.remove(key).map(|(_, v)| v)
    }

    /// Check if key exists
    pub fn exists(&self, key: &[u8]) -> bool {
        self.data.contains_key(key)
    }

    /// Get all keys matching pattern (for SCAN)
    pub fn scan(&self, cursor: u64, pattern: Option<&str>, count: usize) -> (u64, Vec<Bytes>) {
        let keys: Vec<Bytes> = self.data.iter()
            .filter_map(|entry| {
                let key = entry.key();
                if let Some(pat) = pattern {
                    if !Self::match_pattern(key, pat) {
                        return None;
                    }
                }
                Some(key.clone())
            })
            .collect();

        let start = cursor as usize;
        let end = (start + count).min(keys.len());
        let next_cursor = if end >= keys.len() { 0 } else { end as u64 };

        (next_cursor, keys[start..end].to_vec())
    }

    fn match_pattern(key: &Bytes, pattern: &str) -> bool {
        // Simple glob pattern matching
        let key_str = String::from_utf8_lossy(key);
        Self::glob_match(&key_str, pattern)
    }

    fn glob_match(text: &str, pattern: &str) -> bool {
        let mut p = 0;
        let mut t = 0;
        let pattern_bytes = pattern.as_bytes();
        let text_bytes = text.as_bytes();

        while p < pattern_bytes.len() && t < text_bytes.len() {
            match pattern_bytes[p] {
                b'*' => {
                    // Skip consecutive stars
                    while p + 1 < pattern_bytes.len() && pattern_bytes[p + 1] == b'*' {
                        p += 1;
                    }
                    if p + 1 == pattern_bytes.len() {
                        return true; // * at end matches everything
                    }
                    // Try to match rest of pattern at each position
                    let next_pat = pattern_bytes[p + 1];
                    while t < text_bytes.len() {
                        if text_bytes[t] == next_pat && Self::glob_match(&text[t..], &pattern[p + 1..]) {
                            return true;
                        }
                        t += 1;
                    }
                    return false;
                }
                b'?' => {
                    p += 1;
                    t += 1;
                }
                b'\\' => {
                    p += 1;
                    if p < pattern_bytes.len() && t < text_bytes.len() && pattern_bytes[p] == text_bytes[t] {
                        p += 1;
                        t += 1;
                    } else {
                        return false;
                    }
                }
                c => {
                    if t < text_bytes.len() && c == text_bytes[t] {
                        p += 1;
                        t += 1;
                    } else {
                        return false;
                    }
                }
            }
        }

        // Check remaining pattern (only stars allowed)
        while p < pattern_bytes.len() && pattern_bytes[p] == b'*' {
            p += 1;
        }

        p == pattern_bytes.len() && t == text_bytes.len()
    }

    /// Get database size
    pub fn len(&self) -> usize {
        self.data.len()
    }

    pub fn is_empty(&self) -> bool {
        self.data.is_empty()
    }

    /// Get memory usage estimate
    pub fn memory_usage(&self) -> usize {
        self.data.iter().map(|entry| {
            entry.key().len() + entry.value().value.memory_usage() + 64 // overhead
        }).sum()
    }

    /// Increment version counter (for WATCH)
    pub fn increment_version(&self) -> u64 {
        let mut counter = self.version_counter.lock();
        *counter += 1;
        *counter
    }

    /// Get current version
    pub fn version(&self) -> u64 {
        *self.version_counter.lock()
    }

    /// Wait for keyspace changes
    pub async fn wait_for_changes(&self) {
        self.keyspace_notify.notified().await;
    }

    /// Apply a batch of mutations
    pub fn apply_batch(&self, batch: &Batch) -> Result<(), String> {
        for entry in &batch.entries {
            if entry.is_delete() {
                self.delete(&entry.key);
            } else if let Some(ref value) = entry.value {
                let key_entry = if let Some(deadline) = entry.expiry_ms {
                    KeyEntry::with_expiry(value.clone(), Deadline::at_millis(deadline))
                } else {
                    KeyEntry::new(value.clone())
                };
                self.set(entry.key.clone(), key_entry);
            }
        }
        Ok(())
    }

    /// Iterate all entries (for snapshotting)
    pub fn iter(&self) -> impl Iterator<Item = (Bytes, KeyEntry)> + '_ {
        self.data.iter().map(|entry| (entry.key().clone(), entry.value().clone()))
    }
}

/// Keyspace - manages multiple databases
pub struct Keyspace {
    config: KeyspaceConfig,
    databases: Vec<Arc<Database>>,
    expiry_manager: Arc<ExpiryManager>,
    journal: Arc<Journal>,
    mutation_tx: mpsc::UnboundedSender<MutationRequest>,
    _mutation_task: tokio::task::JoinHandle<()>,
}

/// Mutation request for ordered execution
struct MutationRequest {
    batch: Batch,
    response: oneshot::Sender<Result<(), String>>,
}

impl Keyspace {
    /// Create a new keyspace
    pub fn new(
        config: KeyspaceConfig,
        expiry_manager: Arc<ExpiryManager>,
        journal: Arc<Journal>,
    ) -> Self {
        let mut databases = Vec::with_capacity(config.max_databases as usize);
        for i in 0..config.max_databases {
            databases.push(Arc::new(Database::new(i, expiry_manager.clone())));
        }

        let (mutation_tx, mut mutation_rx) = mpsc::unbounded_channel::<MutationRequest>();
        let databases_clone = databases.clone();
        let journal_clone = journal.clone();

        let mutation_task = tokio::spawn(async move {
            while let Some(req) = mutation_rx.recv().await {
                // Write to journal first
                let result = journal_clone.append_batch(req.batch.clone()).await;

                match result {
                    Ok(_) => {
                        // Apply to databases
                        let db_idx = req.batch.commit_flags as u8 & 0xF;
                        if let Some(db) = databases_clone.get(db_idx as usize) {
                            let apply_result = db.apply_batch(&req.batch);
                            let _ = req.response.send(apply_result);
                        } else {
                            let _ = req.response.send(Err("Invalid database index".to_string()));
                        }
                    }
                    Err(e) => {
                        let _ = req.response.send(Err(e.to_string()));
                    }
                }
            }
        });

        Self {
            config,
            databases,
            expiry_manager,
            journal,
            mutation_tx,
            _mutation_task: mutation_task,
        }
    }

    /// Get database by index
    pub fn database(&self, index: DbIndex) -> Option<Arc<Database>> {
        self.databases.get(index as usize).cloned()
    }

    /// Get default database
    pub fn default_database(&self) -> Arc<Database> {
        self.databases[self.config.default_database as usize].clone()
    }

    /// Execute a mutation batch (ordered, serialized)
    pub async fn execute_batch(&self, batch: Batch) -> Result<(), String> {
        let (tx, rx) = oneshot::channel();
        self.mutation_tx.send(MutationRequest { batch, response: tx })
            .map_err(|_| "Mutation channel closed".to_string())?;
        rx.await.map_err(|_| "Mutation response dropped".to_string())?
    }

    /// Execute a batch with specific term/index (for replication)
    pub async fn execute_batch_at(&self, mut batch: Batch, term: u64, index: u64) -> Result<(), String> {
        batch.term = term;
        batch.index = index;
        self.execute_batch(batch).await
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

    /// Flush a specific database
    pub fn flush_db(&self, index: DbIndex) -> Result<(), String> {
        if let Some(db) = self.database(index) {
            db.data.clear();
            *db.version_counter.lock() += 1;
            db.keyspace_notify.notify_waiters();
            Ok(())
        } else {
            Err("Database not found".to_string())
        }
    }

    /// Flush all databases
    pub fn flush_all(&self) {
        for db in &self.databases {
            db.data.clear();
            *db.version_counter.lock() += 1;
            db.keyspace_notify.notify_waiters();
        }
    }

    /// Get journal reference
    pub fn journal(&self) -> Arc<Journal> {
        self.journal.clone()
    }

    /// Get expiry manager
    pub fn expiry_manager(&self) -> Arc<ExpiryManager> {
        self.expiry_manager.clone()
    }
}

/// Mutation executor for ordered execution
pub struct MutationExecutor {
    keyspace: Arc<Keyspace>,
    pending: Mutex<Vec<Batch>>,
    executing: Mutex<bool>,
}

impl MutationExecutor {
    pub fn new(keyspace: Arc<Keyspace>) -> Self {
        Self {
            keyspace,
            pending: Mutex::new(Vec::new()),
            executing: Mutex::new(false),
        }
    }

    /// Submit a batch for execution
    pub async fn submit(&self, batch: Batch) -> Result<(), String> {
        self.keyspace.execute_batch(batch).await
    }

    /// Submit multiple batches as a transaction
    pub async fn submit_transaction(&self, batches: Vec<Batch>) -> Result<(), String> {
        for batch in batches {
            self.submit(batch).await?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::value::RedisValue;
    use crate::journal::Batch;
    use crate::expiry::ExpiryManager;
    use std::time::Duration;
    use tempfile::TempDir;

    #[tokio::test]
    async fn test_keyspace_basic() {
        let dir = TempDir::new().unwrap();
        let expiry_manager = Arc::new(ExpiryManager::new(Default::default()));
        let journal = Arc::new(crate::journal::Journal::new(crate::journal::JournalConfig {
            directory: dir.path().to_path_buf(),
            ..Default::default()
        }).unwrap());
        let keyspace = Arc::new(Keyspace::new(Default::default(), expiry_manager, journal));

        let db = keyspace.default_database();

        // Set a key
        let entry = KeyEntry::new(RedisValue::String(Bytes::from("value")));
        db.set(Bytes::from("key"), entry);

        // Get the key
        let got = db.get(b"key").unwrap();
        assert_eq!(got.value, RedisValue::String(Bytes::from("value")));

        // Delete the key
        let deleted = db.delete(b"key").unwrap();
        assert_eq!(deleted.value, RedisValue::String(Bytes::from("value")));

        // Key should be gone
        assert!(db.get(b"key").is_none());
    }

    #[tokio::test]
    async fn test_keyspace_execute_batch() {
        let dir = TempDir::new().unwrap();
        let expiry_manager = Arc::new(ExpiryManager::new(Default::default()));
        let journal = Arc::new(crate::journal::Journal::new(crate::journal::JournalConfig {
            directory: dir.path().to_path_buf(),
            ..Default::default()
        }).unwrap());
        let keyspace = Arc::new(Keyspace::new(Default::default(), expiry_manager, journal));

        let mut batch = Batch::new(1, 0);
        batch.add_entry(crate::journal::BatchEntry::set(
            Bytes::from("batch_key"),
            RedisValue::String(Bytes::from("batch_value")),
            None,
            1,
        ));

        keyspace.execute_batch(batch).await.unwrap();

        let db = keyspace.default_database();
        let got = db.get(b"batch_key").unwrap();
        assert_eq!(got.value, RedisValue::String(Bytes::from("batch_value")));
    }

    #[tokio::test]
    async fn test_database_scan() {
        let dir = TempDir::new().unwrap();
        let expiry_manager = Arc::new(ExpiryManager::new(Default::default()));
        let journal = Arc::new(crate::journal::Journal::new(crate::journal::JournalConfig {
            directory: dir.path().to_path_buf(),
            ..Default::default()
        }).unwrap());
        let keyspace = Keyspace::new(Default::default(), expiry_manager, journal);

        let db = keyspace.default_database();

        // Add some keys
        for i in 0..10 {
            db.set(Bytes::from(format!("key{}", i)), KeyEntry::new(RedisValue::Integer(i)));
        }
        db.set(Bytes::from("other"), KeyEntry::new(RedisValue::String(Bytes::from("value"))));

        // Scan with pattern
        let (cursor, keys) = db.scan(0, Some("key*"), 5);
        assert_eq!(keys.len(), 5);
        assert!(cursor > 0);

        // Continue scan
        let (cursor2, keys2) = db.scan(cursor, Some("key*"), 5);
        assert_eq!(keys2.len(), 5);
        assert_eq!(cursor2, 0);
    }

    #[test]
    fn test_glob_match() {
        assert!(Database::glob_match("hello", "hello"));
        assert!(Database::glob_match("hello", "he*"));
        assert!(Database::glob_match("hello", "*lo"));
        assert!(Database::glob_match("hello", "h?llo"));
        assert!(Database::glob_match("hello", "*"));
        assert!(!Database::glob_match("hello", "hell"));
        assert!(!Database::glob_match("hello", "world"));
    }
}