//! The commands Trove supports: which handler runs a name, and what handlers share

mod connection;
mod keys;
mod server;
mod strings;

use bytes::Bytes;
use std::sync::atomic::Ordering;
use std::sync::Arc;
use trove_protocol::Reply;
use trove_storage::keyspace::Database;
use trove_storage::{BatchEntry, KeyEntry, TroveValue};

use crate::engine::{After, Engine};
use crate::metadata::{self, Command};
use crate::session::Session;

/// `args` starts with the command name; their number fits the metadata. An `Err` is an error reply, the changes are then discarded.
pub type Handler = fn(&mut Ctx<'_>, &[Bytes]) -> Result<Reply, Reply>;

/// What a handler works with. It does not change the keyspace, it only lists `changes`.
pub struct Ctx<'a> {
    /// The time of the whole command
    pub now: u64,
    pub session: &'a mut Session,
    pub changes: Vec<BatchEntry>,
    /// `Continue` unless the handler sets it; with `Drop` and `Shutdown` the returned reply is not sent
    pub after: After,
    pub engine: &'a Engine,
    /// As it was when the command began
    pub journal_failed: bool,
}

impl Ctx<'_> {
    pub fn db(&self) -> Arc<Database> {
        self.engine.keyspace.database(self.session.db).expect("SELECT checks the number")
    }

    /// Whether a live key exists in a database with a checked number
    fn exists_in(&self, db: u8, key: &[u8]) -> bool {
        self.engine.keyspace.database(db).is_some_and(|db| db.exists(key, self.now))
    }

    /// The live entry of a key, counted as a hit or a miss
    fn read(&self, key: &[u8]) -> Option<KeyEntry> {
        let entry = self.db().get(key, self.now);
        self.count_lookup(entry.is_some());
        entry
    }

    /// A hit or a miss
    fn count_lookup(&self, found: bool) {
        let stats = self.engine.stats();
        let counter = if found { &stats.keyspace_hits } else { &stats.keyspace_misses };
        counter.fetch_add(1, Ordering::Relaxed);
    }

    /// The string at a key, `None` if there is none
    fn read_text(&self, key: &[u8]) -> Result<Option<Bytes>, Reply> {
        self.read(key).map(|entry| text_of(&entry)).transpose()
    }

    /// The string at a key that is about to be changed, and its deadline. As in Redis neither a hit nor a miss.
    fn old_text(&self, key: &[u8]) -> Result<(Option<Bytes>, Option<u64>), Reply> {
        let Some(entry) = self.db().peek(key, self.now) else { return Ok((None, None)) };
        Ok((Some(text_of(&entry)?), entry.expiry.map(|deadline| deadline.as_millis())))
    }

    fn set_text(&mut self, key: &Bytes, value: Bytes, expiry_ms: Option<u64>) {
        self.set(self.session.db, key, TroveValue::text(value), expiry_ms);
    }

    fn set(&mut self, db: u8, key: &Bytes, value: TroveValue, expiry_ms: Option<u64>) {
        // The keyspace copies key and value into memory of their own when it applies the change.
        // ponytail: each change writes the whole value to the journal again, also for EXPIRE, PERSIST, RENAME, COPY and MOVE
        // (about 0.7 s for 100 MB). If that takes too long, add a journal entry that only sets the deadline.
        self.changes.push(BatchEntry::set(key.clone(), value, expiry_ms, 0).in_db(db));
    }

    /// Sets a key to the value and the deadline of another one
    fn put(&mut self, db: u8, key: &Bytes, entry: KeyEntry) {
        self.set(db, key, entry.value, entry.expiry.map(|deadline| deadline.as_millis()));
    }

    fn delete(&mut self, key: &Bytes) {
        self.changes.push(BatchEntry::delete(key.clone(), 0).in_db(self.session.db));
    }
}

fn text_of(entry: &KeyEntry) -> Result<Bytes, Reply> {
    entry.value.as_text().ok_or_else(|| error("WRONGTYPE Operation against a key holding the wrong kind of value"))
}

/// The handler for a name as in the metadata: `get`, `client|id`
pub fn handler(name: &str) -> Option<Handler> {
    Some(match name {
        "auth" => connection::auth,
        "client|getname" => connection::client_getname,
        "client|id" => connection::client_id,
        "client|setinfo" => connection::client_setinfo,
        "client|setname" => connection::client_setname,
        "echo" => connection::echo,
        "hello" => connection::hello,
        "ping" => connection::ping,
        "quit" => connection::quit,
        "reset" => connection::reset,
        "select" => connection::select,
        "copy" => keys::copy,
        "dbsize" => keys::dbsize,
        "del" | "unlink" => keys::del,
        "exists" | "touch" => keys::exists,
        "expire" => keys::expire,
        "expireat" => keys::expireat,
        "expiretime" => keys::expiretime,
        "flushall" => keys::flushall,
        "flushdb" => keys::flushdb,
        "keys" => keys::keys,
        "move" => keys::move_,
        "persist" => keys::persist,
        "pexpire" => keys::pexpire,
        "pexpireat" => keys::pexpireat,
        "pexpiretime" => keys::pexpiretime,
        "pttl" => keys::pttl,
        "randomkey" => keys::randomkey,
        "rename" => keys::rename,
        "renamenx" => keys::renamenx,
        "scan" => keys::scan,
        "ttl" => keys::ttl,
        "type" => keys::type_,
        "command" => server::command,
        "command|count" => server::command_count,
        "command|docs" => server::command_docs,
        "command|info" => server::command_info,
        "config|get" => server::config_get,
        "info" => server::info,
        "shutdown" => server::shutdown,
        "time" => server::time,
        "append" => strings::append,
        "decr" => strings::decr,
        "decrby" => strings::decrby,
        "get" => strings::get,
        "getdel" => strings::getdel,
        "getex" => strings::getex,
        "getrange" | "substr" => strings::getrange,
        "getset" => strings::getset,
        "incr" => strings::incr,
        "incrby" => strings::incrby,
        "incrbyfloat" => strings::incrbyfloat,
        "lcs" => strings::lcs,
        "mget" => strings::mget,
        "mset" => strings::mset,
        "msetnx" => strings::msetnx,
        "psetex" => strings::psetex,
        "set" => strings::set,
        "setex" => strings::setex,
        "setnx" => strings::setnx,
        "setrange" => strings::setrange,
        "strlen" => strings::strlen,
        _ => return None,
    })
}

/// Whether Trove has the command or a subcommand of it
fn is_supported(command: &Command) -> bool {
    handler(&command.name).is_some() || command.subcommands.iter().any(is_supported)
}

pub struct Found {
    pub command: &'static Command,
    pub handler: Handler,
}

/// The supported command a request names, if the number of its arguments is right
pub fn find(args: &[Bytes]) -> Result<Found, Reply> {
    let has_handler = |c: &&Command| handler(&c.name).is_some();
    let Some(base) = metadata::find(&args[0]).filter(|c| is_supported(c)) else {
        return Err(unknown_command(args));
    };
    let command = match args.get(1) {
        Some(sub) if base.subcommands.iter().any(|s| has_handler(&s)) => {
            metadata::find_sub(base, sub).filter(has_handler).ok_or_else(|| {
                let container = base.name.to_uppercase();
                error([b"ERR unknown subcommand '", head(sub, 128), b"'. Try ", container.as_bytes(), b" HELP."].concat())
            })?
        }
        _ => base,
    };
    let count = args.len() as i64;
    if count != command.arity && (command.arity > 0 || count < -command.arity) {
        return Err(wrong_count(&command.name));
    }
    let handler = handler(&command.name).expect("a command that only holds subcommands wants one");
    Ok(Found { command, handler })
}

fn unknown_command(args: &[Bytes]) -> Reply {
    let mut shown = Vec::new();
    for arg in &args[1..] {
        if shown.len() >= 128 {
            break;
        }
        let arg = head(arg, 128 - shown.len());
        shown.extend([b"'", arg, b"' "].concat());
    }
    error([b"ERR unknown command '", head(&args[0], 128), b"', with args beginning with: ", &shown[..]].concat())
}

/// The start of an argument in an error text; as in Redis it ends at a zero byte.
fn head(arg: &[u8], max: usize) -> &[u8] {
    let arg = &arg[..arg.len().min(max)];
    arg.split(|byte| *byte == 0).next().unwrap_or(arg)
}

/// Whether an argument is this option, in any case. Like Redis it looks no further than a zero byte.
pub fn is(arg: &[u8], word: &str) -> bool {
    head(arg, word.len() + 1).eq_ignore_ascii_case(word.as_bytes())
}

/// The text starts with the error code. As in Redis line ends at its end are cut off; the encoder replaces others.
pub(crate) fn error(text: impl Into<Bytes>) -> Reply {
    let mut text = text.into();
    text.truncate(text.iter().rposition(|byte| !b"\r\n".contains(byte)).map_or(0, |last| last + 1));
    Reply::Error(text)
}

fn wrong_count(name: &str) -> Reply {
    error(format!("ERR wrong number of arguments for '{name}' command"))
}

fn syntax_error() -> Reply {
    error("ERR syntax error")
}

/// A number exactly as it is printed, so no `+5`, `007` or spaces
fn integer(arg: &Bytes) -> Option<i64> {
    match TroveValue::text(arg.clone()) {
        TroveValue::Integer(number) => Some(number),
        _ => None,
    }
}

fn integer_or_error(arg: &Bytes) -> Result<i64, Reply> {
    integer(arg).ok_or_else(|| error("ERR value is not an integer or out of range"))
}

/// The argument of SELECT and MOVE, and of COPY with DB
fn database_number(ctx: &Ctx<'_>, arg: &Bytes) -> Result<u8, Reply> {
    let number = i32::try_from(integer_or_error(arg)?)
        .map_err(|_| error("ERR value is out of range, value must between -2147483648 and 2147483647"))?;
    u8::try_from(number)
        .ok()
        .filter(|db| usize::from(*db) < ctx.engine.keyspace.db_count())
        .ok_or_else(|| error("ERR DB index is out of range"))
}
