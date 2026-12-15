//! RESP codec for encoding and decoding Redis protocol frames

use bytes::{Buf, BufMut, Bytes, BytesMut};
use smallvec::SmallVec;
use std::io;
use thiserror::Error;
use tokio_util::codec::{Decoder, Encoder};

use crate::frame::{RespFrame, RespVersion};

/// Maximum frame size (512 MB default, configurable)
pub const DEFAULT_MAX_FRAME_SIZE: usize = 512 * 1024 * 1024;
/// Maximum array depth for nested structures
pub const MAX_ARRAY_DEPTH: usize = 64;
/// Maximum number of elements in an array
pub const MAX_ARRAY_ELEMENTS: usize = 1024 * 1024;

/// Decoding errors
#[derive(Debug, Error)]
pub enum DecodeError {
    #[error("Incomplete frame")]
    Incomplete,
    #[error("Invalid frame format: {0}")]
    InvalidFormat(String),
    #[error("Frame too large: {0} bytes (max {1})")]
    FrameTooLarge(usize, usize),
    #[error("Array depth exceeded: {0} (max {1})")]
    ArrayDepthExceeded(usize, usize),
    #[error("Array elements exceeded: {0} (max {1})")]
    ArrayElementsExceeded(usize, usize),
    #[error("Invalid integer: {0}")]
    InvalidInteger(String),
    #[error("Invalid double: {0}")]
    InvalidDouble(String),
    #[error("UTF-8 error: {0}")]
    Utf8Error(#[from] std::str::Utf8Error),
    #[error("IO error: {0}")]
    IoError(#[from] io::Error),
}

/// Encoding errors
#[derive(Debug, Error)]
pub enum EncodeError {
    #[error("Frame too large to encode: {0} bytes")]
    FrameTooLarge(usize),
    #[error("Invalid frame type for encoding: {0}")]
    InvalidFrameType(String),
    #[error("IO error: {0}")]
    IoError(#[from] io::Error),
}

/// RESP decoder with bounded memory usage
pub struct RespDecoder {
    max_frame_size: usize,
    max_elements: usize,
    version: RespVersion,
    array_depth: usize,
    array_element_count: usize,
    scan: Scan,
}

/// How far an incomplete frame has been examined, so each read only looks at new bytes
#[derive(Default)]
struct Scan {
    /// Start of the first element that is not complete yet
    pos: usize,
    /// No CRLF for that element's first line before this position
    searched: usize,
    /// Elements still missing in each open container, outermost first
    open: Vec<usize>,
}

impl RespDecoder {
    /// Create a new decoder with default settings
    pub fn new() -> Self {
        Self::with_max_frame_size(DEFAULT_MAX_FRAME_SIZE)
    }

    /// Create a decoder for replies of a trusted server: their size is limited only by the memory for
    /// the data that arrives. Nesting stays limited.
    pub fn unlimited() -> Self {
        Self { max_elements: usize::MAX, ..Self::with_max_frame_size(usize::MAX) }
    }

    /// Create a new decoder with custom max frame size
    pub fn with_max_frame_size(max_frame_size: usize) -> Self {
        Self {
            max_frame_size,
            max_elements: MAX_ARRAY_ELEMENTS,
            version: RespVersion::V2,
            array_depth: 0,
            array_element_count: 0,
            scan: Scan::default(),
        }
    }

    /// Set the protocol version
    pub fn set_version(&mut self, version: RespVersion) {
        self.version = version;
    }

    /// Get the current protocol version
    pub fn version(&self) -> RespVersion {
        self.version
    }

    /// Reset decoder state
    pub fn reset(&mut self) {
        self.array_depth = 0;
        self.array_element_count = 0;
        self.scan = Scan::default();
    }

    /// Find where the first frame in `buf` ends, without consuming anything.
    /// Returns None while bytes are missing, so a frame split across reads stays whole.
    /// Progress is kept in `self.scan`: the next call must pass the same bytes plus new ones.
    fn frame_end(&mut self, buf: &[u8]) -> Result<Option<usize>, DecodeError> {
        let scan = &mut self.scan;
        loop {
            let Some(&kind) = buf.get(scan.pos) else { return Ok(None) };
            if !b"+-:$*_#,(!=%~>|".contains(&kind) {
                return Err(DecodeError::InvalidFormat(format!("Unknown frame type: {}", kind as char)));
            }
            let start = scan.pos + 1;
            let from = start.max(scan.searched);
            let Some(found) = buf[from..].windows(2).position(|w| w == b"\r\n") else {
                // The last byte may be the '\r' of a split CRLF.
                scan.searched = from.max(buf.len() - 1);
                return Ok(None);
            };
            let line = &buf[start..from + found];
            let mut end = from + found + 2;
            let mut children = 0;

            if b"$!=*~>%|".contains(&kind) {
                let text = std::str::from_utf8(line)?;
                let invalid = || DecodeError::InvalidInteger(text.chars().take(32).collect());
                // No i64 is longer; padding with zeros would only cost time.
                if text.len() > 20 {
                    return Err(invalid());
                }
                let len: i64 = text.parse().map_err(|_| invalid())?;
                if len != -1 || b"!=".contains(&kind) {
                    let len = usize::try_from(len).map_err(|_| invalid())?;
                    if b"$!=".contains(&kind) {
                        if len > self.max_frame_size {
                            return Err(DecodeError::FrameTooLarge(len, self.max_frame_size));
                        }
                        end = len.checked_add(2).and_then(|len| end.checked_add(len)).ok_or_else(invalid)?;
                        if buf.len() < end {
                            return Ok(None);
                        }
                        if &buf[end - 2..end] != b"\r\n" {
                            return Err(DecodeError::InvalidFormat("Missing CRLF after bulk data".to_string()));
                        }
                    } else {
                        if scan.open.len() >= MAX_ARRAY_DEPTH {
                            return Err(DecodeError::ArrayDepthExceeded(scan.open.len(), MAX_ARRAY_DEPTH));
                        }
                        if len > self.max_elements {
                            return Err(DecodeError::ArrayElementsExceeded(len, self.max_elements));
                        }
                        children = if b"%|".contains(&kind) { len.checked_mul(2).ok_or_else(invalid)? } else { len };
                    }
                }
            }

            scan.pos = end;
            if children > 0 {
                scan.open.push(children);
                continue;
            }
            // This element is complete, and so is every container it was the last child of.
            while let Some(remaining) = scan.open.last_mut() {
                *remaining -= 1;
                if *remaining > 0 {
                    break;
                }
                scan.open.pop();
            }
            if scan.open.is_empty() {
                self.scan = Scan::default();
                return Ok(Some(end));
            }
        }
    }

    /// Decode a single frame from the buffer
    fn decode_frame(&mut self, buf: &mut BytesMut) -> Result<Option<RespFrame>, DecodeError> {
        if buf.is_empty() {
            return Ok(None);
        }

        // Check if we have at least the type byte and CRLF
        if buf.len() < 3 {
            return Ok(None);
        }

        let first_byte = buf[0];
        match first_byte {
            b'+' => self.decode_simple_string(buf),
            b'-' => self.decode_error(buf),
            b':' => self.decode_integer(buf),
            b'$' => self.decode_bulk_string(buf),
            b'*' => self.decode_array(buf),
            b'_' => self.decode_null(buf),
            b'#' => self.decode_boolean(buf),
            b',' => self.decode_double(buf),
            b'(' => self.decode_big_number(buf),
            b'!' => self.decode_bulk_error(buf),
            b'=' => self.decode_verbatim_string(buf),
            b'%' => self.decode_map(buf),
            b'~' => self.decode_set(buf),
            b'>' => self.decode_push(buf),
            b'|' => self.decode_attribute(buf),
            _ => Err(DecodeError::InvalidFormat(format!("Unknown frame type: {}", first_byte as char))),
        }
    }

    fn decode_simple_string(&mut self, buf: &mut BytesMut) -> Result<Option<RespFrame>, DecodeError> {
        self.decode_line(buf).map(|line| line.map(|s| RespFrame::SimpleString(s.into())))
    }

    fn decode_error(&mut self, buf: &mut BytesMut) -> Result<Option<RespFrame>, DecodeError> {
        self.decode_line(buf).map(|line| line.map(|s| RespFrame::Error(s.into())))
    }

    fn decode_integer(&mut self, buf: &mut BytesMut) -> Result<Option<RespFrame>, DecodeError> {
        self.decode_line(buf)?.map(|line| {
            let s = std::str::from_utf8(&line)?;
            let n = s.parse().map_err(|_| DecodeError::InvalidInteger(s.to_string()))?;
            Ok(RespFrame::Integer(n))
        }).transpose()
    }

    fn decode_bulk_string(&mut self, buf: &mut BytesMut) -> Result<Option<RespFrame>, DecodeError> {
        // Read length line
        let len_line = match self.decode_line(buf)? {
            Some(line) => line,
            None => return Ok(None),
        };

        let len_str = std::str::from_utf8(&len_line)?;
        let len: i64 = len_str.parse().map_err(|_| DecodeError::InvalidInteger(len_str.to_string()))?;

        if len == -1 {
            return Ok(Some(RespFrame::null_bulk_string()));
        }

        let len = len as usize;
        if len > self.max_frame_size {
            return Err(DecodeError::FrameTooLarge(len, self.max_frame_size));
        }

        // Check if we have enough data (length + CRLF)
        if buf.len() < len + 2 {
            return Ok(None);
        }

        let data = buf.split_to(len).freeze();
        // Consume CRLF
        if buf.len() < 2 || &buf[..2] != b"\r\n" {
            return Err(DecodeError::InvalidFormat("Missing CRLF after bulk string".to_string()));
        }
        buf.advance(2);

        Ok(Some(RespFrame::BulkString(Some(data))))
    }

    fn decode_array(&mut self, buf: &mut BytesMut) -> Result<Option<RespFrame>, DecodeError> {
        // Check array depth
        if self.array_depth >= MAX_ARRAY_DEPTH {
            return Err(DecodeError::ArrayDepthExceeded(self.array_depth, MAX_ARRAY_DEPTH));
        }

        // Read length line
        let len_line = match self.decode_line(buf)? {
            Some(line) => line,
            None => return Ok(None),
        };

        let len_str = std::str::from_utf8(&len_line)?;
        let len: i64 = len_str.parse().map_err(|_| DecodeError::InvalidInteger(len_str.to_string()))?;

        if len == -1 {
            return Ok(Some(RespFrame::null_array()));
        }

        let len = len as usize;
        if len > self.max_elements {
            return Err(DecodeError::ArrayElementsExceeded(len, self.max_elements));
        }

        self.array_depth += 1;
        self.array_element_count += len;

        let mut array = SmallVec::<[Box<RespFrame>; 8]>::with_capacity(len.min(8));
        for _ in 0..len {
            match self.decode_frame(buf)? {
                Some(frame) => array.push(Box::new(frame)),
                None => {
                    self.array_depth -= 1;
                    self.array_element_count -= len;
                    return Ok(None);
                }
            }
        }

        self.array_depth -= 1;
        self.array_element_count -= len;

        Ok(Some(RespFrame::Array(Some(array))))
    }

    fn decode_null(&mut self, buf: &mut BytesMut) -> Result<Option<RespFrame>, DecodeError> {
        if buf.len() < 3 || &buf[1..3] != b"\r\n" {
            return Ok(None);
        }
        buf.advance(3);
        Ok(Some(RespFrame::Null))
    }

    fn decode_boolean(&mut self, buf: &mut BytesMut) -> Result<Option<RespFrame>, DecodeError> {
        if buf.len() < 4 {
            return Ok(None);
        }
        let value = match buf[1] {
            b't' => true,
            b'f' => false,
            _ => return Err(DecodeError::InvalidFormat("Invalid boolean value".to_string())),
        };
        if &buf[2..4] != b"\r\n" {
            return Err(DecodeError::InvalidFormat("Missing CRLF after boolean".to_string()));
        }
        buf.advance(4);
        Ok(Some(RespFrame::Boolean(value)))
    }

    fn decode_double(&mut self, buf: &mut BytesMut) -> Result<Option<RespFrame>, DecodeError> {
        self.decode_line(buf)?.map(|line| {
            let s = std::str::from_utf8(&line)?;
            let special = match s {
                "inf" => f64::INFINITY,
                "-inf" => f64::NEG_INFINITY,
                "nan" => f64::NAN,
                _ => s.parse().map_err(|_| DecodeError::InvalidDouble(s.to_string()))?,
            };
            Ok(RespFrame::Double(special))
        }).transpose()
    }

    fn decode_big_number(&mut self, buf: &mut BytesMut) -> Result<Option<RespFrame>, DecodeError> {
        self.decode_line(buf).map(|line| line.map(|s| RespFrame::BigNumber(s.into())))
    }

    fn decode_bulk_error(&mut self, buf: &mut BytesMut) -> Result<Option<RespFrame>, DecodeError> {
        // Read length
        let len_line = match self.decode_line(buf)? {
            Some(line) => line,
            None => return Ok(None),
        };

        let len_str = std::str::from_utf8(&len_line)?;
        let len: usize = len_str.parse().map_err(|_| DecodeError::InvalidInteger(len_str.to_string()))?;

        if len > self.max_frame_size {
            return Err(DecodeError::FrameTooLarge(len, self.max_frame_size));
        }

        if buf.len() < len + 2 {
            return Ok(None);
        }

        let data = buf.split_to(len).freeze();
        if &buf[..2] != b"\r\n" {
            return Err(DecodeError::InvalidFormat("Missing CRLF after bulk error".to_string()));
        }
        buf.advance(2);

        Ok(Some(RespFrame::BulkError(data)))
    }

    fn decode_verbatim_string(&mut self, buf: &mut BytesMut) -> Result<Option<RespFrame>, DecodeError> {
        // Read length
        let len_line = match self.decode_line(buf)? {
            Some(line) => line,
            None => return Ok(None),
        };

        let len_str = std::str::from_utf8(&len_line)?;
        let len: usize = len_str.parse().map_err(|_| DecodeError::InvalidInteger(len_str.to_string()))?;

        if len > self.max_frame_size {
            return Err(DecodeError::FrameTooLarge(len, self.max_frame_size));
        }

        if buf.len() < len + 2 {
            return Ok(None);
        }

        // Format is first 4 bytes (e.g., "txt:"), rest is data
        if len < 4 {
            return Err(DecodeError::InvalidFormat("Verbatim string too short".to_string()));
        }

        let format = buf.split_to(3).freeze();
        if buf[0] != b':' {
            return Err(DecodeError::InvalidFormat("Missing ':' in verbatim string".to_string()));
        }
        buf.advance(1);
        let data_len = len - 4;
        let data = buf.split_to(data_len).freeze();

        if &buf[..2] != b"\r\n" {
            return Err(DecodeError::InvalidFormat("Missing CRLF after verbatim string".to_string()));
        }
        buf.advance(2);

        Ok(Some(RespFrame::VerbatimString { format, data }))
    }

    fn decode_map(&mut self, buf: &mut BytesMut) -> Result<Option<RespFrame>, DecodeError> {
        if self.array_depth >= MAX_ARRAY_DEPTH {
            return Err(DecodeError::ArrayDepthExceeded(self.array_depth, MAX_ARRAY_DEPTH));
        }

        let len_line = match self.decode_line(buf)? {
            Some(line) => line,
            None => return Ok(None),
        };

        let len_str = std::str::from_utf8(&len_line)?;
        let len: i64 = len_str.parse().map_err(|_| DecodeError::InvalidInteger(len_str.to_string()))?;

        if len == -1 {
            return Ok(Some(RespFrame::Map(None)));
        }

        let len = len as usize;
        if len > self.max_elements {
            return Err(DecodeError::ArrayElementsExceeded(len, self.max_elements));
        }

        self.array_depth += 1;
        self.array_element_count += len * 2; // key + value

        let mut map = SmallVec::<[(Box<RespFrame>, Box<RespFrame>); 4]>::with_capacity(len.min(4));
        for _ in 0..len {
            let key = match self.decode_frame(buf)? {
                Some(frame) => frame,
                None => {
                    self.array_depth -= 1;
                    self.array_element_count -= len * 2;
                    return Ok(None);
                }
            };
            let value = match self.decode_frame(buf)? {
                Some(frame) => frame,
                None => {
                    self.array_depth -= 1;
                    self.array_element_count -= len * 2;
                    return Ok(None);
                }
            };
            map.push((Box::new(key), Box::new(value)));
        }

        self.array_depth -= 1;
        self.array_element_count -= len * 2;

        Ok(Some(RespFrame::Map(Some(map))))
    }

    fn decode_set(&mut self, buf: &mut BytesMut) -> Result<Option<RespFrame>, DecodeError> {
        if self.array_depth >= MAX_ARRAY_DEPTH {
            return Err(DecodeError::ArrayDepthExceeded(self.array_depth, MAX_ARRAY_DEPTH));
        }

        let len_line = match self.decode_line(buf)? {
            Some(line) => line,
            None => return Ok(None),
        };

        let len_str = std::str::from_utf8(&len_line)?;
        let len: i64 = len_str.parse().map_err(|_| DecodeError::InvalidInteger(len_str.to_string()))?;

        if len == -1 {
            return Ok(Some(RespFrame::Set(None)));
        }

        let len = len as usize;
        if len > self.max_elements {
            return Err(DecodeError::ArrayElementsExceeded(len, self.max_elements));
        }

        self.array_depth += 1;
        self.array_element_count += len;

        let mut set = SmallVec::<[Box<RespFrame>; 4]>::with_capacity(len.min(4));
        for _ in 0..len {
            match self.decode_frame(buf)? {
                Some(frame) => set.push(Box::new(frame)),
                None => {
                    self.array_depth -= 1;
                    self.array_element_count -= len;
                    return Ok(None);
                }
            }
        }

        self.array_depth -= 1;
        self.array_element_count -= len;

        Ok(Some(RespFrame::Set(Some(set))))
    }

    fn decode_push(&mut self, buf: &mut BytesMut) -> Result<Option<RespFrame>, DecodeError> {
        if self.array_depth >= MAX_ARRAY_DEPTH {
            return Err(DecodeError::ArrayDepthExceeded(self.array_depth, MAX_ARRAY_DEPTH));
        }

        let len_line = match self.decode_line(buf)? {
            Some(line) => line,
            None => return Ok(None),
        };

        let len_str = std::str::from_utf8(&len_line)?;
        let len: i64 = len_str.parse().map_err(|_| DecodeError::InvalidInteger(len_str.to_string()))?;

        if len == -1 {
            return Ok(Some(RespFrame::Push(None)));
        }

        let len = len as usize;
        if len > self.max_elements {
            return Err(DecodeError::ArrayElementsExceeded(len, self.max_elements));
        }

        self.array_depth += 1;
        self.array_element_count += len;

        let mut push = SmallVec::<[Box<RespFrame>; 4]>::with_capacity(len.min(4));
        for _ in 0..len {
            match self.decode_frame(buf)? {
                Some(frame) => push.push(Box::new(frame)),
                None => {
                    self.array_depth -= 1;
                    self.array_element_count -= len;
                    return Ok(None);
                }
            }
        }

        self.array_depth -= 1;
        self.array_element_count -= len;

        Ok(Some(RespFrame::Push(Some(push))))
    }

    fn decode_attribute(&mut self, buf: &mut BytesMut) -> Result<Option<RespFrame>, DecodeError> {
        if self.array_depth >= MAX_ARRAY_DEPTH {
            return Err(DecodeError::ArrayDepthExceeded(self.array_depth, MAX_ARRAY_DEPTH));
        }

        let len_line = match self.decode_line(buf)? {
            Some(line) => line,
            None => return Ok(None),
        };

        let len_str = std::str::from_utf8(&len_line)?;
        let len: i64 = len_str.parse().map_err(|_| DecodeError::InvalidInteger(len_str.to_string()))?;

        if len == -1 {
            return Ok(Some(RespFrame::Attribute(None)));
        }

        let len = len as usize;
        if len > self.max_elements {
            return Err(DecodeError::ArrayElementsExceeded(len, self.max_elements));
        }

        self.array_depth += 1;
        self.array_element_count += len * 2;

        let mut attr = SmallVec::<[(Box<RespFrame>, Box<RespFrame>); 4]>::with_capacity(len.min(4));
        for _ in 0..len {
            let key = match self.decode_frame(buf)? {
                Some(frame) => frame,
                None => {
                    self.array_depth -= 1;
                    self.array_element_count -= len * 2;
                    return Ok(None);
                }
            };
            let value = match self.decode_frame(buf)? {
                Some(frame) => frame,
                None => {
                    self.array_depth -= 1;
                    self.array_element_count -= len * 2;
                    return Ok(None);
                }
            };
            attr.push((Box::new(key), Box::new(value)));
        }

        self.array_depth -= 1;
        self.array_element_count -= len * 2;

        Ok(Some(RespFrame::Attribute(Some(attr))))
    }

    /// Decode a line ending with CRLF
    fn decode_line(&mut self, buf: &mut BytesMut) -> Result<Option<Bytes>, DecodeError> {
        if let Some(pos) = buf.windows(2).position(|w| w == b"\r\n") {
            let line = buf.split_to(pos).freeze();
            buf.advance(2); // Skip CRLF
            Ok(Some(line.slice(1..))) // Skip the type byte
        } else {
            Ok(None)
        }
    }
}

impl Default for RespDecoder {
    fn default() -> Self {
        Self::new()
    }
}

impl Decoder for RespDecoder {
    type Item = RespFrame;
    type Error = DecodeError;

    fn decode(&mut self, src: &mut BytesMut) -> Result<Option<Self::Item>, Self::Error> {
        let Some(end) = self.frame_end(src)? else {
            if src.len() > self.max_frame_size {
                return Err(DecodeError::FrameTooLarge(src.len(), self.max_frame_size));
            }
            return Ok(None);
        };
        if end > self.max_frame_size {
            return Err(DecodeError::FrameTooLarge(end, self.max_frame_size));
        }
        let mut frame = src.split_to(end);
        match self.decode_frame(&mut frame)? {
            Some(decoded) => Ok(Some(decoded)),
            None => Err(DecodeError::InvalidFormat("Malformed frame".to_string())),
        }
    }
}

/// RESP encoder
pub struct RespEncoder {
    version: RespVersion,
}

impl RespEncoder {
    /// Create a new encoder
    pub fn new() -> Self {
        Self { version: RespVersion::V2 }
    }

    /// Create a new encoder with specific version
    pub fn with_version(version: RespVersion) -> Self {
        Self { version }
    }

    /// Set the protocol version
    pub fn set_version(&mut self, version: RespVersion) {
        self.version = version;
    }

    /// Encode a frame to the buffer
    pub fn encode_frame(&self, frame: &RespFrame, buf: &mut BytesMut) -> Result<(), EncodeError> {
        match frame {
            RespFrame::SimpleString(s) => {
                buf.put_u8(b'+');
                buf.put_slice(s);
                buf.put_slice(b"\r\n");
            }
            RespFrame::Error(s) => {
                buf.put_u8(b'-');
                buf.put_slice(s);
                buf.put_slice(b"\r\n");
            }
            RespFrame::Integer(n) => {
                buf.put_u8(b':');
                buf.put_slice(n.to_string().as_bytes());
                buf.put_slice(b"\r\n");
            }
            RespFrame::BulkString(Some(s)) => {
                buf.put_u8(b'$');
                buf.put_slice(s.len().to_string().as_bytes());
                buf.put_slice(b"\r\n");
                buf.put_slice(s);
                buf.put_slice(b"\r\n");
            }
            RespFrame::BulkString(None) => {
                buf.put_slice(b"$-1\r\n");
            }
            RespFrame::Array(Some(arr)) => {
                buf.put_u8(b'*');
                buf.put_slice(arr.len().to_string().as_bytes());
                buf.put_slice(b"\r\n");
                for item in arr {
                    self.encode_frame(item, buf)?;
                }
            }
            RespFrame::Array(None) => {
                buf.put_slice(b"*-1\r\n");
            }
            RespFrame::Null => {
                buf.put_slice(b"_\r\n");
            }
            RespFrame::Boolean(b) => {
                buf.put_u8(b'#');
                buf.put_u8(if *b { b't' } else { b'f' });
                buf.put_slice(b"\r\n");
            }
            RespFrame::Double(f) => {
                buf.put_u8(b',');
                if f.is_infinite() {
                    if f.is_sign_positive() {
                        buf.put_slice(b"inf");
                    } else {
                        buf.put_slice(b"-inf");
                    }
                } else if f.is_nan() {
                    buf.put_slice(b"nan");
                } else {
                    buf.put_slice(f.to_string().as_bytes());
                }
                buf.put_slice(b"\r\n");
            }
            RespFrame::BigNumber(s) => {
                buf.put_u8(b'(');
                buf.put_slice(s);
                buf.put_slice(b"\r\n");
            }
            RespFrame::BulkError(s) => {
                buf.put_u8(b'!');
                buf.put_slice(s.len().to_string().as_bytes());
                buf.put_slice(b"\r\n");
                buf.put_slice(s);
                buf.put_slice(b"\r\n");
            }
            RespFrame::VerbatimString { format, data } => {
                buf.put_u8(b'=');
                buf.put_slice((format.len() + 1 + data.len()).to_string().as_bytes());
                buf.put_slice(b"\r\n");
                buf.put_slice(format);
                buf.put_u8(b':');
                buf.put_slice(data);
                buf.put_slice(b"\r\n");
            }
            RespFrame::Map(Some(map)) => {
                buf.put_u8(b'%');
                buf.put_slice(map.len().to_string().as_bytes());
                buf.put_slice(b"\r\n");
                for (k, v) in map {
                    self.encode_frame(k, buf)?;
                    self.encode_frame(v, buf)?;
                }
            }
            RespFrame::Map(None) => {
                buf.put_slice(b"%-1\r\n");
            }
            RespFrame::Set(Some(set)) => {
                buf.put_u8(b'~');
                buf.put_slice(set.len().to_string().as_bytes());
                buf.put_slice(b"\r\n");
                for item in set {
                    self.encode_frame(item, buf)?;
                }
            }
            RespFrame::Set(None) => {
                buf.put_slice(b"~-1\r\n");
            }
            RespFrame::Push(Some(push)) => {
                buf.put_u8(b'>');
                buf.put_slice(push.len().to_string().as_bytes());
                buf.put_slice(b"\r\n");
                for item in push {
                    self.encode_frame(item, buf)?;
                }
            }
            RespFrame::Push(None) => {
                buf.put_slice(b">-1\r\n");
            }
            RespFrame::Attribute(Some(attr)) => {
                buf.put_u8(b'|');
                buf.put_slice(attr.len().to_string().as_bytes());
                buf.put_slice(b"\r\n");
                for (k, v) in attr {
                    self.encode_frame(k, buf)?;
                    self.encode_frame(v, buf)?;
                }
            }
            RespFrame::Attribute(None) => {
                buf.put_slice(b"|-1\r\n");
            }
        }
        Ok(())
    }
}

impl Default for RespEncoder {
    fn default() -> Self {
        Self::new()
    }
}

impl Encoder<RespFrame> for RespEncoder {
    type Error = EncodeError;

    fn encode(&mut self, item: RespFrame, dst: &mut BytesMut) -> Result<(), Self::Error> {
        self.encode_frame(&item, dst)
    }
}

/// Helper functions for common Trove replies
pub mod reply {
    use super::*;
    use bytes::Bytes;

    pub fn ok() -> RespFrame {
        RespFrame::SimpleString(Bytes::from_static(b"OK"))
    }

    pub fn pong() -> RespFrame {
        RespFrame::SimpleString(Bytes::from_static(b"PONG"))
    }

    pub fn null() -> RespFrame {
        RespFrame::Null
    }

    pub fn null_bulk() -> RespFrame {
        RespFrame::null_bulk_string()
    }

    pub fn null_array() -> RespFrame {
        RespFrame::null_array()
    }

    pub fn integer(n: i64) -> RespFrame {
        RespFrame::Integer(n)
    }

    pub fn simple_string(s: impl Into<Bytes>) -> RespFrame {
        RespFrame::SimpleString(s.into())
    }

    pub fn bulk_string(s: impl Into<Bytes>) -> RespFrame {
        RespFrame::bulk_string(s)
    }

    pub fn error(s: impl Into<Bytes>) -> RespFrame {
        RespFrame::Error(s.into())
    }

    pub fn error_str(s: &str) -> RespFrame {
        RespFrame::Error(Bytes::from(s.to_string()))
    }

    pub fn array(items: impl IntoIterator<Item = RespFrame>) -> RespFrame {
        RespFrame::array(items)
    }

    pub fn map(items: impl IntoIterator<Item = (RespFrame, RespFrame)>) -> RespFrame {
        RespFrame::map(items)
    }

    pub fn boolean(b: bool) -> RespFrame {
        RespFrame::Boolean(b)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bytes::BytesMut;

    #[test]
    fn test_decode_simple_string() {
        let mut decoder = RespDecoder::new();
        let mut buf = BytesMut::from("+OK\r\n");
        let frame = decoder.decode(&mut buf).unwrap().unwrap();
        assert_eq!(frame, RespFrame::SimpleString(Bytes::from_static(b"OK")));
    }

    #[test]
    fn test_decode_error() {
        let mut decoder = RespDecoder::new();
        let mut buf = BytesMut::from("-ERR unknown command\r\n");
        let frame = decoder.decode(&mut buf).unwrap().unwrap();
        assert_eq!(frame, RespFrame::Error(Bytes::from_static(b"ERR unknown command")));
    }

    #[test]
    fn test_decode_integer() {
        let mut decoder = RespDecoder::new();
        let mut buf = BytesMut::from(":1000\r\n");
        let frame = decoder.decode(&mut buf).unwrap().unwrap();
        assert_eq!(frame, RespFrame::Integer(1000));
    }

    #[test]
    fn test_decode_bulk_string() {
        let mut decoder = RespDecoder::new();
        let mut buf = BytesMut::from("$6\r\nfoobar\r\n");
        let frame = decoder.decode(&mut buf).unwrap().unwrap();
        assert_eq!(frame, RespFrame::BulkString(Some(Bytes::from_static(b"foobar"))));
    }

    #[test]
    fn test_decode_null_bulk_string() {
        let mut decoder = RespDecoder::new();
        let mut buf = BytesMut::from("$-1\r\n");
        let frame = decoder.decode(&mut buf).unwrap().unwrap();
        assert_eq!(frame, RespFrame::BulkString(None));
    }

    #[test]
    fn test_decode_array() {
        let mut decoder = RespDecoder::new();
        let mut buf = BytesMut::from("*2\r\n$3\r\nfoo\r\n$3\r\nbar\r\n");
        let frame = decoder.decode(&mut buf).unwrap().unwrap();
        match frame {
            RespFrame::Array(Some(arr)) => {
                assert_eq!(arr.len(), 2);
                assert_eq!(arr[0], Box::new(RespFrame::BulkString(Some(Bytes::from_static(b"foo")))));
                assert_eq!(arr[1], Box::new(RespFrame::BulkString(Some(Bytes::from_static(b"bar")))));
            }
            _ => panic!("Expected array"),
        }
    }

    #[test]
    fn test_decode_null_array() {
        let mut decoder = RespDecoder::new();
        let mut buf = BytesMut::from("*-1\r\n");
        let frame = decoder.decode(&mut buf).unwrap().unwrap();
        assert_eq!(frame, RespFrame::Array(None));
    }

    #[test]
    fn test_decode_resp3_types() {
        let mut decoder = RespDecoder::new();
        decoder.set_version(RespVersion::V3);

        // Boolean
        let mut buf = BytesMut::from("#t\r\n");
        let frame = decoder.decode(&mut buf).unwrap().unwrap();
        assert_eq!(frame, RespFrame::Boolean(true));

        // Double
        buf = BytesMut::from(",1.23\r\n");
        let frame = decoder.decode(&mut buf).unwrap().unwrap();
        assert_eq!(frame, RespFrame::Double(1.23));

        // Null
        buf = BytesMut::from("_\r\n");
        let frame = decoder.decode(&mut buf).unwrap().unwrap();
        assert_eq!(frame, RespFrame::Null);
    }

    #[test]
    fn test_encode_simple_string() {
        let mut encoder = RespEncoder::new();
        let mut buf = BytesMut::new();
        encoder.encode(RespFrame::SimpleString(Bytes::from_static(b"OK")), &mut buf).unwrap();
        assert_eq!(&buf[..], b"+OK\r\n");
    }

    #[test]
    fn test_encode_bulk_string() {
        let mut encoder = RespEncoder::new();
        let mut buf = BytesMut::new();
        encoder.encode(RespFrame::BulkString(Some(Bytes::from_static(b"foobar"))), &mut buf).unwrap();
        assert_eq!(&buf[..], b"$6\r\nfoobar\r\n");
    }

    #[test]
    fn test_encode_array() {
        let mut encoder = RespEncoder::new();
        let mut buf = BytesMut::new();
        let frame = RespFrame::Array(Some(smallvec::smallvec![
            Box::new(RespFrame::BulkString(Some(Bytes::from_static(b"foo")))),
            Box::new(RespFrame::BulkString(Some(Bytes::from_static(b"bar")))),
        ]));
        encoder.encode(frame, &mut buf).unwrap();
        assert_eq!(&buf[..], b"*2\r\n$3\r\nfoo\r\n$3\r\nbar\r\n");
    }

    #[test]
    fn test_roundtrip() {
        let mut encoder = RespEncoder::new();
        let mut decoder = RespDecoder::new();

        let original = RespFrame::Array(Some(smallvec::smallvec![
            Box::new(RespFrame::SimpleString(Bytes::from_static(b"SET"))),
            Box::new(RespFrame::BulkString(Some(Bytes::from_static(b"key")))),
            Box::new(RespFrame::BulkString(Some(Bytes::from_static(b"value")))),
        ]));

        let mut buf = BytesMut::new();
        encoder.encode(original.clone(), &mut buf).unwrap();

        let decoded = decoder.decode(&mut buf).unwrap().unwrap();
        assert_eq!(original, decoded);
    }

    #[test]
    fn test_incomplete_frame() {
        let mut decoder = RespDecoder::new();
        let mut buf = BytesMut::from("+OK");
        let result = decoder.decode(&mut buf).unwrap();
        assert!(result.is_none());
    }

    #[test]
    fn test_oversized_frame_rejected() {
        let mut decoder = RespDecoder::with_max_frame_size(100);
        let mut buf = BytesMut::from("$200\r\n");
        buf.extend(vec![b'x'; 200]);
        buf.extend(b"\r\n");
        let result = decoder.decode(&mut buf);
        assert!(matches!(result, Err(DecodeError::FrameTooLarge(_, _))));
    }
}