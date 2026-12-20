# Changelog

All notable changes to AlchemyDrop are documented here. The format follows
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/) and the project uses [Semantic Versioning](https://semver.org/).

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
