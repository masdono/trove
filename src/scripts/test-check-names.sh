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
