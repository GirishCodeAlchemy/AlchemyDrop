# Manual test matrix: Linux (v1.1)

**Status: nothing in this file has been run.** M8 was written on a Mac (arm64) with no Linux machine, no Docker
and no second device. The Linux code was compiled for `x86_64-unknown-linux-gnu` and `-musl` (`cargo check` and
`clippy`, with a stand-in C compiler for the C part of `aws-lc-sys`) and its logic was tested with fixtures. Every cell
below is therefore open. Fill it in on real machines; mark a failure with a cross and add a workaround or a follow-up
under "Results and findings".

Legend: `[ ]` not tested, `ok` passed, `FAIL` broken (explain below), `n/a` not applicable.

## Matrix

| Distro | DE / session | Flavour | share (TUI) | --browser | --ui | DnD | Picker | get | --tls | Keep-awake |
|---|---|---|---|---|---|---|---|---|---|---|
| Ubuntu 22.04 | GNOME / Wayland | gui | [ ] | [ ] | [ ] | [ ] | [ ] | [ ] | [ ] | [ ] |
| Ubuntu 24.04 | GNOME / X11 | gui | [ ] | [ ] | [ ] | [ ] | [ ] | [ ] | [ ] | [ ] |
| Fedora 40 | KDE / Wayland | gui | [ ] | [ ] | [ ] | [ ] | [ ] | [ ] | [ ] | [ ] |
| Debian 12 server | none | headless | [ ] | n/a | [ ] (fallback) | n/a | n/a | [ ] | [ ] | [ ] |
| Ubuntu arm64 (Raspberry Pi 5 or a cloud VM) | none | headless | [ ] | [ ] | [ ] (fallback) | n/a | n/a | [ ] | [ ] | [ ] |
| Alpine 3.20 container | none | headless | [ ] | n/a | [ ] (fallback) | n/a | n/a | [ ] | [ ] | n/a (no logind) |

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
- [ ] The hidden file and the symlink are not listed. `Report.txt` and `report.txt` both are, as separate files.
- [ ] The non-UTF-8 file is listed with a replacement character in its name, downloads, and `cmp` against the original
      is identical. Downloading the folder as a ZIP names the entry `caf%E9.txt`.
- [ ] `--browser` opens the dashboard with `xdg-open`. With `DISPLAY` and `WAYLAND_DISPLAY` unset (an SSH session) it
      prints the dashboard address instead and does not fail.

### `--ui` (gui flavour)
- [ ] `alchemydrop share <folder> --ui` opens the native window (WebKitGTK) with QR and link. Closing it exits with 0.
- [ ] The rest of `docs/manual-tests/ui.md` applies, except the macOS-only lines (Cmd+Q, Dock icon).
- [ ] The window and taskbar show the AlchemyDrop icon.
- [ ] Headless build or no display: prints `--ui unavailable: ...; falling back to --browser`, keeps serving.

### DnD and Picker
- [ ] Dragging a folder from Nautilus (GNOME) or Dolphin (KDE) shows the overlay and creates a share (X11 and Wayland).
- [ ] If DnD does nothing under Wayland: record the compositor, then retry with `GDK_BACKEND=x11`.
- [ ] "Choose folders..." and "Choose files..." open the native dialog (GTK, or the portal under Flatpak-style setups).

### get
- [ ] Mac sender, Linux `alchemydrop get <url> -o out`: byte-identical, SHA-256 verified.
- [ ] Linux sender, Linux `get`: the non-UTF-8 name is saved as `caf%E9.txt`; `Report.txt` and `report.txt` both arrive.
- [ ] Kill `get` with `kill -9` mid-way and rerun: it resumes.

### --tls
- [ ] `share --tls`; a browser shows the self-signed warning and then downloads; `get` with the `&fp=` link works
      without `--insecure-accept-any-cert`.

### Keep-awake
- [ ] During a download `systemd-inhibit --list` shows an `alchemydrop` lock (what: idle/sleep). It disappears when the
      transfer ends.
- [ ] Without logind (container, Alpine): a single warning is logged, sharing is unaffected.

## Mac and Linux cross transfers (acceptance)
- [ ] Linux sender to a Mac browser receiver: single file, folder ZIP, a 2 GB file with the download paused and resumed.
- [ ] Mac sender to Linux `alchemydrop get`: folder, resumable.

## doctor on Linux
- [ ] ufw active, port closed: `doctor` warns and prints `sudo ufw allow 47800/tcp`; it **did not change** `ufw status`
      (compare before and after). Same for firewalld with `firewall-cmd --list-ports`.
- [ ] ufw as a normal user: reports "unknown" and asks for `sudo ufw status`, without failing.
- [ ] Missing WebKitGTK 4.1 (`sudo apt remove libwebkit2gtk-4.1-0` on a test box): the gui build prints the library
      error; `doctor` names the package to install; the headless build is unaffected.
- [ ] WSL2: `doctor` shows the WSL warning.
- [ ] `doctor --json` has the Linux check ids (`webkitgtk`, `wsl`, the firewall detail) and schema `1`.

## Installer on real hosts
- [ ] Ubuntu 22.04 desktop: picks gui. Same box over SSH (no `DISPLAY`): picks headless and says why.
- [ ] Ubuntu 20.04 (glibc 2.31): picks headless and says why. `--gui` there fails with the glibc message from the loader.
- [ ] Alpine: picks headless. Raspberry Pi OS 64-bit without a desktop: headless aarch64.
- [ ] Checksum failure is detected (edit one byte of the tarball) and nothing is installed.

## Release artifacts (after the `v1.1.0-rc.1` dry run)
- [ ] Four Linux archives plus the macOS one, `SHA256SUMS`, `install.sh` are attached to the draft release.
- [ ] `file` and `ldd` on the headless binaries: "static-pie linked" / "not a dynamic executable".
- [ ] `ldd` on the gui binary lists `libwebkit2gtk-4.1`; `objdump -T | grep GLIBC_ | sort -V | tail -1` is 2.35 or lower.
- [ ] Headless binaries run on `debian:12-slim` and `alpine:3.20` (the `verify-headless` workflow job did this).

## Results and findings
<!-- date, machine, what failed, workaround, follow-up -->
(none recorded yet)
