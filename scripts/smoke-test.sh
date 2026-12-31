#!/bin/sh
# Smoke test of a built `alchemydrop` binary (used by CI and the release
# workflow for every artifact):
#
#   scripts/smoke-test.sh [--ui-fallback] <path-to-binary>
#
# 1. `--version` runs;
# 2. `doctor --json` produces valid JSON (exit 0 or 1 are both fine: a CI
#    container may legitimately have no LAN address);
# 3. `share` serves a fixture folder on loopback and `/healthz` answers;
# 4. `alchemydrop get` downloads the fixture from that share, byte for byte;
# 5. SIGTERM stops the share with exit code 0;
# 6. with --ui-fallback: `share --ui` without a window (no display, or the
#    headless build) prints "--ui unavailable" and keeps serving.
#
# Needs curl and (for the JSON check) python3. Nothing leaves the machine.
set -eu

UI_FALLBACK=0
if [ "${1:-}" = "--ui-fallback" ]; then
    UI_FALLBACK=1
    shift
fi
[ $# -eq 1 ] || { echo "usage: $0 [--ui-fallback] <binary>" >&2; exit 2; }
BIN="$1"
case "$BIN" in /*) ;; *) BIN="$(pwd)/$BIN" ;; esac
[ -x "$BIN" ] || { echo "smoke-test: $BIN is not executable" >&2; exit 2; }

TMP="$(mktemp -d "${TMPDIR:-/tmp}/alchemydrop-smoke.XXXXXX")"
PID=""
cleanup() {
    [ -z "$PID" ] || kill "$PID" 2>/dev/null || true
    rm -rf "${TMP:?}"
}
trap cleanup EXIT INT TERM

fail() { printf 'FAIL: %s\n' "$*" >&2; [ ! -f "$TMP/err" ] || sed 's/^/  stderr: /' "$TMP/err" >&2; exit 1; }
pass() { printf 'ok:   %s\n' "$*"; }

export ALCHEMYDROP_CONFIG_DIR="$TMP/config"
export ALCHEMYDROP_NO_BROWSER=1

mkdir -p "$TMP/fixture/sub"
printf 'hello from the smoke test\n' >"$TMP/fixture/hello.txt"
printf 'nested\n' >"$TMP/fixture/sub/nested.txt"

# 1. version
"$BIN" --version >"$TMP/version" 2>&1 || fail "--version failed"
grep -q '^alchemydrop ' "$TMP/version" || fail "unexpected --version output: $(cat "$TMP/version")"
pass "$(cat "$TMP/version")"

# 2. doctor --json
set +e
"$BIN" doctor --json >"$TMP/doctor.json" 2>"$TMP/doctor.err"
code=$?
set -e
[ "$code" -le 1 ] || fail "doctor exited with $code"
if command -v python3 >/dev/null 2>&1; then
    python3 -I -c 'import json, sys
d = json.load(open(sys.argv[1]))
assert d["schema"] == 1 and d["checks"], d
ids = [c["id"] for c in d["checks"]]
assert "interfaces" in ids and "firewall" in ids and "versions" in ids, ids
if sys.platform.startswith("linux"):
    assert "webkitgtk" in ids, ids
' "$TMP/doctor.json" || fail "doctor --json is not the expected JSON"
else
    grep -q '"schema"' "$TMP/doctor.json" || fail "doctor --json has no schema field"
fi
pass "doctor --json (exit $code)"

# starts a share in the background; sets PID and BASE (http://127.0.0.1:PORT) and URL
start_share() { # extra args...
    : >"$TMP/out"
    : >"$TMP/err"
    "$BIN" share "$TMP/fixture" --bind 127.0.0.1 --port 0 --admin-port 0 "$@" >"$TMP/out" 2>"$TMP/err" &
    PID=$!
    i=0
    until grep -q 'URL:' "$TMP/out" 2>/dev/null; do
        i=$((i + 1))
        [ "$i" -lt 200 ] || fail "share did not print its URL within 20 s"
        kill -0 "$PID" 2>/dev/null || fail "share exited early"
        sleep 0.1
    done
    URL="$(sed -n 's/^ *URL: *//p' "$TMP/out" | head -n 1 | tr -d '\r')"
    BASE="$(printf '%s' "$URL" | sed -n 's|^\(http://[^/]*\)/.*|\1|p')"
    [ -n "$BASE" ] || fail "could not read the share address from: $URL"
}

stop_share() {
    kill -TERM "$PID" 2>/dev/null || true
    set +e
    wait "$PID"
    code=$?
    set -e
    PID=""
    [ "$code" -eq 0 ] || fail "share exited with $code after SIGTERM"
}

# 3 + 4 + 5. share, healthz, get, stop
start_share
curl -fsS --max-time 5 "$BASE/healthz" >/dev/null || fail "/healthz did not answer"
pass "share serves /healthz at $BASE"
"$BIN" get "$URL" -o "$TMP/got" >"$TMP/get.out" 2>&1 || { cat "$TMP/get.out" >&2; fail "alchemydrop get failed"; }
got="$(find "$TMP/got" -name hello.txt | head -n 1)"
[ -n "$got" ] || fail "get did not produce hello.txt"
cmp "$got" "$TMP/fixture/hello.txt" || fail "downloaded hello.txt differs"
nested="$(find "$TMP/got" -name nested.txt | head -n 1)"
[ -n "$nested" ] || fail "get did not produce nested.txt"
cmp "$nested" "$TMP/fixture/sub/nested.txt" || fail "downloaded nested.txt differs"
pass "get downloaded the fixture byte for byte"
stop_share
pass "SIGTERM stops the share with exit 0"

# 6. --ui without a window
if [ "$UI_FALLBACK" -eq 1 ]; then
    start_share --ui
    i=0
    until grep -q -- '--ui unavailable' "$TMP/err" 2>/dev/null; do
        i=$((i + 1))
        [ "$i" -lt 100 ] || fail "no '--ui unavailable' notice"
        sleep 0.1
    done
    curl -fsS --max-time 5 "$BASE/healthz" >/dev/null || fail "/healthz did not answer after the --ui fallback"
    stop_share
    pass "--ui falls back and keeps serving: $(grep -m1 -- '--ui unavailable' "$TMP/err")"
fi

echo "smoke-test: all checks passed"
