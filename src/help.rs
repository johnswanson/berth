//! The part of `--help` that describes the setup as loaded.

use std::collections::BTreeMap;

use crate::component::Component;
use crate::layers::{self, Configuration, Origin, Replaced};
use crate::projects::Applies;
use crate::options::Spec;

/// The lines `rows`, each a term and what is said of it, after `indent`,
/// with what is said in one column.
fn table(indent: &str, rows: &[(String, String)]) -> String {
    let width = rows.iter().map(|(term, _)| term.len()).max().unwrap_or(0);
    table_of_width(indent, width, rows)
}

/// The lines `rows`, each a term and what is said of it, after `indent`,
/// with the terms in a column of `width` characters.
fn table_of_width(indent: &str, width: usize, rows: &[(String, String)]) -> String {
    let line = |(term, said): &(String, String)| {
        format!("{indent}{term:width$}  {said}").trim_end().to_string() + "\n"
    };
    rows.iter().map(line).collect()
}

/// The options that `components` and the user's port mapper add, then the
/// components, and then the projects of the user directory, as the sections
/// of `--help` that follow the usage. `components` are those in effect. `mapper` holds the option specifications of
/// the port mapper. A path under the home directory of the environment `env`
/// starts with `~`.
pub(crate) fn of_setup(
    components: &[Component],
    configuration: &Configuration,
    mapper: &[Spec],
    env: &BTreeMap<String, String>,
) -> String {
    let of_components = components
        .iter()
        .flat_map(|component| component.options.iter().map(|spec| (spec, component.name.as_str())));
    let of_mapper = mapper.iter().map(|spec| (spec, "port mapper"));
    let mut options = Vec::new();
    for (spec, owner) in of_components.chain(of_mapper) {
        let mut said = spec.help.clone().unwrap_or_default();
        if let Some(choices) = &spec.choices {
            said += &format!(" (values: {})", choices.join(", "));
        }
        if let Some(default) = &spec.default {
            said += &format!(" (default: {default})");
        }
        said += &format!(" [{owner}]");
        options.push((format!("--{} {}", spec.name, spec.value), said.trim_start().to_string()));
    }
    let mut help = String::new();
    if !options.is_empty() {
        help += "\nOptions that components add to up, which the instance saves, each with its\n\
                 component in brackets:\n";
        help += &table("  ", &options);
    }

    help += "\nComponents, each under the file that defines it:\n";
    if components.is_empty() {
        help += "  none are loaded\n";
    }
    // The components of each file, under one line for the file.
    let mut files: Vec<(String, Vec<(String, String)>)> = Vec::new();
    for component in components {
        let (file, replaces) = match &component.origin {
            Origin::File { kind, path, replaces } => {
                (format!("{}, {}:", kind.label(), layers::tilde_path(path, env)), replaces.as_slice())
            }
            Origin::Caller => ("built into berth:".to_string(), &[][..]),
        };
        let name = &component.name;
        let mut said = Vec::new();
        if component.on.is_some() {
            said.push("on or off as its own rule decides".to_string());
        } else if let Some(other) = &component.on_with {
            said.push(format!("on when {other} is on"));
        } else if !component.on_by_default {
            said.push(format!("off unless --with {name} turns it on"));
        }
        let replaced: Vec<String> = replaces
            .iter()
            .map(|replaced| match replaced {
                Replaced::Layer(kind) => format!("that of the {}", kind.label()),
                Replaced::Caller => "the one built into berth".to_string(),
            })
            .collect();
        if !replaced.is_empty() {
            said.push(format!("replaces {}", replaced.join(" and ")));
        }
        if files.last().is_none_or(|(last, _)| *last != file) {
            files.push((file, Vec::new()));
        }
        let rows = &mut files.last_mut().expect("a file was pushed").1;
        rows.push((name.clone(), said.join("; ")));
    }
    let width = components.iter().map(|component| component.name.len()).max().unwrap_or(0);
    for (file, rows) in files {
        help += &format!("  {file}\n");
        help += &table_of_width("    ", width, &rows);
    }

    if let Some(dir) = layers::projects_dir(env).filter(|_| !configuration.projects.is_empty()) {
        help += &format!("\nProjects in {}:\n", layers::tilde_path(&dir, env));
        let rows: Vec<(String, String)> = configuration
            .projects
            .iter()
            .map(|project| {
                let said = match &project.applies {
                    Applies::Yes => "applies to this worktree".to_string(),
                    Applies::No => "does not apply to this worktree".to_string(),
                    Applies::Broken(fault) => format!("is ignored: its config file is broken: {fault}"),
                };
                (project.name.clone(), said)
            })
            .collect();
        help += &table("  ", &rows);
    }
    help
}
