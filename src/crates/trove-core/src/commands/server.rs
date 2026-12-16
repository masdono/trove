//! Commands about the server

use bytes::Bytes;
use std::collections::{HashMap, HashSet};
use std::fmt::Write;
use std::iter;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::LazyLock;
use trove_protocol::Reply;

use trove_storage::keyspace::glob_match_nocase;

use super::{error, head, is, is_supported, syntax_error, Ctx};
use crate::engine::After;
use crate::metadata::{self, Command};

pub fn shutdown(ctx: &mut Ctx<'_>, args: &[Bytes]) -> Result<Reply, Reply> {
    // Checked as in Redis, but without effect: there are no snapshots.
    let given = |word| args[1..].iter().any(|arg| is(arg, word));
    let known = |arg| ["save", "nosave", "now", "force", "abort"].into_iter().any(|word| is(arg, word));
    let other = given("save") || given("nosave") || given("now") || given("force");
    if !args[1..].iter().all(|arg| known(arg)) || (given("abort") && other) || (given("save") && given("nosave")) {
        return Err(syntax_error());
    }
    if given("abort") {
        return Err(error("ERR No shutdown in progress."));
    }
    ctx.after = After::Shutdown;
    Ok(Reply::Status("OK"))
}

/// The commands that Trove supports
fn supported() -> impl Iterator<Item = &'static Command> {
    metadata::all().iter().filter(|command| is_supported(command))
}

/// The supported command with this name: `get`, or `client|id`
fn named(name: &[u8]) -> Option<&'static Command> {
    let command = match name.iter().position(|byte| *byte == b'|') {
        Some(at) => metadata::find_sub(metadata::find(&name[..at])?, &name[at + 1..]),
        None => metadata::find(name),
    };
    command.filter(|command| is_supported(command))
}

/// The recorded elements of COMMAND INFO and COMMAND DOCS for each supported command and subcommand,
/// without the subcommands that Trove lacks. Shared by all replies, because a request can name a command a million times.
static SHOWN: LazyLock<HashMap<&str, (Reply, Reply)>> = LazyLock::new(|| {
    let commands = supported().flat_map(|command| iter::once(command).chain(&command.subcommands)).filter(|command| is_supported(command));
    commands.map(|command| (&command.name[..], without_unsupported(command))).collect()
});

fn without_unsupported(command: &Command) -> (Reply, Reply) {
    let keep = |name: &Reply| matches!(name, Reply::Bulk(name) if named(name).is_some());
    let (mut info, mut docs) = (command.info.clone(), command.docs.clone());
    if let Reply::Array(parts) = &mut info {
        if let Some(Reply::Array(subs) | Reply::Set(subs)) = parts.get_mut(9) {
            subs.retain(|sub| matches!(sub, Reply::Array(parts) if keep(&parts[0])));
        }
    }
    if let Reply::Map(entries) = &mut docs {
        for (key, value) in entries {
            if let (Reply::Bulk(key), Reply::Map(subs)) = (key, value) {
                if &key[..] == b"subcommands" {
                    subs.retain(|(name, _)| keep(name));
                }
            }
        }
    }
    (info, docs)
}

fn info_of(command: &'static Command) -> Reply {
    Reply::Shared(&SHOWN[&command.name[..]].0)
}

fn docs_of(command: &'static Command) -> (Reply, Reply) {
    (Reply::Bulk(Bytes::from_static(command.name.as_bytes())), Reply::Shared(&SHOWN[&command.name[..]].1))
}

pub fn command(_: &mut Ctx<'_>, _: &[Bytes]) -> Result<Reply, Reply> {
    Ok(Reply::Array(supported().map(info_of).collect()))
}

pub fn command_count(_: &mut Ctx<'_>, _: &[Bytes]) -> Result<Reply, Reply> {
    Ok(Reply::Int(supported().count() as i64))
}

pub fn command_info(ctx: &mut Ctx<'_>, args: &[Bytes]) -> Result<Reply, Reply> {
    if args.len() == 2 {
        return command(ctx, args);
    }
    Ok(Reply::Array(args[2..].iter().map(|name| named(name).map_or(Reply::Null, info_of)).collect()))
}

pub fn command_docs(_: &mut Ctx<'_>, args: &[Bytes]) -> Result<Reply, Reply> {
    Ok(Reply::Map(match &args[2..] {
        [] => supported().map(docs_of).collect(),
        names => names.iter().filter_map(|name| named(name)).map(docs_of).collect(),
    }))
}

/// Takes names and patterns, in any case.
// ponytail: a pattern is matched under the engine lock, as with KEYS; a huge bracket pattern holds everyone up
// (1.45 s for 16 MiB). Limit the length of patterns if that gets in the way.
pub fn config_get(ctx: &mut Ctx<'_>, args: &[Bytes]) -> Result<Reply, Reply> {
    let config = &ctx.engine.config;
    let known: [(&str, String); 7] = [
        // Every change is in the journal.
        ("appendonly", "yes".into()),
        ("databases", ctx.engine.keyspace.db_count().to_string()),
        ("maxclients", config.max_clients.to_string()),
        ("maxmemory", config.max_memory.to_string()),
        ("maxmemory-policy", "noeviction".into()),
        ("port", config.port.to_string()),
        ("save", String::new()),
    ];
    let (mut found, mut seen) = (Vec::new(), HashSet::new());
    for arg in &args[2..] {
        // Like Redis it looks for a pattern no further than a zero byte.
        let pattern = head(arg, arg.len());
        let is_pattern = pattern.iter().any(|byte| b"*?[".contains(byte));
        for (name, value) in &known {
            // A name without a pattern comes back as it was written.
            let shown = match is_pattern {
                true if glob_match_nocase(name.as_bytes(), pattern) => Bytes::from_static(name.as_bytes()),
                false if arg.eq_ignore_ascii_case(name.as_bytes()) => arg.clone(),
                _ => continue,
            };
            if seen.insert(shown.clone()) {
                found.push((Reply::Bulk(shown), Reply::Bulk(value.clone().into())));
            }
        }
    }
    Ok(Reply::Map(found))
}

pub fn time(ctx: &mut Ctx<'_>, _: &[Bytes]) -> Result<Reply, Reply> {
    // The clock of the engine counts milliseconds.
    let parts = [ctx.now / 1000, ctx.now % 1000 * 1000];
    Ok(Reply::Array(parts.map(|part| Reply::Bulk(part.to_string().into())).into()))
}

pub fn info(ctx: &mut Ctx<'_>, args: &[Bytes]) -> Result<Reply, Reply> {
    let everything = args.len() == 1
        || args[1..].iter().any(|arg| ["default", "all", "everything"].into_iter().any(|word| is(arg, word)));
    let mut out = String::new();
    for (title, write) in SECTIONS {
        // After a journal failure the numbers of keys could show changes that were never confirmed.
        let hidden = ctx.journal_failed && title == "Keyspace";
        if hidden || !(everything || args[1..].iter().any(|arg| is(arg, title))) {
            continue;
        }
        let gap = if out.is_empty() { "" } else { "\r\n" };
        let _ = write!(out, "{gap}# {title}\r\n");
        write(ctx, &mut out);
    }
    Ok(Reply::Verbatim(out.into()))
}

type Section = fn(&Ctx<'_>, &mut String);

const SECTIONS: [(&str, Section); 7] = [
    ("Server", server),
    ("Clients", clients),
    ("Memory", memory),
    ("Persistence", persistence),
    ("Stats", stats),
    ("Replication", |_, out| out.push_str("role:master\r\nconnected_slaves:0\r\n")),
    ("Keyspace", keyspace),
];

fn field(out: &mut String, name: &str, value: impl std::fmt::Display) {
    let _ = write!(out, "{name}:{value}\r\n");
}

fn count(counter: &AtomicU64) -> u64 {
    counter.load(Ordering::Relaxed)
}

fn server(ctx: &Ctx<'_>, out: &mut String) {
    field(out, "redis_version", "7.2.17");
    field(out, "trove_version", env!("CARGO_PKG_VERSION"));
    field(out, "redis_mode", "standalone");
    field(out, "os", format_args!("{} {}", std::env::consts::OS, std::env::consts::ARCH));
    field(out, "arch_bits", usize::BITS);
    field(out, "process_id", std::process::id());
    field(out, "run_id", &ctx.engine.run_id);
    field(out, "tcp_port", ctx.engine.config.port);
    field(out, "uptime_in_seconds", ctx.engine.stats().uptime_seconds());
}

fn clients(ctx: &Ctx<'_>, out: &mut String) {
    field(out, "connected_clients", count(&ctx.engine.stats().connected_clients));
    field(out, "maxclients", ctx.engine.config.max_clients);
}

fn memory(ctx: &Ctx<'_>, out: &mut String) {
    if !ctx.journal_failed {
        let used = ctx.engine.keyspace.total_memory();
        field(out, "used_memory", used);
        field(out, "used_memory_human", human(used));
    }
    field(out, "maxmemory", ctx.engine.config.max_memory);
    field(out, "maxmemory_policy", "noeviction");
}

/// `315B`, `1.50K`, `2.00G`
fn human(bytes: usize) -> String {
    if bytes < 1024 {
        return format!("{bytes}B");
    }
    let (mut value, mut unit) = (bytes as f64 / 1024.0, 0);
    while value >= 1024.0 && unit < 4 {
        value /= 1024.0;
        unit += 1;
    }
    format!("{value:.2}{}", ["K", "M", "G", "T", "P"][unit])
}

fn persistence(ctx: &Ctx<'_>, out: &mut String) {
    field(out, "loading", 0);
    field(out, "journal_status", if ctx.journal_failed { "failed" } else { "ok" });
}

fn stats(ctx: &Ctx<'_>, out: &mut String) {
    let stats = ctx.engine.stats();
    field(out, "total_connections_received", count(&stats.connections));
    field(out, "total_commands_processed", count(&stats.commands));
    field(out, "rejected_connections", count(&stats.rejected_connections));
    if !ctx.journal_failed {
        field(out, "expired_keys", count(&stats.expired_keys));
        field(out, "keyspace_hits", count(&stats.keyspace_hits));
        field(out, "keyspace_misses", count(&stats.keyspace_misses));
    }
}

fn keyspace(ctx: &Ctx<'_>, out: &mut String) {
    for index in 0..ctx.engine.keyspace.db_count() as u8 {
        let db = ctx.engine.keyspace.database(index).expect("counted");
        if !db.is_empty() {
            let value = format_args!("keys={},expires={},avg_ttl={}", db.len(), db.keys_with_expiry(), db.average_ttl(ctx.now)).to_string();
            field(out, &format!("db{index}"), value);
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn human_sizes() {
        for (bytes, text) in [(0, "0B"), (1023, "1023B"), (1536, "1.50K"), (2 << 30, "2.00G"), (1 << 60, "1024.00P")] {
            assert_eq!(super::human(bytes), text);
        }
    }
}
