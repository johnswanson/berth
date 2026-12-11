-- A Redis container. A container component is off unless `--with cache`
-- turns it on; `--with cache:8-alpine` asks for another tag of the image.
--
-- berth publishes the port on 127.0.0.1, on the number that the instance
-- gave the label: `berth status` prints it as `port redis`.

return berth.container_component({
  name = "cache",
  image = "redis",
  version = "7-alpine",
  ports = { redis = 6379 },
  ready = { exec = { "redis-cli", "ping" } },
})
