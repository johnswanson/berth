//! Worktrees: where one is, and its version-control ignore list.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use crate::Error;

/// The instance directory within a worktree, unless the user's config file
/// names another.
pub(crate) const INSTANCE_DIR: &str = ".berth";

/// Returns the root of the git worktree that contains `dir`: the nearest of
/// `dir` and its ancestors that has a `.git` entry. Returns `None` when none
/// has one.
pub fn find_worktree_root(dir: &Path) -> Option<PathBuf> {
    dir.ancestors()
        .find(|ancestor| ancestor.join(".git").exists())
        .map(Path::to_path_buf)
}

/// Adds the instance directory `instance_dir`, a path from `root`, to the
/// local exclude file of the git worktree at `root`, unless the repository
/// already ignores the directory. Does nothing when `root` is not the root of
/// a git worktree.
///
/// The repository already ignores the directory when the exclude file lists
/// it, or when git, run with the environment `env`, says so. When git cannot
/// be run, the directory is added.
pub(crate) fn ignore_instance_dir(
    root: &Path,
    instance_dir: &Path,
    env: &BTreeMap<String, String>,
) -> Result<(), Error> {
    let Some(exclude) = exclude_file(root) else {
        return Ok(());
    };
    let names: Vec<_> = instance_dir.iter().map(|name| name.to_string_lossy()).collect();
    let pattern = format!("/{}/", names.join("/"));
    let mut content = std::fs::read_to_string(&exclude).unwrap_or_default();
    if content.lines().any(|line| line.trim_end() == pattern) || git_ignores(root, instance_dir, env)
    {
        return Ok(());
    }
    if !content.is_empty() && !content.ends_with('\n') {
        content.push('\n');
    }
    content.push_str(&pattern);
    content.push('\n');
    let write = || {
        if let Some(info) = exclude.parent() {
            std::fs::create_dir_all(info)?;
        }
        std::fs::write(&exclude, &content)
    };
    write().map_err(|e| {
        Error::new(format!(
            "cannot add {pattern} to the git exclude file {}: {e}",
            exclude.display()
        ))
    })
}

/// Whether git says that the worktree at `root` ignores `path`, a path from
/// `root`. False when git cannot be run with the environment `env`.
fn git_ignores(root: &Path, path: &Path, env: &BTreeMap<String, String>) -> bool {
    // A variable that points git at a repository would make it answer for
    // another one than the worktree's.
    let env = env.iter().filter(|(name, _)| !["GIT_DIR", "GIT_WORK_TREE"].contains(&name.as_str()));
    Command::new("git")
        .args(["check-ignore", "--quiet", "--"])
        .arg(path)
        .current_dir(root)
        .env_clear()
        .envs(env)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|status| status.success())
}

/// Returns the path of the exclude file that git reads for the worktree at
/// `root`, which for a linked worktree lies in the main repository.
fn exclude_file(root: &Path) -> Option<PathBuf> {
    Some(shared_git_dir(root)?.join("info").join("exclude"))
}

/// Returns the git directory that the worktree at `root` shares with the
/// other worktrees of its repository: for a main checkout its `.git`
/// directory, and for a linked worktree that of the main checkout. The path
/// is as the files of git give it, and so is not canonical. Returns `None`
/// when `root` has no `.git` entry that names a git directory.
fn shared_git_dir(root: &Path) -> Option<PathBuf> {
    let dot_git = root.join(".git");
    let git_dir = if dot_git.is_dir() {
        dot_git
    } else {
        // A linked worktree or a submodule: a file that names the directory.
        let pointer = std::fs::read_to_string(&dot_git).ok()?;
        root.join(pointer.lines().next()?.strip_prefix("gitdir:")?.trim())
    };
    Some(match std::fs::read_to_string(git_dir.join("commondir")) {
        Ok(relative) => git_dir.join(relative.trim()),
        Err(_) => git_dir,
    })
}

/// Returns the git directory of the repository of the worktree at `root`,
/// as a canonical path: two worktrees are of one repository when they have
/// the same one. Returns `None` when `root` is not the root of a git
/// worktree.
pub(crate) fn repository_git_dir(root: &Path) -> Option<PathBuf> {
    let shared = shared_git_dir(root)?;
    Some(shared.canonicalize().unwrap_or(shared))
}
