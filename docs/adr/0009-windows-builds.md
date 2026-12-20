# ADR 0009 — Windows builds, runner, WebView2 and the installer

- Status: accepted, partly unverified (M9; no Windows machine was available while writing it)
- Date: 2026-12-20

## Context
M9 ships `alchemydrop-<ver>-windows-x86_64.zip` containing `alchemydrop.exe` (GUI through WebView2), README and LICENSE.

## Decisions
1. **One flavour: the GUI build, target `x86_64-pc-windows-msvc`.** Unlike Linux, the GUI needs no extra system
   libraries: WebView2 ships with Windows 11 and with current Windows 10 (through Edge updates), and
   `WebView2Loader` is linked statically by Tauri. When the runtime is missing, `--ui` prints one line with the download
   location and falls back to `--browser`; `doctor` reports the runtime version. There is no separate headless Windows
   build (`cargo build --no-default-features --features tls` still works for a tool that wants one).
2. **Static CRT** (`-C target-feature=+crt-static`, set for the `*-pc-windows-msvc` targets in `.cargo/config.toml`)
   so the exe does not need the Visual C++ redistributable. CI checks with `dumpbin /dependents` that no
   `vcruntime`/`msvcp`/UCRT DLL is imported.
3. **Icon, version information and manifest** are embedded by `build.rs` of `alchemydrop-cli` with `tauri-winres`
   (the same resource compiler Tauri uses; `embed-resource` was the other option). The manifest requests
   `asInvoker` (never elevation), enables Common Controls v6, long-path awareness and the Windows 10/11
   compatibility entry.
   The resource is embedded only when the build host is Windows; a cross build from another OS warns and builds
   without it, because the resource compiler is not available there.
4. **Runner: `windows-2022`** for the gate (`cargo xtask ci`, same seven steps as macOS and Linux) and for the release
   build. `xtask` calls `npm.cmd` on Windows.
5. **Zip, not tar.gz.** `Compress-Archive` on the runner; `SHA256SUMS` lists it next to the tarballs, and `release.yml`
   expects six archives. `install.ps1` and `smoke-test.ps1` are published/used like their shell counterparts.
6. **The exe is not Authenticode-signed.** SmartScreen shows "Windows protected your PC" for a browser download
   ("More info", "Run anyway"); `install.ps1` removes the Mark-of-the-Web after it has verified the checksum. Defender
   or an endpoint tool may quarantine a new unsigned program: the user guide says how to ask for an allow-list entry.
   Signing needs a certificate and is out of scope.
7. **ARM64 (`aarch64-pc-windows-msvc`) is deferred.** The x86_64 build runs on Windows on ARM under emulation. A native
   build needs an ARM runner and a WebView2/Tauri check that nobody has made. It is a v1.3 candidate.
8. **Installer is per user:** `%LOCALAPPDATA%\Programs\AlchemyDrop`, the *user* Path only, no elevation, `-Uninstall`.
   PSScriptAnalyzer runs in CI; PowerShell 5.1 and 7 syntax was kept (`-UseBasicParsing`, no `??`, no ternaries).

## Consequences
* None of the Windows jobs has run (nothing is pushed). The cross-compile checks on the Mac (`cargo check` and
  `cargo clippy` for `x86_64-pc-windows-msvc`, with stand-in C compiler and resource compiler) cover the Rust code
  only: nothing was linked, so linker, resource compiler, manifest and `crt-static` behaviour are unverified.
* The first real CI run is likely to find something small (an API shape, a path separator, a PowerShell cmdlet).
