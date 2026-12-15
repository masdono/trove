//! A frame must decode to the same value however TCP splits it.
use bytes::BytesMut;
use trove_protocol::{Decoder, RespDecoder, RespFrame};

const FRAMES: &[&[u8]] = &[
    b"+OK\r\n",
    b"+\r\n",
    b"-ERR bad\r\n",
    b":-42\r\n",
    b"$5\r\na\0\r\nb\r\n",
    b"$0\r\n\r\n",
    b"$-1\r\n",
    b"*3\r\n$3\r\nSET\r\n$1\r\nk\r\n$3\r\n$+*\r\n",
    b"*2\r\n*1\r\n:1\r\n*-1\r\n",
    b"_\r\n",
    b"#t\r\n",
    b",1.5\r\n",
    b"!5\r\nERR x\r\n",
    b"=7\r\ntxt:abc\r\n",
    b"%1\r\n+a\r\n$2\r\nhi\r\n",
    b"~2\r\n:1\r\n:2\r\n",
    b">2\r\n+m\r\n$1\r\nx\r\n",
];

#[test]
fn every_split_point_decodes_like_the_whole_frame() {
    for raw in FRAMES {
        let mut whole = BytesMut::from(*raw);
        let expected = RespDecoder::new().decode(&mut whole).unwrap().expect("whole frame");
        assert!(whole.is_empty(), "left over bytes for {raw:?}");

        for split in 1..raw.len() {
            let mut decoder = RespDecoder::new();
            let mut buf = BytesMut::from(&raw[..split]);
            assert!(decoder.decode(&mut buf).unwrap().is_none(), "{raw:?} early at {split}");
            assert_eq!(&buf[..], &raw[..split], "{raw:?} consumed a partial frame at {split}");
            buf.extend_from_slice(&raw[split..]);
            let got = decoder.decode(&mut buf).unwrap().expect("completed frame");
            assert_eq!(format!("{got:?}"), format!("{expected:?}"), "{raw:?} split at {split}");
            assert!(buf.is_empty());
        }
    }
}

/// Recorded from the real server, version 7.2.17: GET and BLPOP without a result, and XINFO GROUPS. The values are written by hand.
#[test]
fn recorded_replies_decode_to_the_right_values() {
    let text = |s: &'static str| RespFrame::bulk_string(s);
    let int = RespFrame::integer;
    let groups = b"*1\r\n%6\r\n$4\r\nname\r\n$1\r\ng\r\n$9\r\nconsumers\r\n:0\r\n$7\r\npending\r\n:0\r\n\
        $17\r\nlast-delivered-id\r\n$3\r\n0-0\r\n$12\r\nentries-read\r\n_\r\n$3\r\nlag\r\n:1\r\n";
    let cases: [(&[u8], RespFrame); 4] = [
        (b"$-1\r\n", RespFrame::BulkString(None)),
        (b"*-1\r\n", RespFrame::Array(None)),
        (b"_\r\n", RespFrame::Null),
        (groups, RespFrame::array([RespFrame::map([
            (text("name"), text("g")),
            (text("consumers"), int(0)),
            (text("pending"), int(0)),
            (text("last-delivered-id"), text("0-0")),
            (text("entries-read"), RespFrame::Null),
            (text("lag"), int(1)),
        ])])),
    ];
    for (raw, expected) in cases {
        for split in 0..raw.len() {
            let (mut decoder, mut buf) = (RespDecoder::unlimited(), BytesMut::from(&raw[..split]));
            assert!(decoder.decode(&mut buf).unwrap().is_none());
            buf.extend_from_slice(&raw[split..]);
            assert_eq!(decoder.decode(&mut buf).unwrap(), Some(expected.clone()), "{raw:?} split at {split}");
            assert!(buf.is_empty());
        }
    }
}

#[test]
fn unlimited_takes_replies_that_the_limits_refuse() {
    let header = &b"$536870913\r\nabc"[..];
    assert!(RespDecoder::new().decode(&mut BytesMut::from(header)).is_err());
    assert!(RespDecoder::unlimited().decode(&mut BytesMut::from(header)).unwrap().is_none());

    let count = 1_048_577;
    let raw = [format!("*{count}\r\n").as_bytes(), &b":1\r\n".repeat(count)].concat();
    assert!(RespDecoder::new().decode(&mut BytesMut::from(&raw[..])).is_err());
    let Some(RespFrame::Array(Some(items))) = RespDecoder::unlimited().decode(&mut BytesMut::from(&raw[..])).unwrap() else {
        panic!("no array");
    };
    assert_eq!(items.len(), count);

    let raw = &b"*2\r\n$4\r\naaaa\r\n$4\r\nbbbb\r\n"[..];
    assert!(RespDecoder::with_max_frame_size(20).decode(&mut BytesMut::from(raw)).is_err());
    assert!(RespDecoder::unlimited().decode(&mut BytesMut::from(raw)).unwrap().is_some());
}

#[test]
fn lengths_that_overflow_are_errors() {
    for kind in ["$", "!", "=", "*", "~", ">", "%", "|"] {
        for len in [u64::MAX, u64::MAX - 1, i64::MAX as u64 + 1] {
            let raw = format!("{kind}{len}\r\n");
            assert!(RespDecoder::unlimited().decode(&mut BytesMut::from(&raw[..])).is_err(), "{raw}");
        }
        // Fits, but must neither overflow later nor reserve memory.
        let raw = format!("*1\r\n{kind}{}\r\n", i64::MAX);
        assert!(RespDecoder::unlimited().decode(&mut BytesMut::from(&raw[..])).unwrap().is_none(), "{raw}");
    }
}

#[test]
fn negative_lengths_other_than_minus_one_are_errors() {
    for raw in [&b"$-2\r\n"[..], b"*-2\r\n", b"%-2\r\n"] {
        assert!(RespDecoder::new().decode(&mut BytesMut::from(raw)).is_err(), "{raw:?}");
    }
}

#[test]
fn byte_by_byte_pipeline_decodes_every_frame() {
    let mut decoder = RespDecoder::new();
    let mut buf = BytesMut::new();
    let mut decoded = 0;
    for byte in FRAMES.concat() {
        buf.extend_from_slice(&[byte]);
        while decoder.decode(&mut buf).unwrap().is_some() {
            decoded += 1;
        }
    }
    assert_eq!(decoded, FRAMES.len());
    assert!(buf.is_empty());
}

#[test]
fn large_array_in_small_reads_is_not_quadratic() {
    let count = 200_000;
    let mut raw = format!("*{count}\r\n").into_bytes();
    raw.extend(b":1\r\n".repeat(count));
    let started = std::time::Instant::now();
    let mut decoder = RespDecoder::new();
    let mut buf = BytesMut::new();
    let mut frame = None;
    for chunk in raw.chunks(16) {
        buf.extend_from_slice(chunk);
        frame = decoder.decode(&mut buf).unwrap();
        // Rescanning takes minutes here, resuming well under a second.
        assert!(started.elapsed().as_secs() < 20, "decoder rescans the whole array");
    }
    assert!(frame.is_some());
}

#[test]
fn nesting_is_limited() {
    let nested = |depth: usize| [b"*1\r\n".repeat(depth), b":1\r\n".to_vec()].concat();
    assert!(RespDecoder::new().decode(&mut BytesMut::from(&nested(60)[..])).unwrap().is_some());
    assert!(RespDecoder::new().decode(&mut BytesMut::from(&nested(65)[..])).is_err());
}

#[test]
fn bad_bulk_terminator_fails_before_the_array_is_complete() {
    assert!(RespDecoder::new().decode(&mut BytesMut::from(&b"*2\r\n$1\r\naXX"[..])).is_err());
}
