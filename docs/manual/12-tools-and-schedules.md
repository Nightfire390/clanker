# 12. Tools, system tools, schedules and the web tools

[Manual index](../MANUAL.md) · previous: [11. Runs, loops and models](11-runs-and-models.md) · next: [13. Hooks](13-hooks.md)

One **tool registry** holds three kinds of tools, and the model sees them
all the same way:

| kind (`tool.get(n).kind`) | origin | defined by |
|---|---|---|
| `domain` | `"domain"` | your config, `h.api.tool.define` (the defaults' `web_search`, `fetch_url`) |
| `mcp` | `"mcp:<server>"` | tools exposed from an attached MCP server ([17](17-mcp.md)) |
| `system` | `"system"` | the built-in `harness_*` tools below |

## Defining a tool

```lua
-- tested
h.api.tool.define{
  name = "word_count",                         -- letters, digits, _ and -; 1..64
  description = "Count the words in a text",   -- the model reads this: be specific
  input_schema = {                             -- the table DSL (or raw JSON Schema)
    text = { type = "string", required = true, description = "The text" },
    unique = { type = "boolean", description = "Count distinct words only" },
  },
  handler = function(args, call)               -- call = { call_id, source, run? }
    local n, seen = 0, {}
    for w in args.text:gmatch("%S+") do
      if not args.unique or not seen[w] then n += 1; seen[w] = true end
    end
    return { words = n }                       -- a table: JSON text + data
  end,
}
local r = h.api.tool.call("word_count", { text = "a b a" })
assert(r.content == '{"words":3}' and r.data.words == 3 and not r.is_error)
```

- `parameters` is an alias of `input_schema`. The schema DSL and raw JSON
  Schema are described in [the MCP guide](../MCP.md#input-schemas-the-table-dsl);
  `h.api.tool.schema(dsl)` shows the JSON Schema a DSL table compiles to.
- Arguments are **validated before the handler runs**; a missing required
  argument or a wrong type is an error result the model sees, and the handler
  is not called.
- The handler returns a string (the text), a table, number or boolean (its
  JSON as text, and `data`), `nil` (empty text), or
  `{ content = "...", is_error = true }`. Raising an error becomes
  `is_error = true` with `error: <message>`; it never stops the
  conversation.
- `model_visible = false` keeps a tool callable from Lua (and not served by
  `mcp-serve`) but hidden from the model.
- Defining a tool with an existing name replaces it. `h.api.tool.remove(name)`
  removes one.

Other functions: `h.api.tool.get(name)` (`{ name, description,
input_schema, kind, origin, model_visible }`), `h.api.tool.list{
model_visible? }`, `h.api.tool.enabled(on?)` (the global switch for
offering tools to the model; the defaults' `/tools` and Ctrl+T, and the
`--no-tools` flag), and `h.api.tool.call(name, args, { run?, call_id?,
source? })` (*async*), which goes through the `pre_tool_call` and
`post_tool_call` hooks and, with a `run`, records `tool.call` and
`tool.result` events.

### Cancellation and partial outcomes

A handler is a task: async calls (`h.api.time.sleep`, `h.api.http.*`,
`h.api.model.request`, `h.api.mcp.call`) yield and are cancellation points.
When the run is cancelled (Esc, `run:cancel()`), the handler is signalled:

```lua
-- tested
h.api.tool.define{
  name = "copy_notes",
  description = "Copy notes to the archive",
  input_schema = { n = { type = "integer", required = true } },
  handler = function(a)
    local done = 0
    for i = 1, a.n do
      if h.api.cancel.requested() then                  -- the grace period has started
        h.api.cancel.report{ outcome = "partial", content = done .. " of " .. a.n .. " copied" }
        return "stopped after " .. done
      end
      h.api.time.sleep(0.001)
      done = i
    end
    return "copied " .. done
  end,
}
assert(h.api.tool.call("copy_notes", { n = 3 }).content == "copied 3")
h.api.config.set{ cancel = { grace_ms = 3000 } }        -- the grace period (default 2000)
```

- During the grace period (`cancel.grace_ms`, default 2000 ms; MCP tools at
  most 500 ms) `h.api.cancel.requested()` is true and the handler may
  finish. After it, the handler is dropped at its next yield.
- `h.api.cancel.report(x)` says what the call has done so far: a string (the
  outcome) or a table `{ outcome?, content?, is_error?, data? }` merged into
  earlier reports. It returns false outside a tool call.
- `h.api.cancel.check()` raises `cancelled` if cancellation was requested;
  use it in loops that never yield.
- Either way the call is recorded as **`tool.call.interrupted`** with
  `call_id`, `name`, `args`, `result` (what it returned, with `reported`) and
  `outcome`: what it reported, `"unknown"` otherwise. The next turn sees
  `[tool call interrupted: outcome unknown]` (plus the reported content),
  unless an `on_interrupt` hook changes it ([13](13-hooks.md#on_interrupt)).
  Nothing is retried or compensated.
- A call that was cancelled **before** its handler started (the run was
  already cancelled) is recorded with outcome `"not_started"` and the next
  turn sees `[tool call not started: cancelled]`; it never ran, so no hook
  fires.

## System tools

The `harness_*` tools let the model use the harness itself. They are on by
default and are ordinary registry tools (hooks see them, `mcp-serve` serves
them).

| tool | arguments | does |
|---|---|---|
| `harness_time_now` | — | `{ local, utc, unix }` |
| `harness_schedule_add` | `handler` (enum of the model-schedulable handlers), `delay_seconds` or `at` (ISO 8601 with offset), `every_seconds`?, `args`? | schedule a handler in this conversation; returns the schedule |
| `harness_schedule_list` | — | pending schedules of model-schedulable handlers, each with `cancellable` |
| `harness_schedule_cancel` | `id` | cancel a schedule **this conversation's model created** |
| `harness_handler_list` | — | the schedulable handlers: `{ name, description, args_schema }` |
| `harness_state_get` | `key`? | read state (read-only): no key lists namespaces and keys; `key` reads the model's own notes; `ns/key` another namespace (`global/key`, `run/key` for this conversation's `run:state()`) |
| `harness_state_set` | `key`, `value` | write the model's own notes namespace (`state/model/`); `null` deletes; at most 64 KiB |
| `harness_run_list` | — | up to 50 runs: `{ id, name, updated, status, readable }` |
| `harness_run_read` | `run`, `limit`? (20, max 100) | recent messages of this conversation or one **shared** with it |

Limits on what the model can do: at most 32 pending model-created
schedules, recurring no more often than every 60 s, at most a year ahead;
only handlers registered with `model_schedulable = true`; names that look
like secrets (`token`, `password`, `api_key`, `auth`, `cookie`, ...) are
never readable through `harness_state_get`.

Choose which are on:

```lua
-- tested
h.api.system_tools.configure{ all = false, time_now = true, schedule_add = true }
local on = {}
for _, t in h.api.system_tools.list() do on[t.name] = t.enabled end
assert(on.harness_time_now and on.harness_schedule_add and not on.harness_run_read)
```

`all` applies first, then per-name overrides; names may be given with or
without the `harness_` prefix.

## Handlers and schedules

A **handler** is a named Lua function a schedule fires. A **schedule** is a
durable record in `<data>/schedules.json`: it survives restarts and fires
late (with `late_ms` recorded) if Clanker was not running.

```lua
-- tested
h.api.handler.register("remind", function(args, schedule)
  -- args: the schedule's args; schedule: { id, schedule_id, handler, args, run?,
  --        due, due_iso, every?, source, fired, created, late_ms, fired_at }
  if schedule.run then h.api.run.open(schedule.run):send("[reminder] " .. args.text) end
end, {
  description = "Wake this conversation up later",          -- shown to the model
  args_schema = { text = { type = "string", required = true } },
  model_schedulable = true,                                  -- harness_schedule_add may use it
})

local id = h.api.schedule.add{ handler = "remind", ["in"] = 3600, args = { text = "stand up" } }
local s = h.api.schedule.get(id)
assert(s.handler == "remind" and s.source == "config" and not s.orphan)
h.api.schedule.add{ handler = "remind", id = "daily", every = 86400, args = { text = "standup" } }
h.api.schedule.add{ handler = "remind", id = "daily", every = 86400, args = { text = "x" } } -- same id: kept
assert(h.api.schedule.get("daily").args.text == "standup")
h.api.schedule.cancel(id)
```

`h.api.schedule.add{...}` fields:

| field | meaning |
|---|---|
| `handler` | a registered handler name (required) |
| `delay` or `["in"]` | seconds from now (`in` is a Lua keyword, hence the brackets) |
| `at` | unix seconds, or ISO 8601 with offset (`"2026-12-24T09:00:00+05:30"`) |
| `every` | repeat interval in seconds (at least 1; alone it means "first in `every` seconds") |
| `args` | a JSON-compatible table, validated against the handler's `args_schema` |
| `run` | the run it belongs to (id, name or object): `schedule.run` when it fires, and where its events are recorded |
| `id` | your own id: adding the same id again keeps the existing schedule (configs re-run on every start and reload), unless `replace = true` |

It returns the schedule id. `h.api.schedule.list{ handler? }` and
`get(id)` return schedule tables (`orphan = true` when this config has no
handler of that name); `cancel(id)` removes one.

What happens when a schedule fires:

1. It is removed (one-shot) or moved to its next time (recurring; missed
   repetitions are skipped, not replayed) **before** the handler runs, so a
   crash never fires it twice.
2. With a run, `schedule.fired` (`schedule_id`, `handler`, `late_ms`,
   `args`) is appended to that run's file.
3. The `schedule_fire` hook fires, then the handler `fn(args, schedule)`
   runs as a task (in that run, if it has one).

Adding and cancelling are recorded as `schedule.registered` and
`schedule.cancelled` in the run's file, or in `<data>/harness.jsonl` for
schedules without a run. A schedule whose handler is not registered (after
an edit or reload) is an **orphan**: it is logged once, kept, and fires when
a config registers the handler again. Hooks may create schedules too.

The defaults register `remind` this way; the model calls
`harness_schedule_add{ handler = "remind", delay_seconds = 600, args = {
text = "stretch" } }` and, when it fires, the conversation is sent
`[scheduled reminder] stretch` and answers it.

## The web tools (defaults)

`require("clanker.defaults").setup()` defines two tools on top of
`h.api.http` ([16](16-files-http-security.md#the-http-guard)):

| tool | arguments | does |
|---|---|---|
| `fetch_url` | `url` | fetches a public http(s) page and returns its readable text (title, then text; capped at `http.max_chars`) |
| `web_search` | `query` | titles, URLs and snippets from the search backend (5 results) |

`web_search` exists only when a backend is available: `setup{ search =
"brave" | "tavily" | "searxng" | false }`, or the first of
`BRAVE_API_KEY`, `TAVILY_API_KEY`, `SEARXNG_URL` that is set. A SearXNG
instance on your own machine or LAN is a private address: allow it with
`h.api.config.set{ http = { allow_cidrs = { "127.0.0.1/32" } } }` and give
the URL by IP (`SEARXNG_URL=http://127.0.0.1:8888`); names such as
`localhost` or `*.local` are always refused.
Replace either tool by defining one with the same name, or remove it with
`h.api.tool.remove("web_search")`.
