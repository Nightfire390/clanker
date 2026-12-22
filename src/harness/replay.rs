//! Replay (P8): rebuild a run's conversation from its append-only event file
//! without re-executing anything (no model requests, no tool calls).
//! Used by `clanker replay <run>` and `h.api.replay(run)`.

use crate::harness::events::{Event, EventBody, read_events};
use crate::harness::store::RunStore;
use std::fmt::Write as _;
use std::path::Path;

#[derive(Debug, Default, Clone, PartialEq, serde::Serialize)]
pub struct Stats {
    pub events: usize,
    pub user_messages: usize,
    pub model_responses: usize,
    pub model_interrupted: usize,
    pub model_errors: usize,
    pub tool_calls: usize,
    pub tool_results: usize,
    pub tool_interrupted: usize,
    pub schedules_fired: usize,
    pub resumes: usize,
    pub schedules_registered: usize,
    pub schedules_cancelled: usize,
    pub hooks_fired: usize,
    pub errors: usize,
    pub deltas: usize,
    pub unknown: usize,
}

pub fn stats(events: &[Event]) -> Stats {
    let mut s = Stats {
        events: events.len(),
        ..Default::default()
    };
    for e in events {
        match &e.body {
            EventBody::UserMessage { .. } => s.user_messages += 1,
            EventBody::ModelResponse { .. } => s.model_responses += 1,
            EventBody::ModelInterrupted { .. } => s.model_interrupted += 1,
            EventBody::ModelError { .. } => s.model_errors += 1,
            EventBody::ToolCall { .. } => s.tool_calls += 1,
            EventBody::ToolResult { .. } => s.tool_results += 1,
            EventBody::ToolCallInterrupted { .. } => s.tool_interrupted += 1,
            EventBody::ScheduleFired { .. } => s.schedules_fired += 1,
            EventBody::RunResumed { .. } => s.resumes += 1,
            EventBody::ScheduleRegistered { .. } => s.schedules_registered += 1,
            EventBody::ScheduleCancelled { .. } => s.schedules_cancelled += 1,
            EventBody::HookFired { .. } => s.hooks_fired += 1,
            EventBody::Error { .. } => s.errors += 1,
            EventBody::ModelDelta { .. } => s.deltas += 1,
            EventBody::Unknown { .. } => s.unknown += 1,
            _ => {}
        }
    }
    s
}

fn time(ts: i64) -> String {
    chrono::DateTime::from_timestamp_millis(ts)
        .map(|d| {
            d.with_timezone(&chrono::Local)
                .format("%Y-%m-%d %H:%M:%S %:z")
                .to_string()
        })
        .unwrap_or_default()
}

/// A readable transcript of the events.
/// One-line preview of a tool result: whitespace collapsed, at most `n` chars.
pub fn preview(content: &str, n: usize) -> String {
    let flat = content.split_whitespace().collect::<Vec<_>>().join(" ");
    if flat.chars().count() > n {
        format!("{}…", flat.chars().take(n).collect::<String>())
    } else {
        flat
    }
}

pub fn transcript(events: &[Event]) -> String {
    let mut o = String::new();
    for e in events {
        let t = time(e.ts);
        let _ = match &e.body {
            EventBody::RunCreated { name, .. } => writeln!(o, "## {name}  ({t})\n"),
            EventBody::RunResumed { generation } => {
                writeln!(o, "-- resumed (config generation {generation}) {t}\n")
            }
            EventBody::RunStopped { reason } => writeln!(o, "-- stopped: {reason} {t}\n"),
            EventBody::UserMessage {
                text,
                source,
                attachments,
            } if source.is_empty() || source == "tui" || source == "headless" => {
                writeln!(o, "> user: {text}{}\n", attachment_note(attachments))
            }
            EventBody::UserMessage {
                text,
                source,
                attachments,
            } => writeln!(
                o,
                "> user ({source}): {text}{}\n",
                attachment_note(attachments)
            ),
            EventBody::Custom { name, data } if name == "context.trimmed" => writeln!(
                o,
                "   [context trimmed: {} earlier messages not sent, ~{} of {} tokens]",
                data["omitted"], data["tokens"], data["limit"]
            ),
            EventBody::ModelRequest {
                provider, model, ..
            } => writeln!(o, "   [request {provider}/{model}]"),
            EventBody::ModelResponse {
                text,
                tool_calls,
                usage,
                ..
            } => {
                if !text.is_empty() {
                    let _ = writeln!(o, "assistant: {text}");
                }
                for c in tool_calls {
                    let _ = writeln!(o, "   ⚙ {}({})", c.name, c.args);
                }
                if usage.input + usage.output > 0 {
                    let _ = writeln!(o, "   [tokens in {} out {}]", usage.input, usage.output);
                }
                writeln!(o)
            }
            EventBody::ModelInterrupted {
                provider,
                model,
                partial,
                reason,
            } => writeln!(
                o,
                "assistant (interrupted: {reason}, {provider}/{model}, {t}): {partial}\n"
            ),
            EventBody::ModelError { error, .. } => writeln!(o, "!! model error: {error}\n"),
            EventBody::ToolCall { name, source, .. } if source != "model" => {
                writeln!(o, "   ⚙ {name} (called by {source})")
            }
            EventBody::ToolCall { .. } => Ok(()),
            EventBody::ToolResult {
                name,
                content,
                is_error,
                ..
            } => {
                let first = preview(content, 160);
                writeln!(
                    o,
                    "   ↳ {name}{}: {first}\n",
                    if *is_error { " (error)" } else { "" }
                )
            }
            EventBody::ToolCallInterrupted {
                call_id,
                name,
                outcome,
                args,
                ..
            } => {
                // Older files keep the arguments on the matching tool.call.
                let args = if args.is_null() {
                    events
                        .iter()
                        .rev()
                        .find_map(|x| match &x.body {
                            EventBody::ToolCall {
                                call_id: c, args, ..
                            } if c == call_id => Some(args.to_string()),
                            _ => None,
                        })
                        .unwrap_or_else(|| "?".into())
                } else {
                    args.to_string()
                };
                writeln!(
                    o,
                    "   ↳ {name} interrupted (outcome {outcome}) call {call_id} args {args} {t}\n"
                )
            }
            EventBody::ScheduleFired {
                schedule_id,
                handler,
                late_ms,
                args,
            } => {
                writeln!(
                    o,
                    "-- schedule {schedule_id} fired: {handler}({args}) late {late_ms} ms {t}\n"
                )
            }
            EventBody::ScheduleRegistered {
                schedule_id,
                handler,
                due,
                every_ms,
                source,
                ..
            } => {
                let every = every_ms
                    .map(|e| format!(" every {e} ms"))
                    .unwrap_or_default();
                writeln!(
                    o,
                    "-- schedule {schedule_id} registered by {source}: {handler} due {}{every}\n",
                    time(*due)
                )
            }
            EventBody::ScheduleCancelled {
                schedule_id,
                handler,
                by,
            } => writeln!(
                o,
                "-- schedule {schedule_id} ({handler}) cancelled by {by}\n"
            ),
            EventBody::HookFired {
                event,
                hook_id,
                effect,
                error,
                ..
            } if effect != "no-op" => match error {
                Some(err) => writeln!(o, "   [hook {event}#{hook_id} failed: {err}]"),
                None => writeln!(o, "   [hook {event}#{hook_id} {effect}]"),
            },
            EventBody::HookFired { .. } | EventBody::ModelDelta { .. } => Ok(()),
            EventBody::Error {
                source,
                message,
                fatal,
            } => writeln!(
                o,
                "!! {}error in {source}: {message}\n",
                if *fatal { "fatal " } else { "" }
            ),
            EventBody::ServerToolCall {
                id,
                name,
                summary,
                status,
                phase,
                display,
                hidden,
                ..
            } => {
                // Only the latest state of each hosted call is printed.
                let _ = phase;
                let later = events.iter().any(|x| {
                    x.seq > e.seq
                        && matches!(&x.body, EventBody::ServerToolCall { id: i, .. } if i == id)
                });
                if later || *hidden {
                    Ok(())
                } else {
                    let line = match display {
                        Some(d) => d.clone(),
                        None => {
                            let args = if summary.is_empty() {
                                String::new()
                            } else {
                                format!(" ({summary})")
                            };
                            format!("◆ server · {name}{args} · {status}")
                        }
                    };
                    writeln!(o, "   {line}\n")
                }
            }
            EventBody::Notice { text, level } => writeln!(o, "   • [{level}] {text}\n"),
            EventBody::Custom { name, data } => writeln!(o, "   [custom {name}: {data}]"),
            EventBody::Imported { from, id } => writeln!(o, "-- imported from {from} {id}\n"),
            EventBody::Unknown { type_name, .. } => writeln!(o, "   [unknown event {type_name}]"),
        };
    }
    o
}

/// The run's recorded event sequence as JSON lines (what `clanker replay
/// --events` prints): read from the file only, nothing re-executes.
pub fn event_lines(data: &Path, query: &str) -> anyhow::Result<Vec<String>> {
    let store = RunStore::new(data)?;
    let id = store.find(query)?;
    Ok(read_events(&store.conversation(&id)?)?
        .iter()
        .map(|e| serde_json::to_string(e).unwrap_or_default())
        .collect())
}

/// `clanker replay <run>`: prints the transcript (`--raw` the file, `--events`
/// one JSON object per event, as read and normalized) and returns the exit code.
pub fn print(data: &Path, query: &str, raw: bool, events: bool) -> i32 {
    let store = match RunStore::new(data) {
        Ok(s) => s,
        Err(e) => {
            eprintln!("replay: {e:#}");
            return 1;
        }
    };
    let _ = crate::harness::store::import_legacy_sessions(data, &store);
    let res = store
        .find(query)
        .and_then(|id| Ok((store.conversation(&id)?, store.meta(&id).ok())));
    let (path, meta) = match res {
        Ok(p) => p,
        Err(e) => {
            eprintln!("replay: {e:#}");
            return 1;
        }
    };
    if raw {
        match std::fs::read_to_string(&path) {
            Ok(s) => print!("{s}"),
            Err(e) => {
                eprintln!("replay: {e}");
                return 1;
            }
        }
        return 0;
    }
    match read_events(&path) {
        Ok(_) if events => match event_lines(data, query) {
            Ok(lines) => {
                for l in lines {
                    println!("{l}");
                }
                0
            }
            Err(e) => {
                eprintln!("replay: {e:#}");
                1
            }
        },
        Ok(evs) => {
            let mut text = transcript(&evs);
            // The run may have been renamed since `run.created`.
            if let (Some(m), Some(rest)) = (&meta, text.strip_prefix("## ")) {
                if let Some((created, tail)) = rest.split_once("  (") {
                    if created != m.name {
                        text = format!("## {}  (created as \"{created}\", {tail}", m.name);
                    }
                }
            }
            print!("{text}");
            let s = stats(&evs);
            println!(
                "-- {} events · {} user · {} responses · {} tool calls · {} interrupted · {} schedule fires",
                s.events,
                s.user_messages,
                s.model_responses,
                s.tool_calls,
                s.model_interrupted + s.tool_interrupted,
                s.schedules_fired
            );
            0
        }
        Err(e) => {
            eprintln!("replay: {e:#}");
            1
        }
    }
}

/// `h.api.replay(run)`: the run rebuilt from its file, without re-executing
/// anything: `{ run, count = n, events = {...}, stats = {...}, transcript = "...",
/// messages = {...} }`. `events` is the recorded event sequence itself
/// (`{seq, ts, run_id, type, data}` tables), in file order.
pub fn install(lua: &mlua::Lua, api: &mlua::Table) -> mlua::Result<()> {
    use crate::harness::vm::{ctx, rt_err, to_lua};
    api.set(
        "replay",
        lua.create_function(|lua, q: mlua::Value| {
            let (host, _) = ctx(lua)?;
            // Works for runs not loaded in this process too (no RunRt needed).
            let id = match &q {
                mlua::Value::String(s) => host
                    .runs_store
                    .find(&s.to_string_lossy())
                    .map_err(|e| rt_err(format!("{e:#}")))?,
                _ => crate::harness::api::run::resolve_run(&host, &q)?.id.clone(),
            };
            let path = host
                .runs_store
                .conversation(&id)
                .map_err(|e| rt_err(format!("{e:#}")))?;
            let evs = read_events(&path).map_err(|e| rt_err(format!("{e:#}")))?;
            let t = lua.create_table()?;
            t.set("run", id)?;
            t.set("count", evs.len())?;
            let list = lua.create_table()?;
            for (i, e) in evs.iter().enumerate() {
                list.set(
                    i + 1,
                    to_lua(lua, &serde_json::to_value(e).unwrap_or_default())?,
                )?;
            }
            t.set("events", list)?;
            t.set(
                "stats",
                to_lua(lua, &serde_json::to_value(stats(&evs)).unwrap_or_default())?,
            )?;
            t.set("transcript", transcript(&evs))?;
            t.set(
                "messages",
                crate::harness::api::run::messages_to_lua(
                    lua,
                    &crate::harness::api::run::events_to_messages(&evs, true),
                )?,
            )?;
            Ok(t)
        })?,
    )
}

/// "  [+ Pasted text (4,812 lines)]" for each attachment.
fn attachment_note(a: &[crate::harness::events::AttachmentRec]) -> String {
    let mut out = String::new();
    for a in a {
        let _ = write!(
            out,
            "\n  [+ {} ({} lines, {} bytes)]",
            a.name, a.lines, a.size
        );
    }
    out
}
