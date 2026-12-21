# Writing a Clanker config

Clanker is a **harness**: the Rust core runs Luau, stores events, talks to
models and MCP servers, fires schedules and draws the TUI, but it has no agent
loop and no system prompt of its own. Your config — a Lua program — is the
agent. The built-in config (`clanker --print-defaults`) is just one such
program, built from the `clanker.defaults` module.

The full function reference is [API.md](API.md) (generated from the code and
checked by a test) and the complete manual, with a chapter per topic, is
[MANUAL.md](MANUAL.md). This page is the short guided tour.

## Where configs live

| What | Where |
|---|---|
| Config | `--config FILE`, else the platform config dir (`~/.config/clanker/init.lua` on Linux, `~/Library/Application Support/clanker/init.lua` on macOS, `%APPDATA%\clanker\config\init.lua` on Windows), else the built-in defaults |
| Your modules | `require("x")` loads `<config dir>/lua/x.lua` (or `<config dir>/x.lua`); `clanker.*` modules are built in |
| Secrets | environment variables, then `<config dir>/secrets.toml` (`NAME = "value"`) — read with `h.api.secret.get` |
| Data | `--data-dir`, else the platform data dir (`~/.local/share/clanker` on Linux, `~/Library/Application Support/clanker` on macOS, `%APPDATA%\clanker\data` on Windows): `runs/<id>/conversation.jsonl` + `meta.json` + `state/`, `state/` (default namespace; others in `state/<ns>/`), `schedules.json`, `harness.jsonl`, `logs/harness.log`, and `auth/` (Rust-only OAuth credentials). A v0.11 layout is migrated once on start |

Saving any file in the config directory hot-reloads: a fresh VM evaluates the
new config, idle loops move to it, busy runs finish their turn on the old one.
A config with an error is reported (file:line) and the previous one keeps
running. `clanker --check-config` loads a config against a throwaway data dir.

## Three ways to customise

**1. Options.** `clanker --init` writes the default `init.lua`:

```lua
require("clanker.defaults").setup({
  system_prompt = "You are a helpful assistant.",
  max_rounds = 6,                 -- model -> tool -> model trips per message
  theme = "tokyonight",
  search = "brave",               -- "brave" | "tavily" | "searxng" | false
  prompts = { pirate = "Answer like a pirate." },
})
```

**2. Extend.** Add to it after `setup()` — a tool, a key, a hook:

```lua
h.api.tool.define{
  name = "dice", description = "Roll an n-sided die",
  input_schema = { sides = { type = "integer", required = true } },
  handler = function(a) return tostring(math.random(1, a.sides)) end,
}
h.api.keymap.set("*", "<F5>", function() h.api.ui.notify("hello from F5") end, { desc = "hello" })
h.api.hook.on("pre_tool_call", function(call)
  if call.name == "fetch_url" and call.args.url:find("example.org") then
    return { cancel = "not that site" }
  end
end)
```

**3. Replace.** Write the agent yourself, without the defaults.
[examples/from-scratch.lua](../examples/from-scratch.lua) is a complete agent
(provider, tool, loop with tool rounds, input routing, UI) in under 50 lines;
it has only `/quit`, because nothing but what you write exists.
[examples/minimal.lua](../examples/minimal.lua) is the other end: the
defaults plus your provider and default model, a few lines.

## Defaults and overriding them

A config gets Clanker's defaults by calling
`require("clanker.defaults").setup(opts)` (the file `clanker --init` writes
does exactly that, and so does running with no config). Nothing is loaded
behind your back: a config that does not call `setup()` is a bare harness
(as [examples/from-scratch.lua](../examples/from-scratch.lua),
[parallel-chat.lua](../examples/parallel-chat.lua) and
[mcp-server.lua](../examples/mcp-server.lua) are, on purpose). `setup()`
registers the commands, palette entries, keymaps, themes, tools, the `remind`
handler, the chat loop and the `input` hook; **everything after it in your
file replaces or removes it**:

| to... | do |
|---|---|
| change an option | `setup{ theme = "nord", editor = "vim", max_rounds = 4, system_prompt = ..., search = "brave", prompts = {...} }` |
| replace a slash command | `h.api.ui.command{ name = "quit", ... }` (same name = replaced, never duplicated) |
| remove a slash command | `h.api.ui.remove_command("schedules")` |
| rebind or add a key | `h.api.keymap.set("e", "<C-t>", ...)` (same key = replaced) |
| unbind a default key | `h.api.keymap.del("e", "<C-n>")` (raises if it was not mapped) |
| change a theme | `h.api.ui.theme("nord", { accent = "#ff0000" })`; a new name adds one |
| replace a tool | `h.api.tool.define{ name = "fetch_url", ... }`, or `h.api.tool.remove("web_search")` |
| replace the reminder handler | `h.api.handler.register("remind", fn)` |
| add providers or change models | `h.api.config.set{ providers = { mine = {...}, openai = { models = {...} } }, default_model = "mine/m" }` merges over the defaults |

Calling `setup()` again (a shared module, a second layer) is safe: the first
call does the registering, later calls only apply the options they pass
(theme, editor, prompts, search, `providers`, `default_model`) and never
register anything twice or undo your overrides. Each piece is also exported
(`M.keymaps()`, `M.ui()`, `M.themes()`, `M.web_tools()`, `M.chat`, `M.turn`,
...) to build a mixture: call only the ones you want. To have your own agent
loop and the defaults' commands and themes, call the pieces you want
(`M.themes()`, `M.ui()`) instead of `setup()`, or replace the input hook.

**The default commands** (`/name` in the standard editor, `:name` in vim
mode; the full list with arguments is in
[the manual](manual/03-defaults.md#commands)): `/help` (`/?`, `/keys`),
`/palette` (`/menu`, `/commands`; hidden from the palette itself with
`palette = false`), `/model`, `/provider`, `/tools`, `/theme`, `/prompt`,
`/system`, `/new`, `/split`, `/close`, `/layout`, `/focus`, `/toggle`,
`/attachments` (`/att`), `/sessions` (`/history`), `/resume` (`/load`,
`/open`), `/rename`, `/delete`, `/retry`, `/clear`, `/status` (`/info`),
`/schedules`, `/reload`, `/vim`, `/quit` (`/exit`, `/q`). A command
can answer to several names: `h.api.ui.command{ name = "quit", aliases = { "exit", "q" }, ... }`, and `palette = false` keeps one out of the command palette (Ctrl+P and `/palette` still open it).
`/clear` starts a fresh conversation in the pane (conversations are
append-only; the old one stays in `/sessions`).

## The pieces

### Providers and models

```lua
h.api.config.set{
  providers = {
    openai = { kind = "openai", api_key_env = "OPENAI_API_KEY", models = { "gpt-4o-mini" } },
    claude = { kind = "anthropic", api_key_env = "ANTHROPIC_API_KEY", default_model = "claude-sonnet-4-5" },
    local_llm = { kind = "openai", base_url = "http://localhost:11434/v1", models = { "llama3.1" } },
  },
  default_model = "openai/gpt-4o-mini",
}
```

Keys are never written in the config: give `api_key_env` (or put the key in
`secrets.toml`). For OpenAI Responses endpoints (`kind = "openai-responses"`),
you can also use Rust-managed subscription OAuth: `auth = "chatgpt"` (built in;
sign in with `clanker auth login chatgpt`) or opt-in `auth = "grok-oauth"` with
`unofficial = true` (`clanker auth login grok --unofficial`). Lua inspects
non-secret sign-in metadata with `h.api.auth.status` / `h.api.auth.list`;
tokens are never exposed to Lua or the model. `h.api.model.request{...}`
streams one response and returns
`{text, tool_calls, provider, model, usage, error?, interrupted?, cancelled?,
stopped?}`; the loop decides what to do.

### Runs and loops

A **run** is a conversation with an append-only JSONL file. A **loop** is a
Lua task attached to a run:

```lua
local chat = h.api.loop.start(function(run)
  while true do
    local text = run:receive()          -- waits (run shows as idle)
    if not text then return end         -- run stopped
    run:user(text)
    local r = h.api.model.request{ run = run, messages = run:messages(), tools = true }
    for _, c in r.tool_calls do
      h.api.tool.call(c.name, c.arguments, { run = run, call_id = c.id, source = "model" })
    end
  end
end, { name = "chat" })
h.api.hook.on("input", function(text) chat:send(text) end)
```

Input from the TUI or `--headless`/`-x` goes through the `input` hook; the
config routes it. Many loops can run at once — see
[examples/parallel-chat.lua](../examples/parallel-chat.lua), where two agents
answer concurrently and one reads the other's conversation file, coordinating
through `h.api.state.lock`.

**Interruption** (Esc / Ctrl+C, `run:cancel()`) is immediate for model I/O:
the stream is dropped and a `model.interrupted` event records the partial
text. A tool call in flight is signalled (`h.api.cancel.requested()` turns
true) and gets a grace period (`cancel = { grace_ms = 2000 }`) to finish or
`h.api.cancel.report{ outcome = ... }` what it did; after that it is dropped.
`tool.call.interrupted` records the call id, name, arguments, what the
handler returned and the outcome (`unknown` unless reported), so nothing is
silently retried. An `on_interrupt` hook may return `{ content = ... }` to
change what the next turn sees, or `false` to hide the interruption.
`run:stop()` is the graceful stop: running work finishes, no new model
request starts, and the loop's `receive` returns nil.

**Hooks** run in priority order. A hook error is logged, recorded as an
`error` event, passed to `on_error` hooks and skipped; only a hook registered
with `{ fatal = true }` aborts (its run is stopped). Every transforming hook
point records what each handler did as a `hook.fired` event, so the event
file alone replays the run. `run:context{...}` (used by the defaults'
`M.prepare`) is the context-assembly point: `pre_context_assembly` /
`post_context_assembly` hooks wrap the `setup{ context = fn }` trimming.

### Tools

One registry holds Lua tools, MCP tools and the `harness_*` system tools.
Schemas are a small table DSL or raw JSON Schema; arguments are validated
before the handler runs; errors become `is_error` results the model sees.
`model_visible = false` keeps a tool for Lua (or `mcp-serve`) only. Hooks
`pre_tool_call` / `post_tool_call` can rewrite arguments, cancel a call, or
transform the result.

### Schedules and handlers

```lua
h.api.handler.register("remind", function(args, schedule)   -- schedule: {id, run, handler, late_ms, fired_at, ...}
  h.api.run.open(schedule.run):send("[reminder] " .. args.text)
end, { model_schedulable = true,
       description = "Wake this conversation up later",
       args_schema = { text = { type = "string", required = true } } })

h.api.schedule.add{ handler = "remind", ["in"] = 3600, args = { text = "stand up" }, run = chat }
```

Schedules live in `schedules.json` (written atomically): they survive restarts and fire late
(with `late_ms` recorded) if Clanker was closed. `model_schedulable` handlers
are what the model may schedule through `harness_schedule_add`. A schedule
whose handler disappeared after a reload is reported as an orphan and kept.

### System tools

`harness_time_now`, `harness_schedule_add/list/cancel`, `harness_handler_list`,
`harness_state_get/set`, `harness_run_list/read` are on by default. They are
scoped: the model cancels only schedules it created in its own run, reads
only its own run and runs shared with it (`run:share(other)`), and reads
state read-only, without secret-looking keys. Choose with

```lua
h.api.system_tools.configure{ all = false, time_now = true, schedule_add = true }
```

### State

`h.api.state` is durable JSON key/value storage (namespaced; `run:state()` is
per-run). `update` is an atomic read-modify-write; `lock` serialises any
critical section across every task and run.

### HTTP

`h.api.http` is the only network access Lua has: http/https to public
addresses (private, loopback, link-local and metadata ranges are refused, also
after redirects and DNS), with size and time caps from `config.http`. The
default `web_search` / `fetch_url` tools are written in Lua on top of it.

### The TUI

`h.api.ui` drives the terminal UI: slash commands (with static or dynamic
argument completion), keymaps, themes, the status line, notifications, which
runs are shown as panes, and pickers. In headless mode `h.api.ui.available`
is false and every call is a no-op, so one config serves both.

### Keymaps and Vim mode

Every key the TUI reacts to beyond plain typing is a mapping declared in Lua
with a Neovim-style API; the built-in config declares its own the same way
(`clanker --print-defaults=module`, `M.keymaps`).

```lua
local map = h.api.keymap.set
map("*", "<F5>", function(info) h.api.ui.notify("F5 in mode " .. info.mode) end, { desc = "hello" })
map("e", "<C-l>", "clear_input")                  -- standard editor only
map("n", "<leader>p", "palette", { desc = "commands" })
map({ "n", "v" }, "<C-d>", "scroll_down_half")
map("i", "jk", "<Esc>")                           -- keys, not remapped
map("n", "Q", "ggdG", { remap = true })           -- keys, remapped
h.api.keymap.del("n", "Q")
```

- **Modes**: `e` the standard editor (the default), and in Vim mode `n`
  normal, `i` insert, `v` visual, `c` the `:` command line; `t` the
  transcript cursor and `T` transcript visual (both editors); `p` every
  focused custom pane and `"pane:<mode>"` one custom pane mode; `"*"` is all
  except `pane:<mode>`, `"nv"` or `{"n", "v"}` several. Long names work too:
  `"standard"`, `"normal"`, `"insert"`, `"visual"`, `"cmdline"`,
  `"transcript"`, `"transcript_visual"`, `"pane"`.
- **Keys** use Vim notation: `<C-x>`, `<A-x>` (`<M-x>`), `<S-Tab>`, `<CR>`,
  `<Esc>`, `<Space>`, `<BS>`, `<Del>`, `<Up>`, `<PageDown>`, `<F1>`-`<F24>`,
  `<lt>`, `<leader>`, plain characters, and sequences of them (`gt`,
  `<leader>ff`).
- **Right-hand side**: a built-in action name (`h.api.ui.actions()` lists
  them), a Lua function (called with `{mode, lhs}`), or a key sequence that is
  replayed to the editor — not remapped unless `remap = true`. `action =
  false` forces a key sequence when it collides with an action name.
- **Sequences** resolve as in Vim: while the keys typed so far are the start
  of a longer mapping the editor waits up to `timeoutlen` ms (default 1000);
  then the longest complete mapping fires, or the keys are typed as if
  unmapped. A which-key popup lists the possible continuations while it
  waits. Keys that finish a Vim command already in progress (a count, `d`,
  `"a`, `f`) are never mapped, so `f<Space>` finds a space even with
  `<Space>` as leader.
- **Errors**: an unknown key, mode or action, or `unique = true` on an
  existing mapping, raises at the calling line (`init.lua:12: ...`).
  Mappings belong to the config generation, so a reload rebuilds them from
  scratch.

Options:

```lua
h.api.ui.set_option("leader", "<Space>")      -- set before the mappings that use it
h.api.ui.set_option("timeoutlen", 1000)
h.api.ui.set_option("which_key", true)
h.api.ui.set_option("vim.start_mode", "normal")  -- the default; or "insert"
h.api.ui.set_option("vim.cmdline_completion", "tab") -- or "auto": the : menu shows while typing
h.api.ui.set_option("editor.mode", "standard")  -- "vim" for modal editing
h.api.ui.set_option("clipboard", "osc52")       -- or "none": yanks stay in the registers
```

**Vim mode** is opt-in: `setup({ editor = "vim" })`,
`h.api.ui.set_option("editor.mode", "vim")`, or `/vim` at runtime (the choice
is remembered). [examples/vim.lua](../examples/vim.lua) is a complete setup.
The input box then has normal, insert, visual, visual-line and visual-block modes with a
mode badge in the footer (theme roles `mode_normal`, `mode_insert`,
`mode_visual`, `mode_command`; also `V-BLOCK` and `SEARCH`), a block cursor in normal mode and a bar in
insert mode:

- motions `h j k l w b e W B E 0 ^ $ gg G f t F T ; , + -` with counts (`j`/`k`
  keep the column across short lines);
- operators `d c y` with motions, doubled (`dd`, `3yy`) and text objects:
  words `iw aw iW aW`, quotes `i" a" i' a'` (and backticks), brackets
  `i( a( i[ a[ i{ a{ i< a<` (`b` = `(`, `B` = `{`);
- `x X D C s S Y p P J ~ r`, `u` and `Ctrl-r`, `.` repeat, `i a I A o O`;
- registers: unnamed, `"a`-`"z` (uppercase appends), `"0` last yank;
- **macros**: `qa` starts recording into register `a` (the footer shows
  `recording @a`), `q` stops; `@a` plays it, `3@a` plays it three times, `@@`
  repeats the last one. Macros live in the same registers as yanks: `"ap`
  shows the keys as text (`A!<Esc>j`), and yanking text into a register then
  `@a` plays it as keys. Replay goes through the normal key pipeline, so your
  mappings apply. A key that fails (a motion with nowhere to go, a search that
  misses, `j` on the last line) ends the run, so a macro that ends in `@a` is
  a loop that stops by itself; a runaway recursion is cut off after 100 000
  keys;
- **marks**: `ma`-`mz` set a mark; `` `a `` jumps to it exactly and `'a` to the
  first non-blank of its line; `` `` `` and `''` jump back to where the last
  jump started (`gg`, `G`, a mark jump, a search); `` `[ `] `` the last change,
  `` `< `> `` the last visual selection. Marks follow the text when you edit
  around them (a mark inside a deleted region moves to its start) and are
  cleared when the draft is sent. In the transcript (`<C-k>`), `m`, `` ` `` and
  `'` work the same and are anchored to their message;
- **visual block**: `<C-v>` selects a rectangle. `d x c s y` act on it,
  `D C` to the end of each line, `$` extends the block to every line's end,
  `I` and `A` type once and apply the text to every line when you press Esc
  (`I` skips lines shorter than the block, `A` pads them), `r{c}` replaces,
  `o`/`O` move to the other corner, `u U ~` change case. A block yank is a
  block register: `p`/`P` put it back as a block. (Pasting a block register
  over a selection pastes it as text.) `v`/`V` switch the selection kind;
- **search in the draft**: `/` and `?` (smart-case, wrapping), `n` and `N`; a
  miss says `pattern not found`;
- **`:` commands**: in vim mode commands are typed with `:` in normal mode,
  not `/`, and everywhere they are shown they read `:name` (the `:` menu,
  `:help`, the palette, which-key, notices; `h.api.ui.command_prefix()`
  gives Lua text the right prefix). `:theme nord`, `:model`, `:new`, `:q`
  quits, `:w` sends the draft. **`/commands` do not work in insert mode**:
  typing `/…` inserts text, there is no popup, and a message that starts with
  `/` (or `//`) is sent as typed; the `//` escape belongs to the standard
  editor. The `:` menu opens on **Tab** only, as in Neovim: Tab completes the
  first match and opens the menu, Tab / S-Tab cycle, typing narrows it or
  closes it, the first Esc closes the menu and the second leaves the line,
  Enter runs what is on the line. `:q<Enter>` never shows a popup. Set
  `vim.cmdline_completion = "auto"` for a list while you type. The standard
  editor's `/command` autocomplete is unchanged;
- **Enter**: in normal mode it sends (mapping `n <CR>`), in insert mode it
  inserts a newline, and `:w` sends. To make insert Enter send too, add
  `map("i", "<CR>", "submit")`; [examples/vim.lua](../examples/vim.lua) shows
  both variants. Vim starts in **normal mode** (`vim.start_mode`, default
  `"normal"`, also where it returns after a send); `k`/`j` on the first/last
  line walk the input history, Esc in normal mode interrupts a busy reply.

Default leader mappings: `<leader>m` model, `<leader>r` chats, `<leader>t`
theme, `<leader>n` new chat, `<leader>T` tools, `<leader>?` keys,
`<leader>q` quit; `gt`/`gT` panes, `<C-d>`/`<C-u>` half pages, `<C-e>`/`<C-y>`
lines, `<C-f>`/`<C-b>` pages, `[[`/`]]` transcript top/bottom.

### The transcript cursor

Selecting and copying is most useful on the conversation, not the draft, so
the transcript has its own Vim-style cursor in **both** editors. `<C-k>`
(action `focus_transcript`) gives it the keyboard; `i`, `a`, `q`, Enter,
`<C-j>` or `<C-k>` (`focus_input`) and Esc give it back. The focused pane gets
the `mode_transcript` border, the cursor line uses `cursor_line`, and the
footer badge reads `TRANSCRIPT` (or `T-VISUAL`, `T-V-LINE`, `T-V-BLOCK`,
`SEARCH`). While the cursor is in the transcript the view stays put as
replies stream in; the cursor is anchored to its message, so it also survives
streaming, resizes and theme changes.

- **Rows**: motions work on *display rows*, the wrapped lines you see, so
  `j` never jumps over half a paragraph. Header and meta rows (the speaker
  line, "… N more lines") are part of the motion space but are never yanked.
- **Motions** (with counts): `h j k l`, `w b e W B E`, `0 ^ $`, `gg G`,
  `f t F T ; ,` within a row, `H M L` (screen top/middle/bottom), `+ -`
  Enter, `{ }` paragraphs, `]m [m` messages, `]c [c` code blocks.
- **Marks**: `m{a-z}` sets a mark anchored to its message, `` `a `` and `'a`
  jump to it, `` `` `` and `''` return to where the last jump started.
- **Scrolling** keeps the cursor on screen: `<C-e> <C-y>` lines,
  `<C-d> <C-u>` half pages, `<C-f> <C-b>` pages.
- **Search**: `/` and `?` with incremental highlighting (Esc restores the
  cursor), `n N`, `*` `#` for the word under the cursor; smart-case (all
  lowercase = case-insensitive). Matches are found within a display row. Esc
  clears the highlight.
- **Visual**: `v` characters, `V` lines, `<C-v>` blocks, `o` swaps ends;
  text objects `iw aw iW aW`, quotes `i" a" i' a'`, brackets `i( a( i[ a[
  i{ a{`, `ip ap` paragraphs, `im am` the message, `ic ac` the code block
  (inside = the code, around = with its ``` fences).
- **Yank**: `y` in visual mode, `yy`, `Y`, `y{motion}` (`yj`, `y3w`, `yG`),
  `yim`, `yic`, `"ay` into a register. Soft-wrapped rows are joined back, UI
  chrome (gutters, code-box borders) is stripped, and a whole message or code
  block is copied from its original markdown. Yanks go to the registers the
  Vim input editor uses (`p` puts them in the draft; `paste` does it in the
  standard editor, `<C-y>` by default) and, with `clipboard = "osc52"` (the
  default), to the system clipboard through an OSC 52 escape sequence, which
  most terminals, tmux (`set -g set-clipboard on`) and SSH sessions support.
  Clanker never runs a clipboard program. A notice says what was copied.

Default mappings (in `clanker.defaults`, change them like any other):
`<C-k>` focus the transcript (`e n i`), `<A-y>`/`<A-c>` copy the last
message/code block without leaving the input, `<C-y>` paste (`e`); in `t`:
`i a q <CR> <C-j> <C-k>` back to the input, `]m [m ]c [c` jumps,
`<leader>y` copy message, `<leader>c` copy code block, `gt gT` panes. Actions:
`focus_transcript`, `focus_input`, `toggle_focus`, `next_message`,
`prev_message`, `next_code_block`, `prev_code_block`, `search_forward`,
`search_backward`, `yank_message`, `yank_code_block`, `paste`.

```lua
local map = h.api.keymap.set
map("n", "<Tab>", "toggle_focus")                 -- vim normal <-> transcript
map("t", "<Tab>", "toggle_focus")
map("t", "Y", "yank_message", { desc = "copy msg" }) -- Y copies the whole message
map("transcript", "s", "search_forward")
```

Mappings in `t`/`T` take priority over the built-in keys, so you can rebind
any of them; keys that finish a command in progress (`y` then `j`, `f` then a
character) are never mapped.

### Customizing UI text

The text around the editor is configurable. Nothing is hard-wired to the
defaults: the header, the input placeholder, the mode badges, the footer hints
and the welcome line all come from options and a function that your config
can replace. `{cmd}` in any of the strings is the command prefix of the
current editor (`:` in vim mode, `/` otherwise), and `h.api.ui.command_prefix()`
returns it for text you build in Lua.

**The header** (the status line at the top) is built by a function. The
default one shows `clanker`, the model, `tools on/off` and the conversation
name. Pass your own to `setup`; it gets `{ model, provider, name, run, tools,
panes }` and returns a string, a list of segments (`{ text, style, badge }`
tables or plain strings) or nil/false for an empty header:

```lua
require("clanker.defaults").setup{
  header = function(i)
    return {
      { text = " clanker ", style = "accent", badge = true },
      i.model and { text = i.model, style = "strong" } or { text = "no model set", style = "muted" },
      i.tools and { text = "tools", style = "success" } or "tools off",
    }
  end,
}
```

`model` is the model you configured: your `default_model`, the `-m` flag or
the last `/model` choice, or the model of the open conversation. When none is
configured it is nil, and the default header shows no model at all instead of
a placeholder. The header is refreshed once your whole config has run (the `ready` hook event), so setting `default_model` after `setup()` is shown
before the first message.

**Everything else** is `text.*` options (set with `h.api.ui.set_option`, or
through `setup{ text = {...} }`, which merges over `clanker.defaults`' own
`M.default_text`):

```lua
local ui = h.api.ui
ui.set_option("text.placeholder", {             -- the empty input's hint
  busy = "working… (Esc interrupts)",
  normal = "i to type · {cmd} for commands",
  insert = "Message · Esc, then Enter sends",
  standard = "Message, or {cmd} for commands",
})                                               -- or one string, or false
ui.set_option("text.badges", { normal = "NORM", insert = "INS", recording = "REC @{reg}" })
ui.set_option("text.hints", { { key = "<C-p>", desc = "commands" }, { key = "F1", desc = "help" } })
-- ui.set_option("text.hints", false)            -- no key hints at all
ui.set_option("text.welcome", "Hello! {cmd}help lists everything.")  -- or false
```

- `text.badges` keys: `normal insert visual v_line v_block command search
  transcript t_visual t_v_line t_v_block recording` (`{reg}` is the macro
  register). Unlisted ones keep their built-in label.
- `text.hints` replaces the footer and welcome hints, which by default are
  the `desc` of your key mappings; `false` hides them.
- `text.welcome` is the help line on the empty screen; the paragraph above it
  is `h.api.config.set{ ui = { welcome = "..." } }`.
- `text.*` options accept strings, `false` and tables of strings (bad values
  raise at the call). From a bare config set them the same way; without a
  value the built-in text is used.
- The Lua defaults write their own notices with `h.api.ui.command_prefix()`;
  do the same in yours.

### Replay

`clanker replay <run>` (or `h.api.replay(run)`) rebuilds a transcript and
statistics from the event file without running anything; `--events` prints
the recorded event sequence (normalized JSONL), `--raw` the file itself.
`h.api.replay` returns the same sequence as `events`. Every line carries the
`run_id` (older lines without it still read). Recording is configurable:

```lua
h.api.config.set{ record = { deltas = true, delta_ms = 250, delta_chars = 1000 } }
```

`model.delta` events keep the streamed text in batches (`deltas = false`
turns them off); replay and the transcript skip them.

## Sandbox

Configs run in a Luau sandbox: `coroutine`, `table`, `string`, `utf8`, `bit32`,
`math`, `buffer` and Luau's `os` (clock/date/time only). There is no `io`, no
`loadstring`/`load` of new code at runtime and no process spawning except the
MCP servers the config author attaches. File access is **off** by default:
`require` reads modules from the config directory, and `h.api.fs` works only
after the config opts in with `h.api.fs.allow{ roots = {...}, write? }`
(confined to those roots, symlinks resolved; `<data dir>/auth/` and
`<config dir>/secrets.toml` are always blocked even inside an allowed root;
nothing can be executed; see
[the security chapter](manual/16-files-http-security.md)). A memory cap
(`lua.memory_mb`) and a time-slice limit (`lua.timeout_ms` without yielding)
stop runaway scripts.
