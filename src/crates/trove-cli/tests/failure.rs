//! What clients see when the disk fails or hangs
#![cfg(feature = "faults")]

mod common;

use common::*;
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::time::sleep;

const MISCONF: &[u8] = b"-MISCONF Trove cannot write its journal; commands are disabled until restart\r\n";

async fn ask(client: &mut TcpStream, request: &[u8], reply: &[u8]) {
    client.write_all(request).await.unwrap();
    expect(client, reply).await;
}

/// The server has to be stopped after a failure; a new start has the confirmed keys.
async fn restart(server: TestServer, request: &[u8], reply: &[u8]) {
    let data = server.data();
    let (code, dir) = server.end().await;
    assert_eq!(code, 1);
    fault(&data, "");
    let again = TestServer::start_in(dir, |_, _| {});
    ask(&mut again.connect().await, request, reply).await;
    again.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn every_failure_is_final() {
    for line in ["append=enospc", "append=partial", "sync=eio", "create=enospc"] {
        println!("{line}");
        let server = TestServer::start(|settings, _| fault(&settings.data_directory, "segment=4096"));
        let mut other = server.connect().await;
        ask(&mut other, b"SET a 1\r\nMSET b 2 c 3\r\n", b"+OK\r\n+OK\r\n").await;
        assert!(info(&mut other, "all").await.contains("journal_status:ok\r\n"));

        fault(&server.data(), line);
        let mut writer = server.connect().await;
        // Only the creation of a segment needs a command that does not fit into the first one.
        writer.write_all(&set("d", if line == "create=enospc" { 4096 } else { 10 })).await.unwrap();
        expect_end(&mut writer).await;
        ask(&mut other, b"GET a\r\n", MISCONF).await;
        let text = info(&mut other, "all").await;
        assert!(text.contains("journal_status:failed\r\n"), "{text}");
        for hidden in ["# Keyspace", "db0:", "used_memory", "expired_keys", "keyspace_hits", "keyspace_misses"] {
            assert!(!text.contains(hidden), "{hidden}: {text}");
        }
        restart(server, b"MGET a b c\r\n", b"*3\r\n$1\r\n1\r\n$1\r\n2\r\n$1\r\n3\r\n").await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn replies_wait_for_the_sync() {
    let server = TestServer::start(|_, _| {});
    let (mut writer, mut reader) = (server.connect().await, server.connect().await);
    fault(&server.data(), "sync=hold");
    writer.write_all(b"SET a 1\r\n").await.unwrap();
    wait_for_hit(&server.data(), "sync=hold").await;
    server.waiting(1).await;
    reader.write_all(b"GET a\r\n").await.unwrap();
    server.waiting(2).await;
    expect_nothing(&mut writer).await;
    expect_nothing(&mut reader).await;
    fault(&server.data(), "");
    expect(&mut writer, b"+OK\r\n").await;
    expect(&mut reader, b"$1\r\n1\r\n").await;
    server.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_held_sync_fails() {
    let server = TestServer::start(|_, _| {});
    fault(&server.data(), "sync=hold");
    let (mut client, _) = server.serve(b"SET a 1\r\nPING\r\n");
    wait_for_hit(&server.data(), "sync=hold").await;
    server.waiting(1).await;
    let (mut reader, _) = server.serve(b"GET a\r\nPING\r\n");
    server.waiting(2).await;
    expect_nothing(&mut client).await;
    expect_nothing(&mut reader).await;
    fault(&server.data(), "sync=eio");
    expect_end(&mut client).await;
    expect_end(&mut reader).await;
    assert_eq!(server.end().await.0, 1);
}

/// The server stops after the pause, so that no later command can wait in place of the SET.
#[tokio::test(flavor = "multi_thread")]
async fn a_pause_keeps_the_wait() {
    let server = TestServer::start(|settings, _| settings.sweep = false);
    let mut other = server.connect().await;
    slow_keys(&mut other).await;
    fault(&server.data(), "sync=hold");
    const COUNT: usize = 3000;
    let (mut client, connection) = server.serve_once(&[b"SET a 1\r\n", &SLOW.repeat(COUNT)[..]].concat()).await;
    assert_eq!(server.server.waiting(), 0, "it paused before the wait");
    server.server.stop();
    tokio::spawn(connection);
    wait_for_hit(&server.data(), "sync=hold").await;
    server.waiting(1).await;
    expect_nothing(&mut client).await;
    fault(&server.data(), "");
    expect(&mut client, b"+OK\r\n").await;
    let mut replies = Vec::new();
    within(10, "the replies", client.read_to_end(&mut replies)).await.unwrap();
    let count = replies.len() / SLOW_REPLY.len();
    assert!(count < COUNT && replies == SLOW_REPLY.repeat(count), "{count}");
    server.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn an_append_fails_while_a_sync_is_held() {
    let server = TestServer::start(|_, _| {});
    fault(&server.data(), "sync=hold\nappend=enospc@2");
    let (mut client, _) = server.serve(b"SET a 1\r\nSET b 1\r\nPING\r\n");
    wait_for_hit(&server.data(), "sync=hold").await;
    wait_for_hit(&server.data(), "append=enospc@2").await;
    // It ends at once, so nothing can arrive after the release either.
    expect_end(&mut client).await;
    server.waiting(0).await;
    fault(&server.data(), "");
    assert_eq!(server.end().await.0, 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn the_sweep_fails() {
    let server = TestServer::start(|_, _| {});
    let mut client = server.connect().await;
    ask(&mut client, b"SET a 1\r\nSET old 1 PX 5000\r\n", b"+OK\r\n+OK\r\n").await;
    fault(&server.data(), "sync=eio");
    within(15, "the failure", async {
        while !server.server.has_failed() {
            sleep(Duration::from_millis(20)).await;
        }
    })
    .await;
    ask(&mut client, b"GET a\r\n", MISCONF).await;
    restart(server, b"GET a\r\n", b"$1\r\n1\r\n").await;
}

#[tokio::test(flavor = "multi_thread")]
async fn client_gone_while_waiting() {
    let server = TestServer::start(|_, _| {});
    let mut other = server.connect().await;
    clients(&mut other, 1).await;
    fault(&server.data(), "sync=hold");
    let mut client = server.connect().await;
    client.write_all(b"SET a 1\r\n").await.unwrap();
    wait_for_hit(&server.data(), "sync=hold").await;
    server.waiting(1).await;
    drop(client);
    fault(&server.data(), "");
    ask(&mut other, b"GET a\r\n", b"$1\r\n1\r\n").await;
    clients(&mut other, 1).await;
    server.stop().await;
}
