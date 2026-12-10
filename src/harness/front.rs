//! The boundary between the harness core and a frontend (TUI, headless CLI,
//! MCP stdio server, tests). Everything crossing it is plain data.

use crate::harness::events::Event;
use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Level {
    Debug,
    Info,
    Warn,
    Error,
}

impl Level {
    pub fn as_str(self) -> &'static str {
        match self {
            Level::Debug => "debug",
            Level::Info => "info",
            Level::Warn => "warn",
            Level::Error => "error",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum RunStatus {
    /// The run's loop is waiting in `run:receive()`.
    Idle,
    Busy,
    Stopped,
}

/// A slash command / palette entry registered with `h.api.ui.command`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct UiCommand {
    pub name: String,
    pub description: String,
    pub usage: String,
    /// Other names the command answers to (`/exit` for `/quit`).
    #[serde(default)]
    pub aliases: Vec<String>,
    /// Listed in the command palette (`palette = false` hides it).
    #[serde(default = "yes")]
    pub palette: bool,
    /// Static argument completions (a function-valued `args` is resolved on demand).
    pub args: Vec<String>,
    /// Callback producing argument completions (`args = function(prefix)`).
    pub args_callback: Option<u64>,
    pub generation: u64,
    pub callback: u64,
}

fn yes() -> bool {
    true
}

/// A key mapping registered with `h.api.keymap.set` (or `h.api.ui.keymap`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct UiKey {
    /// Editor mode letter: `e` (standard), `n`, `i`, `v`, `c` (vim).
    pub mode: String,
    /// Left-hand side in canonical Vim notation (`<C-d>`, `<Space>t`, `gT`).
    pub key: String,
    pub desc: String,
    pub target: KeyTarget,
    /// A key-sequence right-hand side is itself remapped (`remap = true`).
    #[serde(default)]
    pub remap: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum KeyTarget {
    /// A built-in frontend action (scroll, help, palette, ...).
    Builtin(String),
    /// A Lua callback.
    Lua { generation: u64, callback: u64 },
    /// Keys to replay (canonical Vim notation).
    Keys(String),
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Segment {
    pub text: String,
    /// A theme role name ("accent", "muted", "success", ...), or empty.
    #[serde(default)]
    pub style: String,
    #[serde(default)]
    pub badge: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PickItem {
    pub label: String,
    #[serde(default)]
    pub hint: String,
    pub value: Value,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PickSpec {
    pub title: String,
    pub items: Vec<PickItem>,
    pub current: Option<usize>,
    pub generation: u64,
    pub on_select: Option<u64>,
    pub on_preview: Option<u64>,
    pub on_cancel: Option<u64>,
    pub on_delete: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Completion {
    pub value: String,
    #[serde(default)]
    pub hint: String,
}

/// A pending attachment as shown in the input chips.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct UiAttachment {
    pub id: u64,
    pub kind: String,
    pub name: String,
    pub size: usize,
    pub lines: usize,
    pub content: String,
}

/// UI operations requested through `h.api.ui` (TUI only).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum UiOp {
    /// The pending attachments (chips above the input).
    Attachments {
        items: Vec<UiAttachment>,
    },
    Commands {
        items: Vec<UiCommand>,
    },
    Keymaps {
        items: Vec<UiKey>,
    },
    /// Editor options (`h.api.ui.set_option`): the full resolved set.
    Options {
        values: Value,
    },
    Themes {
        items: Vec<(String, Value)>,
    },
    SetTheme {
        name: String,
    },
    Status {
        segments: Vec<Segment>,
    },
    Settings {
        value: Value,
    },
    Show {
        runs: Vec<String>,
        focus: usize,
    },
    History {
        run: String,
        name: String,
        events: Vec<Event>,
    },
    Pick {
        spec: PickSpec,
    },
    SetInput {
        text: String,
    },
    Action {
        name: String,
    },
    Quit,
    /// The screen layout (`h.api.ui.layout`); None: the built-in one.
    Layout {
        tree: Option<crate::layout::LayoutNode>,
    },
    /// Every pane and float the config defined (`h.api.ui.pane` / `float`).
    Panes {
        items: Vec<UiPane>,
    },
    /// Panes hidden with `h.api.ui.hide` / `toggle` (built-in ones too).
    Hidden {
        ids: Vec<String>,
    },
    /// A Lua pane's rendered content, or the error its render raised.
    PaneContent {
        id: String,
        blocks: Vec<PBlock>,
        error: Option<String>,
    },
    /// A transcript pane's run history (`h.api.ui.pane{ run = ... }`).
    Embed {
        id: String,
        run: String,
        name: String,
        events: Vec<Event>,
    },
    /// Give a pane the keyboard: a pane id, "input" or "transcript".
    Focus {
        id: String,
    },
}

/// A pane or float defined by the config (v0.11).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct UiPane {
    pub id: String,
    pub title: String,
    /// "lua" (a render function), "transcript" (a run), "builtin" (header,
    /// chats, input, footer: only title and border apply).
    pub kind: String,
    /// Border style; None: the `border` option (built-ins keep their own).
    pub border: Option<String>,
    pub focusable: bool,
    /// Wrap long lines (else they are cut).
    pub wrap: bool,
    /// Keymap mode name: keys map with `h.api.keymap.set("pane:<mode>", ...)`.
    pub mode: String,
    pub run: Option<String>,
    pub float: Option<FloatSpec>,
    pub has_on_key: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct FloatSpec {
    pub width: Dim,
    pub height: Dim,
    /// "center", "top", "bottom", "left", "right", "top_left", "top_right",
    /// "bottom_left", "bottom_right".
    pub anchor: String,
    pub row: i32,
    pub col: i32,
    pub z: i32,
    /// Esc / q close it (when they are not mapped in its mode).
    pub closable: bool,
}

/// A float dimension: cells, or a percent of the screen.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Dim {
    pub value: u16,
    pub percent: bool,
}

impl Dim {
    pub fn resolve(self, of: u16) -> u16 {
        if self.percent {
            ((of as u32 * self.value.min(100) as u32) / 100) as u16
        } else {
            self.value
        }
    }
}

/// A styled run of text in a Lua pane.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PSpan {
    pub text: String,
    /// A theme role (`accent`, `muted`, `error`, ...).
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub style: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fg: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bg: Option<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub bold: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub italic: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub underline: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub dim: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub reverse: bool,
}

/// One piece of a Lua pane's content, top to bottom.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum PBlock {
    Line {
        spans: Vec<PSpan>,
    },
    List {
        items: Vec<Vec<PSpan>>,
        selected: Option<usize>,
    },
    Gauge {
        ratio: f64,
        label: String,
        style: String,
    },
    Table {
        header: Vec<String>,
        rows: Vec<Vec<String>>,
        widths: Vec<u16>,
        selected: Option<usize>,
    },
}

/// Harness -> frontend.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum FrontEvent {
    /// Read-only text to show (an attachment preview).
    Preview {
        title: String,
        text: String,
    },
    /// The config finished loading (or failed and fell back).
    Ready {
        config: String,
        generation: u64,
    },
    /// An event was appended to a run's conversation file.
    Event {
        run: String,
        event: Event,
    },
    /// Streaming text from an in-flight model request (not persisted).
    Delta {
        run: String,
        text: String,
    },
    RunStatus {
        run: String,
        name: String,
        status: RunStatus,
        activity: String,
    },
    Notify {
        level: Level,
        text: String,
    },
    Ui(UiOp),
    Completions {
        req: u64,
        items: Vec<Completion>,
    },
    /// Reply to an MCP request (`clanker mcp-serve`): exactly one of
    /// `result` / `error` is set.
    McpReply {
        req: Value,
        result: Option<Value>,
        error: Option<Value>,
    },
    /// The harness has no busy task, queued input or due schedule.
    /// `seen` counts the [`HostCmd`]s processed so far, so a frontend can
    /// tell whether the idle state already reflects its last command.
    Idle {
        idle: bool,
        seen: u64,
    },
    Exit,
}

/// Frontend -> harness.
#[derive(Debug, Clone, PartialEq)]
pub enum HostCmd {
    /// Text the user submitted; delivered to the config's `input` hook.
    Input {
        text: String,
        pane: Option<String>,
    },
    /// Invoke a Lua callback registered through `h.api.ui` (command, key, picker).
    Invoke {
        generation: u64,
        callback: u64,
        arg: Value,
    },
    Complete {
        req: u64,
        generation: u64,
        callback: u64,
        prefix: String,
    },
    /// Interrupt a run's in-flight work (`run:cancel()`).
    Interrupt {
        run: String,
    },
    /// A large paste (or other frontend content) to attach.
    Attach {
        kind: String,
        name: String,
        content: String,
    },
    /// Remove a pending attachment (None: all).
    AttachRemove {
        id: Option<u64>,
    },
    /// Show a recorded attachment's sidecar file (FrontEvent::Preview).
    ReadAttachment {
        run: String,
        file: String,
        title: String,
    },
    /// A key for a focused Lua pane that no mapping took (its `on_key`).
    PaneKey {
        id: String,
        key: String,
    },
    /// A pane's inner size or focus changed (re-renders it).
    PaneSize {
        id: String,
        width: u16,
        height: u16,
        focused: bool,
    },
    /// The user closed a float (Esc / q).
    PaneClosed {
        id: String,
    },
    /// Re-run the config (hot reload).
    Reload,
    Shutdown,
    /// `clanker mcp-serve`: list the served tool registry.
    McpList {
        req: Value,
    },
    /// `clanker mcp-serve`: call a tool for an external MCP client.
    McpCall {
        req: Value,
        name: String,
        args: Value,
    },
    /// `clanker mcp-serve`: the client cancelled request `req`.
    McpCancel {
        req: Value,
    },
}
