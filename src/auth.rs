//! Rust-only OAuth authentication and token isolation for subscription providers.
//!
//! Supported providers:
//! - `chatgpt`: Official OpenAI "Sign in with ChatGPT" plan usage for open-source
//!   local apps (OAuth 2.0 Authorization Code + PKCE S256, loopback callback on
//!   `127.0.0.1`, JWKS ID-token verification, rotating refresh tokens).
//! - `grok`: Unofficial / experimental opt-in xAI Grok OAuth using the public
//!   Grok CLI device-code client. Requires explicit `--unofficial` at login and
//!   `unofficial = true` in Lua provider config.
//!
//! Security boundaries:
//! - Credentials are stored strictly on the Rust side in `<data_dir>/auth/`
//!   (`0700` directory, `0600` files written atomically via temp file + rename).
//! - Tokens are zeroized on drop and registered in a process-wide redactor.
//! - Lua and the model never receive tokens; Lua only sees non-secret metadata
//!   via `h.api.auth.status` / `h.api.auth.list`.
//! - OAuth HTTP clients disable redirects and pin requests to official hosts.
//! - No browser or shell subprocess is ever spawned: URLs and codes are printed
//!   for the user to open.

use crate::config::Secret;
use anyhow::{Context, Result, anyhow, bail};
use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use ring::digest::{SHA256, digest};
use ring::rand::{SecureRandom, SystemRandom};
use ring::signature::{
    ECDSA_P256_SHA256_FIXED, ECDSA_P384_SHA384_FIXED, RSA_PKCS1_2048_8192_SHA256,
    RSA_PKCS1_2048_8192_SHA384, RSA_PKCS1_2048_8192_SHA512, RSA_PSS_2048_8192_SHA256,
    RsaPublicKeyComponents, UnparsedPublicKey,
};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use zeroize::Zeroize;

// ---- Process-wide token redactor --------------------------------------------

static REDACTED_TOKENS: OnceLock<Mutex<Vec<String>>> = OnceLock::new();

fn redactor() -> &'static Mutex<Vec<String>> {
    REDACTED_TOKENS.get_or_init(|| Mutex::new(Vec::new()))
}

/// Register a sensitive OAuth token so it is scrubbed from errors, logs, and
/// headless JSON output.
pub fn register_redacted_token(token: &str) {
    let t = token.trim();
    if t.len() < 8 {
        return;
    }
    if let Ok(mut guard) = redactor().lock() {
        if !guard.iter().any(|existing| existing == t) {
            guard.push(t.to_string());
        }
    }
}

/// Scrub all registered OAuth tokens from `s`.
pub fn redact_secrets(s: &str) -> String {
    let Ok(guard) = redactor().lock() else {
        return s.to_string();
    };
    if guard.is_empty() {
        return s.to_string();
    }
    let mut out = s.to_string();
    for tok in guard.iter() {
        if out.contains(tok.as_str()) {
            out = out.replace(tok.as_str(), "***");
        }
    }
    out
}

// ---- Provider definitions & host pinning ------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum OAuthProvider {
    Chatgpt,
    Grok,
}

impl OAuthProvider {
    pub const ALL: &'static [Self] = &[Self::Chatgpt, Self::Grok];

    pub fn parse(name: &str) -> Result<Self> {
        match name.trim().to_ascii_lowercase().as_str() {
            "chatgpt" | "openai" | "chatgpt-oauth" | "siwc" => Ok(Self::Chatgpt),
            "grok" | "xai" | "grok-oauth" => Ok(Self::Grok),
            other => bail!("unknown OAuth provider '{other}' (expected: chatgpt, grok)"),
        }
    }

    pub fn id(self) -> &'static str {
        match self {
            Self::Chatgpt => "chatgpt",
            Self::Grok => "grok",
        }
    }

    pub fn is_unofficial(self) -> bool {
        match self {
            Self::Chatgpt => false,
            Self::Grok => true,
        }
    }

    pub fn allowed_api_host(self) -> &'static str {
        match self {
            Self::Chatgpt => "api.openai.com",
            Self::Grok => "cli-chat-proxy.grok.com",
        }
    }

    pub fn allowed_auth_host(self) -> &'static str {
        match self {
            Self::Chatgpt => "auth.openai.com",
            Self::Grok => "auth.x.ai",
        }
    }

    pub fn api_base_url(self) -> &'static str {
        match self {
            Self::Chatgpt => "https://api.openai.com/v1",
            Self::Grok => "https://cli-chat-proxy.grok.com/v1",
        }
    }
}

pub const CHATGPT_DYNAMIC_CLIENT_ID: &str = "dynamic_agent_client";
pub const CHATGPT_AGENT_NAME_HINT: &str = "Clanker";
pub const CHATGPT_RESOURCE: &str = "https://api.openai.com/v1";
pub const CHATGPT_SCOPES: &str =
    "openid profile email offline_access resource.invoke chatgpt.tokens.use.direct";
pub const CHATGPT_REQUIRED_SCOPE: &str = "chatgpt.tokens.use.direct";

pub const GROK_CLI_CLIENT_ID: &str = "b1a00492-073a-47ea-816f-4c329264a828";
pub const GROK_SCOPES: &str = "openid profile email offline_access grok-cli:access api:access conversations:read conversations:write";

/// Endpoint configuration for OAuth flows.
/// In production, `allow_unpinned` is always `false` and all URLs are pinned
/// to the official HTTPS hosts.
#[derive(Debug, Clone)]
pub struct OAuthEndpoints {
    pub chatgpt_authorize: String,
    pub chatgpt_token: String,
    pub chatgpt_openid_config: String,
    pub chatgpt_jwks_fallback: String,
    pub chatgpt_revoke_fallback: String,
    pub chatgpt_issuer: String,
    pub chatgpt_api_base: String,
    pub grok_device: String,
    pub grok_token: String,
    pub grok_revoke: String,
    pub grok_issuer: String,
    pub grok_api_base: String,
    allow_unpinned: bool,
}

impl Default for OAuthEndpoints {
    fn default() -> Self {
        Self {
            chatgpt_authorize: "https://auth.openai.com/api/accounts/authorize".into(),
            chatgpt_token: "https://auth.openai.com/api/accounts/oauth/token".into(),
            chatgpt_openid_config: "https://auth.openai.com/.well-known/openid-configuration"
                .into(),
            chatgpt_jwks_fallback: "https://auth.openai.com/.well-known/jwks.json".into(),
            chatgpt_revoke_fallback: "https://auth.openai.com/api/accounts/oauth/revoke".into(),
            chatgpt_issuer: "https://auth.openai.com".into(),
            chatgpt_api_base: OAuthProvider::Chatgpt.api_base_url().into(),
            grok_device: "https://auth.x.ai/oauth2/device/code".into(),
            grok_token: "https://auth.x.ai/oauth2/token".into(),
            grok_revoke: "https://auth.x.ai/oauth2/revoke".into(),
            grok_issuer: "https://auth.x.ai".into(),
            grok_api_base: OAuthProvider::Grok.api_base_url().into(),
            allow_unpinned: false,
        }
    }
}

impl OAuthEndpoints {
    #[cfg(test)]
    pub fn for_test(mock_base: &str) -> Self {
        let b = mock_base.trim_end_matches('/');
        Self {
            chatgpt_authorize: format!("{b}/api/accounts/authorize"),
            chatgpt_token: format!("{b}/api/accounts/oauth/token"),
            chatgpt_openid_config: format!("{b}/.well-known/openid-configuration"),
            chatgpt_jwks_fallback: format!("{b}/.well-known/jwks.json"),
            chatgpt_revoke_fallback: format!("{b}/api/accounts/oauth/revoke"),
            chatgpt_issuer: b.to_string(),
            chatgpt_api_base: format!("{b}/v1"),
            grok_device: format!("{b}/oauth2/device/code"),
            grok_token: format!("{b}/oauth2/token"),
            grok_revoke: format!("{b}/oauth2/revoke"),
            grok_issuer: b.to_string(),
            grok_api_base: format!("{b}/v1"),
            allow_unpinned: true,
        }
    }

    pub fn api_base_for(&self, provider: OAuthProvider) -> Result<String> {
        let url = match provider {
            OAuthProvider::Chatgpt => &self.chatgpt_api_base,
            OAuthProvider::Grok => &self.grok_api_base,
        };
        verify_pinned_url(url, provider.allowed_api_host(), self.allow_unpinned)?;
        Ok(url.trim_end_matches('/').to_string())
    }

    fn verify_auth_url(&self, provider: OAuthProvider, url: &str) -> Result<()> {
        verify_pinned_url(url, provider.allowed_auth_host(), self.allow_unpinned)
    }
}

/// Verify that `url_str` uses HTTPS and targets `expected_host` (unless
/// `allow_unpinned` is set in unit tests).
pub fn verify_pinned_url(url_str: &str, expected_host: &str, allow_unpinned: bool) -> Result<()> {
    let parsed = url::Url::parse(url_str).with_context(|| format!("invalid URL '{url_str}'"))?;
    if allow_unpinned {
        return Ok(());
    }
    if parsed.scheme() != "https" {
        bail!(
            "refusing to send OAuth credentials over non-HTTPS URL (scheme '{}')",
            parsed.scheme()
        );
    }
    match parsed.host_str() {
        Some(h) if h.eq_ignore_ascii_case(expected_host) => Ok(()),
        other => bail!(
            "refusing to send OAuth credentials to unpinned host {:?} (expected '{expected_host}')",
            other
        ),
    }
}

/// Build an HTTP client for OAuth and subscription API calls with redirects
/// disabled so bearer tokens and codes can never be forwarded to another host.
pub fn oauth_http_client() -> Result<reqwest::Client> {
    reqwest::Client::builder()
        .connect_timeout(Duration::from_secs(20))
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .context("building OAuth HTTP client")
}

// ---- Storage types & atomic 0600/0700 persistence ---------------------------

/// Stored OAuth credentials on disk under `<data_dir>/auth/<provider>.json`.
/// Tokens are zeroized on drop and never serialized to Lua, logs, or events.
#[derive(Clone, Serialize, Deserialize)]
pub struct StoredCredentials {
    pub provider: String,
    pub account_email: Option<String>,
    pub subject: Option<String>,
    pub issuer: String,
    pub client_id: String,
    pub ext_agent_host_id: Option<String>,
    pub id_token: Option<String>,
    pub access_token: String,
    pub refresh_token: Option<String>,
    pub token_type: String,
    pub expires_at: i64,
    pub scopes: Vec<String>,
    pub saved_at: String,
    pub unofficial: bool,
}

impl std::fmt::Debug for StoredCredentials {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("StoredCredentials")
            .field("provider", &self.provider)
            .field("account_email", &self.account_email)
            .field("client_id", &self.client_id)
            .field("access_token", &"***")
            .field("refresh_token", &self.refresh_token.as_ref().map(|_| "***"))
            .field("id_token", &self.id_token.as_ref().map(|_| "***"))
            .field("expires_at", &self.expires_at)
            .field("unofficial", &self.unofficial)
            .finish_non_exhaustive()
    }
}

impl Drop for StoredCredentials {
    fn drop(&mut self) {
        self.access_token.zeroize();
        if let Some(ref mut r) = self.refresh_token {
            r.zeroize();
        }
        if let Some(ref mut id) = self.id_token {
            id.zeroize();
        }
    }
}

impl StoredCredentials {
    fn register_redactions(&self) {
        register_redacted_token(&self.access_token);
        if let Some(r) = &self.refresh_token {
            register_redacted_token(r);
        }
        if let Some(id) = &self.id_token {
            register_redacted_token(id);
        }
    }
}

/// Non-secret metadata exposed to `clanker auth status` and `h.api.auth.*`.
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct AuthStatus {
    pub provider: String,
    pub signed_in: bool,
    pub account_email: Option<String>,
    pub expires_at: Option<i64>,
    pub has_refresh_token: bool,
    pub scopes: Vec<String>,
    pub unofficial: bool,
}

pub fn auth_dir(data_dir: &Path) -> PathBuf {
    data_dir.join("auth")
}

pub fn credentials_path(data_dir: &Path, provider: OAuthProvider) -> PathBuf {
    auth_dir(data_dir).join(format!("{}.json", provider.id()))
}

fn ensure_auth_dir(data_dir: &Path) -> Result<PathBuf> {
    let dir = auth_dir(data_dir);
    std::fs::create_dir_all(&dir)
        .with_context(|| format!("creating auth directory {}", dir.display()))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700))
            .with_context(|| format!("setting 0700 on {}", dir.display()))?;
    }
    Ok(dir)
}

/// Write `bytes` atomically to `path` with `0600` permissions set at creation
/// on Unix.
pub fn write_secret_file(path: &Path, bytes: &[u8]) -> Result<()> {
    let parent = path
        .parent()
        .ok_or_else(|| anyhow!("secret file has no parent directory"))?;
    std::fs::create_dir_all(parent)
        .with_context(|| format!("creating directory {}", parent.display()))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(parent, std::fs::Permissions::from_mode(0o700))
            .with_context(|| format!("setting 0700 on {}", parent.display()))?;
    }
    let rand_suffix = random_b64url(12)?;
    let file_name = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("secret");
    let tmp = parent.join(format!(".{file_name}.{rand_suffix}.tmp"));

    let mut opts = std::fs::OpenOptions::new();
    opts.create_new(true).write(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    let mut f = opts
        .open(&tmp)
        .with_context(|| format!("creating temp secret file {}", tmp.display()))?;
    if let Err(e) = f.write_all(bytes).and_then(|_| f.sync_all()) {
        let _ = std::fs::remove_file(&tmp);
        return Err(e).with_context(|| format!("writing {}", tmp.display()));
    }
    drop(f);
    std::fs::rename(&tmp, path)
        .with_context(|| format!("atomically replacing {}", path.display()))?;
    Ok(())
}

fn load_credentials(data_dir: &Path, provider: OAuthProvider) -> Result<Option<StoredCredentials>> {
    let path = credentials_path(data_dir, provider);
    if !path.is_file() {
        return Ok(None);
    }
    let text = std::fs::read_to_string(&path)
        .with_context(|| format!("reading credentials from {}", path.display()))?;
    let creds: StoredCredentials = serde_json::from_str(&text)
        .with_context(|| format!("parsing credentials in {}", path.display()))?;
    creds.register_redactions();
    Ok(Some(creds))
}

fn save_credentials(
    data_dir: &Path,
    provider: OAuthProvider,
    creds: &StoredCredentials,
) -> Result<()> {
    creds.register_redactions();
    ensure_auth_dir(data_dir)?;
    let path = credentials_path(data_dir, provider);
    let mut bytes = serde_json::to_vec_pretty(creds)?;
    let res = write_secret_file(&path, &bytes);
    bytes.zeroize();
    res
}

/// Load or generate the persistent `urn:uuid:...` host ID for Sign in with ChatGPT.
pub fn load_or_create_host_id(data_dir: &Path) -> Result<String> {
    let dir = ensure_auth_dir(data_dir)?;
    let path = dir.join("host_id");
    if let Ok(existing) = std::fs::read_to_string(&path) {
        let trimmed = existing.trim();
        if trimmed.starts_with("urn:uuid:") && trimmed.len() >= 45 {
            return Ok(trimmed.to_string());
        }
    }
    let id = format!("urn:uuid:{}", random_uuid_v4()?);
    write_secret_file(&path, id.as_bytes())?;
    Ok(id)
}

// ---- Crypto & random helpers (pure safe Rust via ring) ----------------------

fn random_bytes(len: usize) -> Result<Vec<u8>> {
    let rng = SystemRandom::new();
    let mut buf = vec![0u8; len];
    rng.fill(&mut buf)
        .map_err(|_| anyhow!("CSPRNG failed while generating random bytes"))?;
    Ok(buf)
}

fn random_b64url(len: usize) -> Result<String> {
    Ok(URL_SAFE_NO_PAD.encode(random_bytes(len)?))
}

fn random_uuid_v4() -> Result<String> {
    let mut b = random_bytes(16)?;
    b[6] = (b[6] & 0x0f) | 0x40; // version 4
    b[8] = (b[8] & 0x3f) | 0x80; // variant 1
    Ok(format!(
        "{:02x}{:02x}{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}",
        b[0],
        b[1],
        b[2],
        b[3],
        b[4],
        b[5],
        b[6],
        b[7],
        b[8],
        b[9],
        b[10],
        b[11],
        b[12],
        b[13],
        b[14],
        b[15]
    ))
}

pub fn pkce_s256_challenge(verifier: &str) -> String {
    let d = digest(&SHA256, verifier.as_bytes());
    URL_SAFE_NO_PAD.encode(d.as_ref())
}

fn now_unix() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

// ---- JWKS & ID token verification -------------------------------------------

#[derive(Debug, Deserialize)]
struct JwtHeader {
    alg: String,
    #[serde(default)]
    kid: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(untagged)]
enum AudClaim {
    One(String),
    Many(Vec<String>),
}

impl AudClaim {
    fn contains(&self, expected: &str) -> bool {
        match self {
            Self::One(s) => s == expected,
            Self::Many(v) => v.iter().any(|s| s == expected),
        }
    }
}

#[derive(Debug, Deserialize)]
struct JwtClaims {
    iss: String,
    aud: AudClaim,
    sub: String,
    exp: i64,
    #[serde(default)]
    nbf: Option<i64>,
    #[serde(default)]
    nonce: Option<String>,
    #[serde(default)]
    email: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct JwkSet {
    pub keys: Vec<JwkKey>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct JwkKey {
    pub kty: String,
    #[serde(default)]
    pub kid: Option<String>,
    #[serde(default)]
    pub alg: Option<String>,
    #[serde(default)]
    pub n: Option<String>,
    #[serde(default)]
    pub e: Option<String>,
    #[serde(default)]
    pub crv: Option<String>,
    #[serde(default)]
    pub x: Option<String>,
    #[serde(default)]
    pub y: Option<String>,
}

#[derive(Debug, Clone)]
pub struct VerifiedIdentity {
    pub sub: String,
    pub email: Option<String>,
}

/// Verify an OIDC ID token's signature against `jwks`, plus its `iss`, `aud`,
/// `exp`, `nbf`, and `nonce` claims.
pub fn verify_id_token(
    id_token: &str,
    jwks: &JwkSet,
    expected_issuer: &str,
    expected_audience: &str,
    expected_nonce: &str,
) -> Result<VerifiedIdentity> {
    let mut parts = id_token.split('.');
    let (Some(hdr_b64), Some(pay_b64), Some(sig_b64), None) =
        (parts.next(), parts.next(), parts.next(), parts.next())
    else {
        bail!("invalid ID token format (expected 3 JWT segments)");
    };
    let hdr_bytes = URL_SAFE_NO_PAD
        .decode(hdr_b64)
        .context("decoding ID token header")?;
    let pay_bytes = URL_SAFE_NO_PAD
        .decode(pay_b64)
        .context("decoding ID token payload")?;
    let sig_bytes = URL_SAFE_NO_PAD
        .decode(sig_b64)
        .context("decoding ID token signature")?;

    let header: JwtHeader =
        serde_json::from_slice(&hdr_bytes).context("parsing ID token header")?;
    let claims: JwtClaims =
        serde_json::from_slice(&pay_bytes).context("parsing ID token claims")?;

    // Find candidate JWKs
    let candidates: Vec<&JwkKey> = jwks
        .keys
        .iter()
        .filter(|k| match (&header.kid, &k.kid) {
            (Some(hk), Some(kk)) => hk == kk,
            (Some(_), None) => false,
            (None, _) => true,
        })
        .collect();
    if candidates.is_empty() {
        bail!("no matching JWK found for ID token kid={:?}", header.kid);
    }

    let signing_input = format!("{hdr_b64}.{pay_b64}");
    let mut verified = false;
    for key in candidates {
        if verify_jwt_signature(&header.alg, key, signing_input.as_bytes(), &sig_bytes) {
            verified = true;
            break;
        }
    }
    if !verified {
        bail!(
            "ID token signature verification failed (alg={})",
            header.alg
        );
    }

    // Validate claims
    let norm_iss = claims.iss.trim_end_matches('/');
    let norm_exp_iss = expected_issuer.trim_end_matches('/');
    if norm_iss != norm_exp_iss {
        bail!(
            "ID token issuer mismatch: got '{}', expected '{}'",
            claims.iss,
            expected_issuer
        );
    }
    if !claims.aud.contains(expected_audience) {
        bail!("ID token audience does not match issued client_id");
    }
    if claims.nonce.as_deref() != Some(expected_nonce) {
        bail!("ID token nonce mismatch");
    }
    let now = now_unix();
    if claims.exp < now - 60 {
        bail!("ID token is expired");
    }
    if let Some(nbf) = claims.nbf {
        if nbf > now + 60 {
            bail!("ID token is not yet valid (nbf in future)");
        }
    }

    Ok(VerifiedIdentity {
        sub: claims.sub,
        email: claims.email,
    })
}

fn verify_jwt_signature(alg: &str, key: &JwkKey, msg: &[u8], sig: &[u8]) -> bool {
    if let Some(kalg) = &key.alg {
        if kalg != alg {
            return false;
        }
    }
    match (alg, key.kty.as_str()) {
        ("RS256" | "RS384" | "RS512" | "PS256", "RSA") => {
            let (Some(n_b64), Some(e_b64)) = (&key.n, &key.e) else {
                return false;
            };
            let (Ok(n), Ok(e)) = (URL_SAFE_NO_PAD.decode(n_b64), URL_SAFE_NO_PAD.decode(e_b64))
            else {
                return false;
            };
            let rsa_alg = match alg {
                "RS256" => &RSA_PKCS1_2048_8192_SHA256,
                "RS384" => &RSA_PKCS1_2048_8192_SHA384,
                "RS512" => &RSA_PKCS1_2048_8192_SHA512,
                "PS256" => &RSA_PSS_2048_8192_SHA256,
                _ => return false,
            };
            RsaPublicKeyComponents { n, e }
                .verify(rsa_alg, msg, sig)
                .is_ok()
        }
        ("ES256" | "ES384", "EC") => {
            let (Some(x_b64), Some(y_b64)) = (&key.x, &key.y) else {
                return false;
            };
            let (Ok(x), Ok(y)) = (URL_SAFE_NO_PAD.decode(x_b64), URL_SAFE_NO_PAD.decode(y_b64))
            else {
                return false;
            };
            let (coord_len, ec_alg) = match (alg, key.crv.as_deref()) {
                ("ES256", Some("P-256") | None) => (32usize, &ECDSA_P256_SHA256_FIXED),
                ("ES384", Some("P-384") | None) => (48usize, &ECDSA_P384_SHA384_FIXED),
                _ => return false,
            };
            if x.len() > coord_len || y.len() > coord_len {
                return false;
            }
            let mut pub_bytes = Vec::with_capacity(1 + 2 * coord_len);
            pub_bytes.push(0x04);
            pub_bytes.extend(std::iter::repeat_n(0u8, coord_len - x.len()));
            pub_bytes.extend_from_slice(&x);
            pub_bytes.extend(std::iter::repeat_n(0u8, coord_len - y.len()));
            pub_bytes.extend_from_slice(&y);
            UnparsedPublicKey::new(ec_alg, &pub_bytes)
                .verify(msg, sig)
                .is_ok()
        }
        _ => false,
    }
}

/// Best-effort extraction of (sub, email) from an unverified JWT payload (used
/// only for optional display metadata on Grok if an ID token is returned).
fn decode_jwt_display_claims(jwt: &str) -> (Option<String>, Option<String>) {
    let Some(pay_b64) = jwt.split('.').nth(1) else {
        return (None, None);
    };
    let Ok(bytes) = URL_SAFE_NO_PAD.decode(pay_b64) else {
        return (None, None);
    };
    let Ok(v) = serde_json::from_slice::<serde_json::Value>(&bytes) else {
        return (None, None);
    };
    (
        v.get("sub").and_then(|s| s.as_str()).map(str::to_string),
        v.get("email").and_then(|s| s.as_str()).map(str::to_string),
    )
}

// ---- Loopback callback server -----------------------------------------------

#[derive(Debug)]
struct CallbackResult {
    code: Option<String>,
    state: Option<String>,
    client_id: Option<String>,
    error: Option<String>,
    error_description: Option<String>,
}

async fn accept_callback(listener: TcpListener, timeout: Duration) -> Result<CallbackResult> {
    tokio::time::timeout(timeout, async move {
        loop {
            let (mut stream, _) = listener
                .accept()
                .await
                .context("accepting loopback OAuth callback")?;
            let mut buf = vec![0u8; 8192];
            let n = stream.read(&mut buf).await.unwrap_or(0);
            if n == 0 {
                continue;
            }
            let req = String::from_utf8_lossy(&buf[..n]);
            let first_line = req.lines().next().unwrap_or("");
            let path = first_line.split_whitespace().nth(1).unwrap_or("");
            if !path.starts_with("/auth/callback") {
                let _ = stream
                    .write_all(b"HTTP/1.1 404 Not Found
Content-Length: 0
Connection: close

")
                    .await;
                continue;
            }
            let parsed = url::Url::parse(&format!("http://127.0.0.1{path}"))
                .context("parsing callback query")?;
            let mut params: HashMap<String, String> = parsed
                .query_pairs()
                .map(|(k, v)| (k.into_owned(), v.into_owned()))
                .collect();
            let ok = !params.contains_key("error") && params.contains_key("code");
            let body = if ok {
                "<!doctype html><html><body><h2>Clanker sign-in received</h2><p>You can close this tab and return to your terminal.</p></body></html>"
            } else {
                "<!doctype html><html><body><h2>Clanker sign-in failed</h2><p>Check your terminal for details.</p></body></html>"
            };
            let resp = format!(
                "HTTP/1.1 200 OK
Content-Type: text/html; charset=utf-8
Content-Length: {}
Connection: close

{body}",
                body.len()
            );
            let _ = stream.write_all(resp.as_bytes()).await;
            let _ = stream.shutdown().await;
            return Ok(CallbackResult {
                code: params.remove("code"),
                state: params.remove("state"),
                client_id: params.remove("client_id"),
                error: params.remove("error"),
                error_description: params.remove("error_description"),
            });
        }
    })
    .await
    .map_err(|_| anyhow!("timed out waiting for OAuth browser callback"))?
}

// ---- Token endpoint response types ------------------------------------------

#[derive(Deserialize)]
struct TokenResponse {
    access_token: String,
    #[serde(default)]
    refresh_token: Option<String>,
    #[serde(default)]
    id_token: Option<String>,
    #[serde(default = "default_bearer")]
    token_type: String,
    #[serde(default = "default_expires_in")]
    expires_in: i64,
    #[serde(default)]
    scope: Option<String>,
}

fn default_bearer() -> String {
    "Bearer".into()
}
fn default_expires_in() -> i64 {
    3600
}

#[derive(Deserialize)]
struct OpenIdConfig {
    #[serde(default)]
    jwks_uri: Option<String>,
    #[serde(default)]
    revocation_endpoint: Option<String>,
}

#[derive(Deserialize)]
struct DeviceCodeResponse {
    device_code: String,
    user_code: String,
    verification_uri: String,
    #[serde(default)]
    verification_uri_complete: Option<String>,
    #[serde(default = "default_device_expires")]
    expires_in: u64,
    #[serde(default = "default_poll_interval")]
    interval: u64,
}

fn default_device_expires() -> u64 {
    600
}
fn default_poll_interval() -> u64 {
    5
}

#[derive(Deserialize)]
struct OAuthErrorBody {
    #[serde(default)]
    error: Option<String>,
    #[serde(default)]
    error_description: Option<String>,
}

// ---- AuthManager ------------------------------------------------------------

/// Manages OAuth credentials, serialized refreshes, and login/logout flows.
#[derive(Clone)]
pub struct AuthManager {
    data_dir: PathBuf,
    endpoints: OAuthEndpoints,
    client: reqwest::Client,
    chatgpt_lock: Arc<tokio::sync::Mutex<()>>,
    grok_lock: Arc<tokio::sync::Mutex<()>>,
}

impl AuthManager {
    pub fn new(data_dir: PathBuf) -> Result<Self> {
        Ok(Self {
            data_dir,
            endpoints: OAuthEndpoints::default(),
            client: oauth_http_client()?,
            chatgpt_lock: Arc::new(tokio::sync::Mutex::new(())),
            grok_lock: Arc::new(tokio::sync::Mutex::new(())),
        })
    }

    #[cfg(test)]
    pub fn with_endpoints(data_dir: PathBuf, endpoints: OAuthEndpoints) -> Result<Self> {
        Ok(Self {
            data_dir,
            endpoints,
            client: oauth_http_client()?,
            chatgpt_lock: Arc::new(tokio::sync::Mutex::new(())),
            grok_lock: Arc::new(tokio::sync::Mutex::new(())),
        })
    }

    pub fn endpoints(&self) -> &OAuthEndpoints {
        &self.endpoints
    }

    fn lock_for(&self, provider: OAuthProvider) -> Arc<tokio::sync::Mutex<()>> {
        match provider {
            OAuthProvider::Chatgpt => self.chatgpt_lock.clone(),
            OAuthProvider::Grok => self.grok_lock.clone(),
        }
    }

    /// Return non-secret status metadata for one provider.
    pub fn status(&self, provider: OAuthProvider) -> AuthStatus {
        match load_credentials(&self.data_dir, provider) {
            Ok(Some(c)) => AuthStatus {
                provider: provider.id().to_string(),
                signed_in: true,
                account_email: c.account_email.clone(),
                expires_at: Some(c.expires_at),
                has_refresh_token: c.refresh_token.is_some(),
                scopes: c.scopes.clone(),
                unofficial: provider.is_unofficial(),
            },
            _ => AuthStatus {
                provider: provider.id().to_string(),
                signed_in: false,
                account_email: None,
                expires_at: None,
                has_refresh_token: false,
                scopes: vec![],
                unofficial: provider.is_unofficial(),
            },
        }
    }

    /// Return non-secret status metadata for all known OAuth providers.
    pub fn status_all(&self) -> Vec<AuthStatus> {
        OAuthProvider::ALL.iter().map(|&p| self.status(p)).collect()
    }

    /// Return a valid bearer access token for `provider`, automatically
    /// refreshing (serialized behind a per-provider async mutex) if the token
    /// is expired or within 60 seconds of expiry.
    pub async fn access_token(&self, provider: OAuthProvider) -> Result<Secret> {
        let creds = load_credentials(&self.data_dir, provider)?.ok_or_else(|| {
            anyhow!(
                "not signed in to '{}': run 'clanker auth login {}' first",
                provider.id(),
                if provider == OAuthProvider::Grok {
                    "grok --unofficial"
                } else {
                    provider.id()
                }
            )
        })?;
        if creds.expires_at > now_unix() + 60 {
            return Ok(Secret::new(creds.access_token.clone()));
        }

        // Serialize refresh so concurrent requests never race rotating refresh tokens.
        let lock = self.lock_for(provider);
        let _guard = lock.lock().await;

        // Re-read after acquiring lock: another task may have just refreshed.
        let latest = load_credentials(&self.data_dir, provider)?.ok_or_else(|| {
            anyhow!(
                "credentials for '{}' were removed during refresh",
                provider.id()
            )
        })?;
        if latest.expires_at > now_unix() + 60 {
            return Ok(Secret::new(latest.access_token.clone()));
        }

        let refreshed = self.refresh_locked(provider, &latest).await?;
        Ok(Secret::new(refreshed.access_token.clone()))
    }

    async fn refresh_locked(
        &self,
        provider: OAuthProvider,
        creds: &StoredCredentials,
    ) -> Result<StoredCredentials> {
        let refresh_tok = creds.refresh_token.as_deref().ok_or_else(|| {
            anyhow!(
                "access token for '{}' expired and no refresh token is stored; run 'clanker auth login {}'",
                provider.id(),
                provider.id()
            )
        })?;
        let token_url = match provider {
            OAuthProvider::Chatgpt => &self.endpoints.chatgpt_token,
            OAuthProvider::Grok => &self.endpoints.grok_token,
        };
        self.endpoints.verify_auth_url(provider, token_url)?;

        let mut form: Vec<(&str, &str)> = vec![
            ("grant_type", "refresh_token"),
            ("client_id", &creds.client_id),
            ("refresh_token", refresh_tok),
        ];
        if provider == OAuthProvider::Chatgpt {
            form.push(("resource", CHATGPT_RESOURCE));
        }

        let resp = self
            .client
            .post(token_url)
            .header("Accept", "application/json")
            .form(&form)
            .send()
            .await
            .map_err(|e| {
                anyhow!(
                    "token refresh request failed: {}",
                    redact_secrets(&e.to_string())
                )
            })?;

        let status = resp.status();
        let body = resp.text().await.unwrap_or_default();
        if !status.is_success() {
            bail!(
                "token refresh for '{}' failed (HTTP {}): {}",
                provider.id(),
                status.as_u16(),
                redact_secrets(&extract_oauth_error(&body))
            );
        }

        let tok: TokenResponse = serde_json::from_str(&body).map_err(|e| {
            anyhow!(
                "invalid refresh response JSON: {}",
                redact_secrets(&e.to_string())
            )
        })?;

        let granted_scopes = tok
            .scope
            .as_deref()
            .map(|s| s.split_whitespace().map(str::to_string).collect::<Vec<_>>())
            .filter(|v| !v.is_empty())
            .unwrap_or_else(|| creds.scopes.clone());

        let updated = StoredCredentials {
            provider: creds.provider.clone(),
            account_email: creds.account_email.clone(),
            subject: creds.subject.clone(),
            issuer: creds.issuer.clone(),
            client_id: creds.client_id.clone(),
            ext_agent_host_id: creds.ext_agent_host_id.clone(),
            id_token: tok.id_token.or_else(|| creds.id_token.clone()),
            access_token: tok.access_token,
            refresh_token: tok.refresh_token.or_else(|| creds.refresh_token.clone()),
            token_type: tok.token_type,
            expires_at: now_unix() + tok.expires_in.max(60),
            scopes: granted_scopes,
            saved_at: chrono::Utc::now().to_rfc3339(),
            unofficial: creds.unofficial,
        };
        save_credentials(&self.data_dir, provider, &updated)?;
        Ok(updated)
    }

    /// Run the official Sign in with ChatGPT PKCE S256 login flow.
    /// Prints the authorization URL to stdout (never spawns a browser process)
    /// and waits on a loopback callback listener at `127.0.0.1:<port>/auth/callback`.
    pub async fn login_chatgpt(&self, port: u16) -> Result<AuthStatus> {
        let listener = TcpListener::bind(("127.0.0.1", port))
            .await
            .with_context(|| format!("binding loopback callback on 127.0.0.1:{port}"))?;
        let bound_port = listener.local_addr()?.port();
        let (auth_url, session) = self.begin_chatgpt_login(bound_port)?;

        println!("Open this URL in your browser to sign in with ChatGPT:");
        println!();
        println!("  {auth_url}");
        println!();
        println!(
            "Listening for callback on http://127.0.0.1:{bound_port}/auth/callback (timeout 5 min)."
        );
        if port == 0 {
            println!(
                "Tip: on a remote SSH host, re-run with --port 1455 and forward -L 1455:127.0.0.1:1455."
            );
        }
        println!("(Clanker never spawns a browser subprocess by design.)");

        self.finish_chatgpt_login(listener, session, Duration::from_secs(300))
            .await
    }

    pub fn begin_chatgpt_login(&self, bound_port: u16) -> Result<(String, PendingChatgptLogin)> {
        self.endpoints
            .verify_auth_url(OAuthProvider::Chatgpt, &self.endpoints.chatgpt_authorize)?;
        let host_id = load_or_create_host_id(&self.data_dir)?;
        let existing = load_credentials(&self.data_dir, OAuthProvider::Chatgpt)
            .ok()
            .flatten();
        let saved_client_id = existing
            .as_ref()
            .map(|c| c.client_id.clone())
            .filter(|id| !id.is_empty() && id != CHATGPT_DYNAMIC_CLIENT_ID);

        let is_new_registration = saved_client_id.is_none();
        let client_id = saved_client_id
            .clone()
            .unwrap_or_else(|| CHATGPT_DYNAMIC_CLIENT_ID.to_string());

        let verifier = random_b64url(32)?;
        let challenge = pkce_s256_challenge(&verifier);
        let state = random_b64url(24)?;
        let nonce = random_b64url(24)?;
        let redirect_uri = format!("http://127.0.0.1:{bound_port}/auth/callback");

        let mut url = url::Url::parse(&self.endpoints.chatgpt_authorize)?;
        {
            let mut q = url.query_pairs_mut();
            q.append_pair("client_id", &client_id);
            if is_new_registration {
                q.append_pair("agent_name_hint", CHATGPT_AGENT_NAME_HINT);
            }
            q.append_pair("ext_agent_host_id", &host_id);
            q.append_pair("response_type", "code");
            q.append_pair("redirect_uri", &redirect_uri);
            q.append_pair("scope", CHATGPT_SCOPES);
            q.append_pair("resource", CHATGPT_RESOURCE);
            q.append_pair("state", &state);
            q.append_pair("nonce", &nonce);
            q.append_pair("code_challenge_method", "S256");
            q.append_pair("code_challenge", &challenge);
        }

        Ok((
            url.to_string(),
            PendingChatgptLogin {
                is_new_registration,
                expected_client_id: saved_client_id,
                expected_subject: existing.and_then(|c| c.subject.clone()),
                host_id,
                verifier,
                state,
                nonce,
                redirect_uri,
            },
        ))
    }

    pub async fn finish_chatgpt_login(
        &self,
        listener: TcpListener,
        pending: PendingChatgptLogin,
        timeout: Duration,
    ) -> Result<AuthStatus> {
        let cb = accept_callback(listener, timeout).await?;

        if cb.state.as_deref() != Some(pending.state.as_str()) {
            bail!("OAuth callback state mismatch (possible CSRF); aborting sign-in");
        }
        if let Some(err) = cb.error {
            let desc = cb.error_description.unwrap_or_default();
            bail!("OAuth authorization denied: {err} {desc}");
        }
        let code = cb
            .code
            .filter(|c| !c.is_empty())
            .ok_or_else(|| anyhow!("OAuth callback missing authorization code"))?;

        let issued_client_id = if pending.is_new_registration {
            cb.client_id
                .filter(|id| !id.is_empty() && id != CHATGPT_DYNAMIC_CLIENT_ID)
                .ok_or_else(|| {
                    anyhow!("new registration callback did not return an issued client_id")
                })?
        } else {
            let expected = pending
                .expected_client_id
                .as_deref()
                .ok_or_else(|| anyhow!("missing saved client_id for reauthorization"))?;
            if let Some(cb_id) = &cb.client_id {
                if cb_id != expected {
                    bail!("callback returned a different client_id than the saved registration");
                }
            }
            expected.to_string()
        };

        self.endpoints
            .verify_auth_url(OAuthProvider::Chatgpt, &self.endpoints.chatgpt_token)?;
        let resp = self
            .client
            .post(&self.endpoints.chatgpt_token)
            .header("Accept", "application/json")
            .form(&[
                ("grant_type", "authorization_code"),
                ("client_id", &issued_client_id),
                ("code", &code),
                ("code_verifier", &pending.verifier),
                ("redirect_uri", &pending.redirect_uri),
                ("resource", CHATGPT_RESOURCE),
            ])
            .send()
            .await
            .map_err(|e| anyhow!("code exchange failed: {}", redact_secrets(&e.to_string())))?;

        let status = resp.status();
        let body = resp.text().await.unwrap_or_default();
        if !status.is_success() {
            bail!(
                "ChatGPT token exchange failed (HTTP {}): {}",
                status.as_u16(),
                redact_secrets(&extract_oauth_error(&body))
            );
        }

        let tok: TokenResponse = serde_json::from_str(&body).map_err(|e| {
            anyhow!(
                "invalid token response JSON: {}",
                redact_secrets(&e.to_string())
            )
        })?;

        let scopes: Vec<String> = tok
            .scope
            .as_deref()
            .unwrap_or("")
            .split_whitespace()
            .map(str::to_string)
            .collect();
        if !scopes.iter().any(|s| s == CHATGPT_REQUIRED_SCOPE) {
            bail!(
                "ChatGPT plan usage scope '{}' was not granted (granted: {:?}); enable 'Use your ChatGPT plan' during consent",
                CHATGPT_REQUIRED_SCOPE,
                scopes
            );
        }

        let id_token = tok
            .id_token
            .as_deref()
            .ok_or_else(|| anyhow!("token response missing required id_token"))?;
        let jwks = self.fetch_chatgpt_jwks().await?;
        let identity = verify_id_token(
            id_token,
            &jwks,
            &self.endpoints.chatgpt_issuer,
            &issued_client_id,
            &pending.nonce,
        )?;

        if let Some(prev_sub) = &pending.expected_subject {
            if prev_sub != &identity.sub {
                bail!(
                    "reauthorized account identity does not match existing registration; run 'clanker auth logout chatgpt' first to switch accounts"
                );
            }
        }

        let creds = StoredCredentials {
            provider: OAuthProvider::Chatgpt.id().to_string(),
            account_email: identity.email.clone(),
            subject: Some(identity.sub),
            issuer: self.endpoints.chatgpt_issuer.clone(),
            client_id: issued_client_id,
            ext_agent_host_id: Some(pending.host_id.clone()),
            id_token: tok.id_token,
            access_token: tok.access_token,
            refresh_token: tok.refresh_token,
            token_type: tok.token_type,
            expires_at: now_unix() + tok.expires_in.max(60),
            scopes,
            saved_at: chrono::Utc::now().to_rfc3339(),
            unofficial: false,
        };
        save_credentials(&self.data_dir, OAuthProvider::Chatgpt, &creds)?;
        Ok(self.status(OAuthProvider::Chatgpt))
    }

    async fn fetch_chatgpt_jwks(&self) -> Result<JwkSet> {
        let mut jwks_url = self.endpoints.chatgpt_jwks_fallback.clone();
        if self
            .endpoints
            .verify_auth_url(
                OAuthProvider::Chatgpt,
                &self.endpoints.chatgpt_openid_config,
            )
            .is_ok()
        {
            if let Ok(r) = self
                .client
                .get(&self.endpoints.chatgpt_openid_config)
                .header("Accept", "application/json")
                .send()
                .await
            {
                if r.status().is_success() {
                    if let Ok(cfg) = r.json::<OpenIdConfig>().await {
                        if let Some(uri) = cfg.jwks_uri {
                            if self
                                .endpoints
                                .verify_auth_url(OAuthProvider::Chatgpt, &uri)
                                .is_ok()
                            {
                                jwks_url = uri;
                            }
                        }
                    }
                }
            }
        }
        self.endpoints
            .verify_auth_url(OAuthProvider::Chatgpt, &jwks_url)?;
        let resp = self
            .client
            .get(&jwks_url)
            .header("Accept", "application/json")
            .send()
            .await
            .context("fetching OpenAI JWKS")?;
        if !resp.status().is_success() {
            bail!("fetching JWKS failed (HTTP {})", resp.status().as_u16());
        }
        resp.json::<JwkSet>().await.context("parsing JWKS JSON")
    }

    /// Run the opt-in, unofficial xAI Grok OAuth 2.0 Device Authorization flow.
    /// Requires `unofficial == true` (from `--unofficial`).
    pub async fn login_grok(&self, unofficial: bool) -> Result<AuthStatus> {
        self.login_grok_with_poll_scale(unofficial, 1000).await
    }

    pub async fn login_grok_with_poll_scale(
        &self,
        unofficial: bool,
        sec_to_ms: u64,
    ) -> Result<AuthStatus> {
        if !unofficial {
            bail!(
                "Grok subscription OAuth is an UNOFFICIAL / EXPERIMENTAL third-party integration                  using the public Grok CLI OAuth client (xAI has not granted Clanker official partner                  status).
Re-run with: clanker auth login grok --unofficial"
            );
        }
        self.endpoints
            .verify_auth_url(OAuthProvider::Grok, &self.endpoints.grok_device)?;
        self.endpoints
            .verify_auth_url(OAuthProvider::Grok, &self.endpoints.grok_token)?;

        let resp = self
            .client
            .post(&self.endpoints.grok_device)
            .header("Accept", "application/json")
            .form(&[("client_id", GROK_CLI_CLIENT_ID), ("scope", GROK_SCOPES)])
            .send()
            .await
            .map_err(|e| {
                anyhow!(
                    "device authorization failed: {}",
                    redact_secrets(&e.to_string())
                )
            })?;

        let status = resp.status();
        let body = resp.text().await.unwrap_or_default();
        if !status.is_success() {
            bail!(
                "Grok device authorization failed (HTTP {}): {}",
                status.as_u16(),
                redact_secrets(&extract_oauth_error(&body))
            );
        }
        let dev: DeviceCodeResponse =
            serde_json::from_str(&body).context("parsing Grok device authorization response")?;

        println!("[UNOFFICIAL / EXPERIMENTAL] xAI Grok Subscription OAuth");
        println!("Open this URL in your browser and enter the code:");
        println!();
        if let Some(full) = &dev.verification_uri_complete {
            println!("  URL:  {full}");
        } else {
            println!("  URL:  {}", dev.verification_uri);
        }
        println!("  Code: {}", dev.user_code);
        println!();
        println!(
            "Waiting for authorization (expires in {}s)...",
            dev.expires_in
        );

        let deadline = tokio::time::Instant::now()
            + Duration::from_millis(dev.expires_in.saturating_mul(sec_to_ms).max(100));
        let mut interval_secs = dev.interval.max(1);

        loop {
            if tokio::time::Instant::now() >= deadline {
                bail!("Grok device code expired before authorization completed");
            }
            tokio::time::sleep(Duration::from_millis(
                interval_secs.saturating_mul(sec_to_ms),
            ))
            .await;

            let poll = self
                .client
                .post(&self.endpoints.grok_token)
                .header("Accept", "application/json")
                .form(&[
                    ("grant_type", "urn:ietf:params:oauth:grant-type:device_code"),
                    ("client_id", GROK_CLI_CLIENT_ID),
                    ("device_code", &dev.device_code),
                ])
                .send()
                .await
                .map_err(|e| {
                    anyhow!(
                        "device token poll failed: {}",
                        redact_secrets(&e.to_string())
                    )
                })?;

            let st = poll.status();
            let text = poll.text().await.unwrap_or_default();
            if st.is_success() {
                let tok: TokenResponse =
                    serde_json::from_str(&text).context("parsing Grok token response")?;
                let (sub, email) = tok
                    .id_token
                    .as_deref()
                    .map(decode_jwt_display_claims)
                    .unwrap_or((None, None));
                let scopes = tok
                    .scope
                    .as_deref()
                    .unwrap_or(GROK_SCOPES)
                    .split_whitespace()
                    .map(str::to_string)
                    .collect();
                let creds = StoredCredentials {
                    provider: OAuthProvider::Grok.id().to_string(),
                    account_email: email,
                    subject: sub,
                    issuer: self.endpoints.grok_issuer.clone(),
                    client_id: GROK_CLI_CLIENT_ID.to_string(),
                    ext_agent_host_id: None,
                    id_token: tok.id_token,
                    access_token: tok.access_token,
                    refresh_token: tok.refresh_token,
                    token_type: tok.token_type,
                    expires_at: now_unix() + tok.expires_in.max(60),
                    scopes,
                    saved_at: chrono::Utc::now().to_rfc3339(),
                    unofficial: true,
                };
                save_credentials(&self.data_dir, OAuthProvider::Grok, &creds)?;
                return Ok(self.status(OAuthProvider::Grok));
            }

            let err_body: OAuthErrorBody = serde_json::from_str(&text).unwrap_or(OAuthErrorBody {
                error: None,
                error_description: None,
            });
            match err_body.error.as_deref() {
                Some("authorization_pending") => continue,
                Some("slow_down") => {
                    interval_secs = interval_secs.saturating_add(5);
                    continue;
                }
                Some("expired_token") => {
                    bail!("Grok device code expired; run login again");
                }
                Some("access_denied") => {
                    bail!("Grok authorization was denied by the user");
                }
                _ => {
                    bail!(
                        "Grok token exchange failed (HTTP {}): {}",
                        st.as_u16(),
                        redact_secrets(&extract_oauth_error(&text))
                    );
                }
            }
        }
    }

    /// Revoke the stored refresh token (best-effort) and delete the local
    /// credential file for `provider`. Returns `(was_signed_in, revoked_remotely)`.
    pub async fn logout(&self, provider: OAuthProvider) -> Result<(bool, bool)> {
        let creds = load_credentials(&self.data_dir, provider)?;
        let Some(creds) = creds else {
            return Ok((false, false));
        };

        let mut revoked = false;
        if let Some(refresh_tok) = &creds.refresh_token {
            let revoke_url = self.revocation_url(provider).await;
            if let Ok(url) = revoke_url {
                if self.endpoints.verify_auth_url(provider, &url).is_ok() {
                    if let Ok(resp) = self
                        .client
                        .post(&url)
                        .header("Accept", "application/json")
                        .form(&[
                            ("token", refresh_tok.as_str()),
                            ("token_type_hint", "refresh_token"),
                            ("client_id", creds.client_id.as_str()),
                        ])
                        .send()
                        .await
                    {
                        if resp.status().is_success() {
                            revoked = true;
                        }
                    }
                }
            }
        }

        let path = credentials_path(&self.data_dir, provider);
        if path.exists() {
            std::fs::remove_file(&path).with_context(|| format!("removing {}", path.display()))?;
        }
        Ok((true, revoked))
    }

    async fn revocation_url(&self, provider: OAuthProvider) -> Result<String> {
        match provider {
            OAuthProvider::Grok => Ok(self.endpoints.grok_revoke.clone()),
            OAuthProvider::Chatgpt => {
                if let Ok(r) = self
                    .client
                    .get(&self.endpoints.chatgpt_openid_config)
                    .header("Accept", "application/json")
                    .send()
                    .await
                {
                    if r.status().is_success() {
                        if let Ok(cfg) = r.json::<OpenIdConfig>().await {
                            if let Some(ep) = cfg.revocation_endpoint {
                                return Ok(ep);
                            }
                        }
                    }
                }
                Ok(self.endpoints.chatgpt_revoke_fallback.clone())
            }
        }
    }
}

pub struct PendingChatgptLogin {
    is_new_registration: bool,
    expected_client_id: Option<String>,
    expected_subject: Option<String>,
    host_id: String,
    verifier: String,
    state: String,
    nonce: String,
    redirect_uri: String,
}

impl Drop for PendingChatgptLogin {
    fn drop(&mut self) {
        self.verifier.zeroize();
        self.state.zeroize();
        self.nonce.zeroize();
    }
}

fn extract_oauth_error(body: &str) -> String {
    if let Ok(e) = serde_json::from_str::<OAuthErrorBody>(body) {
        match (e.error, e.error_description) {
            (Some(err), Some(desc)) if !desc.is_empty() => return format!("{err}: {desc}"),
            (Some(err), _) => return err,
            _ => {}
        }
    }
    let trimmed = body.trim();
    if trimmed.len() > 240 {
        format!("{}…", &trimmed[..240])
    } else {
        trimmed.to_string()
    }
}

// ---- CLI runner for `clanker auth ...` -------------------------------------

pub async fn run_cli_login(
    data_dir: &Path,
    provider: &str,
    port: u16,
    unofficial: bool,
) -> Result<()> {
    let p = OAuthProvider::parse(provider)?;
    let mgr = AuthManager::new(data_dir.to_path_buf())?;
    let st = match p {
        OAuthProvider::Chatgpt => mgr.login_chatgpt(port).await?,
        OAuthProvider::Grok => mgr.login_grok(unofficial).await?,
    };
    let who = st
        .account_email
        .as_deref()
        .unwrap_or("(account email not provided)");
    let exp = st
        .expires_at
        .and_then(|ts| chrono::DateTime::from_timestamp(ts, 0))
        .map(|d| {
            d.with_timezone(&chrono::Local)
                .format("%Y-%m-%d %H:%M %Z")
                .to_string()
        })
        .unwrap_or_else(|| "unknown".into());
    println!(
        "Signed in to {}{}: {who} (access token expires {exp})",
        st.provider,
        if st.unofficial { " [UNOFFICIAL]" } else { "" }
    );
    Ok(())
}

pub fn run_cli_status(data_dir: &Path, provider: Option<&str>) -> Result<()> {
    let mgr = AuthManager::new(data_dir.to_path_buf())?;
    let statuses = match provider {
        Some(name) => vec![mgr.status(OAuthProvider::parse(name)?)],
        None => mgr.status_all(),
    };
    for st in statuses {
        let tag = if st.unofficial { " [unofficial]" } else { "" };
        if !st.signed_in {
            println!("{}{tag}: not signed in", st.provider);
            continue;
        }
        let who = st.account_email.as_deref().unwrap_or("(unknown email)");
        let exp = st
            .expires_at
            .and_then(|ts| chrono::DateTime::from_timestamp(ts, 0))
            .map(|d| {
                d.with_timezone(&chrono::Local)
                    .format("%Y-%m-%d %H:%M %Z")
                    .to_string()
            })
            .unwrap_or_else(|| "unknown".into());
        let refresh = if st.has_refresh_token { "yes" } else { "no" };
        println!(
            "{}{tag}: signed in as {who} (expires: {exp}, refresh: {refresh})",
            st.provider
        );
    }
    Ok(())
}

pub async fn run_cli_logout(data_dir: &Path, target: &str) -> Result<()> {
    let mgr = AuthManager::new(data_dir.to_path_buf())?;
    let targets: Vec<OAuthProvider> = if target.eq_ignore_ascii_case("all") {
        OAuthProvider::ALL.to_vec()
    } else {
        vec![OAuthProvider::parse(target)?]
    };
    for p in targets {
        let (was_signed_in, revoked) = mgr.logout(p).await?;
        if !was_signed_in {
            println!("{}: not signed in", p.id());
        } else if revoked {
            println!("{}: signed out and revoked remote session", p.id());
        } else {
            println!(
                "{}: local credentials removed (remote revocation was not confirmed; you can also disconnect in account settings)",
                p.id()
            );
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use ring::signature::{ECDSA_P256_SHA256_FIXED_SIGNING, EcdsaKeyPair, KeyPair};
    use std::sync::atomic::{AtomicUsize, Ordering};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    fn tmp_dir(tag: &str) -> PathBuf {
        let n = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let d = std::env::temp_dir().join(format!("clanker-auth-{tag}-{n}"));
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    fn sign_es256_jwt(kp: &EcdsaKeyPair, kid: &str, claims: &serde_json::Value) -> String {
        let hdr = URL_SAFE_NO_PAD.encode(
            serde_json::json!({"alg": "ES256", "typ": "JWT", "kid": kid})
                .to_string()
                .as_bytes(),
        );
        let pay = URL_SAFE_NO_PAD.encode(claims.to_string().as_bytes());
        let signing_input = format!("{hdr}.{pay}");
        let rng = SystemRandom::new();
        let sig = kp.sign(&rng, signing_input.as_bytes()).unwrap();
        let sig_b64 = URL_SAFE_NO_PAD.encode(sig.as_ref());
        format!("{signing_input}.{sig_b64}")
    }

    fn jwk_from_p256(kp: &EcdsaKeyPair, kid: &str) -> serde_json::Value {
        let pub_bytes = kp.public_key().as_ref();
        assert_eq!(pub_bytes.len(), 65);
        assert_eq!(pub_bytes[0], 0x04);
        serde_json::json!({
            "keys": [{
                "kty": "EC",
                "crv": "P-256",
                "alg": "ES256",
                "kid": kid,
                "x": URL_SAFE_NO_PAD.encode(&pub_bytes[1..33]),
                "y": URL_SAFE_NO_PAD.encode(&pub_bytes[33..65]),
            }]
        })
    }

    #[test]
    fn pkce_s256_matches_rfc7636_vector() {
        let verifier = "dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk";
        let expected = "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM";
        assert_eq!(pkce_s256_challenge(verifier), expected);
    }

    #[test]
    fn host_pinning_rejects_non_https_and_wrong_hosts() {
        assert!(
            verify_pinned_url(
                "https://api.openai.com/v1/responses",
                "api.openai.com",
                false
            )
            .is_ok()
        );
        assert!(
            verify_pinned_url(
                "https://cli-chat-proxy.grok.com/v1/responses",
                "cli-chat-proxy.grok.com",
                false
            )
            .is_ok()
        );
        assert!(
            verify_pinned_url(
                "http://api.openai.com/v1/responses",
                "api.openai.com",
                false
            )
            .is_err()
        );
        assert!(
            verify_pinned_url("https://evil.example/v1/responses", "api.openai.com", false)
                .is_err()
        );
        assert!(
            verify_pinned_url(
                "https://api.openai.com.evil.example/v1",
                "api.openai.com",
                false
            )
            .is_err()
        );
    }

    #[tokio::test]
    async fn chatgpt_full_flow_jwks_perms_serialized_refresh_and_logout() {
        let data = tmp_dir("chatgpt-full");
        let rng = SystemRandom::new();
        let pkcs8 = EcdsaKeyPair::generate_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, &rng).unwrap();
        let kp = Arc::new(
            EcdsaKeyPair::from_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, pkcs8.as_ref(), &rng)
                .unwrap(),
        );
        let jwks_json = jwk_from_p256(&kp, "k1");

        let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let mock_port = listener.local_addr().unwrap().port();
        let mock_base = format!("http://127.0.0.1:{mock_port}");

        let nonce_slot: Arc<Mutex<String>> = Arc::new(Mutex::new(String::new()));
        let refresh_count = Arc::new(AtomicUsize::new(0));
        let revoked_tokens: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(vec![]));

        let (kp2, ns2, rc2, rev2, base2) = (
            kp.clone(),
            nonce_slot.clone(),
            refresh_count.clone(),
            revoked_tokens.clone(),
            mock_base.clone(),
        );
        let server = tokio::spawn(async move {
            loop {
                let Ok((mut s, _)) = listener.accept().await else {
                    break;
                };
                let (kp, ns, rc, rev, base, jwks) = (
                    kp2.clone(),
                    ns2.clone(),
                    rc2.clone(),
                    rev2.clone(),
                    base2.clone(),
                    jwks_json.clone(),
                );
                tokio::spawn(async move {
                    let mut buf = vec![0u8; 8192];
                    let n = s.read(&mut buf).await.unwrap_or(0);
                    let req = String::from_utf8_lossy(&buf[..n]);
                    let first = req.lines().next().unwrap_or("");
                    let path = first.split_whitespace().nth(1).unwrap_or("");
                    let body = req.split("\r\n\r\n").nth(1).unwrap_or("");

                    let (code, resp_body) = if path == "/.well-known/openid-configuration" {
                        (
                            "200 OK",
                            serde_json::json!({
                                "jwks_uri": format!("{base}/.well-known/jwks.json"),
                                "revocation_endpoint": format!("{base}/api/accounts/oauth/revoke"),
                            })
                            .to_string(),
                        )
                    } else if path == "/.well-known/jwks.json" {
                        ("200 OK", jwks.to_string())
                    } else if path == "/api/accounts/oauth/token" {
                        let params: HashMap<String, String> =
                            url::form_urlencoded::parse(body.as_bytes())
                                .into_owned()
                                .collect();
                        if params.get("grant_type").map(String::as_str)
                            == Some("authorization_code")
                        {
                            let nonce = ns.lock().unwrap().clone();
                            let claims = serde_json::json!({
                                "iss": base,
                                "aud": "oaiapp_test123",
                                "sub": "user_sub_1",
                                "email": "alice@example.com",
                                "nonce": nonce,
                                "exp": now_unix() + 3600,
                            });
                            let id_tok = sign_es256_jwt(&kp, "k1", &claims);
                            (
                                "200 OK",
                                serde_json::json!({
                                    "access_token": "chatgpt-access-token-initial-9999",
                                    "refresh_token": "chatgpt-refresh-token-initial-8888",
                                    "id_token": id_tok,
                                    "token_type": "Bearer",
                                    "expires_in": 3600,
                                    "scope": CHATGPT_SCOPES,
                                })
                                .to_string(),
                            )
                        } else {
                            let c = rc.fetch_add(1, Ordering::SeqCst) + 1;
                            tokio::time::sleep(Duration::from_millis(40)).await;
                            (
                                "200 OK",
                                serde_json::json!({
                                    "access_token": format!("chatgpt-access-refreshed-{c}-7777"),
                                    "refresh_token": format!("chatgpt-refresh-rotated-{c}-6666"),
                                    "token_type": "Bearer",
                                    "expires_in": 3600,
                                    "scope": CHATGPT_SCOPES,
                                })
                                .to_string(),
                            )
                        }
                    } else if path == "/api/accounts/oauth/revoke" {
                        let params: HashMap<String, String> =
                            url::form_urlencoded::parse(body.as_bytes())
                                .into_owned()
                                .collect();
                        if let Some(t) = params.get("token") {
                            rev.lock().unwrap().push(t.clone());
                        }
                        ("200 OK", String::new())
                    } else {
                        ("404 Not Found", "not found".into())
                    };
                    let resp = format!(
                        "HTTP/1.1 {code}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{resp_body}",
                        resp_body.len()
                    );
                    let _ = s.write_all(resp.as_bytes()).await;
                });
            }
        });

        let mgr = AuthManager::with_endpoints(data.clone(), OAuthEndpoints::for_test(&mock_base))
            .unwrap();
        let cb_listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let cb_port = cb_listener.local_addr().unwrap().port();
        let (auth_url, pending) = mgr.begin_chatgpt_login(cb_port).unwrap();
        assert!(auth_url.contains("client_id=dynamic_agent_client"));
        assert!(auth_url.contains("agent_name_hint=Clanker"));
        assert!(auth_url.contains("code_challenge_method=S256"));
        *nonce_slot.lock().unwrap() = pending.nonce.clone();
        let state = pending.state.clone();

        // Simulate browser: hit /favicon.ico first (must be ignored), then /auth/callback
        let browser = tokio::spawn(async move {
            let client = reqwest::Client::new();
            let _ = client
                .get(format!("http://127.0.0.1:{cb_port}/favicon.ico"))
                .send()
                .await;
            let r = client
                .get(format!(
                    "http://127.0.0.1:{cb_port}/auth/callback?code=code123&state={state}&client_id=oaiapp_test123"
                ))
                .send()
                .await
                .unwrap();
            assert_eq!(r.status(), 200);
        });

        let st = mgr
            .finish_chatgpt_login(cb_listener, pending, Duration::from_secs(10))
            .await
            .unwrap();
        browser.await.unwrap();

        assert!(st.signed_in);
        assert_eq!(st.account_email.as_deref(), Some("alice@example.com"));
        assert!(st.has_refresh_token);
        assert!(!st.unofficial);

        // Verify 0700 / 0600 Unix permissions
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let dir_mode = std::fs::metadata(auth_dir(&data))
                .unwrap()
                .permissions()
                .mode()
                & 0o777;
            let file_mode = std::fs::metadata(credentials_path(&data, OAuthProvider::Chatgpt))
                .unwrap()
                .permissions()
                .mode()
                & 0o777;
            assert_eq!(dir_mode, 0o700);
            assert_eq!(file_mode, 0o600);
        }

        // Verify redaction of access & refresh tokens
        let leaked =
            "err: chatgpt-access-token-initial-9999 and chatgpt-refresh-token-initial-8888";
        let scrubbed = redact_secrets(leaked);
        assert!(!scrubbed.contains("chatgpt-access-token-initial-9999"));
        assert!(!scrubbed.contains("chatgpt-refresh-token-initial-8888"));

        // Re-auth should reuse issued client_id and omit agent_name_hint
        let (reauth_url, _p2) = mgr.begin_chatgpt_login(cb_port).unwrap();
        assert!(reauth_url.contains("client_id=oaiapp_test123"));
        assert!(!reauth_url.contains("agent_name_hint"));

        // Force expiry and test concurrent serialized refresh
        let mut c = load_credentials(&data, OAuthProvider::Chatgpt)
            .unwrap()
            .unwrap();
        c.expires_at = now_unix() - 10;
        save_credentials(&data, OAuthProvider::Chatgpt, &c).unwrap();

        let (t1, t2, t3, t4) = tokio::join!(
            mgr.access_token(OAuthProvider::Chatgpt),
            mgr.access_token(OAuthProvider::Chatgpt),
            mgr.access_token(OAuthProvider::Chatgpt),
            mgr.access_token(OAuthProvider::Chatgpt),
        );
        assert_eq!(
            refresh_count.load(Ordering::SeqCst),
            1,
            "concurrent refreshes must serialize"
        );
        for t in [t1, t2, t3, t4] {
            assert_eq!(t.unwrap().expose(), "chatgpt-access-refreshed-1-7777");
        }
        let persisted = load_credentials(&data, OAuthProvider::Chatgpt)
            .unwrap()
            .unwrap();
        assert_eq!(
            persisted.refresh_token.as_deref(),
            Some("chatgpt-refresh-rotated-1-6666")
        );

        // Logout revokes the latest rotated refresh token and deletes local file
        let (was_in, revoked) = mgr.logout(OAuthProvider::Chatgpt).await.unwrap();
        assert!(was_in && revoked);
        assert!(!credentials_path(&data, OAuthProvider::Chatgpt).exists());
        assert_eq!(
            revoked_tokens.lock().unwrap().as_slice(),
            &["chatgpt-refresh-rotated-1-6666"]
        );

        server.abort();
        let _ = std::fs::remove_dir_all(data);
    }

    #[tokio::test]
    async fn chatgpt_rejects_state_mismatch_and_missing_scope() {
        let data = tmp_dir("chatgpt-reject");
        let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let mock_port = listener.local_addr().unwrap().port();
        let mock_base = format!("http://127.0.0.1:{mock_port}");

        // Mock server that returns token WITHOUT chatgpt.tokens.use.direct scope
        let server = tokio::spawn(async move {
            loop {
                let Ok((mut s, _)) = listener.accept().await else {
                    break;
                };
                tokio::spawn(async move {
                    let mut buf = vec![0u8; 4096];
                    let _ = s.read(&mut buf).await;
                    let body = serde_json::json!({
                        "access_token": "tok-no-plan-scope-1234",
                        "token_type": "Bearer",
                        "expires_in": 3600,
                        "scope": "openid profile email"
                    })
                    .to_string();
                    let resp = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                        body.len()
                    );
                    let _ = s.write_all(resp.as_bytes()).await;
                });
            }
        });

        let mgr = AuthManager::with_endpoints(data.clone(), OAuthEndpoints::for_test(&mock_base))
            .unwrap();

        // 1. State mismatch
        let cb1 = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let p1 = cb1.local_addr().unwrap().port();
        let (_, pending1) = mgr.begin_chatgpt_login(p1).unwrap();
        tokio::spawn(async move {
            let _ = reqwest::get(format!(
                "http://127.0.0.1:{p1}/auth/callback?code=c&state=WRONG&client_id=oaiapp_x"
            ))
            .await;
        });
        let err1 = mgr
            .finish_chatgpt_login(cb1, pending1, Duration::from_secs(5))
            .await
            .unwrap_err();
        assert!(err1.to_string().contains("state mismatch"));

        // 2. Missing chatgpt.tokens.use.direct scope
        let cb2 = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let p2 = cb2.local_addr().unwrap().port();
        let (_, pending2) = mgr.begin_chatgpt_login(p2).unwrap();
        let st2 = pending2.state.clone();
        tokio::spawn(async move {
            let _ = reqwest::get(format!(
                "http://127.0.0.1:{p2}/auth/callback?code=c&state={st2}&client_id=oaiapp_x"
            ))
            .await;
        });
        let err2 = mgr
            .finish_chatgpt_login(cb2, pending2, Duration::from_secs(5))
            .await
            .unwrap_err();
        assert!(err2.to_string().contains("chatgpt.tokens.use.direct"));
        assert!(!credentials_path(&data, OAuthProvider::Chatgpt).exists());

        server.abort();
        let _ = std::fs::remove_dir_all(data);
    }

    #[tokio::test]
    async fn grok_device_flow_unofficial_gate_polling_and_refresh() {
        let data = tmp_dir("grok-dev");
        let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let mock_port = listener.local_addr().unwrap().port();
        let mock_base = format!("http://127.0.0.1:{mock_port}");

        let polls = Arc::new(AtomicUsize::new(0));
        let polls2 = polls.clone();
        let server = tokio::spawn(async move {
            loop {
                let Ok((mut s, _)) = listener.accept().await else {
                    break;
                };
                let polls = polls2.clone();
                tokio::spawn(async move {
                    let mut buf = vec![0u8; 4096];
                    let n = s.read(&mut buf).await.unwrap_or(0);
                    let req = String::from_utf8_lossy(&buf[..n]);
                    let first = req.lines().next().unwrap_or("");
                    let path = first.split_whitespace().nth(1).unwrap_or("");
                    let body = req.split("\r\n\r\n").nth(1).unwrap_or("");

                    let (code, resp_body) = if path == "/oauth2/device/code" {
                        (
                            "200 OK",
                            serde_json::json!({
                                "device_code": "dev_code_abc",
                                "user_code": "ABCD-1234",
                                "verification_uri": "https://auth.x.ai/device",
                                "expires_in": 300,
                                "interval": 1
                            })
                            .to_string(),
                        )
                    } else if path == "/oauth2/token" && body.contains("device_code") {
                        let c = polls.fetch_add(1, Ordering::SeqCst);
                        match c {
                            0 => (
                                "400 Bad Request",
                                r#"{"error":"authorization_pending"}"#.into(),
                            ),
                            1 => ("400 Bad Request", r#"{"error":"slow_down"}"#.into()),
                            _ => (
                                "200 OK",
                                serde_json::json!({
                                    "access_token": "grok-access-token-1111",
                                    "refresh_token": "grok-refresh-token-2222",
                                    "token_type": "Bearer",
                                    "expires_in": 3600,
                                    "scope": GROK_SCOPES
                                })
                                .to_string(),
                            ),
                        }
                    } else if path == "/oauth2/token" && body.contains("refresh_token") {
                        (
                            "200 OK",
                            serde_json::json!({
                                "access_token": "grok-access-refreshed-3333",
                                "refresh_token": "grok-refresh-rotated-4444",
                                "token_type": "Bearer",
                                "expires_in": 3600,
                                "scope": GROK_SCOPES
                            })
                            .to_string(),
                        )
                    } else {
                        ("404 Not Found", "not found".into())
                    };
                    let resp = format!(
                        "HTTP/1.1 {code}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{resp_body}",
                        resp_body.len()
                    );
                    let _ = s.write_all(resp.as_bytes()).await;
                });
            }
        });

        let mgr = AuthManager::with_endpoints(data.clone(), OAuthEndpoints::for_test(&mock_base))
            .unwrap();

        // Must fail without --unofficial
        let err = mgr.login_grok_with_poll_scale(false, 5).await.unwrap_err();
        assert!(err.to_string().contains("--unofficial"));

        // Succeeds with --unofficial after authorization_pending + slow_down
        let st = mgr.login_grok_with_poll_scale(true, 5).await.unwrap();
        assert!(st.signed_in);
        assert!(st.unofficial);
        assert!(st.has_refresh_token);
        assert_eq!(polls.load(Ordering::SeqCst), 3);

        // Refresh works
        let mut c = load_credentials(&data, OAuthProvider::Grok)
            .unwrap()
            .unwrap();
        c.expires_at = now_unix() - 5;
        save_credentials(&data, OAuthProvider::Grok, &c).unwrap();
        let fresh = mgr.access_token(OAuthProvider::Grok).await.unwrap();
        assert_eq!(fresh.expose(), "grok-access-refreshed-3333");

        server.abort();
        let _ = std::fs::remove_dir_all(data);
    }
}
