# ADR 0004 — TLS identity, SPKI pinning and the receiver client

- Status: accepted (M6)
- Date: 2026-12-19

## Context
M6 adds `share --tls` (self-signed device certificate) and `alchemydrop get` (a receiver that can verify that
certificate without any certificate authority). A few details of the prompt needed a decision or could not be
followed literally.

## Decisions
1. **rustls 0.23.49, not 0.24.** `cargo search` lists 0.24 only as `0.24.0-dev.4`; the newest stable is 0.23.x, which
   is also what `tokio-rustls 0.26.6` and `reqwest 0.13.5` link. The `aws-lc-rs` provider is used everywhere (server
   config, client config, signature verification). Revisit when 0.24 is released.
2. **The pin is the hash of the SPKI, carried in the link fragment (`&fp=`).** The pinned verifier replaces chain,
   host name and validity checks (the key is the trust anchor) but still verifies the handshake signature with the
   provider's algorithms, so a certificate presented with the wrong private key is rejected. A pin mismatch is
   recorded by the verifier and surfaces as exit code 5 rather than a generic connection error.
3. **Re-issue keeps the key.** When the LAN address changes or the certificate has under 30 days left, only the
   certificate is re-issued; the SPKI (and therefore every existing link) stays valid. Only `cert rotate` changes
   the key.
4. **TLS 1.3 only, ALPN `http/1.1`, no plain HTTP on the TLS port.** A plain-HTTP request to the TLS port fails at
   the handshake (no redirect), the handshake has a 10 s timeout and failures are counted, not logged per attempt.
   HSTS is stripped by the shared `harden` middleware in every mode, so a browser can never be pinned to HTTPS for
   an IP address by accident.
5. **Bearer sessions for the CLI.** `POST /session` already returns a session id; the receiver API now also accepts
   `Authorization: Bearer <id>` with the same IP binding and expiry as the cookie. The client avoids a cookie jar,
   and a lost session (sender restart, password change) is handled by logging in again.
6. **Resume state is checkpointed with `fdatasync` every 8 MiB** per segment (and at the end of a segment), and the
   state file is replaced atomically at most every 2 s. After `kill -9` the client therefore loses at most the bytes
   since the last checkpoint. The checkpoint size is a trade-off between that loss and the cost of syncing.
7. **Targeted lint allowances** (no blanket allows in non-test code): `struct_excessive_bools` on `GetOptions`
   (independent flags, like the CLI structs), `too_many_lines` on `process_file` (one file's attempt loop), and
   `unnecessary_wraps` on `spawn_lan` (it can fail in a build without the `tls` feature).

## Consequences
- A receiver that has a link without `fp` cannot verify an HTTPS sender; `get` refuses unless
  `--insecure-accept-any-cert` is passed, and says so loudly.
- Browsers still need a manual exception and a manual fingerprint comparison (a page cannot check its own
  certificate); the dashboard, terminal and window show the short fingerprint and a "how receivers verify this" text.
