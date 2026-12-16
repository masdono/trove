//! One connection: run the requests that have arrived, wait once for the journal, send the replies

use bytes::{Buf, BufMut, BytesMut};
use std::collections::VecDeque;
use std::io::{ErrorKind, Result};
use std::sync::atomic::Ordering;
use std::time::Duration;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, ReadHalf, WriteHalf};
use tokio::task::yield_now;
use tokio::time::{sleep_until, timeout, Instant};
use trove_core::engine::{After, Turn};
use trove_core::session::Session;
use trove_protocol::{Limits, Reply, ReplyWriter, RequestParser, RespVersion};
use trove_storage::journal::Appended;

use crate::listener::Shared;

/// Size of one read and of one write, and of the replies collected before they are sent
const CHUNK: usize = 64 * 1024;
/// Unprocessed input up to which the connection goes on reading while it sends
const INPUT_BEFORE_LOGIN: usize = 256 * 1024;
/// How long to wait for the client to close after the last reply
const LINGER: Duration = Duration::from_secs(1);
/// While the server stops: how long a client may accept no byte, and when sending ends at the
/// latest, counted from the beginning of the stop. With `LINGER` it must fit into the limit of the stop.
const STOP_STALL: Duration = Duration::from_secs(2);
const STOP_SEND: Duration = Duration::from_secs(7);
/// For how long a connection runs requests, and may keep the engine to itself, before it gives
/// others the chance to go first. Checked between two requests.
const TURN: Duration = Duration::from_micros(200);

/// Requests that were run together: their replies, and the highest entry one of them waits for
#[derive(Default)]
pub struct Group {
    replies: Vec<(Reply, RespVersion)>,
    /// Encoded length of the replies
    len: usize,
    pub wait: Option<Appended>,
}

impl Group {
    pub fn add(&mut self, wait: Option<Appended>) {
        if wait.is_some_and(|new| self.wait.is_none_or(|old| old.index < new.index)) {
            self.wait = wait;
        }
    }

    fn reply(&mut self, reply: Reply, version: RespVersion) {
        self.len += reply.encoded_len(version, CHUNK);
        self.replies.push((reply, version));
    }
}

/// What a connection does after `execute`
enum Next {
    /// Let others go first, then run more requests of the same group
    Pause,
    Send,
    /// Send, then close
    Close,
}

struct Connection<'a, S> {
    shared: &'a Shared,
    session: Session,
    reader: ReadHalf<S>,
    writer: WriteHalf<S>,
    /// What the parser works on
    input: BytesMut,
    /// What comes after `input`, read while replies were sent. In chunks, all but the last one full,
    /// because one buffer that doubles would take several times the allowance.
    later: VecDeque<BytesMut>,
    /// The client sends nothing more
    ended: bool,
    parser: RequestParser,
}

pub async fn serve<S: AsyncRead + AsyncWrite>(stream: S, shared: &Shared, session: Session) {
    let (reader, writer) = tokio::io::split(stream);
    let parser = RequestParser::new();
    let (input, later) = Default::default();
    let mut connection = Connection { shared, session, reader, writer, input, later, ended: false, parser };
    // An error means that the client is gone or too slow, or that its replies must not be sent.
    if connection.run().await.is_ok() {
        connection.linger().await;
    }
}

impl<S: AsyncRead + AsyncWrite> Connection<'_, S> {
    async fn run(&mut self) -> Result<()> {
        loop {
            let mut group = Group::default();
            let close = loop {
                match self.execute(&mut group)? {
                    Next::Pause => yield_now().await,
                    Next::Send => break false,
                    Next::Close => break true,
                }
            };
            if self.later.is_empty() {
                // Both may have grown with the last pipeline. While the connection waits for input,
                // what is left is at most an unfinished line of 64 KiB.
                self.input = BytesMut::from(&self.input[..]);
                self.later = VecDeque::new();
            }
            if !group.replies.is_empty() {
                if let Some(entry) = group.wait {
                    self.shared.waiting.fetch_add(1, Ordering::SeqCst);
                    let synced = self.shared.engine.journal().wait_durable(entry).await;
                    self.shared.waiting.fetch_sub(1, Ordering::SeqCst);
                    synced.map_err(std::io::Error::other)?;
                }
                self.send(group.replies).await?;
            } else if !close {
                if self.ended {
                    return Ok(());
                }
                tokio::select! {
                    _ = self.shared.stopped() => return Ok(()),
                    read = read(&mut self.reader, &mut self.input, CHUNK) => self.ended = read? == 0,
                }
            }
            if close {
                return Ok(());
            }
        }
    }

    /// Runs complete requests until none is left, their replies fill a chunk or the time is up.
    /// An error: close at once.
    fn execute(&mut self, group: &mut Group) -> Result<Next> {
        let shared = self.shared;
        // Not the clock of tokio, which tests can stop
        let started = std::time::Instant::now();
        let mut first = true;
        let mut turn: Option<Turn> = None;
        while group.len < CHUNK {
            // The engine would refuse a request, but input that is none can be long, too.
            if shared.stopping.load(Ordering::SeqCst) {
                return Ok(Next::Close);
            }
            // Not before the first request, so that every turn gets somewhere
            if !std::mem::take(&mut first) && started.elapsed() >= TURN {
                return Ok(Next::Pause);
            }
            let limits = Limits { logged_in: self.session.logged_in(), max_request: shared.max_request };
            let args = match self.parser.next(&mut self.input, &limits) {
                Ok(Some(args)) => args,
                Ok(None) => {
                    turn = None;
                    let Some(chunk) = self.later.pop_front() else { return Ok(Next::Send) };
                    self.input.extend_from_slice(&chunk);
                    continue;
                }
                Err(error) => {
                    // Errors look the same in both versions.
                    group.reply(Reply::Error([b"ERR ", &error.0[..]].concat().into()), RespVersion::V2);
                    return Ok(Next::Close);
                }
            };
            let engine = turn.get_or_insert_with(|| shared.engine.turn());
            let outcome = engine.execute(&mut self.session, &args, group.wait);
            if args.len() > 1000 {
                // Freeing up to a million arguments takes a while.
                turn = None;
            }
            group.add(outcome.wait);
            if let Some(reply) = outcome.reply {
                group.reply(reply, outcome.version);
            }
            match outcome.after {
                After::Continue => {}
                After::Close => return Ok(Next::Close),
                After::Drop => return Err(ErrorKind::ConnectionAborted.into()),
                After::Shutdown => {
                    drop(turn);
                    shared.stop();
                    return Ok(Next::Close);
                }
            }
        }
        Ok(Next::Send)
    }

    /// Sends the replies, and reads meanwhile: a client may send a long pipeline before it reads.
    async fn send(&mut self, replies: Vec<(Reply, RespVersion)>) -> Result<()> {
        let allowed = if self.session.logged_in() { self.shared.max_request + CHUNK } else { INPUT_BEFORE_LOGIN };
        let mut writers = replies.into_iter().map(|(reply, version)| ReplyWriter::new(reply, version));
        let mut writer = writers.next();
        let mut out = BytesMut::new();
        let mut stall = self.shared.stall_timeout;
        let mut deadline = Instant::now() + stall;
        let mut limit = None;
        loop {
            if out.is_empty() {
                while let Some(current) = writer.as_mut().filter(|_| out.len() < CHUNK) {
                    if current.fill(&mut out, CHUNK) {
                        writer = writers.next();
                    }
                }
                if out.is_empty() {
                    return Ok(());
                }
                // Not left to the timer, because a fast client can always accept more of a huge reply.
                // After a slow sync what is in `out` is still tried once, which is all of most replies.
                if limit.is_some_and(|limit| limit <= Instant::now()) {
                    return Err(ErrorKind::TimedOut.into());
                }
            }
            let later = self.later.back().map_or(0, |last| (self.later.len() - 1) * CHUNK + last.len());
            // Counts received bytes. The memory for them can be more: measured up to 1.5 times the
            // allowance with one large argument that grows, 1.76 times while it moves to a larger
            // place, and still more with many tiny arguments.
            let may_read = !self.ended && self.input.len() + later + self.parser.held() < allowed;
            tokio::select! {
                biased;
                stopped = self.shared.stopped(), if limit.is_none() => {
                    let progress = deadline - stall;
                    stall = stall.min(STOP_STALL);
                    deadline = (progress.max(stopped) + stall).min(stopped + STOP_SEND);
                    limit = Some(stopped + STOP_SEND);
                }
                written = self.writer.write(&out) => match written? {
                    0 => return Err(ErrorKind::WriteZero.into()),
                    written => {
                        out.advance(written);
                        let next = Instant::now() + stall;
                        deadline = limit.map_or(next, |limit| next.min(limit));
                    }
                },
                _ = sleep_until(deadline) => return Err(ErrorKind::TimedOut.into()),
                read = read_later(&mut self.reader, &mut self.later), if may_read => self.ended = read? == 0,
            }
        }
    }

    /// Closing a socket with unread input resets the connection, and replies still on their way are
    /// lost. So only the sending side is closed first, and input is thrown away for a moment.
    async fn linger(&mut self) {
        let drained = async {
            self.later.clear();
            self.writer.shutdown().await?;
            while !self.ended {
                self.input = BytesMut::new();
                self.ended = read(&mut self.reader, &mut self.input, CHUNK).await? == 0;
            }
            Result::Ok(())
        };
        let _ = timeout(LINGER, drained).await;
    }
}

/// Reads up to `max` bytes; 0 = the client sends nothing more
async fn read<S: AsyncRead>(reader: &mut ReadHalf<S>, input: &mut BytesMut, max: usize) -> Result<usize> {
    input.reserve(max);
    reader.read_buf(&mut input.limit(max)).await
}

async fn read_later<S: AsyncRead>(reader: &mut ReadHalf<S>, later: &mut VecDeque<BytesMut>) -> Result<usize> {
    if later.back().is_none_or(|last| last.len() == CHUNK) {
        later.push_back(BytesMut::with_capacity(CHUNK));
    }
    let last = later.back_mut().expect("just added");
    let room = CHUNK - last.len();
    read(reader, last, room).await
}
