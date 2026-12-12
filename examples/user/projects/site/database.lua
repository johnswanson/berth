-- The site's database: a container whose image depends on the option
-- `--site-db ENGINE`. `berth up --with database` turns it on.
--
-- The image is known only from the settings, so the file gives
-- `berth.container_component` a function of the settings in place of a
-- whole definition, and the labels of the ports, which berth needs before
-- any settings exist.

local NAME = "database"

-- The rest of the container definition, for each value of the option.
local ENGINES = {
  postgres = {
    image = "postgres",
    version = "17",
    ports = { db = 5432 },
    env = { POSTGRES_PASSWORD = "site" },
    ready = { exec = { "pg_isready", "-U", "postgres" } },
  },
  mysql = {
    image = "mysql",
    version = "8.4",
    ports = { db = 3306 },
    env = { MYSQL_ROOT_PASSWORD = "site" },
    ready = { exec = { "mysqladmin", "ping", "--password=site" } },
  },
}

local database = berth.container_component({
  name = NAME,
  port_labels = { "db" },
  definition = function(settings)
    return ENGINES[settings.options["site-db"]]
  end,
})

database.options = {
  {
    name = "site-db",
    value = "ENGINE",
    default = "postgres",
    choices = { "postgres", "mysql" },
    help = "Run the site's database with ENGINE",
  },
}

-- The component is a table, so the file can wrap a hook that berth built.
-- This one also tells the site's processes where the database listens.
local configure = database.configure
database.configure = function(settings)
  settings = configure(settings)
  settings.env.SITE_DB_PORT = tostring(berth.port(NAME, "db"))
  return settings
end

return database
