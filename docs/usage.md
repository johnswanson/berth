# Using berth

An instance belongs to one git worktree: the nearest directory, from the current one upward, that has a `.git`
entry. Every command acts on the instance of that worktree. `--root PATH`, given before the command, names another
worktree.

The examples on this page use the files of [`examples/`](../examples), copied to `~/.config/berth`.

## Commands

| Command | What it does |
|---|---|
| `berth up` | Starts the instance in the background, or brings a running instance in line with the options. |
| `berth status` | Shows each component's state, readiness, ports, and log, and every process that `stop` would kill. |
| `berth logs NAME` | Prints the end of the log of the component NAME. |
| `berth restart NAME` | Stops and starts the component NAME with the saved options, and leaves the others alone. |
| `berth stop` | Stops every process of the instance, and keeps its files. |
| `berth down` | Stops the instance and deletes its directory: saved options, ports, logs, and data. |

`berth --help` prints the commands and their options, then the options and components that your files add. A
command that fails prints `berth: MESSAGE` to its errors and exits with the status 1. berth never reads its input,
so it never prompts.

### up

```console
$ berth up --web-dir public --wait
from ~/.config/berth/config.toml: --memory-limit 2G
ticker: started
web: started
```

`up` returns once every component is started. With `--wait`, it returns once every component is also ready.
`--timeout SECONDS` (default 300) is how long a component may take to become ready after its start: when the time
passes, `up` fails and leaves the component running.

`up` can be run again at any time. It prints one line for each component, with what it did:

- `started`: the component was not running.
- `unchanged`: the component is running with what this run would give it.
- `restarted`: the component is running, and its settings or the number of one of its ports changed.
- `stopped`: the component was running, and is now off.

```console
$ berth up
from ~/.config/berth/config.toml: --memory-limit 2G
from the last up: --web-dir public
ticker: unchanged
web: unchanged
```

Before `up` stops or starts anything, it checks that nothing listens on a port of a component that it is about to
start. When something does, `up` fails and names each such port.

### status

```console
$ berth status
instance app-2284d540
directory /home/you/app/.berth
layer user: ~/.config/berth/config.toml
ticker: running, ready
  log: /home/you/app/.berth/logs/ticker.log
web: running, ready
  port http: 16497 (assigned)
  log: /home/you/app/.berth/logs/web.log
  url: http://127.0.0.1:16497/
processes:
  4134674 ticker
  4134679 ticker
  4134681 web
```

The first line is the instance's identity: the name of the worktree's directory and eight hex digits from a hash of
its path. Each `layer` line is a config file that applies to the worktree. Each component is `running` (then `ready` or `not ready`) or `stopped`. A component that is off is listed
only while it still runs, marked `(off: the next up stops it)`. A component that only configures is never listed. The lines under a component are its
ports, its log, and whatever else the component reports, such as a URL. `processes` lists what `stop` would kill.

`status --json` prints one JSON object for scripts and agents. It lists every component that does more than
configure, also one that is off, with `on` for whether the saved options turn it on. The number of a port is at `.ports.COMPONENT.LABEL.port`:

```sh
berth status --json | jq '.ports.web.http.port'
```

`berth --help` describes every field of the object.

### logs

`berth logs NAME` prints the last 200 lines of the component's log. `--tail LINES` prints another number of lines,
and `--follow` goes on printing what the log gains until the component stops. The output of a component's processes
goes to `logs/NAME.log` in the instance directory. The file starts over when the component starts while none of its
processes runs. A component can print its log from another source: a container component prints the container's
output.

### restart

`berth restart NAME` stops and starts one component with the options that the instance saved. It takes no options
and does not wait for readiness. It fails for a component that is off or that only configures.

### stop and down

`stop` calls each component's stop hook, in the reverse of the start order, and then kills every process that
remains. A process gets a termination signal and 10 seconds to exit before it is killed. The instance keeps its
directory, so the next `up` uses the same options, ports, and container data.

`down` does what `stop` does, tells each component to remove what it keeps between runs (a container component
removes its container and the container's data), removes the memory limit, and deletes the instance directory.

`status`, `stop`, and `down` also work with `--root PATH` for a worktree whose directory was deleted while its
instance ran.

[What stop and down guarantee](#what-stop-and-down-guarantee) says which processes they find.

## Saved options

The options of `up` are saved in the instance, apart from `--wait` and `--timeout`. A later `up` without an option
uses the saved value, and prints it:

```console
$ berth up --slot 3 --wait
from ~/.config/berth/config.toml: --memory-limit 2G
from the last up: --web-dir public
ticker: restarted
web: restarted
```

The value of an option is the first of these that gives one:

1. the command line of this `up`;
2. the options that the instance saved from earlier runs;
3. `default_options` in the config file;
4. the default that the component declares for its option.

Only the first two are saved. A changed default in the config file therefore applies to every instance that has no
saved value of its own. `down` deletes the saved options.

### --with and --without

A component is on or off for a run. `--help` lists each component and says which are off unless asked for.

- `--with NAME` turns a component on, and `--without NAME` turns it off. Both are saved: after
  `berth up --without ticker`, a plain `berth up` does not start `ticker`.
- Each option takes the name off the other's list, so the last one given decides.
- `--with NAME:VERSION` also gives the component a version. A container component runs that tag of its image. For
  any other component, the version is there for its hooks to read.
- A component can decide for itself, from the options, whether it is on. `--without NAME` turns such a component
  off too. `--help` shows it as `on or off as its own rule decides`.

```console
$ berth up --without ticker
from ~/.config/berth/config.toml: --memory-limit 2G
from the last up: --slot 3
from the last up: --web-dir public
ticker: stopped
web: unchanged
```

A name that no component has is an error that lists the components.

## The user directory and config.toml

The user directory is `berth` under `XDG_CONFIG_HOME` when that variable holds an absolute path, and otherwise
`~/.config/berth`. It holds the config file, `config.toml`, and the Lua files that the config file names. Without a
config file, the user directory adds nothing.

A file `berth.toml` at the root of the worktree has the same fields, and the files that it names are paths from the
worktree's root. berth reads both files. Their components load together, and a component of the user directory
replaces a component of `berth.toml`, or of berth itself, that has the same name. The default options of `berth.toml`
come first, so the user directory's value for an option wins. For `instance_dir`, `port_mapper`, and
`container_program`, the user directory's value wins when it gives one.

Every field of the config file is optional. An unknown field is an error.

| Field | Value | Meaning |
|---|---|---|
| `components` | list of file names | The component files to load, in this order, as paths from the user directory. |
| `port_mapper` | one file name | The [port mapper](port-mappers.md) file, as a path from the user directory. |
| `default_options` | list of texts | Options of `up` for every worktree, one text for each command-line word. |
| `instance_dir` | path | The instance directory, as a path from the worktree's root. The default is `.berth`. |
| `container_program` | program name | The program that runs containers. The default is `docker`. |

[`examples/config.toml`](../examples/config.toml) sets every field:

```toml
components = ["ticker.lua", "web.lua", "app-env.lua", "cache.lua"]
port_mapper = "ports-slots.lua"
default_options = ["--memory-limit", "2G"]
instance_dir = ".berth"
container_program = "docker"
```

Three notes on the fields:

- `default_options` takes only the options that `up` saves: `--wait` and `--timeout` are errors there.
- `instance_dir` must stay within the worktree. A change of the field does not move an existing instance directory:
  run `berth down` before you change it.
- `container_program` must accept the command lines of `docker`, as `podman` does.

### A broken file

When the config file, a component file, or the mapper file is broken, `up`, `status`, `logs`, and `restart` fail
with the first error, which names the file, and do nothing. `stop` and `down` go on with the components that did
load, kill every process of the instance, and then report the error and exit with the status 1. So a broken file
never keeps an instance running. `--help` prints what loaded, then the error.

## The instance directory

The instance directory, `.berth` in the worktree unless the config file says otherwise, holds everything that the
instance keeps:

| File | Content |
|---|---|
| `options.json` | The saved options. |
| `ports.json` | Every port that the instance has given out. |
| `settings.json` | The settings of the last `up` or `restart`, with `[secret NAME]` in place of each secret. |
| `state.json` | What each running component's start returned. `stop` removes it. |
| `env` | The [environment file](#the-environment-file). |
| `logs/` | One log file for each component. |

`up` adds the directory to the worktree's `.git/info/exclude`, unless the repository already ignores it.

## Ports

A component declares its ports by label, and berth gives each a number, so nobody types a port number.

- berth chooses a free port from 10000 to 32767. Its search starts at a number that it derives from the instance's
  identity, the component, and the label, so two instances seldom choose one number.
- A port keeps its number once given, also while its component is off, until `down`.
- `status` prints each number with its source: `assigned` for berth's own choice, or `mapper FILE` for the choice of
  your [port mapper](port-mappers.md). A port that the last `up` did not use is marked `not in use`.

To choose the numbers yourself, write a port mapper.

## The environment file

`up` and `restart` write the instance's environment to the file `env` in the instance directory: the variables that
components set for the instance's processes, as lines that a shell sources.

```console
$ cat .berth/env
export APP_ENV='development'
export APP_URL='http://127.0.0.1:20300'
$ . .berth/env
```

The file holds each secret in clear, and only its owner can read it.

### The mise component

The built-in component `mise` is off unless `berth up --with mise` turns it on. While it is on, the worktree's
`mise.local.toml` holds a block with the same variables as the environment file, secrets in clear, so that
[mise](https://mise.jdx.dev) gives them to every shell in the worktree:

```toml
# >>> berth: the environment of this worktree's instance. berth rewrites and removes this block. >>>
[env]
APP_ENV = "development"
APP_URL = "http://127.0.0.1:20300"
# <<< berth <<<
```

mise reads a `mise.local.toml` only after you trust it: run `mise trust` in the worktree once. Until then, every
program that runs through a mise shim fails there, the instance's own processes included.

berth changes nothing in the file outside the block. `up` fails when the file already sets one of the block's
variables outside the block. `stop`, `down`, and `up --without mise` remove the block, and remove the file when
nothing else is in it.

## The memory limit

`--memory-limit SIZE` limits the memory of the whole instance. SIZE is a whole number of bytes, or a whole number
with `K`, `M`, `G`, or `T` for a power of 1024, such as `4G`. The option is saved. `--memory-limit none` removes the
limit, also when `default_options` sets one.

What the limit covers depends on how berth contains the instance on the machine:

- With a systemd user session (version 254 or newer), the kernel enforces the limit on all of the instance's
  processes together.
- Otherwise berth cannot enforce the limit, and `up` says so:

  ```console
  $ berth up --memory-limit 1G
  memory limit 1G: berth cannot limit the memory of the whole instance on this machine, so the limit covers only the components that apply it themselves
  ticker: started
  ```

  A component can read the limit from its settings and apply it to its own process, for example as a maximum heap
  size.

The limit does not cover a container: with Docker, a container's processes belong to the Docker daemon and not to
the instance.

## What stop and down guarantee

`stop` and `down` kill the processes that belong to the instance, and never a process that does not, whatever its
command line or working directory. Which processes belong depends on the machine.

### Linux with a systemd user session

berth uses this containment when `systemctl --user` answers with version 254 or newer. Each process that a component
starts runs in a systemd scope `berth-IDENTITY-COMPONENT.scope`, in the slice `berth-IDENTITY.slice`. A process
cannot leave its control group, so every descendant belongs to the instance, and `stop` kills all of them.

systemd stops the instance when your last login session ends, unless your user has lingering. `up` prints a
warning when it has none. To keep instances running after you log out:

```sh
loginctl enable-linger
```

### Linux without a systemd user session: best effort

berth starts each process in a session and a process group of its own, with the variable `BERTH_IDENTITY` in its
environment. A process belongs to the instance when it has that variable with the instance's identity, or shares a
session or a process group with a process that has it.

A descendant escapes `stop` when it has removed `BERTH_IDENTITY` from its environment and either started a session
and a process group of its own, or outlived every marked process of its session and its group. A daemon that clears
its environment and detaches does this. `status` does not list such a process either.

### Containers

A container is not a process of the instance. A container component stops its container in its stop hook, and
removes it in `down`. berth finds the containers of an instance by label, so `stop` and `down` also find a
container whose record in the instance directory is lost.

### macOS and other systems

berth does not work there yet: `up`, `status`, and `stop` fail, because berth finds an instance's processes by
reading `/proc`.

## Limits

- **Linux only.** Support for macOS is not written (ticket `mb-dq5.23`).
- **Best-effort containment can miss a process**, as described [above](#linux-without-a-systemd-user-session-best-effort).
- **An instance ends with your last login session under systemd** unless lingering is on.
- **A secret is hidden by its value.** berth replaces each occurrence of a secret's value by `[secret NAME]` in its
  saved files and its error messages. Three consequences (ticket `mb-dq5.24`):
  - A very short secret, such as `a`, is replaced wherever that text occurs, in every saved file and error.
  - When such a secret's value also occurs in what berth saves to decide on restarts, the component concerned
    restarts on every `up`.
  - berth learns a secret when the configure hook that sets it returns. An error that the same hook raises is
    printed as it is, so that hook must not put the secret in its own error message.
- **berth does not hide a secret in the output of the instance's processes**: the log files hold whatever the
  processes print.
