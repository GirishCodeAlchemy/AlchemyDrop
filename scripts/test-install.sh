#!/bin/sh
# Tests scripts/install.sh against a locally served fake release:
# success, tampered tarball, wrong version, uninstall. No network beyond loopback.
set -eu

HERE="$(cd "$(dirname "$0")" && pwd)"
INSTALL="$HERE/install.sh"
TMP="$(mktemp -d "${TMPDIR:-/tmp}/alchemydrop-install-test.XXXXXX")"
SERVER_PID=""
cleanup() {
    [ -z "$SERVER_PID" ] || kill "$SERVER_PID" 2>/dev/null || true
    rm -rf "${TMP:?}"
}
trap cleanup EXIT INT TERM

fail() { printf 'FAIL: %s\n' "$*" >&2; exit 1; }
pass() { printf 'ok:   %s\n' "$*"; }

VER="9.9.9"
ASSET="alchemydrop-$VER-macos-universal.tar.gz"

# A fake "alchemydrop" that only knows --version.
mkdir -p "$TMP/pkg/alchemydrop-$VER-macos-universal"
cat >"$TMP/pkg/alchemydrop-$VER-macos-universal/alchemydrop" <<'EOF'
#!/bin/sh
echo "alchemydrop 9.9.9 (test)"
EOF
chmod +x "$TMP/pkg/alchemydrop-$VER-macos-universal/alchemydrop"
echo "readme" >"$TMP/pkg/alchemydrop-$VER-macos-universal/README.md"

REL="$TMP/site/download/v$VER"
mkdir -p "$REL" "$TMP/site/latest"
tar -czf "$REL/$ASSET" -C "$TMP/pkg" "alchemydrop-$VER-macos-universal"
if command -v shasum >/dev/null 2>&1; then
    (cd "$REL" && shasum -a 256 "$ASSET" >SHA256SUMS)
else
    (cd "$REL" && sha256sum "$ASSET" >SHA256SUMS)
fi
# "latest" is the same release
ln -s "../download/v$VER" "$TMP/site/latest/download"

# The installer only supports macOS; pretend to be one on other hosts.
mkdir "$TMP/fakebin"
cat >"$TMP/fakebin/uname" <<'EOF'
#!/bin/sh
echo Darwin
EOF
chmod +x "$TMP/fakebin/uname"

PORT="$(python3 -I -c 'import socket; s = socket.socket(); s.bind(("127.0.0.1", 0)); print(s.getsockname()[1]); s.close()')"
python3 -I -m http.server "$PORT" --bind 127.0.0.1 --directory "$TMP/site" >"$TMP/server.log" 2>&1 &
SERVER_PID=$!
i=0
until curl -fs "http://127.0.0.1:$PORT/download/v$VER/SHA256SUMS" >/dev/null 2>&1; do
    i=$((i + 1))
    [ "$i" -lt 50 ] || fail "test server did not start"
    sleep 0.1
done

export ALCHEMYDROP_RELEASE_BASE="http://127.0.0.1:$PORT"
export PATH="$TMP/fakebin:$PATH"
unset GITHUB_TOKEN || true

# 1. latest
PREFIX_A="$TMP/a/bin"
sh "$INSTALL" --prefix "$PREFIX_A" >"$TMP/out1" 2>&1 || { cat "$TMP/out1"; fail "install latest failed"; }
[ -x "$PREFIX_A/alchemydrop" ] || fail "binary not installed"
"$PREFIX_A/alchemydrop" --version | grep -q "9.9.9" || fail "installed binary does not run"
grep -q "Checksum OK" "$TMP/out1" || fail "no checksum confirmation"
grep -q "doctor" "$TMP/out1" || fail "no doctor hint"
pass "install latest, checksum verified"

# 2. explicit version, with a token (must not appear in the output)
PREFIX_B="$TMP/b/bin"
GITHUB_TOKEN="secret-token-value" sh "$INSTALL" --version "v$VER" --prefix "$PREFIX_B" >"$TMP/out2" 2>&1 || { cat "$TMP/out2"; fail "install --version failed"; }
[ -x "$PREFIX_B/alchemydrop" ] || fail "binary not installed (--version)"
if grep -q "secret-token-value" "$TMP/out2"; then fail "token leaked to output"; fi
pass "install --version (token not printed)"

# 3. tampered tarball: must fail and install nothing
cp "$REL/$ASSET" "$TMP/asset.orig"
printf 'tampered' >>"$REL/$ASSET"
PREFIX_C="$TMP/c/bin"
if sh "$INSTALL" --prefix "$PREFIX_C" >"$TMP/out3" 2>&1; then fail "tampered download was accepted"; fi
grep -q "checksum mismatch" "$TMP/out3" || fail "no checksum mismatch message"
[ ! -e "$PREFIX_C/alchemydrop" ] || fail "tampered binary was installed"
cp "$TMP/asset.orig" "$REL/$ASSET"
pass "tampered tarball rejected, nothing installed"

# 4. unknown version
if sh "$INSTALL" --version 0.0.1 --prefix "$TMP/d/bin" >"$TMP/out4" 2>&1; then fail "unknown version succeeded"; fi
pass "unknown version fails"

# 5. missing base URL
if env -u ALCHEMYDROP_RELEASE_BASE sh "$INSTALL" --prefix "$TMP/e/bin" >"$TMP/out5" 2>&1; then fail "missing base accepted"; fi
grep -q "ALCHEMYDROP_RELEASE_BASE" "$TMP/out5" || fail "no hint about the base URL"
pass "missing base URL explained"

# 6. uninstall
sh "$INSTALL" --uninstall --prefix "$PREFIX_A" >"$TMP/out6" 2>&1 || fail "uninstall failed"
[ ! -e "$PREFIX_A/alchemydrop" ] || fail "binary still present after uninstall"
sh "$INSTALL" --uninstall --prefix "$PREFIX_A" >/dev/null 2>&1 || fail "second uninstall should be a no-op"
pass "uninstall"

echo "install.sh: all checks passed"
