use super::BINARY;
use crate::case::*;

/// Far in the future, in seconds and in milliseconds
const LATER: u64 = 4_000_000_000;
const LATER_MS: u64 = LATER * 1000;

pub fn cases() -> Vec<Case> {
    vec![
        steps("get", vec![cmd("GET k").ok(&[]), cmd("SET k v"), cmd("GET k").ok(&[]), cmd("GET").wrong_count(), cmd("GET a b").wrong_count()]),
        steps("set", vec![cmd("SET k v").ok(&[]), cmd("GET k"), cmd("TTL k"), cmd("SET k").wrong_count(), cmd("SET").wrong_count()]),
        steps(
            "binary",
            BINARY
                .iter()
                .flat_map(|text| {
                    [
                        args(&[b"SET", *text, *text]).ok(&[]),
                        args(&[b"GET", *text]).ok(&[]),
                        args(&[b"DEL", *text]),
                        args(&[b"MSET", *text, *text, b"other", *text]).ok(&[]),
                        args(&[b"MGET", *text, b"other", b"none"]).ok(&[]),
                        args(&[b"SET", *text, b"new", b"GET"]).ok(&["GET"]),
                        args(&[b"TTL", *text]).ok(&[]),
                        args(&[b"PTTL", *text]).ok(&[]),
                        args(&[b"DEL", *text]).ok(&[]),
                        args(&[b"GET", *text]).ok(&[]),
                    ]
                })
                .collect(),
        ),
        steps("binary_keys", {
            // All at once, so that no key can stand for another
            let pairs = (b'0'..).zip(BINARY).flat_map(|(value, key)| [key.to_vec(), vec![value]]);
            let all = || args(&[&[b"MGET".to_vec()][..], &BINARY.map(|key| key.to_vec())].concat());
            vec![args(&[b"MSET".to_vec()].into_iter().chain(pairs).collect::<Vec<_>>()), all(), args(&[&b"DEL"[..], b"\0"]), all(), args(&[&b"DEL"[..], b"", b"\xff"]), all()]
        }),
        steps(
            "numbers_as_text",
            ["7", "-7", "007", "+5", "-0", "9223372036854775807", "9223372036854775808", "1.0"]
                .iter()
                .flat_map(|text| [cmd(&format!("SET k {text}")), cmd("GET k")])
                .collect(),
        ),
        steps(
            "set_expiry",
            vec![
                cmd("SET k 1 EX 100").ok(&["EX"]),
                cmd("TTL k").deadline(0, Ttl::In(100_000)),
                cmd("PTTL k").deadline(0, Ttl::In(100_000)),
                cmd("SET k 2 px 100400").ok(&["PX"]),
                cmd("TTL k").deadline(3, Ttl::In(100_400)),
                cmd("PTTL k").deadline(3, Ttl::In(100_400)),
                cmd(&format!("SET k 3 EXAT {LATER}")).ok(&["EXAT"]),
                cmd("PTTL k").deadline(6, Ttl::At(LATER_MS)),
                cmd(&format!("SET k 4 PXAT {}", LATER_MS + 1)).ok(&["PXAT"]),
                cmd("PTTL k").deadline(8, Ttl::At(LATER_MS + 1)),
                cmd("SET k 5 KEEPTTL").ok(&["KEEPTTL"]),
                cmd("GET k"),
                cmd("PTTL k").deadline(8, Ttl::At(LATER_MS + 1)),
                cmd("SET k 6"),
                cmd("PTTL k"),
                cmd("SET new 1 KEEPTTL KEEPTTL").ok(&["KEEPTTL"]),
                cmd("PTTL new"),
                // The last one counts.
                cmd("SET k 7 EX 1 EX 200").ok(&["EX"]),
                cmd("PTTL k").deadline(17, Ttl::In(200_000)),
            ],
        ),
        steps(
            "set_expired",
            vec![
                cmd("SET k old PXAT 1").ok(&["PXAT"]),
                cmd("GET k"),
                cmd("PTTL k"),
                cmd("SET k old EXAT 1").ok(&["EXAT"]),
                cmd("SET k new NX KEEPTTL GET").ok(&["NX", "KEEPTTL", "GET"]),
                cmd("GET k"),
                cmd("PTTL k"),
            ],
        ),
        steps(
            "set_nx",
            vec![
                cmd("SET k 1 NX PX 100000").ok(&["NX", "PX"]),
                cmd("GET k"),
                cmd("PTTL k").deadline(0, Ttl::In(100_000)),
                // Refused: value and deadline stay.
                cmd("SET k 2 PX 500000 NX"),
                cmd("GET k"),
                cmd("PTTL k").deadline(0, Ttl::In(100_000)),
                cmd("SET k 3 nx nx"),
                cmd("SET k 3 NX GET").ok(&["GET"]),
                cmd("SET none 3 NX GET").ok(&["NX", "GET"]),
                cmd("MGET k none"),
            ],
        ),
        steps(
            "set_xx",
            vec![
                cmd("SET k 1 XX EX 100"),
                cmd("GET k"),
                cmd("TTL k"),
                cmd("SET k 2 XX GET"),
                cmd("GET k"),
                cmd("SET k 3"),
                cmd("SET k 4 XX EX 100").ok(&["XX", "EX"]),
                cmd("GET k"),
                cmd("PTTL k").deadline(6, Ttl::In(100_000)),
                cmd("SET k 5 XX GET KEEPTTL").ok(&["XX", "GET", "KEEPTTL"]),
                cmd("GET k"),
                cmd("PTTL k").deadline(6, Ttl::In(100_000)),
            ],
        ),
        steps(
            "set_get",
            vec![cmd("SET k 1 GET").ok(&["GET"]), cmd("SET k 2 get").ok(&["GET"]), cmd("SET k 3 GET PX 100000 GET").ok(&["GET", "PX"]), cmd("GET k"), cmd("PTTL k").deadline(2, Ttl::In(100_000))],
        ),
        steps("set_forbidden_pairs", forbidden_pairs()),
        steps(
            "set_errors",
            [
                "PERSIST", "EX", "PX", "EX x", "EX x BAD", "EX 0", "EX -1", "EX 0 NX", "GET EX 0", "PX 0", "EXAT 0", "PXAT 0", "PXAT -1", "EX +5", "EX 05", "EX 1.5", "EX ",
                "EX 9223372036854775807", "EX 9223372036854775", "EX 9223372036854775808", "PX 9223372036854775807", "EXAT 9223372036854776", "NXX", "",
            ]
            .map(|options| cmd(&format!("SET k new {options}")))
            .into_iter()
            .chain([args(&["SET", "k", "new", "EX", " 5"]), cmd("GET k")])
            .collect(),
        ),
        steps(
            "set_largest_deadline",
            vec![
                cmd("SET k v PXAT 9223372036854775807").ok(&["PXAT"]),
                cmd("GET k"),
                cmd("PTTL k").deadline(0, Ttl::At(i64::MAX as u64)),
                cmd("TTL k").deadline(0, Ttl::At(i64::MAX as u64)),
                cmd("SET k v EXAT 9223372036854775").ok(&["EXAT"]),
                cmd("PTTL k").deadline(4, Ttl::At(9_223_372_036_854_775_000)),
                // An option ends at a zero byte.
                args(&["SET", "k", "new", "NX\0zz"]),
                cmd("GET k"),
            ],
        ),
        steps(
            "mget",
            vec![
                cmd("SET a 1"),
                cmd("SET old 1 PXAT 1"),
                cmd("MGET a none a old").ok(&[]),
                cmd("MGET none").ok(&[]),
                cmd("MGET").wrong_count(),
            ],
        ),
        steps(
            "mset",
            vec![
                cmd("SET a 0 EX 100"),
                cmd("MSET a 1 b 2").ok(&[]),
                cmd("MGET a b"),
                cmd("PTTL a"),
                // The last value counts.
                cmd("MSET a 1 a 2").ok(&[]),
                cmd("GET a"),
                cmd("MSET a 3 b").wrong_count(),
                cmd("MSET a").wrong_count(),
                cmd("MSET").wrong_count(),
                cmd("MGET a b"),
            ],
        ),
    ]
}

/// Every two options that exclude each other, in both orders
fn forbidden_pairs() -> Vec<Step> {
    let times = ["EX 10", "PX 10000", "EXAT 4000000000", "PXAT 4000000000000", "KEEPTTL"];
    let mut pairs = vec![("NX", "XX"), ("XX", "NX")];
    pairs.extend(times.iter().flat_map(|one| times.iter().filter(move |other| one != *other).map(move |other| (*one, *other))));
    let set = pairs.into_iter().map(|(one, other)| cmd(&format!("SET k new {one} {other}")));
    [cmd("SET k v")].into_iter().chain(set).chain([cmd("GET k"), cmd("PTTL k")]).collect()
}
