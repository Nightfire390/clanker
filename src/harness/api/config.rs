//! `h.api.config`: harness settings (providers, default model, http policy,
//! Lua limits, frontend settings) plus facts about the running config.

use crate::harness::convert::merge;
use crate::harness::vm::{HarnessConfig, ctx, rt_err, to_json, to_lua};
use mlua::{Lua, Table, Value as LV};
use serde_json::Value;
use std::time::Duration;

/// Replace inline secrets with "***" before handing config back to Lua.
fn redact(v: &mut Value) {
    if let Some(ps) = v.get_mut("providers").and_then(Value::as_object_mut) {
        for p in ps.values_mut() {
            if let Some(o) = p.as_object_mut() {
                if o.contains_key("api_key") {
                    o.insert("api_key".into(), Value::String("***".into()));
                }
                if let Some(h) = o.get_mut("headers").and_then(Value::as_object_mut) {
                    for v in h.values_mut() {
                        *v = Value::String("***".into());
                    }
                }
            }
        }
    }
}

pub fn install(lua: &Lua, api: &Table) -> mlua::Result<()> {
    let t = lua.create_table()?;
    t.set(
        "set",
        lua.create_function(|lua, tbl: Table| {
            let (host, reg) = ctx(lua)?;
            let patch = to_json(&LV::Table(tbl))?;
            let mut merged = reg.config_raw.borrow().clone();
            merge(&mut merged, patch);
            crate::harness::convert::strip_nulls(&mut merged);
            let mut cfg: HarnessConfig = serde_json::from_value(merged.clone())
                .map_err(|e| rt_err(format!("h.api.config.set: {e}")))?;
            for (name, p) in &mut cfg.providers {
                if name.is_empty() || name.contains('/') {
                    return Err(rt_err(format!(
                        "h.api.config.set: provider name '{name}' must be non-empty and contain no '/'"
                    )));
                }
                p.validate_server_tools(name)
                    .map_err(|e| rt_err(format!("h.api.config.set: {e}")))?;
                // Keep config.get in sync with the normalized list.
                if let Some(st) = merged
                    .get_mut("providers")
                    .and_then(|ps| ps.get_mut(name.as_str()))
                    .and_then(Value::as_object_mut)
                {
                    if st.contains_key("server_tools") {
                        st.insert(
                            "server_tools".into(),
                            Value::Array(
                                p.server_tools
                                    .iter()
                                    .map(|t| Value::String(t.clone()))
                                    .collect(),
                            ),
                        );
                    }
                }
            }
            reg.timeout
                .set(Duration::from_millis(cfg.lua.timeout_ms.clamp(50, 600_000)));
            let _ = lua.set_memory_limit((cfg.lua.memory_mb.clamp(8, 4096) as usize) << 20);
            let ui_changed = merged.get("ui") != reg.config_raw.borrow().get("ui");
            *reg.config.borrow_mut() = cfg;
            *reg.config_raw.borrow_mut() = merged.clone();
            if ui_changed {
                host.ui_op(
                    &reg,
                    crate::harness::front::UiOp::Settings {
                        value: merged.get("ui").cloned().unwrap_or(Value::Null),
                    },
                );
            }
            Ok(())
        })?,
    )?;
    t.set(
        "get",
        lua.create_function(|lua, path: Option<String>| {
            let (_, reg) = ctx(lua)?;
            // What was set, over the defaults of the plain-data settings.
            let d = crate::config::FetchConfig::default();
            let l = crate::config::LuaLimits::default();
            let mut v = serde_json::json!({
                "http": {
                    "timeout_secs": d.timeout_secs,
                    "max_bytes": d.max_bytes,
                    "max_chars": d.max_chars,
                    "allow_cidrs": d.allow_cidrs,
                },
                "lua": { "timeout_ms": l.timeout_ms, "memory_mb": l.memory_mb },
                "record": RecordDefaults::get(),
                "cancel": { "grace_ms": crate::config::CancelConfig::default().grace_ms },
            });
            merge(&mut v, reg.config_raw.borrow().clone());
            redact(&mut v);
            if let Some(p) = path {
                for seg in p.split('.') {
                    v = v.get(seg).cloned().unwrap_or(Value::Null);
                }
            }
            to_lua(lua, &v)
        })?,
    )?;
    t.set(
        "reload",
        lua.create_function(|lua, ()| {
            let (host, _) = ctx(lua)?;
            if host.reloading.get() || host.reload_pending.get() {
                return Err(rt_err(
                    "config.reload: a reload is already requested or running",
                ));
            }
            host.reload_pending.set(true);
            let _ = host.self_tx.send(crate::harness::front::HostCmd::Reload);
            Ok(())
        })?,
    )?;
    t.set(
        "reload_diff",
        lua.create_function(|lua, ()| {
            let (_, reg) = ctx(lua)?;
            match reg.reload_diff.borrow().as_ref() {
                Some(v) => to_lua(lua, v),
                None => Ok(LV::Nil),
            }
        })?,
    )?;
    t.set(
        "cli",
        lua.create_function(|lua, ()| {
            let (host, _) = ctx(lua)?;
            to_lua(lua, &host.opts.cli)
        })?,
    )?;
    t.set(
        "dir",
        lua.create_function(|lua, ()| {
            let (host, _) = ctx(lua)?;
            Ok(host.opts.config_dir.display().to_string())
        })?,
    )?;
    t.set(
        "data_dir",
        lua.create_function(|lua, ()| {
            let (host, _) = ctx(lua)?;
            Ok(host.opts.data_dir.display().to_string())
        })?,
    )?;
    t.set(
        "source",
        lua.create_function(|lua, ()| {
            let (_, reg) = ctx(lua)?;
            Ok(reg.source.clone())
        })?,
    )?;
    t.set(
        "generation",
        lua.create_function(|lua, ()| {
            let (_, reg) = ctx(lua)?;
            Ok(reg.generation)
        })?,
    )?;
    t.set(
        "reloading",
        lua.create_function(|lua, ()| {
            let (host, _) = ctx(lua)?;
            Ok(host.reloading.get())
        })?,
    )?;
    api.set("config", t)
}

/// `record` defaults as JSON (for `config.get`).
struct RecordDefaults;
impl RecordDefaults {
    fn get() -> serde_json::Value {
        let r = crate::config::RecordConfig::default();
        serde_json::json!({"deltas": r.deltas, "delta_ms": r.delta_ms, "delta_chars": r.delta_chars})
    }
}
