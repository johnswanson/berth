//! `list`: the instances that the record holds, as lines for a person or as
//! JSON.

use std::collections::{BTreeMap, BTreeSet};
use std::io::Write;
use std::path::PathBuf;

use serde_json::json;

use super::print;
use crate::component::{Data, RunState};
use crate::containment::Containment;
use crate::record::{self, Record};
use crate::state::{self, State};
use crate::worktree::repository_git_dir;
use crate::{Error, identity_for_root, layers};

/// Which instances of the record `list` prints.
pub(super) enum Which {
    /// Every instance.
    All,
    /// The instances of the repository of the worktree at this root. `None`
    /// when the command got no root.
    OfRepositoryOf(Option<PathBuf>),
}

/// Why `list` has no repository: `reason`, and then what follows from it.
fn no_repository(reason: &str) -> Error {
    Error::new(format!(
        "{reason}, so it has no repository whose instances to list: berth list --all lists every instance"
    ))
}

/// The git directory of the repository of the worktree at `root`. The
/// worktree says which it is, and for a root that is deleted, the one of
/// `records` that holds the instance of `root` says it. Fails when neither
/// does, and when `root` is `None`.
fn repository_of(root: Option<PathBuf>, records: &[Record]) -> Result<PathBuf, Error> {
    let Some(root) = root else {
        return Err(no_repository("the current directory is not in a git worktree"));
    };
    let recorded = || {
        let identity = identity_for_root(&root);
        records.iter().find(|record| record.identity == identity)?.git_dir.clone()
    };
    repository_git_dir(&root)
        .or_else(recorded)
        .ok_or_else(|| no_repository(&format!("{} is not the root of a git worktree", root.display())))
}

/// Prints the instances in the record of the environment `env` that `which`
/// names, in the order of their worktrees' paths. Prints one line for each,
/// or, when `as_json`, one JSON array:
///
/// ```json
/// [
///   {
///     "identity": "app-1a2b3c4d",
///     "root": "/work/app",
///     "instance_dir": "/work/app/.berth",
///     "state": "running",
///     "components": ["db", "web"],
///     "processes": [{"pid": 4242, "component": "web"}]
///   }
/// ]
/// ```
///
/// - `state` is `running` when the instance has a process, or when its saved
///   state holds a component that was started and not stopped. Otherwise it
///   is `stopped`. No hook of a component is asked.
/// - `components` has the names of the components that have a process or
///   that the saved state holds, in the order of the names.
/// - `processes` has every process that belongs to the instance, as `status
///   --json` has them.
///
/// A line ends with `(the worktree is deleted)` when the root is not a
/// directory. Fails when `env` does not say where the record is, and when
/// `which` names a repository that neither the worktree nor the record gives.
pub(super) fn list(
    which: Which,
    as_json: bool,
    env: &BTreeMap<String, String>,
    containment: &dyn Containment,
    out: &mut dyn Write,
) -> Result<(), Error> {
    let mut records = record::all(env)?;
    let repository = match which {
        Which::All => None,
        Which::OfRepositoryOf(root) => Some(repository_of(root, &records)?),
    };
    records.retain(|record| repository.is_none() || record.git_dir == repository);
    records.sort_by(|one, other| one.root.cmp(&other.root));
    let reports = records.iter().map(|record| report(record, containment));
    let reports = reports.collect::<Result<Vec<Data>, Error>>()?;
    if as_json {
        return print(out, &format!("{:#}\n", Data::Array(reports)));
    }
    if reports.is_empty() {
        let none = match repository {
            Some(_) => "this repository has no instances\n",
            None => "no instances\n",
        };
        return print(out, none);
    }
    let rows: Vec<[String; 3]> = records
        .iter()
        .zip(&reports)
        .map(|(record, report)| {
            let names: Vec<&str> = report["components"].as_array().into_iter().flatten().filter_map(Data::as_str).collect();
            let state = match (RunState::said_by(report), names.as_slice()) {
                (Some(RunState::Running), []) => "running: (no component)".to_string(),
                (Some(RunState::Running), names) => format!("running: {}", names.join(", ")),
                _ => RunState::Stopped.name().to_string(),
            };
            let deleted = if record.root.is_dir() { "" } else { " (the worktree is deleted)" };
            [record.identity.clone(), layers::tilde_path(&record.root, env), state + deleted]
        })
        .collect();
    let width = |column: usize| rows.iter().map(|row| row[column].chars().count()).max().unwrap_or(0);
    let (identities, paths) = (width(0), width(1));
    let lines = rows.iter().map(|[identity, path, state]| format!("{identity:identities$}  {path:paths$}  {state}\n"));
    print(out, &lines.collect::<String>())
}

/// The object of `list --json` for the instance of `record`.
fn report(record: &Record, containment: &dyn Containment) -> Result<Data, Error> {
    let members = containment.members(&record.identity)?;
    // A state file that cannot be read keeps no instance off the list.
    let state = State::load(&state::file_in(&record.instance_dir)).unwrap_or_default();
    let with_processes = members.iter().filter_map(|member| member.component.as_ref());
    let names: BTreeSet<&String> = with_processes.chain(state.names()).collect();
    let running = !members.is_empty() || !names.is_empty();
    let processes: Vec<Data> = members
        .iter()
        .map(|member| json!({ "pid": member.pid, "component": member.component }))
        .collect();
    Ok(json!({
        "identity": record.identity,
        "root": record.root,
        "instance_dir": record.instance_dir,
        "state": RunState::of(running).name(),
        "components": names,
        "processes": processes,
    }))
}
