-- A web server for a directory of the worktree, with an option, a port, and
-- a readiness check. Needs python3.
--
-- `berth up --web-dir DIR` serves DIR, a path from the root of the worktree.
-- The instance saves the option, and a changed DIR restarts the server.

local NAME = "web"

local function url()
  return berth.http_url("127.0.0.1", berth.port(NAME, "http"), "/")
end

return {
  name = NAME,
  options = {
    {
      name = "web-dir",
      value = "DIR",
      default = ".",
      help = "Serve the directory DIR of the worktree",
    },
  },
  ports = { "http" },

  configure = function(settings)
    local dir = settings.options["web-dir"]
    if dir:sub(1, 1) == "/" or dir:find("..", 1, true) then
      error("--web-dir " .. dir .. ": the directory must be a path within the worktree")
    end
    settings.web_dir = settings.root .. "/" .. dir
    return settings
  end,

  -- Only the directory and the port matter to the running server, so nothing
  -- else that changes in the settings restarts it. berth itself restarts
  -- the component when the number of its port changes.
  restart_value = function(settings)
    return { dir = settings.web_dir }
  end,

  start = function(context)
    local pid = berth.start_process(NAME, {
      "python3", "-m", "http.server", tostring(berth.port(NAME, "http")),
      "--bind", "127.0.0.1",
      "--directory", context.settings.web_dir,
    })
    return { pid = pid }
  end,

  -- berth itself fails the wait when the server has exited, so the hook
  -- holds only the check of the server's answer.
  ready = function(context)
    return berth.http_status(url()) == 200
  end,

  -- Every field beside `state` is printed by `berth status`.
  status = function(context)
    if berth.has_processes(NAME) then
      return { state = "running", url = url() }
    end
    return { state = "stopped" }
  end,

  stop = function(context)
    berth.stop_processes(NAME)
  end,
}
