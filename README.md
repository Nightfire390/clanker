# Clanker

A **Lua-extensible, bring-your-own-key agent harness** for the terminal, in
safe Rust (`#![forbid(unsafe_code)]`). Version 0.12.1.

The Rust core is a harness: it runs a sandboxed Luau VM, streams from model
providers (OpenAI-compatible, Anthropic, Gemini), keeps every conversation as
an append-only JSONL event file, fires durable schedules, speaks MCP in both
directions and draws a TUI. **The agent itself is a Lua program** — the chat
loop, prompts, tools, slash commands, keys, themes and status line all come
from the config. The built-in config gives you a familiar chat app; replace
any part of it, or all of it.

**No code execution.** There is no shell or code-running tool, and Lua has
no primitive to add one: no `io`, no `os.execute`, no runtime `load`, no
process spawning except MCP servers the config *author* attaches. **File
access is opt-in**: off by default, and when a config calls
`h.api.fs.allow{ roots = {...} }` it gets read (and, with `write = true`,
write) access inside those directories only, symlinks resolved; the model
sees files only through tools the config defines. Network access from Lua
goes through one guarded HTTP client (public addresses only, size/time caps).
Keys stay in the environment or `secrets.toml`, never in config or state, and
no shipped tool can read them.

![chat](docs/screen-chat.png)

## Install

```
cargo build --release            # Rust 1.85+
cp target/release/clanker ~/.local/bin/
```

## Use

```
export OPENAI_API_KEY=...        # and/or ANTHROPIC_API_KEY, GEMINI_API_KEY
clanker                          # TUI with the built-in config
clanker -x "Summarise https://example.com"        # headless, one message
echo "hi" | clanker --headless --json             # every harness event as JSON
clanker --list-runs                               # saved conversations
clanker replay last                               # transcript, no re-execution (--events: event sequence)
clanker --init                                    # write ~/.config/clanker/init.lua to edit
clanker mcp-serve --config examples/mcp-server.lua   # serve Lua tools over MCP stdio
```

`OPENAI_BASE_URL` + `MODEL` point the default config at any OpenAI-compatible
server (Ollama, vLLM, OpenRouter, ...). `BRAVE_API_KEY`, `TAVILY_API_KEY` or
`SEARXNG_URL` turn on `web_search`; `fetch_url` is always available.

The default TUI: **Enter** sends, **Alt/Shift+Enter** newline, **/** commands
with completion, **Ctrl+P** palette, **F1** help, **F2** model, **F3** chats,
**F4** theme (live preview), **Ctrl+T** tools on/off, **Esc** interrupts,
**/split** opens a second conversation beside the first (both can stream at
once), **Alt+←/→** switch panes; a long paste becomes an attachment chip
(`/attachments` lists them). **Layouts and panes** are Lua: rows and columns of
built-in panes (chats, input, header, footer) and your own panes and floats
with lists, gauges and tables (`/layout`, `/focus`, `/toggle`); see
[examples/layout.lua](examples/layout.lua). The model can set reminders: it schedules
the config's `remind` handler with `harness_schedule_add`, and the reminder
wakes the conversation later — even after a restart.

**Vim mode** (opt-in): `/vim`, or `setup({ editor = "vim" })` in your
config, gives the input box normal/insert/visual/visual-block modes, motions,
operators, text objects, registers, macros (`qa`, `@a`), marks, undo/redo, `.`
repeat, `/` search and a `:` command line (`:theme nord`, `:q`; Tab opens the
menu). In vim mode commands are `:commands` (there are no `/commands` in insert
mode), Enter sends from normal mode and adds a line in insert mode, and Vim
starts in normal mode. Every key, in either editor, is a
Neovim-style mapping you can change from Lua:
`h.api.keymap.set("n", "<leader>ff", "palette", { desc = "commands" })` — with
`<leader>` (default Space), multi-key sequences, `timeoutlen` and a which-key
popup. See [the Vim chapter](docs/manual/05-vim.md),
[keymaps](docs/manual/07-keymaps.md) and [examples/vim.lua](examples/vim.lua).

**Transcript cursor** (any editor): **Ctrl+K** gives the keyboard to the
transcript, with a Vim-style cursor over the conversation: `hjkl w b e 0 $ gg
G` with counts, `f/t`, `H M L`, `{ }`, `]m [m` messages, `]c [c` code blocks,
`/ ? n N * #` search, `v V Ctrl-v` visual modes and `y yy Y yim yic` yanks.
Yanks go to the registers the Vim input editor uses and to your system
clipboard through OSC 52 (works over SSH; `clipboard = "none"` turns it off),
copied as the original markdown without the UI chrome. `i`, `q`, Enter or Esc
return to the input. Keys are mappings in modes `t`/`T`; see
[the transcript chapter](docs/manual/06-transcript.md).

| | |
|---|---|
| ![reminder](docs/screen-reminder.png) | ![parallel](docs/screen-parallel.png) |
| A model-scheduled reminder firing 5 s later | Two runs streaming in parallel |
| ![theme picker](docs/screen-theme-picker.png) | ![tokyonight](docs/screen-theme-tokyonight.png) |
| F4 theme picker (a Lua `h.api.ui.pick`) | `/theme tokyonight` |
| ![vim normal](docs/screen-vim-normal.png) | ![which-key](docs/screen-vim-whichkey.png) |
| `/vim on`: starts in NORMAL; mode badge and a visual selection (`v e`) | `<Space>` pressed: which-key lists the leader mappings |
| ![vim block](docs/screen-vim-block.png) | ![vim recording](docs/screen-vim-recording.png) |
| `<C-v> j j l l`: visual block (`I` `A` `c` `d` `y` `r`) | `qa`: recording into a register, shown in the footer |
| ![vim cmdline](docs/screen-vim-cmdline.png) | |
| `:t` then Tab: the `:` menu opens on Tab only | |
| ![transcript cursor](docs/screen-transcript-cursor.png) | ![transcript visual](docs/screen-transcript-visual.png) |
| Ctrl+K: the transcript cursor, `[c` jumped to a code block | `V j j`: a line selection in the transcript, ready for `y` |
| ![transcript search](docs/screen-transcript-search.png) | ![layout](docs/screen-layout.png) |
| `/mock`, Enter, `n`: search matches highlighted | `examples/layout.lua`: Lua panes in a sidebar, ASCII borders and glyphs |

Text captures: [docs/screen-chat.txt](docs/screen-chat.txt),
[screen-ui.txt](docs/screen-ui.txt) (slash menu, palette, help, picker),
[screen-reminder.txt](docs/screen-reminder.txt),
[screen-parallel.txt](docs/screen-parallel.txt),
[screen-transcript.txt](docs/screen-transcript.txt),
[screen-layout.txt](docs/screen-layout.txt) and a headless session with
its replay in [docs/headless.txt](docs/headless.txt). All are produced by
[docs/capture.sh](docs/capture.sh) from the release binary running the
**built-in default config** against a local mock model
([examples/mock_server.rs](examples/mock_server.rs)), so no key is needed to
reproduce them.

## Configure

A config is a Lua program. The smallest useful one — a whole agent with a
provider, a tool, a chat loop and input routing — is
[examples/from-scratch.lua](examples/from-scratch.lua) (under 50 lines, no
defaults, so it has only `/quit`). The other end is
[examples/minimal.lua](examples/minimal.lua): `require("clanker.defaults").setup()`
gives you every command, menu, theme and key, and anything after it overrides
or removes them ([the defaults chapter](docs/manual/03-defaults.md)). To
tweak the built-in agent:

```lua
-- ~/.config/clanker/init.lua
require("clanker.defaults").setup({ theme = "tokyonight", max_rounds = 4 })

h.api.tool.define{
  name = "dice", description = "Roll an n-sided die",
  input_schema = { sides = { type = "integer", required = true } },
  handler = function(a) return tostring(math.random(1, a.sides)) end,
}
```

Edits hot-reload. Read on:

- **[The manual](docs/MANUAL.md)** — twenty chapters, from the first run to
  writing your own agent: providers, the defaults, the TUI and Vim mode,
  keymaps, options, themes, layouts and panes, runs and models, tools and
  schedules, hooks (every payload), a tutorial agent, attachments and
  context, files and the security model, MCP, the event log and replay, the
  CLI, troubleshooting and migrating. Its examples are run by the tests.
- [docs/API.md](docs/API.md) — every `h.api` function with its Luau type,
  errors and a runnable example per section. Generated by
  `clanker --api-docs`; a test walks the live `h` table so it cannot drift.
- [docs/clanker.d.luau](docs/clanker.d.luau) — the same API as Luau type
  definitions (`clanker --api-types`) for completion and type checking with
  luau-lsp ([editor setup](docs/manual/20-editor-and-reference.md)).
- [docs/CONFIG.md](docs/CONFIG.md) — the configuration guide on one page.
- [docs/MCP.md](docs/MCP.md) — attaching MCP servers (stdio/HTTP) and
  `clanker mcp-serve`.
- `clanker --print-defaults` / `--print-defaults=module` — the built-in config
  and the `clanker.defaults` module it uses.

Examples: [minimal.lua](examples/minimal.lua) (defaults + your provider),
[from-scratch.lua](examples/from-scratch.lua) (a whole agent, no defaults),
[parallel-chat.lua](examples/parallel-chat.lua) (two agents answering
concurrently; one reads the other's conversation file; coordination through
`h.api.state.lock`), [mcp-server.lua](examples/mcp-server.lua) (a Lua-defined
MCP server), [mcp-client.lua](examples/mcp-client.lua) (attaching an MCP
server: tool allowlist, on/off, crash recovery, a remote HTTP server with a
token from the environment), [vim.lua](examples/vim.lua) (Vim editing,
mappings and the transcript cursor), [layout.lua](examples/layout.lua) (a
custom screen: layout tree, Lua panes, a float, ASCII borders),
[files.lua](examples/files.lua) (opt-in, read-only file access: the model
reads your notes, and `:attach` attaches files).

## Design in one paragraph

`h.api` is the whole surface: `config`, `secret`, `state` (namespaces,
atomic `update`, cross-run `lock`), `time`, `json`, `util`, `spawn`,
`cancel`, `http`, `hook`, `model`, `loop`/`run`, `tool`, `mcp`,
`handler`/`schedule`, `system_tools`, `replay`, `ui`, `keymap`, `log`. Every
conversation is `runs/<id>/conversation.jsonl`, typed events that are only
ever appended, with hook effects recorded so replay re-runs nothing;
interruption is cooperative and recorded (`model.interrupted`,
`tool.call.interrupted` with the tool's reported outcome, or `unknown`),
never silently retried. Schedules live in `schedules.json` and fire late
after downtime; a schedule whose handler vanished is kept as an orphan.
Hot reload builds a fresh VM per generation; runs on the old generation
finish their turn first. Headless mode is the same harness with a different
frontend, which is how the tests drive it.

## Upgrading

From 0.11: the data directory is migrated on the first start, and a few API
calls changed; see
[Migrating from 0.11](docs/manual/19-troubleshooting.md#migrating-from-011).

From 0.4: the TOML config is gone; Lua is the only config format. Your v0.4
`sessions/*.json` are imported into runs on first start (the originals are
kept), and the pre-rename `byok-tui` data directory is still picked up.

## Development

```
cargo test                                  # unit, integration, conformance and docs tests
cargo clippy --all-targets -- -D warnings   # clean
cargo fmt --check
docs/capture.sh                             # regenerate the captures
cargo run -- --api-docs > docs/API.md       # regenerate the reference
cargo run -- --api-types > docs/clanker.d.luau
```

The integration test drives a mock model and the reference MCP server
(`clanker-ref-mcp`) through an interrupted tool call, a model-scheduled
wakeup, a restart, the resumed run and a replay of the result. The docs tests
run every API example and `-- tested` manual block, check that every
command, option, hook, event type and CLI flag is documented, and resolve
every internal link.
