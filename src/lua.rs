//! Lua component files: a file is loaded into an interpreter of its own, and
//! evaluates to one description or to a list of descriptions. A function in a
//! description becomes a hook that calls the function.
//!
//! Lua code reaches berth's helpers through the global table `berth`, which
//! has one function for each helper of [`HELPERS`], and the three functions
//! that [`PROCESS_COMPONENT`], [`CONTAINER_COMPONENT`], and [`REMOVE_ENV`]
//! define in Lua.

use std::collections::BTreeMap;
use std::path::Path;
use std::rc::Rc;

use mlua::serde::{DeserializeOptions, SerializeOptions};
use mlua::{Function, Lua, LuaSerdeExt, MultiValue, Table, Value};

use crate::component::{Data, Description, Hook};
use crate::container::Definition;
use crate::helpers::{Call, HELPERS, Place};
use crate::{Error, layers};

/// A Lua file that a config file names, as berth loads it.
#[derive(Clone, Copy)]
pub(crate) struct LuaFile<'a> {
    /// The path of the file.
    pub path: &'a Path,
    /// The root of the worktree that the file is loaded for, or `None` when
    /// the command runs in no worktree.
    pub root: Option<&'a Path>,
    /// The directory of the config file that names the file. In the file,
    /// `require(NAME)` loads the file `NAME.lua` of this directory, and a
    /// dotted name loads a file of a directory below it.
    pub modules: &'a Path,
    /// The environment of the command, which says where the user directory
    /// is.
    pub env: &'a BTreeMap<String, String>,
}

/// Run in each interpreter once the table `berth` exists. Defines
/// `berth.process_component(name, command)`, which a file calls as it loads:
/// it returns the description of a component that is the one process
/// `command`, a list of the program and its arguments. The description is a
/// table with `name`, `start`, `stop`, and `status`, which the file can
/// change before it returns the table.
///
/// The text returns a function that makes the same description and does not
/// check its arguments.
const PROCESS_COMPONENT: &str = r#"
local function process_component(name, command)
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
  return process_component(name, command)
end
return process_component
"#;

/// Run in each interpreter once the table `berth` exists, with one argument:
/// a function that fails when its argument is not a container definition.
/// Defines `berth.container_component(definition)`, which a file calls as it
/// loads: it returns the description of a component that is one container.
///
/// A definition is a table with these fields:
///
/// - `name`, text, required: the name of the component.
/// - `image`, text, required: the image without a version, such as
///   `postgres`.
/// - `version`, text, required: the version of the image when the
///   component's `--with NAME:VERSION` entry gives none. Here and in the
///   entry, `oldest` and `latest` stand for the oldest and the newest
///   supported version that has an image. berth looks that version up when
///   it creates the container, and the container keeps it.
/// - `end_of_life`, text: the product of endoflife.date whose data lists the
///   supported versions, such as `postgresql`. Without it, `oldest` and
///   `latest` are errors.
/// - `ports`, a table from each port label to the number of the port inside
///   the container. berth publishes each on the loopback address, on the
///   number that the instance gave the label.
/// - `env`, a table from the names of variables to texts: the environment of
///   the container.
/// - `command`, a list of texts: the command of the container, in place of
///   the image's own.
/// - `ready`, a table with `exec`, a command that succeeds when run in the
///   container once the container is ready, which is a list of the program
///   and its arguments; or `tcp`, the label of a port that accepts a
///   connection once the container is ready; or both. berth records the
///   field on the container that it creates.
///
/// The description is a table with `name`, `on_by_default`, which is false,
/// `ports`, and the hooks `configure`, `restart_value`, `start`, `stop`,
/// `status`, `ready`, and `logs`. The file can change the table before it
/// returns it. Each hook calls the `berth.container_*` function of its name
/// with the definition, so a file can also write its own hooks around those
/// functions.
///
/// In its second form, the argument is a table with `definition`, a function
/// that takes the settings and returns a definition without `name`; `name`,
/// text, the name of the component; and `port_labels`, a list of the labels
/// of the definition's ports, which is empty when absent. The description is
/// the same, with these differences: `configure` and `start` call the
/// function with the settings and fail, with an error that names the
/// component, when the result holds `name` or when its `ports` have other
/// labels than `port_labels`; `stop`, `status`, and `logs` pass a definition
/// that holds only the name; and `ready` passes that definition too when the
/// function or the check of its result fails.
const CONTAINER_COMPONENT: &str = r#"
local check = ...
local function noun(value)
  if value == nil then
    return "nothing"
  elseif type(value) == "string" then
    return "text"
  end
  return "a " .. type(value)
end
-- The labels of the list `labels`, each in quotes, with commas between them.
local function quoted(labels)
  local texts = {}
  for index, label in ipairs(labels) do
    texts[index] = '"' .. label .. '"'
  end
  return table.concat(texts, ", ")
end
local function computed_component(form)
  local usage = "berth.container_component takes a container definition, or a table with "
    .. '"name", the name of the component, "port_labels", a list of the labels of the '
    .. 'container\'s ports, and "definition", a function that takes the settings and returns '
    .. "the rest of the container definition"
  local name = form.name
  local port_labels = form.port_labels or {}
  if type(name) ~= "string" or name == "" or type(port_labels) ~= "table"
    or type(form.definition) ~= "function" then
    error(usage)
  end
  for field in pairs(form) do
    if field ~= "name" and field ~= "port_labels" and field ~= "definition" then
      error(usage)
    end
  end
  local listed = {}
  for key, label in pairs(port_labels) do
    if type(key) ~= "number" or type(label) ~= "string" then
      error(usage)
    end
    listed[#listed + 1] = label
  end
  table.sort(listed)
  local returned = 'component ' .. name .. ': the function "definition" of berth.container_component '
  -- The whole definition of a run with `settings`. Fails when the function
  -- returns a name, or ports with other labels than `port_labels`.
  local function definition(settings)
    local rest = form.definition(settings)
    if type(rest) ~= "table" then
      error(returned .. "must return a table, the container definition without its name, and "
        .. "it returned " .. noun(rest))
    end
    if rest.name ~= nil then
      error(returned .. 'returned a definition with the field "name", and the container has '
        .. "the name of its component")
    end
    local labels = {}
    for label in pairs(type(rest.ports) == "table" and rest.ports or {}) do
      labels[#labels + 1] = tostring(label)
    end
    table.sort(labels)
    if table.concat(labels, "\n") ~= table.concat(listed, "\n") then
      local ports = "no port"
      if #labels > 0 then
        ports = (#labels == 1 and "the port " or "the ports ") .. quoted(labels)
      end
      error(returned .. "returned a definition with " .. ports .. ', and "port_labels" lists '
        .. (#listed == 0 and "nothing" or quoted(listed)) .. ": the two must have the same labels")
    end
    local made = { name = name }
    for field, value in pairs(rest) do
      made[field] = value
    end
    return made
  end
  return {
    name = name,
    on_by_default = false,
    ports = port_labels,
    configure = function(settings)
      berth.container_check(definition(settings), settings)
      return settings
    end,
    restart_value = function(settings)
      return { container = name }
    end,
    start = function(context)
      return berth.container_start(definition(context.settings), context)
    end,
    stop = function(context)
      berth.container_stop({ name = name }, context)
    end,
    status = function(context)
      return berth.container_status({ name = name }, context)
    end,
    ready = function(context)
      -- The function fails when the instance has no saved settings.
      local made, computed = pcall(definition, context.settings)
      return berth.container_ready(made and computed or { name = name }, context)
    end,
    logs = function(context)
      berth.container_logs({ name = name }, context)
    end,
  }
end
function berth.container_component(definition)
  if type(definition) == "table" and definition.definition ~= nil then
    return computed_component(definition)
  end
  check(definition)
  local labels = {}
  for label in pairs(definition.ports or {}) do
    labels[#labels + 1] = label
  end
  table.sort(labels)
  return {
    name = definition.name,
    on_by_default = false,
    ports = labels,
    configure = function(settings)
      berth.container_check(definition, settings)
      return settings
    end,
    -- Nothing in a container changes after it is created, so no change of
    -- the settings restarts it.
    restart_value = function(settings)
      return { container = definition.name }
    end,
    start = function(context)
      return berth.container_start(definition, context)
    end,
    stop = function(context)
      berth.container_stop(definition, context)
    end,
    status = function(context)
      return berth.container_status(definition, context)
    end,
    ready = function(context)
      return berth.container_ready(definition, context)
    end,
    logs = function(context)
      berth.container_logs(definition, context)
    end,
  }
end
"#;

/// Run in each interpreter once the table `berth` exists. Defines
/// `berth.remove_env(settings, removals)`, which works everywhere:
/// `removals` is a table that can have `names` and `prefixes`, each a list
/// of texts. It appends the entries to `settings.env_remove.names` and
/// `settings.env_remove.prefixes`, which it makes when the settings lack
/// them, and returns nothing.
///
/// It is Lua text because it changes the caller's table, and a helper of
/// [`HELPERS`] gets a copy of each argument.
const REMOVE_ENV: &str = r#"
local function is_list_of_texts(list)
  if type(list) ~= "table" then
    return false
  end
  local count = 0
  for _ in pairs(list) do
    count = count + 1
  end
  for index = 1, count do
    if type(list[index]) ~= "string" then
      return false
    end
  end
  return true
end
function berth.remove_env(settings, removals, ...)
  local wrong = type(settings) ~= "table" or type(removals) ~= "table" or select('#', ...) > 0
  if not wrong then
    for field, list in pairs(removals) do
      if (field ~= "names" and field ~= "prefixes") or not is_list_of_texts(list) then
        wrong = true
      end
    end
  end
  if wrong then
    error("berth.remove_env takes the settings and a table that can have the fields names and "
      .. "prefixes, each a list of texts")
  end
  settings.env_remove = settings.env_remove or {}
  for _, field in ipairs({ "names", "prefixes" }) do
    local kept = settings.env_remove[field] or {}
    for _, text in ipairs(removals[field] or {}) do
      kept[#kept + 1] = text
    end
    settings.env_remove[field] = kept
  end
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

/// A new interpreter with the table `berth`, for a file whose place is
/// `place`. A helper that works everywhere works from the start, and each
/// other helper fails until a hook runs. Returns the interpreter and the
/// function that [`PROCESS_COMPONENT`] returns.
fn interpreter(place: Place) -> mlua::Result<(Lua, Function)> {
    let place = Rc::new(place);
    let lua = Lua::new();
    lua.load(PRELUDE).set_name("=berth").exec()?;
    let berth = lua.create_table()?;
    for helper in HELPERS {
        let function = match helper.call {
            Call::InHook(_) => {
                let message = format!("berth.{} can be called only from a hook", helper.name);
                lua.create_function(move |_, _: MultiValue| -> mlua::Result<()> {
                    Err(mlua::Error::runtime(message.clone()))
                })?
            }
            Call::Everywhere(call) => {
                let place = Rc::clone(&place);
                lua.create_function(move |lua, arguments: MultiValue| {
                    let result = call(&place, &plain(lua, arguments)?)
                        .map_err(|failure| mlua::Error::external(helper.error(failure)))?;
                    to_lua(lua, &result)
                })?
            }
        };
        berth.set(helper.name, function)?;
    }
    lua.globals().set("berth", berth)?;
    let process_component = lua.load(PROCESS_COMPONENT).set_name("=berth").eval()?;
    let check = lua.create_function(|lua, definition: Value| {
        let definition: Data = lua.from_value(definition)?;
        Definition::check(&definition).map_err(mlua::Error::external)?;
        Ok(())
    })?;
    lua.load(CONTAINER_COMPONENT).set_name("=berth").call::<()>(check)?;
    lua.load(REMOVE_ENV).set_name("=berth").exec()?;
    Ok((lua, process_component))
}

/// Makes `require(NAME)` in `lua` load a file below the directory `modules`,
/// and nothing else: no path of Lua's own is searched. `NAME` is the path of
/// the file from `modules`, without `.lua` and with a dot in the place of
/// each `/`: `shared` is `shared.lua`, and `berth.shared` is
/// `berth/shared.lua`. A name with an empty part, a slash, or a backslash is
/// an error, so no name is the path of a file outside `modules`. As in every
/// Lua, `require` runs a module once for each interpreter and then returns
/// the same value, and gives the module its name and its path as arguments.
fn require_from(lua: &Lua, modules: &Path) -> mlua::Result<()> {
    let modules = modules.to_path_buf();
    let searcher = lua.create_function(move |lua, name: String| {
        // No part is `..`, because a part holds no dot.
        if name.split('.').any(|part| part.is_empty() || part.contains(['/', '\\'])) {
            return Err(mlua::Error::runtime(format!(
                "require(\"{name}\"): the name of a module is the path of a file from {} without \
                 \".lua\", with a dot in the place of each \"/\", as \"berth.shared\" is the name of \
                 berth/shared.lua: no part between the dots is empty, and no part has a slash or a \
                 backslash",
                modules.display()
            )));
        }
        let file = format!("{}.lua", name.replace('.', "/"));
        let path = modules.join(&file);
        let source = std::fs::read(&path).map_err(|e| {
            mlua::Error::runtime(match e.kind() {
                std::io::ErrorKind::NotFound => format!(
                    "require(\"{name}\"): there is no file {file} in {}, the directory of the \
                     config file, which is the only directory that require searches",
                    modules.display()
                ),
                _ => format!("require(\"{name}\"): {}: {e}", path.display()),
            })
        })?;
        let loader = lua.load(source).set_name(format!("={file}")).into_function()?;
        Ok((loader, path.to_string_lossy().into_owned()))
    })?;
    let package: Table = lua.globals().get("package")?;
    package.set("searchers", [searcher])?;
    package.set("path", "")?;
    package.set("cpath", "")
}

/// Evaluates the Lua file `file` in an interpreter of its own. Returns the
/// interpreter, the last part of the file's name, and the value that the
/// file returned. An error does not name the file: the caller adds the name.
fn evaluate(file: LuaFile) -> Result<(Lua, String, Value), Error> {
    let source = std::fs::read(file.path).map_err(|e| Error::new(e.to_string()))?;
    // Positions in Lua's messages name the file by its last part.
    let name = file.path.file_name().unwrap_or(file.path.as_os_str()).to_string_lossy().into_owned();
    let evaluate = || -> mlua::Result<(Lua, Value)> {
        let global_config_file = layers::global_config_file(file.env);
        let (lua, _) = interpreter(Place {
            root: file.root.map(Path::to_path_buf),
            global_config_file: global_config_file.map(|path| layers::tilde_path(&path, file.env)),
        })?;
        require_from(&lua, file.modules)?;
        let value = lua.load(source).set_name(format!("={name}")).eval()?;
        Ok((lua, value))
    };
    let (lua, value) = evaluate().map_err(|e| Error::new(message_of(&e)))?;
    Ok((lua, name, value))
}

/// The description of a component that is the one process `command`, a
/// program and its arguments: what `berth.process_component(name, command)`
/// returns, without the check of the arguments.
pub(crate) fn process_component(name: &str, command: &[String]) -> Description {
    let table = || -> mlua::Result<(Lua, Table)> {
        // The Lua text of berth reads neither field.
        let (lua, process_component) = interpreter(Place { root: None, global_config_file: None })?;
        let table = process_component.call((name, command))?;
        Ok((lua, table))
    };
    let made = table().map_err(|e| Error::new(message_of(&e)));
    let made = made.and_then(|(lua, table)| description(&lua, "berth", &table, "component", hook));
    made.expect("berth's own Lua text makes the description of a process component")
}

/// Loads the Lua file `file`, and returns the descriptions that the file
/// defines, unchecked. An error does not name the file: the caller adds the
/// name.
pub(crate) fn load(file: LuaFile) -> Result<Vec<Description>, Error> {
    let (lua, file, value) = evaluate(file)?;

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

/// Loads the Lua file `file`, which defines a port mapper. Returns the
/// mapper's description, unchecked. A function of the description becomes a
/// hook that takes a record with `settings`, `component`, and `label`, and
/// calls the function with those three values. Of the functions of the table
/// `berth`, it can call those that work everywhere. An error does not name
/// the file: the caller adds the name.
pub(crate) fn load_mapper(file: LuaFile) -> Result<Description, Error> {
    let (lua, file, value) = evaluate(file)?;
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
/// `berth` that work only in a hook call their helpers.
fn hook(lua: Lua, file: &str, field: &str, function: Function) -> Hook {
    let (file, field) = (file.to_string(), field.to_string());
    Hook::new(move |helpers, argument| {
        let call = || -> mlua::Result<Value> {
            let argument = to_lua(&lua, argument)?;
            let berth: Table = lua.globals().get("berth")?;
            lua.scope(|scope| {
                for helper in HELPERS {
                    let Call::InHook(call) = helper.call else {
                        continue;
                    };
                    let function = scope.create_function(move |lua, arguments: MultiValue| {
                        let result = call(helpers, &plain(lua, arguments)?)
                            .map_err(|failure| mlua::Error::external(helper.error(failure)))?;
                        to_lua(lua, &result)
                    })?;
                    berth.set(helper.name, function)?;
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

/// The arguments of a Lua call as plain data.
fn plain(lua: &Lua, arguments: MultiValue) -> mlua::Result<Vec<Data>> {
    arguments.into_iter().map(|argument| lua.from_value(argument)).collect()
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
