//! The Lua API reference, as data. `clanker --api-docs` renders it to Markdown
//! (checked in as docs/API.md), and a test walks the live `h` table in a fresh
//! VM to prove every installed function is documented and every documented
//! `h.*` function exists — so the reference cannot drift from the code.

pub struct Section {
    pub title: &'static str,
    pub intro: &'static str,
    pub entries: &'static [(&'static str, &'static str)],
}

/// `(signature, description)`. A signature starting with `h.` names an installed
/// function (checked by the coverage test); `run:`, `conn:` and `task:` are
/// methods on objects those functions return.
pub const SECTIONS: &[Section] = &[
    Section {
        title: "Globals",
        intro: "Everything lives under the global `h`. `h.version` is the harness version and `h.mode` is `\"tui\"`, `\"headless\"` or `\"mcp-serve\"`. Async functions (marked *async*) may only be called from a task: the config file itself, a loop, hook, handler, tool, UI callback or `h.api.spawn`; they yield cooperatively and are cancellation points.\n\n**Errors.** Functions raise a Lua error (with the config file and line) for arguments of the wrong type and for the cases listed under *Errors*; catch one with `pcall`. Network, model and tool failures are values, not errors: `h.api.http.*` returns `nil, err`, `h.api.model.request` returns `{error = ...}` and `h.api.tool.call` returns `{is_error = true}`.\n\n**Types.** Each entry shows its Luau type; the aliases (`Run`, `Message`, `ToolResult`, ...) are defined in [clanker.d.luau](clanker.d.luau) (`clanker --api-types`), which luau-lsp reads for completion and checking ([manual chapter 20](manual/20-editor-and-reference.md)).",
        entries: &[],
    },
    Section {
        title: "h.api.log",
        intro: "Leveled logging to the frontend (TUI notification area / headless stderr). `h.api.log(...)` is `info`.",
        entries: &[
            (
                "h.api.log.debug(...)",
                "Debug message (shown with `--json` or in the TUI log).",
            ),
            ("h.api.log.info(...)", "Informational message."),
            ("h.api.log.warn(...)", "Warning."),
            (
                "h.api.log.error(...)",
                "Error (headless exit code becomes 1).",
            ),
        ],
    },
    Section {
        title: "h.api.config",
        intro: "Harness settings and facts about the running config. Settings are plain data: `providers`, `default_model`, `http` (guarded-HTTP policy: `timeout_secs`, `max_bytes`, `max_chars`, `allow_cidrs`), `lua` (`timeout_ms`, `memory_mb`), `record` (what the event file keeps: `deltas` (default true) records streamed text as `model.delta` events batched every `delta_ms` (250) or `delta_chars` (1000)), `cancel` (`grace_ms`, default 2000: how long a cancelled tool may finish cooperatively before it is dropped) and `ui` (frontend settings: `input_max_rows`, `tool_preview_lines`, `welcome`; mouse capture is the `--no-mouse` flag).",
        entries: &[
            (
                "h.api.config.set(tbl)",
                "Merge settings. `providers = { name = { kind = \"openai\"|\"openai-responses\"|\"anthropic\"|\"gemini\", base_url?, api_key_env?, auth?, unofficial?, server_tools?, models?, default_model?, max_tokens?, temperature?, context_window?, context_windows?, stream_usage?, headers? } }`. Keys are never stored in config; use `api_key_env` (or the secrets file), or `auth = \"chatgpt\"` / `\"grok-oauth\"` for Rust-managed subscription OAuth. `server_tools = { \"x_search\", \"web_search\" }` (Responses providers only) adds hosted tools that the provider runs on its own servers; a local tool with the same name is not sent.",
            ),
            (
                "h.api.config.get(path?)",
                "Read the merged settings (with the defaults of `http`, `lua`, `record` and `cancel` filled in), or one dotted path (`\"http.max_chars\"`). Secrets are redacted.",
            ),
            (
                "h.api.config.reload()",
                "Ask for a hot reload of the config (the same as saving the file). Runs after the current task yields; errors if a reload is already running.",
            ),
            (
                "h.api.config.reload_diff()",
                "After a hot reload, the tool-registry changes it caused: `{added, removed, changed}` (tool names; also logged as `tools after reload: +a -b ~c` and passed to the `reload` hook as `info.tools`). Nil in the first generation.",
            ),
            (
                "h.api.config.cli()",
                "CLI arguments passed to the config: `{ provider?, model?, resume?, no_tools, exec }` (`-p`, `-m`, `-r`, `--no-tools`; `exec` is true when `-x` prompts were given).",
            ),
            (
                "h.api.config.dir()",
                "Directory of the config file (`require` searches `<dir>/lua/?.lua`).",
            ),
            (
                "h.api.config.data_dir()",
                "The data directory (`runs/`, `state/`, `schedules.json`, `harness.jsonl`, `logs/`, `auth/`).",
            ),
            (
                "h.api.config.source()",
                "Config file path, or `\"<defaults>\"`.",
            ),
            (
                "h.api.config.generation()",
                "VM generation number (increments on every hot reload).",
            ),
            (
                "h.api.config.reloading()",
                "True while a hot reload is evaluating the new config.",
            ),
        ],
    },
    Section {
        title: "h.api.auth",
        intro: "Read-only, non-secret status of Rust-managed subscription OAuth logins stored under `<data dir>/auth/`. OAuth access, refresh, and ID tokens are never exposed to Lua or the model. Sign in from the CLI with `clanker auth login chatgpt` (official) or `clanker auth login grok --unofficial` (unofficial/experimental).",
        entries: &[
            (
                "h.api.auth.status(provider)",
                "Non-secret status table for one OAuth provider (`\"chatgpt\"` or `\"grok\"`): `{ provider, signed_in, account_email?, expires_at?, has_refresh_token, scopes, unofficial }`.",
            ),
            (
                "h.api.auth.list()",
                "Array of non-secret status tables for all supported OAuth providers.",
            ),
        ],
    },
    Section {
        title: "h.api.secret",
        intro: "Read-only access to secrets: environment variables first, then `<config dir>/secrets.toml` (flat `NAME = \"value\"` pairs). Secrets live outside `state/` and no shipped tool can read them.",
        entries: &[
            ("h.api.secret.get(name)", "The secret's value, or nil."),
            (
                "h.api.secret.has(name)",
                "True if the secret is set and non-empty.",
            ),
        ],
    },
    Section {
        title: "h.api.state",
        intro: "Durable JSON key/value state, persisted under `<data>/state/`. The default namespace is `global`, stored at the top level (`state/<key>.json`); other namespaces are subdirectories (`state/<namespace>/<key>.json`) and `run:state()` lives in `runs/<id>/state/`; keys are letters, digits, `-`, `_` and `.` (max 128); `h.api.state.ns(name)` returns a handle with the same methods.",
        entries: &[
            (
                "h.api.state.get(key, default?)",
                "Read a value (or `default`).",
            ),
            (
                "h.api.state.set(key, value)",
                "Write a JSON-compatible value.",
            ),
            ("h.api.state.delete(key)", "Delete a key."),
            ("h.api.state.keys()", "All keys in the namespace."),
            (
                "h.api.state.update(key, fn)",
                "*async* Atomic read-modify-write: `fn(old) -> new`, serialized against other updates and locks on the key.",
            ),
            (
                "h.api.state.lock(name, fn, ...)",
                "*async* Run `fn(...)` holding a named lock shared by every task and run in this process (cross-run coordination). Returns `fn`'s results.",
            ),
            (
                "h.api.state.ns(name)",
                "A namespaced state handle (`get/set/delete/keys/update/lock`).",
            ),
        ],
    },
    Section {
        title: "h.api.time, h.api.json, h.api.util, h.api.spawn",
        intro: "Small utilities.",
        entries: &[
            ("h.api.time.now()", "Unix time in seconds (float)."),
            (
                "h.api.time.iso(ts?)",
                "ISO 8601 string in local time with offset, for unix `ts` or now.",
            ),
            (
                "h.api.time.sleep(secs)",
                "*async* Sleep; a cancellation point.",
            ),
            (
                "h.api.json.encode(v, {pretty?})",
                "Encode a Lua value as JSON.",
            ),
            ("h.api.json.decode(s)", "Decode JSON (`null` becomes nil)."),
            ("h.api.util.urlencode(s)", "Percent-encode a string."),
            ("h.api.util.id()", "A fresh sortable unique id."),
            ("h.api.util.html_to_text(html)", "Readable text from HTML."),
            (
                "h.api.util.truncate(s, n)",
                "Truncate to `n` characters (UTF-8 safe), appending a truncation note.",
            ),
            (
                "h.api.util.estimate_tokens(text | messages)",
                "A rough token count: characters / 4, rounded up (an estimate, not a tokenizer). For a message list: the total (each message adds ~4 for overhead, plus its tool calls and attachments) and a list of per-message counts.",
            ),
            (
                "h.api.spawn(fn, ...)",
                "Run `fn(...)` as a background task with its own cancellation. Returns a task handle.",
            ),
            ("task:cancel()", "Request cancellation of a spawned task."),
            ("task:running()", "True while the spawned task is alive."),
        ],
    },
    Section {
        title: "h.api.cancel",
        intro: "Cooperative cancellation. Async harness calls check it automatically; long pure-Lua work can poll.",
        entries: &[
            (
                "h.api.cancel.requested()",
                "True if the current task (or its run) was asked to cancel. A Lua tool handler sees this during its grace period (`cancel.grace_ms`, default 2 s): it may wrap up and return before it is dropped.",
            ),
            (
                "h.api.cancel.report(outcome)",
                "From a tool handler: report what the interrupted call actually did (a string, or a table merged into earlier reports). It is recorded on `tool.call.interrupted` as the `outcome` (instead of `\"unknown\"`) and shown to the model.",
            ),
            (
                "h.api.cancel.check()",
                "Raise `cancelled` if cancellation was requested.",
            ),
        ],
    },
    Section {
        title: "h.api.http",
        intro: "The only network client available to Lua: http/https only, public addresses only (loopback, private, link-local and metadata ranges are refused, including after redirects and DNS resolution) unless `http.allow_cidrs` opts in, with size and time caps. All functions are *async* and return `result, err`.",
        entries: &[
            (
                "h.api.http.request{url, method?, headers?, body?, json?, timeout?}",
                "Generic request. Result: `{status, ok, url, content_type, headers, body, truncated}`.",
            ),
            ("h.api.http.get(url, opts?)", "GET shorthand."),
            (
                "h.api.http.post(url, body, opts?)",
                "POST shorthand (`body` string, or a table sent as JSON).",
            ),
            (
                "h.api.http.fetch(url)",
                "Fetch a page as readable text: `{url, status, content_type, title, text, truncated}`.",
            ),
        ],
    },
    Section {
        title: "h.api.hook",
        intro: "Event hooks. Core events: `input`, `run_start`, `run_end`, `pre_model_request`, `post_model_response`, `pre_tool_call`, `post_tool_call`, `server_tool_call` (`{id, name, kind, summary, status, phase, run?, display?, hidden?}` each time a hosted server-side tool starts, reports input or finishes; set `display` to replace the transcript line or `hidden = true` to hide it), `on_interrupt` (`info = {kind, run, tool?, call_id?, args?, outcome, result?, partial?, content, target_seq}`; return `{content = ...}` to change what the next turn sees, or `false`/`{cancel = true}` to hide the interruption from it), `on_error` (`{source, message, fatal, run?}` for every recorded error), `pre_context_assembly` (`info = {run, tools, system}` before `run:context` builds the messages; may rewrite it), `post_context_assembly` (`messages, info` after assembly and trimming; may return a replacement list), `schedule_fire`, `reload`, `ready` (once the whole config file has run), `shutdown`, `pre_attach` (a table `{kind, name, content, meta}`; return a modified table, or `false`/`{cancel = reason}` to refuse it), `post_attach` (the added attachment, with `id`, `size`, `lines`), `run_finished` (`run, {id, name}`: a loop's run went idle after handling a message) (also in `h.api.hook.events`). Configs may emit their own events. Handlers run in priority order (higher first); a `pre_*` handler may return a modified table, or `{cancel = reason}`. At transforming points (`pre/post_tool_call`, `pre_model_request`, `post_model_response`, `on_interrupt`, `pre/post_context_assembly`) every handler's effect is recorded in the run file as a `hook.fired` event (`transformed` with before/after, `cancelled`, `no-op`, `error`), so replay never re-runs hooks. A handler error is logged, recorded as an `error` event, reported to `on_error` and skipped; only a handler registered with `fatal = true` aborts: its run is stopped and the error propagates.",
        entries: &[
            (
                "h.api.hook.on(event, fn, {priority?, fatal?})",
                "Register a handler; returns its id.",
            ),
            (
                "h.api.hook.register(event, fn, {priority?, fatal?})",
                "Alias of `h.api.hook.on`.",
            ),
            ("h.api.hook.off(id)", "Remove a handler."),
            (
                "h.api.hook.list()",
                "Registered handlers: `{id, event, priority, fatal}`.",
            ),
            (
                "h.api.hook.emit(event, ...)",
                "*async* Call every handler for `event`.",
            ),
        ],
    },
    Section {
        title: "h.api.model",
        intro: "Model access. The harness has no agent loop of its own: a config's loop calls `request` and decides what to do with the answer.",
        entries: &[
            (
                "h.api.model.request{model?, messages, system?, tools?, temperature?, max_tokens?, run?}",
                "*async* Stream one model response. `tools = true` offers every model-visible tool; a list of names offers those. Streams deltas to the frontend and, when attached to a run (`run` defaults to the current task's run; `false` detaches), appends `model.request`/`model.response` events (plus `model.delta` batches per `record`; `post_model_response` rewrites are what `model.response` keeps, with the provider's answer in `original`). Refuses (`stopped = true`) once the run was asked to stop. Returns `{text, tool_calls = {{id, name, arguments}}, server_tool_calls = {{id, name, kind, summary, status}}, provider, model, usage = {input, output}, error?, interrupted?, cancelled?}`. `server_tool_calls` lists the hosted tools the provider ran on its own servers during this response (display only; never local tool calls). Fires `pre_model_request`/`post_model_response`.",
            ),
            (
                "h.api.model.list()",
                "Configured providers: `{name, kind, base_url, models, default_model, has_key}`.",
            ),
            (
                "h.api.model.resolve(spec?)",
                "Resolve `\"provider/model\"`, `\"provider\"` or a bare model name to `\"provider/model\"`.",
            ),
            (
                "h.api.model.default()",
                "The default `\"provider/model\"`, or nil.",
            ),
            (
                "h.api.model.messages_from_events(events, include_tools?)",
                "Rebuild a chat message list from conversation events.",
            ),
            (
                "h.api.model.context_window(spec?)",
                "`{limit, reserve, source, provider, model}` for a model (default: the default model). `limit` comes from the provider's `context_windows[model]`, then `context_window`, then a built-in table of well-known models, then 32768 (`source` says which: `\"config\"`, `\"builtin\"`, `\"fallback\"`). `reserve` is the provider's `max_tokens` or 4096.",
            ),
        ],
    },
    Section {
        title: "h.api.attach",
        intro: "Attachments waiting for the next message, shown as chips above the input. In the TUI a bracketed paste over `attach.paste_threshold` characters or `attach.paste_lines` lines becomes one (kind `\"paste\"`). On submit they go to the `input` hook as `info.attachments` and are recorded on the `user.message` event (contents over 8 KiB in a sidecar file `runs/<id>/attachments/<hash>-<len>.txt`).",
        entries: &[
            (
                "h.api.attach.add{kind?, name?, content, meta?}",
                "*async* Add an attachment (max 64 MB). Runs `pre_attach` (may rewrite or cancel) then `post_attach`. Returns the id, or nil and `\"cancelled\"`.",
            ),
            (
                "h.api.attach.list()",
                "The pending attachments: `{id, kind, name, content, size, lines, meta}`.",
            ),
            ("h.api.attach.get(id)", "One pending attachment, or nil."),
            ("h.api.attach.remove(id)", "Remove one; true if it existed."),
            ("h.api.attach.clear()", "Remove all; returns how many."),
        ],
    },
    Section {
        title: "h.api.fs",
        intro: "Opt-in file access, off by default: every function raises until the config calls `h.api.fs.allow`. Paths are canonicalised (symlinks resolved) and must stay inside a root; relative paths are relative to the first root; `~` is $HOME. `<data dir>/auth/` and `<config dir>/secrets.toml` are always blocked even inside an allowed root. Nothing can be executed. The model gets no file access unless the config defines tools that use these functions.",
        entries: &[
            (
                "h.api.fs.allow{roots, write?}",
                "Enable access to `roots` (existing directories). Writing needs `write = true`. Calling it again replaces the policy.",
            ),
            (
                "h.api.fs.allowed()",
                "`{roots, write}`, or nil when file access is off.",
            ),
            (
                "h.api.fs.read(path, {max_bytes?})",
                "A file's text (invalid UTF-8 replaced) up to `max_bytes` (default 1 MiB), and whether it was truncated.",
            ),
            (
                "h.api.fs.stat(path)",
                "`{path, type, size, modified}` or nil if missing. `type`: file, dir, symlink, other.",
            ),
            (
                "h.api.fs.list(dir?)",
                "Directory entries `{name, path, type, size}`, sorted.",
            ),
            (
                "h.api.fs.glob(pattern, {path?, max?})",
                "Files under `path` (default: the first root) whose relative path matches (`*`, `?`, `**`); symlinks are not followed. At most `max` (1000).",
            ),
            (
                "h.api.fs.search(query, {path?, glob?, ignore_case?, max_results?, max_file_bytes?})",
                "Plain substring search in text files: `{path, line, text}` hits (default 100; files over 1 MiB and binary files skipped).",
            ),
            (
                "h.api.fs.write(path, text)",
                "Create or replace a file (needs `write = true`). Returns bytes written.",
            ),
            (
                "h.api.fs.append(path, text)",
                "Append to a file (needs `write = true`).",
            ),
            (
                "h.api.fs.mkdir(path)",
                "Create a directory and its parents (needs `write = true`).",
            ),
        ],
    },
    Section {
        title: "h.api.loop and runs",
        intro: "A run is one conversation with an append-only JSONL event file (`runs/<id>/conversation.jsonl`). A loop is a Lua task attached to a run. Many runs may be active at once (parallel runs). Run methods accept both `run:m(x)` and `run.m(x)`.",
        entries: &[
            (
                "h.api.loop.start(fn, {name?, run?, meta?, takeover?, parent?, share?})",
                "Start `fn(run)` as the loop of a new run, or of an existing `run` (id/prefix/name/handle; refused if it already has a live loop unless `takeover`). Also accepts a single table with `fn`. A new run records `parent` (default: the current task's run; `false` for none) and the config hash in `meta.json`; `share = {runs}` shares those runs with it. Returns the run object.",
            ),
            (
                "h.api.run.list()",
                "All saved runs: `{id, name, created, updated, status, active}`.",
            ),
            (
                "h.api.run.open(q)",
                "Open a run object by id, id prefix, name, or `\"last\"`.",
            ),
            ("h.api.run.current()", "The current task's run, or nil."),
            ("h.api.run.active()", "Runs that have a live loop."),
            ("h.api.run.delete(q)", "Delete a run (stops its loop)."),
            (
                "run:receive()",
                "*async* Wait for the next queued input: `text, extra` (`extra` is what `run:send` was given, e.g. `{attachments = ...}`); nil when the run is stopped. Marks the run idle while waiting, and fires `run_finished` when it goes idle after handling a message.",
            ),
            (
                "run:send(text, extra?)",
                "Queue input to the run (as if the user typed it); `extra` (a table, e.g. `{attachments = info.attachments}`) comes back from `receive`.",
            ),
            (
                "run:user(text, source?, {attachments?})",
                "Append a `user.message` event, recording `attachments` (`{kind, name, content, meta}`; large contents go to a sidecar file).",
            ),
            (
                "run:note(text, level?)",
                "Append a visible note (not sent to the model).",
            ),
            (
                "run:append(name, data)",
                "Append a custom event (type `custom`, your name and JSON data).",
            ),
            (
                "run:events({since?, types?})",
                "Read events from the conversation file (`since` = sequence number, `types` = list of event types).",
            ),
            (
                "run:messages({tools?})",
                "The conversation as chat messages (for `h.api.model.request`). User messages keep their `attachments` (`{kind, name, content, lines, size}`) separate; `h.api.model.request` appends any still there to the content in a fenced block, so a config can format them itself first.",
            ),
            (
                "run:context{system?, tools?, assemble?}",
                "*async* The context-assembly point: fires `pre_context_assembly(info)`, rebuilds the messages (as `run:messages`), applies `assemble(messages, info)` (e.g. the defaults' trimming), fires `post_context_assembly(messages, info)`. Returns `messages, info`.",
            ),
            (
                "run:meta()",
                "`{id, name, created, updated, status, active, config_hash?, parent?, model_used?, shared}` (`created`/`updated` in unix seconds; `model_used` is the last `provider/model` that answered).",
            ),
            (
                "run:share(other)",
                "Let this run's model read `other` (id, name or run) with `harness_run_read`, which otherwise reads only the run itself. Recorded in `meta.json` (`shared`).",
            ),
            (
                "run:unshare(other)",
                "Take a share back; true if it was shared.",
            ),
            ("run:shared()", "The ids of the runs shared with this one."),
            (
                "run:set_meta(key, value) / run:set_meta{key = value, ...}",
                "Update metadata: `name` renames the run; other keys are config-owned fields returned by `meta()` (`set_meta(key, nil)` removes one). `id`, `created`, `updated`, `status`, `active`, `config_hash`, `parent`, `model_used` and `shared` are read-only.",
            ),
            ("run:state()", "State handle namespaced to this run."),
            (
                "run:status()",
                "`status, activity`: `\"idle\"`, `\"busy\"` or `\"stopped\"`, and what it is doing (`\"waiting for openai\"`, `\"running fetch_url\"`).",
            ),
            ("run:usage()", "Token totals `{input, output}`."),
            (
                "run:cancel()",
                "Interrupt the current turn now: model I/O is dropped (`model.interrupted`); a running tool is signalled and gets `cancel.grace_ms` to finish before it is dropped (`tool.call.interrupted` with its outcome, `\"unknown\"` unless reported).",
            ),
            (
                "run:stop()",
                "Graceful stop: the current model response and tool calls finish, no new model request starts (`stopped = true`), and `receive` returns nil so the loop ends (the run file remains).",
            ),
            ("run:wait()", "*async* Wait until the loop ends."),
        ],
    },
    Section {
        title: "h.api.tool",
        intro: "One tool registry for Lua tools, attached MCP tools and `harness_*` system tools. Schemas are a Lua table DSL (`{ q = { type = \"string\", required = true, description = \"...\" } }`, `type = \"any\"` for unconstrained) or raw JSON Schema (`{ type = \"object\", properties = ... }`). Arguments are validated before the handler runs. Handlers return a string, a table (JSON), or `{content=, is_error=}`; raising an error becomes an `is_error` result.",
        entries: &[
            (
                "h.api.tool.define{name, description, input_schema | parameters, handler, model_visible?}",
                "Define or replace a tool. `model_visible = false` keeps it callable from Lua/MCP-serve only.",
            ),
            ("h.api.tool.remove(name)", "Remove a tool."),
            (
                "h.api.tool.get(name)",
                "`{name, description, input_schema, kind, origin, model_visible}` or nil: `kind` is `\"domain\"` (Lua), `\"mcp\"` or `\"system\"`; `origin` is `\"domain\"`, `\"mcp:<server>\"` or `\"system\"`.",
            ),
            (
                "h.api.tool.list({model_visible?})",
                "All tools (optionally only model-visible ones).",
            ),
            (
                "h.api.tool.call(name, args, {run?, call_id?, source?})",
                "*async* Call a tool through `pre_tool_call`/`post_tool_call` hooks. Returns `{content, is_error, data?, cancelled?}`; `cancelled` is true when the call was interrupted or never started (the content then says so).",
            ),
            (
                "h.api.tool.enabled(on?)",
                "Get/set the global switch for offering tools to the model.",
            ),
            (
                "h.api.tool.schema(dsl)",
                "Compile a DSL table to JSON Schema (for inspection).",
            ),
        ],
    },
    Section {
        title: "h.api.mcp",
        intro: "External MCP servers, attached only by the config author (the model can never attach one). Connections survive hot reload.",
        entries: &[
            (
                "h.api.mcp.attach{name, transport = {type=\"stdio\", command, args?, env?, cwd?} | {type=\"http\", url, headers?}, expose?, prefix?, timeout?}",
                "*async* Connect and list tools (an identical live connection is reused). `expose = true` adds every tool to the tool registry, a list adds only those, nil/false none; names are `<prefix>_<tool>` (prefix defaults to the server name, `\"\"` keeps bare names). Returns a connection object.",
            ),
            (
                "h.api.mcp.detach(name)",
                "*async* Disconnect and remove its tools.",
            ),
            (
                "h.api.mcp.list()",
                "Connections: `{name, transport, describe, alive, tools, server_info}` (`tools` is the number of tools).",
            ),
            ("h.api.mcp.tools(name)", "Tools of one connection."),
            (
                "h.api.mcp.call(server, tool, args)",
                "*async* Call a tool directly: `{content, is_error, raw}`.",
            ),
            ("h.api.mcp.get(name)", "The connection object, or nil."),
            ("conn:tools()", "Same as `h.api.mcp.tools(conn.name)`."),
            ("conn:call(tool, args)", "*async* Same as `h.api.mcp.call`."),
            ("conn:detach()", "*async* Same as `h.api.mcp.detach`."),
        ],
    },
    Section {
        title: "h.api.handler and h.api.schedule",
        intro: "Durable schedules (persisted in `<data>/schedules.json` with atomic writes, surviving restarts) fire registered handlers. Registering and cancelling a schedule is recorded (`schedule.registered`, `schedule.cancelled`) in its run's file, or in `<data>/harness.jsonl` when it has no run. A schedule whose handler is not registered after a reload is an orphan: it is reported and kept, not fired.",
        entries: &[
            (
                "h.api.handler.register(name, fn, {description?, args_schema?, model_schedulable?})",
                "Register `fn(args, schedule)`: `args` are the schedule's arguments; `schedule` is the schedule (`id`, `args`, `run`, `handler`, ...) plus `schedule_id`, `late_ms`, `fired_at`. `model_schedulable = true` lets the model schedule it via `harness_schedule_add` (its `handler` parameter is an enum of these names).",
            ),
            ("h.api.handler.unregister(name)", "Remove a handler."),
            ("h.api.handler.list()", "Registered handlers."),
            (
                "h.api.schedule.add{handler, delay? | in? | at?, every?, args?, run?, id?, replace?}",
                "Schedule a handler. `delay` (or `[\"in\"]`, the same) seconds or `at` (ISO 8601 / unix); `every` seconds makes it recurring. Returns the schedule id.",
            ),
            ("h.api.schedule.cancel(id)", "Cancel a schedule."),
            (
                "h.api.schedule.get(id)",
                "A schedule `{id, handler, due, due_iso, every?, args, run?, source, fired, created, orphan}` (`due`/`created` in unix seconds; `orphan` when this config has no handler of that name), or nil.",
            ),
            (
                "h.api.schedule.list({handler?})",
                "Pending schedules (as `get`), optionally of one handler.",
            ),
        ],
    },
    Section {
        title: "h.api.system_tools",
        intro: "The `harness_*` system tools: `harness_time_now`, `harness_schedule_add`, `harness_schedule_list`, `harness_schedule_cancel`, `harness_handler_list`, `harness_state_get`, `harness_state_set`, `harness_run_list`, `harness_run_read`. They are ordinary registry tools the model (or config) may call; the config chooses which are on. Scopes: `harness_schedule_add`'s `handler` is an enum of the model-schedulable handlers; `harness_schedule_cancel` cancels only schedules the model created in the calling run; `harness_state_get` reads the whole `state/` area read-only (`key`, `ns/key`, `global/key`, `run/key` for the calling run's state; no key lists everything) except names that look like secrets; `harness_run_read` reads only the calling run and runs shared with it (`run:share`).",
        entries: &[
            (
                "h.api.system_tools.configure{all?, <name> = bool}",
                "Enable/disable system tools (`all` applies first, then per-name overrides).",
            ),
            (
                "h.api.system_tools.list()",
                "`{name, description, enabled}` for each system tool.",
            ),
        ],
    },
    Section {
        title: "h.api.replay",
        intro: "Replay reads a run's event file and reconstructs it without re-executing anything.",
        entries: &[(
            "h.api.replay(q)",
            "`{run, count, events, stats, transcript, messages}` for a run (id, prefix, name, `\"last\"` or handle): `events` is the recorded event sequence itself (`{v, seq, ts, run_id, type, data}` tables, in order; hook effects, interruptions and errors are events, so nothing re-runs). Also `clanker replay <run>` (`--events` prints the sequence as JSONL, `--raw` the file).",
        )],
    },
    Section {
        title: "h.api.ui",
        intro: "Drives the TUI frontend. In headless and mcp-serve modes `h.api.ui.available` is false and every function is a harmless no-op, so one config serves both.",
        entries: &[
            (
                "h.api.ui.command{name, description?, usage?, aliases?, palette?, args?, run}",
                "Add a command (`/name` in the standard editor, `:name` in vim mode); `run(arg_string)` is called when it is entered. `palette = false` keeps it out of the command palette. Redefining a name replaces the command; `aliases = {\"exit\", \"q\"}` adds other names. `args` is a list of completions or a function `(prefix) -> list` for dynamic completion.",
            ),
            (
                "h.api.ui.command_prefix()",
                "What starts a command in the current editor: `\":\"` in vim mode, `\"/\"` otherwise. Use it in notices and usage text.",
            ),
            ("h.api.ui.remove_command(name)", "Remove a slash command."),
            ("h.api.ui.commands()", "Registered commands."),
            (
                "h.api.ui.keymap(key, target, {desc?})",
                "Legacy binding (`\"ctrl+t\"`, `\"f5\"`): maps the key in every editor mode to a built-in action name or a function (`nil` unbinds). Prefer `h.api.keymap.set`.",
            ),
            (
                "h.api.ui.actions()",
                "Built-in actions as `{name, description}`: `help`, `palette`, `quit`, `interrupt`, `reload`, `submit`, `newline`, `clear_input`, `scroll_up`, `scroll_down`, `page_up`, `page_down`, `top`, `bottom`, `next_pane`, `prev_pane`, `history_prev`, `history_next`, `scroll_up_half`, `scroll_down_half`, `keymaps`, `normal_mode`, `insert_mode`, `cmdline`, `noop`, `paste`, `focus_transcript`, `focus_input`, `focus_next`, `focus_prev`, `close_float`, `toggle_focus`, `next_message`, `prev_message`, `next_code_block`, `prev_code_block`, `search_forward`, `search_backward`, `yank_message`, `yank_code_block`, `preview_attachment`, `remove_attachment`, `clear_attachments`, `open_attachment`.",
            ),
            (
                "h.api.ui.set_option(name, value)",
                "Set an option: `editor.mode` (`\"standard\"` default, or `\"vim\"`), `vim.start_mode` (`\"normal\"` default/`\"insert\"`), `vim.cmdline_completion` (`\"tab\"` default/`\"auto\"`), `text.placeholder`, `text.welcome`, `text.hints`, `text.badges`, `text.attachment` (UI text, see docs/manual/08-options.md), `attach.paste_threshold` (chars, default 2000) and `attach.paste_lines` (default 40), `timeoutlen` (ms, default 1000), `leader` (default `\"<Space>\"`), `which_key` (default true), `border` (`\"rounded\"` default, `plain`, `double`, `thick`, `ascii`, `none`), `glyphs` (`\"unicode\"` default or `\"ascii\"`), `clipboard` (`\"osc52\"` default or `\"none\"`). Unknown names and bad values raise.",
            ),
            (
                "h.api.ui.get_option(name)",
                "An option's current value (its default if unset).",
            ),
            (
                "h.api.ui.options()",
                "All options as `{name, default, description}`.",
            ),
            ("h.api.ui.action(name)", "Trigger a built-in action."),
            (
                "h.api.ui.theme(name, def)",
                "Define a theme: a table of role colours (`{bg?, fg, accent, muted, user, assistant, tool, error, ...}`; every role is listed in docs/manual/09-themes.md). Unset roles come from the default theme; an existing name is replaced.",
            ),
            ("h.api.ui.themes()", "Theme names."),
            ("h.api.ui.set_theme(name)", "Switch theme."),
            ("h.api.ui.theme_name()", "Current theme."),
            (
                "h.api.ui.status(segments)",
                "Set the status line: a list of strings or `{text, style?, badge?}`.",
            ),
            (
                "h.api.ui.view{title?, text}",
                "Show text in a read-only viewer (j/k, PgUp/PgDn, g/G scroll; y yanks it; q or Esc closes).",
            ),
            (
                "h.api.ui.layout(tree?)",
                "Set the screen layout: a tree of splits `{\"col\"|\"row\", child, ...}` and leaves `{pane = id}`; each node may set `size` (cells, `\"n%\"` or `\"auto\"`), `fill` (share of the rest by weight, default 1), `min`, `max`. Built-in panes: `header`, `chats`, `input`, `footer`. nil restores the built-in layout.",
            ),
            (
                "h.api.ui.get_layout()",
                "The current layout tree (the built-in one if none was set), in the form `layout` takes.",
            ),
            (
                "h.api.ui.pane{id, render?, run?, title?, border?, focusable?, wrap?, mode?, on_key?, on_event?, on_close?, refresh = {every_ms?, on?}, state?, float?, focus?}",
                "Define (or redefine) a pane. `render(ctx)` returns lines (strings, `{text, style?|fg?, bg?, bold?, italic?, underline?, dim?, reverse?}` spans or lists of spans) and widgets (`{widget=\"list\", items, selected?}`, `{widget=\"gauge\", ratio|value+max, label?}`, `{widget=\"table\", header?, rows, widths?, selected?}`); `ctx = {id, width, height, focused, state}`. `run = id` shows that run's transcript instead. Keys: `h.api.keymap.set(\"pane:<mode>\", ...)` (mode defaults to the id), then `on_key(ctx, key)`. Re-renders on resize/focus, after `on_key`, every `refresh.every_ms`, on the hook events in `refresh.on` (calling `on_event(ctx, event, ...)` first) and on `h.api.ui.refresh`. Errors and timeouts show in the pane. For `header`/`chats`/`input`/`footer` only `title` and `border` apply. Returns the id.",
            ),
            (
                "h.api.ui.float{id, render?|run?, width?, height?, anchor?, row?, col?, z?, closable?, ...}",
                "A pane drawn over the layout: `width`/`height` in cells or `\"n%\"` (default 60%/50%), `anchor` (`center` default, `top`, `bottom`, `left`, `right`, `top_left`, ...), `row`/`col` offsets, `z` order (default 50). Focused when opened (if focusable); Esc or q close it unless `closable = false` (`on_close()` runs). Other fields as `pane`.",
            ),
            (
                "h.api.ui.close(id)",
                "Remove a pane or float (a built-in pane's title/border go back to the defaults).",
            ),
            (
                "h.api.ui.refresh(id?)",
                "Re-render one Lua pane (all without an id).",
            ),
            (
                "h.api.ui.panes()",
                "Every pane: `{id, kind, title, mode?, float?, focusable?, visible}`.",
            ),
            (
                "h.api.ui.pane_state(id)",
                "A Lua pane's `state` table (change it, then `refresh`).",
            ),
            (
                "h.api.ui.set_visible(id, on)",
                "Show or hide a pane (hidden panes take no space; their split's other panes grow).",
            ),
            (
                "h.api.ui.toggle(id)",
                "Flip a pane's visibility; returns true if it is now visible.",
            ),
            ("h.api.ui.visible(id)", "Whether a pane is visible."),
            (
                "h.api.ui.resize(id, delta)",
                "Grow (or shrink with a negative delta) a pane in the layout: its cells, percent or fill weight. Returns the new value.",
            ),
            (
                "h.api.ui.focus(id)",
                "Give the keyboard to a pane: a pane id, `\"input\"` or `\"transcript\"`.",
            ),
            (
                "h.api.ui.glyphs()",
                "The UI glyphs for the current `glyphs` option: `{running, idle, stopped, schedule, attachment, prompt, bar, bullet, separator, ellipsis, check, cross, arrow, up, down, tool, selected, gauge_full, gauge_empty}`.",
            ),
            (
                "h.api.ui.notify(text, level?)",
                "Flash a notification (`info`/`warn`/`error`).",
            ),
            (
                "h.api.ui.show(runs, {focus?})",
                "Show one run or a list of runs (ids, names or run objects) as conversation panes; `focus` is the 1-based index of the pane to focus (default 1).",
            ),
            ("h.api.ui.shown()", "Ids of runs currently shown."),
            ("h.api.ui.focused()", "Id of the focused run, or nil."),
            (
                "h.api.ui.pick{title?, items = {{label, value, hint?}}, current?, on_select, on_preview?, on_cancel?, on_delete?}",
                "Open a picker overlay. Items are strings or `{label, value?, hint?}` (`value` defaults to the label); `current` is the 1-based item selected first. `on_select(value)` fires on Enter, `on_preview(value)` as the selection moves, `on_delete(value)` on the Del key and `on_cancel()` on Esc; all are optional.",
            ),
            (
                "h.api.ui.set_input(text)",
                "Replace the input box contents.",
            ),
            ("h.api.ui.quit()", "Quit the TUI."),
        ],
    },
    Section {
        title: "h.api.keymap",
        intro: "Neovim-style key mappings. Modes: `e` standard editor, `n` vim normal, `i` vim insert, `v` vim visual (`x` is an alias), `c` vim `:` command line, `t` transcript (the Vim-style transcript cursor, any editor), `T` transcript visual, `p` any focused custom pane and `\"pane:<mode>\"` one pane mode; `\"*\"` is all the letter modes. A mode spec is a string of letters (`\"nv\"`), a list (`{\"n\", \"v\"}`) or long names (`\"standard\"`, `\"normal\"`, `\"insert\"`, `\"visual\"`, `\"cmdline\"`, `\"transcript\"`, `\"transcript_visual\"`, `\"pane\"`). Keys use Vim notation: `<C-d>`, `<A-x>`/`<M-x>`, `<S-Tab>`, `<CR>`, `<Esc>`, `<Space>`, `<BS>`, `<Up>`, `<F1>`..`<F24>`, `<lt>`, `<leader>`, and plain characters; a lhs may be a sequence (`gt`, `<leader>ff`). Sequences resolve as in Vim: while keys are a prefix of a longer mapping the editor waits up to `timeoutlen` ms, then fires the longest complete match or passes the keys through. `<leader>` is expanded when the mapping is set. Mappings belong to the config generation, so a reload rebuilds them from scratch; invalid keys and conflicts raise errors at the calling line. They are validated in every mode but only the TUI uses them.",
        entries: &[
            (
                "h.api.keymap.set(modes, lhs, rhs, {desc?, remap?, unique?, action?})",
                "Map `lhs` in `modes`. `rhs` is a built-in action name (see `h.api.ui.actions`), a function `(info)` called with `{mode, lhs}`, or a key sequence replayed to the editor (`\"<Esc>\"`, `\"dd\"`); `action = false` forces a key sequence, `true` an action. Key sequences are not remapped unless `remap = true`. `unique = true` raises if the mapping exists. `rhs = nil` removes the mapping. `desc` appears in the footer, help and which-key.",
            ),
            (
                "h.api.keymap.del(modes, lhs)",
                "Remove a mapping; raises if it does not exist.",
            ),
            (
                "h.api.keymap.list(modes?)",
                "Mappings as `{mode, lhs, desc, remap, action? | keys? | callback?}` (all modes by default).",
            ),
            (
                "h.api.keymap.leader()",
                "The current leader in Vim notation (default `<Space>`).",
            ),
            ("h.api.keymap.actions()", "Same as `h.api.ui.actions()`."),
            ("h.api.keymap.modes()", "Mode letters and their names."),
        ],
    },
];

/// Render the reference as Markdown (docs/API.md).
pub fn markdown() -> String {
    let mut s = String::from(
        "# Clanker Lua API reference\n\n<!-- Generated by `clanker --api-docs` from src/harness/apidoc.rs and src/harness/apitypes.rs; tests keep it in sync with the live `h` table and run the examples. Do not edit by hand. -->\n\n",
    );
    for sec in SECTIONS {
        s.push_str(&format!("## {}\n\n{}\n\n", sec.title, sec.intro));
        for (sig, desc) in sec.entries {
            s.push_str(&format!("- `{sig}`  \n  {desc}"));
            let mut keys: Vec<&str> = sig.split(" / ").map(super::apitypes::key).collect();
            keys.dedup();
            for k in keys {
                if let Some((ty, errors)) = super::apitypes::type_of(k) {
                    s.push_str(&format!("  \n  *Type:* `{k}: {ty}`"));
                    if !errors.is_empty() {
                        s.push_str(&format!("  \n  *Errors:* {errors}"));
                    }
                }
            }
            s.push('\n');
        }
        if !sec.entries.is_empty() {
            s.push('\n');
        }
        if let Some((_, ex)) = EXAMPLES.iter().find(|(t, _)| *t == sec.title) {
            s.push_str(&format!("Example:\n\n```lua\n{ex}```\n\n"));
        }
    }
    s
}

/// Dotted paths of every documented `h.*` function.
/// One runnable example per section, rendered under it in docs/API.md and
/// run by `doc_tests` (the `-- tested` directives work as in the manual).
pub const EXAMPLES: &[(&str, &str)] = &[
    (
        "Globals",
        r#"-- tested
assert(type(h.version) == "string")
assert(h.mode == "tui" or h.mode == "headless" or h.mode == "mcp-serve")
-- errors are raised; catch them with pcall
local ok, err = pcall(h.api.fs.read, "notes.txt")   -- file access is off
assert(not ok and err)
"#,
    ),
    (
        "h.api.log",
        r#"-- tested
h.api.log.info("config loaded", { runs = #h.api.run.list() })
h.api.log.debug("details for the log")
"#,
    ),
    (
        "h.api.config",
        r#"-- tested
h.api.config.set{ http = { timeout_secs = 30 } }
assert(h.api.config.get("http.timeout_secs") == 30)
assert(h.api.config.get("http.max_chars") == 20000)   -- a default
assert(h.api.config.get("no.such.setting") == nil)
assert(type(h.api.config.data_dir()) == "string")
"#,
    ),
    (
        "h.api.auth",
        r#"-- tested
local st = h.api.auth.status("chatgpt")
assert(st.provider == "chatgpt" and type(st.signed_in) == "boolean")
assert(#h.api.auth.list() >= 2)
"#,
    ),
    (
        "h.api.secret",
        r#"-- tested
if h.api.secret.has("BRAVE_API_KEY") then
  h.api.log.info("web search is available")
end
assert(h.api.secret.get("NO_SUCH_SECRET") == nil)
"#,
    ),
    (
        "h.api.state",
        r#"-- tested
h.api.state.set("count", 1)
h.api.state.update("count", function(n) return (n or 0) + 1 end)
assert(h.api.state.get("count") == 2)
assert(h.api.state.get("missing", "fallback") == "fallback")
local notes = h.api.state.ns("notes")
notes.set("todo", { "write docs" })
assert(notes.get("todo")[1] == "write docs")
"#,
    ),
    (
        "h.api.time, h.api.json, h.api.util, h.api.spawn",
        r#"-- tested
local t = h.api.json.decode(h.api.json.encode({ a = 1, list = { 1, 2 } }))
assert(t.a == 1 and #t.list == 2)
assert(h.api.util.urlencode("a b&c") == "a%20b%26c")
assert(h.api.util.html_to_text("<p>Hello <b>world</b></p>"):find("Hello world"))
local started = h.api.time.now()
local task = h.api.spawn(function(secs) h.api.time.sleep(secs) end, 0.01)
h.api.time.sleep(0.05)
assert(not task:running() and h.api.time.now() >= started)
"#,
    ),
    (
        "h.api.cancel",
        r#"-- tested
h.api.tool.define{
  name = "count_slowly", description = "Count to n",
  input_schema = { n = { type = "integer", required = true } },
  handler = function(a)
    for i = 1, a.n do
      if h.api.cancel.requested() then
        h.api.cancel.report("partial")       -- recorded as the outcome
        return "stopped at " .. i
      end
      h.api.time.sleep(0.001)
    end
    return "counted to " .. a.n
  end,
}
assert(h.api.tool.call("count_slowly", { n = 3 }).content == "counted to 3")
"#,
    ),
    (
        "h.api.http",
        r#"-- tested
-- private and loopback addresses are refused by the HTTP guard
local r, err = h.api.http.get("http://127.0.0.1:9/")
assert(r == nil and type(err) == "string")
"#,
    ),
    (
        "h.api.hook",
        r#"-- tested
local seen = {}
local id = h.api.hook.on("my_event", function(x) table.insert(seen, x) end)
h.api.hook.emit("my_event", 42)
h.api.hook.off(id)
h.api.hook.emit("my_event", 43)
assert(#seen == 1 and seen[1] == 42)
"#,
    ),
    (
        "h.api.model",
        r#"-- tested headless
-- mock: Hello!
h.api.config.set{
  providers = { mock = { kind = "openai", base_url = h.api.secret.get("OPENAI_BASE_URL"),
                         api_key_env = "OPENAI_API_KEY", models = { "m1" } } },
  default_model = "mock/m1",
}
assert(h.api.model.resolve() == "mock/m1")
local r = h.api.model.request{ messages = { { role = "user", content = "hi" } } }
assert(r.error == nil and r.text == "Hello!")
"#,
    ),
    (
        "h.api.attach",
        r#"-- tested
local id = h.api.attach.add{ name = "notes.txt", content = "remember the milk" }
local a = h.api.attach.get(id)
assert(a and a.name == "notes.txt")
assert(#h.api.attach.list() == 1)
h.api.attach.remove(id)
assert(#h.api.attach.list() == 0)
"#,
    ),
    (
        "h.api.fs",
        r#"-- tested
assert(h.api.fs.allowed() == nil)               -- off until allowed
local dir = h.api.config.data_dir()
h.api.fs.allow{ roots = { dir }, write = true }
h.api.fs.write("hello.txt", "hi\n")             -- relative to the first root
local text, truncated = h.api.fs.read("hello.txt")
assert(text == "hi\n" and not truncated)
assert(not pcall(h.api.fs.read, "/etc/passwd")) -- outside the roots
"#,
    ),
    (
        "h.api.loop and runs",
        r#"-- tested
local r = h.api.loop.start(function(run)
  run:note("started")
  run:append("my_event", { n = 1 })
end, { name = "demo" })
r:wait()
assert(h.api.run.open("demo").id == r.id)
local custom = r:events{ types = { "custom" } }
assert(#custom == 1 and custom[1].data.name == "my_event" and custom[1].data.data.n == 1)
"#,
    ),
    (
        "h.api.tool",
        r#"-- tested
h.api.tool.define{
  name = "add", description = "Add two numbers",
  input_schema = { a = { type = "number", required = true }, b = { type = "number", required = true } },
  handler = function(args) return tostring(args.a + args.b) end,
}
local r = h.api.tool.call("add", { a = 2, b = 3 })
assert(r.content == "5" and not r.is_error)
assert(h.api.tool.call("add", { a = 2 }).is_error)   -- schema checked
"#,
    ),
    (
        "h.api.mcp",
        r#"-- tested
-- with no servers attached
assert(#h.api.mcp.list() == 0)
assert(h.api.mcp.get("docs") == nil)
"#,
    ),
    (
        "h.api.handler and h.api.schedule",
        r#"-- tested
h.api.handler.register("remind", function(args) h.api.log.info(args.text) end,
  { description = "Log a reminder", model_schedulable = true })
local id = h.api.schedule.add{ handler = "remind", delay = 3600, args = { text = "stretch" } }
local s = h.api.schedule.get(id)
assert(s.handler == "remind" and not s.orphan)
h.api.schedule.cancel(id)
assert(h.api.schedule.get(id) == nil)
"#,
    ),
    (
        "h.api.system_tools",
        r#"-- tested
h.api.system_tools.configure{ all = false, harness_time_now = true }
for _, t in h.api.system_tools.list() do
  assert(t.enabled == (t.name == "harness_time_now"))
end
"#,
    ),
    (
        "h.api.replay",
        r#"-- tested
local r = h.api.loop.start(function(run) run:note("hello") end, { name = "to-replay" })
r:wait()
local rp = h.api.replay("to-replay")
assert(rp.count == #rp.events and rp.events[1].run_id == r.id)
"#,
    ),
    (
        "h.api.ui",
        r#"-- tested
h.api.ui.command{
  name = "hello", description = "Say hello",
  run = function(args) h.api.ui.notify("hello " .. (args or "")) end,
}
h.api.ui.set_option("which_key", false)
assert(h.api.ui.get_option("which_key") == false)
h.api.ui.pane{ id = "clock", title = "Clock", render = function() return { h.api.time.iso() } end }
assert(h.api.ui.visible("clock") ~= nil)
"#,
    ),
    (
        "h.api.keymap",
        r#"-- tested
h.api.keymap.set("n", "<leader>h", function() h.api.ui.notify("hi") end, { desc = "Say hi" })
local found = false
for _, m in h.api.keymap.list("n") do
  if m.desc == "Say hi" then found = true end
end
assert(found)
"#,
    ),
];

#[cfg(test)]
pub fn documented_functions() -> Vec<String> {
    let mut v: Vec<String> = SECTIONS
        .iter()
        .flat_map(|s| s.entries.iter())
        .filter(|(sig, _)| sig.starts_with("h."))
        .map(|(sig, _)| sig.split(['(', '{']).next().unwrap_or(sig).to_string())
        .collect();
    v.sort();
    v.dedup();
    v
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::harness::testkit::run;

    #[test]
    fn every_installed_function_is_documented_and_vice_versa() {
        let walk = r#"
local out = {}
local function walk(t, p, seen)
  if seen[t] then return end
  seen[t] = true
  for k, v in pairs(t) do
    local q = p .. "." .. tostring(k)
    if type(v) == "function" then table.insert(out, q)
    elseif type(v) == "table" then walk(v, q, seen) end
  end
end
walk(h, "h", {})
table.sort(out)
h.api.log.info("FNS " .. table.concat(out, ","))
"#;
        let o = run(walk, Default::default());
        let line = o
            .infos()
            .into_iter()
            .find(|l| l.starts_with("FNS "))
            .expect("walk output");
        let mut live: Vec<String> = line[4..].split(',').map(String::from).collect();
        live.sort();
        let docs = documented_functions();
        let undocumented: Vec<_> = live.iter().filter(|f| !docs.contains(f)).collect();
        let missing: Vec<_> = docs.iter().filter(|f| !live.contains(f)).collect();
        assert!(undocumented.is_empty(), "undocumented: {undocumented:?}");
        assert!(
            missing.is_empty(),
            "documented but not installed: {missing:?}"
        );
    }

    #[test]
    fn config_guide_snippets_run() {
        let md = include_str!("../../docs/CONFIG.md");
        let mut code = String::new();
        for block in md.split("```lua\n").skip(1) {
            code.push_str(block.split("```").next().unwrap_or(""));
            code.push('\n');
        }
        assert!(code.contains("h.api.loop.start"), "snippets found");
        let o = run(&code, Default::default());
        o.assert_ok();
    }

    #[test]
    fn docs_api_md_is_up_to_date() {
        let on_disk = std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/docs/API.md"))
            .unwrap_or_default();
        assert!(
            on_disk == markdown(),
            "docs/API.md is stale: run `cargo run -- --api-docs > docs/API.md`"
        );
    }
}
