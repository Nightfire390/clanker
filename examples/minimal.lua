-- The smallest useful config: Clanker's defaults plus your own provider and
-- default model.
--   clanker --config examples/minimal.lua
-- Everything the built-in config has (slash commands, command palette,
-- completion, themes, keys, model and chat pickers, saved conversations,
-- reminders, web tools) comes from the one setup() line. Anything below it
-- overrides it; see docs/manual/03-defaults.md.
-- (examples/from-scratch.lua builds a whole agent without the defaults.)
local api = h.api

require("clanker.defaults").setup()

-- Providers merge over the defaults: this changes openai's model list and
-- picks the model to start with. Keys are never written here; they come from
-- OPENAI_API_KEY (or secrets.toml).
api.config.set{
  providers = { openai = { models = { "gpt-4.1-mini", "gpt-4o-mini" } } },
  default_model = "openai/gpt-4.1-mini",
}

-- Overrides, for example (uncomment to try):
--
-- api.ui.command{ name = "hello", description = "Say hello",       -- a new command
--                 run = function() api.ui.notify("hello") end }
-- api.ui.command{ name = "quit", description = "Bye", run = api.ui.quit }  -- replaces /quit
-- api.ui.remove_command("schedules")                               -- drop a default command
-- api.keymap.set("*", "<F2>", "palette")                            -- rebind a default key
-- api.keymap.del("e", "<C-t>")                                      -- unbind one
-- api.ui.set_theme("tokyonight")                                    -- or setup{ theme = ... }
