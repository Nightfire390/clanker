//! Handlers, durable schedules and the `harness_*` system tools (spec §7.6,
//! P6).
//!
//! * `h.api.handler.register(name, fn, {model_schedulable, description, args_schema})`
//! * `h.api.schedule.add{handler, delay|in|at, every, args, run, id, replace}` → id
//! * `h.api.schedule.cancel(id)`, `.list{handler}`, `.get(id)`
//! * `h.api.system_tools.configure{harness_x = bool, all = bool}`, `.list()`
//!
//! Schedules live in `<data>/schedules.json` (atomic writes) and survive
//! restarts. Registering and cancelling one appends `schedule.registered` /
//! `schedule.cancelled` to the schedule's run file, or to
//! `<data>/harness.jsonl` when it belongs to no run. Handlers are called as
//! `fn(args, schedule)`. A due
//! schedule is written back (or removed) *before* its handler runs, so a fire
//! is at-most-once. Firing appends `schedule.fired` to the schedule's run and
//! leaves that run stopped: the handler decides whether to resume it (Q6).
//! A schedule whose handler the current config does not register is an
//! orphan: it is reported once per config generation and kept.
//!
//! Every system tool wraps the same primitive the config author has
//! (thesis T3); none of them can execute code or read secrets (T4, Q5).

use crate::harness::api::hook::emit_run;
use crate::harness::api::tool::{ToolOutcome, check_args, compile_schema};
use crate::harness::events::{EventBody, now_ms};
use crate::harness::front::Level;
use crate::harness::host::{Host, RunRt};
use crate::harness::store::{Schedule, new_id, valid_id};
use crate::harness::vm::{
    HandlerDef, Registry, ToolDef, ToolHandler, Vm, ctx, opt, rt_err, to_json, to_lua,
};
use mlua::{Function, Lua, MultiValue, Table, Value as LV};
use serde_json::{Value, json};
use std::rc::Rc;

/// Model-created schedules: at most this many at once …
pub const MODEL_MAX_SCHEDULES: usize = 32;
/// … recurring no more often than this …
pub const MODEL_MIN_EVERY_MS: i64 = 60_000;
/// … and no further out than this.
pub const MODEL_MAX_DELAY_MS: i64 = 366 * 24 * 3600 * 1000;
/// Config-created recurring schedules: at least this interval.
pub const MIN_EVERY_MS: i64 = 1_000;

/// (name, description, schema DSL as JSON)
pub fn system_tools() -> Vec<(&'static str, &'static str, Value)> {
    vec![
        (
            "harness_time_now",
            "Current date and time (local ISO 8601, UTC ISO 8601, unix seconds).",
            json!({}),
        ),
        (
            "harness_schedule_add",
            "Schedule a registered handler to run later in this conversation (see harness_handler_list). Give delay_seconds or at (ISO 8601); every_seconds makes it recurring (>= 60). Returns the schedule id.",
            json!({
                "handler": {"type": "string", "required": true, "description": "Handler name from harness_handler_list"},
                "delay_seconds": {"type": "number", "description": "Fire after this many seconds"},
                "at": {"type": "string", "description": "Fire at this ISO 8601 time (with offset)"},
                "every_seconds": {"type": "number", "description": "Repeat interval in seconds (>= 60)"},
                "args": {"type": "object", "description": "Arguments for the handler (see its args_schema)"}
            }),
        ),
        (
            "harness_schedule_list",
            "List pending schedules of model-schedulable handlers.",
            json!({}),
        ),
        (
            "harness_schedule_cancel",
            "Cancel a pending schedule that you created in this conversation, by id.",
            json!({"id": {"type": "string", "required": true}}),
        ),
        (
            "harness_handler_list",
            "List the handlers you may schedule, with their argument schemas.",
            json!({}),
        ),
        (
            "harness_state_get",
            "Read the harness state (read-only). Without key: list namespaces and keys. key alone reads your own notes (harness_state_set); \"ns/key\" reads another namespace (\"global/key\" for the shared one, \"run/key\" for this conversation's state).",
            json!({"key": {"type": "string", "description": "key, or ns/key"}}),
        ),
        (
            "harness_state_set",
            "Store a JSON value under a key in your own notes namespace (null deletes).",
            json!({"key": {"type": "string", "required": true}, "value": {"type": "any", "description": "Any JSON value"}}),
        ),
        (
            "harness_run_list",
            "List conversations (runs): id, name, last update, status.",
            json!({}),
        ),
        (
            "harness_run_read",
            "Read the recent messages of this conversation or of one shared with it, by id, id prefix or name.",
            json!({"run": {"type": "string", "required": true}, "limit": {"type": "integer", "description": "Messages to return (default 20, max 100)"}}),
        ),
    ]
}

fn sys_enabled(reg: &Registry, name: &str) -> bool {
    let m = reg.system_tools.borrow();
    m.get(name)
        .or_else(|| m.get("all"))
        .copied()
        .unwrap_or(true)
}

/// The model-schedulable handler names (sorted): the `enum` of
/// `harness_schedule_add`'s `handler` parameter.
pub fn schedulable_handlers(reg: &Registry) -> Vec<String> {
    reg.handlers
        .borrow()
        .values()
        .filter(|h| h.model_schedulable)
        .map(|h| h.name.clone())
        .collect()
}

pub fn system_tool_defs(reg: &Registry) -> Vec<ToolDef> {
    system_tools()
        .into_iter()
        .filter(|(n, _, _)| sys_enabled(reg, n))
        .map(|(n, d, s)| {
            let mut schema = compile_schema(s).unwrap_or_else(|_| json!({"type": "object"}));
            if n == "harness_schedule_add" {
                // Built per request: the enum follows handler registration.
                schema["properties"]["handler"]["enum"] = json!(schedulable_handlers(reg));
            }
            ToolDef {
                name: n.to_string(),
                description: d.to_string(),
                schema,
                handler: ToolHandler::System(n),
                model_visible: true,
                origin: "system".into(),
            }
        })
        .collect()
}

/// Record a schedule lifecycle event in the schedule's run file, or in
/// `<data>/harness.jsonl` when it has no (openable) run.
fn record_schedule(host: &Rc<Host>, run: Option<&str>, body: EventBody) {
    let rt = run.and_then(|id| host.open_run(id).ok());
    let _ = host.record(rt.as_deref(), body);
}

fn registered(sch: &Schedule) -> EventBody {
    EventBody::ScheduleRegistered {
        schedule_id: sch.id.clone(),
        handler: sch.handler.clone(),
        due: sch.due,
        every_ms: sch.every_ms,
        args: sch.args.clone(),
        source: sch.source.clone(),
    }
}

/// Remove a schedule and record `schedule.cancelled` (`by`: "config",
/// "model"). `Ok(false)` when there was no such schedule.
pub fn cancel_schedule(host: &Rc<Host>, id: &str, by: &str) -> anyhow::Result<bool> {
    let old = host.schedules.get(id)?;
    let removed = host.schedules.remove(id)?;
    host.sched_wake.notify_one();
    if let (true, Some(o)) = (removed, old) {
        record_schedule(
            host,
            o.run.as_deref(),
            EventBody::ScheduleCancelled {
                schedule_id: o.id.clone(),
                handler: o.handler.clone(),
                by: by.to_string(),
            },
        );
    }
    Ok(removed)
}

// ----- schedules ------------------------------------------------------------

pub struct AddSpec {
    pub handler: String,
    pub due: i64,
    pub every_ms: Option<i64>,
    pub args: Value,
    pub run: Option<String>,
    pub id: Option<String>,
    pub replace: bool,
    pub source: &'static str,
}

/// The one schedule primitive both `h.api.schedule.add` and
/// `harness_schedule_add` use.
pub fn add_schedule(host: &Rc<Host>, reg: &Registry, s: AddSpec) -> Result<Schedule, String> {
    let model = s.source == "model";
    {
        let handlers = reg.handlers.borrow();
        let Some(h) = handlers.get(&s.handler) else {
            return Err(format!("no handler named '{}' is registered", s.handler));
        };
        if model && !h.model_schedulable {
            return Err(format!("handler '{}' is not model-schedulable", s.handler));
        }
        if !h.args_schema.is_null() {
            check_args(
                &h.args_schema,
                &if s.args.is_null() {
                    json!({})
                } else {
                    s.args.clone()
                },
            )
            .map_err(|e| format!("handler '{}' args: {e}", s.handler))?;
        }
    }
    let now = now_ms();
    if let Some(e) = s.every_ms {
        let min = if model {
            MODEL_MIN_EVERY_MS
        } else {
            MIN_EVERY_MS
        };
        if e < min {
            return Err(format!("every must be at least {} seconds", min / 1000));
        }
    }
    if model {
        if s.due - now > MODEL_MAX_DELAY_MS {
            return Err("schedules may be at most a year ahead".into());
        }
        if host
            .schedules
            .list()
            .iter()
            .filter(|x| x.source == "model")
            .count()
            >= MODEL_MAX_SCHEDULES
        {
            return Err(format!(
                "too many pending model schedules (max {MODEL_MAX_SCHEDULES})"
            ));
        }
    }
    if let Some(r) = &s.run {
        if !host.runs_store.exists(r) {
            return Err(format!("unknown run '{r}'"));
        }
    }
    let id = match s.id {
        Some(id) => {
            if !valid_id(&id) {
                return Err(format!("invalid schedule id '{id}'"));
            }
            if !s.replace {
                if let Ok(Some(old)) = host.schedules.get(&id) {
                    return Ok(old); // idempotent: configs re-run on every start/reload
                }
            }
            id
        }
        None => format!("s-{}", new_id()),
    };
    let sch = Schedule {
        id,
        handler: s.handler,
        due: s.due,
        every_ms: s.every_ms,
        args: if s.args.is_null() { json!({}) } else { s.args },
        run: s.run,
        created: now,
        source: s.source.to_string(),
        fired: 0,
    };
    host.schedules.put(&sch).map_err(|e| format!("{e:#}"))?;
    host.sched_wake.notify_one();
    record_schedule(host, sch.run.as_deref(), registered(&sch));
    Ok(sch)
}

fn parse_at(v: &LV) -> mlua::Result<i64> {
    match v {
        LV::Integer(i) => Ok(*i * 1000),
        LV::Number(n) => Ok((*n * 1000.0) as i64),
        LV::String(s) => parse_iso(&s.to_string_lossy()).map_err(rt_err),
        _ => Err(rt_err("at: unix seconds or an ISO 8601 string")),
    }
}

fn parse_iso(s: &str) -> Result<i64, String> {
    chrono::DateTime::parse_from_rfc3339(s)
        .map(|d| d.timestamp_millis())
        .map_err(|e| {
            format!("at '{s}': {e} (use ISO 8601 with offset, e.g. 2026-12-09T18:30:00+05:30)")
        })
}

pub fn iso(ms: i64) -> String {
    chrono::DateTime::from_timestamp_millis(ms)
        .map(|d| {
            d.with_timezone(&chrono::Local)
                .to_rfc3339_opts(chrono::SecondsFormat::Secs, false)
        })
        .unwrap_or_default()
}

fn schedule_json(s: &Schedule) -> Value {
    json!({
        "id": s.id, "handler": s.handler, "due": iso(s.due),
        "every_seconds": s.every_ms.map(|e| e as f64 / 1000.0),
        "args": s.args, "run": s.run, "source": s.source, "fired": s.fired,
    })
}

fn schedule_table(lua: &Lua, s: &Schedule) -> mlua::Result<Table> {
    let t = lua.create_table()?;
    t.set("id", s.id.clone())?;
    t.set("handler", s.handler.clone())?;
    t.set("due", s.due as f64 / 1000.0)?;
    t.set("due_iso", iso(s.due))?;
    t.set("every", s.every_ms.map(|e| e as f64 / 1000.0))?;
    t.set("args", to_lua(lua, &s.args)?)?;
    t.set("run", s.run.clone())?;
    t.set("source", s.source.clone())?;
    t.set("fired", s.fired)?;
    t.set("created", s.created as f64 / 1000.0)?;
    // An orphan: no handler of that name is registered by this config.
    if let Ok((_, reg)) = ctx(lua) {
        t.set("orphan", !reg.handlers.borrow().contains_key(&s.handler))?;
    }
    Ok(t)
}

pub fn start_scheduler(host: &Rc<Host>) {
    let weak = Rc::downgrade(host);
    tokio::task::spawn_local(async move {
        loop {
            let Some(h) = weak.upgrade() else { return };
            if h.shutting_down.get() {
                return;
            }
            let next = fire_due(&h);
            let wait = next
                .map(|d| (d - now_ms()).clamp(0, 60_000))
                .unwrap_or(60_000) as u64;
            {
                let wake = h.sched_wake.notified();
                tokio::pin!(wake);
                tokio::select! {
                    _ = &mut wake => {}
                    _ = tokio::time::sleep(std::time::Duration::from_millis(wait)) => {}
                }
            }
            drop(h);
        }
    });
}

/// Fire everything due; return the next due time (orphans excluded).
fn fire_due(h: &Rc<Host>) -> Option<i64> {
    let vm = h.current_vm()?;
    if h.reloading.get() {
        return Some(now_ms() + 50);
    }
    let mut next = None;
    for s in h.schedules.list() {
        if !vm.reg.handlers.borrow().contains_key(&s.handler) {
            if h.orphans.borrow_mut().insert(s.id.clone()) {
                h.log(
                    Level::Warn,
                    vm.generation,
                    &format!("orphan schedule {}: handler '{}' is not registered by this config (kept; it fires once a config registers it)", s.id, s.handler),
                );
            }
            continue;
        }
        let now = now_ms();
        if s.due <= now {
            if let Err(e) = fire(h, &vm, s, now) {
                h.log(Level::Error, vm.generation, &format!("schedule: {e:#}"));
            }
        } else {
            next = Some(next.map_or(s.due, |n: i64| n.min(s.due)));
        }
    }
    next
}

fn fire(h: &Rc<Host>, vm: &Rc<Vm>, s: Schedule, now: i64) -> anyhow::Result<()> {
    let le = |e: mlua::Error| anyhow::anyhow!("{e}");
    // Durable first: at-most-once even if the process dies mid-handler.
    match s.every_ms {
        Some(e) if e > 0 => {
            let mut n = s.clone();
            n.fired += 1;
            while n.due <= now {
                n.due += e;
            }
            h.schedules.put(&n)?;
        }
        _ => {
            h.schedules.remove(&s.id)?;
        }
    }
    let late = now - s.due;
    let run: Option<Rc<RunRt>> = match &s.run {
        Some(id) => match h.open_run(id) {
            Ok(r) => Some(r),
            Err(e) => {
                h.log(
                    Level::Warn,
                    vm.generation,
                    &format!("schedule {}: run {id}: {e:#}", s.id),
                );
                None
            }
        },
        None => None,
    };
    if let Some(r) = &run {
        h.append(
            r,
            EventBody::ScheduleFired {
                schedule_id: s.id.clone(),
                handler: s.handler.clone(),
                late_ms: late,
                args: s.args.clone(),
            },
        )?;
    }
    let lua = &vm.lua;
    let hargs = to_lua(lua, &s.args).map_err(le)?;
    let c = schedule_table(lua, &s).map_err(le)?;
    c.set("schedule_id", s.id.clone()).map_err(le)?;
    c.set("late_ms", late).map_err(le)?;
    c.set("fired_at", now as f64 / 1000.0).map_err(le)?;
    c.set("run", run.as_ref().map(|r| r.id.clone()))
        .map_err(le)?;
    let Some(f) = vm
        .reg
        .handlers
        .borrow()
        .get(&s.handler)
        .map(|d| d.func.clone())
    else {
        return Ok(());
    };
    h.log(
        Level::Debug,
        vm.generation,
        &format!(
            "schedule {} fired → handler '{}' (late {late} ms)",
            s.id, s.handler
        ),
    );
    let host = h.clone();
    let reg = vm.reg.clone();
    let keep = vm.clone();
    let label = format!("handler {}", s.handler);
    let generation = vm.generation;
    h.spawn_scoped(
        vm.reg.clone(),
        &label.clone(),
        run.map(|r| r.id.clone()),
        None,
        async move {
            let _keep = keep;
            let rt = c
                .get::<Option<String>>("run")
                .ok()
                .flatten()
                .and_then(|id| host.runs.borrow().get(&id).cloned());
            emit_run(
                &host,
                &reg,
                "schedule_fire",
                MultiValue::from_vec(vec![LV::Table(c.clone())]),
                rt.as_ref(),
            )
            .await;
            if let Err(e) = f.call_async::<()>((hargs, c)).await {
                host.lua_error(generation, &label, &e);
            }
        },
    );
    Ok(())
}

// ----- system tools ---------------------------------------------------------

fn ok(v: Value) -> ToolOutcome {
    ToolOutcome {
        content: serde_json::to_string_pretty(&v).unwrap_or_default(),
        is_error: false,
        data: Some(v),
        cancelled: false,
    }
}

fn fail(msg: impl Into<String>) -> ToolOutcome {
    ToolOutcome {
        content: format!("error: {}", msg.into()),
        is_error: true,
        data: None,
        cancelled: false,
    }
}

fn model_visible_schedule(reg: &Registry, s: &Schedule) -> bool {
    s.source == "model"
        || reg
            .handlers
            .borrow()
            .get(&s.handler)
            .is_some_and(|h| h.model_schedulable)
}

pub async fn run_system_tool(
    lua: &Lua,
    which: &str,
    args: &Value,
    run: Option<&Rc<RunRt>>,
) -> mlua::Result<ToolOutcome> {
    let (host, reg) = ctx(lua)?;
    let s = |k: &str| args.get(k).and_then(Value::as_str).map(str::to_string);
    let n = |k: &str| args.get(k).and_then(Value::as_f64);
    Ok(match which {
        "harness_time_now" => {
            let ms = now_ms();
            ok(json!({
                "local": iso(ms),
                "utc": chrono::DateTime::from_timestamp_millis(ms).map(|d| d.to_rfc3339_opts(chrono::SecondsFormat::Secs, true)),
                "unix": ms / 1000,
            }))
        }
        "harness_schedule_add" => {
            let now = now_ms();
            let due = match (n("delay_seconds"), s("at")) {
                (Some(d), None) if d >= 0.0 => now + (d * 1000.0) as i64,
                (None, Some(a)) => match parse_iso(&a) {
                    Ok(t) => t,
                    Err(e) => return Ok(fail(e)),
                },
                _ => return Ok(fail("give exactly one of delay_seconds (>= 0) or at")),
            };
            let spec = AddSpec {
                handler: s("handler").unwrap_or_default(),
                due,
                every_ms: n("every_seconds").map(|e| (e * 1000.0) as i64),
                args: args.get("args").cloned().unwrap_or(json!({})),
                run: run.map(|r| r.id.clone()),
                id: None,
                replace: false,
                source: "model",
            };
            match add_schedule(&host, &reg, spec) {
                Ok(sch) => ok(schedule_json(&sch)),
                Err(e) => fail(e),
            }
        }
        "harness_schedule_list" => {
            let v: Vec<Value> = host
                .schedules
                .list()
                .iter()
                .filter(|x| model_visible_schedule(&reg, x))
                .map(|x| {
                    let mut j = schedule_json(x);
                    j["cancellable"] = json!(
                        x.source == "model" && x.run.as_deref() == run.map(|r| r.id.as_str())
                    );
                    j
                })
                .collect();
            ok(json!(v))
        }
        "harness_schedule_cancel" => {
            // Scoped: only schedules the model created in this run.
            let id = s("id").unwrap_or_default();
            let me = run.map(|r| r.id.as_str());
            let mine = |x: &Schedule| x.source == "model" && x.run.as_deref() == me;
            match host.schedules.get(&id) {
                Ok(Some(x)) if mine(&x) => match cancel_schedule(&host, &id, "model") {
                    Ok(_) => ok(json!({"cancelled": id})),
                    Err(e) => fail(format!("{e:#}")),
                },
                _ => fail(format!(
                    "no schedule '{id}' that this conversation created (you can only cancel your own)"
                )),
            }
        }
        "harness_handler_list" => {
            let v: Vec<Value> = reg
                .handlers
                .borrow()
                .values()
                .filter(|h| h.model_schedulable)
                .map(|h| json!({"name": h.name, "description": h.description, "args_schema": h.args_schema}))
                .collect();
            ok(json!(v))
        }
        "harness_state_get" => read_state(&host, run, s("key").as_deref()),
        "harness_state_set" => {
            let v = args.get("value").cloned().unwrap_or(Value::Null);
            if v.to_string().len() > 64 * 1024 {
                return Ok(fail("value too large (max 64 KiB)"));
            }
            match host
                .state_ns("model")
                .set(&s("key").unwrap_or_default(), &v)
            {
                Ok(()) => ok(json!({"ok": true})),
                Err(e) => fail(format!("{e:#}")),
            }
        }
        "harness_run_list" => {
            let v: Vec<Value> = host
                .runs_store
                .list()
                .into_iter()
                .take(50)
                .map(|m| {
                    let status = host
                        .runs
                        .borrow()
                        .get(&m.id)
                        .map(|r| status_str(r.status.get()))
                        .unwrap_or("stopped");
                    let readable = may_read_run(run, &m.id);
                    json!({"id": m.id, "name": m.name, "updated": iso(m.updated), "status": status, "readable": readable})
                })
                .collect();
            ok(json!(v))
        }
        "harness_run_read" => {
            let q = s("run").unwrap_or_default();
            let limit = n("limit").unwrap_or(20.0).clamp(1.0, 100.0) as usize;
            let id = match host.runs_store.find(&q) {
                Ok(id) => id,
                Err(e) => return Ok(fail(format!("{e:#}"))),
            };
            // Scoped (security): the calling run itself, or a run that the
            // config shared with it (`run:share`).
            if !may_read_run(run, &id) {
                return Ok(fail(format!(
                    "run '{q}' is not shared with this conversation"
                )));
            }
            let path = host
                .runs_store
                .conversation(&id)
                .map_err(|e| rt_err(format!("{e:#}")))?;
            let events = crate::harness::events::read_events(&path).unwrap_or_default();
            let mut msgs: Vec<Value> = vec![];
            for e in events {
                match e.body {
                    EventBody::UserMessage { text, .. } => {
                        msgs.push(json!({"role": "user", "text": text}))
                    }
                    EventBody::ModelResponse { text, .. } if !text.is_empty() => {
                        msgs.push(json!({"role": "assistant", "text": text}))
                    }
                    EventBody::ModelInterrupted { partial, .. } => msgs
                        .push(json!({"role": "assistant", "text": partial, "interrupted": true})),
                    EventBody::Notice { text, .. } => {
                        msgs.push(json!({"role": "notice", "text": text}))
                    }
                    _ => {}
                }
            }
            let skip = msgs.len().saturating_sub(limit);
            ok(json!({"run": id, "messages": msgs[skip..]}))
        }
        other => fail(format!("unknown system tool {other}")),
    })
}

/// May the model in `caller` read run `target`? Itself, or a run listed in
/// the caller's `meta.shared`.
pub fn may_read_run(caller: Option<&Rc<RunRt>>, target: &str) -> bool {
    let Some(c) = caller else { return false };
    c.id == target || c.meta.borrow().shared.iter().any(|s| s == target)
}

/// Names that look like secrets are never readable by the model.
pub fn secret_like(name: &str) -> bool {
    let n = name.to_ascii_lowercase();
    [
        "secret",
        "token",
        "password",
        "passwd",
        "api_key",
        "apikey",
        "api-key",
        "credential",
        "private",
        "auth",
        "cookie",
        "session_key",
    ]
    .iter()
    .any(|w| n.contains(w))
}

/// `harness_state_get`: read-only view of `<data>/state/` (+ this run's
/// state as `run/…`), excluding secret-looking names.
fn read_state(host: &Rc<Host>, run: Option<&Rc<RunRt>>, key: Option<&str>) -> ToolOutcome {
    use crate::harness::store::{StateStore, valid_name};
    let run_store = || {
        run.and_then(|r| host.runs_store.dir(&r.id).ok())
            .map(|d| StateStore::new(d.join("state")))
    };
    let visible = |k: &String| !secret_like(k);
    let Some(key) = key.filter(|k| !k.is_empty()) else {
        // Listing: namespaces and their keys.
        let mut out = serde_json::Map::new();
        out.insert(
            "global".into(),
            json!(
                host.state_ns("global")
                    .keys()
                    .into_iter()
                    .filter(visible)
                    .collect::<Vec<_>>()
            ),
        );
        let root = host.opts.data_dir.join("state");
        let mut nss: Vec<String> = std::fs::read_dir(&root)
            .into_iter()
            .flatten()
            .flatten()
            .filter(|e| e.path().is_dir())
            .filter_map(|e| e.file_name().to_str().map(str::to_string))
            .filter(|n| valid_name(n) && !secret_like(n) && n != "global" && n != "run")
            .collect();
        nss.sort();
        for n in nss {
            let keys: Vec<String> = host
                .state_ns(&n)
                .keys()
                .into_iter()
                .filter(visible)
                .collect();
            out.insert(n, json!(keys));
        }
        if let Some(st) = run_store() {
            out.insert(
                "run".into(),
                json!(st.keys().into_iter().filter(visible).collect::<Vec<_>>()),
            );
        }
        return ok(json!({"namespaces": out}));
    };
    let (ns, k) = match key.split_once('/') {
        Some((ns, k)) => (ns, k),
        None => ("model", key),
    };
    if !valid_name(ns) || !valid_name(k) {
        return fail(format!("invalid state key '{key}'"));
    }
    if secret_like(ns) || secret_like(k) {
        return fail(format!("'{key}' looks like a secret and is not readable"));
    }
    let store = match ns {
        "run" => match run_store() {
            Some(s) => s,
            None => return fail("no current conversation"),
        },
        other => host.state_ns(other),
    };
    match store.get(k) {
        Ok(v) => ok(json!({"key": key, "value": v})),
        Err(e) => fail(format!("{e:#}")),
    }
}

// ----- Lua API --------------------------------------------------------------

pub fn install(lua: &Lua, api: &Table) -> mlua::Result<()> {
    let handler = lua.create_table()?;
    handler.set(
        "register",
        lua.create_function(|lua, (name, f, o): (String, Function, Option<Table>)| {
            let (_, reg) = ctx(lua)?;
            if !crate::harness::store::valid_name(&name) {
                return Err(rt_err(format!("invalid handler name '{name}'")));
            }
            let (ms, desc, schema) = match &o {
                Some(o) => (
                    opt::<bool>(o, "model_schedulable")?.unwrap_or(false),
                    opt::<String>(o, "description")?.unwrap_or_default(),
                    match opt::<LV>(o, "args_schema")? {
                        Some(v) => {
                            compile_schema(to_json(&v)?).map_err(|e| rt_err(format!("{e:#}")))?
                        }
                        None => Value::Null,
                    },
                ),
                None => (false, String::new(), Value::Null),
            };
            reg.handlers.borrow_mut().insert(
                name.clone(),
                HandlerDef {
                    name,
                    func: f,
                    model_schedulable: ms,
                    description: desc,
                    args_schema: schema,
                },
            );
            Ok(())
        })?,
    )?;
    handler.set(
        "unregister",
        lua.create_function(|lua, name: String| {
            let (_, reg) = ctx(lua)?;
            Ok(reg.handlers.borrow_mut().remove(&name).is_some())
        })?,
    )?;
    handler.set(
        "list",
        lua.create_function(|lua, ()| {
            let (_, reg) = ctx(lua)?;
            let out = lua.create_table()?;
            for (i, h) in reg.handlers.borrow().values().enumerate() {
                let t = lua.create_table()?;
                t.set("name", h.name.clone())?;
                t.set("model_schedulable", h.model_schedulable)?;
                t.set("description", h.description.clone())?;
                t.set("args_schema", to_lua(lua, &h.args_schema)?)?;
                out.set(i + 1, t)?;
            }
            Ok(out)
        })?,
    )?;
    api.set("handler", handler)?;

    let sched = lua.create_table()?;
    sched.set(
        "add",
        lua.create_function(|lua, o: Table| {
            let (host, reg) = ctx(lua)?;
            let now = now_ms();
            let delay = match (opt::<f64>(&o, "delay")?, opt::<f64>(&o, "in")?) {
                (Some(_), Some(_)) => {
                    return Err(rt_err("schedule.add: give delay or in, not both"));
                }
                (d, i) => d.or(i),
            };
            let due = match (delay, opt::<LV>(&o, "at")?) {
                (Some(d), None) => now + (d.max(0.0) * 1000.0) as i64,
                (None, Some(a)) => parse_at(&a)?,
                (None, None) => match opt::<f64>(&o, "every")? {
                    Some(e) => now + (e * 1000.0) as i64,
                    None => {
                        return Err(rt_err(
                            "schedule.add: give delay (or in) seconds, at, or every",
                        ));
                    }
                },
                _ => return Err(rt_err("schedule.add: give delay or at, not both")),
            };
            let run = match opt::<LV>(&o, "run")? {
                None | Some(LV::Nil) => None,
                Some(v) => Some(crate::harness::api::run::resolve_run(&host, &v)?.id.clone()),
            };
            let spec = AddSpec {
                handler: o.get("handler")?,
                due,
                every_ms: opt::<f64>(&o, "every")?.map(|e| (e * 1000.0) as i64),
                args: match opt::<LV>(&o, "args")? {
                    Some(v) => to_json(&v)?,
                    None => json!({}),
                },
                run,
                id: opt(&o, "id")?,
                replace: opt::<bool>(&o, "replace")?.unwrap_or(false),
                source: "config",
            };
            add_schedule(&host, &reg, spec)
                .map(|s| s.id)
                .map_err(rt_err)
        })?,
    )?;
    sched.set(
        "cancel",
        lua.create_function(|lua, id: String| {
            let (host, _) = ctx(lua)?;
            cancel_schedule(&host, &id, "config").map_err(|e| rt_err(format!("{e:#}")))
        })?,
    )?;
    sched.set(
        "get",
        lua.create_function(|lua, id: String| {
            let (host, _) = ctx(lua)?;
            match host
                .schedules
                .get(&id)
                .map_err(|e| rt_err(format!("{e:#}")))?
            {
                Some(s) => Ok(Some(schedule_table(lua, &s)?)),
                None => Ok(None),
            }
        })?,
    )?;
    sched.set(
        "list",
        lua.create_function(|lua, o: Option<Table>| {
            let (host, _) = ctx(lua)?;
            let want: Option<String> = match &o {
                Some(o) => opt(o, "handler")?,
                None => None,
            };
            let out = lua.create_table()?;
            let mut i = 0;
            for s in host.schedules.list() {
                if want.as_ref().is_some_and(|w| *w != s.handler) {
                    continue;
                }
                i += 1;
                out.set(i, schedule_table(lua, &s)?)?;
            }
            Ok(out)
        })?,
    )?;
    api.set("schedule", sched)?;

    let st = lua.create_table()?;
    st.set(
        "configure",
        lua.create_function(|lua, o: Table| {
            let (_, reg) = ctx(lua)?;
            let names: Vec<&str> = system_tools().iter().map(|t| t.0).collect();
            let mut pairs: Vec<(String, bool)> =
                o.pairs::<String, bool>().collect::<mlua::Result<_>>()?;
            pairs.sort_by_key(|(k, _)| k != "all"); // `all` first, then overrides
            for (k, v) in pairs {
                let k = if k == "all" || k.starts_with("harness_") {
                    k
                } else {
                    format!("harness_{k}")
                };
                if k != "all" && !names.contains(&k.as_str()) {
                    return Err(rt_err(format!(
                        "unknown system tool '{k}' (known: {})",
                        names.join(", ")
                    )));
                }
                if k == "all" {
                    reg.system_tools.borrow_mut().clear();
                }
                reg.system_tools.borrow_mut().insert(k, v);
            }
            Ok(())
        })?,
    )?;
    st.set(
        "list",
        lua.create_function(|lua, ()| {
            let (_, reg) = ctx(lua)?;
            let out = lua.create_table()?;
            for (i, (n, d, _)) in system_tools().into_iter().enumerate() {
                let t = lua.create_table()?;
                t.set("name", n)?;
                t.set("description", d)?;
                t.set("enabled", sys_enabled(&reg, n))?;
                out.set(i + 1, t)?;
            }
            Ok(out)
        })?,
    )?;
    api.set("system_tools", st)?;
    Ok(())
}

fn status_str(s: crate::harness::front::RunStatus) -> &'static str {
    use crate::harness::front::RunStatus::*;
    match s {
        Idle => "idle",
        Busy => "busy",
        Stopped => "stopped",
    }
}
