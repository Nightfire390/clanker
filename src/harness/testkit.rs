//! Headless harness driver for tests: inline config, temp dirs, scripted
//! input, collect every frontend event until idle.

use crate::harness::events::{Event, read_events};
use crate::harness::front::{FrontEvent, HostCmd, Level};
use crate::harness::host::{ConfigSource, HostOptions, Mode, spawn};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

pub fn temp_dir(tag: &str) -> PathBuf {
    use std::sync::atomic::{AtomicU32, Ordering};
    static N: AtomicU32 = AtomicU32::new(0);
    let d = std::env::temp_dir().join(format!(
        "clanker-test-{tag}-{}-{}-{}",
        std::process::id(),
        N.fetch_add(1, Ordering::Relaxed),
        chrono::Utc::now().timestamp_micros()
    ));
    std::fs::create_dir_all(&d).unwrap();
    d
}

pub struct Outcome {
    pub events: Vec<FrontEvent>,
    pub dir: PathBuf,
}

impl Outcome {
    /// UI ops the harness sent (TUI mode).
    pub fn ui_ops(&self) -> Vec<crate::harness::front::UiOp> {
        self.events
            .iter()
            .filter_map(|e| match e {
                FrontEvent::Ui(op) => Some(op.clone()),
                _ => None,
            })
            .collect()
    }
    pub fn data(&self) -> PathBuf {
        self.dir.join("data")
    }
    pub fn errors(&self) -> Vec<String> {
        self.notices(Level::Error)
    }
    pub fn notices(&self, level: Level) -> Vec<String> {
        self.events
            .iter()
            .filter_map(|e| match e {
                FrontEvent::Notify { level: l, text } if *l == level => Some(text.clone()),
                _ => None,
            })
            .collect()
    }
    pub fn infos(&self) -> Vec<String> {
        self.notices(Level::Info)
    }
    pub fn assert_ok(&self) {
        let e = self.errors();
        assert!(e.is_empty(), "harness errors: {e:#?}");
    }
    /// Parse a JSON file under the data dir.
    pub fn json(&self, rel: &str) -> serde_json::Value {
        let p = self.data().join(rel);
        serde_json::from_str(
            &std::fs::read_to_string(&p).unwrap_or_else(|e| panic!("{}: {e}", p.display())),
        )
        .unwrap()
    }

    /// The run's events without `model.delta` (their number depends on
    /// stream timing); [`Self::run_events_all`] has everything.
    pub fn run_events(&self, run: &str) -> Vec<Event> {
        self.run_events_all(run)
            .into_iter()
            .filter(|e| e.body.type_name() != "model.delta")
            .collect()
    }
    pub fn run_events_all(&self, run: &str) -> Vec<Event> {
        read_events(
            &self
                .data()
                .join("runs")
                .join(run)
                .join("conversation.jsonl"),
        )
        .unwrap()
    }
    pub fn run_ids(&self) -> Vec<String> {
        let mut v: Vec<String> = std::fs::read_dir(self.data().join("runs"))
            .into_iter()
            .flatten()
            .flatten()
            .map(|e| e.file_name().to_string_lossy().to_string())
            .collect();
        v.sort();
        v
    }
}

pub struct Script {
    pub inputs: Vec<String>,
    pub mode: Mode,
    pub timeout: Duration,
    /// Extra time to stay alive after going idle.
    pub linger: Duration,
    pub env: Vec<(String, String)>,
    pub files: Vec<(String, String)>,
    pub cli: serde_json::Value,
}

impl Default for Script {
    fn default() -> Self {
        Self {
            inputs: vec![],
            mode: Mode::Headless,
            timeout: Duration::from_secs(20),
            linger: Duration::ZERO,
            env: vec![],
            files: vec![],
            cli: serde_json::json!({}),
        }
    }
}

pub fn opts(dir: &Path, code: &str, s: &Script) -> HostOptions {
    let env = s.env.clone();
    for (name, content) in &s.files {
        let p = dir.join("config").join(name);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, content).unwrap();
    }
    std::fs::create_dir_all(dir.join("config")).unwrap();
    HostOptions {
        config: ConfigSource::Inline {
            name: "init.lua".into(),
            code: code.into(),
        },
        config_dir: dir.join("config"),
        data_dir: dir.join("data"),
        mode: s.mode,
        watch: false,
        fallback: false,
        env: Arc::new(move |k: &str| env.iter().find(|(n, _)| n == k).map(|(_, v)| v.clone())),
        cli: s.cli.clone(),
    }
}

/// Run `code` as the config in `dir`, feed inputs, wait until idle, shut down.
pub fn run_in(dir: &Path, code: &str, s: Script) -> Outcome {
    let o = opts(dir, code, &s);
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let events = rt.block_on(async move {
        let mut h = spawn(o);
        let mut events = Vec::new();
        let mut sent = 0u64;
        let mut inputs = s.inputs.clone();
        inputs.reverse();
        let mut ready = false;
        let mut commands: Vec<crate::harness::front::UiCommand> = vec![];
        let mut shutdown = false;
        let mut idle_at: Option<Instant> = None;
        let deadline = Instant::now() + s.timeout;
        loop {
            let ev = tokio::time::timeout(Duration::from_millis(50), h.rx.recv()).await;
            match ev {
                Ok(Some(ev)) => {
                    let mut stop = false;
                    match &ev {
                        FrontEvent::Ready { .. } => ready = true,
                        FrontEvent::Ui(crate::harness::front::UiOp::Commands { items }) => {
                            commands = items.clone()
                        }
                        FrontEvent::Exit => stop = true,
                        FrontEvent::Idle { idle, seen } => {
                            if *idle && *seen >= sent {
                                idle_at.get_or_insert_with(Instant::now);
                            } else {
                                idle_at = None;
                            }
                        }
                        _ => {}
                    }
                    events.push(ev);
                    if stop {
                        break;
                    }
                }
                Ok(None) => break,
                Err(_) => {}
            }
            if ready && idle_at.is_some() {
                if let Some(i) = inputs.pop() {
                    // In TUI mode "/name arg" invokes a config command, like the TUI does.
                    let cmd = (s.mode == Mode::Tui)
                        .then(|| i.strip_prefix('/'))
                        .flatten()
                        .and_then(|rest| {
                            let (name, arg) = rest.split_once(' ').unwrap_or((rest, ""));
                            commands
                                .iter()
                                .find(|c| c.name == name)
                                .map(|c| (c.generation, c.callback, arg.to_string()))
                        });
                    // "\u{0}pane:<cmd>" sends a pane command: key:<id>:<key>,
                    // size:<id>:<w>:<h>:<focused>, close:<id>.
                    if let Some(rest) = i.strip_prefix("\u{0}pane:") {
                        let p: Vec<&str> = rest.splitn(5, ':').collect();
                        let c = match p[..] {
                            ["key", id, key] => HostCmd::PaneKey {
                                id: id.into(),
                                key: key.into(),
                            },
                            ["size", id, w, h, f] => HostCmd::PaneSize {
                                id: id.into(),
                                width: w.parse().unwrap(),
                                height: h.parse().unwrap(),
                                focused: f == "1",
                            },
                            ["close", id] => HostCmd::PaneClosed { id: id.into() },
                            _ => panic!("bad pane input {rest}"),
                        };
                        let _ = h.tx.send(c);
                        sent += 1;
                        idle_at = None;
                        continue;
                    }
                    // "\u{0}attach:<content>" simulates a large TUI paste.
                    if let Some(content) = i.strip_prefix("\u{0}attach:") {
                        let _ = h.tx.send(HostCmd::Attach {
                            kind: "paste".into(),
                            name: "Pasted text".into(),
                            content: content.to_string(),
                        });
                        sent += 1;
                        idle_at = None;
                        continue;
                    }
                    let _ = match cmd {
                        Some((generation, callback, arg)) => h.tx.send(HostCmd::Invoke {
                            generation,
                            callback,
                            arg: serde_json::Value::String(arg),
                        }),
                        None => h.tx.send(HostCmd::Input {
                            text: i,
                            pane: None,
                        }),
                    };
                    sent += 1;
                    idle_at = None;
                    continue;
                }
            }
            let idle_done = idle_at.is_some_and(|t| t.elapsed() >= s.linger);
            if !shutdown && ((ready && inputs.is_empty() && idle_done) || Instant::now() > deadline)
            {
                if Instant::now() > deadline {
                    events.push(FrontEvent::Notify {
                        level: Level::Error,
                        text: "testkit: timed out".into(),
                    });
                }
                let _ = h.tx.send(HostCmd::Shutdown);
                shutdown = true;
            }
        }
        let _ = h.thread.join();
        events
    });
    Outcome {
        events,
        dir: dir.to_path_buf(),
    }
}

pub fn run(code: &str, s: Script) -> Outcome {
    let dir = temp_dir("run");
    run_in(&dir, code, s)
}

pub fn run_ok(code: &str) -> Outcome {
    let o = run(code, Script::default());
    o.assert_ok();
    o
}

/// Path of the reference stdio MCP server binary built alongside the tests.
pub fn ref_mcp() -> String {
    bin_path("clanker-ref-mcp")
}

/// Path of a package binary built with `cargo build --bins`.
pub fn bin_path(name: &str) -> String {
    let exe = std::env::current_exe().unwrap();
    let filename = format!("{name}{}", std::env::consts::EXE_SUFFIX);
    // The test executable can live under `deps` or deeper under `build`.
    // Packaged binaries still sit at the top of the profile directory.
    for dir in exe.ancestors().skip(2) {
        let candidate = dir.join(&filename);
        if candidate.is_file() {
            return candidate.display().to_string();
        }
    }
    panic!(
        "build the binaries first: cargo build --bins (could not find {filename} above {})",
        exe.display()
    );
}
