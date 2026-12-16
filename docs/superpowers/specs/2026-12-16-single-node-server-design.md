# Single-node Trove server, step 1

Status: approved by the user on 2026-12-16. Size: a project. Depends on: the Trove rename.

## Intent

`trove-server` today prints a line and exits. After this step a normal Redis client can connect, log in
with one password, store and expire strings, and find its confirmed data after a crash.

The user decided on 2026-12-16 to build the server in three steps, each with its own spec:

1. **This one:** a usable server with one password, strings, keys, expiry and a crash-safe journal.
2. Users and permissions: the ACL commands and the ACL file.
3. Eviction, random comparison with Redis, stricter crash recovery.

Milestone A of the PRD is complete only after step 3. This step works on F001, F002, F005, F006, F009, F023
and F027 and claims only these acceptance criteria: AC001.1, AC001.2, AC005.1, AC005.2, AC009.1, AC009.2, AC023.2, AC027.1
and AC027.2.

## Goals

1. Serve the commands below with the replies of Redis 7.2.17.
2. Never confirm a change that is not yet synced to disk.
3. Safe by default: not reachable from the network without a password.

## Non-goals

- Everything planned for steps 2 and 3, and all other data types, transactions, pub/sub, Lua, replication,
  TLS, PostgreSQL, the management API, HTTP health probes and the web console. The existing management code
  returns invented data without a login, so this server does not start it.
- Snapshots and journal compaction. The journal only grows, and start-up time with it. Performance targets.

**Accepted limits of this step**, all to be stated in the README, which calls the server a development preview:

- Above `max_memory` commands that can add data are refused (see Memory); nothing is evicted. Expired keys count until they are removed, so a
  SET may be refused although GET already says that the old key is gone.
- Crash recovery is the existing one. It tells an unfinished last journal entry from damage by its shape and by
  the COMMITTED file, which is not synced itself. After a power loss, a confirmed last entry that was damaged so
  that it looks unfinished is therefore archived and removed instead of stopping the start.
- A failed write, sync or creation of a journal segment, a full disk included, disables the server until the cause is removed and it is restarted. The restart itself needs some free space.
- `max_memory` limits the stored data only. Writing a large value needs several temporary copies of it. A start reads whole segments and copies their entries, so it can need several times the size of
  the largest segment on top. Replies that wait for slow clients keep the values they hold, also after these were overwritten or deleted.
- Every journal segment needs an open file, at start too. A new one begins before the entry that would take the current one past
  128 MiB, so a segment can be smaller or, with one large entry, larger. When the limit of open files is reached,
  the journal fails or the server no longer starts, until the limit is raised.
- An expired key is hidden at once but removed from memory a moment later. If the clock is set back in between, also across a
  restart, it is visible again.

## Approaches

1. **One engine with one lock, commands run one at a time (chosen).** Same model as Redis, so atomicity and
   ordering follow directly. Waiting for a write to be synced happens outside the lock, so many clients share one fsync. Only the change
   to a new journal segment syncs inside it and holds up everyone.
2. Independently locked shards. Faster, but commands on several keys need ordering across shards.
3. Wrapping an existing embedded store. Loses control of expiry and the journal that replication needs.

## Structure

| Unit | Responsibility |
|---|---|
| `trove-protocol` | New request parser; encoding of replies for RESP2 and RESP3 |
| `trove-storage` | Existing journal and keyspace with the small changes listed below |
| `trove-core` | Command table with handlers, the engine, the state of a connection |
| `trove-cli` | The programs `trove-server` (settings, listener, connections, shutdown) and `trove-cli` |
| `trove-test` | Comparison with real Redis |

The unused files in `trove-cli/src/server/` are deleted. They are not compiled today.

## Running a command

1. With the engine's lock held, the engine reads the clock once and uses that time for the whole command.
2. Checks, in this order: the command exists; the number of arguments; the connection is logged in (AUTH, HELLO,
   QUIT and RESET do not need that); the journal works; memory (see Memory).
3. The handler reads the keyspace and returns a reply and a list of changes. It changes nothing itself.
4. All changes of a command go into one journal batch, which is applied to memory after it was appended. So a
   command happens completely or not at all, also after a crash. An error reply comes without changes.
5. The engine notes the journal position of that moment. The connection may keep the lock for its next command (see Turns).
6. Before the reply is sent, the connection waits until that position is synced. This applies to reads too, so
   nobody sees data that a crash could undo. Other sync policies of the storage crate are not offered.

**Pipelines.** A connection runs the complete requests it has received, one after another, until none is left or
the collected replies reach 64 KiB. Then it waits once, for the highest position that any of them needs, and sends
them. A later command that needs no wait does not cancel the wait of an earlier one. Replies are encoded and sent in pieces of about 64 KiB, and values in them are shared with the
keyspace, so `MGET k k k …` with a large value needs little memory.

**Turns.** A connection that has run requests for 0.2 ms releases the engine's lock and gives others the chance to run, then goes on with
the same collection of replies. Nothing is sent or waited for because of this. The time is checked between two requests, so one
slow command still takes as long as it takes. See `2026-12-16-overload-fairness-design.md`.

While replies are being sent, the connection goes on reading, but not running, requests. So a client can
send a long pipeline before it reads, as long as it fits into that allowance: before every read the connection checks how much unprocessed input it
holds; at 256 KiB without login, or at `max_request_bytes` plus 64 KiB with login, it stops reading until there is
less. What was read before a RESET stays and is run by the rules for the new login state. If a longer pipeline blocks both sides, the next rule ends it. A connection whose client accepts no byte for 60 seconds while replies are waiting is closed.

QUIT, a successful SHUTDOWN and a protocol error (but not `POST` and `Host:`, see Protocol) end the connection. Earlier replies are sent first, then their own if they
have one; nothing after them is run.

**Journal errors.** Every failed append, sync or creation of a segment is final: from then on the journal
accepts nothing, until the restart. Today a full disk and a failed segment creation are not final, which can leave
the journal in a state that recovery refuses.

- A connection whose own append failed, or which waits for a position that can no longer be synced, is closed at once: no reply not yet sent
  is sent, and no further request of it is run. The outcome of those commands is unknown.
- On all other connections, commands that begin afterwards and pass the checks before the one for the journal get `-MISCONF Trove cannot write its journal; commands are disabled until restart`,
  except AUTH, HELLO, INFO, QUIT, RESET and SHUTDOWN. No reply to a command that began after the failure waits for the journal, error replies included. INFO then leaves out the section `keyspace` and the
  fields `used_memory`, `used_memory_human`, `expired_keys`, `keyspace_hits` and `keyspace_misses`, because they could show unconfirmed changes.
- The server keeps running so that the cause can be found, and exits with 1 when it is stopped. If the restart succeeds, all
  confirmed data is there, within the limit on crash recovery above; it refuses, as today, if the disk error left damage that is more than an unfinished last entry. Also, unconfirmed changes may be there too, each one completely or not at all.

A batch that is refused before anything is written (too large, unknown database) is not a journal error. Nor is a failed
write of COMMITTED: as today it is only logged, since the entries themselves are synced by then; at start it still stops the start.

## Commands

- **Connection:** PING, ECHO, AUTH, HELLO, SELECT, QUIT, RESET, CLIENT ID | GETNAME | SETNAME | SETINFO.
- **Strings:** APPEND, DECR, DECRBY, GET, GETDEL, GETEX, GETRANGE, GETSET, INCR, INCRBY, INCRBYFLOAT, LCS,
  MGET, MSET, MSETNX, PSETEX, SET, SETEX, SETNX, SETRANGE, STRLEN, SUBSTR.
- **Keys:** COPY, DEL, EXISTS, EXPIRE, EXPIREAT, EXPIRETIME, KEYS, MOVE, PERSIST, PEXPIRE, PEXPIREAT,
  PEXPIRETIME, PTTL, RANDOMKEY, RENAME, RENAMENX, SCAN, TOUCH, TTL, TYPE, UNLINK, DBSIZE, FLUSHDB, FLUSHALL.
- **Server:** COMMAND, COMMAND COUNT | INFO | DOCS, CONFIG GET, INFO, TIME, SHUTDOWN.

They support all their options in 7.2.17. Notes:

- Every other command of Redis answers like an unknown command, for example `ACL` and `ACL WHOAMI`, and every other subcommand
  of CLIENT, CONFIG and COMMAND like an unknown subcommand.
- There are 16 databases, 0 to 15. The type `DatabaseIndex`, which turns a higher number into 15, is removed.
- SHUTDOWN accepts `NOSAVE`, `SAVE`, `NOW` and `FORCE` by the syntax rules of Redis. They change nothing, because there are no snapshots.
  `SHUTDOWN ABORT` gets the error of Redis.
- CONFIG GET knows `maxmemory`, `maxmemory-policy` (`noeviction`), `maxclients`, `databases` (`16`), `appendonly`
  (`yes`, since every change is in the journal), `save` (empty) and `port`.
- INCRBYFLOAT calculates and prints with the C type `long double`, as Redis does, in a small C function built with the
  crate `cc`, which is already in `Cargo.lock`. Rust has no such type. This step supports x86-64 only.
- LCS refuses, with the error of Redis, when its table would exceed 512 MiB. APPEND and SETRANGE check the
  resulting length against 512 MiB before they allocate.

**Metadata.** `src/contract/commands-7.2.17.json` is recorded from the pinned image with COMMAND and COMMAND DOCS and
compiled in. Argument counts, flags and the replies of COMMAND come from it. COMMAND and its subcommands show only what
Trove supports. COMMAND INFO with names keeps the order and number of the names asked for, with null for an unknown or unsupported one.

**INFO** supports the sections below, and `default`, `all` and `everything`. Other section names give an empty reply.

| Section | Fields |
|---|---|
| server | `redis_version` = `7.2.17`, `trove_version`, `redis_mode` = `standalone`, `os`, `arch_bits`, `process_id`, `run_id`, `tcp_port`, `uptime_in_seconds` |
| clients | `connected_clients`, `maxclients` |
| memory | `used_memory`, `used_memory_human`, `maxmemory`, `maxmemory_policy` |
| persistence | `loading` = `0`, `journal_status` = `ok` or `failed` |
| stats | `total_connections_received`, `total_commands_processed`, `rejected_connections`, `expired_keys`, `keyspace_hits`, `keyspace_misses` |
| replication | `role` = `master`, `connected_slaves` = `0` |
| keyspace | `dbN:keys=…,expires=…,avg_ttl=…` for each database with keys |

## Protocol

- RESP2 at first; `HELLO 3` switches to RESP3. A reply is encoded in the version active when its command finished.
  HELLO answers the seven entries of Redis, `id` being that of the connection, and, like INFO, identifies as `redis` 7.2.17, since clients choose features by it.
- Requests are arrays of bulk strings, or inline commands of at most 64 KiB with the quoting rules of Redis. Arguments are bytes
  and may hold any value.
- The helpers for AUTH and HELLO in `hello.rs` accept only UTF-8 passwords and build a different reply; they are replaced.
- The request parser is new and separate from the existing decoder, which clients use for replies. That one keeps its
  rules, but its limits of 1,048,576 elements and 512 MiB for a whole reply go, because correct replies can be larger. `trove-cli` may hold a whole reply in memory. A length that overflows when calculating is an error, not a crash, and memory grows only with the data received.
- As in Redis, a request with a count of zero or less is skipped without a reply; the two bytes after an argument are skipped
  without a check; a command named `POST` or `Host:` closes the connection at once, drops replies not yet sent and runs nothing after it, so that a web page cannot
  send commands to a local server.
- Limits: 512 MiB per argument, 1,048,576 arguments, `max_request_bytes` for a whole request, counted as
  received. Without login: 10 arguments of 16 KiB in an array request. Lengths are checked when their header
  arrives, and memory for arguments and for their list grows only with the data received. Each request is checked by the
  login state after the one before it.
- A malformed or too large request gets `-ERR Protocol error: …`, and only its connection is closed. If an argument count
  breaks several rules, the order is: not a number or above 2,147,483,647, then the login limit, then 1,048,576. For a length: 512 MiB,
  login limit, whole request. A header line (`*` or `$`) without an end after 64 KiB is refused too, as in Redis.
- Above `max_clients` a new connection gets `-ERR max number of clients reached` and is closed.

## Expiry

- A key is expired when `now > deadline`. `Deadline::is_expired`, `ttl` and `pttl` and the sweep treat it as expired at `now = deadline` today. All are
  corrected and take the time as a parameter; at the deadline PTTL is 0.
- To every command an expired key is missing, except that DBSIZE and INFO may still count it. Reading one changes nothing. A value
  written over it inherits nothing, so `SET k v KEEPTTL` on an expired `k` gives a key without deadline.
- A background task removes expired keys through the journal: every 100 ms up to 1,000 per database, in batches of at most
  16 MiB of keys (a single longer key gets its own batch), and again at once if it reached the 1,000.
- EXPIRE and its family, and GETEX with a valid time, delete the key at once if the new deadline is `<= now`; the conditions NX, XX, GT and LT are checked
  first. SET stores the value even then. SET and GETEX refuse a time of zero or less and change nothing, but
  GETEX answers null first if the key is missing.

## Memory

`max_memory` (default 0, no limit) limits the estimate that the storage crate keeps. If it is exceeded, commands
that Redis marks `denyoom` get `-OOM command not allowed when used memory > 'maxmemory'.` The limit is soft: one
command may go beyond it, and commands without that mark, such as RENAME to a longer name, still run. Values
that are exactly how a 64-bit number is printed are stored in their compact form from the first write on, by the rule recovery already uses (`007` and `+5` stay text), so that the estimate and STRLEN are the same after a restart.

## Login

- The only user is `default`. Its password is the content of `password_file` as bytes, without one final line end. It has 1
  byte to 16 KiB; an empty or longer one stops the start. Without the setting no password is needed. AUTH and HELLO behave like
  Redis with the same `requirepass`.
- The password is compared in constant time, as a SHA-256 hash. Passwords and command arguments are never logged.
- Without a password, the server refuses to start on an address that is not loopback, unless `allow_unauthenticated = true`.

## Settings

TOML file, then environment, then flags; the later one wins. An unknown key or bad value stops the start before the
port opens and is named. Environment names follow the pattern `TROVE_SERVER__BIND_ADDRESS`; `TROVE_CLI_PASSWORD` and
`TROVE_TEST_DATABASE_URL` are ignored. All settings that do nothing yet are removed.

| Key | Default |
|---|---|
| `server.bind_address` | `127.0.0.1:6379` |
| `server.data_directory` | `/var/lib/trove` |
| `security.password_file`, `security.allow_unauthenticated` | none, `false` |
| `limits.max_memory`, `.max_clients`, `.max_request_bytes` | `0`, `10000`, `1073741824` (64 KiB to 1 GiB) |
| `logging.level` | `info` |

Flags: `--config`, `--bind`, `--data-dir`, `--check-config` (validates and exits).

**Open files.** Like Redis, the server raises its own limit of open files as far as it may. If that is not enough for
`max_clients`, the existing journal segments and a reserve of 200, it lowers `max_clients` with a warning, and refuses to start if not even one
client fits. The reserve is for new journal segments and everything else the server opens; it does not last forever.

**Start:** read the settings, lock and recover the journal, open the port. Any failure exits with 1 and one clear line.
**Stop** (SIGTERM, SIGINT, SHUTDOWN): accept nothing new, run no further requests, finish the running command, sync, send the replies of all commands that were run, and
close the journal, exit 0. A client that does not read cannot hold this up (accepted by the user on 2026-12-16): one that takes nothing for 2 seconds, or is not done 7 seconds after the stop began, loses the rest of its replies. A client that
reads steadily but slower than roughly 0.7 MB/s may be cut somewhat before the 7 seconds, because the system reports a full send buffer as writable only once a good part of it is free. If the stop takes more than 10 seconds or the journal fails, the process ends with 1. The time limit must work while a sync hangs: closing or dropping the journal waits for it, so
the process is ended without either.

## Command-line client

`trove-cli [-h host] [-p port] [-n db] [-3] [command …]`; help is `--help`. It prints replies in the style of `redis-cli`
and exits with 1 on an error reply or a lost connection; after SHUTDOWN a normally closed connection is a success, although the client cannot know how the server ended. Without a command it reads
commands line by line from stdin. The password comes from `TROVE_CLI_PASSWORD` or `--password-file`. AUTH, and HELLO with
AUTH, are refused as arguments, without repeating them, because other users of the machine can see arguments. The refusal cannot undo that,
so `--help` and README name the safe ways: the file, the variable, or the command on stdin.

It differs from `redis-cli` 7.2.17 in these points, accepted by the user on 2026-12-16:
- If SELECT fails and stdin is a file or pipe, the client stops with exit code 1 and does not run the next line, which would otherwise work on the previous database. Typed at a terminal it only shows the error.
- If the database of `-n` or the login from the file or variable fails, it runs nothing and exits with 1. `redis-cli` warns and runs the command anyway.
- Unbalanced quotes on stdin are reported, and the exit code is 1 instead of 0.
- After HELLO with AUTH it prints `OK` instead of the map, and of login errors only known texts, so that no server can make it print the password.
- No prompt, history, `help`, `clear`, `connect`, `restart`, `?`, `:set` or repeat count (`3 ping`); no hiding of a password typed at a terminal; no reconnect.
- Small things: a NUL byte in a line, an empty password variable, `--` ends the options, and doubles are printed as numbers (`1.0` as `1`). No command of this step returns a double; the first one that does must print the server's text.

## Docker and README

- The image holds both programs, runs as the user `trove` and starts without arguments; the old `CMD ["start"]` goes. The build copies `contract/`.
- `/var/lib/trove` exists in it, with mode 0700, and belongs to that user. Compose uses the same path, `trove-cli ping` as health check and a stop time of 30 seconds.
- Inside the container Compose binds to `0.0.0.0:6379` with `allow_unauthenticated`, and publishes the port on `127.0.0.1` only. This is for development:
  other containers in the same Compose network can reach the server without a password. README and a comment in the file say so and show how to set a password file instead of `allow_unauthenticated`, including the health check `trove-cli --password-file <file> ping`.
- PostgreSQL and the console move to the Compose profile `planned`. The service `trove` loses its dependency on PostgreSQL and every setting that no longer exists.
- The README gets a quick start that works, the limits above and the corrected names of the environment variables.

## Storage changes

- Every failed write or sync of a segment and every failed segment creation makes the journal failed, as described above.
- `Journal::position()` returns the token of the last entry, for step 5 of running a command.
- Reading functions and the sweep take the time as a parameter.
- `scan` filters by type too. The cursor moves on past keys that are filtered out.
- `glob_match` compares the bounds of ranges such as `[a-\xff]` as signed bytes, as Redis on x86-64 does, and matches an empty key only with an empty pattern. KEYS and SCAN treat the pattern `*` as "all", so
  it finds the empty key and `**` does not (measured).
- `TroveValue::len` of an integer is its length in text.
- New folders get mode 0700 and new files 0600. At every start the folder that holds the journal segments and all folders above it are synced, also if they existed before,
  before the first write, so that a power loss cannot remove a folder with confirmed data.
- A feature `faults`, used only by tests, makes a chosen append, sync or segment creation fail or wait.

## Comparing with Redis

`trove-test` starts Redis 7.2.17 from `redis:7.2-alpine` by digest
`sha256:2f66de68111e64c3927859f158f8e666066dae2b97d9f82770a6f37a5aa1c335`, without persistence, and `trove-server`. It sends both
the same hand-written cases and compares the raw bytes of every reply. Each case starts with empty databases and a new connection.

- A case names its command, requests, comparison rule per reply, whether the servers have a password, and its protocols. Normally it runs twice, in RESP2
  and, after `HELLO 3`, in RESP3. Cases about HELLO, RESET and requests before login name their own.
- Rules: `exact` is the normal one. `unordered` is for KEYS. `time`
  checks each server by itself: the value must fit the deadline that was set and the send and receive times. `own` is a written expectation for Trove alone.
- Replies of COMMAND are compared in one way: in the reply of Redis, unsupported commands and subcommands are
  removed at every level (null in COMMAND INFO with names); then lists of commands without names, subcommands, flags and categories
  are sorted on both sides, and everything else, key specifications included, must be equal in order. The recording is sorted in the same way
  but always complete: nothing is removed from it.
- `own` is allowed only for these differences: COMMAND COUNT,
  CONFIG GET, INFO, TIME, client ids, a successful SHUTDOWN (on a server of its own), SCAN (each server is asked with its own cursors until it answers 0, so the requests differ, and the keys found are compared as a set), RANDOMKEY, the three stricter limits (1,048,576 arguments, `max_request_bytes`, and 64 KiB for an inline command even if its end has arrived), a zero byte in an inline command or a header line (Redis never answers; Trove runs the command, or refuses the header), and a failed
  login by AUTH or HELLO in a pipeline, which Redis sometimes leaves unanswered and Trove always answers (tested on Trove alone, as a whole conversation that ends with a command showing who is logged in). They are checked for being right, for example TIME
  against the clock, and HELLO's id against CLIENT ID and against a second connection.
- One more difference is allowed, accepted by the user on 2026-12-16, and has no case, because it depends on the C library Trove is built with: INCRBYFLOAT with hexadecimal numbers at the edge of `long double`, as the increment or as the stored value.
  Built against glibc, Trove answers `ERR value is not a valid float` and changes nothing. Redis 7.2.17 (musl) answers `ERR increment would produce NaN or Infinity` for numbers that are slightly too large (from `0x1p16384` to about `0x1p16473`),
  and counts numbers that are slightly too small (from about `0x1.8p-16447` to `0x1.8p-16545`) as 0. Decimal numbers are not affected.
- `expired_keys` in INFO counts only the keys that the background task removes; this too was accepted by the user on 2026-12-16. Redis also counts a key as soon as a command finds it expired. An expired key that is
  overwritten before the background task reaches it is therefore never counted by Trove. INFO is checked as `own`, so no case compares this.
- `src/contract/support.csv` has a row for every command and subcommand in the recorded JSON: name, `supported` or `planned`, PRD feature, owner, mode
  (`standalone`) and, for a supported one, the names of its cases (for a planned one, the test that checks its refusal, which runs on Trove alone and is not a comparison case); flags and version are in the JSON.
  The contract test fails if a row is missing, surplus or incomplete, if a supported one has no handler, no successful case or, where
  one is possible, no case with a wrong argument count, or if an option token in its recorded COMMAND DOCS is named by none of its cases. A case names the options it exercises, and at least one such case per option must be a successful one; only `SHUTDOWN ABORT` has its error case instead. CLIENT and CONFIG only hold subcommands: they
  need no handler or successful case, but a case for the bare command and one for an unknown subcommand. A Docker test records the JSON again and fails if it differs.
- No case looks at DBSIZE or the counts of INFO while an expired key may still be in memory, because Redis and Trove
  remove such keys at different moments. The same goes for cases over the memory limit with expired keys.
- Before login a case reads each reply before it sends the next request, except in short cases about pipelines. Redis disconnects a client that is not logged in once more than about 1 KiB of replies waits beyond
  its fixed buffer; Trove has no such rule.
- On a difference the test prints the case, the requests and both replies, but for AUTH and for HELLO with any AUTH in it only the command name. Passwords in tests are made up.

## Acceptance

`src/scripts/test-all.sh` runs everything, including the tests that need Docker, and fails if Docker is missing.
`.github/workflows/ci.yml` runs it and `check-names.sh` on every push.

| # | Criterion |
|---|---|
| S1 | The contract test passes; removing any row makes it fail and name the command (AC001.1, AC001.2). In the same test, without Redis, every `planned` command or subcommand is refused as described under Commands |
| S2 | All comparison cases pass. Among them, each reading back values and TTLs: SET with NX and PX that succeeds and that fails, RENAME, COPY with and without REPLACE, GETDEL, then GET null and PTTL -2 (AC009.1, directly; the PRD's second path, forwarding, comes with replication); INCR overflow and a failed MSETNX change nothing (AC009.2); INCRBYFLOAT `0.1` plus `0.2`; `KEYS [a-\xff]`; KEYS and SCAN with `*`, `**` and an empty pattern on an empty key |
| S3 | Requests split at every byte position, with NUL and `0xff` in keys, values and the password, behave the same; replies with nulls and nested aggregates recorded from Redis decode, whole and at any split, to values written down by hand (AC005.1) |
| S4 | On a server without other work and with the sweep paused: a request of exactly `max_request_bytes` works, one byte more is refused, and only its connection closes (AC005.2). A declared length beyond a limit is refused before its data arrives; measured from just before that header is sent until the connection closes, the bytes of heap the server holds at one time (counted by the allocator of the test build) peak less than 8 MiB higher. The same holds from before an MGET of 10,000 times the same 1 MiB value until its reply is blocked by a client that does not read |
| S5 | With small socket buffers, a client that sends 1 MiB of GETs for 1 KiB values before it reads gets all replies. One that never reads is disconnected (time shortened by a test setting) |
| S6 | With a password: commands before login are refused, login limits hold before login and after RESET, with the argument counts 1,048,577, 2,147,483,647 and 2,147,483,648 giving the errors of Redis; a header line that never ends is refused before and after login; AUTH followed by a SET of 1 MiB in one pipeline works. A password with NUL and `0xff` works with `trove-cli`. Starting on `0.0.0.0` without a password is refused, and allowed with `allow_unauthenticated` |
| S7 | With a controlled clock: a key exists at its deadline and is gone 1 ms later with PTTL -2, a persistent one has -1 (AC027.1); after PERSIST or a later deadline the key survives a sweep after the old deadline (AC027.2); on an expired key `SET k v NX KEEPTTL`, INCR and APPEND give a new key without deadline; the sweep removes expired keys, also more than 1,000 and beyond its batch size, and after a restart with the sweep paused the number of keys in memory is 0 |
| S8 | `kill -9` while 20 clients write, each write with keys of its own, 10 rounds: every confirmed write is there and no MSET is half there. A journal whose last entry, an MSET, was cut off at any byte opens without any of its keys and with the entry before it (AC023.2) |
| S9 | While a sync is held, neither the write nor a GET of the same key gets a reply; if that sync then fails and a PING follows in the same pipeline, the connection closes without any of the replies; the same for two SETs and a PING in one pipeline when the append of the second fails while the sync of the first is held. After a failed append, sync or segment creation, disk-full included, replies that need an unsynced position are never sent (those whose position was synced before may be), later commands get MISCONF, also when only the sweep was writing, INFO answers without the hidden fields, stopping exits with 1, and after the cause is removed a restart has all confirmed data (the test injects failures that leave nothing or an unfinished entry) |
| S10 | On Trove alone, with a controlled clock and the sweep under control of the test: over `max_memory` SET gives OOM, while GET and DEL work, and deleting enough live keys makes SET work again; exactly at the limit SET works, and RENAME to a longer name works above it; an expired key still in memory causes OOM until the sweep has run, and not after it; GET, STRLEN and `used_memory` are the same after a restart, for `7`, `007`, `+5` and `-0` too |
| S11 | SIGTERM under load exits with 0, in a test that stops the server at a known point every command that was run has its reply and a waiting one is not run, and every confirmed change is there after a restart; with a held sync it exits with 1 within 15 seconds |
| S12 | The README quick start works as written. The image builds from a clean checkout, becomes healthy under Compose, with and without the password example, and keeps its data after a restart |
| S13 | `check-names.sh` and all earlier tests pass |

## Left to the builder

Internal names not given here, how handlers are grouped into files, log wording, and the layout of `trove-cli` output beyond
what users of `redis-cli` expect.
