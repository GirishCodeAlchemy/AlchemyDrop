# Sharing files with `alchemydrop share`

```
alchemydrop share <paths...> [--password] [--expire 2h] [--max-downloads N] [--tls] [--hash]
                  [--browser | --ui] [--no-tui] [--access-log FILE]
                  [--iface NAME] [--port N] [--admin-port N] [--bind IP]
```

## Install

Quick way (macOS): see the README. Manually:

1. Download `alchemydrop-<version>-macos-universal.tar.gz` and `SHA256SUMS` from the release page.
2. `shasum -a 256 -c SHA256SUMS --ignore-missing` must say `OK`.
3. `tar -xzf alchemydrop-<version>-macos-universal.tar.gz`, move `alchemydrop` somewhere on your `PATH`.
4. If you downloaded in a browser: `xattr -d com.apple.quarantine /path/to/alchemydrop`.

The binary is ad-hoc signed, not notarized. The first time it listens, macOS may ask "Do you want the application
to accept incoming network connections?". Choose Allow. The question can come back after an upgrade because the
binary changed.

Uninstall: `sh install.sh --uninstall` (or delete the binary). Settings live in
`~/Library/Application Support/alchemydrop/` (`alchemydrop config list` prints the exact path).

### Windows 10 / 11 (x86_64)

```powershell
$env:ALCHEMYDROP_RELEASE_BASE = 'https://<your-github-host>/<org>/alchemydrop/releases'
Invoke-WebRequest "$env:ALCHEMYDROP_RELEASE_BASE/latest/download/install.ps1" -OutFile install.ps1   # add -Headers for a private repository
.\install.ps1        # -Version 1.2.0 for a specific release, -Uninstall to remove, -NoPath to leave PATH alone
```

`install.ps1` downloads `alchemydrop-<version>-windows-x86_64.zip` and `SHA256SUMS`, verifies the checksum with
`Get-FileHash`, installs to `%LOCALAPPDATA%\Programs\AlchemyDrop`, adds that folder to your **user** PATH (never the
machine PATH), removes the download mark and needs no administrator rights. If scripts are blocked, run it with
`powershell -ExecutionPolicy Bypass -File .\install.ps1`. Manually: unzip anywhere, run `alchemydrop.exe`.
The exe is not code-signed: SmartScreen shows "More info > Run anyway" for a browser download. The window needs the
WebView2 runtime (part of Windows 11 and current Windows 10); without it `--ui` falls back to `--browser`.
The first time it listens Windows asks to allow network access: tick **Private networks**. Settings live in
`%APPDATA%\alchemydrop\` (`alchemydrop config list` prints the exact path).

## Share something

```
alchemydrop share ~/Documents/project ~/Pictures/trip.jpg
```

Files and folders are shared by name; a folder shows up as a top-level item. The screen shows the link
(`http://<your-ip>:47800/s/<id>#k=<token>`), a QR code, who is connected and every transfer. Send the link to people
on the same network. Anything after `#` is the secret: treat the whole link like a password.

What is **never** shared, whatever you pass: files and folders whose name starts with `.`, items macOS marks hidden
(`.DS_Store`, `._*`, ...), every symbolic link, and special files (sockets, devices). On Windows also hidden and
system files, junctions and mount points, `desktop.ini`, `Thumbs.db`, and names Windows treats specially (`CON`,
`a.txt:stream`, names ending in a dot or a space). OneDrive-style cloud placeholders are shared and marked "Cloud file". Passing a hidden path or a
symlink as a root is refused with an error.

## Modes

| Mode | How |
|---|---|
| Terminal UI | the default in a terminal. Keys: `q` stop, `k` kick the selected receiver, `c` copy link, `p` password, `e` expiry, `r` QR on/off, `b` dashboard, `?` help |
| Plain log | automatic when output is piped, or `--no-tui` |
| Browser dashboard | `--browser`; a page on `127.0.0.1` only, signed in through the `#t=` link it prints |
| Native window | `--ui`, or `alchemydrop ui` to start empty and drag folders in |

## Limits and protection

* `--password`: receivers must enter it (prompted on your terminal, never echoed; or piped on stdin).
  Attempts are limited to 5 per minute per address.
* `--expire 30m|2h|1d`: the share ends then; running downloads are cut.
* `--max-downloads N`: counts completed whole-file or ZIP downloads. After N, new downloads are refused.
* `--tls`: HTTPS with a self-signed certificate for confidential files. See [tls.md](tls.md).
* `--hash`: computes SHA-256 of every file up front (in the background) so receivers see it immediately and
  `alchemydrop get` can verify without waiting. Without it, a hash is computed the first time one is asked for.
* `--access-log FILE`: JSON lines of sign-ins, listings, downloads, kicks (mode 0600, no secrets).
* Built-in protection: at most 256 simultaneous connections, 64 sessions per share, 10 s to send request headers,
  16 KiB request heads. These protect your laptop; they are not settings.

## Choosing the network interface

By default AlchemyDrop picks the private LAN interface of your default route. If several qualify, or the choice is
a VPN adapter, use `--iface en0` (or `alchemydrop config set iface en0`). `alchemydrop doctor` shows the candidates.
Ports default to 47800 (receivers) and 47801 (dashboard); a busy default moves to the next free one, an explicit
`--port` that is busy exits with code 4.

## Stored defaults

`alchemydrop config set <key> <value>` with the keys `iface`, `port`, `admin_port`, `tls`, `expire`; `config get`,
`config list` read them. Command-line flags always win; `--no-tls` overrides `tls = true`.

## Stopping

`q` in the terminal UI, Ctrl+C, closing the window, or the dashboard's Stop button. All receivers are told why
the share ended and running downloads are cancelled within a second.
