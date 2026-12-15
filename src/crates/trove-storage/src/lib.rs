//! Trove storage engine with append-only journal and ordered mutation executor

#[cfg(feature = "faults")]
mod faults;
pub mod journal;
pub mod keyspace;
pub mod expiry;
pub mod eviction;
pub mod snapshot;
pub mod value;
pub mod transactions;

pub use journal::{Journal, JournalConfig, Batch, BatchEntry};
pub use keyspace::{Keyspace, KeyspaceConfig, KeyEntry, DbIndex};
pub use expiry::Deadline;
pub use eviction::{EvictionConfig, EvictionPolicy};
pub use snapshot::{SnapshotManager, SnapshotConfig, SnapshotManifest};
pub use value::{TroveValue, ValueType, Encoding};
