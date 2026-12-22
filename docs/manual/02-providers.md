# 2. Providers, keys and models

[Manual index](../MANUAL.md) · previous: [1. Getting started](01-getting-started.md) · next: [3. The defaults](03-defaults.md)

A **provider** is a named API endpoint plus the models it serves. Providers
are set with `h.api.config.set{ providers = ... }`; the built-in config sets
up `openai`, `anthropic`, `gemini` and `chatgpt` for you (see
[3. The defaults](03-defaults.md#providers-and-the-starting-model)).

## Provider kinds and their status

| `kind` | aliases | wire protocol | status |
|---|---|---|---|
| `openai` | `openai_compatible`, `openai-compat`, `openai-compatible` | `POST {base_url}/chat/completions`, SSE streaming, `Authorization: Bearer` | **tested with real keys** (OpenAI and OpenAI-compatible servers) |
| `openai-responses` | `responses`, `openai_responses` | `POST {base_url}/responses`, SSE streaming, `Authorization: Bearer` | implemented and covered by mock-server tests; used by API-key Responses endpoints and subscription OAuth (`chatgpt`, opt-in `grok-oauth`) |
| `anthropic` | `claude` | `POST {base_url}/v1/messages`, SSE, `x-api-key`, `anthropic-version: 2023-06-01` | implemented and covered by mock-server tests; **not yet tested with a real key** |
| `gemini` | `google` | `POST {base_url}/models/{model}:streamGenerateContent?alt=sse`, `x-goog-api-key` | implemented and covered by mock-server tests; **not yet tested with a real key** |

All four stream text, support tool calls (Gemini thought signatures are kept
and sent back), and report token usage. Anthropic "thinking" deltas are
ignored.

## Every provider field

```lua
-- tested
h.api.config.set{
  providers = {
    local_llm = {
      kind = "openai",                       -- required: openai | openai-responses | anthropic | gemini
      base_url = "http://localhost:11434/v1",-- default: the provider's public API
      api_key_env = "LOCAL_KEY",             -- variable (or secrets.toml entry) with the key
      models = { "llama3.1", "qwen2.5" },    -- what pickers and completion offer
      default_model = "llama3.1",            -- default: the first entry of models
      max_tokens = 2048,                     -- reply limit (sent to the API; also the context reserve)
      temperature = 0.2,                     -- sent when set
      context_window = 32768,                -- tokens, for every model of this provider
      context_windows = { ["qwen2.5"] = 131072 }, -- per-model override
      stream_usage = true,                   -- openai only: ask for usage in the stream (default true)
      headers = { ["X-Org"] = "research" },  -- extra HTTP headers (treated as secrets)
    },
  },
  default_model = "local_llm/llama3.1",
}
assert(h.api.model.resolve("local_llm") == "local_llm/llama3.1")
assert(h.api.model.context_window("local_llm/qwen2.5").limit == 131072)
```

| field | default | notes |
|---|---|---|
| `kind` | — (required) | see the table above |
| `base_url` | `https://api.openai.com/v1` (`openai` and `openai-responses`), `https://api.anthropic.com`, `https://generativelanguage.googleapis.com` (Gemini adds `/v1beta` unless the URL already ends in `/v1` or `/v1beta`) | a trailing `/` is fine; rejected when `auth` is `chatgpt` or `grok-oauth` (those are host-pinned) |
| `api_key_env` | `OPENAI_API_KEY` (`openai` and `openai-responses`), `ANTHROPIC_API_KEY`, `GEMINI_API_KEY` | looked up in the environment, then in `<config dir>/secrets.toml` |
| `api_key` | none | an inline key. **Avoid**: it lives in your config file. It is redacted in `h.api.config.get` |
| `models` | `{}` | any model name can still be used with `provider/model` |
| `default_model` | the first of `models` | |
| `max_tokens` | provider default (Anthropic needs one; the defaults set 4096) | `h.api.model.request{ max_tokens = n }` overrides it per request |
| `temperature` | provider default | also per request |
| `context_window`, `context_windows` | see below | used by context trimming |
| `stream_usage` | `true` | turn off for OpenAI-compatible servers that reject `stream_options` |
| `auth` | `"api-key"` | `"api-key"`, `"chatgpt"` (aliases `"chatgpt-oauth"`, `"siwc"`), or `"grok-oauth"` (alias `"grok"`); see [Subscription OAuth](#subscription-oauth-openai-responses) |
| `unofficial` | `false` | required opt-in (`true`) for unofficial OAuth providers such as `grok-oauth` |
| `server_tools` | `{}` | `openai-responses` only: hosted tools the provider runs server-side, e.g. `{ "x_search", "web_search" }`; see [Hosted server tools](#hosted-server-tools-server_tools) |
| `headers` | `{}` | e.g. OpenRouter's `HTTP-Referer`; values are shown as `***` by `config.get` |

Unknown fields are an error (a typo such as `modles` is reported, not
ignored). Provider names must be non-empty and contain no `/`.

`config.set` **merges** into what is already set: tables merge key by key,
lists and plain values replace, and `false` removes a table entry. So
`h.api.config.set{ providers = { openai = { models = {...} } } }` changes
only the model list of the default `openai` provider, and
`h.api.config.set{ providers = { gemini = false } }` removes a provider.

## Keys and secrets

A key is never stored by Clanker. In order, it comes from:

1. `api_key` in the provider table (discouraged);
2. the environment variable named by `api_key_env`;
3. the same name in `<config dir>/secrets.toml`:

```toml
OPENAI_API_KEY = "sk-..."
BRAVE_API_KEY = "..."
```

Your config reads secrets with `h.api.secret.get(name)` (string or nil) and
`h.api.secret.has(name)` (boolean); use them for tool API keys and MCP
tokens. The model has no tool that can read the environment, `secrets.toml`
or your config. Error messages from providers are scrubbed of the key before
they are shown or stored.

## Choosing a model

A model is named by a **spec**:

| spec | means |
|---|---|
| `"openai/gpt-4o"` | that provider, that model (any model name works, listed or not) |
| `"openai"` | that provider's `default_model` |
| `"gpt-4o"` | the first provider that lists this model |
| `nil` | the global `default_model`, else the first provider's default |

```lua
-- tested
h.api.config.set{
  providers = { p = { kind = "openai", models = { "a", "b" } } },
  default_model = "p/b",
}
assert(h.api.model.resolve("a") == "p/a")   -- always "provider/model"
assert(h.api.model.resolve("p") == "p/a")   -- the provider's default model
assert(h.api.model.default() == "p/b")      -- the global default
for _, p in h.api.model.list() do           -- every provider
  -- p.name, p.kind ("openai-compatible" | "openai-responses" | "anthropic" | "gemini"), p.base_url,
  -- p.models, p.default_model, p.has_key
  assert(p.name == "p" and p.kind == "openai-compatible" and p.has_key == false)
end
local cw = h.api.model.context_window("p/a")
-- {limit, reserve, source = "config" | "builtin" | "fallback", provider, model}
assert(cw.limit == 32768 and cw.reserve == 4096 and cw.source == "fallback")
```

With the defaults, `/model` (F2) opens a picker, `/model provider/model` or
`/model name` switches, and `/provider name` switches to a provider's default
model. The choice is saved (state key `clanker.model`) and restored on the
next start.

## Context windows

`h.api.model.context_window(spec)` returns `{limit, reserve, source,
provider, model}`; `limit` is the context size in tokens, resolved in this
order (`source` is `"config"` for 1–2, `"builtin"` for 3, `"fallback"`
for 4):

1. `context_windows[model]` of the provider;
2. the provider's `context_window`;
3. a built-in table, matched by substring of the model name (first match
   wins): `claude` 200 000 · `gemini-1.5-pro` 2 000 000 · `gemini` 1 000 000 ·
   `gpt-4.1` 1 000 000 · `gpt-5` 400 000 · `gpt-4o` 128 000 · `gpt-4-turbo`
   128 000 · `o1`/`o3`/`o4` 200 000 · `grok-4` 256 000 · `grok` 131 072 ·
   `deepseek` 128 000 · `mistral-large` 128 000 · `llama-3` 128 000 ·
   `qwen` 32 768;
4. otherwise 32 768.

The window is used by context trimming
([15. Attachments and context](15-attachments-and-context.md#context-trimming)),
which keeps the conversation under `window - reserve`, where the reserve is
the provider's `max_tokens` or 4096.

## Calling a model yourself

`h.api.model.request{...}` streams one reply and returns a table; the chat
loop of the defaults is built on it. Its options and result are described in
[11. Runs, loops and models](11-runs-and-models.md#hapimodelrequest). A few
useful facts here:

- the request is logged in the run's file as `model.request` and the answer
  as `model.response` (or `model.interrupted` / `model.error`);
- an error (no key, HTTP 401, network down, ...) is **returned** as
  `{ error = "..." }`, not raised, so a loop can show it and carry on;
- `max_tokens` and `temperature` can be given per request.

## Recipes

```lua
-- example only: OpenRouter, Groq, xAI and Ollama side by side
h.api.config.set{
  providers = {
    openrouter = { kind = "openai", base_url = "https://openrouter.ai/api/v1",
                   api_key_env = "OPENROUTER_API_KEY", models = { "anthropic/claude-sonnet-4.5" },
                   headers = { ["HTTP-Referer"] = "https://example.com" } },
    groq   = { kind = "openai", base_url = "https://api.groq.com/openai/v1",
               api_key_env = "GROQ_API_KEY", models = { "llama-3.3-70b-versatile" } },
    xai    = { kind = "openai", base_url = "https://api.x.ai/v1",
               api_key_env = "XAI_API_KEY", models = { "grok-4" } },
    ollama = { kind = "openai", base_url = "http://localhost:11434/v1",
               api_key_env = "OLLAMA_KEY", models = { "llama3.1" }, stream_usage = false },
  },
}
```

Note that the OpenRouter model name contains a `/`: use
`"openrouter/anthropic/claude-sonnet-4.5"` as the spec (the part before the
first `/` is the provider).


## Subscription OAuth (`openai-responses`)

In addition to API keys, Clanker supports OAuth logins for subscription plans
via the `openai-responses` (alias `responses`) provider kind. OAuth tokens
stay strictly on the Rust side under `<data dir>/auth/` (`0700` directory,
`0600` files) and are never exposed to Lua or the model.

### ChatGPT subscription (official)

OpenAI's **Sign in with ChatGPT** open-source program lets local apps send
eligible Responses API requests using your ChatGPT Go, Plus, Pro, or Business
plan. Sign in once from the CLI:

```bash
clanker auth login chatgpt
```

Clanker prints an authorization URL (it never spawns a browser subprocess) and
listens on a local loopback port (`127.0.0.1`). On a remote SSH host, pass
`--port 1455` and forward `-L 1455:127.0.0.1:1455`.

The built-in defaults already include a `chatgpt` provider, so after signing
in you can run `clanker -p chatgpt` (or `/provider chatgpt` in the TUI).
If you define it yourself:

```lua
-- example only: official ChatGPT subscription OAuth
h.api.config.set{
  providers = {
    chatgpt = {
      kind = "openai-responses",
      auth = "chatgpt",
      default_model = "gpt-5.4",
      models = { "gpt-5.4", "gpt-5.4-mini", "gpt-5.3-codex" },
    },
  },
}
```

Notes for `auth = "chatgpt"`:

- Requests are host-pinned to `https://api.openai.com/v1/responses` with
  `store = false` and `stream = true`; `base_url` overrides are rejected.
- Unsupported preview parameters (`max_tokens`, `temperature`) are omitted.
- Access tokens refresh automatically before expiry (serialized so rotating
  refresh tokens never race).

### Grok subscription (unofficial / opt-in)

xAI promotes SuperGrok / X Premium+ OAuth in named partners, but does not yet
have a public self-serve partner program. Clanker includes an **unofficial,
experimental** opt-in device-code login using the public Grok CLI OAuth client:

```bash
clanker auth login grok --unofficial
```

To use it, explicitly add a provider with `auth = "grok-oauth"` and
`unofficial = true` (it is not enabled in the built-in defaults):

```lua
-- example only: opt-in unofficial Grok subscription OAuth
h.api.config.set{
  providers = {
    grok = {
      kind = "openai-responses",
      auth = "grok-oauth",
      unofficial = true,
      default_model = "grok-4",
      models = { "grok-4" },
    },
  },
}
```

Requests are host-pinned to `https://cli-chat-proxy.grok.com/v1/responses`;
`base_url` overrides are rejected.

### Hosted server tools (`server_tools`)

Responses API providers can run some tools on their own servers. Set
`server_tools` on the provider to ask for them:

```lua
-- tested
h.api.config.set{
  providers = {
    grok = {
      kind = "openai-responses",
      auth = "grok-oauth",
      unofficial = true,
      default_model = "grok-4.7",
      models = { "grok-4.7", "grok-4" },
      server_tools = { "x_search", "web_search" },
    },
  },
}
assert(h.api.config.get("providers.grok.server_tools")[2] == "web_search")
```

- **What gets sent.** On every request Clanker appends one
  `{ "type": "x_search" }` / `{ "type": "web_search" }` entry to the
  Responses `tools` array, after your local function tools. `x_search`
  (real-time X/Twitter search) is xAI/Grok only, on Grok OAuth
  (`cli-chat-proxy.grok.com/v1/responses`) or the xAI API
  (`api.x.ai/v1/responses`). `web_search` works on Grok and on OpenAI /
  ChatGPT Responses (`api.openai.com/v1/responses`).
- **The model learns about them from the provider.** You do not write a Lua
  tool or prompt for them: the provider tells the model these tools exist,
  runs the searches on its servers when the model asks, feeds the results
  back to the model, and streams the final answer (with citations) to
  Clanker in the same request. Clanker never executes anything locally for
  them, and the search progress events and hosted output items
  (`web_search_call`, xAI `custom_tool_call` items such as
  `x_keyword_search`) are not treated as local tool calls.
- **Name collisions.** If a local Lua/MCP tool has the same name as a hosted
  tool (for example a local `web_search`), Clanker leaves the local one out
  of that request, because xAI rejects duplicate tool definitions with
  `400 Duplicate function definition provided`. Other local tools are sent
  as usual.
- **Normalizing.** Entries are trimmed, duplicates are dropped (keeping the
  first), and an empty or blank entry is a config error. `server_tools` on
  a provider that does not use the Responses API (`openai`, `anthropic`,
  `gemini` with `auth = "api-key"`) is a config error.
- **Tools off.** Hosted tools belong to the provider configuration, not the
  local tool list, so they are still sent when no local tools are
  registered and when local tools are turned off with `/tools off`,
  `--no-tools`, or `model.request{ tools = false }`. To stop using them,
  remove them from `server_tools` (lists replace on merge, so
  `h.api.config.set{ providers = { grok = { server_tools = { "x_search" } } } }`
  keeps only `x_search`).
- Whether a hosted tool is available depends on the provider, the model and
  your plan or account; the provider reports an error if it is not.

#### Seeing and customising server-side tool calls

When the provider actually runs a hosted tool, the stream says so
(`response.output_item.added` / `response.output_item.done` for items such as
`web_search_call`, `x_search_call`, or xAI `custom_tool_call` items named
`x_keyword_search`). Clanker records each one as a display-only
`server_tool.call` event and shows it in the transcript as soon as it starts,
then updates the same line when it finishes:

```text
  ◆ server · web_search (rust news) · completed
  ◆ server · x_keyword_search ({"query":"rust"}) · in_progress
```

These lines use the `server_tool` theme role (light blue by default, orange in
the built-in dark themes), not the `tool` role of local Lua/MCP tool calls
(`⚙ name(...)`), and the `server` label marks them as run on the provider's
servers. A call still running is shown in italics with `in_progress`; a
`failed` or `interrupted` call uses the `error` colour. With
`glyphs = "ascii"` the ◆ becomes `*`.

They are display only: Clanker never runs anything locally for them, they
never appear in `response.tool_calls`, and they are never sent back to the
model as `function_call` / `function_call_output` items on later turns.

Customise them from Lua:

- **Colour.** Set the `server_tool` role in a theme. Themes that do not
  define it inherit the default colour.
- **Label and layout.** `text.server_tool` is a template (default
  `◆ {label} · {name}{args} · {status}`) with `{icon}` (◆), `{label}`,
  `{name}`, `{args}` (` (summary)` when the stream reported a query or
  input, otherwise empty), `{summary}`, `{status}` and `{kind}` (the raw
  item type, e.g. `custom_tool_call`). `text.server_tool_label` sets
  `{label}` (default `server`). `text.server_tool = false` hides
  server-side tool calls.
- **Per call.** The `server_tool_call` hook receives
  `{id, name, kind, summary, status, phase, run?, display?, hidden?}` each
  time a hosted tool starts, reports its input or finishes (`phase` is
  `start`, `update` or `done`). Return a string, or a table with
  `display = "..."`, to replace that line, or `{ hidden = true }` to hide
  that call.
- **From your loop.** `h.api.model.request` returns the hosted calls of that
  response in `server_tool_calls = {{id, name, kind, summary, status}}`.

```lua
h.api.ui.theme("mine", { extends = "tokyonight", server_tool = "#7dcfff" })
h.api.ui.set_option("text.server_tool_label", "hosted")
h.api.ui.set_option("text.server_tool", "[{label}] {name}{args} · {status}")

h.api.hook.on("server_tool_call", function(ev)
  if ev.name == "x_keyword_search" then
    return { display = "searched X" .. (ev.summary ~= "" and (": " .. ev.summary) or "") }
  end
end)
```

### Inspecting OAuth status from Lua

`h.api.auth.status(provider)` and `h.api.auth.list()` return non-secret
metadata only (`signed_in`, `account_email`, `expires_at`,
`has_refresh_token`, `scopes`, `unofficial`). Tokens are never returned.

```lua
-- tested
local st = h.api.auth.status("chatgpt")
assert(st.provider == "chatgpt" and type(st.signed_in) == "boolean")
```
