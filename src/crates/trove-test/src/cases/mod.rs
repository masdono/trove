//! The comparison cases, grouped like the commands

mod connection;
mod keys;
mod server;
mod strings;

use crate::case::Case;

/// Keys, values and arguments that must arrive unchanged
const BINARY: [&[u8]; 6] = [b"", b"\r\n", b"\0", b"\xff", b"a b", b"a\r\n\0\xffb"];

pub fn all() -> Vec<Case> {
    [connection::cases(), strings::cases(), keys::cases(), server::cases()].into_iter().flatten().collect()
}
