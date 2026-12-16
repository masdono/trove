//! What is left after the server was killed or stopped while clients were writing

mod common;

use common::*;
use std::io::Result;
use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpStream;
use tokio::process::Command;
use tokio::task::JoinHandle;
use tokio::time::{sleep, timeout};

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

/// A server with the value `large` of 1 MiB, and a client that has asked for it `count` times. Its
/// reply has begun to arrive. After it, the client has sent one more SET.
async fn large_reply(dir: &Path, count: usize) -> (Program, TcpStream) {
    let program = Program::start(dir).await;
    let mut client = program.connect_with(128 << 10).await;
    client.write_all(&set("large", 1 << 20)).await.unwrap();
    expect(&mut client, b"+OK\r\n").await;
    client.write_all(format!("MGET{}\r\nSET after 1\r\n", " large".repeat(count)).as_bytes()).await.unwrap();
    expect(&mut client, format!("*{count}\r\n").as_bytes()).await;
    (program, client)
}

/// Stops the program, which must end with 0 and well before its limit of 10 seconds. The value of
/// `large_reply` must be there after another start, and the SET behind it must not have been run.
/// Returns how long the stop took.
async fn stop_in_time(mut program: Program, dir: &Path) -> Duration {
    let start = Instant::now();
    program.signal("TERM").await;
    assert_eq!(program.exit_code().await, Some(0));
    let took = start.elapsed();
    assert!(took < Duration::from_millis(9000), "{took:?}");

    let program = Program::start(dir).await;
    let mut client = program.connect().await;
    client.write_all(b"STRLEN large\r\nEXISTS after\r\n").await.unwrap();
    expect(&mut client, b":1048576\r\n:0\r\n").await;
    took
}

/// How long a stop takes while a client does not read. One that is not held up at all needs at most 1 s.
const WITHOUT_READING: std::ops::Range<Duration> = Duration::from_millis(1500)..Duration::from_secs(5);

#[tokio::test(flavor = "multi_thread")]
async fn sigterm_with_a_client_that_does_not_read() {
    let dir = tempfile::tempdir().unwrap();
    let (program, _client) = large_reply(dir.path(), 200).await;
    let took = stop_in_time(program, dir.path()).await;
    assert!(WITHOUT_READING.contains(&took), "{took:?}");
}

#[tokio::test(flavor = "multi_thread")]
async fn sigterm_with_a_client_that_never_logged_in() {
    let dir = tempfile::tempdir().unwrap();
    let (secret, config) = (dir.path().join("secret"), dir.path().join("trove.toml"));
    std::fs::write(&secret, "pw").unwrap();
    std::fs::write(&config, format!("[security]\npassword_file = {secret:?}\n")).unwrap();
    let start = || {
        let mut command = Command::new(env!("CARGO_BIN_EXE_trove-server"));
        command.arg("--config").arg(&config);
        Program::run(command, dir.path())
    };
    let mut program = start().await;
    let mut other = program.connect().await;
    other.write_all(b"AUTH pw\r\nSET a 1\r\n").await.unwrap();
    expect(&mut other, b"+OK\r\n+OK\r\n").await;

    // Once the server takes no more input, it waits for this client to read.
    let mut client = program.connect_with(16 << 10).await;
    let requests = b"X\r\n".repeat(10_000);
    within(30, "the server reads no more", async {
        while let Ok(written) = timeout(Duration::from_secs(1), client.write_all(&requests)).await {
            written.unwrap();
        }
        client.peek(&mut [0]).await.unwrap();
    })
    .await;
    let stop = Instant::now();
    program.signal("TERM").await;
    assert_eq!(program.exit_code().await, Some(0));
    let took = stop.elapsed();
    assert!(WITHOUT_READING.contains(&took), "{took:?}");

    let program = start().await;
    let mut other = program.connect().await;
    other.write_all(b"AUTH pw\r\nGET a\r\n").await.unwrap();
    expect(&mut other, b"+OK\r\n$1\r\n1\r\n").await;
}

/// A client that reads 2.5 MiB per second gets a reply of 10 MiB, for which it needs longer than
/// a client that does not read may take.
#[tokio::test(flavor = "multi_thread")]
async fn sigterm_with_a_client_that_reads_slowly() {
    let dir = tempfile::tempdir().unwrap();
    let (program, mut client) = large_reply(dir.path(), 10).await;
    let reader = tokio::spawn(async move {
        let mut got = Vec::new();
        while let Ok(1..) = (&mut client).take(256 << 10).read_to_end(&mut got).await {
            sleep(Duration::from_millis(100)).await;
        }
        got
    });
    let took = stop_in_time(program, dir.path()).await;
    assert!(took > Duration::from_millis(2500), "{took:?}");
    let got = within(20, "the end of the connection", reader).await.unwrap();
    let value = [b"$1048576\r\n", &vec![b'v'; 1 << 20][..], b"\r\n"].concat();
    assert!(got == value.repeat(10), "{} bytes", got.len());
}

/// Nor can a client that always takes a little, but would need far too long.
#[tokio::test(flavor = "multi_thread")]
async fn sigterm_with_a_client_that_reads_too_slowly() {
    let dir = tempfile::tempdir().unwrap();
    let (program, mut client) = large_reply(dir.path(), 200).await;
    let reader = tokio::spawn(async move {
        let mut part = vec![0; 256 << 10];
        while client.read_exact(&mut part).await.is_ok() {
            sleep(Duration::from_millis(100)).await;
        }
    });
    let took = stop_in_time(program, dir.path()).await;
    assert!(took > Duration::from_secs(6), "{took:?}");
    within(20, "the end of the connection", reader).await.unwrap();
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

/// If a sync ends only after the time for sending is over, the first piece of the replies is still sent.
#[cfg(feature = "faults")]
#[tokio::test(flavor = "multi_thread")]
async fn stop_with_a_slow_sync() {
    let dir = tempfile::tempdir().unwrap();
    let mut program = Program::start(dir.path()).await;
    let mut client = program.connect().await;
    client.write_all(&set("large", 8 << 20)).await.unwrap();
    expect(&mut client, b"+OK\r\n").await;
    fault(dir.path(), "sync=hold");
    client.write_all(b"GETSET large small\r\n").await.unwrap();
    wait_for_hit(dir.path(), "sync=hold").await;
    program.signal("TERM").await;
    sleep(Duration::from_secs(8)).await;
    fault(dir.path(), "");
    expect(&mut client, b"$8388608\r\nvvvv").await;
    let mut rest = Vec::new();
    let _ = within(10, "the end", client.read_to_end(&mut rest)).await;
    assert!(rest.len() < 128 << 10, "{} bytes", rest.len());
    assert_eq!(program.exit_code().await, Some(0));
}
