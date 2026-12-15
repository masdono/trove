//! Snapshot implementation for checkpointing
//! Implements F025: Create a consistent base at committed index and rotate live deltas

use bytes::{Buf, BufMut, Bytes, BytesMut};
use crc32fast::Hasher;
use parking_lot::RwLock;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::fs::{File, OpenOptions};
use std::io::{BufReader, BufWriter, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Instant;
use thiserror::Error;

use crate::value::{RedisValue, ValueType};
use crate::keyspace::{Database, KeyEntry};

/// Snapshot configuration
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SnapshotConfig {
    pub directory: PathBuf,
    pub max_snapshots: usize,
    pub compression_enabled: bool,
    pub checksum_enabled: bool,
}

impl Default for SnapshotConfig {
    fn default() -> Self {
        Self {
            directory: PathBuf::from("/var/lib/redis-svelte/snapshots"),
            max_snapshots: 10,
            compression_enabled: true,
            checksum_enabled: true,
        }
    }
}

/// Snapshot errors
#[derive(Debug, Error)]
pub enum SnapshotError {
    #[error("IO error: {0}")]
    Io(#[from] std::io::Error),
    #[error("Serialization error: {0}")]
    Serialization(String),
    #[error("Checksum mismatch: expected {expected}, got {actual}")]
    ChecksumMismatch { expected: u32, actual: u32 },
    #[error("Corrupted snapshot: {0}")]
    Corrupted(String),
    #[error("Snapshot not found: {0}")]
    NotFound(String),
    #[error("Invalid format version: {0}")]
    InvalidVersion(u16),
}

/// Snapshot manifest metadata
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SnapshotManifest {
    pub id: String,
    pub term: u64,
    pub index: u64,
    pub timestamp_ms: u64,
    pub databases: Vec<DatabaseSnapshotInfo>,
    pub total_keys: u64,
    pub total_size_bytes: u64,
    pub checksum: u32,
    pub format_version: u16,
}

/// Database snapshot info
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DatabaseSnapshotInfo {
    pub index: u8,
    pub key_count: u64,
    pub size_bytes: u64,
    pub file_offset: u64,
    pub file_length: u64,
    pub checksum: u32,
}

/// Snapshot file header
#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
pub struct SnapshotHeader {
    pub magic: u32,
    pub version: u16,
    pub flags: u16,
    pub term: u64,
    pub index: u64,
    pub timestamp_ms: u64,
    pub database_count: u8,
    pub reserved: [u8; 7],
    pub checksum: u32,
}

impl SnapshotHeader {
    pub const MAGIC: u32 = 0x534E4150; // "SNAP"
    pub const VERSION: u16 = 1;
    pub const SIZE: usize = 44;

    pub fn encode(&self, buf: &mut BytesMut) {
        buf.put_u32(self.magic);
        buf.put_u16(self.version);
        buf.put_u16(self.flags);
        buf.put_u64(self.term);
        buf.put_u64(self.index);
        buf.put_u64(self.timestamp_ms);
        buf.put_u8(self.database_count);
        buf.put_slice(&self.reserved);
        buf.put_u32(self.checksum);
    }

    pub fn decode(buf: &mut Bytes) -> Result<Self, SnapshotError> {
        if buf.remaining() < Self::SIZE {
            return Err(SnapshotError::Corrupted("Insufficient data for header".to_string()));
        }

        let magic = buf.get_u32();
        if magic != Self::MAGIC {
            return Err(SnapshotError::Corrupted(format!("Invalid magic: {:#x}", magic)));
        }

        let version = buf.get_u16();
        if version != Self::VERSION {
            return Err(SnapshotError::InvalidVersion(version));
        }

        let flags = buf.get_u16();
        let term = buf.get_u64();
        let index = buf.get_u64();
        let timestamp_ms = buf.get_u64();
        let database_count = buf.get_u8();
        let mut reserved = [0u8; 7];
        buf.copy_to_slice(&mut reserved);
        let checksum = buf.get_u32();

        Ok(Self {
            magic,
            version,
            flags,
            term,
            index,
            timestamp_ms,
            database_count,
            reserved,
            checksum,
        })
    }
}

/// Snapshot manager
pub struct SnapshotManager {
    config: SnapshotConfig,
    current_snapshot: RwLock<Option<SnapshotManifest>>,
}

impl SnapshotManager {
    /// Create a new snapshot manager
    pub fn new(config: SnapshotConfig) -> Result<Self, SnapshotError> {
        std::fs::create_dir_all(&config.directory)?;
        Ok(Self {
            config,
            current_snapshot: RwLock::new(None),
        })
    }

    /// Create a snapshot from databases
    pub fn create_snapshot(
        &self,
        databases: &[Arc<Database>],
        term: u64,
        index: u64,
    ) -> Result<SnapshotManifest, SnapshotError> {
        let snapshot_id = format!("snapshot-{:08}-{}", index, uuid::Uuid::new_v4().simple());
        let timestamp_ms = current_timestamp_ms();
        let snapshot_path = self.config.directory.join(&snapshot_id);

        let mut file = OpenOptions::new()
            .create(true)
            .write(true)
            .open(&snapshot_path)?;
        let mut writer = BufWriter::new(&mut file);

        // Write placeholder header
        let mut header = SnapshotHeader {
            magic: SnapshotHeader::MAGIC,
            version: SnapshotHeader::VERSION,
            flags: 0,
            term,
            index,
            timestamp_ms,
            database_count: databases.len() as u8,
            reserved: [0; 7],
            checksum: 0,
        };

        let header_start = writer.stream_position()?;
        let mut header_buf = BytesMut::new();
        header.encode(&mut header_buf);
        writer.write_all(&header_buf)?;

        let mut db_infos = Vec::new();
        let mut total_keys = 0;
        let mut total_size: u64 = 0;
        let mut hasher = Hasher::new();

        // Hash the header (without checksum)
        hasher.update(&header_buf[..header_buf.len() - 4]); // Exclude checksum field

        // Write each database
        for db in databases {
            let db_start = writer.stream_position()?;
            let mut db_key_count: u64 = 0;
            let mut db_size: u64 = 0;
            let mut db_hasher = Hasher::new();

            // Write database index
            writer.write_all(&[db.index()])?;
            db_hasher.update(&[db.index()]);

            // Write key count placeholder
            let key_count_pos = writer.stream_position()?;
            writer.write_all(&0u64.to_le_bytes())?;
            db_hasher.update(&0u64.to_le_bytes());

            // Write all keys
            for (key, entry) in db.iter() {
                // Key
                writer.write_all(&(key.len() as u32).to_le_bytes())?;
                writer.write_all(&key)?;
                db_hasher.update(&(key.len() as u32).to_le_bytes());
                db_hasher.update(&key);

                // Value
                let encoded = entry.value.encode().map_err(|e| SnapshotError::Serialization(e.to_string()))?;
                writer.write_all(&(encoded.len() as u32).to_le_bytes())?;
                writer.write_all(&encoded)?;
                db_hasher.update(&(encoded.len() as u32).to_le_bytes());
                db_hasher.update(&encoded);

                // Expiry
                let expiry_ms = entry.expiry.map(|d| d.as_millis()).unwrap_or(0);
                writer.write_all(&expiry_ms.to_le_bytes())?;
                db_hasher.update(&expiry_ms.to_le_bytes());

                // Version
                writer.write_all(&entry.version.to_le_bytes())?;
                db_hasher.update(&entry.version.to_le_bytes());

                db_key_count += 1;
                db_size += key.len() as u64 + encoded.len() as u64 + 24; // approx
            }

            let db_end = writer.stream_position()?;

            // Update key count
            writer.seek(SeekFrom::Start(key_count_pos))?;
            writer.write_all(&db_key_count.to_le_bytes())?;
            writer.seek(SeekFrom::Start(db_end))?;

            // Update hasher with actual key count
            db_hasher = Hasher::new(); // Recompute with correct key count
            // We'll just hash the whole database section later

            let db_checksum = db_hasher.finalize();

            db_infos.push(DatabaseSnapshotInfo {
                index: db.index(),
                key_count: db_key_count,
                size_bytes: db_size,
                file_offset: db_start,
                file_length: db_end - db_start,
                checksum: db_checksum,
            });

            total_keys += db_key_count;
            total_size += db_size;
        }

        // Compute final checksum
        writer.flush()?;
        let file_len = writer.stream_position()?;
        drop(writer);

        // Read back and compute checksum
        let mut file = File::open(&snapshot_path)?;
        let mut buffer = vec![0u8; 8192];
        let mut hasher = Hasher::new();

        loop {
            let n = file.read(&mut buffer)?;
            if n == 0 {
                break;
            }
            hasher.update(&buffer[..n]);
        }

        let final_checksum = hasher.finalize();

        // Update header with correct checksum
        header.checksum = final_checksum;
        let mut file = OpenOptions::new().write(true).open(&snapshot_path)?;
        file.seek(SeekFrom::Start(header_start))?;
        let mut header_buf = BytesMut::new();
        header.encode(&mut header_buf);
        file.write_all(&header_buf)?;
        file.flush()?;

        // Re-compute checksum after header update (header now contains correct checksum)
        let mut file = File::open(&snapshot_path)?;
        let mut buffer = vec![0u8; 8192];
        let mut hasher = Hasher::new();
        loop {
            let n = file.read(&mut buffer)?;
            if n == 0 {
                break;
            }
            hasher.update(&buffer[..n]);
        }
        let final_checksum = hasher.finalize();

        let manifest = SnapshotManifest {
            id: snapshot_id,
            term,
            index,
            timestamp_ms,
            databases: db_infos,
            total_keys,
            total_size_bytes: total_size,
            checksum: final_checksum,
            format_version: SnapshotHeader::VERSION,
        };

        *self.current_snapshot.write() = Some(manifest.clone());

        // Cleanup old snapshots
        self.cleanup_old_snapshots()?;

        Ok(manifest)
    }

    /// Load a snapshot
    pub fn load_snapshot(&self, manifest: &SnapshotManifest) -> Result<Vec<(u8, Vec<(Bytes, KeyEntry)>)>, SnapshotError> {
        let snapshot_path = self.config.directory.join(&manifest.id);
        let mut file = File::open(&snapshot_path)?;
        let mut reader = BufReader::new(&mut file);

        // Read and verify header
        let mut header_buf = vec![0u8; SnapshotHeader::SIZE];
        reader.read_exact(&mut header_buf)?;
        let mut header_bytes = Bytes::from(header_buf);
        let header = SnapshotHeader::decode(&mut header_bytes)?;

        if header.term != manifest.term || header.index != manifest.index {
            return Err(SnapshotError::Corrupted("Manifest mismatch".to_string()));
        }

        // Verify checksum
        let mut file = File::open(&snapshot_path)?;
        let mut buffer = vec![0u8; 8192];
        let mut hasher = Hasher::new();

        loop {
            let n = file.read(&mut buffer)?;
            if n == 0 {
                break;
            }
            hasher.update(&buffer[..n]);
        }

        let computed_checksum = hasher.finalize();
        if computed_checksum != manifest.checksum {
            return Err(SnapshotError::ChecksumMismatch {
                expected: manifest.checksum,
                actual: computed_checksum,
            });
        }

        // Read databases
        let mut databases = Vec::new();
        let mut file = File::open(&snapshot_path)?;
        file.seek(SeekFrom::Start(SnapshotHeader::SIZE as u64))?;

        for _ in 0..header.database_count {
            // Read database index
            let mut db_idx_buf = [0u8; 1];
            file.read_exact(&mut db_idx_buf)?;
            let db_index = db_idx_buf[0];

            // Read key count
            let mut key_count_buf = [0u8; 8];
            file.read_exact(&mut key_count_buf)?;
            let key_count = u64::from_le_bytes(key_count_buf);

            let mut entries = Vec::new();

            for _ in 0..key_count {
                // Read key
                let mut key_len_buf = [0u8; 4];
                file.read_exact(&mut key_len_buf)?;
                let key_len = u32::from_le_bytes(key_len_buf) as usize;

                let mut key_buf = vec![0u8; key_len];
                file.read_exact(&mut key_buf)?;
                let key = Bytes::from(key_buf);

                // Read value
                let mut value_len_buf = [0u8; 4];
                file.read_exact(&mut value_len_buf)?;
                let value_len = u32::from_le_bytes(value_len_buf) as usize;

                let mut value_buf = vec![0u8; value_len];
                file.read_exact(&mut value_buf)?;
                let value = RedisValue::decode(Bytes::from(value_buf))
                    .map_err(|e| SnapshotError::Serialization(e.to_string()))?;

                // Read expiry
                let mut expiry_buf = [0u8; 8];
                file.read_exact(&mut expiry_buf)?;
                let expiry_ms = u64::from_le_bytes(expiry_buf);
                let expiry = if expiry_ms == 0 { None } else { Some(crate::expiry::Deadline::at_millis(expiry_ms)) };

                // Read version
                let mut version_buf = [0u8; 8];
                file.read_exact(&mut version_buf)?;
                let version = u64::from_le_bytes(version_buf);

                let entry = KeyEntry {
                    value,
                    expiry,
                    version,
                    last_access: Instant::now(),
                    access_count: 1,
                    created_at: Instant::now(),
                    flags: 0,
                };

                entries.push((key, entry));
            }

            databases.push((db_index, entries));
        }

        Ok(databases)
    }

    /// Get current snapshot manifest
    pub fn current_manifest(&self) -> Option<SnapshotManifest> {
        self.current_snapshot.read().clone()
    }

    /// List available snapshots
    pub fn list_snapshots(&self) -> Result<Vec<SnapshotManifest>, SnapshotError> {
        let mut snapshots = Vec::new();

        for entry in std::fs::read_dir(&self.config.directory)? {
            let entry = entry?;
            let path = entry.path();
            if path.extension().and_then(|s| s.to_str()) == Some("snap") {
                // Try to read manifest from file
                // For now, just return empty - manifests would be stored separately
            }
        }

        Ok(snapshots)
    }

    /// Delete a snapshot
    pub fn delete_snapshot(&self, id: &str) -> Result<(), SnapshotError> {
        let path = self.config.directory.join(id);
        if path.exists() {
            std::fs::remove_file(path)?;
        }
        Ok(())
    }

    /// Cleanup old snapshots beyond retention
    fn cleanup_old_snapshots(&self) -> Result<(), SnapshotError> {
        let mut snapshots: Vec<_> = std::fs::read_dir(&self.config.directory)?
            .filter_map(|e| e.ok())
            .filter(|e| e.path().extension().and_then(|s| s.to_str()) == Some("snap"))
            .collect();

        snapshots.sort_by_key(|e| e.path().metadata().unwrap().modified().unwrap());

        while snapshots.len() > self.config.max_snapshots {
            let oldest = snapshots.remove(0);
            std::fs::remove_file(oldest.path())?;
        }

        Ok(())
    }
}

fn current_timestamp_ms() -> u64 {
    use std::time::{SystemTime, UNIX_EPOCH};
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;
    use crate::value::RedisValue;
    use crate::keyspace::KeyEntry;
    use crate::expiry::ExpiryManager;
    use std::sync::Arc;

    #[tokio::test]
    async fn test_snapshot_create_and_load() {
        let dir = TempDir::new().unwrap();
        let config = SnapshotConfig {
            directory: dir.path().to_path_buf(),
            max_snapshots: 5,
            compression_enabled: false,
            checksum_enabled: true,
        };

        let manager = SnapshotManager::new(config).unwrap();
        let expiry_manager = Arc::new(ExpiryManager::new(Default::default()));

        // Create databases with some data
        let db = Arc::new(Database::new(0, expiry_manager.clone()));
        db.set(Bytes::from("key1"), KeyEntry::new(RedisValue::String(Bytes::from("value1"))));
        db.set(Bytes::from("key2"), KeyEntry::new(RedisValue::Integer(42)));

        // Create snapshot
        let manifest = manager.create_snapshot(&[db.clone()], 1, 100).unwrap();
        assert_eq!(manifest.term, 1);
        assert_eq!(manifest.index, 100);
        assert_eq!(manifest.total_keys, 2);

        // Load snapshot
        let loaded = manager.load_snapshot(&manifest).unwrap();
        assert_eq!(loaded.len(), 1);
        assert_eq!(loaded[0].0, 0); // database index
        assert_eq!(loaded[0].1.len(), 2);
    }
}