//! Starts and stops the server, and accepts connections

use anyhow::{Context, Result};
use std::future::Future;
use std::io::Write;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::net::{TcpListener, TcpSocket, TcpStream};
use tokio::sync::{mpsc, watch};
use tokio::time::Instant;
use trove_core::engine::{Engine, EngineConfig};
use trove_storage::{Journal, JournalConfig, Keyspace};

use crate::connection;
use crate::settings::Settings;

/// Open files kept for new journal segments and everything else that is not a client
const RESERVED_FILES: usize = 200;
const STOP_LIMIT: Duration = Duration::from_secs(10);
const SWEEP_PAUSE: Duration = Duration::from_millis(100);

/// What the connections, the sweep and the listener have in common
pub struct Shared {
    pub(crate) engine: Engine,
    pub(crate) max_request: usize,
    pub(crate) stall_timeout: Duration,
    /// Groups of requests that were run and wait for the journal
    pub(crate) waiting: AtomicUsize,
    pub(crate) stopping: AtomicBool,
    /// When the stop began
    stopped: watch::Sender<Option<Instant>>,
    /// `Server::wait` has its result
    finished: Arc<AtomicBool>,
}

impl Shared {
    /// Starts the stop. Needs no worker of tokio and no lock of the engine or the journal, since a
    /// command can hold those for as long as a sync hangs.
    pub(crate) fn stop(&self) {
        if self.stopping.swap(true, Ordering::SeqCst) {
            return;
        }
        self.engine.stop();
        let now = Instant::now();
        let finished = self.finished.clone();
        let limit = std::thread::Builder::new().name("stop-limit".into()).spawn(move || {
            std::thread::sleep(STOP_LIMIT);
            if !finished.load(Ordering::SeqCst) {
                // Nothing is logged here: that could block as well.
                std::process::exit(1);
            }
        });
        if limit.is_err() {
            std::process::exit(1);
        }
        self.stopped.send_replace(Some(now));
        // Nor here: the replies of SHUTDOWN's connection and `Server::wait` would wait for it.
    }

    /// Waits for the stop and returns when it began.
    pub(crate) async fn stopped(&self) -> Instant {
        let mut stopped = self.stopped.subscribe();
        let began = stopped.wait_for(Option::is_some).await.expect("the sender is in self");
        began.expect("just checked")
    }
}

pub struct Server {
    pub port: u16,
    shared: Arc<Shared>,
    /// With the number of clients; None once connections are accepted
    listener: Option<(TcpListener, usize)>,
    /// Every task holds a clone until it has let go of `shared`
    alive: mpsc::Sender<()>,
    ended: mpsc::Receiver<()>,
}

impl Server {
    /// Recovers the journal, opens the port and accepts connections. To be called inside a runtime
    /// with several threads.
    pub fn start(settings: Settings) -> Result<Self> {
        let mut server = Self::open(settings)?;
        server.accept();
        Ok(server)
    }

    /// `start` without accepting connections, so that a caller can prepare to stop it before the first one
    pub fn open(settings: Settings) -> Result<Self> {
        trove_core::metadata::all(); // Read now, so that a broken list stops the start and not the first command
        let password_sha256 = settings.password_sha256()?;
        let open_files = raise_fd_limit();
        let directory = settings.data_directory.join("journal");
        let in_directory = || format!("journal in {}", directory.display());
        let journal = Journal::new(JournalConfig { directory: directory.clone(), ..Default::default() }).with_context(in_directory)?;
        let segments = journal.stats().segment_count;
        let keyspace = Keyspace::new(Default::default(), Arc::new(journal)).with_context(in_directory)?;

        let max_clients = fd_limit(settings.max_clients, segments, open_files).with_context(|| {
            format!("the limit of {open_files} open files leaves no room for clients next to {segments} journal segments and a reserve of {RESERVED_FILES}")
        })?;
        if max_clients < settings.max_clients {
            tracing::warn!("limits.max_clients lowered from {} to {max_clients}: the limit of open files is {open_files}", settings.max_clients);
        }
        let listener = listen(&settings).with_context(|| format!("cannot listen on {}", settings.bind_address))?;
        let address = listener.local_addr()?;

        let config = EngineConfig {
            password_sha256,
            max_memory: settings.max_memory,
            max_clients,
            port: address.port(),
            config_file: settings.config_file.map(|path| path.display().to_string()).unwrap_or_default(),
            max_value: 512 << 20,
        };
        let clock = || SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |time| time.as_millis() as u64);
        let shared = Arc::new(Shared {
            engine: Engine::new(keyspace, config, Arc::new(clock)),
            max_request: settings.max_request_bytes,
            stall_timeout: settings.stall_timeout,
            waiting: AtomicUsize::new(0),
            stopping: AtomicBool::new(false),
            stopped: watch::Sender::new(None),
            finished: Arc::default(),
        });
        let (alive, ended) = mpsc::channel(1);
        if settings.sweep {
            tokio::spawn(sweep(alive.clone(), shared.clone()));
        }
        Ok(Self { port: address.port(), shared, listener: Some((listener, max_clients)), alive, ended })
    }

    /// Accepts connections from now on
    pub fn accept(&mut self) {
        if let Some((listener, max_clients)) = self.listener.take() {
            tokio::spawn(accept(self.alive.clone(), self.shared.clone(), listener, max_clients));
        }
    }

    pub fn stop(&self) {
        self.shared.stop();
    }

    /// `stop` for another thread, also while `wait` runs. Keeps nothing of the server open.
    pub fn stopper(&self) -> impl Fn() + Send + Sync + 'static {
        let shared = Arc::downgrade(&self.shared);
        move || {
            if let Some(shared) = shared.upgrade() {
                shared.stop();
            }
        }
    }

    /// Groups of requests that were run and wait for the journal
    pub fn waiting(&self) -> usize {
        self.shared.waiting.load(Ordering::SeqCst)
    }

    /// Whether the journal failed, so that commands are refused until the next start
    pub fn has_failed(&self) -> bool {
        self.shared.engine.journal().has_failed()
    }

    /// Runs a connection over any stream until it ends
    pub fn serve<S>(&self, stream: S) -> impl Future<Output = ()> + Send + 'static
    where
        S: AsyncRead + AsyncWrite + Send + 'static,
    {
        connect(stream, self.shared.clone(), self.alive.clone())
    }

    /// Waits until the server was stopped, everything is done and the journal is closed. Returns
    /// the exit code.
    pub async fn wait(mut self) -> i32 {
        drop(self.alive);
        while self.ended.recv().await.is_some() {}
        let finished = self.shared.finished.clone();
        let mut shared = self.shared;
        // Closing and dropping the journal wait for a sync, so both have to happen before `finished`.
        let closed = tokio::task::spawn_blocking(move || {
            let closed = shared.engine.journal().close();
            // Only a `stop` that is still running can hold another one; the drop must not happen there.
            while let Err(again) = Arc::try_unwrap(shared) {
                shared = again;
                std::thread::sleep(Duration::from_millis(1));
            }
            closed
        })
        .await;
        finished.store(true, Ordering::SeqCst);
        match closed {
            Ok(Ok(())) => 0,
            _ => 1,
        }
    }
}

/// How many clients the limit of open files allows; None if not even one
pub fn fd_limit(want_clients: usize, segments: usize, limit: usize) -> Option<usize> {
    let room = limit.saturating_sub(segments).saturating_sub(RESERVED_FILES);
    Some(want_clients.min(room)).filter(|clients| *clients > 0)
}

/// Raises the limit of open files of this process as far as allowed, and returns it
fn raise_fd_limit() -> usize {
    let mut limit = libc::rlimit { rlim_cur: 0, rlim_max: 0 };
    // SAFETY: both calls only read or write `limit`, which lives longer than they run.
    unsafe {
        libc::getrlimit(libc::RLIMIT_NOFILE, &mut limit);
        let raised = libc::rlimit { rlim_cur: limit.rlim_max, ..limit };
        if libc::setrlimit(libc::RLIMIT_NOFILE, &raised) == 0 {
            limit = raised;
        }
    }
    limit.rlim_cur as usize
}

fn listen(settings: &Settings) -> std::io::Result<TcpListener> {
    let socket = if settings.bind_address.is_ipv4() { TcpSocket::new_v4() } else { TcpSocket::new_v6() }?;
    socket.set_reuseaddr(true)?;
    socket.bind(settings.bind_address)?;
    socket.listen(1024)
}

/// `alive` comes first because parameters are dropped last to first.
async fn accept(alive: mpsc::Sender<()>, shared: Arc<Shared>, listener: TcpListener, max_clients: usize) {
    loop {
        let accepted = tokio::select! {
            biased;
            _ = shared.stopped() => return,
            accepted = listener.accept() => accepted,
        };
        match accepted {
            Ok((stream, _)) if shared.engine.stats().connected_clients.load(Ordering::Relaxed) >= max_clients as u64 => {
                shared.engine.stats().rejected_connections.fetch_add(1, Ordering::Relaxed);
                refuse(stream);
            }
            Ok((stream, _)) => {
                let _ = stream.set_nodelay(true);
                tokio::spawn(connect(stream, shared.clone(), alive.clone()));
            }
            Err(e) => {
                tracing::warn!(error = %e, "could not accept a connection");
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
        }
    }
}

/// Does not wait: the send buffer of a new connection has room.
fn refuse(stream: TcpStream) {
    if let Ok(mut stream) = stream.into_std() {
        let _ = stream.write_all(b"-ERR max number of clients reached\r\n");
    }
}

/// Counts as a client from this call on, not only once the future runs
fn connect<S>(stream: S, shared: Arc<Shared>, alive: mpsc::Sender<()>) -> impl Future<Output = ()> + Send + 'static
where
    S: AsyncRead + AsyncWrite + Send + 'static,
{
    let session = shared.engine.connect();
    async move {
        connection::serve(stream, &shared, session).await;
        drop(shared);
        drop(alive);
    }
}

/// `_alive` comes first for the same reason as in `accept`.
async fn sweep(_alive: mpsc::Sender<()>, shared: Arc<Shared>) {
    while !shared.engine.journal().has_failed() {
        tokio::select! {
            _ = shared.stopped() => return,
            _ = tokio::time::sleep(SWEEP_PAUSE) => {}
        }
        while shared.engine.sweep() {
            tokio::task::yield_now().await;
        }
    }
}
