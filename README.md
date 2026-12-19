# AlchemyDrop

Share files over the LAN. One laptop runs `alchemydrop share <folder>`; anyone on the same Wi-Fi opens the
printed link in a browser (or runs `alchemydrop get`), browses, selects and downloads. Nothing is installed on the
receiving computer and nothing leaves the local network: no cloud, no account, no telemetry, no update checks.

> Internal tool, version 1.0.0 (macOS). See [`CHANGELOG.md`](CHANGELOG.md) for what is in it,
> [`docs/PROGRESS.md`](docs/PROGRESS.md) for what has and has not been verified yet, and
> [`plan.md`](plan.md) / [`docs/architecture.md`](docs/architecture.md) for the design.

## Install (macOS)

```sh
ALCHEMYDROP_RELEASE_BASE=https://<your-github-host>/<org>/alchemydrop/releases \
  sh -c "$(curl -fsSL "$ALCHEMYDROP_RELEASE_BASE/latest/download/install.sh")"
alchemydrop --version
alchemydrop doctor
```

`scripts/install.sh` downloads the universal tarball and `SHA256SUMS` for the release, **verifies the checksum**,
installs to `~/.local/bin` (change with `PREFIX=...`), and removes the quarantine flag. It needs no `sudo`. For a
private repository export `GITHUB_TOKEN` first. `--version 1.0.0` picks a release, `--uninstall` removes the binary.
The binary is ad-hoc signed only (not notarized): if you download the tarball in a browser instead,
run `xattr -d com.apple.quarantine alchemydrop` once. Details and manual install: [user guide, share](docs/user-guide/share.md).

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
* Only regular, non-hidden files are shared. **Dotfiles, macOS-hidden items and every symlink are always excluded**,
  with no switch to turn that off. Every path goes through one resolver that rejects traversal.
* The sender listens on one private LAN address only. The management dashboard listens on `127.0.0.1` only.
  Requests from public addresses are refused. There is no UPnP and no outbound network use.
* Secrets (tokens, passwords, cookies, private keys) are never logged. Limits protect the sender: request header
  size, body size, 256 concurrent connections, 64 sessions per share, timeouts for slow clients.
* The release binary is ad-hoc signed, not Developer-ID signed or notarized, and your firewall or endpoint tool may
  react to a new unsigned program opening a port.

The full self-review is in [docs/security-review-v1.0.md](docs/security-review-v1.0.md).

## Limitations

* **Client isolation:** many guest and corporate Wi-Fi networks stop devices from talking to each other.
  AlchemyDrop cannot work around that; `alchemydrop doctor --probe` tells you whether it is the problem.
* HTTP is unencrypted by default (see above); `--tls` uses a self-signed certificate, so browsers warn.
* Browsers cannot resume a ZIP download. Use `alchemydrop get` for very large folders.
* Plain-HTTP shares are not usable from some locked-down browsers that force HTTPS.
* macOS is the supported platform for v1.0. Linux (v1.1) and Windows (v1.2) are planned.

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
sh scripts/test-install.sh               # install.sh against a locally served fake release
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
xtask          cargo xtask {web, ci, gen-types, dist, bench}
fuzz           cargo-fuzz targets and seed corpora
scripts        install.sh and its test
web            React + TS + Vite: receiver / admin / desktop bundles
docs           user guides, architecture, security review, PROGRESS.md, ADRs, phase prompts
```

Internal use only. See `LICENSE`.
