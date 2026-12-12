//! The command line: the usage text, the options that berth itself has, and
//! the parser.

use std::path::PathBuf;
use std::time::Duration;

use crate::component::{Component, no_such_component};
use crate::options::{OptionSet, Spec};
use crate::{Error, memory};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Subcommand {
    Up,
    Status,
    Stop,
    Down,
    Logs,
    Restart,
    List,
    Help,
}

impl Subcommand {
    /// Whether the command acts on the components that loaded when a file of
    /// a configuration layer is broken, and reports the failure afterward. Every
    /// other command fails with the failure before it does anything. A
    /// command that stops or removes an instance goes on, so that a broken
    /// file never keeps an instance running.
    pub fn goes_on_without_broken_files(self) -> bool {
        matches!(self, Subcommand::Stop | Subcommand::Down)
    }

    /// Whether the command acts on the instance of a root that no longer
    /// exists: its processes outlive the directory, and these commands show
    /// and stop them.
    pub fn acts_on_a_deleted_root(self) -> bool {
        matches!(self, Subcommand::Status | Subcommand::Stop | Subcommand::Down)
    }
}

/// An option that berth itself has.
struct CoreOption {
    /// The option without its dashes.
    name: &'static str,
    /// The command that takes the option, or `None` for an option that the
    /// parser handles by itself.
    of: Option<Subcommand>,
    /// Whether `up` saves the option for the next `up`. An option that is not
    /// saved is an option for one run, and cannot be a default.
    saved: bool,
    takes: Takes,
}

/// What an option takes from the command line, and how it enters the
/// options.
enum Takes {
    Nothing(fn(&mut Options)),
    /// The word that follows the option.
    Value(fn(&mut Options, &str) -> Result<(), Error>),
    /// The parser handles the option by itself.
    Special,
}

/// Defines [`USAGE`] and the table of the options of berth from one list, so
/// that an option has its name, its command, whether it is saved, how it is
/// read, and its help in one place.
///
/// Each section has the heading that the usage text prints, the command
/// that takes the section's options, and whether `up` saves them. Each
/// option has its name, what it takes, and its lines of the usage text.
macro_rules! usage_and_options {
    (
        $head:literal
        $(
            section $heading:literal, $of:expr, saved: $saved:literal {
                $( $name:literal, $takes:expr, $text:literal; )*
            }
        )*
    ) => {
        pub const USAGE: &str = concat!($head, $( $heading, $( $text, )* )*);

        const OPTIONS: &[CoreOption] = &[
            $( $( CoreOption { name: $name, of: $of, saved: $saved, takes: $takes }, )* )*
        ];
    };
}

usage_and_options! {
"\
Usage: berth [--worktree PATH | --id IDENTITY] COMMAND [OPTIONS]

Commands:
  up      Start the instance of the worktree in the background
  status  Show the instance: the state, readiness, ports, and log of each
          component that is on or still runs, and every process that stop
          would kill
  stop    Stop every process of the instance, and keep its files
  down    Stop the instance and delete its directory: its saved options,
          its ports, its logs, and its data
  logs NAME
          Print the end of the log of the component NAME
  restart NAME
          Stop and start the component NAME, with the options that the
          instance saved, and leave the other components as they are
  list    List the instances of the repository of the worktree, one line for
          each: its identity, its worktree, and running with the names of
          its components, or stopped. An instance is listed from its first
          up until down, also when its worktree is deleted
"
    section "\nOptions of up, which the instance saves for the next up:\n", Some(Subcommand::Up), saved: true {
        "with", Takes::Value(|options, value| options.saved.add_with(value)), "  --with NAME[:VERSION]  Turn on the component NAME
";
        "without",
        Takes::Value(|options, value| {
            options.saved.add_without(value);
            Ok(())
        }),
        "  --without NAME         Turn off the component NAME
";
        "memory-limit",
        Takes::Value(|options, value| {
            memory::parse(value)?;
            options.saved.values.insert(memory::OPTION.to_string(), value.to_string());
            Ok(())
        }),
        "  --memory-limit SIZE    Limit the memory of the whole instance to SIZE: a
                         number of bytes, or a number with K, M, G, or T, such
                         as 4G. Where berth cannot limit the whole instance,
                         up says so. none removes the limit
";
    }
    section "\nOptions of up, for one run:\n", Some(Subcommand::Up), saved: false {
        "wait", Takes::Nothing(|options| options.wait = true), "  --wait                 Return only when every component is ready
";
        "timeout",
        Takes::Value(|options, value| {
            let seconds: u64 = value.parse().map_err(|_| {
                Error::new(format!("--timeout {value}: the value must be a whole number of seconds"))
            })?;
            options.timeout = Some(Duration::from_secs(seconds));
            Ok(())
        }),
        "  --timeout SECONDS      Fail when a component is not ready SECONDS after it
                         started (default 300); the component is left running
";
    }
    section "\nOptions of status:\n", Some(Subcommand::Status), saved: false {
        "json", Takes::Nothing(|options| options.json = true), "  --json                 Print one JSON object with the fields identity,
                         root, instance_dir, layers (the configuration layers
                         that apply, each with kind, name, and config_file),
                         components (by name, each with state, ready, ports,
                         log, and extra, which holds the other fields of its
                         status hook), ports (by
                         component and label, each with port, source, and
                         in_use), and processes (each with pid and
                         component). The number of a port is at
                         .ports.COMPONENT.LABEL.port
";
    }
    section "\nOptions of logs:\n", Some(Subcommand::Logs), saved: false {
        "tail",
        Takes::Value(|options, value| {
            options.tail = Some(value.parse().map_err(|_| {
                Error::new(format!("--tail {value}: the value must be a whole number of lines"))
            })?);
            Ok(())
        }),
        "  --tail LINES           Print the last LINES lines (default 200)
";
        "follow", Takes::Nothing(|options| options.follow = true), "  --follow               Go on printing what the log gains, until the
                         component stops
";
    }
    section "\nOptions of list:\n", Some(Subcommand::List), saved: false {
        "all", Takes::Nothing(|options| options.all = true), "  --all                  List the instances of every repository. Works
                         outside a worktree
";
        "json", Takes::Nothing(|options| options.json = true), "  --json                 Print one JSON array with one object for each
                         instance, with the fields identity, root,
                         instance_dir, state (running or stopped), components
                         (the names of those that run), and processes (each
                         with pid and component)
";
    }
    section "\nOptions:\n", None, saved: false {
        "worktree", Takes::Special, "  --worktree PATH  Act on the worktree at PATH, not the one that contains
                   the current directory. status, stop, and down also act
                   on the instance of a PATH that was deleted
";
        "id", Takes::Special, "  --id IDENTITY    Act on the instance with the identity IDENTITY, as berth
                   list prints it, from any directory, also when its
                   worktree was deleted. Not together with --worktree
";
        "help", Takes::Special, "  -h, --help       Print this help
";
    }
}

/// Whether berth itself has an option with the name `name`. A component
/// cannot add an option with such a name.
pub(crate) fn is_core_option(name: &str) -> bool {
    OPTIONS.iter().any(|option| option.name == name)
}

/// The options of `up` and the argument of `restart`, as the command line
/// gave them.
#[derive(Default)]
pub(crate) struct Options {
    /// The options that `up` saves. An option for one run is a field beside
    /// this one, and so is never saved.
    pub saved: OptionSet,
    /// Whether `--wait` was given.
    pub wait: bool,
    /// The value of `--timeout`, when it was given.
    pub timeout: Option<Duration>,
    /// The component that `restart` or `logs` names.
    pub component: Option<String>,
    /// The value of `--tail`, when `logs` got it.
    pub tail: Option<usize>,
    /// Whether `logs` got `--follow`.
    pub follow: bool,
    /// Whether `status` or `list` got `--json`.
    pub json: bool,
    /// Whether `list` got `--all`.
    pub all: bool,
    /// The options for one run that were given, by name.
    one_run: Vec<&'static str>,
}

impl Options {
    /// Fails when an option names a component that is not in `components`.
    pub fn check_names(&self, components: &[Component]) -> Result<(), Error> {
        let with = self.saved.with.iter().map(|(name, _)| ("--with", name));
        let without = self.saved.without.iter().map(|name| ("--without", name));
        for (option, name) in with.chain(without) {
            if !components.iter().any(|component| &component.name == name) {
                let said = format!("{option}: no component has the name \"{name}\"");
                return Err(no_such_component(&said, components));
            }
        }
        Ok(())
    }
}

/// The options before the command, which say which instance the command acts
/// on.
#[derive(Default)]
pub(crate) struct LeadingOptions {
    /// The value of `--worktree`.
    pub worktree: Option<PathBuf>,
    /// The value of `--id`.
    pub id: Option<String>,
}

/// The values of the `--worktree` and the `--id` that the command line `args`
/// has before its command. Reads only as far as the command, so it needs to
/// know no option that a component adds.
pub(crate) fn leading_options(args: &[String]) -> LeadingOptions {
    let mut parser = lexopt::Parser::from_args(args);
    let mut leading = LeadingOptions::default();
    while let Ok(Some(lexopt::Arg::Long(option @ ("worktree" | "id")))) = parser.next() {
        let is_id = option == "id";
        let Ok(value) = parser.value() else { break };
        if is_id {
            leading.id = Some(value.to_string_lossy().into_owned());
        } else {
            leading.worktree = Some(PathBuf::from(value));
        }
    }
    leading
}

/// Reads the command line `args`: the command and its options. Each
/// `--worktree` and `--id` before the command is read past:
/// [`leading_options`] gives their values. `specs` are the options that
/// components and the port mapper add to `up`.
pub(crate) fn parse(
    args: &[String],
    specs: &[&Spec],
) -> Result<(Subcommand, Options), Error> {
    use lexopt::prelude::*;

    let usage_error = |message: String| Error::new(format!("{message} (see berth --help)"));
    let mut parser = lexopt::Parser::from_args(args);
    let mut subcommand = None;
    let mut options = Options::default();
    while let Some(arg) = parser.next().map_err(|e| usage_error(e.to_string()))? {
        match arg {
            Long("worktree" | "id") if subcommand.is_none() => {
                parser.value().map_err(|e| usage_error(e.to_string()))?;
            }
            Short('h') | Long("help") => return Ok((Subcommand::Help, options)),
            Long(name) => {
                let name = name.to_string();
                let core = OPTIONS
                    .iter()
                    .find(|option| option.name == name && option.of.is_some() && option.of == subcommand);
                let mut value = || -> Result<String, Error> {
                    let value = parser.value().map_err(|e| usage_error(e.to_string()))?;
                    Ok(value.to_string_lossy().into_owned())
                };
                match core.map(|option| (option, &option.takes)) {
                    Some((option, takes)) => {
                        match takes {
                            Takes::Nothing(set) => set(&mut options),
                            Takes::Value(set) => set(&mut options, &value()?)?,
                            Takes::Special => unreachable!("the parser handled the option"),
                        }
                        if !option.saved {
                            options.one_run.push(option.name);
                        }
                    }
                    None if subcommand == Some(Subcommand::Up)
                        && specs.iter().any(|spec| spec.name == name) =>
                    {
                        let value = value()?;
                        options.saved.values.insert(name, value);
                    }
                    None => return Err(usage_error(Long(&name).unexpected().to_string())),
                }
            }
            Value(word) if subcommand.is_none() => {
                subcommand = Some(match word.to_str() {
                    Some("up") => Subcommand::Up,
                    Some("status") => Subcommand::Status,
                    Some("stop") => Subcommand::Stop,
                    Some("down") => Subcommand::Down,
                    Some("logs") => Subcommand::Logs,
                    Some("restart") => Subcommand::Restart,
                    Some("list") => Subcommand::List,
                    _ => return Err(usage_error(format!("unknown command {word:?}"))),
                });
            }
            Value(name)
                if matches!(subcommand, Some(Subcommand::Restart | Subcommand::Logs))
                    && options.component.is_none() =>
            {
                options.component = Some(name.to_string_lossy().into_owned());
            }
            other => return Err(usage_error(other.unexpected().to_string())),
        }
    }
    let subcommand = subcommand.ok_or_else(|| usage_error("no command given".to_string()))?;
    if subcommand == Subcommand::Restart && options.component.is_none() {
        return Err(usage_error("restart: name the component to restart".to_string()));
    }
    if subcommand == Subcommand::Logs && options.component.is_none() {
        return Err(usage_error("logs: name the component whose log to print".to_string()));
    }
    Ok((subcommand, options))
}

/// Reads the user's default options of `up` from `words`, the command-line
/// words that the config file lists, with the parser of the command line.
/// Fails for an option that is not a saved option of `up`.
pub(crate) fn parse_defaults(
    words: &[String],
    specs: &[&Spec],
    components: &[Component],
) -> Result<OptionSet, Error> {
    let args = [&["up".to_string()], words].concat();
    let (subcommand, options) = parse(&args, specs)?;
    let help = (subcommand == Subcommand::Help).then_some("help");
    // The first in the order of the usage text.
    let given = OPTIONS.iter().map(|option| option.name).find(|name| options.one_run.contains(name));
    if let Some(option) = help.or(given) {
        return Err(Error::new(format!(
            "--{option} is an option for one run, and cannot be a default"
        )));
    }
    options.check_names(components)?;
    Ok(options.saved)
}
