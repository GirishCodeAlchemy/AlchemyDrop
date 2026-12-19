//! `cargo xtask bench` — throughput, CPU and memory harness.
//!
//! The harness starts the **real release binary** (so numbers include the
//! whole stack), downloads with a tiny blocking HTTP/1.1 client from this
//! process, and samples the server's RSS and CPU time with `ps`. All data
//! files are sparse, so a 20 GiB "file" costs no disk space.
//!
//! Modes:
//! * default / `--scenario …` — loopback scenarios (single file, 4 parallel
//!   downloads, ZIP of small files, ZIP of the large file);
//! * `--matrix` — single-file runs over chunk size × queue depth × `SO_SNDBUF`;
//! * `--memory` — N concurrent clients × a huge sparse file, asserting the
//!   server's peak RSS stays below 150 MiB;
//! * `--tls` — `alchemydrop get` against the same sparse file served over plain
//!   HTTP and over HTTPS (`share --tls`, pinned), reporting MB/s, CPU and RSS of
//!   the sender for both and the HTTPS/HTTP ratio;
//! * `--remote <ip>` — LAN run: serve on `<ip>`, print the `iperf3` and `curl`
//!   commands for the receiver, read the results and append a row to
//!   `docs/benchmarks.md`.

use anyhow::{bail, Context, Result};
use std::{
    fmt::Write as _,
    fs::{self, File},
    io::{BufRead, BufReader, Read, Write},
    net::TcpStream,
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    sync::{
        atomic::{AtomicBool, AtomicU64, Ordering},
        Arc,
    },
    thread,
    time::{Duration, Instant},
};

/// Peak RSS the memory test must stay under (MiB).
const RSS_LIMIT_MIB: f64 = 150.0;
const GIB: u64 = 1 << 30;

/// Command-line options of `xtask bench`.
#[derive(clap::Args)]
#[allow(clippy::struct_excessive_bools)]
pub struct BenchArgs {
    /// Size of the large sparse file in GiB.
    #[arg(long, default_value_t = 10)]
    large_gib: u64,
    /// Number of small files.
    #[arg(long, default_value_t = 10_000)]
    small_count: u32,
    /// Size of each small file in KiB.
    #[arg(long, default_value_t = 64)]
    small_kib: u64,
    /// Scenarios to run: single, parallel, zip-small, zip-large (default: all).
    #[arg(long = "scenario", value_name = "NAME")]
    scenarios: Vec<String>,
    /// Compare chunk size / queue depth / SO_SNDBUF settings on the single-file scenario.
    #[arg(long)]
    matrix: bool,
    /// Run the memory test (concurrent clients × huge sparse file).
    #[arg(long)]
    memory: bool,
    /// Clients in the memory test.
    #[arg(long, default_value_t = 10)]
    mem_clients: usize,
    /// Size of the huge file in the memory test, in GiB.
    #[arg(long, default_value_t = 20)]
    mem_gib: u64,
    /// Compare `alchemydrop get` over HTTP and over HTTPS (pinned) on loopback.
    #[arg(long)]
    tls: bool,
    /// Size of the file transferred by `--tls`, in GiB (it is really written by the receiver).
    #[arg(long, default_value_t = 2)]
    tls_gib: u64,
    /// LAN mode: the sender's LAN IP as the receiver sees it.
    #[arg(long, value_name = "IP")]
    remote: Option<String>,
    /// Link description recorded with LAN results (e.g. "Wi-Fi 6, 5 GHz").
    #[arg(long, default_value = "unspecified")]
    link: String,
    /// Append the loopback results to docs/benchmarks.md.
    #[arg(long)]
    record: bool,
    /// Matrix preset: `full` (all settings) or `short` (default plus the main candidates).
    #[arg(long, default_value = "full")]
    preset: String,
    /// Repeat every matrix run this many times and keep the median.
    #[arg(long, default_value_t = 1)]
    repeat: usize,
    /// Also measure the raw-socket loopback ceiling (no HTTP, no files).
    #[arg(long)]
    baseline: bool,
    /// Reuse the existing release binary instead of rebuilding.
    #[arg(long)]
    no_build: bool,
}

#[derive(Debug, Clone)]
struct Outcome {
    name: String,
    settings: String,
    bytes: u64,
    secs: f64,
    cpu_pct: f64,
    peak_rss_mib: f64,
}

impl Outcome {
    fn mb_per_s(&self) -> f64 {
        self.bytes as f64 / 1e6 / self.secs.max(1e-9)
    }
}

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .map(Path::to_path_buf)
        .unwrap_or_default()
}

fn data_dir() -> PathBuf {
    root().join("target/bench/data")
}

/// Entry point.
pub fn run(args: &BenchArgs) -> Result<()> {
    let bin = build_binary(args.no_build)?;
    let want = |n: &str| args.scenarios.is_empty() || args.scenarios.iter().any(|s| s == n);

    if let Some(ip) = &args.remote {
        return lan(args, &bin, ip);
    }
    if args.tls {
        let results = tls_compare(args, &bin)?;
        if args.record {
            append_loopback_rows(&results)?;
        }
        return Ok(());
    }

    prepare_data(args)?;
    let mut results = Vec::new();

    if args.baseline {
        results.push(baseline(args.large_gib.min(4) * GIB)?);
    }
    if args.matrix {
        results.extend(matrix(args, &bin)?);
    } else if !args.memory || !args.scenarios.is_empty() {
        let cfg = Env::default();
        if want("single") {
            results.push(single(args, &bin, &cfg)?);
        }
        if want("parallel") {
            results.push(parallel(args, &bin, &cfg)?);
        }
        if want("zip-small") {
            results.push(zip_small(args, &bin, &cfg)?);
        }
        if want("zip-large") {
            results.push(zip_large(args, &bin, &cfg)?);
        }
    }
    let mut failed = None;
    if args.memory {
        let o = memory(args, &bin)?;
        if o.peak_rss_mib >= RSS_LIMIT_MIB {
            failed = Some(format!(
                "peak RSS {:.1} MiB exceeds the {RSS_LIMIT_MIB} MiB limit",
                o.peak_rss_mib
            ));
        }
        results.push(o);
    }

    report(&results)?;
    if args.record {
        append_loopback_rows(&results)?;
    }
    if let Some(msg) = failed {
        bail!("memory test failed: {msg}");
    }
    Ok(())
}

fn build_binary(skip: bool) -> Result<PathBuf> {
    let bin = root().join("target/release/alchemydrop");
    if !skip {
        // The headless build is what we benchmark: no GUI code on the hot path.
        let status = Command::new(std::env::var("CARGO").unwrap_or_else(|_| "cargo".into()))
            .args([
                "build",
                "--release",
                "-p",
                "alchemydrop-cli",
                "--no-default-features",
                "--features",
                "tls",
            ])
            .current_dir(root())
            .status()
            .context("starting cargo build")?;
        if !status.success() {
            bail!("release build failed");
        }
    }
    if !bin.exists() {
        bail!("{} not found; run without --no-build", bin.display());
    }
    Ok(bin)
}

fn sparse(path: &Path, len: u64) -> Result<()> {
    if let Ok(m) = fs::metadata(path) {
        if m.len() == len {
            return Ok(());
        }
    }
    let f = File::create(path).with_context(|| format!("creating {}", path.display()))?;
    f.set_len(len)?;
    Ok(())
}

fn prepare_data(args: &BenchArgs) -> Result<()> {
    let dir = data_dir();
    fs::create_dir_all(dir.join("small"))?;
    sparse(&dir.join("big.bin"), args.large_gib * GIB)?;
    for i in 0..args.small_count {
        sparse(
            &dir.join(format!("small/f{i:05}.bin")),
            args.small_kib * 1024,
        )?;
    }
    if args.memory {
        sparse(&dir.join("huge.bin"), args.mem_gib * GIB)?;
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// server process
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Default)]
struct Env {
    chunk: Option<u64>,
    depth: Option<u64>,
    sndbuf: Option<String>,
    http_buf: Option<u64>,
    tls: bool,
}

impl Env {
    fn describe(&self) -> String {
        format!(
            "chunk={} depth={} sndbuf={} httpbuf={}",
            self.chunk
                .map_or("default".to_string(), |c| format!("{}K", c / 1024)),
            self.depth.map_or("default".to_string(), |d| d.to_string()),
            self.sndbuf.clone().unwrap_or_else(|| "default".into()),
            self.http_buf
                .map_or("default".to_string(), |c| format!("{}K", c / 1024)),
        ) + if self.tls { " tls=on" } else { "" }
    }
}

struct Server {
    child: Child,
    _stdout: BufReader<std::process::ChildStdout>,
    addr: String,
    share_id: String,
    token: String,
    /// The full share link as printed by the sender (token and, for HTTPS, pin).
    url: String,
}

impl Server {
    fn start(bin: &Path, share: &Path, bind: &str, env: &Env) -> Result<Self> {
        let mut cmd = Command::new(bin);
        cmd.args(["share"])
            .arg(share)
            .args(["--bind", bind, "--port", "0"])
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .env("ALCHEMYDROP_LOGIN_RATE", "1000");
        if env.tls {
            // A private identity: benchmarks never touch the user's real one.
            let config = root().join("target/bench/config");
            fs::create_dir_all(&config)?;
            cmd.arg("--tls").env("ALCHEMYDROP_CONFIG_DIR", config);
        }
        if let Some(c) = env.chunk {
            cmd.env("ALCHEMYDROP_CHUNK_SIZE", c.to_string());
        }
        if let Some(d) = env.depth {
            cmd.env("ALCHEMYDROP_QUEUE_DEPTH", d.to_string());
        }
        if let Some(s) = &env.sndbuf {
            cmd.env("ALCHEMYDROP_SNDBUF", s);
        }
        if let Some(b) = env.http_buf {
            cmd.env("ALCHEMYDROP_HTTP_BUF", b.to_string());
        }
        let mut child = cmd.spawn().context("starting alchemydrop")?;
        let stdout = child.stdout.take().context("no stdout")?;
        let mut reader = BufReader::new(stdout);
        let mut url = None;
        let mut line = String::new();
        let deadline = Instant::now() + Duration::from_mins(1);
        while Instant::now() < deadline {
            line.clear();
            if reader.read_line(&mut line)? == 0 {
                break;
            }
            if let Some(rest) = line.trim().strip_prefix("URL:") {
                url = Some(rest.trim().to_string());
                break;
            }
        }
        let url = url.context("server did not print a URL")?;
        // http(s)://ADDR/s/ID#k=TOKEN[&fp=PIN]
        let rest = url
            .strip_prefix("https://")
            .or_else(|| url.strip_prefix("http://"))
            .context("unexpected URL")?;
        let (addr, tail) = rest.split_once('/').context("unexpected URL")?;
        let (path, token) = tail.split_once("#k=").context("unexpected URL")?;
        let token = token.split('&').next().unwrap_or(token);
        let share_id = path.strip_prefix("s/").context("unexpected URL")?;
        Ok(Self {
            child,
            _stdout: reader,
            addr: addr.to_string(),
            share_id: share_id.to_string(),
            token: token.to_string(),
            url: url.clone(),
        })
    }

    fn pid(&self) -> u32 {
        self.child.id()
    }

    fn stop(mut self) {
        let _ = Command::new("kill")
            .args(["-INT", &self.child.id().to_string()])
            .status();
        let deadline = Instant::now() + Duration::from_secs(8);
        while Instant::now() < deadline {
            if matches!(self.child.try_wait(), Ok(Some(_))) {
                return;
            }
            thread::sleep(Duration::from_millis(50));
        }
        let _ = self.child.kill();
        let _ = self.child.wait();
    }

    fn login(&self) -> Result<String> {
        let body = format!("{{\"token\":\"{}\"}}", self.token);
        let res = request(
            &self.addr,
            "POST",
            &format!("/api/s/{}/session", self.share_id),
            &[("Content-Type", "application/json")],
            Some(body.as_bytes()),
        )?;
        if res.status != 204 {
            bail!("login failed: HTTP {}", res.status);
        }
        let cookie = res.set_cookie.context("no Set-Cookie")?;
        Ok(cookie.split(';').next().unwrap_or_default().to_string())
    }

    fn api(&self, tail: &str) -> String {
        format!("/api/s/{}/{tail}", self.share_id)
    }
}

// ---------------------------------------------------------------------------
// tiny blocking HTTP client
// ---------------------------------------------------------------------------

struct Reply {
    status: u16,
    set_cookie: Option<String>,
    body: Vec<u8>,
}

/// Parsed response head: status, content-length, content-type, leftover body bytes.
type ResponseHead = (u16, Option<u64>, Option<String>, Vec<u8>);

fn read_head(stream: &mut TcpStream) -> Result<ResponseHead> {
    let mut buf = Vec::new();
    let mut chunk = [0u8; 8192];
    loop {
        let n = stream.read(&mut chunk)?;
        if n == 0 {
            bail!("connection closed before the response head");
        }
        buf.extend_from_slice(&chunk[..n]);
        if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            let head = String::from_utf8_lossy(&buf[..pos]).to_string();
            let rest = buf[pos + 4..].to_vec();
            let mut lines = head.lines();
            let status = lines
                .next()
                .and_then(|l| l.split_whitespace().nth(1))
                .and_then(|s| s.parse().ok())
                .context("bad status line")?;
            let mut len = None;
            let mut cookie = None;
            for l in lines {
                if let Some((k, v)) = l.split_once(':') {
                    if k.eq_ignore_ascii_case("content-length") {
                        len = v.trim().parse().ok();
                    } else if k.eq_ignore_ascii_case("set-cookie") {
                        cookie = Some(v.trim().to_string());
                    }
                }
            }
            return Ok((status, len, cookie, rest));
        }
    }
}

fn send_request(
    addr: &str,
    method: &str,
    path: &str,
    headers: &[(&str, &str)],
    body: Option<&[u8]>,
) -> Result<TcpStream> {
    let mut stream = TcpStream::connect(addr)?;
    stream.set_nodelay(true)?;
    let mut head = format!("{method} {path} HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\n");
    for (k, v) in headers {
        let _ = write!(head, "{k}: {v}\r\n");
    }
    if let Some(b) = body {
        let _ = write!(head, "Content-Length: {}\r\n", b.len());
    }
    head.push_str("\r\n");
    let mut wire = head.into_bytes();
    if let Some(b) = body {
        wire.extend_from_slice(b);
    }
    stream.write_all(&wire)?;
    Ok(stream)
}

fn request(
    addr: &str,
    method: &str,
    path: &str,
    headers: &[(&str, &str)],
    body: Option<&[u8]>,
) -> Result<Reply> {
    let mut stream = send_request(addr, method, path, headers, body)?;
    let (status, len, set_cookie, mut rest) = read_head(&mut stream)?;
    if let Some(len) = len {
        let mut buf = [0u8; 8192];
        while (rest.len() as u64) < len {
            let n = stream.read(&mut buf)?;
            if n == 0 {
                break;
            }
            rest.extend_from_slice(&buf[..n]);
        }
    }
    Ok(Reply {
        status,
        set_cookie,
        body: rest,
    })
}

/// Downloads `path` and discards the body. Returns the bytes received.
fn download(addr: &str, path: &str, cookie: &str) -> Result<u64> {
    let mut stream = send_request(addr, "GET", path, &[("Cookie", cookie)], None)?;
    let (status, len, _, rest) = read_head(&mut stream)?;
    if status != 200 {
        bail!("download of {path} failed: HTTP {status}");
    }
    let len = len.context("no Content-Length")?;
    let mut got = rest.len() as u64;
    let mut buf = vec![0u8; 1 << 20];
    while got < len {
        let n = stream.read(&mut buf)?;
        if n == 0 {
            bail!("connection closed after {got} of {len} bytes");
        }
        got += n as u64;
    }
    Ok(got)
}

fn json_field(body: &str, key: &str) -> Option<String> {
    let pat = format!("\"{key}\":");
    let start = body.find(&pat)? + pat.len();
    let rest = body[start..].trim_start();
    if let Some(s) = rest.strip_prefix('"') {
        Some(s[..s.find('"')?].to_string())
    } else {
        let end = rest.find([',', '}']).unwrap_or(rest.len());
        Some(rest[..end].trim().to_string())
    }
}

// ---------------------------------------------------------------------------
// measurement
// ---------------------------------------------------------------------------

fn ps_value(pid: u32, column: &str) -> Option<String> {
    let out = Command::new("ps")
        .args(["-o", &format!("{column}="), "-p", &pid.to_string()])
        .output()
        .ok()?;
    let s = String::from_utf8_lossy(&out.stdout).trim().to_string();
    (!s.is_empty()).then_some(s)
}

/// CPU seconds consumed so far (`ps -o cputime`: `M:SS.hh` or `H:MM:SS`).
fn cpu_seconds(pid: u32) -> f64 {
    let Some(text) = ps_value(pid, "cputime") else {
        return 0.0;
    };
    text.split(':')
        .filter_map(|p| p.parse::<f64>().ok())
        .fold(0.0, |acc, v| acc * 60.0 + v)
}

struct Sampler {
    stop: Arc<AtomicBool>,
    peak_kib: Arc<AtomicU64>,
    handle: Option<thread::JoinHandle<()>>,
}

impl Sampler {
    fn start(pid: u32) -> Self {
        let stop = Arc::new(AtomicBool::new(false));
        let peak = Arc::new(AtomicU64::new(0));
        let (s, p) = (Arc::clone(&stop), Arc::clone(&peak));
        let handle = thread::spawn(move || {
            while !s.load(Ordering::Relaxed) {
                if let Some(kib) = ps_value(pid, "rss").and_then(|v| v.parse::<u64>().ok()) {
                    p.fetch_max(kib, Ordering::Relaxed);
                }
                thread::sleep(Duration::from_millis(100));
            }
        });
        Self {
            stop,
            peak_kib: peak,
            handle: Some(handle),
        }
    }

    fn finish(mut self) -> f64 {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
        self.peak_kib.load(Ordering::Relaxed) as f64 / 1024.0
    }
}

/// Runs `work` against a fresh server and measures it.
fn measure<F>(name: &str, bin: &Path, env: &Env, bind: &str, work: F) -> Result<Outcome>
where
    F: FnOnce(&Server, &str) -> Result<u64>,
{
    let server = Server::start(bin, &data_dir(), bind, env)?;
    let cookie = server.login()?;
    let pid = server.pid();
    let sampler = Sampler::start(pid);
    let cpu0 = cpu_seconds(pid);
    let started = Instant::now();
    let bytes = work(&server, &cookie);
    let secs = started.elapsed().as_secs_f64();
    let cpu = cpu_seconds(pid) - cpu0;
    let peak = sampler.finish();
    server.stop();
    let bytes = bytes?;
    let outcome = Outcome {
        name: name.to_string(),
        settings: env.describe(),
        bytes,
        secs,
        cpu_pct: cpu / secs.max(1e-9) * 100.0,
        peak_rss_mib: peak,
    };
    println!(
        "  {:<14} {:>9.1} MB/s  cpu {:>5.0}%  peak RSS {:>6.1} MiB  ({} bytes in {:.2}s)",
        outcome.name,
        outcome.mb_per_s(),
        outcome.cpu_pct,
        outcome.peak_rss_mib,
        outcome.bytes,
        outcome.secs
    );
    Ok(outcome)
}

fn single(args: &BenchArgs, bin: &Path, env: &Env) -> Result<Outcome> {
    let _ = args;
    measure("single-file", bin, env, "127.0.0.1", |s, c| {
        download(&s.addr, &s.api("file?path=data/big.bin&dl=1"), c)
    })
}

fn parallel(args: &BenchArgs, bin: &Path, env: &Env) -> Result<Outcome> {
    let _ = args;
    measure("4-parallel", bin, env, "127.0.0.1", |s, c| {
        let handles: Vec<_> = (0..4)
            .map(|_| {
                let (addr, path, cookie) = (
                    s.addr.clone(),
                    s.api("file?path=data/big.bin&dl=1"),
                    c.to_string(),
                );
                thread::spawn(move || download(&addr, &path, &cookie))
            })
            .collect();
        let mut total = 0;
        for h in handles {
            total += h.join().map_err(|_| anyhow::anyhow!("client panicked"))??;
        }
        Ok(total)
    })
}

fn zip_of(s: &Server, cookie: &str, path: &str) -> Result<u64> {
    let body = format!("{{\"paths\":[\"{path}\"]}}");
    let res = request(
        &s.addr,
        "POST",
        &s.api("zip"),
        &[("Content-Type", "application/json"), ("Cookie", cookie)],
        Some(body.as_bytes()),
    )?;
    if res.status != 200 {
        bail!("POST /zip failed: HTTP {}", res.status);
    }
    let text = String::from_utf8_lossy(&res.body).to_string();
    let id = json_field(&text, "zip_id").context("no zip_id")?;
    let promised: u64 = json_field(&text, "size")
        .and_then(|v| v.parse().ok())
        .context("no size")?;
    let got = download(&s.addr, &s.api(&format!("zip/{id}")), cookie)?;
    if got != promised {
        bail!("ZIP size mismatch: promised {promised}, received {got}");
    }
    Ok(got)
}

fn zip_small(args: &BenchArgs, bin: &Path, env: &Env) -> Result<Outcome> {
    let _ = args;
    measure("zip-small", bin, env, "127.0.0.1", |s, c| {
        zip_of(s, c, "data/small")
    })
}

fn zip_large(args: &BenchArgs, bin: &Path, env: &Env) -> Result<Outcome> {
    let _ = args;
    measure("zip-large", bin, env, "127.0.0.1", |s, c| {
        zip_of(s, c, "data/big.bin")
    })
}

fn memory(args: &BenchArgs, bin: &Path) -> Result<Outcome> {
    println!(
        "\nmemory test: {} concurrent clients × {} GiB (limit {RSS_LIMIT_MIB} MiB peak RSS)",
        args.mem_clients, args.mem_gib
    );
    let clients = args.mem_clients;
    measure("memory", bin, &Env::default(), "127.0.0.1", move |s, c| {
        let handles: Vec<_> = (0..clients)
            .map(|_| {
                let (addr, path, cookie) = (
                    s.addr.clone(),
                    s.api("file?path=data/huge.bin&dl=1"),
                    c.to_string(),
                );
                thread::spawn(move || download(&addr, &path, &cookie))
            })
            .collect();
        let mut total = 0;
        for h in handles {
            total += h.join().map_err(|_| anyhow::anyhow!("client panicked"))??;
        }
        Ok(total)
    })
}

/// `alchemydrop get` of one file from a plain and from a TLS sender, same data, same machine.
fn tls_compare(args: &BenchArgs, bin: &Path) -> Result<Vec<Outcome>> {
    let share = root().join("target/bench/get-data");
    let out = root().join("target/bench/get-out");
    fs::create_dir_all(&share)?;
    let bytes = args.tls_gib * GIB;
    sparse(&share.join("big.bin"), bytes)?;
    println!(
        "\nget over HTTP vs HTTPS (loopback, {} GiB, 4 parallel connections)",
        args.tls_gib
    );
    let mut outcomes = Vec::new();
    for tls in [false, true] {
        let env = Env {
            tls,
            ..Env::default()
        };
        let server = Server::start(bin, &share, "127.0.0.1", &env)?;
        let pid = server.pid();
        let _ = fs::remove_dir_all(&out);
        let sampler = Sampler::start(pid);
        let cpu0 = cpu_seconds(pid);
        let started = Instant::now();
        let status = Command::new(bin)
            .args(["get", &server.url, "--quiet", "--parallel", "4", "-o"])
            .arg(&out)
            .stdin(Stdio::null())
            .status();
        let secs = started.elapsed().as_secs_f64();
        let cpu = cpu_seconds(pid) - cpu0;
        let peak = sampler.finish();
        server.stop();
        let status = status.context("running alchemydrop get")?;
        let written = fs::metadata(out.join("get-data/big.bin")).map_or(0, |m| m.len());
        let _ = fs::remove_dir_all(&out);
        if !status.success() || written != bytes {
            bail!("get failed (status {status}, {written} of {bytes} bytes written)");
        }
        let outcome = Outcome {
            name: if tls { "get-https" } else { "get-http" }.to_string(),
            settings: env.describe(),
            bytes,
            secs,
            cpu_pct: cpu / secs.max(1e-9) * 100.0,
            peak_rss_mib: peak,
        };
        println!(
            "  {:<14} {:>9.1} MB/s  sender cpu {:>5.0}%  sender peak RSS {:>6.1} MiB  ({:.2}s)",
            outcome.name,
            outcome.mb_per_s(),
            outcome.cpu_pct,
            outcome.peak_rss_mib,
            outcome.secs
        );
        outcomes.push(outcome);
    }
    if let [http, https] = outcomes.as_slice() {
        println!(
            "  HTTPS runs at {:.0}% of the HTTP speed",
            https.mb_per_s() / http.mb_per_s().max(1e-9) * 100.0
        );
    }
    Ok(outcomes)
}

/// Raw loopback ceiling: one std TCP stream, 1 MiB writes and reads, no HTTP,
/// no files. Shows how much of the limit is the machine, not the server.
fn baseline(bytes: u64) -> Result<Outcome> {
    let listener = std::net::TcpListener::bind("127.0.0.1:0")?;
    let addr = listener.local_addr()?;
    let sender = thread::spawn(move || -> Result<()> {
        let (mut conn, _) = listener.accept()?;
        conn.set_nodelay(true)?;
        let block = vec![0u8; 1 << 20];
        let mut sent = 0u64;
        while sent < bytes {
            conn.write_all(&block)?;
            sent += block.len() as u64;
        }
        Ok(())
    });
    let mut conn = TcpStream::connect(addr)?;
    let mut buf = vec![0u8; 1 << 20];
    let started = Instant::now();
    let mut got = 0u64;
    while got < bytes {
        let n = conn.read(&mut buf)?;
        if n == 0 {
            break;
        }
        got += n as u64;
    }
    let secs = started.elapsed().as_secs_f64();
    sender
        .join()
        .map_err(|_| anyhow::anyhow!("baseline sender panicked"))??;
    let outcome = Outcome {
        name: "raw-loopback".to_string(),
        settings: "std TcpStream, 1 MiB blocks, no HTTP".to_string(),
        bytes: got,
        secs,
        cpu_pct: 0.0,
        peak_rss_mib: 0.0,
    };
    println!(
        "  {:<14} {:>9.1} MB/s  (platform ceiling for one loopback stream)",
        outcome.name,
        outcome.mb_per_s()
    );
    Ok(outcome)
}

fn matrix(args: &BenchArgs, bin: &Path) -> Result<Vec<Outcome>> {
    println!("\ntuning matrix (single file, loopback)");
    let mut out = Vec::new();
    let mut envs = Vec::new();
    for chunk in [256u64 << 10, 1 << 20, 4 << 20] {
        for depth in [2u64, 4, 8] {
            envs.push(Env {
                chunk: Some(chunk),
                depth: Some(depth),
                ..Env::default()
            });
        }
    }
    for sndbuf in ["os", "1048576", "4194304", "8388608"] {
        envs.push(Env {
            sndbuf: Some(sndbuf.to_string()),
            ..Env::default()
        });
    }
    for http_buf in [64u64 << 10, 1 << 20, 4 << 20] {
        envs.push(Env {
            http_buf: Some(http_buf),
            ..Env::default()
        });
    }
    if args.preset == "short" {
        envs = vec![
            Env::default(),
            Env {
                sndbuf: Some("1048576".into()),
                ..Env::default()
            },
            Env {
                sndbuf: Some("4194304".into()),
                ..Env::default()
            },
            Env {
                chunk: Some(256 << 10),
                depth: Some(4),
                ..Env::default()
            },
            Env {
                chunk: Some(1 << 20),
                depth: Some(2),
                ..Env::default()
            },
            Env {
                chunk: Some(4 << 20),
                depth: Some(4),
                ..Env::default()
            },
        ];
    }
    // Interleave the repetitions so slow drift (thermals, background load)
    // hits every setting equally; report the median per setting.
    let mut runs: Vec<Vec<Outcome>> = envs.iter().map(|_| Vec::new()).collect();
    for round in 0..args.repeat.max(1) {
        println!("round {}", round + 1);
        for (i, env) in envs.iter().enumerate() {
            println!("{}", env.describe());
            runs[i].push(single(args, bin, env)?);
        }
    }
    for mut r in runs {
        r.sort_by(|a, b| a.mb_per_s().total_cmp(&b.mb_per_s()));
        let mid = r.len() / 2;
        out.push(r.swap_remove(mid));
    }
    Ok(out)
}

// ---------------------------------------------------------------------------
// reporting
// ---------------------------------------------------------------------------

fn git_hash() -> String {
    Command::new("git")
        .args(["rev-parse", "--short", "HEAD"])
        .current_dir(root())
        .output()
        .ok()
        .map_or_else(
            || "unknown".to_string(),
            |o| String::from_utf8_lossy(&o.stdout).trim().to_string(),
        )
}

fn hardware() -> String {
    let cpu = Command::new("sysctl")
        .args(["-n", "machdep.cpu.brand_string"])
        .output()
        .ok()
        .filter(|o| o.status.success())
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
        .or_else(|| {
            fs::read_to_string("/proc/cpuinfo").ok().and_then(|t| {
                t.lines()
                    .find(|l| l.starts_with("model name"))
                    .and_then(|l| l.split_once(':'))
                    .map(|(_, v)| v.trim().to_string())
            })
        })
        .unwrap_or_else(|| "unknown CPU".to_string());
    let cores = thread::available_parallelism().map_or(0, std::num::NonZero::get);
    format!("{cpu} ({cores} threads)")
}

fn os_version() -> String {
    Command::new("uname")
        .args(["-srm"])
        .output()
        .ok()
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
        .unwrap_or_default()
}

fn today() -> String {
    Command::new("date")
        .arg("+%Y-%m-%d")
        .output()
        .ok()
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
        .unwrap_or_default()
}

fn report(results: &[Outcome]) -> Result<()> {
    let dir = root().join("target/bench");
    fs::create_dir_all(&dir)?;
    let commit = git_hash();
    let hw = hardware();
    let os = os_version();

    let mut json = String::from("{\n");
    let _ = writeln!(json, "  \"commit\": \"{commit}\",");
    let _ = writeln!(json, "  \"hardware\": \"{hw}\",");
    let _ = writeln!(json, "  \"os\": \"{os}\",");
    json.push_str("  \"results\": [\n");
    for (i, r) in results.iter().enumerate() {
        let _ = write!(
            json,
            "    {{\"name\": \"{}\", \"settings\": \"{}\", \"bytes\": {}, \"seconds\": {:.3}, \"mb_per_s\": {:.1}, \"cpu_percent\": {:.0}, \"peak_rss_mib\": {:.1}}}",
            r.name, r.settings, r.bytes, r.secs, r.mb_per_s(), r.cpu_pct, r.peak_rss_mib
        );
        json.push_str(if i + 1 < results.len() { ",\n" } else { "\n" });
    }
    json.push_str("  ]\n}\n");
    fs::write(dir.join("results.json"), json)?;

    let mut md = String::new();
    let _ = writeln!(md, "Commit `{commit}` · {hw} · {os}\n");
    md.push_str(
        "| Scenario | Settings | MB/s | CPU % | Peak RSS (MiB) |\n|---|---|---:|---:|---:|\n",
    );
    for r in results {
        let _ = writeln!(
            md,
            "| {} | {} | {:.0} | {:.0} | {:.1} |",
            r.name,
            r.settings,
            r.mb_per_s(),
            r.cpu_pct,
            r.peak_rss_mib
        );
    }
    fs::write(dir.join("results.md"), &md)?;
    println!("\n{md}\nwritten to {}", dir.display());
    Ok(())
}

const BENCH_DOC_HEADER: &str = "# Benchmarks\n\nEvery number comes from `cargo xtask bench` (see the harness in `xtask/src/bench.rs`). Rows record hardware, OS, link type and the commit they were measured at.\n\n";

fn append_to_doc(section_title: &str, table_header: &str, rows: &str) -> Result<()> {
    let path = root().join("docs/benchmarks.md");
    let mut text = fs::read_to_string(&path).unwrap_or_else(|_| BENCH_DOC_HEADER.to_string());
    if !text.contains(section_title) {
        let _ = write!(text, "\n{section_title}\n\n{table_header}");
    }
    // append rows directly under the matching table (end of section)
    let idx = text.find(section_title).unwrap_or(0);
    let section_end = text[idx + section_title.len()..]
        .find("\n## ")
        .map_or(text.len(), |p| idx + section_title.len() + p);
    let (head, tail) = text.split_at(section_end);
    let new_text = format!(
        "{}{}{}",
        head.trim_end_matches('\n'),
        format_args!("\n{rows}"),
        if tail.is_empty() {
            "\n".to_string()
        } else {
            format!("\n{tail}")
        }
    );
    fs::write(path, new_text)?;
    Ok(())
}

fn append_loopback_rows(results: &[Outcome]) -> Result<()> {
    let mut rows = String::new();
    for r in results {
        let _ = write!(
            rows,
            "| {} | {} | {} | {} | {} | {:.0} | {:.0} | {:.1} |",
            today(),
            git_hash(),
            hardware(),
            r.name,
            r.settings,
            r.mb_per_s(),
            r.cpu_pct,
            r.peak_rss_mib
        );
        rows.push('\n');
    }
    append_to_doc(
        "## Loopback",
        "| Date | Commit | Hardware | Scenario | Settings | MB/s | CPU % | Peak RSS (MiB) |\n|---|---|---|---|---|---:|---:|---:|\n",
        &rows,
    )
}

// ---------------------------------------------------------------------------
// LAN mode
// ---------------------------------------------------------------------------

fn prompt(text: &str) -> Result<f64> {
    print!("{text} ");
    std::io::stdout().flush()?;
    let mut line = String::new();
    std::io::stdin().lock().read_line(&mut line)?;
    line.trim()
        .parse()
        .with_context(|| format!("not a number: {line:?}"))
}

fn lan(args: &BenchArgs, bin: &Path, ip: &str) -> Result<()> {
    prepare_data(args)?;
    let server = Server::start(bin, &data_dir(), ip, &Env::default())?;
    let addr = server.addr.clone();
    let host = addr.rsplit_once(':').map_or(ip, |(h, _)| h).to_string();
    let share = server.api("file?path=data/big.bin&dl=1");
    println!(
        "\nLAN benchmark — sharing a {} GiB sparse file on http://{addr}",
        args.large_gib
    );
    println!("\n1) On THIS machine (the sender), in another terminal:\n     iperf3 -s");
    println!("\n2) On the RECEIVER (same Wi-Fi / cable), run these two and note the results:\n");
    println!("     iperf3 -c {host} -t 15");
    println!(
        "     curl -s -c /tmp/ad.jar -H 'Content-Type: application/json' -d '{{\"token\":\"{}\"}}' http://{addr}/api/s/{}/session",
        server.token, server.share_id
    );
    println!(
        "     curl -b /tmp/ad.jar -o /dev/null -w '%{{speed_download}}\\n' http://{addr}{share}"
    );
    println!(
        "\nThe first prints Mbits/sec (the 'receiver' summary line), the last prints bytes/sec.\n"
    );
    let iperf_mbit = prompt("iperf3 result in Mbits/sec:")?;
    let curl_bps = prompt("curl speed_download in bytes/sec:")?;
    server.stop();

    let iperf_mb = iperf_mbit / 8.0;
    let ad_mb = curl_bps / 1e6;
    let pct = ad_mb / iperf_mb * 100.0;
    println!("\niperf3 {iperf_mb:.1} MB/s · alchemydrop {ad_mb:.1} MB/s · {pct:.0}% of iperf3");
    let row = format!(
        "| {} | {} | {} | {} | {} | {:.1} | {:.1} | {:.0}% | n/a (receiver-side run) |\n",
        today(),
        git_hash(),
        hardware(),
        os_version(),
        args.link,
        iperf_mb,
        ad_mb,
        pct
    );
    append_to_doc(
        "## LAN",
        "| Date | Commit | Sender hardware | OS | Link | iperf3 MB/s | alchemydrop MB/s | % of iperf3 | RSS |\n|---|---|---|---|---|---:|---:|---:|---|\n",
        &row,
    )?;
    println!("row appended to docs/benchmarks.md");
    Ok(())
}
