# Writing a port mapper

A port mapper is a Lua function of yours that chooses port numbers in place of berth. Without one, berth chooses a
free port from 10000 to 32767 for each port. Write a mapper when you want numbers that you can predict: bookmarks, a
proxy configuration, or a firewall rule that names a port.

The mapper is one Lua file, named by `port_mapper` in a [config file](configuration.md#the-fields-of-a-config-file)
as a path from that file's directory. An instance has at most one mapper: when several config files that apply
name one, berth uses the mapper of the most personal layer and does not load the others.

## The contract

The file returns a table with two fields:

| Field | Meaning |
|---|---|
| `port` | Required. A function `(settings, component, label)` that returns the port's number, a whole number from 1 to 65535, or nil for "no opinion". |
| `options` | A list of [option records](components.md#options), as a component has. Each adds a saved option to `berth up`. |

berth calls `port` during `up`, for each declared port of each component that is on, before the configure hooks
run. So `settings` are [the settings](components.md#the-settings) as they are before the first configure hook: the
function reads the worktree's root at `settings.root`, the identity at `settings.identity`, the options at
`settings.options`, and the [values of the config files](configuration.md#values) at `settings.values`. The file
can call the [helpers that work everywhere](components.md#the-helpers), as it loads and in the function. It cannot
call a helper that works only in a hook.

The file can load a [module](components.md#modules) with `require("NAME")`: the file `NAME.lua` in the directory of
the config file that names the mapper. A dotted name, such as `require("lib.numbers")`, loads a file of a directory
below it, here `lib/numbers.lua`.

`berth restart NAME` asks the mapper about the ports of NAME only.

For each port, the number is the first of:

1. the mapper's answer;
2. the number that the instance saved for the port;
3. berth's own choice.

The mapper's answer wins over a saved number, so a changed mapper or a changed option renumbers the port at the
next `up`, and `up` restarts the running components whose numbers changed. A port that the mapper chose keeps its
number after the mapper is removed.

`berth status` shows who chose each number:

```console
$ berth status
instance app-5156402c
directory /home/you/work/app/.berth
layer repository: ~/work/app/berth.toml
layer user: ~/.config/berth/config.toml
layer project app: ~/.config/berth/projects/app/config.toml
web: running, ready
  port http: 20300 (mapper /home/you/.config/berth/ports-slots.lua)
  log: /home/you/work/app/.berth/logs/web.log
  url: http://127.0.0.1:20300/
ticker: running, ready
  log: /home/you/work/app/.berth/logs/ticker.log
processes:
  195585 web
  195606 ticker
  195611 ticker
```

### What berth checks

`up` fails, before it starts anything, when the mapper:

- returns something other than nil or a whole number from 1 to 65535;
- gives one number to two ports;
- gives a port a number that another port of the instance keeps;
- raises an error, which is printed as its message.

berth does not check a mapper's number against other instances. When something already listens on the number, `up`
fails and names the port:

```console
$ berth up
from ~/.config/berth/projects/app/config.toml: --memory-limit 4G
from ~/work/app/berth.toml: --web-dir public
berth: cannot start: something already listens on a port that the instance needs:
  port 8080 (web http)
The instance keeps its port numbers: stop what listens there, then run up again
```

### What berth cannot check: a misspelled name

A mapper answers nil for every port that it does not know, and berth cannot tell "does not know" from "misspelled".
When a mapper's table says `chache` for the component `cache`, no error appears: the mapper has no opinion about
`cache`, and berth chooses the number.

To find such a mistake, read `berth status`: a port that your mapper should have chosen and that shows as
`assigned` is one that the mapper did not recognize.

## Sample: a fixed block of ports for each instance

[`ports-slots.lua`](../examples/user/ports-slots.lua) gives each instance a block of 100 consecutive ports, chosen
with the saved option `--slot N`. Slot 3 is the ports 20300 to 20399. Within a block, each known port has a fixed
offset, so the web server of slot 3 is always at 20300 and its cache at 20310.

```lua
local BASE = 20000
local SIZE = 100
local SLOTS = 50

-- The offset of each port within its block, by component and label.
local OFFSETS = {
  web = { http = 0 },
  cache = { redis = 10 },
}

return {
  options = {
    {
      name = "slot",
      value = "N",
      help = "Give the instance the block of ports number N, from 0 to " .. (SLOTS - 1),
    },
  },

  port = function(settings, component, label)
    local given = settings.options.slot
    if given == nil then
      return nil
    end
    local slot = math.tointeger(tonumber(given))
    if slot == nil or slot < 0 or slot >= SLOTS then
      error("--slot " .. given .. ": the slot must be a whole number from 0 to " .. (SLOTS - 1))
    end
    local offset = (OFFSETS[component] or {})[label]
    if offset == nil then
      return nil
    end
    return BASE + slot * SIZE + offset
  end,
}
```

How it behaves:

- **The slot is saved.** After `berth up --slot 3`, a plain `berth up` in that worktree keeps slot 3. `berth down`
  forgets it.
- **An instance without a slot** gets berth's own numbers: the mapper returns nil when the option was never given.
  The option has no `default`, so `settings.options.slot` is nil then.
- **A port that `OFFSETS` does not list** gets berth's own number, in every slot.
- **The value of an option is text**, so the mapper converts it, and refuses a value that is not a slot:

  ```console
  $ berth up --slot x
  from ~/.config/berth/projects/app/config.toml: --memory-limit 4G
  from ~/work/app/berth.toml: --web-dir public
  berth: --slot x: the slot must be a whole number from 0 to 49
  ```

- **You choose the slots.** Nothing keeps two worktrees from the same slot: the second `up` then fails because the
  port is taken.

To use the sample in every repository, copy it to the user directory, name it in the global config file, and edit
`OFFSETS` to hold your own components and labels:

```toml
port_mapper = "ports-slots.lua"
```

## Sample: the same port in every worktree

[`ports-fixed.lua`](../examples/user/ports-fixed.lua) is the smallest useful mapper: one table of numbers, the same in
every worktree, and no option.

```lua
-- The number of each port, by component and label.
local PORTS = {
  web = { http = 8080 },
}

return {
  port = function(settings, component, label)
    return (PORTS[component] or {})[label]
  end,
}
```

Two instances cannot listen on one port, so only one instance at a time can run a component that this mapper
knows. It suits a setup with one worktree, or a port that an outside program expects at one number.

## Other rules to build on

The function gets the whole settings, so a mapper can decide by anything in them: `settings.root` to give one
worktree its own numbers, or `settings.identity`, or another option. berth calls the function again on every `up`, and a different answer
renumbers the port and restarts its component, so give the same answer for the same settings.
