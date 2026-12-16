//! Replies of the server, encoded piece by piece, because one can be far larger than the memory of the server.

use bytes::{Bytes, BytesMut};
use std::fmt::{self, Write};
use std::vec::IntoIter;

use crate::frame::RespVersion;

#[derive(Debug, Clone, PartialEq)]
pub enum Reply {
    Status(&'static str),
    /// Simple string
    Text(Bytes),
    Error(Bytes),
    Int(i64),
    Bulk(Bytes),
    Verbatim(Bytes),
    Null,
    NullArray,
    Array(Vec<Reply>),
    Set(Vec<Reply>),
    Map(Vec<(Reply, Reply)>),
    /// One that never changes, copied only when its turn to be written comes
    Shared(&'static Reply),
}

impl Reply {
    /// Encoded size, counted without encoding; stops counting at `stop`, which is then the result.
    pub fn encoded_len(&self, version: RespVersion, stop: usize) -> usize {
        let mut len = Counter(0);
        self.count(version, stop, &mut len);
        len.0.min(stop)
    }

    fn count(&self, version: RespVersion, stop: usize, len: &mut Counter) {
        if let Reply::Shared(reply) = self {
            return reply.count(version, stop, len);
        }
        self.write_head(version, len);
        match self {
            Reply::Status(text) => len.0 += text.len() + 2,
            Reply::Text(text) | Reply::Error(text) | Reply::Bulk(text) | Reply::Verbatim(text) => len.0 += text.len() + 2,
            Reply::Int(_) | Reply::Null | Reply::NullArray => {}
            Reply::Array(items) | Reply::Set(items) => {
                for item in items {
                    if len.0 >= stop {
                        break;
                    }
                    item.count(version, stop, len);
                }
            }
            Reply::Map(pairs) => {
                for (key, value) in pairs {
                    if len.0 >= stop {
                        break;
                    }
                    key.count(version, stop, len);
                    if len.0 >= stop {
                        break;
                    }
                    value.count(version, stop, len);
                }
            }
            Reply::Shared(_) => unreachable!("counted above"),
        }
    }

    /// Writes what comes before the text or the elements; for the other kinds that is everything.
    fn write_head(&self, version: RespVersion, out: &mut impl Write) {
        let v3 = version == RespVersion::V3;
        match self {
            Reply::Status(_) | Reply::Text(_) => out.write_str("+"),
            Reply::Error(_) => out.write_str("-"),
            Reply::Int(n) => write!(out, ":{n}\r\n"),
            Reply::Verbatim(text) if v3 => write!(out, "={}\r\ntxt:", text.len() + 4),
            Reply::Bulk(text) | Reply::Verbatim(text) => write!(out, "${}\r\n", text.len()),
            Reply::Null | Reply::NullArray if v3 => out.write_str("_\r\n"),
            Reply::Null => out.write_str("$-1\r\n"),
            Reply::NullArray => out.write_str("*-1\r\n"),
            Reply::Set(items) if v3 => write!(out, "~{}\r\n", items.len()),
            Reply::Array(items) | Reply::Set(items) => write!(out, "*{}\r\n", items.len()),
            Reply::Map(pairs) if v3 => write!(out, "%{}\r\n", pairs.len()),
            Reply::Map(pairs) => write!(out, "*{}\r\n", pairs.len() * 2),
            Reply::Shared(reply) => return reply.write_head(version, out),
        }
        .expect("writing to memory does not fail")
    }
}

struct Counter(usize);

impl Write for Counter {
    fn write_str(&mut self, text: &str) -> fmt::Result {
        self.0 += text.len();
        Ok(())
    }
}

/// What is left to write, the next on top of the stack
enum Work {
    One(Reply),
    List(IntoIter<Reply>),
    Pairs(IntoIter<(Reply, Reply)>),
    /// The rest of a text and its CR LF
    Text(Bytes),
    /// The same for a text without length in front: a CR or LF in it would end it, so it becomes a space
    Line(Bytes),
}

/// Encodes one reply in as many steps as the caller wants
pub struct ReplyWriter {
    stack: Vec<Work>,
    version: RespVersion,
}

impl ReplyWriter {
    pub fn new(reply: Reply, version: RespVersion) -> Self {
        Self { stack: vec![Work::One(reply)], version }
    }

    /// Appends to `out` until it holds about `max` bytes. True when the reply is complete.
    pub fn fill(&mut self, out: &mut BytesMut, max: usize) -> bool {
        while out.len() < max {
            let Some(work) = self.stack.pop() else { return true };
            match work {
                Work::One(Reply::Shared(reply)) => self.stack.push(Work::One(reply.clone())),
                Work::One(reply) => {
                    reply.write_head(self.version, out);
                    match reply {
                        Reply::Status(text) => self.stack.push(Work::Line(Bytes::from_static(text.as_bytes()))),
                        Reply::Text(text) | Reply::Error(text) => self.stack.push(Work::Line(text)),
                        Reply::Bulk(text) | Reply::Verbatim(text) => self.stack.push(Work::Text(text)),
                        Reply::Int(_) | Reply::Null | Reply::NullArray => {}
                        Reply::Array(items) | Reply::Set(items) => self.stack.push(Work::List(items.into_iter())),
                        Reply::Map(pairs) => self.stack.push(Work::Pairs(pairs.into_iter())),
                        Reply::Shared(_) => unreachable!("has an arm of its own"),
                    }
                }
                Work::List(mut items) => {
                    if let Some(item) = items.next() {
                        self.stack.extend([Work::List(items), Work::One(item)]);
                    }
                }
                Work::Pairs(mut pairs) => {
                    if let Some((key, value)) = pairs.next() {
                        self.stack.extend([Work::Pairs(pairs), Work::One(value), Work::One(key)]);
                    }
                }
                Work::Text(mut text) => {
                    out.extend_from_slice(&text.split_to(text.len().min(max - out.len())));
                    if text.is_empty() {
                        out.extend_from_slice(b"\r\n");
                    } else {
                        self.stack.push(Work::Text(text));
                    }
                }
                Work::Line(mut text) => {
                    let piece = text.split_to(text.len().min(max - out.len()));
                    out.extend(piece.iter().map(|byte| if b"\r\n".contains(byte) { b' ' } else { *byte }));
                    if text.is_empty() {
                        out.extend_from_slice(b"\r\n");
                    } else {
                        self.stack.push(Work::Line(text));
                    }
                }
            }
        }
        // Lists whose last element was just written would otherwise cost the caller an empty round.
        self.stack.retain(|work| match work {
            Work::List(items) => items.len() > 0,
            Work::Pairs(pairs) => pairs.len() > 0,
            _ => true,
        });
        self.stack.is_empty()
    }
}
