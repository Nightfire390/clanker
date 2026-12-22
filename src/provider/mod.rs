//! Provider abstraction: a common chat model + streaming trait, with
//! implementations for OpenAI-compatible, Anthropic and Gemini APIs.

pub mod anthropic;
pub mod gemini;
pub mod openai;
pub mod responses;

use crate::config::{EnvLookup, ProviderAuth, ProviderConfig, ProviderKind, Secret};
use crate::sse::{SseEvent, SseParser};
use anyhow::{Result, anyhow, bail};
use futures_util::{StreamExt, future::BoxFuture};
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::fmt;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

/// Abort a stream if no bytes arrive for this long.
pub const IDLE_TIMEOUT: Duration = Duration::from_secs(180);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Role {
    System,
    User,
    Assistant,
    Tool,
    /// UI-only informational line (never sent to the model).
    Notice,
    /// UI-only error line (never sent to the model).
    Error,
}

impl Role {
    pub fn is_api(self) -> bool {
        matches!(
            self,
            Role::System | Role::User | Role::Assistant | Role::Tool
        )
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ToolCall {
    pub id: String,
    pub name: String,
    /// JSON-encoded arguments object.
    pub arguments: String,
    /// Provider-specific opaque data that must be echoed back (Gemini thought signature).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub signature: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ChatMessage {
    pub role: Role,
    #[serde(default)]
    pub content: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tool_calls: Vec<ToolCall>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_call_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_name: Option<String>,
    /// Attachments not yet folded into `content` (see `fold_attachments`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub attachments: Vec<MsgAttachment>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MsgAttachment {
    pub kind: String,
    pub name: String,
    pub content: String,
}

/// The built-in attachment formatter (the Lua default does the same):
/// a name header and a fenced block whose fence is longer than any
/// backtick run in the content.
pub fn format_attachment(a: &MsgAttachment) -> String {
    let mut longest = 0;
    let mut run = 0;
    for c in a.content.chars() {
        if c == '`' {
            run += 1;
            longest = longest.max(run);
        } else {
            run = 0;
        }
    }
    let fence = "`".repeat(longest.max(2) + 1);
    let body = a.content.strip_suffix('\n').unwrap_or(&a.content);
    format!("[attachment: {}]\n{fence}\n{body}\n{fence}", a.name)
}

/// Append any remaining attachments to their message's content.
pub fn fold_attachments(msgs: &mut [ChatMessage]) {
    for m in msgs {
        for a in std::mem::take(&mut m.attachments) {
            if !m.content.is_empty() {
                m.content.push_str("\n\n");
            }
            m.content.push_str(&format_attachment(&a));
        }
    }
}

impl ChatMessage {
    pub fn new(role: Role, content: impl Into<String>) -> Self {
        Self {
            role,
            content: content.into(),
            tool_calls: vec![],
            tool_call_id: None,
            tool_name: None,
            attachments: vec![],
        }
    }
    pub fn user(c: impl Into<String>) -> Self {
        Self::new(Role::User, c)
    }
    pub fn assistant(c: impl Into<String>) -> Self {
        Self::new(Role::Assistant, c)
    }
    #[cfg(test)]
    pub fn notice(c: impl Into<String>) -> Self {
        Self::new(Role::Notice, c)
    }
    #[cfg(test)]
    pub fn error(c: impl Into<String>) -> Self {
        Self::new(Role::Error, c)
    }
    #[cfg(test)]
    pub fn tool_result(call: &ToolCall, content: impl Into<String>) -> Self {
        Self {
            role: Role::Tool,
            content: content.into(),
            tool_calls: vec![],
            tool_call_id: Some(call.id.clone()),
            tool_name: Some(call.name.clone()),
            attachments: vec![],
        }
    }
}

#[derive(Debug, Clone)]
pub struct ToolSpec {
    pub name: String,
    pub description: String,
    /// JSON Schema for the arguments object.
    pub parameters: serde_json::Value,
}

#[derive(Debug, Clone)]
pub struct ChatRequest {
    pub model: String,
    pub system: Option<String>,
    /// API messages only (see [`prepare_history`]).
    pub messages: Vec<ChatMessage>,
    /// Empty when tools are disabled.
    pub tools: Vec<ToolSpec>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum StreamEvent {
    Text(String),
    ToolCall(ToolCall),
    /// A hosted tool the provider runs on its own servers started (or
    /// reported more about itself). Display only: never a local tool call.
    ServerToolStart(ServerTool),
    /// A hosted server-side tool finished. Display only.
    ServerToolDone(ServerTool),
    Usage {
        input: Option<u64>,
        output: Option<u64>,
    },
}

/// A hosted (server-side) tool call reported by a Responses stream, e.g.
/// `web_search`, `x_search` or xAI `x_keyword_search`. Display only: it is
/// never executed locally and never sent back to the model.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ServerTool {
    /// The provider's item id (or `idx_<output_index>`).
    pub id: String,
    /// Human-friendly name: `web_search`, `x_keyword_search`, ...
    pub name: String,
    /// The raw output item type (`web_search_call`, `custom_tool_call`, ...).
    pub kind: String,
    /// What it searched for / was given (query, input, arguments), if known.
    pub summary: String,
    /// `in_progress`, `completed`, `failed`, ...
    pub status: String,
}

pub type EventFn<'a> = dyn FnMut(StreamEvent) + Send + 'a;

/// A streaming chat backend.
pub trait Provider: Send + Sync {
    /// Stream one model response, invoking `on_event` for every delta.
    fn stream<'a>(
        &'a self,
        req: &'a ChatRequest,
        on_event: &'a mut EventFn<'a>,
    ) -> BoxFuture<'a, Result<()>>;
}

/// Connection details shared by all provider implementations.
#[derive(Clone)]
pub struct Endpoint {
    pub name: String,
    pub base_url: String,
    pub api_key: Option<Secret>,
    pub client: reqwest::Client,
    pub max_tokens: Option<u32>,
    pub temperature: Option<f32>,
    pub stream_usage: bool,
    pub headers: Vec<(String, Secret)>,
    /// Hosted (server-side) tools sent by the Responses provider, e.g.
    /// `x_search` / `web_search`. Normalized: trimmed, non-empty, deduplicated.
    pub server_tools: Vec<String>,
}

impl fmt::Debug for Endpoint {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Endpoint")
            .field("name", &self.name)
            .field("base_url", &self.base_url)
            .field("api_key", &self.api_key.as_ref().map(|_| "***"))
            .finish_non_exhaustive()
    }
}

impl Endpoint {
    pub fn from_config(
        name: &str,
        cfg: &ProviderConfig,
        client: reqwest::Client,
        env: EnvLookup,
    ) -> Self {
        Self {
            name: name.to_string(),
            base_url: cfg.base_url(),
            api_key: cfg.resolve_key(env).0,
            client,
            max_tokens: cfg.max_tokens,
            temperature: cfg.temperature,
            stream_usage: cfg.stream_usage,
            headers: cfg
                .headers
                .iter()
                .map(|(k, v)| (k.clone(), v.clone()))
                .collect(),
            server_tools: normalize_server_tools(&cfg.server_tools),
        }
    }

    /// Scrub the API key from any text that might be shown to the user.
    pub fn redact(&self, s: &str) -> String {
        let mut out = s.to_string();
        if let Some(k) = &self.api_key {
            if k.expose().len() >= 4 {
                out = out.replace(k.expose(), "***");
            }
        }
        for (_, v) in &self.headers {
            if v.expose().len() >= 4 {
                out = out.replace(v.expose(), "***");
            }
        }
        crate::auth::redact_secrets(&out)
    }

    pub fn apply_headers(&self, mut rb: reqwest::RequestBuilder) -> reqwest::RequestBuilder {
        for (k, v) in &self.headers {
            rb = rb.header(k.as_str(), v.expose());
        }
        rb
    }
}

pub fn build_provider_with_auth(
    name: &str,
    cfg: &ProviderConfig,
    client: reqwest::Client,
    env: EnvLookup,
    auth: Option<&crate::auth::AuthManager>,
) -> Arc<dyn Provider> {
    let ep = Endpoint::from_config(name, cfg, client, env);
    if cfg.kind == ProviderKind::OpenaiResponses || cfg.auth != ProviderAuth::ApiKey {
        return Arc::new(responses::Responses::new(
            ep,
            cfg.auth,
            cfg.unofficial,
            cfg.base_url.clone(),
            auth.cloned(),
        ));
    }
    match cfg.kind {
        ProviderKind::OpenaiCompatible => Arc::new(openai::OpenAi::new(ep)),
        ProviderKind::OpenaiResponses => unreachable!(),
        ProviderKind::Anthropic => Arc::new(anthropic::Anthropic::new(ep)),
        ProviderKind::Gemini => Arc::new(gemini::Gemini::new(ep)),
    }
}

/// Trim, drop empty entries and deduplicate (keeping the first occurrence).
pub fn normalize_server_tools(list: &[String]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for t in list {
        let t = t.trim();
        if !t.is_empty() && !out.iter().any(|o| o == t) {
            out.push(t.to_string());
        }
    }
    out
}

/// Generate a unique-enough tool call id for providers that don't supply one.
pub fn synth_call_id() -> String {
    static N: AtomicU64 = AtomicU64::new(0);
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos() as u64)
        .unwrap_or(0);
    format!("call_{:x}{:x}", nanos, N.fetch_add(1, Ordering::Relaxed))
}

fn truncate(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        s.to_string()
    } else {
        let t: String = s.chars().take(max).collect();
        format!("{t}…")
    }
}

/// Pull a human-readable message out of a JSON error body.
pub fn extract_error_message(body: &str) -> Option<String> {
    let v: serde_json::Value = serde_json::from_str(body).ok()?;
    let v = if let Some(first) = v.as_array().and_then(|a| a.first()) {
        first.clone()
    } else {
        v
    };
    let err = v.get("error").unwrap_or(&v);
    if let Some(s) = err.as_str() {
        return Some(s.to_string());
    }
    err.get("message")
        .and_then(|m| m.as_str())
        .map(str::to_string)
}

/// Send a request; map non-2xx responses to a readable, key-redacted error.
pub async fn send_checked(ep: &Endpoint, rb: reqwest::RequestBuilder) -> Result<reqwest::Response> {
    let resp = rb.send().await.map_err(|e| {
        anyhow!(
            "request to '{}' failed: {}",
            ep.name,
            ep.redact(&e.to_string())
        )
    })?;
    let status = resp.status();
    if status.is_success() {
        return Ok(resp);
    }
    let body = resp.text().await.unwrap_or_default();
    let msg = extract_error_message(&body).unwrap_or_else(|| truncate(body.trim(), 600));
    let hint = if (status.as_u16() == 401 || status.as_u16() == 403) && ep.api_key.is_none() {
        " (no API key configured for this provider)"
    } else {
        ""
    };
    bail!(
        "'{}' returned HTTP {}: {}{}",
        ep.name,
        status.as_u16(),
        ep.redact(&msg),
        hint
    )
}

/// Drive an SSE response, calling `on` per event. `on` returns `Ok(true)` to stop.
pub async fn read_sse<F>(resp: reqwest::Response, mut on: F) -> Result<()>
where
    F: FnMut(SseEvent) -> Result<bool> + Send,
{
    let mut parser = SseParser::new();
    let mut stream = resp.bytes_stream();
    loop {
        let next = tokio::time::timeout(IDLE_TIMEOUT, stream.next())
            .await
            .map_err(|_| anyhow!("stream stalled: no data for {}s", IDLE_TIMEOUT.as_secs()))?;
        match next {
            None => break,
            Some(chunk) => {
                let chunk = chunk.map_err(|e| anyhow!("stream interrupted: {e}"))?;
                for ev in parser.push(&chunk) {
                    if on(ev)? {
                        return Ok(());
                    }
                }
            }
        }
    }
    if let Some(ev) = parser.finish() {
        on(ev)?;
    }
    Ok(())
}

/// Turn the transcript into the message list sent to the API:
/// drops UI-only messages, removes dangling tool calls/results (e.g. after a
/// cancelled turn), and when tools are off flattens tool traffic into text.
pub fn prepare_history(messages: &[ChatMessage], tools_enabled: bool) -> Vec<ChatMessage> {
    let api: Vec<&ChatMessage> = messages.iter().filter(|m| m.role.is_api()).collect();
    let result_ids: HashSet<&str> = api
        .iter()
        .filter(|m| m.role == Role::Tool)
        .filter_map(|m| m.tool_call_id.as_deref())
        .collect();
    let call_ids: HashSet<&str> = api
        .iter()
        .flat_map(|m| m.tool_calls.iter().map(|c| c.id.as_str()))
        .collect();
    let mut out = Vec::with_capacity(api.len());
    for m in api {
        match m.role {
            Role::Assistant => {
                let mut m = m.clone();
                if tools_enabled {
                    m.tool_calls.retain(|c| result_ids.contains(c.id.as_str()));
                } else {
                    m.tool_calls.clear();
                }
                if m.content.trim().is_empty() && m.tool_calls.is_empty() {
                    continue;
                }
                out.push(m);
            }
            Role::Tool => {
                let id = m.tool_call_id.as_deref().unwrap_or("");
                if !call_ids.contains(id) {
                    continue;
                }
                if tools_enabled {
                    out.push(m.clone());
                } else {
                    out.push(ChatMessage::user(format!(
                        "[earlier result of tool {}]\n{}",
                        m.tool_name.as_deref().unwrap_or("?"),
                        m.content
                    )));
                }
            }
            _ => out.push(m.clone()),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn call(id: &str) -> ToolCall {
        ToolCall {
            id: id.into(),
            name: "web_search".into(),
            arguments: "{}".into(),
            signature: None,
        }
    }

    #[test]
    fn history_drops_ui_and_dangling_tool_calls() {
        let mut a1 = ChatMessage::assistant("");
        a1.tool_calls = vec![call("c1"), call("c2")];
        let msgs = vec![
            ChatMessage::notice("switched model"),
            ChatMessage::user("hi"),
            a1,
            ChatMessage::tool_result(&call("c1"), "r1"),
            ChatMessage::tool_result(&call("zz"), "orphan"),
            ChatMessage::error("boom"),
        ];
        let h = prepare_history(&msgs, true);
        assert_eq!(h.len(), 3);
        assert_eq!(h[1].tool_calls.len(), 1); // c2 had no result
        assert_eq!(h[2].tool_call_id.as_deref(), Some("c1"));
    }

    #[test]
    fn history_flattens_when_tools_off() {
        let mut a1 = ChatMessage::assistant("");
        a1.tool_calls = vec![call("c1")];
        let msgs = vec![
            ChatMessage::user("hi"),
            a1,
            ChatMessage::tool_result(&call("c1"), "r1"),
        ];
        let h = prepare_history(&msgs, false);
        assert_eq!(h.len(), 2);
        assert_eq!(h[1].role, Role::User);
        assert!(h[1].content.contains("r1"));
        assert!(h.iter().all(|m| m.tool_calls.is_empty()));
    }

    #[test]
    fn error_message_extraction() {
        assert_eq!(
            extract_error_message(r#"{"error":{"message":"bad key","type":"x"}}"#).as_deref(),
            Some("bad key")
        );
        assert_eq!(
            extract_error_message(r#"[{"error":{"code":400,"message":"gem err"}}]"#).as_deref(),
            Some("gem err")
        );
        assert_eq!(extract_error_message("not json"), None);
    }

    #[test]
    fn redacts_keys() {
        let ep = Endpoint {
            name: "x".into(),
            base_url: "http://h".into(),
            api_key: Some(Secret::new("sk-supersecret")),
            client: reqwest::Client::new(),
            max_tokens: None,
            temperature: None,
            stream_usage: true,
            headers: vec![],
            server_tools: vec![],
        };
        assert_eq!(ep.redact("key sk-supersecret bad"), "key *** bad");
        assert!(!format!("{ep:?}").contains("supersecret"));
    }
}
