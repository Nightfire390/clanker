//! `h.api.tool`: the MCP Tool API (spec §7.4). Tools defined here are what
//! the model can call (when the config offers them) and what
//! `clanker mcp-serve` serves to external MCP clients.
//!
//! `input_schema` accepts (spec Q3) either a table DSL
//! `{ city = { type = "string", required = true, description = "..." }, days = "integer" }`
//! or a raw JSON Schema (a table with `type = "object"`, or a JSON string).

use crate::harness::api::hook::{HookPoint, Outcome, transform};
use crate::harness::api::run::{append, resolve_run};
use crate::harness::events::EventBody;
use crate::harness::front::RunStatus;
use crate::harness::host::{Host, RunRt, current_task};
use crate::harness::mcp::McpConn;
use crate::harness::vm::{Registry, ToolDef, ToolHandler, ctx, opt, rt_err, to_json, to_lua};
use crate::provider::ToolSpec;
use mlua::{Function, Lua, Table, Value as LV};
use serde_json::{Map, Value, json};
use std::rc::Rc;
use std::time::Duration;

pub const SYSTEM_PREFIX: &str = "harness_";

pub fn valid_tool_name(n: &str) -> bool {
    !n.is_empty()
        && n.len() <= 64
        && n.chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
}

/// Compile the schema DSL / raw JSON Schema into a JSON Schema object.
pub fn compile_schema(v: Value) -> Result<Value, String> {
    let v = match v {
        Value::Null => return Ok(json!({"type": "object", "properties": {}})),
        Value::String(s) => {
            serde_json::from_str::<Value>(&s).map_err(|e| format!("input_schema JSON: {e}"))?
        }
        other => other,
    };
    if v.get("type").is_some_and(Value::is_string) {
        if v["type"] != "object" {
            return Err("input_schema must describe an object (type = \"object\")".into());
        }
        let mut v = v;
        if v.get("properties").is_none() {
            v["properties"] = json!({});
        }
        return Ok(v);
    }
    let Value::Object(m) = v else {
        return Err("input_schema must be a table".into());
    };
    let mut props = Map::new();
    let mut required = Vec::new();
    for (name, spec) in m {
        let mut spec = match spec {
            Value::String(ty) => json!({ "type": ty }),
            Value::Object(o) => Value::Object(o),
            _ => {
                return Err(format!(
                    "input_schema: parameter '{name}' must be a table or a type name"
                ));
            }
        };
        let o = spec.as_object_mut().expect("object");
        if o.remove("required") == Some(Value::Bool(true)) {
            required.push(name.clone());
        }
        // DSL: no type means string; `type = "any"` means unconstrained.
        o.entry("type").or_insert_with(|| json!("string"));
        if o.get("type") == Some(&json!("any")) {
            o.remove("type");
        }
        props.insert(name, spec);
    }
    required.sort();
    Ok(json!({"type": "object", "properties": props, "required": required}))
}

/// Light argument validation: object, required keys, top-level JSON types.
pub fn check_args(schema: &Value, args: &Value) -> Result<(), String> {
    let Some(obj) = args.as_object() else {
        return Err("arguments must be a JSON object".into());
    };
    for r in schema["required"].as_array().into_iter().flatten() {
        if let Some(k) = r.as_str() {
            if obj.get(k).is_none_or(Value::is_null) {
                return Err(format!("missing required argument '{k}'"));
            }
        }
    }
    if let Some(props) = schema["properties"].as_object() {
        for (k, v) in obj {
            let Some(ty) = props.get(k).and_then(|p| p["type"].as_str()) else {
                continue;
            };
            let ok = match ty {
                "string" => v.is_string(),
                "integer" => {
                    v.is_i64() || v.is_u64() || v.as_f64().is_some_and(|f| f.fract() == 0.0)
                }
                "number" => v.is_number(),
                "boolean" => v.is_boolean(),
                "array" => v.is_array(),
                "object" => v.is_object(),
                _ => true,
            };
            if !ok && !v.is_null() {
                return Err(format!("argument '{k}' must be of type {ty}"));
            }
        }
    }
    Ok(())
}

pub fn remove_mcp_tools(reg: &Registry, server: &str) {
    reg.tools
        .borrow_mut()
        .retain(|_, t| !matches!(&t.handler, ToolHandler::Mcp { server: s, .. } if s == server));
}

fn clean(s: &str) -> String {
    s.chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '_' || c == '-' {
                c
            } else {
                '_'
            }
        })
        .collect()
}

/// Register an attached server's tools in this VM's registry.
pub fn expose_mcp(
    _lua: &Lua,
    reg: &Registry,
    c: &McpConn,
    expose: &LV,
    prefix: Option<String>,
) -> mlua::Result<()> {
    let names: Option<Vec<String>> = match expose {
        LV::Boolean(true) => None,
        LV::Boolean(false) | LV::Nil => return Ok(()),
        LV::Table(t) => Some(t.sequence_values::<String>().collect::<mlua::Result<_>>()?),
        other => {
            return Err(rt_err(format!(
                "mcp.attach: 'expose' must be true or a list, got {}",
                other.type_name()
            )));
        }
    };
    let prefix = prefix.unwrap_or_else(|| c.name.clone());
    remove_mcp_tools(reg, &c.name);
    let tools = c.tools.borrow();
    if let Some(ns) = &names {
        for n in ns {
            if !tools.iter().any(|t| &t.name == n) {
                return Err(rt_err(format!(
                    "mcp.attach: server '{}' has no tool '{n}'",
                    c.name
                )));
            }
        }
    }
    for t in tools.iter() {
        if names.as_ref().is_some_and(|ns| !ns.contains(&t.name)) {
            continue;
        }
        let mut name = if prefix.is_empty() {
            clean(&t.name)
        } else {
            format!("{}_{}", clean(&prefix), clean(&t.name))
        };
        name.truncate(64);
        if name.starts_with(SYSTEM_PREFIX) {
            return Err(rt_err(format!(
                "mcp.attach: exposed name '{name}' uses the reserved harness_ prefix"
            )));
        }
        reg.tools.borrow_mut().insert(
            name.clone(),
            ToolDef {
                name,
                description: t.description.clone(),
                schema: t.schema.clone(),
                handler: ToolHandler::Mcp {
                    server: c.name.clone(),
                    tool: t.name.clone(),
                },
                model_visible: true,
                origin: format!("mcp:{}", c.name),
            },
        );
    }
    Ok(())
}

/// All tools in the registry plus the enabled system tools.
pub fn all_tools(reg: &Registry) -> Vec<ToolDef> {
    let mut v: Vec<ToolDef> = reg.tools.borrow().values().cloned().collect();
    v.extend(crate::harness::api::schedule::system_tool_defs(reg));
    v
}

pub fn find_tool(reg: &Registry, name: &str) -> Option<ToolDef> {
    if let Some(t) = reg.tools.borrow().get(name) {
        return Some(t.clone());
    }
    crate::harness::api::schedule::system_tool_defs(reg)
        .into_iter()
        .find(|t| t.name == name)
}

/// Tool specs offered to the model for `model.request{ tools = ... }`.
pub fn specs_for(
    _lua: &Lua,
    host: &Rc<Host>,
    reg: &Registry,
    sel: Option<LV>,
) -> mlua::Result<Vec<ToolSpec>> {
    let defs: Vec<ToolDef> = match sel {
        None | Some(LV::Nil) | Some(LV::Boolean(false)) => return Ok(vec![]),
        Some(LV::Boolean(true)) => {
            if !host.tools_enabled.get() {
                return Ok(vec![]);
            }
            all_tools(reg)
                .into_iter()
                .filter(|t| t.model_visible)
                .collect()
        }
        Some(LV::Table(t)) => {
            let mut v = Vec::new();
            for n in t.sequence_values::<String>() {
                let n = n?;
                v.push(
                    find_tool(reg, &n)
                        .ok_or_else(|| rt_err(format!("model.request: unknown tool '{n}'")))?,
                );
            }
            v
        }
        Some(other) => {
            return Err(rt_err(format!(
                "model.request: 'tools' must be true, false or a list, got {}",
                other.type_name()
            )));
        }
    };
    Ok(defs
        .into_iter()
        .map(|t| ToolSpec {
            name: t.name,
            description: t.description,
            parameters: t.schema,
        })
        .collect())
}

#[derive(Debug, Clone, PartialEq)]
pub struct ToolOutcome {
    pub content: String,
    pub is_error: bool,
    pub data: Option<Value>,
    pub cancelled: bool,
}

impl ToolOutcome {
    pub fn err(msg: impl Into<String>) -> Self {
        Self {
            content: msg.into(),
            is_error: true,
            data: None,
            cancelled: false,
        }
    }
    pub fn to_lua(&self, lua: &Lua) -> mlua::Result<Table> {
        let t = lua.create_table()?;
        t.set("content", self.content.clone())?;
        t.set("is_error", self.is_error)?;
        if let Some(d) = &self.data {
            t.set("data", to_lua(lua, d)?)?;
        }
        if self.cancelled {
            t.set("cancelled", true)?;
        }
        Ok(t)
    }
}

/// Map a handler's return value to a tool result.
fn map_return(v: LV) -> mlua::Result<ToolOutcome> {
    Ok(match v {
        LV::Nil => ToolOutcome {
            content: String::new(),
            is_error: false,
            data: None,
            cancelled: false,
        },
        LV::String(s) => ToolOutcome {
            content: s.to_string_lossy(),
            is_error: false,
            data: None,
            cancelled: false,
        },
        LV::Boolean(b) => ToolOutcome {
            content: b.to_string(),
            is_error: false,
            data: Some(json!(b)),
            cancelled: false,
        },
        LV::Integer(_) | LV::Number(_) | LV::Table(_) => {
            let j = to_json(&v)?;
            ToolOutcome {
                content: j.to_string(),
                is_error: false,
                data: Some(j),
                cancelled: false,
            }
        }
        other => ToolOutcome::err(format!("error: tool returned a {}", other.type_name())),
    })
}

pub struct CallOpts {
    pub run: Option<Rc<RunRt>>,
    pub call_id: String,
    pub source: String,
}

fn outcome_json(o: &ToolOutcome) -> Value {
    let mut v = json!({"content": o.content, "is_error": o.is_error});
    if let Some(d) = &o.data {
        v["data"] = d.clone();
    }
    v
}

/// Invoke a tool: hooks, handler, cancellation, events. Never raises for
/// tool-level failures (they become `is_error` results); raises only when a
/// `fatal` hook failed.
///
/// Events: `tool.call` is appended after `pre_tool_call` with the name and
/// arguments that actually run (`original` keeps what was proposed when a
/// hook changed them), then `tool.result` (with `original` when
/// `post_tool_call` rewrote it) or `tool.call.interrupted`.
///
/// Cancellation is cooperative: when the run is cancelled while a Lua
/// handler runs, the handler's pending harness call raises `cancelled`,
/// `h.api.cancel.requested()` turns true, and the handler gets a grace
/// period (`cancel.grace_ms`, default 2000) in which harness calls work
/// again, to clean up and return or `h.api.cancel.report{...}`. Only after
/// the grace period (or a second cancel) is it abandoned.
pub async fn invoke(lua: &Lua, name: &str, args: Value, o: CallOpts) -> mlua::Result<ToolOutcome> {
    let (host, reg) = ctx(lua)?;
    let args = if args.is_null() { json!({}) } else { args };
    let proposed = (name.to_string(), args.clone());
    let record_call = |n: &str, a: &Value| -> mlua::Result<()> {
        if let Some(r) = &o.run {
            let original = if n != proposed.0 || *a != proposed.1 {
                Some(json!({"name": proposed.0, "args": proposed.1}))
            } else {
                None
            };
            append(
                &host,
                r,
                EventBody::ToolCall {
                    call_id: o.call_id.clone(),
                    name: n.to_string(),
                    args: a.clone(),
                    source: o.source.clone(),
                    original,
                },
            )?;
        }
        Ok(())
    };
    let finish =
        |n: &str, out: ToolOutcome, original: Option<Value>| -> mlua::Result<ToolOutcome> {
            if let Some(r) = &o.run {
                append(
                    &host,
                    r,
                    EventBody::ToolResult {
                        call_id: o.call_id.clone(),
                        name: n.to_string(),
                        content: out.content.clone(),
                        is_error: out.is_error,
                        original,
                    },
                )?;
            }
            Ok(out)
        };
    // pre_tool_call: transform or cancel.
    let call_t = lua.create_table()?;
    call_t.set("name", name)?;
    call_t.set("args", to_lua(lua, &args)?)?;
    call_t.set("call_id", o.call_id.clone())?;
    call_t.set("source", o.source.clone())?;
    call_t.set("run", o.run.as_ref().map(|r| r.id.clone()))?;
    let pre = transform(
        lua,
        HookPoint {
            event: "pre_tool_call",
            allow_cancel: true,
            run: o.run.as_ref(),
            ident: &["call_id"],
            full: &["args", "name"],
        },
        LV::Table(call_t.clone()),
        LV::Nil,
    )
    .await;
    let (name, args) = match pre {
        Ok(Outcome::Keep(LV::Table(t))) => {
            let n: String = opt(&t, "name")?.unwrap_or_else(|| name.to_string());
            let a = to_json(&t.get::<LV>("args")?)?;
            (n, if a.is_null() { json!({}) } else { a })
        }
        Ok(Outcome::Keep(_)) => proposed.clone(),
        Ok(Outcome::Cancel(reason)) => {
            record_call(&proposed.0, &proposed.1)?;
            return finish(
                &proposed.0,
                ToolOutcome::err(format!("cancelled by hook: {reason}")),
                None,
            );
        }
        Err(e) => {
            // A fatal hook failed: the run is aborted.
            record_call(&proposed.0, &proposed.1)?;
            finish(
                &proposed.0,
                ToolOutcome::err(format!("error: {}", crate::harness::vm::friendly(&e))),
                None,
            )?;
            return Err(e);
        }
    };
    record_call(&name, &args)?;
    let Some(def) = find_tool(&reg, &name) else {
        return finish(
            &name,
            ToolOutcome::err(format!("error: unknown tool '{name}'")),
            None,
        );
    };
    if let Err(e) = check_args(&def.schema, &args) {
        return finish(&name, ToolOutcome::err(format!("error: {e}")), None);
    }
    let task = current_task();
    let cancel = task.as_ref().map(|t| t.cancel.clone());
    if cancel.as_ref().is_some_and(|c| c.is_set()) {
        if let Some(r) = &o.run {
            append(
                &host,
                r,
                EventBody::ToolCallInterrupted {
                    call_id: o.call_id.clone(),
                    name: name.clone(),
                    outcome: "not_started".into(),
                    args: args.clone(),
                    result: None,
                },
            )?;
        }
        return Ok(ToolOutcome {
            content: crate::harness::api::run::tool_interrupted_content("not_started", None),
            is_error: true,
            data: None,
            cancelled: true,
        });
    }
    if let Some(r) = &o.run {
        if r.status.get() != RunStatus::Stopped {
            host.set_status(r, RunStatus::Busy, &format!("running {name}"));
        }
    }
    let ctx_t = lua.create_table()?;
    ctx_t.set("run", o.run.as_ref().map(|r| r.id.clone()))?;
    ctx_t.set("call_id", o.call_id.clone())?;
    ctx_t.set("source", o.source.clone())?;
    let args_lua = to_lua(lua, &args)?;
    let is_lua = matches!(def.handler, ToolHandler::Lua(_));
    let exec = async {
        match &def.handler {
            ToolHandler::Lua(f) => {
                match f.call_async::<LV>((args_lua.clone(), ctx_t.clone())).await {
                    Ok(v) => map_return(v),
                    Err(e) => Ok(ToolOutcome::err(format!(
                        "error: {}",
                        crate::harness::vm::friendly(&e)
                    ))),
                }
            }
            ToolHandler::Mcp { server, tool } => {
                let Some(c) = host.mcp.get(server) else {
                    return Ok(ToolOutcome::err(format!(
                        "error: MCP server '{server}' is not attached"
                    )));
                };
                // On cancel the call sends `notifications/cancelled`.
                match c.call(tool, args.clone(), cancel.as_deref()).await {
                    Ok(r) => Ok(ToolOutcome {
                        data: r.raw.get("structuredContent").cloned(),
                        content: r.text,
                        is_error: r.is_error,
                        cancelled: false,
                    }),
                    Err(e) => Ok(ToolOutcome::err(format!("error: {e:#}"))),
                }
            }
            ToolHandler::System(which) => {
                crate::harness::api::schedule::run_system_tool(lua, which, &args, o.run.as_ref())
                    .await
            }
        }
    };
    let slot = Rc::new(std::cell::RefCell::new(None));
    if let Some(t) = &task {
        t.reports.borrow_mut().push(slot.clone());
    }
    let grace = Duration::from_millis(reg.config.borrow().cancel.grace_ms);
    let mut interrupted = false;
    let res: Option<mlua::Result<ToolOutcome>> = match &cancel {
        Some(c) => {
            let mut exec = std::pin::pin!(exec);
            let since = c.mark();
            let first = tokio::select! {
                biased;
                _ = c.cancelled_since(since) => None,
                r = &mut exec => Some(r),
            };
            match first {
                Some(r) => Some(r),
                None => {
                    interrupted = true;
                    let _g = c.grace();
                    let again = c.mark();
                    tokio::select! {
                        biased;
                        r = &mut exec => Some(r),
                        _ = tokio::time::sleep(if is_lua { grace } else { grace.min(Duration::from_millis(500)) }) => None,
                        _ = c.cancelled_since(again) => None,
                    }
                }
            }
        }
        None => Some(exec.await),
    };
    if let Some(t) = &task {
        t.reports.borrow_mut().pop();
    }
    let reported = slot.borrow_mut().take();
    if interrupted {
        // Never compensate (spec Q9): record what is known and let
        // on_interrupt decide what the next turn sees.
        let returned = match &res {
            Some(Ok(out)) => Some(outcome_json(out)),
            Some(Err(e)) => Some(
                json!({"content": format!("error: {}", crate::harness::vm::friendly(e)), "is_error": true}),
            ),
            None => None,
        };
        let outcome = reported
            .as_ref()
            .and_then(|r| r.get("outcome"))
            .and_then(Value::as_str)
            .unwrap_or("unknown")
            .to_string();
        let result = match (returned, reported) {
            (Some(r), Some(Value::Object(rep))) => {
                let mut r = r;
                r["reported"] = Value::Object(rep);
                Some(r)
            }
            (Some(r), _) => Some(r),
            (None, Some(rep)) => Some(rep),
            (None, None) => None,
        };
        let content = crate::harness::api::run::tool_interrupted_content(&outcome, result.as_ref());
        let mut target_seq = 0;
        if let Some(r) = &o.run {
            target_seq = append(
                &host,
                r,
                EventBody::ToolCallInterrupted {
                    call_id: o.call_id.clone(),
                    name: name.clone(),
                    outcome: outcome.clone(),
                    args: args.clone(),
                    result: result.clone(),
                },
            )?
            .seq;
        }
        let info = lua.create_table()?;
        info.set("kind", "tool")?;
        info.set("tool", name.clone())?;
        info.set("call_id", o.call_id.clone())?;
        info.set("args", to_lua(lua, &args)?)?;
        info.set("run", o.run.as_ref().map(|r| r.id.clone()))?;
        info.set("outcome", outcome)?;
        if let Some(r) = &result {
            info.set("result", to_lua(lua, r)?)?;
        }
        info.set("content", content.clone())?;
        info.set("target_seq", target_seq)?;
        let content = crate::harness::api::run::interrupt_hook(lua, o.run.as_ref(), info)
            .await?
            .unwrap_or_default();
        return Ok(ToolOutcome {
            content,
            is_error: true,
            data: None,
            cancelled: true,
        });
    }
    let out = match res {
        Some(r) => r?,
        None => ToolOutcome::err("error: cancelled"),
    };
    if out.is_error && is_lua {
        host.report_error(
            &reg,
            o.run.as_deref(),
            &format!("tool:{name}"),
            &out.content,
            false,
            crate::harness::front::Level::Debug,
        );
    }
    // post_tool_call: rewrite the result.
    let before = outcome_json(&out);
    let res_t = out.to_lua(lua)?;
    let post = transform(
        lua,
        HookPoint {
            event: "post_tool_call",
            allow_cancel: false,
            run: o.run.as_ref(),
            ident: &[],
            full: &["content", "is_error"],
        },
        LV::Table(res_t),
        LV::Table(call_t),
    )
    .await;
    let out = match post {
        Ok(Outcome::Keep(LV::String(s))) => ToolOutcome {
            content: s.to_string_lossy(),
            ..out
        },
        Ok(Outcome::Keep(LV::Table(t))) => ToolOutcome {
            content: opt::<String>(&t, "content")?.unwrap_or(out.content.clone()),
            is_error: opt::<bool>(&t, "is_error")?.unwrap_or(out.is_error),
            data: match opt::<LV>(&t, "data")? {
                Some(v) => Some(to_json(&v)?),
                None => out.data.clone(),
            },
            cancelled: out.cancelled,
        },
        Ok(_) => out,
        Err(e) => {
            finish(
                &name,
                ToolOutcome::err(format!("error: {}", crate::harness::vm::friendly(&e))),
                None,
            )?;
            return Err(e);
        }
    };
    let after = json!({"content": out.content, "is_error": out.is_error});
    let original =
        if after["content"] != before["content"] || after["is_error"] != before["is_error"] {
            Some(json!({"content": before["content"], "is_error": before["is_error"]}))
        } else {
            None
        };
    finish(&name, out, original)
}

fn tool_info(lua: &Lua, t: &ToolDef) -> mlua::Result<Table> {
    let e = lua.create_table()?;
    e.set("name", t.name.clone())?;
    e.set("description", t.description.clone())?;
    e.set("input_schema", to_lua(lua, &t.schema)?)?;
    e.set("kind", t.kind())?;
    e.set("origin", t.origin.clone())?;
    e.set("model_visible", t.model_visible)?;
    Ok(e)
}

pub fn install(lua: &Lua, api: &Table) -> mlua::Result<()> {
    let t = lua.create_table()?;
    t.set(
        "define",
        lua.create_function(|lua, spec: Table| {
            let (_, reg) = ctx(lua)?;
            let name: String = spec.get("name")?;
            if !valid_tool_name(&name) {
                return Err(rt_err(format!(
                    "tool.define: invalid name '{name}' (1-64 letters, digits, _ or -)"
                )));
            }
            if name.starts_with(SYSTEM_PREFIX) {
                return Err(rt_err(format!(
                    "tool.define: '{name}': the harness_ prefix is reserved for system tools"
                )));
            }
            let description: String = opt(&spec, "description")?.unwrap_or_default();
            let handler: Function = match (
                opt::<Function>(&spec, "handler")?,
                opt::<Function>(&spec, "run")?,
            ) {
                (Some(f), _) | (None, Some(f)) => f,
                _ => {
                    return Err(rt_err(format!(
                        "tool.define: '{name}' needs a handler function"
                    )));
                }
            };
            let raw = match (
                opt::<LV>(&spec, "input_schema")?,
                opt::<LV>(&spec, "parameters")?,
            ) {
                (Some(v), _) | (None, Some(v)) => to_json(&v)?,
                _ => Value::Null,
            };
            let schema =
                compile_schema(raw).map_err(|e| rt_err(format!("tool.define '{name}': {e}")))?;
            let model_visible: bool = opt(&spec, "model_visible")?.unwrap_or(true);
            reg.tools.borrow_mut().insert(
                name.clone(),
                ToolDef {
                    name,
                    description,
                    schema,
                    handler: ToolHandler::Lua(handler),
                    model_visible,
                    origin: "domain".into(),
                },
            );
            Ok(())
        })?,
    )?;
    t.set(
        "remove",
        lua.create_function(|lua, name: String| {
            let (_, reg) = ctx(lua)?;
            Ok(reg.tools.borrow_mut().remove(&name).is_some())
        })?,
    )?;
    t.set(
        "get",
        lua.create_function(|lua, name: String| {
            let (_, reg) = ctx(lua)?;
            match find_tool(&reg, &name) {
                Some(t) => Ok(Some(tool_info(lua, &t)?)),
                None => Ok(None),
            }
        })?,
    )?;
    t.set(
        "list",
        lua.create_function(|lua, o: Option<Table>| {
            let (_, reg) = ctx(lua)?;
            let visible_only = match &o {
                Some(o) => opt::<bool>(o, "model_visible")?.unwrap_or(false),
                None => false,
            };
            let out = lua.create_table()?;
            let mut i = 1;
            for d in all_tools(&reg) {
                if visible_only && !d.model_visible {
                    continue;
                }
                out.set(i, tool_info(lua, &d)?)?;
                i += 1;
            }
            Ok(out)
        })?,
    )?;
    t.set(
        "call",
        lua.create_async_function(
            |lua: Lua, (name, args, o): (String, LV, Option<Table>)| async move {
                let (host, _) = ctx(&lua)?;
                let args = to_json(&args)?;
                let (run, call_id, source) = match &o {
                    Some(o) => (
                        match opt::<LV>(o, "run")? {
                            Some(LV::Nil) | None => None,
                            Some(v) => Some(resolve_run(&host, &v)?),
                        },
                        opt::<String>(o, "call_id")?,
                        opt::<String>(o, "source")?,
                    ),
                    None => (None, None, None),
                };
                let out = invoke(
                    &lua,
                    &name,
                    args,
                    CallOpts {
                        run,
                        call_id: call_id.unwrap_or_else(crate::provider::synth_call_id),
                        source: source.unwrap_or_else(|| "config".into()),
                    },
                )
                .await?;
                out.to_lua(&lua)
            },
        )?,
    )?;
    t.set(
        "enabled",
        lua.create_function(|lua, on: Option<bool>| {
            let (host, _) = ctx(lua)?;
            if let Some(on) = on {
                host.tools_enabled.set(on);
            }
            Ok(host.tools_enabled.get())
        })?,
    )?;
    t.set(
        "schema",
        lua.create_function(|lua, v: LV| {
            let s = compile_schema(to_json(&v)?).map_err(rt_err)?;
            to_lua(lua, &s)
        })?,
    )?;
    api.set("tool", t)
}

/// Tool-registry changes across a hot reload (spec §9): logged, passed to
/// the `reload` hook as `info.tools`, and readable with
/// `h.api.config.reload_diff()`.
#[derive(Debug, Default, Clone, PartialEq)]
pub struct RegistryDiff {
    pub added: Vec<String>,
    pub removed: Vec<String>,
    /// Same name, different description, schema, kind or visibility.
    pub changed: Vec<String>,
}

impl RegistryDiff {
    pub fn is_empty(&self) -> bool {
        self.added.is_empty() && self.removed.is_empty() && self.changed.is_empty()
    }
    pub fn summary(&self) -> String {
        let part = |sign: &str, v: &[String]| {
            v.iter()
                .map(|n| format!("{sign}{n}"))
                .collect::<Vec<_>>()
                .join(" ")
        };
        [
            part("+", &self.added),
            part("-", &self.removed),
            part("~", &self.changed),
        ]
        .into_iter()
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
    }
    pub fn to_json(&self) -> Value {
        json!({"added": self.added, "removed": self.removed, "changed": self.changed})
    }
}

fn tool_sig(reg: &Registry) -> std::collections::BTreeMap<String, String> {
    let mut m: std::collections::BTreeMap<String, String> = reg
        .tools
        .borrow()
        .iter()
        .map(|(n, t)| {
            (
                n.clone(),
                format!(
                    "{}|{}|{}|{}",
                    t.kind(),
                    t.model_visible,
                    t.description,
                    t.schema
                ),
            )
        })
        .collect();
    for (n, on) in reg.system_tools.borrow().iter() {
        if *on {
            m.entry(n.clone()).or_insert_with(|| "system".into());
        }
    }
    m
}

/// What changed in the tool registry between two config generations.
pub fn registry_diff(old: &Registry, new: &Registry) -> RegistryDiff {
    let (a, b) = (tool_sig(old), tool_sig(new));
    let mut d = RegistryDiff::default();
    for (n, sig) in &b {
        match a.get(n) {
            None => d.added.push(n.clone()),
            Some(s) if s != sig => d.changed.push(n.clone()),
            _ => {}
        }
    }
    d.removed = a.keys().filter(|n| !b.contains_key(*n)).cloned().collect();
    d
}
