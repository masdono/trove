//! The program `trove-cli`

mod common;

use common::{within, TestServer};
use std::ffi::{OsStr, OsString};
use std::os::fd::{FromRawFd, OwnedFd};
use std::os::unix::ffi::OsStringExt;
use std::process::Stdio;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpSocket};
use tokio::process::Command;

struct Output {
    code: Option<i32>,
    out: Vec<u8>,
    err: String,
}

fn command(port: u16, args: &[&str]) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_trove-cli"));
    command.env_clear().args(["-p", &port.to_string()]).args(args).kill_on_drop(true);
    command
}

async fn finish(mut command: Command, input: &[u8]) -> Output {
    let mut child = command.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().unwrap();
    let mut stdin = child.stdin.take().unwrap();
    let input = input.to_vec();
    // The program may end before it has read everything.
    tokio::spawn(async move { stdin.write_all(&input).await });
    let output = within(20, "trove-cli", child.wait_with_output()).await.unwrap();
    Output { code: output.status.code(), out: output.stdout, err: String::from_utf8(output.stderr).unwrap() }
}

/// Runs one command and returns the exit code and what it printed.
async fn run(server: &TestServer, args: &[&str]) -> (i32, String) {
    let output = finish(command(server.server.port, args), b"").await;
    assert_eq!(output.err, "", "{args:?}");
    (output.code.unwrap(), String::from_utf8(output.out).unwrap())
}

async fn lines(server: &TestServer, input: &[u8]) -> (i32, Vec<u8>) {
    let output = finish(command(server.server.port, &[]), input).await;
    assert_eq!(output.err, "");
    (output.code.unwrap(), output.out)
}

/// A server that answers its only client with `pieces` and then closes the connection
async fn answering(pieces: Vec<&'static [u8]>) -> u16 {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move {
        let (mut stream, _) = listener.accept().await.unwrap();
        stream.set_nodelay(true).unwrap();
        assert_ne!(stream.read(&mut [0; 1024]).await.unwrap(), 0); // The whole request, sent in one piece
        for piece in pieces {
            stream.write_all(piece).await.unwrap();
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
    });
    port
}

#[tokio::test(flavor = "multi_thread")]
async fn prints_replies_as_they_are_without_a_terminal() {
    let server = TestServer::start(|_, _| {});
    for (args, code, out) in [
        (&["ping"][..], 0, "PONG\n"),
        (&["SET", "k", "a \"b\"\tc"], 0, "OK\n"),
        (&["GET", "k"], 0, "a \"b\"\tc\n"),
        (&["GET", "missing"], 0, "\n"),
        (&["INCR", "n"], 0, "1\n"),
        (&["MGET", "n", "missing", "n"], 0, "1\n\n1\n"),
        (&["KEYS", "nothing"], 0, "\n"),
        (&["SET", "-3", "--help"], 0, "OK\n"),
        (&["GET", "-3"], 0, "--help\n"),
        (&["--", "echo", "--"], 0, "--\n"),
        (&["echo", ""], 0, "\n"),
        (&["GET"], 1, "ERR wrong number of arguments for 'get' command\n\n"),
        (&["quit"], 0, "OK\n"),
        (&["shutdown", "abort"], 1, "ERR No shutdown in progress.\n\n"),
    ] {
        assert_eq!(run(&server, args).await, (code, out.into()), "{args:?}");
    }
    let (code, info) = run(&server, &["info", "clients"]).await;
    assert!(code == 0 && info.starts_with("# Clients\r\n") && info.ends_with("\r\n"), "{info:?}");

    let mut binary = command(server.server.port, &["SET", "binary"]);
    binary.arg(OsString::from_vec(b"\xff\n".to_vec()));
    assert_eq!(finish(binary, b"").await.out, b"OK\n");
    assert_eq!(finish(command(server.server.port, &["GET", "binary"]), b"").await.out, b"\xff\n\n");
    server.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn options() {
    let server = TestServer::start(|_, _| {});
    assert_eq!(run(&server, &["-n", "3", "set", "a", "1"]).await, (0, "OK\n".into()));
    assert_eq!(run(&server, &["get", "a"]).await, (0, "\n".into()));
    assert_eq!(run(&server, &["-3n9", "-n3", "-h", "localhost", "get", "a"]).await, (0, "1\n".into()));
    let (code, hello) = run(&server, &["-3", "hello"]).await;
    assert!(code == 0 && hello.contains("\nproto 3\n"), "{hello}");
    let elsewhere = TestServer::start(|settings, _| settings.bind_address = "127.0.0.2:0".parse().unwrap());
    assert_eq!(run(&elsewhere, &["-h", "127.0.0.2", "echo", "-h"]).await, (0, "-h\n".into()));
    elsewhere.stop().await;

    // A command must not run in another database than the one that was asked for.
    let output = finish(command(server.server.port, &["-n", "16", "set", "wrong", "1"]), b"").await;
    assert_eq!((output.code, output.out), (Some(1), vec![]));
    assert!(output.err.contains("DB index is out of range"), "{}", output.err);
    assert_eq!(run(&server, &["exists", "wrong"]).await, (0, "0\n".into()));
    server.stop().await;
}

#[tokio::test]
async fn wrong_options_are_not_repeated() {
    // `-a` and `-p` are what other clients use for a password.
    for args in [&["-a", "hunter2", "ping"][..], &["-ahunter2"], &["-phunter2"], &["--pass=hunter2"], &["--hunter2"], &["-3=hunter2"], &["-n", "hunter2"], &["-p"]] {
        let mut command = Command::new(env!("CARGO_BIN_EXE_trove-cli"));
        command.env_clear().args(args);
        let output = finish(command, b"").await;
        assert_eq!((output.code, output.out), (Some(1), vec![]), "{args:?}");
        assert!(!output.err.contains("hunter2") && output.err.contains("--help"), "{args:?}: {}", output.err);
    }
}

#[tokio::test]
async fn help_names_the_safe_ways() {
    let output = finish(command(1, &["--help"]), b"").await;
    let help = String::from_utf8(output.out).unwrap();
    assert_eq!(output.code, Some(0));
    for text in ["-h <host>", "TROVE_CLI_PASSWORD", "--password-file", "stdin", "typed at a terminal"] {
        assert!(help.contains(text), "{text}: {help}");
    }
    let mut with_password = command(1, &["--help"]);
    with_password.env("TROVE_CLI_PASSWORD", "hunter2");
    assert_eq!(finish(with_password, b"").await.out, help.as_bytes());
}

#[tokio::test(flavor = "multi_thread")]
async fn commands_from_stdin() {
    let server = TestServer::start(|_, _| {});
    let (code, out) = lines(&server, b"set a \"x\\x00 y\"\n\n  \t\r\nget a\r\nset b 'it\\'s'\nget b\necho last").await;
    assert_eq!((code, out), (0, b"OK\nx\0 y\nOK\nit's\nlast\n".to_vec()));
    // What follows an error still runs, but the exit code tells of it.
    assert_eq!(lines(&server, b"get\necho 1\n").await, (1, b"ERR wrong number of arguments for 'get' command\n\n1\n".to_vec()));
    assert_eq!(lines(&server, b"get \"a\necho 'a'b\necho 1\n").await, (1, b"Invalid argument(s)\nInvalid argument(s)\n1\n".to_vec()));
    assert_eq!(lines(&server, b"echo 1\nQUIT\necho 2\n").await, (0, b"1\n".to_vec()));
    assert_eq!(lines(&server, b"").await, (0, vec![]));
    let (code, out) = lines(&server, b"mset a 1 b 2\nhello 3\nmget a none b\nget none\ncommand info get\n").await;
    let out = String::from_utf8(out).unwrap();
    assert!(code == 0 && out.contains("\nproto 3\n") && out.contains("\n1\n\n2\n\nget\n2\n"), "{out}");

    let long = "v".repeat(3 << 20);
    let (code, out) = lines(&server, format!("set long {long}\nget long\n").as_bytes()).await;
    assert!(code == 0 && out == format!("OK\n{long}\n").as_bytes());
    server.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn passwords() {
    let secret = b"a\0\xff b";
    let server = TestServer::start(|settings, dir| {
        std::fs::write(dir.join("secret"), [&secret[..], b"\n"].concat()).unwrap();
        settings.password_file = Some(dir.join("secret"));
    });
    let port = server.server.port;
    let file = server.dir.path().join("secret");
    let file = file.to_str().unwrap();
    assert_eq!(run(&server, &["--password-file", file, "ping"]).await, (0, "PONG\n".into()));
    assert_eq!(run(&server, &[&format!("--password-file={file}"), "-3", "-n", "1", "ping"]).await, (0, "PONG\n".into()));
    assert_eq!(run(&server, &["ping"]).await, (1, "NOAUTH Authentication required.\n\n".into()));
    assert_eq!(lines(&server, b"auth \"a\\x00\\xff b\"\nping\n").await, (0, b"OK\nPONG\n".to_vec()));
    let (code, out) = lines(&server, b"hello 3 auth default \"a\\x00\\xff b\"\nping\n").await;
    assert!(code == 0 && out.ends_with(b"\nPONG\n"));

    // The file was asked for by name, so it comes before the variable.
    let mut both = command(port, &["--password-file", file, "ping"]);
    both.env("TROVE_CLI_PASSWORD", "wrong");
    assert_eq!(finish(both, b"").await.out, b"PONG\n");
    let mut wrong = command(port, &["ping"]);
    wrong.env("TROVE_CLI_PASSWORD", "hunter2");
    let output = finish(wrong, b"").await;
    assert_eq!((output.code, output.out), (Some(1), vec![]));
    assert!(output.err.contains("WRONGPASS") && !output.err.contains("hunter2"), "{}", output.err);
    let missing = format!("{file}.none");
    let output = finish(command(port, &["--password-file", &missing, "ping"]), b"").await;
    assert!(output.code == Some(1) && output.err.contains(&missing), "{}", output.err);
    server.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn password_from_the_environment() {
    let server = TestServer::start(|settings, dir| {
        std::fs::write(dir.join("secret"), b"a\xff").unwrap();
        settings.password_file = Some(dir.join("secret"));
    });
    let mut ping = command(server.server.port, &["ping"]);
    ping.env("TROVE_CLI_PASSWORD", OsString::from_vec(b"a\xff".to_vec()));
    assert_eq!(finish(ping, b"").await.out, b"PONG\n");
    server.stop().await;

    // An empty variable is how Compose passes one that is not set.
    let server = TestServer::start(|_, _| {});
    let mut ping = command(server.server.port, &["ping"]);
    ping.env("TROVE_CLI_PASSWORD", "");
    assert_eq!(finish(ping, b"").await.out, b"PONG\n");
    server.stop().await;
}

#[tokio::test]
async fn refuses_passwords_as_arguments() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let odd = OsString::from_vec(b"hunter2\xff".to_vec());
    let cases: [&[&OsStr]; 14] = [
        &["auth".as_ref(), "hunter2".as_ref()],
        &["AuTh".as_ref(), "default".as_ref(), "hunter2".as_ref()],
        &["auth".as_ref(), "--hunter2".as_ref()],
        &["auth".as_ref(), "auth".as_ref(), "hunter2".as_ref()],
        &["auth".as_ref(), "--help".as_ref(), "hunter2".as_ref()],
        &["auth".as_ref(), &odd],
        &["auth hunter2".as_ref()],
        &["-3n".as_ref(), "1".as_ref(), "auth".as_ref(), "hunter2".as_ref()],
        &["-h".as_ref(), "localhost".as_ref(), "--".as_ref(), "auth".as_ref(), "hunter2".as_ref()],
        &["--nope".as_ref(), "auth".as_ref(), "hunter2".as_ref()],
        &["hello".as_ref(), "3".as_ref(), "auth".as_ref(), "default".as_ref(), "hunter2".as_ref()],
        &["HELLO".as_ref(), "3".as_ref(), "SETNAME".as_ref(), "a".as_ref(), "Auth".as_ref(), "default".as_ref(), &odd],
        &["hello".as_ref(), "3".as_ref(), "auth".as_ref(), "a".as_ref(), "b".as_ref(), "auth".as_ref(), "a".as_ref(), "--hunter2".as_ref()],
        &["hello 3 auth default hunter2".as_ref()],
    ];
    for args in cases {
        let mut command = command(port, &[]);
        command.args(args);
        let output = finish(command, b"").await;
        assert_eq!((output.code, output.out), (Some(1), vec![]), "{args:?}");
        assert!(!output.err.contains("hunter2") && output.err.contains("--password-file"), "{args:?}: {}", output.err);
    }
    let connected = tokio::time::timeout(std::time::Duration::from_millis(100), listener.accept()).await;
    assert!(connected.is_err(), "it connected");
}

/// The words are refused only where they are a command.
#[tokio::test(flavor = "multi_thread")]
async fn auth_may_be_a_key() {
    let server = TestServer::start(|_, _| {});
    assert_eq!(run(&server, &["set", "auth", "hello"]).await, (0, "OK\n".into()));
    assert_eq!(run(&server, &["get", "auth"]).await, (0, "hello\n".into()));
    server.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn shutdown_ends_well() {
    let server = TestServer::start(|_, _| {});
    assert_eq!(run(&server, &["shutdown"]).await, (0, String::new()));
    assert_eq!(server.end().await.0, 0);
    // But nothing can run after it.
    let server = TestServer::start(|_, _| {});
    let output = finish(command(server.server.port, &[]), b"ShutDown NoSave\nping\n").await;
    assert_eq!((output.code, output.out), (Some(1), vec![]));
    assert_eq!(server.end().await.0, 0);

    // Also if the server still takes bytes and the next command is another SHUTDOWN.
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let client = tokio::spawn(async move { finish(command(port, &[]), b"shutdown\nshutdown abort\n").await });
    within(20, "both commands", async {
        let (mut stream, _) = listener.accept().await.unwrap();
        assert_ne!(stream.read(&mut [0; 1024]).await.unwrap(), 0);
        stream.shutdown().await.unwrap();
        assert_eq!(stream.read(&mut [0; 1024]).await.unwrap(), 0, "it sent more");
    })
    .await;
    let output = client.await.unwrap();
    assert_eq!((output.code, output.out), (Some(1), vec![]));
}

#[tokio::test(flavor = "multi_thread")]
async fn connections_that_fail() {
    // Bound, so that nobody else gets the port, but without listening
    let taken = TcpSocket::new_v4().unwrap();
    taken.bind("127.0.0.1:0".parse().unwrap()).unwrap();
    let port = taken.local_addr().unwrap().port();
    let output = finish(command(port, &["ping"]), b"").await;
    assert_eq!((output.code, output.out), (Some(1), vec![]));
    assert!(output.err.contains(&format!("127.0.0.1:{port}")), "{}", output.err);

    for pieces in [vec![], vec![&b"$5\r\nab"[..]], vec![&b"HTTP/1.1\r\n"[..]]] {
        let output = finish(command(answering(pieces).await, &["ping"]), b"").await;
        assert_eq!((output.code, output.out), (Some(1), vec![]));
        assert!(!output.err.is_empty());
    }
    let pieces = vec![&b"*"[..], b"2\r", b"\n$3\r\na\r", b"\n\r\n", b":", b"7\r\n"];
    let output = finish(command(answering(pieces).await, &["ping"]), b"").await;
    assert_eq!((output.code, output.out), (Some(0), b"a\r\n\n7\n".to_vec()));
    // A strange reply to SELECT is no success, and neither is silence after SHUTDOWN ABORT.
    let output = finish(command(answering(vec![b"+PONG\r\n", b"+PONG\r\n"]).await, &["-n", "1", "ping"]), b"").await;
    assert_eq!((output.code, output.out), (Some(1), vec![]));
    let output = finish(command(answering(vec![]).await, &["shutdown", "Abort"]), b"").await;
    assert_eq!((output.code, output.out), (Some(1), vec![]));
    // Neither of these two is the reply.
    let pieces = vec![&b">1\r\n+news\r\n|1\r\n+a\r\n+b\r\n"[..], b"+PONG\r\n"];
    let output = finish(command(answering(pieces).await, &["ping"]), b"").await;
    assert_eq!((output.code, output.out), (Some(0), b"PONG\n".to_vec()));
}

/// The first is what a server says that has no AUTH: long arguments come back cut off.
#[tokio::test(flavor = "multi_thread")]
async fn never_shows_a_password_in_the_reply_to_a_login() {
    for error in [
        &b"-ERR Unknown command 'AUTH', with args beginning with: 'hunt\r\n"[..],
        b"-ERR no hunter2\r\n",
        b"!14\r\nERR no hunter2\r\n",
        b":hunter2\r\n",
        b"+hunter2\r\n",
        b"$7\r\nhunter2\r\n",
        b"$-1\r\n",
    ] {
        let mut ping = command(answering(vec![error]).await, &["ping"]);
        ping.env("TROVE_CLI_PASSWORD", "hunter2");
        let output = finish(ping, b"").await;
        assert_eq!((output.code, output.out), (Some(1), vec![]));
        assert!(!output.err.is_empty() && !output.err.contains("hunt"), "{}", output.err);

        for line in [&b"auth hunter2\n"[..], b"hello 3 auth default hunter2\n"] {
            let output = finish(command(answering(vec![error]).await, &[]), line).await;
            let out = String::from_utf8(output.out).unwrap() + &output.err;
            assert!(output.code == Some(1) && out.contains("not ") && !out.contains("hunt"), "{out}");
        }
    }

    // Replies that only look like a known one
    let wrong = "WRONGPASS invalid username-password pair or user is disabled.\n\n";
    let hidden = "ERR the reply of the server is not shown, because it may repeat the password\n\n";
    for (line, reply, code, shown) in [
        ("auth hunter2\n", &b"-WRONGPASS hunter2\r\n"[..], 1, wrong),
        ("hello 3 auth default hunter2\n", b"-WRONGPASS invalid username-password pair or user is disabled. hunter2\r\n", 1, wrong),
        ("auth hunter2\n", b"-ERR max number of clients reached\r\n", 1, "ERR max number of clients reached\n\n"),
        ("auth hunter2\n", b"-ERR max number of clients reached hunter2\r\n", 1, hidden),
        ("hello 4 auth default hunter2\n", b"-NOPROTO unsupported protocol version\r\n", 1, "NOPROTO unsupported protocol version\n\n"),
        ("hello 4 auth default hunter2\n", b"-NOPROTO hunter2\r\n", 1, hidden),
        ("hello 3 auth default hunter2\n", b"%1\r\n+server\r\n+hunter2\r\n", 0, "OK\n"),
        ("hello 2 auth default hunter2\n", b"*2\r\n+server\r\n+hunter2\r\n", 0, "OK\n"),
    ] {
        let output = finish(command(answering(vec![reply]).await, &[]), line.as_bytes()).await;
        assert_eq!((output.code, String::from_utf8(output.out).unwrap(), output.err), (Some(code), shown.into(), String::new()), "{line}");
    }
    // A list is no success of AUTH.
    let mut ping = command(answering(vec![b"*0\r\n", b"+PONG\r\n"]).await, &["ping"]);
    ping.env("TROVE_CLI_PASSWORD", "hunter2");
    let output = finish(ping, b"").await;
    assert_eq!((output.code, output.out), (Some(1), vec![]));
    let mut ping = command(answering(vec![b"-WRONGPASS hunter2\r\n"]).await, &["ping"]);
    ping.env("TROVE_CLI_PASSWORD", "hunter2");
    let output = finish(ping, b"").await;
    assert!(output.code == Some(1) && output.err.contains("WRONGPASS invalid") && !output.err.contains("hunt"), "{}", output.err);
}

/// What follows is meant for the other database.
#[tokio::test(flavor = "multi_thread")]
async fn a_failed_select_stops_unless_it_was_typed() {
    let server = TestServer::start(|_, _| {});
    for line in ["select 99", "SELECT 99", "\"SeLect\" 99", "'select' x", "select"] {
        let (code, out) = lines(&server, format!("{line}\nset wrong 1\n").as_bytes()).await;
        assert!(code == 1 && out.starts_with(b"ERR ") && !out.ends_with(b"OK\n"), "{line}: {}", out.escape_ascii());
        assert_eq!(run(&server, &["exists", "wrong"]).await, (0, "0\n".into()), "{line}");
    }
    assert_eq!(lines(&server, b"select 1\nset right 1\nselect 0\nexists right\n").await, (0, b"OK\nOK\nOK\n0\n".to_vec()));
    let (code, out) = lines(&server, b"auth x\nhello 9\nhello 3 auth a b\nget\necho on\n").await;
    assert!(code == 1 && out.ends_with(b"\non\n"), "{}", out.escape_ascii());

    let (mut ours, mut theirs) = (0, 0);
    // SAFETY: both point to an integer, and the other three may be null.
    let opened = unsafe { libc::openpty(&mut ours, &mut theirs, std::ptr::null_mut(), std::ptr::null(), std::ptr::null()) };
    assert_eq!(opened, 0);
    // SAFETY: openpty has just opened them, and nobody else has them.
    let (ours, theirs) = unsafe { (std::fs::File::from_raw_fd(ours), OwnedFd::from_raw_fd(theirs)) };
    std::io::Write::write_all(&mut &ours, b"select 99\necho on\n\x04").unwrap();
    let child = command(server.server.port, &[]).stdin(theirs).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().unwrap();
    let output = within(20, "trove-cli at a terminal", child.wait_with_output()).await.unwrap();
    assert_eq!((output.status.code(), output.stdout, output.stderr), (Some(1), b"ERR DB index is out of range\n\non\n".to_vec(), vec![]));
    server.stop().await;
}

/// The password may be a word of the usual error.
#[tokio::test(flavor = "multi_thread")]
async fn shows_the_usual_login_errors() {
    let server = TestServer::start(|settings, dir| {
        std::fs::write(dir.join("secret"), "right").unwrap();
        settings.password_file = Some(dir.join("secret"));
    });
    let wrong = b"WRONGPASS invalid username-password pair or user is disabled.\n\n";
    for line in [&b"auth user\n"[..], b"auth user x\n", b"hello 3 auth default pair\n"] {
        assert_eq!(lines(&server, line).await, (1, wrong.to_vec()));
    }
    server.stop().await;
    let server = TestServer::start(|_, _| {});
    let (code, out) = lines(&server, b"auth password\n").await;
    assert!(code == 1 && out.starts_with(b"ERR AUTH <password> called without any password configured"), "{}", out.escape_ascii());
    server.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn closed_stdout_ends_it_quietly() {
    let server = TestServer::start(|_, _| {});
    // Not a pipe: a program that another test is starting may hold a copy of the end that is dropped.
    let (ours, theirs) = std::os::unix::net::UnixStream::pair().unwrap();
    ours.shutdown(std::net::Shutdown::Both).unwrap();
    let mut child = command(server.server.port, &[]);
    let mut child = child.stdin(Stdio::piped()).stdout(OwnedFd::from(theirs)).stderr(Stdio::piped()).spawn().unwrap();
    let mut stdin = child.stdin.take().unwrap();
    stdin.write_all(b"ping\n").await.unwrap();
    // It ends although its input stays open.
    let output = within(10, "the end", child.wait_with_output()).await.unwrap();
    assert_eq!((output.status.code(), output.stderr), (Some(1), vec![]));
    drop(stdin);
    server.stop().await;
}
