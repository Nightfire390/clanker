//! `h.api.hook`: event hooks (spec §7.8).
//!
//! Core events and what a handler's return value means:
//!
//! | event                 | args                     | return                                   |
//! |-----------------------|--------------------------|------------------------------------------|
//! | `input`               | text, info               | ignored                                  |
//! | `run_start`           | run                      | ignored                                  |
//! | `run_end`             | run, reason              | ignored                                  |
//! | `pre_model_request`   | request                  | nil keep · table replace · false or {cancel=reason} cancel |
//! | `post_model_response` | response, request        | nil keep · table replace                 |
//! | `pre_tool_call`       | call                     | nil keep · table replace (transform) · false or {cancel=reason} cancel |
//! | `post_tool_call`      | result, call             | nil keep · table/string replace          |
//! | `pre_context_assembly`| info {run, tools, system}| nil keep · table replace (options)       |
//! | `post_context_assembly`| messages, info          | nil keep · list replace                  |
//! | `on_interrupt`        | info {kind, content, ...}| nil keep · table (new `content`) · false or {cancel=true} suppress |
//! | `on_error`            | info {source, message, fatal, run} | ignored                        |
//! | `schedule_fire`       | schedule                 | ignored (observe only)                   |
//! | `reload`              | {generation, previous, tools} | ignored                             |
//! | `ready`               | —                        | ignored                                  |
//! | `pre_attach`          | attachment               | nil keep · table replace · false or {cancel=reason} refuse |
//! | `post_attach`         | attachment               | ignored                                  |
//! | `run_finished`        | run, {id, name}          | ignored                                  |
//! | `shutdown`            | —                        | ignored                                  |
//!
//! Custom events can be emitted with `h.api.hook.emit(name, ...)`.
//!
//! Errors: a handler that raises is logged, recorded (an `error` event in
//! the run) and skipped; only a handler registered with `fatal = true`
//! aborts the run. Transforming hook points record each handler's effect
//! as a `hook.fired` event (`transformed`/`cancelled`/`no-op`/`error`, with
//! the changed keys before and after) so replay never re-runs hooks.

use crate::harness::events::EventBody;
use crate::harness::host::{Host, RunRt, current_task};
use crate::harness::vm::{HookDef, Registry, Vm, ctx, rt_err, to_json};
use mlua::{Function, IntoLuaMulti, Lua, MultiValue, Table, Value as LV};
use serde_json::{Map, Value, json};
use std::rc::Rc;

pub const CORE_EVENTS: &[&str] = &[
    "input",
    "run_start",
    "run_end",
    "pre_model_request",
    "post_model_response",
    "pre_tool_call",
    "post_tool_call",
    "server_tool_call",
    "pre_context_assembly",
    "post_context_assembly",
    "on_interrupt",
    "on_error",
    "schedule_fire",
    "reload",
    "ready",
    "shutdown",
    "pre_attach",
    "post_attach",
    "run_finished",
];

pub fn valid_event(e: &str) -> bool {
    !e.is_empty()
        && e.len() <= 64
        && e.chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | '-'))
}

/// One registered handler, as dispatched.
#[derive(Clone)]
pub struct Handler {
    pub id: u64,
    pub priority: i64,
    pub fatal: bool,
    pub func: Function,
}

/// Handlers for `event`, highest priority first, then registration order.
pub fn handlers_full(reg: &Registry, event: &str) -> Vec<Handler> {
    let hooks = reg.hooks.borrow();
    let mut v: Vec<&HookDef> = hooks.iter().filter(|h| h.event == event).collect();
    v.sort_by(|a, b| b.priority.cmp(&a.priority).then(a.id.cmp(&b.id)));
    v.into_iter()
        .map(|h| Handler {
            id: h.id,
            priority: h.priority,
            fatal: h.fatal,
            func: h.func.clone(),
        })
        .collect()
}

pub fn has(reg: &Registry, event: &str) -> bool {
    reg.hooks.borrow().iter().any(|h| h.event == event)
}

/// The run a hook point belongs to: the given one, else the current task's.
fn hook_run(host: &Rc<Host>, run: Option<&Rc<RunRt>>) -> Option<Rc<RunRt>> {
    match run {
        Some(r) => Some(r.clone()),
        None => current_task()
            .and_then(|t| t.run.clone())
            .and_then(|id| host.runs.borrow().get(&id).cloned()),
    }
}

/// A hook handler raised. Logged, recorded (an `error` event in the run, if
/// any) and reported to `on_error`. A handler registered with
/// `fatal = true` aborts the run: it is stopped and cancelled.
fn hook_failed(
    host: &Rc<Host>,
    reg: &Registry,
    event: &str,
    h: &Handler,
    run: Option<&Rc<RunRt>>,
    e: &mlua::Error,
) -> String {
    let msg = crate::harness::vm::friendly(e);
    let source = format!("hook:{event}");
    host.report_error(
        reg,
        run.map(|r| r.as_ref()),
        &source,
        &msg,
        h.fatal,
        crate::harness::front::Level::Error,
    );
    if h.fatal {
        if let Some(r) = run {
            r.stop.set(true);
            r.cancel.cancel();
            r.inbox_notify.notify_waiters();
        }
    }
    msg
}

/// Call every handler of an observe-only hook (return values ignored).
/// Errors are logged and skipped (fatal handlers abort the run).
pub async fn emit_simple(host: &Rc<Host>, vm: &Rc<Vm>, event: &str, args: MultiValue) {
    emit_reg(host, &vm.reg, event, args).await
}

pub async fn emit_reg(host: &Rc<Host>, reg: &Registry, event: &str, args: MultiValue) {
    emit_run(host, reg, event, args, None).await
}

pub async fn emit_run(
    host: &Rc<Host>,
    reg: &Registry,
    event: &str,
    args: MultiValue,
    run: Option<&Rc<RunRt>>,
) {
    for h in handlers_full(reg, event) {
        if let Err(e) = h.func.call_async::<()>(args.clone()).await {
            let run = hook_run(host, run);
            hook_failed(host, reg, event, &h, run.as_ref(), &e);
        }
    }
}

pub enum Outcome {
    Keep(LV),
    Cancel(String),
}

/// Values bigger than this are recorded in `hook.fired` as a summary.
const RECORD_MAX: usize = 4096;

fn summarize(v: Value) -> Value {
    let s = v.to_string();
    if s.len() <= RECORD_MAX {
        v
    } else {
        json!(format!(
            "[{} bytes, fnv64 {:016x}]",
            s.len(),
            crate::harness::api::run::fnv64(s.as_bytes())
        ))
    }
}

/// What a transforming handler changed: the top-level keys whose values
/// differ (plus `ident` keys, always), as `(before, after)` objects.
fn diff(before: &Value, after: &Value, ident: &[&str], full: &[&str]) -> Option<(Value, Value)> {
    match (before, after) {
        (Value::Object(b), Value::Object(a)) => {
            let (mut bo, mut ao) = (Map::new(), Map::new());
            let mut changed = false;
            let keys: std::collections::BTreeSet<&String> = b.keys().chain(a.keys()).collect();
            for k in keys {
                let (x, y) = (b.get(k), a.get(k));
                if x != y {
                    changed = true;
                    let keep = full.contains(&k.as_str());
                    let f = |v: Option<&Value>| {
                        let v = v.cloned().unwrap_or(Value::Null);
                        if keep { v } else { summarize(v) }
                    };
                    bo.insert(k.clone(), f(x));
                    ao.insert(k.clone(), f(y));
                }
            }
            if !changed {
                return None;
            }
            for k in ident {
                if let Some(v) = b.get(*k) {
                    bo.insert(k.to_string(), summarize(v.clone()));
                }
            }
            Some((Value::Object(bo), Value::Object(ao)))
        }
        (b, a) if b == a => None,
        (b, a) => Some((summarize(b.clone()), summarize(a.clone()))),
    }
}

/// JSON view of a hook payload; functions and other non-data become null.
fn snapshot(v: &LV) -> Value {
    to_json(v).unwrap_or_else(|_| lenient(v, 0))
}

/// Best-effort JSON for payloads holding functions, userdata or cycles
/// (e.g. a request with `run = <run object>`): non-data values become
/// `"<function>"` etc., and nesting stops at depth 16.
fn lenient(v: &LV, depth: usize) -> Value {
    match v {
        LV::Nil => Value::Null,
        LV::Boolean(b) => Value::Bool(*b),
        LV::Integer(i) => json!(i),
        LV::Number(n) => json!(n),
        LV::String(s) => Value::String(s.to_string_lossy()),
        LV::Table(t) if depth < 16 => {
            if let Ok(id) = t.get::<Option<String>>("id") {
                // Run objects and similar handles: their id identifies them.
                if t.contains_key("send").unwrap_or(false) {
                    return json!({ "id": id });
                }
            }
            let mut m = Map::new();
            let mut seq = vec![];
            let n = t.raw_len();
            for pair in t.pairs::<LV, LV>() {
                let Ok((k, val)) = pair else { continue };
                match k {
                    LV::Integer(i) if i >= 1 && (i as usize) <= n => {
                        seq.push((i, lenient(&val, depth + 1)));
                    }
                    LV::Number(f) if f >= 1.0 && f.fract() == 0.0 && (f as usize) <= n => {
                        seq.push((f as i64, lenient(&val, depth + 1)));
                    }
                    other => {
                        let key = match &other {
                            LV::String(s) => s.to_string_lossy(),
                            o => format!("{o:?}"),
                        };
                        m.insert(key, lenient(&val, depth + 1));
                    }
                }
            }
            if m.is_empty() && !seq.is_empty() {
                seq.sort_by_key(|(i, _)| *i);
                Value::Array(seq.into_iter().map(|(_, v)| v).collect())
            } else {
                for (i, v) in seq {
                    m.insert(i.to_string(), v);
                }
                Value::Object(m)
            }
        }
        LV::Table(_) => json!("<table>"),
        LV::Function(_) => json!("<function>"),
        other => json!(format!("<{}>", other.type_name())),
    }
}

/// Options for [`transform`].
pub struct HookPoint<'a> {
    pub event: &'a str,
    /// Handlers may cancel (`false` or `{cancel = reason}`).
    pub allow_cancel: bool,
    /// The run the hook point belongs to (default: the current task's).
    pub run: Option<&'a Rc<RunRt>>,
    /// Payload keys always written to `hook.fired.before` (identify the target).
    pub ident: &'a [&'a str],
    /// Keys recorded in full even when large (replay reads them).
    pub full: &'a [&'a str],
}

/// Run a transforming hook chain: each handler sees the current payload and
/// may return nil (keep), a replacement, or `false` / `{cancel = reason}`.
/// Each handler's effect is recorded as `hook.fired` in the run's file, so
/// replay reads it instead of re-running the hook. A handler that raises is
/// logged, recorded and skipped; if it was registered `fatal = true` the run
/// is aborted and the error is returned.
pub async fn transform(
    lua: &Lua,
    point: HookPoint<'_>,
    payload: LV,
    extra: impl IntoLuaMulti + Clone,
) -> mlua::Result<Outcome> {
    let (host, reg) = ctx(lua)?;
    let event = point.event;
    let run = hook_run(&host, point.run);
    let record = |body: EventBody| {
        if let Some(r) = &run {
            let _ = host.append(r, body);
        }
    };
    let mut cur = payload;
    for h in handlers_full(&reg, event) {
        let before = if run.is_some() {
            snapshot(&cur)
        } else {
            Value::Null
        };
        let fired =
            |effect: &str, b: Value, a: Value, error: Option<String>| EventBody::HookFired {
                event: event.to_string(),
                hook_id: h.id,
                priority: h.priority,
                effect: effect.to_string(),
                before: b,
                after: a,
                error,
                fatal: h.fatal,
            };
        let r: LV = match h.func.call_async((cur.clone(), extra.clone())).await {
            Ok(v) => v,
            Err(e) => {
                record(fired("error", Value::Null, Value::Null, None));
                let msg = hook_failed(&host, &reg, event, &h, run.as_ref(), &e);
                if h.fatal {
                    return Err(rt_err(format!("fatal hook '{event}': {msg}")));
                }
                continue;
            }
        };
        let cancel_reason = match &r {
            LV::Boolean(false) if point.allow_cancel => Some(format!("cancelled by {event} hook")),
            LV::Table(t) if point.allow_cancel && t.contains_key("cancel")? => {
                Some(match t.get::<LV>("cancel")? {
                    LV::String(s) => s.to_string_lossy(),
                    _ => format!("cancelled by {event} hook"),
                })
            }
            _ => None,
        };
        if let Some(reason) = cancel_reason {
            if run.is_some() {
                let mut b = Map::new();
                if let Value::Object(o) = &before {
                    for k in point.ident {
                        if let Some(v) = o.get(*k) {
                            b.insert(k.to_string(), summarize(v.clone()));
                        }
                    }
                }
                record(fired(
                    "cancelled",
                    if b.is_empty() {
                        Value::Null
                    } else {
                        Value::Object(b)
                    },
                    json!({ "reason": reason }),
                    None,
                ));
            }
            return Ok(Outcome::Cancel(reason));
        }
        match r {
            LV::Nil => {
                // In-place edits of a table payload count as transformations.
                if run.is_some() {
                    match diff(&before, &snapshot(&cur), point.ident, point.full) {
                        Some((b, a)) => record(fired("transformed", b, a, None)),
                        None => record(fired("no-op", Value::Null, Value::Null, None)),
                    }
                }
            }
            other => {
                if run.is_some() {
                    match diff(&before, &snapshot(&other), point.ident, point.full) {
                        Some((b, a)) => record(fired("transformed", b, a, None)),
                        None => record(fired("no-op", Value::Null, Value::Null, None)),
                    }
                }
                cur = other;
            }
        }
    }
    Ok(Outcome::Keep(cur))
}

pub fn install(lua: &Lua, api: &Table) -> mlua::Result<()> {
    let t = lua.create_table()?;
    t.set(
        "on",
        lua.create_function(|lua, (event, f, o): (String, Function, Option<Table>)| {
            let (_, reg) = ctx(lua)?;
            if !valid_event(&event) {
                return Err(rt_err(format!("hook.on: invalid event name '{event}'")));
            }
            let (priority, fatal) = match &o {
                Some(o) => (
                    o.get::<Option<i64>>("priority")?.unwrap_or(0),
                    o.get::<Option<bool>>("fatal")?.unwrap_or(false),
                ),
                None => (0, false),
            };
            let id = reg.next();
            reg.hooks.borrow_mut().push(HookDef {
                id,
                event,
                priority,
                fatal,
                func: f,
            });
            Ok(id)
        })?,
    )?;
    // The spec's name for `on`.
    let on: Function = t.get("on")?;
    t.set("register", on)?;
    t.set(
        "off",
        lua.create_function(|lua, id: u64| {
            let (_, reg) = ctx(lua)?;
            let mut hooks = reg.hooks.borrow_mut();
            let n = hooks.len();
            hooks.retain(|h| h.id != id);
            Ok(hooks.len() != n)
        })?,
    )?;
    t.set(
        "list",
        lua.create_function(|lua, ()| {
            let (_, reg) = ctx(lua)?;
            let out = lua.create_table()?;
            for (i, h) in reg.hooks.borrow().iter().enumerate() {
                let e = lua.create_table()?;
                e.set("id", h.id)?;
                e.set("event", h.event.clone())?;
                e.set("priority", h.priority)?;
                e.set("fatal", h.fatal)?;
                out.set(i + 1, e)?;
            }
            Ok(out)
        })?,
    )?;
    t.set(
        "emit",
        lua.create_async_function(|lua: Lua, (event, args): (String, MultiValue)| async move {
            let (host, reg) = ctx(&lua)?;
            emit_reg(&host, &reg, &event, args).await;
            Ok(())
        })?,
    )?;
    t.set("events", CORE_EVENTS.to_vec())?;
    api.set("hook", t)
}
