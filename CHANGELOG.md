# Changelog

All notable changes to AlchemyDrop are documented here. The format follows
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/) and the project uses [Semantic Versioning](https://semver.org/).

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
