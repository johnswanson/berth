# berth

berth runs one dev instance per git worktree, in the background. An instance is a set of components (processes and
containers) that you describe in Lua files. Each instance has its own ports, logs, and saved options, so two
worktrees run side by side, and `berth stop` kills every process that the instance started and no other.

berth knows nothing about any project: every component comes from your own files, except the built-in `mise`
component.

berth works on Linux only for now. See [Limits](docs/usage.md#limits).

## Install

berth needs Rust 1.88 or newer and a C compiler, because it builds its own Lua.

```sh
git clone <the URL of this repository> berth
cargo install --path berth
```

`cargo install` puts the `berth` program in `~/.cargo/bin`.

## Your first instance

berth reads its configuration from the user directory, `~/.config/berth` (or `berth` under `XDG_CONFIG_HOME`). The
config file there lists the component files to load.

1. Copy one example component into the user directory, and list it in the config file:

   ```sh
   mkdir -p ~/.config/berth
   cp berth/examples/ticker.lua ~/.config/berth/
   echo 'components = ["ticker.lua"]' > ~/.config/berth/config.toml
   ```

   The whole of [`ticker.lua`](examples/ticker.lua) is one process that writes the date to its log every second:

   ```lua
   return berth.process_component("ticker", { "sh", "-c", "while true; do date; sleep 1; done" })
   ```

2. Start the instance from any directory of a git worktree. `up` returns once the components are started, and the
   processes go on running after your terminal closes:

   ```console
   $ cd ~/app
   $ berth up
   ticker: started
   ```

3. Look at the instance:

   ```console
   $ berth status
   instance app-2284d540
   directory /home/you/app/.berth
   ticker: running, ready
     log: /home/you/app/.berth/logs/ticker.log
   processes:
     4134605 ticker
     4134625 ticker
   $ berth logs ticker --tail 2
   Fri Dec 11 05:21:54 PM UTC 2026
   Fri Dec 11 05:21:55 PM UTC 2026
   ```

4. Stop the instance. `stop` keeps the instance's files, so the next `up` starts it as it was. `down` also deletes
   the instance directory, `.berth` in the worktree:

   ```console
   $ berth stop
   stopped app-2284d540
   $ berth down
   removed app-2284d540: deleted /home/you/app/.berth
   ```

`berth --help` prints every command and option, then the options and the components that your files add.

## Where to go next

- [Using berth](docs/usage.md): the commands, saved options, the config file, ports, the environment file, the
  memory limit, what `stop` and `down` guarantee, and the limits.
- [Writing a component](docs/components.md): the fields of a component, the order of a run, the `berth.*` helpers,
  secrets, containers, and how errors and broken files behave.
- [Writing a port mapper](docs/port-mappers.md): how to choose port numbers yourself, with a mapper that gives each
  instance a fixed block of ports.
- [`examples/`](examples): the component files, the port mappers, and the config file that these pages quote. The
  directory works as a user directory when it is copied to `~/.config/berth`.
