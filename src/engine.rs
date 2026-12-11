//! The engine: parses a command line and carries the command out.

use std::collections::BTreeMap;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::Duration;

use crate::containment::{Containment, Start};
use crate::worktree::{INSTANCE_DIR, ignore_instance_dir};
use crate::{Error, identity_for_root};

/// How long `stop` waits between asking a process to exit and killing it.
const STOP_GRACE: Duration = Duration::from_secs(10);

pub const USAGE: &str = "\
Usage: berth [--root PATH] COMMAND

Commands:
  up      Start the instance of the worktree in the background
  status  Show which components are running
  stop    Stop every process of the instance, and keep its files

Options:
  --root PATH  Act on the worktree at PATH, not the one that contains the
               current directory
  -h, --help   Print this help
";

/// A named part of an instance.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Component {
    name: String,
    command: Vec<String>,
}

impl Component {
    /// A component that is one process: `command` is the program and its
    /// arguments, run in the worktree's root.
    pub fn process(name: impl Into<String>, command: Vec<String>) -> Component {
        Component { name: name.into(), command }
    }
}

/// One run of berth.
pub struct Invocation<'a> {
    /// The command-line arguments, without the program's name.
    pub args: &'a [String],
    /// The root of the worktree that contains the current directory, or
    /// `None` when the current directory is in no worktree. A leading
    /// `--root PATH` in `args` takes its place.
    pub root: Option<&'a Path>,
    /// The components of the instance.
    pub components: &'a [Component],
    /// The caller's environment, which the instance's processes inherit.
    pub env: &'a BTreeMap<String, String>,
    pub containment: &'a dyn Containment,
    /// Receives everything that the command prints.
    pub out: &'a mut dyn Write,
}

enum Subcommand {
    Up,
    Status,
    Stop,
    Help,
}

/// Runs one berth command. Never reads standard input. On failure, returns
/// one error whose message is written for the person who ran the command.
pub fn run(invocation: Invocation) -> Result<(), Error> {
    let (root_option, subcommand) = parse(invocation.args)?;
    if let Subcommand::Help = subcommand {
        return print(invocation.out, USAGE);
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
    let instance = Instance {
        identity: identity_for_root(&root),
        dir: root.join(INSTANCE_DIR),
        root,
        components: invocation.components,
        env: invocation.env,
        containment: invocation.containment,
    };
    match subcommand {
        Subcommand::Up => instance.up(invocation.out),
        Subcommand::Status => instance.status(invocation.out),
        Subcommand::Stop => instance.stop(invocation.out),
        Subcommand::Help => unreachable!("handled above"),
    }
}

fn parse(args: &[String]) -> Result<(Option<PathBuf>, Subcommand), Error> {
    use lexopt::prelude::*;

    let usage_error = |message: String| Error::new(format!("{message} (see berth --help)"));
    let mut parser = lexopt::Parser::from_args(args);
    let mut root = None;
    let mut subcommand = None;
    while let Some(arg) = parser.next().map_err(|e| usage_error(e.to_string()))? {
        match arg {
            Long("root") if subcommand.is_none() => {
                let path = parser.value().map_err(|e| usage_error(e.to_string()))?;
                root = Some(PathBuf::from(path));
            }
            Short('h') | Long("help") => return Ok((root, Subcommand::Help)),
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
    Ok((root, subcommand))
}

fn print(out: &mut dyn Write, text: &str) -> Result<(), Error> {
    out.write_all(text.as_bytes())
        .map_err(|e| Error::new(format!("cannot write output: {e}")))
}

struct Instance<'a> {
    root: PathBuf,
    identity: String,
    dir: PathBuf,
    components: &'a [Component],
    env: &'a BTreeMap<String, String>,
    containment: &'a dyn Containment,
}

impl Instance<'_> {
    fn state_file(&self) -> PathBuf {
        self.dir.join("state.json")
    }

    fn log_file(&self, component: &Component) -> PathBuf {
        self.dir.join("logs").join(format!("{}.log", component.name))
    }

    /// The names of the components that have a running process.
    fn running(&self) -> Result<Vec<String>, Error> {
        let members = self.containment.members(&self.identity)?;
        Ok(members.into_iter().filter_map(|member| member.component).collect())
    }

    fn up(&self, out: &mut dyn Write) -> Result<(), Error> {
        let running = self.running()?;
        let logs = self.dir.join("logs");
        std::fs::create_dir_all(&logs)
            .map_err(|e| Error::new(format!("cannot create {}: {e}", logs.display())))?;
        ignore_instance_dir(&self.root)?;
        if self.components.is_empty() {
            print(out, "nothing to start: no components are defined\n")?;
        }

        let mut started = serde_json::Map::new();
        for component in self.components {
            if running.contains(&component.name) {
                print(out, &format!("{}: already running\n", component.name))?;
                continue;
            }
            let pid = self.containment.start(&Start {
                identity: &self.identity,
                component: &component.name,
                command: &component.command,
                env: self.env,
                cwd: &self.root,
                log: &self.log_file(component),
            })?;
            started.insert(component.name.clone(), serde_json::json!({ "pid": pid }));
            print(out, &format!("{}: started\n", component.name))?;
        }

        let state = serde_json::json!({ "components": started });
        let state_file = self.state_file();
        std::fs::write(&state_file, format!("{state:#}\n"))
            .map_err(|e| Error::new(format!("cannot write {}: {e}", state_file.display())))
    }

    fn status(&self, out: &mut dyn Write) -> Result<(), Error> {
        let running = self.running()?;
        print(out, &format!("instance {}\n", self.identity))?;
        for component in self.components {
            let state = if running.contains(&component.name) { "running" } else { "stopped" };
            print(out, &format!("{}: {state}\n", component.name))?;
        }
        Ok(())
    }

    fn stop(&self, out: &mut dyn Write) -> Result<(), Error> {
        self.containment.stop(&self.identity, None, STOP_GRACE)?;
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
