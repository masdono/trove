//! The reference server, version 7.2.17, from the pinned image, started in Docker for a test, and a bare connection to any server.

use anyhow::{bail, ensure, Context, Result};
use bytes::{BufMut, BytesMut};
use serde_json::{json, Value};
use std::io::{ErrorKind, Read, Write};
use std::net::{Ipv4Addr, SocketAddr, TcpStream};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};
use trove_protocol::{Decoder, RespDecoder, RespFrame};

const IMAGE: &str = "redis:7.2-alpine@sha256:2f66de68111e64c3927859f158f8e666066dae2b97d9f82770a6f37a5aa1c335";
const START_LIMIT: Duration = Duration::from_secs(30);
const STEP_LIMIT: Duration = Duration::from_secs(30);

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
        run.args(["run", "-d", "--rm", "-p", "127.0.0.1::6379"]);
        // A test that is killed leaves its container running; `test-all.sh` finds it by this label.
        if let Ok(label) = std::env::var("ORACLE_LABEL") {
            run.args(["--label", &label]);
        }
        run.args([IMAGE, "--save", "", "--appendonly", "no"]);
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
        let Ok(mut stream) = TcpStream::connect_timeout(&SocketAddr::from((Ipv4Addr::LOCALHOST, self.port)), limit) else {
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
        let _ = Command::new("docker").args(["rm", "-fv", &self.container]).stdout(Stdio::null()).stderr(Stdio::null()).status();
    }
}

/// One connection that sends requests and returns replies with their raw bytes
pub struct Conn {
    stream: TcpStream,
    buf: BytesMut,
    raw: BytesMut,
    decoder: RespDecoder,
}

/// A request as clients send it
pub fn encode<A: AsRef<[u8]>>(args: &[A]) -> Vec<u8> {
    let mut out = format!("*{}\r\n", args.len()).into_bytes();
    for arg in args.iter().map(A::as_ref) {
        out.extend(format!("${}\r\n", arg.len()).bytes());
        out.extend(arg);
        out.extend(b"\r\n");
    }
    out
}

impl Conn {
    pub fn connect(port: u16) -> Result<Conn> {
        let stream = TcpStream::connect_timeout(&SocketAddr::from((Ipv4Addr::LOCALHOST, port)), STEP_LIMIT)?;
        stream.set_write_timeout(Some(STEP_LIMIT))?;
        stream.set_nodelay(true)?;
        Ok(Conn { stream, buf: BytesMut::new(), raw: BytesMut::new(), decoder: RespDecoder::unlimited() })
    }

    /// Sends bytes as they are. That the server has closed the connection is left for `read` to find.
    /// Fails if an unread reply is there, because it would be taken for the next one.
    pub fn send(&mut self, bytes: &[u8]) -> Result<()> {
        ensure!(!self.has_more(), "an unread reply: {}", self.raw.escape_ascii());
        match self.stream.write_all(bytes) {
            Err(e) if !is_end(&e) => Err(e).context("send"),
            _ => Ok(()),
        }
    }

    /// Whether more has arrived than was read
    pub fn has_more(&self) -> bool {
        !self.raw.is_empty()
    }

    /// The next reply, as the bytes that were received and as a frame. None: the connection has ended.
    /// An end inside a reply is an error.
    pub fn read(&mut self) -> Result<Option<(Vec<u8>, RespFrame)>> {
        let deadline = Instant::now() + STEP_LIMIT;
        let mut part = vec![0; 64 * 1024];
        loop {
            // The decoder leaves an incomplete frame in `buf`, so `raw` mirrors `buf` and each byte is copied once
            let before = self.buf.len();
            if let Some(frame) = self.decoder.decode(&mut self.buf)? {
                let raw = self.raw.split_to(before - self.buf.len());
                return Ok(Some((raw.to_vec(), frame)));
            }
            let left = deadline.checked_duration_since(Instant::now()).filter(|left| !left.is_zero());
            self.stream.set_read_timeout(Some(left.context("read timed out")?))?;
            let n = match self.stream.read(&mut part) {
                Ok(n) => n,
                Err(e) if is_end(&e) => 0,
                Err(e) if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => bail!("read timed out"),
                Err(e) => return Err(e).context("read"),
            };
            if n == 0 {
                ensure!(self.raw.is_empty(), "the connection ended inside a reply");
                return Ok(None);
            }
            self.buf.put_slice(&part[..n]);
            self.raw.put_slice(&part[..n]);
        }
    }
}

/// A server that closes a connection with unread input resets it.
fn is_end(error: &std::io::Error) -> bool {
    matches!(error.kind(), ErrorKind::ConnectionReset | ErrorKind::BrokenPipe)
}

/// COMMAND and COMMAND DOCS of a fresh reference server, as the text of `commands-7.2.17.json`
pub fn record_commands() -> Result<String> {
    let server = Redis::start(None);
    let mut conn = Conn::connect(server.port)?;
    let mut ask = |args: &[&[u8]]| -> Result<Value> {
        conn.send(&encode(args))?;
        json_of(&conn.read()?.context("connection closed")?.1)
    };
    ask(&[b"HELLO", b"3"])?;
    let infos = ask(&[b"COMMAND"])?;
    let docs = ask(&[b"COMMAND", b"DOCS"])?;
    let (Some(infos), Some(docs)) = (items(&infos, "*"), items(&docs, "%")) else { bail!("unexpected reply to COMMAND") };
    let mut entries = Vec::new();
    for info in infos {
        let mut info = info.clone();
        sort_info(&mut info, &|_| true)?;
        let name = info_name(&info)?;
        let mut doc = docs
            .iter()
            .find(|pair| pair[0][1] == name)
            .map_or(json!(["_"]), |pair| pair[1].clone());
        sort_docs(&mut doc, &|_| true)?;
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
        RespFrame::Null => json!(["_"]),
        // Only in version 2
        RespFrame::BulkString(None) => json!(["$-1"]),
        RespFrame::Array(None) => json!(["*-1"]),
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

/// Array and set: version 2 sends both as arrays, and a map as an array of keys and values.
fn list_mut(value: &mut Value) -> Option<&mut Vec<Value>> {
    if matches!(value[0].as_str(), Some("*" | "~")) { value[1].as_array_mut() } else { None }
}

/// Changes the entries of a map of version 3 or 2
fn edit_pairs(map: &mut Value, edit: impl FnOnce(&mut Vec<(Value, Value)>) -> Result<()>) -> Result<()> {
    if let Some(items) = items_mut(map, "%") {
        let mut pairs = items.iter_mut().map(|pair| (pair[0].take(), pair[1].take())).collect();
        edit(&mut pairs)?;
        *items = pairs.into_iter().map(|(key, value)| json!([key, value])).collect();
    } else if let Some(items) = items_mut(map, "*") {
        ensure!(items.len() % 2 == 0, "a map with a key without a value");
        let mut pairs = items.chunks_exact_mut(2).map(|pair| (pair[0].take(), pair[1].take())).collect();
        edit(&mut pairs)?;
        *items = pairs.into_iter().flat_map(|(key, value)| [key, value]).collect();
    }
    Ok(())
}

/// Flags, categories and the subcommands to `keep` in order; the rest as the server sends it
fn sort_info(info: &mut Value, keep: &dyn Fn(&str) -> bool) -> Result<()> {
    let Some(parts) = items_mut(info, "*") else { bail!("COMMAND element is not an array") };
    if parts.len() != 10 {
        bail!("COMMAND element has {} parts, not 10", parts.len());
    }
    for at in [2, 6] {
        list_mut(&mut parts[at]).map(|l| sort_by_text(l)).context("flags or categories are not a list")?;
    }
    sort_flags(&mut parts[8]);
    let subs = list_mut(&mut parts[9]).context("subcommands are not a list")?;
    for sub in subs.iter_mut() {
        sort_info(sub, keep)?;
        info_name(sub)?;
    }
    subs.retain(|sub| info_name(sub).is_ok_and(keep));
    subs.sort_by(|a, b| a[1][0][1].as_str().cmp(&b[1][0][1].as_str()));
    Ok(())
}

/// Sets under the key `flags` or `doc_flags`, at any depth
fn sort_flags(value: &mut Value) {
    let is_key = |key: &Value| matches!(key[1].as_str(), Some("flags" | "doc_flags"));
    let sort = |flags: bool, value: &mut Value| match list_mut(value) {
        Some(list) if flags => sort_by_text(list),
        _ => sort_flags(value),
    };
    if let Some(list) = list_mut(value) {
        let mut flags = false;
        for item in list {
            sort(flags, item);
            flags = is_key(item);
        }
    } else if let Some(pairs) = items_mut(value, "%") {
        for pair in pairs {
            sort(is_key(&pair[0]), &mut pair[1]);
        }
    }
}

fn sort_docs(doc: &mut Value, keep: &dyn Fn(&str) -> bool) -> Result<()> {
    sort_flags(doc);
    edit_pairs(doc, |pairs| {
        for (_, subs) in pairs.iter_mut().filter(|(key, _)| key[1] == "subcommands") {
            edit_pairs(subs, |subs| {
                keep_names(subs, keep)?;
                sort_names(subs);
                Ok(())
            })?;
        }
        Ok(())
    })
}

/// The entries of COMMAND DOCS to `keep`
fn keep_names(docs: &mut Vec<(Value, Value)>, keep: &dyn Fn(&str) -> bool) -> Result<()> {
    ensure!(docs.iter().all(|(name, _)| name[1].is_string()), "a command without a name");
    docs.retain(|(name, _)| name[1].as_str().is_some_and(keep));
    Ok(())
}

fn sort_names(docs: &mut [(Value, Value)]) {
    docs.sort_by(|a, b| a.0[1].as_str().cmp(&b.0[1].as_str()));
}

/// A reply of COMMAND, COMMAND INFO or COMMAND DOCS to `request` without the commands that are not to
/// `keep`, and with every list in order whose order says nothing
pub(crate) fn comparable(request: &[Vec<u8>], reply: &RespFrame, keep: &dyn Fn(&str) -> bool) -> Result<Value> {
    let mut reply = json_of(reply)?;
    let named = request.len() > 2;
    if request.get(1).is_some_and(|sub| sub.eq_ignore_ascii_case(b"docs")) {
        edit_pairs(&mut reply, |docs| {
            keep_names(docs, keep)?;
            for (_, doc) in docs.iter_mut() {
                sort_docs(doc, keep)?;
            }
            if !named {
                sort_names(docs);
            }
            Ok(())
        })?;
    } else if let Some(infos) = items_mut(&mut reply, "*") {
        let mut kept = Vec::new();
        for mut info in std::mem::take(infos) {
            // Null: a name nobody knows
            if info[0] != "*" || keep(info_name(&info)?) {
                if info[0] == "*" {
                    sort_info(&mut info, keep)?;
                }
                kept.push(info);
            } else if named {
                let version_3 = info[1][2][0] == "~";
                kept.push(if version_3 { json!(["_"]) } else { json!(["$-1"]) });
            }
        }
        if !named {
            kept.sort_by(|a, b| info_name(a).ok().cmp(&info_name(b).ok()));
        }
        *infos = kept;
    }
    Ok(reply)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;

    #[test]
    fn read_returns_the_bytes_of_each_reply() {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let mut conn = Conn::connect(listener.local_addr().unwrap().port()).unwrap();
        let (mut server, _) = listener.accept().unwrap();

        // Two replies in one write, and the start of a third that ends in the middle of its text
        server.write_all(b"+OK\r\n*2\r\n:1\r\n$-1\r\n$6\r\na\r\n").unwrap();
        assert_eq!(conn.read().unwrap().unwrap().0, b"+OK\r\n");
        assert_eq!(conn.read().unwrap().unwrap().0, b"*2\r\n:1\r\n$-1\r\n");
        let rest = std::thread::spawn(move || {
            // Only after `read` has seen the first part and waits for more
            std::thread::sleep(Duration::from_millis(50));
            server.write_all(b"\0\xffb\r\n-ERR no\r\n").unwrap();
        });
        let (raw, frame) = conn.read().unwrap().unwrap();
        assert_eq!(raw, b"$6\r\na\r\n\0\xffb\r\n");
        assert!(matches!(frame, RespFrame::BulkString(Some(text)) if &text[..] == b"a\r\n\0\xffb"));
        assert_eq!(conn.read().unwrap().unwrap().0, b"-ERR no\r\n");
        rest.join().unwrap();
        assert!(conn.read().unwrap().is_none());
    }
}
