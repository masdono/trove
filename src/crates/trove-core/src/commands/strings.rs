//! Commands about strings

use bytes::Bytes;
use std::ffi::{c_char, c_int, CStr, CString};
use trove_protocol::Reply;

use super::{error, integer_or_error, is, syntax_error, text_of, wrong_count, Ctx};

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

/// How the time of an option, or of a command such as EXPIRE, is meant
#[derive(Clone, Copy, PartialEq)]
pub enum Time {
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

    /// The deadline in ms, which may have passed; refuses one that overflows
    pub fn moment(self, arg: &Bytes, now: u64, command: &str) -> Result<i64, Reply> {
        let unit = if matches!(self, Time::Ex | Time::ExAt) { 1000 } else { 1 };
        let base = if matches!(self, Time::Ex | Time::Px) { now as i64 } else { 0 };
        let moment = integer_or_error(arg)?.checked_mul(unit).and_then(|ms| ms.checked_add(base));
        moment.ok_or_else(|| invalid_time(command))
    }

    /// The same, but refuses a time of zero or less
    fn deadline(self, arg: &Bytes, now: u64, command: &str) -> Result<u64, Reply> {
        if integer_or_error(arg)? <= 0 {
            return Err(invalid_time(command));
        }
        self.moment(arg, now, command).map(|ms| ms as u64)
    }
}

fn invalid_time(command: &str) -> Reply {
    error(format!("ERR invalid expire time in '{command}' command"))
}

/// The options of SET, and of GETEX, which knows only the times and PERSIST
#[derive(Default)]
struct Options<'a> {
    nx: bool,
    xx: bool,
    get: bool,
    keep_ttl: bool,
    persist: bool,
    time: Option<(Time, &'a Bytes)>,
}

impl<'a> Options<'a> {
    fn parse(mut rest: &'a [Bytes], getex: bool) -> Result<Self, Reply> {
        let mut options = Options::default();
        while let [option, after @ ..] = rest {
            rest = after;
            if !getex && is(option, "nx") && !options.xx {
                options.nx = true;
            } else if !getex && is(option, "xx") && !options.nx {
                options.xx = true;
            } else if !getex && is(option, "get") {
                options.get = true;
            } else if !getex && is(option, "keepttl") && options.time.is_none() {
                options.keep_ttl = true;
            } else if getex && is(option, "persist") && options.time.is_none() {
                options.persist = true;
            } else if let (Some(unit), false, [arg, after @ ..]) = (Time::option(option), options.keep_ttl || options.persist, after) {
                // The same option twice is allowed, the last one counts.
                if options.time.is_some_and(|(earlier, _)| earlier != unit) {
                    return Err(syntax_error());
                }
                options.time = Some((unit, arg));
                rest = after;
            } else {
                return Err(syntax_error());
            }
        }
        Ok(options)
    }
}

pub fn set(ctx: &mut Ctx<'_>, args: &[Bytes]) -> Result<Reply, Reply> {
    let (key, value) = (&args[1], &args[2]);
    let Options { nx, xx, get, keep_ttl, time, .. } = Options::parse(&args[3..], false)?;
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

pub fn setex(ctx: &mut Ctx<'_>, args: &[Bytes]) -> Result<Reply, Reply> {
    let deadline = Time::Ex.deadline(&args[2], ctx.now, "setex")?;
    ctx.set_text(&args[1], args[3].clone(), Some(deadline));
    Ok(Reply::Status("OK"))
}

pub fn psetex(ctx: &mut Ctx<'_>, args: &[Bytes]) -> Result<Reply, Reply> {
    let deadline = Time::Px.deadline(&args[2], ctx.now, "psetex")?;
    ctx.set_text(&args[1], args[3].clone(), Some(deadline));
    Ok(Reply::Status("OK"))
}

pub fn setnx(ctx: &mut Ctx<'_>, args: &[Bytes]) -> Result<Reply, Reply> {
    set_if_none_exists(ctx, &args[1..])
}

pub fn msetnx(ctx: &mut Ctx<'_>, args: &[Bytes]) -> Result<Reply, Reply> {
    if args.len() % 2 == 0 {
        return Err(wrong_count("msetnx"));
    }
    set_if_none_exists(ctx, &args[1..])
}

/// Keys and values in turn
fn set_if_none_exists(ctx: &mut Ctx<'_>, pairs: &[Bytes]) -> Result<Reply, Reply> {
    let db = ctx.db();
    if pairs.chunks_exact(2).any(|pair| db.exists(&pair[0], ctx.now)) {
        return Ok(Reply::Int(0));
    }
    for pair in pairs.chunks_exact(2) {
        ctx.set_text(&pair[0], pair[1].clone(), None);
    }
    Ok(Reply::Int(1))
}

pub fn getset(ctx: &mut Ctx<'_>, args: &[Bytes]) -> Result<Reply, Reply> {
    let old = get(ctx, args)?;
    ctx.set_text(&args[1], args[2].clone(), None);
    Ok(old)
}

pub fn getdel(ctx: &mut Ctx<'_>, args: &[Bytes]) -> Result<Reply, Reply> {
    let Some(old) = ctx.read_text(&args[1])? else { return Ok(Reply::Null) };
    ctx.delete(&args[1]);
    Ok(Reply::Bulk(old))
}

pub fn getex(ctx: &mut Ctx<'_>, args: &[Bytes]) -> Result<Reply, Reply> {
    let key = &args[1];
    let Options { persist, time, .. } = Options::parse(&args[2..], true)?;
    let Some(entry) = ctx.read(key) else { return Ok(Reply::Null) };
    let text = text_of(&entry)?;
    if let Some((unit, arg)) = time {
        let deadline = unit.deadline(arg, ctx.now, "getex")?;
        if deadline <= ctx.now {
            ctx.delete(key);
        } else {
            ctx.set_text(key, text.clone(), Some(deadline));
        }
    } else if persist && entry.expiry.is_some() {
        ctx.set_text(key, text.clone(), None);
    }
    Ok(Reply::Bulk(text))
}

pub fn strlen(ctx: &mut Ctx<'_>, args: &[Bytes]) -> Result<Reply, Reply> {
    Ok(Reply::Int(ctx.read_text(&args[1])?.map_or(0, |text| text.len() as i64)))
}

/// Also SUBSTR
pub fn getrange(ctx: &mut Ctx<'_>, args: &[Bytes]) -> Result<Reply, Reply> {
    let (start, end) = (integer_or_error(&args[2])?, integer_or_error(&args[3])?);
    let text = ctx.read_text(&args[1])?.unwrap_or_default();
    let len = text.len() as i64;
    // Both before the start: the first byte, unless they are reversed
    let reversed = start < 0 && end < 0 && start > end;
    let place = |at: i64| if at < 0 { (len + at).max(0) } else { at };
    let (start, end) = (place(start), place(end).min(len - 1));
    Ok(Reply::Bulk(if reversed || start > end { Bytes::new() } else { text.slice(start as usize..=end as usize) }))
}

/// The length of a value made of two parts, unless it would be too long
fn joined_len(ctx: &Ctx<'_>, one: usize, other: usize) -> Result<usize, Reply> {
    let len = one.checked_add(other).filter(|len| *len <= ctx.engine.config.max_value);
    len.ok_or_else(|| error("ERR string exceeds maximum allowed size (proto-max-bulk-len)"))
}

pub fn append(ctx: &mut Ctx<'_>, args: &[Bytes]) -> Result<Reply, Reply> {
    let (old, deadline) = ctx.old_text(&args[1])?;
    let old = old.unwrap_or_default();
    let len = joined_len(ctx, old.len(), args[2].len())?;
    ctx.set_text(&args[1], [old, args[2].clone()].concat().into(), deadline);
    Ok(Reply::Int(len as i64))
}

pub fn setrange(ctx: &mut Ctx<'_>, args: &[Bytes]) -> Result<Reply, Reply> {
    let (offset, part) = (integer_or_error(&args[2])?, &args[3]);
    let offset = usize::try_from(offset).map_err(|_| error("ERR offset is out of range"))?;
    let (old, deadline) = ctx.old_text(&args[1])?;
    let old = old.unwrap_or_default();
    if part.is_empty() {
        return Ok(Reply::Int(old.len() as i64));
    }
    let end = joined_len(ctx, offset, part.len())?;
    let len = end.max(old.len());
    let mut text = Vec::with_capacity(len);
    text.extend_from_slice(&old);
    text.resize(len, 0);
    text[offset..end].copy_from_slice(part);
    ctx.set_text(&args[1], text.into(), deadline);
    Ok(Reply::Int(len as i64))
}

pub fn incr(ctx: &mut Ctx<'_>, args: &[Bytes]) -> Result<Reply, Reply> {
    add(ctx, &args[1], 1)
}

pub fn decr(ctx: &mut Ctx<'_>, args: &[Bytes]) -> Result<Reply, Reply> {
    add(ctx, &args[1], -1)
}

pub fn incrby(ctx: &mut Ctx<'_>, args: &[Bytes]) -> Result<Reply, Reply> {
    add(ctx, &args[1], integer_or_error(&args[2])?)
}

pub fn decrby(ctx: &mut Ctx<'_>, args: &[Bytes]) -> Result<Reply, Reply> {
    let by = integer_or_error(&args[2])?.checked_neg().ok_or_else(|| error("ERR decrement would overflow"))?;
    add(ctx, &args[1], by)
}

fn add(ctx: &mut Ctx<'_>, key: &Bytes, by: i64) -> Result<Reply, Reply> {
    let (old, deadline) = ctx.old_text(key)?;
    let old = old.map_or(Ok(0), |text| integer_or_error(&text))?;
    let sum = old.checked_add(by).ok_or_else(|| error("ERR increment or decrement would overflow"))?;
    ctx.set_text(key, sum.to_string().into(), deadline);
    Ok(Reply::Int(sum))
}

pub fn incrbyfloat(ctx: &mut Ctx<'_>, args: &[Bytes]) -> Result<Reply, Reply> {
    let (old, deadline) = ctx.old_text(&args[1])?;
    let sum = add_float(&old.unwrap_or(Bytes::from_static(b"0")), &args[2])?;
    ctx.set_text(&args[1], sum.clone(), deadline);
    Ok(Reply::Bulk(sum))
}

/// The size of `out` in long_double.c
const FLOAT_OUT: usize = 5200;

extern "C" {
    fn trove_add_float(a: *const c_char, b: *const c_char, out: *mut [u8; FLOAT_OUT]) -> c_int;
}

/// The sum as the C type `long double` gives it, which Rust does not have
fn add_float(a: &Bytes, b: &Bytes) -> Result<Bytes, Reply> {
    // Shorter than 5,120 bytes, as in Redis, and without a zero byte
    let number = |text: &Bytes| {
        let text = if text.len() < 5120 { CString::new(&text[..]).ok() } else { None };
        text.ok_or_else(|| error("ERR value is not a valid float"))
    };
    let (a, b, mut out) = (number(a)?, number(b)?, [0; FLOAT_OUT]);
    // SAFETY: `a` and `b` end with a zero byte, `out` has the size that the function writes at most, and it keeps none of them.
    let result = unsafe { trove_add_float(a.as_ptr(), b.as_ptr(), &mut out) };
    match result {
        0 => Ok(Bytes::copy_from_slice(CStr::from_bytes_until_nul(&out).expect("C ends its text").to_bytes())),
        1 => Err(error("ERR value is not a valid float")),
        _ => Err(error("ERR increment would produce NaN or Infinity")),
    }
}

pub fn lcs(ctx: &mut Ctx<'_>, args: &[Bytes]) -> Result<Reply, Reply> {
    let text = |key| match ctx.read_text(key) {
        Ok(text) => Ok(text.unwrap_or_default()),
        Err(_) => Err(error("ERR The specified keys must contain string values")),
    };
    let (a, b) = (text(&args[1])?, text(&args[2])?);
    let (mut only_len, mut idx, mut with_len, mut min) = (false, false, false, 0);
    let mut rest = &args[3..];
    while let [option, after @ ..] = rest {
        rest = after;
        if is(option, "idx") {
            idx = true;
        } else if is(option, "len") {
            only_len = true;
        } else if is(option, "withmatchlen") {
            with_len = true;
        } else if let (true, [number, after @ ..]) = (is(option, "minmatchlen"), after) {
            min = integer_or_error(number)?;
            rest = after;
        } else {
            return Err(syntax_error());
        }
    }
    if idx && only_len {
        return Err(error("ERR If you want both the length and indexes, please just use IDX."));
    }

    // Row i, column j: how long the longest common subsequence of the first i bytes of `a` and the first j of `b` is
    let width = b.len() + 1;
    let cells = (a.len() + 1).checked_mul(width).filter(|cells| cells.checked_mul(4).is_some_and(|bytes| bytes <= ctx.engine.config.max_value));
    let cells = cells.ok_or_else(|| error("ERR Insufficient memory, transient memory for LCS exceeds proto-max-bulk-len"))?;
    // ponytail: the whole table, filled under the engine lock, up to 512 MiB as in Redis; LEN alone could do with two rows if that gets in the way.
    let mut table = Vec::new();
    table.try_reserve_exact(cells).map_err(|_| error("ERR Insufficient memory, failed allocating transient memory for LCS"))?;
    table.resize(cells, 0u32);
    for (i, byte) in a.iter().enumerate() {
        let (above, row) = table[i * width..].split_at_mut(width);
        for (j, other) in b.iter().enumerate() {
            row[j + 1] = if byte == other { above[j] + 1 } else { above[j + 1].max(row[j]) };
        }
    }
    let len = i64::from(table[cells - 1]);
    if only_len {
        return Ok(Reply::Int(len));
    }

    // Back from the end; `run` bytes from i and j on are the same.
    let (mut i, mut j, mut run) = (a.len(), b.len(), 0);
    let (mut common, mut matches) = (Vec::new(), Vec::new());
    loop {
        if i > 0 && j > 0 && a[i - 1] == b[j - 1] {
            common.push(a[i - 1]);
            (i, j, run) = (i - 1, j - 1, run + 1);
            continue;
        }
        if idx && run > 0 && run >= min {
            let range = |from: usize| Reply::Array(vec![Reply::Int(from as i64), Reply::Int(from as i64 + run - 1)]);
            let mut found = vec![range(i), range(j)];
            found.extend(with_len.then_some(Reply::Int(run)));
            matches.push(Reply::Array(found));
        }
        run = 0;
        if i == 0 || j == 0 {
            break;
        }
        if table[(i - 1) * width + j] > table[i * width + j - 1] {
            i -= 1;
        } else {
            j -= 1;
        }
    }
    if idx {
        let name = |text| Reply::Bulk(Bytes::from_static(text));
        return Ok(Reply::Map(vec![(name(b"matches"), Reply::Array(matches)), (name(b"len"), Reply::Int(len))]));
    }
    common.reverse();
    Ok(Reply::Bulk(common.into()))
}
