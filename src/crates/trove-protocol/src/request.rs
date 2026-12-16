//! Requests of clients: arrays of bulk strings, or inline commands.
//!
//! The bytes come from anyone, also before login, so memory grows only with bytes that have arrived,
//! never with a length that a header announces.

use bytes::{Buf, Bytes, BytesMut};

/// Longest inline command, and longest header line
const MAX_LINE: usize = 64 * 1024;
const MAX_ARGS: i64 = 1024 * 1024;
const MAX_ARG: i64 = 512 * 1024 * 1024;
const MAX_ARGS_BEFORE_LOGIN: i64 = 10;
const MAX_ARG_BEFORE_LOGIN: i64 = 16 * 1024;

/// What a request may contain at the moment
pub struct Limits {
    pub logged_in: bool,
    /// Bytes of a whole request as received
    pub max_request: usize,
}

/// Error text without "-ERR " in front. Bytes, because it can quote any byte of the client.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProtocolError(pub Bytes);

fn error(text: impl AsRef<[u8]>) -> ProtocolError {
    ProtocolError([b"Protocol error: ", text.as_ref()].concat().into())
}

/// Takes requests out of a buffer, also when they arrive in pieces
#[derive(Default)]
pub struct RequestParser {
    /// Complete arguments of the current request
    args: Vec<Bytes>,
    /// Arguments that are not complete yet
    missing: usize,
    /// The argument being received, and its length
    arg: Option<(Vec<u8>, usize)>,
    /// Bytes of the current request, up to the end of the last announced argument
    used: usize,
    /// The line at the start of the buffer does not end before this position
    scanned: usize,
}

impl RequestParser {
    pub fn new() -> Self {
        Self::default()
    }

    /// Takes one request out of `buf`; None = more data needed. Skips `*0`, `*-1` and empty lines.
    /// `buf` must keep what a call left in it, with new bytes added at the end.
    /// After an error the connection has to be closed.
    pub fn next(&mut self, buf: &mut BytesMut, limits: &Limits) -> Result<Option<Vec<Bytes>>, ProtocolError> {
        while self.missing == 0 {
            match buf.first() {
                None => return Ok(None),
                Some(b'*') => {
                    let Some(end) = self.header_end(buf, "too big mbulk count string")? else { return Ok(None) };
                    let count = integer(&buf[1..end])
                        .filter(|count| *count <= i32::MAX.into())
                        .ok_or_else(|| error("invalid multibulk length"))?;
                    if !limits.logged_in && count > MAX_ARGS_BEFORE_LOGIN {
                        return Err(error("unauthenticated multibulk length"));
                    }
                    if count > MAX_ARGS {
                        return Err(error("invalid multibulk length"));
                    }
                    self.take_line(buf, end + 2);
                    self.missing = count.max(0) as usize;
                    self.used = end + 2;
                }
                Some(_) => {
                    let Some(end) = self.line_end(buf, b'\n', "too big inline request")? else { return Ok(None) };
                    if end + 1 > limits.max_request {
                        return Err(error("request too large"));
                    }
                    let args = split_inline(&buf[..end]).ok_or_else(|| error("unbalanced quotes in request"))?;
                    self.take_line(buf, end + 1);
                    if !args.is_empty() {
                        return Ok(Some(args));
                    }
                }
            }
        }

        while self.missing > 0 {
            if self.arg.is_none() {
                let Some(end) = self.header_end(buf, "too big bulk count string")? else { return Ok(None) };
                if buf[0] != b'$' {
                    return Err(error([b"expected '$', got '", &buf[..1], b"'"].concat()));
                }
                let len = integer(&buf[1..end])
                    .filter(|len| (0..=MAX_ARG).contains(len))
                    .ok_or_else(|| error("invalid bulk length"))?;
                if !limits.logged_in && len > MAX_ARG_BEFORE_LOGIN {
                    return Err(error("unauthenticated bulk length"));
                }
                let used = self.used + end + 2 + len as usize + 2;
                if used > limits.max_request {
                    return Err(error("request too large"));
                }
                self.used = used;
                self.take_line(buf, end + 2);
                self.arg = Some((Vec::new(), len as usize));
            }
            let Some((arg, len)) = &mut self.arg else { unreachable!("set above") };
            // Copied, so that a small value kept in memory does not keep the whole input buffer.
            let part = buf.len().min(*len - arg.len());
            if arg.capacity() - arg.len() < part {
                // At most doubles what has arrived, and ends at exactly the announced length.
                arg.reserve_exact(part.max(arg.len()).min(*len - arg.len()));
            }
            arg.extend_from_slice(&buf[..part]);
            buf.advance(part);
            if arg.len() < *len || buf.len() < 2 {
                return Ok(None);
            }
            buf.advance(2); // As in Redis, not checked to be CR LF.
            self.args.push(std::mem::take(arg).into());
            self.arg = None;
            self.missing -= 1;
        }
        Ok(Some(std::mem::take(&mut self.args)))
    }

    /// Received bytes of the request that is not complete yet, without those still in the buffer
    pub fn held(&self) -> usize {
        if self.missing == 0 {
            return 0;
        }
        self.used - self.arg.as_ref().map_or(0, |(arg, len)| len - arg.len() + 2)
    }

    /// Position of the CR that ends the header at the start of `buf`, once the byte after it is there too.
    fn header_end(&mut self, buf: &[u8], too_long: &str) -> Result<Option<usize>, ProtocolError> {
        Ok(self.line_end(buf, b'\r', too_long)?.filter(|end| end + 2 <= buf.len()))
    }

    /// Position of the first `last` in `buf`. Whether a line is too long does not depend on how it was split.
    fn line_end(&mut self, buf: &[u8], last: u8, too_long: &str) -> Result<Option<usize>, ProtocolError> {
        // The LF of an inline command may follow a CR.
        let limit = MAX_LINE + usize::from(buf.get(MAX_LINE) == Some(&b'\r'));
        let seen = buf.len().min(limit + 1);
        match buf[self.scanned..seen].iter().position(|byte| *byte == last) {
            Some(found) => {
                self.scanned += found;
                Ok(Some(self.scanned))
            }
            None if seen > limit => Err(error(too_long)),
            None => {
                self.scanned = seen;
                Ok(None)
            }
        }
    }

    fn take_line(&mut self, buf: &mut BytesMut, len: usize) {
        buf.advance(len);
        self.scanned = 0;
    }
}

/// A number in a header, as strict as in Redis: no plus sign, no leading zeros, no "-0".
fn integer(text: &[u8]) -> Option<i64> {
    let digits = text.strip_prefix(b"-").unwrap_or(text);
    if text.starts_with(b"+") || (digits.starts_with(b"0") && text.len() > 1) {
        return None;
    }
    std::str::from_utf8(text).ok()?.parse().ok()
}

/// Splits an inline command with the quoting rules of `sdssplitargs`; None = unbalanced quotes.
pub fn split_inline(line: &[u8]) -> Option<Vec<Bytes>> {
    let space = |byte: u8| byte.is_ascii_whitespace() || byte == 0x0b;
    let mut args = Vec::new();
    let mut at = 0;
    loop {
        while line.get(at).is_some_and(|byte| space(*byte)) {
            at += 1;
        }
        if at == line.len() {
            return Some(args);
        }
        let mut arg = Vec::new();
        let mut quote = None;
        loop {
            match (quote, &line[at..]) {
                (None, []) => break,
                (None, [b' ' | b'\n' | b'\r' | b'\t', ..]) => break,
                (None, [start @ (b'"' | b'\''), ..]) => quote = Some(*start),
                (Some(_), []) => return None,
                (Some(end), [byte, rest @ ..]) if *byte == end => {
                    if rest.first().is_some_and(|next| !space(*next)) {
                        return None;
                    }
                    at += 1;
                    break;
                }
                (Some(b'"'), [b'\\', b'x', high, low, ..]) if high.is_ascii_hexdigit() && low.is_ascii_hexdigit() => {
                    let digit = |byte: u8| (byte as char).to_digit(16).unwrap_or(0) as u8;
                    arg.push(digit(*high) << 4 | digit(*low));
                    at += 3;
                }
                (Some(b'"'), [b'\\', escaped, ..]) => {
                    arg.push(match escaped {
                        b'n' => b'\n',
                        b'r' => b'\r',
                        b't' => b'\t',
                        b'b' => 0x08,
                        b'a' => 0x07,
                        other => *other,
                    });
                    at += 1;
                }
                (Some(b'\''), [b'\\', b'\'', ..]) => {
                    arg.push(b'\'');
                    at += 1;
                }
                (_, [byte, ..]) => arg.push(*byte),
            }
            at += 1;
        }
        args.push(arg.into());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn memory_grows_only_with_received_data() {
        let limits = Limits { logged_in: true, max_request: 1 << 30 };
        let mut parser = RequestParser::new();
        let mut buf = BytesMut::from(&b"*1048576\r\n$536870912\r\n"[..]);
        let mut received = 0;
        for _ in 0..100 {
            assert_eq!(parser.next(&mut buf, &limits), Ok(None));
            let (arg, _) = parser.arg.as_ref().unwrap();
            assert_eq!(arg.len(), received);
            assert!(arg.capacity() <= 2 * received, "{} for {received}", arg.capacity());
            assert_eq!(parser.args.capacity(), 0);
            buf.extend_from_slice(&[b'v'; 1000]);
            received += 1000;
        }
    }
    /// Whatever the split, the parser and the buffer together hold exactly what has arrived.
    #[test]
    fn held_counts_what_left_the_buffer() {
        let limits = Limits { logged_in: true, max_request: 1 << 20 };
        let request = b"*3\r\n$3\r\nSET\r\n$0\r\n\r\n$5\r\nvalue\r\n";
        let (mut parser, mut buf) = (RequestParser::new(), BytesMut::new());
        for (i, byte) in request.iter().enumerate() {
            buf.extend_from_slice(&[*byte]);
            let done = parser.next(&mut buf, &limits).unwrap().is_some();
            assert_eq!(done, i + 1 == request.len());
            assert_eq!(parser.held() + buf.len(), if done { 0 } else { i + 1 });
        }
        // The connection goes on reading after an error too, while it sends the last replies.
        let mut buf = BytesMut::from(&b"*1\r\n$2000000\r\n"[..]);
        parser.next(&mut buf, &limits).unwrap_err();
        assert_eq!(parser.held() + buf.len(), 14);
    }
}
