//! Worktrees: where one is, and its version-control ignore list.

use std::path::{Path, PathBuf};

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
/// local exclude file of the git worktree at `root`, unless the file already
/// lists it. Does nothing when `root` is not the root of a git worktree.
pub(crate) fn ignore_instance_dir(root: &Path, instance_dir: &Path) -> Result<(), Error> {
    let Some(exclude) = exclude_file(root) else {
        return Ok(());
    };
    let names: Vec<_> = instance_dir.iter().map(|name| name.to_string_lossy()).collect();
    let pattern = format!("/{}/", names.join("/"));
    let mut content = std::fs::read_to_string(&exclude).unwrap_or_default();
    if content.lines().any(|line| line.trim_end() == pattern) {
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

/// Returns the path of the exclude file that git reads for the worktree at
/// `root`, which for a linked worktree lies in the main repository.
fn exclude_file(root: &Path) -> Option<PathBuf> {
    let dot_git = root.join(".git");
    let git_dir = if dot_git.is_dir() {
        dot_git
    } else {
        // A linked worktree or a submodule: a file that names the directory.
        let pointer = std::fs::read_to_string(&dot_git).ok()?;
        root.join(pointer.lines().next()?.strip_prefix("gitdir:")?.trim())
    };
    let common_dir = match std::fs::read_to_string(git_dir.join("commondir")) {
        Ok(relative) => git_dir.join(relative.trim()),
        Err(_) => git_dir,
    };
    Some(common_dir.join("info").join("exclude"))
}
