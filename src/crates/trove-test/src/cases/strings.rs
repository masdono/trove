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
        steps(
            "msetnx",
            vec![
                cmd("MSETNX a 1 b 2").ok(&[]),
                cmd("MGET a b"),
                cmd("SET old 1 PX 100000"),
                // One exists, in both orders: nothing is set.
                cmd("MSETNX old 2 new 2").ok(&[]),
                cmd("MGET old new"),
                cmd("PTTL old").deadline(2, Ttl::In(100_000)),
                cmd("PTTL new"),
                cmd("MSETNX new 2 old 2"),
                cmd("MGET old new"),
                cmd("PTTL old").deadline(2, Ttl::In(100_000)),
                cmd("PTTL new"),
                // The last value counts.
                cmd("MSETNX c 1 c 2").ok(&[]),
                cmd("GET c"),
                cmd("MSETNX d").wrong_count(),
                cmd("MSETNX").wrong_count(),
            ],
        ),
        steps(
            "msetnx_odd",
            [cmd("SET k v PX 100000")]
                .into_iter()
                .chain(["MSETNX k 1 new", "MSETNX new 1 k"].iter().flat_map(|request| {
                    [cmd(request).wrong_count(), cmd("MGET k new"), cmd("PTTL k").deadline(0, Ttl::In(100_000)), cmd("PTTL new")]
                }))
                .collect(),
        ),
        steps(
            "setnx",
            vec![
                cmd("SETNX new 1").ok(&[]),
                cmd("GET new"),
                cmd("PTTL new"),
                cmd("SET k 1 PX 100000"),
                cmd("SETNX k 2").ok(&[]),
                cmd("GET k"),
                cmd("PTTL k").deadline(3, Ttl::In(100_000)),
                cmd("SETNX k").wrong_count(),
                cmd("SETNX k 1 NX").wrong_count(),
            ],
        ),
        steps("setex", set_with_time("SETEX", "100", "EX")),
        steps("psetex", set_with_time("PSETEX", "100000", "PX")),
        steps(
            "getset",
            vec![
                cmd("GETSET k 1").ok(&[]),
                cmd("GETSET k 2").ok(&[]),
                cmd("SET k 3 PX 100000"),
                cmd("GETSET k 4").ok(&[]),
                cmd("GET k"),
                cmd("PTTL k"),
                cmd("GETSET k").wrong_count(),
                cmd("GETSET k 1 2").wrong_count(),
            ],
        ),
        steps(
            "getdel",
            vec![
                cmd("GETDEL k").ok(&[]),
                cmd("SET k v PX 100000"),
                cmd("GETDEL k").ok(&[]),
                cmd("GET k"),
                cmd("PTTL k"),
                cmd("GETDEL").wrong_count(),
                cmd("GETDEL k k").wrong_count(),
            ],
        ),
        steps(
            "getex",
            vec![
                cmd("SET k v"),
                cmd("GETEX k EX 100").ok(&["EX"]),
                cmd("PTTL k").deadline(1, Ttl::In(100_000)),
                cmd("GETEX k px 200000").ok(&["PX"]),
                cmd("PTTL k").deadline(3, Ttl::In(200_000)),
                cmd("GETEX k").ok(&[]),
                cmd("PTTL k").deadline(3, Ttl::In(200_000)),
                cmd(&format!("GETEX k EXAT {LATER}")).ok(&["EXAT"]),
                cmd("PTTL k").deadline(7, Ttl::At(LATER_MS)),
                cmd(&format!("GETEX k PXAT {}", LATER_MS + 10_001)).ok(&["PXAT"]),
                cmd("PTTL k").deadline(9, Ttl::At(LATER_MS + 10_001)),
                cmd("GETEX k PERSIST persist").ok(&["PERSIST"]),
                cmd("PTTL k"),
                cmd("GETEX k PERSIST").ok(&["PERSIST"]),
                // The last one counts.
                cmd("GETEX k EX 1 EX 300").ok(&["EX"]),
                cmd("PTTL k").deadline(14, Ttl::In(300_000)),
                cmd("GET k"),
                cmd("GETEX").wrong_count(),
            ],
        ),
        steps(
            "getex_expired",
            ["EXAT 1", "PXAT 1", "PXAT 1600000000000"]
                .iter()
                .flat_map(|time| [cmd("SET k v"), cmd(&format!("GETEX k {time}")), cmd("GET k"), cmd("PTTL k")])
                .collect(),
        ),
        // A missing key answers null before the time is looked at, but not before the syntax.
        steps("getex_missing", GETEX_ERRORS.iter().map(|options| cmd(&format!("GETEX none {options}"))).chain([cmd("GET none")]).collect()),
        steps("getex_errors", on_k(GETEX_ERRORS.iter().map(|options| ("v", cmd(&format!("GETEX k {options}")))))),
        steps("append", {
            let mut all = vec![
                cmd("APPEND new abc").ok(&[]),
                cmd("GET new"),
                cmd("PTTL new"),
                cmd("APPEND empty ").ok(&[]),
                cmd("GET empty"),
                cmd("APPEND number 1"),
                cmd("APPEND number 2"),
                cmd("INCR number"),
                cmd("APPEND k").wrong_count(),
                cmd("APPEND k a b").wrong_count(),
            ];
            all.splice(0..0, on_k([("v", cmd("APPEND k w").ok(&[])), ("7", cmd("APPEND k .5")), ("v", cmd("APPEND k "))]));
            all
        }),
        steps(
            "strlen",
            ["", "abc", "-7", "007", "9223372036854775807"]
                .iter()
                .flat_map(|text| [cmd(&format!("SET k {text}")), cmd("STRLEN k").ok(&[])])
                .chain([cmd("STRLEN none").ok(&[]), cmd("STRLEN").wrong_count(), cmd("STRLEN a b").wrong_count()])
                .collect(),
        ),
        steps("getrange", ranges("GETRANGE")),
        steps("substr", ranges("SUBSTR")),
        steps("setrange", {
            let on_old = [
                ("Hello World", "6 Trove"), ("Hello", "0 J"), ("abc", "5 x"), ("abc", "3 x"), ("12", "1 3"), ("12", "4 3"), ("abc", "0 "), ("abc", "9 "), ("abc", "9223372036854775807 "),
                ("abc", "536870912 x"), ("abc", "536870911 xy"), ("abc", "9223372036854775807 x"), ("abc", "9223372036854775808 x"),
                ("abc", "-1 x"), ("abc", "-1 "), ("abc", "x x"), ("abc", "01 x"), ("abc", " x"),
            ];
            let mut all = on_k(on_old.map(|(old, rest)| (old, cmd(&format!("SETRANGE k {rest}")))));
            all.extend(["0 ", "5 ", "536870912 ", "536870912 x", "-1 x"].iter().flat_map(|rest| [cmd(&format!("SETRANGE none {rest}")), cmd("GET none")]));
            all.extend([
                cmd("SETRANGE new 0 a").ok(&[]),
                cmd("SETRANGE newer 3 a").ok(&[]),
                cmd("MGET new newer"),
                cmd("PTTL new"),
                cmd("SETRANGE k 0").wrong_count(),
                cmd("SETRANGE k 0 a b").wrong_count(),
            ]);
            all
        }),
        steps("incr", {
            let mut all = on_k(NUMBERS.iter().map(|value| (*value, cmd("INCR k"))));
            all.extend([cmd("INCR new").ok(&[]), cmd("INCR new").ok(&[]), cmd("PTTL new"), cmd("INCR").wrong_count(), cmd("INCR k 1").wrong_count()]);
            all
        }),
        steps("decr", {
            let mut all = on_k(NUMBERS.iter().map(|value| (*value, cmd("DECR k"))));
            all.extend([cmd("DECR new").ok(&[]), cmd("DECR new").ok(&[]), cmd("PTTL new"), cmd("DECR").wrong_count(), cmd("DECR k 1").wrong_count()]);
            all
        }),
        steps("incrby", steps_by("INCRBY")),
        steps("decrby", steps_by("DECRBY")),
        steps("incrbyfloat", {
            let mut all = on_k(FLOATS.iter().map(|(value, by)| (*value, args(&["INCRBYFLOAT", "k", by]))));
            all.extend([
                cmd("INCRBYFLOAT new 1.50").ok(&[]),
                cmd("INCRBYFLOAT new 1.5").ok(&[]),
                cmd("INCR new"),
                cmd("PTTL new"),
                cmd("INCRBYFLOAT k").wrong_count(),
                cmd("INCRBYFLOAT k 1 2").wrong_count(),
            ]);
            all
        }),
        steps("incrbyfloat_bytes", {
            let long = |len: usize| [&vec![b'0'; len - 1][..], b"1"].concat();
            let texts = [long(5119), long(5120), b"1\0".to_vec(), b"\0".to_vec(), b"1\xff".to_vec(), b"1\r\n".to_vec()];
            on_k(texts.iter().flat_map(|text| [(&b"1"[..], args(&[&b"INCRBYFLOAT"[..], b"k", text])), (&text[..], cmd("INCRBYFLOAT k 1"))]))
        }),
        steps("lcs", {
            let pairs = [("ohmytext", "mynewtext"), ("abc", "abc"), ("abc", "xyz"), ("", "abc"), ("", ""), ("aXbXc", "abc"), ("abcabc", "cabcab"), ("1234", "24"), ("aaaa", "aa")];
            let options = ["", " LEN", " IDX", " IDX WITHMATCHLEN", " IDX MINMATCHLEN 2", " IDX MINMATCHLEN 4 WITHMATCHLEN", " idx minmatchlen -5", " MINMATCHLEN 4", " WITHMATCHLEN", " LEN LEN"];
            let mut all: Vec<Step> = pairs
                .iter()
                .flat_map(|(a, b)| [cmd(&format!("MSET a {a} b {b}"))].into_iter().chain(options.iter().map(|options| cmd(&format!("LCS a b{options}")))))
                .collect();
            all.extend([
                cmd("MSET a ohmytext b mynewtext"),
                cmd("LCS a b").ok(&[]),
                cmd("LCS a b LEN").ok(&["LEN"]),
                cmd("LCS a b IDX").ok(&["IDX"]),
                cmd("LCS a b IDX MINMATCHLEN 4 WITHMATCHLEN").ok(&["IDX", "MINMATCHLEN", "WITHMATCHLEN"]),
                cmd("LCS a a IDX"),
                cmd("LCS a none"),
                cmd("LCS none b IDX"),
                cmd("LCS none none LEN"),
                cmd("LCS a").wrong_count(),
            ]);
            all
        }),
        steps("lcs_errors", {
            let options = ["LEN IDX", "IDX LEN MINMATCHLEN", "MINMATCHLEN", "MINMATCHLEN x", "MINMATCHLEN x BAD", "BAD", "", "LEN IDX BAD", "IDX MINMATCHLEN 01"];
            // Its table would need more than 512 MiB.
            let long = "x".repeat(12_000);
            let too_large = ["LCS k k", "LCS k k LEN", "LCS k k IDX LEN"].map(|request| (long.clone(), cmd(request)));
            on_k(options.map(|options| ("v".to_string(), cmd(&format!("LCS k k {options}")))).into_iter().chain(too_large))
        }),
        steps(
            "strings_on_expired",
            [
                "INCR k", "DECRBY k 5", "INCRBYFLOAT k 0.5", "APPEND k x", "SETRANGE k 1 x", "SETRANGE k 1 ", "GETSET k x", "SETNX k x", "MSETNX k x", "GETDEL k", "GETEX k", "GETEX k PXAT 0", "GETEX k PERSIST",
                "GETEX k EX 100", "STRLEN k", "GETRANGE k 0 -1", "LCS k k",
            ]
            .iter()
            .flat_map(|request| [cmd("SET k 5 PXAT 1"), cmd(request), cmd("GET k"), cmd("PTTL k")])
            .collect(),
        ),
        steps(
            "strings_binary",
            BINARY
                .iter()
                .flat_map(|text| {
                    [
                        args(&[b"SETNX", *text, *text]),
                        args(&[b"APPEND", *text, *text]),
                        args(&[b"GETRANGE", *text, b"0", b"-1"]),
                        args(&[b"SUBSTR", *text, b"1", b"2"]),
                        args(&[b"SETRANGE", *text, b"1", *text]),
                        args(&[b"STRLEN", *text]),
                        args(&[b"GETSET", *text, *text]),
                        args(&[b"GETEX", *text]),
                        args(&[b"GETEX", *text, b"EX", b"100"]),
                        args(&[b"INCR", *text]),
                        args(&[b"INCRBYFLOAT", *text, b"1"]),
                        args(&[b"LCS", *text, *text]),
                        args(&[b"LCS", *text, *text, b"IDX"]),
                        args(&[b"GETDEL", *text]),
                        args(&[b"MSETNX", *text, *text]),
                        args(&[b"GETDEL", *text]),
                        args(&[b"SETEX", *text, b"100", *text]),
                        args(&[b"GETDEL", *text]),
                        args(&[b"PSETEX", *text, b"100000", *text]),
                        args(&[b"GETDEL", *text]),
                        args(&[b"INCR", *text]),
                        args(&[b"DECRBY", *text, b"3"]),
                        args(&[b"INCRBYFLOAT", *text, b"0.5"]),
                        args(&[b"GETDEL", *text]),
                    ]
                })
                .collect(),
        ),
    ]
}

/// Each request on a key `k` with this value and a deadline, which must both be right after it, above all when it fails
fn on_k<V: AsRef<[u8]>>(requests: impl IntoIterator<Item = (V, Step)>) -> Vec<Step> {
    let steps = |(i, (value, request)): (usize, (V, Step))| {
        [args(&[&b"SET"[..], b"k", value.as_ref(), b"PX", b"100000"]), request, cmd("GET k"), cmd("PTTL k").deadline(4 * i, Ttl::In(100_000))]
    };
    requests.into_iter().enumerate().flat_map(steps).collect()
}

/// SETEX and PSETEX: 100 seconds in their unit, and the option of SET with the same one
fn set_with_time(name: &str, time: &str, option: &str) -> Vec<Step> {
    let bad = ["0", "-1", "x", "+5", "05", "1.5", "", "9223372036854775807", "9223372036854775808"];
    let mut all = on_k(bad.map(|time| ("v", cmd(&format!("{name} k {time} new")))));
    all.push(cmd("SET k v PX 500000"));
    let at = all.len();
    all.extend([
        cmd(&format!("{name} k {time} 1")).ok(&[]),
        cmd("GET k"),
        cmd("PTTL k").deadline(at, Ttl::In(100_000)),
        cmd(&format!("{name} k {time}")).wrong_count(),
        cmd(&format!("{name} k {option} {time} 1")).wrong_count(),
    ]);
    all
}

/// What GETEX refuses, if the key exists
const GETEX_ERRORS: [&str; 34] = [
    "PXAT 0", "EX 0", "PX 0", "EXAT 0", "EX -1", "PXAT -1", "EX x", "EX +5", "EX 9223372036854775807", "PX 9223372036854775807", "EXAT 9223372036854776", "EX", "EX x BAD", "BAD", "", "NX", "XX", "GET",
    "KEEPTTL", "PERSIST EX 10", "EX 10 PERSIST", "PERSIST PX 10000", "PXAT 4000000000000 PERSIST", "EX 10 PX 10000", "PX 10000 EX 10", "EX 10 EXAT 4000000000", "EXAT 4000000000 EX 10",
    "EX 10 PXAT 4000000000000", "PXAT 4000000000000 EX 10", "PX 10000 EXAT 4000000000", "PX 10000 PXAT 4000000000000", "EXAT 4000000000 PXAT 4000000000000", "EXAT 0 BAD", "PERSIST EX",
];

/// GETRANGE and its old name SUBSTR
fn ranges(name: &str) -> Vec<Step> {
    let bounds = [
        "0 -1", "0 0", "1 3", "-3 -1", "-1 0", "5 1", "-100 100", "-100 -50", "-50 -100", "-1 -3", "4 100", "5 5", "100 200", "0 -100", "2 -2", "9223372036854775807 9223372036854775807",
        "-9223372036854775808 9223372036854775807", "-9223372036854775808 -9223372036854775808",
    ];
    let mut all = on_k(["x 1", "1 x", "0 01", "0 9223372036854775808"].map(|bounds| ("v", cmd(&format!("{name} k {bounds}")))));
    for value in ["Hello", "-1234", ""] {
        all.push(cmd(&format!("SET k {value}")));
        all.extend(bounds.map(|bounds| cmd(&format!("{name} k {bounds}"))));
    }
    all.extend([
        cmd("SET k Hello"),
        cmd(&format!("{name} k 1 -2")).ok(&[]),
        cmd(&format!("{name} none 0 -1")).ok(&[]),
        cmd(&format!("{name} none x 1")),
        cmd(&format!("{name} k 0")).wrong_count(),
        cmd(&format!("{name} k 0 1 2")).wrong_count(),
    ]);
    all
}

const NUMBERS: [&str; 14] = [
    "7", "-1", "0", "9223372036854775806", "9223372036854775807", "-9223372036854775807", "-9223372036854775808", "9223372036854775808", "v", "", "007", "+5", "-0", "1.0",
];

/// INCRBY and DECRBY
fn steps_by(name: &str) -> Vec<Step> {
    let pairs = [
        ("7", "3"), ("7", "-10"), ("0", "9223372036854775807"), ("1", "9223372036854775807"), ("-2", "9223372036854775807"), ("0", "-9223372036854775808"), ("-1", "-9223372036854775808"),
        ("5", "-9223372036854775808"), ("5", "9223372036854775808"), ("5", "x"), ("5", ""), ("5", "+1"), ("5", "1.0"), ("v", "1"), ("v", "x"), ("5", "0"),
    ];
    let mut all = on_k(pairs.map(|(value, by)| (value, cmd(&format!("{name} k {by}")))));
    all.extend([cmd(&format!("{name} new 5")).ok(&[]), cmd("GET new"), cmd("PTTL new"), cmd(&format!("{name} k")).wrong_count(), cmd(&format!("{name} k 1 2")).wrong_count()]);
    all
}

/// A value and what INCRBYFLOAT adds to it
const FLOATS: [(&str, &str); 54] = [
    ("0.1", "0.2"), ("3.0e3", "200"), ("1000.1", "0"), ("5", "nan"), ("5", " 1"), ("1e4932", "1e4932"), ("0", "-0"), ("5", "-5"),
    ("-0", "-0"), ("-1e-30", "0"), ("1e-30", "0"), ("10.50", "0.1"), ("10", "90"), ("-3000", "0.5"), ("1e4932", "0"), ("-1e4932", "-1e4932"), ("1e20", "1"), ("9223372036854775807", "1"),
    ("123456789012345678", "0.1"), ("1", "1e-17"), ("1", "0.000000000000000005"), ("1", "0.000000000000000015"), ("0", "0.000000000000000005"), ("0.1", "-0.3"),
    ("5", "inf"), ("5", "-inf"), ("inf", "-inf"), ("inf", "1"), ("5", "INFINITY"), ("nan", "1"), ("5", "-nan"), ("5", "nan(1)"), ("5", "1e5000"), ("5", "-1e5000"), ("5", "1e-5000"), ("5", "1e-4940"),
    ("5", "0x10"), ("5", "0x1p-3"), ("5", "0x"), ("5", "1e"), ("5", "1e+"), ("5", ".5"), ("5", "5."), ("5", "."), ("5", "+5"), ("5", "+-5"), ("5", "1,5"), ("5", "1 "), ("5", "1x"), ("5", ""),
    ("", "1"), (" 1", "1"), ("v", "1"), ("v", "x"),
];

/// Every two options that exclude each other, in both orders
fn forbidden_pairs() -> Vec<Step> {
    let times = ["EX 10", "PX 10000", "EXAT 4000000000", "PXAT 4000000000000", "KEEPTTL"];
    let mut pairs = vec![("NX", "XX"), ("XX", "NX")];
    pairs.extend(times.iter().flat_map(|one| times.iter().filter(move |other| one != *other).map(move |other| (*one, *other))));
    let set = pairs.into_iter().map(|(one, other)| cmd(&format!("SET k new {one} {other}")));
    [cmd("SET k v")].into_iter().chain(set).chain([cmd("GET k"), cmd("PTTL k")]).collect()
}
