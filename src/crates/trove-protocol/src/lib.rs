//! Redis Protocol (RESP2/RESP3) codec implementation
//! Provides bounded incremental decoding and encoding for Redis wire protocol

pub mod codec;
pub mod frame;
pub mod reply;
pub mod request;
pub mod types;

pub use codec::{RespDecoder, RespEncoder, DecodeError, EncodeError};
pub use frame::{RespFrame, RespVersion};
pub use reply::{Reply, ReplyWriter};
pub use request::{Limits, ProtocolError, RequestParser};
/// So that users of [`RespDecoder`] need no tokio-util
pub use tokio_util::codec::Decoder;
pub use types::*;