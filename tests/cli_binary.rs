//! End-to-end tests that run the compiled binary.
//!
//! `main.rs`, the `--help` / `--version` exits in `cli.rs` and the unknown
//! shell exit in `completions.rs` all end in `std::process::exit`, so they can
//! only be exercised from the outside. Spawning the binary also proves the
//! argument handling and the CLI wiring agree with each other.

use std::fs;
use std::path::Path;
use std::process::{Command, Output};
use tempfile::TempDir;

mod common;

const EXE: &str = env!("CARGO_BIN_EXE_dirsync");

fn run(args: &[&str]) -> Output {
    // Never the developer's own config: its excludes would change results,
    // and a broken one would get a `.bad` backup written next to it.
    let isolated = TempDir::new().unwrap();
    Command::new(EXE)
        .args(args)
        .env("DIRSYNC_CONFIG", isolated.path().join("config.toml"))
        .output()
        .expect("failed to run the dirsync binary")
}

fn stdout(out: &Output) -> String {
    String::from_utf8_lossy(&out.stdout).into_owned()
}

fn stderr(out: &Output) -> String {
    String::from_utf8_lossy(&out.stderr).into_owned()
}

fn write_file(dir: &Path, rel: &str, content: &[u8]) {
    let path = dir.join(rel);
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).unwrap();
    }
    fs::write(path, content).unwrap();
}

#[test]
fn bare_invocation_prints_help_and_succeeds() {
    let out = run(&[]);

    // A bare run is a request for orientation, not a usage error: exit 0.
    assert!(out.status.success(), "stderr: {}", stderr(&out));
    assert!(stdout(&out).contains("USAGE:"));
}

#[test]
fn help_flag_prints_help_and_exits_zero() {
    for flag in ["-h", "--help"] {
        let out = run(&[flag]);
        assert!(out.status.success());
        let text = stdout(&out);
        assert!(text.contains("USAGE:"), "{flag} printed: {text}");
        assert!(text.contains("SUBCOMMANDS:"));
        assert!(text.contains("EXCLUDE PATTERNS:"));
    }
}

#[test]
fn version_flag_prints_version_and_license() {
    for flag in ["-V", "--version"] {
        let out = run(&[flag]);
        assert!(out.status.success());
        let text = stdout(&out);
        assert!(text.starts_with("dirsync "), "{flag} printed: {text}");
        assert!(text.contains("License: GPL-3.0-only"));
    }
}

#[test]
fn completions_print_a_script_for_every_supported_shell() {
    for (shell, marker) in [
        ("bash", "complete -o filenames -F _dirsync dirsync"),
        ("zsh", "#compdef dirsync"),
        ("fish", "complete -c dirsync"),
        ("powershell", "Register-ArgumentCompleter"),
    ] {
        let out = run(&["completions", shell]);
        assert!(out.status.success(), "{shell}: {}", stderr(&out));
        assert!(
            stdout(&out).contains(marker),
            "{shell} script missing {marker:?}"
        );
    }
}

#[test]
fn completions_reject_an_unknown_shell() {
    let out = run(&["completions", "tcsh"]);

    assert_eq!(out.status.code(), Some(2));
    let text = stderr(&out);
    assert!(text.contains("Unknown shell"));
    assert!(text.contains("bash, zsh, fish, powershell"));
}

#[test]
fn completions_without_a_shell_argument_is_rejected() {
    // The empty shell name takes the same branch as an unknown one.
    let out = run(&["completions"]);

    assert_eq!(out.status.code(), Some(2));
    assert!(stderr(&out).contains("Unknown shell"));
}

#[test]
fn missing_src_and_dst_is_a_usage_error() {
    let out = run(&["--dry-run"]);

    assert_eq!(out.status.code(), Some(2));
    assert!(stderr(&out).contains("SRC and DST required"));
}

#[test]
fn a_lone_src_is_a_usage_error() {
    let src = TempDir::new().unwrap();
    let out = run(&[src.path().to_str().unwrap()]);

    assert_eq!(out.status.code(), Some(2));
    assert!(stderr(&out).contains("SRC and DST required"));
}

#[test]
fn an_out_of_range_port_is_rejected() {
    let out = run(&["--port", "80"]);

    assert_eq!(out.status.code(), Some(2));
    assert!(stderr(&out).contains("Error:"));
}

#[test]
fn a_non_numeric_port_is_rejected() {
    let out = run(&["--port", "not-a-port"]);

    assert_eq!(out.status.code(), Some(2));
    assert!(stderr(&out).contains("invalid port number"));
}

#[test]
fn an_unknown_flag_is_rejected() {
    let out = run(&["--definitely-not-a-flag"]);

    assert_eq!(out.status.code(), Some(2));
    assert!(stderr(&out).contains("Error:"));
}

#[test]
fn a_third_positional_argument_is_rejected() {
    let out = run(&["one", "two", "three"]);

    assert_eq!(out.status.code(), Some(2));
    assert!(stderr(&out).contains("unexpected positional argument"));
}

#[test]
fn nested_endpoints_are_rejected() {
    let src = TempDir::new().unwrap();
    let dst = src.path().join("inside");
    fs::create_dir(&dst).unwrap();

    let out = run(&[src.path().to_str().unwrap(), dst.to_str().unwrap()]);

    assert_eq!(out.status.code(), Some(2));
    // A DST inside SRC would copy its own output one level deeper every run.
    assert!(
        stderr(&out).contains("is inside source"),
        "stderr: {}",
        stderr(&out)
    );
}

#[test]
fn identical_directories_report_nothing_to_do() {
    let src = TempDir::new().unwrap();
    let dst = TempDir::new().unwrap();
    write_file(src.path(), "a.txt", b"same");
    write_file(dst.path(), "a.txt", b"same");

    let out = run(&[src.path().to_str().unwrap(), dst.path().to_str().unwrap()]);

    assert!(out.status.success(), "stderr: {}", stderr(&out));
    assert!(stdout(&out).contains("Nothing to do."));
}

#[test]
fn dry_run_reports_the_plan_without_touching_dst() {
    let src = TempDir::new().unwrap();
    let dst = TempDir::new().unwrap();
    write_file(src.path(), "new.txt", b"payload");

    let out = run(&[
        "--dry-run",
        src.path().to_str().unwrap(),
        dst.path().to_str().unwrap(),
    ]);

    assert!(out.status.success(), "stderr: {}", stderr(&out));
    assert!(stdout(&out).contains("dry-run"));
    assert!(
        !dst.path().join("new.txt").exists(),
        "a dry run must not write anything"
    );
}

#[test]
fn a_real_run_mirrors_src_into_dst() {
    let src = TempDir::new().unwrap();
    let dst = TempDir::new().unwrap();
    write_file(src.path(), "a.txt", b"payload");
    write_file(src.path(), "sub/b.txt", b"nested");
    write_file(dst.path(), "orphan.txt", b"delete me");

    let out = run(&[src.path().to_str().unwrap(), dst.path().to_str().unwrap()]);

    assert!(out.status.success(), "stderr: {}", stderr(&out));
    assert_eq!(fs::read(dst.path().join("a.txt")).unwrap(), b"payload");
    assert_eq!(fs::read(dst.path().join("sub/b.txt")).unwrap(), b"nested");
    assert!(
        !dst.path().join("orphan.txt").exists(),
        "orphans are removed by a mirror sync"
    );
}

#[test]
fn excludes_from_the_command_line_are_applied() {
    let src = TempDir::new().unwrap();
    let dst = TempDir::new().unwrap();
    write_file(src.path(), "keep.txt", b"keep");
    write_file(src.path(), "skip.tmp", b"skip");

    let out = run(&[
        "-e",
        "*.tmp",
        src.path().to_str().unwrap(),
        dst.path().to_str().unwrap(),
    ]);

    assert!(out.status.success(), "stderr: {}", stderr(&out));
    assert!(dst.path().join("keep.txt").exists());
    assert!(!dst.path().join("skip.tmp").exists());
}

#[test]
#[cfg(not(feature = "gui"))]
fn the_cli_only_binary_refuses_gui_mode() {
    let out = run(&["--gui"]);

    assert!(!out.status.success());
    assert!(stderr(&out).contains("compiled without GUI support"));
}

#[test]
fn config_flag_selects_the_named_config_file() {
    let src = TempDir::new().unwrap();
    let dst = TempDir::new().unwrap();
    let cfg_dir = TempDir::new().unwrap();
    let cfg = cfg_dir.path().join("job.toml");
    fs::write(&cfg, "exclude_patterns = [\"*.tmp\"]\n").unwrap();
    write_file(src.path(), "keep.txt", b"keep");
    write_file(src.path(), "skip.tmp", b"skip");

    let out = run(&[
        "--config",
        cfg.to_str().unwrap(),
        src.path().to_str().unwrap(),
        dst.path().to_str().unwrap(),
    ]);

    assert!(out.status.success(), "stderr: {}", stderr(&out));
    assert!(dst.path().join("keep.txt").exists());
    assert!(
        !dst.path().join("skip.tmp").exists(),
        "the exclude from the named config file must apply"
    );
}

#[test]
fn a_run_with_failed_ops_exits_nonzero() {
    let src = TempDir::new().unwrap();
    let dst = TempDir::new().unwrap();
    // SRC has a file where DST has a directory whose only content is hidden
    // from the walk by a builtin exclude: the RmDir that must clear the way
    // refuses a non-empty directory, so the op fails and lands in the skip log.
    write_file(src.path(), "blocker.txt", b"file");
    write_file(dst.path(), "blocker.txt/keep.__dirsync_tmp__", b"hidden");

    let out = run(&[src.path().to_str().unwrap(), dst.path().to_str().unwrap()]);

    assert_eq!(
        out.status.code(),
        Some(1),
        "stdout: {}
stderr: {}",
        stdout(&out),
        stderr(&out)
    );
    assert!(stderr(&out).contains("skipped"), "stderr: {}", stderr(&out));
}

#[test]
fn an_unreadable_src_dir_is_reported_and_fails_the_exit_status() {
    let src = TempDir::new().unwrap();
    let dst = TempDir::new().unwrap();
    write_file(src.path(), "locked/a.txt", b"a");
    write_file(dst.path(), "locked/a.txt", b"a");
    write_file(dst.path(), "locked/b.txt", b"b");
    let Some(_guard) = common::deny_listing(&src.path().join("locked")) else {
        eprintln!("skipped: cannot deny listing here");
        return;
    };

    let out = run(&[src.path().to_str().unwrap(), dst.path().to_str().unwrap()]);

    // stderr is a pipe here, exactly like cron or a scheduled task: the
    // warning must still be printed, and the status must not claim success.
    assert_eq!(out.status.code(), Some(1), "stdout: {}", stdout(&out));
    assert!(stderr(&out).contains("locked"), "stderr: {}", stderr(&out));
    assert!(dst.path().join("locked/b.txt").exists());
}

#[test]
fn a_missing_config_file_is_a_usage_error() {
    let src = TempDir::new().unwrap();
    let dst = TempDir::new().unwrap();
    let missing = src.path().join("jbo.toml");

    let out = run(&[
        "--dry-run",
        "--config",
        missing.to_str().unwrap(),
        src.path().to_str().unwrap(),
        dst.path().to_str().unwrap(),
    ]);

    assert_eq!(out.status.code(), Some(2), "stdout: {}", stdout(&out));
    assert!(
        stderr(&out).contains("jbo.toml"),
        "stderr: {}",
        stderr(&out)
    );
}

#[test]
fn a_missing_src_is_a_usage_error() {
    let dst = TempDir::new().unwrap();
    let missing = dst.path().join("no-such-src");

    let out = run(&[missing.to_str().unwrap(), dst.path().to_str().unwrap()]);

    assert_eq!(out.status.code(), Some(2), "stderr: {}", stderr(&out));
}

#[test]
fn the_port_flag_outside_gui_mode_is_reported_as_ignored() {
    let src = TempDir::new().unwrap();
    let dst = TempDir::new().unwrap();

    let out = run(&[
        "--dry-run",
        "--port",
        "9000",
        src.path().to_str().unwrap(),
        dst.path().to_str().unwrap(),
    ]);

    assert!(out.status.success(), "stderr: {}", stderr(&out));
    assert!(stderr(&out).contains("--port"), "stderr: {}", stderr(&out));
}

#[test]
fn a_cancel_during_any_preview_phase_maps_to_the_cancel_status() {
    use dirsync::cli::{EXIT_CANCELLED, EXIT_FATAL, exit_code_for};

    // Ctrl-C during the walk surfaces as this sentinel error from preview().
    assert_eq!(exit_code_for(&anyhow::anyhow!("cancelled")), EXIT_CANCELLED);
    assert_eq!(exit_code_for(&anyhow::anyhow!("disk on fire")), EXIT_FATAL);
}

#[test]
fn a_run_into_a_dst_another_instance_uses_is_refused() {
    let shared = TempDir::new().unwrap();
    let src = TempDir::new().unwrap();
    let other_src = TempDir::new().unwrap();
    let dst = TempDir::new().unwrap();
    write_file(src.path(), "a.txt", b"a");
    write_file(dst.path(), "theirs.txt", b"written by the other instance");
    // Another dirsync (a GUI window, say) is mirroring into the same DST.
    let other = dirsync::instances::Registry::open(&shared.path().join("locks")).unwrap();
    other
        .claim(
            &other_src.path().canonicalize().unwrap(),
            &dst.path().canonicalize().unwrap(),
        )
        .unwrap();

    let out = Command::new(EXE)
        .args([src.path().to_str().unwrap(), dst.path().to_str().unwrap()])
        .env("DIRSYNC_CONFIG", shared.path().join("config.toml"))
        .output()
        .unwrap();

    assert_eq!(out.status.code(), Some(2), "stdout: {}", stdout(&out));
    assert!(
        stderr(&out).contains("in use by another dirsync"),
        "stderr: {}",
        stderr(&out)
    );
    assert!(dst.path().join("theirs.txt").exists());
}

// --- Empty SRC guard ---

/// SRC exists but is empty (an unmounted mount point, a share that came
/// back empty) while DST is not: a real run is refused with the usage status
/// and DST stays untouched.
#[test]
fn an_empty_src_over_a_populated_dst_is_refused() {
    let src = TempDir::new().unwrap();
    let dst = TempDir::new().unwrap();
    write_file(dst.path(), "keep.txt", b"precious");

    let out = run(&[src.path().to_str().unwrap(), dst.path().to_str().unwrap()]);

    assert_eq!(out.status.code(), Some(2), "{}", stderr(&out));
    assert!(
        stderr(&out).contains("--allow-empty-src"),
        "{}",
        stderr(&out)
    );
    assert_eq!(fs::read(dst.path().join("keep.txt")).unwrap(), b"precious");
}

#[test]
fn allow_empty_src_mirrors_an_empty_src() {
    let src = TempDir::new().unwrap();
    let dst = TempDir::new().unwrap();
    write_file(dst.path(), "gone.txt", b"x");

    let out = run(&[
        src.path().to_str().unwrap(),
        dst.path().to_str().unwrap(),
        "--allow-empty-src",
    ]);

    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    assert!(!dst.path().join("gone.txt").exists());
}

#[test]
fn a_dry_run_of_an_empty_src_warns_and_succeeds() {
    let src = TempDir::new().unwrap();
    let dst = TempDir::new().unwrap();
    write_file(dst.path(), "keep.txt", b"x");

    let out = run(&[
        src.path().to_str().unwrap(),
        dst.path().to_str().unwrap(),
        "--dry-run",
    ]);

    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    assert!(
        stderr(&out).contains("--allow-empty-src"),
        "{}",
        stderr(&out)
    );
    assert!(dst.path().join("keep.txt").exists());
}

/// A path that is not valid UTF-8 (legal on Unix) must reach the argument
/// parser instead of panicking in `std::env::args()` (exit status 101).
#[cfg(unix)]
#[test]
fn a_non_utf8_argument_does_not_panic() {
    use std::os::unix::ffi::OsStrExt;
    let src = TempDir::new().unwrap();
    let dst = TempDir::new().unwrap();
    let odd = src.path().join(std::ffi::OsStr::from_bytes(b"bad\xff"));
    if fs::create_dir(&odd).is_err() {
        eprintln!("skipped: filesystem refuses non-UTF-8 names");
        return;
    }
    let isolated = TempDir::new().unwrap();
    let out = Command::new(EXE)
        .arg(&odd)
        .arg(dst.path())
        .arg("--dry-run")
        .env("DIRSYNC_CONFIG", isolated.path().join("config.toml"))
        .output()
        .unwrap();

    assert_ne!(out.status.code(), Some(101), "panicked: {}", stderr(&out));
}
