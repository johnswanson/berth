//! The helpers: the functions of the table `berth` that Lua code calls.
//!
//! [`HELPERS`] declares each of its helpers once: its name, its arguments,
//! and what it does. The check of the arguments of a call, and the message
//! that says what the helper takes, come from the declaration.
//!
//! Three helpers are not in [`HELPERS`]. They are Lua text in `crate::lua`,
//! because a helper of [`HELPERS`] takes a copy of each argument as plain
//! data and returns plain data:
//!
//! - `berth.process_component` and `berth.container_component` return a
//!   description whose hooks are Lua functions, which plain data cannot
//!   hold.
//! - `berth.remove_env` changes the table that the caller passes, and a
//!   change of a copy would not reach the caller.

use std::path::{Path, PathBuf};
use std::time::Duration;

use serde_json::json;

use crate::Error;
use crate::component::Data;
use crate::engine::Helpers;
use crate::error::listed;
use crate::files;
use crate::layer::VALUES;

/// A helper, as [`HELPERS`] declares it.
pub(crate) struct Helper {
    /// The name of the helper in the table `berth`.
    pub(crate) name: &'static str,
    /// For each argument, in order: what the usage message calls it, and the
    /// note that it adds to the end of the message.
    takes: &'static [(&'static str, Option<&'static str>)],
    /// What a call does.
    pub(crate) call: Call,
}

/// What a call of a helper does, by where Lua code can call the helper.
pub(crate) enum Call {
    /// The helper can be called only while a hook runs. The function takes
    /// the arguments of the Lua call, as plain data, and returns the result
    /// of the Lua call.
    InHook(fn(&Helpers<'_>, &[Data]) -> Result<Data, Failure>),
    /// The helper needs no instance, so it can be called everywhere: while
    /// a file loads, in a hook, and in the function of a port mapper. The
    /// function takes the arguments of the Lua call, as plain data, and
    /// returns the result of the Lua call.
    Everywhere(fn(&Place, &[Data]) -> Result<Data, Failure>),
}

/// What a helper that works everywhere knows about the Lua file that calls
/// it.
pub(crate) struct Place {
    /// The canonical path of the root of the worktree that the file was
    /// loaded for, against which a helper resolves a relative path. `None`
    /// when the command runs in no worktree.
    pub(crate) root: Option<PathBuf>,
    /// The global config file, as a person reads it. `None` when the
    /// environment of the command does not say where the user directory is.
    pub(crate) global_config_file: Option<String>,
}

impl Place {
    /// The path `path` of a Lua call as a file helper uses it: an absolute
    /// path is itself, and a relative path is below the worktree's root.
    /// Fails for a relative path when the command runs in no worktree.
    fn resolve(&self, path: &str) -> Result<PathBuf, Error> {
        match &self.root {
            _ if Path::new(path).is_absolute() => Ok(PathBuf::from(path)),
            Some(root) => Ok(root.join(path)),
            None => Err(Error::new(format!(
                "cannot resolve the relative path {path}: the current directory is not in a git worktree"
            ))),
        }
    }
}

/// Why a call of a helper failed.
pub(crate) enum Failure {
    /// The call did not give the arguments that the helper takes.
    WrongArguments,
    /// The helper took the arguments, and then failed.
    Error(Error),
}

impl From<Error> for Failure {
    fn from(error: Error) -> Failure {
        Failure::Error(error)
    }
}

impl Helper {
    /// The message that says what the helper takes, such as `berth.port
    /// takes a component's name and a port's label`.
    pub(crate) fn usage(&self) -> String {
        let phrases: Vec<&str> = self.takes.iter().map(|(phrase, _)| *phrase).collect();
        let takes = match phrases.as_slice() {
            [] => "no argument".to_string(),
            // A comma in the first phrase needs a second comma to close it.
            [first, second] if first.contains(',') => format!("{first}, and {second}"),
            phrases => listed(phrases, "and"),
        };
        let notes = self.takes.iter().filter_map(|(_, note)| *note);
        let notes: String = notes.map(|note| format!("; {note}")).collect();
        format!("berth.{} takes {takes}{notes}", self.name)
    }

    /// The error of a call of the helper that failed with `failure`.
    pub(crate) fn error(&self, failure: Failure) -> Error {
        match failure {
            Failure::WrongArguments => Error::new(self.usage()),
            Failure::Error(error) => error,
        }
    }
}

/// The message that says what the helper `name` takes.
///
/// # Panics
///
/// Panics when [`HELPERS`] declares no helper with the name.
pub(crate) fn usage(name: &str) -> String {
    let helper = HELPERS.iter().find(|helper| helper.name == name);
    helper.unwrap_or_else(|| panic!("no helper has the name {name}")).usage()
}

/// A kind of argument of a helper.
trait Argument {
    /// What the usage message calls the argument.
    const PHRASE: &'static str;
    /// What the argument adds to the end of the usage message, after a
    /// semicolon.
    const NOTE: Option<&'static str> = None;
    /// The argument as the helper's declaration gets it.
    type Value<'a>;
    /// The value of the argument `argument` of a Lua call, which is `None`
    /// when the call has no argument in that place. Returns `None` when the
    /// argument is not of this kind.
    fn take(argument: Option<&Data>) -> Option<Self::Value<'_>>;
}

/// Declares the kinds of argument whose value is a text.
macro_rules! text_arguments {
    ($($kind:ident: $phrase:literal $(, with the note $note:literal)?;)*) => {$(
        struct $kind;

        impl Argument for $kind {
            const PHRASE: &'static str = $phrase;
            $(const NOTE: Option<&'static str> = Some($note);)?
            type Value<'a> = &'a str;

            fn take(argument: Option<&Data>) -> Option<&str> {
                argument?.as_str()
            }
        }
    )*};
}

text_arguments! {
    ComponentName: "a component's name";
    PortLabel: "a port's label";
    Text: "a text";
    FilePath: "a path";
    ValueKey: "a key of the table [values]";
    Host: "a host";
    Url: "a URL of the form http://HOST[:PORT][/PATH], without a user name",
        with the note "https is not supported";
}

/// Declares the kinds of argument whose value is a record.
macro_rules! record_arguments {
    ($($kind:ident: $phrase:literal;)*) => {$(
        struct $kind;

        impl Argument for $kind {
            const PHRASE: &'static str = $phrase;
            type Value<'a> = &'a Data;

            fn take(argument: Option<&Data>) -> Option<&Data> {
                argument.filter(|argument| argument.is_object())
            }
        }
    )*};
}

record_arguments! {
    Settings: "the settings";
    Context: "the hook's context";
    ContainerDefinition: "a container definition";
}

/// A command: a list of texts that is not empty.
struct Command;

impl Argument for Command {
    const PHRASE: &'static str = "a command, which is a list of the program and its arguments";
    type Value<'a> = Vec<String>;

    fn take(argument: Option<&Data>) -> Option<Vec<String>> {
        let words = argument?.as_array()?;
        let command: Option<Vec<String>> =
            words.iter().map(|word| word.as_str().map(str::to_string)).collect();
        command.filter(|command| !command.is_empty())
    }
}

/// The number of a port. The helper itself rejects 0.
struct PortNumber;

impl Argument for PortNumber {
    const PHRASE: &'static str = "a port from 1 to 65535";
    type Value<'a> = u16;

    fn take(argument: Option<&Data>) -> Option<u16> {
        argument?.as_u64().and_then(|port| u16::try_from(port).ok())
    }
}

/// The value of an argument that a call can leave out or give as nil:
/// `Some(None)` for such an argument, and else what `read` reads the
/// argument as. Returns `None` when `read` does.
fn or_nil<'a, T>(argument: Option<&'a Data>, read: impl FnOnce(&'a Data) -> Option<T>) -> Option<Option<T>> {
    match argument {
        None | Some(Data::Null) => Some(None),
        Some(given) => read(given).map(Some),
    }
}

/// A timeout, which a call can leave out: a number of seconds that is more
/// than 0. The value is `None` when the call gave none.
struct Timeout;

impl Argument for Timeout {
    const PHRASE: &'static str = "optionally a timeout in seconds, which is more than 0";
    type Value<'a> = Option<Duration>;

    fn take(argument: Option<&Data>) -> Option<Option<Duration>> {
        or_nil(argument, |seconds| {
            let timeout = Duration::try_from_secs_f64(seconds.as_f64()?).ok()?;
            (!timeout.is_zero()).then_some(timeout)
        })
    }
}

/// A host, or nil, which a call can also leave out. The value is `None` for
/// nil.
struct HostOrNil;

impl Argument for HostOrNil {
    const PHRASE: &'static str = "a host or nil";
    type Value<'a> = Option<&'a str>;

    fn take(argument: Option<&Data>) -> Option<Option<&str>> {
        or_nil(argument, Data::as_str)
    }
}

/// The host of `berth.http_url`: a host, or nil, which the helper accepts
/// only beside a port that is nil. A call cannot leave it out. The value is
/// `None` for nil.
struct HostOfUrl;

impl Argument for HostOfUrl {
    const PHRASE: &'static str = Host::PHRASE;
    type Value<'a> = Option<&'a str>;

    fn take(argument: Option<&Data>) -> Option<Option<&str>> {
        or_nil(Some(argument?), Data::as_str)
    }
}

/// The number of a port from 1 to 65535, or nil, which a call can also
/// leave out. The value is `None` for nil.
struct PortOrNil;

impl Argument for PortOrNil {
    const PHRASE: &'static str = "a port from 1 to 65535 or nil";
    type Value<'a> = Option<u16>;

    fn take(argument: Option<&Data>) -> Option<Option<u16>> {
        or_nil(argument, |port| PortNumber::take(Some(port)).filter(|port| *port != 0))
    }
}

/// The path of a URL, which a call can leave out. The value is `None` when
/// the call gave none.
struct UrlPath;

impl Argument for UrlPath {
    const PHRASE: &'static str = "optionally a path";
    type Value<'a> = Option<&'a str>;

    fn take(argument: Option<&Data>) -> Option<Option<&str>> {
        or_nil(argument, Data::as_str)
    }
}

/// A table from the names of variables to their values, or nil, which a call
/// can also leave out. The value is `None` for nil.
struct VariablesOrNil;

impl Argument for VariablesOrNil {
    const PHRASE: &'static str = "a table of variables or nil";
    type Value<'a> = Option<&'a serde_json::Map<String, Data>>;

    fn take(argument: Option<&Data>) -> Option<Self::Value<'_>> {
        or_nil(argument, Data::as_object)
    }
}

/// The variables that `berth.env_subset` chooses. Each field is empty when
/// the call gave none.
struct Chosen<'a> {
    /// A variable whose name starts with one of these is chosen.
    prefixes: Vec<&'a str>,
    /// A variable with one of these names is chosen.
    names: Vec<&'a str>,
    /// A variable with one of these names is not chosen.
    except: Vec<&'a str>,
}

impl Argument for Chosen<'_> {
    const PHRASE: &'static str =
        "a table that can have the fields prefixes, names, and except, each a list of texts";
    type Value<'a> = Chosen<'a>;

    fn take(argument: Option<&Data>) -> Option<Chosen<'_>> {
        let table = argument?.as_object()?;
        if table.keys().any(|field| !["prefixes", "names", "except"].contains(&field.as_str())) {
            return None;
        }
        let texts = |field: &str| -> Option<Vec<&str>> {
            match table.get(field) {
                None | Some(Data::Null) => Some(Vec::new()),
                Some(Data::Array(texts)) => texts.iter().map(Data::as_str).collect(),
                // An empty Lua table arrives as a record without fields.
                Some(Data::Object(empty)) if empty.is_empty() => Some(Vec::new()),
                Some(_) => None,
            }
        };
        Some(Chosen { prefixes: texts("prefixes")?, names: texts("names")?, except: texts("except")? })
    }
}

/// Declares [`HELPERS`]. Each declaration has one of these forms:
///
/// ```text
/// /// What the helper does and returns.
/// hook NAME(HELPERS, ARGUMENT: KIND, ...) { BODY }
///
/// /// What the helper does and returns.
/// everywhere NAME(PLACE, ARGUMENT: KIND, ...) { BODY }
/// ```
///
/// `hook` says that the helper can be called only while a hook runs, and
/// `HELPERS` names the [`Helpers`] of the running hook in `BODY`.
/// `everywhere` says that the helper needs no instance and can be called
/// everywhere, and `PLACE` names the [`Place`] of the calling file in
/// `BODY`.
///
/// `NAME` is the name in the table `berth`. Each `KIND` is a type with
/// [`Argument`], and `ARGUMENT` names its value in `BODY`. `BODY` is the
/// result of the Lua call, a `Result<Data, Failure>`, so `?` passes an
/// [`Error`] on.
///
/// A call fails with [`Helper::usage`] when an argument is not of its kind,
/// and when the call gives more arguments than the declaration has.
macro_rules! helpers {
    (@hook) => { Call::InHook };
    (@everywhere) => { Call::Everywhere };
    ($(
        $(#[$doc:meta])*
        $where:ident $name:ident($given:ident $(, $argument:ident: $kind:ty)* $(,)?) $body:block
    )*) => {
        /// Every helper, in the order of the declarations.
        pub(crate) const HELPERS: &[Helper] = &[$(
            Helper {
                name: stringify!($name),
                takes: &[$((<$kind as Argument>::PHRASE, <$kind as Argument>::NOTE)),*],
                call: helpers!(@$where)(|$given, arguments| {
                    let mut arguments = arguments.iter();
                    $(
                        let Some($argument) = <$kind as Argument>::take(arguments.next()) else {
                            return Err(Failure::WrongArguments);
                        };
                    )*
                    if arguments.next().is_some() {
                        return Err(Failure::WrongArguments);
                    }
                    $body
                }),
            },
        )*];
    };
}

helpers! {
    /// `berth.shell_quote(text)`. Returns the text in single quotes, which
    /// `sh` reads as one word that is the text.
    everywhere shell_quote(_place, text: Text) {
        // Nothing is special to `sh` within single quotes, and a single
        // quote cannot stand there. So each single quote of the text closes
        // the quotes, stands escaped, and opens them again.
        Ok(json!(format!("'{}'", text.replace('\'', r"'\''"))))
    }

    /// `berth.file_exists(path)`. Returns whether the path names something:
    /// a file, a directory, or anything else.
    everywhere file_exists(place, path: FilePath) {
        Ok(json!(place.resolve(path)?.exists()))
    }

    /// `berth.is_readable_file(path)`. Returns whether the path names a file
    /// that berth can open to read. False for a directory.
    everywhere is_readable_file(place, path: FilePath) {
        let path = place.resolve(path)?;
        Ok(json!(path.is_file() && std::fs::File::open(path).is_ok()))
    }

    /// `berth.read_file(path)`. Returns the text of the file, or nothing
    /// when there is no file. Fails for a file that exists and cannot be
    /// read, and for one whose content is not UTF-8.
    everywhere read_file(place, path: FilePath) {
        Ok(json!(files::read_if_present(&place.resolve(path)?)?))
    }

    /// `berth.write_file(path, text)`: puts the text in place of the content
    /// of the file in one step, through a temporary file beside it, so that
    /// a reader finds the whole old content or the whole new one. Makes the
    /// file when there is none, but not its directory. Returns nothing.
    /// Fails with the path and the reason when it cannot write.
    everywhere write_file(place, path: FilePath, text: Text) {
        files::write(&place.resolve(path)?, text)?;
        Ok(Data::Null)
    }

    /// `berth.absolute_path(path)`. Returns an absolute path as it is, and
    /// a relative path joined to the root of the worktree. The path need
    /// not name anything.
    everywhere absolute_path(place, path: FilePath) {
        Ok(json!(place.resolve(path)?.to_string_lossy()))
    }

    /// `berth.dns_label(text)`. Returns the text as a DNS label: in lower
    /// case, with one hyphen for each run of characters outside a-z and
    /// 0-9, without a hyphen at either end, and cut to 63 characters.
    /// Returns nothing when no character remains.
    everywhere dns_label(_place, text: Text) {
        let mut label = String::new();
        for character in text.chars().map(|character| character.to_ascii_lowercase()) {
            if character.is_ascii_lowercase() || character.is_ascii_digit() {
                label.push(character);
            } else if !label.is_empty() && !label.ends_with('-') {
                label.push('-');
            }
        }
        // Every character of the label is one byte.
        label.truncate(63);
        let label = label.trim_end_matches('-');
        Ok(if label.is_empty() { Data::Null } else { json!(label) })
    }

    /// `berth.connect_host(host)`. Returns the address at which a client
    /// reaches a server that listens on `host`: `127.0.0.1` for nil, the
    /// empty text, `0.0.0.0`, and `::`, and every other host unchanged.
    everywhere connect_host(_place, host: HostOrNil) {
        Ok(json!(match host {
            None | Some("" | "0.0.0.0" | "::") => "127.0.0.1",
            Some(host) => host,
        }))
    }

    /// `berth.http_url(host, port [, path])`. Returns the URL
    /// `http://HOST:PORT/PATH`, with brackets around a host that is an IPv6
    /// address, and with nothing after the port when the call gives no
    /// path. Returns nothing when the port is nil, whatever the host is.
    everywhere http_url(_place, host: HostOfUrl, port: PortOrNil, path: UrlPath) {
        let Some(port) = port else {
            return Ok(Data::Null);
        };
        let host = host.ok_or(Failure::WrongArguments)?;
        // Only an IPv6 address has a colon, and a URL has it in brackets.
        let host = if host.contains(':') && !host.starts_with('[') {
            format!("[{host}]")
        } else {
            host.to_string()
        };
        let path = match path {
            None => String::new(),
            Some(path) if path.starts_with('/') => path.to_string(),
            Some(path) => format!("/{path}"),
        };
        Ok(json!(format!("http://{host}:{port}{path}")))
    }

    /// `berth.env_subset(variables, chosen)`: `chosen` is a table that can
    /// have `prefixes`, `names`, and `except`, each a list of texts. Returns
    /// a new table with each entry of `variables` whose name starts with one
    /// of the prefixes or is one of the names, and is not one of `except`.
    /// The table is empty when `variables` is nil.
    everywhere env_subset(_place, variables: VariablesOrNil, chosen: Chosen<'_>) {
        let variables = variables.into_iter().flatten();
        let subset = variables.filter(|(name, _)| {
            let name = name.as_str();
            let matches = chosen.names.contains(&name)
                || chosen.prefixes.iter().any(|prefix| name.starts_with(prefix));
            matches && !chosen.except.contains(&name)
        });
        Ok(Data::Object(subset.map(|(name, value)| (name.clone(), value.clone())).collect()))
    }

    /// `berth.required_value(settings, key)`. Returns the value of the key
    /// in the settings' values. Fails when the values have no such key, with
    /// a message that says where to set it.
    everywhere required_value(place, settings: Settings, key: ValueKey) {
        let value = settings.get(VALUES).and_then(|values| values.get(key));
        let value = value.filter(|value| !value.is_null()).cloned().ok_or_else(|| {
            let file = match &place.global_config_file {
                Some(file) => format!("the global config file, {file}"),
                None => "a config file".to_string(),
            };
            Error::new(format!("the value {key:?} is not set: set it in the table [values] of {file}"))
        })?;
        Ok(value)
    }

    /// `berth.listens(host, port [, timeout])`: whether something accepts a
    /// TCP connection on the port within the timeout, a number of seconds
    /// that is 0.25 when absent. Returns true or false, and raises an error
    /// only for a bad argument. [`Helpers::listens`] says more.
    hook listens(helpers, host: Host, port: PortNumber, timeout: Timeout) {
        Ok(json!(helpers.listens(host, port, timeout)?))
    }

    /// `berth.http_status(url [, timeout])`: the status code that the server
    /// at the `http://` URL answers a GET request with, or nothing when no
    /// HTTP answer arrives within the timeout, a number of seconds that is
    /// 0.25 when absent. Raises an error only for a bad argument.
    /// [`Helpers::http_status`] says what is not supported.
    hook http_status(helpers, url: Url, timeout: Timeout) {
        Ok(json!(helpers.http_status(url, timeout)?))
    }

    /// `berth.start_process(component, command)`: `command` is a list of the
    /// program and its arguments. Returns the process id.
    hook start_process(helpers, component: ComponentName, command: Command) {
        Ok(json!(helpers.start_process(component, &command)?))
    }

    /// `berth.stop_processes(component)`. Returns nothing.
    hook stop_processes(helpers, component: ComponentName) {
        helpers.stop_processes(component)?;
        Ok(Data::Null)
    }

    /// `berth.port(component, label)`. Returns the number of the port, or
    /// nothing when the instance has given that port no number.
    hook port(helpers, component: ComponentName, label: PortLabel) {
        Ok(json!(helpers.port(component, label)?))
    }

    /// `berth.ports_in_use(component)`. Returns a table from each label of a
    /// port that the component uses in this run to the port's number.
    hook ports_in_use(helpers, component: ComponentName) {
        Ok(json!(helpers.ports_in_use(component)?))
    }

    /// `berth.is_on(component)`, for a configure hook and every later hook.
    /// Returns true or false: whether the component is on.
    hook is_on(helpers, component: ComponentName) {
        Ok(json!(helpers.is_on(component)?))
    }

    /// `berth.mark_port_unused(settings, component, label)`. Returns the
    /// settings with the port marked unused for the run.
    hook mark_port_unused(helpers, settings: Settings, component: ComponentName, label: PortLabel) {
        Ok(helpers.mark_port_unused(settings, component, label))
    }

    /// `berth.has_processes(component)`. Returns true or false.
    hook has_processes(helpers, component: ComponentName) {
        Ok(json!(helpers.has_processes(component)?))
    }

    /// `berth.print(text)`: prints the text, exactly, as output of `berth
    /// logs`. Only for a logs hook. Returns nothing.
    hook print(helpers, text: Text) {
        helpers.print(text)?;
        Ok(Data::Null)
    }

    /// `berth.container_check(definition, settings)`, for a configure hook:
    /// fails when the component has a container whose image, version, or
    /// ports the run would have to change. Returns nothing.
    hook container_check(helpers, definition: ContainerDefinition, settings: Settings) {
        helpers.container_check(definition, settings)?;
        Ok(Data::Null)
    }

    /// `berth.container_start(definition, context)`, for a start hook:
    /// creates the container when the component has none, and starts it.
    /// Returns the component's state.
    hook container_start(helpers, definition: ContainerDefinition, context: Context) {
        Ok(helpers.container_start(definition, context)?)
    }

    /// `berth.container_stop(definition, context)`, for a stop hook: stops
    /// the container, and removes it with its data when the context says
    /// that `berth down` is removing the instance. Returns nothing.
    hook container_stop(helpers, definition: ContainerDefinition, context: Context) {
        helpers.container_stop(definition, context)?;
        Ok(Data::Null)
    }

    /// `berth.container_status(definition, context)`, for a status hook.
    /// Returns a record whose `state` is `running` or `stopped`.
    hook container_status(helpers, definition: ContainerDefinition, _context: Context) {
        Ok(helpers.container_status(definition)?)
    }

    /// `berth.container_ready(definition, context)`, for a ready hook.
    /// Returns true or false. The checks are those of the definition's
    /// `ready` field, or, for a definition without the field, those that
    /// the container was created with.
    hook container_ready(helpers, definition: ContainerDefinition, _context: Context) {
        Ok(json!(helpers.container_ready(definition)?))
    }

    /// `berth.container_logs(definition, context)`, for a logs hook: prints
    /// the container's output. Returns nothing.
    hook container_logs(helpers, definition: ContainerDefinition, context: Context) {
        helpers.container_logs(definition, context)?;
        Ok(Data::Null)
    }
}
