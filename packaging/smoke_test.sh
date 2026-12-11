#!/usr/bin/env bash
#
# Runs a built Auto-Keka 2.0 artifact the way schedules do, against an empty temporary data
# folder, so it never sees a real install.
#
#   packaging/smoke_test.sh <binary or AppImage> <expected version>
set -euo pipefail

BIN="${1:?usage: smoke_test.sh <binary> <version>}"
VERSION="${2:?usage: smoke_test.sh <binary> <version>}"
fail() { echo "smoke FAIL: $*"; exit 1; }

home="$(mktemp -d)"
trap 'rm -rf "$home"' EXIT
command -v cygpath >/dev/null && home="$(cygpath -m "$home")"
export HOME="$home" XDG_DATA_HOME="$home/data" XDG_CONFIG_HOME="$home/config" \
  APPDATA="$home/data" LOCALAPPDATA="$home/local"
unset KEKA_BASE_URL

out="$("$BIN" --version)"
echo "smoke: --version -> $out"
[ "$out" = "Auto-Keka $VERSION" ] || fail "--version"

# Schedules launch this path; inside an AppImage it must be the .AppImage file, not its mount.
want="$(cd "$(dirname "$BIN")" && pwd -P)/$(basename "$BIN")"
command -v cygpath >/dev/null && want="$(cygpath -w "$want")"
app="$("$BIN" --app-path)"
echo "smoke: --app-path -> $app"
[ "$app" = "$want" ] || fail "--app-path is not $want"

[ -n "$("$BIN" --machine-id)" ] || fail "--machine-id printed nothing"

# Nothing set up: exit 1, where a panic would be 101.
code=0
"$BIN" --check || code=$?
[ "$code" = 1 ] || fail "--check exited $code"

echo "smoke: OK"
