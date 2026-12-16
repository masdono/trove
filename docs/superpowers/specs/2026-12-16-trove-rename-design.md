# Everything is named Trove

Status: approved by the user on 2026-12-16. Size: small.

## Intent

The user decided on 2026-12-16: "it's all named trove, change all including the docs".
A first rename changed only `redis-svelte`. The programs, crates, identifiers, Docker
setup and documents still say Redis, which made it unclear what is ours.

## Goal

Every name that refers to our product is Trove. "Redis" appears only where the other
product is meant, or where client software requires that exact text.

## Names

| Now | Becomes |
|---|---|
| crates and folders `redis-{api,cli,consensus,control,core,protocol,scripting,storage,test}` | `trove-{same}` |
| programs `redis-server`, `redis-cli` | `trove-server`, `trove-cli` |
| Rust paths `redis_storage::` and so on | `trove_storage::` and so on |
| `RedisValue`, `RedisServer`, `RedisApi` | `TroveValue`, `TroveServer`, `TroveApi` |
| `create_redis_api`, `create_redis_table` | `create_trove_api`, `create_script_table` |
| our metrics `redis_up`, `redis_memory_used_bytes` | `trove_up`, `trove_memory_used_bytes` |
| PostgreSQL user and development password `redis` in README, config default and compose | `trove` |
| Docker system user and group, volume `redis_data` | `trove`, `trove_data` |
| `docs/Redis_Rust_Svelte_PRD.md` | `docs/Trove_PRD.md` |
| `docs/Redis_Delivery_Backlog.csv` | `docs/Trove_Delivery_Backlog.csv` |
| PRD title "Redis-compatible in-memory database" | "Trove: a Redis-compatible in-memory database" |
| comments and messages such as "Redis server entry point" | "Trove server entry point" |

In the PRD, text about our own users and commands changes: "Redis ACLs", "Redis AUTH
users", "Redis permissions", "Redis data commands", "Redis values" and "Redis commands
remain on the RESP listener" say Trove instead. The backlog CSV gets the same wording
for the same rows; its byte order mark, columns and row count stay as they are.

## Names that stay

1. The other product: "Redis 7.2", "Redis-compatible", "Full Redis compatibility",
   "Redis protocol", "Redis Lua scripts", Redis Cluster, Sentinel and replication,
   redis.io links, and client libraries (`redis-py`, `node-redis`, `StackExchange.Redis`,
   and the original `redis-cli` as a compatibility test client).
2. Text that client software reads: the Lua table `redis` (`redis.call` and the rest);
   `server: redis` in the HELLO reply; and the INFO fields `redis_version`, `redis_mode`,
   `redis_git_sha1`, `redis_git_dirty` and `redis_build_id`. Changing these breaks existing
   scripts and clients, which would contradict PRD requirement R01.
3. Error texts of Redis that our code sends, such as `LOADING Redis is loading the dataset in memory` and
   the existing `BUSY Redis …`. They are kept as they are.
4. Git history, and `docs/superpowers/`, which has to quote old names.

## Guard

`src/scripts/check-names.sh` fails when "redis" (any case) occurs in a tracked path or in
text that is not on the allow list `src/scripts/allowed-names.txt`. Each line of the list holds a
path pattern, a tab and a Perl regular expression that counts only in files of that path, narrow enough to allow only known text. A match counts only
if the characters before and after it are not letters, digits, `_` or `-`, so allowing `redis_version` does not allow
`redis_version_internal`, nor `redis` (the Lua table) `redis-foo`. Examples: the image name
`redis:7.2-alpine`, and exact error texts of Redis quoted in tests. Files recorded from the real
Redis by a script are skipped, one by one and by full path (`src/contract/commands-7.2.17.json` of
the next spec); hand-written files beside them are checked. The script looks at every "redis" in the unchanged line
and reports `file:line:text` unless an allowed match covers it. The words redistribute, redistributed, redistributing and
redistribution are allowed under the same rule for the characters around them. `Cargo.lock` is checked like any other file. `docs/superpowers/`,
the script and the allow list are skipped, by exact path. The allow list applies to text only: in a path
"redis" is never allowed, so a leftover `src/crates/redis-cli` fails although the original `redis-cli`
may be mentioned in text.

## Approaches

1. **Scripted replacement with `git mv`, plus the guard (chosen).** Keeps file history and
   proves completeness.
2. Rename only programs and crates. Smaller, but leaves the confusion in code and docs.
3. Compatibility aliases for old names. Pointless: nothing has been released or deployed.

## Out of scope

Behavior changes of any kind. Data migration: no deployment and no stored data exist. The
GitHub repository is already called trove.

## Acceptance

Cargo commands run in `src/`.

| # | Criterion | Check |
|---|---|---|
| N1 | Everything compiles | `cargo check --workspace --all-targets --locked`, exit 0 |
| N2 | All tests still pass, same number as before (65 passed, 1 ignored) | `cargo test --workspace --locked --no-fail-fast`, exit 0, and the result lines add up to 65 passed and 1 ignored |
| N3 | No leftover names | `src/scripts/check-names.sh`, exit 0 |
| N4 | The guard works | adding a tracked file containing `redis-foo` makes it exit 1 and print `file:line:text`; for a tracked path such as `src/crates/redis-cli/x` it prints the path. It also fails for a hand-written file in `src/contract/`, for `redis_version_internal` in a file where `redis_version` is allowed, for `redistributable_redis_client`, for `redis-foo` in one where `redis` is allowed, and for `../crates/redis-cli/assets` in `src/console/vite.config.ts` |
| N5 | Programs are called `trove-server` and `trove-cli` | `cargo run --bin trove-server -- --version` prints `trove-server 0.1.0`; same for `trove-cli` |
| N6 | File history is kept | `git log --follow -- src/crates/trove-storage/src/journal.rs` in the repository root reaches the import commit |
| N7 | Compose file is valid | `docker compose -f src/docker/docker-compose.yml config -q` in the repository root, exit 0 |
| N8 | The backlog is intact | same byte order mark, header row and number of rows and columns as before, still parses as CSV |

Known and unchanged by this work: the compose health check calls a command-line client that
cannot connect yet and is not in the image. The server spec fixes that.
