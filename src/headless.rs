//! Headless frontend: stdin lines (and `--exec` prompts) become input for the
//! config's `input` hook; streamed text goes to stdout, everything else to
//! stderr. With `--json`, every frontend event is printed as one JSON line.
//! Exits when input is exhausted and the harness is idle.

use crate::harness::events::EventBody;
use crate::harness::front::{FrontEvent, HostCmd, Level};
use crate::harness::host::HostHandle;
use std::io::{BufRead, Write};
use std::time::Duration;

pub struct HeadlessOpts {
    pub json: bool,
    pub prompts: Vec<String>,
    pub read_stdin: bool,
    /// Keep running this long after going idle (to let schedules fire).
    pub linger: Option<Duration>,
    pub quiet: bool,
}

/// Returns the process exit code.
pub async fn run(mut h: HostHandle, opts: HeadlessOpts) -> i32 {
    let (line_tx, mut line_rx) = tokio::sync::mpsc::unbounded_channel::<Option<String>>();
    if opts.read_stdin {
        std::thread::spawn(move || {
            let stdin = std::io::stdin();
            for line in stdin.lock().lines() {
                match line {
                    Ok(l) => {
                        if line_tx.send(Some(l)).is_err() {
                            return;
                        }
                    }
                    Err(_) => break,
                }
            }
            let _ = line_tx.send(None);
        });
    } else {
        let _ = line_tx.send(None);
    }
    let mut ready = false;
    let mut stdin_done = false;
    let mut sent: u64 = 0;
    let mut pending: Vec<String> = opts.prompts.clone();
    pending.reverse();
    let mut mid_line = false;
    let mut exit_code = 0;
    let mut shutdown_sent = false;
    let mut idle_since: Option<tokio::time::Instant> = None;
    let out = std::io::stdout();
    loop {
        // Feed queued prompts once the config is ready.
        if ready {
            while let Some(p) = pending.pop() {
                let _ = h.tx.send(HostCmd::Input {
                    text: p,
                    pane: None,
                });
                sent += 1;
                idle_since = None;
            }
        }
        let linger_wait = match (idle_since, opts.linger) {
            (Some(t), Some(l)) => Some(t + l),
            _ => None,
        };
        tokio::select! {
            ev = h.rx.recv() => {
                let Some(ev) = ev else { break };
                if opts.json {
                    if let Ok(s) = serde_json::to_string(&ev) {
                        let s = crate::auth::redact_secrets(&s);
                        let mut o = out.lock();
                        let _ = writeln!(o, "{s}");
                        let _ = o.flush();
                    }
                }
                match ev {
                    FrontEvent::Ready { .. } => ready = true,
                    FrontEvent::Exit => break,
                    FrontEvent::Idle { idle, seen } => {
                        if idle && seen >= sent && ready && stdin_done && pending.is_empty() {
                            if opts.linger.is_some() {
                                idle_since.get_or_insert_with(tokio::time::Instant::now);
                            } else if !shutdown_sent {
                                let _ = h.tx.send(HostCmd::Shutdown);
                                shutdown_sent = true;
                            }
                        } else if !idle {
                            idle_since = None;
                        }
                    }
                    FrontEvent::Delta { text, .. } if !opts.json => {
                        let mut o = out.lock();
                        let _ = write!(o, "{text}");
                        let _ = o.flush();
                        mid_line = !text.ends_with('\n');
                    }
                    FrontEvent::Notify { level, text } => {
                        if level == Level::Error {
                            exit_code = 1;
                        }
                        if !(opts.json || opts.quiet && level == Level::Info) {
                            if mid_line { println!(); mid_line = false; }
                            eprintln!("[{}] {text}", level.as_str());
                        }
                    }
                    FrontEvent::Event { event, .. } if !opts.json => {
                        if mid_line && matches!(event.body, EventBody::ModelResponse { .. } | EventBody::ModelInterrupted { .. }) {
                            println!();
                            mid_line = false;
                        }
                        match &event.body {
                            EventBody::ToolCall { name, args, .. } => eprintln!("[tool] {name} {args}"),
                            EventBody::ToolResult { name, content, is_error, .. } => {
                                let first = crate::harness::replay::preview(content, 120);
                                eprintln!("[tool {}] {name}: {first}", if *is_error { "error" } else { "result" });
                            }
                            EventBody::ToolCallInterrupted { name, outcome, .. } => eprintln!("[tool interrupted] {name} (outcome {outcome})"),
                            EventBody::ModelInterrupted { .. } => eprintln!("[interrupted]"),
                            EventBody::ModelError { error, .. } => eprintln!("[model error] {error}"),
                            EventBody::ServerToolCall { name, summary, status, phase, hidden, .. }
                                if phase == "done" && !hidden =>
                            {
                                let args = if summary.is_empty() { String::new() } else { format!(" {summary}") };
                                eprintln!("[server tool] {name}{args} ({status})")
                            }
                            EventBody::Notice { text, .. } => eprintln!("[notice] {text}"),
                            EventBody::ScheduleFired { handler, schedule_id, .. } => eprintln!("[schedule] {schedule_id} fired -> {handler}"),
                            _ => {}
                        }
                    }
                    _ => {}
                }
            }
            line = line_rx.recv(), if !stdin_done => {
                match line.flatten() {
                    Some(l) => {
                        if !l.trim().is_empty() {
                            pending.insert(0, l);
                        }
                    }
                    None => stdin_done = true,
                }
            }
            _ = async {
                match linger_wait {
                    Some(t) => tokio::time::sleep_until(t).await,
                    None => std::future::pending::<()>().await,
                }
            } => {
                if !shutdown_sent {
                    let _ = h.tx.send(HostCmd::Shutdown);
                    shutdown_sent = true;
                }
            }
        }
    }
    if mid_line {
        println!();
    }
    let _ = h.thread.join();
    exit_code
}
