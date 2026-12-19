//! File transfer primitives: HTTP range parsing, validators, safe headers and
//! the bounded-memory file streamer.
//!
//! Memory ceiling (AGENTS.md §2.1): a transfer holds at most
//! `chunk_size × (queue_depth + 1)` bytes (default 1 MiB × 5), no matter how
//! large the file is or how slowly the client reads.

use crate::{platform, util};
use bytes::Bytes;
use std::{
    fmt::Write as _,
    fs::File,
    io,
    sync::Arc,
    time::{Duration, SystemTime},
};
use tokio::sync::{mpsc, OwnedSemaphorePermit};
use tokio_stream::wrappers::ReceiverStream;
use tokio_util::sync::CancellationToken;

/// Default read chunk: 1 MiB.
pub const DEFAULT_CHUNK: usize = 1 << 20;
/// Default number of chunks buffered ahead of the socket.
pub const DEFAULT_QUEUE_DEPTH: usize = 4;
/// Abort a transfer if the client reads nothing for this long.
pub const DEFAULT_STALL_TIMEOUT: Duration = Duration::from_mins(1);

/// Result of interpreting a `Range` header against a file length.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RangeOutcome {
    /// Serve the whole file with `200`.
    Full,
    /// Serve `start..=end` with `206`.
    Partial {
        /// First byte (inclusive).
        start: u64,
        /// Last byte (inclusive).
        end: u64,
    },
    /// Respond `416` with `Content-Range: bytes */len`.
    Unsatisfiable,
}

fn parse_u64_saturating(s: &str) -> Option<u64> {
    if s.is_empty() || !s.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    Some(s.parse().unwrap_or(u64::MAX))
}

/// Interprets a `Range` header (RFC 9110 §14).
///
/// Only a single byte range is honoured. Multiple ranges, unknown units and
/// malformed values are ignored (the full body is served), as the RFC allows.
#[must_use]
pub fn parse_range(header: Option<&str>, len: u64) -> RangeOutcome {
    let Some(header) = header else {
        return RangeOutcome::Full;
    };
    let Some((unit, spec)) = header.trim().split_once('=') else {
        return RangeOutcome::Full;
    };
    if !unit.trim().eq_ignore_ascii_case("bytes") || spec.contains(',') {
        return RangeOutcome::Full;
    }
    let Some((first, last)) = spec.trim().split_once('-') else {
        return RangeOutcome::Full;
    };
    let (first, last) = (first.trim(), last.trim());

    match (parse_u64_saturating(first), parse_u64_saturating(last)) {
        // bytes=a-b
        (Some(a), Some(b)) => {
            if b < a {
                RangeOutcome::Full // invalid: ignore
            } else if a >= len {
                RangeOutcome::Unsatisfiable
            } else {
                RangeOutcome::Partial {
                    start: a,
                    end: b.min(len - 1),
                }
            }
        }
        // bytes=a-
        (Some(a), None) if last.is_empty() => {
            if a >= len {
                RangeOutcome::Unsatisfiable
            } else {
                RangeOutcome::Partial {
                    start: a,
                    end: len - 1,
                }
            }
        }
        // bytes=-n (suffix)
        (None, Some(n)) if first.is_empty() => {
            if n == 0 || len == 0 {
                RangeOutcome::Unsatisfiable
            } else {
                RangeOutcome::Partial {
                    start: len.saturating_sub(n),
                    end: len - 1,
                }
            }
        }
        _ => RangeOutcome::Full,
    }
}

/// Strong `ETag` derived from length, mtime and inode.
#[must_use]
pub fn etag(len: u64, mtime_ns: u128, inode: u64) -> String {
    format!("\"{len:x}-{mtime_ns:x}-{inode:x}\"")
}

/// Whether a `Range` request may be honoured given `If-Range`.
///
/// Only a strong validator that matches exactly counts; anything else makes
/// the server send the full representation.
#[must_use]
pub fn if_range_allows(if_range: Option<&str>, etag: &str, last_modified: &str) -> bool {
    match if_range.map(str::trim) {
        None => true,
        Some(v) => v == etag || v == last_modified,
    }
}

/// Whether a conditional `GET` can be answered with `304 Not Modified`.
#[must_use]
pub fn not_modified(
    if_none_match: Option<&str>,
    if_modified_since: Option<&str>,
    etag: &str,
    modified: SystemTime,
) -> bool {
    if let Some(list) = if_none_match {
        let bare = |t: &str| t.trim().trim_start_matches("W/").to_string();
        return list.trim() == "*" || list.split(',').any(|t| bare(t) == bare(etag));
    }
    if let Some(since) = if_modified_since.and_then(util::parse_http_date) {
        return util::unix_secs(modified) <= util::unix_secs(since);
    }
    false
}

/// MIME types that must never be rendered by a browser from our origin.
const FORCED_DOWNLOAD: [&str; 7] = [
    "text/html",
    "application/xhtml+xml",
    "image/svg+xml",
    "text/xml",
    "application/xml",
    "text/xsl",
    "application/vnd.ms-htmlhelp",
];

/// Content type for serving `name`. HTML, SVG and XML are downgraded to
/// `application/octet-stream` so a shared file can never run script in the
/// receiver's browser.
#[must_use]
pub fn content_type_for(name: &str) -> String {
    let mime = mime_guess::from_path(name).first_or_octet_stream();
    let essence = mime.essence_str();
    if FORCED_DOWNLOAD.contains(&essence) {
        "application/octet-stream".to_string()
    } else {
        essence.to_string()
    }
}

/// How a file may be previewed inline.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PreviewType {
    /// `Content-Type` to send.
    pub content_type: String,
    /// Text previews are cut to [`PREVIEW_TEXT_LIMIT`] bytes.
    pub text: bool,
    /// PDFs: Chrome refuses to render them inside a `sandbox` CSP frame.
    pub pdf: bool,
}

/// Largest text preview.
pub const PREVIEW_TEXT_LIMIT: u64 = 1024 * 1024;

const TEXT_EXTENSIONS: &[&str] = &[
    "txt",
    "md",
    "markdown",
    "log",
    "csv",
    "tsv",
    "json",
    "jsonl",
    "yaml",
    "yml",
    "toml",
    "ini",
    "cfg",
    "conf",
    "env",
    "properties",
    "rs",
    "py",
    "ts",
    "tsx",
    "jsx",
    "java",
    "kt",
    "go",
    "c",
    "h",
    "cc",
    "cpp",
    "hpp",
    "cs",
    "rb",
    "php",
    "sh",
    "bash",
    "zsh",
    "fish",
    "ps1",
    "bat",
    "sql",
    "css",
    "scss",
    "less",
    "lua",
    "swift",
    "r",
    "pl",
    "gradle",
    "makefile",
    "dockerfile",
    "tex",
    "diff",
    "patch",
    "gitignore",
    "lock",
];

/// Decides whether `name` may be previewed and with which content type.
/// HTML, SVG, XML and JavaScript are never previewable.
#[must_use]
pub fn preview_type(name: &str) -> Option<PreviewType> {
    let ext = name.rsplit_once('.')?.1.to_ascii_lowercase();
    let (ct, text, pdf) = match ext.as_str() {
        "png" => ("image/png", false, false),
        "jpg" | "jpeg" => ("image/jpeg", false, false),
        "gif" => ("image/gif", false, false),
        "webp" => ("image/webp", false, false),
        "avif" => ("image/avif", false, false),
        "bmp" => ("image/bmp", false, false),
        "mp4" | "m4v" => ("video/mp4", false, false),
        "webm" => ("video/webm", false, false),
        "mov" => ("video/quicktime", false, false),
        "mp3" => ("audio/mpeg", false, false),
        "m4a" => ("audio/mp4", false, false),
        "ogg" | "oga" | "opus" => ("audio/ogg", false, false),
        "wav" => ("audio/wav", false, false),
        "flac" => ("audio/flac", false, false),
        "weba" => ("audio/webm", false, false),
        "pdf" => ("application/pdf", false, true),
        e if TEXT_EXTENSIONS.contains(&e) => ("text/plain; charset=utf-8", true, false),
        _ => return None,
    };
    Some(PreviewType {
        content_type: ct.to_string(),
        text,
        pdf,
    })
}

/// RFC 6266 / RFC 5987 `Content-Disposition` with an ASCII fallback.
#[must_use]
pub fn content_disposition(filename: &str, attachment: bool) -> String {
    let fallback: String = filename
        .chars()
        .map(|c| {
            if c.is_ascii() && !c.is_ascii_control() && c != '"' && c != '\\' && c != '%' {
                c
            } else {
                '_'
            }
        })
        .collect();
    let mut encoded = String::with_capacity(filename.len() * 3);
    for b in filename.bytes() {
        // RFC 5987 attr-char
        if b.is_ascii_alphanumeric() || b"!#$&+-.^_`|~".contains(&b) {
            encoded.push(char::from(b));
        } else {
            let _ = write!(encoded, "%{b:02X}");
        }
    }
    format!(
        "{}; filename=\"{fallback}\"; filename*=UTF-8''{encoded}",
        if attachment { "attachment" } else { "inline" }
    )
}

/// Tuning for [`stream_file`].
#[derive(Debug, Clone, Copy)]
pub struct StreamConfig {
    /// Bytes read per chunk.
    pub chunk_size: usize,
    /// Chunks buffered ahead of the socket.
    pub queue_depth: usize,
    /// Abort when the client consumes nothing for this long.
    pub stall_timeout: Duration,
}

impl Default for StreamConfig {
    fn default() -> Self {
        Self {
            chunk_size: DEFAULT_CHUNK,
            queue_depth: DEFAULT_QUEUE_DEPTH,
            stall_timeout: DEFAULT_STALL_TIMEOUT,
        }
    }
}

/// Smallest and largest accepted `chunk_size`.
pub const CHUNK_RANGE: (usize, usize) = (256 * 1024, 4 * 1024 * 1024);
/// Smallest and largest accepted `queue_depth`.
pub const QUEUE_RANGE: (usize, usize) = (2, 8);

impl StreamConfig {
    /// Defaults overridden by `ALCHEMYDROP_CHUNK_SIZE` (bytes, 256 KiB–4 MiB)
    /// and `ALCHEMYDROP_QUEUE_DEPTH` (2–8). Out-of-range values are clamped;
    /// unparsable values are ignored. Meant for benchmarking.
    #[must_use]
    pub fn from_env() -> Self {
        Self::from_values(
            std::env::var("ALCHEMYDROP_CHUNK_SIZE").ok().as_deref(),
            std::env::var("ALCHEMYDROP_QUEUE_DEPTH").ok().as_deref(),
        )
    }

    /// [`from_env`](Self::from_env) with the raw values passed in.
    #[must_use]
    pub fn from_values(chunk: Option<&str>, depth: Option<&str>) -> Self {
        let mut cfg = Self::default();
        if let Some(n) = chunk.and_then(|v| v.trim().parse::<usize>().ok()) {
            cfg.chunk_size = n.clamp(CHUNK_RANGE.0, CHUNK_RANGE.1);
        }
        if let Some(n) = depth.and_then(|v| v.trim().parse::<usize>().ok()) {
            cfg.queue_depth = n.clamp(QUEUE_RANGE.0, QUEUE_RANGE.1);
        }
        cfg
    }
}

/// Streams `len` bytes of `file` starting at `start`.
///
/// * Reads happen on blocking threads using positional reads, never on async
///   workers.
/// * The output channel is bounded, so a slow client applies backpressure to
///   the disk reads.
/// * The stream ends with an error (which makes hyper reset the connection,
///   so the client never mistakes a truncated body for a complete one) if the
///   file shrinks, the share is cancelled, or the client stalls.
/// * `permit` (the global transfer slot) is held until the stream is done.
#[must_use]
pub fn stream_file(
    file: File,
    start: u64,
    len: u64,
    cfg: StreamConfig,
    cancel: CancellationToken,
    permit: Option<OwnedSemaphorePermit>,
) -> ReceiverStream<io::Result<Bytes>> {
    let (tx, rx) = mpsc::channel::<io::Result<Bytes>>(cfg.queue_depth.max(1));
    let file = Arc::new(file);
    tokio::spawn(async move {
        let _permit = permit;
        let mut offset = start;
        let mut remaining = len;
        while remaining > 0 {
            let slot = tokio::select! {
                () = cancel.cancelled() => {
                    let _ = tx.send(Err(io::Error::new(io::ErrorKind::Interrupted, "share stopped"))).await;
                    return;
                }
                r = tokio::time::timeout(cfg.stall_timeout, tx.reserve()) => match r {
                    Ok(Ok(slot)) => slot,
                    // Receiver dropped (client gone) or client stalled.
                    Ok(Err(_)) | Err(_) => return,
                },
            };
            let want =
                usize::try_from(remaining.min(cfg.chunk_size as u64)).unwrap_or(cfg.chunk_size);
            let f = Arc::clone(&file);
            let read_at = offset;
            let chunk = tokio::task::spawn_blocking(move || {
                let mut buf = vec![0u8; want];
                platform::read_exact_at(&f, &mut buf, read_at).map(|()| Bytes::from(buf))
            })
            .await;
            match chunk {
                Ok(Ok(bytes)) => {
                    offset += bytes.len() as u64;
                    remaining -= bytes.len() as u64;
                    slot.send(Ok(bytes));
                }
                Ok(Err(e)) => {
                    slot.send(Err(e));
                    return;
                }
                Err(join) => {
                    slot.send(Err(io::Error::other(join.to_string())));
                    return;
                }
            }
        }
    });
    ReceiverStream::new(rx)
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;
    use tokio_stream::StreamExt;

    #[test]
    fn preview_allow_list() {
        for (name, ct) in [
            ("a.PNG", "image/png"),
            ("a.jpeg", "image/jpeg"),
            ("clip.mov", "video/quicktime"),
            ("s.flac", "audio/flac"),
            ("d.pdf", "application/pdf"),
            ("main.rs", "text/plain; charset=utf-8"),
            ("notes.TXT", "text/plain; charset=utf-8"),
        ] {
            assert_eq!(preview_type(name).unwrap().content_type, ct, "{name}");
        }
        for name in [
            "x.html", "x.htm", "x.xhtml", "x.svg", "x.xml", "x.js", "x.mjs", "x.exe", "x.zip",
            "noext", ".png.bak", "x.svgz",
        ] {
            assert!(preview_type(name).is_none(), "{name}");
        }
    }

    #[test]
    fn stream_config_env_values_are_clamped() {
        let d = StreamConfig::default();
        let c = StreamConfig::from_values(None, None);
        assert_eq!((c.chunk_size, c.queue_depth), (d.chunk_size, d.queue_depth));
        let c = StreamConfig::from_values(Some("1048576"), Some("6"));
        assert_eq!((c.chunk_size, c.queue_depth), (1 << 20, 6));
        let c = StreamConfig::from_values(Some("1"), Some("1"));
        assert_eq!(
            (c.chunk_size, c.queue_depth),
            (CHUNK_RANGE.0, QUEUE_RANGE.0)
        );
        let c = StreamConfig::from_values(Some("999999999999"), Some("99"));
        assert_eq!(
            (c.chunk_size, c.queue_depth),
            (CHUNK_RANGE.1, QUEUE_RANGE.1)
        );
        let c = StreamConfig::from_values(Some("abc"), Some("-3"));
        assert_eq!((c.chunk_size, c.queue_depth), (d.chunk_size, d.queue_depth));
    }

    #[test]
    fn range_forms() {
        use RangeOutcome::{Full, Partial};
        assert_eq!(parse_range(None, 100), Full);
        assert_eq!(
            parse_range(Some("bytes=0-9"), 100),
            Partial { start: 0, end: 9 }
        );
        assert_eq!(
            parse_range(Some("bytes=10-"), 100),
            Partial { start: 10, end: 99 }
        );
        assert_eq!(
            parse_range(Some("bytes=-10"), 100),
            Partial { start: 90, end: 99 }
        );
        assert_eq!(
            parse_range(Some("bytes=-500"), 100),
            Partial { start: 0, end: 99 }
        );
        assert_eq!(
            parse_range(Some("bytes=90-5000"), 100),
            Partial { start: 90, end: 99 }
        );
        assert_eq!(
            parse_range(Some("BYTES=0-0"), 100),
            Partial { start: 0, end: 0 }
        );
        assert_eq!(
            parse_range(Some(" bytes = 5 - 6 "), 100),
            Partial { start: 5, end: 6 }
        );
    }

    #[test]
    fn unsatisfiable_ranges() {
        use RangeOutcome::Unsatisfiable;
        assert_eq!(parse_range(Some("bytes=100-"), 100), Unsatisfiable);
        assert_eq!(parse_range(Some("bytes=100-200"), 100), Unsatisfiable);
        assert_eq!(parse_range(Some("bytes=-0"), 100), Unsatisfiable);
        assert_eq!(parse_range(Some("bytes=0-"), 0), Unsatisfiable);
        assert_eq!(parse_range(Some("bytes=-5"), 0), Unsatisfiable);
    }

    #[test]
    fn ignored_ranges_serve_the_full_body() {
        for h in [
            "bytes=0-1,5-6",
            "items=0-5",
            "bytes=",
            "bytes=a-b",
            "bytes=5-2",
            "bytes=--5",
            "garbage",
            "bytes=1-2-3",
            "bytes=-",
            "",
        ] {
            assert_eq!(parse_range(Some(h), 100), RangeOutcome::Full, "{h:?}");
        }
        // overflowing numbers saturate instead of panicking
        assert_eq!(
            parse_range(Some("bytes=0-99999999999999999999999"), 100),
            RangeOutcome::Partial { start: 0, end: 99 }
        );
    }

    proptest! {
        #[test]
        fn partial_ranges_are_always_in_bounds(header in ".{0,40}", len in 0u64..1_000_000) {
            if let RangeOutcome::Partial { start, end } = parse_range(Some(&header), len) {
                prop_assert!(start <= end);
                prop_assert!(end < len);
            }
        }

        #[test]
        fn well_formed_ranges_never_panic(a in any::<u64>(), b in any::<u64>(), len in any::<u64>()) {
            let _ = parse_range(Some(&format!("bytes={a}-{b}")), len);
            let _ = parse_range(Some(&format!("bytes={a}-")), len);
            let _ = parse_range(Some(&format!("bytes=-{b}")), len);
        }
    }

    #[test]
    fn validators() {
        let e = etag(255, 0x10, 7);
        assert_eq!(e, "\"ff-10-7\"");
        assert!(if_range_allows(None, &e, "d"));
        assert!(if_range_allows(Some(&e), &e, "d"));
        assert!(if_range_allows(Some("d"), &e, "d"));
        assert!(!if_range_allows(Some("\"other\""), &e, "d"));
        assert!(
            !if_range_allows(Some(&format!("W/{e}")), &e, "d"),
            "weak never matches"
        );

        let t = SystemTime::UNIX_EPOCH + Duration::from_secs(784_111_777);
        assert!(not_modified(Some(&e), None, &e, t));
        assert!(not_modified(Some("*"), None, &e, t));
        assert!(not_modified(Some(&format!("\"a\", {e}")), None, &e, t));
        assert!(!not_modified(Some("\"a\""), None, &e, t));
        let date = util::http_date(t);
        assert!(not_modified(None, Some(&date), &e, t));
        assert!(!not_modified(
            None,
            Some("Sun, 06 Nov 1994 08:49:36 GMT"),
            &e,
            t
        ));
        assert!(!not_modified(None, None, &e, t));
        // If-None-Match wins over If-Modified-Since
        assert!(!not_modified(Some("\"a\""), Some(&date), &e, t));
    }

    #[test]
    fn dangerous_types_are_not_rendered() {
        for name in ["a.html", "a.htm", "x.svg", "x.xhtml", "d.xml", "s.xsl"] {
            assert_eq!(content_type_for(name), "application/octet-stream", "{name}");
        }
        assert_eq!(content_type_for("a.pdf"), "application/pdf");
        assert_eq!(content_type_for("a.png"), "image/png");
        assert_eq!(content_type_for("noext"), "application/octet-stream");
    }

    #[test]
    fn disposition_has_ascii_fallback_and_utf8_name() {
        let d = content_disposition("Résumé \"final\".pdf", true);
        assert!(
            d.starts_with("attachment; filename=\"R_sum_ _final_.pdf\""),
            "{d}"
        );
        assert!(
            d.contains("filename*=UTF-8''R%C3%A9sum%C3%A9%20%22final%22.pdf"),
            "{d}"
        );
        assert!(content_disposition("a.txt", false).starts_with("inline;"));
        let nasty = content_disposition("a\r\nSet-Cookie: x=1", true);
        assert!(!nasty.contains('\r') && !nasty.contains('\n'));
    }

    async fn collect(mut s: ReceiverStream<io::Result<Bytes>>) -> (Vec<u8>, Option<io::Error>) {
        let mut out = Vec::new();
        while let Some(item) = s.next().await {
            match item {
                Ok(b) => out.extend_from_slice(&b),
                Err(e) => return (out, Some(e)),
            }
        }
        (out, None)
    }

    fn temp_file(content: &[u8]) -> (std::path::PathBuf, File) {
        let p = std::env::temp_dir().join(format!("adrop-xfer-{}", util::random_alnum(10)));
        std::fs::write(&p, content).unwrap();
        let f = File::open(&p).unwrap();
        (p, f)
    }

    #[tokio::test]
    async fn streams_exact_ranges_in_small_chunks() {
        let data: Vec<u8> = (0..10_000u32).map(|i| (i % 251) as u8).collect();
        let (path, file) = temp_file(&data);
        let cfg = StreamConfig {
            chunk_size: 777,
            queue_depth: 2,
            ..StreamConfig::default()
        };
        let s = stream_file(file, 123, 5000, cfg, CancellationToken::new(), None);
        let (got, err) = collect(s).await;
        assert!(err.is_none());
        assert_eq!(got, data[123..5123]);
        std::fs::remove_file(path).unwrap();
    }

    #[tokio::test]
    async fn truncated_file_ends_with_an_error() {
        let (path, file) = temp_file(&[7u8; 1000]);
        let s = stream_file(
            file,
            0,
            5000,
            StreamConfig::default(),
            CancellationToken::new(),
            None,
        );
        let (got, err) = collect(s).await;
        assert!(got.len() <= 1000);
        assert_eq!(err.unwrap().kind(), io::ErrorKind::UnexpectedEof);
        std::fs::remove_file(path).unwrap();
    }

    #[tokio::test]
    async fn cancellation_ends_the_stream_with_an_error() {
        let (path, file) = temp_file(&vec![1u8; 64 * 1024]);
        let cancel = CancellationToken::new();
        let cfg = StreamConfig {
            chunk_size: 1024,
            queue_depth: 1,
            ..StreamConfig::default()
        };
        let mut s = stream_file(file, 0, 64 * 1024, cfg, cancel.clone(), None);
        assert!(s.next().await.unwrap().is_ok());
        cancel.cancel();
        let mut saw_error = false;
        while let Some(item) = s.next().await {
            if item.is_err() {
                saw_error = true;
                break;
            }
        }
        assert!(saw_error, "cancel must surface as a stream error");
        std::fs::remove_file(path).unwrap();
    }

    #[tokio::test]
    async fn stalled_client_releases_the_transfer_slot() {
        let (path, file) = temp_file(&vec![1u8; 64 * 1024]);
        let sem = Arc::new(tokio::sync::Semaphore::new(1));
        let permit = Arc::clone(&sem).acquire_owned().await.unwrap();
        let cfg = StreamConfig {
            chunk_size: 1024,
            queue_depth: 1,
            stall_timeout: Duration::from_millis(100),
        };
        let s = stream_file(
            file,
            0,
            64 * 1024,
            cfg,
            CancellationToken::new(),
            Some(permit),
        );
        // never poll `s`: the client "stalls"
        tokio::time::sleep(Duration::from_millis(400)).await;
        assert_eq!(
            sem.available_permits(),
            1,
            "slot must be released after the stall timeout"
        );
        drop(s);
        std::fs::remove_file(path).unwrap();
    }

    #[tokio::test]
    async fn dropped_client_releases_the_transfer_slot() {
        let (path, file) = temp_file(&vec![1u8; 64 * 1024]);
        let sem = Arc::new(tokio::sync::Semaphore::new(1));
        let permit = Arc::clone(&sem).acquire_owned().await.unwrap();
        let s = stream_file(
            file,
            0,
            64 * 1024,
            StreamConfig::default(),
            CancellationToken::new(),
            Some(permit),
        );
        drop(s);
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert_eq!(sem.available_permits(), 1);
        std::fs::remove_file(path).unwrap();
    }
}
