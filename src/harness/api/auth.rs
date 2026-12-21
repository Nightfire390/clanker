//! `h.api.auth`: read-only, non-secret OAuth status for Lua configs.
//!
//! OAuth access, refresh, and ID tokens are never exposed to Lua or the model.
//! This module only returns signed-in state, account email, expiry, scopes,
//! and whether the provider is unofficial.

use crate::auth::{AuthStatus, OAuthProvider};
use crate::harness::vm::{ctx, rt_err};
use mlua::{Lua, Table};

fn status_to_lua(lua: &Lua, st: &AuthStatus) -> mlua::Result<Table> {
    let t = lua.create_table()?;
    t.set("provider", st.provider.as_str())?;
    t.set("signed_in", st.signed_in)?;
    if let Some(email) = &st.account_email {
        t.set("account_email", email.as_str())?;
    }
    if let Some(exp) = st.expires_at {
        t.set("expires_at", exp)?;
    }
    t.set("has_refresh_token", st.has_refresh_token)?;
    let scopes = lua.create_table()?;
    for (i, s) in st.scopes.iter().enumerate() {
        scopes.set(i + 1, s.as_str())?;
    }
    t.set("scopes", scopes)?;
    t.set("unofficial", st.unofficial)?;
    Ok(t)
}

pub fn install(lua: &Lua, api: &Table) -> mlua::Result<()> {
    let auth = lua.create_table()?;
    auth.set(
        "status",
        lua.create_function(|lua, provider: String| {
            let (host, _) = ctx(lua)?;
            let p = OAuthProvider::parse(&provider).map_err(|e| rt_err(e.to_string()))?;
            let st = host.auth.status(p);
            status_to_lua(lua, &st)
        })?,
    )?;
    auth.set(
        "list",
        lua.create_function(|lua, ()| {
            let (host, _) = ctx(lua)?;
            let out = lua.create_table()?;
            for (i, st) in host.auth.status_all().iter().enumerate() {
                out.set(i + 1, status_to_lua(lua, st)?)?;
            }
            Ok(out)
        })?,
    )?;
    api.set("auth", auth)?;
    Ok(())
}
