//! Connections: pipelines, limits while sending, and the end of a connection

use std::future::Future;
use std::time::Duration;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWriteExt, DuplexStream};
use tokio::net::{TcpSocket, TcpStream};
use tokio::time::{sleep, timeout, Instant};
use trove_cli::connection::Group;
use trove_cli::{Server, Settings};
use trove_storage::journal::{Batch, Journal, JournalConfig};

async fn within<T>(seconds: u64, what: &str, future: impl Future<Output = T>) -> T {
    timeout(Duration::from_secs(seconds), future).await.unwrap_or_else(|_| panic!("too slow: {what}"))
}

struct TestServer {
    server: Server,
    _dir: tempfile::TempDir,
}

impl TestServer {
    fn start(change: impl FnOnce(&mut Settings, &std::path::Path)) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let mut settings =
            Settings { bind_address: "127.0.0.1:0".parse().unwrap(), data_directory: dir.path().join("data"), ..Default::default() };
        change(&mut settings, dir.path());
        Self { server: Server::start(settings).unwrap(), _dir: dir }
    }

    fn with_password() -> Self {
        Self::start(|settings, dir| {
            std::fs::write(dir.join("secret"), "pw\n").unwrap();
            settings.password_file = Some(dir.join("secret"));
        })
    }

    async fn connect(&self) -> TcpStream {
        TcpStream::connect(("127.0.0.1", self.server.port)).await.unwrap()
    }

    /// With small buffers on the side of the client
    async fn connect_small(&self) -> TcpStream {
        let socket = TcpSocket::new_v4().unwrap();
        socket.set_recv_buffer_size(16 * 1024).unwrap();
        socket.set_send_buffer_size(16 * 1024).unwrap();
        socket.connect(([127, 0, 0, 1], self.server.port).into()).await.unwrap()
    }

    /// A connection whose first read returns all of `pipeline` for certain
    fn serve(&self, pipeline: &[u8]) -> (DuplexStream, tokio::task::JoinHandle<()>) {
        let (client, theirs) = tokio::io::duplex(1 << 20);
        let (reader, writer) = tokio::io::split(theirs);
        let input = std::io::Cursor::new(pipeline.to_vec()).chain(reader);
        (client, tokio::spawn(self.server.serve(tokio::io::join(input, writer))))
    }

    async fn stop(self) {
        self.server.stop();
        assert_eq!(within(9, "stop", self.server.wait()).await, 0);
    }
}

async fn info(client: &mut TcpStream, section: &str) -> String {
    client.write_all(format!("INFO {section}\r\n").as_bytes()).await.unwrap();
    let mut reply = Vec::new();
    within(5, "INFO", async {
        while !reply.ends_with(b"\r\n\r\n") {
            reply.push(client.read_u8().await.unwrap());
        }
    })
    .await;
    String::from_utf8(reply).unwrap()
}

/// Waits until the server has this many clients, with the one that asks.
async fn clients(asking: &mut TcpStream, count: usize) {
    within(5, "the number of clients", async {
        while !info(asking, "clients").await.contains(&format!("connected_clients:{count}\r\n")) {
            sleep(Duration::from_millis(20)).await;
        }
    })
    .await;
}

async fn expect(stream: &mut (impl AsyncRead + Unpin), expected: &[u8]) {
    let mut got = vec![0; expected.len()];
    within(10, "a reply", stream.read_exact(&mut got)).await.unwrap();
    assert!(got == expected, "{:?}", String::from_utf8_lossy(&got[..got.len().min(200)]));
}

/// Nothing more arrives, and the connection was closed without a reset.
async fn expect_end(stream: &mut (impl AsyncRead + Unpin)) {
    let mut rest = Vec::new();
    within(10, "the end", stream.read_to_end(&mut rest)).await.unwrap();
    assert_eq!(String::from_utf8_lossy(&rest), "");
}

fn set(key: &str, len: usize) -> Vec<u8> {
    [format!("*3\r\n$3\r\nSET\r\n${}\r\n{key}\r\n${len}\r\n", key.len()).into_bytes(), vec![b'v'; len], b"\r\n".to_vec()].concat()
}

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
async fn shutdown_command() {
    let server = TestServer::start(|_, _| {});
    let mut client = server.connect().await;
    client.write_all(b"SET a 1\r\nSHUTDOWN\r\nSET a 2\r\n").await.unwrap();
    expect(&mut client, b"+OK\r\n").await;
    expect_end(&mut client).await;
    drop(client);
    let TestServer { server, _dir: dir } = server;
    assert_eq!(within(9, "stop", server.wait()).await, 0);
    let again = TestServer::start(|settings, _| settings.data_directory = dir.path().join("data"));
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
    use std::process::Stdio;
    use tokio::io::{AsyncBufReadExt, BufReader};
    use tokio::process::Command;

    for fault in ["create=hold", "sync=hold"] {
        let dir = tempfile::tempdir().unwrap();
        let journal = dir.path().join("journal");
        std::fs::create_dir(&journal).unwrap();
        std::fs::write(journal.join("FAULTS"), "segment=4096").unwrap();
        let mut program = Command::new(env!("CARGO_BIN_EXE_trove-server"))
            .args(["--bind", "127.0.0.1:0", "--data-dir", dir.path().to_str().unwrap()])
            .env_clear()
            .env("TOKIO_WORKER_THREADS", "2")
            .stderr(Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .unwrap();
        let mut log = BufReader::new(program.stderr.take().unwrap()).lines();
        let ready = within(10, "the start", async {
            loop {
                let line = log.next_line().await.unwrap().expect("the program ended");
                if let Some((_, address)) = line.split_once("ready on ") {
                    return address.to_string();
                }
            }
        })
        .await;

        let mut client = TcpStream::connect(&ready).await.unwrap();
        client.write_all(b"SET a 1\r\n").await.unwrap();
        expect(&mut client, b"+OK\r\n").await;
        std::fs::write(journal.join("FAULTS.new"), fault).unwrap();
        std::fs::rename(journal.join("FAULTS.new"), journal.join("FAULTS")).unwrap();
        client.write_all(&set("b", 4096)).await.unwrap();
        within(10, "the fault is hit", async {
            while !std::fs::read_to_string(journal.join("FAULTS.hit")).is_ok_and(|hits| hits.contains(fault)) {
                sleep(Duration::from_millis(10)).await;
            }
        })
        .await;
        let mut blocked = Vec::new();
        for _ in 0..8 {
            let mut client = TcpStream::connect(&ready).await.unwrap();
            client.write_all(b"PING\r\n").await.unwrap();
            blocked.push(client);
        }
        sleep(Duration::from_millis(300)).await;

        let pid = program.id().unwrap().to_string();
        let sent = Instant::now();
        assert!(Command::new("kill").args(["-TERM", &pid]).status().await.unwrap().success());
        let code = within(15, "the end of the program", program.wait()).await.unwrap().code();
        assert!(sent.elapsed() > Duration::from_secs(9), "ended after {:?}", sent.elapsed());
        assert_eq!(code, Some(1), "{fault}");
    }
}
