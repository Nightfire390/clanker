//! The harness host: one OS thread running a single-threaded tokio runtime
//! with a `LocalSet`. It owns the Luau VM generations, the run registry, the
//! task table (every Lua coroutine the harness drives), cancellation, the
//! scheduler, and the channel to the frontend.
//!
//! Lua never runs on the UI thread; the frontend only exchanges
//! [`FrontEvent`]/[`HostCmd`] messages with this thread.

use crate::harness::events::{Event, EventBody, EventWriter};
use crate::harness::front::{FrontEvent, HostCmd, Level, RunStatus, UiOp};
use crate::harness::store::{RunMeta, RunStore, ScheduleStore, StateStore};
use crate::harness::vm::{DEFAULT_INIT, Registry, Vm, friendly};
use mlua::{Function, MultiValue};
use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, HashMap, VecDeque};
use std::future::Future;
use std::io::Write;
use std::path::PathBuf;
use std::pin::Pin;
use std::rc::{Rc, Weak};
use std::sync::Arc;
use std::task::{Context, Poll};
use std::time::{Duration, Instant};
use tokio::sync::Notify;
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};

pub type EnvFn = Arc<dyn Fn(&str) -> Option<String> + Send + Sync>;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    Tui,
    Headless,
    McpServe,
    /// `--check-config`: load the config, start nothing.
    Check,
}

impl Mode {
    pub fn as_str(self) -> &'static str {
        match self {
            Mode::Tui => "tui",
            Mode::Headless => "headless",
            Mode::McpServe => "mcp-serve",
            Mode::Check => "check",
        }
    }
}

#[derive(Clone)]
pub enum ConfigSource {
    /// A user config file (normally `~/.config/clanker/init.lua`).
    File(PathBuf),
    /// The embedded default config.
    Defaults,
    /// Inline source (tests).
    #[cfg_attr(not(test), allow(dead_code))]
    Inline { name: String, code: String },
}

impl ConfigSource {
    pub fn label(&self) -> String {
        match self {
            ConfigSource::File(p) => p.display().to_string(),
            ConfigSource::Defaults => "built-in defaults".into(),
            ConfigSource::Inline { name, .. } => name.clone(),
        }
    }
    fn load(&self) -> Result<(String, String), String> {
        match self {
            ConfigSource::File(p) => {
                let code = std::fs::read_to_string(p)
                    .map_err(|e| format!("cannot read {}: {e}", p.display()))?;
                let name = p
                    .file_name()
                    .map(|n| n.to_string_lossy().to_string())
                    .unwrap_or_else(|| "init.lua".into());
                Ok((name, code))
            }
            ConfigSource::Defaults => Ok(("[builtin]/init.lua".into(), DEFAULT_INIT.into())),
            ConfigSource::Inline { name, code } => Ok((name.clone(), code.clone())),
        }
    }
}

#[derive(Clone)]
pub struct HostOptions {
    pub config: ConfigSource,
    /// Root for `require` and `secrets.toml`.
    pub config_dir: PathBuf,
    pub data_dir: PathBuf,
    pub mode: Mode,
    /// Watch the config directory and hot-reload on change.
    pub watch: bool,
    /// Fall back to the built-in defaults when the user config fails to load.
    pub fallback: bool,
    pub env: EnvFn,
    /// Command-line choices for the config (`h.api.config.cli()`).
    pub cli: serde_json::Value,
}

pub struct HostHandle {
    pub tx: UnboundedSender<HostCmd>,
    pub rx: UnboundedReceiver<FrontEvent>,
    pub thread: std::thread::JoinHandle<()>,
}

/// Start the harness thread.
pub fn spawn(opts: HostOptions) -> HostHandle {
    let (cmd_tx, cmd_rx) = unbounded_channel();
    let (ev_tx, ev_rx) = unbounded_channel();
    let self_tx = cmd_tx.clone();
    let thread = std::thread::Builder::new()
        .name("clanker-harness".into())
        .stack_size(16 << 20)
        .spawn(move || {
            let rt = match tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
            {
                Ok(rt) => rt,
                Err(e) => {
                    let _ = ev_tx.send(FrontEvent::Notify {
                        level: Level::Error,
                        text: format!("cannot start runtime: {e}"),
                    });
                    let _ = ev_tx.send(FrontEvent::Exit);
                    return;
                }
            };
            let local = tokio::task::LocalSet::new();
            local.block_on(&rt, async move {
                match Host::new(opts, ev_tx.clone(), self_tx) {
                    Ok(host) => host.main_loop(cmd_rx).await,
                    Err(e) => {
                        let _ = ev_tx.send(FrontEvent::Notify {
                            level: Level::Error,
                            text: format!("{e:#}"),
                        });
                        let _ = ev_tx.send(FrontEvent::Exit);
                    }
                }
            });
        })
        .expect("spawn harness thread");
    HostHandle {
        tx: cmd_tx,
        rx: ev_rx,
        thread,
    }
}

/// Cooperative cancellation flag shared by a run and the task driving it.
///
/// Every `cancel()` bumps a counter. A cancellation point (an async harness
/// call wrapped in [`cancellable`]) is interrupted by any cancel that
/// happens while it waits. During a tool handler's *grace period*
/// ([`CancelState::grace`]) new cancellation points started after the
/// cancel are allowed to run, so a handler can clean up and report.
pub struct CancelState {
    flag: Cell<bool>,
    count: Cell<u64>,
    grace: Cell<u32>,
    notify: Notify,
}

impl CancelState {
    pub fn new() -> Rc<Self> {
        Rc::new(Self {
            flag: Cell::new(false),
            count: Cell::new(0),
            grace: Cell::new(0),
            notify: Notify::new(),
        })
    }
    pub fn cancel(&self) {
        self.flag.set(true);
        self.count.set(self.count.get() + 1);
        self.notify.notify_waiters();
    }
    /// Cancellation is in effect (and no grace period shields new work).
    pub fn is_set(&self) -> bool {
        self.flag.get() && self.grace.get() == 0
    }
    /// Cancellation was requested (also true during a grace period):
    /// what `h.api.cancel.requested()` reports.
    pub fn requested(&self) -> bool {
        self.flag.get()
    }
    pub fn reset(&self) {
        self.flag.set(false);
    }
    /// Enter a grace period (nestable); leave it by dropping the guard.
    pub fn grace(self: &Rc<Self>) -> GraceGuard {
        self.grace.set(self.grace.get() + 1);
        GraceGuard(self.clone())
    }
    /// Resolves when a cancel happens after `since` (a [`Self::mark`]), or
    /// when cancellation is in effect outside a grace period.
    pub async fn cancelled_since(&self, since: u64) {
        loop {
            if self.flag.get() && (self.count.get() > since || self.grace.get() == 0) {
                return;
            }
            let n = self.notify.notified();
            if self.flag.get() && (self.count.get() > since || self.grace.get() == 0) {
                return;
            }
            n.await;
        }
    }
    pub fn mark(&self) -> u64 {
        self.count.get()
    }
}

pub struct GraceGuard(Rc<CancelState>);

impl Drop for GraceGuard {
    fn drop(&mut self) {
        self.0.grace.set(self.0.grace.get().saturating_sub(1));
        // Waiters that were shielded by the grace period re-check.
        self.0.notify.notify_waiters();
    }
}

/// Run `f` unless/until `cancel` fires. `None` means cancelled.
pub async fn cancellable<F: Future>(cancel: &CancelState, f: F) -> Option<F::Output> {
    if cancel.is_set() {
        return None;
    }
    let since = cancel.mark();
    tokio::select! {
        biased;
        _ = cancel.cancelled_since(since) => None,
        r = f => Some(r),
    }
}

/// One Lua coroutine driven by the harness (a run loop, a hook dispatch, a
/// schedule handler, a UI callback, an MCP-served tool call, ...).
pub struct TaskCtx {
    pub id: u64,
    pub label: String,
    pub run: Option<String>,
    pub cancel: Rc<CancelState>,
    /// True while parked in `run:receive()` (does not count as busy).
    pub waiting: Cell<bool>,
    /// Report slots of the tool calls running in this task (innermost
    /// last), filled by `h.api.cancel.report{...}`.
    pub reports: RefCell<Vec<Rc<RefCell<Option<serde_json::Value>>>>>,
}

thread_local! {
    static CURRENT: RefCell<Option<Rc<TaskCtx>>> = const { RefCell::new(None) };
}

/// The task whose Lua code is executing right now.
pub fn current_task() -> Option<Rc<TaskCtx>> {
    CURRENT.with(|c| c.borrow().clone())
}

/// Sets the current task and the VM's time-slice deadline around every poll.
pub struct Scoped<T> {
    pub ctx: Rc<TaskCtx>,
    pub reg: Rc<Registry>,
    pub fut: Pin<Box<dyn Future<Output = T>>>,
}

impl<T> Future for Scoped<T> {
    type Output = T;
    fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<T> {
        let this = self.get_mut();
        let prev = CURRENT.with(|c| c.replace(Some(this.ctx.clone())));
        let prev_dl = this.reg.slice_start.replace(Some(Instant::now()));
        let r = this.fut.as_mut().poll(cx);
        this.reg.slice_start.set(prev_dl);
        CURRENT.with(|c| *c.borrow_mut() = prev);
        r
    }
}

/// Runtime state of a run that has been opened in this process.
pub struct RunRt {
    pub id: String,
    pub meta: RefCell<RunMeta>,
    pub writer: RefCell<EventWriter>,
    pub inbox: RefCell<VecDeque<(String, Option<serde_json::Value>)>>,
    /// A message was received since the run last went idle (`run_finished`).
    pub replied: Cell<bool>,
    pub inbox_notify: Notify,
    pub cancel: Rc<CancelState>,
    pub stop: Cell<bool>,
    pub status: Cell<RunStatus>,
    pub activity: RefCell<String>,
    /// Task id of the loop currently driving this run.
    pub loop_task: Cell<Option<u64>>,
    pub loop_gen: Cell<u64>,
    pub stopped: Notify,
}

pub struct Host {
    pub opts: HostOptions,
    pub front: UnboundedSender<FrontEvent>,
    pub self_tx: UnboundedSender<HostCmd>,
    pub runs_store: RunStore,
    pub schedules: ScheduleStore,
    pub runs: RefCell<HashMap<String, Rc<RunRt>>>,
    pub vm: RefCell<Option<Rc<Vm>>>,
    pub vms: RefCell<Vec<Weak<Vm>>>,
    pub next_gen: Cell<u64>,
    pub tasks: RefCell<BTreeMap<u64, Rc<TaskCtx>>>,
    pub next_task: Cell<u64>,
    pub locks: RefCell<HashMap<String, Rc<tokio::sync::Mutex<()>>>>,
    pub lock_holders: RefCell<HashMap<String, u64>>,
    pub tools_enabled: Cell<bool>,
    pub sched_wake: Notify,
    pub shutting_down: Cell<bool>,
    pub reloading: Cell<bool>,
    /// `h.api.config.reload()` queued a reload that has not run yet.
    pub reload_pending: Cell<bool>,
    /// `<data>/harness.jsonl`: events that belong to no run.
    harness_events: RefCell<Option<EventWriter>>,
    last_idle: Cell<Option<(bool, u64)>>,
    seen: Cell<u64>,
    log: RefCell<Option<std::fs::File>>,
    pub mcp: crate::harness::mcp::Pool,
    /// Shared HTTP client for model providers.
    pub client: reqwest::Client,
    /// Rust-only OAuth credential manager.
    pub auth: crate::auth::AuthManager,
    /// In-flight `mcp-serve` tool calls by JSON-RPC request id.
    pub mcp_calls: RefCell<HashMap<String, Rc<CancelState>>>,
    /// Schedules whose handler the current config does not register.
    pub orphans: RefCell<std::collections::HashSet<String>>,
    /// Attachments waiting for the next submitted message.
    pub attachments: RefCell<Vec<crate::harness::api::attach::Pending>>,
}

impl Host {
    pub fn new(
        opts: HostOptions,
        front: UnboundedSender<FrontEvent>,
        self_tx: UnboundedSender<HostCmd>,
    ) -> anyhow::Result<Rc<Host>> {
        std::fs::create_dir_all(&opts.data_dir)?;
        let runs_store = RunStore::new(&opts.data_dir)?;
        let auth = crate::auth::AuthManager::new(opts.data_dir.clone())?;
        let schedules = ScheduleStore::new(&opts.data_dir)?;
        let log_dir = opts.data_dir.join("logs");
        std::fs::create_dir_all(&log_dir)?;
        let log = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(log_dir.join("harness.log"))
            .ok();
        Ok(Rc::new(Host {
            opts,
            front,
            self_tx,
            runs_store,
            schedules,
            runs: RefCell::new(HashMap::new()),
            vm: RefCell::new(None),
            vms: RefCell::new(vec![]),
            next_gen: Cell::new(1),
            tasks: RefCell::new(BTreeMap::new()),
            next_task: Cell::new(1),
            locks: RefCell::new(HashMap::new()),
            lock_holders: RefCell::new(HashMap::new()),
            tools_enabled: Cell::new(true),
            sched_wake: Notify::new(),
            shutting_down: Cell::new(false),
            attachments: RefCell::new(Vec::new()),
            reloading: Cell::new(false),
            reload_pending: Cell::new(false),
            harness_events: RefCell::new(None),
            last_idle: Cell::new(None),
            seen: Cell::new(0),
            log: RefCell::new(log),
            mcp: Default::default(),
            client: reqwest::Client::builder()
                .connect_timeout(Duration::from_secs(20))
                .build()?,
            auth,
            mcp_calls: RefCell::new(HashMap::new()),
            orphans: RefCell::new(Default::default()),
        }))
    }

    pub fn emit(&self, ev: FrontEvent) {
        let _ = self.front.send(ev);
    }

    pub fn current_vm(&self) -> Option<Rc<Vm>> {
        self.vm.borrow().clone()
    }

    pub fn vm_by_gen(&self, generation: u64) -> Option<Rc<Vm>> {
        if let Some(v) = self.current_vm().filter(|v| v.generation == generation) {
            return Some(v);
        }
        self.vms
            .borrow()
            .iter()
            .filter_map(Weak::upgrade)
            .find(|v| v.generation == generation)
    }

    /// Write to `<data>/logs/harness.log`; info and above also reach the frontend.
    pub fn log(&self, level: Level, generation: u64, msg: &str) {
        if let Some(f) = self.log.borrow_mut().as_mut() {
            let _ = writeln!(
                f,
                "{} [{}] [g{generation}] {}",
                chrono::Local::now().format("%Y-%m-%dT%H:%M:%S%.3f%:z"),
                level.as_str(),
                msg.replace('\n', "\n    ")
            );
        }
        if level != Level::Debug {
            self.emit(FrontEvent::Notify {
                level,
                text: msg.to_string(),
            });
        }
    }

    pub fn lua_error(self: &Rc<Self>, generation: u64, label: &str, e: &mlua::Error) {
        match self.vm_by_gen(generation) {
            Some(vm) => self.report_error(&vm.reg, None, label, &friendly(e), false, Level::Error),
            None => self.log(
                Level::Error,
                generation,
                &format!("{label}: {}", friendly(e)),
            ),
        }
    }

    /// An error inside the harness pipeline: logged, recorded as an `error`
    /// event in `run` (if any), and reported to the `on_error` hook (errors
    /// in `on_error` handlers are only logged).
    pub fn report_error(
        self: &Rc<Self>,
        reg: &Registry,
        run: Option<&RunRt>,
        source: &str,
        message: &str,
        fatal: bool,
        level: Level,
    ) {
        self.log(level, reg.generation, &format!("{source}: {message}"));
        if let Some(r) = run {
            let _ = self.append(
                r,
                EventBody::Error {
                    source: source.to_string(),
                    message: message.to_string(),
                    fatal,
                },
            );
        }
        if source == "hook:on_error" || !crate::harness::api::hook::has(reg, "on_error") {
            return;
        }
        let Some(vm) = self.vm_by_gen(reg.generation) else {
            return;
        };
        let (h, v2) = (self.clone(), vm.clone());
        let (source, message) = (source.to_string(), message.to_string());
        let run_id = run.map(|r| r.id.clone());
        self.spawn_scoped(
            vm.reg.clone(),
            "on_error",
            run_id.clone(),
            None,
            async move {
                let Ok(info) = v2.lua.create_table() else {
                    return;
                };
                let _ = info.set("source", source);
                let _ = info.set("message", message);
                let _ = info.set("fatal", fatal);
                let _ = info.set("run", run_id);
                crate::harness::api::hook::emit_simple(
                    &h,
                    &v2,
                    "on_error",
                    MultiValue::from_vec(vec![mlua::Value::Table(info)]),
                )
                .await;
            },
        );
    }

    /// The default namespace (`global`) is `<data>/state/` itself (spec §5);
    /// other namespaces are subdirectories.
    pub fn state_ns(&self, ns: &str) -> StateStore {
        let root = self.opts.data_dir.join("state");
        if ns == "global" {
            StateStore::new(root)
        } else {
            StateStore::new(root.join(ns))
        }
    }

    /// Append an event that belongs to no run to `<data>/harness.jsonl`
    /// (same line format, `run_id` = `"harness"`).
    pub fn harness_event(&self, body: EventBody) -> anyhow::Result<Event> {
        let mut w = self.harness_events.borrow_mut();
        if w.is_none() {
            *w = Some(EventWriter::open(
                &self.opts.data_dir.join("harness.jsonl"),
                "harness",
            )?);
        }
        w.as_mut().expect("opened").append(body)
    }

    /// Record `body` in `run`'s conversation file, or the harness file.
    pub fn record(&self, run: Option<&RunRt>, body: EventBody) -> anyhow::Result<Event> {
        match run {
            Some(r) => self.append(r, body),
            None => self.harness_event(body),
        }
    }

    fn new_task(&self, label: &str, run: Option<String>, cancel: Rc<CancelState>) -> Rc<TaskCtx> {
        let id = self.next_task.get();
        self.next_task.set(id + 1);
        let t = Rc::new(TaskCtx {
            id,
            label: label.to_string(),
            run,
            cancel,
            waiting: Cell::new(false),
            reports: RefCell::new(Vec::new()),
        });
        self.tasks.borrow_mut().insert(id, t.clone());
        t
    }

    /// Drive `fut` as a tracked task scoped to `reg`'s VM.
    pub fn spawn_scoped<F>(
        self: &Rc<Self>,
        reg: Rc<Registry>,
        label: &str,
        run: Option<String>,
        cancel: Option<Rc<CancelState>>,
        fut: F,
    ) -> Rc<TaskCtx>
    where
        F: Future<Output = ()> + 'static,
    {
        let ctx = self.new_task(label, run, cancel.unwrap_or_else(CancelState::new));
        let id = ctx.id;
        let weak = Rc::downgrade(self);
        let wrapped = async move {
            fut.await;
            if let Some(h) = weak.upgrade() {
                h.tasks.borrow_mut().remove(&id);
            }
        };
        tokio::task::spawn_local(Scoped {
            ctx: ctx.clone(),
            reg,
            fut: Box::pin(wrapped),
        });
        ctx
    }

    /// Call a Lua function in a new tracked task; errors are logged.
    pub fn spawn_call(
        self: &Rc<Self>,
        vm: &Rc<Vm>,
        label: &str,
        run: Option<String>,
        f: Function,
        args: MultiValue,
    ) -> Rc<TaskCtx> {
        let weak = Rc::downgrade(self);
        let generation = vm.generation;
        let lbl = label.to_string();
        let keep = vm.clone();
        self.spawn_scoped(vm.reg.clone(), label, run, None, async move {
            let _keep = keep;
            if let Err(e) = f.call_async::<()>(args).await {
                if let Some(h) = weak.upgrade() {
                    h.lua_error(generation, &lbl, &e);
                }
            }
        })
    }

    /// Run a closure to completion inside a task scope (used for config loads).
    pub async fn run_scoped<T: 'static>(
        self: &Rc<Self>,
        reg: Rc<Registry>,
        label: &str,
        fut: impl Future<Output = T> + 'static,
    ) -> T {
        let ctx = self.new_task(label, None, CancelState::new());
        let id = ctx.id;
        let out = Scoped {
            ctx,
            reg,
            fut: Box::pin(fut),
        }
        .await;
        self.tasks.borrow_mut().remove(&id);
        out
    }

    // ----- runs -----------------------------------------------------------

    fn rt_from(&self, meta: RunMeta, writer: EventWriter) -> Rc<RunRt> {
        Rc::new(RunRt {
            id: meta.id.clone(),
            meta: RefCell::new(meta),
            writer: RefCell::new(writer),
            inbox: RefCell::new(VecDeque::new()),
            replied: Cell::new(false),
            inbox_notify: Notify::new(),
            cancel: CancelState::new(),
            stop: Cell::new(false),
            status: Cell::new(RunStatus::Stopped),
            activity: RefCell::new(String::new()),
            loop_task: Cell::new(None),
            loop_gen: Cell::new(0),
            stopped: Notify::new(),
        })
    }

    pub fn create_run(
        &self,
        name: &str,
        fields: serde_json::Map<String, serde_json::Value>,
        config_hash: Option<String>,
        parent: Option<String>,
    ) -> anyhow::Result<Rc<RunRt>> {
        let (meta, w) = self.runs_store.create(name, fields, config_hash, parent)?;
        let rt = self.rt_from(meta, w);
        self.runs.borrow_mut().insert(rt.id.clone(), rt.clone());
        Ok(rt)
    }

    /// Open (or return the already open) run by id, prefix, name or "last".
    pub fn open_run(&self, query: &str) -> anyhow::Result<Rc<RunRt>> {
        if let Some(r) = self.runs.borrow().get(query) {
            return Ok(r.clone());
        }
        let id = self.runs_store.find(query)?;
        if let Some(r) = self.runs.borrow().get(&id) {
            return Ok(r.clone());
        }
        let meta = self.runs_store.meta(&id)?;
        let w = EventWriter::open(&self.runs_store.conversation(&id)?, &id)?;
        let rt = self.rt_from(meta, w);
        self.runs.borrow_mut().insert(id, rt.clone());
        Ok(rt)
    }

    pub fn append(&self, run: &RunRt, body: EventBody) -> anyhow::Result<Event> {
        let ev = run.writer.borrow_mut().append(body)?;
        {
            let mut m = run.meta.borrow_mut();
            m.updated = ev.ts;
            let _ = self.runs_store.save_meta(&m);
        }
        self.emit(FrontEvent::Event {
            run: run.id.clone(),
            event: ev.clone(),
        });
        Ok(ev)
    }

    pub fn set_status(&self, run: &RunRt, status: RunStatus, activity: &str) {
        run.status.set(status);
        *run.activity.borrow_mut() = activity.to_string();
        self.emit(FrontEvent::RunStatus {
            run: run.id.clone(),
            name: run.meta.borrow().name.clone(),
            status,
            activity: activity.to_string(),
        });
    }

    // ----- config loading & reload -----------------------------------------

    /// Build a VM and run `source` in it.
    async fn build_vm(self: &Rc<Self>, source: &ConfigSource) -> Result<Rc<Vm>, String> {
        let generation = self.next_gen.get();
        self.next_gen.set(generation + 1);
        let (name, code) = source.load()?;
        let vm = Rc::new(
            Vm::new(self, generation, &source.label())
                .map_err(|e| format!("cannot create Lua VM: {e}"))?,
        );
        *vm.reg.config_hash.borrow_mut() = Some(format!(
            "{:016x}",
            crate::harness::api::run::fnv64(code.as_bytes())
        ));
        self.vms.borrow_mut().retain(|w| w.strong_count() > 0);
        self.vms.borrow_mut().push(Rc::downgrade(&vm));
        let v2 = vm.clone();
        let host = self.clone();
        let res = self
            .run_scoped(vm.reg.clone(), "config", async move {
                v2.exec(&name, &code).await?;
                // The whole config has run: "ready" handlers see its final state.
                crate::harness::api::hook::emit_simple(&host, &v2, "ready", MultiValue::new())
                    .await;
                Ok(())
            })
            .await;
        match res {
            Ok(()) => Ok(vm),
            Err(e) => {
                crate::harness::api::abandon_vm(self, &vm);
                Err(e)
            }
        }
    }

    async fn startup(self: &Rc<Self>) -> bool {
        match crate::harness::store::migrate_v011(&self.opts.data_dir) {
            Ok(notes) => {
                for n in notes {
                    self.log(Level::Info, 0, &n);
                }
            }
            Err(e) => self.log(Level::Warn, 0, &format!("data migration failed: {e:#}")),
        }
        match crate::harness::store::import_legacy_sessions(&self.opts.data_dir, &self.runs_store) {
            Ok(0) => {}
            Ok(n) => self.log(
                Level::Info,
                0,
                &format!("imported {n} v0.4 session(s) into runs/ (originals kept in sessions/)"),
            ),
            Err(e) => self.log(Level::Warn, 0, &format!("session import failed: {e:#}")),
        }
        let source = self.opts.config.clone();
        let vm = match self.build_vm(&source).await {
            Ok(vm) => vm,
            Err(e) => {
                self.log(Level::Error, 0, &format!("config {}: {e}", source.label()));
                if !self.opts.fallback || matches!(source, ConfigSource::Defaults) {
                    return false;
                }
                self.log(
                    Level::Warn,
                    0,
                    "falling back to the built-in default config",
                );
                match self.build_vm(&ConfigSource::Defaults).await {
                    Ok(vm) => vm,
                    Err(e) => {
                        self.log(Level::Error, 0, &format!("built-in defaults: {e}"));
                        return false;
                    }
                }
            }
        };
        self.activate(vm, None);
        true
    }

    /// Make `vm` current and publish its UI state.
    fn activate(self: &Rc<Self>, vm: Rc<Vm>, old: Option<Rc<Vm>>) {
        vm.reg.live.set(true);
        *self.vm.borrow_mut() = Some(vm.clone());
        self.orphans.borrow_mut().clear();
        crate::harness::api::on_activate(self, &vm, old.as_ref());
        self.emit(FrontEvent::Ready {
            config: vm.reg.source.clone(),
            generation: vm.generation,
        });
        if self.opts.mode == Mode::Tui {
            let settings = vm.reg.config.borrow().ui.clone();
            for op in crate::harness::api::ui::snapshot(&vm.reg, settings) {
                self.emit(FrontEvent::Ui(op));
            }
            let pending = std::mem::take(&mut vm.reg.ui.borrow_mut().pending);
            for op in pending
                .into_iter()
                .filter(|o| !crate::harness::api::ui::is_state_op(o))
            {
                if let UiOp::Show { runs, .. } = &op {
                    for id in runs {
                        if let Some(h) = crate::harness::api::ui::history_op(self, id) {
                            self.emit(FrontEvent::Ui(h));
                        }
                    }
                }
                self.emit(FrontEvent::Ui(op));
            }
            crate::harness::api::pane::activate(self, &vm);
        }
        self.sched_wake.notify_one();
    }

    pub async fn reload(self: &Rc<Self>) {
        self.reload_pending.set(false);
        if self.opts.mode == Mode::Check {
            return;
        }
        self.reloading.set(true);
        let res = self.build_vm(&self.opts.config.clone()).await;
        self.reloading.set(false);
        match res {
            Ok(vm) => {
                let old = self.current_vm();
                let previous = old.as_ref().map(|v| v.generation);
                let diff = old
                    .as_ref()
                    .map(|o| crate::harness::api::tool::registry_diff(&o.reg, &vm.reg))
                    .unwrap_or_default();
                if !diff.is_empty() {
                    self.log(
                        Level::Info,
                        vm.generation,
                        &format!("tools after reload: {}", diff.summary()),
                    );
                }
                *vm.reg.reload_diff.borrow_mut() = Some(diff.to_json());
                self.activate(vm.clone(), old);
                // Tell the new config it replaced a running one.
                let (h, v2) = (self.clone(), vm.clone());
                self.spawn_scoped(vm.reg.clone(), "reload", None, None, async move {
                    let Ok(info) = v2.lua.create_table() else {
                        return;
                    };
                    let _ = info.set("generation", v2.generation);
                    let _ = info.set("previous", previous);
                    if let Ok(t) = crate::harness::vm::to_lua(&v2.lua, &diff.to_json()) {
                        let _ = info.set("tools", t);
                    }
                    crate::harness::api::hook::emit_simple(
                        &h,
                        &v2,
                        "reload",
                        MultiValue::from_vec(vec![mlua::Value::Table(info)]),
                    )
                    .await;
                });
            }
            Err(e) => self.log(
                Level::Error,
                0,
                &format!("reload failed, keeping the running config: {e}"),
            ),
        }
    }

    // ----- main loop -------------------------------------------------------

    pub fn is_idle(&self) -> bool {
        let busy_tasks = self.tasks.borrow().values().any(|t| !t.waiting.get());
        let queued = self
            .runs
            .borrow()
            .values()
            .any(|r| r.loop_task.get().is_some() && !r.inbox.borrow().is_empty());
        if self.reload_pending.get() {
            return false;
        }
        let due = self.schedules.list().iter().any(|s| {
            s.due <= crate::harness::events::now_ms() && !self.orphans.borrow().contains(&s.id)
        });
        !busy_tasks && !queued && !due
    }

    fn check_idle(&self) {
        let idle = self.is_idle();
        let seen = self.seen.get();
        if self.last_idle.get() != Some((idle, seen)) {
            self.last_idle.set(Some((idle, seen)));
            self.emit(FrontEvent::Idle { idle, seen });
        }
    }

    async fn main_loop(self: Rc<Self>, mut rx: UnboundedReceiver<HostCmd>) {
        if !self.startup().await {
            self.emit(FrontEvent::Exit);
            return;
        }
        let _watcher = if self.opts.watch {
            crate::harness::watch::start(&self.opts, self.self_tx.clone())
        } else {
            None
        };
        crate::harness::api::schedule::start_scheduler(&self);
        let mut tick = tokio::time::interval(Duration::from_millis(40));
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        loop {
            tokio::select! {
                cmd = rx.recv() => {
                    match cmd {
                        None | Some(HostCmd::Shutdown) => break,
                        Some(HostCmd::Reload) => self.reload().await,
                        Some(c) => crate::harness::api::handle_cmd(&self, c),
                    }
                    self.seen.set(self.seen.get() + 1);
                    self.check_idle();
                }
                _ = tick.tick() => self.check_idle(),
            }
        }
        self.shutdown().await;
        self.emit(FrontEvent::Exit);
    }

    async fn shutdown(self: &Rc<Self>) {
        self.shutting_down.set(true);
        if let Some(vm) = self.current_vm() {
            crate::harness::api::hook::emit_simple(self, &vm, "shutdown", MultiValue::new()).await;
        }
        let runs: Vec<Rc<RunRt>> = self.runs.borrow().values().cloned().collect();
        for r in &runs {
            r.stop.set(true);
            r.cancel.cancel();
            r.inbox_notify.notify_waiters();
        }
        let deadline = Instant::now() + Duration::from_secs(3);
        while !self.tasks.borrow().is_empty() && Instant::now() < deadline {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        let left: Vec<String> = self
            .tasks
            .borrow()
            .values()
            .map(|t| t.label.clone())
            .collect();
        if !left.is_empty() {
            self.log(
                Level::Debug,
                0,
                &format!("shutdown: abandoning tasks {left:?}"),
            );
        }
        self.mcp.close_all().await;
    }

    pub fn ui_op(&self, reg: &Registry, op: UiOp) {
        if self.opts.mode != Mode::Tui {
            return;
        }
        if reg.live.get()
            && self
                .current_vm()
                .is_some_and(|v| v.generation == reg.generation)
        {
            self.emit(FrontEvent::Ui(op));
        } else {
            reg.ui.borrow_mut().pending.push(op);
        }
    }
}
