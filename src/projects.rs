//! The projects of the user directory: one directory `projects/NAME` each,
//! with a config file that says which worktrees the project applies to.

use std::collections::BTreeMap;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};

use crate::Error;
use crate::layer::{self, Config, Kind, Unloaded};
use crate::remotes;
use crate::{files, layers};

/// The name of a project's config file, within the project's directory.
pub(crate) const PROJECT_FILE: &str = "config.toml";

/// The name of the directory of the projects, within the user directory.
pub(crate) const PROJECTS_DIR: &str = "projects";

/// A project of the user directory.
pub(crate) struct Project {
    pub name: String,
    pub config_file: PathBuf,
    pub applies: Applies,
}

/// Whether a project applies to the worktree.
#[derive(Clone, PartialEq, Eq)]
pub(crate) enum Applies {
    Yes,
    No,
    /// The project's config file does not say which worktrees the project
    /// applies to, for the reason that the error gives, so the project
    /// applies to none. The message is one line, and does not name the file.
    Broken(Error),
}

/// Every project of the user directory `user_dir`, in the order of the
/// projects' names, with whether it applies to the worktree at `root`, which
/// is canonical, for the environment `env`. A project that applies comes
/// with its config file as it was read. An entry of `projects` that is not a
/// directory with a config file is not a project.
///
/// A project applies when one of its path patterns matches `root`, or when
/// one of its remotes is a remote of the git repository that holds `root`,
/// by the normal forms of the two URLs. A project is broken when its config
/// file cannot be read, is not TOML, or has a fault in its match fields.
///
/// git is run, with `env`, only when a project names a remote.
pub(crate) fn select(
    user_dir: &Path,
    root: Option<&Path>,
    env: &BTreeMap<String, String>,
) -> Vec<(Project, Option<Unloaded>)> {
    // The root is canonical, so the home must be too.
    let home = layers::home(env).filter(|home| home.is_absolute());
    let home = home.map(|home| home.canonicalize().unwrap_or_else(|_| home.to_path_buf()));
    let Ok(entries) = std::fs::read_dir(user_dir.join(PROJECTS_DIR)) else {
        return Vec::new();
    };
    let mut config_files: Vec<PathBuf> = entries
        .flatten()
        .filter(|entry| entry.path().is_dir())
        .map(|entry| entry.path().join(PROJECT_FILE))
        .filter(|file| files::may_exist(file))
        .collect();
    config_files.sort();
    // The normal forms of the URLs of the repository's remotes, once a
    // project has asked for them.
    let mut remotes: Option<Vec<String>> = None;
    let mut selected = Vec::new();
    for config_file in config_files {
        let name = config_file.parent().and_then(Path::file_name).unwrap_or_default();
        let name = name.to_string_lossy().into_owned();
        let mut unloaded = layer::read(&config_file, Kind::Project(name.clone()));
        let checked = match &mut unloaded.config {
            Ok(config) => check(config),
            Err(failure) => Err(failure.clone()),
        };
        let applies = match (checked, &unloaded.config) {
            (Err(fault), _) => {
                // A fault of the TOML has several lines: the first says
                // where it is, and the last says what it is.
                let fault = fault.to_string();
                let mut lines = fault.lines();
                let first = lines.next().unwrap_or_default();
                Applies::Broken(Error::new(match lines.next_back() {
                    Some(last) => format!("{first}: {last}"),
                    None => first.to_string(),
                }))
            }
            (Ok(()), Ok(config)) if root.is_some_and(|root| {
                config.paths.iter().any(|pattern| pattern_matches(pattern, home.as_deref(), root))
                    || (!config.remotes.is_empty() && {
                        let remotes = remotes.get_or_insert_with(|| {
                            let urls = remotes::urls(root, env);
                            urls.iter().filter_map(|url| remotes::normalize(url)).collect()
                        });
                        let mut named = config.remotes.iter().filter_map(|url| remotes::normalize(url));
                        named.any(|url| remotes.contains(&url))
                    })
            }) => Applies::Yes,
            _ => Applies::No,
        };
        let unloaded = (applies == Applies::Yes).then_some(unloaded);
        selected.push((Project { name, config_file, applies }, unloaded));
    }
    selected
}

/// Checks the match fields of the record `config` of a project.
fn check(config: &mut Config) -> Result<(), Error> {
    if let Some(fault) = config.match_fault.take() {
        return Err(fault);
    }
    if config.remotes.is_empty() && config.paths.is_empty() {
        return Err(Error::new(
            "a project needs at least one entry in the field \"remotes\" or in the field \"paths\", \
             to say which worktrees it applies to",
        ));
    }
    for url in &config.remotes {
        if remotes::normalize(url).is_none() {
            return Err(Error::new(format!(
                "the field \"remotes\": the entry {url:?} is not the URL of a git remote"
            )));
        }
    }
    for pattern in &config.paths {
        if from_home(pattern).is_none() && !pattern.starts_with('/') {
            return Err(Error::new(format!(
                "the field \"paths\": the pattern \"{pattern}\" must be an absolute path, or a path \
                 from the home directory that starts with \"~/\""
            )));
        }
    }
    Ok(())
}

/// The rest of the path pattern `pattern` after its leading `~`, when it has
/// one that stands for the home directory.
fn from_home(pattern: &str) -> Option<&str> {
    pattern.strip_prefix('~').filter(|rest| rest.is_empty() || rest.starts_with('/'))
}

/// Whether the path pattern `pattern` matches the path `root`, which is
/// absolute. A leading `~` in the pattern stands for `home`, and a pattern
/// with one never matches without a home. A `*` matches any run of
/// characters within one segment of the path.
fn pattern_matches(pattern: &str, home: Option<&Path>, root: &Path) -> bool {
    let (start, rest) = match from_home(pattern) {
        Some(rest) => (home, rest),
        None => (Some(Path::new("/")), pattern),
    };
    let Some(start) = start else { return false };
    // Each segment, with whether a `*` in it is a wildcard.
    let mut segments: Vec<(&[u8], bool)> =
        segments_of(start).into_iter().map(|segment| (segment, false)).collect();
    let wild = rest.split('/').filter(|segment| !segment.is_empty());
    segments.extend(wild.map(|segment| (segment.as_bytes(), true)));
    let names = segments_of(root);
    names.len() == segments.len()
        && segments.iter().zip(names).all(|(&(segment, wild), name)| match wild {
            true => segment_matches(segment, name),
            false => segment == name,
        })
}

/// The names of the directories of the absolute path `path`, from the root
/// down.
fn segments_of(path: &Path) -> Vec<&[u8]> {
    let names = path.components().filter_map(|component| match component {
        std::path::Component::Normal(name) => Some(name.as_bytes()),
        _ => None,
    });
    names.collect()
}

/// Whether the one segment `pattern` of a path pattern matches `name`.
fn segment_matches(pattern: &[u8], name: &[u8]) -> bool {
    let mut literals = pattern.split(|&byte| byte == b'*');
    let first = literals.next().unwrap_or_default();
    let Some(last) = literals.next_back() else { return first == name };
    let Some(mut rest) = name.strip_prefix(first).and_then(|rest| rest.strip_suffix(last)) else {
        return false;
    };
    for literal in literals.filter(|literal| !literal.is_empty()) {
        match rest.windows(literal.len()).position(|window| window == literal) {
            Some(at) => rest = &rest[at + literal.len()..],
            None => return false,
        }
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_path_pattern_matches_a_root_segment_by_segment() {
        let home = Some(Path::new("/home/ada"));
        #[rustfmt::skip]
        let cases = [
            // pattern, root, whether the pattern matches
            ("/srv/app", "/srv/app", true),
            ("/srv/app/", "/srv/app", true),
            ("/srv/app", "/srv/app/sub", false),
            ("/srv/app/sub", "/srv/app", false),
            ("/srv/App", "/srv/app", false),
            ("/", "/", true),
            // `~` is the home.
            ("~", "/home/ada", true),
            ("~/work/app", "/home/ada/work/app", true),
            ("~/work/app", "/home/bob/work/app", false),
            ("~/work/app", "/~/work/app", false),
            ("/srv/~/app", "/srv/~/app", true),
            ("/srv/~/app", "/srv/home/ada/app", false),
            // `*` is any run of characters of one segment, and can be empty.
            ("/srv/*", "/srv/app", true),
            ("/srv/*", "/srv", false),
            ("/srv/*", "/srv/app/sub", false),
            ("/srv/*/sub", "/srv/app/sub", true),
            ("/srv/app-*", "/srv/app-1", true),
            ("/srv/app-*", "/srv/app-", true),
            ("/srv/app-*", "/srv/app", false),
            ("/srv/*-fix", "/srv/login-fix", true),
            ("/srv/*-fix", "/srv/login-fixes", false),
            ("/srv/a*b*c", "/srv/abc", true),
            ("/srv/a*b*c", "/srv/a-b-b-c", true),
            ("/srv/a*b*c", "/srv/a-c-b", false),
            ("/srv/a*a", "/srv/a", false),
            ("/srv/**", "/srv/app", true),
            ("/srv/**", "/srv/app/sub", false),
            ("/*/*", "/srv/app", true),
            ("~/work/*/metabase", "/home/ada/work/worktrees/metabase", true),
            ("~/work/*", "/home/ada/work/a/b", false),
            // Only `*` is special.
            ("/srv/ap?", "/srv/app", false),
            ("/srv/[a]pp", "/srv/app", false),
            ("/srv/a.p", "/srv/app", false),
        ];
        for (pattern, root, expected) in cases {
            assert_eq!(
                pattern_matches(pattern, home, Path::new(root)),
                expected,
                "the pattern {pattern} and the root {root}"
            );
        }
        // Without a home, a pattern that starts with `~` matches nothing.
        assert!(!pattern_matches("~/work", None, Path::new("/home/ada/work")));
        assert!(!pattern_matches("~/work", None, Path::new("/~/work")));
    }
}
