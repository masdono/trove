//! What the journal does when the disk fails. The feature `faults` causes the errors.
#![cfg(feature = "faults")]

use bytes::Bytes;
use std::future::Future;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;
use trove_storage::journal::{Batch, BatchEntry, Journal, JournalConfig, JournalError};
use trove_storage::keyspace::Keyspace;
use trove_storage::value::TroveValue;

fn config(dir: &Path, segment_size: usize) -> JournalConfig {
    JournalConfig { directory: dir.to_path_buf(), segment_size, ..Default::default() }
}

fn open(dir: &Path, segment_size: usize) -> Journal {
    Journal::new(config(dir, segment_size)).unwrap()
}

fn open_keyspace(dir: &Path, segment_size: usize) -> Keyspace {
    Keyspace::new(Default::default(), Arc::new(open(dir, segment_size))).unwrap()
}

fn mset(pairs: &[(&str, &str)]) -> Batch {
    let mut batch = Batch::new(0, 0);
    for (key, value) in pairs {
        let value = TroveValue::String(Bytes::copy_from_slice(value.as_bytes()));
        batch.add_entry(BatchEntry::set(Bytes::copy_from_slice(key.as_bytes()), value, None, 1));
    }
    batch
}

fn set(key: &str, value: &str) -> Batch {
    mset(&[(key, value)])
}

fn value_after_reopen(dir: &Path, segment_size: usize, key: &str) -> Option<Bytes> {
    let entry = open_keyspace(dir, segment_size).default_database().get(key.as_bytes(), 0)?;
    Some(Bytes::from(entry.value.to_string()))
}

fn fault(dir: &Path, lines: &str) {
    std::fs::write(dir.join("FAULTS.new"), lines).unwrap();
    std::fs::rename(dir.join("FAULTS.new"), dir.join("FAULTS")).unwrap();
}

fn hits(dir: &Path) -> String {
    std::fs::read_to_string(dir.join("FAULTS.hit")).unwrap_or_default()
}

/// Ends every fault when a test is over, also a failed one: a held operation would block the
/// journal's drop. Declare it after the journal, so that it is dropped first.
struct Release<'a>(&'a Path);

impl Drop for Release<'_> {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(self.0.join("FAULTS"));
    }
}

async fn soon<T>(future: impl Future<Output = T>) -> T {
    tokio::time::timeout(Duration::from_secs(10), future).await.expect("took more than 10 s")
}

async fn wait_for_hit(dir: &Path, line: &str) {
    soon(async {
        while !hits(dir).lines().any(|l| l == line) {
            tokio::time::sleep(Duration::from_millis(2)).await;
        }
    })
    .await
}

async fn assert_final(line: &str, segment_size: usize) {
    let dir = tempfile::tempdir().unwrap();
    let journal = open(dir.path(), segment_size);
    soon(journal.append_batch(set("a", "1"))).await.unwrap();
    assert!(!journal.has_failed(), "{line}");
    fault(dir.path(), line);
    assert!(soon(journal.append_batch(set("b", &"x".repeat(300)))).await.is_err(), "{line}");
    fault(dir.path(), "");
    assert_eq!(hits(dir.path()), format!("{line}\n"));
    assert!(journal.has_failed(), "{line}");
    assert!(matches!(journal.append(set("c", "3")), Err(JournalError::Failed)), "{line}");
    drop(journal);
    assert_eq!(value_after_reopen(dir.path(), segment_size, "a"), Some(Bytes::from("1")), "{line}");
    assert_eq!(value_after_reopen(dir.path(), segment_size, "c"), None, "{line}");
    let archives = std::fs::read_dir(dir.path()).unwrap().filter(|e| {
        e.as_ref().unwrap().file_name().to_string_lossy().contains("torn-")
    });
    assert_eq!(archives.count(), usize::from(line == "append=partial"), "{line}: unfinished entries left behind");
}

#[tokio::test]
async fn every_failure_is_final() {
    for line in ["append=enospc", "append=partial", "sync=eio", "create=enospc"] {
        // sync=eio must hit the flusher, after the append
        assert_final(line, if line == "create=enospc" { 200 } else { 1 << 20 }).await;
    }
}

#[tokio::test]
async fn a_failed_sync_at_rotation_is_final() {
    assert_final("sync=eio", 200).await;

    // It is the append itself that fails, before it starts a new segment or writes anything.
    let dir = tempfile::tempdir().unwrap();
    let journal = open(dir.path(), 200);
    soon(journal.append_batch(set("a", "1"))).await.unwrap();
    fault(dir.path(), "sync=eio");
    assert!(matches!(journal.append(set("b", &"x".repeat(300))), Err(JournalError::Io(_))));
    assert_eq!((journal.position().index, journal.stats().segment_count), (1, 1));
    // A failed journal refuses at once and does not get as far as the next fault.
    fault(dir.path(), "append=enospc");
    assert!(matches!(journal.append(set("c", "3")), Err(JournalError::Failed)));
    assert_eq!(hits(dir.path()), "sync=eio\n");
}

#[tokio::test]
async fn an_unknown_database_is_not_final() {
    let dir = tempfile::tempdir().unwrap();
    let keyspace = open_keyspace(dir.path(), 1 << 20);
    let mut batch = set("a", "1");
    batch.entries[0].db = 99;
    assert!(matches!(keyspace.commit(batch), Err(JournalError::InvalidDatabase(99))));
    assert!(!keyspace.journal().has_failed());
    soon(keyspace.execute_batch(set("a", "2"))).await.unwrap();
    drop(keyspace);
    assert_eq!(value_after_reopen(dir.path(), 1 << 20, "a"), Some(Bytes::from("2")));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_position_synced_before_the_failure_still_counts() {
    let dir = tempfile::tempdir().unwrap();
    let journal = open(dir.path(), 1 << 20);
    let _release = Release(dir.path());
    soon(journal.append_batch(set("a", "1"))).await.unwrap();
    let synced = journal.position();
    assert_eq!(synced.index, 1);

    fault(dir.path(), "sync=hold");
    let waiting = journal.append(set("b", "2")).unwrap();
    assert_eq!(journal.position(), waiting);
    wait_for_hit(dir.path(), "sync=hold").await;
    assert!(!journal.is_lost(waiting), "its sync may still succeed");
    assert!(tokio::time::timeout(Duration::from_millis(50), journal.wait_durable(waiting)).await.is_err());

    fault(dir.path(), "sync=eio");
    assert!(matches!(soon(journal.wait_durable(waiting)).await, Err(JournalError::Failed)));
    assert!(journal.has_failed() && journal.is_lost(waiting));
    assert!(!journal.is_lost(synced));
    soon(journal.wait_durable(synced)).await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_held_sync_goes_on_when_its_line_is_gone() {
    let dir = tempfile::tempdir().unwrap();
    let journal = open(dir.path(), 1 << 20);
    let _release = Release(dir.path());
    fault(dir.path(), "sync=hold");
    let waiting = journal.append(set("a", "1")).unwrap();
    wait_for_hit(dir.path(), "sync=hold").await;
    fault(dir.path(), "");
    soon(journal.wait_durable(waiting)).await.unwrap();
    assert!(!journal.has_failed());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_second_append_fails_while_the_sync_of_the_first_is_held() {
    let dir = tempfile::tempdir().unwrap();
    let journal = Arc::new(open(dir.path(), 1 << 20));
    let _release = Release(dir.path());
    fault(dir.path(), "append=enospc@2\nsync=hold");
    // An append blocks its thread until the sync is held, so it gets one that can be given up on.
    let writer = journal.clone();
    let appends = tokio::task::spawn_blocking(move || (writer.append(set("a", "1")), writer.append(set("b", "2"))));
    let (first, second) = soon(appends).await.unwrap();
    let first = first.unwrap();
    assert!(matches!(second, Err(JournalError::Io(_))));
    assert_eq!(hits(dir.path()), "sync=hold\nappend=enospc@2\n");
    assert!(journal.is_lost(first));
    assert!(matches!(soon(journal.wait_durable(first)).await, Err(JournalError::Failed)));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_half_written_mset_disappears() {
    let dir = tempfile::tempdir().unwrap();
    let segment = |dir: &Path| dir.join("segment-00000001.log");
    let journal = open(dir.path(), 1 << 20);
    let _release = Release(dir.path());
    soon(journal.append_batch(set("a", "1"))).await.unwrap();
    let confirmed = std::fs::read(segment(dir.path())).unwrap().len();
    let committed = std::fs::read(dir.path().join("COMMITTED")).unwrap();

    fault(dir.path(), "sync=hold");
    let _ = journal.append(mset(&[("x", "1"), ("y", "2"), ("z", "3")])).unwrap();
    wait_for_hit(dir.path(), "sync=hold").await;
    let data = std::fs::read(segment(dir.path())).unwrap();
    assert_eq!(std::fs::read(dir.path().join("COMMITTED")).unwrap(), committed);

    for len in confirmed..=data.len() {
        let copy = tempfile::tempdir().unwrap();
        std::fs::write(segment(copy.path()), &data[..len]).unwrap();
        std::fs::write(copy.path().join("COMMITTED"), &committed).unwrap();
        let keyspace = open_keyspace(copy.path(), 1 << 20);
        let db = keyspace.default_database();
        assert_eq!(db.get(b"a", 0).expect("confirmed").value.to_string(), "1", "cut at {len}");
        // Uncut, the same record does bring its three keys.
        assert_eq!(db.len(), if len == data.len() { 4 } else { 1 }, "cut at {len}");
    }
}

#[tokio::test]
async fn new_folders_are_0700_and_files_0600() {
    let dir = tempfile::tempdir().unwrap();
    let mode = |path: &Path| std::fs::metadata(path).unwrap().permissions().mode() & 0o777;
    let (parent, folder) = (dir.path().join("new"), dir.path().join("new/journal"));
    let journal = open(&folder, 200);
    for key in ["a", "b", "c"] {
        soon(journal.append_batch(set(key, &"x".repeat(100)))).await.unwrap();
    }
    assert!(journal.stats().segment_count > 1);
    fault(&folder, "append=partial");
    assert!(journal.append(set("d", "1")).is_err());
    drop(journal);
    for name in ["FAULTS", "FAULTS.hit"] {
        std::fs::remove_file(folder.join(name)).unwrap();
    }
    drop(open(&folder, 200)); // archives the unfinished entry

    assert_eq!((mode(&parent), mode(&folder)), (0o700, 0o700));
    let mut names = Vec::new();
    for entry in std::fs::read_dir(&folder).unwrap() {
        let path = entry.unwrap().path();
        assert_eq!(mode(&path), 0o600, "{}", path.display());
        names.push(path.file_name().unwrap().to_string_lossy().into_owned());
    }
    for part in ["LOCK", "COMMITTED", ".log", "torn-"] {
        assert!(names.iter().any(|n| n.contains(part)), "no {part} in {names:?}");
    }
}

#[tokio::test]
async fn a_folder_that_cannot_be_synced_is_named() {
    let dir = tempfile::tempdir().unwrap();
    let parent = dir.path().canonicalize().unwrap().join("unreadable");
    std::fs::create_dir_all(parent.join("journal")).unwrap();
    std::fs::set_permissions(&parent, PermissionsExt::from_mode(0o300)).unwrap();
    if std::fs::File::open(&parent).is_ok() {
        eprintln!("skipped: root may read every folder");
        return;
    }
    let result = Journal::new(config(&parent.join("journal"), 1 << 20));
    std::fs::set_permissions(&parent, PermissionsExt::from_mode(0o700)).unwrap();
    let error = result.err().expect("must not open").to_string();
    assert!(error.contains(&format!("{}:", parent.display())), "{error}");
}

#[tokio::test]
async fn the_segment_size_is_read_at_open() {
    let dir = tempfile::tempdir().unwrap();
    fault(dir.path(), "segment=200");
    let journal = open(dir.path(), 1 << 20);
    for key in ["a", "b"] {
        soon(journal.append_batch(set(key, &"x".repeat(100)))).await.unwrap();
    }
    assert_eq!(journal.stats().segment_count, 2);
}

#[tokio::test]
async fn a_committed_file_that_cannot_be_written_refuses_the_start() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("COMMITTED");
    std::fs::write(&path, b"").unwrap();
    std::fs::set_permissions(&path, PermissionsExt::from_mode(0o400)).unwrap();
    if std::fs::OpenOptions::new().write(true).open(&path).is_ok() {
        eprintln!("skipped: root may write every file");
        return;
    }
    // A failed write in operation is only a warning, but it cannot be caused cheaply: the file
    // stays open once the journal runs, and /dev/full as COMMITTED would make the read at start never end.
    let result = Journal::new(config(dir.path(), 1 << 20));
    assert!(result.is_err(), "must not open");
}
