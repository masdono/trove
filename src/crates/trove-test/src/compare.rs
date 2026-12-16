//! Runs a case on Trove and on the reference server and compares the replies

use bytes::BytesMut;
use serde_json::Value;
use std::collections::{HashMap, VecDeque};
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::OnceLock;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use trove_core::{commands, metadata};
use trove_protocol::{Limits, RequestParser, RespFrame};

use crate::case::{words, Body, Case, Covers, Protocols, Rule, Send, Step, Ttl};
use crate::oracle::{comparable, encode, Conn};

/// Made up; what the servers for the cases with `password` are started with. Cases use no other right one, so it
/// is all that has to be kept out of replies in failure texts.
pub const PASSWORD: &str = "made-up-password";

/// Longest part of a request or a reply in a failure text
const SHOWN: usize = 300;

/// The bytes of a reply and what they mean; None: the connection has ended.
pub type Reply = Option<(Vec<u8>, RespFrame)>;

/// `trove` and `reference` are ports of servers that nobody else uses. The error names the case and shows the
/// requests and both replies, but of AUTH and of HELLO with AUTH only the name.
pub fn run(case: &Case, trove: u16, reference: u16) -> Result<(), String> {
    let versions: &[u8] = if case.protocols == Protocols::Both { &[2, 3] } else { &[2] };
    for &version in versions {
        let result = flush(trove, case.password).and_then(|()| flush(reference, case.password)).and_then(|()| match &case.body {
            Body::Steps(steps) => run_steps(steps, [trove, reference], version),
            Body::Own(run, requests) => {
                let declared = requests.iter().map(|(args, covers)| Declared { args: args.clone(), covers: *covers, met: false, closed: false }).collect();
                let mut own = Own { trove, reference, version, declared, conns: Vec::new(), failure: None };
                let result = run(&mut own);
                // Also one that the case ignored
                result.and_then(|()| own.failure.take().map_or(Ok(()), Err)).and_then(|()| match own.declared.iter().find(|d| !d.met) {
                    Some(d) => Err(format!("declared, but never sent to Trove and answered: {}", show_args(&d.args))),
                    None if own.has_unread_replies() => Err("a declared request whose reply was not read, or a reply too many".into()),
                    None => Ok(()),
                })
            }
        });
        // Requests are shown without it, but a reply could repeat it.
        result.map_err(|e| format!("case {} (RESP{version}): {}", case.name, e.replace(PASSWORD, "(password)")))?;
    }
    Ok(())
}

/// Empties a server over a connection of its own
fn flush(port: u16, password: bool) -> Result<(), String> {
    let mut conn = connect(port, 2)?;
    let login = password.then(|| vec!["AUTH", PASSWORD]);
    for request in login.into_iter().chain([vec!["FLUSHALL"]]) {
        conn.send(&encode(&request)).map_err(text)?;
        match conn.read().map_err(text)? {
            Some((raw, _)) if raw == b"+OK\r\n" => {}
            other => return Err(format!("{} before the case: {}", request[0], show_reply(&Ok(other)))),
        }
    }
    Ok(())
}

fn connect(port: u16, version: u8) -> Result<Conn, String> {
    let mut conn = Conn::connect(port).map_err(text)?;
    if version == 3 {
        conn.send(&encode(&["HELLO", "3"])).map_err(text)?;
        match conn.read() {
            Ok(Some((raw, _))) if raw.starts_with(b"%") => {}
            other => return Err(format!("HELLO 3 before the case: {}", show_reply(&other.map_err(text)))),
        }
    }
    Ok(conn)
}

/// Milliseconds since 1970
pub fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |time| time.as_millis() as u64)
}

fn text(error: anyhow::Error) -> String {
    format!("{error:#}")
}

/// What one server answered to one step, and when the request was sent and the reply was there
struct Answer {
    reply: Result<Reply, String>,
    sent: u64,
    received: u64,
}

fn run_steps(steps: &[Step], ports: [u16; 2], version: u8) -> Result<(), String> {
    let mut conns: HashMap<u8, [Conn; 2]> = HashMap::new();
    let mut answers: Vec<[Answer; 2]> = Vec::new();
    while answers.len() < steps.len() {
        let from = answers.len();
        let len = 1 + steps[from..].iter().take_while(|step| step.with_next).count();
        let group = steps.get(from..from + len).ok_or("the last step has no next one")?;
        let number = group[0].conn;
        if group.iter().any(|step| step.conn != number) {
            return Err("steps sent together need the same connection".into());
        }
        if group.iter().any(|step| matches!(&step.send, Send::Raw(bytes) if requests_in(bytes) > 1)) {
            return Err("a raw step with more than one request".into());
        }
        if !conns.contains_key(&number) {
            conns.insert(number, [connect(ports[0], version)?, connect(ports[1], version)?]);
        }
        let pipeline: Vec<u8> = group.iter().flat_map(|step| bytes_of(&step.send)).collect();
        let [trove, reference] = conns.get_mut(&number).expect("just opened").each_mut().map(|conn| {
            let sent = now();
            let mut broken = conn.send(&pipeline).err().map(text);
            let mut answer = |_| {
                let reply = match &broken {
                    Some(error) => Err(error.clone()),
                    None => conn.read().map_err(text),
                };
                broken = reply.as_ref().err().cloned();
                Answer { reply, sent, received: now() }
            };
            let mut answers: Vec<Answer> = group.iter().map(&mut answer).collect();
            if let Some(last) = answers.last_mut().filter(|_| conn.has_more()) {
                last.reply = Err(format!("{} and more after it", show_reply(&last.reply)));
            }
            answers
        });
        for pair in trove.into_iter().zip(reference) {
            answers.push(pair.into());
            let at = answers.len() - 1;
            check(steps, &answers).map_err(|e| {
                let requests: String = steps[..from + len].iter().enumerate().map(|(i, s)| format!("\n  {i}: {}", show(&s.send))).collect();
                let [trove, reference] = answers[at].each_ref().map(|answer| show_reply(&answer.reply));
                format!("step {at}: {e}\nrequests:{requests}\nTrove:     {trove}\nreference: {reference}")
            })?;
        }
    }
    Ok(())
}

/// Requests that get a reply or close the connection, an unfinished one included. Their replies would be taken for those of later steps.
fn requests_in(bytes: &[u8]) -> usize {
    let (mut parser, mut input) = (RequestParser::new(), BytesMut::from(bytes));
    let limits = Limits { logged_in: true, max_request: usize::MAX };
    let mut count = 0;
    loop {
        match parser.next(&mut input, &limits) {
            Ok(Some(_)) => count += 1,
            Ok(None) => return count + usize::from(parser.held() > 0 || !input.is_empty()),
            Err(_) => return count + 1,
        }
    }
}

/// Checks the last answers; `steps` are those of the whole case.
fn check(steps: &[Step], answers: &[[Answer; 2]]) -> Result<(), String> {
    let at = answers.len() - 1;
    let (step, [trove, reference]) = (&steps[at], &answers[at]);
    if !allowed(step) {
        return Err("this rule is for other commands".into());
    }
    let (Ok(ours), Ok(theirs)) = (&trove.reply, &reference.reply) else { return Err("no complete reply".into()) };
    if let Send::Args(args) = &step.send {
        check_covers(args, step.covers, ours).map_err(|e| format!("Trove: {e}"))?;
        check_covers(args, step.covers, theirs).map_err(|e| format!("reference: {e}"))?;
    } else if !matches!(step.covers, Covers::Nothing) {
        return Err("only a request with arguments can cover something".into());
    }
    let equal = match (step.rule, ours, theirs) {
        (Rule::Deadline { step: set, ttl }, Some((_, ours)), Some((_, theirs))) => {
            if set >= at || !sets_deadline_of(steps, answers, set, at) {
                return Err("the deadline must be set by an earlier step that writes the same key".into());
            }
            let set = &answers[set];
            check_deadline(step, ttl, &set[0], trove, ours).map_err(|e| format!("Trove: {e}"))?;
            check_deadline(step, ttl, &set[1], reference, theirs).map_err(|e| format!("reference: {e}"))?;
            true
        }
        (Rule::Deadline { .. }, _, _) => return Err("no deadline was told".into()),
        (Rule::Unordered, Some((_, RespFrame::Array(Some(ours)))), Some((_, RespFrame::Array(Some(theirs))))) => {
            let sorted = |items: &[Box<RespFrame>]| {
                let mut items: Vec<String> = items.iter().map(|item| format!("{item:?}")).collect();
                items.sort();
                items
            };
            sorted(ours) == sorted(theirs)
        }
        (Rule::Command, Some((_, ours)), Some((_, theirs))) if !is_error(ours) && !is_error(theirs) => {
            let Send::Args(args) = &step.send else { return Err("this rule needs a request with arguments".into()) };
            let comparable = |reply, keep: &dyn Fn(&str) -> bool| comparable(args, reply, keep).map_err(text);
            // Only of the reference server is anything removed.
            comparable(ours, &|_| true)? == comparable(theirs, &supported)?
        }
        (_, Some((ours, _)), Some((theirs, _))) if ours != theirs => {
            let same = ours.iter().zip(theirs).take_while(|(ours, theirs)| ours == theirs).count();
            return Err(format!("the replies differ from byte {same} on"));
        }
        _ => ours.is_some() == theirs.is_some(),
    };
    if equal { Ok(()) } else { Err("the replies differ".into()) }
}

/// Each rule other than `Exact` is only for the commands that need it.
fn allowed(step: &Step) -> bool {
    let name = match &step.send {
        Send::Args(args) => args[0].to_ascii_uppercase(),
        Send::Raw(_) => Vec::new(),
    };
    match step.rule {
        Rule::Exact => true,
        Rule::Unordered => name == b"KEYS",
        Rule::Deadline { .. } => [&b"TTL"[..], b"PTTL", b"EXPIRETIME", b"PEXPIRETIME"].contains(&&name[..]),
        Rule::Command => name == b"COMMAND",
    }
}

/// Whether the step `set` has set the deadline that the step `asks` reads: it gives the same key a time, and was done.
/// A key made by RENAME or COPY has the deadline of the old one.
fn sets_deadline_of(steps: &[Step], answers: &[[Answer; 2]], set: usize, asks: usize) -> bool {
    fn args_of(step: &Step) -> &[Vec<u8>] {
        if let Send::Args(args) = &step.send { args } else { &[] }
    }
    // Both servers have answered the same, or the case would have ended there.
    let done = |step: usize| matches!(&answers[step][0].reply, Ok(Some((_, reply))) if !is_error(reply) && !matches!(reply, RespFrame::Integer(0)));
    let Some(mut key) = args_of(&steps[asks]).get(1) else { return false };
    for step in (set + 1..asks).rev() {
        if let [name, old, new, ..] = args_of(&steps[step]) {
            if [&b"RENAME"[..], b"RENAMENX", b"COPY"].contains(&&name.to_ascii_uppercase()[..]) && key == new && done(step) {
                key = old;
            }
        }
    }
    let args = args_of(&steps[set]);
    let name = args.first().map(|name| name.to_ascii_uppercase()).unwrap_or_default();
    const TIMES: [&str; 4] = ["EX", "PX", "EXAT", "PXAT"];
    let is_one = |arg: &[u8], words: &[&str]| words.iter().any(|word| commands::is(arg, word));
    let (mut options, mut rest) = (Vec::new(), args.iter().skip(if name == b"SET" { 3 } else { 2 }));
    while let Some(option) = rest.next() {
        options.push(option);
        if is_one(option, &TIMES) {
            rest.next();
        }
    }
    let has = |words: &[&str]| options.iter().any(|option| is_one(option, words));
    let has_time = match &name[..] {
        b"SETEX" | b"PSETEX" | b"EXPIRE" | b"PEXPIRE" | b"EXPIREAT" | b"PEXPIREAT" => true,
        b"SET" | b"GETEX" => has(&TIMES),
        _ => false,
    };
    // Null: SET has not met its condition, or GETEX has found no key. With GET it is the old value: NX wants none, XX one.
    let null = matches!(&answers[set][0].reply, Ok(Some((raw, _))) if raw == b"$-1\r\n" || raw == b"_\r\n");
    let written = if has(&["GET"]) && !has(&["XX"]) { null || !has(&["NX"]) } else { !null };
    has_time && args.get(1) == Some(key) && done(set) && written
}

fn supported(name: &str) -> bool {
    commands::handler(name).is_some()
        || metadata::find(name.as_bytes()).is_some_and(|c| c.subcommands.iter().any(|sub| commands::handler(&sub.name).is_some()))
}

fn is_error(reply: &RespFrame) -> bool {
    matches!(reply, RespFrame::Error(_) | RespFrame::BulkError(_))
}

/// The recorded command a request names: `get`, `client|id`; for an unknown subcommand the one that holds it
pub fn command_of(args: &[Vec<u8>]) -> Option<&'static metadata::Command> {
    let base = metadata::find(args.first()?)?;
    Some(args.get(1).and_then(|sub| metadata::find_sub(base, sub)).unwrap_or(base))
}

fn check_covers(args: &[Vec<u8>], covers: Covers, reply: &Reply) -> Result<(), String> {
    let right = match (covers, reply) {
        (Covers::Nothing, _) => true,
        (Covers::Success(_), reply) => reply.as_ref().is_some_and(|(_, frame)| !is_error(frame)),
        (Covers::Error, reply) => reply.as_ref().is_some_and(|(_, frame)| is_error(frame)),
        (Covers::WrongCount, reply) => command_of(args).is_some_and(|command| {
            let error = format!("-ERR wrong number of arguments for '{}' command\r\n", command.name);
            reply.as_ref().is_some_and(|(raw, _)| *raw == error.as_bytes())
        }),
    };
    if right { Ok(()) } else { Err(format!("not the kind of reply this step is for: {covers:?}")) }
}

fn check_deadline(step: &Step, ttl: Ttl, set: &Answer, asked: &Answer, reply: &RespFrame) -> Result<(), String> {
    let Send::Args(args) = &step.send else { return Err("this rule needs a request with arguments".into()) };
    let RespFrame::Integer(value) = reply else { return Err("not an integer".into()) };
    let (first, last) = match ttl {
        Ttl::In(ms) => (set.sent + ms, set.received + ms),
        Ttl::At(ms) => (ms, ms),
    };
    let seconds = |(low, high): (u64, u64)| ((low + 500) / 1000, (high + 500) / 1000);
    // Never more than was set, however long the reply to that took
    let most = if let Ttl::In(ms) = ttl { ms } else { u64::MAX };
    let left = (first.saturating_sub(asked.received), last.saturating_sub(asked.sent).min(most));
    let (low, high) = match args[0].to_ascii_uppercase().as_slice() {
        b"PTTL" => left,
        b"TTL" => seconds(left),
        b"PEXPIRETIME" => (first, last),
        b"EXPIRETIME" => seconds((first, last)),
        _ => return Err("not a command that tells a deadline".into()),
    };
    // At its deadline a key still exists.
    let (gone, may_be_gone) = (last < asked.sent, first < asked.received);
    if (!gone && (low as i64..=high as i64).contains(value)) || (may_be_gone && *value == -2) { Ok(()) } else { Err(format!("{value} is not from {low} to {high}")) }
}

fn bytes_of(send: &Send) -> Vec<u8> {
    match send {
        Send::Args(args) => encode(args),
        Send::Raw(bytes) => bytes.clone(),
    }
}

fn escaped(bytes: &[u8]) -> String {
    // Before it is cut, because a part of the password must not be shown either
    let text = bytes.escape_ascii().to_string().replace(PASSWORD, "(password)");
    if text.len() > SHOWN { format!("{}... ({} bytes)", &text[..SHOWN], bytes.len()) } else { text }
}

fn show(send: &Send) -> String {
    match send {
        Send::Args(args) => show_args(args),
        Send::Raw(bytes) if bytes.is_empty() => "(nothing)".into(),
        Send::Raw(bytes) if has_auth(bytes) => "raw bytes with AUTH".into(),
        Send::Raw(bytes) => format!("raw bytes \"{}\"", escaped(bytes)),
    }
}

/// A request as in `case::cmd` for a failure text
pub fn show_line(line: &str) -> String {
    show_args(&words(line))
}

/// Without the password: of AUTH, and of HELLO with AUTH anywhere, only the name
fn show_args(args: &[Vec<u8>]) -> String {
    let name = args.first().map_or(&[][..], |name| name);
    if has_auth(name) {
        return "AUTH".into();
    }
    if has_word(name, b"hello") && args.iter().any(|arg| has_auth(arg)) {
        return "HELLO".into();
    }
    args.iter().map(|arg| format!("\"{}\"", escaped(arg))).collect::<Vec<_>>().join(" ")
}

fn has_auth(bytes: &[u8]) -> bool {
    has_word(bytes, b"auth")
}

fn has_word(bytes: &[u8], word: &[u8]) -> bool {
    bytes.windows(word.len()).any(|part| part.eq_ignore_ascii_case(word))
}

fn show_reply(reply: &Result<Reply, String>) -> String {
    match reply {
        Ok(Some((raw, _))) => escaped(raw),
        Ok(None) => "(the connection has ended)".into(),
        Err(error) => format!("({error})"),
    }
}

struct Declared {
    args: Vec<Vec<u8>>,
    covers: Covers,
    /// Sent to Trove, and answered as declared
    met: bool,
    /// Only for SHUTDOWN: sent, and the connection has ended
    closed: bool,
}

struct OwnConn {
    conn: Conn,
    /// To Trove, not to the reference server, and without raw requests, whose replies could be taken for others
    counts: bool,
    /// Requests without a reply so far
    open: VecDeque<Vec<Vec<u8>>>,
}

fn is_shutdown(declared: &Declared) -> bool {
    matches!(declared.covers, Covers::Success(_)) && declared.args[0].eq_ignore_ascii_case(b"SHUTDOWN")
}

/// What a case with its own expectation works with
pub struct Own {
    /// Ports of the two servers
    pub trove: u16,
    pub reference: u16,
    /// Of the protocol: 2 or 3
    pub version: u8,
    declared: Vec<Declared>,
    conns: Vec<OwnConn>,
    /// The first incomplete reply, or wrong one to a declared request
    failure: Option<String>,
}

impl Own {
    fn has_unread_replies(&self) -> bool {
        let open = self.conns.iter().filter(|conn| conn.counts).flat_map(|conn| &conn.open);
        let mut declared = open.filter(|args| self.declared.iter().any(|d| d.args == **args));
        declared.next().is_some() || self.conns.iter().any(|conn| conn.conn.has_more())
    }

    /// Opens a connection, also to a server from `start`, and returns its number.
    pub fn open(&mut self, port: u16) -> Result<usize, String> {
        self.conns.push(OwnConn { conn: connect(port, self.version)?, counts: port != self.reference, open: VecDeque::new() });
        Ok(self.conns.len() - 1)
    }

    /// Sends requests in one write. The declared ones among them are checked when their reply is read.
    pub fn send(&mut self, conn: usize, requests: &[Vec<Vec<u8>>]) -> Result<(), String> {
        let conn = &mut self.conns[conn];
        conn.open.extend(requests.iter().cloned());
        conn.conn.send(&requests.iter().flat_map(|args| encode(args)).collect::<Vec<_>>()).map_err(text)
    }

    /// Sends bytes as they are. After that no request on this connection counts as a declared one.
    pub fn send_raw(&mut self, conn: usize, bytes: &[u8]) -> Result<(), String> {
        self.conns[conn].counts = false;
        self.conns[conn].conn.send(bytes).map_err(text)
    }

    /// The reply to the oldest request without one
    pub fn read(&mut self, conn: usize) -> Result<Reply, String> {
        let conn = &mut self.conns[conn];
        let args = conn.open.pop_front().unwrap_or_default();
        let fail = |e| format!("{}: {e}", show_args(&args));
        let reply = conn.conn.read().map_err(|e| fail(text(e))).inspect_err(|e| _ = self.failure.get_or_insert(e.clone()))?;
        for declared in self.declared.iter_mut().filter(|d| conn.counts && d.args == args) {
            let wrong = |e| fail(format!("{e}\nTrove: {}", show_reply(&Ok(reply.clone()))));
            let result = match is_shutdown(declared) {
                true if reply.is_some() => Err("a successful SHUTDOWN has no reply".into()),
                true => Ok(declared.closed = true),
                false => check_covers(&args, declared.covers, &reply).map(|()| declared.met = true),
            };
            if let Err(error) = result.map_err(wrong) {
                self.failure.get_or_insert(error.clone());
                return Err(error);
            }
        }
        Ok(reply)
    }

    /// A successful SHUTDOWN counts only once its case says that it has seen the end of the connection,
    /// exit code 0 and the data after a new start.
    pub fn shut_down(&mut self, request: &[Vec<u8>]) {
        self.declared.iter_mut().filter(|d| d.closed && d.args == request).for_each(|d| d.met = true);
    }

    /// Sends one request and returns its reply
    pub fn ask(&mut self, conn: usize, request: &[Vec<u8>]) -> Result<Reply, String> {
        self.send(conn, &[request.to_vec()])?;
        self.read(conn)
    }

    /// Like `ask` with a request as in `case::cmd`, when there has to be a reply
    pub fn reply(&mut self, conn: usize, line: &str) -> Result<(Vec<u8>, RespFrame), String> {
        self.ask(conn, &words(line))?.ok_or_else(|| format!("{}: the connection has ended", show_line(line)))
    }

    /// Reads replies and compares their bytes
    pub fn expect(&mut self, conn: usize, replies: &[&[u8]]) -> Result<(), String> {
        for (i, want) in replies.iter().enumerate() {
            let request = self.conns[conn].open.front().map_or("raw bytes".into(), |args| show_args(args));
            let reply = self.read(conn)?;
            if reply.as_ref().is_none_or(|(raw, _)| raw != want) {
                return Err(format!("reply {i}, to {request}\nexpected: {}\nTrove:    {}", escaped(want), show_reply(&Ok(reply))));
            }
        }
        Ok(())
    }

    /// The connection has ended, without another reply.
    pub fn expect_end(&mut self, conn: usize) -> Result<(), String> {
        match self.read(conn)? {
            None => Ok(()),
            reply => Err(format!("expected the end of the connection\nTrove:    {}", show_reply(&Ok(reply)))),
        }
    }
}

/// The program `trove-server`, for cases that stop it or look at its counters. Killed on drop.
pub struct Program {
    pub port: u16,
    child: Child,
}

impl Program {
    /// Starts it without a password.
    pub fn start(data: &Path) -> Result<Program, String> {
        let mut child = Command::new(program()?)
            .args(["--bind", "127.0.0.1:0", "--data-dir"])
            .arg(data)
            .env_clear()
            .stdin(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| format!("trove-server: {e}"))?;
        let log = BufReader::new(child.stderr.take().expect("piped"));
        let mut server = Program { port: 0, child };
        let (sender, port) = std::sync::mpsc::channel();
        // Goes on reading, so that the program can go on logging
        std::thread::spawn(move || {
            for line in log.lines().map_while(Result::ok) {
                if let Some((_, address)) = line.split_once("ready on ") {
                    let _ = sender.send(address.rsplit(':').next().and_then(|port| port.parse().ok()));
                }
            }
        });
        server.port = port.recv_timeout(Duration::from_secs(30)).ok().flatten().ok_or("trove-server did not start")?;
        Ok(server)
    }

    pub fn id(&self) -> u32 {
        self.child.id()
    }

    /// Waits until it has ended, longer than it may take to stop. None: a signal ended it.
    pub fn exit_code(&mut self) -> Result<Option<i32>, String> {
        let start = Instant::now();
        while start.elapsed() < Duration::from_secs(15) {
            if let Some(status) = self.child.try_wait().map_err(|e| e.to_string())? {
                return Ok(status.code());
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        Err("trove-server did not end".into())
    }
}

impl Drop for Program {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// Path of `trove-server`. Cargo builds programs only for the tests of their own crate, so it is asked here.
fn program() -> Result<&'static PathBuf, String> {
    static PROGRAM: OnceLock<Result<PathBuf, String>> = OnceLock::new();
    let build = || {
        let out = Command::new(env!("CARGO"))
            .args(["build", "-p", "trove-cli", "--bin", "trove-server", "--locked", "--message-format=json"])
            .current_dir(env!("CARGO_MANIFEST_DIR"))
            .stdin(Stdio::null())
            .stderr(Stdio::inherit())
            .output()
            .map_err(|e| format!("cargo build: {e}"))?;
        if !out.status.success() {
            return Err("trove-server does not build".into());
        }
        let messages = out.stdout.split(|byte| *byte == b'\n').filter_map(|line| serde_json::from_slice::<Value>(line).ok());
        let mut programs = messages.filter_map(|message| message["executable"].as_str().map(PathBuf::from));
        programs.next().ok_or_else(|| "cargo names no program".into())
    };
    PROGRAM.get_or_init(build).as_ref().map_err(String::clone)
}
