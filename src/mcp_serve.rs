//! `clanker mcp-serve`: serve the config's tool registry (domain tools,
//! exposed MCP tools and enabled `harness_*` system tools) to an external MCP
//! client over stdio (newline-delimited JSON-RPC 2.0). Stdout carries only
//! protocol messages; logs go to stderr and `<data>/logs/harness.log`.

use crate::harness::front::{FrontEvent, HostCmd};
use crate::harness::host::HostHandle;
use crate::harness::mcp::PROTOCOL_VERSION;
use serde_json::{Value, json};
use std::io::{BufRead, Write};

fn write(v: &Value) {
    let mut o = std::io::stdout().lock();
    let _ = writeln!(o, "{v}");
    let _ = o.flush();
}

fn error(id: &Value, code: i64, msg: &str) {
    write(&json!({"jsonrpc": "2.0", "id": id, "error": {"code": code, "message": msg}}));
}

pub async fn run(mut h: HostHandle) -> i32 {
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<Option<String>>();
    std::thread::spawn(move || {
        for line in std::io::stdin().lock().lines() {
            let Ok(l) = line else { break };
            if tx.send(Some(l)).is_err() {
                return;
            }
        }
        let _ = tx.send(None);
    });
    let mut ready = false;
    let mut backlog: Vec<Value> = vec![];
    let mut first_gen: Option<u64> = None;
    let mut stdin_open = true;
    // The harness's last idle state: when stdin closes while it is already
    // idle, no further Idle event comes, so shut down at once.
    let mut idle = false;
    // Requests sent to the harness and not answered yet.
    let pending = std::cell::Cell::new(0usize);
    let handle = |msg: Value, h: &HostHandle| {
        let id = msg.get("id").cloned();
        let method = msg["method"].as_str().unwrap_or("").to_string();
        match (method.as_str(), id) {
            ("initialize", Some(id)) => write(&json!({"jsonrpc": "2.0", "id": id, "result": {
                "protocolVersion": msg["params"]["protocolVersion"].as_str().unwrap_or(PROTOCOL_VERSION),
                "capabilities": {"tools": {"listChanged": true}},
                "serverInfo": {"name": "clanker", "version": env!("CARGO_PKG_VERSION")}
            }})),
            ("ping", Some(id)) => write(&json!({"jsonrpc": "2.0", "id": id, "result": {}})),
            ("tools/list", Some(id)) => {
                pending.set(pending.get() + 1);
                let _ = h.tx.send(HostCmd::McpList { req: id });
            }
            ("tools/call", Some(id)) => {
                let name = msg["params"]["name"].as_str().unwrap_or("").to_string();
                let args = msg["params"].get("arguments").cloned().unwrap_or(json!({}));
                pending.set(pending.get() + 1);
                let _ = h.tx.send(HostCmd::McpCall {
                    req: id,
                    name,
                    args,
                });
            }
            ("notifications/cancelled", None) => {
                // A cancelled request is not answered.
                pending.set(pending.get().saturating_sub(1));
                let _ = h.tx.send(HostCmd::McpCancel {
                    req: msg["params"]["requestId"].clone(),
                });
            }
            (_, Some(id)) => error(&id, -32601, &format!("method not found: {method}")),
            _ => {}
        }
    };
    loop {
        tokio::select! {
            ev = h.rx.recv() => match ev {
                None | Some(FrontEvent::Exit) => break,
                Some(FrontEvent::Ready { generation, .. }) => {
                    if first_gen.is_some_and(|g| g != generation) {
                        write(&json!({"jsonrpc": "2.0", "method": "notifications/tools/list_changed"}));
                    }
                    first_gen.get_or_insert(generation);
                    ready = true;
                    for m in backlog.drain(..) {
                        handle(m, &h);
                    }
                }
                Some(FrontEvent::McpReply { req, result, error: err }) => {
                    pending.set(pending.get().saturating_sub(1));
                    match (result, err) {
                        (Some(r), _) => write(&json!({"jsonrpc": "2.0", "id": req, "result": r})),
                        (None, Some(e)) => write(&json!({"jsonrpc": "2.0", "id": req, "error": e})),
                        _ => {}
                    }
                    if !stdin_open && idle && pending.get() == 0 {
                        let _ = h.tx.send(HostCmd::Shutdown);
                    }
                }
                Some(FrontEvent::Notify { level, text }) => eprintln!("[{}] {text}", level.as_str()),
                Some(FrontEvent::Idle { idle: now, .. }) => {
                    idle = now;
                    if now && !stdin_open && pending.get() == 0 {
                        let _ = h.tx.send(HostCmd::Shutdown);
                    }
                }
                Some(_) => {}
            },
            line = rx.recv(), if stdin_open => match line.flatten() {
                Some(l) => match serde_json::from_str::<Value>(&l) {
                    Ok(msg) if ready => handle(msg, &h),
                    Ok(msg) => backlog.push(msg),
                    Err(_) => error(&Value::Null, -32700, "parse error"),
                },
                None => {
                    stdin_open = false;
                    if idle && ready && pending.get() == 0 {
                        let _ = h.tx.send(HostCmd::Shutdown);
                    }
                }
            },
        }
    }
    let _ = h.thread.join();
    0
}
