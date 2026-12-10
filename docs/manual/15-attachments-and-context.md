# 15. Attachments and context

[Manual index](../MANUAL.md) · previous: [14. Tutorial](14-tutorial-agent.md) · next: [16. Files, HTTP and security](16-files-http-security.md)

What the model sees on each request is built from the conversation file:
the messages, their attachments, and whatever your config's context
strategy keeps. This chapter covers each piece.

## Attachments

An attachment is a piece of content sent **with** a message but kept
separate from its text: a large paste, a file your config read, any text
your Lua produces. In the TUI they show as chips above the input
([4. Using the TUI](04-tui.md#attachments)).

```lua
-- tested
h.api.spawn(function()
  local id = h.api.attach.add{ kind = "note", name = "todo.txt", content = "buy milk\ncall bob\n",
                               meta = { source = "example" } }
  local a = h.api.attach.get(id)
  assert(a.name == "todo.txt" and a.lines == 2 and a.size == 18)
  assert(#h.api.attach.list() == 1)
  assert(h.api.attach.remove(id) and h.api.attach.clear() == 0)
end)
```

| function | does |
|---|---|
| `h.api.attach.add{ kind?, name?, content, meta? }` | *async* add one (max 64 MB); runs `pre_attach` (may rewrite or refuse) and `post_attach`; returns the id, or `nil, "cancelled"` |
| `h.api.attach.list()` | pending attachments: `{ id, kind, name, content, size, lines, meta }` |
| `h.api.attach.get(id)`, `remove(id)`, `clear()` | one / remove one (true if it existed) / remove all (returns how many) |

The lifecycle:

1. **Pending.** A bracketed paste over `attach.paste_threshold` characters
   (2000) or `attach.paste_lines` lines (40) becomes one (kind `"paste"`,
   name "Pasted text"), and so does anything your config adds.
2. **Submitted.** On Enter the pending attachments are taken off the input
   and passed to the `input` hook as `info.attachments`. Your loop records
   them with the message: `run:user(text, "user", { attachments = ... })`
   (the defaults do).
3. **Recorded.** The `user.message` event stores each attachment's
   `kind`, `name`, `size`, `lines` and `meta`; contents up to 8 KiB inline,
   larger ones once in `runs/<id>/attachments/<hash>-<len>.txt` (referenced
   by `file`).
4. **Sent.** `run:messages()` returns user messages with an `attachments`
   list (`{ kind, name, content, lines, size }`, contents read back from the
   sidecar files). If the config does not format them, `h.api.model.request`
   appends any still there to the message content in a fenced block; the
   defaults format them first with `M.format_attachments` (each becomes
   `[attachment: name]` followed by a fenced block whose fence is longer
   than any backtick run inside).

Refuse or rewrite attachments with hooks:

```lua
-- tested
h.api.hook.on("pre_attach", function(a)
  if #a.content > 1000000 then return { cancel = "too large for this model" } end
  a.name = a.name:gsub("%s+", "_")
  return a
end)
```

Replace the formatter with `setup{ attach_format = function(messages) ...
end }` (it gets every message and returns the list).
[examples/files.lua](../../examples/files.lua) adds an `/attach <path>`
command that reads a file with `h.api.fs` ([16](16-files-http-security.md))
and attaches it.

## Context assembly

`run:context{ system?, tools?, assemble? }` (*async*) is the one place
where a request's messages are built:

1. `pre_context_assembly(info)` fires with `info = { run, tools, system }`
   (hooks may change it, e.g. turn `tools` off to drop tool messages);
2. the messages are rebuilt from the conversation file (as
   `run:messages{ tools = info.tools }`);
3. `assemble(messages, info)`, if given, transforms them (formatting,
   trimming) and returns the new list;
4. `post_context_assembly(messages, info)` fires; hooks may return a
   replacement list (e.g. to pin a message or redact text).

It returns `messages, info`. The defaults' `M.prepare(run, system)` is
`run:context{ system = system, assemble = M.assemble }`, so hooks apply to
every turn of the built-in agent; your own loop gets the same by calling
`run:context` instead of `run:messages`.

```lua
-- tested
h.api.hook.on("post_context_assembly", function(messages, info)
  table.insert(messages, 1, { role = "user", content = "(Project: Clanker docs)" })
  return messages
end)
h.api.loop.start(function(run)
  run:user("hello")
  local msgs = run:context{ system = "Be brief." }
  assert(#msgs == 2 and msgs[1].content == "(Project: Clanker docs)" and msgs[2].content == "hello")
end)
```

## Context trimming

The defaults keep each request inside the model's context window. Before a
request, `M.assemble` estimates tokens and calls the strategy
`setup{ context = fn }` (default `M.fit_context`):

```text
fn(messages, info) -> messages[, { omitted = n, tokens = t }]
```

with `info = { model, provider, limit, reserve, system_tokens, tokens,
total, run }`: `limit` is the context window
([2. Providers](02-providers.md#context-windows)), `reserve` the room left
for the answer (the provider's `max_tokens` or 4096), `tokens` the
estimate per message and `total` their sum.

`M.fit_context` keeps everything when it fits in
`limit - reserve - system_tokens`. Otherwise it keeps the newest **whole
turns** (a turn starts at a user message, so a tool call is never split
from its result), always the last turn, and prefixes the first kept
message with `[n earlier messages omitted]`. When what is left out changes,
a `custom` event named `context.trimmed` (`{ omitted, kept, tokens, limit }`)
is appended, so the transcript and replay show it.

```lua
-- tested with defaults
require("clanker.defaults").setup{
  context = function(messages, info)              -- keep only the last 20 messages
    if #messages <= 20 then return messages end
    local out = {}
    for i = #messages - 19, #messages do table.insert(out, messages[i]) end
    return out, { omitted = #messages - 20 }
  end,
}
```

`setup{ context = false }` sends the whole conversation.
`h.api.util.estimate_tokens(text | messages)` is the estimator (characters
/ 4, rounded up, plus about 4 per message; for a list it also returns the
per-message counts); it is an estimate, not a tokenizer.
