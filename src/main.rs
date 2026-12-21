//! Clanker: a Lua-extensible, bring-your-own-key agent harness with a
//! terminal UI.
//!
//! The core has no agent loop and no system prompt: the config (a Luau
//! program) is the agent, written against `h.api` (see docs/API.md).
//! Safety guarantees: no `unsafe` (enforced below), and neither the core nor
//! `h.api` has a code-execution, shell or file-write primitive, so no tool
//! (built-in or config-defined) can have one either.
#![forbid(unsafe_code)]

mod auth;
mod bench;
mod config;
mod glyphs;
#[cfg(test)]
mod golden;
mod harness;
mod headless;
mod input;
mod keymap;
mod keys;
mod layout;
mod mcp_serve;
mod provider;
mod sse;
#[cfg(test)]
mod testutil;
mod theme;
mod tools;
mod transcript;
mod tui;
mod tui_app;
mod view;
mod vim;
mod wrap;

use anyhow::{Context, Result, bail};
use clap::Parser;
use crossterm::event::EventStream;
use futures_util::StreamExt;
use harness::front::{FrontEvent, HostCmd};
use harness::host::{ConfigSource, HostOptions, Mode};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

#[derive(Parser, Debug)]
#[command(
    name = "clanker",
    version,
    about = "A Lua-extensible, bring-your-own-key agent harness. No code execution."
)]
struct Cli {
    #[command(subcommand)]
    cmd: Option<Cmd>,
    /// Config file (default: ~/.config/clanker/init.lua, else the built-in defaults)
    #[arg(short, long, value_name = "FILE", global = true)]
    config: Option<PathBuf>,
    /// Data directory for runs, state and schedules (default: ~/.local/share/clanker)
    #[arg(long, value_name = "DIR", global = true)]
    data_dir: Option<PathBuf>,
    /// Write the default init.lua to the config path and exit
    #[arg(long)]
    init: bool,
    /// Print the built-in init.lua (or, with =module, the clanker.defaults module) and exit
    #[arg(long, value_name = "WHAT", num_args = 0..=1, default_missing_value = "init")]
    print_defaults: Option<String>,
    /// Print the Lua API reference (Markdown, as in docs/API.md) and exit
    #[arg(long)]
    api_docs: bool,
    /// Print the Luau type definitions for the API (as in docs/clanker.d.luau, for luau-lsp) and exit
    #[arg(long)]
    api_types: bool,
    /// Load the config with a throwaway data dir, report errors, and exit (non-zero on errors)
    #[arg(long)]
    check_config: bool,
    /// List saved runs (conversations) and exit
    #[arg(long, alias = "list-sessions")]
    list_runs: bool,
    /// Passed to the config: provider to start with
    #[arg(short, long)]
    provider: Option<String>,
    /// Passed to the config: model to start with
    #[arg(short, long)]
    model: Option<String>,
    /// Passed to the config: run to open (id, id prefix, name, or "last")
    #[arg(short, long, value_name = "RUN")]
    resume: Option<String>,
    /// Passed to the config: start with tools disabled
    #[arg(long)]
    no_tools: bool,
    /// Don't capture the mouse (keeps native terminal text selection)
    #[arg(long)]
    no_mouse: bool,
    /// Run without the TUI: stdin lines are input, streamed text goes to stdout
    #[arg(long)]
    headless: bool,
    /// Headless: send this input (repeatable); implies --headless
    #[arg(short = 'x', long = "exec", value_name = "TEXT")]
    exec: Vec<String>,
    /// Headless: print every harness event as a JSON line
    #[arg(long)]
    json: bool,
    /// Headless: stay alive this many seconds after going idle (lets schedules fire)
    #[arg(long, value_name = "SECS")]
    linger: Option<f64>,
}

#[derive(clap::Subcommand, Debug)]
enum Cmd {
    /// Serve the config's tool registry to an external MCP client over stdio
    McpServe,
    /// Print a run's conversation file as a transcript (no re-execution)
    Replay {
        /// Run id, id prefix, name, or "last"
        run: String,
        /// Print the raw JSONL events instead
        #[arg(long)]
        raw: bool,
        /// Print the event sequence as normalized JSONL (one event per line)
        #[arg(long, conflicts_with = "raw")]
        events: bool,
    },
    /// Manage subscription OAuth logins (tokens stay strictly in Rust under <data-dir>/auth/)
    Auth {
        #[command(subcommand)]
        cmd: AuthCmd,
    },
}

#[derive(clap::Subcommand, Debug)]
enum AuthCmd {
    /// Sign in with a subscription OAuth provider (chatgpt, or grok --unofficial)
    Login {
        /// Provider name: chatgpt (official) or grok (unofficial, requires --unofficial)
        provider: String,
        /// Loopback callback port for chatgpt (0 picks a free port; set e.g. 1455 for SSH forwarding)
        #[arg(long, default_value_t = 0)]
        port: u16,
        /// Required opt-in flag for unofficial / experimental OAuth providers (grok)
        #[arg(long)]
        unofficial: bool,
    },
    /// Show OAuth sign-in status (never prints tokens)
    Status {
        /// Optional provider name (chatgpt or grok)
        provider: Option<String>,
    },
    /// Revoke and delete local OAuth credentials for a provider (chatgpt, grok, or all)
    Logout {
        /// Provider name (chatgpt, grok) or "all"
        target: String,
    },
}

fn data_dir(cli: &Cli) -> Result<PathBuf> {
    let d = cli
        .data_dir
        .clone()
        .or_else(config::default_data_dir)
        .context("cannot determine a data directory; pass --data-dir")?;
    if cli.data_dir.is_none() {
        if let Some(old) = config::legacy_data_dir() {
            let mut notes = vec![];
            config::migrate_data_dir(&d, &old, &mut notes);
            for n in notes {
                eprintln!("{n}");
            }
        }
    }
    Ok(d)
}

fn harness_options(cli: &Cli, mode: Mode, data_dir: PathBuf) -> HostOptions {
    let (config, config_dir) = match &cli.config {
        Some(p) => {
            let dir = p
                .parent()
                .map(|d| d.to_path_buf())
                .unwrap_or_else(|| ".".into());
            (
                ConfigSource::File(p.clone()),
                if dir.as_os_str().is_empty() {
                    ".".into()
                } else {
                    dir
                },
            )
        }
        None => match config::default_config_dir() {
            Some(d) if d.join("init.lua").exists() => (ConfigSource::File(d.join("init.lua")), d),
            Some(d) => (ConfigSource::Defaults, d),
            None => (ConfigSource::Defaults, data_dir.clone()),
        },
    };
    HostOptions {
        config,
        config_dir,
        data_dir,
        mode,
        watch: mode == Mode::Tui,
        fallback: mode == Mode::Tui,
        env: Arc::new(|k: &str| std::env::var(k).ok()),
        cli: serde_json::json!({
            "provider": cli.provider, "model": cli.model, "resume": cli.resume,
            "no_tools": cli.no_tools, "exec": !cli.exec.is_empty(),
        }),
    }
}

fn init_config(cli: &Cli) -> Result<String> {
    let path = match &cli.config {
        Some(p) => p.clone(),
        None => config::default_config_dir()
            .context("cannot determine the config directory; pass --config")?
            .join("init.lua"),
    };
    if path.exists() {
        bail!("{} already exists (not overwritten)", path.display());
    }
    if let Some(d) = path.parent() {
        std::fs::create_dir_all(d)?;
    }
    std::fs::write(&path, harness::vm::DEFAULT_INIT)?;
    Ok(format!("wrote {}", path.display()))
}

async fn check_config(cli: &Cli) -> i32 {
    let tmp = std::env::temp_dir().join(format!("clanker-check-{}", std::process::id()));
    let mut opts = harness_options(cli, Mode::Check, tmp.clone());
    opts.fallback = false;
    let source = match &opts.config {
        ConfigSource::File(p) => p.display().to_string(),
        _ => "built-in defaults".into(),
    };
    let mut h = harness::host::spawn(opts);
    let mut code = 0;
    while let Some(ev) = h.rx.recv().await {
        match ev {
            FrontEvent::Notify { level, text } => {
                if level >= harness::front::Level::Warn {
                    eprintln!("{}: {text}", level.as_str());
                }
                if level >= harness::front::Level::Error {
                    code = 2;
                }
            }
            FrontEvent::Ready { .. } => {
                let _ = h.tx.send(HostCmd::Shutdown);
            }
            FrontEvent::Exit => break,
            _ => {}
        }
    }
    let _ = h.thread.join();
    let _ = std::fs::remove_dir_all(&tmp);
    if code == 0 {
        println!("config OK: {source}");
    } else {
        eprintln!("config errors: {source}");
    }
    code
}

fn list_runs(data: &std::path::Path) -> Result<()> {
    let store = harness::store::RunStore::new(data)?;
    let _ = harness::store::import_legacy_sessions(data, &store);
    for m in store.list() {
        let when = chrono::DateTime::from_timestamp_millis(m.updated)
            .map(|d| {
                d.with_timezone(&chrono::Local)
                    .format("%Y-%m-%d %H:%M")
                    .to_string()
            })
            .unwrap_or_default();
        println!("{}  {when}  {}", m.id, m.name);
    }
    Ok(())
}

async fn run_tui(cli: &Cli, opts: HostOptions) -> Result<()> {
    let mut h = harness::host::spawn(opts);
    tui::install_panic_hook();
    let mut terminal = tui::init(!cli.no_mouse)?;
    let mut app = tui_app::App::new(h.tx.clone());
    let mut events = EventStream::new();
    let mut tick = tokio::time::interval(Duration::from_millis(80));
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let mut dirty = true;
    let mut shutdown_sent = false;
    let mut flash_was = false;
    let res: Result<()> = loop {
        if dirty {
            if let Err(e) = terminal.draw(|f| view::draw(f, &mut app)) {
                break Err(e.into());
            }
            tui::cursor_shape(app.cursor_block());
            for s in app.osc_out.drain(..) {
                tui::write_raw(&s);
            }
            dirty = false;
        }
        if app.quit && !shutdown_sent {
            let _ = h.tx.send(HostCmd::Shutdown);
            shutdown_sent = true;
        }
        tokio::select! {
            ev = h.rx.recv() => {
                let mut exit = false;
                let mut next = ev;
                loop {
                    match next {
                        None | Some(FrontEvent::Exit) => { exit = true; break; }
                        Some(e) => app.on_front(e),
                    }
                    next = match h.rx.try_recv() { Ok(e) => Some(e), Err(_) => break };
                }
                if exit { break Ok(()); }
                dirty = true;
            }
            ev = events.next(), if !shutdown_sent => match ev {
                Some(Ok(ev)) => { app.on_term(ev); dirty = true; }
                Some(Err(e)) => break Err(e.into()),
                None => { app.quit = true; }
            },
            _ = tick.tick() => {
                if app.on_tick() {
                    dirty = true;
                }
                let flash = app.flash_active();
                if app.busy() || flash != flash_was {
                    app.spinner = app.spinner.wrapping_add(1);
                    dirty = true;
                }
                flash_was = flash;
            }
        }
    };
    tui::restore()?;
    let _ = h.thread.join();
    if let Some(p) = app.focused() {
        println!(
            "Conversation: {}  (resume with: clanker --resume {})",
            p.name, p.run
        );
    }
    res
}

#[tokio::main]
async fn main() -> Result<()> {
    let cli = Cli::parse();
    if cli.api_docs {
        print!("{}", harness::apidoc::markdown());
        return Ok(());
    }
    if cli.api_types {
        print!("{}", harness::apitypes::definitions());
        return Ok(());
    }
    if let Some(what) = &cli.print_defaults {
        match what.as_str() {
            "init" => print!("{}", harness::vm::DEFAULT_INIT),
            "module" => print!("{}", harness::vm::BUILTIN_MODULES[0].1),
            other => bail!("--print-defaults: expected 'init' or 'module', got '{other}'"),
        }
        return Ok(());
    }
    if cli.init {
        match init_config(&cli) {
            Ok(msg) => {
                println!("{msg}");
                return Ok(());
            }
            Err(e) => {
                eprintln!("clanker --init: {e:#}");
                std::process::exit(1);
            }
        }
    }
    if cli.check_config {
        std::process::exit(check_config(&cli).await);
    }
    let data = data_dir(&cli)?;
    if cli.list_runs {
        return list_runs(&data);
    }
    match &cli.cmd {
        Some(Cmd::McpServe) => {
            let code = mcp_serve::run(harness::host::spawn(harness_options(
                &cli,
                Mode::McpServe,
                data,
            )))
            .await;
            std::process::exit(code);
        }
        Some(Cmd::Replay { run, raw, events }) => {
            std::process::exit(harness::replay::print(&data, run, *raw, *events));
        }
        Some(Cmd::Auth { cmd }) => {
            let res = match cmd {
                AuthCmd::Login {
                    provider,
                    port,
                    unofficial,
                } => auth::run_cli_login(&data, provider, *port, *unofficial).await,
                AuthCmd::Status { provider } => auth::run_cli_status(&data, provider.as_deref()),
                AuthCmd::Logout { target } => auth::run_cli_logout(&data, target).await,
            };
            if let Err(e) = res {
                eprintln!("clanker auth: {}", auth::redact_secrets(&format!("{e:#}")));
                std::process::exit(1);
            }
            return Ok(());
        }
        None => {}
    }
    if cli.headless || !cli.exec.is_empty() {
        let handle = harness::host::spawn(harness_options(&cli, Mode::Headless, data));
        let code = headless::run(
            handle,
            headless::HeadlessOpts {
                json: cli.json,
                prompts: cli.exec.clone(),
                read_stdin: cli.exec.is_empty(),
                linger: cli.linger.map(Duration::from_secs_f64),
                quiet: false,
            },
        )
        .await;
        std::process::exit(code);
    }
    let opts = harness_options(&cli, Mode::Tui, data);
    run_tui(&cli, opts).await
}
