//! The user directory: `berth` under the user's configuration home. Its
//! config file lists the component files to load and the default options of
//! `up`, says where in a worktree the instance directory is, and names the
//! port mapper file.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use crate::component::{Component, Description};
use crate::mapper::UserMapper;
use crate::{Error, lua};

/// The name of the config file within the user directory.
const CONFIG_FILE: &str = "config.toml";

/// What the user directory gave.
pub(crate) struct UserDirectory {
    /// The components of every listed file that loaded, checked, except
    /// that an `after` or a `before` field can name no component when
    /// `error` is set.
    pub components: Vec<Description>,
    /// The default options of `up`, as the command-line words that the
    /// config file lists. They are not parsed.
    pub default_options: Vec<String>,
    /// The instance directory, as a path from the root of the worktree, when
    /// the config file gives one.
    pub instance_dir: Option<PathBuf>,
    /// The port mapper of the file that the config file names, when that
    /// file loaded and passed its check.
    pub mapper: Option<UserMapper>,
    /// The container program, when the config file names one.
    pub container_program: Option<String>,
    /// The config file, when there is a user directory.
    pub config_file: Option<PathBuf>,
    /// The first failure, when the config file or a listed file is broken.
    /// Its message names the file.
    pub error: Option<Error>,
}

/// Returns the user directory for the environment `env`: `berth` under
/// `XDG_CONFIG_HOME` when that holds an absolute path, else under `.config`
/// in `HOME`. Returns `None` when `env` gives neither.
fn user_dir(env: &BTreeMap<String, String>) -> Option<PathBuf> {
    let config_home = match env.get("XDG_CONFIG_HOME").map(Path::new) {
        Some(path) if path.is_absolute() => path.to_path_buf(),
        _ => Path::new(env.get("HOME").filter(|home| !home.is_empty())?).join(".config"),
    };
    Some(config_home.join("berth"))
}

/// The config file's record. Every field is optional.
#[derive(Default)]
struct Config {
    /// The component files to load, as paths from the user directory.
    components: Vec<String>,
    /// The default options of `up`, one command-line word each.
    default_options: Vec<String>,
    /// The instance directory, as a path from the root of the worktree.
    instance_dir: Option<PathBuf>,
    /// The port mapper file, as a path from the user directory.
    port_mapper: Option<String>,
    /// The container program.
    container_program: Option<String>,
}

/// Reads `value` as a list of texts.
fn texts(value: &toml::Value) -> Option<Vec<String>> {
    value.as_array()?.iter().map(|item| item.as_str().map(str::to_string)).collect()
}

/// Reads `value` as a path that stays within the directory that it is
/// relative to, and names another directory than that one.
fn path_within(value: &toml::Value) -> Option<PathBuf> {
    use std::path::Component::{CurDir, Normal};

    let mut path = PathBuf::new();
    for component in Path::new(value.as_str()?).components() {
        match component {
            Normal(name) => path.push(name),
            CurDir => {}
            _ => return None,
        }
    }
    (!path.as_os_str().is_empty()).then_some(path)
}

/// Reads the config file at `path`. A file that does not exist is an empty
/// record.
fn read_config(path: &Path) -> Result<Config, Error> {
    let text = match std::fs::read_to_string(path) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Config::default()),
        Err(e) => return Err(Error::new(e.to_string())),
    };
    let table: toml::Table = text.parse().map_err(|e: toml::de::Error| {
        Error::new(e.to_string().trim_end().to_string())
    })?;
    let mut config = Config::default();
    for (field, value) in table {
        match field.as_str() {
            "components" => {
                config.components = texts(&value).ok_or_else(|| {
                    Error::new("the field \"components\" must be a list of file names")
                })?;
            }
            "default_options" => {
                config.default_options = texts(&value).ok_or_else(|| {
                    Error::new(
                        "the field \"default_options\" must be a list of command-line \
                         arguments, one text for each word",
                    )
                })?;
            }
            "instance_dir" => {
                config.instance_dir = Some(path_within(&value).ok_or_else(|| {
                    let given = match value.as_str() {
                        Some(text) => format!("{text:?}"),
                        None => "not text".to_string(),
                    };
                    Error::new(format!(
                        "the field \"instance_dir\" must be a path within the worktree, \
                         relative to the worktree's root, and it is {given}"
                    ))
                })?);
            }
            "port_mapper" => {
                config.port_mapper = Some(value.as_str().map(str::to_string).ok_or_else(|| {
                    Error::new("the field \"port_mapper\" must be the name of one file")
                })?);
            }
            "container_program" => {
                let program = value.as_str().filter(|program| !program.is_empty());
                config.container_program = Some(program.map(str::to_string).ok_or_else(|| {
                    Error::new(
                        "the field \"container_program\" must be the program that runs \
                         containers, such as \"podman\"",
                    )
                })?);
            }
            _ => {
                return Err(Error::new(format!(
                    "unknown field \"{field}\" (the fields are: components, \
                     container_program, default_options, instance_dir, port_mapper)"
                )));
            }
        }
    }
    Ok(config)
}

/// The components that one file defined.
struct Loaded {
    file: PathBuf,
    descriptions: Vec<Description>,
    components: Vec<Component>,
}

/// Loads the component files that the config file of the user directory
/// lists. `existing` holds the components that the caller already has: a
/// file's component must not have the name of one of them.
///
/// A file is broken when it does not load, when one of its descriptions fails
/// the check of the contract, or when one of its components has the name of
/// an earlier component or adds an option that an earlier component adds.
/// No component of a broken file is returned.
///
/// A file with an `after` or a `before` field that names no component is an
/// error too, and its components are returned all the same.
pub(crate) fn load(env: &BTreeMap<String, String>, existing: &[Description]) -> UserDirectory {
    let mut directory = UserDirectory {
        components: Vec::new(),
        default_options: Vec::new(),
        instance_dir: None,
        mapper: None,
        container_program: None,
        config_file: None,
        error: None,
    };
    let Some(dir) = user_dir(env) else {
        return directory;
    };
    let config_file = dir.join(CONFIG_FILE);
    let config = read_config(&config_file).unwrap_or_else(|error| {
        directory.error = Some(in_file(&config_file, error));
        Config::default()
    });
    directory.default_options = config.default_options;
    directory.instance_dir = config.instance_dir;
    directory.container_program = config.container_program;
    directory.config_file = Some(config_file);

    let given: Vec<Component> = existing
        .iter()
        .filter_map(|description| Component::check(description).ok())
        .collect();
    let mut loaded: Vec<Loaded> = Vec::new();
    for name in &config.components {
        let file = dir.join(name);
        match load_file(&file, &given, &loaded) {
            Ok(file) => loaded.push(file),
            Err(error) => {
                directory.error.get_or_insert(in_file(&file, error));
            }
        }
    }
    // The file stays: the name can be that of a component of a broken file,
    // and `stop` and `down` need the file's stop hooks.
    if let Some((index, error)) = unknown_name(&given, &loaded) {
        directory.error.get_or_insert(in_file(&loaded[index].file, error));
    }
    if let Some(name) = &config.port_mapper {
        let file = dir.join(name);
        let components = || given.iter().chain(loaded.iter().flat_map(|file| &file.components));
        let mapper = UserMapper::load(&file).and_then(|mapper| {
            mapper.check_options(components())?;
            Ok(mapper)
        });
        match mapper {
            Ok(mapper) => directory.mapper = Some(mapper),
            Err(error) => {
                directory.error.get_or_insert(in_file(&file, error));
            }
        }
    }
    directory.components = loaded.into_iter().flat_map(|file| file.descriptions).collect();
    directory
}

/// Adds the name of the file to the message of `error`.
pub(crate) fn in_file(file: &Path, error: Error) -> Error {
    Error::new(format!("{}: {error}", file.display()))
}

/// Loads one component file and checks its descriptions.
fn load_file(file: &Path, existing: &[Component], loaded: &[Loaded]) -> Result<Loaded, Error> {
    let descriptions = lua::load(file)?;
    let mut components: Vec<Component> = Vec::new();
    for description in &descriptions {
        let component = Component::check(description)?;
        let name = &component.name;
        let owner = if existing.iter().any(|earlier| &earlier.name == name) {
            Some("a component that berth already has".to_string())
        } else if components.iter().any(|earlier| &earlier.name == name) {
            Some("another component of this file".to_string())
        } else {
            loaded
                .iter()
                .find(|other| other.components.iter().any(|earlier| &earlier.name == name))
                .map(|other| format!("a component of {}", other.file.display()))
        };
        if let Some(owner) = owner {
            return Err(Error::new(format!(
                "the component \"{name}\" has the same name as {owner}"
            )));
        }
        let earlier = existing
            .iter()
            .chain(loaded.iter().flat_map(|other| &other.components))
            .chain(&components);
        component.check_options_against(earlier)?;
        components.push(component);
    }
    Ok(Loaded { file: file.to_path_buf(), descriptions, components })
}

/// Finds the first file with an `after` or a `before` field that names no
/// component. Returns the file's index in `loaded` and the error.
fn unknown_name(existing: &[Component], loaded: &[Loaded]) -> Option<(usize, Error)> {
    let known = |name: &String| {
        existing.iter().any(|other| &other.name == name)
            || loaded.iter().any(|file| file.components.iter().any(|other| &other.name == name))
    };
    for (index, file) in loaded.iter().enumerate() {
        for component in &file.components {
            for (field, names) in [("after", &component.after), ("before", &component.before)] {
                if let Some(name) = names.iter().find(|name| !known(name)) {
                    let error = Error::new(format!(
                        "component {}: the field \"{field}\" names \"{name}\", and no component \
                         has that name",
                        component.name
                    ));
                    return Some((index, error));
                }
            }
        }
    }
    None
}
