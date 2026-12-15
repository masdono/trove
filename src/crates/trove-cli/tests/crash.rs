//! What is left after the server was killed or stopped while clients were writing

mod common;

use common::*;
use std::io::Result;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{Duration, SystemTime};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpStream;
use tokio::task::JoinHandle;
use tokio::time::sleep;

/// For every key `c<client>:<n>` that was sent: whether its command was confirmed. The client
/// writes n = 0, 4, 8, ... with SET, and the three between them with one MSET.
type Keys = Vec<bool>;

async fn write(mut stream: TcpStream, client: usize, keys: &mut Keys, count: &AtomicUsize) -> Result<()> {
    loop {
        let n = keys.len();
        let (command, end) = if n % 4 == 0 { ("SET", n + 1) } else { ("MSET", n + 3) };
        let pairs: String = (n..end).map(|n| format!(" c{client}:{n} {n}")).collect();
        keys.resize(end, false);
        stream.write_all(format!("{command}{pairs}\r\n").as_bytes()).await?;
        let mut reply = [0; 5];
        stream.read_exact(&mut reply).await?;
        assert_eq!(&reply, b"+OK\r\n");
        keys[n..].fill(true);
        count.fetch_add(1, Ordering::Relaxed);
    }
}

/// Lets one client per element write until its connection ends. Returns once a command was
/// confirmed, with a counter of those.
async fn load(program: &Program, keys: Vec<Keys>) -> (Vec<JoinHandle<Keys>>, Arc<AtomicUsize>) {
    let count = Arc::new(AtomicUsize::new(0));
    let mut writers = Vec::new();
    for (client, mut keys) in keys.into_iter().enumerate() {
        let (stream, count) = (program.connect().await, count.clone());
        writers.push(tokio::spawn(async move {
            // The connection ends with an error or after the last reply.
            let _ = write(stream, client, &mut keys, &count).await;
            keys
        }));
    }
    within(10, "the first confirmed command", async {
        while count.load(Ordering::Relaxed) == 0 {
            sleep(Duration::from_millis(1)).await;
        }
    })
    .await;
    (writers, count)
}

async fn finish(writers: Vec<JoinHandle<Keys>>) -> Vec<Keys> {
    let mut all = Vec::new();
    for writer in writers {
        all.push(within(10, "the end of a connection", writer).await.unwrap());
    }
    all
}

/// Every confirmed key has its value, and every MSET left all of its keys or none.
async fn check(program: &Program, all: &[Keys]) {
    let mut stream = BufReader::new(program.connect().await);
    for (client, keys) in all.iter().enumerate() {
        let names = (0..keys.len()).map(|n| format!("c{client}:{n}"));
        let args: String = names.map(|name| format!("${}\r\n{name}\r\n", name.len())).collect();
        stream.write_all(format!("*{}\r\n$4\r\nMGET\r\n{args}", keys.len() + 1).as_bytes()).await.unwrap();
        let mut found = Vec::new();
        within(30, "MGET", async {
            let mut lines = (&mut stream).lines();
            assert_eq!(lines.next_line().await.unwrap().unwrap(), format!("*{}", keys.len()));
            for n in 0..keys.len() {
                found.push(lines.next_line().await.unwrap().unwrap() != "$-1");
                if found[n] {
                    assert_eq!(lines.next_line().await.unwrap().unwrap(), n.to_string(), "c{client}:{n}");
                }
            }
        })
        .await;
        for (n, confirmed) in keys.iter().enumerate() {
            assert!(found[n] || !confirmed, "c{client}:{n} was confirmed and is gone");
        }
        for (step, found) in found.chunks(4).enumerate().filter(|(_, found)| found.len() > 1) {
            assert!(found[1..].iter().all(|key| *key == found[1]), "half an MSET: c{client}:{}", 4 * step + 1);
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn kill_while_clients_write() {
    let dir = tempfile::tempdir().unwrap();
    let mut all = vec![Keys::new(); 20];
    let mut program = Program::start(dir.path()).await;
    for round in 1..=10 {
        let (writers, count) = load(&program, all).await;
        let pause = 100 + u64::from(SystemTime::UNIX_EPOCH.elapsed().unwrap().subsec_micros()) % 401;
        sleep(Duration::from_millis(pause)).await;
        assert!(writers.iter().all(|writer| !writer.is_finished()), "a connection ended before the signal");
        program.signal("KILL").await;
        assert_eq!(program.exit_code().await, None, "ended by itself");
        all = finish(writers).await;
        println!("round {round}: killed after {pause} ms, {} commands confirmed", count.load(Ordering::Relaxed));
        program = Program::start(dir.path()).await;
        check(&program, &all).await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn signals_while_clients_write() {
    for signal in ["TERM", "INT"] {
        let dir = tempfile::tempdir().unwrap();
        let mut program = Program::start(dir.path()).await;
        let (writers, count) = load(&program, vec![Keys::new(); 20]).await;
        sleep(Duration::from_millis(300)).await;
        assert!(writers.iter().all(|writer| !writer.is_finished()), "a connection ended before the signal");
        program.signal(signal).await;
        assert_eq!(program.exit_code().await, Some(0), "{signal}");
        let all = finish(writers).await;
        println!("{signal}: {} commands confirmed", count.load(Ordering::Relaxed));
        let program = Program::start(dir.path()).await;
        check(&program, &all).await;
    }
}

#[cfg(feature = "faults")]
#[tokio::test(flavor = "multi_thread")]
async fn sigterm_while_a_sync_hangs() {
    let dir = tempfile::tempdir().unwrap();
    let mut program = Program::start(dir.path()).await;
    let mut client = program.connect().await;
    client.write_all(b"SET a 1\r\n").await.unwrap();
    expect(&mut client, b"+OK\r\n").await;
    fault(dir.path(), "sync=hold");
    client.write_all(b"SET b 1\r\n").await.unwrap();
    wait_for_hit(dir.path(), "sync=hold").await;
    program.signal("TERM").await;
    assert_eq!(program.exit_code().await, Some(1));
    expect_end(&mut client).await;

    fault(dir.path(), "");
    let program = Program::start(dir.path()).await;
    let mut client = program.connect().await;
    client.write_all(b"GET a\r\n").await.unwrap();
    expect(&mut client, b"$1\r\n1\r\n").await;
}

/// At the stop, every command that was run gets its reply, and one that still waits in the input is not run.
#[cfg(feature = "faults")]
#[tokio::test(flavor = "multi_thread")]
async fn stop_between_the_commands_of_a_pipeline() {
    let server = TestServer::start(|_, _| {});
    let mut client = server.connect().await;
    client.write_all(&set("large", 64 << 10)).await.unwrap();
    expect(&mut client, b"+OK\r\n").await;
    drop(client);

    fault(&server.data(), "sync=hold");
    let (mut client, _) = server.serve(b"SET a 1\r\nGET large\r\nSET b 1\r\n");
    wait_for_hit(&server.data(), "sync=hold").await;
    server.waiting(1).await;
    server.server.stop();
    expect_nothing(&mut client).await;
    fault(&server.data(), "");
    expect(&mut client, &[b"+OK\r\n$65536\r\n", &[b'v'; 64 << 10][..], b"\r\n"].concat()).await;
    expect_end(&mut client).await;
    let (code, dir) = server.end().await;
    assert_eq!(code, 0);

    let again = TestServer::start_in(dir, |_, _| {});
    let mut client = again.connect().await;
    client.write_all(b"MGET a b\r\n").await.unwrap();
    expect(&mut client, b"*2\r\n$1\r\n1\r\n$-1\r\n").await;
    again.stop().await;
}
