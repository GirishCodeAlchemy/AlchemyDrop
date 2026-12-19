# Manual test checklist — native window (`--ui`)

`tauri-driver` does not support macOS, so the window itself is tested by hand. Everything below the window
(commands, validation, events, capabilities, fallback) is covered by automated tests; this list covers what only
a person with a display can check. Record the result and date next to each line.

Setup: `cargo xtask web && cargo build -p alchemydrop-cli`, then use `target/debug/alchemydrop`. Have a phone on
the same Wi-Fi. Make a test folder with a few small files, one 2 GB file (`mkfile 2g big.bin`), a `.hidden` file and
a symlink.

## Launch modes
- [ ] `alchemydrop ui` opens the window in the empty state ("Drop files or folders here", two buttons). Title is
      `AlchemyDrop — <host>`. Closing it without sharing exits with code 0 (`echo $?`).
- [ ] `alchemydrop share <folder> --ui` opens the window with the share already running (QR, link, 0 receivers).
- [ ] `alchemydrop share <folder> --ui` when `ALCHEMYDROP_NO_WINDOW=1`: prints `--ui unavailable: …; falling back to
      --browser`, the dashboard address appears, sharing keeps working.
- [ ] On Linux without `DISPLAY`: same fallback, no crash.
- [ ] Light and dark mode follow the system (switch in System Settings while the window is open).

## Picker
- [ ] "Choose folders…" opens the native folder dialog (as a sheet on the window). Choosing one creates a share.
- [ ] "Choose files…" allows multiple selection; both files appear as roots of one share.
- [ ] Cancelling either dialog creates nothing and shows no error.
- [ ] Choosing a hidden folder (for example `~/.ssh`) in the dialog shows an error toast and creates nothing.

## Drag and drop
- [ ] Dragging one folder over the window shows the "Drop to share" overlay; moving it away hides it.
- [ ] Dropping it creates a share ("Sharing started." toast).
- [ ] Dropping two files and a folder together creates one share with three roots.
- [ ] Dropping a hidden file: toast `“.hidden” is hidden or a shortcut (symbolic link) and can't be shared.`; if it was dropped
      together with a normal file, the normal file is shared and the hidden one is reported.
- [ ] Dropping a symlink: same error. Dropping a non-existent/just-deleted file: "can't be shared" toast.
- [ ] The webview never navigates to the dropped file (the window keeps showing the app).

## Share view and live updates
- [ ] QR code is large; scanning it with the phone camera opens the receiver page; downloading a file works.
- [ ] "Copy link" puts the full link (with `#k=`) on the clipboard (paste it into a note to check). Toast "Link copied."
- [ ] "Open in browser" opens the receiver page in the default browser.
- [ ] Receiver connects → toast "<ip> connected (<browser>)", and the terminal bell rings once if run from a terminal.
- [ ] A download shows live progress, speed and ETA in the window; the header shows the aggregate speed.
- [ ] A finished download shows the "Download completed: <name>" toast.
- [ ] Kick a receiver: the phone shows the "disconnected" message; the download is cut.
- [ ] Settings: set a password (receiver must sign in again if "sign out" is ticked), change expiry, set a download limit.
      The share card updates.
- [ ] Access log opens and shows the downloads.
- [ ] Let a share with `--expire 1m` expire: the card says it expired, toast "A share expired.", phone shows "expired".
- [ ] Stop sharing with nothing downloading: the share ends at once; the phone shows "stopped".
- [ ] Stop sharing during a download: the confirmation appears; "Keep sharing" keeps it; "Yes, stop sharing" ends it.

## Window lifecycle
- [ ] Close button with no active transfer: window closes, process exits with code 0 in < 2 s.
- [ ] Close button during a download: a native dialog "Stop sharing and close?" appears. "Keep sharing" leaves
      everything running; "Stop sharing" closes the window, the phone sees "stopped", exit code 0 in < 2 s.
- [ ] Cmd+Q (macOS) behaves like the close button (including the confirmation).
- [ ] Ctrl+C in the launching terminal closes the window and exits with code 0 (also during a download).
- [ ] Resize the window, move it to another place, close and reopen: size and position are restored. Disconnect the
      external monitor it was on, reopen: it appears centered on the remaining monitor.
- [ ] Minimum size is enforced (760 × 520).
- [ ] Right-click → Inspect is available only in debug builds, not in `--release`.
- [ ] Dock/Task bar icon: Windows/Linux show the AlchemyDrop icon; macOS shows the generic icon (known limitation).

## Security spot checks
- [ ] In a debug build, open the inspector and run `window.__TAURI_INTERNALS__.invoke('plugin:dialog|open')`: it is rejected (not allowed).
      Same for `plugin:fs|read_text_file`, `plugin:opener|open_url`, `plugin:clipboard-manager|write_text`.
- [ ] `location.href = 'https://example.com'` in the inspector does nothing (navigation is blocked).

## Performance and memory
- [ ] Idle window open for 5 minutes: record the RSS of the `alchemydrop` process and of the `com.apple.WebKit.*`
      helper processes (`ps -o rss,comm -p $(pgrep -f 'alchemydrop|WebKit')`, or Activity Monitor).
- [ ] The same during a 2 GB download. Record both numbers in `docs/PROGRESS.md`.

## Non-developer run (acceptance)
- [ ] Hand the machine to someone who has not seen the app: they run `alchemydrop ui`, drag a folder, scan the QR
      with a phone, download, watch the progress, press Stop. Note where they hesitated.
