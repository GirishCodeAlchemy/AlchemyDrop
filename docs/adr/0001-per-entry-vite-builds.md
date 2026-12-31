# ADR 0001 — One Vite build per web entry (instead of a single multi-page build)

- Status: accepted (M0)
- Deviates from: AGENTS.md §6 ("Vite multi-page build → `web/dist/{receiver,admin,desktop}`")

## Context
The three bundles are served from different URL roots:

| Bundle | Served by | Asset base |
|---|---|---|
| receiver | LAN listener | `/` (`/assets/*`) |
| admin | loopback listener | `/admin/` (`/admin/assets/*`) |
| desktop | Tauri custom protocol | `./` |

A single Vite multi-page build has exactly one `base`, so it cannot emit correct asset URLs for all
three. Post-processing the HTML afterwards would be fragile.

## Decision
`web/vite.config.ts` selects the entry from Vite's `--mode` (`receiver | admin | desktop`). Each entry
has its own root (`web/src/<entry>/index.html`), base and output directory (`web/dist/<entry>`).
`npm run build` runs the three builds in sequence. Shared code lives in `web/src/shared`
(alias `@shared`).

## Consequences
- Output layout is exactly as specified: `web/dist/{receiver,admin,desktop}/`.
- Shared chunks are duplicated per bundle (~70 KB gzipped React runtime each in M0). The receiver
  budget (< 300 KB gzipped) is tracked from M2 onwards.
- Adding a fourth entry means adding one mode to `BASES` in `vite.config.ts` and one `build:*` script.
