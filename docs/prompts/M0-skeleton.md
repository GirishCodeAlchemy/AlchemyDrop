# Phase M0 — Skeleton & Single-Binary Plumbing

> Paste this entire file into a fresh agent session at the repo root.
> Prerequisites: none (first phase). Platform focus: **macOS** (must also compile on Linux CI).

---

## Role
You are a senior Rust + TypeScript engineer bootstrapping a production codebase. You value correct foundations over features: reproducible builds, strict lints, clean crate boundaries, and a CI gate that later phases can rely on.

## Read first (mandatory, in this order)
1. `AGENTS.md`: invariants and conventions (binding).
2. `plan.md`: §0, §2, §4, §9.1, §9.3 (process model), §13.3.
3. `docs/PROGRESS.md`

Then confirm in one short paragraph what you're about to build before writing code.

## Objective
Produce a Cargo workspace + Vite web app that compiles to **one binary, `alchemydrop`**. `alchemydrop share <path>` starts an HTTP server on the LAN IP and serves a placeholder receiver page. The same binary can also open a placeholder native window (`--ui`) or open a placeholder dashboard in the default browser (`--browser`). Add the CI gate.

## Scope
**In:** workspace + crates + features, xtask, rust-toolchain, lints, clippy disallowed-methods, Vite multi-entry app, asset embedding, LAN interface detection, HTTP server skeleton, CLI surface (stubs allowed), main-thread handoff for `--ui`, loopback admin listener for `--browser`, graceful shutdown, logging, CI workflow, ts-rs type generation pipeline.
**Out:** shares/auth/VFS (M1), explorer UI (M2), ZIP (M3), real dashboard (M4), real window features (M5), TLS (M6).

## Contracts

### Crates & features
| Crate | Kind | Package name | Notes |
|---|---|---|---|
| `crates/core` | lib | `alchemydrop-core` | feature `tls` (empty for now) |
| `crates/server` | lib | `alchemydrop-server` | feature `tls` → `alchemydrop-core/tls` |
| `crates/client` | lib | `alchemydrop-client` | empty lib with module doc for now |
| `crates/gui` | lib | `alchemydrop-gui` | Tauri v2; not bundled |
| `crates/cli` | bin | `alchemydrop-cli`, `[[bin]] name = "alchemydrop"` | `default = ["gui", "tls"]`, `gui = ["dep:alchemydrop-gui"]`, `tls = ["alchemydrop-server/tls"]` |
| `xtask` | bin | `xtask` | `.cargo/config.toml` alias `xtask = "run -p xtask --"` |

`cargo build -p alchemydrop-cli --no-default-features --features tls` (the headless build) **must compile without any Tauri/WebKit dependency.**

### CLI surface (clap derive) — final shape, stubs allowed
```
alchemydrop [-v|-vv] [--log-format text|json] <COMMAND>

share <PATHS>... [--ui | --browser] [--tls] [--password] [--expire <DURATION>]
                 [--max-downloads <N>] [--iface <NAME>] [--port <PORT>=47800]
                 [--admin-port <PORT>=47801] [--bind <IP>] [--hash]
ui
get <URL> [-o <DIR>] [--parallel <N>=8] [--segments <N>=4] [--insecure-accept-any-cert]
doctor
cert <show|rotate>
config <get|set> <KEY> [VALUE]
```
- `--ui` and `--browser` are mutually exclusive (clap `conflicts_with`).
- Unimplemented commands/flags print `"<feature> is not available yet (planned in M<N>)"` and exit with code **2**.
- Exit codes: `0` ok · `1` runtime error · `2` usage/not implemented · `3` no usable LAN interface · `4` requested port in use.

### Process model (`crates/cli/src/main.rs`)
```text
fn main() -> ExitCode
  parse args → init tracing
  build tokio multi-thread runtime explicitly (NO #[tokio::main])
  match mode:
    Terminal | Browser → runtime.block_on(run_share(...))
    Ui (feature "gui") → runtime.spawn(run_share(...)); alchemydrop_gui::run(runtime.handle().clone(), shutdown_token)
                         // Tauri owns the MAIN thread (macOS requirement); returns when window closes
    Ui (no "gui" feature, or webview init fails) → warn + fall back to Browser
  on exit: cancel shutdown token, graceful drain (max 5 s), exit code
```

### Network
- `core::net::select_interface(pref: Option<&str>) -> Result<LanInterface, NetError>`: up, non-loopback, private IPv4 (RFC 1918) preferred, then IPv6 ULA; prefer the default-route interface; return all candidates for display. Mark interfaces whose name or description suggests VPN (`utun*`, `ppp*`, `tun*`, `wg*`, `tap*`) with `is_vpn_like = true` and never auto-pick them if another candidate exists.
- The LAN listener binds `<iface_ip>:<port>`. If the port is busy and the user didn't pass `--port`, try the next 10 ports, then an ephemeral one. If the user passed `--port`, exit with code 4.
- The admin listener binds `127.0.0.1:<admin_port>` only. Add `debug_assert!` plus a runtime check: refuse to start if the resolved address isn't loopback.

### HTTP skeleton (`crates/server`)
- `GET /healthz` → `200 {"status":"ok","version":"x.y.z"}`
- `GET /s/:share_id` → receiver `index.html` (embedded)
- `GET /assets/*` → embedded receiver assets with correct `Content-Type` and `Cache-Control: public, max-age=31536000, immutable` for hashed files
- Admin listener: `GET /admin` → admin `index.html`, `GET /admin/assets/*`
- Global middleware: request tracing (no query strings or fragments logged), `X-Content-Type-Options: nosniff`, `Referrer-Policy: no-referrer`, a strict CSP on HTML (`default-src 'self'; img-src 'self' data: blob:; media-src 'self' blob:; style-src 'self' 'unsafe-inline'; frame-ancestors 'none'`), and **no HSTS**.

### Web (`web/`)
- Vite + React + TS (`strict`), multi-page: `receiver.html`, `admin.html`, `desktop.html` → `web/dist/{receiver,admin,desktop}/`. Each page uses a **relative/configured base** so assets resolve under `/assets/` (receiver), `/admin/assets/` (admin), and Tauri (desktop).
- Placeholder pages show "AlchemyDrop · receiver/admin/desktop" and the server version fetched from `/healthz` (receiver/admin only).
- ESLint (typescript-eslint, react-hooks) + Prettier + Vitest. Add `no-restricted-properties`/`no-restricted-globals` rules banning `navigator.clipboard`, `navigator.serviceWorker`, `crypto.subtle`, `window.showSaveFilePicker`, `window.showOpenFilePicker` in `src/receiver/**` and `src/shared/**`.
- Scripts: `dev`, `build`, `lint`, `typecheck`, `test`, `format`.

### Asset embedding
- `rust-embed` in `server` (receiver + admin) and `gui` (desktop). If `web/dist/*` is missing at build time, **fail with a clear message**: `"web assets missing: run cargo xtask web"`. Don't call npm from `build.rs`.
- Tauri: `crates/gui/tauri.conf.json` with bundling disabled, `frontendDist` pointing at `../../web/dist/desktop`, the window titled "AlchemyDrop", and a CSP equivalent to the one above. Use `tauri-build` in `build.rs`. Verify the exact Tauri v2 config schema against the version you add.

### xtask
`cargo xtask web` (npm ci + build) · `cargo xtask ci` (full gate from AGENTS.md §4) · `cargo xtask gen-types [--check]` (ts-rs export; `--check` fails if generated files differ) · `cargo xtask dist` (release build of the binary into `target/dist/`; for now host target only).

### Type generation
- `server::dto` module with `#[derive(Serialize, Deserialize, TS)]` and `#[ts(export)]`. Start with `HealthResponse`. Output: `web/src/shared/api/generated/*.ts`.

### Repo hygiene
`rust-toolchain.toml`, `.editorconfig`, `.gitignore` (target, node_modules, web/dist, .DS_Store), `clippy.toml` with `disallowed-methods` (`std::fs::read`, `std::fs::read_to_string`, `std::io::Read::read_to_end`, `std::io::Read::read_to_string`, `tokio::fs::read`, `tokio::fs::read_to_string`), `[workspace.lints]` (`rust.unsafe_code = "forbid"` except core, `clippy.all = "warn"`, selected pedantic lints), `LICENSE` placeholder (internal), `README.md` with dev quickstart. Move the existing empty `src/` out of the way (delete it if empty). `web/` is reused.

### CI (`.github/workflows/ci.yml`)
Jobs: `macos-14` (primary) and `ubuntu-22.04` (install `libwebkit2gtk-4.1-dev libgtk-3-dev libayatana-appindicator3-dev librsvg2-dev`). Steps: checkout → Rust toolchain from file → Node 24 → cache (cargo + npm) → `cargo xtask ci`. Add a third job that builds the headless binary on ubuntu **without** WebKit packages installed, to prove the feature gate works.

## Tasks (ordered)
1. Install/verify toolchain: `rustup` stable (install via the official rustup script if missing, after confirming with the user), Xcode CLT. Record versions in PROGRESS.md.
2. Workspace skeleton, toolchain file, lints, clippy.toml, .gitignore, editorconfig.
3. `core::net` interface selection + unit tests (inject a fake interface list; test VPN avoidance, RFC 1918 detection, IPv6 ULA, default-route preference).
4. `server`: router builders `receiver_router()` and `admin_router()`, middleware stack, embedded assets, `/healthz`, port fallback.
5. `cli`: clap surface, exit codes, tracing init, explicit runtime, graceful shutdown (Ctrl+C / SIGTERM → `CancellationToken`), terminal print of URL `http://<ip>:<port>/s/demo` (placeholder share id).
6. `--browser`: start the admin listener, open `http://127.0.0.1:<admin_port>/admin` with `webbrowser`/`opener`. If opening fails, print the URL.
7. `gui`: `pub fn run(handle: tokio::runtime::Handle, shutdown: CancellationToken) -> Result<(), GuiError>`, which opens one window with the desktop bundle. Closing the window cancels `shutdown`. Cancelling `shutdown` from Ctrl+C closes the window.
8. `web/`: Vite multi-page, lint rules, Vitest smoke test per entry.
9. ts-rs pipeline + `xtask gen-types --check`.
10. `xtask` commands; CI workflow.
11. README quickstart; update PROGRESS.md.

## Tests (minimum)
- `core::net` unit tests (≥ 6 cases).
- `server` integration: start on an ephemeral port → `/healthz` 200 JSON; `/s/abc` returns HTML with CSP header; there's no `strict-transport-security` header on any response; admin router refuses a non-loopback bind.
- `cli` integration (`assert_cmd`): `--help` works; `share` with both `--ui --browser` → exit 2; `get` → exit 2 with the "planned in M6" message; `share` on a non-existent path → exit 1 with a clear message.
- Web: Vitest smoke render for each entry.

## Acceptance criteria (all must be true)
- [ ] `cargo xtask ci` passes locally on macOS.
- [ ] `cargo xtask dist` produces a single `alchemydrop` binary; `ls -lh` size is recorded in PROGRESS.md.
- [ ] `./alchemydrop share .` prints a LAN URL; `curl http://<lan-ip>:47800/healthz` from **another device** returns 200.
- [ ] `./alchemydrop share . --browser` opens the admin placeholder at `127.0.0.1:47801`; `curl http://<lan-ip>:47801/admin` fails (not bound on LAN).
- [ ] `./alchemydrop share . --ui` opens a native window showing the desktop placeholder; closing it exits the process with code 0 within 5 s.
- [ ] Ctrl+C in each mode exits cleanly with code 0.
- [ ] The headless build compiles on Linux CI without WebKit packages.
- [ ] No `#[tokio::main]` anywhere; `rg "std::fs::read\b|read_to_end|read_to_string" crates/{core,server,client}/src` returns nothing.

## Manual verification (human)
1. Run `share` and open the URL from a phone on the same Wi-Fi; you see the placeholder page.
2. Accept the macOS firewall prompt; note in PROGRESS.md whether it appeared.

## Non-negotiables
- Follow `AGENTS.md` §2 invariants from the first line of code.
- Don't implement features from later phases. Leave stubs with the exact "planned in M<N>" message.
- Verify Tauri v2 / Axum / ts-rs APIs against the versions you add. If an API in this prompt doesn't exist as written, adapt it and record the change in PROGRESS.md.

## Phase report format (your final message)
```
## M0 report
Status: done | partial (stopped at task N)
Toolchain: rustc x.y.z, node x.y.z, tauri x.y.z, axum x.y.z
Files added/changed: <tree summary>
Acceptance: <checklist with ✅/❌>
Test summary: <counts>
Binary size: <MB> (gui) / <MB> (headless)
Deviations from plan/prompt: <list or "none">
Follow-ups for next phase: <list>
Proposed commit message: <conventional commit + footer>
```
