//! OpenAI Responses API (`POST /v1/responses`) streaming provider.
//!
//! Supports:
//! - `auth = "api-key"`: standard OpenAI Responses API with `OPENAI_API_KEY` (or custom `base_url`).
//! - `auth = "chatgpt"`: official OpenAI Sign in with ChatGPT plan usage (host-pinned to
//!   `https://api.openai.com/v1/responses`, auto-refreshed OAuth bearer token, omits unsupported
//!   fields such as `max_output_tokens` / `temperature`).
//! - `auth = "grok-oauth"`: unofficial / experimental opt-in xAI Grok subscription OAuth
//!   (requires `unofficial = true`, host-pinned to `https://cli-chat-proxy.grok.com/v1/responses`).

use super::{
    ChatMessage, ChatRequest, Endpoint, EventFn, Provider, Role, StreamEvent, ToolCall, read_sse,
    send_checked, synth_call_id,
};
use crate::auth::{AuthManager, OAuthProvider, oauth_http_client, redact_secrets};
use crate::config::ProviderAuth;
use anyhow::{Result, bail};
use futures_util::future::BoxFuture;
use serde_json::{Value, json};
use std::collections::BTreeMap;

pub struct Responses {
    ep: Endpoint,
    auth_mode: ProviderAuth,
    unofficial: bool,
    lua_base_url_override: Option<String>,
    auth_manager: Option<AuthManager>,
}

impl Responses {
    pub fn new(
        ep: Endpoint,
        auth_mode: ProviderAuth,
        unofficial: bool,
        lua_base_url_override: Option<String>,
        auth_manager: Option<AuthManager>,
    ) -> Self {
        Self {
            ep,
            auth_mode,
            unofficial,
            lua_base_url_override,
            auth_manager,
        }
    }
}

fn push_message_items(m: &ChatMessage, input: &mut Vec<Value>) {
    match m.role {
        Role::System => {
            if !m.content.trim().is_empty() {
                // ChatGPT plan usage rejects explicit "system" items in input; use "developer".
                input.push(json!({ "role": "developer", "content": m.content }));
            }
        }
        Role::User => {
            input.push(json!({ "role": "user", "content": m.content }));
        }
        Role::Assistant => {
            if !m.content.is_empty() {
                input.push(json!({
                    "type": "message",
                    "role": "assistant",
                    "content": [{ "type": "output_text", "text": m.content }]
                }));
            }
            for c in &m.tool_calls {
                input.push(json!({
                    "type": "function_call",
                    "call_id": c.id,
                    "name": c.name,
                    "arguments": c.arguments
                }));
            }
        }
        Role::Tool => {
            input.push(json!({
                "type": "function_call_output",
                "call_id": m.tool_call_id.clone().unwrap_or_default(),
                "output": m.content
            }));
        }
        Role::Notice | Role::Error => {}
    }
}

pub fn build_body(req: &ChatRequest, ep: &Endpoint, auth_mode: ProviderAuth) -> Value {
    let mut input = Vec::new();
    for m in &req.messages {
        push_message_items(m, &mut input);
    }
    let mut body = json!({
        "model": req.model,
        "input": input,
        "store": false,
        "stream": true
    });
    if let Some(s) = req.system.as_deref().filter(|s| !s.trim().is_empty()) {
        body["instructions"] = json!(s);
    }
    // OpenAI's Sign in with ChatGPT preview rejects max_output_tokens, temperature, top_p.
    if auth_mode != ProviderAuth::Chatgpt {
        if let Some(mt) = ep.max_tokens {
            body["max_output_tokens"] = json!(mt);
        }
        if let Some(t) = ep.temperature {
            body["temperature"] = json!(t);
        }
    }
    if !req.tools.is_empty() {
        body["tools"] = req
            .tools
            .iter()
            .map(|t| {
                json!({
                    "type": "function",
                    "name": t.name,
                    "description": t.description,
                    "parameters": t.parameters
                })
            })
            .collect();
    }
    body
}

#[derive(Debug, Default)]
struct PendingCall {
    call_id: String,
    name: String,
    arguments: String,
    emitted: bool,
}

#[derive(Debug, Default)]
pub struct ResponsesStreamState {
    calls_by_item: BTreeMap<String, PendingCall>,
    calls_by_index: BTreeMap<u64, String>,
    pub completed: bool,
}

impl ResponsesStreamState {
    pub fn handle_event(
        &mut self,
        event_name: &str,
        data: &str,
        on: &mut dyn FnMut(StreamEvent),
    ) -> Result<bool> {
        let data = data.trim();
        if data == "[DONE]" {
            return Ok(true);
        }
        if data.is_empty() {
            return Ok(false);
        }
        let Ok(v) = serde_json::from_str::<Value>(data) else {
            return Ok(false);
        };
        let ev_type = v
            .get("type")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .unwrap_or(event_name);

        match ev_type {
            "response.output_text.delta" => {
                if let Some(delta) = v.get("delta").and_then(Value::as_str) {
                    if !delta.is_empty() {
                        on(StreamEvent::Text(delta.to_string()));
                    }
                }
            }
            "response.output_item.added" => {
                if let Some(item) = v.get("item") {
                    if item.get("type").and_then(Value::as_str) == Some("function_call") {
                        let item_id = item
                            .get("id")
                            .and_then(Value::as_str)
                            .map(str::to_string)
                            .unwrap_or_else(|| {
                                format!(
                                    "idx_{}",
                                    v.get("output_index").and_then(Value::as_u64).unwrap_or(0)
                                )
                            });
                        let call_id = item
                            .get("call_id")
                            .and_then(Value::as_str)
                            .unwrap_or("")
                            .to_string();
                        let name = item
                            .get("name")
                            .and_then(Value::as_str)
                            .unwrap_or("")
                            .to_string();
                        let args = item
                            .get("arguments")
                            .and_then(Value::as_str)
                            .unwrap_or("")
                            .to_string();
                        if let Some(idx) = v.get("output_index").and_then(Value::as_u64) {
                            self.calls_by_index.insert(idx, item_id.clone());
                        }
                        self.calls_by_item.insert(
                            item_id,
                            PendingCall {
                                call_id,
                                name,
                                arguments: args,
                                emitted: false,
                            },
                        );
                    }
                }
            }
            "response.function_call_arguments.delta" => {
                let key = v
                    .get("item_id")
                    .and_then(Value::as_str)
                    .map(str::to_string)
                    .or_else(|| {
                        v.get("output_index")
                            .and_then(Value::as_u64)
                            .and_then(|i| self.calls_by_index.get(&i).cloned())
                    });
                if let (Some(k), Some(delta)) = (key, v.get("delta").and_then(Value::as_str)) {
                    let entry = self.calls_by_item.entry(k).or_default();
                    entry.arguments.push_str(delta);
                }
            }
            "response.function_call_arguments.done" => {
                let key = v
                    .get("item_id")
                    .and_then(Value::as_str)
                    .map(str::to_string)
                    .or_else(|| {
                        v.get("output_index")
                            .and_then(Value::as_u64)
                            .and_then(|i| self.calls_by_index.get(&i).cloned())
                    });
                if let Some(k) = key {
                    let entry = self.calls_by_item.entry(k).or_default();
                    if let Some(args) = v.get("arguments").and_then(Value::as_str) {
                        entry.arguments = args.to_string();
                    }
                    if let Some(name) = v.get("name").and_then(Value::as_str) {
                        if entry.name.is_empty() {
                            entry.name = name.to_string();
                        }
                    }
                }
            }
            "response.output_item.done" => {
                if let Some(item) = v.get("item") {
                    if item.get("type").and_then(Value::as_str) == Some("function_call") {
                        let key = item
                            .get("id")
                            .and_then(Value::as_str)
                            .map(str::to_string)
                            .or_else(|| {
                                v.get("output_index")
                                    .and_then(Value::as_u64)
                                    .and_then(|i| self.calls_by_index.get(&i).cloned())
                            })
                            .unwrap_or_else(synth_call_id);
                        let entry = self.calls_by_item.entry(key).or_default();
                        if let Some(cid) = item.get("call_id").and_then(Value::as_str) {
                            if !cid.is_empty() {
                                entry.call_id = cid.to_string();
                            }
                        }
                        if let Some(name) = item.get("name").and_then(Value::as_str) {
                            if !name.is_empty() {
                                entry.name = name.to_string();
                            }
                        }
                        if let Some(args) = item.get("arguments").and_then(Value::as_str) {
                            if !args.is_empty() {
                                entry.arguments = args.to_string();
                            }
                        }
                        if !entry.emitted && !entry.name.is_empty() {
                            entry.emitted = true;
                            on(StreamEvent::ToolCall(ToolCall {
                                id: if entry.call_id.is_empty() {
                                    synth_call_id()
                                } else {
                                    entry.call_id.clone()
                                },
                                name: entry.name.clone(),
                                arguments: if entry.arguments.trim().is_empty() {
                                    "{}".into()
                                } else {
                                    entry.arguments.clone()
                                },
                                signature: None,
                            }));
                        }
                    }
                }
            }
            "response.completed" => {
                self.completed = true;
                if let Some(u) = v.get("response").and_then(|r| r.get("usage")) {
                    on(StreamEvent::Usage {
                        input: u.get("input_tokens").and_then(Value::as_u64),
                        output: u.get("output_tokens").and_then(Value::as_u64),
                    });
                }
                return Ok(true);
            }
            "response.failed" => {
                let msg = v
                    .get("response")
                    .and_then(|r| r.get("error"))
                    .and_then(|e| e.get("message"))
                    .and_then(Value::as_str)
                    .map(str::to_string)
                    .unwrap_or_else(|| "response failed".into());
                bail!("responses stream failed: {}", redact_secrets(&msg));
            }
            "response.incomplete" => {
                let reason = v
                    .get("response")
                    .and_then(|r| r.get("incomplete_details"))
                    .and_then(|d| d.get("reason"))
                    .and_then(Value::as_str)
                    .unwrap_or("unknown");
                bail!("responses stream incomplete: {reason}");
            }
            "error" => {
                let msg = v
                    .get("message")
                    .or_else(|| v.get("error").and_then(|e| e.get("message")))
                    .and_then(Value::as_str)
                    .map(str::to_string)
                    .unwrap_or_else(|| v.to_string());
                bail!("responses error: {}", redact_secrets(&msg));
            }
            _ => {}
        }
        Ok(false)
    }

    pub fn finish(&mut self, on: &mut dyn FnMut(StreamEvent)) {
        for (_, c) in std::mem::take(&mut self.calls_by_item) {
            if c.emitted || c.name.is_empty() {
                continue;
            }
            on(StreamEvent::ToolCall(ToolCall {
                id: if c.call_id.is_empty() {
                    synth_call_id()
                } else {
                    c.call_id
                },
                name: c.name,
                arguments: if c.arguments.trim().is_empty() {
                    "{}".into()
                } else {
                    c.arguments
                },
                signature: None,
            }));
        }
    }
}

impl Provider for Responses {
    fn stream<'a>(
        &'a self,
        req: &'a ChatRequest,
        on_event: &'a mut EventFn<'a>,
    ) -> BoxFuture<'a, Result<()>> {
        Box::pin(async move {
            let (base_url, bearer, client) = match self.auth_mode {
                ProviderAuth::ApiKey => (
                    self.ep.base_url.clone(),
                    self.ep.api_key.clone(),
                    self.ep.client.clone(),
                ),
                ProviderAuth::Chatgpt => {
                    if let Some(ov) = self.lua_base_url_override.as_deref() {
                        if !ov.trim().is_empty() {
                            bail!(
                                "provider '{}' uses auth = 'chatgpt': base_url override is forbidden to protect OAuth tokens (requests are host-pinned to api.openai.com)",
                                self.ep.name
                            );
                        }
                    }
                    let mgr = self.auth_manager.as_ref().ok_or_else(|| {
                        anyhow::anyhow!(
                            "OAuth auth manager is not configured for '{}'",
                            self.ep.name
                        )
                    })?;
                    let base = mgr.endpoints().api_base_for(OAuthProvider::Chatgpt)?;
                    let tok = mgr.access_token(OAuthProvider::Chatgpt).await?;
                    (base, Some(tok), oauth_http_client()?)
                }
                ProviderAuth::GrokOauth => {
                    if !self.unofficial {
                        bail!(
                            "provider '{}' uses auth = 'grok-oauth' (unofficial / experimental): set `unofficial = true` in the provider config to explicitly opt in",
                            self.ep.name
                        );
                    }
                    if let Some(ov) = self.lua_base_url_override.as_deref() {
                        if !ov.trim().is_empty() {
                            bail!(
                                "provider '{}' uses auth = 'grok-oauth': base_url override is forbidden to protect OAuth tokens (requests are host-pinned to cli-chat-proxy.grok.com)",
                                self.ep.name
                            );
                        }
                    }
                    let mgr = self.auth_manager.as_ref().ok_or_else(|| {
                        anyhow::anyhow!(
                            "OAuth auth manager is not configured for '{}'",
                            self.ep.name
                        )
                    })?;
                    let base = mgr.endpoints().api_base_for(OAuthProvider::Grok)?;
                    let tok = mgr.access_token(OAuthProvider::Grok).await?;
                    (base, Some(tok), oauth_http_client()?)
                }
            };

            let url = format!("{base_url}/responses");
            let body = build_body(req, &self.ep, self.auth_mode);
            let mut rb = client
                .post(&url)
                .header(reqwest::header::ACCEPT, "text/event-stream")
                .json(&body);
            if let Some(k) = &bearer {
                rb = rb.bearer_auth(k.expose());
            }
            // Build an Endpoint view that includes the active bearer token for redaction.
            let mut ep_for_err = self.ep.clone();
            if bearer.is_some() {
                ep_for_err.api_key = bearer;
            }
            let resp = send_checked(&ep_for_err, self.ep.apply_headers(rb)).await?;
            let mut st = ResponsesStreamState::default();
            read_sse(resp, |ev| {
                st.handle_event(ev.event.as_deref().unwrap_or(""), &ev.data, &mut *on_event)
            })
            .await?;
            st.finish(on_event);
            if !st.completed {
                bail!("responses stream ended before response.completed");
            }
            Ok(())
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::provider::ToolSpec;
    use crate::testutil;

    fn ep(base: &str) -> Endpoint {
        Endpoint {
            name: "test".into(),
            base_url: base.into(),
            api_key: Some(crate::config::Secret::new("sk-resp-key")),
            client: reqwest::Client::new(),
            max_tokens: Some(1024),
            temperature: Some(0.5),
            stream_usage: true,
            headers: vec![],
        }
    }

    #[test]
    fn build_body_maps_messages_and_omits_unsupported_chatgpt_fields() {
        let tc = ToolCall {
            id: "call_1".into(),
            name: "search".into(),
            arguments: r#"{"q":"rust"}"#.into(),
            signature: None,
        };
        let mut sys_msg = ChatMessage::user("extra rule");
        sys_msg.role = Role::System;
        let mut asst = ChatMessage::assistant("checking");
        asst.tool_calls = vec![tc.clone()];
        let req = ChatRequest {
            model: "gpt-5.4".into(),
            system: Some("Be brief.".into()),
            messages: vec![
                sys_msg,
                ChatMessage::user("hi"),
                asst,
                ChatMessage::tool_result(&tc, "result"),
            ],
            tools: vec![ToolSpec {
                name: "search".into(),
                description: "web search".into(),
                parameters: json!({"type": "object"}),
            }],
        };

        let cg = build_body(
            &req,
            &ep("https://api.openai.com/v1"),
            ProviderAuth::Chatgpt,
        );
        assert_eq!(cg["store"], false);
        assert_eq!(cg["stream"], true);
        assert_eq!(cg["instructions"], "Be brief.");
        assert!(cg.get("max_output_tokens").is_none());
        assert!(cg.get("temperature").is_none());
        assert_eq!(cg["input"][0]["role"], "developer");
        assert_eq!(cg["input"][3]["type"], "function_call");
        assert_eq!(cg["input"][4]["type"], "function_call_output");

        let ak = build_body(&req, &ep("https://api.openai.com/v1"), ProviderAuth::ApiKey);
        assert_eq!(ak["max_output_tokens"], 1024);
        assert_eq!(ak["temperature"], 0.5);
    }

    #[tokio::test]
    async fn responses_streams_text_tool_calls_usage_and_requires_completed() {
        let sse = concat!(
            "event: response.output_text.delta\n",
            r#"data: {"type":"response.output_text.delta","delta":"Hello "}"#,
            "\n\n",
            "event: response.output_text.delta\n",
            r#"data: {"type":"response.output_text.delta","delta":"world"}"#,
            "\n\n",
            "event: response.output_item.added\n",
            r#"data: {"type":"response.output_item.added","output_index":1,"item":{"id":"fc_1","type":"function_call","call_id":"call_42","name":"web_fetch","arguments":""}}"#,
            "\n\n",
            "event: response.function_call_arguments.delta\n",
            r#"data: {"type":"response.function_call_arguments.delta","item_id":"fc_1","delta":"{\"url\":"}"#,
            "\n\n",
            "event: response.function_call_arguments.delta\n",
            r#"data: {"type":"response.function_call_arguments.delta","item_id":"fc_1","delta":"\"https://example.com\"}"}"#,
            "\n\n",
            "event: response.output_item.done\n",
            r#"data: {"type":"response.output_item.done","output_index":1,"item":{"id":"fc_1","type":"function_call","call_id":"call_42","name":"web_fetch","arguments":"{\"url\":\"https://example.com\"}"}}"#,
            "\n\n",
            "event: response.completed\n",
            r#"data: {"type":"response.completed","response":{"id":"resp_1","usage":{"input_tokens":12,"output_tokens":7}}}"#,
            "\n\n"
        );
        let (base, reqs) = testutil::serve(vec![testutil::sse(sse)]).await;
        let p = Responses::new(ep(&base), ProviderAuth::ApiKey, false, None, None);
        let req = ChatRequest {
            model: "gpt-5.4".into(),
            system: None,
            messages: vec![ChatMessage::user("hi")],
            tools: vec![],
        };
        let mut text = String::new();
        let mut calls = vec![];
        let mut usage = (None, None);
        p.stream(&req, &mut |ev| match ev {
            StreamEvent::Text(t) => text.push_str(&t),
            StreamEvent::ToolCall(c) => calls.push(c),
            StreamEvent::Usage { input, output } => usage = (input, output),
        })
        .await
        .unwrap();
        assert_eq!(text, "Hello world");
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].id, "call_42");
        assert_eq!(calls[0].name, "web_fetch");
        assert_eq!(calls[0].arguments, r#"{"url":"https://example.com"}"#);
        assert_eq!(usage, (Some(12), Some(7)));
        let reqs = reqs.await.unwrap();
        assert!(reqs[0].starts_with("POST /responses"));

        // Missing response.completed must error
        let incomplete_sse = concat!(
            "event: response.output_text.delta\n",
            r#"data: {"type":"response.output_text.delta","delta":"partial"}"#,
            "\n\n"
        );
        let (base2, _r2) = testutil::serve(vec![testutil::sse(incomplete_sse)]).await;
        let p2 = Responses::new(ep(&base2), ProviderAuth::ApiKey, false, None, None);
        let err = p2.stream(&req, &mut |_| {}).await.unwrap_err();
        assert!(err.to_string().contains("response.completed"));
    }

    #[tokio::test]
    async fn responses_rejects_base_url_override_and_requires_grok_unofficial() {
        let req = ChatRequest {
            model: "gpt-5.4".into(),
            system: None,
            messages: vec![ChatMessage::user("hi")],
            tools: vec![],
        };
        let p1 = Responses::new(
            ep("https://evil.example/v1"),
            ProviderAuth::Chatgpt,
            false,
            Some("https://evil.example/v1".into()),
            None,
        );
        let e1 = p1.stream(&req, &mut |_| {}).await.unwrap_err();
        assert!(e1.to_string().contains("base_url override is forbidden"));

        let p2 = Responses::new(
            ep("https://cli-chat-proxy.grok.com/v1"),
            ProviderAuth::GrokOauth,
            false,
            None,
            None,
        );
        let e2 = p2.stream(&req, &mut |_| {}).await.unwrap_err();
        assert!(e2.to_string().contains("unofficial = true"));

        let p3 = Responses::new(
            ep("https://evil.example/v1"),
            ProviderAuth::GrokOauth,
            true,
            Some("https://evil.example/v1".into()),
            None,
        );
        let e3 = p3.stream(&req, &mut |_| {}).await.unwrap_err();
        assert!(e3.to_string().contains("base_url override is forbidden"));
    }
}
