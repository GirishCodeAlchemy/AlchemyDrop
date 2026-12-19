# ADR 0003 — Native window: capability allow-list, plugins and drop handling

- Status: accepted (M5)
- Date: 2026-12-19

## Context
`plan.md` §9.3 / the M5 prompt ask for a least-privilege Tauri window: the webview may call the admin commands
and listen to events, nothing else; dialogs, clipboard and "open in browser" are used from Rust; no `fs`, `shell`
or `http` plugin in the dependency tree. Three details of that could not be followed literally with Tauri 2.13.

## Decisions
1. **`tauri-plugin-fs` is in the tree, as a library of `tauri-plugin-dialog`.**
   `tauri-plugin-dialog 2.9` depends on `tauri-plugin-fs` unconditionally (it re-exports `FilePath`). The plugin is
   **never registered** (`.plugin(...)` is called only for dialog, clipboard-manager and opener) and no `fs:*`
   permission exists in the capability. Rather than drop the dialog plugin (the prompt names it, and it handles
   the macOS main-thread/sheet details), `cargo xtask ci` enforces a stricter, explicit rule instead of "no fs":
   every `tauri-plugin-*` crate must be on an allow-list (`tauri-plugin`, clipboard-manager, dialog, opener, fs),
   and `tauri-plugin-fs` may only be reached through `tauri-plugin-dialog`. Shell, http, process, updater, etc.
   fail the build. A Rust test (`crates/gui/tests/audit.rs`) also checks `Cargo.toml`, the registered plugins
   and the capability file.
2. **The capability grants slightly less than the prompt lists.**
   `core:event:allow-listen` + `core:event:allow-unlisten` instead of `core:event:default` (the page never emits
   events to Rust), and no `core:window:*` at all. The window title, size, position and closing are all handled
   in Rust (`CloseRequested` → confirmation → stop → exit), so the page needs no window permission. The 11 app
   commands are declared in `build.rs` (`AppManifest`), which makes Tauri generate one `allow-<command>`
   permission each; nothing is callable unless it is listed in `capabilities/main.json`.
3. **Dropped paths never pass through JavaScript.**
   The prompt says drop paths go "straight to `admin_create_share`". The window event handler in Rust receives the
   dropped paths (`DragDropEvent::Drop`), checks each one with the same rules as the CLI
   (`AdminService::check_path`, a new method that wraps the validation `create_share` performs), creates one
   share from the usable ones and emits `desktop://drop-result` (`{created, errors[]}`). This gives per-path error
   toasts (".ssh is hidden…") which an all-or-nothing `create_share` could not, and the page cannot make the
   app share a path the user did not drop. Only the hover state (`desktop://drag`) goes to the page.
   "Add to the current share" is not implemented: `AdminService` has no operation to change a share's roots, so
   a drop always creates a new share.

## Consequences
- Anyone widening the capability file, adding a plugin, or enabling Tauri's `devtools` feature breaks CI or a test.
- If a later `tauri-plugin-dialog` stops depending on `fs`, the xtask rule can be tightened to "no fs".
