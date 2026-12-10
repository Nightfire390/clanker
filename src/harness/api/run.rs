//! Runs, loops and cancellation:
//! - `h.api.loop.start(fn, opts)` / `h.api.loop.start{ fn = ..., run = ..., takeover = true }`
//!   starts an agent loop (a Lua function) on a new or existing run and
//!   returns the run handle (`id`, `stop()`, `cancel()`, ...).
//! - `h.api.run.list/open/current/active/delete`.
//! - `h.api.cancel.requested()/check()` for cooperative cancellation.
//! - `run:messages()` is the stock context-assembly helper: it turns the
//!   conversation file into provider messages, including interruptions.

use crate::harness::events::{Event, EventBody};
use crate::harness::front::{Level, RunStatus};
use crate::harness::host::{Host, RunRt, current_task};
use crate::harness::vm::{ctx, opt, rt_err, to_json, to_lua};
use crate::provider::{ChatMessage, Role, ToolCall, prepare_history};
use mlua::{Function, Lua, MultiValue, Table, Value as LV};
use serde_json::{Map, Value, json};
use std::collections::HashSet;
use std::rc::Rc;

pub const INTERRUPTED_NOTE: &str = "[interrupted by the user]";
pub const TOOL_INTERRUPTED: &str = "[tool call interrupted: outcome unknown]";

/// What the next turn sees for an interrupted tool call (unless an
/// `on_interrupt` hook replaced or suppressed it).
pub fn tool_interrupted_content(outcome: &str, result: Option<&Value>) -> String {
    let base = match outcome {
        "unknown" => TOOL_INTERRUPTED.to_string(),
        "not_started" => "[tool call not started: cancelled]".to_string(),
        o => format!("[tool call interrupted: outcome {o}]"),
    };
    let content = result
        .and_then(|r| r.get("content"))
        .and_then(Value::as_str)
        .filter(|c| !c.trim().is_empty());
    match content {
        Some(c) => format!("{base}\n{c}"),
        None => base,
    }
}

/// What the next turn sees for an interrupted model reply.
pub fn model_interrupted_content(partial: &str) -> String {
    if partial.trim().is_empty() {
        INTERRUPTED_NOTE.to_string()
    } else {
        format!("{partial}\n\n{INTERRUPTED_NOTE}")
    }
}

/// Run the `on_interrupt` hook chain for an interruption described by
/// `info` (`kind`, `content` = what the next turn would see, `target_seq` =
/// the interruption event). Returns the content the next turn sees, or
/// `None` when a handler suppressed it (returned `false`). The effect is
/// recorded as `hook.fired` and applied by [`events_to_messages`].
pub async fn interrupt_hook(
    lua: &Lua,
    run: Option<&Rc<RunRt>>,
    info: Table,
) -> mlua::Result<Option<String>> {
    let content: String = info.get::<Option<String>>("content")?.unwrap_or_default();
    let out = crate::harness::api::hook::transform(
        lua,
        crate::harness::api::hook::HookPoint {
            event: "on_interrupt",
            allow_cancel: true,
            run,
            ident: &["target_seq", "kind"],
            full: &["content"],
        },
        LV::Table(info),
        LV::Nil,
    )
    .await?;
    Ok(match out {
        crate::harness::api::hook::Outcome::Cancel(_) => None,
        crate::harness::api::hook::Outcome::Keep(LV::Table(t)) => {
            Some(t.get::<Option<String>>("content")?.unwrap_or(content))
        }
        crate::harness::api::hook::Outcome::Keep(LV::String(s)) => Some(s.to_string_lossy()),
        crate::harness::api::hook::Outcome::Keep(_) => Some(content),
    })
}

/// `on_interrupt` effects recorded in the file: interruption seq ->
/// replacement content (`None` = suppressed).
fn interrupt_overrides(events: &[Event]) -> std::collections::HashMap<u64, Option<String>> {
    let mut m = std::collections::HashMap::new();
    for e in events {
        if let EventBody::HookFired {
            event,
            effect,
            before,
            after,
            ..
        } = &e.body
        {
            if event != "on_interrupt" {
                continue;
            }
            let Some(target) = before.get("target_seq").and_then(Value::as_u64) else {
                continue;
            };
            match effect.as_str() {
                "cancelled" => {
                    m.insert(target, None);
                }
                "transformed" => {
                    if let Some(c) = after.get("content").and_then(Value::as_str) {
                        m.insert(target, Some(c.to_string()));
                    }
                }
                _ => {}
            }
        }
    }
    m
}

/// Context assembly: conversation events -> provider messages.
pub fn events_to_messages(events: &[Event], tools_enabled: bool) -> Vec<ChatMessage> {
    events_to_messages_in(events, tools_enabled, None)
}

/// Attachments larger than this go to a sidecar file instead of the event.
pub const INLINE_ATTACHMENT_MAX: usize = 8 * 1024;

/// FNV-1a 64 (sidecar file names; not a security hash).
pub fn fnv64(b: &[u8]) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for x in b {
        h ^= u64::from(*x);
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
    }
    h
}

/// Is `file` a well-formed sidecar reference (`attachments/<hex>-<len>.txt`)?
pub fn valid_sidecar(file: &str) -> bool {
    file.strip_prefix("attachments/")
        .and_then(|f| f.strip_suffix(".txt"))
        .is_some_and(|f| !f.is_empty() && f.chars().all(|c| c.is_ascii_hexdigit() || c == '-'))
}

/// Load a recorded attachment's content (inline or from its sidecar).
pub fn attachment_content(
    a: &crate::harness::events::AttachmentRec,
    dir: Option<&std::path::Path>,
) -> String {
    if let Some(c) = &a.content {
        return c.clone();
    }
    match (&a.file, dir) {
        (Some(f), Some(d)) if valid_sidecar(f) => std::fs::read_to_string(d.join(f))
            .unwrap_or_else(|e| format!("[attachment {} unavailable: {e}]", a.name)),
        _ => format!("[attachment {} unavailable]", a.name),
    }
}

/// Write `content` as a sidecar in `dir` (once) and return its reference.
pub fn write_sidecar(dir: &std::path::Path, content: &str) -> std::io::Result<String> {
    let rel = format!(
        "attachments/{:016x}-{}.txt",
        fnv64(content.as_bytes()),
        content.len()
    );
    let p = dir.join(&rel);
    if !p.exists() {
        std::fs::create_dir_all(dir.join("attachments"))?;
        let tmp = p.with_extension("tmp");
        std::fs::write(&tmp, content)?;
        std::fs::rename(&tmp, &p)?;
    }
    Ok(rel)
}

/// `events_to_messages`, loading sidecar attachments from the run directory.
pub fn events_to_messages_in(
    events: &[Event],
    tools_enabled: bool,
    dir: Option<&std::path::Path>,
) -> Vec<ChatMessage> {
    let mut out: Vec<ChatMessage> = Vec::new();
    let mut answered: HashSet<String> = HashSet::new();
    let overrides = interrupt_overrides(events);
    for e in events {
        match &e.body {
            EventBody::UserMessage {
                text, attachments, ..
            } => {
                let mut m = ChatMessage::user(text.clone());
                m.attachments = attachments
                    .iter()
                    .map(|a| crate::provider::MsgAttachment {
                        kind: a.kind.clone(),
                        name: a.name.clone(),
                        content: attachment_content(a, dir),
                    })
                    .collect();
                out.push(m);
            }
            EventBody::ModelResponse {
                text, tool_calls, ..
            } => {
                let mut m = ChatMessage::assistant(text.clone());
                m.tool_calls = tool_calls
                    .iter()
                    .map(|c| ToolCall {
                        id: c.id.clone(),
                        name: c.name.clone(),
                        arguments: c.args.to_string(),
                        signature: c.signature.clone(),
                    })
                    .collect();
                out.push(m);
            }
            EventBody::ModelInterrupted { partial, .. } => match overrides.get(&e.seq) {
                Some(None) => {}
                Some(Some(c)) => out.push(ChatMessage::assistant(c.clone())),
                None => out.push(ChatMessage::assistant(model_interrupted_content(partial))),
            },
            EventBody::ToolResult {
                call_id,
                name,
                content,
                ..
            } => {
                if answered.insert(call_id.clone()) {
                    out.push(ChatMessage {
                        role: Role::Tool,
                        content: content.clone(),
                        tool_calls: vec![],
                        tool_call_id: Some(call_id.clone()),
                        tool_name: Some(name.clone()),
                        attachments: vec![],
                    });
                }
            }
            EventBody::ToolCallInterrupted {
                call_id,
                name,
                outcome,
                result,
                ..
            } => {
                let content = match overrides.get(&e.seq) {
                    Some(None) => continue,
                    Some(Some(c)) => c.clone(),
                    None => tool_interrupted_content(outcome, result.as_ref()),
                };
                if answered.insert(call_id.clone()) {
                    out.push(ChatMessage {
                        role: Role::Tool,
                        content,
                        tool_calls: vec![],
                        tool_call_id: Some(call_id.clone()),
                        tool_name: Some(name.clone()),
                        attachments: vec![],
                    });
                }
            }
            _ => {}
        }
    }
    prepare_history(&out, tools_enabled)
}

pub fn messages_to_lua(lua: &Lua, msgs: &[ChatMessage]) -> mlua::Result<Table> {
    let t = lua.create_table()?;
    for (i, m) in msgs.iter().enumerate() {
        let e = lua.create_table()?;
        e.set(
            "role",
            match m.role {
                Role::System => "system",
                Role::User => "user",
                Role::Assistant => "assistant",
                Role::Tool => "tool",
                Role::Notice | Role::Error => "notice",
            },
        )?;
        e.set("content", m.content.clone())?;
        if !m.tool_calls.is_empty() {
            let calls = lua.create_table()?;
            for (j, c) in m.tool_calls.iter().enumerate() {
                let ct = lua.create_table()?;
                ct.set("id", c.id.clone())?;
                ct.set("name", c.name.clone())?;
                let args: Value = serde_json::from_str(&c.arguments).unwrap_or(json!({}));
                ct.set("arguments", to_lua(lua, &args)?)?;
                if let Some(s) = &c.signature {
                    ct.set("signature", s.clone())?;
                }
                calls.set(j + 1, ct)?;
            }
            e.set("tool_calls", calls)?;
        }
        if let Some(id) = &m.tool_call_id {
            e.set("tool_call_id", id.clone())?;
        }
        if let Some(n) = &m.tool_name {
            e.set("name", n.clone())?;
        }
        if !m.attachments.is_empty() {
            let at = lua.create_table()?;
            for (j, a) in m.attachments.iter().enumerate() {
                let x = lua.create_table()?;
                x.set("kind", a.kind.clone())?;
                x.set("name", a.name.clone())?;
                x.set("content", lua.create_string(&a.content)?)?;
                x.set("size", a.content.len())?;
                x.set(
                    "lines",
                    crate::harness::api::attach::count_lines(&a.content),
                )?;
                at.set(j + 1, x)?;
            }
            e.set("attachments", at)?;
        }
        t.set(i + 1, e)?;
    }
    Ok(t)
}

pub fn messages_from_lua(t: &Table) -> mlua::Result<Vec<ChatMessage>> {
    let mut out = Vec::new();
    for m in t.sequence_values::<Table>() {
        let m = m?;
        let role: String = m.get("role")?;
        let role = match role.as_str() {
            "system" => Role::System,
            "user" => Role::User,
            "assistant" => Role::Assistant,
            "tool" => Role::Tool,
            other => {
                return Err(rt_err(format!(
                    "message role '{other}' (system|user|assistant|tool)"
                )));
            }
        };
        let content: String = opt(&m, "content")?.unwrap_or_default();
        let mut cm = ChatMessage::new(role, content);
        if let Some(calls) = opt::<Table>(&m, "tool_calls")? {
            for c in calls.sequence_values::<Table>() {
                let c = c?;
                let args: LV = c.get("arguments")?;
                let arguments = match args {
                    LV::String(s) => s.to_string_lossy(),
                    LV::Nil => "{}".into(),
                    v => to_json(&v)?.to_string(),
                };
                cm.tool_calls.push(ToolCall {
                    id: c.get("id")?,
                    name: c.get("name")?,
                    arguments,
                    signature: opt(&c, "signature")?,
                });
            }
        }
        cm.tool_call_id = opt(&m, "tool_call_id")?;
        cm.tool_name = opt(&m, "name")?;
        if let Some(at) = opt::<Table>(&m, "attachments")? {
            for a in at.sequence_values::<Table>() {
                let a = a?;
                cm.attachments.push(crate::provider::MsgAttachment {
                    kind: opt(&a, "kind")?.unwrap_or_else(|| "text".into()),
                    name: opt(&a, "name")?.unwrap_or_else(|| "Attachment".into()),
                    content: opt(&a, "content")?.unwrap_or_default(),
                });
            }
        }
        out.push(cm);
    }
    Ok(out)
}

/// Resolve a run argument: a run object (table with `id`), an id, a name, or "last".
pub fn resolve_run(host: &Rc<Host>, v: &LV) -> mlua::Result<Rc<RunRt>> {
    let q = match v {
        LV::Table(t) => t.get::<String>("id")?,
        LV::String(s) => s.to_string_lossy(),
        other => {
            return Err(rt_err(format!(
                "expected a run or run id, got {}",
                other.type_name()
            )));
        }
    };
    host.open_run(&q).map_err(|e| rt_err(format!("{e:#}")))
}

fn meta_table(lua: &Lua, rt: &RunRt) -> mlua::Result<Table> {
    let m = rt.meta.borrow();
    let t = match to_lua(lua, &Value::Object(m.fields.clone()))? {
        LV::Table(t) => t,
        _ => lua.create_table()?,
    };
    t.set("id", m.id.clone())?;
    t.set("name", m.name.clone())?;
    t.set("created", m.created as f64 / 1000.0)?;
    t.set("updated", m.updated as f64 / 1000.0)?;
    t.set("status", status_str(rt.status.get()))?;
    t.set("active", rt.loop_task.get().is_some())?;
    t.set("config_hash", m.config_hash.clone())?;
    t.set("parent", m.parent.clone())?;
    t.set("model_used", m.model.clone())?;
    t.set("shared", m.shared.clone())?;
    Ok(t)
}

pub fn status_str(s: RunStatus) -> &'static str {
    match s {
        RunStatus::Idle => "idle",
        RunStatus::Busy => "busy",
        RunStatus::Stopped => "stopped",
    }
}

fn with_rt<R>(
    lua: &Lua,
    id: &str,
    f: impl FnOnce(&Rc<Host>, &Rc<RunRt>) -> mlua::Result<R>,
) -> mlua::Result<R> {
    let (host, _) = ctx(lua)?;
    let rt = host.open_run(id).map_err(|e| rt_err(format!("{e:#}")))?;
    f(&host, &rt)
}

pub fn append(host: &Host, rt: &RunRt, body: EventBody) -> mlua::Result<Event> {
    host.append(rt, body).map_err(|e| rt_err(format!("{e:#}")))
}

/// The run object handed to loops and returned by `loop.start` / `run.open`.
pub fn run_object(lua: &Lua, id: &str) -> mlua::Result<Table> {
    let t = lua.create_table()?;
    t.set("id", id)?;
    macro_rules! method {
        ($name:literal, $f:expr) => {{
            let id = id.to_string();
            let f = $f;
            t.set(
                $name,
                lua.create_function(move |lua, mut args: MultiValue| {
                    // Accept both run:method(x) and run.method(x).
                    if let Some(LV::Table(first)) = args.front() {
                        if first.get::<Option<String>>("id")?.as_deref() == Some(id.as_str()) {
                            args.pop_front();
                        }
                    }
                    f(lua, &id, args)
                })?,
            )?;
        }};
    }
    let rid = id.to_string();
    t.set(
        "receive",
        lua.create_async_function(move |lua: Lua, _: MultiValue| {
            let id = rid.clone();
            async move {
                let (host, _) = ctx(&lua)?;
                let rt = host.open_run(&id).map_err(|e| rt_err(format!("{e:#}")))?;
                let task = current_task();
                loop {
                    if rt.stop.get() || host.shutting_down.get() {
                        return Ok((LV::Nil, LV::Nil));
                    }
                    let next = rt.inbox.borrow_mut().pop_front();
                    if let Some((m, extra)) = next {
                        rt.cancel.reset();
                        rt.replied.set(true);
                        host.set_status(&rt, RunStatus::Busy, "");
                        let extra = match extra {
                            Some(v) => to_lua(&lua, &v)?,
                            None => LV::Nil,
                        };
                        return Ok((LV::String(lua.create_string(&m)?), extra));
                    }
                    if rt.status.get() != RunStatus::Idle {
                        host.set_status(&rt, RunStatus::Idle, "");
                    }
                    if rt.replied.replace(false) {
                        // The previous message has been handled: tell hooks.
                        let (_, reg) = ctx(&lua)?;
                        let info = lua.create_table()?;
                        info.set("id", id.as_str())?;
                        info.set("name", rt.meta.borrow().name.clone())?;
                        let obj = run_object(&lua, &id)?;
                        crate::harness::api::hook::emit_run(
                            &host,
                            &reg,
                            "run_finished",
                            MultiValue::from_vec(vec![LV::Table(obj), LV::Table(info)]),
                            Some(&rt),
                        )
                        .await;
                        continue;
                    }
                    if let Some(t) = &task {
                        t.waiting.set(true);
                    }
                    rt.inbox_notify.notified().await;
                    if let Some(t) = &task {
                        t.waiting.set(false);
                    }
                }
            }
        })?,
    )?;
    let rid = id.to_string();
    t.set(
        "context",
        lua.create_async_function(move |lua: Lua, mut a: MultiValue| {
            let id = rid.clone();
            async move {
                if let Some(LV::Table(first)) = a.front() {
                    if first.get::<Option<String>>("id")?.as_deref() == Some(id.as_str()) {
                        a.pop_front();
                    }
                }
                let o: Option<Table> =
                    mlua::FromLua::from_lua(a.front().cloned().unwrap_or(LV::Nil), &lua)?;
                assemble_context(&lua, &id, o).await
            }
        })?,
    )?;
    method!("send", |lua: &Lua, id: &str, a: MultiValue| {
        let text: String = mlua::FromLua::from_lua(a.front().cloned().unwrap_or(LV::Nil), lua)?;
        let extra = match a.get(1) {
            None | Some(LV::Nil) => None,
            Some(v) => Some(to_json(v)?),
        };
        with_rt(lua, id, |_, rt| {
            rt.inbox.borrow_mut().push_back((text, extra));
            rt.inbox_notify.notify_waiters();
            Ok(())
        })
    });
    method!("user", |lua: &Lua, id: &str, a: MultiValue| {
        let text: String = mlua::FromLua::from_lua(a.front().cloned().unwrap_or(LV::Nil), lua)?;
        let source: Option<String> =
            mlua::FromLua::from_lua(a.get(1).cloned().unwrap_or(LV::Nil), lua)?;
        let o: Option<Table> = mlua::FromLua::from_lua(a.get(2).cloned().unwrap_or(LV::Nil), lua)?;
        let mut items = vec![];
        if let Some(at) = o
            .as_ref()
            .map(|o| opt::<Table>(o, "attachments"))
            .transpose()?
            .flatten()
        {
            for x in at.sequence_values::<Table>() {
                let x = x?;
                let content: mlua::String = x
                    .get::<Option<mlua::String>>("content")?
                    .ok_or_else(|| rt_err("run:user: attachment content is required"))?;
                let content = String::from_utf8_lossy(&content.as_bytes()).into_owned();
                let meta = match opt::<LV>(&x, "meta")? {
                    Some(v) => to_json(&v)?,
                    None => Value::Null,
                };
                items.push((
                    opt::<String>(&x, "kind")?.unwrap_or_else(|| "text".into()),
                    opt::<String>(&x, "name")?.unwrap_or_else(|| "Attachment".into()),
                    content,
                    meta,
                ));
            }
        }
        with_rt(lua, id, |h, rt| {
            let dir = h.runs_store.dir(id).map_err(|e| rt_err(format!("{e:#}")))?;
            let mut attachments = vec![];
            for (kind, name, content, meta) in items {
                let (inline, file) = if content.len() > INLINE_ATTACHMENT_MAX {
                    let f = write_sidecar(&dir, &content)
                        .map_err(|e| rt_err(format!("attachment sidecar: {e}")))?;
                    (None, Some(f))
                } else {
                    (Some(content.clone()), None)
                };
                attachments.push(crate::harness::events::AttachmentRec {
                    kind,
                    name,
                    size: content.len(),
                    lines: crate::harness::api::attach::count_lines(&content),
                    content: inline,
                    file,
                    meta,
                });
            }
            Ok(append(
                h,
                rt,
                EventBody::UserMessage {
                    text,
                    source: source.unwrap_or_default(),
                    attachments,
                },
            )?
            .seq)
        })
    });
    method!("note", |lua: &Lua, id: &str, a: MultiValue| {
        let text: String = mlua::FromLua::from_lua(a.front().cloned().unwrap_or(LV::Nil), lua)?;
        let level: Option<String> =
            mlua::FromLua::from_lua(a.get(1).cloned().unwrap_or(LV::Nil), lua)?;
        with_rt(lua, id, |h, rt| {
            Ok(append(
                h,
                rt,
                EventBody::Notice {
                    text,
                    level: level.unwrap_or_else(|| "info".into()),
                },
            )?
            .seq)
        })
    });
    method!("append", |lua: &Lua, id: &str, a: MultiValue| {
        let name: String = mlua::FromLua::from_lua(a.front().cloned().unwrap_or(LV::Nil), lua)?;
        let data = to_json(&a.get(1).cloned().unwrap_or(LV::Nil))?;
        with_rt(lua, id, |h, rt| {
            Ok(append(h, rt, EventBody::Custom { name, data })?.seq)
        })
    });
    method!("events", |lua: &Lua, id: &str, a: MultiValue| {
        let o: Option<Table> = mlua::FromLua::from_lua(a.front().cloned().unwrap_or(LV::Nil), lua)?;
        let since: u64 = match &o {
            Some(o) => opt(o, "since")?.unwrap_or(0),
            None => 0,
        };
        let types: Option<Vec<String>> = match &o {
            Some(o) => opt(o, "types")?,
            None => None,
        };
        with_rt(lua, id, |h, _| {
            let evs = crate::harness::events::read_events(
                &h.runs_store
                    .conversation(id)
                    .map_err(|e| rt_err(e.to_string()))?,
            )
            .map_err(|e| rt_err(format!("{e:#}")))?;
            let out = lua.create_table()?;
            let mut i = 1;
            for e in evs.iter().filter(|e| e.seq > since) {
                if let Some(ts) = &types {
                    if !ts.contains(&e.body.type_name()) {
                        continue;
                    }
                }
                out.set(i, to_lua(lua, &e.to_value())?)?;
                i += 1;
            }
            Ok(out)
        })
    });
    method!("messages", |lua: &Lua, id: &str, a: MultiValue| {
        let o: Option<Table> = mlua::FromLua::from_lua(a.front().cloned().unwrap_or(LV::Nil), lua)?;
        with_rt(lua, id, |h, _| {
            let tools = match &o {
                Some(o) => opt::<bool>(o, "tools")?.unwrap_or(h.tools_enabled.get()),
                None => h.tools_enabled.get(),
            };
            let evs = crate::harness::events::read_events(
                &h.runs_store
                    .conversation(id)
                    .map_err(|e| rt_err(e.to_string()))?,
            )
            .map_err(|e| rt_err(format!("{e:#}")))?;
            let dir = h.runs_store.dir(id).map_err(|e| rt_err(format!("{e:#}")))?;
            messages_to_lua(lua, &events_to_messages_in(&evs, tools, Some(&dir)))
        })
    });
    method!("meta", |lua: &Lua, id: &str, _a: MultiValue| with_rt(
        lua,
        id,
        |_, rt| meta_table(lua, rt)
    ));
    method!("set_meta", |lua: &Lua, id: &str, a: MultiValue| {
        // `run:set_meta(key, value)` or `run:set_meta{ key = value, ... }`.
        let mut pairs: Vec<(String, Value)> = vec![];
        match a.front().cloned().unwrap_or(LV::Nil) {
            LV::Table(t) => {
                for kv in t.pairs::<String, LV>() {
                    let (k, v) = kv?;
                    pairs.push((k, to_json(&v)?));
                }
                pairs.sort_by(|x, y| x.0.cmp(&y.0));
            }
            k => {
                let key: String = mlua::FromLua::from_lua(k, lua)?;
                pairs.push((key, to_json(&a.get(1).cloned().unwrap_or(LV::Nil))?));
            }
        }
        with_rt(lua, id, |h, rt| {
            for (key, val) in pairs {
                let mut m = rt.meta.borrow_mut();
                if key == "name" {
                    m.name = val.as_str().unwrap_or("").to_string();
                } else if matches!(
                    key.as_str(),
                    "id" | "created"
                        | "updated"
                        | "status"
                        | "active"
                        | "config_hash"
                        | "parent"
                        | "model_used"
                        | "shared"
                ) {
                    return Err(rt_err(format!("set_meta: '{key}' is read-only")));
                } else if val.is_null() {
                    m.fields.remove(&key);
                } else {
                    m.fields.insert(key, val);
                }
                h.runs_store
                    .save_meta(&m)
                    .map_err(|e| rt_err(format!("{e:#}")))?;
            }
            let activity = rt.activity.borrow().clone();
            h.set_status(rt, rt.status.get(), &activity);
            Ok(())
        })
    });
    method!("state", |lua: &Lua, id: &str, _a: MultiValue| {
        crate::harness::api::state::make_ns(
            lua,
            crate::harness::api::state::Ns::Run(id.to_string()),
        )
    });
    method!("status", |lua: &Lua, id: &str, _a: MultiValue| {
        with_rt(lua, id, |_, rt| {
            Ok((status_str(rt.status.get()), rt.activity.borrow().clone()))
        })
    });
    method!("usage", |lua: &Lua, id: &str, _a: MultiValue| {
        with_rt(lua, id, |h, _| {
            let evs = crate::harness::events::read_events(
                &h.runs_store
                    .conversation(id)
                    .map_err(|e| rt_err(e.to_string()))?,
            )
            .map_err(|e| rt_err(format!("{e:#}")))?;
            let (mut i, mut o) = (0u64, 0u64);
            for e in &evs {
                if let EventBody::ModelResponse { usage, .. } = &e.body {
                    i += usage.input;
                    o += usage.output;
                }
            }
            let t = lua.create_table()?;
            t.set("input", i)?;
            t.set("output", o)?;
            Ok(t)
        })
    });
    method!("cancel", |lua: &Lua, id: &str, _a: MultiValue| {
        with_rt(lua, id, |_, rt| {
            rt.cancel.cancel();
            Ok(())
        })
    });
    method!("stop", |lua: &Lua, id: &str, _a: MultiValue| {
        // Graceful (spec §7.7): what is running finishes; `receive` returns
        // nil and no new model request starts. `cancel()` is the hard stop.
        with_rt(lua, id, |_, rt| {
            rt.stop.set(true);
            rt.inbox_notify.notify_waiters();
            Ok(())
        })
    });
    method!("share", |lua: &Lua, id: &str, a: MultiValue| {
        // Let this run's model read `other` through harness_run_read.
        let other = a.front().cloned().unwrap_or(LV::Nil);
        with_rt(lua, id, |h, rt| {
            let o = resolve_run(h, &other)?;
            let mut m = rt.meta.borrow_mut();
            if !m.shared.contains(&o.id) {
                m.shared.push(o.id.clone());
            }
            h.runs_store
                .save_meta(&m)
                .map_err(|e| rt_err(format!("{e:#}")))?;
            Ok(())
        })
    });
    method!("unshare", |lua: &Lua, id: &str, a: MultiValue| {
        let other = a.front().cloned().unwrap_or(LV::Nil);
        with_rt(lua, id, |h, rt| {
            let oid = match &other {
                LV::String(s) => h
                    .runs_store
                    .find(&s.to_string_lossy())
                    .unwrap_or_else(|_| s.to_string_lossy()),
                v => resolve_run(h, v)?.id.clone(),
            };
            let mut m = rt.meta.borrow_mut();
            let n = m.shared.len();
            m.shared.retain(|x| *x != oid);
            h.runs_store
                .save_meta(&m)
                .map_err(|e| rt_err(format!("{e:#}")))?;
            Ok(m.shared.len() != n)
        })
    });
    method!("shared", |lua: &Lua, id: &str, _a: MultiValue| {
        with_rt(lua, id, |_, rt| Ok(rt.meta.borrow().shared.clone()))
    });
    let rid = id.to_string();
    t.set(
        "wait",
        lua.create_async_function(move |lua: Lua, _: MultiValue| {
            let id = rid.clone();
            async move {
                let (host, _) = ctx(&lua)?;
                let rt = host.open_run(&id).map_err(|e| rt_err(format!("{e:#}")))?;
                while rt.loop_task.get().is_some() {
                    rt.stopped.notified().await;
                }
                Ok(())
            }
        })?,
    )?;
    Ok(t)
}

/// `run:context{tools?, system?, assemble?}`: the harness context-assembly
/// point. Fires `pre_context_assembly` (may rewrite the options), rebuilds
/// the messages from the conversation file, applies the config's
/// `assemble(messages, info)` strategy (e.g. trimming), then fires
/// `post_context_assembly` (may replace the message list). Returns
/// `messages, info`.
async fn assemble_context(lua: &Lua, id: &str, o: Option<Table>) -> mlua::Result<(LV, Table)> {
    use crate::harness::api::hook::{HookPoint, Outcome, transform};
    let (host, _) = ctx(lua)?;
    let rt = host.open_run(id).map_err(|e| rt_err(format!("{e:#}")))?;
    let info = lua.create_table()?;
    info.set("run", id)?;
    let mut assemble: Option<Function> = None;
    let tools_default = host.tools_enabled.get();
    match &o {
        Some(o) => {
            info.set("tools", opt::<bool>(o, "tools")?.unwrap_or(tools_default))?;
            info.set("system", opt::<String>(o, "system")?)?;
            assemble = opt(o, "assemble")?;
        }
        None => info.set("tools", tools_default)?,
    }
    let info = match transform(
        lua,
        HookPoint {
            event: "pre_context_assembly",
            allow_cancel: false,
            run: Some(&rt),
            ident: &[],
            full: &[],
        },
        LV::Table(info.clone()),
        LV::Nil,
    )
    .await?
    {
        Outcome::Keep(LV::Table(t)) => t,
        _ => info,
    };
    let tools: bool = opt(&info, "tools")?.unwrap_or(tools_default);
    let evs = crate::harness::events::read_events(
        &host
            .runs_store
            .conversation(id)
            .map_err(|e| rt_err(e.to_string()))?,
    )
    .map_err(|e| rt_err(format!("{e:#}")))?;
    let dir = host
        .runs_store
        .dir(id)
        .map_err(|e| rt_err(format!("{e:#}")))?;
    let mut msgs = LV::Table(messages_to_lua(
        lua,
        &events_to_messages_in(&evs, tools, Some(&dir)),
    )?);
    if let Some(f) = assemble {
        let r: LV = f.call_async((msgs.clone(), info.clone())).await?;
        if !r.is_nil() {
            msgs = r;
        }
    }
    let msgs = match transform(
        lua,
        HookPoint {
            event: "post_context_assembly",
            allow_cancel: false,
            run: Some(&rt),
            ident: &[],
            full: &[],
        },
        msgs.clone(),
        LV::Table(info.clone()),
    )
    .await?
    {
        Outcome::Keep(v @ LV::Table(_)) => v,
        _ => msgs,
    };
    Ok((msgs, info))
}

async fn start_loop(lua: Lua, a: LV, b: Option<Table>) -> mlua::Result<Table> {
    let (host, reg) = ctx(&lua)?;
    let (f, o): (Function, Table) = match a {
        LV::Function(f) => (f, b.unwrap_or(lua.create_table()?)),
        LV::Table(t) => {
            let f: Function = t
                .get::<Option<Function>>("fn")?
                .ok_or_else(|| rt_err("loop.start{...}: missing 'fn'"))?;
            (f, t)
        }
        other => {
            return Err(rt_err(format!(
                "loop.start: expected a function or table, got {}",
                other.type_name()
            )));
        }
    };
    let vm = host
        .vm_by_gen(reg.generation)
        .ok_or_else(|| rt_err("loop.start: VM is gone"))?;
    let takeover: bool = opt(&o, "takeover")?.unwrap_or(false);
    let existing: Option<LV> = opt(&o, "run")?;
    let (rt, resumed) = match existing {
        Some(LV::Nil) | None => {
            let name: String = opt(&o, "name")?.unwrap_or_else(|| "New run".into());
            let fields = match opt::<LV>(&o, "meta")? {
                Some(v @ LV::Table(_)) => match to_json(&v)? {
                    Value::Object(m) => m,
                    _ => Map::new(),
                },
                _ => Map::new(),
            };
            let parent = match opt::<LV>(&o, "parent")? {
                Some(LV::Nil) | None => current_task()
                    .and_then(|t| t.run.clone())
                    .filter(|id| host.runs_store.exists(id)),
                Some(LV::Boolean(false)) => None,
                Some(v) => Some(resolve_run(&host, &v)?.id.clone()),
            };
            let rt = host
                .create_run(&name, fields, reg.config_hash.borrow().clone(), parent)
                .map_err(|e| rt_err(format!("{e:#}")))?;
            if let Some(LV::Table(list)) = opt::<LV>(&o, "share")? {
                let mut ids = vec![];
                for v in list.sequence_values::<LV>() {
                    ids.push(resolve_run(&host, &v?)?.id.clone());
                }
                let mut m = rt.meta.borrow_mut();
                m.shared = ids;
                host.runs_store
                    .save_meta(&m)
                    .map_err(|e| rt_err(format!("{e:#}")))?;
            }
            (rt, false)
        }
        Some(v) => (resolve_run(&host, &v)?, true),
    };
    if rt.loop_task.get().is_some() {
        if !takeover {
            return Err(rt_err(format!(
                "loop.start: run {} already has an active loop (pass takeover = true)",
                rt.id
            )));
        }
        rt.stop.set(true);
        rt.cancel.cancel();
        rt.inbox_notify.notify_waiters();
        while rt.loop_task.get().is_some() {
            rt.stopped.notified().await;
        }
    }
    rt.stop.set(false);
    rt.cancel.reset();
    if resumed {
        append(
            &host,
            &rt,
            EventBody::RunResumed {
                generation: reg.generation,
            },
        )?;
    }
    let obj = run_object(&lua, &rt.id)?;
    let weak = Rc::downgrade(&host);
    let rt2 = rt.clone();
    let obj2 = obj.clone();
    let reg2 = reg.clone();
    let keep = vm.clone();
    let task = host.spawn_scoped(
        reg.clone(),
        &format!("loop:{}", rt.id),
        Some(rt.id.clone()),
        Some(rt.cancel.clone()),
        async move {
            let _keep = keep;
            if let Some(h) = weak.upgrade() {
                crate::harness::api::hook::emit_run(
                    &h,
                    &reg2,
                    "run_start",
                    MultiValue::from_vec(vec![LV::Table(obj2.clone())]),
                    Some(&rt2),
                )
                .await;
            }
            let r = f.call_async::<()>(obj2.clone()).await;
            let Some(h) = weak.upgrade() else { return };
            let reason = match r {
                Ok(()) if h.shutting_down.get() => "shutdown".to_string(),
                Ok(()) if rt2.stop.get() => "stopped".to_string(),
                Ok(()) => "returned".to_string(),
                Err(e) => {
                    let msg = crate::harness::vm::friendly(&e);
                    h.report_error(
                        &reg2,
                        Some(&rt2),
                        &format!("loop {}", rt2.id),
                        &msg,
                        false,
                        crate::harness::front::Level::Error,
                    );
                    format!("error: {msg}")
                }
            };
            let _ = h.append(
                &rt2,
                EventBody::RunStopped {
                    reason: reason.clone(),
                },
            );
            rt2.loop_task.set(None);
            h.set_status(&rt2, RunStatus::Stopped, "");
            rt2.stopped.notify_waiters();
            let info = obj2.clone();
            crate::harness::api::hook::emit_run(
                &h,
                &reg2,
                "run_end",
                MultiValue::from_vec(vec![
                    LV::Table(info),
                    LV::String(
                        lua.create_string(&reason)
                            .unwrap_or_else(|_| lua.create_string("").unwrap()),
                    ),
                ]),
                Some(&rt2),
            )
            .await;
        },
    );
    rt.loop_task.set(Some(task.id));
    rt.loop_gen.set(reg.generation);
    host.set_status(&rt, RunStatus::Busy, "starting");
    Ok(obj)
}

pub fn install(lua: &Lua, api: &Table) -> mlua::Result<()> {
    let lp = lua.create_table()?;
    lp.set(
        "start",
        lua.create_async_function(|lua: Lua, (a, b): (LV, Option<Table>)| async move {
            start_loop(lua, a, b).await
        })?,
    )?;
    api.set("loop", lp)?;

    let run = lua.create_table()?;
    run.set(
        "list",
        lua.create_function(|lua, ()| {
            let (host, _) = ctx(lua)?;
            let out = lua.create_table()?;
            for (i, m) in host.runs_store.list().into_iter().enumerate() {
                let t = match host.runs.borrow().get(&m.id) {
                    Some(rt) => meta_table(lua, rt)?,
                    None => {
                        let t = match to_lua(lua, &Value::Object(m.fields.clone()))? {
                            LV::Table(t) => t,
                            _ => lua.create_table()?,
                        };
                        t.set("id", m.id.clone())?;
                        t.set("name", m.name.clone())?;
                        t.set("created", m.created as f64 / 1000.0)?;
                        t.set("updated", m.updated as f64 / 1000.0)?;
                        t.set("status", "stopped")?;
                        t.set("active", false)?;
                        t
                    }
                };
                out.set(i + 1, t)?;
            }
            Ok(out)
        })?,
    )?;
    run.set(
        "open",
        lua.create_function(|lua, q: LV| {
            let (host, _) = ctx(lua)?;
            let rt = resolve_run(&host, &q)?;
            run_object(lua, &rt.id)
        })?,
    )?;
    run.set(
        "current",
        lua.create_function(|lua, ()| match current_task().and_then(|t| t.run.clone()) {
            Some(id) => Ok(Some(run_object(lua, &id)?)),
            None => Ok(None),
        })?,
    )?;
    run.set(
        "active",
        lua.create_function(|lua, ()| {
            let (host, _) = ctx(lua)?;
            let mut ids: Vec<(i64, String)> = host
                .runs
                .borrow()
                .values()
                .filter(|r| r.loop_task.get().is_some())
                .map(|r| (r.meta.borrow().updated, r.id.clone()))
                .collect();
            ids.sort_by(|a, b| b.cmp(a));
            let out = lua.create_table()?;
            for (i, (_, id)) in ids.iter().enumerate() {
                out.set(i + 1, run_object(lua, id)?)?;
            }
            Ok(out)
        })?,
    )?;
    run.set(
        "delete",
        lua.create_function(|lua, q: LV| {
            let (host, reg) = ctx(lua)?;
            let rt = resolve_run(&host, &q)?;
            if rt.loop_task.get().is_some() {
                return Err(rt_err(format!(
                    "run.delete: run {} has an active loop; stop it first",
                    rt.id
                )));
            }
            host.runs.borrow_mut().remove(&rt.id);
            host.runs_store
                .delete(&rt.id)
                .map_err(|e| rt_err(format!("{e:#}")))?;
            host.log(
                Level::Debug,
                reg.generation,
                &format!("deleted run {}", rt.id),
            );
            Ok(())
        })?,
    )?;
    api.set("run", run)?;

    let cancel = lua.create_table()?;
    cancel.set(
        "requested",
        lua.create_function(|_, ()| Ok(current_task().is_some_and(|t| t.cancel.requested())))?,
    )?;
    cancel.set(
        "report",
        lua.create_function(|lua, v: LV| {
            // What a tool handler has done so far: `{outcome?, content?,
            // is_error?, data?}` (or a string = outcome). Recorded on
            // `tool.call.interrupted` if the call is interrupted.
            let v = match v {
                LV::String(s) => json!({ "outcome": s.to_string_lossy() }),
                LV::Table(_) => to_json(&v)?,
                other => {
                    return Err(rt_err(format!(
                        "cancel.report: expected a table or string, got {}",
                        other.type_name()
                    )));
                }
            };
            let Some(slot) = current_task().and_then(|t| t.reports.borrow().last().cloned()) else {
                return Ok(false);
            };
            let _ = lua;
            let mut cur = slot.borrow_mut();
            match (cur.as_mut(), v) {
                (Some(Value::Object(old)), Value::Object(new)) => old.extend(new),
                (_, v) => *cur = Some(v),
            }
            Ok(true)
        })?,
    )?;
    cancel.set(
        "check",
        lua.create_function(|_, ()| {
            if current_task().is_some_and(|t| t.cancel.requested()) {
                Err(rt_err("cancelled"))
            } else {
                Ok(())
            }
        })?,
    )?;
    api.set("cancel", cancel)
}
