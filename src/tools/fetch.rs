//! `fetch_url`: HTTP(S) GET with SSRF protection, size/time limits and
//! HTML-to-text conversion.
//!
//! Safety: only http/https; no credentials in URLs; hosts must resolve
//! exclusively to public IPs; the connection is pinned to the vetted IPs
//! (prevents DNS rebinding); redirects are followed manually and re-checked;
//! proxies are disabled so the checks apply to the real peer.

use super::html;
use crate::config::FetchConfig;
use anyhow::{Context, Result, anyhow, bail};
use futures_util::StreamExt;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::time::{Duration, Instant};
use url::{Host, Url};

pub const MAX_REDIRECTS: usize = 5;
const UA: &str = concat!("clanker/", env!("CARGO_PKG_VERSION"));

pub fn is_public_ipv4(ip: Ipv4Addr) -> bool {
    let o = ip.octets();
    !(ip.is_unspecified()
        || ip.is_loopback()
        || ip.is_private()
        || ip.is_link_local()
        || ip.is_broadcast()
        || ip.is_documentation()
        || ip.is_multicast()
        || o[0] == 0
        || (o[0] == 100 && (o[1] & 0xc0) == 64) // 100.64.0.0/10 CGNAT
        || (o[0] == 192 && o[1] == 0 && o[2] == 0) // 192.0.0.0/24
        || (o[0] == 198 && (o[1] & 0xfe) == 18) // 198.18.0.0/15 benchmarking
        || o[0] >= 240) // 240.0.0.0/4 reserved
}

pub fn is_public_ipv6(ip: Ipv6Addr) -> bool {
    if let Some(v4) = ip.to_ipv4_mapped() {
        return is_public_ipv4(v4);
    }
    let s = ip.segments();
    let embedded = |a: u16, b: u16| Ipv4Addr::new((a >> 8) as u8, a as u8, (b >> 8) as u8, b as u8);
    if ip.is_unspecified() || ip.is_loopback() || ip.is_multicast() {
        return false;
    }
    if s[..6].iter().all(|&x| x == 0) {
        return is_public_ipv4(embedded(s[6], s[7])); // IPv4-compatible
    }
    if (s[0] & 0xfe00) == 0xfc00 // unique local fc00::/7
        || (s[0] & 0xffc0) == 0xfe80 // link-local
        || (s[0] & 0xffc0) == 0xfec0 // site-local (deprecated)
        || (s[0] == 0x2001 && s[1] == 0x0db8) // documentation
        || (s[0] == 0x2001 && s[1] == 0) // Teredo
        || s[0] == 0x0100 && s[1..4].iter().all(|&x| x == 0)
    // discard-only
    {
        return false;
    }
    if s[0] == 0x0064 && s[1] == 0xff9b {
        return is_public_ipv4(embedded(s[6], s[7])); // NAT64
    }
    if s[0] == 0x2002 {
        return is_public_ipv4(embedded(s[1], s[2])); // 6to4
    }
    true
}

pub type Cidr = (IpAddr, u8);

pub fn parse_cidr(s: &str) -> Result<Cidr> {
    let (ip, len) = match s.trim().split_once('/') {
        Some((ip, len)) => (ip, Some(len)),
        None => (s.trim(), None),
    };
    let ip: IpAddr = ip.parse().map_err(|_| anyhow!("bad IP '{ip}'"))?;
    let max = if ip.is_ipv4() { 32 } else { 128 };
    let len = match len {
        Some(l) => l
            .parse::<u8>()
            .map_err(|_| anyhow!("bad prefix length '{l}'"))?,
        None => max,
    };
    if len > max {
        bail!("prefix length {len} > {max}");
    }
    Ok((ip, len))
}

pub fn in_cidr(ip: IpAddr, (net, len): Cidr) -> bool {
    match (ip, net) {
        (IpAddr::V4(a), IpAddr::V4(n)) => {
            let mask = if len == 0 {
                0
            } else {
                u32::MAX << (32 - u32::from(len))
            };
            (u32::from(a) & mask) == (u32::from(n) & mask)
        }
        (IpAddr::V6(a), IpAddr::V6(n)) => {
            let mask = if len == 0 {
                0
            } else {
                u128::MAX << (128 - u32::from(len))
            };
            (u128::from(a) & mask) == (u128::from(n) & mask)
        }
        _ => false,
    }
}

/// Public, or explicitly allowed by the user's `allow_cidrs`.
pub fn ip_allowed(ip: IpAddr, allow: &[Cidr]) -> bool {
    is_public_ip(ip) || allow.iter().any(|c| in_cidr(ip, *c))
}

pub fn is_public_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => is_public_ipv4(v4),
        IpAddr::V6(v6) => is_public_ipv6(v6),
    }
}

/// Static checks that need no DNS: scheme, credentials, literal IPs, local names.
pub fn check_url(s: &str, allow: &[Cidr]) -> Result<Url> {
    let url = Url::parse(s.trim()).map_err(|e| anyhow!("invalid URL '{s}': {e}"))?;
    match url.scheme() {
        "http" | "https" => {}
        other => bail!("scheme '{other}:' is not allowed (only http/https)"),
    }
    if !url.username().is_empty() || url.password().is_some() {
        bail!("URLs with embedded credentials are not allowed");
    }
    match url.host() {
        None => bail!("URL has no host"),
        Some(Host::Ipv4(ip)) if !ip_allowed(IpAddr::V4(ip), allow) => {
            bail!("blocked: {ip} is not a public address")
        }
        Some(Host::Ipv6(ip)) if !ip_allowed(IpAddr::V6(ip), allow) => {
            bail!("blocked: {ip} is not a public address")
        }
        Some(Host::Domain(d)) => {
            let d = d.trim_end_matches('.').to_ascii_lowercase();
            if d == "localhost"
                || d.ends_with(".localhost")
                || d.ends_with(".local")
                || d.ends_with(".internal")
                || d.ends_with(".home.arpa")
                || !d.contains('.')
            {
                bail!("blocked: '{d}' is a local/internal host name");
            }
        }
        _ => {}
    }
    Ok(url)
}

/// Resolve a domain and require every address to be public.
async fn resolve_public(url: &Url, allow: &[Cidr]) -> Result<Vec<SocketAddr>> {
    let port = url
        .port_or_known_default()
        .ok_or_else(|| anyhow!("URL has no port"))?;
    let Some(Host::Domain(d)) = url.host() else {
        return Ok(vec![]); // literal IP, already vetted by check_url
    };
    let addrs: Vec<SocketAddr> =
        tokio::time::timeout(Duration::from_secs(5), tokio::net::lookup_host((d, port)))
            .await
            .map_err(|_| anyhow!("DNS lookup for {d} timed out"))?
            .with_context(|| format!("DNS lookup for {d} failed"))?
            .collect();
    if addrs.is_empty() {
        bail!("{d} did not resolve to any address");
    }
    if let Some(bad) = addrs.iter().find(|a| !ip_allowed(a.ip(), allow)) {
        bail!("blocked: {d} resolves to non-public address {}", bad.ip());
    }
    Ok(addrs)
}

#[derive(Debug)]
pub struct FetchResult {
    pub url: String,
    pub status: u16,
    pub content_type: String,
    pub title: Option<String>,
    pub text: String,
    pub truncated: bool,
}

impl FetchResult {}

fn looks_like_html(s: &str) -> bool {
    let head: String = s.chars().take(512).collect::<String>().to_ascii_lowercase();
    head.contains("<html") || head.contains("<!doctype html") || head.contains("<body")
}

/// A raw HTTP response from [`request`] (body capped at `max_bytes`).
pub struct RawResponse {
    pub url: String,
    pub status: u16,
    pub content_type: String,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
    pub truncated: bool,
}

/// Options for [`request`] beyond the SSRF/size policy in [`FetchConfig`].
pub struct RequestOpts<'a> {
    pub method: reqwest::Method,
    pub headers: &'a [(String, String)],
    pub body: Option<Vec<u8>>,
    pub accept: &'a str,
    /// Extra cap on the total time (e.g. a Lua call's remaining budget).
    pub max_time: Option<Duration>,
}

/// SSRF-guarded HTTP request shared by `fetch_url` and Lua's `clanker.http`.
pub async fn request(input: &str, cfg: &FetchConfig, opts: RequestOpts<'_>) -> Result<RawResponse> {
    let allow: Vec<Cidr> = cfg
        .allow_cidrs
        .iter()
        .filter_map(|c| parse_cidr(c).ok())
        .collect();
    let mut url = check_url(input, &allow)?;
    let mut timeout = Duration::from_secs(cfg.timeout_secs.clamp(1, 120));
    if let Some(m) = opts.max_time {
        timeout = timeout.min(m.max(Duration::from_millis(1)));
    }
    let deadline = Instant::now() + timeout;
    let mut method = opts.method;
    let mut body = opts.body;
    for _ in 0..=MAX_REDIRECTS {
        let addrs = resolve_public(&url, &allow).await?;
        let remaining = deadline
            .checked_duration_since(Instant::now())
            .filter(|d| !d.is_zero())
            .ok_or_else(|| anyhow!("timed out after {:.1}s", timeout.as_secs_f32()))?;
        let mut b = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .no_proxy()
            .timeout(remaining)
            .connect_timeout(remaining.min(Duration::from_secs(10)))
            .user_agent(UA);
        if let Some(Host::Domain(d)) = url.host() {
            b = b.resolve_to_addrs(d, &addrs); // pin to vetted IPs
        }
        let client = b.build()?;
        let mut rb = client
            .request(method.clone(), url.clone())
            .header(reqwest::header::ACCEPT, opts.accept);
        for (k, v) in opts.headers {
            rb = rb.header(k.as_str(), v.as_str());
        }
        if let Some(b) = &body {
            rb = rb.body(b.clone());
        }
        let resp = rb
            .send()
            .await
            .map_err(|e| anyhow!("request failed: {e}"))?;
        let status = resp.status();
        if status.is_redirection() {
            let loc = resp
                .headers()
                .get(reqwest::header::LOCATION)
                .and_then(|v| v.to_str().ok())
                .ok_or_else(|| anyhow!("redirect ({status}) without Location"))?;
            let next = url
                .join(loc)
                .map_err(|e| anyhow!("bad redirect target: {e}"))?;
            url = check_url(next.as_str(), &allow)?;
            if method != reqwest::Method::GET && !matches!(status.as_u16(), 307 | 308) {
                method = reqwest::Method::GET;
                body = None;
            }
            continue;
        }
        let ct = resp
            .headers()
            .get(reqwest::header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .unwrap_or("")
            .to_ascii_lowercase();
        let headers = resp
            .headers()
            .iter()
            .filter_map(|(k, v)| Some((k.as_str().to_string(), v.to_str().ok()?.to_string())))
            .collect();
        let mut buf: Vec<u8> = Vec::new();
        let mut truncated = false;
        let mut stream = resp.bytes_stream();
        while let Some(chunk) = stream.next().await {
            let chunk = chunk.map_err(|e| anyhow!("reading body failed: {e}"))?;
            let room = cfg.max_bytes.saturating_sub(buf.len());
            if chunk.len() > room {
                buf.extend_from_slice(&chunk[..room]);
                truncated = true;
                break;
            }
            buf.extend_from_slice(&chunk);
        }
        return Ok(RawResponse {
            url: url.to_string(),
            status: status.as_u16(),
            content_type: ct,
            headers,
            body: buf,
            truncated,
        });
    }
    bail!("too many redirects (>{MAX_REDIRECTS})")
}

pub async fn fetch(input: &str, cfg: &FetchConfig) -> Result<FetchResult> {
    let r = request(
        input,
        cfg,
        RequestOpts {
            method: reqwest::Method::GET,
            headers: &[],
            body: None,
            accept: "text/html,application/xhtml+xml,text/plain;q=0.9,application/json;q=0.8,*/*;q=0.1",
            max_time: None,
        },
    )
    .await?;
    let ct = r.content_type;
    let textual = ct.is_empty()
        || ct.starts_with("text/")
        || ct.contains("json")
        || ct.contains("xml")
        || ct.contains("javascript");
    if !textual {
        bail!("unsupported content type '{ct}' (only text, HTML, JSON, XML)");
    }
    let raw = String::from_utf8_lossy(&r.body);
    let is_html = ct.contains("html") || (ct.is_empty() && looks_like_html(&raw));
    let (title, text) = if is_html {
        (html::extract_title(&raw), html::html_to_text(&raw))
    } else {
        (None, raw.into_owned())
    };
    Ok(FetchResult {
        url: r.url,
        status: r.status,
        content_type: ct,
        title,
        text,
        truncated: r.truncated,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ipv4_classification() {
        for ip in [
            "127.0.0.1",
            "10.1.2.3",
            "172.16.0.1",
            "192.168.1.1",
            "169.254.169.254",
            "0.0.0.0",
            "100.64.0.1",
            "255.255.255.255",
            "224.0.0.1",
            "198.18.0.1",
            "192.0.2.1",
            "240.0.0.1",
        ] {
            assert!(!is_public_ip(ip.parse().unwrap()), "{ip} should be blocked");
        }
        for ip in [
            "1.1.1.1",
            "8.8.8.8",
            "93.184.216.34",
            "172.32.0.1",
            "100.128.0.1",
        ] {
            assert!(is_public_ip(ip.parse().unwrap()), "{ip} should be allowed");
        }
    }

    #[test]
    fn ipv6_classification() {
        for ip in [
            "::1",
            "::",
            "fe80::1",
            "fc00::1",
            "fd12:3456::1",
            "::ffff:127.0.0.1",
            "::ffff:10.0.0.1",
            "2001:db8::1",
            "ff02::1",
            "64:ff9b::7f00:1",
            "2002:7f00:1::1",
            "::127.0.0.1",
        ] {
            assert!(!is_public_ip(ip.parse().unwrap()), "{ip} should be blocked");
        }
        for ip in [
            "2606:4700:4700::1111",
            "2001:4860:4860::8888",
            "::ffff:8.8.8.8",
        ] {
            assert!(is_public_ip(ip.parse().unwrap()), "{ip} should be allowed");
        }
    }

    #[test]
    fn url_checks() {
        assert!(check_url("https://example.com/page", &[]).is_ok());
        assert!(check_url("http://93.184.216.34/", &[]).is_ok());
        for bad in [
            "file:///etc/passwd",
            "ftp://example.com",
            "gopher://example.com",
            "http://localhost:8080",
            "http://foo.localhost",
            "http://127.0.0.1",
            "http://[::1]:80/",
            "http://169.254.169.254/latest/meta-data",
            "http://metadata.google.internal/",
            "http://user:pass@example.com",
            "http://intranet/",
            "http://2130706433/", // decimal form of 127.0.0.1
            "http://0x7f.0.0.1/",
            "not a url",
        ] {
            assert!(check_url(bad, &[]).is_err(), "{bad} should be rejected");
        }
    }

    #[test]
    fn cidr_allowlist() {
        let c = parse_cidr("198.18.0.0/15").unwrap();
        assert!(in_cidr("198.19.255.1".parse().unwrap(), c));
        assert!(!in_cidr("198.20.0.1".parse().unwrap(), c));
        assert!(ip_allowed("198.18.0.1".parse().unwrap(), &[c]));
        assert!(!ip_allowed("127.0.0.1".parse().unwrap(), &[c]));
        assert!(in_cidr(
            "fd00::5".parse().unwrap(),
            parse_cidr("fd00::/8").unwrap()
        ));
        assert!(parse_cidr("1.2.3.4/33").is_err());
        assert!(parse_cidr("nope").is_err());
        assert!(check_url("http://198.18.0.9/", &[c]).is_ok());
        assert!(check_url("http://localhost/", &[parse_cidr("127.0.0.0/8").unwrap()]).is_err());
    }

    #[tokio::test]
    async fn fetch_rejects_private_targets_before_connecting() {
        let cfg = FetchConfig::default();
        let e = fetch("http://10.0.0.1/", &cfg)
            .await
            .unwrap_err()
            .to_string();
        assert!(e.contains("blocked"), "{e}");
        let e = fetch("javascript:alert(1)", &cfg)
            .await
            .unwrap_err()
            .to_string();
        assert!(e.contains("not allowed"), "{e}");
    }

    /// Needs internet access: `cargo test -- --ignored fetch_live`.
    /// Set CLANKER_TEST_ALLOW_CIDR (e.g. 198.18.0.0/15) behind a fake-IP DNS proxy.
    #[tokio::test]
    #[ignore = "requires live DNS and HTTPS access to example.com"]
    async fn fetch_live_example_com() {
        let mut cfg = FetchConfig::default();
        if let Ok(c) = std::env::var("CLANKER_TEST_ALLOW_CIDR") {
            cfg.allow_cidrs.push(c);
        }
        let r = fetch("https://example.com/", &cfg).await.unwrap();
        assert_eq!(r.status, 200);
        assert!(r.text.contains("documentation examples"), "{}", r.text);
        assert!(!r.text.contains("color-scheme"));
        assert_eq!(r.title.as_deref(), Some("Example Domain"));
    }
}
