//! The engine: parses a command line and carries the command out.

use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, BTreeSet};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde_json::json;

use crate::cli::{Options, Subcommand, USAGE, parse, parse_defaults};
use crate::component::{Component, Data, Description, Hook, RunState, no_such_component};
use crate::container::{self, Runner};
use crate::containment::{Containment, MemoryCoverage, Start};
use crate::environment::{ENV, ENV_REMOVE, Environment, SECRET_ENV};
use crate::layer::{LayerId, VALUES, in_file};
use crate::layers::{self, Configuration};
use crate::mapper::UserMapper;
use crate::options::{OptionSet, Spec, check_choices, declared_defaults};
use crate::order::{OnCycle, order};
use crate::ports::{self, Declared, DefaultMapper, Mapper, Ports, Question, View};
use crate::ready::{Awaited, Clock, SystemClock, wait_until_ready};
use crate::record::{self, Record};
use crate::state::{self, State};
use crate::worktree::{INSTANCE_DIR, ignore_instance_dir, repository_git_dir};
use crate::{Error, cli, help, identity_for_root, memory};

mod containers;
mod down;
mod list;
mod logs;
mod status;

use logs::{DEFAULT_TAIL, LogOptions};

/// How long `stop` waits between asking a process to exit and killing it.
const STOP_GRACE: Duration = Duration::from_secs(10);

/// How long a component may take to become ready, unless `--timeout` says.
const DEFAULT_TIMEOUT: Duration = Duration::from_secs(300);

/// The field of the saved selection that holds the names of the components
/// that were on.
const ON: &str = "on";

/// One run of berth.
pub struct Invocation<'a> {
    /// The command-line arguments, without the program's name.
    pub args: &'a [String],
    /// The root of the worktree that contains the current directory, or
    /// `None` when the current directory is in no worktree. A leading
    /// `--worktree PATH` in `args` takes its place.
    pub root: Option<&'a Path>,
    /// The descriptions of the components of the instance. Each is checked
    /// before the command does anything. The components of the
    /// repository's `berth.toml` and of the user directory are added to
    /// them, and replace those of them that have the same name. `up` fails
    /// when each component in effect is one of berth itself, which
    /// [`Description::built_in`] marks.
    pub components: &'a [Description],
    /// The caller's environment, which the instance's processes inherit. It
    /// also says where the user directory is: `berth` under
    /// `XDG_CONFIG_HOME` when that holds an absolute path, else under
    /// `.config` in `HOME`. With neither variable there is no user directory.
    /// `up` runs git with this environment, to ask whether the repository
    /// ignores the instance directory.
    pub env: &'a BTreeMap<String, String>,
    pub containment: &'a dyn Containment,
    /// Receives everything that the command prints.
    pub out: &'a mut dyn Write,
    /// The other parts of the machine that the command uses.
    pub machine: Machine<'a>,
}

/// The parts of the machine that a command uses beside containment. Each is
/// the machine's own when absent, and a test gives another in its place.
#[derive(Clone, Copy, Default)]
pub struct Machine<'a> {
    /// Measures and spends the time of a readiness wait, and says which day
    /// it is.
    pub clock: Option<&'a dyn Clock>,
    /// Says whether a port is free: whether nothing listens on it.
    pub port_is_free: Option<&'a dyn Fn(u16) -> bool>,
    /// Runs each command of the container program. The command names the
    /// program: `docker`, unless the config file's `container_program` names
    /// another.
    pub containers: Option<&'a dyn Runner>,
}

/// The failure of a command whose root `root` is not a directory.
fn not_a_directory(root: &Path) -> Error {
    Error::new(format!("{} is not a directory", root.display()))
}

/// The canonical path of the worktree's root `root`. A root that does not
/// exist has a path too, because some commands act on the instance of a
/// deleted root: the canonical path of the nearest directory above it that
/// exists, and then the rest of `root` as given. Fails when `root` exists and
/// is not a directory.
fn canonical_root(root: &Path) -> Result<PathBuf, Error> {
    let not_a_directory = || not_a_directory(root);
    match root.canonicalize() {
        Ok(canonical) if canonical.is_dir() => Ok(canonical),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            let absolute = std::path::absolute(root).map_err(|_| not_a_directory())?;
            let existing = absolute.ancestors().find_map(|above| {
                let canonical = above.canonicalize().ok()?;
                Some(canonical.join(absolute.strip_prefix(above).ok()?))
            });
            existing.ok_or_else(not_a_directory)
        }
        _ => Err(not_a_directory()),
    }
}

/// Runs one berth command. Never reads standard input. On failure, returns
/// one error whose message is written for the person who ran the command.
pub fn run(invocation: Invocation) -> Result<(), Error> {
    let (system_clock, system_containers) =
        (SystemClock::new(), container::System { env: invocation.env });
    let clock = invocation.machine.clock.unwrap_or(&system_clock);
    let port_is_free = invocation.machine.port_is_free.unwrap_or(&ports::nothing_listens);
    let containers = invocation.machine.containers.unwrap_or(&system_containers);
    // The layers depend on the root, and the parser needs the options that
    // their components add. So the root is resolved here, before the command
    // is known, as for a command that acts on a deleted root.
    let leading = cli::leading_options(invocation.args);
    // `--id` names a root through the record, and from there the command
    // acts as with `--worktree` for that root.
    let given_root = match (leading.id, leading.worktree) {
        (Some(_), Some(_)) => Err(Error::new(
            "--id and --worktree both name an instance: give one of them (see berth --help)",
        )),
        (Some(identity), None) => record::of_identity(&identity, invocation.env).map(|record| Some(record.root)),
        (None, worktree) => Ok(worktree.or_else(|| invocation.root.map(Path::to_path_buf))),
    };
    // The failure waits until the command is known, because `--help` needs
    // no instance.
    let (given_root, given_root_error) = match given_root {
        Ok(given) => (given, None),
        Err(error) => (None, Some(error)),
    };
    let root = given_root.as_deref().map(canonical_root);
    let root_of_layers = root.as_ref().and_then(|root| root.as_deref().ok());
    let mut config = Configuration::default();
    let checked = Component::check_all(invocation.components).and_then(|built_in| {
        config = layers::load(root_of_layers, invocation.env, built_in);
        let components = std::mem::take(&mut config.components);
        // With a broken file, a name can be that of a component of the
        // file. The order and the selection ignore such a name.
        if config.error.is_none() {
            Component::check_component_names(&components)?;
        }
        Ok(components)
    });
    let mapper = config.mapper.take();
    let specs: Vec<&Spec> = match &checked {
        Ok(components) => specs_of(components, mapper.as_ref()),
        Err(_) => Vec::new(),
    };
    let (subcommand, options) = match parse(invocation.args, &specs) {
        Ok(parsed) => parsed,
        // A description that failed its check, or a file that did not load,
        // may be why an option is unknown.
        Err(error) => return Err(given_root_error.or(checked.err()).or(config.error).unwrap_or(error)),
    };
    if let Some(error) = given_root_error
        && subcommand != Subcommand::Help
    {
        return Err(error);
    }
    // `list` reads the record and no configuration, so a broken file of a
    // layer does not make it fail.
    if subcommand == Subcommand::List {
        let which = if options.all { list::Which::All } else { list::Which::OfRepositoryOf(root.transpose()?) };
        return list::list(which, options.json, invocation.env, invocation.containment, invocation.out);
    }
    // Each list is checked alone, so that an error names its file. An option
    // of a component that was replaced is read, so that its value is not
    // taken for a word of its own, and then left out. A later layer's value
    // for an option wins.
    let mut defaults = Defaults::default();
    let components_or_none = checked.as_deref().unwrap_or_default();
    // The port mapper can add an option that a replaced component added.
    let replaced = config.replaced_options.iter().filter(|spec| !specs.iter().any(|other| other.name == spec.name));
    let replaced: Vec<&Spec> = replaced.collect();
    let with_replaced: Vec<&Spec> = specs.iter().chain(&replaced).copied().collect();
    for given in &config.default_options {
        match parse_defaults(&given.words, &with_replaced, components_or_none) {
            Ok(mut options) => {
                let skipped = replaced.iter().filter_map(|spec| {
                    let value = options.values.remove(&spec.name)?;
                    Some((spec.name.clone(), value))
                });
                let skipped = skipped.collect();
                defaults.merged = defaults.merged.under(&options);
                let file = layers::tilde_path(&given.config_file, invocation.env);
                defaults.sources.push(DefaultSource { file, options, skipped });
            }
            Err(error) => {
                let error = Error::new(format!("the field \"default_options\": {error}"));
                config.error.get_or_insert(in_file(&given.config_file, error));
            }
        }
    }
    if let Subcommand::Help = subcommand {
        print(invocation.out, USAGE)?;
        let of_mapper = mapper.as_ref().map(|mapper| mapper.options.as_slice());
        let setup = help::of_setup(&checked?, &config, of_mapper.unwrap_or_default(), invocation.env);
        print(invocation.out, &setup)?;
        return config.error.map_or(Ok(()), Err);
    }
    let Some(root) = root else {
        return Err(Error::new(
            "the current directory is not in a git worktree: \
             run berth in one, or name one with --worktree PATH",
        ));
    };
    let root = root?;
    if !subcommand.acts_on_a_deleted_root() && !root.is_dir() {
        return Err(not_a_directory(given_root.as_deref().unwrap_or(&root)));
    }
    // `status --json` prints nothing but the JSON.
    if subcommand == Subcommand::Up || (subcommand == Subcommand::Status && !options.json) {
        print(invocation.out, &config.warnings(invocation.env))?;
    }
    if let Some(error) = &config.error
        && !subcommand.goes_on_without_broken_files()
    {
        return Err(error.clone());
    }
    let components = checked?;
    if subcommand == Subcommand::Up && components.iter().all(|component| component.built_in) {
        return Err(layers::nothing_configured(&root, invocation.env, !config.projects.is_empty()));
    }
    let instance_dir = config.instance_dir.take().unwrap_or_else(|| PathBuf::from(INSTANCE_DIR));
    let instance = Instance {
        identity: identity_for_root(&root),
        dir: root.join(&instance_dir),
        relative_dir: instance_dir,
        root,
        defaults,
        env: invocation.env,
        environment: RefCell::default(),
        containment: invocation.containment,
        started_processes: RefCell::default(),
        clock,
        port_is_free,
        mapper: mapper.as_ref(),
        view: RefCell::default(),
        selecting: Cell::new(false),
        containers,
        container_program: config.container_program.take().unwrap_or_else(|| container::DEFAULT_PROGRAM.to_string()),
        config_layers: &config.layers,
        values: Data::Object(std::mem::take(&mut config.values)),
    };
    let result = match subcommand {
        Subcommand::Up => instance.up(&components, &options, invocation.out),
        Subcommand::Status => instance.status(&components, options.json, invocation.out),
        Subcommand::Stop => instance.stop(&components, invocation.out),
        Subcommand::Down => instance.down(&components, invocation.out),
        Subcommand::Logs => {
            let name = options.component.as_deref().expect("parse requires the name");
            let log = LogOptions { tail: options.tail.unwrap_or(DEFAULT_TAIL), follow: options.follow };
            instance.logs(&components, name, &log, invocation.out)
        }
        Subcommand::Restart => {
            let name = options.component.as_deref().expect("parse requires the name");
            instance.restart(&components, name, invocation.out)
        }
        Subcommand::List | Subcommand::Help => unreachable!("handled above"),
    };
    // Every error of a command leaves here, so no message holds a secret.
    let result = result.map_err(|e| Error::new(instance.environment.borrow().redact(&e.to_string())));
    // The command went on without the broken file, and now reports it.
    result.and(config.error.map_or(Ok(()), Err))
}

/// Whether the component `name` is ready, when its ready hook returned
/// `said`. Fails when `said` is neither true nor false.
fn ready_said_by(name: &str, said: &Data) -> Result<bool, Error> {
    said.as_bool().ok_or_else(|| {
        Error::new(format!(
            "component {name}: the ready hook must return true or false, and it returned {said}"
        ))
    })
}

fn print(out: &mut dyn Write, text: &str) -> Result<(), Error> {
    out.write_all(text.as_bytes())
        .map_err(|e| Error::new(format!("cannot write output: {e}")))
}

/// Prints `text` to the output that `out` shares with a hook, so that the
/// reader sees it while the hook still runs.
fn print_now(out: &RefCell<&mut dyn Write>, text: &str) -> Result<(), Error> {
    let mut out = out.borrow_mut();
    print(&mut **out, text)?;
    out.flush().map_err(|e| Error::new(format!("cannot write output: {e}")))
}

/// What a hook can ask of the engine while the hook runs.
pub struct Helpers<'a> {
    instance: &'a Instance<'a>,
    output: HookOutput<'a>,
}

/// The output of the command that a hook can write to.
#[derive(Clone, Copy)]
enum HookOutput<'a> {
    /// The hook has no output.
    None,
    /// For a logs hook: receives the log that the hook prints.
    Logs(&'a Printer<'a>),
    /// For a start hook that a helper of berth carries out: receives a line
    /// that says what the start waits for.
    Progress(&'a Printer<'a>),
}

/// Writes a text to the output of the command.
type Printer<'a> = dyn Fn(&str) -> Result<(), Error> + 'a;

impl Helpers<'_> {
    /// Starts `command`, a program and its arguments, in the background as a
    /// process of the instance, in the group of the component `component`.
    /// The process runs in the worktree's root. Its output goes to the
    /// component's log file, which starts over unless a process of the
    /// component is running. A component can have several processes at one
    /// time. Its environment is the caller's, without the
    /// variables that the settings declare for removal, then the settings'
    /// environment, then their secret environment. Returns the process id.
    pub fn start_process(&self, component: &str, command: &[String]) -> Result<u32, Error> {
        let instance = self.instance;
        let log = instance.log_file(component);
        let logs = log.parent().expect("a log file is in a directory");
        std::fs::create_dir_all(logs)
            .map_err(|e| Error::new(format!("cannot create {}: {e}", logs.display())))?;
        let env = instance.environment.borrow().for_process(instance.env);
        let pid = instance.containment.start(&Start {
            identity: &instance.identity,
            component,
            command,
            env: &env,
            cwd: &instance.root,
            log: &log,
        })?;
        instance.started_processes.borrow_mut().insert(component.to_string());
        Ok(pid)
    }

    /// Whether the instance has a process in the group of the component
    /// `component`.
    pub fn has_processes(&self, component: &str) -> Result<bool, Error> {
        Ok(self.instance.with_processes()?.iter().any(|name| name == component))
    }

    /// Stops the processes of the instance that are in the group of the
    /// component `component`. Succeeds when there are none.
    pub fn stop_processes(&self, component: &str) -> Result<(), Error> {
        let instance = self.instance;
        instance.containment.stop(&instance.identity, Some(component), STOP_GRACE)
    }

    /// Prints `text`, exactly, as output of `berth logs`, with each secret
    /// that the run knows redacted. A logs hook prints the component's log
    /// with it. Fails in every other hook.
    pub fn print(&self, text: &str) -> Result<(), Error> {
        let HookOutput::Logs(printer) = self.output else {
            return Err(Error::new("only a logs hook can print: no other hook has output"));
        };
        printer(&self.instance.environment.borrow().redact(text))
    }

    /// The number of the port `label` of the component `component`, or
    /// `None` when the instance has given that port no number. The answer is
    /// the same in every hook of a run.
    ///
    /// During `up` and `restart`, fails when no component has the name, and when the
    /// component is on and does not declare the label; the error lists the
    /// valid names or labels. For a component that is off, and in every other
    /// command, returns the number that the instance saved, or `None`.
    pub fn port(&self, component: &str, label: &str) -> Result<Option<u16>, Error> {
        self.instance.view.borrow().port(component, label)
    }

    /// The ports that the component `component` uses in this run, by label:
    /// its declared ports, without those that a configure hook that already
    /// ran marked unused. A component that is off uses none.
    ///
    /// During `up` and `restart`, fails when no component has the name. In every other
    /// command, returns the ports that the component used in the last `up`.
    pub fn ports_in_use(&self, component: &str) -> Result<BTreeMap<String, u16>, Error> {
        self.instance.view.borrow().in_use(component)
    }

    /// Whether the component `component` is on.
    ///
    /// During `up` and `restart`, the answer is that of the run, and the
    /// call fails when no component has the name. In every other command,
    /// returns whether the component was on in the last `up` or `restart`,
    /// which is false for an instance that has saved no selection. Fails in
    /// an `on` hook, which runs before a run has settled which components
    /// are on.
    pub fn is_on(&self, component: &str) -> Result<bool, Error> {
        if self.instance.selecting.get() {
            return Err(Error::new(
                "berth.is_on: an \"on\" hook cannot ask whether a component is on, because the run has \
                 not settled that yet: to be on with another component, use the field \"on_with\"",
            ));
        }
        self.instance.view.borrow().is_selected(component)
    }

    /// `settings` with the port `label` of the component `component` marked
    /// unused for this run: `up` does not check that the port is free, and
    /// the port keeps its number. For a configure hook, which returns the
    /// marked settings. `up` fails when the hook marks a port that is not a
    /// declared port of the hook's own component.
    pub fn mark_port_unused(&self, settings: &Data, component: &str, label: &str) -> Data {
        ports::mark_unused(settings, component, label)
    }
}

/// The default options of `up` that the layers give.
#[derive(Default)]
struct Defaults {
    /// The options of every source as one: a later source's value for an
    /// option holds.
    merged: OptionSet,
    /// The options of each config file that gives some, from the least to
    /// the most personal layer.
    sources: Vec<DefaultSource>,
}

impl Defaults {
    /// The defaults that still hold under `higher`, each as the text of its
    /// command-line option, with the config file that gives it: the most
    /// personal one that does.
    fn kept_under(&self, higher: &OptionSet) -> Vec<(&str, String)> {
        let arguments = self.merged.kept_under(higher).arguments().into_iter();
        let with_file = arguments.filter_map(|argument| {
            let gives = |source: &&DefaultSource| source.options.arguments().contains(&argument);
            let source = self.sources.iter().rev().find(gives)?;
            Some((source.file.as_str(), argument))
        });
        with_file.collect()
    }
}

/// The default options of `up` that one config file gives.
struct DefaultSource {
    /// The config file, as a person reads it.
    file: String,
    /// The options, without those of `skipped`.
    options: OptionSet,
    /// The options that are left out, each with its value, because the
    /// component that added the option was replaced.
    skipped: Vec<(String, String)>,
}

/// The option specifications of `components`, and then those of `mapper`.
fn specs_of<'a>(components: &'a [Component], mapper: Option<&'a UserMapper>) -> Vec<&'a Spec> {
    let of_components = components.iter().flat_map(|component| &component.options);
    of_components.chain(mapper.into_iter().flat_map(|mapper| &mapper.options)).collect()
}

/// The user's port mapper, as the assignment of ports asks it.
struct AsMapper<'a> {
    instance: &'a Instance<'a>,
    mapper: &'a UserMapper,
    /// When given, the mapper has no opinion about the ports of every other
    /// component.
    only: Option<&'a str>,
}

impl Mapper for AsMapper<'_> {
    fn source(&self) -> String {
        self.mapper.source()
    }

    fn name(&self) -> String {
        self.mapper.name()
    }

    fn port(&self, question: &Question) -> Result<Option<u16>, Error> {
        let Question { settings, component, label, .. } = question;
        if self.only.is_some_and(|only| only != *component) {
            return Ok(None);
        }
        let asked = json!({ "settings": settings, "component": component, "label": label });
        let answer = self.instance.call(&self.mapper.port, &asked)?;
        self.mapper.answer(&answer, component, label)
    }
}

/// Every component, in order. Never fails for a cycle, so that `stop` and
/// `status` work on components that `up` refuses.
fn all_in_order(components: &[Component]) -> Result<Vec<&Component>, Error> {
    order(&components.iter().collect::<Vec<_>>(), OnCycle::Break)
}

/// What a run of `up` does with a component that is on.
enum Action {
    /// The component is running, and neither its restart value nor a number
    /// of its ports has changed.
    Leave,
    /// The component is not running.
    Start,
    /// The component is running, and its restart value or a number of its
    /// ports has changed.
    Restart,
}

/// One component that is on and has a start hook, in a plan.
struct Step<'c> {
    component: &'c Component,
    action: Action,
    /// The component's restart value for the run.
    restart_value: Data,
}

/// One component that a plan stops.
struct Stop<'c> {
    component: &'c Component,
    /// Whether the component is off for the run, and so is not started again.
    off: bool,
}

/// The components of a run of `up` or `restart`, and its options.
struct Selection<'c> {
    /// The options that hooks receive.
    options: OptionSet,
    /// The memory limit that the options give, in bytes.
    limit: Option<u64>,
    /// The components that are on, in the order of their definition.
    on: Vec<&'c Component>,
}

/// What a run of `up` or `restart` runs with, settled before the run stops
/// or starts anything.
struct Prepared<'c> {
    /// The components that are on, in order.
    ordered: Vec<&'c Component>,
    /// The settings after the configure hooks.
    settings: Data,
    /// The saved state, which the run changes as it starts and stops.
    state: State,
    /// The ports as the instance had saved them before the run.
    saved_ports: Ports,
}

/// What a run of `up` does.
struct Plan<'c> {
    /// The settings that the running components were started with, as far
    /// as the instance saved them: the settings for a stop hook.
    prior: Data,
    /// The names of the components that the instance started and that are
    /// no longer defined: no layer that applies defines them now. None has a
    /// stop hook, so the run stops their processes.
    gone: Vec<String>,
    /// The components to stop, in the order of the stops.
    stops: Vec<Stop<'c>>,
    /// In the order of the starts.
    steps: Vec<Step<'c>>,
}

struct Instance<'a> {
    root: PathBuf,
    identity: String,
    dir: PathBuf,
    /// The instance directory, as a path from the root.
    relative_dir: PathBuf,
    /// The default options of `up` that the layers give.
    defaults: Defaults,
    env: &'a BTreeMap<String, String>,
    /// What the settings of the run say about the environment. Empty until a
    /// configure hook has run.
    environment: RefCell<Environment>,
    containment: &'a dyn Containment,
    /// The components for which this command has started a process.
    started_processes: RefCell<BTreeSet<String>>,
    clock: &'a dyn Clock,
    port_is_free: &'a dyn Fn(u16) -> bool,
    /// The user's port mapper, when the config file names one.
    mapper: Option<&'a UserMapper>,
    /// What the lookups of the hooks read: the ports, and which components
    /// are on.
    view: RefCell<View>,
    /// Whether the command is settling which components are on, and so is
    /// calling the `on` hooks.
    selecting: Cell<bool>,
    /// Runs the commands of the container program.
    containers: &'a dyn Runner,
    /// The container program, such as `docker`.
    container_program: String,
    /// The configuration layers that apply, from the least to the most
    /// personal.
    config_layers: &'a [LayerId],
    /// The values of the tables `values` of the config files, by key.
    values: Data,
}

impl Instance<'_> {
    fn ports_file(&self) -> PathBuf {
        self.dir.join("ports.json")
    }

    /// The file that holds the saved selection: the names of the components
    /// that were on in the last `up` or `restart`, as `{"on": [NAME, ...]}`.
    fn selection_file(&self) -> PathBuf {
        self.dir.join("selection.json")
    }

    /// Makes the lookups of the hooks read the ports and the selection that
    /// the instance saved. A file that cannot be read holds no ports and no
    /// selection here, so that a command that needs neither still works.
    fn load_saved_view(&self) {
        let saved = Ports::load(&self.ports_file()).unwrap_or_default();
        let selection = state::load(&self.selection_file()).ok().flatten().unwrap_or_default();
        let on = selection[ON].as_array().into_iter().flatten();
        let on = on.filter_map(Data::as_str).map(str::to_string).collect();
        *self.view.borrow_mut() = View::saved(saved, on);
    }

    /// Gives every declared port of `ordered`, the components that are on, a
    /// number, and makes the port lookups read the ports of this run.
    /// `settings` are the settings before the configure hooks. With `only`,
    /// the user's mapper is asked about the ports of that component alone,
    /// so that no other component's port gets another number. Returns the
    /// ports as the instance had saved them.
    fn assign_ports(
        &self,
        components: &[Component],
        ordered: &[&Component],
        settings: &Data,
        only: Option<&str>,
    ) -> Result<Ports, Error> {
        let saved = Ports::load(&self.ports_file())?;
        let declared: Vec<Declared> = ordered
            .iter()
            .map(|component| Declared { component: &component.name, labels: &component.ports })
            .collect();
        let default = DefaultMapper { is_free: self.port_is_free };
        let user = self.mapper.map(|mapper| AsMapper { instance: self, mapper, only });
        let user = user.as_ref().map(|user| user as &dyn Mapper);
        let ports = ports::assign(&declared, &saved, user, &default, settings)?;
        let names: Vec<&str> = components.iter().map(|component| component.name.as_str()).collect();
        *self.view.borrow_mut() = View::of_run(ports, &names, &declared);
        Ok(saved)
    }

    /// Fails when something listens on a port of a component that `plan` is
    /// about to start, or on a port that a component that the plan restarts
    /// did not have in `saved`, the ports before this run. A component that
    /// is running holds its own ports, so those are not checked.
    fn check_ports_free(&self, plan: &Plan, saved: &Ports) -> Result<(), Error> {
        let names = |wanted: fn(&Action) -> bool| -> Vec<&str> {
            let steps = plan.steps.iter().filter(|step| wanted(&step.action));
            steps.map(|step| step.component.name.as_str()).collect()
        };
        let starting = names(|action| matches!(action, Action::Start));
        let restarting = names(|action| matches!(action, Action::Restart));
        self.view.borrow().check_free(&starting, &restarting, saved, self.port_is_free)
    }

    fn options_file(&self) -> PathBuf {
        self.dir.join("options.json")
    }

    fn settings_file(&self) -> PathBuf {
        self.dir.join("settings.json")
    }

    fn state_file(&self) -> PathBuf {
        state::file_in(&self.dir)
    }

    /// The file that receives the output of the processes of the component
    /// `component`.
    fn log_file(&self, component: &str) -> PathBuf {
        self.dir.join("logs").join(format!("{component}.log"))
    }

    /// Writes the file that a shell sources to get the environment of the
    /// instance, from the settings of the run. `up` and `restart` call it
    /// after the configure hooks.
    fn write_environment_file(&self) -> Result<(), Error> {
        self.environment.borrow().write_file(&self.dir.join("env"))
    }

    /// Writes `data` to `file`, a saved file of the instance, with the
    /// secrets of the run redacted. Every saved file is written here.
    fn save(&self, file: &Path, data: &Data) -> Result<(), Error> {
        self.environment.borrow().save(file, data)
    }

    /// What a restart value hook receives: `settings` with each secret
    /// replaced by its fingerprint.
    fn settings_for_restart_value(&self, settings: &Data) -> Data {
        self.environment.borrow().with_fingerprints(settings)
    }

    fn call(&self, hook: &Hook, argument: &Data) -> Result<Data, Error> {
        hook.call(&Helpers { instance: self, output: HookOutput::None }, argument)
    }

    /// Whether `component`, which has no `on_with` field, is on by itself
    /// for a run with `options`: by `--without`, by its `on` hook, or by
    /// `--with` and `on_by_default`.
    fn is_on_by_itself(&self, component: &Component, options: &OptionSet) -> Result<bool, Error> {
        if options.without.contains(&component.name) {
            return Ok(false);
        }
        let Some(predicate) = &component.on else {
            let with = options.with.iter().any(|(name, _)| name == &component.name);
            return Ok(with || component.on_by_default);
        };
        match self.call(predicate, &options.to_data())? {
            Data::Bool(on) => Ok(on),
            other => Err(Error::new(format!(
                "component {}: the \"on\" hook must return true or false, and it returned {other}",
                component.name
            ))),
        }
    }

    /// The settings as they are before the first configure hook.
    fn bare_settings(&self, options: Data) -> Data {
        json!({
            "root": self.root.to_string_lossy(),
            "instance_dir": self.dir.to_string_lossy(),
            "identity": self.identity,
            "options": options,
        })
    }

    /// Selects the components of a run of `up` or `restart` whose saved
    /// options are `saved`. Fails, before any hook runs, when an option has
    /// a value that is not among its choices.
    fn select<'c>(&self, components: &'c [Component], saved: &OptionSet) -> Result<Selection<'c>, Error> {
        let specs = specs_of(components, self.mapper);
        check_choices(&specs, &self.options_over_defaults(&specs, saved))?;
        self.select_unchecked(components, saved)
    }

    /// The options of a run whose saved options are `saved`: `saved` over
    /// the default options of the layers, over the defaults that `specs`
    /// declare.
    fn options_over_defaults(&self, specs: &[&Spec], saved: &OptionSet) -> OptionSet {
        declared_defaults(specs).under(&self.defaults.merged).under(saved)
    }

    /// Selects the components that a run of `up` whose saved options are
    /// `saved` would run, without the check of the choices, so that `status`
    /// works when a saved value is no longer among the choices.
    fn select_unchecked<'c>(
        &self,
        components: &'c [Component],
        saved: &OptionSet,
    ) -> Result<Selection<'c>, Error> {
        let mut options = self.options_over_defaults(&specs_of(components, self.mapper), saved);
        // Hooks read the limit from the containment settings.
        let limit = match options.values.remove(memory::OPTION) {
            Some(value) => memory::parse(&value)?,
            None => None,
        };
        let on = self.components_on(components, &options)?;
        Ok(Selection { options, limit, on })
    }

    /// Settles what a run of `up` or `restart` with `selection` runs with:
    /// orders the components, gives the ports their numbers, and runs the
    /// configure hooks. With `only`, the user's mapper is asked about the
    /// ports of that component alone. Changes no saved file and no process.
    fn prepare<'c>(
        &self,
        components: &'c [Component],
        selection: Selection<'c>,
        only: Option<&str>,
    ) -> Result<Prepared<'c>, Error> {
        let ordered = order(&selection.on, OnCycle::Fail)?;
        let settings = self.settings_before_configure(selection.options.to_data(), selection.limit);
        let saved_ports = self.assign_ports(components, &ordered, &settings, only)?;
        let settings = self.configure(&ordered, settings)?;
        let state = State::load(&self.state_file())?;
        Ok(Prepared { ordered, settings, state, saved_ports })
    }

    /// Saves what `up` and `restart` save before they stop or start anything:
    /// the files of the run, with `options` as the saved options, and the
    /// memory limit, which containment is given. Returns the limit, in
    /// bytes, with what it covers.
    fn save_run(&self, options: &OptionSet, run: &Prepared) -> Result<Option<(u64, MemoryCoverage)>, Error> {
        self.save_files(options, &run.settings)?;
        self.apply_memory_limit(&run.settings)
    }

    /// Carries out `act` on the state of `run`, and saves the state whether
    /// or not `act` fails, so that the components that did start are
    /// recorded.
    fn finish<'c>(
        &self,
        run: &mut Prepared<'c>,
        act: impl FnOnce(&mut Prepared<'c>) -> Result<(), Error>,
    ) -> Result<(), Error> {
        let outcome = act(run);
        self.save(&self.state_file(), &run.state.to_data())?;
        outcome
    }

    /// The settings of a run of `up` or `restart` with `options` and the
    /// memory limit `limit`, as they are before the first configure hook.
    fn settings_before_configure(&self, options: Data, limit: Option<u64>) -> Data {
        let mut settings = self.bare_settings(options);
        settings[memory::CONTAINMENT] = memory::settings(self.containment.kind(), limit);
        settings[ENV] = json!({});
        settings[SECRET_ENV] = json!({});
        settings[ENV_REMOVE] = json!({ "names": [], "prefixes": [] });
        settings[VALUES] = self.values.clone();
        settings
    }

    /// Runs the configure hooks of `ordered`, in order, over `settings`.
    fn configure(&self, ordered: &[&Component], mut settings: Data) -> Result<Data, Error> {
        for component in ordered {
            let Some(configure) = &component.configure else { continue };
            let before = settings;
            settings = self.call(configure, &before)?;
            self.view.borrow_mut().take_marks(&component.name, &before, &settings)?;
            if !settings.is_object() {
                return Err(Error::new(format!(
                    "component {}: the configure hook must return the settings, and it returned \
                     {settings}",
                    component.name
                )));
            }
            let environment = Environment::of(&settings)
                .map_err(|e| Error::new(format!("component {}: {e}", component.name)))?;
            self.environment.replace(environment);
            memory::limit_of(&settings)
                .map_err(|e| Error::new(format!("component {}: {e}", component.name)))?;
        }
        Ok(settings)
    }

    /// The names of the components that have a running process.
    fn with_processes(&self) -> Result<Vec<String>, Error> {
        let members = self.containment.members(&self.identity)?;
        Ok(members.into_iter().filter_map(|member| member.component).collect())
    }

    /// Whether this command started a process for the component `name`, and
    /// the component has no process now.
    fn process_exited(&self, name: &str) -> Result<bool, Error> {
        if !self.started_processes.borrow().contains(name) {
            return Ok(false);
        }
        Ok(!self.with_processes()?.iter().any(|with| with == name))
    }

    /// Whether `component` is running: what its status hook says, or, for a
    /// component without one, whether it has a process.
    fn is_running(
        &self,
        component: &Component,
        context: &Data,
        with_processes: &[String],
    ) -> Result<bool, Error> {
        let said = match &component.status {
            Some(hook) => self.call(hook, context)?,
            None => Data::Null,
        };
        self.is_running_as(component, &said, with_processes)
    }

    /// Whether `component` is running, when its status hook returned `said`.
    /// A component without the hook is running when it has a process.
    fn is_running_as(
        &self,
        component: &Component,
        said: &Data,
        with_processes: &[String],
    ) -> Result<bool, Error> {
        if component.status.is_none() {
            return Ok(with_processes.contains(&component.name));
        }
        match RunState::said_by(said) {
            Some(state) => Ok(state == RunState::Running),
            None => Err(Error::new(format!(
                "component {}: the status hook must return a record whose state is \
                 \"running\" or \"stopped\", and it returned {said}",
                component.name
            ))),
        }
    }

    /// The components of `components` that are on for a run with `options`.
    /// Fails when `on_with` fields form a cycle.
    fn components_on<'c>(&self, components: &'c [Component], options: &OptionSet) -> Result<Vec<&'c Component>, Error> {
        let mut settled = BTreeMap::new();
        self.selecting.set(true);
        let all = components.iter().try_for_each(|component| {
            self.settle(component, components, options, &mut settled, &mut Vec::new()).map(|_| ())
        });
        self.selecting.set(false);
        all?;
        Ok(components.iter().filter(|component| settled[component.name.as_str()]).collect())
    }

    /// Settles whether `component`, one of `components`, is on for a run
    /// with `options`, and records the answer in `settled`. A component with
    /// an `on_with` field is on when the component that the field names is
    /// on and `--without` does not name the component itself. It is off when
    /// the field names none of `components`. `followed` holds the components
    /// whose `on_with` fields led to `component`.
    fn settle<'c>(
        &self,
        component: &'c Component,
        components: &'c [Component],
        options: &OptionSet,
        settled: &mut BTreeMap<&'c str, bool>,
        followed: &mut Vec<&'c str>,
    ) -> Result<bool, Error> {
        let name = component.name.as_str();
        if let Some(on) = settled.get(name) {
            return Ok(*on);
        }
        let on = match &component.on_with {
            None => self.is_on_by_itself(component, options)?,
            Some(named) => {
                followed.push(name);
                if let Some(start) = followed.iter().position(|earlier| earlier == named) {
                    return Err(Error::new(format!(
                        "the \"on_with\" fields of these components form a cycle: {}",
                        followed[start..].join(", ")
                    )));
                }
                let named_is_on = match components.iter().find(|other| other.name == *named) {
                    Some(other) => self.settle(other, components, options, settled, followed)?,
                    None => false,
                };
                followed.pop();
                named_is_on && !options.without.contains(&component.name)
            }
        };
        settled.insert(name, on);
        Ok(on)
    }

    /// The restart value of `component` for a run with `settings`: what the
    /// component's hook returns for the settings with each secret replaced
    /// by its fingerprint. Without the hook, the value is those settings, in
    /// which the `--with` list holds only the component's own entry and the
    /// `--without` list is absent, so that turning another component on or
    /// off does not restart this one.
    fn restart_value(&self, component: &Component, settings: &Data) -> Result<Data, Error> {
        let mut value = self.settings_for_restart_value(settings);
        if let Some(hook) = &component.restart_value {
            return self.call(hook, &value);
        }
        if let Some(options) = value.get_mut("options").and_then(Data::as_object_mut) {
            options.remove("without");
            if let Some(Data::Array(with)) = options.get_mut("with") {
                with.retain(|entry| entry["name"] == component.name.as_str());
            }
        }
        Ok(value)
    }

    /// Decides what the run of `up` that `run` holds does with each of
    /// `components`. Changes nothing.
    fn plan<'c>(&self, components: &'c [Component], run: &Prepared<'c>) -> Result<Plan<'c>, Error> {
        let Prepared { ordered, settings, state, saved_ports } = run;
        let prior = self.saved_settings()?.unwrap_or_else(|| settings.clone());
        let with_processes = self.with_processes()?;
        let is_running = |component: &Component| {
            self.is_running(component, &state.context(&component.name, &prior), &with_processes)
        };
        let mut steps = Vec::new();
        for component in ordered {
            if component.start.is_none() {
                continue;
            }
            let restart_value = self.restart_value(component, settings)?;
            let action = if !is_running(component)? {
                Action::Start
            } else if state.restart_value(&component.name) == Some(&restart_value)
                && !self.view.borrow().moved(saved_ports, &component.name)
            {
                Action::Leave
            } else {
                Action::Restart
            };
            steps.push(Step { component, action, restart_value });
        }
        let mut stops = Vec::new();
        for component in all_in_order(components)?.into_iter().rev() {
            let step = steps.iter().find(|step| std::ptr::eq(step.component, component));
            let stop = match step {
                Some(step) => matches!(step.action, Action::Restart),
                None if ordered.iter().any(|on| std::ptr::eq(*on, component)) => false,
                None => !component.only_configures() && is_running(component)?,
            };
            if stop {
                stops.push(Stop { component, off: step.is_none() });
            }
        }
        let defined = |name: &&String| components.iter().any(|component| component.name == **name);
        let gone = state.names().filter(|name| !defined(name)).cloned().collect();
        Ok(Plan { prior, gone, stops, steps })
    }

    /// The settings that the last `up` or `restart` saved, when one did.
    fn saved_settings(&self) -> Result<Option<Data>, Error> {
        state::load(&self.settings_file())
    }

    /// Writes the files that `up` and `restart` write before they stop or
    /// start anything.
    fn save_files(&self, options: &OptionSet, settings: &Data) -> Result<(), Error> {
        std::fs::create_dir_all(&self.dir)
            .map_err(|e| Error::new(format!("cannot create {}: {e}", self.dir.display())))?;
        ignore_instance_dir(&self.root, &self.relative_dir, self.env)?;
        self.save(&self.options_file(), &options.to_data())?;
        self.save(&self.settings_file(), settings)?;
        self.save(&self.ports_file(), &self.view.borrow().ports().to_data())?;
        self.save(&self.selection_file(), &json!({ ON: self.view.borrow().selected() }))?;
        self.write_environment_file()
    }

    /// Gives containment the memory limit that `settings` hold, or removes
    /// the limit of the instance when they hold none. Returns the limit, in
    /// bytes, with what it covers.
    fn apply_memory_limit(&self, settings: &Data) -> Result<Option<(u64, MemoryCoverage)>, Error> {
        let limit = memory::limit_of(settings)?;
        let coverage = self.containment.limit_memory(&self.identity, limit)?;
        Ok(limit.map(|bytes| (bytes, coverage)))
    }

    fn up(
        &self,
        components: &[Component],
        options: &Options,
        out: &mut dyn Write,
    ) -> Result<(), Error> {
        options.check_names(components)?;
        self.load_saved_view();
        let last = OptionSet::load(&self.options_file())?;
        let mut saved = last.under(&options.saved);
        // A default limit comes back unless the saved options say `none`.
        if saved.values.get(memory::OPTION).is_some_and(|value| value == memory::NONE)
            && !self.defaults.merged.values.contains_key(memory::OPTION)
        {
            saved.values.remove(memory::OPTION);
        }
        for DefaultSource { file, skipped, .. } in &self.defaults.sources {
            for (name, value) in skipped {
                print(
                    out,
                    &format!(
                        "from {file}: skipped --{name} {value}: the component that added the option \
                         --{name} was replaced\n"
                    ),
                )?;
            }
        }
        for (file, argument) in self.defaults.kept_under(&saved) {
            print(out, &format!("from {file}: {argument}\n"))?;
        }
        for argument in last.kept_under(&options.saved).arguments() {
            print(out, &format!("from the last up: {argument}\n"))?;
        }
        let mut run = self.prepare(components, self.select(components, &saved)?, None)?;
        let plan = self.plan(components, &run)?;
        self.check_ports_free(&plan, &run.saved_ports)?;

        if let Some((bytes, MemoryCoverage::NotEnforced)) = self.save_run(&saved, &run)? {
            print(
                out,
                &format!(
                    "memory limit {}: berth cannot limit the memory of the whole instance on this \
                     machine, so the limit covers only the components that apply it themselves\n",
                    memory::size(bytes)
                ),
            )?;
        }
        // The instance exists from here on, so the record gets it before a
        // start can fail.
        let recorded = self.record();
        if let Some(warning) = self.containment.warning() {
            print(out, &format!("warning: {warning}\n"))?;
        }

        // The time from which the limit of each component's readiness is
        // measured: the start of the component, or, for a component that this
        // run does not start, the time at which the starts begin.
        let timeout = options.timeout.unwrap_or(DEFAULT_TIMEOUT);
        let begun = self.clock.now();
        let mut since: BTreeMap<&str, Duration> =
            run.ordered.iter().map(|component| (component.name.as_str(), begun)).collect();
        self.finish(&mut run, |run| self.act(&plan, run, timeout, &mut since, out))?;

        if options.wait {
            self.wait_until_ready(&run.ordered, timeout, &run.settings, &run.state, &since)?;
        }
        recorded.map_err(|e| Error::new(format!("the instance is up, and berth list will not show it: {e}")))
    }

    /// Writes the instance into the record of instances, which `list`
    /// reads. Does nothing when the environment does not say where the
    /// record is.
    fn record(&self) -> Result<(), Error> {
        let record = Record {
            identity: self.identity.clone(),
            root: self.root.clone(),
            instance_dir: self.dir.clone(),
            git_dir: repository_git_dir(&self.root),
        };
        record.write(self.env)
    }

    /// Carries out `plan`: stops the processes of the components that are
    /// gone, stops what the plan stops, then starts what the
    /// plan starts, in order, each once every component that it comes after
    /// is ready. Records each start in `state`, and the time of the start in
    /// `since`.
    fn act<'c>(
        &self,
        plan: &Plan<'c>,
        run: &mut Prepared<'c>,
        timeout: Duration,
        since: &mut BTreeMap<&'c str, Duration>,
        out: &mut dyn Write,
    ) -> Result<(), Error> {
        let Prepared { ordered, settings, state, .. } = run;
        for name in &plan.gone {
            self.containment.stop(&self.identity, Some(name), STOP_GRACE)?;
            state.stopped(name);
            print(out, &format!("{name}: stopped\n"))?;
        }
        for Stop { component, off } in &plan.stops {
            self.stop_one(component, &plan.prior, state)?;
            if *off {
                state.stopped(&component.name);
                print(out, &format!("{}: stopped\n", component.name))?;
            }
        }
        for Step { component, action, restart_value } in &plan.steps {
            let name = &component.name;
            let done = match action {
                Action::Leave => {
                    print(out, &format!("{name}: unchanged\n"))?;
                    continue;
                }
                Action::Start => "started",
                Action::Restart => "restarted",
            };
            let earlier: Vec<&Component> = ordered
                .iter()
                .copied()
                .filter(|other| component.comes_after(other))
                .collect();
            self.wait_until_ready(&earlier, timeout, settings, state, since)?;
            self.start_one(component, settings, restart_value, state, out)?;
            since.insert(name, self.clock.now());
            print(out, &format!("{name}: {done}\n"))?;
        }
        Ok(())
    }

    /// Stops `component`, which was started with the settings `settings`:
    /// calls its stop hook, then stops the processes that remain in its
    /// group.
    fn stop_one(&self, component: &Component, settings: &Data, state: &State) -> Result<(), Error> {
        if let Some(stop) = &component.stop {
            self.call(stop, &state.stop_context(&component.name, settings, false))?;
        }
        self.containment.stop(&self.identity, Some(&component.name), STOP_GRACE)
    }

    /// Calls the start hook of `component`, and records the start in `state`.
    fn start_one(
        &self,
        component: &Component,
        settings: &Data,
        restart_value: &Data,
        state: &mut State,
        out: &mut dyn Write,
    ) -> Result<(), Error> {
        let Some(start) = &component.start else { return Ok(()) };
        let context = state.context(&component.name, settings);
        let out = RefCell::new(out);
        let progress = |text: &str| print_now(&out, text);
        let helpers = Helpers { instance: self, output: HookOutput::Progress(&progress) };
        let returned = start.call(&helpers, &context)?;
        state.started(&component.name, returned, restart_value.clone());
        Ok(())
    }

    fn restart(&self, components: &[Component], name: &str, out: &mut dyn Write) -> Result<(), Error> {
        let Some(component) = components.iter().find(|component| component.name == name) else {
            let said = format!("restart {name}: no component has that name");
            return Err(no_such_component(&said, components));
        };
        if component.only_configures() {
            return Err(Error::new(format!(
                "restart {name}: the component {name} only configures, so there is nothing to \
                 restart"
            )));
        }
        self.load_saved_view();
        let saved = OptionSet::load(&self.options_file())?;
        let selection = self.select(components, &saved)?;
        let selected = |name: &str| selection.on.iter().any(|on| on.name == name);
        if let Some(other) = component.on_with.as_deref().filter(|other| !selected(other)) {
            return Err(Error::new(format!(
                "restart {name}: the component {name} is off: its \"on_with\" field names {other}, and \
                 the component {other} is off"
            )));
        }
        if !selected(name) {
            let by_predicate =
                component.on.is_some() && !selection.options.without.iter().any(|n| n == name);
            return Err(Error::new(match (by_predicate, &component.off_message) {
                (true, Some(message)) => message.clone(),
                (true, None) => format!(
                    "restart {name}: the component {name} is off: its \"on\" hook turned it off \
                     for the saved options"
                ),
                (false, _) => format!(
                    "restart {name}: the component {name} is off: turn it on with berth up --with \
                     {name}"
                ),
            }));
        }
        let mut run = self.prepare(components, selection, Some(name))?;
        self.view.borrow().check_free(&[], &[name], &run.saved_ports, self.port_is_free)?;
        let prior = self.saved_settings()?.unwrap_or_else(|| run.settings.clone());
        let restart_value = self.restart_value(component, &run.settings)?;

        self.save_run(&saved, &run)?;
        self.finish(&mut run, |run| {
            self.stop_one(component, &prior, &run.state)?;
            self.start_one(component, &run.settings, &restart_value, &mut run.state, out)
        })?;
        print(out, &format!("{name}: restarted\n"))
    }

    /// Waits until each of `components` is ready. A component without a
    /// ready hook is ready. Fails when a component is not ready once `timeout`
    /// has passed since the component's time in `since`. Fails when a
    /// component is not ready, and this command started a process for it, and
    /// it has no process now.
    fn wait_until_ready(
        &self,
        components: &[&Component],
        timeout: Duration,
        settings: &Data,
        state: &State,
        since: &BTreeMap<&str, Duration>,
    ) -> Result<(), Error> {
        let awaited = components
            .iter()
            .filter(|component| component.ready.is_some())
            .map(|component| Awaited { name: &component.name, since: since[component.name.as_str()] })
            .collect();
        wait_until_ready(self.clock, timeout, awaited, |name| {
            let component = components.iter().find(|component| component.name == name);
            let ready = component.and_then(|component| component.ready.as_ref());
            let ready = ready.expect("an awaited component has a ready hook");
            let is_ready = ready_said_by(name, &self.call(ready, &state.context(name, settings))?)?;
            if !is_ready && self.process_exited(name)? {
                return Err(Error::new(format!(
                    "component {name}: its process exited before the component was ready: see \
                     berth logs {name}"
                )));
            }
            Ok(is_ready)
        })
    }

    fn stop(&self, components: &[Component], out: &mut dyn Write) -> Result<(), Error> {
        self.stop_all(components, false)?;
        let state_file = self.state_file();
        match std::fs::remove_file(&state_file) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => {
                return Err(Error::new(format!("cannot remove {}: {e}", state_file.display())));
            }
            _ => {}
        }
        print(out, &format!("stopped {}\n", self.identity))
    }
}
