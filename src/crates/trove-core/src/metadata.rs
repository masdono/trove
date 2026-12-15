//! What the reference server (version 7.2.17) says about its commands: argument counts, flags and the replies of COMMAND INFO and COMMAND DOCS.
//! Read from `src/contract/commands-7.2.17.json`, which `trove-test` records from the pinned image.

use bytes::Bytes;
use serde_json::Value;
use std::sync::LazyLock;
use trove_protocol::Reply;

static COMMANDS: LazyLock<Vec<Command>> = LazyLock::new(|| {
    let list: Vec<Value> = serde_json::from_str(include_str!("../../../contract/commands-7.2.17.json"))
        .expect("commands-7.2.17.json is valid JSON");
    let mut commands: Vec<Command> = list.iter().map(|entry| Command::new(&reply(&entry["info"]), reply(&entry["docs"]))).collect();
    commands.sort_by(|a, b| a.name.cmp(&b.name));
    commands
});

/// Longest name `find` looks at; the recorded names are shorter (checked by a test)
const MAX_NAME: usize = 64;

#[derive(Debug)]
pub struct Command {
    /// Lowercase as in Redis: `get`, and `client|id` for a subcommand
    pub name: String,
    /// Negative: at least that many arguments, the command name included
    pub arity: i64,
    pub flags: Vec<String>,
    /// The element of COMMAND INFO, the subcommands included
    pub info: Reply,
    /// The element of COMMAND DOCS; `Null` where the reference has none
    pub docs: Reply,
    /// Sorted by name
    pub subcommands: Vec<Command>,
}

impl Command {
    fn new(info: &Reply, docs: Reply) -> Command {
        let Reply::Array(parts) = info else { panic!("COMMAND INFO element is not an array") };
        let (Reply::Bulk(name), Reply::Int(arity), Reply::Set(flags), Reply::Array(subs) | Reply::Set(subs)) =
            (&parts[0], &parts[1], &parts[2], &parts[9])
        else {
            panic!("COMMAND INFO element has an unexpected layout")
        };
        let text = |r: &Reply| match r {
            Reply::Text(t) | Reply::Bulk(t) => String::from_utf8(t.to_vec()).expect("recorded text is UTF-8"),
            _ => panic!("text expected"),
        };
        let doc_of = |sub_name: &[u8]| match &docs {
            Reply::Map(entries) => entries
                .iter()
                .find(|(k, _)| matches!(k, Reply::Bulk(k) if &k[..] == b"subcommands"))
                .and_then(|(_, subs)| match subs {
                    Reply::Map(subs) => subs.iter().find(|(k, _)| matches!(k, Reply::Bulk(k) if &k[..] == sub_name)),
                    _ => None,
                })
                .map_or(Reply::Null, |(_, doc)| doc.clone()),
            _ => Reply::Null,
        };
        let mut subcommands: Vec<Command> = subs
            .iter()
            .map(|sub| match sub {
                Reply::Array(p) => match &p[0] {
                    Reply::Bulk(n) => Command::new(sub, doc_of(n)),
                    _ => panic!("COMMAND INFO element has an unexpected layout"),
                },
                _ => panic!("COMMAND INFO element is not an array"),
            })
            .collect();
        subcommands.sort_by(|a, b| a.name.cmp(&b.name));
        Command { name: String::from_utf8(name.to_vec()).expect("recorded text is UTF-8"), arity: *arity, flags: flags.iter().map(text).collect(), info: info.clone(), docs, subcommands }
    }

    pub fn has_flag(&self, flag: &str) -> bool {
        self.flags.iter().any(|f| f == flag)
    }
}

fn reply(v: &Value) -> Reply {
    let tag = v[0].as_str().expect("a reply starts with its type");
    let text = || Bytes::from(v[1].as_str().expect("text").to_owned());
    let items = || v[1].as_array().expect("items");
    match tag {
        "+" => Reply::Text(text()),
        "$" => Reply::Bulk(text()),
        ":" => Reply::Int(v[1].as_i64().expect("integer")),
        "*" => Reply::Array(items().iter().map(reply).collect()),
        "~" => Reply::Set(items().iter().map(reply).collect()),
        "%" => Reply::Map(items().iter().map(|pair| (reply(&pair[0]), reply(&pair[1]))).collect()),
        "_" => Reply::Null,
        other => panic!("unknown reply type {other}"),
    }
}

pub fn all() -> &'static [Command] {
    &COMMANDS
}

/// The command with this name, in any case. Longer names than any command are not looked at.
pub fn find(name: &[u8]) -> Option<&'static Command> {
    let mut lower = [0u8; MAX_NAME];
    let lower = lower.get_mut(..name.len())?;
    lower.copy_from_slice(name);
    lower.make_ascii_lowercase();
    let commands = all();
    commands.binary_search_by(|c| c.name.as_bytes().cmp(lower)).ok().map(|i| &commands[i])
}

/// The subcommand of `command` with this name (`id`, not `client|id`), in any case
pub fn find_sub(command: &Command, name: &[u8]) -> Option<&'static Command> {
    let command = find(command.name.as_bytes())?;
    let mut lower = [0u8; MAX_NAME];
    let lower = lower.get_mut(..name.len())?;
    lower.copy_from_slice(name);
    lower.make_ascii_lowercase();
    let prefix = command.name.len() + 1;
    command.subcommands.binary_search_by(|s| s.name.as_bytes()[prefix..].cmp(lower)).ok().map(|i| &command.subcommands[i])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_are_short_and_sorted() {
        let names: Vec<&str> = all().iter().map(|c| c.name.as_str()).collect();
        assert!(names.windows(2).all(|w| w[0] < w[1]), "sorted, no duplicates");
        for c in all() {
            assert!(c.name.len() <= MAX_NAME);
            assert!(c.subcommands.iter().all(|s| s.name.len() <= MAX_NAME && s.name.starts_with(&format!("{}|", c.name))));
        }
    }

    #[test]
    fn find_ignores_case() {
        let get = find(b"gEt").unwrap();
        assert_eq!((get.name.as_str(), get.arity), ("get", 2));
        assert!(get.flags.contains(&"readonly".to_string()));
        assert!(find(b"GETEX").is_some());
        assert!(find(b"").is_none());
        assert!(find(b"nosuchcommand").is_none());
    }

    #[test]
    fn a_long_unknown_name_is_refused_without_a_copy() {
        assert!(find(&[b'a'; 1 << 20]).is_none());
        assert!(find_sub(find(b"client").unwrap(), &[b'a'; 1 << 20]).is_none());
    }

    #[test]
    fn subcommands_are_found_by_their_short_name() {
        let client = find(b"client").unwrap();
        let id = find_sub(client, b"ID").unwrap();
        assert_eq!((id.name.as_str(), id.arity), ("client|id", 2));
        assert!(find_sub(client, b"nosuch").is_none());
        assert!(find_sub(find(b"get").unwrap(), b"id").is_none());
    }

    #[test]
    fn info_and_docs_are_kept() {
        let get = find(b"get").unwrap();
        let Reply::Array(info) = &get.info else { panic!() };
        assert_eq!(info.len(), 10);
        assert!(matches!(&get.docs, Reply::Map(m) if !m.is_empty()));
        assert!(matches!(find_sub(find(b"client").unwrap(), b"id").unwrap().docs, Reply::Map(_)));
    }
}
