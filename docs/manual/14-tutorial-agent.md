# 14. Tutorial: an agent from scratch

[Manual index](../MANUAL.md) · previous: [13. Hooks](13-hooks.md) · next: [15. Attachments and context](15-attachments-and-context.md)

This chapter builds a complete agent **without** `clanker.defaults`: a
research assistant with a provider, a system prompt, a tool, a chat loop
with tool rounds, notes it can keep, reminders, a guard hook, a few
commands, a custom pane and headless use. Every step adds a few lines to
one file, `~/.config/clanker/research.lua`; run it with
`clanker --config ~/.config/clanker/research.lua`. The finished file is at
the end and is run by the test suite against a mock model.

## Step 1: a provider

```lua
local api = h.api
api.config.set{
  providers = {
    openai = { kind = "openai", api_key_env = "OPENAI_API_KEY",
               base_url = api.secret.get("OPENAI_BASE_URL"),   -- nil: the official API
               models = { "gpt-4o-mini", "gpt-4o" } },
  },
  default_model = "openai/gpt-4o-mini",
}
```

The key comes from `OPENAI_API_KEY` (or `secrets.toml`); it is never in the
config. Any OpenAI-compatible server works through `OPENAI_BASE_URL`;
[2. Providers](02-providers.md) covers Anthropic and Gemini.

## Step 2: a loop

```lua
local SYSTEM = "You are a careful research assistant. Cite URLs you used."

local chat = api.loop.start(function(run)
  while true do
    local text, extra = run:receive()
    if not text then return end                          -- the run was stopped
    run:user(text, "user", { attachments = extra and extra.attachments })
    api.model.request{ run = run, system = SYSTEM, messages = run:messages() }
  end
end, { name = "research" })

api.hook.on("input", function(text, info)
  chat:send(text, { attachments = info.attachments })
end)
```

That is already a chat app: the TUI sends input to the `input` hook, the
loop records it and streams a reply. Every event lands in
`runs/<id>/conversation.jsonl`.

## Step 3: tools and tool rounds

```lua
api.tool.define{
  name = "fetch", description = "Fetch a public web page and return its text",
  input_schema = { url = { type = "string", required = true, description = "http(s) URL" } },
  handler = function(a)
    local page, err = api.http.fetch(a.url)           -- the guarded HTTP client
    if not page then error(err) end
    return page.title .. "\n\n" .. page.text
  end,
}
api.system_tools.configure{ all = false, time_now = true, schedule_add = true,
                            schedule_list = true, schedule_cancel = true, handler_list = true,
                            state_get = true, state_set = true }

local function turn(run)
  for _ = 1, 6 do                                     -- model -> tools -> model, at most 6 times
    local r = api.model.request{ run = run, system = SYSTEM, messages = run:context{ system = SYSTEM }, tools = true }
    if r.error then run:note("model error: " .. r.error, "error") return end
    if r.interrupted or r.stopped or #r.tool_calls == 0 then return end
    for _, c in r.tool_calls do
      api.tool.call(c.name, c.arguments, { run = run, call_id = c.id, source = "model" })
    end
  end
  run:note("stopped after 6 tool rounds", "warn")
end
```

Replace the `api.model.request` line in the loop with `turn(run)`.
`run:context{}` builds the messages through the context-assembly hooks
([15](15-attachments-and-context.md#context-assembly)); `run:messages()`
would do for now. The system tools give the model the time, its own notes
(`harness_state_set`) and scheduling.

## Step 4: reminders

```lua
api.handler.register("follow_up", function(args, schedule)
  if not schedule.run then return end
  api.run.open(schedule.run):send("[follow-up] " .. args.topic)
end, {
  model_schedulable = true,
  description = "Come back to a topic later in this conversation",
  args_schema = { topic = { type = "string", required = true } },
})
```

Now "check this page again tomorrow" makes the model call
`harness_schedule_add{ handler = "follow_up", delay_seconds = 86400, args =
{ topic = "..." } }`. The schedule is saved in `schedules.json`; when it
fires (even after a restart) the loop receives the follow-up as input and
answers it.

## Step 5: a guard hook

```lua
local BLOCKED = { "facebook.com", "x.com" }
api.hook.on("pre_tool_call", function(call)
  if call.name == "fetch" then
    for _, d in BLOCKED do
      if call.args.url:find(d, 1, true) then return { cancel = "that site is blocked by my config" } end
    end
  end
end, { priority = 100 })

api.hook.on("on_interrupt", function(info)
  if info.kind == "tool" then
    return { content = "[the " .. info.tool .. " call was interrupted; do not assume it finished]" }
  end
end)
```

## Step 6: commands, keys and a status line

```lua
if api.ui.available then
  api.ui.show(chat.id)                                    -- show the conversation pane
  api.ui.command{ name = "quit", aliases = { "q" }, description = "Quit", run = api.ui.quit }
  api.ui.command{ name = "model", usage = "<provider/model>", description = "Switch model",
    args = function(prefix)                                -- completion
      local out = {}
      for _, p in api.model.list() do
        for _, m in p.models do table.insert(out, p.name .. "/" .. m) end
      end
      return out
    end,
    run = function(arg) chat:set_meta{ model = api.model.resolve(arg) }; api.ui.notify("model: " .. arg) end }
  api.keymap.set("e", "<Esc>", "interrupt", { desc = "stop" })
  api.keymap.set("e", "<CR>", "submit")
  api.keymap.set("e", "<A-CR>", "newline")
  api.keymap.set("*", "<C-c>", "quit")
  api.ui.status{ { text = " research ", style = "accent", badge = true }, api.model.default() or "no model" }
end
```

A config without the defaults has no keys or commands except the ones it
maps; [7. Keymaps](07-keymaps.md) lists every action.

## Step 7: a pane

```lua
if api.ui.available then
  api.ui.pane{ id = "notes", title = "Model notes", refresh = { on = { "run_finished" } },
    render = function()
      local lines = {}
      for _, k in api.state.ns("model").keys() do
        table.insert(lines, { { text = k, style = "accent" }, ": " .. api.json.encode(api.state.ns("model").get(k)) })
      end
      return #lines > 0 and lines or { { text = "no notes yet", style = "muted" } }
    end }
  api.ui.layout{ "col", { pane = "header", size = 1 },
    { "row", { pane = "chats", fill = 3 }, { pane = "notes", fill = 1 } },
    { pane = "input", size = "auto" } }
end
```

## Step 8: headless and MCP

The same file works without the TUI (`h.api.ui.available` is false, so the
UI block is skipped):

```
clanker --config research.lua -x "What is on https://example.com?"
echo "summarise https://example.com" | clanker --config research.lua --headless --json
clanker replay last
```

and its tools can be served to other MCP clients with
`clanker mcp-serve --config research.lua` ([17](17-mcp.md)).

## The whole agent

```lua
-- tested headless
-- inputs: what is on https://example.com?
-- mock: tool fetch {"url":"https://facebook.com/x"} | I could not fetch that page.
local api = h.api
api.config.set{
  providers = { openai = { kind = "openai", api_key_env = "OPENAI_API_KEY",
                           base_url = api.secret.get("OPENAI_BASE_URL"), models = { "gpt-4o-mini" } } },
  default_model = "openai/gpt-4o-mini",
}
local SYSTEM = "You are a careful research assistant. Cite URLs you used."

api.tool.define{
  name = "fetch", description = "Fetch a public web page and return its text",
  input_schema = { url = { type = "string", required = true, description = "http(s) URL" } },
  handler = function(a)
    local page, err = api.http.fetch(a.url)
    if not page then error(err) end
    return page.title .. "\n\n" .. page.text
  end,
}
api.system_tools.configure{ all = false, time_now = true, schedule_add = true, handler_list = true,
                            state_get = true, state_set = true }

api.handler.register("follow_up", function(args, schedule)
  if schedule.run then api.run.open(schedule.run):send("[follow-up] " .. args.topic) end
end, { model_schedulable = true, description = "Come back to a topic later",
       args_schema = { topic = { type = "string", required = true } } })

api.hook.on("pre_tool_call", function(call)
  if call.name == "fetch" and call.args.url:find("facebook.com", 1, true) then
    return { cancel = "that site is blocked by my config" }
  end
end, { priority = 100 })

local function turn(run)
  for _ = 1, 6 do
    local r = api.model.request{ run = run, system = SYSTEM, messages = run:context{ system = SYSTEM }, tools = true }
    if r.error then run:note("model error: " .. r.error, "error") return r end
    if r.interrupted or r.stopped or #r.tool_calls == 0 then return r end
    for _, c in r.tool_calls do
      api.tool.call(c.name, c.arguments, { run = run, call_id = c.id, source = "model" })
    end
  end
end

local chat = api.loop.start(function(run)
  while true do
    local text, extra = run:receive()
    if not text then return end
    run:user(text, "user", { attachments = extra and extra.attachments })
    local r = turn(run)
    -- the test's checks: the hook blocked the call, and the model answered
    local res = run:events{ types = { "tool.result" } }
    assert(res[1].data.content:find("blocked by my config", 1, true))
    assert(r.text == "I could not fetch that page.")
  end
end, { name = "research" })

api.hook.on("input", function(text, info) chat:send(text, { attachments = info.attachments }) end)
if api.ui.available then
  api.ui.show(chat.id)
  api.ui.command{ name = "quit", description = "Quit", run = api.ui.quit }
  api.keymap.set("e", "<Esc>", "interrupt", { desc = "stop" })
end
```

[examples/from-scratch.lua](../../examples/from-scratch.lua) is a shorter
version; [examples/parallel-chat.lua](../../examples/parallel-chat.lua) runs
two agents at once.
