# 8. Options, settings and UI text

[Manual index](../MANUAL.md) · previous: [7. Keymaps](07-keymaps.md) · next: [9. Themes](09-themes.md)

Clanker has two kinds of knobs:

- **UI options**, set with `h.api.ui.set_option(name, value)`: the editor,
  keys, borders, glyphs, clipboard and UI text;
- **harness settings**, merged with `h.api.config.set{...}`: providers, the
  default model, the HTTP policy, Lua limits and a few frontend settings.

## UI options

| option | default | values |
|---|---|---|
| `editor.mode` | `"standard"` | `"standard"` (also `"emacs"`, `"default"`) or `"vim"` |
| `vim.start_mode` | `"normal"` | `"normal"` or `"insert"`: the mode vim starts in and returns to after a send |
| `vim.cmdline_completion` | `"tab"` | `"tab"` (the `:` menu opens on Tab) or `"auto"` (it shows while you type) |
| `text.placeholder` | built in | see [UI text](#ui-text) |
| `text.welcome` | built in | see [UI text](#ui-text) |
| `text.hints` | built in | see [UI text](#ui-text) |
| `text.badges` | built in | see [UI text](#ui-text) |
| `text.attachment` | `"{name} · {lines} lines · {size}"` | the attachment chip label |
| `text.server_tool` | `"◆ {label} · {name}{args} · {status}"` | template for hosted server-side tool calls, or `false` to hide them ([02](02-providers.md#seeing-and-customising-server-side-tool-calls)) |
| `text.server_tool_label` | `"server"` | the `{label}` marking a tool call as run on the provider's servers |
| `attach.paste_threshold` | `2000` | a bracketed paste longer than this many characters becomes an attachment (0: never by size) |
| `attach.paste_lines` | `40` | a bracketed paste with more lines than this becomes an attachment (0: never by lines) |
| `timeoutlen` | `1000` | ms (0–10000) to wait for the next key of a partial mapping |
| `leader` | `"<Space>"` | what `<leader>` expands to in mappings defined after it is set |
| `which_key` | `true` | show the pending-mappings popup |
| `border` | `"rounded"` | `"rounded"`, `"plain"`, `"double"`, `"thick"`, `"ascii"` or `"none"`: the input, chat panes, custom panes and floats (a pane's own `border` wins) |
| `glyphs` | `"unicode"` | `"unicode"` or `"ascii"`: ASCII stand-ins for box drawing, spinners, markers and arrows everywhere on screen |
| `clipboard` | `"osc52"` | `"osc52"` (the system clipboard through the terminal) or `"none"` |

```lua
-- tested
local ui = h.api.ui
ui.set_option("border", "double")
ui.set_option("glyphs", "ascii")
ui.set_option("clipboard", "none")
ui.set_option("attach.paste_lines", 100)
assert(ui.get_option("border") == "double")
assert(ui.get_option("timeoutlen") == 1000)               -- its default when unset
local names = {}
for _, o in ui.options() do names[o.name] = o.default end  -- {name, default, description}
assert(names["editor.mode"] == "standard")
assert(not pcall(ui.set_option, "border", "wavy"))       -- bad values raise
assert(not pcall(ui.set_option, "no.such.option", 1))
```

Options are per config generation (a reload starts from the defaults
again); the defaults save `editor.mode` in the state key
`clanker.editor_mode` so `/vim` survives restarts.

## UI text

`{cmd}` in any of these strings is the command prefix of the current editor
(`:` in vim mode, `/` otherwise); `h.api.ui.command_prefix()` returns it for
text you build in Lua.

| option | value |
|---|---|
| `text.placeholder` | the empty input's hint: a string, `false`, or a table with `busy`, `normal`, `insert`, `standard` |
| `text.badges` | mode labels: `normal`, `insert`, `visual`, `v_line`, `v_block`, `command`, `search`, `transcript`, `t_visual`, `t_v_line`, `t_v_block`, `recording` (`{reg}` is the register), `pane` (`{MODE}`/`{mode}` is a focused pane's keymap mode, `{title}` its title). Unlisted ones keep the built-in label |
| `text.hints` | the footer and welcome key hints: `false` hides them; a list of `{key = "<C-p>", desc = "commands"}` replaces them. Default: the `desc` of your mappings |
| `text.welcome` | the help line on the empty screen: a string or `false` |
| `text.attachment` | the chip label: `{name}`, `{kind}`, `{lines}`, `{size}`, `{n}` (its number) |

The defaults set these from `setup{ text = {...} }`, merged key by key over
`M.default_text` (`placeholder` and `badges` merge per entry).

```lua
-- tested
local ui = h.api.ui
ui.set_option("text.placeholder", {
  busy = "working… (Esc interrupts)",
  normal = "i to type · {cmd} for commands",
  insert = "Message · Esc, then Enter sends",
  standard = "Message, or {cmd} for commands",
})                                               -- or one string, or false
ui.set_option("text.badges", { normal = "NORM", insert = "INS", recording = "REC @{reg}", pane = "[{title}]" })
ui.set_option("text.hints", { { key = "<C-p>", desc = "commands" }, { key = "F1", desc = "help" } })
ui.set_option("text.welcome", "Hello! {cmd}help lists everything.")
ui.set_option("text.attachment", "#{n} {name} ({kind}, {size})")
h.api.config.set{ ui = { welcome = "The paragraph above the welcome line." } }
```

### The status line (header)

`h.api.ui.status(segments)` sets the status line: a list of plain strings or
`{text, style?, badge?}` tables (`badge = true` draws it as a filled block).
The styles are `accent`, `muted` (`dim`), `success` (`ok`), `warning`
(`warn`), `error`, `user`, `assistant`, `tool` and `strong`. With the
defaults, pass `header` to `setup`:

```lua
-- tested
require("clanker.defaults").setup{
  header = function(i)   -- i = {model, provider, name, run, tools, panes}
    return {
      { text = " clanker ", style = "accent", badge = true },
      i.model and { text = i.model, style = "strong" } or { text = "no model set", style = "muted" },
      i.tools and { text = "tools", style = "success" } or "tools off",
    }
  end,
}
```

`model` is the model you configured (your `default_model`, `-m`, the last
`/model` choice, or the open conversation's model); with nothing configured
it is nil. The header is refreshed when the `ready` hook fires (after your
whole config has run).

## Harness settings (`h.api.config.set`)

`h.api.config.set(tbl)` deep-merges `tbl` into the settings (tables merge,
other values replace, `false` removes a table entry). Unknown keys raise.

| setting | default | meaning |
|---|---|---|
| `providers` | `{}` (the defaults add four: `openai`, `anthropic`, `gemini`, `chatgpt`) | [2. Providers](02-providers.md) |
| `default_model` | nil | a model spec |
| `http.timeout_secs` | `15` | per request of `h.api.http.*` |
| `http.max_bytes` | `2000000` | largest response body read |
| `http.max_chars` | `20000` | characters of page text `h.api.http.fetch` returns |
| `http.allow_cidrs` | `{}` | exceptions to the private-address block, e.g. `{"198.18.0.0/15"}` for a fake-IP DNS proxy |
| `lua.timeout_ms` | `10000` (50–600000) | how long Lua may run without yielding before it is stopped |
| `lua.memory_mb` | `64` (8–4096) | the VM's memory cap (256 MB until the first `config.set`) |
| `record.deltas` | `true` | record streamed text in the run file as `model.delta` events (batched); `false` keeps only the final `model.response` |
| `record.delta_ms` | `250` | flush a delta batch at least this often (ms) |
| `record.delta_chars` | `1000` | ... or when it reaches this many characters |
| `cancel.grace_ms` | `2000` | how long a cancelled tool may finish cooperatively before it is dropped (MCP tools: at most 500) |
| `ui.input_max_rows` | `8` | rows the input grows to |
| `ui.tool_preview_lines` | `6` | lines of a tool result shown in the transcript |
| `ui.welcome` | the built-in paragraph | the paragraph on the empty screen |

Mouse capture is not a setting: use `--no-mouse`.

```lua
-- tested
h.api.config.set{
  http = { timeout_secs = 30, max_chars = 40000 },
  lua = { timeout_ms = 20000 },
  record = { deltas = false },
  cancel = { grace_ms = 5000 },
  ui = { input_max_rows = 12, tool_preview_lines = 3 },
}
assert(h.api.config.get("record.delta_ms") == 250)       -- defaults are filled in
assert(h.api.config.get("http.max_chars") == 40000)
assert(h.api.config.get("http.max_bytes") == 2000000)   -- untouched defaults stay
assert(h.api.config.get().lua.timeout_ms == 20000)
assert(not pcall(h.api.config.set, { htttp = {} }))      -- unknown keys raise
```

## Facts about the running config

| function | returns |
|---|---|
| `h.api.config.get(path?)` | the merged settings, or one dotted path; keys and header values are shown as `***` |
| `h.api.config.cli()` | the command line: `{provider?, model?, resume?, no_tools, exec}` (`exec` is true when `-x` prompts were given) |
| `h.api.config.dir()` | the config directory (`require` and `secrets.toml` root) |
| `h.api.config.data_dir()` | the data directory |
| `h.api.config.source()` | the config file path, or `"<defaults>"` |
| `h.api.config.generation()` | the VM generation (1, then +1 per reload) |
| `h.api.config.reload()` | ask for a hot reload (as if the file was saved); it runs after the current task yields, and raises if a reload is already running |
| `h.api.config.reload_diff()` | after a reload, `{added, removed, changed}` tool names compared with the previous generation (nil in generation 1); also logged as `tools after reload: +a -b ~c` and passed to the `reload` hook as `info.tools` |
| `h.api.config.reloading()` | true while a hot reload is evaluating the new config |
| `h.api.ui.available` | true in the TUI; false in headless, `mcp-serve` and `--check-config`, where every `h.api.ui` function is a harmless no-op |

```lua
-- tested
local cli = h.api.config.cli()
assert(cli.no_tools == false and cli.exec == false and cli.model == nil)
assert(h.api.config.generation() == 1 and h.api.config.reloading() == false)
assert(h.api.config.reload_diff() == nil)   -- no reload yet
assert(type(h.api.config.dir()) == "string" and type(h.api.config.data_dir()) == "string")
assert(type(h.api.config.source()) == "string")
assert(h.api.ui.available == true)   -- this snippet runs in the TUI
```
