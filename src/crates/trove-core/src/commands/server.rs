//! Commands about the server

use bytes::Bytes;
use std::fmt::Write;
use std::sync::atomic::{AtomicU64, Ordering};
use trove_protocol::Reply;

use super::{error, is, syntax_error, Ctx};
use crate::engine::After;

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
