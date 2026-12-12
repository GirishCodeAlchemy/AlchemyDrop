# Browser compatibility matrix

Legend: ✅ verified · 🤖 verified by automated test against the server only (no real browser) · ⬜ not yet tested (manual follow-up) · ❌ broken

The server side of every column below (cookie flags, Range/206/416, If-Range, HEAD, 304) is covered by `crates/server/tests/{api,files}.rs`. The columns that need a real browser are **manual** and have not been run by the agent.

| Browser / OS | Opens URL | Session OK | Browse | Download | Resume after drop | Video seek (Range) | Notes |
|---|---|---|---|---|---|---|---|
| Chrome (macOS) | ⬜ | ⬜ | ⬜ | ⬜ | ⬜ | ⬜ | |
| Safari (macOS) | ⬜ | ⬜ | ⬜ | ⬜ | ⬜ | ⬜ | Cookie `SameSite=Strict` + plain HTTP on a private IP: confirm the session cookie is kept |
| Firefox (macOS) | ⬜ | ⬜ | ⬜ | ⬜ | ⬜ | ⬜ | |
| Edge (macOS) | ⬜ | ⬜ | ⬜ | ⬜ | ⬜ | ⬜ | |
| iOS Safari | ⬜ | ⬜ | ⬜ | ⬜ | ⬜ | ⬜ | Large downloads need the Files-app download manager; no resume expected |
| Android Chrome | ⬜ | ⬜ | ⬜ | ⬜ | ⬜ | ⬜ | |
| Server protocol behaviour | 🤖 | 🤖 | 🤖 | 🤖 | 🤖 (Range/If-Range) | 🤖 (Range) | |

## Things to check while filling this in
- The URL fragment (`#k=…`) is read once and removed with `history.replaceState`; confirm it is gone from the address bar and history.
- `Set-Cookie: ad_sid_<id>=…; HttpOnly; SameSite=Strict; Path=/` is accepted on `http://192.168.x.x` (non-secure context).
- Chrome "Resume" after toggling Wi-Fi mid-download (needs the strong `ETag`/`Last-Modified` validators the server sends).
- Safari does not warn about plain HTTP to a private address; Chrome may show "Not secure".
- 10 GB download: `shasum -a 256` on both sides matches.
