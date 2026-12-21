//! `h.api`: the Lua authoring surface. Never exposed to the model.

pub mod attach;
pub mod auth;
pub mod config;
pub mod fs;
pub mod hook;
pub mod keymap;
pub mod log;
pub mod mcp;
pub mod model;
pub mod pane;
pub mod run;
pub mod schedule;
pub mod state;
pub mod tool;
pub mod ui;
pub mod util;

use crate::harness::front::{FrontEvent, HostCmd, Level};
use crate::harness::host::Host;
use crate::harness::vm::Vm;
use mlua::Lua;
use std::rc::Rc;

pub fn install(lua: &Lua, host: &Rc<Host>) -> mlua::Result<()> {
    let h = lua.create_table()?;
    let api = lua.create_table()?;
    h.set("version", env!("CARGO_PKG_VERSION"))?;
    h.set("mode", host.opts.mode.as_str())?;
    log::install(lua, &api)?;
    config::install(lua, &api)?;
    state::install(lua, &api)?;
    util::install(lua, &api)?;
    attach::install(lua, &api)?;
    auth::install(lua, &api)?;
    fs::install(lua, &api)?;
    mcp::install(lua, &api)?;
    hook::install(lua, &api)?;
    tool::install(lua, &api)?;
    schedule::install(lua, &api)?;
    model::install(lua, &api)?;
    run::install(lua, &api)?;
    ui::install(lua, &api, host)?;
    keymap::install(lua, &api)?;
    pane::install(lua, &api)?;
    crate::harness::replay::install(lua, &api)?;
    h.set("api", api)?;
    lua.globals().set("h", h)?;
    Ok(())
}

/// A config failed to load: stop the loops it started.
pub fn abandon_vm(host: &Rc<Host>, vm: &Rc<Vm>) {
    for r in host.runs.borrow().values() {
        if r.loop_task.get().is_some() && r.loop_gen.get() == vm.generation {
            r.stop.set(true);
            r.cancel.cancel();
            r.inbox_notify.notify_waiters();
        }
    }
}

/// `vm` became the current generation.
pub fn on_activate(host: &Rc<Host>, vm: &Rc<Vm>, old: Option<&Rc<Vm>>) {
    if let Some(old) = old {
        // MCP servers the new config no longer attaches are closed.
        let keep = vm.reg.mcp_names.borrow().clone();
        for name in old.reg.mcp_names.borrow().iter() {
            if !keep.contains(name) {
                if let Some(c) = host.mcp.remove(name) {
                    host.log(
                        Level::Info,
                        vm.generation,
                        &format!("mcp {name}: detached (no longer in config)"),
                    );
                    tokio::task::spawn_local(async move { c.close().await });
                }
            }
        }
        host.log(
            Level::Info,
            vm.generation,
            &format!("config reloaded (generation {})", vm.generation),
        );
    }
}

pub fn handle_cmd(host: &Rc<Host>, cmd: HostCmd) {
    let Some(vm) = host.current_vm() else { return };
    match cmd {
        HostCmd::PaneKey { id, key } => pane::handle_key(host, &vm, &id, key),
        HostCmd::PaneSize {
            id,
            width,
            height,
            focused,
        } => pane::handle_size(host, &vm, &id, width, height, focused),
        HostCmd::PaneClosed { id } => pane::handle_closed(host, &vm, &id),
        HostCmd::Input { text, pane } => {
            if !hook::has(&vm.reg, "input") {
                host.log(
                    Level::Warn,
                    vm.generation,
                    "input ignored: the config registered no 'input' hook (h.api.hook.on('input', fn))",
                );
                return;
            }
            let lua = vm.lua.clone();
            let h = host.clone();
            let v2 = vm.clone();
            let pending = attach::take_all(host, &vm.reg);
            host.spawn_scoped(vm.reg.clone(), "input", None, None, async move {
                let info = match lua.create_table() {
                    Ok(t) => {
                        let _ = t.set("source", h.opts.mode.as_str());
                        let _ = t.set("pane", pane);
                        if !pending.is_empty() {
                            if let Ok(list) = lua.create_table() {
                                for (i, a) in pending.iter().enumerate() {
                                    if let Ok(x) = attach::to_table(&lua, a) {
                                        let _ = list.set(i + 1, x);
                                    }
                                }
                                let _ = t.set("attachments", list);
                            }
                        }
                        mlua::Value::Table(t)
                    }
                    Err(_) => mlua::Value::Nil,
                };
                let text = match lua.create_string(&text) {
                    Ok(s) => mlua::Value::String(s),
                    Err(_) => return,
                };
                hook::emit_simple(
                    &h,
                    &v2,
                    "input",
                    mlua::MultiValue::from_vec(vec![text, info]),
                )
                .await;
            });
        }
        HostCmd::Attach {
            kind,
            name,
            content,
        } => attach::add_from_front(host, &vm, kind, name, content),
        HostCmd::AttachRemove { id } => {
            attach::remove(host, &vm.reg, id);
        }
        HostCmd::ReadAttachment { run, file, title } => {
            let text = if run::valid_sidecar(&file) && crate::harness::store::valid_id(&run) {
                host.runs_store
                    .dir(&run)
                    .map_err(|e| format!("{e:#}"))
                    .and_then(|d| std::fs::read_to_string(d.join(&file)).map_err(|e| e.to_string()))
                    .unwrap_or_else(|e| format!("[cannot read attachment: {e}]"))
            } else {
                "[invalid attachment reference]".to_string()
            };
            host.emit(FrontEvent::Preview { title, text });
        }
        HostCmd::McpList { req } => {
            let tools: Vec<serde_json::Value> = tool::all_tools(&vm.reg)
                .into_iter()
                .filter(|t| t.model_visible)
                .map(|t| serde_json::json!({"name": t.name, "description": t.description, "inputSchema": t.schema}))
                .collect();
            host.emit(FrontEvent::McpReply {
                req,
                result: Some(serde_json::json!({ "tools": tools })),
                error: None,
            });
        }
        HostCmd::McpCall { req, name, args } => {
            if !tool::all_tools(&vm.reg)
                .iter()
                .any(|t| t.name == name && t.model_visible)
            {
                host.emit(FrontEvent::McpReply {
                    req,
                    result: Some(serde_json::json!({
                        "content": [{"type": "text", "text": format!("unknown tool: {name}")}],
                        "isError": true,
                    })),
                    error: None,
                });
                return;
            }
            let key = req.to_string();
            let cancel = crate::harness::host::CancelState::new();
            host.mcp_calls
                .borrow_mut()
                .insert(key.clone(), cancel.clone());
            let lua = vm.lua.clone();
            let h = host.clone();
            let keep = vm.clone();
            host.spawn_scoped(vm.reg.clone(), "mcp-serve call", None, Some(cancel.clone()), async move {
                let _keep = keep;
                let out = tool::invoke(
                    &lua,
                    &name,
                    args,
                    tool::CallOpts { run: None, call_id: format!("mcp-{key}"), source: "mcp-client".into() },
                )
                .await;
                h.mcp_calls.borrow_mut().remove(&key);
                if cancel.is_set() {
                    return; // cancelled requests get no response (MCP spec)
                }
                let reply = match out {
                    Ok(o) => {
                        let mut r = serde_json::json!({
                            "content": [{"type": "text", "text": o.content}],
                            "isError": o.is_error,
                        });
                        if let Some(d) = o.data.filter(|d| d.is_object()) {
                            r["structuredContent"] = d;
                        }
                        FrontEvent::McpReply { req, result: Some(r), error: None }
                    }
                    Err(e) => FrontEvent::McpReply {
                        req,
                        result: None,
                        error: Some(serde_json::json!({"code": -32603, "message": crate::harness::vm::friendly(&e)})),
                    },
                };
                h.emit(reply);
            });
        }
        HostCmd::Invoke {
            generation,
            callback,
            arg,
        } => {
            let Some(v) = host.vm_by_gen(generation) else {
                return;
            };
            let f = v.reg.callbacks.borrow().get(&callback).cloned();
            if let Some(f) = f {
                let a = crate::harness::vm::to_lua(&v.lua, &arg).unwrap_or(mlua::Value::Nil);
                host.spawn_call(
                    &v,
                    "ui callback",
                    None,
                    f,
                    mlua::MultiValue::from_vec(vec![a]),
                );
            }
        }
        HostCmd::Complete {
            req,
            generation,
            callback,
            prefix,
        } => {
            let Some(v) = host.vm_by_gen(generation) else {
                return;
            };
            let f = v.reg.callbacks.borrow().get(&callback).cloned();
            match f {
                Some(f) => {
                    let h = host.clone();
                    let keep = v.clone();
                    host.spawn_scoped(v.reg.clone(), "completion", None, None, async move {
                        let _keep = keep;
                        ui::complete(h, f, req, prefix).await;
                    });
                }
                None => host.emit(FrontEvent::Completions { req, items: vec![] }),
            }
        }
        HostCmd::Interrupt { run } => {
            if let Some(r) = host.runs.borrow().get(&run) {
                r.cancel.cancel();
            }
        }
        HostCmd::McpCancel { req } => {
            if let Some(c) = host.mcp_calls.borrow().get(&req.to_string()) {
                c.cancel();
            }
        }
        _ => {}
    }
}
