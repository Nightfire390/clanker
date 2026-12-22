//! OpenAI-compatible `/chat/completions` streaming (OpenAI, OpenRouter, xAI,
//! Groq, Ollama, llama.cpp, vLLM, LM Studio, ...), with function calling.

use super::{
    ChatMessage, ChatRequest, Endpoint, EventFn, Provider, Role, StreamEvent, ToolCall, read_sse,
    send_checked, synth_call_id,
};
use anyhow::{Result, bail};
use futures_util::future::BoxFuture;
use serde_json::{Value, json};
use std::collections::BTreeMap;

pub struct OpenAi {
    ep: Endpoint,
}

impl OpenAi {
    pub fn new(ep: Endpoint) -> Self {
        Self { ep }
    }
}

fn message_json(m: &ChatMessage) -> Option<Value> {
    Some(match m.role {
        Role::System => json!({"role": "system", "content": m.content}),
        Role::User => json!({"role": "user", "content": m.content}),
        Role::Assistant => {
            let mut o = json!({"role": "assistant", "content": m.content});
            if !m.tool_calls.is_empty() {
                o["tool_calls"] = m
                    .tool_calls
                    .iter()
                    .map(|c| {
                        json!({"id": c.id, "type": "function",
                               "function": {"name": c.name, "arguments": c.arguments}})
                    })
                    .collect();
                if m.content.is_empty() {
                    o["content"] = Value::Null;
                }
            }
            o
        }
        Role::Tool => json!({
            "role": "tool",
            "tool_call_id": m.tool_call_id.clone().unwrap_or_default(),
            "content": m.content,
        }),
        Role::Notice | Role::Error => return None,
    })
}

pub fn build_body(req: &ChatRequest, ep: &Endpoint) -> Value {
    let mut msgs = Vec::new();
    if let Some(s) = req.system.as_deref().filter(|s| !s.trim().is_empty()) {
        msgs.push(json!({"role": "system", "content": s}));
    }
    msgs.extend(req.messages.iter().filter_map(message_json));
    let mut body = json!({"model": req.model, "messages": msgs, "stream": true});
    if ep.stream_usage {
        body["stream_options"] = json!({"include_usage": true});
    }
    if let Some(mt) = ep.max_tokens {
        body["max_tokens"] = json!(mt);
    }
    if let Some(t) = ep.temperature {
        body["temperature"] = json!(t);
    }
    if !req.tools.is_empty() {
        body["tools"] = req
            .tools
            .iter()
            .map(|t| {
                json!({"type": "function", "function": {
                    "name": t.name, "description": t.description, "parameters": t.parameters}})
            })
            .collect();
    }
    body
}

/// Accumulates streamed tool-call fragments by index.
#[derive(Debug, Default)]
pub struct StreamState {
    tools: BTreeMap<u64, (String, String, String)>,
}

impl StreamState {
    /// Handle one SSE `data:` payload. Returns true on `[DONE]`.
    pub fn handle_data(&mut self, data: &str, on: &mut dyn FnMut(StreamEvent)) -> Result<bool> {
        let data = data.trim();
        if data == "[DONE]" {
            return Ok(true);
        }
        if data.is_empty() {
            return Ok(false);
        }
        let Ok(v) = serde_json::from_str::<Value>(data) else {
            return Ok(false); // tolerate non-JSON keep-alives
        };
        if let Some(err) = v.get("error") {
            let msg = err
                .get("message")
                .and_then(Value::as_str)
                .map(str::to_string)
                .unwrap_or_else(|| err.to_string());
            bail!("stream error: {msg}");
        }
        if let Some(choice) = v["choices"].as_array().and_then(|c| c.first()) {
            let delta = &choice["delta"];
            if let Some(t) = delta["content"].as_str() {
                if !t.is_empty() {
                    on(StreamEvent::Text(t.to_string()));
                }
            }
            if let Some(tcs) = delta["tool_calls"].as_array() {
                for tc in tcs {
                    self.add_fragment(tc);
                }
            }
        }
        if let Some(u) = v.get("usage").filter(|u| u.is_object()) {
            on(StreamEvent::Usage {
                input: u["prompt_tokens"].as_u64(),
                output: u["completion_tokens"].as_u64(),
            });
        }
        Ok(false)
    }

    fn add_fragment(&mut self, tc: &Value) {
        let idx = tc["index"].as_u64().unwrap_or(0);
        let e = self.tools.entry(idx).or_default();
        if let Some(id) = tc["id"].as_str().filter(|s| !s.is_empty()) {
            e.0 = id.to_string();
        }
        if let Some(n) = tc["function"]["name"].as_str() {
            if e.1.is_empty() {
                e.1 = n.to_string();
            }
        }
        if let Some(a) = tc["function"]["arguments"].as_str() {
            e.2.push_str(a);
        } else if tc["function"]["arguments"].is_object() {
            e.2 = tc["function"]["arguments"].to_string(); // some servers send an object
        }
    }

    /// Emit completed tool calls (call once the stream ends).
    pub fn finish(&mut self, on: &mut dyn FnMut(StreamEvent)) {
        for (_, (id, name, args)) in std::mem::take(&mut self.tools) {
            if name.is_empty() {
                continue;
            }
            on(StreamEvent::ToolCall(ToolCall {
                id: if id.is_empty() { synth_call_id() } else { id },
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
}

/// Fallback for servers that ignore `stream: true` and return one JSON body.
fn handle_non_stream(v: &Value, on: &mut dyn FnMut(StreamEvent)) {
    let msg = &v["choices"][0]["message"];
    if let Some(t) = msg["content"].as_str().filter(|t| !t.is_empty()) {
        on(StreamEvent::Text(t.to_string()));
    }
    let mut st = StreamState::default();
    if let Some(tcs) = msg["tool_calls"].as_array() {
        for (i, tc) in tcs.iter().enumerate() {
            let mut tc = tc.clone();
            tc["index"] = json!(i);
            st.add_fragment(&tc);
        }
    }
    st.finish(on);
    if let Some(u) = v.get("usage").filter(|u| u.is_object()) {
        on(StreamEvent::Usage {
            input: u["prompt_tokens"].as_u64(),
            output: u["completion_tokens"].as_u64(),
        });
    }
}

impl Provider for OpenAi {
    fn stream<'a>(
        &'a self,
        req: &'a ChatRequest,
        on_event: &'a mut EventFn<'a>,
    ) -> BoxFuture<'a, Result<()>> {
        Box::pin(async move {
            let url = format!("{}/chat/completions", self.ep.base_url);
            let body = build_body(req, &self.ep);
            let mut rb = self
                .ep
                .client
                .post(url)
                .header(reqwest::header::ACCEPT, "text/event-stream")
                .json(&body);
            if let Some(k) = &self.ep.api_key {
                rb = rb.bearer_auth(k.expose());
            }
            let resp = send_checked(&self.ep, self.ep.apply_headers(rb)).await?;
            let is_json = resp
                .headers()
                .get(reqwest::header::CONTENT_TYPE)
                .and_then(|v| v.to_str().ok())
                .is_some_and(|ct| ct.contains("application/json"));
            if is_json {
                let v: Value = resp.json().await?;
                handle_non_stream(&v, on_event);
                return Ok(());
            }
            let mut st = StreamState::default();
            read_sse(resp, |ev| st.handle_data(&ev.data, &mut *on_event)).await?;
            st.finish(on_event);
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
            api_key: Some(crate::config::Secret::new("sk-test-key")),
            client: reqwest::Client::new(),
            max_tokens: Some(100),
            temperature: None,
            stream_usage: true,
            headers: vec![],
            server_tools: vec![],
        }
    }

    fn req() -> ChatRequest {
        ChatRequest {
            model: "m".into(),
            system: Some("sys".into()),
            messages: vec![ChatMessage::user("hi")],
            tools: vec![ToolSpec {
                name: "web_search".into(),
                description: "d".into(),
                parameters: json!({"type": "object"}),
            }],
        }
    }

    #[test]
    fn body_shape() {
        let mut r = req();
        let mut a = ChatMessage::assistant("");
        a.tool_calls = vec![ToolCall {
            id: "c1".into(),
            name: "web_search".into(),
            arguments: "{\"query\":\"x\"}".into(),
            signature: None,
        }];
        let tc = a.tool_calls[0].clone();
        r.messages.push(a);
        r.messages.push(ChatMessage::tool_result(&tc, "result"));
        let b = build_body(&r, &ep("http://x"));
        assert_eq!(b["messages"][0]["role"], "system");
        assert_eq!(b["messages"][2]["content"], Value::Null);
        assert_eq!(
            b["messages"][2]["tool_calls"][0]["function"]["name"],
            "web_search"
        );
        assert_eq!(b["messages"][3]["role"], "tool");
        assert_eq!(b["messages"][3]["tool_call_id"], "c1");
        assert_eq!(b["tools"][0]["function"]["name"], "web_search");
        assert_eq!(b["stream_options"]["include_usage"], true);
        assert_eq!(b["max_tokens"], 100);
    }

    #[test]
    fn accumulates_tool_call_fragments() {
        let mut st = StreamState::default();
        let mut evs = vec![];
        let mut on = |e| evs.push(e);
        for d in [
            r#"{"choices":[{"delta":{"content":"Let me "}}]}"#,
            r#"{"choices":[{"delta":{"tool_calls":[{"index":0,"id":"call_1","function":{"name":"web_search","arguments":"{\"qu"}}]}}]}"#,
            r#"{"choices":[{"delta":{"tool_calls":[{"index":0,"function":{"arguments":"ery\":\"rust\"}"}}]}}]}"#,
            r#"{"choices":[],"usage":{"prompt_tokens":10,"completion_tokens":5}}"#,
        ] {
            assert!(!st.handle_data(d, &mut on).unwrap());
        }
        assert!(st.handle_data("[DONE]", &mut on).unwrap());
        st.finish(&mut on);
        assert_eq!(evs[0], StreamEvent::Text("Let me ".into()));
        assert_eq!(
            evs[1],
            StreamEvent::Usage {
                input: Some(10),
                output: Some(5)
            }
        );
        match &evs[2] {
            StreamEvent::ToolCall(c) => {
                assert_eq!(c.id, "call_1");
                assert_eq!(c.arguments, r#"{"query":"rust"}"#);
            }
            e => panic!("unexpected {e:?}"),
        }
    }

    #[test]
    fn stream_error_payload_is_error() {
        let mut st = StreamState::default();
        let r = st.handle_data(r#"{"error":{"message":"rate limited"}}"#, &mut |_| {});
        assert!(r.unwrap_err().to_string().contains("rate limited"));
    }

    #[tokio::test]
    async fn streams_from_mock_server() {
        let sse = "data: {\"choices\":[{\"delta\":{\"content\":\"Hel\"}}]}\n\n\
                   data: {\"choices\":[{\"delta\":{\"content\":\"lo!\"}}]}\n\n\
                   data: [DONE]\n\n";
        let (base, reqs) = testutil::serve(vec![testutil::sse(sse)]).await;
        let p = OpenAi::new(ep(&base));
        let mut text = String::new();
        let r = req();
        let mut on = |e| {
            if let StreamEvent::Text(t) = e {
                text.push_str(&t)
            }
        };
        p.stream(&r, &mut on).await.unwrap();
        assert_eq!(text, "Hello!");
        let reqs = reqs.await.unwrap();
        assert!(reqs[0].starts_with("POST /chat/completions"));
        assert!(
            reqs[0]
                .to_ascii_lowercase()
                .contains("authorization: bearer sk-test-key")
        );
    }

    #[tokio::test]
    async fn http_error_is_reported_and_redacted() {
        let body = r#"{"error":{"message":"Incorrect API key provided: sk-test-key"}}"#;
        let (base, _r) = testutil::serve(vec![testutil::status(401, body)]).await;
        let p = OpenAi::new(ep(&base));
        let r = req();
        let err = p.stream(&r, &mut |_| {}).await.unwrap_err().to_string();
        assert!(err.contains("HTTP 401"), "{err}");
        assert!(err.contains("***"), "{err}");
        assert!(!err.contains("sk-test-key"), "{err}");
    }
}
