//! Repository automation: `cargo xtask <command>`.
//!
//! * `web` — install npm deps and build the three web bundles
//! * `ci` — the full local gate (must pass before a phase is done)
//! * `gen-types [--check]` — export TypeScript types from the Rust DTOs
//! * `bench` — loopback / LAN throughput and memory harness
//! * `dist` — release build of the single `alchemydrop` binary into `target/dist/`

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
    Dist,
    /// Throughput, CPU and memory benchmarks (loopback, LAN, memory test).
    Bench(bench::BenchArgs),
}

fn main() -> Result<()> {
    match Args::parse().command {
        Cmd::Web => web(),
        Cmd::Ci => ci(),
        Cmd::GenTypes { check } => gen_types(check),
        Cmd::Dist => dist(),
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

fn npm(args: &[&str]) -> Result<()> {
    run("npm", args, &root().join("web"), &[])
}

fn web() -> Result<()> {
    npm(&["ci", "--no-audit", "--no-fund"])?;
    npm(&["run", "build"])
}

fn ci() -> Result<()> {
    step("1/6 rustfmt");
    cargo(&["fmt", "--all", "--check"])?;

    // The Rust crates embed web/dist at compile time, so build the web app first.
    step("2/6 web: install, lint, typecheck, test, build");
    npm(&["ci", "--no-audit", "--no-fund"])?;
    npm(&["run", "lint"])?;
    npm(&["run", "typecheck"])?;
    npm(&["run", "test"])?;
    npm(&["run", "build"])?;

    step("3/6 clippy");
    cargo(&[
        "clippy",
        "--workspace",
        "--all-targets",
        "--all-features",
        "--",
        "-D",
        "warnings",
    ])?;

    step("4/6 tests");
    cargo(&["test", "--workspace", "--all-features"])?;

    step("5/6 headless build (no GUI / WebKit dependency)");
    cargo(&[
        "build",
        "-p",
        "alchemydrop-cli",
        "--no-default-features",
        "--features",
        "tls",
    ])?;
    check_headless_has_no_gui()?;

    step("6/6 generated TypeScript types are in sync");
    gen_types(true)?;

    println!("\n✅ cargo xtask ci passed");
    Ok(())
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
            "--prefix",
            "none",
        ])
        .current_dir(root())
        .output()
        .context("running cargo tree")?;
    let tree = String::from_utf8_lossy(&out.stdout);
    for banned in ["tauri", "wry", "webkit2gtk", "tao "] {
        if let Some(line) = tree.lines().find(|l| l.starts_with(banned)) {
            bail!("headless build depends on a GUI crate: {line}");
        }
    }
    println!("headless dependency tree is GUI-free");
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

fn dist() -> Result<()> {
    cargo(&["build", "--release", "-p", "alchemydrop-cli"])?;
    let target = root().join("target/release/alchemydrop");
    let out_dir = root().join("target/dist");
    fs::create_dir_all(&out_dir)?;
    let dest = out_dir.join("alchemydrop");
    fs::copy(&target, &dest).with_context(|| format!("copying {}", target.display()))?;
    let size = fs::metadata(&dest)?.len();
    println!(
        "\nbinary: {} ({:.1} MB)",
        dest.display(),
        size as f64 / 1_048_576.0
    );
    Ok(())
}
