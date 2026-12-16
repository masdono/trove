//! Others get their answers while many clients send requests without a pause. Alone in its file,
//! because it measures time.

mod common;

use common::*;
use std::io::{ErrorKind, Read, Write};
use std::net::SocketAddr;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::SeqCst};
use std::sync::{Arc, LazyLock, Mutex};
use std::time::{Duration, Instant};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::process::Command;
use tokio::time::timeout;

const CLIENTS: usize = 200;
/// Requests that a client sends at a time
const BATCH: usize = 3000;
const LIMIT: Duration = Duration::from_secs(1);

/// Replies of 64 KiB are sent together. With `+OK` that would be 13,000 commands for each client
/// before the first reply, so this one returns the old value.
const VALUE: &str = concat!("0123456789012345678901234567890123456789", "0123456789012345678901234567890123456789", "01234567890123456789");
static SET: LazyLock<String> = LazyLock::new(|| format!("SET key {VALUE} GET\r\n"));
static OLD: LazyLock<String> = LazyLock::new(|| format!("$100\r\n{VALUE}\r\n"));

struct Load {
    request: &'static [u8],
    /// None: the replies are not read.
    reply: Option<&'static [u8]>,
}

#[derive(Default)]
struct Progress {
    batches: AtomicU64,
    /// Bytes of replies
    read: AtomicU64,
}

async fn read(mut from: tokio::net::tcp::OwnedReadHalf, reply: &[u8], progress: &Progress) -> std::io::Result<()> {
    let expected = reply.repeat(BATCH + 1);
    let (mut buffer, mut at) = (vec![0; reply.len() * BATCH], 0);
    loop {
        let len = from.read(&mut buffer).await?;
        if len == 0 {
            return Err(ErrorKind::UnexpectedEof.into());
        }
        if buffer[..len] != expected[at..at + len] {
            return Err(std::io::Error::other(format!("wrong reply: {:?}", &buffer[..len.min(100)])));
        }
        at = (at + len) % reply.len();
        progress.read.fetch_add(len as u64, SeqCst);
    }
}

async fn client(address: SocketAddr, load: &Load, progress: &Progress) -> std::io::Result<()> {
    let batch = load.request.repeat(BATCH);
    let (from, mut to) = TcpStream::connect(address).await?.into_split();
    let write = async {
        while to.write_all(&batch).await.is_ok() {
            progress.batches.fetch_add(1, SeqCst);
        }
        Err(ErrorKind::BrokenPipe.into())
    };
    match load.reply {
        Some(reply) => tokio::select! {
            ended = write => ended,
            ended = read(from, reply, progress) => ended,
        },
        None => write.await,
    }
}

/// PING on this connection or a new one; how long that took, or what went wrong
fn ping(address: &SocketAddr, old: Option<&mut std::net::TcpStream>) -> Result<Duration, String> {
    let start = Instant::now();
    let left = || LIMIT.checked_sub(start.elapsed()).filter(|left| !left.is_zero()).ok_or(ErrorKind::TimedOut);
    let ask = || -> std::io::Result<()> {
        let mut new;
        let stream = match old {
            Some(stream) => stream,
            None => {
                new = std::net::TcpStream::connect_timeout(address, left()?)?;
                &mut new
            }
        };
        stream.set_write_timeout(Some(left()?))?;
        stream.write_all(b"PING\r\n")?;
        let (mut reply, mut len) = ([0; 7], 0);
        while len < reply.len() {
            stream.set_read_timeout(Some(left()?))?;
            match stream.read(&mut reply[len..])? {
                0 => return Err(ErrorKind::UnexpectedEof.into()),
                read => len += read,
            }
        }
        if reply == *b"+PONG\r\n" { Ok(()) } else { Err(std::io::Error::other(format!("{reply:?}"))) }
    };
    let result = ask();
    let time = start.elapsed();
    match result {
        Ok(()) if time < LIMIT => Ok(time),
        result => Err(format!("no answer after {time:?}: {result:?}")),
    }
}

/// Ten new connections one after the other, and the old one after each of them; the longest wait
fn probe(address: SocketAddr, mut old: std::net::TcpStream) -> Result<Duration, String> {
    let mut longest = Duration::ZERO;
    for _ in 0..10 {
        longest = longest.max(ping(&address, None).map_err(|error| format!("new connection: {error}"))?);
        longest = longest.max(ping(&address, Some(&mut old)).map_err(|error| format!("old connection: {error}"))?);
        std::thread::sleep(Duration::from_millis(100));
    }
    Ok(longest)
}

async fn under(load: Load) -> Result<Duration, String> {
    let dir = tempfile::tempdir().unwrap();
    let config = dir.path().join("trove.toml");
    std::fs::write(&config, "[limits]\nmax_request_bytes = 1048576\n").unwrap();
    let mut command = Command::new(env!("CARGO_BIN_EXE_trove-server"));
    command.arg("--config").arg(&config);
    let workers = std::thread::available_parallelism().unwrap().get();
    let mut program = Program::run_with_workers(command, &dir.path().join("data"), workers).await;
    let address: SocketAddr = program.address.parse().unwrap();
    let mut observer = program.connect().await;
    observer.write_all(SET.as_bytes()).await.unwrap();
    expect(&mut observer, b"$-1\r\n").await;
    let mut old = std::net::TcpStream::connect(address).unwrap();
    ping(&address, Some(&mut old)).unwrap();

    // Threads of their own, so that the load does not delay the measurement
    let runtime = tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build().unwrap();
    let (stopping, errors) = (Arc::new(AtomicBool::new(false)), Arc::new(Mutex::new(Vec::new())));
    let load = Arc::new(load);
    let progress: Vec<Arc<Progress>> = (0..CLIENTS).map(|_| Arc::default()).collect();
    for progress in progress.iter().cloned() {
        let (stopping, errors, load) = (stopping.clone(), errors.clone(), load.clone());
        runtime.spawn(async move {
            let result = client(address, &load, &progress).await;
            // Only the stop of the server may end a client.
            let mut errors = errors.lock().unwrap();
            if !stopping.load(SeqCst) {
                errors.push(format!("a client of the load ended: {result:?}"));
            }
        });
    }

    let busy = async {
        let reply = load.reply.map_or(0, <[u8]>::len) as u64;
        while !progress.iter().all(|client| client.batches.load(SeqCst) > 0 && client.read.load(SeqCst) >= reply) {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    };
    let mut result = timeout(Duration::from_secs(60), busy).await.map_err(|_| "the load did not start".to_string()).map(|()| Duration::ZERO);
    if result.is_ok() {
        let before = commands(&mut observer).await;
        result = tokio::task::spawn_blocking(move || probe(address, old)).await.unwrap();
        if result.is_ok() {
            // Without the first INFO and the PINGs of the probe
            let ran = commands(&mut observer).await - before - 21;
            if ran < BATCH {
                result = Err(format!("no load: only {ran} commands"));
            }
        }
    }
    let ended = {
        let errors = errors.lock().unwrap();
        stopping.store(true, SeqCst);
        errors.first().cloned()
    };
    program.signal("TERM").await;
    let code = program.exit_code().await;
    runtime.shutdown_background();
    match (ended, code) {
        (Some(error), _) => Err(error),
        (_, Some(0)) => result,
        (_, code) => Err(format!("exit code {code:?}")),
    }
}

#[tokio::test]
async fn others_are_answered_under_load() {
    let mut failed = false;
    for (name, request, reply) in [
        ("PING", &b"PING\r\n"[..], Some(&b"+PONG\r\n"[..])),
        ("SET", SET.as_bytes(), Some(OLD.as_bytes())),
        ("PING without reading", b"PING\r\n", None),
    ] {
        let result = under(Load { request, reply }).await;
        println!("{name}: {result:?}");
        failed |= result.is_err();
    }
    assert!(!failed);
}
