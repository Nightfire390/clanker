# MCP and tools

Clanker speaks [MCP](https://modelcontextprotocol.io) (JSON-RPC 2.0) in both
directions, and tools defined in Lua are the same thing as MCP tools:

- **Use existing MCP servers** — attach a stdio or HTTP server from your
  config, and the tools you allow become model tools (`<server>_<tool>`).
- **Define tools in Lua** — `h.api.tool.define` adds a tool the model can call.
- **Serve tools** — `clanker mcp-serve` turns a config's tools into an MCP
  server for Claude Desktop, Cursor or any other MCP client.

Every Lua block on this page is checked by a test (`mcp_guide_snippets`): the
runnable ones are run against the reference server, a mock HTTP MCP server, or
a plain config; the ones that need software you may not have (`npx`, `uvx`)
are compiled and checked for syntax. The JSON client configs are parsed.

Contents: [1. Using MCP servers](#1-using-mcp-servers) ·
[2. Defining tools in Lua](#2-defining-tools-in-lua) ·
[3. Serving tools: clanker mcp-serve](#3-serving-tools-clanker-mcp-serve) ·
[4. Troubleshooting](#4-troubleshooting)

## 1. Using MCP servers

### Who can attach a server

Only your config. `h.api.mcp.attach` is called by the config author; the
model has no tool that attaches, starts, configures or detaches a server, and
it only ever sees the tools you expose. A stdio server is a process **you**
chose to start, with the exact command and arguments you wrote — Clanker never
runs a shell and never builds a command from model output.

### A stdio server

Clanker starts the command (no shell: `command` is looked up on `PATH` or
given as a path, `args` are passed as-is), then speaks newline-delimited
JSON-RPC on its stdin/stdout. `clanker-ref-mcp` is a small reference server
that is built and installed with Clanker (tools: `echo`, `add`, `slow`,
`fail`, `count`, `crash`):

```lua
local ref = h.api.mcp.attach{
  name = "ref",                       -- 1-32 letters, digits, - or _
  transport = {
    type = "stdio",
    command = "clanker-ref-mcp",      -- on PATH, or an absolute path
    args = {},                        -- argv after the command
    env = { REF_GREETING = "hi" },    -- added to the inherited environment
    -- cwd = "/some/dir",             -- working directory (optional)
  },
  timeout = 30,                       -- seconds per request, 1..3600 (default 30)
  expose = { "echo", "add" },         -- the model sees ref_echo and ref_add
}
assert(h.api.tool.get("ref_echo") and h.api.tool.get("ref_add"))
assert(h.api.tool.get("ref_crash") == nil)          -- not in the allowlist
```

Notes:

- The process inherits Clanker's environment plus `env`. If you do not want a
  server to see your provider keys, start it through a wrapper you trust that
  clears the environment, or run Clanker with only the keys it needs.
- The server's **stderr** goes to the harness log at debug level
  (`<data>/logs/harness.log`, and the TUI log with `--json`/debug logging),
  prefixed `mcp <name> stderr:`.
- `attach` is async: call it at the top level of the config (as here) or from
  a task (a command, hook, loop).

### Real-world stdio servers

Most published servers are started with `npx` (Node) or `uvx` (Python). The
config is the same; only the command differs. These are examples of the
pattern (they need Node or uv installed, so the test only syntax-checks
them):

```lua
-- example only: needs Node.js (npx) installed
-- The official filesystem server, limited to one directory *by the server*.
-- Note: this gives the model file access through the server; Clanker's own
-- h.api.fs stays off.
local ok, err = pcall(h.api.mcp.attach, {
  name = "files",
  transport = {
    type = "stdio",
    command = "npx",
    args = { "-y", "@modelcontextprotocol/server-filesystem", "/home/me/notes" },
  },
  expose = { "read_text_file", "list_directory", "search_files" },  -- read-only tools
})
if not ok then h.api.log.warn("files MCP server not attached: " .. tostring(err)) end
```

```lua
-- example only: needs uv (uvx) installed
-- The reference "fetch" server from the MCP project, run with uvx.
pcall(h.api.mcp.attach, {
  name = "fetch",
  transport = { type = "stdio", command = "uvx", args = { "mcp-server-fetch" } },
  expose = true,
  timeout = 60,
})
```

```lua
-- example only: needs Node.js; the token comes from the environment or secrets.toml
local token = h.api.secret.get("GITHUB_PERSONAL_ACCESS_TOKEN")
if token then
  pcall(h.api.mcp.attach, {
    name = "github",
    transport = {
      type = "stdio",
      command = "npx",
      args = { "-y", "@modelcontextprotocol/server-github" },
      env = { GITHUB_PERSONAL_ACCESS_TOKEN = token },
    },
    expose = { "search_repositories", "get_file_contents" },
  })
end
```

Wrapping `attach` in `pcall` keeps a missing program (or a server that fails
to start) from taking the whole config down; the error goes to the log.
Package names and tool names come from each server's own documentation —
`h.api.mcp.tools(name)` lists what a server really offers (see below).

### An HTTP (Streamable HTTP) server

`type = "http"` POSTs JSON-RPC to `url` and accepts JSON or SSE replies; the
`Mcp-Session-Id` header from the server is sent back on later requests.
Authentication is a header you build — keep the token out of the config file
with `h.api.secret.get` (environment first, then `<config dir>/secrets.toml`;
no shipped tool can read either):

```lua
local url = h.api.secret.get("DOCS_MCP_URL") or "https://mcp.example.com/mcp"
local token = h.api.secret.get("DOCS_MCP_TOKEN")
local ok, err = pcall(h.api.mcp.attach, {
  name = "docs",
  transport = {
    type = "http",
    url = url,
    headers = { Authorization = "Bearer " .. (token or "") },
  },
  expose = true,       -- every tool the server lists
  prefix = "docs",     -- docs_<tool> (the default prefix is the name anyway)
})
if not ok then h.api.log.warn("docs MCP: " .. tostring(err)) end
```

OAuth flows are not implemented: get a token however the service issues
them and pass it in `headers`.

### Exposing tools: allowlist, `true`, or nothing

| `expose =` | effect |
|---|---|
| `{ "a", "b" }` | only these become tools (an unknown name is an error) |
| `true` | every tool the server lists |
| `nil` / `false` | none: the server is only reachable from Lua (`h.api.mcp.call`) |

Exposed tools are named `<prefix>_<tool>`. The prefix defaults to the server
name; `prefix = ""` keeps the bare tool names (a clash with an existing tool
replaces it, so prefer a prefix). Exposed MCP tools are ordinary registry
entries: `h.api.tool.list()` shows them with `origin = "mcp:<name>"`, the
`pre_tool_call`/`post_tool_call` hooks apply, arguments are checked against
the server's input schema, and `/tools off` (or `h.api.tool.enabled(false)`)
hides them with every other tool.

### Calling a server from Lua

```lua
-- With expose = nil the server's tools stay private to Lua.
h.api.mcp.attach{ name = "calc", transport = { type = "stdio", command = "clanker-ref-mcp" } }
local r = h.api.mcp.call("calc", "add", { a = 2, b = 3 })
assert(r.content == "5" and r.is_error == false)   -- also r.raw: the JSON result
-- The connection object has the same calls:
local calc = h.api.mcp.get("calc")
assert(calc:call("echo", { text = "hi" }).content == "hi")
for _, t in calc:tools() do assert(t.name and t.input_schema) end
-- What is attached:
for _, s in h.api.mcp.list() do
  -- s.name, s.transport ("stdio"/"http"), s.describe, s.alive, s.tools (count), s.server_info
  assert(s.alive)
end
```

`h.api.mcp.call` raises when the server is not attached or the transport
fails (timeout, dead process, HTTP error); a tool-level failure is a normal
result with `is_error = true`. It is a cancellation point: interrupting the
task sends `notifications/cancelled` to the server and returns
`{ content = "cancelled", is_error = true, cancelled = true }`.

### What the model sees

When the model calls an exposed tool, the server's result becomes the tool
message:

| MCP result | tool message |
|---|---|
| `text` content | the text (several parts are joined with newlines) |
| embedded `resource` with text | that text; without text, `[resource <uri>]` |
| `resource_link` | `[link <uri>]` |
| `image`, `audio` or other content | `[image content omitted]` (no image input to the model yet) |
| only `structuredContent` | its JSON |
| `isError: true` | the text, marked as an error result |
| timeout, crash, transport error | `error: ...` marked as an error result |

Tool messages (from MCP or Lua tools) count against the context like
anything else; see [Context trimming](manual/15-attachments-and-context.md#context-trimming).

### Turning a server's tools on and off; `/mcp`

There is no built-in `/mcp` command: what "on", "off" and "restart" mean is
up to your config. [examples/mcp-client.lua](../examples/mcp-client.lua)
defines `/mcp` (`:mcp` in vim mode) with `status`, `on`, `off`, `restart` and
`crash`; this is the core of it:

```lua
local REF = { name = "ref2", transport = { type = "stdio", command = "clanker-ref-mcp" }, expose = { "echo" } }
h.api.mcp.attach(REF)

local function ref_tools(on)
  if on then
    h.api.mcp.attach(REF)          -- same name + transport: reuses the process
  else
    for _, t in h.api.tool.list() do
      if t.origin == "mcp:ref2" then h.api.tool.remove(t.name) end   -- process keeps running
    end
  end
end

h.api.ui.command{
  name = "mcp2", usage = "[on|off|restart]", args = { "on", "off", "restart" },
  description = "MCP server ref2: status, tools on/off, restart",
  run = function(arg)
    if arg == "on" or arg == "off" then ref_tools(arg == "on")
    elseif arg == "restart" then h.api.mcp.detach("ref2"); h.api.mcp.attach(REF)
    else
      for _, s in h.api.mcp.list() do
        h.api.ui.notify(string.format("%s (%s): %s, %d tools", s.name, s.describe, s.alive and "alive" or "dead", s.tools))
      end
    end
  end,
}
ref_tools(false); assert(h.api.tool.get("ref2_echo") == nil)
ref_tools(true);  assert(h.api.tool.get("ref2_echo"))
```

`h.api.mcp.detach(name)` (or `conn:detach()`) stops the process / forgets the
session and removes its tools.

### Crashes and restarts

When a stdio server exits, the call in flight and every later call fail with
an error result (`server process has exited`) that the model sees; Clanker
keeps running and `h.api.mcp.list()` shows `alive = false`. **Clanker does not
restart servers by itself** — attaching again starts a fresh process, and a
hot reload (`/reload`, or saving the config) re-attaches dead servers. A
`post_tool_call` hook can restart and retry transparently:

```lua
h.api.mcp.attach{ name = "ref3", transport = { type = "stdio", command = "clanker-ref-mcp" }, expose = { "count" } }
h.api.hook.on("post_tool_call", function(result, call)
  local tool = call.name:match("^ref3_(.+)$")
  if tool and result.is_error and result.content:find("exited", 1, true) then
    h.api.log.warn("ref3 died; restarting it")
    if pcall(h.api.mcp.attach, { name = "ref3", transport = { type = "stdio", command = "clanker-ref-mcp" }, expose = { "count" } }) then
      local r = h.api.mcp.call("ref3", tool, call.args)
      return { content = r.content, is_error = r.is_error }    -- replaces the result
    end
  end
end)
```

### Timeouts and cancellation

`timeout` (seconds, default 30, 1–3600) bounds each request to the server,
including `initialize` and `tools/list` at attach time. A timed-out call
becomes an error result. Pressing Esc / Ctrl+C (or `run:cancel()`) during an
MCP tool call cancels it: Clanker sends `notifications/cancelled` with the
request id and waits up to `cancel.grace_ms` (at most 500 ms for MCP tools)
for a reply. A reply that arrives in time is recorded as the call's `result`;
the call is then recorded as `tool.call.interrupted` with outcome `unknown`
(an MCP server cannot report a partial outcome), and the `on_interrupt` hook
decides what the next turn sees. Whether the server stops the work is up to
the server.

### Supported MCP features

| feature | status |
|---|---|
| tools: `tools/list` (with pagination), `tools/call` | supported |
| stdio transport, Streamable HTTP (JSON and SSE replies, session id) | supported |
| `notifications/cancelled` (client → server) | supported |
| `ping` from the server | answered |
| server notifications (`notifications/tools/list_changed`, logging, progress) | ignored: the tool list is read at attach time; attach again to refresh |
| resources (`resources/*`), prompts (`prompts/*`) | not supported (embedded resources inside tool results are shown as text) |
| sampling, roots, elicitation (server → client requests) | refused with JSON-RPC error -32601 |
| image/audio tool results | shown as `[image content omitted]` |
| OAuth | not implemented; pass a token in `headers` |
| legacy HTTP+SSE transport (2024-11-05) | not supported |

The client announces protocol version `2025-06-18`.

### Hot reload

Connections are pooled across reloads: a server attached again with the same
name and transport is reused (no restart), a changed transport restarts it,
and servers the new config no longer attaches are closed.

## 2. Defining tools in Lua

`h.api.tool.define` registers a tool. The model can call it (unless
`model_visible = false`), Lua can call it with `h.api.tool.call`, and
`clanker mcp-serve` serves it to other MCP clients.

```lua
h.api.tool.define{
  name = "word_count",                         -- letters, digits, _ or -; max 64
  description = "Count the words in a text",   -- the model reads this
  input_schema = {
    text = { type = "string", required = true, description = "Any text" },
  },
  handler = function(args, ctx)
    -- ctx = { run = <run id or nil>, call_id = ..., source = "model" | "mcp-client" | ... }
    local n = 0
    for _ in args.text:gmatch("%S+") do n += 1 end
    return { words = n }
  end,
}
local r = h.api.tool.call("word_count", { text = "one two  three" })
assert(r.is_error == false and r.data.words == 3)
```

### Input schemas: the table DSL

Each key is a parameter. A parameter is a type name, or a table holding
JSON Schema keywords plus `required = true`:

```lua
h.api.tool.define{
  name = "book_room",
  description = "Book a meeting room",
  input_schema = {
    room     = { type = "string", required = true, enum = { "red", "blue", "green" } },
    minutes  = { type = "integer", required = true, minimum = 15, maximum = 240 },
    title    = "string",                                  -- shorthand: optional string
    private  = { type = "boolean", default = false },
    people   = { type = "array", items = { type = "string" }, description = "emails" },
    -- nested objects use plain JSON Schema inside the parameter
    when     = { type = "object", required = true,
                 properties = { date = { type = "string" }, time = { type = "string" } } },
    extra    = { type = "any" },                          -- no type constraint
  },
  handler = function(a) return "booked " .. a.room .. " for " .. a.minutes .. " min" end,
}
local s = h.api.tool.schema({ q = { type = "string", required = true }, n = "integer" })
assert(s.type == "object" and s.required[1] == "q" and s.properties.n.type == "integer")
```

- `required = true` is the DSL's way to list a parameter in `required`; a
  parameter without `type` is a string; `type = "any"` drops the constraint.
- Inside a parameter (nested `properties`, `items`), write ordinary JSON
  Schema. To mark nested fields required, use a raw schema (next).
- Before the handler runs, Clanker checks that the arguments are an object,
  that required keys are present, and the JSON type of each top-level
  argument. Deeper validation (enums, ranges, nested shapes) is the model's
  job and your handler's: check what matters.

### Input schemas: raw JSON Schema

A table with `type = "object"` (or a JSON string) is used as-is:

```lua
h.api.tool.define{
  name = "geo_lookup",
  description = "Find a place",
  input_schema = {
    type = "object",
    properties = {
      query = { type = "string" },
      near = {
        type = "object",
        properties = { lat = { type = "number" }, lon = { type = "number" } },
        required = { "lat", "lon" },
      },
    },
    required = { "query" },
    additionalProperties = false,
  },
  handler = function(a) return "looked up " .. a.query end,
}
h.api.tool.define{
  name = "ping_json",
  description = "Schema given as a JSON string",
  input_schema = [[{"type":"object","properties":{"host":{"type":"string"}},"required":["host"]}]],
  handler = function(a) return "pong " .. a.host end,
}
assert(h.api.tool.call("ping_json", { host = "x" }).content == "pong x")
assert(h.api.tool.call("ping_json", {}).is_error)      -- missing required argument
```

### Return values and errors

| handler returns | tool result (`content`, `data`) |
|---|---|
| a string | that text |
| a table, number or boolean | its JSON as text, and `data` = the value (served as `structuredContent`) |
| `nil` | empty text |
| raises `error(...)` | `is_error = true`, content `error: <message>` |

```lua
h.api.tool.define{
  name = "divide",
  description = "Divide a by b",
  input_schema = { a = { type = "number", required = true }, b = { type = "number", required = true } },
  handler = function(a)
    if a.b == 0 then error("cannot divide by zero") end   -- the model sees the message
    return a.a / a.b
  end,
}
local ok = h.api.tool.call("divide", { a = 1, b = 4 })
assert(ok.content == "0.25" and not ok.is_error)
local bad = h.api.tool.call("divide", { a = 1, b = 0 })
assert(bad.is_error and bad.content:find("cannot divide by zero", 1, true))
```

An error is reported to the model as a failed tool call (it can retry or
explain); it never stops the conversation.

### Long-running and cancellable handlers

Handlers run as tasks: they can call async functions (`h.api.time.sleep`,
`h.api.http.*`, `h.api.mcp.call`, `h.api.model.request`...), which are also
cancellation points. Esc / Ctrl+C or `run:cancel()` signals the handler:
`h.api.cancel.requested()` turns true and the handler gets a grace period
(`cancel.grace_ms`, default 2000 ms) to wrap up and return; after that it is
dropped. Either way the call is recorded as `tool.call.interrupted` with the
arguments, whatever it returned, and its outcome: `unknown` unless the handler
said what it did with `h.api.cancel.report("partial")` (or a table such as
`{ outcome = "written", content = "3 of 10 files" }`). Nothing is retried or
compensated. `h.api.cancel.check()` raises if cancellation was requested, for
loops that do not otherwise yield:

```lua
h.api.tool.define{
  name = "count_slowly",
  description = "Count to n, one per 10 ms",
  input_schema = { n = { type = "integer", required = true } },
  handler = function(a)
    local out = {}
    for i = 1, a.n do
      h.api.cancel.check()            -- stop promptly when interrupted
      h.api.time.sleep(0.01)          -- yields; also a cancellation point
      table.insert(out, i)
    end
    return out
  end,
}
assert(h.api.tool.call("count_slowly", { n = 3 }).data[3] == 3)
```

A Lua slice that runs for more than `lua.timeout_ms` without yielding is
stopped (the default is generous; it exists to catch runaway loops).

### Using the web and files inside a handler

`h.api.http.fetch` / `get` / `post` / `request` go through the guarded HTTP client
(public addresses only unless `http.allow_cidrs` says otherwise; size and time
caps). `h.api.fs` works only if the config opted in with `h.api.fs.allow`
(see [File access](manual/16-files-http-security.md#file-access-opt-in)):

```lua
h.api.tool.define{
  name = "page_title",
  description = "The <title> of a public web page",
  input_schema = { url = { type = "string", required = true } },
  handler = function(a)
    local page, err = h.api.http.fetch(a.url)          -- guarded, capped
    if not page then error(err) end
    return page.title ~= "" and page.title or "(no title)"
  end,
}
h.api.tool.define{
  name = "note_read",
  description = "Read one of my notes",
  input_schema = { path = { type = "string", required = true } },
  handler = function(a)
    if not h.api.fs.allowed() then error("file access is not enabled in this config") end
    local text, truncated = h.api.fs.read(a.path, { max_bytes = 64 * 1024 })
    return truncated and (text .. "\n[truncated]") or text
  end,
}
assert(h.api.tool.call("note_read", { path = "x.md" }).content:find("not enabled", 1, true))
```

[examples/files.lua](../examples/files.lua) is a complete opt-in notes setup.

### Hooks: rewrite, block, observe

`pre_tool_call` and `post_tool_call` see **every** call — from the model,
from Lua (`h.api.tool.call`) and from external MCP clients through
`clanker mcp-serve` — for Lua tools, exposed MCP tools and system tools alike.
`call.source` tells them apart (`"model"`, `"mcp-client"`, or what Lua passed).

```lua
h.api.hook.on("pre_tool_call", function(call)
  -- call = { name, args, source, run?, call_id }
  if call.name == "divide" and call.args.b == 0 then
    return { cancel = "b must not be zero" }       -- blocked: an error result, handler not run
  end
  if call.name == "word_count" then
    call.args.text = call.args.text:sub(1, 10000)   -- rewrite the arguments
    return call
  end
end)
h.api.hook.on("post_tool_call", function(result, call)
  -- result = { content, is_error, data? }; return a string or a table to replace it
  if call.name == "word_count" and call.source == "mcp-client" then
    return result.content .. " (served by Clanker)"
  end
end, { priority = 10 })
assert(h.api.tool.call("divide", { a = 1, b = 0 }).content:find("b must not be zero", 1, true))
```

Handlers run in priority order (higher first); returning nothing keeps the
value. See [API.md](API.md#hapihook) for every hook event.

## 3. Serving tools: `clanker mcp-serve`

```
clanker mcp-serve --config /path/to/tools.lua
```

runs the config headless and serves its tools over stdio (newline-delimited
JSON-RPC 2.0): `initialize`, `ping`, `tools/list`, `tools/call`,
`notifications/cancelled`. After a hot reload of the config it sends
`notifications/tools/list_changed`.

### Which tools are served

Exactly the **model-visible tools in the config's registry**:

- tools defined with `h.api.tool.define` (not those with `model_visible = false`);
- tools exposed from MCP servers the config attaches (so `mcp-serve` can
  re-export or filter another server);
- the enabled `harness_*` system tools (scheduling);
- if the config calls `require("clanker.defaults").setup()`, its tools too
  (`fetch_url`, and `web_search` when a search key is set).

Filtering what is served is filtering the registry:

```lua
-- A served-tools config: only our own tools.
h.api.system_tools.configure{ all = false }        -- no harness_* tools
h.api.tool.define{
  name = "slugify",
  description = "Turn a title into a URL slug",
  input_schema = { title = { type = "string", required = true } },
  handler = function(a)
    return (a.title:lower():gsub("[^%w]+", "-"):gsub("^-+", ""):gsub("-+$", ""))
  end,
}
h.api.tool.define{
  name = "internal_helper", description = "Lua-only", model_visible = false,   -- not served
  handler = function() return "ok" end,
}
-- After setup() you could also drop defaults you do not want to serve:
-- h.api.tool.remove("fetch_url")
local served = {}
for _, t in h.api.tool.list{ model_visible = true } do served[t.name] = true end
assert(served.slugify and not served.internal_helper and not served.harness_schedule_add)
```

[examples/mcp-server.lua](../examples/mcp-server.lua) is a ready template
(tools returning text, tables and errors, a persisted note store, a web
lookup).

A tool unknown to the registry (or not model-visible) gets an `isError`
result `unknown tool: <name>`. Handler errors become `isError` results; table
returns are sent as text plus `structuredContent`. A client's
`notifications/cancelled` cancels the handler the same way Esc does in the
TUI.

### Client configurations

Use absolute paths: MCP clients start the server with their own working
directory and `PATH`.

**Claude Desktop** — `claude_desktop_config.json` (macOS:
`~/Library/Application Support/Claude/`, Windows: `%APPDATA%\Claude\`):

```json
{
  "mcpServers": {
    "clanker": {
      "command": "/home/me/.local/bin/clanker",
      "args": ["mcp-serve", "--config", "/home/me/.config/clanker/tools.lua"],
      "env": { "BRAVE_API_KEY": "only-if-your-tools-need-it" }
    }
  }
}
```

**Cursor** — `.cursor/mcp.json` in a project (or `~/.cursor/mcp.json` for all
projects):

```json
{
  "mcpServers": {
    "clanker": {
      "command": "/home/me/.local/bin/clanker",
      "args": ["mcp-serve", "--config", "/home/me/.config/clanker/tools.lua"]
    }
  }
}
```

**Any stdio MCP client** — the command is
`clanker mcp-serve --config <file>`; the transport is stdio with
newline-delimited JSON. A session by hand:

```
$ clanker mcp-serve --config examples/mcp-server.lua
{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"me","version":"1"}}}
{"jsonrpc":"2.0","id":1,"result":{"capabilities":{"tools":{"listChanged":true}},"protocolVersion":"2025-06-18","serverInfo":{"name":"clanker","version":"0.12.1"}}}
{"jsonrpc":"2.0","method":"notifications/initialized"}
{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"slugify","arguments":{"title":"Hello, World!"}}}
{"jsonrpc":"2.0","id":2,"result":{"content":[{"type":"text","text":"hello-world"}],"isError":false}}
```

(The test suite runs this exchange against the release binary.)

**MCP Inspector** — to browse and try the tools interactively:

```
npx @modelcontextprotocol/inspector clanker mcp-serve --config examples/mcp-server.lua
```

### Logs, stderr and headless behaviour

- **stdout carries only protocol messages.** Log lines and notices go to
  stderr (`[warn] ...`) and to `<data>/logs/harness.log`. Lua errors in the
  config are reported there; the server keeps running on the last good config.
- There is no UI: `h.mode` is `"mcp-serve"` and `h.api.ui.available` is false,
  so UI calls in a shared config are skipped (guard them with
  `if h.api.ui.available then ... end`). Loops and schedules work as in
  headless mode; reminders that fire while the server runs are handled.
- The config is the same kind of file as an interactive one; a separate
  small file for served tools is easier to reason about.
- When the client closes stdin, the server shuts down.

## 4. Troubleshooting

**The server won't start / "cannot start '<command>'".** The command is not
on the `PATH` Clanker sees (GUI apps and MCP clients often have a minimal
`PATH`): use an absolute path (`which npx`). Run the exact command and args in
a terminal; servers that print a banner on stdout instead of JSON break the
protocol. Check `<data>/logs/harness.log` for `mcp <name> stderr:` lines.

**"initialize" timed out.** First runs of `npx -y`/`uvx` download packages;
raise `timeout` (e.g. 120) or install the package first.

**The model doesn't see the tools.** `expose` is missing (nil means none),
the name isn't in the allowlist, tools are switched off (`/tools`), or a hook
removed them. `h.api.tool.list()` shows what the model can see;
`h.api.mcp.tools("<name>")` shows what the server offers. Tool names are
`<prefix>_<tool>`, not the server's bare names.

**401/403 from an HTTP server.** The token is missing or wrong: check that
`h.api.secret.get("NAME")` returns it (environment variable, or
`secrets.toml` in the config directory), and that the header is what the
service expects (`Authorization = "Bearer ..."` vs. an API-key header). The
error text (`HTTP 401: ...`) is in the attach error and the log.

**HTTP MCP servers on localhost or a private network.** The MCP HTTP
transport connects to the URL the config author wrote, including private
addresses; it is not subject to the SSRF guard. The guard
(`http.allow_cidrs`) applies to `h.api.http` and therefore to `fetch_url` and
your own tools: to let a Lua tool reach, say, a LAN service, add its network:
`h.api.config.set{ http = { allow_cidrs = { "192.168.1.0/24" } } }`.

**A server crashed.** `h.api.mcp.list()` shows `alive = false`; attach again
or `/reload`, or add the restart hook above.

**Tool calls fail with "missing required argument".** The arguments did not
match the schema's `required` list; the model sees the message and usually
retries. Make descriptions specific.

**Claude Desktop / Cursor shows no tools from `clanker mcp-serve`.** Run the
command from the client config in a terminal: errors in the config file show
on stderr. Make sure `--config` is an absolute path, and that the config does
not call `setup()` unintentionally (then the default tools are served too).
