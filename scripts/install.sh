#!/bin/sh
# AlchemyDrop installer (macOS and Linux).
#
#   ALCHEMYDROP_RELEASE_BASE=https://<host>/<org>/alchemydrop/releases \
#     sh install.sh [--version 1.1.0] [--prefix DIR] [--gui | --headless] [--uninstall]
#
# What it does: downloads the release tarball and SHA256SUMS, verifies the
# checksum, installs the binary to $PREFIX (default ~/.local/bin) and, on macOS,
# removes the quarantine attribute. It never uses sudo and never edits your
# shell profile.
#
# Linux flavours (x86_64 and aarch64):
#   gui       alchemydrop-<ver>-linux-<arch>.tar.gz            glibc >= 2.35, needs WebKitGTK 4.1 + GTK 3 at runtime
#   headless  alchemydrop-headless-<ver>-linux-<arch>-musl.tar.gz   static, no GUI (servers, Alpine, minimal images)
# `--gui` / `--headless` force one. Otherwise the GUI build is chosen only when
# glibc is new enough, WebKitGTK 4.1 is installed (`ldconfig -p`) and a graphical
# session is present (DISPLAY or WAYLAND_DISPLAY); the installer prints which
# flavour it picked and why. Release layout expected under the base URL (GitHub Releases):
#   <base>/latest/download/<file>        for the newest release
#   <base>/download/v<version>/<file>    for a specific one
# For a private repository set GITHUB_TOKEN; it is sent as a bearer token to the
# release host only (through a private curl config, never on the command line).
set -eu

PROG="alchemydrop"
VERSION=""
UNINSTALL=0
FLAVOUR_REQUEST="" # gui | headless | "" (decide automatically)
PREFIX="${PREFIX:-$HOME/.local/bin}"
BASE="${ALCHEMYDROP_RELEASE_BASE:-}"

say() { printf '%s\n' "$*"; }
die() { printf 'install.sh: error: %s\n' "$*" >&2; exit 1; }

usage() {
    cat <<'EOF'
Usage: install.sh [--version X.Y.Z] [--prefix DIR] [--gui | --headless] [--uninstall]

  --gui        Linux: install the GUI build (needs WebKitGTK 4.1 and GTK 3)
  --headless   Linux: install the static build without a window (--ui falls back to --browser)
               Without either flag the installer picks one and says why.

Environment:
  ALCHEMYDROP_RELEASE_BASE  releases URL, e.g. https://host/org/alchemydrop/releases (required to install)
  GITHUB_TOKEN              optional, for private repositories
  PREFIX                    install directory (default: $HOME/.local/bin)
EOF
}

while [ $# -gt 0 ]; do
    case "$1" in
        --version)
            [ $# -ge 2 ] || die "--version needs a value"
            VERSION="${2#v}"
            shift 2
            ;;
        --prefix)
            [ $# -ge 2 ] || die "--prefix needs a value"
            PREFIX="$2"
            shift 2
            ;;
        --gui)
            [ "$FLAVOUR_REQUEST" != "headless" ] || die "--gui and --headless exclude each other"
            FLAVOUR_REQUEST="gui"
            shift
            ;;
        --headless)
            [ "$FLAVOUR_REQUEST" != "gui" ] || die "--gui and --headless exclude each other"
            FLAVOUR_REQUEST="headless"
            shift
            ;;
        --uninstall)
            UNINSTALL=1
            shift
            ;;
        -h | --help)
            usage
            exit 0
            ;;
        *)
            usage >&2
            die "unknown argument: $1"
            ;;
    esac
done

if [ "$UNINSTALL" -eq 1 ]; then
    TARGET="${PREFIX:?}/${PROG:?}"
    if [ -e "$TARGET" ]; then
        rm -f "${TARGET:?}"
        say "Removed $TARGET"
    else
        say "Nothing to remove: $TARGET does not exist"
    fi
    say "Your settings and TLS identity (if any) were left in place; 'alchemydrop config list' shows where."
    exit 0
fi

# ---- platform -------------------------------------------------------------
# Linux flavour choice. Each probe is a function so scripts/test-install.sh can
# shadow `uname`, `ldconfig`, `getconf` and `ldd` on PATH.
have_webkit() {
    for bin in ldconfig /sbin/ldconfig /usr/sbin/ldconfig; do
        if command -v "$bin" >/dev/null 2>&1; then
            "$bin" -p 2>/dev/null | grep -q 'libwebkit2gtk-4\.1\.so' && return 0
            return 1
        fi
    done
    return 1
}

has_display() { [ -n "${DISPLAY:-}" ] || [ -n "${WAYLAND_DISPLAY:-}" ]; }

is_musl() {
    [ -e "${ALCHEMYDROP_TEST_ALPINE_FILE:-/etc/alpine-release}" ] && return 0
    ldd --version 2>&1 | grep -qi musl
}

# prints the glibc version ("2.35") or nothing
glibc_version() { getconf GNU_LIBC_VERSION 2>/dev/null | sed -n 's/^glibc *//p'; }

glibc_at_least_2_35() {
    v="$(glibc_version)"
    [ -n "$v" ] || return 1
    major="${v%%.*}"
    rest="${v#*.}"
    minor="${rest%%.*}"
    case "$major$minor" in *[!0-9]*) return 1 ;; esac
    [ "$major" -gt 2 ] || { [ "$major" -eq 2 ] && [ "$minor" -ge 35 ]; }
}

# sets FLAVOUR and FLAVOUR_WHY
choose_flavour() {
    case "$FLAVOUR_REQUEST" in
        gui)
            FLAVOUR=gui
            FLAVOUR_WHY="requested with --gui"
            return
            ;;
        headless)
            FLAVOUR=headless
            FLAVOUR_WHY="requested with --headless"
            return
            ;;
    esac
    FLAVOUR=headless
    if is_musl; then
        FLAVOUR_WHY="this system uses musl libc (for example Alpine); the GUI build needs glibc"
    elif ! glibc_at_least_2_35; then
        FLAVOUR_WHY="glibc $(glibc_version) is older than 2.35 (or could not be read); the GUI build needs 2.35 or newer"
    elif ! have_webkit; then
        FLAVOUR_WHY="WebKitGTK 4.1 (libwebkit2gtk-4.1) was not found by ldconfig -p"
    elif ! has_display; then
        FLAVOUR_WHY="no graphical session (DISPLAY and WAYLAND_DISPLAY are unset)"
    else
        FLAVOUR=gui
        FLAVOUR_WHY="WebKitGTK 4.1 is installed and a graphical session is available"
    fi
}

OS="$(uname -s)"
case "$OS" in
    Darwin)
        ASSET_PATTERN='^alchemydrop-[0-9].*-macos-universal[.]tar[.]gz$'
        [ -z "$FLAVOUR_REQUEST" ] || die "--gui and --headless only apply to Linux (the macOS build always includes the window)"
        ;;
    Linux)
        MACHINE="$(uname -m)"
        case "$MACHINE" in
            x86_64 | amd64) ARCH="x86_64" ;;
            aarch64 | arm64) ARCH="aarch64" ;;
            *) die "no Linux build for $MACHINE (releases cover x86_64 and aarch64)" ;;
        esac
        choose_flavour
        say "Linux $ARCH: installing the $FLAVOUR build ($FLAVOUR_WHY)."
        if [ "$FLAVOUR" = "gui" ]; then
            ASSET_PATTERN="^alchemydrop-[0-9].*-linux-${ARCH}[.]tar[.]gz\$"
        else
            ASSET_PATTERN="^alchemydrop-headless-[0-9].*-linux-${ARCH}-musl[.]tar[.]gz\$"
        fi
        ;;
    *) die "no release for $OS (macOS and Linux are supported)" ;;
esac

[ -n "$BASE" ] || die "set ALCHEMYDROP_RELEASE_BASE to the releases URL (e.g. https://host/org/alchemydrop/releases)"
BASE="${BASE%/}"
case "$BASE" in
    https://* | http://* | file://*) ;;
    *) die "ALCHEMYDROP_RELEASE_BASE must be an http(s) or file URL" ;;
esac
case "$VERSION" in
    "" | [0-9]*) ;;
    *) die "invalid version: $VERSION" ;;
esac
case "$VERSION" in
    *[!0-9A-Za-z.+-]*) die "invalid version: $VERSION" ;;
esac

command -v curl >/dev/null 2>&1 || die "curl is required"
command -v tar >/dev/null 2>&1 || die "tar is required"
if command -v shasum >/dev/null 2>&1; then
    sha256() { shasum -a 256 "$1" | cut -d ' ' -f 1; }
elif command -v sha256sum >/dev/null 2>&1; then
    sha256() { sha256sum "$1" | cut -d ' ' -f 1; }
else
    die "shasum or sha256sum is required"
fi

WORK="$(mktemp -d "${TMPDIR:-/tmp}/alchemydrop-install.XXXXXX")"
[ -n "$WORK" ] && [ -d "$WORK" ] || die "could not create a temporary directory"
trap 'rm -rf "${WORK:?}"' EXIT INT TERM
chmod 700 "$WORK"

# Private curl config: the token never appears in the process list.
CURL_CONFIG="$WORK/curl.conf"
: >"$CURL_CONFIG"
chmod 600 "$CURL_CONFIG"
if [ -n "${GITHUB_TOKEN:-}" ]; then
    printf 'header = "Authorization: Bearer %s"\n' "$GITHUB_TOKEN" >"$CURL_CONFIG"
fi

fetch() { # url dest
    curl --fail --silent --show-error --location \
        --config "$CURL_CONFIG" --output "$2" "$1" || die "download failed: $1"
}

if [ -z "$VERSION" ]; then
    ROOT_URL="$BASE/latest/download"
else
    ROOT_URL="$BASE/download/v$VERSION"
fi

say "Downloading SHA256SUMS from $ROOT_URL"
fetch "$ROOT_URL/SHA256SUMS" "$WORK/SHA256SUMS"

# The asset name is in the checksum file, so "latest" needs no API call.
ASSET="$(awk -v re="$ASSET_PATTERN" '$2 ~ re { print $2; exit }' "$WORK/SHA256SUMS")"
[ -n "$ASSET" ] || die "SHA256SUMS lists no archive matching $ASSET_PATTERN"
case "$ASSET" in
    */* | *..*) die "unexpected asset name: $ASSET" ;;
esac
EXPECTED="$(awk -v f="$ASSET" '$2 == f { print $1; exit }' "$WORK/SHA256SUMS")"

say "Downloading $ASSET"
fetch "$ROOT_URL/$ASSET" "$WORK/$ASSET"

ACTUAL="$(sha256 "$WORK/$ASSET")"
if [ "$ACTUAL" != "$EXPECTED" ]; then
    die "checksum mismatch for $ASSET (expected $EXPECTED, got $ACTUAL); nothing was installed"
fi
say "Checksum OK ($ACTUAL)"

mkdir "$WORK/extract"
tar -xzf "$WORK/$ASSET" -C "$WORK/extract" || die "could not unpack $ASSET"
BIN="$(find "$WORK/extract" -type f -name "$PROG" | head -n 1)"
[ -n "$BIN" ] || die "$ASSET contains no $PROG binary"

mkdir -p "$PREFIX"
cp "$BIN" "$PREFIX/$PROG.new"
chmod 755 "$PREFIX/$PROG.new"
mv -f "$PREFIX/$PROG.new" "$PREFIX/$PROG"

if command -v xattr >/dev/null 2>&1; then
    xattr -d com.apple.quarantine "$PREFIX/$PROG" 2>/dev/null || true
fi

say "Installed $("$PREFIX/$PROG" --version 2>/dev/null || echo "$PROG") to $PREFIX/$PROG"
case ":${PATH}:" in
    *":$PREFIX:"*) ;;
    *) say "Add it to your PATH:  export PATH=\"$PREFIX:\$PATH\"" ;;
esac
say "Next: run 'alchemydrop doctor' to check your network, then 'alchemydrop share <folder>'."
