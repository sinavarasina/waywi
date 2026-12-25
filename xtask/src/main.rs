//! Repository verification and maintenance automation.
//!
//! Run via `cargo xtask <command>`:
//! - `fmt`         — Check rustfmt across the entire workspace
//! - `clippy`      — Run strict Clippy (`-D warnings`) across all targets and features
//! - `features`    — Verify `--no-default-features`, default, `--all-features`, and per-feature builds
//! - `doc`         — Verify warning-free rustdoc across the workspace
//! - `test`        — Run unit & integration test matrix across feature configurations
//! - `miri`        — Run Miri on pure-Rust `unsafe` modules (`waywi-core`, `waywi-ui`)
//! - `deny`        — Run `cargo-deny` supply-chain and license checks
//! - `machete`     — Run `cargo-machete` unused dependency checks
//! - `bench-check` — Smoke-check benchmark compilation and harnesses
//! - `ci`          — Run the full verification pipeline

use std::env;
use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode};

/// Workspace root directory resolved from `CARGO_MANIFEST_DIR` of `xtask`.
fn workspace_root() -> Result<PathBuf, String> {
    let manifest_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    manifest_dir
        .parent()
        .map(Path::to_path_buf)
        .ok_or_else(|| "xtask manifest has no parent directory".to_owned())
}

fn run_cmd<I, S>(
    root: &Path,
    program: &str,
    args: I,
    extra_env: &[(&str, &str)],
) -> Result<(), String>
where
    I: IntoIterator<Item = S>,
    S: AsRef<OsStr>,
{
    let arg_list: Vec<String> = args
        .into_iter()
        .map(|a| a.as_ref().to_string_lossy().into_owned())
        .collect();
    #[expect(clippy::print_stderr, reason = "xtask is a repository CLI runner")]
    {
        eprintln!("==> {program} {}", arg_list.join(" "));
    }

    let mut cmd = Command::new(program);
    cmd.current_dir(root).args(&arg_list);
    for (k, v) in extra_env {
        cmd.env(k, v);
    }

    let status = cmd
        .status()
        .map_err(|e| format!("failed to spawn `{program}`: {e}"))?;
    if status.success() {
        Ok(())
    } else {
        Err(format!(
            "command `{program} {}` exited with {status}",
            arg_list.join(" ")
        ))
    }
}

fn has_binary(name: &str) -> bool {
    Command::new(name)
        .arg("--version")
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .is_ok_and(|s| s.success())
}

fn cmd_fmt(root: &Path) -> Result<(), String> {
    run_cmd(root, "cargo", ["fmt", "--all", "--", "--check"], &[])
}

fn cmd_clippy(root: &Path) -> Result<(), String> {
    run_cmd(
        root,
        "cargo",
        [
            "clippy",
            "--workspace",
            "--all-targets",
            "--all-features",
            "--",
            "-D",
            "warnings",
        ],
        &[],
    )?;
    run_cmd(
        root,
        "cargo",
        [
            "clippy",
            "--workspace",
            "--all-targets",
            "--",
            "-D",
            "warnings",
        ],
        &[],
    )?;
    run_cmd(
        root,
        "cargo",
        [
            "clippy",
            "--workspace",
            "--all-targets",
            "--no-default-features",
            "--",
            "-D",
            "warnings",
        ],
        &[],
    )
}

fn cmd_features(root: &Path) -> Result<(), String> {
    run_cmd(
        root,
        "cargo",
        ["check", "--workspace", "--no-default-features"],
        &[],
    )?;
    run_cmd(root, "cargo", ["check", "--workspace"], &[])?;
    run_cmd(
        root,
        "cargo",
        ["check", "--workspace", "--all-features"],
        &[],
    )?;

    if has_binary("cargo-hack") {
        run_cmd(
            root,
            "cargo",
            [
                "hack",
                "check",
                "--workspace",
                "--each-feature",
                "--no-dev-deps",
            ],
            &[],
        )?;
    } else {
        // Fallback: sweep every declared feature of the facade crate individually.
        const FACADE_FEATURES: &[&str] = &[
            "renderer-software",
            "renderer-gpu",
            "text",
            "image-png",
            "image-jpeg",
            "image-svg",
            "image-gif",
            "image-webp",
            "animation",
            "fractional-scale",
            "clipboard",
            "idle-notify",
            "ime",
            "pointer-gestures",
            "tablet",
            "cursor-shape",
            "session-lock",
            "screencopy",
            "foreign-toplevel",
            "ext-workspace",
            "idle-inhibit",
            "virtual-keyboard",
            "input-method",
            "pointer-constraints",
            "background-effect",
            "toplevel-icon",
            "gamma-control",
            "color-management",
            "control-ipc",
            "hyprland-ipc",
            "sway-ipc",
            "dbus",
            "global-shortcuts",
            "accessibility",
            "pipewire",
            "pulseaudio",
            "alsa",
            "audio-playback",
        ];
        for feat in FACADE_FEATURES {
            run_cmd(
                root,
                "cargo",
                [
                    "check",
                    "-p",
                    "waywi",
                    "--no-default-features",
                    "--features",
                    feat,
                ],
                &[],
            )?;
        }
    }
    Ok(())
}

fn cmd_doc(root: &Path) -> Result<(), String> {
    run_cmd(
        root,
        "cargo",
        ["doc", "--workspace", "--no-deps", "--all-features"],
        &[("RUSTDOCFLAGS", "-D warnings")],
    )
}

fn cmd_test(root: &Path) -> Result<(), String> {
    run_cmd(
        root,
        "cargo",
        ["test", "--workspace", "--no-default-features", "--lib"],
        &[],
    )?;
    run_cmd(root, "cargo", ["test", "--workspace"], &[])?;
    run_cmd(
        root,
        "cargo",
        ["test", "--workspace", "--all-features"],
        &[],
    )
}

fn cmd_miri(root: &Path) -> Result<(), String> {
    run_cmd(
        root,
        "cargo",
        ["+nightly", "miri", "test", "-p", "waywi-core", "--lib"],
        &[],
    )?;
    run_cmd(
        root,
        "cargo",
        [
            "+nightly",
            "miri",
            "test",
            "-p",
            "waywi-ui",
            "--lib",
            "--all-features",
        ],
        &[],
    )
}

fn cmd_deny(root: &Path) -> Result<(), String> {
    if !has_binary("cargo-deny") {
        return Err("cargo-deny is not installed in PATH".to_owned());
    }
    run_cmd(root, "cargo", ["deny", "check"], &[])
}

fn cmd_machete(root: &Path) -> Result<(), String> {
    if !has_binary("cargo-machete") {
        return Err("cargo-machete is not installed in PATH".to_owned());
    }
    run_cmd(root, "cargo", ["machete"], &[])
}

fn cmd_bench_check(root: &Path) -> Result<(), String> {
    run_cmd(
        root,
        "cargo",
        ["bench", "--workspace", "--all-features", "--", "--test"],
        &[],
    )
}

fn cmd_ci(root: &Path) -> Result<(), String> {
    cmd_fmt(root)?;
    cmd_clippy(root)?;
    cmd_features(root)?;
    cmd_doc(root)?;
    cmd_test(root)?;
    cmd_miri(root)?;
    cmd_bench_check(root)?;
    if has_binary("cargo-deny") {
        cmd_deny(root)?;
    }
    if has_binary("cargo-machete") {
        cmd_machete(root)?;
    }
    Ok(())
}

fn main() -> ExitCode {
    let root = match workspace_root() {
        Ok(r) => r,
        Err(e) => {
            #[expect(clippy::print_stderr, reason = "xtask CLI error reporting")]
            {
                eprintln!("xtask error: {e}");
            }
            return ExitCode::FAILURE;
        }
    };

    let task = env::args().nth(1);
    let result = match task.as_deref() {
        Some("fmt") => cmd_fmt(&root),
        Some("clippy") => cmd_clippy(&root),
        Some("features") => cmd_features(&root),
        Some("doc") => cmd_doc(&root),
        Some("test") => cmd_test(&root),
        Some("miri") => cmd_miri(&root),
        Some("deny") => cmd_deny(&root),
        Some("machete") => cmd_machete(&root),
        Some("bench-check") => cmd_bench_check(&root),
        Some("ci") => cmd_ci(&root),
        _ => {
            #[expect(clippy::print_stderr, reason = "xtask CLI usage output")]
            {
                eprintln!(
                    "Usage: cargo xtask <fmt|clippy|features|doc|test|miri|deny|machete|bench-check|ci>"
                );
            }
            return ExitCode::FAILURE;
        }
    };

    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            #[expect(clippy::print_stderr, reason = "xtask CLI error reporting")]
            {
                eprintln!("xtask failed: {e}");
            }
            ExitCode::FAILURE
        }
    }
}
