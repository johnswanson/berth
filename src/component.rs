//! The component contract: what a description holds, and how it is checked.

use std::rc::Rc;

use serde_json::json;

use crate::Error;
use crate::engine::Helpers;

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
#[derive(Clone, Default)]
pub struct Description {
    fields: Vec<(String, Field)>,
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
    /// arguments, run in the worktree's root.
    pub fn process(name: &str, command: Vec<String>) -> Description {
        let (start_name, stop_name) = (name.to_string(), name.to_string());
        Description::named(name)
            .hook("start", move |helpers, _| {
                let pid = helpers.start_process(&start_name, &command)?;
                Ok(json!({ "pid": pid }))
            })
            .hook("stop", move |helpers, _| {
                helpers.stop_processes(&stop_name)?;
                Ok(Data::Null)
            })
    }

    fn get(&self, field: &str) -> Option<&Field> {
        self.fields.iter().find(|(name, _)| name == field).map(|(_, value)| value)
    }

    fn hook_field(&self, field: &str) -> Option<Hook> {
        match self.get(field) {
            Some(Field::Hook(hook)) => Some(hook.clone()),
            _ => None,
        }
    }
}

/// A description that passed its check.
pub(crate) struct Component {
    pub name: String,
    pub start: Option<Hook>,
    pub status: Option<Hook>,
    pub stop: Option<Hook>,
}

impl Component {
    pub(crate) fn check(description: &Description) -> Result<Component, Error> {
        let name = match description.get("name") {
            Some(Field::Data(Data::String(name))) => name.clone(),
            _ => return Err(Error::new("a component has no name")),
        };
        Ok(Component {
            name,
            start: description.hook_field("start"),
            status: description.hook_field("status"),
            stop: description.hook_field("stop"),
        })
    }
}
