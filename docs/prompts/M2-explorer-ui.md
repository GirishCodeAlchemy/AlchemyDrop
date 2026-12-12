# Phase M2 — Receiver Explorer UI (browse, select, search, sort, preview)

> Paste this entire file into a fresh agent session at the repo root.
> Prerequisites: M1 merged. Can run in parallel with M3 (coordinate on `server::dto` changes; regenerate types after rebasing).

---

## Role
You are a senior frontend engineer with strong UX, accessibility, and performance instincts, comfortable adding small Rust endpoints. You're building the product's face: it must feel like a real file manager, run smoothly with 50k-entry folders, and work on an iPhone.

## Read first (mandatory)
1. `AGENTS.md` (binding, especially §2.8 non-secure context and §6 web conventions).
2. `plan.md`: §6.1, §8, §10.1 (XSS row), §10.3.
3. `docs/PROGRESS.md`, `docs/compat.md`.
4. Target look (from the product brief):
   ```
   AlchemyDrop                                   ● Connected
   Shared files from Office-Laptop-01
   [ Search files and folders...            ]
   Shared files · 12 items · 3 folders
   ▢ 📁 Project Documents     8 files · 125 MB   Folder
   ▢ 📁 Presentations         4 files · 68 MB    Folder
   ▢ 📄 Annual_Report.pdf     24 MB · PDF        File
   ▢ 📊 Financial_Data.xlsx   5 MB · Excel       File
                                        [ Download selected ]
   ```

## Objective
Replace the M1 minimal page with a polished receiver explorer. Add the backend pieces it needs: a background **search index** and the **preview** endpoint. Downloads in this phase cover single files (direct) and multiple files ("download separately"). The "Download as ZIP" button is wired to the M3 endpoint behind a feature check (`/api/s/:id/info` → `features.zip`), and stays hidden until M3 lands.

## Scope
**In:** explorer UI (all features below), `core::vfs` search index, `GET /search`, `GET /preview`, `info.features`, design system (tokens, components), a11y, responsive layout, Playwright E2E.
**Out:** ZIP generation (M3), SSE progress panel (M3 provides events; M2 builds the panel UI against a mocked stream and hides it until `features.progress`), password/expiry UI beyond the unlock form (M4).

## Contracts

### Backend additions
- `ShareInfo.features: { zip: bool, progress: bool, search: bool, preview: bool }`.
- **Search index (`core::vfs::index`):**
  - Built in a background blocking task when the share is created. It walks roots with `is_shareable` filtering, **never follows symlinks**, and stores `(vpath, lowercase name, kind, size, mtime)` compactly (interned path segments or a parent-index tree; target ≤ 100 B/entry).
  - Cap 1,000,000 entries (configurable). Above the cap: `index_state = "partial"` and search falls back to a bounded live walk (time budget 2 s, `truncated: true`).
  - It's refreshed lazily. A listing of a directory whose mtime differs from the indexed one updates that directory's entries. There's no FS watcher in v1.
  - `GET /api/s/:id/search?q=&path=&limit=200` → `SearchResponse { query, results: Entry[], truncated: bool, index_state: "building"|"ready"|"partial" }`. Matching is case-insensitive substring on the name; results under `path` only; ranking is exact name → prefix → substring, then shorter path first. `q` length 1–128.
- **Folder sizes:** the index aggregates recursive size and file count per directory. `Entry.size` and `Entry.child_count` for directories are filled from the index when ready (`null` while building).
- **Preview:** `GET /api/s/:id/preview?path=`
  - Allowed: `image/{png,jpeg,gif,webp,avif,bmp}`, `video/{mp4,webm,quicktime}`, `audio/{mpeg,mp4,ogg,wav,flac,webm}`, `application/pdf`, and text (`text/plain` plus known code/text extensions served **as `text/plain; charset=utf-8`**, first 1 MiB, `X-Truncated: true` header if cut).
  - `Content-Disposition: inline`, Range supported (video/audio seeking), `Content-Security-Policy: sandbox; default-src 'none'; img-src 'self'; media-src 'self'` on the response.
  - Everything else (including HTML, SVG, XML, JS) → `415 preview_unsupported`.

### UI feature list (all required)
**Layout & chrome**
- Header: app name, "Shared files from **{host_name}**", connection pill (Connected / Reconnecting / Disconnected, driven by polling `/info` every 10 s; SSE replaces this in M3), expiry countdown if set.
- Toolbar: Back, Forward, Up, breadcrumbs (collapsible on narrow widths), search input, view toggle (list / grid), sort menu.
- Summary line: "12 items · 3 folders" and the total size for the current folder when known.

**Navigation**
- The URL reflects the current folder: `/s/:id/browse/<vpath>` (History API; server serves the SPA for `/s/:id/*`). Browser Back/Forward and refresh work, and links to a folder are shareable (they still need a session).
- Double-click / Enter opens a folder; Backspace / Alt+← goes back; Alt+↑ goes up.

**List**
- Virtualized (`@tanstack/react-virtual`), columns: checkbox, icon by type, name, size, type, modified. Smooth with 50,000 entries (pagination via `next_cursor`, prefetching the next page at 80% scroll).
- Sort by name, size, or date, asc/desc, folders first. Sort state persists in `localStorage` per share.
- Grid view: thumbnail tiles for images (lazy, from `/preview`, `loading="lazy"`, max 200 concurrent decodes), icons otherwise.

**Selection**
- Checkbox per row, click to select, Cmd/Ctrl+click to toggle, Shift+click for a range, Cmd/Ctrl+A for all in the current view, Esc to clear. A folder checkbox means the whole folder.
- Selection persists across navigation (it's a set of vpaths). Selecting a folder implicitly covers its descendants, so selecting a child of an already-selected folder is a no-op, shown as an indeterminate state.
- Sticky selection bar: "3 files · 1 folder · 1.2 GB" (folder sizes from the index; "size calculating…" otherwise) with:
  - **Download**: one file → direct download; otherwise ZIP (hidden until `features.zip`); otherwise disabled with a tooltip.
  - **Download separately** (files only): triggers sequential downloads via hidden `<a download>` clicks, 300 ms apart, max 20 at once. Show the browser's "allow multiple downloads" hint the first time.
  - **Clear**.

**Search**
- Debounced 200 ms, scoped to the current folder (toggle "This folder / Everywhere"). Results show the parent path, and clicking a result navigates to its folder with the item highlighted. Shows the `building`/`partial` state.

**Preview drawer**
- Opens with Space or the eye icon. Image (fit/zoom), video/audio (native controls, seeking), PDF (`<iframe>` to `/preview` with the sandboxed response), text (monospace, max 1 MiB, "truncated" notice). Arrow keys go to the previous/next previewable file. Unsupported types show file details + Download.
- The details panel shows name, size, modified, type, and full vpath, plus SHA-256 if available (endpoint arrives in M3; hide the row until then).

**Downloads panel (UI shell only)**
- A collapsible panel listing downloads triggered in this tab (name, size, state "started in browser"). The real progress/speed/ETA hooks onto `features.progress` in M3, so build the component against a typed mock event stream.

**States**
- Empty folder, loading skeletons, error (retry), share expired/stopped (full-page message), session lost (re-auth via password form or "ask the sender for a new link").

**Responsive / mobile**
- ≥ 1024 px: table. 600–1023: compact table. < 600: card list with a bottom selection bar, long-press to select, and the drawer as a full-screen sheet. Touch targets ≥ 44 px. Test on iOS Safari.

**Accessibility**
- The list uses `role="grid"` with roving tabindex. Arrow keys move, Space toggles selection, Enter opens. Every action has a visible label or `aria-label`. Focus is trapped in the drawer and restored on close. Colour contrast meets WCAG AA. `prefers-reduced-motion` is respected. `lang` and the title are set.

**Visual design**
- Clean, neutral design system in `web/src/shared/ui` (CSS variables for colour/spacing/typography, light + dark via `prefers-color-scheme`). System font stack; **no external fonts or CDNs**. Icons are inline SVG components (a small hand-picked set; a tree-shaken icon library is OK if bundled locally).
- Bundle budget: receiver ≤ 300 KB gzipped (enforced by a `size-limit` or custom check in `npm run build`).

### Code organisation (`web/src`)
```
shared/api/        generated types + typed fetch client (errors mapped to AppError union)
shared/ui/         design tokens + primitives (Button, Checkbox, Menu, Drawer, Toast, Skeleton, EmptyState)
receiver/app/      routes, providers (react-query, store)
receiver/features/ explorer/, selection/, search/, preview/, downloads/, auth/
receiver/lib/      formatters (bytes, dates, relative time), mime → icon/type label, keyboard hooks
```

## Tasks (ordered)
1. Backend: `features` in `info`, the search index + folder aggregates, `/search`, `/preview` (+ tests). Regenerate TS types.
2. Design tokens + primitives + Storybook-lite (a `/dev` route only in `npm run dev`, excluded from production).
3. API client + react-query hooks (`useInfo`, `useList` infinite query, `useSearch`).
4. Router with `/s/:id/browse/*`. Server: SPA fallback for `/s/:id/*` (but not `/api/*`).
5. Explorer list (virtualized) + sorting + grid view.
6. Selection model (pure TS module with unit tests: range select, folder coverage, persistence across navigation).
7. Selection bar + download actions.
8. Search UI.
9. Preview drawer + details panel.
10. Downloads panel shell with mock stream.
11. States, responsive layouts, a11y pass (axe via `@axe-core/playwright`).
12. Playwright E2E against a real `alchemydrop share <fixture>` started by the test harness.
13. Update `docs/compat.md` (mobile rows) and PROGRESS.md.

## Tests (minimum)
- **Rust:** index excludes hidden/symlink entries (reuse the M1 policy fixture); cap → `partial`; ranking order; folder aggregate sizes are correct; preview MIME allow-list; HTML/SVG → 415; text truncation header; preview has a CSP sandbox header; SPA fallback doesn't shadow `/api`.
- **Vitest:** selection model (≥ 15 cases), formatters, keyboard handler, error mapping, the URL ↔ vpath encoding round-trip (unicode, spaces, `#`, `%`, `?`).
- **Playwright** (Chromium + WebKit):
  - unlock with token, then with password
  - navigate 3 levels deep, back/forward/refresh preserve location
  - sort by size desc
  - shift-range select 5 files → selection bar totals correct → "Download separately" triggers 5 downloads (`page.waitForEvent('download')`)
  - search finds a nested file → click → navigates + highlights
  - preview image, text, video (seek via `currentTime`); HTML file shows "unsupported"
  - mobile viewport (iPhone 14 profile): card list, long-press select, bottom bar
  - axe: 0 serious/critical violations on explorer, drawer, unlock
  - 50,000-entry folder: initial render < 1.5 s, scroll to bottom loads all pages, no console errors
- **Lint:** the ESLint secure-context ban rule has a test file proving it fires.

## Acceptance criteria
- [ ] `cargo xtask ci` green; Playwright suite green locally (Chromium + WebKit).
- [ ] Every item in the brief's explorer list works: browse folders, back/forward, select individual/multiple files, select entire folders (selection model; download via ZIP in M3), search by filename, sort by name/size/date, download selected files.
- [ ] iOS Safari manual run: browse, search, preview image/video, download a file.
- [ ] Receiver bundle ≤ 300 KB gzipped (number recorded in PROGRESS.md).
- [ ] 50k-entry folder stays smooth (no jank > 100 ms long tasks during scroll in a Chrome performance trace; record a screenshot in `docs/`).

## Manual verification (human)
1. Share a real project folder; browse it from another laptop and from a phone. Is it intuitive without instructions?
2. Put a `.html` and a `.svg` with `<script>alert(1)</script>` in the share. Confirm preview refuses them and downloading doesn't execute them.

## Non-negotiables
- No secure-context-only APIs (lint-enforced); copy-to-clipboard uses a fallback.
- Never render user-controlled names via `dangerouslySetInnerHTML`.
- No external network requests from the UI (verify in Playwright: block all non-origin requests and assert none were attempted).

## Phase report format
```
## M2 report
Status / Files / Acceptance checklist / Test summary (Vitest, Playwright, axe)
Bundle size (gzipped) / 50k-folder perf numbers / Index memory per entry
Screenshots: docs/screenshots/m2-*.png (desktop, mobile, preview)
Deviations / Follow-ups / Proposed commit message
```
