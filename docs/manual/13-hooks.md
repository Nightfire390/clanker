# 13. Hooks

[Manual index](../MANUAL.md) · previous: [12. Tools and schedules](12-tools-and-schedules.md) · next: [14. Tutorial: an agent from scratch](14-tutorial-agent.md)

A hook is a Lua function the harness calls at a named point. Some points
only **observe** (the return value is ignored); **transforming** points let
a handler rewrite or cancel what happens, and every such effect is recorded
in the run's file so [replay](18-cli.md#replay) never re-runs hooks.

```lua
local id = h.api.hook.on("pre_tool_call", function(call) return nil end, { priority = 10, fatal = false })
h.api.hook.off(id)
```

| function | does |
|---|---|
| `h.api.hook.on(event, fn, { priority?, fatal? })` | register; returns an id. `register` is an alias |
| `h.api.hook.off(id)` | remove |
| `h.api.hook.list()` | `{ id, event, priority, fatal }` for every handler |
| `h.api.hook.emit(event, ...)` | *async* call every handler of `event` (your own events too) |
| `h.api.hook.events` | the list of core event names |

Event names are 1..64 letters, digits, `_`, `.` or `-`; any name works, so
configs can define their own events and `emit` them.

## Order, errors and `fatal`

- Handlers run **highest priority first** (default 0), then in registration
  order. At a transforming point each handler sees the value the previous
  one returned; the first that cancels ends the chain.
- A handler that **raises** is logged, recorded as an `error` event (source
  `hook:<event>`) and a `hook.fired` with effect `error`, passed to
  `on_error` hooks, and **skipped**: the chain goes on.
- A handler registered with `fatal = true` that raises **aborts**: its run
  is stopped and cancelled, and the error propagates to the caller (a
  failing fatal `pre_tool_call` makes the call an error result and ends the
  turn).
- Hooks belong to the config generation: a reload starts with none.
- Hooks are tasks: they may call async functions, start loops and add
  schedules.

## Every event

| event | arguments | return value |
|---|---|---|
| `input` | `text, info` | ignored |
| `run_start` | `run` | ignored |
| `run_end` | `run, reason` | ignored |
| `run_finished` | `run, { id, name }` | ignored |
| `pre_model_request` | `request` | nil keep · table replace · `false` / `{ cancel = reason }` cancel |
| `post_model_response` | `response, request` | nil keep · table replace |
| `pre_tool_call` | `call` | nil keep · table replace · `false` / `{ cancel = reason }` cancel |
| `post_tool_call` | `result, call` | nil keep · string or table replace |
| `server_tool_call` | `ev` = `{id, name, kind, summary, status, phase, run?}` | nil keep · string or `{ display = "..." }` replace the line · `{ hidden = true }` hide it |
| `pre_context_assembly` | `info` | nil keep · table replace |
| `post_context_assembly` | `messages, info` | nil keep · list replace |
| `on_interrupt` | `info` | nil keep · table (new `content`) · `false` / `{ cancel = true }` suppress |
| `on_error` | `info` | ignored |
| `schedule_fire` | `schedule` | ignored |
| `pre_attach` | `attachment` | nil keep · table replace · `false` / `{ cancel = reason }` refuse |
| `post_attach` | `attachment` | ignored |
| `reload` | `info` | ignored |
| `ready` | — | ignored |
| `shutdown` | — | ignored |

Returning nil after **changing the payload table in place** counts as a
transformation too (and is recorded as one).

### `input`

`text` is what the user submitted; `info = { source, pane?, attachments? }`
with `source` `"tui"` or `"headless"`, `pane` the run id of the focused
conversation pane (TUI), and `attachments` the pending attachments
(`{ id, kind, name, content, size, lines, meta }`), which are cleared from
the input. Every config that takes input registers one; the defaults route
it to the focused conversation.

### `run_start`, `run_end`, `run_finished`

`run_start(run)` fires when a loop starts, `run_end(run, reason)` after it
ended (`reason`: `"returned"`, `"stopped"`, `"shutdown"`, `"error: ..."`).
`run_finished(run, { id, name })` fires when a loop's `run:receive()` is
called again after handling a message, i.e. the run went idle after a
reply; the defaults use it for "“name” finished" notices.

### `pre_model_request`

`request` is the table given to `h.api.model.request`: `{ model?, messages,
system?, tools?, temperature?, max_tokens?, run? }`. Return a modified
table to change it (e.g. a different `model`, an extra system line), or
cancel: the request returns `{ cancelled = true, error = reason, text = "",
tool_calls = {} }` and nothing is sent.

```lua
-- tested
h.api.hook.on("pre_model_request", function(req)
  req.system = (req.system or "") .. "\nToday is " .. os.date("%A") .. "."
  if #req.messages > 200 then return { cancel = "conversation too long" } end
  return req
end)
```

### `post_model_response`

`response = { text, tool_calls, provider, model, usage, ... }` after the
stream finished; `request` is the request. Return a table with a changed
`text` or `tool_calls` (e.g. remove a tool call you never want to run).
The rewritten values are what the loop receives and what `model.response`
records; the provider's answer is kept in the event's `original`.

### `pre_tool_call` and `post_tool_call`

`call = { name, args, call_id, source, run? }` for **every** call: from the
model, from Lua (`h.api.tool.call`) and from MCP clients (`source =
"mcp-client"`). Return the table with changed `name`/`args` to rewrite it
(the `tool.call` event records what ran, plus `original`), or cancel: the
handler does not run and the result is an error `cancelled by hook:
<reason>` that the model sees.

`post_tool_call(result, call)` gets `result = { content, is_error, data? }`;
return a string (new content) or a table (`content`, `is_error`) to replace
it. `tool.result` records the replacement plus `original`.

```lua
-- tested
h.api.tool.define{ name = "shout", description = "Echo", input_schema = { text = { type = "string", required = true } },
  handler = function(a) return a.text end }
h.api.hook.on("pre_tool_call", function(call)
  if call.name == "shout" then call.args.text = call.args.text:upper(); return call end
end)
h.api.hook.on("post_tool_call", function(result, call)
  if call.name == "shout" then return result.content .. "!" end
end)
h.api.loop.start(function(run)
  local r = h.api.tool.call("shout", { text = "hi" }, { run = run, call_id = "c1" })
  assert(r.content == "HI!")
  local evs = run:events{ types = { "hook.fired", "tool.call", "tool.result" } }
  assert(evs[1].type == "hook.fired" and evs[1].data.effect == "transformed")
  assert(evs[2].type == "tool.call" and evs[2].data.original.args.text == "hi")
  assert(evs[4].type == "tool.result" and evs[4].data.original.content == "HI")
end)
```

### `server_tool_call`

Fires for each hosted tool the provider runs on its own servers (Responses
API `server_tools`, see [02](02-providers.md#seeing-and-customising-server-side-tool-calls)),
when it starts, when its input arrives and when it finishes (`phase` is
`start`, `update` or `done`). It cannot cancel anything: the provider already
ran the tool. Return a string or `{ display = "..." }` to replace the
transcript line for that update, or `{ hidden = true }` to hide it. Each
handler's effect is recorded as `hook.fired`.

### `pre_context_assembly` and `post_context_assembly`

Fired by `run:context{...}` ([15](15-attachments-and-context.md#context-assembly)).
`info = { run, tools, system }` (`tools`: whether tool messages are
included) before the messages are built; return a table to change it.
`post_context_assembly(messages, info)` gets the final list (after the
`assemble` function, e.g. trimming); return a new list to replace it.

### `on_interrupt`

Fires when a model reply or a tool call is interrupted, with
`info = { kind, run, content, target_seq, ... }`:

| `kind` | extra fields |
|---|---|
| `"model"` | `partial` (the text that streamed), `outcome = "interrupted"` |
| `"tool"` | `tool`, `call_id`, `args`, `outcome` (`"unknown"` or what the handler reported), `result?` |

`content` is what the next turn will see (`partial` + `[interrupted by the
user]`, or `[tool call interrupted: outcome unknown]`). Return `{ content =
"..." }` to change it, or `false` (or `{ cancel = true }`) to hide the
interruption from the model altogether. `target_seq` is the sequence number
of the `model.interrupted` / `tool.call.interrupted` event; the hook's
effect is recorded against it, so replay and `run:messages()` show the same
thing the live run saw.

```lua
-- tested
h.api.hook.on("on_interrupt", function(info)
  if info.kind == "tool" and info.outcome == "unknown" then
    return { content = "[" .. info.tool .. " was stopped; its effects are unknown. Ask before retrying.]" }
  end
end)
```

### `on_error`

`info = { source, message, fatal, run? }` for every recorded error:
`source` is `hook:<event>`, `tool:<name>` (a Lua tool that returned or
raised an error), `loop <run id>`, `model:<provider>/<model>` (a failed
model request), or the name of a failed task. A failing `on_error`
handler is logged but not reported to `on_error` again.

### `schedule_fire`

`schedule` is the schedule table (as `h.api.schedule.get`) plus
`schedule_id`, `late_ms` and `fired_at`; it fires just before the handler.

### `pre_attach` and `post_attach`

`attachment = { kind, name, content, meta }` before it is added (paste,
`h.api.attach.add`); return a table to change it or `false` / `{ cancel =
reason }` to refuse it. `post_attach` gets the added attachment with `id`,
`size` and `lines`. See [15](15-attachments-and-context.md#attachments).

### `reload`, `ready`, `shutdown`

`reload(info)` fires in the **new** config after a hot reload:
`info = { generation, previous, tools = { added, removed, changed } }`.
`ready()` fires once the whole config file has run (every generation), so
handlers see the final state. `shutdown()` fires before the harness exits.

## What is recorded: `hook.fired`

At the transforming points (`pre_model_request`, `post_model_response`,
`pre_tool_call`, `post_tool_call`, `pre/post_context_assembly`,
`on_interrupt`, `pre_attach`) each handler that ran inside a run appends a
`hook.fired` event:

| field | meaning |
|---|---|
| `event`, `hook_id`, `priority`, `fatal` | which handler |
| `effect` | `"transformed"`, `"cancelled"`, `"no-op"` or `"error"` |
| `before`, `after` | for `transformed`: only the top-level keys that changed (values over 4 KiB are summarised as `[n bytes, fnv64 ...]`, except keys replay needs); for `cancelled`: `after = { reason }` |

Observe-only points are not recorded (their effects, such as a message a
hook sent, are recorded by the calls they make).
