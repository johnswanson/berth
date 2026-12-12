//! One configuration layer: a config file, and the component files that it
//! lists. The config file also gives the default options of `up`, says where
//! in a worktree the instance directory is, names the port mapper file and
//! the container program, and holds the free-form values that hooks read. Every file that it names is relative to the
//! directory that holds it.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use crate::component::{Component, Data};
use crate::lua::{self, LuaFile};
use crate::Error;

/// The name of the table of free-form values in a config file, and of the
/// field of the settings that holds the values of every layer, by key.
pub(crate) const VALUES: &str = "values";

/// Which of the layers a config file is.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Kind {
    /// The `berth.toml` of the worktree.
    Repository,
    /// The config file of the user directory.
    User,
    /// The config file of the project of the user directory with this name.
    Project(String),
}

impl Kind {
    /// The word for the kind, without the name of a project.
    pub fn name(&self) -> &'static str {
        match self {
            Kind::Repository => "repository",
            Kind::User => "user",
            Kind::Project(_) => "project",
        }
    }

    /// The layer as a person reads it: the word for the kind, and then the
    /// name of a project.
    pub fn label(&self) -> String {
        match self {
            Kind::Project(name) => format!("project {name}"),
            kind => kind.name().to_string(),
        }
    }
}

/// Which layer a layer is: its kind, and its config file.
#[derive(Clone)]
pub(crate) struct LayerId {
    pub kind: Kind,
    pub config_file: PathBuf,
}

/// What one layer gave.
pub(crate) struct ConfigLayer {
    pub id: LayerId,
    /// The listed component files that loaded, in the order of the list.
    pub files: Vec<ComponentFile>,
    /// The default options of `up`, as the command-line words that the
    /// config file lists. They are not parsed.
    pub default_options: Vec<String>,
    /// The instance directory, as a path from the root of the worktree, when
    /// the config file gives one.
    pub instance_dir: Option<PathBuf>,
    /// The port mapper file, when the config file names one. It is not
    /// loaded.
    pub port_mapper: Option<PathBuf>,
    /// The directory of the config file, in which `require` finds the
    /// modules of the layer's Lua files.
    pub modules: PathBuf,
    /// The container program, when the config file names one.
    pub container_program: Option<String>,
    /// The values of the table `values` of the config file, by key.
    pub values: Values,
    /// The first failure, when the config file or a listed file is broken.
    /// Its message names the file. What a config file with a fault gives
    /// still counts, without the field that has the fault.
    pub error: Option<Error>,
}

/// Free-form values, by key. berth does not check them.
pub(crate) type Values = serde_json::Map<String, Data>;

/// The components that one component file defined.
pub(crate) struct ComponentFile {
    pub path: PathBuf,
    pub components: Vec<Component>,
}

/// A config file that was read, before the files that it names are loaded.
pub(crate) struct Unloaded {
    pub id: LayerId,
    /// The file's record, or the failure to read the file at all. The
    /// message of the failure does not name the file.
    pub config: Result<Config, Error>,
}

/// The config file's record. Every field is optional.
#[derive(Default)]
pub(crate) struct Config {
    /// The component files to load, as paths from the config file's directory.
    components: Vec<String>,
    /// The default options of `up`, one command-line word each.
    default_options: Vec<String>,
    /// The instance directory, as a path from the root of the worktree.
    instance_dir: Option<PathBuf>,
    /// The port mapper file, as a path from the config file's directory.
    port_mapper: Option<String>,
    /// The container program.
    container_program: Option<String>,
    /// The free-form values.
    values: Values,
    /// The URLs of the git remotes of the repositories that a project
    /// applies to.
    pub remotes: Vec<String>,
    /// The path patterns of the worktree roots that a project applies to.
    pub paths: Vec<String>,
    /// The first fault of a field other than `remotes` and `paths`. The
    /// message does not name the file.
    pub fault: Option<Error>,
    /// The first fault of the field `remotes` or `paths`: with it, the
    /// record does not say which worktrees a project applies to.
    pub match_fault: Option<Error>,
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

/// `value` as plain data. A date or a time becomes its text. Returns `None`
/// when `value` holds a number that is infinite or not a number, which plain
/// data cannot hold.
fn plain(value: toml::Value) -> Option<Data> {
    Some(match value {
        toml::Value::String(text) => Data::String(text),
        toml::Value::Integer(number) => Data::from(number),
        toml::Value::Float(number) => Data::Number(serde_json::Number::from_f64(number)?),
        toml::Value::Boolean(flag) => Data::Bool(flag),
        toml::Value::Datetime(datetime) => Data::String(datetime.to_string()),
        toml::Value::Array(items) => Data::Array(items.into_iter().map(plain).collect::<Option<_>>()?),
        toml::Value::Table(table) => Data::Object(plain_table(table)?),
    })
}

/// The entries of `table` as plain data, as [`plain`] gives each value.
fn plain_table(table: toml::Table) -> Option<Values> {
    table.into_iter().map(|(key, value)| Some((key, plain(value)?))).collect()
}

/// Reads the config file at `path`, which is that of a project when
/// `project` is true. A file that does not exist is an empty record. Fails
/// when the file cannot be read or is not TOML. A field with a fault is left
/// out of the record, which then holds the fault, so that the other fields
/// still count.
fn read_config(path: &Path, project: bool) -> Result<Config, Error> {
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
        let read = match field.as_str() {
            "components" => texts(&value).map(|files| config.components = files).ok_or_else(|| {
                Error::new("the field \"components\" must be a list of file names")
            }),
            "default_options" => {
                texts(&value).map(|words| config.default_options = words).ok_or_else(|| {
                    Error::new(
                        "the field \"default_options\" must be a list of command-line \
                         arguments, one text for each word",
                    )
                })
            }
            "instance_dir" => {
                path_within(&value).map(|dir| config.instance_dir = Some(dir)).ok_or_else(|| {
                    let given = match value.as_str() {
                        Some(text) => format!("{text:?}"),
                        None => "not text".to_string(),
                    };
                    Error::new(format!(
                        "the field \"instance_dir\" must be a path within the worktree, \
                         relative to the worktree's root, and it is {given}"
                    ))
                })
            }
            "port_mapper" => {
                let file = value.as_str().map(str::to_string);
                file.map(|file| config.port_mapper = Some(file)).ok_or_else(|| {
                    Error::new("the field \"port_mapper\" must be the name of one file")
                })
            }
            "container_program" => {
                let program = value.as_str().filter(|program| !program.is_empty());
                let program = program.map(str::to_string);
                program.map(|program| config.container_program = Some(program)).ok_or_else(|| {
                    Error::new(
                        "the field \"container_program\" must be the program that runs \
                         containers, such as \"podman\"",
                    )
                })
            }
            VALUES => {
                let values = match value {
                    toml::Value::Table(table) => plain_table(table).ok_or_else(|| {
                        Error::new(
                            "the table \"values\" holds a number that is infinite or not a number, \
                             which berth cannot save",
                        )
                    }),
                    _ => Err(Error::new("the field \"values\" must be a table")),
                };
                values.map(|values| config.values = values)
            }
            "remotes" | "paths" if project => {
                let read = match field.as_str() {
                    "remotes" => texts(&value).map(|urls| config.remotes = urls).ok_or_else(|| {
                        Error::new("the field \"remotes\" must be a list of URLs of git remotes")
                    }),
                    _ => texts(&value).map(|patterns| config.paths = patterns).ok_or_else(|| {
                        Error::new("the field \"paths\" must be a list of path patterns")
                    }),
                };
                if let Err(fault) = read {
                    config.match_fault.get_or_insert(fault);
                }
                Ok(())
            }
            _ => {
                let fields = match project {
                    true => "components, container_program, default_options, instance_dir, paths, \
                             port_mapper, remotes, values",
                    false => {
                        "components, container_program, default_options, instance_dir, port_mapper, values"
                    }
                };
                Err(Error::new(format!("unknown field \"{field}\" (the fields are: {fields})")))
            }
        };
        if let Err(fault) = read {
            config.fault.get_or_insert(fault);
        }
    }
    Ok(config)
}

/// Reads the config file `config_file` of the layer `kind`. A config file
/// that does not exist gives an empty record.
pub(crate) fn read(config_file: &Path, kind: Kind) -> Unloaded {
    let config = read_config(config_file, matches!(kind, Kind::Project(_)));
    Unloaded { id: LayerId { kind, config_file: config_file.to_path_buf() }, config }
}

impl Unloaded {
    /// Loads the layer of the config file for the worktree at `root`, which
    /// is `None` when the command runs in no worktree, and for the
    /// environment `env`: the file's record, and the component files that it
    /// lists.
    ///
    /// A component file is broken when it does not load, when one of its
    /// descriptions fails the check of the contract, or when one of its
    /// components has the name of an earlier component of the layer or adds
    /// an option that an earlier component of the layer adds. No component of
    /// a broken file is returned.
    pub(crate) fn load(self, root: Option<&Path>, env: &BTreeMap<String, String>) -> ConfigLayer {
        let config_file = &self.id.config_file;
        let mut config = self.config.unwrap_or_else(|failure| {
            Config { fault: Some(failure), ..Config::default() }
        });
        let mut error = config.fault.take().map(|fault| in_file(config_file, fault));
        let dir = config_file.parent().unwrap_or(Path::new(""));
        let mut files: Vec<ComponentFile> = Vec::new();
        for name in &config.components {
            let path = dir.join(name);
            match load_file(LuaFile { path: &path, root, modules: dir, env }, &files) {
                Ok(file) => files.push(file),
                Err(failure) => {
                    error.get_or_insert(in_file(&path, failure));
                }
            }
        }
        ConfigLayer {
            port_mapper: config.port_mapper.map(|name| dir.join(name)),
            modules: dir.to_path_buf(),
            id: self.id,
            files,
            default_options: config.default_options,
            instance_dir: config.instance_dir,
            container_program: config.container_program,
            values: config.values,
            error,
        }
    }
}

/// Adds the name of the file to the message of `error`.
pub(crate) fn in_file(file: &Path, error: Error) -> Error {
    Error::new(format!("{}: {error}", file.display()))
}

/// Loads the component file `file`, and checks its descriptions beside the
/// components of `loaded`, the earlier files of the layer.
fn load_file(file: LuaFile, loaded: &[ComponentFile]) -> Result<ComponentFile, Error> {
    let mut components: Vec<Component> = Vec::new();
    for description in &lua::load(file)? {
        let same_name = |name: &str| {
            let has = |other: &&ComponentFile| other.components.iter().any(|earlier| earlier.name == name);
            let owner = match loaded.iter().find(has) {
                Some(other) => format!("a component of {}", other.path.display()),
                None => "another component of this file".to_string(),
            };
            Error::new(format!("the component \"{name}\" has the same name as {owner}"))
        };
        let earlier = loaded.iter().flat_map(|other| &other.components).chain(&components);
        components.push(Component::check_beside(description, earlier, same_name)?);
    }
    Ok(ComponentFile { path: file.path.to_path_buf(), components })
}
