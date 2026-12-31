# Manual test matrix: Windows (v1.2)

**Status: nothing in this file has been run.** M9 was written on a Mac (arm64) with no Windows machine, no VM and no
second device. The Windows code was compiled for `x86_64-pc-windows-msvc` (`cargo check` and `cargo clippy` over the
whole workspace, with stand-ins for the C compiler and the resource compiler; nothing was linked or executed) and its
logic was tested with fixtures on the Mac. Every cell below is therefore open. Fill it in on real machines; mark a
failure with `FAIL` and describe it under "Results and findings".

Legend: `[ ]` not tested, `ok` passed, `FAIL` broken (explain below), `n/a` not applicable.

## Matrix

| OS | Terminal | share (TUI) | --browser | --ui | DnD | Picker | get | --tls | Keep-awake | Firewall prompt |
|---|---|---|---|---|---|---|---|---|---|---|
| Windows 11 23H2+ | Windows Terminal | [ ] | [ ] | [ ] | [ ] | [ ] | [ ] | [ ] | [ ] | [ ] |
| Windows 11 | PowerShell 5.1 in conhost | [ ] | [ ] | [ ] | [ ] | [ ] | [ ] | [ ] | [ ] | [ ] |
| Windows 10 22H2 | cmd.exe | [ ] | [ ] | [ ] | [ ] | [ ] | [ ] | [ ] | [ ] | [ ] |

Cross-platform transfers, browser and `get` in each direction (record the receiver's browser):

| Sender | Receiver | Browser | `alchemydrop get` |
|---|---|---|---|
| Windows | Mac | [ ] | [ ] |
| Windows | Linux | [ ] | [ ] |
| Mac | Windows | [ ] | [ ] |
| Linux | Windows | [ ] | [ ] |

Also worth a run when possible: Windows 11 on ARM (x86_64 build under emulation), a machine with WebView2 missing,
a machine with a VPN client connected, a OneDrive-synced folder with Files On-Demand on.

## Setup for every machine

1. Install the way a user would: `install.ps1` in a **new, non-admin user account** (check: no UAC prompt, the exe is in
   `%LOCALAPPDATA%\Programs\AlchemyDrop`, a new terminal finds `alchemydrop`, `alchemydrop --version` prints 1.2.0).
   Repeat once with the zip downloaded in a browser to see the SmartScreen "More info, Run anyway" flow.
2. Make a test folder `C:\AdTest` (PowerShell):
   ```powershell
   mkdir C:\AdTest\docs, C:\AdTest\Photos | Out-Null
   'hello' | Set-Content C:\AdTest\a.txt
   'x' | Set-Content C:\AdTest\hidden.txt;  (Get-Item C:\AdTest\hidden.txt).Attributes = 'Hidden'
   'x' | Set-Content C:\AdTest\sys.txt;     (Get-Item C:\AdTest\sys.txt).Attributes = 'System'
   'x' | Set-Content C:\AdTest\desktop.ini
   cmd /c mklink /J C:\AdTest\junction-to-windows C:\Windows
   cmd /c mklink C:\AdTest\symlink.txt C:\AdTest\a.txt      # needs Developer Mode or an elevated prompt
   'x' | Set-Content 'C:\AdTest\notes.txt:secret'           # an alternate data stream on notes.txt
   fsutil file createnew C:\AdTest\big.bin 2147483648       # a sparse-looking 2 GB file
   ```
   Add a file in a path of more than 260 characters (`\\?\C:\AdTest\` plus 12 nested folders of 24 characters) and
   a file whose long name has a short name (`C:\AdTest\Program Files Copy.txt`, then `dir /x` shows `PROGRA~1.TXT`).
3. A second device (a phone, a Mac) on the same network.

## Per-cell checks

### share (TUI), `--browser`
- [ ] `alchemydrop share C:\AdTest` prints the link and the QR code. The QR is readable in Windows Terminal; in
      conhost / cmd.exe use `--qr-ascii` if the blocks render badly. Nothing is garbled, and no raw escape sequences appear.
- [ ] The first run shows "Windows Defender Firewall has blocked some features": tick **Private networks**, Allow.
      Another device then opens the link. (Cancel the dialog once on a spare machine and check that `doctor` explains it.)
- [ ] Listed: `a.txt`, `docs`, `Photos`, `big.bin`, `notes.txt`. Not listed, not downloadable by typing the path in the
      browser: `hidden.txt`, `sys.txt`, `desktop.ini`, `junction-to-windows`, `symlink.txt`.
- [ ] The browser cannot reach `notes.txt:secret`, `notes.txt::$DATA`, `CON`, `nul.txt`, `PROGRA~1.TXT` (all 404).
- [ ] The 260+ character file is listed and downloads, and no path shown in the terminal or the dashboard starts with `\\?\`.
- [ ] A OneDrive Files On-Demand file shows "Cloud file" in the receiver; downloading it works (slowly the first time).
- [ ] `--browser` (or `b`) opens the dashboard in the default browser; the TUI keeps running. Resize the window: the
      layout follows. `q` and Ctrl+C both stop the share and leave the terminal usable (cursor back, no stray colours).

### `--ui`
- [ ] `alchemydrop share C:\AdTest --ui` opens the native window (WebView2) with QR and link; the taskbar and the title
      bar show the AlchemyDrop icon. Closing the window exits with 0.
- [ ] Rest of `docs/manual-tests/ui.md`, except the macOS-only lines (Cmd+Q, Dock icon).
- [ ] With WebView2 uninstalled or blocked: one line "WebView2 runtime not found; install it from Microsoft or use
      --browser", then the share keeps running with the dashboard.
- [ ] `--ui` from an SSH session or a service account (no desktop): falls back and keeps serving.

### DnD and Picker
- [ ] Dragging a folder from Explorer onto the window shows the overlay and creates a share. Dragging a junction or a
      shortcut does not share what it points to.
- [ ] "Choose folders..." and "Choose files..." open the native dialogs.

### get
- [ ] Windows `get` from a Mac and from a Linux sender: byte-identical, SHA-256 verified.
- [ ] A share holding `CON.txt`, `aux`, `name.`, `trailing space ` and `a:b` (made on Linux): `get` saves them under
      safe names (no reserved device names, no trailing dot or space); nothing is written outside `-o`.
- [ ] Output path longer than 260 characters works. An output folder that is a junction is refused.
- [ ] `taskkill /F /IM alchemydrop.exe` in the middle of a large `get`, then run it again: it resumes (no restart from 0).

### --tls
- [ ] `share --tls` prints the fingerprint; `get` pins it; the browser warns about the certificate.
- [ ] `alchemydrop cert show` after a restart shows the same fingerprint. `%APPDATA%\alchemydrop\identity` is readable by
      you only (`icacls`). Move the folder to `C:\Users\Public` and check that `doctor` warns.

### Keep-awake
- [ ] During a large transfer `powercfg /requests` (elevated prompt) lists an `alchemydrop.exe` entry (SYSTEM); it is gone shortly after the
      transfer ends. Windows does not sleep from idle during the transfer.

### doctor
- [ ] `alchemydrop doctor` on a Public network warns and explains Private; on a Private one is green.
- [ ] With a VPN client connected it names the VPN adapter; `--iface` picks the Wi-Fi adapter.
- [ ] It reports the WebView2 runtime version (`reg query` on the Evergreen key agrees with `edge://version`).
- [ ] `doctor --json` is valid and has `webview2`, `firewall`, `vpn_adapters`, `identity_permissions`.
- [ ] On a German or French Windows the firewall, VPN and permission checks say they could not understand the output
      (the parsers are English only) instead of giving a wrong verdict.
- [ ] `doctor` never opens a UAC prompt and never changes a firewall rule.

### install.ps1
- [ ] Clean Windows 11 user account: installs, adds the user Path (not the machine Path), `-Uninstall` removes both.
- [ ] A tampered zip is refused ("checksum mismatch"). A running `alchemydrop.exe` makes the update fail with a clear message.
- [ ] `Get-AuthenticodeSignature` says NotSigned (expected); Mark-of-the-Web is gone from the installed exe
      (`Get-Item -Stream Zone.Identifier` finds nothing).
- [ ] If Defender quarantines the exe: follow "Defender quarantined alchemydrop.exe" in the troubleshooting guide.

## Windows-only automated tests to see passing on the first CI run
- `cargo test -p alchemydrop-core --test windows_policy` (NTFS policy fixture: hidden, system, junctions, swaps, long paths, 8.3 aliases)
- `cargo test -p alchemydrop-core platform::windows`
- `cargo test -p alchemydrop-client --test get` (the two `cfg(windows)` tests: junction in the output folder, 400-character path)

## Results and findings
(none yet)
