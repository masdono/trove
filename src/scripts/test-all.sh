#!/usr/bin/env bash
# Runs every test of the repository, also those that need Docker, and names the parts that failed.
# Prints a heartbeat every 60 s and gives up after 45 minutes.
set -uo pipefail
cd "$(git rev-parse --show-toplevel)/src" || exit 1
timeout -k 5 60 docker info > /dev/null || { echo "test-all.sh: Docker is needed and does not answer" >&2; exit 1; }
# The tests look for the ports of their containers on this machine, where another database may have the same port.
[[ ${DOCKER_HOST:-$(timeout -k 5 60 docker context inspect -f '{{.Endpoints.docker.Host}}')} == unix://* ]] || { echo "test-all.sh: Docker must run on this machine" >&2; exit 1; }

NAME=trove-test-all-$(od -An -N8 -tx1 /dev/urandom | tr -d ' \n')
export ORACLE_LABEL=$NAME # Marks the containers of trove-test, which outlive a test that is killed
set -m # Every background job gets a process group of its own, which can be stopped as a whole
job=
name=
failed=()

(
  for minute in {1..45}; do
    sleep 60
    echo "heartbeat $(date +%T), minute $minute"
  done
  echo "test-all.sh: stopped after 45 minutes"
  kill -TERM $$
) &
clock=$!

clean_up() {
  code=$?
  trap '' INT TERM
  kill -- "-$clock"
  if [ -n "$job" ]; then
    kill -- "-$job"
    for _ in {1..60}; do
      kill -0 -- "-$job" || break
      sleep 1
    done
    kill -KILL -- "-$job"
    failed+=("$name (stopped)")
  fi
  timeout -k 5 60 docker rm -fv "$NAME"
  timeout -k 5 60 docker ps -aq --filter "label=$NAME" | timeout -k 5 60 xargs -r docker rm -fv
} > /dev/null 2>&1

# Runs at every end of the script
finish() {
  clean_up
  # By label those of the tests, by name those of docker-smoke.sh
  if ! left=$(for filter in "label=$NAME" "name=$NAME"; do
    timeout -k 5 60 docker ps -a --filter "$filter" --format '{{.Names}}' || exit 1
  done) || [ -n "$left" ]; then
    failed+=("removing the containers of this run: ${left:-Docker does not list them}")
  fi
  if [ ${#failed[@]} -gt 0 ]; then
    printf 'test-all.sh: FAILED: %s\n' "${failed[@]}"
    exit 1
  fi
  [ "$code" = 0 ] && echo "test-all.sh: all parts passed"
  exit "$code"
}
trap finish EXIT
trap 'exit 1' INT TERM

part() {
  name=$1
  shift
  echo "== $name"
  "$@" < /dev/null &
  job=$!
  wait "$job" || failed+=("$name")
  job=
}

migration() {
  local port
  docker run -d --rm --name "$NAME" -e POSTGRES_HOST_AUTH_METHOD=trust -p 127.0.0.1::5432 postgres:16-alpine || return 1
  port=$(docker port "$NAME" 5432 | head -1)
  port=${port##*:}
  [ -n "$port" ] || return 1
  timeout --foreground 60 bash -c 'until docker exec "$1" pg_isready -h 127.0.0.1 -U postgres -q; do sleep 1; done' _ "$NAME" || return 1
  TROVE_TEST_DATABASE_URL=postgres://postgres@127.0.0.1:$port/postgres \
    cargo test -p trove-control --locked --test migrations -- --ignored
}

part "check-names.sh" scripts/check-names.sh
part "test-check-names.sh" scripts/test-check-names.sh
part "workspace" cargo test --workspace --locked --no-fail-fast
part "workspace with faults" cargo test --workspace --locked --no-fail-fast --features trove-cli/faults
part "contract_recording" cargo test -p trove-test --locked --test contract_recording -- --ignored
part "cases" cargo test -p trove-test --locked --test cases -- --ignored
part "migration" migration
part "docker-smoke.sh" scripts/docker-smoke.sh "$NAME-smoke"
