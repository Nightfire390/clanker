//! `h.api.state`: durable JSON key/value state, one file per key (T5).
//! `h.api.state.ns(name)` gives an isolated namespace; `run:state()` a
//! run-scoped one. `h.api.state.lock(name, fn)` is the only cross-run
//! coordination primitive (spec Q8).

use crate::harness::host::{Host, current_task};
use crate::harness::store::{StateStore, valid_name};
use crate::harness::vm::{ctx, rt_err, to_json, to_lua};
use mlua::{Function, Lua, MultiValue, Table, Value as LV};
use std::rc::Rc;

#[derive(Clone)]
pub enum Ns {
    Named(String),
    Run(String),
}

impl Ns {
    pub fn store(&self, host: &Host) -> mlua::Result<StateStore> {
        Ok(match self {
            Ns::Named(n) => host.state_ns(n),
            Ns::Run(id) => StateStore::new(
                host.runs_store
                    .dir(id)
                    .map_err(|e| rt_err(e.to_string()))?
                    .join("state"),
            ),
        })
    }
    fn lock_name(&self, key: &str) -> String {
        match self {
            Ns::Named(n) => format!("state:{n}/{key}"),
            Ns::Run(id) => format!("state:run:{id}/{key}"),
        }
    }
}

/// Acquire a named harness lock and run `f` while holding it.
pub async fn with_lock(
    host: &Rc<Host>,
    name: &str,
    f: Function,
    args: MultiValue,
) -> mlua::Result<MultiValue> {
    let m = host
        .locks
        .borrow_mut()
        .entry(name.to_string())
        .or_insert_with(|| Rc::new(tokio::sync::Mutex::new(())))
        .clone();
    let me = current_task().map(|t| t.id);
    let holder_key = format!("\u{1}holder:{name}");
    if let (Some(me), Some(h)) = (me, host.lock_holders.borrow().get(&holder_key)) {
        if *h == me {
            return Err(rt_err(format!(
                "state.lock('{name}'): already held by this task (locks are not re-entrant)"
            )));
        }
    }
    let guard = m.lock().await;
    if let Some(me) = me {
        host.lock_holders
            .borrow_mut()
            .insert(holder_key.clone(), me);
    }
    let r = f.call_async::<MultiValue>(args).await;
    host.lock_holders.borrow_mut().remove(&holder_key);
    drop(guard);
    r
}

pub fn make_ns(lua: &Lua, ns: Ns) -> mlua::Result<Table> {
    let t = lua.create_table()?;
    let n = ns.clone();
    t.set(
        "get",
        lua.create_function(move |lua, (key, default): (String, LV)| {
            let (host, _) = ctx(lua)?;
            match n
                .store(&host)?
                .get(&key)
                .map_err(|e| rt_err(format!("state.get: {e:#}")))?
            {
                Some(v) => to_lua(lua, &v),
                None => Ok(default),
            }
        })?,
    )?;
    let n = ns.clone();
    t.set(
        "set",
        lua.create_function(move |lua, (key, value): (String, LV)| {
            let (host, _) = ctx(lua)?;
            let v = to_json(&value)?;
            n.store(&host)?
                .set(&key, &v)
                .map_err(|e| rt_err(format!("state.set: {e:#}")))
        })?,
    )?;
    let n = ns.clone();
    t.set(
        "delete",
        lua.create_function(move |lua, key: String| {
            let (host, _) = ctx(lua)?;
            n.store(&host)?
                .delete(&key)
                .map_err(|e| rt_err(format!("state.delete: {e:#}")))
        })?,
    )?;
    let n = ns.clone();
    t.set(
        "keys",
        lua.create_function(move |lua, ()| {
            let (host, _) = ctx(lua)?;
            Ok(n.store(&host)?.keys())
        })?,
    )?;
    let n = ns.clone();
    t.set(
        "update",
        lua.create_async_function(move |lua: Lua, (key, f): (String, Function)| {
            let n = n.clone();
            async move {
                let (host, _) = ctx(&lua)?;
                let store = n.store(&host)?;
                let lua2 = lua.clone();
                let k2 = key.clone();
                let body = lua.create_async_function(move |_, ()| {
                    let store = store.clone();
                    let f = f.clone();
                    let lua = lua2.clone();
                    let key = k2.clone();
                    async move {
                        let old = match store.get(&key).map_err(|e| rt_err(format!("{e:#}")))? {
                            Some(v) => to_lua(&lua, &v)?,
                            None => LV::Nil,
                        };
                        let new: LV = f.call_async(old).await?;
                        store
                            .set(&key, &to_json(&new)?)
                            .map_err(|e| rt_err(format!("state.update: {e:#}")))?;
                        Ok(new)
                    }
                })?;
                let out = with_lock(&host, &n.lock_name(&key), body, MultiValue::new()).await?;
                Ok(out.into_iter().next().unwrap_or(LV::Nil))
            }
        })?,
    )?;
    Ok(t)
}

pub fn install(lua: &Lua, api: &Table) -> mlua::Result<()> {
    let t = make_ns(lua, Ns::Named("global".into()))?;
    t.set(
        "ns",
        lua.create_function(|lua, name: String| {
            if !valid_name(&name) {
                return Err(rt_err(format!(
                    "state.ns('{name}'): invalid namespace name"
                )));
            }
            make_ns(lua, Ns::Named(name))
        })?,
    )?;
    t.set(
        "lock",
        lua.create_async_function(
            |lua: Lua, (name, f, args): (String, Function, MultiValue)| async move {
                let (host, _) = ctx(&lua)?;
                with_lock(&host, &format!("user:{name}"), f, args).await
            },
        )?,
    )?;
    api.set("state", t)
}
