//! The conversation file: `runs/<id>/conversation.jsonl`, strictly
//! append-only JSON lines (spec Q2). One line per [`Event`]:
//!
//! ```json
//! {"data":{...},"run_id":"20261210-...","seq":3,"ts":1765242000123,"type":"model.response","v":1}
//! ```
//!
//! Every line carries `ts`, `type` and `run_id` (spec §6). Files written
//! before 0.12 have no `run_id`; they still read (the field is then empty
//! and is not written back, so re-serialising stays byte-identical).
//!
//! Unknown event types (from newer versions or `run:append`) are preserved
//! as [`EventBody::Unknown`] so reading never loses data.

use anyhow::{Context, Result};
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use serde_json::{Value, json};
use std::fs::{File, OpenOptions};
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};

pub const EVENT_VERSION: u32 = 1;

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Usage {
    #[serde(default)]
    pub input: u64,
    #[serde(default)]
    pub output: u64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ToolCallRec {
    pub id: String,
    pub name: String,
    /// Arguments as a JSON value (object).
    pub args: Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub signature: Option<String>,
}

/// An attachment recorded on a `user.message` event. Small contents are
/// stored inline (`content`); larger ones (over 8 KiB) are written once to
/// `runs/<id>/attachments/<hash>-<len>.txt` and referenced by `file`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AttachmentRec {
    #[serde(default)]
    pub kind: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub size: usize,
    #[serde(default)]
    pub lines: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub content: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub file: Option<String>,
    #[serde(default, skip_serializing_if = "serde_json::Value::is_null")]
    pub meta: serde_json::Value,
}

/// Every core event type. The `type` strings are part of the file format
/// (docs/manual/18-cli.md#file-formats).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", content = "data")]
pub enum EventBody {
    #[serde(rename = "run.created")]
    RunCreated {
        name: String,
        #[serde(default)]
        meta: Value,
    },
    #[serde(rename = "run.resumed")]
    RunResumed {
        #[serde(default)]
        generation: u64,
    },
    #[serde(rename = "run.stopped")]
    RunStopped { reason: String },
    #[serde(rename = "user.message")]
    UserMessage {
        text: String,
        #[serde(default)]
        source: String,
        /// Attachments sent with the message (large ones live in a sidecar
        /// file under `attachments/`, referenced by `file`).
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        attachments: Vec<AttachmentRec>,
    },
    #[serde(rename = "model.request")]
    ModelRequest {
        provider: String,
        model: String,
        messages: usize,
        #[serde(default)]
        tools: Vec<String>,
    },
    #[serde(rename = "model.response")]
    ModelResponse {
        provider: String,
        model: String,
        text: String,
        #[serde(default)]
        tool_calls: Vec<ToolCallRec>,
        #[serde(default)]
        usage: Usage,
        /// `{text, tool_calls}` as the model sent them, when a
        /// `post_model_response` hook rewrote the response (the fields above
        /// are what the config got back and what history replays).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        original: Option<Value>,
    },
    /// A batch of streamed text (coalesced; see `record` settings).
    #[serde(rename = "model.delta")]
    ModelDelta { text: String },
    /// A model request cut short by cancellation; `partial` is what streamed.
    #[serde(rename = "model.interrupted")]
    ModelInterrupted {
        provider: String,
        model: String,
        partial: String,
        reason: String,
    },
    #[serde(rename = "model.error")]
    ModelError {
        provider: String,
        model: String,
        error: String,
    },
    #[serde(rename = "tool.call")]
    ToolCall {
        call_id: String,
        name: String,
        args: Value,
        #[serde(default)]
        source: String,
        /// `{name, args}` before a `pre_tool_call` hook changed them (the
        /// fields above are what actually ran).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        original: Option<Value>,
    },
    #[serde(rename = "tool.result")]
    ToolResult {
        call_id: String,
        name: String,
        content: String,
        #[serde(default)]
        is_error: bool,
        /// `{content, is_error}` before a `post_tool_call` hook rewrote it.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        original: Option<Value>,
    },
    /// A tool call cancelled after its handler started. The harness never
    /// compensates (spec Q9): the outcome is recorded as `unknown` and the
    /// config's `on_interrupt` hook decides what to do.
    #[serde(rename = "tool.call.interrupted")]
    ToolCallInterrupted {
        call_id: String,
        name: String,
        /// `"unknown"`, `"not_started"`, or what the handler reported.
        outcome: String,
        /// The arguments the handler ran with.
        #[serde(default, skip_serializing_if = "Value::is_null")]
        args: Value,
        /// What the handler returned or reported before it stopped
        /// (`{content, is_error, data?}`), if anything.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        result: Option<Value>,
    },
    /// A hosted tool the provider ran on its own servers (Responses API:
    /// `web_search`, `x_search`, xAI `x_keyword_search`, ...). Display only:
    /// never executed locally and never sent back to the model. One event
    /// when it starts (`phase = "start"`) and one or more later ones as it
    /// reports input or finishes (`phase = "update"` / `"done"`); the
    /// transcript shows the latest per `id`.
    #[serde(rename = "server_tool.call")]
    ServerToolCall {
        id: String,
        name: String,
        /// Raw output item type, e.g. `web_search_call`.
        #[serde(default)]
        kind: String,
        /// Query / input, if the stream reported one.
        #[serde(default, skip_serializing_if = "String::is_empty")]
        summary: String,
        #[serde(default)]
        status: String,
        /// `start`, `update` or `done`.
        #[serde(default)]
        phase: String,
        /// Line set by a `server_tool_call` hook (replaces the template).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        display: Option<String>,
        /// Hidden by a `server_tool_call` hook.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        hidden: bool,
    },
    #[serde(rename = "schedule.fired")]
    ScheduleFired {
        schedule_id: String,
        handler: String,
        #[serde(default)]
        late_ms: i64,
        #[serde(default)]
        args: Value,
    },
    /// A schedule was added (in the run it belongs to, else in the harness
    /// event file `<data>/harness.jsonl`).
    #[serde(rename = "schedule.registered")]
    ScheduleRegistered {
        schedule_id: String,
        handler: String,
        /// Unix ms of the first fire.
        due: i64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        every_ms: Option<i64>,
        #[serde(default)]
        args: Value,
        /// `"config"` or `"model"`.
        #[serde(default)]
        source: String,
    },
    #[serde(rename = "schedule.cancelled")]
    ScheduleCancelled {
        schedule_id: String,
        handler: String,
        /// `"config"` or `"model"`.
        #[serde(default)]
        by: String,
    },
    /// One hook handler ran at a hook point that belongs to a run. `effect`:
    /// `"transformed"`, `"cancelled"`, `"no-op"` or `"error"` (hooks whose
    /// return value is ignored are not recorded).
    /// `before`/`after` are recorded for transformations, so replay reads
    /// the effect instead of re-running the hook.
    #[serde(rename = "hook.fired")]
    HookFired {
        event: String,
        hook_id: u64,
        #[serde(default)]
        priority: i64,
        effect: String,
        #[serde(default, skip_serializing_if = "Value::is_null")]
        before: Value,
        #[serde(default, skip_serializing_if = "Value::is_null")]
        after: Value,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        error: Option<String>,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        fatal: bool,
    },
    /// A failure inside the run (hook, tool handler, loop, model).
    #[serde(rename = "error")]
    Error {
        source: String,
        message: String,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        fatal: bool,
    },
    #[serde(rename = "notice")]
    Notice {
        text: String,
        #[serde(default)]
        level: String,
    },
    /// Config-defined event appended with `run:append(name, data)`.
    #[serde(rename = "custom")]
    Custom { name: String, data: Value },
    /// Marks a run converted from a v0.4 session file.
    #[serde(rename = "imported")]
    Imported { from: String, id: String },
    /// An event type this version doesn't know (kept verbatim).
    #[serde(skip)]
    Unknown { type_name: String, data: Value },
}

impl EventBody {
    pub fn type_name(&self) -> String {
        match self {
            EventBody::Unknown { type_name, .. } => type_name.clone(),
            other => serde_json::to_value(other)
                .ok()
                .and_then(|v| v["type"].as_str().map(str::to_string))
                .unwrap_or_default(),
        }
    }

    /// All core type names (for docs and the round-trip test).
    #[cfg(test)]
    pub const TYPES: &'static [&'static str] = &[
        "run.created",
        "run.resumed",
        "run.stopped",
        "user.message",
        "model.request",
        "model.response",
        "model.interrupted",
        "model.error",
        "tool.call",
        "tool.result",
        "tool.call.interrupted",
        "schedule.fired",
        "schedule.registered",
        "schedule.cancelled",
        "model.delta",
        "hook.fired",
        "error",
        "notice",
        "custom",
        "imported",
    ];
}

#[derive(Debug, Clone, PartialEq)]
pub struct Event {
    /// The run this line belongs to (empty for pre-0.12 lines).
    pub run_id: String,
    pub seq: u64,
    /// Unix milliseconds.
    pub ts: i64,
    pub body: EventBody,
}

#[derive(Serialize, Deserialize)]
struct RawEvent {
    #[serde(default)]
    v: u32,
    seq: u64,
    ts: i64,
    #[serde(default)]
    run_id: String,
    #[serde(rename = "type")]
    ty: String,
    #[serde(default)]
    data: Value,
}

impl Event {
    pub fn to_value(&self) -> Value {
        let (ty, data) = match &self.body {
            EventBody::Unknown { type_name, data } => (type_name.clone(), data.clone()),
            b => {
                let v = serde_json::to_value(b).unwrap_or(Value::Null);
                (
                    v["type"].as_str().unwrap_or("").to_string(),
                    v.get("data").cloned().unwrap_or(Value::Null),
                )
            }
        };
        let mut v =
            json!({"v": EVENT_VERSION, "seq": self.seq, "ts": self.ts, "type": ty, "data": data});
        if !self.run_id.is_empty() {
            v["run_id"] = Value::String(self.run_id.clone());
        }
        v
    }

    pub fn from_value(v: Value) -> Result<Self> {
        let raw: RawEvent = serde_json::from_value(v).context("not an event")?;
        let body =
            match serde_json::from_value::<EventBody>(json!({"type": raw.ty, "data": raw.data})) {
                Ok(b) => b,
                Err(_) => EventBody::Unknown {
                    type_name: raw.ty,
                    data: raw.data,
                },
            };
        Ok(Event {
            run_id: raw.run_id,
            seq: raw.seq,
            ts: raw.ts,
            body,
        })
    }
}

impl Serialize for Event {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        self.to_value().serialize(s)
    }
}

impl<'de> Deserialize<'de> for Event {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let v = Value::deserialize(d)?;
        Event::from_value(v).map_err(serde::de::Error::custom)
    }
}

pub fn now_ms() -> i64 {
    chrono::Utc::now().timestamp_millis()
}

/// Read every event; a torn final line (crash mid-write) is skipped.
pub fn read_events(path: &Path) -> Result<Vec<Event>> {
    let f = match File::open(path) {
        Ok(f) => f,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(vec![]),
        Err(e) => return Err(e).with_context(|| format!("opening {}", path.display())),
    };
    let mut out = Vec::new();
    for line in BufReader::new(f).lines() {
        let line = line.with_context(|| format!("reading {}", path.display()))?;
        if line.trim().is_empty() {
            continue;
        }
        if let Ok(v) = serde_json::from_str::<Value>(&line) {
            if let Ok(e) = Event::from_value(v) {
                out.push(e);
            }
        }
    }
    Ok(out)
}

/// Appends events to a conversation file. Never truncates or rewrites.
pub struct EventWriter {
    run_id: String,
    path: PathBuf,
    file: File,
    next_seq: u64,
}

impl EventWriter {
    pub fn open(path: &Path, run_id: &str) -> Result<Self> {
        let last = read_events(path)?.last().map(|e| e.seq).unwrap_or(0);
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let file = OpenOptions::new()
            .create(true)
            .append(true)
            .open(path)
            .with_context(|| format!("opening {}", path.display()))?;
        Ok(Self {
            run_id: run_id.to_string(),
            path: path.to_path_buf(),
            file,
            next_seq: last + 1,
        })
    }

    pub fn append(&mut self, body: EventBody) -> Result<Event> {
        let ev = Event {
            run_id: self.run_id.clone(),
            seq: self.next_seq,
            ts: now_ms(),
            body,
        };
        let mut line = crate::auth::redact_secrets(&serde_json::to_string(&ev.to_value())?);
        line.push('\n');
        self.file
            .write_all(line.as_bytes())
            .and_then(|_| self.file.flush())
            .with_context(|| format!("appending to {}", self.path.display()))?;
        self.next_seq += 1;
        Ok(ev)
    }
}

#[cfg(test)]
pub fn sample_bodies() -> Vec<EventBody> {
    vec![
        EventBody::RunCreated {
            name: "demo".into(),
            meta: json!({"model": "mock/m"}),
        },
        EventBody::RunResumed { generation: 2 },
        EventBody::RunStopped {
            reason: "shutdown".into(),
        },
        EventBody::UserMessage {
            text: "héllo\nworld".into(),
            source: "tui".into(),
            attachments: vec![AttachmentRec {
                kind: "paste".into(),
                name: "Pasted text".into(),
                size: 3,
                lines: 1,
                content: Some("abc".into()),
                file: None,
                meta: serde_json::Value::Null,
            }],
        },
        EventBody::ModelRequest {
            provider: "mock".into(),
            model: "m".into(),
            messages: 3,
            tools: vec!["echo".into()],
        },
        EventBody::ModelResponse {
            original: None,
            provider: "mock".into(),
            model: "m".into(),
            text: "hi".into(),
            tool_calls: vec![ToolCallRec {
                id: "c1".into(),
                name: "echo".into(),
                args: json!({"text": "x"}),
                signature: Some("sig".into()),
            }],
            usage: Usage {
                input: 10,
                output: 2,
            },
        },
        EventBody::ModelInterrupted {
            provider: "mock".into(),
            model: "m".into(),
            partial: "half a sent".into(),
            reason: "cancelled".into(),
        },
        EventBody::ModelError {
            provider: "mock".into(),
            model: "m".into(),
            error: "HTTP 500".into(),
        },
        EventBody::ToolCall {
            original: None,
            call_id: "c1".into(),
            name: "echo".into(),
            args: json!({"text": "x"}),
            source: "model".into(),
        },
        EventBody::ToolResult {
            original: None,
            call_id: "c1".into(),
            name: "echo".into(),
            content: "x".into(),
            is_error: false,
        },
        EventBody::ToolCallInterrupted {
            args: serde_json::Value::Null,
            result: None,
            call_id: "c2".into(),
            name: "slow".into(),
            outcome: "unknown".into(),
        },
        EventBody::ScheduleFired {
            schedule_id: "s1".into(),
            handler: "remind".into(),
            late_ms: 12,
            args: json!({"message": "tea"}),
        },
        EventBody::Notice {
            text: "note".into(),
            level: "info".into(),
        },
        EventBody::Custom {
            name: "x.metric".into(),
            data: json!([1, 2, 3]),
        },
        EventBody::Imported {
            from: "session".into(),
            id: "old".into(),
        },
        EventBody::ModelDelta { text: "hel".into() },
        EventBody::ScheduleRegistered {
            schedule_id: "s1".into(),
            handler: "remind".into(),
            due: 1000,
            every_ms: None,
            args: json!({}),
            source: "config".into(),
        },
        EventBody::ScheduleCancelled {
            schedule_id: "s1".into(),
            handler: "remind".into(),
            by: "model".into(),
        },
        EventBody::HookFired {
            event: "post_tool_call".into(),
            hook_id: 1,
            priority: 0,
            effect: "no-op".into(),
            before: Value::Null,
            after: Value::Null,
            error: None,
            fatal: false,
        },
        EventBody::Error {
            source: "tool:x".into(),
            message: "boom".into(),
            fatal: false,
        },
        EventBody::Unknown {
            type_name: "future.thing".into(),
            data: json!({"k": 1}),
        },
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!(
            "clanker-ev-{tag}-{}-{}",
            std::process::id(),
            now_ms()
        ));
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn every_event_type_round_trips_through_the_file() {
        let dir = tmp("rt");
        let path = dir.join("conversation.jsonl");
        let bodies = sample_bodies();
        // Every core type is covered by the samples.
        let covered: Vec<String> = bodies.iter().map(|b| b.type_name()).collect();
        for t in EventBody::TYPES {
            assert!(covered.iter().any(|c| c == t), "no sample for {t}");
        }
        let mut w = EventWriter::open(&path, "r1").unwrap();
        let written: Vec<Event> = bodies
            .iter()
            .map(|b| w.append(b.clone()).unwrap())
            .collect();
        drop(w);
        let read = read_events(&path).unwrap();
        assert_eq!(read, written);
        // Reopening continues the sequence (append-only, never rewrites).
        let before = std::fs::read_to_string(&path).unwrap();
        let mut w = EventWriter::open(&path, "r1").unwrap();
        let e = w.append(EventBody::RunResumed { generation: 3 }).unwrap();
        assert_eq!(e.seq, written.len() as u64 + 1);
        let after = std::fs::read_to_string(&path).unwrap();
        assert!(after.starts_with(&before));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn torn_last_line_is_ignored() {
        let dir = tmp("torn");
        let path = dir.join("c.jsonl");
        let mut w = EventWriter::open(&path, "r1").unwrap();
        w.append(EventBody::Notice {
            text: "a".into(),
            level: "info".into(),
        })
        .unwrap();
        drop(w);
        let mut f = OpenOptions::new().append(true).open(&path).unwrap();
        f.write_all(b"{\"v\":1,\"seq\":2,\"ts\":1,\"ty").unwrap();
        assert_eq!(read_events(&path).unwrap().len(), 1);
        let _ = std::fs::remove_dir_all(dir);
    }

    /// v0.11 lines have no `run_id`: they still read, and re-serialise
    /// byte-identically (an empty `run_id` is not written).
    #[test]
    fn lines_without_run_id_still_read() {
        let line = r#"{"data":{"level":"info","text":"old"},"seq":1,"ts":5,"type":"notice","v":1}"#;
        let e = Event::from_value(serde_json::from_str(line).unwrap()).unwrap();
        assert_eq!(e.run_id, "");
        assert_eq!(serde_json::to_string(&e.to_value()).unwrap(), line);
        // And a new writer appending to that file stamps its lines.
        let dir = tmp("oldfmt");
        let path = dir.join("conversation.jsonl");
        std::fs::write(&path, format!("{line}\n")).unwrap();
        let mut w = EventWriter::open(&path, "r9").unwrap();
        let n = w.append(EventBody::RunResumed { generation: 1 }).unwrap();
        assert_eq!((n.seq, n.run_id.as_str()), (2, "r9"));
        let evs = read_events(&path).unwrap();
        assert_eq!(evs.len(), 2);
        assert_eq!(evs[0].run_id, "");
        assert_eq!(evs[1].run_id, "r9");
        assert!(
            std::fs::read_to_string(&path)
                .unwrap()
                .contains(r#""run_id":"r9""#)
        );
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn unknown_types_are_preserved() {
        let v = json!({"v":1,"seq":1,"ts":5,"type":"x.new","data":{"a":1}});
        let e = Event::from_value(v.clone()).unwrap();
        assert_eq!(e.body.type_name(), "x.new");
        assert_eq!(e.to_value(), v);
    }

    /// Replay fidelity: every variant, fully populated (every optional field
    /// set, plus edge values), survives the on-disk JSONL form exactly: parse
    /// gives an equal struct and re-serialising gives the identical line.
    /// `variant_index` has no wildcard arm, so a new variant does not compile
    /// until it gets an index here, and the coverage check then fails until
    /// `full_fixtures` has a fixture for it.
    fn variant_index(b: &EventBody) -> usize {
        match b {
            EventBody::RunCreated { .. } => 0,
            EventBody::RunResumed { .. } => 1,
            EventBody::RunStopped { .. } => 2,
            EventBody::UserMessage { .. } => 3,
            EventBody::ModelRequest { .. } => 4,
            EventBody::ModelResponse { .. } => 5,
            EventBody::ModelInterrupted { .. } => 6,
            EventBody::ModelError { .. } => 7,
            EventBody::ToolCall { .. } => 8,
            EventBody::ToolResult { .. } => 9,
            EventBody::ToolCallInterrupted { .. } => 10,
            EventBody::ScheduleFired { .. } => 11,
            EventBody::ServerToolCall { .. } => 21,
            EventBody::Notice { .. } => 12,
            EventBody::Custom { .. } => 13,
            EventBody::Imported { .. } => 14,
            EventBody::Unknown { .. } => 15,
            EventBody::ModelDelta { .. } => 16,
            EventBody::ScheduleRegistered { .. } => 17,
            EventBody::ScheduleCancelled { .. } => 18,
            EventBody::HookFired { .. } => 19,
            EventBody::Error { .. } => 20,
        }
    }
    const VARIANTS: usize = 22;

    fn full_fixtures() -> Vec<EventBody> {
        let tricky = "quote \" backslash \\ tab\t newline\n emoji 🦀 nul-ish \u{1}";
        vec![
            EventBody::RunCreated {
                name: tricky.into(),
                meta: json!({"model": "p/m", "nested": {"a": [1, 2.5, null, true]}}),
            },
            EventBody::RunResumed {
                generation: u64::MAX,
            },
            EventBody::RunStopped {
                reason: "error: boom".into(),
            },
            EventBody::UserMessage {
                text: tricky.into(),
                source: "schedule".into(),
                attachments: vec![
                    AttachmentRec {
                        kind: "paste".into(),
                        name: "Pasted text".into(),
                        size: 3,
                        lines: 1,
                        content: Some("abc".into()),
                        file: None,
                        meta: json!({"origin": "tui"}),
                    },
                    AttachmentRec {
                        kind: "file".into(),
                        name: "big.log".into(),
                        size: 9000,
                        lines: 300,
                        content: None,
                        file: Some("attachments/0123abcd-9000.txt".into()),
                        meta: Value::Null,
                    },
                ],
            },
            EventBody::ModelRequest {
                provider: "anthropic".into(),
                model: "claude-x".into(),
                messages: 42,
                tools: vec!["a".into(), "b_c".into()],
            },
            EventBody::ModelResponse {
                original: Some(json!({"text": "before", "tool_calls": []})),
                provider: "gemini".into(),
                model: "g".into(),
                text: tricky.into(),
                tool_calls: vec![
                    ToolCallRec {
                        id: "call_1".into(),
                        name: "fetch_url".into(),
                        args: json!({"url": "https://example.com/?q=a&b=c", "n": 1}),
                        signature: Some("sig-bytes".into()),
                    },
                    ToolCallRec {
                        id: "call_2".into(),
                        name: "x".into(),
                        args: json!({}),
                        signature: None,
                    },
                ],
                usage: Usage {
                    input: 123_456,
                    output: 7,
                },
            },
            EventBody::ModelInterrupted {
                provider: "openai".into(),
                model: "gpt".into(),
                partial: tricky.into(),
                reason: "cancelled".into(),
            },
            EventBody::ModelError {
                provider: "openai".into(),
                model: "gpt".into(),
                error: "HTTP 429: slow down".into(),
            },
            EventBody::ToolCall {
                original: Some(json!({"name": "ref_slow", "args": {"ms": 1}})),
                call_id: "call_9".into(),
                name: "ref_slow".into(),
                args: json!({"ms": 5000, "deep": {"list": ["x", {"y": null}]}}),
                source: "model".into(),
            },
            EventBody::ToolResult {
                original: Some(json!({"content": "raw", "is_error": false})),
                call_id: "call_9".into(),
                name: "ref_slow".into(),
                content: tricky.into(),
                is_error: true,
            },
            EventBody::ToolCallInterrupted {
                args: json!({"ms": 5000}),
                result: Some(json!({"reported": {"done": 3}})),
                call_id: "call_10".into(),
                name: "ref_slow".into(),
                outcome: "unknown".into(),
            },
            EventBody::ScheduleFired {
                schedule_id: "s-20261209-192326-1fc3".into(),
                handler: "remind".into(),
                late_ms: -5,
                args: json!({"text": "stretch", "every": 60, "tags": ["a", "b"]}),
            },
            EventBody::ModelDelta {
                text: tricky.into(),
            },
            EventBody::ScheduleRegistered {
                schedule_id: "s-1".into(),
                handler: "remind".into(),
                due: 1_765_242_060_000,
                every_ms: Some(60_000),
                args: json!({"text": "tea"}),
                source: "model".into(),
            },
            EventBody::ScheduleCancelled {
                schedule_id: "s-1".into(),
                handler: "remind".into(),
                by: "config".into(),
            },
            EventBody::HookFired {
                event: "pre_tool_call".into(),
                hook_id: 7,
                priority: -3,
                effect: "transformed".into(),
                before: json!({"args": {"q": "a"}}),
                after: json!({"args": {"q": "b"}}),
                error: Some("boom".into()),
                fatal: true,
            },
            EventBody::Error {
                source: "hook:on_error".into(),
                message: tricky.into(),
                fatal: true,
            },
            EventBody::ServerToolCall {
                id: "ctc_1".into(),
                name: "x_keyword_search".into(),
                kind: "custom_tool_call".into(),
                summary: tricky.into(),
                status: "completed".into(),
                phase: "done".into(),
                display: Some("server x_keyword_search".into()),
                hidden: true,
            },
            EventBody::Notice {
                text: tricky.into(),
                level: "warn".into(),
            },
            EventBody::Custom {
                name: "context.trimmed".into(),
                data: json!({"omitted": 4, "kept": 10, "tokens": 900, "limit": 32768}),
            },
            EventBody::Imported {
                from: "sessions/old.json".into(),
                id: "20250101-000000-abcd".into(),
            },
            EventBody::Unknown {
                type_name: "future.thing".into(),
                data: json!({"k": [1, "two"]}),
            },
        ]
    }

    #[test]
    fn replay_fidelity_every_variant_is_byte_identical() {
        let fixtures = full_fixtures();
        let mut covered = [false; VARIANTS];
        for (i, body) in fixtures.into_iter().enumerate() {
            covered[variant_index(&body)] = true;
            let ev = Event {
                run_id: "20261209-192326-1fc3".into(),
                seq: i as u64 + 1,
                ts: 1_765_242_000_123 + i as i64,
                body,
            };
            let line = serde_json::to_string(&ev.to_value()).unwrap();
            let back = Event::from_value(serde_json::from_str(&line).unwrap()).unwrap();
            assert_eq!(back, ev, "struct differs after parse: {line}");
            let again = serde_json::to_string(&back.to_value()).unwrap();
            assert_eq!(again, line, "re-serialised line differs");
            // Through a real file and read_events too.
            let dir = tmp(&format!("fid{i}"));
            let path = dir.join("conversation.jsonl");
            std::fs::write(&path, format!("{line}\n")).unwrap();
            assert_eq!(read_events(&path).unwrap(), vec![ev.clone()]);
            let _ = std::fs::remove_dir_all(dir);
        }
        for (i, c) in covered.iter().enumerate() {
            assert!(c, "no fully populated fixture for variant index {i}");
        }
        // Specific fields of the two §11 events, checked by name (the file's
        // canonical form has sorted keys, as the writer produces).
        let line = r#"{"data":{"args":{"why":"check"},"handler":"wake","late_ms":1234,"schedule_id":"s1"},"seq":7,"ts":1765242000999,"type":"schedule.fired","v":1}"#;
        let e = Event::from_value(serde_json::from_str(line).unwrap()).unwrap();
        assert_eq!((e.seq, e.ts), (7, 1_765_242_000_999));
        assert_eq!(
            e.body,
            EventBody::ScheduleFired {
                schedule_id: "s1".into(),
                handler: "wake".into(),
                late_ms: 1234,
                args: json!({"why": "check"}),
            }
        );
        assert_eq!(serde_json::to_string(&e.to_value()).unwrap(), line);
        let line = r#"{"data":{"call_id":"c1","name":"ref_slow","outcome":"unknown"},"seq":8,"ts":1765242001000,"type":"tool.call.interrupted","v":1}"#;
        let e = Event::from_value(serde_json::from_str(line).unwrap()).unwrap();
        assert_eq!(
            e.body,
            EventBody::ToolCallInterrupted {
                args: serde_json::Value::Null,
                result: None,
                call_id: "c1".into(),
                name: "ref_slow".into(),
                outcome: "unknown".into(),
            }
        );
        assert_eq!(serde_json::to_string(&e.to_value()).unwrap(), line);
    }
}
