# AGENTS.md — AlchemyDrop

Standing instructions for any AI coding agent working in this repo. Read this before every phase.
The source of truth for architecture is [`plan.md`](plan.md). Phase prompts live in [`docs/prompts/`](docs/prompts/).
Progress and deviations are tracked in [`docs/PROGRESS.md`](docs/PROGRESS.md).

---

## 1. Product in one paragraph
`alchemydrop` is a single Rust CLI binary. `alchemydrop share <paths>` serves explicitly chosen files and folders over the LAN, and receivers browse and download them from any browser. The sender can run in the terminal (default), a native Tauri window (`--ui`), or a local browser dashboard (`--browser`). Transport is HTTP by default, with `--tls` for self-signed HTTPS. It's internal only, and the platform order is macOS → Linux → Windows.

## 2. Non-negotiable invariants
1. **Never load a served file into memory.** Stream with bounded buffers (default 1 MiB chunk × queue depth 4). `std::fs::read`, `read_to_end`, `read_to_string`, and `tokio::fs::read*` are banned in `core`/`server`/`client` via `clippy.toml` `disallowed-methods`. Tests may use them.
2. **Every path goes through `vfs::resolve`.** No handler may join user input onto a filesystem path directly.
3. **Hidden files and all symlinks are excluded everywhere**: listing, search, ZIP, manifest, serve. `vfs::is_shareable` is the single predicate. There's no override flag.
4. **LAN listener binds to one private interface IP** (never `0.0.0.0` unless the user explicitly passes `--bind`). **The admin listener binds to loopback only**, enforced with a startup assertion and a test.
5. **Secrets never hit logs**: tokens, passwords, cookies, admin tokens, URL fragments, private keys. Use the `Redacted<T>` wrapper for anything secret.
6. **Never emit `Strict-Transport-Security`.**
7. **Sender front-ends only talk to `core::admin::AdminService`.** No front-end touches `Share`/`Session` internals.
8. **Receiver web UI must work in a non-secure context** (plain `http://192.168.x.x`). Don't use Service Workers, `navigator.clipboard`, `crypto.subtle`, File System Access API, or other secure-context-only APIs (lint-enforced).
9. **No network access beyond the LAN**: no telemetry, no update checks, no UPnP, no external fonts/CDNs in the web UI.

## 3. Repository layout
```
crates/core     engine (AdminService, share, vfs, auth, transfer, zip_stream, hash, events, power, net, tls[feature])
crates/server   axum routers (receiver LAN API + loopback admin API), embedded web assets, DTOs (+ ts-rs export)
crates/client   `alchemydrop get` engine
crates/gui      Tauri v2 window as a library [feature "gui"]
crates/cli      bin `alchemydrop` (clap); owns main(), runtime, and main-thread handoff for --ui
xtask           cargo xtask {web, ci, dist, bench, gen-types}
web             React + TS + Vite; entries: receiver / admin / desktop; shared components in src/shared
docs            PROGRESS.md, prompts/, adr/, benchmarks.md, compat.md, user guides
```

## 4. Toolchain & commands
- Rust: pinned by `rust-toolchain.toml` (exact stable version, `rustfmt`, `clippy`). Node: 24.x. Package manager: `npm`.
- Walmart laptops: `export NPM_CONFIG_REGISTRY=https://npm.ci.artifacts.walmart.com/artifactory/api/npm/npme-npm` before any `npm` command (the proxy blocks public tarballs). If `cargo` is a broken mise shim, use `~/.cargo/bin/cargo`.
- Full local gate (must pass before you declare a phase done):
  ```bash
  cargo xtask ci
  # == cargo fmt --all --check
  #    npm --prefix web ci && npm --prefix web run lint && npm --prefix web run typecheck \
  #      && npm --prefix web run test && npm --prefix web run build   # first: Rust embeds web/dist
  #    cargo clippy --workspace --all-targets --all-features -- -D warnings
  #    cargo test --workspace --all-features
  #    cargo build -p alchemydrop-cli --no-default-features --features tls   # headless build compiles
  #    cargo xtask gen-types --check                                           # TS types in sync with Rust DTOs
  #    cargo deny check && cargo audit && npm --prefix web audit --omit=dev --audit-level=high   # supply chain (cargo install --locked cargo-deny cargo-audit)
  ```
- Run locally: `cargo xtask web && cargo run -p alchemydrop-cli -- share ./some-folder`

## 5. Rust conventions
- Edition 2021 (or newer if the toolchain supports it, consistently across the workspace). Shared versions via `[workspace.dependencies]`. Shared lints via `[workspace.lints]`.
- `#![forbid(unsafe_code)]` in every crate **except** `core`, where `unsafe` is allowed only inside `core::platform::*` with a `// SAFETY:` comment on every block. Prefer safe crates (`rustix`, `nix`, `windows`) over raw FFI.
- Errors: `thiserror` in libraries, `anyhow` only in `cli`/`xtask`. No `unwrap()`/`expect()` in non-test code unless the invariant is documented in the message.
- Async: Tokio multi-thread. **No `#[tokio::main]`**: `cli::main` builds the runtime explicitly (required for the `--ui` main-thread handoff).
- Blocking file I/O runs on dedicated blocking tasks, never on async worker threads.
- Logging: `tracing`. `-v`/`-vv` or `RUST_LOG`. Structured fields; no secrets.
- Public items get doc comments. Modules get a `//!` header describing responsibility.
- Use the newest stable crate versions. **Verify APIs against the docs of the version you actually add**; don't rely on memory for Axum/Tauri/rustls/hyper APIs.

## 6. Web conventions
- React 18+ / TypeScript `strict`. Vite multi-page build → `web/dist/{receiver,admin,desktop}`.
- API types are **generated** from Rust DTOs (`ts-rs`) into `web/src/shared/api/generated/`. Never hand-edit them.
- State: `@tanstack/react-query` (server state), `zustand` (UI state). Lists: `@tanstack/react-virtual`.
- No CDN assets, no external fonts. Bundle budget: receiver < 300 KB gzipped.
- Accessibility: keyboard-navigable explorer, ARIA grid semantics, visible focus, `prefers-reduced-motion`.
- Tests: Vitest + Testing Library; Playwright for E2E against a real `alchemydrop` process.

## 7. Error/HTTP conventions (receiver API)
- JSON error body: `{"error":{"code":"snake_case_code","message":"human readable"}}`.
- Unknown share, bad token, or no session on data routes → **404 `not_found`** (no existence oracle).
- Password required → 401 `password_required`; wrong password → 401 `invalid_password`; rate limited → 429 with `Retry-After`.
- Path outside root / hidden / symlink / special file → 404 `not_found` (never reveal why).
- Transfer cap reached → 503 `busy` with `Retry-After`.

## 8. Git & workflow
- Branch per phase: `phase/m<N>-<slug>`. Conventional Commits (`feat:`, `fix:`, `chore:`, `test:`, `docs:`, `refactor:`, `perf:`).
- Commit messages carry no tool or assistant attribution (no `co-authored-by` trailers, session IDs, or similar).
- **Ask before committing or pushing.**
- At the end of every phase: update `docs/PROGRESS.md` (status, decisions, deviations from `plan.md`, follow-ups). If you deviate from `plan.md`, write an ADR in `docs/adr/NNNN-title.md`.
