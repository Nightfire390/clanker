# 18. Events, replay, storage and the command line

[Manual index](../MANUAL.md) · previous: [17. MCP](17-mcp.md) · next: [19. Troubleshooting, limitations and migrating](19-troubleshooting.md)

## The event log

Every run is `runs/<id>/conversation.jsonl`: one JSON object per line,
**only ever appended**. Each line is an event:

```json
{"data":{"source":"","text":"hi"},"run_id":"20261210-173852-59a7","seq":2,"ts":1796904532492,"type":"user.message","v":1}
```

| field | meaning |
|---|---|
| `v` | event format version (1) |
| `seq` | sequence number in the file, from 1 |
| `ts` | unix time in milliseconds |
| `run_id` | the run the event belongs to (lines written before 0.12 have none; they still read) |
| `type` | the event type (below) |
| `data` | the type's fields |

Unknown types (from newer versions or other tools) are kept verbatim when
read, so nothing is lost.

### Every event type

| type | `data` fields | written when |
|---|---|---|
| `run.created` | `name`, `meta` | a loop started a new run |
| `run.resumed` | `generation` | a loop attached to an existing run |
| `run.stopped` | `reason` (`returned`, `stopped`, `shutdown`, `error: ...`) | the loop ended |
| `user.message` | `text`, `source`, `attachments?` (`{kind, name, size, lines, content? \| file?, meta?}`) | `run:user` |
| `model.request` | `provider`, `model`, `messages` (count), `tools` (names offered) | a request started |
| `model.delta` | `text` (a batch of streamed text) | while streaming, if `record.deltas` (every `record.delta_ms` or `record.delta_chars`) |
| `model.response` | `provider`, `model`, `text`, `tool_calls` (`{id, name, args, signature?}`), `usage` (`{input, output}`), `original?` (`{text, tool_calls}` before a `post_model_response` rewrite) | the reply finished |
| `model.interrupted` | `provider`, `model`, `partial`, `reason` | `run:cancel()` during the stream |
| `model.error` | `provider`, `model`, `error` | the request failed |
| `tool.call` | `call_id`, `name`, `args`, `source`, `original?` (`{name, args}` before a `pre_tool_call` rewrite) | a tool is about to run |
| `tool.result` | `call_id`, `name`, `content`, `is_error`, `original?` (`{content, is_error}` before a `post_tool_call` rewrite) | it returned |
| `tool.call.interrupted` | `call_id`, `name`, `outcome` (`unknown`, `not_started` or what was reported), `args`, `result?` (`{content, is_error, data?, reported?}`) | it was cancelled |
| `server_tool.call` | `id`, `name`, `kind`, `summary?`, `status`, `phase` (`start`, `update`, `done`), `display?`, `hidden?` | a hosted server-side tool started, reported input or finished (display only; never sent to the model) |
| `schedule.registered` | `schedule_id`, `handler`, `due` (unix ms), `every_ms?`, `args`, `source` (`config` / `model`) | a schedule was added |
| `schedule.cancelled` | `schedule_id`, `handler`, `by` (`config` / `model`) | a schedule was cancelled |
| `schedule.fired` | `schedule_id`, `handler`, `late_ms`, `args` | a schedule of this run fired |
| `hook.fired` | `event`, `hook_id`, `priority`, `effect` (`transformed`, `cancelled`, `no-op`, `error`), `before?`, `after?`, `error?`, `fatal?` | a handler ran at a transforming hook point ([13](13-hooks.md#what-is-recorded-hookfired)) |
| `error` | `source`, `message`, `fatal?` | a hook, tool, loop or task failed in this run |
| `notice` | `text`, `level` | `run:note` |
| `custom` | `name`, `data` | `run:append(name, data)` (the defaults write `context.trimmed`) |
| `imported` | `from`, `id` | a run converted from a v0.4 session |

Schedules that belong to no run record `schedule.registered` and
`schedule.cancelled` in `<data>/harness.jsonl` (same line format, empty
`run_id`).

## Replay

```
clanker replay <run>            # a readable transcript plus a summary line
clanker replay <run> --events   # the event sequence, one normalized JSON object per line
clanker replay <run> --raw      # the file exactly as stored
```

`<run>` is an id, a unique id prefix, a name or `last`. From Lua,
`h.api.replay(run)` returns `{ run, count, events, stats, transcript,
messages }`:

```lua
-- tested
h.api.loop.start(function(run)
  run:user("hello")
  run:note("a note")
  local r = h.api.replay(run.id)
  assert(r.count == 3 and r.events[2].type == "user.message" and r.events[2].run_id == run.id)
  assert(r.stats.user_messages == 1 and r.messages[1].content == "hello")
  assert(r.transcript:find("hello", 1, true))
end)
```

- `events`: the recorded sequence itself (`{ v, seq, ts, run_id, type,
  data }`), in file order;
- `stats`: counts (`events`, `user_messages`, `model_responses`,
  `model_interrupted`, `model_errors`, `tool_calls`, `tool_results`,
  `tool_interrupted`, `schedules_fired`, `schedules_registered`,
  `schedules_cancelled`, `hooks_fired`, `errors`, `deltas`, `resumes`,
  `unknown`);
- `transcript`: the text `clanker replay` prints;
- `messages`: the chat history as the next turn would see it.

**Fidelity.** Replay reads the file and nothing else: no model request, no
tool call, no hook runs. It is faithful because everything that shaped a
run is an event: hook rewrites are stored as `hook.fired` (and in
`original` fields), interruptions with their outcome and the
`on_interrupt` effect (matched by `target_seq`), schedule firings, errors
and resumes. So `h.api.replay(id).messages` equals what `run:messages()`
returns for the live run, `--events` round-trips every event (including
`schedule.fired` and `tool.call.interrupted`) field for field, and
re-serialising a file reproduces it byte for byte. `model.delta` batches
are kept for inspection but skipped by the transcript and the messages.

## Storage

The data directory (`--data-dir`, else `~/.local/share/clanker` on Linux,
`~/Library/Application Support/clanker` on macOS, or
`%APPDATA%\clanker\data` on Windows):

```text
runs/<id>/conversation.jsonl   the event log (append-only)
runs/<id>/meta.json            run metadata
runs/<id>/state/<key>.json     run:state()
runs/<id>/attachments/         attachment contents over 8 KiB: <fnv64 hash>-<length>.txt
state/<key>.json               h.api.state (the default namespace, "global")
state/<namespace>/<key>.json   h.api.state.ns(namespace); state/model/ is the model's notes
schedules.json                 every pending schedule
harness.jsonl                  harness-level events (schedules without a run)
logs/harness.log               the log (h.api.log, MCP server stderr)
auth/<provider>.json           OAuth credentials (0700 dir, 0600 files; Rust-only)
auth/host_id                   persistent urn:uuid host ID for ChatGPT OAuth (0600)
```

### File formats

**meta.json**:

```json
{
  "id": "20261210-173852-59a7",
  "name": "hi",
  "created": 1796904532490,
  "updated": 1796904533971,
  "fields": { "model": "openai/gpt-4o", "system": "..." },
  "config_hash": "a6173f864fa50951",
  "model": "openai/mock",
  "parent": "20261210-170000-0001",
  "shared": ["20261209-120000-abcd"]
}
```

`fields` are the config's (`run:set_meta`); `config_hash` is an FNV-1a
hash of the config source that created the run; `model` the last
`provider/model` that answered (`run:meta().model_used`); `parent` and
`shared` are present when set.

**schedules.json** (rewritten atomically, temp file + rename):

```json
{
  "version": 1,
  "schedules": [
    { "id": "s-20261210-180000-1a2b", "handler": "remind", "due": 1796906400000,
      "args": { "text": "stretch" }, "run": "20261210-173852-59a7",
      "created": 1796904600000, "source": "model", "fired": 0 }
  ]
}
```

(`every_ms` is present for recurring schedules.) **State** files hold one
JSON value each. All JSON writes are atomic.

## The command line

```
clanker [OPTIONS] [COMMAND]
```

| flag | meaning |
|---|---|
| `-c, --config <FILE>` | the config (default `~/.config/clanker/init.lua` on Linux, `~/Library/Application Support/clanker/init.lua` on macOS, `%APPDATA%\clanker\config\init.lua` on Windows; else the built-in defaults) |
| `--data-dir <DIR>` | the data directory |
| `--init` | write the default `init.lua` to the config path and exit |
| `--print-defaults[=module]` | print the built-in `init.lua`, or the `clanker.defaults` module, and exit |
| `--api-docs` | print the Lua API reference (docs/API.md) and exit |
| `--api-types` | print the Luau type definitions (docs/clanker.d.luau) for luau-lsp and exit ([20](20-editor-and-reference.md)) |
| `--check-config` | load the config against a throwaway data dir, report errors, exit non-zero on errors |
| `--list-runs` | list saved runs and exit |
| `-p, --provider <P>` | passed to the config (`h.api.config.cli().provider`): provider to start with |
| `-m, --model <M>` | passed to the config: model to start with |
| `-r, --resume <RUN>` | passed to the config: run to open (id, prefix, name or `last`) |
| `--no-tools` | passed to the config: start with tools off |
| `--no-mouse` | don't capture the mouse (keeps the terminal's own selection) |
| `--headless` | no TUI: stdin lines are input, streamed text goes to stdout |
| `-x, --exec <TEXT>` | headless: send this input (repeatable); implies `--headless` |
| `--json` | headless: print every frontend event as a JSON line |
| `--linger <SECS>` | headless: stay this long after going idle (lets schedules fire) |
| `-h, --help`, `-V, --version` | help, version |

| command | meaning |
|---|---|
| `clanker mcp-serve [-c FILE] [--data-dir DIR]` | serve the config's tools over MCP stdio ([17](17-mcp.md)) |
| `clanker replay <RUN> [--events \| --raw] [-c FILE] [--data-dir DIR]` | print a run ([Replay](#replay)) |
| `clanker auth login <PROVIDER> [--port N] [--unofficial]` | sign in with subscription OAuth (`chatgpt`, or `grok --unofficial`); prints URL/code without spawning a browser |
| `clanker auth status [PROVIDER]` | show OAuth sign-in status (email, expiry, refresh; never prints tokens) |
| `clanker auth logout <PROVIDER \| all>` | revoke refresh token (best-effort) and delete local OAuth credentials |
| `clanker help [COMMAND]` | help |

`-p`, `-m`, `-r` and `--no-tools` mean nothing to the harness itself: the
config reads them with `h.api.config.cli()` (`{ provider?, model?, resume?,
no_tools, exec }`), and the defaults honour them.

### Headless mode

`--headless` (or `-x`) runs the same harness without the TUI. Input lines
(each `-x`, then stdin until EOF) go to the `input` hook once the config is
ready; Clanker exits when the input is exhausted and nothing is busy, queued
or due (after `--linger` seconds, if given). Streamed text goes to stdout;
notices, tool calls (`[tool] name {args}`), results, interruptions and
schedule firings to stderr. The exit code is 1 if an error was logged, else
0. `h.mode` is `"headless"` and `h.api.ui.available` is false.

With `--json` stdout carries one JSON object per frontend event instead:

```text
{"kind":"ready","config":"built-in defaults","generation":1}
{"kind":"idle","idle":false,"seen":1}
{"kind":"run_status","run":"20261210-173852-59a7","name":"New chat","status":"busy","activity":"starting"}
{"kind":"event","run":"20261210-173852-59a7","event":{"data":{"source":"","text":"hi"},"run_id":"20261210-173852-59a7","seq":2,"ts":1796904532492,"type":"user.message","v":1}}
{"kind":"delta","run":"20261210-173852-59a7","text":"## "}
{"kind":"notify","level":"warn","text":"..."}
{"kind":"idle","idle":true,"seen":1}
{"kind":"exit"}
```

| `kind` | fields |
|---|---|
| `ready` | `config`, `generation`: the config loaded (again after each reload) |
| `event` | `run`, `event`: an event appended to a run file (as above) |
| `delta` | `run`, `text`: streamed text (not persisted as such) |
| `run_status` | `run`, `name`, `status` (`idle`, `busy`, `stopped`), `activity` |
| `notify` | `level` (`debug`, `info`, `warn`, `error`), `text` |
| `idle` | `idle`, `seen`: whether the harness is idle, and how many inputs it has processed |
| `ui`, `completions`, `preview`, `mcp_reply` | TUI and MCP plumbing |
| `exit` | the harness is exiting |
