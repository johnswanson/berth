-- A port mapper that gives each instance a block of 100 consecutive ports.
-- `berth up --slot 3` puts the instance in slot 3, which is the ports 20300
-- to 20399, and the instance saves the slot. Within the block, each known
-- port has a fixed offset: web/http is always at +0, so slot 3 serves the
-- web at 20300.
--
-- The mapper has no opinion, and berth chooses the number, for an instance
-- without a slot and for a port that OFFSETS does not list. A misspelled
-- name in OFFSETS is therefore never reported: that port shows as
-- `assigned` in `berth status`.

local BASE = 20000
local SIZE = 100
local SLOTS = 50

-- The offset of each port within its block, by component and label.
local OFFSETS = {
  web = { http = 0 },
  cache = { redis = 10 },
}

return {
  options = {
    {
      name = "slot",
      value = "N",
      help = "Give the instance the block of ports number N, from 0 to " .. (SLOTS - 1),
    },
  },

  port = function(settings, component, label)
    local given = settings.options.slot
    if given == nil then
      return nil
    end
    local slot = math.tointeger(tonumber(given))
    if slot == nil or slot < 0 or slot >= SLOTS then
      error("--slot " .. given .. ": the slot must be a whole number from 0 to " .. (SLOTS - 1))
    end
    local offset = (OFFSETS[component] or {})[label]
    if offset == nil then
      return nil
    end
    return BASE + slot * SIZE + offset
  end,
}
