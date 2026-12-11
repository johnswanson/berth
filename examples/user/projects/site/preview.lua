-- A web server for the root of the worktree, on a port that berth chooses.
-- Needs python3. `berth status` prints the port as `port http`.

local NAME = "preview"

return {
  name = NAME,
  ports = { "http" },

  start = function(context)
    berth.start_process(NAME, {
      "python3", "-m", "http.server", tostring(berth.port(NAME, "http")),
      "--bind", "127.0.0.1",
      "--directory", context.settings.root,
    })
  end,

  ready = function(context)
    return berth.listens("127.0.0.1", berth.port(NAME, "http"))
  end,

  stop = function(context)
    berth.stop_processes(NAME)
  end,
}
