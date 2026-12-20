# Security review addendum, v1.2 (Windows)

Scope: the Windows-specific controls added in M9 on top of [`security-review-v1.0.md`](security-review-v1.0.md). Everything
in the v1.0 review (authentication, sessions, TLS, CSP, rate limits, the admin listener) is platform independent and was not
changed. Method: the same line-by-line pass over plan.md sections 10.1 to 10.3 and AGENTS.md section 2, a review of the
diff for the risky categories (path handling, file identity, process spawning, `unsafe`, network binding), and the
automated audits already in the gate (`source_audit.rs`, clippy bans). The automated security-review skill was **not**
run; this is a self-review by the authors of the code.

**Read this first.** M9 was written on a Mac. The Windows code was compiled and clippy-linted for
`x86_64-pc-windows-msvc` and its *rules* are tested on every OS with fixtures, but **nothing here has been executed on
Windows**. "OK" below therefore means *implemented and covered by a test that passes where it can run*; where the
only proof is a Windows-only test, the status says `UNVERIFIED (Windows-only test not yet run)`. That distinction is
the point of this document.

Legend: OK = covered by a test that has run (any OS) · UNVERIFIED = covered only by a Windows-only test or manual check
that has not run · n/a.

## 1. Controls

| # | Control | Implementation | Test(s) | Status |
|---|---|---|---|---|
| W1 | Alternate data streams, `::$DATA`, `$INDEX_ALLOCATION` are unreachable | `vfs::split_vpath_windows` refuses `:` in any component (and `winrules::component_refusal`) before any file-system call | `core/tests/windows_corpus.rs`: `naming_rules_refuse_every_payload`, `nothing_in_the_corpus_resolves_stats_or_lists` (ADS payloads); `winrules::tests::components` | OK for the rule; the NTFS stream itself UNVERIFIED |
| W2 | DOS device names (`CON`, `nul.txt`, `COM1.log`, `COM¹`, `CONIN$`) and `\\.\`, `\\?\`, UNC and drive forms | same splitter, `winrules::is_reserved_device_name`, verbatim and device prefixes refused outright | `windows_corpus.rs` (every payload answers `NotFound` through `resolve`, `stat` and `list`); `winrules::tests::device_names` | OK |
| W3 | Trailing dot or space, `* ? " < > \|`, mixed separators `..\`, encoded `%5c` / `%2f` | splitter; `%5c` is a literal name that does not exist | `windows_corpus.rs` (refused list and not-found list, 89 payloads in total); `client::sanitize` tests | OK |
| W4 | NTFS metadata names (`$MFT`, `$Extend\$UsnJrnl:$J`, ...) | `winrules::is_ntfs_metafile` (defence in depth: they are also hidden and system) | `windows_corpus.rs` | OK |
| W5 | Hidden and system attributes exclude an entry; device attribute too | `platform::windows::has_hidden_flag` reads `dwFileAttributes`, `winrules::judge_attributes` decides | `winrules::tests::attributes`; `core/tests/windows_policy.rs`: `listing_shows_only_shareable_entries`, `excluded_entries_are_unreachable_everywhere` | rule OK; NTFS behaviour UNVERIFIED (Windows-only test not yet run) |
| W6 | Symlinks, junctions, mount points and every unknown reparse point are neither listed nor followed; only cloud tags are allowed | `winrules::reparse_allowed` / `is_cloud_reparse_tag`; `is_shareable` refuses a reparse point unless the cloud attribute is present **and** the tag is a cloud tag; opens use `FILE_FLAG_OPEN_REPARSE_POINT` | `winrules::tests::cloud_tags`, `reparse_decision`; `windows_policy.rs`: `excluded_entries_are_unreachable_everywhere`, `sharing_a_junction_as_a_root_is_refused` | rule OK; junction behaviour UNVERIFIED |
| W7 | TOCTOU: a file swapped for a junction or another file between `resolve` and `open` | `open_for_read` compares `FILE_ID_INFO` of the path before and the handle after; `open_read_nofollow` | `windows_policy.rs`: `a_swap_to_a_junction_between_resolve_and_open_is_refused`, `a_swap_of_a_parent_directory_for_a_junction_is_refused`, `a_file_replaced_by_another_file_is_refused`; `platform/windows.rs` unit tests; Unix twin: `core/tests/vfs.rs::open_for_read_detects_a_swapped_file` | UNVERIFIED (Windows-only test not yet run); the Unix equivalent is OK |
| W8 | 8.3 short names give a second vpath for the same file | a `~digit` component must equal the long name Windows reports for the opened handle | `winrules::tests::short_names`; `windows_corpus.rs` (not-found list); `windows_policy.rs`: `eight_dot_three_aliases_are_refused` | rule OK; NTFS behaviour UNVERIFIED. Short names may be disabled on a volume; then nothing is aliased and the check is a no-op |
| W9 | Names that differ only in case alias on NTFS | listing numbers case-insensitive duplicates, resolution compares the reported name | `windows_policy.rs`: `aliases_that_differ_only_in_case_are_numbered` | UNVERIFIED (Windows-only test not yet run) |
| W10 | Paths over 260 characters can neither crash nor bypass the rules | rules run on components, absolute paths go to the OS in `\\?\` form | `windows_corpus.rs::a_long_real_looking_path_is_fine_for_the_rules`; `winrules::tests::verbatim`, `display_paths`; `windows_policy.rs::a_path_of_more_than_400_characters_is_served` | rule OK; serving UNVERIFIED |
| W11 | Cloud placeholders: listed and flagged, no listing-time hydration, tag verified | `Entry.cloud`, `EntryDto.cloud`, `winrules::CLOUD_ATTRS`; indexing and listing read attributes only | `winrules::tests::attributes`; `web/.../metaLine.test.ts` (UI flag); server DTO tests | rule OK; real OneDrive behaviour UNVERIFIED. Risk accepted: a download of a placeholder can take long and triggers a fetch from the cloud provider (a network access made by Windows, not by AlchemyDrop) |
| W12 | Another process cannot take over the port | `platform::bind_exclusive` sets `SO_EXCLUSIVEADDRUSE` before `bind` (socket2); both listeners use it | `platform/windows.rs` unit test (Windows only) | UNVERIFIED |
| W13 | `get` cannot write outside the output folder or to a device name | `client::sanitize` rejects reserved names (any case, extension, superscript digits), trailing dot/space, `: * ? " < > \|`; the existing `symlink_metadata` checks in the writer (Rust's standard library reports junctions and mount points as links on Windows) | `client/src/sanitize.rs` tests (run on every OS); `client/tests/get.rs`: `a_junction_in_the_output_directory_is_never_followed`, `output_paths_longer_than_260_characters_work` (Windows only) | sanitising OK; junction and long path UNVERIFIED |
| W14 | `doctor` and the installer never change firewall rules, network categories or need admin | `doctor` only runs `netsh advfirewall show currentprofile`, `ipconfig /all`, `icacls <path>` and `reg query` (read-only, time-limited, absolute paths under `%SystemRoot%\System32`); `install.ps1` writes only the install folder and the user PATH | doctor tests with fixture output (`cli/src/doctor/tests.rs`, `doctor/windows.rs`, snapshot `doctor-report-windows.json`); `source_audit.rs` (process spawning allow-list); manifest `asInvoker` | OK for parsing and the audit; behaviour of the tools UNVERIFIED |
| W15 | System tools are found by absolute path, not through `PATH` or the current directory | `platform::system_tool` builds `%SystemRoot%\System32\<tool>.exe` | `platform/windows.rs` (Windows only) | UNVERIFIED |
| W16 | TLS identity folder permissions | Windows has no mode bits; the default `%APPDATA%\alchemydrop\identity` inherits the profile's owner-only ACL. `doctor` warns when `icacls` shows Everyone, Users or Authenticated Users with access; no ACL is changed | `winrules::tests::broad_acl_entries_are_found`; `tls.rs` | OK for the parser; the claim about the default ACL is UNVERIFIED |
| W17 | `unsafe` only in `core::platform`, each block with `// SAFETY:` | `platform/windows.rs`; `core/tests` and `source_audit.rs` | `cargo xtask ci` (workspace `forbid(unsafe_code)` outside platform) | OK |
| W18 | The window never loads remote content, WebView2 missing is handled | `gui::run` preflight (`WEBVIEW2_MISSING`), unchanged Tauri capability allow-list | `gui/tests/audit.rs` (unchanged and green); preflight itself UNVERIFIED | OK for the audit |
| W19 | Binary integrity: static CRT, no elevation, no signing | `.cargo/config.toml`, manifest `asInvoker`; checksums in `SHA256SUMS`, verified by `install.ps1` | `release.yml` / `ci.yml` (`dumpbin /dependents`), `test-install.ps1` (tampered zip refused) | UNVERIFIED (CI has not run). Not Authenticode-signed: users must trust the checksum source |

## 2. Windows-specific residual risks

* **Reparse points created after the share started** inside a shared folder: handled by checking attributes and the tag
  at resolve time and the identity at open time (W6, W7). The window between those checks is not zero; the identity
  comparison is what closes it. UNVERIFIED on NTFS.
* **Other file systems** (exFAT, FAT32, ReFS, network shares, WebDAV redirectors): the same API calls apply, but
  file ids on FAT/exFAT and some network file systems are not stable or not unique. The identity comes from
  `FileIdInfo` with `GetFileInformationByHandle` as fallback; if both fail the open fails. A volume with weak ids weakens
  the swap check to what that volume can tell. Nobody has tried a USB stick or a mapped drive.
* **Mapped drives and UNC roots** as share roots: refused or untested; the manual matrix does not claim them.
* **Antivirus and OneDrive** may hold or rewrite files while they are served; AlchemyDrop does nothing special.
* **Localised Windows**: `netsh`, `ipconfig` and `icacls` output is parsed in English. A translated output yields "could
  not understand", never a wrong "all clear" for the firewall check (it warns), but the VPN and permission checks then
  simply report nothing.
* **Defender quarantine / SmartScreen** on an unsigned binary: a usability problem, not a vulnerability, documented in
  the troubleshooting guide.
* **No code signing**: someone who can replace the zip and `SHA256SUMS` together on the release host can replace the
  binary. This is the same trust model as the macOS and Linux tarballs.

## 3. Not verified (all of it needs a Windows machine)

* Every `#[cfg(windows)]` test: `core/tests/windows_policy.rs`, `core::platform::windows` unit tests, the two Windows
  tests in `client/tests/get.rs`.
* The `windows-2022` CI job, the Windows release build, the static CRT claim, the embedded manifest and icon.
* `install.ps1`, `smoke-test.ps1`, `test-install.ps1` (no PowerShell was available; PSScriptAnalyzer has not run).
* Behaviour with a real OneDrive folder, real junctions and mount points, a VPN adapter, Defender Firewall prompts,
  WebView2 absent, a localised Windows, Windows on ARM.

## 4. Changes to the v1.0 review

None of the v1.0 controls was weakened. The shared code paths touched by M9 (`vfs::resolve`, `open_for_read`,
`is_shareable`, the walker, the index, `listen::bind`, `power`) are covered by the existing macOS and Linux tests, which
pass; the full gate (`cargo xtask ci`) passes on macOS.
