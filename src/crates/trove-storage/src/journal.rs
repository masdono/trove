//! Append-only journal for durable mutation logging
//! Implements F023: Encode length, version, term, index, batch, checksum and absolute deadlines

use bytes::{Buf, BufMut, Bytes, BytesMut};
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use std::fs::{File, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;
use thiserror::Error;
use tokio::sync::{watch, Notify};

use crate::value::TroveValue;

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
            directory: PathBuf::from("/var/lib/trove/journal"),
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
    #[error(transparent)] // Otherwise the cause appears twice where a whole chain is printed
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
    #[error("Journal stopped after a failed write or fsync; restart to recover")]
    Failed,
    #[error("Journal is readable up to entry {found}, but entry {committed} was already confirmed. \
             Restore a backup, or delete the COMMITTED file to accept the loss")]
    CommittedDataLost { found: u64, committed: u64 },
    #[error("Entry was removed by a journal truncation")]
    Truncated,
    #[error("Journal directory {0} is in use by another process")]
    Locked(PathBuf),
    #[error("Invalid database index {0}")]
    InvalidDatabase(u8),
    #[error("Invalid term: expected {expected}, got {actual}")]
    InvalidTerm { expected: u64, actual: u64 },
    #[error("Invalid index: expected {expected}, got {actual}")]
    InvalidIndex { expected: u64, actual: u64 },
}

/// Journal entry header (fixed size for fast parsing)
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[repr(C)]
pub struct EntryHeader {
    pub magic: u32,           // Magic number for validation (0x5452564A = "TRVJ")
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
    pub const MAGIC: u32 = 0x5452564A; // "TRVJ"
    pub const SIZE: usize = 48; // Fields plus a CRC32 of their own
    /// Version 1 had no header checksum. No server ever wrote it (the `trove-server` binary
    /// did not start a server), so there is no reader for it.
    pub const VERSION: u16 = 2;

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
        // The header has its own checksum, so a damaged length is never mistaken for a torn write.
        let start = buf.len() - (Self::SIZE - 4);
        let header_checksum = crc32fast::hash(&buf[start..]);
        buf.put_u32(header_checksum);
    }

    pub fn decode(buf: &mut Bytes) -> Result<Self, JournalError> {
        if buf.remaining() < Self::SIZE {
            return Err(JournalError::CorruptedEntry {
                offset: 0,
                reason: "Insufficient data for header".to_string(),
            });
        }

        let computed = crc32fast::hash(&buf[..Self::SIZE - 4]);
        let magic = buf.get_u32();
        if magic != Self::MAGIC {
            return Err(JournalError::CorruptedEntry {
                offset: 0,
                reason: format!("Invalid magic: {:#x}", magic),
            });
        }

        let version = buf.get_u16();
        if version != Self::VERSION {
            return Err(JournalError::CorruptedEntry {
                offset: 0,
                reason: format!("Unsupported entry version {}", version),
            });
        }
        let flags = buf.get_u16();
        let term = buf.get_u64();
        let index = buf.get_u64();
        let timestamp_ms = buf.get_u64();
        let batch_count = buf.get_u32();
        let payload_len = buf.get_u32();
        let checksum = buf.get_u32();
        let header_checksum = buf.get_u32();
        if header_checksum != computed {
            return Err(JournalError::ChecksumMismatch { expected: header_checksum, actual: computed });
        }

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
        let computed = crc32fast::hash(payload);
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
    pub value: Option<TroveValue>, // None = delete
    pub expiry_ms: Option<u64>,    // Absolute deadline
    pub version: u64,              // For optimistic locking
    pub flags: u32,                // Operation flags
    pub db: u8,                    // Target database
}

impl BatchEntry {
    const DELETE: u32 = 1;
    const FLUSH: u32 = 2;

    /// Target another database than 0
    pub fn in_db(mut self, db: u8) -> Self {
        self.db = db;
        self
    }

    /// Remove every key of a database
    pub fn flush(db: u8) -> Self {
        Self { key: Bytes::new(), value: None, expiry_ms: None, version: 0, flags: Self::FLUSH, db }
    }

    pub fn is_flush(&self) -> bool {
        self.flags & Self::FLUSH != 0
    }

    pub fn set(key: Bytes, value: TroveValue, expiry_ms: Option<u64>, version: u64) -> Self {
        Self {
            key,
            value: Some(value),
            expiry_ms,
            version,
            flags: 0,
            db: 0,
        }
    }

    pub fn delete(key: Bytes, version: u64) -> Self {
        Self {
            key,
            value: None,
            expiry_ms: None,
            version,
            flags: Self::DELETE,
            db: 0,
        }
    }

    pub fn is_delete(&self) -> bool {
        self.flags & Self::DELETE != 0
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
            buf.put_u8(entry.expiry_ms.is_some() as u8);
            buf.put_u64(entry.expiry_ms.unwrap_or(0));

            // Version
            buf.put_u64(entry.version);

            // Flags
            buf.put_u32(entry.flags);
            buf.put_u8(entry.db);
        }

        Ok(buf.freeze())
    }

    pub fn decode(mut buf: Bytes) -> Result<Self, JournalError> {
        if buf.remaining() < 32 {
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

        let mut entries = Vec::new();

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
                Some(TroveValue::decode(value_bytes)?)
            } else {
                None
            };

            if buf.remaining() < 9 {
                return Err(JournalError::CorruptedEntry {
                    offset: 0,
                    reason: "Insufficient data for expiry".to_string(),
                });
            }
            let has_expiry = buf.get_u8() == 1;
            let expiry_ms = buf.get_u64();
            let expiry = has_expiry.then_some(expiry_ms);

            if buf.remaining() < 8 {
                return Err(JournalError::CorruptedEntry {
                    offset: 0,
                    reason: "Insufficient data for version".to_string(),
                });
            }
            let version = buf.get_u64();

            if buf.remaining() < 5 {
                return Err(JournalError::CorruptedEntry {
                    offset: 0,
                    reason: "Insufficient data for flags".to_string(),
                });
            }
            let flags = buf.get_u32();
            let db = buf.get_u8();

            entries.push(BatchEntry {
                key,
                value,
                expiry_ms: expiry,
                version,
                flags,
                db,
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

/// Journal segment file, opened in append mode so reads can never move the write position
struct Segment {
    path: PathBuf,
    file: File,
    len: u64,
    /// Index of the first entry, or of the entry that will be written first
    first_index: u64,
}

impl Segment {
    fn create(dir: &Path, id: u64, first_index: u64) -> Result<Self, JournalError> {
        let path = dir.join(format!("segment-{:08}.log", id));
        let file = private_file().create_new(true).append(true).read(true).open(&path)?;
        sync_dir(dir)?;
        Ok(Self { path, file, len: 0, first_index })
    }

    fn open(path: PathBuf) -> Result<Self, JournalError> {
        let file = OpenOptions::new().append(true).read(true).open(&path)?;
        let len = file.metadata()?.len();
        Ok(Self { path, file, len, first_index: 0 })
    }

    /// Visit every record in order. The callback returns false to stop.
    /// On a journal that has failed and is still open, a partial record may lie behind the last entry.
    fn for_each(
        &self,
        mut visit: impl FnMut(u64, &EntryHeader, Bytes) -> Result<bool, JournalError>,
    ) -> Result<(), JournalError> {
        let data = Bytes::from(std::fs::read(&self.path)?);
        let mut offset = 0;
        while offset < data.len() {
            match parse_record(&data, offset) {
                Record::Valid(header, payload) => {
                    let next = offset + EntryHeader::SIZE + payload.len();
                    if !visit(offset as u64, &header, payload)? {
                        return Ok(());
                    }
                    offset = next;
                }
                Record::Torn => return Err(corrupted(offset, "Unexpected end of segment")),
                Record::Corrupt(reason) => return Err(corrupted(offset, &reason)),
            }
        }
        Ok(())
    }

    fn truncate(&mut self, len: u64) -> Result<(), JournalError> {
        self.file.set_len(len)?;
        self.file.sync_all()?;
        self.len = len;
        Ok(())
    }

    /// Archive and cut an incomplete record left by a crash during the last write.
    /// Any other damage is an error and leaves the file untouched.
    /// So is a tail that reaches back into entries up to `committed`.
    fn repair_tail(&mut self, mut index: u64, committed: u64) -> Result<(), JournalError> {
        let data = Bytes::from(std::fs::read(&self.path)?);
        let mut offset = 0;
        loop {
            if offset == data.len() {
                return Ok(());
            }
            match parse_record(&data, offset) {
                Record::Valid(header, payload) => {
                    index = header.index;
                    offset += EntryHeader::SIZE + payload.len();
                }
                Record::Corrupt(reason) => return Err(corrupted(offset, &reason)),
                Record::Torn => break,
            }
        }
        if index < committed {
            return Err(JournalError::CommittedDataLost { found: index, committed });
        }
        let archive = self.path.with_extension(format!("torn-{}", current_timestamp_ms()));
        let mut file = private_file().create(true).truncate(true).write(true).open(&archive)?;
        file.write_all(&data[offset..])?;
        file.sync_all()?;
        sync_dir(self.path.parent().expect("segments live in a directory"))?;
        tracing::warn!(segment = %self.path.display(), offset, archive = %archive.display(), "removed incomplete journal tail");
        self.truncate(offset as u64)
    }
}

enum Record {
    Valid(EntryHeader, Bytes),
    /// The file ends before the record does
    Torn,
    Corrupt(String),
}

fn parse_record(data: &Bytes, offset: usize) -> Record {
    let rest = data.slice(offset..);
    // Some filesystems extend a file with zeros when power fails before the data is written.
    if rest.len() < EntryHeader::SIZE || rest.iter().all(|b| *b == 0) {
        return Record::Torn;
    }
    let header = match EntryHeader::decode(&mut rest.clone()) {
        Ok(header) => header,
        Err(e) => return Record::Corrupt(e.to_string()),
    };
    let end = EntryHeader::SIZE + header.payload_len as usize;
    if rest.len() < end {
        return Record::Torn;
    }
    let payload = rest.slice(EntryHeader::SIZE..end);
    match header.verify_checksum(&payload) {
        Ok(()) => Record::Valid(header, payload),
        Err(e) => Record::Corrupt(e.to_string()),
    }
}

fn corrupted(offset: usize, reason: &str) -> JournalError {
    JournalError::CorruptedEntry { offset: offset as u64, reason: reason.to_string() }
}

/// Options for files that only the owner may read, if they are new
fn private_file() -> OpenOptions {
    let mut options = OpenOptions::new();
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    options
}

/// Create the journal folder and missing parents, for the owner only
fn create_private_dir(dir: &Path) -> Result<(), JournalError> {
    let mut builder = std::fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
    Ok(builder.create(dir)?)
}

/// Make file creation and removal durable
fn sync_dir(dir: &Path) -> Result<(), JournalError> {
    #[cfg(unix)]
    File::open(dir)?.sync_all()?;
    #[cfg(not(unix))]
    let _ = dir;
    Ok(())
}

/// Remembers the last entry known to be on disk, to tell damage to confirmed entries from a
/// write that a crash cut short. It is written after the fsync it reports and not synced
/// itself, so after a power failure it may be behind, but never ahead.
struct CommitMark(File);

impl CommitMark {
    fn open(dir: &Path) -> Result<(Self, u64), JournalError> {
        let mut file = private_file().create(true).truncate(false).read(true).write(true).open(dir.join("COMMITTED"))?;
        let mut data = Vec::new();
        file.read_to_end(&mut data)?;
        let index = match <[u8; 12]>::try_from(data.as_slice()) {
            Ok(data) if crc32fast::hash(&data[..8]).to_be_bytes() == data[8..] => (&data[..8]).get_u64(),
            _ => {
                if !data.is_empty() {
                    tracing::warn!("COMMITTED file is unreadable; a damaged journal tail cannot be detected this time");
                    // Otherwise surplus bytes would keep it unreadable for ever.
                    file.set_len(0)?;
                }
                0
            }
        };
        Ok((Self(file), index))
    }

    fn write(&self, index: u64) -> std::io::Result<()> {
        let mut data = index.to_be_bytes().to_vec();
        data.extend(crc32fast::hash(&data).to_be_bytes());
        let mut file = &self.0;
        file.seek(SeekFrom::Start(0))?;
        file.write_all(&data)
    }
}

struct Inner {
    segments: Vec<Segment>,
    next_segment_id: u64,
    term: u64,
    index: u64,
    unsynced_writes: u32,
}

/// What is known to be on disk. After a failure `index` never moves again.
#[derive(Clone, Copy)]
struct Durable {
    index: u64,
    failed: bool,
    /// Replaced by truncation, after which an index may name a different entry
    epoch: u64,
}

/// Unique across every journal of this process, so a token never fits another journal
fn next_epoch() -> u64 {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    NEXT.fetch_add(1, Ordering::Relaxed)
}

/// Identifies one appended entry, also after a truncation reuses its index
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[must_use = "a write must not be acknowledged before wait_durable"]
pub struct Appended {
    pub index: u64,
    epoch: u64,
}

struct Shared {
    config: JournalConfig,
    inner: Mutex<Inner>,
    durable: watch::Sender<Durable>,
    /// Held during every fsync. Taken after `inner`, never before it.
    sync_lock: Mutex<CommitMark>,
    dirty: Notify,
    #[cfg(feature = "faults")]
    faults: crate::faults::Faults,
}

impl Shared {
    fn fail(&self) {
        self.durable.send_modify(|d| d.failed = true);
    }

    /// Always Ok, unless a test asked for an error in place of this operation's result
    fn fault(&self, _operation: &'static str) -> std::io::Result<()> {
        #[cfg(feature = "faults")]
        self.faults.before(_operation)?;
        Ok(())
    }

    /// The only place that fsyncs journal data. One at a time, and the result is published
    /// before the next one starts: the kernel reports a write error only once.
    fn sync_file(&self, file: &File, index: u64, epoch: u64) -> Result<(), JournalError> {
        let mark = self.sync_lock.lock();
        if self.durable.borrow().failed {
            return Err(JournalError::Failed);
        }
        if let Err(e) = self.fault("sync").and_then(|()| file.sync_data()) {
            tracing::error!(error = %e, "journal fsync failed; refusing further writes");
            // Never retry: the kernel may already have dropped the dirty pages.
            self.fail();
            return Err(e.into());
        }
        let durable = *self.durable.borrow();
        if durable.epoch == epoch && index > durable.index {
            if let Err(e) = mark.write(index) {
                // The data itself is safe; only a later damage check gets weaker.
                tracing::warn!(error = %e, "could not update the COMMITTED file");
            }
        }
        self.durable.send_modify(|d| {
            if !d.failed && d.epoch == epoch {
                d.index = d.index.max(index);
            }
        });
        Ok(())
    }

    /// One fsync covers every batch appended before it started.
    async fn sync_current(self: &Arc<Self>) {
        let (file, index, epoch) = {
            let mut inner = self.inner.lock();
            let durable = *self.durable.borrow();
            if durable.failed || inner.index == durable.index {
                return;
            }
            inner.unsynced_writes = 0;
            let segment = inner.segments.last().expect("journal always has a segment");
            (segment.file.try_clone(), inner.index, durable.epoch)
        };
        let shared = self.clone();
        let done = tokio::task::spawn_blocking(move || match file {
            Ok(file) => {
                // Failures are published by sync_file itself.
                let _ = shared.sync_file(&file, index, epoch);
            }
            Err(e) => {
                tracing::error!(error = %e, "journal fsync failed; refusing further writes");
                shared.fail();
            }
        })
        .await;
        if done.is_err() {
            self.fail();
        }
    }

    async fn run_flusher(self: Arc<Self>) {
        loop {
            match self.config.sync_policy {
                SyncPolicy::Never => return,
                SyncPolicy::EveryNMillis(ms) => tokio::time::sleep(Duration::from_millis(ms.max(1))).await,
                SyncPolicy::EveryWrite | SyncPolicy::EveryNWrites(_) => self.dirty.notified().await,
            }
            self.sync_current().await;
        }
    }
}

/// Append-only journal for durable mutation logging
pub struct Journal {
    shared: Arc<Shared>,
    flusher: tokio::task::JoinHandle<()>,
    /// Held for the life of the journal; two writers would corrupt it
    lock: File,
}

impl Drop for Journal {
    fn drop(&mut self) {
        self.flusher.abort();
        // Abort does not stop an fsync that is already running. Wait for it, and turn away one
        // that has not started, before the directory lock is released to another journal.
        let _guard = self.shared.sync_lock.lock();
        self.shared.fail();
        // Closing the file is not enough: a program that another thread is just starting has a copy of
        // it until its exec. Nothing can write or sync any more, because the journal has failed.
        if let Err(e) = self.lock.unlock() {
            tracing::warn!(error = %e, "could not unlock the journal folder");
        }
    }
}

impl Journal {
    /// Open the journal, verifying every record and repairing an incomplete tail
    pub fn new(config: JournalConfig) -> Result<Self, JournalError> {
        create_private_dir(&config.directory)?;
        #[cfg(feature = "faults")]
        let config = JournalConfig {
            segment_size: crate::faults::segment_size(&config.directory).unwrap_or(config.segment_size),
            ..config
        };
        let lock = private_file().create(true).truncate(false).write(true).open(config.directory.join("LOCK"))?;
        match lock.try_lock() {
            Ok(()) => {}
            Err(std::fs::TryLockError::WouldBlock) => return Err(JournalError::Locked(config.directory)),
            Err(std::fs::TryLockError::Error(e)) => return Err(e.into()),
        }
        // Otherwise a power failure could remove a new folder together with confirmed entries.
        // Folders that exist already may come from a start that crashed before this point.
        for dir in config.directory.canonicalize()?.ancestors() {
            sync_dir(dir).map_err(|e| std::io::Error::other(format!("cannot sync folder {}: {e}", dir.display())))?;
        }

        let mut ids = Vec::new();
        for entry in std::fs::read_dir(&config.directory)? {
            let name = entry?.file_name().to_string_lossy().into_owned();
            let id = name.strip_prefix("segment-").and_then(|n| n.strip_suffix(".log")).and_then(|n| n.parse::<u64>().ok());
            if let Some(id) = id {
                ids.push((id, name));
            }
        }
        ids.sort();
        let next_segment_id = ids.last().map_or(1, |(id, _)| id + 1);

        let mut segments = Vec::new();
        for (_, name) in ids {
            segments.push(Segment::open(config.directory.join(name))?);
        }
        let (mark, committed) = CommitMark::open(&config.directory)?;
        let (mut term, mut index) = (0, 0);
        let count = segments.len();
        for (i, segment) in segments.iter_mut().enumerate() {
            if i + 1 == count {
                segment.repair_tail(index, committed)?;
            }
            segment.first_index = index + 1;
            segment.for_each(|offset, header, _| {
                if header.index != index + 1 || header.term < term {
                    return Err(corrupted(
                        offset as usize,
                        &format!("Entry {} (term {}) does not follow entry {} (term {})", header.index, header.term, index, term),
                    ));
                }
                (term, index) = (header.term, header.index);
                Ok(true)
            })?;
        }

        if index < committed {
            return Err(JournalError::CommittedDataLost { found: index, committed });
        }

        let mut inner = Inner { segments, next_segment_id, term, index, unsynced_writes: 0 };
        if inner.segments.is_empty() {
            inner.segments.push(Segment::create(&config.directory, next_segment_id, 1)?);
            inner.next_segment_id += 1;
        }
        // What was read back may still only be in the page cache.
        inner.segments.last().expect("segment").file.sync_data()?;
        mark.write(index)?;

        #[cfg(feature = "faults")]
        let faults = crate::faults::Faults::new(&config.directory);
        let shared = Arc::new(Shared {
            config,
            inner: Mutex::new(inner),
            durable: watch::Sender::new(Durable { index, failed: false, epoch: next_epoch() }),
            sync_lock: Mutex::new(mark),
            dirty: Notify::new(),
            #[cfg(feature = "faults")]
            faults,
        });
        let flusher = tokio::spawn(shared.clone().run_flusher());
        Ok(Self { shared, flusher, lock })
    }

    /// Get current term
    pub fn term(&self) -> u64 {
        self.shared.inner.lock().term
    }

    /// Get the last appended index
    pub fn index(&self) -> u64 {
        self.shared.inner.lock().index
    }

    /// Get the last index known to be on disk
    pub fn commit_index(&self) -> u64 {
        self.shared.durable.borrow().index
    }

    /// Token of the last appended entry, for `wait_durable` and `is_lost`
    pub fn position(&self) -> Appended {
        let inner = self.shared.inner.lock();
        Appended { index: inner.index, epoch: self.shared.durable.borrow().epoch }
    }

    /// Whether a write, an fsync or the creation of a segment failed. That is final: the journal
    /// accepts nothing more until it is opened again.
    pub fn has_failed(&self) -> bool {
        self.shared.durable.borrow().failed
    }

    /// Whether the journal failed before this entry was synced, so that it never will be.
    /// Does not wait.
    pub fn is_lost(&self, entry: Appended) -> bool {
        let durable = *self.shared.durable.borrow();
        durable.failed && (durable.epoch != entry.epoch || durable.index < entry.index)
    }

    /// Raise the term (for leadership changes). Terms never go back.
    pub fn set_term(&self, term: u64) {
        let mut inner = self.shared.inner.lock();
        inner.term = inner.term.max(term);
    }

    /// Append a batch and wait until the sync policy considers it safe. Returns its index.
    pub async fn append_batch(&self, batch: Batch) -> Result<u64, JournalError> {
        let appended = self.append(batch)?;
        self.wait_durable(appended).await?;
        Ok(appended.index)
    }

    /// Append a batch without waiting for fsync. Callers must not acknowledge the
    /// write before `wait_durable` returns.
    ///
    /// Any IO error is final, a full disk too: what reached the file is unknown then, and more
    /// entries behind an unfinished one would make the journal unreadable.
    pub fn append(&self, batch: Batch) -> Result<Appended, JournalError> {
        self.append_limited(batch, u32::MAX as usize)
    }

    fn append_limited(&self, mut batch: Batch, max_payload: usize) -> Result<Appended, JournalError> {
        let config = &self.shared.config;
        if self.has_failed() {
            return Err(JournalError::Failed);
        }
        // Before the lock: a test may hold the append here until a sync is held, which needs the lock.
        let fault = self.shared.fault("append");
        let mut inner = self.shared.inner.lock();
        let durable = *self.shared.durable.borrow();
        if durable.failed {
            return Err(JournalError::Failed);
        }
        batch.term = inner.term;
        batch.index = inner.index + 1;
        batch.timestamp_ms = current_timestamp_ms();

        let payload = batch.encode()?;
        if payload.len() > max_payload {
            return Err(JournalError::EntryTooLarge { size: payload.len(), max: max_payload });
        }
        let header = EntryHeader::new(
            batch.term,
            batch.index,
            batch.timestamp_ms,
            batch.entries.len() as u32,
            payload.len() as u32,
            crc32fast::hash(&payload),
        );
        let mut record = BytesMut::with_capacity(EntryHeader::SIZE + payload.len());
        header.encode(&mut record);
        record.put_slice(&payload);

        let current = inner.segments.last().expect("journal always has a segment");
        if current.len > 0 && current.len + record.len() as u64 > config.segment_size as u64 {
            // Older segments are always fully synced, so the flusher only handles the last one.
            self.shared.sync_file(&current.file, inner.index, durable.epoch)?;
            let segment = self
                .shared
                .fault("create")
                .map_err(JournalError::from)
                .and_then(|()| Segment::create(&config.directory, inner.next_segment_id, batch.index))
                .inspect_err(|e| {
                    tracing::error!(error = %e, "could not create a journal segment; refusing further writes");
                    self.shared.fail();
                })?;
            inner.next_segment_id += 1;
            inner.segments.push(segment);
        }

        let segment = inner.segments.last_mut().expect("journal always has a segment");
        let written = fault.and_then(|()| segment.file.write_all(&record));
        #[cfg(feature = "faults")]
        if written.as_ref().is_err_and(crate::faults::is_partial) {
            let _ = segment.file.write_all(&record[..record.len() / 2]);
        }
        if let Err(e) = written {
            tracing::error!(error = %e, "journal write failed; refusing further writes");
            self.shared.fail();
            return Err(e.into());
        }
        segment.len += record.len() as u64;
        inner.index = batch.index;
        match config.sync_policy {
            SyncPolicy::EveryWrite => self.shared.dirty.notify_one(),
            SyncPolicy::EveryNWrites(n) => {
                inner.unsynced_writes += 1;
                if inner.unsynced_writes >= n {
                    self.shared.dirty.notify_one();
                }
            }
            SyncPolicy::EveryNMillis(_) | SyncPolicy::Never => {}
        }
        Ok(Appended { index: batch.index, epoch: durable.epoch })
    }

    /// Wait until the entry is as safe as the sync policy promises: on disk for `EveryWrite`,
    /// fewer than n writes ahead of the disk for `EveryNWrites`. The others return at once. Any truncation after the append makes this fail,
    /// even if the entry itself was kept: the caller has to treat the outcome as unknown.
    pub async fn wait_durable(&self, entry: Appended) -> Result<(), JournalError> {
        let mut durable = self.shared.durable.subscribe();
        let allowed_behind = match self.shared.config.sync_policy {
            SyncPolicy::EveryWrite => 0,
            SyncPolicy::EveryNWrites(n) => u64::from(n.saturating_sub(1)),
            SyncPolicy::EveryNMillis(_) | SyncPolicy::Never => u64::MAX,
        };
        let state = *durable
            .wait_for(|d| d.failed || d.epoch != entry.epoch || entry.index.saturating_sub(d.index) <= allowed_behind)
            .await
            .map_err(|_| JournalError::Closed)?;
        if state.epoch != entry.epoch {
            return Err(JournalError::Truncated);
        }
        if state.failed && state.index < entry.index {
            return Err(JournalError::Failed);
        }
        Ok(())
    }

    /// Wait until everything appended so far is safe. Replies to reads need this too:
    /// a batch is visible in memory before its fsync finishes, and stays so if that fails.
    pub async fn barrier(&self) -> Result<(), JournalError> {
        if self.has_failed() {
            return Err(JournalError::Failed);
        }
        self.wait_durable(self.position()).await
    }

    /// Read a batch at the given index
    pub fn read_batch(&self, target_index: u64) -> Result<Option<Batch>, JournalError> {
        Ok(self.read_batches(target_index, target_index)?.pop())
    }

    /// Read batches in range [start, end]
    pub fn read_batches(&self, start: u64, end: u64) -> Result<Vec<Batch>, JournalError> {
        let mut batches = Vec::new();
        if start > end {
            return Ok(batches);
        }
        self.replay(start, |batch| {
            let more = batch.index < end;
            if batch.index <= end {
                batches.push(batch);
            }
            Ok(more)
        })?;
        Ok(batches)
    }

    /// Visit every batch from `start` on, in order, until the callback returns false.
    /// The journal is locked meanwhile, so the callback must not call back into it.
    pub(crate) fn replay(
        &self,
        start: u64,
        mut visit: impl FnMut(Batch) -> Result<bool, JournalError>,
    ) -> Result<(), JournalError> {
        let inner = self.shared.inner.lock();
        // ponytail: skips whole segments but scans the one holding `start`; add record
        // offsets if replicas start reading single entries often.
        let first = inner.segments.partition_point(|s| s.first_index <= start).saturating_sub(1);
        let mut more = true;
        for segment in &inner.segments[first..] {
            segment.for_each(|_, header, payload| {
                if header.index >= start {
                    // Copied, so that a kept batch does not keep the whole segment in memory.
                    more = visit(Batch::decode(Bytes::copy_from_slice(&payload))?)?;
                }
                Ok(more)
            })?;
            if !more {
                break;
            }
        }
        Ok(())
    }

    /// Remove every entry after the given index, on disk as well as in this journal.
    ///
    /// A `Keyspace` built on this journal keeps the removed writes in memory, so it has to
    /// be rebuilt with `Keyspace::new` afterwards.
    pub fn truncate_after(&self, index: u64) -> Result<(), JournalError> {
        let mut inner = self.shared.inner.lock();
        if index >= inner.index {
            return Ok(());
        }
        if self.shared.durable.borrow().failed {
            return Err(JournalError::Failed);
        }

        let mut cut = None;
        for (i, segment) in inner.segments.iter().enumerate() {
            segment.for_each(|offset, header, _| {
                if header.index > index {
                    cut = Some((i, offset));
                }
                Ok(cut.is_none())
            })?;
            if cut.is_some() {
                break;
            }
        }
        self.shared.durable.send_modify(|d| {
            d.epoch = next_epoch();
            d.index = d.index.min(index);
        });
        if let Some((keep, offset)) = cut {
            // A background fsync may be about to report a failure; wait for it.
            let mark = self.shared.sync_lock.lock();
            if self.shared.durable.borrow().failed {
                return Err(JournalError::Failed);
            }
            if let Err(e) = inner.segments[keep]
                .file
                // The marker must never be ahead of the data: kept entries may not be synced yet.
                .sync_data()
                .and_then(|_| mark.write(index))
                .and_then(|_| mark.0.sync_all())
                .map_err(JournalError::from)
                .and_then(|_| self.remove_from(&mut inner, keep, offset))
            {
                // Files and memory may disagree now; only a restart can tell.
                self.shared.fail();
                return Err(e);
            }
        }
        inner.index = index;
        // Everything kept was synced by the truncation, and the flusher ignores older epochs.
        self.shared.durable.send_modify(|d| d.index = index);
        Ok(())
    }

    fn remove_from(&self, inner: &mut Inner, keep: usize, offset: u64) -> Result<(), JournalError> {
        // Newest first: a crash half way still leaves a history without gaps.
        while inner.segments.len() > keep + 1 {
            std::fs::remove_file(&inner.segments.last().expect("segment").path)?;
            inner.segments.pop();
            sync_dir(&self.shared.config.directory)?;
        }
        inner.segments[keep].truncate(offset)
    }

    /// Sync the journal to disk now
    pub fn sync(&self) -> Result<(), JournalError> {
        let inner = self.shared.inner.lock();
        let epoch = self.shared.durable.borrow().epoch;
        self.shared.sync_file(&inner.segments.last().expect("journal always has a segment").file, inner.index, epoch)
    }

    /// Get journal stats
    pub fn stats(&self) -> JournalStats {
        let inner = self.shared.inner.lock();
        JournalStats {
            segment_count: inner.segments.len(),
            total_size_bytes: inner.segments.iter().map(|s| s.len).sum(),
            current_term: inner.term,
            current_index: inner.index,
            commit_index: self.shared.durable.borrow().index,
        }
    }

    /// Close the journal
    pub fn close(&self) -> Result<(), JournalError> {
        self.sync()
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

pub(crate) fn current_timestamp_ms() -> u64 {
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
            TroveValue::String(Bytes::from("value1")),
            None,
            1,
        ));
        batch.add_entry(BatchEntry::set(
            Bytes::from("key2"),
            TroveValue::String(Bytes::from("value2")),
            Some(10000),
            1,
        ));

        // Append batch
        assert_eq!(journal.append_batch(batch).await.unwrap(), 1);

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
                TroveValue::String(Bytes::from(format!("value{}", i))),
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
                TroveValue::String(Bytes::from(format!("value{}", i))),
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

    #[tokio::test]
    async fn failed_fsync_never_turns_into_success() {
        let dir = TempDir::new().unwrap();
        let journal = Journal::new(JournalConfig { directory: dir.path().to_path_buf(), ..Default::default() }).unwrap();
        journal.append_batch(Batch::new(0, 0)).await.unwrap();
        let pending = journal.append(Batch::new(0, 0)).unwrap();
        journal.shared.fail();
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert!(journal.sync().is_err());
        assert!(journal.append(Batch::new(0, 0)).is_err());
        assert_eq!(journal.commit_index(), 1);
        assert!(journal.barrier().await.is_err(), "reads are fenced as well");
        assert!(matches!(journal.wait_durable(pending).await, Err(JournalError::Failed)));
    }

    #[tokio::test]
    async fn a_refused_size_is_not_final() {
        let dir = TempDir::new().unwrap();
        let journal = Journal::new(JournalConfig { directory: dir.path().to_path_buf(), ..Default::default() }).unwrap();
        let size = Batch::new(0, 0).encode().unwrap().len();
        let refused = journal.append_limited(Batch::new(0, 0), size - 1);
        assert!(matches!(refused, Err(JournalError::EntryTooLarge { size: s, max }) if s == size && max == size - 1));
        assert!(!journal.has_failed());
        let appended = journal.append_limited(Batch::new(0, 0), size).unwrap();
        journal.wait_durable(appended).await.unwrap();
        assert_eq!(journal.append_batch(Batch::new(0, 0)).await.unwrap(), 2);
    }

    #[tokio::test]
    async fn lower_term_is_ignored_so_the_journal_reopens() {
        let dir = TempDir::new().unwrap();
        let config = JournalConfig { directory: dir.path().to_path_buf(), ..Default::default() };
        let journal = Journal::new(config.clone()).unwrap();
        journal.set_term(2);
        journal.append_batch(Batch::new(0, 0)).await.unwrap();
        journal.set_term(1);
        journal.append_batch(Batch::new(0, 0)).await.unwrap();
        drop(journal);
        assert_eq!(Journal::new(config).unwrap().term(), 2);
    }

    #[tokio::test]
    async fn entries_kept_by_a_truncation_are_durable() {
        let dir = TempDir::new().unwrap();
        let journal = Journal::new(JournalConfig { directory: dir.path().to_path_buf(), ..Default::default() }).unwrap();
        for _ in 0..3 {
            let _ = journal.append(Batch::new(0, 0)).unwrap();
        }
        journal.truncate_after(2).unwrap();
        // No await so far, so the flusher has not run.
        assert_eq!(journal.commit_index(), 2);
        journal.barrier().await.unwrap();
    }

    #[tokio::test]
    async fn every_n_writes_never_acknowledges_n_unsynced_writes() {
        let dir = TempDir::new().unwrap();
        let sync_policy = SyncPolicy::EveryNWrites(3);
        let journal = Journal::new(JournalConfig { directory: dir.path().to_path_buf(), sync_policy, ..Default::default() }).unwrap();
        for _ in 0..20 {
            let index = journal.append_batch(Batch::new(0, 0)).await.unwrap();
            assert!(index - journal.commit_index() < 3);
        }
    }

    #[tokio::test]
    async fn a_late_fsync_cannot_touch_a_closed_journal() {
        let dir = TempDir::new().unwrap();
        let journal = Journal::new(JournalConfig { directory: dir.path().to_path_buf(), ..Default::default() }).unwrap();
        let _ = journal.append(Batch::new(0, 0)).unwrap();
        let shared = journal.shared.clone();
        let file = shared.inner.lock().segments[0].file.try_clone().unwrap();
        let epoch = shared.durable.borrow().epoch;
        let before = std::fs::read(dir.path().join("COMMITTED")).unwrap();
        drop(journal);
        assert!(shared.sync_file(&file, 1, epoch).is_err());
        assert_eq!(std::fs::read(dir.path().join("COMMITTED")).unwrap(), before);
    }

    #[tokio::test]
    async fn closing_unlocks_the_folder_although_a_copy_of_the_lock_is_open() {
        let dir = TempDir::new().unwrap();
        let config = JournalConfig { directory: dir.path().to_path_buf(), ..Default::default() };
        let journal = Journal::new(config.clone()).unwrap();
        let _copy = journal.lock.try_clone().unwrap();
        assert!(matches!(Journal::new(config.clone()), Err(JournalError::Locked(_))));
        drop(journal);
        Journal::new(config).unwrap();
    }

    #[tokio::test]
    async fn waiters_learn_that_their_entry_was_truncated() {
        let dir = TempDir::new().unwrap();
        let journal = Journal::new(JournalConfig { directory: dir.path().to_path_buf(), ..Default::default() }).unwrap();
        let lost = journal.append(Batch::new(0, 0)).unwrap();
        journal.truncate_after(0).unwrap();
        assert_eq!(journal.append_batch(Batch::new(0, 0)).await.unwrap(), lost.index);
        assert!(matches!(journal.wait_durable(lost).await, Err(JournalError::Truncated)));

        // Nor does a token fit a reopened journal.
        let old = journal.append(Batch::new(0, 0)).unwrap();
        drop(journal);
        let config = JournalConfig { directory: dir.path().to_path_buf(), ..Default::default() };
        let journal = Journal::new(config).unwrap();
        assert!(matches!(journal.wait_durable(old).await, Err(JournalError::Truncated)));
    }

    #[test]
    fn test_batch_encode_decode() {
        let mut batch = Batch::new(1, 5);
        batch.add_entry(BatchEntry::set(
            Bytes::from("test_key"),
            TroveValue::String(Bytes::from("test_value")),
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