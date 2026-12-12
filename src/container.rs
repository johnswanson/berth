//! Containers: how berth runs the container program, what a container
//! definition holds, and the command lines that carry out the container
//! rules. The hooks that use them are the `container_*` functions of
//! [`crate::Helpers`].

use std::collections::BTreeMap;
use std::io::{BufRead, BufReader};
use std::process::{Command, Stdio};

use serde_json::json;

use crate::Error;
use crate::component::{Data, RunState};

/// The container program that berth runs unless the config file names
/// another.
pub(crate) const DEFAULT_PROGRAM: &str = "docker";

/// What a command printed, and whether it succeeded.
#[derive(Debug, Clone, Default)]
pub struct Output {
    /// Whether the command exited with the status 0.
    pub success: bool,
    pub stdout: String,
    pub stderr: String,
}

/// Runs the command lines of the container program, and the command line
/// of `curl` that fetches end-of-life data. A test replaces the machine's
/// runner with one that records the commands.
pub trait Runner {
    /// Runs `command`, a program and its arguments, and waits for it to end.
    /// Fails only when the program cannot be run.
    fn run(&self, command: &[String]) -> Result<Output, Error>;

    /// Runs `command`, and calls `line` with each line that the command
    /// writes to its output or to its errors, as the command writes it. A
    /// line holds its line end. Returns whether the command succeeded, once
    /// it has ended. Fails when the program cannot be run, and with the first
    /// error that `line` returns.
    fn stream(
        &self,
        command: &[String],
        line: &mut dyn FnMut(&str) -> Result<(), Error>,
    ) -> Result<bool, Error>;
}

/// The runner of the machine: it runs each command as a process, with the
/// environment `env` and nothing else.
pub(crate) struct System<'a> {
    pub env: &'a BTreeMap<String, String>,
}

impl System<'_> {
    fn command(&self, command: &[String]) -> Command {
        let mut process = Command::new(&command[0]);
        process.args(&command[1..]).env_clear().envs(self.env).stdin(Stdio::null());
        process
    }
}

/// The program that berth fetches a page of the web with.
pub(crate) const FETCH_PROGRAM: &str = "curl";

/// The command line that prints the page at `url`, and fails when the server
/// does not answer with the page.
pub(crate) fn fetch(url: &str) -> Vec<String> {
    [FETCH_PROGRAM, "--fail", "--silent", "--show-error", "--location", "--max-time", "30", url]
        .map(str::to_string)
        .to_vec()
}

/// The error for a program that cannot be run.
fn cannot_run(command: &[String], error: std::io::Error) -> Error {
    let program = &command[0];
    if program == FETCH_PROGRAM {
        return Error::new(format!("cannot run {program}: {error}"));
    }
    Error::new(format!(
        "cannot run {program}: {error} (berth runs containers with this program; the field \
         \"container_program\" of the config file names another)"
    ))
}

impl Runner for System<'_> {
    fn run(&self, command: &[String]) -> Result<Output, Error> {
        let output = self.command(command).output().map_err(|e| cannot_run(command, e))?;
        Ok(Output {
            success: output.status.success(),
            stdout: String::from_utf8_lossy(&output.stdout).into_owned(),
            stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
        })
    }

    fn stream(
        &self,
        command: &[String],
        line: &mut dyn FnMut(&str) -> Result<(), Error>,
    ) -> Result<bool, Error> {
        let fail = |e: std::io::Error| cannot_run(command, e);
        let (reader, writer) = std::io::pipe().map_err(fail)?;
        let mut child = {
            // The command holds the writing end of the pipe, and is dropped
            // here so that the pipe ends when the process does.
            let mut process = self.command(command);
            process.stdout(writer.try_clone().map_err(fail)?).stderr(writer);
            process.spawn().map_err(fail)?
        };
        let mut reader = BufReader::new(reader);
        let mut bytes = Vec::new();
        let outcome = loop {
            bytes.clear();
            match reader.read_until(b'\n', &mut bytes) {
                Ok(0) => break Ok(()),
                Ok(_) => {
                    if let Err(error) = line(&String::from_utf8_lossy(&bytes)) {
                        break Err(error);
                    }
                }
                Err(e) => break Err(Error::new(format!("cannot read the output of {}: {e}", command[0]))),
            }
        };
        if outcome.is_err() {
            let _ = child.kill();
        }
        let status = child.wait().map_err(fail)?;
        outcome.map(|()| status.success())
    }
}

/// How a container shows that it is ready.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub(crate) struct Ready {
    /// A command that succeeds when run in the container.
    pub exec: Option<Vec<String>>,
    /// The label of a port that accepts a connection.
    pub tcp: Option<String>,
}

impl Ready {
    /// Reads the `ready` field `data` of a definition. `None` when it is not
    /// a record with `exec`, a list of texts that is not empty, or `tcp`, a
    /// text, or both.
    fn read(data: &Data) -> Option<Ready> {
        let mut ready = Ready::default();
        for (check, value) in record(data)? {
            match (check.as_str(), value) {
                ("exec", Data::Array(words)) if !words.is_empty() => {
                    let words: Option<Vec<String>> =
                        words.iter().map(|word| word.as_str().map(str::to_string)).collect();
                    ready.exec = Some(words?);
                }
                ("tcp", Data::String(label)) => ready.tcp = Some(label.clone()),
                _ => return None,
            }
        }
        Some(ready)
    }

    /// The `ready` field of the definition `definition`, for a ready hook.
    /// `None` when the definition has no such field. Only the definition's
    /// `name` and `ready` are read.
    pub(crate) fn of(definition: &Data) -> Result<Option<Ready>, Error> {
        let name = name_of(definition)?;
        let Some(field) = definition.get("ready") else { return Ok(None) };
        match Ready::read(field) {
            Some(ready) => Ok(Some(ready)),
            None => Err(Error::new(format!(
                "container {name}: the field \"ready\" must be a record with \"exec\", a \
                 command to run in the container, which is a list of the program and its \
                 arguments, or \"tcp\", the label of a port of the container, or both"
            ))),
        }
    }

    /// The value of the label that records the check: a JSON record with
    /// the fields of a definition's `ready` field.
    fn label(&self) -> String {
        let mut record = serde_json::Map::new();
        if let Some(exec) = &self.exec {
            record.insert("exec".to_string(), json!(exec));
        }
        if let Some(tcp) = &self.tcp {
            record.insert("tcp".to_string(), json!(tcp));
        }
        Data::Object(record).to_string()
    }

    /// The check that the container with the labels `labels` was created
    /// with. No check when berth recorded none, which is so for a container
    /// that an earlier berth created, and when the record cannot be read.
    pub(crate) fn recorded(labels: &Data) -> Ready {
        let record = labels[READY].as_str().and_then(|text| serde_json::from_str(text).ok());
        record.and_then(|record: Data| Ready::read(&record)).unwrap_or_default()
    }
}

/// A container definition, checked.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Definition {
    pub name: String,
    /// The image without a version, such as `postgres`.
    pub image: String,
    /// The version when `--with NAME:VERSION` gives none.
    pub version: String,
    /// The product of endoflife.date whose data lists the supported
    /// versions, which the versions `oldest` and `latest` are chosen from.
    pub end_of_life: Option<String>,
    /// The port inside the container for each port label.
    pub ports: BTreeMap<String, u16>,
    pub env: BTreeMap<String, String>,
    /// The command of the container, in place of the image's own. Empty
    /// when the image's own command runs.
    pub command: Vec<String>,
    pub ready: Ready,
}

/// The fields of a definition, for a message.
const FIELDS: &str = "name, image, version, end_of_life, ports, env, command, ready";

/// The entries of `data` when it is a record. A table that Lua left empty
/// arrives as an empty list, and is an empty record here.
fn record(data: &Data) -> Option<Vec<(&String, &Data)>> {
    match data {
        Data::Object(entries) => Some(entries.iter().collect()),
        Data::Array(items) if items.is_empty() => Some(Vec::new()),
        _ => None,
    }
}

/// The name of the component that the definition `definition` is for. The
/// hooks that act on a container that exists need nothing else.
pub(crate) fn name_of(definition: &Data) -> Result<String, Error> {
    match definition.get("name") {
        Some(Data::String(name)) if !name.is_empty() => Ok(name.clone()),
        _ => Err(Error::new(
            "a container definition must be a record with a \"name\", the name of its component",
        )),
    }
}

impl Definition {
    /// Checks the definition `data`. An error names the container and the
    /// field.
    pub(crate) fn check(data: &Data) -> Result<Definition, Error> {
        let name = name_of(data)?;
        let fail = |message: String| Error::new(format!("container {name}: {message}"));
        let text = |field: &str, example: &str| match data.get(field) {
            Some(Data::String(text)) if !text.is_empty() => Ok(text.clone()),
            _ => Err(fail(format!("the field \"{field}\" must be text, such as \"{example}\""))),
        };
        let mut definition = Definition {
            image: text("image", "postgres")?,
            version: text("version", "17")?,
            end_of_life: None,
            ports: BTreeMap::new(),
            env: BTreeMap::new(),
            command: Vec::new(),
            ready: Ready::default(),
            name: name.clone(),
        };
        for (field, value) in record(data).unwrap_or_default() {
            match field.as_str() {
                "name" | "image" | "version" => {}
                "end_of_life" => definition.end_of_life = Some(text("end_of_life", "postgresql")?),
                "ports" => {
                    let wrong = || {
                        fail(
                            "the field \"ports\" must be a record from each port label to the \
                             number of the port inside the container, such as { port = 5432 }"
                                .to_string(),
                        )
                    };
                    for (label, port) in record(value).ok_or_else(wrong)? {
                        let port = port.as_u64().and_then(|port| u16::try_from(port).ok());
                        let port = port.filter(|port| *port > 0).ok_or_else(wrong)?;
                        definition.ports.insert(label.clone(), port);
                    }
                }
                "env" => {
                    let wrong = || {
                        fail(
                            "the field \"env\" must be a record from the names of variables to \
                             texts"
                                .to_string(),
                        )
                    };
                    for (variable, value) in record(value).ok_or_else(wrong)? {
                        let value = value.as_str().ok_or_else(wrong)?;
                        definition.env.insert(variable.clone(), value.to_string());
                    }
                }
                "command" => {
                    let words = value.as_array().map(|words| {
                        words.iter().map(|word| word.as_str().map(str::to_string)).collect()
                    });
                    definition.command = words.flatten().ok_or_else(|| {
                        fail(
                            "the field \"command\" must be a list of texts: the command of the \
                             container, in place of the image's own"
                                .to_string(),
                        )
                    })?;
                }
                "ready" => {
                    definition.ready = Ready::read(value).ok_or_else(|| {
                        fail(
                            "the field \"ready\" must be a record with \"exec\", a command to \
                             run in the container, which is a list of the program and its \
                             arguments, or \"tcp\", the label of a port of the container, or both"
                                .to_string(),
                        )
                    })?;
                }
                _ => {
                    return Err(fail(format!("unknown field \"{field}\" (the fields are: {FIELDS})")));
                }
            }
        }
        if let Some(label) = &definition.ready.tcp
            && !definition.ports.contains_key(label)
        {
            return Err(fail(format!(
                "the field \"ready\" names the port \"{label}\", and the field \"ports\" has no \
                 such label"
            )));
        }
        Ok(definition)
    }

    /// The version that a run with `settings` asks for: the version of the
    /// component's `--with NAME:VERSION` entry, or else the definition's.
    pub(crate) fn requested(&self, settings: &Data) -> String {
        let with = settings["options"]["with"].as_array();
        with.into_iter()
            .flatten()
            .find(|entry| entry["name"] == self.name.as_str())
            .and_then(|entry| entry["version"].as_str())
            .unwrap_or(&self.version)
            .to_string()
    }
}

/// The label that holds the identity of the instance.
const IDENTITY: &str = "berth.identity";
/// The label that holds the name of the component.
const COMPONENT: &str = "berth.component";
const IMAGE: &str = "berth.image";
/// The label that holds the version of the image that the container runs.
const VERSION: &str = "berth.version";
/// The label that holds the version as the developer asked for it.
const REQUESTED: &str = "berth.requested";
const PORTS: &str = "berth.ports";
/// The label that holds the readiness check of the definition that the
/// container was created from.
const READY: &str = "berth.ready";

/// What a run wants the container of a component to be.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Wanted {
    pub image: String,
    /// The version as the developer asked for it.
    pub requested: String,
    /// The version of the image to create the container from.
    pub version: String,
    /// For each port label, the port on the machine and the port inside the
    /// container.
    pub ports: BTreeMap<String, (u16, u16)>,
}

impl Wanted {
    /// The image with its version, as the container program names it.
    pub(crate) fn image_name(&self) -> String {
        format!("{}:{}", self.image, self.version)
    }

    fn ports_label(&self) -> String {
        let ports: Vec<String> = self
            .ports
            .iter()
            .map(|(label, (host, inside))| format!("{label}={host}:{inside}"))
            .collect();
        ports.join(",")
    }

    /// Says how the container with the labels `labels` differs from this in
    /// what a run must not change: its image, its version, or a port.
    /// `None` when it does not differ.
    pub(crate) fn difference(&self, labels: &Data) -> Option<String> {
        let label = |name: &str| labels[name].as_str().unwrap_or("");
        let said = |text: &str| match text {
            "" => "one that berth did not record".to_string(),
            text => text.to_string(),
        };
        if label(IMAGE) != self.image {
            return Some(format!(
                "the image {}, and this run asks for the image {}",
                said(label(IMAGE)),
                self.image
            ));
        }
        if label(REQUESTED) != self.requested && label(VERSION) != self.requested {
            return Some(format!(
                "the version {}, and this run asks for the version {}",
                said(label(VERSION)),
                self.requested
            ));
        }
        if label(PORTS) != self.ports_label() {
            return Some(format!(
                "the ports {}, and this run gives it the ports {} (each is LABEL=PORT ON THE \
                 MACHINE:PORT IN THE CONTAINER)",
                said(label(PORTS)),
                self.ports_label()
            ));
        }
        None
    }
}

/// The command lines of the container program `program` for the containers
/// of the instance `identity`. Each is the program and its arguments.
pub(crate) struct Commands<'a> {
    pub program: &'a str,
    pub identity: &'a str,
}

impl Commands<'_> {
    fn of(&self, arguments: &[&str]) -> Vec<String> {
        std::iter::once(self.program).chain(arguments.iter().copied()).map(str::to_string).collect()
    }

    /// Lists the containers of the component `component`, running or not,
    /// one to a line: the id, the state, and the image, with a tab between.
    pub(crate) fn find(&self, component: &str) -> Vec<String> {
        self.of(&[
            "ps",
            "--all",
            "--no-trunc",
            "--filter",
            &format!("label={IDENTITY}={}", self.identity),
            "--filter",
            &format!("label={COMPONENT}={component}"),
            "--format",
            "{{.ID}}\t{{.State}}\t{{.Image}}",
        ])
    }

    /// Prints the labels of the container `id` as one JSON record.
    pub(crate) fn labels(&self, id: &str) -> Vec<String> {
        self.of(&["inspect", "--format", "{{json .Config.Labels}}", id])
    }

    /// Succeeds when the machine has the image `image`.
    pub(crate) fn has_image(&self, image: &str) -> Vec<String> {
        self.of(&["image", "inspect", "--format", "{{.Id}}", image])
    }

    /// Succeeds when the registry has the image `image`. When the registry
    /// lacks it, what the command writes to its errors satisfies
    /// [`no_such_image`].
    pub(crate) fn registry_has_image(&self, image: &str) -> Vec<String> {
        self.of(&["manifest", "inspect", image])
    }

    pub(crate) fn pull(&self, image: &str) -> Vec<String> {
        self.of(&["pull", "--quiet", image])
    }

    /// Creates the container of the component `component`, and prints its
    /// id. The container is not started.
    pub(crate) fn create(&self, wanted: &Wanted, definition: &Definition) -> Vec<String> {
        let component = &definition.name;
        // A container's name allows fewer characters than a component's.
        let allowed = |c: char| c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | '-');
        let name: String = format!("berth-{}-{component}", self.identity)
            .chars()
            .map(|c| if allowed(c) { c } else { '_' })
            .collect();
        let mut command = self.of(&["create", "--name", &name]);
        let labels = [
            (IDENTITY, self.identity.to_string()),
            (COMPONENT, component.clone()),
            (IMAGE, wanted.image.clone()),
            (VERSION, wanted.version.clone()),
            (REQUESTED, wanted.requested.clone()),
            (PORTS, wanted.ports_label()),
            (READY, definition.ready.label()),
        ];
        for (label, value) in labels {
            command.extend(["--label".to_string(), format!("{label}={value}")]);
        }
        for (host, inside) in wanted.ports.values() {
            command.extend(["--publish".to_string(), format!("127.0.0.1:{host}:{inside}")]);
        }
        for (variable, value) in &definition.env {
            command.extend(["--env".to_string(), format!("{variable}={value}")]);
        }
        command.push(wanted.image_name());
        command.extend(definition.command.iter().cloned());
        command
    }

    pub(crate) fn start(&self, id: &str) -> Vec<String> {
        self.of(&["start", id])
    }

    pub(crate) fn stop(&self, id: &str) -> Vec<String> {
        self.of(&["stop", id])
    }

    /// Removes the container `id`, running or not, with its data.
    pub(crate) fn remove(&self, id: &str) -> Vec<String> {
        self.of(&["rm", "--force", "--volumes", id])
    }

    /// Runs `command` in the container `id`.
    pub(crate) fn exec(&self, id: &str, command: &[String]) -> Vec<String> {
        let mut words = self.of(&["exec", id]);
        words.extend(command.iter().cloned());
        words
    }

    /// Prints the last `tail` lines of the output of the container `id`,
    /// and, with `follow`, what the output gains until the container stops.
    pub(crate) fn logs(&self, id: &str, tail: u64, follow: bool) -> Vec<String> {
        let tail = tail.to_string();
        let mut arguments = vec!["logs", "--tail", &tail];
        if follow {
            arguments.push("--follow");
        }
        arguments.push(id);
        self.of(&arguments)
    }
}

/// Whether `stderr`, which the command of [`Commands::registry_has_image`]
/// wrote to its errors as it failed, says that the registry lacks the image.
/// Another failure says nothing about the image.
pub(crate) fn no_such_image(stderr: &str) -> bool {
    let stderr = stderr.to_lowercase();
    stderr.contains("no such manifest") || stderr.contains("manifest unknown")
}

/// A container that the container program listed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Found {
    pub id: String,
    pub running: bool,
    /// The image with its version.
    pub image: String,
}

impl Found {
    /// Reads what the command of [`Commands::find`] printed.
    pub(crate) fn list(stdout: &str) -> Vec<Found> {
        stdout
            .lines()
            .filter_map(|line| {
                let mut fields = line.split('\t');
                let (id, state, image) = (fields.next()?, fields.next()?, fields.next()?);
                Some(Found { id: id.to_string(), running: state == "running", image: image.to_string() })
            })
            .collect()
    }

    /// What a status hook returns for the container.
    pub(crate) fn status(&self) -> Data {
        json!({
            "state": RunState::of(self.running).name(),
            "image": self.image,
        })
    }
}
