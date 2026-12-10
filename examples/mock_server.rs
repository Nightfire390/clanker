//! Local mock of an OpenAI-compatible streaming endpoint, for demos and
//! manual testing without real API keys.
//!
//!   cargo run --example mock_server            # listens on 127.0.0.1:8787
//!   OPENAI_BASE_URL=http://127.0.0.1:8787/v1 OPENAI_API_KEY=dummy MODEL=mock cargo run
//!
//! Behaviour: if the last user message mentions "search" and tools were sent,
//! it streams a `web_search` tool call; "roll" calls the Lua `dice` tool (when
//! offered); "remind" calls the `harness_schedule_add` system tool (a 5 s
//! reminder through the default config's `remind` handler); after a tool result it summarises it; otherwise it streams a
//! markdown reply word by word. `POST /mcp` is a tiny MCP server with one
//! `echo` tool (for the Lua `clanker.mcp` demo).

use serde_json::{Value, json};
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

async fn read_request(sock: &mut TcpStream) -> Option<(String, Vec<u8>)> {
    let mut buf = Vec::new();
    let mut tmp = [0u8; 8192];
    loop {
        let n = sock.read(&mut tmp).await.ok()?;
        if n == 0 {
            return None;
        }
        buf.extend_from_slice(&tmp[..n]);
        if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            let head = String::from_utf8_lossy(&buf[..pos]).to_string();
            let len = head
                .lines()
                .find_map(|l| {
                    l.to_ascii_lowercase()
                        .strip_prefix("content-length:")
                        .map(|v| v.trim().to_string())
                })
                .and_then(|v| v.parse::<usize>().ok())
                .unwrap_or(0);
            if buf.len() >= pos + 4 + len {
                return Some((head, buf[pos + 4..pos + 4 + len].to_vec()));
            }
        }
    }
}

fn chunk(delta: Value) -> String {
    format!(
        "data: {}\n\n",
        json!({"choices": [{"index": 0, "delta": delta}]})
    )
}

async fn handle(mut sock: TcpStream) {
    let Some((head, body)) = read_request(&mut sock).await else {
        return;
    };
    let req: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
    let first_line = head.lines().next().unwrap_or("").to_string();
    eprintln!("{first_line}");
    if first_line.contains("/mcp") {
        return mcp(sock, &req).await;
    }
    if !first_line.contains("/chat/completions") {
        let _ = sock
            .write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
            .await;
        return;
    }
    let msgs = req["messages"].as_array().cloned().unwrap_or_default();
    let last = msgs.last().cloned().unwrap_or(Value::Null);
    let has_tools = req["tools"].as_array().is_some_and(|t| !t.is_empty());
    let offers = |name: &str| {
        req["tools"]
            .as_array()
            .is_some_and(|t| t.iter().any(|x| x["function"]["name"] == name))
    };
    let mut events: Vec<String> = Vec::new();
    if last["role"] == "tool" {
        let content = last["content"].as_str().unwrap_or("");
        let preview: String = content.chars().take(160).collect();
        let reply = format!(
            "The tool returned:\n\n> {}\n\n(This is a canned mock reply that echoes the tool result.)",
            preview.replace('\n', " ")
        );
        for w in reply.split_inclusive(' ') {
            events.push(chunk(json!({"content": w})));
        }
    } else {
        let text = last["content"].as_str().unwrap_or("").to_string();
        if offers("dice") && text.to_lowercase().contains("roll") {
            events.push(chunk(
                json!({"content": "Rolling with the Lua dice tool. "}),
            ));
            events.push(chunk(
                json!({"tool_calls": [{"index": 0, "id": format!("call_mock_dice_{}", msgs.len()), "type": "function",
                "function": {"name": "dice", "arguments": "{\"sides\": 20, \"count\": 2}"}}]}),
            ));
        } else if offers("harness_schedule_add")
            && text.to_lowercase().contains("remind")
            && !text.starts_with("[scheduled reminder]")
        {
            events.push(chunk(json!({"content": "I'll schedule that. "})));
            let args = json!({"handler": "remind", "delay_seconds": 5,
                "args": {"text": "time to stretch"}})
            .to_string();
            events.push(chunk(
                json!({"tool_calls": [{"index": 0, "id": format!("call_mock_remind_{}", msgs.len()), "type": "function",
                "function": {"name": "harness_schedule_add", "arguments": args}}]}),
            ));
        } else if has_tools && text.to_lowercase().contains("search") {
            events.push(chunk(json!({"content": "Let me search for that. "})));
            let args = json!({"query": text}).to_string();
            let (a, b) = args.split_at(args.len() / 2);
            events.push(chunk(
                json!({"tool_calls": [{"index": 0, "id": format!("call_mock_search_{}", msgs.len()), "type": "function",
                "function": {"name": "web_search", "arguments": a}}]}),
            ));
            events.push(chunk(
                json!({"tool_calls": [{"index": 0, "function": {"arguments": b}}]}),
            ));
        } else {
            let reply = format!(
                "## Mock reply\n\nYou said: **{}**\n\nThis response is streamed token by token from a local mock server, so no API key was used.\n\n```rust\nfn main() {{\n    println!(\"hello from the mock\");\n}}\n```\n\n- Tools sent: `{}`\n- Messages in context: {}",
                text.lines().next().unwrap_or(""),
                has_tools,
                msgs.len()
            );
            for w in reply.split_inclusive(' ') {
                events.push(chunk(json!({"content": w})));
            }
        }
    }
    let prompt_tokens = body.len() / 4;
    events.push(format!(
        "data: {}\n\n",
        json!({"choices": [], "usage": {"prompt_tokens": prompt_tokens, "completion_tokens": events.len()}})
    ));
    events.push("data: [DONE]\n\n".into());
    let _ = sock
        .write_all(b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nCache-Control: no-cache\r\nConnection: close\r\n\r\n")
        .await;
    for e in events {
        if sock.write_all(e.as_bytes()).await.is_err() {
            return; // client cancelled
        }
        let _ = sock.flush().await;
        tokio::time::sleep(Duration::from_millis(35)).await;
    }
    let _ = sock.shutdown().await;
}

/// Minimal MCP (Streamable HTTP, JSON responses) with one `echo` tool.
async fn mcp(mut sock: TcpStream, req: &Value) {
    let id = req["id"].clone();
    let result = match req["method"].as_str().unwrap_or("") {
        "initialize" => json!({"protocolVersion": "2025-06-18", "capabilities": {"tools": {}},
            "serverInfo": {"name": "clanker-mock-mcp", "version": "0.1"}}),
        "tools/list" => {
            json!({"tools": [{"name": "echo", "description": "Echo the given text back",
            "inputSchema": {"type": "object", "properties": {"text": {"type": "string"}}, "required": ["text"]}}]})
        }
        "tools/call" => json!({"content": [{"type": "text",
            "text": format!("echo: {}", req["params"]["arguments"]["text"].as_str().unwrap_or(""))}]}),
        _ => Value::Null,
    };
    let (status, body) = if id.is_null() {
        ("202 Accepted", String::new())
    } else {
        (
            "200 OK",
            json!({"jsonrpc": "2.0", "id": id, "result": result}).to_string(),
        )
    };
    let head = format!(
        "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nMcp-Session-Id: mock-session\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    );
    let _ = sock.write_all(head.as_bytes()).await;
    let _ = sock.write_all(body.as_bytes()).await;
    let _ = sock.shutdown().await;
}

#[tokio::main]
async fn main() -> std::io::Result<()> {
    let addr = std::env::args()
        .nth(1)
        .unwrap_or_else(|| "127.0.0.1:8787".into());
    let listener = TcpListener::bind(&addr).await?;
    eprintln!("mock OpenAI-compatible server on http://{addr}/v1");
    loop {
        let (sock, _) = listener.accept().await?;
        tokio::spawn(handle(sock));
    }
}
