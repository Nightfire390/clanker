//! One Luau VM ("config generation"). A hot reload builds a fresh VM; runs
//! started by an older generation keep their VM (and its config) alive
//! until they finish.

use crate::config::{FetchConfig, LuaLimits, ProviderConfig};
use crate::harness::convert::{Empty, json_to_lua, lua_to_json};
use crate::harness::host::Host;
use mlua::{Function, Lua, LuaOptions, StdLib, Table, Value as LV, VmState};
use serde::Deserialize;
use serde_json::Value;
use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::rc::{Rc, Weak};
use std::time::{Duration, Instant};

/// Settings a config sets through `h.api.config.set`.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct HarnessConfig {
    pub providers: BTreeMap<String, ProviderConfig>,
    /// "provider/model" or "provider".
    pub default_model: Option<String>,
    /// Policy for `h.api.http` (timeouts, size caps, allow_cidrs).
    pub http: FetchConfig,
    pub lua: LuaLimits,
    /// What runs record (`model.delta` batching).
    pub record: crate::config::RecordConfig,
    /// Cooperative cancellation (tool grace period).
    pub cancel: crate::config::CancelConfig,
    /// Opaque frontend settings (mouse, input rows, ...), passed to the TUI.
    pub ui: Value,
}

#[derive(Clone)]
pub enum ToolHandler {
    /// A domain tool written in Lua.
    Lua(Function),
    /// A tool of an attached MCP server, exposed by the config.
    Mcp { server: String, tool: String },
    /// A `harness_*` system tool (wraps an h.api primitive).
    System(&'static str),
}

#[derive(Clone)]
pub struct ToolDef {
    pub name: String,
    pub description: String,
    pub schema: Value,
    pub handler: ToolHandler,
    pub model_visible: bool,
    /// Where it was defined: "domain", "mcp:<server>", "system".
    pub origin: String,
}

impl ToolDef {
    pub fn kind(&self) -> &'static str {
        match self.handler {
            ToolHandler::Lua(_) => "domain",
            ToolHandler::Mcp { .. } => "mcp",
            ToolHandler::System(_) => "system",
        }
    }
}

pub struct HookDef {
    pub id: u64,
    pub event: String,
    pub priority: i64,
    /// An error in this handler aborts the run (otherwise logged and skipped).
    pub fatal: bool,
    pub func: Function,
}

pub struct HandlerDef {
    pub name: String,
    pub func: Function,
    pub model_schedulable: bool,
    pub description: String,
    pub args_schema: Value,
}

#[derive(Default)]
pub struct UiState {
    pub commands: Vec<crate::harness::front::UiCommand>,
    pub keymaps: Vec<crate::harness::front::UiKey>,
    /// Options set with `h.api.ui.set_option` (defaults are not stored).
    pub options: BTreeMap<String, Value>,
    pub themes: Vec<(String, Value)>,
    pub theme: Option<String>,
    pub status: Vec<crate::harness::front::Segment>,
    /// The layout tree (`h.api.ui.layout`); None: the built-in one.
    pub layout: Option<crate::layout::LayoutNode>,
    /// Panes and floats (`h.api.ui.pane` / `float`), in definition order.
    pub panes: Vec<crate::harness::front::UiPane>,
    /// Hidden pane ids.
    pub hidden: Vec<String>,
    /// Ops requested while the config was still loading.
    pub pending: Vec<crate::harness::front::UiOp>,
}

/// Per-VM registries. Lives in the Lua app-data so API callbacks can reach it.
pub struct Registry {
    pub generation: u64,
    pub source: String,
    /// FNV-1a 64 (hex) of the config source text (recorded in run meta).
    pub config_hash: RefCell<Option<String>>,
    /// The tool-registry diff of the reload that created this generation.
    pub reload_diff: RefCell<Option<Value>>,
    /// When the currently running Lua slice started (None: no Lua running).
    pub slice_start: Cell<Option<Instant>>,
    pub timeout: Cell<Duration>,
    /// False until the config chunk finished successfully.
    pub live: Cell<bool>,
    pub config: RefCell<HarnessConfig>,
    /// Merged `h.api.config.set` input (validated into `config`).
    pub config_raw: RefCell<Value>,
    pub tools: RefCell<BTreeMap<String, ToolDef>>,
    pub hooks: RefCell<Vec<HookDef>>,
    pub handlers: RefCell<BTreeMap<String, HandlerDef>>,
    pub system_tools: RefCell<BTreeMap<String, bool>>,
    pub callbacks: RefCell<HashMap<u64, Function>>,
    pub next_id: Cell<u64>,
    pub ui: RefCell<UiState>,
    /// Runs shown by `h.api.ui.show` and the focused index.
    pub ui_shown: RefCell<(Vec<String>, usize)>,
    pub modules: RefCell<HashMap<String, LV>>,
    /// MCP servers attached by this generation.
    pub mcp_names: RefCell<std::collections::BTreeSet<String>>,
    pub loading: RefCell<Vec<String>>,
    /// `h.api.fs.allow` policy (None: no file access).
    pub fs: RefCell<Option<crate::harness::api::fs::Policy>>,
    /// Lua panes' render state (see `api::pane`).
    pub panes: RefCell<BTreeMap<String, Rc<crate::harness::api::pane::PaneRt>>>,
}

impl Registry {
    pub fn next(&self) -> u64 {
        let n = self.next_id.get() + 1;
        self.next_id.set(n);
        n
    }
    pub fn add_callback(&self, f: Function) -> u64 {
        let id = self.next();
        self.callbacks.borrow_mut().insert(id, f);
        id
    }
}

pub struct VmCtx {
    pub host: Weak<Host>,
    pub reg: Rc<Registry>,
}

pub struct Vm {
    pub generation: u64,
    pub lua: Lua,
    pub reg: Rc<Registry>,
}

pub fn rt_err(msg: impl Into<String>) -> mlua::Error {
    mlua::Error::runtime(msg.into())
}

/// The host and registry for the VM a callback runs in.
pub fn ctx(lua: &Lua) -> mlua::Result<(Rc<Host>, Rc<Registry>)> {
    let c = lua
        .app_data_ref::<VmCtx>()
        .ok_or_else(|| rt_err("harness context missing"))?;
    let host = c
        .host
        .upgrade()
        .ok_or_else(|| rt_err("harness is shutting down"))?;
    Ok((host, c.reg.clone()))
}

pub fn to_json(v: &LV) -> mlua::Result<Value> {
    lua_to_json(v, Empty::Object, None)
}

pub fn to_lua(lua: &Lua, v: &Value) -> mlua::Result<LV> {
    json_to_lua(lua, v)
}

/// Embedded `clanker.*` modules (the default config is built from these).
pub const BUILTIN_MODULES: &[(&str, &str)] = &[(
    "clanker.defaults",
    include_str!("../../defaults/lua/clanker/defaults.lua"),
)];

pub const DEFAULT_INIT: &str = include_str!("../../defaults/init.lua");

impl Vm {
    pub fn new(host: &Rc<Host>, generation: u64, source: &str) -> mlua::Result<Vm> {
        let libs = StdLib::COROUTINE
            | StdLib::TABLE
            | StdLib::STRING
            | StdLib::UTF8
            | StdLib::BIT
            | StdLib::MATH
            | StdLib::OS // Luau's os: clock/date/difftime/time only
            | StdLib::BUFFER;
        let lua = Lua::new_with(libs, LuaOptions::new())?;
        lua.set_memory_limit(256 << 20)?;
        let reg = Rc::new(Registry {
            generation,
            source: source.to_string(),
            config_hash: RefCell::new(None),
            reload_diff: RefCell::new(None),
            slice_start: Cell::new(None),
            timeout: Cell::new(Duration::from_millis(LuaLimits::default().timeout_ms)),
            live: Cell::new(false),
            config: RefCell::new(HarnessConfig::default()),
            config_raw: RefCell::new(serde_json::json!({})),
            tools: RefCell::new(BTreeMap::new()),
            hooks: RefCell::new(vec![]),
            handlers: RefCell::new(BTreeMap::new()),
            system_tools: RefCell::new(BTreeMap::new()),
            callbacks: RefCell::new(HashMap::new()),
            next_id: Cell::new(0),
            ui_shown: RefCell::new((vec![], 0)),
            ui: RefCell::new(UiState::default()),
            modules: RefCell::new(HashMap::new()),
            mcp_names: RefCell::new(Default::default()),
            loading: RefCell::new(vec![]),
            fs: RefCell::new(None),
            panes: RefCell::new(BTreeMap::new()),
        });
        lua.set_app_data(VmCtx {
            host: Rc::downgrade(host),
            reg: reg.clone(),
        });
        let r = reg.clone();
        lua.set_interrupt(move |_| match r.slice_start.get() {
            Some(s) if s.elapsed() > r.timeout.get() => Err(rt_err(format!(
                "Lua ran for more than {:.1}s without yielding (lua.timeout_ms)",
                r.timeout.get().as_secs_f32()
            ))),
            _ => Ok(VmState::Continue),
        });
        crate::harness::api::install(&lua, host)?;
        install_require(&lua, host.opts.config_dir.clone())?;
        lua.sandbox(true)?;
        Ok(Vm {
            generation,
            lua,
            reg,
        })
    }

    /// Run a config chunk to completion (it may call async API functions).
    pub async fn exec(&self, name: &str, code: &str) -> Result<(), String> {
        let chunk = self.lua.load(code).set_name(format!("@{name}"));
        let f = chunk
            .into_function()
            .map_err(|e| describe_error(&e, name, code))?;
        f.call_async::<()>(())
            .await
            .map_err(|e| describe_error(&e, name, code))
    }
}

fn module_file(root: &Path, name: &str) -> Result<PathBuf, String> {
    let ok = !name.is_empty()
        && name.len() <= 128
        && name.split('.').all(|seg| {
            !seg.is_empty()
                && seg
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
        });
    if !ok {
        return Err(format!(
            "require('{name}'): module names may only contain letters, digits, _ - and dots"
        ));
    }
    let rel: PathBuf = name.split('.').collect();
    let canon_root = root
        .canonicalize()
        .map_err(|_| format!("require('{name}'): no config directory {}", root.display()))?;
    for base in [root.join("lua"), root.to_path_buf()] {
        for ext in ["lua", "luau"] {
            let p = base.join(&rel).with_extension(ext);
            if let Ok(c) = p.canonicalize() {
                if c.starts_with(&canon_root) {
                    return Ok(c);
                }
            }
        }
    }
    Err(format!(
        "require('{name}'): module not found (looked in {0}/lua and {0})",
        root.display()
    ))
}

/// `require(name)`: embedded `clanker.*` modules, else `<config>/lua/<name>.lua`
/// or `<config>/<name>.lua`. Cached per VM; cycles are an error.
fn install_require(lua: &Lua, root: PathBuf) -> mlua::Result<()> {
    let f = lua.create_async_function(move |lua: Lua, name: String| {
        let root = root.clone();
        async move {
            let (_, reg) = ctx(&lua)?;
            if let Some(v) = reg.modules.borrow().get(&name) {
                return Ok(v.clone());
            }
            if reg.loading.borrow().contains(&name) {
                return Err(rt_err(format!("require('{name}'): circular require")));
            }
            let (label, code) = match BUILTIN_MODULES.iter().find(|(n, _)| *n == name) {
                Some((n, c)) => (format!("[builtin]/{n}.lua"), c.to_string()),
                None => {
                    let p = module_file(&root, &name).map_err(rt_err)?;
                    let code = std::fs::read_to_string(&p)
                        .map_err(|e| rt_err(format!("require('{name}'): {e}")))?;
                    let label = p
                        .strip_prefix(root.canonicalize().unwrap_or(root.clone()))
                        .map(|r| r.display().to_string())
                        .unwrap_or_else(|_| p.display().to_string());
                    (label, code)
                }
            };
            let func = lua
                .load(&code)
                .set_name(format!("@{label}"))
                .into_function()
                .map_err(|e| rt_err(describe_error(&e, &label, &code)))?;
            reg.loading.borrow_mut().push(name.clone());
            let res = func.call_async::<LV>(name.clone()).await;
            reg.loading.borrow_mut().retain(|n| n != &name);
            let v = match res? {
                LV::Nil => LV::Boolean(true),
                v => v,
            };
            reg.modules.borrow_mut().insert(name, v.clone());
            Ok(v)
        }
    })?;
    lua.globals().set("require", f)
}

/// One readable error: `file:line: message`, plus the source line for syntax errors.
pub fn describe_error(e: &mlua::Error, name: &str, code: &str) -> String {
    let msg = friendly(e);
    if let mlua::Error::SyntaxError { .. } = e {
        let prefix = format!("{name}:");
        if let Some(rest) = msg.strip_prefix(&prefix) {
            let digits: String = rest.chars().take_while(char::is_ascii_digit).collect();
            if let Ok(n) = digits.parse::<usize>() {
                if let Some(line) = code.lines().nth(n.saturating_sub(1)) {
                    return format!("syntax error: {msg}\n  {n:>4} | {line}");
                }
            }
        }
        return format!("syntax error: {msg}");
    }
    msg
}

/// Turn an mlua error into a short message keeping `file:line:`.
pub fn friendly(e: &mlua::Error) -> String {
    use mlua::Error as E;
    let s = match e {
        E::CallbackError { cause, traceback } => {
            let inner = friendly(cause);
            let loc = traceback
                .lines()
                .map(str::trim)
                .find(|l| !l.starts_with('[') && (l.contains(".lua:") || l.contains(".luau:")))
                .and_then(|l| {
                    let end = l
                        .find(".lua:")
                        .map(|i| i + 5)
                        .or(l.find(".luau:").map(|i| i + 6))?;
                    let digits: String =
                        l[end..].chars().take_while(char::is_ascii_digit).collect();
                    (!digits.is_empty()).then(|| format!("{}{digits}", &l[..end]))
                });
            return match loc {
                Some(loc) if !inner.contains(".lua:") && !inner.contains(".luau:") => {
                    format!("{loc}: {inner}")
                }
                _ => inner,
            };
        }
        E::WithContext { context, cause } => return format!("{context}: {}", friendly(cause)),
        E::MemoryError(_) => return "memory limit exceeded".into(),
        E::SyntaxError { message, .. } => message.clone(),
        E::RuntimeError(m) => m.clone(),
        E::ExternalError(e) => e.to_string(),
        other => other.to_string(),
    };
    let s = s.split("\nstack traceback").next().unwrap_or("").trim();
    s.lines().take(6).collect::<Vec<_>>().join("\n")
}

/// Read an optional field from an options table.
pub fn opt<T: mlua::FromLua>(t: &Table, k: &str) -> mlua::Result<Option<T>> {
    t.get::<Option<T>>(k)
}
