# Security review, v1.0

Scope: the whole workspace at the M7 commit (macOS). Method: a line-by-line pass over every row of
[plan.md section 10.1](../plan.md) and every invariant in [AGENTS.md section 2](../AGENTS.md), automated audits that
fail the build when a rule is broken, fuzzing, dependency audits, and a manual review of the diff for the risky
categories (path handling, authentication, request parsing, resource exhaustion, secrets, file system and process
access). The automated security-review skill was **not** run; the manual review below stands in for it.

Reviewer note: this is a self-review by the authors of the code, not an independent penetration test. Items that
need a person, a second machine or a real browser are listed under "Not verified".

Legend: OK = implemented and proven by the named test. Line numbers refer to this commit.

## 1. Threat-model controls (plan 10.1)

| # | Control | Implementation | Test(s) | Status |
|---|---|---|---|---|
| 1 | No data without a session; generic 404 for unknown shares | `server/src/api.rs` (session check), `core/src/auth.rs:206` `validate` | `server/tests/api.rs`: `data_routes_need_a_session`, `wrong_token_and_unknown_share_look_identical`, `info_is_minimal_before_login_and_full_after` | OK |
| 2 | Forwarded or leaked URL: password, expiry, max downloads, revoke, kick | `core/src/share.rs:253` (Argon2id verify), `core/src/admin/mod.rs` (expire, max-downloads, kick) | `api.rs`: `password_flow`; `admin.rs`: `kick_cuts_only_that_receivers_downloads_and_tells_it`, `max_downloads_*`; `core/src/admin/tests.rs` | OK |
| 3 | Token not in logs/history: fragment exchanged once for a cookie, stripped from the address bar | `core/src/auth.rs:444` `set_cookie_value` (HttpOnly, SameSite=Strict, Secure with TLS); web `receiver` bundle removes the fragment with `history.replaceState` | `api.rs`: `session_cookie_attributes`; `tls.rs`: `serves_https_with_secure_cookie_and_never_hsts`; Vitest for the fragment | OK |
| 4 | Passive sniffing on plain HTTP | Not preventable on HTTP; the tool says so (banner, dashboard, README, `docs/user-guide`); `--tls` encrypts (`core/src/tls.rs:240`, TLS 1.3 only) | `tls.rs`: `tls12_clients_are_rejected`, `plain_http_on_the_tls_port_gets_no_answer` | OK (documented residual risk) |
| 5 | Session hijack via sniffed cookie | Session bound to the client IP: `core/src/auth.rs:214`; kick and expiry | `api.rs`: `a_cookie_from_another_ip_is_useless` | OK (HTTP: mitigated, not removed) |
| 6 | Active MITM | `--tls`: `get` pins the SPKI (`client/src/pin.rs:76`, constant-time compare); browsers rely on the fingerprint check | `cli/tests/get.rs`: `pinning_exit_codes`, `share_tls_serves_https_and_get_pins_it_end_to_end`; `client/src/pin.rs` unit tests | OK |
| 7 | Brute force | `governor` 5/min/IP: `core/src/auth.rs:326-342`; Argon2id; constant-time admin token compare `auth.rs:389` | `api.rs`: `sixth_login_attempt_in_a_minute_is_rate_limited` | OK |
| 8 | Path traversal / hidden / symlink | `core/src/vfs/mod.rs:287` `resolve`, `:207` `is_shareable`; one predicate for listing, search, ZIP, manifest and serving | `core/tests/vfs.rs`: `traversal_corpus_is_always_not_found`, `hidden_symlink_and_special_entries_are_unreachable`, `open_for_read_detects_a_swapped_file`; `api.rs`: `traversal_attempts_over_http_are_404`, `listing_hides_hidden_and_symlinked_entries`; `files.rs`: `hidden_symlinked_and_directory_targets_are_404`; `core/tests/index.rs`; `transfers.rs`: `manifest_is_ndjson_sorted_and_policy_clean`; fuzz targets `vfs_resolve`, `zip_plan_names` | OK |
| 9 | XSS via shared HTML/SVG | HTML/SVG never served as renderable types; previews sandboxed (`server/src/receiver.rs:573-588`); CSP on every response (`router.rs:99-145`); `nosniff` | `files.rs`: `html_and_svg_are_never_served_as_renderable_types`; `headers.rs`: `previews_and_downloads_cannot_run_script`, `every_receiver_route_is_hardened_and_its_headers_are_snapshotted` | OK |
| 10 | Admin CSRF / DNS rebinding | Loopback bind (`server/src/listen.rs:109-125`), admin token, `Host` and `Origin` checks (`admin_api.rs:200-213`), SameSite=Strict cookie scoped to `/admin` (`auth.rs:433`); receiver `Host` allow-list (`guards.rs:17-35`) | `admin.rs`: `csrf_and_host_guards`, `admin_api_needs_the_cookie_and_the_token_exchange_issues_a_strict_one`, `the_admin_listener_is_loopback_only`; `http.rs`: `unexpected_hosts_are_misdirected`, `admin_listener_refuses_non_loopback`; `cli/tests/source_audit.rs`: `the_admin_listener_refuses_non_loopback_addresses_in_code` | OK |
| 11 | Tauri webview compromise | Capability allow-list = our own commands + event listen (`gui/capabilities/main.json`); no fs/shell/http plugins, no devtools; page loads nothing remote; typed commands validated in Rust | `gui/tests/audit.rs`: `capability_allow_list_is_exactly_the_expected_set`, `plugins_are_used_from_rust_only`, `every_command_is_registered_declared_and_nothing_else`, `tauri_config_is_locked_down`, `dependencies_contain_no_fs_shell_http_or_devtools`, `page_loads_nothing_remote`; `xtask` `check_gui_dependencies` | OK (no real window was run, see below) |
| 12 | Exposure beyond LAN | Receiver binds one private address; non-private peers get 403 (`guards.rs:21-26`); no UPnP/NAT-PMP; nothing in the product talks to the internet | `http.rs`: `public_peers_are_refused`; `source_audit.rs`: `nothing_in_the_product_talks_to_the_internet` | OK |

## 2. Invariants (AGENTS.md section 2)

| # | Invariant | Where | Proof | Status |
|---|---|---|---|---|
| 1 | Never load a served file into memory | `clippy.toml` `disallowed-methods`; streaming in `core/src/transfer.rs`, `zip_stream.rs` | `source_audit.rs`: `the_served_file_read_bans_are_in_clippy_toml`, `the_read_ban_is_bypassed_only_where_justified`; `server/tests/memory.rs`: `streaming_a_huge_file_does_not_grow_memory` | OK |
| 2 | Every path goes through `vfs::resolve` | `core/src/vfs/mod.rs:287`; the file system is touched by path only in an allow-listed set of modules | `source_audit.rs`: `only_the_allowed_modules_touch_the_file_system_by_path`, `every_fs_exception_is_still_needed` | OK |
| 3 | Hidden + symlinks excluded everywhere, no override | `is_shareable` (`vfs/mod.rs:207`); there is no flag | see control 8 | OK |
| 4 | LAN listener on one private IP; admin on loopback with a startup assertion | `listen.rs:109-125` | `http.rs`, `admin.rs`, `source_audit.rs` (control 10) | OK |
| 5 | Secrets never in logs (`Redacted<T>`) | `core/src/redact.rs`; no secret is formatted into a log line; request logs omit query strings (`router.rs:99`) | `core/src/redact.rs` test `debug_and_display_hide_the_secret`; `server/tests/logging.rs`; `cli/tests/logging.rs`: `a_full_tls_password_admin_and_get_session_leaks_no_secret_into_any_log` (see section 3) | OK |
| 6 | Never emit HSTS | `router.rs:117-123` strips it from every response | `http.rs`: `no_hsts_header_on_any_response`; `tls.rs`; header snapshots | OK |
| 7 | Front-ends only use `AdminService` | `core/src/admin/`; the window and dashboard call it | `gui/tests/ops.rs`, `server/tests/admin.rs`, `core/src/admin/tests.rs` | OK |
| 8 | Receiver UI works in a non-secure context | web lint rule bans the secure-context APIs | `npm run lint` in `cargo xtask ci`; Playwright suite (not in the gate) | OK |
| 9 | No network beyond the LAN | no telemetry, update check or UPnP crate in the tree | `source_audit.rs`: `nothing_in_the_product_talks_to_the_internet`; `cargo deny` bans/sources | OK |

Rust rules (AGENTS.md section 5): `unsafe` only in `core::platform` with `SAFETY` comments (two `libc` read-ahead
hints, `core/src/platform/unix.rs:76-84`), every other crate has `#![forbid(unsafe_code)]`; no `unwrap`/`expect`
in non-test code without a justification. Both are enforced by `source_audit.rs`:
`unsafe_code_lives_only_in_core_platform_with_safety_comments` and `no_unwrap_and_no_unexplained_expect_in_non_test_code`.

## 3. Specific audits requested for M7

**Grep/source audit.** `cli/tests/source_audit.rs` scans every product source file (not tests; `build.rs` scripts get no file-system exception) and fails on: path-based file-system access outside `core::vfs`,
`core::tls`, `core::platform`, `core::config`, the `client` writer and a short, justified list of others (each entry
must still be needed); a banned whole-file read without a justification; `unwrap`/unexplained `expect`; `unsafe`
outside `core::platform`; a non-loopback admin bind; and any UPnP/IGD/telemetry/update-check code or dependency.

**Logging audit.** `cli/tests/logging.rs` runs real processes at `-vvv` (the most verbose level): an HTTPS share
with a password and the admin dashboard API, driven by a receiver and by `alchemydrop get`. It then searches the
captured stdout/stderr for the share token, password, session ids, admin token and cookie, the fingerprint fragment
and private-key material: zero hits. `server/tests/logging.rs` does the same in process.

**Header audit.** `server/tests/headers.rs` and `admin.rs` (`every_admin_route_is_hardened_and_its_headers_are_snapshotted`)
snapshot the security headers of every receiver route (page, assets, info, login, list, search, file, preview, ZIP,
manifest, hash, events, errors) and every admin route (`server/tests/snapshots/`), and assert CSP, `nosniff`,
`no-referrer`, no HSTS, `no-store` on APIs.

**DoS limits** (all in `server/tests/limits.rs` unless noted):

| Limit | Default | Where | Test |
|---|---|---|---|
| Request head size | 16 KiB -> 431 | `router.rs:23,104` | `oversized_request_heads_are_refused_with_431_and_the_security_headers` |
| Header fields | 64 | `listen.rs:143,364` | enforced by the HTTP parser; no dedicated test |
| JSON bodies | 16 KiB receiver / 64 KiB admin / 2 MiB ZIP selection -> 413, 10 s body timeout -> 408 | `api.rs:15-45`, `receiver.rs:33`, `admin_api.rs:43`, `transfers.rs:37` | `oversized_bodies_are_refused_before_they_are_parsed`; `http.rs`: `oversized_json_bodies_are_rejected` |
| Concurrent connections | 256 (`ALCHEMYDROP_MAX_CONNECTIONS`) | `listen.rs:141` | `the_connection_cap_closes_the_extra_connection_and_recovers` |
| Slowloris (headers) | 10 s | `listen.rs:139` | `a_client_that_never_finishes_its_headers_is_cut_off` |
| Stalled TLS handshake | timeout, counted | `listen.rs` | `tls.rs`: `stalled_handshakes_time_out_and_are_counted` |
| Stalled reader | slot released | `transfer.rs` | `files.rs`: `a_client_that_stops_reading_releases_its_slot` |
| Concurrent transfers | cap -> 503 | `transfer.rs` | `files.rs`: `transfer_cap_returns_503_and_recovers` |
| Search query | 128 characters | `core/src/vfs/index.rs:36` `MAX_QUERY_LEN`, `receiver.rs:373` | `long_search_queries_are_rejected` |
| ZIP selection | 10 000 paths, 8 jobs per session | `zip_stream.rs:40,44` | `transfers.rs`: `zip_request_validation_and_scoping`; `zip_stream.rs` unit tests |
| Sessions per share | 64 -> 503 | `auth.rs:29,159` | `a_share_accepts_at_most_64_sessions` |
| Login attempts | 5 / minute / IP | `auth.rs:326` | `api.rs`: `sixth_login_attempt_in_a_minute_is_rate_limited` |

**Resource cleanup.** `server/tests/cleanup.rs`: `a_hundred_shares_start_and_stop_without_leaking` starts and stops
100 shares (with a receiver and a download each) and compares open file descriptors (read from `/dev/fd` on macOS,
`/proc/self/fd` on Linux), thread count and RSS before and after: no growth.

## 4. Findings and resolutions

| # | Severity | Finding | Resolution |
|---|---|---|---|
| F1 | Medium | A client could announce a large body (or trickle one) and the server waited for all of it (slowloris on the body); found by the new limits test | `api::read_body`: `Content-Length` precheck (413) and a 10 s body timeout (408); all body readers use it |
| F2 | Medium | No cap on sessions per share: anyone with the link could mint unlimited sessions (memory) | `MAX_SESSIONS_PER_SHARE = 64`, 503 with a "busy" body; test added |
| F3 | Low | The CSP was added to HTML responses only | `router::harden` now sets a restrictive `API_CSP` on every response that has none (previews keep their own, stricter, sandbox policy); header snapshots |
| F4 | Low | First run of `--tls` printed a spurious "permissions too open" warning because the identity directory was created with the default mode | directory is created with mode 0700 (`core/src/tls.rs`), test asserts 0700/0600 |
| F5 | Low | `share --hash` was an accepted but ignored stub | implemented: `hash::spawn_precompute` via `AdminService`, tested in `core/src/admin/tests.rs` |
| F6 | Low | `sanitize_zip_name` could keep a leading dot when dots and blanks were interleaved (found by the `zip_plan_names` fuzz target) | trims dots and blanks together; regression test `sanitize_zip_name_never_keeps_a_leading_dot`; the crashing input is kept as a fuzz seed |
| F7 | Info | Session ids are visible to the admin API (needed to kick a receiver) | accepted: loopback only, behind the admin token, never logged |
| F8 | Info | `--bind 0.0.0.0` / any address is allowed when the user passes it explicitly | accepted: by design (AGENTS.md 2.4); the peer filter still refuses public clients |

No open high or critical findings.

## 5. Fuzzing

Targets (`fuzz/fuzz_targets/`, harness helpers in `fuzz/src/lib.rs`, seeds in `fuzz/corpus-seeds/`):

| Target | What it asserts |
|---|---|
| `vfs_resolve` | no panic; a resolved target is inside the share root and is neither a dotfile nor the fixture's symlink |
| `range_header` | no panic; any accepted partial range lies inside the file (`start <= end < len`) |
| `zip_plan_names` | `sanitize_zip_name` output is a safe `*.zip` name; planned entries are relative, unique, free of `.`/`..`, hidden and symlinked files |
| `manifest_line_parse` | the client parser never panics on hostile NDJSON |
| `url_fragment_parse` | the client's link parser never panics |

Runs in this phase (macOS arm64, nightly, libFuzzer with ASan): 5 targets x 45-60 s, then `zip_plan_names` for a further
180 s after the fix, with no crash left: about 2.4 million executions for `vfs_resolve`, `range_header`,
`manifest_line_parse` and `url_fragment_parse` combined (0.4-0.8 million each in 60 s) and 1.2 million for `zip_plan_names` in 180 s.
Findings: two crashes in `zip_plan_names`. The first was a real defect (F6, fixed). The second was an over-strict
assertion in the harness (the extension check was case sensitive while `x.ZIP` is deliberately kept); the harness was
corrected and the input kept as a seed. CI (`.github/workflows/ci.yml`, job `fuzz`): 10 s smoke per target on every
push, 5 minutes per target on pull requests to `main`, corpus cached. The CI job has **not run yet** (the repository
has not been pushed).

## 6. Dependency audit

| Tool | Result |
|---|---|
| `cargo deny check` (`deny.toml`: advisories deny incl. yanked/unsound, license allow-list, bans, sources = crates.io only) | advisories ok, bans ok, licenses ok, sources ok. `multiple-versions` is a warning except for TLS/crypto/HTTP crates, which are denied |
| `cargo audit` (1663 advisories, 716 crates) | 0 vulnerabilities, 3 warnings: `zbus_names` (RUSTSEC-2026-0371), `zvariant` (RUSTSEC-2026-0370), `zvariant_derive` (RUSTSEC-2026-0372), all "unmaintained", all reached only through Tauri's Linux (`ashpd`/`zbus`) dependencies, not compiled on macOS, not a direct dependency. Accepted; revisit when Tauri moves off them |
| `npm audit --omit=dev --audit-level=high` | 0 vulnerabilities |

`cargo xtask ci` runs all three, so a new advisory or license fails the gate. `cargo audit` and `cargo deny` fetch the
advisory database from GitHub, so that step needs network access to it (CI has it; a locked-down laptop may not).

## 7. Not verified (needs a person or a second machine)

* Behaviour of a real Chrome, Safari, Firefox, iOS Safari and Android browser with HTTP and with the self-signed
  certificate (`docs/compat.md` browser rows are still unticked), including whether `SameSite=Strict` + IP binding
  keeps the session on every browser.
* The native window: nothing opened a Tauri window; capability enforcement at runtime is covered by static audits only.
* `doctor --probe` was exercised in tests with a loopback "peer" and on this machine; it has not run on an isolated
  corporate Wi-Fi or a hotspot, so the wording of the isolation hint is untested on real networks.
* A third-party penetration test, endpoint-security (EDR) behaviour with the ad-hoc signed binary, and Gatekeeper
  behaviour of a browser-downloaded archive.
* The release workflow and `install.sh` against a real GitHub Enterprise instance (the installer is tested against a
  local fake release only).
