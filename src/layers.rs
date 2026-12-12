//! The configuration layers of a run: which layers apply to a worktree, and
//! how they combine into one configuration. From the least to the most
//! personal, the layers are the repository's, the user's, and those of the
//! user's projects that match the worktree.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use crate::Error;
use crate::component::Component;
use crate::files;
use crate::layer::{self, ConfigLayer, Kind, LayerId, Unloaded, Values, in_file};
use crate::lua::LuaFile;
use crate::mapper::UserMapper;
use crate::options::Spec;
use crate::projects::{self, Applies, Project};

/// The name of the repository's config file, at the root of the worktree.
const REPOSITORY_FILE: &str = "berth.toml";

/// The name of the user's config file, within the user directory.
const USER_FILE: &str = "config.toml";

/// What the layers that apply to a worktree gave, together.
#[derive(Default)]
pub(crate) struct Configuration {
    /// The components in effect: those of berth and of every listed file
    /// that loaded, without each that a more personal layer replaced. They
    /// are checked, except that an `after`, a `before`, or an `on_with` field
    /// can name no component when `error` is set.
    pub components: Vec<Component>,
    /// The layers that apply, from the least to the most personal.
    pub layers: Vec<LayerId>,
    /// Every project of the user directory, in the order of the names.
    pub projects: Vec<Project>,
    /// The default options of `up` of each layer that gives some, the least
    /// personal layer first.
    pub default_options: Vec<Defaults>,
    /// The options that the components that were replaced add, and that no
    /// component in effect adds.
    pub replaced_options: Vec<Spec>,
    /// The instance directory, as a path from the root of the worktree, when
    /// a layer gives one.
    pub instance_dir: Option<PathBuf>,
    /// The port mapper, when a layer names a file for it, and the file
    /// loaded and passed its check.
    pub mapper: Option<UserMapper>,
    /// The container program, when a layer names one.
    pub container_program: Option<String>,
    /// The values of the tables `values` of the layers, by key. The value of
    /// a key is that of the most personal layer that has the key.
    pub values: Values,
    /// The first failure, when a file of a layer is broken. Its message
    /// names the file.
    pub error: Option<Error>,
}

/// Where a component comes from.
pub(crate) enum Origin {
    /// The caller of berth's entry point gave the component's description.
    /// `--help` says that berth has such a component built in.
    Caller,
    /// A component file of a layer defines the component.
    File {
        kind: Kind,
        path: PathBuf,
        /// What defines each component that this one replaces, from the
        /// least personal.
        replaces: Vec<Replaced>,
    },
}

/// What defines a component that a component of a layer replaces.
pub(crate) enum Replaced {
    /// The caller of berth's entry point.
    Caller,
    /// The layer of this kind.
    Layer(Kind),
}

/// The default options of `up` that one config file lists.
pub(crate) struct Defaults {
    pub config_file: PathBuf,
    /// The command-line words. They are not parsed.
    pub words: Vec<String>,
}

/// The home directory that the environment `env` names, as `HOME` gives it.
pub(crate) fn home(env: &BTreeMap<String, String>) -> Option<&Path> {
    env.get("HOME").filter(|home| !home.is_empty()).map(Path::new)
}

/// Returns the user directory for the environment `env`: `berth` under
/// `XDG_CONFIG_HOME` when that holds an absolute path, else under `.config`
/// in `HOME`. Returns `None` when `env` gives neither.
fn user_dir(env: &BTreeMap<String, String>) -> Option<PathBuf> {
    let config_home = match env.get("XDG_CONFIG_HOME").map(Path::new) {
        Some(path) if path.is_absolute() => path.to_path_buf(),
        _ => home(env)?.join(".config"),
    };
    Some(config_home.join("berth"))
}

/// The global config file, which is the config file of the user directory,
/// for the environment `env`. `None` when `env` does not say where the user
/// directory is.
pub(crate) fn global_config_file(env: &BTreeMap<String, String>) -> Option<PathBuf> {
    Some(user_dir(env)?.join(USER_FILE))
}

/// The directory of the projects of the user directory, for the environment
/// `env`. `None` when `env` does not say where the user directory is.
pub(crate) fn projects_dir(env: &BTreeMap<String, String>) -> Option<PathBuf> {
    Some(user_dir(env)?.join(projects::PROJECTS_DIR))
}

/// `path` as a person reads it: with `~` in place of the home directory of
/// the environment `env`, when `path` is in that directory.
pub(crate) fn tilde_path(path: &Path, env: &BTreeMap<String, String>) -> String {
    // Every absolute path is in a home that is the root directory.
    let home = home(env).filter(|home| home.is_absolute() && home.parent().is_some());
    // A path that berth made canonical is in the canonical home.
    let homes = home.into_iter().flat_map(|home| [home.canonicalize().ok(), Some(home.to_path_buf())]);
    let mut within = homes.flatten().filter_map(|home| path.strip_prefix(home).ok().map(Path::to_path_buf));
    match within.next() {
        Some(rest) if rest.as_os_str().is_empty() => "~".to_string(),
        Some(rest) => format!("~/{}", rest.display()),
        None => path.display().to_string(),
    }
}

impl Configuration {
    /// One line for each project that is broken, and so applies to no
    /// worktree: the project, its config file as a person reads it in the
    /// environment `env`, and the fault.
    pub(crate) fn warnings(&self, env: &BTreeMap<String, String>) -> String {
        let lines = self.projects.iter().filter_map(|project| match &project.applies {
            Applies::Broken(fault) => Some(format!(
                "warning: the project {} is ignored: {}: {fault}\n",
                project.name,
                tilde_path(&project.config_file, env)
            )),
            _ => None,
        });
        lines.collect()
    }
}

/// The failure of `up` in the worktree at `root`, for the environment `env`,
/// when no layer that applies defines a component. Its message names the
/// places where configuration can go, and, when the user directory
/// `has_projects`, says where to see whether each applies.
pub(crate) fn nothing_configured(root: &Path, env: &BTreeMap<String, String>, has_projects: bool) -> Error {
    let repository = tilde_path(&root.join(REPOSITORY_FILE), env);
    let (user, project) = match user_dir(env) {
        Some(dir) => {
            let project = dir.join(projects::PROJECTS_DIR).join("NAME").join(projects::PROJECT_FILE);
            (tilde_path(&dir.join(USER_FILE), env), tilde_path(&project, env))
        }
        // Neither `XDG_CONFIG_HOME` nor `HOME` says where the directory is.
        None => (
            format!("{USER_FILE} of the user directory"),
            format!("{}/NAME/{} of the user directory", projects::PROJECTS_DIR, projects::PROJECT_FILE),
        ),
    };
    let hint = match has_projects {
        true => "\nberth --help lists your projects, and says whether each applies to this worktree.",
        false => "",
    };
    Error::new(format!(
        "nothing is configured for this repository: no configuration that applies to {} defines a \
         component. Configuration can go in any of three places:\n\
         \x20 {repository}, for everyone who uses the repository\n\
         \x20 {user}, for you in every repository\n\
         \x20 {project}, for you in the repositories that the project names{hint}",
        tilde_path(root, env)
    ))
}

/// The config files of the layers that apply to the worktree at `root`, for
/// the environment `env`, from the least to the most personal: the
/// repository's file, then the file of the user directory, and then the file
/// of each project of the user directory that matches `root`. A file that
/// does not exist gives no layer, and neither does a broken project. With
/// them, every project of the user directory.
fn select(root: Option<&Path>, env: &BTreeMap<String, String>) -> (Vec<Unloaded>, Vec<Project>) {
    let repository = root.map(|root| (root.join(REPOSITORY_FILE), Kind::Repository));
    let user_dir = user_dir(env);
    let user = user_dir.as_ref().map(|dir| (dir.join(USER_FILE), Kind::User));
    let shared = repository.into_iter().chain(user);
    let shared = shared.filter(|(file, _)| files::may_exist(file));
    let mut selected: Vec<Unloaded> = shared.map(|(file, kind)| layer::read(&file, kind)).collect();
    let mut all = Vec::new();
    for (project, unloaded) in user_dir.iter().flat_map(|dir| projects::select(dir, root, env)) {
        all.push(project);
        selected.extend(unloaded);
    }
    (selected, all)
}

/// Loads the layers that apply to the worktree at `root`, for the
/// environment `env`, and combines them over `built_in`, the components of
/// berth itself.
pub(crate) fn load(
    root: Option<&Path>,
    env: &BTreeMap<String, String>,
    built_in: Vec<Component>,
) -> Configuration {
    let (selected, projects) = select(root, env);
    let layers = selected.into_iter().map(|unloaded| unloaded.load(root, env)).collect();
    Configuration { projects, ..combine(built_in, layers, root, env) }
}

/// What defines each component of `built_in` and of each file of `layers`
/// that is not in `broken`: the component's name, and the index of its
/// layer, or `None` for berth itself.
fn defined<'a>(
    built_in: &'a [Component],
    layers: &'a [ConfigLayer],
    broken: &BTreeMap<(usize, usize), Error>,
) -> Vec<(&'a str, Option<usize>)> {
    let of_berth = built_in.iter().map(|component| (component.name.as_str(), None));
    let mut defined: Vec<(&str, Option<usize>)> = of_berth.collect();
    for (index, layer) in layers.iter().enumerate() {
        let files = layer.files.iter().enumerate().filter(|(file, _)| !broken.contains_key(&(index, *file)));
        let components = files.flat_map(|(_, file)| &file.components);
        defined.extend(components.map(|component| (component.name.as_str(), Some(index))));
    }
    defined
}

/// The first file of `layers`, from the most personal layer, of which a
/// component in effect adds an option that a component in effect of a more
/// personal layer, or of `built_in`, adds: the indexes of its layer and of
/// the file, and the failure. The files in `broken` do not count. Within
/// one layer, no two components add one option.
fn option_clash(
    built_in: &[Component],
    layers: &[ConfigLayer],
    broken: &BTreeMap<(usize, usize), Error>,
) -> Option<((usize, usize), Error)> {
    let defined = defined(built_in, layers, broken);
    let in_effect = |component: &&Component, of: Option<usize>| {
        !defined.iter().any(|(name, index)| *name == component.name && *index > of)
    };
    // The components in effect of berth, and then of the layers above the
    // one that the search is at.
    let mut above: Vec<&Component> = built_in.iter().filter(|component| in_effect(component, None)).collect();
    for (index, layer) in layers.iter().enumerate().rev() {
        let mut of_layer = Vec::new();
        for (file_index, file) in layer.files.iter().enumerate() {
            let at = (index, file_index);
            if broken.contains_key(&at) {
                continue;
            }
            for component in file.components.iter().filter(|component| in_effect(component, Some(index))) {
                if let Err(failure) = component.check_options_beside(above.iter().copied()) {
                    return Some((at, in_file(&file.path, failure)));
                }
                of_layer.push(component);
            }
        }
        above.extend(of_layer);
    }
    None
}

/// Combines `layers`, which are in order from the least to the most
/// personal, over `built_in`, the components of berth itself. The port
/// mapper file is loaded for the worktree at `root` and the environment
/// `env`.
///
/// The components of every layer are in effect together. A component
/// replaces each component of the same name of a less personal layer, and
/// each of `built_in`. The instance directory, the port mapper, and the
/// container program each come from the most personal layer that gives one.
/// So does the value of each key of the tables `values`.
///
/// A component file is broken when a component of it that is in effect adds
/// an option that a component in effect of a more personal layer, or of
/// `built_in`, adds. No component of a broken file is in effect, and none
/// replaces another.
///
/// A file with an `after`, a `before`, or an `on_with` field that names no
/// component in effect is an error too, and its components stay in effect.
fn combine(
    built_in: Vec<Component>,
    layers: Vec<ConfigLayer>,
    root: Option<&Path>,
    env: &BTreeMap<String, String>,
) -> Configuration {
    let mut configuration = Configuration::default();
    let error = &mut configuration.error;
    // The files that are broken, each by the indexes of its layer and of the
    // file. Without a file, another component can be in effect, so the
    // search starts over after each.
    let mut broken: BTreeMap<(usize, usize), Error> = BTreeMap::new();
    while let Some((file, failure)) = option_clash(&built_in, &layers, &broken) {
        broken.insert(file, failure);
    }
    let defined: Vec<(String, Option<usize>)> = defined(&built_in, &layers, &broken)
        .into_iter()
        .map(|(name, index)| (name.to_string(), index))
        .collect();
    // Whether a layer above `below` replaces the component `name`.
    let replaced = |name: &str, below: Option<usize>| {
        defined.iter().any(|(other, index)| other == name && *index > below)
    };
    let kinds: Vec<Kind> = layers.iter().map(|layer| layer.id.kind.clone()).collect();
    // What the component `name` of the layer `index` replaces.
    let replaces = |name: &str, index: usize| -> Vec<Replaced> {
        let below = defined.iter().filter(|(other, at)| other == name && *at < Some(index));
        let replaced = below.map(|(_, at)| match at {
            Some(at) => Replaced::Layer(kinds[*at].clone()),
            None => Replaced::Caller,
        });
        replaced.collect()
    };

    let (mut placed, mut dropped): (Vec<Component>, Vec<Component>) =
        built_in.into_iter().partition(|component| !replaced(&component.name, None));
    let mut mapper_file = None;
    for (index, layer) in layers.into_iter().enumerate() {
        configuration.layers.push(layer.id.clone());
        if let Some(failure) = layer.error {
            error.get_or_insert(failure);
        }
        for (file_index, file) in layer.files.into_iter().enumerate() {
            if let Some(failure) = broken.remove(&(index, file_index)) {
                error.get_or_insert(failure);
                continue;
            }
            let (components, replaced_here): (Vec<Component>, Vec<Component>) = file
                .components
                .into_iter()
                .partition(|component| !replaced(&component.name, Some(index)));
            dropped.extend(replaced_here);
            placed.extend(components.into_iter().map(|component| {
                let (kind, path) = (layer.id.kind.clone(), file.path.clone());
                let origin = Origin::File { kind, path, replaces: replaces(&component.name, index) };
                Component { origin, ..component }
            }));
        }
        if !layer.default_options.is_empty() {
            configuration
                .default_options
                .push(Defaults { config_file: layer.id.config_file, words: layer.default_options });
        }
        configuration.instance_dir = layer.instance_dir.or(configuration.instance_dir);
        configuration.container_program = layer.container_program.or(configuration.container_program);
        mapper_file = layer.port_mapper.map(|file| (file, layer.modules)).or(mapper_file);
        configuration.values.extend(layer.values);
    }

    // The file stays: the name can be that of a component of a broken file,
    // and `stop` and `down` need the file's stop hooks.
    let in_effect: Vec<&Component> = placed.iter().collect();
    if let Some((component, field, name)) = Component::unknown_component_name(&in_effect)
        && let Origin::File { path: file, .. } = &component.origin
    {
        let failure = Error::new(format!(
            "component {}: the field \"{field}\" names \"{name}\", and no component has that name",
            component.name
        ));
        error.get_or_insert(in_file(file, failure));
    }
    if let Some((file, modules)) = mapper_file {
        let mapper = UserMapper::load(LuaFile { path: &file, root, modules: &modules, env }).and_then(|mapper| {
            mapper.check_options(in_effect.iter().copied())?;
            Ok(mapper)
        });
        match mapper {
            Ok(mapper) => configuration.mapper = Some(mapper),
            Err(failure) => {
                error.get_or_insert(in_file(&file, failure));
            }
        }
    }
    for spec in dropped.into_iter().flat_map(|component| component.options) {
        let has = |specs: &[Spec]| specs.iter().any(|other| other.name == spec.name);
        if !in_effect.iter().any(|component| has(&component.options)) && !has(&configuration.replaced_options) {
            configuration.replaced_options.push(spec);
        }
    }
    configuration.components = placed;
    configuration
}
