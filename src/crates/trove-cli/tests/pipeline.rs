//! Connections: pipelines, limits while sending, and the end of a connection

mod common;

use common::*;
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::time::{sleep, Instant};
use trove_cli::connection::Group;
use trove_storage::journal::{Batch, Journal, JournalConfig};

#[tokio::test(flavor = "multi_thread")]
async fn replies_in_order_and_quit() {
    let server = TestServer::start(|_, _| {});
    let mut client = server.connect().await;
    client.write_all(b"SET a 1\r\n*2\r\n$3\r\nGET\r\n$1\r\na\r\nPING\r\n").await.unwrap();
    expect(&mut client, b"+OK\r\n$1\r\n1\r\n+PONG\r\n").await;
    client.write_all(b"SET a 2\r\nQUIT\r\nSET a 3\r\n").await.unwrap();
    expect(&mut client, b"+OK\r\n+OK\r\n").await;
    expect_end(&mut client).await;
    let mut client = server.connect().await;
    client.write_all(b"GET a\r\n").await.unwrap();
    expect(&mut client, b"$1\r\n2\r\n").await;
    server.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn nothing_runs_after_a_protocol_error() {
    let server = TestServer::start(|_, _| {});
    let (mut client, connection) = server.serve(b"SET a 1\r\n*1\r\n!bad\r\nSET a 2\r\n");
    expect(&mut client, b"+OK\r\n-ERR Protocol error: expected '$', got '!'\r\n").await;
    expect_end(&mut client).await;
    drop(client);
    within(5, "the connection ends", connection).await.unwrap();
    let mut client = server.connect().await;
    client.write_all(b"GET a\r\n").await.unwrap();
    expect(&mut client, b"$1\r\n1\r\n").await;
    server.stop().await;
}

/// A web page that talks to the port gets nothing, and only what came before its request was run.
#[tokio::test(flavor = "multi_thread")]
async fn http_request_drops_the_connection() {
    let server = TestServer::start(|_, _| {});
    let (mut client, _) = server.serve(b"SET a 1\r\nPOST / HTTP/1.1\r\nSET a 2\r\n");
    expect_end(&mut client).await;
    let mut client = server.connect().await;
    client.write_all(b"GET a\r\n").await.unwrap();
    expect(&mut client, b"$1\r\n1\r\n").await;
    server.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn login_inside_a_pipeline() {
    let server = TestServer::with_password();
    let mut client = server.connect().await;
    client.write_all(b"GET a\r\n").await.unwrap();
    expect(&mut client, b"-NOAUTH Authentication required.\r\n").await;
    let large = set("a", 1 << 20);
    client.write_all(&[b"AUTH pw\r\n".to_vec(), large.clone()].concat()).await.unwrap();
    expect(&mut client, b"+OK\r\n+OK\r\n").await;
    // HELLO answers in the new version, the command before it in the old one.
    client.write_all(b"GET none\r\nHELLO 3\r\nGET none\r\n").await.unwrap();
    expect(&mut client, b"$-1\r\n%7\r\n$6\r\nserver\r\n").await;
    let mut rest = Vec::new();
    while !rest.ends_with(b"*0\r\n_\r\n") {
        rest.push(within(10, "the null of version 3", client.read_u8()).await.unwrap());
    }
    let (mut at_once, _) = server.serve(b"AUTH pw\r\nRESET\r\n*1\r\n$20000\r\n");
    expect(&mut at_once, b"+OK\r\n+RESET\r\n-ERR Protocol error: unauthenticated bulk length\r\n").await;
    expect_end(&mut at_once).await;
    // The last replies arrive although the server does not want the rest of the input.
    client.write_all(&[b"RESET\r\n".to_vec(), large].concat()).await.unwrap();
    expect(&mut client, b"+RESET\r\n-ERR Protocol error: unauthenticated bulk length\r\n").await;
    expect_end(&mut client).await;
    server.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn long_pipeline_before_the_first_read() {
    let server = TestServer::start(|_, _| {});
    let mut client = server.connect_small().await;
    client.write_all(&set("k", 1024)).await.unwrap();
    expect(&mut client, b"+OK\r\n").await;
    let request = b"*2\r\n$3\r\nGET\r\n$1\r\nk\r\n";
    let count = (1 << 20) / request.len();
    within(20, "sending", client.write_all(&request.repeat(count))).await.unwrap();
    let reply = [b"$1024\r\n", &[b'v'; 1024][..], b"\r\n"].concat();
    within(60, "all replies", async {
        for _ in 0..count {
            expect(&mut client, &reply).await;
        }
    })
    .await;
    server.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn client_that_never_reads() {
    let server = TestServer::start(|settings, _| {
        settings.stall_timeout = Duration::from_secs(1);
        settings.max_request_bytes = 1 << 20;
    });
    let mut other = server.connect().await;
    other.write_all(&set("k", 8 << 10)).await.unwrap();
    expect(&mut other, b"+OK\r\n").await;
    for keeps_sending in [false, true] {
        let mut client = server.connect_small().await;
        clients(&mut other, 2).await;
        let start = Instant::now();
        // Far more replies than all socket buffers hold
        client.write_all(&b"GET k\r\n".repeat(4000)).await.unwrap();
        if keeps_sending {
            let sending = async { while client.write_all(b"GET k\r\n").await.is_ok() {
                sleep(Duration::from_millis(1)).await;
            } };
            within(5, "disconnected while sending", sending).await;
        }
        clients(&mut other, 1).await;
        assert!(start.elapsed() >= Duration::from_secs(1), "{:?}", start.elapsed());
        drop(client);
    }
    server.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn requests_in_pieces() {
    let server = TestServer::start(|_, _| {});
    let mut other = server.connect().await;
    let mut client = server.connect().await;
    for part in [&b"*2\r\n$4\r\nPI"[..], b"NG\r\n$2\r\nhi\r\n"] {
        sleep(Duration::from_millis(100)).await;
        client.write_all(part).await.unwrap();
    }
    expect(&mut client, b"$2\r\nhi\r\n").await;
    client.write_all(b"*0\r\n").await.unwrap();
    sleep(Duration::from_millis(100)).await;
    client.write_all(b"PING\r\n").await.unwrap();
    expect(&mut client, b"+PONG\r\n").await;
    client.write_all(b"*2\r\n$4\r\nPI").await.unwrap();
    clients(&mut other, 2).await;
    drop(client);
    clients(&mut other, 1).await;
    server.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn too_many_clients() {
    let server = TestServer::start(|settings, _| settings.max_clients = 2);
    let mut first = server.connect().await;
    let mut second = server.connect().await;
    for client in [&mut first, &mut second] {
        client.write_all(b"PING\r\n").await.unwrap();
        expect(client, b"+PONG\r\n").await;
    }
    let mut third = server.connect().await;
    expect(&mut third, b"-ERR max number of clients reached\r\n").await;
    expect_end(&mut third).await;
    drop(second);
    clients(&mut first, 1).await;
    let mut third = server.connect().await;
    assert!(info(&mut third, "stats").await.contains("rejected_connections:1\r\n"));
    server.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn too_many_clients_for_the_open_files() {
    let dir = tempfile::tempdir().unwrap();
    let mut command = tokio::process::Command::new("/bin/sh");
    // Room for 9 clients next to the reserve of 200 and one journal segment
    command.args(["-c", "ulimit -n 210 && exec \"$0\" \"$@\"", env!("CARGO_BIN_EXE_trove-server")]);
    let program = Program::run(command, dir.path()).await;
    let mut accepted = Vec::new();
    for _ in 0..9 {
        let mut client = program.connect().await;
        client.write_all(b"PING\r\n").await.unwrap();
        expect(&mut client, b"+PONG\r\n").await;
        accepted.push(client);
    }
    let mut refused = program.connect().await;
    expect(&mut refused, b"-ERR max number of clients reached\r\n").await;
    expect_end(&mut refused).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn shutdown_command() {
    let server = TestServer::start(|_, _| {});
    let mut client = server.connect().await;
    client.write_all(b"SET a 1\r\nSHUTDOWN\r\nSET a 2\r\n").await.unwrap();
    expect(&mut client, b"+OK\r\n").await;
    expect_end(&mut client).await;
    drop(client);
    let TestServer { server, dir, .. } = server;
    assert_eq!(within(9, "stop", server.wait()).await, 0);
    let again = TestServer::start_in(dir, |_, _| {});
    let mut client = again.connect().await;
    client.write_all(b"GET a\r\n").await.unwrap();
    expect(&mut client, b"$1\r\n1\r\n").await;
    again.stop().await;
}

#[tokio::test]
async fn a_group_waits_for_its_highest_entry() {
    let dir = tempfile::tempdir().unwrap();
    let journal = Journal::new(JournalConfig { directory: dir.path().to_path_buf(), ..Default::default() }).unwrap();
    let first = journal.append(Batch::new(0, 0)).unwrap();
    let second = journal.append(Batch::new(0, 0)).unwrap();
    for then in [Some(first), None] {
        let mut group = Group::default();
        group.add(Some(second));
        group.add(then);
        assert_eq!(group.wait, Some(second));
    }
    let mut group = Group::default();
    group.add(Some(first));
    group.add(Some(second));
    assert_eq!(group.wait, Some(second));
}

/// The change to a new segment hangs while it holds the locks of the engine and the journal, and
/// more clients than there are workers wait for them.
#[cfg(feature = "faults")]
#[tokio::test(flavor = "multi_thread")]
async fn sigterm_while_a_rotation_hangs() {
    for line in ["create=hold", "sync=hold"] {
        let dir = tempfile::tempdir().unwrap();
        fault(dir.path(), "segment=4096");
        let mut program = Program::start(dir.path()).await;
        let mut client = program.connect().await;
        client.write_all(b"SET a 1\r\n").await.unwrap();
        expect(&mut client, b"+OK\r\n").await;
        fault(dir.path(), line);
        client.write_all(&set("b", 4096)).await.unwrap();
        wait_for_hit(dir.path(), line).await;
        let mut blocked = Vec::new();
        for _ in 0..8 {
            let mut client = program.connect().await;
            client.write_all(b"PING\r\n").await.unwrap();
            blocked.push(client);
        }
        sleep(Duration::from_millis(300)).await;

        let sent = Instant::now();
        program.signal("TERM").await;
        let code = program.exit_code().await;
        assert!(sent.elapsed() > Duration::from_secs(9), "ended after {:?}", sent.elapsed());
        assert_eq!(code, Some(1), "{line}");
    }
}
