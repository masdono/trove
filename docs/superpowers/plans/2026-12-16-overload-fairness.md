# Overload Fairness Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Clients that send commands without a pause no longer keep others from getting an answer.

**Architecture:** The engine hands out its lock as a `Turn` on which several commands can run. A connection runs requests for
0.2 ms, gives the lock back, yields, and goes on with the same group.

**Tech Stack:** Rust, tokio, parking_lot; no new dependency.

**Spec:** `docs/superpowers/specs/2026-12-16-overload-fairness-design.md`

## Global Constraints

- The order of replies, what is sent or thrown away, and durability do not change. The guard lives only inside the synchronous `Connection::execute`.
- One constant, `TURN` = 200 µs, in `connection.rs`. No setting, no hook for tests.
- Branch `feature/overload-fairness`, worktree `/home/admin/wt/trove-overload`. No push and no merge without the user.

## Review Focus

- QUIT, `POST` or a stop after a pause in the middle of a group: A2.
- Input without any request in `later`, then a PING: must be answered without a further read. Step 2, which also passes today and guards the changed code.
- Login state and journal failure are still read for every command: `Limits` and `execute_found` stay as they are; existing tests.

### Task 1: Turns

**Files:**
- Modify: `src/crates/trove-core/src/engine.rs` (`execute`, `execute_found`, new `turn` and `Turn`, the fault test)
- Modify: `src/crates/trove-cli/src/connection.rs` (`run`, `execute`)
- Modify: `docs/superpowers/specs/2026-12-16-single-node-server-design.md` ("Running a command", "Pipelines")
- Modify: `src/crates/trove-cli/tests/common/mod.rs` (the number of worker threads of `Program` can be given; 2 stays the default)
- Create: `src/crates/trove-cli/tests/turns.rs` (A1, A2), `src/crates/trove-cli/tests/overload.rs` (A3, alone, because it measures time)
- Modify: `src/crates/trove-cli/tests/failure.rs` (A2 with the held sync)

**Interfaces:**
- Produces: `Engine::turn(&self) -> Turn<'_>`; `Turn::execute(&mut self, session: &mut Session, args: &[Bytes], pending: Option<Appended>) -> Outcome`.
  `execute_found` takes the guard as `&mut MutexGuard<'_, ()>`, so that it cannot be called without the lock. `Engine::execute` keeps its signature and is `self.turn().execute(...)`.
- In `connection.rs`: `enum Next { Pause, Send, Close }`, returned by `Connection::execute(&mut self, group: &mut Group) -> Result<Next>`.

All cargo commands run in `src/`.

- [ ] **Step 1: Failing tests A1 and A2** `a_long_pipeline_pauses`, `a_pause_changes_no_reply`, `stop_during_a_pause`, and `a_pause_keeps_the_wait` in `failure.rs`: 1,000 keys, all written and answered before; `Server::serve` directly on a `tokio::io::duplex` that holds the whole pipeline, the
  future polled once by the test itself inside `tokio::task::unconstrained`, then spawned (not `TestServer::serve`, which uses another thread). Slow command: `KEYS nothing*`, reply `*0\r\n`.
- [ ] **Step 2: Test** `input_without_requests_is_skipped`: while a large reply is blocked, the client sends 180 KB of empty lines and `*0` requests and then PING; the server takes all of it before the reply is read (a small input buffer, as in `limits.rs`); `+PONG` comes last without a further write.
- [ ] **Step 3: Failing test A3** `others_are_answered_under_load`: the child process with a settings file and as many worker threads as cores; the load in a runtime with threads of its own, the probes on a plain thread with
  one deadline per probe for connect, write and the whole reply; deadlines of 60 s for the start of the load and 15 s for the stop; the load clients note errors themselves, up to a flag that is set just before SIGTERM; the child is killed on failure.
- [ ] **Step 4:** `cargo test --locked --no-fail-fast -p trove-cli --features faults --test turns --test overload --test failure`. Expected: `a_long_pipeline_pauses` and `stop_during_a_pause` FAIL with their assertions, not from setup. A3 five times, also with four of the allowed CPUs (`taskset`), as a CI machine has: note per load how often it fails, at the start or at a probe, and the longest wait.
- [ ] **Step 5:** `Turn` in the engine; then `TURN`, `Next` and the pause in the connection.
- [ ] **Step 6:** Update the server spec. `cargo build --locked --workspace` exits with 0, then Codex review until clean (at most 10 rounds).
- [ ] **Step 7:** The command of step 4: PASS, then `turns` and `overload` 20 times in a row, 10 of them with four CPUs. Measurement A5. Then `src/scripts/test-all.sh` from the top folder; its own exit code is 0.
- [ ] **Step 8:** Commit spec, plan, code and tests together after a look at the staged diff: `fix: busy connections let others take their turn`.

**If a step fails:** the branch stays unmerged and is corrected. After the commit `git revert` of it restores today's behaviour. No data format changes.
