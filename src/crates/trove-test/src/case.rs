//! What a comparison case is, and short ways to write one:
//!
//! ```
//! # use trove_test::case::*;
//! steps("set_px", vec![
//!     cmd("SET k v PX 10000").ok(&["PX"]),
//!     cmd("PTTL k").ok(&[]).deadline(0, Ttl::In(10_000)),
//!     cmd("SET k").wrong_count(),
//! ]);
//! ```

use crate::compare::Own;

/// How the replies of both servers are compared
#[derive(Debug, Clone, Copy)]
pub enum Rule {
    /// The same bytes
    Exact,
    /// The same elements in any order
    Unordered,
    /// A reply of TTL, PTTL, EXPIRETIME or PEXPIRETIME. Each server by itself: it must fit the deadline
    /// that the step with this index (from 0) has set, and the times at which both were sent and answered.
    Deadline { step: usize, ttl: Ttl },
    /// A reply of COMMAND, COMMAND INFO or COMMAND DOCS, without what Trove does not support
    Command,
}

/// A deadline as it was set, in milliseconds
#[derive(Debug, Clone, Copy)]
pub enum Ttl {
    In(u64),
    /// Since 1970
    At(u64),
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Protocols {
    /// Again on connections that begin with HELLO 3
    Both,
    Resp2,
}

#[derive(Debug, Clone)]
pub enum Send {
    Args(Vec<Vec<u8>>),
    /// Malformed and inline requests. Empty: sends nothing, to see what still arrives.
    Raw(Vec<u8>),
}

/// What the contract test may count a request for. The runner checks that its reply is of this kind.
#[derive(Debug, Clone, Copy)]
pub enum Covers {
    Nothing,
    /// With the options it uses
    Success(&'static [&'static str]),
    WrongCount,
    /// Any other error, where the contract test wants one: `SHUTDOWN ABORT`, an unknown subcommand
    Error,
}

/// One request and its one reply, or the end of the connection in place of it
#[derive(Debug, Clone)]
pub struct Step {
    /// Number of the connection, opened when it is first used
    pub conn: u8,
    pub send: Send,
    pub rule: Rule,
    pub covers: Covers,
    /// Sent in one write with the next step
    pub with_next: bool,
}

pub enum Body {
    Steps(Vec<Step>),
    /// An expectation written for Trove alone, and the requests it must send that the contract test may count
    Own(fn(&mut Own) -> Result<(), String>, Vec<(Vec<Vec<u8>>, Covers)>),
}

pub struct Case {
    pub name: &'static str,
    /// Runs on the servers with the password `compare::PASSWORD`, without a login
    pub password: bool,
    pub protocols: Protocols,
    pub body: Body,
}

pub fn steps(name: &'static str, steps: Vec<Step>) -> Case {
    Case { name, password: false, protocols: Protocols::Both, body: Body::Steps(steps) }
}

/// Requests as in `cmd`
pub fn own(name: &'static str, run: fn(&mut Own) -> Result<(), String>, requests: &[(&str, Covers)]) -> Case {
    let requests = requests.iter().map(|(line, covers)| (words(line), *covers)).collect();
    Case { name, password: false, protocols: Protocols::Both, body: Body::Own(run, requests) }
}

impl Case {
    pub fn resp2(self) -> Case {
        Case { protocols: Protocols::Resp2, ..self }
    }

    pub fn password(self) -> Case {
        Case { password: true, ..self.resp2() }
    }
}

/// The arguments of a request, with one space between them; two spaces make an empty argument.
pub fn words(line: &str) -> Vec<Vec<u8>> {
    line.split(' ').map(|word| word.as_bytes().to_vec()).collect()
}

pub fn cmd(line: &str) -> Step {
    args(&words(line))
}

pub fn args<A: AsRef<[u8]>>(args: &[A]) -> Step {
    step(Send::Args(args.iter().map(|arg| arg.as_ref().to_vec()).collect()))
}

pub fn raw(bytes: impl AsRef<[u8]>) -> Step {
    step(Send::Raw(bytes.as_ref().to_vec()))
}

/// The servers have closed the connection.
pub fn end() -> Step {
    raw("")
}

fn step(send: Send) -> Step {
    Step { conn: 0, send, rule: Rule::Exact, covers: Covers::Nothing, with_next: false }
}

impl Step {
    /// The reply is complete and no error.
    pub fn ok(self, options: &'static [&'static str]) -> Step {
        Step { covers: Covers::Success(options), ..self }
    }

    pub fn wrong_count(self) -> Step {
        Step { covers: Covers::WrongCount, ..self }
    }

    pub fn error(self) -> Step {
        Step { covers: Covers::Error, ..self }
    }

    pub fn on(self, conn: u8) -> Step {
        Step { conn, ..self }
    }

    pub fn with_next(self) -> Step {
        Step { with_next: true, ..self }
    }

    pub fn unordered(self) -> Step {
        Step { rule: Rule::Unordered, ..self }
    }

    pub fn deadline(self, step: usize, ttl: Ttl) -> Step {
        Step { rule: Rule::Deadline { step, ttl }, ..self }
    }

    pub fn command(self) -> Step {
        Step { rule: Rule::Command, ..self }
    }
}
