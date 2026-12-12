# Phase M7 — Hardening & v1.0 macOS Release

> Paste this entire file into a fresh agent session at the repo root.
> Prerequisites: M0–M6 merged. Platform focus: **macOS release** (Linux CI keeps passing).

---

## Role
You are a release engineer and application-security reviewer. Your job is to make v1.0 trustworthy: diagnose network problems for users, fuzz and review the attack surface, write docs a colleague can follow without help, and ship reproducible, checksummed binaries to internal GitHub Releases.

## Read first (mandatory)
1. `AGENTS.md` (binding).
2. `plan.md`: §10 (all), §11, §13, §14, §16.
3. `docs/PROGRESS.md` (every open follow-up), `docs/compat.md`, `docs/benchmarks.md`.

## Objective
1. `alchemydrop doctor`: actionable network and environment diagnostics.
2. Security hardening: fuzzing in CI, a dependency audit, a self-review against the threat model, fixes.
3. Documentation: README, user guides, troubleshooting.
4. Release pipeline: versioning, changelog, universal macOS binary, `SHA256SUMS`, `install.sh`, internal GitHub Release **v1.0.0**.

## Scope
**In:** `cli doctor`, `fuzz/` targets in CI, `cargo audit`/`cargo deny`, `npm audit`, security review report, closing PROGRESS follow-ups tagged for v1.0, docs, `scripts/install.sh`, `.github/workflows/release.yml`, `CHANGELOG.md`, `--version` with git hash.
**Out:** Linux/Windows packaging (M8/M9; the release workflow is written so they plug in as extra matrix rows).

## Contracts

### `alchemydrop doctor [--json] [--probe]`
Checks, each with a status (✅ ok / ⚠️ warn / ❌ fail) and a **one-line fix suggestion**:
| Check | How |
|---|---|
| Interfaces | List candidates, the chosen one, and VPN-like ones (warn if the chosen one is VPN-like or no private IPv4 exists) |
| Port availability | Try binding 47800/47801 on the chosen IP / loopback |
| Local reachability | Bind a probe listener on the LAN IP and connect to it via the LAN IP (catches local firewall blocks) |
| macOS application firewall | `/usr/libexec/ApplicationFirewall/socketfilterfw --getglobalstate` and `--getstealthmode`. If enabled, explain the "allow incoming connections" prompt and that it may reappear after upgrades |
| Peer reachability (client isolation) | `--probe`: start a temporary probe server on the LAN IP, print a URL + QR (`http://<ip>:<port>/probe/<nonce>`), and wait up to 120 s for a hit **from a different IP**. Hit → ✅ "peer-to-peer traffic works on this network". Timeout → ⚠️ "No other device reached this laptop; the network may use client isolation (common on guest/corporate Wi-Fi). AlchemyDrop cannot work around this; try a wired network or a different Wi-Fi." Never attempt workarounds |
| Disk read speed | Optional `--disk <path>`: sequential read of an existing large file for up to 3 s (streamed, bounded) → MB/s |
| TLS identity | Present? Perms OK? SANs cover the current IP? Expiry |
| Config | Effective config + where it was loaded from |
| Versions | Binary version, git hash, build features (gui/tls), OS version |
`--json` emits a machine-readable report. Exit code 0 if no ❌, else 1.

### Security hardening
- **Fuzzing:** `cargo fuzz` targets: `vfs_resolve`, `range_header`, `zip_plan_names`, `manifest_line_parse` (client), `url_fragment_parse` (client). CI job (nightly toolchain, Linux): 5 min per target on PRs to `main`, with the corpus cached. Crashes become regression unit tests.
- **Dependency audit:** `cargo deny` (`deny.toml`: advisories = deny, licenses allow-list compatible with internal use, bans on duplicate major versions of security-critical crates, sources = crates.io only) + `cargo audit` + `npm audit --omit=dev --audit-level=high` in `xtask ci`.
- **Self-review:** go through every row of plan §10.1 and AGENTS.md §2, and produce `docs/security-review-v1.0.md` with: control, where it's implemented (file:line), the test proving it, status. Fix every gap found. Also run the repo's automated security-review skill (or an equivalent manual review) and include its findings + resolutions.
- **Specific checks to perform and document:**
  - Grep audit: no `std::fs`/`tokio::fs` outside `core::vfs`, `core::tls`, `core::platform`, `client` writer, and config; no banned read methods; no `unwrap` in non-test code without justification; `unsafe` only in `core::platform` with `SAFETY` comments.
  - Logging audit: run a full session flow with `-vv` and grep the logs for the token, password, cookie, admin token, and private-key header. Must be zero hits (automated test exists from M1; extend it to TLS + admin + get).
  - Header audit: snapshot the headers of every route (receiver, admin, preview, zip) in a test; assert CSP/nosniff/no-referrer/no HSTS.
  - DoS limits: request header size, JSON body limits, max concurrent connections (default 256), slowloris timeout, zip job cap, search query length, session cap per share (default 64). Add any that are missing.
  - Resource cleanup: start/stop 100 shares in a loop and assert no FD/thread/memory growth (FD count via `/dev/fd` on macOS).

### Documentation
- `README.md`: what it is, 30-second quickstart, the three sender modes, receiver instructions, `get`, `--tls`, security model summary, limitations (client isolation, unencrypted HTTP default, no ZIP resume in browsers), troubleshooting link.
- `docs/user-guide/`: `share.md`, `receive-browser.md`, `get.md`, `tls.md` (incl. how to compare fingerprints in Chrome/Safari/Firefox), `troubleshooting.md` (firewall prompt, client isolation, VPN interface, slow Wi-Fi tips, port in use, "receiver sees not found").
- `docs/architecture.md`: condensed from `plan.md`, reflecting what was actually built (incl. ADRs).
- `CHANGELOG.md` (Keep a Changelog format) with v1.0.0.

### Release pipeline
- Version `1.0.0` in the workspace. `alchemydrop --version` → `alchemydrop 1.0.0 (<git short hash>, <build date>, features: gui,tls)` via `build.rs` (`vergen` or manual `git rev-parse`; fall back gracefully without git).
- `.github/workflows/release.yml` on tag `v*`: build `aarch64-apple-darwin` + `x86_64-apple-darwin` → `lipo -create` universal → `strip` → ad-hoc codesign (`codesign -s - --force`) → tar.gz `alchemydrop-<ver>-macos-universal.tar.gz` (binary + README + LICENSE) → `SHA256SUMS` → create a GitHub Release with notes from CHANGELOG. Leave matrix placeholders for Linux/Windows.
- `scripts/install.sh` (POSIX sh, `set -eu`): detect OS/arch → resolve the latest or a `--version` → download the tarball + `SHA256SUMS` from the internal GitHub Releases base URL (configurable via `ALCHEMYDROP_RELEASE_BASE`; **no hard-coded tokens**; support `GITHUB_TOKEN` from the env for private repos) → verify the checksum → install to `${PREFIX:-$HOME/.local/bin}` → remove the quarantine xattr if present → print the PATH hint and `alchemydrop doctor` suggestion. `--uninstall` support. ShellCheck clean.
- `xtask dist --target <triple>` used by CI and locally.

## Tasks (ordered)
1. Triage PROGRESS.md follow-ups; fix the v1.0-tagged ones.
2. `doctor` + tests (mock the firewall command output; the probe flow with a loopback "peer" from a different bound address where possible).
3. Fuzz targets + CI job; `cargo deny`/`audit`/`npm audit` in `xtask ci`.
4. Security self-review + fixes + `docs/security-review-v1.0.md`.
5. DoS limits + resource-cleanup test.
6. Docs set.
7. Version stamping, CHANGELOG, release workflow, `install.sh` (+ ShellCheck in CI).
8. Dry-run release on a test tag (`v1.0.0-rc.1`), install via `install.sh` on a clean macOS user account, run the full manual checklist.
9. Tag `v1.0.0` (ask the user first). Update PROGRESS.md.

## Tests (minimum)
- `doctor`: each check unit-tested with injected system facts; JSON schema snapshot; exit codes.
- Fuzz targets build and run for 10 s in regular CI (smoke); longer runs in the fuzz job.
- Header snapshot test for every route; the logging audit test; the 100-share resource test.
- `install.sh`: run in CI against a locally served fake release (python `-I -m http.server` in a temp dir), with checksum success and tampered-file failure.

## Acceptance criteria
- [ ] `cargo xtask ci` green, including the audits; the fuzz job is green with no open crashes.
- [ ] `docs/security-review-v1.0.md`: every control ✅ with a test reference; no open high/critical findings.
- [ ] Clean macOS account: `curl -fsSL <internal>/install.sh | sh` → `alchemydrop doctor` → share → receive from a phone and a second laptop → `get` → all OK.
- [ ] Release `v1.0.0` exists on internal GitHub Releases with the universal tarball + `SHA256SUMS` + notes.
- [ ] Every row in `docs/compat.md` is filled for v1.0.

## Manual verification (human)
1. Run `doctor --probe` on office Wi-Fi and on a home/hotspot network; confirm the isolation detection message makes sense.
2. Hand the README to a colleague who hasn't seen the project. Can they share a folder in < 2 minutes?

## Non-negotiables
- `doctor` diagnoses only. It never changes firewall settings or network configuration, and never attempts to bypass isolation.
- No secrets or tokens in the release workflow or `install.sh`; use CI secrets/env only.
- Don't tag or publish without explicit user confirmation.

## Phase report format
```
## M7 report
Status / Files / Acceptance checklist / Test summary
Security review summary (controls ✅/❌, findings fixed)
Fuzz: targets, total exec time, crashes found/fixed
Audit results (cargo deny/audit, npm audit)
Release: tag, artifacts, SHA256, install test result
Deviations / Follow-ups (→ v1.1) / Proposed commit message
```
