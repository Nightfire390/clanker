//! The terminal frontend (spec Q4): a renderer and input surface driven
//! entirely by [`FrontEvent`]s. It owns no agent logic: commands, keys,
//! themes, the status line and which runs are shown all come from the
//! config through `h.api.ui`; text the user submits goes back to the config's
//! `input` hook.

use crate::harness::events::{Event, EventBody};
use crate::harness::front::{
    Completion, FrontEvent, HostCmd, KeyTarget, Level, PBlock, PickSpec, RunStatus, Segment,
    UiAttachment, UiCommand, UiKey, UiOp, UiPane,
};
use crate::input::Input;
use crate::keymap::{Resolver, Step};
use crate::keys::KeyBinding;
use crate::theme::Theme;
use crate::transcript::{Doc, TOut, TState};
use crate::vim::{Mode as VimMode, Outcome, Register, Vim};
use crossterm::event::{
    Event as TermEvent, KeyCode, KeyEvent, KeyEventKind, KeyModifiers, MouseEventKind,
};
use serde_json::Value;
use std::collections::{BTreeMap, HashMap, VecDeque};
use std::time::{Duration, Instant};
use tokio::sync::mpsc::UnboundedSender;

pub struct Pane {
    pub run: String,
    pub name: String,
    pub events: Vec<Event>,
    /// Text streamed by an in-flight model request.
    pub streaming: Option<String>,
    pub status: RunStatus,
    pub activity: String,
    /// Lines scrolled up from the bottom (0 = follow).
    pub scroll: usize,
    /// Rendered history (see `view::layout_pane`) and the streaming part.
    pub cache: Option<crate::view::PaneCache>,
    pub stream: crate::view::Out,
    /// The transcript cursor.
    pub ts: TState,
}

impl Pane {
    fn new(run: String, name: String, events: Vec<Event>) -> Self {
        Self {
            run,
            name,
            events,
            streaming: None,
            status: RunStatus::Stopped,
            activity: String::new(),
            scroll: 0,
            cache: None,
            stream: crate::view::Out::default(),
            ts: TState::default(),
        }
    }
}

#[derive(Clone)]
pub enum PickKind {
    Lua(PickSpec),
    Palette(Vec<PaletteEntry>),
}

#[derive(Clone)]
pub enum PaletteEntry {
    Command(UiCommand),
    Action(String),
}

pub struct PickState {
    pub title: String,
    pub labels: Vec<(String, String)>,
    pub filter: String,
    /// Index into `visible()`.
    pub sel: usize,
    pub kind: PickKind,
}

impl PickState {
    pub fn visible(&self) -> Vec<usize> {
        let f = self.filter.to_lowercase();
        (0..self.labels.len())
            .filter(|&i| {
                f.is_empty()
                    || self.labels[i].0.to_lowercase().contains(&f)
                    || self.labels[i].1.to_lowercase().contains(&f)
            })
            .collect()
    }
    fn selected(&self) -> Option<usize> {
        self.visible().get(self.sel).copied()
    }
}

pub enum Overlay {
    None,
    Help(u16),
    Pick(Box<PickState>),
    /// A read-only text view (attachment previews).
    View(Box<TextView>),
}

pub struct TextView {
    pub title: String,
    pub lines: Vec<String>,
    pub offset: usize,
}

impl TextView {
    pub fn new(title: impl Into<String>, text: &str) -> Self {
        Self {
            title: title.into(),
            lines: text.lines().map(|l| l.replace('\t', "    ")).collect(),
            offset: 0,
        }
    }
}

pub struct Popup {
    pub items: Vec<Completion>,
    pub sel: usize,
}

pub struct Settings {
    pub tool_preview_lines: usize,
    pub input_max_rows: usize,
    pub welcome: String,
}

pub struct EditorOpts {
    /// Copy yanks to the system clipboard with OSC 52.
    pub osc52: bool,
    pub timeout: Duration,
    pub which_key: bool,
    pub start: VimMode,
}

/// A resolved key: a mapping to run or a key for the editor.
enum Fired {
    Map(UiKey),
    Key(KeyEvent),
}

/// How far `remap = true` mappings may expand into each other.
const MAX_REMAP_DEPTH: usize = 20;
/// Which-key appears once a sequence has waited this long.
pub const WHICH_KEY_DELAY: Duration = Duration::from_millis(250);

pub struct App {
    pub tx: UnboundedSender<HostCmd>,
    pub ready: bool,
    pub generation: u64,
    pub config: String,
    pub theme: Theme,
    pub themes: BTreeMap<String, Theme>,
    pub theme_name: String,
    pub commands: Vec<UiCommand>,
    /// Mappings per editor mode letter (`e`, `n`, `i`, `v`, `c`).
    pub maps: BTreeMap<char, Vec<(Vec<KeyBinding>, UiKey)>>,
    pub resolver: Resolver,
    /// The Vim editor, when `editor.mode` is "vim".
    pub vim: Option<Vim>,
    pub opts: EditorOpts,
    /// The draft saved while the `:` command line is open.
    pub cmdline_draft: Option<Input>,
    /// The transcript (not the input box) has the keyboard.
    pub tfocus: bool,
    /// The last yank, for the standard editor's paste and a later Vim editor.
    pub yank: Option<Register>,
    /// OSC 52 sequences to write to the terminal (clipboard).
    pub osc_out: Vec<String>,
    pub status: Vec<Segment>,
    pub settings: Settings,
    pub panes: Vec<Pane>,
    pub focus: usize,
    pub input: Input,
    pub history: Vec<String>,
    pub hist_pos: Option<usize>,
    pub overlay: Overlay,
    pub popup: Option<Popup>,
    pub popup_dismissed: Option<String>,
    pub comp_req: u64,
    pub comp_pending: Option<(u64, String)>,
    pub flash: Option<(Level, String, Instant)>,
    pub spinner: usize,
    pub quit: bool,
    pub last_ctrl_c: Option<Instant>,
    pub chat_height: usize,
    /// Keys typed since `q{reg}`: (register, keys).
    pub rec: Option<(char, Vec<KeyEvent>)>,
    /// Keys of a running macro that are still to be fed.
    macro_q: VecDeque<KeyEvent>,
    macro_running: bool,
    /// The `:` completion menu was opened with Tab (and not closed since).
    cmd_menu: bool,
    /// The cmdline text currently shows a menu item (Tab cycles from here).
    wild: bool,
    /// All resolved editor options (`h.api.ui.set_option`), including `text.*`.
    pub options: Value,
    /// Pending attachments (chips above the input).
    pub attachments: Vec<UiAttachment>,
    /// The layout tree (None: the built-in one).
    pub layout: Option<crate::layout::LayoutNode>,
    /// Panes and floats defined by the config.
    pub pane_defs: Vec<UiPane>,
    /// Lua panes' rendered content.
    pub pane_content: HashMap<String, PaneView>,
    pub hidden: Vec<String>,
    /// The custom pane (or float) with the keyboard.
    pub pane_focus: Option<String>,
    /// Transcript panes (`h.api.ui.pane{ run = ... }`) by pane id.
    pub embeds: BTreeMap<String, Pane>,
    /// Where each pane was drawn last frame (layout order, then floats).
    pub pane_rects: Vec<(String, ratatui::layout::Rect)>,
    /// Inner size and focus last reported to the harness, per Lua pane.
    pub pane_sizes: HashMap<String, (u16, u16, bool)>,
    /// Mappings per custom pane mode (`pane:<mode>`), as declared.
    pub pane_maps: BTreeMap<String, Vec<(Vec<KeyBinding>, UiKey)>>,
    /// Per pane mode: its own mappings, then the `p` (any pane) ones.
    pane_merged: BTreeMap<String, Vec<(Vec<KeyBinding>, UiKey)>>,
}

/// A Lua pane's latest content.
#[derive(Debug, Clone, Default)]
pub struct PaneView {
    pub blocks: Vec<PBlock>,
    pub error: Option<String>,
    /// First line shown.
    pub scroll: usize,
}

/// Most keys a macro may feed (runaway recursion guard).
const MACRO_BUDGET: usize = 100_000;

const NO_COLOR: fn() -> bool = || std::env::var_os("NO_COLOR").is_some_and(|v| !v.is_empty());

impl App {
    pub fn new(tx: UnboundedSender<HostCmd>) -> Self {
        let theme = if NO_COLOR() {
            Theme::mono()
        } else {
            Theme::fallback()
        };
        Self {
            tx,
            ready: false,
            generation: 0,
            config: String::new(),
            theme,
            themes: BTreeMap::new(),
            theme_name: "default".into(),
            commands: vec![],
            maps: BTreeMap::new(),
            resolver: Resolver::default(),
            vim: None,
            opts: EditorOpts {
                osc52: true,
                timeout: Duration::from_millis(1000),
                which_key: true,
                start: VimMode::Normal,
            },
            cmdline_draft: None,
            tfocus: false,
            yank: None,
            attachments: Vec::new(),
            osc_out: vec![],
            status: vec![],
            settings: Settings {
                tool_preview_lines: 6,
                input_max_rows: 8,
                welcome: String::new(),
            },
            panes: vec![],
            focus: 0,
            input: Input::default(),
            history: vec![],
            hist_pos: None,
            overlay: Overlay::None,
            popup: None,
            popup_dismissed: None,
            comp_req: 0,
            comp_pending: None,
            flash: None,
            spinner: 0,
            quit: false,
            last_ctrl_c: None,
            chat_height: 20,
            rec: None,
            macro_q: VecDeque::new(),
            macro_running: false,
            cmd_menu: false,
            wild: false,
            options: Value::Null,
            layout: None,
            pane_defs: vec![],
            pane_content: HashMap::new(),
            hidden: vec![],
            pane_focus: None,
            embeds: BTreeMap::new(),
            pane_rects: vec![],
            pane_sizes: HashMap::new(),
            pane_maps: BTreeMap::new(),
            pane_merged: BTreeMap::new(),
        }
    }

    #[cfg(test)]
    pub fn load_pane_for_test(&mut self, run: &str, name: &str, events: Vec<Event>) {
        self.panes.push(Pane::new(run.into(), name.into(), events));
        self.focus = self.panes.len() - 1;
    }

    pub fn send(&self, c: HostCmd) {
        let _ = self.tx.send(c);
    }

    pub fn flash(&mut self, level: Level, text: impl Into<String>) {
        self.flash = Some((level, text.into(), Instant::now()));
    }

    pub fn flash_active(&self) -> bool {
        self.flash.as_ref().is_some_and(|(l, _, t)| {
            let ttl = if *l >= Level::Error { 10 } else { 5 };
            t.elapsed() < Duration::from_secs(ttl)
        })
    }

    pub fn focused(&self) -> Option<&Pane> {
        self.panes.get(self.focus)
    }

    pub fn busy(&self) -> bool {
        self.panes
            .iter()
            .any(|p| p.status == RunStatus::Busy || p.streaming.is_some())
    }

    // ----- harness events ---------------------------------------------------

    pub fn on_front(&mut self, ev: FrontEvent) {
        match ev {
            FrontEvent::Preview { title, text } => {
                self.overlay = Overlay::View(Box::new(TextView::new(title, &text)));
            }
            FrontEvent::Ready { config, generation } => {
                self.ready = true;
                self.generation = generation;
                self.config = config;
            }
            FrontEvent::Event { run, event } => {
                for p in self.panes.iter_mut().chain(self.embeds.values_mut()) {
                    if p.run != run {
                        continue;
                    }
                    match &event.body {
                        EventBody::ModelRequest { .. } => p.streaming = Some(String::new()),
                        EventBody::ModelResponse { .. }
                        | EventBody::ModelInterrupted { .. }
                        | EventBody::ModelError { .. } => p.streaming = None,
                        _ => {}
                    }
                    p.events.push(event.clone());
                }
            }
            FrontEvent::Delta { run, text } => {
                for p in self
                    .panes
                    .iter_mut()
                    .chain(self.embeds.values_mut())
                    .filter(|p| p.run == run)
                {
                    p.streaming.get_or_insert_with(String::new).push_str(&text);
                }
            }
            FrontEvent::RunStatus {
                run,
                name,
                status,
                activity,
            } => {
                for p in self
                    .panes
                    .iter_mut()
                    .chain(self.embeds.values_mut())
                    .filter(|p| p.run == run)
                {
                    p.name = name.clone();
                    p.status = status;
                    p.activity = activity.clone();
                    if status != RunStatus::Busy {
                        p.streaming = None;
                    }
                }
            }
            FrontEvent::Notify { level, text } => {
                if level >= Level::Info {
                    self.flash(level, text);
                }
            }
            FrontEvent::Ui(op) => self.on_ui(op),
            FrontEvent::Completions { req, items } => {
                if let Some((r, input)) = &self.comp_pending {
                    if *r == req && *input == self.input.text {
                        // Dynamic completions are bare argument values: complete
                        // them into the full "/command value" line.
                        let cmd = input[1..].split_once(' ').map(|(c, _)| c).unwrap_or("");
                        let items: Vec<Completion> = items
                            .into_iter()
                            .map(|mut c| {
                                if !c.value.starts_with('/') {
                                    c.value = format!("/{cmd} {}", c.value);
                                }
                                c
                            })
                            .filter(|c| c.value != *input)
                            .collect();
                        self.popup = if items.is_empty() {
                            None
                        } else {
                            Some(Popup { items, sel: 0 })
                        };
                        self.comp_pending = None;
                    }
                }
            }
            FrontEvent::McpReply { .. } | FrontEvent::Idle { .. } | FrontEvent::Exit => {}
        }
    }

    pub fn on_ui(&mut self, op: UiOp) {
        match op {
            UiOp::Attachments { items } => self.attachments = items,
            UiOp::Commands { items } => self.commands = items,
            UiOp::Keymaps { items } => {
                self.maps.clear();
                self.pane_maps.clear();
                for k in items {
                    if let Ok(b) = crate::keymap::parse(&k.key, &[]) {
                        if let Some(pm) = k.mode.strip_prefix("pane:") {
                            self.pane_maps
                                .entry(pm.to_string())
                                .or_default()
                                .push((b, k));
                            continue;
                        }
                        let m = k.mode.chars().next().unwrap_or('e');
                        self.maps.entry(m).or_default().push((b, k));
                    }
                }
                self.merge_pane_maps();
                self.resolver.clear();
            }
            UiOp::Options { values } => self.apply_options(&values),
            UiOp::Themes { items } => {
                let (map, errs) = crate::theme::build(&items);
                for e in errs {
                    self.flash(Level::Warn, e);
                }
                self.themes = map;
                self.apply_theme(&self.theme_name.clone());
            }
            UiOp::SetTheme { name } => self.apply_theme(&name),
            UiOp::Status { segments } => self.status = segments,
            UiOp::Settings { value } => {
                if let Some(n) = value.get("tool_preview_lines").and_then(Value::as_u64) {
                    self.settings.tool_preview_lines = n as usize;
                }
                if let Some(n) = value.get("input_max_rows").and_then(Value::as_u64) {
                    self.settings.input_max_rows = (n as usize).max(1);
                }
                if let Some(s) = value.get("welcome").and_then(Value::as_str) {
                    self.settings.welcome = s.to_string();
                }
                for p in &mut self.panes {
                    p.cache = None;
                }
            }
            UiOp::History { run, name, events } => {
                let streaming = in_flight(&events);
                match self.panes.iter_mut().find(|p| p.run == run) {
                    Some(p) => {
                        p.name = name;
                        p.events = events;
                        p.cache = None;
                        p.streaming = streaming;
                    }
                    None => {
                        let mut p = Pane::new(run, name, events);
                        p.streaming = streaming;
                        self.panes.push(p);
                    }
                }
            }
            UiOp::Show { runs, focus } => {
                let mut panes = std::mem::take(&mut self.panes);
                self.panes = runs
                    .iter()
                    .filter_map(|r| {
                        panes
                            .iter()
                            .position(|p| p.run == *r)
                            .map(|i| panes.swap_remove(i))
                    })
                    .collect();
                self.focus = focus.min(self.panes.len().saturating_sub(1));
            }
            UiOp::Pick { spec } => {
                let labels = spec
                    .items
                    .iter()
                    .map(|i| (i.label.clone(), i.hint.clone()))
                    .collect();
                let sel = spec.current.unwrap_or(0);
                self.overlay = Overlay::Pick(Box::new(PickState {
                    title: spec.title.clone(),
                    labels,
                    filter: String::new(),
                    sel,
                    kind: PickKind::Lua(spec),
                }));
                self.popup = None;
            }
            UiOp::SetInput { text } => {
                self.input.set(&text);
                self.popup_dismissed = None;
                self.refresh_popup();
            }
            UiOp::Action { name } => self.action(&name),
            UiOp::Layout { tree } => self.layout = tree,
            UiOp::Panes { items } => {
                self.pane_defs = items;
                let ids: Vec<String> = self.pane_defs.iter().map(|d| d.id.clone()).collect();
                self.pane_content.retain(|k, _| ids.contains(k));
                self.pane_sizes.retain(|k, _| ids.contains(k));
                self.embeds.retain(|k, _| ids.contains(k));
                self.check_pane_focus();
                self.merge_pane_maps();
            }
            UiOp::Hidden { ids } => {
                self.hidden = ids;
                self.check_pane_focus();
            }
            UiOp::PaneContent { id, blocks, error } => {
                let v = self.pane_content.entry(id).or_default();
                v.blocks = blocks;
                v.error = error;
            }
            UiOp::Embed {
                id,
                run,
                name,
                events,
            } => {
                let streaming = in_flight(&events);
                let mut p = Pane::new(run, name, events);
                p.streaming = streaming;
                self.embeds.insert(id, p);
            }
            UiOp::Focus { id } => self.focus_to(&id),
            UiOp::Quit => self.quit = true,
        }
    }

    fn apply_theme(&mut self, name: &str) {
        if NO_COLOR() {
            return;
        }
        if let Some(t) = self.themes.get(name) {
            self.theme = t.clone();
            self.theme_name = name.to_string();
            for p in &mut self.panes {
                p.cache = None;
            }
        }
    }

    // ----- terminal events --------------------------------------------------

    pub fn on_term(&mut self, ev: TermEvent) {
        match ev {
            TermEvent::Key(k) if k.kind != KeyEventKind::Release => self.on_key(k),
            TermEvent::Paste(s) => {
                if let Overlay::Pick(p) = &mut self.overlay {
                    p.filter.push_str(&s);
                    p.sel = 0;
                } else if self.paste_is_attachment(&s) {
                    self.send(HostCmd::Attach {
                        kind: "paste".into(),
                        name: "Pasted text".into(),
                        content: s.replace("\r\n", "\n").replace('\r', "\n"),
                    });
                } else {
                    self.input
                        .insert_str(&s.replace("\r\n", "\n").replace('\r', "\n"));
                    self.refresh_popup();
                }
            }
            TermEvent::Mouse(m) => match m.kind {
                MouseEventKind::ScrollUp => self.scroll(3, true),
                MouseEventKind::ScrollDown => self.scroll(3, false),
                _ => {}
            },
            _ => {}
        }
    }

    fn scroll(&mut self, n: usize, up: bool) {
        if self.transcript_focused() {
            self.with_doc(|ts, doc, _| ts.scroll_view(doc, n, up));
            return;
        }
        if let Some(p) = self.panes.get_mut(self.focus) {
            p.scroll = if up {
                p.scroll.saturating_add(n)
            } else {
                p.scroll.saturating_sub(n)
            };
        }
    }

    fn on_key(&mut self, k: KeyEvent) {
        let ctrl_c = k.code == KeyCode::Char('c') && k.modifiers.contains(KeyModifiers::CONTROL);
        if ctrl_c {
            self.resolver.clear();
            if self.pane_focus.is_some() && matches!(self.overlay, Overlay::None) {
                return self.focus_input();
            }
            if self.transcript_focused() {
                let p = &mut self.panes[self.focus];
                if p.ts.visual.is_some() || p.ts.prompt.is_some() || !p.ts.pending_keys().is_empty()
                {
                    p.ts.reset();
                    return;
                }
            }
            if let Some(v) = &self.vim {
                match v.mode {
                    VimMode::Command => return self.close_cmdline(),
                    VimMode::Visual
                    | VimMode::VisualLine
                    | VimMode::VisualBlock
                    | VimMode::Search => {
                        return self.vim_mode(VimMode::Normal);
                    }
                    VimMode::Normal if !v.pending_keys().is_empty() => {
                        return self.vim_mode(VimMode::Normal);
                    }
                    _ => {}
                }
            }
            return self.ctrl_c();
        }
        if !matches!(self.overlay, Overlay::None) {
            return self.overlay_key(k);
        }
        if let Some((_, keys)) = self.rec.as_mut() {
            keys.push(k);
        }
        // In Vim's insert and `:` modes Esc leaves the mode, popup or not.
        let vim_esc = k.code == KeyCode::Esc && self.vim.is_some();
        // The Tab-completion `:` line handles its own menu keys.
        let own_menu = self.in_cmdline() && self.cmdline_tab_mode();
        if self.popup.is_some()
            && !vim_esc
            && !own_menu
            && self.resolver.pending().is_empty()
            && matches!(self.map_mode(), 'e' | 'i' | 'c')
            && self.popup_key(k)
        {
            return;
        }
        self.feed_key(k, 0);
    }

    /// Cursor shape: block in Vim normal/visual, bar in insert and `:`.
    pub fn cursor_block(&self) -> Option<bool> {
        if self.transcript_focused() {
            return Some(true);
        }
        self.vim.as_ref().map(|v| {
            matches!(
                v.mode,
                VimMode::Normal | VimMode::Visual | VimMode::VisualLine | VimMode::VisualBlock
            )
        })
    }

    /// The keymap mode letter of the editor right now.
    pub fn map_mode(&self) -> char {
        if self.pane_focus.is_some() {
            return 'p';
        }
        if self.transcript_focused() {
            return if self.panes[self.focus].ts.visual.is_some() {
                'T'
            } else {
                't'
            };
        }
        self.vim.as_ref().map_or('e', |v| v.mode.map_mode())
    }

    pub fn transcript_focused(&self) -> bool {
        self.tfocus && self.pane_focus.is_none() && self.focus < self.panes.len()
    }

    /// The focused custom pane's definition.
    pub fn focused_def(&self) -> Option<&UiPane> {
        let id = self.pane_focus.as_deref()?;
        self.pane_defs.iter().find(|d| d.id == id)
    }

    fn merge_pane_maps(&mut self) {
        let generic = self.maps.get(&'p').cloned().unwrap_or_default();
        self.pane_merged.clear();
        let mut modes: Vec<String> = self.pane_defs.iter().map(|d| d.mode.clone()).collect();
        modes.extend(self.pane_maps.keys().cloned());
        for m in modes {
            let mut v = self.pane_maps.get(&m).cloned().unwrap_or_default();
            for g in &generic {
                if !v.iter().any(|(b, _)| *b == g.0) {
                    v.push(g.clone());
                }
            }
            self.pane_merged.insert(m, v);
        }
    }

    /// Drop the pane focus when that pane is gone or hidden.
    fn check_pane_focus(&mut self) {
        if let Some(id) = &self.pane_focus {
            let ok = self.pane_defs.iter().any(|d| d.id == *id && d.focusable)
                && !self.hidden.contains(id);
            if !ok {
                self.pane_focus = None;
                self.resolver.clear();
            }
        }
    }

    /// Give the keyboard to `id`: a pane id, "input" or "transcript".
    pub fn focus_to(&mut self, id: &str) {
        match id {
            "input" => self.focus_input(),
            "transcript" | "chats" => self.focus_transcript(),
            other => {
                let ok = self
                    .pane_defs
                    .iter()
                    .any(|d| d.id == other && d.focusable && d.kind != "builtin")
                    && !self.hidden.iter().any(|h| h == other);
                if ok {
                    self.pane_focus = Some(other.to_string());
                    self.popup = None;
                    self.resolver.clear();
                } else {
                    self.flash(Level::Warn, format!("pane '{other}' cannot take focus"));
                }
            }
        }
    }

    /// Focus targets in order: the input, the transcript, then focusable
    /// panes as drawn (layout order, then floats).
    pub fn focus_order(&self) -> Vec<String> {
        let mut v = vec!["input".to_string()];
        let drawn = |id: &str| self.pane_rects.iter().any(|(p, _)| p == id);
        if !self.panes.is_empty() && (drawn("chats") || self.pane_rects.is_empty()) {
            v.push("transcript".into());
        }
        for (id, _) in &self.pane_rects {
            if self
                .pane_defs
                .iter()
                .any(|d| d.id == *id && d.focusable && d.kind != "builtin")
                && !v.contains(id)
            {
                v.push(id.clone());
            }
        }
        v
    }

    fn cycle_focus(&mut self, step: isize) {
        let order = self.focus_order();
        let cur = match &self.pane_focus {
            Some(id) => id.clone(),
            None if self.transcript_focused() => "transcript".into(),
            None => "input".into(),
        };
        let i = order.iter().position(|o| *o == cur).unwrap_or(0) as isize;
        let n = order.len() as isize;
        let next = order[((i + step) % n + n) as usize % order.len()].clone();
        self.focus_to(&next);
    }

    /// Close float `id` (Esc / q, or the `close_float` action).
    pub fn close_float(&mut self, id: &str) {
        self.pane_defs.retain(|d| d.id != id);
        self.pane_content.remove(id);
        self.embeds.remove(id);
        if self.pane_focus.as_deref() == Some(id) {
            self.pane_focus = None;
        }
        self.resolver.clear();
        self.send(HostCmd::PaneClosed { id: id.to_string() });
    }

    /// A key no mapping took while a custom pane has the keyboard.
    fn pane_raw_key(&mut self, id: &str, k: KeyEvent) {
        let Some(def) = self.focused_def().cloned() else {
            self.pane_focus = None;
            return;
        };
        let plain = k.modifiers.is_empty() || k.modifiers == KeyModifiers::SHIFT;
        let closable = def.float.as_ref().is_some_and(|f| f.closable);
        if k.code == KeyCode::Esc
            || (closable && plain && k.code == KeyCode::Char('q') && !def.has_on_key)
        {
            if closable {
                return self.close_float(id);
            }
            return self.focus_input();
        }
        if def.has_on_key {
            let key = crate::keymap::notation(&[KeyBinding {
                code: k.code,
                mods: k.modifiers,
            }]);
            return self.send(HostCmd::PaneKey {
                id: id.to_string(),
                key,
            });
        }
        // Without on_key the built-in keys scroll the pane.
        let page = self
            .pane_rects
            .iter()
            .find(|(p, _)| p == id)
            .map_or(10, |(_, r)| r.height.saturating_sub(3).max(1) as usize);
        let delta: isize = match k.code {
            KeyCode::Char('j') | KeyCode::Down => 1,
            KeyCode::Char('k') | KeyCode::Up => -1,
            KeyCode::PageDown | KeyCode::Char(' ') => page as isize,
            KeyCode::PageUp => -(page as isize),
            KeyCode::Char('g') | KeyCode::Home => isize::MIN / 2,
            KeyCode::Char('G') | KeyCode::End => isize::MAX / 2,
            _ => return,
        };
        if let Some(p) = self.embeds.get_mut(id) {
            // Transcript scroll counts lines up from the bottom.
            p.scroll = (p.scroll as isize - delta).clamp(0, isize::MAX / 2) as usize;
        } else {
            let v = self.pane_content.entry(id.to_string()).or_default();
            v.scroll = (v.scroll as isize + delta).clamp(0, isize::MAX / 2) as usize;
        }
    }

    /// The focused pane's transcript state, when the transcript has focus.
    pub fn tstate(&self) -> Option<&TState> {
        self.transcript_focused()
            .then(|| &self.panes[self.focus].ts)
    }

    pub fn focus_transcript(&mut self) {
        if self.panes.is_empty() {
            self.flash(Level::Info, "no conversation yet");
            return;
        }
        self.pane_focus = None;
        self.tfocus = true;
        self.popup = None;
        self.resolver.clear();
        self.with_doc(|ts, doc, _| ts.place(doc));
    }

    pub fn focus_input(&mut self) {
        self.pane_focus = None;
        if let Some(p) = self.panes.get_mut(self.focus) {
            p.ts.reset();
        }
        self.tfocus = false;
        self.resolver.clear();
    }

    /// Run `f` with the focused pane's transcript state, rows and message
    /// sources.
    fn with_doc<R>(
        &mut self,
        f: impl FnOnce(&mut TState, &Doc, &dyn Fn(usize) -> Option<String>) -> R,
    ) -> Option<R> {
        let p = self.panes.get_mut(self.focus)?;
        let doc = Doc {
            a: p.cache.as_ref().map_or(&[][..], |c| c.out.rows.as_slice()),
            b: &p.stream.rows,
        };
        let (events, streaming) = (&p.events, p.streaming.as_deref());
        let src = |m: usize| msg_source(events, streaming, m);
        Some(f(&mut p.ts, &doc, &src))
    }

    fn transcript_key(&mut self, k: KeyEvent) {
        let Some(out) = self.with_doc(|ts, doc, src| ts.handle(doc, k, src)) else {
            self.tfocus = false;
            return;
        };
        match out {
            TOut::Handled => {}
            TOut::Unhandled => {
                if k.code == KeyCode::Esc {
                    self.focus_input();
                }
            }
            TOut::Yank(y) => self.store_yank(y.text, y.linewise, y.reg),
            TOut::Error(e) => self.flash(Level::Warn, e),
        }
    }

    /// A yank from the transcript: registers (shared with the input editor),
    /// the system clipboard (OSC 52) and a notice.
    pub fn store_yank(&mut self, text: String, linewise: bool, reg: Option<char>) {
        if text.is_empty() {
            self.flash(Level::Info, "nothing to yank");
            return;
        }
        if let Some(v) = self.vim.as_mut() {
            v.yank_external(reg, text.clone(), linewise);
        }
        let lines = text.lines().count().max(1);
        let what = if lines > 1 {
            format!("{lines} lines")
        } else {
            format!("{} chars", text.chars().count())
        };
        let mut note = format!("yanked {what}");
        if self.opts.osc52 && text.len() <= 1_000_000 {
            self.osc_out.push(crate::transcript::osc52(&text));
            note.push_str(" (clipboard)");
        }
        self.yank = Some(Register {
            text,
            linewise,
            block: false,
        });
        self.flash(Level::Info, note);
    }

    fn transcript_jump(&mut self, code: bool, fwd: bool) {
        if !self.transcript_focused() {
            self.focus_transcript();
        }
        if self.with_doc(|ts, doc, _| ts.jump(doc, code, fwd, 1)) == Some(false) {
            let what = if code { "code block" } else { "message" };
            let dir = if fwd { "next" } else { "previous" };
            self.flash(Level::Info, format!("no {dir} {what}"));
        }
    }

    /// Mappings of the current mode.
    pub fn mode_maps(&self) -> &[(Vec<KeyBinding>, UiKey)] {
        if let Some(d) = self.focused_def() {
            if let Some(v) = self.pane_merged.get(&d.mode) {
                return v.as_slice();
            }
        }
        self.maps
            .get(&self.map_mode())
            .map_or(&[], |v| v.as_slice())
    }

    fn vim_pending(&self) -> bool {
        if let Some(ts) = self.tstate() {
            return !ts.pending_keys().is_empty() || ts.prompt.is_some();
        }
        self.vim
            .as_ref()
            .is_some_and(|v| !v.pending_keys().is_empty() || v.mode == VimMode::Search)
    }

    fn resolve_steps(&self, steps: Vec<Step>) -> Vec<Fired> {
        let maps = self.mode_maps();
        steps
            .into_iter()
            .filter_map(|s| match s {
                Step::Mapped(i) => maps.get(i).map(|(_, k)| Fired::Map(k.clone())),
                Step::Key(e) => Some(Fired::Key(e)),
            })
            .collect()
    }

    fn feed_key(&mut self, k: KeyEvent, depth: usize) {
        // An unfinished Vim command (a count, operator, register or f/t/r
        // target) takes the following keys literally, as Vim does.
        if self.vim_pending() {
            return self.raw_key(k);
        }
        let steps = {
            let mut r = std::mem::take(&mut self.resolver);
            let maps = self.mode_maps();
            let lhs: Vec<&[KeyBinding]> = maps.iter().map(|(b, _)| b.as_slice()).collect();
            let steps = r.feed(&lhs, k, Instant::now());
            self.resolver = r;
            steps
        };
        let fired = self.resolve_steps(steps);
        self.run_fired(fired, depth);
    }

    fn run_fired(&mut self, fired: Vec<Fired>, depth: usize) {
        for f in fired {
            match f {
                Fired::Map(m) => self.run_map(m, depth),
                Fired::Key(e) => self.raw_key(e),
            }
        }
        // A key that fell through started a Vim command (`g` of `gg` while
        // `gt` is mapped): what is still waiting belongs to that command.
        if self.vim_pending() && !self.resolver.pending().is_empty() {
            let rest = self.resolver.pending().to_vec();
            self.resolver.clear();
            for e in rest {
                self.raw_key(e);
            }
        }
    }

    fn run_map(&mut self, m: UiKey, depth: usize) {
        match m.target {
            KeyTarget::Builtin(a) => self.action(&a),
            KeyTarget::Lua {
                generation,
                callback,
            } => self.send(HostCmd::Invoke {
                generation,
                callback,
                arg: serde_json::json!({ "mode": m.mode, "lhs": m.key }),
            }),
            KeyTarget::Keys(s) => {
                let Ok(keys) = crate::keymap::parse(&s, &[]) else {
                    return;
                };
                for b in keys {
                    let e = KeyEvent::new(b.code, b.mods);
                    if m.remap && depth < MAX_REMAP_DEPTH {
                        self.feed_key(e, depth + 1);
                    } else {
                        self.raw_key(e);
                    }
                }
            }
        }
    }

    /// Called on every UI tick: fires a mapping whose `timeoutlen` expired.
    /// Returns true when the screen needs a redraw.
    pub fn on_tick(&mut self) -> bool {
        if self.resolver.pending().is_empty() {
            return false;
        }
        let steps = {
            let mode = self.map_mode();
            let maps = self.maps.get(&mode).map_or(&[][..], |v| v.as_slice());
            let lhs: Vec<&[KeyBinding]> = maps.iter().map(|(b, _)| b.as_slice()).collect();
            self.resolver.tick(&lhs, Instant::now(), self.opts.timeout)
        };
        let fired = self.resolve_steps(steps);
        if fired.is_empty() {
            return self.which_key().is_some();
        }
        self.run_fired(fired, 0);
        true
    }

    /// The which-key popup: pending keys and the mappings that complete them.
    pub fn which_key(&self) -> Option<(String, Vec<(String, String)>)> {
        if !self.opts.which_key {
            return None;
        }
        let since = self.resolver.since()?;
        if since.elapsed() < WHICH_KEY_DELAY.min(self.opts.timeout) {
            return None;
        }
        let maps = self.mode_maps();
        let lhs: Vec<&[KeyBinding]> = maps.iter().map(|(b, _)| b.as_slice()).collect();
        let cont = self.resolver.continuations(&lhs);
        if cont.is_empty() {
            return None;
        }
        let pending: Vec<KeyBinding> = self
            .resolver
            .pending()
            .iter()
            .map(|e| KeyBinding {
                code: e.code,
                mods: e.modifiers,
            })
            .collect();
        let mut items: Vec<(String, String)> = cont
            .into_iter()
            .map(|(i, rest)| (crate::keymap::notation(&rest), key_desc(&maps[i].1)))
            .collect();
        items.sort();
        Some((crate::keymap::display(&pending), items))
    }

    fn raw_key(&mut self, k: KeyEvent) {
        if let Some(id) = self.pane_focus.clone() {
            return self.pane_raw_key(&id, k);
        }
        if self.transcript_focused() {
            return self.transcript_key(k);
        }
        let Some(v) = self.vim.as_mut() else {
            return self.std_key(k);
        };
        if v.mode == VimMode::Command {
            return self.cmdline_key(k);
        }
        let out = v.handle(&mut self.input, k);
        if let Some(m) = v.take_message() {
            self.flash(Level::Warn, m);
        }
        match out {
            Outcome::Cmdline => return self.open_cmdline(),
            Outcome::MacroRecord(c) => self.rec = Some((c, vec![])),
            Outcome::MacroStop(reg) => {
                if let Some((r, mut keys)) = self.rec.take() {
                    keys.pop(); // the `q` that stopped it
                    if let Some(v) = self.vim.as_mut() {
                        v.store_macro(r, &keys);
                    }
                    let _ = reg;
                }
            }
            Outcome::MacroPlay(reg, n) => self.play_macro(reg, n),
            Outcome::Edge { .. } if self.macro_running => {}
            Outcome::Edge { up } => {
                self.action(if up { "history_prev" } else { "history_next" });
                if let Some(v) = self.vim.as_mut() {
                    if v.mode == VimMode::Normal {
                        v.set_mode(VimMode::Normal, &mut self.input);
                    }
                }
            }
            Outcome::EscIdle => {
                if let Some(p) = self
                    .focused()
                    .filter(|p| p.status == RunStatus::Busy || p.streaming.is_some())
                {
                    let run = p.run.clone();
                    self.send(HostCmd::Interrupt { run });
                }
            }
            Outcome::Unhandled => match k.code {
                KeyCode::PageUp => self.action("page_up"),
                KeyCode::PageDown => self.action("page_down"),
                _ => {}
            },
            Outcome::Handled => {}
        }
        if self.map_mode() == 'i' {
            self.refresh_popup();
        } else {
            self.popup = None;
        }
    }

    /// `{n}@{reg}`: feed the register's keys through the normal key pipeline
    /// (so mappings apply). A nested `@` queues its keys in front, which lets
    /// a macro call itself without growing the stack; the first failing
    /// motion or search ends the whole run, as in Vim.
    fn play_macro(&mut self, reg: char, n: usize) {
        let Some(keys) = self.vim.as_ref().and_then(|v| v.macro_keys(reg)) else {
            self.flash(Level::Warn, format!("register @{reg} is empty"));
            return;
        };
        let mut all = Vec::with_capacity(keys.len() * n);
        for _ in 0..n.max(1) {
            all.extend(keys.iter().copied());
        }
        if self.macro_running {
            for k in all.into_iter().rev() {
                self.macro_q.push_front(k);
            }
            return;
        }
        self.macro_running = true;
        self.macro_q = all.into();
        if let Some(v) = self.vim.as_mut() {
            v.take_failed();
        }
        let mut budget = MACRO_BUDGET;
        while let Some(k) = self.macro_q.pop_front() {
            if budget == 0 {
                self.flash(Level::Warn, "macro stopped: too many keys (recursion?)");
                break;
            }
            budget -= 1;
            self.feed_key(k, 0);
            if self.vim.as_mut().is_none_or(|v| v.take_failed()) {
                break;
            }
        }
        self.macro_q.clear();
        self.macro_running = false;
    }

    fn vim_mode(&mut self, m: VimMode) {
        if self
            .vim
            .as_ref()
            .is_some_and(|v| v.mode == VimMode::Command)
        {
            self.close_cmdline();
        }
        if let Some(v) = self.vim.as_mut() {
            v.set_mode(m, &mut self.input);
        }
        self.resolver.clear();
        if m != VimMode::Insert {
            self.popup = None;
        }
    }

    fn apply_options(&mut self, v: &Value) {
        self.opts.timeout = Duration::from_millis(v["timeoutlen"].as_u64().unwrap_or(1000));
        self.opts.which_key = v["which_key"].as_bool().unwrap_or(true);
        self.opts.osc52 = v["clipboard"].as_str().unwrap_or("osc52") == "osc52";
        self.opts.start = if v["vim.start_mode"].as_str() == Some("insert") {
            VimMode::Insert
        } else {
            VimMode::Normal
        };
        self.options = v.clone();
        let on = v["editor.mode"].as_str() == Some("vim");
        if on == self.vim.is_some() {
            return;
        }
        self.resolver.clear();
        if on {
            let mut vim = Vim::new(self.opts.start);
            vim.set_mode(self.opts.start, &mut self.input);
            if let Some(r) = &self.yank {
                vim.yank_external(None, r.text.clone(), r.linewise);
            }
            self.vim = Some(vim);
        } else {
            if self.cmdline_draft.is_some() {
                self.close_cmdline();
            }
            self.vim = None;
            self.rec = None;
        }
    }

    // ----- the `:` command line ----------------------------------------------

    pub fn in_cmdline(&self) -> bool {
        self.vim
            .as_ref()
            .is_some_and(|v| v.mode == VimMode::Command)
    }

    /// The character that starts a command: `:` in the Vim editor, `/` otherwise.
    pub fn cmd_prefix(&self) -> char {
        if self.vim.is_some() { ':' } else { '/' }
    }

    /// Text with the command prefix shown for this editor (the line is `/…` inside).
    pub fn show_cmd(&self, s: &str) -> String {
        match s.strip_prefix('/') {
            Some(rest) if self.vim.is_some() => format!(":{rest}"),
            _ => s.to_string(),
        }
    }

    /// Fill in `{cmd}` in a text from the config.
    pub fn subst(&self, s: &str) -> String {
        s.replace("{cmd}", &self.cmd_prefix().to_string())
    }

    /// The `:` menu opens on Tab only (`vim.cmdline_completion = "tab"`).
    fn cmdline_tab_mode(&self) -> bool {
        self.options["vim.cmdline_completion"].as_str() != Some("auto")
    }

    fn open_cmdline(&mut self) {
        let Some(v) = self.vim.as_mut() else { return };
        v.mode = VimMode::Command;
        self.cmdline_draft = Some(std::mem::take(&mut self.input));
        self.input.set("/");
        self.popup_dismissed = None;
        self.cmd_menu = false;
        self.wild = false;
        self.refresh_popup();
    }

    fn close_cmdline(&mut self) {
        self.cmd_menu = false;
        self.wild = false;
        self.input = self.cmdline_draft.take().unwrap_or_default();
        self.popup = None;
        self.popup_dismissed = None;
        if let Some(v) = self.vim.as_mut() {
            v.set_mode(VimMode::Normal, &mut self.input);
        }
    }

    fn cmdline_key(&mut self, k: KeyEvent) {
        let ctrl = k.modifiers.contains(KeyModifiers::CONTROL);
        if self.cmdline_tab_mode() {
            match k.code {
                KeyCode::Tab => return self.wild_step(true),
                KeyCode::BackTab => return self.wild_step(false),
                KeyCode::Down | KeyCode::Up if self.popup.is_some() => {
                    return self.wild_step(k.code == KeyCode::Down);
                }
                KeyCode::Esc if self.popup.is_some() => {
                    // The first Esc closes the menu, the second leaves the line.
                    self.popup = None;
                    self.cmd_menu = false;
                    self.wild = false;
                    return;
                }
                _ => {}
            }
        }
        self.wild = false;
        match k.code {
            KeyCode::Esc => return self.close_cmdline(),
            KeyCode::Enter => return self.submit(),
            KeyCode::Backspace if self.input.text == "/" => return self.close_cmdline(),
            KeyCode::Backspace => self.input.backspace(),
            KeyCode::Delete => self.input.delete(),
            KeyCode::Left => self.input.left(),
            KeyCode::Right => self.input.right(),
            KeyCode::Home => self.input.home(),
            KeyCode::End => self.input.end(),
            KeyCode::Char('u') if ctrl => self.input.set("/"),
            KeyCode::Char('w') if ctrl => self.input.delete_word_back(),
            KeyCode::Char(c) if !ctrl && !k.modifiers.contains(KeyModifiers::ALT) => {
                self.input.insert_char(c)
            }
            _ => {}
        }
        if !self.input.text.starts_with('/') {
            self.input.text.insert(0, '/');
            self.input.cursor += 1;
        }
        if self.input.cursor == 0 {
            self.input.cursor = 1;
        }
        self.refresh_popup();
        if self.cmdline_tab_mode() && self.popup.is_none() {
            self.cmd_menu = false;
        }
    }

    /// Tab / S-Tab in the `:` line: open the menu (completing the first match),
    /// then cycle through the matches.
    fn wild_step(&mut self, fwd: bool) {
        if self.popup.is_none() {
            self.cmd_menu = true;
            self.popup_dismissed = None;
            self.refresh_popup();
            if let Some(p) = &mut self.popup {
                if !fwd {
                    p.sel = p.items.len() - 1;
                }
            }
        } else if self.wild {
            if let Some(p) = &mut self.popup {
                let n = p.items.len().max(1);
                p.sel = if fwd {
                    (p.sel + 1) % n
                } else {
                    (p.sel + n - 1) % n
                };
            }
        }
        let Some(p) = &self.popup else { return };
        let v = p.items[p.sel].value.clone();
        if p.items.len() == 1 {
            // One match: complete it (a command that takes an argument gets a space).
            let takes_args = self
                .commands
                .iter()
                .find(|c| format!("/{}", c.name) == v)
                .is_some_and(|c| {
                    !c.usage.is_empty() || !c.args.is_empty() || c.args_callback.is_some()
                });
            self.popup = None;
            self.wild = false;
            if takes_args && !v.contains(' ') {
                self.input.set(&format!("{v} "));
                self.refresh_popup();
            } else {
                self.input.set(&v);
                self.cmd_menu = false;
            }
        } else {
            self.input.set(&v);
            self.wild = true;
        }
    }

    /// Run the command line: `:q` quits, `:w` sends the draft, anything else
    /// is a slash command (`:theme nord` = `/theme nord`).
    fn cmdline_exec(&mut self) {
        let line = self.input.text[1..].trim().to_string();
        self.close_cmdline();
        match line.as_str() {
            "" => {}
            "q" | "q!" | "qa" | "qa!" | "quit" | "qall" => self.quit = true,
            "w" | "write" => self.submit(),
            _ => self.run_command(&line, true),
        }
    }

    fn std_key(&mut self, k: KeyEvent) {
        let alt_or_shift = k
            .modifiers
            .intersects(KeyModifiers::ALT | KeyModifiers::SHIFT);
        match k.code {
            KeyCode::Enter if alt_or_shift => self.input.insert_char('\n'),
            KeyCode::Enter => self.submit(),
            KeyCode::Char('j') if k.modifiers.contains(KeyModifiers::CONTROL) => {
                self.input.insert_char('\n')
            }
            KeyCode::Char('a') if k.modifiers.contains(KeyModifiers::CONTROL) => self.input.home(),
            KeyCode::Char('e') if k.modifiers.contains(KeyModifiers::CONTROL) => self.input.end(),
            KeyCode::Char('d') if k.modifiers.contains(KeyModifiers::CONTROL) => {
                // As in 0.4: quit on an empty draft, otherwise delete.
                if self.input.is_empty() {
                    self.quit = true;
                } else {
                    self.input.delete();
                }
            }
            KeyCode::Char('u') if k.modifiers.contains(KeyModifiers::CONTROL) => {
                self.input.kill_to_line_start()
            }
            KeyCode::Char('w') if k.modifiers.contains(KeyModifiers::CONTROL) => {
                self.input.delete_word_back()
            }
            KeyCode::Char(c)
                if !k
                    .modifiers
                    .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT) =>
            {
                self.input.insert_char(c)
            }
            KeyCode::Backspace if self.input.is_empty() && !self.attachments.is_empty() => {
                self.action("remove_attachment")
            }
            KeyCode::Backspace => self.input.backspace(),
            KeyCode::Delete => self.input.delete(),
            KeyCode::Left => self.input.left(),
            KeyCode::Right => self.input.right(),
            KeyCode::Home => self.input.home(),
            KeyCode::End => self.input.end(),
            KeyCode::Up => {
                if !self.input.up() {
                    self.action("history_prev")
                }
            }
            KeyCode::Down => {
                if !self.input.down() {
                    self.action("history_next")
                }
            }
            KeyCode::PageUp => self.action("page_up"),
            KeyCode::PageDown => self.action("page_down"),
            KeyCode::Esc => {}
            _ => return,
        }
        self.refresh_popup();
    }

    fn ctrl_c(&mut self) {
        let double = self
            .last_ctrl_c
            .is_some_and(|t| t.elapsed() < Duration::from_millis(1500));
        self.last_ctrl_c = Some(Instant::now());
        if double {
            self.quit = true;
        } else if !matches!(self.overlay, Overlay::None) {
            self.close_overlay(true);
        } else if !self.input.is_empty() {
            self.input.clear();
            self.popup = None;
        } else if let Some(p) = self
            .focused()
            .filter(|p| p.status == RunStatus::Busy || p.streaming.is_some())
        {
            let run = p.run.clone();
            self.send(HostCmd::Interrupt { run });
            self.flash(Level::Info, "interrupted · Ctrl+C again to quit");
        } else {
            self.quit = true;
        }
    }

    /// Should a bracketed paste become an attachment chip?
    fn paste_is_attachment(&self, s: &str) -> bool {
        if self.in_cmdline() {
            return false;
        }
        let chars = self.options["attach.paste_threshold"]
            .as_u64()
            .unwrap_or(2000) as usize;
        let lines = self.options["attach.paste_lines"].as_u64().unwrap_or(40) as usize;
        (chars > 0 && s.len() > chars && s.chars().count() > chars)
            || (lines > 0 && s.lines().count() > lines)
    }

    /// The attachment under the transcript cursor (or the newest one).
    fn open_attachment(&mut self) {
        let focused = self.transcript_focused();
        let Some(p) = self.panes.get(self.focus) else {
            return self.flash(Level::Info, "no attachment");
        };
        let rows = p.cache.as_ref().map_or(&[][..], |c| c.out.rows.as_slice());
        let hit = if focused {
            rows.get(p.ts.row).and_then(|r| r.att.map(|a| (r.msg, a)))
        } else {
            rows.iter().rev().find_map(|r| r.att.map(|a| (r.msg, a)))
        };
        let att = hit.and_then(|(m, i)| match &p.events.get(m)?.body {
            EventBody::UserMessage { attachments, .. } => attachments.get(i).cloned(),
            _ => None,
        });
        let Some(a) = att else {
            return self.flash(Level::Info, "no attachment here");
        };
        let title = format!("{} · {} lines", a.name, crate::view::thousands(a.lines));
        match (a.content, a.file) {
            (Some(c), _) => self.overlay = Overlay::View(Box::new(TextView::new(title, &c))),
            (None, Some(file)) => {
                let run = p.run.clone();
                self.send(HostCmd::ReadAttachment { run, file, title });
            }
            _ => self.flash(Level::Warn, "attachment content unavailable"),
        }
    }

    pub fn action(&mut self, a: &str) {
        let page = self.chat_height.saturating_sub(2).max(1);
        match a {
            "help" => self.overlay = Overlay::Help(0),
            "palette" => self.open_palette(),
            "quit" => self.quit = true,
            "interrupt" => {
                if let Some(p) = self.focused() {
                    let run = p.run.clone();
                    self.send(HostCmd::Interrupt { run });
                }
            }
            "reload" => {
                self.send(HostCmd::Reload);
                self.flash(Level::Info, "reloading config…");
            }
            "submit" => self.submit(),
            "open_attachment" => self.open_attachment(),
            "preview_attachment" => match self.attachments.last() {
                Some(a) => {
                    let title = format!("{} · {} lines", a.name, crate::view::thousands(a.lines));
                    self.overlay = Overlay::View(Box::new(TextView::new(title, &a.content)));
                }
                None => self.flash(Level::Info, "no pending attachments"),
            },
            "remove_attachment" => match self.attachments.last() {
                Some(a) => {
                    let id = a.id;
                    self.send(HostCmd::AttachRemove { id: Some(id) });
                }
                None => self.flash(Level::Info, "no pending attachments"),
            },
            "clear_attachments" => self.send(HostCmd::AttachRemove { id: None }),
            "newline" => self.input.insert_char('\n'),
            "clear_input" => self.input.clear(),
            "scroll_up" => self.scroll(1, true),
            "scroll_down" => self.scroll(1, false),
            "page_up" => self.scroll(page, true),
            "page_down" => self.scroll(page, false),
            "top" | "bottom" if self.transcript_focused() => {
                let top = a == "top";
                self.with_doc(|ts, doc, _| ts.goto_end(doc, top));
            }
            "top" => self.scroll(usize::MAX / 2, true),
            "bottom" => {
                if let Some(p) = self.panes.get_mut(self.focus) {
                    p.scroll = 0;
                }
            }
            "scroll_up_half" => self.scroll(page.div_ceil(2), true),
            "scroll_down_half" => self.scroll(page.div_ceil(2), false),
            "keymaps" => self.overlay = Overlay::Help(0),
            "normal_mode" => self.vim_mode(VimMode::Normal),
            "insert_mode" => self.vim_mode(VimMode::Insert),
            "cmdline" => {
                if self.vim.is_some() {
                    self.vim_mode(VimMode::Normal);
                    self.open_cmdline();
                }
            }
            "noop" => {}
            "focus_transcript" => self.focus_transcript(),
            "focus_input" => self.focus_input(),
            "focus_next" => self.cycle_focus(1),
            "focus_prev" => self.cycle_focus(-1),
            "close_float" => {
                let f = self
                    .focused_def()
                    .filter(|d| d.float.is_some())
                    .map(|d| d.id.clone())
                    .or_else(|| {
                        self.pane_defs
                            .iter()
                            .filter(|d| d.float.is_some() && !self.hidden.contains(&d.id))
                            .max_by_key(|d| d.float.as_ref().map_or(0, |f| f.z))
                            .map(|d| d.id.clone())
                    });
                if let Some(id) = f {
                    self.close_float(&id);
                }
            }
            "toggle_focus" => {
                if self.transcript_focused() {
                    self.focus_input()
                } else {
                    self.focus_transcript()
                }
            }
            "next_message" => self.transcript_jump(false, true),
            "prev_message" => self.transcript_jump(false, false),
            "next_code_block" => self.transcript_jump(true, true),
            "prev_code_block" => self.transcript_jump(true, false),
            "search_forward" | "search_backward" => {
                if !self.transcript_focused() {
                    self.focus_transcript();
                }
                if self.transcript_focused() {
                    let fwd = a == "search_forward";
                    self.with_doc(|ts, _, _| ts.start_search(fwd));
                }
            }
            "yank_message" | "yank_code_block" => {
                let focused = self.transcript_focused();
                let code = a == "yank_code_block";
                let got = self.with_doc(|ts, doc, src| {
                    let row = if focused {
                        ts.row
                    } else {
                        doc.len().saturating_sub(1)
                    };
                    if code {
                        crate::transcript::code_text(doc, row, src)
                    } else {
                        crate::transcript::message_text(doc, row, src)
                    }
                });
                match got.flatten() {
                    Some(t) => self.store_yank(t, !code, None),
                    None => self.flash(
                        Level::Info,
                        if code { "no code block" } else { "no message" },
                    ),
                }
            }
            "paste" => {
                if let Some(r) = self.yank.clone() {
                    if !self.transcript_focused() {
                        self.input.insert_str(&r.text);
                    }
                }
            }
            "next_pane" if !self.panes.is_empty() => {
                self.focus = (self.focus + 1) % self.panes.len()
            }
            "prev_pane" if !self.panes.is_empty() => {
                self.focus = (self.focus + self.panes.len() - 1) % self.panes.len()
            }
            "history_prev" if !self.history.is_empty() => {
                let i = match self.hist_pos {
                    Some(i) => i.saturating_sub(1),
                    None => self.history.len() - 1,
                };
                self.hist_pos = Some(i);
                let t = self.history[i].clone();
                self.input.set(&t);
            }
            "history_next" => {
                if let Some(i) = self.hist_pos {
                    if i + 1 < self.history.len() {
                        self.hist_pos = Some(i + 1);
                        let t = self.history[i + 1].clone();
                        self.input.set(&t);
                    } else {
                        self.hist_pos = None;
                        self.input.clear();
                    }
                }
            }
            _ => {}
        }
    }

    fn submit(&mut self) {
        if self.in_cmdline() {
            return self.cmdline_exec();
        }
        let text = self.input.text.trim_end().to_string();
        if text.trim().is_empty() && self.attachments.is_empty() {
            return;
        }
        self.input.clear();
        self.popup = None;
        self.popup_dismissed = None;
        self.hist_pos = None;
        if !text.trim().is_empty() && self.history.last() != Some(&text) {
            self.history.push(text.clone());
        }
        if let Some(v) = self.vim.as_mut() {
            let m = self.opts.start;
            v.set_mode(m, &mut self.input);
            v.clear_marks();
        }
        // Slash commands belong to the standard editor; in Vim mode commands
        // are typed with `:` in normal mode and a `/…` message is just text.
        if self.vim.is_none() {
            if let Some(rest) = text.strip_prefix('/') {
                if !rest.starts_with('/') {
                    return self.run_command(rest, false);
                }
            }
        }
        let pane = self.focused().map(|p| p.run.clone());
        // A leading "//" sends a literal "/".
        let text = if self.vim.is_none() && text.starts_with("//") {
            text[1..].to_string()
        } else {
            text
        };
        if let Some(p) = self.panes.get_mut(self.focus) {
            p.scroll = 0;
        }
        self.send(HostCmd::Input { text, pane });
    }

    /// Run a slash command line (without the `/`).
    /// A command by name or alias.
    fn find_command(&self, name: &str) -> Option<&UiCommand> {
        self.commands.iter().find(|c| c.name == name).or_else(|| {
            self.commands
                .iter()
                .find(|c| c.aliases.iter().any(|a| a == name))
        })
    }

    fn run_command(&mut self, line: &str, from_cmdline: bool) {
        let (name, arg) = line.split_once(char::is_whitespace).unwrap_or((line, ""));
        match self.find_command(name) {
            Some(c) => {
                let (generation, callback) = (c.generation, c.callback);
                self.send(HostCmd::Invoke {
                    generation,
                    callback,
                    arg: Value::String(arg.trim().to_string()),
                });
            }
            None if from_cmdline => self.flash(
                Level::Error,
                format!("Not an editor command: {line} (:q quits, :w sends, :help lists commands)"),
            ),
            None => self.flash(
                Level::Error,
                format!(
                    "unknown command {}{name} (Ctrl+P lists commands)",
                    self.cmd_prefix()
                ),
            ),
        }
    }

    // ----- slash completion -------------------------------------------------

    pub fn refresh_popup(&mut self) {
        let text = self.input.text.clone();
        if self.popup_dismissed.as_deref() == Some(text.as_str()) {
            return;
        }
        self.popup_dismissed = None;
        if !text.starts_with('/') || text.starts_with("//") || text.contains('\n') {
            self.popup = None;
            return;
        }
        // Vim: no slash commands while typing; the `:` line shows its menu on Tab.
        if let Some(v) = &self.vim {
            if v.mode != VimMode::Command || (self.cmdline_tab_mode() && !self.cmd_menu) {
                self.popup = None;
                return;
            }
        }
        let rest = &text[1..];
        let items: Vec<Completion> = match rest.split_once(' ') {
            None => {
                let q = rest.to_lowercase();
                let mut v: Vec<(u8, Completion)> = self
                    .commands
                    .iter()
                    .filter_map(|c| {
                        let n = c.name.to_lowercase();
                        let rank = if n.starts_with(&q) {
                            0
                        } else if n.contains(&q)
                            || c.aliases.iter().any(|a| a.starts_with(&q))
                            || c.description.to_lowercase().contains(&q)
                        {
                            1
                        } else {
                            return None;
                        };
                        let hint = if c.usage.is_empty() {
                            c.description.clone()
                        } else {
                            format!("{} — {}", c.usage, c.description)
                        };
                        Some((
                            rank,
                            Completion {
                                value: format!("/{}", c.name),
                                hint,
                            },
                        ))
                    })
                    .collect();
                v.sort_by_key(|(r, _)| *r);
                v.into_iter().map(|(_, c)| c).collect()
            }
            Some((name, arg)) => {
                let Some(c) = self.find_command(name).cloned() else {
                    self.popup = None;
                    return;
                };
                if let Some(cb) = c.args_callback {
                    self.comp_req += 1;
                    self.comp_pending = Some((self.comp_req, text.clone()));
                    self.send(HostCmd::Complete {
                        req: self.comp_req,
                        generation: c.generation,
                        callback: cb,
                        prefix: arg.to_string(),
                    });
                    return;
                }
                let q = arg.to_lowercase();
                c.args
                    .iter()
                    .filter(|a| a.to_lowercase().contains(&q))
                    .map(|a| Completion {
                        value: format!("/{name} {a}"),
                        hint: String::new(),
                    })
                    .collect()
            }
        };
        let items: Vec<Completion> = items.into_iter().filter(|c| c.value != text).collect();
        self.popup = if items.is_empty() {
            None
        } else {
            Some(Popup { items, sel: 0 })
        };
    }

    /// Returns true if the key was consumed.
    fn popup_key(&mut self, k: KeyEvent) -> bool {
        let Some(p) = &mut self.popup else {
            return false;
        };
        let n = p.items.len().max(1);
        match k.code {
            KeyCode::Up => p.sel = (p.sel + n - 1) % n,
            KeyCode::Down => p.sel = (p.sel + 1) % n,
            KeyCode::Tab | KeyCode::Enter => {
                let v = p
                    .items
                    .get(p.sel)
                    .map(|c| c.value.clone())
                    .unwrap_or_default();
                let enter = k.code == KeyCode::Enter;
                self.popup = None;
                // Completing a command name: add a space for its argument.
                let is_cmd = !v.contains(' ');
                let cmd = self
                    .commands
                    .iter()
                    .find(|c| format!("/{}", c.name) == v)
                    .cloned();
                let takes_args = cmd.as_ref().is_some_and(|c| {
                    !c.usage.is_empty() || !c.args.is_empty() || c.args_callback.is_some()
                });
                if is_cmd && takes_args {
                    self.input.set(&format!("{v} "));
                    self.refresh_popup();
                } else {
                    self.input.set(&v);
                    if enter {
                        self.submit();
                    } else {
                        self.popup_dismissed = Some(v);
                    }
                }
            }
            KeyCode::Esc => {
                self.popup_dismissed = Some(self.input.text.clone());
                self.popup = None;
            }
            _ => return false,
        }
        true
    }

    // ----- overlays ---------------------------------------------------------

    fn open_palette(&mut self) {
        let mut entries = vec![];
        let mut labels = vec![];
        let prefix = self.cmd_prefix();
        for c in self.commands.iter().filter(|c| c.palette) {
            labels.push((format!("{prefix}{}", c.name), c.description.clone()));
            entries.push(PaletteEntry::Command(c.clone()));
        }
        for (b, k) in self.mode_maps() {
            if let KeyTarget::Builtin(a) = &k.target {
                if a == "palette" {
                    continue;
                }
                let known = entries
                    .iter()
                    .any(|e| matches!(e, PaletteEntry::Action(x) if x == a));
                if !known && (!k.desc.is_empty() || a != "submit") {
                    labels.push((key_desc(k), crate::keymap::display(b)));
                    entries.push(PaletteEntry::Action(a.clone()));
                }
            }
        }
        for a in ["help", "reload", "quit"] {
            if !entries
                .iter()
                .any(|e| matches!(e, PaletteEntry::Action(x) if x == a))
            {
                labels.push((a.to_string(), String::new()));
                entries.push(PaletteEntry::Action(a.to_string()));
            }
        }
        self.overlay = Overlay::Pick(Box::new(PickState {
            title: "Commands".into(),
            labels,
            filter: String::new(),
            sel: 0,
            kind: PickKind::Palette(entries),
        }));
    }

    fn close_overlay(&mut self, cancelled: bool) {
        if let Overlay::Pick(p) = std::mem::replace(&mut self.overlay, Overlay::None) {
            if cancelled {
                if let PickKind::Lua(spec) = &p.kind {
                    if let Some(cb) = spec.on_cancel {
                        self.send(HostCmd::Invoke {
                            generation: spec.generation,
                            callback: cb,
                            arg: Value::Null,
                        });
                    }
                }
            }
        }
    }

    fn preview(&self) {
        if let Overlay::Pick(p) = &self.overlay {
            if let (PickKind::Lua(spec), Some(i)) = (&p.kind, p.selected()) {
                if let Some(cb) = spec.on_preview {
                    self.send(HostCmd::Invoke {
                        generation: spec.generation,
                        callback: cb,
                        arg: spec.items[i].value.clone(),
                    });
                }
            }
        }
    }

    fn overlay_key(&mut self, k: KeyEvent) {
        match &mut self.overlay {
            Overlay::None => {}
            Overlay::Help(off) => match k.code {
                KeyCode::Up => *off = off.saturating_sub(1),
                KeyCode::Down => *off = off.saturating_add(1),
                KeyCode::PageUp => *off = off.saturating_sub(10),
                KeyCode::PageDown => *off = off.saturating_add(10),
                _ => self.overlay = Overlay::None,
            },
            Overlay::View(v) => {
                let page = self.chat_height.saturating_sub(4).max(1);
                let max = v.lines.len().saturating_sub(1);
                match k.code {
                    KeyCode::Up | KeyCode::Char('k') => v.offset = v.offset.saturating_sub(1),
                    KeyCode::Down | KeyCode::Char('j') => v.offset = (v.offset + 1).min(max),
                    KeyCode::PageUp | KeyCode::Char('b') => {
                        v.offset = v.offset.saturating_sub(page)
                    }
                    KeyCode::PageDown | KeyCode::Char(' ') | KeyCode::Char('f') => {
                        v.offset = (v.offset + page).min(max)
                    }
                    KeyCode::Char('g') | KeyCode::Home => v.offset = 0,
                    KeyCode::Char('G') | KeyCode::End => v.offset = max,
                    KeyCode::Char('y') => {
                        let text = v.lines.join("\n");
                        self.overlay = Overlay::None;
                        self.store_yank(text, false, None);
                    }
                    KeyCode::Esc | KeyCode::Char('q') | KeyCode::Enter => {
                        self.overlay = Overlay::None
                    }
                    _ => {}
                }
            }
            Overlay::Pick(p) => {
                let n = p.visible().len();
                match k.code {
                    KeyCode::Esc => self.close_overlay(true),
                    KeyCode::Up => {
                        p.sel = if n == 0 { 0 } else { (p.sel + n - 1) % n };
                        self.preview();
                    }
                    KeyCode::Down | KeyCode::Tab => {
                        p.sel = if n == 0 { 0 } else { (p.sel + 1) % n };
                        self.preview();
                    }
                    KeyCode::PageUp => p.sel = p.sel.saturating_sub(10),
                    KeyCode::PageDown => p.sel = (p.sel + 10).min(n.saturating_sub(1)),
                    KeyCode::Backspace => {
                        p.filter.pop();
                        p.sel = 0;
                    }
                    KeyCode::Char(c)
                        if !k
                            .modifiers
                            .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT) =>
                    {
                        p.filter.push(c);
                        p.sel = 0;
                    }
                    KeyCode::Delete => {
                        let sel = p.selected();
                        let mut invoke = None;
                        if let (PickKind::Lua(spec), Some(i)) = (&mut p.kind, sel) {
                            if let Some(cb) = spec.on_delete {
                                let v = spec.items[i].value.clone();
                                spec.items.remove(i);
                                invoke = Some((spec.generation, cb, v, i));
                            }
                        }
                        if let Some((g, cb, v, i)) = invoke {
                            p.labels.remove(i);
                            p.sel = p.sel.min(p.visible().len().saturating_sub(1));
                            self.send(HostCmd::Invoke {
                                generation: g,
                                callback: cb,
                                arg: v,
                            });
                        }
                    }
                    KeyCode::Enter => {
                        let Some(i) = p.selected() else { return };
                        let kind = p.kind.clone();
                        self.overlay = Overlay::None;
                        match kind {
                            PickKind::Lua(spec) => {
                                if let Some(cb) = spec.on_select {
                                    self.send(HostCmd::Invoke {
                                        generation: spec.generation,
                                        callback: cb,
                                        arg: spec.items[i].value.clone(),
                                    });
                                }
                            }
                            PickKind::Palette(entries) => match &entries[i] {
                                PaletteEntry::Command(c) => {
                                    if c.usage.is_empty()
                                        && c.args.is_empty()
                                        && c.args_callback.is_none()
                                    {
                                        self.send(HostCmd::Invoke {
                                            generation: c.generation,
                                            callback: c.callback,
                                            arg: Value::String(String::new()),
                                        });
                                    } else {
                                        if self.vim.is_some() {
                                            self.open_cmdline();
                                        }
                                        self.input.set(&format!("/{} ", c.name));
                                        self.refresh_popup();
                                    }
                                }
                                PaletteEntry::Action(a) => {
                                    let a = a.clone();
                                    self.action(&a)
                                }
                            },
                        }
                    }
                    _ => {}
                }
            }
        }
    }
}

/// The original text of message `m` (an event index; `events.len()` is the
/// reply streaming in).
pub fn msg_source(events: &[Event], streaming: Option<&str>, m: usize) -> Option<String> {
    if m == events.len() {
        return streaming.map(str::to_string);
    }
    match &events.get(m)?.body {
        EventBody::UserMessage { text, .. } => Some(text.clone()),
        EventBody::ModelResponse { text, .. } if !text.is_empty() => Some(text.clone()),
        EventBody::ModelInterrupted { partial, .. } => Some(partial.clone()),
        EventBody::ModelError { error, .. } => Some(error.clone()),
        EventBody::ToolResult { content, .. } => Some(content.clone()),
        EventBody::Notice { text, .. } => Some(text.clone()),
        _ => None,
    }
}

/// What a mapping does, for help and which-key.
pub fn key_desc(k: &UiKey) -> String {
    if !k.desc.is_empty() {
        return k.desc.clone();
    }
    match &k.target {
        KeyTarget::Builtin(a) => a.replace('_', " "),
        KeyTarget::Lua { .. } => "(config function)".into(),
        KeyTarget::Keys(s) => format!("→ {s}"),
    }
}

/// The streaming placeholder for a history whose last model request has no
/// outcome yet (shown after a reload or when a pane is opened mid-turn).
fn in_flight(events: &[Event]) -> Option<String> {
    for e in events.iter().rev() {
        match e.body {
            EventBody::ModelRequest { .. } => return Some(String::new()),
            EventBody::ModelResponse { .. }
            | EventBody::ModelInterrupted { .. }
            | EventBody::ModelError { .. }
            | EventBody::RunStopped { .. } => {
                return None;
            }
            _ => {}
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dynamic_completions_become_full_command_lines() {
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let mut app = App::new(tx);
        app.commands = vec![crate::harness::front::UiCommand {
            name: "theme".into(),
            description: String::new(),
            usage: "[name]".into(),
            aliases: vec![],
            palette: true,
            args: vec![],
            args_callback: Some(2),
            generation: 1,
            callback: 1,
        }];
        app.input.set("/theme to");
        app.comp_pending = Some((1, "/theme to".into()));
        app.on_front(FrontEvent::Completions {
            req: 1,
            items: vec![
                Completion {
                    value: "tokyonight".into(),
                    hint: String::new(),
                },
                Completion {
                    value: "default".into(),
                    hint: String::new(),
                },
            ],
        });
        let p = app.popup.as_ref().expect("popup");
        let v: Vec<_> = p.items.iter().map(|c| c.value.as_str()).collect();
        assert_eq!(v, ["/theme tokyonight", "/theme default"]);
        // Accepting one with Enter runs the command (never sends a bare "default").
        app.popup.as_mut().unwrap().sel = 1;
        assert!(app.popup_key(KeyEvent::from(KeyCode::Enter)));
        assert!(app.input.text.is_empty());
        let mut sent = vec![];
        while let Ok(c) = rx.try_recv() {
            sent.push(c);
        }
        assert!(
            sent.iter().any(|c| matches!(c, HostCmd::Invoke { .. })),
            "the /theme command callback runs"
        );
        assert!(
            !sent.iter().any(|c| matches!(c, HostCmd::Input { .. })),
            "nothing sent as chat input"
        );
    }

    fn key(c: char) -> KeyEvent {
        KeyEvent::from(KeyCode::Char(c))
    }

    fn typ(app: &mut App, keys: &str) {
        for c in keys.chars() {
            app.on_key(key(c));
        }
    }

    fn map(mode: &str, lhs: &str, target: KeyTarget, remap: bool) -> UiKey {
        UiKey {
            mode: mode.into(),
            key: lhs.into(),
            desc: String::new(),
            target,
            remap,
        }
    }

    #[test]
    fn vim_mode_mappings_and_command_line() {
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let mut app = App::new(tx);
        app.commands = vec![crate::harness::front::UiCommand {
            name: "theme".into(),
            description: String::new(),
            usage: "[name]".into(),
            aliases: vec![],
            palette: true,
            args: vec![],
            args_callback: None,
            generation: 1,
            callback: 7,
        }];
        app.on_ui(UiOp::Options {
            values: serde_json::json!({
                "editor.mode": "vim", "vim.start_mode": "normal",
                "timeoutlen": 0, "which_key": true, "leader": "<Space>"
            }),
        });
        app.on_ui(UiOp::Keymaps {
            items: vec![
                map(
                    "n",
                    "gt",
                    KeyTarget::Lua {
                        generation: 1,
                        callback: 9,
                    },
                    false,
                ),
                map("n", "Q", KeyTarget::Keys("dd".into()), false),
                map("n", "<Space>t", KeyTarget::Builtin("help".into()), false),
                map("i", "jk", KeyTarget::Keys("<Esc>".into()), false),
                map("e", "<C-x>", KeyTarget::Builtin("help".into()), false),
            ],
        });
        assert_eq!(app.map_mode(), 'n');
        assert_eq!(app.cursor_block(), Some(true));
        app.input.set("hello world\nsecond");
        app.vim_mode(VimMode::Normal);
        // gg still works with gt mapped; dw is plain vim.
        typ(&mut app, "ggdw");
        assert_eq!(app.input.text, "world\nsecond");
        // gt runs the Lua mapping.
        typ(&mut app, "gt");
        let sent: Vec<_> = std::iter::from_fn(|| rx.try_recv().ok()).collect();
        assert!(
            sent.iter()
                .any(|c| matches!(c, HostCmd::Invoke { callback: 9, .. }))
        );
        // A key-sequence rhs (noremap).
        typ(&mut app, "Q");
        assert_eq!(app.input.text, "second");
        // Leader mapping; `f<Space>` is not taken by the leader.
        app.on_key(key(' '));
        assert!(app.which_key().is_some() || app.opts.timeout.is_zero());
        typ(&mut app, "t");
        assert!(matches!(app.overlay, Overlay::Help(_)));
        app.overlay = Overlay::None;
        // Insert mode: jk leaves insert; a lone j is typed after the timeout.
        typ(&mut app, "A!jk");
        assert_eq!(app.input.text, "second!");
        assert_eq!(app.map_mode(), 'n');
        typ(&mut app, "aj");
        assert!(app.on_tick());
        assert_eq!(app.input.text, "second!j");
        app.on_key(KeyEvent::from(KeyCode::Esc));
        // The : command line runs slash commands and keeps the draft.
        typ(&mut app, ":theme nord");
        assert_eq!(app.input.text, "/theme nord");
        assert_eq!(app.map_mode(), 'c');
        app.popup = None;
        app.on_key(KeyEvent::from(KeyCode::Enter));
        assert_eq!(app.input.text, "second!j");
        assert_eq!(app.map_mode(), 'n');
        let sent: Vec<_> = std::iter::from_fn(|| rx.try_recv().ok()).collect();
        assert!(sent.iter().any(|c| matches!(
            c,
            HostCmd::Invoke { callback: 7, arg, .. } if arg == "nord"
        )));
        // Esc cancels the command line, even with the completion popup open.
        typ(&mut app, ":th");
        assert!(app.popup.is_none(), "the menu opens on Tab only");
        app.on_key(KeyEvent::from(KeyCode::Tab));
        app.on_key(KeyEvent::from(KeyCode::Esc));
        app.on_key(KeyEvent::from(KeyCode::Esc));
        assert_eq!(app.map_mode(), 'n');
        assert!(app.popup.is_none());
        typ(&mut app, ":abc");
        app.on_key(KeyEvent::from(KeyCode::Esc));
        assert_eq!(app.input.text, "second!j");
        // Switching back to the standard editor uses the `e` maps.
        app.on_ui(UiOp::Options {
            values: serde_json::json!({ "editor.mode": "standard" }),
        });
        assert_eq!(app.map_mode(), 'e');
        assert_eq!(app.cursor_block(), None);
        typ(&mut app, "x");
        assert_eq!(app.input.text, "second!xj");
        // :q quits.
        app.on_ui(UiOp::Options {
            values: serde_json::json!({ "editor.mode": "vim", "vim.start_mode": "normal" }),
        });
        typ(&mut app, ":q");
        app.on_key(KeyEvent::from(KeyCode::Enter));
        assert!(app.quit);
    }

    fn ucmd(name: &str, callback: u64, palette: bool) -> crate::harness::front::UiCommand {
        crate::harness::front::UiCommand {
            name: name.into(),
            description: format!("{name} cmd"),
            usage: String::new(),
            aliases: vec![],
            palette,
            args: vec![],
            args_callback: None,
            generation: 1,
            callback,
        }
    }

    fn vim_app() -> (App, tokio::sync::mpsc::UnboundedReceiver<HostCmd>) {
        let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
        let mut app = App::new(tx);
        app.commands = vec![
            ucmd("palette", 1, false),
            ucmd("theme", 2, true),
            ucmd("tools", 3, true),
        ];
        app.on_ui(UiOp::Options {
            values: serde_json::json!({
                "editor.mode": "vim", "timeoutlen": 0, "which_key": true, "leader": "<Space>"
            }),
        });
        app.on_ui(UiOp::Keymaps {
            items: vec![
                map("n", "<CR>", KeyTarget::Builtin("submit".into()), false),
                map("*", "<C-p>", KeyTarget::Builtin("palette".into()), false),
                map("n", "Q", KeyTarget::Keys("dd".into()), false),
            ],
        });
        (app, rx)
    }

    fn sent(rx: &mut tokio::sync::mpsc::UnboundedReceiver<HostCmd>) -> Vec<HostCmd> {
        std::iter::from_fn(|| rx.try_recv().ok()).collect()
    }

    #[test]
    fn vim_starts_normal_enter_per_mode_and_no_slash_commands() {
        let (mut app, mut rx) = vim_app();
        assert_eq!(app.map_mode(), 'n', "vim starts in normal mode");
        // Insert mode: `/` is text (no popup), Enter adds a line.
        typ(&mut app, "i/theme");
        assert_eq!(app.input.text, "/theme");
        assert!(app.popup.is_none());
        app.on_key(KeyEvent::from(KeyCode::Enter));
        assert_eq!(app.input.text, "/theme\n");
        typ(&mut app, "hi");
        app.on_key(KeyEvent::from(KeyCode::Esc));
        assert!(sent(&mut rx).is_empty());
        // Normal-mode Enter sends it as plain text, and returns to normal mode.
        app.on_key(KeyEvent::from(KeyCode::Enter));
        let out = sent(&mut rx);
        assert!(
            out.iter()
                .any(|c| matches!(c, HostCmd::Input { text, .. } if text == "/theme\nhi")),
            "{out:?}"
        );
        assert!(!out.iter().any(|c| matches!(c, HostCmd::Invoke { .. })));
        assert_eq!(app.map_mode(), 'n');
        // `//x` is not unescaped in vim mode; `:w` sends too.
        typ(&mut app, "i//x");
        app.on_key(KeyEvent::from(KeyCode::Esc));
        typ(&mut app, ":w");
        app.on_key(KeyEvent::from(KeyCode::Enter));
        let out = sent(&mut rx);
        assert!(
            out.iter()
                .any(|c| matches!(c, HostCmd::Input { text, .. } if text == "//x")),
            "{out:?}"
        );
        // The standard editor still runs slash commands.
        app.on_ui(UiOp::Options {
            values: serde_json::json!({ "editor.mode": "standard" }),
        });
        typ(&mut app, "/theme nord");
        app.on_key(KeyEvent::from(KeyCode::Enter));
        let out = sent(&mut rx);
        assert!(
            out.iter()
                .any(|c| matches!(c, HostCmd::Invoke { callback: 2, arg, .. } if arg == "nord"))
        );
        // start_mode "insert" is still available.
        app.on_ui(UiOp::Options {
            values: serde_json::json!({ "editor.mode": "vim", "vim.start_mode": "insert" }),
        });
        assert_eq!(app.map_mode(), 'i');
    }

    #[test]
    fn vim_shows_colon_commands_and_hides_the_palette_command() {
        let (mut app, _rx) = vim_app();
        assert_eq!(app.cmd_prefix(), ':');
        assert_eq!(app.show_cmd("/theme"), ":theme");
        assert_eq!(app.subst("{cmd}help"), ":help");
        app.action("palette");
        let Overlay::Pick(p) = &app.overlay else {
            panic!("palette")
        };
        let labels: Vec<&str> = p.labels.iter().map(|l| l.0.as_str()).collect();
        assert!(
            labels.contains(&":theme") && labels.contains(&":tools"),
            "{labels:?}"
        );
        assert!(!labels.iter().any(|l| l.contains("palette")), "{labels:?}");
        assert!(!labels.iter().any(|l| l.starts_with('/')), "{labels:?}");
        app.overlay = Overlay::None;
        // The unknown-command notice uses the prefix too.
        typ(&mut app, ":nope");
        app.on_key(KeyEvent::from(KeyCode::Enter));
        let (_, text, _) = app.flash.clone().unwrap();
        assert!(text.contains(":q quits"), "{text}");
        // Standard editor: slashes, and the palette command is still hidden.
        app.on_ui(UiOp::Options {
            values: serde_json::json!({ "editor.mode": "standard" }),
        });
        assert_eq!(app.cmd_prefix(), '/');
        app.action("palette");
        let Overlay::Pick(p) = &app.overlay else {
            panic!("palette")
        };
        assert!(p.labels.iter().any(|l| l.0 == "/theme"));
        assert!(!p.labels.iter().any(|l| l.0.contains("palette")));
    }

    #[test]
    fn colon_menu_opens_on_tab_only() {
        let (mut app, mut rx) = vim_app();
        // Typing never pops the list; :q quits without a flash of it.
        typ(&mut app, ":t");
        assert!(app.popup.is_none());
        app.on_key(KeyEvent::from(KeyCode::Backspace));
        typ(&mut app, "q");
        assert!(app.popup.is_none());
        // Tab opens the menu and completes the first match; Tab/S-Tab cycle.
        app.on_key(KeyEvent::from(KeyCode::Backspace));
        typ(&mut app, "t");
        app.on_key(KeyEvent::from(KeyCode::Tab));
        assert_eq!(app.popup.as_ref().unwrap().items.len(), 3);
        assert_eq!(app.input.text, "/theme");
        app.on_key(KeyEvent::from(KeyCode::Tab));
        assert_eq!(app.input.text, "/tools");
        app.on_key(KeyEvent::from(KeyCode::Tab));
        app.on_key(KeyEvent::from(KeyCode::Tab));
        assert_eq!(app.input.text, "/theme");
        app.on_key(KeyEvent::from(KeyCode::BackTab));
        assert_eq!(app.input.text, "/palette");
        // Esc closes the menu, a second Esc leaves the line.
        app.on_key(KeyEvent::from(KeyCode::Esc));
        assert!(app.popup.is_none());
        assert_eq!(app.map_mode(), 'c');
        app.on_key(KeyEvent::from(KeyCode::Esc));
        assert_eq!(app.map_mode(), 'n');
        // Typing closes a menu that no longer matches; Enter runs what is typed.
        typ(&mut app, ":t");
        app.on_key(KeyEvent::from(KeyCode::Tab));
        assert!(app.popup.is_some());
        typ(&mut app, "x");
        assert!(app.popup.is_none());
        app.on_key(KeyEvent::from(KeyCode::Esc));
        // A single match completes in place.
        typ(&mut app, ":th");
        app.on_key(KeyEvent::from(KeyCode::Tab));
        assert_eq!(app.input.text, "/theme");
        assert!(app.popup.is_none());
        app.on_key(KeyEvent::from(KeyCode::Enter));
        assert!(
            sent(&mut rx)
                .iter()
                .any(|c| matches!(c, HostCmd::Invoke { callback: 2, .. }))
        );
        // "auto" restores the list while typing.
        app.on_ui(UiOp::Options {
            values: serde_json::json!({ "editor.mode": "vim", "vim.cmdline_completion": "auto" }),
        });
        typ(&mut app, ":t");
        assert_eq!(app.popup.as_ref().unwrap().items.len(), 3);
        app.on_key(KeyEvent::from(KeyCode::Esc));
        assert_eq!(app.map_mode(), 'n');
        // :q quits.
        typ(&mut app, ":q");
        app.on_key(KeyEvent::from(KeyCode::Enter));
        assert!(app.quit);
    }

    #[test]
    fn macros_record_replay_recurse_and_use_mappings() {
        let (mut app, _rx) = vim_app();
        app.input.set("x\ny\nz");
        app.vim_mode(VimMode::Normal);
        typ(&mut app, "ggqaA!");
        assert_eq!(app.rec.as_ref().map(|r| r.0), Some('a'));
        app.on_key(KeyEvent::from(KeyCode::Esc));
        typ(&mut app, "jq");
        assert!(app.rec.is_none());
        let reg = |app: &App| {
            crate::vim::encode_keys(&app.vim.as_ref().unwrap().macro_keys('a').unwrap())
        };
        assert_eq!(reg(&app), "A!<Esc>j");
        assert_eq!(app.input.text, "x!\ny\nz");
        // 2@a: the second `j` fails on the last line and ends the run
        typ(&mut app, "2@a");
        assert_eq!(app.input.text, "x!\ny!\nz!");
        // @@ repeats; a recursive macro runs until a motion fails
        app.input.set("1\n2\n3\n4\n5");
        app.vim_mode(VimMode::Normal);
        let keys: Vec<KeyEvent> = crate::keymap::parse("A.<Esc>j@b", &[])
            .unwrap()
            .into_iter()
            .map(|b| KeyEvent::new(b.code, b.mods))
            .collect();
        app.vim.as_mut().unwrap().store_macro('b', &keys);
        typ(&mut app, "gg@b");
        assert_eq!(app.input.text, "1.\n2.\n3.\n4.\n5.");
        // endless recursion is cut off
        let keys = crate::keymap::parse("@c", &[]).unwrap();
        let keys: Vec<KeyEvent> = keys
            .into_iter()
            .map(|b| KeyEvent::new(b.code, b.mods))
            .collect();
        app.vim.as_mut().unwrap().store_macro('c', &keys);
        typ(&mut app, "@c");
        let (_, text, _) = app.flash.clone().unwrap();
        assert!(text.contains("too many keys"), "{text}");
        // replay goes through mappings: Q is mapped to dd
        let keys = crate::keymap::parse("Q", &[]).unwrap();
        let keys: Vec<KeyEvent> = keys
            .into_iter()
            .map(|b| KeyEvent::new(b.code, b.mods))
            .collect();
        app.vim.as_mut().unwrap().store_macro('d', &keys);
        app.input.set("one\ntwo");
        app.vim_mode(VimMode::Normal);
        typ(&mut app, "gg@d");
        assert_eq!(app.input.text, "two");
        // an empty register is reported
        typ(&mut app, "@z");
        let (_, text, _) = app.flash.clone().unwrap();
        assert!(text.contains("empty"), "{text}");
    }

    #[test]
    fn draft_search_and_block_selection_in_the_input() {
        let (mut app, _rx) = vim_app();
        app.input.set("foo bar foo");
        app.vim_mode(VimMode::Normal);
        typ(&mut app, "0/bar");
        assert_eq!(
            app.vim.as_ref().unwrap().search_prompt(),
            Some((true, "bar"))
        );
        assert_eq!(app.map_mode(), 'c');
        app.on_key(KeyEvent::from(KeyCode::Enter));
        assert_eq!(app.input.cursor, 4);
        typ(&mut app, "/zzz");
        app.on_key(KeyEvent::from(KeyCode::Enter));
        let (_, text, _) = app.flash.clone().unwrap();
        assert!(text.contains("not found"), "{text}");
        // Ctrl-v starts a block selection that Ctrl-C leaves
        app.on_key(KeyEvent::new(KeyCode::Char('v'), KeyModifiers::CONTROL));
        assert_eq!(app.vim.as_ref().unwrap().mode, VimMode::VisualBlock);
        assert_eq!(app.map_mode(), 'v');
        app.on_key(KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL));
        assert_eq!(app.map_mode(), 'n');
    }

    #[test]
    fn transcript_focus_yank_and_mappings() {
        use crate::harness::events::{Event, EventBody};
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let mut app = App::new(tx);
        app.on_ui(UiOp::Options {
            values: serde_json::json!({
                "editor.mode": "standard", "timeoutlen": 0, "which_key": true,
                "leader": "<Space>", "clipboard": "osc52"
            }),
        });
        app.on_ui(UiOp::Keymaps {
            items: vec![
                map(
                    "e",
                    "<C-k>",
                    KeyTarget::Builtin("focus_transcript".into()),
                    false,
                ),
                map("e", "<C-y>", KeyTarget::Builtin("paste".into()), false),
                map("t", "i", KeyTarget::Builtin("focus_input".into()), false),
                map(
                    "t",
                    "Y",
                    KeyTarget::Lua {
                        generation: 1,
                        callback: 5,
                    },
                    false,
                ),
            ],
        });
        let ev = |seq, body| Event {
            run_id: String::new(),
            seq,
            ts: 0,
            body,
        };
        let events = vec![
            ev(
                1,
                EventBody::UserMessage {
                    text: "hello there".into(),
                    source: String::new(),
                    attachments: vec![],
                },
            ),
            ev(
                2,
                EventBody::ModelResponse {
                    original: None,
                    provider: "mock".into(),
                    model: "m".into(),
                    text: "Here:\n```rust\nfn x() {}\n```\nDone.".into(),
                    tool_calls: vec![],
                    usage: Default::default(),
                },
            ),
        ];
        app.panes
            .push(Pane::new("r1".into(), "chat".into(), events));
        let theme = crate::theme::Theme::fallback();
        crate::view::layout_pane(&mut app.panes[0], 40, &theme, 3, &Default::default(), "");
        assert!(!app.transcript_focused());
        app.on_key(KeyEvent::new(KeyCode::Char('k'), KeyModifiers::CONTROL));
        assert!(app.transcript_focused());
        assert_eq!(app.map_mode(), 't');
        assert_eq!(app.tstate().unwrap().label(), "TRANSCRIPT");
        // Typing goes to the transcript cursor, not the input.
        typ(&mut app, "gg]cjyic");
        assert!(app.input.text.is_empty());
        assert_eq!(app.osc_out.len(), 1);
        assert!(app.osc_out[0].starts_with("\x1b]52;c;"));
        assert_eq!(app.yank.as_ref().unwrap().text.trim_end(), "fn x() {}");
        // Visual mode, then Esc twice: clear the selection, then leave.
        typ(&mut app, "V");
        assert_eq!(app.map_mode(), 'T');
        app.on_key(KeyEvent::from(KeyCode::Esc));
        assert_eq!(app.map_mode(), 't');
        // A Lua mapping in transcript mode overrides the built-in Y.
        typ(&mut app, "Y");
        let sent: Vec<_> = std::iter::from_fn(|| rx.try_recv().ok()).collect();
        assert!(
            sent.iter()
                .any(|c| matches!(c, HostCmd::Invoke { callback: 5, .. }))
        );
        // i (mapped) goes back to the input; the yank pastes there.
        typ(&mut app, "i");
        assert!(!app.transcript_focused());
        assert_eq!(app.map_mode(), 'e');
        app.on_key(KeyEvent::new(KeyCode::Char('y'), KeyModifiers::CONTROL));
        assert!(app.input.text.contains("fn x() {}"));
        // Esc in the transcript with nothing to clear returns to the input.
        app.on_key(KeyEvent::new(KeyCode::Char('k'), KeyModifiers::CONTROL));
        app.on_key(KeyEvent::from(KeyCode::Esc));
        assert!(!app.transcript_focused());
        // clipboard = "none": registers only.
        app.on_ui(UiOp::Options {
            values: serde_json::json!({ "editor.mode": "vim", "clipboard": "none", "timeoutlen": 0 }),
        });
        app.osc_out.clear();
        app.focus_transcript();
        typ(&mut app, "/hello");
        app.on_key(KeyEvent::from(KeyCode::Enter));
        typ(&mut app, "yy");
        assert!(app.osc_out.is_empty());
        // The vim editor shares the register: p puts the yanked line.
        app.focus_input();
        app.input.set("");
        app.vim_mode(VimMode::Normal);
        typ(&mut app, "p");
        assert!(
            app.input.text.contains("hello there"),
            "{:?}",
            app.input.text
        );
    }

    #[test]
    fn aliases_and_0_4_editing_keys() {
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let mut app = App::new(tx);
        app.commands = vec![crate::harness::front::UiCommand {
            name: "quit".into(),
            description: "Quit".into(),
            usage: String::new(),
            aliases: vec!["exit".into(), "q".into()],
            palette: true,
            args: vec![],
            args_callback: None,
            generation: 1,
            callback: 3,
        }];
        // /exit runs /quit's callback; completion finds it by alias.
        app.input.set("/exi");
        app.refresh_popup();
        assert_eq!(app.popup.as_ref().unwrap().items[0].value, "/quit");
        app.input.set("/exit");
        app.on_key(KeyEvent::from(KeyCode::Enter));
        let sent: Vec<_> = std::iter::from_fn(|| rx.try_recv().ok()).collect();
        assert!(
            sent.iter()
                .any(|c| matches!(c, HostCmd::Invoke { callback: 3, .. }))
        );
        // Ctrl+A / Ctrl+E move in the draft; Ctrl+D deletes, then quits when empty.
        app.input.set("abc");
        let ctrl = |c| KeyEvent::new(KeyCode::Char(c), KeyModifiers::CONTROL);
        app.on_key(ctrl('a'));
        assert_eq!(app.input.cursor, 0);
        app.on_key(ctrl('d'));
        assert_eq!(app.input.text, "bc");
        app.on_key(ctrl('e'));
        assert_eq!(app.input.cursor, 2);
        app.input.set("");
        assert!(!app.quit);
        app.on_key(ctrl('d'));
        assert!(app.quit);
    }

    // ---- v0.10: attachments, viewer, incremental layout ---------------------

    fn att_event(seq: u64, att: crate::harness::events::AttachmentRec) -> Event {
        Event {
            run_id: String::new(),
            seq,
            ts: 0,
            body: EventBody::UserMessage {
                text: "see attached".into(),
                source: String::new(),
                attachments: vec![att],
            },
        }
    }

    fn rec(content: Option<&str>, file: Option<&str>) -> crate::harness::events::AttachmentRec {
        crate::harness::events::AttachmentRec {
            kind: "paste".into(),
            name: "Pasted text".into(),
            size: 9,
            lines: 3,
            content: content.map(str::to_string),
            file: file.map(str::to_string),
            meta: Value::Null,
        }
    }

    #[test]
    fn big_pastes_become_attachments_and_chips_work() {
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let mut app = App::new(tx);
        app.on_ui(UiOp::Options {
            values: serde_json::json!({ "attach.paste_threshold": 100, "attach.paste_lines": 5 }),
        });
        // small: into the draft
        app.on_term(TermEvent::Paste("short\r\ntext".into()));
        assert_eq!(app.input.text, "short\ntext");
        assert!(sent(&mut rx).is_empty());
        app.input.clear();
        // over the line limit: an attachment
        app.on_term(TermEvent::Paste("1\n2\n3\n4\n5\n6\n7".into()));
        assert!(app.input.text.is_empty());
        let s = sent(&mut rx);
        assert!(
            matches!(&s[..], [HostCmd::Attach { kind, content, .. }] if kind == "paste" && content.ends_with("7"))
        );
        // over the size limit too
        app.on_term(TermEvent::Paste("x".repeat(101)));
        assert_eq!(sent(&mut rx).len(), 1);
        // the host answers with chips
        let chip = |id: u64, name: &str| UiAttachment {
            id,
            kind: "paste".into(),
            name: name.into(),
            size: 4812,
            lines: 4812,
            content: "body\nof it".into(),
        };
        app.on_ui(UiOp::Attachments {
            items: vec![chip(1, "Pasted text"), chip(2, "Other")],
        });
        let backend = ratatui::backend::TestBackend::new(70, 16);
        let mut term = ratatui::Terminal::new(backend).unwrap();
        term.draw(|f| crate::view::draw(f, &mut app)).unwrap();
        let screen: String = term
            .backend()
            .buffer()
            .content()
            .iter()
            .map(|c| c.symbol())
            .collect();
        assert!(
            screen.contains("▤ Pasted text · 4,812 lines · 4.7 KB"),
            "{screen}"
        );
        assert!(screen.contains("▤ Other"));
        // Backspace on an empty draft drops the last chip
        app.on_key(KeyEvent::from(KeyCode::Backspace));
        assert!(matches!(
            &sent(&mut rx)[..],
            [HostCmd::AttachRemove { id: Some(2) }]
        ));
        // the label is configurable
        app.on_ui(UiOp::Options {
            values: serde_json::json!({ "text.attachment": "#{n} {name} ({kind})" }),
        });
        term.draw(|f| crate::view::draw(f, &mut app)).unwrap();
        let screen: String = term
            .backend()
            .buffer()
            .content()
            .iter()
            .map(|c| c.symbol())
            .collect();
        assert!(screen.contains("#1 Pasted text (paste)"), "{screen}");
        // preview the newest chip in the viewer; y yanks it
        app.action("preview_attachment");
        assert!(matches!(&app.overlay, Overlay::View(v) if v.lines == ["body", "of it"]));
        app.on_key(KeyEvent::from(KeyCode::Char('j')));
        assert!(matches!(&app.overlay, Overlay::View(v) if v.offset == 1));
        app.on_key(KeyEvent::from(KeyCode::Char('y')));
        assert!(matches!(app.overlay, Overlay::None));
        assert_eq!(app.yank.as_ref().unwrap().text, "body\nof it");
        // submit with only chips (empty text) still sends
        app.on_key(KeyEvent::from(KeyCode::Enter));
        assert!(
            sent(&mut rx)
                .iter()
                .any(|c| matches!(c, HostCmd::Input { text, .. } if text.is_empty()))
        );
        // paste threshold 0/0: never an attachment
        app.on_ui(UiOp::Options {
            values: serde_json::json!({ "attach.paste_threshold": 0, "attach.paste_lines": 0 }),
        });
        app.on_term(TermEvent::Paste("y".repeat(10_000)));
        assert_eq!(app.input.text.len(), 10_000);
    }

    #[test]
    fn transcript_attachment_rows_open_inline_or_from_sidecar() {
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let mut app = App::new(tx);
        app.load_pane_for_test(
            "r1",
            "chat",
            vec![
                att_event(1, rec(Some("a\nb\nc"), None)),
                att_event(2, rec(None, Some("attachments/00ff-9.txt"))),
            ],
        );
        let backend = ratatui::backend::TestBackend::new(60, 20);
        let mut term = ratatui::Terminal::new(backend).unwrap();
        term.draw(|f| crate::view::draw(f, &mut app)).unwrap();
        let screen: String = term
            .backend()
            .buffer()
            .content()
            .iter()
            .map(|c| c.symbol())
            .collect();
        assert!(screen.contains("▤ Pasted text · 3 lines · 9 B"), "{screen}");
        // From the input: the newest attachment (a sidecar) is read by the host.
        app.action("open_attachment");
        let s = sent(&mut rx);
        assert!(
            matches!(&s[..], [HostCmd::ReadAttachment { run, file, .. }] if run == "r1" && file == "attachments/00ff-9.txt"),
            "{s:?}"
        );
        app.on_front(FrontEvent::Preview {
            title: "t".into(),
            text: "from disk".into(),
        });
        assert!(matches!(&app.overlay, Overlay::View(v) if v.lines == ["from disk"]));
        app.on_key(KeyEvent::from(KeyCode::Esc));
        assert!(matches!(app.overlay, Overlay::None));
        // On the first one's chip row in the transcript: shown inline.
        app.focus_transcript();
        let row = app.panes[0]
            .cache
            .as_ref()
            .unwrap()
            .out
            .rows
            .iter()
            .position(|r| r.att.is_some())
            .unwrap();
        app.panes[0].ts.row = row;
        app.action("open_attachment");
        assert!(matches!(&app.overlay, Overlay::View(v) if v.lines == ["a", "b", "c"]));
    }

    #[test]
    fn incremental_pane_layout_matches_a_full_render() {
        let theme = crate::theme::Theme::fallback();
        let mk = |n: u64| -> Vec<Event> {
            (1..=n)
                .map(|i| Event {
                    run_id: String::new(),
                    seq: i,
                    ts: 0,
                    body: if i % 2 == 1 {
                        EventBody::UserMessage {
                            text: format!("question {i}\nwith ```code``` and more"),
                            source: String::new(),
                            attachments: vec![],
                        }
                    } else {
                        EventBody::ModelResponse {
                            original: None,
                            provider: "p".into(),
                            model: "m".into(),
                            text: format!("answer {i}\n\n```rust\nfn f{i}() {{}}\n```\nafter"),
                            tool_calls: vec![],
                            usage: Default::default(),
                        }
                    },
                })
                .collect()
        };
        let all = mk(30);
        let mut inc = Pane::new("r".into(), "c".into(), all[..10].to_vec());
        crate::view::layout_pane(&mut inc, 50, &theme, 3, &Default::default(), "");
        for e in &all[10..] {
            inc.events.push(e.clone());
            crate::view::layout_pane(&mut inc, 50, &theme, 3, &Default::default(), "");
        }
        let mut full = Pane::new("r".into(), "c".into(), all.clone());
        crate::view::layout_pane(&mut full, 50, &theme, 3, &Default::default(), "");
        let (a, b) = (
            &inc.cache.as_ref().unwrap().out,
            &full.cache.as_ref().unwrap().out,
        );
        assert_eq!(a.lines, b.lines);
        assert_eq!(a.rows, b.rows);
        // a replaced history (same length, other seqs) re-renders
        let mut other = mk(30);
        for e in &mut other {
            e.seq += 100;
        }
        other[0].body = EventBody::UserMessage {
            text: "different".into(),
            source: String::new(),
            attachments: vec![],
        };
        inc.events = other;
        crate::view::layout_pane(&mut inc, 50, &theme, 3, &Default::default(), "");
        let first: String = inc
            .cache
            .as_ref()
            .unwrap()
            .out
            .rows
            .iter()
            .map(|r| r.text.clone())
            .collect();
        assert!(first.contains("different"));
    }

    #[test]
    fn input_window_layout_matches_the_full_layout() {
        let text: String = (0..300)
            .map(|i| {
                if i % 7 == 0 {
                    format!("long line {i} {}\n", "é".repeat(90))
                } else {
                    format!("l{i}\n")
                }
            })
            .collect();
        for cursor_line in [0usize, 1, 5, 150, 299, 300] {
            let mut inp = crate::input::Input::default();
            inp.set(&text);
            // place the cursor at the start of `cursor_line`
            let off = text
                .split_inclusive('\n')
                .take(cursor_line)
                .map(str::len)
                .sum::<usize>();
            inp.cursor = off;
            let (full, fc) = inp.layout(40);
            let (win, wc, base) = inp.layout_window(40, 8);
            // the window is a contiguous slice of the full rows, cursor included
            let start = fc.0 - wc.0;
            assert_eq!(
                &full[start..start + win.len()],
                &win[..],
                "line {cursor_line}"
            );
            assert_eq!(fc.1, wc.1);
            assert!(win.len() >= 8.min(full.len()));
            let before: usize = text[..base].matches('\n').count();
            let rows_before = if base == 0 {
                0
            } else {
                // Rows above the window (the prefix ends with a newline).
                let mut pre = crate::input::Input::default();
                pre.set(&text[..base - 1]);
                pre.layout(40).0.len()
            };
            assert_eq!(rows_before, start, "base {base} ({before} lines)");
        }
    }

    fn v011_draw(app: &mut App, w: u16, h: u16) -> String {
        let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(w, h)).unwrap();
        term.draw(|f| crate::view::draw(f, app)).unwrap();
        let buf = term.backend().buffer().clone();
        let mut out = String::new();
        for y in 0..h {
            for x in 0..w {
                out.push_str(buf[(x, y)].symbol());
            }
            out.push('\n');
        }
        out
    }

    fn v011_pane(id: &str, float: bool) -> UiPane {
        UiPane {
            id: id.into(),
            title: id.to_uppercase(),
            kind: "lua".into(),
            focusable: true,
            mode: id.into(),
            float: float.then(|| crate::harness::front::FloatSpec {
                width: crate::harness::front::Dim {
                    value: 20,
                    percent: false,
                },
                height: crate::harness::front::Dim {
                    value: 50,
                    percent: true,
                },
                anchor: "center".into(),
                z: 50,
                closable: true,
                ..Default::default()
            }),
            ..Default::default()
        }
    }

    fn v011_line(id: &str, text: &str) -> UiOp {
        UiOp::PaneContent {
            id: id.into(),
            blocks: vec![PBlock::Line {
                spans: vec![crate::harness::front::PSpan {
                    text: text.into(),
                    ..Default::default()
                }],
            }],
            error: None,
        }
    }

    fn v011_key(mode: &str, key: &str, target: KeyTarget) -> UiKey {
        UiKey {
            mode: mode.into(),
            key: key.into(),
            desc: String::new(),
            target,
            remap: false,
        }
    }

    #[test]
    fn v011_layout_focus_cycle_pane_keys_and_floats() {
        use crate::layout::{Dir, LayoutNode, SizeSpec};
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let mut app = App::new(tx);
        app.load_pane_for_test("r1", "chat", vec![]);
        app.on_ui(UiOp::Layout {
            tree: Some(LayoutNode::split(
                Dir::Row,
                vec![
                    LayoutNode::split(
                        Dir::Col,
                        vec![
                            LayoutNode::leaf("chats", SizeSpec::default()),
                            LayoutNode::leaf(
                                "input",
                                SizeSpec {
                                    auto: true,
                                    ..Default::default()
                                },
                            ),
                            LayoutNode::leaf(
                                "footer",
                                SizeSpec {
                                    cells: Some(1),
                                    ..Default::default()
                                },
                            ),
                        ],
                        SizeSpec::default(),
                    ),
                    LayoutNode::leaf(
                        "side",
                        SizeSpec {
                            cells: Some(16),
                            ..Default::default()
                        },
                    ),
                ],
                SizeSpec::default(),
            )),
        });
        let mut quiet = v011_pane("quiet", false);
        quiet.focusable = false;
        let mut side = v011_pane("side", false);
        side.has_on_key = true;
        app.on_ui(UiOp::Panes {
            items: vec![side, quiet],
        });
        app.on_ui(v011_line("side", "hello side"));
        app.on_ui(UiOp::Keymaps {
            items: vec![
                v011_key("e", "<F6>", KeyTarget::Builtin("focus_next".into())),
                v011_key("t", "<F6>", KeyTarget::Builtin("focus_next".into())),
                v011_key("p", "<F6>", KeyTarget::Builtin("focus_next".into())),
                v011_key(
                    "pane:side",
                    "x",
                    KeyTarget::Lua {
                        generation: 1,
                        callback: 9,
                    },
                ),
                v011_key("p", "x", KeyTarget::Builtin("help".into())),
                v011_key("p", "?", KeyTarget::Builtin("help".into())),
            ],
        });
        let s = v011_draw(&mut app, 60, 14);
        let lines: Vec<&str> = s.lines().collect();
        assert!(lines[0].ends_with("╭ SIDE ────────╮"), "{s}");
        assert!(s.contains("hello side"));
        // The pane reported its inner size to the harness.
        assert!(
            sent(&mut rx).iter().any(|c| matches!(c, HostCmd::PaneSize { id, width: 14, height: 12, focused: false } if id == "side")),
        );
        // input -> transcript -> side -> input (quiet is not focusable)
        assert_eq!(app.focus_order(), vec!["input", "transcript", "side"]);
        app.on_key(KeyEvent::from(KeyCode::F(6)));
        assert!(app.transcript_focused());
        app.on_key(KeyEvent::from(KeyCode::F(6)));
        assert_eq!(app.pane_focus.as_deref(), Some("side"));
        assert_eq!(app.map_mode(), 'p');
        let s = v011_draw(&mut app, 60, 14);
        assert!(s.contains(" SIDE "), "footer badge: {s}");
        sent(&mut rx);
        // the pane's own mode wins over the any-pane mapping
        app.on_key(KeyEvent::from(KeyCode::Char('x')));
        assert!(matches!(
            &sent(&mut rx)[..],
            [HostCmd::Invoke { callback: 9, .. }]
        ));
        assert!(matches!(app.overlay, Overlay::None));
        // an unmapped key goes to on_key
        app.on_key(KeyEvent::from(KeyCode::Char('z')));
        assert!(
            matches!(&sent(&mut rx)[..], [HostCmd::PaneKey { id, key }] if id == "side" && key == "z")
        );
        app.on_key(KeyEvent::new(KeyCode::Char('a'), KeyModifiers::CONTROL));
        assert!(matches!(&sent(&mut rx)[..], [HostCmd::PaneKey { key, .. }] if key == "<C-a>"));
        // Esc gives the input back
        app.on_key(KeyEvent::from(KeyCode::Esc));
        assert_eq!(app.pane_focus, None);
        assert_eq!(app.map_mode(), 'e');
        // a hidden pane takes no space and cannot be focused
        app.on_ui(UiOp::Hidden {
            ids: vec!["side".into()],
        });
        let s = v011_draw(&mut app, 60, 14);
        assert!(!s.contains("SIDE"), "{s}");
        assert_eq!(app.focus_order(), vec!["input", "transcript"]);
        app.on_ui(UiOp::Focus { id: "side".into() });
        assert_eq!(app.pane_focus, None);
        app.on_ui(UiOp::Hidden { ids: vec![] });
        // a float: centered, drawn over the layout, Esc closes it
        let mut defs = app.pane_defs.clone();
        defs.push(v011_pane("pop", true));
        app.on_ui(UiOp::Panes { items: defs });
        app.on_ui(v011_line("pop", "floating"));
        app.on_ui(UiOp::Focus { id: "pop".into() });
        let s = v011_draw(&mut app, 60, 14);
        let row = s.lines().position(|l| l.contains("╭ POP")).unwrap();
        assert_eq!(row, 3, "{s}");
        assert_eq!(
            s.lines().nth(3).unwrap().chars().position(|c| c == '╭'),
            Some(20)
        );
        assert!(s.contains("floating"));
        assert_eq!(app.focus_order().last().unwrap(), "pop");
        sent(&mut rx);
        app.on_key(KeyEvent::from(KeyCode::Char('q')));
        assert!(matches!(&sent(&mut rx)[..], [HostCmd::PaneClosed { id }] if id == "pop"));
        assert!(app.pane_defs.iter().all(|d| d.id != "pop"));
        assert_eq!(app.pane_focus, None);
        let s = v011_draw(&mut app, 60, 14);
        assert!(!s.contains("floating"));
    }

    #[test]
    fn v011_border_styles_and_ascii_glyphs() {
        let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();
        let mut app = App::new(tx);
        app.load_pane_for_test("r1", "one", vec![]);
        app.load_pane_for_test("r2", "two", vec![]);
        let corner = |app: &mut App| {
            v011_draw(app, 40, 10)
                .lines()
                .nth(1)
                .unwrap()
                .chars()
                .next()
                .unwrap()
        };
        for (style, c) in [
            ("rounded", '╭'),
            ("plain", '┌'),
            ("double", '╔'),
            ("thick", '┏'),
            ("ascii", '+'),
        ] {
            app.on_ui(UiOp::Options {
                values: serde_json::json!({ "border": style }),
            });
            assert_eq!(corner(&mut app), c, "{style}");
        }
        app.on_ui(UiOp::Options {
            values: serde_json::json!({ "border": "none" }),
        });
        assert_eq!(corner(&mut app), ' ');
        // a pane's own border wins over the option
        let mut input = v011_pane("input", false);
        input.kind = "builtin".into();
        input.border = Some("double".into());
        app.on_ui(UiOp::Panes { items: vec![input] });
        let s = v011_draw(&mut app, 40, 10);
        assert!(s.contains('╔'), "{s}");
        // ASCII glyphs: nothing outside ASCII on screen
        app.on_ui(UiOp::Options {
            values: serde_json::json!({ "glyphs": "ascii" }),
        });
        app.on_ui(UiOp::Status {
            segments: vec![Segment {
                text: "⟳ running · ok".into(),
                style: String::new(),
                badge: false,
            }],
        });
        let s = v011_draw(&mut app, 40, 10);
        assert!(s.is_ascii(), "{s}");
        assert!(s.contains("~ running . ok"), "{s}");
    }
}

#[cfg(test)]
mod server_tool_render_tests {
    use super::*;
    use crate::harness::events::{Event, EventBody};

    fn ev(seq: u64, body: EventBody) -> Event {
        Event {
            run_id: String::new(),
            seq,
            ts: 0,
            body,
        }
    }

    fn st(
        seq: u64,
        id: &str,
        name: &str,
        summary: &str,
        status: &str,
        phase: &str,
        display: Option<&str>,
    ) -> Event {
        ev(
            seq,
            EventBody::ServerToolCall {
                id: id.into(),
                name: name.into(),
                kind: format!("{name}_call"),
                summary: summary.into(),
                status: status.into(),
                phase: phase.into(),
                display: display.map(str::to_string),
                hidden: false,
            },
        )
    }

    fn lines(p: &Pane) -> Vec<String> {
        p.cache
            .as_ref()
            .unwrap()
            .out
            .lines
            .iter()
            .map(|l| {
                l.spans
                    .iter()
                    .map(|s| s.content.as_ref())
                    .collect::<String>()
            })
            .collect()
    }

    #[test]
    fn server_tool_calls_render_distinctly_and_are_customizable() {
        let events = vec![
            ev(
                1,
                EventBody::UserMessage {
                    text: "news?".into(),
                    source: String::new(),
                    attachments: vec![],
                },
            ),
            st(2, "ws_1", "web_search", "", "in_progress", "start", None),
            st(
                3,
                "ws_1",
                "web_search",
                "rust news",
                "completed",
                "done",
                None,
            ),
            st(
                4,
                "ctc_1",
                "x_keyword_search",
                "{}",
                "in_progress",
                "start",
                None,
            ),
            ev(
                5,
                EventBody::ModelResponse {
                    original: None,
                    provider: "grok".into(),
                    model: "grok".into(),
                    text: "Answer.".into(),
                    tool_calls: vec![crate::harness::events::ToolCallRec {
                        id: "c1".into(),
                        name: "fetch_url".into(),
                        args: serde_json::json!({"url": "https://x"}),
                        signature: None,
                    }],
                    usage: Default::default(),
                },
            ),
        ];
        let theme = Theme::fallback();
        let mut p = Pane::new("r".into(), "chat".into(), events);
        crate::view::layout_pane(&mut p, 80, &theme, 3, &Default::default(), "");
        let l = lines(&p);
        let joined = l.join("\n");
        assert!(
            joined.contains("◆ server · web_search (rust news) · completed"),
            "{joined}"
        );
        assert!(
            !joined.contains("in_progress · ") || !joined.contains("web_search ()"),
            "{joined}"
        );
        assert_eq!(
            joined.matches("web_search").count(),
            1,
            "latest state only: {joined}"
        );
        assert!(
            joined.contains("◆ server · x_keyword_search ({}) · in_progress"),
            "{joined}"
        );
        assert!(joined.contains("⚙ fetch_url"), "{joined}");
        // Distinct colour role from local tool calls.
        let color_of = |needle: &str| {
            p.cache
                .as_ref()
                .unwrap()
                .out
                .lines
                .iter()
                .flat_map(|l| l.spans.iter())
                .find(|s| s.content.contains(needle))
                .and_then(|s| s.style.fg)
        };
        assert_eq!(color_of("web_search"), Some(theme.server_tool));
        assert_eq!(color_of("fetch_url"), Some(theme.tool));
        assert_ne!(theme.server_tool, theme.tool);

        // Custom template and label.
        let style = crate::view::ServerToolStyle {
            template: Some("[{label}] {name} {summary} <{status}> {icon}".into()),
            label: "hosted".into(),
        };
        crate::view::layout_pane(&mut p, 80, &theme, 3, &style, "");
        let joined = lines(&p).join("\n");
        assert!(
            joined.contains("[hosted] web_search rust news <completed> ◆"),
            "{joined}"
        );

        // Hidden.
        let hide = crate::view::ServerToolStyle {
            template: None,
            label: "server".into(),
        };
        crate::view::layout_pane(&mut p, 80, &theme, 3, &hide, "");
        assert!(!lines(&p).join("\n").contains("web_search"));

        // Hook-provided display wins.
        p.events[2] = st(
            3,
            "ws_1",
            "web_search",
            "rust news",
            "completed",
            "done",
            Some("searched the web"),
        );
        p.cache = None;
        crate::view::layout_pane(&mut p, 80, &theme, 3, &Default::default(), "");
        let joined = lines(&p).join("\n");
        assert!(
            joined.contains("searched the web") && !joined.contains("web_search ("),
            "{joined}"
        );
    }

    #[test]
    fn server_tool_style_reads_options_and_theme_role_falls_back() {
        let s = crate::view::ServerToolStyle::from_options(&serde_json::json!({}));
        assert_eq!(s, crate::view::ServerToolStyle::default());
        let s = crate::view::ServerToolStyle::from_options(
            &serde_json::json!({"text.server_tool": false, "text.server_tool_label": "cloud"}),
        );
        assert!(s.template.is_none());
        assert_eq!(s.label, "cloud");
        // A theme that does not define server_tool inherits the default colour.
        let t = Theme::from_value(
            "mine",
            &serde_json::json!({"tool": "red"}),
            &Theme::fallback(),
        )
        .unwrap();
        assert_eq!(t.server_tool, Theme::fallback().server_tool);
        let t = Theme::from_value(
            "mine",
            &serde_json::json!({"server_tool": "#010203"}),
            &Theme::fallback(),
        )
        .unwrap();
        assert_eq!(t.server_tool, ratatui::style::Color::Rgb(1, 2, 3));
    }
}
