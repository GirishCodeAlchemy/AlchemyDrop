# AlchemyDrop — Phase Prompts

These are copy-paste prompts for building AlchemyDrop one phase at a time with an AI coding agent (Claude Code / similar).

## How to use
1. Start a **fresh agent session** per phase, in YOLO/write mode at the repo root.
2. Paste the whole phase file (e.g. `M1-share-and-browse.md`) as the first message.
3. The agent must read `AGENTS.md`, `plan.md`, and `docs/PROGRESS.md` first. Every prompt says so.
4. Let it work through the ordered tasks. It must run `cargo xtask ci` and meet every acceptance criterion before declaring done.
5. Review the diff and the "Phase report" the agent outputs. Approve the commit.
6. Do the **manual verification** steps listed in the prompt (some need a second laptop or phone).
7. Merge, then start the next phase.

If a phase is too big for one session, tell the agent: *"Do tasks 1–N only, update PROGRESS.md with where you stopped."* Then resume in a new session with the same prompt plus *"Resume from PROGRESS.md."*

## Phase order & dependencies

```mermaid
flowchart LR
    M0[M0 Skeleton] --> M1[M1 Share & browse]
    M1 --> M2[M2 Explorer UI]
    M1 --> M3[M3 ZIP & speed]
    M2 --> M4[M4 AdminService + TUI + dashboard]
    M3 --> M4
    M4 --> M5[M5 --ui window]
    M4 --> M6[M6 --tls + get]
    M5 --> M7[M7 Hardening & v1.0 macOS]
    M6 --> M7
    M7 --> M8[M8 Linux v1.1]
    M8 --> M9[M9 Windows v1.2]
```

M2 and M3 can run in parallel on separate branches. So can M5 and M6.

| File | Phase | Est. |
|---|---|---|
| [M0-skeleton.md](M0-skeleton.md) | Workspace, single binary, three launch modes, CI | 3–4 d |
| [M1-share-and-browse.md](M1-share-and-browse.md) | Share model, VFS sandbox, auth, file streaming + Range | 1 wk |
| [M2-explorer-ui.md](M2-explorer-ui.md) | Receiver file explorer, search, preview | 1 wk |
| [M3-zip-and-performance.md](M3-zip-and-performance.md) | Streaming ZIP, metering/SSE, throughput & memory | 1 wk |
| [M4-admin-service-tui-dashboard.md](M4-admin-service-tui-dashboard.md) | AdminService, ratatui, loopback dashboard, password/expiry/stop | 1 wk |
| [M5-native-window.md](M5-native-window.md) | Tauri `--ui` window | 1 wk |
| [M6-tls-and-get.md](M6-tls-and-get.md) | Optional HTTPS, receiver CLI with pinning/resume | 1 wk |
| [M7-hardening-release-macos.md](M7-hardening-release-macos.md) | doctor, fuzzing, security review, install.sh, v1.0 | 3–4 d |
| [M8-linux.md](M8-linux.md) | Linux GUI + headless builds, v1.1 | 4–5 d |
| [M9-windows.md](M9-windows.md) | Windows build, v1.2 | 1 wk |

## Prompt structure (every phase)
`Role` → `Read first` → `Objective` → `Scope (in/out)` → `Contracts` → `Tasks (ordered)` → `Tests` → `Acceptance criteria` → `Manual verification` → `Non-negotiables` → `Phase report format`.
