# ADR 0007 — Linux builds, runners and the musl crypto provider

- Status: accepted, partly unverified (M8; no Linux machine was available while writing it)
- Date: 2026-12-19

## Context
M8 ships two Linux flavours per architecture: a GUI build (glibc, WebKitGTK 4.1) and a static headless build (musl).

## Decisions
1. **Native runners for both architectures.** x86_64 builds run on `ubuntu-22.04` and aarch64 builds on
   `ubuntu-22.04-arm`, so no cross toolchain and no Docker image with arm64 WebKitGTK headers is needed (the prompt's
   `cross` fallback). If the organisation has no arm runners, the aarch64 rows of `ci.yml`/`release.yml` must be
   replaced by `cross` with an image that has `libwebkit2gtk-4.1-dev:arm64`; that is untested and not prepared.
2. **GUI flavour on Ubuntu 22.04** so glibc 2.35 is the floor. The release job asserts that no `GLIBC_` symbol newer than
   2.35 is required (`objdump -T`) and that `ldd` shows `libwebkit2gtk-4.1`.
3. **Headless flavour keeps `aws-lc-rs`** (the same provider as every other build) and compiles it with `musl-gcc`
   from `musl-tools` (`CC_<triple>=musl-gcc`). The prompt allows switching the musl flavour to `ring` if aws-lc does not
   build; that has **not** been needed or tried: on the development Mac only the Rust code of the musl target could be
   type-checked (`cargo check`/`clippy --target x86_64-unknown-linux-musl`, with a stub C compiler for `aws-lc-sys`), the
   C part of aws-lc was not compiled. If the first CI run fails there, switching `rustls`, `tokio-rustls`, `rcgen`
   and `reqwest` to `ring` for that target is the planned fix, and this ADR must then be updated.
4. **Static-ness is checked, not assumed:** `cargo xtask verify-static <binary>` requires `file` to say
   `statically linked`/`static-pie linked` and `ldd` to say `not a dynamic executable`/`statically linked`; the parsers
   have unit tests on real output samples.
5. **The headless dependency tree is checked on every OS** with `cargo tree --target all` (xtask ci step 5), so GTK,
   GDK, WebKitGTK, JavaScriptCore, Tauri, wry and tao can never creep in, even though the Linux-only crates are
   invisible to a macOS host without `--target all`.
6. **Flavour selection lives in `install.sh`** (GUI only with glibc >= 2.35, WebKitGTK 4.1 in `ldconfig -p`, and a
   graphical session; Alpine/musl always headless) and prints why. `doctor` reports the same facts for the running build.
7. **Keep-awake** stays on the `keepawake` crate (systemd-logind inhibitor over the system D-Bus, pure Rust `zbus`).
   Failure to acquire is logged once per process and never fatal.
8. **`--browser` never launches text-mode browsers**: without `DISPLAY`/`WAYLAND_DISPLAY` on Linux it prints the URL
   (the `webbrowser` crate would otherwise try `lynx`/`w3m` in the terminal).

## Consequences
* The four Linux archives and the macOS one are produced by `release.yml`; none of this has run yet (nothing is pushed).
* `.deb`/`.rpm`/AppImage/Flatpak stay out of scope.
