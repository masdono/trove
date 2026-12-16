//! Commands about keys, whatever they hold

use bytes::Bytes;
use std::collections::HashSet;
use std::ops::Range;
use trove_protocol::Reply;
use trove_storage::{BatchEntry, KeyEntry};

use super::strings::Time;
use super::{database_number, error, head, integer_or_error, is, syntax_error, Ctx};

/// Also UNLINK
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
    Ok(Reply::Int(in_seconds(time_left(ctx, &args[1]))))
}

/// Rounded to the nearest second, and -1 and -2 as they are; written so that it cannot overflow
fn in_seconds(ms: i64) -> i64 {
    if ms < 0 { ms } else { ms / 1000 + i64::from(ms % 1000 >= 500) }
}

pub fn pexpiretime(ctx: &mut Ctx<'_>, args: &[Bytes]) -> Result<Reply, Reply> {
    Ok(Reply::Int(deadline(ctx, &args[1])))
}

pub fn expiretime(ctx: &mut Ctx<'_>, args: &[Bytes]) -> Result<Reply, Reply> {
    Ok(Reply::Int(in_seconds(deadline(ctx, &args[1]))))
}

/// Milliseconds since 1970, -1 without a deadline, -2 without the key
fn deadline(ctx: &Ctx<'_>, key: &[u8]) -> i64 {
    ctx.read(key).map_or(-2, |entry| expiry_of(&entry).unwrap_or(-1))
}

fn expiry_of(entry: &KeyEntry) -> Option<i64> {
    entry.expiry.map(|deadline| deadline.as_millis() as i64)
}

pub fn expire(ctx: &mut Ctx<'_>, args: &[Bytes]) -> Result<Reply, Reply> {
    set_deadline(ctx, args, Time::Ex, "expire")
}

pub fn pexpire(ctx: &mut Ctx<'_>, args: &[Bytes]) -> Result<Reply, Reply> {
    set_deadline(ctx, args, Time::Px, "pexpire")
}

pub fn expireat(ctx: &mut Ctx<'_>, args: &[Bytes]) -> Result<Reply, Reply> {
    set_deadline(ctx, args, Time::ExAt, "expireat")
}

pub fn pexpireat(ctx: &mut Ctx<'_>, args: &[Bytes]) -> Result<Reply, Reply> {
    set_deadline(ctx, args, Time::PxAt, "pexpireat")
}

fn set_deadline(ctx: &mut Ctx<'_>, args: &[Bytes], time: Time, command: &str) -> Result<Reply, Reply> {
    let key = &args[1];
    let (mut nx, mut xx, mut gt, mut lt) = (false, false, false, false);
    for option in &args[3..] {
        match option {
            _ if is(option, "nx") => nx = true,
            _ if is(option, "xx") => xx = true,
            _ if is(option, "gt") => gt = true,
            _ if is(option, "lt") => lt = true,
            _ => return Err(error([b"ERR Unsupported option ", head(option, option.len())].concat())),
        }
    }
    if nx && (xx || gt || lt) {
        return Err(error("ERR NX and XX, GT or LT options at the same time are not compatible"));
    }
    if gt && lt {
        return Err(error("ERR GT and LT options at the same time are not compatible"));
    }
    let new = time.moment(&args[2], ctx.now, command)?;
    let Some(entry) = ctx.db().peek(key, ctx.now) else { return Ok(Reply::Int(0)) };
    let old = expiry_of(&entry);
    // For GT and LT no deadline is later than any other.
    if (nx && old.is_some()) || (xx && old.is_none()) || (gt && old.is_none_or(|old| new <= old)) || (lt && old.is_some_and(|old| new >= old)) {
        return Ok(Reply::Int(0));
    }
    if new <= ctx.now as i64 {
        ctx.delete(key);
    } else {
        ctx.set(ctx.session.db, key, entry.value, Some(new as u64));
    }
    Ok(Reply::Int(1))
}

pub fn persist(ctx: &mut Ctx<'_>, args: &[Bytes]) -> Result<Reply, Reply> {
    let Some(entry) = ctx.db().peek(&args[1], ctx.now).filter(|entry| entry.expiry.is_some()) else { return Ok(Reply::Int(0)) };
    ctx.set(ctx.session.db, &args[1], entry.value, None);
    Ok(Reply::Int(1))
}

/// Also TOUCH: both count a key as often as it is named.
pub fn exists(ctx: &mut Ctx<'_>, args: &[Bytes]) -> Result<Reply, Reply> {
    Ok(Reply::Int(args[1..].iter().filter(|key| ctx.read(key).is_some()).count() as i64))
}

pub fn type_(ctx: &mut Ctx<'_>, args: &[Bytes]) -> Result<Reply, Reply> {
    Ok(Reply::Status(ctx.read(&args[1]).map_or("none", |entry| entry.value.value_type().as_str())))
}

pub fn rename(ctx: &mut Ctx<'_>, args: &[Bytes]) -> Result<Reply, Reply> {
    rename_key(ctx, &args[1], &args[2], false).map(|_| Reply::Status("OK"))
}

pub fn renamenx(ctx: &mut Ctx<'_>, args: &[Bytes]) -> Result<Reply, Reply> {
    rename_key(ctx, &args[1], &args[2], true).map(|done| Reply::Int(done.into()))
}

/// False if the new name is taken and must not be
fn rename_key(ctx: &mut Ctx<'_>, from: &Bytes, to: &Bytes, only_new: bool) -> Result<bool, Reply> {
    let entry = ctx.db().peek(from, ctx.now).ok_or_else(|| error("ERR no such key"))?;
    if only_new && ctx.db().exists(to, ctx.now) {
        return Ok(false);
    }
    if from != to {
        ctx.put(ctx.session.db, to, entry);
        ctx.delete(from);
    }
    Ok(true)
}

fn same_object() -> Reply {
    error("ERR source and destination objects are the same")
}

pub fn copy(ctx: &mut Ctx<'_>, args: &[Bytes]) -> Result<Reply, Reply> {
    let (from, to) = (&args[1], &args[2]);
    let (mut db, mut replace) = (ctx.session.db, false);
    let mut rest = &args[3..];
    while let [option, after @ ..] = rest {
        rest = after;
        match after {
            _ if is(option, "replace") => replace = true,
            [number, after @ ..] if is(option, "db") => {
                db = database_number(ctx, number)?;
                rest = after;
            }
            _ => return Err(syntax_error()),
        }
    }
    if db == ctx.session.db && from == to {
        return Err(same_object());
    }
    let Some(entry) = ctx.read(from) else { return Ok(Reply::Int(0)) };
    if !replace && ctx.exists_in(db, to) {
        return Ok(Reply::Int(0));
    }
    ctx.put(db, to, entry);
    Ok(Reply::Int(1))
}

pub fn move_(ctx: &mut Ctx<'_>, args: &[Bytes]) -> Result<Reply, Reply> {
    let (key, db) = (&args[1], database_number(ctx, &args[2])?);
    if db == ctx.session.db {
        return Err(same_object());
    }
    let Some(entry) = ctx.db().peek(key, ctx.now).filter(|_| !ctx.exists_in(db, key)) else { return Ok(Reply::Int(0)) };
    ctx.put(db, key, entry);
    ctx.delete(key);
    Ok(Reply::Int(1))
}

pub fn keys(ctx: &mut Ctx<'_>, args: &[Bytes]) -> Result<Reply, Reply> {
    Ok(key_list(ctx.db().scan(0, Some(&args[1]), usize::MAX, |entry| !entry.is_expired(ctx.now)).1))
}

fn key_list(keys: Vec<Bytes>) -> Reply {
    Reply::Array(keys.into_iter().map(Reply::Bulk).collect())
}

pub fn scan(ctx: &mut Ctx<'_>, args: &[Bytes]) -> Result<Reply, Reply> {
    let cursor = cursor(&args[1]).ok_or_else(|| error("ERR invalid cursor"))?;
    let (mut pattern, mut kind, mut count) = (None, None, 10);
    for pair in args[2..].chunks(2) {
        let [option, value] = pair else { return Err(syntax_error()) };
        if is(option, "count") {
            count = integer_or_error(value)?;
            if count < 1 {
                return Err(syntax_error());
            }
        } else if is(option, "match") {
            pattern = Some(&value[..]);
        } else if is(option, "type") {
            kind = Some(value);
        } else {
            return Err(syntax_error());
        }
    }
    let (next, keys) = ctx.db().scan(cursor, pattern, count as usize, |entry| {
        let live = !entry.is_expired(ctx.now);
        // As in Redis, only TYPE looks the keys up. An unknown one fits no key, but the scan goes on.
        if kind.is_some() {
            ctx.count_lookup(live);
        }
        live && kind.is_none_or(|name| is(name, entry.value.value_type().as_str()))
    });
    Ok(Reply::Array(vec![Reply::Bulk(next.to_string().into()), key_list(keys)]))
}

/// As `strtoul` reads it: with a sign, up to a zero byte, and nothing is 0; but no spaces
fn cursor(arg: &[u8]) -> Option<u64> {
    let text = std::str::from_utf8(head(arg, arg.len())).ok()?;
    match text.strip_prefix('-') {
        Some(digits) if !digits.starts_with('+') => digits.parse().ok().map(u64::wrapping_neg),
        None if text.is_empty() => Some(0),
        _ => text.parse().ok(),
    }
}

pub fn randomkey(ctx: &mut Ctx<'_>, _: &[Bytes]) -> Result<Reply, Reply> {
    Ok(ctx.db().random_key(ctx.now).map_or(Reply::Null, Reply::Bulk))
}

pub fn dbsize(ctx: &mut Ctx<'_>, _: &[Bytes]) -> Result<Reply, Reply> {
    Ok(Reply::Int(ctx.db().len() as i64))
}

pub fn flushdb(ctx: &mut Ctx<'_>, args: &[Bytes]) -> Result<Reply, Reply> {
    flush(ctx, args, ctx.session.db..ctx.session.db + 1)
}

pub fn flushall(ctx: &mut Ctx<'_>, args: &[Bytes]) -> Result<Reply, Reply> {
    flush(ctx, args, 0..ctx.engine.keyspace.db_count() as u8)
}

fn flush(ctx: &mut Ctx<'_>, args: &[Bytes], databases: Range<u8>) -> Result<Reply, Reply> {
    if args.len() > 2 || args.get(1).is_some_and(|arg| !is(arg, "sync") && !is(arg, "async")) {
        return Err(syntax_error());
    }
    // ponytail: ASYNC frees the memory as SYNC does, while other clients wait; hand the old contents to a thread if that takes too long.
    let keyspace = &ctx.engine.keyspace;
    let filled = databases.filter(|i| keyspace.database(*i).is_some_and(|db| !db.is_empty()));
    ctx.changes.extend(filled.map(BatchEntry::flush));
    Ok(Reply::Status("OK"))
}
