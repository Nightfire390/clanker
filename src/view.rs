//! Drawing for the terminal frontend ([`crate::tui_app::App`]). Chat lines are
//! pre-wrapped per pane (and cached) so scroll math is exact.

use crate::harness::events::{Event, EventBody};
use crate::harness::front::{FloatSpec, HostCmd, Level, PBlock, PSpan, RunStatus};
use crate::layout::{Dir, default_tree, solve};
use crate::theme::Theme;
use crate::transcript::{Row, RowKind};
use crate::tui_app::{App, Overlay, Pane, PickState, key_desc};
use crate::vim::Mode as VimMode;
use crate::wrap::wrap_line_joined;
use ratatui::Frame;
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, BorderType, Clear, Paragraph};
use unicode_width::UnicodeWidthStr;

pub const SPINNER: [&str; 10] = ["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧", "⠇", "⠏"];

/// The input box's natural height for a width (rows + chips + border).
fn input_height(app: &App, width: u16) -> u16 {
    let bordered = border_style(app, "input") != "none";
    let input_w = (width.saturating_sub(if bordered { 4 } else { 2 })).max(1) as usize;
    let (rows, _, _) = app
        .input
        .layout_window(input_w, app.settings.input_max_rows);
    let chips = chip_lines(app, input_w + 2).len();
    (rows.len().clamp(1, app.settings.input_max_rows) + chips) as u16 + if bordered { 2 } else { 0 }
}

/// The border style for a pane: its own, else the `border` option. Header,
/// footer and the chats region have none unless their pane sets one.
fn border_style(app: &App, id: &str) -> String {
    if let Some(b) = app
        .pane_defs
        .iter()
        .find(|d| d.id == id)
        .and_then(|d| d.border.clone())
    {
        return b;
    }
    match id {
        "header" | "footer" | "chats" => "none".into(),
        _ => global_border(app).to_string(),
    }
}

fn global_border(app: &App) -> &str {
    app.options["border"].as_str().unwrap_or("rounded")
}

/// A block with the given border style ("none": no border).
pub fn border_block(style: &str) -> Block<'static> {
    match style {
        "none" => Block::new(),
        "plain" => Block::bordered().border_type(BorderType::Plain),
        "double" => Block::bordered().border_type(BorderType::Double),
        "thick" => Block::bordered().border_type(BorderType::Thick),
        "ascii" => Block::bordered().border_set(ratatui::symbols::border::Set {
            top_left: "+",
            top_right: "+",
            bottom_left: "+",
            bottom_right: "+",
            vertical_left: "|",
            vertical_right: "|",
            horizontal_top: "-",
            horizontal_bottom: "-",
        }),
        _ => Block::bordered().border_type(BorderType::Rounded),
    }
}

fn pane_title(app: &App, id: &str) -> String {
    app.pane_defs
        .iter()
        .find(|d| d.id == id)
        .map(|d| d.title.clone())
        .unwrap_or_default()
}

/// Draw a built-in pane's optional frame (from its pane definition) and
/// return the area inside it.
fn builtin_frame(f: &mut Frame, app: &App, id: &str, area: Rect) -> Rect {
    let style = border_style(app, id);
    let title = pane_title(app, id);
    if style == "none" && title.is_empty() {
        return area;
    }
    let t = &app.theme;
    let mut block = border_block(&style).border_style(Style::new().fg(t.border));
    if !title.is_empty() {
        block = block.title(Span::styled(format!(" {title} "), Style::new().fg(t.title)));
    }
    let inner = block.inner(area);
    f.render_widget(block, area);
    inner
}

fn is_builtin(id: &str) -> bool {
    matches!(id, "header" | "chats" | "input" | "footer")
}

/// A pane's natural size along `dir` ("auto" sizes).
fn auto_size(app: &App, id: &str, dir: Dir, cross: u16) -> u16 {
    match (id, dir) {
        ("input", Dir::Col) => input_height(app, cross),
        ("header" | "footer", Dir::Col) => 1,
        _ if is_builtin(id) => 20,
        _ => {
            let b = if border_style(app, id) == "none" {
                0
            } else {
                2
            };
            let lines = pane_lines(app, id, cross.saturating_sub(b).max(1));
            match dir {
                Dir::Col => lines.0.len() as u16 + b,
                Dir::Row => lines.0.iter().map(|l| l.width()).max().unwrap_or(0) as u16 + b,
            }
        }
    }
}

pub fn draw(f: &mut Frame, app: &mut App) {
    let area = f.area();
    f.render_widget(Block::new().style(app.theme.base()), area);
    let tree = app.layout.clone().unwrap_or_else(default_tree);
    let rects = {
        let a: &App = app;
        let visible = |id: &str| {
            !a.hidden.iter().any(|h| h == id)
                && (is_builtin(id) || a.pane_defs.iter().any(|d| d.id == id && d.float.is_none()))
        };
        solve(&tree, area, &visible, &mut |id, dir, cross| {
            auto_size(a, id, dir, cross)
        })
    };
    let mut chat_rect = None;
    let mut drawn: Vec<(String, Rect)> = vec![];
    for (id, r) in &rects {
        let r = *r;
        match id.as_str() {
            "header" => {
                let inner = builtin_frame(f, app, "header", r);
                draw_header(f, app, inner);
            }
            "chats" => {
                let inner = builtin_frame(f, app, "chats", r);
                chat_rect = Some(inner);
                draw_panes(f, app, inner);
            }
            "input" => {
                let bordered = border_style(app, "input") != "none";
                let input_w =
                    (r.width.saturating_sub(if bordered { 4 } else { 2 })).max(1) as usize;
                let (rows, cursor, base) = app
                    .input
                    .layout_window(input_w, app.settings.input_max_rows);
                let chips = chip_lines(app, input_w + 2);
                draw_input(f, app, r, &rows, cursor, base, chips);
            }
            "footer" => {
                let inner = builtin_frame(f, app, "footer", r);
                draw_footer(f, app, inner);
            }
            other => {
                let other = other.to_string();
                draw_custom(f, app, &other, r);
            }
        }
        drawn.push((id.clone(), r));
    }
    // Floats, lowest z first (ties: definition order).
    let mut floats: Vec<(i32, usize, String)> = app
        .pane_defs
        .iter()
        .enumerate()
        .filter(|(_, d)| d.float.is_some() && !app.hidden.contains(&d.id))
        .map(|(i, d)| (d.float.as_ref().map_or(0, |fl| fl.z), i, d.id.clone()))
        .collect();
    floats.sort();
    for (_, _, id) in floats {
        let Some(spec) = app
            .pane_defs
            .iter()
            .find(|d| d.id == id)
            .and_then(|d| d.float.clone())
        else {
            continue;
        };
        let r = float_rect(area, &spec);
        f.render_widget(Clear, r);
        f.render_widget(Block::new().style(app.theme.popup()), r);
        draw_custom(f, app, &id, r);
        drawn.push((id, r));
    }
    app.pane_rects = drawn;
    let chat = chat_rect.unwrap_or(area);
    if app.popup.is_some() {
        draw_popup(f, app, chat);
    } else if let Some((pending, items)) = app.which_key() {
        draw_which_key(f, app, chat, &pending, &items);
    }
    match &app.overlay {
        Overlay::None => {}
        Overlay::Help(off) => draw_help(f, area, *off, app),
        Overlay::Pick(p) => draw_picker(f, area, p, &app.theme, global_border(app)),
        Overlay::View(v) => draw_view(f, area, v, &app.theme, global_border(app)),
    }
    if app.options["glyphs"] == "ascii" {
        crate::glyphs::asciify(f.buffer_mut(), app.spinner);
    }
}

/// Where a float goes on a screen of `area`.
pub fn float_rect(area: Rect, s: &FloatSpec) -> Rect {
    let w = s.width.resolve(area.width).clamp(1, area.width.max(1));
    let h = s.height.resolve(area.height).clamp(1, area.height.max(1));
    let (aw, ah) = (area.width as i32, area.height as i32);
    let (w32, h32) = (w as i32, h as i32);
    let (mut x, mut y) = match s.anchor.as_str() {
        "top" => ((aw - w32) / 2, 0),
        "bottom" => ((aw - w32) / 2, ah - h32),
        "left" => (0, (ah - h32) / 2),
        "right" => (aw - w32, (ah - h32) / 2),
        "top_left" => (0, 0),
        "top_right" => (aw - w32, 0),
        "bottom_left" => (0, ah - h32),
        "bottom_right" => (aw - w32, ah - h32),
        _ => ((aw - w32) / 2, (ah - h32) / 2),
    };
    x = (x + s.col).clamp(0, (aw - w32).max(0));
    y = (y + s.row).clamp(0, (ah - h32).max(0));
    Rect {
        x: area.x + x as u16,
        y: area.y + y as u16,
        width: w,
        height: h,
    }
}

fn pspan_style(t: &Theme, s: &PSpan) -> Style {
    let mut st = Style::new().fg(t.fg);
    if !s.style.is_empty() {
        st = st.fg(span_role(t, &s.style));
    }
    if let Some(c) =
        s.fg.as_deref()
            .and_then(|c| crate::theme::parse_color(c).ok())
    {
        st = st.fg(c);
    }
    if let Some(c) =
        s.bg.as_deref()
            .and_then(|c| crate::theme::parse_color(c).ok())
    {
        st = st.bg(c);
    }
    for (on, m) in [
        (s.bold, Modifier::BOLD),
        (s.italic, Modifier::ITALIC),
        (s.underline, Modifier::UNDERLINED),
        (s.dim, Modifier::DIM),
        (s.reverse, Modifier::REVERSED),
    ] {
        if on {
            st = st.add_modifier(m);
        }
    }
    st
}

fn span_role(t: &Theme, name: &str) -> Color {
    match name {
        "muted" | "dim" | "accent" | "success" | "ok" | "warning" | "warn" | "error" | "user"
        | "assistant" | "tool" | "strong" => role(t, name),
        other => t.get_role(other).unwrap_or(t.fg),
    }
}

fn pline(t: &Theme, spans: &[PSpan]) -> Line<'static> {
    Line::from(
        spans
            .iter()
            .map(|s| Span::styled(s.text.clone(), pspan_style(t, s)))
            .collect::<Vec<_>>(),
    )
}

fn cut(s: &str, w: usize) -> String {
    let mut out = String::new();
    let mut used = 0;
    for c in s.chars() {
        let cw = unicode_width::UnicodeWidthChar::width(c).unwrap_or(0);
        if used + cw > w {
            break;
        }
        used += cw;
        out.push(c);
    }
    out
}

/// A Lua pane's content as lines for `width`, and the line to keep in view
/// (a list's or table's selection).
fn pane_lines(app: &App, id: &str, width: u16) -> (Vec<Line<'static>>, Option<usize>) {
    let t = &app.theme;
    let mut out: Vec<Line<'static>> = vec![];
    let mut keep = None;
    let Some(v) = app.pane_content.get(id) else {
        return (out, None);
    };
    if let Some(e) = &v.error {
        out.push(Line::from(Span::styled(
            "render error:",
            Style::new().fg(t.error).add_modifier(Modifier::BOLD),
        )));
        for l in e.lines() {
            for w in wrap_line_joined(l, width.max(10) as usize) {
                out.push(Line::from(Span::styled(w.0, Style::new().fg(t.error))));
            }
        }
        return (out, None);
    }
    let w = width as usize;
    for b in &v.blocks {
        match b {
            PBlock::Line { spans } => out.push(pline(t, spans)),
            PBlock::List { items, selected } => {
                for (i, it) in items.iter().enumerate() {
                    let sel = *selected == Some(i);
                    let mut l = pline(t, it);
                    if sel {
                        keep = Some(out.len());
                        l.spans
                            .insert(0, Span::styled("▸ ", Style::new().fg(t.accent)));
                        let w = l.width();
                        if w < width as usize {
                            l.spans.push(Span::raw(" ".repeat(width as usize - w)));
                        }
                        l = l.patch_style(t.selection());
                    } else {
                        l.spans.insert(0, Span::raw("  "));
                    }
                    out.push(l);
                }
            }
            PBlock::Gauge {
                ratio,
                label,
                style,
            } => {
                let pct = format!(" {:>3.0}%", ratio * 100.0);
                let lab = if label.is_empty() {
                    String::new()
                } else {
                    format!("{label} ")
                };
                let bar_w = w.saturating_sub(lab.width() + pct.width()).max(1);
                let full = ((bar_w as f64) * ratio).round() as usize;
                let c = if style.is_empty() {
                    if *ratio >= 0.9 {
                        t.error
                    } else if *ratio >= 0.7 {
                        t.warning
                    } else {
                        t.success
                    }
                } else {
                    span_role(t, style)
                };
                out.push(Line::from(vec![
                    Span::styled(lab, Style::new().fg(t.fg)),
                    Span::styled("█".repeat(full.min(bar_w)), Style::new().fg(c)),
                    Span::styled(
                        "░".repeat(bar_w - full.min(bar_w)),
                        Style::new().fg(t.muted),
                    ),
                    Span::styled(pct, Style::new().fg(t.muted)),
                ]));
            }
            PBlock::Table {
                header,
                rows,
                widths,
                selected,
            } => {
                let cols = header
                    .len()
                    .max(rows.iter().map(Vec::len).max().unwrap_or(0));
                let mut cw: Vec<usize> = (0..cols)
                    .map(|c| {
                        widths.get(c).map(|w| *w as usize).unwrap_or_else(|| {
                            header
                                .get(c)
                                .map_or(0, |h| h.width())
                                .max(
                                    rows.iter()
                                        .filter_map(|r| r.get(c))
                                        .map(|x| x.width())
                                        .max()
                                        .unwrap_or(0),
                                )
                                .min(40)
                        })
                    })
                    .collect();
                // The last column takes what is left.
                let used: usize = cw.iter().sum::<usize>() + cols.saturating_sub(1) * 2;
                if let Some(last) = cw.last_mut() {
                    if used > w {
                        *last = last.saturating_sub(used - w);
                    }
                }
                let fmt = |cells: &[String]| -> String {
                    let mut line = String::new();
                    for (c, wd) in cw.iter().enumerate() {
                        let x = cells.get(c).map_or("", |s| s.as_str());
                        let x = cut(x, *wd);
                        line.push_str(&x);
                        if c + 1 < cols {
                            line.push_str(&" ".repeat(wd - x.width() + 2));
                        }
                    }
                    line
                };
                if !header.is_empty() {
                    out.push(Line::from(Span::styled(
                        fmt(header),
                        Style::new().fg(t.text_strong).add_modifier(Modifier::BOLD),
                    )));
                }
                for (i, r) in rows.iter().enumerate() {
                    if *selected == Some(i) {
                        keep = Some(out.len());
                        let mut x = fmt(r);
                        if x.width() < w {
                            x.push_str(&" ".repeat(w - x.width()));
                        }
                        out.push(Line::from(Span::styled(x, t.selection())));
                    } else {
                        out.push(Line::from(Span::styled(fmt(r), Style::new().fg(t.fg))));
                    }
                }
            }
        }
    }
    (out, keep)
}

/// How hosted server-side tool calls are drawn (`text.server_tool`,
/// `text.server_tool_label`).
#[derive(Debug, Clone, PartialEq)]
pub struct ServerToolStyle {
    /// Template, or None to hide them.
    pub template: Option<String>,
    pub label: String,
}

impl Default for ServerToolStyle {
    fn default() -> Self {
        Self {
            template: Some("◆ {label} · {name}{args} · {status}".into()),
            label: "server".into(),
        }
    }
}

impl ServerToolStyle {
    pub fn from_options(o: &serde_json::Value) -> Self {
        let d = Self::default();
        let template = match &o["text.server_tool"] {
            serde_json::Value::Bool(false) => None,
            serde_json::Value::String(s) => Some(s.clone()),
            _ => d.template,
        };
        let label = o["text.server_tool_label"]
            .as_str()
            .map(str::to_string)
            .unwrap_or(d.label);
        Self { template, label }
    }

    fn key(&self) -> String {
        format!("{:?}|{}", self.template, self.label)
    }
}

/// Fill a `text.server_tool` template.
pub fn server_tool_line(
    tpl: &str,
    label: &str,
    name: &str,
    summary: &str,
    status: &str,
    kind: &str,
) -> String {
    let args = if summary.is_empty() {
        String::new()
    } else {
        format!(" ({summary})")
    };
    tpl.replace("{icon}", "◆")
        .replace("{label}", label)
        .replace("{name}", name)
        .replace("{args}", &args)
        .replace("{summary}", summary)
        .replace("{status}", status)
        .replace("{kind}", kind)
}

/// Draw a custom pane or float (Lua or transcript) in `r`.
fn draw_custom(f: &mut Frame, app: &mut App, id: &str, r: Rect) {
    let Some(def) = app.pane_defs.iter().find(|d| d.id == id).cloned() else {
        return;
    };
    let focused = app.pane_focus.as_deref() == Some(id) && matches!(app.overlay, Overlay::None);
    let t = app.theme.clone();
    let style = border_style(app, id);
    let mut title = def.title.clone();
    if def.kind == "transcript" && title.is_empty() {
        title = app
            .embeds
            .get(id)
            .map(|p| p.name.clone())
            .unwrap_or_default();
    }
    let mut block = border_block(&style).border_style(Style::new().fg(if focused {
        t.border_focus
    } else {
        t.border
    }));
    if !title.is_empty() {
        block = block.title(Span::styled(
            format!(" {title} "),
            Style::new().fg(if focused { t.title_focus } else { t.title }),
        ));
    }
    let inner = block.inner(r);
    f.render_widget(block, r);
    if def.kind == "transcript" {
        let spin = SPINNER[app.spinner % SPINNER.len()];
        let preview = app.settings.tool_preview_lines;
        let server = ServerToolStyle::from_options(&app.options);
        if let Some(p) = app.embeds.get_mut(id) {
            let empty = vec![Line::from(Span::styled(
                "  (no messages yet)",
                Style::new().fg(t.muted),
            ))];
            draw_chat(f, p, inner, &t, preview, &server, spin, false, &empty);
        }
        return;
    }
    let size = (inner.width, inner.height, focused);
    if app.pane_sizes.get(id) != Some(&size) {
        app.pane_sizes.insert(id.to_string(), size);
        app.send(HostCmd::PaneSize {
            id: id.to_string(),
            width: inner.width,
            height: inner.height,
            focused,
        });
    }
    let (mut lines, keep) = pane_lines(app, id, inner.width);
    if !app.pane_content.contains_key(id) {
        lines = vec![Line::from(Span::styled("…", Style::new().fg(t.muted)))];
    }
    let h = inner.height as usize;
    let (total, wrap) = if def.wrap {
        let n: usize = lines
            .iter()
            .map(|l| l.width().max(1).div_ceil(inner.width.max(1) as usize))
            .sum();
        (n, true)
    } else {
        (lines.len(), false)
    };
    let v = app.pane_content.entry(id.to_string()).or_default();
    let max_top = total.saturating_sub(h);
    if let Some(k) = keep.filter(|_| !wrap) {
        if k < v.scroll {
            v.scroll = k;
        } else if k >= v.scroll + h {
            v.scroll = k + 1 - h.max(1);
        }
    }
    v.scroll = v.scroll.min(max_top);
    let mut p = Paragraph::new(lines).scroll((v.scroll as u16, 0));
    if wrap {
        p = p.wrap(ratatui::widgets::Wrap { trim: false });
    }
    f.render_widget(p, inner);
}

/// "4.7 KB"-style sizes.
pub fn human_size(n: usize) -> String {
    if n < 1024 {
        format!("{n} B")
    } else if n < 1024 * 1024 {
        format!("{:.1} KB", n as f64 / 1024.0)
    } else {
        format!("{:.1} MB", n as f64 / 1024.0 / 1024.0)
    }
}

/// "4,812".
pub fn thousands(n: usize) -> String {
    let s = n.to_string();
    let mut out = String::new();
    for (i, c) in s.chars().enumerate() {
        if i > 0 && (s.len() - i) % 3 == 0 {
            out.push(',');
        }
        out.push(c);
    }
    out
}

/// An attachment label from the `text.attachment` template.
pub fn attachment_label(
    tpl: &str,
    n: usize,
    kind: &str,
    name: &str,
    lines: usize,
    size: usize,
) -> String {
    tpl.replace("{name}", name)
        .replace("{kind}", kind)
        .replace("{lines}", &thousands(lines))
        .replace("{size}", &human_size(size))
        .replace("{n}", &n.to_string())
}

/// The chip rows shown above the draft (at most 4; then "+ n more").
fn chip_lines(app: &App, width: usize) -> Vec<Line<'static>> {
    let t = &app.theme;
    let n = app.attachments.len();
    if n == 0 {
        return vec![];
    }
    let tpl = app.options["text.attachment"]
        .as_str()
        .unwrap_or("{name} · {lines} lines · {size}")
        .to_string();
    let shown = if n > 4 { 3 } else { n };
    let mut out: Vec<Line<'static>> = app.attachments[..shown]
        .iter()
        .enumerate()
        .map(|(i, a)| {
            let label = attachment_label(&tpl, i + 1, &a.kind, &a.name, a.lines, a.size);
            let label: String = label.chars().take(width.saturating_sub(4)).collect();
            Line::from(vec![
                Span::styled("▤ ", Style::new().fg(t.accent)),
                Span::styled(label, Style::new().fg(t.text_strong).bg(t.selection_bg)),
            ])
        })
        .collect();
    if n > shown {
        out.push(Line::from(Span::styled(
            format!("  + {} more attachments", n - shown),
            Style::new().fg(t.muted),
        )));
    }
    out
}

/// The read-only text viewer (attachment previews).
fn draw_view(f: &mut Frame, area: Rect, v: &crate::tui_app::TextView, t: &Theme, b: &str) {
    let r = Rect {
        x: area.x + 2,
        y: area.y + 1,
        width: area.width.saturating_sub(4),
        height: area.height.saturating_sub(2),
    };
    f.render_widget(Clear, r);
    let block = border_block(b)
        .border_style(Style::new().fg(t.border_focus))
        .title(Span::styled(
            format!(" {} ", v.title),
            Style::new().fg(t.accent).add_modifier(Modifier::BOLD),
        ))
        .title_bottom(Span::styled(
            format!(
                " {}-{} of {} lines · j/k PgUp/PgDn g/G scroll · y yank · q close ",
                (v.offset + 1).min(v.lines.len()),
                (v.offset + r.height.saturating_sub(2) as usize).min(v.lines.len()),
                thousands(v.lines.len())
            ),
            Style::new().fg(t.muted),
        ))
        .style(t.base());
    let inner = block.inner(r);
    f.render_widget(block, r);
    let h = inner.height as usize;
    let w = inner.width as usize;
    let lines: Vec<Line> = v
        .lines
        .iter()
        .skip(v.offset)
        .take(h)
        .map(|l| Line::styled(l.chars().take(w).collect::<String>(), Style::new().fg(t.fg)))
        .collect();
    f.render_widget(Paragraph::new(lines), inner);
}

fn role(t: &Theme, name: &str) -> Color {
    match name {
        "accent" => t.accent,
        "muted" | "dim" => t.muted,
        "success" | "ok" => t.success,
        "warning" | "warn" => t.warning,
        "error" => t.error,
        "user" => t.user,
        "assistant" => t.assistant,
        "tool" => t.tool,
        "strong" => t.text_strong,
        _ => t.header_fg,
    }
}

fn draw_header(f: &mut Frame, app: &App, area: Rect) {
    let t = &app.theme;
    let base = Style::new().bg(t.header_bg).fg(t.header_fg);
    let mut spans = vec![Span::styled(" ", base)];
    if app.status.is_empty() {
        spans.push(Span::styled(
            "clanker",
            base.add_modifier(Modifier::BOLD).fg(t.accent),
        ));
    }
    for (i, s) in app.status.iter().enumerate() {
        if i > 0 {
            spans.push(Span::styled(" │ ", base.fg(t.muted)));
        }
        let st = if s.badge {
            Style::new()
                .bg(role(t, &s.style))
                .fg(t.accent_fg)
                .add_modifier(Modifier::BOLD)
        } else if s.style.is_empty() {
            base
        } else {
            base.fg(role(t, &s.style))
        };
        let text = if s.badge {
            format!(" {} ", s.text)
        } else {
            s.text.clone()
        };
        spans.push(Span::styled(text, st));
    }
    f.render_widget(Block::new().style(base), area);
    // One column of padding on the left already; keep one on the right too.
    let text = Rect {
        width: area.width.saturating_sub(1),
        ..area
    };
    f.render_widget(Paragraph::new(Line::from(spans)).style(base), text);
}

fn draw_panes(f: &mut Frame, app: &mut App, area: Rect) {
    app.chat_height = area.height as usize;
    if app.panes.is_empty() {
        let lines = welcome(app, area);
        f.render_widget(Paragraph::new(lines), area);
        return;
    }
    let n = app.panes.len();
    let multi = n > 1;
    let gb = global_border(app).to_string();
    let areas = Layout::horizontal(vec![Constraint::Ratio(1, n as u32); n]).split(area);
    let spin = SPINNER[app.spinner % SPINNER.len()];
    let tfocus = app.transcript_focused() && matches!(app.overlay, Overlay::None);
    for i in 0..n {
        let focused = i == app.focus;
        let theme = app.theme.clone();
        let preview = app.settings.tool_preview_lines;
        let server = ServerToolStyle::from_options(&app.options);
        let cursor_here = tfocus && focused;
        let inner = if multi {
            let title = format!(
                " {} {} ",
                status_icon(app.panes[i].status, spin),
                app.panes[i].name
            );
            let block = border_block(&gb)
                .border_style(Style::new().fg(if cursor_here {
                    theme.mode_transcript
                } else if focused {
                    theme.border_focus
                } else {
                    theme.border
                }))
                .title(Span::styled(
                    title,
                    Style::new().fg(if focused { theme.accent } else { theme.muted }),
                ));
            let inner = block.inner(areas[i]);
            f.render_widget(block, areas[i]);
            inner
        } else {
            areas[i]
        };
        // Built for the pane's actual inner area, so a bordered multi-pane
        // layout wraps and centers the welcome block inside its border.
        let welcome_lines = welcome(app, inner);
        let p = &mut app.panes[i];
        draw_chat(
            f,
            p,
            inner,
            &theme,
            preview,
            &server,
            spin,
            cursor_here,
            &welcome_lines,
        );
    }
}

/// Draw one conversation (a chat pane or a transcript pane) in `inner`.
#[allow(clippy::too_many_arguments)]
fn draw_chat(
    f: &mut Frame,
    p: &mut Pane,
    inner: Rect,
    theme: &Theme,
    preview: usize,
    server: &ServerToolStyle,
    spin: &str,
    cursor_here: bool,
    welcome_lines: &[Line<'static>],
) {
    // Transcript rows start with a 2-column indent; keep 2 columns free on
    // the right as well.
    let width = inner.width.saturating_sub(2).max(10) as usize;
    let has = p.events.iter().any(visible) || p.streaming.is_some();
    let total = if has {
        layout_pane(p, width, theme, preview, server, spin);
        p.cache.as_ref().expect("cache").out.len() + p.stream.len()
    } else {
        p.stream = Out::default();
        welcome_lines.len()
    };
    let h = inner.height as usize;
    let max_top = total.saturating_sub(h);
    p.scroll = p.scroll.min(max_top);
    let mut start = total.saturating_sub(h + p.scroll);
    if cursor_here && has {
        let ts = &mut p.ts;
        let doc = crate::transcript::Doc {
            a: &p.cache.as_ref().expect("cache").out.rows,
            b: &p.stream.rows,
        };
        if ts.width != width {
            if ts.width != 0 {
                ts.reanchor(&doc);
            }
            ts.width = width;
        }
        ts.clamp(&doc);
        // While the transcript has the cursor the view stays put (no
        // following the stream) and always shows the cursor.
        start = ts.top.min(max_top);
        if ts.row < start {
            start = ts.row;
        } else if ts.row >= start + h {
            start = ts.row + 1 - h.max(1);
        }
        ts.top = start;
        ts.h = h;
        p.scroll = total.saturating_sub(h + start);
    } else {
        p.ts.top = start;
        p.ts.h = h;
        if p.ts.width != width && has {
            let doc = crate::transcript::Doc {
                a: &p.cache.as_ref().expect("cache").out.rows,
                b: &p.stream.rows,
            };
            if p.ts.width != 0 {
                p.ts.reanchor(&doc);
            }
            p.ts.width = width;
        }
    }
    let end = (start + h).min(total);
    // Only the visible rows are copied out of the cache.
    let mut lines: Vec<Line<'static>> = if has {
        let a = &p.cache.as_ref().expect("cache").out.lines;
        (start..end)
            .map(|i| match a.get(i) {
                Some(l) => l.clone(),
                None => p.stream.lines[i - a.len()].clone(),
            })
            .collect()
    } else {
        welcome_lines[start..end].to_vec()
    };
    if has {
        let rows = crate::transcript::Doc {
            a: &p.cache.as_ref().expect("cache").out.rows,
            b: &p.stream.rows,
        };
        decorate(&mut lines[..], start, &rows, &p.ts, cursor_here, theme);
    }
    f.render_widget(Paragraph::new(lines), inner);
    if p.scroll > 0 {
        let tag = if cursor_here {
            format!(" ↓ {} more · G ", p.scroll)
        } else {
            format!(" ↑ {} more · PgDn ", p.scroll)
        };
        let w = tag.width() as u16;
        let r = Rect {
            x: inner.right().saturating_sub(w + 1),
            y: inner.bottom().saturating_sub(1),
            width: w.min(inner.width),
            height: 1,
        };
        f.render_widget(
            Paragraph::new(Span::styled(
                tag,
                Style::new().fg(theme.accent_fg).bg(theme.accent),
            )),
            r,
        );
    }
}

/// Restyle chars `[from, to)` of a line (counted over all its spans).
fn patch(line: &mut Line<'static>, from: usize, to: usize, f: &dyn Fn(Style) -> Style) {
    if from >= to {
        return;
    }
    let mut out: Vec<Span<'static>> = Vec::with_capacity(line.spans.len() + 2);
    let mut pos = 0usize;
    for sp in line.spans.drain(..) {
        let n = sp.content.chars().count();
        let (a, b) = (from.max(pos).min(pos + n), to.min(pos + n).max(pos));
        if a >= b {
            out.push(sp);
        } else {
            let chars: Vec<char> = sp.content.chars().collect();
            let (x, y) = (a - pos, b - pos);
            let seg = |s: usize, e: usize| chars[s..e].iter().collect::<String>();
            if x > 0 {
                out.push(Span::styled(seg(0, x), sp.style));
            }
            out.push(Span::styled(seg(x, y), f(sp.style)));
            if y < n {
                out.push(Span::styled(seg(y, n), sp.style));
            }
        }
        pos += n;
    }
    // A selected empty row shows as one highlighted cell.
    if to > pos && from >= pos {
        out.push(Span::styled(" ", f(Style::new())));
    }
    line.spans = out;
}

/// Cursor line, visual selection and search matches on the visible rows.
fn decorate(
    lines: &mut [Line<'static>],
    start: usize,
    doc: &crate::transcript::Doc,
    ts: &crate::transcript::TState,
    cursor: bool,
    t: &Theme,
) {
    use crate::transcript::{VKind, find_all};
    let sel = if cursor { ts.selection() } else { None };
    let pat = ts.hl_pattern();
    let sel_style = t.selection();
    let search = |s: Style| {
        if t.mono {
            s.add_modifier(Modifier::REVERSED)
        } else {
            s.fg(t.accent_fg).bg(t.search_match)
        }
    };
    for (i, line) in lines.iter_mut().enumerate() {
        let r = start + i;
        if r >= doc.len() {
            break;
        }
        let row = doc.row(r);
        let len = row.len();
        if let Some((p, word)) = pat {
            for (a, b) in find_all(&row.text, p, word) {
                patch(line, row.chrome + a, row.chrome + b, &search);
            }
        }
        if let Some(s) = sel {
            if (s.r1..=s.r2).contains(&r) {
                let (a, b) = match s.kind {
                    VKind::Line => (0, len.max(1)),
                    VKind::Block => (s.c1, (s.c2 + 1).min(len.max(s.c1 + 1))),
                    VKind::Char => (
                        if r == s.r1 { s.c1 } else { 0 },
                        if r == s.r2 { s.c2 + 1 } else { len.max(1) },
                    ),
                };
                patch(line, row.chrome + a, row.chrome + b, &|_| sel_style);
            }
        }
        if cursor && r == ts.row {
            // The cursor line (over code backgrounds too) and the cursor
            // cell, drawn by us so it shows in every terminal.
            if sel.is_none() && !t.mono {
                let w: usize = line.spans.iter().map(|s| s.content.chars().count()).sum();
                patch(line, 0, w, &|s| s.bg(t.cursor_line));
                line.style = line.style.bg(t.cursor_line);
            }
            let c = row.chrome + ts.col.min(len.saturating_sub(1));
            patch(line, c, c + 1, &|s| {
                if t.mono {
                    s.add_modifier(Modifier::REVERSED)
                } else {
                    s.fg(t.accent_fg).bg(t.mode_transcript)
                }
            });
        }
    }
}

fn status_icon(s: RunStatus, spin: &str) -> String {
    match s {
        RunStatus::Busy => spin.to_string(),
        RunStatus::Idle => "●".into(),
        RunStatus::Stopped => "○".into(),
    }
}

fn visible(e: &Event) -> bool {
    if let EventBody::Custom { name, .. } = &e.body {
        return name == "context.trimmed";
    }
    if let EventBody::Error { fatal, .. } = &e.body {
        // Non-fatal ones were notified live (and tool errors are results).
        return *fatal;
    }
    matches!(
        e.body,
        EventBody::UserMessage { .. }
            | EventBody::ModelResponse { .. }
            | EventBody::ModelInterrupted { .. }
            | EventBody::ModelError { .. }
            | EventBody::ToolResult { .. }
            | EventBody::ToolCallInterrupted { .. }
            | EventBody::Notice { .. }
            | EventBody::ServerToolCall { .. }
            | EventBody::ScheduleFired { .. }
    )
}

/// Rendered lines plus, per line, what it is (for the transcript cursor).
#[derive(Default, Clone)]
pub struct Out {
    pub lines: Vec<Line<'static>>,
    pub rows: Vec<Row>,
    msg: usize,
    code: Option<usize>,
    ncode: usize,
}

impl Out {
    fn push(&mut self, line: Line<'static>, chrome: usize, kind: RowKind) {
        let s: String = line.spans.iter().map(|s| s.content.as_ref()).collect();
        let text = s
            .chars()
            .skip(chrome)
            .collect::<String>()
            .trim_end()
            .to_string();
        let code = matches!(kind, RowKind::Code | RowKind::Fence)
            .then_some(self.code)
            .flatten();
        self.rows.push(Row {
            text,
            chrome,
            kind,
            msg: self.msg,
            code,
            ..Default::default()
        });
        self.lines.push(line);
    }
    fn blank(&mut self) {
        self.push(Line::raw(""), 0, RowKind::Blank);
    }
    /// Is anything of this message rendered yet (for appending to the cache)?
    fn len(&self) -> usize {
        self.lines.len()
    }
    /// Mark the last row as a soft-wrap continuation.
    fn cont(&mut self, space: bool) {
        if let Some(r) = self.rows.last_mut() {
            r.cont = true;
            r.space = space;
        }
    }
}

/// The cached history rows of a pane at `width`.
pub struct PaneCache {
    pub width: usize,
    pub events: usize,
    /// Seq of the last rendered event (detects a replaced history).
    pub last_seq: Option<u64>,
    pub theme: String,
    pub out: Out,
}

/// Lay out a pane's transcript (cached) and its in-flight streaming part.
pub fn layout_pane(
    p: &mut Pane,
    width: usize,
    t: &Theme,
    preview: usize,
    server: &ServerToolStyle,
    spin: &str,
) {
    let n = p.events.len();
    let last_seq = p.events.last().map(|e| e.seq);
    let key = format!("{}|{}", t.name, server.key());
    let same = |c: &PaneCache| c.width == width && c.theme == key;
    match &mut p.cache {
        Some(c) if same(c) && c.events == n && c.last_seq == last_seq => {}
        // Events were appended: render only the new ones.
        Some(c)
            if same(c)
                && c.events < n
                && c.events > 0
                && Some(p.events[c.events - 1].seq) == c.last_seq
                // A later server tool update replaces an earlier line.
                && !p.events[c.events..]
                    .iter()
                    .any(|e| matches!(e.body, EventBody::ServerToolCall { .. })) =>
        {
            for (i, e) in p.events.iter().enumerate().skip(c.events) {
                c.out.msg = i;
                render_event(e, i, &p.events, width, t, preview, server, &mut c.out);
            }
            c.events = n;
            c.last_seq = last_seq;
        }
        _ => {
            let mut out = Out::default();
            for (i, e) in p.events.iter().enumerate() {
                out.msg = i;
                render_event(e, i, &p.events, width, t, preview, server, &mut out);
            }
            p.cache = Some(PaneCache {
                width,
                events: n,
                last_seq,
                theme: key.clone(),
                out,
            });
        }
    }
    let mut s = Out {
        msg: p.events.len(),
        ncode: p.cache.as_ref().map_or(0, |c| c.out.ncode),
        ..Default::default()
    };
    if let Some(text) = &p.streaming {
        render_streaming(text, &p.activity, width, spin, t, &mut s);
    }
    p.stream = s;
}

fn header_line(icon: &str, label: &str, color: Color, extra: Option<Span<'static>>, out: &mut Out) {
    let chrome = icon.chars().count() + label.chars().take_while(|c| *c == ' ').count();
    let mut spans = vec![
        Span::styled(icon.to_string(), Style::new().fg(color)),
        Span::styled(
            label.to_string(),
            Style::new().fg(color).add_modifier(Modifier::BOLD),
        ),
    ];
    if let Some(e) = extra {
        spans.push(Span::raw(" "));
        spans.push(e);
    }
    out.push(Line::from(spans), chrome, RowKind::Header);
}

#[allow(clippy::too_many_arguments)]
fn render_event(
    e: &Event,
    i: usize,
    events: &[Event],
    width: usize,
    t: &Theme,
    preview: usize,
    server: &ServerToolStyle,
    out: &mut Out,
) {
    // Skip events the transcript never shows: non-fatal `Error`s (such as
    // `tool:<name>`, already shown live and again as the failed `ToolResult`
    // block) and custom events other than `context.trimmed`. Every variant
    // `render_event` draws is accepted by `visible`, so nothing else is hidden.
    if !visible(e) {
        return;
    }
    match &e.body {
        EventBody::UserMessage {
            text,
            source,
            attachments,
        } => {
            let extra = (source != "tui" && source != "user" && !source.is_empty())
                .then(|| Span::styled(format!("via {source}"), Style::new().fg(t.muted)));
            header_line("▍", " You", t.user, extra, out);
            if !text.is_empty() {
                plain_lines(
                    text,
                    width,
                    Style::new().fg(t.text_strong),
                    "  ",
                    RowKind::Text,
                    out,
                );
            }
            for (i, a) in attachments.iter().enumerate() {
                let label = format!(
                    "{} · {} lines · {}",
                    a.name,
                    thousands(a.lines),
                    human_size(a.size)
                );
                let label: String = label.chars().take(width.saturating_sub(6)).collect();
                out.push(
                    Line::from(vec![
                        Span::styled("  ▤ ", Style::new().fg(t.accent)),
                        Span::styled(label, Style::new().fg(t.muted)),
                    ]),
                    4,
                    RowKind::Meta,
                );
                if let Some(r) = out.rows.last_mut() {
                    r.att = Some(i);
                }
            }
            out.blank();
        }
        EventBody::Custom { name, data } if name == "context.trimmed" => {
            let n = data["omitted"].as_u64().unwrap_or(0);
            let s = format!(
                "  ⋯ {n} earlier message{} not sent (context ~{}/{} tokens)",
                if n == 1 { "" } else { "s" },
                thousands(data["tokens"].as_u64().unwrap_or(0) as usize),
                thousands(data["limit"].as_u64().unwrap_or(0) as usize)
            );
            out.push(Line::styled(s, Style::new().fg(t.muted)), 2, RowKind::Meta);
            out.blank();
        }
        EventBody::ModelResponse {
            text,
            tool_calls,
            model,
            ..
        } => {
            if text.is_empty() && tool_calls.is_empty() {
                return;
            }
            header_line(
                "▍",
                " Assistant",
                t.assistant,
                Some(Span::styled(model.clone(), Style::new().fg(t.muted))),
                out,
            );
            if !text.is_empty() {
                markdown_lines(text, width, Style::new().fg(t.fg), out, t);
            }
            for c in tool_calls {
                plain_lines(
                    &summarize_args(&c.name, &c.args),
                    width,
                    Style::new().fg(t.tool),
                    "  ⚙ ",
                    RowKind::Tool,
                    out,
                );
            }
            out.blank();
        }
        EventBody::ModelInterrupted { partial, .. } => {
            header_line(
                "▍",
                " Assistant",
                t.assistant,
                Some(Span::styled("interrupted", Style::new().fg(t.warning))),
                out,
            );
            if !partial.is_empty() {
                markdown_lines(partial, width, Style::new().fg(t.fg), out, t);
            }
            out.push(
                Line::from(Span::styled(
                    "  ⏹ interrupted",
                    Style::new().fg(t.warning).add_modifier(Modifier::ITALIC),
                )),
                2,
                RowKind::Meta,
            );
            out.blank();
        }
        EventBody::Error {
            source, message, ..
        } => {
            header_line("✖", " Fatal error", t.error, None, out);
            plain_lines(
                &format!("{source}: {message}"),
                width,
                Style::new().fg(t.error),
                "  ",
                RowKind::Text,
                out,
            );
            out.blank();
        }
        EventBody::ModelError { error, .. } => {
            header_line("✖", " Error", t.error, None, out);
            plain_lines(
                error,
                width,
                Style::new().fg(t.error),
                "  ",
                RowKind::Text,
                out,
            );
            out.blank();
        }
        EventBody::ToolResult {
            name,
            content,
            is_error,
            ..
        } => {
            header_line(
                "  ↳ ",
                &format!("{name} {}", if *is_error { "failed" } else { "result" }),
                if *is_error { t.error } else { t.tool },
                None,
                out,
            );
            let mut tmp = Out::default();
            plain_lines(
                content,
                width,
                Style::new().fg(t.muted),
                "    ",
                RowKind::Tool,
                &mut tmp,
            );
            let extra = tmp.lines.len().saturating_sub(preview);
            for (l, r) in tmp.lines.into_iter().zip(tmp.rows).take(preview) {
                out.lines.push(l);
                out.rows.push(Row { msg: out.msg, ..r });
            }
            if extra > 0 {
                out.push(
                    Line::from(Span::styled(
                        format!("    … {extra} more lines sent to the model (yim yanks all)"),
                        Style::new().fg(t.muted).add_modifier(Modifier::ITALIC),
                    )),
                    4,
                    RowKind::Meta,
                );
            }
            out.blank();
        }
        EventBody::ToolCallInterrupted { name, outcome, .. } => {
            plain_lines(
                &format!("{name} interrupted (outcome {outcome})"),
                width,
                Style::new().fg(t.warning),
                "  ↳ ",
                RowKind::Meta,
                out,
            );
            out.blank();
        }
        EventBody::ServerToolCall {
            id,
            name,
            kind,
            summary,
            status,
            display,
            hidden,
            ..
        } => {
            // Only the latest event of each hosted call is drawn.
            let superseded = events[i + 1..].iter().any(
                |x| matches!(&x.body, EventBody::ServerToolCall { id: other, .. } if other == id),
            );
            let Some(tpl) = server.template.as_deref() else {
                return;
            };
            if superseded || *hidden {
                return;
            }
            let line = match display {
                Some(d) => d.clone(),
                None => server_tool_line(tpl, &server.label, name, summary, status, kind),
            };
            let failed = matches!(status.as_str(), "failed" | "incomplete" | "interrupted");
            let color = if failed { t.error } else { t.server_tool };
            let running = status == "in_progress" || status == "searching";
            let mut tmp = Out::default();
            plain_lines(
                &line,
                width,
                Style::new().fg(color).add_modifier(if running {
                    Modifier::ITALIC
                } else {
                    Modifier::empty()
                }),
                "  ",
                RowKind::Tool,
                &mut tmp,
            );
            for (l, r) in tmp.lines.into_iter().zip(tmp.rows) {
                out.lines.push(l);
                out.rows.push(Row { msg: out.msg, ..r });
            }
            out.blank();
        }
        EventBody::Notice { text, level } => {
            let c = match level.as_str() {
                "error" => t.error,
                "warn" | "warning" => t.warning,
                _ => t.system,
            };
            plain_lines(
                text,
                width,
                Style::new().fg(c).add_modifier(Modifier::ITALIC),
                "  • ",
                RowKind::Text,
                out,
            );
            out.blank();
        }
        EventBody::ScheduleFired {
            handler, late_ms, ..
        } => {
            let late = if *late_ms > 5000 {
                format!(" ({}s late)", late_ms / 1000)
            } else {
                String::new()
            };
            plain_lines(
                &format!("wakeup: {handler}{late}"),
                width,
                Style::new().fg(t.accent).add_modifier(Modifier::ITALIC),
                "  ⏰ ",
                RowKind::Meta,
                out,
            );
            out.blank();
        }
        _ => {}
    }
}

fn summarize_args(name: &str, args: &serde_json::Value) -> String {
    let s = match args {
        serde_json::Value::Object(map) => map
            .iter()
            .map(|(k, v)| match v.as_str() {
                Some(s) => format!("{k}={s:?}"),
                None => format!("{k}={v}"),
            })
            .collect::<Vec<_>>()
            .join(", "),
        other => other.to_string(),
    };
    let s: String = s.chars().take(200).collect();
    format!("{name}({s})")
}

fn render_streaming(s: &str, activity: &str, width: usize, spin: &str, t: &Theme, out: &mut Out) {
    header_line(
        "▍",
        " Assistant",
        t.assistant,
        Some(Span::styled(spin.to_string(), Style::new().fg(t.spinner))),
        out,
    );
    if s.is_empty() {
        let a = if activity.is_empty() {
            "thinking"
        } else {
            activity
        };
        out.push(
            Line::from(Span::styled(
                format!("  {a}…"),
                Style::new().fg(t.muted).add_modifier(Modifier::ITALIC),
            )),
            2,
            RowKind::Meta,
        );
    } else {
        markdown_lines(s, width, Style::new().fg(t.fg), out, t);
        if let Some(last) = out.lines.last_mut() {
            let cursor = Span::styled("▍", Style::new().fg(t.assistant));
            let used: usize = last.spans.iter().map(|s| s.content.width()).sum();
            if used < width {
                last.spans.push(cursor);
            } else {
                // The last row is full: the cursor goes on a new row, still
                // inside the margins.
                let chrome = out.rows.last().map_or(2, |r| r.chrome);
                out.push(
                    Line::from(vec![Span::raw(" ".repeat(chrome)), cursor]),
                    chrome,
                    RowKind::Text,
                );
                out.cont(false);
            }
        }
    }
}

/// Inline `**bold**` and `` `code` `` styling within one wrapped row.
fn inline_spans(
    row: &str,
    base: Style,
    bold: &mut bool,
    code: &mut bool,
    t: &Theme,
) -> Vec<Span<'static>> {
    let mut spans = Vec::new();
    let mut buf = String::new();
    let style = |b: bool, c: bool| {
        if c {
            Style::new().fg(t.inline_code).bg(t.code_bg)
        } else if b {
            base.add_modifier(Modifier::BOLD)
        } else {
            base
        }
    };
    let mut chars = row.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch == '`' {
            spans.push(Span::styled(std::mem::take(&mut buf), style(*bold, *code)));
            *code = !*code;
        } else if ch == '*' && chars.peek() == Some(&'*') && !*code {
            chars.next();
            spans.push(Span::styled(std::mem::take(&mut buf), style(*bold, *code)));
            *bold = !*bold;
        } else {
            buf.push(ch);
        }
    }
    spans.push(Span::styled(buf, style(*bold, *code)));
    spans.retain(|s| !s.content.is_empty());
    spans
}

fn markdown_lines(text: &str, width: usize, base: Style, out: &mut Out, t: &Theme) {
    let body_w = width.saturating_sub(2).max(1);
    let mut in_code = false;
    for raw in text.split('\n') {
        let trimmed = raw.trim_start();
        if trimmed.starts_with("```") {
            in_code = !in_code;
            if in_code {
                out.ncode += 1;
                out.code = Some(out.ncode);
            }
            let lang = trimmed.trim_start_matches('`').trim();
            let marker = if in_code {
                format!("  ┌─ {lang}")
            } else {
                "  └─".to_string()
            };
            out.push(
                Line::from(Span::styled(marker, Style::new().fg(t.muted))),
                2,
                RowKind::Fence,
            );
            if let Some(r) = out.rows.last_mut() {
                r.src = Some(trimmed.to_string());
            }
            if !in_code {
                out.code = None;
            }
            continue;
        }
        if in_code {
            let code_w = body_w.saturating_sub(2).max(1);
            for (i, (row, space)) in wrap_line_joined(raw, code_w).into_iter().enumerate() {
                let pad = code_w.saturating_sub(row.width());
                out.push(
                    Line::from(vec![
                        Span::styled("  │ ", Style::new().fg(t.muted)),
                        Span::styled(
                            format!("{row}{}", " ".repeat(pad)),
                            Style::new().fg(t.code_fg).bg(t.code_bg),
                        ),
                    ]),
                    4,
                    RowKind::Code,
                );
                if i > 0 {
                    out.cont(space);
                }
            }
            continue;
        }
        let (style, text) = if trimmed.starts_with('#') {
            (
                base.fg(t.heading)
                    .add_modifier(Modifier::BOLD | Modifier::UNDERLINED),
                trimmed.trim_start_matches('#').trim_start(),
            )
        } else if trimmed.starts_with('>') {
            (base.add_modifier(Modifier::ITALIC).fg(t.quote), raw)
        } else {
            (base, raw)
        };
        let (mut bold, mut code) = (false, false);
        for (i, (row, space)) in wrap_line_joined(text, body_w).into_iter().enumerate() {
            let mut spans = vec![Span::raw("  ")];
            spans.extend(inline_spans(&row, style, &mut bold, &mut code, t));
            out.push(
                Line::from(spans),
                2,
                if raw.is_empty() {
                    RowKind::Blank
                } else {
                    RowKind::Text
                },
            );
            if i > 0 {
                out.cont(space);
            }
        }
    }
    // An unterminated fence (still streaming) ends the block.
    out.code = None;
}

fn plain_lines(text: &str, width: usize, style: Style, prefix: &str, kind: RowKind, out: &mut Out) {
    let pw = prefix.width();
    let w = width.saturating_sub(pw).max(1);
    let indent = " ".repeat(pw);
    let chrome = prefix.chars().count();
    let mut first = true;
    for l in text.split('\n') {
        for (i, (row, space)) in wrap_line_joined(l, w).into_iter().enumerate() {
            let p = if first {
                prefix.to_string()
            } else {
                indent.clone()
            };
            first = false;
            let kind = if l.is_empty() { RowKind::Blank } else { kind };
            out.push(
                Line::from(vec![Span::styled(p, style), Span::styled(row, style)]),
                chrome,
                kind,
            );
            if i > 0 {
                out.cont(space);
            }
        }
    }
}

/// One row of the welcome block before it is placed: its spans and whether it
/// is centered on its own (title, body, custom help line) or part of the
/// left-aligned shortcut table.
struct WelcomeRow {
    spans: Vec<Span<'static>>,
    centered: bool,
}

impl WelcomeRow {
    fn blank() -> Self {
        Self {
            spans: vec![],
            centered: true,
        }
    }

    fn width(&self) -> usize {
        self.spans.iter().map(|s| s.content.width()).sum()
    }
}

/// Split styled spans into pieces of at most `width` columns, breaking at
/// spaces where possible (a word longer than the width is split hard).
fn wrap_spans(spans: &[Span<'static>], width: usize) -> Vec<Vec<Span<'static>>> {
    let width = width.max(1);
    let chars: Vec<(char, Style)> = spans
        .iter()
        .flat_map(|s| s.content.chars().map(move |c| (c, s.style)))
        .collect();
    let text: String = chars.iter().map(|(c, _)| *c).collect();
    let rows = crate::wrap::wrap_line(&text, width);
    let mut out = vec![];
    let mut pos = 0usize; // index into chars
    for row in rows {
        let want: Vec<char> = row.chars().collect();
        // Skip characters dropped by wrapping (the break spaces).
        while pos < chars.len() && !want.is_empty() && chars[pos].0 != want[0] {
            pos += 1;
        }
        let mut pieces: Vec<Span<'static>> = vec![];
        for _ in &want {
            if pos >= chars.len() {
                break;
            }
            let (c, st) = chars[pos];
            pos += 1;
            match pieces.last_mut() {
                Some(last) if last.style == st => last.content.to_mut().push(c),
                _ => pieces.push(Span::styled(c.to_string(), st)),
            }
        }
        out.push(pieces);
    }
    if out.is_empty() {
        out.push(vec![]);
    }
    out
}

/// Widest a centered welcome paragraph gets before it wraps.
const WELCOME_MEASURE: usize = 60;

/// The empty screen, Neovim's intro style: a title, the welcome paragraph,
/// and aligned shortcut rows, centered as one block in `area`.
fn welcome(app: &App, area: Rect) -> Vec<Line<'static>> {
    let (width, height) = (area.width as usize, area.height as usize);
    if width == 0 || height == 0 {
        return vec![];
    }
    let t = &app.theme;
    let dim = Style::new().fg(t.muted);
    let key = Style::new().fg(t.accent).add_modifier(Modifier::BOLD);
    let text = Style::new().fg(t.fg);
    // Keep a column of air on each side when there is room.
    let avail = if width > 4 { width - 2 } else { width };

    let mut rows: Vec<WelcomeRow> = vec![WelcomeRow {
        spans: vec![
            Span::styled("clanker ", key),
            Span::styled("— ", dim),
            Span::styled(format!("v{}", env!("CARGO_PKG_VERSION")), dim),
        ],
        centered: true,
    }];
    if !app.ready {
        rows.push(WelcomeRow::blank());
        rows.push(WelcomeRow {
            spans: vec![Span::styled("loading config…", dim)],
            centered: true,
        });
    } else {
        if !app.settings.welcome.is_empty() {
            rows.push(WelcomeRow::blank());
            for l in app.settings.welcome.split('\n') {
                rows.push(WelcomeRow {
                    spans: vec![Span::styled(l.to_string(), text)],
                    centered: true,
                });
            }
        }
        let cp = app.cmd_prefix();
        // (key, description) of the shortcut table.
        let mut table: Vec<(String, String)> = vec![];
        let mut custom: Option<String> = None;
        let mut default_help = true;
        match &app.options["text.welcome"] {
            serde_json::Value::Bool(false) => default_help = false,
            serde_json::Value::String(s) => {
                default_help = false;
                custom = Some(app.subst(s));
            }
            _ => {}
        }
        if default_help {
            if app.vim.is_some() {
                table.push(("i".into(), "to type".into()));
                table.push(("Esc Enter".into(), "to send".into()));
            } else {
                table.push(("Enter".into(), "to send".into()));
                table.push(("Alt+Enter".into(), "for a newline".into()));
            }
            table.push((format!("{cp}help"), "for help".into()));
            table.push((format!("{cp}quit"), "to quit".into()));
        }
        let help_rows = table.len();
        // The key hints (`text.hints`, else the mappings' descriptions).
        for (k, d) in hints(app).into_iter().take(6) {
            table.push((k, d));
        }
        if let Some(c) = custom {
            rows.push(WelcomeRow::blank());
            for l in c.split('\n') {
                rows.push(WelcomeRow {
                    spans: vec![Span::styled(l.to_string(), dim)],
                    centered: true,
                });
            }
        }
        if !table.is_empty() {
            rows.push(WelcomeRow::blank());
        }
        let kw = table.iter().map(|(k, _)| k.width()).max().unwrap_or(0);
        let lead = if default_help { "type  " } else { "" };
        for (i, (k, d)) in table.into_iter().enumerate() {
            let is_help = i < help_rows;
            let pad = kw.saturating_sub(k.width());
            let mut spans = vec![];
            if is_help {
                spans.push(Span::styled("type  ", dim));
            } else {
                // Hint rows line their keys up with the shortcut keys.
                spans.push(Span::raw(" ".repeat(lead.width())));
            }
            spans.push(Span::styled(k, key));
            spans.push(Span::raw(" ".repeat(pad)));
            spans.push(Span::styled(format!("   {d}"), dim));
            rows.push(WelcomeRow {
                spans,
                centered: false,
            });
        }
    }

    // Wrap rows that are too wide, keeping each row's alignment. Centered
    // prose also wraps to a readable measure, so a long paragraph does not
    // stretch across a wide pane and push the block to the edges.
    let measure = avail.min(WELCOME_MEASURE);
    let mut placed: Vec<WelcomeRow> = vec![];
    for r in rows {
        let limit = if r.centered { measure } else { avail };
        if r.width() <= limit {
            placed.push(r);
            continue;
        }
        for spans in wrap_spans(&r.spans, limit) {
            placed.push(WelcomeRow {
                spans,
                centered: r.centered,
            });
        }
    }
    let block_w = placed.iter().map(|r| r.width()).max().unwrap_or(0);
    let table_w = placed
        .iter()
        .filter(|r| !r.centered)
        .map(|r| r.width())
        .max()
        .unwrap_or(0);
    let block_x = width.saturating_sub(block_w) / 2;
    let mut lines: Vec<Line<'static>> = placed
        .into_iter()
        .map(|r| {
            // Centered rows and the shortcut table (as one unit) are each
            // centered within the block.
            let x = block_x
                + if r.centered {
                    block_w.saturating_sub(r.width()) / 2
                } else {
                    block_w.saturating_sub(table_w) / 2
                };
            let mut spans = vec![];
            if x > 0 {
                spans.push(Span::raw(" ".repeat(x)));
            }
            spans.extend(r.spans);
            Line::from(spans)
        })
        .collect();
    // Center vertically; when the block is taller than the pane keep the
    // top (the title) and drop rows from the bottom.
    if lines.len() > height {
        lines.truncate(height);
        return lines;
    }
    let top = (height - lines.len()) / 2;
    let mut out = vec![Line::raw(""); top];
    out.append(&mut lines);
    out.resize(height, Line::raw(""));
    out
}

#[allow(clippy::too_many_arguments)]
fn draw_input(
    f: &mut Frame,
    app: &App,
    area: Rect,
    rows: &[String],
    cursor: (usize, usize),
    base: usize,
    chips: Vec<Line<'static>>,
) {
    let t = &app.theme;
    let busy = app.focused().is_some_and(|p| p.status == RunStatus::Busy);
    let title = match app.focused() {
        Some(p) if app.panes.len() > 1 => format!(" → {} ", p.name),
        _ => String::new(),
    };
    let block = border_block(&border_style(app, "input"))
        .border_style(Style::new().fg(if busy || app.transcript_focused() {
            t.border
        } else {
            t.border_focus
        }))
        .title(Span::styled(title, Style::new().fg(t.muted)));
    let mut inner = block.inner(area);
    f.render_widget(block, area);
    if !chips.is_empty() {
        let n = (chips.len() as u16).min(inner.height.saturating_sub(1));
        f.render_widget(Paragraph::new(chips), Rect { height: n, ..inner });
        inner.y += n;
        inner.height -= n;
    }
    let h = inner.height as usize;
    let first = cursor.0.saturating_sub(h.saturating_sub(1));
    let cmdline = app.in_cmdline();
    let sel: Vec<(usize, usize)> = app
        .vim
        .as_ref()
        .map(|v| v.selection_ranges(&app.input))
        .unwrap_or_default();
    let sel_style = t.selection();
    let mut lines: Vec<Line> = vec![];
    let mut offset = base; // byte offset of the row in input.text
    for (i, r) in rows.iter().enumerate() {
        let start = offset;
        offset += r.len();
        // Rows end at a newline (skipped) or a wrap (not).
        let nl = app.input.text[offset.min(app.input.text.len())..].starts_with('\n');
        if nl {
            offset += 1;
        }
        if i < first || i >= first + h {
            continue;
        }
        let prompt = if i == 0 && base == 0 {
            Span::styled("› ", Style::new().fg(t.accent))
        } else {
            Span::raw("  ")
        };
        let text = if cmdline && i == 0 && base == 0 {
            r.get(1..).unwrap_or("").to_string()
        } else {
            r.clone()
        };
        let mut spans = vec![prompt];
        if cmdline && i == 0 && base == 0 {
            spans.push(Span::styled(":", Style::new().fg(t.fg)));
        }
        let cuts: Vec<(usize, usize, bool)> = sel
            .iter()
            .filter(|(s, e)| *s < start + r.len() + usize::from(nl) && *e > start)
            .map(|&(s, e)| {
                let a = s.saturating_sub(start).min(r.len());
                let b = (e - start).min(r.len());
                (a, b, b == a && nl && e > start + r.len())
            })
            .collect();
        if cuts.is_empty() {
            spans.push(Span::styled(text, Style::new().fg(t.fg)));
        } else {
            let mut pos = 0;
            for (a, b, nlcell) in cuts {
                if a > pos {
                    spans.push(Span::styled(r[pos..a].to_string(), Style::new().fg(t.fg)));
                }
                // A selected newline shows as one highlighted cell.
                let mid = if nlcell {
                    " ".to_string()
                } else {
                    r[a..b].to_string()
                };
                spans.push(Span::styled(mid, sel_style));
                pos = pos.max(b);
            }
            spans.push(Span::styled(r[pos..].to_string(), Style::new().fg(t.fg)));
        }
        lines.push(Line::from(spans));
    }
    if app.input.is_empty() && app.attachments.is_empty() {
        let hint = placeholder(app, busy);
        lines = vec![Line::from(vec![
            Span::styled("› ", Style::new().fg(t.accent)),
            Span::styled(hint, Style::new().fg(t.muted)),
        ])];
    }
    if let Some((fwd, text)) = app.vim.as_ref().and_then(|v| v.search_prompt()) {
        // The draft's / and ? search prompt (Vim input normal mode).
        let q = format!("{}{}", if fwd { "/" } else { "?" }, text);
        let w = q.width() as u16;
        lines = vec![Line::from(vec![
            Span::styled("› ", Style::new().fg(t.mode_command)),
            Span::styled(q, Style::new().fg(t.fg)),
        ])];
        f.render_widget(Paragraph::new(lines), inner);
        if matches!(app.overlay, Overlay::None) {
            f.set_cursor_position((inner.x + 2 + w, inner.y));
        }
        return;
    }
    let tf = app.tstate();
    if let Some(pr) = tf.and_then(|t| t.prompt.as_ref()) {
        // The transcript's / and ? search prompt.
        let q = format!("{}{}", if pr.fwd { "/" } else { "?" }, pr.text);
        let w = q.width() as u16;
        lines = vec![Line::from(vec![
            Span::styled("› ", Style::new().fg(t.mode_transcript)),
            Span::styled(q, Style::new().fg(t.fg)),
        ])];
        f.render_widget(Paragraph::new(lines), inner);
        if matches!(app.overlay, Overlay::None) {
            f.set_cursor_position((inner.x + 2 + w, inner.y));
        }
        return;
    }
    f.render_widget(Paragraph::new(lines), inner);
    if matches!(app.overlay, Overlay::None) && tf.is_none() {
        f.set_cursor_position((
            inner.x + 2 + cursor.1 as u16,
            inner.y + (cursor.0 - first) as u16,
        ));
    }
}

fn draw_footer(f: &mut Frame, app: &App, area: Rect) {
    let t = &app.theme;
    let spin = SPINNER[app.spinner % SPINNER.len()];
    let mut left: Vec<Span> = vec![];
    let badge = |bg: Color| {
        if t.mono {
            Style::new().add_modifier(Modifier::REVERSED | Modifier::BOLD)
        } else {
            Style::new()
                .fg(t.accent_fg)
                .bg(bg)
                .add_modifier(Modifier::BOLD)
        }
    };
    if let Some(d) = app.focused_def() {
        let tpl = app.options["text.badges"]["pane"]
            .as_str()
            .unwrap_or("{MODE}");
        let label = tpl
            .replace("{MODE}", &d.mode.to_uppercase())
            .replace("{mode}", &d.mode)
            .replace("{title}", &d.title);
        left.push(Span::styled(format!(" {label} "), badge(t.accent)));
    } else if let Some(ts) = app.tstate() {
        let bg = if ts.visual.is_some() {
            t.mode_visual
        } else {
            t.mode_transcript
        };
        let key = match ts.label() {
            "SEARCH" => "search",
            "T-VISUAL" => "t_visual",
            "T-V-LINE" => "t_v_line",
            "T-V-BLOCK" => "t_v_block",
            _ => "transcript",
        };
        left.push(Span::styled(
            format!(" {} ", badge_label(app, key, ts.label())),
            badge(bg),
        ));
    } else if let Some(v) = &app.vim {
        let bg = match v.mode {
            VimMode::Normal => t.mode_normal,
            VimMode::Insert => t.mode_insert,
            VimMode::Visual | VimMode::VisualLine | VimMode::VisualBlock => t.mode_visual,
            VimMode::Command | VimMode::Search => t.mode_command,
        };
        let key = match v.mode {
            VimMode::Normal => "normal",
            VimMode::Insert => "insert",
            VimMode::Visual => "visual",
            VimMode::VisualLine => "v_line",
            VimMode::VisualBlock => "v_block",
            VimMode::Command => "command",
            VimMode::Search => "search",
        };
        let st = if t.mono {
            Style::new().add_modifier(Modifier::REVERSED | Modifier::BOLD)
        } else {
            Style::new()
                .fg(t.accent_fg)
                .bg(bg)
                .add_modifier(Modifier::BOLD)
        };
        left.push(Span::styled(
            format!(" {} ", badge_label(app, key, v.mode.label())),
            st,
        ));
    }
    if let Some((reg, _)) = &app.rec {
        let tpl = app.options["text.badges"]["recording"]
            .as_str()
            .unwrap_or("recording @{reg}");
        let st = if t.mono {
            Style::new().add_modifier(Modifier::BOLD)
        } else {
            Style::new().fg(t.error).add_modifier(Modifier::BOLD)
        };
        left.push(Span::styled(
            format!(" {}", tpl.replace("{reg}", &reg.to_string())),
            st,
        ));
    }
    left.push(Span::raw(" "));
    if app.flash_active() {
        let (lvl, text, _) = app.flash.as_ref().expect("flash");
        let c = match lvl {
            Level::Error => t.error,
            Level::Warn => t.warning,
            _ => t.success,
        };
        left.push(Span::styled(
            text.lines().next().unwrap_or("").to_string(),
            Style::new().fg(c),
        ));
    } else if let Some(p) = app.focused() {
        left.push(Span::styled(
            status_icon(p.status, spin),
            Style::new().fg(if p.status == RunStatus::Busy {
                t.spinner
            } else {
                t.muted
            }),
        ));
        left.push(Span::styled(
            format!(" {}", p.name),
            Style::new().fg(t.status_fg),
        ));
        if !p.activity.is_empty() {
            left.push(Span::styled(
                format!(" · {}", p.activity),
                Style::new().fg(t.muted),
            ));
        }
    }
    let mut right: Vec<Span> = vec![];
    // Vim's showcmd: keys of an unfinished command or mapping.
    let mut pend: Vec<crate::keys::KeyBinding> = vec![];
    if let Some(ts) = app.tstate() {
        pend.extend(ts.pending_keys().iter().map(kb));
    } else if let Some(v) = &app.vim {
        pend.extend(v.pending_keys().iter().map(kb));
    }
    pend.extend(app.resolver.pending().iter().map(kb));
    if !pend.is_empty() {
        right.push(Span::styled(
            format!("{}  ", crate::keymap::notation(&pend)),
            Style::new().fg(t.text_strong).add_modifier(Modifier::BOLD),
        ));
    }
    for (k, d) in hints(app).into_iter().take(5) {
        right.push(Span::styled(k, Style::new().fg(t.status_key)));
        right.push(Span::styled(
            format!(" {d}  "),
            Style::new().fg(t.status_fg),
        ));
    }
    let rw: usize = right.iter().map(|s| s.content.width()).sum();
    let lw: usize = left.iter().map(|s| s.content.width()).sum();
    if lw + rw < area.width as usize {
        left.push(Span::raw(" ".repeat(area.width as usize - lw - rw)));
        left.extend(right);
    }
    f.render_widget(Paragraph::new(Line::from(left)), area);
}

fn draw_popup(f: &mut Frame, app: &App, chat: Rect) {
    let Some(p) = &app.popup else { return };
    let t = &app.theme;
    let n = p.items.len().min(10);
    let h = n as u16 + 2;
    let w = chat.width.min(72);
    let area = Rect {
        x: chat.x + 1,
        y: chat.bottom().saturating_sub(h),
        width: w.saturating_sub(2),
        height: h,
    };
    f.render_widget(Clear, area);
    let block = border_block(global_border(app))
        .border_style(Style::new().fg(t.border_focus))
        .style(t.popup());
    let inner = block.inner(area);
    f.render_widget(block, area);
    let start = p.sel.saturating_sub(n.saturating_sub(1));
    let vw = p
        .items
        .iter()
        .map(|c| app.show_cmd(&c.value).width())
        .max()
        .unwrap_or(0)
        .min(28);
    let lines: Vec<Line> = p
        .items
        .iter()
        .enumerate()
        .skip(start)
        .take(n)
        .map(|(i, c)| {
            let sel = i == p.sel;
            let st = if sel {
                t.selection()
            } else {
                Style::new().fg(t.fg)
            };
            let hint: String = c
                .hint
                .chars()
                .take(inner.width.saturating_sub(vw as u16 + 3) as usize)
                .collect();
            Line::from(vec![
                Span::styled(
                    format!(" {:<vw$} ", app.show_cmd(&c.value)),
                    st.add_modifier(Modifier::BOLD),
                ),
                Span::styled(
                    format!(" {hint}"),
                    if sel { st } else { Style::new().fg(t.muted) },
                ),
            ])
        })
        .collect();
    f.render_widget(Paragraph::new(lines), inner);
}

fn centered(area: Rect, w: u16, h: u16) -> Rect {
    let w = w.min(area.width.saturating_sub(4));
    let h = h.min(area.height.saturating_sub(2));
    Rect {
        x: area.x + (area.width - w) / 2,
        y: area.y + (area.height - h) / 2,
        width: w,
        height: h,
    }
}

fn draw_help(f: &mut Frame, area: Rect, offset: u16, app: &App) {
    let t = &app.theme;
    let key = Style::new().fg(t.accent).add_modifier(Modifier::BOLD);
    let dim = Style::new().fg(t.muted);
    let mut lines = vec![Line::from(Span::styled(
        " Keys",
        Style::new().fg(t.heading).add_modifier(Modifier::BOLD),
    ))];
    let mode = app.map_mode();
    let mode_name = crate::keymap::MODES
        .iter()
        .find(|m| m.0 == mode)
        .map_or("", |m| m.1);
    lines[0] = Line::from(vec![
        Span::styled(
            " Keys",
            Style::new().fg(t.heading).add_modifier(Modifier::BOLD),
        ),
        Span::styled(
            format!("  ({mode_name} mode · h.api.keymap.list('{mode}'))"),
            dim,
        ),
    ]);
    let mut keys: Vec<(String, String)> = app
        .mode_maps()
        .iter()
        .map(|(b, k)| (crate::keymap::notation(b), key_desc(k)))
        .collect();
    if app.transcript_focused() {
        keys.extend([
            (
                "hjkl w b e 0 ^ $ gg G".to_string(),
                "motions over display rows (with counts)".to_string(),
            ),
            (
                "f t F T ; , H M L { }".into(),
                "find in row · screen top/middle/bottom · paragraphs".into(),
            ),
            (
                "<C-d/u/f/b/e/y>".into(),
                "scroll (the cursor stays in view)".into(),
            ),
            (
                "[m ]m · [c ]c".into(),
                "previous/next message · code block".into(),
            ),
            ("/ ? n N * #".into(), "search (smart-case)".into()),
            (
                "m{a} `{a} '{a} `` ''".into(),
                "marks (anchored to messages)".into(),
            ),
            ("v V <C-v>".into(), "visual: chars · lines · block".into()),
            (
                "y yy Y y{motion} \"ay".into(),
                "yank (registers + clipboard)".into(),
            ),
            (
                "iw aw i\" i( ip im am ic ac".into(),
                "text objects (m message, c code block)".into(),
            ),
            ("Esc".into(), "clear · back to the input".into()),
        ]);
    } else if app.vim.is_some() {
        keys.extend([
            (
                "Esc · i a o · v V · :".to_string(),
                "normal · insert · visual · command line".to_string(),
            ),
            (
                "hjkl w b e 0 $ gg G f t".into(),
                "motions (with counts)".into(),
            ),
            (
                "d c y + motion/iw/a\"/i(".into(),
                "operators and text objects".into(),
            ),
            (
                "x dd p u <C-r> .".into(),
                "edit · put · undo · redo · repeat".into(),
            ),
            (
                "<C-v> I A · q{r} @{r} · m{a} `{a}".into(),
                "block visual · macros · marks".into(),
            ),
            ("/ ? n N".into(), "search the draft (smart-case)".into()),
            (
                "Enter".into(),
                "normal mode sends · insert mode: newline".into(),
            ),
            (
                ":q · :w · :<cmd>".into(),
                "quit · send · run a command".into(),
            ),
        ]);
    } else {
        keys.extend([
            ("Enter".to_string(), "send".to_string()),
            ("Alt/Shift+Enter".into(), "newline".into()),
            ("PgUp/PgDn".into(), "scroll".into()),
        ]);
    }
    keys.push(("Ctrl+C".into(), "interrupt · clear · quit (twice)".into()));
    for (k, d) in keys {
        lines.push(Line::from(vec![
            Span::styled(format!("  {k:<24}"), key),
            Span::styled(d, Style::new().fg(t.fg)),
        ]));
    }
    lines.push(Line::raw(""));
    lines.push(Line::from(Span::styled(
        " Commands",
        Style::new().fg(t.heading).add_modifier(Modifier::BOLD),
    )));
    let cp = app.cmd_prefix();
    for c in &app.commands {
        let name = if c.usage.is_empty() {
            format!("{cp}{}", c.name)
        } else {
            format!("{cp}{} {}", c.name, c.usage)
        };
        lines.push(Line::from(vec![
            Span::styled(format!("  {name:<22}"), key),
            Span::styled(c.description.clone(), Style::new().fg(t.fg)),
        ]));
    }
    lines.push(Line::raw(""));
    lines.push(Line::from(Span::styled(
        format!("  config: {} · any key closes", app.config),
        dim,
    )));
    let a = centered(area, 76, lines.len() as u16 + 2);
    f.render_widget(Clear, a);
    let block = border_block(global_border(app))
        .border_style(Style::new().fg(t.border_focus))
        .title(Span::styled(" Help ", key))
        .style(t.popup());
    let inner = block.inner(a);
    f.render_widget(block, a);
    f.render_widget(Paragraph::new(lines).scroll((offset, 0)), inner);
}

fn draw_picker(f: &mut Frame, area: Rect, p: &PickState, t: &Theme, b: &str) {
    let vis = p.visible();
    let h = (vis.len() as u16 + 4).clamp(6, area.height.saturating_sub(4).max(6));
    let a = centered(area, 72, h);
    f.render_widget(Clear, a);
    let block = border_block(b)
        .border_style(Style::new().fg(t.border_focus))
        .title(Span::styled(
            format!(" {} ", p.title),
            Style::new().fg(t.accent).add_modifier(Modifier::BOLD),
        ))
        .title_bottom(Span::styled(
            " ↑↓ select · type to filter · Enter choose · Esc close ",
            Style::new().fg(t.muted),
        ))
        .style(t.popup());
    let inner = block.inner(a);
    f.render_widget(block, a);
    let mut lines = vec![Line::from(vec![
        Span::styled(" filter: ", Style::new().fg(t.muted)),
        Span::styled(p.filter.clone(), Style::new().fg(t.fg)),
        Span::styled("▏", Style::new().fg(t.accent)),
    ])];
    let rows = inner.height.saturating_sub(1) as usize;
    let start = p.sel.saturating_sub(rows.saturating_sub(1));
    let lw = vis
        .iter()
        .map(|&i| p.labels[i].0.width())
        .max()
        .unwrap_or(0)
        .min(36);
    for (pos, &i) in vis.iter().enumerate().skip(start).take(rows) {
        let sel = pos == p.sel;
        let st = if sel {
            t.selection()
        } else {
            Style::new().fg(t.fg)
        };
        let (l, hint) = &p.labels[i];
        lines.push(Line::from(vec![
            Span::styled(format!(" {l:<lw$} "), st.add_modifier(Modifier::BOLD)),
            Span::styled(
                format!(" {hint}"),
                if sel { st } else { Style::new().fg(t.muted) },
            ),
        ]));
    }
    if vis.is_empty() {
        lines.push(Line::from(Span::styled(
            "  no matches",
            Style::new().fg(t.muted),
        )));
    }
    f.render_widget(Paragraph::new(lines), inner);
}

/// Keys worth a footer hint (current mode): those with a description, first
/// binding per description.
/// A mode badge label: `text.badges.<key>` or the built-in one.
fn badge_label(app: &App, key: &str, default: &str) -> String {
    app.options["text.badges"][key]
        .as_str()
        .unwrap_or(default)
        .to_string()
}

/// Key hints as (key, description): `text.hints`, else the mappings' `desc`s.
fn hints(app: &App) -> Vec<(String, String)> {
    match &app.options["text.hints"] {
        serde_json::Value::Bool(false) => vec![],
        serde_json::Value::Array(a) => a
            .iter()
            .filter_map(|e| {
                Some((
                    e["key"].as_str()?.to_string(),
                    e["desc"].as_str()?.to_string(),
                ))
            })
            .map(|(k, d)| (app.subst(&k), app.subst(&d)))
            .collect(),
        _ => hint_keys(app)
            .map(|(b, k)| (crate::keymap::display(b), app.subst(&k.desc)))
            .collect(),
    }
}

/// The empty input's placeholder.
fn placeholder(app: &App, busy: bool) -> String {
    let vim = app.vim.as_ref().map(|v| v.mode);
    let (state, default) = if busy {
        ("busy", "working… (Esc or Ctrl+C interrupts)")
    } else if vim == Some(VimMode::Normal) {
        (
            "normal",
            "i to type · {cmd} for commands · <Space> leader keys",
        )
    } else if vim.is_some() {
        ("insert", "Message · Esc, then Enter to send")
    } else {
        ("standard", "Message, or {cmd} for commands")
    };
    let s = match &app.options["text.placeholder"] {
        serde_json::Value::String(s) => s.as_str(),
        serde_json::Value::Bool(false) => "",
        serde_json::Value::Object(m) => m.get(state).and_then(|v| v.as_str()).unwrap_or(default),
        _ => default,
    };
    app.subst(s)
}

fn hint_keys(
    app: &App,
) -> impl Iterator<Item = &(Vec<crate::keys::KeyBinding>, crate::harness::front::UiKey)> {
    let mut seen = std::collections::HashSet::new();
    let vim = app.vim.is_some();
    app.mode_maps().iter().filter(move |(b, k)| {
        // Vim mode lists its own keys: leave function keys (F1-F12, with
        // any modifiers) out, so a Vim equivalent with the same
        // description (such as <leader>t for F4) can take the slot.
        let fkey = vim
            && b.iter()
                .any(|k| matches!(k.code, crossterm::event::KeyCode::F(_)));
        !fkey && !k.desc.is_empty() && seen.insert(k.desc.clone())
    })
}

fn kb(e: &crossterm::event::KeyEvent) -> crate::keys::KeyBinding {
    crate::keys::KeyBinding {
        code: e.code,
        mods: e.modifiers,
    }
}

/// Which-key: the mappings that can complete the pending keys.
fn draw_which_key(f: &mut Frame, app: &App, chat: Rect, pending: &str, items: &[(String, String)]) {
    let t = &app.theme;
    let cols = if items.len() > 8 { 2 } else { 1 };
    let rows = items
        .len()
        .div_ceil(cols)
        .min(chat.height.saturating_sub(3) as usize);
    let kw = items
        .iter()
        .map(|(k, _)| k.width())
        .max()
        .unwrap_or(1)
        .min(14);
    let col_w = (chat.width.saturating_sub(4) as usize / cols).min(40);
    let w = (col_w * cols) as u16 + 2;
    let h = rows as u16 + 2;
    let area = Rect {
        x: chat.x + 1,
        y: chat.bottom().saturating_sub(h),
        width: w.min(chat.width.saturating_sub(2)),
        height: h,
    };
    f.render_widget(Clear, area);
    let key = Style::new().fg(t.accent).add_modifier(Modifier::BOLD);
    let block = border_block(global_border(app))
        .border_style(Style::new().fg(t.border_focus))
        .title(Span::styled(format!(" {pending} … "), key))
        .style(t.popup());
    let inner = block.inner(area);
    f.render_widget(block, area);
    let mut lines: Vec<Line> = vec![];
    for r in 0..rows {
        let mut spans = vec![];
        for c in 0..cols {
            if let Some((k, d)) = items.get(c * rows + r) {
                let dw = col_w.saturating_sub(kw + 5);
                let d: String = d.chars().take(dw).collect();
                spans.push(Span::styled(format!(" {k:>kw$} "), key));
                spans.push(Span::styled("→ ", Style::new().fg(t.muted)));
                spans.push(Span::styled(format!("{d:<dw$}"), Style::new().fg(t.fg)));
            }
        }
        lines.push(Line::from(spans));
    }
    f.render_widget(Paragraph::new(lines), inner);
}

#[cfg(test)]
mod welcome_tests {
    use super::*;
    use crate::harness::front::{FrontEvent, UiOp};
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;

    const BODY: &str = "Bring-your-own-key chat. No code execution: the assistant can only search and read the web and set reminders.";

    fn app() -> App {
        let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();
        std::mem::forget(_rx);
        let mut app = App::new(tx);
        app.on_front(FrontEvent::Ready {
            config: String::new(),
            generation: 1,
        });
        app.on_ui(UiOp::Settings {
            value: serde_json::json!({ "welcome": BODY }),
        });
        app
    }

    fn vim(app: &mut App) {
        app.on_ui(UiOp::Options {
            values: serde_json::json!({ "editor.mode": "vim" }),
        });
    }

    fn screen(app: &mut App, w: u16, h: u16) -> Vec<String> {
        let mut term = Terminal::new(TestBackend::new(w, h)).unwrap();
        term.draw(|f| crate::view::draw(f, app)).unwrap();
        let buf = term.backend().buffer().clone();
        (0..h)
            .map(|y| {
                (0..w)
                    .map(|x| buf[(x, y)].symbol())
                    .collect::<String>()
                    .trim_end()
                    .to_string()
            })
            .collect()
    }

    fn row_with<'a>(s: &'a [String], needle: &str) -> &'a str {
        s.iter()
            .find(|l| l.contains(needle))
            .unwrap_or_else(|| panic!("no {needle:?} in:\n{}", s.join("\n")))
    }

    /// Column (in chars) where ~needle~ starts in ~line~.
    fn col(line: &str, needle: &str) -> usize {
        let b = line.find(needle).expect(needle);
        line[..b].chars().count()
    }

    #[test]
    fn welcome_standard_mode_is_centered_and_aligned() {
        let mut a = app();
        let s = screen(&mut a, 90, 28);
        let all = s.join("\n");
        let title = row_with(&s, "clanker — v");
        let t = col(title, "clanker — v");
        let tw = "clanker — v".chars().count() + env!("CARGO_PKG_VERSION").len();
        assert!((t as i64 - (90 - tw as i64) / 2).abs() <= 1, "{all}");
        let rows: Vec<&str> = s
            .iter()
            .filter(|l| l.contains("type  "))
            .map(|s| s.as_str())
            .collect();
        assert_eq!(rows.len(), 4, "{all}");
        let c = col(rows[0], "type");
        for r in &rows {
            assert_eq!(col(r, "type"), c, "{all}");
        }
        for (r, k, d) in [
            (rows[0], "Enter", "to send"),
            (rows[1], "Alt+Enter", "for a newline"),
            (rows[2], "/help", "for help"),
            (rows[3], "/quit", "to quit"),
        ] {
            assert!(r.contains(k), "{r}");
            assert!(r.trim_end().ends_with(d), "{r}");
        }
        // Descriptions share one column.
        let d0 = col(rows[0], "to send");
        assert_eq!(col(rows[1], "for a newline"), d0);
        assert_eq!(col(rows[2], "for help"), d0);
        // The table is centered as a unit.
        let right = 90 - rows[1].chars().count();
        assert!(
            (c as i64 - right as i64).abs() <= 2,
            "left {c} right {right}\n{all}"
        );
        // Vertically centered in the chat area: similar blank space above and below.
        let first = s.iter().position(|l| l.contains("clanker — v")).unwrap();
        let last = s
            .iter()
            .rposition(|l| l.contains("F3") || l.contains("to quit"))
            .unwrap();
        let bottom = s.iter().position(|l| l.starts_with('╭')).unwrap();
        assert!(first > 1, "{all}");
        assert!(
            ((first - 1) as i64 - (bottom - 1 - last) as i64).abs() <= 2,
            "{all}"
        );
        // No forced left indent.
        assert!(!all.contains("  clanker v"), "{all}");
    }

    #[test]
    fn welcome_vim_mode_lists_vim_keys() {
        let mut a = app();
        vim(&mut a);
        let s = screen(&mut a, 80, 24);
        let all = s.join("\n");
        for needle in ["type  i ", "to type", "Esc Enter", ":help", ":quit"] {
            assert!(all.contains(needle), "{needle}\n{all}");
        }
        assert!(!all.contains("/help"), "{all}");
    }

    #[test]
    fn welcome_hints_follow_text_hints() {
        let mut a = app();
        a.on_ui(UiOp::Options {
            values: serde_json::json!({ "text.hints": [{ "key": "<C-p>", "desc": "commands" }] }),
        });
        let s = screen(&mut a, 80, 24).join("\n");
        assert!(
            row_with(&screen(&mut a, 80, 24), "commands").contains("<C-p>"),
            "{s}"
        );
        a.on_ui(UiOp::Options {
            values: serde_json::json!({ "text.hints": false }),
        });
        let s = screen(&mut a, 80, 24).join("\n");
        // (The input placeholder also says "commands".)
        assert!(
            !s.lines()
                .any(|l| l.contains("commands") && !l.starts_with('│')),
            "{s}"
        );
        assert!(s.contains("for help"), "{s}");
    }

    #[test]
    fn welcome_custom_texts_and_hidden_help() {
        let mut a = app();
        a.on_ui(UiOp::Settings {
            value: serde_json::json!({ "welcome": "My own greeting" }),
        });
        a.on_ui(UiOp::Options {
            values: serde_json::json!({ "text.welcome": "Hello! {cmd}help lists everything." }),
        });
        let s = screen(&mut a, 80, 24);
        let all = s.join("\n");
        assert!(all.contains("My own greeting"), "{all}");
        assert!(!all.contains("Bring-your-own-key"), "{all}");
        let custom = row_with(&s, "Hello! /help lists everything.");
        let c = col(custom, "Hello!");
        let right = 80 - custom.chars().count();
        assert!((c as i64 - right as i64).abs() <= 1, "{all}");
        assert!(!all.contains("type  "), "{all}");

        a.on_ui(UiOp::Options {
            values: serde_json::json!({ "text.welcome": false }),
        });
        let all = screen(&mut a, 80, 24).join("\n");
        assert!(!all.contains("Hello!"), "{all}");
        assert!(!all.contains("type  "), "{all}");
        assert!(all.contains("My own greeting"), "{all}");

        // An empty ui.welcome hides the paragraph.
        a.on_ui(UiOp::Settings {
            value: serde_json::json!({ "welcome": "" }),
        });
        let all = screen(&mut a, 80, 24).join("\n");
        assert!(!all.contains("My own greeting"), "{all}");
        assert!(all.contains("clanker — v"), "{all}");
    }

    #[test]
    fn welcome_loading_before_config_is_ready() {
        let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();
        let mut a = App::new(tx);
        let s = screen(&mut a, 80, 24);
        let all = s.join("\n");
        assert!(all.contains("loading config…"), "{all}");
        assert!(!all.contains("type  "), "{all}");
        let l = row_with(&s, "loading config…");
        let c = col(l, "loading");
        assert!(
            (c as i64 - (80 - l.chars().count()) as i64).abs() <= 1,
            "{all}"
        );
    }

    #[test]
    fn welcome_ascii_glyphs() {
        let mut a = app();
        a.on_ui(UiOp::Options {
            values: serde_json::json!({ "glyphs": "ascii" }),
        });
        let all = screen(&mut a, 80, 24).join("\n");
        assert!(all.contains("clanker - v"), "{all}");
        assert!(all.is_ascii(), "{all}");
    }

    #[test]
    fn welcome_tiny_terminal_keeps_the_title() {
        for (w, h) in [(30, 6), (20, 5), (12, 4), (8, 3), (3, 3), (1, 1)] {
            let mut a = app();
            let all = screen(&mut a, w, h).join("\n");
            if w >= 20 {
                assert!(all.contains("clanker"), "{w}x{h}\n{all}");
            }
            let mut a = app();
            vim(&mut a);
            let _ = screen(&mut a, w, h);
        }
    }

    #[test]
    fn welcome_multi_pane_uses_the_inner_bordered_area() {
        let mut a = app();
        a.load_pane_for_test("r1", "one", vec![]);
        a.load_pane_for_test("r2", "two", vec![]);
        let s = screen(&mut a, 80, 24);
        let all = s.join("\n");
        // Both panes are bordered and empty: each shows the title.
        assert_eq!(all.matches("clanker — v").count(), 2, "{all}");
        // Every welcome row stays inside the left pane's border (columns 1..39).
        for l in &s {
            if l.contains("type") || l.contains("Bring") || l.contains("reminders") {
                assert!(l.starts_with('│'), "{l}\n{all}");
                let left: String = l.chars().skip(1).take(38).collect();
                let right: String = l.chars().skip(41).take(38).collect();
                assert_eq!(left.trim(), right.trim(), "{l}\n{all}");
            }
        }
    }

    #[test]
    fn welcome_wrap_spans_keeps_styles() {
        let a = Style::new().add_modifier(Modifier::BOLD);
        let b = Style::new();
        let spans = vec![
            Span::styled("type  ", b),
            Span::styled("Enter", a),
            Span::styled("   to send", b),
        ];
        let rows = wrap_spans(&spans, 10);
        let joined: Vec<String> = rows
            .iter()
            .map(|r| r.iter().map(|s| s.content.as_ref()).collect())
            .collect();
        assert!(joined.len() > 1, "{joined:?}");
        assert_eq!(
            joined.join(" ").split_whitespace().collect::<Vec<_>>(),
            ["type", "Enter", "to", "send"]
        );
        let enter: Vec<_> = rows
            .iter()
            .flatten()
            .filter(|s| s.content.contains("Enter"))
            .collect();
        assert!(enter.iter().all(|s| s.style == a));
    }
}

#[cfg(test)]
mod symmetry_tests {
    use super::*;
    use crate::harness::events::{Event, EventBody};
    use crate::harness::front::{FrontEvent, KeyTarget, Segment, UiKey, UiOp};
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;
    use ratatui::buffer::Buffer;

    fn app() -> App {
        let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
        std::mem::forget(rx);
        let mut app = App::new(tx);
        app.on_front(FrontEvent::Ready {
            config: String::new(),
            generation: 1,
        });
        app
    }

    fn key(mode: &str, key: &str, desc: &str) -> UiKey {
        UiKey {
            mode: mode.into(),
            key: key.into(),
            desc: desc.into(),
            target: KeyTarget::Builtin("help".into()),
            remap: false,
        }
    }

    fn buf(app: &mut App, w: u16, h: u16) -> Buffer {
        let mut term = Terminal::new(TestBackend::new(w, h)).unwrap();
        term.draw(|f| crate::view::draw(f, app)).unwrap();
        term.backend().buffer().clone()
    }

    fn rows(b: &Buffer) -> Vec<String> {
        (0..b.area.height)
            .map(|y| {
                (0..b.area.width)
                    .map(|x| b[(x, y)].symbol())
                    .collect::<String>()
            })
            .collect()
    }

    /// First and last column in [x0, x1) of row y that is not blank.
    fn ink(b: &Buffer, y: u16, x0: u16, x1: u16) -> Option<(u16, u16)> {
        let xs: Vec<u16> = (x0..x1)
            .filter(|&x| {
                let c = &b[(x, y)];
                c.symbol() != " " || c.bg != ratatui::style::Color::Reset
            })
            .collect();
        Some((*xs.first()?, *xs.last()?))
    }

    #[test]
    fn vim_mode_hides_default_function_key_hints_but_standard_keeps_them() {
        for vim in [false, true] {
            let mut a = app();
            a.on_ui(UiOp::Settings {
                value: serde_json::json!({ "welcome": "Hello there" }),
            });
            let m = if vim { "n" } else { "e" };
            if vim {
                a.on_ui(UiOp::Options {
                    values: serde_json::json!({ "editor.mode": "vim" }),
                });
            }
            a.on_ui(UiOp::Keymaps {
                items: vec![
                    key(m, "<C-k>", "transcript"),
                    key(m, "<F1>", "help"),
                    key(m, "<C-p>", "commands"),
                    key(m, "<F2>", "model"),
                    key(m, "<F3>", "chats"),
                    key(m, "<F4>", "theme"),
                    key(m, "<S-F6>", "previous pane"),
                    key(m, "<C-F12>", "twelfth"),
                    key(m, "<Space>t", "theme"),
                ],
            });
            let s = rows(&buf(&mut a, 120, 30)).join("\n");
            for f in ["F1", "F2", "F3", "F4"] {
                assert_eq!(s.contains(f), !vim, "vim={vim} {f}\n{s}");
            }
            if vim {
                // The Vim equivalent takes the function key's slot, and the
                // later function-key hints stay hidden too.
                assert!(s.contains("theme"), "{s}");
                for f in ["F6", "F12", "previous pane", "twelfth"] {
                    assert!(!s.contains(f), "{f}\n{s}");
                }
            } else {
                assert!(s.contains("previous pane") || s.contains("theme"), "{s}");
            }
            assert!(s.contains("transcript") && s.contains("commands"), "{s}");
        }
    }

    #[test]
    fn custom_text_hints_are_shown_as_configured_in_vim_mode() {
        let mut a = app();
        a.on_ui(UiOp::Options {
            values: serde_json::json!({ "editor.mode": "vim", "text.hints": [{ "key": "<F1>", "desc": "help" }] }),
        });
        let s = rows(&buf(&mut a, 100, 30)).join("\n");
        assert!(s.contains("<F1>"), "{s}");
    }

    fn ev(seq: u64, user: bool, text: &str) -> Event {
        Event {
            run_id: String::new(),
            seq,
            ts: 0,
            body: if user {
                EventBody::UserMessage {
                    text: text.into(),
                    source: String::new(),
                    attachments: vec![],
                }
            } else {
                EventBody::ModelResponse {
                    original: None,
                    provider: "p".into(),
                    model: "m".into(),
                    text: text.into(),
                    tool_calls: vec![],
                    usage: Default::default(),
                }
            },
        }
    }

    #[test]
    fn transcript_has_two_column_margins_on_both_sides() {
        let fence = "~F~";
        // Unbroken runs fill every row up to the wrap width.
        let long = "abcdefghij".repeat(40);
        let code = format!(
            "Intro paragraph that is long enough to wrap across the pane several times: {long}\n\n{fence}rust\nlet x = \"{}\";\n{fence}\n\nDone.",
            "c".repeat(200)
        )
        .replace(fence, "```");
        let mut a = app();
        a.load_pane_for_test("r1", "chat", vec![ev(1, true, &long), ev(2, false, &code)]);
        let w = 90u16;
        let b = buf(&mut a, w, 40);
        let r = rows(&b);
        let all = r.join("\n");
        let mut checked_text = 0;
        let mut checked_code = 0;
        for (yi, line) in r.iter().enumerate() {
            let y = yi as u16;
            if yi == 0 || line.starts_with('╭') || line.starts_with('│') || line.starts_with('╰')
            {
                continue;
            }
            let Some((first, last)) = ink(&b, y, 0, w) else {
                continue;
            };
            assert!(last <= w - 3, "row reaches {last}\n{line}\n{all}");
            if line.contains('│') {
                assert_eq!(first, 2, "{line}\n{all}");
                assert!(last <= w - 3, "code ends at {last}\n{line}\n{all}");
                if last == w - 3 {
                    checked_code += 1;
                }
            } else if line.trim_end().chars().count() as u16 >= w - 3 {
                assert_eq!(first, 2, "{line}\n{all}");
                assert_eq!(last, w - 3, "row ends at {last}\n{line}\n{all}");
                checked_text += 1;
            }
        }
        assert!(checked_text > 0 && checked_code > 0, "{all}");
    }

    #[test]
    fn header_keeps_one_column_on_the_right_and_footer_unchanged() {
        let mut a = app();
        a.on_ui(UiOp::Status {
            segments: vec![Segment {
                text: "x".repeat(200),
                style: String::new(),
                badge: false,
            }],
        });
        let w = 60u16;
        let b = buf(&mut a, w, 20);
        assert_eq!(b[(w - 1, 0)].symbol(), " ");
        assert_ne!(b[(w - 2, 0)].symbol(), " ");

        let mut a = app();
        a.on_ui(UiOp::Options {
            values: serde_json::json!({ "editor.mode": "vim" }),
        });
        let r = rows(&buf(&mut a, w, 20));
        let f = r.last().unwrap();
        assert!(
            f.starts_with(" NORMAL ") || f.starts_with(" INSERT "),
            "{f:?}"
        );
    }
}

#[cfg(test)]
mod tool_error_tests {
    use super::*;
    use crate::harness::events::{Event, EventBody};
    use crate::harness::front::FrontEvent;
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;

    fn app() -> App {
        let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
        std::mem::forget(rx);
        let mut app = App::new(tx);
        app.on_front(FrontEvent::Ready {
            config: String::new(),
            generation: 1,
        });
        app
    }

    fn ev(seq: u64, body: EventBody) -> Event {
        Event {
            run_id: String::new(),
            seq,
            ts: 0,
            body,
        }
    }

    fn error(seq: u64, source: &str, message: &str, fatal: bool) -> Event {
        ev(
            seq,
            EventBody::Error {
                source: source.into(),
                message: message.into(),
                fatal,
            },
        )
    }

    /// Draw the transcript of `events` and return its rows as plain text.
    fn screen(events: Vec<Event>) -> String {
        let mut a = app();
        a.load_pane_for_test("r1", "chat", events);
        let mut term = Terminal::new(TestBackend::new(100, 30)).unwrap();
        term.draw(|f| crate::view::draw(f, &mut a)).unwrap();
        let b = term.backend().buffer().clone();
        (0..b.area.height)
            .map(|y| {
                (0..b.area.width)
                    .map(|x| b[(x, y)].symbol())
                    .collect::<String>()
            })
            .collect::<Vec<_>>()
            .join("\n")
    }

    #[test]
    fn failed_tool_call_shows_only_its_result_block() {
        // A failing Lua tool records a non-fatal `tool:<name>` error and then
        // the failed `ToolResult`; only the result block belongs on screen.
        let s = screen(vec![
            error(1, "tool:case_record", "error: unknown source_id: S1", false),
            ev(
                2,
                EventBody::ToolResult {
                    call_id: "c1".into(),
                    name: "case_record".into(),
                    content: "error: unknown source_id: S1".into(),
                    is_error: true,
                    original: None,
                },
            ),
        ]);
        assert!(s.contains("case_record failed"), "{s}");
        assert!(s.contains("unknown source_id: S1"), "{s}");
        assert!(!s.contains("Fatal error"), "{s}");
        assert!(!s.contains("tool:case_record"), "{s}");
    }

    #[test]
    fn fatal_error_is_still_shown() {
        let s = screen(vec![error(1, "harness", "disk full", true)]);
        assert!(s.contains("Fatal error"), "{s}");
        assert!(s.contains("harness: disk full"), "{s}");
    }
}
