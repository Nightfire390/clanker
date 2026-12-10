//! Small `h.api` utilities: `time`, `json`, `util`, `spawn`, `secret`, `http`.

use crate::harness::host::{cancellable, current_task};
use crate::harness::vm::{ctx, opt, rt_err, to_json, to_lua};
use crate::tools::{fetch, html};
use mlua::{Function, Lua, MultiValue, Table, Value as LV};
use std::time::Duration;

pub fn now_secs() -> f64 {
    chrono::Utc::now().timestamp_micros() as f64 / 1e6
}

fn urlencode(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(b as char)
            }
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

/// `<config>/secrets.toml`: flat `NAME = "value"` pairs.
fn secrets_file(dir: &std::path::Path, name: &str) -> Option<String> {
    let text = std::fs::read_to_string(dir.join("secrets.toml")).ok()?;
    let v: toml::Value = toml::from_str(&text).ok()?;
    v.get(name)?.as_str().map(str::to_string)
}

pub fn lookup_secret(host: &crate::harness::host::Host, name: &str) -> Option<String> {
    (host.opts.env)(name)
        .filter(|v| !v.trim().is_empty())
        .or_else(|| secrets_file(&host.opts.config_dir, name))
        .map(|v| v.trim().to_string())
}

/// Rough token estimate: chars / 4, rounded up (an estimate, not a tokenizer).
pub fn estimate_text(s: &str) -> usize {
    s.chars().count().div_ceil(4)
}

/// Estimate one message table (content, tool calls, attachments + ~4 overhead).
pub fn estimate_message(m: &Table) -> mlua::Result<usize> {
    let mut n = 4;
    if let Some(c) = opt::<mlua::String>(m, "content")? {
        n += estimate_text(&c.to_string_lossy());
    }
    if let Some(calls) = opt::<Table>(m, "tool_calls")? {
        for c in calls.sequence_values::<Table>() {
            let c = c?;
            n += 4 + estimate_text(&opt::<String>(&c, "name")?.unwrap_or_default());
            if let Some(a) = opt::<LV>(&c, "arguments")? {
                n += estimate_text(&match a {
                    LV::String(s) => s.to_string_lossy(),
                    v => to_json(&v)?.to_string(),
                });
            }
        }
    }
    if let Some(at) = opt::<Table>(m, "attachments")? {
        for a in at.sequence_values::<Table>() {
            let a = a?;
            n += 8 + estimate_text(
                &opt::<mlua::String>(&a, "content")?
                    .map(|s| s.to_string_lossy())
                    .unwrap_or_default(),
            );
        }
    }
    Ok(n)
}

pub fn install(lua: &Lua, api: &Table) -> mlua::Result<()> {
    // time
    let time = lua.create_table()?;
    time.set("now", lua.create_function(|_, ()| Ok(now_secs()))?)?;
    time.set(
        "iso",
        lua.create_function(|_, ts: Option<f64>| {
            let ms = ts
                .map(|t| (t * 1000.0) as i64)
                .unwrap_or_else(crate::harness::events::now_ms);
            Ok(chrono::DateTime::from_timestamp_millis(ms)
                .map(|d| {
                    d.with_timezone(&chrono::Local)
                        .to_rfc3339_opts(chrono::SecondsFormat::Secs, false)
                })
                .unwrap_or_default())
        })?,
    )?;
    time.set(
        "sleep",
        lua.create_async_function(|_, secs: f64| async move {
            let d = Duration::from_secs_f64(secs.clamp(0.0, 86_400.0));
            match current_task() {
                Some(t) => Ok(cancellable(&t.cancel, tokio::time::sleep(d))
                    .await
                    .is_some()),
                None => {
                    tokio::time::sleep(d).await;
                    Ok(true)
                }
            }
        })?,
    )?;
    api.set("time", time)?;

    // json
    let json = lua.create_table()?;
    json.set(
        "encode",
        lua.create_function(|_, (v, o): (LV, Option<Table>)| {
            let j = to_json(&v)?;
            let pretty = match &o {
                Some(t) => opt::<bool>(t, "pretty")?.unwrap_or(false),
                None => false,
            };
            if pretty {
                serde_json::to_string_pretty(&j)
            } else {
                serde_json::to_string(&j)
            }
            .map_err(|e| rt_err(e.to_string()))
        })?,
    )?;
    json.set(
        "decode",
        lua.create_function(|lua, s: mlua::String| {
            let v: serde_json::Value = serde_json::from_slice(&s.as_bytes())
                .map_err(|e| rt_err(format!("json.decode: {e}")))?;
            to_lua(lua, &v)
        })?,
    )?;
    api.set("json", json)?;

    // util
    let util = lua.create_table()?;
    util.set(
        "urlencode",
        lua.create_function(|_, s: String| Ok(urlencode(&s)))?,
    )?;
    util.set(
        "id",
        lua.create_function(|_, ()| Ok(crate::harness::store::new_id()))?,
    )?;
    util.set(
        "html_to_text",
        lua.create_function(|_, s: String| Ok(html::html_to_text(&s)))?,
    )?;
    util.set(
        "truncate",
        lua.create_function(|_, (s, n): (String, usize)| Ok(crate::tools::truncate_chars(&s, n)))?,
    )?;
    util.set(
        "estimate_tokens",
        lua.create_function(|lua, v: LV| match v {
            LV::String(s) => Ok((estimate_text(&s.to_string_lossy()), LV::Nil)),
            LV::Table(t) => {
                let list: Vec<usize> = t
                    .sequence_values::<Table>()
                    .map(|m| m.and_then(|m| estimate_message(&m)))
                    .collect::<mlua::Result<_>>()?;
                let total: usize = list.iter().sum();
                Ok((total, LV::Table(lua.create_sequence_from(list)?)))
            }
            LV::Nil => Ok((0, LV::Nil)),
            other => Err(rt_err(format!(
                "estimate_tokens: expected a string or a message list, got {}",
                other.type_name()
            ))),
        })?,
    )?;
    api.set("util", util)?;

    // spawn: run a function as its own background task (own cancellation).
    // Returns a handle { id, cancel() }.
    api.set(
        "spawn",
        lua.create_function(|lua, (f, args): (Function, MultiValue)| {
            let (host, reg) = ctx(lua)?;
            let vm = host
                .vm_by_gen(reg.generation)
                .ok_or_else(|| rt_err("spawn: VM is gone"))?;
            let t = host.spawn_call(&vm, "spawn", None, f, args);
            let handle = lua.create_table()?;
            handle.set("id", t.id)?;
            let cancel = t.cancel.clone();
            handle.set(
                "cancel",
                lua.create_function(move |_, _: MultiValue| {
                    cancel.cancel();
                    Ok(())
                })?,
            )?;
            let weak = std::rc::Rc::downgrade(&host);
            let id = t.id;
            handle.set(
                "running",
                lua.create_function(move |_, _: MultiValue| {
                    Ok(weak
                        .upgrade()
                        .is_some_and(|h| h.tasks.borrow().contains_key(&id)))
                })?,
            )?;
            Ok(handle)
        })?,
    )?;

    // secret: environment variables, then <config>/secrets.toml. Never logged.
    let secret = lua.create_table()?;
    secret.set(
        "get",
        lua.create_function(|lua, name: String| {
            let (host, _) = ctx(lua)?;
            Ok(lookup_secret(&host, &name))
        })?,
    )?;
    secret.set(
        "has",
        lua.create_function(|lua, name: String| {
            let (host, _) = ctx(lua)?;
            Ok(lookup_secret(&host, &name).is_some())
        })?,
    )?;
    api.set("secret", secret)?;

    // http: the SSRF-guarded client (http/https only, public addresses unless
    // allow_cidrs opts in, size/time caps from h.api.config http settings).
    let http = lua.create_table()?;
    http.set(
        "request",
        lua.create_async_function(|lua: Lua, o: Table| async move { http_request(&lua, o).await })?,
    )?;
    http.set(
        "get",
        lua.create_async_function(|lua: Lua, (url, o): (String, Option<Table>)| async move {
            let t = o.unwrap_or(lua.create_table()?);
            t.set("url", url)?;
            t.set("method", "GET")?;
            http_request(&lua, t).await
        })?,
    )?;
    http.set(
        "post",
        lua.create_async_function(
            |lua: Lua, (url, body, o): (String, LV, Option<Table>)| async move {
                let t = o.unwrap_or(lua.create_table()?);
                t.set("url", url)?;
                t.set("method", "POST")?;
                t.set("body", body)?;
                http_request(&lua, t).await
            },
        )?,
    )?;
    http.set(
        "fetch",
        lua.create_async_function(|lua: Lua, url: String| async move {
            let (_, reg) = ctx(&lua)?;
            let cfg = reg.config.borrow().http.clone();
            let fut = fetch::fetch(&url, &cfg);
            let r = match current_task() {
                Some(t) => cancellable(&t.cancel, fut)
                    .await
                    .ok_or_else(|| rt_err("cancelled"))?,
                None => fut.await,
            };
            match r {
                Ok(r) => {
                    let t = lua.create_table()?;
                    t.set("url", r.url.clone())?;
                    t.set("status", r.status)?;
                    t.set("content_type", r.content_type.clone())?;
                    t.set("title", r.title.clone())?;
                    let text = crate::tools::truncate_chars(&r.text, cfg.max_chars);
                    t.set("truncated", r.truncated || text.len() < r.text.len())?;
                    t.set("text", text)?;
                    Ok((LV::Table(t), LV::Nil))
                }
                Err(e) => Ok((LV::Nil, LV::String(lua.create_string(format!("{e:#}"))?))),
            }
        })?,
    )?;
    api.set("http", http)
}

/// Returns `(response, nil)` or `(nil, error message)`.
async fn http_request(lua: &Lua, o: Table) -> mlua::Result<(LV, LV)> {
    let (_, reg) = ctx(lua)?;
    let url: String = o.get("url")?;
    let method: String = opt(&o, "method")?.unwrap_or_else(|| "GET".into());
    let method = reqwest::Method::from_bytes(method.to_ascii_uppercase().as_bytes())
        .map_err(|_| rt_err(format!("http: bad method '{method}'")))?;
    let mut headers: Vec<(String, String)> = Vec::new();
    if let Some(h) = opt::<Table>(&o, "headers")? {
        for p in h.pairs::<String, String>() {
            headers.push(p?);
        }
    }
    let timeout = opt::<f64>(&o, "timeout")?.map(|s| Duration::from_secs_f64(s.clamp(0.1, 120.0)));
    let body = match (opt::<LV>(&o, "json")?, opt::<LV>(&o, "body")?) {
        (Some(j @ LV::Table(_)), _) | (_, Some(j @ LV::Table(_))) => {
            if !headers
                .iter()
                .any(|(k, _)| k.eq_ignore_ascii_case("content-type"))
            {
                headers.push(("content-type".into(), "application/json".into()));
            }
            Some(serde_json::to_vec(&to_json(&j)?).map_err(|e| rt_err(e.to_string()))?)
        }
        (_, Some(LV::String(s))) => Some(s.as_bytes().to_vec()),
        (_, None | Some(LV::Nil)) => None,
        (_, Some(other)) => {
            return Err(rt_err(format!(
                "http: body must be a string or table, got {}",
                other.type_name()
            )));
        }
    };
    let cfg = reg.config.borrow().http.clone();
    let fut = fetch::request(
        &url,
        &cfg,
        fetch::RequestOpts {
            method,
            headers: &headers,
            body,
            accept: "application/json, text/*;q=0.9, */*;q=0.5",
            max_time: timeout,
        },
    );
    let res = match current_task() {
        Some(t) => match cancellable(&t.cancel, fut).await {
            Some(r) => r,
            None => return Ok((LV::Nil, LV::String(lua.create_string("cancelled")?))),
        },
        None => fut.await,
    };
    match res {
        Ok(r) => {
            let t = lua.create_table()?;
            t.set("status", r.status)?;
            t.set("ok", (200..300).contains(&r.status))?;
            t.set("url", r.url)?;
            t.set("content_type", r.content_type)?;
            t.set("body", lua.create_string(&r.body)?)?;
            t.set("truncated", r.truncated)?;
            let h = lua.create_table()?;
            for (k, v) in r.headers {
                h.set(k.to_ascii_lowercase(), v)?;
            }
            t.set("headers", h)?;
            Ok((LV::Table(t), LV::Nil))
        }
        Err(e) => Ok((LV::Nil, LV::String(lua.create_string(format!("{e:#}"))?))),
    }
}
