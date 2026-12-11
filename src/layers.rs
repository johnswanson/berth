//! The configuration layers of a run: which layers apply to a worktree, and
//! how they combine into one configuration. From the least to the most
//! personal, the layers are the repository's, the user's, and those of the
//! user's projects that match the worktree.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use crate::Error;
use crate::component::Component;
use crate::layer::{self, ConfigLayer, Unloaded, in_file};
use crate::mapper::UserMapper;
use crate::projects;

/// The name of the repository's config file, at the root of the worktree.
const REPOSITORY_FILE: &str = "berth.toml";

/// The name of the user's config file, within the user directory.
const USER_FILE: &str = "config.toml";

/// What the layers that apply to a worktree gave, together.
#[derive(Default)]
pub(crate) struct Configuration {
    /// The components in effect: those of berth and of every listed file
    /// that loaded, without each that a more personal layer replaced. They
    /// are checked, except that an `after` or a `before` field can name no
    /// component when `error` is set.
    pub components: Vec<Component>,
    /// The default options of `up` of each layer that gives some, the least
    /// personal layer first.
    pub default_options: Vec<Defaults>,
    /// The instance directory, as a path from the root of the worktree, when
    /// a layer gives one.
    pub instance_dir: Option<PathBuf>,
    /// The port mapper, when a layer names a file for it, and the file
    /// loaded and passed its check.
    pub mapper: Option<UserMapper>,
    /// The container program, when a layer names one.
    pub container_program: Option<String>,
    /// The first failure, when a file of a layer is broken. Its message
    /// names the file.
    pub error: Option<Error>,
}

/// The default options of `up` that one config file lists.
pub(crate) struct Defaults {
    pub config_file: PathBuf,
    /// The command-line words. They are not parsed.
    pub words: Vec<String>,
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

/// The config files of the layers that apply to the worktree at `root`, for
/// the environment `env`, from the least to the most personal: the
/// repository's file, then the file of the user directory, and then the file
/// of each project of the user directory that matches `root`. A file that
/// does not exist gives no layer.
fn select(root: Option<&Path>, env: &BTreeMap<String, String>) -> Vec<Unloaded> {
    let repository = root.map(|root| root.join(REPOSITORY_FILE));
    let user_dir = user_dir(env);
    let user = user_dir.as_ref().map(|dir| dir.join(USER_FILE));
    let may_exist = |file: &PathBuf| !matches!(file.try_exists(), Ok(false));
    let shared = repository.into_iter().chain(user).filter(may_exist);
    let mut selected: Vec<Unloaded> = shared.map(|file| layer::read(&file, false)).collect();
    if let Some(dir) = user_dir {
        selected.extend(projects::select(&dir, root, env));
    }
    selected
}

/// Loads the layers that apply to the worktree at `root`, for the
/// environment `env`, and combines them over `built_in`, the components of
/// berth itself.
pub(crate) fn load(
    root: Option<&Path>,
    env: &BTreeMap<String, String>,
    built_in: Vec<Component>,
) -> Configuration {
    let layers = select(root, env).into_iter().map(Unloaded::load).collect();
    combine(built_in, layers)
}

/// Combines `layers`, which are in order from the least to the most
/// personal, over `built_in`, the components of berth itself.
///
/// The components of every layer are in effect together. A component
/// replaces each component of the same name of a less personal layer, and
/// each of `built_in`. The instance directory, the port mapper, and the
/// container program each come from the most personal layer that gives one.
///
/// A component file is broken when a component of it that is in effect adds
/// an option that an earlier component in effect adds. No component of a
/// broken file is in effect.
///
/// A file with an `after` or a `before` field that names no component in
/// effect is an error too, and its components stay in effect.
fn combine(built_in: Vec<Component>, layers: Vec<ConfigLayer>) -> Configuration {
    let mut configuration = Configuration::default();
    let error = &mut configuration.error;
    // The name of a component, and the index of the layer that defines it.
    let defined: Vec<(String, usize)> = layers
        .iter()
        .enumerate()
        .flat_map(|(index, layer)| {
            let components = layer.files.iter().flat_map(|file| &file.components);
            components.map(move |component| (component.name.clone(), index))
        })
        .collect();
    // Whether a layer above `below` replaces the component `name`.
    let replaced = |name: &str, below: Option<usize>| {
        defined.iter().any(|(other, index)| other == name && Some(*index) > below)
    };

    // Each component in effect, with the file that defines it.
    let mut placed: Vec<(Option<PathBuf>, Component)> = built_in
        .into_iter()
        .filter(|component| !replaced(&component.name, None))
        .map(|component| (None, component))
        .collect();
    let mut mapper_file = None;
    for (index, layer) in layers.into_iter().enumerate() {
        if let Some(failure) = layer.error {
            error.get_or_insert(failure);
        }
        for file in layer.files {
            let components: Vec<Component> = file
                .components
                .into_iter()
                .filter(|component| !replaced(&component.name, Some(index)))
                .collect();
            let earlier = || placed.iter().map(|(_, component)| component);
            match components.iter().try_for_each(|component| component.check_options_beside(earlier())) {
                Ok(()) => placed
                    .extend(components.into_iter().map(|component| (Some(file.path.clone()), component))),
                Err(failure) => {
                    error.get_or_insert(in_file(&file.path, failure));
                }
            }
        }
        if !layer.default_options.is_empty() {
            configuration
                .default_options
                .push(Defaults { config_file: layer.config_file, words: layer.default_options });
        }
        configuration.instance_dir = layer.instance_dir.or(configuration.instance_dir);
        configuration.container_program = layer.container_program.or(configuration.container_program);
        mapper_file = layer.port_mapper.or(mapper_file);
    }

    // The file stays: the name can be that of a component of a broken file,
    // and `stop` and `down` need the file's stop hooks.
    let in_effect: Vec<&Component> = placed.iter().map(|(_, component)| component).collect();
    if let Some((component, field, name)) = Component::unknown_order_name(&in_effect)
        && let Some((Some(file), _)) = placed.iter().find(|(_, other)| std::ptr::eq(other, component))
    {
        let failure = Error::new(format!(
            "component {}: the field \"{field}\" names \"{name}\", and no component has that name",
            component.name
        ));
        error.get_or_insert(in_file(file, failure));
    }
    if let Some(file) = mapper_file {
        let mapper = UserMapper::load(&file).and_then(|mapper| {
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
    configuration.components = placed.into_iter().map(|(_, component)| component).collect();
    configuration
}
