-- A complete agent from scratch, in under 50 lines and WITHOUT the defaults
-- (no require("clanker.defaults")): one provider, one domain tool, a chat
-- loop with tool rounds, and input routing. It has only a /quit command; add
-- require("clanker.defaults").setup() (see examples/minimal.lua) to get the
-- slash commands, palette, themes and keys. Works in the TUI and headless:
--   OPENAI_API_KEY=... clanker --config examples/from-scratch.lua
--   clanker --config examples/from-scratch.lua -x "What time is it in UTC?"
local api = h.api

api.config.set{
  providers = { openai = { kind = "openai", api_key_env = "OPENAI_API_KEY",
                           base_url = api.secret.get("OPENAI_BASE_URL"), models = { "gpt-4o-mini" } } },
  default_model = "openai/gpt-4o-mini",
}
api.system_tools.configure{ all = false, time_now = true }   -- only harness_time_now

api.tool.define{
  name = "word_count", description = "Count the words in a text",
  input_schema = { text = { type = "string", required = true } },
  handler = function(a) return #a.text:split(" ") end,
}

local function turn(run)
  for _ = 1, 4 do
    local r = api.model.request{ run = run, system = "You are terse.", messages = run:messages(), tools = true }
    if r.error or r.interrupted or #r.tool_calls == 0 then return end
    for _, c in r.tool_calls do
      api.tool.call(c.name, c.arguments, { run = run, call_id = c.id, source = "model" })
    end
  end
end

local chat = api.loop.start(function(run)
  while true do
    local text = run:receive()
    if not text then return end
    run:user(text)
    turn(run)
  end
end, { name = "minimal" })

api.hook.on("input", function(text) chat:send(text) end)
if api.ui.available then
  api.ui.show(chat:meta().id)
  api.ui.keymap("esc", "interrupt", { desc = "stop" })
  api.ui.command{ name = "quit", description = "Quit", run = api.ui.quit }
end
