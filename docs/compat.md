# Browser compatibility matrix

Legend: ✅ verified · 🤖 verified by automated test against the server only (no real browser) · ⬜ not yet tested (manual follow-up) · ❌ broken

The server side of every column below (cookie flags, Range/206/416, If-Range, HEAD, 304) is covered by `crates/server/tests/{api,files}.rs`. The M2 explorer is additionally covered by Playwright (Chromium, WebKit, iPhone 14 emulation) + axe accessibility checks. The columns that need a real browser are **manual** and have not been run by the agent.

| Browser / OS | Opens URL | Session OK | Browse | Download | Resume after drop | Video seek (Range) | Notes |
|---|---|---|---|---|---|---|---|
| Chrome (macOS) | ⬜ | ⬜ | ⬜ | ⬜ | ⬜ | ⬜ | |
| Safari (macOS) | ⬜ | ⬜ | ⬜ | ⬜ | ⬜ | ⬜ | Cookie `SameSite=Strict` + plain HTTP on a private IP: confirm the session cookie is kept |
| Firefox (macOS) | ⬜ | ⬜ | ⬜ | ⬜ | ⬜ | ⬜ | |
| Edge (macOS) | ⬜ | ⬜ | ⬜ | ⬜ | ⬜ | ⬜ | |
| Chrome (Linux) | ⬜ | ⬜ | ⬜ | ⬜ | ⬜ | ⬜ | v1.1: manual |
| Firefox (Linux) | ⬜ | ⬜ | ⬜ | ⬜ | ⬜ | ⬜ | v1.1: manual |
| iOS Safari | ⬜ | ⬜ | ⬜ | ⬜ | ⬜ | ⬜ | Large downloads need the Files-app download manager; no resume expected |
| Android Chrome | ⬜ | ⬜ | ⬜ | ⬜ | ⬜ | ⬜ | |
| Automated: Playwright Chromium (desktop) | ✅ | ✅ | ✅ | ✅ | ⬜ | ✅ (audio WAV seek) | `web/e2e/*.spec.ts` via `npm --prefix web run test:e2e` |
| Automated: Playwright WebKit (desktop) | ✅ | ✅ | ✅ | ✅ | ⬜ | ✅ | same suite; stands in for Safari engine, not for Safari itself |
| Automated: Playwright iPhone 14 emulation (WebKit) | ✅ | ✅ | ✅ | ⬜ | ⬜ | ⬜ | `mobile.spec.ts`: no horizontal scroll, 44 px targets, drawer, card layout. **Emulation only — a real iOS Safari run is still pending** |
| Server protocol behaviour | 🤖 | 🤖 | 🤖 | 🤖 | 🤖 (Range/If-Range) | 🤖 (Range) | |

## Linux sender (v1.1)

The receiver pages are the same whatever the sender runs on, so the browser rows above apply to a Linux sender. New in
v1.1 is the sender side. The server tests do not depend on the sender OS, but the Linux-specific behaviour (non-UTF-8
and case-sensitive names, `O_NOFOLLOW`, firewall detection, flavour selection) has only been compiled and fixture-tested
on a Mac. The checks are listed in [`docs/manual-tests/linux.md`](manual-tests/linux.md), including the cross transfers
(Linux sender to a Mac browser, Mac sender to `alchemydrop get` on Linux). The cross transfers have not been run.

Container evidence (2026-12-22, podman aarch64 Debian 12 / Alpine 3.20 VM, not bare metal, no browser involved): on a
Linux file system the server tests for non-UTF-8 names, case-only siblings, hidden/symlink exclusion and `O_NOFOLLOW`
ran and pass (🤖 level, same as the other server rows); `alchemydrop get` between two Linux containers is byte-identical
over HTTP and over `--tls` with the pinned fingerprint and resumes after `kill -9`. This says nothing about any browser
cell above, the WebKitGTK window, a real LAN or x86_64.

## Windows sender (v1.2)

The receiver pages do not depend on the sender, so the browser rows above apply to a Windows sender as well. New in v1.2
is the sender side. The server tests do not depend on the sender OS, but the Windows-specific behaviour (name rules,
junction and cloud-placeholder handling, 8.3 names, `SO_EXCLUSIVEADDRUSE`, Defender Firewall guidance, WebView2) has
only been compiled and fixture-tested on a Mac. Edge and Chrome on Windows as *receivers* are ordinary Chromium and need
no special code; both are still unticked in the table above. The checks, including cross transfers in all four
directions between Windows and macOS or Linux, are in [`docs/manual-tests/windows.md`](manual-tests/windows.md). None
has been run yet.

| Browser / OS | Opens URL | Session OK | Browse | Download | Resume after drop | Video seek (Range) | Notes |
|---|---|---|---|---|---|---|---|
| Edge (Windows 11) | ⬜ | ⬜ | ⬜ | ⬜ | ⬜ | ⬜ | v1.2: manual |
| Chrome (Windows 11) | ⬜ | ⬜ | ⬜ | ⬜ | ⬜ | ⬜ | v1.2: manual |
| Firefox (Windows 11) | ⬜ | ⬜ | ⬜ | ⬜ | ⬜ | ⬜ | v1.2: manual |

## Status for v1.0

**Not all rows could be filled for v1.0.** The M7 phase was done without access to real browsers or a phone, so every
manual cell above (and in the HTTPS table) is still unticked; the automated rows (server protocol, Playwright
Chromium/WebKit/iPhone emulation, rustls client, `alchemydrop get`) are current. Filling the manual cells is a
release-checklist item, not something the automated gate can do: follow the "Things to check" list at the end of
this file in Chrome, Safari, Firefox, iOS Safari and Android Chrome, then tick the cells and note anything that
differs. `docs/PROGRESS.md` lists this as an open v1.0 follow-up.

## HTTPS (`share --tls`, self-signed certificate)

Server side (TLS 1.3 only, no HTTP on the port, `Secure` cookie, no HSTS, session resumption) is covered by `crates/server/tests/tls.rs` with a rustls client; `alchemydrop get` pinning is covered by `crates/client/tests` and `crates/cli/tests/get.rs`. **No real browser has been tried against the self-signed certificate; every browser cell below is a manual follow-up.**

| Client | Certificate warning shown | Exception can be accepted | Session cookie kept (`Secure`) | Browse | Download | Notes |
|---|---|---|---|---|---|---|
| Chrome (macOS) | ⬜ | ⬜ | ⬜ | ⬜ | ⬜ | |
| Safari (macOS) | ⬜ | ⬜ | ⬜ | ⬜ | ⬜ | `SameSite=Strict` + `Secure` + a certificate exception: confirm the cookie is kept |
| Firefox (macOS) | ⬜ | ⬜ | ⬜ | ⬜ | ⬜ | |
| iOS Safari | ⬜ | ⬜ | ⬜ | ⬜ | ⬜ | Fingerprint comparison needs the certificate details view |
| Android Chrome | ⬜ | ⬜ | ⬜ | ⬜ | ⬜ | |
| `alchemydrop get` (macOS, loopback) | n/a | n/a (pinned) | n/a (bearer session) | n/a | 🤖 | `crates/cli/tests/get.rs` |
| `alchemydrop get` (second machine over Wi-Fi) | n/a | n/a | n/a | n/a | ⬜ | manual: pin from the link, 5 GB folder, Wi-Fi toggle mid-way |
| rustls test client (TLS 1.3) | 🤖 | n/a | 🤖 | n/a | 🤖 | TLS 1.2 client is rejected |

## Things to check while filling this in
- The URL fragment (`#k=…`) is read once and removed with `history.replaceState`; confirm it is gone from the address bar and history.
- `Set-Cookie: ad_sid_<id>=…; HttpOnly; SameSite=Strict; Path=/` is accepted on `http://192.168.x.x` (non-secure context).
- Chrome "Resume" after toggling Wi-Fi mid-download (needs the strong `ETag`/`Last-Modified` validators the server sends).
- Safari does not warn about plain HTTP to a private address; Chrome may show "Not secure".
- 10 GB download: `shasum -a 256` on both sides matches.
- With `--tls`: the browser warns about the certificate; the fingerprint shown in the certificate viewer equals the one on the sender's screen (`alchemydrop cert show`).
