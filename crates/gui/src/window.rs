//! Window policy: where the webview may navigate, and the remembered
//! size/position.

use serde::{Deserialize, Serialize};
use std::{
    fs::File,
    io::{self, BufReader, Read, Write},
    path::{Path, PathBuf},
};
use tauri::Url;

/// Size of a first-time window (logical pixels).
pub const DEFAULT_SIZE: (f64, f64) = (1100.0, 720.0);
/// Smallest window (logical pixels).
pub const MIN_SIZE: (f64, f64) = (760.0, 520.0);
/// Largest remembered size; anything beyond is a corrupt file.
const MAX_DIMENSION: f64 = 10_000.0;
/// A saved window is only restored when this much of its title bar is on a monitor.
const VISIBLE_MARGIN: i32 = 64;
/// The state file is tiny; refuse to parse anything bigger.
const MAX_STATE_BYTES: u64 = 16 * 1024;

/// May the webview load `url`? Only the bundled app origin: `tauri://localhost`
/// (macOS, Linux) or `http(s)://tauri.localhost` (Windows). Everything else,
/// including `file:`, `about:` and every remote address, is refused.
#[must_use]
pub fn is_allowed_navigation(url: &Url) -> bool {
    matches!(
        (url.scheme(), url.host_str()),
        ("tauri", Some("localhost")) | ("http" | "https", Some("tauri.localhost"))
    )
}

/// A monitor's area in physical pixels.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MonitorRect {
    /// Left edge.
    pub x: i32,
    /// Top edge.
    pub y: i32,
    /// Width.
    pub width: u32,
    /// Height.
    pub height: u32,
}

impl MonitorRect {
    fn contains(&self, px: i32, py: i32) -> bool {
        let w = i32::try_from(self.width).unwrap_or(i32::MAX);
        let h = i32::try_from(self.height).unwrap_or(i32::MAX);
        px >= self.x
            && py >= self.y
            && px < self.x.saturating_add(w)
            && py < self.y.saturating_add(h)
    }
}

/// What is remembered between runs.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct SavedGeometry {
    /// Inner width, logical pixels.
    pub width: f64,
    /// Inner height, logical pixels.
    pub height: f64,
    /// Outer position (left), physical pixels.
    pub x: Option<i32>,
    /// Outer position (top), physical pixels.
    pub y: Option<i32>,
}

impl Default for SavedGeometry {
    fn default() -> Self {
        Self {
            width: DEFAULT_SIZE.0,
            height: DEFAULT_SIZE.1,
            x: None,
            y: None,
        }
    }
}

impl SavedGeometry {
    /// Makes a loaded value safe to apply: sizes within bounds, and a
    /// position only if it is still on a connected monitor (a laptop that was
    /// docked yesterday must not open its window off-screen today).
    #[must_use]
    pub fn sanitized(self, monitors: &[MonitorRect]) -> Self {
        let fix = |v: f64, min: f64, default: f64| {
            if v.is_finite() {
                v.clamp(min, MAX_DIMENSION)
            } else {
                default
            }
        };
        let width = fix(self.width, MIN_SIZE.0, DEFAULT_SIZE.0);
        let height = fix(self.height, MIN_SIZE.1, DEFAULT_SIZE.1);
        let (x, y) = match (self.x, self.y) {
            (Some(x), Some(y))
                if monitors.iter().any(|m| {
                    m.contains(
                        x.saturating_add(VISIBLE_MARGIN),
                        y.saturating_add(VISIBLE_MARGIN),
                    )
                }) =>
            {
                (Some(x), Some(y))
            }
            _ => (None, None),
        };
        Self {
            width,
            height,
            x,
            y,
        }
    }
}

/// Where the geometry is stored: `<config dir>/alchemydrop/window.json`.
#[must_use]
pub fn state_file() -> Option<PathBuf> {
    let home = || std::env::var_os("HOME").map(PathBuf::from);
    let base = if cfg!(target_os = "macos") {
        home()?.join("Library").join("Application Support")
    } else if cfg!(windows) {
        PathBuf::from(std::env::var_os("APPDATA")?)
    } else {
        match std::env::var_os("XDG_CONFIG_HOME") {
            Some(dir) if !dir.is_empty() => PathBuf::from(dir),
            _ => home()?.join(".config"),
        }
    };
    Some(base.join("alchemydrop").join("window.json"))
}

/// Reads saved geometry; `None` if there is none or it is unreadable.
#[must_use]
pub fn load(path: &Path) -> Option<SavedGeometry> {
    let file = File::open(path).ok()?;
    let reader = BufReader::new(file.take(MAX_STATE_BYTES));
    serde_json::from_reader(reader).ok()
}

/// Writes the geometry, creating the folder if needed.
///
/// # Errors
/// If the folder or file cannot be written.
pub fn save(path: &Path, geometry: &SavedGeometry) -> io::Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let text = serde_json::to_vec_pretty(geometry).map_err(io::Error::other)?;
    // Write next to the target and rename, so a crash never leaves half a file.
    let tmp = path.with_extension("json.tmp");
    let mut file = File::create(&tmp)?;
    file.write_all(&text)?;
    file.sync_all()?;
    std::fs::rename(&tmp, path)
}
