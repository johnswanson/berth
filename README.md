# berth

berth runs one dev instance per git worktree, in the background. An instance is a set of components (processes and
containers) that you describe in Lua files. Each instance has its own ports, logs, and saved options, so two
worktrees run side by side, and `berth stop` kills every process that the instance started and no other.

berth knows nothing about any repository: every component comes from a Lua file that a config file lists, except
the built-in `mise` component. A config file can be in three places: in the repository, as `berth.toml`; in your user
directory, for every repository; and in a project of your user directory, for the repositories that the project
names. berth uses all that apply to a worktree together. [Where configuration goes](#where-configuration-goes) says
which place to choose.

berth works on Linux only for now. See [Limits](docs/usage.md#limits).

## Install

berth needs Rust 1.88 or newer and a C compiler, because it builds its own Lua.

```sh
git clone <the URL of this repository> berth
cargo install --path berth
```

`cargo install` puts the `berth` program in `~/.cargo/bin`.

## Your first instance

These steps make a scratch repository whose `berth.toml` lists one component file. They write nothing outside that
repository.

1. Make the repository, copy one example component into it, and list the component file in `berth.toml`. Run this
   in the directory that holds your clone of berth:

   ```sh
   git init scratch
   cp berth/examples/repository/berth/ticker.lua scratch/
   echo 'components = ["ticker.lua"]' > scratch/berth.toml
   ```

   The whole of [`ticker.lua`](examples/repository/berth/ticker.lua) is one process that writes the date to its log
   every second:

   ```lua
   return berth.process_component("ticker", { "sh", "-c", "while true; do date; sleep 1; done" })
   ```

2. Start the instance from any directory of a git worktree. `up` returns once the components are started, and the
   processes go on running after your terminal closes:

   ```console
   $ cd scratch
   $ berth up
   ticker: started
   ```

3. Look at the instance. The `layer` line names the config file that applies to the worktree:

   ```console
   $ berth status
   instance scratch-a23a253f
   directory /home/you/scratch/.berth
   layer repository: ~/scratch/berth.toml
   ticker: running, ready
     log: /home/you/scratch/.berth/logs/ticker.log
   processes:
     195316 ticker
     195332 ticker
   $ berth logs ticker --tail 2
   Fri Dec 11 07:43:00 PM UTC 2026
   Fri Dec 11 07:43:01 PM UTC 2026
   ```

4. Stop the instance. `stop` keeps the instance's files, so the next `up` starts it as it was. `down` also deletes
   the instance directory, `.berth` in the worktree:

   ```console
   $ berth stop
   stopped scratch-a23a253f
   $ berth down
   removed scratch-a23a253f: deleted /home/you/scratch/.berth
   ```

`berth --help` prints every command and option, then the options and the components that the config files add, each
component under the file that defines it.

## Where configuration goes

berth reads a config file from each of three places, called layers. Every config file has the same fields, and
lists the Lua files of its components as paths from its own directory.

| Layer | Config file | Applies to | Choose it for |
|---|---|---|---|
| The repository | `berth.toml` at the root of the worktree | Everyone who runs berth in the repository | The setup that the repository's developers share. Commit it with the repository. |
| Your global config file | `~/.config/berth/config.toml` | You, in every repository | What you want everywhere, such as a port mapper or a default option. |
| A project of yours | `~/.config/berth/projects/NAME/config.toml` | You, in the repositories that the project names by the URL of a git remote or by a path | Your own setup of a repository that carries no `berth.toml`, or your own changes to a repository that carries one. |

The table lists the layers from the least to the most personal. The layers that apply to a worktree combine: their
components load together, and a component replaces a component of the same name from a less personal layer. Where
two layers set one option or one field, the more personal layer wins. `berth status` lists the layers that apply.

**A repository's files run without a trust step.** When you run berth in a repository, berth runs the Lua files
that the repository's `berth.toml` names, with your permissions, as `make` runs the commands of a Makefile. berth
does not ask first. Read `berth.toml` and the files that it names before you run berth in a repository that you do
not trust.

[Configuring berth](docs/configuration.md) has the rules in full, with an example of each layer.

## Where to go next

- [Configuring berth](docs/configuration.md): the three layers, the fields of a config file, how the layers
  combine, how a project matches a repository, and how to see what applies.
- [Using berth](docs/usage.md): the commands, saved options, ports, the environment file, the memory limit, what
  `stop` and `down` guarantee, and the limits.
- [Writing a component](docs/components.md): the fields of a component, the order of a run, the `berth.*` helpers,
  secrets, containers, and how errors and broken files behave.
- [Writing a port mapper](docs/port-mappers.md): how to choose port numbers yourself, with a mapper that gives each
  instance a fixed block of ports.
- [`examples/`](examples): the files that these pages quote. [`examples/repository`](examples/repository) is the
  root of a repository with a `berth.toml`, and [`examples/user`](examples/user) is a user directory with a global
  config file and two projects: it works when it is copied to `~/.config/berth`.
