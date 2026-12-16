//! One test per storage defect found in the first review.
use bytes::Bytes;
use trove_storage::eviction::{EvictionConfig, EvictionPolicy};
use trove_storage::journal::{Batch, BatchEntry, Journal, JournalConfig, SyncPolicy};
use trove_storage::expiry::current_time_ms;
use trove_storage::keyspace::Keyspace;
use trove_storage::value::ValueType;
use trove_storage::value::TroveValue;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;
use tempfile::TempDir;

fn config(dir: &Path, segment_size: usize) -> JournalConfig {
    JournalConfig { directory: dir.to_path_buf(), segment_size, ..Default::default() }
}

fn string(s: &str) -> TroveValue {
    TroveValue::String(Bytes::copy_from_slice(s.as_bytes()))
}

fn set(key: &str, value: &str) -> Batch {
    let mut batch = Batch::new(0, 0);
    batch.add_entry(BatchEntry::set(Bytes::copy_from_slice(key.as_bytes()), string(value), None, 1));
    batch
}

fn open_keyspace(dir: &Path) -> Keyspace {
    let journal = Arc::new(Journal::new(config(dir, 1 << 20)).unwrap());
    Keyspace::new(Default::default(), journal).unwrap()
}

#[tokio::test]
async fn append_after_read_does_not_overwrite() {
    let dir = TempDir::new().unwrap();
    let journal = Journal::new(config(dir.path(), 1 << 20)).unwrap();
    for i in 1..=3 {
        journal.append_batch(set(&format!("k{i}"), "v")).await.unwrap();
    }
    journal.read_batch(1).unwrap().unwrap();
    journal.append_batch(set("k4", "v")).await.unwrap();
    let keys: Vec<_> = journal.read_batches(1, 4).unwrap().into_iter().map(|b| b.entries[0].key.clone()).collect();
    assert_eq!(keys, ["k1", "k2", "k3", "k4"]);
}

#[tokio::test]
async fn truncated_entries_stay_gone_after_reopen() {
    let dir = TempDir::new().unwrap();
    {
        let journal = Journal::new(config(dir.path(), 150)).unwrap();
        for i in 1..=6 {
            journal.append_batch(set(&format!("k{i}"), "v")).await.unwrap();
        }
        assert!(journal.stats().segment_count > 2);
        journal.truncate_after(2).unwrap();
        journal.append_batch(set("new3", "v")).await.unwrap();
    }
    let journal = Journal::new(config(dir.path(), 150)).unwrap();
    assert_eq!(journal.index(), 3);
    let keys: Vec<_> = journal.read_batches(1, 99).unwrap().into_iter().map(|b| b.entries[0].key.clone()).collect();
    assert_eq!(keys, ["k1", "k2", "new3"]);
}

#[tokio::test]
async fn concurrent_appends_get_unique_indexes() {
    let dir = TempDir::new().unwrap();
    let journal = Arc::new(Journal::new(config(dir.path(), 1 << 20)).unwrap());
    let tasks: Vec<_> = (0..20)
        .map(|i| {
            let journal = journal.clone();
            tokio::spawn(async move { journal.append_batch(set(&format!("k{i}"), "v")).await.unwrap() })
        })
        .collect();
    for task in tasks {
        task.await.unwrap();
    }
    let indexes: Vec<_> = journal.read_batches(1, 99).unwrap().iter().map(|b| b.index).collect();
    assert_eq!(indexes, (1..=20).collect::<Vec<_>>());
}

#[tokio::test]
async fn torn_tail_is_dropped_and_appends_continue() {
    let dir = TempDir::new().unwrap();
    {
        let journal = Journal::new(config(dir.path(), 1 << 20)).unwrap();
        journal.append_batch(set("a", "1")).await.unwrap();
        journal.append_batch(set("b", "2")).await.unwrap();
    }
    let path = dir.path().join("segment-00000001.log");
    let data = std::fs::read(&path).unwrap();
    // A third write that the crash cut short: it was never confirmed.
    std::fs::write(&path, [&data[..], &data[..data.len() / 2 - 5]].concat()).unwrap();

    let journal = Journal::new(config(dir.path(), 1 << 20)).unwrap();
    assert_eq!(journal.index(), 2);
    journal.append_batch(set("c", "3")).await.unwrap();
    let keys: Vec<_> = journal.read_batches(1, 99).unwrap().into_iter().map(|b| b.entries[0].key.clone()).collect();
    assert_eq!(keys, ["a", "b", "c"]);
}

#[tokio::test]
async fn confirmed_entries_missing_from_the_tail_refuse_to_open() {
    let dir = TempDir::new().unwrap();
    {
        let journal = Journal::new(config(dir.path(), 1 << 20)).unwrap();
        for key in ["a", "b", "c"] {
            journal.append_batch(set(key, "1")).await.unwrap();
        }
    }
    let path = dir.path().join("segment-00000001.log");
    let clean = std::fs::read(&path).unwrap();
    let third = clean.len() / 3;
    let mut zeroed = clean.clone();
    zeroed[third..].fill(0);
    for damaged in [&clean[..clean.len() - 5], &clean[..third], &zeroed[..], &[]] {
        std::fs::write(&path, damaged).unwrap();
        assert!(Journal::new(config(dir.path(), 1 << 20)).is_err());
        assert_eq!(std::fs::read(&path).unwrap(), damaged, "the evidence is left alone");
    }
    std::fs::write(&path, &clean).unwrap();
    assert_eq!(Journal::new(config(dir.path(), 1 << 20)).unwrap().index(), 3);
}

#[tokio::test]
async fn unreadable_commit_marker_works_again_after_one_start() {
    let dir = TempDir::new().unwrap();
    std::fs::write(dir.path().join("COMMITTED"), [7; 20]).unwrap();
    {
        let journal = Journal::new(config(dir.path(), 1 << 20)).unwrap();
        journal.append_batch(set("a", "1")).await.unwrap();
    }
    std::fs::write(dir.path().join("segment-00000001.log"), []).unwrap();
    assert!(Journal::new(config(dir.path(), 1 << 20)).is_err());
}

#[tokio::test]
async fn damage_inside_history_refuses_to_open() {
    let dir = TempDir::new().unwrap();
    {
        let journal = Journal::new(config(dir.path(), 1 << 20)).unwrap();
        journal.append_batch(set("a", "1")).await.unwrap();
        journal.append_batch(set("b", "2")).await.unwrap();
    }
    let path = dir.path().join("segment-00000001.log");
    let clean = std::fs::read(&path).unwrap();
    // A payload byte, and the payload length (bytes 36..40) of the first and of the last record:
    // a too large length would otherwise look like a torn write.
    let last = clean.len() / 2;
    for (offset, byte) in [(60, clean[60] ^ 0xff), (36, 0x7f), (last + 36, 0x7f)] {
        let mut data = clean.clone();
        data[offset] = byte;
        std::fs::write(&path, &data).unwrap();
        assert!(Journal::new(config(dir.path(), 1 << 20)).is_err(), "offset {offset}");
        assert_eq!(std::fs::read(&path).unwrap(), data, "damaged file must be left alone");
    }
}

#[tokio::test]
async fn keyspace_recovers_from_journal() {
    let dir = TempDir::new().unwrap();
    {
        let keyspace = open_keyspace(dir.path());
        keyspace.execute_batch(set("keep", "1")).await.unwrap();
        keyspace.execute_batch(set("gone", "1")).await.unwrap();
        let mut other_db = set("keep", "db3");
        other_db.entries[0].db = 3;
        keyspace.execute_batch(other_db).await.unwrap();
        let mut delete = Batch::new(0, 0);
        delete.add_entry(BatchEntry::delete(Bytes::from("gone"), 2));
        keyspace.execute_batch(delete).await.unwrap();
    }
    let keyspace = open_keyspace(dir.path());
    assert_eq!(keyspace.default_database().get(b"keep", current_time_ms()).expect("recovered").value.to_string(), "1");
    assert_eq!(keyspace.database(3).unwrap().get(b"keep", current_time_ms()).expect("recovered").value.to_string(), "db3");
    assert!(keyspace.default_database().get(b"gone", current_time_ms()).is_none());
}

#[test]
fn strings_survive_encoding_byte_for_byte() {
    for s in ["007", "1.0", "nan", "inf", "+5", "-0", "1e3", " 1", "", "9223372036854775808"] {
        assert_eq!(TroveValue::decode(string(s).encode().unwrap()).unwrap(), string(s), "{s:?}");
    }
    assert_eq!(TroveValue::decode(TroveValue::Integer(42).encode().unwrap()).unwrap(), TroveValue::Integer(42));
}

#[test]
fn unknown_value_type_is_an_error() {
    assert!(TroveValue::decode(Bytes::from_static(&[99, 0, 0, 0, 0])).is_err());
}

#[tokio::test]
async fn expired_keys_are_invisible() {
    let dir = TempDir::new().unwrap();
    let keyspace = open_keyspace(dir.path());
    let db = keyspace.default_database();
    let mut batch = Batch::new(0, 0);
    batch.add_entry(BatchEntry::set(Bytes::from("k"), string("v"), Some(1), 1));
    keyspace.execute_batch(batch).await.unwrap();
    assert!(db.get(b"k", current_time_ms()).is_none());
    assert!(!db.exists(b"k", current_time_ms()));
    assert!(db.random_key(current_time_ms()).is_none());
    assert!(db.scan(0, None, 10, |entry| !entry.is_expired(current_time_ms())).1.is_empty());
    keyspace.execute_batch(set("k", "new")).await.unwrap();
    assert_eq!(db.get(b"k", current_time_ms()).unwrap().value, string("new"));
}

#[tokio::test]
async fn sweep_deletes_only_expired_keys_and_survives_restart() {
    let dir = TempDir::new().unwrap();
    {
        let keyspace = open_keyspace(dir.path());
        let mut batch = set("live", "1");
        batch.add_entry(BatchEntry::set(Bytes::from("dead"), string("1"), Some(1), 1).in_db(2));
        keyspace.execute_batch(batch).await.unwrap();
        assert_eq!(keyspace.total_keys(), 2);
        assert_eq!(keyspace.sweep_expired(10, current_time_ms()).unwrap(), (1, false));
        assert_eq!(keyspace.total_keys(), 1);
    }
    let keyspace = open_keyspace(dir.path());
    assert_eq!(keyspace.total_keys(), 1);
}

#[tokio::test]
async fn eviction_follows_the_policy_and_is_journaled() {
    for (policy, victim) in [
        (EvictionPolicy::AllKeysLRU, "b"),
        (EvictionPolicy::AllKeysLFU, "b"),
        (EvictionPolicy::VolatileTTL, "c"),
    ] {
        let dir = TempDir::new().unwrap();
        {
            let keyspace = open_keyspace(dir.path());
            for (key, expiry) in [("b", None), ("a", Some(u64::MAX - 1)), ("c", Some(u64::MAX / 2))] {
                let mut batch = Batch::new(0, 0);
                batch.add_entry(BatchEntry::set(Bytes::from(key), string("v"), expiry, 1));
                keyspace.execute_batch(batch).await.unwrap();
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
            keyspace.default_database().get(b"a", current_time_ms());
            keyspace.default_database().get(b"c", current_time_ms());
            let full = EvictionConfig { policy, maxmemory: keyspace.total_memory(), ..Default::default() };
            assert!(keyspace.make_room(&full, 1).unwrap());
            assert_eq!(keyspace.total_keys(), 2, "{policy:?}");
            let impossible = EvictionConfig { policy, maxmemory: 1000, ..Default::default() };
            assert!(!keyspace.make_room(&impossible, 1001).unwrap());
            assert_eq!(keyspace.total_keys(), 2, "nothing is evicted for a request that cannot fit");
            let blocked = EvictionConfig { policy: EvictionPolicy::NoEviction, maxmemory: 1, ..Default::default() };
            assert!(!keyspace.make_room(&blocked, 1).unwrap());
        }
        let db = open_keyspace(dir.path()).default_database();
        assert!(!db.exists(victim.as_bytes(), current_time_ms()), "{policy:?}");
        assert_eq!(db.len(), 2);
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn readers_never_see_half_a_batch() {
    let dir = TempDir::new().unwrap();
    let journal = JournalConfig { sync_policy: SyncPolicy::Never, ..config(dir.path(), 1 << 26) };
    let keyspace = Arc::new(Keyspace::new(Default::default(), Arc::new(Journal::new(journal).unwrap())).unwrap());
    let writer = keyspace.clone();
    let writes = tokio::task::spawn_blocking(move || {
        for i in 0..3000 {
            let mut batch = Batch::new(0, 0);
            if i % 2 == 0 {
                batch.add_entry(BatchEntry::set(Bytes::from("a"), string("v"), None, 1));
                batch.add_entry(BatchEntry::set(Bytes::from("b"), string("v"), None, 1));
            } else {
                batch.add_entry(BatchEntry::delete(Bytes::from("a"), 1));
                batch.add_entry(BatchEntry::delete(Bytes::from("b"), 1));
            }
            let _ = writer.commit(batch).unwrap();
        }
    });
    let db = keyspace.default_database();
    while !writes.is_finished() {
        assert_ne!(db.iter(current_time_ms()).count(), 1);
    }
    writes.await.unwrap();
}

#[tokio::test]
async fn zero_deadline_stays_expired_after_restart() {
    let dir = TempDir::new().unwrap();
    {
        let mut batch = Batch::new(0, 0);
        batch.add_entry(BatchEntry::set(Bytes::from("k"), string("v"), Some(0), 1));
        open_keyspace(dir.path()).execute_batch(batch).await.unwrap();
    }
    assert!(open_keyspace(dir.path()).default_database().get(b"k", current_time_ms()).is_none());
}

#[tokio::test]
async fn volatile_random_reaches_every_key_with_the_same_deadline() {
    let dir = TempDir::new().unwrap();
    let keyspace = open_keyspace(dir.path());
    let mut batch = Batch::new(0, 0);
    for i in 0..100 {
        batch.add_entry(BatchEntry::set(Bytes::from(format!("{i:03}")), string("v"), Some(u64::MAX), 1));
    }
    keyspace.execute_batch(batch).await.unwrap();
    let half = EvictionConfig {
        policy: EvictionPolicy::VolatileRandom,
        maxmemory: keyspace.total_memory() / 2,
        ..Default::default()
    };
    assert!(keyspace.make_room(&half, 0).unwrap());
    let survivors = (0..50).filter(|i| keyspace.default_database().exists(format!("{i:03}").as_bytes(), current_time_ms())).count();
    assert!((5..45).contains(&survivors), "evicted by position, not at random: {survivors}");
}

#[tokio::test]
async fn second_writer_is_refused() {
    let dir = TempDir::new().unwrap();
    let _first = Journal::new(config(dir.path(), 1 << 20)).unwrap();
    assert!(Journal::new(config(dir.path(), 1 << 20)).is_err());
}

fn set_with_expiry(key: &str, deadline: u64, db: u8) -> BatchEntry {
    BatchEntry::set(Bytes::copy_from_slice(key.as_bytes()), string("v"), Some(deadline), 1).in_db(db)
}

#[tokio::test]
async fn sweep_keeps_a_key_at_its_deadline() {
    let dir = TempDir::new().unwrap();
    let keyspace = open_keyspace(dir.path());
    let mut batch = Batch::new(0, 0);
    batch.add_entry(set_with_expiry("k", 1000, 0));
    keyspace.execute_batch(batch).await.unwrap();
    assert_eq!(keyspace.sweep_expired(10, 1000).unwrap(), (0, false));
    assert!(keyspace.default_database().exists(b"k", 1000));
    assert_eq!(keyspace.sweep_expired(10, 1001).unwrap(), (1, false));
    assert_eq!(keyspace.total_keys(), 0);
}

#[tokio::test]
async fn scan_with_type_still_advances() {
    let dir = TempDir::new().unwrap();
    let keyspace = open_keyspace(dir.path());
    let mut batch = Batch::new(0, 0);
    for i in 0..25 {
        batch.add_entry(BatchEntry::set(Bytes::from(format!("k{i}")), string("v"), None, 1));
    }
    keyspace.execute_batch(batch).await.unwrap();
    let db = keyspace.default_database();
    let (mut cursor, mut rounds) = (0, 0);
    loop {
        let (next, keys) = db.scan(cursor, Some(b"*"), 10, |entry| entry.value.value_type() == ValueType::List);
        assert!(keys.is_empty());
        assert!(rounds > 0 || next != 0, "first round must not end the scan");
        cursor = next;
        rounds += 1;
        assert!(rounds < 10, "cursor does not advance");
        if cursor == 0 {
            break;
        }
    }
    assert_eq!(db.scan(0, Some(b"*"), 100, |entry| entry.value.value_type() == ValueType::String).1.len(), 25);
}

#[tokio::test]
async fn memory_is_the_same_after_reopen() {
    for text in ["7", "007", "+5", "-0"] {
        let dir = TempDir::new().unwrap();
        let value = TroveValue::text(Bytes::from(text));
        let (memory, integer) = {
            let keyspace = open_keyspace(dir.path());
            let mut batch = Batch::new(0, 0);
            batch.add_entry(BatchEntry::set(Bytes::from("k"), value.clone(), None, 1));
            keyspace.execute_batch(batch).await.unwrap();
            (keyspace.total_memory(), matches!(value, TroveValue::Integer(_)))
        };
        let keyspace = open_keyspace(dir.path());
        let after = keyspace.default_database().get(b"k", 0).unwrap().value;
        assert_eq!(matches!(after, TroveValue::Integer(_)), integer, "{text}");
        assert_eq!(keyspace.total_memory(), memory, "{text}");
    }
}

#[tokio::test]
async fn sweep_reports_the_limit_per_database() {
    let dir = TempDir::new().unwrap();
    let keyspace = open_keyspace(dir.path());
    let mut batch = Batch::new(0, 0);
    for (key, db) in [("a", 0), ("b", 0), ("c", 1), ("d", 1)] {
        batch.add_entry(set_with_expiry(key, 1, db));
    }
    keyspace.execute_batch(batch).await.unwrap();
    assert_eq!(keyspace.sweep_expired(3, 1000).unwrap(), (4, false));

    let mut batch = Batch::new(0, 0);
    for key in ["a", "b", "c"] {
        batch.add_entry(set_with_expiry(key, 1, 0));
    }
    keyspace.execute_batch(batch).await.unwrap();
    assert_eq!(keyspace.sweep_expired(3, 1000).unwrap(), (3, true));
}
