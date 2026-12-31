# AlchemyDrop

Share files over the LAN. One laptop runs `alchemydrop share <folder>`; anyone on the same Wi-Fi opens the
printed link in a browser (or runs `alchemydrop get`), browses, selects and downloads. Nothing is installed on the
receiving computer and nothing leaves the local network: no cloud, no account, no telemetry, no update checks.

> Internal tool, version 1.2.0 (macOS, Linux and Windows). See [`CHANGELOG.md`](CHANGELOG.md) for what is in it,
> [`docs/PROGRESS.md`](docs/PROGRESS.md) for what has and has not been verified yet, and
> [`plan.md`](plan.md) / [`docs/architecture.md`](docs/architecture.md) for the design.

## Install (macOS, Linux and Windows)

```sh
ALCHEMYDROP_RELEASE_BASE=https://<your-github-host>/<org>/alchemydrop/releases \
  sh -c "$(curl -fsSL "$ALCHEMYDROP_RELEASE_BASE/latest/download/install.sh")"
alchemydrop --version
alchemydrop doctor
```

`scripts/install.sh` detects the operating system and CPU, downloads the matching tarball and `SHA256SUMS` for the
release, **verifies the checksum**, installs to `~/.local/bin` (change with `PREFIX=...`) and, on macOS, removes the
quarantine flag. It needs no `sudo`. For a private repository export `GITHUB_TOKEN` first. `--version 1.2.0` picks a
release, `--uninstall` removes the binary. The macOS binary is ad-hoc signed only (not notarized): if you download the
tarball in a browser instead, run `xattr -d com.apple.quarantine alchemydrop` once.
Details and manual install: [user guide, share](docs/user-guide/share.md).

### Windows 10 / 11 (x86_64)

```powershell
$env:ALCHEMYDROP_RELEASE_BASE = 'https://<your-github-host>/<org>/alchemydrop/releases'
Invoke-WebRequest "$env:ALCHEMYDROP_RELEASE_BASE/latest/download/install.ps1" -OutFile install.ps1
.\install.ps1
alchemydrop --version; alchemydrop doctor
```

`scripts/install.ps1` downloads `alchemydrop-<ver>-windows-x86_64.zip` and `SHA256SUMS`, **verifies the checksum**,
installs to `%LOCALAPPDATA%\Programs\AlchemyDrop`, adds that folder to your *user* PATH and removes the download mark.
No administrator rights; `-Uninstall` removes it. The exe is **not code-signed**: a browser download shows SmartScreen
("More info > Run anyway"), and the first share makes Windows ask to allow network access: tick **Private networks**.
The window needs the WebView2 runtime (in Windows 11 and current Windows 10); without it `--ui` falls back to
`--browser`. On Windows, hidden and system files, junctions, mount points, symlinks, `desktop.ini`, alternate data
streams and DOS device names are never shared; OneDrive "cloud" files are shared and marked. The Windows build has so far
only been compiled and fixture-tested on a Mac: open items are in [`docs/PROGRESS.md`](docs/PROGRESS.md), the manual
matrix is [`docs/manual-tests/windows.md`](docs/manual-tests/windows.md).

### Linux: two flavours

| Flavour | File | Needs | Use it for |
|---|---|---|---|
| **GUI** | `alchemydrop-<ver>-linux-{x86_64,aarch64}.tar.gz` | glibc 2.35+ (Ubuntu 22.04+, Debian 12, Fedora 39+) and **WebKitGTK 4.1 + GTK 3 installed, even to share from the terminal** | desktops: `--ui` opens a native window |
| **Headless** | `alchemydrop-headless-<ver>-linux-{x86_64,aarch64}-musl.tar.gz` | nothing (fully static) | servers, containers, Alpine, a Raspberry Pi without a desktop; `--ui` falls back to the terminal and `--browser` |

The installer chooses and says why: GUI only when glibc is 2.35+, `libwebkit2gtk-4.1` is in `ldconfig -p` and a
graphical session exists (`DISPLAY` or `WAYLAND_DISPLAY`); otherwise headless. Force one with `--gui` or `--headless`.
If the GUI build will not start because of a missing library, install it
(`sudo apt install libwebkit2gtk-4.1-0` on Debian/Ubuntu, `sudo dnf install webkit2gtk4.1` on Fedora) or switch to the
headless build. `alchemydrop doctor` tells you which applies.

On Linux `doctor` also reads your firewall (`ufw`, `firewalld`) without `sudo` and **prints, never runs,** the command
that would open port 47800/tcp, and warns when it sees WSL (its NAT network hides the machine from your LAN).
Keep-awake during transfers uses systemd-logind (a message is logged once if it is unavailable). `--browser` prints the
dashboard address instead of opening a browser when there is no graphical session or no `xdg-open`.

## 30-second quickstart

```sh
alchemydrop share ~/Documents/project
```

The terminal shows a link and a QR code, for example `http://192.168.1.20:47800/s/Xk3d9QaP#k=...`. Open it on any
device on the same network. That's it. Press `q` to stop sharing.

## Three ways to run the sender

| Mode | Start with | What you get |
|---|---|---|
| Terminal | `alchemydrop share <paths...>` | Live screen: link, QR code, receivers, transfers with speed and ETA |
| Browser dashboard | `--browser` (or press `b`) | A page on `127.0.0.1` (this computer only) to manage the share |
| Native window | `--ui` or `alchemydrop ui` | Drag folders in, copy the link, watch receivers; falls back to the dashboard without a display |

Useful options: `--password` (prompted, never echoed) · `--expire 2h` · `--max-downloads N` · `--tls` (encrypted) ·
`--hash` (pre-compute SHA-256) · `--iface en0` · `--access-log FILE`. Defaults can be stored with
`alchemydrop config set iface en0` (also `port`, `admin_port`, `tls`, `expire`). Full guide: [docs/user-guide/share.md](docs/user-guide/share.md).

## Receiving

* **Browser (nothing to install):** open the link, browse, preview, search, select, download a file or a ZIP of a
  selection. See [docs/user-guide/receive-browser.md](docs/user-guide/receive-browser.md).
* **Command line, for big transfers:** `alchemydrop get '<link>' -o ~/Downloads/project` uses several connections,
  resumes after network drops and verifies SHA-256. See [docs/user-guide/get.md](docs/user-guide/get.md).

## Security model in short

* Plain HTTP is the default and is **not encrypted**: anyone who can capture traffic on your network can read the
  files and the session cookie. For confidential files use `--tls` ([docs/user-guide/tls.md](docs/user-guide/tls.md))
  and your organisation's data-classification rules.
* The link carries a random token in the `#...` fragment (never sent in a request); it is exchanged once for a
  `HttpOnly` cookie bound to the receiver's IP address. Optional password (Argon2id), expiry, download limit, kick.
* Only regular, non-hidden files are shared. **Dotfiles, macOS-hidden items and every symlink are always excluded**
  (on Windows also hidden/system files and every reparse point except cloud placeholders), with no switch to turn that off. Every path goes through one resolver that rejects traversal.
* The sender listens on one private LAN address only. The management dashboard listens on `127.0.0.1` only.
  Requests from public addresses are refused. There is no UPnP and no outbound network use.
* Secrets (tokens, passwords, cookies, private keys) are never logged. Limits protect the sender: request header
  size, body size, 256 concurrent connections, 64 sessions per share, timeouts for slow clients.
* The release binary is ad-hoc signed on macOS (not Developer-ID signed or notarized) and unsigned on Windows, and your firewall or endpoint tool may
  react to a new unsigned program opening a port.

The full self-review is in [docs/security-review-v1.0.md](docs/security-review-v1.0.md); the Windows addendum is
[docs/security-review-v1.2.md](docs/security-review-v1.2.md).

## Limitations

* **Client isolation:** many guest and corporate Wi-Fi networks stop devices from talking to each other.
  AlchemyDrop cannot work around that; `alchemydrop doctor --probe` tells you whether it is the problem.
* HTTP is unencrypted by default (see above); `--tls` uses a self-signed certificate, so browsers warn.
* Browsers cannot resume a ZIP download. Use `alchemydrop get` for very large folders.
* Plain-HTTP shares are not usable from some locked-down browsers that force HTTPS.
* macOS (v1.0), Linux (v1.1) and Windows (v1.2) are supported. The Linux and Windows builds have so far only been
  compiled and fixture-tested on a Mac: the open items are in [`docs/PROGRESS.md`](docs/PROGRESS.md) and the manual
  matrices are [`docs/manual-tests/linux.md`](docs/manual-tests/linux.md) and
  [`docs/manual-tests/windows.md`](docs/manual-tests/windows.md). The Windows exe is not code-signed, and Windows on
  ARM runs the x86_64 build under emulation (no native ARM64 build yet).
* On Linux, file names that are not valid UTF-8 are shared (shown with a replacement character, downloaded
  byte-exact), and names that differ only in case are separate files, so a ZIP of such a pair can collide when
  extracted on macOS or Windows. `alchemydrop get` saves bad bytes as `%XX`.

## Troubleshooting

Run `alchemydrop doctor`. It checks interfaces, ports, the local firewall and your TLS identity without changing
anything, and prints a one-line fix for each problem. More: [docs/user-guide/troubleshooting.md](docs/user-guide/troubleshooting.md).

## Commands

| Command | Purpose |
|---|---|
| `alchemydrop share <paths...>` | Share files and folders |
| `alchemydrop ui` | Open the native window with nothing shared yet |
| `alchemydrop get <url>` | Download a share (parallel, resumable, verified) |
| `alchemydrop doctor [--json] [--probe] [--disk FILE]` | Diagnose network and environment problems (read-only) |
| `alchemydrop cert show\|rotate` | TLS device identity |
| `alchemydrop config get\|set\|list` | Stored defaults |
| `alchemydrop --version` | Version, git hash, build date, features |

Exit codes: `0` ok · `1` runtime error (or a failed `doctor` check) · `2` usage · `3` no usable LAN interface ·
`4` requested port in use · `5`-`7` `get` pin / auth / partial failures.

## Development

Prerequisites: Rust (pinned by `rust-toolchain.toml`, install via [rustup](https://rustup.rs)), Node 24, and on Linux
the Tauri build packages (`libwebkit2gtk-4.1-dev libgtk-3-dev libayatana-appindicator3-dev librsvg2-dev`).
For the full gate also `cargo install --locked cargo-deny cargo-audit`.

```bash
cargo xtask web                          # install npm deps + build the web bundles (needed before cargo build)
cargo run -p alchemydrop-cli -- share ./some-folder
cargo xtask ci                           # fmt, web checks, clippy, tests, headless build, type sync, deny/audit
cargo xtask dist [--target <triple>]     # release binary -> target/dist/
sh scripts/test-install.sh               # install.sh against a locally served fake release (macOS + Linux flavours)
# Windows (PowerShell): scripts\test-install.ps1, scripts\smoke-test.ps1 -Binary target\debug\alchemydrop.exe
sh scripts/smoke-test.sh --ui-fallback target/debug/alchemydrop   # --version, doctor, share, healthz, get, --ui fallback
cargo xtask dist --target x86_64-unknown-linux-musl --headless    # static headless build (needs musl-tools)
cargo xtask verify-static target/dist/alchemydrop-x86_64-unknown-linux-musl
cargo +nightly fuzz run --fuzz-dir fuzz vfs_resolve   # also range_header, zip_plan_names, manifest_line_parse, url_fragment_parse
```

> **Walmart laptops:** public npm tarballs are blocked by the proxy. Point npm at the internal mirror:
> `export NPM_CONFIG_REGISTRY=https://npm.ci.artifacts.walmart.com/artifactory/api/npm/npme-npm`
> (the committed lockfile uses standard `registry.npmjs.org` URLs; npm rewrites the host automatically).

### Layout

```
crates/core    engine: interfaces, config, shares, VFS, auth, transfer, ZIP, TLS identity, AdminService
crates/server  axum routers + embedded web assets + DTOs (ts-rs -> web/src/shared/api/generated)
crates/client  `alchemydrop get` engine
crates/gui     Tauri v2 window as a library (feature "gui")
crates/cli     the `alchemydrop` binary (share, get, doctor, cert, config)
xtask          cargo xtask {web, ci, gen-types, dist, verify-static, bench}
fuzz           cargo-fuzz targets and seed corpora
scripts        install.sh / install.ps1, their tests, and the per-binary smoke tests
web            React + TS + Vite: receiver / admin / desktop bundles
docs           user guides, architecture, security review, PROGRESS.md, ADRs, phase prompts
```

Internal use only. See `LICENSE`.
