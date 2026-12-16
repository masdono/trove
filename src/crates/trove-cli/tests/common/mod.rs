//! What the tests of the server share
#![allow(dead_code)] // Each test file uses another part.

use std::future::Future;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::process::Stdio;
use std::task::Poll;
use std::time::Duration;
use tempfile::TempDir;
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWriteExt, BufReader, DuplexStream, Lines};
use tokio::net::{TcpSocket, TcpStream};
use tokio::process::{Child, ChildStderr, Command};
use tokio::time::{sleep, timeout};
use trove_cli::{Server, Settings};

pub async fn within<T>(seconds: u64, what: &str, future: impl Future<Output = T>) -> T {
    timeout(Duration::from_secs(seconds), future).await.unwrap_or_else(|_| panic!("too slow: {what}"))
}

async fn connect_with(address: SocketAddr, buffers: u32) -> TcpStream {
    let socket = TcpSocket::new_v4().unwrap();
    socket.set_recv_buffer_size(buffers).unwrap();
    socket.set_send_buffer_size(buffers).unwrap();
    socket.connect(address).await.unwrap()
}

/// Replaces the faults of the journal under this data folder.
pub fn fault(data: &Path, lines: &str) {
    let journal = data.join("journal");
    std::fs::create_dir_all(&journal).unwrap();
    std::fs::write(journal.join("FAULTS.new"), lines).unwrap();
    std::fs::rename(journal.join("FAULTS.new"), journal.join("FAULTS")).unwrap();
}

pub async fn wait_for_hit(data: &Path, line: &str) {
    within(10, line, async {
        while !std::fs::read_to_string(data.join("journal/FAULTS.hit")).is_ok_and(|hits| hits.lines().any(|hit| hit == line)) {
            sleep(Duration::from_millis(5)).await;
        }
    })
    .await;
}

/// Ends every fault, also when a test fails: closing the journal waits for a held sync.
struct Release(PathBuf);

impl Drop for Release {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(self.0.join("journal/FAULTS"));
    }
}

pub struct TestServer {
    /// Before the server, because fields are dropped in this order
    _release: Release,
    pub server: Server,
    pub dir: TempDir,
}

impl TestServer {
    pub fn start(change: impl FnOnce(&mut Settings, &Path)) -> Self {
        Self::start_in(tempfile::tempdir().unwrap(), change)
    }

    pub fn start_in(dir: TempDir, change: impl FnOnce(&mut Settings, &Path)) -> Self {
        let data = dir.path().join("data");
        let mut settings = Settings { bind_address: "127.0.0.1:0".parse().unwrap(), data_directory: data.clone(), ..Default::default() };
        change(&mut settings, dir.path());
        Self { server: Server::start(settings).unwrap(), _release: Release(data), dir }
    }

    pub fn with_password() -> Self {
        Self::start(|settings, dir| {
            std::fs::write(dir.join("secret"), "pw\n").unwrap();
            settings.password_file = Some(dir.join("secret"));
        })
    }

    pub fn data(&self) -> PathBuf {
        self.dir.path().join("data")
    }

    pub async fn connect(&self) -> TcpStream {
        TcpStream::connect(("127.0.0.1", self.server.port)).await.unwrap()
    }

    /// With small buffers on the side of the client
    pub async fn connect_small(&self) -> TcpStream {
        connect_with(([127, 0, 0, 1], self.server.port).into(), 16 << 10).await
    }

    /// A connection whose first read returns all of `pipeline` for certain
    pub fn serve(&self, pipeline: &[u8]) -> (DuplexStream, tokio::task::JoinHandle<()>) {
        let (client, theirs) = tokio::io::duplex(1 << 20);
        let (reader, writer) = tokio::io::split(theirs);
        let input = std::io::Cursor::new(pipeline.to_vec()).chain(reader);
        let connection = self.server.serve(tokio::io::join(input, writer));
        // Not on a worker of tokio: an append that waits for a held sync blocks its thread, and the
        // task that does the sync may have been queued for that worker alone.
        (client, tokio::task::spawn_blocking(|| tokio::runtime::Handle::current().block_on(connection)))
    }

    /// A connection that has all of `pipeline` as its input and was polled once, until it paused.
    /// It goes on only when the caller runs the future.
    pub async fn serve_once(&self, pipeline: &[u8]) -> (DuplexStream, Pin<Box<dyn Future<Output = ()> + Send>>) {
        assert!(pipeline.len() <= 64 << 10, "more than one read");
        let (client, theirs) = tokio::io::duplex(1 << 20);
        let (reader, writer) = tokio::io::split(theirs);
        let input = std::io::Cursor::new(pipeline.to_vec()).chain(reader);
        let mut connection: Pin<Box<dyn Future<Output = ()> + Send>> = Box::pin(self.server.serve(tokio::io::join(input, writer)));
        // Without the budget of tokio, which can end a poll, too
        let polled = std::future::poll_fn(|cx| Poll::Ready(connection.as_mut().poll(cx)));
        assert!(tokio::task::unconstrained(polled).await.is_pending());
        (client, connection)
    }

    pub async fn waiting(&self, count: usize) {
        within(10, "groups that wait for the journal", async {
            while self.server.waiting() != count {
                sleep(Duration::from_millis(5)).await;
            }
        })
        .await;
    }

    pub async fn stop(self) {
        assert_eq!(self.end().await.0, 0);
    }

    /// Stops the server. Returns the exit code and the folder for another start.
    pub async fn end(self) -> (i32, TempDir) {
        self.server.stop();
        (within(9, "stop", self.server.wait()).await, self.dir)
    }
}

/// The real program
pub struct Program {
    pub child: Child,
    pub address: String,
    /// Kept open, so that the program can go on logging
    _log: Lines<BufReader<ChildStderr>>,
}

impl Program {
    pub async fn start(data: &Path) -> Self {
        Self::run(Command::new(env!("CARGO_BIN_EXE_trove-server")), data).await
    }

    /// `command` runs the program with the arguments that are added here.
    pub async fn run(command: Command, data: &Path) -> Self {
        Self::run_with_workers(command, data, 2).await
    }

    pub async fn run_with_workers(mut command: Command, data: &Path, workers: usize) -> Self {
        let mut child = command
            .args(["--bind", "127.0.0.1:0", "--data-dir", data.to_str().unwrap()])
            .env_clear()
            .env("TOKIO_WORKER_THREADS", workers.to_string())
            .stderr(Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .unwrap();
        let mut log = BufReader::new(child.stderr.take().unwrap()).lines();
        let address = within(60, "the start", async {
            loop {
                let line = log.next_line().await.unwrap().expect("the program ended");
                if let Some((_, address)) = line.split_once("ready on ") {
                    return address.to_string();
                }
            }
        })
        .await;
        Self { child, address, _log: log }
    }

    pub async fn connect(&self) -> TcpStream {
        TcpStream::connect(&self.address).await.unwrap()
    }

    /// With buffers of this size on the side of the client
    pub async fn connect_with(&self, buffers: u32) -> TcpStream {
        connect_with(self.address.parse().unwrap(), buffers).await
    }

    /// Sends a signal such as `TERM`.
    pub async fn signal(&self, name: &str) {
        let pid = self.child.id().unwrap().to_string();
        assert!(Command::new("kill").args([&format!("-{name}"), &pid]).status().await.unwrap().success());
    }

    pub async fn exit_code(&mut self) -> Option<i32> {
        within(15, "the end of the program", self.child.wait()).await.unwrap().code()
    }
}

pub async fn info(client: &mut TcpStream, section: &str) -> String {
    client.write_all(format!("INFO {section}\r\n").as_bytes()).await.unwrap();
    within(5, "INFO", async {
        let header = until(client, b"\r\n").await;
        let len: usize = header.trim_start_matches('$').trim_end().parse().unwrap();
        let mut text = vec![0; len + 2];
        client.read_exact(&mut text).await.unwrap();
        String::from_utf8(text).unwrap()
    })
    .await
}

/// Commands that were run before this one
pub async fn commands(client: &mut TcpStream) -> usize {
    let text = info(client, "stats").await;
    text.lines().find_map(|line| line.strip_prefix("total_commands_processed:")).unwrap().parse().unwrap()
}

async fn until(stream: &mut TcpStream, end: &[u8]) -> String {
    let mut got = Vec::new();
    while !got.ends_with(end) {
        got.push(stream.read_u8().await.unwrap());
    }
    String::from_utf8(got).unwrap()
}

/// Waits until the server has this many clients, with the one that asks.
pub async fn clients(asking: &mut TcpStream, count: usize) {
    within(5, "the number of clients", async {
        while !info(asking, "clients").await.contains(&format!("connected_clients:{count}\r\n")) {
            sleep(Duration::from_millis(20)).await;
        }
    })
    .await;
}

pub async fn expect(stream: &mut (impl AsyncRead + Unpin), expected: &[u8]) {
    let mut got = vec![0; expected.len()];
    within(10, "a reply", stream.read_exact(&mut got)).await.unwrap();
    assert!(got == expected, "{:?}", String::from_utf8_lossy(&got[..got.len().min(200)]));
}

/// Nothing more arrives, and the connection was closed without a reset.
pub async fn expect_end(stream: &mut (impl AsyncRead + Unpin)) {
    let mut rest = Vec::new();
    within(10, "the end", stream.read_to_end(&mut rest)).await.unwrap();
    assert_eq!(String::from_utf8_lossy(&rest), "");
}

/// Neither a byte nor the end arrives for a while.
pub async fn expect_nothing(stream: &mut (impl AsyncRead + Unpin)) {
    if let Ok(got) = timeout(Duration::from_millis(300), stream.read_u8()).await {
        panic!("{got:?} instead of nothing");
    }
}

pub fn set(key: &str, len: usize) -> Vec<u8> {
    [format!("*3\r\n$3\r\nSET\r\n${}\r\n{key}\r\n${len}\r\n", key.len()).into_bytes(), vec![b'v'; len], b"\r\n".to_vec()].concat()
}

/// A command that takes a while in a server with `slow_keys`, and its reply
pub const SLOW: &[u8] = b"KEYS nothing*\r\n";
pub const SLOW_REPLY: &[u8] = b"*0\r\n";

pub async fn slow_keys(client: &mut TcpStream) {
    let request: String = (0..1000).map(|i| format!(" key:{i} v")).collect();
    client.write_all(format!("MSET{request}\r\n").as_bytes()).await.unwrap();
    expect(client, b"+OK\r\n").await;
}
