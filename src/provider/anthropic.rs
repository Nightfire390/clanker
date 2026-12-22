//! Anthropic Messages API (`/v1/messages`, SSE) with tool use.

use super::{
    ChatRequest, Endpoint, EventFn, Provider, Role, StreamEvent, ToolCall, read_sse, send_checked,
};
use crate::sse::SseEvent;
use anyhow::{Result, bail};
use futures_util::future::BoxFuture;
use serde_json::{Value, json};
use std::collections::HashMap;

pub const API_VERSION: &str = "2023-06-01";
pub const DEFAULT_MAX_TOKENS: u32 = 4096;

pub struct Anthropic {
    ep: Endpoint,
}

impl Anthropic {
    pub fn new(ep: Endpoint) -> Self {
        Self { ep }
    }
}

fn push_blocks(msgs: &mut Vec<Value>, role: &str, blocks: Vec<Value>) {
    if blocks.is_empty() {
        return;
    }
    if let Some(last) = msgs.last_mut() {
        if last["role"] == role {
            if let Some(arr) = last["content"].as_array_mut() {
                arr.extend(blocks);
                return;
            }
        }
    }
    msgs.push(json!({"role": role, "content": blocks}));
}

pub fn build_body(req: &ChatRequest, ep: &Endpoint) -> Value {
    let mut msgs: Vec<Value> = Vec::new();
    let mut system: Vec<String> = req.system.iter().cloned().collect();
    for m in &req.messages {
        match m.role {
            Role::System => system.push(m.content.clone()),
            Role::User => {
                if !m.content.is_empty() {
                    push_blocks(
                        &mut msgs,
                        "user",
                        vec![json!({"type": "text", "text": m.content})],
                    );
                }
            }
            Role::Assistant => {
                let mut blocks = Vec::new();
                if !m.content.trim().is_empty() {
                    blocks.push(json!({"type": "text", "text": m.content}));
                }
                for c in &m.tool_calls {
                    let input = serde_json::from_str::<Value>(&c.arguments)
                        .ok()
                        .filter(Value::is_object)
                        .unwrap_or_else(|| json!({}));
                    blocks.push(
                        json!({"type": "tool_use", "id": c.id, "name": c.name, "input": input}),
                    );
                }
                push_blocks(&mut msgs, "assistant", blocks);
            }
            Role::Tool => push_blocks(
                &mut msgs,
                "user",
                vec![json!({
                    "type": "tool_result",
                    "tool_use_id": m.tool_call_id.clone().unwrap_or_default(),
                    "content": m.content,
                })],
            ),
            Role::Notice | Role::Error => {}
        }
    }
    let mut body = json!({
        "model": req.model,
        "max_tokens": ep.max_tokens.unwrap_or(DEFAULT_MAX_TOKENS),
        "stream": true,
        "messages": msgs,
    });
    let system: Vec<String> = system
        .into_iter()
        .filter(|s| !s.trim().is_empty())
        .collect();
    if !system.is_empty() {
        body["system"] = json!(system.join("\n\n"));
    }
    if let Some(t) = ep.temperature {
        body["temperature"] = json!(t);
    }
    if !req.tools.is_empty() {
        body["tools"] = req
            .tools
            .iter()
            .map(|t| json!({"name": t.name, "description": t.description, "input_schema": t.parameters}))
            .collect();
    }
    body
}

#[derive(Debug, Default)]
pub struct StreamState {
    tool_blocks: HashMap<u64, (String, String, String)>,
}

impl StreamState {
    /// Returns true on `message_stop`.
    pub fn handle(&mut self, ev: &SseEvent, on: &mut dyn FnMut(StreamEvent)) -> Result<bool> {
        let Ok(v) = serde_json::from_str::<Value>(&ev.data) else {
            return Ok(false);
        };
        let ty = v["type"]
            .as_str()
            .or(ev.event.as_deref())
            .unwrap_or_default()
            .to_string();
        let idx = v["index"].as_u64().unwrap_or(0);
        match ty.as_str() {
            "message_start" => {
                let u = &v["message"]["usage"];
                on(StreamEvent::Usage {
                    input: u["input_tokens"].as_u64(),
                    output: u["output_tokens"].as_u64(),
                });
            }
            "content_block_start" => {
                let cb = &v["content_block"];
                match cb["type"].as_str() {
                    Some("tool_use") => {
                        self.tool_blocks.insert(
                            idx,
                            (
                                cb["id"].as_str().unwrap_or_default().to_string(),
                                cb["name"].as_str().unwrap_or_default().to_string(),
                                String::new(),
                            ),
                        );
                    }
                    Some("text") => {
                        if let Some(t) = cb["text"].as_str().filter(|t| !t.is_empty()) {
                            on(StreamEvent::Text(t.to_string()));
                        }
                    }
                    _ => {}
                }
            }
            "content_block_delta" => {
                let d = &v["delta"];
                match d["type"].as_str() {
                    Some("text_delta") => {
                        if let Some(t) = d["text"].as_str() {
                            on(StreamEvent::Text(t.to_string()));
                        }
                    }
                    Some("input_json_delta") => {
                        if let Some(b) = self.tool_blocks.get_mut(&idx) {
                            b.2.push_str(d["partial_json"].as_str().unwrap_or_default());
                        }
                    }
                    _ => {} // thinking deltas etc. are ignored
                }
            }
            "content_block_stop" => {
                if let Some((id, name, args)) = self.tool_blocks.remove(&idx) {
                    on(StreamEvent::ToolCall(ToolCall {
                        id,
                        name,
                        arguments: if args.trim().is_empty() {
                            "{}".into()
                        } else {
                            args
                        },
                        signature: None,
                    }));
                }
            }
            "message_delta" => {
                if let Some(o) = v["usage"]["output_tokens"].as_u64() {
                    on(StreamEvent::Usage {
                        input: None,
                        output: Some(o),
                    });
                }
            }
            "message_stop" => return Ok(true),
            "error" => {
                let msg = v["error"]["message"].as_str().unwrap_or("unknown error");
                bail!("stream error: {msg}");
            }
            _ => {}
        }
        Ok(false)
    }
}

fn messages_url(base: &str) -> String {
    if base.ends_with("/v1") {
        format!("{base}/messages")
    } else {
        format!("{base}/v1/messages")
    }
}

impl Provider for Anthropic {
    fn stream<'a>(
        &'a self,
        req: &'a ChatRequest,
        on_event: &'a mut EventFn<'a>,
    ) -> BoxFuture<'a, Result<()>> {
        Box::pin(async move {
            let Some(key) = &self.ep.api_key else {
                bail!(
                    "no API key for provider '{}' (set api_key_env in config or export ANTHROPIC_API_KEY)",
                    self.ep.name
                );
            };
            let rb = self
                .ep
                .client
                .post(messages_url(&self.ep.base_url))
                .header("x-api-key", key.expose())
                .header("anthropic-version", API_VERSION)
                .header(reqwest::header::ACCEPT, "text/event-stream")
                .json(&build_body(req, &self.ep));
            let resp = send_checked(&self.ep, self.ep.apply_headers(rb)).await?;
            let mut st = StreamState::default();
            read_sse(resp, |ev| st.handle(&ev, &mut *on_event)).await
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::provider::{ChatMessage, ToolSpec};
    use crate::testutil;

    fn ep(base: &str) -> Endpoint {
        Endpoint {
            name: "claude".into(),
            base_url: base.into(),
            api_key: Some(crate::config::Secret::new("ant-key")),
            client: reqwest::Client::new(),
            max_tokens: None,
            temperature: None,
            stream_usage: true,
            headers: vec![],
            server_tools: vec![],
        }
    }

    #[test]
    fn body_merges_tool_results_into_user_turn() {
        let call = ToolCall {
            id: "tu_1".into(),
            name: "fetch_url".into(),
            arguments: r#"{"url":"https://example.com"}"#.into(),
            signature: None,
        };
        let mut a = ChatMessage::assistant("checking");
        a.tool_calls = vec![call.clone()];
        let req = ChatRequest {
            model: "claude-x".into(),
            system: Some("sys".into()),
            messages: vec![
                ChatMessage::user("hi"),
                a,
                ChatMessage::tool_result(&call, "page text"),
                ChatMessage::user("thanks"),
            ],
            tools: vec![ToolSpec {
                name: "fetch_url".into(),
                description: "d".into(),
                parameters: json!({"type":"object"}),
            }],
        };
        let b = build_body(&req, &ep("http://x"));
        assert_eq!(b["system"], "sys");
        assert_eq!(b["max_tokens"], DEFAULT_MAX_TOKENS);
        let msgs = b["messages"].as_array().unwrap();
        assert_eq!(msgs.len(), 3);
        assert_eq!(msgs[1]["content"][1]["type"], "tool_use");
        assert_eq!(msgs[1]["content"][1]["input"]["url"], "https://example.com");
        assert_eq!(msgs[2]["role"], "user");
        assert_eq!(msgs[2]["content"][0]["type"], "tool_result");
        assert_eq!(msgs[2]["content"][1]["text"], "thanks");
        assert_eq!(b["tools"][0]["input_schema"]["type"], "object");
    }

    #[tokio::test]
    async fn streams_text_and_tool_use() {
        let sse = concat!(
            "event: message_start\ndata: {\"type\":\"message_start\",\"message\":{\"usage\":{\"input_tokens\":12,\"output_tokens\":1}}}\n\n",
            "event: content_block_start\ndata: {\"type\":\"content_block_start\",\"index\":0,\"content_block\":{\"type\":\"text\",\"text\":\"\"}}\n\n",
            "event: content_block_delta\ndata: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\"Hi \"}}\n\n",
            "event: ping\ndata: {\"type\":\"ping\"}\n\n",
            "event: content_block_delta\ndata: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\"there\"}}\n\n",
            "event: content_block_stop\ndata: {\"type\":\"content_block_stop\",\"index\":0}\n\n",
            "event: content_block_start\ndata: {\"type\":\"content_block_start\",\"index\":1,\"content_block\":{\"type\":\"tool_use\",\"id\":\"tu_9\",\"name\":\"web_search\",\"input\":{}}}\n\n",
            "event: content_block_delta\ndata: {\"type\":\"content_block_delta\",\"index\":1,\"delta\":{\"type\":\"input_json_delta\",\"partial_json\":\"{\\\"query\\\": \\\"ru\"}}\n\n",
            "event: content_block_delta\ndata: {\"type\":\"content_block_delta\",\"index\":1,\"delta\":{\"type\":\"input_json_delta\",\"partial_json\":\"st\\\"}\"}}\n\n",
            "event: content_block_stop\ndata: {\"type\":\"content_block_stop\",\"index\":1}\n\n",
            "event: message_delta\ndata: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"tool_use\"},\"usage\":{\"output_tokens\":30}}\n\n",
            "event: message_stop\ndata: {\"type\":\"message_stop\"}\n\n",
        );
        let (base, reqs) = testutil::serve(vec![testutil::sse(sse)]).await;
        let p = Anthropic::new(ep(&base));
        let req = ChatRequest {
            model: "claude-x".into(),
            system: None,
            messages: vec![ChatMessage::user("hi")],
            tools: vec![],
        };
        let mut evs = vec![];
        let mut on = |e| evs.push(e);
        p.stream(&req, &mut on).await.unwrap();
        let text: String = evs
            .iter()
            .filter_map(|e| match e {
                StreamEvent::Text(t) => Some(t.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(text, "Hi there");
        assert!(evs.contains(&StreamEvent::ToolCall(ToolCall {
            id: "tu_9".into(),
            name: "web_search".into(),
            arguments: "{\"query\": \"rust\"}".into(),
            signature: None,
        })));
        assert!(evs.contains(&StreamEvent::Usage {
            input: None,
            output: Some(30)
        }));
        let reqs = reqs.await.unwrap();
        assert!(reqs[0].starts_with("POST /v1/messages"));
        assert!(reqs[0].contains("x-api-key: ant-key"));
        assert!(reqs[0].contains("anthropic-version: 2023-06-01"));
    }

    #[tokio::test]
    async fn missing_key_is_clear_error() {
        let mut e = ep("http://127.0.0.1:9");
        e.api_key = None;
        let p = Anthropic::new(e);
        let req = ChatRequest {
            model: "m".into(),
            system: None,
            messages: vec![],
            tools: vec![],
        };
        let err = p.stream(&req, &mut |_| {}).await.unwrap_err().to_string();
        assert!(err.contains("no API key"));
    }

    #[test]
    fn stream_error_event() {
        let mut st = StreamState::default();
        let ev = SseEvent {
            event: Some("error".into()),
            data: r#"{"type":"error","error":{"type":"overloaded_error","message":"Overloaded"}}"#
                .into(),
        };
        assert!(
            st.handle(&ev, &mut |_| {})
                .unwrap_err()
                .to_string()
                .contains("Overloaded")
        );
    }
}
