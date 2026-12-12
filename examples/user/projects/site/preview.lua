-- A web server for the root of the worktree. The module http_server.lua of
-- this directory builds the component.

local http_server = require("http_server")

return http_server.component("preview")
