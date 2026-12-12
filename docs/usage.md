# Using berth

An instance belongs to one git worktree: the nearest directory, from the current one upward, that has a `.git`
entry. Every command acts on the instance of that worktree. Two options, given before the command, name another
instance: `--worktree PATH` names the worktree at PATH, and `--id IDENTITY` names the instance with the identity
IDENTITY, as [`berth list`](#list) prints it.

berth takes the components and the defaults of a worktree from config files in three places: the repository, your
user directory, and your projects. [Configuring berth](configuration.md) describes them.

The examples on this page use [the setup of `examples/`](configuration.md#the-examples): a clone of the example
repository at `~/work/app`, and the example user directory, whose project `app` matches that repository.

## Commands

| Command | What it does |
|---|---|
| `berth up` | Starts the instance in the background, or brings a running instance in line with the options. |
| `berth status` | Shows each component's state, readiness, ports, and log, and every process that `stop` would kill. |
| `berth logs NAME` | Prints the end of the log of the component NAME. |
| `berth restart NAME` | Stops and starts the component NAME with the saved options, and leaves the others alone. |
| `berth stop` | Stops every process of the instance, and keeps its files. |
| `berth down` | Stops the instance and deletes its directory: saved options, ports, logs, and data. |
| `berth list` | Lists the instances of the worktree's repository, and with `--all` every instance. |

`berth --help` prints the commands and their options, then the options that the components add, the components
under the files that define them, and your projects with whether each applies to the worktree. A command that fails prints `berth: MESSAGE` to its errors and exits with the status 1. berth never reads its input,
so it never prompts.

### up

```console
$ berth up --wait
from ~/.config/berth/projects/app/config.toml: --memory-limit 4G
from ~/work/app/berth.toml: --web-dir public
web: started
ticker: started
```

Each `from FILE` line is a default option that takes effect, with the config file that gives it. `up` fails when
[nothing is configured](configuration.md#when-nothing-is-configured) for the worktree.

`up` returns once every component is started. With `--wait`, it returns once every component is also ready.
`--timeout SECONDS` (default 300) is how long a component may take to become ready after its start: when the time
passes, `up` fails and leaves the component running. `up` fails at once, with an error that names `berth logs NAME`,
when a component is not ready and the process that this run started for it has exited.

`up` can be run again at any time. It prints one line for each component, with what it did:

- `started`: the component was not running.
- `unchanged`: the component is running with what this run would give it.
- `restarted`: the component is running, and its settings or the number of one of its ports changed.
- `stopped`: the component was running, and is now off.

```console
$ berth up
from ~/.config/berth/projects/app/config.toml: --memory-limit 4G
from ~/work/app/berth.toml: --web-dir public
web: unchanged
ticker: unchanged
```

Before `up` stops or starts anything, it checks that nothing listens on a port of a component that it is about to
start. When something does, `up` fails and names each such port.

### status

```console
$ berth status
instance app-5156402c
directory /home/you/work/app/.berth
layer repository: ~/work/app/berth.toml
layer user: ~/.config/berth/config.toml
layer project app: ~/.config/berth/projects/app/config.toml
web: running, ready
  port http: 17109 (assigned)
  log: /home/you/work/app/.berth/logs/web.log
  url: http://127.0.0.1:17109/
ticker: running, ready
  log: /home/you/work/app/.berth/logs/ticker.log
processes:
  195402 web
  195423 ticker
  195428 ticker
```

The first line is the instance's identity: the name of the worktree's directory and eight hex digits from a hash of
its path. Each `layer` line is a config file that applies to the worktree, from the least to the most personal:
[Seeing what applies](configuration.md#seeing-what-applies) explains them. Each component is `running` (then
`ready` or `not ready`) or `stopped`. A component that is off is listed only while it still runs, marked
`(off: the next up stops it)`. A component that only configures is never listed. The lines under a component are
its ports, its log, and whatever else the component reports, such as a URL. `processes` lists what `stop` would
kill.

`status --json` prints one JSON object for scripts and agents. It lists every component that does more than
configure, also one that is off, with `on` for whether the saved options turn it on. It lists the config files that
apply under `layers`. The number of a port is at `.ports.COMPONENT.LABEL.port`:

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
and does not wait for readiness. It fails for a component that is off or that only configures. For a component that its `on_with` field turned off,
the error names the other component.

### stop and down

`stop` calls each component's stop hook, in the reverse of the start order, and then kills every process that
remains. A process gets a termination signal and 10 seconds to exit before it is killed. The instance keeps its
directory, so the next `up` uses the same options, ports, and container data.

`down` does what `stop` does, tells each component to remove what it keeps between runs (a container component
removes its container and the container's data), removes the memory limit, and deletes the instance directory.

`status`, `stop`, and `down` also work for a worktree whose directory was deleted, so that its instance can still
be stopped and removed. `berth list` shows such an instance with its identity, and `--id` names it:

```console
$ berth list
app-5156402c      ~/work/app      running: db, web
app-old-9f8e7d6c  ~/work/app-old  running: db (the worktree is deleted)
$ berth --id app-old-9f8e7d6c down
removed app-old-9f8e7d6c: deleted /home/you/work/app-old/.berth
```

`--worktree PATH` with the path of the deleted directory does the same.

[What stop and down guarantee](#what-stop-and-down-guarantee) says which processes they find.

### list

`berth list` prints one line for each instance of the repository of the worktree: the identity of the instance, the
path of its worktree, and `running:` with the names of its components, or `stopped`. A repository is the worktrees
that share one git directory: a main checkout and its linked worktrees. Two separate clones of one remote are two
repositories.

```console
$ berth list
app-5156402c      ~/work/app      running: db, web
app-fix-0c1d2e3f  ~/work/app-fix  stopped
app-old-9f8e7d6c  ~/work/app-old  stopped (the worktree is deleted)
```

An instance is listed from its first `up` until `down`, so the list shows the instances that you have not removed
yet. A stopped instance stays listed. So does an instance whose worktree was deleted, which the line marks, and an
instance whose directory was deleted by hand. The lines are in the order of the worktrees' paths.

`berth list --all` lists the instances of every repository. Plain `berth list` fails outside a worktree, and
`berth list --all` works in any directory.

`berth --id IDENTITY COMMAND` runs any command on a listed instance, from any directory:

```console
$ berth --id app-fix-0c1d2e3f status
$ berth --id app-old-9f8e7d6c down
```

`--id` takes the whole identity as `list` prints it, and not a part of it. It finds the instance in the record that
`list` reads, so an identity that is not listed is an error, and so is `--id` together with `--worktree`. Before
the first `up` of a worktree, name the worktree with `--worktree PATH`.

`list` runs no hook of a component. It counts an instance as running when the instance has a process, or when the
instance saved the state of a component that was started and not stopped. So `list` can say `running` of a
component whose container was stopped by hand, where `status`, which asks the component, says `stopped`.

`berth list --json` prints the same instances as one JSON array. Each object has the fields `identity`, `root`
(the path of the worktree), `instance_dir`, `state` (`running` or `stopped`), `components` (the names of the
components that run), and `processes` (each with `pid` and `component`):

```sh
berth list --all --json | jq -r '.[] | select(.state == "stopped") | .root'
```

berth reads the list from a record that it keeps outside the worktrees: one file for each instance, in
`berth/instances` under `$XDG_STATE_HOME` when that holds an absolute path, else under `~/.local/state`. `up`
writes the file and `down` removes it; no other command changes the record. An instance that was started by a
version of berth without the record is listed after its next `up`. When `up` cannot write the file, it starts the
instance and then fails with the reason. When the environment has neither `XDG_STATE_HOME` nor `HOME`, `up` records
nothing, and `list` fails and says so.

## Saved options

The options of `up` are saved in the instance, apart from `--wait` and `--timeout`. A later `up` without an option
uses the saved value, and prints it:

```console
$ berth up --slot 3 --wait
from ~/.config/berth/projects/app/config.toml: --memory-limit 4G
from ~/work/app/berth.toml: --web-dir public
web: restarted
ticker: restarted
$ berth up
from ~/.config/berth/projects/app/config.toml: --memory-limit 4G
from ~/work/app/berth.toml: --web-dir public
from the last up: --slot 3
web: unchanged
ticker: unchanged
```

The value of an option is the first of these that gives one:

1. the command line of this `up`;
2. the options that the instance saved from earlier runs;
3. `default_options` in the config files that apply, where
   [the most personal layer wins](configuration.md#how-the-layers-combine);
4. the default that the component declares for its option.

Only the first two are saved. A changed default in a config file therefore applies to every instance that has no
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
from ~/.config/berth/projects/app/config.toml: --memory-limit 4G
from ~/work/app/berth.toml: --web-dir public
from the last up: --slot 3
ticker: stopped
web: unchanged
```

A name that no component has is an error that lists the components.

## The instance directory

The instance directory, `.berth` in the worktree unless a config file sets `instance_dir`, holds everything that the
instance keeps:

| File | Content |
|---|---|
| `options.json` | The saved options. |
| `ports.json` | Every port that the instance has given out. |
| `selection.json` | The names of the components that were on in the last `up` or `restart`. |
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
export API_HOST='staging.example.com'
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
API_HOST = "staging.example.com"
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
