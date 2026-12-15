//! The reference server, version 7.2.17, from the pinned image, started in Docker for a test, and a bare connection to any server.

use anyhow::{bail, Context, Result};
use bytes::{BufMut, BytesMut};
use serde_json::{json, Value};
use std::io::{Read, Write};
use std::net::{Ipv4Addr, SocketAddr, TcpStream as StdStream};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use trove_protocol::{Decoder, RespDecoder, RespFrame};

const IMAGE: &str = "redis:7.2-alpine@sha256:2f66de68111e64c3927859f158f8e666066dae2b97d9f82770a6f37a5aa1c335";
const START_LIMIT: Duration = Duration::from_secs(30);
const READ_LIMIT: Duration = Duration::from_secs(30);

/// The reference server without persistence, reachable on `127.0.0.1:port` only. The container is removed on drop,
/// also when the test panics.
pub struct Redis {
    pub port: u16,
    container: String,
}

impl Redis {
    /// Panics when the container does not start or answer within 30 seconds
    pub fn start(password: Option<&str>) -> Redis {
        let mut run = Command::new("docker");
        run.args(["run", "-d", "--rm", "-p", "127.0.0.1::6379", IMAGE, "--save", "", "--appendonly", "no"]);
        if let Some(password) = password {
            run.args(["--requirepass", password]);
        }
        let out = run.stdin(Stdio::null()).output().expect("docker can be run");
        assert!(out.status.success(), "docker run failed: {}", String::from_utf8_lossy(&out.stderr).trim());
        let container = String::from_utf8_lossy(&out.stdout).trim().to_string();
        // From here on a panic drops `server`, which removes the container
        let mut server = Redis { port: 0, container };
        let out = Command::new("docker").args(["port", &server.container, "6379/tcp"]).output().expect("docker can be run");
        let published = String::from_utf8_lossy(&out.stdout);
        server.port = published.lines().next().and_then(|l| l.rsplit(':').next()).and_then(|p| p.parse().ok()).unwrap_or_else(|| {
            panic!("no published port in {published:?}")
        });
        let deadline = Instant::now() + START_LIMIT;
        while !server.answers() {
            assert!(Instant::now() < deadline, "the reference server did not answer in {START_LIMIT:?}");
            std::thread::sleep(Duration::from_millis(100));
        }
        server
    }

    /// A PING gets a reply, or the refusal of a server that wants a login
    fn answers(&self) -> bool {
        let limit = Duration::from_millis(500);
        let Ok(mut stream) = StdStream::connect_timeout(&SocketAddr::from((Ipv4Addr::LOCALHOST, self.port)), limit) else {
            return false;
        };
        let _ = stream.set_read_timeout(Some(limit));
        let mut reply = [0u8; 7];
        stream.write_all(b"*1\r\n$4\r\nPING\r\n").is_ok()
            && stream.read(&mut reply).is_ok_and(|n| reply[..n].starts_with(b"+PONG") || reply[..n].starts_with(b"-NOAUTH"))
    }
}

impl Drop for Redis {
    fn drop(&mut self) {
        let _ = Command::new("docker").args(["rm", "-f", &self.container]).stdout(Stdio::null()).stderr(Stdio::null()).status();
    }
}

/// One connection that sends requests and returns replies with their raw bytes
pub struct Conn {
    stream: TcpStream,
    buf: BytesMut,
    raw: BytesMut,
    decoder: RespDecoder,
}

impl Conn {
    pub async fn connect(port: u16) -> Result<Conn> {
        let stream = tokio::time::timeout(READ_LIMIT, TcpStream::connect((Ipv4Addr::LOCALHOST, port)))
            .await
            .context("connect timed out")??;
        Ok(Conn { stream, buf: BytesMut::new(), raw: BytesMut::new(), decoder: RespDecoder::unlimited() })
    }

    pub async fn send(&mut self, args: &[&[u8]]) -> Result<()> {
        let mut out = BytesMut::new();
        out.put_slice(format!("*{}\r\n", args.len()).as_bytes());
        for arg in args {
            out.put_slice(format!("${}\r\n", arg.len()).as_bytes());
            out.put_slice(arg);
            out.put_slice(b"\r\n");
        }
        tokio::time::timeout(READ_LIMIT, self.stream.write_all(&out)).await.context("send timed out")??;
        Ok(())
    }

    /// The next reply, as the bytes that were received and as a frame
    pub async fn read(&mut self) -> Result<(Vec<u8>, RespFrame)> {
        let deadline = Instant::now() + READ_LIMIT;
        loop {
            // The decoder leaves an incomplete frame in `buf`, so `raw` mirrors `buf` and each byte is copied once
            let before = self.buf.len();
            if let Some(frame) = self.decoder.decode(&mut self.buf)? {
                let raw = self.raw.split_to(before - self.buf.len());
                return Ok((raw.to_vec(), frame));
            }
            let left = deadline.checked_duration_since(Instant::now()).context("read timed out")?;
            let n = tokio::time::timeout(left, self.stream.read_buf(&mut self.buf)).await.context("read timed out")??;
            if n == 0 {
                bail!("connection closed");
            }
            self.raw.extend_from_slice(&self.buf[before..]);
        }
    }
}

/// COMMAND and COMMAND DOCS of a fresh reference server, as the text of `commands-7.2.17.json`
pub async fn record_commands() -> Result<String> {
    let server = Redis::start(None);
    let mut conn = Conn::connect(server.port).await?;
    let mut ask = async |args: &[&[u8]]| -> Result<Value> {
        conn.send(args).await?;
        json_of(&conn.read().await?.1)
    };
    ask(&[b"HELLO", b"3"]).await?;
    let infos = ask(&[b"COMMAND"]).await?;
    let docs = ask(&[b"COMMAND", b"DOCS"]).await?;
    let (Some(infos), Some(docs)) = (items(&infos, "*"), items(&docs, "%")) else { bail!("unexpected reply to COMMAND") };
    let mut entries = Vec::new();
    for info in infos {
        let mut info = info.clone();
        sort_info(&mut info)?;
        let name = info_name(&info)?;
        let mut doc = docs
            .iter()
            .find(|pair| pair[0][1] == name)
            .map_or(json!(["_"]), |pair| pair[1].clone());
        sort_docs(&mut doc);
        entries.push((name.to_string(), json!({ "name": name, "info": info, "docs": doc })));
    }
    entries.sort_by(|a, b| a.0.cmp(&b.0));
    let lines: Vec<String> = entries.iter().map(|(_, e)| e.to_string()).collect();
    Ok(format!("[\n{}\n]\n", lines.join(",\n")))
}

fn json_of(frame: &RespFrame) -> Result<Value> {
    let text = |t: &[u8]| String::from_utf8(t.to_vec()).context("recorded text is not UTF-8");
    let list = |tag: &str, items: &mut dyn Iterator<Item = &RespFrame>| -> Result<Value> {
        Ok(json!([tag, items.map(json_of).collect::<Result<Vec<_>>>()?]))
    };
    Ok(match frame {
        RespFrame::SimpleString(t) => json!(["+", text(t)?]),
        RespFrame::BulkString(Some(t)) => json!(["$", text(t)?]),
        RespFrame::Integer(n) => json!([":", n]),
        RespFrame::Array(Some(v)) => list("*", &mut v.iter().map(|f| &**f))?,
        RespFrame::Set(Some(v)) => list("~", &mut v.iter().map(|f| &**f))?,
        RespFrame::Map(Some(v)) => {
            let pairs: Result<Vec<_>> = v.iter().map(|(k, v)| Ok(json!([json_of(k)?, json_of(v)?]))).collect();
            json!(["%", pairs?])
        }
        RespFrame::Null | RespFrame::BulkString(None) | RespFrame::Array(None) | RespFrame::Set(None) | RespFrame::Map(None) => json!(["_"]),
        other => bail!("a reply of this type is not recorded: {other:?}"),
    })
}

/// The items of a reply of this type
fn items<'a>(reply: &'a Value, tag: &str) -> Option<&'a Vec<Value>> {
    (reply[0] == tag).then(|| reply[1].as_array()).flatten()
}

fn items_mut<'a>(reply: &'a mut Value, tag: &str) -> Option<&'a mut Vec<Value>> {
    if reply[0] == tag { reply[1].as_array_mut() } else { None }
}

fn info_name(info: &Value) -> Result<&str> {
    items(info, "*").and_then(|i| i.first()).and_then(|n| n[1].as_str()).context("a command without a name")
}

fn sort_by_text(list: &mut [Value]) {
    list.sort_by_cached_key(Value::to_string);
}

/// Flags, categories and subcommands in order; the rest as the server sends it
fn sort_info(info: &mut Value) -> Result<()> {
    let Some(parts) = items_mut(info, "*") else { bail!("COMMAND element is not an array") };
    if parts.len() != 10 {
        bail!("COMMAND element has {} parts, not 10", parts.len());
    }
    for at in [2, 6] {
        items_mut(&mut parts[at], "~").map(|l| sort_by_text(l)).context("flags or categories are not a set")?;
    }
    sort_flags(&mut parts[8]);
    let is_list = matches!(parts[9][0].as_str(), Some("*" | "~"));
    let subs = parts[9][1].as_array_mut().filter(|_| is_list).context("subcommands are not a list")?;
    for sub in subs.iter_mut() {
        sort_info(sub)?;
    }
    subs.sort_by(|a, b| a[1][0][1].as_str().cmp(&b[1][0][1].as_str()));
    Ok(())
}

/// Sets under the key `flags` or `doc_flags`, at any depth
fn sort_flags(value: &mut Value) {
    if matches!(value[0].as_str(), Some("*" | "~")) {
        value[1].as_array_mut().into_iter().flatten().for_each(sort_flags);
    } else if let Some(pairs) = items_mut(value, "%") {
        for pair in pairs {
            let flags = matches!(pair[0][1].as_str(), Some("flags" | "doc_flags"));
            match items_mut(&mut pair[1], "~") {
                Some(list) if flags => sort_by_text(list),
                _ => sort_flags(&mut pair[1]),
            }
        }
    }
}

fn sort_docs(doc: &mut Value) {
    sort_flags(doc);
    if let Some(pairs) = items_mut(doc, "%") {
        for pair in pairs {
            if pair[0][1] == "subcommands" {
                if let Some(subs) = items_mut(&mut pair[1], "%") {
                    subs.sort_by(|a, b| a[0][1].as_str().cmp(&b[0][1].as_str()));
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::net::TcpListener;

    #[tokio::test]
    async fn read_returns_the_bytes_of_each_reply() {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
        let mut conn = Conn::connect(listener.local_addr().unwrap().port()).await.unwrap();
        let (mut server, _) = listener.accept().await.unwrap();

        // Two replies in one write, and the start of a third that ends in the middle of its text
        server.write_all(b"+OK\r\n*2\r\n:1\r\n$-1\r\n$6\r\na\r\n").await.unwrap();
        assert_eq!(conn.read().await.unwrap().0, b"+OK\r\n");
        assert_eq!(conn.read().await.unwrap().0, b"*2\r\n:1\r\n$-1\r\n");
        let rest = async {
            // Only after `read` has seen the first part and waits for more
            tokio::time::sleep(Duration::from_millis(50)).await;
            server.write_all(b"\0\xffb\r\n-ERR no\r\n").await.unwrap();
        };
        let (third, ()) = tokio::join!(conn.read(), rest);
        let (raw, frame) = third.unwrap();
        assert_eq!(raw, b"$6\r\na\r\n\0\xffb\r\n");
        assert!(matches!(frame, RespFrame::BulkString(Some(text)) if &text[..] == b"a\r\n\0\xffb"));
        assert_eq!(conn.read().await.unwrap().0, b"-ERR no\r\n");
    }
}
