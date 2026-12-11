-- A component that only configures: it starts nothing, and sets variables
-- in the environment of every process of the instance. The variables are
-- also in the instance's environment file, which a shell can source.
--
-- Reads a port of the component "web", so load it together with web.lua.

-- The variable of the caller's environment that holds the secret.
local TOKEN_SOURCE = "EXAMPLE_API_TOKEN"

return {
  name = "app-env",

  configure = function(settings)
    settings.env.APP_ENV = "development"

    -- Empty while "web" is off.
    local port = berth.ports_in_use("web").http
    if port then
      settings.env.APP_URL = "http://127.0.0.1:" .. port
    end

    -- A secret goes into `secret_env`, which berth keeps out of its saved
    -- files and its error messages. The processes read it as API_TOKEN, and
    -- do not inherit it under the caller's name.
    local token = os.getenv(TOKEN_SOURCE)
    if token ~= nil and token ~= "" then
      settings.secret_env.API_TOKEN = token
    end
    local names = settings.env_remove.names
    names[#names + 1] = TOKEN_SOURCE

    return settings
  end,
}
