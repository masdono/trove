//! The engine without a network: checks, commands, expiry, and what it does when the journal fails.

use bytes::{Bytes, BytesMut};
use sha2::{Digest, Sha256};
use std::collections::{BTreeSet, VecDeque};
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{mpsc, Arc, OnceLock};
use std::time::Duration;
use trove_core::engine::{After, Clock, Engine, EngineConfig, Outcome};
use trove_core::session::Session;
use trove_protocol::{Reply, ReplyWriter, RespVersion};
use trove_storage::keyspace::Database;
use trove_storage::{Journal, JournalConfig, Keyspace};

const NOW: u64 = 1_000_000;

struct Server {
    engine: Arc<Engine>,
    databases: Vec<Arc<Database>>,
    now: Arc<AtomicU64>,
    dir: tempfile::TempDir,
}

/// Before the journal is dropped, which waits for an operation that a test holds
impl Drop for Server {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(self.dir.path().join("FAULTS"));
    }
}

fn config(password: Option<&str>) -> EngineConfig {
    EngineConfig {
        password_sha256: password.map(|p| Sha256::digest(p).into()),
        max_memory: 0,
        max_clients: 100,
        port: 6379,
        config_file: String::new(),
        max_value: 512 << 20,
    }
}

fn keyspace(dir: &Path) -> Keyspace {
    let journal = Journal::new(JournalConfig { directory: dir.to_path_buf(), ..Default::default() }).unwrap();
    Keyspace::new(Default::default(), Arc::new(journal)).unwrap()
}

fn copy_files(from: &Path, to: &Path) {
    for entry in std::fs::read_dir(from).unwrap() {
        let entry = entry.unwrap();
        std::fs::copy(entry.path(), to.join(entry.file_name())).unwrap();
    }
}

fn server_with(config: EngineConfig) -> Server {
    server_in(tempfile::tempdir().unwrap(), config)
}

/// With the data of this journal folder
fn server_in(dir: tempfile::TempDir, config: EngineConfig) -> Server {
    let now = Arc::new(AtomicU64::new(NOW));
    let time = now.clone();
    let keyspace = keyspace(dir.path());
    let databases = (0..16).map(|i| keyspace.database(i).unwrap()).collect();
    let clock: Clock = Arc::new(move || time.load(Ordering::SeqCst));
    Server {
        engine: Arc::new(Engine::new(keyspace, config, clock)),
        databases,
        now,
        dir,
    }
}

fn server() -> Server {
    server_with(config(None))
}

fn run(engine: &Engine, session: &mut Session, line: &str) -> Outcome {
    let args: Vec<Bytes> = line.split(' ').map(|a| Bytes::copy_from_slice(a.as_bytes())).collect();
    engine.execute(session, &args, None)
}

fn encode(reply: Reply, version: RespVersion) -> String {
    let mut out = BytesMut::new();
    assert!(ReplyWriter::new(reply, version).fill(&mut out, usize::MAX));
    String::from_utf8(out.to_vec()).unwrap()
}

/// The reply in RESP2
fn ask(engine: &Engine, session: &mut Session, line: &str) -> String {
    encode(run(engine, session, line).reply.expect(line), RespVersion::V2)
}

fn bulk(text: &str) -> String {
    format!("${}\r\n{text}\r\n", text.len())
}

#[track_caller]
fn check(engine: &Engine, session: &mut Session, cases: &[(&str, &str)]) {
    for (line, expected) in cases {
        assert_eq!(ask(engine, session, line), format!("{expected}\r\n"), "{line}");
    }
}

const NOAUTH: &str = "-NOAUTH Authentication required.";
const SYNTAX: &str = "-ERR syntax error";
const NOT_A_NUMBER: &str = "-ERR value is not an integer or out of range";
const WRONGPASS: &str = "-WRONGPASS invalid username-password pair or user is disabled.";
const HELLO_NOAUTH: &str = "-NOAUTH HELLO must be called with the client already authenticated, otherwise the HELLO <proto> AUTH <user> <pass> option can be used to authenticate the client and select the RESP protocol version at the same time";
const BAD_NAME: &str = "-ERR Client names cannot contain spaces, newlines or special characters.";

#[tokio::test]
async fn unknown_commands_and_argument_counts() {
    let s = server();
    let c = &mut s.engine.connect();
    check(&s.engine, c, &[
        ("NOPE", "-ERR unknown command 'NOPE', with args beginning with: "),
        ("NOPE a b", "-ERR unknown command 'NOPE', with args beginning with: 'a' 'b' "),
        ("no\0pe a\0b c", "-ERR unknown command 'no', with args beginning with: 'a' 'c' "),
        ("NOPE a\r\nb", "-ERR unknown command 'NOPE', with args beginning with: 'a  b' "),
        ("ACL WHOAMI", "-ERR unknown command 'ACL', with args beginning with: 'WHOAMI' "),
        ("cLient no\0pe", "-ERR unknown subcommand 'no'. Try CLIENT HELP."),
        ("CLIENT LIST", "-ERR unknown subcommand 'LIST'. Try CLIENT HELP."),
        ("CLIENT", "-ERR wrong number of arguments for 'client' command"),
        ("client ID x", "-ERR wrong number of arguments for 'client|id' command"),
        ("GET a b", "-ERR wrong number of arguments for 'get' command"),
        ("MSET a 1 b", "-ERR wrong number of arguments for 'mset' command"),
        ("PING a b", "-ERR wrong number of arguments for 'ping' command"),
    ]);
    let (long, y) = ("x".repeat(200), "y".repeat(120));
    let expected = format!("-ERR unknown command '{}', with args beginning with: '{y}' 'abcde' ", "x".repeat(128));
    check(&s.engine, c, &[(&format!("{long} {y} abcdefgh zz"), &expected)]);
}

#[tokio::test]
async fn connection_commands() {
    let s = server();
    let c = &mut s.engine.connect();
    check(&s.engine, c, &[
        ("PING", "+PONG"),
        ("PING a", "$1\r\na"),
        ("ECHO hi", "$2\r\nhi"),
        ("AUTH x", "-ERR AUTH <password> called without any password configured for the default user. Are you sure your configuration is correct?"),
        ("AUTH default x", "+OK"),
        ("AUTH bob x", WRONGPASS),
        ("AUTH a b c", SYNTAX),
        ("SELECT x", NOT_A_NUMBER),
        ("SELECT 01", NOT_A_NUMBER),
        ("SELECT 99999999999", "-ERR value is out of range, value must between -2147483648 and 2147483647"),
        ("SELECT 16", "-ERR DB index is out of range"),
        ("SELECT -1", "-ERR DB index is out of range"),
        ("SET k zero", "+OK"),
        ("SELECT 15", "+OK"),
        ("GET k", "$-1"),
        ("SELECT 0", "+OK"),
        ("GET k", "$4\r\nzero"),
        ("CLIENT GETNAME", "$-1"),
        ("CLIENT SETNAME ok", "+OK"),
        ("CLIENT SETNAME a\nb", BAD_NAME),
        ("CLIENT SETNAME \u{e9}", BAD_NAME),
        ("CLIENT GETNAME", "$2\r\nok"),
        ("CLIENT SETNAME a\0\tb", "+OK"), // only checked up to the zero byte, but kept whole
        ("CLIENT GETNAME", "$4\r\na\0\tb"),
        ("CLIENT SETINFO lib-ver 1\0\n", "+OK"),
        ("CLIENT SETNAME ", "+OK"),
        ("CLIENT GETNAME", "$-1"),
        ("CLIENT SETINFO x y", "-ERR Unrecognized option 'x'"),
        ("CLIENT SETINFO LIB-NAME a\tb", "-ERR LIB-NAME cannot contain spaces, newlines or special characters."),
        ("CLIENT SETINFO lib-ver ", "+OK"),
        ("HELLO x", "-ERR Protocol version is not an integer or out of range"),
        ("HELLO 4", "-NOPROTO unsupported protocol version"),
        ("HELLO 2 AUTH a", "-ERR Syntax error in HELLO option 'AUTH'"),
        ("HELLO 2 foo", "-ERR Syntax error in HELLO option 'foo'"),
        ("HELLO 3 SETNAME a\nb", BAD_NAME),
        ("HELLO 3 SETNAME n1 AUTH bob x", WRONGPASS),
        ("CLIENT GETNAME", "$-1"),
    ]);
    assert_eq!(run(&s.engine, c, "PING").version, RespVersion::V2, "a refused HELLO changes nothing");

    let id = ask(&s.engine, c, "CLIENT ID");
    let hello = |proto: &str| format!("server|redis|version|7.2.17|proto|:{proto}|id|{id}|mode|standalone|role|master|modules|*0")
        .split('|').map(|part| if part.starts_with([':', '*']) { format!("{}\r\n", part.trim_end()) } else { bulk(part) }).collect::<String>();
    let outcome = run(&s.engine, c, "HELLO 3 AUTH default any SETNAME n2");
    assert_eq!(outcome.version, RespVersion::V3, "its own reply is in the new version already");
    assert_eq!(encode(outcome.reply.unwrap(), RespVersion::V3), format!("%7\r\n{}", hello("3")));
    assert_eq!(ask(&s.engine, c, "CLIENT GETNAME"), bulk("n2"));
    assert_eq!(ask(&s.engine, c, "HELLO 2"), format!("*14\r\n{}", hello("2")));

    let other = &mut s.engine.connect();
    assert_ne!(ask(&s.engine, other, "CLIENT ID"), id);
    let quit = run(&s.engine, c, "QUIT now");
    assert_eq!((quit.reply, quit.after), (Some(Reply::Status("OK")), After::Close));
}

#[tokio::test]
async fn login() {
    let s = server_with(config(Some("made-up")));
    let c = &mut s.engine.connect();
    assert!(!c.logged_in());
    check(&s.engine, c, &[
        ("PING", NOAUTH),
        ("CLIENT ID", NOAUTH),
        ("CLIENT NOPE", "-ERR unknown subcommand 'NOPE'. Try CLIENT HELP."),
        ("HELLO", HELLO_NOAUTH),
        ("HELLO 3 SETNAME x", HELLO_NOAUTH),
        ("AUTH bad", WRONGPASS),
        ("AUTH DEFAULT made-up", WRONGPASS),
        ("HELLO 3 AUTH default made-up SETNAME a\nb", BAD_NAME),
        ("GET a", NOAUTH),
        ("AUTH made-up", "+OK"),
        ("AUTH bad", WRONGPASS),
        ("GET a", "$-1"),
    ]);
    assert!(c.logged_in());
    let c = &mut s.engine.connect();
    assert_eq!(run(&s.engine, c, "HELLO 3 AUTH default made-up").version, RespVersion::V3);
    check(&s.engine, c, &[("GET a", "$-1")]);
}

#[tokio::test]
async fn reset_logs_out() {
    let s = server_with(config(Some("made-up")));
    let c = &mut s.engine.connect();
    run(&s.engine, c, "HELLO 3 AUTH default made-up SETNAME me");
    check(&s.engine, c, &[("SELECT 3", "+OK"), ("SET a 3", "+OK")]);
    let reset = run(&s.engine, c, "RESET");
    assert_eq!((reset.reply, reset.version, reset.after), (Some(Reply::Status("RESET")), RespVersion::V2, After::Continue));
    assert!(!c.logged_in());
    check(&s.engine, c, &[("GET a", NOAUTH), ("AUTH made-up", "+OK"), ("CLIENT GETNAME", "$-1"), ("GET a", "$-1")]);
}

#[tokio::test]
async fn set_options() {
    const BAD_TIME: &str = "-ERR invalid expire time in 'set' command";
    let s = server();
    let c = &mut s.engine.connect();
    check(&s.engine, c, &[
        ("SET k v NX XX", SYNTAX),
        ("SET k v EX 10 PX 20", SYNTAX),
        ("SET k v KEEPTTL EX 5", SYNTAX),
        ("SET k v EX 5 KEEPTTL", SYNTAX),
        ("SET k v PERSIST", SYNTAX),
        ("SET k v EX", SYNTAX),
        ("SET k v EX x BAD", SYNTAX),
        ("SET k v EX x", NOT_A_NUMBER),
        ("SET k v EX +5", NOT_A_NUMBER),
        ("SET k v EX 0", BAD_TIME),
        ("SET k v EX -1", BAD_TIME),
        ("SET k v EX 9223372036854775807", BAD_TIME),
        ("SET k v EX 9223372036854775", BAD_TIME),
        ("SET k v PX 9223372036854775807", BAD_TIME),
        ("SET k v EXAT 9223372036854776", BAD_TIME),
        ("GET k", "$-1"),
        ("SET k v EX 10 ex 20", "+OK"),
        ("PTTL k", ":20000"),
        ("SET k v KEEPTTL KEEPTTL", "+OK"),
        ("TTL k", ":20"),
        ("SET k v PX 1499", "+OK"),
        ("TTL k", ":1"),
        ("SET k v PX 1500", "+OK"),
        ("TTL k", ":2"),
        ("SET k v EXAT 1010", "+OK"),
        ("PTTL k", ":10000"),
        ("SET k v PXAT 1000007", "+OK"),
        ("PTTL k", ":7"),
        ("SET k v PXAT 9223372036854775807", "+OK"),
        ("PTTL k", ":9223372036853775807"),
        ("SET k v PXAT 1", "+OK"), // stored, and expired at once
        ("GET k", "$-1"),
        ("SET k a", "+OK"),
        ("TTL k", ":-1"),
        ("SET k b NX", "$-1"),
        ("SET k b NX GET", "$1\r\na"),
        ("SET k c XX GET", "$1\r\na"),
        ("SET k d GET EX 0", BAD_TIME),
        ("GET k", "$1\r\nc"),
        ("SET n c XX", "$-1"),
        ("SET n c XX GET", "$-1"),
        ("GET n", "$-1"),
        ("SET n c NX GET", "$-1"),
        ("GET n", "$1\r\nc"),
        ("SET n 007", "+OK"),
        ("GET n", "$3\r\n007"),
        ("SET n -7", "+OK"),
        ("GET n", "$2\r\n-7"),
    ]);
}

#[tokio::test]
async fn several_keys() {
    let s = server();
    let c = &mut s.engine.connect();
    check(&s.engine, c, &[
        ("MSET a 1 b x", "+OK"),
        ("MGET a nope b a", "*4\r\n$1\r\n1\r\n$-1\r\n$1\r\nx\r\n$1\r\n1"),
        ("DEL a a nope", ":1"),
        ("DEL a", ":0"),
        ("SELECT 2", "+OK"),
        ("SET c 1", "+OK"),
        ("FLUSHALL X", SYNTAX),
        ("FLUSHALL SYNC ASYNC", SYNTAX),
        ("GET c", "$1\r\n1"),
        ("FLUSHALL async", "+OK"),
        ("GET c", "$-1"),
        ("SELECT 0", "+OK"),
        ("GET b", "$-1"),
        ("TTL b", ":-2"),
        ("PTTL b", ":-2"),
    ]);
    // Any byte is allowed in keys and values, also none at all
    let (key, value) = (Bytes::from_static(b"\r\n\0\xff"), Bytes::from_static(b"\0\r\n\xfe"));
    for (key, value) in [(key.clone(), value.clone()), (Bytes::new(), Bytes::new())] {
        s.engine.execute(c, &["SET".into(), key.clone(), value.clone()], None);
        assert_eq!(s.engine.execute(c, &["GET".into(), key], None).reply, Some(Reply::Bulk(value)));
    }
}

/// Lengths are checked before anything is allocated. The 10 stands for 512 MiB.
#[tokio::test]
async fn longest_value() {
    const TOO_LONG: &str = "-ERR string exceeds maximum allowed size (proto-max-bulk-len)";
    let s = server_with(EngineConfig { max_value: 10, ..config(None) });
    let c = &mut s.engine.connect();
    check(&s.engine, c, &[
        ("SET k 12345 PX 1000", "+OK"),
        ("APPEND k 678901", TOO_LONG),
        ("SETRANGE k 10 x", TOO_LONG),
        ("SETRANGE k 9 xy", TOO_LONG),
        ("SETRANGE k 9223372036854775807 x", TOO_LONG),
        ("SETRANGE none 10 x", TOO_LONG),
        ("GET none", "$-1"),
        ("GET k", "$5\r\n12345"),
        ("PTTL k", ":1000"),
        ("APPEND k 67890", ":10"),
        ("APPEND k x", TOO_LONG),
        ("SETRANGE k 9 x", ":10"),
        ("GET k", "$10\r\n123456789x"),
    ]);
}

/// Its table has 4 bytes for each pair of positions, one more than there are bytes.
#[tokio::test]
async fn largest_lcs_table() {
    const TOO_LARGE: &str = "-ERR Insufficient memory, transient memory for LCS exceeds proto-max-bulk-len";
    let s = server_with(EngineConfig { max_value: 4 * 3 * 4, ..config(None) });
    let c = &mut s.engine.connect();
    check(&s.engine, c, &[("MSET two ab three xab four xxab", "+OK"), ("LCS two three", "$2\r\nab"), ("LCS two four", TOO_LARGE), ("LCS three three LEN", TOO_LARGE)]);
}

/// As in Redis, only commands that answer with the value count, and SCAN with TYPE.
#[tokio::test]
async fn hits_and_misses() {
    let s = server();
    let c = &mut s.engine.connect();
    for (line, hits, misses) in [
        ("SETNX k 1", 0, 0), ("INCR k", 0, 0), ("INCRBYFLOAT k 1", 0, 0), ("APPEND k 1", 0, 0), ("SETRANGE k 0 1", 0, 0), ("MSETNX k 1", 0, 0),
        ("STRLEN k", 1, 0), ("GETRANGE k 0 1", 1, 0), ("GETSET k 1", 1, 0), ("GETEX k PX 1", 1, 0), ("LCS k none", 1, 1), ("GETDEL k", 1, 0), ("GETDEL k", 0, 1),
        ("MSET a 1 b 2", 0, 0), ("EXISTS a a none", 2, 1), ("TOUCH a none", 1, 1), ("TYPE a", 1, 0), ("TYPE none", 0, 1), ("EXPIRETIME a", 1, 0), ("PEXPIRETIME none", 0, 1),
        ("COPY a c", 1, 0), ("COPY a c", 1, 0), ("COPY none c", 0, 1), ("COPY a a", 0, 0), ("EXPIRE a 100", 0, 0), ("EXPIRE none 1", 0, 0), ("PERSIST a", 0, 0),
        ("RENAME a d", 0, 0), ("RENAMENX b c", 0, 0), ("MOVE b 1", 0, 0), ("KEYS *", 0, 0), ("SCAN 0", 0, 0), ("RANDOMKEY", 0, 0), ("DBSIZE", 0, 0), ("UNLINK c none", 0, 0),
    ] {
        let count = || (s.engine.stats().keyspace_hits.load(Ordering::Relaxed), s.engine.stats().keyspace_misses.load(Ordering::Relaxed));
        let before = count();
        run(&s.engine, c, line);
        assert_eq!(count(), (before.0 + hits, before.1 + misses), "{line}");
    }

    // With TYPE, SCAN looks up each key it examines that matches the pattern, whatever its type.
    check(&s.engine, c, &[("FLUSHALL", "+OK"), ("MSET a1 1 a2 1 b1 1", "+OK"), ("SET ax 1 PX 1", "+OK"), ("SET bx 1 PX 1", "+OK")]);
    s.now.store(NOW + 2, Ordering::SeqCst);
    for (options, hits, misses) in [
        ("", 0, 0), (" MATCH a*", 0, 0), (" TYPE string", 3, 2), (" TYPE list", 3, 2), (" TYPE nope", 3, 2), (" MATCH * TYPE string", 3, 2),
        (" MATCH a* TYPE string", 2, 1), (" TYPE nope MATCH a*", 2, 1), (" MATCH none TYPE string", 0, 0), (" COUNT 100 TYPE string", 3, 2),
    ] {
        let count = || (s.engine.stats().keyspace_hits.load(Ordering::Relaxed), s.engine.stats().keyspace_misses.load(Ordering::Relaxed));
        let before = count();
        scan(&s.engine, c, "0", options);
        assert_eq!(count(), (before.0 + hits, before.1 + misses), "SCAN 0{options}");
    }
    // Only the keys of this step: the last two, which have expired
    let before = s.engine.stats().keyspace_misses.load(Ordering::Relaxed);
    scan(&s.engine, c, "0", " COUNT 2 TYPE string");
    assert_eq!(s.engine.stats().keyspace_misses.load(Ordering::Relaxed), before + 2);
}

#[tokio::test]
async fn getex_sets_the_deadline() {
    let s = server();
    let c = &mut s.engine.connect();
    check(&s.engine, c, &[("SET k v", "+OK"), ("GETEX k PXAT 1000001", "$1\r\nv"), ("PTTL k", ":1"), ("GETEX k PXAT 1000000", "$1\r\nv")]);
    assert_eq!(s.databases[0].len(), 0, "a deadline of now deletes at once");
    check(&s.engine, c, &[("SET k v", "+OK")]);
    let before = s.engine.journal().index();
    check(&s.engine, c, &[("GETEX k", "$1\r\nv"), ("GETEX k PERSIST", "$1\r\nv"), ("GETEX none PX 5", "$-1")]);
    assert_eq!(s.engine.journal().index(), before, "nothing was written");
}

#[tokio::test]
async fn mset_is_one_entry() {
    let s = server();
    let c = &mut s.engine.connect();
    let before = s.engine.journal().index();
    check(&s.engine, c, &[("MSET a 1 b 2 a 3", "+OK"), ("GET a", "$1\r\n3")]);
    assert_eq!(s.engine.journal().index(), before + 1);
}

#[tokio::test]
async fn error_replies_change_nothing() {
    let s = server();
    let c = &mut s.engine.connect();
    let before = s.engine.journal().index();
    check(&s.engine, c, &[("SET k v BAD", SYNTAX), ("MSET a 1 b", "-ERR wrong number of arguments for 'mset' command"), ("MSETNX a 1 b", "-ERR wrong number of arguments for 'msetnx' command")]);
    assert_eq!(s.engine.journal().index(), before);
    assert_eq!(s.databases[0].len(), 0);
}

#[tokio::test]
async fn expired_is_missing() {
    let s = server();
    let c = &mut s.engine.connect();
    check(&s.engine, c, &[("SET k v PX 10", "+OK"), ("SELECT 1", "+OK"), ("SET always v", "+OK"), ("PTTL always", ":-1"), ("SELECT 0", "+OK")]);
    s.now.store(NOW + 10, Ordering::SeqCst);
    check(&s.engine, c, &[("GET k", "$1\r\nv"), ("PTTL k", ":0"), ("TTL k", ":0"), ("EXISTS k", ":1"), ("KEYS *", "*1\r\n$1\r\nk"), ("RANDOMKEY", "$1\r\nk")]);
    s.now.store(NOW + 11, Ordering::SeqCst);
    let before = s.engine.journal().index();
    check(&s.engine, c, &[
        ("SET k v PXAT 0", "-ERR invalid expire time in 'set' command"),
        ("GET k", "$-1"),
        ("MGET k", "*1\r\n$-1"),
        ("PTTL k", ":-2"),
        ("DEL k", ":0"),
        ("SET k v XX", "$-1"),
        ("GETEX k PXAT 0", "$-1"),
        ("GETDEL k", "$-1"),
        ("EXISTS k", ":0"),
        ("TYPE k", "+none"),
        ("PEXPIRETIME k", ":-2"),
        ("KEYS *", "*0"),
        ("SCAN 0", "*2\r\n$1\r\n0\r\n*0"),
        ("RANDOMKEY", "$-1"),
        ("PERSIST k", ":0"),
        ("EXPIRE k 100", ":0"),
        ("EXPIRE k 0", ":0"),
        ("RENAME k other", "-ERR no such key"),
        ("COPY k other", ":0"),
        ("MOVE k 1", ":0"),
        ("UNLINK k", ":0"),
    ]);
    assert_eq!(s.engine.journal().index(), before, "nothing was written");
    check(&s.engine, c, &[("SELECT 1", "+OK"), ("GET always", "$1\r\nv"), ("PTTL always", ":-1"), ("SELECT 0", "+OK")]);
    check(&s.engine, c, &[("SET k v NX KEEPTTL", "+OK"), ("TTL k", ":-1"), ("SET k 5 PXAT 1", "+OK"), ("INCR k", ":1"), ("TTL k", ":-1"), ("SET k v PXAT 1", "+OK"), ("APPEND k w", ":1"), ("TTL k", ":-1")]);
}

#[tokio::test]
async fn memory_of_expired_keys_is_given_back() {
    let s = server();
    let c = &mut s.engine.connect();
    let memory = || s.databases.iter().map(|db| db.memory_usage()).sum::<usize>();
    check(&s.engine, c, &[("MSET over 1 del 1", "+OK"), ("SET over text PX 10", "+OK"), ("SET del text PX 10", "+OK")]);
    s.now.store(NOW + 11, Ordering::SeqCst);
    check(&s.engine, c, &[("SET over 12345", "+OK"), ("DEL over", ":1"), ("DEL del", ":0")]);
    assert!(memory() > 0, "an expired key counts until the sweep");
    assert!(!s.engine.sweep());
    assert_eq!(memory(), 0);
    assert_eq!(s.engine.stats().expired_keys.load(Ordering::Relaxed), 1);
}

#[tokio::test]
async fn sweep_until_nothing_is_left() {
    let Server { engine, databases, now, dir } = &server();
    let c = &mut engine.connect();
    for i in 0..2500 {
        run(engine, c, &format!("SET k{i} v PX 1"));
    }
    now.store(NOW + 2, Ordering::SeqCst);
    assert!(engine.sweep() && databases[0].len() == 1500);
    assert!(engine.sweep() && databases[0].len() == 500);
    assert!(!engine.sweep() && databases[0].len() == 0);
    assert!(!engine.sweep());
    let last = engine.journal().position();
    engine.journal().wait_durable(last).await.unwrap();
    // As after a restart, without a sweep
    let copy = tempfile::tempdir().unwrap();
    copy_files(dir.path(), copy.path());
    assert_eq!(keyspace(copy.path()).total_keys(), 0);
}

/// The old deadline is forgotten, so the sweep does not remove the key at that time.
#[tokio::test]
async fn a_changed_deadline_survives_the_sweep() {
    let s = server();
    let c = &mut s.engine.connect();
    for key in ["persisted", "later", "renamed", "moved", "copied", "gone"] {
        check(&s.engine, c, &[(&format!("SET {key} v PX 10"), "+OK")]);
    }
    check(&s.engine, c, &[
        ("PERSIST persisted", ":1"),
        ("PEXPIRE later 100", ":1"),
        ("PEXPIRE renamed 100", ":1"),
        ("SET target v", "+OK"),
        ("COPY target copied REPLACE", ":1"),
        ("RENAME renamed moved", "+OK"),
    ]);
    s.now.store(NOW + 11, Ordering::SeqCst);
    assert!(!s.engine.sweep());
    assert_eq!(s.databases[0].len(), 5);
    check(&s.engine, c, &[("PTTL persisted", ":-1"), ("PTTL moved", ":89"), ("PTTL copied", ":-1"), ("PTTL later", ":89"), ("GET later", "$1\r\nv"), ("PTTL gone", ":-2"), ("PTTL renamed", ":-2")]);
    s.now.store(NOW + 101, Ordering::SeqCst);
    assert!(!s.engine.sweep());
    check(&s.engine, c, &[("EXISTS persisted later moved copied target", ":3"), ("DBSIZE", ":3")]);
}

#[tokio::test]
async fn expire_at_the_edge() {
    let s = server();
    let c = &mut s.engine.connect();
    let at = |ms: u64, options: &str| format!("PEXPIREAT k {ms}{options}");
    check(&s.engine, c, &[
        ("SET k v", "+OK"),
        (&at(NOW + 1, ""), ":1"),
        ("PTTL k", ":1"),
        // The same time is neither greater nor less.
        (&at(NOW + 1, " GT"), ":0"),
        (&at(NOW + 1, " LT"), ":0"),
        (&at(NOW, " GT"), ":0"),
        ("GET k", "$1\r\nv"),
        (&at(NOW, ""), ":1"),
        ("DBSIZE", ":0"),
        ("SET k v", "+OK"),
        ("PEXPIRE k 9223372036854775807", "-ERR invalid expire time in 'pexpire' command"),
        // now + this is the largest number
        ("PEXPIRE k 9223372036853775807", ":1"),
        ("PEXPIRETIME k", ":9223372036854775807"),
        ("PEXPIRE k 9223372036853775808", "-ERR invalid expire time in 'pexpire' command"),
        ("PEXPIRETIME k", ":9223372036854775807"),
    ]);
}

#[tokio::test]
async fn renamed_moved_and_copied_in_one_entry() {
    let Server { engine, dir, .. } = &server();
    let c = &mut engine.connect();
    check(engine, c, &[("MSET a 1 b 2 d 4", "+OK"), ("PEXPIRE a 1000", ":1")]);
    for (line, reply, entries) in [
        ("RENAME a b", "+OK", 1), ("RENAME b b", "+OK", 0), ("RENAMENX b b", ":0", 0), ("RENAMENX b c", ":1", 1), ("COPY c d REPLACE DB 1", ":1", 1),
        ("COPY c d", ":0", 0), ("MOVE d 1", ":0", 0), ("MOVE c 1", ":1", 1), ("PERSIST d", ":0", 0), ("EXPIRE d 0 XX", ":0", 0), ("TOUCH d", ":1", 0),
    ] {
        let before = engine.journal().index();
        check(engine, c, &[(line, reply)]);
        assert_eq!(engine.journal().index(), before + entries, "{line}");
    }
    let last = engine.journal().position();
    engine.journal().wait_durable(last).await.unwrap();
    let copy = tempfile::tempdir().unwrap();
    copy_files(dir.path(), copy.path());
    let again = keyspace(copy.path());
    let of = |db: u8, key: &str| again.database(db).unwrap().peek(key.as_bytes(), NOW).map(|e| (e.value.as_text().unwrap(), e.expiry.map(|d| d.as_millis())));
    assert_eq!(of(0, "d"), Some(("4".into(), None)));
    assert_eq!((of(1, "c"), of(1, "d")), (Some(("1".into(), Some(NOW + 1000))), Some(("1".into(), Some(NOW + 1000)))));
    assert_eq!(again.total_keys(), 3);
}

/// The keys of `SCAN cursor options`, and the next cursor
fn scan(engine: &Engine, session: &mut Session, cursor: &str, options: &str) -> (String, Vec<String>) {
    let Some(Reply::Array(parts)) = run(engine, session, &format!("SCAN {cursor}{options}")).reply else { panic!("SCAN {cursor}") };
    let [Reply::Bulk(next), Reply::Array(keys)] = &parts[..] else { panic!("{parts:?}") };
    let text = |bytes: &Bytes| String::from_utf8(bytes.to_vec()).unwrap();
    let key = |key: &Reply| if let Reply::Bulk(key) = key { text(key) } else { panic!("{key:?}") };
    (text(next), keys.iter().map(key).collect())
}

#[tokio::test]
async fn scan_while_keys_come_and_go() {
    let stay: BTreeSet<String> = (0..300).map(|i| format!("stay{i}")).collect();
    for (options, count) in [("", 10), (" COUNT 1", 1), (" COUNT 7 MATCH stay*", 7), (" COUNT 64 TYPE string", 64), (" COUNT 1000", 1000)] {
        // Adds and deletes before the next call: more keys, fewer, or about as many
        for (adds, deletes) in [(20, 3), (3, 20), (9, 9), (0, 0)] {
            let s = server();
            let c = &mut s.engine.connect();
            for i in 0..300 {
                check(&s.engine, c, &[(&format!("MSET old{i} 1 stay{i} 1 early{i} 1"), "+OK")]);
                // Expire one after the other while the scan runs
                if i % 3 == 0 {
                    check(&s.engine, c, &[(&format!("SET short{i} 1 PX {}", 1 + i * 3), "+OK")]);
                }
            }
            let mut others: VecDeque<String> = (0..300).flat_map(|i| [format!("old{i}"), format!("early{i}")]).collect();
            let (mut cursor, mut found, mut calls) = ("0".to_string(), BTreeSet::new(), 0);
            loop {
                let (next, keys) = scan(&s.engine, c, &cursor, options);
                assert!(keys.len() <= count);
                let now = s.now.load(Ordering::SeqCst);
                let expired = |key: &String| key.strip_prefix("short").is_some_and(|i| NOW + 1 + i.parse::<u64>().unwrap() * 3 < now);
                assert!(!keys.iter().any(expired), "an expired key");
                found.extend(keys);
                calls += 1;
                assert!(calls <= 1000 / count + 1, "{options} does not end");
                if next == "0" {
                    break;
                }
                cursor = next;
                // In this order the next call still finds the keys that have just expired.
                s.engine.sweep();
                s.now.fetch_add(count as u64, Ordering::SeqCst);
                for i in 0..adds {
                    let key = format!("new{calls}_{i}");
                    check(&s.engine, c, &[(&format!("SET {key} 1"), "+OK")]);
                    others.push_back(key);
                }
                for i in 0..deletes {
                    // Now an old one, now a new one, also by another name or an overwritten one that stays
                    let key = if i % 2 == 0 { others.pop_front() } else { others.pop_back() };
                    let Some(key) = key else { break };
                    let (line, reply) = if i % 3 == 0 { (format!("RENAME {key} stay{}", (calls * 7 + i) % 300), "+OK") } else { (format!("DEL {key}"), ":1") };
                    check(&s.engine, c, &[(&line, reply)]);
                }
            }
            assert_eq!(stay.difference(&found).count(), 0, "{options} with {adds} added and {deletes} deleted");
            assert!(calls == 1 || s.engine.stats().expired_keys.load(Ordering::Relaxed) > 0);
        }
    }
}

/// Options that find little still go through all keys in steps of COUNT.
#[tokio::test]
async fn scan_goes_on_without_matches() {
    let s = server();
    let c = &mut s.engine.connect();
    for i in 0..25 {
        run(&s.engine, c, &format!("SET k{i} 1"));
    }
    for options in [" MATCH none", " TYPE list", " TYPE nope"] {
        let (mut cursor, mut calls) = ("0".to_string(), 0);
        loop {
            let (next, keys) = scan(&s.engine, c, &cursor, options);
            assert!(keys.is_empty());
            calls += 1;
            assert!(calls <= 3, "{options} does not end");
            if next == "0" {
                break;
            }
            cursor = next;
        }
        assert_eq!(calls, 3, "{options}");
    }
}

const OOM: &str = "-OOM command not allowed when used memory > 'maxmemory'.";

/// `used_memory` of INFO
fn used_memory(engine: &Engine, session: &mut Session) -> usize {
    let info = ask(engine, session, "INFO memory");
    info.lines().find_map(|line| line.strip_prefix("used_memory:")).unwrap().parse().unwrap()
}

/// A server whose limit is exactly what one key with a name of one byte and a small number needs
fn server_for_one_key() -> Server {
    let s = server();
    let c = &mut s.engine.connect();
    check(&s.engine, c, &[("SET a 1", "+OK")]);
    let max_memory = used_memory(&s.engine, c);
    assert!(max_memory > 0);
    server_with(EngineConfig { max_memory, ..config(None) })
}

#[tokio::test]
async fn memory_limit() {
    let s = server_for_one_key();
    let c = &mut s.engine.connect();
    check(&s.engine, c, &[
        ("SET a 1", "+OK"),
        ("SET b 1", "+OK"), // exactly at the limit is allowed
        ("SET c 1", OOM),
        ("MSET c 1", OOM),
        ("SET c 1 BAD", OOM),
        ("SET c", "-ERR wrong number of arguments for 'set' command"),
        ("GET a", "$1\r\n1"),
        ("RENAME a longer", "+OK"),
        ("GET longer", "$1\r\n1"),
        ("DEL b", ":1"),
        ("SET c 1", OOM), // the longer name alone is too much
        ("DEL longer", ":1"),
        ("SET c 1", "+OK"),
        ("GET c", "$1\r\n1"),
    ]);
}

#[tokio::test]
async fn an_expired_key_counts_against_the_limit_until_the_sweep() {
    let s = server_for_one_key();
    let c = &mut s.engine.connect();
    check(&s.engine, c, &[("SET a 1 PX 10", "+OK"), ("SET b 1", "+OK")]);
    s.now.store(NOW + 11, Ordering::SeqCst);
    check(&s.engine, c, &[("GET a", "$-1"), ("SET c 1", OOM)]);
    s.engine.sweep();
    check(&s.engine, c, &[("SET c 1", "+OK")]);
}

/// Numbers are stored in a compact form, but only if they are written as they would be printed.
#[tokio::test]
async fn numbers_are_the_same_after_a_restart() {
    let values = ["7", "007", "+5", "-0"];
    let state = |s: &Server| {
        let c = &mut s.engine.connect();
        let replies: Vec<String> = (0..values.len()).flat_map(|i| [format!("GET {i}"), format!("STRLEN {i}")]).map(|line| ask(&s.engine, c, &line)).collect();
        (replies, used_memory(&s.engine, c))
    };
    let s = server();
    let c = &mut s.engine.connect();
    for (i, value) in values.iter().enumerate() {
        check(&s.engine, c, &[(&format!("SET {i} {value}"), "+OK")]);
    }
    let before = state(&s);
    let expected: Vec<String> = values.iter().flat_map(|value| [bulk(value), format!(":{}\r\n", value.len())]).collect();
    assert_eq!(before.0, expected);
    assert!(before.1 > 0);
    s.engine.journal().wait_durable(s.engine.journal().position()).await.unwrap();
    let copy = tempfile::tempdir().unwrap();
    copy_files(s.dir.path(), copy.path());
    assert_eq!(state(&server_in(copy, config(None))), before);
}

/// Compared with the reference server only in tests that need Docker
#[tokio::test]
async fn command_shows_only_what_is_supported() {
    let s = server();
    let c = &mut s.engine.connect();
    let mut list = |line: &str| match run(&s.engine, c, line).reply {
        Some(Reply::Array(items)) => items,
        other => panic!("{line}: {other:?}"),
    };
    let name = |info: &Reply| match if let Reply::Shared(info) = info { info } else { info } {
        Reply::Array(parts) => match (&parts[0], &parts[9]) {
            (Reply::Bulk(name), Reply::Array(subs) | Reply::Set(subs)) => (String::from_utf8(name.to_vec()).unwrap(), subs.clone()),
            other => panic!("{other:?}"),
        },
        Reply::Null => ("(null)".into(), Vec::new()),
        other => panic!("{other:?}"),
    };
    let names = |infos: &[Reply]| infos.iter().map(|info| name(info).0).collect::<Vec<_>>();
    let all = list("COMMAND");
    assert!(["get", "client", "command", "config"].iter().all(|want| names(&all).iter().any(|name| name == want)));
    assert!(!names(&all).iter().any(|name| name == "acl" || name == "lpush"));
    assert_eq!(list("COMMAND INFO"), all);
    let some = list("COMMAND INFO client acl Config|Get config|set NOPE client");
    assert_eq!(names(&some), ["client", "(null)", "config|get", "(null)", "(null)", "client"]);
    assert!(matches!(some[..], [Reply::Shared(a), .., Reply::Shared(b)] if std::ptr::eq(a, b)), "a name given often needs little memory");
    assert_eq!(names(&name(&some[0]).1), ["client|getname", "client|id", "client|setinfo", "client|setname"]);
    check(&s.engine, c, &[("COMMAND COUNT", &format!(":{}", all.len())), ("COMMAND DOCS acl config|set nope", "*0")]);
    let docs = ask(&s.engine, c, "COMMAND DOCS config");
    assert!(docs.contains("config|get") && !docs.contains("config|set"), "{docs}");
}

#[tokio::test]
async fn config_get() {
    let s = server_with(EngineConfig { max_memory: 1 << 40, port: 7000, max_clients: 5, ..config(Some("made-up")) });
    let c = &mut s.engine.connect();
    check(&s.engine, c, &[
        ("CONFIG GET port", NOAUTH),
        ("AUTH made-up", "+OK"),
        ("CONFIG GET port maxclients MaxMemory", "*6\r\n$4\r\nport\r\n$4\r\n7000\r\n$10\r\nmaxclients\r\n$1\r\n5\r\n$9\r\nMaxMemory\r\n$13\r\n1099511627776"),
        ("CONFIG GET requirepass", "*0"),
        ("CONFIG GET *pass* *auth* *sha*", "*0"),
    ]);
    let all = ask(&s.engine, c, "CONFIG GET *");
    let hash: String = Sha256::digest("made-up").iter().map(|byte| format!("{byte:02x}")).collect();
    assert!(all.starts_with("*14\r\n") && !all.contains("made-up") && !all.contains(&hash), "{all}");
}

#[tokio::test]
async fn time() {
    let s = server();
    let c = &mut s.engine.connect();
    s.now.store(1_700_000_000_042, Ordering::SeqCst);
    check(&s.engine, c, &[("TIME", "*2\r\n$10\r\n1700000000\r\n$5\r\n42000")]);
}

#[tokio::test]
async fn post_and_host_drop() {
    for password in [None, Some("made-up")] {
        let s = server_with(config(password));
        for line in ["POST /", "host: x", "Host:", "post"] {
            let outcome = run(&s.engine, &mut s.engine.connect(), line);
            assert_eq!((outcome.reply, outcome.wait, outcome.after), (None, None, After::Drop), "{line}");
        }
    }
}

#[tokio::test]
async fn info() {
    let s = server();
    let c = &mut s.engine.connect();
    let other = s.engine.connect();
    check(&s.engine, c, &[("SET a 1", "+OK"), ("SET b 1 PX 10", "+OK"), ("SET c 1 PX 30", "+OK"), ("MGET a a nope", "*3\r\n$1\r\n1\r\n$1\r\n1\r\n$-1")]);
    let text = |c: &mut Session, line: &str| match run(&s.engine, c, line).reply {
        Some(Reply::Verbatim(text)) => String::from_utf8(text.to_vec()).unwrap(),
        other => panic!("{other:?}"),
    };
    assert_eq!(text(c, "INFO nope"), "");
    assert_eq!(text(c, "INFO KEYSPACE nope"), "# Keyspace\r\ndb0:keys=3,expires=2,avg_ttl=20\r\n");
    assert_eq!(text(c, "INFO keyspace replication"), "# Replication\r\nrole:master\r\nconnected_slaves:0\r\n\r\n# Keyspace\r\ndb0:keys=3,expires=2,avg_ttl=20\r\n");
    assert_eq!(text(c, "INFO clients"), "# Clients\r\nconnected_clients:2\r\nmaxclients:100\r\n");
    s.now.store(NOW + 11, Ordering::SeqCst);
    assert_eq!(text(c, "INFO keyspace"), "# Keyspace\r\ndb0:keys=3,expires=2,avg_ttl=19\r\n", "an expired key has no part in it");
    drop(other);
    let all = text(c, "INFO");
    for line in ["redis_version:7.2.17", "redis_mode:standalone", "tcp_port:6379", "connected_clients:1", "loading:0", "journal_status:ok",
        "total_connections_received:2", "total_commands_processed:9", "keyspace_hits:2", "keyspace_misses:1", "expired_keys:0", "used_memory:315", "used_memory_human:315B",
        "maxmemory:0", "maxmemory_policy:noeviction"]
    {
        assert!(all.lines().any(|l| l == line), "{line} in {all}");
    }
    for word in ["default", "all", "everything"] {
        assert_eq!(text(c, &format!("INFO {word}")).lines().filter(|l| l.starts_with('#')).count(), 7, "{word}");
    }
}

#[tokio::test]
async fn shutdown_options() {
    let s = server();
    let c = &mut s.engine.connect();
    check(&s.engine, c, &[
        ("SHUTDOWN X", SYNTAX),
        ("SHUTDOWN SAVE NOSAVE", SYNTAX),
        ("SHUTDOWN ABORT NOW", SYNTAX),
        ("SHUTDOWN ABORT", "-ERR No shutdown in progress."),
        ("PING", "+PONG"),
    ]);
    let outcome = run(&s.engine, c, "SHUTDOWN nosave now FORCE");
    assert_eq!((outcome.reply, outcome.after), (None, After::Shutdown));
}

#[tokio::test]
async fn nothing_runs_after_stop() {
    let s = server();
    let c = &mut s.engine.connect();
    s.engine.stop();
    let outcome = run(&s.engine, c, "SET a 1");
    assert_eq!((outcome.reply, outcome.wait, outcome.after), (None, None, After::Close));
    assert_eq!(s.databases[0].len(), 0);
    assert!(!s.engine.sweep());
}

#[tokio::test]
async fn nothing_runs_after_shutdown() {
    let dir = tempfile::tempdir().unwrap();
    // The clock is read under the lock, so SHUTDOWN holds it here until the SET has been waiting for a while.
    let (reached, shutdown_runs) = mpsc::channel();
    let set_started = Arc::new(OnceLock::<()>::new());
    let started = set_started.clone();
    let clock: Clock = Arc::new(move || {
        let _ = reached.send(());
        for _ in 0..1000 {
            if started.get().is_some() {
                break;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        std::thread::sleep(Duration::from_millis(100));
        NOW
    });
    let keyspace = keyspace(dir.path());
    let database = keyspace.default_database();
    let engine = Engine::new(keyspace, config(None), clock);
    let (shutdown, set) = std::thread::scope(|scope| {
        let shutdown = scope.spawn(|| run(&engine, &mut engine.connect(), "SHUTDOWN"));
        shutdown_runs.recv_timeout(Duration::from_secs(10)).unwrap();
        let set = scope.spawn(|| {
            let mut session = engine.connect();
            set_started.set(()).unwrap();
            run(&engine, &mut session, "SET a 1")
        });
        (shutdown.join().unwrap(), set.join().unwrap())
    });
    assert_eq!((shutdown.reply, shutdown.after), (None, After::Shutdown));
    assert_eq!((set.reply, set.after), (None, After::Close));
    assert_eq!(database.len(), 0);
}

#[cfg(feature = "faults")]
mod faults {
    use super::*;

    const MISCONF: &str = "-MISCONF Trove cannot write its journal; commands are disabled until restart";

    fn fault(s: &Server, lines: &str) {
        let dir = s.dir.path();
        std::fs::write(dir.join("FAULTS.new"), lines).unwrap();
        std::fs::rename(dir.join("FAULTS.new"), dir.join("FAULTS")).unwrap();
    }

    async fn wait_until(what: &str, done: impl Fn() -> bool) {
        tokio::time::timeout(Duration::from_secs(10), async {
            while !done() {
                tokio::time::sleep(Duration::from_millis(2)).await;
            }
        })
        .await
        .unwrap_or_else(|_| panic!("{what}: took more than 10 s"));
    }

    async fn sync_is_held(s: &Server) {
        let hits = s.dir.path().join("FAULTS.hit");
        wait_until("held sync", || std::fs::read_to_string(&hits).is_ok_and(|h| h.lines().any(|l| l == "sync=hold"))).await;
    }

    async fn fail_the_held_sync(s: &Server) {
        fault(s, "sync=eio");
        wait_until("failure", || s.engine.journal().has_failed()).await;
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn checks_come_in_order() {
        let s = server_with(config(Some("made-up")));
        let early = [
            ("NOPE", "-ERR unknown command 'NOPE', with args beginning with: "),
            ("GET", "-ERR wrong number of arguments for 'get' command"),
        ];
        let c = &mut s.engine.connect();
        check(&s.engine, c, &early);
        check(&s.engine, c, &[("GET a", NOAUTH), ("AUTH made-up", "+OK"), ("SET a 1", "+OK")]);

        fault(&s, "append=enospc");
        assert_eq!(run(&s.engine, c, "SET b 1").after, After::Drop);
        let c = &mut s.engine.connect();
        check(&s.engine, c, &early);
        check(&s.engine, c, &[("GET a", NOAUTH), ("AUTH made-up", "+OK"), ("GET a", MISCONF), ("PING", MISCONF), ("SET a 1 BAD", MISCONF)]);
        for (line, start, version, after) in [
            ("NOPE", early[0].1, RespVersion::V2, After::Continue),
            ("GET", early[1].1, RespVersion::V2, After::Continue),
            ("GET a", MISCONF, RespVersion::V2, After::Continue),
            ("HELLO 3", "*14", RespVersion::V3, After::Continue),
            ("INFO", "$", RespVersion::V3, After::Continue),
            ("RESET", "+RESET", RespVersion::V2, After::Continue),
            ("GET a", NOAUTH, RespVersion::V2, After::Continue),
            ("AUTH bad", WRONGPASS, RespVersion::V2, After::Continue),
            ("HELLO 2 AUTH default made-up", "*14", RespVersion::V2, After::Continue),
            ("GET a", MISCONF, RespVersion::V2, After::Continue),
            ("AUTH made-up", "+OK", RespVersion::V2, After::Continue),
            ("QUIT", "+OK", RespVersion::V2, After::Close),
        ] {
            let outcome = run(&s.engine, c, line);
            let reply = encode(outcome.reply.unwrap(), RespVersion::V2);
            assert!(reply.starts_with(start), "{line}: {reply}");
            assert_eq!((outcome.wait, outcome.version, outcome.after), (None, version, after), "{line}");
        }
        let info = ask(&s.engine, c, "INFO");
        assert!(info.contains("journal_status:failed") && info.contains("maxmemory:0"), "{info}");
        for hidden in ["# Keyspace", "used_memory", "expired_keys", "keyspace_hits", "keyspace_misses"] {
            assert!(!info.contains(hidden), "{hidden} in {info}");
        }
        assert_eq!(ask(&s.engine, c, "INFO keyspace"), "$0\r\n\r\n");
        let shutdown = run(&s.engine, c, "SHUTDOWN");
        assert_eq!((shutdown.wait, shutdown.after), (None, After::Shutdown));
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_failed_append_drops_the_connection() {
        let s = server();
        let (c, other) = (&mut s.engine.connect(), &mut s.engine.connect());
        fault(&s, "append=enospc");
        let outcome = run(&s.engine, c, "SET a 1");
        assert_eq!((outcome.reply, outcome.wait, outcome.after), (None, None, After::Drop));
        assert_eq!(s.databases[0].len(), 0);
        check(&s.engine, other, &[("GET a", MISCONF)]);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn every_reply_waits() {
        let s = server();
        let c = &mut s.engine.connect();
        fault(&s, "sync=hold");
        let set = run(&s.engine, c, "SET a 1").wait;
        assert!(set.is_some());
        let others = ["GET a", "NOPE", "GET", "SET a 1 BAD", "PING"];
        for line in others {
            assert_eq!(run(&s.engine, c, line).wait, set, "{line}");
        }
        sync_is_held(&s).await;
        fail_the_held_sync(&s).await;
        for line in others {
            let outcome = run(&s.engine, c, line);
            assert!(outcome.reply.is_some());
            assert_eq!(outcome.wait, None, "{line}");
        }
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn nothing_runs_after_a_lost_write() {
        let s = server();
        let c = &mut s.engine.connect();
        fault(&s, "sync=hold");
        let pending = run(&s.engine, c, "SET a 1").wait;
        assert_eq!(s.engine.execute(c, &["PING".into()], pending).after, After::Continue, "not lost yet");
        sync_is_held(&s).await;
        fail_the_held_sync(&s).await;
        for command in ["PING", "SHUTDOWN"] {
            let outcome = s.engine.execute(c, &[command.into()], pending);
            assert_eq!((outcome.reply, outcome.wait, outcome.after), (None, None, After::Drop), "{command}");
        }
        assert_eq!(run(&s.engine, &mut s.engine.connect(), "RESET").after, After::Continue, "not stopped");
    }
}
