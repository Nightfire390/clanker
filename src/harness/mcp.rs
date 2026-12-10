//! MCP client (spec §7.3): JSON-RPC 2.0 over stdio (a server process the
//! config author spawns with `h.api.mcp.attach`) or Streamable HTTP.
//!
//! Only the config can attach a server; no system tool or model path can
//! (T4). Connections live in a host-level pool keyed by name, so a hot reload
//! that re-attaches an identical server reuses the running process.

use crate::harness::host::CancelState;
use anyhow::{Context, Result, anyhow, bail};
use serde_json::{Value, json};
use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, HashMap};
use std::rc::Rc;
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::sync::oneshot;

pub const PROTOCOL_VERSION: &str = "2025-06-18";
const MAX_BODY: usize = 8 << 20;
const MAX_LINE: usize = 8 << 20;

#[derive(Debug, Clone, PartialEq)]
pub enum TransportSpec {
    Stdio {
        command: String,
        args: Vec<String>,
        env: BTreeMap<String, String>,
        cwd: Option<String>,
    },
    Http {
        url: String,
        headers: BTreeMap<String, String>,
    },
}

impl TransportSpec {
    pub fn kind(&self) -> &'static str {
        match self {
            TransportSpec::Stdio { .. } => "stdio",
            TransportSpec::Http { .. } => "http",
        }
    }
    pub fn describe(&self) -> String {
        match self {
            TransportSpec::Stdio { command, args, .. } => {
                format!("stdio: {} {}", command, args.join(" "))
                    .trim()
                    .to_string()
            }
            TransportSpec::Http { url, .. } => format!("http: {url}"),
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct McpToolInfo {
    pub name: String,
    pub description: String,
    pub schema: Value,
}

#[derive(Debug, Clone, PartialEq)]
pub struct CallResult {
    pub text: String,
    pub is_error: bool,
    pub raw: Value,
}

type Pending = Rc<RefCell<HashMap<u64, oneshot::Sender<Result<Value, String>>>>>;

struct Stdio {
    child: RefCell<Option<tokio::process::Child>>,
    stdin: Rc<tokio::sync::Mutex<tokio::process::ChildStdin>>,
    pending: Pending,
    alive: Rc<Cell<bool>>,
}

struct Http {
    url: String,
    headers: BTreeMap<String, String>,
    client: reqwest::Client,
    session: RefCell<Option<String>>,
    protocol: RefCell<Option<String>>,
}

enum Transport {
    Stdio(Stdio),
    Http(Http),
}

pub struct McpConn {
    pub name: String,
    pub spec: TransportSpec,
    pub timeout: Duration,
    pub tools: RefCell<Vec<McpToolInfo>>,
    pub server_info: RefCell<Value>,
    next_id: Cell<u64>,
    transport: Transport,
}

pub fn render_result(r: &Value) -> String {
    let mut parts = Vec::new();
    for c in r["content"].as_array().cloned().unwrap_or_default() {
        match c["type"].as_str() {
            Some("text") => parts.push(c["text"].as_str().unwrap_or("").to_string()),
            Some("resource") => parts.push(
                c["resource"]["text"]
                    .as_str()
                    .map(str::to_string)
                    .unwrap_or_else(|| format!("[resource {}]", c["resource"]["uri"])),
            ),
            Some("resource_link") => parts.push(format!("[link {}]", c["uri"])),
            Some(other) => parts.push(format!("[{other} content omitted]")),
            None => {}
        }
    }
    if parts.is_empty() {
        if let Some(s) = r.get("structuredContent") {
            parts.push(s.to_string());
        }
    }
    parts.join("\n")
}

/// Extract the JSON-RPC message with `id` from an SSE body.
fn from_sse(body: &str, id: u64) -> Option<Value> {
    let body = body.replace("\r\n", "\n");
    for event in body.split("\n\n") {
        let data: Vec<&str> = event
            .lines()
            .filter_map(|l| l.strip_prefix("data:"))
            .map(|d| d.strip_prefix(' ').unwrap_or(d))
            .collect();
        if data.is_empty() {
            continue;
        }
        if let Ok(v) = serde_json::from_str::<Value>(&data.join("\n")) {
            if v["id"].as_u64() == Some(id) {
                return Some(v);
            }
        }
    }
    None
}

pub fn valid_server_name(n: &str) -> bool {
    !n.is_empty()
        && n.len() <= 32
        && n.chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

impl McpConn {
    /// Spawn / connect, handshake and list tools.
    pub async fn connect(
        name: &str,
        spec: TransportSpec,
        timeout: Duration,
        log: Rc<dyn Fn(String)>,
    ) -> Result<Rc<McpConn>> {
        if !valid_server_name(name) {
            bail!("mcp server name '{name}' must be 1-32 letters, digits, - or _");
        }
        let transport = match &spec {
            TransportSpec::Stdio {
                command,
                args,
                env,
                cwd,
            } => {
                let mut cmd = tokio::process::Command::new(command);
                cmd.args(args)
                    .envs(env)
                    .stdin(std::process::Stdio::piped())
                    .stdout(std::process::Stdio::piped())
                    .stderr(std::process::Stdio::piped())
                    .kill_on_drop(true);
                if let Some(d) = cwd {
                    cmd.current_dir(d);
                }
                let mut child = cmd
                    .spawn()
                    .with_context(|| format!("mcp '{name}': cannot start '{command}'"))?;
                let stdin = child.stdin.take().context("no stdin")?;
                let stdout = child.stdout.take().context("no stdout")?;
                let stderr = child.stderr.take().context("no stderr")?;
                let pending: Pending = Rc::default();
                let alive = Rc::new(Cell::new(true));
                let stdin = Rc::new(tokio::sync::Mutex::new(stdin));
                // Reader: route responses to waiting requests; answer pings.
                {
                    let pending = pending.clone();
                    let alive = alive.clone();
                    let stdin = stdin.clone();
                    let log = log.clone();
                    let sname = name.to_string();
                    tokio::task::spawn_local(async move {
                        let mut lines = BufReader::new(stdout).lines();
                        while let Ok(Some(line)) = lines.next_line().await {
                            if line.len() > MAX_LINE {
                                continue;
                            }
                            let Ok(v) = serde_json::from_str::<Value>(&line) else {
                                log(format!("mcp {sname}: ignoring non-JSON line"));
                                continue;
                            };
                            let has_result = v.get("result").is_some() || v.get("error").is_some();
                            match (v["id"].as_u64(), has_result, v["method"].as_str()) {
                                (Some(id), true, _) => {
                                    if let Some(tx) = pending.borrow_mut().remove(&id) {
                                        let r = match v.get("error").filter(|e| !e.is_null()) {
                                            Some(e) => Err(format!(
                                                "server error {}: {}",
                                                e["code"],
                                                e["message"].as_str().unwrap_or("unknown")
                                            )),
                                            None => {
                                                Ok(v.get("result").cloned().unwrap_or(Value::Null))
                                            }
                                        };
                                        let _ = tx.send(r);
                                    }
                                }
                                (_, false, Some(m)) if v.get("id").is_some() => {
                                    let reply = if m == "ping" {
                                        json!({"jsonrpc": "2.0", "id": v["id"], "result": {}})
                                    } else {
                                        json!({"jsonrpc": "2.0", "id": v["id"], "error": {"code": -32601, "message": "method not supported by client"}})
                                    };
                                    let mut w = stdin.lock().await;
                                    let _ = w.write_all(format!("{reply}\n").as_bytes()).await;
                                    let _ = w.flush().await;
                                }
                                _ => {}
                            }
                        }
                        alive.set(false);
                        for (_, tx) in pending.borrow_mut().drain() {
                            let _ = tx.send(Err("server process exited".into()));
                        }
                    });
                }
                {
                    let sname = name.to_string();
                    tokio::task::spawn_local(async move {
                        let mut lines = BufReader::new(stderr).lines();
                        while let Ok(Some(line)) = lines.next_line().await {
                            log(format!("mcp {sname} stderr: {line}"));
                        }
                    });
                }
                Transport::Stdio(Stdio {
                    child: RefCell::new(Some(child)),
                    stdin,
                    pending,
                    alive,
                })
            }
            TransportSpec::Http { url, headers } => {
                let u = url::Url::parse(url).with_context(|| format!("mcp '{name}': bad url"))?;
                if !matches!(u.scheme(), "http" | "https") {
                    bail!("mcp '{name}': http transport needs an http(s) url");
                }
                Transport::Http(Http {
                    url: url.clone(),
                    headers: headers.clone(),
                    client: reqwest::Client::builder().build().context("http client")?,
                    session: RefCell::new(None),
                    protocol: RefCell::new(None),
                })
            }
        };
        let conn = Rc::new(McpConn {
            name: name.to_string(),
            spec,
            timeout,
            tools: RefCell::new(vec![]),
            server_info: RefCell::new(Value::Null),
            next_id: Cell::new(1),
            transport,
        });
        let init = conn
            .request(
                "initialize",
                json!({
                    "protocolVersion": PROTOCOL_VERSION,
                    "capabilities": {},
                    "clientInfo": {"name": "clanker", "version": env!("CARGO_PKG_VERSION")}
                }),
                None,
            )
            .await
            .with_context(|| format!("mcp '{name}' initialize"))?;
        if let Transport::Http(h) = &conn.transport {
            *h.protocol.borrow_mut() = Some(
                init["protocolVersion"]
                    .as_str()
                    .unwrap_or(PROTOCOL_VERSION)
                    .to_string(),
            );
        }
        *conn.server_info.borrow_mut() = init.get("serverInfo").cloned().unwrap_or(Value::Null);
        conn.notify("notifications/initialized", json!({})).await?;
        conn.refresh_tools().await?;
        Ok(conn)
    }

    pub async fn refresh_tools(&self) -> Result<()> {
        let mut tools = Vec::new();
        let mut cursor: Option<String> = None;
        for _ in 0..20 {
            let params = match &cursor {
                Some(c) => json!({"cursor": c}),
                None => json!({}),
            };
            let page = self.request("tools/list", params, None).await?;
            for t in page["tools"].as_array().cloned().unwrap_or_default() {
                let Some(name) = t["name"].as_str() else {
                    continue;
                };
                let schema = match t.get("inputSchema") {
                    Some(s) if s.is_object() => s.clone(),
                    _ => json!({"type": "object", "properties": {}}),
                };
                tools.push(McpToolInfo {
                    name: name.to_string(),
                    description: t["description"].as_str().unwrap_or("").to_string(),
                    schema,
                });
            }
            cursor = page["nextCursor"].as_str().map(str::to_string);
            if cursor.is_none() {
                break;
            }
        }
        *self.tools.borrow_mut() = tools;
        Ok(())
    }

    pub fn alive(&self) -> bool {
        match &self.transport {
            Transport::Stdio(s) => s.alive.get(),
            Transport::Http(_) => true,
        }
    }

    async fn notify(&self, method: &str, params: Value) -> Result<()> {
        let msg = json!({"jsonrpc": "2.0", "method": method, "params": params});
        match &self.transport {
            Transport::Stdio(s) => {
                let mut w = s.stdin.lock().await;
                w.write_all(format!("{msg}\n").as_bytes()).await?;
                w.flush().await?;
                Ok(())
            }
            Transport::Http(h) => self.http_post(h, &msg, None).await.map(|_| ()),
        }
    }

    /// Send a request; on cancellation send `notifications/cancelled` and
    /// return `Err("cancelled")`.
    pub async fn request(
        &self,
        method: &str,
        params: Value,
        cancel: Option<&CancelState>,
    ) -> Result<Value> {
        let id = self.next_id.get();
        self.next_id.set(id + 1);
        let msg = json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params});
        let fut: std::pin::Pin<Box<dyn std::future::Future<Output = Result<Value>>>> =
            match &self.transport {
                Transport::Stdio(s) => {
                    if !s.alive.get() {
                        bail!("mcp '{}': server process has exited", self.name);
                    }
                    let (tx, rx) = oneshot::channel();
                    s.pending.borrow_mut().insert(id, tx);
                    {
                        let mut w = s.stdin.lock().await;
                        w.write_all(format!("{msg}\n").as_bytes())
                            .await
                            .map_err(|e| anyhow!("mcp '{}': write failed: {e}", self.name))?;
                        w.flush().await?;
                    }
                    Box::pin(async move {
                        match rx.await {
                            Ok(Ok(v)) => Ok(v),
                            Ok(Err(e)) => Err(anyhow!(e)),
                            Err(_) => Err(anyhow!("connection closed")),
                        }
                    })
                }
                Transport::Http(h) => Box::pin(async move {
                    self.http_post(h, &msg, Some(id))
                        .await?
                        .ok_or_else(|| anyhow!("empty response"))
                }),
            };
        let timed = tokio::time::timeout(self.timeout, fut);
        let res = match cancel {
            Some(c) => match crate::harness::host::cancellable(c, timed).await {
                Some(r) => r,
                None => {
                    if let Transport::Stdio(s) = &self.transport {
                        s.pending.borrow_mut().remove(&id);
                    }
                    let _ = self
                        .notify(
                            "notifications/cancelled",
                            json!({"requestId": id, "reason": "cancelled by the harness"}),
                        )
                        .await;
                    bail!("cancelled");
                }
            },
            None => timed.await,
        };
        match res {
            Ok(r) => r.with_context(|| format!("mcp '{}' {method}", self.name)),
            Err(_) => {
                if let Transport::Stdio(s) = &self.transport {
                    s.pending.borrow_mut().remove(&id);
                }
                bail!(
                    "mcp '{}' {method}: timed out after {}s",
                    self.name,
                    self.timeout.as_secs()
                )
            }
        }
    }

    pub async fn call(
        &self,
        tool: &str,
        args: Value,
        cancel: Option<&CancelState>,
    ) -> Result<CallResult> {
        let args = if args.is_object() { args } else { json!({}) };
        let r = self
            .request(
                "tools/call",
                json!({"name": tool, "arguments": args}),
                cancel,
            )
            .await?;
        Ok(CallResult {
            text: render_result(&r),
            is_error: r["isError"].as_bool() == Some(true),
            raw: r,
        })
    }

    async fn http_post(&self, h: &Http, msg: &Value, id: Option<u64>) -> Result<Option<Value>> {
        let mut rb = h
            .client
            .post(&h.url)
            .timeout(self.timeout)
            .header(
                reqwest::header::ACCEPT,
                "application/json, text/event-stream",
            )
            .header(reqwest::header::CONTENT_TYPE, "application/json");
        for (k, v) in &h.headers {
            rb = rb.header(k.as_str(), v.as_str());
        }
        if let Some(s) = h.session.borrow().clone() {
            rb = rb.header("Mcp-Session-Id", s);
        }
        if let Some(p) = h.protocol.borrow().clone() {
            rb = rb.header("MCP-Protocol-Version", p);
        }
        let resp = rb
            .body(msg.to_string())
            .send()
            .await
            .map_err(|e| anyhow!("request failed: {e}"))?;
        if let Some(sid) = resp
            .headers()
            .get("mcp-session-id")
            .and_then(|v| v.to_str().ok())
        {
            *h.session.borrow_mut() = Some(sid.to_string());
        }
        let status = resp.status();
        let ct = resp
            .headers()
            .get(reqwest::header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .unwrap_or("")
            .to_ascii_lowercase();
        let bytes = resp
            .bytes()
            .await
            .map_err(|e| anyhow!("reading response: {e}"))?;
        if bytes.len() > MAX_BODY {
            bail!("response larger than {MAX_BODY} bytes");
        }
        let text = String::from_utf8_lossy(&bytes);
        if !status.is_success() {
            let snippet: String = text.chars().take(200).collect();
            bail!("HTTP {status}: {snippet}");
        }
        let Some(id) = id else { return Ok(None) };
        let v = if ct.contains("event-stream") {
            from_sse(&text, id)
                .ok_or_else(|| anyhow!("no response with id {id} in event stream"))?
        } else {
            serde_json::from_str::<Value>(&text).context("invalid JSON-RPC response")?
        };
        if let Some(err) = v.get("error").filter(|e| !e.is_null()) {
            bail!(
                "server error {}: {}",
                err["code"],
                err["message"].as_str().unwrap_or("unknown")
            );
        }
        Ok(Some(v.get("result").cloned().unwrap_or(Value::Null)))
    }

    pub async fn close(&self) {
        if let Transport::Stdio(s) = &self.transport {
            let child = s.child.borrow_mut().take();
            if let Some(mut c) = child {
                let _ = c.start_kill();
                let _ = tokio::time::timeout(Duration::from_secs(2), c.wait()).await;
            }
            s.alive.set(false);
        }
    }
}

/// Host-level connection pool.
#[derive(Default)]
pub struct Pool {
    pub conns: RefCell<BTreeMap<String, Rc<McpConn>>>,
}

impl Pool {
    pub fn get(&self, name: &str) -> Option<Rc<McpConn>> {
        self.conns.borrow().get(name).cloned()
    }
    pub fn insert(&self, c: Rc<McpConn>) -> Option<Rc<McpConn>> {
        self.conns.borrow_mut().insert(c.name.clone(), c)
    }
    pub fn remove(&self, name: &str) -> Option<Rc<McpConn>> {
        self.conns.borrow_mut().remove(name)
    }
    pub async fn close_all(&self) {
        let all: Vec<Rc<McpConn>> = std::mem::take(&mut *self.conns.borrow_mut())
            .into_values()
            .collect();
        for c in all {
            c.close().await;
        }
    }
}
