//! Per-share access log: an in-memory ring buffer plus an optional JSONL file.
//!
//! Entries describe *what* a receiver did, never *how it authenticated*:
//! tokens, cookies, session ids and passwords are not part of [`AccessLogEntry`],
//! so they cannot leak into the log (AGENTS.md §2.5).

use crate::util;
use serde::Serialize;
use std::{
    collections::{HashMap, HashSet, VecDeque},
    fs::{File, OpenOptions},
    io::{self, Write},
    net::IpAddr,
    path::Path,
    sync::{mpsc, Mutex, OnceLock},
    time::SystemTime,
};
use ts_rs::TS;

/// Entries kept per share.
pub const RING_CAPACITY: usize = 10_000;

/// What the receiver did.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export)]
pub enum AccessAction {
    /// A receiver signed in.
    SessionOpened,
    /// A wrong password was tried.
    PasswordFailed,
    /// A folder was listed.
    List,
    /// A file was downloaded.
    Download,
    /// A ZIP archive was downloaded.
    ZipDownload,
    /// A file was previewed inline.
    Preview,
    /// The sender kicked the receiver.
    Kicked,
}

/// How the action ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export)]
pub enum AccessOutcome {
    /// Succeeded (instant actions).
    Ok,
    /// Refused (wrong password).
    Denied,
    /// A transfer delivered every byte.
    Completed,
    /// The receiver went away mid-transfer.
    Aborted,
    /// The sender stopped, kicked or expired the transfer.
    Cancelled,
    /// The sender failed to deliver.
    Error,
}

/// One line of the access log.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[ts(export)]
pub struct AccessLogEntry {
    /// Milliseconds since the Unix epoch.
    #[ts(type = "number")]
    pub ts: i64,
    /// Client address.
    pub ip: String,
    /// Short client description, e.g. `Chrome/macOS`.
    pub user_agent: String,
    /// What happened.
    pub action: AccessAction,
    /// Share-relative path (or archive name), when there is one.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub vpath: Option<String>,
    /// Bytes delivered, for transfers.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[ts(optional, type = "number")]
    pub bytes: Option<u64>,
    /// How it ended.
    pub outcome: AccessOutcome,
}

impl AccessLogEntry {
    /// A new entry stamped with the current time.
    #[must_use]
    pub fn new(ip: IpAddr, user_agent: &str, action: AccessAction, outcome: AccessOutcome) -> Self {
        Self {
            ts: util::unix_ms(SystemTime::now()),
            ip: crate::auth::canonical_ip(ip).to_string(),
            user_agent: short_user_agent(user_agent),
            action,
            vpath: None,
            bytes: None,
            outcome,
        }
    }

    /// Adds the path the action concerned.
    #[must_use]
    pub fn with_vpath(mut self, vpath: impl Into<String>) -> Self {
        self.vpath = Some(vpath.into());
        self
    }

    /// Adds the number of bytes delivered.
    #[must_use]
    pub fn with_bytes(mut self, bytes: u64) -> Self {
        self.bytes = Some(bytes);
        self
    }
}

/// Reduces a `User-Agent` header to `Browser/OS` (e.g. `Safari/iOS`).
#[must_use]
pub fn short_user_agent(ua: &str) -> String {
    let ua = ua.trim();
    if ua.is_empty() {
        return "Unknown".to_string();
    }
    let has = |needle: &str| ua.contains(needle);
    let browser = if has("Edg/") || has("EdgA/") || has("EdgiOS/") {
        "Edge"
    } else if has("OPR/") {
        "Opera"
    } else if has("Firefox/") || has("FxiOS/") {
        "Firefox"
    } else if has("Chrome/") || has("CriOS/") {
        "Chrome"
    } else if has("Safari/") && has("Version/") {
        "Safari"
    } else if has("curl/") {
        "curl"
    } else if has("Wget/") {
        "wget"
    } else if ua.to_ascii_lowercase().contains("alchemydrop") {
        "alchemydrop"
    } else {
        // First product token, e.g. `python-requests/2.31`.
        let first = ua.split([' ', '/']).next().unwrap_or("Unknown");
        return first.chars().take(24).collect();
    };
    let os = if has("iPhone") || has("iPad") || has("iPod") {
        Some("iOS")
    } else if has("Android") {
        Some("Android")
    } else if has("Macintosh") || has("Mac OS X") {
        Some("macOS")
    } else if has("Windows") {
        Some("Windows")
    } else if has("CrOS") {
        Some("ChromeOS")
    } else if has("Linux") || has("X11") {
        Some("Linux")
    } else {
        None
    };
    os.map_or_else(|| browser.to_string(), |os| format!("{browser}/{os}"))
}

/// An entry plus the share it belongs to, as written to the JSONL file.
#[derive(Serialize)]
struct FileLine<'a> {
    share: &'a str,
    #[serde(flatten)]
    entry: &'a AccessLogEntry,
}

enum SinkMsg {
    Line(String),
    Sync(mpsc::SyncSender<()>),
}

/// Appends JSONL lines on a dedicated thread so request handlers never block
/// on disk I/O. Each line is flushed as soon as it is written.
struct FileSink {
    tx: mpsc::Sender<SinkMsg>,
}

impl FileSink {
    fn open(path: &Path) -> io::Result<Self> {
        let mut file = open_private(path)?;
        let (tx, rx) = mpsc::channel::<SinkMsg>();
        std::thread::Builder::new()
            .name("alchemydrop-access-log".to_string())
            .spawn(move || {
                while let Ok(msg) = rx.recv() {
                    match msg {
                        SinkMsg::Line(line) => {
                            if let Err(e) = file
                                .write_all(line.as_bytes())
                                .and_then(|()| file.flush())
                            {
                                tracing::warn!(kind = ?e.kind(), "could not write the access log file");
                            }
                        }
                        SinkMsg::Sync(done) => {
                            let _ = done.send(());
                        }
                    }
                }
            })?;
        Ok(Self { tx })
    }

    fn write(&self, share: &str, entry: &AccessLogEntry) {
        if let Ok(mut line) = serde_json::to_string(&FileLine { share, entry }) {
            line.push('\n');
            let _ = self.tx.send(SinkMsg::Line(line));
        }
    }

    fn sync(&self) {
        let (done_tx, done_rx) = mpsc::sync_channel(1);
        if self.tx.send(SinkMsg::Sync(done_tx)).is_ok() {
            let _ = done_rx.recv();
        }
    }
}

/// Opens `path` for appending, creating it with mode `0600` and tightening an
/// existing file to `0600` (Unix).
fn open_private(path: &Path) -> io::Result<File> {
    let mut options = OpenOptions::new();
    options.create(true).append(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let file = options.open(path)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        file.set_permissions(std::fs::Permissions::from_mode(0o600))?;
    }
    Ok(file)
}

/// The access logs of every share.
#[derive(Debug)]
pub struct AccessLogs {
    capacity: usize,
    rings: Mutex<Rings>,
    sink: OnceLock<FileSink>,
}

#[derive(Debug, Default)]
struct Rings {
    by_share: HashMap<String, VecDeque<AccessLogEntry>>,
    /// Stopped shares: late entries (cancelled transfers ending) are not kept in memory.
    closed: HashSet<String>,
}

impl std::fmt::Debug for FileSink {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("FileSink")
    }
}

impl Default for AccessLogs {
    fn default() -> Self {
        Self::with_capacity(RING_CAPACITY)
    }
}

impl AccessLogs {
    /// Logs with the default ring size ([`RING_CAPACITY`]).
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Logs keeping `capacity` entries per share (at least 1).
    #[must_use]
    pub fn with_capacity(capacity: usize) -> Self {
        Self {
            capacity: capacity.max(1),
            rings: Mutex::new(Rings::default()),
            sink: OnceLock::new(),
        }
    }

    /// Starts appending every entry to `path` as JSONL (`0600`).
    ///
    /// # Errors
    /// If the file cannot be opened, or a sink is already configured.
    pub fn enable_file(&self, path: &Path) -> io::Result<()> {
        let sink = FileSink::open(path)?;
        self.sink
            .set(sink)
            .map_err(|_| io::Error::other("an access log file is already configured"))
    }

    /// Records `entry` for `share`, evicting the oldest entry when full.
    ///
    /// # Panics
    /// If the lock is poisoned by a panic in another thread.
    #[allow(clippy::expect_used)]
    pub fn record(&self, share: &str, entry: AccessLogEntry) {
        if let Some(sink) = self.sink.get() {
            sink.write(share, &entry);
        }
        let mut rings = self.rings.lock().expect("access log lock poisoned");
        if rings.closed.contains(share) {
            return;
        }
        let ring = rings.by_share.entry(share.to_string()).or_default();
        if ring.len() >= self.capacity {
            ring.pop_front();
        }
        ring.push_back(entry);
    }

    /// The newest `limit` entries of `share`, newest first.
    ///
    /// # Panics
    /// If the lock is poisoned by a panic in another thread.
    #[must_use]
    #[allow(clippy::expect_used)]
    pub fn list(&self, share: &str, limit: usize) -> Vec<AccessLogEntry> {
        self.rings
            .lock()
            .expect("access log lock poisoned")
            .by_share
            .get(share)
            .map(|ring| ring.iter().rev().take(limit).cloned().collect())
            .unwrap_or_default()
    }

    /// Frees the in-memory ring of a stopped share (the file keeps its lines).
    ///
    /// # Panics
    /// If the lock is poisoned by a panic in another thread.
    #[allow(clippy::expect_used)]
    pub fn drop_share(&self, share: &str) {
        let mut rings = self.rings.lock().expect("access log lock poisoned");
        rings.by_share.remove(share);
        rings.closed.insert(share.to_string());
    }

    /// Blocks until every entry recorded so far has been written to the file.
    pub fn flush(&self) {
        if let Some(sink) = self.sink.get() {
            sink.sync();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(n: u64) -> AccessLogEntry {
        AccessLogEntry::new(
            "192.168.1.5".parse().unwrap(),
            "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/17.0 Safari/605.1.15",
            AccessAction::Download,
            AccessOutcome::Completed,
        )
        .with_vpath(format!("docs/file-{n}.txt"))
        .with_bytes(n)
    }

    #[test]
    fn user_agents_are_shortened() {
        let cases = [
            ("Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/124.0.0.0 Safari/537.36", "Chrome/macOS"),
            ("Mozilla/5.0 (iPhone; CPU iPhone OS 17_0 like Mac OS X) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/17.0 Mobile/15E148 Safari/604.1", "Safari/iOS"),
            ("Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/124.0.0.0 Safari/537.36 Edg/124.0.0.0", "Edge/Windows"),
            ("Mozilla/5.0 (X11; Linux x86_64; rv:125.0) Gecko/20100101 Firefox/125.0", "Firefox/Linux"),
            ("Mozilla/5.0 (Linux; Android 14; Pixel 8) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/124.0.0.0 Mobile Safari/537.36", "Chrome/Android"),
            ("curl/8.4.0", "curl"),
            ("python-requests/2.31.0", "python-requests"),
            ("", "Unknown"),
        ];
        for (ua, want) in cases {
            assert_eq!(short_user_agent(ua), want, "{ua}");
        }
    }

    #[test]
    fn ring_evicts_the_oldest_entries() {
        let logs = AccessLogs::with_capacity(3);
        for n in 1..=5 {
            logs.record("s", entry(n));
        }
        let got: Vec<u64> = logs.list("s", 10).iter().filter_map(|e| e.bytes).collect();
        assert_eq!(got, [5, 4, 3], "newest first, oldest evicted");
        assert_eq!(logs.list("s", 2).len(), 2);
        assert!(logs.list("other", 10).is_empty());
        logs.drop_share("s");
        assert!(logs.list("s", 10).is_empty());
        logs.record("s", entry(9));
        assert!(
            logs.list("s", 10).is_empty(),
            "late entries of a stopped share are dropped"
        );
    }

    #[test]
    fn the_default_ring_holds_ten_thousand_entries() {
        let logs = AccessLogs::new();
        for n in 0..(RING_CAPACITY as u64 + 25) {
            logs.record("s", entry(n));
        }
        assert_eq!(logs.list("s", usize::MAX).len(), RING_CAPACITY);
        assert_eq!(logs.list("s", 1)[0].bytes, Some(RING_CAPACITY as u64 + 24));
    }

    #[cfg(unix)]
    #[test]
    fn jsonl_file_is_private_and_one_line_per_entry() {
        use std::os::unix::fs::PermissionsExt;
        let dir = std::env::temp_dir().join(format!("adrop-log-{}", util::random_alnum(8)));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("access.jsonl");
        // A pre-existing world-readable file is tightened.
        std::fs::write(&path, b"").unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).unwrap();

        let logs = AccessLogs::new();
        logs.enable_file(&path).unwrap();
        logs.record("abc12345", entry(1));
        logs.record("abc12345", entry(2));
        logs.flush();

        let mode = std::fs::metadata(&path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
        let text = std::fs::read_to_string(&path).unwrap();
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(lines.len(), 2);
        let first: serde_json::Value = serde_json::from_str(lines[0]).unwrap();
        assert_eq!(first["share"], "abc12345");
        assert_eq!(first["action"], "download");
        assert_eq!(first["outcome"], "completed");
        assert_eq!(first["vpath"], "docs/file-1.txt");
        assert_eq!(first["user_agent"], "Safari/macOS");
        assert!(logs.enable_file(&path).is_err(), "only one sink");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn entries_carry_no_credentials() {
        // The entry type has no field for tokens, cookies or passwords; this
        // guards against one being added by accident.
        let json = serde_json::to_value(entry(1)).unwrap();
        let mut keys: Vec<&str> = json
            .as_object()
            .unwrap()
            .keys()
            .map(String::as_str)
            .collect();
        keys.sort_unstable();
        assert_eq!(
            keys,
            [
                "action",
                "bytes",
                "ip",
                "outcome",
                "ts",
                "user_agent",
                "vpath"
            ]
        );
    }
}
