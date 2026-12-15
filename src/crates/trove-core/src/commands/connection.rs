//! Commands about the connection itself

use bytes::Bytes;
use sha2::{Digest, Sha256};
use subtle::ConstantTimeEq;
use trove_protocol::{Reply, RespVersion};

use super::{error, head, integer, integer_or_error, is, syntax_error, wrong_count, Ctx};
use crate::engine::After;

const OK: Reply = Reply::Status("OK");

pub fn ping(_: &mut Ctx<'_>, args: &[Bytes]) -> Result<Reply, Reply> {
    match args {
        [_] => Ok(Reply::Status("PONG")),
        [_, text] => Ok(Reply::Bulk(text.clone())),
        _ => Err(wrong_count("ping")),
    }
}

pub fn echo(_: &mut Ctx<'_>, args: &[Bytes]) -> Result<Reply, Reply> {
    Ok(Reply::Bulk(args[1].clone()))
}

pub fn quit(ctx: &mut Ctx<'_>, _: &[Bytes]) -> Result<Reply, Reply> {
    ctx.after = After::Close;
    Ok(OK)
}

pub fn select(ctx: &mut Ctx<'_>, args: &[Bytes]) -> Result<Reply, Reply> {
    let number = i32::try_from(integer_or_error(&args[1])?)
        .map_err(|_| error("ERR value is out of range, value must between -2147483648 and 2147483647"))?;
    ctx.session.db = u8::try_from(number)
        .ok()
        .filter(|db| usize::from(*db) < ctx.engine.keyspace.db_count())
        .ok_or_else(|| error("ERR DB index is out of range"))?;
    Ok(OK)
}

/// Logs in as `user`. A refusal leaves the connection as it was.
fn log_in(ctx: &mut Ctx<'_>, user: &[u8], password: &[u8]) -> Result<(), Reply> {
    let right = match &ctx.engine.config.password_sha256 {
        Some(hash) => bool::from(Sha256::digest(password).as_slice().ct_eq(hash)),
        None => true,
    };
    if user != b"default" || !right {
        return Err(error("WRONGPASS invalid username-password pair or user is disabled."));
    }
    ctx.session.logged_in = true;
    Ok(())
}

pub fn auth(ctx: &mut Ctx<'_>, args: &[Bytes]) -> Result<Reply, Reply> {
    match args {
        [_, _] if ctx.engine.config.password_sha256.is_none() => {
            return Err(error("ERR AUTH <password> called without any password configured for the default user. Are you sure your configuration is correct?"));
        }
        [_, password] => log_in(ctx, b"default", password)?,
        [_, user, password] => log_in(ctx, user, password)?,
        _ => return Err(syntax_error()),
    }
    Ok(OK)
}

pub fn hello(ctx: &mut Ctx<'_>, args: &[Bytes]) -> Result<Reply, Reply> {
    let version = match args.get(1) {
        None => None,
        Some(arg) => match integer(arg).ok_or_else(|| error("ERR Protocol version is not an integer or out of range"))? {
            2 => Some(RespVersion::V2),
            3 => Some(RespVersion::V3),
            _ => return Err(error("NOPROTO unsupported protocol version")),
        },
    };
    let (mut login, mut name) = (None, None);
    let mut rest = args.get(2..).unwrap_or_default();
    while let [option, values @ ..] = rest {
        rest = match values {
            [user, password, rest @ ..] if is(option, "auth") => {
                login = Some((user, password));
                rest
            }
            [new, rest @ ..] if is(option, "setname") => {
                check_name(new)?;
                name = Some(new);
                rest
            }
            _ => return Err(error([b"ERR Syntax error in HELLO option '", head(option, option.len()), b"'"].concat())),
        };
    }
    if let Some((user, password)) = login {
        log_in(ctx, user, password)?;
    }
    if !ctx.session.logged_in {
        return Err(error("NOAUTH HELLO must be called with the client already authenticated, otherwise the HELLO <proto> AUTH <user> <pass> option can be used to authenticate the client and select the RESP protocol version at the same time"));
    }
    if let Some(name) = name {
        ctx.session.name = Bytes::copy_from_slice(name);
    }
    if let Some(version) = version {
        ctx.session.version = version;
    }
    let text = |text: &'static str| Reply::Bulk(Bytes::from_static(text.as_bytes()));
    Ok(Reply::Map(vec![
        (text("server"), text("redis")),
        (text("version"), text("7.2.17")),
        (text("proto"), Reply::Int(if ctx.session.version == RespVersion::V3 { 3 } else { 2 })),
        (text("id"), Reply::Int(ctx.session.id as i64)),
        (text("mode"), text("standalone")),
        (text("role"), text("master")),
        (text("modules"), Reply::Array(Vec::new())),
    ]))
}

pub fn reset(ctx: &mut Ctx<'_>, _: &[Bytes]) -> Result<Reply, Reply> {
    ctx.session.db = 0;
    ctx.session.version = RespVersion::V2;
    ctx.session.name = Bytes::new();
    ctx.session.logged_in = ctx.engine.config.password_sha256.is_none();
    Ok(Reply::Status("RESET"))
}

pub fn client_id(ctx: &mut Ctx<'_>, _: &[Bytes]) -> Result<Reply, Reply> {
    Ok(Reply::Int(ctx.session.id as i64))
}

pub fn client_getname(ctx: &mut Ctx<'_>, _: &[Bytes]) -> Result<Reply, Reply> {
    let name = &ctx.session.name;
    Ok(if name.is_empty() { Reply::Null } else { Reply::Bulk(name.clone()) })
}

/// As in Redis the check ends at a zero byte
fn is_plain(text: &[u8]) -> bool {
    head(text, text.len()).iter().all(|byte| (b'!'..=b'~').contains(byte))
}

fn check_name(name: &[u8]) -> Result<(), Reply> {
    if is_plain(name) { Ok(()) } else { Err(error("ERR Client names cannot contain spaces, newlines or special characters.")) }
}

pub fn client_setname(ctx: &mut Ctx<'_>, args: &[Bytes]) -> Result<Reply, Reply> {
    check_name(&args[2])?;
    // A copy, so that it does not keep the buffer it was received in
    ctx.session.name = Bytes::copy_from_slice(&args[2]);
    Ok(OK)
}

/// Only checks: nothing supported here shows what clients say about their library.
pub fn client_setinfo(_: &mut Ctx<'_>, args: &[Bytes]) -> Result<Reply, Reply> {
    let option = head(&args[2], args[2].len());
    if !is(option, "lib-name") && !is(option, "lib-ver") {
        return Err(error([b"ERR Unrecognized option '", option, b"'"].concat()));
    }
    if !is_plain(&args[3]) {
        return Err(error([b"ERR ", option, b" cannot contain spaces, newlines or special characters."].concat()));
    }
    Ok(OK)
}
