//! The engine: parses a command line and carries the command out.

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde_json::json;

use crate::component::{Component, Data, Description, Hook, names_of};
use crate::containment::{Containment, Start};
use crate::environment::{ENV, ENV_REMOVE, Environment, SECRET_ENV};
use crate::options::{Layer, Spec, declared};
use crate::order::{OnCycle, order};
use crate::ports::{self, Declared, DefaultMapper, Ports, View};
use crate::ready::{Awaited, Clock, SystemClock, wait_until_ready};
use crate::worktree::{INSTANCE_DIR, ignore_instance_dir};
use crate::{Error, help, identity_for_root};

/// How long `stop` waits between asking a process to exit and killing it.
const STOP_GRACE: Duration = Duration::from_secs(10);

/// How long a component may take to become ready, unless `--timeout` says.
const DEFAULT_TIMEOUT: Duration = Duration::from_secs(300);

pub const USAGE: &str = "\
Usage: berth [--root PATH] COMMAND [OPTIONS]

Commands:
  up      Start the instance of the worktree in the background
  status  Show which components are running
  stop    Stop every process of the instance, and keep its files

Options of up, which the instance saves for the next up:
  --with NAME[:VERSION]  Turn on the component NAME
  --without NAME         Turn off the component NAME

Options of up, for one run:
  --wait                 Return only when every component is ready
  --timeout SECONDS      Fail when a component is not ready SECONDS after it
                         started (default 300); the component is left running

Options:
  --root PATH  Act on the worktree at PATH, not the one that contains the
               current directory
  -h, --help   Print this help
";

/// One run of berth.
pub struct Invocation<'a> {
    /// The command-line arguments, without the program's name.
    pub args: &'a [String],
    /// The root of the worktree that contains the current directory, or
    /// `None` when the current directory is in no worktree. A leading
    /// `--root PATH` in `args` takes its place.
    pub root: Option<&'a Path>,
    /// The descriptions of the components of the instance. Each is checked
    /// before the command does anything. The components of the user
    /// directory are added to them.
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
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Subcommand {
    Up,
    Status,
    Stop,
    Help,
}

impl Subcommand {
    /// Whether the command acts on the components that loaded when a file of
    /// the user directory is broken, and reports the failure afterward. Every
    /// other command fails with the failure before it does anything. A
    /// command that stops or removes an instance goes on, so that a broken
    /// file never keeps an instance running.
    fn goes_on_without_broken_files(self) -> bool {
        matches!(self, Subcommand::Stop)
    }
}

/// Runs one berth command. Never reads standard input. On failure, returns
/// one error whose message is written for the person who ran the command.
pub fn run(invocation: Invocation) -> Result<(), Error> {
    run_with_clock(invocation, &SystemClock::new())
}

/// Does what [`run`] does, and measures and spends the time of a readiness
/// wait on `clock`.
pub fn run_with_clock(invocation: Invocation, clock: &dyn Clock) -> Result<(), Error> {
    run_with_ports(invocation, clock, &ports::nothing_listens)
}

/// Does what [`run_with_clock`] does, and asks `port_is_free` whether a port
/// is free: whether nothing listens on it.
pub fn run_with_ports(
    invocation: Invocation,
    clock: &dyn Clock,
    port_is_free: &dyn Fn(u16) -> bool,
) -> Result<(), Error> {
    let mut user = crate::userdir::load(invocation.env, invocation.components);
    let descriptions = [invocation.components, &user.components].concat();
    let checked = Component::check_all(&descriptions);
    let specs: Vec<&Spec> = match &checked {
        Ok(components) => components.iter().flat_map(|component| &component.options).collect(),
        Err(_) => Vec::new(),
    };
    let (root_option, subcommand, options) = match parse(invocation.args, &specs) {
        Ok(parsed) => parsed,
        // A description that failed its check, or a file that did not load,
        // may be why an option is unknown.
        Err(error) => return Err(checked.err().or(user.error).unwrap_or(error)),
    };
    let defaults = match (&checked, &user.config_file) {
        (Ok(components), Some(config_file)) => {
            parse_defaults(&user.default_options, &specs, components).unwrap_or_else(|error| {
                let error = Error::new(format!("the field \"default_options\": {error}"));
                user.error.get_or_insert(crate::userdir::in_file(config_file, error));
                Layer::default()
            })
        }
        _ => Layer::default(),
    };
    if let Subcommand::Help = subcommand {
        print(invocation.out, USAGE)?;
        print(invocation.out, &help::of_components(&checked?))?;
        return user.error.map_or(Ok(()), Err);
    }
    let root = match (&root_option, invocation.root) {
        (Some(path), _) => path.as_path(),
        (None, Some(path)) => path,
        (None, None) => {
            return Err(Error::new(
                "the current directory is not in a git worktree: \
                 run berth in one, or name one with --root PATH",
            ));
        }
    };
    let root = root
        .canonicalize()
        .ok()
        .filter(|root| root.is_dir())
        .ok_or_else(|| Error::new(format!("{} is not a directory", root.display())))?;
    if let Some(error) = &user.error
        && !subcommand.goes_on_without_broken_files()
    {
        return Err(error.clone());
    }
    let components = checked?;
    let instance_dir = user.instance_dir.take().unwrap_or_else(|| PathBuf::from(INSTANCE_DIR));
    let instance = Instance {
        identity: identity_for_root(&root),
        dir: root.join(&instance_dir),
        relative_dir: instance_dir,
        root,
        defaults,
        env: invocation.env,
        environment: RefCell::default(),
        containment: invocation.containment,
        clock,
        port_is_free,
        ports: RefCell::default(),
    };
    let result = match subcommand {
        Subcommand::Up => instance.up(&components, &options, invocation.out),
        Subcommand::Status => instance.status(&components, invocation.out),
        Subcommand::Stop => instance.stop(&components, invocation.out),
        Subcommand::Help => unreachable!("handled above"),
    };
    // Every error of a command leaves here, so no message holds a secret.
    let result = result.map_err(|e| Error::new(instance.environment.borrow().redact(&e.to_string())));
    // The command went on without the broken file, and now reports it.
    result.and(user.error.map_or(Ok(()), Err))
}

/// The options of `up`, as the command line gave them.
#[derive(Default)]
struct Options {
    /// The options that `up` saves. An option for one run is a field beside
    /// this one, and so is never saved.
    layer: Layer,
    /// Whether `--wait` was given.
    wait: bool,
    /// The value of `--timeout`, when it was given.
    timeout: Option<Duration>,
}

impl Options {
    /// Fails when an option names a component that is not in `components`.
    fn check_names(&self, components: &[Component]) -> Result<(), Error> {
        let with = self.layer.with.iter().map(|(name, _)| ("--with", name));
        let without = self.layer.without.iter().map(|name| ("--without", name));
        for (option, name) in with.chain(without) {
            if !components.iter().any(|component| &component.name == name) {
                return Err(Error::new(if components.is_empty() {
                    format!("{option}: no component has the name \"{name}\": no components are defined")
                } else {
                    format!(
                        "{option}: no component has the name \"{name}\" (the components are: {})",
                        names_of(components)
                    )
                }));
            }
        }
        Ok(())
    }
}

fn parse(args: &[String], specs: &[&Spec]) -> Result<(Option<PathBuf>, Subcommand, Options), Error> {
    use lexopt::prelude::*;

    let usage_error = |message: String| Error::new(format!("{message} (see berth --help)"));
    let mut parser = lexopt::Parser::from_args(args);
    let mut root = None;
    let mut subcommand = None;
    let mut options = Options::default();
    while let Some(arg) = parser.next().map_err(|e| usage_error(e.to_string()))? {
        match arg {
            Long("root") if subcommand.is_none() => {
                let path = parser.value().map_err(|e| usage_error(e.to_string()))?;
                root = Some(PathBuf::from(path));
            }
            Short('h') | Long("help") => return Ok((root, Subcommand::Help, options)),
            Long("with") if subcommand == Some(Subcommand::Up) => {
                let value = parser.value().map_err(|e| usage_error(e.to_string()))?;
                options.layer.add_with(&value.to_string_lossy())?;
            }
            Long("without") if subcommand == Some(Subcommand::Up) => {
                let value = parser.value().map_err(|e| usage_error(e.to_string()))?;
                options.layer.add_without(&value.to_string_lossy());
            }
            Long("wait") if subcommand == Some(Subcommand::Up) => options.wait = true,
            Long("timeout") if subcommand == Some(Subcommand::Up) => {
                let value = parser.value().map_err(|e| usage_error(e.to_string()))?;
                let value = value.to_string_lossy();
                let seconds: u64 = value.parse().map_err(|_| {
                    Error::new(format!(
                        "--timeout {value}: the value must be a whole number of seconds"
                    ))
                })?;
                options.timeout = Some(Duration::from_secs(seconds));
            }
            Long(name)
                if subcommand == Some(Subcommand::Up)
                    && specs.iter().any(|spec| spec.name == name) =>
            {
                let name = name.to_string();
                let value = parser.value().map_err(|e| usage_error(e.to_string()))?;
                options.layer.values.insert(name, value.to_string_lossy().into_owned());
            }
            Value(word) if subcommand.is_none() => {
                subcommand = Some(match word.to_str() {
                    Some("up") => Subcommand::Up,
                    Some("status") => Subcommand::Status,
                    Some("stop") => Subcommand::Stop,
                    _ => return Err(usage_error(format!("unknown command {word:?}"))),
                });
            }
            other => return Err(usage_error(other.unexpected().to_string())),
        }
    }
    let subcommand = subcommand.ok_or_else(|| usage_error("no command given".to_string()))?;
    Ok((root, subcommand, options))
}

/// Reads the user's default options of `up` from `words`, the command-line
/// words that the config file lists, with the parser of the command line.
/// Fails for an option that is not a saved option of `up`.
fn parse_defaults(
    words: &[String],
    specs: &[&Spec],
    components: &[Component],
) -> Result<Layer, Error> {
    let args = [&["up".to_string()], words].concat();
    let (_, subcommand, options) = parse(&args, specs)?;
    let one_run = [
        ("--help", subcommand == Subcommand::Help),
        ("--wait", options.wait),
        ("--timeout", options.timeout.is_some()),
    ];
    if let Some((option, _)) = one_run.iter().find(|(_, given)| *given) {
        return Err(Error::new(format!(
            "{option} is an option for one run, and cannot be a default"
        )));
    }
    options.check_names(components)?;
    Ok(options.layer)
}

fn print(out: &mut dyn Write, text: &str) -> Result<(), Error> {
    out.write_all(text.as_bytes())
        .map_err(|e| Error::new(format!("cannot write output: {e}")))
}

/// What a hook can ask of the engine while the hook runs.
pub struct Helpers<'a> {
    instance: &'a Instance<'a>,
}

impl Helpers<'_> {
    /// Starts `command`, a program and its arguments, in the background as a
    /// process of the instance, in the group of the component `component`.
    /// The process runs in the worktree's root, and its output replaces the
    /// component's log file. Its environment is the caller's, without the
    /// variables that the settings declare for removal, then the settings'
    /// environment, then their secret environment. Returns the process id.
    pub fn start_process(&self, component: &str, command: &[String]) -> Result<u32, Error> {
        let instance = self.instance;
        let logs = instance.dir.join("logs");
        std::fs::create_dir_all(&logs)
            .map_err(|e| Error::new(format!("cannot create {}: {e}", logs.display())))?;
        let env = instance.environment.borrow().for_process(instance.env);
        instance.containment.start(&Start {
            identity: &instance.identity,
            component,
            command,
            env: &env,
            cwd: &instance.root,
            log: &logs.join(format!("{component}.log")),
        })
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

    /// The number of the port `label` of the component `component`, or
    /// `None` when the instance has given that port no number. The answer is
    /// the same in every hook of a run.
    ///
    /// During `up`, fails when no component has the name, and when the
    /// component is on and does not declare the label; the error lists the
    /// valid names or labels. For a component that is off, and in every other
    /// command, returns the number that the instance saved, or `None`.
    pub fn port(&self, component: &str, label: &str) -> Result<Option<u16>, Error> {
        self.instance.ports.borrow().port(component, label)
    }

    /// The ports that the component `component` uses in this run, by label:
    /// its declared ports, without those that a configure hook that already
    /// ran marked unused. A component that is off uses none.
    ///
    /// During `up`, fails when no component has the name. In every other
    /// command, returns the ports that the component used in the last `up`.
    pub fn ports_in_use(&self, component: &str) -> Result<BTreeMap<String, u16>, Error> {
        self.instance.ports.borrow().in_use(component)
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

/// Every component, in order. Never fails for a cycle, so that `stop` and
/// `status` work on components that `up` refuses.
fn every(components: &[Component]) -> Result<Vec<&Component>, Error> {
    order(&components.iter().collect::<Vec<_>>(), OnCycle::Break)
}

struct Instance<'a> {
    root: PathBuf,
    identity: String,
    dir: PathBuf,
    /// The instance directory, as a path from the root.
    relative_dir: PathBuf,
    /// The user's default options of `up`.
    defaults: Layer,
    env: &'a BTreeMap<String, String>,
    /// What the settings of the run say about the environment. Empty until a
    /// configure hook has run.
    environment: RefCell<Environment>,
    containment: &'a dyn Containment,
    clock: &'a dyn Clock,
    port_is_free: &'a dyn Fn(u16) -> bool,
    /// What the port lookups of the hooks read.
    ports: RefCell<View>,
}

impl Instance<'_> {
    fn ports_file(&self) -> PathBuf {
        self.dir.join("ports.json")
    }

    /// Makes the port lookups read the ports that the instance saved. A file
    /// that cannot be read holds no ports here, so that a command that needs
    /// no port still works.
    fn read_saved_ports(&self) {
        let saved = Ports::load(&self.ports_file()).unwrap_or_default();
        *self.ports.borrow_mut() = View::saved(saved);
    }

    /// Gives every declared port of `ordered`, the components that are on, a
    /// number, and makes the port lookups read the ports of this run.
    /// `settings` are the settings before the configure hooks.
    fn assign_ports(
        &self,
        components: &[Component],
        ordered: &[&Component],
        settings: &Data,
    ) -> Result<(), Error> {
        let saved = Ports::load(&self.ports_file())?;
        let declared: Vec<Declared> = ordered
            .iter()
            .map(|component| Declared { component: &component.name, labels: &component.ports })
            .collect();
        let default = DefaultMapper { is_free: self.port_is_free };
        let ports = ports::assign(&declared, &saved, None, &default, settings)?;
        let names: Vec<&str> = components.iter().map(|component| component.name.as_str()).collect();
        *self.ports.borrow_mut() = View::of_run(ports, &names, &declared);
        Ok(())
    }

    /// The components of `ordered` that `up` is about to start: those with a
    /// start hook that are not running.
    fn about_to_start<'c>(
        &self,
        ordered: &[&'c Component],
        context: &Data,
        with_processes: &[String],
    ) -> Result<Vec<&'c Component>, Error> {
        let mut starting = Vec::new();
        for component in ordered {
            if component.start.is_some() && !self.is_running(component, context, with_processes)? {
                starting.push(*component);
            }
        }
        Ok(starting)
    }

    fn options_file(&self) -> PathBuf {
        self.dir.join("options.json")
    }

    fn state_file(&self) -> PathBuf {
        self.dir.join("state.json")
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
    #[allow(dead_code)] // Called once `up` plans a rerun (mb-dq5.6).
    fn settings_for_restart_value(&self, settings: &Data) -> Data {
        self.environment.borrow().with_fingerprints(settings)
    }

    fn call(&self, hook: &Hook, argument: &Data) -> Result<Data, Error> {
        hook.call(&Helpers { instance: self }, argument)
    }

    /// Whether `component` is on for a run with `options`.
    fn is_on(&self, component: &Component, options: &Layer) -> Result<bool, Error> {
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
    fn settings(&self, options: Data) -> Data {
        json!({
            "root": self.root.to_string_lossy(),
            "instance_dir": self.dir.to_string_lossy(),
            "identity": self.identity,
            "options": options,
        })
    }

    /// Runs the configure hooks of `ordered`, in order, over `settings`.
    fn configure(&self, ordered: &[&Component], mut settings: Data) -> Result<Data, Error> {
        for component in ordered {
            let Some(configure) = &component.configure else { continue };
            let before = settings;
            settings = self.call(configure, &before)?;
            self.ports.borrow_mut().take_marks(&component.name, &before, &settings)?;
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
        }
        Ok(settings)
    }

    /// The names of the components that have a running process.
    fn with_processes(&self) -> Result<Vec<String>, Error> {
        let members = self.containment.members(&self.identity)?;
        Ok(members.into_iter().filter_map(|member| member.component).collect())
    }

    /// Whether `component` is running: what its status hook says, or, for a
    /// component without one, whether it has a process.
    fn is_running(
        &self,
        component: &Component,
        context: &Data,
        with_processes: &[String],
    ) -> Result<bool, Error> {
        let Some(hook) = &component.status else {
            return Ok(with_processes.contains(&component.name));
        };
        let record = self.call(hook, context)?;
        match record.get("state").and_then(Data::as_str) {
            Some("running") => Ok(true),
            Some("stopped") => Ok(false),
            _ => Err(Error::new(format!(
                "component {}: the status hook must return a record whose state is \
                 \"running\" or \"stopped\", and it returned {record}",
                component.name
            ))),
        }
    }

    fn up(
        &self,
        components: &[Component],
        options: &Options,
        out: &mut dyn Write,
    ) -> Result<(), Error> {
        options.check_names(components)?;
        self.read_saved_ports();
        let options_file = self.options_file();
        let last = Layer::load(&options_file)?;
        let saved = last.under(&options.layer);
        for argument in self.defaults.kept_under(&saved).arguments() {
            print(out, &format!("from the config file: {argument}\n"))?;
        }
        for argument in last.kept_under(&options.layer).arguments() {
            print(out, &format!("from the last up: {argument}\n"))?;
        }
        let specs: Vec<&Spec> =
            components.iter().flat_map(|component| &component.options).collect();
        let resolved = declared(&specs).under(&self.defaults).under(&saved);
        let mut on: Vec<&Component> = Vec::new();
        for component in components {
            if self.is_on(component, &resolved)? {
                on.push(component);
            }
        }
        let ordered = order(&on, OnCycle::Fail)?;
        let mut settings = self.settings(resolved.to_data());
        settings[ENV] = json!({});
        settings[SECRET_ENV] = json!({});
        settings[ENV_REMOVE] = json!({ "names": [], "prefixes": [] });
        self.assign_ports(components, &ordered, &settings)?;
        let settings = self.configure(&ordered, settings)?;
        let context = json!({ "settings": settings, "state": null });

        let with_processes = self.with_processes()?;
        let starting = self.about_to_start(&ordered, &context, &with_processes)?;
        let starting: Vec<&str> = starting.iter().map(|component| component.name.as_str()).collect();
        self.ports.borrow().check_free(&starting, self.port_is_free)?;
        std::fs::create_dir_all(&self.dir)
            .map_err(|e| Error::new(format!("cannot create {}: {e}", self.dir.display())))?;
        ignore_instance_dir(&self.root, &self.relative_dir, self.env)?;
        self.save(&options_file, &saved.to_data())?;
        self.save(&self.ports_file(), &self.ports.borrow().ports().to_data())?;
        self.write_environment_file()?;
        if components.is_empty() {
            print(out, "nothing to start: no components are defined\n")?;
        }

        // The time from which the limit of each component's readiness is
        // measured: the start of the component, or, for a component that this
        // run does not start, the time at which the starts begin.
        let timeout = options.timeout.unwrap_or(DEFAULT_TIMEOUT);
        let begun = self.clock.now();
        let mut since: BTreeMap<&str, Duration> =
            ordered.iter().map(|component| (component.name.as_str(), begun)).collect();
        let mut started = serde_json::Map::new();
        // A failure of a start or of a wait does not keep the state of the
        // components that did start from being saved.
        let outcome = self.start(
            &ordered,
            &context,
            &starting,
            timeout,
            &mut started,
            &mut since,
            out,
        );

        let state = json!({ "components": started });
        self.save(&self.state_file(), &state)?;
        outcome?;

        if options.wait {
            self.wait_until_ready(&ordered, timeout, &context, &started, &since)?;
        }
        Ok(())
    }

    /// Starts each of `ordered` that `starting` names, in order, once each component that it comes after is ready. Adds the
    /// state of each component that it starts to `started`, and the time of
    /// the start to `since`.
    #[allow(clippy::too_many_arguments)]
    fn start<'c>(
        &self,
        ordered: &[&'c Component],
        context: &Data,
        starting: &[&str],
        timeout: Duration,
        started: &mut serde_json::Map<String, Data>,
        since: &mut BTreeMap<&'c str, Duration>,
        out: &mut dyn Write,
    ) -> Result<(), Error> {
        for component in ordered {
            let Some(start) = &component.start else { continue };
            if !starting.contains(&component.name.as_str()) {
                print(out, &format!("{}: already running\n", component.name))?;
                continue;
            }
            let earlier: Vec<&Component> = ordered
                .iter()
                .copied()
                .filter(|other| component.comes_after(other))
                .collect();
            self.wait_until_ready(&earlier, timeout, context, started, since)?;
            let state = self.call(start, context)?;
            started.insert(component.name.clone(), state);
            since.insert(&component.name, self.clock.now());
            print(out, &format!("{}: started\n", component.name))?;
        }
        Ok(())
    }

    /// Waits until each of `components` is ready. A component without a
    /// ready hook is ready. Fails when a component is not ready once `timeout`
    /// has passed since the component's time in `since`.
    fn wait_until_ready(
        &self,
        components: &[&Component],
        timeout: Duration,
        context: &Data,
        started: &serde_json::Map<String, Data>,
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
            let state = started.get(name).cloned().unwrap_or(Data::Null);
            let mut context = context.clone();
            context["state"] = state;
            match self.call(ready, &context)? {
                Data::Bool(ready) => Ok(ready),
                other => Err(Error::new(format!(
                    "component {name}: the ready hook must return true or false, and it \
                     returned {other}"
                ))),
            }
        })
    }

    fn status(&self, components: &[Component], out: &mut dyn Write) -> Result<(), Error> {
        self.read_saved_ports();
        let with_processes = self.with_processes()?;
        let context = json!({ "settings": self.settings(json!({})), "state": null });
        print(out, &format!("instance {}\n", self.identity))?;
        for component in every(components)? {
            if component.only_configures() {
                continue;
            }
            let running = self.is_running(component, &context, &with_processes)?;
            let state = if running { "running" } else { "stopped" };
            print(out, &format!("{}: {state}\n", component.name))?;
        }
        Ok(())
    }

    fn stop(&self, components: &[Component], out: &mut dyn Write) -> Result<(), Error> {
        self.read_saved_ports();
        let context =
            json!({ "settings": self.settings(json!({})), "state": null, "down": false });
        // A stop hook that fails does not keep the rest from stopping.
        let mut failure = None;
        for component in every(components)?.into_iter().rev() {
            if let Some(stop) = &component.stop
                && let Err(error) = self.call(stop, &context)
            {
                failure.get_or_insert(error);
            }
        }
        self.containment.stop(&self.identity, None, STOP_GRACE)?;
        if let Some(error) = failure {
            return Err(error);
        }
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
