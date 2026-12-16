//! Runs commands, one at a time, and says what their replies have to wait for

use bytes::Bytes;
use parking_lot::{Mutex, MutexGuard};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Instant;
use trove_protocol::{Reply, RespVersion};
use trove_storage::journal::{Appended, Batch, Journal};
use trove_storage::Keyspace;

use crate::commands::{self, Ctx, Found};
use crate::metadata::Command;
use crate::session::Session;

/// Expired keys removed per database in one call of `Engine::sweep`
const SWEEP_LIMIT: usize = 1000;

pub struct EngineConfig {
    /// Without it no password is needed
    pub password_sha256: Option<[u8; 32]>,
    /// 0: no limit
    pub max_memory: usize,
    pub max_clients: usize,
    pub port: u16,
    /// 512 MiB; only tests lower it
    pub max_value: usize,
}

/// Milliseconds since 1970
pub type Clock = Arc<dyn Fn() -> u64 + Send + Sync>;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum After {
    Continue,
    /// Send the replies, then close
    Close,
    /// Close at once, replies not yet sent are lost
    Drop,
    /// Stop the server
    Shutdown,
}

#[derive(Debug)]
pub struct Outcome {
    pub reply: Option<Reply>,
    /// To encode the reply in
    pub version: RespVersion,
    /// The reply may be sent only once this entry is synced
    pub wait: Option<Appended>,
    pub after: After,
}

/// Counters for INFO
pub struct Stats {
    started: Instant,
    pub connected_clients: AtomicU64,
    pub connections: AtomicU64,
    pub rejected_connections: AtomicU64,
    pub commands: AtomicU64,
    pub expired_keys: AtomicU64,
    pub keyspace_hits: AtomicU64,
    pub keyspace_misses: AtomicU64,
}

impl Stats {
    pub fn uptime_seconds(&self) -> u64 {
        self.started.elapsed().as_secs()
    }
}

pub struct Engine {
    pub(crate) keyspace: Keyspace,
    pub(crate) config: EngineConfig,
    /// 40 hex digits, new at every start
    pub(crate) run_id: String,
    clock: Clock,
    stats: Arc<Stats>,
    /// Held while a command runs
    lock: Mutex<()>,
    stopped: AtomicBool,
}

impl Engine {
    pub fn new(keyspace: Keyspace, config: EngineConfig, clock: Clock) -> Self {
        let stats = Stats {
            started: Instant::now(),
            connected_clients: AtomicU64::new(0),
            connections: AtomicU64::new(0),
            rejected_connections: AtomicU64::new(0),
            commands: AtomicU64::new(0),
            expired_keys: AtomicU64::new(0),
            keyspace_hits: AtomicU64::new(0),
            keyspace_misses: AtomicU64::new(0),
        };
        Self {
            keyspace,
            config,
            run_id: rand::random::<[u8; 20]>().iter().map(|byte| format!("{byte:02x}")).collect(),
            clock,
            stats: Arc::new(stats),
            lock: Mutex::new(()),
            stopped: AtomicBool::new(false),
        }
    }

    /// State for a new connection, logged in if there is no password
    pub fn connect(&self) -> Session {
        let id = self.stats.connections.fetch_add(1, Ordering::Relaxed) + 1;
        Session::new(id, self.config.password_sha256.is_none(), self.stats.clone())
    }

    /// Run one request; `args` starts with the command name. `pending` is the highest position that
    /// replies of this connection not yet sent wait for: if it is lost, nothing runs.
    pub fn execute(&self, session: &mut Session, args: &[Bytes], pending: Option<Appended>) -> Outcome {
        self.turn().execute(session, args, pending)
    }

    /// Keeps all others out until it is dropped. Until then the same thread must not call
    /// `execute`, `turn` or `sweep`, which would wait for it forever; `stop` is allowed.
    pub fn turn(&self) -> Turn<'_> {
        Turn { engine: self, lock: self.lock.lock() }
    }

    fn execute_found(
        &self,
        _lock: &mut MutexGuard<'_, ()>,
        session: &mut Session,
        args: &[Bytes],
        pending: Option<Appended>,
        find: fn(&[Bytes]) -> Result<Found, Reply>,
    ) -> Outcome {
        // Read once: a later failure is found by the wait for the journal.
        let failed = self.journal().has_failed();
        let silent = |session: &Session, after| Outcome { reply: None, version: session.version, wait: None, after };
        if pending.is_some_and(|entry| self.journal().is_lost(entry)) {
            return silent(session, After::Drop);
        }
        if self.stopped.load(Ordering::SeqCst) {
            return silent(session, After::Close);
        }
        // A web page that talks to this port; nothing after its first line may be run.
        if commands::is(&args[0], "post") || commands::is(&args[0], "host:") {
            return silent(session, After::Drop);
        }

        let mut ctx = Ctx { now: (self.clock)(), session, changes: Vec::new(), after: After::Continue, engine: self, journal_failed: failed };
        let result = find(args).and_then(|found| {
            self.check(found.command, ctx.session, failed)?;
            let result = (found.handler)(&mut ctx, args);
            self.stats.commands.fetch_add(1, Ordering::Relaxed);
            result
        });
        let Ctx { session, changes, after, .. } = ctx;

        let mut appended = None;
        let reply = match result {
            Ok(reply) if changes.is_empty() => reply,
            Ok(reply) => {
                let mut batch = Batch::new(0, 0);
                batch.entries = changes;
                match self.keyspace.commit(batch) {
                    Ok(entry) => {
                        appended = Some(entry);
                        reply
                    }
                    // What reached the file is unknown, and so is the outcome of the command.
                    Err(_) if self.journal().has_failed() => return silent(session, After::Drop),
                    // Refused before anything was written
                    Err(e) => commands::error(format!("ERR {e}")),
                }
            }
            Err(reply) => reply,
        };
        if after == After::Shutdown {
            self.stop();
        }
        if matches!(after, After::Drop | After::Shutdown) {
            return silent(session, after);
        }
        // Reads and errors wait too, so that nobody sees what a crash could undo.
        let wait = (!failed).then(|| appended.unwrap_or_else(|| self.journal().position()));
        Outcome { reply: Some(reply), version: session.version, wait, after }
    }

    /// The checks between the argument count and the handler, in this order
    fn check(&self, command: &Command, session: &Session, failed: bool) -> Result<(), Reply> {
        if !session.logged_in && !command.has_flag("no_auth") {
            return Err(commands::error("NOAUTH Authentication required."));
        }
        if failed && !matches!(command.name.as_str(), "auth" | "hello" | "info" | "quit" | "reset" | "shutdown") {
            return Err(commands::error("MISCONF Trove cannot write its journal; commands are disabled until restart"));
        }
        let max = self.config.max_memory;
        if max > 0 && command.has_flag("denyoom") && self.keyspace.total_memory() > max {
            return Err(commands::error("OOM command not allowed when used memory > 'maxmemory'."));
        }
        Ok(())
    }

    /// Remove expired keys. True if the limit was reached: call again at once.
    pub fn sweep(&self) -> bool {
        let _guard = self.lock.lock();
        if self.stopped.load(Ordering::SeqCst) {
            return false;
        }
        // The journal logs its errors itself.
        let Ok((count, more)) = self.keyspace.sweep_expired(SWEEP_LIMIT, (self.clock)()) else { return false };
        self.stats.expired_keys.fetch_add(count as u64, Ordering::Relaxed);
        more
    }

    /// Takes no lock. From then on `execute` runs nothing and returns no reply and `Close`.
    pub fn stop(&self) {
        self.stopped.store(true, Ordering::SeqCst);
    }

    pub fn journal(&self) -> &Arc<Journal> {
        self.keyspace.journal()
    }

    pub fn stats(&self) -> &Stats {
        &self.stats
    }
}

/// The engine's lock, to run several requests without giving it back in between
pub struct Turn<'a> {
    engine: &'a Engine,
    lock: MutexGuard<'a, ()>,
}

impl Turn<'_> {
    /// As `Engine::execute`
    pub fn execute(&mut self, session: &mut Session, args: &[Bytes], pending: Option<Appended>) -> Outcome {
        self.engine.execute_found(&mut self.lock, session, args, pending, commands::find)
    }
}

#[cfg(all(test, feature = "faults"))]
mod tests {
    use super::*;
    use crate::metadata;
    use std::path::Path;
    use std::time::Duration;
    use trove_storage::JournalConfig;

    fn fault(dir: &Path, line: &str) {
        std::fs::write(dir.join("FAULTS.new"), line).unwrap();
        std::fs::rename(dir.join("FAULTS.new"), dir.join("FAULTS")).unwrap();
    }

    /// Ends the fault also when the test fails, before the journal is dropped, which waits for a held sync
    struct Release<'a>(&'a Path);

    impl Drop for Release<'_> {
        fn drop(&mut self) {
            let _ = std::fs::remove_file(self.0.join("FAULTS"));
        }
    }

    /// PING, but the held sync fails while it runs; the second argument is the journal folder
    fn find_failing(_: &[Bytes]) -> Result<Found, Reply> {
        Ok(Found {
            command: metadata::find(b"ping").unwrap(),
            handler: |ctx, args| {
                assert!(!ctx.engine.journal().has_failed());
                fault(Path::new(std::str::from_utf8(&args[1]).unwrap()), "sync=eio");
                let start = Instant::now();
                while !ctx.engine.journal().has_failed() {
                    assert!(start.elapsed() < Duration::from_secs(10), "the sync did not fail");
                    std::thread::sleep(Duration::from_millis(2));
                }
                Ok(Reply::Status("PONG"))
            },
        })
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn failure_during_a_command() {
        let dir = tempfile::tempdir().unwrap();
        fault(dir.path(), "sync=hold");
        let journal = Journal::new(JournalConfig { directory: dir.path().to_path_buf(), ..Default::default() }).unwrap();
        let keyspace = Keyspace::new(Default::default(), Arc::new(journal)).unwrap();
        let config = EngineConfig { password_sha256: None, max_memory: 0, max_clients: 1, port: 0, max_value: 512 << 20 };
        let engine = Engine::new(keyspace, config, Arc::new(|| 1));
        let _release = Release(dir.path());
        let session = &mut engine.connect();
        let set = engine.execute(session, &["SET".into(), "a".into(), "1".into()], None).wait;
        assert!(set.is_some());
        let path = Bytes::from(dir.path().to_str().unwrap().to_owned());
        let outcome = engine.execute_found(&mut engine.lock.lock(), session, &["PING".into(), path], None, find_failing);
        assert_eq!((outcome.reply, outcome.wait), (Some(Reply::Status("PONG")), set));
        assert!(engine.journal().wait_durable(set.unwrap()).await.is_err());
    }
}
