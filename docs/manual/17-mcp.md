# 17. MCP: client and server

[Manual index](../MANUAL.md) · previous: [16. Files, HTTP and security](16-files-http-security.md) · next: [18. Events, replay, storage and the CLI](18-cli.md)

Clanker speaks the [Model Context Protocol](https://modelcontextprotocol.io)
in both directions. The full guide, with every option and tested examples,
is [docs/MCP.md](../MCP.md); this chapter is the summary.

## Using MCP servers (client)

Only the config attaches servers; the model can never attach, start or
configure one, and sees only the tools you expose.

```lua
local ref = h.api.mcp.attach{
  name = "ref",                                       -- 1-32 letters, digits, - or _
  transport = { type = "stdio", command = "clanker-ref-mcp", args = {}, env = {}, cwd = nil },
  -- or: transport = { type = "http", url = "https://mcp.example.com/mcp",
  --                   headers = { Authorization = "Bearer " .. (h.api.secret.get("MCP_TOKEN") or "") } },
  expose = { "echo", "add" },                         -- true: all; nil/false: none
  prefix = "ref",                                     -- tool names <prefix>_<tool>; "" keeps bare names
  timeout = 30,                                       -- seconds per request (1..3600)
}
local r = ref:call("add", { a = 1, b = 2 })           -- direct call: { content, is_error, raw }
```

| function | does |
|---|---|
| `h.api.mcp.attach{...}` | *async* connect, list tools, expose them; an identical live connection is reused. Returns a connection |
| `h.api.mcp.detach(name)`, `conn:detach()` | *async* disconnect and remove its tools |
| `h.api.mcp.list()` | `{ name, transport, describe, alive, tools, server_info }` |
| `h.api.mcp.tools(name)`, `conn:tools()` | the server's tools |
| `h.api.mcp.call(server, tool, args)`, `conn:call(tool, args)` | *async* call directly, bypassing the registry |
| `h.api.mcp.get(name)` | the connection, or nil |

- **stdio**: the exact command, no shell (`command` on `PATH` or a path);
  newline-delimited JSON-RPC; the server's stderr goes to the harness log.
  It inherits Clanker's environment plus `env`.
- **HTTP**: Streamable HTTP (JSON and SSE replies, session ids). The URL is
  the author's choice, so it is not subject to the
  [HTTP guard](16-files-http-security.md#the-http-guard).
- **Exposed tools** are ordinary registry tools (`kind = "mcp"`,
  `origin = "mcp:<name>"`): hooks see them, and `mcp-serve` re-exports them.
- **Crashes**: calls fail with `server process has exited`; Clanker does
  not restart servers by itself (attach again, `/reload`, or a
  `post_tool_call` hook; see [MCP.md](../MCP.md#crashes-and-restarts)).
- **Cancellation**: Esc sends `notifications/cancelled`, waits up to
  `cancel.grace_ms` (at most 500 ms) and records `tool.call.interrupted`
  with outcome `unknown`.
- **Hot reload** keeps connections whose name and transport are unchanged.

[examples/mcp-client.lua](../../examples/mcp-client.lua) adds an `/mcp`
command (status, on, off, restart).

## The reference server

`clanker-ref-mcp` is built and installed with Clanker. It is a tiny stdio
server for tests and experiments, with tools `echo {text}`, `add {a, b}`,
`slow {ms}` (cancellable), `fail {}` (always an error), `count {}` (a
per-process counter) and `crash {}` (exits without replying). It has no
network or file access (except an optional `--log FILE` trace).

## Serving tools (server): `clanker mcp-serve`

```
clanker mcp-serve --config /path/to/tools.lua [--data-dir DIR]
```

runs the config headless and serves the **model-visible tools of its
registry** over stdio: your `h.api.tool.define` tools (except
`model_visible = false`), exposed MCP tools, the enabled `harness_*` tools
and, if the config calls `setup()`, the defaults' web tools. It answers
`initialize`, `ping`, `tools/list` and `tools/call`, honours
`notifications/cancelled`, and sends `notifications/tools/list_changed`
after a hot reload. `h.mode` is `"mcp-serve"` and the UI is off. Calls go
through the same `pre_tool_call`/`post_tool_call` hooks with
`call.source = "mcp-client"`.

```lua
-- tested
h.api.system_tools.configure{ all = false }       -- serve only our own tools
h.api.tool.define{ name = "slugify", description = "Turn a title into a URL slug",
  input_schema = { title = { type = "string", required = true } },
  handler = function(a) return (a.title:lower():gsub("[^%w]+", "-"):gsub("^-+", ""):gsub("-+$", "")) end }
assert(h.api.tool.call("slugify", { title = "Hello, World!" }).content == "hello-world")
```

### Client configurations

Use absolute paths (clients start servers with their own working directory
and `PATH`).

**Claude Desktop**: `claude_desktop_config.json` (macOS
`~/Library/Application Support/Claude/`, Windows `%APPDATA%\Claude\`):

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

**Cursor**: `.cursor/mcp.json` in a project, or `~/.cursor/mcp.json`:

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

Any other stdio client: command `clanker`, arguments `mcp-serve --config
<file>`. [examples/mcp-server.lua](../../examples/mcp-server.lua) is a
template.

## Supported and unsupported

| feature | status |
|---|---|
| tools (`tools/list` with pagination, `tools/call`) | supported, both directions |
| stdio; Streamable HTTP (client) | supported |
| `notifications/cancelled` | sent (client) and honoured (server) |
| `ping` | answered |
| `notifications/tools/list_changed` | sent by `mcp-serve` after a reload; ignored as a client (attach again to refresh) |
| resources, prompts | not supported (embedded text resources in results are shown as text) |
| sampling, roots, elicitation | refused (-32601) |
| image/audio results | shown as `[image content omitted]` |
| OAuth | not implemented: pass a token in `headers` |
| legacy HTTP+SSE transport; HTTP for `mcp-serve` | not supported |

Protocol version `2025-06-18`.

## Troubleshooting MCP

- **`attach` cannot start the server**: the command is not on `PATH`;
  use an absolute path.
- **The model doesn't see the tools**: `expose` is missing (nil exposes
  none), the name isn't in the list, or tools are off (`/tools`). Compare
  `h.api.tool.list()` with `h.api.mcp.tools("<name>")`; names are
  `<prefix>_<tool>`.
- **401/403 over HTTP**: check the token with `h.api.secret.has` and the
  header the service expects.
- **A server died**: `h.api.mcp.list()` shows `alive = false`; attach again.
- **A client shows no tools from `mcp-serve`**: run the exact command in a
  terminal; config errors are printed on stderr. Use an absolute
  `--config` path.

More in [MCP.md: Troubleshooting](../MCP.md#4-troubleshooting).
