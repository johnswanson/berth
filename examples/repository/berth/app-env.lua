-- A component that only configures: it starts nothing, and sets variables
-- in the environment of every process of the instance. The variables are
-- also in the instance's environment file, which a shell can source.
--
-- `berth up --app-env test` sets APP_ENV to test. berth rejects a value
-- that is not among the `choices` of the option.
--
-- Sets API_HOST to the value `api_host` of the table [values] of the config
-- files, and fails when no config file sets that value.
--
-- Reads a port of the component "web" and asks whether the component "cache"
-- is on, so load it together with web.lua and cache.lua.

-- The variable of the caller's environment that holds the secret.
local TOKEN_SOURCE = "EXAMPLE_API_TOKEN"

return {
  name = "app-env",
  options = {
    {
      name = "app-env",
      value = "ENV",
      default = "development",
      choices = { "development", "test" },
      help = "Set the variable APP_ENV to ENV",
    },
  },

  configure = function(settings)
    settings.env.APP_ENV = settings.options["app-env"]
    settings.env.API_HOST = berth.required_value(settings, "api_host")

    -- "web" has no port in use while it is off. The URL is then nil, and
    -- the variable stays unset.
    settings.env.APP_URL = berth.http_url("127.0.0.1", berth.ports_in_use("web").http)

    -- "cache" is off unless `berth up --with cache` turns it on.
    if berth.is_on("cache") then
      settings.env.CACHE_URL = "redis://127.0.0.1:" .. berth.port("cache", "redis")
    end

    -- A secret goes into `secret_env`, which berth keeps out of its saved
    -- files and its error messages. The processes read it as API_TOKEN, and
    -- do not inherit it under the caller's name.
    local token = os.getenv(TOKEN_SOURCE)
    if token ~= nil and token ~= "" then
      settings.secret_env.API_TOKEN = token
    end
    berth.remove_env(settings, { names = { TOKEN_SOURCE } })

    return settings
  end,
}
