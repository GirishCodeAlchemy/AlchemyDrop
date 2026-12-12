# Phase M8 — v1.1 Linux

> Paste this entire file into a fresh agent session at the repo root.
> Prerequisites: v1.0.0 (M7) released. Platform focus: **Linux** (Ubuntu 22.04+/Debian 12, Fedora 39+; x86_64 + aarch64).

---

## Role
You are a Linux platform engineer. You'll bring AlchemyDrop to Linux with feature parity, two build flavours (GUI and fully static headless), and Linux-correct behaviour for hidden files, power management, firewalls, and webviews.

## Read first (mandatory)
1. `AGENTS.md` (binding).
2. `plan.md`: §10.3, §10.6, §13.1–§13.3, §16 (Linux WebKitGTK risk).
3. `docs/PROGRESS.md` (v1.0 follow-ups tagged Linux), `docs/compat.md`, `docs/security-review-v1.0.md`.

## Objective
Ship **v1.1.0** with:
- `alchemydrop-<ver>-linux-{x86_64,aarch64}.tar.gz`: GUI build (glibc, built on Ubuntu 22.04, needs WebKitGTK 4.1 + GTK3 at runtime).
- `alchemydrop-headless-<ver>-linux-{x86_64,aarch64}-musl.tar.gz`: static binary, no GUI (`--ui` falls back).
- `install.sh` that picks the right flavour automatically.
- The full test matrix passing on Ubuntu and Fedora (GNOME + KDE for `--ui`; X11 + Wayland).

## Scope
**In:** Linux-specific code in `core::platform::linux`, the build matrix (incl. cross/aarch64), install.sh flavour detection, keep-awake on Linux, `doctor` Linux checks, the WebKitGTK UI verification, docs.
**Out:** `.deb`/`.rpm`/AppImage/Flatpak packaging (not in v1; revisit only if requested).

## Contracts & tasks

### 1. Platform behaviour (`core::platform::linux`)
- Hidden: name starts with `.` + the junk list (no hidden flag on Linux). Confirm `is_shareable` tests run on Linux CI (they should since M1; extend them with Linux-specific junk such as `.directory`, `.Trash-*`, `lost+found` → treat `lost+found` as excluded).
- `O_NOFOLLOW` + `(dev, inode)` recheck: already implemented; verify it on ext4, btrfs, xfs, and tmpfs (CI uses ext4/tmpfs; document others).
- Read hint: `posix_fadvise(POSIX_FADV_SEQUENTIAL)` (present since M3; verify it's active).
- Filesystem quirks: non-UTF-8 filenames. Decide and implement: show them using lossy display names but keep the raw `OsString` bytes for resolution through a reversible encoding in the vpath (e.g. percent-encoding of invalid bytes). Add tests. Record the decision in an ADR.
- Case-sensitive filesystems: two names differing only in case must both be listable and downloadable; ZIP output keeps both (note that macOS/Windows receivers may collide on extraction; document it).

### 2. Power & environment
- Keep-awake via the `keepawake` crate's Linux backend (systemd-logind inhibitor over D-Bus). If unavailable (no systemd / no D-Bus session in headless), warn once and continue.
- `--ui` on Wayland and X11: verify the Tauri window, drag-and-drop from Nautilus/Dolphin, and the native file picker (xdg-desktop-portal / GTK). If DnD doesn't deliver paths under some compositors, document it and keep the picker as the reliable path.
- Browser opening (`--browser`) via `xdg-open`, through the `opener`/`webbrowser` crate; handle the missing-`xdg-open` case gracefully (print the URL).

### 3. `doctor` (Linux additions)
- Firewall detection (read-only): `ufw status` (if present, and only if runnable without sudo; otherwise "unknown, run `sudo ufw status`"), `firewall-cmd --state` / `--list-ports`. Suggest the exact command to allow `47800/tcp` but **never run it**.
- WebKitGTK presence for the GUI flavour (dlopen check or `ldconfig -p` lookup). If missing, suggest installing `libwebkit2gtk-4.1-0` (Debian/Ubuntu) / `webkit2gtk4.1` (Fedora), or switching to the headless build.
- Detect running under WSL (`/proc/version` contains `microsoft`) → warn that WSL networking (NAT) usually prevents LAN sharing; recommend the native Windows build (v1.2).

### 4. Builds
- **GUI flavour:** built on `ubuntu-22.04` runners (glibc 2.35 baseline) for x86_64. aarch64 via `ubuntu-22.04-arm` runners if available, otherwise `cross` with a Docker image containing the arm64 WebKitGTK dev packages (document whichever is used).
- **Headless flavour:** `x86_64-unknown-linux-musl` and `aarch64-unknown-linux-musl`, `--no-default-features --features tls`. Must be fully static: verify with `file` and `ldd` ("not a dynamic executable"). rustls with `aws-lc-rs` needs a C toolchain for musl. Verify it builds, or switch the provider to `ring` for the musl flavour only if necessary (record in an ADR).
- Release workflow: add the four Linux artifacts + update `SHA256SUMS`.
- Binary smoke test in CI for each artifact: run `--version`, `doctor --json`, and `share` on a fixture, then fetch `/healthz`.

### 5. `install.sh` flavour selection
- On Linux: if `--headless` or `--gui` is passed, honour it. Otherwise pick GUI if `ldconfig -p | grep -q libwebkit2gtk-4.1` (or the equivalent lookup) **and** `$DISPLAY`/`$WAYLAND_DISPLAY` is set; else headless. Print which flavour was chosen and why.

### 6. Test matrix
Create `docs/manual-tests/linux.md` and fill it in:
| Distro | DE / session | Flavour | share (TUI) | --browser | --ui | DnD | Picker | get | --tls | Keep-awake |
|---|---|---|---|---|---|---|---|---|---|---|
| Ubuntu 22.04 | GNOME / Wayland | gui | | | | | | | | |
| Ubuntu 24.04 | GNOME / X11 | gui | | | | | | | | |
| Fedora 40 | KDE / Wayland | gui | | | | | | | | |
| Debian 12 server | – | headless | | n/a | fallback | n/a | n/a | | | |
| Ubuntu (arm64, e.g. Raspberry Pi 5 / cloud VM) | – | headless | | | | | | | | |

### 7. Docs
Linux sections in the README + `docs/user-guide/troubleshooting.md` (firewalls, WebKitGTK, Wayland DnD, WSL). CHANGELOG `1.1.0`.

## Tests (minimum)
- All existing tests green on Linux CI (both flavours where applicable).
- New: non-UTF-8 filename round-trip (list → download → bytes match); case-sensitive siblings; Linux junk exclusions; `doctor` Linux checks with injected command outputs; musl binary static-ness check; headless `--ui` fallback.
- Benchmarks on Linux (wired + Wi-Fi) appended to `docs/benchmarks.md`. Same targets as macOS (≥ 90% of `iperf3`, memory ceiling).

## Acceptance criteria
- [ ] `cargo xtask ci` green on macOS + Linux; the release workflow produces 4 Linux artifacts + the macOS one.
- [ ] Headless binaries are verified static and run on Debian 12 minimal and Alpine (smoke).
- [ ] Manual matrix filled; any ❌ has a documented workaround or follow-up.
- [ ] Mac ↔ Linux cross transfers work both directions (Linux sender → Mac browser receiver, Mac sender → Linux `get`).
- [ ] Release `v1.1.0` published (after user confirmation).

## Non-negotiables
- `doctor` never modifies firewall rules; it only suggests commands.
- The headless flavour has zero GUI/WebKit dependencies (checked by `cargo tree` and `ldd` in CI).

## Phase report format
```
## M8 report
Status / Files / Acceptance checklist / Test summary
Artifacts + sizes + static check results
Linux benchmarks vs iperf3 / Manual matrix summary
ADRs added (non-UTF-8 names, musl crypto provider if changed)
Deviations / Follow-ups / Proposed commit message
```
