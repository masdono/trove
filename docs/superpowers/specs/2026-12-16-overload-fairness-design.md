# Trove: busy connections must let others take their turn

Status: approved by the user on 2026-12-16 (both fixes, the test with 200 clients, replies unchanged)

## Problem

Clients that send commands without a pause keep all others waiting: with 200 such clients, and sometimes with
20, a new connection gets no answer to PING within 3 seconds. It makes no difference whether they read their replies.

Measured causes (16 threads, 200 clients that send PING and read):

1. A connection gives its thread back only when it has to wait or when tokio's budget of 128 units is used up, and a command
   does not count for that budget. A single poll of a connection took up to 5.8 s.
2. `Engine::execute` takes the engine's lock for every command, and the threads wait for each other. In a trial with one lock per group,
   the CPU time in the kernel fell from about 550 % to 10 %, and more than twice as many commands were received.

Either fix alone is not enough: giving way alone left an old connection waiting up to 1.7 s, fewer locks alone a new one 3 s.

## Change

A connection runs requests for 0.2 ms (`TURN`). During that time it may keep the engine's lock from one command to the next. Then it
releases the lock and yields to the runtime (a pause), and afterwards goes on **with the same group**. A pause sends
nothing, waits for nothing and forgets nothing: replies collected so far, the journal position they wait for, input.

- The time is checked before each call of the parser, but not before the first one of a turn, with a clock of
  its own (the engine's clock stays for the commands). It starts before the wait for the lock.
- So it is a soft limit. It can be exceeded by one call of the parser and the command it returns, with its journal write
  and the accounting of its reply, and by copying one piece of input. The parser may run while the lock is held; it sees at most one new piece of input (64 KiB) at a time.
- The lock is released before a pause, the next piece of input from `later`, every `.await`, `Shared::stop`, and the freeing of a
  request with more than 1,000 arguments (a million of them can arrive over many reads).
- `TURN` is a constant, not a setting.

A yield after sending was measured too and made no difference, so there is none: groups are short now, and the runtime ends a poll after a
limited number of reads and writes. For the same reason reading input without any request needs none: 200 clients that send only
empty lines delay an answer by about 0.2 s, before and after the change.

## What stays

- Groups: until no request is left or the replies reach 64 KiB; one wait for the highest journal position. What is sent or thrown away for a
  sequence of executed commands does not change. What others do during a pause (a stop, a journal failure, a write) can come between two commands, as it could before.
- For every command: both stop checks, the state of the journal, login, memory, one reading of the clock, one batch, and
  the limits for input by the login state after the previous command.
- `Engine::stop` takes no lock. `send` and all its time limits, `linger`.

## Known and not changed

- One slow command, a sweep of expired keys and a change of the journal segment still hold the lock as long as they take.
- No order between the waiting connections is promised, neither by the lock nor by the runtime. What counts is the measured wait.
- A client that is logged in and does not read can leave about `max_request_bytes` (1 GiB by default) of input in the server, as the README says. This is
  reached sooner now, because the server no longer slows everyone down: 20 such clients filled 1.8 GB in 6 s instead of 24 MB.
  While memory grows like this, single answers took up to 1.3 s; with `max_request_bytes` 1 MiB 0.1 s.
  A limit for all clients together would be a feature of its own.

- Clients that leave without reading and connect again at once, about 1,700 times a second in a trial, each with a pile of requests, are more work than the
  server can do. New connections then still wait for seconds, as before.

## Acceptance

- A1 (does not depend on speed): A connection with 3,000 slow commands and short replies, all in its input, is polled once. It is not done and has sent nothing,
  but k of its commands were run, 0 < k < 3,000: seen in `total_commands_processed` from a third connection, without the INFO itself. A second connection gets `+PONG` now. Then the first one gets exactly 3,000 replies and the
  answer to a PING at the end. Without the change the first poll runs all of them.
- A2 (the same way): the slow commands followed by SET, QUIT, SET: all replies up to QUIT, and the second SET was not run. Followed by SET, `POST`, SET: no reply at all, and only the first SET was run.
  3,000 times INCR and `stop` after the first poll: the replies are exactly `:1` to `:k` for the k that was seen after the first poll, and after a restart the value is k.
  With a held sync (feature `faults`): SET followed by the slow commands, `stop` after the first poll: no reply before the sync is released, then those of the commands
  that were run. After the stop no later command can bring back a wait that the pause lost.
- A3: The real program with 200 clients, one load after the other: PING and reading, SET of one key with GET (a reply of 100 bytes) and reading, PING and not reading. Each client writes batches of 3,000 requests without
  waiting for replies, and reads independently of that. `max_request_bytes` is 1 MiB. Every reply is checked. The measurement begins when every client has sent a batch and every
  reading one has got a reply. Ten new connections one after the other (from before `connect`) and an old one after each of them (from before the write) get `+PONG` within 1 second.
  Meanwhile no load client fails, and the server runs at least 3,000 commands. Then SIGTERM, while the load goes on, ends the program with 0. The unchanged server fails.
- A4: `src/scripts/test-all.sh` ends with 0, the comparison with Redis and the Docker test included.
- A5: Measured on this machine, release build, three runs of 6 s each with 200 reading clients (PING, SET, GET of a missing key), against commit `e481705`: every single answer to a
  probe comes within 500 ms, and the median of the received reply bytes is higher than before. The numbers go into the commit message. That the lock is kept over several commands is checked in the review of the code.

The server spec of 2026-12-16 is changed where it describes the lock (steps 1 and 5) and pipelines.
