//! `h.api.log`: `h.api.log(...)` / `.debug/.info/.warn/.error(...)`.
//! Lines go to `<data>/logs/harness.log`; info and above also reach the
//! frontend (TUI flash / stderr in headless mode).

use crate::harness::front::Level;
use crate::harness::vm::{ctx, to_json};
use mlua::{Lua, Table, Value as LV, Variadic};

pub fn format_args(args: &Variadic<LV>) -> String {
    args.iter()
        .map(|v| match v {
            LV::String(s) => s.to_string_lossy(),
            LV::Nil => "nil".into(),
            LV::Boolean(b) => b.to_string(),
            LV::Integer(i) => i.to_string(),
            LV::Number(n) => n.to_string(),
            LV::Table(_) => to_json(v)
                .map(|j| j.to_string())
                .unwrap_or_else(|_| "<table>".into()),
            other => format!("<{}>", other.type_name()),
        })
        .collect::<Vec<_>>()
        .join(" ")
}

pub fn install(lua: &Lua, api: &Table) -> mlua::Result<()> {
    let log = lua.create_table()?;
    for (name, level) in [
        ("debug", Level::Debug),
        ("info", Level::Info),
        ("warn", Level::Warn),
        ("error", Level::Error),
    ] {
        let f = lua.create_function(move |lua, args: Variadic<LV>| {
            let (host, reg) = ctx(lua)?;
            host.log(level, reg.generation, &format_args(&args));
            Ok(())
        })?;
        log.set(name, f)?;
    }
    let mt = lua.create_table()?;
    mt.set(
        "__call",
        lua.create_function(|lua, args: Variadic<LV>| {
            let (host, reg) = ctx(lua)?;
            let rest: Variadic<LV> = args.into_iter().skip(1).collect();
            host.log(Level::Info, reg.generation, &format_args(&rest));
            Ok(())
        })?,
    )?;
    log.set_metatable(Some(mt))?;
    api.set("log", log)
}
