use std::collections::BTreeSet;
use trove_protocol::RespFrame;

use super::BINARY;
use crate::case::*;
use crate::compare::Own;

/// Far in the future, in seconds and in milliseconds
const LATER: u64 = 4_000_000_000;
const LATER_MS: u64 = LATER * 1000;

pub fn cases() -> Vec<Case> {
    vec![
        steps(
            "del",
            vec![
                cmd("MSET a 1 b 2 c 3"),
                cmd("SET old 1 PXAT 1"),
                cmd("DEL a a none old").ok(&[]),
                cmd("MGET a b c"),
                cmd("DEL b c").ok(&[]),
                cmd("DEL b").ok(&[]),
                cmd("SET a 1"),
                cmd("DEL a a").ok(&[]),
                cmd("GET a"),
                cmd("DEL").wrong_count(),
            ],
        ),
        steps(
            "ttl",
            vec![
                cmd("SET k v"),
                cmd("TTL k").ok(&[]),
                cmd("PTTL k").ok(&[]),
                cmd("TTL none").ok(&[]),
                cmd("PTTL none").ok(&[]),
                cmd("SET k v PX 100000"),
                cmd("TTL k").ok(&[]).deadline(5, Ttl::In(100_000)),
                cmd("PTTL k").ok(&[]).deadline(5, Ttl::In(100_000)),
                cmd("TTL").wrong_count(),
                cmd("TTL a b").wrong_count(),
                cmd("PTTL").wrong_count(),
                cmd("PTTL a b").wrong_count(),
            ],
        ),
        steps(
            "flushall",
            vec![
                cmd("SET k 0"),
                cmd("SELECT 15"),
                cmd("SET k 15 EX 100"),
                cmd("FLUSHALL X"),
                cmd("FLUSHALL SYNC ASYNC"),
                cmd("GET k"),
                cmd("FLUSHALL").ok(&[]),
                cmd("GET k"),
                cmd("SELECT 0"),
                cmd("GET k"),
                cmd("SET k 1"),
                cmd("FLUSHALL ASYNC").ok(&["ASYNC"]),
                cmd("GET k"),
                cmd("SET k 1"),
                cmd("flushall sync").ok(&["SYNC"]),
                cmd("PTTL k"),
            ],
        ),
        steps(
            "flushdb",
            vec![
                cmd("SET k 0"),
                cmd("SELECT 15"),
                cmd("SET k 15 EX 100"),
                cmd("FLUSHDB X"),
                cmd("FLUSHDB SYNC ASYNC"),
                cmd("GET k"),
                cmd("FLUSHDB").ok(&[]),
                cmd("GET k"),
                cmd("SET k 1"),
                cmd("FLUSHDB ASYNC").ok(&["ASYNC"]),
                cmd("GET k"),
                cmd("SET k 1"),
                cmd("flushdb sync").ok(&["SYNC"]),
                cmd("GET k"),
                cmd("SELECT 0"),
                cmd("GET k"),
            ],
        ),
        steps(
            "dbsize",
            vec![
                cmd("DBSIZE").ok(&[]),
                cmd("MSET a 1 b 2 a 3"),
                cmd("DBSIZE").ok(&[]),
                cmd("SELECT 1"),
                cmd("DBSIZE"),
                cmd("SET a 1"),
                cmd("DBSIZE"),
                cmd("SELECT 0"),
                cmd("DEL a"),
                cmd("DBSIZE"),
                cmd("DBSIZE x").wrong_count(),
            ],
        ),
        steps(
            "exists",
            vec![
                cmd("MSET a 1 b 2"),
                cmd("EXISTS a b b none").ok(&[]),
                cmd("EXISTS none").ok(&[]),
                cmd("TOUCH a b b none").ok(&[]),
                cmd("TOUCH none").ok(&[]),
                cmd("TYPE a").ok(&[]),
                cmd("TYPE none").ok(&[]),
                cmd("UNLINK a a none").ok(&[]),
                cmd("UNLINK a").ok(&[]),
                cmd("MGET a b"),
                cmd("EXISTS").wrong_count(),
                cmd("TOUCH").wrong_count(),
                cmd("TYPE").wrong_count(),
                cmd("TYPE a b").wrong_count(),
                cmd("UNLINK").wrong_count(),
            ],
        ),
        steps(
            "rename",
            vec![
                cmd("SET a 1 PX 100000"),
                cmd("RENAME a b").ok(&[]),
                cmd("GET a"),
                cmd("PTTL a"),
                cmd("GET b"),
                cmd("PTTL b").deadline(0, Ttl::In(100_000)),
                // Onto a key with another deadline, and one without onto it
                cmd("SET c 2 PX 500000"),
                cmd("RENAME b c").ok(&[]),
                cmd("MGET b c"),
                cmd("PTTL b"),
                cmd("PTTL c").deadline(0, Ttl::In(100_000)),
                cmd("SET d 3"),
                cmd("RENAME d c").ok(&[]),
                cmd("MGET c d"),
                cmd("PTTL c"),
                // The same key
                cmd("SET e 4 PX 100000"),
                cmd("RENAME e e").ok(&[]),
                cmd("GET e"),
                cmd("PTTL e").deadline(15, Ttl::In(100_000)),
                cmd("RENAME none none"),
                cmd("RENAME none c"),
                cmd("MGET none c"),
                cmd("RENAME a").wrong_count(),
                cmd("RENAME a b c").wrong_count(),
            ],
        ),
        steps(
            "renamenx",
            vec![
                cmd("SET a 1 PX 100000"),
                cmd("RENAMENX a b").ok(&[]),
                cmd("MGET a b"),
                cmd("PTTL a"),
                cmd("PTTL b").deadline(0, Ttl::In(100_000)),
                cmd("SET c 2 PX 500000"),
                cmd("RENAMENX b c").ok(&[]),
                cmd("MGET b c"),
                cmd("PTTL b").deadline(0, Ttl::In(100_000)),
                cmd("PTTL c").deadline(5, Ttl::In(500_000)),
                cmd("RENAMENX c c").ok(&[]),
                cmd("GET c"),
                cmd("RENAMENX none none"),
                cmd("RENAMENX none c"),
                cmd("GET c"),
                cmd("RENAMENX a").wrong_count(),
                cmd("RENAMENX a b c").wrong_count(),
            ],
        ),
        steps(
            "copy",
            vec![
                cmd("SET a 1 PX 100000"),
                cmd("COPY a b").ok(&[]),
                cmd("MGET a b"),
                cmd("PTTL a").deadline(0, Ttl::In(100_000)),
                cmd("PTTL b").deadline(0, Ttl::In(100_000)),
                // Onto a key with another deadline, first without REPLACE
                cmd("SET c 2 PX 500000"),
                cmd("COPY a c").ok(&[]),
                cmd("MGET a c"),
                cmd("PTTL a").deadline(0, Ttl::In(100_000)),
                cmd("PTTL c").deadline(5, Ttl::In(500_000)),
                cmd("COPY a c REPLACE").ok(&["REPLACE"]),
                cmd("MGET a c"),
                cmd("PTTL a").deadline(0, Ttl::In(100_000)),
                cmd("PTTL c").deadline(0, Ttl::In(100_000)),
                cmd("SET d 3"),
                cmd("COPY d c replace REPLACE").ok(&["REPLACE"]),
                cmd("MGET c d"),
                cmd("PTTL c"),
                // The copy is a key of its own.
                cmd("APPEND d x"),
                cmd("MGET c d"),
                cmd("COPY none c REPLACE").ok(&["REPLACE"]),
                cmd("GET c"),
                cmd("COPY a a"),
                cmd("COPY a a REPLACE"),
                cmd("COPY none none"),
                cmd("GET a"),
                cmd("COPY a").wrong_count(),
            ],
        ),
        steps(
            "copy_db",
            vec![
                cmd("SET a 1 PX 100000"),
                cmd("COPY a a DB 1").ok(&["DB"]),
                cmd("COPY a moved DB 1 REPLACE").ok(&["DB", "REPLACE"]),
                cmd("SET a 2 KEEPTTL"),
                cmd("COPY a a DB 1").ok(&["DB"]),
                cmd("EXISTS moved"),
                cmd("SELECT 1"),
                cmd("MGET a moved"),
                cmd("PTTL a").deadline(0, Ttl::In(100_000)),
                cmd("PTTL moved").deadline(0, Ttl::In(100_000)),
                cmd("SELECT 0"),
                cmd("COPY a a REPLACE db 1").ok(&["DB", "REPLACE"]),
                cmd("COPY a a DB 0"),
                cmd("COPY a last DB 3 DB 2").ok(&["DB"]),
                cmd("GET a"),
                cmd("SELECT 1"),
                cmd("GET a"),
                cmd("SELECT 2"),
                cmd("GET last"),
                cmd("SELECT 3"),
                cmd("GET last"),
            ],
        ),
        steps(
            "copy_errors",
            [cmd("SET a 1")]
                .into_iter()
                .chain(
                    [
                        "DB", "DB x", "DB 01", "DB 16", "DB -1", "DB 99999999999", "DB 99999999999999999999", "FOO", "FOO DB 16", "DB 16 FOO", "DB 1 DB 16",
                        "REPLACE DB", "REPLACE FOO", "",
                    ]
                    .iter()
                    .flat_map(|options| ["a b", "a a", "none b"].map(|keys| cmd(&format!("COPY {keys} {options}")))),
                )
                .chain([cmd("MGET a b")])
                .collect(),
        ),
        steps(
            "move",
            vec![
                cmd("SET a 1 PX 100000"),
                cmd("SET b 0"),
                cmd("MOVE a 1").ok(&[]),
                cmd("MOVE a 1").ok(&[]),
                cmd("GET a"),
                cmd("SELECT 1"),
                cmd("GET a"),
                cmd("PTTL a").deadline(0, Ttl::In(100_000)),
                // Onto a live key
                cmd("SET b 1 PX 500000"),
                cmd("MOVE b 0").ok(&[]),
                cmd("GET b"),
                cmd("PTTL b").deadline(8, Ttl::In(500_000)),
                cmd("SELECT 0"),
                cmd("GET b"),
                cmd("PTTL b"),
                cmd("MOVE b 0"),
                cmd("MOVE none 0"),
                cmd("MOVE b 16"),
                cmd("MOVE b -1"),
                cmd("MOVE b x"),
                cmd("MOVE none x"),
                cmd("MOVE b 99999999999"),
                cmd("GET b"),
                cmd("MOVE b").wrong_count(),
                cmd("MOVE b 1 2").wrong_count(),
            ],
        ),
        steps("expire", expire("EXPIRE", [100, 200], |s| Ttl::In(s * 1000))),
        steps("pexpire", expire("PEXPIRE", [100_000, 200_000], Ttl::In)),
        steps("expireat", expire("EXPIREAT", [LATER, LATER + 100], |s| Ttl::At(s * 1000))),
        steps("pexpireat", expire("PEXPIREAT", [LATER_MS, LATER_MS + 100_000], Ttl::At)),
        steps(
            "expire_numbers",
            ["EXPIRE", "PEXPIRE", "EXPIREAT", "PEXPIREAT"]
                .iter()
                .flat_map(|name| {
                    [
                        "9223372036854775807", "9223372036854775808", "9223372036854776", "9223372036854775", "-9223372036854775808", "-9223372036854775809",
                        "-9223372036854776", "-9223372036854775", "-1", "0", "100000", "+5", "05", " 5", "1.5", "x", "",
                    ]
                    .iter()
                    .flat_map(move |number| [cmd("SET k v"), args(&[name, "k", number]), cmd("GET k"), args(&[name, "none", number])])
                })
                .collect(),
        ),
        steps(
            "expire_options",
            [cmd("SET k v")]
                .into_iter()
                .chain(["EXPIRE", "PEXPIRE", "EXPIREAT", "PEXPIREAT"].iter().flat_map(|name| {
                    let options: [&[&[u8]]; 18] = [
                        &[b"FOO"], &[b""], &[b"NX", b"XX"], &[b"GT", b"NX"], &[b"NX", b"LT"], &[b"GT", b"LT"], &[b"LT", b"GT", b"NX"], &[b"NX", b"XX", b"FOO"],
                        &[b"FOO", b"BAR"], &[b"a\r\nb\0c"], &[b"\xff'"], &[b"a \r\n\r"], &[b"\r\n"], &[&[b'x'; 2000]], &[b"nx\0z", b"XX"], &[b"NXX"], &[b"KEEPTTL"], &[b"100"],
                    ];
                    // Options are looked at before the number and the key.
                    options.into_iter().flat_map(move |options| {
                        [(&b"k"[..], &b"100"[..]), (b"k", b"x"), (b"none", b"9223372036854775807")]
                            .map(|(key, number)| args(&[&[name.as_bytes(), key, number][..], options].concat()))
                    })
                }))
                .chain([cmd("TTL k"), args(&[&b"PEXPIRE"[..], b"k", b"0", b"xx\0z"]), cmd("GET k")])
                .collect(),
        ),
        steps(
            "persist",
            vec![
                cmd("SET k v PX 100000"),
                cmd("PERSIST k").ok(&[]),
                cmd("PTTL k"),
                cmd("PERSIST k").ok(&[]),
                cmd("GET k"),
                cmd("PERSIST none").ok(&[]),
                cmd("PERSIST").wrong_count(),
                cmd("PERSIST a b").wrong_count(),
            ],
        ),
        steps(
            "expiretime",
            vec![
                cmd("SET k v"),
                cmd("EXPIRETIME k").ok(&[]),
                cmd("PEXPIRETIME k").ok(&[]),
                cmd("EXPIRETIME none").ok(&[]),
                cmd("PEXPIRETIME none").ok(&[]),
                cmd("SET k v PX 100000"),
                cmd("EXPIRETIME k").ok(&[]).deadline(5, Ttl::In(100_000)),
                cmd("PEXPIRETIME k").ok(&[]).deadline(5, Ttl::In(100_000)),
                cmd(&format!("PEXPIREAT k {}", LATER_MS + 499)),
                cmd("EXPIRETIME k"),
                cmd("PEXPIRETIME k"),
                cmd(&format!("PEXPIREAT k {}", LATER_MS + 500)),
                cmd("EXPIRETIME k"),
                cmd("PEXPIREAT k 9223372036854775807"),
                cmd("EXPIRETIME k"),
                cmd("PEXPIRETIME k"),
                cmd("PEXPIREAT k 9223372036854775807 GT"),
                cmd("EXPIRETIME").wrong_count(),
                cmd("EXPIRETIME a b").wrong_count(),
                cmd("PEXPIRETIME").wrong_count(),
                cmd("PEXPIRETIME a b").wrong_count(),
            ],
        ),
        // An expired key is missing, as the source and as the destination.
        steps(
            "keys_on_expired",
            [
                "EXISTS old live old", "TOUCH old live", "TYPE old", "UNLINK old", "PERSIST old", "EXPIRE old 100", "PEXPIREAT old 0", "EXPIRETIME old", "PEXPIRETIME old",
                "RENAME old new", "RENAME old old", "RENAME old live", "RENAME live old", "RENAMENX old new", "RENAMENX old old", "RENAMENX live old", "COPY old new",
                "COPY old live REPLACE", "COPY live old", "COPY live old REPLACE", "COPY old old DB 1", "MOVE old 1", "KEYS *", "SCAN 0", "DEL live", "RANDOMKEY",
            ]
            .iter()
            .flat_map(|line| {
                let set = [cmd("FLUSHALL"), cmd("SET old 1 PXAT 1"), cmd("SET live 2")];
                set.into_iter().chain([cmd(line), cmd("MGET old live new"), cmd("PTTL old"), cmd("PTTL live"), cmd("PTTL new")])
            })
            .chain([cmd("FLUSHALL"), cmd("SET k 1"), cmd("SELECT 1"), cmd("SET k 2 PXAT 1"), cmd("SELECT 0"), cmd("MOVE k 1"), cmd("GET k")])
            .chain([cmd("SELECT 1"), cmd("GET k"), cmd("PTTL k")])
            .collect(),
        ),
        steps(
            "keys_binary",
            BINARY
                .iter()
                .flat_map(|key| {
                    [
                        args(&[b"SET", *key, *key]),
                        args(&[b"EXISTS", *key]),
                        args(&[b"TOUCH", *key]),
                        args(&[b"TYPE", *key]),
                        cmd("KEYS *"),
                        cmd("SCAN 0"),
                        cmd("RANDOMKEY"),
                        args(&[b"PEXPIREAT", *key, b"4000000000000"]),
                        args(&[b"PEXPIRETIME", *key]),
                        args(&[b"EXPIRETIME", *key]),
                        args(&[b"COPY", *key, b"other"]),
                        args(&[&b"RENAME"[..], b"other", key]),
                        args(&[b"PERSIST", *key]),
                        args(&[b"RENAMENX", *key, b"other"]),
                        args(&[&b"COPY"[..], b"other", key]),
                        args(&[b"MGET", *key, b"other"]),
                        args(&[b"MOVE", *key, b"1"]),
                        args(&[&b"UNLINK"[..], b"other", key]),
                        cmd("SELECT 1"),
                        args(&[b"GET", *key]),
                        args(&[b"UNLINK", *key]),
                        cmd("SELECT 0"),
                    ]
                })
                .collect(),
        ),
        steps("keys", {
            let names: [&[u8]; 17] = [b"", b"a", b"b", b"z", b"ab", b"a\0b", b"]", b"\\", b"-", b"^", b"[", b"[a", b"*", b"?", b"!", b"\xff", b"\x80"];
            let patterns: [&[u8]; 52] = [
                b"*", b"**", b"", b"[a-\xff]", b"[\xff-a]", b"[\x80-\xff]", b"?", b"?*", b"*?", b"??", b"a", b"a*", b"*a", b"*b*", b"ab*", b"ab**", b"ab?*", b"a\0*", b"a[b", b"a[",
                b"[", b"[^", b"[a", b"[^a", b"[a-", b"[a-]", b"[a-b", b"[]", b"[]a]", b"[^]", b"[^]a]", b"[^-]", b"[^^]", b"[[]", b"[--a]", b"[a-b-c]", b"[b-a]", b"[!a]",
                b"[^a-z]", b"[a-\\]]", b"[\\a-b]", b"[\\]]", b"[\\", b"\\", b"\\a", b"\\\\", b"\\*", b"\\?", b"*\\", b"a\\", b"none", b"[A-Z]",
            ];
            let fill = args(&[b"MSET".as_slice()].into_iter().chain(names.into_iter().flat_map(|name| [name, b"1"])).collect::<Vec<_>>());
            [cmd("KEYS *").ok(&[]), fill]
                .into_iter()
                .chain(patterns.iter().map(|pattern| args(&[b"KEYS", *pattern]).ok(&[]).unordered()))
                .chain([cmd("SELECT 1"), cmd("KEYS *").ok(&[]), cmd("KEYS").wrong_count(), cmd("KEYS a b").wrong_count()])
                .collect()
        }),
        steps("keys_many_stars", {
            let patterns = [999, 1000, 1001].into_iter().flat_map(|n| {
                [["", "*a", ""], ["", "*a", "*"], ["", "a*", ""], ["", "a*", "a"], ["", "**a", ""], ["?", "*a", ""]].map(|[start, part, end]| [start, &part.repeat(n), end].concat())
            });
            let unkind = ["*a*a*a*a*b".to_string(), format!("{}b", "*a".repeat(900)), format!("*{}b", "a".repeat(1500))];
            [cmd(&format!("SET {} v", "a".repeat(3000)))].into_iter().chain(patterns.chain(unkind).map(|pattern| args(&["KEYS", &pattern]))).collect()
        }),
        own(
            "scan",
            scan,
            &[
                ("SCAN 0", Covers::Success(&[])),
                ("SCAN 0 MATCH k1*", Covers::Success(&["MATCH"])),
                ("SCAN 0 COUNT 50", Covers::Success(&["COUNT"])),
                ("SCAN 0 TYPE string", Covers::Success(&["TYPE"])),
                ("SCAN 0 match *5 count 20 type STRING", Covers::Success(&["MATCH", "COUNT", "TYPE"])),
            ],
        ),
        steps(
            "scan_errors",
            [
                "x", "", "-1", "+0", "00", "0x", "18446744073709551615", "18446744073709551616", "-18446744073709551615", "-18446744073709551616", "-", "+", "--1", "+-1", "1 ",
                "0 FOO", "0 MATCH", "0 COUNT", "0 TYPE", "0 COUNT x", "0 COUNT 0", "0 COUNT -1", "0 COUNT 0 FOO", "0 COUNT x FOO", "0 COUNT 5 FOO", "0 FOO COUNT x", "x FOO",
                "0 COUNT 9223372036854775807", "0 COUNT 9223372036854775808", "0 TYPE foo", "0 NOVALUES", "0 MATCH a MATCH",
            ]
            .iter()
            .map(|rest| cmd(&format!("SCAN {rest}")))
            .chain([&b"0\0x"[..], b"\t0", b" 0", b"\00", b"\xff"].map(|cursor| args(&[b"SCAN", cursor])))
            // One key, so one page on both servers
            .chain([cmd("SET k 5")])
            .chain(
                [
                    "MATCH k", "MATCH k MATCH z", "MATCH z MATCH k", "COUNT 9223372036854775807", "TYPE string", "type StRiNg", "TYPE list", "TYPE foo", "TYPE zset",
                    "TYPE sortedset", "TYPE ", "TYPE list TYPE string", "match k count 5 type string",
                ]
                .iter()
                .map(|options| cmd(&format!("SCAN 0 {options}"))),
            )
            .chain([args(&[&b"SCAN"[..], b"0", b"TYPE", b"string\0z", b"COUNT\0z", b"5"]), cmd("SCAN").wrong_count()])
            .collect(),
        ),
        own("randomkey", randomkey, &[("RANDOMKEY", Covers::Success(&[]))]),
        steps(
            "randomkey_one",
            vec![
                cmd("RANDOMKEY"),
                cmd("SET k v"),
                cmd("RANDOMKEY"),
                cmd("SELECT 1"),
                cmd("RANDOMKEY"),
                cmd("SET old v PXAT 1"),
                cmd("RANDOMKEY"),
                cmd("RANDOMKEY x").wrong_count(),
            ],
        ),
    ]
}

/// One command of the family of EXPIRE, with a nearer and a later time in its own unit
fn expire(name: &str, [near, far]: [u64; 2], ttl: fn(u64) -> Ttl) -> Vec<Step> {
    let on_k = |rest: String| cmd(&format!("{name} k {rest}"));
    let (near_ttl, far_ttl) = (ttl(near), ttl(far));
    vec![
        // Without a deadline
        cmd("SET k v"),
        on_k(format!("{far} XX")),
        on_k(format!("{far} GT")),
        cmd("PTTL k"),
        on_k(format!("{far} NX")).ok(&["NX"]),
        cmd("PTTL k").deadline(4, far_ttl),
        // With one
        on_k(format!("{near} NX")),
        on_k(format!("{near} GT")),
        on_k(format!("{far} LT")),
        cmd("PTTL k").deadline(4, far_ttl),
        on_k(format!("{near} LT")).ok(&["LT"]),
        cmd("PTTL k").deadline(10, near_ttl),
        on_k(format!("{far} GT")).ok(&["GT"]),
        cmd("PTTL k").deadline(12, far_ttl),
        on_k(format!("{near} XX")).ok(&["XX"]),
        cmd("PTTL k").deadline(14, near_ttl),
        on_k(format!("{far} xx gt")).ok(&["XX", "GT"]),
        cmd("PTTL k").deadline(16, far_ttl),
        on_k(format!("{near} LT XX LT")).ok(&["XX", "LT"]),
        cmd("PTTL k").deadline(18, near_ttl),
        on_k(far.to_string()).ok(&[]),
        cmd("TTL k").deadline(20, far_ttl),
        cmd("PERSIST k"),
        on_k(format!("{near} LT")).ok(&["LT"]),
        cmd("PTTL k").deadline(23, near_ttl),
        cmd("GET k"),
        // A time that has passed deletes the key, if the condition is met.
        on_k("-1 GT".into()),
        on_k("-1 NX".into()),
        cmd("GET k"),
        on_k("-1 LT".into()).ok(&["LT"]),
        cmd("GET k"),
        cmd("PTTL k"),
        cmd("SET k v"),
        on_k("0 XX".into()),
        on_k("0 GT".into()),
        cmd("GET k"),
        on_k("0".into()).ok(&[]),
        cmd("GET k"),
        on_k(near.to_string()),
        on_k(format!("{near} NX")),
        cmd(&format!("{name} k")).wrong_count(),
    ]
}

/// The keys that a whole scan with these options finds, with the cursors of the server itself
fn scan_all(own: &mut Own, conn: usize, options: &[Vec<u8>]) -> Result<BTreeSet<Vec<u8>>, String> {
    let (mut found, mut cursor) = (BTreeSet::new(), b"0".to_vec());
    for _ in 0..100 {
        let reply = own.ask(conn, &[&[b"SCAN".to_vec(), cursor][..], options].concat())?;
        let Some((_, RespFrame::Array(Some(parts)))) = reply else { return Err(format!("SCAN: {reply:?}")) };
        let [next, keys] = &parts[..] else { return Err("not a cursor and keys".into()) };
        let (RespFrame::BulkString(Some(next)), RespFrame::Array(Some(keys))) = (&**next, &**keys) else { return Err("not a cursor and keys".into()) };
        for key in keys {
            let RespFrame::BulkString(Some(key)) = &**key else { return Err("not a key".into()) };
            found.insert(key.to_vec());
        }
        if next.as_ref() == b"0" {
            return Ok(found);
        }
        cursor = next.to_vec();
    }
    Err("more than 100 pages".into())
}

fn scan(own: &mut Own) -> Result<(), String> {
    let conns = [own.open(own.trove)?, own.open(own.reference)?];
    let fill: Vec<String> = (0..500).map(|i| format!("k{i}")).chain(["".into(), "a".into(), "*".into()]).flat_map(|key| [key, "1".into()]).collect();
    for conn in conns {
        own.reply(conn, &format!("MSET {}", fill.join(" ")))?;
        own.reply(conn, "SET k1old v PXAT 1")?;
    }
    let scans: [(&[&[u8]], usize); 13] = [
        (&[], 503),
        (&[b"MATCH", b"*"], 503),
        (&[b"MATCH", b"**"], 502),
        (&[b"MATCH", b""], 1),
        // The bounds are signed, so `*` is among them.
        (&[b"MATCH", b"[a-\xff]"], 2),
        (&[b"MATCH", b"k1*"], 111),
        (&[b"MATCH", b"none", b"COUNT", b"30"], 0),
        (&[b"COUNT", b"50"], 503),
        (&[b"COUNT", b"9223372036854775807"], 503),
        (&[b"TYPE", b"string"], 503),
        (&[b"TYPE", b"hash"], 0),
        (&[b"TYPE", b"foo"], 0),
        (&[b"match", b"*5", b"count", b"20", b"type", b"STRING"], 50),
    ];
    for (options, count) in scans {
        let options: Vec<Vec<u8>> = options.iter().map(|option| option.to_vec()).collect();
        let [ours, theirs] = [scan_all(own, conns[0], &options)?, scan_all(own, conns[1], &options)?];
        if ours != theirs || ours.len() != count {
            return Err(format!("SCAN with {:?}: Trove finds {} keys, the reference {}, expected {count}", options, ours.len(), theirs.len()));
        }
    }
    Ok(())
}

/// Each server names only live keys, and Trove in time all of them.
fn randomkey(own: &mut Own) -> Result<(), String> {
    for port in [own.trove, own.reference] {
        let conn = own.open(port)?;
        own.reply(conn, "MSET a 1 b 2 c 3")?;
        own.reply(conn, "SET old v PXAT 1")?;
        let mut found = BTreeSet::new();
        for _ in 0..200 {
            found.insert(own.reply(conn, "RANDOMKEY")?.0);
        }
        if found != [&b"$1\r\na\r\n"[..], b"$1\r\nb\r\n", b"$1\r\nc\r\n"].map(<[u8]>::to_vec).into() {
            return Err(format!("RANDOMKEY on port {port} gave {found:?}"));
        }
    }
    Ok(())
}
