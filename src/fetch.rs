//! Shared SSRF-safe HTTPS client and bounded streaming download utilities used by `library`
//! and `spool` fetchers.

use anyhow::{Context, Result, bail};
use sha2::{Digest, Sha256};
use std::io::Write;
use std::path::Path;

pub(crate) fn is_safe_public_ipv4(ip: std::net::Ipv4Addr) -> bool {
    let octets = ip.octets();
    let is_this_network = octets[0] == 0;
    let is_reserved = octets[0] >= 240;
    let is_cgnat = octets[0] == 100 && (octets[1] & 0b1100_0000) == 64;
    let is_benchmark = octets[0] == 198 && (octets[1] & 0b1111_1110) == 18;
    let is_doc = (octets[0] == 192 && octets[1] == 0 && octets[2] == 2)
        || (octets[0] == 198 && octets[1] == 51 && octets[2] == 100)
        || (octets[0] == 203 && octets[1] == 0 && octets[2] == 113);
    !(ip.is_loopback()
        || ip.is_private()
        || ip.is_link_local()
        || ip.is_unspecified()
        || ip.is_broadcast()
        || ip.is_multicast()
        || is_this_network
        || is_reserved
        || is_cgnat
        || is_benchmark
        || is_doc)
}

pub(crate) fn is_safe_public_ip(ip: std::net::IpAddr) -> bool {
    match ip {
        std::net::IpAddr::V4(v4) => is_safe_public_ipv4(v4),
        std::net::IpAddr::V6(v6) => {
            if let Some(v4) = v6.to_ipv4_mapped() {
                return is_safe_public_ipv4(v4);
            }
            let segs = v6.segments();
            let is_unique_local = (segs[0] & 0xfe00) == 0xfc00;
            let is_link_local = (segs[0] & 0xffc0) == 0xfe80;
            let is_site_local = (segs[0] & 0xffc0) == 0xfec0;
            let is_nat64_well_known = segs[0] == 0x0064
                && segs[1] == 0xff9b
                && segs[2] == 0
                && segs[3] == 0
                && segs[4] == 0
                && segs[5] == 0;
            let is_nat64_local = segs[0] == 0x0064 && segs[1] == 0xff9b && segs[2] == 0x0001;
            let is_siit = segs[0] == 0
                && segs[1] == 0
                && segs[2] == 0
                && segs[3] == 0
                && segs[4] == 0xffff
                && segs[5] == 0;
            let is_ipv4_compat = segs[0] == 0
                && segs[1] == 0
                && segs[2] == 0
                && segs[3] == 0
                && segs[4] == 0
                && segs[5] == 0;
            let is_6to4 = segs[0] == 0x2002;
            let is_teredo = segs[0] == 0x2001 && segs[1] == 0x0000;
            let is_discard = segs[0] == 0x0100 && segs[1] == 0 && segs[2] == 0 && segs[3] == 0;
            let is_doc_v6 = segs[0] == 0x2001 && segs[1] == 0x0db8;
            let is_benchmark_v6 = segs[0] == 0x2001 && segs[1] == 0x0002 && segs[2] == 0;
            !(v6.is_loopback()
                || v6.is_unspecified()
                || v6.is_multicast()
                || is_unique_local
                || is_link_local
                || is_site_local
                || is_nat64_well_known
                || is_nat64_local
                || is_siit
                || is_ipv4_compat
                || is_6to4
                || is_teredo
                || is_discard
                || is_doc_v6
                || is_benchmark_v6)
        }
    }
}

pub fn is_safe_public_https_url(u: &url::Url) -> bool {
    if u.scheme() != "https" || !u.username().is_empty() || u.password().is_some() {
        return false;
    }
    match u.host() {
        Some(url::Host::Domain(dom)) => {
            let low = dom.trim_end_matches('.').to_ascii_lowercase();
            #[expect(
                clippy::case_sensitive_file_extension_comparisons,
                reason = "lowercased DNS domain suffix, not a file extension"
            )]
            let is_local_domain = low.ends_with(".local");
            !(low.is_empty()
                || low == "localhost"
                || low.ends_with(".localhost")
                || is_local_domain
                || low.ends_with(".internal")
                || low.ends_with(".home.arpa"))
        }
        Some(url::Host::Ipv4(ip)) => is_safe_public_ipv4(ip),
        Some(url::Host::Ipv6(ip)) => is_safe_public_ip(std::net::IpAddr::V6(ip)),
        None => false,
    }
}

pub(crate) fn is_safe_arxiv_https_url(u: &url::Url) -> bool {
    if u.scheme() != "https" || !u.username().is_empty() || u.password().is_some() {
        return false;
    }
    match u.host() {
        Some(url::Host::Domain(dom)) => {
            let low = dom.trim_end_matches('.').to_ascii_lowercase();
            low == "arxiv.org" || low == "export.arxiv.org"
        }
        _ => false,
    }
}

/// DNS resolver that rejects loopback, private, link-local, ULA, and CGNAT addresses
/// at connection time (closing DNS-rebinding and private-DNS SSRF vectors).
pub(crate) struct SafePublicDnsResolver;

impl reqwest::dns::Resolve for SafePublicDnsResolver {
    fn resolve(&self, name: reqwest::dns::Name) -> reqwest::dns::Resolving {
        let host = name.as_str().to_string();
        Box::pin(async move {
            let resolved = tokio::net::lookup_host((host.as_str(), 0)).await?;
            let public_addrs: Vec<std::net::SocketAddr> =
                resolved.filter(|sa| is_safe_public_ip(sa.ip())).collect();
            if public_addrs.is_empty() {
                let err: Box<dyn std::error::Error + Send + Sync> = Box::new(std::io::Error::new(
                    std::io::ErrorKind::PermissionDenied,
                    format!("blocked connection to non-public IP address for `{host}`"),
                ));
                return Err(err);
            }
            let iter: reqwest::dns::Addrs = Box::new(public_addrs.into_iter());
            Ok(iter)
        })
    }
}

#[derive(Clone, Copy)]
pub enum HttpFetchPolicy {
    Doi,
    Arxiv,
    PublicHttps,
}

fn build_redirect_policy(policy: HttpFetchPolicy) -> reqwest::redirect::Policy {
    reqwest::redirect::Policy::custom(move |attempt| {
        if attempt.previous().len() >= 5 {
            attempt.error("too many redirects")
        } else {
            let allowed = match policy {
                HttpFetchPolicy::Arxiv => is_safe_arxiv_https_url(attempt.url()),
                HttpFetchPolicy::Doi | HttpFetchPolicy::PublicHttps => {
                    is_safe_public_https_url(attempt.url())
                }
            };
            if !allowed {
                attempt.error("blocked disallowed, non-HTTPS, or private/loopback redirect target")
            } else {
                attempt.follow()
            }
        }
    })
}

/// Redact embedded credentials, query strings, and fragments from a URL before placing it in
/// error messages or logs.
pub(crate) fn redact_url_for_display(raw: &str) -> String {
    let Ok(mut u) = url::Url::parse(raw) else {
        return "<invalid-url>".to_string();
    };
    let had_query = u.query().is_some();
    let _ = u.set_username("");
    let _ = u.set_password(None);
    u.set_query(None);
    u.set_fragment(None);
    if had_query {
        format!("{u}?<redacted>")
    } else {
        u.to_string()
    }
}

pub const USE_ENV_PROXY_ENV: &str = "AUTOCRANK_USE_ENV_PROXY";

fn parse_env_bool(raw: Option<&str>) -> bool {
    raw.is_some_and(|s| matches!(s.trim().to_ascii_lowercase().as_str(), "1" | "true" | "yes"))
}

fn is_cook_worker_value(raw: Option<&str>) -> bool {
    raw.is_some_and(|v| {
        let t = v.trim();
        !t.is_empty() && t != "0" && !t.eq_ignore_ascii_case("false")
    })
}

fn env_proxy_allowed_from(use_proxy: Option<&str>, cook_worker: Option<&str>) -> bool {
    !is_cook_worker_value(cook_worker) && parse_env_bool(use_proxy)
}

/// Returns `true` only when the user explicitly opted into routing fetches through ambient
/// `HTTP(S)_PROXY` / `ALL_PROXY` environment variables outside Cook worker subprocesses.
pub(crate) fn env_proxy_allowed() -> bool {
    if cfg!(test) {
        return false;
    }
    env_proxy_allowed_from(
        std::env::var(USE_ENV_PROXY_ENV).ok().as_deref(),
        std::env::var("AUTOCRANK_COOK_WORKER").ok().as_deref(),
    )
}

fn env_proxy_configured() -> bool {
    if cfg!(test) {
        return false;
    }
    [
        "HTTPS_PROXY",
        "https_proxy",
        "HTTP_PROXY",
        "http_proxy",
        "ALL_PROXY",
        "all_proxy",
    ]
    .iter()
    .any(|k| std::env::var(k).ok().is_some_and(|v| !v.trim().is_empty()))
}

fn proxy_hint_suffix_from(
    proxy_allowed: bool,
    proxy_configured: bool,
    cook_worker: bool,
) -> &'static str {
    if !proxy_allowed && proxy_configured && !cook_worker {
        " (ambient HTTP(S)_PROXY is ignored by default for SSRF safety; set AUTOCRANK_USE_ENV_PROXY=1 to route through your configured proxy)"
    } else {
        ""
    }
}

/// Actionable error suffix when an ambient proxy env var is configured but ignored by default.
pub(crate) fn proxy_hint_suffix() -> &'static str {
    let cook_worker =
        !cfg!(test) && is_cook_worker_value(std::env::var("AUTOCRANK_COOK_WORKER").ok().as_deref());
    proxy_hint_suffix_from(env_proxy_allowed(), env_proxy_configured(), cook_worker)
}

/// Apply SSRF-safe proxy and DNS settings to a `reqwest::ClientBuilder`.
/// By default, disables ambient proxies (`.no_proxy()`) and pins DNS through
/// `SafePublicDnsResolver`. When `AUTOCRANK_USE_ENV_PROXY=1` is explicitly set (outside Cook
/// workers), honors system proxy env vars and system DNS so private-LAN institutional proxies
/// can connect while target-URL and redirect host policies still enforce HTTPS public hosts.
pub(crate) fn configure_safe_client_builder(
    builder: reqwest::ClientBuilder,
) -> reqwest::ClientBuilder {
    if env_proxy_allowed() {
        builder
    } else {
        builder
            .no_proxy()
            .dns_resolver(std::sync::Arc::new(SafePublicDnsResolver))
    }
}

pub fn build_safe_http_client(
    policy: HttpFetchPolicy,
    timeout_secs: u64,
) -> Result<reqwest::Client> {
    Ok(configure_safe_client_builder(reqwest::Client::builder())
        .user_agent("autocrank/0.1 (math research workbench)")
        .connect_timeout(std::time::Duration::from_secs(20))
        .timeout(std::time::Duration::from_secs(timeout_secs))
        .redirect(build_redirect_policy(policy))
        .build()?)
}

fn build_safe_streaming_http_client(
    policy: HttpFetchPolicy,
    read_timeout_secs: u64,
) -> Result<reqwest::Client> {
    Ok(configure_safe_client_builder(reqwest::Client::builder())
        .user_agent("autocrank/0.1 (math research workbench)")
        .connect_timeout(std::time::Duration::from_secs(20))
        .read_timeout(std::time::Duration::from_secs(read_timeout_secs))
        .redirect(build_redirect_policy(policy))
        .build()?)
}

pub(crate) async fn read_bounded_bytes(
    mut resp: reqwest::Response,
    max_bytes: u64,
    label: &str,
) -> Result<Vec<u8>> {
    if let Some(len) = resp.content_length()
        && len > max_bytes
    {
        bail!("{label} exceeds maximum size ({len} > {max_bytes} bytes)");
    }
    let mut out = Vec::new();
    while let Some(chunk) = resp
        .chunk()
        .await
        .with_context(|| format!("read {label} chunk"))?
    {
        if out.len() as u64 + chunk.len() as u64 > max_bytes {
            bail!("{label} exceeds maximum size ({max_bytes} bytes)");
        }
        out.extend_from_slice(&chunk);
    }
    Ok(out)
}

/// Stream a public HTTPS URL into a fresh `NamedTempFile` (`O_EXCL`, `0o600`) inside `tmp_dir`,
/// computing its SHA-256 on the fly with strict byte bounds, per-chunk idle timeout, total
/// wall-clock transfer deadline, and minimum sustained throughput guard against trickle attacks.
pub async fn download_url_to_tempfile_sha256(
    url_str: &str,
    tmp_dir: &Path,
    max_bytes: u64,
    read_timeout_secs: u64,
    label: &str,
) -> Result<(u64, String, tempfile::NamedTempFile)> {
    const MAX_STREAM_DOWNLOAD_SECS: u64 = 30 * 60;
    const THROUGHPUT_GRACE_SECS: u64 = 30;
    const MIN_STREAM_BYTES_PER_SEC: u64 = 4096;

    let safe_display = redact_url_for_display(url_str);
    let parsed =
        url::Url::parse(url_str).with_context(|| format!("invalid URL `{safe_display}`"))?;
    if !is_safe_public_https_url(&parsed) {
        bail!("refusing non-HTTPS, credentialed, or non-public URL `{safe_display}`");
    }
    let client = build_safe_streaming_http_client(HttpFetchPolicy::PublicHttps, read_timeout_secs)?;
    let started = tokio::time::Instant::now();
    let total_deadline = started + std::time::Duration::from_secs(MAX_STREAM_DOWNLOAD_SECS);
    let mut resp = tokio::time::timeout_at(total_deadline, client.get(parsed).send())
        .await
        .map_err(|_| {
            anyhow::anyhow!(
                "{label} download timed out waiting for headers{}",
                proxy_hint_suffix()
            )
        })?
        .with_context(|| format!("GET {label} `{safe_display}`{}", proxy_hint_suffix()))?;
    if !resp.status().is_success() {
        bail!("{label} download failed with HTTP {}", resp.status());
    }
    if let Some(len) = resp.content_length()
        && len > max_bytes
    {
        bail!("{label} exceeds maximum size ({len} > {max_bytes} bytes)");
    }
    std::fs::create_dir_all(tmp_dir)?;
    let mut tmp = tempfile::NamedTempFile::new_in(tmp_dir)?;
    let mut hasher = Sha256::new();
    let mut total: u64 = 0;
    loop {
        let next = tokio::time::timeout_at(total_deadline, resp.chunk())
            .await
            .map_err(|_| {
                anyhow::anyhow!(
                    "{label} download exceeded {MAX_STREAM_DOWNLOAD_SECS}s total transfer deadline"
                )
            })?
            .with_context(|| format!("stream {label} chunk"))?;
        let Some(chunk) = next else {
            break;
        };
        total = total
            .checked_add(chunk.len() as u64)
            .ok_or_else(|| anyhow::anyhow!("{label} size overflow"))?;
        if total > max_bytes {
            bail!("{label} exceeds maximum size ({max_bytes} bytes)");
        }
        let elapsed_secs = started.elapsed().as_secs();
        if elapsed_secs >= THROUGHPUT_GRACE_SECS && total / elapsed_secs < MIN_STREAM_BYTES_PER_SEC
        {
            bail!(
                "{label} transfer throughput too slow ({total} bytes in {elapsed_secs}s; aborting potential trickle stall)"
            );
        }
        hasher.update(&chunk);
        tmp.write_all(&chunk)?;
    }
    tmp.as_file().sync_all()?;
    let sha = hex::encode(hasher.finalize());
    Ok((total, sha, tmp))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn public_https_rejects_loopback_private_and_http() {
        assert!(!is_safe_public_https_url(
            &url::Url::parse("http://example.org/a.spool").unwrap()
        ));
        assert!(!is_safe_public_https_url(
            &url::Url::parse("https://127.0.0.1/a.spool").unwrap()
        ));
        assert!(!is_safe_public_https_url(
            &url::Url::parse("https://localhost/a.spool").unwrap()
        ));
        assert!(!is_safe_public_https_url(
            &url::Url::parse("https://10.0.0.1/a.spool").unwrap()
        ));
        assert!(!is_safe_public_https_url(
            &url::Url::parse("https://user:secret@example.org/a.spool").unwrap()
        ));
        assert!(!is_safe_arxiv_https_url(
            &url::Url::parse("https://tok@arxiv.org/abs/2401.00001").unwrap()
        ));
        let redacted = redact_url_for_display("https://user:pass@example.org/a.spool?token=xyz#h");
        assert!(
            !redacted.contains("user") && !redacted.contains("pass") && !redacted.contains("xyz")
        );
        assert!(redacted.starts_with("https://example.org/a.spool?"));
        assert!(is_safe_public_https_url(
            &url::Url::parse("https://stacks.math.columbia.edu/spools/stacks.spool").unwrap()
        ));
        assert_eq!(crate::fsutil::sha256_bytes(b"").len(), 64);
        assert!(!env_proxy_allowed_from(None, None));
        assert!(!env_proxy_allowed_from(Some("0"), None));
        assert!(env_proxy_allowed_from(Some("1"), None));
        assert!(env_proxy_allowed_from(Some("true"), Some("")));
        assert!(env_proxy_allowed_from(Some("yes"), Some("false")));
        assert!(!env_proxy_allowed_from(Some("1"), Some("1")));
        assert!(proxy_hint_suffix_from(false, true, false).contains("AUTOCRANK_USE_ENV_PROXY=1"));
        assert!(proxy_hint_suffix_from(false, true, true).is_empty());
        assert!(proxy_hint_suffix_from(true, true, false).is_empty());
        assert!(proxy_hint_suffix_from(false, false, false).is_empty());
    }
}
