//! The inventory `src/contract/support.csv` against the recorded command list, the handlers and the
//! comparison cases (AC001.1, AC001.2).

use bytes::Bytes;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;
use trove_core::engine::{Engine, EngineConfig};
use trove_core::{commands, metadata};
use trove_protocol::Reply;
use trove_storage::{Journal, JournalConfig, Keyspace};
use trove_test::case::{cmd, own, steps, words, Body, Case, Covers, Send};
use trove_test::compare::command_of;

const SUPPORT: &str = include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/../../contract/support.csv"));
const BACKLOG: &str = include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/../../../docs/Trove_Delivery_Backlog.csv"));

/// They only hold subcommands: no handler and no successful case, but one without and one with an unknown subcommand.
const CONTAINERS: [&str; 2] = ["CLIENT", "CONFIG"];
/// What an `own` case may declare. The failed logins in pipelines, the stricter limits and the zero byte are in `OWN_CASES`.
const OWN_COMMANDS: [&str; 9] = ["COMMAND COUNT", "CONFIG GET", "INFO", "TIME", "CLIENT ID", "HELLO", "SHUTDOWN", "SCAN", "RANDOMKEY"];
/// The `own` cases that are not about a command and declare nothing
const OWN_CASES: [&str; 3] = ["login_pipeline", "stricter_limits", "zero_byte"];

/// Feature id and team of every backlog row; fields may be quoted
fn backlog_owners() -> BTreeMap<String, String> {
    let mut owners = BTreeMap::new();
    for line in BACKLOG.lines().skip(1) {
        let (mut fields, mut field, mut quoted) = (Vec::new(), String::new(), false);
        for c in line.chars() {
            match c {
                '"' => quoted = !quoted,
                ',' if !quoted => fields.push(std::mem::take(&mut field)),
                c => field.push(c),
            }
        }
        fields.push(field);
        owners.insert(fields[3].clone(), fields[8].clone());
    }
    owners
}

struct Row {
    name: String,
    fields: Vec<String>,
}

fn parse(text: &str) -> Result<Vec<Row>, String> {
    let mut lines = text.lines();
    if lines.next() != Some("name,status,feature,owner,mode,cases") {
        return Err("support.csv: wrong header".into());
    }
    lines
        .enumerate()
        .map(|(i, line)| {
            let fields: Vec<String> = line.split(',').map(str::to_string).collect();
            if fields.len() != 6 || line.contains('"') {
                return Err(format!("support.csv line {}: expected 6 plain fields", i + 2));
            }
            Ok(Row { name: fields[0].clone(), fields })
        })
        .collect()
}

/// Names as in the file: `GET`, `CLIENT ID`
fn recorded() -> BTreeSet<String> {
    let mut names = BTreeSet::new();
    for command in metadata::all() {
        names.insert(command.name.to_uppercase());
        for sub in &command.subcommands {
            names.insert(sub.name.replace('|', " ").to_uppercase());
        }
    }
    names
}

fn complete(row: &Row, owners: &BTreeMap<String, String>) -> Option<&'static str> {
    let [_, status, feature, owner, mode, cases] = &row.fields[..] else { return Some("fields") };
    let cases_ok = cases.split(';').all(|c| !c.trim().is_empty() && c != "refused");
    match status.as_str() {
        "supported" if cases_ok => {}
        "planned" if cases == "refused" => {}
        "supported" | "planned" => return Some("cases"),
        _ => return Some("status"),
    }
    if !owners.contains_key(feature) {
        Some("feature")
    } else if owners[feature] != *owner {
        Some("owner")
    } else if mode != "standalone" {
        Some("mode")
    } else {
        None
    }
}

/// As in the file
fn file_name(command: &metadata::Command) -> String {
    command.name.replace('|', " ").to_uppercase()
}

/// How many arguments come before the first option, and each option with the number of its values
#[derive(Default)]
struct Options {
    before: usize,
    values: BTreeMap<String, usize>,
}

impl Options {
    fn of(command: &metadata::Command) -> Options {
        let mut options = Options::default();
        options.collect(entry(&command.docs, "arguments"));
        options
    }

    fn collect(&mut self, arguments: Option<&Reply>) {
        for argument in list(arguments) {
            let nested = entry(argument, "arguments");
            if let Some(Reply::Bulk(token)) = entry(argument, "token") {
                let values = match (nested, entry(argument, "type")) {
                    (Some(_), _) => list(nested).len(),
                    (None, Some(Reply::Bulk(kind))) if &kind[..] == b"pure-token" => 0,
                    _ => 1,
                };
                self.values.insert(String::from_utf8_lossy(token).to_uppercase(), values);
            } else if nested.is_some() {
                self.collect(nested);
            } else if self.values.is_empty() {
                self.before += 1;
            }
        }
    }

    /// The options of a request to `command`, only words in the place of one
    fn used(&self, command: &metadata::Command, args: &[Vec<u8>]) -> BTreeSet<String> {
        let (mut used, mut at) = (BTreeSet::new(), command.name.split('|').count() + self.before);
        while let Some(arg) = args.get(at) {
            // Like the commands, no further than a zero byte
            let word = String::from_utf8_lossy(arg.split(|byte| *byte == 0).next().unwrap_or_default()).to_uppercase();
            at += 1 + self.values.get(&word).copied().unwrap_or(0);
            if self.values.contains_key(&word) {
                used.insert(word);
            }
        }
        used
    }
}

fn entry<'a>(map: &'a Reply, key: &str) -> Option<&'a Reply> {
    let Reply::Map(pairs) = map else { return None };
    pairs.iter().find(|(k, _)| matches!(k, Reply::Bulk(k) if &k[..] == key.as_bytes())).map(|(_, value)| value)
}

fn list(reply: Option<&Reply>) -> &[Reply] {
    match reply {
        Some(Reply::Array(items) | Reply::Set(items)) => items,
        _ => &[],
    }
}

/// The requests of a case that count
fn requests_of(case: &Case) -> Vec<(&Vec<Vec<u8>>, Covers)> {
    match &case.body {
        Body::Own(_, requests) => requests.iter().map(|(args, covers)| (args, *covers)).collect(),
        Body::Steps(steps) => steps
            .iter()
            .filter_map(|step| match &step.send {
                Send::Args(args) => Some((args, step.covers)),
                Send::Raw(_) => None,
            })
            .collect(),
    }
}

fn no_option(option: &str) -> String {
    format!("no successful case with {option}: there is none, its step does not list {option}, {option} is not in an option's place, or the row does not name the case")
}

/// What is missing for a supported command
fn missing(command: &metadata::Command, cases: &[&Case]) -> Vec<String> {
    let mut errors = Vec::new();
    let name = file_name(command);
    let is_this = |args: &[Vec<u8>]| command_of(args).is_some_and(|c| c.name == command.name);
    let requests: Vec<_> = cases.iter().flat_map(|case| requests_of(case)).filter(|(args, _)| is_this(args)).collect();
    let wrong_count = || requests.iter().filter(|(_, covers)| matches!(covers, Covers::WrongCount));

    if CONTAINERS.contains(&name.as_str()) {
        if !wrong_count().any(|(args, _)| args.len() == 1) {
            errors.push("no case without a subcommand".to_string());
        }
        // `command_of` finds no subcommand in these.
        if !requests.iter().any(|(args, covers)| args.len() > 1 && matches!(covers, Covers::Error)) {
            errors.push("no case with an unknown subcommand".to_string());
        }
        return errors;
    }
    if commands::handler(&command.name).is_none() {
        errors.push("no handler".to_string());
    }
    let successes: Vec<_> = requests.iter().filter_map(|(args, covers)| match covers {
        Covers::Success(options) => Some((args, options)),
        _ => None,
    }).collect();
    if successes.is_empty() {
        errors.push("no successful case".to_string());
    }
    let shortest = command.name.split('|').count() as i64;
    if command.arity != -shortest && wrong_count().next().is_none() {
        errors.push("no case with a wrong number of arguments".to_string());
    }
    let options = Options::of(command);
    for option in options.values.keys() {
        let used = |args: &[Vec<u8>]| options.used(command, args).contains(option);
        let covered = if (name.as_str(), option.as_str()) == ("SHUTDOWN", "ABORT") {
            // Without a login it would only be refused.
            let mut open = cases.iter().filter(|case| !case.password).flat_map(|case| requests_of(case));
            open.any(|(args, covers)| matches!(covers, Covers::Error) && is_this(args) && args.len() == 2 && used(args))
        } else {
            successes.iter().any(|(args, listed)| listed.iter().any(|word| word.eq_ignore_ascii_case(option)) && used(args))
        };
        if !covered {
            errors.push(no_option(option));
        }
    }
    errors
}

/// The rows against the recorded commands, the handlers and the cases
fn check(rows: &[Row], cases: &[Case]) -> Result<(), String> {
    let mut count: BTreeMap<&str, usize> = BTreeMap::new();
    let mut errors = Vec::new();
    let owners = backlog_owners();
    for row in rows {
        *count.entry(&row.name).or_default() += 1;
        if let Some(what) = complete(row, &owners) {
            errors.push(format!("{}: incomplete row ({what})", row.name));
        }
    }
    let mut by_name: BTreeMap<&str, &Case> = BTreeMap::new();
    for case in cases {
        if by_name.insert(case.name, case).is_some() {
            errors.push(format!("two cases are called {}", case.name));
        }
        if let Body::Own(_, requests) = &case.body {
            let allowed = |args: &[Vec<u8>]| command_of(args).is_some_and(|c| OWN_COMMANDS.contains(&file_name(c).as_str()));
            // Errors are the same on both servers.
            let counts = |covers: &Covers| matches!(covers, Covers::Success(_));
            if requests.is_empty() != OWN_CASES.contains(&case.name) || !requests.iter().all(|(args, covers)| allowed(args) && counts(covers)) {
                errors.push(format!("case {}: an expectation of its own is not allowed here", case.name));
            }
        }
    }
    for command in metadata::all().iter().flat_map(|c| std::iter::once(c).chain(&c.subcommands)) {
        let name = file_name(command);
        let Some(row) = rows.iter().find(|row| row.name == name) else { continue };
        if row.fields[1] != "supported" {
            if commands::handler(&command.name).is_some() {
                errors.push(format!("{name}: has a handler, but is not supported"));
            }
            continue;
        }
        let mut named = Vec::new();
        for case in row.fields[5].split(';') {
            match by_name.get(case) {
                Some(case) => named.push(*case),
                None => errors.push(format!("{name}: there is no case {case}")),
            }
        }
        errors.extend(missing(command, &named).into_iter().map(|error| format!("{name}: {error}")));
    }
    let recorded = recorded();
    for name in &recorded {
        match count.get(name.as_str()) {
            None => errors.push(format!("{name}: missing row")),
            Some(1) => {}
            Some(n) => errors.push(format!("{name}: {n} rows")),
        }
    }
    errors.extend(count.keys().filter(|n| !recorded.contains(**n)).map(|n| format!("{n}: surplus row")));
    if errors.is_empty() { Ok(()) } else { Err(errors.join("\n")) }
}

#[test]
fn every_command_has_one_complete_row() {
    let rows = parse(SUPPORT).unwrap();
    check(&rows, &trove_test::cases::all()).unwrap();
}

#[test]
fn a_missing_row_is_named() {
    let cases = trove_test::cases::all();
    let mut rows = parse(SUPPORT).unwrap();
    for i in 0..rows.len() {
        let row = rows.remove(i);
        assert_eq!(check(&rows, &cases).unwrap_err(), format!("{}: missing row", row.name));
        rows.insert(i, row);
    }
}

#[test]
fn a_duplicate_row_is_named() {
    let mut rows = parse(SUPPORT).unwrap();
    rows.extend(parse(SUPPORT).unwrap().into_iter().filter(|r| r.name == "GETEX"));
    assert_eq!(check(&rows, &trove_test::cases::all()).unwrap_err(), "GETEX: 2 rows");
}

#[test]
fn a_surplus_row_is_named() {
    let mut rows = parse(SUPPORT).unwrap();
    let mut row = parse(SUPPORT).unwrap().into_iter().find(|r| r.name == "GETEX").unwrap();
    row.name = "NOSUCH".into();
    rows.push(row);
    assert_eq!(check(&rows, &trove_test::cases::all()).unwrap_err(), "NOSUCH: surplus row");
}

/// The rows with another status and other cases for one command
fn changed(name: &str, status: &str, cases: &str) -> Vec<Row> {
    let mut rows = parse(SUPPORT).unwrap();
    let row = rows.iter_mut().find(|r| r.name == name).unwrap();
    (row.fields[1], row.fields[5]) = (status.into(), cases.into());
    rows
}

#[test]
fn a_supported_command_needs_its_handler_and_cases() {
    let all = trove_test::cases::all();
    for (name, status, cases, error) in [
        ("GET", "planned", "refused", "GET: has a handler, but is not supported"),
        ("LPUSH", "supported", "get", "LPUSH: no handler\nLPUSH: no successful case\nLPUSH: no case with a wrong number of arguments"),
        ("GET", "supported", "get;nowhere", "GET: there is no case nowhere"),
        // A case that is not in the row does not count.
        ("GET", "supported", "mget", "GET: no successful case\nGET: no case with a wrong number of arguments"),
        ("SET", "supported", "set", &["EX", "EXAT", "GET", "KEEPTTL", "NX", "PX", "PXAT", "XX"].map(|o| format!("SET: {}", no_option(o))).join("\n")),
        ("SHUTDOWN", "supported", "shutdown", &format!("SHUTDOWN: {}", no_option("ABORT"))),
        ("CLIENT", "supported", "client_name", "CLIENT: no case without a subcommand\nCLIENT: no case with an unknown subcommand"),
    ] {
        assert_eq!(check(&changed(name, status, cases), &all).unwrap_err(), error);
    }
}

#[test]
fn an_expectation_of_its_own_is_only_for_listed_commands() {
    for (name, request) in [("new", Some("GET k")), ("new", None), ("zero_byte", Some("INFO"))] {
        let requests: Vec<_> = request.into_iter().map(|line| (line, Covers::Success(&[]))).collect();
        let mut all = trove_test::cases::all();
        all.retain(|case| case.name != name);
        all.push(own(name, |_| Ok(()), &requests));
        let error = check(&parse(SUPPORT).unwrap(), &all).unwrap_err();
        assert_eq!(error, format!("case {name}: an expectation of its own is not allowed here"));
    }
}

#[test]
fn options_count_only_in_their_place() {
    let used = |line: &str| {
        let args = words(line);
        let command = command_of(&args).unwrap();
        Options::of(command).used(command, &args).into_iter().collect::<Vec<_>>().join(" ")
    };
    for (line, options) in [
        ("SCAN 0 MATCH COUNT", "MATCH"),
        ("SCAN 0 MATCH COUNT COUNT 5", "COUNT MATCH"),
        ("SET NX v", ""),
        ("SET k v px 5 nx", "NX PX"),
        ("SET k NX GET", "GET"),
        ("HELLO 3 AUTH SETNAME x", "AUTH"),
        ("HELLO 3 AUTH a b SETNAME x", "AUTH SETNAME"),
        ("HELLO 3 AUTH\0x a SETNAME", "AUTH"),
        ("CLIENT SETINFO lib-name LIB-VER", "LIB-NAME"),
        ("FLUSHALL ASYNC", "ASYNC"),
    ] {
        assert_eq!(used(line), options, "{line}");
    }
    // An option counts only if its step lists it, too.
    let set = |options| steps("set", vec![cmd("SET k v NX").ok(options)]);
    let set_command = metadata::find(b"SET").unwrap();
    let lacks_nx = |case: Case| missing(set_command, &[&case]).contains(&no_option("NX"));
    assert!(lacks_nx(set(&[])) && lacks_nx(steps("set", vec![cmd("SET NX v").ok(&["NX"])])) && !lacks_nx(set(&["NX"])));
}

/// What is not supported is refused like something the reference server does not know either.
#[tokio::test(flavor = "multi_thread")]
async fn planned_commands_are_refused() {
    let dir = tempfile::tempdir().unwrap();
    let journal = Journal::new(JournalConfig { directory: dir.path().to_path_buf(), ..Default::default() }).unwrap();
    let keyspace = Keyspace::new(Default::default(), Arc::new(journal)).unwrap();
    let config = EngineConfig { password_sha256: None, max_memory: 0, max_clients: 1, port: 0, max_value: 512 << 20 };
    let engine = Engine::new(keyspace, config, Arc::new(|| 1));
    let rows = parse(SUPPORT).unwrap();
    let supported = |name: &str| rows.iter().any(|row| row.name == name && row.fields[1] == "supported");
    let mut count = 0;
    for row in rows.iter().filter(|row| row.fields[1] == "planned") {
        let args: Vec<Bytes> = row.name.split(' ').map(|word| Bytes::copy_from_slice(word.as_bytes())).collect();
        let error = match row.name.split_once(' ') {
            Some((base, sub)) if supported(base) => format!("ERR unknown subcommand '{sub}'. Try {base} HELP."),
            Some((base, sub)) => format!("ERR unknown command '{base}', with args beginning with: '{sub}' "),
            None => format!("ERR unknown command '{}', with args beginning with: ", row.name),
        };
        assert_eq!(engine.execute(&mut engine.connect(), &args, None).reply, Some(Reply::Error(error.into())), "{}", row.name);
        count += 1;
    }
    assert!(count > 0);
}
