//! Windows naming and attribute rules as **pure functions**.
//!
//! Nothing here touches the file system or calls an operating-system API, so
//! the whole policy is unit-tested on every OS (the Windows-only code in
//! [`super::windows`] feeds it real attribute words and reparse tags). The
//! rules implement plan 10.2 / 10.3 and the M9 prompt:
//!
//! * which vpath components are refused on a Windows sender (alternate data
//!   streams, device names, illegal characters, trailing dots and spaces,
//!   8.3 short names; ADR 0008);
//! * which file attribute combinations make an entry invisible, and which
//!   count as cloud placeholders (listed, flagged `cloud`);
//! * which reparse tags are cloud tags (the only reparse points allowed);
//! * display-only normalisation of `\\?\` paths.

/// `FILE_ATTRIBUTE_HIDDEN`.
pub const ATTR_HIDDEN: u32 = 0x0000_0002;
/// `FILE_ATTRIBUTE_SYSTEM`.
pub const ATTR_SYSTEM: u32 = 0x0000_0004;
/// `FILE_ATTRIBUTE_DIRECTORY`.
pub const ATTR_DIRECTORY: u32 = 0x0000_0010;
/// `FILE_ATTRIBUTE_DEVICE`.
pub const ATTR_DEVICE: u32 = 0x0000_0040;
/// `FILE_ATTRIBUTE_REPARSE_POINT`.
pub const ATTR_REPARSE_POINT: u32 = 0x0000_0400;
/// `FILE_ATTRIBUTE_OFFLINE`.
pub const ATTR_OFFLINE: u32 = 0x0000_1000;
/// `FILE_ATTRIBUTE_RECALL_ON_OPEN`.
pub const ATTR_RECALL_ON_OPEN: u32 = 0x0004_0000;
/// `FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS`.
pub const ATTR_RECALL_ON_DATA_ACCESS: u32 = 0x0040_0000;

/// Attribute bits that mark a file as not (fully) stored locally.
pub const CLOUD_ATTRS: u32 = ATTR_OFFLINE | ATTR_RECALL_ON_OPEN | ATTR_RECALL_ON_DATA_ACCESS;

/// Reparse tags that are not cloud tags but are reported by name for logs.
pub const IO_REPARSE_TAG_MOUNT_POINT: u32 = 0xA000_0003;
/// Symbolic link reparse tag.
pub const IO_REPARSE_TAG_SYMLINK: u32 = 0xA000_000C;

/// True for `IO_REPARSE_TAG_CLOUD` and its sixteen variants
/// (`0x9000_?01A`, the nibble in bits 12..16 is chosen by the sync provider;
/// OneDrive, iCloud Drive and Dropbox use them for Files On-Demand).
#[must_use]
pub fn is_cloud_reparse_tag(tag: u32) -> bool {
    const CLOUD_MASK: u32 = 0x0000_F000;
    tag & !CLOUD_MASK == 0x9000_001A
}

/// What the attribute word of an entry means for sharing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AttrVerdict {
    /// Never visible to receivers.
    Exclude,
    /// Visible. `cloud` is true for OneDrive-style placeholders (not fully
    /// local; reading hydrates them). `reparse` is true when the entry is a
    /// reparse point that is only acceptable if its tag is a cloud tag: the
    /// caller must confirm that with [`is_cloud_reparse_tag`] before use.
    Allow {
        /// Not fully stored on this computer.
        cloud: bool,
        /// A reparse point whose tag still has to be verified.
        reparse: bool,
    },
}

/// Judges an attribute word.
///
/// `std_symlink` is what the standard library's `FileType::is_symlink` said
/// (true for symlinks and junctions/mount points).
///
/// * hidden, system and device entries are excluded;
/// * a reparse point is excluded unless it carries a cloud attribute
///   (`OFFLINE`, `RECALL_ON_OPEN`, `RECALL_ON_DATA_ACCESS`); even then the
///   caller has to verify the tag (`reparse: true`) because the attribute
///   bits alone are not proof.
#[must_use]
pub fn judge_attributes(attrs: u32, std_symlink: bool) -> AttrVerdict {
    if std_symlink || attrs & (ATTR_HIDDEN | ATTR_SYSTEM | ATTR_DEVICE) != 0 {
        return AttrVerdict::Exclude;
    }
    let cloud = attrs & CLOUD_ATTRS != 0;
    let reparse = attrs & ATTR_REPARSE_POINT != 0;
    if reparse && !cloud {
        return AttrVerdict::Exclude;
    }
    AttrVerdict::Allow { cloud, reparse }
}

/// Final decision once the reparse tag is known (`None` when the entry is not
/// a reparse point).
#[must_use]
pub fn reparse_allowed(tag: Option<u32>) -> bool {
    tag.is_none_or(is_cloud_reparse_tag)
}

/// Why a vpath component is refused on Windows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Refusal {
    /// Contains `\ / : * ? " < > |`, a control character or NUL (this
    /// includes drive letters, UNC and `\\?\` prefixes and alternate data
    /// streams such as `a.txt:secret` or `a.txt::$DATA`).
    IllegalChar,
    /// Ends in a dot or a space (Windows silently strips them, so the name
    /// would alias another file).
    TrailingDotOrSpace,
    /// A DOS device name (`CON`, `NUL.txt`, `COM1.log`, ...).
    DeviceName,
    /// An NTFS metadata file (`$MFT`, `$Extend`, ...).
    NtfsMetafile,
}

/// Characters Windows does not allow in a name, plus the separators.
fn is_illegal_char(c: char) -> bool {
    c.is_control() || matches!(c, '\\' | '/' | ':' | '*' | '?' | '"' | '<' | '>' | '|')
}

/// True for DOS device names, with or without an extension, any case:
/// `CON PRN AUX NUL COM0-9 LPT0-9 CONIN$ CONOUT$ CLOCK$` and the superscript
/// digit forms (`COM¹`, `LPT²`, `COM³`).
#[must_use]
pub fn is_reserved_device_name(component: &str) -> bool {
    // Windows looks at the part before the first dot and ignores trailing
    // spaces there ("NUL .txt" is still NUL).
    let stem = component.split('.').next().unwrap_or(component);
    let stem = stem.trim_end_matches(' ').to_ascii_uppercase();
    match stem.as_str() {
        "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$" | "CLOCK$" => return true,
        _ => {}
    }
    for prefix in ["COM", "LPT"] {
        if let Some(rest) = stem.strip_prefix(prefix) {
            let mut chars = rest.chars();
            if let (Some(d), None) = (chars.next(), chars.next()) {
                if d.is_ascii_digit() || matches!(d, '\u{b9}' | '\u{b2}' | '\u{b3}') {
                    return true;
                }
            }
        }
    }
    false
}

/// True for the names of the NTFS metadata files that exist at the root of a
/// volume (they are also hidden and system, this is defence in depth).
#[must_use]
pub fn is_ntfs_metafile(component: &str) -> bool {
    matches!(
        component.to_ascii_lowercase().as_str(),
        "$mft"
            | "$mftmirr"
            | "$logfile"
            | "$volume"
            | "$attrdef"
            | "$bitmap"
            | "$boot"
            | "$badclus"
            | "$secure"
            | "$upcase"
            | "$extend"
            | "$txflog"
            | "$tops"
    )
}

/// Checks one vpath component against the Windows rules.
#[must_use]
pub fn component_refusal(component: &str) -> Option<Refusal> {
    if component.is_empty() || component.chars().any(is_illegal_char) {
        return Some(Refusal::IllegalChar);
    }
    if component.ends_with('.') || component.ends_with(' ') {
        return Some(Refusal::TrailingDotOrSpace);
    }
    if is_reserved_device_name(component) {
        return Some(Refusal::DeviceName);
    }
    if is_ntfs_metafile(component) {
        return Some(Refusal::NtfsMetafile);
    }
    None
}

/// True when the component passes [`component_refusal`].
#[must_use]
pub fn component_ok(component: &str) -> bool {
    component_refusal(component).is_none()
}

/// True when the component *might* be an 8.3 short name: it contains `~`
/// followed by a digit (`PROGRA~1`, `docume~2.txt`). A genuine file may be
/// called `report~1.txt`; only the long-name comparison can tell, see
/// [`long_name_matches`].
#[must_use]
pub fn short_name_suspect(component: &str) -> bool {
    let bytes = component.as_bytes();
    bytes
        .windows(2)
        .any(|w| w[0] == b'~' && w[1].is_ascii_digit())
}

/// True when the name Windows reports for the entry (its long name) is the
/// one that was asked for. Comparison ignores case because NTFS does.
#[must_use]
pub fn long_name_matches(requested: &str, actual_long_name: &str) -> bool {
    requested.to_lowercase() == actual_long_name.to_lowercase()
}

/// Rewrites a `\\?\` path for **display only** (never compare or open the
/// result): `\\?\C:\Users\a` -> `C:\Users\a`, `\\?\UNC\srv\share\x` ->
/// `\\srv\share\x`. Paths that are not safe to shorten are returned as given:
/// anything of 260 characters or more, other `\\?\` forms (`\\?\Volume{..}`,
/// `\\?\GLOBALROOT`) and paths holding a component Windows would not accept
/// without the prefix (device names, trailing dots or spaces).
#[must_use]
pub fn display_path(path: &str) -> String {
    const MAX_PATH: usize = 260;
    let simplified = if let Some(rest) = path.strip_prefix(r"\\?\UNC\") {
        format!(r"\\{rest}")
    } else if let Some(rest) = path.strip_prefix(r"\\?\") {
        let mut chars = rest.chars();
        let drive = chars.next().is_some_and(|c| c.is_ascii_alphabetic());
        if drive && rest[1..].starts_with(':') {
            rest.to_string()
        } else {
            return path.to_string();
        }
    } else {
        return path.to_string();
    };
    let unsafe_component = simplified
        .split('\\')
        .skip(1) // the drive or the empty UNC lead
        .filter(|c| !c.is_empty())
        .any(|c| {
            c.ends_with('.') || c.ends_with(' ') || is_reserved_device_name(c) || c.contains('/')
        });
    if simplified.chars().count() >= MAX_PATH || unsafe_component {
        path.to_string()
    } else {
        simplified
    }
}

/// Turns an absolute Windows path into its `\\?\` form for internal use
/// (pure string work; the standard library does the same implicitly for long
/// absolute paths, this helper makes the intent explicit and is tested with a
/// 400-character fixture). Already-verbatim paths and relative paths are
/// returned unchanged.
#[must_use]
pub fn verbatim_path(path: &str) -> String {
    if path.starts_with(r"\\?\") || path.starts_with(r"\\.\") {
        return path.to_string();
    }
    let normalized = path.replace('/', "\\");
    if let Some(rest) = normalized.strip_prefix(r"\\") {
        return format!(r"\\?\UNC\{rest}");
    }
    let b = normalized.as_bytes();
    if b.len() >= 3 && b[0].is_ascii_alphabetic() && b[1] == b':' && b[2] == b'\\' {
        return format!(r"\\?\{normalized}");
    }
    path.to_string()
}

/// Client ID of the Evergreen WebView2 runtime in the registry.
pub const WEBVIEW2_CLIENT_ID: &str = "{F3017226-FE2A-4295-8BDF-00C3A9A7E4C5}";

/// The registry keys that hold the installed WebView2 runtime version (value
/// `pv`), in the order Microsoft documents: machine-wide 64-bit systems,
/// machine-wide 32-bit view, per-user.
#[must_use]
pub fn webview2_registry_keys() -> [String; 3] {
    [
        format!(r"HKLM\SOFTWARE\WOW6432Node\Microsoft\EdgeUpdate\Clients\{WEBVIEW2_CLIENT_ID}"),
        format!(r"HKLM\SOFTWARE\Microsoft\EdgeUpdate\Clients\{WEBVIEW2_CLIENT_ID}"),
        format!(r"HKCU\Software\Microsoft\EdgeUpdate\Clients\{WEBVIEW2_CLIENT_ID}"),
    ]
}

/// Reads the `pv` value out of `reg query <key> /v pv` output:
///
/// ```text
/// HKEY_LOCAL_MACHINE\SOFTWARE\WOW6432Node\...\{F3017226-...}
///     pv    REG_SZ    120.0.2210.91
/// ```
///
/// `0.0.0.0` (what the updater writes for "not installed") and anything that
/// does not look like a dotted version yield `None`.
#[must_use]
pub fn parse_reg_pv(output: &str) -> Option<String> {
    output.lines().find_map(|line| {
        let mut parts = line.split_whitespace();
        if !parts.next()?.eq_ignore_ascii_case("pv") {
            return None;
        }
        if !parts.next()?.eq_ignore_ascii_case("REG_SZ") {
            return None;
        }
        let value = parts.next()?;
        let dotted = !value.is_empty()
            && value.split('.').count() >= 2
            && value
                .split('.')
                .all(|p| !p.is_empty() && p.chars().all(|c| c.is_ascii_digit()));
        (dotted && value != "0.0.0.0").then(|| value.to_string())
    })
}

/// Principals that mean "other users of this computer" in `icacls` output.
const BROAD_PRINCIPALS: [&str; 7] = [
    "everyone",
    "builtin\\users",
    "nt authority\\authenticated users",
    "*s-1-1-0",
    "*s-1-5-32-545",
    "*s-1-5-11",
    "nt authority\\interactive",
];

/// The principals in `icacls <path>` output that grant access to everybody
/// (Everyone, BUILTIN\Users, Authenticated Users, INTERACTIVE). Deny entries
/// are ignored. Names are English; a localised Windows prints other names and
/// shows nothing here (the check then only says it found nothing).
///
/// ```text
/// C:\Users\a\AppData\Roaming\alchemydrop\identity NT AUTHORITY\SYSTEM:(OI)(CI)(F)
///                                                   BUILTIN\Users:(OI)(CI)(RX)
/// ```
#[must_use]
pub fn broad_acl_principals(icacls_output: &str) -> Vec<String> {
    let mut found: Vec<String> = Vec::new();
    for line in icacls_output.lines() {
        // The entry is `<principal>:(<rights>)...`; the first line also holds the path.
        let Some(colon) = line.find(":(") else {
            continue;
        };
        let (before, rights) = line.split_at(colon);
        if rights.contains("(DENY)") {
            continue;
        }
        let lower = before.to_ascii_lowercase();
        for broad in BROAD_PRINCIPALS {
            if let Some(pos) = lower.rfind(broad) {
                // Must be the whole principal: nothing but whitespace or a
                // path separator-free prefix before it.
                let prefix = &before[..pos];
                if prefix.trim().is_empty() || prefix.ends_with(' ') {
                    let name = before[pos..].trim().to_string();
                    if !found.contains(&name) {
                        found.push(name);
                    }
                }
            }
        }
    }
    found
}

/// One network adapter from `ipconfig /all`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IpconfigAdapter {
    /// Adapter name (`Ethernet 2`, `OpenVPN Wintun`).
    pub name: String,
    /// Driver description (`TAP-Windows Adapter V9`).
    pub description: String,
    /// False when `Media State` says the cable is unplugged / not connected.
    pub connected: bool,
}

/// Parses `ipconfig /all` (English). Adapters are introduced by an unindented
/// `... adapter <name>:` line followed by indented `Key . . . : value` lines.
#[must_use]
pub fn parse_ipconfig_adapters(output: &str) -> Vec<IpconfigAdapter> {
    let mut adapters: Vec<IpconfigAdapter> = Vec::new();
    for line in output.lines() {
        let line = line.trim_end();
        let indented = line.starts_with(' ') || line.starts_with('\t');
        if !indented && line.ends_with(':') {
            if let Some(pos) = line.find(" adapter ") {
                adapters.push(IpconfigAdapter {
                    name: line[pos + " adapter ".len()..line.len() - 1]
                        .trim()
                        .to_string(),
                    description: String::new(),
                    connected: true,
                });
            }
            continue;
        }
        let Some(current) = adapters.last_mut() else {
            continue;
        };
        let trimmed = line.trim_start();
        let Some((key, value)) = trimmed.split_once(':') else {
            continue;
        };
        let key = key.trim_end_matches([' ', '.']).to_ascii_lowercase();
        if key == "description" {
            current.description = value.trim().to_string();
        } else if key == "media state" && value.to_ascii_lowercase().contains("disconnected") {
            current.connected = false;
        }
    }
    adapters
}

/// Words in an adapter name or description that mark a VPN or tunnel.
const VPN_WORDS: [&str; 13] = [
    "vpn",
    "tap-windows",
    "wintun",
    "wireguard",
    "anyconnect",
    "cisco",
    "tailscale",
    "zerotier",
    "nordlynx",
    "forticlient",
    "globalprotect",
    "juniper",
    "pulse secure",
];

/// True when a name or description looks like a VPN/tunnel adapter.
#[must_use]
pub fn looks_like_vpn_adapter(text: &str) -> bool {
    let lower = text.to_ascii_lowercase();
    VPN_WORDS.iter().any(|w| lower.contains(w))
}

/// The connected adapters that look like VPNs, as `name (description)`.
#[must_use]
pub fn vpn_adapters(adapters: &[IpconfigAdapter]) -> Vec<String> {
    adapters
        .iter()
        .filter(|a| a.connected)
        .filter(|a| looks_like_vpn_adapter(&a.name) || looks_like_vpn_adapter(&a.description))
        .map(|a| {
            if a.description.is_empty() {
                a.name.clone()
            } else {
                format!("{} ({})", a.name, a.description)
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cloud_tags() {
        // IO_REPARSE_TAG_CLOUD and the variants _1 .. _F
        assert!(is_cloud_reparse_tag(0x9000_001A));
        assert!(is_cloud_reparse_tag(0x9000_601A)); // CLOUD_6 (OneDrive)
        assert!(is_cloud_reparse_tag(0x9000_F01A));
        assert!(!is_cloud_reparse_tag(IO_REPARSE_TAG_SYMLINK));
        assert!(!is_cloud_reparse_tag(IO_REPARSE_TAG_MOUNT_POINT));
        assert!(!is_cloud_reparse_tag(0x8000_0013)); // dedup
        assert!(!is_cloud_reparse_tag(0x8000_001B)); // AppExecLink
        assert!(!is_cloud_reparse_tag(0xA000_001D)); // LX_SYMLINK (WSL)
        assert!(!is_cloud_reparse_tag(0x9000_001B));
        assert!(!is_cloud_reparse_tag(0));
    }

    #[test]
    fn attributes() {
        use AttrVerdict::{Allow, Exclude};
        let plain = 0x20; // ARCHIVE
        assert_eq!(
            judge_attributes(plain, false),
            Allow {
                cloud: false,
                reparse: false
            }
        );
        assert_eq!(judge_attributes(ATTR_HIDDEN | plain, false), Exclude);
        assert_eq!(judge_attributes(ATTR_SYSTEM, false), Exclude);
        assert_eq!(judge_attributes(ATTR_DEVICE, false), Exclude);
        assert_eq!(judge_attributes(ATTR_HIDDEN | ATTR_SYSTEM, false), Exclude);
        // a symlink or junction (std says symlink) is out whatever else is set
        assert_eq!(judge_attributes(plain, true), Exclude);
        assert_eq!(
            judge_attributes(ATTR_REPARSE_POINT | ATTR_RECALL_ON_DATA_ACCESS, true),
            Exclude
        );
        // reparse point without a cloud attribute: AppExecLink, dedup, WSL, ...
        assert_eq!(judge_attributes(ATTR_REPARSE_POINT, false), Exclude);
        assert_eq!(
            judge_attributes(ATTR_REPARSE_POINT | ATTR_DIRECTORY, false),
            Exclude
        );
        // cloud placeholders are listed but their tag must still be verified
        for flag in [
            ATTR_OFFLINE,
            ATTR_RECALL_ON_OPEN,
            ATTR_RECALL_ON_DATA_ACCESS,
        ] {
            assert_eq!(
                judge_attributes(ATTR_REPARSE_POINT | flag, false),
                Allow {
                    cloud: true,
                    reparse: true
                }
            );
        }
        // offline file that is not a reparse point (legacy HSM)
        assert_eq!(
            judge_attributes(ATTR_OFFLINE, false),
            Allow {
                cloud: true,
                reparse: false
            }
        );
        // hidden cloud file stays hidden
        assert_eq!(
            judge_attributes(
                ATTR_REPARSE_POINT | ATTR_RECALL_ON_OPEN | ATTR_HIDDEN,
                false
            ),
            Exclude
        );
    }

    #[test]
    fn reparse_decision() {
        assert!(reparse_allowed(None));
        assert!(reparse_allowed(Some(0x9000_601A)));
        assert!(!reparse_allowed(Some(IO_REPARSE_TAG_MOUNT_POINT)));
        assert!(!reparse_allowed(Some(IO_REPARSE_TAG_SYMLINK)));
        assert!(!reparse_allowed(Some(0)));
    }

    #[test]
    fn device_names() {
        for bad in [
            "CON",
            "con",
            "Con",
            "PRN",
            "AUX",
            "NUL",
            "nul.txt",
            "NUL.tar.gz",
            "COM1",
            "com9",
            "COM0",
            "COM1.log",
            "LPT1",
            "lpt9.txt",
            "LPT0",
            "CONIN$",
            "conout$",
            "CLOCK$",
            "COM\u{b9}",
            "LPT\u{b2}.txt",
            "COM\u{b3}",
            "NUL .txt",
            "con .log",
        ] {
            assert!(is_reserved_device_name(bad), "{bad:?}");
        }
        for ok in [
            "console",
            "CONFIG",
            "COM10",
            "COMA",
            "LPT",
            "COM",
            "auxiliary",
            "nullable.txt",
            "my.con",
            "x.NUL",
            "prn_report.pdf",
            "NUL_",
            "",
        ] {
            assert!(!is_reserved_device_name(ok), "{ok:?}");
        }
    }

    #[test]
    fn components() {
        for ok in [
            "report.pdf",
            "My Photos",
            "naïve.txt",
            "日本語.txt",
            "x~",
            "a-b_c (1).txt",
            "COM10",
            "console.log",
            "report~1.txt",
            "a.b.c",
            "#hash",
            "name with  two spaces",
            " leading space",
            "$Recycle",
        ] {
            assert!(component_ok(ok), "{ok:?}");
        }
        let cases = [
            ("a.txt:secret", Refusal::IllegalChar),
            ("a.txt::$DATA", Refusal::IllegalChar),
            ("C:", Refusal::IllegalChar),
            ("a\\b", Refusal::IllegalChar),
            ("a/b", Refusal::IllegalChar),
            ("a*b", Refusal::IllegalChar),
            ("a?b", Refusal::IllegalChar),
            ("a\"b", Refusal::IllegalChar),
            ("a<b", Refusal::IllegalChar),
            ("a>b", Refusal::IllegalChar),
            ("a|b", Refusal::IllegalChar),
            ("a\u{0}b", Refusal::IllegalChar),
            ("a\tb", Refusal::IllegalChar),
            ("", Refusal::IllegalChar),
            ("file.txt.", Refusal::TrailingDotOrSpace),
            ("file.txt ", Refusal::TrailingDotOrSpace),
            ("dir.", Refusal::TrailingDotOrSpace),
            ("a. ", Refusal::TrailingDotOrSpace),
            ("...", Refusal::TrailingDotOrSpace),
            ("CON", Refusal::DeviceName),
            ("nul.txt", Refusal::DeviceName),
            ("COM1.log", Refusal::DeviceName),
            ("$MFT", Refusal::NtfsMetafile),
            ("$extend", Refusal::NtfsMetafile),
        ];
        for (name, why) in cases {
            assert_eq!(component_refusal(name), Some(why), "{name:?}");
        }
    }

    #[test]
    fn short_names() {
        for suspect in ["PROGRA~1", "docume~2.txt", "WINDOW~1", "a~1", "x~12.exe"] {
            assert!(short_name_suspect(suspect), "{suspect}");
        }
        for fine in [
            "Program Files",
            "tilde~",
            "a~b",
            "~",
            "~$doc.docx",
            "~abc",
            "",
        ] {
            assert!(!short_name_suspect(fine), "{fine}");
        }
        // the alias resolves to a different long name: refuse
        assert!(!long_name_matches("PROGRA~1", "Program Files"));
        assert!(!long_name_matches("docume~1", "Documents and Settings"));
        // a real file that merely looks like a short name: allow
        assert!(long_name_matches("report~1.txt", "report~1.txt"));
        assert!(long_name_matches("Report~1.TXT", "report~1.txt"));
    }

    #[test]
    fn display_paths() {
        assert_eq!(display_path(r"\\?\C:\Users\a\b.txt"), r"C:\Users\a\b.txt");
        assert_eq!(display_path(r"\\?\c:\"), r"c:\");
        assert_eq!(display_path(r"\\?\UNC\srv\share\x"), r"\\srv\share\x");
        // not a verbatim path
        assert_eq!(display_path(r"C:\Users\a"), r"C:\Users\a");
        assert_eq!(display_path("/home/a"), "/home/a");
        // other verbatim forms stay as they are
        assert_eq!(display_path(r"\\?\Volume{1234}\x"), r"\\?\Volume{1234}\x");
        assert_eq!(
            display_path(r"\\?\GLOBALROOT\Device\x"),
            r"\\?\GLOBALROOT\Device\x"
        );
        // not safe without the prefix
        assert_eq!(display_path(r"\\?\C:\dir\CON\x"), r"\\?\C:\dir\CON\x");
        assert_eq!(display_path(r"\\?\C:\dir.\x"), r"\\?\C:\dir.\x");
        assert_eq!(display_path(r"\\?\C:\dir \x"), r"\\?\C:\dir \x");
        // too long for the classic limit
        let long = format!(r"\\?\C:\{}", "a".repeat(300));
        assert_eq!(display_path(&long), long);
        let ok_len = format!(r"\\?\C:\{}", "a".repeat(200));
        assert_eq!(display_path(&ok_len), ok_len[4..]);
    }

    #[test]
    fn registry_output_is_parsed() {
        let out = "\r\nHKEY_LOCAL_MACHINE\\SOFTWARE\\WOW6432Node\\Microsoft\\EdgeUpdate\\Clients\\{F3017226-FE2A-4295-8BDF-00C3A9A7E4C5}\r\n    pv    REG_SZ    120.0.2210.91\r\n\r\n";
        assert_eq!(parse_reg_pv(out).as_deref(), Some("120.0.2210.91"));
        assert_eq!(parse_reg_pv("    pv    REG_SZ    0.0.0.0\n"), None);
        assert_eq!(parse_reg_pv("    pv    REG_SZ    \n"), None);
        assert_eq!(parse_reg_pv("    pv    REG_DWORD    0x1\n"), None);
        assert_eq!(
            parse_reg_pv(
                "ERROR: The system was unable to find the specified registry key or value."
            ),
            None
        );
        assert_eq!(parse_reg_pv("    pv    REG_SZ    not-a-version\n"), None);
        assert_eq!(parse_reg_pv(""), None);
        let keys = webview2_registry_keys();
        assert!(keys[0].contains("WOW6432Node") && keys[2].starts_with("HKCU"));
        assert!(keys.iter().all(|k| k.ends_with(WEBVIEW2_CLIENT_ID)));
    }

    #[test]
    fn broad_acl_entries_are_found() {
        let private = "C:\\Users\\a\\AppData\\Roaming\\alchemydrop\\identity NT AUTHORITY\\SYSTEM:(OI)(CI)(F)\n                                                  BUILTIN\\Administrators:(OI)(CI)(F)\n                                                  DESKTOP-1\\a:(OI)(CI)(F)\n\nSuccessfully processed 1 files; Failed processing 0 files\n";
        assert!(broad_acl_principals(private).is_empty());
        let shared = "D:\\share\\identity BUILTIN\\Users:(OI)(CI)(RX)\n                      Everyone:(OI)(CI)(F)\n                      NT AUTHORITY\\Authenticated Users:(M)\n                      DESKTOP-1\\a:(F)\n";
        assert_eq!(
            broad_acl_principals(shared),
            [
                "BUILTIN\\Users",
                "Everyone",
                "NT AUTHORITY\\Authenticated Users"
            ]
        );
        // deny entries and look-alikes do not count
        assert!(broad_acl_principals("p Everyone:(DENY)(R)\n").is_empty());
        assert!(broad_acl_principals("p NotEveryone:(F)\n").is_empty());
        assert!(broad_acl_principals("").is_empty());
    }

    const IPCONFIG: &str = "\
Windows IP Configuration\r
\r
   Host Name . . . . . . . . . . . . : DESKTOP-1\r
\r
Ethernet adapter Ethernet:\r
\r
   Media State . . . . . . . . . . . : Media disconnected\r
   Description . . . . . . . . . . . : Intel(R) Ethernet Connection\r
\r
Ethernet adapter Ethernet 2:\r
\r
   Connection-specific DNS Suffix  . : corp.example\r
   Description . . . . . . . . . . . : Cisco AnyConnect Secure Mobility Client Virtual Miniport Adapter for Windows x64\r
   IPv4 Address. . . . . . . . . . . : 10.8.0.2(Preferred)\r
\r
Unknown adapter OpenVPN Wintun:\r
\r
   Media State . . . . . . . . . . . : Media disconnected\r
   Description . . . . . . . . . . . : Wintun Userspace Tunnel\r
\r
Wireless LAN adapter Wi-Fi:\r
\r
   Description . . . . . . . . . . . : Intel(R) Wi-Fi 6 AX201 160MHz\r
   IPv4 Address. . . . . . . . . . . : 192.168.1.20(Preferred)\r
";

    #[test]
    fn ipconfig_adapters_and_vpns() {
        let adapters = parse_ipconfig_adapters(IPCONFIG);
        let names: Vec<&str> = adapters.iter().map(|a| a.name.as_str()).collect();
        assert_eq!(names, ["Ethernet", "Ethernet 2", "OpenVPN Wintun", "Wi-Fi"]);
        assert!(!adapters[0].connected && adapters[1].connected && adapters[3].connected);
        assert!(adapters[1].description.starts_with("Cisco AnyConnect"));
        // a disconnected tunnel is not reported; a connected Cisco adapter is
        assert_eq!(
            vpn_adapters(&adapters),
            ["Ethernet 2 (Cisco AnyConnect Secure Mobility Client Virtual Miniport Adapter for Windows x64)"]
        );
        assert!(looks_like_vpn_adapter("TAP-Windows Adapter V9"));
        assert!(looks_like_vpn_adapter("WireGuard Tunnel"));
        assert!(looks_like_vpn_adapter("Tailscale"));
        assert!(!looks_like_vpn_adapter("Intel(R) Wi-Fi 6 AX201"));
        assert!(parse_ipconfig_adapters("").is_empty());
        assert!(parse_ipconfig_adapters("garbage\nno adapters").is_empty());
    }

    #[test]
    fn verbatim() {
        assert_eq!(verbatim_path(r"C:\Users\a"), r"\\?\C:\Users\a");
        assert_eq!(verbatim_path("C:/Users/a"), r"\\?\C:\Users\a");
        assert_eq!(verbatim_path(r"\\srv\share\x"), r"\\?\UNC\srv\share\x");
        assert_eq!(verbatim_path(r"\\?\C:\x"), r"\\?\C:\x");
        assert_eq!(verbatim_path(r"\\.\PhysicalDrive0"), r"\\.\PhysicalDrive0");
        assert_eq!(verbatim_path(r"rel\path"), r"rel\path");
        // a 400-character path keeps every component
        let deep = format!(r"C:\{}\file.txt", vec!["d".repeat(40); 10].join("\\"));
        assert!(deep.len() >= 400);
        let v = verbatim_path(&deep);
        assert!(v.starts_with(r"\\?\C:\"));
        assert_eq!(v.len(), deep.len() + 4);
        assert_eq!(display_path(&v), v, "too long to shorten safely");
    }
}
