#!/usr/bin/env bash
# Builds the image from the staged files and runs what the README shows: the quick start, Compose, and Compose with a
# password. Needs Docker, cargo and the free port 6379. Removes the containers, images, volumes and networks it created,
# and nothing else; Docker's build cache and the build output in src/target stay.
# An argument is the start of their random name.
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"

NAME=${1:-trove-smoke}-$(od -An -N8 -tx1 /dev/urandom | tr -d ' \n')
export CARGO_TARGET_DIR=$PWD/src/target
unset ${!COMPOSE_@} ${!TROVE_@} # They would change what the README shows
export COMPOSE_PROJECT_NAME=$NAME # Goes before the name in the Compose file
COMPOSE='docker compose -f docker/docker-compose.yml'
SERVER='cargo run --bin trove-server -- --data-dir ./data'
CLI='cargo run --bin trove-cli --'
dir=
server=

clean_up() {
  code=$?
  trap '' INT TERM
  set +e
  if [ -n "$server" ]; then kill "$server" && wait "$server"; fi
  docker rm -fv "$NAME"
  if [ -n "$dir" ]; then
    (cd "$dir/src" && $COMPOSE down --volumes --rmi local --timeout 10)
    rm -rf "$dir"
  fi
} > /dev/null 2>&1

# Runs at every end of the script
finish() {
  clean_up
  local left
  if [ -n "$dir" ] && [ -e "$dir" ]; then
    echo "docker-smoke.sh: cannot remove $dir" >&2
    [ "$code" != 0 ] || code=1
  fi
  if ! left=$(docker ps -aq --filter "name=$NAME" && docker volume ls -q --filter "name=$NAME" &&
    docker network ls -q --filter "name=$NAME" && docker images -q "$NAME-trove") || [ -n "$left" ]; then
    echo "docker-smoke.sh: something named $NAME may be left in Docker" >&2
    [ "$code" != 0 ] || code=1
  fi
  [ "$code" != 0 ] || echo "docker-smoke.sh: passed"
  exit "$code"
}
# The ports are tried on this machine.
[[ ${DOCKER_HOST:-$(docker context inspect -f '{{.Endpoints.docker.Host}}')} == unix://* ]] || { echo "docker-smoke.sh: Docker must run on this machine" >&2; exit 1; }
trap finish EXIT
trap 'exit 1' INT TERM

fail() { echo "docker-smoke.sh: $*" >&2; exit 1; }

# Runs a command exactly as the README shows it. $limit is in seconds.
readme() {
  grep -qxF -- "$1" README.md || fail "the README does not show: $1"
  echo "\$ $1" >&2
  timeout --foreground "${limit:-600}" bash -c "$1" || fail "failed: $1"
}

expect() {
  local got
  got=$("${@:2}") || exit 1
  [ "$got" = "$1" ] || fail "expected '$1' from '${*:2}', got '$got'"
}

port_open() { (exec 3<> /dev/tcp/127.0.0.1/6379) 2> /dev/null; }
state() { docker inspect -f "$2" "$(docker compose $1 ps -aq trove)"; }
healthy() { expect healthy state "$1" '{{.State.Health.Status}}'; }
need_port() { ! port_open || fail "port 6379 is taken by another program; stop it and run this again"; }

# $1: the options of Compose, $2: those of trove-cli
try_compose() {
  local up="docker compose $1 up -d --build --wait" cli="$CLI $2"
  need_port
  limit=60 readme "$up"
  healthy "$1"
  expect 127.0.0.1:6379 docker compose $1 port trove 6379
  expect PONG readme "${cli}ping"
  expect OK $cli set kept "$NAME"
  docker compose $1 restart
  local until=$((SECONDS + 60))
  while [ "$(state "$1" '{{.State.Health.Status}}')" != healthy ]; do
    [ $SECONDS -lt $until ] || fail "not healthy 60 seconds after a restart"
    sleep 1
  done
  expect "$NAME" $cli get kept
  docker compose $1 logs trove >> logs
  timeout --foreground 60 docker compose $1 up -d --wait --force-recreate
  healthy "$1"
  expect "$NAME" $cli get kept
}

mkdir -p "$CARGO_TARGET_DIR"
exec 9> "$CARGO_TARGET_DIR/docker-smoke.lock"
flock -n 9 || fail "it is already running"
need_port
for private in src/data/x src/docker/secret/password; do
  git check-ignore -q "$private" || fail "git does not ignore $private"
done
dir=$CARGO_TARGET_DIR/docker-smoke # Always the same, so that cargo does not keep new output for every run
rm -rf "$dir"
git checkout-index --all --prefix="$dir/"
cd "$dir/src"

echo "== quick start"
grep -qxF -- "$SERVER" README.md || fail "the README does not show: $SERVER"
eval "exec $SERVER" > server.log 2>&1 & server=$!
for _ in {1..900}; do
  grep -q 'ready on 127.0.0.1:6379$' server.log && break
  kill -0 "$server" 2> /dev/null || { cat server.log; fail "the server of the quick start ended"; }
  sleep 1
done
grep 'ready on 127.0.0.1:6379$' server.log || fail "the server of the quick start is not ready after 15 minutes"
expect PONG readme "$CLI ping"
expect "The settings are valid" readme "TROVE_SERVER__BIND_ADDRESS=127.0.0.1:6380 $SERVER --check-config"
expect OK readme "$CLI set greeting hello"
expect hello readme "$CLI get greeting"
[ -d data/journal ] || fail "no data in ./data"
kill "$server"
wait "$server" || fail "the server ended with $?"
server=

echo "== image"
$COMPOSE build
docker run -d --name "$NAME" "$NAME-trove" > /dev/null
for _ in {1..30}; do docker exec "$NAME" trove-cli ping > /dev/null 2>&1 && break; sleep 1; done
sleep 2
expect PONG docker exec "$NAME" trove-cli ping
expect trove docker exec "$NAME" whoami
expect "700 trove" docker exec "$NAME" stat -c '%a %U' /var/lib/trove
docker stop "$NAME" > /dev/null
expect 0 docker inspect -f '{{.State.ExitCode}}' "$NAME"

echo "== Compose"
try_compose "-f docker/docker-compose.yml" ""
expect PONG readme "$COMPOSE exec trove trove-cli ping"
readme "$COMPOSE down"
$COMPOSE down --volumes

echo "== Compose with a password"
rm logs
readme 'mkdir -m 700 docker/secret'
readme 'head -c 32 /dev/urandom | base64 > docker/secret/password'
readme 'chmod 644 docker/secret/password'
WITH_PASSWORD='-f docker/docker-compose.yml -f docker/docker-compose.password.yml'
try_compose "$WITH_PASSWORD" "--password-file docker/secret/password "
! refused=$($CLI ping) && [[ $refused == NOAUTH* ]] || fail "the server works without the password"
docker compose $WITH_PASSWORD logs trove >> logs
expect 3 grep -c 'ready on' logs # Two starts of the first container, one of the second
found=0
grep -qFf docker/secret/password logs || found=$?
[ "$found" = 1 ] || fail "the log holds the password, or cannot be searched"
readme "docker compose $WITH_PASSWORD down"

sed '/PASSWORD_FILE/d' docker/docker-compose.password.yml > docker/no-file.yml
WITHOUT_FILE='-f docker/docker-compose.yml -f docker/no-file.yml'
! timeout --foreground 60 docker compose $WITHOUT_FILE up -d --wait || fail "the server starts without a password file"
expect "exited 1" state "$WITHOUT_FILE" '{{.State.Status}} {{.State.ExitCode}}'
docker compose $WITHOUT_FILE logs trove | grep -F 'set security.password_file' || fail "it stopped for another reason"
