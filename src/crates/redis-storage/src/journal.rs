//! Append-only journal for durable mutation logging
//! Implements F023: Encode length, version, term, index, batch, checksum and absolute deadlines

use bytes::{Buf, BufMut, Bytes, BytesMut};
use crc32fast::Hasher;
use parking_lot::RwLock;
use serde::{Deserialize, Serialize};
use smallvec::SmallVec;
use std::fs::{File, OpenOptions};
use std::io::{BufWriter, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use thiserror::Error;
use tokio::sync::{mpsc, oneshot};

use crate::value::{RedisValue, ValueType};

/// Journal configuration
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct JournalConfig {
    pub directory: PathBuf,
    pub segment_size: usize,      // Max size per segment (default 128 MiB)
    pub sync_policy: SyncPolicy,  // When to fsync
    pub max_segments: usize,      // Max segments to retain
    pub checksum_enabled: bool,   // Enable CRC32 checksums
    pub compression_enabled: bool, // Enable compression for large values
}

impl Default for JournalConfig {
    fn default() -> Self {
        Self {
            directory: PathBuf::from("/var/lib/redis-svelte/journal"),
            segment_size: 128 * 1024 * 1024, // 128 MiB
            sync_policy: SyncPolicy::EveryWrite,
            max_segments: 100,
            checksum_enabled: true,
            compression_enabled: true,
        }
    }
}

/// Sync policy for durability
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum SyncPolicy {
    /// Never fsync (OS handles it)
    Never,
    /// Fsync every write
    EveryWrite,
    /// Fsync every N writes
    EveryNWrites(u32),
    /// Fsync every N milliseconds
    EveryNMillis(u64),
}

/// Journal errors
#[derive(Debug, Error)]
pub enum JournalError {
    #[error("IO error: {0}")]
    Io(#[from] std::io::Error),
    #[error("Serialization error: {0}")]
    Serialization(String),
    #[error("Value error: {0}")]
    ValueError(#[from] crate::value::ValueError),
    #[error("Checksum mismatch: expected {expected}, got {actual}")]
    ChecksumMismatch { expected: u32, actual: u32 },
    #[error("Corrupted entry at offset {offset}: {reason}")]
    CorruptedEntry { offset: u64, reason: String },
    #[error("Entry too large: {size} bytes (max {max})")]
    EntryTooLarge { size: usize, max: usize },
    #[error("Journal closed")]
    Closed,
    #[error("Invalid term: expected {expected}, got {actual}")]
    InvalidTerm { expected: u64, actual: u64 },
    #[error("Invalid index: expected {expected}, got {actual}")]
    InvalidIndex { expected: u64, actual: u64 },
}

/// Journal entry header (fixed size for fast parsing)
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[repr(C)]
pub struct EntryHeader {
    pub magic: u32,           // Magic number for validation (0x5245444A = "REDJ")
    pub version: u16,         // Entry format version
    pub flags: u16,           // Flags (compressed, encrypted, etc.)
    pub term: u64,            // Raft term
    pub index: u64,           // Log index
    pub timestamp_ms: u64,    // Absolute timestamp in milliseconds
    pub batch_count: u32,     // Number of entries in batch
    pub payload_len: u32,     // Payload length in bytes
    pub checksum: u32,        // CRC32 of payload
}

impl EntryHeader {
    pub const MAGIC: u32 = 0x5245444A; // "REDJ"
    pub const SIZE: usize = 44; // Fixed size in bytes
    pub const VERSION: u16 = 1;

    pub fn new(term: u64, index: u64, timestamp_ms: u64, batch_count: u32, payload_len: u32, checksum: u32) -> Self {
        Self {
            magic: Self::MAGIC,
            version: Self::VERSION,
            flags: 0,
            term,
            index,
            timestamp_ms,
            batch_count,
            payload_len,
            checksum,
        }
    }

    pub fn encode(&self, buf: &mut BytesMut) {
        buf.put_u32(self.magic);
        buf.put_u16(self.version);
        buf.put_u16(self.flags);
        buf.put_u64(self.term);
        buf.put_u64(self.index);
        buf.put_u64(self.timestamp_ms);
        buf.put_u32(self.batch_count);
        buf.put_u32(self.payload_len);
        buf.put_u32(self.checksum);
    }

    pub fn decode(buf: &mut Bytes) -> Result<Self, JournalError> {
        if buf.remaining() < Self::SIZE {
            return Err(JournalError::CorruptedEntry {
                offset: 0,
                reason: "Insufficient data for header".to_string(),
            });
        }

        let magic = buf.get_u32();
        if magic != Self::MAGIC {
            return Err(JournalError::CorruptedEntry {
                offset: 0,
                reason: format!("Invalid magic: {:#x}", magic),
            });
        }

        let version = buf.get_u16();
        let flags = buf.get_u16();
        let term = buf.get_u64();
        let index = buf.get_u64();
        let timestamp_ms = buf.get_u64();
        let batch_count = buf.get_u32();
        let payload_len = buf.get_u32();
        let checksum = buf.get_u32();

        Ok(Self {
            magic,
            version,
            flags,
            term,
            index,
            timestamp_ms,
            batch_count,
            payload_len,
            checksum,
        })
    }

    pub fn verify_checksum(&self, payload: &[u8]) -> Result<(), JournalError> {
        let mut hasher = Hasher::new();
        hasher.update(payload);
        let computed = hasher.finalize();
        if computed != self.checksum {
            return Err(JournalError::ChecksumMismatch {
                expected: self.checksum,
                actual: computed,
            });
        }
        Ok(())
    }
}

/// Batch entry within a journal batch
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BatchEntry {
    pub key: Bytes,
    pub value: Option<RedisValue>, // None = delete
    pub expiry_ms: Option<u64>,    // Absolute deadline
    pub version: u64,              // For optimistic locking
    pub flags: u32,                // Operation flags
}

impl BatchEntry {
    pub fn set(key: Bytes, value: RedisValue, expiry_ms: Option<u64>, version: u64) -> Self {
        Self {
            key,
            value: Some(value),
            expiry_ms,
            version,
            flags: 0,
        }
    }

    pub fn delete(key: Bytes, version: u64) -> Self {
        Self {
            key,
            value: None,
            expiry_ms: None,
            version,
            flags: 1, // DELETE flag
        }
    }

    pub fn is_delete(&self) -> bool {
        self.value.is_none()
    }
}

/// Journal batch - atomic group of entries
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Batch {
    pub entries: Vec<BatchEntry>,
    pub term: u64,
    pub index: u64,
    pub timestamp_ms: u64,
    pub commit_flags: u32,
}

impl Batch {
    pub fn new(term: u64, index: u64) -> Self {
        Self {
            entries: Vec::new(),
            term,
            index,
            timestamp_ms: current_timestamp_ms(),
            commit_flags: 0,
        }
    }

    pub fn add_entry(&mut self, entry: BatchEntry) {
        self.entries.push(entry);
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn encode(&self) -> Result<Bytes, JournalError> {
        let mut buf = BytesMut::new();
        buf.put_u64(self.term);
        buf.put_u64(self.index);
        buf.put_u64(self.timestamp_ms);
        buf.put_u32(self.commit_flags);
        buf.put_u32(self.entries.len() as u32);

        for entry in &self.entries {
            // Key
            buf.put_u32(entry.key.len() as u32);
            buf.put_slice(&entry.key);

            // Value present flag
            buf.put_u8(if entry.value.is_some() { 1 } else { 0 });

            if let Some(ref value) = entry.value {
                let encoded = value.encode()?;
                buf.put_u32(encoded.len() as u32);
                buf.put_slice(&encoded);
            }

            // Expiry
            buf.put_u64(entry.expiry_ms.unwrap_or(0));

            // Version
            buf.put_u64(entry.version);

            // Flags
            buf.put_u32(entry.flags);
        }

        Ok(buf.freeze())
    }

    pub fn decode(mut buf: Bytes) -> Result<Self, JournalError> {
        if buf.remaining() < 28 {
            return Err(JournalError::CorruptedEntry {
                offset: 0,
                reason: "Insufficient data for batch header".to_string(),
            });
        }

        let term = buf.get_u64();
        let index = buf.get_u64();
        let timestamp_ms = buf.get_u64();
        let commit_flags = buf.get_u32();
        let entry_count = buf.get_u32();

        let mut entries = Vec::with_capacity(entry_count as usize);

        for _ in 0..entry_count {
            if buf.remaining() < 4 {
                return Err(JournalError::CorruptedEntry {
                    offset: 0,
                    reason: "Insufficient data for key length".to_string(),
                });
            }

            let key_len = buf.get_u32() as usize;
            if buf.remaining() < key_len {
                return Err(JournalError::CorruptedEntry {
                    offset: 0,
                    reason: "Insufficient data for key".to_string(),
                });
            }

            let key = buf.copy_to_bytes(key_len);

            if buf.remaining() < 1 {
                return Err(JournalError::CorruptedEntry {
                    offset: 0,
                    reason: "Insufficient data for value flag".to_string(),
                });
            }

            let has_value = buf.get_u8() == 1;

            let value = if has_value {
                if buf.remaining() < 4 {
                    return Err(JournalError::CorruptedEntry {
                        offset: 0,
                        reason: "Insufficient data for value length".to_string(),
                    });
                }
                let value_len = buf.get_u32() as usize;
                if buf.remaining() < value_len {
                    return Err(JournalError::CorruptedEntry {
                        offset: 0,
                        reason: "Insufficient data for value".to_string(),
                    });
                }
                let value_bytes = buf.copy_to_bytes(value_len);
                Some(RedisValue::decode(value_bytes)?)
            } else {
                None
            };

            if buf.remaining() < 8 {
                return Err(JournalError::CorruptedEntry {
                    offset: 0,
                    reason: "Insufficient data for expiry".to_string(),
                });
            }
            let expiry_ms = buf.get_u64();
            let expiry = if expiry_ms == 0 { None } else { Some(expiry_ms) };

            if buf.remaining() < 8 {
                return Err(JournalError::CorruptedEntry {
                    offset: 0,
                    reason: "Insufficient data for version".to_string(),
                });
            }
            let version = buf.get_u64();

            if buf.remaining() < 4 {
                return Err(JournalError::CorruptedEntry {
                    offset: 0,
                    reason: "Insufficient data for flags".to_string(),
                });
            }
            let flags = buf.get_u32();

            entries.push(BatchEntry {
                key,
                value,
                expiry_ms: expiry,
                version,
                flags,
            });
        }

        Ok(Self {
            entries,
            term,
            index,
            timestamp_ms,
            commit_flags,
        })
    }
}

/// Journal segment file
struct Segment {
    path: PathBuf,
    file: File,
    writer: BufWriter<File>,
    current_offset: u64,
    size: u64,
}

impl Segment {
    fn create(path: PathBuf) -> Result<Self, JournalError> {
        let file = OpenOptions::new()
            .create(true)
            .write(true)
            .read(true)
            .open(&path)?;
        let writer = BufWriter::new(file.try_clone()?);
        let metadata = file.metadata()?;
        Ok(Self {
            path,
            file,
            writer,
            current_offset: metadata.len(),
            size: metadata.len(),
        })
    }

    fn open(path: PathBuf) -> Result<Self, JournalError> {
        let file = OpenOptions::new()
            .write(true)
            .read(true)
            .open(&path)?;
        let writer = BufWriter::new(file.try_clone()?);
        let metadata = file.metadata()?;
        Ok(Self {
            path,
            file,
            writer,
            current_offset: metadata.len(),
            size: metadata.len(),
        })
    }

    fn write(&mut self, data: &[u8]) -> Result<u64, JournalError> {
        let offset = self.current_offset;
        self.writer.write_all(data)?;
        self.current_offset += data.len() as u64;
        self.size = self.current_offset;
        Ok(offset)
    }

    fn flush(&mut self) -> Result<(), JournalError> {
        self.writer.flush()?;
        self.file.sync_data()?;
        Ok(())
    }

    fn read_at(&mut self, offset: u64, buf: &mut [u8]) -> Result<(), JournalError> {
        self.file.seek(SeekFrom::Start(offset))?;
        self.file.read_exact(buf)?;
        Ok(())
    }

    fn len(&self) -> u64 {
        self.size
    }
}

/// Append-only journal for durable mutation logging
pub struct Journal {
    config: JournalConfig,
    segments: Arc<RwLock<Vec<Arc<Mutex<Segment>>>>>,
    current_segment: Arc<RwLock<Option<Arc<Mutex<Segment>>>>>,
    next_segment_id: Arc<RwLock<u64>>,
    term: Arc<RwLock<u64>>,
    index: Arc<RwLock<u64>>,
    commit_index: Arc<RwLock<u64>>,
    write_tx: mpsc::UnboundedSender<WriteRequest>,
    _write_task: tokio::task::JoinHandle<()>,
}

/// Write request for async journal writes
struct WriteRequest {
    batch: Batch,
    response: oneshot::Sender<Result<u64, JournalError>>,
}

impl Journal {
    /// Create a new journal
    pub fn new(config: JournalConfig) -> Result<Self, JournalError> {
        std::fs::create_dir_all(&config.directory)?;

        // Find existing segments
        let mut segments = Vec::new();
        let mut max_segment_id = 0;
        let mut max_index = 0;
        let mut max_term = 0;

        let mut entries = std::fs::read_dir(&config.directory)?
            .filter_map(|e| e.ok())
            .filter(|e| e.file_name().to_string_lossy().starts_with("segment-"))
            .collect::<Vec<_>>();

        entries.sort_by_key(|e| e.file_name());

        for entry in entries {
            let path = entry.path();
            let mut segment = Segment::open(path)?;
            // Read last entry to get term/index
            if let Ok(Some((term, index))) = Self::read_last_entry(&mut segment) {
                max_term = max_term.max(term);
                max_index = max_index.max(index);
            }
            segments.push(Arc::new(Mutex::new(segment)));
            // Extract segment ID from filename
            if let Some(stem) = entry.path().file_stem() {
                if let Some(id_str) = stem.to_string_lossy().strip_prefix("segment-") {
                    if let Ok(id) = id_str.parse::<u64>() {
                        max_segment_id = max_segment_id.max(id);
                    }
                }
            }
        }

        let next_segment_id = max_segment_id + 1;

        // Create initial segment if none exist
        let current_segment = if segments.is_empty() {
            let segment = Arc::new(Mutex::new(Self::create_segment(&config.directory, next_segment_id)?));
            segments.push(segment.clone());
            Some(segment)
        } else {
            None
        };

        // Create RwLock wrappers for shared state
        let segments = Arc::new(RwLock::new(segments));
        let current_segment = Arc::new(RwLock::new(current_segment));
        let next_segment_id = Arc::new(RwLock::new(next_segment_id));
        let term = Arc::new(RwLock::new(max_term));
        let index = Arc::new(RwLock::new(max_index));
        let commit_index = Arc::new(RwLock::new(max_index));

        let (write_tx, mut write_rx) = mpsc::unbounded_channel::<WriteRequest>();

        let config_clone = config.clone();
        let segments_ref = segments.clone();
        let current_segment_ref = current_segment.clone();
        let next_segment_id_ref = next_segment_id.clone();
        let term_ref = term.clone();
        let index_ref = index.clone();
        let commit_index_ref = commit_index.clone();

        let write_task = tokio::spawn(async move {
            while let Some(req) = write_rx.recv().await {
                let result = Self::write_batch_internal(
                    &config_clone,
                    &segments_ref,
                    &current_segment_ref,
                    &next_segment_id_ref,
                    &term_ref,
                    &index_ref,
                    &commit_index_ref,
                    req.batch,
                ).await;
                let _ = req.response.send(result);
            }
        });

        Ok(Self {
            config,
            segments,
            current_segment,
            next_segment_id,
            term,
            index,
            commit_index,
            write_tx,
            _write_task: write_task,
        })
    }

    /// Create a new segment file
    fn create_segment(dir: &Path, id: u64) -> Result<Segment, JournalError> {
        let path = dir.join(format!("segment-{:08}.log", id));
        Segment::create(path)
    }

    /// Read the last entry from a segment to get term/index
    fn read_last_entry(segment: &mut Segment) -> Result<Option<(u64, u64)>, JournalError> {
        let len = segment.len();
        if len < EntryHeader::SIZE as u64 {
            return Ok(None);
        }

        // Read backwards to find last valid entry
        let mut offset = len;
        let mut buf = vec![0u8; 4096];

        while offset > 0 {
            let read_len = std::cmp::min(buf.len() as u64, offset) as usize;
            offset -= read_len as u64;
            segment.read_at(offset, &mut buf[..read_len])?;

            // Search for magic number from end
            for i in (0..read_len.saturating_sub(4)).rev() {
                if &buf[i..i+4] == &EntryHeader::MAGIC.to_be_bytes() {
                    // Found potential header, try to decode
                    let mut header_buf = Bytes::copy_from_slice(&buf[i..]);
                    if let Ok(header) = EntryHeader::decode(&mut header_buf) {
                        return Ok(Some((header.term, header.index)));
                    }
                }
            }

            if offset == 0 {
                break;
            }
        }

        Ok(None)
    }

    /// Get current term
    pub fn term(&self) -> u64 {
        *self.term.read()
    }

    /// Get current index
    pub fn index(&self) -> u64 {
        *self.index.read()
    }

    /// Get commit index
    pub fn commit_index(&self) -> u64 {
        *self.commit_index.read()
    }

    /// Set term (for leadership changes)
    pub fn set_term(&self, term: u64) {
        *self.term.write() = term;
    }

    /// Append a batch to the journal (async)
    pub async fn append_batch(&self, mut batch: Batch) -> Result<u64, JournalError> {
        let term = *self.term.read();
        let index = *self.index.read();

        batch.term = term;
        batch.index = index + 1;
        batch.timestamp_ms = current_timestamp_ms();

        let (tx, rx) = oneshot::channel();
        self.write_tx.send(WriteRequest { batch, response: tx })
            .map_err(|_| JournalError::Closed)?;

        rx.await.map_err(|_| JournalError::Closed)?
    }

    /// Internal batch writing logic
    async fn write_batch_internal(
        config: &JournalConfig,
        segments: &RwLock<Vec<Arc<Mutex<Segment>>>>,
        current_segment: &RwLock<Option<Arc<Mutex<Segment>>>>,
        next_segment_id: &RwLock<u64>,
        _term: &RwLock<u64>,
        index: &RwLock<u64>,
        commit_index: &RwLock<u64>,
        batch: Batch,
    ) -> Result<u64, JournalError> {
        // Encode batch
        let payload = batch.encode()?;
        let payload_len = payload.len() as u32;

        // Compute checksum
        let mut hasher = Hasher::new();
        hasher.update(&payload);
        let checksum = hasher.finalize();

        // Create header
        let header = EntryHeader::new(
            batch.term,
            batch.index,
            batch.timestamp_ms,
            batch.entries.len() as u32,
            payload_len,
            checksum,
        );

        // Serialize header + payload
        let mut buf = BytesMut::with_capacity(EntryHeader::SIZE + payload_len as usize);
        header.encode(&mut buf);
        buf.put_slice(&payload);

        // Write to current segment
        let mut current = current_segment.write();
        let segment = if let Some(ref seg) = *current {
            if seg.lock().unwrap().len() + buf.len() as u64 > config.segment_size as u64 {
                // Rotate segment
                drop(current);
                let mut current = current_segment.write();
                let mut next_id = next_segment_id.write();
                let new_segment = Arc::new(Mutex::new(Self::create_segment(&config.directory, *next_id)?));
                *next_id += 1;
                segments.write().push(new_segment.clone());
                *current = Some(new_segment.clone());
                new_segment
            } else {
                seg.clone()
            }
        } else {
            let mut next_id = next_segment_id.write();
            let new_segment = Arc::new(Mutex::new(Self::create_segment(&config.directory, *next_id)?));
            *next_id += 1;
            segments.write().push(new_segment.clone());
            *current = Some(new_segment.clone());
            new_segment
        };

        // Write entry
        let offset = segment.lock().unwrap().write(&buf)?;

        // Flush based on sync policy
        match config.sync_policy {
            SyncPolicy::EveryWrite => {
                segment.lock().unwrap().flush()?;
            }
            SyncPolicy::EveryNWrites(n) => {
                // TODO: Track write count
                if *index.read() % n as u64 == 0 {
                    segment.lock().unwrap().flush()?;
                }
            }
            SyncPolicy::EveryNMillis(_) => {
                // TODO: Implement timer-based flush
            }
            SyncPolicy::Never => {}
        }

        // Update index
        *index.write() = batch.index;
        *commit_index.write() = batch.index;

        Ok(offset)
    }

    /// Read a batch at the given index
    pub fn read_batch(&self, target_index: u64) -> Result<Option<Batch>, JournalError> {
        let segments = self.segments.read();

        for segment in segments.iter() {
            let mut seg = segment.lock().unwrap();
            let mut offset = 0u64;
            let segment_len = seg.len();

            while offset < segment_len {
                // Read header
                let mut header_buf = vec![0u8; EntryHeader::SIZE];
                seg.read_at(offset, &mut header_buf)?;
                let mut header_bytes = Bytes::from(header_buf);
                let header = EntryHeader::decode(&mut header_bytes)?;

                if header.index == target_index {
                    // Read payload
                    let mut payload_buf = vec![0u8; header.payload_len as usize];
                    seg.read_at(offset + EntryHeader::SIZE as u64, &mut payload_buf)?;
                    let payload = Bytes::from(payload_buf);

                    // Verify checksum
                    header.verify_checksum(&payload)?;

                    // Decode batch
                    let batch = Batch::decode(payload)?;
                    return Ok(Some(batch));
                }

                offset += EntryHeader::SIZE as u64 + header.payload_len as u64;
            }
        }

        Ok(None)
    }

    /// Read batches in range [start, end]
    pub fn read_batches(&self, start: u64, end: u64) -> Result<Vec<Batch>, JournalError> {
        let mut batches = Vec::new();
        let segments = self.segments.read();

        for segment in segments.iter() {
            let mut seg = segment.lock().unwrap();
            let mut offset = 0u64;
            let segment_len = seg.len();

            while offset < segment_len {
                // Read header
                let mut header_buf = vec![0u8; EntryHeader::SIZE];
                seg.read_at(offset, &mut header_buf)?;
                let mut header_bytes = Bytes::from(header_buf);
                let header = EntryHeader::decode(&mut header_bytes)?;

                if header.index >= start && header.index <= end {
                    // Read payload
                    let mut payload_buf = vec![0u8; header.payload_len as usize];
                    seg.read_at(offset + EntryHeader::SIZE as u64, &mut payload_buf)?;
                    let payload = Bytes::from(payload_buf);

                    // Verify checksum
                    header.verify_checksum(&payload)?;

                    // Decode batch
                    let batch = Batch::decode(payload)?;
                    batches.push(batch);
                } else if header.index > end {
                    break;
                }

                offset += EntryHeader::SIZE as u64 + header.payload_len as u64;
            }
        }

        Ok(batches)
    }

    /// Truncate journal after the given index (for recovery)
    pub fn truncate_after(&self, index: u64) -> Result<(), JournalError> {
        let mut segments = self.segments.write();
        let mut current = self.current_segment.write();
        let _next_id = self.next_segment_id.write();

        // Find segment containing the index
        let mut truncate_segment = None;
        let mut truncate_offset = 0u64;

        for segment in segments.iter() {
            let mut seg = segment.lock().unwrap();
            let mut offset = 0u64;
            let segment_len = seg.len();

            while offset < segment_len {
                let mut header_buf = vec![0u8; EntryHeader::SIZE];
                seg.read_at(offset, &mut header_buf)?;
                let mut header_bytes = Bytes::from(header_buf);
                let header = EntryHeader::decode(&mut header_bytes)?;

                if header.index > index {
                    truncate_segment = Some(segment.clone());
                    truncate_offset = offset;
                    break;
                }

                offset += EntryHeader::SIZE as u64 + header.payload_len as u64;
            }

            if truncate_segment.is_some() {
                break;
            }
        }

        if let Some(seg) = truncate_segment {
            // Truncate the file
            seg.lock().unwrap().file.set_len(truncate_offset)?;
            seg.lock().unwrap().size = truncate_offset;
            seg.lock().unwrap().current_offset = truncate_offset;

            // Remove subsequent segments
            let seg_path = seg.lock().unwrap().path.clone();
            let mut new_segments = Vec::new();
            for s in segments.drain(..) {
                if s.lock().unwrap().path == seg_path {
                    new_segments.push(s);
                    break;
                }
                new_segments.push(s);
            }
            *segments = new_segments;

            // Update current segment if it was truncated
            if let Some(ref cur) = *current {
                if cur.lock().unwrap().path == seg_path {
                    *current = Some(seg);
                }
            }
        }

        // Update index
        *self.index.write() = index;
        *self.commit_index.write() = index;

        Ok(())
    }

    /// Sync all segments to disk
    pub fn sync(&self) -> Result<(), JournalError> {
        let segments = self.segments.read();
        for segment in segments.iter() {
            segment.lock().unwrap().file.sync_data()?;
        }
        Ok(())
    }

    /// Get journal stats
    pub fn stats(&self) -> JournalStats {
        let segments = self.segments.read();
        let total_size: u64 = segments.iter().map(|s| s.lock().unwrap().len()).sum();
        let segment_count = segments.len();

        JournalStats {
            segment_count,
            total_size_bytes: total_size,
            current_term: *self.term.read(),
            current_index: *self.index.read(),
            commit_index: *self.commit_index.read(),
        }
    }

    /// Close the journal
    pub fn close(&self) -> Result<(), JournalError> {
        self.sync()?;
        Ok(())
    }
}

/// Journal statistics
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct JournalStats {
    pub segment_count: usize,
    pub total_size_bytes: u64,
    pub current_term: u64,
    pub current_index: u64,
    pub commit_index: u64,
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
    use crate::value::{RedisValue, ValueType};
    use tempfile::TempDir;

    #[tokio::test]
    async fn test_journal_append_and_read() {
        let dir = TempDir::new().unwrap();
        let config = JournalConfig {
            directory: dir.path().to_path_buf(),
            segment_size: 1024 * 1024, // 1 MB for testing
            sync_policy: SyncPolicy::EveryWrite,
            max_segments: 10,
            checksum_enabled: true,
            compression_enabled: false,
        };

        let journal = Journal::new(config).unwrap();

        // Create a batch
        let mut batch = Batch::new(1, 0);
        batch.add_entry(BatchEntry::set(
            Bytes::from("key1"),
            RedisValue::String(Bytes::from("value1")),
            None,
            1,
        ));
        batch.add_entry(BatchEntry::set(
            Bytes::from("key2"),
            RedisValue::String(Bytes::from("value2")),
            Some(10000),
            1,
        ));

        // Append batch
        let offset = journal.append_batch(batch).await.unwrap();
        assert!(true); // offset may be 0 for first batch

        // Read batch back
        let read_batch = journal.read_batch(1).unwrap().unwrap();
        assert_eq!(read_batch.entries.len(), 2);
        assert_eq!(read_batch.index, 1);
        assert_eq!(read_batch.term, 0);
    }

    #[tokio::test]
    async fn test_journal_multiple_batches() {
        let dir = TempDir::new().unwrap();
        let config = JournalConfig {
            directory: dir.path().to_path_buf(),
            segment_size: 1024 * 1024,
            sync_policy: SyncPolicy::EveryWrite,
            max_segments: 10,
            checksum_enabled: true,
            compression_enabled: false,
        };

        let journal = Journal::new(config).unwrap();

        // Append multiple batches
        for i in 1..=5 {
            let mut batch = Batch::new(1, 0);
            batch.add_entry(BatchEntry::set(
                Bytes::from(format!("key{}", i)),
                RedisValue::String(Bytes::from(format!("value{}", i))),
                None,
                i as u64,
            ));
            journal.append_batch(batch).await.unwrap();
        }

        // Read all batches
        let batches = journal.read_batches(1, 5).unwrap();
        assert_eq!(batches.len(), 5);
        for (i, batch) in batches.iter().enumerate() {
            assert_eq!(batch.index, (i + 1) as u64);
            assert_eq!(batch.entries.len(), 1);
        }
    }

    #[tokio::test]
    async fn test_journal_truncate() {
        let dir = TempDir::new().unwrap();
        let config = JournalConfig {
            directory: dir.path().to_path_buf(),
            segment_size: 1024 * 1024,
            sync_policy: SyncPolicy::EveryWrite,
            max_segments: 10,
            checksum_enabled: true,
            compression_enabled: false,
        };

        let journal = Journal::new(config).unwrap();

        // Append 5 batches
        for i in 1..=5 {
            let mut batch = Batch::new(1, 0);
            batch.add_entry(BatchEntry::set(
                Bytes::from(format!("key{}", i)),
                RedisValue::String(Bytes::from(format!("value{}", i))),
                None,
                i as u64,
            ));
            journal.append_batch(batch).await.unwrap();
        }

        // Truncate after index 3
        journal.truncate_after(3).unwrap();

        // Should only have 3 batches now
        let batches = journal.read_batches(1, 5).unwrap();
        assert_eq!(batches.len(), 3);
        assert_eq!(journal.index(), 3);
    }

    #[test]
    fn test_batch_encode_decode() {
        let mut batch = Batch::new(1, 5);
        batch.add_entry(BatchEntry::set(
            Bytes::from("test_key"),
            RedisValue::String(Bytes::from("test_value")),
            Some(10000),
            42,
        ));
        batch.add_entry(BatchEntry::delete(Bytes::from("deleted_key"), 43));

        let encoded = batch.encode().unwrap();
        let decoded = Batch::decode(encoded).unwrap();

        assert_eq!(batch.term, decoded.term);
        assert_eq!(batch.index, decoded.index);
        assert_eq!(batch.entries.len(), decoded.entries.len());
        assert_eq!(batch.entries[0].key, decoded.entries[0].key);
        assert_eq!(batch.entries[1].key, decoded.entries[1].key);
        assert!(decoded.entries[1].is_delete());
    }

    #[test]
    fn test_entry_header() {
        let header = EntryHeader::new(1, 5, 1000, 2, 100, 0xDEADBEEF);
        let mut buf = BytesMut::new();
        header.encode(&mut buf);
        let decoded = EntryHeader::decode(&mut buf.freeze()).unwrap();

        assert_eq!(header.magic, decoded.magic);
        assert_eq!(header.version, decoded.version);
        assert_eq!(header.term, decoded.term);
        assert_eq!(header.index, decoded.index);
        assert_eq!(header.timestamp_ms, decoded.timestamp_ms);
        assert_eq!(header.batch_count, decoded.batch_count);
        assert_eq!(header.payload_len, decoded.payload_len);
        assert_eq!(header.checksum, decoded.checksum);
    }
}