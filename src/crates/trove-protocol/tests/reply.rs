//! Replies on the wire, whole and in pieces.
use bytes::{Bytes, BytesMut};
use trove_protocol::{Reply, ReplyWriter, RespVersion::{self, V2, V3}};

fn write(reply: &Reply, version: RespVersion, max: usize) -> Vec<u8> {
    let (mut writer, mut sent, mut out) = (ReplyWriter::new(reply.clone(), version), Vec::new(), BytesMut::new());
    loop {
        let done = writer.fill(&mut out, max);
        assert!(done || !out.is_empty(), "no progress");
        sent.extend_from_slice(&out);
        out.clear();
        if done {
            return sent;
        }
    }
}

fn bulk(text: &'static str) -> Reply {
    Reply::Bulk(text.into())
}

fn nested() -> Reply {
    Reply::Array(vec![
        Reply::Map(vec![
            (bulk("k"), Reply::Set(vec![Reply::Int(-5), Reply::Null, Reply::Array(vec![])])),
            (Reply::Array(vec![Reply::NullArray]), Reply::Map(vec![])),
        ]),
        Reply::Verbatim("abcd".into()),
        Reply::Error("ERR x".into()),
        bulk("a value that is longer than seven bytes"),
    ])
}

#[test]
fn every_kind() {
    let cases: Vec<(Reply, &[u8], &[u8])> = vec![
        (Reply::Status("OK"), b"+OK\r\n", b"+OK\r\n"),
        (Reply::Text("hi".into()), b"+hi\r\n", b"+hi\r\n"),
        (Reply::Error(Bytes::from_static(b"ERR \xff\r\nx")), b"-ERR \xff  x\r\n", b"-ERR \xff  x\r\n"),
        (Reply::Int(i64::MIN), b":-9223372036854775808\r\n", b":-9223372036854775808\r\n"),
        (Reply::Bulk(Bytes::from_static(b"\0\r\n\xff")), b"$4\r\n\0\r\n\xff\r\n", b"$4\r\n\0\r\n\xff\r\n"),
        (bulk(""), b"$0\r\n\r\n", b"$0\r\n\r\n"),
        (Reply::Verbatim("abcd".into()), b"$4\r\nabcd\r\n", b"=8\r\ntxt:abcd\r\n"),
        (Reply::Null, b"$-1\r\n", b"_\r\n"),
        (Reply::NullArray, b"*-1\r\n", b"_\r\n"),
        (Reply::Array(vec![Reply::Int(1), Reply::Null]), b"*2\r\n:1\r\n$-1\r\n", b"*2\r\n:1\r\n_\r\n"),
        (Reply::Array(vec![]), b"*0\r\n", b"*0\r\n"),
        (Reply::Set(vec![Reply::Int(1)]), b"*1\r\n:1\r\n", b"~1\r\n:1\r\n"),
        (Reply::Map(vec![(bulk("a"), Reply::Int(1)), (bulk("b"), Reply::Int(2))]),
            b"*4\r\n$1\r\na\r\n:1\r\n$1\r\nb\r\n:2\r\n", b"%2\r\n$1\r\na\r\n:1\r\n$1\r\nb\r\n:2\r\n"),
        (nested(),
            b"*4\r\n*4\r\n$1\r\nk\r\n*3\r\n:-5\r\n$-1\r\n*0\r\n*1\r\n*-1\r\n*0\r\n$4\r\nabcd\r\n-ERR x\r\n$39\r\na value that is longer than seven bytes\r\n",
            b"*4\r\n%2\r\n$1\r\nk\r\n~3\r\n:-5\r\n_\r\n*0\r\n*1\r\n_\r\n%0\r\n=8\r\ntxt:abcd\r\n-ERR x\r\n$39\r\na value that is longer than seven bytes\r\n"),
    ];
    // Shared, each is written as it is by itself.
    let shared = cases.clone().into_iter().map(|(reply, resp2, resp3)| (Reply::Shared(Box::leak(Box::new(reply))), resp2, resp3));
    for (reply, resp2, resp3) in cases.clone().into_iter().chain(shared) {
        for (version, expected) in [(V2, resp2), (V3, resp3)] {
            for max in [1, 7, 65_536] {
                let sent = write(&reply, version, max);
                assert_eq!(sent.escape_ascii().to_string(), expected.escape_ascii().to_string(), "{reply:?} max {max}");
            }
            assert_eq!(reply.encoded_len(version, usize::MAX), expected.len(), "{reply:?}");
            let (mut writer, mut out) = (ReplyWriter::new(reply.clone(), version), BytesMut::new());
            assert!(writer.fill(&mut out, expected.len()), "complete, but not said so: {reply:?}");
        }
    }
}

#[test]
fn large_values_are_written_and_counted_in_pieces() {
    let (mib, max) = (1 << 20, 65_536);
    let value = Bytes::from(vec![b'v'; mib]);
    let reply = Reply::Array(vec![Reply::Bulk(value); 10_000]);
    let piece = "$1048576\r\n".len() + mib + 2;
    let total = "*10000\r\n".len() + 10_000 * piece;
    assert_eq!(reply.encoded_len(V2, usize::MAX), total);
    assert_eq!(reply.encoded_len(V2, max), max);

    let (mut writer, mut out, mut sent) = (ReplyWriter::new(reply, V2), BytesMut::new(), 0);
    loop {
        let done = writer.fill(&mut out, max);
        assert!(out.len() <= max + 65_536 && out.capacity() <= 4 * max, "{} of {}", out.len(), out.capacity());
        sent += out.len();
        out.clear();
        if done {
            break;
        }
    }
    assert_eq!(sent, total);
}

#[test]
fn fill_appends_and_a_full_buffer_stays_as_it_is() {
    let mut writer = ReplyWriter::new(Reply::Status("OK"), V2);
    let mut out = BytesMut::from("earlier");
    assert!(!writer.fill(&mut out, 7));
    assert_eq!(out, "earlier");
    assert!(writer.fill(&mut out, 100));
    assert_eq!(out, "earlier+OK\r\n");
}
