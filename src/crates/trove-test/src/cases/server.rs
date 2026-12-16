use std::collections::HashMap;
use std::time::{Duration, Instant};
use tempfile::tempdir;
use trove_protocol::RespFrame;

use crate::case::*;
use crate::compare::{now, Own, Program};

const SUCCESS: Covers = Covers::Success(&[]);

pub fn cases() -> Vec<Case> {
    vec![
        own("info", info, &[("INFO", SUCCESS), ("INFO all", SUCCESS), ("INFO KEYSPACE replication", SUCCESS)]),
        steps("info_unknown_section", vec![cmd("INFO nope").ok(&[]), cmd("INFO nope nada").ok(&[])]),
        own(
            "shutdown",
            shutdown,
            &[
                ("SHUTDOWN", SUCCESS),
                ("SHUTDOWN NOSAVE", Covers::Success(&["NOSAVE"])),
                ("SHUTDOWN SAVE", Covers::Success(&["SAVE"])),
                ("SHUTDOWN NOW", Covers::Success(&["NOW"])),
                ("SHUTDOWN FORCE", Covers::Success(&["FORCE"])),
                ("shutdown nosave now force", Covers::Success(&["NOSAVE", "NOW", "FORCE"])),
            ],
        ),
        steps(
            "shutdown_errors",
            ["SHUTDOWN ABORT", "SHUTDOWN SAVE NOSAVE", "SHUTDOWN NOPE", "SHUTDOWN ABORT NOW", "SHUTDOWN ABORT ABORT", "SHUTDOWN SAVE ABORT X"]
                .iter()
                .flat_map(|line| [cmd(line).error(), cmd("PING")])
                .collect(),
        ),
        steps(
            "command",
            [
                "COMMAND",
                "COMMAND INFO",
                "COMMAND INFO GET ACL GET NOPE",
                "COMMAND INFO client CONFIG command set",
                "command info client|id CLIENT|ID client|list client|nope get|x client|id|x client| | acl|whoami time\0 ",
                "COMMAND DOCS",
                "COMMAND DOCS GET ACL",
                "COMMAND DOCS client CONFIG command set",
                "command docs client|id GET CLIENT|ID GET client|list client|nope get|x client|id|x client| | acl|whoami time\0 ",
                "COMMAND DOCS NOPE",
            ]
            .map(|line| cmd(line).ok(&[]).command())
            .into(),
        ),
        own("command_count", command_count, &[("COMMAND COUNT", SUCCESS)]),
        steps("command_errors", vec![cmd("COMMAND COUNT x").wrong_count(), cmd("COMMAND NOPE").error(), cmd("command nope x").error()]),
        own("config_get", config_get, &[("CONFIG GET *", SUCCESS), ("CONFIG GET port nope SAVE maxm* maxmemory", SUCCESS)]),
        // What the reference server says about a name that both know, and which patterns match it
        steps(
            "config_get_one",
            [
                "maxmemory",
                "MAXmemory",
                "maxmemory maxmemory",
                "maxmemory nope",
                "maxmemory-policy",
                "databases",
                "save",
                "nope",
                "nope*",
                "",
                "maxmemor?",
                "MAXMEMOR?",
                "max[m]emory",
                "max[M]emory",
                "max[^M]emory",
                "max[L-N]emory",
                "max[N-L]emory",
                "max[Z-a]emory",
                "max[\\M]emory",
                "max[\\m]emory",
                "max\\Memor?",
                "max\\memory",
                "maxmemory\\",
                "maxmemory\0",
                "maxmemory\0*",
                "maxmemor?\0x",
            ]
            .map(|names| cmd(&format!("CONFIG GET {names}")).ok(&[]))
            .into(),
        ),
        steps("config_errors", vec![cmd("CONFIG").wrong_count(), cmd("CONFIG GET").wrong_count(), cmd("CONFIG NOPE").error(), cmd("config nope x").error()]),
        own("time", time, &[("TIME", SUCCESS)]),
        steps("time_errors", vec![cmd("TIME x").wrong_count()]),
    ]
}

/// As many as COMMAND lists; that those are the right ones is in the case `command`.
fn command_count(own: &mut Own) -> Result<(), String> {
    let conn = own.open(own.trove)?;
    match (own.reply(conn, "COMMAND COUNT")?.1, own.reply(conn, "COMMAND")?.1) {
        (RespFrame::Integer(count), RespFrame::Array(Some(commands))) if count > 0 && count as usize == commands.len() => Ok(()),
        (count, RespFrame::Array(Some(commands))) => Err(format!("COMMAND COUNT is {count:?}, COMMAND lists {}", commands.len())),
        (_, other) => Err(format!("COMMAND: {other:?}")),
    }
}

fn config_get(own: &mut Own) -> Result<(), String> {
    let conn = own.open(own.trove)?;
    let clients = fields(own, conn, "INFO clients", &["Clients"], &[])?;
    let port = own.trove.to_string();
    let all = [
        ("appendonly", "yes"),
        ("databases", "16"),
        ("maxclients", &clients["maxclients"]),
        ("maxmemory", "0"),
        ("maxmemory-policy", "noeviction"),
        ("port", &port),
        ("save", ""),
    ];
    for (request, names) in [
        ("CONFIG GET *", &all.map(|(name, _)| name)[..]),
        // As in Redis, a name without a pattern comes back as it was written.
        ("CONFIG GET port nope SAVE maxm* maxmemory", &["SAVE", "maxmemory", "maxmemory-policy", "port"]),
        ("CONFIG GET maxmemory MAXMEMORY MAXmemor?", &["MAXMEMORY", "maxmemory"]),
        ("CONFIG GET requirepass *pass* *auth*", &[]),
    ] {
        let bulk = |item: RespFrame| match item {
            RespFrame::BulkString(Some(text)) => Ok(String::from_utf8_lossy(&text).into_owned()),
            other => Err(format!("{request}: {other:?}")),
        };
        let items: Vec<String> = match own.reply(conn, request)?.1 {
            RespFrame::Array(Some(items)) if own.version == 2 => items.into_iter().map(|item| bulk(*item)).collect::<Result<_, _>>()?,
            RespFrame::Map(Some(pairs)) if own.version == 3 => pairs.into_iter().flat_map(|(name, value)| [bulk(*name), bulk(*value)]).collect::<Result<_, _>>()?,
            other => return Err(format!("{request}: {other:?}")),
        };
        let mut pairs: Vec<(&str, &str)> = items.chunks(2).map(|pair| (&pair[0][..], pair.get(1).map_or("(missing)", |value| value))).collect();
        pairs.sort();
        let want: Vec<(&str, &str)> = names.iter().map(|name| (*name, all.iter().find(|(known, _)| known.eq_ignore_ascii_case(name)).expect("known").1)).collect();
        if pairs != want {
            return Err(format!("{request}: {pairs:?} and not {want:?}"));
        }
    }
    Ok(())
}

/// Between the times at which the request was sent and answered
fn time(own: &mut Own) -> Result<(), String> {
    let conn = own.open(own.trove)?;
    let sent = now();
    let reply = own.reply(conn, "TIME")?.1;
    let received = now();
    let RespFrame::Array(Some(parts)) = &reply else { return Err(format!("TIME: {reply:?}")) };
    let numbers: Vec<u64> = parts.iter().filter_map(|part| match &**part {
        RespFrame::BulkString(Some(text)) => std::str::from_utf8(text).ok()?.parse().ok(),
        _ => None,
    }).collect();
    match numbers[..] {
        [seconds, micros] if parts.len() == 2 && micros < 1_000_000 && (sent..=received).contains(&(seconds * 1000 + micros / 1000)) => Ok(()),
        _ => Err(format!("TIME: {reply:?}, asked between {sent} and {received}")),
    }
}

/// The sections of INFO and their fields, without those of `Keyspace`
const SECTIONS: [(&str, &[&str]); 7] = [
    ("Server", &["redis_version", "trove_version", "redis_mode", "os", "arch_bits", "process_id", "run_id", "tcp_port", "uptime_in_seconds"]),
    ("Clients", &["connected_clients", "maxclients"]),
    ("Memory", &["used_memory", "used_memory_human", "maxmemory", "maxmemory_policy"]),
    ("Persistence", &["loading", "journal_status"]),
    ("Stats", &["total_connections_received", "total_commands_processed", "rejected_connections", "expired_keys", "keyspace_hits", "keyspace_misses"]),
    ("Replication", &["role", "connected_slaves"]),
    ("Keyspace", &[]),
];

type Fields = HashMap<String, String>;

/// Asks for INFO, which must have exactly these sections, with the fields `databases` in the last one.
fn fields(own: &mut Own, conn: usize, request: &str, sections: &[&str], databases: &[&str]) -> Result<Fields, String> {
    let text = match own.reply(conn, request)?.1 {
        RespFrame::BulkString(Some(text)) if own.version == 2 => text,
        RespFrame::VerbatimString { format, data } if own.version == 3 && &format[..] == b"txt" => data,
        other => return Err(format!("{request}: {other:?}")),
    };
    let text = std::str::from_utf8(&text).map_err(|e| e.to_string())?;
    let mut fields = Fields::new();
    // The lines without the values of the fields
    let shape: String = text.split_inclusive("\r\n").map(|line| match line.strip_suffix("\r\n").and_then(|line| line.split_once(':')) {
        Some((name, value)) => {
            fields.insert(name.into(), value.into());
            format!("{name}:\r\n")
        }
        None => line.to_string(),
    }).collect();
    let expected = SECTIONS.iter().filter(|(title, _)| sections.contains(title)).map(|(title, names)| {
        let names = if *title == "Keyspace" { databases } else { names };
        format!("# {title}\r\n{}", names.iter().map(|name| format!("{name}:\r\n")).collect::<String>())
    });
    if shape == expected.collect::<Vec<_>>().join("\r\n") { Ok(fields) } else { Err(format!("{request} has other sections or fields:\n{text}")) }
}

fn expect(fields: &Fields, name: &str, want: impl ToString) -> Result<(), String> {
    let (value, want) = (fields.get(name), want.to_string());
    if value == Some(&want) { Ok(()) } else { Err(format!("INFO {name} is {value:?} and not {want}")) }
}

fn number(fields: &Fields, name: &str) -> Result<u64, String> {
    fields.get(name).and_then(|value| value.parse().ok()).ok_or_else(|| format!("INFO {name} is not a number: {:?}", fields.get(name)))
}

fn info(own: &mut Own) -> Result<(), String> {
    let dir = tempdir().map_err(|e| e.to_string())?;
    let server = Program::start(&dir.path().join("data"))?;
    let conn = own.open(server.port)?;
    let all: Vec<&str> = SECTIONS.iter().map(|(title, _)| *title).collect();

    let first = fields(own, conn, "INFO", &all, &[])?;
    for (name, value) in [
        ("redis_version", "7.2.17"),
        ("trove_version", env!("CARGO_PKG_VERSION")),
        ("redis_mode", "standalone"),
        ("os", &format!("{} {}", std::env::consts::OS, std::env::consts::ARCH)),
        ("arch_bits", "64"),
        ("process_id", &server.id().to_string()),
        ("tcp_port", &server.port.to_string()),
        ("connected_clients", "1"),
        ("used_memory", "0"),
        ("used_memory_human", "0B"),
        ("maxmemory", "0"),
        ("maxmemory_policy", "noeviction"),
        ("loading", "0"),
        ("journal_status", "ok"),
        ("total_connections_received", "1"),
        ("rejected_connections", "0"),
        ("expired_keys", "0"),
        ("keyspace_hits", "0"),
        ("keyspace_misses", "0"),
        ("role", "master"),
        ("connected_slaves", "0"),
    ] {
        expect(&first, name, value)?;
    }
    let run_id = &first["run_id"];
    if run_id.len() != 40 || !run_id.bytes().all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f')) {
        return Err(format!("run_id is {run_id}"));
    }
    // Lower than the default only where the system allows fewer open files
    if !(1..=10_000).contains(&number(&first, "maxclients")?) || number(&first, "uptime_in_seconds")? > 60 {
        return Err("maxclients or uptime_in_seconds is wrong".into());
    }
    // HELLO 3 was one of them.
    let commands = number(&first, "total_commands_processed")?;
    if commands != u64::from(own.version == 3) {
        return Err(format!("{commands} commands processed before the first one"));
    }

    // The INFO before counts. A request with a wrong number of arguments does not.
    for request in ["SET a 1", "SET b 1 PX 100000", "SELECT 3", "SET c 1", "GET c", "GET none", "TTL none", "GET"] {
        own.reply(conn, request)?;
    }
    let other = own.open(server.port)?;
    // Only its reply shows that the server has accepted the connection.
    own.reply(other, "PING")?;
    let commands = commands + 9 + u64::from(own.version == 3);
    let second = fields(own, conn, "INFO all", &all, &["db0", "db3"])?;
    for (name, value) in [
        ("total_commands_processed", commands),
        ("total_connections_received", 2),
        ("connected_clients", 2),
        ("keyspace_hits", 1),
        ("keyspace_misses", 2),
    ] {
        expect(&second, name, value)?;
    }
    expect(&second, "run_id", run_id)?;
    expect(&second, "db3", "keys=1,expires=0,avg_ttl=0")?;
    let ttl = second["db0"].strip_prefix("keys=2,expires=1,avg_ttl=").and_then(|ttl| ttl.parse::<u64>().ok());
    if !ttl.is_some_and(|ttl| (40_000..=100_000).contains(&ttl)) {
        return Err(format!("db0 is {}", second["db0"]));
    }
    let used = number(&second, "used_memory")?;
    if !(1..1024).contains(&used) {
        return Err(format!("used_memory is {used} for three small keys"));
    }
    expect(&second, "used_memory_human", format!("{used}B"))?;

    // The server removes an expired key by itself.
    own.reply(conn, "SET old 1 PX 1")?;
    let start = Instant::now();
    while number(&fields(own, conn, "INFO stats", &["Stats"], &[])?, "expired_keys")? == 0 {
        if start.elapsed() > Duration::from_secs(10) {
            return Err("an expired key was not counted".into());
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    let third = fields(own, conn, "INFO everything nope", &all, &["db0", "db3"])?;
    expect(&third, "expired_keys", 1)?;

    for (title, _) in SECTIONS {
        fields(own, other, &format!("INFO {}", title.to_lowercase()), &[title], &["db0", "db3"])?;
    }
    fields(own, conn, "INFO default", &all, &["db0", "db3"])?;
    // In the order of the server, not of the request
    fields(own, conn, "INFO KEYSPACE replication", &["Replication", "Keyspace"], &["db0", "db3"])?;
    Ok(())
}

/// Each option on a server of its own: no reply, exit code 0, and the data is there after a restart.
fn shutdown(own: &mut Own) -> Result<(), String> {
    for request in ["SHUTDOWN", "SHUTDOWN NOSAVE", "SHUTDOWN SAVE", "SHUTDOWN NOW", "SHUTDOWN FORCE", "shutdown nosave now force"] {
        let dir = tempdir().map_err(|e| e.to_string())?;
        let data = dir.path().join("data");
        let mut server = Program::start(&data)?;
        let (conn, other) = (own.open(server.port)?, own.open(server.port)?);
        own.reply(conn, "SET k v")?;
        if let Some((raw, _)) = own.ask(conn, &words(request))? {
            return Err(format!("{request}: a reply: {}", raw.escape_ascii()));
        }
        own.expect_end(other)?;
        match server.exit_code()? {
            Some(0) => {}
            code => return Err(format!("{request}: exit code {code:?}")),
        }
        let again = Program::start(&data)?;
        let conn = own.open(again.port)?;
        own.send(conn, &[words("GET k")])?;
        own.expect(conn, &[b"$1\r\nv\r\n"])?;
        own.shut_down(&words(request));
    }
    Ok(())
}
