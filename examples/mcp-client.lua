-- Give the built-in chat agent the tools of an MCP server.
--   clanker --config examples/mcp-client.lua
-- Or copy the parts you want into ~/.config/clanker/init.lua.
--
-- clanker-ref-mcp is the small reference stdio server that ships with Clanker
-- (`cargo install --path .` installs it next to `clanker`). Its tools: echo,
-- add, slow, fail, count (a per-process counter) and crash (exits on purpose).
-- Only this file can attach a server: the model can never attach, spawn or
-- reconfigure one; it only sees the tools exposed below.
local api = h.api
local mcp, tool, ui = api.mcp, api.tool, api.ui

require("clanker.defaults").setup()

-- 1. The server. Clanker starts exactly this command (no shell) and speaks
--    newline-delimited JSON-RPC over its stdin/stdout.
local REF = {
  name = "ref",
  transport = {
    type = "stdio",
    command = "clanker-ref-mcp",  -- looked up on PATH, or an absolute path
    args = {},                    -- e.g. { "--log", "/tmp/ref-mcp.log" }
    env = {},                     -- extra environment for the process
    -- cwd = "/some/dir",
  },
  timeout = 30,                   -- seconds per request (1..3600)
  -- Tool allowlist: only these become model tools. `expose = true` exposes
  -- every tool, `false`/nil none (the server is then only for Lua via
  -- mcp.call). slow, fail and crash stay private here.
  expose = { "echo", "add", "count" },
  -- Model-facing names are <prefix>_<tool>: ref_echo, ref_add, ref_count.
  -- The default prefix is the server name; "" keeps the bare tool names.
  prefix = "ref",
}

-- Attach at startup. A missing binary must not take the whole config down,
-- so the error becomes a notice instead.
local ok, err = pcall(mcp.attach, REF)
if not ok then
  ui.notify("MCP server 'ref' not attached: " .. tostring(err), "warn")
end

-- 2. Finer filtering per call: hooks see every model tool call (MCP tools
--    included) and may rewrite the arguments or cancel the call.
api.hook.on("pre_tool_call", function(call)
  if call.name == "ref_echo" and #(call.args.text or "") > 2000 then
    return { cancel = "ref_echo: text too long" }
  end
end)

-- 3. Per-server on/off. Removing the tools hides them from the model but
--    keeps the process; attaching again with the same name and transport
--    reuses the running process and re-registers the allowlist.
local function ref_tools_on(on: boolean)
  if on then
    mcp.attach(REF)
  else
    for _, t in tool.list() do
      if t.origin == "mcp:ref" then tool.remove(t.name) end
    end
  end
end

-- 4. Crashes. If the server process dies, the call in flight and every later
--    call fail with an `is_error` result ("server process has exited") that
--    the model sees and can report; the harness keeps running, and
--    mcp.list() shows the server with alive = false. Clanker does not restart
--    a server on its own: attaching again (or /reload) starts a fresh
--    process. This hook does that once per failed call and retries it, so a
--    crash costs the model nothing. (State inside the server, such as
--    count's counter, starts over.)
api.hook.on("post_tool_call", function(result, call)
  local name = call.name:match("^ref_(.+)$")
  if name and result.is_error and result.content:find("exited", 1, true) then
    ui.notify("MCP server 'ref' died; restarting it", "warn")
    local ok2 = pcall(mcp.attach, REF)
    if not ok2 then return nil end
    local r = mcp.call("ref", name, call.args)
    return { content = r.content, is_error = r.is_error }
  end
end)

-- 5. /mcp: status, tools on/off, restart, and a crash to try the above.
ui.command{
  name = "mcp",
  usage = "[on|off|restart|crash]",
  description = "MCP server 'ref': status, tools on/off, restart",
  args = { "on", "off", "restart", "crash" },
  run = function(arg: string)
    if arg == "on" or arg == "off" then
      ref_tools_on(arg == "on")
      ui.notify("ref tools " .. arg)
    elseif arg == "restart" then
      mcp.detach("ref")
      mcp.attach(REF)
      ui.notify("ref restarted")
    elseif arg == "crash" then
      pcall(mcp.call, "ref", "crash")
      ui.notify("ref crashed; the next ref_* call restarts it", "warn")
    else
      local lines = {}
      for _, s in mcp.list() do
        table.insert(lines, `{s.name} ({s.describe}): {s.alive and "alive" or "dead"}, {s.tools} tools`)
      end
      ui.notify(#lines > 0 and table.concat(lines, "; ") or "no MCP servers attached")
    end
  end,
}

-- 6. A remote server over Streamable HTTP. Tokens never go in this file or in
--    state/: api.secret.get reads the environment first, then
--    <config dir>/secrets.toml, and no shipped tool can read either.
-- local token = api.secret.get("DOCS_MCP_TOKEN")
-- if token then
--   local ok3, err3 = pcall(mcp.attach, {
--     name = "docs",
--     transport = {
--       type = "http",
--       url = "https://mcp.example.com/mcp",
--       headers = { Authorization = "Bearer " .. token },
--     },
--     expose = true,       -- or a list, as above
--     prefix = "docs",
--   })
--   if not ok3 then ui.notify("docs MCP: " .. tostring(err3), "warn") end
-- else
--   ui.notify("DOCS_MCP_TOKEN is not set; the docs MCP server is off", "warn")
-- end
