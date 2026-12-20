//! Linux environment helpers: **pure** parsers and decisions.
//!
//! Nothing here touches the system or uses `unsafe`; callers read
//! `/proc/version`, `/etc/os-release` or run `ldconfig -p` and pass the text in.
//! That keeps the logic unit-testable with fixtures on any OS (this module is
//! compiled everywhere on purpose), while the reading itself is gated with
//! `cfg(target_os = "linux")` in the callers (`alchemydrop doctor`).
//!
//! The Linux behaviour that *is* platform code lives next door in
//! `platform::unix` (`O_NOFOLLOW`, `posix_fadvise`) and in `vfs::names`
//! (non-UTF-8 file names).

/// The shared library the GUI flavour needs for its window (WebKitGTK 4.1).
pub const WEBKIT_LIB: &str = "libwebkit2gtk-4.1.so";
/// GTK 3, the other runtime dependency of the GUI flavour.
pub const GTK_LIB: &str = "libgtk-3.so";

/// True when the kernel version string says this is Windows Subsystem for
/// Linux (`/proc/version` mentions `microsoft` on WSL1 and WSL2).
#[must_use]
pub fn is_wsl(proc_version: &str) -> bool {
    proc_version.to_ascii_lowercase().contains("microsoft")
}

/// True when `ldconfig -p` output lists a library whose file name starts with
/// `lib_prefix` (for example [`WEBKIT_LIB`]: `libwebkit2gtk-4.1.so.0`). The
/// prefix keeps `libwebkit2gtk-4.0.so` (the older API) from matching 4.1.
#[must_use]
pub fn ldconfig_lists(ldconfig_output: &str, lib_prefix: &str) -> bool {
    ldconfig_output.lines().any(|line| {
        line.split_whitespace().next().is_some_and(|name| {
            name == lib_prefix
                || name
                    .strip_prefix(lib_prefix)
                    .is_some_and(|rest| rest.starts_with('.'))
        })
    })
}

/// Package family, for install hints.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DistroFamily {
    /// Debian, Ubuntu, Mint, Pop!_OS, Raspberry Pi OS, ...
    Debian,
    /// Fedora, RHEL, CentOS Stream, Rocky, Alma, ...
    Fedora,
    /// Anything else (Arch, Alpine, openSUSE, ...).
    Other,
}

/// The fields of `/etc/os-release` that matter here.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct OsRelease {
    /// `ID=`.
    pub id: String,
    /// `ID_LIKE=` (space separated in the file).
    pub id_like: Vec<String>,
    /// `PRETTY_NAME=`.
    pub pretty_name: Option<String>,
}

impl OsRelease {
    /// Parses the `KEY=value` / `KEY="value"` lines of `/etc/os-release`.
    #[must_use]
    pub fn parse(text: &str) -> Self {
        let mut out = Self::default();
        for line in text.lines() {
            let Some((key, value)) = line.split_once('=') else {
                continue;
            };
            let value = value.trim().trim_matches('"').trim_matches('\'');
            match key.trim() {
                "ID" => out.id = value.to_ascii_lowercase(),
                "ID_LIKE" => {
                    out.id_like = value
                        .split_whitespace()
                        .map(str::to_ascii_lowercase)
                        .collect();
                }
                "PRETTY_NAME" if !value.is_empty() => out.pretty_name = Some(value.to_string()),
                _ => {}
            }
        }
        out
    }

    /// Which package family this distribution belongs to.
    #[must_use]
    pub fn family(&self) -> DistroFamily {
        let any = |names: &[&str]| {
            names
                .iter()
                .any(|n| self.id == *n || self.id_like.iter().any(|l| l == n))
        };
        if any(&["debian", "ubuntu"]) {
            DistroFamily::Debian
        } else if any(&["fedora", "rhel", "centos"]) {
            DistroFamily::Fedora
        } else {
            DistroFamily::Other
        }
    }
}

/// The package that provides WebKitGTK 4.1, for the GUI flavour.
#[must_use]
pub fn webkit_install_hint(family: DistroFamily) -> &'static str {
    match family {
        DistroFamily::Debian => "sudo apt install libwebkit2gtk-4.1-0",
        DistroFamily::Fedora => "sudo dnf install webkit2gtk4.1",
        DistroFamily::Other => {
            "install your distribution's WebKitGTK 4.1 package (libwebkit2gtk-4.1)"
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const LDCONFIG_UBUNTU: &str = "\
1523 libs found in cache `/etc/ld.so.cache'
\tlibwebkit2gtk-4.1.so.0 (libc6,x86-64) => /lib/x86_64-linux-gnu/libwebkit2gtk-4.1.so.0
\tlibwebkit2gtk-4.0.so.37 (libc6,x86-64) => /lib/x86_64-linux-gnu/libwebkit2gtk-4.0.so.37
\tlibgtk-3.so.0 (libc6,x86-64) => /lib/x86_64-linux-gnu/libgtk-3.so.0
\tlibz.so.1 (libc6,x86-64) => /lib/x86_64-linux-gnu/libz.so.1
";

    #[test]
    fn ldconfig_lookup_matches_the_right_api_version() {
        assert!(ldconfig_lists(LDCONFIG_UBUNTU, WEBKIT_LIB));
        assert!(ldconfig_lists(LDCONFIG_UBUNTU, GTK_LIB));
        // only the old 4.0 API is installed: no match for 4.1
        let old_only =
            "\tlibwebkit2gtk-4.0.so.37 (libc6,x86-64) => /usr/lib/libwebkit2gtk-4.0.so.37\n";
        assert!(!ldconfig_lists(old_only, WEBKIT_LIB));
        assert!(!ldconfig_lists("", WEBKIT_LIB));
        assert!(!ldconfig_lists("no libraries here\n", GTK_LIB));
        // a different library that merely starts with the same letters is not a match
        assert!(!ldconfig_lists("\tlibgtk-3.sofoo (x) => /x\n", GTK_LIB));
        assert!(ldconfig_lists(
            "\tlibgtk-3.so (libc6) => /usr/lib/libgtk-3.so\n",
            GTK_LIB
        ));
    }

    #[test]
    fn wsl_is_detected_from_the_kernel_string() {
        assert!(is_wsl(
            "Linux version 5.15.90.1-microsoft-standard-WSL2 (oe-user@oe-host) (gcc ...)"
        ));
        assert!(is_wsl(
            "Linux version 4.4.0-19041-Microsoft (Microsoft@Microsoft.com)"
        ));
        assert!(!is_wsl(
            "Linux version 6.5.0-35-generic (buildd@lcy02-amd64-079) (x86_64-linux-gnu-gcc-12 ...)"
        ));
        assert!(!is_wsl(""));
    }

    #[test]
    fn os_release_parsing_and_families() {
        let ubuntu = OsRelease::parse(
            "PRETTY_NAME=\"Ubuntu 22.04.4 LTS\"\nNAME=\"Ubuntu\"\nID=ubuntu\nID_LIKE=debian\n",
        );
        assert_eq!(ubuntu.id, "ubuntu");
        assert_eq!(ubuntu.pretty_name.as_deref(), Some("Ubuntu 22.04.4 LTS"));
        assert_eq!(ubuntu.family(), DistroFamily::Debian);

        let fedora = OsRelease::parse(
            "NAME=\"Fedora Linux\"\nID=fedora\nPRETTY_NAME=\"Fedora Linux 40 (KDE Plasma)\"\n",
        );
        assert_eq!(fedora.family(), DistroFamily::Fedora);

        let rocky = OsRelease::parse("ID=\"rocky\"\nID_LIKE=\"rhel centos fedora\"\n");
        assert_eq!(rocky.id, "rocky");
        assert_eq!(rocky.family(), DistroFamily::Fedora);

        let mint = OsRelease::parse("ID=linuxmint\nID_LIKE=\"ubuntu debian\"\n");
        assert_eq!(mint.family(), DistroFamily::Debian);

        for other in [
            "ID=arch\n",
            "ID=alpine\n",
            "ID=opensuse-tumbleweed\nID_LIKE=\"opensuse suse\"\n",
            "",
        ] {
            assert_eq!(
                OsRelease::parse(other).family(),
                DistroFamily::Other,
                "{other}"
            );
        }
    }

    #[test]
    fn install_hints_name_the_right_package() {
        assert!(webkit_install_hint(DistroFamily::Debian).contains("libwebkit2gtk-4.1-0"));
        assert!(webkit_install_hint(DistroFamily::Fedora).contains("webkit2gtk4.1"));
        assert!(webkit_install_hint(DistroFamily::Other).contains("WebKitGTK 4.1"));
    }
}
