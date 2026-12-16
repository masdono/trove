# Trove

A Redis-compatible in-memory database, written in Rust.

**This is a development preview.** One server stores strings with an optional expiry, asks for one password, and
confirms a change only after it is on disk. Read the [limits](#limits) before you put data into it that you need.

## Quick start

Needs Rust 1.89 or later, a C compiler, and Linux on x86-64. All commands on this page run in the folder `src`.
On other processors the build stops with an error, because INCRBYFLOAT needs the 80-bit numbers of x86-64. Docker on an
ARM machine must therefore build and run the image with `--platform linux/amd64`, or for Compose with
`DOCKER_DEFAULT_PLATFORM=linux/amd64` in the environment, and use the `trove-cli` in the container. Nobody has tried that yet.

Start the server. It listens on `127.0.0.1:6379` and keeps its data in `./data`:

```bash
cargo run --bin trove-server -- --data-dir ./data
```

In a second terminal:

```bash
cargo run --bin trove-cli -- ping
cargo run --bin trove-cli -- set greeting hello
cargo run --bin trove-cli -- get greeting
```

Ctrl-C stops the server. It finishes the running command and closes its journal first; if that takes more than 10
seconds, it ends without. Clients still get the replies to what was run, but a client that takes nothing for 2 seconds
then, or is not done after 7 seconds, loses the rest.

## Docker

```bash
docker compose -f docker/docker-compose.yml up -d --build --wait
docker compose -f docker/docker-compose.yml exec trove trove-cli ping
docker compose -f docker/docker-compose.yml down
```

The data stays in the volume `trove_trove_data`.

**This setup is for development only.** The port is published on `127.0.0.1`, so other machines cannot reach it, but
every container in the same Compose network can, without a password.

### With a password

This makes a random password. The folder keeps other users of the machine out; the file itself must be readable
because the server runs as another user in its container.

```bash
mkdir -m 700 docker/secret
head -c 32 /dev/urandom | base64 > docker/secret/password
chmod 644 docker/secret/password
```

`docker/docker-compose.password.yml` sets the password file instead of `allow_unauthenticated`, and gives it to the
health check too, as `trove-cli --password-file <file> ping`:

```bash
docker compose -f docker/docker-compose.yml -f docker/docker-compose.password.yml up -d --build --wait
cargo run --bin trove-cli -- --password-file docker/secret/password ping
docker compose -f docker/docker-compose.yml -f docker/docker-compose.password.yml down
```

### Kubernetes

For a service named `trove`, Kubernetes sets variables such as `TROVE_PORT` in the pods that start after it. The server
takes them for unknown settings and does not start. Set `enableServiceLinks: false` in the pod.

## Commands

- **Connection:** PING, ECHO, AUTH, HELLO, SELECT, QUIT, RESET, CLIENT ID | GETNAME | SETNAME | SETINFO
- **Strings:** APPEND, DECR, DECRBY, GET, GETDEL, GETEX, GETRANGE, GETSET, INCR, INCRBY, INCRBYFLOAT, LCS, MGET, MSET,
  MSETNX, PSETEX, SET, SETEX, SETNX, SETRANGE, STRLEN, SUBSTR
- **Keys:** COPY, DEL, EXISTS, EXPIRE, EXPIREAT, EXPIRETIME, KEYS, MOVE, PERSIST, PEXPIRE, PEXPIREAT, PEXPIRETIME, PTTL,
  RANDOMKEY, RENAME, RENAMENX, SCAN, TOUCH, TTL, TYPE, UNLINK, DBSIZE, FLUSHDB, FLUSHALL
- **Server:** COMMAND, COMMAND COUNT | INFO | DOCS, CONFIG GET, INFO, TIME, SHUTDOWN

They take the options and give the replies of Redis 7.2.17, over RESP2 and RESP3. Every other command is refused as
unknown. There are 16 databases.

## trove-cli

`trove-cli [-h host] [-p port] [-n db] [-3] [command ...]` sends one command. Without a command it reads commands from
stdin, one per line. If a SELECT from a file or pipe gets an error reply, it stops with exit code 1, so that the next line
does not run on the wrong database. `--help` shows all options.

Other users of the machine can see the arguments of a program. AUTH, and HELLO with AUTH, are therefore refused as
arguments. Safe ways to log in:

- `--password-file <file>`
- the environment variable `TROVE_CLI_PASSWORD`
- AUTH on stdin, but only from a file or pipe: what is typed at a terminal stays visible

Of the reply to a login it shows only `OK` or a known error, never other text of the server, which could hold the password.

## Settings

The server reads a TOML file (`--config <file>`), then the environment, then its flags; the later one wins. An unknown
name or a bad value stops the start.

| Setting | Default | Meaning |
|---|---|---|
| `server.bind_address` | `127.0.0.1:6379` | Address and port; also `--bind` |
| `server.data_directory` | `/var/lib/trove` | Folder for the data; also `--data-dir` |
| `security.password_file` | none | File with the password, 1 byte to 16 KiB; one line end at its end does not count |
| `security.allow_unauthenticated` | `false` | Allows an address that other machines can reach without a password |
| `limits.max_memory` | `0` | Bytes of stored data above which commands that add data are refused; 0 is no limit |
| `limits.max_clients` | `10000` | Connections at the same time |
| `limits.max_request_bytes` | `1073741824` | Largest request, 64 KiB to 1 GiB |
| `logging.level` | `info` | `error`, `warn`, `info`, `debug` or `trace` |

As a file, for example `trove.toml`:

```toml
[server]
bind_address = "127.0.0.1:6380"
data_directory = "./data"

[limits]
max_memory = 1000000000
```

In the environment the same setting is called `TROVE_SERVER__BIND_ADDRESS`: `TROVE_`, the section, two underscores and
the name. `--check-config` checks the settings and exits:

```bash
TROVE_SERVER__BIND_ADDRESS=127.0.0.1:6380 cargo run --bin trove-server -- --data-dir ./data --check-config
```

## Limits

The times were measured on one developer machine; yours will differ.

Data and crashes:

- The journal, the file with all changes, only grows, and the time to start grows with it. There are no snapshots and
  nothing removes old entries.
- Every change of a value writes the whole value to the journal again, also for APPEND, SETRANGE, EXPIRE, PERSIST,
  RENAME, COPY and MOVE. That takes about 0.7 s for 100 MB and about 4 s for 512 MB, and other clients wait for part of it.
- After a failed write or sync of the journal, or if a new journal file cannot be created, for example because the disk
  is full, all commands except AUTH, HELLO, INFO, QUIT, RESET and SHUTDOWN are refused until you remove the cause and
  restart the server. The restart needs some free space itself.
- After a power loss, a last change that was confirmed but is damaged on disk can look like one that was never finished. It is
  then set aside and the server starts without it.
- The journal is split into files, and each one stays open. A new one begins before a change that would take the current
  one past 128 MiB, so files can be smaller, or larger if they hold one large change. When the limit of open files of the system
  is reached, the journal fails or the server no longer starts, until you raise that limit.
- The user that runs the server must be allowed to read every folder above the data folder, or the server does not start.

Memory:

- Above `max_memory`, commands that can add data are refused. Nothing is removed to make room. The limit is soft: one
  command may go beyond it, and some, such as RENAME to a longer name, still run above it.
- `max_memory` is an estimate of the stored data and not a limit for the process. Writing a large value needs several
  copies of it for a moment, replies to slow clients keep their values in memory, and a start can need several times the
  size of the largest journal file on top.
- An expired key disappears at once for clients, but counts until it is removed a moment later. So a SET may be refused
  although GET already says that the old key is gone. If the clock is set back in between, also while the server is stopped, the key is
  visible again.

Clients:

- While a client that is logged in does not read its replies, the server goes on reading what it sends, up
  to about `max_request_bytes` (1 GiB by default). This does not count for `max_memory`. Before login it is about 256 KiB.
- A client that takes no byte of a waiting reply for 60 seconds is disconnected.
- There is no limit for how long a client may be idle or take to log in. So `max_clients` connections that send nothing
  lock everyone else out, as in Redis with its default settings.

Commands that block all other clients:

- KEYS and CONFIG GET with a pattern of many megabytes: about 1.5 s for 16 MB. Names of keys that are very long too make it longer.
- LCS of very long values: about 0.6 s at the largest allowed size.

Security: there is one user, `default`, with one password, and no TLS. Passwords and data cross the network readable.

Differences from Redis 7.2.17:

- A request has at most 1,048,576 arguments and `max_request_bytes` bytes, and a command typed as plain text at most 64 KiB.
- CONFIG GET knows `maxmemory`, `maxmemory-policy`, `maxclients`, `databases`, `appendonly`, `save` and `port`.
  COMMAND lists only what Trove supports, and INFO has fewer fields.
- The options of SHUTDOWN change nothing, because there are no snapshots.
- TIME has whole milliseconds.
- `expired_keys` in INFO counts only the keys that the background task removes.
- INCRBYFLOAT with hexadecimal numbers at the edge of the number range depends on the C library. Built on a system with
  glibc, the server refuses some that Redis counts as 0, and others with another error text.

## Development

`scripts/test-all.sh` runs every test, as CI does. It needs Docker and the free port 6379, and takes up to 45 minutes.
Without Docker:

```bash
cargo test --workspace --locked
```

This leaves out the tests for disk failures, which need `--features trove-cli/faults` as well.

| Crate | Content |
|---|---|
| `trove-protocol` | RESP2 and RESP3: requests and replies |
| `trove-storage` | Journal, keys, values and expiry |
| `trove-core` | Commands and the engine that runs them |
| `trove-cli` | The programs `trove-server` and `trove-cli` |
| `trove-test` | Comparison with the real Redis 7.2.17 |
| `trove-api`, `trove-consensus`, `trove-control`, `trove-scripting` | Parts of what is planned; the server does not use them |

## Planned

Nothing in this section works yet. First come users with permissions (ACL), then eviction and stricter crash recovery,
and later more data types, transactions, Lua scripts, replication and metrics.

### Planned: management API

An HTTP API for health checks, the cluster, the configuration, keys, metrics, alerts and backups. The code in
`crates/trove-api` returns invented data without a login, so the server does not start it.

### Planned: web console

A management console in Svelte, in the folder `console`. It needs the management API. With PostgreSQL, which the
control plane will use, it is in the Compose profile `planned`, which a normal start leaves out.

## License

Apache License 2.0, see [LICENSE](../LICENSE).
