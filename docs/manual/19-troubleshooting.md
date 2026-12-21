# 19. Troubleshooting, FAQ, limitations and migrating

[Manual index](../MANUAL.md) · previous: [18. Events, replay, storage and the CLI](18-cli.md) · next: [20. Editor support and the API reference](20-editor-and-reference.md)

## First checks

1. `clanker --check-config` (with `-c FILE` for another config) loads the
   config against a throwaway data directory and prints every error with
   `file:line`.
2. `/status` (defaults) shows the config, the model, whether a key is set,
   tools, search and the data directory.
3. The log is `<data>/logs/harness.log`; `clanker -x "..." --json` prints
   every event and notification, including debug messages.
4. `clanker replay last --events` shows exactly what a run recorded.

## Troubleshooting

**"no API key" / every reply is an error.** The provider's key variable is
not set in the environment Clanker runs in, or not in `secrets.toml` next
to the config. `h.api.model.list()` shows `has_key` per provider. Keys are
looked up by the provider's `api_key_env`.

**OAuth sign-in errors (`chatgpt` or `grok`).** Run `clanker auth status`
to verify sign-in state and expiry without printing tokens. For `chatgpt`
over SSH, run `clanker auth login chatgpt --port 1455` with
`ssh -L 1455:127.0.0.1:1455 ...`. For `grok`, both
`clanker auth login grok --unofficial` and `unofficial = true` in the Lua
provider table are required. `base_url` overrides are rejected for OAuth
providers because requests are host-pinned.

**"unknown model" or the wrong model answers.** `/model` (F2) lists what
the config knows; a bare model name resolves to the first provider that
lists it. `-m provider/model` picks one at start. A run remembers the model
it used last (`run:meta()`), and a resumed conversation keeps it.

**Input does nothing.** The config registered no `input` hook (a warning
says so). With the defaults this cannot happen; in your own config route
input with `h.api.hook.on("input", ...)`.

**A key does nothing, or does something else.** F1 lists every mapping by
mode. In Vim mode keys depend on the mode (`/` does not open commands in
insert mode; use `:` in normal mode). Mappings raise at the calling line
when the key or action is unknown. Terminals swallow some keys (Ctrl+S,
Ctrl+Q with flow control; Alt in some setups): map another.

**My edit had no effect.** A config with an error keeps the previous one
running and shows the error; fix it and save again. Hot reload builds a
fresh VM, so state kept in Lua variables is gone; keep it in `h.api.state`.

**The model says it cannot read files or run code.** That is by design: it
can only use the tools your config defines. To give it file access, opt in
and write tools ([16](16-files-http-security.md#file-access-opt-in)).

**`fetch_url` says "blocked".** The address is private, loopback or a
local name. That is the [HTTP guard](16-files-http-security.md#the-http-guard);
allow a network with `http.allow_cidrs` and use the IP address.

**`web_search` is missing.** No backend key is set (`BRAVE_API_KEY`,
`TAVILY_API_KEY` or `SEARXNG_URL`), or `setup{ search = false }`.

**A reminder never fired.** `/schedules` lists pending ones. A schedule
whose handler is no longer registered is an orphan (logged once, kept);
register the handler again. Headless runs exit when idle: use `--linger`.

**A tool call keeps "running" after Esc.** A Lua tool gets the
`cancel.grace_ms` period (default 2 s) to finish; long pure-Lua loops should
call `h.api.cancel.check()`. MCP servers decide themselves whether to stop.

**The conversation got too long.** The defaults trim old turns to fit the
context window and say `[n earlier messages omitted]`; tune the window
with the provider's `context_window(s)` or replace the strategy
([15](15-attachments-and-context.md#context-trimming)).

**The screen looks broken.** Use `glyphs = "ascii"` and `border = "ascii"`
for fonts without box drawing; `NO_COLOR=1` for monochrome; `--no-mouse` to
select text with the terminal. Inside tmux enable `set -g set-clipboard on`
for OSC 52 yanks.

**"Lua ran for more than 10.0s without yielding (lua.timeout_ms)".** A
loop in Lua never called an async function. Make it yield
(`h.api.time.sleep(0)`), check `h.api.cancel.check()`, split the work, or
raise `lua.timeout_ms`. Async functions (marked *async* in the reference)
work at the top level of the config and in any task: a loop, hook,
handler, tool, command callback or `h.api.spawn(function() ... end)`.

## FAQ

**Is there an agent loop built in?** No. `clanker.defaults` is a Lua
program that provides one ([3](03-defaults.md)); you can replace it
([14](14-tutorial-agent.md)).

**Can the model start programs, attach MCP servers or change my config?**
No. Only the config does those things.

**Where are my conversations?** `<data>/runs/`. `clanker --list-runs`
lists them, `clanker replay <id>` prints one, `-r <id>` resumes one.

**Can I use several providers at once?** Yes: configure them all and pick
per request (`model = "provider/model"`), per run (`/model`) or per agent
loop.

**Does a reminder survive a restart?** Yes: schedules are in
`schedules.json` and fire late (with `late_ms`) when Clanker starts again.

**Can two conversations run at the same time?** Yes, every loop is a task
([11](11-runs-and-models.md#parallel-runs)); `/split` shows two.

**How do I see what was actually sent to the model?** `clanker replay
<run> --events`: `model.request` lists the tools offered; the messages are
`h.api.replay(id).messages`, the same as the next turn uses.

**Can I edit a conversation?** Files are append-only by design.
`/clear` and `/new` start fresh ones; hooks can change what is sent
(`post_context_assembly`).

## Limitations

- **No code execution, by design**: no shell, interpreter or process tools,
  and Lua cannot add one.
- **No image input or output**: attachments and tool results are text;
  MCP image/audio content is shown as a placeholder.
- **MCP**: tools only (no resources, prompts, sampling, roots,
  elicitation, OAuth, legacy SSE); `mcp-serve` is stdio only; Clanker does
  not restart crashed servers by itself.
- **Token counts are estimates** (characters / 4) except the `usage`
  providers report.
- **Provider support**: OpenAI-compatible chat completions, OpenAI
  Responses API (`openai-responses`, including official ChatGPT OAuth and
  opt-in Grok OAuth), Anthropic Messages and Gemini; features beyond
  streaming text and tool calls
  (structured output, audio, provider-side tools) are not exposed.
- **One process owns a data directory**: two Clanker processes on the same
  data directory may both fire a schedule.
- **Terminal**: the TUI needs a terminal with Unicode or the ASCII options;
  the clipboard works through OSC 52 only.
- **Lua**: Luau without `io`, `os.execute`, `load`/`loadstring`, `debug`
  internals or native modules; a reload discards Lua variables.
- **Files are opt-in** and confined to the roots the config names.

## Migrating from 0.11

0.12 changes a few APIs and the storage layout. Most configs that only call
`require("clanker.defaults").setup{...}` need no change.

| 0.11 | 0.12 | what to do |
|---|---|---|
| `h.api.handler.register(name, function(ctx) ... ctx.args ... ctx.run end)` | handlers are `fn(args, schedule)` | use the first argument for the arguments and `schedule.run`, `schedule.late_ms`, ... from the second |
| `run:stop()` stopped the loop at once | `run:stop()` is graceful: the current reply and tools finish, no new request starts, `receive` returns nil | to stop **now** call `run:cancel()` first (`r:cancel(); r:stop(); r:wait()`) |
| a raising hook was logged | still logged and skipped, now also recorded (`error`, `hook.fired`) and passed to `on_error` | register with `{ fatal = true }` if an error must abort the run |
| `schedules/<id>.json` | `schedules.json` | automatic: on first start the files are merged and the directory is renamed `schedules.v011-migrated` |
| `state/global/<key>.json` | `state/<key>.json` | automatic: keys are moved (a key whose name already exists at the top level is left in `state/global/`) |
| `h.api.replay(q).events` was a count | `events` is the event list; `count` is the count | use `#r.events` or `r.count` |
| `harness_run_read` read any run | reads only the calling run and runs shared with it | `run:share(other)` or `loop.start{ share = {...} }` |
| `harness_schedule_cancel` cancelled any schedule | only schedules the model created in the calling run | — |
| `harness_state_get` read the model's notes | reads all of `state/` read-only (`key`, `ns/key`, `global/key`, `run/key`), hiding secret-like names | — |
| `schedule.add{ delay = n }` | also `["in"] = n` | optional |
| event lines had no `run_id`; `tool.call.interrupted` had `call_id`, `name`, `outcome` | every line has `run_id`; interrupted calls add `args` and `result`; new types `model.delta`, `schedule.registered`, `schedule.cancelled`, `hook.fired`, `error` | tools that read the JSONL should ignore unknown types; old files still read |
| `M.prepare` called `run:messages()` | `M.prepare` goes through `run:context` (with `M.assemble`) | if you replaced `M.prepare`, consider `run:context` so context hooks apply |

New in 0.12 (no action needed): `record` settings, `cancel.grace_ms` and
`h.api.cancel.report`, `on_error`, `pre/post_context_assembly`,
`on_interrupt` transform/suppress, `run:share`, `h.api.config.reload` and
`reload_diff`, `meta.json` `config_hash`/`model`/`parent`/`shared`,
`clanker replay --events`.

0.12.1 is a documentation and polish release: this manual, the generated
Luau type definitions ([20](20-editor-and-reference.md)), `run:set_meta{...}`
with a table, and `orphan` on schedule tables.

1.0.0 adds the OpenAI Responses API provider (`openai-responses`),
Rust-only subscription OAuth (`clanker auth login|status|logout`,
`h.api.auth.status`/`list`, built-in `chatgpt` provider, opt-in `grok-oauth`
with `--unofficial` / `unofficial = true`), and hard `h.api.fs` isolation
for `<data dir>/auth/` and `<config dir>/secrets.toml`.

## Upgrading from older versions

0.4's TOML config is gone; Lua is the only config format. 0.4
`sessions/*.json` are imported into runs on first start (originals kept,
recorded as `imported` events), and the pre-rename `byok-tui` data
directory is picked up once.
