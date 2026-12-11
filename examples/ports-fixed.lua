-- A port mapper that gives the same number to a port in every worktree, and
-- has no opinion about a port that PORTS does not list.
--
-- Two instances cannot use one port at one time: the second `berth up`
-- fails, and names the port that is taken.

-- The number of each port, by component and label.
local PORTS = {
  web = { http = 8080 },
}

return {
  port = function(settings, component, label)
    return (PORTS[component] or {})[label]
  end,
}
