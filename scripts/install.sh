#!/bin/sh
# AlchemyDrop installer (macOS).
#
#   ALCHEMYDROP_RELEASE_BASE=https://<host>/<org>/alchemydrop/releases \
#     sh install.sh [--version 1.0.0] [--prefix DIR] [--uninstall]
#
# What it does: downloads the release tarball and SHA256SUMS, verifies the
# checksum, installs the binary to $PREFIX (default ~/.local/bin) and removes
# the macOS quarantine attribute. It never uses sudo and never edits your shell
# profile. Release layout expected under the base URL (GitHub Releases):
#   <base>/latest/download/<file>        for the newest release
#   <base>/download/v<version>/<file>    for a specific one
# For a private repository set GITHUB_TOKEN; it is sent as a bearer token to the
# release host only (through a private curl config, never on the command line).
set -eu

PROG="alchemydrop"
VERSION=""
UNINSTALL=0
PREFIX="${PREFIX:-$HOME/.local/bin}"
BASE="${ALCHEMYDROP_RELEASE_BASE:-}"

say() { printf '%s\n' "$*"; }
die() { printf 'install.sh: error: %s\n' "$*" >&2; exit 1; }

usage() {
    cat <<'EOF'
Usage: install.sh [--version X.Y.Z] [--prefix DIR] [--uninstall]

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
OS="$(uname -s)"
case "$OS" in
    Darwin) ASSET_OS="macos-universal" ;;
    *) die "no release for $OS yet (this version ships a macOS universal binary only)" ;;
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
ASSET="$(awk -v os="$ASSET_OS" '$2 ~ ("^alchemydrop-.*-" os "\\.tar\\.gz$") { print $2; exit }' "$WORK/SHA256SUMS")"
[ -n "$ASSET" ] || die "SHA256SUMS lists no $ASSET_OS archive"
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
