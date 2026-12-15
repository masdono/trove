//! Makes the journal fail or wait on purpose. Only for tests, behind the feature `faults`.
//!
//! The journal reads the file `FAULTS` in its folder before every append, sync and creation of a
//! segment: `append=enospc|partial|hold`, `sync=eio|hold`, `create=enospc|hold`, one per line.
//! `@2` after it means only the second such operation since the file changed. Replace the file by
//! a rename. Every line that takes effect is added to `FAULTS.hit`; that means the operation was
//! reached, not that it has failed yet, so tests that need the failure wait for `has_failed()`.
//! A held operation goes on when its line is gone and fails when the line has become an error,
//! whatever the number after `@` says by then. While the file also has `sync=hold`, an append
//! error waits until a sync is held; the segment must have room for that append, because the
//! change to a new segment waits for the held sync.
//! `segment=4096` sets the segment size and is read only at open.

use parking_lot::Mutex;
use std::collections::HashMap;
use std::fs::File;
use std::io::{Error, ErrorKind, Read, Result, Write};
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

const ENOSPC: i32 = 28;
const EIO: i32 = 5;

pub(crate) struct Faults {
    dir: PathBuf,
    state: Mutex<State>,
}

#[derive(Default)]
struct State {
    file: FaultFile,
    /// Operations since the file changed
    seen: HashMap<&'static str, u32>,
    held_syncs: u32,
}

/// The inode and time tell a file apart from an earlier one with the same text.
#[derive(Default, PartialEq)]
struct FaultFile {
    id: Option<(u64, SystemTime)>,
    text: String,
}

impl FaultFile {
    fn read(dir: &Path) -> Self {
        let mut file = match File::open(dir.join("FAULTS")) {
            Ok(file) => file,
            Err(e) if e.kind() == ErrorKind::NotFound => return Self::default(),
            Err(e) => panic!("FAULTS: {e}"),
        };
        let metadata = file.metadata().expect("FAULTS");
        let mut text = String::new();
        file.read_to_string(&mut text).expect("FAULTS");
        Self { id: Some((metadata.ino(), metadata.modified().expect("FAULTS"))), text }
    }

    /// The whole line for an operation, the fault in it, and the number after `@`
    fn line(&self, op: &str) -> Option<(&str, &str, Option<u32>)> {
        let (line, fault) =
            self.text.lines().find_map(|l| Some((l, l.strip_prefix(op)?.strip_prefix('=')?)))?;
        Some(match fault.split_once('@') {
            Some((fault, n)) => (line, fault, Some(n.parse().expect("number after @ in FAULTS"))),
            None => (line, fault, None),
        })
    }
}

impl Faults {
    pub(crate) fn new(dir: &Path) -> Self {
        Self { dir: dir.to_path_buf(), state: Mutex::default() }
    }

    /// Call before the operation. Waits while it is held; an error is to be used as its result.
    pub(crate) fn before(&self, op: &'static str) -> Result<()> {
        let mut state = self.state.lock();
        self.refresh(&mut state);
        let seen = state.seen.entry(op).or_default();
        *seen += 1;
        let seen = *seen;
        if state.file.line(op).is_some_and(|(_, _, n)| n.is_some_and(|n| n != seen)) {
            return Ok(());
        }

        let mut held = false;
        let result = loop {
            let Some((line, fault, _)) = state.file.line(op) else { break Ok(()) };
            let line = line.to_string();
            let error = match (op, fault) {
                (_, "hold") => None,
                ("append" | "create", "enospc") => Some(Error::from_raw_os_error(ENOSPC)),
                ("append", "partial") => Some(ErrorKind::WriteZero.into()),
                ("sync", "eio") => Some(Error::from_raw_os_error(EIO)),
                _ => panic!("unknown line in FAULTS: {line}"),
            };
            if let Some(error) = error {
                let sync_held_later =
                    state.held_syncs == 0 && state.file.line("sync").is_some_and(|(_, fault, _)| fault == "hold");
                if op != "append" || !sync_held_later {
                    self.hit(&line);
                    break Err(error);
                }
            } else if !held {
                held = true;
                state.held_syncs += u32::from(op == "sync");
                self.hit(&line);
            }
            drop(state);
            std::thread::sleep(Duration::from_millis(3));
            state = self.state.lock();
            self.refresh(&mut state);
        };
        if held && op == "sync" {
            state.held_syncs -= 1;
        }
        result
    }

    fn refresh(&self, state: &mut State) {
        let file = FaultFile::read(&self.dir);
        if file != state.file {
            state.file = file;
            state.seen.clear();
        }
    }

    fn hit(&self, line: &str) {
        let mut file = File::options().create(true).append(true).open(self.dir.join("FAULTS.hit")).expect("FAULTS.hit");
        file.write_all(format!("{line}\n").as_bytes()).expect("FAULTS.hit");
    }
}

pub(crate) fn segment_size(dir: &Path) -> Option<usize> {
    let file = FaultFile::read(dir);
    let (_, size, _) = file.line("segment")?;
    Some(size.parse().expect("segment size in FAULTS"))
}

/// `append=partial`: half of the record is to be written before the append fails.
pub(crate) fn is_partial(error: &Error) -> bool {
    error.kind() == ErrorKind::WriteZero
}
