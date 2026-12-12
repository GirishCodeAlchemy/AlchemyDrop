# Phase M4 — AdminService, Terminal UI & Browser Dashboard

> Paste this entire file into a fresh agent session at the repo root.
> Prerequisites: M1 + M3 merged (M2 recommended). Platform focus: **macOS**.

---

## Role
You are a senior engineer designing the **control plane**: one clean API that three different front-ends (terminal, browser dashboard, and the native window in M5) use to run shares. You care about API ergonomics, concurrency correctness, and immediate, reliable "stop".

## Read first (mandatory)
1. `AGENTS.md` (binding; §2.7: front-ends only talk to `AdminService`).
2. `plan.md`: §6.2, §9 (all), §10.1, §10.5.
3. `docs/PROGRESS.md` (M3 event model).

## Objective
1. Implement `core::admin::AdminService`, the single control API.
2. Complete the share controls: **password, expiry, max downloads, kick session, stop share (instant), access log**.
3. **Terminal UI** (ratatui) as the default `share` experience.
4. **Browser dashboard** (`--browser`) on loopback: the admin API + React admin app.
5. **Keep-awake** while transfers are active (all modes).

## Scope
**In:** `core::admin`, `core::power`, admin HTTP router (`/admin/api/*`), admin auth, `web/src/admin` + shared admin components in `web/src/shared/admin`, `cli` TUI, access log, receiver-side handling of stop/expiry/kick (UI messages).
**Out:** the Tauri window (M5, which reuses the components and `AdminService`), TLS fingerprint display (M6 adds the field; leave it `Option` now).

## Contracts

### `AdminService` (`crates/core/src/admin.rs`)
```rust
#[derive(Clone)]
pub struct AdminService { /* Arc<Inner>: ShareRegistry, SessionStore, TransferTable, EventBus, ServerInfo, AccessLog, PowerGuard */ }

impl AdminService {
    pub fn server_info(&self) -> ServerInfo;                                   // host, iface, ip, port, mode(http|https), tls_fingerprint: Option<String>, version
    pub async fn create_share(&self, req: CreateShareRequest) -> Result<ShareCreated, AdminError>;
    pub async fn update_share(&self, id: &ShareId, patch: ShareSettingsPatch) -> Result<ShareStatus, AdminError>;
    pub async fn stop_share(&self, id: &ShareId, reason: StopReason) -> Result<(), AdminError>;
    pub async fn stop_all(&self, reason: StopReason);
    pub async fn kick_session(&self, sid: &SessionId) -> Result<(), AdminError>;
    pub fn list_shares(&self) -> Vec<ShareSummary>;
    pub fn share_status(&self, id: &ShareId) -> Result<ShareStatus, AdminError>;
    pub fn subscribe(&self) -> tokio::sync::broadcast::Receiver<AdminEvent>;
    pub fn access_log(&self, id: &ShareId, limit: usize) -> Result<Vec<AccessLogEntry>, AdminError>;
}

pub struct CreateShareRequest { paths: Vec<PathBuf>, password: Option<Redacted<String>>, expires_in: Option<Duration>, max_downloads: Option<u32>, label: Option<String> }
pub struct ShareCreated  { id, url: Redacted<String> /* full URL incl. #k= */, qr_svg: String, roots: Vec<RootSummary>, expires_at: Option<i64> }
pub struct ShareSettingsPatch { password: Option<Option<Redacted<String>>>, expires_in: Option<Option<Duration>>, max_downloads: Option<Option<u32>> }
pub enum StopReason { User, Expired, MaxDownloadsReached, Shutdown }
pub struct ShareStatus { summary: ShareSummary, sessions: Vec<SessionInfo>, transfers: Vec<TransferInfo>, totals: Totals }
pub enum AdminEvent { ShareCreated{..}, ShareUpdated{..}, ShareStopped{id, reason}, SessionOpened{..}, SessionClosed{..},
                      TransferStarted{..}, TransferProgress{..}, TransferFinished{..}, Warning{..}, AggregateRate{ bps } }
```
- Every type the admin API exposes derives `Serialize` + `ts_rs::TS` (exported to `web/src/shared/api/generated`). `Redacted` serializes the real value **only** through the explicit admin DTO conversion; `Debug`/`Display` always show `***`.
- `AdminError` is a `thiserror` enum mapped to HTTP codes: `NotFound`(404), `InvalidPath`(400), `HiddenOrSymlinkRoot`(400), `Conflict`(409), `Internal`(500).
- **Stop semantics:** `stop_share` → cancel the token → all in-flight streams for that share end **within 1 s** → sessions dropped → share removed from the registry → `ShareStopped` emitted → receivers' SSE gets `share_stopped`. Afterwards the old URL returns 404.
- **Expiry:** a single scheduler task (`tokio::time::sleep_until` on the nearest deadline, rescheduled on changes) calls `stop_share(Expired)`. In-flight downloads are cut at expiry (documented behaviour).
- **Max downloads:** counts **completed** file downloads + completed ZIPs per share (not ranges/partials). When reached → stop new downloads (403-equivalent 404 for new transfers), let in-flight ones finish, then `stop_share(MaxDownloadsReached)`.
- **Password change** applies to new sessions only. Existing sessions keep working. Toggle "Sign out existing receivers" → drop all sessions.
- **Kick:** drops the session and cancels that session's transfers (per-session child `CancellationToken`).
- **AggregateRate** is emitted at 1 Hz (sum of active transfer rates) for the TUI header and tray (M5).

### Access log (`core::admin::access_log`)
- An in-memory ring buffer per share (10,000 entries): `{ ts, ip, user_agent_short, action: SessionOpened|PasswordFailed|List|Download|ZipDownload|Preview|Kicked, vpath?: String, bytes?: u64, outcome }`.
- `share --access-log <file>` appends JSONL (one line per entry, flushed per line, opened with `0600`). Tokens, cookies, and passwords are never logged.

### Power (`core::power`)
- `PowerGuard`: when active transfers go from 0 to ≥ 1, acquire keep-awake (`keepawake` crate: prevent idle sleep, allow display sleep); when it drops back to 0, release after a 30 s grace period. Log at debug. Failure to acquire is a warning, not an error.

### Admin HTTP API (loopback only)
- Bound to `127.0.0.1:<admin_port>` (M0 assertion stays).
- **Admin token:** 128-bit, generated per process. The dashboard URL is `http://127.0.0.1:47801/admin#t=<token>`; the page exchanges it via `POST /admin/api/session` → `ad_admin` cookie (`HttpOnly; SameSite=Strict; Path=/admin`). All other admin routes require the cookie.
- CSRF: require `Origin` == `http://127.0.0.1:<admin_port>` on non-GET requests, plus a custom header `X-AlchemyDrop-Admin: 1`. Host guard: `127.0.0.1:<port>` or `localhost:<port>`.
- Routes:

| Method | Path | Maps to |
|---|---|---|
| POST | `/admin/api/session` | token → cookie |
| GET | `/admin/api/info` | `server_info` |
| GET | `/admin/api/shares` | `list_shares` |
| POST | `/admin/api/shares` | `create_share` (body: `{paths: string[], password?, expires_in_secs?, max_downloads?, label?}`) |
| GET | `/admin/api/shares/:id` | `share_status` |
| PATCH | `/admin/api/shares/:id` | `update_share` |
| DELETE | `/admin/api/shares/:id` | `stop_share(User)` |
| DELETE | `/admin/api/sessions/:sid` | `kick_session` |
| GET | `/admin/api/shares/:id/access-log?limit=` | `access_log` |
| GET | `/admin/api/events` | SSE of `AdminEvent` |
| GET | `/admin/api/fs/suggest?prefix=` | Path autocomplete for the create-share form: lists **directories and files under the user's home directory only**, max 50 results, hidden entries excluded. Loopback + admin cookie only. |

### Shared admin UI (`web/src/shared/admin`) + browser entry (`web/src/admin`)
```ts
export interface AdminClient {
  info(): Promise<ServerInfo>;
  listShares(): Promise<ShareSummary[]>;
  createShare(req: CreateShareRequest): Promise<ShareCreated>;
  updateShare(id: string, patch: ShareSettingsPatch): Promise<ShareStatus>;
  stopShare(id: string): Promise<void>;
  kick(sessionId: string): Promise<void>;
  status(id: string): Promise<ShareStatus>;
  accessLog(id: string, limit?: number): Promise<AccessLogEntry[]>;
  subscribe(onEvent: (e: AdminEvent) => void, onState?: (s: 'open'|'reconnecting'|'closed') => void): () => void;
  suggestPaths?(prefix: string): Promise<string[]>;   // browser only
}
// web/src/admin uses HttpAdminClient (fetch + EventSource). M5 adds TauriAdminClient.
```
Components, built once and reused by M5: `ShareList`, `CreateShareForm` (path input with suggestions, password toggle + field, expiry select [Never, 15m, 1h, 2h, 8h, 24h, custom], max downloads), `ShareCard` (URL with copy fallback, QR from `qr_svg`, roots, settings, **Stop sharing** button with confirm if transfers are active), `ReceiverTable` (IP, user agent, connected since, current transfer, speed, total bytes, **Kick**), `TransferList` (progress bars, speed, ETA), `AccessLogTable` (virtualized, filter by action), `AggregateSpeed` header widget. Use the design system from M2.

### Terminal UI (`cli`, ratatui + crossterm)
- The default for `share` when stdout is a TTY. When it isn't a TTY (piped/CI), fall back to plain line logs (`--no-tui` forces this).
- Layout: the header block from plan §9.2 (host, iface, URL, mode, expiry countdown, password state, exclusions), QR (toggle `r` to hide/show, auto-hidden if the terminal is < 40 rows), Receivers table (live), Transfers table (live with gauges), footer keys.
- Keys: `q` stop + quit (confirm if active transfers), `c` copy URL (OSC 52 escape; fallback: print the URL), `k` kick (select a receiver with ↑/↓), `p` set/change password (masked input), `e` change expiry, `b` start the admin listener (if not running) and open the browser dashboard, `u` print a hint "restart with --ui" (in-process window launch from the TUI isn't supported because of the main-thread model), `?` help.
- Renders at ≤ 10 fps, driven by `AdminEvent` + a 250 ms tick. No flicker. Restores the terminal on panic (panic hook) and on Ctrl+C.

### Receiver-side behaviour (M2 UI)
- SSE `share_stopped` → full-page "This share has been stopped by the sender." Expiry → "This share has expired." Kick → "You were disconnected by the sender." Password changed with sign-out → back to the unlock screen.

## Tasks (ordered)
1. `AdminService` + types + `ts-rs` export; refactor the M1/M3 code so `cli` and the server go through it (the receiver router keeps using core internals through a narrow `ReceiverContext`; only *sender* front-ends are restricted to `AdminService`).
2. Expiry scheduler, max-downloads counting, kick (per-session cancellation), stop semantics, `AggregateRate` ticker.
3. Access log ring + JSONL sink.
4. `PowerGuard`.
5. Admin router + admin token flow + CSRF/Host guards + `fs/suggest`.
6. Shared admin components + `HttpAdminClient` + `web/src/admin` app.
7. ratatui TUI + non-TTY fallback.
8. Receiver UI messages for stop/expire/kick.
9. Tests, docs (README "Sender modes" section), PROGRESS.md.

## Tests (minimum)
- `AdminService` unit/integration: create → status → update → stop; stop cancels 3 concurrent downloads within 1 s (measure); expiry triggers stop (use `tokio::time::pause` for determinism); max-downloads counts only completed downloads and stops after in-flight ones finish; kick cancels only that session's transfers; a password change keeps old sessions unless sign-out is requested.
- Events: correct sequence for a download lifecycle; `AggregateRate` sums correctly.
- Access log: entries recorded for each action; ring buffer eviction; the JSONL file has `0600` permissions; **no secrets in the log** (assert on content).
- Admin API: no cookie → 401; bad Origin on POST → 403; bad Host → 421; LAN-side request impossible (bind test); `fs/suggest` never returns paths outside home or hidden entries; path traversal in `prefix` rejected.
- TUI: a snapshot test of the rendered frame with a fixed `AdminEvent` sequence (ratatui `TestBackend`); non-TTY fallback prints line logs.
- Web: Vitest for `HttpAdminClient` (mocked fetch/EventSource), components (create form validation, stop confirm, kick); Playwright: open the dashboard via `--browser`, create a share for a fixture folder, open the receiver URL in a second browser context, start a download, see it live in the dashboard, kick → the receiver sees the message, stop → the receiver sees "stopped".
- Power: `PowerGuard` acquire/release state machine with a fake backend.

## Acceptance criteria
- [ ] `cargo xtask ci` green; the Playwright admin flow is green.
- [ ] Terminal mode shows live receivers/transfers with speed; all keys work; the terminal is restored after quit/Ctrl+C/panic.
- [ ] `--browser` dashboard: create share, copy URL, QR, live receivers, kick, change password/expiry, stop: all working.
- [ ] **Stop terminates in-flight downloads in < 1 s** from both the terminal and the dashboard (measured and recorded).
- [ ] The laptop doesn't sleep during a 30-minute transfer with the lid open and no input (manual check; record).

## Manual verification (human)
1. Run `share` with `--password --expire 15m`, connect two receivers, kick one, then let it expire and watch both UIs.
2. Pipe the output (`alchemydrop share . | tee log.txt`) and confirm the plain-log fallback works.

## Non-negotiables
- No front-end bypasses `AdminService`.
- The admin listener stays loopback-only; the bind assertion and test remain.
- Secrets never appear in logs, the access log, TUI screenshots (the URL token is shown only in the URL line, never in log panes), or error messages.

## Phase report format
```
## M4 report
Status / Files / Acceptance checklist / Test summary
Stop latency (p50/p95 over 20 runs) / Keep-awake result
Screenshots: docs/screenshots/m4-tui.png, m4-dashboard.png
Deviations / Follow-ups / Proposed commit message
```
