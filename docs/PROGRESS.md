# AlchemyDrop — Progress Log

Updated by the agent at the end of every phase. The newest entries go at the top of each section.

## Phase status

| Phase | Title | Status | Branch | Completed | Notes |
|---|---|---|---|---|---|
| M0 | Skeleton & single-binary plumbing | ✅ done | `phase/m0-skeleton` | 2026-12-12 | see M0 notes below |
| M1 | Share & browse (VFS, auth, Range) | ✅ done | `phase/m1-share-and-browse` | 2026-12-12 | see M1 notes below |
| M2 | Receiver explorer UI | ✅ done | `phase/m2-explorer-ui` | 2026-12-12 | see M2 notes below |
| M3 | Streaming ZIP & transfer performance | ✅ done (automated gate; LAN/manual items open) | `phase/m3-zip-and-performance` | 2026-12-18 | see M3 notes below |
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

- 2026-12-12 · M1 · Custom file streamer (`core::transfer::stream_file`): dedicated async producer + `spawn_blocking` positional reads → bounded `mpsc` (4 × 1 MiB) → `Body::from_stream`. `ServeFile` rejected because it re-resolves the path (no pre-verified handle) and cannot be cancelled by share stop.
- 2026-12-12 · M1 · `POST /session` returns **204** + `Set-Cookie` (as in the M1 prompt), not 200.
- 2026-12-12 · M1 · Server uses a hand-rolled hyper accept loop (not `axum::serve`) for header-read timeout, graceful shutdown and the peer address; `tower-http` was not needed.
- 2026-12-12 · M1 · Password is read twice from the terminal via `rpassword`, or one line from stdin when stdin is not a TTY (scripts/tests). No env-var or flag form, so it never lands in `ps` or the environment.
- 2026-12-12 · M1 · QR code is printed only when stdout is a terminal.
- 2026-12-12 · M1 · The 2 GiB memory smoke test lives in its own test binary (`crates/server/tests/memory.rs`) because RSS is process-wide and parallel tests in the same binary polluted it.
- 2026-12-12 · M2 · Search index refresh is a rate-limited (≥30 s) full rebuild triggered when a listed directory's mtime changed, not a per-directory incremental update. Simpler and bounded; listings themselves are always live.
- 2026-12-12 · M2 · A directory's `child_count`/`size` in listings are the recursive file count and byte total from the index (shown as "N files · size"); `null` until the index is ready.
- 2026-12-12 · M2 · PDF preview uses a CSP without `sandbox` (browsers' PDF viewers break inside a sandboxed frame); all other previews keep `sandbox`. HTML/SVG/XML/JS → 415.
- 2026-12-12 · M2 · Space toggles selection (ARIA grid convention); Enter / `P` / the eye button open preview. Deviates from "Space opens preview" for a11y.
- 2026-12-12 · M2 · Added a listing snapshot cache in core (4 slots, 30 s TTL) so paging a 50k-entry dir does not re-scan/sort per page.
- 2026-12-12 · M2 · Hidden `--login-rate` / `ALCHEMYDROP_LOGIN_RATE` test hook raises the login limiter (default stays 5/min/IP) so Playwright can log in repeatedly.
- 2026-12-12 · M2 · Dev profile compiles core/server at opt-level 2/1 so debug-build E2E perf is representative.
- 2026-12-18 · M3 · ZIP writer is hand-rolled (STORED + Zip64 + data descriptors) so the exact `Content-Length` is a pure function of the plan; see ADR 0002 (`docs/adr/0002-hand-rolled-zip-writer.md`).
- 2026-12-18 · M3 · Socket tuning (`TCP_NODELAY`, keep-alive, optional `SO_SNDBUF` via `ALCHEMYDROP_SNDBUF`, hyper buffer via env) is configurable; OS auto-tuning stays the default until a LAN benchmark proves a fixed value wins.
- 2026-12-12 · M2 · Playwright (`npm --prefix web run test:e2e`) is not part of `cargo xtask ci` (needs browsers + a debug binary); run it manually before releases.

## Benchmarks (summary; details in docs/benchmarks.md)
<!-- - YYYY-MM-DD · link · iperf3 MB/s · alchemydrop MB/s · % · RSS peak -->

## Known issues / follow-ups
<!-- - [ ] M<N> · description -->
- [ ] M0 · Manual: open the printed URL from a phone on the same Wi-Fi and confirm the placeholder page loads (the agent verified `/healthz` over the LAN IP `10.0.0.6` from the same machine only).
- [ ] M0 · Manual: close the `--ui` window by hand and confirm the process exits with code 0 within 5 s (automated check covered Ctrl+C: exit 0 in 0.4 s).
- [ ] M0 · Manual: note whether macOS shows the "accept incoming connections" firewall prompt for the unsigned debug/release binary (not observed by the agent).
- [ ] M0 · `.github/workflows/ci.yml` uses public GitHub Actions; mirror/allow-list them on GitHub Enterprise before enabling. CI is untested until the repo is pushed.
- [ ] M0 · `cargo test` for the CLI skips the `--browser` dashboard test on macOS to avoid launching a browser; set `ALCHEMYDROP_TEST_OPEN_BROWSER=1` to run it.
- [ ] M1 · Manual: from a second laptop download a 10 GB file, kill Wi-Fi mid-way, resume from Chrome's download manager, compare `shasum -a 256`.
- [ ] M1 · Manual: iOS Safari browse + download; fill the real-browser rows of `docs/compat.md`.
- [ ] M1 · Not measured: sender RSS with 4 concurrent large downloads (single-stream 2 GiB smoke test passes with < 32 MiB growth).
- [ ] M1 · `fuzz/` targets compile (`cargo check --manifest-path fuzz/Cargo.toml`) but were not run: needs nightly + `cargo install cargo-fuzz`; run `cargo +nightly fuzz run fuzz_resolve -- -max_total_time=60` and `fuzz_range` locally.
- [ ] M1 · `--max-downloads` is stored on the share but not enforced until M4.
- [ ] M2 · Manual: iOS Safari run of the explorer (touch, drawer, preview, download); update `docs/compat.md`.
- [ ] M2 · Manual: Chrome Performance trace screenshot of scrolling the 50k-entry folder (automated check: first rows ≈0.9 s in a debug build, no long tasks).
- [ ] M2 · Manual: 10 GB transfer from a second laptop.
- [ ] M2 · ZIP/"Download selection" is disabled until M3 sets `features.zip`; progress SSE panel wiring and the SHA-256 row land in M3.
- [ ] M2 · Fuzz targets still not run; 4-concurrent-download RSS still not measured.
- [x] M3 · ADR numbers: the ZIP-writer ADR is 0002.
- [ ] M3 · Loopback single-file is 553 MB/s on this M4 with the release binary (raw TcpStream loopback on the same box is 484 MB/s), below the 1.5 GB/s acceptance target. The loopback ceiling here is the OS/hardware, not the server; confirm on a second machine / LAN before closing.
- [ ] M3 · Manual: LAN benchmark vs `iperf3` (wired + Wi-Fi), 5 GB mixed-folder ZIP from a second laptop in Chrome/Safari, Archive Utility / 7-Zip open checks, and the 10 × 20 GiB memory run (loopback `memory` scenario peaked at 122 MiB RSS, under the 150 MiB limit).

## M3 notes
- New: `core::{zip_stream, hash, meter}`, event bus in `core::events`, server `transfers` routes (ZIP, SSE events, hash, manifest), `xtask bench` (loopback + LAN modes), `docs/benchmarks.md`.
- Tests: core 78 unit + 7 index + 13 vfs; server 20 unit + 14 api + 10 explorer + 12 files + 11 http + 13 transfers + 1 logging + 1 memory; CLI 2 unit + 11 integration.
- Loopback benchmarks and the memory scenario: see `docs/benchmarks.md`.

## M0 notes
- Toolchain: rustc/cargo 1.95.0 (rustup, `~/.cargo/bin`; the mise shims on PATH are broken, so call `~/.cargo/bin/cargo` or prepend it to PATH), node v24.19.0, npm 12.2.0, vite 8.4.2, react 19.3.1, vitest 5.1.2, eslint 10.17.0, typescript 5.9.3, axum 0.8.9, tokio 1.54.2, ts-rs 12.0.1, rust-embed 8.14.0, tauri 2.13.0.
- Binary size (release, LTO): GUI build **6.4 MB**, headless build (`--no-default-features --features tls`) **2.4 MB**.
- Verified on this Mac (en0 `10.0.0.6`): `share .` prints `http://10.0.0.6:47800/s/demo`, `/healthz` returns 200 over the LAN address, Ctrl+C exits 0. `share . --ui` opened the window, stayed up, and Ctrl+C closed it with exit 0 in 0.4 s.
- Tests: core 12 unit, server 1 + 7 integration, CLI 7 integration, web 4 (Vitest, includes the secure-context lint-rule test).
- `cargo xtask ci` passes locally on macOS arm64 (fmt, web lint/typecheck/test/build, clippy `-D warnings`, tests, headless build with GUI-free dependency tree check, TS types in sync).

## M1 notes
- Streamer: custom (see decisions). Cancellation: stopping a share ends in-flight downloads in < 1 s (test). A client that stops reading frees its transfer slot after the stall timeout (60 s default, 300 ms in the test).
- Streaming 2 GiB sparse file over loopback: ~3.5 s (~590 MB/s, debug build), sender RSS growth < 32 MiB (test asserts).
- Tests: core 49 unit + 13 vfs (policy fixture, 70+ traversal payloads, TOCTOU swaps, pagination, sorting, 5k-entry dir); server 9 unit + 11 http + 14 api + 12 files + 1 logging (token/password/cookie never in TRACE logs) + 1 memory; CLI 2 unit + 11 integration; web 7 (Vitest).
- Receiver bundle (minimal page): 69.8 KB gzipped (budget 300 KB).
- Share URL: `http://<ip>:<port>/s/<id>#k=<token>`; token is 128-bit base64url (22 chars), stored only as SHA-256.

## M2 notes
- Backend: compact search index (parent idx + contiguous name-sorted children, ≤56 B/node + name; 1M cap → partial → bounded live walk), `GET /search`, `GET /preview` (allow-list image/video/audio/pdf/text; text first 1 MiB with `X-Truncated`), `features` in `/info`, dir stats.
- Web: virtualized ARIA-grid explorer (table/compact/card via container queries), pure selection model (folder covers descendants), search (this folder/everywhere), preview drawer, History-API router, keyboard navigation, `prefers-reduced-motion`.
- Receiver bundle: 105.2 KB gzipped (budget 300 KB, enforced by `web/scripts/check-size.mjs`).
- Tests: core 52 unit + 7 index + 13 vfs; server 11 unit + 14 api + 10 explorer + 12 files + 11 http + 1 logging + 1 memory; CLI 2 unit + 11 integration; Vitest 49; Playwright 53 (chromium, webkit, iPhone 14) incl. axe and 50k-entry perf.
- Screenshots: `docs/screenshots/m2-{desktop,mobile,preview}.png`.
