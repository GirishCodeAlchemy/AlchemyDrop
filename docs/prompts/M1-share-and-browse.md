# Phase M1 — Share & Browse (Share model, VFS sandbox, Auth, File Streaming + Range)

> Paste this entire file into a fresh agent session at the repo root.
> Prerequisites: M0 merged; `cargo xtask ci` green. Platform focus: **macOS** (Linux must compile and pass tests; Windows-specific code behind `cfg` stubs).

---

## Role
You are a security-minded Rust backend engineer. This phase builds the **security core** of the product: what can be seen, who can see it, and how bytes leave the disk. Treat every input as hostile.

## Read first (mandatory)
1. `AGENTS.md` (binding).
2. `plan.md`: §5, §6.1, §7.1, §7.4, §10.1–§10.3, §11.
3. `docs/PROGRESS.md` (M0 notes and deviations).

Restate the security invariants you'll enforce before you write code.

## Objective
`alchemydrop share <paths>` creates a real share. A receiver who opens the printed URL (token in the fragment) gets a session and can list directories and download any shareable file with full HTTP Range support. Hidden files and symlinks are invisible and unreachable. A minimal receiver page (flat listing + download links) proves the flow end to end. The real explorer comes in M2.

## Scope
**In:** `core::{share, vfs, auth, transfer, events(basic)}`, `server` receiver routes (`session`, `info`, `list`, `stat`, `file`), Host/peer guards, DTOs + generated TS types, terminal URL + QR, minimal receiver page, browser compatibility spike (`docs/compat.md`).
**Out:** search/preview (M2), ZIP/SSE/metering/custom reader (M3), password/expiry/kick/stop UI (M4; but the data model fields exist now), TLS (M6).

## Contracts

### Core types (`crates/core`)
```rust
pub struct ShareId(String);          // 8 chars, [A-Za-z0-9], from OsRng
pub struct SessionId(String);        // 22 chars base64url (128-bit)
pub struct ShareToken(Redacted<String>); // 22 chars base64url (128-bit); only its SHA-256 is stored

pub struct ShareOptions { password: Option<Redacted<String>>, expires_in: Option<Duration>, max_downloads: Option<u32> }

pub struct ShareRegistry { /* Arc<RwLock<HashMap<ShareId, Arc<Share>>>> */ }
impl ShareRegistry {
    pub fn create(&self, paths: &[PathBuf], opts: ShareOptions) -> Result<(Arc<Share>, ShareToken), ShareError>;
    pub fn get(&self, id: &ShareId) -> Option<Arc<Share>>;      // None if expired or cancelled
    pub fn remove(&self, id: &ShareId) -> bool;                 // cancels its CancellationToken
}
```
- Root aliases: the basename of each path. On collision, append ` (2)`, ` (3)`, and so on. Roots that are hidden, symlinks, special files, or non-existent → `ShareError` with a precise, user-facing message.
- Password hashing (argon2id) and expiry checks are implemented and unit-tested here, even though the UI comes in M4. The CLI already accepts `--password` (prompt with `rpassword`, never echo) and `--expire 30m|2h|1d`.

### VFS (`core::vfs`), the only path into the filesystem
```rust
pub struct VPath(String);   // normalized "Alias/sub/file.ext"; "" = virtual root (lists aliases)
pub fn resolve(share: &Share, raw: &str) -> Result<Resolved, VfsError>;   // plan §10.2, every step
pub fn is_shareable(meta: &std::fs::Metadata, name: &OsStr) -> bool;       // plan §10.3, single predicate
pub fn list(share: &Share, dir: &VPath, page: PageRequest) -> Result<Page<Entry>, VfsError>;
pub fn stat(share: &Share, path: &VPath) -> Result<Entry, VfsError>;
pub fn open_for_read(resolved: &Resolved) -> Result<(std::fs::File, FileMeta), VfsError>; // O_NOFOLLOW + (dev,inode) recheck
```
- `PageRequest { cursor: Option<String>, limit: u16 (default 500, max 1000), sort: Name|Size|Modified, order: Asc|Desc, dirs_first: bool (default true) }`. The cursor is opaque (base64 of offset + listing fingerprint). Listing a directory with 100k entries must stream-sort without holding `Metadata` for unrelated directories.
- Names are sorted case-insensitively with natural ordering (`file2` < `file10`).
- `Entry { name, vpath, kind: File|Dir, size: Option<u64>, modified: Option<i64 unix ms>, mime: Option<String>, child_count: Option<u32> }`. Directory sizes are **not** computed in M1 (`None`).
- macOS: hidden = name starts with `.`, OR `st_flags & UF_HIDDEN`, OR in the junk list. Linux: name starts with `.` or in the junk list. Windows: `cfg` stub with `todo!`-free conservative behaviour (dotfiles only) plus `// M9` markers.
- Platform-specific code lives in `core::platform::{macos,linux,windows}`, the only place `unsafe` is permitted.

### Auth (`core::auth`)
- Token check: `sha256(token)` compared in constant time (`subtle`) with `share.token_hash`.
- Sessions: in-memory store keyed by `SessionId`. Fields per plan §5. Idle TTL 12 h; dropped on share removal.
- Cookie: `ad_sid_<share_id>=<SessionId>; HttpOnly; SameSite=Strict; Path=/; Max-Age=43200` (+`Secure` only when TLS, which is wired in M6).
- Session bound to client IP: a request from a different IP → treated as no session (mitigation for the sniffed-cookie risk in HTTP mode).
- Rate limit (`governor`) on `/session`: 5/min/IP, burst 5 → 429 + `Retry-After`.

### Receiver API (exact routes and DTOs; generate TS types)
| Route | Request | Response |
|---|---|---|
| `POST /api/s/:id/session` | `{ "token": string, "password"?: string }` | `204` + Set-Cookie · `401 password_required` · `401 invalid_password` · `404` · `429` |
| `GET /api/s/:id/info` | – | `ShareInfo { share_id, host_name, roots: [{alias, kind}], expires_at?: ms, password_required: bool, tls: bool, version }` |
| `GET /api/s/:id/list?path=&cursor=&limit=&sort=&order=` | – | `ListResponse { path, entries: Entry[], next_cursor?: string, total: u32 }` |
| `GET /api/s/:id/stat?path=` | – | `Entry` |
| `GET\|HEAD /api/s/:id/file?path=&dl=1` | `Range`, `If-Range`, `If-None-Match`, `If-Modified-Since` | `200` / `206` / `304` / `416` streamed |

Before a session exists, `info` returns only `{password_required, host_name, version}`; everything else returns 404.

### File streaming (`core::transfer` + server handler)
- M1 may use `tower_http::services::ServeFile` **only if** it allows: (a) a pre-opened, already-verified file handle or path (no second, unsandboxed resolution), (b) a configurable chunk size, (c) correct single-range semantics. If it can't meet (a), implement the custom streamer now: a dedicated blocking reader → bounded `mpsc` (cap 4) of `Bytes` (1 MiB) → `axum::body::Body::from_stream`. Document the choice in PROGRESS.md.
- Range: parse `bytes=a-b`, `bytes=a-`, `bytes=-n`. Multi-range → ignore and send 200. Unsatisfiable → `416` with `Content-Range: bytes */len`.
- ETag `"<len hex>-<mtime_ns hex>-<inode hex>"` (strong). `If-Range` mismatch → full 200. `Last-Modified` from mtime.
- Headers: `Accept-Ranges: bytes`, `Content-Length`, `Content-Type` (`mime_guess`; `text/html`, `image/svg+xml`, and `application/xhtml+xml` are **forced to `application/octet-stream`**), `Content-Disposition: attachment; filename="<ascii fallback>"; filename*=UTF-8''<pct-encoded>` when `dl=1`, `Cache-Control: no-store`.
- Cancellation: the stream ends promptly when `share.cancel` fires or the client disconnects (reader task exits; no leaked threads).
- Global transfer cap (`max_transfers`, default 32) via `Semaphore`; exhaustion → `503 busy` + `Retry-After: 2`.

### Guards (middleware on the LAN router)
- **Peer guard:** remote IP must be RFC 1918, link-local, loopback, or IPv6 ULA/link-local; otherwise drop with 403 (logged at `warn`, without the path).
- **Host guard:** `Host` must equal `<bound-ip>:<port>`, `<hostname>.local:<port>`, or `localhost:<port>`; otherwise 421 (DNS-rebinding defense).
- **Body limits:** 16 KiB on JSON endpoints.
- **Timeouts:** request header read 10 s; idle body stall 60 s.

### Terminal output (`cli`)
Print exactly the block from plan §9.2 (receivers section empty for now): host, interface, URL `http://<ip>:<port>/s/<id>#k=<token>`, mode line, expiry/password lines, the "Hidden files & symlinks excluded" line, and a Unicode QR (`qrcode`, dense half-block rendering, quiet zone 2).

### Minimal receiver page (`web/src/receiver`)
On load: read `#k=` from `location.hash` → `POST /session` → `history.replaceState` to strip the fragment → if `401 password_required`, show a password form → show a flat, navigable listing (click folder to enter, ".." to go up) with download links (`/api/s/:id/file?path=...&dl=1`). Use the generated TS types. No styling effort; M2 replaces it.

## Tasks (ordered)
1. `core::platform` metadata helpers (hidden flags, inode/dev, O_NOFOLLOW open) for macOS + Linux; Windows stubs.
2. `core::vfs::is_shareable` + `resolve` + exhaustive unit/property tests. **Write the tests first.**
3. `core::share` registry + options + alias rules.
4. `core::auth`: tokens, constant-time compare, sessions, IP binding, argon2, governor.
5. `core::transfer`: range parser (property-tested), ETag, streamer, semaphore.
6. `server`: DTOs (`ts-rs`), routes, guards, error mapping per AGENTS.md §7.
7. `cli share`: path validation, password prompt, expiry parsing, URL + QR output.
8. Minimal receiver page.
9. `cargo fuzz` targets scaffolded for `resolve` and the range parser (`fuzz/`; run 60 s each locally; CI runs them in M7).
10. Browser compat spike: fill in `docs/compat.md` (template below).
11. Update PROGRESS.md.

## Tests (minimum)
- **Traversal corpus** (≥ 40 payloads), all → `not_found`: `../`, `..%2f`, `%2e%2e/`, `....//`, `..\\`, `%5c`, `/etc/passwd`, `C:\\Windows`, `\\\\server\\share`, `file:stream`, NUL bytes, overlong UTF-8, `Alias/../../x`, unicode dot look-alikes, very long paths (> 4096), and so on.
- **Policy fixture** (built in a temp dir by the test): `.env`, `.git/config`, `.hidden_dir/file`, a `chflags hidden` file (macOS), a `.DS_Store`, a symlink to a file inside the root, a symlink to a dir inside the root, a symlink to `/etc`, a dangling symlink, a FIFO, and a symlinked share root. Assert that none appear in `list` and that all → 404 on `file`/`stat`.
- **TOCTOU:** replace a file with a symlink between resolve and open → the open fails (inode check).
- **Range:** 200 full; 206 for `a-b`, `a-`, `-n`; 416; multi-range → 200; `If-Range` match → 206, mismatch → 200; HEAD has no body and the correct Content-Length; byte-exact comparison against the source for random ranges on a 64 MiB file.
- **Auth:** no cookie → 404; wrong token → 404; correct token → 204 + cookie; password required/invalid flows; cookie from a different IP → 404 (simulate via a `ConnectInfo` override); 6th attempt within a minute → 429.
- **Guards:** public-IP peer → 403; bad Host → 421; JSON body > 16 KiB → 413.
- **Memory smoke:** stream a 2 GiB sparse file; assert the process RSS increase is < 32 MiB (use `memory-stats` or platform API; mark `#[ignore]` if CI is too slow, but run it locally and record the result).
- **Cancellation:** removing a share mid-download ends the response within 1 s.
- **Header hygiene:** HTML/SVG files served as `application/octet-stream`; no HSTS anywhere.

## Acceptance criteria
- [ ] `cargo xtask ci` green (macOS + Linux CI).
- [ ] From a second laptop: open the URL, browse, and download a **10 GB** file. Kill Wi-Fi mid-download, restore it, and resume from Chrome's download manager. `shasum -a 256` matches the source.
- [ ] The phone (iOS Safari) can browse and download a file.
- [ ] Policy fixture and traversal corpus: 100% pass.
- [ ] Sender RSS stays < 60 MB while 4 clients download large files concurrently (record in PROGRESS.md).
- [ ] `docs/compat.md` filled for Chrome, Safari, Firefox, Edge (macOS), iOS Safari, Android Chrome (if available).

## Manual verification (human)
1. Share a folder containing `.git`, `.env`, and a symlink. Confirm none are visible from the receiver.
2. Paste the URL without the `#k=` fragment → generic "not found" page.
3. Forward the URL to another device after the first one connected → the second device also works (token-based), unless a password is set.

## `docs/compat.md` template
```
| Browser / OS | Opens URL | Session OK | Browse | Download | Resume after drop | Video seek (Range) | Notes |
|---|---|---|---|---|---|---|---|
```

## Non-negotiables
- No filesystem access outside `core::vfs` (grep-able: no `std::fs::`/`tokio::fs::` in `server` except via `vfs`).
- No secret in logs. Add a test that captures `tracing` output during a session flow and asserts the token/password/cookie don't appear.
- 404, never 403, for "exists but forbidden" inside a share.

## Phase report format
```
## M1 report
Status / Files / Acceptance checklist / Test summary (incl. traversal + policy counts)
Streamer choice: ServeFile-wrapped | custom (why)
Memory: RSS idle / 4 concurrent downloads
Compat matrix summary
Deviations / Follow-ups / Proposed commit message
```
