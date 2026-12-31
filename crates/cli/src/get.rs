//! `alchemydrop get`: the command-line receiver.
//!
//! This module is the user interface around `alchemydrop_client`: argument
//! handling, the password prompt, progress bars (or JSON lines), the summary
//! and the exit codes. All transfer logic lives in the client crate.

use crate::{cli::GetArgs, duration, error::CliError, fmt};
use alchemydrop_client::{exit, run, Event, GetError, GetOptions, Reporter, ShareUrl, Summary};
use alchemydrop_core::redact::Redacted;
use indicatif::{MultiProgress, ProgressBar, ProgressDrawTarget, ProgressStyle};
use std::{
    collections::HashMap,
    io::{BufRead, IsTerminal},
    sync::{
        atomic::{AtomicU64, Ordering},
        Arc, Mutex,
    },
    time::{Duration, Instant},
};
use tokio_util::sync::CancellationToken;

/// At most this many per-file lines are drawn under the overall bar.
const MAX_FILE_BARS: usize = 8;

/// Parses sizes like `64MiB`, `1GiB`, `500k`, `1048576`.
pub fn parse_size(text: &str) -> Result<u64, String> {
    let t = text.trim();
    let split = t.find(|c: char| !c.is_ascii_digit()).unwrap_or(t.len());
    let (num, unit) = t.split_at(split);
    let n: u64 = num
        .parse()
        .map_err(|_| format!("'{text}' is not a size (try 64MiB)"))?;
    let mult: u64 = match unit.trim().to_ascii_lowercase().as_str() {
        "" | "b" => 1,
        "k" | "kb" => 1000,
        "kib" => 1 << 10,
        "m" | "mb" => 1_000_000,
        "mib" => 1 << 20,
        "g" | "gb" => 1_000_000_000,
        "gib" => 1 << 30,
        _ => {
            return Err(format!(
                "'{text}' has an unknown unit (use KiB, MiB or GiB)"
            ))
        }
    };
    n.checked_mul(mult)
        .ok_or_else(|| format!("'{text}' is too large"))
}

fn usage(message: impl Into<String>) -> CliError {
    CliError::Usage(message.into())
}

fn read_password() -> Result<Redacted<String>, CliError> {
    let password = if std::io::stdin().is_terminal() {
        rpassword::prompt_password("Password for this share: ")
            .map_err(|e| CliError::Runtime(anyhow::anyhow!("could not read the password: {e}")))?
    } else {
        let mut line = String::new();
        std::io::stdin()
            .lock()
            .read_line(&mut line)
            .map_err(|e| CliError::Runtime(anyhow::anyhow!("could not read the password: {e}")))?;
        line.trim_end_matches(['\r', '\n']).to_string()
    };
    if password.is_empty() {
        return Err(usage("the password must not be empty"));
    }
    Ok(Redacted::new(password))
}

/// Runs `alchemydrop get`; returns `Ok` only for exit code 0.
pub fn execute(runtime: &tokio::runtime::Runtime, args: GetArgs) -> Result<(), CliError> {
    let url = ShareUrl::parse(&args.url).map_err(|e| usage(e.to_string()))?;
    let segment_min =
        parse_size(&args.segment_min).map_err(|m| usage(format!("--segment-min: {m}")))?;
    let hash_timeout =
        duration::parse(&args.hash_timeout).map_err(|m| usage(format!("--hash-timeout: {m}")))?;
    if args.parallel == 0 || args.segments == 0 {
        return Err(usage("--parallel and --segments must be at least 1"));
    }
    let password = if args.password {
        Some(read_password()?)
    } else {
        None
    };
    let mut options = GetOptions::new(url, args.output.clone());
    options.path = args.path.trim_matches('/').to_string();
    options.parallel = usize::from(args.parallel);
    options.segments = usize::from(args.segments);
    options.segment_min = segment_min;
    options.verify = !args.no_verify;
    options.password = password;
    options.insecure_accept_any_cert = args.insecure_accept_any_cert;
    options.dry_run = args.dry_run;
    options.overwrite = args.overwrite;
    options.hash_timeout = hash_timeout;

    let reporter: Arc<dyn Reporter> = if args.json {
        Arc::new(JsonReporter::new())
    } else {
        Arc::new(ConsoleReporter::new(args.quiet))
    };

    let cancel = CancellationToken::new();
    let interrupt = cancel.clone();
    runtime.spawn(async move {
        let _ = tokio::signal::ctrl_c().await;
        interrupt.cancel();
    });

    let outcome = runtime.block_on(async {
        loop {
            match run(options.clone(), Arc::clone(&reporter), cancel.clone()).await {
                Err(GetError::PasswordRequired)
                    if options.password.is_none() && std::io::stdin().is_terminal() =>
                {
                    options.password = Some(
                        tokio::task::spawn_blocking(read_password)
                            .await
                            .map_err(|e| CliError::Runtime(anyhow::anyhow!("{e}")))??,
                    );
                }
                other => return Ok::<_, CliError>(other),
            }
        }
    })?;

    match outcome {
        Ok(summary) => {
            // Clear the progress bars before the summary is printed.
            drop(reporter);
            finish(&summary, args.json, args.dry_run);
            if summary.files_failed > 0 {
                Err(CliError::Exit {
                    code: exit::PARTIAL,
                    message: format!(
                        "{} file(s) failed (the others were downloaded); run the same command again to retry them",
                        summary.files_failed
                    ),
                })
            } else {
                Ok(())
            }
        }
        Err(e) => {
            drop(reporter);
            if args.json {
                println!(
                    "{}",
                    serde_json::json!({"event": "error", "code": e.exit_code(), "message": e.to_string()})
                );
            }
            let message = match &e {
                GetError::PasswordRequired => {
                    "this share is protected by a password; run again with --password".to_string()
                }
                other => other.to_string(),
            };
            Err(CliError::Exit {
                code: e.exit_code(),
                message,
            })
        }
    }
}

fn finish(s: &Summary, json: bool, dry_run: bool) {
    if json {
        println!(
            "{}",
            serde_json::json!({
                "event": "summary",
                "files_ok": s.files_ok,
                "files_failed": s.files_failed,
                "files_skipped": s.files_skipped,
                "bytes": s.bytes,
                "seconds": s.duration.as_secs_f64(),
                "bytes_per_second": s.bytes_per_second(),
                "dry_run": dry_run,
                "planned_files": s.planned_files,
                "planned_bytes": s.planned_bytes,
                "failures": s.failures.iter().map(|f| serde_json::json!({"path": f.vpath, "error": f.error})).collect::<Vec<_>>(),
            })
        );
        return;
    }
    if dry_run {
        println!(
            "Dry run: would download {} file(s), {} ({} already complete or not needed).",
            s.planned_files,
            fmt::bytes(s.planned_bytes),
            s.files_skipped
        );
        return;
    }
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)] // a rate, rounded down
    let rate = s.bytes_per_second() as u64;
    println!(
        "Done: {} downloaded, {} skipped, {} failed · {} in {} · {}",
        s.files_ok,
        s.files_skipped,
        s.files_failed,
        fmt::bytes(s.bytes),
        fmt::span(s.duration),
        fmt::rate(rate),
    );
    for f in &s.failures {
        eprintln!("  failed: {}: {}", f.vpath, f.error);
    }
}

// ---------------------------------------------------------------------------
// Console progress
// ---------------------------------------------------------------------------

struct ConsoleReporter {
    quiet: bool,
    multi: MultiProgress,
    overall: ProgressBar,
    files: Mutex<HashMap<Arc<str>, ProgressBar>>,
    planned_bytes: AtomicU64,
    skipped_bytes: AtomicU64,
}

impl ConsoleReporter {
    fn new(quiet: bool) -> Self {
        let multi = if quiet {
            MultiProgress::with_draw_target(ProgressDrawTarget::hidden())
        } else {
            MultiProgress::with_draw_target(ProgressDrawTarget::stderr_with_hz(10))
        };
        let overall = multi.add(ProgressBar::new(0));
        overall.set_style(
            ProgressStyle::with_template(
                "{spinner} [{elapsed_precise}] [{bar:32.cyan/blue}] {bytes}/{total_bytes} · {binary_bytes_per_sec} · ETA {eta}",
            )
            .unwrap_or_else(|_| ProgressStyle::default_bar())
            .progress_chars("=> "),
        );
        overall.enable_steady_tick(Duration::from_millis(200));
        Self {
            quiet,
            multi,
            overall,
            files: Mutex::new(HashMap::new()),
            planned_bytes: AtomicU64::new(0),
            skipped_bytes: AtomicU64::new(0),
        }
    }

    fn files(&self) -> std::sync::MutexGuard<'_, HashMap<Arc<str>, ProgressBar>> {
        self.files
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn print(&self, line: &str) {
        // Falls back to stderr when bars are hidden (not a terminal / quiet).
        if self.multi.is_hidden() {
            eprintln!("{line}");
        } else {
            let _ = self.multi.println(line);
        }
    }

    fn set_total(&self) {
        let total = self
            .planned_bytes
            .load(Ordering::Relaxed)
            .saturating_sub(self.skipped_bytes.load(Ordering::Relaxed));
        self.overall.set_length(total);
    }

    fn drop_file_bar(&self, vpath: &Arc<str>) {
        if let Some(bar) = self.files().remove(vpath) {
            bar.finish_and_clear();
            self.multi.remove(&bar);
        }
    }
}

impl Reporter for ConsoleReporter {
    fn event(&self, event: Event) {
        match event {
            Event::Warning(m) => self.print(&format!("warning: {m}")),
            Event::Notice(m) => {
                if !self.quiet {
                    self.print(&format!("note: {m}"));
                }
            }
            Event::Planned { bytes, .. } => {
                self.planned_bytes.store(bytes, Ordering::Relaxed);
                self.set_total();
            }
            Event::PlanComplete { .. } => {}
            Event::FileStarted {
                vpath,
                size,
                resumed_bytes,
            } => {
                if self.quiet {
                    return;
                }
                let mut files = self.files();
                if files.len() < MAX_FILE_BARS {
                    let bar = self.multi.add(ProgressBar::new(size));
                    bar.set_style(
                        ProgressStyle::with_template(
                            "  {msg:<44!} {bytes}/{total_bytes} [{bar:20}]",
                        )
                        .unwrap_or_else(|_| ProgressStyle::default_bar())
                        .progress_chars("=> "),
                    );
                    bar.set_message(fmt::clip(&vpath, 44));
                    bar.set_position(resumed_bytes);
                    files.insert(vpath, bar);
                }
            }
            Event::Bytes { vpath, delta } => {
                self.overall.inc(delta);
                if let Some(bar) = self.files().get(&vpath) {
                    bar.inc(delta);
                }
            }
            Event::Rewound { vpath, bytes } => {
                self.overall
                    .set_position(self.overall.position().saturating_sub(bytes));
                if let Some(bar) = self.files().get(&vpath) {
                    bar.set_position(0);
                }
            }
            Event::Verifying { vpath } => {
                if let Some(bar) = self.files().get(&vpath) {
                    bar.set_message(format!("{} (verifying)", fmt::clip(&vpath, 32)));
                }
            }
            Event::FileDone { vpath, .. } => self.drop_file_bar(&vpath),
            Event::FileSkipped { vpath, size, .. } => {
                self.skipped_bytes.fetch_add(size, Ordering::Relaxed);
                self.set_total();
                self.drop_file_bar(&vpath);
            }
            Event::FileFailed { vpath, error } => {
                self.drop_file_bar(&vpath);
                self.print(&format!("failed: {vpath}: {error}"));
            }
            Event::Renamed { vpath, to } => {
                if !self.quiet {
                    self.print(&format!(
                        "note: '{vpath}' is saved as '{to}' (not allowed on this system)"
                    ));
                }
            }
            Event::DryRun {
                vpath,
                size,
                action,
            } => {
                println!("{action:<8} {} ({})", vpath, fmt::bytes(size));
            }
        }
    }
}

impl Drop for ConsoleReporter {
    fn drop(&mut self) {
        self.overall.finish_and_clear();
    }
}

// ---------------------------------------------------------------------------
// JSON lines
// ---------------------------------------------------------------------------

struct JsonState {
    last_progress: Instant,
    bytes: u64,
    total: u64,
    started: Instant,
}

struct JsonReporter {
    state: Mutex<JsonState>,
}

impl JsonReporter {
    fn new() -> Self {
        Self {
            state: Mutex::new(JsonState {
                last_progress: Instant::now(),
                bytes: 0,
                total: 0,
                started: Instant::now(),
            }),
        }
    }

    fn emit(value: &serde_json::Value) {
        println!("{value}");
    }
}

impl Reporter for JsonReporter {
    fn event(&self, event: Event) {
        use serde_json::json;
        let mut st = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        match event {
            Event::Warning(m) => Self::emit(&json!({"event": "warning", "message": m})),
            Event::Notice(m) => Self::emit(&json!({"event": "notice", "message": m})),
            Event::Planned { bytes, .. } => st.total = bytes,
            Event::PlanComplete { files, bytes } => {
                if files > 0 {
                    st.total = bytes;
                    Self::emit(&json!({"event": "plan", "files": files, "bytes": bytes}));
                }
            }
            Event::FileStarted {
                vpath,
                size,
                resumed_bytes,
            } => Self::emit(
                &json!({"event": "file_started", "path": &*vpath, "size": size, "resumed_bytes": resumed_bytes}),
            ),
            Event::Bytes { delta, .. } => {
                st.bytes += delta;
                if st.last_progress.elapsed() >= Duration::from_millis(500) {
                    st.last_progress = Instant::now();
                    let secs = st.started.elapsed().as_secs_f64().max(0.001);
                    #[allow(clippy::cast_precision_loss)]
                    let rate = st.bytes as f64 / secs;
                    Self::emit(&json!({
                        "event": "progress", "bytes": st.bytes, "total": st.total, "bytes_per_second": rate
                    }));
                }
            }
            Event::Rewound { vpath, bytes } => {
                st.bytes = st.bytes.saturating_sub(bytes);
                Self::emit(&json!({"event": "file_restarted", "path": &*vpath}));
            }
            Event::Verifying { vpath } => {
                Self::emit(&json!({"event": "verifying", "path": &*vpath}));
            }
            Event::FileDone { vpath, size } => {
                Self::emit(&json!({"event": "file_done", "path": &*vpath, "size": size}));
            }
            Event::FileSkipped {
                vpath,
                size,
                reason,
            } => Self::emit(
                &json!({"event": "file_skipped", "path": &*vpath, "size": size, "reason": reason}),
            ),
            Event::FileFailed { vpath, error } => {
                Self::emit(&json!({"event": "file_failed", "path": &*vpath, "error": error}));
            }
            Event::Renamed { vpath, to } => {
                Self::emit(&json!({"event": "renamed", "path": vpath, "saved_as": to}));
            }
            Event::DryRun {
                vpath,
                size,
                action,
            } => {
                Self::emit(
                    &json!({"event": "dry_run", "path": &*vpath, "size": size, "action": action}),
                );
            }
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn sizes() {
        assert_eq!(parse_size("64MiB").unwrap(), 64 << 20);
        assert_eq!(parse_size("1GiB").unwrap(), 1 << 30);
        assert_eq!(parse_size("500k").unwrap(), 500_000);
        assert_eq!(parse_size("1048576").unwrap(), 1_048_576);
        assert_eq!(parse_size(" 2 mib").unwrap(), 2 << 20);
        assert!(parse_size("fast").is_err());
        assert!(parse_size("5 parsecs").is_err());
        assert!(parse_size("").is_err());
    }
}
