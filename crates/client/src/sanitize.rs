//! Turns a virtual path from the (untrusted) manifest into a safe relative path.
//!
//! The sender is not trusted: a malicious or buggy manifest must never make
//! the client write outside the output directory or create odd file names.
//! Rules (applied on every OS so a tree looks the same everywhere):
//! * absolute paths, empty/`.`/`..` components, NUL and control characters,
//!   and an empty result are **rejected**;
//! * characters illegal on Windows (`< > : " | ? * \`) become `_`;
//! * Windows reserved device names (`CON`, `NUL`, `COM1`, … also with an
//!   extension) get a `_` prefix; trailing dots and spaces become `_`;
//! * components are limited to what still fits the `.alchemydrop-part` suffix in 255 bytes.

use std::path::{Component, Path, PathBuf};

/// File-system limit for one name, in bytes.
const MAX_COMPONENT_BYTES: usize = 255;
/// Suffix of the temporary file a download is written to.
pub const PART_SUFFIX: &str = ".alchemydrop-part";

/// A vpath that passed the checks.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SafePath {
    /// The cleaned components.
    pub components: Vec<String>,
    /// True when something had to be replaced (reported to the user).
    pub changed: bool,
}

impl SafePath {
    /// `components` joined with `/` (for messages and collision checks).
    #[must_use]
    pub fn display(&self) -> String {
        self.components.join("/")
    }

    /// Joins onto `root` (which the caller has already canonicalised).
    #[must_use]
    pub fn join_to(&self, root: &Path) -> PathBuf {
        let mut p = root.to_path_buf();
        for c in &self.components {
            p.push(c);
        }
        p
    }
}

/// Why a vpath was refused.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum Rejected {
    /// Empty path.
    #[error("empty path")]
    Empty,
    /// Starts with `/` or `\` or a drive prefix.
    #[error("absolute path")]
    Absolute,
    /// Contains `.` / `..` / empty components.
    #[error("path traversal")]
    Traversal,
    /// Contains NUL or other control characters.
    #[error("control characters in the name")]
    ControlChars,
    /// A component is longer than the file-system limit.
    #[error("name too long")]
    TooLong,
}

fn is_reserved(stem: &str) -> bool {
    let s = stem.to_ascii_uppercase();
    matches!(s.as_str(), "CON" | "PRN" | "AUX" | "NUL")
        || (s.len() == 4
            && (s.starts_with("COM") || s.starts_with("LPT"))
            && s.as_bytes()[3].is_ascii_digit()
            && s.as_bytes()[3] != b'0')
}

/// Sanitises one component. `None` means "reject".
fn clean_component(raw: &str) -> Result<(String, bool), Rejected> {
    if raw.is_empty() || raw == "." || raw == ".." {
        return Err(Rejected::Traversal);
    }
    if raw.chars().any(char::is_control) {
        return Err(Rejected::ControlChars);
    }
    let mut changed = false;
    let mut out: String = raw
        .chars()
        .map(|c| {
            if matches!(c, '<' | '>' | ':' | '"' | '|' | '?' | '*' | '\\' | '/') {
                changed = true;
                '_'
            } else {
                c
            }
        })
        .collect();
    // Trailing dots and spaces are stripped by Windows; keep them visible instead.
    if out.ends_with('.') || out.ends_with(' ') {
        out.pop();
        out.push('_');
        changed = true;
    }
    let stem = out.split('.').next().unwrap_or("");
    if is_reserved(stem.trim_end()) {
        out.insert(0, '_');
        changed = true;
    }
    if out.len() + PART_SUFFIX.len() > MAX_COMPONENT_BYTES {
        return Err(Rejected::TooLong);
    }
    Ok((out, changed))
}

/// Checks and cleans a manifest vpath.
///
/// # Errors
/// [`Rejected`] for anything that cannot be made safe.
pub fn sanitize_vpath(vpath: &str) -> Result<SafePath, Rejected> {
    if vpath.is_empty() {
        return Err(Rejected::Empty);
    }
    if vpath.starts_with('/') || vpath.starts_with('\\') {
        return Err(Rejected::Absolute);
    }
    let mut components = Vec::new();
    let mut changed = false;
    for raw in vpath.split('/') {
        let (clean, was_changed) = clean_component(raw)?;
        changed |= was_changed;
        components.push(clean);
    }
    // Belt and braces: the result must be a plain relative path.
    let joined: PathBuf = components.iter().collect();
    if joined
        .components()
        .any(|c| !matches!(c, Component::Normal(_)))
    {
        return Err(Rejected::Traversal);
    }
    Ok(SafePath {
        components,
        changed,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ok(v: &str) -> SafePath {
        sanitize_vpath(v).unwrap_or_else(|e| panic!("{v}: {e}"))
    }

    #[test]
    fn plain_paths_pass_unchanged() {
        let p = ok("Photos/2024/\u{e9}t\u{e9} (1).jpg");
        assert_eq!(p.display(), "Photos/2024/\u{e9}t\u{e9} (1).jpg");
        assert!(!p.changed);
        assert!(!ok("a b/c.txt").changed);
        assert!(
            !ok(".hidden-looking/x").changed,
            "dot-prefixed names are not special here"
        );
    }

    #[test]
    fn traversal_and_absolute_paths_are_rejected() {
        assert_eq!(sanitize_vpath("../../evil"), Err(Rejected::Traversal));
        assert_eq!(sanitize_vpath("a/../../evil"), Err(Rejected::Traversal));
        assert_eq!(sanitize_vpath("a/./b"), Err(Rejected::Traversal));
        assert_eq!(sanitize_vpath("a//b"), Err(Rejected::Traversal));
        assert_eq!(sanitize_vpath("a/"), Err(Rejected::Traversal));
        assert_eq!(sanitize_vpath("/etc/passwd"), Err(Rejected::Absolute));
        assert_eq!(sanitize_vpath("\\windows\\x"), Err(Rejected::Absolute));
        assert_eq!(sanitize_vpath(""), Err(Rejected::Empty));
        assert_eq!(sanitize_vpath("a/b\0c"), Err(Rejected::ControlChars));
        assert_eq!(sanitize_vpath("a/b\nc"), Err(Rejected::ControlChars));
    }

    #[test]
    fn windows_forms_are_neutralised() {
        let p = ok("C:\\x\\y.txt");
        assert_eq!(p.components, vec!["C__x_y.txt"]);
        assert!(p.changed);
        assert_eq!(ok("a/b:c?.txt").display(), "a/b_c_.txt");
        assert_eq!(ok("CON").display(), "_CON");
        assert_eq!(ok("dir/nul.txt").display(), "dir/_nul.txt");
        assert_eq!(ok("COM1.log").display(), "_COM1.log");
        assert_eq!(ok("lpt9").display(), "_lpt9");
        assert_eq!(ok("COM0").display(), "COM0", "COM0 is not reserved");
        assert_eq!(ok("CONSOLE").display(), "CONSOLE");
        assert_eq!(ok("name.").display(), "name_");
        assert_eq!(ok("name ").display(), "name_");
    }

    #[test]
    fn overlong_names_are_rejected() {
        let long = "a".repeat(300);
        assert_eq!(sanitize_vpath(&long), Err(Rejected::TooLong));
        assert!(sanitize_vpath(&"a".repeat(200)).is_ok());
    }

    #[test]
    fn nothing_escapes_the_root() {
        let root = Path::new("/out");
        for v in ["a/b", "C:\\x", "CON/x", "x:y/z"] {
            let joined = ok(v).join_to(root);
            assert!(joined.starts_with(root), "{v} -> {joined:?}");
        }
    }
}
