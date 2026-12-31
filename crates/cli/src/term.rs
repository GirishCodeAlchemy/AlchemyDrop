//! What the terminal can show: QR style and clipboard support.
//!
//! The decisions are pure functions of the environment (injected, so they
//! are tested with fixtures on every OS). The legacy Windows console host
//! (`conhost.exe`: no `WT_SESSION`, not VS Code, not ConEmu) renders Unicode
//! half-block characters badly with its default raster fonts and ignores the
//! OSC 52 clipboard sequence, so there the QR code is drawn with plain
//! characters and "copy" prints advice instead.

use std::sync::atomic::{AtomicBool, Ordering};

static QR_ASCII: AtomicBool = AtomicBool::new(false);

/// Chooses the QR rendering for the rest of the process.
pub fn set_qr_ascii(on: bool) {
    QR_ASCII.store(on, Ordering::Relaxed);
}

/// True when the QR code is drawn with plain characters.
pub fn qr_ascii() -> bool {
    QR_ASCII.load(Ordering::Relaxed)
}

/// Looks an environment variable up (injected for tests).
pub type Env<'a> = &'a dyn Fn(&str) -> Option<String>;

fn set(env: Env<'_>, name: &str) -> bool {
    env(name).is_some_and(|v| !v.is_empty())
}

/// True for a Windows console that is the legacy host: not Windows Terminal
/// (`WT_SESSION`), not the VS Code terminal (`TERM_PROGRAM`), not ConEmu /
/// ANSICON, and not a Unix-style terminal (`TERM`, e.g. in MSYS2/Git Bash).
#[must_use]
pub fn is_legacy_windows_console(windows: bool, env: Env<'_>) -> bool {
    windows
        && !set(env, "WT_SESSION")
        && !set(env, "TERM_PROGRAM")
        && !set(env, "ConEmuANSI")
        && !set(env, "ANSICON")
        && !set(env, "TERM")
}

/// Whether the QR code should use plain characters. `--qr-ascii` forces it;
/// `ALCHEMYDROP_QR=ascii|blocks` overrides the guess either way.
#[must_use]
pub fn use_ascii_qr(flag: bool, windows: bool, env: Env<'_>) -> bool {
    if flag {
        return true;
    }
    match env("ALCHEMYDROP_QR").as_deref() {
        Some("ascii") => true,
        Some("blocks") => false,
        _ => is_legacy_windows_console(windows, env),
    }
}

/// Whether the OSC 52 clipboard sequence is likely to work.
#[must_use]
pub fn osc52_likely(windows: bool, env: Env<'_>) -> bool {
    !is_legacy_windows_console(windows, env)
}

/// The process environment.
#[must_use]
pub fn process_env(name: &str) -> Option<String> {
    std::env::var(name).ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    fn env(pairs: &[(&str, &str)]) -> impl Fn(&str) -> Option<String> {
        let map: HashMap<String, String> = pairs
            .iter()
            .map(|(k, v)| ((*k).to_string(), (*v).to_string()))
            .collect();
        move |k| map.get(k).cloned()
    }

    #[test]
    fn only_a_bare_windows_console_is_legacy() {
        assert!(is_legacy_windows_console(true, &env(&[])));
        assert!(is_legacy_windows_console(true, &env(&[("TERM", "")])));
        for var in [
            "WT_SESSION",
            "TERM_PROGRAM",
            "ConEmuANSI",
            "ANSICON",
            "TERM",
        ] {
            assert!(
                !is_legacy_windows_console(true, &env(&[(var, "x")])),
                "{var}"
            );
        }
        // never on other systems
        assert!(!is_legacy_windows_console(false, &env(&[])));
    }

    #[test]
    fn qr_style_decision() {
        let bare = env(&[]);
        assert!(use_ascii_qr(true, false, &bare), "the flag always wins");
        assert!(use_ascii_qr(false, true, &bare), "legacy console");
        assert!(!use_ascii_qr(false, false, &bare));
        assert!(!use_ascii_qr(false, true, &env(&[("WT_SESSION", "1")])));
        assert!(use_ascii_qr(
            false,
            false,
            &env(&[("ALCHEMYDROP_QR", "ascii")])
        ));
        assert!(!use_ascii_qr(
            false,
            true,
            &env(&[("ALCHEMYDROP_QR", "blocks")])
        ));
    }

    #[test]
    fn clipboard_guess() {
        assert!(!osc52_likely(true, &env(&[])));
        assert!(osc52_likely(true, &env(&[("WT_SESSION", "x")])));
        assert!(osc52_likely(false, &env(&[])));
    }
}
