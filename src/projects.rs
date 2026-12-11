//! The projects of the user directory: one directory `projects/NAME` each,
//! with a config file that says which worktrees the project applies to.

use std::collections::BTreeMap;
use std::path::Path;

use crate::layer::{self, Unloaded};

/// The name of a project's config file, within the project's directory.
const PROJECT_FILE: &str = "config.toml";

/// The config files of the projects of the user directory `user_dir` that
/// apply to the worktree at `root`, which is canonical, for the environment
/// `env`.
pub(crate) fn select(
    user_dir: &Path,
    root: Option<&Path>,
    _env: &BTreeMap<String, String>,
) -> Vec<Unloaded> {
    let Ok(entries) = std::fs::read_dir(user_dir.join("projects")) else {
        return Vec::new();
    };
    let mut selected = Vec::new();
    for entry in entries.flatten() {
        let unloaded = layer::read(&entry.path().join(PROJECT_FILE), true);
        let matches = match &unloaded.config {
            Ok(config) => config.paths.iter().any(|pattern| Some(Path::new(pattern)) == root),
            Err(_) => true,
        };
        if matches {
            selected.push(unloaded);
        }
    }
    selected
}
