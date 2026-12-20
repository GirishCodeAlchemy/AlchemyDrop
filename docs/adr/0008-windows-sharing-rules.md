# ADR 0008 — Windows sharing rules: cloud placeholders, short names, identity and names

- Status: accepted, **not verified on Windows** (M9 was written on a Mac; the rules are pure functions tested with
  fixtures on every OS, the NTFS behaviour is covered by tests that only run on Windows and have not been run)
- Date: 2026-12-20

## Context
The security policy is the same on every OS: hidden entries, symlinks and every other special entry are never listed,
searched, zipped or served. Windows adds attributes (`HIDDEN`, `SYSTEM`, `DEVICE`), reparse points beyond symlinks
(junctions, mount points, cloud placeholders), names that are not ordinary file names (alternate data streams, DOS
devices, 8.3 aliases, trailing dots and spaces) and a different notion of file identity.

## Decisions
1. **Rules live in `core::platform::winrules`, pure and compiled on every OS.** Attribute judgement, the reparse tag
   check, DOS device names, NTFS metadata names, trailing dot/space, illegal characters, the 8.3 heuristic and the
   parsers for `reg query`, `icacls` and `ipconfig` take strings and integers and do no I/O. `core::platform::windows`
   (Windows only) reads the real attribute words, reparse tags and file ids and feeds the rules. `unsafe` is not needed:
   the `windows` crate is used through its safe wrappers where it has them, and the few raw calls carry `// SAFETY:`.
2. **Excluded:** `HIDDEN`, `SYSTEM`, `DEVICE`, every reparse point that is not a cloud placeholder (symlinks,
   junctions, mount points, anything unknown), names that start with a dot (as on Unix), and the junk names
   `desktop.ini`, `Thumbs.db`, `$RECYCLE.BIN`, `System Volume Information`, `~$*` (Office lock files). There is no switch.
3. **Cloud placeholders are listed and flagged, not excluded.** An entry with `OFFLINE`, `RECALL_ON_OPEN` or
   `RECALL_ON_DATA_ACCESS` is the user's real file (OneDrive Files On-Demand, iCloud Drive, Dropbox smart sync). It is
   shown with `cloud: true` (`EntryDto.cloud`, omitted when false; the TypeScript type is regenerated) and the receiver UI adds "Cloud file" to its detail
   line, because the first download makes Windows fetch the content and can be slow. The attribute bits alone are not
   trusted: when the entry is a reparse point the tag must be a cloud tag (`0x9000_?01A`), otherwise it is excluded as
   any other reparse point. Hydration happens inside our own read of the file; nothing is hydrated by listing, search or the index (they use
   attributes only).
4. **Names are refused before the file system is asked** (`vfs::split_vpath_windows`, used by `resolve` on Windows and
   by the corpus test on every OS): `:` anywhere (alternate data streams, `::$DATA`, drive letters), `\` (a vpath only
   uses `/`; `..\x` must not become a traversal on Windows), `* ? " < > |`, control characters, `\\?\`, `\\.\` and
   UNC forms, DOS device names with or without extension in any case including the superscript-digit forms, names ending
   in a dot or a space, and the NTFS metadata names (`$MFT`, `$Extend`, ...). All of them answer `NotFound`, the same
   as a missing file, so the answer reveals nothing.
5. **8.3 short names are refused by comparing the long name.** A component such as `PROGRA~1` or `READ~1.TXT` names an
   existing file under another spelling and would give two vpaths for one file (and could dodge a hidden-file rule
   applied to the long name). A component that looks like a short name (`~` followed by a digit) is therefore opened
   and the final path Windows reports (`GetFinalPathNameByHandleW`, normalized) must carry the requested spelling
   (case-insensitively); if it does not, the answer is `NotFound`. A real file called `report~1.txt` still works.
   Short names are not turned off on the machine and nothing here depends on `fsutil 8dot3name`.
6. **Identity is `FILE_ID_INFO`** (volume serial number plus the 128-bit file id), read from the open handle with
   `GetFileInformationByHandleEx`. `open_for_read` compares the id of the path before the open with the id of the
   handle, so a file swapped for another file or a junction between `resolve` and the open is refused (the Windows
   equivalent of the `dev`+`ino` comparison on Unix). Files are opened with `FILE_FLAG_OPEN_REPARSE_POINT`, so a
   junction or symlink put in place at the last moment is opened as the link itself and then rejected by its
   attributes instead of being followed. The directory walk re-checks every component the same way.
7. **Paths over 260 characters** work: absolute paths go to the file system in the `\\?\` form
   (`winrules::verbatim_path`), and `winrules::display_path` removes the prefix again for anything shown to a person.
   The rules above are applied to vpath *components*, so a long path is not a way around them.
8. **The share roots follow the same rules:** a root that is a junction, a mount point or a symlink is refused at
   share creation, not followed.
9. **`SO_EXCLUSIVEADDRUSE` on the listeners** (`platform::bind_exclusive`, via `socket2`). Without it, Windows lets
   another process bind the same port with `SO_REUSEADDR` and share (or steal) the traffic. The admin (loopback) and
   the LAN listener both use it.
10. **Keep-awake stays on the `keepawake` crate** (idle sleep only, not display sleep), but its request is made on a
    dedicated long-lived thread (`power::PinnedHold`). Windows' `SetThreadExecutionState` belongs to the calling
    thread and cannot be cleared from another one, and `PowerGuard` acquires on whichever tokio worker calls it and
    releases from a timer task. Dropping the hold stops the thread and waits for it, so the request is gone when `drop`
    returns. The thread logic is unit-tested on every OS with a fake resource; the Windows API call itself is not
    observed (`powercfg /requests` is the manual check).
11. **No admin rights, no firewall changes.** `doctor` reads the active profile with
    `netsh advfirewall show currentprofile`, explains what it found (a Public network blocks incoming connections;
    tick *Private networks* in the "Allow access" dialog) and prints the Settings path or Windows Security page that
    would help. It never runs anything that changes state and never needs elevation.

## Consequences
* Every one of these is *implemented and fixture-tested*, none is *observed on Windows*. The Windows-only tests
  (`crates/core/tests/windows_policy.rs`, the `#[cfg(windows)]` unit tests in `platform/windows.rs` and
  `crates/client/tests/get.rs`) compile for `x86_64-pc-windows-msvc` and are expected to run on the `windows-2022` CI
  job; nobody has seen them pass.
* Localised Windows: `netsh`, `ipconfig` and `icacls` are parsed in English. On another language the checks report
  "could not read" rather than a wrong answer.
* A cloud placeholder that cannot be hydrated (offline, signed out) fails its download at the first read; the receiver
  sees an interrupted transfer. There is no pre-flight check, because a check would itself hydrate or race.
