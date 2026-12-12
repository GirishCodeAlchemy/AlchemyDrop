# Phase M5 — Native Window (`--ui`, Tauri v2 inside the CLI binary)

> Paste this entire file into a fresh agent session at the repo root.
> Prerequisites: M4 merged. Can run in parallel with M6. Platform focus: **macOS** (must compile on Linux CI with WebKitGTK; Windows in M9).

---

## Role
You are a desktop engineer experienced with Tauri v2 and Rust security boundaries. You'll deliver a native-feeling window that reuses the M4 admin components and talks to `AdminService` over IPC, with least-privilege capabilities.

## Read first (mandatory)
1. `AGENTS.md` (binding).
2. `plan.md`: §4.1, §9.1, §9.3, §10.1 (Tauri row), §13.1, §16 (main-thread risk).
3. `docs/PROGRESS.md` (M0 process-model notes, M4 AdminService API).
4. Tauri v2 docs for the exact version in `Cargo.lock`: capabilities/permissions, the `generate_context!` config, `DragDropEvent`, `tauri-plugin-dialog`, `tauri-plugin-clipboard-manager`, `tauri-plugin-opener`. **Verify every API; don't rely on memory.**

## Objective
`alchemydrop share <paths> --ui` and `alchemydrop ui` open a native window, from the same binary and process, offering the full sender experience: pick or drag folders, create and manage shares, see the QR and URL, watch receivers and transfers live, kick, change settings, and stop. Closing the window stops sharing cleanly.

## Scope
**In:** `crates/gui` (Tauri builder, commands, event forwarding, capabilities, CSP), `web/src/desktop` (entry using the shared admin components + `TauriAdminClient`), native picker, drag-and-drop, window lifecycle, in-window toasts, fallbacks, runtime window icon.
**Out:** tray icon (v1.3), system notifications (not reliable unbundled), auto-start, bundling (`.app`/`.dmg`).

## Contracts

### Process model (already scaffolded in M0, now complete)
- `cli` builds the tokio runtime, starts the server + `AdminService` on it, then calls on the **main thread**:
  ```rust
  alchemydrop_gui::run(GuiContext { admin: AdminService, runtime: tokio::runtime::Handle, shutdown: CancellationToken, initial_share: Option<ShareId> }) -> Result<(), GuiError>
  ```
- `run` blocks until the window closes. Tauri async commands execute on the shared runtime (configure `tauri::async_runtime::set(handle)` **before** building the app, verifying the API name for your Tauri version).
- Ctrl+C in the terminal → `shutdown.cancel()` → the GUI listens and calls `app.exit(0)`. Window close → confirmation if transfers are active → `admin.stop_all(Shutdown)` → `shutdown.cancel()` → return.
- **Fallback:** if webview creation fails (no display, missing WebKitGTK, headless build), `run` returns `GuiError::Unavailable(reason)`. `cli` prints `"--ui unavailable: <reason>; falling back to --browser"` and starts the browser dashboard flow (M4). If no browser can be opened, the terminal UI runs.

### Tauri commands (`crates/gui/src/commands.rs`)
All commands are thin wrappers over `AdminService`. Every argument is validated in Rust. Errors serialize as `{ code, message }`.
| Command | Args | Returns |
|---|---|---|
| `admin_info` | – | `ServerInfo` |
| `admin_list_shares` | – | `ShareSummary[]` |
| `admin_create_share` | `{ paths: string[], password?, expiresInSecs?, maxDownloads?, label? }` | `ShareCreated` |
| `admin_update_share` | `{ id, patch }` | `ShareStatus` |
| `admin_stop_share` | `{ id }` | `()` |
| `admin_kick` | `{ sessionId }` | `()` |
| `admin_status` | `{ id }` | `ShareStatus` |
| `admin_access_log` | `{ id, limit? }` | `AccessLogEntry[]` |
| `pick_paths` | `{ kind: "files" \| "folders" }` | `string[]` (native dialog via `tauri-plugin-dialog`, invoked **from Rust**) |
| `copy_text` | `{ text }` | `()` (clipboard via plugin, from Rust) |
| `open_receiver_url` | `{ shareId }` | `()` (opens the share URL in the default browser for self-testing; only URLs built by the server are allowed, never arbitrary strings) |
- Paths from `pick_paths` and drag-and-drop go **straight to `admin_create_share`**, which runs the same validation as the CLI (exists, not hidden, not a symlink, regular file or dir).
- Event forwarding: a task subscribes to `AdminService::subscribe()` and emits `admin://event` to the window (coalesce `TransferProgress` to ≤ 4 Hz per transfer). On lag, emit `admin://resync` and the UI refetches status.

### Drag & drop
- Use the window-level drag-drop events (Tauri v2), with hover state → overlay "Drop to share". On drop: absolute paths → validation → create a share (or "add to current share" if one is selected). Show per-path errors in a toast ("`.ssh` is hidden and can't be shared"). Disable the webview's default file-drop navigation.

### Security configuration
- `crates/gui/capabilities/main.json`: allow only the custom commands above + `core:event:default` + `core:window:default` (minimum needed: close, title). **Don't** grant `dialog:*`, `clipboard-manager:*`, or `opener:*` to the webview; those plugins are invoked from Rust only. No `fs`, `shell`, or `http` plugins in the dependency tree (check with `cargo tree -p alchemydrop-gui`).
- CSP in `tauri.conf.json`: `default-src 'self'; img-src 'self' data:; style-src 'self' 'unsafe-inline'; connect-src ipc: http://ipc.localhost` (adjust to Tauri v2's IPC scheme for your version). No remote URLs, ever.
- `withGlobalTauri: false`; import from `@tauri-apps/api` only in `web/src/desktop`.
- Navigation guard: block any navigation away from the bundled origin (`on_navigation` handler returns false).
- DevTools only in debug builds.

### Desktop UI (`web/src/desktop`)
- `TauriAdminClient implements AdminClient` (`invoke` + `listen('admin://event')`).
- Reuse `web/src/shared/admin/*` components. Desktop-specific parts:
  - **Empty state:** large drop zone ("Drop files or folders here") + buttons "Choose folders…" / "Choose files…".
  - **Share view:** QR (large), URL + Copy, "Open in browser" (self-test), settings (password/expiry/max downloads), receivers, transfers, access log tab, **Stop sharing** (prominent, destructive styling, confirm if active).
  - **Header:** host, interface, IP, mode (HTTP / HTTPS + fingerprint when M6 lands), aggregate speed.
  - **Toasts:** receiver connected, download completed, share expired/stopped, warnings (replaces system notifications). Also ring the terminal bell from Rust on "receiver connected" if stdout is a TTY.
  - Window: default 1100×720, min 760×520, remembers its size/position in config, title `AlchemyDrop — <host>`, runtime window icon from embedded PNG.
  - Light/dark follows the system.

### `alchemydrop ui` (no paths)
Opens the window in the empty state. If the user closes it without ever sharing, exit 0.

## Tasks (ordered)
1. Verify the Tauri v2 APIs used; note versions in PROGRESS.md.
2. Finalise the process model (shared runtime, shutdown wiring both ways, fallback paths).
3. Commands + validation + error mapping; event forwarder with coalescing and resync.
4. Capabilities, CSP, navigation guard, dependency audit (`cargo tree`).
5. `TauriAdminClient` + desktop entry using the shared components; empty state, drop zone, picker.
6. Drag & drop handling + error toasts.
7. Window state persistence, icon, title.
8. Close/Ctrl+C lifecycle with the confirmation dialog.
9. Tests; manual checklist doc `docs/manual-tests/ui.md`; PROGRESS.md.

## Tests (minimum)
- **Rust:** command handlers tested **without a window** (call the inner functions with a real `AdminService`): create/stop/kick/update; invalid paths (hidden, symlink, non-existent, `..`) rejected; `open_receiver_url` refuses unknown share ids; the event forwarder coalesces progress to ≤ 4 Hz and emits resync on lag.
- **Capability audit test:** parse `capabilities/main.json` and assert the allow-list exactly equals the expected set (catches accidental widening). `cargo tree` check in `xtask ci`: no `tauri-plugin-fs|shell|http`.
- **Fallback test (Linux CI, no DISPLAY):** `alchemydrop share fixture --ui` exits the GUI path with `Unavailable` and falls back to the dashboard/terminal; the process stays healthy.
- **Web:** `TauriAdminClient` with mocked `@tauri-apps/api` (`mockIPC` from `@tauri-apps/api/mocks`); desktop empty state, drop overlay states, stop confirmation.
- **Manual E2E checklist** (`tauri-driver` doesn't support macOS) in `docs/manual-tests/ui.md`: launch modes, picker, drag-and-drop (files, folders, mixed, hidden → error), QR scan from phone, live receivers, kick, settings changes, stop, close with active transfers (confirm), Ctrl+C from the terminal closes the window, window size persistence.

## Acceptance criteria
- [ ] `cargo xtask ci` green (including the capability and dependency audits).
- [ ] On macOS: `alchemydrop ui` → drag a folder → scan the QR with a phone → download → see live progress in the window → Stop → the phone sees "stopped". Done by a non-developer without instructions (record feedback).
- [ ] Closing the window with active transfers asks for confirmation, then stops everything and exits with code 0 in < 2 s.
- [ ] Ctrl+C in the launching terminal closes the window and exits with code 0.
- [ ] Headless build and no-display Linux fall back gracefully.
- [ ] Idle memory with the window open recorded (RSS of the process + WebKit helper processes).

## Non-negotiables
- The webview gets no direct filesystem, shell, or arbitrary-URL access. Everything goes through validated Rust commands.
- No remote content in the window. Navigation is locked to the bundled origin.
- The window is a front-end only; all logic stays in `AdminService`.

## Phase report format
```
## M5 report
Status / Files / Acceptance checklist / Test summary
Tauri version + plugins / Capability allow-list (verbatim)
Memory: process RSS + webview helpers (idle, during transfer)
Screenshots: docs/screenshots/m5-empty.png, m5-share.png
Manual checklist results / Deviations / Follow-ups / Proposed commit message
```
