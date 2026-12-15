//! Trove value types and encodings

use bytes::{Buf, BufMut, Bytes, BytesMut};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use thiserror::Error;

/// Trove value types
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[repr(u8)]
pub enum ValueType {
    String = 0,
    List = 1,
    Set = 2,
    SortedSet = 3,
    Hash = 4,
    Stream = 5,
    Module = 6,
}

impl ValueType {
    pub fn as_str(&self) -> &'static str {
        match self {
            ValueType::String => "string",
            ValueType::List => "list",
            ValueType::Set => "set",
            ValueType::SortedSet => "zset",
            ValueType::Hash => "hash",
            ValueType::Stream => "stream",
            ValueType::Module => "module",
        }
    }

    pub fn from_str(s: &str) -> Option<Self> {
        match s.to_lowercase().as_str() {
            "string" => Some(ValueType::String),
            "list" => Some(ValueType::List),
            "set" => Some(ValueType::Set),
            "zset" | "sortedset" => Some(ValueType::SortedSet),
            "hash" => Some(ValueType::Hash),
            "stream" => Some(ValueType::Stream),
            _ => None,
        }
    }
}

/// Internal encoding for values
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[repr(u8)]
pub enum Encoding {
    Raw = 0,        // Raw string
    Int = 1,        // Integer encoded as string
    Embstr = 2,     // Embedded string (<= 44 bytes)
    Quicklist = 3,  // Quicklist for lists
    Hashtable = 4,  // Hash table for sets/hashes
    Zipmap = 5,     // Zipmap (deprecated)
    Ziplist = 6,    // Ziplist (deprecated)
    Intset = 7,     // Integer set
    Skiplist = 8,   // Skiplist for sorted sets
    Stream = 9,     // Stream encoding
}

impl Encoding {
    pub fn as_str(&self) -> &'static str {
        match self {
            Encoding::Raw => "raw",
            Encoding::Int => "int",
            Encoding::Embstr => "embstr",
            Encoding::Quicklist => "quicklist",
            Encoding::Hashtable => "hashtable",
            Encoding::Zipmap => "zipmap",
            Encoding::Ziplist => "ziplist",
            Encoding::Intset => "intset",
            Encoding::Skiplist => "skiplist",
            Encoding::Stream => "stream",
        }
    }
}

/// Trove value with type and encoding
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum TroveValue {
    String(Bytes),
    Integer(i64),
    List(Vec<Bytes>),
    Set(Vec<Bytes>),
    SortedSet(Vec<ScoredValue>),
    Hash(Vec<(Bytes, Bytes)>),
    Stream(StreamData),
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ScoredValue {
    pub score: f64,
    pub member: Bytes,
}

impl ScoredValue {
    pub fn new(score: f64, member: Bytes) -> Self {
        Self { score, member }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StreamData {
    pub entries: Vec<StreamEntry>,
    pub max_deleted_entry_id: Option<StreamId>,
    pub consumer_groups: HashMap<Bytes, ConsumerGroup>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StreamEntry {
    pub id: StreamId,
    pub fields: Vec<(Bytes, Bytes)>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct StreamId {
    pub ms: u64,
    pub seq: u64,
}

impl StreamId {
    pub fn new(ms: u64, seq: u64) -> Self {
        Self { ms, seq }
    }

    pub fn max() -> Self {
        Self { ms: u64::MAX, seq: u64::MAX }
    }

    pub fn min() -> Self {
        Self { ms: 0, seq: 0 }
    }
}

impl std::fmt::Display for StreamId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}-{}", self.ms, self.seq)
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ConsumerGroup {
    pub name: Bytes,
    pub consumers: HashMap<Bytes, Consumer>,
    pub pending: HashMap<StreamId, PendingEntry>,
    pub last_delivered_id: StreamId,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Consumer {
    pub name: Bytes,
    pub idle_time: u64,
    pub seen_time: u64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PendingEntry {
    pub delivery_count: u32,
    pub delivery_time: u64,
    pub consumer: Bytes,
}

impl TroveValue {
    /// Get the value type
    pub fn value_type(&self) -> ValueType {
        match self {
            TroveValue::String(_) => ValueType::String,
            TroveValue::Integer(_) => ValueType::String, // Integers are stored as strings
            TroveValue::List(_) => ValueType::List,
            TroveValue::Set(_) => ValueType::Set,
            TroveValue::SortedSet(_) => ValueType::SortedSet,
            TroveValue::Hash(_) => ValueType::Hash,
            TroveValue::Stream(_) => ValueType::Stream,
        }
    }

    /// Get the encoding
    pub fn encoding(&self) -> Encoding {
        match self {
            TroveValue::String(s) if s.len() <= 44 => Encoding::Embstr,
            TroveValue::String(_) => Encoding::Raw,
            TroveValue::Integer(_) => Encoding::Int,
            TroveValue::List(_) => Encoding::Quicklist,
            TroveValue::Set(_) => Encoding::Hashtable,
            TroveValue::SortedSet(_) => Encoding::Skiplist,
            TroveValue::Hash(_) => Encoding::Hashtable,
            TroveValue::Stream(_) => Encoding::Stream,
        }
    }

    /// Get approximate memory usage
    pub fn memory_usage(&self) -> usize {
        match self {
            TroveValue::String(s) => s.len() + 32, // overhead
            TroveValue::Integer(_) => 8 + 32,
            TroveValue::List(items) => items.iter().map(|s| s.len() + 16).sum::<usize>() + 64,
            TroveValue::Set(items) => items.iter().map(|s| s.len() + 16).sum::<usize>() + 64,
            TroveValue::SortedSet(items) => items.iter().map(|s| s.member.len() + 24).sum::<usize>() + 64,
            TroveValue::Hash(items) => items.iter().map(|(k, v)| k.len() + v.len() + 32).sum::<usize>() + 64,
            TroveValue::Stream(data) => {
                let entries_size = data.entries.iter()
                    .map(|e| e.fields.iter().map(|(k, v)| k.len() + v.len() + 16).sum::<usize>() + 32)
                    .sum::<usize>();
                entries_size + 128
            }
        }
    }

    /// Copy into allocations of its own, so a small value does not keep the network
    /// buffer or journal segment it was read from alive
    pub fn detached(&self) -> Self {
        let own = |b: &Bytes| Bytes::copy_from_slice(b);
        match self {
            TroveValue::String(s) => TroveValue::String(own(s)),
            TroveValue::List(items) => TroveValue::List(items.iter().map(own).collect()),
            TroveValue::Set(items) => TroveValue::Set(items.iter().map(own).collect()),
            TroveValue::SortedSet(items) => {
                TroveValue::SortedSet(items.iter().map(|i| ScoredValue::new(i.score, own(&i.member))).collect())
            }
            TroveValue::Hash(items) => TroveValue::Hash(items.iter().map(|(k, v)| (own(k), own(v))).collect()),
            TroveValue::Stream(data) => {
                let mut data = data.clone();
                for entry in &mut data.entries {
                    entry.fields = entry.fields.iter().map(|(k, v)| (own(k), own(v))).collect();
                }
                TroveValue::Stream(data)
            }
            TroveValue::Integer(_) => self.clone(),
        }
    }

    /// A string value; an Integer only if the text prints back identically ("007", "+5" and "-0" stay text)
    pub fn text(data: Bytes) -> Self {
        match std::str::from_utf8(&data).ok().and_then(|s| s.parse::<i64>().ok()) {
            Some(i) if i.to_string().as_bytes() == &data[..] => TroveValue::Integer(i),
            _ => TroveValue::String(data),
        }
    }

    /// The bytes of a string value, whichever way it is held
    pub fn as_text(&self) -> Option<Bytes> {
        match self {
            TroveValue::String(s) => Some(s.clone()),
            TroveValue::Integer(i) => Some(Bytes::from(i.to_string())),
            _ => None,
        }
    }

    /// Get length for collections (for a string, its length in bytes)
    pub fn len(&self) -> usize {
        match self {
            TroveValue::String(s) => s.len(),
            TroveValue::List(items) => items.len(),
            TroveValue::Set(items) => items.len(),
            TroveValue::SortedSet(items) => items.len(),
            TroveValue::Hash(items) => items.len(),
            TroveValue::Stream(data) => data.entries.len(),
            TroveValue::Integer(i) => i.to_string().len(),
        }
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Encode value to bytes for storage
    pub fn encode(&self) -> Result<Bytes, ValueError> {
        let mut buf = BytesMut::new();
        buf.put_u8(self.value_type() as u8);

        match self {
            TroveValue::String(s) => {
                buf.put_u32(s.len() as u32);
                buf.put_slice(s);
            }
            TroveValue::Integer(i) => {
                let s = i.to_string();
                buf.put_u32(s.len() as u32);
                buf.put_slice(s.as_bytes());
            }
            TroveValue::List(items) => {
                buf.put_u32(items.len() as u32);
                for item in items {
                    buf.put_u32(item.len() as u32);
                    buf.put_slice(item);
                }
            }
            TroveValue::Set(items) => {
                buf.put_u32(items.len() as u32);
                for item in items {
                    buf.put_u32(item.len() as u32);
                    buf.put_slice(item);
                }
            }
            TroveValue::SortedSet(items) => {
                buf.put_u32(items.len() as u32);
                for item in items {
                    buf.put_f64(item.score);
                    buf.put_u32(item.member.len() as u32);
                    buf.put_slice(&item.member);
                }
            }
            TroveValue::Hash(items) => {
                buf.put_u32(items.len() as u32);
                for (k, v) in items {
                    buf.put_u32(k.len() as u32);
                    buf.put_slice(k);
                    buf.put_u32(v.len() as u32);
                    buf.put_slice(v);
                }
            }
            TroveValue::Stream(data) => {
                // Refuse what a restart would lose; needed once stream commands exist (F013).
                if !data.consumer_groups.is_empty() || data.max_deleted_entry_id.is_some() {
                    return Err(ValueError::UnsupportedType("stream with consumer groups or deletions"));
                }
                buf.put_u32(data.entries.len() as u32);
                for entry in &data.entries {
                    buf.put_u64(entry.id.ms);
                    buf.put_u64(entry.id.seq);
                    buf.put_u32(entry.fields.len() as u32);
                    for (k, v) in &entry.fields {
                        buf.put_u32(k.len() as u32);
                        buf.put_slice(k);
                        buf.put_u32(v.len() as u32);
                        buf.put_slice(v);
                    }
                }
            }
        }

        Ok(buf.freeze())
    }

    /// Decode value from bytes
    pub fn decode(mut buf: Bytes) -> Result<Self, ValueError> {
        if buf.is_empty() {
            return Err(ValueError::EmptyBuffer);
        }

        let value_type = ValueType::from_byte(buf.get_u8()).ok_or(ValueError::InvalidEncoding)?;

        match value_type {
            ValueType::String => {
                if buf.remaining() < 4 {
                    return Err(ValueError::TruncatedData);
                }
                let len = buf.get_u32() as usize;
                if buf.remaining() < len {
                    return Err(ValueError::TruncatedData);
                }
                let data = buf.copy_to_bytes(len);
                Ok(TroveValue::text(data))
            }
            ValueType::List => {
                if buf.remaining() < 4 {
                    return Err(ValueError::TruncatedData);
                }
                let count = buf.get_u32() as usize;
                let mut items = Vec::new();
                for _ in 0..count {
                    if buf.remaining() < 4 {
                        return Err(ValueError::TruncatedData);
                    }
                    let len = buf.get_u32() as usize;
                    if buf.remaining() < len {
                        return Err(ValueError::TruncatedData);
                    }
                    items.push(buf.copy_to_bytes(len));
                }
                Ok(TroveValue::List(items))
            }
            ValueType::Set => {
                if buf.remaining() < 4 {
                    return Err(ValueError::TruncatedData);
                }
                let count = buf.get_u32() as usize;
                let mut items = Vec::new();
                for _ in 0..count {
                    if buf.remaining() < 4 {
                        return Err(ValueError::TruncatedData);
                    }
                    let len = buf.get_u32() as usize;
                    if buf.remaining() < len {
                        return Err(ValueError::TruncatedData);
                    }
                    items.push(buf.copy_to_bytes(len));
                }
                Ok(TroveValue::Set(items))
            }
            ValueType::SortedSet => {
                if buf.remaining() < 4 {
                    return Err(ValueError::TruncatedData);
                }
                let count = buf.get_u32() as usize;
                let mut items = Vec::new();
                for _ in 0..count {
                    if buf.remaining() < 12 {
                        return Err(ValueError::TruncatedData);
                    }
                    let score = buf.get_f64();
                    let len = buf.get_u32() as usize;
                    if buf.remaining() < len {
                        return Err(ValueError::TruncatedData);
                    }
                    let member = buf.copy_to_bytes(len);
                    items.push(ScoredValue::new(score, member));
                }
                Ok(TroveValue::SortedSet(items))
            }
            ValueType::Hash => {
                if buf.remaining() < 4 {
                    return Err(ValueError::TruncatedData);
                }
                let count = buf.get_u32() as usize;
                let mut items = Vec::new();
                for _ in 0..count {
                    if buf.remaining() < 4 {
                        return Err(ValueError::TruncatedData);
                    }
                    let klen = buf.get_u32() as usize;
                    if buf.remaining() < klen {
                        return Err(ValueError::TruncatedData);
                    }
                    let key = buf.copy_to_bytes(klen);
                    if buf.remaining() < 4 {
                        return Err(ValueError::TruncatedData);
                    }
                    let vlen = buf.get_u32() as usize;
                    if buf.remaining() < vlen {
                        return Err(ValueError::TruncatedData);
                    }
                    let value = buf.copy_to_bytes(vlen);
                    items.push((key, value));
                }
                Ok(TroveValue::Hash(items.to_vec()))
            }
            ValueType::Stream => {
                if buf.remaining() < 4 {
                    return Err(ValueError::TruncatedData);
                }
                let count = buf.get_u32() as usize;
                let mut entries = Vec::new();
                for _ in 0..count {
                    if buf.remaining() < 16 {
                        return Err(ValueError::TruncatedData);
                    }
                    let ms = buf.get_u64();
                    let seq = buf.get_u64();
                    let id = StreamId::new(ms, seq);
                    if buf.remaining() < 4 {
                        return Err(ValueError::TruncatedData);
                    }
                    let field_count = buf.get_u32() as usize;
                    let mut fields = Vec::new();
                    for _ in 0..field_count {
                        if buf.remaining() < 4 {
                            return Err(ValueError::TruncatedData);
                        }
                        let klen = buf.get_u32() as usize;
                        if buf.remaining() < klen {
                            return Err(ValueError::TruncatedData);
                        }
                        let key = buf.copy_to_bytes(klen);
                        if buf.remaining() < 4 {
                            return Err(ValueError::TruncatedData);
                        }
                        let vlen = buf.get_u32() as usize;
                        if buf.remaining() < vlen {
                            return Err(ValueError::TruncatedData);
                        }
                        let value = buf.copy_to_bytes(vlen);
                        fields.push((key, value));
                    }
                    entries.push(StreamEntry { id, fields });
                }
                Ok(TroveValue::Stream(StreamData {
                    entries,
                    max_deleted_entry_id: None,
                    consumer_groups: HashMap::new(),
                }))
            }
            ValueType::Module => Err(ValueError::UnsupportedType("module")),
        }
    }

    /// Convert to string for display
    pub fn to_string(&self) -> String {
        match self {
            TroveValue::String(s) => String::from_utf8_lossy(s).to_string(),
            TroveValue::Integer(i) => i.to_string(),
            TroveValue::List(items) => format!("[{}]", items.iter()
                .map(|s| String::from_utf8_lossy(s).to_string())
                .collect::<Vec<_>>()
                .join(", ")),
            TroveValue::Set(items) => format!("{{{}}}", items.iter()
                .map(|s| String::from_utf8_lossy(s).to_string())
                .collect::<Vec<_>>()
                .join(", ")),
            TroveValue::SortedSet(items) => format!("{{{}}}", items.iter()
                .map(|s| format!("{} {}", s.score, String::from_utf8_lossy(&s.member)))
                .collect::<Vec<_>>()
                .join(", ")),
            TroveValue::Hash(items) => format!("{{{}}}", items.iter()
                .map(|(k, v)| format!("{} => {}", String::from_utf8_lossy(k), String::from_utf8_lossy(v)))
                .collect::<Vec<_>>()
                .join(", ")),
            TroveValue::Stream(data) => format!("Stream({} entries)", data.entries.len()),
        }
    }
}

/// Value errors
#[derive(Debug, Error)]
pub enum ValueError {
    #[error("Empty buffer")]
    EmptyBuffer,
    #[error("Truncated data")]
    TruncatedData,
    #[error("Unsupported type: {0}")]
    UnsupportedType(&'static str),
    #[error("Invalid encoding")]
    InvalidEncoding,
}

impl ValueType {
    fn from_byte(byte: u8) -> Option<Self> {
        Some(match byte {
            0 => ValueType::String,
            1 => ValueType::List,
            2 => ValueType::Set,
            3 => ValueType::SortedSet,
            4 => ValueType::Hash,
            5 => ValueType::Stream,
            6 => ValueType::Module,
            _ => return None,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_string_value() {
        let val = TroveValue::String(Bytes::from("hello"));
        assert_eq!(val.value_type(), ValueType::String);
        assert_eq!(val.encoding(), Encoding::Embstr);
        assert_eq!(val.to_string(), "hello");

        let encoded = val.encode().unwrap();
        let decoded = TroveValue::decode(encoded).unwrap();
        assert_eq!(val, decoded);
    }

    #[test]
    fn test_integer_value() {
        let val = TroveValue::Integer(42);
        assert_eq!(val.value_type(), ValueType::String);
        assert_eq!(val.encoding(), Encoding::Int);
        assert_eq!(val.to_string(), "42");

        let encoded = val.encode().unwrap();
        let decoded = TroveValue::decode(encoded).unwrap();
        assert_eq!(val, decoded);
    }

    #[test]
    fn text_is_an_integer_only_if_it_prints_back_identically() {
        for (text, len) in [("7", 1), ("-12", 3), ("007", 3), ("+5", 2), ("-0", 2)] {
            let v = TroveValue::text(Bytes::from(text));
            assert_eq!(matches!(v, TroveValue::Integer(_)), text == "7" || text == "-12");
            assert_eq!((v.len(), v.as_text().unwrap()), (len, Bytes::from(text)));
        }
    }

    #[test]
    fn test_list_value() {
        let val = TroveValue::List(vec![
            Bytes::from("a"),
            Bytes::from("b"),
            Bytes::from("c"),
        ]);
        assert_eq!(val.value_type(), ValueType::List);
        assert_eq!(val.len(), 3);

        let encoded = val.encode().unwrap();
        let decoded = TroveValue::decode(encoded).unwrap();
        assert_eq!(val, decoded);
    }

    #[test]
    fn test_hash_value() {
        let val = TroveValue::Hash(vec![
            (Bytes::from("field1"), Bytes::from("value1")),
            (Bytes::from("field2"), Bytes::from("value2")),
        ]);
        assert_eq!(val.value_type(), ValueType::Hash);
        assert_eq!(val.len(), 2);

        let encoded = val.encode().unwrap();
        let decoded = TroveValue::decode(encoded).unwrap();
        assert_eq!(val, decoded);
    }

    #[test]
    fn test_sorted_set_value() {
        let val = TroveValue::SortedSet(vec![
            ScoredValue::new(1.0, Bytes::from("one")),
            ScoredValue::new(2.0, Bytes::from("two")),
        ]);
        assert_eq!(val.value_type(), ValueType::SortedSet);
        assert_eq!(val.len(), 2);

        let encoded = val.encode().unwrap();
        let decoded = TroveValue::decode(encoded).unwrap();
        assert_eq!(val, decoded);
    }

    #[test]
    fn test_stream_value() {
        let val = TroveValue::Stream(StreamData {
            entries: vec![
                StreamEntry {
                    id: StreamId::new(1000, 1),
                    fields: vec![
                        (Bytes::from("field1"), Bytes::from("value1")),
                    ],
                },
            ],
            max_deleted_entry_id: None,
            consumer_groups: HashMap::new(),
        });
        assert_eq!(val.value_type(), ValueType::Stream);
        assert_eq!(val.len(), 1);

        let encoded = val.encode().unwrap();
        let decoded = TroveValue::decode(encoded).unwrap();
        assert_eq!(val, decoded);
    }

    #[test]
    fn test_stream_id_ordering() {
        let id1 = StreamId::new(1000, 1);
        let id2 = StreamId::new(1000, 2);
        let id3 = StreamId::new(1001, 0);

        assert!(id1 < id2);
        assert!(id2 < id3);
        assert!(id1 < id3);
    }
}