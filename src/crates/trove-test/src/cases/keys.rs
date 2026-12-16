use crate::case::*;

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
    ]
}
