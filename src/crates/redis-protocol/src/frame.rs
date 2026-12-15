//! RESP frame types for Redis protocol

use bytes::Bytes;
use serde::{Deserialize, Serialize};
use smallvec::SmallVec;
use std::fmt;

/// RESP protocol version
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum RespVersion {
    /// RESP2 (Redis 2.0+)
    V2,
    /// RESP3 (Redis 6.0+)
    V3,
}

impl Default for RespVersion {
    fn default() -> Self {
        RespVersion::V2
    }
}

/// RESP frame types
#[derive(Debug, Clone, PartialEq)]
pub enum RespFrame {
    /// Simple string: +OK\r\n
    SimpleString(Bytes),
    /// Error: -Error message\r\n
    Error(Bytes),
    /// Integer: :1000\r\n
    Integer(i64),
    /// Bulk string: $6\r\nfoobar\r\n
    BulkString(Option<Bytes>),
    /// Array: *2\r\n$3\r\nfoo\r\n$3\r\nbar\r\n
    Array(Option<SmallVec<[Box<RespFrame>; 8]>>),
    /// Null (RESP3): _\r\n
    Null,
    /// Boolean (RESP3): #t\r\n or #f\r\n
    Boolean(bool),
    /// Double (RESP3): ,1.23\r\n
    Double(f64),
    /// Big number (RESP3): (3492890328409238509324850943850943825024385\r\n
    BigNumber(Bytes),
    /// Bulk error (RESP3): !21\r\nSYNTAX error\r\n
    BulkError(Bytes),
    /// Verbatim string (RESP3): =15\r\ntxt:Some string\r\n
    VerbatimString { format: Bytes, data: Bytes },
    /// Map (RESP3): %2\r\n+key1\r\n$5\r\nvalue1\r\n+key2\r\n$5\r\nvalue2\r\n
    Map(Option<SmallVec<[(Box<RespFrame>, Box<RespFrame>); 4]>>),
    /// Set (RESP3): ~2\r\n$3\r\nfoo\r\n$3\r\nbar\r\n
    Set(Option<SmallVec<[Box<RespFrame>; 4]>>),
    /// Push (RESP3): >2\r\n$7\r\nmessage\r\n$5\r\nhello\r\n
    Push(Option<SmallVec<[Box<RespFrame>; 4]>>),
    /// Attribute (RESP3): |2\r\n+key\r\n$5\r\nvalue\r\n
    Attribute(Option<SmallVec<[(Box<RespFrame>, Box<RespFrame>); 4]>>),
}

impl RespFrame {
    /// Create a simple string frame
    pub fn simple_string(s: impl Into<Bytes>) -> Self {
        RespFrame::SimpleString(s.into())
    }

    /// Create an error frame
    pub fn error(s: impl Into<Bytes>) -> Self {
        RespFrame::Error(s.into())
    }

    /// Create an integer frame
    pub fn integer(n: i64) -> Self {
        RespFrame::Integer(n)
    }

    /// Create a bulk string frame
    pub fn bulk_string(s: impl Into<Bytes>) -> Self {
        RespFrame::BulkString(Some(s.into()))
    }

    /// Create a null bulk string frame
    pub fn null_bulk_string() -> Self {
        RespFrame::BulkString(None)
    }

    /// Create an array frame
    pub fn array(items: impl IntoIterator<Item = RespFrame>) -> Self {
        RespFrame::Array(Some(items.into_iter().map(Box::new).collect()))
    }

    /// Create a null array frame
    pub fn null_array() -> Self {
        RespFrame::Array(None)
    }

    /// Create a boolean frame (RESP3)
    pub fn boolean(b: bool) -> Self {
        RespFrame::Boolean(b)
    }

    /// Create a double frame (RESP3)
    pub fn double(f: f64) -> Self {
        RespFrame::Double(f)
    }

    /// Create a map frame (RESP3)
    pub fn map(items: impl IntoIterator<Item = (RespFrame, RespFrame)>) -> Self {
        RespFrame::Map(Some(items.into_iter().map(|(k, v)| (Box::new(k), Box::new(v))).collect()))
    }

    /// Create a set frame (RESP3)
    pub fn set(items: impl IntoIterator<Item = RespFrame>) -> Self {
        RespFrame::Set(Some(items.into_iter().map(Box::new).collect()))
    }

    /// Create a push frame (RESP3)
    pub fn push(items: impl IntoIterator<Item = RespFrame>) -> Self {
        RespFrame::Push(Some(items.into_iter().map(Box::new).collect()))
    }

    /// Get the frame as a string for simple strings and bulk strings
    pub fn as_str(&self) -> Option<&str> {
        match self {
            RespFrame::SimpleString(b) | RespFrame::BulkString(Some(b)) => std::str::from_utf8(b).ok(),
            _ => None,
        }
    }

    /// Get the frame as bytes for bulk strings
    pub fn as_bytes(&self) -> Option<&[u8]> {
        match self {
            RespFrame::BulkString(Some(b)) => Some(b),
            _ => None,
        }
    }

    /// Get the frame as integer
    pub fn as_integer(&self) -> Option<i64> {
        match self {
            RespFrame::Integer(n) => Some(*n),
            _ => None,
        }
    }

    /// Check if frame is null
    pub fn is_null(&self) -> bool {
        matches!(self, RespFrame::Null | RespFrame::BulkString(None) | RespFrame::Array(None))
    }

    /// Get array length
    pub fn array_len(&self) -> Option<usize> {
        match self {
            RespFrame::Array(Some(arr)) => Some(arr.len()),
            RespFrame::Array(None) => Some(0),
            _ => None,
        }
    }

    /// Get array as slice
    pub fn as_array(&self) -> Option<&[Box<RespFrame>]> {
        match self {
            RespFrame::Array(Some(arr)) => Some(arr.as_slice()),
            RespFrame::Array(None) => Some(&[]),
            _ => None,
        }
    }

    /// Convert to owned array
    pub fn into_array(self) -> Option<SmallVec<[Box<RespFrame>; 8]>> {
        match self {
            RespFrame::Array(arr) => arr,
            _ => None,
        }
    }
}

impl fmt::Display for RespFrame {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            RespFrame::SimpleString(s) => write!(f, "+{}", String::from_utf8_lossy(s)),
            RespFrame::Error(s) => write!(f, "-{}", String::from_utf8_lossy(s)),
            RespFrame::Integer(n) => write!(f, ":{}", n),
            RespFrame::BulkString(Some(s)) => write!(f, "${}\r\n{}", s.len(), String::from_utf8_lossy(s)),
            RespFrame::BulkString(None) => write!(f, "$-1"),
            RespFrame::Array(Some(arr)) => {
                write!(f, "*{}", arr.len())?;
                for item in arr {
                    write!(f, "\r\n{}", item)?;
                }
                Ok(())
            }
            RespFrame::Array(None) => write!(f, "*-1"),
            RespFrame::Null => write!(f, "_"),
            RespFrame::Boolean(b) => write!(f, "#{}", if *b { 't' } else { 'f' }),
            RespFrame::Double(d) => write!(f, ",{}", d),
            RespFrame::BigNumber(s) => write!(f, "({}", String::from_utf8_lossy(s)),
            RespFrame::BulkError(s) => write!(f, "!{}\r\n{}", s.len(), String::from_utf8_lossy(s)),
            RespFrame::VerbatimString { format, data } => {
                write!(f, "={}\r\n{}:{}", format.len() + 1 + data.len(), String::from_utf8_lossy(format), String::from_utf8_lossy(data))
            }
            RespFrame::Map(Some(map)) => {
                write!(f, "%{}", map.len())?;
                for (k, v) in map {
                    write!(f, "\r\n{}\r\n{}", k, v)?;
                }
                Ok(())
            }
            RespFrame::Map(None) => write!(f, "%-1"),
            RespFrame::Set(Some(set)) => {
                write!(f, "~{}", set.len())?;
                for item in set {
                    write!(f, "\r\n{}", item)?;
                }
                Ok(())
            }
            RespFrame::Set(None) => write!(f, "~-1"),
            RespFrame::Push(Some(push)) => {
                write!(f, ">{}", push.len())?;
                for item in push {
                    write!(f, "\r\n{}", item)?;
                }
                Ok(())
            }
            RespFrame::Push(None) => write!(f, ">-1"),
            RespFrame::Attribute(Some(attr)) => {
                write!(f, "|{}", attr.len())?;
                for (k, v) in attr {
                    write!(f, "\r\n{}\r\n{}", k, v)?;
                }
                Ok(())
            }
            RespFrame::Attribute(None) => write!(f, "|-1"),
        }
    }
}

/// Convert from common types to RespFrame
impl From<&str> for RespFrame {
    fn from(s: &str) -> Self {
        RespFrame::SimpleString(Bytes::copy_from_slice(s.as_bytes()))
    }
}

impl From<String> for RespFrame {
    fn from(s: String) -> Self {
        RespFrame::SimpleString(Bytes::from(s))
    }
}

impl From<Bytes> for RespFrame {
    fn from(b: Bytes) -> Self {
        RespFrame::BulkString(Some(b))
    }
}

impl From<Vec<u8>> for RespFrame {
    fn from(v: Vec<u8>) -> Self {
        RespFrame::BulkString(Some(Bytes::from(v)))
    }
}

impl From<i64> for RespFrame {
    fn from(n: i64) -> Self {
        RespFrame::Integer(n)
    }
}

impl From<bool> for RespFrame {
    fn from(b: bool) -> Self {
        RespFrame::Boolean(b)
    }
}

impl<T> From<Option<T>> for RespFrame
where
    T: Into<RespFrame>,
{
    fn from(opt: Option<T>) -> Self {
        opt.map(Into::into).unwrap_or(RespFrame::Null)
    }
}

impl<T> From<Vec<T>> for RespFrame
where
    T: Into<RespFrame>,
{
    fn from(v: Vec<T>) -> Self {
        RespFrame::Array(Some(v.into_iter().map(Into::into).map(Box::new).collect()))
    }
}

impl<K, V> From<Vec<(K, V)>> for RespFrame
where
    K: Into<RespFrame>,
    V: Into<RespFrame>,
{
    fn from(v: Vec<(K, V)>) -> Self {
        RespFrame::Map(Some(v.into_iter().map(|(k, v)| (Box::new(k.into()), Box::new(v.into()))).collect()))
    }
}