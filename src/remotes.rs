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

/// The form of the URL `url` of a remote in which two URLs of one repository
/// are equal: the host in lowercase, a slash, and the path. The scheme, a
/// user name, a port, the slashes around the path, and a `.git` at the end
/// of the path are left out, and `host:path` reads as `host/path`. A path of
/// the machine has an empty host. `None` when `url` has neither a host nor a
/// path.
pub(crate) fn normalize(url: &str) -> Option<String> {
    let url = url.trim();
    let (authority, path) = match url.split_once("://") {
        Some((_scheme, rest)) => {
            let (authority, path) = rest.split_once('/').unwrap_or((rest, ""));
            (without_port(authority), path)
        }
        // `host:path` has its colon before any slash, and has no port.
        None => match url.split_once(':').filter(|(host, _)| !host.contains('/')) {
            Some(parts) => parts,
            None => url.split_once('/').unwrap_or((url, "")),
        },
    };
    let host = authority.rsplit_once('@').map_or(authority, |(_user, host)| host);
    let path = path.trim_matches('/');
    let path = path.strip_suffix(".git").unwrap_or(path).trim_end_matches('/');
    if host.is_empty() && path.is_empty() {
        return None;
    }
    Some(format!("{}/{path}", host.to_lowercase()))
}

/// The part `authority` of a URL without the port at its end, when it has
/// one.
fn without_port(authority: &str) -> &str {
    match authority.rsplit_once(':') {
        Some((rest, port)) if port.bytes().all(|byte| byte.is_ascii_digit()) => rest,
        _ => authority,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_urls_of_one_repository_have_one_normal_form() {
        #[rustfmt::skip]
        let cases = [
            // URL, normal form
            ("https://github.com/metabase/metabase", Some("github.com/metabase/metabase")),
            ("git@github.com:metabase/metabase.git", Some("github.com/metabase/metabase")),
            // The scheme.
            ("http://github.com/metabase/metabase", Some("github.com/metabase/metabase")),
            ("ssh://github.com/metabase/metabase", Some("github.com/metabase/metabase")),
            ("git://github.com/metabase/metabase", Some("github.com/metabase/metabase")),
            ("git+ssh://github.com/metabase/metabase", Some("github.com/metabase/metabase")),
            ("github.com/metabase/metabase", Some("github.com/metabase/metabase")),
            // A user name, with or without a password.
            ("ssh://git@github.com/metabase/metabase", Some("github.com/metabase/metabase")),
            ("https://ada:secret@github.com/metabase/metabase", Some("github.com/metabase/metabase")),
            ("ada@github.com:metabase/metabase", Some("github.com/metabase/metabase")),
            // A port.
            ("ssh://git@github.com:22/metabase/metabase", Some("github.com/metabase/metabase")),
            ("https://github.com:8443/metabase/metabase", Some("github.com/metabase/metabase")),
            ("ssh://[::1]:22/metabase", Some("[::1]/metabase")),
            ("ssh://[::1]/metabase", Some("[::1]/metabase")),
            // A trailing `.git` and trailing slashes.
            ("https://github.com/metabase/metabase.git", Some("github.com/metabase/metabase")),
            ("https://github.com/metabase/metabase/", Some("github.com/metabase/metabase")),
            ("https://github.com/metabase/metabase.git/", Some("github.com/metabase/metabase")),
            ("https://github.com/metabase/metabase/.git", Some("github.com/metabase/metabase")),
            ("https://github.com/metabase/metabase.github", Some("github.com/metabase/metabase.github")),
            ("https://github.com/metabase/git", Some("github.com/metabase/git")),
            // `host:path`, where the path can start with a slash.
            ("github.com:metabase/metabase", Some("github.com/metabase/metabase")),
            ("git@github.com:/metabase/metabase.git", Some("github.com/metabase/metabase")),
            ("github.com:22/metabase", Some("github.com/22/metabase")),
            // The case of the host, and not of the path.
            ("https://GitHub.COM/Metabase/metabase", Some("github.com/Metabase/metabase")),
            ("git@GITHUB.com:metabase/Metabase.git", Some("github.com/metabase/Metabase")),
            // Spaces around the URL.
            ("  https://github.com/metabase/metabase\n", Some("github.com/metabase/metabase")),
            // Another host, owner, or name is another repository.
            ("https://gitlab.com/metabase/metabase", Some("gitlab.com/metabase/metabase")),
            ("https://github.com/ada/metabase", Some("github.com/ada/metabase")),
            ("https://github.com/metabase", Some("github.com/metabase")),
            ("https://github.com", Some("github.com/")),
            // A path of the machine.
            ("/srv/git/app.git", Some("/srv/git/app")),
            ("file:///srv/git/app.git/", Some("/srv/git/app")),
            ("../app", Some("../app")),
            // Neither a host nor a path.
            ("", None),
            ("   ", None),
            ("/", None),
            ("/.git", None),
            ("https://", None),
            ("https:///", None),
            ("git@", None),
            ("git@:", None),
            ("ssh://git@:22/.git/", None),
        ];
        for (url, expected) in cases {
            assert_eq!(normalize(url).as_deref(), expected, "the URL {url:?}");
        }
    }
}
