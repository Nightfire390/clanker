-- Clanker's built-in config (embedded in the binary).
--
-- A config is a Lua program (thesis T1): the harness core has no agent loop
-- and no system prompt of its own. This file builds the familiar Clanker chat
-- agent from the pieces in the `clanker.defaults` module.
--
--   clanker --print-defaults           print this file
--   clanker --print-defaults=module    print the clanker.defaults module
--   clanker --init                     write this file to ~/.config/clanker/init.lua
--
-- Then change anything: pass options to setup(), call the pieces yourself,
-- or replace them entirely (see docs/MANUAL.md, chapter 3).

local defaults = require("clanker.defaults")

defaults.setup({
  -- system_prompt = "You are a helpful assistant.",
  -- max_rounds = 6,              -- model -> tool -> model round trips per message
  -- theme = "tokyonight",
  -- search = "brave",            -- "brave" | "tavily" | "searxng" | false (auto-detected from keys)
  -- prompts = { pirate = "Answer like a pirate." },
})

-- Examples of extending the defaults:
--
-- h.api.tool.define{
--   name = "dice", description = "Roll an n-sided die",
--   input_schema = { sides = { type = "integer", required = true } },
--   handler = function(a) return tostring(math.random(1, a.sides)) end,
-- }
--
-- h.api.ui.keymap("f5", function() h.api.ui.notify("hello from F5") end, { desc = "hello" })
