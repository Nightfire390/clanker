//! Lua <-> JSON conversion, config deep-merge, and JSON -> Lua source
//! (used by `clanker --init` to translate a legacy config.toml).

use mlua::{Function, Lua, Table, Value as LV};
use serde_json::{Map, Number, Value};

/// Lua functions inside config tables become this marker plus a registry id.
pub const FN_MARK: &str = "\u{1}lua-fn:";
pub const MAX_DEPTH: usize = 64;

pub fn fn_marker(id: usize) -> String {
    format!("{FN_MARK}{id}")
}

#[cfg(test)]
pub fn parse_fn_marker(s: &str) -> Option<usize> {
    s.strip_prefix(FN_MARK)?.parse().ok()
}

/// What an empty Lua table becomes (Lua cannot tell `{}` arrays from maps).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Empty {
    #[cfg_attr(not(test), allow(dead_code))]
    /// Config: `{}` means "nothing here" and never overrides a default.
    Null,
    Object,
}

pub type FnSink<'a> = &'a mut dyn FnMut(&Function) -> mlua::Result<usize>;

pub fn lua_to_json(v: &LV, empty: Empty, on_fn: Option<FnSink>) -> mlua::Result<Value> {
    let mut on_fn = on_fn;
    conv(v, 0, empty, &mut on_fn)
}

fn conv(v: &LV, depth: usize, empty: Empty, on_fn: &mut Option<FnSink>) -> mlua::Result<Value> {
    if depth > MAX_DEPTH {
        return Err(mlua::Error::runtime(format!(
            "table nesting too deep (max {MAX_DEPTH})"
        )));
    }
    Ok(match v {
        LV::Nil => Value::Null,
        LV::Boolean(b) => Value::Bool(*b),
        LV::Integer(i) => Value::from(*i),
        LV::Number(n) => num(*n),
        LV::String(s) => Value::String(s.to_string_lossy()),
        LV::Table(t) => table(t, depth, empty, on_fn)?,
        LV::Function(f) => match on_fn {
            Some(sink) => Value::String(fn_marker(sink(f)?)),
            None => {
                return Err(mlua::Error::runtime(
                    "functions cannot be converted to JSON",
                ));
            }
        },
        other => {
            return Err(mlua::Error::runtime(format!(
                "cannot convert a Lua {} to JSON",
                other.type_name()
            )));
        }
    })
}

fn num(n: f64) -> Value {
    if n.fract() == 0.0 && n.abs() < 9.0e15 {
        Value::from(n as i64)
    } else {
        Number::from_f64(n)
            .map(Value::Number)
            .unwrap_or(Value::Null)
    }
}

fn key_string(k: &LV) -> mlua::Result<String> {
    match k {
        LV::String(s) => Ok(s.to_string_lossy()),
        LV::Integer(i) => Ok(i.to_string()),
        LV::Number(n) => Ok(match num(*n) {
            Value::Number(x) => x.to_string(),
            _ => n.to_string(),
        }),
        LV::Boolean(b) => Ok(b.to_string()),
        other => Err(mlua::Error::runtime(format!(
            "table keys must be strings or numbers, got {}",
            other.type_name()
        ))),
    }
}

fn table(t: &Table, depth: usize, empty: Empty, on_fn: &mut Option<FnSink>) -> mlua::Result<Value> {
    let n = t.raw_len();
    let mut pairs: Vec<(LV, LV)> = Vec::new();
    for p in t.pairs::<LV, LV>() {
        pairs.push(p?);
    }
    if pairs.is_empty() {
        return Ok(match empty {
            Empty::Null => Value::Null,
            Empty::Object => Value::Object(Map::new()),
        });
    }
    if n > 0 && pairs.len() == n {
        let mut arr = Vec::with_capacity(n);
        for i in 1..=n {
            let v: LV = t.raw_get(i)?;
            arr.push(conv(&v, depth + 1, Empty::Object, on_fn)?);
        }
        return Ok(Value::Array(arr));
    }
    let mut map = Map::new();
    for (k, v) in pairs {
        let key = key_string(&k)?;
        map.insert(key, conv(&v, depth + 1, empty, on_fn)?);
    }
    Ok(Value::Object(map))
}

pub fn json_to_lua(lua: &Lua, v: &Value) -> mlua::Result<LV> {
    json_to_lua_depth(lua, v, 0)
}

fn json_to_lua_depth(lua: &Lua, v: &Value, depth: usize) -> mlua::Result<LV> {
    if depth > MAX_DEPTH {
        return Err(mlua::Error::runtime("JSON nesting too deep"));
    }
    Ok(match v {
        Value::Null => LV::Nil,
        Value::Bool(b) => LV::Boolean(*b),
        Value::Number(n) => LV::Number(n.as_f64().unwrap_or(0.0)),
        Value::String(s) => LV::String(lua.create_string(s)?),
        Value::Array(a) => {
            let t = lua.create_table_with_capacity(a.len(), 0)?;
            for (i, x) in a.iter().enumerate() {
                t.raw_set(i + 1, json_to_lua_depth(lua, x, depth + 1)?)?;
            }
            LV::Table(t)
        }
        Value::Object(o) => {
            let t = lua.create_table_with_capacity(0, o.len())?;
            for (k, x) in o {
                t.raw_set(k.as_str(), json_to_lua_depth(lua, x, depth + 1)?)?;
            }
            LV::Table(t)
        }
    })
}

/// Deep-merge `over` into `base`: maps merge recursively, everything else
/// (arrays, scalars) replaces. `null` never overrides. `false` where the
/// default is a table deletes that key (e.g. `providers = { gemini = false }`).
pub fn merge(base: &mut Value, over: Value) {
    match (base, over) {
        (Value::Object(b), Value::Object(o)) => {
            for (k, v) in o {
                match v {
                    Value::Null => {}
                    Value::Bool(false) if b.get(&k).is_some_and(Value::is_object) => {
                        b.remove(&k);
                    }
                    v => match b.get_mut(&k) {
                        Some(slot) if slot.is_object() && v.is_object() => merge(slot, v),
                        _ => {
                            b.insert(k, v);
                        }
                    },
                }
            }
        }
        (b, o) => {
            if !o.is_null() {
                *b = o;
            }
        }
    }
}

/// Remove `null` members recursively so serde defaults apply.
pub fn strip_nulls(v: &mut Value) {
    match v {
        Value::Object(m) => {
            m.retain(|_, x| !x.is_null());
            m.values_mut().for_each(strip_nulls);
        }
        Value::Array(a) => a.iter_mut().for_each(strip_nulls),
        _ => {}
    }
}

#[cfg(test)]
fn is_ident(s: &str) -> bool {
    const KW: &[&str] = &[
        "and", "break", "do", "else", "elseif", "end", "false", "for", "function", "if", "in",
        "local", "nil", "not", "or", "repeat", "return", "then", "true", "until", "while",
        "continue",
    ];
    let mut c = s.chars();
    matches!(c.next(), Some(ch) if ch.is_ascii_alphabetic() || ch == '_')
        && c.all(|ch| ch.is_ascii_alphanumeric() || ch == '_')
        && !KW.contains(&s)
}

#[cfg(test)]
pub fn lua_string(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for ch in s.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\{}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// Render JSON as a Lua table constructor (pretty, 2-space indent).
#[cfg(test)]
pub fn to_lua_source(v: &Value, indent: usize) -> String {
    let pad = "  ".repeat(indent + 1);
    let end = "  ".repeat(indent);
    match v {
        Value::Null => "nil".into(),
        Value::Bool(b) => b.to_string(),
        Value::Number(n) => n.to_string(),
        Value::String(s) => lua_string(s),
        Value::Array(a) if a.is_empty() => "{}".into(),
        Value::Array(a) => {
            let items: Vec<String> = a.iter().map(|x| to_lua_source(x, indent + 1)).collect();
            if items.iter().all(|s| !s.contains('\n'))
                && items.iter().map(|s| s.len()).sum::<usize>() < 70
            {
                format!("{{ {} }}", items.join(", "))
            } else {
                format!("{{\n{pad}{}\n{end}}}", items.join(&format!(",\n{pad}")))
            }
        }
        Value::Object(o) if o.is_empty() => "{}".into(),
        Value::Object(o) => {
            let items: Vec<String> = o
                .iter()
                .map(|(k, x)| {
                    let key = if is_ident(k) {
                        k.clone()
                    } else {
                        format!("[{}]", lua_string(k))
                    };
                    format!("{key} = {}", to_lua_source(x, indent + 1))
                })
                .collect();
            format!("{{\n{pad}{},\n{end}}}", items.join(&format!(",\n{pad}")))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn merge_semantics() {
        let mut base =
            json!({"a": {"x": 1, "y": 2}, "list": [1, 2], "p": {"g": {"k": 1}}, "flag": true});
        merge(
            &mut base,
            json!({"a": {"y": 3, "z": 4}, "list": [9], "p": {"g": false}, "flag": false, "n": null}),
        );
        assert_eq!(
            base,
            json!({"a": {"x": 1, "y": 3, "z": 4}, "list": [9], "p": {}, "flag": false})
        );
    }

    #[test]
    fn lua_tables_convert() {
        let lua = Lua::new();
        let v: LV = lua
            .load(
                r#"return { list = {1, 2.5, "x"}, map = { a = true }, empty = {}, [3] = "three" }"#,
            )
            .eval()
            .unwrap();
        let j = lua_to_json(&v, Empty::Null, None).unwrap();
        assert_eq!(
            j,
            json!({"list": [1, 2.5, "x"], "map": {"a": true}, "empty": null, "3": "three"})
        );
        let j = lua_to_json(&v, Empty::Object, None).unwrap();
        assert_eq!(j["empty"], json!({}));
        let back = json_to_lua(&lua, &j).unwrap();
        assert_eq!(lua_to_json(&back, Empty::Object, None).unwrap(), j);
    }

    #[test]
    fn functions_need_a_sink_and_cycles_are_bounded() {
        let lua = Lua::new();
        let v: LV = lua.load("return { f = function() end }").eval().unwrap();
        assert!(lua_to_json(&v, Empty::Null, None).is_err());
        let mut n = 0;
        let mut sink = |_: &Function| {
            n += 1;
            Ok(7)
        };
        let j = lua_to_json(&v, Empty::Null, Some(&mut sink)).unwrap();
        assert_eq!(parse_fn_marker(j["f"].as_str().unwrap()), Some(7));
        let cyc: LV = lua.load("local t = {} t.self = t return t").eval().unwrap();
        let e = lua_to_json(&cyc, Empty::Null, None)
            .unwrap_err()
            .to_string();
        assert!(e.contains("too deep"), "{e}");
    }

    #[test]
    fn lua_source_round_trips() {
        let v = json!({"default_provider": "x", "providers": {"x": {"kind": "openai", "models": ["a", "b"]}}, "weird key": "q\"\n", "end": 1});
        let src = format!("return {}", to_lua_source(&v, 0));
        let lua = Lua::new();
        let back: LV = lua.load(&src).eval().unwrap();
        assert_eq!(lua_to_json(&back, Empty::Null, None).unwrap(), v);
    }
}
