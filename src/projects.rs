//! The projects of the user directory: one directory `projects/NAME` each,
//! with a config file that says which worktrees the project applies to.

use std::collections::BTreeMap;
use std::os::unix::ffi::OsStrExt;
use std::path::Path;

use crate::Error;
use crate::layer::{self, Config, Unloaded};

/// The name of a project's config file, within the project's directory.
const PROJECT_FILE: &str = "config.toml";

/// The config files of the projects of the user directory `user_dir` that
/// apply to the worktree at `root`, which is canonical, for the environment
/// `env`.
pub(crate) fn select(
    user_dir: &Path,
    root: Option<&Path>,
    env: &BTreeMap<String, String>,
) -> Vec<Unloaded> {
    let home = env.get("HOME").map(Path::new).filter(|home| home.is_absolute());
    let Ok(entries) = std::fs::read_dir(user_dir.join("projects")) else {
        return Vec::new();
    };
    let mut selected = Vec::new();
    for entry in entries.flatten() {
        let mut unloaded = layer::read(&entry.path().join(PROJECT_FILE), true);
        unloaded.config = unloaded.config.and_then(check);
        let applies = match &unloaded.config {
            Ok(config) => root.is_some_and(|root| {
                config.paths.iter().any(|pattern| pattern_matches(pattern, home, root))
            }),
            // A project whose config file is broken is a layer in every
            // worktree, so that the error is seen. It names no file.
            Err(_) => true,
        };
        if applies {
            selected.push(unloaded);
        }
    }
    selected
}

/// Checks the match fields of the record `config` of a project.
fn check(config: Config) -> Result<Config, Error> {
    if config.remotes.is_empty() && config.paths.is_empty() {
        return Err(Error::new(
            "a project needs at least one entry in the field \"remotes\" or in the field \"paths\", \
             to say which worktrees it applies to",
        ));
    }
    for pattern in &config.paths {
        let from_home = pattern.strip_prefix('~').is_some_and(|rest| rest.is_empty() || rest.starts_with('/'));
        if !from_home && !pattern.starts_with('/') {
            return Err(Error::new(format!(
                "the field \"paths\": the pattern \"{pattern}\" must be an absolute path, or a path \
                 from the home directory that starts with \"~/\""
            )));
        }
    }
    Ok(config)
}

/// Whether the path pattern `pattern` matches the path `root`, which is
/// absolute. A leading `~` in the pattern stands for `home`, and a pattern
/// with one never matches without a home. A `*` matches any run of
/// characters within one segment of the path.
fn pattern_matches(pattern: &str, home: Option<&Path>, root: &Path) -> bool {
    let (home, rest) = match pattern.strip_prefix('~') {
        Some(rest) if rest.is_empty() || rest.starts_with('/') => (home, rest),
        Some(_) => return false,
        None => (Some(Path::new("/")), pattern),
    };
    let Some(home) = home else { return false };
    let mut segments = segments_of(home).into_iter().map(|segment| (segment, false)).collect::<Vec<_>>();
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
