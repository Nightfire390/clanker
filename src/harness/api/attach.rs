//! `h.api.attach`: the attachment pipeline. Large pastes (and whatever a
//! config adds) wait here, shown as chips above the input, until the next
//! message is submitted; then they travel with it to the `input` hook
//! (`info.attachments`) and are recorded on the `user.message` event.
//!
//! `add` runs the `pre_attach` hook chain (a handler may return a modified
//! table, or `false` / `{cancel = reason}`), then `post_attach`.

use crate::harness::api::hook::{Outcome, emit_reg, transform};
use crate::harness::front::{FrontEvent, Level, UiAttachment, UiOp};
use crate::harness::host::Host;
use crate::harness::vm::{Registry, ctx, opt, rt_err, to_json, to_lua};
use mlua::{Lua, MultiValue, Table, Value as LV};
use serde_json::Value;
use std::rc::Rc;

/// Largest attachment accepted (bytes).
pub const MAX_BYTES: usize = 64 * 1024 * 1024;

/// An attachment waiting for the next message.
#[derive(Debug, Clone, PartialEq)]
pub struct Pending {
    pub id: u64,
    pub kind: String,
    pub name: String,
    pub content: String,
    pub meta: Value,
}

pub fn count_lines(s: &str) -> usize {
    if s.is_empty() {
        0
    } else {
        s.matches('\n').count() + usize::from(!s.ends_with('\n'))
    }
}

pub fn to_table(lua: &Lua, a: &Pending) -> mlua::Result<Table> {
    let t = lua.create_table()?;
    t.set("id", a.id)?;
    t.set("kind", a.kind.clone())?;
    t.set("name", a.name.clone())?;
    t.set("content", lua.create_string(&a.content)?)?;
    t.set("size", a.content.len())?;
    t.set("lines", count_lines(&a.content))?;
    t.set("meta", to_lua(lua, &a.meta)?)?;
    Ok(t)
}

/// Publish the pending list to the frontend (chips).
pub fn publish(host: &Host, reg: &Registry) {
    let items = host
        .attachments
        .borrow()
        .iter()
        .map(|a| UiAttachment {
            id: a.id,
            kind: a.kind.clone(),
            name: a.name.clone(),
            size: a.content.len(),
            lines: count_lines(&a.content),
            content: a.content.clone(),
        })
        .collect();
    host.ui_op(reg, UiOp::Attachments { items });
}

/// Take every pending attachment (they go with the message being sent).
pub fn take_all(host: &Host, reg: &Registry) -> Vec<Pending> {
    let v = std::mem::take(&mut *host.attachments.borrow_mut());
    if !v.is_empty() {
        publish(host, reg);
    }
    v
}

/// Add an attachment through the hook pipeline. `Ok(None)`: cancelled.
pub async fn add(lua: &Lua, spec: Table) -> mlua::Result<Option<u64>> {
    let (host, reg) = ctx(lua)?;
    let spec = match transform(
        lua,
        crate::harness::api::hook::HookPoint {
            event: "pre_attach",
            allow_cancel: true,
            run: None,
            ident: &["name"],
            full: &["name", "kind"],
        },
        LV::Table(spec.clone()),
        LV::Nil,
    )
    .await?
    {
        Outcome::Keep(LV::Table(t)) => t,
        Outcome::Keep(_) => spec,
        Outcome::Cancel(reason) => {
            if host.opts.mode == crate::harness::host::Mode::Tui {
                host.emit(FrontEvent::Notify {
                    level: Level::Warn,
                    text: format!("attachment not added: {reason}"),
                });
            }
            return Ok(None);
        }
    };
    let content: mlua::String = spec
        .get::<Option<mlua::String>>("content")?
        .ok_or_else(|| rt_err("attach.add: content (a string) is required"))?;
    let bytes = content.as_bytes();
    if bytes.len() > MAX_BYTES {
        return Err(rt_err(format!(
            "attach.add: {} bytes is over the {} MB limit",
            bytes.len(),
            MAX_BYTES / 1024 / 1024
        )));
    }
    let content = String::from_utf8_lossy(&bytes).into_owned();
    let kind: String = opt(&spec, "kind")?.unwrap_or_else(|| "text".into());
    let name: String = opt(&spec, "name")?.unwrap_or_else(|| match kind.as_str() {
        "paste" => "Pasted text".into(),
        _ => "Attachment".into(),
    });
    let meta = match opt::<LV>(&spec, "meta")? {
        Some(v) => to_json(&v)?,
        None => Value::Null,
    };
    let id = reg.next();
    let a = Pending {
        id,
        kind,
        name,
        content,
        meta,
    };
    let t = to_table(lua, &a)?;
    host.attachments.borrow_mut().push(a);
    publish(&host, &reg);
    emit_reg(
        &host,
        &reg,
        "post_attach",
        MultiValue::from_vec(vec![LV::Table(t)]),
    )
    .await;
    Ok(Some(id))
}

pub fn remove(host: &Host, reg: &Registry, id: Option<u64>) -> bool {
    let found = {
        let mut v = host.attachments.borrow_mut();
        let before = v.len();
        match id {
            Some(id) => v.retain(|a| a.id != id),
            None => v.clear(),
        }
        before != v.len()
    };
    if found {
        publish(host, reg);
    }
    found
}

pub fn install(lua: &Lua, api: &Table) -> mlua::Result<()> {
    let t = lua.create_table()?;
    t.set(
        "add",
        lua.create_async_function(|lua: Lua, spec: Table| async move {
            match add(&lua, spec).await? {
                Some(id) => Ok((LV::Integer(id as i64), LV::Nil)),
                None => Ok((LV::Nil, LV::String(lua.create_string("cancelled")?))),
            }
        })?,
    )?;
    t.set(
        "list",
        lua.create_function(|lua, ()| {
            let (host, _) = ctx(lua)?;
            let out = lua.create_table()?;
            for (i, a) in host.attachments.borrow().iter().enumerate() {
                out.set(i + 1, to_table(lua, a)?)?;
            }
            Ok(out)
        })?,
    )?;
    t.set(
        "get",
        lua.create_function(|lua, id: u64| {
            let (host, _) = ctx(lua)?;
            let a = host
                .attachments
                .borrow()
                .iter()
                .find(|a| a.id == id)
                .cloned();
            match a {
                Some(a) => Ok(Some(to_table(lua, &a)?)),
                None => Ok(None),
            }
        })?,
    )?;
    t.set(
        "remove",
        lua.create_function(|lua, id: u64| {
            let (host, reg) = ctx(lua)?;
            Ok(remove(&host, &reg, Some(id)))
        })?,
    )?;
    t.set(
        "clear",
        lua.create_function(|lua, ()| {
            let (host, reg) = ctx(lua)?;
            let n = host.attachments.borrow().len();
            remove(&host, &reg, None);
            Ok(n)
        })?,
    )?;
    api.set("attach", t)
}

/// Spawn `add` for a frontend paste.
pub fn add_from_front(
    host: &Rc<Host>,
    vm: &Rc<crate::harness::vm::Vm>,
    kind: String,
    name: String,
    content: String,
) {
    let lua = vm.lua.clone();
    let h = host.clone();
    let generation = vm.generation;
    host.spawn_scoped(vm.reg.clone(), "attach", None, None, async move {
        let r = async {
            let t = lua.create_table()?;
            t.set("kind", kind)?;
            t.set("name", name)?;
            t.set("content", lua.create_string(&content)?)?;
            add(&lua, t).await
        }
        .await;
        if let Err(e) = r {
            h.lua_error(generation, "attach", &e);
        }
    });
}
