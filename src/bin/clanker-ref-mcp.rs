//! Reference stdio MCP server used by Clanker's tests and docs.
//!
//! Newline-delimited JSON-RPC 2.0 on stdin/stdout. Tools:
//! `echo {text}`, `add {a, b}`, `slow {ms}` (cancellable), `fail {}`,
//! `count {}` (per-process counter), `crash {}` (exits at once, to test
//! crash handling). No network, no filesystem writes except
//! the optional `--log FILE` trace of received messages.
#![forbid(unsafe_code)]

use serde_json::{Value, json};
use std::collections::HashSet;
use std::io::{BufRead, Write};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

fn send(out: &Arc<Mutex<std::io::Stdout>>, v: &Value) {
    if let Ok(mut o) = out.lock() {
        let _ = writeln!(o, "{v}");
        let _ = o.flush();
    }
}

fn tools() -> Value {
    json!([
        {"name": "echo", "description": "Echo the text back", "inputSchema": {"type": "object", "properties": {"text": {"type": "string"}}, "required": ["text"]}},
        {"name": "add", "description": "Add two numbers", "inputSchema": {"type": "object", "properties": {"a": {"type": "number"}, "b": {"type": "number"}}, "required": ["a", "b"]}},
        {"name": "slow", "description": "Sleep for ms milliseconds (cancellable)", "inputSchema": {"type": "object", "properties": {"ms": {"type": "integer"}}}},
        {"name": "fail", "description": "Always returns a tool error", "inputSchema": {"type": "object", "properties": {}}},
        {"name": "count", "description": "Increment and return a per-process counter", "inputSchema": {"type": "object", "properties": {}}},
        {"name": "crash", "description": "Exit immediately without replying (simulates a crash)", "inputSchema": {"type": "object", "properties": {}}}
    ])
}

fn text(s: impl Into<String>, is_error: bool) -> Value {
    json!({"content": [{"type": "text", "text": s.into()}], "isError": is_error})
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let log_path = args
        .iter()
        .position(|a| a == "--log")
        .and_then(|i| args.get(i + 1).cloned());
    let log = |line: &str| {
        if let Some(p) = &log_path {
            if let Ok(mut f) = std::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(p)
            {
                let _ = writeln!(f, "{line}");
            }
        }
    };
    let out = Arc::new(Mutex::new(std::io::stdout()));
    let cancelled: Arc<Mutex<HashSet<String>>> = Arc::default();
    let mut counter = 0u64;
    eprintln!("clanker-ref-mcp: ready");
    for line in std::io::stdin().lock().lines() {
        let Ok(line) = line else { break };
        let Ok(msg) = serde_json::from_str::<Value>(&line) else {
            continue;
        };
        log(&line);
        let id = msg.get("id").cloned();
        let method = msg["method"].as_str().unwrap_or("");
        let reply = |result: Value| json!({"jsonrpc": "2.0", "id": id, "result": result});
        match method {
            "initialize" => send(
                &out,
                &reply(json!({
                    "protocolVersion": msg["params"]["protocolVersion"].as_str().unwrap_or("2025-06-18"),
                    "capabilities": {"tools": {}},
                    "serverInfo": {"name": "clanker-ref-mcp", "version": "1.0"}
                })),
            ),
            "notifications/initialized" => {}
            "ping" => send(&out, &reply(json!({}))),
            "tools/list" => send(&out, &reply(json!({"tools": tools()}))),
            "notifications/cancelled" => {
                let rid = msg["params"]["requestId"].to_string();
                eprintln!("clanker-ref-mcp: cancelled {rid}");
                if let Ok(mut c) = cancelled.lock() {
                    c.insert(rid);
                }
            }
            "tools/call" => {
                let name = msg["params"]["name"].as_str().unwrap_or("").to_string();
                let a = msg["params"]["arguments"].clone();
                match name.as_str() {
                    "echo" => send(&out, &reply(text(a["text"].as_str().unwrap_or(""), false))),
                    "add" => {
                        let s = a["a"].as_f64().unwrap_or(0.0) + a["b"].as_f64().unwrap_or(0.0);
                        send(
                            &out,
                            &reply(
                                json!({"content": [{"type": "text", "text": s.to_string()}], "structuredContent": {"sum": s}}),
                            ),
                        )
                    }
                    "fail" => send(&out, &reply(text("this tool always fails", true))),
                    "crash" => std::process::exit(3),
                    "count" => {
                        counter += 1;
                        send(&out, &reply(text(counter.to_string(), false)))
                    }
                    "slow" => {
                        let ms = a["ms"].as_u64().unwrap_or(1000);
                        let out = out.clone();
                        let cancelled = cancelled.clone();
                        let rid = id.clone().unwrap_or(Value::Null).to_string();
                        let id = id.clone();
                        std::thread::spawn(move || {
                            let end = Instant::now() + Duration::from_millis(ms);
                            while Instant::now() < end {
                                if cancelled.lock().map(|c| c.contains(&rid)).unwrap_or(false) {
                                    return; // cancelled requests get no response
                                }
                                std::thread::sleep(Duration::from_millis(10));
                            }
                            send(
                                &out,
                                &json!({"jsonrpc": "2.0", "id": id, "result": text(format!("slept {ms}ms"), false)}),
                            );
                        });
                    }
                    other => send(
                        &out,
                        &json!({"jsonrpc": "2.0", "id": id, "error": {"code": -32602, "message": format!("unknown tool {other}")}}),
                    ),
                }
            }
            _ if id.is_some() => send(
                &out,
                &json!({"jsonrpc": "2.0", "id": id, "error": {"code": -32601, "message": "method not found"}}),
            ),
            _ => {}
        }
    }
}
