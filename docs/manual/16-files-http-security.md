# 16. Files, HTTP and the security model

[Manual index](../MANUAL.md) · previous: [15. Attachments and context](15-attachments-and-context.md) · next: [17. MCP](17-mcp.md)

Clanker is built so that **a model can only do what your config lets it
do**, and a config can only do what `h.api` offers. This chapter lists the
boundaries.

## The security model

| boundary | what holds |
|---|---|
| code execution | none. No shell, no `os.execute`, no `io`, no `load`/`loadstring` of new code at runtime, no process spawning. The only processes Clanker starts are the MCP servers a config attaches, with the exact command it wrote ([17](17-mcp.md)) |
| the model | calls only tools in the registry, with validated arguments, through `pre_tool_call` hooks. It cannot define tools, attach MCP servers, change settings or read secrets |
| files | off. `require` loads modules from the config directory only; `h.api.fs` raises until the config opts in with roots ([below](#file-access-opt-in)). No shipped tool reads or writes files |
| network | Lua has one client, `h.api.http`, with the [HTTP guard](#the-http-guard). MCP HTTP servers are reached at the URL the config author wrote |
| secrets | API keys come from environment variables or `<config dir>/secrets.toml` (read by `h.api.secret`, blocked from `h.api.fs`). Subscription OAuth tokens live strictly on the Rust side in `<data dir>/auth/` (`0700`/`0600`), blocked from `h.api.fs` and never exposed to Lua or the model. Secrets are never written to run files or state, `harness_state_get` hides secret-looking names, and `h.api.config.get` shows inline keys and header values as `***` |
| runaway Lua | a memory cap (`lua.memory_mb`, default 64) and a time slice (`lua.timeout_ms`, default 10 000 ms without yielding) |
| the binary | pure safe Rust, `#![forbid(unsafe_code)]` |

What the model *can* reach is therefore exactly: the tools you define, the
`harness_*` system tools you leave on (scoped to its own conversation, see
[12](12-tools-and-schedules.md#system-tools)), and the MCP tools you
expose. Review those as you would review an API you publish.

## File access opt-in

```lua
-- tested
local dir = h.api.config.data_dir()          -- any existing directory
h.api.fs.allow{ roots = { dir } }            -- read-only
assert(h.api.fs.allowed().write == false)
assert(not pcall(h.api.fs.write, dir .. "/x.txt", "no"))    -- writing is off
h.api.fs.allow{ roots = { dir }, write = true }            -- replaces the policy
h.api.fs.write(dir .. "/notes.md", "# hello\nworld\n")
local text, truncated = h.api.fs.read(dir .. "/notes.md")
assert(text:find("world") and truncated == false)
assert(h.api.fs.stat(dir .. "/notes.md").type == "file")
assert(#h.api.fs.glob("**/*.md", { path = dir }) == 1)
assert(h.api.fs.search("world", { path = dir })[1].line == 2)
assert(not pcall(h.api.fs.read, "/etc/hostname"))           -- outside every root
```

| function | does |
|---|---|
| `h.api.fs.allow{ roots, write? }` | turn access on for existing directories (`~` is `$HOME`); `write = true` allows writing; calling it again replaces the policy |
| `h.api.fs.allowed()` | `{ roots, write }`, or nil when off |
| `h.api.fs.read(path, { max_bytes? })` | `text, truncated` (default 1 MiB; invalid UTF-8 replaced) |
| `h.api.fs.stat(path)` | `{ path, type, size, modified }` or nil; `type` is `file`, `dir`, `symlink` or `other` |
| `h.api.fs.list(dir?)` | entries `{ name, path, type, size }`, sorted |
| `h.api.fs.glob(pattern, { path?, max? })` | files whose relative path matches (`*`, `?`, `**`); symlinks are not followed; at most `max` (1000) |
| `h.api.fs.search(query, { path?, glob?, ignore_case?, max_results?, max_file_bytes? })` | plain substring hits `{ path, line, text }` (default 100; binary files and files over 1 MiB skipped) |
| `h.api.fs.write(path, text)`, `append(path, text)`, `mkdir(path)` | need `write = true`; `write` returns the bytes written |

Rules: every path is canonicalised (symlinks resolved) and must be inside a
root, so `..` and symlinks cannot escape; relative paths are relative to
the first root; walks stop at depth 32 and 100 000 entries. The policy
belongs to the config generation, so a reload starts with access off until
the new config calls `allow` again.

The model gets file access **only** through tools you write on top of
these functions; give it the narrowest ones you need:

```lua
-- tested
h.api.fs.allow{ roots = { h.api.config.data_dir() } }
h.api.tool.define{
  name = "notes_search", description = "Search my notes for a phrase",
  input_schema = { query = { type = "string", required = true } },
  handler = function(a)
    local hits = h.api.fs.search(a.query, { glob = "**/*.md", max_results = 20 })
    local out = {}
    for _, x in hits do table.insert(out, x.path .. ":" .. x.line .. ": " .. x.text) end
    return #out > 0 and table.concat(out, "\n") or "no matches"
  end,
}
```

[examples/files.lua](../../examples/files.lua) is a complete read-only notes
setup with `notes_list`, `notes_read`, `notes_search` and an `/attach`
command.

## The HTTP guard

`h.api.http` is the only network client Lua has (the defaults' `fetch_url`
and `web_search` use it). All functions are *async* and return
`result, err` instead of raising.

| function | result |
|---|---|
| `h.api.http.request{ url, method?, headers?, body?, json?, timeout? }` | `{ status, ok, url, content_type, headers, body, truncated }` |
| `h.api.http.get(url, opts?)` | GET |
| `h.api.http.post(url, body, opts?)` | POST (`body` a string, or a table sent as JSON) |
| `h.api.http.fetch(url)` | a page as readable text: `{ url, status, content_type, title, text, truncated }` |

What every request goes through:

- **http and https only**; URLs with credentials (`user:pass@`) are refused;
- **public addresses only**: loopback, private (10/8, 172.16/12,
  192.168/16), link-local (including the 169.254.169.254 metadata
  address), CGNAT, documentation, benchmarking, multicast and reserved
  ranges, and their IPv6 equivalents (unique-local, link-local, mapped,
  NAT64, 6to4, Teredo) are refused; so are the names `localhost`,
  `*.localhost`, `*.local`, `*.internal`, `*.home.arpa` and single-label
  names;
- **DNS is checked and pinned**: every address a name resolves to must be
  allowed, and the connection goes to those vetted addresses (no DNS
  rebinding); proxies are disabled;
- **redirects** (at most 5) are followed by Clanker and each hop is checked
  again;
- **caps**: `http.timeout_secs` (15), `http.max_bytes` (2 000 000 bytes read
  at most; `truncated` is set), `http.max_chars` (20 000 characters of text
  from `fetch`).

`http.allow_cidrs` opts specific networks in (by address; the local names
above stay refused):

```lua
-- tested
h.api.config.set{ http = { allow_cidrs = { "192.168.1.0/24", "127.0.0.1/32" }, timeout_secs = 30 } }
h.api.spawn(function()
  local r, err = h.api.http.get("http://localhost:1/")
  assert(r == nil and err:find("local/internal host name", 1, true))
end)
```

## Secrets

`h.api.secret.get(name)` returns an environment variable, else the value in
`<config dir>/secrets.toml` (flat `NAME = "value"` lines), else nil;
`h.api.secret.has(name)` is true for a non-empty value. Providers read
their key through `api_key_env` the same way
([2. Providers](02-providers.md#keys-and-secrets)). Pass a secret to a
tool's HTTP request in Lua; never put it in a tool result, state or a
message.


## OAuth token isolation

Subscription OAuth credentials (`clanker auth login`) follow stricter
isolation than `secrets.toml`:

- **Rust-only storage:** tokens live in `<data dir>/auth/<provider>.json`
  inside a `0700` directory, written atomically (temp file created with
  `0600` permissions + `fsync` + `rename`). Token buffers are zeroized
  on drop in memory.
- **Zero Lua or model exposure:** `h.api.secret.get` and `h.api.config.get`
  cannot read OAuth tokens. Lua only sees non-secret metadata through
  `h.api.auth.status` and `h.api.auth.list`.
- **Hard-blocked from `h.api.fs`:** `<data dir>/auth/` and
  `<config dir>/secrets.toml` are always refused by `h.api.fs` (even if a
  config allows `~`, `<config dir>`, or `<data dir>` as a root, and
  after resolving `..` and symlinks), and are hidden from `fs.list`,
  `fs.glob`, and `fs.search`.
- **Redaction:** all loaded and refreshed access, refresh, and ID tokens are
  scrubbed (`***`) from provider errors, run JSONL event logs, and
  `--json` headless output.
- **Host pinning and no redirects:** OAuth bearer tokens are only sent over
  HTTPS to their pinned official hosts (`api.openai.com` / `auth.openai.com`
  for ChatGPT; `cli-chat-proxy.grok.com` / `auth.x.ai` for Grok) with
  HTTP redirects disabled. Lua `base_url` overrides are rejected.
- **No process spawning:** `clanker auth login` prints the authorization URL
  (or device code) for you to open in your browser rather than spawning a
  browser or shell subprocess.
