//! Everything-is-a-file storage (T5) under the data directory:
//!
//! ```text
//! <data>/runs/<id>/conversation.jsonl   append-only event log
//! <data>/runs/<id>/meta.json            name, timestamps, config-owned fields
//! <data>/runs/<id>/state/<key>.json     run-scoped state
//! <data>/state/<key>.json               h.api.state (default namespace)
//! <data>/state/<ns>/<key>.json          other h.api.state namespaces
//! <data>/schedules.json                 durable schedules (one file, atomic writes)
//! <data>/harness.jsonl                  harness-level events (schedules without a run)
//! <data>/logs/harness.log               h.api.log output
//! ```
//!
//! Secrets never live here (spec Q5): they come from environment variables or
//! `<config>/secrets.toml`, read only through `h.api.secret`.

use crate::harness::events::{EventBody, EventWriter, ToolCallRec, Usage, now_ms};
use crate::provider::{ChatMessage, Role};
use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use std::path::{Path, PathBuf};

pub fn valid_name(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 128
        && !s.starts_with('.')
        && s.chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
}

pub fn valid_id(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 64
        && s.chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

pub fn new_id() -> String {
    use std::sync::atomic::{AtomicU32, Ordering};
    static N: AtomicU32 = AtomicU32::new(0);
    let t = chrono::Local::now();
    let salt = (t.timestamp_subsec_nanos()
        ^ std::process::id().rotate_left(16)
        ^ N.fetch_add(0x9e37, Ordering::Relaxed))
        & 0xffff;
    format!("{}-{:04x}", t.format("%Y%m%d-%H%M%S"), salt)
}

/// Atomic JSON write: temp file + rename.
pub fn write_json(path: &Path, v: &impl Serialize) -> Result<()> {
    if let Some(d) = path.parent() {
        std::fs::create_dir_all(d).with_context(|| format!("creating {}", d.display()))?;
    }
    let tmp = path.with_extension(format!("tmp{}", std::process::id()));
    std::fs::write(&tmp, serde_json::to_vec_pretty(v)?)
        .with_context(|| format!("writing {}", tmp.display()))?;
    std::fs::rename(&tmp, path).with_context(|| format!("writing {}", path.display()))?;
    Ok(())
}

fn read_json<T: for<'de> Deserialize<'de>>(path: &Path) -> Result<Option<T>> {
    match std::fs::read(path) {
        Ok(b) => {
            Ok(Some(serde_json::from_slice(&b).with_context(|| {
                format!("{} is corrupt", path.display())
            })?))
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e).with_context(|| format!("reading {}", path.display())),
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RunMeta {
    pub id: String,
    pub name: String,
    pub created: i64,
    pub updated: i64,
    /// Free-form fields owned by the config (`run:set_meta`).
    #[serde(default)]
    pub fields: Map<String, Value>,
    /// Hash (FNV-1a 64, hex) of the config source that created the run.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub config_hash: Option<String>,
    /// `"provider/model"` of the run's latest model request.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    /// The run that started this one (`loop.start{ parent = ... }`, or the
    /// run whose task called `loop.start`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent: Option<String>,
    /// Runs this run may read through `harness_run_read` (`run:share`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub shared: Vec<String>,
}

#[derive(Debug, Clone)]
pub struct RunStore {
    pub root: PathBuf,
}

impl RunStore {
    pub fn new(data: &Path) -> Result<Self> {
        let root = data.join("runs");
        std::fs::create_dir_all(&root).with_context(|| format!("creating {}", root.display()))?;
        Ok(Self { root })
    }

    pub fn dir(&self, id: &str) -> Result<PathBuf> {
        if !valid_id(id) {
            bail!("invalid run id '{id}'");
        }
        Ok(self.root.join(id))
    }

    pub fn conversation(&self, id: &str) -> Result<PathBuf> {
        Ok(self.dir(id)?.join("conversation.jsonl"))
    }

    pub fn exists(&self, id: &str) -> bool {
        self.dir(id)
            .map(|d| d.join("meta.json").exists())
            .unwrap_or(false)
    }

    pub fn create(
        &self,
        name: &str,
        fields: Map<String, Value>,
        config_hash: Option<String>,
        parent: Option<String>,
    ) -> Result<(RunMeta, EventWriter)> {
        let mut id = new_id();
        while self.exists(&id) {
            id = new_id();
        }
        let t = now_ms();
        let meta = RunMeta {
            id: id.clone(),
            name: name.to_string(),
            created: t,
            updated: t,
            fields,
            config_hash,
            model: None,
            parent,
            shared: vec![],
        };
        self.save_meta(&meta)?;
        let mut w = EventWriter::open(&self.conversation(&id)?, &id)?;
        w.append(EventBody::RunCreated {
            name: name.to_string(),
            meta: Value::Object(meta.fields.clone()),
        })?;
        Ok((meta, w))
    }

    pub fn save_meta(&self, m: &RunMeta) -> Result<()> {
        write_json(&self.dir(&m.id)?.join("meta.json"), m)
    }

    pub fn meta(&self, id: &str) -> Result<RunMeta> {
        read_json(&self.dir(id)?.join("meta.json"))?.with_context(|| format!("no run '{id}'"))
    }

    /// All runs, most recently updated first.
    pub fn list(&self) -> Vec<RunMeta> {
        let mut v: Vec<RunMeta> = std::fs::read_dir(&self.root)
            .into_iter()
            .flatten()
            .flatten()
            .filter_map(|e| e.file_name().to_str().map(str::to_string))
            .filter_map(|id| self.meta(&id).ok())
            .collect();
        v.sort_by(|a, b| b.updated.cmp(&a.updated).then(b.id.cmp(&a.id)));
        v
    }

    /// Resolve "last", an exact id, a unique id prefix, or an exact name.
    pub fn find(&self, q: &str) -> Result<String> {
        let q = q.trim();
        let all = self.list();
        if q == "last" || q.is_empty() {
            return all.first().map(|m| m.id.clone()).context("no runs yet");
        }
        if let Some(m) = all.iter().find(|m| m.id == q) {
            return Ok(m.id.clone());
        }
        let pre: Vec<&RunMeta> = all.iter().filter(|m| m.id.starts_with(q)).collect();
        if pre.len() == 1 {
            return Ok(pre[0].id.clone());
        }
        let named: Vec<&RunMeta> = all.iter().filter(|m| m.name == q).collect();
        if let Some(m) = named.first() {
            return Ok(m.id.clone());
        }
        if pre.len() > 1 {
            bail!("'{q}' matches {} runs; use more of the id", pre.len());
        }
        bail!("no run matches '{q}'")
    }

    /// Delete a run directory (a config-initiated, user-facing action).
    pub fn delete(&self, id: &str) -> Result<()> {
        let d = self.dir(id)?;
        if d.exists() {
            std::fs::remove_dir_all(&d).with_context(|| format!("deleting {}", d.display()))?;
        }
        Ok(())
    }
}

/// Key/value JSON files: one directory per namespace, one file per key.
#[derive(Debug, Clone)]
pub struct StateStore {
    pub root: PathBuf,
}

impl StateStore {
    pub fn new(root: PathBuf) -> Self {
        Self { root }
    }

    fn file(&self, key: &str) -> Result<PathBuf> {
        if !valid_name(key) {
            bail!("invalid state key '{key}' (letters, digits, - _ . ; max 128)");
        }
        Ok(self.root.join(format!("{key}.json")))
    }

    pub fn get(&self, key: &str) -> Result<Option<Value>> {
        read_json(&self.file(key)?)
    }

    pub fn set(&self, key: &str, v: &Value) -> Result<()> {
        if v.is_null() {
            return self.delete(key);
        }
        write_json(&self.file(key)?, v)
    }

    pub fn delete(&self, key: &str) -> Result<()> {
        match std::fs::remove_file(self.file(key)?) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e.into()),
            _ => Ok(()),
        }
    }

    pub fn keys(&self) -> Vec<String> {
        let mut v: Vec<String> = std::fs::read_dir(&self.root)
            .into_iter()
            .flatten()
            .flatten()
            .filter_map(|e| {
                e.file_name()
                    .to_str()
                    .and_then(|n| n.strip_suffix(".json"))
                    .map(str::to_string)
            })
            .filter(|k| valid_name(k))
            .collect();
        v.sort();
        v
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Schedule {
    pub id: String,
    pub handler: String,
    /// Next fire time, unix ms.
    pub due: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub every_ms: Option<i64>,
    #[serde(default)]
    pub args: Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub run: Option<String>,
    pub created: i64,
    /// "config" or "model" (added through `harness_schedule_add`).
    #[serde(default)]
    pub source: String,
    #[serde(default)]
    pub fired: u64,
}

/// Durable schedules: one JSON file, `<data>/schedules.json` (spec §5),
/// rewritten atomically (temp file + rename) on every change.
#[derive(Debug, Clone)]
pub struct ScheduleStore {
    pub file: PathBuf,
}

#[derive(Serialize, Deserialize, Default)]
struct ScheduleFile {
    #[serde(default)]
    version: u32,
    #[serde(default)]
    schedules: Vec<Schedule>,
}

impl ScheduleStore {
    pub fn new(data: &Path) -> Result<Self> {
        std::fs::create_dir_all(data)?;
        Ok(Self {
            file: data.join("schedules.json"),
        })
    }
    fn load(&self) -> Result<Vec<Schedule>> {
        Ok(read_json::<ScheduleFile>(&self.file)?
            .unwrap_or_default()
            .schedules)
    }
    fn save(&self, mut v: Vec<Schedule>) -> Result<()> {
        v.sort_by(|a, b| a.due.cmp(&b.due).then(a.id.cmp(&b.id)));
        write_json(
            &self.file,
            &ScheduleFile {
                version: 1,
                schedules: v,
            },
        )
    }
    pub fn put(&self, s: &Schedule) -> Result<()> {
        if !valid_id(&s.id) {
            bail!("invalid schedule id '{}'", s.id);
        }
        let mut v = self.load()?;
        v.retain(|x| x.id != s.id);
        v.push(s.clone());
        self.save(v)
    }
    pub fn get(&self, id: &str) -> Result<Option<Schedule>> {
        Ok(self.load()?.into_iter().find(|s| s.id == id))
    }
    pub fn remove(&self, id: &str) -> Result<bool> {
        let mut v = self.load()?;
        let n = v.len();
        v.retain(|x| x.id != id);
        if v.len() == n {
            return Ok(false);
        }
        self.save(v)?;
        Ok(true)
    }
    /// All schedules, soonest first.
    pub fn list(&self) -> Vec<Schedule> {
        let mut v = self.load().unwrap_or_default();
        v.sort_by(|a, b| a.due.cmp(&b.due).then(a.id.cmp(&b.id)));
        v
    }
}

/// One-time migration of the v0.11 data layout to the spec §5 layout:
/// `schedules/<id>.json` files become `schedules.json` (the old directory is
/// renamed `schedules.v011-migrated`), and default-namespace state moves
/// from `state/global/<key>.json` to `state/<key>.json`. Returns notes for
/// the log. Safe to run on every start (it does nothing once migrated).
pub fn migrate_v011(data: &Path) -> Result<Vec<String>> {
    let mut notes = vec![];
    let old = data.join("schedules");
    if old.is_dir() {
        let store = ScheduleStore::new(data)?;
        let mut have = store.load()?;
        let mut n = 0;
        let mut names: Vec<PathBuf> = std::fs::read_dir(&old)?
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.extension().is_some_and(|x| x == "json"))
            .collect();
        names.sort();
        for p in names {
            match read_json::<Schedule>(&p) {
                Ok(Some(s)) if !have.iter().any(|x| x.id == s.id) => {
                    have.push(s);
                    n += 1;
                }
                Ok(_) => {}
                Err(e) => notes.push(format!("migration: skipped {}: {e:#}", p.display())),
            }
        }
        store.save(have)?;
        let mut dest = data.join("schedules.v011-migrated");
        let mut i = 1;
        while dest.exists() {
            i += 1;
            dest = data.join(format!("schedules.v011-migrated.{i}"));
        }
        std::fs::rename(&old, &dest)?;
        notes.push(format!(
            "migrated {n} schedule(s) to schedules.json (old files kept in {})",
            dest.display()
        ));
    }
    let g = data.join("state").join("global");
    if g.is_dir() {
        let root = data.join("state");
        let (mut moved, mut kept) = (0, 0);
        for e in std::fs::read_dir(&g)?.flatten() {
            let p = e.path();
            let Some(name) = p.file_name().map(|n| n.to_owned()) else {
                continue;
            };
            let to = root.join(&name);
            if p.is_file() && !to.exists() {
                std::fs::rename(&p, &to)?;
                moved += 1;
            } else {
                kept += 1;
            }
        }
        if kept == 0 {
            let _ = std::fs::remove_dir(&g);
        }
        notes.push(format!(
            "migrated {moved} state key(s) from state/global/ to state/{}",
            if kept > 0 {
                format!(" ({kept} left in state/global/ because the name already exists)")
            } else {
                String::new()
            }
        ));
    }
    Ok(notes)
}

#[derive(Deserialize)]
struct LegacySession {
    id: String,
    name: String,
    created_at: i64,
    updated_at: i64,
    #[serde(default)]
    provider: Option<String>,
    #[serde(default)]
    model: Option<String>,
    #[serde(default)]
    messages: Vec<ChatMessage>,
}

/// One-time import of v0.4 `sessions/*.json` into runs (originals are kept).
/// Returns how many sessions were converted.
pub fn import_legacy_sessions(data: &Path, runs: &RunStore) -> Result<usize> {
    let dir = data.join("sessions");
    let marker = dir.join(".imported-v0.5");
    if !dir.is_dir() || marker.exists() {
        return Ok(0);
    }
    let mut n = 0;
    for e in std::fs::read_dir(&dir)?.flatten() {
        let p = e.path();
        if p.extension().and_then(|x| x.to_str()) != Some("json") {
            continue;
        }
        let Ok(bytes) = std::fs::read(&p) else {
            continue;
        };
        let Ok(s) = serde_json::from_slice::<LegacySession>(&bytes) else {
            continue;
        };
        if !valid_id(&s.id) || runs.exists(&s.id) {
            continue;
        }
        let mut fields = Map::new();
        if let (Some(p), Some(m)) = (&s.provider, &s.model) {
            fields.insert("model".into(), json!(format!("{p}/{m}")));
        }
        let meta = RunMeta {
            id: s.id.clone(),
            name: s.name.clone(),
            created: s.created_at * 1000,
            updated: s.updated_at * 1000,
            fields: fields.clone(),
            config_hash: None,
            model: None,
            parent: None,
            shared: vec![],
        };
        runs.save_meta(&meta)?;
        let mut w = EventWriter::open(&runs.conversation(&s.id)?, &s.id)?;
        w.append(EventBody::RunCreated {
            name: s.name.clone(),
            meta: Value::Object(fields),
        })?;
        w.append(EventBody::Imported {
            from: "session".into(),
            id: s.id.clone(),
        })?;
        let (prov, model) = (s.provider.unwrap_or_default(), s.model.unwrap_or_default());
        for m in s.messages {
            let body = match m.role {
                Role::User => EventBody::UserMessage {
                    text: m.content,
                    source: "import".into(),
                    attachments: vec![],
                },
                Role::Assistant => EventBody::ModelResponse {
                    provider: prov.clone(),
                    model: model.clone(),
                    text: m.content,
                    tool_calls: m
                        .tool_calls
                        .into_iter()
                        .map(|c| ToolCallRec {
                            args: serde_json::from_str(&c.arguments).unwrap_or(json!({})),
                            id: c.id,
                            name: c.name,
                            signature: c.signature,
                        })
                        .collect(),
                    usage: Usage::default(),
                    original: None,
                },
                Role::Tool => EventBody::ToolResult {
                    call_id: m.tool_call_id.unwrap_or_default(),
                    name: m.tool_name.unwrap_or_default(),
                    content: m.content,
                    is_error: false,
                    original: None,
                },
                Role::System | Role::Notice => EventBody::Notice {
                    text: m.content,
                    level: "info".into(),
                },
                Role::Error => EventBody::Notice {
                    text: m.content,
                    level: "error".into(),
                },
            };
            w.append(body)?;
        }
        n += 1;
    }
    std::fs::write(&marker, format!("imported {n} sessions into runs/\n"))?;
    Ok(n)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::harness::events::read_events;

    pub fn tmp(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!(
            "clanker-st-{tag}-{}-{}",
            std::process::id(),
            now_ms()
        ));
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn runs_create_list_find_delete() {
        let d = tmp("runs");
        let rs = RunStore::new(&d).unwrap();
        let (a, _) = rs.create("alpha", Map::new(), None, None).unwrap();
        std::thread::sleep(std::time::Duration::from_millis(5));
        let (b, _) = rs.create("beta", Map::new(), None, None).unwrap();
        let mut b2 = b.clone();
        b2.updated += 10;
        rs.save_meta(&b2).unwrap();
        assert_eq!(rs.list()[0].id, b.id);
        assert_eq!(rs.find("last").unwrap(), b.id);
        assert_eq!(rs.find("alpha").unwrap(), a.id);
        assert!(rs.find("nope").is_err());
        let evs = read_events(&rs.conversation(&a.id).unwrap()).unwrap();
        assert_eq!(evs[0].body.type_name(), "run.created");
        rs.delete(&a.id).unwrap();
        assert!(!rs.exists(&a.id));
        let _ = std::fs::remove_dir_all(d);
    }

    #[test]
    fn state_store_rejects_bad_keys() {
        let d = tmp("state");
        let s = StateStore::new(d.join("ns"));
        s.set("a.b", &json!({"x": 1})).unwrap();
        assert_eq!(s.get("a.b").unwrap(), Some(json!({"x": 1})));
        assert!(s.set("../evil", &json!(1)).is_err());
        assert!(s.set(".hidden", &json!(1)).is_err());
        assert_eq!(s.keys(), vec!["a.b".to_string()]);
        s.set("a.b", &Value::Null).unwrap();
        assert!(s.keys().is_empty());
        let _ = std::fs::remove_dir_all(d);
    }

    #[test]
    fn imports_legacy_sessions_once() {
        let d = tmp("import");
        std::fs::create_dir_all(d.join("sessions")).unwrap();
        let sess = json!({
            "version": 1, "id": "20250101-000000-abcd", "name": "old chat",
            "created_at": 1, "updated_at": 2, "provider": "openai", "model": "gpt",
            "messages": [
                {"role": "user", "content": "hi"},
                {"role": "assistant", "content": "", "tool_calls": [{"id": "c1", "name": "web_search", "arguments": "{\"query\":\"x\"}"}]},
                {"role": "tool", "content": "res", "tool_call_id": "c1", "tool_name": "web_search"},
                {"role": "assistant", "content": "done"}
            ]
        });
        std::fs::write(
            d.join("sessions/20250101-000000-abcd.json"),
            sess.to_string(),
        )
        .unwrap();
        let rs = RunStore::new(&d).unwrap();
        assert_eq!(import_legacy_sessions(&d, &rs).unwrap(), 1);
        assert_eq!(import_legacy_sessions(&d, &rs).unwrap(), 0);
        let evs = read_events(&rs.conversation("20250101-000000-abcd").unwrap()).unwrap();
        let types: Vec<String> = evs.iter().map(|e| e.body.type_name()).collect();
        assert_eq!(
            types,
            [
                "run.created",
                "imported",
                "user.message",
                "model.response",
                "tool.result",
                "model.response"
            ]
        );
        assert_eq!(
            rs.meta("20250101-000000-abcd").unwrap().fields["model"],
            "openai/gpt"
        );
        let _ = std::fs::remove_dir_all(d);
    }
}
