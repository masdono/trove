//! Requests as clients send them: every input gives the same result whole and split at any byte.
use bytes::{Bytes, BytesMut};
use trove_protocol::{Limits, ProtocolError, RequestParser};

const GIB: usize = 1 << 30;

type Parsed = (Vec<Vec<Bytes>>, Option<ProtocolError>);

/// Feeds the pieces one after another and collects the requests up to the first error.
fn feed<'a>(pieces: impl IntoIterator<Item = &'a [u8]>, logged_in: bool, max_request: usize) -> Parsed {
    let (mut parser, mut buf, mut requests) = (RequestParser::new(), BytesMut::new(), Vec::new());
    for piece in pieces {
        buf.extend_from_slice(piece);
        loop {
            match parser.next(&mut buf, &Limits { logged_in, max_request }) {
                Ok(Some(request)) => requests.push(request),
                Ok(None) => break,
                Err(error) => return (requests, Some(error)),
            }
        }
    }
    (requests, None)
}

fn check(input: &[u8], logged_in: &[bool], requests: &[&[&[u8]]], error: Option<&[u8]>) {
    check_max(input, logged_in, GIB, requests, error);
}

fn check_max(input: &[u8], logged_in: &[bool], max: usize, requests: &[&[&[u8]]], error: Option<&[u8]>) {
    let shown = String::from_utf8_lossy(&input[..input.len().min(60)]);
    let expected: Parsed = (
        requests.iter().map(|r| r.iter().map(|a| Bytes::copy_from_slice(a)).collect()).collect(),
        error.map(|e| ProtocolError([b"Protocol error: ", e].concat().into())),
    );
    for &login in logged_in {
        assert_eq!(feed([input], login, max), expected, "{shown:?}, login {login}, whole");
        assert_eq!(feed(input.chunks(1), login, max), expected, "{shown:?}, login {login}, byte by byte");
        // Long inputs are one byte repeated, so between the ends and the limit of 64 KiB every 97th split is enough;
        // all of them would take minutes. The run byte by byte above stops at each position anyway.
        let every = |at: usize| at < 100 || at + 100 > input.len() || at.abs_diff(65_536) < 5 || at % 97 == 0;
        for at in (1..input.len()).filter(|at| every(*at)) {
            let (a, b) = input.split_at(at);
            assert_eq!(feed([a, b], login, max), expected, "{shown:?}, login {login}, split at {at}");
        }
    }
}

fn array(args: &[&[u8]]) -> Vec<u8> {
    let mut raw = format!("*{}\r\n", args.len()).into_bytes();
    for arg in args {
        raw.extend([format!("${}\r\n", arg.len()).as_bytes(), arg, b"\r\n"].concat());
    }
    raw
}

#[test]
fn arrays() {
    check(b"*2\r\n$3\r\nGET\r\n$2\r\n\x00\xff\r\n", &[true], &[&[b"GET", b"\x00\xff"]], None);
    let odd = b"\x00\r\n\xff";
    for args in [&[&b"SET"[..], b"k", odd][..], &[b"AUTH", odd], &[b"HELLO", b"3", b"AUTH", b"default", odd], &[b"GET", b""]] {
        check(&array(args), &[true, false], &[args], None);
    }
    check(b"*0\r\n*-2\r\nPING\r\n", &[true], &[&[b"PING"]], None);
    // The bytes after a header's CR and after an argument are not looked at.
    check(b"*1\r\n$1\r\naXY*1\r\n$4\r\nPING\r\n", &[true], &[&[b"a"], &[b"PING"]], None);
    check(b"*1\rX$4\rYPING\r\n", &[true], &[&[b"PING"]], None);
}

#[test]
fn inline() {
    check(b"set \"a b\" 'c\\'d' \"\\x41\\n\"\r\n", &[true], &[&[b"set", b"a b", b"c'd", b"A\n"]], None);
    check(b"\r\n \t\n\x0bECHO a\x0bb\n", &[true, false], &[&[b"ECHO", b"a\x0bb"]], None);
    check(b"e a\"b c\" \"\" a\\ \"\\xzz\\q\\a\"\r\n", &[true], &[&[b"e", b"ab c", b"", b"a\\", b"xzzq\x07"]], None);
    check(b"e a\0b \xff\r\n", &[true], &[&[b"e", b"a\0b", b"\xff"]], None);
    for raw in [&b"SET k \"x\r\n"[..], b"SET k 'x\r\n", b"SET k \"x\"y\r\n", b"SET k 'x'y\r\n", b"SET k \"x\\\r\n"] {
        check(raw, &[true], &[], Some(b"unbalanced quotes in request"));
    }
}

#[test]
fn malformed_headers() {
    check(b"PING\r\n*1\r\n$-1\r\n", &[true], &[&[b"PING"]], Some(b"invalid bulk length"));
    check(b"*1\r\n:1\r\n", &[true], &[], Some(b"expected '$', got ':'"));
    check(b"*1\r\n\xff1\r\n", &[true], &[], Some(b"expected '$', got '\xff'"));
    for number in ["", "+1", "01", "-0", "-", "1 ", "x", "99999999999999999999"] {
        check(format!("*{number}\r\n").as_bytes(), &[true, false], &[], Some(b"invalid multibulk length"));
        check(format!("*1\r\n${number}\r\n").as_bytes(), &[true, false], &[], Some(b"invalid bulk length"));
    }
}

#[test]
fn limits() {
    let unauthenticated = Some(&b"unauthenticated multibulk length"[..]);
    let invalid = Some(&b"invalid multibulk length"[..]);
    check(b"*10\r\n", &[false], &[], None);
    check(b"*11\r\n", &[false], &[], unauthenticated);
    check(b"*1048576\r\n", &[true], &[], None);
    check(b"*1048577\r\n", &[false], &[], unauthenticated);
    check(b"*1048577\r\n", &[true], &[], invalid);
    check(b"*2147483647\r\n", &[false], &[], unauthenticated);
    check(b"*2147483648\r\n", &[false], &[], invalid);
    check(b"*2\r\n$16384\r\n", &[false], &[], None);
    check(b"*2\r\n$16385\r\n", &[false], &[], Some(b"unauthenticated bulk length"));
    check(b"*2\r\n$536870912\r\n", &[true], &[], None);
    check(b"*2\r\n$536870913\r\n", &[true, false], &[], Some(b"invalid bulk length"));
}

#[test]
fn endless_lines() {
    let both = [true, false];
    let digits = b"1".repeat(70_000);
    for end in [&b""[..], b"\r\n"] {
        check(&[b"*", &digits[..], end].concat(), &both, &[], Some(b"too big mbulk count string"));
        check(&[b"*2\r\n$", &digits[..], end].concat(), &both, &[], Some(b"too big bulk count string"));
        let line = b"x".repeat(65_536);
        check(&[&line[..], b"x", end].concat(), &both, &[], Some(b"too big inline request"));
    }
    let line = b"x".repeat(65_536);
    for end in [&b"\n"[..], b"\r\n"] {
        check(&[&line[..], end].concat(), &both, &[&[&line]], None);
    }
    check(&[&line[..], b"\rx"].concat(), &both, &[], Some(b"too big inline request"));
}

#[test]
fn whole_request_limit() {
    let max = 65_536;
    let value = vec![b'v'; max - array(&[b"SET", b"k", b""]).len() - 4];
    let exact = array(&[b"SET", b"k", &value]);
    assert_eq!(exact.len(), max);
    let args: &[&[u8]] = &[b"SET", b"k", &value];
    // Each request is counted by itself.
    check_max(&[&exact[..], &exact].concat(), &[true], max, &[args, args], None);
    // Refused at the header, before any byte of the value.
    let too_large = Some(&b"request too large"[..]);
    let header = format!("*3\r\n$3\r\nSET\r\n$1\r\nk\r\n${}\r\n", value.len() + 1);
    check_max(header.as_bytes(), &[true], max, &[], too_large);
    // An argument more, when the request is full already.
    check_max(&[b"*4", &exact[2..], b"$0\r\n"].concat(), &[true], max, &[], too_large);
    check_max(&[&vec![b'x'; max][..], b"\n"].concat(), &[true], max, &[], too_large);
}

#[test]
fn login_may_change_between_two_requests_in_the_buffer() {
    let mut buf = BytesMut::from(&b"AUTH pw\r\n*2\r\n$3\r\nGET\r\n$16385\r\n"[..]);
    let mut parser = RequestParser::new();
    let mut next = |logged_in| parser.next(&mut buf, &Limits { logged_in, max_request: GIB });
    assert_eq!(next(false), Ok(Some(vec!["AUTH".into(), "pw".into()])));
    assert_eq!(next(true), Ok(None));
}

#[test]
fn small_pieces_are_not_scanned_again() {
    let raw = [array(&vec![&b"a"[..]; 200_000]), array(&[&vec![b'v'; 20_000_000]])].concat();
    let started = std::time::Instant::now();
    let mut pieces = raw.chunks(16).inspect(|_| assert!(started.elapsed().as_secs() < 20, "quadratic"));
    let (requests, error) = feed(&mut pieces, true, GIB);
    assert_eq!((requests.len(), error), (2, None));
    assert_eq!(requests[1][0].len(), 20_000_000);
}
