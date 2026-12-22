//! `h.api.model`: provider-agnostic, streaming model requests.
//!
//! `h.api.model.request{ model = "provider/model", system = "...",
//!   messages = {...}, tools = true | {"name", ...} | false, run = run }`
//! returns `{ text, tool_calls = {{id, name, arguments}}, usage, interrupted?, error? }`.
//! With a run it appends `model.request` and then exactly one of
//! `model.response`, `model.interrupted` or `model.error`, and streams
//! deltas to the frontend. Cancellation (run:cancel()) interrupts the
//! stream; the partial text is persisted as `model.interrupted`.

use crate::config::ProviderConfig;
use crate::harness::api::hook::{HookPoint, Outcome, transform};
use crate::harness::api::run::{append, messages_from_lua, messages_to_lua, resolve_run};
use crate::harness::events::{EventBody, ToolCallRec, Usage};
use crate::harness::front::{FrontEvent, RunStatus};
use crate::harness::host::{Host, RunRt, cancellable, current_task};
use crate::harness::vm::{HarnessConfig, ctx, opt, rt_err, to_json, to_lua};
use crate::provider::{ChatRequest, ServerTool, StreamEvent, ToolSpec, build_provider_with_auth};
use mlua::{Lua, Table, Value as LV};
use serde_json::{Value, json};
use std::rc::Rc;

/// Resolve "provider/model", "provider", "model" or nil against the config.
/// Tokens when nothing better is known.
pub const FALLBACK_CONTEXT: u64 = 32_768;

/// A model's context window: the provider config (`context_windows[model]`,
/// then `context_window`), then a small built-in table, then a fallback.
pub fn context_window(p: &ProviderConfig, model: &str) -> (u64, &'static str) {
    if let Some(n) = p.context_windows.get(model) {
        return (*n, "config");
    }
    if let Some(n) = p.context_window {
        return (n, "config");
    }
    let m = model.to_ascii_lowercase();
    const KNOWN: &[(&str, u64)] = &[
        ("claude", 200_000),
        ("gemini-1.5-pro", 2_000_000),
        ("gemini", 1_000_000),
        ("gpt-4.1", 1_000_000),
        ("gpt-5", 400_000),
        ("gpt-4o", 128_000),
        ("gpt-4-turbo", 128_000),
        ("o1", 200_000),
        ("o3", 200_000),
        ("o4", 200_000),
        ("grok-4", 256_000),
        ("grok", 131_072),
        ("deepseek", 128_000),
        ("mistral-large", 128_000),
        ("llama-3", 128_000),
        ("qwen", 32_768),
    ];
    for (k, n) in KNOWN {
        if m.contains(k) {
            return (*n, "builtin");
        }
    }
    (FALLBACK_CONTEXT, "fallback")
}

pub fn resolve(
    cfg: &HarnessConfig,
    spec: Option<&str>,
) -> Result<(String, ProviderConfig, String), String> {
    let spec = spec
        .map(str::to_string)
        .or_else(|| cfg.default_model.clone())
        .or_else(|| cfg.providers.keys().next().cloned())
        .ok_or("no providers configured (h.api.config.set{ providers = ... })")?;
    let (pname, model) = match spec.split_once('/') {
        Some((p, m)) if cfg.providers.contains_key(p) => (p.to_string(), Some(m.to_string())),
        _ if cfg.providers.contains_key(&spec) => (spec.clone(), None),
        _ => {
            // A bare model name: find the provider that lists it.
            let p = cfg
                .providers
                .iter()
                .find(|(_, p)| p.all_models().contains(&spec))
                .map(|(n, _)| n.clone())
                .ok_or_else(|| format!("unknown model or provider '{spec}'"))?;
            (p, Some(spec.clone()))
        }
    };
    let p = cfg
        .providers
        .get(&pname)
        .cloned()
        .ok_or("provider vanished")?;
    let model = model
        .filter(|m| !m.is_empty())
        .or_else(|| p.default_model())
        .ok_or_else(|| format!("provider '{pname}' has no default model; use '{pname}/<model>'"))?;
    Ok((pname, p, model))
}

fn opt_run(host: &Rc<Host>, o: &Table) -> mlua::Result<Option<Rc<RunRt>>> {
    match opt::<LV>(o, "run")? {
        Some(LV::Boolean(false)) => Ok(None),
        Some(LV::Nil) | None => Ok(current_task()
            .and_then(|t| t.run.clone())
            .and_then(|id| host.open_run(&id).ok())),
        Some(v) => Ok(Some(resolve_run(host, &v)?)),
    }
}

fn plain_result(lua: &Lua, error: &str, flag: &str) -> mlua::Result<Table> {
    let r = lua.create_table()?;
    r.set("text", "")?;
    r.set("tool_calls", lua.create_table()?)?;
    r.set("error", error)?;
    r.set(flag, true)?;
    Ok(r)
}

/// `{text, tool_calls}` of a response table as JSON (tool calls as records).
fn response_parts(t: &Table) -> mlua::Result<(String, Vec<ToolCallRec>)> {
    let text: String = opt(t, "text")?.unwrap_or_default();
    let mut calls = vec![];
    if let Some(ct) = opt::<Table>(t, "tool_calls")? {
        for c in ct.sequence_values::<Table>() {
            let c = c?;
            let args = match opt::<LV>(&c, "arguments")? {
                Some(LV::String(s)) => {
                    serde_json::from_str(&s.to_string_lossy()).unwrap_or_else(|_| json!({}))
                }
                Some(v) => to_json(&v)?,
                None => json!({}),
            };
            calls.push(ToolCallRec {
                id: opt(&c, "id")?.unwrap_or_default(),
                name: opt(&c, "name")?.unwrap_or_default(),
                args: if args.is_null() { json!({}) } else { args },
                signature: opt(&c, "signature")?,
            });
        }
    }
    Ok((text, calls))
}

/// Append the batched streamed text as one `model.delta` event (spec §6).
fn flush_deltas(host: &Host, run: Option<&Rc<RunRt>>, buf: &std::sync::Mutex<String>) {
    let Some(r) = run else { return };
    let text = match buf.lock() {
        Ok(mut b) => std::mem::take(&mut *b),
        Err(_) => return,
    };
    if !text.is_empty() {
        let _ = host.append(r, EventBody::ModelDelta { text });
    }
}

/// One hosted server-side tool update from the stream (display only).
#[derive(Debug, Clone)]
struct ServerToolUpdate {
    tool: ServerTool,
    done: bool,
}

type ServerQueue = std::sync::Arc<std::sync::Mutex<Vec<ServerToolUpdate>>>;

/// Record queued hosted server tool updates as display-only
/// `server_tool.call` events (after the `server_tool_call` hook), and
/// remember the latest state of each call.
async fn drain_server_tools(
    lua: &Lua,
    host: &Rc<Host>,
    run: Option<&Rc<RunRt>>,
    queue: &ServerQueue,
    latest: &mut Vec<(ServerTool, bool)>,
) -> mlua::Result<()> {
    let items: Vec<ServerToolUpdate> = match queue.lock() {
        Ok(mut q) => std::mem::take(&mut *q),
        Err(_) => vec![],
    };
    for it in items {
        let phase = if it.done {
            "done"
        } else if latest.iter().any(|(t, _)| t.id == it.tool.id) {
            "update"
        } else {
            "start"
        };
        match latest.iter_mut().find(|(t, _)| t.id == it.tool.id) {
            Some(slot) => *slot = (it.tool.clone(), it.done),
            None => latest.push((it.tool.clone(), it.done)),
        }
        record_server_tool(lua, host, run, &it.tool, phase).await?;
    }
    Ok(())
}

async fn record_server_tool(
    lua: &Lua,
    host: &Rc<Host>,
    run: Option<&Rc<RunRt>>,
    tool: &ServerTool,
    phase: &str,
) -> mlua::Result<()> {
    let mut display: Option<String> = None;
    let mut hidden = false;
    if crate::harness::api::hook::has(&ctx(lua)?.1, "server_tool_call") {
        let t = lua.create_table()?;
        t.set("id", tool.id.clone())?;
        t.set("name", tool.name.clone())?;
        t.set("kind", tool.kind.clone())?;
        t.set("summary", tool.summary.clone())?;
        t.set("status", tool.status.clone())?;
        t.set("phase", phase)?;
        if let Some(r) = run {
            t.set("run", r.id.clone())?;
        }
        let res = transform(
            lua,
            HookPoint {
                event: "server_tool_call",
                allow_cancel: false,
                run,
                ident: &["id", "name", "phase"],
                full: &["display"],
            },
            LV::Table(t),
            LV::Nil,
        )
        .await?;
        if let Outcome::Keep(LV::Table(t)) = res {
            display = t
                .get::<Option<String>>("display")
                .ok()
                .flatten()
                .filter(|d| !d.is_empty());
            hidden = t
                .get::<Option<bool>>("hidden")
                .ok()
                .flatten()
                .unwrap_or(false);
        } else if let Outcome::Keep(LV::String(s)) = res {
            let s = s.to_string_lossy();
            if !s.is_empty() {
                display = Some(s);
            }
        }
    }
    if let Some(r) = run {
        append(
            host,
            r,
            EventBody::ServerToolCall {
                id: tool.id.clone(),
                name: tool.name.clone(),
                kind: tool.kind.clone(),
                summary: tool.summary.clone(),
                status: tool.status.clone(),
                phase: phase.to_string(),
                display,
                hidden,
            },
        )?;
    }
    Ok(())
}

async fn request(lua: Lua, o: Table) -> mlua::Result<Table> {
    let (host, reg) = ctx(&lua)?;
    let run0 = opt_run(&host, &o)?;
    // Graceful stop (spec §7.7): no new model turn starts.
    if run0.as_ref().is_some_and(|r| r.stop.get()) {
        return plain_result(&lua, "run stopped", "stopped");
    }
    // pre_model_request hooks may rewrite or cancel the whole request.
    let o = match transform(
        &lua,
        HookPoint {
            event: "pre_model_request",
            allow_cancel: true,
            run: run0.as_ref(),
            ident: &[],
            full: &["system", "model"],
        },
        LV::Table(o.clone()),
        LV::Nil,
    )
    .await?
    {
        Outcome::Keep(LV::Table(t)) => t,
        Outcome::Keep(_) => o,
        Outcome::Cancel(reason) => return plain_result(&lua, &reason, "cancelled"),
    };
    let run = opt_run(&host, &o)?;
    let spec: Option<String> = opt(&o, "model")?;
    let spec = spec.or_else(|| {
        run.as_ref().and_then(|r| {
            r.meta
                .borrow()
                .fields
                .get("model")
                .and_then(|v| v.as_str())
                .map(str::to_string)
        })
    });
    let cfg = reg.config.borrow().clone();
    let (pname, pcfg, model) = resolve(&cfg, spec.as_deref()).map_err(rt_err)?;
    let mut pcfg = pcfg;
    if let Some(mt) = opt::<u32>(&o, "max_tokens")? {
        pcfg.max_tokens = Some(mt);
    }
    if let Some(t) = opt::<f32>(&o, "temperature")? {
        pcfg.temperature = Some(t);
    }
    // Keys: the environment first, then `<config dir>/secrets.toml`.
    let provider = build_provider_with_auth(
        &pname,
        &pcfg,
        host.client.clone(),
        &|k| crate::harness::api::util::lookup_secret(&host, k),
        Some(&host.auth),
    );
    let messages = match opt::<Table>(&o, "messages")? {
        Some(t) => {
            let mut m = messages_from_lua(&t)?;
            // Attachments the config did not format itself.
            crate::provider::fold_attachments(&mut m);
            m
        }
        None => vec![],
    };
    let tools: Vec<ToolSpec> =
        crate::harness::api::tool::specs_for(&lua, &host, &reg, opt::<LV>(&o, "tools")?)?;
    let req = ChatRequest {
        model: model.clone(),
        system: opt(&o, "system")?,
        messages,
        tools,
    };
    if let Some(r) = &run {
        append(
            &host,
            r,
            EventBody::ModelRequest {
                provider: pname.clone(),
                model: model.clone(),
                messages: req.messages.len(),
                tools: req.tools.iter().map(|t| t.name.clone()).collect(),
            },
        )?;
        let full = format!("{pname}/{model}");
        {
            let mut m = r.meta.borrow_mut();
            if m.model.as_deref() != Some(full.as_str()) {
                m.model = Some(full);
                let _ = host.runs_store.save_meta(&m);
            }
        }
        host.set_status(r, RunStatus::Busy, &format!("waiting for {pname}"));
    }
    let front = host.front.clone();
    let run_id = run.as_ref().map(|r| r.id.clone());
    let mut text = String::new();
    let mut calls = Vec::new();
    let (mut u_in, mut u_out) = (None, None);
    let cancel = current_task().map(|t| t.cancel.clone());
    // model.delta batching: the stream callback fills `dbuf` (it must be
    // Send); this task appends a batch every `delta_ms`, or sooner once it
    // holds `delta_chars` characters.
    let record = cfg.record.deltas && run.is_some();
    let dbuf = std::sync::Arc::new(std::sync::Mutex::new(String::new()));
    let dfull = std::sync::Arc::new(tokio::sync::Notify::new());
    let dchars = cfg.record.delta_chars.max(1);
    // Hosted server-side tool updates, drained by the pump below.
    let squeue: ServerQueue = Default::default();
    let snotify = std::sync::Arc::new(tokio::sync::Notify::new());
    let mut server_latest: Vec<(ServerTool, bool)> = Vec::new();
    let mut server_err: Option<mlua::Error> = None;
    let res = {
        let (b2, n2) = (dbuf.clone(), dfull.clone());
        let (q2, sn2) = (squeue.clone(), snotify.clone());
        let push_server = move |tool: ServerTool, done: bool| {
            if let Ok(mut q) = q2.lock() {
                q.push(ServerToolUpdate { tool, done });
            }
            sn2.notify_one();
        };
        let mut on = |e: StreamEvent| match e {
            StreamEvent::Text(t) => {
                if let Some(id) = &run_id {
                    let _ = front.send(FrontEvent::Delta {
                        run: id.clone(),
                        text: t.clone(),
                    });
                }
                if record {
                    if let Ok(mut b) = b2.lock() {
                        b.push_str(&t);
                        if b.len() >= dchars {
                            n2.notify_one();
                        }
                    }
                }
                text.push_str(&t);
            }
            StreamEvent::ToolCall(c) => calls.push(c),
            StreamEvent::ServerToolStart(t) => push_server(t, false),
            StreamEvent::ServerToolDone(t) => push_server(t, true),
            StreamEvent::Usage { input, output } => {
                u_in = input.or(u_in);
                u_out = output.or(u_out);
            }
        };
        let stream = provider.stream(&req, &mut on);
        let every = std::time::Duration::from_millis(if record {
            cfg.record.delta_ms.max(10)
        } else {
            50
        });
        // Server tool events are recorded between stream polls, so they show
        // up live; a hook error is kept and raised after the stream.
        let pumped = async {
            let mut stream = std::pin::pin!(stream);
            let mut tick = tokio::time::interval(every);
            tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
            tick.tick().await;
            loop {
                tokio::select! {
                    r = &mut stream => return r,
                    _ = tick.tick() => {
                        if record {
                            flush_deltas(&host, run.as_ref(), &dbuf);
                        }
                        if let Err(e) = drain_server_tools(&lua, &host, run.as_ref(), &squeue, &mut server_latest).await {
                            server_err.get_or_insert(e);
                        }
                    }
                    _ = dfull.notified(), if record => flush_deltas(&host, run.as_ref(), &dbuf),
                    _ = snotify.notified() => {
                        if let Err(e) = drain_server_tools(&lua, &host, run.as_ref(), &squeue, &mut server_latest).await {
                            server_err.get_or_insert(e);
                        }
                    }
                }
            }
        };
        match &cancel {
            Some(c) => cancellable(c, pumped).await,
            None => Some(pumped.await),
        }
    };
    if record {
        flush_deltas(&host, run.as_ref(), &dbuf);
    }
    drain_server_tools(&lua, &host, run.as_ref(), &squeue, &mut server_latest).await?;
    // Calls that never finished (cancelled or failed stream) are closed as
    // interrupted so the transcript does not keep showing them as running.
    let unfinished = !matches!(res, Some(Ok(())));
    if unfinished {
        for (tool, done) in server_latest.iter_mut() {
            if !*done {
                *done = true;
                let mut t = tool.clone();
                t.status = "interrupted".into();
                record_server_tool(&lua, &host, run.as_ref(), &t, "done").await?;
                *tool = t;
            }
        }
    }
    if let Some(e) = server_err {
        return Err(e);
    }
    let out = lua.create_table()?;
    out.set("provider", pname.clone())?;
    out.set("model", model.clone())?;
    let usage = Usage {
        input: u_in.unwrap_or(0),
        output: u_out.unwrap_or(0),
    };
    let ut = lua.create_table()?;
    ut.set("input", usage.input)?;
    ut.set("output", usage.output)?;
    out.set("usage", ut)?;
    out.set("text", text.clone())?;
    let calls_t = lua.create_table()?;
    out.set("tool_calls", calls_t.clone())?;
    let st = lua.create_table()?;
    for (i, (t, _)) in server_latest.iter().enumerate() {
        let e = lua.create_table()?;
        e.set("id", t.id.clone())?;
        e.set("name", t.name.clone())?;
        e.set("kind", t.kind.clone())?;
        e.set("summary", t.summary.clone())?;
        e.set("status", t.status.clone())?;
        st.set(i + 1, e)?;
    }
    out.set("server_tool_calls", st)?;
    let mut recs = Vec::new();
    match res {
        None => {
            out.set("interrupted", true)?;
            let mut target_seq = 0;
            if let Some(r) = &run {
                target_seq = append(
                    &host,
                    r,
                    EventBody::ModelInterrupted {
                        provider: pname.clone(),
                        model: model.clone(),
                        partial: text.clone(),
                        reason: "cancelled".into(),
                    },
                )?
                .seq;
            }
            let info = lua.create_table()?;
            info.set("kind", "model")?;
            info.set("run", run.as_ref().map(|r| r.id.clone()))?;
            info.set("partial", text.clone())?;
            info.set("outcome", "interrupted")?;
            info.set(
                "content",
                crate::harness::api::run::model_interrupted_content(&text),
            )?;
            info.set("target_seq", target_seq)?;
            crate::harness::api::run::interrupt_hook(&lua, run.as_ref(), info).await?;
            return Ok(out);
        }
        Some(Err(e)) => {
            let msg = format!("{e:#}");
            out.set("error", msg.clone())?;
            if let Some(r) = &run {
                append(
                    &host,
                    r,
                    EventBody::ModelError {
                        provider: pname.clone(),
                        model: model.clone(),
                        error: msg.clone(),
                    },
                )?;
            }
            host.report_error(
                &reg,
                None,
                &format!("model:{pname}/{model}"),
                &msg,
                false,
                crate::harness::front::Level::Debug,
            );
            return Ok(out);
        }
        Some(Ok(())) => {
            for (i, c) in calls.iter().enumerate() {
                let args: Value = serde_json::from_str(&c.arguments).unwrap_or_else(|_| json!({}));
                let ct = lua.create_table()?;
                ct.set("id", c.id.clone())?;
                ct.set("name", c.name.clone())?;
                ct.set("arguments", to_lua(&lua, &args)?)?;
                if let Some(s) = &c.signature {
                    ct.set("signature", s.clone())?;
                }
                calls_t.set(i + 1, ct)?;
                recs.push(ToolCallRec {
                    id: c.id.clone(),
                    name: c.name.clone(),
                    args,
                    signature: c.signature.clone(),
                });
            }
        }
    }
    if let Some(r) = &run {
        if r.status.get() == RunStatus::Busy {
            host.set_status(r, RunStatus::Busy, "");
        }
    }
    // post_model_response hooks may rewrite the response; the rewritten
    // response is what the file records (with `original`) and replays.
    let fin = match transform(
        &lua,
        HookPoint {
            event: "post_model_response",
            allow_cancel: false,
            run: run.as_ref(),
            ident: &[],
            full: &["text", "tool_calls"],
        },
        LV::Table(out.clone()),
        LV::Table(o),
    )
    .await
    {
        Ok(Outcome::Keep(LV::Table(t))) => Ok(t),
        Ok(_) => Ok(out.clone()),
        Err(e) => Err(e),
    };
    let t = match &fin {
        Ok(t) => t.clone(),
        Err(_) => out.clone(),
    };
    let (ftext, fcalls) = response_parts(&t)?;
    let original = if ftext != text || fcalls != recs {
        Some(json!({"text": text, "tool_calls": serde_json::to_value(&recs).unwrap_or_default()}))
    } else {
        None
    };
    if let Some(r) = &run {
        append(
            &host,
            r,
            EventBody::ModelResponse {
                provider: pname.clone(),
                model: model.clone(),
                text: ftext,
                tool_calls: fcalls,
                usage,
                original,
            },
        )?;
    }
    fin
}

pub fn install(lua: &Lua, api: &Table) -> mlua::Result<()> {
    let t = lua.create_table()?;
    t.set(
        "request",
        lua.create_async_function(|lua: Lua, o: Table| async move { request(lua, o).await })?,
    )?;
    t.set(
        "list",
        lua.create_function(|lua, ()| {
            let (host, reg) = ctx(lua)?;
            let cfg = reg.config.borrow();
            let out = lua.create_table()?;
            for (i, (name, p)) in cfg.providers.iter().enumerate() {
                let e = lua.create_table()?;
                e.set("name", name.clone())?;
                e.set("kind", p.kind.label())?;
                e.set("base_url", p.base_url())?;
                e.set("models", p.all_models())?;
                e.set("default_model", p.default_model())?;
                e.set(
                    "has_key",
                    p.resolve_key(&|k| crate::harness::api::util::lookup_secret(&host, k))
                        .0
                        .is_some(),
                )?;
                out.set(i + 1, e)?;
            }
            Ok(out)
        })?,
    )?;
    t.set(
        "resolve",
        lua.create_function(|lua, spec: Option<String>| {
            let (_, reg) = ctx(lua)?;
            let (p, _, m) = resolve(&reg.config.borrow(), spec.as_deref()).map_err(rt_err)?;
            Ok(format!("{p}/{m}"))
        })?,
    )?;
    t.set(
        "default",
        lua.create_function(|lua, ()| {
            let (_, reg) = ctx(lua)?;
            Ok(resolve(&reg.config.borrow(), None)
                .ok()
                .map(|(p, _, m)| format!("{p}/{m}")))
        })?,
    )?;
    t.set(
        "context_window",
        lua.create_function(|lua, spec: Option<String>| {
            let (_, reg) = ctx(lua)?;
            let cfg = reg.config.borrow();
            let (pname, pcfg, model) = resolve(&cfg, spec.as_deref()).map_err(rt_err)?;
            let (limit, source) = context_window(&pcfg, &model);
            let t = lua.create_table()?;
            t.set("limit", limit)?;
            t.set("source", source)?;
            t.set("reserve", pcfg.max_tokens.map(u64::from).unwrap_or(4096))?;
            t.set("provider", pname)?;
            t.set("model", model)?;
            Ok(t)
        })?,
    )?;
    t.set(
        "messages_from_events",
        lua.create_function(|lua, (events, tools): (LV, Option<bool>)| {
            let evs: Vec<crate::harness::events::Event> = match to_json(&events)? {
                Value::Array(a) => a
                    .into_iter()
                    .filter_map(|v| crate::harness::events::Event::from_value(v).ok())
                    .collect(),
                _ => vec![],
            };
            messages_to_lua(
                lua,
                &crate::harness::api::run::events_to_messages(&evs, tools.unwrap_or(true)),
            )
        })?,
    )?;
    api.set("model", t)
}
