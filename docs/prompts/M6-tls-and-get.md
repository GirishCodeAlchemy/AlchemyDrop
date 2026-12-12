# Phase M6 — Optional HTTPS (`--tls`) & Receiver CLI (`alchemydrop get`)

> Paste this entire file into a fresh agent session at the repo root.
> Prerequisites: M3 + M4 merged (the manifest, hash, and AdminService exist). Can run in parallel with M5. Platform focus: **macOS** + Linux tests.

---

## Role
You are a network-security and systems engineer. You'll add opt-in TLS with a self-signed device identity and certificate pinning, and build a fast, resumable, verifying download client. Correctness under failure (crashes, drops, changed files) matters more than features.

## Read first (mandatory)
1. `AGENTS.md` (binding; §2.6 never HSTS).
2. `plan.md`: §5 (DeviceIdentity), §7.1 (TLS notes), §7.3, §7.4, §10.1, §10.4 (all), §12.
3. `docs/PROGRESS.md` (M3 manifest/hash contracts, benchmark baseline).

## Objective
1. `alchemydrop share ... --tls` serves the LAN API over **HTTPS only** (TLS 1.3) using a persisted self-signed device identity. The fingerprint is shown in all three sender UIs, and the SPKI pin is embedded in the share URL fragment.
2. `alchemydrop get <url>` downloads a whole share or a sub-path with parallel files + segmented large files, **crash-safe resume**, **SHA-256 verification**, and **SPKI pinning** for HTTPS URLs.
3. `alchemydrop cert show|rotate`.

## Scope
**In:** `core::tls` (feature `tls`), server TLS listener, cookie `Secure` flag in TLS mode, fingerprint in `ServerInfo`/`ShareCreated`/UIs, `crates/client`, `cli get`, `cli cert`, TLS benchmarks, browser compat rows for `--tls`.
**Out:** org-issued certs (decided: none), HTTP→HTTPS redirect listener (not in v1), mTLS.

## Contracts

### Device identity (`core::tls`)
- Stored at `<config_dir>/alchemydrop/identity/{key.pem,cert.pem,meta.json}` (`directories::ProjectDirs`). The directory is `0700` and the files `0600`. On open, refuse to use a key file with group/other permissions (rewrite the perms, and warn).
- First `--tls` use: generate an ECDSA P-256 key (`rcgen`). Self-signed cert: CN=`AlchemyDrop <hostname>`. SANs = all current private LAN IPs + `<hostname>.local` + `localhost` + `127.0.0.1`. Validity 1 year. Random 128-bit serial.
- Startup: if the SAN IP set doesn't cover the selected interface IP, or the cert expires within 30 days → **re-issue with the same key** (the SPKI pin stays stable). `meta.json` records `{created, reissued, spki_sha256, cert_sha256}`.
- `cert show` prints the cert SHA-256 (colon hex, plus the short form `XXXX-XXXX-XXXX-XXXX` = first 8 bytes), the SPKI SHA-256 (base64url), SANs, validity, and the path. `cert rotate` generates a new key + cert after a confirmation prompt (`--yes` to skip) and warns that existing pins and browser exceptions become invalid.
- `fn rustls_server_config(&Identity) -> Arc<rustls::ServerConfig>`: TLS 1.3 only, ALPN `["http/1.1"]`, session tickets enabled (rustls ticketer), `aws-lc-rs` provider. Verify the rustls 0.23+ API.

### Server in TLS mode
- One LAN listener: `tokio-rustls` acceptor in front of the same hyper/axum service. **No plain HTTP on the LAN port** in TLS mode. Handshake timeout 10 s. Failed handshakes are logged at debug (counted, not spammed).
- Session cookie gains `Secure`. `ShareInfo.tls = true`.
- Share URL: `https://<ip>:<port>/s/<id>#k=<token>&fp=<spki_b64url>`. QR encodes the same.
- `ServerInfo.tls_fingerprint = Some(short_form)` and `ServerInfo.tls_fingerprint_full`. Shown in the TUI header, the browser dashboard, and the `--ui` window (M5 components already have the optional field; render it if present). Add the "How receivers verify this" help text (§10.4.3).
- **HSTS:** a response middleware **strips** `Strict-Transport-Security` if anything sets it, plus a test.
- Receiver UI under TLS: the M1 fragment parser ignores `fp`; the unlock page shows a small "Secure connection (self-signed). Fingerprint: XXXX-XXXX-…" note, explaining that the user should compare it with the sender's screen **via the browser's certificate viewer**, since the page can't verify its own certificate.

### Receiver client (`crates/client`) + `cli get`
```
alchemydrop get <URL> [-o <DIR>=.] [--path <VPATH>] [--parallel <N>=8] [--segments <N>=4]
                [--segment-min <SIZE>=64MiB] [--no-verify] [--password]
                [--insecure-accept-any-cert] [--dry-run] [--json]
```
- **URL parsing:** extract the share id, `#k` token, and optional `#fp`. HTTPS without `fp` → error unless `--insecure-accept-any-cert` (prints a loud warning). HTTP → a warning that the transfer is unencrypted (suppress with `--quiet`).
- **TLS pinning:** a custom `rustls::client::danger::ServerCertVerifier` that accepts the end-entity cert **iff** `sha256(SPKI DER) == fp`, ignoring CA chains, names, and validity dates (the pin is the trust anchor). Signature verification of the handshake **must still be performed** (delegate `verify_tls13_signature` to the provider's default algorithms). On mismatch: exit code **5** with "Certificate pin mismatch: possible interception, or the sender rotated its certificate."
- **Session:** `POST /session` with the token (+ password prompt via `rpassword` if a 401 `password_required` comes back) → keep the cookie in the `reqwest` cookie store, or use a bearer header if the server supports it (add `Authorization: Bearer <session>` support server-side for the CLI; same IP binding).
- **Plan:** stream `GET /manifest?path=` (NDJSON) → build the job list incrementally (start downloading before the manifest finishes). Files ≥ `segment_min` are split into `segments` ranges; smaller files are whole-file jobs.
- **Workers:** `parallel` concurrent HTTP/1.1 connections (connection pool sized accordingly). Each job: `GET /file` with `Range` + `If-Range: <etag>`. Write with **positional writes** (`FileExt::write_at` on Unix, `seek_write` on Windows) into a **preallocated** `<name>.alchemydrop-part` (`set_len`). A 1 MiB buffer per worker; no whole-file buffering.
- **Resume state:** `<DIR>/.alchemydrop/<share_id>.json` = `{ version, url_without_secrets, files: { vpath: { size, etag, segments: [ {start, end, done: bool} ] } } }`. Written atomically (write tmp → fsync → rename) at most every 2 s and on clean exit/Ctrl+C. A segment is marked done only after its bytes are written and `fdatasync`'d. Re-running the same command resumes: completed files are skipped (size + etag match), and partial files resume their incomplete segments. If the etag changed (`If-Range` → 200), restart that file from scratch and warn.
- **Finalize:** all segments done → (unless `--no-verify`) compute SHA-256 locally and compare with `GET /hash` (poll `202` until ready, timeout configurable) → rename `.alchemydrop-part` → final name → set mtime from the manifest. On mismatch: delete the part, retry the file once, then fail it.
- **Output:** `indicatif` MultiProgress (overall bar: bytes, MB/s, ETA; plus per-active-file lines, max 8 shown). `--json` emits NDJSON progress events instead (for scripts). Summary at the end: files ok/failed/skipped, bytes, average speed, duration.
- **Safety on the receiving side:** sanitize every vpath before writing. Reject absolute paths, `..`, and components that are illegal on the host OS (Windows reserved names, `:` etc. → replaced with `_` and reported). Never write outside `<DIR>`. Refuse to overwrite existing non-AlchemyDrop files unless `--overwrite`. Never create symlinks.
- **Exit codes:** 0 ok · 1 runtime error · 2 usage · 5 pin mismatch · 6 auth failed · 7 some files failed (partial success).

## Tasks (ordered)
1. `core::tls` identity lifecycle + `cert show|rotate` + tests.
2. Server TLS listener, cookie flag, URL/QR with `fp`, `ServerInfo` fields, HSTS stripping.
3. Render the fingerprint in the TUI, dashboard, and (if merged) `--ui`; the receiver unlock note.
4. Benchmark `--tls` vs HTTP (`xtask bench --tls`); record in `docs/benchmarks.md`.
5. Browser compat matrix for `--tls` (`docs/compat.md`): warning bypass, browse, download, resume, video seek, on all browsers incl. iOS Safari.
6. `crates/client`: URL parsing, pinned verifier, session, manifest streaming, scheduler, positional writer, resume state, verification, finalize.
7. `cli get` UX (progress, JSON mode, exit codes, path sanitization).
8. Tests + `docs/user-guide/get.md` + `docs/user-guide/tls.md`; PROGRESS.md.

## Tests (minimum)
- **Identity:** generated once and reused; re-issue on IP change keeps the SPKI; perms enforced; rotate changes the SPKI; SANs include the selected IP.
- **TLS server:** TLS 1.2 client rejected; HTTP request to the TLS port fails; cookie has `Secure`; no HSTS header (even if a handler tries to add one); session resumption works (second connection reuses the ticket; measure handshake time).
- **Pinning:** correct pin → success; wrong pin → exit 5; missing pin + HTTPS → refused; `--insecure-accept-any-cert` → works with a warning; the verifier still rejects a bad handshake signature (use a test server with a mismatched key if feasible, or unit-test the delegate).
- **Client correctness:** download a fixture tree (nested dirs, unicode names, 0-byte files, a 3 GiB sparse file) → byte-exact (SHA-256) vs the source; hidden/symlink entries absent (server-side policy).
- **Resume under failure:** a fault-injecting proxy (in-test TCP proxy that drops connections at random offsets) + `kill -9` of the client mid-run (spawned subprocess) → rerun completes byte-exact; the state file survives the crash (atomic writes); no `.alchemydrop-part` left after success.
- **Changed source:** modify a file between runs → `If-Range` mismatch → the file restarts and the result matches the new content.
- **Path sanitization:** a malicious manifest from a mock server (`../../evil`, `/abs`, `C:\x`, `CON`, symlink entries) → rejected or sanitized; nothing written outside the output dir.
- **Concurrency:** `--parallel 8 --segments 4` on a lossy link simulation is faster than `--parallel 1 --segments 1` (assert ≥ 1.3× in the proxy-with-latency test, or record the numbers if it's environment-sensitive).

## Acceptance criteria
- [ ] `cargo xtask ci` green.
- [ ] `--tls` share works from Chrome, Safari, Firefox, Edge, and iOS Safari after the warning (browse, download, resume, video seek). Matrix in `docs/compat.md`.
- [ ] `--tls` throughput overhead ≤ 3% vs HTTP on wired 1 GbE (recorded).
- [ ] `alchemydrop get <https-url>` from a second laptop downloads a **5 GB folder** with pinning, survives a Wi-Fi drop and a `kill -9` + rerun, and every file is SHA-256 verified.
- [ ] Wrong pin → exit 5 with a clear message.
- [ ] No HSTS header in any mode (test).

## Manual verification (human)
1. Run `alchemydrop cert show` on the sender, open the HTTPS URL in Chrome, view the certificate, and compare the SHA-256: they match.
2. Run `cert rotate`, then retry an old `get` URL → pin mismatch (expected). Browsers show a fresh warning.

## Non-negotiables
- Never disable TLS signature verification. Pinning replaces chain/name validation only.
- No HSTS. No plain HTTP on the LAN port when `--tls` is active.
- The client never writes outside the output directory and never creates symlinks.
- The private key never leaves the identity directory and never appears in logs or errors.

## Phase report format
```
## M6 report
Status / Files / Acceptance checklist / Test summary
TLS benchmark: HTTP vs HTTPS MB/s, CPU %, handshake time (full vs resumed)
get benchmark: 5 GB folder time, MB/s, resume test results
Compat matrix (TLS) summary
Deviations / Follow-ups / Proposed commit message
```
