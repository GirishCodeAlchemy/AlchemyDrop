# ADR 0005 — Release pipeline and supply-chain gate

- Status: accepted (M7)
- Date: 2026-12-19

## Context
M7 adds the macOS release pipeline, an installer, fuzzing in CI and a dependency audit in the local gate. Several
details of the prompt and of plan.md section 13 could not be followed literally or needed a decision.

## Decisions
1. **Both macOS targets are built on one `macos-14` (arm64) runner.** plan.md 13.3 lists `macos-13` for x86_64;
   cross-compiling `x86_64-apple-darwin` on Apple silicon needs only `rustup target add`, keeps the two builds on the
   same toolchain and runner image, and avoids a second job whose runner image is being retired. The universal binary
   is made with `lipo`. The x86_64 half cannot be executed on the arm64 runner, so the smoke test (`--version`) runs
   the universal binary natively (arm64 slice).
2. **Ad-hoc signature only** (`codesign -s -`), as the prompt asks. The archive is not notarized; Gatekeeper
   treatment of browser-downloaded archives is documented (`xattr -d com.apple.quarantine`), and `install.sh`
   removes the attribute. Notarization needs Apple Developer credentials and is a follow-up.
3. **`install.sh` has no default download host.** The base URL is `ALCHEMYDROP_RELEASE_BASE` (the repository's
   `.../releases` URL). Nothing internal is hard-coded in a public script and there is no token in the script. The
   "latest" version is resolved from `SHA256SUMS` under `<base>/latest/download/`, which needs no API call. A token
   (`GITHUB_TOKEN`) is passed to curl through a private config file so it never appears in the process list.
   Private GitHub repositories may need the API form of the URL; that has not been tried against a real instance.
4. **`cargo xtask ci` has a 7th step: `cargo deny check`, `cargo audit`, `npm audit --omit=dev --audit-level=high`.**
   A missing `cargo-deny`/`cargo-audit` fails the gate with an install hint instead of skipping. The first two read
   the advisory database from GitHub, so the gate needs network access to it (the CI runners have it). Three
   "unmaintained" warnings from Tauri's Linux-only `zbus`/`zvariant` tree are accepted (they are not
   advisories against a vulnerability, not compiled on macOS, and not direct dependencies); `deny.toml` uses
   `unmaintained = "workspace"` for that reason.
5. **Fuzz targets were renamed** to the names the prompt asks for (`vfs_resolve`, `range_header`, `zip_plan_names`,
   `manifest_line_parse`, `url_fragment_parse`) and share a small helper crate (`fuzz/src/lib.rs`) that builds a fixture
   share. The fuzz crate stays outside the workspace (it needs nightly); the CI `fuzz` job installs nightly and
   `cargo-fuzz`. Seeds (including the inputs of crashes that were fixed) live in `fuzz/corpus-seeds/`.
6. **Doctor probe wording and scope.** `doctor` only reads system state (the firewall via `socketfilterfw --get*`),
   binds temporary listeners it closes again, and never edits any setting. `--probe` accepts a hit from any address
   other than this computer's own.
7. **Version stamping is manual** (`build.rs` with `git rev-parse`, `SOURCE_DATE_EPOCH`), not `vergen`, to avoid a
   dependency for three environment variables; it falls back to `unknown` without git.

## Consequences
* A v1.0.0 tag, release and a clean-account install test remain manual steps after review (see PROGRESS.md).
* The release workflow and installer are untested against a real GitHub Enterprise server.
