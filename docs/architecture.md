# Architecture (as built, v1.0)

A condensed view of [`plan.md`](../plan.md) that reflects what exists in the code. Decisions that departed from the
plan are in [`docs/adr/`](adr/) and [`PROGRESS.md`](PROGRESS.md).

## One binary, three front-ends, one engine

```
 alchemydrop (crates/cli)  ── share | ui | get | doctor | cert | config
   │
   ├─ terminal UI (ratatui) ─┐
   ├─ browser dashboard ─────┼── core::admin::AdminService   (the only API front-ends use)
   └─ native window (Tauri) ─┘            │
                                          ▼
        crates/core: shares, sessions, VFS, transfer, ZIP, hashing, TLS identity, config, net
                                          ▲
        crates/server: axum routers (receiver on the LAN IP, admin on 127.0.0.1) + embedded web bundles
        crates/client: `get` engine (manifest, segments, resume, SHA-256, pinned TLS)
```

| Crate | Responsibility |
|---|---|
| `core` | Everything that is not HTTP: `Share`/`Session`/`Auth` (cookies bound to the client IP, Argon2id password, `governor` rate limit), `vfs` (resolve, `is_shareable`, walk, search index), `transfer` (bounded streaming), `zip_stream` (hand-rolled streaming ZIP, [ADR 0002](adr/0002-hand-rolled-zip-writer.md)), `hash` (background SHA-256), `tls` (device identity), `config` (stored defaults), `net` (interface choice), `admin` (the `AdminService` and its events), `platform` (the only `unsafe`: read-ahead hints) |
| `server` | Two routers: the **receiver** (LAN, `/s/<id>`, `/api/...`) and the **admin** (loopback, `/admin/...`). The accept loop (`listen.rs`) owns TLS, the connection cap and the header timeout. `router::harden` adds security headers to every response. DTOs are exported to TypeScript with `ts-rs` |
| `client` | `alchemydrop get`: NDJSON manifest, parallel segments, `.part` files with a durable checkpoint, SHA-256 verification, SPKI pinning ([ADR 0004](adr/0004-tls-identity-and-pinned-client.md)), path sanitising |
| `gui` | Tauri v2 window as a library behind the `gui` feature; typed commands only, no shell/http/fs plugins ([ADR 0003](adr/0003-gui-capabilities-and-plugins.md)) |
| `cli` | Argument parsing, terminal UI, `doctor`, stored config, version stamping (`build.rs`) |
| `web` | React + TypeScript + Vite; three bundles (receiver, admin, desktop) embedded with `rust-embed` ([ADR 0001](adr/0001-per-entry-vite-builds.md)) |

## A request, end to end (receiver)

1. **Accept** (`server/src/listen.rs`): connection permit (256 max, extras are closed), optional TLS 1.3 handshake,
   hyper HTTP/1 with a 10 s header-read timeout and at most 64 header fields.
2. **Guards** (`guards.rs`): the peer must be a private/loopback address (public peers get 403) and the `Host` header
   must be one of the addresses we serve (else 421, DNS-rebinding defence).
3. **Harden** (`router.rs`): request heads over 16 KiB get 431; every response gets `X-Content-Type-Options`,
   `Referrer-Policy: no-referrer`, a CSP (`API_CSP` or the page CSP), `Cache-Control: no-store` on API routes; any
   `Strict-Transport-Security` is stripped.
4. **Auth** (`api.rs`): the share id selects the share; a session cookie (or bearer header for `get`) must belong to
   this share *and* this IP. Unknown share and wrong token look identical (404 / 401 as documented in the API tests).
5. **Resolve** (`vfs::resolve`): every path from a URL or a body is percent-decoded once, split, rejected if it has
   `.`, `..`, empty or hidden components, matched against a share root alias, then walked with `lstat`; any symlink,
   hidden or special file is a 404. Opening verifies the file is still the one that was resolved.
6. **Serve**: single files stream with bounded chunks (`Range`, `If-Range`, `HEAD`, conditional requests); folders
   and selections stream as ZIP with an exact `Content-Length` computed up front (stored entries, ZIP64 when needed);
   bytes are metered per session and reported to the `AdminService`, which fans them out to the UIs and the SSE feed.

No handler ever reads a served file into memory; `clippy.toml` bans the whole-file read methods and a source audit
test keeps the exceptions honest.

## Control plane

`AdminService` owns the shares and sessions and publishes `AdminEvent`s (receiver joined/left, transfer progress, share
stopped with a reason). The terminal UI, the dashboard (via `/admin/api`, loopback + token + `Origin` checks, SSE) and
the window (Tauri commands) are thin adapters, so behaviour is tested once in core and once per transport.

## Security and limits at a glance

* Listeners: receiver on one private IP (or `--bind`), admin on loopback only; the admin bind function asserts it.
* Limits: 16 KiB request head, 16 KiB JSON bodies (64 KiB admin, 2 MiB ZIP selection) with a 10 s body timeout,
  256 connections, 64 sessions per share, search queries of at most 128 characters, ZIP selections of at most 10 000
  paths and 8 concurrent ZIP jobs per session, 5 login attempts per minute per address.
* Secrets travel in `Redacted<T>` and the URL fragment; logs never contain them (tested with a full TLS + password +
  admin + `get` session at `-vv`).

The control-by-control review is [`security-review-v1.0.md`](security-review-v1.0.md).

## Platform layer (`core::platform`)

The only module with `unsafe`. `unix.rs` and `windows.rs` expose the same functions (hidden flag, file identity,
no-follow open, positional read, cloud flag, read-ahead hint). The *rules* live in `winrules.rs` (Windows naming and
attribute policy) and `linux.rs` (parsers) as pure code compiled on every OS and tested with fixtures. `vfs` asks the
platform layer for facts and applies one `is_shareable` decision to listing, search, ZIP, manifest and serving
(ADR 0008 for the Windows rules).

## Diagnostics (`doctor`)

`cli/src/doctor/`: `system.rs` gathers facts (interfaces, ports, firewall command output, files), `checks.rs` is a pure
function from `Facts` to results (unit-tested with injected facts), `probe.rs` runs the optional peer probe,
`disk.rs` the bounded read test, `model.rs` the report (text and the versioned JSON schema, snapshot-tested).
It never changes system settings. On Windows `doctor/windows.rs` parses `netsh`, `ipconfig`, `icacls` and `reg query`
output (English only; the parsers are pure and fixture-tested) and `system.rs` runs the tools read-only with a time limit.

## Build and release

* `cargo xtask ci`: rustfmt, web lint/typecheck/test/build, clippy `-D warnings`, all tests, headless build and
  dependency audits (no GUI crates in the headless tree, approved Tauri plugins only, no `devtools`), TypeScript type
  sync, then `cargo deny`, `cargo audit` and `npm audit`.
* `build.rs` stamps `alchemydrop --version` with the git hash, build date (honours `SOURCE_DATE_EPOCH`) and features.
* `.github/workflows/release.yml`: tag `v*` -> build both macOS targets -> `lipo` universal -> `strip` -> ad-hoc
  `codesign -s -` -> tarball -> `SHA256SUMS` -> GitHub Release with the CHANGELOG section. Linux (M8) and Windows (M9)
  are extra matrix rows (Windows: `windows-2022`, static CRT, zip, `scripts/install.ps1`; ADR 0009).
* `scripts/install.sh` installs a release after verifying its checksum; `scripts/test-install.sh` tests it against a
  locally served fake release. Fuzz targets live in `fuzz/` and run in the `fuzz` CI job.
