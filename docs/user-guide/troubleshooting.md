# Troubleshooting

Start with `alchemydrop doctor` on the **sender**. It checks, and never changes, your network setup:

| Check | What it tells you |
|---|---|
| Network interfaces | which address is shared, and whether it is a VPN-like adapter |
| Ports | whether 47800 / 47801 are free |
| Reachable on its own LAN address | catches a local firewall that blocks even this computer |
| macOS application firewall (Linux: ufw / firewalld; Windows: Defender Firewall) | whether it is on and, on Linux, whether port 47800/tcp is open; on Windows, whether the active network is Public |
| WebKitGTK, WSL | Linux only: whether the native window is possible, and whether this is WSL |
| WebView2, VPN adapters | Windows only: the WebView2 runtime version (needed for `--ui`), and VPN or tunnel adapters that may take over the route |
| Other devices can reach this computer | only with `--probe` (see below) |
| Disk read speed | only with `--disk FILE` |
| TLS identity, configuration, versions | permissions, certificate addresses and expiry, where settings are loaded from |

`doctor --json` prints the same as machine-readable JSON. Exit code 1 means at least one check failed.

## The receiver cannot open the link

1. **Same network?** Phones on mobile data or a different Wi-Fi (guest vs. staff) cannot reach a private address.
2. **Client isolation.** Office and guest Wi-Fi often block device-to-device traffic. Run
   `alchemydrop doctor --probe` on the sender, open the link it prints on the other device. If nothing arrives within
   120 seconds the network probably isolates clients. AlchemyDrop does not try to get around that. Use a wired
   network, a different Wi-Fi, or a phone hotspot.
3. **macOS firewall prompt.** The first run (and sometimes after an upgrade) shows "accept incoming network
   connections?". Choose Allow. If you clicked Deny: System Settings > Network > Firewall > Options, find
   `alchemydrop` and set it to "Allow incoming connections". `doctor` shows the firewall state and what to do.
4. **VPN.** A VPN can take over the default route, so the shared address is the VPN's. `doctor` lists the interfaces;
   use `alchemydrop share --iface en0 ...` for the Wi-Fi/Ethernet one, or disconnect the VPN.
5. **Typed the link by hand?** Everything including `#k=...` matters. Prefer the QR code or copy the link.
6. **Endpoint security software** may block a new unsigned program that opens a port. Ask your IT team for an
   allow-list entry for the `alchemydrop` binary.

## Linux

* **Firewall.** `doctor` runs `ufw status verbose` and `firewall-cmd --state` / `--list-ports` **without sudo** and never
  changes a rule. If ufw is active and 47800/tcp is not allowed it prints the command for you to run:
  `sudo ufw allow 47800/tcp` (or only for your LAN: `sudo ufw allow from 192.168.1.0/24 to any port 47800 proto tcp`).
  With firewalld: `sudo firewall-cmd --add-port=47800/tcp` (until the next reload) or
  `sudo firewall-cmd --permanent --add-port=47800/tcp && sudo firewall-cmd --reload`. If ufw only answers to root,
  `doctor` says "unknown" and asks you to run `sudo ufw status` yourself. If you use another port (`--port`), use that
  number. Hand-written nftables/iptables rules are not inspected.
* **`error while loading shared libraries: libwebkit2gtk-4.1.so.0`** (GUI build): install WebKitGTK 4.1
  (`sudo apt install libwebkit2gtk-4.1-0` on Debian/Ubuntu, `sudo dnf install webkit2gtk4.1` on Fedora) or use the
  headless build, which has no dependencies: `sh install.sh --headless`. Ubuntu 20.04 and older (glibc below 2.35) need
  the headless build too.
* **`--ui` prints "--ui unavailable" and falls back.** There is no display in this session (SSH, a server, a
  container), the build is headless, or the window could not be created. Sharing works regardless; open the printed
  dashboard address.
* **Wayland and drag and drop.** Some compositors do not hand dropped file paths to WebKitGTK. If dropping a folder from
  Nautilus or Dolphin does nothing, use "Choose folders..." (the picker always works), or run the window through
  XWayland with `GDK_BACKEND=x11 alchemydrop share --ui`. Not every compositor and file manager has been tried (see the
  manual matrix).
* **WSL.** `doctor` warns when it sees `microsoft` in `/proc/version`: WSL2's default NAT networking puts the share
  behind a virtual address that other devices on your LAN cannot reach. Share from Windows (native Windows build since v1.2) or try
  WSL's "mirrored" networking mode, which has not been tested with AlchemyDrop.
* **The computer sleeps during a transfer.** Keep-awake uses a systemd-logind inhibitor over D-Bus. In containers and on
  systems without systemd or a system bus it is unavailable; a warning is logged once and sharing continues. Run
  `systemd-inhibit --list` during a download to see the lock.
* **`--browser` does not open a browser.** Without `DISPLAY`/`WAYLAND_DISPLAY`, or without `xdg-open`, the dashboard
  address (with its access key) is printed for you to open yourself.
* **Odd file names.** Names that are not valid UTF-8 show with a replacement character and download byte-exact; two such
  names that look alike are two files. Names that differ only in case (`Report.txt`, `report.txt`) are two files and two
  ZIP entries, and extracting that ZIP on macOS or Windows may overwrite one with the other. `alchemydrop get` saves
  invalid bytes as `%XX` (`caf%E9.txt`). It also refuses to save two names that differ only in case on any OS: the first arrives, the other is reported as
  failed ("another file maps to the same name on this computer", exit 7); fetch that one with the browser.

## Windows

None of this has been checked on a real Windows machine yet (see `docs/manual-tests/windows.md`).

* **"Windows Defender Firewall has blocked some features".** The first time `alchemydrop` listens, Windows asks. Tick
  **Private networks** and choose Allow (do not tick Public networks). If you pressed Cancel: Windows Security >
  Firewall & network protection > Allow an app through firewall > change settings > find `alchemydrop.exe` and tick
  Private. `doctor` explains what it sees and never changes a rule. This needs administrator rights on a managed PC;
  ask your IT team if the option is greyed out.
* **The network is "Public".** Windows blocks incoming connections on Public networks, so other devices cannot reach the
  share. If you trust the network, switch it to Private (Settings > Network & internet > Wi-Fi or Ethernet > the network >
  Network profile type > Private). AlchemyDrop never changes this for you.
* **SmartScreen: "Windows protected your PC".** The exe is not code-signed. For a browser download choose
  **More info > Run anyway**. `install.ps1` verifies the checksum and then removes the download mark itself.
* **Defender quarantined `alchemydrop.exe`.** A new unsigned program that opens a port can trigger a heuristic. Do not
  turn Defender off. Ask your IT team for an allow-list entry for the file's SHA-256 (`Get-FileHash alchemydrop.exe`,
  compare it with `SHA256SUMS` from the release), then restore it from Windows Security > Protection history.
* **`--ui` prints "WebView2 runtime not found".** The window needs the Evergreen WebView2 runtime (part of Windows 11 and
  of up-to-date Windows 10 with Edge). Install it from Microsoft, or use `--browser`; sharing works regardless.
  `doctor` shows the installed version.
* **The QR code or the colours look wrong** in an old console (conhost, cmd.exe): use Windows Terminal, or pass
  `--qr-ascii`.
* **VPN.** `doctor` lists connected VPN or tunnel adapters (names containing TAP-Windows, WireGuard, Cisco AnyConnect and
  similar). Pick the Wi-Fi or Ethernet adapter with `--iface`, or disconnect the VPN.
* **A file is missing from the list.** Hidden and system files, `desktop.ini`, `Thumbs.db`, junctions, mount points and
  symbolic links are never shared, and neither are names Windows treats specially (`CON`, `NUL`, `a.txt:stream`, names
  ending in a dot or a space). Rename the file, or move it to a normal folder.
* **A OneDrive file is slow to start.** Files marked "Cloud file" are not stored on the sender's computer yet; the first
  download makes Windows fetch them. It is not an AlchemyDrop fault, and it fails if the sender is offline.
* **Localised Windows.** `doctor` reads `netsh`, `ipconfig` and `icacls`, which print translated text; on a non-English
  Windows those checks say that they could not understand the output instead of guessing.
* **The computer sleeps during a transfer.** Keep-awake asks Windows not to sleep from idle. `powercfg /requests` in an
  elevated prompt lists the request while a transfer is running.

## "Port in use" (exit code 4)

Another program, or another `alchemydrop`, uses the port you asked for with `--port`. Drop `--port` to let it
choose the next free one, or stop the other program.

## The receiver sees "not found" or an empty list

* The link is for a share that has ended or expired, or it was copied without `#k=...` (the token).
* The item is hidden (name starts with `.`), a symbolic link, or a special file. These are never shared. Copy the
  real file into the shared folder instead of linking to it.
* The sender shared a folder, not its parent: only what is inside is visible.

## Browser says "Not secure" or warns about a certificate

HTTP shares are unencrypted and some browsers say so. With `--tls` the certificate is self-signed, so every
browser warns the first time; compare the fingerprint as described in [tls.md](tls.md) before accepting.

## Slow transfers

* Move closer to the access point or use 5 GHz Wi-Fi; wired Ethernet on both ends is fastest.
* One browser download uses one connection; for big folders use `alchemydrop get` (8 connections, resumable).
* Check the disk: `alchemydrop doctor --disk /path/to/a/big/file` reads for up to 3 seconds and prints MB/s. USB
  drives and network volumes are often the bottleneck.
* Many tiny files are slower than one big one; a ZIP does not change that.
* Laptops on battery or in low-power mode throttle Wi-Fi.

## Other

* **`doctor` says the config is broken:** `alchemydrop config list` shows the file; fix or delete it.
* **TLS identity problems:** `alchemydrop cert show`; `alchemydrop cert rotate` creates a new one (old links stop pinning).
* **More detail:** run with `-v` (info), `-vv` (debug); secrets are never printed. `--log-format json` for tools.
* **Bug reports:** include `alchemydrop --version` and `alchemydrop doctor --json` (it contains no secrets).
