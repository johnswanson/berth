//! The `berth` binary: where it looks for the worktree, and how it fails.

use std::path::Path;
use std::process::{Command, Output, Stdio};

/// Runs the binary in `cwd`, with no terminal on standard input and a
/// configuration home inside `cwd`.
fn berth(cwd: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_berth"))
        .args(args)
        .current_dir(cwd)
        .env("HOME", cwd)
        .env("XDG_CONFIG_HOME", cwd.join("config"))
        .stdin(Stdio::null())
        .output()
        .unwrap()
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8(bytes.to_vec()).unwrap()
}

/// A temporary directory that looks to berth like the root of a git worktree.
fn worktree() -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir(dir.path().join(".git")).unwrap();
    dir
}

#[test]
fn a_command_acts_on_the_worktree_that_contains_the_current_directory() {
    let worktree = worktree();
    let nested = worktree.path().join("src/deep");
    std::fs::create_dir_all(&nested).unwrap();

    let output = berth(&nested, &["status"]);

    let identity = berth::identity_for_root(&worktree.path().canonicalize().unwrap());
    assert!(text(&output.stdout).starts_with(&format!("instance {identity}\n")), "{output:?}");
    assert!(output.status.success());
}

#[test]
fn a_leading_worktree_option_names_another_worktree() {
    let here = worktree();
    let there = tempfile::tempdir().unwrap();

    let output = berth(here.path(), &["--worktree", there.path().to_str().unwrap(), "status"]);

    let identity = berth::identity_for_root(&there.path().canonicalize().unwrap());
    assert!(text(&output.stdout).starts_with(&format!("instance {identity}\n")), "{output:?}");
}

#[test]
fn a_failure_exits_nonzero_with_one_message_on_standard_error() {
    let worktree = worktree();

    let output = berth(worktree.path(), &["launch"]);

    assert_eq!(output.status.code(), Some(1));
    assert_eq!(text(&output.stdout), "");
    assert_eq!(
        text(&output.stderr),
        "berth: unknown command \"launch\" (see berth --help)\n"
    );
}

#[test]
fn a_command_outside_any_worktree_fails() {
    let outside = tempfile::tempdir().unwrap();
    assert_eq!(berth::find_worktree_root(outside.path()), None, "the temporary directory is inside a worktree");

    let output = berth(outside.path(), &["up"]);

    assert_eq!(output.status.code(), Some(1));
    assert_eq!(
        text(&output.stderr),
        "berth: the current directory is not in a git worktree: run berth in one, or name one with --worktree PATH\n"
    );
    assert!(!outside.path().join(".berth").exists());
}

#[test]
fn help_lists_the_commands() {
    let outside = tempfile::tempdir().unwrap();

    let output = berth(outside.path(), &["--help"]);

    assert!(output.status.success());
    let help = text(&output.stdout);
    for word in ["up", "status", "stop", "down", "logs NAME", "list", "--all", "--json", "--tail LINES", "--follow", "--worktree PATH", "--id IDENTITY", "--with NAME[:VERSION]", "--without NAME"] {
        assert!(help.contains(word), "{word} is missing from:\n{help}");
    }
}
