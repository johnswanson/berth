//! The `berth` binary has the mise component built in. No test here starts
//! a process, and every worktree and user directory is temporary.

use std::path::Path;
use std::process::{Command, Output, Stdio};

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

#[test]
fn with_mise_writes_the_environment_that_a_user_component_set_and_stop_removes_it() {
    let worktree = worktree();
    let config_home = config_home(
        "return {\n\
           name = 'app',\n\
           configure = function(settings)\n\
             settings.env.MB_JETTY_PORT = '3010'\n\
             settings.secret_env.TOKEN = 'clear-7c1e'\n\
             return settings\n\
           end,\n\
         }\n",
    );
    let file = worktree.path().join("mise.local.toml");

    let plain = berth(worktree.path(), config_home.path(), &["up"]);

    assert_eq!((text(&plain.stdout).as_str(), text(&plain.stderr).as_str()), ("", ""));
    assert!(!file.exists(), "the component is on without --with mise");

    let up = berth(worktree.path(), config_home.path(), &["up", "--with", "mise"]);

    assert_eq!((text(&up.stdout).as_str(), text(&up.stderr).as_str()), ("mise: started\n", ""));
    let content = std::fs::read_to_string(&file).unwrap();
    assert!(
        content.contains("\n[env]\nMB_JETTY_PORT = \"3010\"\nTOKEN = \"clear-7c1e\"\n"),
        "{content}"
    );

    let stop = berth(worktree.path(), config_home.path(), &["stop"]);

    assert!(stop.status.success(), "{}", text(&stop.stderr));
    assert!(!file.exists(), "{:?}", std::fs::read_to_string(&file));
}

#[test]
fn a_user_file_that_defines_a_component_named_mise_is_an_error_that_names_the_file() {
    let worktree = worktree();
    let config_home = config_home("return { name = 'mise' }\n");

    let up = berth(worktree.path(), config_home.path(), &["up"]);

    assert_eq!(
        text(&up.stderr),
        format!(
            "berth: {}: the component \"mise\" has the same name as a component that berth \
             already has\n",
            config_home.path().join("berth/component.lua").display()
        )
    );
    assert_eq!(up.status.code(), Some(1));
}
