# 11. Runs, loops and models

[Manual index](../MANUAL.md) · previous: [10. Layouts and panes](10-layouts-and-panes.md) · next: [12. Tools and schedules](12-tools-and-schedules.md)

The harness has no agent loop of its own. A **run** is one conversation: an
append-only event file `runs/<id>/conversation.jsonl` plus `meta.json`. A
**loop** is a Lua function running as a task attached to a run; it waits for
input, calls the model, calls tools and decides what happens next. Many runs
can be live at once.

## A loop in twenty lines

```lua
-- tested headless
-- inputs: hello
-- mock: Hi there!
h.api.config.set{
  providers = { mock = { kind = "openai", base_url = h.api.secret.get("OPENAI_BASE_URL"),
                         api_key_env = "OPENAI_API_KEY", models = { "m1" } } },
  default_model = "mock/m1",
}
local chat = h.api.loop.start(function(run)
  while true do
    local text, extra = run:receive()           -- waits; nil once the run is stopped
    if not text then return end
    run:user(text, "user", { attachments = extra and extra.attachments })
    local r = h.api.model.request{ run = run, system = "Be brief.", messages = run:messages() }
    if r.error then run:note("model error: " .. r.error, "error") end
    assert(r.text == "Hi there!" and r.provider == "mock" and r.model == "m1")
  end
end, { name = "chat" })
h.api.hook.on("input", function(text, info)
  chat:send(text, { attachments = info.attachments })
end)
```

Input from the TUI, `--headless` stdin lines and `-x` prompts all arrive at
the `input` hook as `text, info` (`info = { source = "tui" | "headless",
pane?, attachments? }`); the config routes it to a run. Without an `input`
hook input is ignored (with a warning).

## Starting and opening runs

`h.api.loop.start(fn, opts)` (or `h.api.loop.start{ fn = fn, ... }`) starts
`fn(run)` as the loop of a run and returns the run object:

| option | meaning |
|---|---|
| `name` | the run's name (default `"New run"`) |
| `run` | attach to an existing run (id, id prefix, name, `"last"` or a run object) instead of creating one; its history is kept |
| `takeover` | with `run`: replace a loop that is already live (otherwise that is an error) |
| `meta` | custom fields for `meta.json` (`run:meta()` returns them) |
| `parent` | the run that started this one (default: the current task's run; `false` for none); recorded in `meta.json` |
| `share` | a list of runs this run's model may read with `harness_run_read` (see [Sharing](#sharing-runs-between-models)) |

`run_start(run)` fires when the loop starts; `run_end(run, reason)` when it
ends, with `reason` `"returned"`, `"stopped"`, `"shutdown"` or
`"error: ..."` (also recorded as `run.stopped`). A loop that raises is
reported, recorded as an `error` event, and the run is stopped; the file
stays.

Other entry points:

| function | returns |
|---|---|
| `h.api.run.list()` | every saved run: `{ id, name, created, updated, status, active }`, most recently updated first |
| `h.api.run.open(q)` | a run object by exact id, unique id prefix, exact name or `"last"` (the most recently updated); raises if nothing matches or a prefix is ambiguous |
| `h.api.run.current()` | the run of the current task (a loop, a tool called by it, a hook fired in it), or nil |
| `h.api.run.active()` | runs with a live loop |
| `h.api.run.delete(q)` | delete a run's directory (stops its loop first) |

Run ids look like `20261210-142233-1a2b` (local time plus a random suffix).
Methods work as `run:m(x)` and `run.m(x)`.

## The run object

| method | does |
|---|---|
| `run:receive()` | *async* the next queued input: `text, extra`; nil when the run is stopped. The run shows as idle while it waits; after handling a message it fires `run_finished(run, {id, name})` |
| `run:send(text, extra?)` | queue input (as if typed); `extra` comes back from `receive` |
| `run:user(text, source?, {attachments?})` | append a `user.message` event |
| `run:note(text, level?)` | append a visible `notice` (`info`, `warn`, `error`); never sent to the model |
| `run:append(name, data)` | append a `custom` event with your name and JSON data |
| `run:events{since?, types?}` | events from the file as `{ v, seq, ts, run_id, type, data }`; `since` is a sequence number, `types` a list of type names |
| `run:messages{tools?}` | the conversation as chat messages (below) |
| `run:context{system?, tools?, assemble?}` | *async* the context-assembly point ([15](15-attachments-and-context.md#context-assembly)) |
| `run:meta()` | `{ id, name, created, updated, status, active, config_hash?, parent?, model_used?, shared, ...custom }` |
| `run:set_meta(key, value)` or `run:set_meta{ key = value, ... }` | rename (`name`) or set custom fields; `set_meta(key, nil)` removes one; `id`, `created`, `updated`, `status`, `active`, `config_hash`, `parent`, `model_used` and `shared` are read-only |
| `run:state()` | a state handle stored in `runs/<id>/state/` ([State](#run-state)) |
| `run:status()` | `"idle"`, `"busy"` or `"stopped"` |
| `run:usage()` | token totals `{ input, output }` |
| `run:share(other)`, `run:unshare(other)`, `run:shared()` | see [Sharing](#sharing-runs-between-models) |
| `run:cancel()`, `run:stop()`, `run:wait()` | see below |

### Messages

`run:messages()` rebuilds the provider-neutral chat history from the event
file, the same way replay does:

```text
{ role = "user", content = "hi", attachments? = { { kind, name, content, lines, size } } }
{ role = "assistant", content = "...", tool_calls? = { { id, name, arguments, signature? } } }
{ role = "tool", content = "...", tool_call_id = "call1", name = "dice" }
```

An interrupted reply is the partial text plus `[interrupted by the user]`;
an interrupted tool call becomes a tool message describing the outcome
(unless an `on_interrupt` hook changed or suppressed it). With
`{ tools = false }` tool calls and results are left out.
`h.api.model.messages_from_events(events, include_tools?)` does the same for
an event list.

### Run state

`run:state()` has the same methods as `h.api.state` (`get`, `set`, `delete`,
`keys`, `update`, `lock`) and lives in `runs/<id>/state/<key>.json`, so it is
deleted with the run. The model can read it (read-only) as `run/<key>` with
`harness_state_get`.

## Stopping and cancelling

There are two ways to stop work, and they are different:

| | `run:cancel()` (Esc, Ctrl+C) | `run:stop()` |
|---|---|---|
| model stream in flight | dropped now; `model.interrupted` records the partial text | finishes normally |
| tool call in flight | signalled; gets `cancel.grace_ms` (default 2000) to finish, then dropped; `tool.call.interrupted` | finishes normally |
| next model request | allowed (the loop decides) | refused: `h.api.model.request` returns `{ stopped = true, error = "run stopped" }` |
| `run:receive()` | unaffected | returns nil, so a normal loop ends |
| the run | ready for the next message | stopped (`run.stopped`, `run_end`); the file stays |

`run:wait()` (*async*) waits until the loop has ended. To end a run *now*:
`run:cancel(); run:stop(); run:wait()`.

A cancelled tool sees `h.api.cancel.requested()` become true during the
grace period and can wrap up, return a result, or say what it did with
`h.api.cancel.report(...)`; see
[12. Tools](12-tools-and-schedules.md#cancellation-and-partial-outcomes).
Nothing is retried or compensated: what happened is recorded and the
`on_interrupt` hook ([13](13-hooks.md#on_interrupt)) decides what the next
turn sees.

## Parallel runs

Every loop is its own task, so runs stream concurrently. Coordinate through
files and locks, never shared Lua variables you mutate from two loops
without a lock:

```lua
-- tested
local function bump()
  return h.api.state.update("round", function(n) return (n or 0) + 1 end)  -- atomic
end
h.api.spawn(function()
  h.api.state.lock("report", function()          -- one task at a time, across runs
    bump()
  end)
end)
```

[examples/parallel-chat.lua](../../examples/parallel-chat.lua) runs two
agents on two runs; one reads the other's conversation file after each
round. The TUI shows several runs with `h.api.ui.show({ id1, id2 })`
(`/split` in the defaults).

### Background runs

A run does not need to be on screen. Start a loop, `send` it work and
listen for `run_finished`:

```lua
-- tested
local bg = h.api.loop.start(function(run)
  local text = run:receive()
  if text then run:note("got " .. text) end
end, { name = "background job" })
h.api.hook.on("run_finished", function(run, info)
  if info.id == bg.id then h.api.log.info(info.name .. " finished") end
end)
bg:send("work")
```

## Sharing runs between models

By default the `harness_run_read` system tool reads only the calling run.
`run:share(other)` lets this run's model read `other` too (recorded in
`meta.json` as `shared`), `run:unshare(other)` takes it back, `run:shared()`
lists the ids. `h.api.loop.start(fn, { share = { other } })` does it at
start. `harness_run_list` lists every run but marks which are `readable`.

## `h.api.model.request`

```lua
local r = h.api.model.request{
  model = "openai/gpt-4o-mini",  -- "provider/model", "provider", a bare model, or nil: the run's model, then the default
  messages = run:messages(),     -- required
  system = "You are ...",        -- the system prompt
  tools = true,                  -- true: every model-visible tool; a list of names; nil/false: none
  temperature = 0.2, max_tokens = 1024,
  run = run,                     -- default: the current task's run; false: don't record
}
```

It is *async* (call it from a task). It streams the reply to the frontend,
fires `pre_model_request` (may rewrite or cancel the request) and
`post_model_response` (may rewrite the response), and, when attached to a
run, records `model.request`, `model.delta` batches (per the `record`
settings), and `model.response` (or `model.interrupted` / `model.error`).
The result:

| field | meaning |
|---|---|
| `text` | the reply text (after `post_model_response` hooks) |
| `tool_calls` | `{ { id, name, arguments } }`; your loop calls them |
| `provider`, `model` | who answered |
| `usage` | `{ input, output }` tokens |
| `error` | set when the request failed (HTTP error, no key, unknown model) |
| `interrupted` | true when `run:cancel()` cut it short (`text` is the partial reply) |
| `cancelled` | true when a `pre_model_request` hook cancelled it |
| `stopped` | true when the run was asked to stop |

A request never raises for provider errors; check `r.error`. A turn with
tool rounds:

```lua
-- tested headless
-- inputs: roll
-- mock: tool dice {"sides":6} | You rolled it.
h.api.config.set{
  providers = { mock = { kind = "openai", base_url = h.api.secret.get("OPENAI_BASE_URL"),
                         api_key_env = "OPENAI_API_KEY", models = { "m1" } } },
  default_model = "mock/m1",
}
h.api.tool.define{ name = "dice", description = "Roll a die",
  input_schema = { sides = { type = "integer", required = true } },
  handler = function(a) return tostring(math.min(a.sides, 4)) end }
local function turn(run)
  for _ = 1, 4 do                                   -- at most 4 rounds
    local r = h.api.model.request{ run = run, messages = run:messages(), tools = true }
    if r.error or r.interrupted or #r.tool_calls == 0 then return r end
    for _, c in r.tool_calls do
      h.api.tool.call(c.name, c.arguments, { run = run, call_id = c.id, source = "model" })
    end
  end
end
local chat = h.api.loop.start(function(run)
  while true do
    local text = run:receive()
    if not text then return end
    run:user(text)
    local r = turn(run)
    assert(r.text == "You rolled it.")
  end
end)
h.api.hook.on("input", function(text) chat:send(text) end)
```

### The other model functions

| function | returns |
|---|---|
| `h.api.model.list()` | providers: `{ name, kind, base_url, models, default_model, has_key }` |
| `h.api.model.resolve(spec?)` | `"provider/model"` for a spec, or raises |
| `h.api.model.default()` | the default `"provider/model"`, or nil |
| `h.api.model.context_window(spec?)` | `{ limit, reserve, source, provider, model }` ([2](02-providers.md#context-windows)) |
| `h.api.model.messages_from_events(events, include_tools?)` | messages from an event list |

Which model a run uses: the `model` passed to the request, else the model
recorded for the run (`run:set_meta{ model = "p/m" }`, which the defaults'
`/model` does), else `default_model`. `meta.json` records the last model
that answered (`run:meta().model_used`).
