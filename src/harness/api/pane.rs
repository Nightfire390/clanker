//! Layouts, custom panes and floats (`h.api.ui.layout`, `pane`, `float`, ...).
//!
//! Panes are defined in Lua and drawn by the frontend. A Lua pane's `render`
//! runs here, in the harness, as an ordinary scoped Lua task (so the
//! `lua.timeout_ms` slice limit applies); its result is sent to the frontend
//! as plain data ([`PBlock`]s). Renders happen on definition, on resize or
//! focus change, after `on_key`, on the pane's `refresh` events and timer,
//! and on `h.api.ui.refresh(id)`. A render that errors (or overruns its
//! time slice) shows the error in the pane; the UI never waits for Lua.

use crate::harness::front::{Dim, FloatSpec, PBlock, PSpan, UiOp, UiPane};
use crate::harness::host::{Host, Mode};
use crate::harness::vm::{HookDef, Registry, Vm, ctx, opt, rt_err};
use crate::layout::{Dir, LayoutNode, SizeSpec};
use mlua::{Function, Lua, MultiValue, Table, Value as LV};
use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::rc::Rc;
use std::time::Duration;

/// Panes the frontend draws itself; `h.api.ui.pane` may only retitle or
/// re-border them, and layouts place them.
pub const BUILTIN_PANES: &[(&str, &str)] = &[
    ("header", "the status line"),
    ("chats", "the conversation panes (split side by side)"),
    ("input", "the message editor"),
    ("footer", "mode badge, run status and key hints"),
];

pub const BORDERS: &[&str] = &["rounded", "plain", "double", "thick", "ascii", "none"];

/// Most blocks a render may return (lines plus widgets).
const MAX_BLOCKS: usize = 10_000;

/// The harness side of a Lua pane.
pub struct PaneRt {
    pub serial: u64,
    pub render: Option<Function>,
    pub on_key: Option<Function>,
    pub on_event: Option<Function>,
    pub on_close: Option<Function>,
    pub state: Table,
    pub every_ms: Option<u64>,
    pub hooks: Vec<u64>,
    pub size: Cell<(u16, u16)>,
    pub focused: Cell<bool>,
    busy: Cell<bool>,
    dirty: Cell<bool>,
    events: RefCell<VecDeque<(String, MultiValue)>>,
    keys: RefCell<VecDeque<String>>,
}

pub fn valid_id(id: &str) -> bool {
    crate::harness::api::keymap::valid_pane_mode(id)
}

fn is_builtin(id: &str) -> bool {
    BUILTIN_PANES.iter().any(|(n, _)| *n == id)
}

// ----- content -------------------------------------------------------------

fn span(t: &Table) -> mlua::Result<PSpan> {
    let color = |k: &str| -> mlua::Result<Option<String>> {
        let c: Option<String> = opt(t, k)?;
        if let Some(c) = &c {
            crate::theme::parse_color(c).map_err(|e| rt_err(format!("pane span {k}: {e}")))?;
        }
        Ok(c)
    };
    let text = match t.get::<LV>("text")? {
        LV::String(s) => s.to_string_lossy(),
        LV::Nil => String::new(),
        v => v.to_string()?,
    };
    Ok(PSpan {
        text,
        style: opt(t, "style")?.unwrap_or_default(),
        fg: color("fg")?,
        bg: color("bg")?,
        bold: opt(t, "bold")?.unwrap_or(false),
        italic: opt(t, "italic")?.unwrap_or(false),
        underline: opt(t, "underline")?.unwrap_or(false),
        dim: opt(t, "dim")?.unwrap_or(false),
        reverse: opt(t, "reverse")?.unwrap_or(false),
    })
}

fn plain(s: &str) -> Vec<PSpan> {
    vec![PSpan {
        text: s.to_string(),
        ..PSpan::default()
    }]
}

/// One line: a string, a span table `{text=, style=}`, or a list of those.
fn spans(v: LV) -> mlua::Result<Vec<PSpan>> {
    Ok(match v {
        LV::String(s) => plain(&s.to_string_lossy()),
        LV::Table(t) if t.contains_key("text")? => vec![span(&t)?],
        LV::Table(t) => {
            let mut out = vec![];
            for x in t.sequence_values::<LV>() {
                match x? {
                    LV::String(s) => out.extend(plain(&s.to_string_lossy())),
                    LV::Table(t) => out.push(span(&t)?),
                    v => out.extend(plain(&v.to_string()?)),
                }
            }
            out
        }
        LV::Nil => vec![],
        v => plain(&v.to_string()?),
    })
}

fn cell(v: LV) -> mlua::Result<String> {
    Ok(match v {
        LV::String(s) => s.to_string_lossy(),
        LV::Nil => String::new(),
        v => v.to_string()?,
    })
}

fn widget(t: &Table) -> mlua::Result<PBlock> {
    let kind: String = t.get("widget")?;
    let selected = |t: &Table| -> mlua::Result<Option<usize>> {
        Ok(opt::<usize>(t, "selected")?.and_then(|s| s.checked_sub(1)))
    };
    Ok(match kind.as_str() {
        "list" => {
            let mut items = vec![];
            if let Some(it) = opt::<Table>(t, "items")? {
                for x in it.sequence_values::<LV>() {
                    items.push(spans(x?)?);
                }
            }
            PBlock::List {
                items,
                selected: selected(t)?,
            }
        }
        "gauge" | "progress" => {
            let ratio = match opt::<f64>(t, "ratio")? {
                Some(r) => r,
                None => {
                    let v = opt::<f64>(t, "value")?.unwrap_or(0.0);
                    let m = opt::<f64>(t, "max")?.unwrap_or(1.0);
                    if m > 0.0 { v / m } else { 0.0 }
                }
            };
            PBlock::Gauge {
                ratio: if ratio.is_finite() {
                    ratio.clamp(0.0, 1.0)
                } else {
                    0.0
                },
                label: opt(t, "label")?.unwrap_or_default(),
                style: opt(t, "style")?.unwrap_or_default(),
            }
        }
        "table" => {
            let mut header = vec![];
            if let Some(h) = opt::<Table>(t, "header")? {
                for x in h.sequence_values::<LV>() {
                    header.push(cell(x?)?);
                }
            }
            let mut rows = vec![];
            if let Some(r) = opt::<Table>(t, "rows")? {
                for row in r.sequence_values::<Table>() {
                    let mut out = vec![];
                    for x in row?.sequence_values::<LV>() {
                        out.push(cell(x?)?);
                    }
                    rows.push(out);
                }
            }
            PBlock::Table {
                header,
                rows,
                widths: opt::<Vec<u16>>(t, "widths")?.unwrap_or_default(),
                selected: selected(t)?,
            }
        }
        other => {
            return Err(rt_err(format!(
                "unknown pane widget '{other}' (widgets: list, gauge, table)"
            )));
        }
    })
}

fn push_text(out: &mut Vec<PBlock>, s: &str) {
    for l in s.split('\n') {
        out.push(PBlock::Line { spans: plain(l) });
    }
}

/// A render result: nil, a string (lines), a widget table, a span table, or
/// a list whose items are lines (string / span / list of spans) or widgets.
pub fn blocks(v: LV) -> mlua::Result<Vec<PBlock>> {
    let mut out = vec![];
    match v {
        LV::Nil => {}
        LV::String(s) => push_text(&mut out, &s.to_string_lossy()),
        LV::Table(t) if t.contains_key("widget")? => out.push(widget(&t)?),
        LV::Table(t) if t.contains_key("text")? => out.push(PBlock::Line {
            spans: vec![span(&t)?],
        }),
        LV::Table(t) => {
            for x in t.sequence_values::<LV>() {
                match x? {
                    LV::String(s) => push_text(&mut out, &s.to_string_lossy()),
                    LV::Table(t) if t.contains_key("widget")? => out.push(widget(&t)?),
                    v => out.push(PBlock::Line { spans: spans(v)? }),
                }
                if out.len() > MAX_BLOCKS {
                    out.truncate(MAX_BLOCKS);
                    break;
                }
            }
        }
        v => push_text(&mut out, &v.to_string()?),
    }
    Ok(out)
}

// ----- layout trees ----------------------------------------------------------

fn size_value(v: LV, s: &mut SizeSpec) -> mlua::Result<()> {
    match v {
        LV::Integer(n) => s.cells = Some(n.clamp(0, u16::MAX as i64) as u16),
        LV::Number(n) => s.cells = Some(n.clamp(0.0, u16::MAX as f64) as u16),
        LV::String(x) => {
            let x = x.to_string_lossy();
            if x == "auto" {
                s.auto = true;
            } else if let Some(p) = x.strip_suffix('%') {
                s.percent = Some(
                    p.trim()
                        .parse::<u16>()
                        .map_err(|_| {
                            rt_err(format!("layout size '{x}': use n, \"n%\" or \"auto\""))
                        })?
                        .min(100),
                );
            } else {
                return Err(rt_err(format!(
                    "layout size '{x}': use a number of cells, \"n%\" or \"auto\""
                )));
            }
        }
        LV::Nil => {}
        _ => return Err(rt_err("layout size: a number, \"n%\" or \"auto\"")),
    }
    Ok(())
}

fn u16_of(t: &Table, k: &str) -> mlua::Result<Option<u16>> {
    Ok(opt::<f64>(t, k)?.map(|n| n.clamp(0.0, u16::MAX as f64) as u16))
}

/// `{ "col", {pane="header", size=1}, { "row", ... }, fill=2, min=3 }`.
pub fn parse_layout(t: &Table, depth: usize) -> mlua::Result<LayoutNode> {
    if depth > 32 {
        return Err(rt_err("layout: nested too deeply"));
    }
    let mut size = SizeSpec::default();
    size_value(t.get("size")?, &mut size)?;
    if let Some(p) = u16_of(t, "percent")? {
        size.percent = Some(p.min(100));
    }
    size.fill = u16_of(t, "fill")?.or(u16_of(t, "ratio")?);
    size.min = u16_of(t, "min")?;
    size.max = u16_of(t, "max")?;
    if let Some(p) = opt::<String>(t, "pane")? {
        if !valid_id(&p) {
            return Err(rt_err(format!("layout: invalid pane id '{p}'")));
        }
        return Ok(LayoutNode::leaf(&p, size));
    }
    let dir = match t.get::<LV>(1)? {
        LV::String(s) => match s.to_string_lossy().as_str() {
            "row" | "horizontal" | "h" => Dir::Row,
            "col" | "column" | "vertical" | "v" => Dir::Col,
            other => {
                return Err(rt_err(format!(
                    "layout: a split starts with \"row\" or \"col\", not '{other}'"
                )));
            }
        },
        _ => {
            return Err(rt_err(
                "layout: each node is {pane = id, ...} or {\"row\"|\"col\", child, child, ...}",
            ));
        }
    };
    let mut children = vec![];
    for (i, c) in t.sequence_values::<LV>().enumerate().skip(1) {
        match c? {
            LV::Table(c) => children.push(parse_layout(&c, depth + 1)?),
            LV::String(s) => {
                children.push(LayoutNode::leaf(&s.to_string_lossy(), SizeSpec::default()))
            }
            _ => return Err(rt_err(format!("layout: child {i} must be a table"))),
        }
    }
    Ok(LayoutNode::split(dir, children, size))
}

pub fn layout_to_lua(lua: &Lua, n: &LayoutNode) -> mlua::Result<Table> {
    let t = lua.create_table()?;
    let s = &n.size;
    if let Some(c) = s.cells {
        t.set("size", c)?;
    } else if let Some(p) = s.percent {
        t.set("size", format!("{p}%"))?;
    } else if s.auto {
        t.set("size", "auto")?;
    }
    if let Some(v) = s.fill {
        t.set("fill", v)?;
    }
    if let Some(v) = s.min {
        t.set("min", v)?;
    }
    if let Some(v) = s.max {
        t.set("max", v)?;
    }
    if let Some(p) = &n.pane {
        t.set("pane", p.clone())?;
    } else if let Some(d) = n.split {
        t.set(1, if d == Dir::Row { "row" } else { "col" })?;
        for (i, c) in n.children.iter().enumerate() {
            t.set(i + 2, layout_to_lua(lua, c)?)?;
        }
    }
    Ok(t)
}

// ----- rendering --------------------------------------------------------------

fn current(host: &Host, reg: &Registry) -> bool {
    reg.live.get()
        && host
            .current_vm()
            .is_some_and(|v| v.generation == reg.generation)
}

fn ctx_table(lua: &Lua, id: &str, rt: &PaneRt) -> mlua::Result<Table> {
    let c = lua.create_table()?;
    c.set("id", id)?;
    let (w, h) = rt.size.get();
    c.set("width", w)?;
    c.set("height", h)?;
    c.set("focused", rt.focused.get())?;
    c.set("state", rt.state.clone())?;
    Ok(c)
}

async fn render_once(lua: &Lua, id: &str, rt: &PaneRt) -> mlua::Result<Option<Vec<PBlock>>> {
    let keys: Vec<String> = rt.keys.borrow_mut().drain(..).collect();
    for k in keys {
        if let Some(f) = &rt.on_key {
            f.call_async::<LV>((ctx_table(lua, id, rt)?, k)).await?;
        }
    }
    let evs: Vec<(String, MultiValue)> = rt.events.borrow_mut().drain(..).collect();
    for (name, args) in evs {
        if let Some(f) = &rt.on_event {
            let mut a = MultiValue::new();
            a.push_back(LV::Table(ctx_table(lua, id, rt)?));
            a.push_back(LV::String(lua.create_string(&name)?));
            a.extend(args);
            f.call_async::<LV>(a).await?;
        }
    }
    match &rt.render {
        Some(f) => Ok(Some(blocks(
            f.call_async::<LV>(ctx_table(lua, id, rt)?).await?,
        )?)),
        None => Ok(None),
    }
}

/// Queue a render of pane `id` (with an event for `on_event`, if any).
pub fn request(
    host: &Rc<Host>,
    reg: &Rc<Registry>,
    lua: &Lua,
    id: &str,
    ev: Option<(String, MultiValue)>,
) {
    if host.opts.mode != Mode::Tui {
        return;
    }
    let Some(rt) = reg.panes.borrow().get(id).cloned() else {
        return;
    };
    if let Some(e) = ev {
        rt.events.borrow_mut().push_back(e);
    }
    if !current(host, reg) {
        return; // rendered on activation
    }
    if rt.busy.get() {
        rt.dirty.set(true);
        return;
    }
    rt.busy.set(true);
    let (h, r, l, id) = (host.clone(), reg.clone(), lua.clone(), id.to_string());
    host.spawn_scoped(reg.clone(), &format!("pane {id}"), None, None, async move {
        loop {
            rt.dirty.set(false);
            let op = match render_once(&l, &id, &rt).await {
                Ok(Some(blocks)) => Some(UiOp::PaneContent {
                    id: id.clone(),
                    blocks,
                    error: None,
                }),
                Ok(None) => None,
                Err(e) => Some(UiOp::PaneContent {
                    id: id.clone(),
                    blocks: vec![],
                    error: Some(crate::harness::vm::friendly(&e)),
                }),
            };
            // A pane redefined or closed meanwhile drops this result.
            let same = r
                .panes
                .borrow()
                .get(&id)
                .is_some_and(|p| Rc::ptr_eq(p, &rt));
            if let (Some(op), true) = (op, same) {
                h.ui_op(&r, op);
            }
            if !rt.dirty.get() || !same {
                break;
            }
        }
        rt.busy.set(false);
    });
}

fn start_timer(host: &Rc<Host>, reg: &Rc<Registry>, lua: &Lua, id: &str, rt: &Rc<PaneRt>) {
    let Some(ms) = rt.every_ms else { return };
    let (weak, r, l, id, serial) = (
        Rc::downgrade(host),
        reg.clone(),
        lua.clone(),
        id.to_string(),
        rt.serial,
    );
    tokio::task::spawn_local(async move {
        let mut tick = tokio::time::interval(Duration::from_millis(ms));
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        tick.tick().await;
        loop {
            tick.tick().await;
            let Some(h) = weak.upgrade() else { return };
            let alive = r
                .panes
                .borrow()
                .get(&id)
                .is_some_and(|p| p.serial == serial);
            if !alive || !current(&h, &r) || h.shutting_down.get() {
                return;
            }
            request(&h, &r, &l, &id, None);
        }
    });
}

/// The `Embed` op for a transcript pane, read fresh from the run's file.
fn embed_op(host: &Rc<Host>, id: &str, run: &str) -> Option<UiOp> {
    match crate::harness::api::ui::history_op(host, run)? {
        UiOp::History { run, name, events } => Some(UiOp::Embed {
            id: id.to_string(),
            run,
            name,
            events,
        }),
        _ => None,
    }
}

/// A generation became current: render its panes, start their timers and
/// send transcript panes their histories.
pub fn activate(host: &Rc<Host>, vm: &Rc<Vm>) {
    let reg = &vm.reg;
    let defs = reg.ui.borrow().panes.clone();
    for d in &defs {
        if let Some(run) = &d.run {
            if let Some(op) = embed_op(host, &d.id, run) {
                host.ui_op(reg, op);
            }
        }
    }
    let rts: Vec<(String, Rc<PaneRt>)> = reg
        .panes
        .borrow()
        .iter()
        .map(|(k, v)| (k.clone(), v.clone()))
        .collect();
    for (id, rt) in rts {
        start_timer(host, reg, &vm.lua, &id, &rt);
        request(host, reg, &vm.lua, &id, None);
    }
}

fn panes_op(reg: &Registry) -> UiOp {
    UiOp::Panes {
        items: reg.ui.borrow().panes.clone(),
    }
}

fn hidden_op(reg: &Registry) -> UiOp {
    UiOp::Hidden {
        ids: reg.ui.borrow().hidden.clone(),
    }
}

fn layout_op(reg: &Registry) -> UiOp {
    UiOp::Layout {
        tree: reg.ui.borrow().layout.clone(),
    }
}

/// Drop pane `id`'s definition, runtime and refresh hooks.
fn remove(reg: &Registry, id: &str) -> Option<Rc<PaneRt>> {
    reg.ui.borrow_mut().panes.retain(|p| p.id != id);
    let rt = reg.panes.borrow_mut().remove(id);
    if let Some(rt) = &rt {
        reg.hooks.borrow_mut().retain(|h| !rt.hooks.contains(&h.id));
    }
    rt
}

/// Frontend commands for panes.
pub fn handle_key(host: &Rc<Host>, vm: &Rc<Vm>, id: &str, key: String) {
    let Some(rt) = vm.reg.panes.borrow().get(id).cloned() else {
        return;
    };
    if rt.on_key.is_some() {
        rt.keys.borrow_mut().push_back(key);
        request(host, &vm.reg, &vm.lua, id, None);
    }
}

pub fn handle_size(host: &Rc<Host>, vm: &Rc<Vm>, id: &str, w: u16, h: u16, focused: bool) {
    let Some(rt) = vm.reg.panes.borrow().get(id).cloned() else {
        return;
    };
    if rt.size.get() == (w, h) && rt.focused.get() == focused {
        return;
    }
    rt.size.set((w, h));
    rt.focused.set(focused);
    request(host, &vm.reg, &vm.lua, id, None);
}

pub fn handle_closed(host: &Rc<Host>, vm: &Rc<Vm>, id: &str) {
    let rt = remove(&vm.reg, id);
    host.ui_op(&vm.reg, panes_op(&vm.reg));
    if let Some(f) = rt.and_then(|r| r.on_close.clone()) {
        let (h, g) = (host.clone(), vm.generation);
        let label = format!("pane {id} on_close");
        host.spawn_scoped(vm.reg.clone(), &label.clone(), None, None, async move {
            if let Err(e) = f.call_async::<()>(()).await {
                h.lua_error(g, &label, &e);
            }
        });
    }
}

fn border_opt(t: &Table) -> mlua::Result<Option<String>> {
    let b: Option<String> = opt(t, "border")?;
    if let Some(b) = &b {
        if !BORDERS.contains(&b.as_str()) {
            return Err(rt_err(format!(
                "border '{b}': one of {}",
                BORDERS.join(", ")
            )));
        }
    }
    Ok(b)
}

fn dim(t: &Table, k: &str, default: Dim) -> mlua::Result<Dim> {
    Ok(match t.get::<LV>(k)? {
        LV::Nil => default,
        LV::Integer(n) => Dim {
            value: n.clamp(1, u16::MAX as i64) as u16,
            percent: false,
        },
        LV::Number(n) => Dim {
            value: n.clamp(1.0, u16::MAX as f64) as u16,
            percent: false,
        },
        LV::String(s) => {
            let s = s.to_string_lossy();
            let p = s
                .strip_suffix('%')
                .and_then(|p| p.trim().parse::<u16>().ok())
                .ok_or_else(|| rt_err(format!("float {k} '{s}': cells or \"n%\"")))?;
            Dim {
                value: p.clamp(1, 100),
                percent: true,
            }
        }
        _ => return Err(rt_err(format!("float {k}: cells or \"n%\""))),
    })
}

const ANCHORS: &[&str] = &[
    "center",
    "top",
    "bottom",
    "left",
    "right",
    "top_left",
    "top_right",
    "bottom_left",
    "bottom_right",
];

fn float_spec(t: &Table) -> mlua::Result<FloatSpec> {
    let anchor: String = opt(t, "anchor")?.unwrap_or_else(|| "center".into());
    if !ANCHORS.contains(&anchor.as_str()) {
        return Err(rt_err(format!(
            "float anchor '{anchor}': one of {}",
            ANCHORS.join(", ")
        )));
    }
    Ok(FloatSpec {
        width: dim(
            t,
            "width",
            Dim {
                value: 60,
                percent: true,
            },
        )?,
        height: dim(
            t,
            "height",
            Dim {
                value: 50,
                percent: true,
            },
        )?,
        anchor,
        row: opt(t, "row")?.unwrap_or(0),
        col: opt(t, "col")?.unwrap_or(0),
        z: opt(t, "z")?.unwrap_or(50),
        closable: opt(t, "closable")?.unwrap_or(true),
    })
}

/// `h.api.ui.pane{...}` / `h.api.ui.float{...}`.
fn define(lua: &Lua, spec: Table, as_float: bool) -> mlua::Result<String> {
    let (host, reg) = ctx(lua)?;
    let id: String = spec
        .get::<Option<String>>("id")?
        .ok_or_else(|| rt_err("pane: id = \"name\" is required"))?;
    if !valid_id(&id) {
        return Err(rt_err(format!(
            "pane id '{id}': letters, digits, '_', '-' or '.'"
        )));
    }
    let title: String = opt(&spec, "title")?.unwrap_or_default();
    let border = border_opt(&spec)?;
    if is_builtin(&id) {
        if as_float {
            return Err(rt_err(format!(
                "'{id}' is a built-in pane; it cannot float"
            )));
        }
        for k in ["render", "run", "on_key", "on_event", "refresh"] {
            if spec.contains_key(k)? {
                return Err(rt_err(format!(
                    "pane '{id}' is built in: only title and border can be set ({k} given)"
                )));
            }
        }
        remove(&reg, &id);
        reg.ui.borrow_mut().panes.push(UiPane {
            id: id.clone(),
            title,
            kind: "builtin".into(),
            border,
            mode: id.clone(),
            ..UiPane::default()
        });
        host.ui_op(&reg, panes_op(&reg));
        return Ok(id);
    }
    let render: Option<Function> = opt(&spec, "render")?;
    let run = match opt::<LV>(&spec, "run")? {
        Some(v) if !v.is_nil() => {
            Some(crate::harness::api::run::resolve_run(&host, &v)?.id.clone())
        }
        _ => None,
    };
    if render.is_none() && run.is_none() {
        return Err(rt_err(format!(
            "pane '{id}': render = function(ctx) (or run = <run> for a transcript) is required"
        )));
    }
    let mode: String = opt(&spec, "mode")?.unwrap_or_else(|| id.clone());
    if !valid_id(&mode) {
        return Err(rt_err(format!("pane '{id}': invalid mode name '{mode}'")));
    }
    let on_key: Option<Function> = opt(&spec, "on_key")?;
    let float = if as_float {
        Some(float_spec(&spec)?)
    } else {
        match opt::<Table>(&spec, "float")? {
            Some(f) => Some(float_spec(&f)?),
            None => None,
        }
    };
    let focusable: bool = opt(&spec, "focusable")?.unwrap_or(true);
    let (mut every_ms, mut on) = (None, vec![]);
    if let Some(r) = opt::<Table>(&spec, "refresh")? {
        every_ms = opt::<u64>(&r, "every_ms")?.map(|m| m.max(50));
        if let Some(list) = opt::<Vec<String>>(&r, "on")? {
            for e in list {
                if !crate::harness::api::hook::valid_event(&e) {
                    return Err(rt_err(format!("pane '{id}': invalid refresh event '{e}'")));
                }
                on.push(e);
            }
        }
    }
    remove(&reg, &id);
    let mut hooks = vec![];
    for e in on {
        let (idc, evc) = (id.clone(), e.clone());
        let f = lua.create_function(move |lua, args: MultiValue| {
            let (h, r) = ctx(lua)?;
            request(&h, &r, lua, &idc, Some((evc.clone(), args)));
            Ok(())
        })?;
        let hid = reg.next();
        reg.hooks.borrow_mut().push(HookDef {
            id: hid,
            event: e,
            priority: 0,
            fatal: false,
            func: f,
        });
        hooks.push(hid);
    }
    let def = UiPane {
        id: id.clone(),
        title,
        kind: if run.is_some() && render.is_none() {
            "transcript".into()
        } else {
            "lua".into()
        },
        border,
        focusable,
        wrap: opt(&spec, "wrap")?.unwrap_or(false),
        mode,
        run: run.clone(),
        float: float.clone(),
        has_on_key: on_key.is_some(),
    };
    let rt = Rc::new(PaneRt {
        serial: reg.next(),
        render,
        on_key,
        on_event: opt(&spec, "on_event")?,
        on_close: opt(&spec, "on_close")?,
        state: match opt::<Table>(&spec, "state")? {
            Some(t) => t,
            None => lua.create_table()?,
        },
        every_ms,
        hooks,
        size: Cell::new((0, 0)),
        focused: Cell::new(false),
        busy: Cell::new(false),
        dirty: Cell::new(false),
        events: RefCell::new(VecDeque::new()),
        keys: RefCell::new(VecDeque::new()),
    });
    reg.ui.borrow_mut().panes.push(def);
    reg.panes.borrow_mut().insert(id.clone(), rt.clone());
    host.ui_op(&reg, panes_op(&reg));
    if current(&host, &reg) {
        if let Some(run) = &run {
            if let Some(op) = embed_op(&host, &id, run) {
                host.ui_op(&reg, op);
            }
        }
        start_timer(&host, &reg, lua, &id, &rt);
        request(&host, &reg, lua, &id, None);
    }
    let focus: bool = opt(&spec, "focus")?.unwrap_or(float.is_some() && focusable);
    if focus {
        host.ui_op(&reg, UiOp::Focus { id: id.clone() });
    }
    Ok(id)
}

fn close(host: &Rc<Host>, reg: &Rc<Registry>, id: &str) -> bool {
    let rt = remove(reg, id);
    let found = rt.is_some() || is_builtin(id);
    host.ui_op(reg, panes_op(reg));
    if let Some(f) = rt.and_then(|r| r.on_close.clone()) {
        let (h, g) = (host.clone(), reg.generation);
        let label = format!("pane {id} on_close");
        host.spawn_scoped(reg.clone(), &label.clone(), None, None, async move {
            if let Err(e) = f.call_async::<()>(()).await {
                h.lua_error(g, &label, &e);
            }
        });
    }
    found
}

fn known(reg: &Registry, id: &str) -> bool {
    is_builtin(id) || reg.ui.borrow().panes.iter().any(|p| p.id == id)
}

fn set_visible(host: &Rc<Host>, reg: &Registry, id: &str, on: bool) {
    {
        let mut u = reg.ui.borrow_mut();
        u.hidden.retain(|h| h != id);
        if !on {
            u.hidden.push(id.to_string());
        }
    }
    host.ui_op(reg, hidden_op(reg));
}

pub fn install(lua: &Lua, api: &Table) -> mlua::Result<()> {
    let ui: Table = api.get("ui")?;
    ui.set(
        "pane",
        lua.create_function(|lua, spec: Table| define(lua, spec, false))?,
    )?;
    ui.set(
        "float",
        lua.create_function(|lua, spec: Table| define(lua, spec, true))?,
    )?;
    ui.set(
        "close",
        lua.create_function(|lua, id: String| {
            let (host, reg) = ctx(lua)?;
            Ok(close(&host, &reg, &id))
        })?,
    )?;
    ui.set(
        "refresh",
        lua.create_function(|lua, id: Option<String>| {
            let (host, reg) = ctx(lua)?;
            let ids: Vec<String> = match id {
                Some(i) => vec![i],
                None => reg.panes.borrow().keys().cloned().collect(),
            };
            for i in ids {
                request(&host, &reg, lua, &i, None);
            }
            Ok(())
        })?,
    )?;
    ui.set(
        "panes",
        lua.create_function(|lua, ()| {
            let (_, reg) = ctx(lua)?;
            let out = lua.create_table()?;
            let u = reg.ui.borrow();
            let mut n = 0;
            for (id, desc) in BUILTIN_PANES {
                if u.panes.iter().any(|p| p.id == *id) {
                    continue;
                }
                let e = lua.create_table()?;
                e.set("id", *id)?;
                e.set("kind", "builtin")?;
                e.set("title", *desc)?;
                e.set("visible", !u.hidden.iter().any(|h| h == id))?;
                n += 1;
                out.set(n, e)?;
            }
            for p in &u.panes {
                let e = lua.create_table()?;
                e.set("id", p.id.clone())?;
                e.set("kind", p.kind.clone())?;
                e.set("title", p.title.clone())?;
                e.set("mode", p.mode.clone())?;
                e.set("float", p.float.is_some())?;
                e.set("focusable", p.focusable)?;
                e.set("visible", !u.hidden.contains(&p.id))?;
                n += 1;
                out.set(n, e)?;
            }
            Ok(out)
        })?,
    )?;
    ui.set(
        "pane_state",
        lua.create_function(|lua, id: String| {
            let (_, reg) = ctx(lua)?;
            Ok(reg.panes.borrow().get(&id).map(|p| p.state.clone()))
        })?,
    )?;
    ui.set(
        "layout",
        lua.create_function(|lua, tree: Option<Table>| {
            let (host, reg) = ctx(lua)?;
            let node = match tree {
                Some(t) => {
                    let n = parse_layout(&t, 0)?;
                    let ids = n.panes();
                    for (i, a) in ids.iter().enumerate() {
                        if ids[..i].contains(a) {
                            return Err(rt_err(format!("layout: pane '{a}' appears twice")));
                        }
                    }
                    Some(n)
                }
                None => None,
            };
            reg.ui.borrow_mut().layout = node;
            host.ui_op(&reg, layout_op(&reg));
            Ok(())
        })?,
    )?;
    ui.set(
        "get_layout",
        lua.create_function(|lua, ()| {
            let (_, reg) = ctx(lua)?;
            let n = reg
                .ui
                .borrow()
                .layout
                .clone()
                .unwrap_or_else(crate::layout::default_tree);
            layout_to_lua(lua, &n)
        })?,
    )?;
    ui.set(
        "set_visible",
        lua.create_function(|lua, (id, on): (String, bool)| {
            let (host, reg) = ctx(lua)?;
            set_visible(&host, &reg, &id, on);
            Ok(())
        })?,
    )?;
    ui.set(
        "toggle",
        lua.create_function(|lua, id: String| {
            let (host, reg) = ctx(lua)?;
            let on = reg.ui.borrow().hidden.contains(&id);
            set_visible(&host, &reg, &id, on);
            Ok(on)
        })?,
    )?;
    ui.set(
        "visible",
        lua.create_function(|lua, id: String| {
            let (_, reg) = ctx(lua)?;
            Ok(!reg.ui.borrow().hidden.contains(&id))
        })?,
    )?;
    ui.set(
        "resize",
        lua.create_function(|lua, (id, delta): (String, i64)| {
            let (host, reg) = ctx(lua)?;
            let out = {
                let mut u = reg.ui.borrow_mut();
                let tree = u.layout.get_or_insert_with(crate::layout::default_tree);
                let Some(leaf) = tree.find_mut(&id) else {
                    return Err(rt_err(format!("resize: no pane '{id}' in the layout")));
                };
                let s = &mut leaf.size;
                let add = |v: u16, lo: i64, hi: i64| (v as i64 + delta).clamp(lo, hi) as u16;
                if let Some(c) = s.cells {
                    s.cells = Some(add(c, 1, u16::MAX as i64));
                    s.cells.unwrap_or(0)
                } else if let Some(p) = s.percent {
                    s.percent = Some(add(p, 1, 100));
                    s.percent.unwrap_or(0)
                } else if s.auto {
                    return Err(rt_err(format!(
                        "resize: '{id}' is sized \"auto\"; give it a size first"
                    )));
                } else {
                    s.fill = Some(add(s.fill.unwrap_or(1), 1, u16::MAX as i64));
                    s.fill.unwrap_or(1)
                }
            };
            host.ui_op(&reg, layout_op(&reg));
            Ok(out)
        })?,
    )?;
    ui.set(
        "focus",
        lua.create_function(|lua, id: String| {
            let (host, reg) = ctx(lua)?;
            if !(id == "input" || id == "transcript" || known(&reg, &id)) {
                return Err(rt_err(format!(
                    "focus: no pane '{id}' (\"input\", \"transcript\" or a pane id)"
                )));
            }
            host.ui_op(&reg, UiOp::Focus { id });
            Ok(())
        })?,
    )?;
    ui.set(
        "glyphs",
        lua.create_function(|lua, ()| {
            let (_, reg) = ctx(lua)?;
            let ascii = crate::harness::api::keymap::resolved_options(&reg)["glyphs"] == "ascii";
            let t = lua.create_table()?;
            for (name, uni, asc) in crate::glyphs::GLYPHS {
                t.set(*name, if ascii { *asc } else { *uni })?;
            }
            Ok(t)
        })?,
    )?;
    Ok(())
}
