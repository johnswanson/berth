//! The component contract: what a description holds, and how it is checked.

use crate::layers::Origin;
use std::rc::Rc;

use serde_json::json;

use crate::Error;
use crate::engine::Helpers;
use crate::options::Spec;

/// Plain data: what settings, options, component state, and the arguments
/// and results of hooks are made of.
pub type Data = serde_json::Value;

type HookFn = dyn Fn(&Helpers<'_>, &Data) -> Result<Data, Error>;

/// A function of a component that the engine calls. It takes one argument
/// and returns one result, both plain data. An error that it returns is shown
/// to the user as it is.
#[derive(Clone)]
pub struct Hook(Rc<HookFn>);

impl Hook {
    pub fn new(function: impl Fn(&Helpers<'_>, &Data) -> Result<Data, Error> + 'static) -> Hook {
        Hook(Rc::new(function))
    }

    pub(crate) fn call(&self, helpers: &Helpers<'_>, argument: &Data) -> Result<Data, Error> {
        (self.0)(helpers, argument)
    }
}

/// Whether a component runs: the `state` field of what a status hook returns.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum RunState {
    Running,
    Stopped,
}

impl RunState {
    pub fn of(running: bool) -> RunState {
        if running { RunState::Running } else { RunState::Stopped }
    }

    /// The text of the state in the result of a status hook.
    pub fn name(self) -> &'static str {
        match self {
            RunState::Running => "running",
            RunState::Stopped => "stopped",
        }
    }

    /// The state that the result `said` of a status hook gives, or `None`
    /// when the result has no `state` field with the text of a state.
    pub fn said_by(said: &Data) -> Option<RunState> {
        let name = said.get("state")?.as_str()?;
        [RunState::Running, RunState::Stopped].into_iter().find(|state| state.name() == name)
    }
}

/// The value of one field of a description.
#[derive(Clone)]
pub enum Field {
    Data(Data),
    Hook(Hook),
}

impl From<Data> for Field {
    fn from(data: Data) -> Field {
        Field::Data(data)
    }
}

impl From<Hook> for Field {
    fn from(hook: Hook) -> Field {
        Field::Hook(hook)
    }
}

/// A component as its author wrote it: fields by name, not yet checked.
/// `berth::run` checks every description before it does anything.
///
/// The fields that the engine acts on:
///
/// - `name`, text, required: unique among the components.
/// - `after`, `before`, lists of names: this component comes after, or
///   before, each named component that is on for the run.
/// - `on_by_default`, true or false, true when absent: false turns the
///   component off unless `--with` names it.
/// - `on`, a hook from the options to true or false: decides whether the
///   component is on, in place of `on_by_default` and `--with`.
/// - `off_message`, text: the error of `restart NAME` when the `on` hook
///   turned the component off.
/// - `on_with`, the name of another component: this component is on exactly
///   when that one is, in place of `on_by_default` and `--with`. A
///   description cannot have both `on` and `on_with`.
/// - `options`, a list of option specifications: each adds an option
///   `--NAME VALUE` to `up`, which the instance saves. A specification is a
///   record with `name`, text, required, and three optional texts: `value`,
///   what `--help` calls the value; `default`, the value when the option was
///   never given; and `help`, one line for `--help`.
/// - `ports`, a list of labels: the ports that the component has. The engine
///   gives each a number before the configure hooks, and a hook reads the
///   number with [`Helpers::port`]. No component chooses a number.
/// - `configure`, a hook from the settings to the settings, changed. It can
///   mark a port of its own component unused for the run with
///   [`Helpers::mark_port_unused`].
/// - `restart_value`, a hook from the settings to any data. A rerun of `up`
///   leaves the component alone when it is running and the value equals the
///   value at the component's last start, and otherwise stops and starts
///   it. Without the hook, the value is the settings, without the names
///   of the other components that `--with` and `--without` gave.
/// - `start`, a hook from a context to the component's state, which the
///   instance saves.
/// - `ready`, a hook from a context to true or false: false means not yet,
///   and an error means that the component can no longer become ready. A
///   component without the hook is ready once it is started. The hook can
///   ask whether a server answers with [`Helpers::listens`] and
///   [`Helpers::http_status`].
/// - `status`, a hook from a context to a record whose `state` is `running`
///   or `stopped`.
/// - `stop`, a hook from a context. Its result is ignored. It must succeed
///   when the component is not running.
/// - `logs`, a hook from a context, which prints the component's log with
///   [`Helpers::print`]. Its result is ignored. `berth logs NAME` calls it in
///   place of printing the component's log file.
///
/// The settings are a record with `root`, `instance_dir`, `identity`,
/// `options`, and whatever configure hooks added; `unused_ports` holds the
/// marks of [`Helpers::mark_port_unused`], and never a port's number. For
/// `up`, the settings
/// also hold three fields that configure hooks read and change:
///
/// - `env`, a record of variable names to texts: the environment of the
///   instance, which every process of the instance gets.
/// - `secret_env`, the same for secrets. Every process gets these too, over
///   `env`. berth writes the value of a secret only to the environment file
///   of the instance directory: in each saved file and each error message,
///   `[secret NAME]` stands in its place. berth learns a secret when the
///   configure hook that set it returns. So an error that this same hook
///   raises is shown as it is: the hook must not put the secret in the
///   message of its own error.
/// - `env_remove`, a record with `names` and `prefixes`, two lists of texts:
///   the variables of the caller's environment that no process of the
///   instance gets, by exact name and by the start of the name. Every other
///   variable of the caller passes.
///
/// The options of `up` are a
/// record with `with`, a list of records with a `name` and, when one was
/// given, a `version`; `without`, a list of names; and one text for each
/// option that a component adds, under the option's name, when the option
/// was given or has a default. A context is a record
/// with `settings`; `state`, what the component's start hook last returned,
/// or null; for `stop`, `down`, whether `berth down` is removing the
/// instance, so that the component removes what it would keep for the next
/// `up`; and, for `logs`, `logs`, a record with `tail`, how many lines of the
/// end of the log to print, and `follow`, whether to go on printing what the
/// log gains.
///
/// `stop`, `down`, `status`, and `logs` run no configure hook: the settings
/// in their contexts are the ones that the last `up` or `restart` saved,
/// with `[secret NAME]` in place of each secret. When the instance has no
/// saved settings, they hold only `root`, `instance_dir`, `identity`, and
/// empty `options`, and `state` is null.
#[derive(Clone, Default)]
pub struct Description {
    fields: Vec<(String, Field)>,
    /// Whether the component is one of berth itself.
    built_in: bool,
}

impl Description {
    /// A description with no fields.
    pub fn new() -> Description {
        Description::default()
    }

    /// A description with only the field `name`.
    pub fn named(name: &str) -> Description {
        Description::new().set("name", json!(name))
    }

    /// Marks the description as that of a component of berth itself. Such a
    /// component is not configuration: `up` fails when every component is
    /// one of berth itself.
    pub fn built_in(mut self) -> Description {
        self.built_in = true;
        self
    }

    /// Sets the field `field` to `value`, in place of any earlier value.
    pub fn set(mut self, field: &str, value: impl Into<Field>) -> Description {
        self.fields.retain(|(name, _)| name != field);
        self.fields.push((field.to_string(), value.into()));
        self
    }

    /// Sets the field `field` to a hook that calls `function`.
    pub fn hook(
        self,
        field: &str,
        function: impl Fn(&Helpers<'_>, &Data) -> Result<Data, Error> + 'static,
    ) -> Description {
        self.set(field, Hook::new(function))
    }

    /// A component that is one process: `command` is the program and its
    /// arguments, started as [`Helpers::start_process`] starts a command.
    /// The description has `name`, a `start` hook whose state is a record
    /// with the process id as `pid`, a `stop` hook, and a `status` hook.
    pub fn process(name: &str, command: Vec<String>) -> Description {
        crate::lua::process_component(name, &command)
    }

    /// Checks the description against the contract: its name, and the name
    /// and the kind of every field. An error names the component and the
    /// field.
    pub fn check(&self) -> Result<(), Error> {
        Component::check(self).map(|_| ())
    }

    /// Checks the name and the kind of every field against `table`, which
    /// holds every field that the description may have. `owner` says whose
    /// description this is, for the message.
    pub(crate) fn check_fields(&self, owner: &str, table: &[(&str, Kind)]) -> Result<(), Error> {
        for (field, value) in &self.fields {
            let Some((_, kind)) = table.iter().find(|(known, _)| known == field) else {
                let known: Vec<&str> = table.iter().map(|(known, _)| *known).collect();
                return Err(Error::new(format!(
                    "{owner}: unknown field \"{field}\" (the fields are: {})",
                    known.join(", ")
                )));
            };
            if !kind.admits(value) {
                return Err(Error::new(format!(
                    "{owner}: the field \"{field}\" must be {}, and it is {}",
                    kind.noun(),
                    noun(value)
                )));
            }
        }
        Ok(())
    }

    pub(crate) fn get(&self, field: &str) -> Option<&Field> {
        self.fields.iter().find(|(name, _)| name == field).map(|(_, value)| value)
    }

    pub(crate) fn hook_field(&self, field: &str) -> Option<Hook> {
        match self.get(field) {
            Some(Field::Hook(hook)) => Some(hook.clone()),
            _ => None,
        }
    }

    fn names_field(&self, field: &str) -> Vec<String> {
        match self.get(field) {
            Some(Field::Data(Data::Array(names))) => {
                names.iter().filter_map(Data::as_str).map(str::to_string).collect()
            }
            _ => Vec::new(),
        }
    }
}

/// What the value of a field must be.
#[derive(Clone, Copy)]
pub(crate) enum Kind {
    Text,
    /// A list of texts. `of` says what the texts are, in the plural.
    List { of: &'static str },
    Boolean,
    Function,
    /// A list of option specifications, which `Spec::list` checks further.
    Options,
}

/// Every field that a description may have.
const FIELDS: &[(&str, Kind)] = &[
    ("name", Kind::Text),
    ("after", Kind::List { of: "names" }),
    ("before", Kind::List { of: "names" }),
    ("on_by_default", Kind::Boolean),
    ("on", Kind::Function),
    ("off_message", Kind::Text),
    ("on_with", Kind::Text),
    ("options", Kind::Options),
    ("ports", Kind::List { of: "labels" }),
    ("configure", Kind::Function),
    ("restart_value", Kind::Function),
    ("start", Kind::Function),
    ("ready", Kind::Function),
    ("status", Kind::Function),
    ("stop", Kind::Function),
    ("logs", Kind::Function),
];

impl Kind {
    fn admits(self, value: &Field) -> bool {
        match (self, value) {
            (Kind::Text, Field::Data(Data::String(_))) => true,
            (Kind::List { .. }, Field::Data(Data::Array(items))) => items.iter().all(Data::is_string),
            (Kind::Boolean, Field::Data(Data::Bool(_))) => true,
            (Kind::Function, Field::Hook(_)) => true,
            (Kind::Options, Field::Data(Data::Array(items))) => items.iter().all(Data::is_object),
            _ => false,
        }
    }

    fn noun(self) -> String {
        match self {
            Kind::Text => "text".to_string(),
            Kind::List { of } => format!("a list of {of}"),
            Kind::Boolean => "true or false".to_string(),
            Kind::Function => "a function".to_string(),
            Kind::Options => "a list of option specifications".to_string(),
        }
    }
}

/// Says what `value` is, for an error message.
fn noun(value: &Field) -> String {
    match value {
        Field::Hook(_) => "a function".to_string(),
        Field::Data(Data::Null) => "nothing".to_string(),
        Field::Data(Data::Bool(_)) => "true or false".to_string(),
        Field::Data(Data::Number(_)) => "a number".to_string(),
        Field::Data(Data::String(_)) => "text".to_string(),
        Field::Data(data @ Data::Array(_)) => format!("the list {data}"),
        Field::Data(Data::Object(_)) => "a record".to_string(),
    }
}

/// A description that passed its check.
pub(crate) struct Component {
    pub name: String,
    /// Whether the component is one of berth itself.
    pub built_in: bool,
    /// Where the component comes from.
    pub origin: Origin,
    pub after: Vec<String>,
    pub before: Vec<String>,
    pub on_by_default: bool,
    pub on: Option<Hook>,
    pub off_message: Option<String>,
    /// The name of the component that this one is on with.
    pub on_with: Option<String>,
    pub options: Vec<Spec>,
    /// The labels of the ports that the component declares.
    pub ports: Vec<String>,
    pub configure: Option<Hook>,
    pub restart_value: Option<Hook>,
    pub start: Option<Hook>,
    pub ready: Option<Hook>,
    pub status: Option<Hook>,
    pub stop: Option<Hook>,
    pub logs: Option<Hook>,
}

impl Component {
    /// True for a component with none of the start, stop, and status hooks.
    pub(crate) fn only_configures(&self) -> bool {
        self.start.is_none() && self.stop.is_none() && self.status.is_none()
    }

    /// True when this component's `after` field names `other`, or `other`'s
    /// `before` field names this component.
    pub(crate) fn comes_after(&self, other: &Component) -> bool {
        self.after.contains(&other.name) || other.before.contains(&self.name)
    }

    pub(crate) fn check(description: &Description) -> Result<Component, Error> {
        let name = match description.get("name") {
            Some(Field::Data(Data::String(name))) if !name.is_empty() => name.clone(),
            Some(Field::Data(Data::String(_))) => {
                return Err(Error::new("the \"name\" field of a component is empty"));
            }
            Some(other) => {
                return Err(Error::new(format!(
                    "the \"name\" field of a component must be text, and it is {}",
                    noun(other)
                )));
            }
            None => return Err(Error::new("a component has no \"name\" field")),
        };
        description.check_fields(&format!("component {name}"), FIELDS)?;
        let options = match description.get("options") {
            Some(Field::Data(field)) => Spec::list(&format!("component {name}"), field)?,
            _ => Vec::new(),
        };
        let on_with = match description.get("on_with") {
            Some(Field::Data(Data::String(other))) => Some(other.clone()),
            _ => None,
        };
        if on_with.is_some() && description.get("on").is_some() {
            return Err(Error::new(format!(
                "component {name}: the fields \"on\" and \"on_with\" both decide whether the \
                 component is on: give one of them"
            )));
        }
        let ports = description.names_field("ports");
        for (index, label) in ports.iter().enumerate() {
            if ports[..index].contains(label) {
                return Err(Error::new(format!(
                    "component {name}: the field \"ports\" has the label \"{label}\" twice"
                )));
            }
        }
        Ok(Component {
            name,
            built_in: description.built_in,
            origin: Origin::Caller,
            options,
            ports,
            after: description.names_field("after"),
            before: description.names_field("before"),
            on_by_default: !matches!(
                description.get("on_by_default"),
                Some(Field::Data(Data::Bool(false)))
            ),
            on: description.hook_field("on"),
            off_message: match description.get("off_message") {
                Some(Field::Data(Data::String(message))) => Some(message.clone()),
                _ => None,
            },
            on_with,
            configure: description.hook_field("configure"),
            restart_value: description.hook_field("restart_value"),
            start: description.hook_field("start"),
            ready: description.hook_field("ready"),
            status: description.hook_field("status"),
            stop: description.hook_field("stop"),
            logs: description.hook_field("logs"),
        })
    }

    /// Checks `description`, and that its component can stand beside the
    /// components of `earlier`: that none of them has its name, and that none
    /// adds an option that it adds. `same_name` words the failure for the
    /// name, which it is given.
    pub(crate) fn check_beside<'a>(
        description: &Description,
        earlier: impl IntoIterator<Item = &'a Component>,
        same_name: impl FnOnce(&str) -> Error,
    ) -> Result<Component, Error> {
        let component = Component::check(description)?;
        let earlier: Vec<&Component> = earlier.into_iter().collect();
        if earlier.iter().any(|other| other.name == component.name) {
            return Err(same_name(&component.name));
        }
        component.check_options_beside(earlier)?;
        Ok(component)
    }

    /// Fails when this component adds an option that a component of
    /// `earlier` adds.
    pub(crate) fn check_options_beside<'a>(
        &self,
        earlier: impl IntoIterator<Item = &'a Component>,
    ) -> Result<(), Error> {
        for other in earlier {
            for spec in &self.options {
                if other.options.iter().any(|option| option.name == spec.name) {
                    return Err(Error::new(format!(
                        "component {}: the field \"options\": the component {} already adds the \
                         option --{}",
                        self.name, other.name, spec.name
                    )));
                }
            }
        }
        Ok(())
    }

    /// Checks each description, that no two have one name, and that no two
    /// add one option.
    pub(crate) fn check_all(descriptions: &[Description]) -> Result<Vec<Component>, Error> {
        let mut components: Vec<Component> = Vec::new();
        for description in descriptions {
            let same_name =
                |name: &str| Error::new(format!("two components have the name \"{name}\""));
            components.push(Component::check_beside(description, &components, same_name)?);
        }
        Ok(components)
    }

    /// Finds the first of `components` with an `after`, a `before`, or an
    /// `on_with` field that names none of them. Returns the component, the
    /// field, and the name.
    pub(crate) fn unknown_component_name<'a>(
        components: &[&'a Component],
    ) -> Option<(&'a Component, &'static str, &'a str)> {
        components.iter().find_map(|component| {
            let fields = [
                ("after", component.after.as_slice()),
                ("before", component.before.as_slice()),
                ("on_with", component.on_with.as_slice()),
            ];
            fields.into_iter().find_map(|(field, names)| {
                let unknown = |name: &&String| !components.iter().any(|other| &other.name == *name);
                names.iter().find(unknown).map(|name| (*component, field, name.as_str()))
            })
        })
    }

    /// Fails when an `after`, a `before`, or an `on_with` field of one of
    /// `components` names no component of them.
    pub(crate) fn check_component_names(components: &[Component]) -> Result<(), Error> {
        let Some((component, field, name)) =
            Component::unknown_component_name(&components.iter().collect::<Vec<_>>())
        else {
            return Ok(());
        };
        Err(Error::new(format!(
            "component {}: the field \"{field}\" names \"{name}\", and no component has that name \
             (the components are: {})",
            component.name,
            names_of(components)
        )))
    }
}

/// The error for a name that no component of `components` has. `said` says
/// what was asked and that no component has the name; the error adds the
/// names that there are.
pub(crate) fn no_such_component(said: &str, components: &[Component]) -> Error {
    Error::new(if components.is_empty() {
        format!("{said}: no components are defined")
    } else {
        format!("{said} (the components are: {})", names_of(components))
    })
}

/// The names of `components`, for a message.
pub(crate) fn names_of(components: &[Component]) -> String {
    let names: Vec<&str> = components.iter().map(|component| component.name.as_str()).collect();
    names.join(", ")
}
