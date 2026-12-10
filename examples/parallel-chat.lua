-- Parallel chat: two agents ("alice" and "bob") run as two concurrent loops on
-- two runs. A message goes to both at once (or "@alice ..." / "@bob ..." to
-- one). After answering, bob reads alice's conversation *file* for the same
-- round and appends a one-line comparison. Coordination between the runs is
-- only through files and h.api.state.lock (spec Q8).
--   OPENAI_API_KEY=... clanker --config examples/parallel-chat.lua
local api = h.api

api.config.set{
  providers = { openai = { kind = "openai", api_key_env = "OPENAI_API_KEY",
                           base_url = api.secret.get("OPENAI_BASE_URL"), models = { "gpt-4o-mini" } } },
  default_model = "openai/gpt-4o-mini",
}

local persona = {
  alice = "You are Alice, an enthusiastic optimist. Answer in two sentences.",
  bob = "You are Bob, a careful skeptic. Answer in two sentences.",
}
local runs = {}

-- Round bookkeeping shared by both loops, always under the same lock.
local function mark_done(name: string, round: number)
  api.state.lock("panel", function()
    local done = api.state.get("panel.done") or {}
    done[name] = round
    api.state.set("panel.done", done)
  end)
end

local function wait_for(name: string, round: number)
  while true do
    local done = api.state.lock("panel", function() return api.state.get("panel.done") or {} end)
    if (done[name] or 0) >= round or api.cancel.requested() then return end
    api.time.sleep(0.05)
  end
end

local function agent(name: string)
  return function(run)
    local round = 0
    while true do
      local text = run:receive()
      if not text then return end
      round += 1
      run:user(text)
      local r = api.model.request{ run = run, system = persona[name], messages = run:messages() }
      run:state().set("last_answer", r.text)
      mark_done(name, round)
      if name == "bob" and runs.alice then
        wait_for("alice", round)
        -- Read alice's conversation file: her latest answer this round.
        local evs = api.run.open(runs.alice):events{ types = { "model.response" } }
        local hers = evs[#evs] and evs[#evs].data.text or "(nothing)"
        run:note(string.format("alice said %d chars, bob said %d chars", #hers, #(r.text or "")))
      end
    end
  end
end

for _, name in { "alice", "bob" } do
  local r = api.loop.start(agent(name), { name = name })
  runs[name] = r:meta().id
end
api.state.set("panel.runs", runs)

api.hook.on("input", function(text: string, info)
  local who, rest = text:match("^@(%a+)%s+(.*)$")
  if who and runs[who] then
    api.run.open(runs[who]):send(rest)
  else
    for _, id in runs do api.run.open(id):send(text) end
  end
end)

if api.ui.available then
  api.ui.show({ runs.alice, runs.bob })
  api.ui.keymap("alt+right", "next_pane", { desc = "next pane" })
  api.ui.keymap("esc", "interrupt", { desc = "stop" })
end
