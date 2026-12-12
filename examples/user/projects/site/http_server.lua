-- A module: no config file lists it, and it returns no component. The
-- component files of this project load it with require("http_server"),
-- because it sits beside the project's config.toml.
--
-- http_server.component(name, directory) returns a component that is a web
-- server for a directory of the worktree, on a port that berth chooses.
-- `directory` is a path from the worktree's root, and without it the server
-- serves the root. Needs python3. `berth status` prints the port as
-- `port http`.

local http_server = {}

function http_server.component(name, directory)
  return {
    name = name,
    ports = { "http" },

    start = function(context)
      local root = context.settings.root
      berth.start_process(name, {
        "python3", "-m", "http.server", tostring(berth.port(name, "http")),
        "--bind", "127.0.0.1",
        "--directory", directory and (root .. "/" .. directory) or root,
      })
    end,

    ready = function(context)
      return berth.listens("127.0.0.1", berth.port(name, "http"))
    end,

    stop = function(context)
      berth.stop_processes(name)
    end,
  }
end

return http_server
