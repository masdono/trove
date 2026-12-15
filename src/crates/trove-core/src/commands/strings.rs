//! Commands about strings

use bytes::Bytes;
use trove_protocol::Reply;

use super::{error, integer_or_error, is, syntax_error, wrong_count, Ctx};

pub fn get(ctx: &mut Ctx<'_>, args: &[Bytes]) -> Result<Reply, Reply> {
    Ok(ctx.read_text(&args[1])?.map_or(Reply::Null, Reply::Bulk))
}

pub fn mget(ctx: &mut Ctx<'_>, args: &[Bytes]) -> Result<Reply, Reply> {
    let value = |key: &Bytes| ctx.read_text(key).ok().flatten().map_or(Reply::Null, Reply::Bulk);
    Ok(Reply::Array(args[1..].iter().map(value).collect()))
}

pub fn mset(ctx: &mut Ctx<'_>, args: &[Bytes]) -> Result<Reply, Reply> {
    if args.len() % 2 == 0 {
        return Err(wrong_count("mset"));
    }
    for pair in args[1..].chunks_exact(2) {
        ctx.set_text(&pair[0], pair[1].clone(), None);
    }
    Ok(Reply::Status("OK"))
}

/// How the time of an option is meant
#[derive(Clone, Copy, PartialEq)]
enum Time {
    Ex,
    Px,
    ExAt,
    PxAt,
}

impl Time {
    fn option(arg: &[u8]) -> Option<Time> {
        [("ex", Time::Ex), ("px", Time::Px), ("exat", Time::ExAt), ("pxat", Time::PxAt)]
            .into_iter()
            .find_map(|(word, time)| is(arg, word).then_some(time))
    }

    /// The deadline in ms; refuses a time of zero or less and one that overflows
    fn deadline(self, arg: &Bytes, now: u64, command: &str) -> Result<u64, Reply> {
        let number = integer_or_error(arg)?;
        let unit = if matches!(self, Time::Ex | Time::ExAt) { 1000 } else { 1 };
        let base = if matches!(self, Time::Ex | Time::Px) { now as i64 } else { 0 };
        let deadline = number.checked_mul(unit).and_then(|ms| ms.checked_add(base));
        match deadline {
            Some(ms) if number > 0 => Ok(ms as u64),
            _ => Err(error(format!("ERR invalid expire time in '{command}' command"))),
        }
    }
}

pub fn set(ctx: &mut Ctx<'_>, args: &[Bytes]) -> Result<Reply, Reply> {
    let (key, value) = (&args[1], &args[2]);
    let (mut nx, mut xx, mut get, mut keep_ttl, mut time) = (false, false, false, false, None::<(Time, &Bytes)>);
    let mut rest = &args[3..];
    while let [option, after @ ..] = rest {
        rest = after;
        if is(option, "nx") && !xx {
            nx = true;
        } else if is(option, "xx") && !nx {
            xx = true;
        } else if is(option, "get") {
            get = true;
        } else if is(option, "keepttl") && time.is_none() {
            keep_ttl = true;
        } else if let (Some(unit), false, [arg, after @ ..]) = (Time::option(option), keep_ttl, after) {
            // The same option twice is allowed, the last one counts.
            if time.is_some_and(|(earlier, _)| earlier != unit) {
                return Err(syntax_error());
            }
            time = Some((unit, arg));
            rest = after;
        } else {
            return Err(syntax_error());
        }
    }

    let mut deadline = time.map(|(unit, arg)| unit.deadline(arg, ctx.now, "set")).transpose()?;
    let old = if get { Some(ctx.read_text(key)?.map_or(Reply::Null, Reply::Bulk)) } else { None };
    let entry = ctx.db().peek(key, ctx.now);
    if (nx && entry.is_some()) || (xx && entry.is_none()) {
        return Ok(old.unwrap_or(Reply::Null));
    }
    if keep_ttl {
        deadline = entry.and_then(|e| e.expiry).map(|d| d.as_millis());
    }
    ctx.set_text(key, value.clone(), deadline);
    Ok(old.unwrap_or(Reply::Status("OK")))
}
