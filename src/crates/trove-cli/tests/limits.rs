//! The largest request, and how much memory a client can make the server use

mod common;

use common::*;
use std::alloc::{GlobalAlloc, Layout, System};
use std::future::Future;
use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};
use std::time::Duration;
use tokio::io::{duplex, join, AsyncReadExt, AsyncWrite, AsyncWriteExt, DuplexStream};
use tokio::time::{sleep, timeout};

const MIB: usize = 1 << 20;
/// Size of one read of the server
const CHUNK: usize = 64 << 10;

/// Counts the bytes that are allocated now, and the most since `peak` was called.
struct Counting;

static LIVE: AtomicUsize = AtomicUsize::new(0);
static PEAK: AtomicUsize = AtomicUsize::new(0);

// SAFETY: only passes everything on to the allocator of the system.
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let live = LIVE.fetch_add(layout.size(), SeqCst) + layout.size();
        PEAK.fetch_max(live, SeqCst);
        unsafe { System.alloc(layout) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        LIVE.fetch_sub(layout.size(), SeqCst);
        unsafe { System.dealloc(ptr, layout) }
    }
}

#[global_allocator]
static HEAP: Counting = Counting;

/// How far the heap rose above its size at the start while `work` ran
async fn peak(what: &str, work: impl Future<Output = ()>) -> usize {
    let before = LIVE.load(SeqCst);
    PEAK.store(before, SeqCst);
    work.await;
    let peak = PEAK.load(SeqCst) - before;
    println!("{what}: {peak} bytes at most");
    peak
}

/// One after another, because the heap belongs to the whole process
#[tokio::test(flavor = "multi_thread")]
async fn limits() {
    largest_request().await;
    announced_length().await;
    announced_arguments().await;
    large_reply().await;
    unprocessed_input().await;
    unprocessed_input_with_an_unfinished_request().await;
    idle_connection().await;
}

async fn largest_request() {
    let server = TestServer::start(|settings, _| (settings.max_request_bytes, settings.sweep) = (MIB, false));
    let mut other = server.connect().await;
    let around = set("k", MIB - 100).len() - (MIB - 100);
    let mut client = server.connect().await;
    let request = set("k", MIB - around);
    assert_eq!(request.len(), MIB);
    client.write_all(&request).await.unwrap();
    expect(&mut client, b"+OK\r\n").await;
    client.write_all(&set("k", MIB - around + 1)).await.unwrap();
    expect(&mut client, b"-ERR Protocol error: request too large\r\n").await;
    expect_end(&mut client).await;
    other.write_all(b"GET k\r\n").await.unwrap();
    expect(&mut other, &[format!("${}\r\n", MIB - around).as_bytes(), &request[request.len() - (MIB - around) - 2..]].concat()).await;
    server.stop().await;
}

async fn announced_length() {
    let server = TestServer::start(|settings, _| (settings.max_request_bytes, settings.sweep) = (MIB, false));
    let mut client = server.connect().await;
    let peak = peak("an announced argument of 512 MiB", async {
        client.write_all(b"*1\r\n$536870912\r\n").await.unwrap();
        expect(&mut client, b"-ERR Protocol error: request too large\r\n").await;
        expect_end(&mut client).await;
    })
    .await;
    assert!(peak < 8 * MIB);
    server.stop().await;
}

async fn announced_arguments() {
    let server = TestServer::start(|settings, _| settings.sweep = false);
    let mut client = server.connect().await;
    let peak = peak("1,048,576 announced arguments", async {
        client.write_all(b"*1048576\r\n").await.unwrap();
        expect_nothing(&mut client).await;
    })
    .await;
    assert!(peak < 8 * MIB);
    server.stop().await;
}

async fn large_reply() {
    let server = TestServer::start(|settings, _| (settings.stall_timeout, settings.sweep) = (Duration::from_secs(1), false));
    let mut other = server.connect().await;
    other.write_all(&set("k", MIB)).await.unwrap();
    expect(&mut other, b"+OK\r\n").await;
    let mut client = server.connect().await;
    clients(&mut other, 2).await;
    const COUNT: usize = 10_000;
    let request = format!("MGET{}\r\n", " k".repeat(COUNT));
    let peak = peak("a reply of 10 GiB", async {
        client.write_all(request.as_bytes()).await.unwrap();
        clients(&mut other, 1).await;
    })
    .await;
    assert!(peak < 8 * MIB);
    expect(&mut client, format!("*{COUNT}\r\n$1048576\r\n").as_bytes()).await;
    server.stop().await;
}

/// A server with the keys `large` (128 KiB) and `small` (4 KiB) that allows requests of 16 MiB, and
/// both directions of a connection to it that takes only 1 KiB of replies without a read
async fn blocked_connection() -> (TestServer, DuplexStream, DuplexStream) {
    let server = TestServer::start(|settings, _| (settings.max_request_bytes, settings.sweep) = (16 * MIB, false));
    let mut other = server.connect().await;
    other.write_all(&[set("large", 2 * CHUNK), set("small", 4096)].concat()).await.unwrap();
    expect(&mut other, b"+OK\r\n+OK\r\n").await;
    let (requests, input) = duplex(CHUNK);
    let (output, replies) = duplex(1024);
    tokio::spawn(server.server.serve(join(input, output)));
    (server, requests, replies)
}

const ALLOWED: usize = 16 * MIB + CHUNK;

/// Sends `data` again and again until the server reads no more. Returns the number of bytes sent.
async fn fill(requests: &mut (impl AsyncWrite + Unpin), data: &[u8]) -> usize {
    let mut sent = 0;
    while let Ok(written) = timeout(Duration::from_secs(3), requests.write(&data[sent % data.len()..])).await {
        sent += written.unwrap();
        assert!(sent < 4 * ALLOWED, "the server reads without a limit");
    }
    sent
}

async fn unprocessed_input() {
    let (server, mut requests, replies) = blocked_connection().await;
    let pings = b"PING\r\n".repeat(10_000);
    let mut sent = 0;
    let peak = peak("16 MiB of requests", async {
        requests.write_all(b"GET large\r\n").await.unwrap();
        sent = fill(&mut requests, &pings).await;
    })
    .await;
    // The limit is checked before a read, and the stream itself holds a chunk.
    assert!((ALLOWED..ALLOWED + 3 * CHUNK).contains(&sent), "{sent}");
    assert!(peak < ALLOWED + MIB, "{peak}");
    drop((requests, replies));
    server.stop().await;
}

/// What the parser has taken out of the buffer counts too.
async fn unprocessed_input_with_an_unfinished_request() {
    let (server, mut requests, mut replies) = blocked_connection().await;
    let value = set("k", 12 * MIB);
    let (first, rest) = value.split_at(10 * MIB);
    let pings = b"PING\r\n".repeat(10_000);
    let mut reply = vec![0; "$131072\r\n\r\n".len() + 2 * CHUNK];
    let mut sent = value.len();
    let peak = peak("16 MiB with an unfinished request", async {
        requests.write_all(b"GET large\r\nGET small\r\n").await.unwrap();
        within(10, "sending", requests.write_all(first)).await.unwrap();
        // Now the second reply blocks, and the parser has the start of SET.
        within(10, "the first reply", replies.read_exact(&mut reply)).await.unwrap();
        within(10, "sending", requests.write_all(rest)).await.unwrap();
        sent += fill(&mut requests, &pings).await;
    })
    .await;
    assert!(peak < 2 * ALLOWED, "{peak}");
    assert!((ALLOWED..ALLOWED + 3 * CHUNK).contains(&sent), "{sent}");
    drop((requests, replies));
    server.stop().await;
}

/// The memory for a long pipeline is given back. Over TCP, because `duplex` keeps buffers of its own.
async fn idle_connection() {
    let (server, ..) = blocked_connection().await;
    let mut client = server.connect().await;
    client.write_all(b"PING\r\n").await.unwrap();
    expect(&mut client, b"+PONG\r\n").await;
    // Replies of 25 MiB, more than the sockets hold, and then 6 MiB of requests
    let requests = [b"GET large\r\n".repeat(200), b"PING\r\n".repeat(MIB)].concat();
    let mut missing = 200 * ("$131072\r\n\r\n".len() + 2 * CHUNK) + MIB * "+PONG\r\n".len();
    let mut replies = vec![0; CHUNK];
    sleep(Duration::from_millis(200)).await;
    let before = LIVE.load(SeqCst);
    PEAK.store(before, SeqCst);
    within(60, "a long pipeline", async {
        client.write_all(&requests).await.unwrap();
        while missing > 0 {
            missing -= client.read(&mut replies).await.unwrap();
        }
    })
    .await;
    assert!(PEAK.load(SeqCst) - before > 2 * MIB, "the pipeline did not have to wait");
    sleep(Duration::from_millis(200)).await;
    let after = LIVE.load(SeqCst);
    println!("an idle connection before and after a long pipeline: {before} and {after} bytes");
    // Much less would mean that `before` still counted something else.
    assert!(after.abs_diff(before) < CHUNK / 2);
    drop(client);
    server.stop().await;
}
