# AlchemyDrop

Share files over the LAN. One laptop runs `alchemydrop share <paths>`; anyone on the same
Wi-Fi opens the printed URL in a browser, browses, selects and downloads. Nothing is installed
on the receiving computer and nothing leaves the local network.

> Internal tool. Status: **M0 skeleton** — the binary, web bundles, launch modes and CI exist;
> real sharing arrives in M1. See [`plan.md`](plan.md) for the architecture,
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
| `alchemydrop share <paths…> [--ui \| --browser]` | Share files/folders | skeleton (M0) |
| `alchemydrop ui` | Open the window with nothing shared | skeleton (M0) |
| `alchemydrop get <url>` | Download from the CLI (parallel, resumable) | M6 |
| `alchemydrop doctor` | Diagnose network problems | M7 |
| `alchemydrop cert show\|rotate` | TLS device identity | M6 |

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
