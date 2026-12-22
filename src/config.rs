//! Configuration value types used by the harness: provider entries (from
//! `h.api.model.provider`), guarded-fetch limits, Lua limits, and the data/config
//! directory helpers (with one-time migration from the pre-rename byok-tui dirs).
//!
//! Keys are wrapped in [`Secret`], whose `Debug` impl never prints the value.

use directories::ProjectDirs;
use serde::Deserialize;
use std::collections::BTreeMap;
use std::fmt;
use std::path::{Path, PathBuf};

/// Environment lookup, injectable so tests never touch the real process env.
pub type EnvLookup<'a> = &'a dyn Fn(&str) -> Option<String>;

/// A secret string (API key, auth header value). `Debug` prints `Secret(***)`.
#[derive(Clone, Default, Deserialize, PartialEq, Eq)]
#[serde(transparent)]
pub struct Secret(String);

impl Secret {
    pub fn new(s: impl Into<String>) -> Self {
        Self(s.into())
    }
    pub fn expose(&self) -> &str {
        &self.0
    }
    pub fn is_empty(&self) -> bool {
        self.0.trim().is_empty()
    }
}

impl Drop for Secret {
    fn drop(&mut self) {
        zeroize::Zeroize::zeroize(&mut self.0);
    }
}

impl fmt::Debug for Secret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Secret(***)")
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ProviderKind {
    #[serde(alias = "openai", alias = "openai_compatible", alias = "openai-compat")]
    OpenaiCompatible,
    #[serde(alias = "responses", alias = "openai_responses")]
    OpenaiResponses,
    #[serde(alias = "claude")]
    Anthropic,
    #[serde(alias = "google")]
    Gemini,
}

impl ProviderKind {
    pub fn label(self) -> &'static str {
        match self {
            Self::OpenaiCompatible => "openai-compatible",
            Self::OpenaiResponses => "openai-responses",
            Self::Anthropic => "anthropic",
            Self::Gemini => "gemini",
        }
    }
    pub fn default_base_url(self) -> &'static str {
        match self {
            Self::OpenaiCompatible => "https://api.openai.com/v1",
            Self::OpenaiResponses => "https://api.openai.com/v1",
            Self::Anthropic => "https://api.anthropic.com",
            Self::Gemini => "https://generativelanguage.googleapis.com",
        }
    }
    pub fn default_key_env(self) -> &'static str {
        match self {
            Self::OpenaiCompatible => "OPENAI_API_KEY",
            Self::OpenaiResponses => "OPENAI_API_KEY",
            Self::Anthropic => "ANTHROPIC_API_KEY",
            Self::Gemini => "GEMINI_API_KEY",
        }
    }
}

/// How a provider authenticates requests.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ProviderAuth {
    /// Standard API key (api_key_env or inline api_key).
    #[default]
    ApiKey,
    /// Official OpenAI Sign in with ChatGPT subscription OAuth.
    #[serde(alias = "chatgpt-oauth", alias = "siwc")]
    Chatgpt,
    /// Unofficial / experimental xAI Grok subscription OAuth (requires unofficial = true).
    #[serde(alias = "grok")]
    GrokOauth,
}

fn default_true() -> bool {
    true
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProviderConfig {
    pub kind: ProviderKind,
    #[serde(default)]
    pub base_url: Option<String>,
    /// Inline key (discouraged; prefer `api_key_env`).
    #[serde(default)]
    pub api_key: Option<Secret>,
    /// Name of the environment variable holding the key.
    #[serde(default)]
    pub api_key_env: Option<String>,
    #[serde(default)]
    pub models: Vec<String>,
    #[serde(default)]
    pub default_model: Option<String>,
    #[serde(default)]
    pub max_tokens: Option<u32>,
    #[serde(default)]
    pub temperature: Option<f32>,
    /// Context window (tokens) for every model of this provider.
    #[serde(default)]
    pub context_window: Option<u64>,
    /// Per-model context windows (override `context_window`).
    #[serde(default)]
    pub context_windows: BTreeMap<String, u64>,
    /// OpenAI-compatible only: request `stream_options.include_usage`.
    #[serde(default = "default_true")]
    pub stream_usage: bool,
    /// Authentication mode: api-key (default), chatgpt, or grok-oauth.
    #[serde(default)]
    pub auth: ProviderAuth,
    /// Required opt-in flag (true) for unofficial OAuth providers such as grok-oauth.
    #[serde(default)]
    pub unofficial: bool,
    /// Hosted (server-side) tools for `openai-responses` providers, e.g.
    /// `"x_search"` or `"web_search"`. The provider runs them itself.
    #[serde(default)]
    pub server_tools: Vec<String>,
    /// Extra HTTP headers (values treated as secrets).
    #[serde(default)]
    pub headers: BTreeMap<String, Secret>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum KeySource {
    Inline,
    Env(String),
    Missing(String),
}

impl ProviderConfig {
    #[cfg(test)]
    pub fn new(kind: ProviderKind) -> Self {
        Self {
            kind,
            base_url: None,
            api_key: None,
            api_key_env: None,
            models: vec![],
            default_model: None,
            max_tokens: None,
            temperature: None,
            context_window: None,
            context_windows: BTreeMap::new(),
            stream_usage: true,
            auth: ProviderAuth::ApiKey,
            unofficial: false,
            server_tools: vec![],
            headers: BTreeMap::new(),
        }
    }

    /// Whether requests for this provider go through the Responses API
    /// (same rule as [`crate::provider::build_provider_with_auth`]).
    pub fn uses_responses(&self) -> bool {
        self.kind == ProviderKind::OpenaiResponses || self.auth != ProviderAuth::ApiKey
    }

    /// Check and normalize `server_tools`: entries are trimmed, must be
    /// non-empty, duplicates are dropped (first occurrence wins), and the
    /// list is only allowed on providers that speak the Responses API.
    pub fn validate_server_tools(&mut self, name: &str) -> Result<(), String> {
        let mut out: Vec<String> = Vec::new();
        for t in &self.server_tools {
            let t = t.trim();
            if t.is_empty() {
                return Err(format!(
                    "provider '{name}': server_tools entries must be non-empty strings"
                ));
            }
            if !out.iter().any(|o| o == t) {
                out.push(t.to_string());
            }
        }
        if !out.is_empty() && !self.uses_responses() {
            return Err(format!(
                r#"provider '{name}': server_tools is only supported by kind = "openai-responses" (or auth = "chatgpt" / "grok-oauth"), not kind = "{}""#,
                self.kind.label()
            ));
        }
        self.server_tools = out;
        Ok(())
    }

    pub fn base_url(&self) -> String {
        self.base_url
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(self.kind.default_base_url())
            .trim_end_matches('/')
            .to_string()
    }

    pub fn default_model(&self) -> Option<String> {
        self.default_model
            .clone()
            .filter(|m| !m.trim().is_empty())
            .or_else(|| self.models.first().cloned())
    }

    /// Models for the picker: the configured list plus the default model.
    pub fn all_models(&self) -> Vec<String> {
        let mut v = self.models.clone();
        if let Some(d) = self.default_model() {
            if !v.contains(&d) {
                v.insert(0, d);
            }
        }
        v
    }

    pub fn resolve_key(&self, env: EnvLookup) -> (Option<Secret>, KeySource) {
        if let Some(k) = &self.api_key {
            if !k.is_empty() {
                return (Some(k.clone()), KeySource::Inline);
            }
        }
        let var = self
            .api_key_env
            .clone()
            .unwrap_or_else(|| self.kind.default_key_env().to_string());
        match env(&var) {
            Some(v) if !v.trim().is_empty() => (Some(Secret::new(v.trim())), KeySource::Env(var)),
            _ => (None, KeySource::Missing(var)),
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct FetchConfig {
    pub timeout_secs: u64,
    pub max_bytes: usize,
    /// Max characters of page text handed back to the model.
    pub max_chars: usize,
    /// Opt-in exceptions to the private-address block, e.g. `["198.18.0.0/15"]`
    /// when a fake-IP DNS proxy (Clash/Surge TUN) maps every host into that range.
    pub allow_cidrs: Vec<String>,
}

impl Default for FetchConfig {
    fn default() -> Self {
        Self {
            timeout_secs: 15,
            max_bytes: 2_000_000,
            max_chars: 20_000,
            allow_cidrs: vec![],
        }
    }
}

#[derive(Debug, Clone, Deserialize, PartialEq)]
#[serde(deny_unknown_fields, default)]
pub struct LuaLimits {
    pub timeout_ms: u64,
    pub memory_mb: u64,
}

impl Default for LuaLimits {
    fn default() -> Self {
        Self {
            timeout_ms: 10_000,
            memory_mb: 64,
        }
    }
}

/// What the conversation file records beyond the core events
/// (`h.api.config.set{ record = {...} }`).
#[derive(Debug, Clone, Deserialize, PartialEq)]
#[serde(deny_unknown_fields, default)]
pub struct RecordConfig {
    /// Record streamed text as `model.delta` events.
    pub deltas: bool,
    /// Coalesce deltas: write a batch at most every `delta_ms` ...
    pub delta_ms: u64,
    /// ... or as soon as it holds `delta_chars` characters.
    pub delta_chars: usize,
}

impl Default for RecordConfig {
    fn default() -> Self {
        Self {
            deltas: true,
            delta_ms: 250,
            delta_chars: 1000,
        }
    }
}

/// Cooperative cancellation (`h.api.config.set{ cancel = {...} }`).
#[derive(Debug, Clone, Deserialize, PartialEq)]
#[serde(deny_unknown_fields, default)]
pub struct CancelConfig {
    /// How long a cancelled tool handler may keep running to clean up and
    /// return (or report) before it is abandoned with outcome "unknown".
    pub grace_ms: u64,
}

impl Default for CancelConfig {
    fn default() -> Self {
        Self { grace_ms: 2000 }
    }
}

pub fn project_dirs() -> Option<ProjectDirs> {
    ProjectDirs::from("", "", "clanker")
}

/// Pre-rename (v0.1/v0.2) locations, read for back-compat.
pub fn legacy_project_dirs() -> Option<ProjectDirs> {
    ProjectDirs::from("", "", "byok-tui")
}

pub fn default_config_dir() -> Option<PathBuf> {
    project_dirs().map(|d| d.config_dir().to_path_buf())
}

pub fn default_data_dir() -> Option<PathBuf> {
    project_dirs().map(|d| d.data_dir().to_path_buf())
}

pub fn legacy_data_dir() -> Option<PathBuf> {
    legacy_project_dirs().map(|d| d.data_dir().to_path_buf())
}

/// Copy legacy sessions into the new data dir, once: only when the new dir has
/// no sessions yet. Old files are left in place. Returns how many were copied.
pub fn migrate_data_dir(new: &Path, old: &Path, notes: &mut Vec<String>) -> usize {
    let json_files = |dir: &Path| -> Vec<PathBuf> {
        std::fs::read_dir(dir)
            .into_iter()
            .flatten()
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.extension().is_some_and(|x| x == "json"))
            .collect()
    };
    let (new_s, old_s) = (new.join("sessions"), old.join("sessions"));
    if !json_files(&new_s).is_empty() {
        return 0;
    }
    let old_files = json_files(&old_s);
    if old_files.is_empty() || std::fs::create_dir_all(&new_s).is_err() {
        return 0;
    }
    let mut n = 0;
    for f in old_files {
        if let Some(name) = f.file_name() {
            if std::fs::copy(&f, new_s.join(name)).is_ok() {
                n += 1;
            }
        }
    }
    if n > 0 {
        notes.push(format!(
            "Migrated {n} session(s) from byok-tui (originals kept)"
        ));
    }
    n
}

/// Name of the provider synthesized from OPENAI_* env vars when no providers are configured.
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn debug_never_leaks_keys() {
        let mut p = ProviderConfig::new(ProviderKind::Anthropic);
        p.api_key = Some(Secret::new("sk-ant-inline-secret"));
        let dbg = format!("{p:?}");
        assert!(!dbg.contains("sk-ant-inline-secret"));
        assert!(dbg.contains("Secret(***)"));
    }

    #[test]
    fn key_resolution_order() {
        let env = |k: &str| (k == "MY_OPENAI").then(|| "sk-env".to_string());
        let mut openai = ProviderConfig::new(ProviderKind::OpenaiCompatible);
        openai.api_key_env = Some("MY_OPENAI".into());
        let (k, src) = openai.resolve_key(&env);
        assert_eq!(k.unwrap().expose(), "sk-env");
        assert_eq!(src, KeySource::Env("MY_OPENAI".into()));
        let mut claude = ProviderConfig::new(ProviderKind::Anthropic);
        claude.api_key = Some(Secret::new("sk-ant-inline-secret"));
        let (k, src) = claude.resolve_key(&env);
        assert_eq!(k.unwrap().expose(), "sk-ant-inline-secret");
        assert_eq!(src, KeySource::Inline);
        let (k, src) = ProviderConfig::new(ProviderKind::Gemini).resolve_key(&|_| None);
        assert!(k.is_none());
        assert_eq!(src, KeySource::Missing("GEMINI_API_KEY".into()));
    }

    fn tmp(tag: &str) -> PathBuf {
        let n = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let d = std::env::temp_dir().join(format!("clanker-cfg-{tag}-{n}"));
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn server_tools_validation() {
        let mut p: ProviderConfig = serde_json::from_value(serde_json::json!({
            "kind": "openai-responses",
            "server_tools": [" x_search ", "web_search", "x_search"]
        }))
        .unwrap();
        p.validate_server_tools("grok").unwrap();
        assert_eq!(p.server_tools, vec!["x_search", "web_search"]);

        let mut p: ProviderConfig =
            serde_json::from_value(serde_json::json!({"kind": "responses"})).unwrap();
        assert!(p.server_tools.is_empty());
        p.validate_server_tools("r").unwrap();

        let mut p = ProviderConfig::new(ProviderKind::Anthropic);
        p.server_tools = vec!["web_search".into()];
        let e = p.validate_server_tools("claude").unwrap_err();
        assert!(
            e.contains("only supported by kind = \"openai-responses\""),
            "{e}"
        );

        let mut p = ProviderConfig::new(ProviderKind::Anthropic);
        p.auth = ProviderAuth::Chatgpt;
        p.server_tools = vec!["web_search".into()];
        p.validate_server_tools("cg").unwrap();

        let mut p = ProviderConfig::new(ProviderKind::OpenaiResponses);
        p.server_tools = vec!["\t".into()];
        assert!(
            p.validate_server_tools("x")
                .unwrap_err()
                .contains("non-empty")
        );
    }

    #[test]
    fn legacy_sessions_are_migrated_once() {
        let root = tmp("data");
        let (new, old) = (root.join("new"), root.join("old"));
        std::fs::create_dir_all(old.join("sessions")).unwrap();
        std::fs::write(old.join("sessions/a.json"), "{}").unwrap();
        std::fs::write(old.join("sessions/b.txt"), "x").unwrap();
        let mut notes = vec![];
        assert_eq!(migrate_data_dir(&new, &old, &mut notes), 1);
        assert!(new.join("sessions/a.json").is_file());
        assert!(!new.join("sessions/b.txt").exists());
        assert!(old.join("sessions/a.json").is_file());
        assert_eq!(notes.len(), 1);
        assert_eq!(migrate_data_dir(&new, &old, &mut notes), 0); // already populated
        assert_eq!(notes.len(), 1);
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn new_dirs_are_named_clanker() {
        if let Some(p) = default_config_dir() {
            assert!(p.to_string_lossy().contains("clanker"));
        }
        if let Some(p) = legacy_data_dir() {
            assert!(p.to_string_lossy().contains("byok-tui"));
        }
    }
}
