//! Commands about keys, whatever they hold

use bytes::Bytes;
use std::collections::HashSet;
use trove_protocol::Reply;
use trove_storage::BatchEntry;

use super::{is, syntax_error, Ctx};

pub fn del(ctx: &mut Ctx<'_>, args: &[Bytes]) -> Result<Reply, Reply> {
    let (db, mut seen) = (ctx.db(), HashSet::new());
    for key in &args[1..] {
        if db.exists(key, ctx.now) && seen.insert(key) {
            ctx.delete(key);
        }
    }
    Ok(Reply::Int(seen.len() as i64))
}

/// Milliseconds left, -1 without a deadline, -2 without the key
fn time_left(ctx: &Ctx<'_>, key: &[u8]) -> i64 {
    match ctx.read(key) {
        None => -2,
        Some(entry) => entry.expiry.map_or(-1, |deadline| deadline.pttl(ctx.now)),
    }
}

pub fn pttl(ctx: &mut Ctx<'_>, args: &[Bytes]) -> Result<Reply, Reply> {
    Ok(Reply::Int(time_left(ctx, &args[1])))
}

pub fn ttl(ctx: &mut Ctx<'_>, args: &[Bytes]) -> Result<Reply, Reply> {
    let ms = time_left(ctx, &args[1]);
    // Rounded to the nearest second; written so that it cannot overflow
    Ok(Reply::Int(if ms < 0 { ms } else { ms / 1000 + i64::from(ms % 1000 >= 500) }))
}

pub fn flushall(ctx: &mut Ctx<'_>, args: &[Bytes]) -> Result<Reply, Reply> {
    if args.len() > 2 || args.get(1).is_some_and(|arg| !is(arg, "sync") && !is(arg, "async")) {
        return Err(syntax_error());
    }
    // ponytail: ASYNC frees the memory as SYNC does, while other clients wait; hand the old contents to a thread if that takes too long.
    let keyspace = &ctx.engine.keyspace;
    let filled = (0..keyspace.db_count() as u8).filter(|i| keyspace.database(*i).is_some_and(|db| !db.is_empty()));
    ctx.changes.extend(filled.map(BatchEntry::flush));
    Ok(Reply::Status("OK"))
}
