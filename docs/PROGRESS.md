# AlchemyDrop — Progress Log

Updated by the agent at the end of every phase. The newest entries go at the top of each section.

## Phase status

| Phase | Title | Status | Branch | Completed | Notes |
|---|---|---|---|---|---|
| M0 | Skeleton & single-binary plumbing | ✅ done | `phase/m0-skeleton` | 2026-12-12 | see M0 notes below |
| M1 | Share & browse (VFS, auth, Range) | ⬜ not started | | | |
| M2 | Receiver explorer UI | ⬜ not started | | | |
| M3 | Streaming ZIP & transfer performance | ⬜ not started | | | |
| M4 | AdminService, terminal UI, browser dashboard | ⬜ not started | | | |
| M5 | Native window (`--ui`, Tauri) | ⬜ not started | | | |
| M6 | `--tls` + receiver CLI (`alchemydrop get`) | ⬜ not started | | | |
| M7 | Hardening & v1.0 macOS release | ⬜ not started | | | |
| M8 | v1.1 Linux | ⬜ not started | | | |
| M9 | v1.2 Windows | ⬜ not started | | | |

Legend: ⬜ not started · 🟨 in progress · ✅ done · ⛔ blocked

## Decisions & deviations from plan.md
<!-- - YYYY-MM-DD · M<N> · <decision> · ADR: docs/adr/NNNN-*.md -->
- 2026-12-12 · M0 · One Vite build per entry (different asset bases per bundle) · ADR: docs/adr/0001-per-entry-vite-builds.md
- 2026-12-12 · M0 · `cargo xtask ci` builds the web app **before** clippy/tests (the Rust crates embed `web/dist` at compile time), so the step order differs from the comment in AGENTS.md §4. Same set of checks.
- 2026-12-12 · M0 · `rust-toolchain.toml` pins `1.95.0` (the current stable) instead of the floating `stable` channel, for reproducible builds. Bump deliberately.
- 2026-12-12 · M0 · TypeScript pinned to `~5.9.3`: `typescript-eslint` (latest 8.75) supports `<6.1`, and `npm view typescript` reports 7.x as latest.
- 2026-12-12 · M0 · `package-lock.json` is committed with standard `registry.npmjs.org` URLs. On Walmart laptops the proxy resets public tarball downloads, so set `NPM_CONFIG_REGISTRY=https://npm.ci.artifacts.walmart.com/artifactory/api/npm/npme-npm` for the shell (documented in README); npm rewrites the host at install time.
- 2026-12-12 · M0 · Tauri is the stable v2 line (`tauri 2.13.0`, `tauri-build 2.8.0`); `cargo search` shows a 3.0 alpha, deliberately not used. The window loop uses `App::run_return` so `--ui` can return an exit code to `main`.
- 2026-12-12 · M0 · `tower-http` is not a dependency yet; request logging and security headers are one small axum middleware (`server::router::harden`). Add `tower-http` when M1 needs timeouts/limits.
- 2026-12-12 · M0 · `--port 0` means "any free port" (explicit, so it never falls back). Used by tests.

## Benchmarks (summary; details in docs/benchmarks.md)
<!-- - YYYY-MM-DD · link · iperf3 MB/s · alchemydrop MB/s · % · RSS peak -->

## Known issues / follow-ups
<!-- - [ ] M<N> · description -->
- [ ] M0 · Manual: open the printed URL from a phone on the same Wi-Fi and confirm the placeholder page loads (the agent verified `/healthz` over the LAN IP `10.0.0.6` from the same machine only).
- [ ] M0 · Manual: close the `--ui` window by hand and confirm the process exits with code 0 within 5 s (automated check covered Ctrl+C: exit 0 in 0.4 s).
- [ ] M0 · Manual: note whether macOS shows the "accept incoming connections" firewall prompt for the unsigned debug/release binary (not observed by the agent).
- [ ] M0 · `.github/workflows/ci.yml` uses public GitHub Actions; mirror/allow-list them on GitHub Enterprise before enabling. CI is untested until the repo is pushed.
- [ ] M0 · `cargo test` for the CLI skips the `--browser` dashboard test on macOS to avoid launching a browser; set `ALCHEMYDROP_TEST_OPEN_BROWSER=1` to run it.
- [ ] M3 · ADR numbers: 0001 is taken; the ZIP-writer ADR in the M3 prompt should use the next free number.

## M0 notes
- Toolchain: rustc/cargo 1.95.0 (rustup, `~/.cargo/bin`; the mise shims on PATH are broken, so call `~/.cargo/bin/cargo` or prepend it to PATH), node v24.19.0, npm 12.2.0, vite 8.4.2, react 19.3.1, vitest 5.1.2, eslint 10.17.0, typescript 5.9.3, axum 0.8.9, tokio 1.54.2, ts-rs 12.0.1, rust-embed 8.14.0, tauri 2.13.0.
- Binary size (release, LTO): GUI build **6.4 MB**, headless build (`--no-default-features --features tls`) **2.4 MB**.
- Verified on this Mac (en0 `10.0.0.6`): `share .` prints `http://10.0.0.6:47800/s/demo`, `/healthz` returns 200 over the LAN address, Ctrl+C exits 0. `share . --ui` opened the window, stayed up, and Ctrl+C closed it with exit 0 in 0.4 s.
- Tests: core 12 unit, server 1 + 7 integration, CLI 7 integration, web 4 (Vitest, includes the secure-context lint-rule test).
- `cargo xtask ci` passes locally on macOS arm64 (fmt, web lint/typecheck/test/build, clippy `-D warnings`, tests, headless build with GUI-free dependency tree check, TS types in sync).
