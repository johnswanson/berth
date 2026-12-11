//! The git remotes of a repository, and the form in which the URLs of two
//! remotes are compared.

use std::collections::BTreeMap;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

/// Variables that make git read another repository, or another file, than
/// the configuration of the repository that holds its directory.
const REDIRECTIONS: [&str; 4] = ["GIT_DIR", "GIT_WORK_TREE", "GIT_COMMON_DIR", "GIT_CONFIG"];

/// The URLs of the remotes of the git repository that holds the directory
/// `root`, as the repository's own configuration gives them. Empty when the
/// `PATH` of the environment `env` has no git, when `root` is not in a
/// repository, and when git fails.
///
/// git runs with `env`. It reads the remotes from the repository's
/// configuration and starts no other program.
pub(crate) fn urls(root: &Path, env: &BTreeMap<String, String>) -> Vec<String> {
    let Some(git) = program("git", env) else {
        return Vec::new();
    };
    let env = env.iter().filter(|(name, _)| !REDIRECTIONS.contains(&name.as_str()));
    let output = Command::new(git)
        .args(["--no-pager", "config", "--local", "--null", "--get-regexp", r"^remote\..*\.url$"])
        .current_dir(root)
        .env_clear()
        .envs(env)
        .env("GIT_TERMINAL_PROMPT", "0")
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output();
    let Ok(output) = output else {
        return Vec::new();
    };
    if !output.status.success() {
        return Vec::new();
    }
    // With `--null`, each entry is the key, a newline, the value, and a NUL.
    let entries = String::from_utf8_lossy(&output.stdout);
    let values = entries.split('\0').filter_map(|entry| entry.split_once('\n'));
    values.map(|(_key, url)| url.to_string()).collect()
}

/// The file of the program `name` in the first directory of the `PATH` of
/// the environment `env` that has it as an executable file.
fn program(name: &str, env: &BTreeMap<String, String>) -> Option<PathBuf> {
    let executable = |file: &PathBuf| {
        file.metadata().is_ok_and(|data| data.is_file() && data.permissions().mode() & 0o111 != 0)
    };
    let dirs = env.get("PATH")?.split(':').filter(|dir| Path::new(dir).is_absolute());
    dirs.map(|dir| Path::new(dir).join(name)).find(executable)
}
