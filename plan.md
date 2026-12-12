# AlchemyDrop — Architecture & Build Plan

> Share files. Transfer at LAN speed.
> One laptop hosts files. Any device on the same Wi-Fi/LAN opens a URL, browses, selects, downloads.
> No internet, no cloud, nothing to install on the receiver.

Status: **v3, all decisions locked, ready for M0** · Date: 2026-12-11

---

## 0. TL;DR

| Item | Decision |
|---|---|
| Deliverable | **One command-line tool, `alchemydrop`** (a single binary per platform, not an installed app). Run it from a terminal; it can show a native window, open the dashboard in your browser, or stay in the terminal. |
| Sender modes | `alchemydrop share <paths>` → terminal UI (default) · `--ui` → native window (Tauri, in the same binary) · `--browser` → opens the local dashboard (`http://127.0.0.1:47801/admin`) in the default browser. |
| Receiver UX | Any browser → `http://192.168.1.20:47800/s/<id>#k=<token>` → file explorer. Power user: `alchemydrop get <url>` (parallel, resumable, SHA-256 verified). |
| Transport | **Plain HTTP by default.** **`--tls` opt-in** gives HTTPS with an auto-generated self-signed cert and fingerprint (pinned automatically by `alchemydrop get`). No org-issued certificates. |
| Engine | Rust + Tokio + Axum (hyper). Streaming bodies, bounded buffers, HTTP Range, streaming ZIP (STORED, Zip64). rustls only when `--tls` is used. |
| Memory model | Never reads a whole file. Each transfer holds at most `chunk × queue_depth` (1 MiB × 4). Global cap on transfers ⇒ hard memory ceiling. |
| Security | Opt-in shared roots only. 128-bit token + optional password + expiry. Path sandboxing. **Hidden files and all symlinks excluded (not overridable).** LAN-only binding. |
| Platform order | **macOS → Linux → Windows.** |
| Distribution | **Internal only.** Binaries as tar.gz/zip on internal GitHub Releases + `install.sh`. No installers, no signing. |

---

## 1. Goals / Non-goals

### Goals
1. Share a 5 GB folder to a colleague on the same network in under ~2 minutes on 1 GbE / good Wi-Fi 6.
2. Receiver needs only a browser.
3. Constant, small memory footprint regardless of file size (tested with 50 GB files).
4. Resume interrupted downloads.
5. Real file-explorer UX: browse, back/forward, multi-select, folder select, search, sort, ZIP download.
6. One tool, three sender experiences (terminal / native window / browser dashboard).
7. Optional encryption (`--tls`) for sensitive shares without measurable throughput loss.

### Non-goals (explicitly)
- No internet relay, NAT traversal, public DNS tricks, or cloud storage.
- No bypassing corporate network controls (AP/client isolation, firewalls, proxies, endpoint policy).
- No access to anything outside the explicitly shared roots.
- No installers (`.dmg`, `.msi`, `.deb`) in v1. It's a tool, not an app.

---

## 2. Decision Log (locked)

| # | Topic | Decision | Notes |
|---|---|---|---|
| 1 | Folder downloading | **Both files and folders** | Folders download as a streaming ZIP; files download directly with Range. |
| 2 | Transfer performance | **Max practical LAN speed with parallel transfers** | §7.3 |
| 3 | Access security | **Access token (always) + optional password** | |
| 4 | Transfer direction | **One-way in v1**; two-way in v1.4 | |
| 5 | Sender UI | **Tauri window + terminal + local browser dashboard in v1** | All three drive one `AdminService` (§9). |
| 6 | Packaging | **Single CLI binary, `alchemydrop`**; the Tauri window is launched from it with `--ui` | Not a bundled `.app`. §13 |
| 7 | Transport | **HTTP default, `--tls` opt-in** (self-signed + fingerprint) | §10.4 |
| 8 | Certificates | **No org-issued certificates** | Only AlchemyDrop's auto-generated self-signed cert, and only with `--tls`. |
| 9 | Loopback admin dashboard | **HTTP on `127.0.0.1`** | §10.5 |
| 10 | Platform order | **macOS → Linux → Windows** | Release train v1.0 / v1.1 / v1.2 (§15). |
| 11 | Distribution | **Internal only**, unsigned | §13 |
| 12 | Hidden files & symlinks | **Excluded**, no override | §10.3 |

---

## 3. System Context

```mermaid
flowchart LR
    subgraph Sender["Sender laptop: one process: alchemydrop share ..."]
        TUI["Terminal UI (default)"]
        GUI["--ui<br/>Tauri window (IPC)"]
        WEBADM["--browser<br/>http://127.0.0.1:47801/admin"]
        SVC["AdminService (core)"]
        Core["Share manager · VFS · Auth · Events · (TLS)"]
        SRV["Axum server<br/>LAN iface :47800<br/>HTTP (default) / HTTPS (--tls)"]
        Disk[("Shared roots<br/>(read-only)")]
        TUI --> SVC
        GUI --> SVC
        WEBADM --> SVC
        SVC --> Core --> SRV
        SRV -- "streamed reads" --> Disk
    end

    subgraph LAN["Same Wi-Fi / Ethernet"]
        B1["Receiver A<br/>Browser (React UI)"]
        B2["Receiver B<br/>iPhone Safari"]
        C1["Receiver C<br/>alchemydrop get"]
    end

    B1 -- "HTTP · Range · ZIP stream" --> SRV
    B2 -- "HTTP" --> SRV
    C1 -- "parallel ranged GETs" --> SRV
```

---

## 4. Component Architecture

### 4.1 Cargo workspace + web layout

```
alchemydrop/
├── Cargo.toml                    # [workspace]
├── crates/
│   ├── core/                     # pure engine, no UI, no HTTP framework types in public API
│   │   ├── admin.rs              # AdminService: the ONLY API all sender front-ends use
│   │   ├── share.rs              # Share, ShareRoot, lifecycle, expiry, cancel
│   │   ├── vfs.rs                # virtual FS, path sandbox, hidden/symlink filter, listing, search index
│   │   ├── auth.rs               # tokens, sessions, argon2 password, rate limits
│   │   ├── tls.rs                # [feature "tls"] rcgen identity, persistence, fingerprint, rustls config
│   │   ├── transfer.rs           # file streaming, range parsing, metering
│   │   ├── zip_stream.rs         # streaming ZIP writer (STORED, Zip64)
│   │   ├── hash.rs               # SHA-256 background hasher + cache
│   │   ├── events.rs             # broadcast bus (receiver joined, progress, done)
│   │   ├── power.rs              # keep-awake while transfers active
│   │   └── net.rs                # interface discovery, socket tuning, LAN checks
│   ├── server/                   # Axum routers: receiver API (LAN) + admin API (loopback), embedded web assets
│   ├── client/                   # receiver engine for `alchemydrop get` (segmented, resumable, optional pinning)
│   ├── gui/                      # [feature "gui"] Tauri v2 window as a library; AdminService ↔ commands/events
│   └── cli/                      # bin "alchemydrop": share | get | doctor | cert | config
├── web/                          # ONE React + TS + Vite codebase, three entry points
│   ├── src/shared/               # file table, QR, progress, receiver list, AdminClient interface
│   ├── src/receiver/             # file explorer, download manager, preview   → embedded in server
│   ├── src/admin/                # sender dashboard (HttpAdminClient)         → embedded in server (/admin)
│   └── src/desktop/              # sender dashboard (TauriAdminClient)        → embedded in gui crate
├── scripts/install.sh            # internal installer: download, verify checksum, put in ~/.local/bin
└── docs/
```

Why this split:
- **`AdminService` in `core` is the single seam.** Terminal, Tauri window, and browser dashboard call the same Rust API.
- **The Tauri window is a library crate (`gui`) linked into the CLI binary** behind a cargo feature. `alchemydrop share --ui` opens a window from the same process. There's no separate app.
- **Cargo features:** `default = ["gui", "tls"]`. A `headless` build (`--no-default-features --features tls`) exists for Linux servers without WebKitGTK (§13).
- **One web codebase:** admin components are shared by the browser dashboard and the Tauri window; only the transport adapter differs.

### 4.2 Key crates

| Concern | Crate | Notes |
|---|---|---|
| Async runtime | `tokio` (multi-thread) | |
| HTTP server | `axum` + `hyper` + `hyper-util` + `tower-http` | |
| TLS (opt-in) | `rustls` (`aws-lc-rs`) + `tokio-rustls` | Only active with `--tls`. |
| Cert generation | `rcgen` | ECDSA P-256 self-signed. |
| Socket tuning | `socket2` | |
| Streaming | `tokio-util` (`ReaderStream`, `CancellationToken`) | |
| ZIP | `async_zip` **or** `zip` (`ZipWriter::new_stream`) in a blocking task | Spike in M3. |
| CRC / hash | `crc32fast`, `sha2` (`asm`) | |
| Password | `argon2` | |
| Rate limit | `governor` | |
| Tokens | `rand` (OsRng) + `base64` URL-safe | |
| Embedding UI | `rust-embed` | |
| Interfaces | `if-addrs` / `local-ip-address` | |
| QR | `qrcode` | Terminal + SVG. |
| Keep awake | `keepawake` | |
| Native window | `tauri` v2 + `tauri-plugin-dialog`, `-clipboard-manager`, `-opener` | No fs/shell/http plugins. No notification plugin (unreliable for unbundled macOS binaries); in-window toasts + terminal bell instead. |
| Open browser | `opener` / `webbrowser` | For `--browser`. |
| HTTP client (get) | `reqwest` (rustls; custom verifier when pinning) | |
| CLI | `clap`, `indicatif`, `ratatui` | |
| Config | `serde`, `toml`, `directories` | |
| Logging | `tracing`, `tracing-subscriber` | |
| MIME / walk | `mime_guess`, `walkdir` | |

---

## 5. Data Model (in-memory, process lifetime)

```rust
struct Share {
    id: ShareId,                    // 8-char public slug (URL path)
    token_hash: [u8; 32],           // SHA-256 of 128-bit secret (secret only in URL fragment)
    password: Option<Argon2Hash>,
    roots: Vec<ShareRoot>,          // explicit, canonicalized, never a symlink, never hidden
    expires_at: Option<Instant>,
    max_downloads: Option<u32>,
    created_at: SystemTime,
    cancel: CancellationToken,      // "Stop sharing" = cancel() → all streams abort
}

struct ShareRoot { alias: String, canonical: PathBuf, kind: File | Dir }

struct Session  { id, share_id, ip, user_agent, created_at, last_seen }  // HttpOnly cookie (+Secure under --tls)
struct Transfer { id, session_id, vpath, kind: File|Zip, range, bytes_sent: AtomicU64,
                  total: Option<u64>, started_at, ewma_rate, state }

struct DeviceIdentity {             // only created on first --tls use; config dir, 0600
    key_pem: Secret<String>,        // ECDSA P-256
    cert_pem: String,               // re-issued (same key) when LAN IP set changes
    cert_sha256: [u8; 32],          // shown to humans
    spki_sha256: [u8; 32],          // pinned by `alchemydrop get`
}
```

No database. Shares die with the process.

---

## 6. HTTP API

### 6.1 Receiver API: `http://<lan-ip>:47800` (or `https://` with `--tls`)
Requires a session cookie (`HttpOnly; SameSite=Strict`, plus `Secure` under TLS) or `Authorization: Bearer` (CLI).

| Method | Path | Purpose |
|---|---|---|
| GET | `/s/:share_id` | SPA shell (no data without a session). |
| POST | `/api/s/:id/session` | `{token, password?}` → sets cookie. |
| GET | `/api/s/:id/info` | Share name, host name, root aliases, expiry, password required? |
| GET | `/api/s/:id/list?path=&cursor=&sort=&order=` | One directory, lazy, paginated (500/page). Hidden and symlink entries never appear. |
| GET | `/api/s/:id/search?q=&path=` | Filename search on the background index. |
| GET | `/api/s/:id/stat?path=` | Size, mtime, mime, sha256 (if cached), child counts. |
| GET/HEAD | `/api/s/:id/file?path=&dl=1` | Streams a file. Range, `ETag`, `Last-Modified`, `If-Range`. |
| GET | `/api/s/:id/preview?path=` | Inline for safe types only. |
| POST | `/api/s/:id/zip` | `{paths, name}` → `zip_id`. |
| GET | `/api/s/:id/zip/:zip_id` | Streaming ZIP. |
| GET | `/api/s/:id/manifest?path=` | Recursive NDJSON manifest for the CLI. |
| GET | `/api/s/:id/hash?path=` | Compute or return the cached SHA-256. |
| GET | `/api/s/:id/events` | SSE: this session's transfer progress. |

### 6.2 Admin API: `http://127.0.0.1:47801` (loopback only)
Started with `--browser` (or `--admin`). The Tauri window doesn't use it; it calls `AdminService` via IPC.

| Method | Path | `AdminService` method |
|---|---|---|
| POST | `/admin/api/shares` | `create_share(paths, opts)` → URL, QR SVG, (fingerprint if TLS) |
| GET | `/admin/api/shares/:id` | `share_status(id)` |
| DELETE | `/admin/api/shares/:id` | `stop_share(id)` |
| DELETE | `/admin/api/sessions/:sid` | `kick(sid)` |
| GET | `/admin/api/events` | `subscribe()` → SSE |
| GET | `/admin/api/access-log?share=` | `access_log(id)` |

---

## 7. High-Speed Transfer Engine

### 7.1 Single-file streaming path

```mermaid
sequenceDiagram
    participant B as Browser
    participant A as Axum handler
    participant V as VFS (sandbox)
    participant R as Reader task
    participant D as Disk

    opt --tls
        B->>A: TLS 1.3 handshake (self-signed)
    end
    B->>A: GET /file?path=Q4/video.mp4  Range: bytes=1073741824-
    A->>A: auth (cookie) + share not expired/cancelled
    A->>V: resolve(vpath) → canonical path, reject hidden/symlink
    V-->>A: OK + metadata (len, mtime, etag)
    A->>R: open + seek(start); spawn reader
    loop until range end or cancel
        R->>D: read 1 MiB (sequential hint)
        R-->>A: Bytes via bounded channel (cap 4)
        A-->>B: body chunk (polled only when socket writable)
    end
    A-->>B: 206 Partial Content complete
    Note over A: MeterBody → AtomicU64 bytes_sent → EWMA → events bus
```

- **Backpressure:** hyper polls the body only when the socket is writable, and the reader blocks on the bounded channel. Memory stays at about 4–5 MiB per transfer.
- **Chunk size:** 1 MiB (configurable 256 KiB–4 MiB).
- **Reader:** a dedicated blocking task per transfer, reading `std::fs::File` into a reusable `BytesMut` and sending over `mpsc`. Linux uses `posix_fadvise(SEQUENTIAL)`; macOS uses `F_RDAHEAD`.
- **Zero-copy (later, HTTP mode only):** `sendfile(2)` / `TransmitFile` via a raw-socket path. Only if benchmarks show CPU-bound sends on 10 GbE.
- **TLS cost (`--tls`):** AES-GCM runs at more than 2 GB/s per core on Apple Silicon / modern x86, so it's not a bottleneck below 10 GbE. TLS 1.3 only.
- **Range:** single range (`a-b`, `a-`, `-n`). Multi-range → 200 full body. Strong ETag `"{len}-{mtime_ns}-{inode}"` + `If-Range`.
- **Headers:** `Content-Length`, `Content-Disposition` (RFC 5987), `Accept-Ranges`, `Cache-Control: no-store`, `X-Content-Type-Options: nosniff`. **Never HSTS** (§10.4.4).
- **Shortcut:** MVP may wrap `tower_http::services::ServeFile` (correct Range/conditional handling) with a metering body + auth layer, then switch to the custom reader in M3 if benchmarks justify it.

### 7.2 Streaming ZIP (folders & multi-select)

```mermaid
flowchart LR
    W["Walker task<br/>(sorted, skips hidden + symlinks)"] -->|entries| Z["ZIP writer<br/>STORED · Zip64 · data descriptors"]
    F["File reader<br/>1 MiB chunks"] --> Z
    Z -->|"bounded duplex pipe (4 MiB)"| H["hyper body"] --> S(("socket"))
```

- STORED by default; Deflate opt-in (`?compress=1`).
- Zip64 is mandatory. CRC-32 is computed while streaming.
- **Precomputed Content-Length** (deterministic for STORED + data descriptors) gives a real browser progress bar and ETA.
- ZIP resume is not supported in v1; the CLI is the resumable path for huge folders.
- Entry names: `/` separators, no absolute or `..` components, UTF-8 flag, NFD→NFC.
- Files that change or vanish mid-stream are skipped and listed in `_alchemydrop_errors.txt`.

### 7.3 Parallelism

| Scenario | Bottleneck | Strategy |
|---|---|---|
| One huge file, wired | Link | One TCP stream. |
| One huge file, lossy Wi-Fi | Per-stream congestion control | CLI: 4 parallel range segments. Browser: native download manager. |
| Thousands of small files | Per-file overhead | ZIP stream, or CLI with 8 concurrent fetches. |
| Many receivers | Disk/link shared | Per-transfer streams; global cap 32 → `503 Retry-After`. |

### 7.4 Socket / TCP tuning
- `SO_SNDBUF` 4 MiB (logged if clamped). TCP keep-alive 30 s. `TCP_NODELAY` on.
- HTTP/1.1 keep-alive (browsers open 6 parallel connections per host). With `--tls`: ALPN `http/1.1`, session tickets on.
- Idle timeout 60 s with no bytes moved; no total-duration limit.

### 7.5 Integrity (SHA-256)
- Lazy and cached by `(path, len, mtime, inode)`. Eager with `--hash`. Bounded pool of 2 workers.
- Shown in the details panel. **The CLI verifies automatically** and re-fetches on mismatch.
- No browser-side automatic verification in v1.

### 7.6 Memory budget
```
per transfer  ≈ 4 MiB (file) or 8 MiB (zip)  (+ ~64 KiB with --tls)
max transfers = 32 (configurable) → worst case ≈ 260 MiB
idle          ≈ 10–15 MiB RSS (terminal / --browser); --ui adds the OS webview (~80–150 MiB)
search index  ≈ ~100 B/entry, capped; falls back to live walk
```

### 7.7 Performance targets
| Link | Practical ceiling | Target |
|---|---|---|
| 1 GbE wired | ~112 MB/s | ≥ 105 MB/s |
| Wi-Fi 6 | 60–110 MB/s | ≥ 90% of `iperf3` |
| Wi-Fi 5 | 25–60 MB/s | ≥ 90% of `iperf3` |
| 5 GB folder, 1 GbE | ~48 s | < 60 s |
| `--tls` overhead | | ≤ 3% vs HTTP on the same link |

---

## 8. Receiver Web UI (React + TypeScript + Vite)

1. **First visit:** password prompt if one is required. Under `--tls`, the browser's self-signed warning comes first (§10.4.3).
2. **Explorer:** "Shared files from Office-Laptop-01" header, connection dot (SSE heartbeat), breadcrumbs, Back/Forward (History API), debounced search, table/grid, sort by name/size/date, checkbox + shift-range + cmd/ctrl multi-select, folder checkbox, selection bar ("3 files · 1 folder · 1.2 GB") → **Download** (single file direct, otherwise ZIP) / **Download separately**. Virtualized lists.
3. **Preview drawer:** image, video/audio (seekable via Range), PDF, text (first 1 MiB as plain). HTML/SVG are download-only.
4. **Downloads panel:** server-measured progress, speed, and ETA via SSE. Writing goes through the browser's native downloads (stream-to-disk, auto-resume).

⚠️ `http://192.168.x.x` is **not a secure context** in browsers. The UI must not use Service Workers, the File System Access API, `crypto.subtle`, or the Clipboard write API. Copy-to-clipboard falls back to `execCommand` or a selectable text field. The receiver UI is built and tested against this constraint.

Libs: `react-router`, `@tanstack/react-query`, `@tanstack/react-virtual`, `zustand`. Bundle < 300 KB gzipped. Mobile-responsive.

---

## 9. Sender Experience: one command, three modes, one `AdminService`

```mermaid
flowchart TB
    CMD["alchemydrop share &lt;paths&gt; [--ui | --browser] [--tls] [--password] [--expire 2h]"]
    CMD --> T["default: Terminal UI (ratatui)"]
    CMD --> D["--ui: Tauri window<br/>web/src/desktop · TauriAdminClient"]
    CMD --> W["--browser: opens http://127.0.0.1:47801/admin<br/>web/src/admin · HttpAdminClient"]
    T -- "direct Rust calls" --> S
    D -- "invoke / listen (IPC)" --> S
    W -- "fetch / SSE" --> H["admin router (loopback)"] --> S
    S["AdminService (core)<br/>create_share · stop_share · kick · status · subscribe · access_log"]
```

### 9.1 CLI surface
```bash
alchemydrop share <paths...> [--ui | --browser] [--tls] [--password] [--expire 2h]
                  [--max-downloads N] [--iface en0] [--port 47800] [--hash]
alchemydrop ui                         # open the window with no paths; pick/drag folders there
alchemydrop get <url> [-o dir] [--parallel 8] [--segments 4]
alchemydrop doctor                     # interfaces, port, firewall hint, client-isolation test
alchemydrop cert show | rotate         # only relevant for --tls
alchemydrop config get|set <key> <value>
```
- `--ui` and `--browser` can both be combined with the terminal: the terminal always prints the URL and QR, and **Ctrl+C stops sharing** in every mode.
- If `--ui` can't start a webview (e.g. headless Linux or the `headless` build), it prints a hint and falls back to `--browser`, or to the terminal if no browser is available.

### 9.2 Terminal mode (default)
```bash
$ alchemydrop share ~/Work/"Project Documents" ~/Work/Presentations --password --expire 2h

  AlchemyDrop  ·  sharing 2 items (12 files, 193 MB)
  Host:   Office-Laptop-01   Interface: en0 (Wi-Fi)  192.168.1.20
  URL:    http://192.168.1.20:47800/s/k3F9xQ2a#k=Vt8...
  Mode:   HTTP (unencrypted on LAN; use --tls for sensitive files)
  Expires in 2h · Password required · Hidden files & symlinks excluded

  [QR]

  Receivers
  192.168.1.34  Chrome/macOS   Project Documents.zip   680 MB / 1.0 GB  85.4 MB/s  ETA 4s
  192.168.1.51  Safari/iOS     Annual_Report.pdf       done

  [q] stop sharing   [c] copy URL   [k] kick receiver   [b] open browser dashboard   [u] open window
```

### 9.3 Native window (`--ui`, Tauri v2 inside the same binary)
- **Process model:** on macOS the window event loop **must own the main thread**. In `--ui` mode the CLI hands the main thread to Tauri and runs tokio (server + `AdminService`) on worker threads. In terminal/browser modes, tokio owns main as usual. This is designed in from M0.
- **Contents:** native folder/file picker, window drag-and-drop (absolute paths), share list, QR, copy URL, (fingerprint if `--tls`), password/expiry/max-downloads controls, live receivers with speed, **Stop sharing**, kick.
- **Lifecycle:** the window is tied to the command. Closing it stops sharing and exits, with a confirmation if transfers are active. A tray icon is optional (v1.x).
- **Not bundled:** no `.app`, so there's no Info.plist or bundle ID. As a result, notifications are in-window toasts plus a terminal bell, and the Dock shows a generic icon (acceptable for an internal tool; an icon can be set at runtime).
- **Keep awake** while transfers are active (`power.rs`).
- **Capabilities (least privilege):** `dialog:open`, `clipboard-manager:allow-write-text`, `opener:allow-open-url`. No fs/shell/http plugins. All paths are validated in Rust. CSP `default-src 'self'`.

### 9.4 Browser dashboard (`--browser`)
Same React admin components as the window, served on `127.0.0.1:47801`, opened automatically in the default browser with the admin token in the URL fragment. Uses a path text field plus "recent folders" (browsers can't expose absolute paths from drag-and-drop).

---

## 10. Security Design

### 10.1 Threat model (shared office Wi-Fi)
| Threat | Default (HTTP) | With `--tls` |
|---|---|---|
| LAN port scan | No data without a session; generic 404 | Same |
| URL forwarded or leaked | Password, expiry, max downloads, revoke, kick | Same |
| Token in logs/history | Token in URL fragment → exchanged once for a cookie → stripped from the address bar | Same + `Secure` cookie |
| **Passive sniffing on the same network** | ⚠️ **File contents, filenames, and session cookie are readable** by anyone who can capture LAN traffic (shared-PSK Wi-Fi, ARP spoofing) | Encrypted |
| Session hijack via sniffed cookie | ⚠️ Possible. Mitigations: short expiry, cookie bound to client IP, kick/revoke | Prevented |
| Active MITM | ⚠️ Possible | CLI: pinned SPKI (fully protected). Browser: user fingerprint check |
| Brute force | `governor` 5/min/IP, backoff, constant-time compare | Same |
| Path traversal / hidden / symlink | §10.2 / §10.3 | Same |
| XSS via shared HTML/SVG | Attachment / `text/plain` only, strict CSP, `nosniff` | Same |
| Admin CSRF / rebinding | Loopback bind + admin token + Origin/Host checks | Same |
| Tauri webview compromise | Minimal capabilities, typed commands validated in Rust | Same |
| Exposure beyond LAN | Bind to chosen private IP, reject non-private peers, no UPnP | Same |

**Guidance printed by the tool:** "HTTP mode is unencrypted on the LAN. Use `--tls` for confidential files." The data-classification rules for your org still apply.

### 10.2 Path resolution (single choke point, `vfs::resolve`)
```
1. percent-decode once; reject NUL, '\\', ':', control chars
2. split on '/'; reject "" | "." | ".." components
3. reject any component starting with '.'                        ← hidden rule
4. first component must equal a ShareRoot.alias
5. walk component by component from root.canonical using lstat():
     - symlink at any level        → 404                         ← symlink rule
     - hidden attribute/flag set   → 404                         ← hidden rule (OS flags)
6. open with O_NOFOLLOW (Unix) / reparse-point check (Windows)
7. fstat after open; verify (dev, inode) == step 5 result (TOCTOU guard)
```
Fuzzed (`cargo fuzz`) + property-test traversal corpus.

### 10.3 Hidden-file & symlink policy (locked, not overridable)
| Excluded | Detection |
|---|---|
| Dotfiles / dot-dirs (`.git`, `.env`, `.ssh`, …) | Name starts with `.` |
| macOS hidden | `UF_HIDDEN` flag, plus `.DS_Store`, `._*`, `.Spotlight-V100`, `.Trashes`, `.fseventsd` |
| Windows hidden/system | `FILE_ATTRIBUTE_HIDDEN` / `_SYSTEM`, plus `Thumbs.db`, `desktop.ini`, `$RECYCLE.BIN` |
| **All symlinks** | `lstat` → `S_IFLNK`, whether the target is inside or outside the root |
| Windows reparse points | `FILE_ATTRIBUTE_REPARSE_POINT` (OneDrive placeholders treated as regular files where possible) |
| Special files | FIFOs, sockets, devices: only regular files and directories |

- One function, `vfs::is_shareable(&Metadata, &Name)`, is used by listing, search index, ZIP walker, manifest, and file serve.
- Hidden items or symlinks chosen as share roots are rejected with a clear error (CLI, window, dashboard).
- Folder sizes and counts reflect only shareable entries.

### 10.4 Optional HTTPS (`--tls`)

#### 10.4.1 Device identity
- Created on **first `--tls` use**: ECDSA P-256 key (`rcgen`) in `<config>/alchemydrop/identity/` (`0600`).
- Self-signed cert: CN=`AlchemyDrop <hostname>`. SANs = current private LAN IPs + `<hostname>.local` + `localhost`. Validity 1 year.
- Reused across runs, so browsers remember the exception. When IPs change, the cert is re-issued with the **same key**, so the SPKI pin stays stable.
- TLS 1.3 only, ALPN `http/1.1`, session tickets.
- `alchemydrop cert show` prints fingerprints. `cert rotate` creates a new key, which invalidates pins and browser exceptions.

#### 10.4.2 Fingerprints
| Fingerprint | Used by | Where shown |
|---|---|---|
| Cert SHA-256 (short, grouped) | Humans in the browser's certificate viewer | Terminal, window, dashboard |
| SPKI SHA-256 (base64url) | `alchemydrop get` pinning | URL fragment `&fp=` and QR (only in TLS mode) |

#### 10.4.3 Receiver browser flow under `--tls`
```mermaid
sequenceDiagram
    participant R as Receiver browser
    participant S as Sender (alchemydrop --tls)
    R->>S: https://192.168.1.20:47800/s/k3F9#k=…&fp=…
    S-->>R: self-signed cert
    R->>R: "Your connection is not private" interstitial
    Note over R: (recommended for sensitive files)<br/>View certificate → compare SHA-256 with the sender's screen
    R->>S: Proceed → TLS established (exception remembered)
    R->>S: POST /session {token}
    S-->>R: Set-Cookie (HttpOnly; Secure; SameSite=Strict)
```
Honest limits: under `--tls`, the browser path fully stops passive sniffing. Against an active MITM it's only as strong as the user's fingerprint check. The CLI path is fully pinned.

#### 10.4.4 Never send HSTS ⚠️
HSTS with a self-signed cert makes the browser warning **non-bypassable** for that IP. That would break every future `--tls` share **and plain-HTTP shares on the same IP**, because the browser would force HTTPS. The header is explicitly stripped, and there's a test for it.

#### 10.4.5 Listener per mode
One LAN listener per share process: HTTP **or** HTTPS, never both on the same port. URL and QR reflect the scheme in use.

### 10.5 Loopback admin dashboard (HTTP, confirmed)
`127.0.0.1` traffic never leaves the machine. It's protected by loopback bind + admin token + Host/Origin checks, and a startup assertion stops it from ever binding a non-loopback address (with a test).

### 10.6 Corporate network & internal-use notes ⚠️
- **Client/AP isolation** on office or guest Wi-Fi blocks peer-to-peer traffic. `doctor` detects it, and AlchemyDrop never works around it.
- **macOS application firewall:** an unsigned binary that listens on a port triggers "Do you want to allow incoming connections?". The prompt can **reappear after every rebuild or upgrade** (the binary hash changes). Documented; `doctor` reports whether inbound is reachable.
- **Endpoint security tools** may still flag a new unsigned binary opening a listener, even for a CLI tool. If that happens, request an allow-list entry.
- **InfoSec / acceptable use:** an ad-hoc file server on corporate networks may need approval, and data-classification rules apply. This is especially relevant because the default is unencrypted HTTP.

---

## 11. Networking & Discovery
- Interface selection: up, non-loopback, private IPv4 + IPv6 ULA → prefer the default-route interface → `--iface` override. Warn about VPN interfaces.
- Ports: 47800 receiver (LAN), 47801 admin (loopback). Fall back if busy.
- Also print `http(s)://<hostname>.local:47800/...` where mDNS resolves.
- mDNS discovery (`_alchemydrop._tcp`, no secrets in TXT) comes in v1.4.

---

## 12. Receiver CLI: `alchemydrop get`

```mermaid
flowchart TD
    U["URL"] --> P0{"scheme"}
    P0 -- "http" --> M
    P0 -- "https + #fp" --> PIN["custom verifier: SPKI == fp (no CA check)"] --> M
    M["GET /manifest (NDJSON)"] --> Q["Queue: small files → whole; > 64 MiB → N segments"]
    Q --> P["8 workers (keep-alive)"]
    P --> W["pwrite into preallocated *.part"]
    W --> S["state .alchemydrop/&lt;share&gt;.json (segment bitmap)"]
    S --> V["SHA-256 verify → rename"]
```
- HTTPS without `fp` → refuse unless `--insecure-accept-any-cert` (explicit and loud).
- Pin mismatch → hard fail ("possible MITM or cert rotated").
- Resume fetches only missing segments, using `If-Range`.
- 1 MiB buffer per worker. Hidden/symlink entries never appear in the manifest.

---

## 13. Build & Distribution (internal, single binary)

### 13.1 Artifacts (in release order)
| Order | Platform | Artifact | Notes |
|---|---|---|---|
| 1 | **macOS** | `alchemydrop-<ver>-macos-universal.tar.gz` (arm64 + x86_64 via `lipo`) | GUI feature included; WebKit is always present on macOS. |
| 2 | **Linux** | `alchemydrop-<ver>-linux-x86_64.tar.gz` / `-aarch64` (glibc, GUI) | Needs `libwebkit2gtk-4.1` + `libgtk-3` at runtime, **even for terminal mode** (dynamic link). Built on Ubuntu 22.04 for glibc compat. |
|   |  | `alchemydrop-headless-<ver>-linux-{x86_64,aarch64}-musl.tar.gz` | Static, no GUI. `--ui` → falls back to `--browser`/terminal. For servers and minimal distros. |
| 3 | **Windows** | `alchemydrop-<ver>-windows-x86_64.zip` (`alchemydrop.exe`) | WebView2 runtime ships with Win 10/11. If missing, `--ui` falls back to `--browser`. |

### 13.2 Install (internal)
- `scripts/install.sh`: detects OS/arch → downloads from internal GitHub Releases → verifies `SHA256SUMS` → installs to `~/.local/bin/alchemydrop`.
  - Downloading with `curl` **doesn't set the macOS quarantine attribute**, so there's no Gatekeeper dialog. Downloads through a browser need `xattr -d com.apple.quarantine ~/.local/bin/alchemydrop` once (the installer does this if the attribute is present).
- Windows: unzip into a folder on `PATH`, or use a `install.ps1` helper (v1.2). SmartScreen applies only to browser-downloaded files.
- Optional later: internal Homebrew tap (`brew install <org>/tap/alchemydrop`).
- No auto-update in v1. `alchemydrop --version` + release notes.

### 13.3 Build pipeline
- CI matrix in platform order: `macos-14` (arm64) + `macos-13` (x64) → `ubuntu-22.04` (GUI + musl headless) → `windows-2022`.
- Web: `npm ci && npm run build` → three bundles embedded via `rust-embed` (receiver, admin in `server`; desktop in `gui`).
- `cargo build --release -p alchemydrop-cli` (default features = gui + tls). Headless: `--no-default-features --features tls`.
- Release profile: `lto="fat"`, `codegen-units=1`, `panic="abort"`, `strip=true`. Expected size: ~10–15 MB with GUI, ~6–9 MB headless.
- **Dev prerequisites:** Rust via `rustup` (**not installed on this machine yet**), Xcode Command Line Tools. Node 24 is present. `tauri-cli` isn't required (no bundling); the window is driven from the library.

---

## 14. Testing & Benchmarking

| Layer | What | Tools |
|---|---|---|
| Unit | Range parser, `vfs::resolve`, `is_shareable` (hidden/symlink matrix per OS), ZIP size precompute, auth, cert re-issue keeps SPKI | `cargo test`, `proptest` |
| Fuzz | `vfs::resolve`, Range parser | `cargo fuzz` |
| Integration (HTTP + TLS) | Ephemeral server; list/download/resume/zip/auth/revoke; **no HSTS**; TLS 1.2 rejected; pinned client OK / wrong pin fails; admin listener refuses non-loopback bind | `tokio::test` + `reqwest` |
| Policy | Fixture tree with dotfiles, `UF_HIDDEN`, symlinks (in/out of root), FIFOs → never listed, zipped, served, or in manifest | integration |
| ZIP validity | `unzip -t`, Archive Utility, 7-Zip, Explorer, >4 GB Zip64 | CI + sparse files |
| Memory | 20 GB sparse file × 10 clients → RSS < 150 MB (terminal mode) | `/usr/bin/time -l`, `heaptrack` |
| Throughput | HTTP vs `iperf3`; `--tls` overhead ≤ 3%; ±5% regression gate | bench harness |
| Resume | Random connection kills → byte-exact SHA-256 | fault-injecting proxy |
| Browser compat | Chrome, Safari, Firefox, Edge, iOS Safari, Android Chrome: HTTP (non-secure context) + `--tls` bypass flow; browse, video seek, download, auto-resume | manual matrix in M1 + Playwright |
| Receiver UI | Navigation, selection, search, downloads | Vitest + Playwright |
| Window / dashboard | Shared admin components with a mocked `AdminClient`; Rust command layer integration tests. ⚠️ `tauri-driver` doesn't support macOS, so the `--ui` E2E is a manual checklist on mac. | Vitest + Playwright + manual |
| Mode fallback | `--ui` on headless build / no display → falls back cleanly | integration (Linux CI, no `DISPLAY`) |
| Security | Traversal corpus, auth bypass, Host rebinding, XSS filenames, Tauri capability audit | integration + security-review pass |

---

## 15. Roadmap & Milestones

### 15.1 Release train
| Release | Scope |
|---|---|
| **v1.0 · macOS** | Single binary: terminal + `--ui` + `--browser`, HTTP + `--tls`, explorer, ZIP, resume, password/expiry, `get` |
| **v1.1 · Linux** | GUI build + musl headless build |
| **v1.2 · Windows** | `alchemydrop.exe` |
| v1.3 | Tray icon, Keychain/Secret Service key storage, persistent access logs, internal Homebrew tap |
| v1.4 | mDNS discovery, two-way transfer (upload with quota + sender approval) |
| 2.0 | Enterprise policy file, allowed networks, audit export, approved relay (only if sanctioned) |
| Future | iPhone native sender (Swift + Rust core via UniFFI) |

> This replaces the brief's original 1.0–1.4 numbering. v1.0 includes ZIP, QR, resume, passwords, and expiry because the MVP decisions require them.

### 15.2 Milestones to v1.0 (macOS)
| # | Milestone | Scope | Exit criteria | Est. |
|---|---|---|---|---|
| M0 | Skeleton | Workspace (`core`/`server`/`client`/`gui`/`cli`), cargo features, embedded Vite (3 entries), **main-thread handoff for `--ui`**, Tauri hello window, macOS CI | `alchemydrop share .` serves the SPA over HTTP on the LAN IP; `--ui` opens a window; `--browser` opens the dashboard | 3–4 d |
| M1 | Share & browse | Share model, VFS + **hidden/symlink filter**, `/list` `/stat` `/file` + Range, token→cookie, terminal URL + QR, browser compat spike | 10 GB download + Chrome resume from a 2nd laptop; iOS Safari works; policy + traversal tests pass | 1 wk |
| M2 | Explorer UI | Breadcrumbs, back/forward, sort, multi-select, folder select, search, preview, mobile; non-secure-context safe | Brief's explorer feature list complete | 1 wk |
| M3 | ZIP + speed | Streaming ZIP, precomputed length, metering + SSE, socket tuning, custom reader, benchmarks | 5 GB ZIP opens on mac/win; ≥ 90% `iperf3`; RSS bounded | 1 wk |
| M4 | AdminService + terminal + browser dashboard | `AdminService`, ratatui view, loopback admin API + `web/src/admin`, password, expiry, max downloads, kick, stop, access log | Stop terminates in-flight downloads < 1 s from terminal and dashboard | 1 wk |
| M5 | `--ui` window | `web/src/desktop` + `TauriAdminClient`, picker, drag-and-drop, QR, receivers, stop, toasts, keep-awake, capability lockdown, fallbacks | Share a folder end-to-end from the window; close → clean stop | 1 wk |
| M6 | `--tls` + receiver CLI | rcgen identity, rustls listener, fingerprints, no-HSTS test; `get` with pinning, segments, resume, SHA-256 | Browser `--tls` flow works in the matrix; kill/restart resumes byte-exact; wrong pin fails | 1 wk |
| M7 | Hardening & v1.0 | `doctor`, fuzzing, security review, docs (firewall prompt, `--tls` guide), `install.sh`, internal release | v1.0 macOS tarball on internal GitHub Releases | 3–4 d |
| **≈ 7 weeks to v1.0 (macOS)** | | | | |
| M8 | v1.1 Linux | Ubuntu 22.04 GUI build, musl headless build, keepawake on Linux, `doctor` ufw/firewalld hints, WebKitGTK UI check | Both builds pass the matrix on Ubuntu + Fedora | 4–5 d |
| M9 | v1.2 Windows | Hidden-attr/reparse policy, long paths (`\\?\`), WebView2 check, Defender firewall guidance, `install.ps1` | Passes the matrix on Windows 11 | 1 wk |
| **≈ 9 weeks to all three platforms** | | | | |

---

## 16. Risks

| Risk | Impact | Mitigation |
|---|---|---|
| Default HTTP is sniffable on the LAN | Confidential data exposure | Prominent "unencrypted" notice; `--tls` one flag away; short expiry; IP-bound cookies; document classification guidance |
| `--tls` cert warning confuses users | Users click through blindly | Fingerprint on sender screen, stable cert, short guide; CLI pinned path |
| Accidental HSTS | Bricks the IP in browsers (HTTP shares too) | Header stripped + test |
| Main-thread requirement for the macOS window | `--ui` crashes or hangs if tokio owns main | Designed into M0 (main-thread handoff) |
| Linux GUI build needs WebKitGTK even for terminal use | Binary won't start on minimal systems | Separate musl `headless` artifact; `install.sh` picks it when libs are missing |
| macOS firewall re-prompts after each upgrade (unsigned) | Annoyance; blocked inbound if denied | Document; `doctor` checks reachability |
| Endpoint security flags the unsigned listener | Tool blocked | Allow-list request; checksums published |
| Client isolation on office Wi-Fi | Unusable on that network | `doctor` detects it; never bypass |
| Browser restrictions on non-secure-context HTTP pages | Features unavailable | UI deliberately avoids secure-context APIs; tested in M1/M2 |
| Webview differences (WebKit / WebKitGTK / WebView2) | Per-platform UI bugs | Shared components tested on each in M8/M9 |
| `async_zip` Zip64 maturity | ZIP bugs > 4 GB | M3 spike; `zip` crate fallback |
| No mac `--ui` E2E automation | GUI regressions | Thin command layer + integration tests + manual checklist |

**No open decisions remain.**

---

## 17. Next Step
Phase-by-phase implementation prompts: [`docs/prompts/`](docs/prompts/README.md). Agent conventions: [`AGENTS.md`](AGENTS.md). Progress log: [`docs/PROGRESS.md`](docs/PROGRESS.md).

Start M0: install the Rust toolchain (`rustup`), then scaffold the Cargo workspace (`core`, `server`, `client`, `gui`, `cli`), `web/` with three Vite entries, the `--ui` main-thread handoff, and macOS CI.
