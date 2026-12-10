//! `h.api.mcp`: attach external MCP servers (stdio processes the config
//! author chooses to spawn, or HTTP endpoints), list and call their tools.
//! The model can never attach a server (T4); it only sees MCP tools the
//! config exposes through the tool registry.

use crate::harness::front::Level;
use crate::harness::host::current_task;
use crate::harness::mcp::{McpConn, TransportSpec};
use crate::harness::vm::{ctx, opt, rt_err, to_json, to_lua};
use mlua::{Lua, Table, Value as LV};
use serde_json::json;
use std::collections::BTreeMap;
use std::rc::Rc;
use std::time::Duration;

fn parse_transport(t: &Table) -> mlua::Result<TransportSpec> {
    let ty: String = opt(t, "type")?.unwrap_or_else(|| "stdio".into());
    let map = |k: &str| -> mlua::Result<BTreeMap<String, String>> {
        let mut m = BTreeMap::new();
        if let Some(e) = opt::<Table>(t, k)? {
            for p in e.pairs::<String, String>() {
                let (a, b) = p?;
                m.insert(a, b);
            }
        }
        Ok(m)
    };
    match ty.as_str() {
        "stdio" => Ok(TransportSpec::Stdio {
            command: opt(t, "command")?
                .ok_or_else(|| rt_err("mcp.attach: stdio transport needs 'command'"))?,
            args: opt::<Vec<String>>(t, "args")?.unwrap_or_default(),
            env: map("env")?,
            cwd: opt(t, "cwd")?,
        }),
        "http" => Ok(TransportSpec::Http {
            url: opt(t, "url")?.ok_or_else(|| rt_err("mcp.attach: http transport needs 'url'"))?,
            headers: map("headers")?,
        }),
        other => Err(rt_err(format!(
            "mcp.attach: unknown transport type '{other}' (stdio or http)"
        ))),
    }
}

fn conn(lua: &Lua, name: &str) -> mlua::Result<Rc<McpConn>> {
    let (host, _) = ctx(lua)?;
    host.mcp
        .get(name)
        .ok_or_else(|| rt_err(format!("mcp: no attached server '{name}'")))
}

fn tools_table(lua: &Lua, c: &McpConn) -> mlua::Result<Table> {
    let out = lua.create_table()?;
    for (i, t) in c.tools.borrow().iter().enumerate() {
        let e = lua.create_table()?;
        e.set("name", t.name.clone())?;
        e.set("description", t.description.clone())?;
        e.set("input_schema", to_lua(lua, &t.schema)?)?;
        out.set(i + 1, e)?;
    }
    Ok(out)
}

pub async fn call_tool(
    lua: &Lua,
    server: &str,
    tool: &str,
    args: serde_json::Value,
) -> mlua::Result<Table> {
    let c = conn(lua, server)?;
    let cancel = current_task().map(|t| t.cancel.clone());
    let out = lua.create_table()?;
    match c.call(tool, args, cancel.as_deref()).await {
        Ok(r) => {
            out.set("content", r.text)?;
            out.set("is_error", r.is_error)?;
            out.set("raw", to_lua(lua, &r.raw)?)?;
        }
        Err(e) if e.to_string() == "cancelled" => {
            out.set("content", "cancelled")?;
            out.set("is_error", true)?;
            out.set("cancelled", true)?;
        }
        Err(e) => return Err(rt_err(format!("{e:#}"))),
    }
    Ok(out)
}

fn server_object(lua: &Lua, name: &str) -> mlua::Result<Table> {
    let t = lua.create_table()?;
    t.set("name", name)?;
    let n = name.to_string();
    t.set(
        "tools",
        lua.create_function(move |lua, _self: LV| {
            let c = conn(lua, &n)?;
            tools_table(lua, &c)
        })?,
    )?;
    let n = name.to_string();
    t.set(
        "call",
        lua.create_async_function(move |lua: Lua, (_self, tool, args): (LV, String, LV)| {
            let n = n.clone();
            async move { call_tool(&lua, &n, &tool, to_json(&args)?).await }
        })?,
    )?;
    let n = name.to_string();
    t.set(
        "detach",
        lua.create_async_function(move |lua: Lua, _self: LV| {
            let n = n.clone();
            async move { detach(&lua, &n).await }
        })?,
    )?;
    Ok(t)
}

async fn detach(lua: &Lua, name: &str) -> mlua::Result<bool> {
    let (host, reg) = ctx(lua)?;
    reg.mcp_names.borrow_mut().remove(name);
    crate::harness::api::tool::remove_mcp_tools(&reg, name);
    match host.mcp.remove(name) {
        Some(c) => {
            c.close().await;
            Ok(true)
        }
        None => Ok(false),
    }
}

pub fn install(lua: &Lua, api: &Table) -> mlua::Result<()> {
    let t = lua.create_table()?;
    t.set(
        "attach",
        lua.create_async_function(|lua: Lua, o: Table| async move {
            let (host, reg) = ctx(&lua)?;
            let name: String = o.get("name")?;
            let tt: Table =
                opt(&o, "transport")?.ok_or_else(|| rt_err("mcp.attach: missing 'transport'"))?;
            let spec = parse_transport(&tt)?;
            let timeout = Duration::from_secs_f64(
                opt::<f64>(&o, "timeout")?
                    .unwrap_or(30.0)
                    .clamp(1.0, 3600.0),
            );
            let reuse = host.mcp.get(&name).filter(|c| c.spec == spec && c.alive());
            let c = match reuse {
                Some(c) => {
                    host.log(
                        Level::Debug,
                        reg.generation,
                        &format!("mcp {name}: reusing running connection"),
                    );
                    c
                }
                None => {
                    if let Some(old) = host.mcp.remove(&name) {
                        old.close().await;
                    }
                    let h2 = Rc::downgrade(&host);
                    let generation = reg.generation;
                    let log: Rc<dyn Fn(String)> = Rc::new(move |m| {
                        if let Some(h) = h2.upgrade() {
                            h.log(Level::Debug, generation, &m);
                        }
                    });
                    let c = McpConn::connect(&name, spec, timeout, log)
                        .await
                        .map_err(|e| rt_err(format!("{e:#}")))?;
                    host.mcp.insert(c.clone());
                    c
                }
            };
            reg.mcp_names.borrow_mut().insert(name.clone());
            if let Some(expose) = opt::<LV>(&o, "expose")? {
                let prefix: Option<String> = opt(&o, "prefix")?;
                crate::harness::api::tool::expose_mcp(&lua, &reg, &c, &expose, prefix)?;
            }
            server_object(&lua, &name)
        })?,
    )?;
    t.set(
        "detach",
        lua.create_async_function(
            |lua: Lua, name: String| async move { detach(&lua, &name).await },
        )?,
    )?;
    t.set(
        "list",
        lua.create_function(|lua, ()| {
            let (host, _) = ctx(lua)?;
            let out = lua.create_table()?;
            for (i, c) in host.mcp.conns.borrow().values().enumerate() {
                let e = lua.create_table()?;
                e.set("name", c.name.clone())?;
                e.set("transport", c.spec.kind())?;
                e.set("describe", c.spec.describe())?;
                e.set("alive", c.alive())?;
                e.set("tools", c.tools.borrow().len())?;
                e.set("server_info", to_lua(lua, &c.server_info.borrow())?)?;
                out.set(i + 1, e)?;
            }
            Ok(out)
        })?,
    )?;
    t.set(
        "tools",
        lua.create_function(|lua, name: String| {
            let c = conn(lua, &name)?;
            tools_table(lua, &c)
        })?,
    )?;
    t.set(
        "call",
        lua.create_async_function(
            |lua: Lua, (server, tool, args): (String, String, LV)| async move {
                let args = match args {
                    LV::Nil => json!({}),
                    v => to_json(&v)?,
                };
                call_tool(&lua, &server, &tool, args).await
            },
        )?,
    )?;
    t.set(
        "get",
        lua.create_function(|lua, name: String| {
            // nil for an unknown connection, as documented
            if conn(lua, &name).is_err() {
                return Ok(None);
            }
            server_object(lua, &name).map(Some)
        })?,
    )?;
    api.set("mcp", t)
}
