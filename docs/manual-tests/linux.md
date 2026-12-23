# Manual test matrix: Linux (v1.1)

**Status: partly run, in containers only.** M8 was written on a Mac (arm64). On 2026-12-22 the headless/CLI parts
were run in podman containers (aarch64 Debian 12 and Alpine 3.20 on a Linux VM on the Mac, **not bare metal, no
desktop, no browser, no second physical device, no real LAN, no systemd**). Cells and checks that were run there are
marked `ok*` or `[x]*` (the star means "container only"); everything else is still open and needs real machines. Mark
a failure with a cross and add a workaround or a follow-up under "Results and findings". x86_64 was not tested.

Legend: `[ ]` not tested, `ok` passed on a real machine, `ok*` passed in a container only, `FAIL` broken (explain
below), `n/a` not applicable.

## Matrix

| Distro | DE / session | Flavour | share (TUI) | --browser | --ui | DnD | Picker | get | --tls | Keep-awake |
|---|---|---|---|---|---|---|---|---|---|---|
| Ubuntu 22.04 | GNOME / Wayland | gui | [ ] | [ ] | [ ] | [ ] | [ ] | [ ] | [ ] | [ ] |
| Ubuntu 24.04 | GNOME / X11 | gui | [ ] | [ ] | [ ] | [ ] | [ ] | [ ] | [ ] | [ ] |
| Fedora 40 | KDE / Wayland | gui | [ ] | [ ] | [ ] | [ ] | [ ] | [ ] | [ ] | [ ] |
| Debian 12 server | none | headless | [ ] (`--no-tui` ok*) | n/a | ok* (fallback) | n/a | n/a | ok* | ok* | ok* (no-logind warning only; real inhibitor [ ]) |
| Ubuntu arm64 (Raspberry Pi 5 or a cloud VM) | none | headless | [ ] | [ ] | [ ] (fallback) | n/a | n/a | [ ] | [ ] | [ ] |
| Alpine 3.20 container | none | headless | [ ] (`--no-tui` ok*) | n/a | [ ] (fallback) | n/a | n/a | ok* | ok* | n/a (no logind) |

Extra rows worth a run when a machine is at hand: Fedora GNOME / Wayland (gui), Ubuntu KDE / X11 (gui), WSL2 Ubuntu
(headless; expect the WSL warning from `doctor`).

## Setup for every machine

1. Install the release the way a user would: `sh install.sh` (check the line saying which flavour it chose and why), or
   `--gui` / `--headless` to force one. Record `alchemydrop --version`.
2. Make a test folder: a few small files, one 2 GB file (`truncate -s 2G big.bin` is sparse; use `dd if=/dev/urandom
   of=big.bin bs=1M count=2048` for a real one), a `.hidden` file, a symlink, `Report.txt` and `report.txt`, and a file
   with a non-UTF-8 name: `touch "$(printf 'caf\351.txt')"`.
3. Have a second device (a phone, and a Mac with a browser) on the same Wi-Fi or wired network.

## Per-cell checks

### share (TUI), `--browser`
- [ ] `alchemydrop share <folder>` prints the link and QR, the phone or Mac browser opens it, browses and downloads.
- [x]* The hidden file and the symlink are not served (checked with `get` and `get --dry-run`; the browser listing was only covered by the Rust tests, which ran on Linux). `Report.txt` and `report.txt` are separate files on the sender (Rust tests, Linux).
- [x]* The non-UTF-8 file downloads byte-exact (SHA-256 identical via `get`; the Linux-only Rust tests list it with a replacement character and name the ZIP entry `caf%E9.txt`, checked with Python's `zipfile`). No browser was used.
- [ ] `--browser` opens the dashboard with `xdg-open`. With `DISPLAY` and `WAYLAND_DISPLAY` unset (an SSH session) it
      prints the dashboard address instead and does not fail.

### `--ui` (gui flavour)
- [ ] `alchemydrop share <folder> --ui` opens the native window (WebKitGTK) with QR and link. Closing it exits with 0.
- [ ] The rest of `docs/manual-tests/ui.md` applies, except the macOS-only lines (Cmd+Q, Dock icon).
- [ ] The window and taskbar show the AlchemyDrop icon.
- [x]* Headless build or no display: prints `--ui unavailable: ...; falling back to --browser`, keeps serving (`scripts/smoke-test.sh --ui-fallback`, headless musl binary and GUI binary without `DISPLAY`, Debian 12 container).

### DnD and Picker
- [ ] Dragging a folder from Nautilus (GNOME) or Dolphin (KDE) shows the overlay and creates a share (X11 and Wayland).
- [ ] If DnD does nothing under Wayland: record the compositor, then retry with `GDK_BACKEND=x11`.
- [ ] "Choose folders..." and "Choose files..." open the native dialog (GTK, or the portal under Flatpak-style setups).

### get
- [ ] Mac sender, Linux `alchemydrop get <url> -o out`: byte-identical, SHA-256 verified.
- [x]* Linux sender, Linux `get`: the non-UTF-8 name is saved as `caf%E9.txt`. **`Report.txt` and `report.txt` do NOT both arrive:** `get` reports "another file maps to the same name on this computer" for the second one and exits 7 (by design of `client::engine`, see the PROGRESS finding); the other files arrive. (Debian to Alpine and Alpine to Debian, 4 GiB and 64 MiB files, SHA-256 identical.)
- [x]* Kill `get` with `kill -9` mid-way and rerun: it resumes (4 GiB file; the rerun fetched the remaining 1.3 GB; result SHA-256 identical).

### --tls
- [ ] `share --tls`; a browser shows the self-signed warning and then downloads (untested). [x]* `get` with the `&fp=` link works
      without `--insecure-accept-any-cert`, and a link with the fingerprint removed is refused (Alpine sender, Debian receiver).

### Keep-awake
- [ ] During a download `systemd-inhibit --list` shows an `alchemydrop` lock (what: idle/sleep). It disappears when the
      transfer ends.
- [x]* Without logind (Debian 12 container, no D-Bus): a single warning is logged (`could not keep the computer awake ... only logged once`), sharing is unaffected. Alpine was not checked separately; the `systemd-inhibit --list` check above needs a real systemd host.

## Mac and Linux cross transfers (acceptance)
- [ ] Linux sender to a Mac browser receiver: single file, folder ZIP, a 2 GB file with the download paused and resumed.
- [ ] Mac sender to Linux `alchemydrop get`: folder, resumable.

## doctor on Linux
- [ ] ufw active, port closed: `doctor` warns and prints `sudo ufw allow 47800/tcp`; it **did not change** `ufw status`
      (compare before and after). Not possible in an unprivileged container (`ufw enable` fails). firewalld, in a container with the real `firewalld` and `firewall-cmd`: [x]* running with 47800/tcp closed gives the warning and the `sudo firewall-cmd --add-port=47800/tcp` command, open gives ok, not running and no-D-Bus are reported, and `firewall-cmd --list-all` was identical before and after `doctor`.
- [x]* ufw as a normal user (uid 1000, real ufw 0.36.2): reports that the rules need root, prints `sudo ufw status` and the allow command, without failing. Also: ufw inactive is reported as inactive; `ufw status` failing (container: "problem running sysctl") is reported as "could not read".
- [ ] Missing WebKitGTK 4.1 (`sudo apt remove libwebkit2gtk-4.1-0` on a test box): the gui build prints the library
      error; `doctor` names the package to install; the headless build is unaffected.
- [ ] WSL2: `doctor` shows the WSL warning. (Only the fixture test ran; the containers are not WSL, and `doctor` correctly showed no WSL warning there.)
- [x]* `doctor --json` has schema `1` and the Linux check ids (`webkitgtk` and the firewall check; verified by `smoke-test.sh` on the musl and GUI binaries). `wsl` only appears under WSL.

## Installer on real hosts
- [ ] Ubuntu 22.04 desktop: picks gui. Same box over SSH (no `DISPLAY`): picks headless and says why.
- [ ] Ubuntu 20.04 (glibc 2.31): picks headless and says why. `--gui` there fails with the glibc message from the loader.
- [ ] Alpine: picks headless. Raspberry Pi OS 64-bit without a desktop: headless aarch64.
- [ ] Checksum failure is detected (edit one byte of the tarball) and nothing is installed.

## Release artifacts (after the `v1.1.0-rc.1` dry run)
- [ ] Four Linux archives plus the macOS one, `SHA256SUMS`, `install.sh` are attached to the draft release.
- [x]* `file` and `ldd` on the aarch64 headless binary (built locally, not a release artifact): "statically linked" / "not a dynamic executable" (`cargo xtask verify-static`). x86_64 not built.
- [ ] `ldd` on the gui binary lists `libwebkit2gtk-4.1`; `objdump -T | grep GLIBC_ | sort -V | tail -1` is 2.35 or lower.
- [x]* The locally built aarch64 headless binary runs on `debian:12` and `alpine:3.20` (`--version`, `doctor`, share and `get`). The `verify-headless` workflow job itself has not run.

## Results and findings
<!-- date, machine, what failed, workaround, follow-up -->
- 2026-12-22 · podman aarch64 Debian 12 / Alpine 3.20 VM (not bare metal) · Rust tests: 537 passed, 0 failed on Debian 12 aarch64 (`--all-features`, GUI crate included); clippy clean.
- 2026-12-22 · **FAIL, fixed:** `alchemydrop get <http link>` died with "could not create the HTTP client: builder error" on Debian 12 without `ca-certificates`. Fix: empty-root TLS config for `http` (`pin::plain_http_config`), test `crates/client/tests/no_ca_bundle.rs`. Verified again in the bare container afterwards.
- 2026-12-22 · **Finding:** `get` refuses the second of two case-only siblings on Linux (exit 7). Not changed; see PROGRESS.
- 2026-12-22 · Test bug fixed: `non_utf8_file_names_round_trip_over_http` picked the wrong directory on Linux.
- 2026-12-22 · Not covered by the container run: everything with a desktop (`--ui` window, DnD, picker, `xdg-open`), browsers, Wayland/X11, real logind, WSL2, Ubuntu/Fedora, x86_64, the installer on real hosts, the Mac and Linux cross transfers, benchmarks.
