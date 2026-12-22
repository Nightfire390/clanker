//! `h.api.keymap`: Neovim-style key mappings for every editor mode, and the
//! editor options (`h.api.ui.set_option`) that pick standard or Vim editing.
//!
//! Mappings are plain data per VM generation (like the rest of `h.api.ui`),
//! so a reload rebuilds them from scratch. They are registered and validated
//! in every mode (so `--check-config` catches a bad lhs); only the TUI uses
//! them.

use crate::harness::api::ui::BUILTIN_ACTIONS;
use crate::harness::front::{KeyTarget, UiKey, UiOp};
use crate::harness::vm::{Registry, ctx, opt, rt_err};
use crate::keymap::{MODES, notation, parse};
use crate::keys::KeyBinding;
use mlua::{Lua, Table, Value as LV};
use serde_json::{Value, json};

/// Editor options: (name, default, description).
pub const OPTIONS: &[(&str, &str, &str)] = &[
    (
        "editor.mode",
        "standard",
        "\"standard\" (emacs-like, the default) or \"vim\" (modal editing)",
    ),
    (
        "vim.start_mode",
        "normal",
        "mode the Vim editor starts in and returns to after a reply: \"normal\" (default) or \"insert\"",
    ),
    (
        "vim.cmdline_completion",
        "tab",
        "Vim `:` line: \"tab\" (the command menu opens on Tab, like Neovim's wildmenu) or \"auto\" (it shows while you type)",
    ),
    (
        "text.placeholder",
        "(built-in)",
        "the empty input's hint: a string, `false`, or a table keyed by `busy`, `normal`, `insert`, `standard`; `{cmd}` is the command prefix (`:` in Vim, `/` otherwise)",
    ),
    (
        "text.welcome",
        "(built-in)",
        "the help line on the empty-state screen: a string (`{cmd}` supported) or `false` to hide it",
    ),
    (
        "text.hints",
        "(built-in)",
        "key hints: `false` hides them, a list of `{key = \"<C-p>\", desc = \"commands\"}` replaces them (default: the `desc` of your mappings)",
    ),
    (
        "text.badges",
        "(built-in)",
        "mode labels, a table: `normal`, `insert`, `visual`, `v_line`, `v_block`, `command`, `search`, `transcript`, `t_visual`, `t_v_line`, `t_v_block`, `recording` (`{reg}` is the register)",
    ),
    (
        "text.attachment",
        "{name} · {lines} lines · {size}",
        "attachment chip label: `{name}`, `{kind}`, `{lines}`, `{size}`, `{n}` (its number)",
    ),
    (
        "text.server_tool",
        "◆ {label} · {name}{args} · {status}",
        "hosted server-side tool calls in the transcript: a template with `{icon}` (◆), `{label}` (`server`, or `text.server_tool_label`), `{name}`, `{args}` (` (summary)` when known, empty otherwise), `{summary}`, `{status}` and `{kind}`; `false` hides them",
    ),
    (
        "text.server_tool_label",
        "server",
        "the `{label}` in `text.server_tool`, marking a tool call as run on the provider's servers",
    ),
    (
        "attach.paste_threshold",
        "2000",
        "a bracketed paste longer than this many characters becomes an attachment chip (0: never by size)",
    ),
    (
        "attach.paste_lines",
        "40",
        "a bracketed paste with more lines than this becomes an attachment chip (0: never by lines)",
    ),
    (
        "timeoutlen",
        "1000",
        "ms to wait for the next key of an ambiguous or partial mapping",
    ),
    (
        "leader",
        "<Space>",
        "what <leader> expands to in mappings defined after it is set",
    ),
    (
        "which_key",
        "true",
        "show the pending mappings popup while a key sequence is incomplete",
    ),
    (
        "border",
        "rounded",
        "border style of the input, chat panes, custom panes and floats: \"rounded\", \"plain\", \"double\", \"thick\", \"ascii\" or \"none\" (a pane's own `border` wins)",
    ),
    (
        "glyphs",
        "unicode",
        "\"unicode\" or \"ascii\": ASCII stand-ins for box drawing, spinners, markers and arrows everywhere on screen",
    ),
    (
        "clipboard",
        "osc52",
        "where yanks go besides the registers: \"osc52\" (the terminal's system clipboard, works over SSH) or \"none\"",
    ),
];

fn default_value(name: &str) -> Option<Value> {
    OPTIONS.iter().find(|o| o.0 == name).map(|o| match o.0 {
        "timeoutlen" => json!(1000),
        "which_key" => json!(true),
        "attach.paste_threshold" => json!(2000),
        "attach.paste_lines" => json!(40),
        "text.attachment" | "text.server_tool" | "text.server_tool_label" => json!(o.1),
        n if n.starts_with("text.") => Value::Null,
        _ => json!(o.1),
    })
}

/// Validate and normalise an option value.
fn check_option(name: &str, v: &LV) -> Result<Value, String> {
    let bad = |want: &str| Err(format!("option '{name}' must be {want}"));
    match name {
        "editor.mode" => match v.as_string().map(|s| s.to_string_lossy()) {
            Some(s) if s == "vim" => Ok(json!("vim")),
            Some(s) if s == "standard" || s == "emacs" || s == "default" => Ok(json!("standard")),
            _ => bad("\"standard\" or \"vim\""),
        },
        "vim.start_mode" => match v.as_string().map(|s| s.to_string_lossy()) {
            Some(s) if s == "insert" || s == "normal" => Ok(json!(s)),
            _ => bad("\"insert\" or \"normal\""),
        },
        "vim.cmdline_completion" => match v.as_string().map(|s| s.to_string_lossy()) {
            Some(s) if s == "tab" || s == "auto" => Ok(json!(s)),
            _ => bad("\"tab\" or \"auto\""),
        },
        "text.placeholder" | "text.welcome" | "text.hints" | "text.badges" => check_text(name, v),
        "attach.paste_threshold" | "attach.paste_lines" => match v {
            LV::Integer(n) if *n >= 0 => Ok(json!(n)),
            LV::Number(n) if *n >= 0.0 => Ok(json!(*n as i64)),
            _ => bad("a non-negative number (0 disables)"),
        },
        "text.attachment" => match v {
            LV::String(s) => Ok(json!(s.to_string_lossy())),
            _ => bad("a string"),
        },
        "text.server_tool" => match v {
            LV::String(s) => Ok(json!(s.to_string_lossy())),
            LV::Boolean(false) => Ok(json!(false)),
            _ => bad("a template string or false (hide server-side tool calls)"),
        },
        "text.server_tool_label" => match v {
            LV::String(s) => Ok(json!(s.to_string_lossy())),
            _ => bad("a string"),
        },
        "timeoutlen" => match v {
            LV::Integer(n) if (0..=10_000).contains(n) => Ok(json!(n)),
            LV::Number(n) if (0.0..=10_000.0).contains(n) => Ok(json!(*n as i64)),
            _ => bad("a number of milliseconds (0-10000)"),
        },
        "leader" => match v.as_string().map(|s| s.to_string_lossy()) {
            Some(s) => {
                let keys = parse(&s, &[]).map_err(|e| format!("option 'leader': {e}"))?;
                Ok(json!(notation(&keys)))
            }
            None => bad("a key in Vim notation (e.g. \"<Space>\" or \",\")"),
        },
        "which_key" => match v {
            LV::Boolean(b) => Ok(json!(b)),
            _ => bad("a boolean"),
        },
        "border" => match v.as_string().map(|s| s.to_string_lossy()) {
            Some(s) if crate::harness::api::pane::BORDERS.contains(&s.as_str()) => Ok(json!(s)),
            _ => bad("one of rounded, plain, double, thick, ascii, none"),
        },
        "glyphs" => match v.as_string().map(|s| s.to_string_lossy()) {
            Some(s) if s == "unicode" || s == "ascii" => Ok(json!(s)),
            _ => bad("\"unicode\" or \"ascii\""),
        },
        "clipboard" => match v.as_string().map(|s| s.to_string_lossy()) {
            Some(s) if s == "osc52" || s == "none" => Ok(json!(s)),
            _ => bad("\"osc52\" or \"none\""),
        },
        _ => Err(format!(
            "unknown option '{name}' (options: {})",
            OPTIONS.iter().map(|o| o.0).collect::<Vec<_>>().join(", ")
        )),
    }
}

/// `text.*` options: strings, `false`, or (for some) tables of strings.
fn check_text(name: &str, v: &LV) -> Result<Value, String> {
    let json = crate::harness::vm::to_json(v).map_err(|e| format!("option '{name}': {e}"))?;
    let bad = |want: &str| Err(format!("option '{name}' must be {want}"));
    let strs = |m: &serde_json::Map<String, Value>| m.values().all(Value::is_string);
    match (name, &json) {
        (_, Value::Null) => Ok(Value::Null),
        ("text.placeholder", Value::String(_) | Value::Bool(false)) => Ok(json),
        ("text.placeholder", Value::Object(m)) if strs(m) => Ok(json),
        ("text.placeholder", _) => {
            bad("a string, false, or a table of strings (busy, normal, insert, standard)")
        }
        ("text.welcome", Value::String(_) | Value::Bool(false)) => Ok(json),
        ("text.welcome", _) => bad("a string or false"),
        ("text.hints", Value::Bool(false)) => Ok(json),
        ("text.hints", Value::Array(a))
            if a.iter()
                .all(|e| e["key"].is_string() && e["desc"].is_string()) =>
        {
            Ok(json)
        }
        ("text.hints", Value::Object(m)) if m.is_empty() => Ok(json!([])),
        ("text.hints", _) => bad("false or a list of {key = \"...\", desc = \"...\"}"),
        ("text.badges", Value::Object(m)) if strs(m) => Ok(json),
        ("text.badges", Value::Object(m)) if m.is_empty() => Ok(json),
        _ => bad("a table of strings"),
    }
}

/// All options with defaults filled in.
pub fn resolved_options(reg: &Registry) -> Value {
    let ui = reg.ui.borrow();
    let mut m = serde_json::Map::new();
    for (name, _, _) in OPTIONS {
        let v = ui
            .options
            .get(*name)
            .cloned()
            .or_else(|| default_value(name))
            .unwrap_or(Value::Null);
        m.insert((*name).to_string(), v);
    }
    Value::Object(m)
}

pub fn options_op(reg: &Registry) -> UiOp {
    UiOp::Options {
        values: resolved_options(reg),
    }
}

fn leader(reg: &Registry) -> Vec<KeyBinding> {
    let l = resolved_options(reg)["leader"]
        .as_str()
        .unwrap_or("<Space>")
        .to_string();
    parse(&l, &[]).unwrap_or_default()
}

/// Expand a mode spec (`"n"`, `"nv"`, `"*"`, `{"n", "v"}`, `"pane:notes"`)
/// to mode names: single letters, or `pane:<mode>` for one custom pane mode.
fn modes(v: &LV) -> mlua::Result<Vec<String>> {
    let mut specs = vec![];
    match v {
        LV::String(s) => specs.push(s.to_string_lossy()),
        LV::Table(t) => {
            for x in t.sequence_values::<String>() {
                specs.push(x?);
            }
        }
        _ => {
            return Err(rt_err(
                "keymap mode: a string like \"n\", \"nv\", \"*\", \"pane:<mode>\" or a list of modes",
            ));
        }
    }
    let mut out: Vec<String> = vec![];
    let add = |m: String, out: &mut Vec<String>| {
        if !out.contains(&m) {
            out.push(m);
        }
    };
    for s in specs {
        let s = if s.is_empty() { "e".to_string() } else { s };
        if let Some(name) = s.strip_prefix("pane:") {
            if !valid_pane_mode(name) {
                return Err(rt_err(format!(
                    "keymap mode '{s}': a pane mode name is letters, digits, '_', '-' or '.'"
                )));
            }
            add(s.clone(), &mut out);
            continue;
        }
        if let Some((_, c)) = crate::keymap::MODE_NAMES.iter().find(|(n, _)| *n == s) {
            add(c.to_string(), &mut out);
            continue;
        }
        for c in s.chars() {
            let list: Vec<char> = if c == '*' {
                MODES.iter().map(|m| m.0).collect()
            } else if c == 'x' {
                vec!['v']
            } else if MODES.iter().any(|m| m.0 == c) {
                vec![c]
            } else {
                return Err(rt_err(format!(
                    "unknown keymap mode '{c}' (modes: e = standard editor, n/i/v/c = vim normal/insert/visual/command-line, t/T = transcript/transcript visual, p = any custom pane, \"pane:<mode>\" = one pane mode, * = all)"
                )));
            };
            for a in list {
                add(a.to_string(), &mut out);
            }
        }
    }
    if out.is_empty() {
        return Err(rt_err("keymap mode: no modes given"));
    }
    Ok(out)
}

/// A custom pane keymap mode name.
pub fn valid_pane_mode(name: &str) -> bool {
    !name.is_empty()
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.'))
}

fn is_action(s: &str) -> bool {
    BUILTIN_ACTIONS.iter().any(|(n, _)| *n == s)
}

/// Insert or replace (`target` Some) or remove (None) the mapping in `modes`.
pub fn store(
    reg: &Registry,
    modes: &[String],
    lhs: &str,
    entry: Option<(String, KeyTarget, bool)>,
    unique: bool,
) -> mlua::Result<()> {
    let mut u = reg.ui.borrow_mut();
    if unique {
        for m in modes {
            if u.keymaps.iter().any(|k| k.mode == *m && k.key == lhs) {
                return Err(rt_err(format!(
                    "keymap {m} {lhs} already exists (unique = true)"
                )));
            }
        }
    }
    for m in modes {
        let mode = m.clone();
        u.keymaps.retain(|k| !(k.mode == mode && k.key == lhs));
        if let Some((desc, target, remap)) = &entry {
            u.keymaps.push(UiKey {
                mode,
                key: lhs.to_string(),
                desc: desc.clone(),
                target: target.clone(),
                remap: *remap,
            });
        }
    }
    Ok(())
}

fn keymaps_op(reg: &Registry) -> UiOp {
    UiOp::Keymaps {
        items: reg.ui.borrow().keymaps.clone(),
    }
}

fn entry_table(lua: &Lua, k: &UiKey) -> mlua::Result<Table> {
    let e = lua.create_table()?;
    e.set("mode", k.mode.clone())?;
    e.set("lhs", k.key.clone())?;
    e.set("desc", k.desc.clone())?;
    e.set("remap", k.remap)?;
    match &k.target {
        KeyTarget::Builtin(a) => e.set("action", a.clone())?,
        KeyTarget::Keys(s) => e.set("keys", s.clone())?,
        KeyTarget::Lua { .. } => e.set("callback", true)?,
    }
    Ok(e)
}

pub fn install(lua: &Lua, api: &Table) -> mlua::Result<()> {
    let km = lua.create_table()?;
    km.set(
        "set",
        lua.create_function(|lua, (mode, lhs, rhs, o): (LV, String, LV, Option<Table>)| {
            let (host, reg) = ctx(lua)?;
            let ms = modes(&mode)?;
            let keys = parse(&lhs, &leader(&reg)).map_err(|e| rt_err(format!("keymap lhs: {e}")))?;
            let lhs_n = notation(&keys);
            let (desc, remap, unique, as_action) = match &o {
                Some(o) => (
                    opt::<String>(o, "desc")?.unwrap_or_default(),
                    opt::<bool>(o, "remap")?.unwrap_or(false),
                    opt::<bool>(o, "unique")?.unwrap_or(false),
                    opt::<bool>(o, "action")?,
                ),
                None => (String::new(), false, false, None),
            };
            let target = match rhs {
                LV::Function(f) => Some(KeyTarget::Lua {
                    generation: reg.generation,
                    callback: reg.add_callback(f),
                }),
                LV::String(s) => {
                    let s = s.to_string_lossy();
                    match as_action {
                        Some(true) | None if is_action(&s) => Some(KeyTarget::Builtin(s)),
                        Some(true) => {
                            return Err(rt_err(format!(
                                "unknown action '{s}' (actions: {})",
                                BUILTIN_ACTIONS
                                    .iter()
                                    .map(|a| a.0)
                                    .collect::<Vec<_>>()
                                    .join(", ")
                            )));
                        }
                        _ => {
                            let k = parse(&s, &leader(&reg))
                                .map_err(|e| rt_err(format!("keymap rhs: {e}")))?;
                            Some(KeyTarget::Keys(notation(&k)))
                        }
                    }
                }
                LV::Nil | LV::Boolean(false) => None,
                _ => {
                    return Err(rt_err(
                        "keymap rhs: an action name, a key sequence, a function, or nil to unmap",
                    ));
                }
            };
            store(
                &reg,
                &ms,
                &lhs_n,
                target.map(|t| (desc, t, remap)),
                unique,
            )?;
            host.ui_op(&reg, keymaps_op(&reg));
            Ok(())
        })?,
    )?;
    km.set(
        "del",
        lua.create_function(|lua, (mode, lhs): (LV, String)| {
            let (host, reg) = ctx(lua)?;
            let ms = modes(&mode)?;
            let keys =
                parse(&lhs, &leader(&reg)).map_err(|e| rt_err(format!("keymap lhs: {e}")))?;
            let lhs_n = notation(&keys);
            {
                let u = reg.ui.borrow();
                for m in &ms {
                    let mode = m.clone();
                    if !u.keymaps.iter().any(|k| k.mode == mode && k.key == lhs_n) {
                        return Err(rt_err(format!("no mapping {m} {lhs_n}")));
                    }
                }
            }
            store(&reg, &ms, &lhs_n, None, false)?;
            host.ui_op(&reg, keymaps_op(&reg));
            Ok(())
        })?,
    )?;
    km.set(
        "list",
        lua.create_function(|lua, mode: Option<LV>| {
            let (_, reg) = ctx(lua)?;
            let ms = match &mode {
                Some(m) if !m.is_nil() => modes(m)?,
                _ => {
                    let mut all: Vec<String> = MODES.iter().map(|m| m.0.to_string()).collect();
                    for k in reg.ui.borrow().keymaps.iter() {
                        if k.mode.starts_with("pane:") && !all.contains(&k.mode) {
                            all.push(k.mode.clone());
                        }
                    }
                    all
                }
            };
            let t = lua.create_table()?;
            let mut i = 0;
            for k in reg.ui.borrow().keymaps.iter() {
                if ms.contains(&k.mode) {
                    i += 1;
                    t.set(i, entry_table(lua, k)?)?;
                }
            }
            Ok(t)
        })?,
    )?;
    km.set(
        "leader",
        lua.create_function(|lua, ()| {
            let (_, reg) = ctx(lua)?;
            Ok(notation(&leader(&reg)))
        })?,
    )?;
    km.set(
        "actions",
        lua.create_function(|lua, ()| {
            let t = lua.create_table()?;
            for (i, (n, d)) in BUILTIN_ACTIONS.iter().enumerate() {
                let e = lua.create_table()?;
                e.set("name", *n)?;
                e.set("description", *d)?;
                t.set(i + 1, e)?;
            }
            Ok(t)
        })?,
    )?;
    km.set(
        "modes",
        lua.create_function(|lua, ()| {
            let t = lua.create_table()?;
            for (c, d) in MODES {
                t.set(c.to_string(), *d)?;
            }
            Ok(t)
        })?,
    )?;
    api.set("keymap", km)?;

    let ui: Table = api.get("ui")?;
    ui.set(
        "set_option",
        lua.create_function(|lua, (name, v): (String, LV)| {
            let (host, reg) = ctx(lua)?;
            let val = check_option(&name, &v).map_err(rt_err)?;
            reg.ui.borrow_mut().options.insert(name, val);
            host.ui_op(&reg, options_op(&reg));
            Ok(())
        })?,
    )?;
    ui.set(
        "get_option",
        lua.create_function(|lua, name: String| {
            let (_, reg) = ctx(lua)?;
            if default_value(&name).is_none() {
                return Err(rt_err(format!("unknown option '{name}'")));
            }
            let v = resolved_options(&reg)[name.as_str()].clone();
            crate::harness::vm::to_lua(lua, &v)
        })?,
    )?;
    ui.set(
        "options",
        lua.create_function(|lua, ()| {
            let t = lua.create_table()?;
            for (i, (n, d, desc)) in OPTIONS.iter().enumerate() {
                let e = lua.create_table()?;
                e.set("name", *n)?;
                e.set("default", *d)?;
                e.set("description", *desc)?;
                t.set(i + 1, e)?;
            }
            Ok(t)
        })?,
    )?;
    Ok(())
}
