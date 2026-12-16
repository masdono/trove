//! The program `trove-cli`, a client for the command line

use bytes::BytesMut;
use clap::error::{ContextKind, ErrorKind};
use clap::{ArgAction, Parser};
use std::ffi::OsString;
use std::io::{BufRead, IsTerminal, Read, Write};
use std::net::TcpStream;
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::path::PathBuf;
use std::process::ExitCode;
use trove_cli::settings::read_password;
use trove_protocol::request::split_inline;
use trove_protocol::{Decoder, RespDecoder, RespFrame};

const PASSWORDS: &str = "\
Passwords:
  Other users of this machine can see the arguments of a program. AUTH, and HELLO with AUTH,
  are therefore refused as arguments. Safe ways to log in:
    --password-file <file>    a file that holds the password
    TROVE_CLI_PASSWORD        an environment variable that holds it
    AUTH on stdin             as one of the lines that are read when no command is given,
                              but only from a file or pipe: typed at a terminal it stays visible";

/// Only the options: the command is never shown to clap.
#[derive(Parser)]
#[command(name = "trove-cli", version, about = "Sends commands to a Trove server", after_help = PASSWORDS)]
#[command(override_usage = "trove-cli [options] [command [argument ...]]\n       Without a command it reads commands from stdin, one per line.")]
#[command(disable_help_flag = true, args_override_self = true)]
struct Options {
    /// Name or address of the server
    #[arg(short = 'h', value_name = "host", default_value = "127.0.0.1")]
    host: String,
    /// Port of the server
    #[arg(short, value_name = "port", default_value_t = 6379)]
    port: u16,
    /// Number of the database
    #[arg(short = 'n', value_name = "db", default_value_t = 0)]
    db: u32,
    /// Use RESP3
    #[arg(short = '3')]
    resp3: bool,
    /// File that holds the password
    #[arg(long, value_name = "file")]
    password_file: Option<PathBuf>,
    /// Print help
    #[arg(long, action = ArgAction::Help)]
    help: Option<bool>,
}

/// Where the command starts. After an option that does not exist this is a guess, but then clap refuses the options.
fn command_start(args: &[OsString]) -> usize {
    let mut at = 1;
    while let Some(arg) = args.get(at).map(|arg| arg.as_bytes()).filter(|arg| arg.len() > 1 && arg[0] == b'-') {
        at += 1;
        if arg == b"--" {
            break;
        }
        // The value of an option is the rest of its argument or, if there is none, the next one.
        let value_follows = match arg.iter().position(|byte| b"hpn".contains(byte)) {
            _ if arg.starts_with(b"--") => arg == b"--password-file",
            Some(option) => option + 1 == arg.len(),
            None => false,
        };
        at += usize::from(value_follows);
    }
    at.min(args.len())
}

/// Whether this command logs in, also when it was quoted as a single argument. Rather too often than
/// too seldom: `hello 3 setname auth` is refused too, and works on stdin.
fn has_password(command: &[impl AsRef<[u8]>]) -> bool {
    // The server reads an option only as far as a zero byte.
    let space = |byte: &u8| byte.is_ascii_whitespace() || *byte == 0x0b || *byte == 0;
    let mut words = command.iter().flat_map(|arg| arg.as_ref().split(space)).filter(|word| !word.is_empty());
    let first = words.next().unwrap_or_default();
    first.eq_ignore_ascii_case(b"auth") || first.eq_ignore_ascii_case(b"hello") && words.any(|word| word.eq_ignore_ascii_case(b"auth"))
}

/// What is shown of the reply to a login. Only texts of our own: the server may repeat the password anywhere in its reply.
fn login_reply(command: &[u8], reply: &RespFrame) -> RespFrame {
    const WRONG: &str = "WRONGPASS invalid username-password pair or user is disabled.";
    const EXACT: [&str; 3] = [
        "ERR AUTH <password> called without any password configured for the default user. Are you sure your configuration is correct?",
        "ERR max number of clients reached",
        "NOPROTO unsupported protocol version",
    ];
    const HIDDEN: &str = "ERR the reply of the server is not shown, because it may repeat the password";
    match reply {
        RespFrame::Map(Some(_)) | RespFrame::Array(Some(_)) if command.eq_ignore_ascii_case(b"hello") => RespFrame::SimpleString("OK".into()),
        RespFrame::SimpleString(text) if text == "OK" => RespFrame::SimpleString("OK".into()),
        RespFrame::Error(text) | RespFrame::BulkError(text) if text.starts_with(b"WRONGPASS") => RespFrame::error(WRONG),
        RespFrame::Error(text) | RespFrame::BulkError(text) => RespFrame::error(EXACT.into_iter().find(|known| text == known).unwrap_or(HIDDEN)),
        _ => RespFrame::error(HIDDEN),
    }
}

/// Clap repeats wrong arguments, and one of them may be a password: `-p` takes it in other programs.
fn describe(error: &clap::Error) -> String {
    let kind = error.kind().as_str().unwrap_or("wrong arguments");
    let option = error.get(ContextKind::InvalidArg).filter(|_| error.kind() != ErrorKind::UnknownArgument);
    let option = option.map(|name| format!(" ({name})")).unwrap_or_default();
    format!("{kind}{option}; see trove-cli --help")
}

struct Client {
    stream: TcpStream,
    buf: BytesMut,
    decoder: RespDecoder,
    /// By SHUTDOWN. The server may go on taking bytes for a moment, without running anything.
    closed: bool,
}

impl Client {
    /// Returns None if SHUTDOWN closed the connection, as it does when it succeeds.
    fn call(&mut self, args: &[impl AsRef<[u8]>]) -> Result<Option<RespFrame>, String> {
        if self.closed {
            return Err("connection lost: the server was shut down".into());
        }
        let mut request = format!("*{}\r\n", args.len()).into_bytes();
        for arg in args.iter().map(AsRef::as_ref) {
            request.extend(format!("${}\r\n", arg.len()).bytes());
            request.extend_from_slice(arg);
            request.extend_from_slice(b"\r\n");
        }
        // A server that refuses a request may close the connection before it has read everything. Its
        // reply says why, so it is read even if this fails.
        let sent = self.stream.write_all(&request);
        let lost = |why: String| format!("connection lost: {why}");
        let succeeds_by_closing = args[0].as_ref().eq_ignore_ascii_case(b"shutdown") && !args[1..].iter().any(|arg| arg.as_ref().eq_ignore_ascii_case(b"abort"));
        let mut chunk = [0; 64 * 1024];
        loop {
            let reply = self.decoder.decode(&mut self.buf).map_err(|e| match has_password(args) {
                true => lost("not a reply".into()), // The details may repeat it.
                false => lost(format!("not a reply: {e}")),
            })?;
            match reply {
                // Neither is the reply to this request.
                Some(RespFrame::Push(_) | RespFrame::Attribute(_)) => continue,
                Some(reply) if has_password(args) => return Ok(Some(login_reply(args[0].as_ref(), &reply))),
                Some(reply) => return Ok(Some(reply)),
                None => {}
            }
            match self.stream.read(&mut chunk).map_err(|e| lost(e.to_string()))? {
                0 if sent.is_ok() && self.buf.is_empty() && succeeds_by_closing => {
                    self.closed = true;
                    return Ok(None);
                }
                0 => return Err(lost("closed by the server".into())),
                len => self.buf.extend_from_slice(&chunk[..len]),
            }
        }
    }

    /// For the requests before the first command: nothing may run if one of them fails.
    fn prepare(&mut self, args: &[&[u8]]) -> Result<(), String> {
        match self.call(args)? {
            Some(RespFrame::Map(Some(_))) if args[0] == b"HELLO" => Ok(()),
            Some(RespFrame::SimpleString(text)) if args[0] != b"HELLO" && text == "OK" => Ok(()),
            Some(RespFrame::Error(text) | RespFrame::BulkError(text)) => {
                Err(format!("{} failed: {}", String::from_utf8_lossy(args[0]), String::from_utf8_lossy(&text)))
            }
            _ => Err(format!("{} failed: unexpected reply", String::from_utf8_lossy(args[0]))),
        }
    }

    /// Runs a command and prints its reply. Returns whether it succeeded.
    fn run(&mut self, args: &[impl AsRef<[u8]>], terminal: bool) -> Result<bool, String> {
        let Some(reply) = self.call(args)? else { return Ok(true) };
        let mut out = Vec::new();
        if args[0].as_ref().eq_ignore_ascii_case(b"info") {
            raw(&reply, &mut out); // Text for people, which has its own line ends
        } else {
            if terminal {
                pretty(&reply, "", &mut out);
            } else {
                raw(&reply, &mut out);
            }
            out.push(b'\n');
        }
        print(&out)?;
        Ok(!matches!(reply, RespFrame::Error(_) | RespFrame::BulkError(_)))
    }
}

fn print(out: &[u8]) -> Result<(), String> {
    let mut stdout = std::io::stdout();
    match stdout.write_all(out).and_then(|()| stdout.flush()) {
        // As in `trove-cli ... | head -1`
        Err(e) if e.kind() == std::io::ErrorKind::BrokenPipe => std::process::exit(1),
        result => result.map_err(|e| format!("cannot write to stdout: {e}")),
    }
}

/// The separator behind the numbers, the text for an empty one, and the elements, with their values if it is a map
type Parts<'a> = (char, &'static str, Vec<(&'a RespFrame, Option<&'a RespFrame>)>);

fn parts<'a>(frame: &'a RespFrame) -> Option<Parts<'a>> {
    let list = |items: &'a [Box<RespFrame>]| items.iter().map(|item| (&**item, None)).collect();
    Some(match frame {
        RespFrame::Array(Some(items)) => (')', "(empty array)", list(items)),
        RespFrame::Set(Some(items)) => ('~', "(empty set)", list(items)),
        RespFrame::Map(Some(items)) => ('#', "(empty hash)", items.iter().map(|(key, value)| (&**key, Some(&**value))).collect()),
        _ => return None,
    })
}

/// A reply for other programs: values as they are, one per line
fn raw(reply: &RespFrame, out: &mut Vec<u8>) {
    if let Some((_, _, items)) = parts(reply) {
        for (i, (item, value)) in items.into_iter().enumerate() {
            if i > 0 {
                out.push(b'\n');
            }
            raw(item, out);
            if let Some(value) = value {
                out.push(b' ');
                raw(value, out);
            }
        }
        return;
    }
    match reply {
        RespFrame::Error(text) | RespFrame::BulkError(text) => {
            out.extend_from_slice(text);
            out.push(b'\n');
        }
        RespFrame::Integer(number) => out.extend(number.to_string().bytes()),
        RespFrame::Boolean(value) => out.extend(format!("({value})").bytes()),
        RespFrame::Double(number) => out.extend(number.to_string().bytes()),
        RespFrame::SimpleString(text)
        | RespFrame::BulkString(Some(text))
        | RespFrame::BigNumber(text)
        | RespFrame::VerbatimString { data: text, .. } => out.extend_from_slice(text),
        _ => {} // Null
    }
}

/// Whether a list is longer than one line. In a map it then starts on a line of its own.
fn takes_lines(reply: &RespFrame) -> bool {
    match parts(reply).map(|(_, _, items)| items).as_deref() {
        None | Some([]) => false,
        Some([(item, value)]) => takes_lines(value.unwrap_or(item)),
        Some(_) => true,
    }
}

/// A reply for people. `prefix` stands before every line but the first.
fn pretty(reply: &RespFrame, prefix: &str, out: &mut Vec<u8>) {
    if let Some((separator, empty, items)) = parts(reply) {
        if items.is_empty() {
            out.extend(empty.bytes());
        }
        let width = items.len().to_string().len();
        let inner = format!("{prefix}{:1$}", "", width + 2);
        for (i, (item, value)) in items.into_iter().enumerate() {
            if i > 0 {
                out.extend(format!("\n{prefix}").bytes());
            }
            out.extend(format!("{:>width$}{separator} ", i + 1).bytes());
            pretty(item, &inner, out);
            if let Some(value) = value {
                out.extend(b" => ");
                if takes_lines(value) {
                    out.extend(format!("\n{inner}").bytes());
                }
                pretty(value, &inner, out);
            }
        }
        return;
    }
    match reply {
        RespFrame::Error(text) | RespFrame::BulkError(text) => {
            out.extend(b"(error) ");
            out.extend_from_slice(text);
        }
        RespFrame::Integer(number) => out.extend(format!("(integer) {number}").bytes()),
        RespFrame::Double(number) => out.extend(format!("(double) {number}").bytes()),
        RespFrame::BulkString(Some(text)) => quote(text, out),
        RespFrame::SimpleString(_) | RespFrame::Boolean(_) | RespFrame::BigNumber(_) | RespFrame::VerbatimString { .. } => raw(reply, out),
        _ => out.extend(b"(nil)"),
    }
}

fn quote(text: &[u8], out: &mut Vec<u8>) {
    out.push(b'"');
    for byte in text {
        match byte {
            b'\\' | b'"' => out.extend([b'\\', *byte]),
            b'\n' => out.extend(b"\\n"),
            b'\r' => out.extend(b"\\r"),
            b'\t' => out.extend(b"\\t"),
            0x07 => out.extend(b"\\a"),
            0x08 => out.extend(b"\\b"),
            b' '..=b'~' => out.push(*byte),
            _ => out.extend(format!("\\x{byte:02x}").bytes()),
        }
    }
    out.push(b'"');
}

/// Returns whether everything succeeded.
fn run(options: Options, command: &[&[u8]]) -> Result<bool, String> {
    let password = match &options.password_file {
        Some(path) => Some(read_password(path).map_err(|e| format!("{e:#}"))?),
        // Compose passes a variable that is not set as an empty one.
        None => std::env::var_os("TROVE_CLI_PASSWORD").map(OsString::into_vec).filter(|password| !password.is_empty()),
    };
    let address = (options.host.as_str(), options.port);
    let stream = TcpStream::connect(address).map_err(|e| format!("Could not connect to Trove at {}:{}: {e}", address.0, address.1))?;
    let mut client = Client { stream, buf: BytesMut::new(), decoder: RespDecoder::unlimited(), closed: false };
    if let Some(password) = password {
        client.prepare(&[b"AUTH", &password])?;
    }
    if options.resp3 {
        client.prepare(&[b"HELLO", b"3"])?;
    }
    if options.db != 0 {
        client.prepare(&[b"SELECT", options.db.to_string().as_bytes()])?;
    }

    let terminal = std::io::stdout().is_terminal();
    if !command.is_empty() {
        return client.run(command, terminal);
    }
    let (mut stdin, mut line, mut good) = (std::io::stdin().lock(), Vec::new(), true);
    loop {
        line.clear();
        if stdin.read_until(b'\n', &mut line).map_err(|e| format!("cannot read stdin: {e}"))? == 0 {
            return Ok(good);
        }
        match split_inline(&line) {
            None => {
                print(b"Invalid argument(s)\n")?;
                good = false;
            }
            Some(args) if args.is_empty() => {}
            Some(args) if args[0].eq_ignore_ascii_case(b"quit") || args[0].eq_ignore_ascii_case(b"exit") => return Ok(good),
            Some(args) => {
                let succeeded = client.run(&args, terminal)?;
                good &= succeeded;
                // The next line is meant for the other database. Who types sees the error in time.
                if !succeeded && args[0].eq_ignore_ascii_case(b"select") && !stdin.is_terminal() {
                    return Ok(false);
                }
            }
        }
    }
}

fn main() -> ExitCode {
    let args: Vec<OsString> = std::env::args_os().collect();
    let (options, command) = args.split_at(command_start(&args));
    let command: Vec<&[u8]> = command.iter().map(|arg| arg.as_bytes()).collect();
    let result = if has_password(&command) {
        Err(format!("AUTH is refused as an argument, because other users of this machine can see it.\n\n{PASSWORDS}"))
    } else {
        match Options::try_parse_from(options) {
            Ok(options) => run(options, &command),
            Err(e) if matches!(e.kind(), ErrorKind::DisplayHelp | ErrorKind::DisplayVersion) => print(e.to_string().as_bytes()).map(|()| true),
            Err(e) => Err(describe(&e)),
        }
    };
    match result {
        Ok(true) => ExitCode::SUCCESS,
        Ok(false) => ExitCode::FAILURE,
        Err(text) => {
            // eprintln would panic if stderr is closed.
            let _ = writeln!(std::io::stderr(), "trove-cli: {text}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn auth_counts_only_as_the_command() {
        for (args, password) in [
            ("-h auth ping", false),
            ("-p 1 -n auth ping", false),
            ("--password-file auth ping", false),
            ("set auth hello", false),
            ("echo hello auth", false),
            ("hello 3", false),
            ("", false),
            ("-h", false),
            ("-h auth auth x", true),
            ("-hauth auth x", true),
            ("-3p1 AUTH x", true),
            ("--password-file=auth auth x", true),
            ("-- auth x", true),
        ] {
            let args: Vec<OsString> = std::iter::once("trove-cli").chain(args.split_whitespace()).map(Into::into).collect();
            let command: Vec<&[u8]> = args[command_start(&args)..].iter().map(|arg| arg.as_bytes()).collect();
            assert_eq!(has_password(&command), password, "{args:?}");
        }
        for quoted in ["auth x", "\tauth\x0bx", "hello\n3\x0bauth default x", "hello 3 auth\0 default x"] {
            assert!(has_password(&[quoted]), "{quoted:?}");
        }
    }

    /// What `redis-cli` 7.2.17 printed for the same kinds of reply, without a terminal and on one
    #[test]
    fn replies_for_programs_and_for_people() {
        for (reply, plain, terminal) in [
            ("+OK\r\n", "OK", "OK"),
            (":1\r\n", "1", "(integer) 1"),
            ("$3\r\na\0b\r\n", "a\0b", r#""a\x00b""#),
            ("$12\r\na\\b\"\x01\n\t\r\x07\x08~\x7f\r\n", "a\\b\"\x01\n\t\r\x07\x08~\x7f", r#""a\\b\"\x01\n\t\r\a\b~\x7f""#),
            ("$-1\r\n", "", "(nil)"),
            ("*-1\r\n", "", "(nil)"),
            ("_\r\n", "", "(nil)"),
            ("-ERR no\r\n", "ERR no\n", "(error) ERR no"),
            ("*1\r\n$1\r\na\r\n", "a", r#"1) "a""#),
            ("*0\r\n", "", "(empty array)"),
            ("~0\r\n", "", "(empty set)"),
            ("%0\r\n", "", "(empty hash)"),
            (",3.141\r\n", "3.141", "(double) 3.141"),
            ("#t\r\n", "(true)", "(true)"),
            ("=8\r\ntxt:a\nb\"\r\n", "a\nb\"", "a\nb\""),
            ("~2\r\n:0\r\n:1\r\n", "0\n1", "1~ (integer) 0\n2~ (integer) 1"),
            (
                "%2\r\n:0\r\n#f\r\n$1\r\na\r\n*2\r\n:1\r\n:2\r\n",
                "0 (false)\na 1\n2",
                "1# (integer) 0 => (false)\n2# \"a\" => \n   1) (integer) 1\n   2) (integer) 2",
            ),
            (
                "%3\r\n+a\r\n*1\r\n%1\r\n+b\r\n*2\r\n:1\r\n:2\r\n+c\r\n%1\r\n+d\r\n*1\r\n:3\r\n+e\r\n%1\r\n*2\r\n:1\r\n:2\r\n:3\r\n",
                "a b 1\n2\nc d 3\ne 1\n2 3",
                "1# a => \n   1) 1# b => \n         1) (integer) 1\n         2) (integer) 2\n2# c => 1# d => 1) (integer) 3\n3# e => 1# 1) (integer) 1\n      2) (integer) 2 => (integer) 3",
            ),
            (
                "*11\r\n:1\r\n*3\r\n:2\r\n:3\r\n*0\r\n*0\r\n$-1\r\n-E x\r\n+st\r\n*2\r\n:4\r\n*1\r\n:5\r\n:8\r\n:9\r\n:10\r\n*2\r\n:11\r\n:12\r\n",
                "1\n2\n3\n\n\n\nE x\n\nst\n4\n5\n8\n9\n10\n11\n12",
                " 1) (integer) 1\n 2) 1) (integer) 2\n    2) (integer) 3\n    3) (empty array)\n 3) (empty array)\n 4) (nil)\n 5) (error) E x\n 6) st\n 7) 1) (integer) 4\n    2) 1) (integer) 5\n 8) (integer) 8\n 9) (integer) 9\n10) (integer) 10\n11) 1) (integer) 11\n    2) (integer) 12",
            ),
        ] {
            let frame = RespDecoder::unlimited().decode(&mut BytesMut::from(reply)).unwrap().unwrap();
            let (mut without, mut with) = (Vec::new(), Vec::new());
            raw(&frame, &mut without);
            pretty(&frame, "", &mut with);
            assert_eq!(String::from_utf8(without).unwrap(), plain, "{reply:?}");
            assert_eq!(String::from_utf8(with).unwrap(), terminal, "{reply:?}");
        }
        let mut out = Vec::new();
        quote(b"\xff", &mut out);
        assert_eq!(out, br#""\xff""#);
    }
}
