//! HELLO and AUTH command handling for RESP3 handshake

use crate::frame::{RespFrame, RespVersion};
use crate::types::{Command, CommandArg};
use bytes::Bytes;
use serde::{Deserialize, Serialize};
use smallvec::SmallVec;
use std::collections::HashMap;

/// HELLO command request (RESP3 handshake)
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct HelloRequest {
    /// Protocol version requested (2 or 3)
    pub version: u8,
    /// Client name
    pub client_name: Option<String>,
    /// Authentication credentials
    pub auth: Option<AuthCredentials>,
    /// Requested capabilities
    pub capabilities: Vec<String>,
}

impl HelloRequest {
    /// Parse HELLO command from frame array
    pub fn parse(frame: &RespFrame) -> Option<Self> {
        let array = frame.as_array()?;
        if array.is_empty() {
            return None;
        }

        // First element should be "HELLO"
        let first = array[0].as_str()?.to_uppercase();
        if first != "HELLO" {
            return None;
        }

        let mut version = 2;
        let mut client_name = None;
        let mut auth = None;
        let mut capabilities = Vec::new();

        let mut i = 1;
        while i < array.len() {
            let arg = array[i].as_str()?.to_uppercase();
            match arg.as_str() {
                "2" | "3" => {
                    version = arg.parse().ok()?;
                }
                "AUTH" => {
                    if i + 2 < array.len() {
                        let username = array[i + 1].as_str()?.to_string();
                        let password = array[i + 2].as_str()?.to_string();
                        auth = Some(AuthCredentials { username, password });
                        i += 2;
                    }
                }
                "SETNAME" => {
                    if i + 1 < array.len() {
                        client_name = Some(array[i + 1].as_str()?.to_string());
                        i += 1;
                    }
                }
                cap => {
                    capabilities.push(cap.to_string());
                }
            }
            i += 1;
        }

        Some(Self {
            version,
            client_name,
            auth,
            capabilities,
        })
    }

    /// Convert to RESP frame for sending
    pub fn to_frame(&self) -> RespFrame {
        let mut args: SmallVec<[Box<RespFrame>; 8]> = SmallVec::new();
        args.push(Box::new(RespFrame::BulkString(Some(Bytes::from_static(b"HELLO")))));
        args.push(Box::new(RespFrame::BulkString(Some(Bytes::from(self.version.to_string())))));

        if let Some(ref name) = self.client_name {
            args.push(Box::new(RespFrame::BulkString(Some(Bytes::from_static(b"SETNAME")))));
            args.push(Box::new(RespFrame::BulkString(Some(Bytes::from(name.clone())))));
        }

        if let Some(ref auth) = self.auth {
            args.push(Box::new(RespFrame::BulkString(Some(Bytes::from_static(b"AUTH")))));
            args.push(Box::new(RespFrame::BulkString(Some(Bytes::from(auth.username.clone())))));
            args.push(Box::new(RespFrame::BulkString(Some(Bytes::from(auth.password.clone())))));
        }

        for cap in &self.capabilities {
            args.push(Box::new(RespFrame::BulkString(Some(Bytes::from(cap.clone())))));
        }

        RespFrame::Array(Some(args))
    }
}

/// Authentication credentials
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AuthCredentials {
    pub username: String,
    pub password: String,
}

/// HELLO command response
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct HelloResponse {
    /// Server version
    pub version: String,
    /// Protocol version negotiated
    pub proto: u8,
    /// Server ID
    pub id: u64,
    /// Server mode (standalone, sentinel, cluster)
    pub mode: String,
    /// Role (master, replica)
    pub role: String,
    /// Assigned client ID
    pub client_id: u64,
    /// Client name
    pub client_name: Option<String>,
    /// Supported features
    pub features: Vec<String>,
}

impl HelloResponse {
    /// Create a new hello response
    pub fn new(client_id: u64, proto_version: u8) -> Self {
        Self {
            version: "7.2.0".to_string(),
            proto: proto_version,
            id: 1,
            mode: "standalone".to_string(),
            role: "master".to_string(),
            client_id,
            client_name: None,
            features: vec!["lua".to_string(), "streams".to_string(), "functions".to_string()],
        }
    }

    /// Convert to RESP3 map response
    pub fn to_resp3_map(&self) -> RespFrame {
        let mut map: SmallVec<[(Box<RespFrame>, Box<RespFrame>); 4]> = SmallVec::new();
        map.push((Box::new(RespFrame::SimpleString(Bytes::from_static(b"server"))), Box::new(RespFrame::SimpleString(Bytes::from_static(b"redis")))));
        map.push((Box::new(RespFrame::SimpleString(Bytes::from_static(b"version"))), Box::new(RespFrame::SimpleString(Bytes::from(self.version.clone())))));
        map.push((Box::new(RespFrame::SimpleString(Bytes::from_static(b"proto"))), Box::new(RespFrame::Integer(self.proto as i64))));
        map.push((Box::new(RespFrame::SimpleString(Bytes::from_static(b"id"))), Box::new(RespFrame::Integer(self.id as i64))));
        map.push((Box::new(RespFrame::SimpleString(Bytes::from_static(b"mode"))), Box::new(RespFrame::SimpleString(Bytes::from(self.mode.clone())))));
        map.push((Box::new(RespFrame::SimpleString(Bytes::from_static(b"role"))), Box::new(RespFrame::SimpleString(Bytes::from(self.role.clone())))));
        map.push((Box::new(RespFrame::SimpleString(Bytes::from_static(b"client_id"))), Box::new(RespFrame::Integer(self.client_id as i64))));

        if let Some(ref name) = self.client_name {
            map.push((Box::new(RespFrame::SimpleString(Bytes::from_static(b"client_name"))), Box::new(RespFrame::SimpleString(Bytes::from(name.clone())))));
        }

        let features: Vec<Box<RespFrame>> = self.features.iter().map(|f| Box::new(RespFrame::BulkString(Some(Bytes::from(f.clone()))))).collect();
        map.push((Box::new(RespFrame::SimpleString(Bytes::from_static(b"features"))), Box::new(RespFrame::Array(Some(features.into())))));

        RespFrame::Map(Some(map))
    }

    /// Convert to RESP2 array response (for compatibility)
    pub fn to_resp2_array(&self) -> RespFrame {
        let mut arr: SmallVec<[Box<RespFrame>; 8]> = SmallVec::new();
        arr.push(Box::new(RespFrame::SimpleString(Bytes::from_static(b"redis"))));
        arr.push(Box::new(RespFrame::SimpleString(Bytes::from(self.version.clone()))));
        arr.push(Box::new(RespFrame::Integer(self.proto as i64)));
        arr.push(Box::new(RespFrame::Integer(self.id as i64)));
        arr.push(Box::new(RespFrame::SimpleString(Bytes::from(self.mode.clone()))));
        arr.push(Box::new(RespFrame::SimpleString(Bytes::from(self.role.clone()))));
        arr.push(Box::new(RespFrame::Integer(self.client_id as i64)));

        if let Some(ref name) = self.client_name {
            arr.push(Box::new(RespFrame::SimpleString(Bytes::from(name.clone()))));
        } else {
            arr.push(Box::new(RespFrame::Null));
        }

        RespFrame::Array(Some(arr))
    }
}

/// AUTH command request (legacy)
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AuthRequest {
    pub username: Option<String>,
    pub password: String,
}

impl AuthRequest {
    /// Parse AUTH command from frame array
    pub fn parse(frame: &RespFrame) -> Option<Self> {
        let array = frame.as_array()?;
        if array.is_empty() {
            return None;
        }

        let first = array[0].as_str()?.to_uppercase();
        if first != "AUTH" {
            return None;
        }

        if array.len() == 2 {
            // AUTH password
            Some(Self {
                username: None,
                password: array[1].as_str()?.to_string(),
            })
        } else if array.len() == 3 {
            // AUTH username password
            Some(Self {
                username: Some(array[1].as_str()?.to_string()),
                password: array[2].as_str()?.to_string(),
            })
        } else {
            None
        }
    }
}

/// AUTH command response
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AuthResponse {
    pub ok: bool,
    pub message: Option<String>,
}

impl AuthResponse {
    pub fn ok() -> Self {
        Self { ok: true, message: None }
    }

    pub fn err(msg: String) -> Self {
        Self { ok: false, message: Some(msg) }
    }

    pub fn to_frame(&self, version: RespVersion) -> RespFrame {
        match version {
            RespVersion::V3 => {
                if self.ok {
                    RespFrame::SimpleString(Bytes::from_static(b"OK"))
                } else {
                    RespFrame::Error(Bytes::from(self.message.clone().unwrap_or_else(|| "Authentication failed".to_string())))
                }
            }
            RespVersion::V2 => {
                if self.ok {
                    RespFrame::SimpleString(Bytes::from_static(b"OK"))
                } else {
                    RespFrame::Error(Bytes::from(self.message.clone().unwrap_or_else(|| "Authentication failed".to_string())))
                }
            }
        }
    }
}

/// Command trait for parsing Redis commands
pub trait CommandParser {
    fn parse_command(frame: &RespFrame) -> Option<Command>;
}

impl CommandParser for Command {
    fn parse_command(frame: &RespFrame) -> Option<Command> {
        let array = frame.as_array()?;
        if array.is_empty() {
            return None;
        }

        let name = array[0].as_str()?.to_uppercase();
        let args: Vec<CommandArg> = array[1..].iter().filter_map(|f| f.as_str().map(|s| CommandArg::String(s.to_string()))).collect();

        Some(Command { name, args })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::frame::RespFrame;

    #[test]
    fn test_hello_request_parse() {
        let frame = RespFrame::Array(Some(smallvec::smallvec![
            Box::new(RespFrame::BulkString(Some(Bytes::from_static(b"HELLO")))),
            Box::new(RespFrame::BulkString(Some(Bytes::from_static(b"3")))),
            Box::new(RespFrame::BulkString(Some(Bytes::from_static(b"SETNAME")))),
            Box::new(RespFrame::BulkString(Some(Bytes::from_static(b"myclient")))),
        ]));

        let req = HelloRequest::parse(&frame).unwrap();
        assert_eq!(req.version, 3);
        assert_eq!(req.client_name, Some("myclient".to_string()));
    }

    #[test]
    fn test_hello_response_resp3() {
        let resp = HelloResponse::new(123, 3);
        let frame = resp.to_resp3_map();
        match frame {
            RespFrame::Map(Some(map)) => {
                assert!(map.iter().any(|(k, _)| k.as_str() == Some("version")));
                assert!(map.iter().any(|(k, _)| k.as_str() == Some("proto")));
            }
            _ => panic!("Expected map"),
        }
    }

    #[test]
    fn test_auth_request_parse() {
        let frame = RespFrame::Array(Some(smallvec::smallvec![
            Box::new(RespFrame::BulkString(Some(Bytes::from_static(b"AUTH")))),
            Box::new(RespFrame::BulkString(Some(Bytes::from_static(b"default")))),
            Box::new(RespFrame::BulkString(Some(Bytes::from_static(b"password")))),
        ]));

        let req = AuthRequest::parse(&frame).unwrap();
        assert_eq!(req.username, Some("default".to_string()));
        assert_eq!(req.password, "password");
    }
}