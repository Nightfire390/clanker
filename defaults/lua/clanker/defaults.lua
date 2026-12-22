--!strict
-- clanker.defaults: the pieces of Clanker's default chat agent.
--
-- Everything here is ordinary config code written against h.api; nothing is
-- built into the harness. setup(opts) wires it all; each piece is exported
-- so a config can reuse some and replace others:
--
--   M.providers()        provider table for h.api.config.set
--   M.themes()           register the built-in themes
--   M.web_tools(opts)    example domain tools: web_search (if a backend key is set), fetch_url
--   M.turn(run)          one model turn with tool rounds
--   M.chat(run)          the chat loop: receive -> turn, forever
--   M.open(id?)          start/adopt a chat loop on a run and show it
--   M.ui()               slash commands, keys, pickers, status line
--   M.keymaps()          default key mappings (h.api.keymap.set), standard and vim
--   M.default_header(info)  the status line (override with opts.header)
--   M.text_options()     placeholder / mode labels (override with opts.text)
--   M.remind_handler()   a model-schedulable "remind" handler
--   M.layouts / M.set_layout(name)  named screen layouts (h.api.ui.layout)
--   M.setup(opts)        all of the above

local api = h.api
local M = {}

M.opts = {
  system_prompt = "You are Clanker, a helpful assistant in a terminal chat. Be clear and concise; "
    .. "use Markdown sparingly. When current or external information would help, use the web tools "
    .. "and cite the URLs you used. You cannot run code or touch files.",
  max_rounds = 6,
  theme = nil,
  search = nil,
  max_results = 5,
  -- "vim" for modal editing; nil keeps the last /vim choice (default: standard)
  editor = nil,
  -- Status line: function(info) -> string | list of segments | nil.
  -- info = { model, provider, name, run, tools, panes }; see docs/manual/03-defaults.md.
  header = nil,
  -- UI text: placeholder = string | { busy, normal, insert, standard },
  -- badges = { normal, insert, ... recording }, welcome, hints.
  -- "{cmd}" is the command prefix (":" in vim mode, "/" otherwise).
  text = {
    placeholder = {
      busy = "working… (Esc or Ctrl+C interrupts)",
      normal = "i to type · {cmd} for commands · Enter sends · <Space> leader keys",
      insert = "Message · Enter adds a line · Esc, then Enter sends",
      standard = "Message, or {cmd} for commands",
    },
    badges = {
      normal = "NORMAL", insert = "INSERT", visual = "VISUAL", v_line = "V-LINE",
      v_block = "V-BLOCK", command = "COMMAND", search = "SEARCH",
      transcript = "TRANSCRIPT", t_visual = "T-VISUAL", t_v_line = "T-V-LINE",
      t_v_block = "T-V-BLOCK", recording = "recording @{reg}",
      -- a focused custom pane: {MODE} / {mode} is its keymap mode, {title} its title
      pane = "{MODE}",
    },
  },
  -- Screen layout: a name in M.layouts or a layout tree; nil keeps the last
  -- :layout choice (default: "default").
  layout = nil,
  -- Context trimming before each model request: nil uses M.fit_context,
  -- a function(messages, info) -> messages[, {omitted = n}] replaces it,
  -- false sends the whole conversation. See docs/manual/15-attachments-and-context.md.
  context = nil,
  -- function(messages) -> messages: turn message attachments into text.
  -- nil uses M.format_attachments (a fenced block per attachment).
  attach_format = nil,
  -- "“name” finished — :resume to view" when a background run replies.
  background_notice = true,
  prompts = {
    concise = "Answer as briefly as possible. Prefer bullet points. No preamble.",
    explain = "Explain step by step for a curious beginner, with small examples.",
  },
}

M.default_text = M.opts.text

local function trim(s: string): string
  return (s:gsub("^%s+", ""):gsub("%s+$", ""))
end

-- Layouts ---------------------------------------------------------------------

-- The screen is a tree of rows and columns whose leaves are panes (see
-- h.api.ui.layout). "default" is Clanker's standard screen; add your own
-- (M.layouts.mine = {...}) and switch with :layout mine.
M.layouts = {
  default = { "col",
    { pane = "header", size = 1 },
    { pane = "chats", fill = 1, min = 3 },
    { pane = "input", size = "auto" },
    { pane = "footer", size = 1 },
  },
  -- the conversation without header and hints
  zen = { "col",
    { pane = "chats", fill = 1, min = 3 },
    { pane = "input", size = "auto" },
  },
}

function M.set_layout(name)
  local tree = name
  if type(name) == "string" then
    tree = M.layouts[name]
    if not tree then error("no layout '" .. name .. "' (layouts: " .. table.concat(M.layout_names(), ", ") .. ")") end
    api.state.set("clanker.layout", name)
  end
  api.ui.layout(tree)
end

function M.layout_names(): { string }
  local out = {}
  for n in M.layouts do table.insert(out, n) end
  table.sort(out)
  return out
end

-- Providers ------------------------------------------------------------------

function M.providers()
  local s = api.secret.get
  return {
    openai = {
      kind = "openai",
      base_url = s("OPENAI_BASE_URL"),
      api_key_env = "OPENAI_API_KEY",
      default_model = s("MODEL") or s("OPENAI_MODEL") or "gpt-4o-mini",
      models = { "gpt-4o-mini", "gpt-4o", "gpt-4.1", "gpt-4.1-mini" },
    },
    anthropic = {
      kind = "anthropic",
      api_key_env = "ANTHROPIC_API_KEY",
      default_model = "claude-sonnet-4-5",
      models = { "claude-sonnet-4-5", "claude-opus-4-1", "claude-3-5-haiku-latest" },
      max_tokens = 4096,
    },
    gemini = {
      kind = "gemini",
      api_key_env = "GEMINI_API_KEY",
      default_model = "gemini-2.5-flash",
      models = { "gemini-2.5-flash", "gemini-2.5-pro" },
    },
    chatgpt = {
      kind = "openai-responses",
      auth = "chatgpt",
      default_model = "gpt-5.4",
      models = { "gpt-5.4", "gpt-5.4-mini", "gpt-5.3-codex" },
    },
  }
end

--- The first provider whose key (or OAuth login) is ready (in this order), or nil.
function M.find_default(providers)
  for _, name in { "openai", "anthropic", "gemini" } do
    local p = providers[name]
    if p and p.api_key_env and api.secret.has(p.api_key_env) then
      return name
    end
  end
  if providers.chatgpt and api.auth.status("chatgpt").signed_in then
    return "chatgpt"
  end
  return nil
end

--- The first provider whose key is set (in this order), else openai.
function M.pick_default(providers)
  return M.find_default(providers) or "openai"
end

local function cp(): string
  return api.ui.command_prefix()
end

-- Themes ---------------------------------------------------------------------
-- Colours: "#rrggbb", "#rgb", a name ("cyan", "darkgray"), a 0-255 index, or "reset".

M.theme_defs = {
  { "default", {
    bg = "reset", fg = "reset", text_strong = "white", muted = "darkgray",
    border = "darkgray", border_focus = "cyan", accent = "cyan", accent_fg = "black",
    header_bg = "#1e1e28", header_fg = "white",
    user = "cyan", assistant = "green", system = "darkgray", tool = "magenta", server_tool = "lightblue",
    error = "red", warning = "yellow", success = "green",
    code_fg = "#8bd5ca", code_bg = "#1c2128", inline_code = "#8bd5ca",
    heading = "white", quote = "darkgray", selection_fg = "black", selection_bg = "cyan",
    status_key = "cyan", status_fg = "darkgray", spinner = "yellow", popup_bg = "reset",
  } },
  { "tokyonight", {
    bg = "#1a1b26", fg = "#c0caf5", text_strong = "#c0caf5", muted = "#565f89",
    border = "#3b4261", border_focus = "#7aa2f7", accent = "#7aa2f7", accent_fg = "#1a1b26",
    header_bg = "#16161e", header_fg = "#c0caf5",
    user = "#7dcfff", assistant = "#9ece6a", system = "#565f89", tool = "#bb9af7", server_tool = "#ff9e64",
    error = "#f7768e", warning = "#e0af68", success = "#9ece6a",
    code_fg = "#73daca", code_bg = "#24283b", inline_code = "#7dcfff",
    heading = "#c0caf5", quote = "#565f89", selection_fg = "#1a1b26", selection_bg = "#7aa2f7",
    status_key = "#7aa2f7", status_fg = "#565f89", spinner = "#e0af68", popup_bg = "#1f2335",
  } },
  { "catppuccin-mocha", {
    bg = "#1e1e2e", fg = "#cdd6f4", text_strong = "#cdd6f4", muted = "#6c7086",
    border = "#45475a", border_focus = "#89b4fa", accent = "#89b4fa", accent_fg = "#1e1e2e",
    header_bg = "#181825", header_fg = "#cdd6f4",
    user = "#89dceb", assistant = "#a6e3a1", system = "#7f849c", tool = "#cba6f7", server_tool = "#fab387",
    error = "#f38ba8", warning = "#f9e2af", success = "#a6e3a1",
    code_fg = "#94e2d5", code_bg = "#313244", inline_code = "#94e2d5",
    heading = "#f5c2e7", quote = "#7f849c", selection_fg = "#1e1e2e", selection_bg = "#89b4fa",
    status_key = "#89b4fa", status_fg = "#6c7086", spinner = "#f9e2af", popup_bg = "#181825",
  } },
  { "gruvbox", {
    bg = "#282828", fg = "#ebdbb2", text_strong = "#fbf1c7", muted = "#928374",
    border = "#504945", border_focus = "#83a598", accent = "#83a598", accent_fg = "#282828",
    header_bg = "#1d2021", header_fg = "#ebdbb2",
    user = "#83a598", assistant = "#b8bb26", system = "#928374", tool = "#d3869b", server_tool = "#fe8019",
    error = "#fb4934", warning = "#fabd2f", success = "#b8bb26",
    code_fg = "#8ec07c", code_bg = "#3c3836", inline_code = "#8ec07c",
    heading = "#fe8019", quote = "#928374", selection_fg = "#282828", selection_bg = "#83a598",
    status_key = "#83a598", status_fg = "#928374", spinner = "#fabd2f", popup_bg = "#32302f",
  } },
  { "nord", {
    bg = "#2e3440", fg = "#d8dee9", text_strong = "#eceff4", muted = "#616e88",
    border = "#4c566a", border_focus = "#88c0d0", accent = "#88c0d0", accent_fg = "#2e3440",
    header_bg = "#3b4252", header_fg = "#eceff4",
    user = "#88c0d0", assistant = "#a3be8c", system = "#616e88", tool = "#b48ead", server_tool = "#d08770",
    error = "#bf616a", warning = "#ebcb8b", success = "#a3be8c",
    code_fg = "#8fbcbb", code_bg = "#3b4252", inline_code = "#8fbcbb",
    heading = "#81a1c1", quote = "#616e88", selection_fg = "#2e3440", selection_bg = "#88c0d0",
    status_key = "#88c0d0", status_fg = "#616e88", spinner = "#ebcb8b", popup_bg = "#3b4252",
  } },
  { "light", {
    bg = "#ffffff", fg = "#24292f", text_strong = "#1f2328", muted = "#6e7781",
    border = "#d0d7de", border_focus = "#0969da", accent = "#0969da", accent_fg = "#ffffff",
    header_bg = "#f6f8fa", header_fg = "#1f2328",
    user = "#0550ae", assistant = "#116329", system = "#6e7781", tool = "#8250df", server_tool = "#bc4c00",
    error = "#cf222e", warning = "#9a6700", success = "#1a7f37",
    code_fg = "#0a3069", code_bg = "#eff2f5", inline_code = "#0a3069",
    heading = "#1f2328", quote = "#6e7781", selection_fg = "#ffffff", selection_bg = "#0969da",
    status_key = "#0969da", status_fg = "#6e7781", spinner = "#9a6700", popup_bg = "#f6f8fa",
  } },
}

function M.themes()
  for _, d in M.theme_defs do
    api.ui.theme(d[1], d[2])
  end
end

-- Example domain tools: web search and page fetch over the guarded h.api.http
-- (SSRF-checked, size/time capped). They are config code, not core.

function M.search_backend(choice)
  local has = api.secret.has
  if choice == false then return nil end
  if choice then return choice end
  if has("BRAVE_API_KEY") then return "brave" end
  if has("TAVILY_API_KEY") then return "tavily" end
  if has("SEARXNG_URL") then return "searxng" end
  return nil
end

local function search(backend: string, query: string, n: number)
  local results = {}
  if backend == "brave" then
    local r, err = api.http.get("https://api.search.brave.com/res/v1/web/search?q=" .. api.util.urlencode(query) .. "&count=" .. n,
      { headers = { ["X-Subscription-Token"] = api.secret.get("BRAVE_API_KEY") or "", Accept = "application/json" } })
    if not r then return nil, err end
    if not r.ok then return nil, "brave: HTTP " .. r.status end
    local j = api.json.decode(r.body)
    for _, x in (j.web and j.web.results) or {} do
      table.insert(results, { title = x.title, url = x.url, snippet = api.util.html_to_text(x.description or "") })
    end
  elseif backend == "tavily" then
    local r, err = api.http.post("https://api.tavily.com/search",
      { api_key = api.secret.get("TAVILY_API_KEY"), query = query, max_results = n })
    if not r then return nil, err end
    if not r.ok then return nil, "tavily: HTTP " .. r.status end
    for _, x in api.json.decode(r.body).results or {} do
      table.insert(results, { title = x.title, url = x.url, snippet = x.content })
    end
  elseif backend == "searxng" then
    local base = (api.secret.get("SEARXNG_URL") or ""):gsub("/+$", "")
    local r, err = api.http.get(base .. "/search?format=json&q=" .. api.util.urlencode(query))
    if not r then return nil, err end
    if not r.ok then return nil, "searxng: HTTP " .. r.status end
    for i, x in api.json.decode(r.body).results or {} do
      if i > n then break end
      table.insert(results, { title = x.title, url = x.url, snippet = x.content })
    end
  else
    return nil, "unknown search backend " .. tostring(backend)
  end
  return results
end

function M.web_tools(opts: { [string]: any }?)
  opts = opts or {}
  local backend = M.search_backend(opts.search)
  if backend then
    local n = opts.max_results or 5
    api.tool.define{
      name = "web_search",
      description = "Search the web. Returns titles, URLs and snippets; use fetch_url to read a page.",
      input_schema = { query = { type = "string", required = true, description = "Search query" } },
      handler = function(a)
        local res, err = search(backend, a.query, n)
        if not res then error(err) end
        if #res == 0 then return "no results" end
        local out = {}
        for i, x in res do
          table.insert(out, string.format("%d. %s\n   %s\n   %s", i, x.title or "", x.url or "", api.util.truncate(x.snippet or "", 300)))
        end
        return table.concat(out, "\n")
      end,
    }
  end
  api.tool.define{
    name = "fetch_url",
    description = "Fetch a public web page (http/https) and return its readable text.",
    input_schema = { url = { type = "string", required = true, description = "Absolute http(s) URL" } },
    handler = function(a)
      local r, err = api.http.fetch(a.url)
      if not r then error(err) end
      local head = (r.title and r.title ~= "") and ("# " .. r.title .. "\n" .. r.url .. "\n\n") or (r.url .. "\n\n")
      return head .. r.text .. (r.truncated and "\n\n[truncated]" or "")
    end,
  }
  return backend
end

-- The agent ------------------------------------------------------------------

function M.system_for(run)
  local meta = run:meta()
  if meta.system then return meta.system end
  local p = meta.prompt and M.opts.prompts[meta.prompt]
  if p then return M.opts.system_prompt .. "\n\n" .. p end
  return M.opts.system_prompt
end

-- Attachments and context trimming -----------------------------------------

--- The default attachment formatter: each attachment becomes a name header
--- and a fenced block appended to its message (the fence is longer than any
--- backtick run inside).
function M.format_attachments(messages)
  for _, m in messages do
    if m.attachments then
      local parts = { m.content or "" }
      for _, a in m.attachments do
        local longest = 2
        for run in (a.content or ""):gmatch("`+") do
          if #run > longest then longest = #run end
        end
        local fence = string.rep("`", longest + 1)
        local body = (a.content or ""):gsub("\n$", "")
        table.insert(parts, "[attachment: " .. a.name .. "]\n" .. fence .. "\n" .. body .. "\n" .. fence)
      end
      m.content = table.concat(parts, "\n\n"):gsub("^\n\n", "")
      m.attachments = nil
    end
  end
  return messages
end

--- The default context strategy. Keeps everything when it fits; otherwise
--- keeps the newest whole turns (a turn starts at a user message, so a tool
--- call is never split from its result) that fit in
--- `info.limit - info.reserve - info.system_tokens`, always the last turn,
--- and prefixes the first kept message with "[n earlier messages omitted]".
function M.fit_context(messages, info)
  local budget = info.limit - info.reserve - info.system_tokens
  if info.total <= budget then return messages end
  -- turn boundaries: indexes where a user message starts a turn
  local starts = {}
  for i, m in messages do
    if m.role == "user" or i == 1 then table.insert(starts, i) end
  end
  local keep_from, used = #messages + 1, 0
  for k = #starts, 1, -1 do
    local s = starts[k]
    local e = (starts[k + 1] or (#messages + 1)) - 1
    local cost = 0
    for i = s, e do cost += info.tokens[i] or 0 end
    if keep_from <= #messages and used + cost > budget then break end
    used += cost
    keep_from = s
  end
  local omitted = keep_from - 1
  if omitted <= 0 then return messages end
  local out = {}
  for i = keep_from, #messages do table.insert(out, messages[i]) end
  local first = out[1]
  local note = "[" .. omitted .. " earlier message" .. (omitted == 1 and "" or "s") .. " omitted]"
  if first and first.role == "user" then
    first.content = note .. "\n\n" .. (first.content or "")
  end
  return out, { omitted = omitted, tokens = used }
end

--- The messages for one request, through the harness context-assembly
--- point (`run:context`): `pre_context_assembly` hooks, the conversation's
--- messages, `M.assemble` (attachments formatted, then the context
--- strategy), then `post_context_assembly` hooks.
function M.prepare(run, system: string?)
  local msgs = run:context{
    system = system,
    assemble = function(msgs, info) return M.assemble(run, msgs, info.system) end,
  }
  return msgs
end

--- Format attachments, then apply the context strategy (recording a
--- `context.trimmed` event when what is left out changes).
function M.assemble(run, msgs, system: string?)
  msgs = (M.opts.attach_format or M.format_attachments)(msgs)
  local strategy = M.opts.context
  if strategy == false then return msgs end
  strategy = strategy or M.fit_context
  local spec = run:meta().model or M.current_model()
  local ok, cw = pcall(api.model.context_window, spec)
  if not ok then cw = { limit = 32768, reserve = 4096 } end
  local total, per = api.util.estimate_tokens(msgs)
  local info = {
    model = cw.model, provider = cw.provider, limit = cw.limit, reserve = cw.reserve,
    system_tokens = api.util.estimate_tokens(system or ""),
    tokens = per or {}, total = total, run = run,
  }
  local n_in = #msgs
  local out, report = strategy(msgs, info)
  out = out or msgs
  local omitted = (report and report.omitted) or math.max(0, n_in - #out)
  local key = "context_omitted"
  if omitted > 0 and run:meta()[key] ~= omitted then
    run:set_meta(key, omitted)
    run:append("context.trimmed", {
      omitted = omitted, kept = #out,
      tokens = (report and report.tokens) or api.util.estimate_tokens(out),
      limit = info.limit,
    })
  elseif omitted == 0 and run:meta()[key] then
    run:set_meta(key, nil)
  end
  return out
end

--- One turn: ask the model, run the tools it calls, repeat up to max_rounds.
function M.turn(run)
  for _ = 1, M.opts.max_rounds do
    local system = M.system_for(run)
    local resp = api.model.request{ run = run, system = system, messages = M.prepare(run, system), tools = true }
    if resp.error or resp.interrupted or #resp.tool_calls == 0 then
      return resp
    end
    for _, c in resp.tool_calls do
      local out = api.tool.call(c.name, c.arguments, { run = run, call_id = c.id, source = "model" })
      if out.cancelled then return end
    end
    if api.cancel.requested() then return end
  end
  run:note("stopped after " .. M.opts.max_rounds .. " tool rounds", "warn")
end

local function auto_name(run, text: string)
  local meta = run:meta()
  if meta.name == "New chat" then
    local first = trim((text:gsub("%s+", " ")))
    if #first > 48 then first = first:sub(1, 45) .. "…" end
    run:set_meta("name", first)
    M.refresh_status()
  end
end

--- The chat loop: one per run.
function M.chat(run)
  while true do
    local text, extra = run:receive()
    if text == nil then return end
    run:user(text, nil, extra)
    local name = text
    if trim(text) == "" and extra and extra.attachments and extra.attachments[1] then
      name = extra.attachments[1].name
    end
    auto_name(run, name)
    M.turn(run)
    M.refresh_status()
  end
end

M.current = nil :: string?
M.panes = {} :: { string }

--- Start (or adopt) a chat loop on run `id` (nil: a new run) and return its id.
function M.ensure(id: string?): string
  if id == nil then
    local model = api.state.get("clanker.model")
    local r = api.loop.start{ fn = M.chat, name = "New chat", meta = { model = model } }
    return r:meta().id
  end
  local r = api.run.open(id)
  if not r:meta().active then
    api.loop.start{ fn = M.chat, run = id, takeover = true }
  end
  return id
end

--- Make `id` (nil: a new run) the focused conversation.
function M.open(id: string?, opts: { [string]: any }?)
  id = M.ensure(id)
  opts = opts or {}
  if opts.split and M.current then
    table.insert(M.panes, id)
  else
    local replaced = false
    for i, p in M.panes do
      if p == M.current then M.panes[i] = id; replaced = true end
    end
    if not replaced then M.panes = { id } end
  end
  M.current = id
  M.show()
  return id
end

function M.show()
  if #M.panes == 0 then return end
  local focus = 1
  for i, p in M.panes do if p == M.current then focus = i end end
  api.ui.show(M.panes, { focus = focus })
  api.state.set("clanker.ui", { panes = M.panes, current = M.current })
  M.refresh_status()
end

--- The model you configured (default_model, -m, or your last /model choice);
--- nil when nothing was configured, so no placeholder model is shown.
function M.configured_default(): string?
  local d = api.config.get("default_model")
  if d == nil then return nil end
  -- setup falls back to "openai" when no provider key is set; that is not a choice
  if M.fallback_default and d == M.fallback_default
    and not (api.secret.get("MODEL") or api.secret.get("OPENAI_MODEL")) then
    return nil
  end
  local ok, r = pcall(api.model.resolve, nil)
  return ok and r or nil
end

function M.current_model(): string?
  if M.current then
    local m = api.run.open(M.current):meta().model
    if m then return m end
  end
  local m = api.state.get("clanker.model")
  if m then return m end
  return M.configured_default()
end

--- The default status line. `info` = { model?, provider?, name?, run?, tools, panes }.
function M.default_header(info)
  local segs = {
    { text = "clanker", style = "accent", badge = true },
  }
  if info.model then table.insert(segs, { text = info.model, style = "strong" }) end
  table.insert(segs, info.tools and { text = "tools on", style = "success" } or { text = "tools off", style = "muted" })
  -- With several panes their borders carry the names; one pane: show it here.
  if info.name and info.panes <= 1 then table.insert(segs, { text = info.name, style = "muted" }) end
  if info.panes > 1 then table.insert(segs, { text = info.panes .. " panes", style = "muted" }) end
  return segs
end

function M.refresh_status()
  if not api.ui.available then return end
  local model = M.current_model()
  local info = {
    model = model,
    provider = model and model:match("^([^/]+)/") or nil,
    run = M.current,
    tools = api.tool.enabled(),
    panes = #M.panes,
  }
  if M.current then
    local ok, meta = pcall(function() return api.run.open(M.current):meta() end)
    if ok then info.name = meta.name end
  end
  local segs
  if M.opts.header then
    local ok, r = pcall(M.opts.header, info)
    if ok then
      if type(r) == "string" then
        segs = r ~= "" and { { text = r, style = "strong" } } or {}
      elseif type(r) == "table" then
        segs = {}
        for _, s in r do table.insert(segs, type(s) == "string" and { text = s } or s) end
      else
        segs = {}
      end
    else
      api.log.error("header: " .. tostring(r))
    end
  end
  api.ui.status(segs or M.default_header(info))
end

--- Publish the UI text (text.* options): your `opts.text` over the defaults,
--- key by key (placeholder and badges merge per entry).
function M.text_options()
  if not api.ui.available then return end
  local t = M.opts.text or {}
  for _, k in { "placeholder", "badges", "welcome", "hints", "attachment" } do
    local v = t[k]
    if v == nil then v = M.default_text[k] end
    if type(v) == "table" and (k == "placeholder" or k == "badges") and M.default_text[k] then
      local merged = {}
      for kk, vv in M.default_text[k] do merged[kk] = vv end
      for kk, vv in v do merged[kk] = vv end
      v = merged
    end
    if v ~= nil then api.ui.set_option("text." .. k, v) end
  end
end

function M.set_model(spec: string)
  local ok, r = pcall(api.model.resolve, spec)
  if not ok then
    api.ui.notify(tostring(r), "error")
    return
  end
  local full = r
  local provider = full:match("^([^/]+)/")
  api.state.set("clanker.model", full)
  if M.current then api.run.open(M.current):set_meta("model", full) end
  local has_key = false
  for _, p in api.model.list() do
    if p.name == provider then has_key = p.has_key end
  end
  if not has_key then
    api.ui.notify("model " .. full .. " (no API key set for " .. tostring(provider) .. ")", "warn")
  else
    api.ui.notify("model " .. full)
  end
  M.refresh_status()
end

-- Handlers -------------------------------------------------------------------

--- A handler the model may schedule (via harness_schedule_add) to wake a
--- conversation up later. The run is stopped when it fires (Q6); this
--- handler resumes it and lets the model respond to the reminder.
function M.remind_handler()
  api.handler.register("remind", function(args, schedule)
    if not schedule.run then
      api.log.warn("remind fired without a run: " .. tostring(args.text))
      return
    end
    local id = M.ensure(schedule.run)
    local run = api.run.open(id)
    run:send("[scheduled reminder] " .. args.text)
    if api.ui.available then api.ui.notify("⏰ " .. args.text) end
  end, {
    model_schedulable = true,
    description = "Wake this conversation up later with a reminder message the assistant will respond to.",
    args_schema = { text = { type = "string", required = true, description = "What to remind about" } },
  })
end

-- UI -------------------------------------------------------------------------

local function run_items()
  local items, current = {}, nil
  for i, r in api.run.list() do
    local when = api.time.iso(r.updated):sub(1, 16):gsub("T", " ")
    local mark = ""
    if r.status == "busy" then mark = "  ⟳ running" elseif r.active then mark = "  ●" end
    table.insert(items, { label = r.name, hint = when .. "  " .. r.id .. mark, value = r.id })
    if r.id == M.current then current = i end
  end
  return items, current
end

function M.pick_model()
  local items, current = {}, nil
  local now = M.current_model()
  for _, p in api.model.list() do
    for _, m in p.models do
      local spec = p.name .. "/" .. m
      table.insert(items, { label = spec, hint = p.has_key and p.kind or (p.kind .. " · no key"), value = spec })
      if spec == now then current = #items end
    end
  end
  api.ui.pick{ title = "Model", items = items, current = current, on_select = M.set_model }
end

function M.pick_run()
  local items, current = run_items()
  api.ui.pick{
    title = "Conversations", items = items, current = current,
    on_select = function(id) M.open(id) end,
    on_delete = function(id)
      if id == M.current then
        api.ui.notify("can't delete the open conversation", "warn")
        return
      end
      local r = api.run.open(id)
      if r:meta().active then r:stop(); r:cancel(); r:wait() end
      api.run.delete(id)
      api.ui.notify("deleted " .. id)
    end,
  }
end

function M.pick_theme()
  local before = api.ui.theme_name() or "default"
  local items, current = {}, nil
  for i, n in api.ui.themes() do
    table.insert(items, n)
    if n == before then current = i end
  end
  api.ui.pick{
    title = "Theme", items = items, current = current,
    on_preview = function(n) api.ui.set_theme(n) end,
    on_select = function(n) api.ui.set_theme(n); api.state.set("clanker.theme", n) end,
    on_cancel = function() api.ui.set_theme(before) end,
  }
end

function M.toggle_tools(on: boolean?)
  if on == nil then on = not api.tool.enabled() end
  api.tool.enabled(on)
  api.ui.notify(on and "tools on" or "tools off")
  M.refresh_status()
end

local function focused_run()
  if not M.current then return nil end
  return api.run.open(M.current)
end

--- /prompt, with the names from M.opts.prompts.
function M.prompt_command()
  local ui = api.ui
  local prompt_names = { "default" }
  for k in M.opts.prompts do table.insert(prompt_names, k) end
  table.sort(prompt_names)
  ui.command{ name = "prompt", aliases = { "prompts" }, usage = "<name>", args = prompt_names, description = "Use a named prompt for this conversation",
    run = function(arg)
      local r = focused_run()
      if not r then ui.notify("start a conversation first", "warn") return end
      if arg == "default" or arg == "" then r:set_meta("prompt", nil) ui.notify("prompt: default") return end
      if not M.opts.prompts[arg] then ui.notify("unknown prompt '" .. arg .. "'", "error") return end
      r:set_meta("prompt", arg)
      ui.notify("prompt: " .. arg)
    end }
end

--- One line of facts for /status.
function M.status_text(): string
  local spec = M.current_model() or "none configured"
  local provider = spec:match("^([^/]+)/")
  local key = "key: n/a"
  for _, p in api.model.list() do
    if p.name == provider then
      local env = api.config.get("providers." .. p.name .. ".api_key_env")
      key = p.has_key and ("key: set" .. (env and (" ($" .. env .. ")") or ""))
        or ("key: MISSING" .. (env and (" (set $" .. env .. ")") or ""))
    end
  end
  local names = {}
  for _, t in api.tool.list{ model_visible = true } do table.insert(names, t.name) end
  local backend = M.search_backend(M.opts.search)
  return string.format("config: %s · data: %s · model: %s · %s · tools: %s [%s] · web search: %s · theme: %s · conversation: %s",
    api.config.source(), api.config.data_dir(), spec, key,
    api.tool.enabled() and "on" or "off", table.concat(names, ", "),
    backend or "off (set BRAVE_API_KEY, TAVILY_API_KEY or SEARXNG_URL)",
    (api.ui.available and api.ui.theme_name()) or "-", M.current or "none")
end

--- Delete conversation `target` (id, prefix or name); the open one is replaced.
function M.delete_run(target: string?)
  if not target then api.ui.notify("no conversation to delete", "warn") return end
  local ok, r = pcall(api.run.open, target)
  if not ok then api.ui.notify(tostring(r), "error") return end
  local meta = r:meta()
  local id = meta.id
  local keep = {}
  for _, p in M.panes do if p ~= id then table.insert(keep, p) end end
  if id == M.current then
    if #keep == 0 then
      M.panes = {}
      M.current = nil
      M.open(nil)          -- a fresh conversation takes its place
    else
      M.panes = keep
      M.current = keep[1]
      M.show()
    end
  elseif #keep ~= #M.panes then
    M.panes = keep
    M.show()
  end
  if r:meta().active then r:stop(); r:cancel(); r:wait() end
  api.run.delete(id)
  api.ui.notify("deleted \"" .. meta.name .. "\"")
end

function M.ui()
  local ui = api.ui
  local cmd = ui.command
  cmd{ name = "help", aliases = { "?", "keys" }, description = "Keys and commands", run = function() ui.action("help") end }
  -- palette = false: not listed in the palette it opens (Ctrl+P still works)
  cmd{ name = "palette", aliases = { "menu", "commands" }, palette = false, description = "Command palette", run = function() ui.action("palette") end }
  cmd{ name = "new", description = "Start a new conversation", run = function() M.open(nil) end }
  cmd{ name = "layout", usage = "[name]", description = "Switch the screen layout (no argument: picker)",
    args = function(prefix)
      local out = {}
      for _, n in M.layout_names() do if n:find(prefix, 1, true) == 1 then table.insert(out, n) end end
      return out
    end,
    run = function(arg)
      if arg == "" then
        return ui.pick{ title = "Layout", items = M.layout_names(), on_select = function(n) M.set_layout(n) end }
      end
      local ok, err = pcall(M.set_layout, arg)
      if not ok then ui.notify(tostring(err), "error") end
    end }
  local function pane_ids(prefix)
    local out = {}
    for _, p in ui.panes() do if p.id:find(prefix, 1, true) == 1 then table.insert(out, p.id) end end
    return out
  end
  cmd{ name = "focus", usage = "<pane>", description = "Give a pane the keyboard (input, transcript or a pane id)",
    args = function(prefix)
      local out = pane_ids(prefix)
      for _, x in { "input", "transcript" } do if x:find(prefix, 1, true) == 1 then table.insert(out, x) end end
      return out
    end,
    run = function(arg)
      local ok, err = pcall(ui.focus, arg)
      if not ok then ui.notify(tostring(err), "error") end
    end }
  cmd{ name = "toggle", usage = "<pane>", description = "Show or hide a pane", args = pane_ids,
    run = function(arg)
      if arg == "" then return ui.notify("usage: " .. ui.command_prefix() .. "toggle <pane>", "warn") end
      ui.toggle(arg)
    end }
  cmd{ name = "split", description = "Open a new conversation next to this one", run = function() M.open(nil, { split = true }) end }
  cmd{ name = "close", description = "Close the focused pane", run = function()
    if #M.panes <= 1 then ui.notify("only one pane", "warn") return end
    for i, p in M.panes do if p == M.current then table.remove(M.panes, i) break end end
    M.current = M.panes[1]
    M.show()
  end }
  cmd{ name = "model", aliases = { "models" }, usage = "[provider/model]", description = "Switch model (no argument: picker)",
    args = function(prefix)
      local out = {}
      for _, p in api.model.list() do
        for _, m in p.models do
          local spec = p.name .. "/" .. m
          if spec:find(prefix, 1, true) then table.insert(out, { value = spec, hint = p.has_key and "" or "no key" }) end
        end
      end
      return out
    end,
    run = function(arg) if arg == "" then M.pick_model() else M.set_model(arg) end end }
  cmd{ name = "provider", aliases = { "providers" }, usage = "<name>", description = "Switch to a provider's default model",
    args = function(prefix)
      local out = {}
      for _, p in api.model.list() do
        if p.name:find(prefix, 1, true) then table.insert(out, { value = p.name, hint = p.default_model }) end
      end
      return out
    end,
    run = function(arg)
      for _, p in api.model.list() do
        if p.name == arg then return M.set_model(p.name .. "/" .. p.default_model) end
      end
      ui.notify("unknown provider '" .. arg .. "'", "error")
    end }
  cmd{ name = "attachments", aliases = { "att" }, usage = "[clear]", description = "Pending attachments (Enter previews, Del removes)",
    args = function(prefix) return ("clear"):find(prefix, 1, true) == 1 and { { value = "clear" } } or {} end,
    run = function(arg)
      if arg == "clear" then
        local n = api.attach.clear()
        ui.notify(n .. " attachment" .. (n == 1 and "" or "s") .. " removed")
      else
        M.pick_attachments()
      end
    end }
  cmd{ name = "resume", aliases = { "load", "open" }, usage = "[name|id]", description = "Open a saved conversation (no argument: picker)",
    args = function(prefix)
      local out = {}
      for _, r in api.run.list() do
        if r.name:lower():find(prefix:lower(), 1, true) or r.id:find(prefix, 1, true) then
          table.insert(out, { value = r.id, hint = r.name })
        end
      end
      return out
    end,
    run = function(arg)
      if arg == "" then return M.pick_run() end
      local ok, r = pcall(api.run.open, arg)
      if ok then M.open(r:meta().id) else ui.notify(tostring(r), "error") end
    end }
  cmd{ name = "rename", usage = "<name>", description = "Rename this conversation", run = function(arg)
    local r = focused_run()
    if not r or arg == "" then ui.notify("usage: " .. cp() .. "rename <name>", "warn") return end
    r:set_meta("name", arg)
    M.refresh_status()
  end }
  cmd{ name = "retry", description = "Send your last message again", run = function()
    local r = focused_run()
    if not r then return end
    local evs = r:events{ types = { "user.message" } }
    if #evs == 0 then ui.notify("nothing to retry", "warn") return end
    r:send(evs[#evs].data.text)
  end }
  cmd{ name = "tools", usage = "[on|off|list]", args = { "on", "off", "list" }, description = "Toggle or list tools",
    run = function(arg)
      if arg == "list" then
        local names = {}
        for _, t in api.tool.list{ model_visible = true } do table.insert(names, t.name) end
        ui.notify("tools: " .. table.concat(names, ", "))
      elseif arg == "on" or arg == "off" then
        M.toggle_tools(arg == "on")
      else
        M.toggle_tools()
      end
    end }
  cmd{ name = "theme", aliases = { "themes" }, usage = "[name]", description = "Switch theme (no argument: picker with preview)",
    args = function(prefix)
      local out = {}
      for _, n in ui.themes() do if n:find(prefix, 1, true) then table.insert(out, n) end end
      return out
    end,
    run = function(arg)
      if arg == "" then return M.pick_theme() end
      local ok, err = pcall(ui.set_theme, arg)
      if ok then api.state.set("clanker.theme", arg) else ui.notify(tostring(err), "error") end
    end }
  M.prompt_command()
  cmd{ name = "system", usage = "[text]", description = "Set this conversation's system prompt (empty: default)",
    run = function(arg)
      local r = focused_run()
      if not r then ui.notify("start a conversation first", "warn") return end
      r:set_meta("system", arg ~= "" and arg or nil)
      ui.notify(arg ~= "" and "system prompt set" or "system prompt: default")
    end }
  cmd{ name = "schedules", description = "Pending schedules (Del cancels)", run = function()
    local items = {}
    for _, s in api.schedule.list() do
      table.insert(items, { label = s.handler .. " " .. api.json.encode(s.args), hint = s.due_iso .. (s.every and (" every " .. s.every .. "s") or ""), value = s.id })
    end
    if #items == 0 then ui.notify("no pending schedules") return end
    ui.pick{ title = "Schedules", items = items, on_delete = function(id) api.schedule.cancel(id) end }
  end }
  cmd{ name = "reload", description = "Reload the config", run = function() ui.action("reload") end }
  cmd{ name = "quit", aliases = { "exit", "q" }, description = "Quit", run = function() ui.quit() end }
  cmd{ name = "sessions", aliases = { "history" }, description = "Saved conversations (resume / delete)", run = function() M.pick_run() end }
  cmd{ name = "delete", usage = "[name|id]", description = "Delete this conversation, or a saved one",
    args = function(prefix)
      local out = {}
      for _, r in api.run.list() do
        if r.name:lower():find(prefix:lower(), 1, true) or r.id:find(prefix, 1, true) then
          table.insert(out, { value = r.id, hint = r.name })
        end
      end
      return out
    end,
    run = function(arg) M.delete_run(arg ~= "" and arg or M.current) end }
  cmd{ name = "clear", description = "Start over in this pane (the old conversation stays in the session list)",
    run = function()
      M.open(nil)
      ui.notify("new empty conversation; the previous one is in " .. cp() .. "sessions")
    end }
  cmd{ name = "status", aliases = { "info" }, description = "Config, model, key, tools, search and theme",
    run = function()
      local text = M.status_text()
      local r = focused_run()
      if r then r:note(text) else ui.notify(text) end
    end }

  cmd{ name = "vim", usage = "[on|off]", args = { "on", "off" },
    description = "Vim editing (normal/insert/visual, : commands); no argument toggles",
    run = function(arg)
      local on = arg == "on" or (arg == "" and ui.get_option("editor.mode") ~= "vim")
      if arg ~= "" and arg ~= "on" and arg ~= "off" then ui.notify("usage: " .. cp() .. "vim [on|off]", "error") return end
      local mode = on and "vim" or "standard"
      ui.set_option("editor.mode", mode)
      api.state.set("clanker.editor_mode", mode)
      M.refresh_status()
      ui.notify(on and "vim mode: Esc for normal mode, Enter sends, :q quits, <Space>? lists leader keys" or "standard editor")
    end }
  M.keymaps()
end

-- Key mappings, declared with h.api.keymap.set (Neovim style). Modes:
-- e = standard editor, n/i/v/c = vim normal/insert/visual/command line,
-- "*" = all. <leader> is h.api.ui.get_option("leader") (default <Space>).
function M.keymaps()
  local map = api.keymap.set
  -- The transcript: <C-k> gives it the keyboard (a Vim-style cursor in any
  -- editor mode); i, a, q, Enter, Esc or <C-j> go back to the input. Motions,
  -- search, visual mode and y are built in; these add focus and jumps.
  map("t", "i", "focus_input", { desc = "input" })
  map("t", "a", "focus_input")
  map("t", "q", "focus_input")
  map("t", "<CR>", "focus_input")
  map("tT", "]m", "next_message", { desc = "next msg" })
  map("tT", "[m", "prev_message")
  map("tT", "]c", "next_code_block", { desc = "next code" })
  map("tT", "[c", "prev_code_block")
  map("t", "<leader>y", "yank_message", { desc = "copy msg" })
  map("t", "<leader>c", "yank_code_block", { desc = "copy code" })
  map("t", "<leader>?", "keymaps", { desc = "keys" })
  map("t", "gt", "next_pane")
  map("t", "gT", "prev_pane")
  map("tT", "<C-j>", "focus_input")
  map("tT", "<C-k>", "focus_input")
  map("eni", "<C-k>", "focus_transcript", { desc = "transcript" })
  -- copy the last reply / code block without leaving the input
  map("eni", "<A-y>", "yank_message")
  map("eni", "<A-c>", "yank_code_block")
  map("e", "<C-y>", "paste")
  -- attachments: chips above the input (large pastes become one)
  map("e", "<A-a>", M.pick_attachments, { desc = "attachments" })
  map("e", "<A-v>", "preview_attachment")
  map("e", "<A-x>", "remove_attachment")
  map("n", "<leader>a", M.pick_attachments, { desc = "attachments" })
  map("n", "<leader>x", "remove_attachment", { desc = "drop attachment" })
  map("t", "go", "open_attachment", { desc = "open attachment" })
  -- everywhere
  map("*", "<F1>", "help", { desc = "help" })
  map("*", "<C-p>", "palette", { desc = "commands" })
  map("*", "<F2>", M.pick_model, { desc = "model" })
  map("*", "<F3>", M.pick_run, { desc = "chats" })
  map("*", "<F4>", M.pick_theme, { desc = "theme" })
  map("*", "<A-Right>", "next_pane")
  map("*", "<A-Left>", "prev_pane")
  -- Panes: cycle the keyboard through input, transcript and custom panes.
  map("*", "<F6>", "focus_next", { desc = "next pane" })
  map("*", "<S-F6>", "focus_prev")
  map("ntp", "<C-w>w", "focus_next")
  map("ntp", "<C-w>W", "focus_prev")
  map("p", "<C-w>q", "close_float")
  -- standard editor (the default)
  map("e", "<C-o>", M.pick_model, { desc = "model" })
  map("e", "<C-r>", M.pick_run, { desc = "chats" })
  map("e", "<C-t>", function() M.toggle_tools() end, { desc = "tools" })
  map("e", "<C-n>", function() M.open(nil) end, { desc = "new chat" })
  map("e", "<Esc>", "interrupt")
  -- Home/End move in the draft; with Ctrl they scroll the transcript (as in 0.4)
  map("e", "<C-Home>", "top")
  map("e", "<C-End>", "bottom")
  map("e", "<C-l>", "bottom", { desc = "latest" })
  map("e", "<S-Up>", "scroll_up")
  map("e", "<S-Down>", "scroll_down")
  -- vim: Enter sends from normal mode; in insert mode it adds a line (the
  -- engine's own <CR>). :w sends too. To make insert Enter send as well:
  --   map("i", "<CR>", "submit")
  map("n", "<CR>", "submit", { desc = "send" })
  map("n", "<C-d>", "scroll_down_half")
  map("n", "<C-u>", "scroll_up_half")
  map("n", "<C-e>", "scroll_down")
  map("n", "<C-y>", "scroll_up")
  map("n", "<C-f>", "page_down")
  map("n", "<C-b>", "page_up")
  map("n", "[[", "top", { desc = "transcript top" })
  map("n", "]]", "bottom", { desc = "transcript bottom" })
  map("n", "gt", "next_pane", { desc = "next pane" })
  map("n", "gT", "prev_pane", { desc = "previous pane" })
  map("n", "<leader>m", M.pick_model, { desc = "model" })
  map("n", "<leader>r", M.pick_run, { desc = "chats" })
  map("n", "<leader>t", M.pick_theme, { desc = "theme" })
  map("n", "<leader>n", function() M.open(nil) end, { desc = "new chat" })
  map("n", "<leader>T", function() M.toggle_tools() end, { desc = "tools on/off" })
  map("n", "<leader>?", "keymaps", { desc = "keys" })
  map("n", "<leader>q", "quit", { desc = "quit" })
end

-- Input routing: text typed in a pane goes to that pane's run; with no pane
-- (first message, or headless) a new conversation starts.
function M.input_hook()
  if M.input_hook_id then api.hook.off(M.input_hook_id) end
  M.input_hook_id = api.hook.on("input", function(text: string, info)
    local id = info.pane or M.current
    if id == nil then
      id = M.open(nil)
    else
      M.ensure(id)
      if info.pane and info.pane ~= M.current then M.current = info.pane end
    end
    api.run.open(id):send(text, info.attachments and { attachments = info.attachments } or nil)
  end)
end

-- Background runs: a short notice when a run that is not in front finishes
-- a reply. Replace M.on_run_finished, or setup{ background_notice = false }.
function M.on_run_finished(run, info)
  if M.opts.background_notice == false or not api.ui.available then return end
  if info.id == M.current then return end
  api.ui.notify(string.format("“%s” finished — %sresume to view", info.name or info.id, api.ui.command_prefix()))
end

function M.background_hook()
  if M.background_hook_id then return end
  M.background_hook_id = api.hook.on("run_finished", function(run, info) M.on_run_finished(run, info) end)
end

-- Attachments ----------------------------------------------------------------

local function att_label(a): string
  return string.format("%s · %d lines · %d bytes", a.name, a.lines, a.size)
end

--- Picker over the pending attachments: Enter previews, Del removes.
function M.pick_attachments()
  local items = {}
  for _, a in api.attach.list() do
    table.insert(items, { label = a.name, hint = att_label(a), value = tostring(a.id) })
  end
  if #items == 0 then return api.ui.notify("no pending attachments") end
  api.ui.pick{
    title = "Attachments (Enter preview · Del remove)", items = items,
    on_select = function(id)
      local a = api.attach.get(tonumber(id))
      if a then api.ui.view{ title = att_label(a), text = a.content } end
    end,
    on_delete = function(id) api.attach.remove(tonumber(id)) end,
  }
end

-- Setup ----------------------------------------------------------------------

--- Calling setup again (a config that layers its own options over a shared
--- config, a reload-friendly module...) only applies what the options change;
--- it never registers anything twice and leaves your overrides alone.
function M.reconfigure(opts: { [string]: any })
  if opts.providers or opts.default_model then
    api.config.set{ providers = opts.providers, default_model = opts.default_model }
  end
  if opts.search ~= nil or opts.max_results ~= nil then
    api.tool.remove("web_search")
    M.web_tools(M.opts)
  end
  if api.ui.available then
    if opts.theme then pcall(api.ui.set_theme, opts.theme) end
    if opts.editor then pcall(api.ui.set_option, "editor.mode", opts.editor) end
    if opts.prompts then M.prompt_command() end
    if opts.text then M.text_options() end
    if opts.layout then pcall(M.set_layout, opts.layout) end
  end
  M.refresh_status()
end

function M.setup(opts: { [string]: any }?)
  opts = opts or {}
  for k, v in opts do M.opts[k] = v end
  if opts.prompts then M.opts.prompts = opts.prompts end
  if M.configured then return M.reconfigure(opts) end
  M.configured = true
  local providers = M.providers()
  local cli = api.config.cli()
  api.config.set{
    providers = providers,
    default_model = M.pick_default(providers),
    ui = { tool_preview_lines = 6, input_max_rows = 8 },
  }
  if cli.no_tools then api.tool.enabled(false) end
  M.web_tools(M.opts)
  M.remind_handler()
  M.input_hook()
  M.background_hook()
  M.fallback_default = M.find_default(providers) == nil and "openai" or nil
  if cli.provider or cli.model then
    local spec = cli.model or cli.provider
    if cli.provider and cli.model then spec = cli.provider .. "/" .. cli.model end
    local ok, r = pcall(api.model.resolve, spec)
    if ok then api.state.set("clanker.model", r)
    else api.log.error(tostring(r)) end
  end

  if api.ui.available then
    M.themes()
    local theme = M.opts.theme or api.state.get("clanker.theme")
    if theme then pcall(api.ui.set_theme, theme) end
    local editor = M.opts.editor or api.state.get("clanker.editor_mode")
    if editor then pcall(api.ui.set_option, "editor.mode", editor) end
    M.ui()
    M.text_options()
    local layout = M.opts.layout or api.state.get("clanker.layout") or "default"
    if not pcall(M.set_layout, layout) then M.set_layout("default") end
    -- the user's config runs after setup: show the final default model once it has
    api.hook.on("ready", function() M.refresh_status() end)
    api.config.set{ ui = { welcome = "Bring-your-own-key chat. No code execution: the assistant can only search and read the web and set reminders." } }
  end

  -- Which conversations to show: the same ones after a reload, a resumed one
  -- with --resume, otherwise none until the first message.
  if api.config.reloading() then
    local saved = api.state.get("clanker.ui")
    if saved and saved.panes then
      M.panes = {}
      for _, id in saved.panes do
        local ok = pcall(api.run.open, id)
        if ok then
          local r = api.run.open(id)
          -- idle loops move to the new config; busy ones finish their turn first
          if r:status() ~= "busy" then api.loop.start{ fn = M.chat, run = id, takeover = true } end
          table.insert(M.panes, id)
        end
      end
      M.current = saved.current
      M.show()
    end
  elseif cli.resume then
    local ok, r = pcall(api.run.open, cli.resume)
    if ok then M.open(r:meta().id) else api.log.error("--resume: " .. tostring(r)) end
  end
  M.refresh_status()
end

return M
