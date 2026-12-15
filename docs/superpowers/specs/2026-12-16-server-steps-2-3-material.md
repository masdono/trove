# Server steps 2 and 3: material, not a spec

Status: **not approved and not to be built from.** On 2026-12-16 the user split the server into three steps.
Step 1 has its own spec, `2026-12-16-single-node-server-design.md`, which wins wherever the two differ.
This is the former full spec, kept as a source for the specs of step 2 (users and permissions) and
step 3 (eviction, random comparison, stricter crash recovery). After 20 review rounds these findings were open:

1. Recovery rewrites COMMITTED starting with the first slot; a second power loss can leave only the outdated one.
   The invalid or older slot must be written first.
2. Cases on a fresh connection that is not logged in cannot run in RESP3; cases need to name their protocols.
3. PRD section 4 and AC024.1 want an incomplete tail archived before it is cut off; this text drops the archive.
4. Recovery on a full disk cannot always succeed, since marker, permissions or a segment may need writing.
5. A command without effects whose eviction failed has two contradicting outcomes; the failure must win.
6. The 16 MiB batch limit must cover eviction too.
7. Eviction must stop as soon as memory is at or below the limit.
8. The full-disk tests must say which append fails.
9. Only files that Trove recognises as its own may get new permissions; no links.
10. `trove-cli` must refuse passwords in its arguments (solved in step 1).
11. Random sequences must exclude request forms, not whole commands.
12. TIME and client ids need validity checks, not only exemption (solved in step 1).
13. The exact-size request tests need a valid command and a padding argument.
14. Tests that depend on how requests are grouped need a deterministic barrier.

## Intent

`trove-server` today prints a line and exits. After this work a normal Redis client can
connect, log in, store and expire strings, and find its confirmed data after a crash.
It is the first usable Trove, and the base for collections, transactions, scripting and
replication in later milestones.

PRD source: Milestone A features F001, F002, F005, F006, F009, F023 and F027. Three small parts of
Milestone B are included on purpose, without claiming those features as done: the CLIENT
subcommands and RESET that client libraries send on connecting (F007), the background removal of
expired keys (F028), and the memory limit with its eviction policies (F029). The storage code for the last
two exists and is tested; without them the server would grow until the system kills it.

## Goals

1. Serve the commands listed below with the replies of Redis 7.2.17.
2. Never confirm a change of data that a crash can lose.
3. Safe by default: not reachable from the network without a password.
4. Prove compatibility by running the same requests against the real Redis 7.2.17.

## Non-goals

- Lists, hashes, sets, sorted sets, streams, pub/sub, MULTI/EXEC, WATCH, Lua, blocking commands.
- Replication, clustering, TLS, PostgreSQL, the management API and the web console. The existing
  management code returns invented data without a login, so this server does not start it.
- Snapshots and journal compaction. **Consequence:** the journal only grows, and start-up
  time grows with it. `INFO persistence` shows its size. This server is therefore a
  development preview, not a production release.
- Single-entry journal reads without loading the segment. Nothing here reads single entries;
  replication will need it.
- Performance targets. None are claimed.

## Approaches

1. **One engine, one lock, commands run one at a time (chosen).** Same model as Redis, so
   atomicity and ordering follow directly. Waiting for a write to become durable happens outside
   the lock, so many clients share one fsync. Exception: starting a new journal segment syncs
   the old one inside the lock, once per 128 MiB written.
2. Split the keyspace into independently locked shards. Faster on many cores, but every
   multi-key command needs cross-shard ordering, and journal order must match memory order.
   Can come later behind the same `Engine` interface.
3. Wrap an existing embedded store. Loses control of expiry, ordering and the journal format
   that replication needs.

## Structure

| Unit | Responsibility |
|---|---|
| `trove-protocol` | Frames to bytes and back. New: RESP2/RESP3-aware encoding, inline commands |
| `trove-storage` | Journal, keyspace, expiry, eviction. Small additions listed below |
| `trove-core::command` | Command table: name, metadata, handler |
| `trove-core::engine` | Runs one command: access check, effects, commit, reply |
| `trove-core::acl` | Users, rules, checks, ACL file |
| `trove-core::session` | Per-connection state: user, database, protocol, name, id |
| `trove-cli::server` | Settings, listeners, connections, shutdown, probes |
| `trove-cli::cli` | Command-line client |
| `trove-test` | Differential runner against real Redis |

The unused files in `trove-cli/src/server/` are replaced. They are not compiled today.

## Running a command

1. The connection parses one request and hands `(session, arguments)` to the engine.
2. The engine takes its lock, then: finds the command, checks argument count, checks login and
   ACL, checks that the journal works (see Journal failure), frees memory if over the limit (see
   Memory; not for AUTH, HELLO, QUIT and RESET, which run before login), runs the handler. A command refused by an earlier check frees nothing. Errors that only
   the handler finds, such as a wrong option, come after this step: what was freed stays freed, and OOM
   comes first, as in Redis.
3. A handler reads the keyspace and returns a reply plus a list of effects (set, delete, flush).
   Handlers never change anything themselves. An error reply can have effects too: `RENAME old new`
   with an expired `old` answers "no such key" and still deletes `old`. So reply and effects are
   returned side by side, and effects are committed whatever the reply is. If that fails, the failure
   replaces the reply.
4. If there are effects, all of them go into one journal batch and are applied together with
   `Keyspace::commit`. A command is therefore all or nothing, also after a crash.
5. The engine returns the reply and the journal position at that moment, and releases the lock.
6. Before replies are sent, the connection waits until that position is synced to disk. The weaker sync
   policies of the storage crate are not offered: the PRD wants separate approval for them. This applies to reads too, so nobody sees data that a crash could undo. Replies made after
   the journal has failed for good (MISCONF and the commands allowed then) do not wait; see there.

ACL changes are not in the journal. As in Redis they last until the server stops, unless ACL SAVE wrote them
to the ACL file; without such a file they cannot be kept. README says so. ACL changes run under the same lock: once `ACL SETUSER` is answered, no later command uses
the old rules.

**Pipelines.** Complete requests in the input buffer are run in order until none is left or the
replies collected so far would encode to more than 64 KiB. Then one wait and one write send
them, and only after that the next requests run. So at most 64 KiB plus one reply are pending per
connection. Replies are encoded piece by piece into an output buffer of at
most 64 KiB, which is sent whenever it is full; values are shared with the keyspace, not copied
per occurrence. So `MGET k k k …` with a large value costs little memory even for a slow reader.
While a reply is being written, input is still read into the input buffer, up to `limits.max_request_bytes`
plus 64 KiB, but not run; on a connection that is not logged in, only up to 256 KiB. After a RESET what was already read stays and is run in order, but nothing more is
read while more than 256 KiB are waiting. Without reading ahead a client that sends a long pipeline before it reads would block both
sides. A pipeline that is larger than this and is not read by its client runs into the next rule. If a reply makes no progress for 60 seconds, the connection is closed. Values that only unsent
replies still hold are not counted in the memory limit; a client that keeps reading slowly can
hold them for long, as in Redis with its default settings.

Each request is parsed and run before the limits of the next one are checked, because AUTH and RESET
change them. Replies own or share only their own data; they must not keep a whole request buffer
alive, and a large reply is never encoded completely before sending starts.

Some requests end the connection: QUIT, a permitted and valid SHUTDOWN, a protocol error, and a command that
deletes or reloads its own user. Nothing after them is run. Replies collected before them are sent after
their wait, then the reply of the request itself if it has one, then the connection is closed. A
connection closed by a command of another client finishes the command it is running, and its unsent
replies are dropped.

A group of replies waits for the highest position any of them needs. An INFO or a MISCONF reply in the group
does not lower it: if that position is not reached, the whole group is dropped.

**Journal failure.** After a failed write or fsync the outcome of unconfirmed commands is
unknown: their connections are closed without a reply. Later commands, PING included, get
`-MISCONF Trove cannot write its journal; commands are disabled until restart`, except AUTH, HELLO,
INFO, QUIT and SHUTDOWN, which keep working without freeing memory and without waiting for the journal.
That holds for commands run after the failure. If the wait for a group of pipelined replies fails, the
whole unsent group is dropped and the connection is closed. INFO leaves out
the keyspace section, `used_memory`, `used_memory_human`, `expired_keys`, `evicted_keys`,
`keyspace_hits`, `keyspace_misses`, `journal_size_bytes`, `journal_segments` and `journal_last_index` after a failure, because they could reveal unconfirmed changes. The readiness
probe fails, liveness does not, and the process stays up for diagnosis. Stopping it then exits 1. An fsync that fails because the disk is full
belongs here as well.

A batch counts from the moment it is published, which means applied to memory and given a position to wait
for. The journal keeps the published position apart from the physical end of the file: the flusher confirms, and
replies wait for, published positions only. Publishing and recording a failure take the same short lock: once the failure is recorded, nothing is
published any more, and the sweep ends. Bytes of an append that was under way may already be in the file; they
lie after the boundary and recovery cuts them off. A command without effects that is
running at that moment is answered if its position was already synced, otherwise dropped.

A command that meets the final failure while it runs, in its own append or while keys are evicted or
expired for it, has an unknown outcome: it gets no reply, its group is dropped and the connection is
closed. MISCONF is only for commands that begin after the failure.

**New segment.** If creating a segment or syncing its folder fails because the disk is full (or a quota
is reached), the new file, if there is one, is removed and the folder synced again; if that succeeds it
counts as "full disk during append". Any other error, and any failure while cleaning up, makes the
journal failed. Today the file can stay behind: a smaller entry then
goes to the older segment, and if that one is torn in a crash, recovery refuses to start because it
repairs only the last segment.

**The COMMITTED file is the commit boundary.** It holds the position of the last confirmed entry. After a
group of entries is synced, the file is written and synced too, and only then are the replies sent. It has two slots, each with a counter, the position and a checksum. An update
writes and syncs the first slot and then, with the same counter and position, the second; only after that does it count as done. The valid slot
with the higher counter counts, not the higher position, because a truncation lowers the position; it updates
the file in the same way. So a torn write never touches the only good slot, and when a reply is sent both slots
hold its position: damage to either one later loses nothing. This costs two more syncs per group, shared by
all waiting clients. Before the first segment is created, the file is written with position 0 and
synced together with its folder entry. If writing or syncing it fails, the journal has failed
like with any other fsync. Today it is written without a sync, and a failure is only logged.

**Recovery.** Entries up to the boundary are confirmed: if one is missing or damaged, the start fails, names
file and position, and changes nothing but `LOCK`. Entries after the boundary were never confirmed. All of
them are cut off before anything is replayed, complete ones too and across segments, and the cut is synced.
No copy is made, so no free space is needed. This replaces the existing rules, which guess from the shape of
the damage. If one slot is unreadable, the other one gives the boundary. If COMMITTED is missing or both slots
are unreadable, the boundary is 0 if there is no segment or all segments have length 0; otherwise the start
fails and changes nothing. If the slots differ or one is unreadable, both are written and synced again with the boundary and a
higher counter, after the cut and before the port for clients opens.

**Full disk during append.** If storage rejected the batch, removed its partial record and synced that
removal before anything was applied (today the sync is missing; it must take turns with all other syncs, and
if one of those has failed meanwhile, the journal has failed), the write gets `-MISCONF Trove journal disk is full`, the command has
no effect on data (access times and counts of keys it looked at may have changed), and service continues. Expired or evicted keys that were removed before the command ran
stay removed; that was a separate, completed step. If deleting an expired key the command met
fails for lack of space, the command itself gets the disk-full error, reads included, because
answering "gone" would not be safe. Removals before the handler never cause this error; see Memory. The background sweep logs the error once and tries again at its
next turn. Storage reports this case with its own error, `JournalError::DiskFull`; no
other error may be treated this way.

## Commands

Subcommands that are not listed answer like an unknown subcommand.

- **Connection:** PING, ECHO, AUTH, HELLO, SELECT, QUIT, RESET, CLIENT ID | GETNAME | SETNAME |
  SETINFO.
- **Strings (all of them):** APPEND, DECR, DECRBY, GET, GETDEL, GETEX, GETRANGE, GETSET, INCR,
  INCRBY, INCRBYFLOAT, LCS, MGET, MSET, MSETNX, PSETEX, SET, SETEX, SETNX, SETRANGE, STRLEN,
  SUBSTR.
- **Keys:** COPY, DEL, EXISTS, EXPIRE, EXPIREAT, EXPIRETIME, KEYS, MOVE, PERSIST, PEXPIRE,
  PEXPIREAT, PEXPIRETIME, PTTL, RANDOMKEY, RENAME, RENAMENX, SCAN, TOUCH, TTL, TYPE, UNLINK,
  DBSIZE, FLUSHDB, FLUSHALL.
- **Access:** ACL WHOAMI | USERS | LIST | GETUSER | SETUSER | DELUSER | CAT | GENPASS | SAVE |
  LOAD.
- **Server:** COMMAND, COMMAND COUNT | LIST | INFO | DOCS, CONFIG GET, INFO, TIME, SHUTDOWN.

All options these commands have in 7.2.17 are supported, except: `SHUTDOWN` accepts only
`NOSAVE`, `SAVE` and `NOW` and treats them alike (`SAVE` together with `NOSAVE` is a syntax error, as in Redis), because there are no snapshots;
`CONFIG GET` knows only `maxmemory`, `maxmemory-policy`, `maxclients`, `databases`,
`proto-max-bulk-len`, `appendonly`, `save` and `port`. `appendonly` is always `yes`, because every
change is written to the append-only journal, and `save` is empty, because there are no snapshots; COMMAND LIST FILTERBY MODULE returns
nothing. A successful SHUTDOWN closes the connection without a reply, as in Redis. SWAPDB is left for later because it needs its own journal entry type.

INCRBYFLOAT calculates like Redis on x86-64, with 80-bit numbers (64 bits of mantissa), and prints up to
17 decimals without trailing zeros. Rust's `f64` is not enough: `0.1` plus `0.2` must give `0.3`. LCS
refuses, with the error of Redis, when its work table would exceed 512 MiB.

Commands and subcommands that Redis has and Trove does not yet support get the error Redis gives for
unknown ones: "unknown subcommand" if Trove has the command before it, otherwise "unknown command". Their
rows are `unsupported`, and one test goes through all of them.
Unknown commands get the Redis text: `ERR unknown command 'x', with args beginning with: …`.

### Command metadata

`src/contract/commands-7.2.17.json` is recorded from the pinned image with `COMMAND` and
`COMMAND DOCS`: argument count, flags, ACL categories, key positions and their read/write
meaning, subcommands. It is compiled into `trove-core`. The server takes all metadata from it;
the code only adds handlers.

Static key positions are not enough for access checks: `SET k v` writes, `SET k v GET` also reads.
As in Redis, the key permissions of SET and of other commands whose metadata carries the
`variable_flags` mark are worked out from the arguments before the ACL check.

`src/contract/support.csv` has one row per command and subcommand: name, kind (`command`, `container` or `subcommand`), owner, mode
(`standalone`), PRD feature, `implementation` (`supported` or `planned`) and test names. Flags and
version come from the JSON. A Docker test records the inventory again from the
pinned image and fails if the JSON differs in any name, flag or option, so a command deleted from both
files is noticed too. The test verdict is separate: each run writes
`target/differential/report.csv` with `pass`, `divergent`, `restricted`, `unsupported` or `untested`
per row, the classes of the PRD's compatibility policy. Cases keep their own verdicts; a command
gets the worst of them, in the order `divergent`, `restricted`, `untested`, `pass`, so it passes only
if all its cases pass without restriction. The totals toward parity count `pass` only. `restricted` means a difference this spec
decides on, checked against an expected result. Rows of commands that only hold subcommands (ACL, CLIENT,
CONFIG) have the kind `container` and are not counted in the totals; their cases are the bare command, which is an argument-count error, and an
unknown subcommand. COMMAND is both: it works alone and has subcommands. Any other supported row lists its required cases: one that
succeeds, one wrong argument count where the recorded argument count and
the command's name leave room for one (`QUIT extra` is valid, so QUIT has none), one wrong type or value where the command has such an error, and one
for each option that the recorded COMMAND DOCS names for it. An option is
named by its path of tokens through the nested arguments, for example `SET/condition/NX`. Where the JSON
does not spell out the grammar, as with the rules of ACL SETUSER, `src/contract/extra-options.csv` lists it:
every rule form named under Access control. The contract test derives the options from
the JSON and this list, and fails if a case is missing or was not run. An option Trove refuses (FORCE and ABORT of
SHUTDOWN) needs its refusal as the case. A case may end the connection or the server or change protocol and rules: it
states the expected connection state and what is read back afterwards, if need be on a new connection; for
SHUTDOWN that is exit code 0.

`COMMAND`, `COMMAND COUNT`, `COMMAND LIST`, `COMMAND INFO` and `COMMAND DOCS` all report from one filtered
inventory: the recorded one without unsupported commands and, inside containers such as CLIENT,
without unsupported subcommands. COMMAND and COMMAND INFO without names come in no fixed order, nor do lists of subcommands; recording and
comparison sort them by full name. COMMAND COUNT counts top-level commands. COMMAND INFO with names
answers in the order asked, duplicates included, with a null for an unknown or unsupported name;
COMMAND DOCS with names leaves such names out. ACL rules, ACL CAT, ACL LIST and ACL GETUSER use the complete recorded
inventory instead, so their replies equal those of Redis.

### INFO

`INFO`, `INFO default`, `INFO all`, `INFO everything` and `INFO <section> …` are supported for the
sections below. A section Trove does not have gives an empty reply, as Redis does for unknown ones.

| Section | Fields |
|---|---|
| server | `redis_version` = `7.2.17`, `trove_version`, `redis_mode` = `standalone`, `os`, `arch_bits`, `process_id`, `run_id` (40 hex digits), `tcp_port`, `server_time_usec`, `uptime_in_seconds`, `uptime_in_days`, `executable`, `config_file` |
| clients | `connected_clients`, `maxclients` |
| memory | `used_memory` (the estimate), `used_memory_human`, `maxmemory`, `maxmemory_human`, `maxmemory_policy` |
| persistence | `loading` = `0`, `journal_size_bytes`, `journal_segments`, `journal_last_index`, `journal_durable_index`, `journal_status` = `ok` or `failed` |
| stats | `total_connections_received`, `total_commands_processed`, `rejected_connections`, `expired_keys`, `evicted_keys`, `keyspace_hits`, `keyspace_misses`, `acl_access_denied_auth`, `acl_access_denied_cmd`, `acl_access_denied_key` |
| replication | `role` = `master`, `connected_slaves` = `0` |
| keyspace | `dbN:keys=…,expires=…,avg_ttl=…` for each database with keys |

The test checks that exactly these sections and fields appear, constants exactly, numbers for being
numbers, and that counters change by the right amount after known commands.

## Protocol

- RESP2 by default; `HELLO 3` switches to RESP3. Each reply is encoded in the version that was active
  when its command finished, also within a pipeline; the reply to HELLO itself uses the new version:
  in RESP2 a null is `$-1` (or `*-1` where Redis sends a null array), a map is a flat array, a
  double is a bulk string, a boolean is `:0` or `:1`.
- HELLO answers the seven entries of Redis: `server`, `version`, `proto`, `id` (the connection's), `mode`,
  `role` and `modules` (empty), with text as bulk strings, as a map in RESP3 and a flat list in RESP2. The
  existing builders in `hello.rs` give something else and are replaced.
- `HELLO` and `INFO` identify as `redis` version `7.2.17`, because clients choose features by
  it. `INFO server` adds `trove_version`.
- Arguments are bytes, never text: keys, values and passwords may hold any byte. User names
  and the key and channel patterns of ACL rules may too, except whitespace and NUL, which are refused as
  in Redis, because they would break the ACL file. The
  existing parser, which drops arguments that are not valid UTF-8, is replaced.
- Requests are arrays of bulk strings, or inline commands (as with `telnet`), at most 64 KiB
  per line, with the quoting rules of Redis.
- Every failed AUTH or HELLO AUTH gets its error reply, also within a pipeline, where Redis leaves it out
  if earlier replies are still unsent (`restricted`).
- As in Redis, a command named `POST` or `Host:` (any case) closes the connection at once, without a
  reply, dropping earlier unsent replies and without running what follows. This keeps a web page from sending commands to a local
  server by way of an HTTP request.
- A length line (`*…` or `$…`) that has no line end after 64 KiB is a protocol error, also before login,
  with the error texts of Redis.
- Limits: 512 MiB per argument, 1,048,576 arguments, and 1 GiB for a whole request
  (`limits.max_request_bytes`). Before login: 10 arguments of at most 16 KiB each; as
  in Redis this applies to array requests, while inline commands only have their 64 KiB line limit.
  The whole-request limit counts every byte of the request as received, headers and line ends included.
  A length is checked when its header arrives, before memory is set aside for it. Room
  for the arguments themselves also grows only as they arrive. The argument count and the whole-request limit
  are stricter than in Redis, to protect memory.
- Requests and replies have different rules, so the request parser is separate from the reply decoder that
  `trove-cli` and the tests use; that one keeps refusing lengths below -1. It has no limit for
  strings, elements or the whole reply, because ACL LIST can give a string of more than 512 MiB. It hands out
  large replies and strings piece by piece, and memory grows only with the bytes received.
- As in Redis, a request `*0`, `*-1` or with any other negative count is skipped without a reply and
  the connection stays usable. A negative or missing bulk length inside a request is malformed. The two bytes
  after an argument are skipped without a check, also as in Redis; the reply decoder does check them.
- If several limits are exceeded, the first of these gives the error, as in Redis: an argument count that is no
  number or above 2,147,483,647, then the login limit, then 1,048,576; for a length 512 MiB, then the login limit, then the whole request.
- A malformed or oversized request gets `-ERR Protocol error: …` and only its connection is
  closed.
- Above `limits.max_clients` (default 10,000) a new connection gets
  `-ERR max number of clients reached` and is closed.

## Time and expiry

- A deadline is an absolute time in milliseconds. An existing key is gone when `now > deadline`, as
  in Redis. `Deadline::is_expired` uses `>=` today and is corrected.
- Each command reads the clock once, after it got the engine lock, and uses that time for everything it does;
  if it has to take the lock again (see Memory), it starts over with a new time. The storage
  functions that check expiry take this time as a parameter.
- The EXPIRE family and GETEX delete the key at once when the new deadline is `<= now`, so
  `PEXPIRE k 0` and `PEXPIREAT k <now>` delete. The conditions NX, XX, GT and LT are checked first:
  if they fail, nothing happens. SET stores the value with its deadline, so after
  `SET k v PXAT <now>` the key is still there in that millisecond; SET and GETEX refuse times of
  zero or less and leave the key and its deadline alone. GETEX looks for the key first: on a missing
  key it answers null whatever the time is, unless the syntax is wrong. These differences are those of Redis.
  Errors are found at the same point as in Redis: SET checks its time before it looks at the key, so
  `SET k v PXAT 0` leaves even an expired key in place, while `GETEX k PXAT 0` finds it expired, deletes it and
  answers null.
- When a command looks up a key by name and finds it expired, the deletion becomes part of that
  command's effects, also for reads. Otherwise a clock set back could bring the key to life again
  after a client was told it is gone. SCAN and RANDOMKEY also delete the expired keys they meet,
  SCAN only those that pass its MATCH filter; TYPE is looked at after that (checked on Redis 7.2.17). KEYS only skips them.
- Every 100 ms a background task deletes up to 1,000 expired keys per database, under the
  engine lock and through the journal. Every removal of expired keys that is a step of its own (this task, freeing memory, SCAN,
  RANDOMKEY) works in batches of at most 16 MiB of encoded data; a key too large for that is deleted in a batch of
  its own. It repeats at once after a turn
  that deleted that many, and never after an error, releasing the lock in between. The limit of 1,000 is only for this task: a SCAN or
  RANDOMKEY deletes all expired keys it meets, in batches of the same size. These batches and those of
  eviction are steps of their own, so the rule "one batch per command" is about a command's own effects. Expired keys that a command
  looked up by name, like those of MGET, belong to its own batch whatever its size. If a later batch of a
  SCAN or RANDOMKEY meets a full disk, the earlier ones stay and the command gets the disk-full error.
- When the clock is set back, keys not yet deleted live longer by that amount. Same as Redis.

## Memory

- `limits.max_memory` (default 0, no limit) and `limits.eviction_policy` (default
  `noeviction`), with all eight Redis policy names.
- Before the handler of every permitted command except AUTH, HELLO, QUIT and RESET, reads included: if over
  the limit, one turn of cleaning runs. A turn removes up to 1,000 expired keys or, only if none are left, up
  to 1,000 keys chosen by the policy. A command that Redis marks `denyoom` repeats turns until memory is
  under the limit or nothing is left to remove, releasing the engine lock in between and then starting
  again with its checks; if memory is still over the limit, it gets
  `-OOM command not allowed when used memory > 'maxmemory'.` All other commands run after one turn. The
  background task does the same: after a turn that removed something it goes on at once if there is more to do;
  after one that removed nothing, or an error, it waits for its next 100 ms.
- A turn ends as "done", "more to do", "nothing left" or "disk full", and only "more to do" leads to another turn
  for a command. A full disk ends the cleaning at once, also after a batch that worked; the command then runs
  if memory is under the limit by now, and otherwise `denyoom` gives OOM even though expired keys are left. A key whose removal failed is
  still there and still expired: a GET of it tries its own, smaller removal, and gives the disk-full error only if that fails too.
- Handlers do not change data, but looking at a key updates its access time and frequency. GET and every
  other lookup by name counts as access, except TTL, PTTL, EXPIRETIME, PEXPIRETIME, TYPE and EXISTS as in
  Redis. EXPIRE, PERSIST and other changes of a key or its value keep both values, as in Redis; today every write resets them. Only a new key
  starts fresh.
- The limit is a soft one for stored data: a command that starts below it may end above it by
  all it adds: values, also copied ones (COPY), keys and the overhead per entry. Buffers are not counted. APPEND
  and SETRANGE check the resulting length against 512 MiB before allocating, with the error of Redis.
- Memory is an estimate and differs from Redis, so keys are not evicted at the same moment.
- Open finding from the last review, fixed here: `STRLEN` of a number must be the same before
  and after a restart. The same holds for the memory estimate: whole numbers are stored in their compact
  form from the first write on, as recovery does, so a restart cannot cause evictions.

## Access control

- Rules of Redis 7.2 `ACL SETUSER`: `on`, `off`, `nopass`, `>pw`, `<pw`, `#hash`, `!hash`,
  `resetpass`, `+cmd`, `-cmd`, `+cmd|sub`, `-cmd|sub`, `+@cat`, `-@cat`, `allcommands`,
  `nocommands`, `~pattern`, `%R~`, `%W~`, `%RW~`, `allkeys`, `resetkeys`, `&pattern`,
  `allchannels`, `resetchannels`, `(selector)`, `clearselectors`, `reset`, and the two
  sanitize-payload flags, which are stored but have no effect. Also the old form `+cmd|arg`, which allows
  a command without subcommands only with this first argument, with the restrictions of Redis; upper and lower case are the
  same here, as in Redis. An argument in such a rule with whitespace, NUL, quotes or parentheses is refused, because it would not
  survive the ACL file (`restricted`). For the same reason patterns inside a `(selector)` may not contain
  parentheses or quotes (`restricted`), and an argument of `+cmd|arg` is always compared in full, also after a NUL
  (`restricted`). Channel rules are stored for later.
- Key patterns are matched exactly as Redis on x86-64 does, for ACL, KEYS and SCAN alike. The existing
  `glob_match` differs: Redis compares the bounds of a range such as `[a-\xff]` as signed bytes, so that
  this one does not match `z`, and today Trove would grant access that Redis denies.
- A rule naming a command that Redis has but Trove does not yet support is accepted, so ACL
  files can be moved over. A name that Redis does not know is an error.
- Passwords are stored as SHA-256, as in Redis, so that ACL files are interchangeable. They
  are compared in constant time and never logged. Command arguments are never logged either.
- A command begins when it gets the engine lock, and only then looks up the rules. A session belongs to one
  user object, not to a name: if that user is deleted or replaced by ACL LOAD, commands of the session that
  have not begun never run, even if a user of the same name exists again.
- Every command looks up the current rules of its user. Removing a permission therefore works at
  the next command of an open connection. Connections of a deleted user are closed. `off` only
  prevents new logins; open connections keep working, as in Redis. ACL DELUSER is the way to cut
  a user off at once.
- `security.auth.acl_file` is read at start; it may not lie in the data directory, links resolved,
  so that saving it cannot replace the journal or `LOCK`; a missing or invalid file, or one containing a NUL
  byte (`restricted`: Redis ignores everything after it), stops the start and names the line.
  `ACL SAVE` writes a temporary file that only its owner can read (mode 0600), syncs it, renames it and syncs the folder. If a step fails, the reply is
  `-ERR There was an error trying to save the ACLs. Please check the server logs for more information`, the
  connection stays open and the rules in memory stay as they are. Up to the renaming the old file is untouched
  and the temporary one is removed; if only the folder sync fails, the new file is in place, but a power loss
  may bring the old one back, and the log says so. `ACL LOAD` takes
  over the whole file or nothing. As in Redis, a successful load closes every connection that is
  logged in as a user other than `default`, even if that user is in the new file; a failed load
  changes no rules and closes nothing.
- `security.auth.default_password_file` holds the password of the user `default`, for Docker
  secrets. The password is the content of the file as bytes, without one final line end (LF or CRLF)
  if there is one. A file without anything else holds the empty password. A
  password of more than 16 KiB stops the start, because clients log in with array requests, which may
  carry no more before login. Setting it together with `acl_file` is an error.
- User names and passwords given as text may have at most 16 KiB in ACL SETUSER, the ACL file (which may
  hold `>password` as well as hashes) and the password file, because array requests could not carry longer ones before login
  (`restricted`). This limits only what is configured as text and array requests: a longer password known by
  its hash still works in an inline AUTH, as in Redis. `limits.max_request_bytes` must be from 64 KiB, so that every
  allowed login with one name and one password fits (HELLO may repeat AUTH, and the last one counts, as in Redis), to 1 GiB, so that every command fits into one journal record of at most 4 GiB.
- `server.probe_bind` must be a loopback address; another one stops the start. Monitoring over the network
  comes with its own access control later.
- **Safe start:** if `server.bind_address` is anything but a loopback address, and any enabled user is
  `nopass` or accepts the empty password (as `>`, as its hash, or from an empty password file), not
  only `default`, it refuses to start and names the user, unless
  `security.auth.allow_unauthenticated = true`. The same check runs on `ACL SETUSER` and
  `ACL LOAD`: they return an error instead of opening such a server. The check looks at the complete result,
  including the user `default`, which exists without a password when an ACL file does not mention it.

## Settings

TOML file, then environment, then flags; the later one wins. Environment names use
`TROVE_` and `__`, for example `TROVE_SERVER__BIND_ADDRESS` (README is corrected; it says
`TROVE__SERVER__…`). `TROVE_CLI_PASSWORD` and `TROVE_TEST_DATABASE_URL` are not server settings and are ignored. An unknown key or a bad value stops the start, before any port is opened,
and names the key. Only settings that do something exist; the sections for PostgreSQL, cluster,
TLS, backups, alerts and the console are removed until those features exist.

| Key | Default |
|---|---|
| `server.bind_address` | `127.0.0.1:6379` (was `0.0.0.0:6379`) |
| `server.probe_bind` | `127.0.0.1:9090` |
| `server.data_directory` | `/var/lib/trove` |
| `security.auth.acl_file`, `.default_password_file`, `.allow_unauthenticated` | none, none, `false` |
| `limits.max_memory`, `.eviction_policy`, `.max_clients`, `.max_databases`, `.max_request_bytes` | `0`, `noeviction`, `10000`, `16`, `1073741824` |
| `persistence.segment_size` | `134217728` |
| `logging.level`, `.format` | `info`, `text` (or `json`) |

Flags: `--config`, `--bind`, `--data-dir`, `--log-level`, `--check-config` (validates and exits).

`limits.max_databases` accepts 1 to 255. Every database number is checked against it. The existing
type `DatabaseIndex`, which turns numbers above 15 into 15, is removed.

## Start, stop, health

- Start: read settings, open the probe port (ready answers 503), lock and recover the journal, load the
  ACL, open the port for clients, report ready. A failure at any step exits with code 1 and one clear line on stderr.
- Stop (SIGTERM, SIGINT or SHUTDOWN): report not ready, then stop accepting, let running commands finish and send
  their replies, sync and close the journal, exit 0. After 10 seconds remaining connections are
  closed. If the journal is not closed 10 seconds after that, for example because the disk hangs, the
  process ends anyway with exit code 1; nothing unconfirmed was reported as done. A failed final sync also
  exits 1. Compose allows 30 seconds for stopping.
- Probes over HTTP: `/health/live` is 200 as long as the process answers; noticing stalled loops
  belongs to F070 in Milestone B. Probes run on a thread of their own and read only atomic counters and flags, never a lock, so they
  answer while the engine or the disk hangs. `/health/ready` is 200 only after recovery, while the journal works and while the
  server is not stopping, otherwise 503. `/health` is the same as `/health/ready`. GET and HEAD, `no-store`, a
  body like `{"status":"pass"}`. The other probes of the PRD come with replication.

## Command-line client

`trove-cli [-h host] [-p port] [-n db] [--user name] [-3] [command …]`. `-h` is the
host, as in `redis-cli`; help is `--help`. With a command it prints
the reply in the style of `redis-cli`, exits 0, or exits 1 on an error reply or connection failure (a connection closed
after SHUTDOWN is a success).
Without one it reads commands line by line from stdin. The password comes from
`TROVE_CLI_PASSWORD` or from a file named with `--password-file`, read by the same rules as the server's and
able to hold any byte, not from an argument, where other users of the machine could see it.

## Docker and README

The Dockerfile's `CMD ["start"]` is removed; there is no such argument. The quick start and the sample
settings in README use `cargo run --bin trove-server -- --data-dir ./data` and only settings that exist.

The build stage also copies `contract/`, which is compiled in.

The image contains both programs, runs as the user `trove` and starts without arguments or
environment: `/var/lib/trove` exists and belongs to that user. Compose uses the same path.
The compose health check is `trove-cli ping`. Compose sets the bind address to
`0.0.0.0:6379` inside the container, publishes its ports on `127.0.0.1` only and
sets `allow_unauthenticated`, for local development. PostgreSQL and the console are not needed by this
server and move to the compose profile `planned`.

## Storage changes

- `Journal::position()` returns the token of the last published entry, for step 5 above.
- Expiry checks take the time as a parameter; the comparison is corrected, also in the sweep, which
  today removes keys at their deadline instead of after it.
- Lookup tells "missing", "expired" and "live" apart. `scan` (after applying the pattern, before the type) and
  `random_key` return the expired keys they met besides their result, so that the engine can delete them through the journal.
- At every start the data directory and all folders above it are synced before the first write, also
  when they already existed: an earlier start may have created them and crashed before syncing.
  Otherwise a power loss could remove the folder with confirmed data in it. A folder that
  cannot be opened or synced stops the start and is named.
- Folders that Trove creates get mode 0700 and all files in the data directory 0600, whatever the umask;
  files with wider rights are corrected at start, after the journal has been checked. The Docker image creates its data folder the same way.
- `make_room` removes expired keys first, within the limits given under Memory.
- A failed creation of a segment is cleaned up or final, as described under "New segment".
- `glob_match` follows Redis, as described under Access control.
- `TroveValue::len` of an integer is its length in text.
- `JournalError::DiskFull`, as described under "Full disk during append".
- A fault hook, compiled only with the feature `faults` that only tests enable: it makes a chosen
  append, fsync, COMMITTED write, segment creation, truncation or folder sync fail with a chosen error or hang. At each sync it keeps a copy of the file as it is then, and it records
  which folder entries a folder sync has made durable; a simulated power loss puts these copies back.

## Comparing with Redis

`trove-test` starts `redis:7.2-alpine` by digest
`sha256:2f66de68111e64c3927859f158f8e666066dae2b97d9f82770a6f37a5aa1c335` (version 7.2.17; the local
`redis:7-alpine` is 7.4.9 and unsuitable) with the recorded configuration
`src/contract/oracle-7.2.17.conf` (no persistence, DEBUG allowed, otherwise defaults), and `trove-server`, sends both the same requests, and
compares raw reply bytes, in RESP2 and RESP3. The comparison runs on x86-64. There are three starting
states, each set up the same way on both sides and named by every case: `open` (`default` without a
password), `password` (`default` with a made-up password) and `aclfile` (a writable copy of one ACL file).
Every hand-written case, seed, repetition and shortened sequence
starts with empty databases, the original ACL state and new connections.

- Two sources: hand-written cases for every supported command, including errors, options and
  wrong argument counts; and random sequences from a seed over a small set of keys.
  In random sequences all deadlines are absolute (PXAT, EXPIREAT and so on), at least an hour away, or in
  the past for the EXPIRE family and GETEX, which delete at once. SET never gets a past deadline there,
  because DBSIZE would then depend on when each server cleans up. They also leave out the `restricted`
  commands below. Relative deadlines are covered by hand-written cases. A seed produces times relative to an
  origin; every run sets the origin to its own start, and the evidence records it.
- Replies that depend on the clock are not compared with each other but checked on each server by itself,
  since all run on one machine. The runner knows when it sent a request and got the answer. After a
  relative deadline of N ms was set, the true deadline lies between the send and answer time of that request,
  plus N; after an absolute one it is known. Each case states
  which of its requests set the deadline that counts, for example the first one after a failed `SET … NX PX`,
  or the one of the source after COPY, MOVE and RENAME. PEXPIRETIME must lie in that interval, PTTL between its start
  minus the answer time and its end minus the send time of the PTTL request. These cases use deadlines of an
  hour or more, so none expires meanwhile; behavior at the deadline is tested with a controlled clock (S10). For TTL and EXPIRETIME the rounding of Redis is applied. -1 and -2 must match exactly.
- Allowed differences, per command and listed in the code: client ids; TIME; order of KEYS, ACL USERS, ACL
  CAT and COMMAND LIST; the SCAN cursor; RANDOMKEY (must be an existing key, and null only if there is
  none; its cases use live keys only or expired keys only, because servers may differ in which expired keys
  they happen to meet; random sequences are generated beforehand and never depend on a reply, and the key is checked against the live keys at that request); GENPASS (length and alphabet).
- `restricted`, compared with an expected result instead: COMMAND and its subcommands COUNT, LIST,
  INFO and DOCS (the reply of Redis after the same filtering; flags, categories and other
  collections without order are compared as sets), CONFIG GET (the names Redis
  returns, reduced to the eight known settings, with the configured values of Trove, for exact names, patterns and mixtures; compared as name-value pairs without order and
  without duplicates), INFO (see above), the two stricter request limits, the 64 KiB limit of inline lines (which Redis does not apply to a longer
  line that arrives complete), the
  SHUTDOWN options, and in ACL: arguments in `+cmd|arg` rules with whitespace, NUL, quotes or parentheses, a NUL in the ACL file, comparing them past a
  NUL, parentheses or quotes in selector patterns, names and passwords over 16 KiB, the safe-start errors, a failed ACL SAVE, AUTH, HELLO, QUIT and RESET over the memory limit (Redis evicts before them, Trove does not), and
  failed logins within a pipeline. Each has a case with the expected reply
  and effect, and makes its command `restricted` in the report.
- What Redis refuses as well gets the text of Redis, for example a user name or pattern with a space, and
  `SHUTDOWN ABORT` ("No shutdown in progress"). Text of the client that is repeated in an error has CR and LF
  replaced by spaces, as in Redis.
- Replies to refusals that Trove decides on itself. All leave data, rules and login as they were, and the
  connection open unless stated:

  | Case | Reply |
  |---|---|
  | ACL SETUSER: name or text password over 16 KiB; whitespace, NUL, quote or parenthesis in `+cmd|arg`; quote or parenthesis in a selector pattern | `-ERR Error in ACL SETUSER: rule not supported by Trove` (the rule is not repeated, it may be a password) |
  | ACL file with a NUL byte or such a rule, ACL LOAD | `-ERR <line>: Not supported by Trove. WARNING: ACL errors detected, no change to the previously active ACL rules was performed` |
  | Safe start, ACL SETUSER and ACL LOAD | `-ERR user '<name>' would be able to log in without a password from the network` |
  | No ACL file | the text given below |
  | SHUTDOWN FORCE | `-ERR syntax error` |
  | Over 1,048,576 arguments | `-ERR Protocol error: invalid multibulk length`, connection closed |
  | Over `max_request_bytes` | `-ERR Protocol error: request too large`, connection closed |
  | Inline line over 64 KiB | `-ERR Protocol error: too big inline request`, connection closed |

  These cases run below the memory limit; what cleaning before a refused command removes is tested in S14.
  The contract test refuses a case from this table without expected reply, connection state and check of the
  unchanged state. Other `restricted` cases, such as COMMAND INFO, state only their expected reply.
- SCAN is compared as a pair of complete scans over unchanged data: each server gets its own cursors
  back until it answers 0, and the collected keys must be equal as sets, since Redis may give a key twice. Both request streams are kept.
  These scans cover live keys only. One more case covers expired keys met by SCAN, with MATCH and TYPE: the
  clean-up is switched off on both sides (`DEBUG SET-ACTIVE-EXPIRE 0` in Redis, a test hook in Trove), and
  the keys found and DBSIZE afterwards must be equal.
- ACL SAVE and ACL LOAD run twice: without an ACL file (`restricted`, because the text of Redis points
  to a command Trove does not have; Trove answers
  `-ERR This Trove instance is not configured to use an ACL file. Set security.auth.acl_file and restart.`),
  and with a writable copy of the same file on each side: save, change, load again, load a broken file. The path of the ACL file in error texts is replaced by
  a fixed word on both sides; line number and text must match.
- At the end of every seed, and of every shortened sequence, the content of all databases is compared too:
  keys, values and deadlines.
- On a mismatch the runner shrinks the sequence by leaving out requests, each time on fresh servers,
  while the same mismatch remains: the same request (each has a fixed number), the same place in its reply
  and the same kind of difference; for a difference found only at the end, the same database, key and kind. Each shortened sequence is
  checked again with the rules above; one that breaks a
  rule of the generator is skipped, and a complete SCAN counts as one request. At the end, leaving out any
  one request makes the mismatch disappear or breaks a rule. Requests and raw replies of both sides are written to `target/differential/` for
  every hand-written case, for mismatches and for the three repeated runs of S4.
- Tests use only made-up passwords and never read `TROVE_CLI_PASSWORD` or a real configuration, since
  recorded requests contain the passwords they send.
- Each hand-written case names its command, the requests, and the requests that read back the side
  effects. Each run also writes `target/differential/manifest.json`: image digest, effective configuration,
starting state, locale, protocol, seed, start time and timing of requests. CI keeps the manifest, the report
and the raw frames as artifacts, also when a run fails. The report links every supported row to its cases and their evidence files, and ends
  with totals per command family and verdict. The PRD's evidence for forwarded commands comes with
  replication.

## Acceptance

`.github/workflows/ci.yml` runs on every push: `check-names.sh`, the
contract test and `test-all.sh`. Every check is an automated test that keeps the process's real exit code. Tests that need Docker
are marked `ignored`. `src/scripts/test-all.sh` names them one by one, starts an empty PostgreSQL
for the existing migration test, and fails if Docker is missing.

| # | Criterion | Check |
|---|---|---|
| S1 | Every Redis command and subcommand has a complete row in the support list; removing one fails, also in CI, and names it, also when it is removed from the recorded JSON as well (AC001) | `contract`, `contract_recording` |
| S2 | Every supported row of kind `command` or `subcommand` has a handler, every container passes its calls on, and each has all its required cases, all of them run, and the reverse; every unsupported one is refused like an unknown one | `contract` |
| S3 | All hand-written cases match Redis, or their expected result if `restricted`, in RESP2 and RESP3; among them INCRBYFLOAT `0.1` plus `0.2` | `differential_cases` |
| S4 | 20 fixed seeds of 2,000 requests match; three runs of one seed give the same verdict and keep their raw frames (AC002.1) | `differential_random` |
| S5 | An injected null-versus-empty difference is found and shrunk to at most 2 requests that show the same difference, also when a second GET shows the same kind of difference (AC002.2); an injected TTL of -1 instead of -2 and a SET that answers OK without storing, and a PTTL that is always 900 ms too high are found too, the latter with a simulated server that answers within 10 ms | `differential_selftest` |
| S6 | Requests split at any byte, with NUL bytes and invalid UTF-8 such as `0xff` in keys, values and passwords (SET/GET, MGET, AUTH), behave the same. Replies with nulls and nested aggregates decode the same at any split. Skipped requests (`*0`, `*-1`, `*-2`) are followed by a PING that still answers; a SET whose value is followed by `XY` instead of a line end works like in Redis, and so does the PING after it; requests with a null, nested or negative-length argument get the error of Redis and their connection closes (AC005.1). In one pipeline, `GET missing`, HELLO 3, `GET missing`, HELLO 2, HELLO 3, RESET, `GET missing` each answer in the right version. HELLO 2 and HELLO 3 equal the recorded replies except for the id. `COMMAND INFO GET LPUSH GET` has three entries, the middle one null. After a PING and `POST / HTTP/1.1` in one group there is no reply, a following `SET` is not run and the connection is closed | `protocol` |
| S7 | Before login a connection that does not read makes the server hold at most 256 KiB of input plus one read; after a RESET with 2 MiB already waiting nothing more is read until less than 256 KiB are left, and an AUTH and the requests after it in those 2 MiB are answered. With small socket buffers a client that sends a 32 MiB pipeline, whose first GET returns 1 MiB, before reading anything gets all replies with the default limit, and is disconnected after the time limit with `max_request_bytes` of 1 MiB; one that never reads is disconnected after 60 seconds (shortened by a test hook) and the values its replies held are freed. A declared length over the limit is refused before its data arrives and memory grows by less than 1 MiB; with `max_request_bytes` set to 1 MiB, a request of exactly that many bytes works and one byte more is refused, for one large argument, for many empty ones and in small pieces, while the buffer of received bytes is at most the limit plus 64 KiB and the list of arguments takes at most 64 bytes per argument received; A refused request closes only its own connection; after one of exactly the limit the connection works on (AC005.2). Memory here is the number of bytes held by the allocator of the test build, measured against the moment before the request. `MGET` of one 1 MiB value 10,000 times to a client that does not read grows it by less than 8 MiB; so do 1,000 pipelined `KEYS *` over 1,000 keys of 16 bytes; after 100 pipelines, each an ECHO of 1 MiB and a SET of a new 10-byte value, it has grown by less than 1 MiB; `trove-cli` and the runner can read a GET of 512 MiB, an MGET of 600 MiB and a KEYS reply with 1,048,577 keys; unfinished `*` and `$` length lines are refused after 64 KiB, also before login and in small pieces | `limits` |
| S8 | Pipelines, also split at any byte: with a password for `default`, on a new connection, AUTH followed by a SET of 1 MiB works, and after a failed first AUTH or after RESET the same SET is refused; a failed AUTH or HELLO AUTH after a successful one, in the same group, gets an error reply and changes neither user, protocol nor database; with `default` as `nopass` the SET works after RESET too; `+get|a` allows `GET a` and `GET A`, but not `GET b` or `a` followed by NUL and more, and survives SAVE and LOAD; `+get|` with a space or NUL in the argument, and a selector pattern with `)` or a quote, is refused and changes nothing, while one with a backslash survives SAVE and LOAD; the pattern `[a-\xff]` grants, finds and scans the same keys as in Redis; ACL SAVE leaves a file with mode 0600; user names and patterns with whitespace or NUL are refused; other bytes, including `0xff`, survive ACL SAVE and LOAD; login limits for array requests, with the counts 10, 11, 1,048,577, 2,147,483,647 and 2,147,483,648, and an inline command with 11 arguments that is not refused for its size; a user who may only write can run `SET k v`, but `SET k v GET` gives NOPERM and changes nothing; a user limited to a prefix reads a value inside it, and MGET across prefixes gives NOPERM without values (AC006.1); removing a command or key permission stops an open connection at its next command, and deleting the user closes it (AC006.2), and a write of it that waits for the engine meanwhile is never run, also when the user is created again at once; a successful ACL LOAD closes connections of users other than `default`, a failed one, for example for a NUL byte, closes none and changes nothing | `acl` |
| S9 | A denied SHUTDOWN and `SHUTDOWN SAVE NOSAVE` are followed by a PING that answers. SET NX PX, RENAME and COPY keep values and TTLs; GETDEL answers the value, after which GET gives null and PTTL -2 (AC009.1); INCR overflow changes nothing, and a failed MSETNX stores none of its values and leaves live keys alone (AC009.2); expired keys it met before the live one are deleted, later ones are not looked at | `differential_cases`, `engine` |
| S10 | With a controlled clock: key present at its deadline, gone 1 ms later, PTTL -2, persistent -1 (AC027.1); `PEXPIRE k 0`, `PEXPIREAT k now` and `GETEX k PXAT now` delete at once, `SET k v PXAT now` does not, `SET k v PXAT 0`, `GETEX k PXAT 0` and negative times are errors that keep value and TTL, while `GETEX missing PXAT 0` gives null; `PEXPIRE k 0 XX` on a persistent key and a failed GT return 0 and keep the key; SCAN and RANDOMKEY remove the expired keys they meet (DBSIZE shows it), also when they are more than 1,000 and the sweep is off, except those that MATCH excludes, and KEYS does not; `SCAN 0 TYPE hash` removes expired strings; with an expired `k`, `SET k v PXAT 0` leaves it and `GETEX k PXAT 0` removes it; the sweep leaves a key at its deadline and removes it 1 ms later, and works through keys that together exceed its batch limit or singly exceed its batch limit (tested with a smaller limit); PERSIST and a new deadline override the old one (AC027.2); after GET, a failed RENAME or a failed MSETNX met an expired key it stays gone when the clock is set back and after a restart | `engine` |
| S11 | `kill -9` during load from 20 clients, 10 rounds: every confirmed write is there, and no MSET is half there (AC023.2). The same workload with a simulated power loss, where everything not yet synced is discarded, folder entries included, and COMMITTED goes back to its last synced bytes or has one half-written slot; also on a first start with missing parent folders, after a first start that died before syncing them, and a folder above that cannot be opened (refused), and across a change of segment, including one whose creation fails for lack of space, followed by a smaller write and a crash (AC023.1 for one node) | `crash`, `power_loss` |
| S12 | With a failing fsync no unconfirmed reply is sent, later commands get MISCONF, INFO, also over the memory limit, still answers and shows `journal_status:failed` without the fields that could reveal unconfirmed changes; among them the hits of a GET that was never answered; a group of SET, GET and INFO whose replies wait together gets no reply at all if the journal fails before or after the GET, while a SET that was answered before the GET arrived keeps its answer; readiness is 503, liveness 200. A disk that is full during append gives the disk-full error (also for GET of an expired key; with a failing eviction SET gets OOM while GET of a live key and PING work; the sweep stops at the first error, also after a successful batch, and goes on at its next turn), the command has no effect (a key evicted before it stays evicted), and the next write after space is freed works. After a power loss with a partial header, a partial record, a zero-filled end or a full-length damaged record after the boundary the server starts with all confirmed data, also on a full disk, and complete entries after the boundary, as after a crash between the two syncs, are gone; a crash during the first write of COMMITTED, a crash between the two slot writes of a confirmation or a truncation followed by a start and then damage to either slot, and a start after a truncation to an older position, also with either slot damaged, work; with any of these at or before the boundary, or with both slots unreadable and a segment that is not empty, it refuses and changes no file except `LOCK`; with either slot damaged after entries were confirmed it starts and has them all, and if confirmed entries are cut off the end of the journal as well, it refuses. A final failure during a command's append or during eviction closes the connection without a reply. A power loss right after a partial record was removed leaves a journal that starts. A segment that cannot be created for lack of space, before or after its file appears, is recoverable; a failing cleanup or another error is final. A SCAN whose second batch meets a full disk gives the error, and the first batch stays. A failure recorded between the physical append and its publication leaves the batch unapplied, and it is gone after a restart, also when a sync runs in between or the COMMITTED write fails half way too. A partial append on a full disk while another sync is failing ends as a failed journal. MGET of expired keys with more than a batch limit of names is one batch. After `SET a 1; QUIT; SET b 2` and after a SET followed by a malformed request, the first SET is answered and kept and nothing later is run. A disk that is full during fsync is treated like any failing fsync. The same holds for a failing write or sync of COMMITTED. A failure that comes while a handler runs lets no further batch into memory or the journal and stops the sweep | `journal_failure` |
| S13 | A user deleted by ACL DELUSER is back after a restart without ACL SAVE and stays gone with it. ACL SAVE with a failing write, rename or folder sync gives the error, and the file is the old one, the old one and the new one. A `probe_bind` that is not loopback is refused; a password of 20 KiB known by its hash logs in inline. With umask 022 all files are 0600 and the folder 0700; an ACL file that is `LOCK`, or a link to it, is refused; `trove-cli --password-file` logs in with a password holding NUL and `0xff`. A non-loopback address is refused while `default` or any other enabled user is `nopass` or accepts the empty password (given as text, hash, empty file or a file with only a line end), at start and for ACL SETUSER and ACL LOAD, also when an ACL file names only users with passwords and leaves out `default`; a password in the password file, in ACL SETUSER and as `>password` in an ACL file, at start and with ACL LOAD, of 16 KiB works and one byte more is refused; `TROVE_CLI_PASSWORD` and `TROVE_TEST_DATABASE_URL` do not disturb the start; bad settings stop the start before a port opens | `startup` |
| S14 | Each of the eight policies removes only keys it may remove, and those for `volatile-…` give OOM when only persistent keys are left; after GET, TOUCH, EXPIRE, PERSIST and SET on an existing key it keeps or gains its place for LRU and LFU; 10,000 expired keys are removed over several commands and turns, and a live key is neither evicted nor the cause of an OOM error while expired ones are left and the disk is not full; a steady stream of large writes against many small expired keys does not let memory grow beyond the limit plus one command per client. This bound is for commands with `denyoom`; those without it that add memory, such as RENAME to a longer name, run as in Redis. Over the limit: expired keys go first, in several batches and databases with a small batch limit, then the policy; a write that exceeds the limit is followed by eviction at the next read; a wrong SET option over the limit gives OOM under `noeviction`, and under another policy its own error with the freed keys gone; a command refused by login or ACL, a successful AUTH, HELLO or RESET, and a failed AUTH or HELLO AUTH, evicts nothing; near the limit a restart with many whole-number strings changes neither `used_memory` nor the keys; COPY of a large value and an MSET of many small ones may exceed the limit once, and the next command evicts; APPEND and SETRANGE past 512 MiB are refused without allocating; on a full disk, over the limit, GET of an expired key gives the disk-full error, but null if only the large batch failed; a SET on an expired key over the limit gives OOM on a full disk, and below the limit the disk-full error; with `noeviction` SET gives OOM, while GET and DEL work and DEL makes SET work again | `engine` |
| S15 | SIGTERM during load: ready turns 503 before the port closes, exit 0, all replies sent were durable; a SIGTERM while a test hook holds an fsync ends with exit 1 within 25 seconds, and the probes answer meanwhile | `crash` |
| S16 | The commands of the README quick start work as written. The image builds from a clean checkout, starts with plain `docker run`, and under compose becomes healthy, answers `trove-cli ping`, and keeps data after a restart | `docker-smoke.sh` |
| S17 | With 32 databases, SELECT, MOVE, COPY and `INFO keyspace` work for number 31, and 32 is refused | `engine` |
| S18 | No leftover names, no test regressions | `check-names.sh`, full test suite |

## Left to the builder

Internal names not given here, how handlers are grouped into files, log wording, and the exact
layout of `trove-cli` output beyond what `redis-cli` users expect.
