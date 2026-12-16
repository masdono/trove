//! The comparison itself, with scripted servers in place of both real ones

use bytes::{Bytes, BytesMut};
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use trove_core::metadata;
use trove_protocol::{Limits, Reply, ReplyWriter, RequestParser, RespVersion};
use trove_test::case::*;
use trove_test::compare::{now, run, PASSWORD};

/// What to send for a request
enum Say {
    Reply(Vec<u8>),
    /// Sends this and closes the connection.
    End(&'static [u8]),
}

fn say(reply: &[u8]) -> Say {
    Say::Reply(reply.to_vec())
}

/// A server that answers FLUSHALL, HELLO 3 and the login of the runner itself, and the rest with `answer`
fn server(answer: impl Fn(&[Bytes], RespVersion) -> Say + std::marker::Send + Sync + 'static) -> u16 {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let answer = Arc::new(answer);
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let answer = answer.clone();
            std::thread::spawn(move || serve(stream.unwrap(), &*answer));
        }
    });
    port
}

/// The second reply would be taken for that of the next step.
#[test]
fn a_raw_step_has_one_request() {
    for requests in ["PING\r\nQUIT\r\n", "PING\r\n*x\r\n", "PING\r\n*2\r\n$4\r\nECHO\r\n$25\r\n"] {
        let error = compare(raw(requests), b"+PONG\r\n", b"+PONG\r\n").unwrap_err();
        assert!(error.contains("more than one request"), "{error}");
    }
    compare(raw("\r\n*0\r\nPING\r\n"), b"+PONG\r\n", b"+PONG\r\n").unwrap();
}

fn serve(mut stream: TcpStream, answer: &dyn Fn(&[Bytes], RespVersion) -> Say) {
    let (mut parser, mut input, mut part) = (RequestParser::new(), BytesMut::new(), [0; 4096]);
    let mut version = RespVersion::V2;
    loop {
        while let Some(args) = parser.next(&mut input, &Limits { logged_in: true, max_request: 1 << 20 }).unwrap() {
            let say = match args.iter().map(|arg| &arg[..]).collect::<Vec<_>>()[..] {
                [b"FLUSHALL"] => say(b"+OK\r\n"),
                [b"AUTH", password] if password == PASSWORD.as_bytes() => say(b"+OK\r\n"),
                [b"HELLO", b"3"] => {
                    version = RespVersion::V3;
                    say(b"%1\r\n$5\r\nproto\r\n:3\r\n")
                }
                _ => answer(&args, version),
            };
            match say {
                Say::Reply(reply) => stream.write_all(&reply).unwrap(),
                Say::End(reply) => return stream.write_all(reply).unwrap(),
            }
        }
        match stream.read(&mut part) {
            Ok(0) | Err(_) => return,
            Ok(n) => input.extend_from_slice(&part[..n]),
        }
    }
}

/// Runs one step against two servers that always give these replies
fn compare(step: Step, trove: &'static [u8], reference: &'static [u8]) -> Result<(), String> {
    run(&steps("the_case", vec![step]).resp2(), server(|_, _| say(trove)), server(|_, _| say(reference)))
}

#[test]
fn null_is_not_an_empty_string() {
    let error = compare(cmd("GET k"), b"$-1\r\n", b"$0\r\n\r\n").unwrap_err();
    for part in ["the_case", r#""GET" "k""#, r"Trove:     $-1\r\n", r"reference: $0\r\n\r\n"] {
        assert!(error.contains(part), "{part}: {error}");
    }
    compare(cmd("GET k"), b"$0\r\n\r\n", b"$0\r\n\r\n").unwrap();
}

#[test]
fn a_deadline_must_fit_on_each_server() {
    /// SET k v PX 10000, and what PTTL and TTL say is wrong by `more` ms
    fn clock(more: u64) -> u16 {
        let deadline = AtomicU64::new(0);
        server(move |args, _| match &args[0][..] {
            b"SET" => {
                deadline.store(now() + 10_000 + more, Ordering::SeqCst);
                say(b"+OK\r\n")
            }
            b"PTTL" => say(format!(":{}\r\n", deadline.load(Ordering::SeqCst) - now()).as_bytes()),
            b"PEXPIRETIME" => say(format!(":{}\r\n", deadline.load(Ordering::SeqCst)).as_bytes()),
            b"EXPIRETIME" => say(format!(":{}\r\n", (deadline.load(Ordering::SeqCst) + 500) / 1000).as_bytes()),
            _ => say(format!(":{}\r\n", (deadline.load(Ordering::SeqCst) - now() + 500) / 1000).as_bytes()),
        })
    }
    let case = |asks: &str| steps("the_case", vec![cmd("SET k v PX 10000"), cmd(asks).deadline(0, Ttl::In(10_000))]);
    for asks in ["PTTL k", "TTL k", "PEXPIRETIME k", "EXPIRETIME k"] {
        run(&case(asks), clock(0), clock(0)).unwrap();
    }
    for asks in ["PTTL k", "PEXPIRETIME k"] {
        for (trove, reference, wrong) in [(900, 0, "Trove: "), (0, 900, "reference: ")] {
            let error = run(&case(asks), clock(trove), clock(reference)).unwrap_err();
            assert!(error.contains(&format!("step 1: {wrong}")), "{error}");
        }
    }
    run(&case("TTL k"), clock(2000), clock(0)).unwrap_err();
    // Nor can a slow reply to SET make more of it.
    let slow = || server(|args, _| if args[0] == "SET" {
        std::thread::sleep(std::time::Duration::from_millis(200));
        say(b"+OK\r\n")
    } else {
        say(b":10100\r\n")
    });
    let pipeline = vec![cmd("SET k v PX 10000").with_next(), cmd("PTTL k").deadline(0, Ttl::In(10_000))];
    run(&steps("the_case", pipeline), slow(), slow()).unwrap_err();
    let ends = || server(|args, _| if args[0] == "SET" { say(b"+OK\r\n") } else { Say::End(b"") });
    run(&case("PTTL k"), ends(), ends()).unwrap_err();
    // After the deadline the key is gone; it is not there with nothing left.
    let expired = |reply: &'static [u8]| {
        let answer = move || server(move |args, _| if args[0] == "SET" { say(b"+OK\r\n") } else { say(reply) });
        run(&steps("the_case", vec![cmd("SET k v PXAT 1"), cmd("PTTL k").deadline(0, Ttl::At(1))]), answer(), answer())
    };
    expired(b":-2\r\n").unwrap();
    expired(b":0\r\n").unwrap_err();
}

/// Otherwise the index of another step would be taken without a sound.
#[test]
fn a_deadline_is_set_by_a_step_that_writes_the_key() {
    let answer = || server(|args, _| match &args[0][..] {
        b"PTTL" => say(b":-2\r\n"),
        b"SET" if args.contains(&"old".into()) => say(b"$1\r\nv\r\n"),
        b"SET" if args.contains(&"NX".into()) || args.contains(&"XX".into()) => say(b"$-1\r\n"),
        _ if args.get(1).is_some_and(|key| key == "missing") => say(b"-ERR no such key\r\n"),
        b"RENAMENX" | b"EXPIRE" => say(if args.len() > 3 { b":0\r\n" } else { b":1\r\n" }),
        _ => say(b"+OK\r\n"),
    });
    let result = |set: usize, requests: &[&str], asks: &str| {
        let all = requests.iter().map(|line| cmd(line)).chain([cmd(asks).deadline(set, Ttl::At(1))]);
        run(&steps("the_case", all.collect()), answer(), answer())
    };
    for (set, requests, asks) in [
        (0, &["SET k v PXAT 1"][..], "PTTL k"),
        (1, &["SET k v", "GETEX k PXAT 1"], "PTTL k"),
        // The new name has the deadline of the old one.
        (0, &["SET a v PXAT 1", "RENAME a b", "COPY b c"], "PTTL c"),
        (0, &["SET a v PXAT 1", "RENAMENX a b"], "PTTL b"),
        (0, &["SET a v PXAT 1", "COPY a b"], "PTTL a"),
        (0, &["SET a v PXAT 1", "RENAME missing a"], "PTTL a"),
        (0, &["EXPIRE a 1"], "PTTL a"),
        (0, &["SET k v NX GET PX 1"], "PTTL k"),
        (0, &["SET k old XX GET PX 1"], "PTTL k"),
        (0, &["SET k old GET PX 1"], "PTTL k"),
    ] {
        result(set, requests, asks).unwrap();
    }
    for (set, requests, asks) in [
        (0, &["GET k"][..], "PTTL k"),
        (0, &["PTTL k"], "PTTL k"),
        (1, &["SET k v PXAT 1", "GETEX k"], "PTTL k"),
        (1, &["SET k v PXAT 1", "GETEX k PERSIST"], "PTTL k"),
        (1, &["SET k v PXAT 1", "SET k v"], "PTTL k"),
        (1, &["SET k v PXAT 1", "APPEND k v"], "PTTL k"),
        (1, &["SET k v PXAT 1", "SET k v NX PXAT 1"], "PTTL k"),
        (1, &["SET k v PXAT 1", "SET k old NX GET PXAT 1"], "PTTL k"),
        (1, &["SET k v PXAT 1", "SET k v XX GET PXAT 1"], "PTTL k"),
        (1, &["SET k v PXAT 1", "SET k PX KEEPTTL"], "PTTL k"),
        (1, &["SET k v PXAT 1", "SET k v NX PXAT GET PXAT 1"], "PTTL k"),
        (1, &["SET k v PXAT 1", "EXPIRE k 1 NX"], "PTTL k"),
        (0, &["SET missing v PXAT 1"], "PTTL missing"),
        (0, &["SETEX"], "PTTL k"),
        // Not done, or done later with another key
        (0, &["SET a v PXAT 1", "RENAMENX a b failed"], "PTTL b"),
        (0, &["SET a v PXAT 1", "RENAME b a"], "PTTL a"),
        (0, &["SET other k PXAT 1"], "PTTL k"),
        (1, &["SET a v PXAT 1", "SET b v", "RENAME a c"], "PTTL c"),
        (0, &["SET a v PXAT 1", "RENAME b a"], "PTTL b"),
    ] {
        let error = result(set, requests, asks).unwrap_err();
        assert!(error.contains("the deadline must be set by an earlier step that writes the same key"), "{requests:?}: {error}");
    }
}

#[test]
fn passwords_are_not_shown() {
    let secret = "hidden-secret";
    for request in [
        format!("AUTH {secret}"),
        format!("auth default {secret}"),
        format!("HELLO 3 AUTH default {secret}"),
        format!("HELLO 3 SETNAME n AUTH default x auth default {secret}"),
    ] {
        let raw_request = raw(format!("{request}\r\n"));
        for step in [cmd(&request), raw_request] {
            // The later step shows the earlier one again.
            let case = steps("the_case", vec![step.clone(), cmd("GET k")]).resp2();
            let same = || server(|args, _| if args[0] == "GET" { say(b":1\r\n") } else { say(b"+OK\r\n") });
            let ends = || server(|args, _| if args[0] == "GET" { say(b":2\r\n") } else { say(b"+OK\r\n") });
            for error in [compare(step, b"+OK\r\n", b"-ERR\r\n").unwrap_err(), run(&case, same(), ends()).unwrap_err()] {
                assert!(!error.contains(secret), "{error}");
                assert!(error.to_uppercase().contains(if request.starts_with('H') { "HELLO" } else { "AUTH" }) || error.contains("raw"), "{error}");
            }
        }
    }
    // Not recognized as a login, and repeated by the server
    for before in [1, 290] {
        let repeats = server(move |_, _| say(format!("-{} {PASSWORD}\r\n", "e".repeat(before)).as_bytes()));
        let case = steps("the_case", vec![raw(format!("\"A\\x55TH\" default {PASSWORD}\r\n"))]).password();
        let error = run(&case, repeats, server(|_, _| say(b"+OK\r\n"))).unwrap_err();
        assert!(!error.contains(&PASSWORD[..4]), "{error}");
    }

    let login = own("the_case", |own| own.open(own.trove).map(|_| ()), &[("HELLO 3 AUTH default hidden-secret", Covers::Success(&[]))]);
    let error = run(&login, server(|_, _| say(b"")), server(|_, _| say(b""))).unwrap_err();
    assert!(error.contains("HELLO") && !error.contains(secret), "{error}");
}

#[test]
fn only_unordered_allows_another_order() {
    let keys = || cmd("KEYS *").unordered();
    let reference = b"*2\r\n$1\r\na\r\n$1\r\nb\r\n";
    compare(keys(), b"*2\r\n$1\r\nb\r\n$1\r\na\r\n", reference).unwrap();
    compare(cmd("MGET a b").unordered(), reference, reference).unwrap_err();
    compare(cmd("KEYS *"), b"*2\r\n$1\r\nb\r\n$1\r\na\r\n", reference).unwrap_err();
    compare(keys(), b"*1\r\n$1\r\nb\r\n", reference).unwrap_err();
    compare(keys(), b"*2\r\n$1\r\nb\r\n$1\r\nb\r\n", reference).unwrap_err();
    compare(keys(), b"*-1\r\n", reference).unwrap_err();
}

#[test]
fn a_request_must_have_the_reply_it_covers() {
    let ends = |reply: &'static [u8], step: Step| {
        run(&steps("the_case", vec![step]).resp2(), server(move |_, _| Say::End(reply)), server(move |_, _| Say::End(reply)))
    };
    let set = || cmd("SET k v").ok(&[]);
    ends(b"+OK\r\n", set()).unwrap();
    ends(b"", cmd("SET k v")).unwrap();
    for (reply, step) in [(&b""[..], set()), (b"$5\r\nab", set()), (b"$5\r\nab", cmd("SET k v")), (b"-ERR no\r\n", set())] {
        ends(reply, step).unwrap_err();
    }
    let count = b"-ERR wrong number of arguments for 'client|id' command\r\n";
    ends(count, cmd("CLIENT ID x").wrong_count()).unwrap();
    ends(count, cmd("GET").wrong_count()).unwrap_err();
    ends(b"-ERR syntax error\r\n", cmd("CLIENT ID x").wrong_count()).unwrap_err();
    ends(b"+OK\r\n", raw("SET k v\r\n").ok(&[])).unwrap_err();
    ends(b"-ERR no\r\n", cmd("CLIENT NOPE").error()).unwrap();
    ends(b"", cmd("CLIENT NOPE").error()).unwrap_err();
    ends(b"+OK\r\n", cmd("CLIENT NOPE").error()).unwrap_err();
    let error = compare(cmd("PING"), b"+PONG\r\n-ERR more\r\n", b"+PONG\r\n").unwrap_err();
    assert!(error.contains("and more after it") && error.contains("PING"), "{error}");
}

#[test]
fn own_requests_must_be_sent_and_succeed() {
    let good = || server(|_, _| say(b"$0\r\n\r\n"));
    let bad = || server(|_, _| say(b"-ERR no\r\n"));
    let declared = [("INFO", Covers::Success(&[]))];
    // Errors that the case ignores count as well.
    let asks = own("the_case", |own| {
        let conn = own.open(own.trove)?;
        let _ = own.ask(conn, &words("INFO"));
        Ok(())
    }, &declared);
    run(&asks, good(), good()).unwrap();
    assert!(run(&asks, bad(), good()).unwrap_err().contains("INFO"));
    run(&asks, server(|_, _| Say::End(b"")), good()).unwrap_err();
    let silent = own("the_case", |_| Ok(()), &declared);
    run(&silent, good(), good()).unwrap_err();
    let twice = own("the_case", |own| {
        let conn = own.open(own.trove)?;
        let _ = (own.ask(conn, &words("INFO")), own.ask(conn, &words("INFO")));
        Ok(())
    }, &declared);
    let count = std::sync::atomic::AtomicU8::new(0);
    let reads_one = own("the_case", |own| {
        let conn = own.open(own.trove)?;
        own.send(conn, &[words("INFO"), words("INFO")])?;
        own.read(conn).map(|_| ())
    }, &declared);
    run(&reads_one, good(), good()).unwrap_err();
    // The first reply too many is not taken for the second.
    let asks_twice = own("the_case", |own| {
        let conn = own.open(own.trove)?;
        own.ask(conn, &words("PING"))?;
        own.ask(conn, &words("INFO")).map(|_| ())
    }, &declared);
    let error = run(&asks_twice, server(|args, _| if args[0] == "PING" { say(b"+PONG\r\n+OK\r\n") } else { Say::End(b"") }), good()).unwrap_err();
    assert!(error.contains("an unread reply"), "{error}");
    let gets_two = own("the_case", |own| {
        let conn = own.open(own.trove)?;
        own.ask(conn, &words("INFO")).map(|_| ())
    }, &declared);
    run(&gets_two, server(|_, _| say(b"+OK\r\n+OK\r\n")), good()).unwrap_err();
    let fails_later = server(move |_, _| say(if count.fetch_add(1, Ordering::SeqCst) == 0 { b"$0\r\n\r\n" } else { b"-ERR no\r\n" }));
    run(&twice, fails_later, good()).unwrap_err();
    let count = std::sync::atomic::AtomicU8::new(0);
    let ends_later = server(move |_, _| if count.fetch_add(1, Ordering::SeqCst) == 0 { say(b"$0\r\n\r\n") } else { Say::End(b"$5\r\nab") });
    run(&twice, ends_later, good()).unwrap_err();
    let asks_the_other = own("the_case", |own| {
        let conn = own.open(own.reference)?;
        own.ask(conn, &words("INFO")).map(|_| ())
    }, &declared);
    run(&asks_the_other, good(), good()).unwrap_err();
    let reads_another_reply = own("the_case", |own| {
        let conn = own.open(own.trove)?;
        own.send_raw(conn, b"PING\r\n")?;
        own.ask(conn, &words("INFO")).map(|_| ())
    }, &declared);
    run(&reads_another_reply, good(), good()).unwrap_err();

    // The end of the connection is not enough for SHUTDOWN, and a reply is wrong.
    let declared = [("SHUTDOWN", Covers::Success(&[]))];
    let ends = || server(|_, _| Say::End(b""));
    let only_asks = own("the_case", |own| own.open(own.trove).and_then(|conn| own.ask(conn, &words("SHUTDOWN"))).map(|_| ()), &declared);
    run(&only_asks, ends(), ends()).unwrap_err();
    let checks = own("the_case", |own| {
        let conn = own.open(own.trove)?;
        own.ask(conn, &words("SHUTDOWN"))?;
        own.shut_down(&words("SHUTDOWN"));
        Ok(())
    }, &declared);
    run(&checks, ends(), ends()).unwrap();
    let does_not_ask = own("the_case", |own| Ok(own.shut_down(&words("SHUTDOWN"))), &declared);
    run(&does_not_ask, ends(), ends()).unwrap_err();
    run(&checks, good(), good()).unwrap_err();
}

/// The reply of a real command, with the lists that have no order turned around if `turned`, and
/// with only the subcommands that Trove supports if `ours`
fn described(name: &str, docs: bool, turned: bool, ours: bool) -> Reply {
    fn change(reply: &Reply, turned: bool, keep: &dyn Fn(&Reply) -> bool) -> Reply {
        let next = |reply: &Reply| change(reply, turned, keep);
        match reply {
            // Flags and categories are simple strings. Of tips, history and key specifications the order counts.
            Reply::Set(items) => {
                let mut items: Vec<Reply> = items.iter().map(next).collect();
                if turned && matches!(items.first(), Some(Reply::Text(_))) {
                    items.reverse();
                }
                Reply::Set(items)
            }
            Reply::Array(items) => {
                let kept = items.iter().filter(|item| !matches!(item, Reply::Array(parts) if parts.len() == 10 && !keep(&parts[0])));
                Reply::Array(kept.map(next).collect())
            }
            Reply::Map(pairs) => Reply::Map(pairs.iter().filter(|(key, _)| keep(key)).map(|(key, value)| (key.clone(), next(value))).collect()),
            other => other.clone(),
        }
    }
    let command = metadata::find(name.as_bytes()).unwrap();
    let keep = |name: &Reply| match name {
        Reply::Bulk(name) if ours && name.contains(&b'|') => trove_core::commands::handler(std::str::from_utf8(name).unwrap()).is_some(),
        _ => true,
    };
    change(if docs { &command.docs } else { &command.info }, turned, &keep)
}

fn encoded(reply: Reply, version: RespVersion) -> Say {
    let (mut writer, mut out) = (ReplyWriter::new(reply, version), BytesMut::new());
    while !writer.fill(&mut out, usize::MAX) {}
    Say::Reply(out.to_vec())
}

#[test]
fn replies_of_command_without_order_and_unsupported_commands() {
    let info = |name, turned, ours| described(name, false, turned, ours);
    let docs = |name: &'static str, turned, ours| (Reply::Bulk(name.into()), described(name, true, turned, ours));
    let check = |request: &str, trove: Reply, reference: Reply| {
        let serve = |reply: Reply| server(move |_, version| encoded(reply.clone(), version));
        run(&steps("the_case", vec![cmd(request).command()]), serve(trove), serve(reference))
    };
    let ours = || Reply::Array(vec![info("set", true, true), info("client", true, true)]);
    let theirs = || Reply::Array(vec![info("client", false, false), info("acl", false, false), info("set", false, false)]);
    check("COMMAND", ours(), theirs()).unwrap();
    check("COMMAND INFO", ours(), theirs()).unwrap();
    // With names the order counts, and what is not supported is null.
    let named = || Reply::Array(vec![info("client", true, true), Reply::Null, info("set", true, true)]);
    check("COMMAND INFO client acl set", named(), theirs()).unwrap();
    check("COMMAND INFO client acl set", ours(), theirs()).unwrap_err();
    let in_order = |infos: [Reply; 3]| check("COMMAND INFO client acl set", Reply::Array(infos.into()), theirs());
    in_order([info("set", true, true), Reply::Null, info("client", true, true)]).unwrap_err();
    in_order([Reply::Null, info("client", true, true), info("set", true, true)]).unwrap_err();
    // Null only for what is not supported
    in_order([info("client", true, true), Reply::Null, Reply::Null]).unwrap_err();
    in_order([info("client", true, true), info("acl", true, true), info("set", true, true)]).unwrap_err();
    // The position of the first, the last key and the step, and the key specifications
    for part in [3, 4, 5, 8] {
        let Reply::Array(mut parts) = info("set", true, true) else { panic!() };
        match &mut parts[part] {
            Reply::Int(position) => *position += 1,
            Reply::Set(specs) => specs.clear(),
            other => panic!("{other:?}"),
        }
        in_order([info("client", true, true), Reply::Null, Reply::Array(parts)]).unwrap_err();
    }
    // What Trove has too much or too little
    check("COMMAND", Reply::Array(vec![info("set", true, true)]), theirs()).unwrap_err();
    check("COMMAND", theirs(), theirs()).unwrap_err();
    check("COMMAND", Reply::Array(vec![info("set", true, true), info("client", true, true), Reply::Null]), theirs()).unwrap_err();
    check("COMMAND", Reply::Array(vec![info("set", true, true), info("client", true, false)]), theirs()).unwrap_err();

    let ours = || Reply::Map(vec![docs("set", true, true), docs("client", true, true)]);
    let theirs = || Reply::Map(vec![docs("client", false, false), docs("acl", false, false), docs("set", false, false)]);
    check("COMMAND DOCS", ours(), theirs()).unwrap();
    check("COMMAND DOCS client acl set", ours(), theirs()).unwrap_err();
    check("COMMAND DOCS client acl set", Reply::Map(vec![docs("client", true, true), docs("set", true, true)]), theirs()).unwrap();
    check("COMMAND DOCS", Reply::Map(vec![docs("set", true, true), docs("client", true, false)]), theirs()).unwrap_err();
    let flat = |more: &[u8]| [b"*", more, b"$3\r\nset\r\n*0\r\n"].concat();
    let odd = [flat(b"3\r\n"), b"$1\r\nx\r\n".to_vec()].concat();
    let (even, odd) = (flat(b"2\r\n"), odd);
    run(&steps("the_case", vec![cmd("COMMAND DOCS").command()]).resp2(), server(move |_, _| say(&odd)), server(move |_, _| say(&even))).unwrap_err();
    // Errors are compared as they are.
    compare(cmd("COMMAND").command(), b"-ERR a\r\n", b"-ERR b\r\n").unwrap_err();
}
