use super::BINARY;
use crate::case::*;
use crate::compare::{show_line, Own, PASSWORD};
use crate::oracle::encode;
use trove_protocol::RespFrame;

const OK: &[u8] = b"+OK\r\n";
const WRONGPASS: &[u8] = b"-WRONGPASS invalid username-password pair or user is disabled.\r\n";
const NOAUTH: &[u8] = b"-NOAUTH Authentication required.\r\n";
/// Longest line of a request
const LINE: usize = 64 * 1024;

pub fn cases() -> Vec<Case> {
    let login = format!("AUTH {PASSWORD}");
    let mut cases = vec![
        steps("ping", vec![cmd("PING").ok(&[]), cmd("ping hello").ok(&[]), cmd("PING ").ok(&[]), cmd("PING a b").wrong_count()]),
        steps(
            "echo",
            BINARY.iter().map(|text| args(&[b"ECHO", *text]).ok(&[])).chain([cmd("ECHO").wrong_count(), cmd("ECHO a b").wrong_count()]).collect(),
        ),
        steps(
            "select",
            [
                cmd("SET k 0"),
                cmd("SELECT 15").ok(&[]),
                cmd("GET k"),
                cmd("SET k 15"),
                cmd("SELECT 16"),
                cmd("GET k"),
                cmd("SELECT 0").ok(&[]),
                cmd("GET k"),
                cmd("SELECT").wrong_count(),
                cmd("SELECT 1 2").wrong_count(),
            ]
            .into_iter()
            .chain(["-1", "x", "", " 1", "01", "+1", "2147483648", "99999999999", "99999999999999999999"].map(|db| args(&["SELECT", db])))
            .chain([cmd("GET k")])
            .collect(),
        ),
        steps(
            "quit",
            vec![
                cmd("SET k 1").with_next(),
                cmd("QUIT").ok(&[]).with_next(),
                cmd("SET k 2"),
                cmd("GET k").on(1),
                cmd("QUIT x").ok(&[]).on(1),
                end().on(1),
            ],
        ),
        steps(
            "reset",
            vec![
                cmd("SET k 0"),
                cmd("SELECT 3"),
                cmd("CLIENT SETNAME n"),
                cmd("RESET").ok(&[]),
                cmd("GET k"),
                // Without a HELLO 3 a null of version 2
                cmd("CLIENT GETNAME"),
                cmd("RESET x").wrong_count(),
            ],
        ),
        steps(
            "client_name",
            vec![
                cmd("CLIENT GETNAME").ok(&[]),
                cmd("CLIENT SETNAME one").ok(&[]),
                cmd("client getname").ok(&[]),
                cmd("CLIENT SETNAME a b").wrong_count(),
                args(&["CLIENT", "SETNAME", "a b"]),
                args(&["CLIENT", "SETNAME", "a\r\nb"]),
                args(&[&b"CLIENT"[..], b"SETNAME", b"\xff"]),
                cmd("CLIENT GETNAME"),
                cmd("CLIENT GETNAME").on(1),
                cmd("CLIENT SETNAME ").ok(&[]),
                cmd("CLIENT GETNAME"),
                cmd("CLIENT GETNAME x").wrong_count(),
                cmd("CLIENT SETNAME").wrong_count(),
            ],
        ),
        steps(
            "client_setinfo",
            vec![
                cmd("CLIENT SETINFO LIB-NAME lib").ok(&["LIB-NAME"]),
                cmd("CLIENT SETINFO lib-ver 1.0").ok(&["LIB-VER"]),
                cmd("CLIENT SETINFO lib-ver ").ok(&["LIB-VER"]),
                args(&["CLIENT", "SETINFO", "LIB-NAME", "a b"]),
                args(&["CLIENT", "SETINFO", "lib-ver", "1 0"]),
                cmd("CLIENT SETINFO x y"),
                args(&[&b"CLIENT"[..], b"SETINFO", b"x\xff'\r\ny", b"y"]),
                cmd("CLIENT SETINFO lib-ver").wrong_count(),
            ],
        ),
        steps(
            "client",
            vec![
                cmd("CLIENT").wrong_count(),
                cmd("CLIENT ID x").wrong_count(),
                cmd("CLIENT NOPE").error(),
                cmd("cLient nope a b"),
                args(&[&b"CLIENT"[..], b"\xff\r\n"]),
                args(&["CLIENT", "no\0pe"]),
                args(&["CLIENT", &"z".repeat(200)]),
            ],
        ),
        own("client_id", client_id, &[("CLIENT ID", Covers::Success(&[]))]),
        steps(
            "unknown_command",
            vec![
                cmd("NOPE"),
                cmd("NOPE a b"),
                args(&[&b"NO\xffPE"[..], b"a\xffb", b""]),
                args(&["NOPE", "a\r\nb"]),
                args(&["no\0pe", "a\0b", "c"]),
                args(&["x".repeat(150), "y".repeat(150), "z".into()]),
                args(&["NOPE", &"y".repeat(120), "abcdefgh", "zz"]),
                args(&["NOPE", &"y".repeat(128), "abcdefgh"]),
                cmd(""),
            ],
        ),
        own(
            "hello",
            hello,
            &[
                ("HELLO", Covers::Success(&[])),
                ("HELLO 3 SETNAME one", Covers::Success(&["SETNAME"])),
                ("hello 2 auth default x setname two", Covers::Success(&["AUTH", "SETNAME"])),
            ],
        )
        .resp2(),
        steps(
            "hello_errors",
            [
                "x", "1", "4", "+3", " 3", "2 AUTH", "2 AUTH a", "2 foo", "2 SETNAME", "2 AUTH bob x", "3 SETNAME n AUTH bob x", "3 SETNAME n SETNAME",
                "3 AUTH default x foo",
            ]
            .map(|rest| cmd(&format!("HELLO {rest}")))
            .into_iter()
            .chain([
                args(&["HELLO", "3", "SETNAME", "a b"]),
                args(&[&b"HELLO"[..], b"3", b"x\xff\r\ny"]),
                // Nothing of a refused HELLO stays: no name, and nulls look as before.
                cmd("CLIENT GETNAME"),
            ])
            .collect(),
        ),
        steps(
            "auth_without_password",
            vec![cmd("AUTH x"), cmd("AUTH default x").ok(&[]), cmd("AUTH bob x"), cmd("AUTH a b c"), cmd("AUTH").wrong_count(), cmd("PING")],
        ),
        steps(
            "before_login",
            [
                "PING", "GET k", "SET k v", "INFO", "SELECT 1", "CLIENT ID", "CLIENT GETNAME", "SHUTDOWN", "FLUSHALL", "ECHO a", "HELLO", "HELLO 3", "HELLO 9",
                "HELLO 3 SETNAME n", "HELLO 3 foo", "NOPE", "GET", "CLIENT NOPE", "RESET", "GET k", "QUIT",
            ]
            .map(cmd)
            .into_iter()
            .chain([end()])
            .collect(),
        )
        .password(),
        steps(
            "auth",
            vec![
                cmd("AUTH wrong"),
                cmd("AUTH default wrong"),
                cmd(&format!("AUTH bob {PASSWORD}")),
                args(&["AUTH", ""]),
                cmd("GET k"),
                cmd(&login).ok(&[]),
                cmd("SET k v").ok(&[]),
                // A connection that is logged in stays so.
                cmd("AUTH wrong"),
                cmd("GET k"),
                cmd("AUTH bob wrong"),
                cmd("HELLO 3 AUTH default wrong"),
                cmd("GET k"),
                cmd("GET none"),
                cmd(&format!("auth default {PASSWORD}")).ok(&[]),
                cmd("GET k"),
                cmd("GET k").on(1),
                cmd("RESET"),
                cmd("GET k"),
                cmd(&login).ok(&[]),
                cmd("GET k"),
            ],
        )
        .password(),
        steps(
            "auth_and_large_set",
            vec![cmd(&login).with_next(), args(&["SET", "k", &"v".repeat(1 << 20)]), cmd("GET k")],
        )
        .password(),
        own("hello_login", hello_login, &[(&format!("HELLO 3 AUTH default {PASSWORD}"), Covers::Success(&["AUTH"]))]).password(),
        own("login_pipeline", login_pipeline, &[]).password(),
        steps("login_limits", login_limits(&[])).password(),
        steps("login_limits_after_reset", login_limits(&[&login, "RESET"])).password(),
        steps(
            "inline",
            [
                "PING\r\n",
                "ping\n",
                "\r\n\r\n  PING  hello \r\n",
                "SET k \"a b\\x00\\xfF\\n\\\"\"\r\n",
                "GET k\r\n",
                "GET 'k'\r\n",
                "ECHO 'a\\'b\\n'\r\n",
                "ECHO \"\"\r\n",
                "ECHO a\"b\"\r\n",
                "ECHO a\tb\r\n",
                "ECHO a\x0bb\r\n",
                "NOPE a\r\n",
            ]
            .map(raw)
            .into_iter()
            .chain([raw(b"ECHO \xff\r\n"), raw(format!("ECHO {}\r\n", "a".repeat(LINE - "ECHO \r\n".len())))])
            .collect(),
        ),
        steps(
            "skipped_requests",
            vec![
                raw("*0\r\n*-5\r\n\r\nPING\r\n"),
                // The two bytes after an argument are not looked at.
                raw("*2\r\n$4\r\nECHOxx$1\r\nayy"),
            ],
        ),
        steps("malformed_requests", malformed_requests()),
        own("stricter_limits", stricter_limits, &[]).resp2(),
        own("zero_byte", zero_byte, &[]).resp2(),
    ];
    // A web page can send these. Not even the reply to what came before them is sent.
    for (name, first) in [("post", "POST / HTTP/1.1\r\n"), ("host", "Host: localhost\r\n")] {
        cases.push(steps(
            name,
            vec![cmd("SET k 1").on(1), cmd("PING").with_next(), raw(first).with_next(), cmd("SET k 2"), cmd("GET k").on(1)],
        ));
    }
    cases
}

/// Each refused request closes its connection, so every one gets a new one, which first runs `before`.
fn login_limits(before: &[&str]) -> Vec<Step> {
    let mut steps = Vec::new();
    let requests = [
        raw("*11\r\n"),
        raw("*1048577\r\n"),
        raw("*2147483647\r\n"),
        raw("*2147483648\r\n"),
        raw("*1\r\n$16385\r\n"),
        raw("*1\r\n$536870912\r\n"),
        raw("*1\r\n$536870913\r\n"),
        raw(format!("*{}", "1".repeat(LINE))),
        raw(format!("*1\r\n${}", "1".repeat(LINE))),
    ];
    for (conn, request) in (0..).zip(requests) {
        steps.extend(before.iter().map(|line| cmd(line).on(conn)));
        steps.extend([request.on(conn), end().on(conn)]);
    }
    // At the limits, and an inline request has no limit of its own
    let allowed = [args(&["GET"; 10]), args(&["AUTH", &"x".repeat(16 * 1024)]), raw("GET 1 2 3 4 5 6 7 8 9 10 11\r\n"), raw("DEL 1 2 3 4 5 6 7 8 9 10 11\r\n")];
    steps.extend(before.iter().map(|line| cmd(line).on(99)));
    steps.extend(allowed.map(|step| step.on(99)));
    steps
}

fn malformed_requests() -> Vec<Step> {
    let requests = [
        raw("*2147483648\r\n"),
        raw("*x\r\n"),
        raw("*\r\n"),
        raw("*+1\r\n"),
        raw("*01\r\n"),
        raw("*1\r\n$-1\r\n"),
        raw("*1\r\n$x\r\n"),
        raw("*1\r\n$536870913\r\n"),
        raw("*1\r\n+4\r\n"),
        raw("*2\r\n$4\r\nECHO\r\n*1\r\n"),
        raw("GET \"a\r\n"),
        raw("GET 'a'b\r\n"),
        raw(format!("*{}", "1".repeat(LINE))),
        raw(format!("*1\r\n${}", "1".repeat(LINE))),
        raw("a".repeat(LINE + 1)),
    ];
    // What came before it is answered.
    (0..).zip(requests).flat_map(|(conn, request)| [cmd("PING").with_next(), request, end()].map(|step| step.on(conn))).collect()
}

fn client_id(own: &mut Own) -> Result<(), String> {
    let mut ids = Vec::new();
    for _ in 0..2 {
        let conn = own.open(own.trove)?;
        let id = own.reply(conn, "CLIENT ID")?.0;
        if own.reply(conn, "CLIENT ID")?.0 != id || !id.starts_with(b":") || id.starts_with(b":0") || id.starts_with(b":-") {
            return Err(format!("not the id of a connection: {}", id.escape_ascii()));
        }
        ids.push(id);
    }
    if ids[0] == ids[1] { Err("two connections have the same id".into()) } else { Ok(()) }
}

/// Sends the request to both servers, as connections `conns`. The replies must only differ in the id,
/// which must be the one CLIENT ID tells.
fn same_hello(own: &mut Own, conns: [usize; 2], request: &str) -> Result<(), String> {
    // Both, also if one server fails, so that the text can show both
    let replies = conns.map(|conn| [request, "CLIENT ID"].map(|line| own.reply(conn, line).map(|(raw, _)| raw)));
    // Without the id, which must be that of the connection
    let without_id = |replies: &[Result<Vec<u8>, String>; 2]| {
        let [Ok(reply), Ok(own_id)] = replies else { return None };
        let entry = [b"$2\r\nid\r\n", &own_id[..]].concat();
        let at = reply.windows(entry.len()).position(|part| part == entry)?;
        Some([&reply[..at], b"(id)", &reply[at + entry.len()..]].concat())
    };
    match (without_id(&replies[0]), without_id(&replies[1])) {
        (Some(trove), Some(reference)) => same(&[trove, reference]).map_err(|e| format!("{}: {e}", show_line(request))),
        _ => {
            let shown = |reply| match reply {
                Ok::<Vec<u8>, String>(raw) => raw.escape_ascii().to_string(),
                Err(error) => error,
            };
            let [trove, reference] = replies.map(|replies| replies.map(shown).join(", CLIENT ID "));
            Err(format!("{}: no reply with the id of its connection\nTrove:     {trove}\nreference: {reference}", show_line(request)))
        }
    }
}

fn same(replies: &[Vec<u8>]) -> Result<(), String> {
    if replies[0] == replies[1] {
        return Ok(());
    }
    Err(format!("the replies differ\nTrove:     {}\nreference: {}", replies[0].escape_ascii(), replies[1].escape_ascii()))
}

fn hello(own: &mut Own) -> Result<(), String> {
    let conns = [own.open(own.trove)?, own.open(own.reference)?];
    let id = own.reply(conns[0], "CLIENT ID")?.0;
    for request in [
        "HELLO", "HELLO 3", "HELLO", "HELLO 2", "HELLO 3 SETNAME one", "HELLO 2", "hello 2 auth default x setname two", "HELLO 3 AUTH default y AUTH default x", "HELLO 3 SETNAME ",
    ] {
        same_hello(own, conns, request)?;
        let names = [own.reply(conns[0], "CLIENT GETNAME")?.0, own.reply(conns[1], "CLIENT GETNAME")?.0];
        same(&names).map_err(|e| format!("CLIENT GETNAME after {}: {e}", show_line(request)))?;
    }
    if own.reply(conns[0], "CLIENT ID")?.0 == id { Ok(()) } else { Err("HELLO has changed the id".into()) }
}

fn hello_login(own: &mut Own) -> Result<(), String> {
    let conns = [own.open(own.trove)?, own.open(own.reference)?];
    same_hello(own, conns, &format!("HELLO 3 AUTH default {PASSWORD}"))?;
    // A refused login changes neither the version nor who is logged in.
    for request in ["GET none", "HELLO 2 AUTH default wrong", "GET none", "AUTH wrong", "GET none", "RESET", "GET none"] {
        let replies = [own.reply(conns[0], request)?.0, own.reply(conns[1], request)?.0];
        same(&replies).map_err(|e| format!("{}: {e}", show_line(request)))?;
    }
    same_hello(own, conns, &format!("HELLO 2 AUTH default {PASSWORD}"))
}

/// The reference server sometimes leaves a failed login in a pipeline without a reply, so this is for Trove alone.
fn login_pipeline(own: &mut Own) -> Result<(), String> {
    let (good, hello_bad) = (format!("AUTH {PASSWORD}"), "HELLO 3 AUTH default wrong");
    // Nobody is logged in at the end.
    let conn = own.open(own.trove)?;
    own.send(conn, &["AUTH wrong", "PING", hello_bad, "AUTH default wrong", "SET k 1", "GET k"].map(words))?;
    own.expect(conn, &[WRONGPASS, NOAUTH, WRONGPASS, WRONGPASS, NOAUTH, NOAUTH])?;

    // Failures before and after a successful login, which stays
    own.send(conn, &["AUTH wrong", hello_bad, &good, "SET k 1", "AUTH wrong", hello_bad, "GET k", "GET none"].map(words))?;
    own.expect(conn, &[WRONGPASS, WRONGPASS, OK, OK, WRONGPASS, WRONGPASS, b"$1\r\n1\r\n", b"$-1\r\n"])?;

    // The same with HELLO, which also changes the version
    let conn = own.open(own.trove)?;
    let hello_good = format!("HELLO 3 AUTH default {PASSWORD}");
    own.send(conn, &[hello_bad, "AUTH wrong", &hello_good, "CLIENT ID", "HELLO 2 AUTH default wrong", "AUTH wrong", "GET none", "RESET", "GET k"].map(words))?;
    own.expect(conn, &[WRONGPASS, WRONGPASS])?;
    let (hello, id) = (own.read(conn)?, own.read(conn)?);
    let (Some((hello, _)), Some((id, RespFrame::Integer(_)))) = (hello, id) else { return Err("no reply to HELLO 3 or CLIENT ID".into()) };
    let fields = [
        &b"%7\r\n$6\r\nserver\r\n$5\r\nredis\r\n$7\r\nversion\r\n$6\r\n7.2.17\r\n$5\r\nproto\r\n:3\r\n$2\r\nid\r\n"[..],
        &id,
        b"$4\r\nmode\r\n$10\r\nstandalone\r\n$4\r\nrole\r\n$6\r\nmaster\r\n$7\r\nmodules\r\n*0\r\n",
    ];
    if hello != fields.concat() {
        return Err(format!("HELLO 3 in a pipeline: {}", hello.escape_ascii()));
    }
    own.expect(conn, &[WRONGPASS, WRONGPASS, b"_\r\n", b"+RESET\r\n", NOAUTH])
}

/// Where Trove allows less than the reference server. `max_request_bytes` is tested in trove-cli.
fn stricter_limits(own: &mut Own) -> Result<(), String> {
    for count in ["1048577", "2147483647"] {
        let conn = own.open(own.trove)?;
        own.send_raw(conn, format!("*{count}\r\n").as_bytes())?;
        own.expect(conn, &[b"-ERR Protocol error: invalid multibulk length\r\n"])?;
        own.expect_end(conn)?;
    }
    let conn = own.open(own.trove)?;
    let line = |len: usize| format!("ECHO {}", "a".repeat(len - "ECHO ".len()));
    own.send_raw(conn, format!("{}\r\n", line(LINE)).as_bytes())?;
    own.expect(conn, &[&encode(&[&line(LINE)[5..]])[4..]])?;
    own.send_raw(conn, format!("{}\r\n", line(LINE + 1)).as_bytes())?;
    own.expect(conn, &[b"-ERR Protocol error: too big inline request\r\n"])?;
    own.expect_end(conn)
}

/// The reference server never answers these.
fn zero_byte(own: &mut Own) -> Result<(), String> {
    let conn = own.open(own.trove)?;
    own.send_raw(conn, b"ECHO a\0b\r\n")?;
    own.expect(conn, &[b"$3\r\na\0b\r\n"])?;
    for (request, error) in [("*1\0\r\n", "multibulk"), ("*1\r\n$4\0\r\n", "bulk")] {
        let conn = own.open(own.trove)?;
        own.send_raw(conn, request.as_bytes())?;
        own.expect(conn, &[format!("-ERR Protocol error: invalid {error} length\r\n").as_bytes()])?;
        own.expect_end(conn)?;
    }
    Ok(())
}
