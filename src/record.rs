//! The record of instances: one file for each instance, outside its
//! worktree, so that an instance can be found when its worktree is not the
//! current one or is deleted. `up` writes the file, and `down` removes it.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde_json::json;

use crate::component::Data;
use crate::{Error, files, layers, state};

/// What the record holds about one instance.
pub(crate) struct Record {
    pub identity: String,
    /// The root of the instance's worktree.
    pub root: PathBuf,
    /// The instance directory.
    pub instance_dir: PathBuf,
    /// The git directory of the repository of the worktree: the one that the
    /// worktrees of the repository share. `None` when the root had no `.git`
    /// entry that names one.
    pub git_dir: Option<PathBuf>,
}

/// The directory of the record for the environment `env`: `berth/instances`
/// under `XDG_STATE_HOME` when that holds an absolute path, else under
/// `.local/state` in `HOME`. `None` when `env` gives neither.
fn dir(env: &BTreeMap<String, String>) -> Option<PathBuf> {
    let state_home = match env.get("XDG_STATE_HOME").map(Path::new) {
        Some(path) if path.is_absolute() => path.to_path_buf(),
        _ => layers::home(env)?.join(".local").join("state"),
    };
    Some(state_home.join("berth").join("instances"))
}

/// The file of the instance `identity` in the directory `dir` of the record.
fn file_of(dir: &Path, identity: &str) -> PathBuf {
    dir.join(format!("{identity}.json"))
}

impl Record {
    /// Writes the instance into the record of the environment `env`, in
    /// place of what the record held about it. Does nothing when `env` does
    /// not say where the record is.
    pub fn write(&self, env: &BTreeMap<String, String>) -> Result<(), Error> {
        let Some(dir) = dir(env) else { return Ok(()) };
        std::fs::create_dir_all(&dir)
            .map_err(|e| Error::new(format!("cannot create {}: {e}", dir.display())))?;
        let data = json!({
            "root": self.root.to_string_lossy(),
            "instance_dir": self.instance_dir.to_string_lossy(),
            "git_dir": self.git_dir.as_ref().map(|git_dir| git_dir.to_string_lossy()),
        });
        let file = file_of(&dir, &self.identity);
        let partial = dir.join(format!("{}.json.partial", self.identity));
        files::replace(&file, &partial, &format!("{data:#}\n"), 0o644)
            .map_err(|e| Error::new(format!("cannot write {}: {e}", file.display())))
    }
}

/// Removes the instance `identity` from the record of the environment `env`.
/// Succeeds when the record does not hold the instance.
pub(crate) fn remove(identity: &str, env: &BTreeMap<String, String>) -> Result<(), Error> {
    let Some(dir) = dir(env) else { return Ok(()) };
    let file = file_of(&dir, identity);
    match std::fs::remove_file(&file) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => {
            Err(Error::new(format!("cannot remove {}: {e}", file.display())))
        }
        _ => Ok(()),
    }
}

/// Every instance in the record of the environment `env`. Fails when `env`
/// does not say where the record is, and when a file of the record cannot be
/// read.
pub(crate) fn all(env: &BTreeMap<String, String>) -> Result<Vec<Record>, Error> {
    let Some(dir) = dir(env) else {
        return Err(Error::new(
            "cannot list the instances: berth keeps its record of them under XDG_STATE_HOME, or under \
             .local/state in HOME, and the environment gives neither an absolute XDG_STATE_HOME nor a HOME",
        ));
    };
    let cannot_read = |e: std::io::Error| Error::new(format!("cannot read {}: {e}", dir.display()));
    let entries = match std::fs::read_dir(&dir) {
        Ok(entries) => entries,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(cannot_read(e)),
    };
    let mut records = Vec::new();
    for entry in entries {
        let file = entry.map_err(cannot_read)?.path();
        // Every other file is one that a write left unfinished.
        if file.extension().is_none_or(|extension| extension != "json") {
            continue;
        }
        let Some(identity) = file.file_stem().and_then(|stem| stem.to_str()) else { continue };
        // A `down` can remove the file after the directory listed it.
        let Some(data) = state::load(&file)? else { continue };
        let path = |field: &str| data.get(field).and_then(Data::as_str).map(PathBuf::from);
        let (Some(root), Some(instance_dir)) = (path("root"), path("instance_dir")) else {
            return Err(Error::new(format!(
                "{} does not hold the record of an instance: correct the file or delete it",
                file.display()
            )));
        };
        records.push(Record { identity: identity.to_string(), root, instance_dir, git_dir: path("git_dir") });
    }
    Ok(records)
}
