//! A connection with many requests pauses to let others go first, and nobody can tell from its replies

mod common;

use common::*;
use std::future::Future;
use tokio::io::{duplex, join, AsyncReadExt, AsyncWriteExt, DuplexStream};
use tokio::net::TcpStream;

const COUNT: usize = 3000;

async fn start() -> (TestServer, TcpStream) {
    let server = TestServer::start(|settings, _| settings.sweep = false);
    let mut other = server.connect().await;
    slow_keys(&mut other).await;
    (server, other)
}

/// Polls a connection with this input once. Returns also how many commands it has run.
async fn run_once(server: &TestServer, other: &mut TcpStream, pipeline: &[u8]) -> (DuplexStream, impl Future<Output = ()> + Send + 'static, usize) {
    let before = commands(other).await;
    let (mut client, connection) = server.serve_once(pipeline).await;
    let ran = commands(other).await - before - 1;
    assert!(0 < ran && ran < COUNT, "{ran} commands at once");
    let sent = tokio::time::timeout(std::time::Duration::ZERO, client.read_u8()).await;
    assert!(sent.is_err(), "a pause sends nothing");
    (client, connection, ran)
}

async fn rest(client: &mut DuplexStream) -> Vec<u8> {
    let mut replies = Vec::new();
    within(30, "the replies", client.read_to_end(&mut replies)).await.unwrap();
    replies
}

#[tokio::test]
async fn a_long_pipeline_pauses() {
    let (server, mut other) = start().await;
    let (mut client, connection, _) = run_once(&server, &mut other, &SLOW.repeat(COUNT)).await;
    let mut second = server.connect().await;
    second.write_all(b"PING\r\n").await.unwrap();
    expect(&mut second, b"+PONG\r\n").await;
    let connection = tokio::spawn(connection);
    client.write_all(b"PING\r\n").await.unwrap();
    client.shutdown().await.unwrap();
    assert!(rest(&mut client).await == [&SLOW_REPLY.repeat(COUNT)[..], b"+PONG\r\n"].concat());
    connection.await.unwrap();
    server.stop().await;
}

#[tokio::test]
async fn a_pause_changes_no_reply() {
    let slow = SLOW.repeat(COUNT);
    for (end, replies, value) in [
        (&b"SET a 1\r\nQUIT\r\nSET a 2\r\n"[..], [&SLOW_REPLY.repeat(COUNT)[..], b"+OK\r\n+OK\r\n"].concat(), b"$1\r\n1\r\n"),
        (b"SET a 1\r\nPOST / HTTP/1.1\r\nSET a 2\r\n", Vec::new(), b"$1\r\n1\r\n"),
    ] {
        let (server, mut other) = start().await;
        let (mut client, connection, _) = run_once(&server, &mut other, &[&slow, end].concat()).await;
        let connection = tokio::spawn(connection);
        assert!(rest(&mut client).await == replies);
        drop(client);
        connection.await.unwrap();
        other.write_all(b"GET a\r\n").await.unwrap();
        expect(&mut other, value).await;
        server.stop().await;
    }
}

#[tokio::test]
async fn stop_during_a_pause() {
    let (server, mut other) = start().await;
    let (mut client, connection, ran) = run_once(&server, &mut other, &b"INCR n\r\n".repeat(COUNT)).await;
    server.server.stop();
    let connection = tokio::spawn(connection);
    let expected: String = (1..=ran).map(|n| format!(":{n}\r\n")).collect();
    assert_eq!(String::from_utf8(rest(&mut client).await).unwrap(), expected);
    drop((client, other));
    connection.await.unwrap();
    let (code, dir) = server.end().await;
    assert_eq!(code, 0);
    let again = TestServer::start_in(dir, |_, _| {});
    let mut client = again.connect().await;
    client.write_all(b"INCR n\r\n").await.unwrap();
    expect(&mut client, format!(":{}\r\n", ran + 1).as_bytes()).await;
    again.stop().await;
}

/// What was read while a reply was blocked is run without waiting for more, also if it starts with
/// input that contains no request.
#[tokio::test]
async fn input_without_requests_is_skipped() {
    let (server, mut other) = start().await;
    const LARGE: usize = 128 << 10;
    other.write_all(&set("large", LARGE)).await.unwrap();
    expect(&mut other, b"+OK\r\n").await;
    const LEFT: usize = 16;
    let (mut requests, input) = duplex(LEFT);
    let (output, mut replies) = duplex(1024);
    tokio::spawn(server.server.serve(join(input, output)));
    let empty = b"\r\n*0\r\n".repeat(30_000);
    // When this is written, at most the last bytes are still on their way.
    let all = [b"GET large\r\n", &empty[..], b"PING\r\n", &[b'x'; LEFT]].concat();
    within(30, "the input", requests.write_all(&all)).await.unwrap();
    let mut large = vec![0; format!("${LARGE}\r\n\r\n").len() + LARGE];
    within(10, "the large reply", replies.read_exact(&mut large)).await.unwrap();
    expect(&mut replies, b"+PONG\r\n").await;
    drop((requests, replies));
    server.stop().await;
}
