//! `h.api.ui`: drive the frontend (spec Q4). The TUI renders what the config
//! declares here: slash commands, key bindings, themes, the status line,
//! which runs are shown (panes), pickers. In headless and `mcp-serve` modes
//! every function is a harmless no-op and `h.api.ui.available` is false, so
//! one config works everywhere.

use crate::harness::events::read_events;
use crate::harness::front::{
    Completion, FrontEvent, KeyTarget, Level, PickItem, PickSpec, Segment, UiCommand, UiOp,
};
use crate::harness::host::{Host, Mode};
use crate::harness::vm::{Registry, ctx, opt, rt_err, to_json};
use mlua::{Function, Lua, Table, Value as LV};
use serde_json::Value;
use std::rc::Rc;

/// Frontend actions a key or `h.api.ui.action` may name.
pub const BUILTIN_ACTIONS: &[(&str, &str)] = &[
    ("help", "Show keys and commands"),
    ("palette", "Command palette"),
    ("quit", "Quit"),
    ("interrupt", "Interrupt the focused run"),
    ("reload", "Reload the config"),
    ("submit", "Send the input"),
    ("newline", "Insert a newline"),
    ("clear_input", "Clear the input"),
    ("scroll_up", "Scroll up"),
    ("scroll_down", "Scroll down"),
    ("page_up", "Scroll a page up"),
    ("page_down", "Scroll a page down"),
    ("top", "Scroll to the top"),
    ("bottom", "Scroll to the bottom"),
    ("next_pane", "Focus the next pane"),
    ("prev_pane", "Focus the previous pane"),
    ("history_prev", "Previous input"),
    ("history_next", "Next input"),
    ("scroll_up_half", "Scroll half a page up"),
    ("scroll_down_half", "Scroll half a page down"),
    ("keymaps", "Show the key mappings of the current mode"),
    ("normal_mode", "Vim: switch to normal mode"),
    ("insert_mode", "Vim: switch to insert mode"),
    ("cmdline", "Vim: open the : command line"),
    ("noop", "Do nothing (disables a key)"),
    ("paste", "Insert the last yank into the input"),
    (
        "focus_transcript",
        "Give the transcript the keyboard (Vim-style cursor)",
    ),
    ("focus_input", "Give the input box the keyboard"),
    (
        "focus_next",
        "Focus the next pane (input, transcript, custom panes, floats)",
    ),
    ("focus_prev", "Focus the previous pane"),
    ("close_float", "Close the focused (else the topmost) float"),
    (
        "toggle_focus",
        "Switch the keyboard between input and transcript",
    ),
    ("next_message", "Transcript: next message"),
    ("prev_message", "Transcript: previous message"),
    ("next_code_block", "Transcript: next code block"),
    ("prev_code_block", "Transcript: previous code block"),
    ("search_forward", "Transcript: search forward (/)"),
    ("search_backward", "Transcript: search backward (?)"),
    (
        "yank_message",
        "Yank the message at the transcript cursor (else the last one)",
    ),
    (
        "yank_code_block",
        "Yank the code block at the transcript cursor (else the last one)",
    ),
    (
        "preview_attachment",
        "Show the newest pending attachment in the viewer",
    ),
    ("remove_attachment", "Remove the newest pending attachment"),
    ("clear_attachments", "Remove every pending attachment"),
    (
        "open_attachment",
        "Transcript: view the attachment of the message at the cursor (else the newest)",
    ),
];

fn push(host: &Rc<Host>, reg: &Registry, op: UiOp) {
    host.ui_op(reg, op);
}

fn commands_op(reg: &Registry) -> UiOp {
    UiOp::Commands {
        items: reg.ui.borrow().commands.clone(),
    }
}

fn keymaps_op(reg: &Registry) -> UiOp {
    UiOp::Keymaps {
        items: reg.ui.borrow().keymaps.clone(),
    }
}

/// The full UI state of a generation, sent when it becomes current.
pub fn snapshot(reg: &Registry, settings: Value) -> Vec<UiOp> {
    let ui = reg.ui.borrow();
    let mut v = vec![
        UiOp::Themes {
            items: ui.themes.clone(),
        },
        UiOp::Commands {
            items: ui.commands.clone(),
        },
        UiOp::Options {
            values: Value::Null,
        },
        UiOp::Keymaps {
            items: ui.keymaps.clone(),
        },
        UiOp::Status {
            segments: ui.status.clone(),
        },
        UiOp::Settings { value: settings },
        UiOp::Layout {
            tree: ui.layout.clone(),
        },
        UiOp::Panes {
            items: ui.panes.clone(),
        },
        UiOp::Hidden {
            ids: ui.hidden.clone(),
        },
    ];
    if let Some(t) = &ui.theme {
        v.push(UiOp::SetTheme { name: t.clone() });
    }
    drop(ui);
    for op in &mut v {
        if let UiOp::Options { values } = op {
            *values = crate::harness::api::keymap::resolved_options(reg);
        }
    }
    v
}

/// True for ops that only carry state the snapshot already includes.
pub fn is_state_op(op: &UiOp) -> bool {
    matches!(
        op,
        UiOp::Commands { .. }
            | UiOp::Keymaps { .. }
            | UiOp::Options { .. }
            | UiOp::Themes { .. }
            | UiOp::Status { .. }
            | UiOp::Settings { .. }
            | UiOp::SetTheme { .. }
            | UiOp::Layout { .. }
            | UiOp::Panes { .. }
            | UiOp::Hidden { .. }
    )
}

fn segment(v: LV) -> mlua::Result<Segment> {
    Ok(match v {
        LV::String(s) => Segment {
            text: s.to_string_lossy(),
            style: String::new(),
            badge: false,
        },
        LV::Table(t) => Segment {
            text: opt(&t, "text")?.unwrap_or_default(),
            style: opt(&t, "style")?.unwrap_or_default(),
            badge: opt(&t, "badge")?.unwrap_or(false),
        },
        _ => {
            return Err(rt_err(
                "status segment: a string or {text=, style=, badge=}",
            ));
        }
    })
}

fn completions(v: LV) -> mlua::Result<Vec<Completion>> {
    let mut out = vec![];
    if let LV::Table(t) = v {
        for item in t.sequence_values::<LV>() {
            match item? {
                LV::String(s) => out.push(Completion {
                    value: s.to_string_lossy(),
                    hint: String::new(),
                }),
                LV::Table(c) => out.push(Completion {
                    value: c.get::<String>("value")?,
                    hint: opt(&c, "hint")?.unwrap_or_default(),
                }),
                _ => {}
            }
        }
    }
    Ok(out)
}

/// The `History` op for a run, read fresh from its file.
pub fn history_op(host: &Rc<Host>, id: &str) -> Option<UiOp> {
    let m = host.runs_store.meta(id).ok()?;
    let events = host
        .runs_store
        .conversation(id)
        .ok()
        .and_then(|p| read_events(&p).ok())
        .unwrap_or_default();
    Some(UiOp::History {
        run: id.to_string(),
        name: m.name,
        events,
    })
}

/// Show these runs (panes). While the config is still loading the op is
/// queued; histories are read when it is delivered, so none are stale.
pub fn show(host: &Rc<Host>, reg: &Registry, runs: Vec<String>, focus: usize) {
    if host.opts.mode != Mode::Tui {
        return;
    }
    *reg.ui_shown.borrow_mut() = (runs.clone(), focus);
    let live = reg.live.get()
        && host
            .current_vm()
            .is_some_and(|v| v.generation == reg.generation);
    if !live {
        reg.ui.borrow_mut().pending.push(UiOp::Show { runs, focus });
        return;
    }
    for id in &runs {
        if let Some(op) = history_op(host, id) {
            host.emit(FrontEvent::Ui(op));
        }
    }
    host.emit(FrontEvent::Ui(UiOp::Show { runs, focus }));
}

/// Run a completion callback and reply to the frontend.
pub async fn complete(host: Rc<Host>, f: Function, req: u64, prefix: String) {
    let items = match f.call_async::<LV>(prefix).await {
        Ok(v) => completions(v).unwrap_or_default(),
        Err(e) => {
            host.log(
                Level::Warn,
                0,
                &format!("completion: {}", crate::harness::vm::friendly(&e)),
            );
            vec![]
        }
    };
    host.emit(FrontEvent::Completions { req, items });
}

pub fn install(lua: &Lua, api: &Table, host: &Rc<Host>) -> mlua::Result<()> {
    let ui = lua.create_table()?;
    ui.set("available", host.opts.mode == Mode::Tui)?;
    ui.set(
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
    ui.set(
        "command",
        lua.create_function(|lua, spec: Table| {
            let (host, reg) = ctx(lua)?;
            let name: String = spec
                .get::<String>("name")?
                .trim_start_matches('/')
                .to_string();
            if name.is_empty()
                || !name
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
            {
                return Err(rt_err(format!("invalid command name '{name}'")));
            }
            let run: Function = spec.get("run").map_err(|_| {
                rt_err(format!("command '{name}': run = function(arg) is required"))
            })?;
            let (args, dynamic) = match opt::<LV>(&spec, "args")? {
                Some(LV::Function(f)) => (vec![], Some(reg.add_callback(f))),
                Some(v) => (completions(v)?.into_iter().map(|c| c.value).collect(), None),
                None => (vec![], None),
            };
            let cb = reg.add_callback(run);
            let cmd = UiCommand {
                name: name.clone(),
                description: opt(&spec, "description")?.unwrap_or_default(),
                usage: opt(&spec, "usage")?.unwrap_or_default(),
                aliases: opt::<Vec<String>>(&spec, "aliases")?
                    .unwrap_or_default()
                    .into_iter()
                    .map(|a| a.trim_start_matches('/').to_string())
                    .collect(),
                palette: opt::<bool>(&spec, "palette")?.unwrap_or(true),
                args,
                args_callback: dynamic,
                generation: reg.generation,
                callback: cb,
            };
            {
                let mut u = reg.ui.borrow_mut();
                u.commands.retain(|c| c.name != name);
                u.commands.push(cmd);
                u.commands.sort_by(|a, b| a.name.cmp(&b.name));
            }
            push(&host, &reg, commands_op(&reg));
            Ok(())
        })?,
    )?;
    ui.set(
        "command_prefix",
        lua.create_function(|lua, ()| {
            let (_, reg) = ctx(lua)?;
            let vim = crate::harness::api::keymap::resolved_options(&reg)["editor.mode"] == "vim";
            Ok(if vim { ":" } else { "/" })
        })?,
    )?;
    ui.set(
        "remove_command",
        lua.create_function(|lua, name: String| {
            let (host, reg) = ctx(lua)?;
            let n = name.trim_start_matches('/');
            let found = {
                let mut u = reg.ui.borrow_mut();
                let before = u.commands.len();
                u.commands.retain(|c| c.name != n);
                before != u.commands.len()
            };
            push(&host, &reg, commands_op(&reg));
            Ok(found)
        })?,
    )?;
    ui.set(
        "commands",
        lua.create_function(|lua, ()| {
            let (_, reg) = ctx(lua)?;
            let t = lua.create_table()?;
            for (i, c) in reg.ui.borrow().commands.iter().enumerate() {
                let e = lua.create_table()?;
                e.set("name", c.name.clone())?;
                e.set("description", c.description.clone())?;
                e.set("usage", c.usage.clone())?;
                e.set("aliases", c.aliases.clone())?;
                e.set("palette", c.palette)?;
                t.set(i + 1, e)?;
            }
            Ok(t)
        })?,
    )?;
    ui.set(
        "keymap",
        lua.create_function(|lua, (key, target, o): (String, LV, Option<Table>)| {
            // Legacy form ("ctrl+p"): a mapping in every editor mode.
            let (host, reg) = ctx(lua)?;
            let b = crate::keys::parse_key(&key).map_err(rt_err)?;
            let lhs = crate::keymap::notation1(&b);
            let desc: String = match &o {
                Some(o) => opt(o, "desc")?.unwrap_or_default(),
                None => String::new(),
            };
            let target = match target {
                LV::Function(f) => Some(KeyTarget::Lua {
                    generation: reg.generation,
                    callback: reg.add_callback(f),
                }),
                LV::String(s) => {
                    let s = s.to_string_lossy();
                    if !BUILTIN_ACTIONS.iter().any(|(n, _)| *n == s) {
                        return Err(rt_err(format!(
                            "unknown action '{s}' (actions: {})",
                            BUILTIN_ACTIONS
                                .iter()
                                .map(|a| a.0)
                                .collect::<Vec<_>>()
                                .join(", ")
                        )));
                    }
                    Some(KeyTarget::Builtin(s))
                }
                LV::Nil | LV::Boolean(false) => None,
                _ => {
                    return Err(rt_err(
                        "keymap target: a function, an action name, or nil to unbind",
                    ));
                }
            };
            let all: Vec<String> = crate::keymap::MODES
                .iter()
                .map(|m| m.0.to_string())
                .collect();
            crate::harness::api::keymap::store(
                &reg,
                &all,
                &lhs,
                target.map(|t| (desc, t, false)),
                false,
            )?;
            push(&host, &reg, keymaps_op(&reg));
            Ok(())
        })?,
    )?;
    ui.set(
        "theme",
        lua.create_function(|lua, (name, def): (String, Table)| {
            let (host, reg) = ctx(lua)?;
            let v = to_json(&LV::Table(def))?;
            crate::theme::Theme::from_value(&name, &v, &crate::theme::Theme::fallback())
                .map_err(rt_err)?;
            {
                let mut u = reg.ui.borrow_mut();
                u.themes.retain(|(n, _)| *n != name);
                u.themes.push((name, v));
            }
            let items = reg.ui.borrow().themes.clone();
            push(&host, &reg, UiOp::Themes { items });
            Ok(())
        })?,
    )?;
    ui.set(
        "themes",
        lua.create_function(|lua, ()| {
            let (_, reg) = ctx(lua)?;
            let names: Vec<String> = reg
                .ui
                .borrow()
                .themes
                .iter()
                .map(|(n, _)| n.clone())
                .collect();
            Ok(names)
        })?,
    )?;
    ui.set(
        "set_theme",
        lua.create_function(|lua, name: String| {
            let (host, reg) = ctx(lua)?;
            // "default" is the built-in theme, there even when no config defined one.
            if name != "default" && !reg.ui.borrow().themes.iter().any(|(n, _)| *n == name) {
                return Err(rt_err(format!("unknown theme '{name}'")));
            }
            reg.ui.borrow_mut().theme = Some(name.clone());
            push(&host, &reg, UiOp::SetTheme { name });
            Ok(())
        })?,
    )?;
    ui.set(
        "theme_name",
        lua.create_function(|lua, ()| {
            let (_, reg) = ctx(lua)?;
            Ok(reg.ui.borrow().theme.clone())
        })?,
    )?;
    ui.set(
        "status",
        lua.create_function(|lua, segs: Table| {
            let (host, reg) = ctx(lua)?;
            let mut v = vec![];
            for s in segs.sequence_values::<LV>() {
                v.push(segment(s?)?);
            }
            reg.ui.borrow_mut().status = v.clone();
            push(&host, &reg, UiOp::Status { segments: v });
            Ok(())
        })?,
    )?;
    ui.set(
        "notify",
        lua.create_function(|lua, (text, level): (String, Option<String>)| {
            let (host, _) = ctx(lua)?;
            if host.opts.mode == Mode::Tui {
                let level = match level.as_deref() {
                    Some("error") => Level::Error,
                    Some("warn") | Some("warning") => Level::Warn,
                    _ => Level::Info,
                };
                host.emit(FrontEvent::Notify { level, text });
            }
            Ok(())
        })?,
    )?;
    ui.set(
        "view",
        lua.create_function(|lua, o: mlua::Table| {
            let (host, _) = ctx(lua)?;
            let text: mlua::String = o.get("text")?;
            let title: Option<String> = o.get("title")?;
            if host.opts.mode == Mode::Tui {
                host.emit(FrontEvent::Preview {
                    title: title.unwrap_or_default(),
                    text: text.to_string_lossy(),
                });
            }
            Ok(())
        })?,
    )?;
    ui.set(
        "show",
        lua.create_function(|lua, (runs, o): (LV, Option<Table>)| {
            let (host, reg) = ctx(lua)?;
            let list: Vec<LV> = match runs {
                LV::Table(t) if t.raw_len() > 0 => {
                    t.sequence_values::<LV>().collect::<mlua::Result<_>>()?
                }
                other => vec![other],
            };
            let mut ids = vec![];
            for r in list {
                ids.push(crate::harness::api::run::resolve_run(&host, &r)?.id.clone());
            }
            let focus: usize = match &o {
                Some(o) => opt::<usize>(o, "focus")?.unwrap_or(1).max(1) - 1,
                None => 0,
            };
            let focus = focus.min(ids.len().saturating_sub(1));
            show(&host, &reg, ids, focus);
            Ok(())
        })?,
    )?;
    ui.set(
        "shown",
        lua.create_function(|lua, ()| {
            let (_, reg) = ctx(lua)?;
            let (runs, focus) = reg.ui_shown.borrow().clone();
            Ok((runs, focus + 1))
        })?,
    )?;
    ui.set(
        "focused",
        lua.create_function(|lua, ()| {
            let (_, reg) = ctx(lua)?;
            let (runs, focus) = reg.ui_shown.borrow().clone();
            Ok(runs.get(focus).cloned())
        })?,
    )?;
    ui.set(
        "pick",
        lua.create_function(|lua, spec: Table| {
            let (host, reg) = ctx(lua)?;
            let mut items = vec![];
            let it: Table = spec.get("items")?;
            for i in it.sequence_values::<LV>() {
                match i? {
                    LV::String(s) => {
                        let s = s.to_string_lossy();
                        items.push(PickItem {
                            label: s.clone(),
                            hint: String::new(),
                            value: Value::String(s),
                        })
                    }
                    LV::Table(t) => {
                        let label: String = t.get("label")?;
                        let value = match opt::<LV>(&t, "value")? {
                            Some(v) => to_json(&v)?,
                            None => Value::String(label.clone()),
                        };
                        items.push(PickItem {
                            label,
                            hint: opt(&t, "hint")?.unwrap_or_default(),
                            value,
                        })
                    }
                    _ => return Err(rt_err("pick items: strings or {label=, hint=, value=}")),
                }
            }
            let cb = |k: &str| -> mlua::Result<Option<u64>> {
                Ok(opt::<Function>(&spec, k)?.map(|f| reg.add_callback(f)))
            };
            let p = PickSpec {
                title: opt(&spec, "title")?.unwrap_or_default(),
                items,
                current: opt::<usize>(&spec, "current")?.map(|c| c.saturating_sub(1)),
                generation: reg.generation,
                on_select: cb("on_select")?,
                on_preview: cb("on_preview")?,
                on_cancel: cb("on_cancel")?,
                on_delete: cb("on_delete")?,
            };
            push(&host, &reg, UiOp::Pick { spec: p });
            Ok(())
        })?,
    )?;
    ui.set(
        "set_input",
        lua.create_function(|lua, text: String| {
            let (host, reg) = ctx(lua)?;
            push(&host, &reg, UiOp::SetInput { text });
            Ok(())
        })?,
    )?;
    ui.set(
        "action",
        lua.create_function(|lua, name: String| {
            let (host, reg) = ctx(lua)?;
            if !BUILTIN_ACTIONS.iter().any(|(n, _)| *n == name) {
                return Err(rt_err(format!("unknown action '{name}'")));
            }
            push(&host, &reg, UiOp::Action { name });
            Ok(())
        })?,
    )?;
    ui.set(
        "quit",
        lua.create_function(|lua, ()| {
            let (host, reg) = ctx(lua)?;
            push(&host, &reg, UiOp::Quit);
            Ok(())
        })?,
    )?;
    api.set("ui", ui)?;
    Ok(())
}
