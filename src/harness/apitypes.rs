//! Luau types for the Lua API reference ([`super::apidoc`]): one type per
//! documented function or method, plus the shared type aliases. They are
//! rendered under each entry in docs/API.md and generated as a Luau
//! definition file (`clanker --api-types`, checked in as
//! docs/clanker.d.luau) for luau-lsp. Tests keep the table complete, the
//! file up to date and the syntax valid.

/// Shared aliases, in dependency-free order (Luau resolves them lazily).
pub const ALIASES: &[(&str, &str)] = &[
    ("Json", "any"),
    ("JsonTable", "{ [string]: any }"),
    ("Level", "\"debug\" | \"info\" | \"warn\" | \"error\""),
    ("Usage", "{ input: number, output: number }"),
    (
        "ToolCall",
        "{ id: string, name: string, arguments: JsonTable, signature: string? }",
    ),
    (
        "ServerToolCall",
        "{ id: string, name: string, kind: string, summary: string, status: string }",
    ),
    (
        "MessageAttachment",
        "{ kind: string, name: string, content: string, lines: number, size: number }",
    ),
    (
        "Message",
        "{ role: \"system\" | \"user\" | \"assistant\" | \"tool\" | \"notice\", content: string, tool_calls: { ToolCall }?, tool_call_id: string?, name: string?, attachments: { MessageAttachment }? }",
    ),
    (
        "ModelRequest",
        "{ model: string?, messages: { Message }, system: string?, tools: (boolean | { string })?, temperature: number?, max_tokens: number?, run: (Run | string | false)? }",
    ),
    (
        "ModelResult",
        "{ text: string, tool_calls: { ToolCall }, server_tool_calls: { ServerToolCall }?, provider: string?, model: string?, usage: Usage?, error: string?, interrupted: boolean?, cancelled: boolean?, stopped: boolean? }",
    ),
    (
        "AuthStatus",
        "{ provider: string, signed_in: boolean, account_email: string?, expires_at: number?, has_refresh_token: boolean, scopes: { string }, unofficial: boolean }",
    ),
    (
        "ProviderInfo",
        "{ name: string, kind: string, base_url: string?, models: { string }, default_model: string?, has_key: boolean }",
    ),
    (
        "ContextWindow",
        "{ limit: number, reserve: number, source: \"config\" | \"builtin\" | \"fallback\", provider: string, model: string }",
    ),
    (
        "Event",
        "{ v: number, seq: number, ts: number, run_id: string, type: string, data: JsonTable }",
    ),
    (
        "RunMeta",
        "{ id: string, name: string, created: number, updated: number, status: RunStatus, active: boolean, config_hash: string?, parent: string?, model_used: string?, shared: { string }, [string]: any }",
    ),
    ("RunStatus", "\"idle\" | \"busy\" | \"stopped\""),
    (
        "RunInfo",
        "{ id: string, name: string, created: number, updated: number, status: RunStatus, active: boolean }",
    ),
    ("RunRef", "Run | string"),
    (
        "StateNs",
        "{ get: (key: string, default: any?) -> any, set: (key: string, value: Json) -> (), delete: (key: string) -> (), keys: () -> { string }, update: (key: string, fn: (old: any) -> any) -> any, lock: (name: string, fn: (...any) -> ...any, ...any) -> ...any }",
    ),
    (
        "ContextInfo",
        "{ run: string, tools: boolean, system: string?, [string]: any }",
    ),
    (
        "LoopOpts",
        "{ fn: ((run: Run) -> ())?, name: string?, run: RunRef?, meta: JsonTable?, takeover: boolean?, parent: (RunRef | false)?, share: { RunRef }? }",
    ),
    (
        "HttpOpts",
        "{ method: string?, headers: { [string]: string }?, body: string?, json: Json?, timeout: number? }",
    ),
    (
        "HttpRequest",
        "{ url: string, method: string?, headers: { [string]: string }?, body: string?, json: Json?, timeout: number? }",
    ),
    (
        "HttpResponse",
        "{ status: number, ok: boolean, url: string, content_type: string, headers: { [string]: string }, body: string, truncated: boolean }",
    ),
    (
        "FetchResult",
        "{ url: string, status: number, content_type: string, title: string, text: string, truncated: boolean }",
    ),
    (
        "HookInfo",
        "{ id: number, event: string, priority: number, fatal: boolean }",
    ),
    (
        "Attachment",
        "{ id: number, kind: string, name: string, content: string, size: number, lines: number, meta: Json }",
    ),
    (
        "FsEntry",
        "{ name: string, path: string, type: \"file\" | \"dir\" | \"symlink\" | \"other\", size: number }",
    ),
    (
        "FsStat",
        "{ path: string, type: \"file\" | \"dir\" | \"symlink\" | \"other\", size: number, modified: number }",
    ),
    ("FsHit", "{ path: string, line: number, text: string }"),
    (
        "ToolResult",
        "{ content: string, is_error: boolean, data: Json?, cancelled: boolean? }",
    ),
    (
        "ToolCallInfo",
        "{ call_id: string?, source: string?, run: string? }",
    ),
    (
        "ToolDef",
        "{ name: string, description: string, input_schema: JsonTable?, parameters: JsonTable?, handler: (args: JsonTable, call: ToolCallInfo) -> any, model_visible: boolean? }",
    ),
    (
        "ToolInfo",
        "{ name: string, description: string, input_schema: JsonTable, kind: \"domain\" | \"mcp\" | \"system\", origin: string, model_visible: boolean }",
    ),
    (
        "McpTransport",
        "{ type: \"stdio\", command: string, args: { string }?, env: { [string]: string }?, cwd: string? } | { type: \"http\", url: string, headers: { [string]: string }? }",
    ),
    (
        "McpAttach",
        "{ name: string, transport: McpTransport, expose: (boolean | { string })?, prefix: string?, timeout: number? }",
    ),
    (
        "McpResult",
        "{ content: string, is_error: boolean, raw: Json }",
    ),
    (
        "McpTool",
        "{ name: string, description: string?, input_schema: JsonTable? }",
    ),
    (
        "McpInfo",
        "{ name: string, transport: string, describe: string, alive: boolean, tools: number, server_info: Json }",
    ),
    (
        "HandlerOpts",
        "{ description: string?, args_schema: JsonTable?, model_schedulable: boolean? }",
    ),
    (
        "HandlerInfo",
        "{ name: string, model_schedulable: boolean, description: string, args_schema: Json }",
    ),
    (
        "Schedule",
        "{ id: string, handler: string, due: number, due_iso: string, every: number?, args: Json, run: string?, source: string, fired: number, created: number, orphan: boolean? }",
    ),
    (
        "FiredSchedule",
        "Schedule & { schedule_id: string, late_ms: number, fired_at: number }",
    ),
    (
        "ScheduleAdd",
        "{ handler: string, delay: number?, [\"in\"]: number?, at: (number | string)?, every: number?, args: JsonTable?, run: RunRef?, id: string?, replace: boolean? }",
    ),
    (
        "ReplayResult",
        "{ run: string, count: number, events: { Event }, stats: { [string]: number }, transcript: string, messages: { Message } }",
    ),
    (
        "Command",
        "{ name: string, description: string?, usage: string?, aliases: { string }?, palette: boolean?, args: ({ string } | (prefix: string) -> { string })?, run: (arg: string) -> () }",
    ),
    (
        "CommandInfo",
        "{ name: string, description: string, usage: string, aliases: { string }, palette: boolean }",
    ),
    ("NamedItem", "{ name: string, description: string }"),
    (
        "OptionInfo",
        "{ name: string, default: any, description: string }",
    ),
    (
        "Span",
        "{ text: string, style: string?, fg: string?, bg: string?, bold: boolean?, italic: boolean?, underline: boolean?, dim: boolean?, reverse: boolean? }",
    ),
    (
        "Block",
        "string | Span | { string | Span } | { widget: \"list\", items: { string | { string | Span } }, selected: number? } | { widget: \"gauge\" | \"progress\", ratio: number?, value: number?, max: number?, label: string?, style: string? } | { widget: \"table\", rows: { { string } }, header: { string }?, widths: { number }?, selected: number? }",
    ),
    (
        "PaneCtx",
        "{ id: string, width: number, height: number, focused: boolean, state: { [any]: any } }",
    ),
    (
        "Pane",
        "{ id: string, render: ((ctx: PaneCtx) -> (string | { Block }))?, run: string?, title: string?, border: string?, focusable: boolean?, wrap: boolean?, mode: string?, on_key: ((ctx: PaneCtx, key: string) -> ())?, on_event: ((ctx: PaneCtx, event: string, ...any) -> ())?, on_close: (() -> ())?, refresh: { every_ms: number?, on: { string }? }?, state: { [any]: any }? }",
    ),
    (
        "Float",
        "Pane & { width: (number | string)?, height: (number | string)?, anchor: string?, row: number?, col: number?, z: number?, closable: boolean?, focus: boolean? }",
    ),
    (
        "PaneInfo",
        "{ id: string, kind: \"lua\" | \"builtin\" | \"transcript\", title: string, mode: string?, float: boolean?, focusable: boolean?, visible: boolean }",
    ),
    ("LayoutNode", "{ [any]: any }"),
    (
        "StatusSegment",
        "string | { text: string, style: string?, badge: boolean? }",
    ),
    (
        "PickItem",
        "string | { label: string, value: any?, hint: string? }",
    ),
    (
        "Pick",
        "{ title: string?, items: { PickItem }, current: any?, on_select: ((value: any) -> ())?, on_preview: ((value: any) -> ())?, on_cancel: (() -> ())?, on_delete: ((value: any) -> ())? }",
    ),
    ("Modes", "string | { string }"),
    (
        "KeyRhs",
        "string | ((info: { mode: string, lhs: string }) -> ()) | nil",
    ),
    (
        "KeymapOpts",
        "{ desc: string?, remap: boolean?, unique: boolean?, action: boolean? }",
    ),
    (
        "KeymapInfo",
        "{ mode: string, lhs: string, desc: string, remap: boolean, action: string?, keys: string?, callback: boolean? }",
    ),
    ("Glyphs", "{ [string]: string }"),
    (
        "CliArgs",
        "{ provider: string?, model: string?, resume: string?, no_tools: boolean, exec: boolean }",
    ),
    (
        "ReloadDiff",
        "{ added: { string }, removed: { string }, changed: { string } }",
    ),
];

/// `(entry key, Luau type, errors)`. The key is the documented signature up
/// to `(` or `{` (`h.api.state.get`, `run:receive`). `errors` is `""` when
/// the function raises only for arguments of the wrong type.
pub const TYPES: &[(&str, &str, &str)] = &[
    ("h.api.log.debug", "(...any) -> ()", ""),
    ("h.api.log.info", "(...any) -> ()", ""),
    ("h.api.log.warn", "(...any) -> ()", ""),
    ("h.api.log.error", "(...any) -> ()", ""),
    (
        "h.api.config.set",
        "(settings: JsonTable) -> ()",
        "Raises on unknown keys and invalid values (`htttp = {}`, a negative timeout, a bad CIDR).",
    ),
    (
        "h.api.config.get",
        "(path: string?) -> any",
        "An unknown path returns nil.",
    ),
    (
        "h.api.config.reload",
        "() -> ()",
        "Raises if a reload is already running.",
    ),
    ("h.api.config.reload_diff", "() -> ReloadDiff?", ""),
    ("h.api.config.cli", "() -> CliArgs", ""),
    ("h.api.config.dir", "() -> string", ""),
    ("h.api.config.data_dir", "() -> string", ""),
    ("h.api.config.source", "() -> string", ""),
    ("h.api.config.generation", "() -> number", ""),
    ("h.api.config.reloading", "() -> boolean", ""),
    (
        "h.api.auth.status",
        "(provider: string) -> AuthStatus",
        "Raises if provider is unknown.",
    ),
    ("h.api.auth.list", "() -> { AuthStatus }", ""),
    ("h.api.secret.get", "(name: string) -> string?", ""),
    ("h.api.secret.has", "(name: string) -> boolean", ""),
    (
        "h.api.state.get",
        "(key: string, default: any?) -> any",
        "Raises for an invalid key name or a corrupt file.",
    ),
    (
        "h.api.state.set",
        "(key: string, value: Json) -> ()",
        "Raises for an invalid key or a value that is not JSON-compatible (functions, cycles).",
    ),
    (
        "h.api.state.delete",
        "(key: string) -> ()",
        "Raises for an invalid key.",
    ),
    ("h.api.state.keys", "() -> { string }", ""),
    (
        "h.api.state.update",
        "(key: string, fn: (old: any) -> any) -> any",
        "Re-raises an error from `fn` (the value is unchanged).",
    ),
    (
        "h.api.state.lock",
        "(name: string, fn: (...any) -> ...any, ...any) -> ...any",
        "Re-raises an error from `fn` (the lock is released).",
    ),
    (
        "h.api.state.ns",
        "(name: string) -> StateNs",
        "Raises for an invalid namespace name.",
    ),
    ("h.api.time.now", "() -> number", ""),
    ("h.api.time.iso", "(ts: number?) -> string", ""),
    (
        "h.api.time.sleep",
        "(secs: number) -> ()",
        "Raises `cancelled` when the task is cancelled while sleeping.",
    ),
    (
        "h.api.json.encode",
        "(value: any, opts: { pretty: boolean? }?) -> string",
        "Raises for values JSON cannot represent (functions, cycles).",
    ),
    (
        "h.api.json.decode",
        "(s: string) -> any",
        "Raises on invalid JSON, with the position.",
    ),
    ("h.api.util.urlencode", "(s: string) -> string", ""),
    ("h.api.util.id", "() -> string", ""),
    ("h.api.util.html_to_text", "(html: string) -> string", ""),
    (
        "h.api.util.truncate",
        "(s: string, n: number) -> string",
        "",
    ),
    (
        "h.api.util.estimate_tokens",
        "(input: string | { Message }) -> (number, { number }?)",
        "",
    ),
    (
        "h.api.spawn",
        "(fn: (...any) -> ...any, ...any) -> Task",
        "Errors inside `fn` are logged (and reported to `on_error`), not raised to the caller.",
    ),
    ("task:cancel", "(self: Task) -> ()", ""),
    ("task:running", "(self: Task) -> boolean", ""),
    ("h.api.cancel.requested", "() -> boolean", ""),
    (
        "h.api.cancel.report",
        "(outcome: string | { outcome: string?, content: string?, is_error: boolean?, data: Json? }) -> boolean",
        "Returns false (does not raise) outside a tool call.",
    ),
    (
        "h.api.cancel.check",
        "() -> ()",
        "Raises `cancelled` if cancellation was requested.",
    ),
    (
        "h.api.http.request",
        "(req: HttpRequest) -> (HttpResponse?, string?)",
        "Never raises for network errors: returns `nil, err` (blocked address, DNS failure, timeout, too many redirects).",
    ),
    (
        "h.api.http.get",
        "(url: string, opts: HttpOpts?) -> (HttpResponse?, string?)",
        "Returns `nil, err` like `request`.",
    ),
    (
        "h.api.http.post",
        "(url: string, body: string | JsonTable, opts: HttpOpts?) -> (HttpResponse?, string?)",
        "Returns `nil, err` like `request`.",
    ),
    (
        "h.api.http.fetch",
        "(url: string) -> (FetchResult?, string?)",
        "Returns `nil, err` like `request`.",
    ),
    (
        "h.api.hook.on",
        "(event: string, fn: (...any) -> any, opts: { priority: number?, fatal: boolean? }?) -> number",
        "Raises for an invalid event name.",
    ),
    (
        "h.api.hook.register",
        "(event: string, fn: (...any) -> any, opts: { priority: number?, fatal: boolean? }?) -> number",
        "Raises for an invalid event name.",
    ),
    ("h.api.hook.off", "(id: number) -> boolean", ""),
    ("h.api.hook.list", "() -> { HookInfo }", ""),
    (
        "h.api.hook.emit",
        "(event: string, ...any) -> ()",
        "Handler errors are logged and skipped; a `fatal` handler's error propagates.",
    ),
    (
        "h.api.model.request",
        "(req: ModelRequest) -> ModelResult",
        "Provider failures are returned in `error`, not raised. Raises for an unresolvable `model` or malformed `messages`; a failing `fatal` hook propagates.",
    ),
    ("h.api.model.list", "() -> { ProviderInfo }", ""),
    (
        "h.api.model.resolve",
        "(spec: string?) -> string",
        "Raises when nothing matches or no default is configured.",
    ),
    ("h.api.model.default", "() -> string?", ""),
    (
        "h.api.model.messages_from_events",
        "(events: { Event }, include_tools: boolean?) -> { Message }",
        "",
    ),
    (
        "h.api.model.context_window",
        "(spec: string?) -> ContextWindow",
        "Raises when the model cannot be resolved.",
    ),
    (
        "h.api.attach.add",
        "(a: { kind: string?, name: string?, content: string, meta: Json? }) -> (number?, string?)",
        "Raises over 64 MB. A refused attachment returns `nil, \"cancelled\"`.",
    ),
    ("h.api.attach.list", "() -> { Attachment }", ""),
    ("h.api.attach.get", "(id: number) -> Attachment?", ""),
    ("h.api.attach.remove", "(id: number) -> boolean", ""),
    ("h.api.attach.clear", "() -> number", ""),
    (
        "h.api.fs.allow",
        "(policy: { roots: { string }, write: boolean? }) -> ()",
        "Raises if a root does not exist or is not a directory.",
    ),
    (
        "h.api.fs.allowed",
        "() -> { roots: { string }, write: boolean }?",
        "",
    ),
    (
        "h.api.fs.read",
        "(path: string, opts: { max_bytes: number? }?) -> (string, boolean)",
        "Raises while file access is off, for paths outside the roots, and for missing files.",
    ),
    (
        "h.api.fs.stat",
        "(path: string) -> FsStat?",
        "Raises while file access is off or outside the roots.",
    ),
    (
        "h.api.fs.list",
        "(dir: string?) -> { FsEntry }",
        "Raises while file access is off, outside the roots, or if `dir` is not a directory.",
    ),
    (
        "h.api.fs.glob",
        "(pattern: string, opts: { path: string?, max: number? }?) -> { string }",
        "Raises while file access is off or outside the roots.",
    ),
    (
        "h.api.fs.search",
        "(query: string, opts: { path: string?, glob: string?, ignore_case: boolean?, max_results: number?, max_file_bytes: number? }?) -> { FsHit }",
        "Raises while file access is off or outside the roots.",
    ),
    (
        "h.api.fs.write",
        "(path: string, text: string) -> number",
        "Raises unless `write = true`, and outside the roots.",
    ),
    (
        "h.api.fs.append",
        "(path: string, text: string) -> ()",
        "Raises unless `write = true`, and outside the roots.",
    ),
    (
        "h.api.fs.mkdir",
        "(path: string) -> ()",
        "Raises unless `write = true`, and outside the roots.",
    ),
    (
        "h.api.loop.start",
        "(fn: ((run: Run) -> ()) | LoopOpts, opts: LoopOpts?) -> Run",
        "Raises if `run` already has a live loop (without `takeover`) or does not exist.",
    ),
    ("h.api.run.list", "() -> { RunInfo }", ""),
    (
        "h.api.run.open",
        "(q: RunRef) -> Run",
        "Raises when nothing matches or an id prefix is ambiguous.",
    ),
    ("h.api.run.current", "() -> Run?", ""),
    ("h.api.run.active", "() -> { Run }", ""),
    (
        "h.api.run.delete",
        "(q: RunRef) -> ()",
        "Raises when nothing matches.",
    ),
    ("run:receive", "(self: Run) -> (string?, any)", ""),
    (
        "run:send",
        "(self: Run, text: string, extra: JsonTable?) -> ()",
        "",
    ),
    (
        "run:user",
        "(self: Run, text: string, source: string?, opts: { attachments: { MessageAttachment }? }?) -> number",
        "Raises if the event cannot be written.",
    ),
    (
        "run:note",
        "(self: Run, text: string, level: Level?) -> number",
        "",
    ),
    (
        "run:append",
        "(self: Run, name: string, data: Json) -> number",
        "Raises for data that is not JSON-compatible.",
    ),
    (
        "run:events",
        "(self: Run, opts: { since: number?, types: { string }? }?) -> { Event }",
        "",
    ),
    (
        "run:messages",
        "(self: Run, opts: { tools: boolean? }?) -> { Message }",
        "",
    ),
    (
        "run:context",
        "(self: Run, opts: { system: string?, tools: boolean?, assemble: ((messages: { Message }, info: ContextInfo) -> { Message }?)? }?) -> ({ Message }, ContextInfo)",
        "Re-raises an error from `assemble`.",
    ),
    ("run:meta", "(self: Run) -> RunMeta", ""),
    (
        "run:share",
        "(self: Run, other: RunRef) -> ()",
        "Raises when `other` does not exist.",
    ),
    ("run:unshare", "(self: Run, other: RunRef) -> boolean", ""),
    ("run:shared", "(self: Run) -> { string }", ""),
    (
        "run:set_meta",
        "(self: Run, key: string | JsonTable, value: Json?) -> ()",
        "Raises for the read-only keys.",
    ),
    ("run:state", "(self: Run) -> StateNs", ""),
    ("run:status", "(self: Run) -> (RunStatus, string)", ""),
    ("run:usage", "(self: Run) -> Usage", ""),
    ("run:cancel", "(self: Run) -> ()", ""),
    ("run:stop", "(self: Run) -> ()", ""),
    ("run:wait", "(self: Run) -> ()", ""),
    (
        "h.api.tool.define",
        "(def: ToolDef) -> ()",
        "Raises for an invalid name (1-64 letters, digits, `_`, `-`), a `harness_` name, a missing handler or a schema that does not compile.",
    ),
    ("h.api.tool.remove", "(name: string) -> boolean", ""),
    ("h.api.tool.get", "(name: string) -> ToolInfo?", ""),
    (
        "h.api.tool.list",
        "(opts: { model_visible: boolean? }?) -> { ToolInfo }",
        "",
    ),
    (
        "h.api.tool.call",
        "(name: string, args: JsonTable?, opts: { run: RunRef?, call_id: string?, source: string? }?) -> ToolResult",
        "Unknown tools, invalid arguments and handler errors are returned as `is_error` results, not raised; a failing `fatal` hook propagates.",
    ),
    ("h.api.tool.enabled", "(on: boolean?) -> boolean", ""),
    (
        "h.api.tool.schema",
        "(dsl: JsonTable) -> JsonTable",
        "Raises for a schema that does not compile.",
    ),
    (
        "h.api.mcp.attach",
        "(spec: McpAttach) -> McpConn",
        "Raises if the server cannot be started or reached, or `initialize`/`tools/list` fail or time out; and for an invalid name or transport.",
    ),
    ("h.api.mcp.detach", "(name: string) -> boolean", ""),
    ("h.api.mcp.list", "() -> { McpInfo }", ""),
    (
        "h.api.mcp.tools",
        "(name: string) -> { McpTool }",
        "Raises for an unknown connection.",
    ),
    (
        "h.api.mcp.call",
        "(server: string, tool: string, args: JsonTable?) -> McpResult",
        "Raises for an unknown connection; server errors, crashes and timeouts are `is_error` results.",
    ),
    ("h.api.mcp.get", "(name: string) -> McpConn?", ""),
    ("conn:tools", "(self: McpConn) -> { McpTool }", ""),
    (
        "conn:call",
        "(self: McpConn, tool: string, args: JsonTable?) -> McpResult",
        "",
    ),
    ("conn:detach", "(self: McpConn) -> boolean", ""),
    (
        "h.api.handler.register",
        "(name: string, fn: (args: Json, schedule: FiredSchedule) -> (), opts: HandlerOpts?) -> ()",
        "Raises for an invalid name or an args schema that does not compile.",
    ),
    ("h.api.handler.unregister", "(name: string) -> boolean", ""),
    ("h.api.handler.list", "() -> { HandlerInfo }", ""),
    (
        "h.api.schedule.add",
        "(spec: ScheduleAdd) -> string",
        "Raises for an unknown handler, args that fail its schema, both `delay` and `at`, `every` under 1 s, an unknown run or an invalid id.",
    ),
    ("h.api.schedule.cancel", "(id: string) -> boolean", ""),
    ("h.api.schedule.get", "(id: string) -> Schedule?", ""),
    (
        "h.api.schedule.list",
        "(opts: { handler: string? }?) -> { Schedule }",
        "",
    ),
    (
        "h.api.system_tools.configure",
        "(opts: { [string]: boolean }) -> ()",
        "Raises for an unknown system tool name.",
    ),
    (
        "h.api.system_tools.list",
        "() -> { { name: string, description: string, enabled: boolean } }",
        "",
    ),
    (
        "h.api.replay",
        "(q: RunRef) -> ReplayResult",
        "Raises when no run matches or its file cannot be read.",
    ),
    (
        "h.api.ui.command",
        "(cmd: Command) -> ()",
        "Raises for an invalid name or alias.",
    ),
    ("h.api.ui.command_prefix", "() -> string", ""),
    ("h.api.ui.remove_command", "(name: string) -> boolean", ""),
    ("h.api.ui.commands", "() -> { CommandInfo }", ""),
    (
        "h.api.ui.keymap",
        "(key: string, target: KeyRhs, opts: { desc: string? }?) -> ()",
        "Raises for an unknown key or action.",
    ),
    ("h.api.ui.actions", "() -> { NamedItem }", ""),
    (
        "h.api.ui.set_option",
        "(name: string, value: any) -> ()",
        "Raises for unknown names and bad values.",
    ),
    (
        "h.api.ui.get_option",
        "(name: string) -> any",
        "Raises for unknown names.",
    ),
    ("h.api.ui.options", "() -> { OptionInfo }", ""),
    (
        "h.api.ui.action",
        "(name: string) -> ()",
        "Raises for an unknown action.",
    ),
    (
        "h.api.ui.theme",
        "(name: string, def: { [string]: string }) -> ()",
        "Raises for unknown roles and invalid colours.",
    ),
    ("h.api.ui.themes", "() -> { string }", ""),
    (
        "h.api.ui.set_theme",
        "(name: string) -> ()",
        "Raises for an unknown theme.",
    ),
    ("h.api.ui.theme_name", "() -> string?", ""),
    ("h.api.ui.status", "(segments: { StatusSegment }) -> ()", ""),
    (
        "h.api.ui.view",
        "(v: { title: string?, text: string }) -> ()",
        "",
    ),
    (
        "h.api.ui.layout",
        "(tree: LayoutNode?) -> ()",
        "Raises for a malformed tree (with the reason) or nesting deeper than 32.",
    ),
    ("h.api.ui.get_layout", "() -> LayoutNode", ""),
    (
        "h.api.ui.pane",
        "(p: Pane) -> string",
        "Raises for an invalid id or fields of the wrong type; render errors show in the pane instead.",
    ),
    (
        "h.api.ui.float",
        "(f: Float) -> string",
        "As `pane`; built-in panes cannot float.",
    ),
    ("h.api.ui.close", "(id: string) -> boolean", ""),
    ("h.api.ui.refresh", "(id: string?) -> ()", ""),
    ("h.api.ui.panes", "() -> { PaneInfo }", ""),
    ("h.api.ui.pane_state", "(id: string) -> { [any]: any }?", ""),
    (
        "h.api.ui.set_visible",
        "(id: string, on: boolean) -> ()",
        "",
    ),
    ("h.api.ui.toggle", "(id: string) -> boolean", ""),
    ("h.api.ui.visible", "(id: string) -> boolean", ""),
    (
        "h.api.ui.resize",
        "(id: string, delta: number) -> number",
        "Raises if the pane is not in the layout or is sized `\"auto\"`.",
    ),
    (
        "h.api.ui.focus",
        "(id: string) -> ()",
        "Raises for an unknown pane.",
    ),
    ("h.api.ui.glyphs", "() -> Glyphs", ""),
    ("h.api.ui.notify", "(text: string, level: Level?) -> ()", ""),
    (
        "h.api.ui.show",
        "(runs: RunRef | { RunRef }, opts: { focus: number? }?) -> ()",
        "",
    ),
    ("h.api.ui.shown", "() -> { string }", ""),
    ("h.api.ui.focused", "() -> string?", ""),
    ("h.api.ui.pick", "(p: Pick) -> ()", ""),
    ("h.api.ui.set_input", "(text: string) -> ()", ""),
    ("h.api.ui.quit", "() -> ()", ""),
    (
        "h.api.keymap.set",
        "(modes: Modes, lhs: string, rhs: KeyRhs, opts: KeymapOpts?) -> ()",
        "Raises at the calling line for an unknown mode, key or action, and with `unique = true` if the mapping exists.",
    ),
    (
        "h.api.keymap.del",
        "(modes: Modes, lhs: string) -> ()",
        "Raises if the mapping does not exist.",
    ),
    ("h.api.keymap.list", "(modes: Modes?) -> { KeymapInfo }", ""),
    ("h.api.keymap.leader", "() -> string", ""),
    ("h.api.keymap.actions", "() -> { NamedItem }", ""),
    ("h.api.keymap.modes", "() -> { [string]: string }", ""),
];

/// Object types whose methods are the `prefix:` entries of [`TYPES`], plus
/// their plain fields: (alias, method prefix, fields).
pub const OBJECTS: &[(&str, &str, &str)] = &[
    ("Run", "run", "id: string"),
    ("Task", "task", ""),
    ("McpConn", "conn", "name: string"),
];

/// Non-function values under `h` (typed in the definition file).
pub const VALUES: &[(&str, &str)] = &[
    ("h.version", "string"),
    ("h.mode", "\"tui\" | \"headless\" | \"mcp-serve\""),
    ("h.api.ui.available", "boolean"),
    ("h.api.hook.events", "{ string }"),
];

/// The key of a documented signature: up to `(` or `{`, trimmed.
pub fn key(sig: &str) -> &str {
    sig.split(['(', '{']).next().unwrap_or(sig).trim()
}

pub fn type_of(k: &str) -> Option<(&'static str, &'static str)> {
    TYPES
        .iter()
        .find(|(n, _, _)| *n == k)
        .map(|(_, t, e)| (*t, *e))
}

/// The reference description of `k` on one line, for a `---` doc comment
/// (luau-lsp shows it on hover).
fn doc_of(k: &str) -> Option<String> {
    super::apidoc::SECTIONS
        .iter()
        .flat_map(|s| s.entries.iter())
        .find(|(sig, _)| sig.split(" / ").any(|p| key(p) == k))
        .map(|(_, d)| d.replace('\n', " "))
}

/// The Luau definition file (docs/clanker.d.luau).
pub fn definitions() -> String {
    use std::collections::BTreeMap;
    #[derive(Default)]
    struct Node {
        children: BTreeMap<String, Node>,
        ty: Option<String>,
        doc: Option<String>,
    }
    fn insert(root: &mut Node, path: &str, ty: &str) {
        let mut n = root;
        for part in path.split('.').skip(1) {
            n = n.children.entry(part.to_string()).or_default();
        }
        n.ty = Some(ty.to_string());
        n.doc = doc_of(path);
    }
    fn render(n: &Node, indent: usize) -> String {
        let pad = "  ".repeat(indent + 1);
        let mut fields = String::new();
        for (k, c) in &n.children {
            if let Some(d) = &c.doc {
                fields.push_str(&format!("{pad}--- {d}\n"));
            }
            fields.push_str(&format!("{pad}{k}: {},\n", render(c, indent + 1)));
        }
        let table = format!("{{\n{fields}{}}}", "  ".repeat(indent));
        match (&n.ty, n.children.is_empty()) {
            (Some(t), true) => t.clone(),
            // callable table (h.api.log): a function type and its fields
            (Some(t), false) => format!("(({t}) & {table})"),
            (None, _) => table,
        }
    }
    let mut root = Node::default();
    for (k, t, _) in TYPES {
        if k.starts_with("h.") {
            insert(&mut root, k, t);
        }
    }
    for (k, t) in VALUES {
        insert(&mut root, k, t);
    }
    // h.api.log(...) is h.api.log.info
    insert(&mut root, "h.api.log", "(...any) -> ()");
    let mut s = String::from(
        "--!strict\n-- Clanker Lua API type definitions for luau-lsp.\n-- Generated by `clanker --api-types` from src/harness/apitypes.rs; a test keeps it\n-- in sync with docs/API.md and the live `h` table. Do not edit by hand.\n-- Use: luau-lsp --definitions=clanker.d.luau (see docs/manual/20-editor-and-reference.md).\n\n",
    );
    for (n, t) in ALIASES {
        s.push_str(&format!("type {n} = {t}\n"));
    }
    for (alias, prefix, fields) in OBJECTS {
        let mut parts: Vec<String> = fields
            .split(", ")
            .filter(|f| !f.is_empty())
            .map(String::from)
            .collect();
        for (k, t, _) in TYPES {
            if let Some(m) = k.strip_prefix(prefix).and_then(|m| m.strip_prefix(':')) {
                let doc = doc_of(k)
                    .map(|d| format!("--- {d}\n  "))
                    .unwrap_or_default();
                parts.push(format!("{doc}{m}: {t}"));
            }
        }
        s.push_str(&format!(
            "type {alias} = {{\n  {},\n}}\n",
            parts.join(",\n  ")
        ));
    }
    s.push_str(&format!("\ndeclare h: {}\n", render(&root, 0)));
    s
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::harness::apidoc::SECTIONS;

    fn documented_keys() -> Vec<&'static str> {
        let mut v: Vec<&str> = SECTIONS
            .iter()
            .flat_map(|s| s.entries.iter())
            .flat_map(|(sig, _)| sig.split(" / ").map(key))
            .collect();
        v.sort();
        v.dedup();
        v
    }

    #[test]
    fn every_documented_function_has_a_type_and_vice_versa() {
        let docs = documented_keys();
        let untyped: Vec<_> = docs.iter().filter(|k| type_of(k).is_none()).collect();
        let stray: Vec<_> = TYPES
            .iter()
            .map(|(k, _, _)| k)
            .filter(|k| !docs.contains(k))
            .collect();
        assert!(untyped.is_empty(), "documented without a type: {untyped:?}");
        assert!(stray.is_empty(), "typed but not documented: {stray:?}");
        let mut keys: Vec<_> = TYPES.iter().map(|(k, _, _)| k).collect();
        let n = keys.len();
        keys.sort();
        keys.dedup();
        assert_eq!(keys.len(), n, "duplicate keys in TYPES");
    }

    #[test]
    fn every_type_name_used_is_defined() {
        let mut defined: Vec<&str> = ALIASES.iter().map(|(n, _)| *n).collect();
        defined.extend(OBJECTS.iter().map(|(n, _, _)| *n));
        let mut used = String::new();
        for (_, t) in ALIASES {
            used.push_str(t);
            used.push(' ');
        }
        for (_, t, _) in TYPES {
            used.push_str(t);
            used.push(' ');
        }
        for (_, _, f) in OBJECTS {
            used.push_str(f);
            used.push(' ');
        }
        let mut missing = vec![];
        for word in used.split(|c: char| !c.is_alphanumeric() && c != '_') {
            if word.starts_with(|c: char| c.is_ascii_uppercase()) && !defined.contains(&word) {
                missing.push(word.to_string());
            }
        }
        missing.sort();
        missing.dedup();
        assert!(missing.is_empty(), "undefined type names: {missing:?}");
    }

    #[test]
    fn definitions_parse_as_luau() {
        // A definition file is Luau type syntax plus `declare`; turn the
        // declaration into a typed local so the Luau compiler parses it all.
        let code = definitions().replace("declare h: ", "type H = ")
            + "local h: H = nil :: any\nreturn h\n";
        let lua = mlua::Lua::new();
        if let Err(e) = lua.load(&code).set_name("clanker.d.luau").into_function() {
            panic!("docs/clanker.d.luau does not parse: {e}\n{code}");
        }
    }

    #[test]
    fn docs_definition_file_is_up_to_date() {
        let on_disk =
            std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/docs/clanker.d.luau"))
                .unwrap_or_default();
        assert!(
            on_disk == definitions(),
            "docs/clanker.d.luau is stale: run `cargo run -- --api-types > docs/clanker.d.luau`"
        );
    }
}
