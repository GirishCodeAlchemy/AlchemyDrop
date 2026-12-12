# Phase M9 — v1.2 Windows

> Paste this entire file into a fresh agent session at the repo root.
> Prerequisites: v1.1.0 (M8) released. Platform focus: **Windows 10 (22H2) / Windows 11, x86_64** (ARM64 optional).

---

## Role
You are a Windows platform engineer with Rust experience (`windows` crate, Win32 file APIs). You'll bring AlchemyDrop to Windows with feature parity and Windows-correct security semantics: hidden/system attributes, reparse points, long paths, ADS, and reserved names.

## Read first (mandatory)
1. `AGENTS.md` (binding).
2. `plan.md`: §10.2, §10.3, §10.6, §13.1–§13.3.
3. `docs/PROGRESS.md` (every `// M9` marker and Windows follow-up), `docs/security-review-v1.0.md`.
4. Find all `M9` markers: `rg -n "M9" crates/`.

## Objective
Ship **v1.2.0** with `alchemydrop-<ver>-windows-x86_64.zip` (`alchemydrop.exe`, GUI via WebView2) and `scripts/install.ps1`. Security policy parity: hidden/system files, all reparse points (symlinks, junctions, mount points), and special names are excluded and unreachable.

## Scope
**In:** `core::platform::windows`, VFS Windows semantics, the client writer on Windows, keep-awake, `doctor` Windows checks, WebView2 handling, the build/release matrix, `install.ps1`, docs, the test matrix.
**Out:** MSI/NSIS installers, code signing (internal decision: unsigned), Microsoft Store.

## Contracts & tasks

### 1. VFS on Windows (`core::platform::windows`), the highest-risk part
- **Path input rules** (in addition to plan §10.2): reject `\`, `:` (blocks drive letters and **NTFS Alternate Data Streams** `file.txt:secret`), `*?"<>|`, trailing dots/spaces in components, device names in any component (`CON`, `PRN`, `AUX`, `NUL`, `COM1-9`, `LPT1-9`, with or without extension, case-insensitive), `\\?\` / `\\.\` prefixes, and 8.3 short names (`PROGRA~1`) → treat as not found (match a `~\d` pattern **and** verify via the long name that the resolved long path equals the requested path).
- **Shareability predicate:** exclude when `FILE_ATTRIBUTE_HIDDEN`, `FILE_ATTRIBUTE_SYSTEM`, `FILE_ATTRIBUTE_REPARSE_POINT` (all reparse tags, including symlinks, junctions, mount points, and AppExecLinks), `FILE_ATTRIBUTE_DEVICE`; plus the junk list (`Thumbs.db`, `desktop.ini`, `$RECYCLE.BIN`, `System Volume Information`, `~$*` Office lock files) and dot-prefixed names (parity with Unix).
  - **OneDrive / cloud placeholders** (`FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS`, `_RECALL_ON_OPEN`, `_OFFLINE`): listed (they're the user's real files) but marked `cloud: true` in `Entry`. Downloading triggers hydration, which can be slow. The UI shows a cloud badge. Decide whether placeholders count as reparse points (OneDrive uses reparse tag `IO_REPARSE_TAG_CLOUD_*`): **allow cloud reparse tags only; block all others.** Record in an ADR.
- **Open semantics:** `CreateFileW` with `FILE_FLAG_OPEN_REPARSE_POINT | FILE_FLAG_BACKUP_SEMANTICS` (dirs) and `FILE_SHARE_READ | FILE_SHARE_DELETE`. After opening, `GetFileInformationByHandleEx(FileAttributeTagInfo)` → if it's a non-cloud reparse point, close and return not found. TOCTOU recheck via `(VolumeSerialNumber, FileIndex)` (`FILE_ID_INFO` where available) against the resolve-time identity.
- **Canonicalization:** don't use `std::fs::canonicalize` output (`\\?\` UNC forms) for display. Use `dunce` or equivalent for display, but compare via file IDs. Long paths: always use `\\?\`-prefixed wide paths internally (> 260 chars must work). Test with a 400-char path.
- **Case-insensitivity:** VPath resolution is case-insensitive on NTFS (the FS handles it), but listings show the actual case. Aliases with case-only differences get the collision suffix.
- ETag inode component → `FileIndex`.

### 2. Client writer on Windows (`crates/client`)
- Positional writes via `std::os::windows::fs::FileExt::seek_write`; preallocation via `set_len`.
- Output name sanitization (from M6) is fully exercised: reserved names → `_CON`, illegal chars → `_`, trailing dots/spaces stripped, total path length handled with the `\\?\` prefix. Report all renames in the summary.
- Ctrl+C handling via `tokio::signal::ctrl_c` (works on Windows); state flushed.

### 3. Runtime & GUI
- **Console behaviour:** the binary is a console app (`windows_subsystem` **not** set to `windows`), because it's a CLI tool. In `--ui` mode the console stays open as the log/terminal, which is intended and documented.
- **WebView2:** present on Windows 11 and updated Windows 10. Detect it at `--ui` start (Tauri reports failure → `GuiError::Unavailable`). Fall back to `--browser` with the message "WebView2 runtime not found; install it from Microsoft or use --browser". Don't bundle a bootstrapper.
- Verify DnD from Explorer, the native picker, the window icon, DPI scaling (100%/150%/200%), and dark mode.
- Keep-awake: `SetThreadExecutionState(ES_CONTINUOUS | ES_SYSTEM_REQUIRED)` via `keepawake`. Verify it's held from a long-lived thread (it's thread-affine).
- TUI: verify ratatui/crossterm on Windows Terminal, PowerShell, and the legacy `conhost` (degrade gracefully: ASCII QR fallback if Unicode half-blocks render badly; detect via `--qr-ascii` or an env/terminal heuristic).
- OSC 52 clipboard may not work in conhost; fall back to printing the URL.

### 4. `doctor` (Windows additions)
- Windows Defender Firewall: query the profile state (read-only, e.g. via `netsh advfirewall show currentprofile` output parsing) and the **network category** (Public vs Private). Public networks block inbound by default, so explain how to switch to Private or allow the app, but **never change settings**.
- On first `share`, Windows shows the "Allow access" dialog. Document that users must tick **Private networks**.
- Detect the WebView2 runtime version.
- Warn about VPN adapters (names/descriptions containing VPN vendors, `TAP-Windows`, `WireGuard`, `Cisco AnyConnect`).

### 5. Build, release, install
- CI: `windows-2022` runner in `xtask ci` (fmt, clippy, tests, web build). Release: `x86_64-pc-windows-msvc`, static CRT (`-C target-feature=+crt-static`), embedded app icon + version resource (`winres`/`embed-resource`) → zip `alchemydrop-<ver>-windows-x86_64.zip` (exe + README + LICENSE) → `SHA256SUMS` updated.
- ARM64 (`aarch64-pc-windows-msvc`): build if the toolchain works; otherwise defer and document.
- `scripts/install.ps1`: downloads the zip + `SHA256SUMS` from the internal release base (`$env:ALCHEMYDROP_RELEASE_BASE`, optional `$env:GITHUB_TOKEN`), verifies with `Get-FileHash`, extracts to `$env:LOCALAPPDATA\Programs\AlchemyDrop`, adds that folder to the **user** PATH (not machine), removes the Mark-of-the-Web (`Unblock-File`), and prints next steps. `-Uninstall` support. PSScriptAnalyzer clean.
- SmartScreen/Defender: document "More info → Run anyway" for browser downloads. If Defender quarantines the binary, document the internal allow-list request process.

### 6. Test matrix (`docs/manual-tests/windows.md`)
| OS | Terminal | share (TUI) | --browser | --ui | DnD | Picker | get | --tls | Keep-awake | Firewall prompt |
|---|---|---|---|---|---|---|---|---|---|---|
| Windows 11 23H2+ | Windows Terminal | | | | | | | | | |
| Windows 11 | PowerShell 5.1 conhost | | | | | | | | | |
| Windows 10 22H2 | cmd.exe | | | | | | | | | |
Plus cross-platform transfers: Win ↔ Mac ↔ Linux in each direction, browser and `get`.

## Tests (minimum)
- **Windows traversal corpus** (≥ 40 additional payloads): ADS (`a.txt:secret`, `a.txt::$DATA`), device names (`CON`, `nul.txt`, `COM1.log`), `\\?\C:\`, `\\.\PhysicalDrive0`, UNC, 8.3 names, trailing dot/space, mixed separators, `..\` encoded variants. All → not_found.
- **Policy fixture on NTFS** (created in the test): hidden attr, system attr, symlink file, symlink dir (needs Developer Mode or admin; skip with a clear message if unavailable, but **junctions** can be created without admin and must be tested), junction to `C:\Windows`, `desktop.ini`, a 400-char path. Assert exclusion and unreachability everywhere (list, search, zip, manifest, file).
- TOCTOU: swap a file for a junction between resolve and open → rejected.
- Client: reserved-name sanitization; long output paths; resume after `taskkill /F`.
- All existing tests green on `windows-2022` CI.
- Benchmarks on Windows (wired + Wi-Fi) in `docs/benchmarks.md`.

## Acceptance criteria
- [ ] `cargo xtask ci` green on macOS, Linux, and Windows.
- [ ] Windows policy fixture + traversal corpus: 100% pass. Security review addendum `docs/security-review-v1.2.md` covers the Windows-specific controls.
- [ ] Windows ↔ Mac ↔ Linux transfers work in all directions (browser + `get`).
- [ ] The manual matrix is filled; `install.ps1` works on a clean Windows 11 user account.
- [ ] ≥ 90% of `iperf3` on wired 1 GbE from a Windows sender.
- [ ] Release `v1.2.0` published (after user confirmation) with the macOS, Linux, and Windows artifacts.

## Non-negotiables
- No reparse point other than cloud placeholders is ever followed or listed.
- `doctor` and the installer never modify firewall rules or network categories, and never require admin.
- Install to user scope only (no admin elevation).

## Phase report format
```
## M9 report
Status / Files / Acceptance checklist / Test summary (incl. Windows corpus counts)
Artifacts + sizes / Windows benchmarks vs iperf3
ADRs (cloud placeholders, short names) / Manual matrix summary
Deviations / Follow-ups (→ v1.3) / Proposed commit message
```
