# 1. Getting started

[Manual index](../MANUAL.md) · next: [2. Providers and models](02-providers.md)

Clanker is a terminal chat client and an *agent harness*: the Rust program
runs a sandboxed Lua (Luau) interpreter, talks to model providers with your
own API keys, stores every conversation as an append-only file, fires durable
schedules, speaks MCP, and draws a terminal UI. Everything the agent *does*
(its chat loop, system prompt, tools, commands, keys, themes, screen layout)
is a Lua program called **the config**. The built-in config gives you a
complete chat app; your own config can change any part of it or replace all
of it.

Two promises hold for every config:

- **No code execution.** There is no shell, no process spawning (except the
  MCP servers *you* list in your config), no `io` library and no way to load
  new Lua code at runtime. The model can only call the tools your config
  defines.
- **Bring your own key.** Keys come from environment variables or a
  `secrets.toml` file next to the config. They are never written to the config,
  the conversation files or the state store, and no shipped tool can read them.

## Install

Download a pre-built release archive for Linux x86-64, macOS (Apple silicon
or Intel), or Windows x86-64 from GitHub Releases and verify its checksum in
`SHA256SUMS` — or build from source with a stable Rust toolchain
(`rustup update stable`) and a
C++ toolchain for the vendored Luau build: GCC or Clang on Linux, Xcode Command
Line Tools on macOS, or Visual Studio C++ Build Tools on Windows.

```
cargo build --locked --release
cp target/release/clanker target/release/clanker-ref-mcp ~/.local/bin/
```

`clanker` is the app. `clanker-ref-mcp` is a tiny reference MCP server used
by the tests and the MCP examples; you only need it if you follow
[the MCP guide](../MCP.md).

Clanker's Rust code forbids unsafe code (`#![forbid(unsafe_code)]`). The build
compiles the vendored Luau VM through `mlua`, so no separate Lua or Luau
installation is needed.

## First run

```
export OPENAI_API_KEY=sk-...     # or ANTHROPIC_API_KEY, or GEMINI_API_KEY
clanker
```

With no config file Clanker runs the built-in config, which picks the first
provider whose key is set (OpenAI, then Anthropic, then Gemini), or
`chatgpt` if you signed in with `clanker auth login chatgpt` (see
[Subscription OAuth](02-providers.md#subscription-oauth-openai-responses)).
Type a message and press **Enter**. Useful first keys:

| key | what it does |
|---|---|
| Enter | send (Alt+Enter, Shift+Enter or Ctrl+J add a line) |
| `/` | start a command; a menu with completion opens (`/help`, `/model`, ...) |
| Ctrl+P | command palette |
| F1 | help: every key and command |
| F2 / F3 / F4 | model picker / saved conversations / theme picker |
| Esc | interrupt the reply that is streaming |
| Ctrl+C | clear the draft, interrupt, or (pressed twice) quit |
| Ctrl+D | quit when the draft is empty |

When you quit, Clanker prints the conversation id and how to resume it
(`clanker --resume <id>`).

Any OpenAI-compatible server works too (Ollama, vLLM, llama.cpp, LM Studio,
OpenRouter, Groq, xAI, ...):

```
export OPENAI_BASE_URL=http://localhost:11434/v1 OPENAI_API_KEY=unused MODEL=llama3.1
clanker
```

`MODEL` (or `OPENAI_MODEL`) sets the default model of the built-in `openai`
provider. To turn on the `web_search` tool set one of `BRAVE_API_KEY`,
`TAVILY_API_KEY` or `SEARXNG_URL`; `fetch_url` (read one web page) is always
available.

## Where things live

| what | where |
|---|---|
| config file | `--config FILE`, else the platform config dir (`~/.config/clanker/init.lua` on Linux, `~/Library/Application Support/clanker/init.lua` on macOS, `%APPDATA%\clanker\config\init.lua` on Windows), else the built-in defaults |
| your Lua modules | `require("name")` loads `<config dir>/lua/name.lua` or `<config dir>/name.lua` (`.luau` works too; `a.b` means `a/b.lua`). Modules must stay inside the config dir. `clanker.*` modules are built in |
| secrets | environment variables first, then `<config dir>/secrets.toml` with flat `NAME = "value"` lines |
| data | `--data-dir DIR`, else the platform data dir (`~/.local/share/clanker` on Linux, `~/Library/Application Support/clanker` on macOS, `%APPDATA%\clanker\data` on Windows) |

The data directory holds:

```
runs/<id>/conversation.jsonl   every conversation, one JSON event per line, append-only
runs/<id>/meta.json            its name, timestamps, config hash, model, parent, shares
runs/<id>/state/<key>.json     run-scoped state (run:state())
runs/<id>/attachments/         large attachment contents (sidecar files)
state/<key>.json               h.api.state (the default namespace, "global")
state/<namespace>/<key>.json   other namespaces (h.api.state.ns)
state/model/<key>.json         the model's own notes (harness_state_set)
schedules.json                 every durable schedule, in one file
harness.jsonl                  harness-level events (schedules that belong to no run)
logs/harness.log               the harness log (h.api.log, MCP server stderr)
auth/<provider>.json           OAuth credentials (0700 dir, 0600 files; Rust-only)
auth/host_id                   persistent urn:uuid host ID for ChatGPT OAuth (0600)
```

All of these are plain files you can read, back up or delete. The file
formats are described in [18. CLI, headless mode and replay](18-cli.md#file-formats).

## Your own config

```
clanker --init                   # writes ~/.config/clanker/init.lua (never overwrites)
clanker --print-defaults         # print that same built-in init.lua
clanker --print-defaults=module  # print the clanker.defaults module it uses
```

The file `--init` writes is a working config:

```lua
-- tested
require("clanker.defaults").setup({
  -- system_prompt = "You are a helpful assistant.",
  -- max_rounds = 6,
  -- theme = "tokyonight",
})
```

From there you can pass options to `setup`, add things after it, or write an
agent from scratch. [3. The defaults](03-defaults.md) lists everything
`setup()` installs and how to change each piece.

## Hot reload and checking a config

Saving any file in the config directory reloads the config while Clanker runs
(the TUI watches the directory; `/reload` or the `reload` action does the
same by hand):

- a fresh Lua VM runs the new config, and the `ready` hook fires when it
  finishes; the `reload` hook then fires with `{generation, previous}`;
- conversations that are idle move to the new config; a run that is busy
  finishes its current turn on the old one;
- MCP servers attached again with the same name and transport keep running;
  servers the new config no longer attaches are stopped;
- keymaps, commands, panes and options are rebuilt from scratch (they belong
  to the config generation);
- **a config with an error is reported with its file and line, and the
  previous config keeps running.**

At startup a broken config falls back to the built-in defaults (with the
error shown) so you are never locked out. To check a config without starting
the UI:

```
clanker --check-config                    # the default config path
clanker --check-config --config my.lua    # exit code 2 on errors, 0 if OK
```

`--check-config` uses a throwaway data directory, so it never touches your
conversations.

## Upgrading

- **From 0.4**: the TOML config is gone; Lua is the only config format. Your
  0.4 `sessions/*.json` files are imported into `runs/` on first start (the
  originals are kept), and the old `byok-tui` data directory is still picked
  up.
- **From 0.11**: the data directory is migrated automatically on the first
  start (`schedules/` becomes `schedules.json`, `state/global/` moves to
  `state/`). A few Lua APIs changed; see
  [Migrating from 0.11](19-troubleshooting.md#migrating-from-011).
