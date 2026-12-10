//! Tiny in-process HTTP server for tests (mock SSE endpoints).

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio::task::JoinHandle;

pub struct Canned {
    pub status: u16,
    pub content_type: &'static str,
    /// Extra raw header lines, each ending in `\r\n`.
    pub headers: String,
    pub body: String,
    /// Pause between SSE events (0: write in small chunks at once).
    pub delay_ms: u64,
}

pub fn sse(body: &str) -> Canned {
    Canned {
        status: 200,
        content_type: "text/event-stream",
        headers: String::new(),
        body: body.to_string(),
        delay_ms: 0,
    }
}

pub fn status(status: u16, body: &str) -> Canned {
    Canned {
        status,
        content_type: "application/json",
        headers: String::new(),
        body: body.to_string(),
        delay_ms: 0,
    }
}

async fn read_request(sock: &mut tokio::net::TcpStream) -> String {
    let mut buf = Vec::new();
    let mut tmp = [0u8; 4096];
    loop {
        let n = sock.read(&mut tmp).await.unwrap_or(0);
        if n == 0 {
            break;
        }
        buf.extend_from_slice(&tmp[..n]);
        if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            let head = String::from_utf8_lossy(&buf[..pos]).to_ascii_lowercase();
            let len = head
                .lines()
                .find_map(|l| l.strip_prefix("content-length:"))
                .and_then(|v| v.trim().parse::<usize>().ok())
                .unwrap_or(0);
            if buf.len() >= pos + 4 + len {
                break;
            }
        }
    }
    String::from_utf8_lossy(&buf).into_owned()
}

async fn write_response(sock: &mut tokio::net::TcpStream, c: &Canned) {
    let head = format!(
        "HTTP/1.1 {} X\r\nContent-Type: {}\r\n{}Connection: close\r\n\r\n",
        c.status, c.content_type, c.headers
    );
    let _ = sock.write_all(head.as_bytes()).await;
    if c.delay_ms > 0 {
        for ev in c.body.split_inclusive("\n\n") {
            if sock.write_all(ev.as_bytes()).await.is_err() {
                break;
            }
            let _ = sock.flush().await;
            tokio::time::sleep(std::time::Duration::from_millis(c.delay_ms)).await;
        }
    } else {
        // Write in small pieces to exercise chunk-boundary handling.
        for piece in c.body.as_bytes().chunks(37) {
            let _ = sock.write_all(piece).await;
            let _ = sock.flush().await;
        }
    }
}

pub type Requests = std::sync::Arc<std::sync::Mutex<Vec<String>>>;

/// Serve connections concurrently; `f` picks the response from the request.
/// Runs until the runtime shuts down.
pub async fn serve_fn(f: impl Fn(&str) -> Canned + Send + Sync + 'static) -> (String, Requests) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let reqs: Requests = Default::default();
    let r2 = reqs.clone();
    let f = std::sync::Arc::new(f);
    tokio::spawn(async move {
        while let Ok((mut sock, _)) = listener.accept().await {
            let f = f.clone();
            let reqs = r2.clone();
            tokio::spawn(async move {
                let req = read_request(&mut sock).await;
                let c = f(&req);
                reqs.lock().unwrap().push(req);
                write_response(&mut sock, &c).await;
                let _ = sock.shutdown().await;
            });
        }
    });
    (format!("http://{addr}"), reqs)
}

/// Serve the given responses to successive connections. Returns the base URL
/// and a handle resolving to the raw requests received.
pub async fn serve(responses: Vec<Canned>) -> (String, JoinHandle<Vec<String>>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let handle = tokio::spawn(async move {
        let mut reqs = Vec::new();
        for c in responses {
            let Ok((mut sock, _)) = listener.accept().await else {
                break;
            };
            reqs.push(read_request(&mut sock).await);
            write_response(&mut sock, &c).await;
            let _ = sock.shutdown().await;
        }
        reqs
    });
    (format!("http://{addr}"), handle)
}

pub fn slow_sse(body: &str, delay_ms: u64) -> Canned {
    Canned {
        delay_ms,
        ..sse(body)
    }
}

/// OpenAI-style SSE stream of text deltas.
pub fn oa_text(parts: &[&str]) -> String {
    let mut s = String::new();
    for p in parts {
        s.push_str(&format!(
            "data: {}\n\n",
            serde_json::json!({"choices": [{"index": 0, "delta": {"content": p}}]})
        ));
    }
    s.push_str(&format!(
        "data: {}\n\n",
        serde_json::json!({"choices": [{"index": 0, "delta": {}, "finish_reason": "stop"}], "usage": {"prompt_tokens": 7, "completion_tokens": 3}})
    ));
    s.push_str("data: [DONE]\n\n");
    s
}

/// OpenAI-style SSE stream with tool calls `(id, name, json args)`.
pub fn oa_tools(calls: &[(&str, &str, &str)]) -> String {
    let mut s = String::new();
    for (i, (id, name, args)) in calls.iter().enumerate() {
        s.push_str(&format!(
            "data: {}\n\n",
            serde_json::json!({"choices": [{"index": 0, "delta": {"tool_calls": [{"index": i, "id": id, "type": "function", "function": {"name": name, "arguments": args}}]}}]})
        ));
    }
    s.push_str(&format!(
        "data: {}\n\n",
        serde_json::json!({"choices": [{"index": 0, "delta": {}, "finish_reason": "tool_calls"}]})
    ));
    s.push_str("data: [DONE]\n\n");
    s
}
