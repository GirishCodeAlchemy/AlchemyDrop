//! Path autocomplete for the dashboard's "create share" form.
//!
//! Only entries **under the user's home directory** are ever returned:
//! hidden entries, symbolic links and special files are skipped, `..`
//! components are rejected, and the directory being listed is canonicalised
//! and must stay inside the (canonical) home directory.

use alchemydrop_core::vfs;
use std::{
    cmp::Ordering,
    fs,
    path::{Component, Path, PathBuf},
};

/// Most suggestions returned.
pub const MAX_SUGGESTIONS: usize = 50;
/// Directory entries examined per request (bounds the work in huge folders).
const MAX_SCANNED: usize = 20_000;
/// Longest accepted prefix.
const MAX_PREFIX_LEN: usize = 1024;

/// Why a prefix was refused.
#[derive(Debug, PartialEq, Eq)]
pub enum SuggestError {
    /// Contains `..`, NUL or is absurdly long.
    Invalid,
    /// Resolves outside the home directory.
    OutsideHome,
}

/// The user's home directory from the environment.
#[must_use]
pub fn home_from_env() -> Option<PathBuf> {
    let var = if cfg!(windows) { "USERPROFILE" } else { "HOME" };
    std::env::var_os(var)
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
}

/// Lists shareable entries below `home` whose path starts with `prefix`.
///
/// `prefix` may be absolute, start with `~/`, or be relative to `home`. An
/// empty prefix lists the home directory itself.
///
/// # Errors
/// [`SuggestError`] for traversal attempts and paths outside `home`.
pub fn suggest(home: &Path, prefix: &str) -> Result<Vec<String>, SuggestError> {
    if prefix.len() > MAX_PREFIX_LEN || prefix.contains('\0') {
        return Err(SuggestError::Invalid);
    }
    if Path::new(prefix)
        .components()
        .any(|c| matches!(c, Component::ParentDir))
    {
        return Err(SuggestError::Invalid);
    }
    let Ok(home) = home.canonicalize() else {
        return Ok(Vec::new());
    };

    let expanded: PathBuf = if prefix.is_empty() || prefix == "~" {
        let mut p = home.clone();
        p.push("");
        p
    } else if let Some(rest) = prefix.strip_prefix("~/") {
        let mut p = home.join(rest);
        if rest.is_empty() || rest.ends_with('/') {
            p.push("");
        }
        p
    } else if Path::new(prefix).is_absolute() {
        PathBuf::from(prefix)
    } else {
        home.join(prefix)
    };

    // Split on the text, not the `Path`: `Path` would swallow a trailing `.`.
    let text = expanded.to_string_lossy().into_owned();
    let Some(cut) = text.rfind(['/', std::path::MAIN_SEPARATOR]) else {
        return Ok(Vec::new());
    };
    let dir = PathBuf::from(&text[..=cut]);
    let name_prefix = text[cut + 1..].to_string();

    // A directory that does not exist (yet) simply has no suggestions.
    let Ok(dir) = dir.canonicalize() else {
        return Ok(Vec::new());
    };
    if !dir.starts_with(&home) {
        return Err(SuggestError::OutsideHome);
    }
    let Ok(read) = fs::read_dir(&dir) else {
        return Ok(Vec::new());
    };

    let wanted = name_prefix.to_lowercase();
    let mut found: Vec<(bool, String)> = Vec::new();
    for entry in read.take(MAX_SCANNED).flatten() {
        let name = entry.file_name();
        let Some(name_str) = name.to_str() else {
            continue;
        };
        if !name_str.to_lowercase().starts_with(&wanted) {
            continue;
        }
        let path = entry.path();
        let Ok(meta) = fs::symlink_metadata(&path) else {
            continue;
        };
        if !vfs::is_shareable(&path, &meta, &name) {
            continue;
        }
        found.push((meta.is_dir(), name_str.to_string()));
    }
    found.sort_by(|a, b| match (a.0, b.0) {
        (true, false) => Ordering::Less,
        (false, true) => Ordering::Greater,
        _ => a.1.to_lowercase().cmp(&b.1.to_lowercase()),
    });
    Ok(found
        .into_iter()
        .take(MAX_SUGGESTIONS)
        .map(|(is_dir, name)| {
            let mut s = dir.join(name).to_string_lossy().into_owned();
            if is_dir {
                s.push('/');
            }
            s
        })
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Home(PathBuf);
    impl Home {
        fn new() -> Self {
            let p = std::env::temp_dir().join(format!(
                "adrop-home-{}-{}",
                std::process::id(),
                alchemydrop_core::util::random_alnum(8)
            ));
            fs::create_dir_all(p.join("Documents/Taxes")).unwrap();
            fs::create_dir_all(p.join("Downloads")).unwrap();
            fs::create_dir_all(p.join(".ssh")).unwrap();
            fs::write(p.join("Documents/report.txt"), b"x").unwrap();
            fs::write(p.join("Documents/.hidden.txt"), b"x").unwrap();
            fs::write(p.join("notes.md"), b"x").unwrap();
            Self(p.canonicalize().unwrap())
        }
    }
    impl Drop for Home {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn names(home: &Path, v: &[String]) -> Vec<String> {
        let base = format!("{}/", home.display());
        v.iter()
            .map(|p| p.strip_prefix(&base).unwrap().to_string())
            .collect()
    }

    #[test]
    fn lists_the_home_directory_without_hidden_entries() {
        let h = Home::new();
        let all = suggest(&h.0, "").unwrap();
        assert_eq!(names(&h.0, &all), ["Documents/", "Downloads/", "notes.md"]);
        assert_eq!(suggest(&h.0, "~").unwrap(), all);
        assert_eq!(suggest(&h.0, "~/").unwrap(), all);
    }

    #[test]
    fn completes_names_case_insensitively_in_every_spelling() {
        let h = Home::new();
        let abs = format!("{}/do", h.0.display());
        for prefix in [abs.as_str(), "do", "~/do", "DO"] {
            let got = suggest(&h.0, prefix).unwrap();
            assert_eq!(names(&h.0, &got), ["Documents/", "Downloads/"], "{prefix}");
        }
        let got = suggest(&h.0, "Documents/").unwrap();
        assert_eq!(
            names(&h.0, &got),
            ["Documents/Taxes/", "Documents/report.txt"]
        );
        let got = suggest(&h.0, "Documents/r").unwrap();
        assert_eq!(names(&h.0, &got), ["Documents/report.txt"]);
        assert!(suggest(&h.0, "nothing-here").unwrap().is_empty());
        assert!(suggest(&h.0, "missing/dir/x").unwrap().is_empty());
    }

    #[test]
    fn hidden_entries_never_show_even_when_asked_for() {
        let h = Home::new();
        assert!(suggest(&h.0, ".").unwrap().is_empty());
        assert!(suggest(&h.0, ".ss").unwrap().is_empty());
        assert!(suggest(&h.0, ".ssh/")
            .unwrap()
            .iter()
            .all(|p| !p.contains(".ssh/.")));
        let docs = suggest(&h.0, "Documents/.").unwrap();
        assert!(docs.is_empty(), "{docs:?}");
    }

    #[test]
    fn traversal_and_outside_paths_are_refused() {
        let h = Home::new();
        for bad in [
            "..",
            "../",
            "Documents/../../etc",
            "~/../..",
            "/Documents/../../../etc/passwd",
            "a\0b",
        ] {
            assert_eq!(suggest(&h.0, bad), Err(SuggestError::Invalid), "{bad:?}");
        }
        assert_eq!(suggest(&h.0, "/etc/"), Err(SuggestError::OutsideHome));
        assert_eq!(suggest(&h.0, "/etc/pas"), Err(SuggestError::OutsideHome));
        assert_eq!(suggest(&h.0, "/"), Err(SuggestError::OutsideHome));
        assert_eq!(
            suggest(&h.0, &"x".repeat(MAX_PREFIX_LEN + 1)),
            Err(SuggestError::Invalid)
        );
    }

    #[cfg(unix)]
    #[test]
    fn symlinks_are_not_listed_and_do_not_lead_outside() {
        let h = Home::new();
        std::os::unix::fs::symlink("/etc", h.0.join("etc-link")).unwrap();
        std::os::unix::fs::symlink(h.0.join("Documents"), h.0.join("docs-link")).unwrap();
        let all = suggest(&h.0, "").unwrap();
        assert!(all.iter().all(|p| !p.contains("link")), "{all:?}");
        // Asking for the inside of a link that points outside is refused.
        assert_eq!(suggest(&h.0, "etc-link/"), Err(SuggestError::OutsideHome));
    }

    #[test]
    fn results_are_capped() {
        let h = Home::new();
        let many = h.0.join("many");
        fs::create_dir(&many).unwrap();
        for i in 0..(MAX_SUGGESTIONS + 30) {
            fs::write(many.join(format!("f{i:03}.txt")), b"").unwrap();
        }
        assert_eq!(suggest(&h.0, "many/").unwrap().len(), MAX_SUGGESTIONS);
    }
}
