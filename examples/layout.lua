--!strict
-- examples/layout.lua: a custom screen (layouts and panes).
--
--   clanker --config examples/layout.lua
--
-- The default chat agent, plus:
--   * a sidebar right of the conversation with three Lua panes:
--       schedules - upcoming reminders (j/k select, x cancels the selected one)
--       tools     - tool and MCP server status
--       context   - a token meter for the focused conversation
--   * a notes scratch pad in a float (:notes or <F7>; type to add a line,
--     <BS> deletes the last character, <C-u> clears; Esc closes)
--   * ASCII borders and glyphs (for terminals or fonts without box drawing)
--   * :layout wide / :layout default and <F8> to hide or show the sidebar
--
-- <F6> (or <C-w>w in Vim normal mode) cycles the keyboard through the input,
-- the transcript and the focusable panes. Nothing here touches files or runs
-- code: panes only render what h.api already exposes.

local defaults = require("clanker.defaults")
defaults.setup()

local api = h.api
local ui = api.ui

--ui.set_option("border", "ascii")
--ui.set_option("glyphs", "ascii")

-- The layout: the default screen with a sidebar column of fixed panes.
defaults.layouts.wide = { "col",
  { pane = "header", size = 1 },
  { "row", fill = 1, min = 3,
    { pane = "chats", fill = 3 },
    { "col", size = "32%", min = 24, max = 48,
      { pane = "schedules", fill = 1, min = 4 },
      { pane = "tools", size = "auto", max = 12 },
      { pane = "context", size = 4 },
    },
  },
  { pane = "input", size = "auto" },
  { pane = "footer", size = 1 },
}
defaults.set_layout("wide")

local function age(secs: number): string
  local d = secs - api.time.now()
  if d < 0 then return "due" end
  if d < 90 then return string.format("in %ds", d) end
  if d < 5400 then return string.format("in %dm", d / 60) end
  return string.format("in %.1fh", d / 3600)
end

-- 1. Schedules board -------------------------------------------------------
ui.pane{
  id = "schedules", title = "Schedules",
  -- redraw every second (the countdown) and when a schedule fires
  refresh = { every_ms = 1000, on = { "schedule_fire" } },
  state = { sel = 1, ids = {} },
  render = function(ctx)
    local items, ids = {}, {}
    for _, s in api.schedule.list() do
      local what = (type(s.args) == "table" and s.args.text) or s.handler
      table.insert(items, { { text = age(s.due), style = "accent" }, "  " .. tostring(what) })
      table.insert(ids, s.id)
    end
    ctx.state.ids = ids
    if #items == 0 then
      return { { text = "no reminders", style = "muted" },
               { text = "ask: remind me in 10 minutes", style = "muted" } }
    end
    ctx.state.sel = math.clamp(ctx.state.sel, 1, #items)
    return { widget = "list", items = items, selected = ctx.focused and ctx.state.sel or nil }
  end,
}
local function sched_state() return ui.pane_state("schedules") end
api.keymap.set("pane:schedules", "j", function()
  local s = sched_state(); s.sel += 1; ui.refresh("schedules")
end, { desc = "down" })
api.keymap.set("pane:schedules", "k", function()
  local s = sched_state(); s.sel = math.max(1, s.sel - 1); ui.refresh("schedules")
end, { desc = "up" })
api.keymap.set("pane:schedules", "x", function()
  local s = sched_state()
  local id = s.ids[s.sel]
  if id then api.schedule.cancel(id); ui.notify("cancelled " .. id) end
  ui.refresh("schedules")
end, { desc = "cancel" })

-- 2. Tool and MCP status ------------------------------------------------------
ui.pane{
  id = "tools", title = "Tools",
  focusable = false,
  refresh = { every_ms = 5000, on = { "reload", "ready" } },
  render = function()
    local g = ui.glyphs()
    local rows = {}
    for _, t in api.tool.list({ model_visible = true }) do
      table.insert(rows, { g.check, t.name })
    end
    for _, m in api.mcp.list() do
      table.insert(rows, { m.alive and g.idle or g.cross, "mcp " .. m.name .. " (" .. tostring(m.tools) .. " tools)" })
    end
    if #rows == 0 then return { { text = "tools off", style = "muted" } } end
    return { widget = "table", rows = rows, widths = { 2 } }
  end,
}

-- 3. Context meter ---------------------------------------------------------------
ui.pane{
  id = "context", title = "Context",
  focusable = false,
  refresh = { on = { "run_finished", "post_model_response" } },
  render = function()
    local id = ui.focused()
    local cw = api.model.context_window()
    if not id then return { { text = "no conversation", style = "muted" } } end
    local used = api.util.estimate_tokens(api.run.open(id):messages())
    return {
      { widget = "gauge", ratio = used / math.max(1, cw.limit - cw.reserve), label = "~" .. used },
      { text = "of " .. cw.limit .. " (" .. cw.source .. ")", style = "muted" },
    }
  end,
}

-- 4. Notes scratch pad (a float) ------------------------------------------------
local function notes()
  ui.float{
    id = "notes", title = "Notes (Esc closes)",
    width = "50%", height = "40%", anchor = "center", wrap = true,
    state = { text = api.state.get("example.notes", "") },
    render = function(ctx)
      local t = ctx.state.text
      if t == "" then return { { text = "type to take notes; they are kept in h.api.state", style = "muted" } } end
      return t .. "_"
    end,
    on_key = function(ctx, key: string)
      local s = ctx.state
      if key == "<CR>" then s.text ..= "\n"
      elseif key == "<BS>" then s.text = s.text:sub(1, -2)
      elseif key == "<C-u>" then s.text = ""
      elseif key == "<Space>" then s.text ..= " "
      elseif #key == 1 then s.text ..= key
      end
      api.state.set("example.notes", s.text)
    end,
  }
end
ui.command{ name = "notes", description = "Open the notes float", run = notes }
api.keymap.set("*", "<F7>", notes, { desc = "notes" })
api.keymap.set("*", "<F8>", function()
  ui.toggle("schedules"); ui.toggle("tools"); ui.toggle("context")
end, { desc = "sidebar" })
