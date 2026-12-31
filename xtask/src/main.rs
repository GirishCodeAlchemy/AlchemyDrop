//! Repository automation: `cargo xtask <command>`.
//!
//! * `web` — install npm deps and build the three web bundles
//! * `ci` — the full local gate (must pass before a phase is done)
//! * `gen-types [--check]` — export TypeScript types from the Rust DTOs
//! * `bench` — loopback / LAN throughput and memory harness
//! * `dist [--target <triple>] [--headless]` — release build of the single `alchemydrop` binary into `target/dist/` (`.exe` for Windows targets)
//! * `verify-static <binary>` — fails unless a Linux binary is fully static (`file` + `ldd`)

#![forbid(unsafe_code)]
// Build tooling: the served-file read ban (AGENTS.md §2.1) applies to core/server/client only.
#![allow(clippy::disallowed_methods, clippy::cast_precision_loss)]

mod bench;

use anyhow::{bail, Context, Result};
use clap::{Parser, Subcommand};
use std::{
    collections::BTreeMap,
    env, fs,
    path::{Path, PathBuf},
    process::Command,
};

#[derive(Parser)]
#[command(name = "xtask", about = "AlchemyDrop repository automation")]
struct Args {
    #[command(subcommand)]
    command: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// Install npm dependencies and build the web bundles.
    Web,
    /// Run the full local gate.
    Ci,
    /// Export TypeScript types generated from Rust DTOs.
    GenTypes {
        /// Fail if the committed files differ from freshly generated ones.
        #[arg(long)]
        check: bool,
    },
    /// Build the release binary into target/dist/.
    Dist {
        /// Rust target triple to cross-build, e.g. `aarch64-apple-darwin`.
        /// The binary lands in `target/dist/alchemydrop-<triple>` (`.exe` appended for Windows).
        #[arg(long)]
        target: Option<String>,
        /// Headless flavour: `--no-default-features --features tls` (no GUI / WebKit).
        #[arg(long)]
        headless: bool,
    },
    /// Check that a Linux binary is statically linked (`file` and `ldd` must agree).
    VerifyStatic {
        /// The binary to inspect.
        binary: PathBuf,
    },
    /// Throughput, CPU and memory benchmarks (loopback, LAN, memory test).
    Bench(bench::BenchArgs),
}

fn main() -> Result<()> {
    match Args::parse().command {
        Cmd::Web => web(),
        Cmd::Ci => ci(),
        Cmd::GenTypes { check } => gen_types(check),
        Cmd::Dist { target, headless } => dist(target.as_deref(), headless),
        Cmd::VerifyStatic { binary } => verify_static(&binary),
        Cmd::Bench(args) => bench::run(&args),
    }
}

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .map(Path::to_path_buf)
        .unwrap_or_default()
}

fn cargo_bin() -> String {
    env::var("CARGO").unwrap_or_else(|_| "cargo".to_string())
}

/// Runs a command, echoing it first, and fails on a non-zero exit.
fn run(program: &str, args: &[&str], cwd: &Path, envs: &[(&str, &str)]) -> Result<()> {
    println!("\n$ {program} {}   (in {})", args.join(" "), cwd.display());
    let status = Command::new(program)
        .args(args)
        .current_dir(cwd)
        .envs(envs.iter().copied())
        .status()
        .with_context(|| format!("failed to start `{program}`"))?;
    if !status.success() {
        bail!("`{program} {}` failed with {status}", args.join(" "));
    }
    Ok(())
}

fn cargo(args: &[&str]) -> Result<()> {
    run(&cargo_bin(), args, &root(), &[])
}

/// `npm` is a batch file (`npm.cmd`) on Windows, which `Command` does not find by its bare name.
const fn npm_program() -> &'static str {
    if cfg!(windows) {
        "npm.cmd"
    } else {
        "npm"
    }
}

fn npm(args: &[&str]) -> Result<()> {
    run(npm_program(), args, &root().join("web"), &[])
}

fn web() -> Result<()> {
    npm(&["ci", "--no-audit", "--no-fund"])?;
    npm(&["run", "build"])
}

fn ci() -> Result<()> {
    step("1/7 rustfmt");
    cargo(&["fmt", "--all", "--check"])?;

    // The Rust crates embed web/dist at compile time, so build the web app first.
    step("2/7 web: install, lint, typecheck, test, build");
    npm(&["ci", "--no-audit", "--no-fund"])?;
    npm(&["run", "lint"])?;
    npm(&["run", "typecheck"])?;
    npm(&["run", "test"])?;
    npm(&["run", "build"])?;

    step("3/7 clippy");
    cargo(&[
        "clippy",
        "--workspace",
        "--all-targets",
        "--all-features",
        "--",
        "-D",
        "warnings",
    ])?;

    step("4/7 tests");
    cargo(&["test", "--workspace", "--all-features"])?;

    step("5/7 headless build (no GUI / WebKit dependency) and GUI dependency audit");
    cargo(&[
        "build",
        "-p",
        "alchemydrop-cli",
        "--no-default-features",
        "--features",
        "tls",
    ])?;
    check_headless_has_no_gui()?;
    check_gui_dependencies()?;

    step("6/7 generated TypeScript types are in sync");
    gen_types(true)?;

    step("7/7 supply chain: cargo deny, cargo audit, npm audit");
    supply_chain()?;

    println!("\n✅ cargo xtask ci passed");
    Ok(())
}

/// Dependency policy and advisory checks. The tools are installed with
/// `cargo install --locked cargo-deny cargo-audit`; a missing tool fails the
/// gate rather than silently skipping a security check.
fn supply_chain() -> Result<()> {
    for (sub, tool) in [("deny", "cargo-deny"), ("audit", "cargo-audit")] {
        let present = Command::new(cargo_bin())
            .args([sub, "--version"])
            .current_dir(root())
            .output()
            .is_ok_and(|o| o.status.success());
        if !present {
            bail!("`{tool}` is not installed; run `cargo install --locked {tool}`");
        }
    }
    cargo(&["deny", "check"])?;
    cargo(&["audit"])?;
    npm(&["audit", "--omit=dev", "--audit-level=high"])
}

fn step(name: &str) {
    println!("\n══════ {name} ══════");
}

/// The headless build must not pull in Tauri or WebKit crates.
fn check_headless_has_no_gui() -> Result<()> {
    let out = Command::new(cargo_bin())
        .args([
            "tree",
            "-p",
            "alchemydrop-cli",
            "--no-default-features",
            "--features",
            "tls",
            // The Linux-only GTK / WebKitGTK crates are target-specific
            // dependencies; without this flag a macOS host would not see them.
            "--target",
            "all",
            "--prefix",
            "none",
        ])
        .current_dir(root())
        .output()
        .context("running cargo tree")?;
    if !out.status.success() {
        bail!(
            "cargo tree failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
    }
    let tree = String::from_utf8_lossy(&out.stdout);
    if let Some(line) = gui_crate_in_tree(&tree) {
        bail!("headless build depends on a GUI crate: {line}");
    }
    println!("headless dependency tree is GUI-free (all targets, including Linux)");
    Ok(())
}

/// Crates that must never appear in the headless dependency tree: Tauri and
/// its windowing layer, WebKitGTK and the GTK / GDK stack it needs on Linux.
const GUI_CRATE_PREFIXES: [&str; 14] = [
    "tauri",
    "wry",
    "tao ",
    "webkit2gtk",
    "javascriptcore",
    "soup",
    "gtk",
    "gtk3",
    "gdk",
    "gdk-pixbuf",
    "glib ",
    "gio",
    "pango",
    "cairo",
];

/// First line of `cargo tree --prefix none` output that names a GUI crate.
///
/// `tauri-winres` is exempt: it is the Windows resource compiler wrapper
/// (icon, version information, manifest) used by the CLI's build script, a
/// build-only dependency with no windowing or webview code in it.
fn gui_crate_in_tree(tree: &str) -> Option<&str> {
    tree.lines().find(|line| {
        !line.starts_with("tauri-winres ")
            && GUI_CRATE_PREFIXES
                .iter()
                .any(|banned| line.starts_with(banned))
    })
}

/// Runs `cargo tree` for the GUI crate and returns stdout.
fn gui_tree(extra: &[&str]) -> Result<String> {
    let out = Command::new(cargo_bin())
        .args(["tree", "-p", "alchemydrop-gui", "--prefix", "none"])
        .args(extra)
        .current_dir(root())
        .output()
        .context("running cargo tree")?;
    if !out.status.success() {
        bail!(
            "cargo tree failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

/// The window may only use the plugins that Rust calls itself (dialog, clipboard,
/// opener). No shell/http/etc. plugin may enter the tree, `tauri-plugin-fs` only as
/// the library `tauri-plugin-dialog` needs (it is never registered), and Tauri's
/// `devtools` feature must stay off so release builds have no inspector.
fn check_gui_dependencies() -> Result<()> {
    const ALLOWED: [&str; 5] = [
        "tauri-plugin", // build-time helper used by the plugins above
        "tauri-plugin-clipboard-manager",
        "tauri-plugin-dialog",
        "tauri-plugin-fs",
        "tauri-plugin-opener",
    ];
    let tree = gui_tree(&["-e", "normal"])?;
    for line in tree.lines() {
        let name = line.split_whitespace().next().unwrap_or_default();
        if name.starts_with("tauri-plugin") && !ALLOWED.contains(&name) {
            bail!("GUI dependency tree contains an unapproved plugin: {line}");
        }
    }
    // fs is tolerated only as a library of the dialog plugin.
    let fs_users = gui_tree(&[
        "-e",
        "normal",
        "--invert",
        "tauri-plugin-fs",
        "--depth",
        "1",
    ])?;
    let users: Vec<&str> = fs_users
        .lines()
        .filter_map(|l| l.split_whitespace().next())
        .filter(|n| *n != "tauri-plugin-fs")
        .collect();
    if users != ["tauri-plugin-dialog"] {
        bail!("tauri-plugin-fs may only be pulled in by tauri-plugin-dialog, found {users:?}");
    }
    let features = gui_tree(&["-e", "features", "--invert", "tauri"])?;
    if features.lines().any(|l| l.contains("feature \"devtools\"")) {
        bail!("the Tauri `devtools` feature is enabled; release builds must not ship an inspector");
    }
    println!("GUI dependency tree: only dialog/clipboard/opener plugins, no shell/http, no devtools feature");
    Ok(())
}

fn generated_dir() -> PathBuf {
    root().join("web/src/shared/api/generated")
}

fn export_types_into(dir: &Path) -> Result<()> {
    fs::create_dir_all(dir)?;
    let dir_str = dir.to_str().context("non-UTF-8 export path")?;
    // The DTOs live in two crates: the receiver/admin wire types in `server`,
    // the control-plane types (`AdminEvent`, `ShareStatus`, …) in `core`.
    for package in ["alchemydrop-server", "alchemydrop-core"] {
        run(
            &cargo_bin(),
            &[
                "test",
                "-p",
                package,
                "--lib",
                "--all-features",
                "--",
                "export_bindings",
            ],
            &root(),
            &[("TS_RS_EXPORT_DIR", dir_str)],
        )?;
    }
    Ok(())
}

fn read_dir_files(dir: &Path) -> Result<BTreeMap<String, Vec<u8>>> {
    let mut files = BTreeMap::new();
    if !dir.exists() {
        return Ok(files);
    }
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        if entry.file_type()?.is_file() {
            files.insert(
                entry.file_name().to_string_lossy().into_owned(),
                fs::read(entry.path())?,
            );
        }
    }
    Ok(files)
}

fn gen_types(check: bool) -> Result<()> {
    let committed = generated_dir();
    if !check {
        export_types_into(&committed)?;
        println!("types written to {}", committed.display());
        return Ok(());
    }

    let tmp = root().join("target/gen-types-check");
    if tmp.exists() {
        fs::remove_dir_all(&tmp)?;
    }
    export_types_into(&tmp)?;

    let fresh = read_dir_files(&tmp)?;
    let existing = read_dir_files(&committed)?;
    if fresh != existing {
        let mut problems = Vec::new();
        for (name, bytes) in &fresh {
            match existing.get(name) {
                None => problems.push(format!("missing: {name}")),
                Some(old) if old != bytes => problems.push(format!("outdated: {name}")),
                Some(_) => {}
            }
        }
        for name in existing.keys().filter(|n| !fresh.contains_key(*n)) {
            problems.push(format!("stale: {name}"));
        }
        bail!(
            "generated TypeScript types are out of sync ({}). Run `cargo xtask gen-types` and commit.",
            problems.join(", ")
        );
    }
    println!("generated types are in sync ({} files)", fresh.len());
    Ok(())
}

fn dist(target: Option<&str>, headless: bool) -> Result<()> {
    let out_dir = root().join("target/dist");
    fs::create_dir_all(&out_dir)?;
    let flavour: &[&str] = if headless {
        &["--no-default-features", "--features", "tls"]
    } else {
        &[]
    };
    let (built, dest) = if let Some(triple) = target {
        if triple.is_empty()
            || !triple
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_' || c == '.')
        {
            bail!("invalid target triple `{triple}`");
        }
        let mut args = vec![
            "build",
            "--release",
            "-p",
            "alchemydrop-cli",
            "--target",
            triple,
        ];
        args.extend_from_slice(flavour);
        cargo(&args)?;
        let exe = if triple.contains("windows") {
            "alchemydrop.exe"
        } else {
            "alchemydrop"
        };
        (
            root().join("target").join(triple).join("release").join(exe),
            out_dir.join(dist_name(triple)),
        )
    } else {
        let mut args = vec!["build", "--release", "-p", "alchemydrop-cli"];
        args.extend_from_slice(flavour);
        cargo(&args)?;
        let exe = if cfg!(windows) {
            "alchemydrop.exe"
        } else {
            "alchemydrop"
        };
        (root().join("target/release").join(exe), out_dir.join(exe))
    };
    fs::copy(&built, &dest).with_context(|| format!("copying {}", built.display()))?;
    let size = fs::metadata(&dest)?.len();
    println!(
        "\nbinary: {} ({:.1} MB)",
        dest.display(),
        size as f64 / 1_048_576.0
    );
    Ok(())
}

/// File name of the binary built for `triple` in `target/dist/` (`.exe` for Windows).
fn dist_name(triple: &str) -> String {
    if triple.contains("windows") {
        format!("alchemydrop-{triple}.exe")
    } else {
        format!("alchemydrop-{triple}")
    }
}

/// True when `file` output describes a statically linked ELF executable
/// (`statically linked` or `static-pie linked`) and not a dynamic one.
fn file_says_static(output: &str) -> bool {
    output.contains("ELF")
        && (output.contains("statically linked") || output.contains("static-pie linked"))
        && !output.contains("dynamically linked")
}

/// True when `ldd` output says the binary has no shared-library dependencies.
/// glibc's `ldd` prints `not a dynamic executable` for a static binary and
/// `statically linked` for a static-pie one.
fn ldd_says_static(output: &str) -> bool {
    output.contains("not a dynamic executable") || output.contains("statically linked")
}

/// Runs `file` and `ldd` on `binary`; both must report a static executable.
fn verify_static(binary: &Path) -> Result<()> {
    let bin = binary.to_str().context("non-UTF-8 binary path")?;
    let capture = |program: &str| -> Result<String> {
        let out = Command::new(program)
            .arg(bin)
            .output()
            .with_context(|| format!("failed to start `{program}`"))?;
        // `ldd` exits non-zero for static executables, so only the text counts.
        Ok(format!(
            "{}{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        ))
    };
    let file = capture("file")?;
    println!("$ file {bin}\n{}", file.trim());
    let ldd = capture("ldd")?;
    println!("$ ldd {bin}\n{}", ldd.trim());
    if !file_says_static(&file) {
        bail!("`file` does not report a statically linked ELF executable");
    }
    if !ldd_says_static(&ldd) {
        bail!("`ldd` reports shared-library dependencies");
    }
    println!("{bin} is fully static");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const FILE_STATIC_PIE: &str = "alchemydrop: ELF 64-bit LSB pie executable, x86-64, version 1 (SYSV), static-pie linked, stripped";
    const FILE_STATIC: &str = "alchemydrop: ELF 64-bit LSB executable, ARM aarch64, version 1 (SYSV), statically linked, stripped";
    const FILE_DYNAMIC: &str = "alchemydrop: ELF 64-bit LSB pie executable, x86-64, version 1 (SYSV), dynamically linked, interpreter /lib64/ld-linux-x86-64.so.2, for GNU/Linux 3.2.0, stripped";

    #[test]
    fn dist_names_carry_the_exe_suffix_only_on_windows() {
        assert_eq!(
            dist_name("x86_64-pc-windows-msvc"),
            "alchemydrop-x86_64-pc-windows-msvc.exe"
        );
        assert_eq!(
            dist_name("aarch64-apple-darwin"),
            "alchemydrop-aarch64-apple-darwin"
        );
        assert_eq!(
            dist_name("x86_64-unknown-linux-musl"),
            "alchemydrop-x86_64-unknown-linux-musl"
        );
    }

    #[test]
    fn file_output_is_classified() {
        assert!(file_says_static(FILE_STATIC_PIE));
        assert!(file_says_static(FILE_STATIC));
        assert!(!file_says_static(FILE_DYNAMIC));
        assert!(!file_says_static(
            "alchemydrop: Mach-O 64-bit executable arm64"
        ));
        assert!(!file_says_static(
            "alchemydrop: cannot open (No such file or directory)"
        ));
    }

    #[test]
    fn ldd_output_is_classified() {
        assert!(ldd_says_static("\tnot a dynamic executable\n"));
        assert!(ldd_says_static("\tstatically linked\n"));
        assert!(!ldd_says_static(
            "\tlinux-vdso.so.1 (0x00007ffd)\n\tlibwebkit2gtk-4.1.so.0 => /usr/lib/x86_64-linux-gnu/libwebkit2gtk-4.1.so.0 (0x00007f)\n\tlibc.so.6 => /lib/x86_64-linux-gnu/libc.so.6\n"
        ));
        assert!(!ldd_says_static(""));
    }

    #[test]
    fn the_gui_crate_scan_finds_linux_gui_dependencies() {
        let clean = "alchemydrop-cli v1.2.0\nclap v4.5.0\nzbus v5.19.0\ntokio v1.54.2\n";
        assert_eq!(gui_crate_in_tree(clean), None);
        for dirty in [
            "tauri v2.13.0",
            "wry v0.55.0",
            "webkit2gtk v2.0.1",
            "gtk v0.18.2",
            "gdk v0.18.2",
            "javascriptcore-rs v1.1.2",
            "soup3 v0.5.0",
            "tao v0.35.0 (*)",
        ] {
            let tree = format!("clap v4.5.0\n{dirty}\n");
            assert_eq!(gui_crate_in_tree(&tree), Some(dirty), "{dirty}");
        }
        // the Windows resource compiler is a build helper, not a GUI crate
        assert_eq!(
            gui_crate_in_tree("tauri-winres v0.3.7\nclap v4.5.0\n"),
            None
        );
        // names that merely contain a banned word elsewhere are fine
        assert_eq!(gui_crate_in_tree("hyper-tauri-free v1.0.0\n"), None);
    }
}
