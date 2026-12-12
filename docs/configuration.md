# Configuring berth

berth takes the configuration of a worktree from up to three kinds of config file, called layers, and uses every
layer that applies together. A config file lists the Lua files of the components, and can set a few fields. The
layers, from the least to the most personal:

| Layer | Config file | Applies to |
|---|---|---|
| The repository | `berth.toml` at the root of the worktree | Everyone who runs berth in the repository. |
| Your global config file | `config.toml` in the user directory | You, in every repository. |
| A project of yours | `projects/NAME/config.toml` in the user directory | You, in the repositories that the project names. |

The user directory is `berth` under `XDG_CONFIG_HOME` when that variable holds an absolute path, and otherwise
`~/.config/berth`. This page writes it as `~/.config/berth`.

A file that does not exist adds nothing, and no layer is required. `berth up` fails when the layers that apply
define [no component](#when-nothing-is-configured).

## Which layer to choose

- **The repository's `berth.toml`**, for the setup that everyone who works in the repository shares. The file and
  the Lua files that it names are committed with the repository, so a new clone needs no setup, and two worktrees
  on different branches each use their own version.
- **A project**, for your own setup of one repository. Use it for a repository that carries no `berth.toml`, when
  you cannot or do not want to commit one. Use it also beside a `berth.toml`, to add a component of your own or to
  replace one of the repository's.
- **The global config file**, for what you want in every repository: a [port mapper](port-mappers.md), a default
  option such as a memory limit, or the program that runs containers. A component that it lists loads in every
  repository on the machine.

## A repository's files run without a trust step

When you run berth in a repository, berth runs the Lua files that the repository's `berth.toml` names, with your
permissions. berth does not ask first and keeps no list of trusted repositories. A Lua file can run any program,
and it runs for every command, `berth status` and `berth --help` included, because berth loads the files to learn
the components.

Read `berth.toml` and the files that it names before you run berth in a repository that you do not trust, as you
would read a Makefile before you run `make`.

## The examples

[`examples/`](../examples) holds one example of each layer, and the other pages quote its files:

```
examples/repository/                 the root of a repository
  berth.toml                         the repository's config file
  berth/ticker.lua                   the component files that it lists
  berth/web.lua
  berth/app-env.lua
  berth/cache.lua
  public/index.html                  what the component "web" serves
examples/user/                       a user directory: copy it to ~/.config/berth
  config.toml                        the global config file
  ports-slots.lua                    the port mapper that it names
  ports-fixed.lua                    another port mapper
  projects/app/config.toml           a project that matches by the URL of a remote
  projects/app/ticker.lua
  projects/site/config.toml          a project that matches by path
  projects/site/preview.lua
  projects/site/docs.lua
  projects/site/http_server.lua      a module that both component files require
  projects/site/database.lua
```

The console examples of the guide come from this setup: `examples/user` copied to `~/.config/berth`, and
`examples/repository` as the worktree `~/work/app` of a git repository whose remote `origin` has the URL
`git@github.com:example/app.git`.

## The fields of a config file

All three kinds of config file have the same fields. A project's config file has two more, `remotes` and `paths`.
Every field is optional, except that a project needs an entry in `remotes` or in `paths`. An unknown field is an
error that names the file and the field.

| Field | Value | Meaning |
|---|---|---|
| `components` | list of file names | The component files to load, in this order. |
| `port_mapper` | one file name | The [port mapper](port-mappers.md) file. |
| `default_options` | list of texts | Options of `up`, one text for each command-line word. |
| `instance_dir` | path | The instance directory, as a path from the worktree's root. The default is `.berth`. |
| `container_program` | program name | The program that runs containers. The default is `docker`. |
| `values` | table | Free-form [values](#values) that hooks read at `settings.values`. |
| `remotes` | list of URLs | Only in a project: the project applies to a repository that has a git remote with one of these URLs. |
| `paths` | list of path patterns | Only in a project: the project applies to a worktree whose root matches one of these patterns. |

Notes on the fields:

- A file name in `components` or `port_mapper` is a path from the directory of the config file that names it: the
  worktree's root for `berth.toml`, the user directory for the global config file, and `projects/NAME` for a
  project. In a file that is named there, `require("NAME")` loads the [module](components.md#modules) `NAME.lua`
  from that same directory, and `require("DIR.NAME")` loads `DIR/NAME.lua` from it.
- `default_options` takes only the options that `up` saves: `--wait` and `--timeout` are errors there. An option
  that no component of any layer declares is an error that names the config file. An option that only a
  [replaced component](#how-the-layers-combine) declared is skipped.
- `instance_dir` must stay within the worktree. A change of the field does not move an existing instance directory:
  run `berth down` before you change it.
- `container_program` must accept the command lines of `docker`, as `podman` does.

The `berth.toml` of the example repository:

```toml
components = ["berth/ticker.lua", "berth/web.lua", "berth/app-env.lua", "berth/cache.lua"]
default_options = ["--web-dir", "public"]
instance_dir = ".berth"

[values]
api_host = "api.example.com"
```

The global config file of the example user directory:

```toml
port_mapper = "ports-slots.lua"
default_options = ["--memory-limit", "2G"]
container_program = "docker"

[values]
api_host = "staging.example.com"
```

The example project `app`, in `projects/app/config.toml`:

```toml
remotes = ["https://github.com/example/app"]
components = ["ticker.lua"]
default_options = ["--memory-limit", "4G"]
```

The example project `site`, in `projects/site/config.toml`, is the whole setup of a repository that carries no
`berth.toml`:

```toml
paths = ["~/work/site", "~/work/site-*"]
components = ["preview.lua", "docs.lua", "database.lua"]
```

`preview.lua` and `docs.lua` share the [module](components.md#modules) `http_server.lua`, which sits beside the
config file and is not listed.

## Values

The table `values` of a config file holds values that berth does not interpret: the address of a server, the path
of a tool on your machine, a list of regions. A component reads them, so that it parses no file of its own.

- **A value is any TOML value:** a text, a number, true or false, a list, or a table. berth checks none of them. A
  date or a time reaches a hook as its text. A `values` field that is not a table is an error that names the config
  file.
- **The layers merge the table key by key.** A key has the value of the most personal layer that sets it, and a key
  that one layer sets is kept. A value that is itself a table is replaced whole, not merged.
- **Hooks read the result at `settings.values`,** which is an empty table when no config file sets a value. The
  port mapper reads it in the same place.
- **`berth.required_value(settings, key)`** returns the value of a key, and fails when no config file sets the key.
  It works everywhere: in a hook, in the function of a port mapper with the settings that the function gets, and
  while a file loads with a table that has a table `values`.
- **berth saves the values with the settings.** The `status`, `stop`, `down`, and `logs` hooks see the values of
  the last `up` or `restart`, also after a config file has changed. The next `up` reads the config files again.
- **The table is no place for a secret.** berth saves the values in clear in the instance directory. Put a secret
  in [`settings.secret_env`](components.md#secrets).

The example repository sets `api_host`, and the example user directory sets it again for one machine. The
component [`app-env.lua`](../examples/repository/berth/app-env.lua) requires the value:

```lua
    settings.env.API_HOST = berth.required_value(settings, "api_host")
```

Without the key in any config file, `up` fails and says where to set it:

```console
$ berth up
berth: the value "api_host" is not set: set it in the table [values] of the global config file, ~/.config/berth/config.toml
```

## How the layers combine

The layers that apply to a worktree are ordered from the least to the most personal: the repository, then the
global config file, then each project that matches, in the order of the projects' names. Every project that matches
applies. The more personal layer wins wherever two layers disagree:

- **Components load together.** The instance has the components of every layer that applies. `after` and `before`
  can name a component of another layer.
- **A component replaces a component of the same name from a less personal layer.** The component that is replaced
  is dropped whole: none of its hooks run, and its options are gone. Any layer can replace the built-in `mise`
  component in the same way. Within one config file, two components of one name are an error.
- **A default option of a replaced component is skipped.** When a config file's `default_options` gives an option
  that only a replaced component declared, berth leaves the option out, and `up` prints one line that names the
  file: `from ~/work/app/berth.toml: skipped --color blue: the component that added the option --color was
  replaced`. So you can replace a repository's component by one without its options.
- **When components of two layers add the same option, the file of the less personal layer is the broken one.** Its
  error names the more personal component, and that component stays in effect. A component of a
  [broken file](#a-broken-file) replaces nothing.
- **Default options stack.** berth reads the `default_options` of the repository, then those of the global config
  file, then those of each project, and the last value of an option wins. The instance's saved options and the
  command line win over every layer's defaults, as [Saved options](usage.md#saved-options) describes.
- **`port_mapper`, `instance_dir`, and `container_program` each come from the most personal layer that sets the
  field.** berth loads only that one mapper file.
- **`values` merges key by key,** as [Values](#values) describes.

In a clone of the example repository, the project `app` matches. Its `ticker.lua` defines a component `ticker`,
which replaces the repository's:

```lua
return berth.process_component("ticker", { "sh", "-c", "while true; do date; sleep 10; done" })
```

`up` prints each default option that takes effect, with the config file that gives it. The project's
`--memory-limit 4G` wins over the global config file's `2G`, and `--web-dir public` comes from the repository:

```console
$ cd ~/work/app
$ berth up --wait
from ~/.config/berth/projects/app/config.toml: --memory-limit 4G
from ~/work/app/berth.toml: --web-dir public
web: started
ticker: started
```

## How a project matches

A project is a directory `projects/NAME` in the user directory that holds a `config.toml`. It applies to a worktree
when one entry of its `remotes` or one entry of its `paths` matches. A project with no entry in either field is
[ignored, with a warning](#what-a-project-that-does-not-match-costs). berth reads the worktree's remotes and its
path, and nothing else, to decide.

### By the URL of a remote

An entry of `remotes` matches a repository that has a git remote with the same URL. The remote can have any name:
a fork whose `upstream` remote has the URL matches as well as a clone whose `origin` has it. Every linked worktree
of a repository has the repository's remotes, so one project covers them all.

Two URLs are the same when they are equal after berth has dropped what differs between two ways to write one
repository:

- the scheme, such as `https://` or `ssh://`;
- a user name, such as `git@`;
- a port;
- a `.git` at the end, and a slash at the end;
- the difference between `host:path` and `host/path`;
- the case of the host's letters.

The case of the path counts. So `https://github.com/example/app` in a project matches the remote
`git@github.com:example/app.git` and the remote `ssh://git@GitHub.com:22/example/app.git/`, and does not match
`https://github.com/Example/app`.

berth reads the URLs from the repository's own git configuration, the file `config` of its `.git` directory, and
from no other file. Two consequences:

- A `url.<base>.insteadOf` rewrite in your `~/.gitconfig` does not apply. When the repository's remote is written
  `gh:example/app` and your git configuration rewrites `gh:` to `git@github.com:`, the project must name
  `gh:example/app`.
- A remote that a file included by the git configuration defines does not count, and a `pushurl` does not count.

A worktree has no remotes when it is not in a git repository, when the `git` program is not on the `PATH`, or
when git fails. That is not an error: only `paths` can match such a worktree.

### By the path of the worktree

An entry of `paths` is a pattern for the path of the worktree's root: the directory with the `.git` entry, or the
directory that `--worktree` names. A pattern must be an absolute path, or start with `~/`. It matches when it equals
the whole path, so a pattern for a directory does not match the worktrees below that directory.

- `~` at the start stands for your home directory.
- `*` matches any run of characters within one segment of the path, the empty run included, and never a `/`.
  `~/work/site-*` matches `~/work/site-redesign` and does not match `~/work/site-redesign/docs`. No other character
  is special.
- berth compares the pattern with the real path of the root, in which every symbolic link is resolved, and does not
  resolve symbolic links in the pattern. Write the pattern with the real path: when `~/w` is a symbolic link to
  `~/work`, the pattern `~/w/site` matches nothing.

### What a project that does not match costs

berth reads the config file of every project for every command in every worktree, to decide whether the project
matches. It loads the component files of a project only when the project matches. So:

- A broken component file of a project disturbs only the worktrees that the project matches. So does a fault in a
  field of the project's config file other than `remotes` and `paths`, such as an unknown field: in a worktree that
  the project matches, the config file is [a broken file](#a-broken-file), and in every other worktree berth says
  nothing of it.
- **A project whose config file does not say where it applies is ignored in every worktree**, and no command fails
  for it. That is a config file that is not valid TOML, that has no entry in `remotes` or `paths`, or that has a
  fault in one of those two fields, such as a path pattern that is neither absolute nor from `~`. None of the
  project's files load. `up` and `status` print one warning line, and `--help` lists the project with the fault:

  ```console
  $ berth up
  warning: the project third is ignored: ~/.config/berth/projects/third/config.toml: a project needs at least one entry in the field "remotes" or in the field "paths", to say which worktrees it applies to
  web: unchanged
  ticker: unchanged
  ```

  `status --json` prints no warning.

An entry of `projects` that is not a directory, and a directory there without a `config.toml`, are ignored.

## Seeing what applies

`berth status` prints one `layer` line for each config file that applies to the worktree, from the least to the
most personal:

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

`layer user` is the global config file. When no config file applies, the line is `layers: none`.
`berth status --json` has the same list under `layers`, each with `kind` (`repository`, `user`, or `project`),
`name` (the project's name, and null for the other kinds), and `config_file`.

`berth --help` ends with the components in effect, each under its layer and the file that defines it, with a note
on a component that replaces another. Then it lists every project of the user directory, and says whether each
applies to the worktree:

```console
$ berth --help
...
Components, each under the file that defines it:
  built into berth:
    mise     off unless --with mise turns it on
  repository, ~/work/app/berth/web.lua:
    web
  repository, ~/work/app/berth/app-env.lua:
    app-env
  repository, ~/work/app/berth/cache.lua:
    cache    off unless --with cache turns it on
  project app, ~/.config/berth/projects/app/ticker.lua:
    ticker   replaces that of the repository

Projects in ~/.config/berth/projects:
  app   applies to this worktree
  site  does not apply to this worktree
```

A project that is ignored is listed with `is ignored: its config file is broken:` and the fault. When a project that you expected
does not apply, compare its `remotes` with the output of `git config --local --get-regexp '^remote\..*\.url$'`, and
its `paths` with the `directory` line of `berth status`: the instance directory, as a path within the real path of
the root.

## When nothing is configured

`up` fails, before it writes anything, when the layers that apply define no component. The built-in `mise`
component does not count, and neither does a layer that only sets fields:

```console
$ cd ~/work/other
$ berth up
berth: nothing is configured for this repository: no configuration that applies to ~/work/other defines a component. Configuration can go in any of three places:
  ~/work/other/berth.toml, for everyone who uses the repository
  ~/.config/berth/config.toml, for you in every repository
  ~/.config/berth/projects/NAME/config.toml, for you in the repositories that the project names
berth --help lists your projects, and says whether each applies to this worktree.
```

Only `up` fails in this way. `status`, `stop`, and `down` work in such a worktree, so an instance whose
configuration went away can always be stopped.

## A broken file

A config file, a component file, or the mapper file of any layer that applies can be broken. Then:

- `up`, `status`, `logs`, and `restart` fail with the first error, which names the file, and do nothing.
- `stop` and `down` go on with the components that did load, kill every process of the instance, and then report
  the error and exit with the status 1. So a broken file never keeps an instance running.
- `--help` prints what loaded, then the error.

A config file with a fault in one field, or with an unknown field, still gives its other fields. So `stop` and
`down` call the stop hooks of the components that it lists, and `down` deletes the instance directory that it
names. A config file that is not valid TOML gives nothing.

[Errors and broken files](components.md#errors-and-broken-files) says when a component file is broken.

## A change under a running instance

A layer can change while an instance runs: a branch switch changes `berth.toml`, you edit a project, or a project
stops matching. The next `berth up` follows the rules of any rerun:

- It restarts a running component whose restart value changed.
- It stops a component that the instance started and that no layer defines any more, and prints `NAME: stopped`.
  The component's stop hook is gone with its file, so berth kills the component's processes. What the component
  started outside the instance's processes, such as a container, keeps running: stop it before you remove the
  component, or by hand.

`berth stop` and `berth down` kill every process of the instance, whatever the layers define now.
