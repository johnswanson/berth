//! Lua component files: a file is loaded into an interpreter of its own, and
//! evaluates to one description or to a list of descriptions. A function in a
//! description becomes a hook that calls the function.
//!
//! Lua code reaches the engine's helpers through the global table `berth`,
//! which has one function for each row of [`HELPERS`].

use std::path::Path;

use mlua::serde::{DeserializeOptions, SerializeOptions};
use mlua::{Function, Lua, LuaSerdeExt, MultiValue, Table, Value};
use serde_json::json;

use crate::component::{Data, Description, Hook};
use crate::engine::Helpers;
use crate::Error;

/// A helper as Lua calls it: it takes the arguments of the Lua call, as plain
/// data, and returns the result of the Lua call.
type Helper = fn(&Helpers<'_>, &[Data]) -> Result<Data, Error>;

/// Every helper that Lua can call, by its name in the table `berth`. A helper
/// can be called only while a hook runs.
const HELPERS: &[(&str, Helper)] = &[
    ("listens", crate::probe::listens_from_lua),
    ("http_status", crate::probe::http_status_from_lua),
    ("start_process", start_process),
    ("stop_processes", stop_processes),
    ("port", port),
    ("ports_in_use", ports_in_use),
    ("mark_port_unused", mark_port_unused),
    ("has_processes", has_processes),
    ("print", print),
];

/// `berth.print(text)`: prints the text, exactly, as output of `berth logs`.
/// Only for a logs hook. Returns nothing.
fn print(helpers: &Helpers<'_>, arguments: &[Data]) -> Result<Data, Error> {
    let [Data::String(text)] = arguments else {
        return Err(Error::new("berth.print takes a text"));
    };
    helpers.print(text)?;
    Ok(Data::Null)
}

/// `berth.start_process(component, command)`: `command` is a list of the
/// program and its arguments. Returns the process id.
fn start_process(helpers: &Helpers<'_>, arguments: &[Data]) -> Result<Data, Error> {
    const USAGE: &str = "berth.start_process takes a component's name and a command, which is a \
                         list of the program and its arguments";
    let [Data::String(component), Data::Array(words)] = arguments else {
        return Err(Error::new(USAGE));
    };
    let command: Vec<String> = words.iter().filter_map(Data::as_str).map(str::to_string).collect();
    if command.is_empty() || command.len() != words.len() {
        return Err(Error::new(USAGE));
    }
    Ok(json!(helpers.start_process(component, &command)?))
}

/// `berth.stop_processes(component)`. Returns nothing.
fn stop_processes(helpers: &Helpers<'_>, arguments: &[Data]) -> Result<Data, Error> {
    let [Data::String(component)] = arguments else {
        return Err(Error::new("berth.stop_processes takes a component's name"));
    };
    helpers.stop_processes(component)?;
    Ok(Data::Null)
}

/// `berth.port(component, label)`. Returns the number of the port, or nothing
/// when the instance has given that port no number.
fn port(helpers: &Helpers<'_>, arguments: &[Data]) -> Result<Data, Error> {
    let [Data::String(component), Data::String(label)] = arguments else {
        return Err(Error::new("berth.port takes a component's name and a port's label"));
    };
    Ok(json!(helpers.port(component, label)?))
}

/// `berth.ports_in_use(component)`. Returns a table from each label of a
/// port that the component uses in this run to the port's number.
fn ports_in_use(helpers: &Helpers<'_>, arguments: &[Data]) -> Result<Data, Error> {
    let [Data::String(component)] = arguments else {
        return Err(Error::new("berth.ports_in_use takes a component's name"));
    };
    Ok(json!(helpers.ports_in_use(component)?))
}

/// `berth.mark_port_unused(settings, component, label)`. Returns the
/// settings with the port marked unused for the run.
fn mark_port_unused(helpers: &Helpers<'_>, arguments: &[Data]) -> Result<Data, Error> {
    let [settings @ Data::Object(_), Data::String(component), Data::String(label)] = arguments
    else {
        return Err(Error::new(
            "berth.mark_port_unused takes the settings, a component's name, and a port's label",
        ));
    };
    Ok(helpers.mark_port_unused(settings, component, label))
}

/// `berth.has_processes(component)`. Returns true or false.
fn has_processes(helpers: &Helpers<'_>, arguments: &[Data]) -> Result<Data, Error> {
    let [Data::String(component)] = arguments else {
        return Err(Error::new("berth.has_processes takes a component's name"));
    };
    Ok(json!(helpers.has_processes(component)?))
}

/// Run in each interpreter once the table `berth` exists. Defines
/// `berth.process_component(name, command)`, which a file calls as it loads:
/// it returns the description of a component that is the one process
/// `command`, a list of the program and its arguments. The description is a
/// table with `name`, `start`, `stop`, and `status`, which the file can
/// change before it returns the table.
const PROCESS_COMPONENT: &str = r#"
function berth.process_component(name, command)
  local usage = "berth.process_component takes a component's name and a command, which is a "
    .. "list of the program and its arguments"
  if type(name) ~= "string" or type(command) ~= "table" or #command == 0 then
    error(usage)
  end
  for _, word in ipairs(command) do
    if type(word) ~= "string" then
      error(usage)
    end
  end
  return {
    name = name,
    start = function(context)
      return { pid = berth.start_process(name, command) }
    end,
    stop = function(context)
      berth.stop_processes(name)
    end,
    status = function(context)
      return { state = berth.has_processes(name) and "running" or "stopped" }
    end,
  }
end
"#;

/// Run in each interpreter before the file. Makes `error(message)` raise the
/// message without the position that Lua adds by default, so that the user
/// sees the message as the author wrote it. `error(message, 1)` still adds
/// the position.
const PRELUDE: &str = r#"
local raise = error
function error(message, level)
  if level == nil then
    level = 0
  elseif level > 0 then
    level = level + 1
  end
  return raise(message, level)
end
"#;

/// Evaluates the Lua file at `path` in an interpreter of its own. Returns
/// the interpreter, the last part of the file's name, and the value that the
/// file returned. An error does not name the file: the caller adds the name.
fn evaluate(path: &Path) -> Result<(Lua, String, Value), Error> {
    let source = std::fs::read(path).map_err(|e| Error::new(e.to_string()))?;
    // Positions in Lua's messages name the file by its last part.
    let file = path.file_name().unwrap_or(path.as_os_str()).to_string_lossy().into_owned();
    let lua = Lua::new();
    let evaluate = || -> mlua::Result<Value> {
        lua.load(PRELUDE).set_name("=berth").exec()?;
        let berth = lua.create_table()?;
        for (name, _) in HELPERS {
            let message = format!("berth.{name} can be called only from a hook");
            berth.set(
                *name,
                lua.create_function(move |_, _: MultiValue| -> mlua::Result<()> {
                    Err(mlua::Error::runtime(message.clone()))
                })?,
            )?;
        }
        lua.globals().set("berth", berth)?;
        lua.load(PROCESS_COMPONENT).set_name("=berth").exec()?;
        lua.load(source).set_name(format!("={file}")).eval()
    };
    let value = evaluate().map_err(|e| Error::new(message_of(&e)))?;
    Ok((lua, file, value))
}

/// Loads the Lua file at `path`, and returns the descriptions that it defines,
/// unchecked. An error does not name the file: the caller adds the name.
pub(crate) fn load(path: &Path) -> Result<Vec<Description>, Error> {
    let (lua, file, value) = evaluate(path)?;

    let Value::Table(table) = value else {
        return Err(Error::new(format!(
            "the file must return a component or a list of components, and it returned {}",
            noun(&value)
        )));
    };
    // A list has the keys 1, 2, and so on, and a description has names.
    if table.raw_len() == 0 {
        return Ok(vec![description(&lua, &file, &table, "component", hook)?]);
    }
    let mut descriptions = Vec::new();
    for item in table.sequence_values::<Value>() {
        match item.map_err(|e| Error::new(message_of(&e)))? {
            Value::Table(item) => descriptions.push(description(&lua, &file, &item, "component", hook)?),
            other => {
                return Err(Error::new(format!(
                    "each item of the list that the file returns must be a component, and one \
                     is {}",
                    noun(&other)
                )));
            }
        }
    }
    Ok(descriptions)
}

/// Loads the Lua file at `path`, which defines a port mapper, and returns the
/// mapper's description, unchecked. A function of the description becomes a
/// hook that takes a record with `settings`, `component`, and `label`, and
/// calls the function with those three values. The functions of the table
/// `berth` cannot be called from it. An error does not name the file: the
/// caller adds the name.
pub(crate) fn load_mapper(path: &Path) -> Result<Description, Error> {
    let (lua, file, value) = evaluate(path)?;
    match value {
        Value::Table(table) => description(&lua, &file, &table, "port mapper", mapper_function),
        other => Err(Error::new(format!(
            "the file must return a port mapper, and it returned {}",
            noun(&other)
        ))),
    }
}

/// Makes a hook from the function `function`, the field `field` of a
/// description in the file `file`.
type MakeHook = fn(Lua, &str, &str, Function) -> Hook;

/// Makes a description from a Lua table: a function becomes a hook, which
/// `make_hook` makes, and every other value becomes plain data. `what` says
/// what the table describes, for a message.
fn description(
    lua: &Lua,
    file: &str,
    table: &Table,
    what: &str,
    make_hook: MakeHook,
) -> Result<Description, Error> {
    let mut description = Description::new();
    for pair in table.pairs::<Value, Value>() {
        let (key, value) = pair.map_err(|e| Error::new(message_of(&e)))?;
        let Value::String(key) = key else {
            return Err(Error::new(format!(
                "a {what}'s fields have names, and one has the key {}",
                noun(&key)
            )));
        };
        let field = key.to_string_lossy();
        description = match value {
            Value::Function(function) => {
                description.set(&field, make_hook(lua.clone(), file, &field, function))
            }
            // Every field that holds a table holds a list, so an empty table
            // is an empty list.
            value => {
                let options = DeserializeOptions::new().encode_empty_tables_as_array(true);
                let data: Data = lua.from_value_with(value, options).map_err(|e| {
                    Error::new(format!("the field \"{field}\" is not plain data: {}", message_of(&e)))
                })?;
                description.set(&field, data)
            }
        };
    }
    Ok(description)
}

/// A hook that calls `function` with the hook's argument, and returns what
/// `function` returns. While `function` runs, the functions of the table
/// `berth` call the helpers.
fn hook(lua: Lua, file: &str, field: &str, function: Function) -> Hook {
    let (file, field) = (file.to_string(), field.to_string());
    Hook::new(move |helpers, argument| {
        let call = || -> mlua::Result<Value> {
            let argument = to_lua(&lua, argument)?;
            let berth: Table = lua.globals().get("berth")?;
            lua.scope(|scope| {
                for (name, helper) in HELPERS {
                    let function = scope.create_function(move |lua, arguments: MultiValue| {
                        let arguments = arguments
                            .into_iter()
                            .map(|argument| lua.from_value(argument))
                            .collect::<mlua::Result<Vec<Data>>>()?;
                        let result = helper(helpers, &arguments).map_err(mlua::Error::external)?;
                        to_lua(lua, &result)
                    })?;
                    berth.set(*name, function)?;
                }
                function.call(argument)
            })
        };
        let result = call().map_err(|e| Error::new(message_of(&e)))?;
        lua.from_value(result).map_err(|e| {
            Error::new(format!(
                "{file}: the function \"{field}\" returned a value that is not plain data: {}",
                message_of(&e)
            ))
        })
    })
}

/// A hook that takes a record with `settings`, `component`, and `label`,
/// calls `function` with those three values, and returns what `function`
/// returns.
fn mapper_function(lua: Lua, file: &str, field: &str, function: Function) -> Hook {
    let (file, field) = (file.to_string(), field.to_string());
    Hook::new(move |_, question| {
        let call = || -> mlua::Result<Value> {
            let arguments = ["settings", "component", "label"]
                .iter()
                .map(|key| to_lua(&lua, &question[*key]))
                .collect::<mlua::Result<MultiValue>>()?;
            function.call(arguments)
        };
        let result = call().map_err(|e| Error::new(message_of(&e)))?;
        lua.from_value(result).map_err(|e| {
            Error::new(format!(
                "{file}: the function \"{field}\" returned a value that is not plain data: {}",
                message_of(&e)
            ))
        })
    })
}

/// Plain data as a Lua value. Nothing becomes `nil`.
fn to_lua(lua: &Lua, data: &Data) -> mlua::Result<Value> {
    let options = SerializeOptions::new().serialize_none_to_null(false).serialize_unit_to_null(false);
    lua.to_value_with(data, options)
}

/// The message of an error from Lua, as the user should see it: the message
/// that the Lua code or a helper raised, without a stack traceback.
fn message_of(error: &mlua::Error) -> String {
    match error {
        mlua::Error::CallbackError { cause, .. } => message_of(cause),
        mlua::Error::ExternalError(cause) => cause.to_string(),
        mlua::Error::SyntaxError { message, .. } => message.clone(),
        mlua::Error::RuntimeError(message) => match message.split_once("\nstack traceback:") {
            Some((message, _)) => message.to_string(),
            None => message.clone(),
        },
        other => other.to_string(),
    }
}

/// Says what `value` is, for an error message.
fn noun(value: &Value) -> String {
    match value {
        Value::Nil => "nothing".to_string(),
        Value::Boolean(_) => "true or false".to_string(),
        Value::Integer(_) | Value::Number(_) => "a number".to_string(),
        Value::String(_) => "text".to_string(),
        Value::Table(_) => "a table".to_string(),
        Value::Function(_) => "a function".to_string(),
        other => format!("a {}", other.type_name()),
    }
}
