# Writing a component

A component is one part of an instance: a process, a container, or a piece of configuration. You describe it in a
Lua file, and list the file under `components` in a config file: the repository's `berth.toml`, your global config
file, or a project of yours. [Configuring berth](configuration.md) says which to choose.

A component file returns one component, or a list of components. A component is a table: some fields are data, and
some are functions, called hooks, that berth calls at set moments. The files of
[`examples/repository/berth`](../examples/repository/berth) are four small components; real ones can be much
larger.

berth runs Lua 5.4 with its standard library, and loads each file into an interpreter of its own, so two files share
no globals. Two files share code through a [module](#modules) that each loads with `require`.

## Four examples

### A process

[`ticker.lua`](../examples/repository/berth/ticker.lua) is one process. `berth.process_component(name, command)`
builds the whole component: a start hook that starts the command, a stop hook, and a status hook.

```lua
return berth.process_component("ticker", { "sh", "-c", "while true; do date; sleep 1; done" })
```

The command is a list of the program and its arguments. No shell reads it, unless the program is a shell. The
function returns a table, so a file can set more fields before it returns it, such as `after` or `on_by_default`.

### Configuration only

[`app-env.lua`](../examples/repository/berth/app-env.lua) starts nothing. Its configure hook sets variables in the
environment of every process of the instance:

```lua
  configure = function(settings)
    settings.env.APP_ENV = settings.options["app-env"]
    settings.env.API_HOST = berth.required_value(settings, "api_host")

    -- "web" has no port in use while it is off. The URL is then nil, and
    -- the variable stays unset.
    settings.env.APP_URL = berth.http_url("127.0.0.1", berth.ports_in_use("web").http)
```

A configure hook takes the settings and returns them, changed. [Settings](#the-settings) lists what they hold.
`berth.required_value` reads one of the [values of the config files](configuration.md#values).

### An option, a port, and a readiness check

[`web.lua`](../examples/repository/berth/web.lua) serves a directory over HTTP. It adds the option `--web-dir DIR`
to `berth up`, and declares one port with the label `http`:

```lua
  options = {
    {
      name = "web-dir",
      value = "DIR",
      default = ".",
      help = "Serve the directory DIR of the worktree",
    },
  },
  ports = { "http" },
```

Its start hook starts the server on the number that berth gave the port, and returns the component's state, which
berth saves and hands to the later hooks:

```lua
  start = function(context)
    local pid = berth.start_process(NAME, {
      "python3", "-m", "http.server", tostring(berth.port(NAME, "http")),
      "--bind", "127.0.0.1",
      "--directory", context.settings.web_dir,
    })
    return { pid = pid }
  end,
```

Its ready hook returns false until the server answers:

```lua
  ready = function(context)
    return berth.http_status(url()) == 200
  end,
```

The hook does not check that the server still runs, because berth makes that check itself. When a ready hook returns
false, and the component started a process in this run of `up` and now has no process, `up` fails at once:

```
berth: component web: its process exited before the component was ready: see berth logs web
```

No component can turn the rule off. A component whose process exits by design, such as a one-time build, has a ready
hook that returns true once the process has left its output. The rule does not apply to a component that started no
process in the run, such as a container component.

### A container

[`cache.lua`](../examples/repository/berth/cache.lua) is a Redis container. `berth.container_component(definition)`
builds the whole component:

```lua
return berth.container_component({
  name = "cache",
  image = "redis",
  version = "7-alpine",
  ports = { redis = 6379 },
  ready = { exec = { "redis-cli", "ping" } },
})
```

[Containers](#containers) describes the definition.

## The fields of a component

Only `name` is required. A field that this table does not list is an error.

| Field | Kind | Meaning |
|---|---|---|
| `name` | text | The component's name, unique among the components of its config file. A component [replaces](configuration.md#how-the-layers-combine) one of the same name from a less personal layer. |
| `after`, `before` | lists of names | This component comes after, or before, each named component that is on. |
| `on_by_default` | true or false | False turns the component off unless `--with NAME` names it. True when absent. |
| `on` | hook | Takes the options and returns true or false: whether the component is on. Replaces `on_by_default` and `--with`. `--without NAME` still turns the component off. |
| `off_message` | text | The error of `berth restart NAME` when the `on` hook turned the component off. |
| `on_with` | name | The component is on exactly when the named component is. Replaces `on_by_default` and `--with`. `--without NAME` still turns the component off. A component cannot have both `on` and `on_with`. |
| `options` | list of records | The options that the component adds to `berth up`. |
| `ports` | list of labels | The ports that the component has. berth gives each a number. |
| `configure` | hook | Takes the settings and returns them, changed. |
| `restart_value` | hook | Takes the settings and returns any data. Decides whether a rerun of `up` restarts the component. |
| `start` | hook | Takes a context. Starts the component, and returns its state, which berth saves. |
| `ready` | hook | Takes a context. Returns true when the component is ready, and false for "not yet". An error means that it can no longer become ready. A false result after the component's process exited [is an error](#an-option-a-port-and-a-readiness-check). Without the hook, a component is ready once started. |
| `status` | hook | Takes a context. Returns a record whose `state` is `"running"` or `"stopped"`. `berth status` prints the record's other fields. Without the hook, a component is running while it has a process. |
| `stop` | hook | Takes a context. Stops the component. It must succeed when the component is not running. |
| `logs` | hook | Takes a context. Prints the component's log with `berth.print`, in place of the component's log file. |

A hook takes one argument and returns one result. Both are plain data: tables, texts, numbers, true, false, and nil.

A component with none of `start`, `stop`, and `status` only configures: `status` does not list it, and `restart` and
`logs` refuse it.

### Options

Each record of `options` adds an option `--NAME VALUE` to `berth up`, which the instance saves. Every option takes
exactly one value, and the value is always text.

| Field | Meaning |
|---|---|
| `name` | Required. The option without its dashes: lowercase letters, digits, and hyphens, starting with a letter. |
| `value` | What `--help` calls the value. `VALUE` when absent. |
| `default` | The value when the option was never given. Without it, the options have no field for an option that was never given. |
| `help` | One line for `--help`. |
| `choices` | A list of texts with at least one entry: the values that the option accepts. Without it, the option accepts every value. |

A hook reads the value at `settings.options[NAME]`, as in `settings.options["web-dir"]`. An option cannot have the
name of one of berth's own options, or of an option that another component adds.

With `choices`, berth checks the value before any hook runs, so no hook needs a check of its own.
[`app-env.lua`](../examples/repository/berth/app-env.lua) declares the two values of its option:

```lua
  options = {
    {
      name = "app-env",
      value = "ENV",
      default = "development",
      choices = { "development", "test" },
      help = "Set the variable APP_ENV to ENV",
    },
  },
```

```console
$ berth up --app-env production
berth: --app-env production: the value must be development or test
```

berth checks the value from every source: the command line, the saved options, the `default_options` of a config
file, and `default`. A failed check changes nothing in the instance. A saved value that the choices no longer hold
fails in the same way, until `berth up` gives the option an accepted value.

`berth up` and `berth restart` check the value. `berth status`, `berth stop`, `berth down`, and `berth logs` do
not: with a saved value that the choices no longer hold, they still show the state of the instance and stop it.

`berth up --help` lists the values on the option's line, after `help`:

```
  --app-env ENV  Set the variable APP_ENV to ENV (values: development, test) (default: development) [app-env]
```

### The settings

The settings are one record that the configure hooks build in turn, and that every later hook reads at
`context.settings`. Before the first configure hook they hold:

| Field | Content |
|---|---|
| `root` | The worktree's root. |
| `instance_dir` | The instance directory. |
| `identity` | The instance's identity. |
| `options` | The options of `up`: `with`, a list of records with a `name` and, when one was given, a `version`; `without`, a list of names; and one text for each option that a component or the port mapper adds, under the option's name. |
| `containment` | `implementation`, which is `"kernel-enforced"` or `"best-effort"`, and `memory_limit`, in bytes, absent when there is no limit. A configure hook can set or remove `memory_limit`. |
| `env` | Variable names to texts: the environment that every process of the instance gets. |
| `secret_env` | The same, for [secrets](#secrets). |
| `values` | The [values of the config files](configuration.md#values), by key. An empty table when no config file sets one. |
| `env_remove` | `names` and `prefixes`, two lists of texts: the variables of the caller's environment that no process of the instance gets, by exact name and by the start of the name. |

A configure hook can add fields of its own, as `web.lua` adds `web_dir`. Give a field a name that no other
component is likely to choose.

### The context

`start`, `ready`, `status`, `stop`, and `logs` take a context:

| Field | Content |
|---|---|
| `settings` | The settings. |
| `state` | What the component's start hook last returned, or nil. |
| `down` | Only for `stop`: true when `berth down` is removing the instance, so that the component removes what it would keep for the next `up`. |
| `logs` | Only for `logs`: `tail`, how many lines of the end of the log to print, and `follow`, whether to go on printing what the log gains. |

`berth status`, `stop`, `down`, and `logs` run no configure hook. Their hooks get the settings that the last `up` or
`restart` saved, with `[secret NAME]` in place of each secret. When the instance has no saved settings, the settings
hold only `root`, `instance_dir`, `identity`, and empty `options`, and `state` is nil. A status hook and a stop hook
therefore must not assume a field that a configure hook adds.

## The order of a run

`berth up` does these steps in order. A failure in steps 1 to 7 leaves the instance as it was.

1. **Load.** berth loads each config file that applies to the worktree, the component files that they list, and
   the mapper file, drops each component that a more personal layer replaces, and checks every component against
   the fields above.
2. **Options.** berth lays the command line over the saved options, over the config files' defaults, over the
   declared defaults, and rejects a value that is not among the option's `choices`.
3. **Selection.** Each component is on or off: `--without`, then the `on` hook, then `--with` and `on_by_default`.
   A component with `on_with` is on when the component that it names is on, unless `--without` names the component
   itself.
4. **Order.** The components that are on are ordered by `after` and `before`. Components that neither field orders
   keep the order of the layers, of their config file, and of their file. A cycle is an error.
5. **Ports.** Each declared port of each component that is on gets its number.
6. **Configure.** The configure hooks run, in order, each on the settings that the one before returned.
7. **Plan.** berth calls each status hook and each restart value hook, decides what to start, restart, and stop, and
   checks that the ports of what it is about to start are free.
8. **Save.** berth saves the options, the selection, the settings, the ports, and the environment file, and
   applies the memory limit.
9. **Stop.** berth stops each running component that is now off or that must restart: its stop hook, then the
   processes that remain.
10. **Start.** The start hooks run, in order. Before a component starts, berth waits until each component that it
    comes after is ready.
11. **Wait.** With `--wait`, berth waits until every component is ready.

One order governs both the configure hooks and the starts. Every configure hook runs before the first start, so a
start hook sees what every component configured.

`before` lets a component place itself ahead of one that does not know it: a component that sets what `web` reads
lists `"web"` in its `before` field. An `after` or a `before` that names no loaded component is an error.

### A component that is on with another

The field `on_with = "web"` pairs a component with `web` without an `on` hook: the component is on exactly when
`web` is. It suits a component that configures what `web` reads, and a worker that is of use only beside `web`.

Say that the component `worker` has `on_with = "web"`. Then `berth up --without web` turns both off, and
`berth up --without worker` turns only `worker` off. `--with worker` does not turn `worker` on while `web` is off.
`web` can have an `on_with` field of its own: then both follow the component that the last field names. An
`on_with` that names no loaded component is an error, and so are `on_with` fields that form a cycle. `on_with`
decides only whether the component is on: give `after` or `before` as well when the order matters.

A hook that acts differently while another component is on asks `berth.is_on`, as the configure hook of
[`app-env.lua`](../examples/repository/berth/app-env.lua) does:

```lua
    -- "cache" is off unless `berth up --with cache` turns it on.
    if berth.is_on("cache") then
      settings.env.CACHE_URL = "redis://127.0.0.1:" .. berth.port("cache", "redis")
    end
```

### When a rerun restarts a component

A rerun of `up` leaves a running component alone when its restart value equals the value at its last start, and the
numbers of its ports are the same. Otherwise it stops and starts the component.

Without a `restart_value` hook, the value is the whole settings, apart from the other components' `--with` and
`--without` entries. So any changed option or variable restarts the component: `berth up --slot 3` restarts
`ticker`, which has no hook. A component that depends on little says so, as `web.lua` does:

```lua
  restart_value = function(settings)
    return { dir = settings.web_dir }
  end,
```

The hook gets each secret as a fingerprint, which changes when the secret does.

## The helpers

Lua code calls berth through the global table `berth`. Its functions are of three kinds:

- Two functions build a component while the file loads.
- A helper that needs no instance works everywhere: while the file loads, in a hook, and in a
  [port mapper file](port-mappers.md).
- A helper that needs the instance works only in a hook. Called while the file loads, or in a port mapper file, it
  fails with `berth.NAME can be called only from a hook`.

A helper that is called with the wrong arguments fails with a message that says what it takes, such as
`berth.shell_quote takes a text`.

| While the file loads | Returns |
|---|---|
| `berth.process_component(name, command)` | A component that is the one process `command`. |
| `berth.container_component(definition)` | A component that is one container. |
| `berth.container_component({ name, port_labels, definition })` | A component that is one container, whose [definition a function computes](#a-definition-computed-from-the-settings) from the settings. |

| Everywhere | Returns |
|---|---|
| `berth.shell_quote(text)` | The text in single quotes, which `sh` reads as one word that is the text, whatever characters the text has. |
| `berth.file_exists(path)` | Whether the path names something: true for a file and for a directory. |
| `berth.is_readable_file(path)` | Whether the path names a file that can be read. False for a directory. |
| `berth.read_file(path)` | The text of the file, or nil when there is no file. Fails for a file that exists and cannot be read. |
| `berth.write_file(path, text)` | Nothing. Puts the text in place of the file's content in one step, and makes the file when there is none. Fails with the path and the reason when it cannot write. |
| `berth.absolute_path(path)` | An absolute path unchanged, and a relative path joined to the worktree's root. |
| `berth.dns_label(text)` | The text as a DNS label: in lower case, with one hyphen in place of each run of characters outside a-z and 0-9, with no hyphen at either end, and cut to 63 characters. Nil when no character remains. |
| `berth.connect_host(host)` | The address at which a client reaches a server that listens on `host`: `"127.0.0.1"` for nil, `""`, `"0.0.0.0"`, and `"::"`, and every other host unchanged. |
| `berth.http_url(host, port [, path])` | The text `http://HOST:PORT/PATH`, with an IPv6 address in brackets. Nil when `port` is nil. |
| `berth.env_subset(variables, { prefixes = {...}, names = {...}, except = {...} })` | A new table with each entry of `variables` whose name starts with one of `prefixes` or is one of `names`, and is not one of `except`. Empty when `variables` is nil. |
| `berth.remove_env(settings, { names = {...}, prefixes = {...} })` | Nothing. It appends the entries to `settings.env_remove.names` and `settings.env_remove.prefixes`. |
| `berth.required_value(settings, key)` | `settings.values[key]`, one of the [values of the config files](configuration.md#values). Fails when the key is absent, with an error that names the key and the global config file. `settings` can be any table with a table `values`. |

| Only in a hook | What it does |
|---|---|
| `berth.start_process(component, command)` | Starts `command`, a list of the program and its arguments, in the background as a process of the component. Returns the process id. |
| `berth.has_processes(component)` | Returns whether the component has a process. |
| `berth.stop_processes(component)` | Stops the component's processes. Succeeds when there are none. |
| `berth.is_on(component)` | Returns whether the component is on. For a configure hook and every later hook. |
| `berth.port(component, label)` | Returns the number of the port, or nil when the instance has given that port no number. |
| `berth.ports_in_use(component)` | Returns a table from each label of a port that the component uses in this run to its number. Empty for a component that is off. |
| `berth.mark_port_unused(settings, component, label)` | For a configure hook: returns the settings with one of the component's own ports marked unused for the run. The port keeps its number, and `up` does not check that it is free. |
| `berth.listens(host, port [, timeout])` | Returns whether a TCP connection to the port succeeds. |
| `berth.http_status(url [, timeout])` | Returns the status code of an HTTP GET, or nil when no answer came. |
| `berth.print(text)` | For a logs hook: prints the text as output of `berth logs`. |
| `berth.container_check`, `container_start`, `container_stop`, `container_status`, `container_ready`, `container_logs` | The hooks of a container component, for a file that writes its own hooks around them. See [Containers](#containers). |

Notes on the helpers:

- **`berth.shell_quote`** is for a command line that a shell reads, such as the argument of `sh -c`:
  `{ "sh", "-c", "exec serve --dir " .. berth.shell_quote(dir) }`. A command that is a list of the program and its
  arguments, without a shell, needs no quotes.
- **`berth.dns_label`** makes a valid host name from any text, such as the name of the worktree's directory:
  `berth.dns_label("My_Project (2)")` is `"my-project-2"`.
- **`berth.connect_host`** is for a probe or a status URL of a server whose listen address is a setting. A server
  that listens on `0.0.0.0` or `::` accepts connections on every interface, and a client cannot connect to those
  two addresses themselves: `berth.listens(berth.connect_host(settings.listen_host), port)`. Do not pass the
  result to the server as the address to listen on.
- **`berth.http_url`** takes the port that `berth.port` or `berth.ports_in_use` returned, so a port without a
  number gives nil and no half-built URL: `berth.http_url("127.0.0.1", berth.port(NAME, "http"), "/health")`.
  Without `path`, the URL ends after the port. A path without a `/` at its start gets one. A port that is not nil
  must be a whole number from 1 to 65535.
- **`berth.env_subset`** picks the variables that one component reads, for example as its restart value, so that
  a change of another variable does not restart it:
  `berth.env_subset(settings.env, { prefixes = { "APP_" }, names = { "PATH" }, except = { "APP_DEBUG" } })`. Each
  of the three fields can be absent. A table without `prefixes` and `names` matches nothing. `except` holds whole
  names.
- **`berth.remove_env`** is for a configure hook. It changes the settings that it is given:
  `berth.remove_env(settings, { names = { "JAVA_OPTS" }, prefixes = { "MB_" } })`. Each of the two fields can be
  absent.
- **There is no helper that sets a variable only when nothing set it.** A variable's value is always a text, so
  Lua's `or` does it in one line: `settings.env.APP_ENV = settings.env.APP_ENV or "development"`.

- **A relative path** that a file helper gets is below the worktree's root, whatever directory berth was called
  from: `berth.read_file("config/dev.json")` reads the same file from every directory of the worktree. The five file
  helpers are `berth.file_exists`, `berth.is_readable_file`, `berth.read_file`, `berth.write_file`, and
  `berth.absolute_path`. When berth runs outside a git worktree, as `berth --help` can, a file helper fails for a
  relative path.

- **`berth.read_file`** returns nil only when there is no file, so `berth.read_file(path) or ""` reads a file that
  may be absent. A file that is not UTF-8 text is one that cannot be read.

- **`berth.write_file`** writes the text to a temporary file in the same directory and then renames it to the path,
  so another program reads the whole old content or the whole new content, and never half of a file. No temporary
  file remains, whether the write succeeds or fails. A file that exists keeps its permissions, and a new file gets
  the mode 644. A link stays a link, and the file that it names gets the text. The directory must exist:
  `write_file` makes no directory.

- **A started process** runs in the worktree's root, without input, with its output and errors in the component's
  log file. Its environment is the environment of `berth up`, without the variables that `env_remove` names, then
  `env`, then `secret_env`, and the two variables `BERTH_IDENTITY` and `BERTH_COMPONENT`. No variable is protected:
  a removal can take `PATH` away. A component can start several processes.
- **`berth.port` during `up` and `restart`** fails for a name that no component has, and for a label that a
  component that is on does not declare. The error lists the valid names or labels, so a misspelling in a component
  is caught. In the other commands it returns the saved number or nil.
- **`berth.is_on` during `up` and `restart`** answers for the run, and fails for a name that no component has. In
  `status`, `stop`, `down`, and `logs` it answers from the saved selection: whether the component was on in the
  last `up` or `restart`. There it returns false for a name that no component has, and for every name when the
  instance has saved no selection. An `on` hook cannot call it, because the selection is not settled while the
  `on` hooks run: use `on_with` there.
- **The probes** wait 0.25 seconds unless `timeout` gives another number of seconds. Give the host as an IP address,
  because the timeout does not cover the lookup of a name. `berth.http_status` speaks plain `http://` only (an
  `https://` URL is an error), sends a GET, and follows no redirect.

## Modules

A module is a Lua file that sits in the directory of a config file, or in a directory below it, and that the config
file does not list. `require("NAME")` in a component file loads the file `NAME.lua` from the directory of the config
file that lists the component file, and returns what the module returns. A dot in the name stands for a `/` in the
path, so `require("berth.shared")` loads `berth/shared.lua` from that directory. The example project `site` has the module
[`http_server.lua`](../examples/user/projects/site/http_server.lua) beside its `config.toml`. The module returns a
table with one function, which builds a web server component:

```lua
local http_server = {}

function http_server.component(name, directory)
  return {
    name = name,
    ports = { "http" },
```

Both component files of the project load the module.
[`preview.lua`](../examples/user/projects/site/preview.lua) is:

```lua
local http_server = require("http_server")

return http_server.component("preview")
```

And [`docs.lua`](../examples/user/projects/site/docs.lua) is:

```lua
local http_server = require("http_server")

local docs = http_server.component("docs", "docs")
docs.on_by_default = false
return docs
```

The rules of `require`:

- **It starts from one directory**: the directory of the config file, which is the worktree's root for `berth.toml`,
  the user directory for the global config file, and `projects/NAME` for a project. It does not search the directory
  of the component file when that is another one, the current directory, the directory of another layer, or the
  paths that Lua searches by default. So a module of the worktree's root serves the component files that
  `berth.toml` lists, also those in a directory below the root.
- **The name is the file's path from that directory**, without `.lua` and with a dot in the place of each `/`, as
  in ordinary Lua. A repository that keeps its component files in the directory `berth` can keep its modules there
  too:

  ```
  berth.toml            components = ["berth/web.lua", "berth/worker.lua"]
  berth/web.lua         local shared = require("berth.shared")
  berth/worker.lua      local shared = require("berth.shared")
  berth/shared.lua      a module
  berth/lib/ports.lua   a module: require("berth.lib.ports")
  ```

  The name is the same in every file: `web.lua` and `shared.lua` both load `berth/lib/ports.lua` with
  `require("berth.lib.ports")`. In `shared.lua`, `require("lib.ports")` names the file `lib/ports.lua` of the
  worktree's root, which does not exist, and so it is an error.
- **No name leaves that directory.** A name with a slash or a backslash, such as `require("berth/shared")`,
  `require("../shared")`, or an absolute path, is an error. So is a name with an empty part, such as `"a..b"`,
  `".a"`, `"a."`, or `".."`. The error states the rule.
- **Each component file gets its own copy of a module.** berth runs the module once for each file that requires it,
  in that file's interpreter. Within one file, a second `require` of the name returns the same value. A change that
  one file makes to a module's table is not seen by another file.
- **A module calls the helpers that the file that requires it can call**, under the same rules: a helper that works
  everywhere works while the module loads, and a helper that works only in a hook works in a function of the module
  that a hook calls.
- **A name with no file is an error** of the component file, and its message names the path and the directory:
  `require("berth.shared"): there is no file berth/shared.lua in /home/you/work/app, the directory of the config
  file, which is the only directory that require searches`. An error in a module carries the module's path and line,
  as in `berth/shared.lua:3: unexpected symbol near <eof>`.
- **`require` of a library of Lua**, such as `require("string")`, returns the library. `require` loads no module
  that is compiled from C.

A [port mapper](port-mappers.md) file loads a module in the same way.

## Secrets

A secret is a variable that a configure hook puts in `settings.secret_env` and not in `settings.env`. Every process
of the instance gets it. berth writes its value only to the [environment file](usage.md#the-environment-file) (and
to the `mise` block, when that component is on): in each saved file and each error message, `[secret NAME]` stands
in its place.

[`app-env.lua`](../examples/repository/berth/app-env.lua) reads a token from the environment of `berth up`, hands it
to the instance's processes under another name, and removes the caller's variable from their environment:

```lua
    local token = os.getenv(TOKEN_SOURCE)
    if token ~= nil and token ~= "" then
      settings.secret_env.API_TOKEN = token
    end
    berth.remove_env(settings, { names = { TOKEN_SOURCE } })
```

Rules for a secret:

- Read it in a configure hook from a source outside berth: a variable, a file, a secret store. Do not take it as an
  option, because berth saves options, and the saved value would be the text `[secret NAME]`.
- The configure hook runs on every `up` and `restart`, so the source must be there each time.
- Do not put the secret in an error that the same configure hook raises: berth learns the secret only when that hook
  returns, and prints the hook's own error as it is.
- `status`, `stop`, `down`, and `logs` hooks never see the secret, only `[secret NAME]`.

[Limits](usage.md#limits) has the cases in which the hiding goes wrong.

## Containers

`berth.container_component(definition)` returns a component that is one container, off unless `--with NAME` turns it
on. berth runs the container with `docker`, or with the `container_program` that a config file sets.

| Field of the definition | Meaning |
|---|---|
| `name` | Required. The component's name. |
| `image` | Required. The image without a version, such as `redis`. |
| `version` | Required. The tag of the image when `--with NAME:VERSION` gives none. |
| `end_of_life` | The product of [endoflife.date](https://endoflife.date) whose data lists the supported versions, such as `postgresql`. With it, a version can be `oldest` or `latest`. |
| `ports` | A table from each port label to the port's number inside the container. berth publishes each on `127.0.0.1`, on the number that the instance gave the label. |
| `env` | A table of variable names to texts: the container's environment. A container gets nothing else, and none of `settings.env`. |
| `command` | A list of texts: the container's command, in place of the image's own. |
| `ready` | `exec`, a command that succeeds when run in the container once it is ready; or `tcp`, the label of a port that accepts a connection once it is ready; or both. |

How a container component behaves:

- **The container outlives `stop`.** `stop` stops the container and keeps it with its data. `down` removes it with
  its data.
- **A container is never changed.** When a run asks for another image, version, or port than the container was
  created with, `up` fails before it starts anything, and says to run `berth down` first.
- **`oldest` and `latest`** stand for the oldest and the newest supported version that has an image. berth looks the
  version up when it creates the container, with `curl`, and the container keeps it. `latest` is never the image tag
  `latest`. Without `end_of_life`, both words are errors.
- **Prefer `exec` readiness.** A published port can accept a connection before the server in the container listens.
- **The container remembers its readiness check.** When berth creates the container, it records the definition's
  `ready` field on it. `berth.container_ready` uses the `ready` field of the definition that it is given. For a
  definition without the field, such as `{ name = "redis" }`, it uses the check that the container was created
  with. So an edit of `ready` takes effect on the next check, without `berth down`, and never makes `up` fail. To
  take the check away from a container that has one, write `ready = {}`. A container without any check is ready
  while it runs, and so is a container that a berth without this rule created, until its definition has `ready`.
- **`berth logs NAME`** prints the container's own output.

### A definition computed from the settings

A container whose image, version, or environment depends on the settings has no definition while its file loads.
For it, `berth.container_component` takes a second form: a table with `name`, `port_labels`, and `definition`, a
function that takes the settings and returns the rest of the definition.
[`database.lua`](../examples/user/projects/site/database.lua) runs PostgreSQL or MySQL, as its option says:

```lua
local database = berth.container_component({
  name = NAME,
  port_labels = { "db" },
  definition = function(settings)
    return ENGINES[settings.options["site-db"]]
  end,
})
```

| Field of the second form | Meaning |
|---|---|
| `name` | Required. The component's name. |
| `port_labels` | A list of the labels of the container's ports. They are the component's `ports`, which berth needs before any settings exist. Without it, the container has no port. |
| `definition` | Required. A function that takes the settings and returns a table with the other fields of the definition: `image`, `version`, and the rest. |

What the function returns must not hold `name`, and its `ports` must have exactly the labels of `port_labels`.
Otherwise the hook that called the function fails with an error that names the component.

berth builds the same hooks as for a whole definition, and they behave as the list above says:

- **`configure` and `start`** call the function, with the settings of the run.
- **`stop`, `status`, and `logs`** use the name alone and never call the function, so they work when the instance
  has [no saved settings](#the-context).
- **`ready`** calls the function and uses the `ready` field of its result. When the function fails, as it can
  without saved settings, or returns a wrong definition, `ready` uses the check that the container was created
  with.

In both forms `berth.container_component` returns the component as a table, so the file can set more fields, such
as `options` or `on_by_default`, and wrap a hook before it returns the table. `database.lua` wraps the configure
hook to set a variable from the number of the port:

```lua
local configure = database.configure
database.configure = function(settings)
  settings = configure(settings)
  settings.env.SITE_DB_PORT = tostring(berth.port(NAME, "db"))
  return settings
end
```

A file can also write every hook by hand: call `berth.container_check(definition, settings)` in the configure hook,
and `berth.container_start`, `container_stop`, `container_status`, `container_ready`, and `container_logs`, each
with `(definition, context)`, in the hook of the same name. `container_stop`, `container_status`, and
`container_logs` read only the definition's `name`. `container_ready` reads only its `name` and its `ready`, so
`{ name = "app-db" }` is enough for all four.

## Errors and broken files

**An error in a hook** fails the command with the hook's message. `error("message")` prints exactly the message,
with no file name and no component name, so name the component or the option in the message yourself:

```lua
      error("--web-dir " .. dir .. ": the directory must be a path within the worktree")
```

An error that Lua itself raises carries its position, as in `berth: c.lua:1: attempt to index a nil value (local
'a')`.

**A broken file** is one that does not load, that returns something other than a component or a list of components,
or that has a component that fails a check: an unknown field, a field of the wrong kind, a name that another
component of the same config file already has, or an option that another component already has. The other component
is one of the same config file, or one in effect from a more personal
[layer](configuration.md#how-the-layers-combine). berth drops every component of a broken file, and reports the
first error with the file's path:

```console
$ berth up
berth: /home/you/work/app/berth/c.lua: component x: unknown field "colour" (the fields are: name, after, before, on_by_default, on, off_message, on_with, options, ports, configure, restart_value, start, ready, status, stop, logs)
```

`up`, `status`, `logs`, and `restart` then do nothing. `stop` and `down` still stop the instance with the components
that loaded, and report the error afterward. A file whose `after` or `before` names no component is reported in the
same way, and its components are kept for `stop` and `down`.

**When a start hook fails**, `up` stops there. The components that it already started stay running and recorded,
so `berth status` shows them and a corrected `up` goes on from there.

**When a stop hook fails**, `stop` and `down` still call the remaining stop hooks and kill every process, and then
report the first error. `down` then keeps the instance directory, so that a second `down` gives the hooks the saved
state again.
