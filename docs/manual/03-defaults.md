# 3. The defaults (`clanker.defaults`)

[Manual index](../MANUAL.md) · previous: [2. Providers](02-providers.md) · next: [4. Using the TUI](04-tui.md)

Everything you see in a fresh Clanker (the chat loop, slash commands,
pickers, themes, key mappings, the status line, the web tools, reminders) is
**ordinary Lua** in the built-in module `clanker.defaults`. Nothing in it is
special: it uses only the public `h.api`, and you can read it with
`clanker --print-defaults=module`.

There are three ways to use it:

1. **Options**: `require("clanker.defaults").setup{ ... }`.
2. **Overrides**: call `setup()`, then redefine any command, key, tool, hook
   or theme after it (a later definition with the same name replaces the
   earlier one).
3. **From scratch**: don't call `setup()` at all and write your own agent
   ([14. Writing an agent](14-tutorial-agent.md)); you may still borrow
   single pieces such as `M.web_tools()` or `M.themes()`.

## `setup` options

Every option with its default:

| option | default | what it does |
|---|---|---|
| `system_prompt` | "You are Clanker, a helpful assistant in a terminal chat. ..." | the system prompt of every conversation (a conversation's `/system` text replaces it) |
| `max_rounds` | `6` | tool rounds per turn before the loop stops with a warning note |
| `theme` | nil (the last `/theme` choice, else `default`) | theme name |
| `search` | nil (auto) | `"brave"`, `"tavily"`, `"searxng"` or `false`. Auto picks the first of `BRAVE_API_KEY`, `TAVILY_API_KEY`, `SEARXNG_URL` that is set; none set means no `web_search` tool |
| `max_results` | `5` | search results per `web_search` call |
| `editor` | nil (the last `/vim` choice, else `"standard"`) | `"vim"` or `"standard"` |
| `header` | nil (`M.default_header`) | `function(info) -> string | segments | nil` for the status line; `info = {model, provider, name, run, tools, panes}` |
| `text` | see [8. Options](08-options.md#ui-text) | `placeholder`, `badges`, `welcome`, `hints`, `attachment`; merged key by key over the defaults |
| `layout` | nil (the last `/layout` choice, else `"default"`) | a name in `M.layouts` or a layout tree |
| `context` | nil (`M.fit_context`) | `function(messages, info) -> messages[, {omitted}]`, or `false` to send everything ([15](15-attachments-and-context.md#context-trimming)) |
| `attach_format` | nil (`M.format_attachments`) | `function(messages) -> messages` turning attachments into text |
| `background_notice` | `true` | notify when a conversation that is not in front finishes a reply |
| `prompts` | `{ concise = ..., explain = ... }` | named prompts for `/prompt` (replaces the whole table) |
| `providers`, `default_model` | — | passed to `h.api.config.set` (merged over the built-in providers) |

```lua
-- tested
local d = require("clanker.defaults")
d.setup{
  system_prompt = "You are terse.",
  max_rounds = 3,
  theme = "gruvbox",
  search = false,
  editor = "vim",
  prompts = { pirate = "Answer like a pirate." },
  text = { placeholder = { standard = "Ask me anything" }, attachment = "{name} ({size})" },
  header = function(info) return { "my-agent", info.model or "no model" } end,
  background_notice = false,
}
assert(d.opts.max_rounds == 3)
assert(h.api.ui.theme_name() == "gruvbox")
assert(h.api.ui.get_option("editor.mode") == "vim")
assert(h.api.ui.get_option("text.attachment") == "{name} ({size})")
assert(h.api.tool.get("web_search") == nil and h.api.tool.get("fetch_url"))
```

Calling `setup` again later (for example from a module shared by several
configs) **only reconfigures**: it applies the new options and never
registers anything twice.

## What `setup()` installs

### Providers and the starting model

`openai`, `anthropic`, `gemini` and `chatgpt` (see [2. Providers](02-providers.md)):

| provider | auth / key | models | default model |
|---|---|---|---|
| `openai` | `OPENAI_API_KEY`; `OPENAI_BASE_URL` changes the endpoint | `gpt-4o-mini`, `gpt-4o`, `gpt-4.1`, `gpt-4.1-mini` | `MODEL`, else `OPENAI_MODEL`, else `gpt-4o-mini` |
| `anthropic` | `ANTHROPIC_API_KEY` | `claude-sonnet-4-5`, `claude-opus-4-1`, `claude-3-5-haiku-latest` (`max_tokens = 4096`) | `claude-sonnet-4-5` |
| `gemini` | `GEMINI_API_KEY` | `gemini-2.5-flash`, `gemini-2.5-pro` | `gemini-2.5-flash` |
| `chatgpt` | `clanker auth login chatgpt` (`kind = "openai-responses"`, `auth = "chatgpt"`) | `gpt-5.4`, `gpt-5.4-mini`, `gpt-5.3-codex` | `gpt-5.4` |

The starting model is, in order: `-p/--provider` and `-m/--model` on the
command line, your last `/model` choice (state key `clanker.model`), the
conversation's own model, then the default provider, which is the first of
`openai`, `anthropic`, `gemini` whose key is set, else `chatgpt` if signed in
via OAuth, else `openai`.

### Tools and handlers

- `web_search{query}` when a search backend is configured (Brave, Tavily or
  SearXNG); it returns numbered titles, URLs and snippets.
- `fetch_url{url}`: fetches a public http(s) page through `h.api.http.fetch`
  (private addresses refused) and returns its readable text, truncated to
  `http.max_chars`.
- the handler `remind` (model-schedulable, args `{text}`): the model can call
  `harness_schedule_add{handler = "remind", delay_seconds = 600, args = {text = "stretch"}}`;
  when it fires, the conversation wakes up with `[scheduled reminder] stretch`
  and the model answers it (a notification pops up in the TUI).
- `--no-tools` starts with tools off (`/tools on` turns them back on).

### The chat loop

One loop per conversation (`M.chat`): wait for a message (`run:receive()`),
record it (`run:user`), name the conversation after its first message, then
`M.turn(run)`: ask the model with every model-visible tool, run the tool
calls it makes, and repeat up to `max_rounds` times. Before each request
`M.prepare` formats attachments and trims the context.

### Commands

Every command works as `/name` in the standard editor and `:name` in vim
mode. Arguments complete with Tab.

| command | aliases | arguments | what it does |
|---|---|---|---|
| `/help` | `/?`, `/keys` | | keys and commands (F1) |
| `/palette` | `/menu`, `/commands` | | command palette (Ctrl+P); not listed in itself |
| `/new` | | | start a new conversation in this pane |
| `/clear` | | | start over in this pane; the old conversation stays in `/sessions` |
| `/split` | | | open a new conversation next to this one |
| `/close` | | | close the focused conversation pane (not the last one) |
| `/resume` | `/load`, `/open` | `[name\|id]` | open a saved conversation (no argument: picker) |
| `/sessions` | `/history` | | saved conversations: Enter opens, Del deletes |
| `/delete` | | `[name\|id]` | delete this conversation or a saved one |
| `/rename` | | `<name>` | rename this conversation |
| `/retry` | | | send your last message again |
| `/model` | `/models` | `[provider/model]` | switch model (no argument: picker) |
| `/provider` | `/providers` | `<name>` | switch to a provider's default model |
| `/prompt` | `/prompts` | `<name>` | use a named prompt (`default` resets) for this conversation |
| `/system` | | `[text]` | set this conversation's system prompt (empty: back to the default) |
| `/tools` | | `[on\|off\|list]` | toggle or list the model's tools |
| `/theme` | `/themes` | `[name]` | switch theme (no argument: picker with live preview) |
| `/layout` | | `[name]` | switch the screen layout (`default`, `zen`, or yours) |
| `/focus` | | `<pane>` | give a pane the keyboard (`input`, `transcript` or a pane id) |
| `/toggle` | | `<pane>` | show or hide a pane |
| `/attachments` | `/att` | `[clear]` | pending attachments (Enter previews, Del removes) |
| `/schedules` | | | pending schedules (Del cancels) |
| `/status` | `/info` | | config file, data dir, model, key, tools, search, theme |
| `/vim` | | `[on\|off]` | vim editing (no argument toggles) |
| `/reload` | | | reload the config |
| `/quit` | `/exit`, `/q` | | quit |

In vim mode `:q`, `:q!`, `:qa`, `:quit` and `:qall` quit and `:w` /
`:write` send the draft; these are built into the editor.

### Keys

The full list (from `h.api.keymap.set` calls in `M.keymaps()`) is in
[7. Keymaps](07-keymaps.md#the-default-mappings).

### Themes, layouts and the status line

- themes `default`, `tokyonight`, `catppuccin-mocha`, `gruvbox`, `nord`,
  `light` ([9. Themes](09-themes.md));
- layouts `default` (header, conversations, input, footer) and `zen`
  (conversations and input only) in `M.layouts`
  ([10. Layouts and panes](10-layouts-and-panes.md));
- the status line `M.default_header(info)`: "clanker", the model, tools
  on/off, and the conversation name (or the pane count).

### Hooks

- `input`: routes text typed in a pane to that pane's conversation (the
  first message starts a new one).
- `run_finished`: the background notice "“name” finished — /resume to view".
- `ready`: refreshes the status line once your config has finished.

### Saved UI state

| state key (namespace `global`) | holds |
|---|---|
| `clanker.model` | the last `/model` choice |
| `clanker.theme` | the last `/theme` choice |
| `clanker.editor_mode` | `"vim"` or `"standard"` from `/vim` |
| `clanker.layout` | the last `/layout` name |
| `clanker.ui` | `{panes, current}`: the conversations shown, restored on reload |

Delete a key (`h.api.state.delete("clanker.theme")`) or the file
`<data>/state/clanker.theme.json` to forget a choice.

## The module's functions

Every piece is exported so a config can reuse it:

| function | what it is |
|---|---|
| `M.setup(opts)` / `M.reconfigure(opts)` | everything above / apply changed options only |
| `M.opts`, `M.default_text` | the current options / the built-in UI text |
| `M.providers()` | the provider table for `h.api.config.set` |
| `M.find_default(p)` / `M.pick_default(p)` | the first provider with a key (or nil / `"openai"`) |
| `M.themes()`, `M.theme_defs` | register the built-in themes / their definitions |
| `M.search_backend(choice)`, `M.web_tools(opts)` | the search backend in use / define `web_search` and `fetch_url` |
| `M.system_for(run)` | the system prompt for a run (`/system`, then `/prompt`, then `system_prompt`) |
| `M.format_attachments(msgs)` | the default attachment formatter |
| `M.fit_context(msgs, info)` | the default context strategy |
| `M.prepare(run, system)` | the messages for one request, through `run:context` (so `pre/post_context_assembly` hooks apply) |
| `M.assemble(run, msgs, system)` | what `M.prepare` passes as `assemble`: format attachments, then the context strategy |
| `M.turn(run)` | one model turn with tool rounds |
| `M.chat(run)` | the chat loop |
| `M.ensure(id)` / `M.open(id, {split})` / `M.show()` | start or adopt a loop / show a conversation / redraw the panes |
| `M.current`, `M.panes` | the focused conversation id / the ids shown |
| `M.configured_default()`, `M.current_model()` | the configured default model / the model in use |
| `M.default_header(info)`, `M.refresh_status()` | the status line / redraw it |
| `M.text_options()` | publish `text.*` options |
| `M.set_model(spec)`, `M.pick_model()` | switch model / model picker |
| `M.pick_run()`, `M.pick_theme()`, `M.pick_attachments()` | pickers |
| `M.toggle_tools(on?)`, `M.prompt_command()`, `M.status_text()` | `/tools`, `/prompt`, `/status` |
| `M.delete_run(target)` | `/delete` |
| `M.remind_handler()` | register the `remind` handler |
| `M.ui()`, `M.keymaps()` | the commands / the key mappings |
| `M.input_hook()`, `M.background_hook()`, `M.on_run_finished(run, info)` | the hooks above |
| `M.layouts`, `M.set_layout(name)`, `M.layout_names()` | layouts |

## Overriding pieces

```lua
-- tested with defaults
local d = require("clanker.defaults")
local api = h.api

-- a new command, and a replaced one
api.ui.command{ name = "hello", description = "Say hello", run = function() api.ui.notify("hello") end }
api.ui.command{ name = "quit", aliases = { "q" }, description = "Bye", run = api.ui.quit }
api.ui.remove_command("schedules")          -- drop a default command

-- rebind and unbind keys
api.keymap.set("*", "<F2>", "palette")
api.keymap.del("e", "<C-t>")

-- a different turn: no tools, one round
d.turn = function(run)
  return api.model.request{ run = run, system = d.system_for(run), messages = d.prepare(run) }
end

-- your own layout, then switch to it
d.layouts.wide = { "row", { pane = "chats", fill = 1 }, { "col", { pane = "header", size = 1 }, { pane = "input", size = "auto" } } }
d.set_layout("wide")

-- replace the background notice
d.on_run_finished = function(run, info) api.ui.notify(info.name .. " is done") end

local names = {}
for _, c in api.ui.commands() do names[c.name] = true end
assert(names.hello and not names.schedules)
```

`examples/minimal.lua` is the smallest useful config;
`examples/from-scratch.lua` builds a whole agent without the defaults.
