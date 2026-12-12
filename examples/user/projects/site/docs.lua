-- A web server for the directory docs of the worktree, built by the same
-- module as preview.lua. Each of the two files loads the module into its
-- own interpreter. The component is off unless `--with docs` turns it on.

local http_server = require("http_server")

local docs = http_server.component("docs", "docs")
docs.on_by_default = false
return docs
