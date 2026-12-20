#!/bin/sh
# Tests scripts/install.sh against a locally served fake release: success,
# tampered tarball, wrong version, uninstall, and on Linux the choice between the
# GUI and the headless build for x86_64 and aarch64. The host is faked with
# `uname`, `ldconfig`, `getconf` and `ldd` stand-ins on PATH, so every case runs
# on macOS and Linux alike. No network beyond loopback.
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

REL="$TMP/site/download/v$VER"
mkdir -p "$REL" "$TMP/site/latest"
: >"$REL/SHA256SUMS"

# make_asset <archive name>: a fake "alchemydrop" that only knows --version and
# says which archive it came from.
make_asset() {
    name="$1"
    dir="${name%.tar.gz}"
    mkdir -p "$TMP/pkg/$dir"
    printf '#!/bin/sh\necho "alchemydrop 9.9.9 (test %s)"\n' "$dir" >"$TMP/pkg/$dir/alchemydrop"
    chmod +x "$TMP/pkg/$dir/alchemydrop"
    echo "readme" >"$TMP/pkg/$dir/README.md"
    tar -czf "$REL/$name" -C "$TMP/pkg" "$dir"
    if command -v shasum >/dev/null 2>&1; then
        (cd "$REL" && shasum -a 256 "$name" >>SHA256SUMS)
    else
        (cd "$REL" && sha256sum "$name" >>SHA256SUMS)
    fi
}

make_asset "$ASSET"
for arch in x86_64 aarch64; do
    make_asset "alchemydrop-$VER-linux-$arch.tar.gz"
    make_asset "alchemydrop-headless-$VER-linux-$arch-musl.tar.gz"
done
# "latest" is the same release
ln -s "../download/v$VER" "$TMP/site/latest/download"

# Stand-ins for the host: macOS by default; FAKE_* variables turn it into a Linux box.
mkdir "$TMP/fakebin"
cat >"$TMP/fakebin/uname" <<'EOF'
#!/bin/sh
case "${1:-}" in
    -m) echo "${FAKE_UNAME_M:-arm64}" ;;
    *) echo "${FAKE_UNAME_S:-Darwin}" ;;
esac
EOF
cat >"$TMP/fakebin/ldconfig" <<'EOF'
#!/bin/sh
# `ldconfig -p`: a library cache with or without WebKitGTK 4.1
echo "1500 libs found in cache"
echo "	libgtk-3.so.0 (libc6,x86-64) => /lib/x86_64-linux-gnu/libgtk-3.so.0"
if [ "${FAKE_WEBKIT:-yes}" = yes ]; then
    echo "	libwebkit2gtk-4.1.so.0 (libc6,x86-64) => /lib/x86_64-linux-gnu/libwebkit2gtk-4.1.so.0"
else
    echo "	libwebkit2gtk-4.0.so.37 (libc6,x86-64) => /lib/x86_64-linux-gnu/libwebkit2gtk-4.0.so.37"
fi
EOF
cat >"$TMP/fakebin/getconf" <<'EOF'
#!/bin/sh
echo "glibc ${FAKE_GLIBC:-2.35}"
EOF
cat >"$TMP/fakebin/ldd" <<'EOF'
#!/bin/sh
echo "ldd (Ubuntu GLIBC 2.35-0ubuntu3.8) 2.35"
EOF
chmod +x "$TMP/fakebin/uname" "$TMP/fakebin/ldconfig" "$TMP/fakebin/getconf" "$TMP/fakebin/ldd"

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
pass "install latest (macOS), checksum verified"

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

# ---- Linux: GUI or headless, x86_64 or aarch64 ------------------------------
n=0
# linux_case <label> <archive dir that must be installed> <text the output must contain> <env args...> -- <install args...>
# The env args go to `env`; DISPLAY and WAYLAND_DISPLAY start out unset.
linux_case() {
    label="$1"
    want_dir="$2"
    want_text="$3"
    shift 3
    envs=""
    while [ "$1" != "--" ]; do
        envs="$envs $1"
        shift
    done
    shift
    n=$((n + 1))
    prefix="$TMP/l$n/bin"
    # shellcheck disable=SC2086
    env -u DISPLAY -u WAYLAND_DISPLAY FAKE_UNAME_S=Linux $envs sh "$INSTALL" --prefix "$prefix" "$@" >"$TMP/lout$n" 2>&1 || { cat "$TMP/lout$n"; fail "$label: install failed"; }
    "$prefix/alchemydrop" --version | grep -q "test $want_dir)" || { cat "$TMP/lout$n"; fail "$label: installed the wrong archive (wanted $want_dir): $("$prefix/alchemydrop" --version)"; }
    grep -q "$want_text" "$TMP/lout$n" || { cat "$TMP/lout$n"; fail "$label: output does not say '$want_text'"; }
    pass "$label"
}

GUI64="alchemydrop-$VER-linux-x86_64"
HEAD64="alchemydrop-headless-$VER-linux-x86_64-musl"
GUIARM="alchemydrop-$VER-linux-aarch64"
HEADARM="alchemydrop-headless-$VER-linux-aarch64-musl"
touch "$TMP/alpine-release"

linux_case "x86_64 with WebKitGTK and X11 picks the GUI build" "$GUI64" "installing the gui build (WebKitGTK 4.1 is installed" \
    FAKE_UNAME_M=x86_64 DISPLAY=:0 --
linux_case "Wayland alone also counts as a graphical session" "$GUI64" "installing the gui build" \
    FAKE_UNAME_M=x86_64 WAYLAND_DISPLAY=wayland-0 --
linux_case "no display (SSH session) picks headless" "$HEAD64" "no graphical session" \
    FAKE_UNAME_M=x86_64 --
linux_case "no WebKitGTK 4.1 picks headless" "$HEAD64" "was not found by ldconfig" \
    FAKE_UNAME_M=x86_64 DISPLAY=:0 FAKE_WEBKIT=no --
linux_case "old glibc picks headless" "$HEAD64" "older than 2.35" \
    FAKE_UNAME_M=x86_64 DISPLAY=:0 FAKE_GLIBC=2.31 --
linux_case "Alpine (musl) picks headless" "$HEAD64" "musl libc" \
    FAKE_UNAME_M=x86_64 DISPLAY=:0 "ALCHEMYDROP_TEST_ALPINE_FILE=$TMP/alpine-release" --
linux_case "--headless wins over a perfect GUI host" "$HEAD64" "requested with --headless" \
    FAKE_UNAME_M=x86_64 DISPLAY=:0 -- --headless
linux_case "--gui wins over a headless host" "$GUI64" "requested with --gui" \
    FAKE_UNAME_M=x86_64 FAKE_WEBKIT=no -- --gui
linux_case "aarch64 GUI" "$GUIARM" "Linux aarch64: installing the gui build" \
    FAKE_UNAME_M=aarch64 DISPLAY=:0 --
linux_case "aarch64 headless (Raspberry Pi or cloud VM without a desktop)" "$HEADARM" "Linux aarch64: installing the headless build" \
    FAKE_UNAME_M=arm64 --

# unsupported architecture and conflicting flags
if env FAKE_UNAME_S=Linux FAKE_UNAME_M=armv7l sh "$INSTALL" --prefix "$TMP/m/bin" >"$TMP/out_arm" 2>&1; then fail "armv7l was accepted"; fi
grep -q "no Linux build for armv7l" "$TMP/out_arm" || fail "no message for an unsupported architecture"
if sh "$INSTALL" --gui --headless --prefix "$TMP/m/bin" >"$TMP/out_both" 2>&1; then fail "--gui --headless accepted"; fi
grep -q "exclude each other" "$TMP/out_both" || fail "no message for --gui --headless"
if sh "$INSTALL" --headless --prefix "$TMP/m/bin" >"$TMP/out_mac" 2>&1; then fail "--headless accepted on macOS"; fi
grep -q "only apply to Linux" "$TMP/out_mac" || fail "no message for --headless on macOS"
pass "unsupported architecture and conflicting flags are explained"

echo "install.sh: all checks passed"
