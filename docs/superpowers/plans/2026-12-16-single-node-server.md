# Single-node Server, Step 1 Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** `trove-server` serves string and key commands to normal Redis clients, with one password and data that survives a crash.

**Architecture:** One `Engine` runs commands one at a time under one lock: handlers read the existing keyspace and return a reply and a list of changes, which go to the
existing journal as one batch. Connections wait for the journal outside the lock before they send. Storage comes first, the crash and failure tests right after the first few commands,
and a comparison with real Redis before the bulk of the commands, so that those are written against it.

**Tech Stack:** Rust 2021 (1.89+), tokio, bytes, clap, config, serde_json, sha2, subtle, libc; `cc` for one C function; Docker for Redis 7.2.17.

**Spec:** `docs/superpowers/specs/2026-12-16-single-node-server-design.md`. Executors read both; where this plan is silent, the spec decides.

## Global Constraints

- Starts after the rename plan is committed. Work in `/home/admin/wt/trove-rename`, branch `feature/single-node-server`; cargo runs in `src/`. Crate paths below are relative to `src/crates/`.
- Every name is Trove; `src/scripts/check-names.sh` must pass before every commit. New allowed texts go into `allowed-names.txt`, as narrow as possible, only for real Redis texts.
- Reference: `redis:7.2-alpine@sha256:2f66de68111e64c3927859f158f8e666066dae2b97d9f82770a6f37a5aa1c335`, version 7.2.17. x86-64 only.
- 16 databases. Limits: 512 MiB per argument, 1,048,576 arguments, `max_request_bytes` 64 KiB to 1 GiB (default 1 GiB), inline line and header line 64 KiB; before login 10 arguments of 16 KiB.
- New crates come only from this list, at the versions already in `Cargo.lock`: `sha2`, `subtle`, `serde_json`, `libc`, `tempfile`, `cc`. After a manifest change run `cargo check --offline` once, then `--locked` everywhere.
- Passwords and command arguments are never logged. Tests use made-up passwords.
- Each task ends with: `cargo check --workspace --all-targets --locked`, a Codex review of its diff (exhaustive prompt, findings checked against the code), its tests, `check-names.sh`, a commit ending with
  `Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>`. Exit codes are captured unpiped. Runs longer than a few seconds print progress; long ones get a cron job.
- If a step fails and the cause lies in the spec, stop, correct the spec, and tell the user if behavior changes. Every task is its own commit, so undoing one is `git revert`.

## Review Focus

1. A client disconnects while its command waits for the journal: the change stays, the connection's task ends, nothing leaks. Test `client_gone_while_waiting` in Task 7.
2. Keys and values that are empty or hold CR, LF and NUL: stored and returned unchanged by every command that takes them. Cases `binary` in Task 8.
3. Numbers at the edges: `INCRBY` by the smallest 64-bit number, `GETRANGE` with reversed and negative bounds, `SETRANGE` at offset 0 with an empty value, `EXPIRE` times that overflow. Cases in Tasks 9 and 10.
4. A password file that cannot be read, is a folder, or is empty: the start stops and names the file, never its content. Test in Task 6.
5. The same key named twice in one command (`MSET a 1 a 2`, `DEL a a`, `RENAME a a`, `COPY a a`): as in Redis. Cases in Tasks 8 and 10.

## Files

| File | Responsibility |
|---|---|
| `trove-storage/src/faults.rs` | Test faults, only with feature `faults` |
| `trove-protocol/src/request.rs` | Request parser |
| `trove-protocol/src/reply.rs` | `Reply` and its piecewise encoding |
| `trove-core/src/metadata.rs` | Reads the recorded JSON: arity, flags, COMMAND replies |
| `trove-core/src/engine.rs`, `session.rs` | Running a command; state of a connection |
| `trove-core/src/commands/{mod,connection,strings,keys,server}.rs` | Command table and handlers |
| `trove-core/src/long_double.c` | INCRBYFLOAT arithmetic |
| `trove-cli/src/lib.rs`, `settings.rs`, `listener.rs`, `connection.rs` | The server as a library, so that tests can run it in-process |
| `trove-cli/src/server.rs`, `cli.rs` | The two programs |
| `trove-test/src/{oracle,case,compare}.rs`, `cases/*.rs` | Starting both servers, cases, comparison |
| `src/contract/` | `commands-7.2.17.json`, `support.csv` |

Deleted: `trove-cli/src/server/`, `trove-cli/src/config.rs`, `trove-core/src/server.rs`, `trove-protocol/src/hello.rs`, type `DatabaseIndex`, `trove-test/src/{contract,differential,fault,fixtures}.rs`.

---

### Task 1: Journal errors are final, and tests can cause them

**Files:**
- Create: `trove-storage/src/faults.rs`, `trove-storage/tests/failures.rs`
- Modify: `trove-storage/src/journal.rs` (`Segment::create`, `append`, `sync_file`, `new`, `open` of files), `trove-storage/Cargo.toml` (feature `faults`)

**Interfaces:**
- Produces: `Journal::position(&self) -> Appended` (last entry), `Journal::has_failed(&self) -> bool`, `Journal::is_lost(&self, entry: Appended) -> bool` (failed before this entry was synced; never waits); feature `faults`: before each append, sync and segment creation the journal reads the file `FAULTS` in its
  folder, with lines `append=enospc|partial|hold`, `sync=eio|hold`, `create=enospc|hold`. `partial` writes half the record and then fails; `hold` reads the file again every few ms, goes on when its line is gone and fails when the line has become an error.
  `append=enospc@2` hits the second append after the file changed. When a line takes effect, the hook adds it to `FAULTS.hit`, so a test can wait until the operation is really there. With `sync=hold` in the file as well, an append error waits until a sync is held; the hook for appends therefore runs before the journal takes its lock.
  Faults work only after `Journal::new` has returned. A held operation blocks its thread, so every test that uses `hold` runs with `#[tokio::test(flavor = "multi_thread", worker_threads = 4)]`, limits each wait to 10 s, and removes the fault at its end, also when it fails. `segment=4096`, read only at open, sets the segment size. No file, no fault.

- [ ] **Step 1: Write the failing tests** in `tests/failures.rs`, gated with `#![cfg(feature = "faults")]`. `fault(dir, "append=enospc")` writes the file through a temporary name and rename.

```rust
#[tokio::test] async fn every_failure_is_final() {
    for line in ["append=enospc", "append=partial", "sync=eio", "create=enospc"] {
        let dir = tempfile::tempdir().unwrap();
        let size = if line == "create=enospc" { 200 } else { 1 << 20 };  // sync=eio must hit the flusher, after the append
        let journal = open(dir.path(), size);
        journal.append_batch(set("a", "1")).await.unwrap();
        fault(dir.path(), line);
        assert!(journal.append_batch(set("b", &"x".repeat(300))).await.is_err(), "{line}");
        fault(dir.path(), "");
        assert!(journal.has_failed(), "{line}");
        assert!(matches!(journal.append(set("c", "3")), Err(JournalError::Failed)), "{line}");
        drop(journal);
        assert_eq!(value_after_reopen(dir.path(), size, "a"), Some(Bytes::from("1")), "{line}");
    }
}
#[tokio::test] async fn a_failed_sync_at_rotation_is_final() // 200-byte segments, sync=eio: same assertions
#[tokio::test] async fn an_unknown_database_is_not_final() // Keyspace::commit with db 99 fails, the next commit works
// The size limit is tested in journal.rs, with an inner function that takes the limit: EntryTooLarge, then a normal append works.
#[tokio::test] async fn a_position_synced_before_the_failure_still_counts() // wait_durable(position of "a") is Ok after the failure
#[tokio::test] async fn a_half_written_mset_disappears() // "a" is confirmed, then a record of 3 keys is appended under sync=hold and the folder copied: COMMITTED stays at "a".
                                                          // For every length from 0 to one byte less than the record, take a fresh copy without FAULTS
                                                          // and cut it there: reopening shows "a" and none of the 3 keys
#[tokio::test] async fn new_folders_are_0700_and_files_0600()
```

- [ ] **Step 2:** Run `cargo test -p trove-storage --features faults --test failures --locked`. Expected: does not compile (`has_failed` missing).
- [ ] **Step 3: Implement.** A fault replaces the result of the real file operation, so real and simulated errors take the same path. In `append`, every I/O error after the size check calls `self.shared.fail()`, also from `Segment::create`; the special case for a full disk goes. A failed write of COMMITTED stays a
  warning in `sync_file` and an error in `new`. In `new`: create missing folders with mode 0700, open files with 0600, and after taking the lock sync the journal folder and all folders above it; one that cannot be synced is an error that names it.
- [ ] **Step 4:** Run the same command and `cargo test -p trove-storage --locked`. Expected: both pass, `EXIT=0`.
- [ ] **Step 5: Commit** `feat(storage): make every journal write error final`.

### Task 2: Time, patterns and numbers in the keyspace

**Files:**
- Modify: `trove-storage/src/{expiry,keyspace,value,snapshot}.rs`, `trove-storage/tests/regressions.rs`

**Interfaces:**
- Produces:
  - `Deadline::{is_expired(&self, now: u64) -> bool, ttl(&self, now: u64) -> Option<Duration>, pttl(&self, now: u64) -> i64}`; `KeyEntry::is_expired(&self, now: u64)`
  - `Database::{get, peek}(&self, key: &[u8], now: u64) -> Option<KeyEntry>`, `exists(&self, key, now) -> bool`, `iter(&self, now)`, `random_key(&self, now) -> Option<Bytes>`,
    `scan(&self, cursor: u64, pattern: Option<&[u8]>, kind: Option<ValueType>, count: usize, now: u64) -> (u64, Vec<Bytes>)`
  - `Keyspace::sweep_expired(&self, limit: usize, now: u64) -> Result<(usize, bool), JournalError>`: how many keys were removed, and whether any database reached `limit`; in batches of at most 16 MiB of keys, all under the one `commit_lock` the sweep already holds, through `commit_locked`
  - `TroveValue::text(data: Bytes) -> TroveValue` (Integer only if it prints back identically), `TroveValue::as_text(&self) -> Option<Bytes>`

- [ ] **Step 1: Write the failing tests** as unit tests beside the code:

```rust
assert!(!Deadline::at_millis(1000).is_expired(1000)); assert!(Deadline::at_millis(1000).is_expired(1001));
assert_eq!(Deadline::at_millis(1000).pttl(1000), 0);  assert_eq!(Deadline::at_millis(1000).pttl(1001), -2);
assert!(!glob_match(b"z", b"[a-\xff]"));              // measured on 7.2.17: bounds are signed
assert!(!glob_match(b"", b"**") && !glob_match(b"", b"*") && glob_match(b"", b""));
for (text, len) in [("7", 1), ("-12", 3), ("007", 3), ("+5", 2), ("-0", 2)] {
    let v = TroveValue::text(Bytes::from(text)); assert_eq!(matches!(v, TroveValue::Integer(_)), text == "7" || text == "-12"); assert_eq!((v.len(), v.as_text().unwrap()), (len, Bytes::from(text)));
}
```
  `sweep_works_in_batches` (an inner function takes the batch size; 5 keys of 100 bytes with a batch of 250 give 3 journal entries, a key of 400 bytes its own; after reopening, without a sweep, `total_keys()` is 0);
  and in `regressions.rs`: `sweep_keeps_a_key_at_its_deadline`; 
  `scan_with_type_still_advances` (only strings present, kind `List`: no keys, cursor reaches 0); `memory_is_the_same_after_reopen` for `7`, `007`, `+5`, `-0`, with the same variant before and after; `sweep_reports_the_limit_per_database` (limit 3: 2 expired keys in each of two databases give false, 3 in one give true).
- [ ] **Step 2:** Run `cargo test -p trove-storage --locked`. Expected: does not compile.
- [ ] **Step 3: Implement.** `scan` and KEYS treat the pattern `*` as no pattern before calling `glob_match`. `TroveValue::decode` uses `text`. `set` and `delete` of `Database` return the old entry unfiltered.
- [ ] **Step 4:** Run `cargo test -p trove-storage --features faults --locked`. Expected: pass.
- [ ] **Step 5: Commit** `fix(storage): expiry boundary, glob ranges and integer length as in Redis`.

### Task 3: Requests and replies on the wire

**Files:**
- Create: `trove-protocol/src/{request,reply}.rs`, `trove-protocol/tests/request.rs`, `trove-protocol/tests/reply.rs`
- Modify: `trove-protocol/src/{lib,codec,types}.rs`, `trove-protocol/tests/fragmentation.rs`; delete `hello.rs` and `DatabaseIndex`; its two uses in `ClientInfo` and `KeyspaceInfo` become `u8`

**Interfaces:**
- Produces:

```rust
pub struct Limits { pub logged_in: bool, pub max_request: usize }
pub struct ProtocolError(pub String);                 // "Protocol error: …", without "-ERR "
impl RequestParser { pub fn new() -> Self;
    /// Takes one request out of `buf`; None = more data needed. Skips `*0`, `*-1` and empty lines.
    pub fn next(&mut self, buf: &mut BytesMut, limits: &Limits) -> Result<Option<Vec<Bytes>>, ProtocolError>; }
pub enum Reply { Status(&'static str), Text(Bytes) /* simple string */, Error(Bytes), Int(i64), Bulk(Bytes), Verbatim(Bytes),
                 Null, NullArray, Array(Vec<Reply>), Set(Vec<Reply>), Map(Vec<(Reply, Reply)>) }
impl Reply { /// Encoded size, counted without encoding; stops counting at `stop`.
    pub fn encoded_len(&self, version: RespVersion, stop: usize) -> usize; }
pub use tokio_util::codec::Decoder;                   // so that callers of RespDecoder need no tokio-util
impl ReplyWriter { pub fn new(reply: Reply, version: RespVersion) -> Self;
    /// Appends to `out` until it holds about `max` bytes. True when the reply is complete.
    pub fn fill(&mut self, out: &mut BytesMut, max: usize) -> bool; }
```

- [ ] **Step 1: Write the failing tests** in `tests/request.rs`. Every row is fed whole and split at every byte position; both must agree.

| Input | Login | Result |
|---|---|---|
| `*2\r\n$3\r\nGET\r\n$2\r\n\x00\xff\r\n` | yes | `["GET", [0, 0xff]]` |
| SET, `AUTH` and `HELLO 3 AUTH default` as arrays, each with the last argument `\x00\r\n\xff` | both | the arguments unchanged |
| `*0\r\n*-2\r\nPING\r\n` | yes | `["PING"]` |
| `set "a b" 'c\'d' "\x41\n"\r\n` | yes | `["set", "a b", "c'd", "A\n"]` |
| `SET k "x\r\n` | yes | `Protocol error: unbalanced quotes in request` |
| `*1\r\n$-1\r\n` | yes | `Protocol error: invalid bulk length` |
| `*1\r\n:1\r\n` | yes | ``Protocol error: expected '$', got ':'`` |
| `*1\r\n$1\r\naXY*1\r\n$4\r\nPING\r\n` | yes | `["a"]`, `["PING"]` |
| `*1048577\r\n` | no / yes | `unauthenticated multibulk length` / `invalid multibulk length` |
| `*2147483647\r\n`, `*2147483648\r\n` | no | `unauthenticated…`, `invalid multibulk length` |
| `*2\r\n$16385\r\n`, `*2\r\n$536870913\r\n` | no | `unauthenticated bulk length`, `invalid bulk length` |
| `*` or `*2\r\n$` and 70,000 digits without end | both | `too big mbulk count string`, `too big bulk count string` |
| inline of 64 KiB + 1, with and without its end | both | `too big inline request` |
| `max_request` 65,536: request of exactly that many bytes, and one more | yes | accepted; `request too large`, at the header that exceeds it |

  In `tests/reply.rs`: for each kind of `Reply` the exact bytes in RESP2 and RESP3 (map flat in RESP2, `Null` is `$-1\r\n` and `_\r\n`, `NullArray` is `*-1\r\n` and `_\r\n`, `Verbatim` is a bulk in RESP2 and `=8\r\ntxt:abcd\r\n` in RESP3);
  an `Error` with `0xff`, CR and LF keeps the first and has the others as spaces; `encoded_len` equals the number of bytes written, and is at most `stop` plus one piece when it stops early; a nested reply filled with `max` 1, 7 and 65,536 gives the same bytes; 10,000 times the same 1 MiB `Bytes` never makes `out` larger than `max` + 64 KiB.
  In `fragmentation.rs`: expected values for frames recorded from Redis (`$-1`, `*-1`, `_`, nested map with a null) are written by hand; with `unlimited()` a string over 512 MiB in its header is not refused, an array of 1,048,577 integers decodes, a frame larger than a limit that `with_max_frame_size` would refuse decodes, and a length that overflows `usize` is an error.
- [ ] **Step 2:** Run `cargo test -p trove-protocol --locked`. Expected: does not compile.
- [ ] **Step 3: Implement.** The parser keeps the arguments read so far and the bytes consumed, so nothing is scanned twice, and lets the list grow as arguments arrive. `ReplyWriter` keeps a stack of iterators and copies large strings piece by
  piece. `RespDecoder::unlimited()` has no limit on elements, strings or frame size and uses checked arithmetic; `new()` keeps its limits for other users.
- [ ] **Step 4:** Run `cargo test -p trove-protocol --locked` and `cargo check --workspace --all-targets --locked`. Expected: pass.
- [ ] **Step 5: Commit** `feat(protocol): request parser and piecewise reply encoding`.

### Task 4: The recorded command list

**Files:**
- Create: `src/contract/commands-7.2.17.json`, `src/contract/support.csv`, `trove-core/src/metadata.rs`, `trove-test/src/oracle.rs`, `trove-test/src/bin/record-contract.rs`, `trove-test/tests/contract.rs`, `trove-test/tests/contract_recording.rs`
- Modify: delete `trove-core/src/server.rs` and both its lines in `lib.rs`, and the four old modules of `trove-test` with their lines in its `lib.rs`; `trove-core/Cargo.toml` (dev: `tokio`, `tempfile`; otherwise only `trove-protocol`, `trove-storage`, `bytes`, `parking_lot`, `rand`, `serde_json`, `sha2`, `subtle`, `tracing`; build: `cc`), `trove-test/Cargo.toml` (`trove-core`, `trove-protocol`, `trove-storage`, `tokio`, `bytes`, `tempfile`, `serde_json`, `anyhow`)

**Interfaces:**
- Produces: `oracle::Redis::start(password: Option<&str>) -> Redis { port: u16 }` (docker run with `--save ''` and a random port on 127.0.0.1, stopped on drop); `oracle::Conn::{connect(port), send(&[&[u8]]), read() -> (Vec<u8>, RespFrame)}`;
  `metadata::{find(name: &[u8]) -> Option<&'static Command>, find_sub(&Command, name) -> Option<&'static Command>, all()}`, `Command { name, arity: i64, flags: Vec<String>, info: Reply, docs: Reply, subcommands }`.
- JSON: one object per command name, sorted, with `info` and `docs` as recorded in RESP3. A reply is an array: `["+", text]`, `["$", text]`, `[":", n]`, `["*", [..]]`, `["~", [..]]`, `["%", [[k, v], ..]]`, `["_"]`. Subcommands, flags and categories are sorted; everything else keeps its order.
- `support.csv`: `name,status,feature,owner,mode,cases`; `name` is `GET` or `CLIENT ID`, `status` is `supported` or `planned`, `owner` is the team in the PRD backlog, `cases` is separated by `;`, and is `refused` for planned rows.

- [ ] **Step 1: Write the failing contract test:** `every_command_has_one_complete_row`, plus `a_missing_row_is_named`, which removes `GETEX` from the parsed rows and expects the error text to contain `GETEX` (AC001.1, AC001.2).
- [ ] **Step 2:** Run `cargo test -p trove-test --test contract --locked`. Expected: FAIL, files missing.
- [ ] **Step 3: Implement** recorder and metadata, starting with a JSON file that holds `[]`, because `trove-core` compiles it in; record the JSON, and write `support.csv` with the status of the spec's command list; rows of commands not built yet stay `planned` until their task.
  `contract_recording.rs` (`#[ignore]`, needs Docker) records again and compares.
- [ ] **Step 4:** Run the contract test, and `cargo test -p trove-test --test contract_recording --locked -- --ignored`. Expected: both pass; recording twice gives identical files.
- [ ] **Step 5: Commit** `feat: record the command list of Redis 7.2.17`.

### Task 5: Engine, connection commands and the first data commands

**Files:**
- Create: `trove-core/src/{engine,session}.rs`, `trove-core/src/commands/{mod,connection,strings,keys,server}.rs`, `trove-core/tests/engine.rs`
- Modify: `trove-core/src/lib.rs`

**Interfaces:**
- Consumes: Tasks 1 to 4.
- Produces:

```rust
pub struct EngineConfig { pub password_sha256: Option<[u8; 32]>, pub max_memory: usize, pub max_clients: usize, pub port: u16, pub config_file: String,
                          pub max_value: usize /* 512 MiB; only tests lower it */ }
pub type Clock = Arc<dyn Fn() -> u64 + Send + Sync>;
impl Engine { pub fn new(keyspace: Keyspace, config: EngineConfig, clock: Clock) -> Self;
    pub fn connect(&self) -> Session;                                   // new id, logged in if there is no password
    pub fn execute(&self, session: &mut Session, args: &[Bytes], pending: Option<Appended>) -> Outcome;
                                                                        // pending: highest position the unsent replies wait for; if it is lost, checked under the lock, nothing runs and the outcome is Drop
    pub fn sweep(&self) -> bool;                                        // true if the limit was reached: call again at once
    pub fn stop(&self);                                                 // takes no lock; from then on `execute` runs nothing and returns no reply and `Close`
    pub fn journal(&self) -> &Arc<Journal>; pub fn stats(&self) -> &Stats; }
pub enum After { Continue, Close, Drop /* at once, unsent replies are lost */, Shutdown }
pub struct Outcome { pub reply: Option<Reply>, pub version: RespVersion, pub wait: Option<Appended>, pub after: After }
// commands/mod.rs
pub type Handler = fn(&mut Ctx<'_>, &[Bytes]) -> Result<Reply, Reply>;  // Err: an error reply, changes are discarded
pub struct Ctx<'a> { pub now: u64, pub session: &'a mut Session, pub changes: Vec<BatchEntry>,
    pub after: After, /* Continue unless the handler sets it; with Drop and Shutdown the returned reply is not sent */ /* db(), engine config and stats */ }
```

- [ ] **Step 1: Write the failing tests** in `tests/engine.rs`, with a helper that runs a line and returns the RESP2 bytes, and a clock in an `AtomicU64`:
  - `checks_come_in_order`: not logged in: `NOPE` gives unknown command, `GET` without arguments the argument-count error, `GET a` NOAUTH; after a journal failure the first two stay and, once logged in, `GET a` gives MISCONF (spec, Journal errors). AUTH, HELLO, INFO, QUIT, RESET and SHUTDOWN still work, all with `wait == None`.
  - `a_failed_append_drops_the_connection`: fault `append=enospc`; SET gives `reply: None, after: Drop`; the key is not in memory (the test keeps the `Arc<Database>`); another session gets MISCONF.
  - `every_reply_waits`: with `sync=hold`, SET, GET, an unknown command and a wrong SET option all carry the position of the SET; after the journal has failed the same errors have `wait == None`.
  - `failure_during_a_command`, a unit test in `engine.rs` after a SET under `sync=hold`, with its own handler that changes the fault to `sync=eio` and waits for `has_failed`: the outcome still carries the position.
  - `nothing_runs_after_a_lost_write`: SET under `sync=hold`, then `sync=eio` and wait for `has_failed`; PING and SHUTDOWN with the position of the SET as `pending` give `Drop`, and the stop flag is not set.
  - `nothing_runs_after_shutdown`: a successful SHUTDOWN sets the stop flag before the lock is released; a SET that was waiting for the lock is not run.
  - `expired_is_missing`: for a key one ms past its deadline, `GETEX k PXAT 0` gives null and `SET k v PXAT 0` its error, both without a journal entry (GETEX from Task 9 on).
  - `error_replies_change_nothing`: `SET k v BAD` adds no journal entry.
  - `post_and_host_drop`: `POST /` and `host: x` give `Drop` before any other check, also before login.
  - `mset_is_one_entry`: `MSET a 1 b 2 a 3` adds one entry; `GET a` is `3`.
  - `reset_logs_out`: after RESET with a password, `GET a` gives NOAUTH, the database is 0, the version RESP2, the name empty.
- [ ] **Step 2:** Run `cargo test -p trove-core --features faults --locked`. `trove-core` gets the feature `faults = ["trove-storage/faults"]`; only tests that use faults are gated with it. Expected: does not compile.
- [ ] **Step 3: Implement** the engine and PING, ECHO, AUTH, HELLO, SELECT, QUIT, RESET, CLIENT ID | GETNAME | SETNAME | SETINFO, SET and GET with all options, DEL, MSET, MGET, TTL, PTTL, FLUSHALL, INFO and SHUTDOWN. The order in `execute` is the spec's: lock, time, existence, argument count, login, journal, memory, handler, commit, `position()`.
  Whether the journal has failed is read once, right after taking the lock. MISCONF is given at its place in the order, but that one answer decides about `wait` for every reply, also for errors found earlier; a later failure shows up in `wait_durable`.
  Argument counts and `denyoom` come from the metadata. Values are stored as `TroveValue::text(..).detached()`. A value written over an expired key inherits nothing. Password check: `sha2` of the input, `subtle::ConstantTimeEq`.
- [ ] **Step 4:** Run the same command. Expected: pass. Set the rows of these commands in `support.csv` to `supported` only in Task 8, when they have cases.
- [ ] **Step 5: Commit** `feat(core): engine with the first commands`.

### Task 6: The server program

**Files:**
- Create: `trove-cli/src/{lib,settings,listener,connection}.rs`, `trove-cli/tests/{startup,pipeline}.rs`
- Modify: `trove-cli/src/server.rs`, `trove-cli/Cargo.toml` (library target; feature `faults = ["trove-core/faults"]`; dependencies only `trove-core`, `trove-protocol`, `trove-storage`, `tokio`, `bytes`, `clap`, `config`, `serde`, `anyhow`, `tracing`, `tracing-subscriber`, `libc`, `sha2`); delete `trove-cli/src/{config.rs,server/}`

**Interfaces:**
- Produces: `Settings::load(flags: &Flags, env: impl Iterator<Item = (OsString, OsString)>) -> anyhow::Result<Settings>`, with the keys of the spec and two fields that cannot be set from outside: `stall_timeout: Duration` (60 s) and `sweep: bool` (true);
  `Server::start(settings: Settings) -> anyhow::Result<Server>`, `Server { pub port: u16 }`, `Server::stop(&self)`, `async Server::wait(self) -> i32` (exit code), `Server::waiting(&self) -> usize` (groups that were run and wait for the journal);
  `connection::serve(stream: impl AsyncRead + AsyncWrite, ..)`, so that tests can put a whole pipeline into an `io::Cursor`, chained with a `duplex` that stays open: the first read, into a buffer of 64 KiB, then returns all of it for certain.

- [ ] **Step 1: Write the failing tests.** `startup.rs`:
  - unknown key `server.probe_bind`, bad number, and unreadable, folder, empty, newline-only and 16 KiB + 1 password files: `load` or `start` fails, the text names key or file and not the content; 16 KiB works, and `pw\r\n` means `pw`.
  - flags beat environment, environment beats file; `TROVE_CLI_PASSWORD` (also with the byte `0xff`) and `TROVE_TEST_DATABASE_URL` are ignored; `TROVE_NOPE=1` fails.
  - `0.0.0.0:0` without password fails with a text naming `allow_unauthenticated`, and works with it or with a password; `--check-config` exits 0 without opening a port or creating the data folder.
  - `fd_limit(want_clients, segments, limit) -> Option<usize>`: `(10000, 3, 1024) -> Some(821)`, `(10, 3, 100000) -> Some(10)`, `(10, 900, 1000) -> None`.

  `pipeline.rs`, with a raw `TcpStream`:
  - three commands in one write give three replies in order; QUIT after SET: both replies, then the end, and a command after QUIT is not run.
  - S6: with a password, `AUTH` and a SET of 1 MiB in one write work; after RESET the same SET is refused and the connection closed; HELLO 3 in a pipeline changes the encoding from its own reply on.
  - S5: socket buffers of 16 KiB, 1 MiB of `GET k` (value 1 KiB) written before reading: all replies arrive. With `stall_timeout` 1 s a client that never reads is disconnected within 5 s, also if it keeps sending.
  - an idle connection, a request sent in two halves 100 ms apart, and `*0\r\n` followed later by PING all work; a client that closes after half a request ends the connection task.
  - SET, a malformed header and another SET in one write: `+OK`, the protocol error, the end; the second SET is not run.
  - a rotation held by `create=hold` with `segment=4096`, in the real program: confirm one key, set the fault, write 4 KiB, wait for the hit; SIGTERM still ends it with 1 within 15 s.
  - `Group::add(wait)`: with positions from a real journal, after the second and the first, and after the second and `None`, it waits for the second.
  - `max_clients` 2: the third connection gets the error and is closed, and works after one has left.
- [ ] **Step 2:** Run `cargo test -p trove-cli --features faults --locked`. Expected: does not compile.
- [ ] **Step 3: Implement.** One task per connection:
  1. Parse and execute complete requests until none is left or the replies reach 64 KiB by `encoded_len`; keep the highest `wait`. The kept position goes into `execute` as `pending`. `After::Drop` ends it at once; `Close` ends the group; `Shutdown` starts the stop at once, before any waiting, and ends the group. A protocol error is added as the last reply of the group, which then closes.
     If the group is empty, wait for input, the end of input, or the stop; the parser keeps its state.
  2. Wait for the journal; on an error close without sending.
  3. Send with `ReplyWriter::fill`, while `tokio::select!` also reads into the input buffer as long as it holds less than 256 KiB (not logged in) or `max_request_bytes` + 64 KiB. The deadline for `stall_timeout` moves only when bytes were written.

  If `sweep` is set, a sweep task runs every 100 ms until the journal has failed, again at once while `sweep()` is true. Stop: no new connections or requests, the groups already run finish steps 2 and 3, close the journal, exit 0, or 1 if it has failed. Signals are received on a plain thread with its own small runtime, so that blocked
  workers cannot delay them. The first stop request, from a signal, SHUTDOWN or `Server::stop`, calls `Engine::stop` and starts before anything else a plain thread that ends the process with 1 after 10 s unless `wait` has returned; it takes no lock of the engine or journal. SIGTERM, SIGINT and SHUTDOWN all use this path.
- [ ] **Step 4:** Run the same command. Expected: pass. Try it: `cargo run --bin trove-server -- --data-dir "$(mktemp -d)"`, then
  `python3 -c "import socket; s=socket.create_connection(('127.0.0.1',6379)); s.sendall(b'SET a 1\r\nGET a\r\n'); import time; time.sleep(1); print(s.recv(99))"` prints `b'+OK\r\n$1\r\n1\r\n'`.
- [ ] **Step 5: Commit** `feat: trove-server accepts connections`.

### Task 7: Crashes, failures and limits

**Files:**
- Create: `trove-cli/tests/{crash,failure,limits}.rs`; every test here and in Task 6 that sets a fault has `#[cfg(feature = "faults")]`, the others run in both builds. Before a test releases or changes `sync=hold`, it waits for the hit in `FAULTS.hit` as well as for `waiting()`.
- Modify: whatever these tests show to be wrong

**Interfaces:**
- Consumes: `Server` for in-process tests, `env!("CARGO_BIN_EXE_trove-server")` for tests that kill or watch exit codes. `limits.rs` has its own global allocator that counts live and peak bytes.

- [ ] **Step 1: Write the tests.** They are expected to pass if Tasks 1 to 6 are right; to show that they can fail, run each group once against the deliberate breakage named here, then undo it.
  - `crash.rs` (S8): 10 rounds; 20 clients write `SET c<client>:<n> <n>` and `MSET` of three such keys, recording confirmed ones in the test, at least one per round; `kill -9` after a random 100 to 500 ms; restart: every confirmed key has its value, no MSET has one or two of its three keys. Breakage: answer every tenth SET without appending it. (Sending before the sync does not show here, because the kernel keeps the written data; the held-sync test in `failure.rs` catches that.)
  - `crash.rs` (S11): SIGTERM under load: exit 0, confirmed writes are there. With `sync=hold`: exit 1 within 15 s. With the `Cursor` stream and `sync=hold`: one read holds a SET, a GET whose 64 KiB reply ends the group, and a second SET;
    wait until `waiting()` is 1, stop, release: the first two replies arrive, the second SET was not run, also after a restart. Breakage: drop pending groups at stop.
  - `failure.rs` (S9), for `append=enospc`, `append=partial`, `sync=eio`, `create=enospc` (`segment=4096`): the writing client's connection closes without a reply; another gets MISCONF for GET; INFO shows `journal_status:failed` and none of the hidden fields; stop exits 1; after the fault is removed a restart
    has all confirmed keys. Also: with `sync=hold`, SET and a GET of the key from another client: `waiting()` reaches 2, nothing arrives, and both arrive after release; with the `Cursor` stream: SET and PING under `sync=hold`, changed to `sync=eio` once `waiting()` is 1: nothing arrives; two SETs and PING under `sync=hold` and
    `append=enospc@2`: nothing arrives, also after release; a key with a deadline is confirmed, then `sync=eio` is set and only the sweep writes: after `has_failed` the next GET gets MISCONF. Breakage: send before waiting.
  - `failure.rs`: `client_gone_while_waiting`: with `sync=hold` a client sends SET, the test waits for the hit and disconnects; after release the key is there and `connected_clients` goes back.
  - `limits.rs` (S4): `max_request_bytes` 1 MiB: a SET of exactly that many bytes works, one more byte is refused, and a second connection still works. On a server with `sweep: false` the peak of live heap, in one test function that runs the cases one after another, stays below 8 MiB above the value before: for `*1\r\n$536870912\r\n` with `max_request_bytes` 1 MiB (refused); for `*1048576\r\n` with the default limit and no arguments, measured after 300 ms while the connection stays open;
    and, on a server with the default limit and `stall_timeout` 1 s, for `MGET` of one 1 MiB value 10,000 times by a client that does not read, the peak until the server has disconnected it. Breakage: reserve the declared length; encode the whole reply at once (with 50 MiB instead of 10 GiB).
- [ ] **Step 2:** Run `cargo test -p trove-cli --features faults --locked --test crash --test failure --test limits`, with progress output per round. Expected: pass.
- [ ] **Step 3: Commit** `test: crash, failure and limit tests`.

### Task 8: Comparison with real Redis

**Files:**
- Create: `trove-test/src/{case,compare}.rs`, `trove-test/src/cases/{mod,connection,strings,keys,server}.rs`, `trove-test/tests/{cases,compare_selftest}.rs`
- Modify: `trove-test/tests/contract.rs`, `trove-test/Cargo.toml` (adds `trove-cli`), `src/contract/support.csv`

**Interfaces:**
- Produces:

```rust
pub enum Rule { Exact, Unordered, Deadline { step: usize, ttl: Ttl } /* TTL family, checked per server */, Command /* filter and sort */ }
pub enum Protocols { Both, Resp2 }                                  // Both: again after HELLO 3
pub enum Send { Args(Vec<Vec<u8>>), Raw(Vec<u8>) }                  // Raw: malformed, inline and unfinished requests
pub enum Covers { Nothing, Success(&'static [&'static str]) /* options it uses */, WrongCount }
pub struct Step { pub conn: u8, pub send: Send, pub rule: Rule, pub covers: Covers, pub with_next: bool /* sent in one write with the next */ }
pub enum Body { Steps(Vec<Step>), Own(fn(&mut Own) -> Result<(), String>, Vec<(Vec<Vec<u8>>, Covers)>) }
pub struct Own { /* opens connections to either server by number, or to a Trove server of its own; sends and reads; gives the time; checks the declared requests it sends */ }
pub struct Case { pub name: &'static str, pub password: bool, pub protocols: Protocols, pub body: Body }
pub fn all() -> Vec<Case>;
pub fn run(case: &Case, trove: u16, redis: u16) -> Result<(), String>;   // Err: case, requests, both replies; AUTH and HELLO with AUTH only by name
```

- [ ] **Step 1: Write `compare_selftest.rs`** without Docker, with two small scripted TCP servers: null against empty string fails and the text names the case and shows both replies; a PTTL 900 ms too high fails; the password in an `AUTH` or repeated `HELLO 3 AUTH` never appears in the text; `KEYS` in another order passes, and with a key missing fails; a `Success` step with a closed connection, or with an end inside a reply, fails; so does an `Own` case that declares INFO as a success and gets an error.
- [ ] **Step 2: Implement** the runner. `Conn::read` returns `Option`: `None` is the end of the connection, which is compared like a reply; an end inside a reply is a failure. A `Success` step needs a complete reply that is no error, `WrongCount` the argument-count error;
  a declared request of `Own` must have been sent, and its reply gets the same check. Only a successful SHUTDOWN has no reply: it counts after its case has seen the closed connection, exit code 0 and the data. Before login the runner reads each reply before the next request, except in cases about short pipelines. Before each run of a case, so also before its RESP3 run, a separate, logged-in connection sends FLUSHALL to both servers, and the case gets new connections. `password` cases use a second pair of servers and run as `Resp2` unless they log in themselves with HELLO 3. `tests/cases.rs` is `#[ignore]` (Docker), starts each server once, runs all cases and prints `n/m` as it goes.
- [ ] **Step 3: Write the cases** for the commands of Task 5, among them S6's login limits, repeated AUTH, the errors of `SELECT 16`, `SET` with every option and every forbidden pair, SET NX PX that succeeds and fails, with value and TTL read back, `binary` (empty, CR LF, NUL, `0xff` as key and value), `MSET a 1 a 2`, `DEL a a`. An unknown command whose name and argument hold `0xff`. CLIENT ID equal to HELLO's id and different on a second connection, INFO (exactly the sections and fields of the spec, constants, counters that rise by the right amount) and a successful SHUTDOWN with each option on a server of its own
  (no reply, exit code 0, data there after a restart) are `Own`; `SHUTDOWN ABORT`, `SHUTDOWN SAVE NOSAVE` and `SHUTDOWN NOPE` are exact, each followed by PING. A failed login in a pipeline, with AUTH and with HELLO, before and after a successful one, is `Own`, runs on Trove alone, and checks all replies and who is logged in at the end.
- [ ] **Step 4: Extend the contract test** with the rest of the spec's rules: a `supported` row needs a handler, a `Success` step, a `WrongCount` step if its arity forbids some count, and per option token of its recorded docs a `Success` step that lists it and has it in an option's place: the metadata's argument list says which words are options and how many values follow each (test: `SCAN 0 MATCH COUNT` does not cover COUNT, `SET NX v` not NX). Only the cases named in its column `cases` count, and they must exist.
  `Own` is allowed only for the commands of the spec's list for `own` (`SHUTDOWN ABORT`: its error case). `CLIENT` and `CONFIG` need the bare command and an unknown subcommand instead, as soon as one of their subcommands is supported. `planned`
  rows are run through an `Engine` and must give the unknown-command or unknown-subcommand error; handlers without a supported row fail.
- [ ] **Step 5:** Run `cargo test -p trove-test --locked` and `cargo test -p trove-test --test cases --locked -- --ignored --nocapture`. Expected: both pass. Fix Trove where it differs; a difference the spec does not list goes to the user.
- [ ] **Step 6: Commit** `test: compare with Redis 7.2.17`.

### Task 9: All string commands

**Files:**
- Create: `trove-core/src/long_double.c`, `trove-core/build.rs`
- Modify: `trove-core/src/commands/strings.rs`, `trove-test/src/cases/strings.rs`, `src/contract/support.csv`

**Interfaces:**
- Produces: handlers for APPEND, DECR, DECRBY, GETDEL, GETEX, GETRANGE, GETSET, INCR, INCRBY, INCRBYFLOAT, LCS, MSETNX, PSETEX, SETEX, SETNX, SETRANGE, STRLEN, SUBSTR; C: `int trove_add_float(const char *a, const char *b, char out[5200])`, 0 if ok, 1 if not a number, 2 if the result is NaN or infinite. Input has no NUL and at most 5,119 bytes, checked in Rust.

- [ ] **Step 1: Write the cases first,** per command success, errors and each option. Required among them: INCR at the largest number and INCRBY by the smallest (AC009.2); INCRBYFLOAT `0.1`+`0.2`, `3.0e3`+`200`, `1000.1`+`0`, `nan`, ` 1`, `1e4932`+`1e4932`, `0`+`-0`, `5`+`-5`; each failing command is followed by GET and PTTL of its keys, which were given a value and a deadline before: failed INCR; MSETNX with one existing and one missing key, in both orders; GETDEL, GET, PTTL (AC009.1);
  GETEX with every option, `PXAT 0` on a live and on a missing key; GETRANGE `-1 0`, `5 1`, `-100 100`; SETRANGE with offset 0 and an empty value on a missing key, and beyond 512 MiB; APPEND beyond 512 MiB is tested in `engine.rs` with a lower `max_value`; LCS with LEN, IDX, MINMATCHLEN, WITHMATCHLEN in RESP2 and RESP3.
- [ ] **Step 2:** Set the rows to `supported`; run the contract test and the cases. Expected: FAIL, no handler.
- [ ] **Step 3: Implement.** The C function uses `strtold`, `+` and `snprintf("%.17Lf")`, then removes zeros at the end of the fraction, and the point if the fraction is empty (`3200`, not `32`); like Redis it refuses leading spaces and trailing text. LCS checks its table against 512 MiB before allocating.
- [ ] **Step 4:** Run both again. Expected: pass.
- [ ] **Step 5: Commit** `feat(core): all string commands`.

### Task 10: Key commands and expiry

**Files:**
- Modify: `trove-core/src/commands/keys.rs`, `trove-core/tests/engine.rs`, `trove-test/src/cases/keys.rs`, `src/contract/support.csv`

**Interfaces:**
- Produces: handlers for COPY, EXISTS, EXPIRE, EXPIREAT, EXPIRETIME, KEYS, MOVE, PERSIST, PEXPIRE, PEXPIREAT, PEXPIRETIME, RANDOMKEY, RENAME, RENAMENX, SCAN, TOUCH, TYPE, UNLINK, DBSIZE, FLUSHDB.

- [ ] **Step 1: Write the cases:** RENAME and COPY, each onto a missing and onto a live key with another deadline, with value and TTL of both keys read back, COPY with DB, and with and without REPLACE, `RENAME a a`, `COPY a a`, MOVE onto a live key; EXPIRE family with NX, XX, GT, LT on keys with and without deadline, `PEXPIRE k 0`, `PEXPIRE k 0 XX` on a persistent key, times that overflow; KEYS and SCAN with `*`, `**`, the empty pattern, `[a-\xff]`, on keys including the empty one;
  SCAN with MATCH, COUNT and TYPE (`Own`: follows the cursors of each server and compares the two sets of keys; more than 100 pages is a failure); FLUSHDB with ASYNC and SYNC.
- [ ] **Step 2: Write the engine tests** with a controlled clock (S7): present with PTTL 0 at the deadline, gone and -2 one ms later; -1 for a persistent key; PERSIST, and separately a later deadline, then clock past the old one and `sweep()`: the key survives; 2,500 expired keys vanish after repeated `sweep()` calls, the first two returning true, and `total_keys()` is 0 after
  reopening without a sweep; on an expired key `SET k v NX KEEPTTL`, INCR and APPEND give a key without deadline; a GET of an expired key adds no journal entry.
- [ ] **Step 3:** Set the rows to `supported`; run contract, cases and engine tests. Expected: FAIL, no handler.
- [ ] **Step 4: Implement.** An expired source or destination is missing to every command.
- [ ] **Step 5:** Run them again. Expected: pass.
- [ ] **Step 6: Commit** `feat(core): key and expiry commands`.

### Task 11: Server commands and the memory limit

**Files:**
- Modify: `trove-core/src/commands/server.rs`, `trove-core/src/engine.rs`, `trove-core/tests/engine.rs`, `trove-test/src/cases/server.rs`, `src/contract/support.csv`

**Interfaces:**
- Produces: handlers for COMMAND, COMMAND COUNT | INFO | DOCS, CONFIG GET, TIME.

- [ ] **Step 1: Write the cases:** COMMAND, `COMMAND INFO GET ACL GET NOPE` and `COMMAND DOCS GET ACL` with rule `Command`; COMMAND COUNT, CONFIG GET (exact name, pattern, several, unknown) and TIME (between send and receive time) as the spec's rules say. In `compare_selftest.rs`, the rule `Command` fails for an extra command of Trove, for COMMAND INFO replies in another order,
  for a missing null and for a changed key position; only the reference's reply is filtered.
- [ ] **Step 2: Write the engine tests** (S10): with one key stored and `max_memory` equal to the estimate, which is checked to be above 0, SET works, after it SET gives OOM, GET, DEL and RENAME to a longer name work, and SET works again after enough DELs; a wrong SET option above the limit gives OOM; an expired key causes OOM until `sweep()`, and not after; `7`, `007`, `+5`, `-0` give the same GET, STRLEN and `used_memory` after reopening.
- [ ] **Step 3:** Set the rows to `supported`; run contract, cases and engine tests. Expected: FAIL.
- [ ] **Step 4: Implement**, run again. Expected: pass; every row of the spec's command list is now `supported`.
- [ ] **Step 5: Commit** `feat(core): server commands and memory limit`.

### Task 12: `trove-cli`

**Files:**
- Modify: `trove-cli/src/cli.rs`; Create: `trove-cli/tests/client.rs`

**Interfaces:**
- Consumes: `RespDecoder::unlimited()`. Produces: the program of the spec; `trove-cli ping` exits 0 on PONG.

- [ ] **Step 1: Write the failing tests** against a `Server`: `SET`, `GET` and a missing key print `OK`, the raw bytes and an empty line when stdout is no terminal, as `redis-cli` does; the formatting function for terminals gives `(integer) 1`, `"a\x00b"`, `(nil)`, `1) "a"`, `(error) ERR …`; exit 1 on an error reply and on a refused connection; `shutdown` exits 0, `shutdown abort` 1;
  commands from stdin, one per line with quotes, run in order; `-n 3`, `-3`; a password with NUL and `0xff` from `--password-file` logs in, and one with `0xff` from `TROVE_CLI_PASSWORD`; `auth x` and `hello 3 auth default x` as arguments exit 1 without connecting and without repeating `x`, also in mixed case, with a second `auth`, with `x` like `--secret` or with the byte `0xff`: this is checked on the raw arguments before clap sees them; and work on stdin; `-h` is the host, `--help` names the safe ways.
- [ ] **Step 2:** Run `cargo test -p trove-cli --test client --locked`. Expected: FAIL.
- [ ] **Step 3: Implement** with a blocking `std::net::TcpStream`; no tokio.
- [ ] **Step 4:** Run again. Expected: pass.
- [ ] **Step 5: Commit** `feat: trove-cli`.

### Task 13: Docker, README, CI

**Files:**
- Create: `src/scripts/test-all.sh`, `src/scripts/docker-smoke.sh`, `.github/workflows/ci.yml`
- Modify: `.gitignore` (`/src/data/`, used by the quick start), `src/docker/Dockerfile`, `src/docker/docker-compose.yml`, `src/README.md`, `README.md`

- [ ] **Step 1: Write `docker-smoke.sh`** (S12): `git checkout-index --all` into a temporary folder, so that staged files count, build the image there; `docker run` without arguments stays up; with Compose, under a project name of its own, wait for `healthy` (60 s at most), `trove-cli ping`, SET, restart, GET, `up --force-recreate`, GET; the same with the README's password example, where removing the password file setting keeps the server from starting; run the two commands of the README's quick start there as they
  are written, with PING, SET and GET; the parts run one after another on port 6379, and the script stops at once with a clear message if that port is taken; remove everything it created, and nothing else. Stage the files and run it. Expected: FAIL.
- [ ] **Step 2: Dockerfile and Compose.** Build stage: `musl-dev gcc`, copy manifests, `crates/` and `contract/`, `cargo build --release --locked -p trove-cli`; the fake dependency build goes. Runtime stage: both programs, user `trove`, `/var/lib/trove` with mode 0700, `EXPOSE 6379`, `ENTRYPOINT ["trove-server"]`, no `CMD`. Compose: the service `trove` as in the spec, with `stop_grace_period: 30s` and no dependency;
  `postgres` and `console` in the profile `planned`.
- [ ] **Step 3: README.** Quick start with `cargo run --bin trove-server -- --data-dir ./data` and `cargo run --bin trove-cli -- ping`; settings table; environment names `TROVE_SERVER__BIND_ADDRESS`; the accepted limits of the spec in plain words; "development preview". The sections on the management API and the console are marked as planned.
- [ ] **Step 4: `test-all.sh`.** Fails if Docker is missing. Runs `check-names.sh`, `test-check-names.sh`, `cargo test --workspace --locked --no-fail-fast` without and then with `--features trove-cli/faults`, the ignored Docker tests by name (`contract_recording`, `cases`, and the migration test with an empty PostgreSQL container), `docker-smoke.sh`. Prints a heartbeat every 60 s, stops after 45 minutes, and exits with 1 if any part failed, naming it.
  `ci.yml` runs `check-names.sh` and `test-all.sh` on every push, on `ubuntu-24.04`.
- [ ] **Step 5:** Codex review of the whole branch against the spec, exhaustive; act on it. Stage everything, then run `test-all.sh` with a cron job. Expected: `EXIT=0` (S13 included). Go through S1 to S13 and name the test for each.
- [ ] **Step 6: Commit** `feat: Docker image, README and CI for the server`.

## Where each criterion is tested

| Criterion | Task | Criterion | Task |
|---|---|---|---|
| S1 | 4, 8 | S8 | 1, 7 |
| S2 | 8 to 11 | S9 | 1, 7 |
| S3 | 3, 6, 8, 12 | S10 | 2, 11 |
| S4 | 3, 7 | S11 | 7 |
| S5 | 6 | S12 | 13 |
| S6 | 3, 6, 8, 12 | S13 | 13 |
| S7 | 2, 10 | | |
