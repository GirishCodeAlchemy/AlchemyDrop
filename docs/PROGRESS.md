# AlchemyDrop — Progress Log

Updated by the agent at the end of every phase. The newest entries go at the top of each section.

## Phase status

| Phase | Title | Status | Branch | Completed | Notes |
|---|---|---|---|---|---|
| M0 | Skeleton & single-binary plumbing | ✅ done | `phase/m0-skeleton` | 2026-12-12 | see M0 notes below |
| M1 | Share & browse (VFS, auth, Range) | ✅ done | `phase/m1-share-and-browse` | 2026-12-12 | see M1 notes below |
| M2 | Receiver explorer UI | ✅ done | `phase/m2-explorer-ui` | 2026-12-12 | see M2 notes below |
| M3 | Streaming ZIP & transfer performance | ✅ done (automated gate; LAN/manual items open) | `phase/m3-zip-and-performance` | 2026-12-18 | see M3 notes below |
| M4 | AdminService, terminal UI, browser dashboard | ✅ done (automated gate; manual/LAN items open) | `phase/m4-admin-service-tui-dashboard` | 2026-12-19 | see M4 notes below |
| M5 | Native window (`--ui`, Tauri) | ✅ done (automated gate; GUI/manual items open) | `phase/m5-native-window` | 2026-12-19 | see M5 notes below |
| M6 | `--tls` + receiver CLI (`alchemydrop get`) | ✅ done (automated gate; browser/LAN/5 GB items open) | `phase/m6-tls-and-get` | 2026-12-19 | see M6 notes below |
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
- 2026-12-19 · M4 · `core::admin::AdminService` is the single sender-side seam (TUI, plain log, dashboard API; the window in M5). `ReceiverContext` stays the synchronous lifecycle engine (stop, kick, sign-out, limit accounting) and `AdminService` adds events, the expiry scheduler, keep-awake and DTO mapping, so the M1-M3 receiver code and tests were not rewritten. Front-ends never touch `ReceiverContext`; `cli/src/share.rs` is wiring only.
- 2026-12-19 · M4 · Kick uses a per-session child `CancellationToken` under the share's token. The stop reason is stored on the share, so the receiver SSE sends `share_stopped{reason}`, `kicked` or `signed_out` and then closes the stream (the web client closes its `EventSource` so it does not reconnect with a dead cookie).
- 2026-12-19 · M4 · Max-downloads counts only completed full-file and ZIP responses (range/partial never count), synchronously through the meter's finish hook (no event-bus lag). At the limit new downloads get 404, in-flight ones finish, then the share stops with `MaxDownloadsReached`.
- 2026-12-19 · M4 · Passive expiry removal moved from `ShareRegistry::get` to the scheduler (one task, `tokio::time::sleep_until` on the nearest deadline, woken on changes), so a `ShareStopped` event is always emitted.
- 2026-12-19 · M4 · Admin guards on the loopback listener: loopback peer, `Host` = `127.0.0.1:<port>`/`localhost:<port>` (else 421), `Origin` + `X-AlchemyDrop-Admin: 1` on every non-GET (else 403), `ad_admin` cookie (else 401). The dashboard link carries a 128-bit key in the URL fragment (`#t=`); the page exchanges it for the cookie and strips it. The key is reusable (same browser reloads) and never logged; the cookie set is capped at 16.
- 2026-12-19 · M4 · The share link is a `ShareLink` newtype: `Debug` prints `Redacted(***)`, `Serialize` writes the URL, which is the explicit opt-in for the sender's own dashboard and terminal. `AccessLogEntry` has no field that could hold a token, cookie, session id or password; the JSONL file is created `0600` and written from a dedicated thread.
- 2026-12-19 · M4 · `fs/suggest` is limited to the user's home folder, skips hidden entries and rejects `..`, NUL and relative prefixes.
- 2026-12-19 · M4 · Keep-awake (`keepawake` crate) prevents **idle system sleep only** (display may still sleep) and is released 30 s after the last transfer ends. Verified on this Mac with `pmset -g assertions` (assertion appears during a download, is gone after the grace period).
- 2026-12-19 · M4 · Deviation: the terminal-UI "screenshot" is a text snapshot, `docs/screenshots/m4-tui.txt`, produced from the same pure `render` function with ratatui's `TestBackend` and compared by a test (`UPDATE_SNAPSHOT=1` rewrites it). No PNG of a real terminal emulator was taken.
- 2026-12-19 · M4 · Deviation: the QR code in the terminal UI is hidden below 40 rows (as specified) and also below 100 columns (it would not fit next to the header text).
- 2026-12-19 · M4 · In plain-log mode (and in the TUI) the process keeps running after the share ends (expired, limit reached, stopped from the dashboard) until Ctrl+C / `q`, exactly like before M4; the screen/log says the share ended. Scripts that want to exit on expiry should use `timeout`/signals.
- 2026-12-19 · M4 · `AdminService::{stop_share, stop_all, kick_session}` are `async` as the prompt specifies although they complete inline today; a targeted `#[allow(clippy::unused_async)]` with a comment documents why.
- 2026-12-19 · M4 · Test hook: `ALCHEMYDROP_NO_BROWSER=1` stops `--browser` from launching a browser (the access address is printed instead). Used by the CLI tests and the Playwright admin spec.
- 2026-12-19 · M4 · The shared dashboard code uses `document.execCommand('copy')` on a selected read-only input instead of `navigator.clipboard` (banned in `src/shared/**` by the secure-context lint rule); if the browser refuses, the link stays selected and a toast says to press Ctrl/Cmd+C.
- 2026-12-19 · M4 · The Playwright admin spec runs on chromium only (`test.skip` for other browsers); like the rest of the E2E suite it is not part of `cargo xtask ci`.
- 2026-12-19 · M5 · The window talks to `AdminService` only through 11 validated Tauri commands (`crates/gui/src/ops.rs` holds the logic as plain functions, `commands.rs` the thin wrappers). Paths from the webview must be absolute, NUL-free and `..`-free; the rest of the validation is the core's (exists, not hidden, not a symlink, file or folder). Errors serialize as `{code, message}` with the same codes as the admin API.
- 2026-12-19 · M5 · Deviation (ADR 0003): `tauri-plugin-fs` is in the tree as a hard dependency of `tauri-plugin-dialog 2.9`, never registered and never granted. `cargo xtask ci` therefore checks an allow-list (dialog, clipboard-manager, opener; fs only via dialog; no shell/http/process/updater/…) and that Tauri's `devtools` feature is off, instead of a plain "no fs" rule. A Rust audit test repeats the checks on `Cargo.toml`, the registered plugins and the capability file.
- 2026-12-19 · M5 · Deviation (ADR 0003): the capability grants the 11 app permissions + `core:event:allow-listen` + `core:event:allow-unlisten` only (the prompt listed `core:event:default` and `core:window:default`). Title, size, position and closing are done in Rust, so the page needs no window permission and never emits events. A test asserts the allow-list exactly, plus that no plugin/`core:window` permission slips in.
- 2026-12-19 · M5 · Deviation (ADR 0003): dropped paths never pass through JavaScript. Rust validates each one (`AdminService::check_path`, new, same rules as `create_share`), creates one share from the usable paths and emits `desktop://drop-result {created, errors[]}`, so every refused path gets its own toast. "Add to current share" is not implemented because `AdminService` cannot change a share's roots; a drop always creates a new share.
- 2026-12-19 · M5 · The close flow lives entirely in Rust: close button, Cmd+Q (`ExitRequested` with no code) and Ctrl+C all end in `shutdown_all` (`stop_all(Shutdown)` then `shutdown.cancel()`); with running downloads a native confirmation (dialog plugin, from Rust) comes first. The window is hidden at once so closing feels instant. `GuiContext { admin, runtime, shutdown, initial_share }` replaces the M0 `run(handle, token)` signature, as the prompt specifies.
- 2026-12-19 · M5 · Event forwarding: `admin://event` (one `AdminEvent`) and `admin://resync` (lag). `TransferProgress` is coalesced to at most 4 Hz per transfer with the newest value always delivered (`ProgressCoalescer`, time injected so it is tested without sleeping). A new receiver rings the terminal bell when stdout is a terminal.
- 2026-12-19 · M5 · Fallback (`--ui` unavailable: no `DISPLAY`/`WAYLAND_DISPLAY` on Linux, webview creation failed, or the test hook `ALCHEMYDROP_NO_WINDOW=1`): prints `--ui unavailable: <reason>; falling back to --browser` and runs the same front-end as `--browser` on the already running share (dashboard + terminal UI/plain log). The headless build behaves the same way. The hook makes the fallback testable on macOS too.
- 2026-12-19 · M5 · Navigation is locked to the bundled origin (`tauri://localhost`, `http(s)://tauri.localhost`) by `on_navigation`; `on_new_window` denies every new window; `withGlobalTauri` is false; CSP unchanged from M0. `@tauri-apps/api` may only be imported under `web/src/desktop` (ESLint `no-restricted-imports`).
- 2026-12-19 · M5 · Window size/position is remembered in `<config dir>/alchemydrop/window.json` (own 20-line implementation; the `window-state` plugin would have added a plugin and a permission). The saved position is dropped when it is no longer on a connected monitor. This file is separate from the `config get/set` store that arrives in M7.
- 2026-12-19 · M5 · The shared `ShareCard` got optional `onCopyLink`, `onOpenInBrowser` and `qrSize` props; the desktop window uses the native clipboard through them, which closes the M4 follow-up about `execCommand('copy')` for the window (the browser dashboard still uses it).
- 2026-12-19 · M5 · Deviation: no Dock icon on macOS. The embedded PNG is set as the window icon (used on Linux/Windows; ignored by macOS). Setting `NSApplication.applicationIconImage` needs an `unsafe` objc2 call, and AGENTS.md allows `unsafe` only in `core::platform`, which must stay UI-free.
- 2026-12-19 · M5 · Deviation: no terminal banner/QR is printed in `--ui` mode (plan §9.1 says the terminal always prints the URL and QR). The M5 prompt does not ask for it; only the bell and the fallback print.
- 2026-12-19 · M5 · Deviation: the "access log tab" is the existing collapsible "Access log" section of the shared share card.
- 2026-12-19 · M6 · rustls 0.23.49 (aws-lc-rs), not 0.24 (only a `0.24.0-dev` exists; reqwest 0.13 and tokio-rustls 0.26 use 0.23). SPKI pin in the link fragment, handshake signatures still verified, mismatch is exit 5. Re-issue keeps the key; only `cert rotate` changes it. · ADR: docs/adr/0004-tls-identity-and-pinned-client.md
- 2026-12-19 · M6 · The receiver API accepts `Authorization: Bearer <session id>` (same IP binding and expiry as the cookie) so `get` needs no cookie jar; `get` logs in again when its session is lost.
- 2026-12-19 · M6 · Resume checkpoints: `fdatasync` every 8 MiB per segment and at segment end; state file replaced atomically at most every 2 s. After `kill -9` at most the bytes since the last checkpoint are re-downloaded.
- 2026-12-19 · M6 · Deviation: the `get --quiet` option still prints the final summary and errors (it only drops progress bars and advice such as the HTTP warning).
- 2026-12-19 · M6 · Deviation: `bench --tls` measures `alchemydrop get` against `share` (HTTP vs HTTPS, pinned) on loopback, not the in-process raw-socket client of the other scenarios; a wired 1 GbE comparison needs two machines (see follow-ups).
- 2026-12-19 · M6 · Three targeted lint allowances in non-test code, each with a comment: `struct_excessive_bools` on `GetOptions`, `too_many_lines` on the engine's `process_file`, `unnecessary_wraps` on the CLI's `spawn_lan` (fails without the `tls` feature). Test files got the usual pedantic allowances.
- 2026-12-12 · M2 · Playwright (`npm --prefix web run test:e2e`) is not part of `cargo xtask ci` (needs browsers + a debug binary); run it manually before releases.

## Benchmarks (summary; details in docs/benchmarks.md)
<!-- - YYYY-MM-DD · link · iperf3 MB/s · alchemydrop MB/s · % · RSS peak -->
- 2026-12-19 · M6 · loopback, M4 · `get` 4 GiB sparse, 4 connections: HTTP 377-509 MB/s, HTTPS 358-554 MB/s (noisy, receiver and sender share the box; three runs gave HTTPS at 109 %, 75 % and 95 % of HTTP) · sender RSS 48-55 MiB. Handshake + one request, full vs resumed: median 1.7 ms vs 1.4 ms (loopback). Details in docs/benchmarks.md.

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
- [x] M1 · `--max-downloads` is stored on the share but not enforced until M4. (Enforced in M4.)
- [ ] M2 · Manual: iOS Safari run of the explorer (touch, drawer, preview, download); update `docs/compat.md`.
- [ ] M2 · Manual: Chrome Performance trace screenshot of scrolling the 50k-entry folder (automated check: first rows ≈0.9 s in a debug build, no long tasks).
- [ ] M2 · Manual: 10 GB transfer from a second laptop.
- [ ] M2 · ZIP/"Download selection" is disabled until M3 sets `features.zip`; progress SSE panel wiring and the SHA-256 row land in M3.
- [ ] M2 · Fuzz targets still not run; 4-concurrent-download RSS still not measured.
- [x] M3 · ADR numbers: the ZIP-writer ADR is 0002.
- [ ] M3 · Loopback single-file is 553 MB/s on this M4 with the release binary (raw TcpStream loopback on the same box is 484 MB/s), below the 1.5 GB/s acceptance target. The loopback ceiling here is the OS/hardware, not the server; confirm on a second machine / LAN before closing.
- [ ] M3 · Manual: LAN benchmark vs `iperf3` (wired + Wi-Fi), 5 GB mixed-folder ZIP from a second laptop in Chrome/Safari, Archive Utility / 7-Zip open checks, and the 10 × 20 GiB memory run (loopback `memory` scenario peaked at 122 MiB RSS, under the 150 MiB limit).

- [ ] M4 · Manual: the laptop stays awake for a 30-minute transfer with the lid open and no input. Only the OS assertion was checked (`pmset -g assertions` shows `PreventUserIdleSystemSleep` while a download runs and releases 30 s after it ends); the 30-minute run was not done.
- [ ] M4 · Manual: run `share --password --expire 15m`, connect two real receivers (phone + laptop), kick one, let it expire and watch both UIs; and `alchemydrop share . | tee log.txt` (the plain-log path is covered by an automated test, the `tee` run by hand was not done).
- [ ] M4 · Manual: look at the terminal UI in a real terminal emulator (iTerm2/Terminal.app/tmux) and check `c` (OSC 52 copy) in each. The agent checked start, `q`, Ctrl+C, SIGTERM, dialogs and terminal restore through a pseudo-terminal only; panic restore relies on ratatui's panic hook and is not exercised by a test.
- [ ] M4 · Not run: Playwright admin spec on webkit/mobile (chromium only); dashboard on iOS is not a use case (loopback only).
- [ ] M4 · The dashboard "Copy link" uses `execCommand('copy')`, which is deprecated. The native window now uses the clipboard command (M5); the browser dashboard still has no non-deprecated option on plain HTTP.
- [x] M4 · `--tls` is still rejected (M6), so the dashboard always shows "HTTP, unencrypted on your network". (M6: `--tls` works; the dashboard shows the fingerprint and help text, covered by Vitest only.)
- [ ] M5 · Not verified (needs a display): the real window. Nothing in this phase opened a Tauri window; the fallback, command logic, event forwarding, capability/dependency audits and the web UI (with mocked IPC) are covered by automated tests, but window creation, the native picker, window-level drag and drop, the clipboard/opener plugins, the close confirmation, Cmd+Q routing, window-state persistence, the IPC permission check at runtime and the "invoke is rejected for plugin commands" spot check must be run by a person with `docs/manual-tests/ui.md`.
- [ ] M5 · Acceptance not done: non-developer run (`alchemydrop ui` → drag a folder → scan QR → download → Stop), close-with-transfers confirm and < 2 s exit, Ctrl+C closing the window with exit 0, and idle/transfer memory (process RSS + WebKit helpers). The automated parts are: `shutdown_all` stops everything and cancels the program in < 2 s (test), `--ui` fallback exits 0 on Ctrl+C in < 5 s (test).
- [ ] M5 · Screenshots `docs/screenshots/m5-empty.png`, `m5-share.png`, `m5-share-dark.png` are headless Chromium renders of the real desktop bundle with a mocked Tauri IPC (no native window, no real data), not window screenshots. Replace them with real ones.
- [ ] M5 · Linux (WebKitGTK) was not compiled or run here (macOS only); CI on Linux must confirm `cargo build -p alchemydrop-cli`, the no-`DISPLAY` fallback and that `tauri-plugin-dialog` with its default `gtk3` feature builds there.
- [ ] M5 · macOS Dock icon is generic (see decisions); revisit if an `unsafe` exception for the GUI crate is accepted, or when bundling (M7).
- [ ] M5 · "Add to current share" on drop needs an `AdminService` operation to add roots; not designed yet.
- [ ] M5 · `--ui` prints nothing to the terminal besides the fallback message and the bell; decide whether a URL/QR banner is wanted.
- [ ] M5 · Cmd+Q / "Quit" on macOS is routed through `RunEvent::ExitRequested { code: None }`; verify by hand that the default menu's Quit item really takes that path (otherwise the confirmation is skipped, shares still stop through `RunEvent::Exit`).
- [x] M5 · M6: show the TLS fingerprint in the window header. (Done with the shared `TlsHelp`; covered by Vitest with a mocked client, not seen in a real window.)
- [ ] M6 · Not done (needs browsers): `--tls` from Chrome, Safari, Firefox, Edge and iOS Safari after the warning (browse, download, resume, video seek). The `docs/compat.md` HTTPS table is all unticked for browsers. Also check that `SameSite=Strict` + `Secure` cookies survive a certificate exception in Safari.
- [ ] M6 · Not done (needs a second machine / wired 1 GbE): the "TLS overhead <= 3 % on wired 1 GbE" acceptance. Only loopback was measured, and it is too noisy to show a 3 % difference (docs/benchmarks.md). Run `cargo xtask bench --tls` on a wired pair or use `bench --remote` once it supports TLS.
- [ ] M6 · Not done: `alchemydrop get` of a 5 GB mixed folder from a second laptop over Wi-Fi with a Wi-Fi drop and a `kill -9` (acceptance 4). What was automated: a 3 GiB sparse file download, kill -9 x3 against a throttled, dropping proxy then a byte-exact completion (`crates/cli/tests/get.rs`), segment resume after dropped connections, SHA-256 mismatch retry, changed-source restart, hostile-manifest tests.
- [ ] M6 · Manual: `cert show`, open the HTTPS URL in Chrome, compare the SHA-256 in the certificate viewer; `cert rotate`, then retry an old `get` URL (exit 5 is automated; the browser comparison is not).
- [ ] M6 · The identity directory permissions (0700/0600) and re-issue logic are tested on macOS only; Windows ACLs (M9) are not handled.
- [ ] M6 · The sender screen, dashboard and window show the short fingerprint; the full SHA-256 is only printed by `cert show` and the terminal banner. The browser unlock page cannot show it before login (only a hint that the certificate is self-signed).
- [ ] M6 · `get` has no `--bandwidth` limit, no `--include/--exclude` and no support for a sender behind a proxy; per-file retries are fixed (6 network failures in a row, 2 source-changed restarts).
- [ ] M6 · `bench --remote` (LAN) still uses plain HTTP only.
- [ ] M6 · rustls 0.24 and `rcgen`/`x509-parser` majors: revisit when 0.24 is stable.

## M6 notes
- Versions: `rustls 0.23.49` (aws-lc-rs), `tokio-rustls 0.26.6`, `rcgen 0.14.12`, `x509-parser 0.18`, `reqwest 0.13.5` (`tls_backend_preconfigured`), `indicatif`, `directories`, `time`. APIs were checked in the sources of these versions (e.g. `DigitallySignedStruct::new` is crate-private, so the bad-signature test uses real handshakes with a certificate/key mismatch).
- New: `core::tls` (identity store, fingerprints, `rustls_server_config`, `tls` feature), `server::listen::serve_tls` (acceptor, 10 s handshake timeout, counters), bearer auth in the receiver, `crates/client` (`url`, `sanitize`, `pin`, `api`, `state`, `fsutil`, `report`, `engine`), CLI `get`, `cert show|rotate`, `share --tls` (banner, terminal UI header, `ServerInfo` fields, link with `&fp=`), web: `readToken` now parses `#k=...&fp=...`, unlock-page note, `TlsHelp` in the dashboard and window, regenerated TS types, `xtask bench --tls`, docs (`docs/user-guide/get.md`, `docs/user-guide/tls.md`, compat table).
- Tests: core 132 unit (+14: 13 identity/fingerprint, 1 bearer header); server 32 unit + 5 TLS (TLS 1.3 + ALPN + `Secure` cookie, TLS 1.2 rejected, plain HTTP to the TLS port fails, resumption with full/resumed timing, handshake timeout and failure counters) + 15 api (incl. bearer) + the earlier suites; client 25 unit + 19 integration + 1 hostile-sender test (resume, segments, ETag change, a flipped byte caught by SHA-256 and re-fetched, persistent corruption fails the file, auth, pin ok/mismatch/missing, `--insecure-accept-any-cert`, 3 GiB sparse file, concurrency speed-up, drops through a throttling proxy, path traversal/symlink/reserved names); CLI 21 unit + 16 integration + 10 `get` e2e (JSON output, pin exit codes 5/2, auth 6, usage 2, partial 7, dry run, kill -9 x3 then byte-exact resume, `share --tls` -> `get` end to end with identity permissions, `cert show/rotate` and a stale pin); Vitest 118 (+5: `readToken` with `&fp=`, TLS help shown/not shown).
- HSTS: `harden` always strips `Strict-Transport-Security`; unit test in `router.rs` and a TLS integration assertion.
- Non-negotiables checked by tests: signatures are verified by the pin verifier (mismatched key rejected), no plain HTTP on the TLS port, client never writes outside the output directory or follows symlinks, the token and password never appear in `get` output or errors, the key is never printed.
- `cargo xtask ci` passes on macOS arm64 (fmt, web lint/typecheck/test/build, clippy `-D warnings` incl. all features, tests, headless build, GUI dependency audit, TS types in sync: 38 files). `cargo clippy -p alchemydrop-cli --no-default-features` also passes (build without TLS support).
- Not run: Playwright (not part of the gate), any real browser, any second machine.
## M5 notes
- Versions: `tauri 2.13.0`, `tauri-build 2.8.0`, `tauri-plugin-dialog 2.9.0`, `tauri-plugin-clipboard-manager 2.5.0`, `tauri-plugin-opener 2.7.3` (default features off), `@tauri-apps/api 2.13.0`. The 3.0 alphas of the plugins exist and were deliberately not used (Tauri itself is 2.x). Every API used was checked in the crate sources of these exact versions (`async_runtime::set`, `on_navigation`, `on_new_window`, `WindowEvent::DragDrop`, `RunEvent::ExitRequested { code, api }`, `FileDialogBuilder::pick_files/pick_folders`, `MessageDialogBuilder::show`, `ClipboardExt::write_text`, `OpenerExt::open_url`, `tauri_build::AppManifest`).
- New: `crates/gui` (`lib.rs` window + lifecycle, `ops.rs`, `commands.rs`, `events.rs`, `dnd.rs`, `window.rs`, `build.rs` command manifest, `capabilities/main.json`), `core::AdminService::check_path`, server DTO helpers `CreateShareBody::into_request` / `ShareSettingsPatchBody::into_patch` (shared by the admin API and the window), CLI fallback flow (`run_frontend`), `xtask` GUI dependency audit, web `src/desktop/*` (`TauriAdminClient`, `DesktopApp`, activity toasts, drop-error wording), `docs/manual-tests/ui.md`, ADR 0003.
- Capability allow-list (verbatim, `crates/gui/capabilities/main.json`, window `main`): `allow-admin-info`, `allow-admin-list-shares`, `allow-admin-create-share`, `allow-admin-update-share`, `allow-admin-stop-share`, `allow-admin-kick`, `allow-admin-status`, `allow-admin-access-log`, `allow-pick-paths`, `allow-copy-text`, `allow-open-receiver-url`, `core:event:allow-listen`, `core:event:allow-unlisten`.
- Tests added: gui 24 (audit 6, events 5, ops 9 incl. commands without a window / invalid paths / `open_receiver_url` / drop handling / close lifecycle / `Unavailable`, window 4); core +1 (`check_path`); CLI +2 integration (`share --ui` and `ui` fall back to the dashboard and stay healthy, Ctrl+C exits 0); Vitest +21 (113 total: `TauriAdminClient` with `mockIPC`, `DesktopApp` empty state / picker / drop overlay / drop errors / copy / stop confirmation / toasts). The previous placeholder desktop test was replaced.
- Totals from the gate: core 118 unit + 7 index + 13 vfs; server 31 unit + 15 admin + 14 api + 10 explorer + 12 files + 10 http + 1 logging + 1 memory + 13 transfers; gui 24; CLI 19 unit + 16 integration; Vitest 113.
- Bundles: desktop 98.6 KB gzipped JS (+3 KB CSS), receiver 106.6 KB (budget 300 KB, unchanged).
- Memory (RSS of the process + WebKit helpers, idle and during a transfer): **not measured** (no display session); see follow-ups.
- `cargo xtask ci` passes on macOS arm64 (fmt, web lint/typecheck/test/build, clippy `-D warnings`, tests, headless build with GUI-free tree, GUI dependency audit, TS types in sync: 38 files).

## M4 notes
- New: `core::admin` (`AdminService`, DTOs with ts-rs, `AccessLogs` ring + JSONL sink, event translation, expiry scheduler), `core::power` (`PowerGuard` + `keepawake` backend), server `admin_api` (loopback router with the guards above) and `admin_fs` (path suggestions), CLI `tui/` (pure `Model` + `view::render` + key handling), `plain` (banner and log lines), `fmt`; web `shared/admin/*` (components + `AdminClient`), `admin/HttpAdminClient` and the sign-in gate; receiver messages for stop/expire/limit/kick/sign-out.
- CLI: `--max-downloads`, `--access-log FILE`, `--no-tui`; `share` shows the terminal UI on a terminal, plain logs otherwise.
- Stop latency (3 in-flight downloads, 20 runs, debug build, loopback): terminal path p50 23.2 ms / p95 29.2 ms, dashboard `DELETE` p50 21.1 ms / p95 25.0 ms (target < 1 s; asserted in `crates/server/tests/admin.rs`). In the Playwright admin flow the dashboard showed the stop 64 ms after the click (with a download in flight).
- Tests: core 117 unit (13 AdminService incl. expiry/limits/kick/password, 4 power, access log, auth) + 7 index + 13 vfs; server 31 unit + 15 admin + 14 api + 10 explorer + 12 files + 10 http + 13 transfers + 1 logging + 1 memory; CLI 19 unit (TUI snapshot + key handling + log lines) + 14 integration; Vitest 92; Playwright chromium 26 passed (incl. the admin flow with axe) and 2 opt-in screenshot tests skipped.
- Playwright admin flow (`web/e2e/admin.spec.ts`): starts `share --browser --no-tui`, opens the dashboard, creates a share from a folder (expiry + limit), opens it in a second browser context, holds a real slow 256 MiB download, sees it live, kicks (receiver sees the message, download is cut), changes the password with sign-out (receiver returns to the unlock form and gets back in), stops with a download running (confirmation, receiver sees "stopped", old link 404).
- Screenshots: `docs/screenshots/m4-dashboard.png`, `docs/screenshots/m4-tui.txt`. Dashboard bundle: 99 KB gzipped (receiver 106 KB, budget 300 KB).
- `cargo xtask ci` passes on macOS arm64 (fmt, web lint/typecheck/test/build, clippy `-D warnings`, tests, headless build, TS types in sync: 38 files).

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
