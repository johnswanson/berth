//! The `berth` binary with a Lua component from a temporary user directory.
//! One test here starts a real process.

mod common;

use std::path::Path;
use std::process::{Command, Output, Stdio};

use common::{alive, pid_from_file, wait_for};

/// Runs the binary in `worktree` with the configuration home `config_home`.
/// The variables that name a systemd user session are removed, so that the
/// binary picks best-effort containment on every machine.
fn berth(worktree: &Path, config_home: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_berth"))
        .args(args)
        .current_dir(worktree)
        .env("HOME", worktree)
        .env("XDG_CONFIG_HOME", config_home)
        .env_remove("XDG_RUNTIME_DIR")
        .env_remove("DBUS_SESSION_BUS_ADDRESS")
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

/// A temporary configuration home whose user directory lists one component
/// file, `component.lua`, with the content `lua`.
fn config_home(lua: &str) -> tempfile::TempDir {
    let home = tempfile::tempdir().unwrap();
    let dir = home.path().join("berth");
    std::fs::create_dir(&dir).unwrap();
    std::fs::write(dir.join("config.toml"), "components = [\"component.lua\"]\n").unwrap();
    std::fs::write(dir.join("component.lua"), lua).unwrap();
    home
}

/// Kills the process `pid` when dropped, so that a failed test leaves nothing
/// behind. The pid comes from the process that the test itself started.
struct KillOnDrop(u32);

impl Drop for KillOnDrop {
    fn drop(&mut self) {
        if alive(self.0) {
            // SAFETY: `kill` takes a process id and a signal number, and has
            // no memory-safety requirement.
            unsafe { libc::kill(self.0 as libc::pid_t, libc::SIGKILL) };
        }
    }
}

#[test]
fn up_starts_a_lua_components_process_that_outlives_the_binary_and_stop_kills_it() {
    let worktree = worktree();
    let config_home = config_home(
        "return {\n\
           name = 'sleeper',\n\
           start = function(context)\n\
             local script = 'echo $$ > sleeper.pid; exec sleep 30'\n\
             return { pid = berth.start_process('sleeper', { 'sh', '-c', script }) }\n\
           end,\n\
           stop = function(context) berth.stop_processes('sleeper') end,\n\
         }\n",
    );

    let up = berth(worktree.path(), config_home.path(), &["up"]);

    assert_eq!((text(&up.stdout).as_str(), text(&up.stderr).as_str()), ("sleeper: started\n", ""));
    assert!(up.status.success());
    let pid = pid_from_file(&worktree.path().join("sleeper.pid"));
    let _guard = KillOnDrop(pid);
    assert!(alive(pid), "the process ended with the binary");
    let status = berth(worktree.path(), config_home.path(), &["status"]);
    assert!(text(&status.stdout).contains("\nsleeper: running, ready\n"), "{}", text(&status.stdout));

    let stop = berth(worktree.path(), config_home.path(), &["stop"]);

    assert!(stop.status.success(), "{}", text(&stop.stderr));
    wait_for("the process to end", || !alive(pid));
}

#[test]
fn help_prints_with_a_broken_file_and_the_error_is_below_it() {
    let worktree = worktree();
    let config_home = config_home("return {\n");

    let help = berth(worktree.path(), config_home.path(), &["--help"]);

    let out = text(&help.stdout);
    assert!(out.starts_with(berth::USAGE), "{out}");
    assert!(out.ends_with("\nComponents, each under the file that defines it:\n  built into berth:\n    mise  off unless --with mise turns it on\n"), "{out}");
    assert_eq!(
        text(&help.stderr),
        format!(
            "berth: {}: component.lua:2: unexpected symbol near <eof>\n",
            config_home.path().join("berth/component.lua").display()
        )
    );
    assert_eq!(help.status.code(), Some(1));
}

#[test]
fn a_relative_path_of_a_file_helper_is_below_the_root_whatever_directory_berth_is_called_from() {
    let worktree = worktree();
    let root = worktree.path();
    std::fs::create_dir_all(root.join("data/deep")).unwrap();
    std::fs::write(root.join("data/notes"), "one").unwrap();
    // A file of the same name in the directory of the second call shows
    // that the path is not resolved there.
    std::fs::write(root.join("data/deep/result"), "untouched").unwrap();
    let config_home = config_home(
        "berth.write_file('result', table.concat({\n\
           tostring(berth.file_exists('data/notes')),\n\
           tostring(berth.is_readable_file('data/notes')),\n\
           berth.read_file('data/notes'),\n\
           berth.absolute_path('data/notes'),\n\
         }, '\\n'))\n\
         return { name = 'server' }\n",
    );
    let expected = format!("true\ntrue\none\n{}", root.canonicalize().unwrap().join("data/notes").display());

    for directory in [root.to_path_buf(), root.join("data/deep")] {
        let status = berth(&directory, config_home.path(), &["status"]);

        assert!(status.status.success(), "{}", text(&status.stderr));
        let result = std::fs::read_to_string(root.join("result")).unwrap();
        assert_eq!(result, expected, "called from {}", directory.display());
        std::fs::remove_file(root.join("result")).unwrap();
    }
    assert_eq!(std::fs::read_to_string(root.join("data/deep/result")).unwrap(), "untouched");
}
