# Trove Rename Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Every name of our own product is Trove, and a script keeps it that way.

**Architecture:** First the guard script, which fails on today's tree. Then one scripted rename that makes it pass. Both
scripts and the guard's test were tried on a throwaway clone on 2026-12-16: guard clean, all 12 test cases pass, `cargo check --locked` passes.

**Tech Stack:** bash, Perl (in every Linux image we use), git, cargo.

**Spec:** `docs/superpowers/specs/2026-12-16-trove-rename-design.md`

## Global Constraints

- Work in `/home/admin/wt/trove-rename`, branch `feature/single-node-server`. Cargo commands run in `src/`, all others in the repository root.
- "Redis" stays only for the other product and for text that client software reads (spec, "Names that stay").
- Before Task 1, `docs/superpowers/` is committed and `git status --short` prints nothing. So `git add -A` takes only the rename.
- No behavior changes. No change to `docs/superpowers/` or to git history.
- The backlog keeps its byte order mark, header row and number of rows and columns.
- Codex review after the code compiles and before the full test run. Commit messages end with
  `Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>`.
- If a step fails, stop and fix its cause. Before the commit of Task 2 the old tree is still `HEAD`; ask the user before discarding anything.

## Review Focus

- A file name with spaces or non-ASCII characters in the guard: it is checked, not split. `git ls-files -z` covers it; tested in Task 1.
- Two occurrences in one line, one allowed and one not: reported. Tested in Task 1.
- A binary file containing "redis": reported, not a crash. No binary file is tracked today, so no test.

---

### Task 1: The guard

**Files:**
- Create: `src/scripts/check-names.sh` (mode 0755), `src/scripts/allowed-names.txt`, `src/scripts/test-check-names.sh` (mode 0755)

**Interfaces:**
- Produces: `src/scripts/check-names.sh`, no arguments, exit 0 if clean, 1 with `file:line:text` or a path per offence. The server plan runs it in CI.

- [ ] **Step 1: Write `test-check-names.sh`.**

```bash
#!/usr/bin/env bash
# Tests check-names.sh on a copy of the staged tree. The old name is put together from two parts, so that this file passes the check itself.
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"
copy=$(mktemp -d); trap 'rm -rf "$copy"' EXIT
git checkout-index --all --prefix="$copy/"
unset $(git rev-parse --local-env-vars) # in a git hook these point to the real repository
cd "$copy"
git init -q .
git add -A
git -c user.name=test -c user.email=test@localhost commit -qm base
old=re; old+=dis; bad=0
try() { # name, file, text appended on a new line, expected output ("" = must pass)
  mkdir -p "$(dirname "$2")"
  [ -z "$3" ] || printf '\n%s\n' "$3" >> "$2"
  [ -e "$2" ] || : > "$2"
  git add -A
  local code=0 want=0 out
  out=$(src/scripts/check-names.sh) || code=$?
  [ -z "$4" ] || want=1
  if [ "$code" = "$want" ] && [[ "$out" == $4 ]]; then echo "ok   $1"; else echo "FAIL $1: exit $code, $out"; bad=1; fi
  git reset -q --hard
}
lua=src/crates/trove-scripting/src/sandbox.rs; types=src/crates/trove-protocol/src/types.rs
try "clean tree"            src/a.txt "nothing" ""
try "old crate name"        "src/ä b.txt" "x $old-foo" "src/ä b.txt:2:x $old-foo"
try "old path"              "src/crates/$old-cli/x" "" "src/crates/$old-cli/x"
try "contract folder"       src/contract/guard-test.csv "$old" "src/contract/guard-test.csv:2:$old"
try "Vite path"             src/console/vite.config.ts "../crates/$old-cli/assets" "src/console/vite.config.ts:*assets"
try "allowed Lua name"      $lua "// $old" ""
try "Lua, second not"       $lua "// $old $old-foo" "$lua:*-foo"
try "allowed INFO field"    $types "// ${old}_version" ""
try "INFO, second not"      $types "// ${old}_version ${old}_version_internal" "$types:*_internal"
try "non-ASCII neighbour"   $types "// ${old}_versioné" "$types:*é"
try "allowed word"          src/a.txt "${old}tributed" ""
try "word as prefix"        src/a.txt "${old}tributable_${old}_client" "src/a.txt:2:*"
exit $bad
```

- [ ] **Step 2: Write `allowed-names.txt`.** Separator is a tab.

```text
# path pattern<TAB>text pattern (Perl). "Redis" here always means the other product.
.*	[Rr]edistribut(?:e|ed|ing|ion)
.*	Redis-(?:compatible|like)
docs/Trove_PRD\.md|docs/Trove_Delivery_Backlog\.csv	Redis 7\.2|Redis(?= (?:Lua|replication|compatibility|releases|deployments|protocol|persistence|family|connections|Cluster)\b)
docs/Trove_PRD\.md|docs/Trove_Delivery_Backlog\.csv	redis\.(?:io|call|pcall|setresp)|redis-cli|redis-py|node-redis|StackExchange\.Redis
src/crates/trove-protocol/src/.*	Redis (?:protocol|Protocol|wire protocol|[26]\.0\+)
src/crates/trove-protocol/src/hello\.rs	redis
src/crates/trove-protocol/src/types\.rs	redis_(?:version|git_sha1|git_dirty|build_id|mode)|BUSY Redis is busy running a script|LOADING Redis is loading the dataset in memory
src/crates/trove-scripting/src/(?:runtime|sandbox)\.rs	redis
src/crates/trove-storage/src/(?:eviction|keyspace)\.rs	add Redis' logarithmic|Like in Redis|Redis glob matching
```

- [ ] **Step 3: Write `check-names.sh`.**

```bash
#!/usr/bin/env bash
# Fails if "redis" occurs in a tracked path, or in text that allowed-names.txt does not allow.
# allowed-names.txt: path pattern <tab> text pattern, both Perl regular expressions.
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"
git ls-files -z | perl -0 -ne '
  BEGIN {
    %skip = map { $_ => 1 } qw(src/scripts/check-names.sh src/scripts/allowed-names.txt
                               src/contract/commands-7.2.17.json);
    local $/ = "\n";
    open my $f, "<", "src/scripts/allowed-names.txt" or die "allowed-names.txt: $!";
    while (<$f>) {
      chomp; next if /^(#|$)/;
      my ($path, $text) = split /\t/, $_, 2;
      die "allowed-names.txt:$.: no tab\n" unless defined $text;
      push @rules, [qr/\A(?:$path)\z/, qr/$text/];
    }
  }
  chomp; my $file = $_;
  next if $file =~ m{^docs/superpowers/};
  if ($file =~ /redis/i) { print "$file\n"; $bad = 1 }
  if (-l $file) { my $to = readlink $file; if ($to =~ /redis/i) { print "$file: link to $to\n"; $bad = 1 } next }
  next if $skip{$file} || !-f $file;
  my @use = map { $_->[1] } grep { $file =~ $_->[0] } @rules;
  local $/ = "\n";
  open my $f, "<", $file or die "$file: $!";
  while (my $line = <$f>) {
    next unless $line =~ /redis/i;
    my @ok;
    for my $re (@use) {
      while ($line =~ /(?<![A-Za-z0-9_\x80-\xff-])$re(?![A-Za-z0-9_\x80-\xff-])/g) { push @ok, [$-[0], $+[0]] }
    }
    while ($line =~ /redis/gi) {
      my ($from, $to) = ($-[0], $+[0]);
      next if grep { $_->[0] <= $from && $to <= $_->[1] } @ok;
      chomp(my $text = $line); print "$file:$.:$text\n"; $bad = 1; last;
    }
  }
  END { $? = 1 if $bad }
'
```

- [ ] **Step 4: Run the guard on today's tree.** Run: `src/scripts/check-names.sh > /tmp/names.log; echo "EXIT=$?"; wc -l /tmp/names.log`
  Expected: `EXIT=1` and several hundred lines. The test of step 1 can only pass after Task 2. Do not commit yet: a commit whose guard fails is of no use.

### Task 2: The rename

**Files:**
- Rename: `src/crates/redis-*` to `src/crates/trove-*` (9 folders), both files in `docs/`
- Modify: every tracked file outside `docs/superpowers/` that the guard names

**Interfaces:**
- Produces: crates `trove_protocol`, `trove_storage`, `trove_core`, `trove_consensus`, `trove_control`, `trove_scripting`, `trove_api`, `trove_test`; types `TroveValue`, `TroveServer`, `TroveApi`; programs
  `trove-server`, `trove-cli`. The server plan uses these names.

- [ ] **Step 1: Save and run this script** as `/tmp/rename.sh`; it is not committed.

```bash
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"
P='api|cli|consensus|control|core|protocol|scripting|storage|test'
for c in ${P//|/ }; do git mv src/crates/redis-$c src/crates/trove-$c; done
git mv docs/Redis_Rust_Svelte_PRD.md docs/Trove_PRD.md
git mv docs/Redis_Delivery_Backlog.csv docs/Trove_Delivery_Backlog.csv
git ls-files -z src README.md ':!src/scripts' | xargs -0 perl -pi -e '
  s/redis([-_])('"$P"')\b/trove$1$2/g;
  s/redis-server/trove-server/g;
  s/Redis(Value|Server|Api)\b/Trove$1/g;
  s/create_redis_api/create_trove_api/g;
  s/create_redis_table/create_script_table/g;
  s/redis_(up|memory_used_bytes|data)\b/trove_$1/g;
  s/redis:redis/trove:trove/g;
  s/Redis is up/Trove is up/g;
  s/Redis (API crate|CLI|server\b|core crate|storage engine|value\b|command\b|commands\b|replies|data structures|database selector|Functions|API trait|API\b|test crate)/Trove $1/g;'
perl -pi -e 's/\bredis\b/trove/g' src/docker/Dockerfile src/docker/docker-compose.yml
perl -pi -e 's/^# Redis-compatible in-memory database/# Trove: a Redis-compatible in-memory database/;
  s/Redis (ACLs?\b|AUTH\b|permissions|data\b|values|commands)/Trove $1/g' docs/Trove_PRD.md docs/Trove_Delivery_Backlog.csv
```

- [ ] **Step 2: Guard.** Run: `git add -A && src/scripts/check-names.sh; echo "EXIT=$?"`. Expected: no output, `EXIT=0` (N3).
- [ ] **Step 3: Guard test.** Run: `src/scripts/test-check-names.sh; echo "EXIT=$?"`. Expected: 12 times `ok`, `EXIT=0` (N4). It tests the staged tree.
- [ ] **Step 4: Compile.** Run in `src/`: `cargo check --workspace --all-targets --locked > /tmp/check.log 2>&1; echo "EXIT=$?"`. Expected: `EXIT=0` (N1).
- [ ] **Step 5: Programs.** Run in `src/`: `cargo run -q --locked --bin trove-server -- --version; cargo run -q --locked --bin trove-cli -- --version`. Expected: `trove-server 0.1.0` and `trove-cli 0.1.0` (N5).
- [ ] **Step 6: Documents and Compose** (N7, N8). Expected: `True True True {14}` and `COMPOSE=0`.

```bash
python3 - <<'EOF'
import csv, io, subprocess
old = subprocess.check_output(['git', 'show', 'HEAD:docs/Redis_Delivery_Backlog.csv'])
new = open('docs/Trove_Delivery_Backlog.csv', 'rb').read()
rows = lambda b: list(csv.reader(io.StringIO(b.decode('utf-8-sig'))))
a, b = rows(old), rows(new)
print(old[:3] == new[:3] == b'\xef\xbb\xbf', a[0] == b[0], len(a) == len(b), {len(r) for r in b})
EOF
docker compose -f src/docker/docker-compose.yml config -q; echo "COMPOSE=$?"
```

- [ ] **Step 7: Read the diff of both documents** (`git diff --cached -M -- docs/`). Every changed "Redis" must mean our own users, commands or data.
- [ ] **Step 8: Codex review** of the uncommitted diff, exhaustive prompt; act on findings that hold against the code.
- [ ] **Step 9: Full test run** with heartbeat and cron, in `src/`: `cargo test --workspace --locked --no-fail-fast`. Expected: exit 0, and the `test result` lines add up to 65 passed and 1 ignored (N2).
- [ ] **Step 10: Commit** and check the history (N6).

```bash
git add -A && git commit -m "Rename everything of ours to Trove" -m "Crates, programs, types, metrics, Docker names and documents. check-names.sh fails when an old name comes back." -m "Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>"
git log --oneline --follow -- src/crates/trove-storage/src/journal.rs | tail -1
```
  Expected: the last line is `e55862b Import existing Redis-compatible server, console and PRD`.
