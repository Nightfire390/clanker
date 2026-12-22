//! Google Gemini `streamGenerateContent?alt=sse` with function calling.

use super::{
    ChatRequest, Endpoint, EventFn, Provider, Role, StreamEvent, ToolCall, read_sse, send_checked,
    synth_call_id,
};
use anyhow::{Result, bail};
use futures_util::future::BoxFuture;
use serde_json::{Value, json};

pub struct Gemini {
    ep: Endpoint,
}

impl Gemini {
    pub fn new(ep: Endpoint) -> Self {
        Self { ep }
    }
}

fn push_parts(contents: &mut Vec<Value>, role: &str, parts: Vec<Value>) {
    if parts.is_empty() {
        return;
    }
    if let Some(last) = contents.last_mut() {
        if last["role"] == role {
            if let Some(arr) = last["parts"].as_array_mut() {
                arr.extend(parts);
                return;
            }
        }
    }
    contents.push(json!({"role": role, "parts": parts}));
}

pub fn build_body(req: &ChatRequest, ep: &Endpoint) -> Value {
    let mut contents = Vec::new();
    let mut system: Vec<String> = req.system.iter().cloned().collect();
    for m in &req.messages {
        match m.role {
            Role::System => system.push(m.content.clone()),
            Role::User => {
                if !m.content.is_empty() {
                    push_parts(&mut contents, "user", vec![json!({"text": m.content})]);
                }
            }
            Role::Assistant => {
                let mut parts = Vec::new();
                if !m.content.trim().is_empty() {
                    parts.push(json!({"text": m.content}));
                }
                for c in &m.tool_calls {
                    let args = serde_json::from_str::<Value>(&c.arguments)
                        .ok()
                        .filter(Value::is_object)
                        .unwrap_or_else(|| json!({}));
                    let mut p = json!({"functionCall": {"name": c.name, "args": args}});
                    if let Some(sig) = &c.signature {
                        p["thoughtSignature"] = json!(sig);
                    }
                    parts.push(p);
                }
                push_parts(&mut contents, "model", parts);
            }
            Role::Tool => push_parts(
                &mut contents,
                "user",
                vec![json!({"functionResponse": {
                    "name": m.tool_name.clone().unwrap_or_default(),
                    "response": {"content": m.content},
                }})],
            ),
            Role::Notice | Role::Error => {}
        }
    }
    let mut body = json!({"contents": contents});
    let system: Vec<String> = system
        .into_iter()
        .filter(|s| !s.trim().is_empty())
        .collect();
    if !system.is_empty() {
        body["systemInstruction"] = json!({"parts": [{"text": system.join("\n\n")}]});
    }
    let mut gen_cfg = serde_json::Map::new();
    if let Some(mt) = ep.max_tokens {
        gen_cfg.insert("maxOutputTokens".into(), json!(mt));
    }
    if let Some(t) = ep.temperature {
        gen_cfg.insert("temperature".into(), json!(t));
    }
    if !gen_cfg.is_empty() {
        body["generationConfig"] = Value::Object(gen_cfg);
    }
    if !req.tools.is_empty() {
        let decls: Vec<Value> = req
            .tools
            .iter()
            .map(|t| json!({"name": t.name, "description": t.description, "parameters": t.parameters}))
            .collect();
        body["tools"] = json!([{"functionDeclarations": decls}]);
    }
    body
}

pub fn handle_chunk(data: &str, on: &mut dyn FnMut(StreamEvent)) -> Result<()> {
    let Ok(v) = serde_json::from_str::<Value>(data) else {
        return Ok(());
    };
    let chunks = match v {
        Value::Array(a) => a,
        other => vec![other],
    };
    for v in chunks {
        if let Some(err) = v.get("error") {
            bail!(
                "stream error: {}",
                err["message"].as_str().unwrap_or("unknown error")
            );
        }
        match v["candidates"].as_array().and_then(|c| c.first()) {
            Some(c) => {
                for p in c["content"]["parts"].as_array().into_iter().flatten() {
                    if p["thought"] == json!(true) {
                        continue;
                    }
                    if let Some(t) = p["text"].as_str().filter(|t| !t.is_empty()) {
                        on(StreamEvent::Text(t.to_string()));
                    }
                    if let Some(fc) = p.get("functionCall") {
                        on(StreamEvent::ToolCall(ToolCall {
                            id: fc["id"]
                                .as_str()
                                .map(str::to_string)
                                .unwrap_or_else(synth_call_id),
                            name: fc["name"].as_str().unwrap_or_default().to_string(),
                            arguments: fc
                                .get("args")
                                .map(Value::to_string)
                                .unwrap_or_else(|| "{}".into()),
                            signature: p["thoughtSignature"].as_str().map(str::to_string),
                        }));
                    }
                }
            }
            None => {
                if let Some(r) = v["promptFeedback"]["blockReason"].as_str() {
                    bail!("prompt blocked by Gemini: {r}");
                }
            }
        }
        if let Some(u) = v.get("usageMetadata") {
            on(StreamEvent::Usage {
                input: u["promptTokenCount"].as_u64(),
                output: u["candidatesTokenCount"].as_u64(),
            });
        }
    }
    Ok(())
}

fn stream_url(base: &str, model: &str) -> String {
    let model = model.strip_prefix("models/").unwrap_or(model);
    let base = if base.ends_with("/v1beta") || base.ends_with("/v1") {
        base.to_string()
    } else {
        format!("{base}/v1beta")
    };
    format!("{base}/models/{model}:streamGenerateContent?alt=sse")
}

impl Provider for Gemini {
    fn stream<'a>(
        &'a self,
        req: &'a ChatRequest,
        on_event: &'a mut EventFn<'a>,
    ) -> BoxFuture<'a, Result<()>> {
        Box::pin(async move {
            let Some(key) = &self.ep.api_key else {
                bail!(
                    "no API key for provider '{}' (set api_key_env in config or export GEMINI_API_KEY)",
                    self.ep.name
                );
            };
            let rb = self
                .ep
                .client
                .post(stream_url(&self.ep.base_url, &req.model))
                .header("x-goog-api-key", key.expose())
                .json(&build_body(req, &self.ep));
            let resp = send_checked(&self.ep, self.ep.apply_headers(rb)).await?;
            read_sse(resp, |ev| {
                handle_chunk(&ev.data, &mut *on_event).map(|_| false)
            })
            .await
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
            name: "gem".into(),
            base_url: base.into(),
            api_key: Some(crate::config::Secret::new("gem-key")),
            client: reqwest::Client::new(),
            max_tokens: Some(256),
            temperature: Some(0.2),
            stream_usage: true,
            headers: vec![],
            server_tools: vec![],
        }
    }

    #[test]
    fn url_building() {
        assert_eq!(
            stream_url("https://g.example", "models/gemini-2.5-flash"),
            "https://g.example/v1beta/models/gemini-2.5-flash:streamGenerateContent?alt=sse"
        );
        assert_eq!(
            stream_url("https://g.example/v1beta", "x"),
            "https://g.example/v1beta/models/x:streamGenerateContent?alt=sse"
        );
    }

    #[test]
    fn body_roles_and_function_parts() {
        let call = ToolCall {
            id: "g1".into(),
            name: "web_search".into(),
            arguments: r#"{"query":"q"}"#.into(),
            signature: Some("sig123".into()),
        };
        let mut a = ChatMessage::assistant("");
        a.tool_calls = vec![call.clone()];
        let req = ChatRequest {
            model: "gemini".into(),
            system: Some("sys".into()),
            messages: vec![
                ChatMessage::user("hi"),
                a,
                ChatMessage::tool_result(&call, "res"),
            ],
            tools: vec![ToolSpec {
                name: "web_search".into(),
                description: "d".into(),
                parameters: json!({"type":"object"}),
            }],
        };
        let b = build_body(&req, &ep("x"));
        assert_eq!(b["systemInstruction"]["parts"][0]["text"], "sys");
        assert_eq!(b["contents"][1]["role"], "model");
        assert_eq!(
            b["contents"][1]["parts"][0]["functionCall"]["args"]["query"],
            "q"
        );
        assert_eq!(b["contents"][1]["parts"][0]["thoughtSignature"], "sig123");
        assert_eq!(
            b["contents"][2]["parts"][0]["functionResponse"]["name"],
            "web_search"
        );
        assert_eq!(
            b["tools"][0]["functionDeclarations"][0]["name"],
            "web_search"
        );
        assert_eq!(b["generationConfig"]["maxOutputTokens"], 256);
    }

    #[tokio::test]
    async fn streams_from_mock_server() {
        let sse = concat!(
            "data: {\"candidates\":[{\"content\":{\"role\":\"model\",\"parts\":[{\"text\":\"Gem \"}]}}]}\r\n\r\n",
            "data: {\"candidates\":[{\"content\":{\"role\":\"model\",\"parts\":[{\"text\":\"ini\"},{\"functionCall\":{\"name\":\"fetch_url\",\"args\":{\"url\":\"https://x.org\"}},\"thoughtSignature\":\"s\"}]}}],\"usageMetadata\":{\"promptTokenCount\":7,\"candidatesTokenCount\":3}}\r\n\r\n",
        );
        let (base, reqs) = testutil::serve(vec![testutil::sse(sse)]).await;
        let p = Gemini::new(ep(&base));
        let req = ChatRequest {
            model: "gemini-2.5-flash".into(),
            system: None,
            messages: vec![ChatMessage::user("hi")],
            tools: vec![],
        };
        let mut evs = vec![];
        let mut on = |e| evs.push(e);
        p.stream(&req, &mut on).await.unwrap();
        assert_eq!(evs[0], StreamEvent::Text("Gem ".into()));
        assert_eq!(evs[1], StreamEvent::Text("ini".into()));
        match &evs[2] {
            StreamEvent::ToolCall(c) => {
                assert_eq!(c.name, "fetch_url");
                assert_eq!(c.signature.as_deref(), Some("s"));
                assert!(c.arguments.contains("https://x.org"));
            }
            e => panic!("unexpected {e:?}"),
        }
        assert_eq!(
            evs[3],
            StreamEvent::Usage {
                input: Some(7),
                output: Some(3)
            }
        );
        let reqs = reqs.await.unwrap();
        assert!(
            reqs[0]
                .starts_with("POST /v1beta/models/gemini-2.5-flash:streamGenerateContent?alt=sse")
        );
        assert!(reqs[0].contains("x-goog-api-key: gem-key"));
    }

    #[test]
    fn blocked_prompt_is_error() {
        let r = handle_chunk(
            r#"{"promptFeedback":{"blockReason":"SAFETY"}}"#,
            &mut |_| {},
        );
        assert!(r.unwrap_err().to_string().contains("SAFETY"));
    }
}
