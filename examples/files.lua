-- Opt-in file access: let the model read your notes, and attach files with :attach.
--   clanker --config examples/files.lua
-- Nothing here is in the defaults. h.api.fs is OFF until this file calls
-- h.api.fs.allow; paths are confined to the roots (symlinks and ".." cannot
-- escape), writing stays off (write = true would enable it), and nothing can
-- be executed.
local api = h.api
require("clanker.defaults").setup()

local ROOT = "~/notes"            -- must exist
api.fs.allow{ roots = { ROOT }, write = false }

api.tool.define{
  name = "notes_list",
  description = "List my notes (files under ~/notes matching a glob, default **/*.md)",
  input_schema = { pattern = { type = "string", description = "glob: * ? **" } },
  handler = function(a) return api.fs.glob(a.pattern or "**/*.md", { max = 200 }) end,
}

api.tool.define{
  name = "notes_read",
  description = "Read one note (path relative to ~/notes)",
  input_schema = { path = { type = "string", required = true } },
  handler = function(a)
    local text, truncated = api.fs.read(a.path, { max_bytes = 64 * 1024 })
    return truncated and (text .. "\n[truncated]") or text
  end,
}

api.tool.define{
  name = "notes_search",
  description = "Search my notes for a phrase (case-insensitive substring)",
  input_schema = { query = { type = "string", required = true } },
  handler = function(a) return api.fs.search(a.query, { ignore_case = true, max_results = 50 }) end,
}

-- :attach <path> (/attach in the standard editor): the file goes to the next
-- message as an attachment chip; pre_attach/post_attach hooks still apply.
if api.ui.available then
  api.ui.command{
    name = "attach", usage = "<path>", description = "Attach a file from ~/notes to the next message",
    args = function(prefix)
      local out = {}
      for _, p in api.fs.glob("**", { max = 500 }) do
        local root = api.fs.allowed().roots[1]
        local rel = p:sub(#root + 2)
        if rel:find(prefix, 1, true) == 1 then table.insert(out, { value = rel }) end
      end
      return out
    end,
    run = function(arg)
      if arg == "" then return api.ui.notify("usage: attach <path>", "warn") end
      local ok, text = pcall(api.fs.read, arg, { max_bytes = 4 * 1024 * 1024 })
      if not ok then return api.ui.notify(tostring(text), "error") end
      api.attach.add{ kind = "file", name = arg:match("[^/]+$") or arg, content = text, meta = { path = arg } }
    end,
  }
end
