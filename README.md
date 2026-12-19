# AlchemyDrop

Share files over the LAN. One laptop runs `alchemydrop share <paths>`; anyone on the same
Wi-Fi opens the printed URL in a browser, browses, selects and downloads. Nothing is installed
on the receiving computer and nothing leaves the local network.

> Internal tool. Status: **M4** — sharing, browsing, ZIP, transfer metering, the terminal UI and
> the browser dashboard work; the native window (M5), `--tls` and `get` (M6) are still to come. See [`plan.md`](plan.md) for the architecture,
> [`docs/prompts/`](docs/prompts/README.md) for the phase plan and
> [`docs/PROGRESS.md`](docs/PROGRESS.md) for current status.

## Quickstart (development)

Prerequisites: Rust (pinned by `rust-toolchain.toml`, install via [rustup](https://rustup.rs)),
Node 24, and on Linux the Tauri build packages
(`libwebkit2gtk-4.1-dev libgtk-3-dev libayatana-appindicator3-dev librsvg2-dev`).

```bash
cargo xtask web                                    # install npm deps + build the web bundles
cargo run -p alchemydrop-cli -- share ./some-folder           # terminal mode
cargo run -p alchemydrop-cli -- share ./some-folder --browser # + local dashboard in your browser
cargo run -p alchemydrop-cli -- share ./some-folder --ui      # native window
```

> **Walmart laptops:** public npm tarballs are blocked by the proxy. Point npm at the internal
> mirror for the shell session: `export NPM_CONFIG_REGISTRY=https://npm.ci.artifacts.walmart.com/artifactory/api/npm/npme-npm`
> (the committed lockfile uses standard `registry.npmjs.org` URLs; npm rewrites the host automatically).

## Commands

| Command | Purpose | Status |
|---|---|---|
| `alchemydrop share <paths…> [--browser \| --ui] [--password] [--expire 2h] [--max-downloads N] [--access-log FILE] [--no-tui]` | Share files/folders | works (window: M5) |
| `alchemydrop ui` | Open the window with nothing shared | skeleton (M0), window in M5 |
| `alchemydrop get <url>` | Download from the CLI (parallel, resumable) | M6 |
| `alchemydrop doctor` | Diagnose network problems | M7 |
| `alchemydrop cert show\|rotate` | TLS device identity | M6 |

### Sender modes

`share` always runs the receiver server on your LAN address. What you see on this computer depends on how you start it:

| Mode | How | What you get |
|---|---|---|
| Terminal UI | `alchemydrop share <paths…>` in a terminal | Live screen: host, interface, URL, QR code (hidden below 40 rows × 100 columns, `r` toggles it), expiry countdown, password state, a **Receivers** table and a **Transfers** table with progress bars, speed and ETA. |
| Plain log | stdout is not a terminal (pipe, CI) or `--no-tui` | A banner, then one line per event (receiver connected, download started/finished, share ended). No tokens or passwords are ever printed after the banner. |
| Browser dashboard | `--browser`, or press `b` in the terminal UI | A page on `http://127.0.0.1:<port>/admin` (loopback only, never reachable from the LAN) to create shares, copy the link, see the QR code, watch receivers and downloads live, kick a receiver, change password / expiry / download limit, stop, and read the access log. The address printed carries an access key in `#t=…` (a URL fragment, so it is never sent in a request); the page signs in with it and removes it from the address bar. |
| Native window | `--ui` | M5. Until then it falls back to the browser dashboard. |

Terminal keys: `q` stop and quit (asks first if downloads are running) · `↑ ↓` choose a receiver · `k` kick · `c` copy the URL (OSC 52, works over SSH on terminals that allow it) · `p` set/change/remove the password (typing is masked; asks whether to sign out connected receivers) · `e` change the expiry (`30m`, `2h`, `never`) · `r` QR on/off · `b` open the dashboard · `u` hint to restart with `--ui` · `?` help. The terminal is restored on `q`, Ctrl+C, SIGTERM and on a panic.

Limits and logs: `--expire` ends the share after that long (in-flight downloads are cut). `--max-downloads N` counts **completed** whole-file and ZIP downloads (partial/range requests do not count); when the limit is reached new downloads are refused, running ones finish, and then the share ends. `--access-log FILE` appends every access (sign-ins, listings, downloads, previews, kicks) as JSON lines with mode `0600`; the log holds no tokens, passwords or cookies.

While a transfer is running the computer is kept awake (display may still sleep); this is released 30 s after the last transfer ends.

When a share ends, receivers see "This share has been stopped by the sender.", "This share has expired." or, after a kick, "You were disconnected by the sender." Changing the password with "sign out" sends connected receivers back to the unlock screen.

Exit codes: `0` ok · `1` runtime error · `2` usage / not implemented yet · `3` no usable LAN
interface · `4` requested port in use.

## Developer gate

```bash
cargo xtask ci     # fmt, web lint/typecheck/test/build, clippy, tests, headless build, TS type sync
cargo xtask dist   # release binary → target/dist/alchemydrop
```

Run `cargo xtask web` before building the Rust crates: they embed `web/dist` at compile time and
fail with `web assets missing: run cargo xtask web` otherwise.

## Layout

```
crates/core    engine (interfaces, secrets, later: shares, VFS, auth, transfer)
crates/server  axum routers + embedded web assets + DTOs (ts-rs → web/src/shared/api/generated)
crates/client  `alchemydrop get` engine (M6)
crates/gui     Tauri v2 window as a library (feature "gui")
crates/cli     the `alchemydrop` binary
xtask          cargo xtask {web, ci, gen-types, dist}
web            React + TS + Vite: receiver / admin / desktop bundles
docs           PROGRESS.md, phase prompts, ADRs
```

Internal use only. See `LICENSE`.
