-- A Lua-defined MCP server (template). Serve it to any MCP client over stdio:
--   clanker mcp-serve --config examples/mcp-server.lua
-- e.g. in a client's MCP settings: command = "clanker",
--   args = ["mcp-serve", "--config", "/path/to/mcp-server.lua"]
-- Tools here are ordinary h.api.tool definitions; nothing in this file can run
-- code or touch files, because h.api has no such primitive.
local api = h.api

-- Serve only our own tools (no harness_* system tools).
api.system_tools.configure{ all = false }

api.tool.define{
  name = "slugify",
  description = "Turn a title into a URL slug",
  input_schema = { title = { type = "string", required = true, description = "Any text" } },
  handler = function(a)
    local s = a.title:lower():gsub("[^%w]+", "-"):gsub("^-+", ""):gsub("-+$", "")
    return s
  end,
}

api.tool.define{
  name = "note_put",
  description = "Remember a short note under a key (persisted by the harness)",
  input_schema = { key = { type = "string", required = true }, text = { type = "string", required = true } },
  handler = function(a)
    api.state.ns("notes").set(a.key, a.text)
    return { saved = a.key }          -- tables become JSON text + structuredContent
  end,
}

api.tool.define{
  name = "note_get",
  description = "Read a note saved with note_put",
  input_schema = { key = { type = "string", required = true } },
  handler = function(a)
    local v = api.state.ns("notes").get(a.key)
    if v == nil then error("no note named " .. a.key) end   -- errors become isError results
    return v
  end,
}

api.tool.define{
  name = "fetch_title",
  description = "Fetch a public web page and return its title",
  input_schema = { url = { type = "string", required = true } },
  handler = function(a)
    local r, err = api.http.fetch(a.url)            -- SSRF-guarded, size/time capped
    if not r then error(err) end
    return r.title ~= "" and r.title or "(no title)"
  end,
}
