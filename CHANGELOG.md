# Changelog

All notable changes to AlchemyDrop are documented here. The format follows
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/) and the project uses [Semantic Versioning](https://semver.org/).

## [1.2.0] - 2026-12-20

Windows support. The macOS and Linux behaviour is unchanged.

### Added
- Windows 10 / 11 (x86_64) build: `alchemydrop-<ver>-windows-x86_64.zip` with `alchemydrop.exe` (static CRT, icon,
  version information and manifest embedded, GUI through WebView2). Without the WebView2 runtime `--ui` prints one line
  and falls back to `--browser`.
- `scripts/install.ps1`: per-user install to `%LOCALAPPDATA%\Programs\AlchemyDrop`, checksum verified with
  `Get-FileHash`, user PATH only, `Unblock-File`, `-Uninstall`; no administrator rights. `scripts/smoke-test.ps1` and
  `scripts/test-install.ps1` for CI.
- Windows sharing policy (ADR 0008): hidden and system files, every reparse point that is not a cloud placeholder
  (symlinks, junctions, mount points), `desktop.ini`, `Thumbs.db` and Office lock files are never shared. Alternate data
  streams, DOS device names, UNC / `\\?\` / `\\.\` forms, names with a trailing dot or space, wildcard characters and
  8.3 short names are refused (404). Files are identified by `FILE_ID_INFO` and opened without following reparse
  points, so a swap for a junction between resolve and open is refused. Paths over 260 characters work.
- OneDrive-style cloud placeholders are listed and marked `cloud: true` (the receiver shows "Cloud file"); the first
  download makes Windows fetch the file and can be slow.
- `alchemydrop doctor` on Windows: Defender Firewall profile (Public network warning, "Allow access" guidance, never
  changes a rule), WebView2 runtime version, VPN and tunnel adapters, identity folder permissions. The JSON report gains
  Windows checks and stays at `schema` 1.
- Keep-awake during transfers (`SetThreadExecutionState` on a dedicated thread), exclusive port binding
  (`SO_EXCLUSIVEADDRUSE`), Windows Terminal / conhost friendly output and `--qr-ascii`.
- `alchemydrop get` on Windows: reserved device names, trailing dots and spaces and illegal characters are sanitised;
  a junction in the output folder is never followed; long output paths work.
- `ci.yml` gets a `windows-2022` gate and a Windows build/smoke/installer job; `release.yml` builds and smoke tests the
  Windows zip and publishes `install.ps1` next to the archives. `cargo xtask dist --target x86_64-pc-windows-msvc`.
- `docs/manual-tests/windows.md`, `docs/security-review-v1.2.md`, a Windows section in the troubleshooting guide, ADRs
  0008 and 0009.

### Changed
- `EntryDto` has an optional `cloud` flag (omitted when false); the generated TypeScript type is updated.
- `core::platform` has one Windows implementation next to the Unix one; the no-op fallback module is removed.

### Known limitations
- The Windows build was developed on macOS: it was compiled and linted for `x86_64-pc-windows-msvc` and its rules
  were tested with fixtures, but it has not been run on a real Windows machine. See `docs/PROGRESS.md` and
  `docs/manual-tests/windows.md`.
- The exe is not code-signed (SmartScreen and Defender may react); there is no native ARM64 build (the x86_64 build runs
  under emulation on Windows on ARM).
- `doctor` reads `netsh`, `ipconfig` and `icacls` in English only; on other languages those checks say so.
- No Windows benchmark numbers yet (`docs/benchmarks.md`).

## [1.1.0] - 2026-12-19

Linux support. The macOS behaviour is unchanged.

### Added
- Linux builds for x86_64 and aarch64 in two flavours: **GUI** (glibc 2.35+, needs WebKitGTK 4.1 and GTK 3) and
  **headless** (fully static musl, no dependencies, `--ui` falls back to the terminal and `--browser`).
- `scripts/install.sh` detects Linux and picks the flavour (GUI only with glibc 2.35+, WebKitGTK 4.1 and a graphical
  session; otherwise headless), prints why, and accepts `--gui` / `--headless`.
- `alchemydrop doctor` on Linux: reads ufw and firewalld without sudo and suggests (never runs) the command to open
  the port, checks WebKitGTK 4.1 for the GUI build, and warns on WSL. The JSON report gains Linux checks and stays at
  `schema` 1.
- Keep-awake during transfers through systemd-logind; one logged warning when it is unavailable.
- `--browser` prints the dashboard address when there is no graphical session or no `xdg-open`.
- File names that are not valid UTF-8 are shared and downloaded byte-exact (see ADR 0006); names that differ only in
  case are separate files.
- `scripts/smoke-test.sh` (version, `doctor --json`, share, `/healthz`, `get`, `--ui` fallback) run against every
  release binary; `cargo xtask verify-static`, `cargo xtask dist --headless`.
- `release.yml` builds and smoke tests the four Linux artifacts natively (x86_64 and aarch64) next to the macOS one,
  and checks the headless ones on Debian 12 and Alpine. CI gains Ubuntu 24.04, musl and Fedora jobs.
- `docs/manual-tests/linux.md`, Linux sections in the README and troubleshooting guide, ADRs 0006 and 0007.

### Changed
- `alchemydrop get` saves bytes that are invalid in a name as `%XX` and maps the internal escape character to `_`.
- The client sanitiser decodes the escape form of non-UTF-8 names before its traversal and control checks.
- `posix_fadvise(SEQUENTIAL)` failures are now reported by a checked variant (still ignored at run time).

### Known limitations
- The Linux build was developed on macOS: it was compiled and tested with fixtures for the Linux targets but has not
  yet been run on a real Linux machine. See `docs/PROGRESS.md` and `docs/manual-tests/linux.md`.
- No Linux benchmark numbers yet (`docs/benchmarks.md`).
- A ZIP that contains names differing only in case, or names with `%XX`, can collide or look odd when extracted on
  macOS or Windows.
- Wayland drag and drop depends on the compositor; the picker always works.

## [1.0.0] - 2026-12-19

First release (macOS). Everything below is new.

### Added
- `alchemydrop share`: share files and folders over the LAN with a link and QR code; terminal UI, browser dashboard
  (`--browser`) and native window (`--ui`); `--password`, `--expire`, `--max-downloads`, `--access-log`, `--hash`.
- Receiver web UI that needs no install: browse, search, preview, download files with `Range` support, and
  download selections or folders as a streaming ZIP with an exact length.
- `alchemydrop get`: parallel, resumable receiver with SHA-256 verification and pinned TLS.
- `--tls`: HTTPS (TLS 1.3 only) with a per-device self-signed identity; `alchemydrop cert show|rotate`.
- `alchemydrop doctor [--json] [--probe] [--disk FILE]`: read-only diagnostics for interfaces, ports, local
  reachability, the macOS application firewall, peer reachability (client isolation), disk speed, TLS identity,
  configuration and versions.
- `alchemydrop config get|set|list` for stored defaults (`iface`, `port`, `admin_port`, `tls`, `expire`).
- `alchemydrop --version` shows the git hash, build date and enabled features.
- Hardening: request-head (16 KiB) and body limits with timeouts, 256-connection cap, 64 sessions per share,
  search-query and ZIP-selection caps, security headers (CSP, `nosniff`, `no-referrer`) on every response.
- Security tooling: five `cargo fuzz` targets (CI smoke and 5-minute PR runs), `deny.toml` policy, `cargo audit` and
  `npm audit` in the gate, header/logging/source audit tests, resource-cleanup test.
- Release tooling: `release.yml` (universal macOS binary, ad-hoc signature, `SHA256SUMS`), `scripts/install.sh`
  with checksum verification, `cargo xtask dist --target`.
- Documentation: README, user guides (share, receive in a browser, `get`, TLS, troubleshooting), architecture and the
  v1.0 security review.

### Security
- Hidden files, dotfiles and all symlinks are never shared, with no override.
- Fixed during the M7 review: the server no longer waits indefinitely for an oversized or stalled request body;
  sessions per share are capped; the CSP now covers every response, not only HTML; the TLS identity directory is
  created with mode 0700 (no spurious permission warning on first run).
- Fixed after fuzzing: `sanitize_zip_name` could leave a leading dot when dots and blanks were interleaved.

### Known limitations
- Plain HTTP is the default and is unencrypted on the network; use `--tls` for confidential files.
- Networks with client isolation block receivers; `doctor --probe` detects this, nothing works around it.
- The binary is ad-hoc signed, not notarized. Browsers cannot resume ZIP downloads.
- Linux and Windows builds are not part of this release.
