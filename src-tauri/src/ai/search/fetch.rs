//! Fetch a single web page and convert it to readable Markdown.
//!
//! Uses `html-to-markdown-rs` with aggressive preprocessing to strip
//! navigation, forms, and other boilerplate before conversion.
//!
//! The URL comes from the model, so every request is treated as attacker-chosen
//! and checked before it is made: only `http(s)`, only public IP addresses, and
//! every redirect hop re-validated. Without that, a page the model was merely
//! asked to summarize can reach `http://127.0.0.1:11434`, a router admin panel,
//! or a cloud instance-metadata endpoint and hand the response back as page
//! text.

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::time::Duration;

use html_to_markdown_rs::{convert, ConversionOptions, PreprocessingOptions, PreprocessingPreset};
use reqwest::Url;

use crate::ai::search::USER_AGENT;
use crate::error::{AppError, AppResult};

/// Hard cap on extracted text so a huge page can't blow up a tool result.
const MAX_TEXT_CHARS: usize = 24_000;
/// Hard cap on bytes read off the wire. `Response::text()` is unbounded, so a
/// hostile or merely enormous URL could otherwise exhaust memory long before
/// the text cap above ever applies.
const MAX_BODY_BYTES: usize = 8 * 1024 * 1024;
/// Redirects are followed manually so each hop can be re-validated; this is the
/// budget for that walk.
const MAX_REDIRECTS: usize = 5;
const CONNECT_TIMEOUT_SECS: u64 = 10;
const REQUEST_TIMEOUT_SECS: u64 = 30;

pub struct FetchedPage {
    pub url: String,
    pub title: String,
    pub text: String,
    /// True when the text was truncated to [`MAX_TEXT_CHARS`].
    pub truncated: bool,
}

pub async fn fetch_page(url: &str) -> AppResult<FetchedPage> {
    let mut target = parse_fetchable_url(url)?;
    let mut hops = 0usize;

    let via_proxy = crate::ai::http_proxy::is_enabled();

    let (final_url, body) = loop {
        // Direct fetches pin the approved public IP so a later DNS answer
        // cannot bounce us onto a private address. Proxied fetches cannot
        // pin (the TCP peer is the proxy), so we only vet the URL host and
        // let the proxy resolve DNS.
        let client = if via_proxy {
            refuse_non_public_target(&target)?;
            build_proxied_fetch_client()?
        } else {
            let addr = resolve_public_addr(&target).await?;
            build_pinned_client(&target, addr)?
        };

        let resp = client
            .get(target.clone())
            .header("Accept-Language", "en-US,en;q=0.9")
            .send()
            .await?;
        let status = resp.status();

        if status.is_redirection() {
            hops += 1;
            if hops > MAX_REDIRECTS {
                return Err(AppError::Http(format!(
                    "fetch gave up after {MAX_REDIRECTS} redirects"
                )));
            }
            let location = resp
                .headers()
                .get(reqwest::header::LOCATION)
                .and_then(|v| v.to_str().ok())
                .ok_or_else(|| {
                    AppError::Http(format!(
                        "fetch got HTTP {} with no Location",
                        status.as_u16()
                    ))
                })?;
            // Relative redirects are legal, hence `join` rather than a re-parse.
            let next = target.join(location).map_err(|e| {
                AppError::Invalid(format!("fetch: invalid redirect target `{location}`: {e}"))
            })?;
            target = check_url_scheme(next)?;
            continue;
        }

        if !status.is_success() {
            return Err(AppError::Http(format!(
                "fetch returned HTTP {}",
                status.as_u16()
            )));
        }
        ensure_textual(&resp)?;
        break (target.to_string(), read_capped(resp).await?);
    };

    let (title, mut text) = extract(&body)?;
    let truncated = text.chars().count() > MAX_TEXT_CHARS;
    if truncated {
        text = text.chars().take(MAX_TEXT_CHARS).collect();
    }
    Ok(FetchedPage {
        url: final_url,
        title,
        text,
        truncated,
    })
}

/// Parse a model-supplied URL, rejecting everything that is not a plain
/// http(s) request for a named host.
fn parse_fetchable_url(raw: &str) -> AppResult<Url> {
    let parsed = Url::parse(raw.trim())
        .map_err(|e| AppError::Invalid(format!("url must be an absolute http(s) URL: {e}")))?;
    check_url_scheme(parsed)
}

fn check_url_scheme(url: Url) -> AppResult<Url> {
    match url.scheme() {
        "http" | "https" => {}
        // `file:` would read local disk, and `gopher:`/`ftp:` are classic
        // request-smuggling vectors.
        other => {
            return Err(AppError::Invalid(format!(
                "url must be http or https, got `{other}`"
            )));
        }
    }
    // Embedded credentials are only ever used to disguise the real host
    // (`https://trusted.com@attacker.test`).
    if !url.username().is_empty() || url.password().is_some() {
        return Err(AppError::Invalid(
            "url must not contain embedded credentials".into(),
        ));
    }
    if url.host_str().is_none() {
        return Err(AppError::Invalid("url must have a host".into()));
    }
    Ok(url)
}

/// Resolve `url`'s host and return the one address that may be contacted.
///
/// Every resolved address must be public: a host that answers with a mix of
/// public and private addresses is rejected outright rather than filtered, so
/// nothing depends on which entry the connector would have picked.
async fn resolve_public_addr(url: &Url) -> AppResult<SocketAddr> {
    refuse_non_public_target(url)?;
    let host = url
        .host_str()
        .ok_or_else(|| AppError::Invalid("url must have a host".into()))?;
    let port = url
        .port_or_known_default()
        .ok_or_else(|| AppError::Invalid("url has no usable port".into()))?;

    let addrs: Vec<SocketAddr> = tokio::net::lookup_host((host, port))
        .await
        .map_err(|e| AppError::Http(format!("fetch: cannot resolve `{host}`: {e}")))?
        .collect();

    let first = *addrs
        .first()
        .ok_or_else(|| AppError::Http(format!("fetch: `{host}` resolved to no address")))?;
    let allow_fake_ip = host_may_use_tun_fake_ip(host);
    for addr in &addrs {
        if !resolved_ip_allowed(addr.ip(), allow_fake_ip) {
            return Err(AppError::Invalid(format!(
                "fetch: `{host}` resolves to the non-public address {} — refusing to fetch \
                 internal network resources",
                addr.ip()
            )));
        }
    }
    Ok(first)
}

/// True when `host` is a multi-label public-looking domain name (not an IP
/// literal, localhost, or internal suffix) that a local TUN proxy (Clash /
/// Mihomo / sing-box) may map to its `198.18.0.0/15` Fake-IP pool.
fn host_may_use_tun_fake_ip(host: &str) -> bool {
    let bare = host
        .strip_prefix('[')
        .and_then(|s| s.strip_suffix(']'))
        .unwrap_or(host);
    if bare.parse::<IpAddr>().is_ok() {
        return false;
    }
    let lower = bare.trim_end_matches('.').to_ascii_lowercase();
    if !lower.contains('.')
        || lower == "localhost"
        || lower.ends_with(".localhost")
        || lower.ends_with(".local")
        || lower.ends_with(".internal")
        || lower.ends_with(".lan")
        || lower.ends_with(".home.arpa")
        || is_blocked_metadata_host(&lower)
    {
        return false;
    }
    true
}

/// RFC 2544 benchmarking range (`198.18.0.0/15`), universally used as the
/// Fake-IP pool by local TUN proxy drivers.
fn is_tun_fake_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => matches!(v4.octets(), [198, 18 | 19, _, _]),
        IpAddr::V6(v6) => v6
            .to_ipv4_mapped()
            .is_some_and(|v4| matches!(v4.octets(), [198, 18 | 19, _, _])),
    }
}

fn resolved_ip_allowed(ip: IpAddr, allow_fake_ip: bool) -> bool {
    ip_is_public(ip) || (allow_fake_ip && is_tun_fake_ip(ip))
}

/// Reject destinations that must never be fetched, even through a proxy:
/// IP literals that are not public, localhost, and cloud metadata hostnames.
/// Named public hosts are left to the proxy to resolve.
fn refuse_non_public_target(url: &Url) -> AppResult<()> {
    let host = url
        .host_str()
        .ok_or_else(|| AppError::Invalid("url must have a host".into()))?;
    let host_for_ip = host
        .strip_prefix('[')
        .and_then(|s| s.strip_suffix(']'))
        .unwrap_or(host);
    if let Ok(ip) = host_for_ip.parse::<IpAddr>() {
        if ip_is_public(ip) {
            return Ok(());
        }
        return Err(non_public_target_error(host.to_string()));
    }
    let host = host.to_ascii_lowercase();
    if host == "localhost" || host.ends_with(".localhost") || is_blocked_metadata_host(&host) {
        return Err(non_public_target_error(host));
    }
    Ok(())
}

fn is_blocked_metadata_host(host: &str) -> bool {
    matches!(
        host,
        "metadata.google.internal" | "metadata.goog" | "metadata.google.internal."
    )
}

fn non_public_target_error(host: String) -> AppError {
    AppError::Invalid(format!(
        "fetch: `{host}` is a non-public address — refusing to fetch internal network resources"
    ))
}

/// A client that talks only to `addr`, with redirects disabled so the caller
/// can vet each hop.
fn build_pinned_client(url: &Url, addr: SocketAddr) -> AppResult<reqwest::Client> {
    let host = url.host_str().unwrap_or_default();
    reqwest::Client::builder()
        .user_agent(USER_AGENT)
        .connect_timeout(Duration::from_secs(CONNECT_TIMEOUT_SECS))
        .timeout(Duration::from_secs(REQUEST_TIMEOUT_SECS))
        .redirect(reqwest::redirect::Policy::none())
        .resolve(host, addr)
        .build()
        .map_err(|e| AppError::Http(format!("fetch: cannot build client: {e}")))
}

fn build_proxied_fetch_client() -> AppResult<reqwest::Client> {
    crate::ai::http_proxy::build_client(
        reqwest::Client::builder()
            .user_agent(USER_AGENT)
            .connect_timeout(Duration::from_secs(CONNECT_TIMEOUT_SECS))
            .timeout(Duration::from_secs(REQUEST_TIMEOUT_SECS))
            .redirect(reqwest::redirect::Policy::none()),
    )
    .map_err(|e| AppError::Http(format!("fetch: cannot build client: {e}")))
}

/// Refuse content that is not text before spending bandwidth on it.
fn ensure_textual(resp: &reqwest::Response) -> AppResult<()> {
    check_content_type(
        resp.headers()
            .get(reqwest::header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok()),
    )
}

fn check_content_type(declared: Option<&str>) -> AppResult<()> {
    let Some(ctype) = declared else {
        // No declaration: let the HTML extractor decide.
        return Ok(());
    };
    let mime = ctype
        .split(';')
        .next()
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    let textual = mime.starts_with("text/")
        || mime.ends_with("+xml")
        || mime.ends_with("+json")
        || matches!(
            mime.as_str(),
            "application/json" | "application/xml" | "application/xhtml+xml" | ""
        );
    if textual {
        return Ok(());
    }
    Err(AppError::Invalid(format!(
        "fetch: `{mime}` is not a readable page — WebFetch only returns text content"
    )))
}

/// Read the body, stopping at [`MAX_BODY_BYTES`].
async fn read_capped(mut resp: reqwest::Response) -> AppResult<String> {
    let mut buf: Vec<u8> = Vec::with_capacity(64 * 1024);
    while let Some(chunk) = resp.chunk().await? {
        if buf.len() >= MAX_BODY_BYTES {
            break;
        }
        let take = chunk.len().min(MAX_BODY_BYTES - buf.len());
        buf.extend_from_slice(&chunk[..take]);
    }
    Ok(String::from_utf8_lossy(&buf).into_owned())
}

/// Whether `ip` is a routable public address.
///
/// Written out rather than using the standard library's `is_global`, which is
/// still unstable. Anything not positively known to be public is refused: the
/// cost of wrongly refusing a page is a failed tool call, while the cost of
/// wrongly allowing one is a request to the user's own network.
fn ip_is_public(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => ipv4_is_public(v4),
        IpAddr::V6(v6) => ipv6_is_public(v6),
    }
}

fn ipv4_is_public(ip: Ipv4Addr) -> bool {
    let [a, b, c, _] = ip.octets();
    if ip.is_private()          // 10/8, 172.16/12, 192.168/16
        || ip.is_loopback()     // 127/8
        || ip.is_link_local()   // 169.254/16 — cloud metadata lives here
        || ip.is_broadcast()
        || ip.is_documentation()
        || ip.is_unspecified()
        || ip.is_multicast()
    {
        return false;
    }
    match (a, b) {
        (0, _) => false,             // 0.0.0.0/8 "this network"
        (100, 64..=127) => false,    // carrier-grade NAT
        (192, 0) if c == 0 => false, // IETF protocol assignments
        (198, 18 | 19) => false,     // benchmarking
        (240..=255, _) => false,     // reserved / limited broadcast
        _ => true,
    }
}

fn ipv6_is_public(ip: Ipv6Addr) -> bool {
    if ip.is_loopback() || ip.is_unspecified() || ip.is_multicast() {
        return false;
    }
    // An address carrying a v4 destination is only as public as that v4 is:
    // `::ffff:127.0.0.1` and the NAT64 prefix both reach IPv4 loopback.
    if let Some(v4) = ip.to_ipv4_mapped() {
        return ipv4_is_public(v4);
    }
    let seg = ip.segments();
    if seg[0] == 0x0064 && seg[1] == 0xff9b {
        let v4 = Ipv4Addr::new(
            (seg[6] >> 8) as u8,
            (seg[6] & 0xff) as u8,
            (seg[7] >> 8) as u8,
            (seg[7] & 0xff) as u8,
        );
        return ipv4_is_public(v4);
    }
    if seg[0] & 0xfe00 == 0xfc00 {
        return false; // fc00::/7 unique local
    }
    if seg[0] & 0xffc0 == 0xfe80 {
        return false; // fe80::/10 link local
    }
    if seg[0] == 0x2001 && seg[1] == 0x0db8 {
        return false; // documentation
    }
    true
}

fn extract(html: &str) -> AppResult<(String, String)> {
    let mut options = ConversionOptions::default();
    options.preprocessing = PreprocessingOptions {
        enabled: true,
        preset: PreprocessingPreset::Aggressive,
        remove_navigation: true,
        remove_forms: true,
    };
    options.skip_images = true;
    options.extract_metadata = true;

    let result = convert(html, options)
        .map_err(|e| AppError::Other(format!("html to markdown conversion failed: {e}")))?;

    let title = result.metadata.document.title.unwrap_or_default();
    let text = result.content.unwrap_or_default();
    Ok((title, text))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_http_urls_for_named_hosts_are_accepted() {
        assert!(parse_fetchable_url("https://example.com/a").is_ok());
        assert!(parse_fetchable_url("  http://example.com  ").is_ok());

        for raw in [
            "file:///C:/Windows/win.ini",
            "ftp://example.com/x",
            "gopher://example.com:70/x",
            "data:text/html,<b>x</b>",
            "javascript:alert(1)",
            "example.com",
        ] {
            assert!(parse_fetchable_url(raw).is_err(), "`{raw}` must be refused");
        }
    }

    /// `https://docs.rs@127.0.0.1/` looks like docs.rs but is not.
    #[test]
    fn credentials_that_disguise_the_real_host_are_refused() {
        assert!(parse_fetchable_url("https://docs.rs@127.0.0.1/").is_err());
        assert!(parse_fetchable_url("https://user:pw@example.com/").is_err());
    }

    #[test]
    fn loopback_and_private_ranges_are_not_public() {
        for raw in [
            "127.0.0.1", // loopback — local model servers, dev APIs
            "0.0.0.0",
            "10.1.2.3", // private
            "172.16.5.4",
            "192.168.1.1",     // home routers
            "169.254.169.254", // cloud instance metadata
            "100.64.0.1",      // carrier-grade NAT
            "198.18.0.1",
            "192.0.0.1",
            "224.0.0.1", // multicast
            "255.255.255.255",
        ] {
            let ip: IpAddr = raw.parse().unwrap();
            assert!(!ip_is_public(ip), "{raw} must not be fetchable");
        }

        for raw in ["1.1.1.1", "93.184.216.34", "8.8.8.8"] {
            let ip: IpAddr = raw.parse().unwrap();
            assert!(ip_is_public(ip), "{raw} is a public address");
        }
    }

    #[test]
    fn ipv6_local_and_v4_mapped_forms_are_not_public() {
        for raw in [
            "::1",
            "::",
            "fe80::1",
            "fd00::1",
            "::ffff:127.0.0.1", // v4 loopback wearing a v6 costume
            "::ffff:10.0.0.1",
            "64:ff9b::7f00:1", // NAT64 to 127.0.0.1
            "2001:db8::1",
        ] {
            let ip: IpAddr = raw.parse().unwrap();
            assert!(!ip_is_public(ip), "{raw} must not be fetchable");
        }

        let public: IpAddr = "2606:4700:4700::1111".parse().unwrap();
        assert!(ip_is_public(public));
    }

    #[tokio::test]
    async fn a_url_pointing_at_localhost_is_refused_before_any_request() {
        for raw in [
            "http://127.0.0.1:11434/api/tags",
            "http://localhost:8080/",
            "http://[::1]/",
        ] {
            let url = parse_fetchable_url(raw).expect("scheme is fine");
            let err = resolve_public_addr(&url)
                .await
                .expect_err("must not be contacted");
            assert!(
                err.to_string().contains("non-public"),
                "unexpected error for {raw}: {err}"
            );
        }
    }

    #[test]
    fn binary_content_types_are_refused() {
        for mime in [
            "application/octet-stream",
            "image/png",
            "video/mp4",
            "application/zip",
        ] {
            assert!(
                check_content_type(Some(mime)).is_err(),
                "`{mime}` is not a readable page"
            );
        }
        for mime in [
            "text/html; charset=utf-8",
            "TEXT/PLAIN",
            "application/xhtml+xml",
            "application/json",
        ] {
            assert!(check_content_type(Some(mime)).is_ok(), "`{mime}` is text");
        }
        assert!(
            check_content_type(None).is_ok(),
            "an undeclared type is left to the extractor"
        );
    }

    #[test]
    fn proxied_fetch_still_refuses_private_and_metadata_hosts() {
        for raw in [
            "http://127.0.0.1:11434/api/tags",
            "http://localhost:8080/",
            "http://foo.localhost/",
            "http://[::1]/",
            "http://192.168.1.1/",
            "http://169.254.169.254/latest/meta-data/",
            "http://metadata.google.internal/",
            "http://metadata.goog/",
        ] {
            let url = parse_fetchable_url(raw).expect("scheme is fine");
            let err = refuse_non_public_target(&url).expect_err("must not be contacted");
            assert!(
                err.to_string().contains("non-public"),
                "unexpected error for {raw}: {err}"
            );
        }

        assert!(
            refuse_non_public_target(&parse_fetchable_url("https://example.com/a").unwrap())
                .is_ok()
        );
        assert!(
            refuse_non_public_target(&parse_fetchable_url("https://1.1.1.1/").unwrap()).is_ok()
        );
    }

    #[test]
    fn tun_fake_ip_is_allowed_only_for_public_domain_names() {
        let fake_v4: IpAddr = "198.18.0.104".parse().unwrap();
        let fake_v4_upper: IpAddr = "198.19.255.1".parse().unwrap();
        let fake_v6_mapped: IpAddr = "::ffff:198.18.0.104".parse().unwrap();
        let loopback: IpAddr = "127.0.0.1".parse().unwrap();
        let private: IpAddr = "192.168.1.1".parse().unwrap();

        assert!(host_may_use_tun_fake_ip("www.rockstargames.com"));
        assert!(resolved_ip_allowed(
            fake_v4,
            host_may_use_tun_fake_ip("www.rockstargames.com")
        ));
        assert!(resolved_ip_allowed(
            fake_v4_upper,
            host_may_use_tun_fake_ip("www.rockstargames.com")
        ));
        assert!(resolved_ip_allowed(
            fake_v6_mapped,
            host_may_use_tun_fake_ip("www.rockstargames.com")
        ));
        assert!(!resolved_ip_allowed(
            loopback,
            host_may_use_tun_fake_ip("www.rockstargames.com")
        ));
        assert!(!resolved_ip_allowed(
            private,
            host_may_use_tun_fake_ip("www.rockstargames.com")
        ));

        for blocked in [
            "198.18.0.104",
            "localhost",
            "foo.localhost",
            "router.local",
            "service.internal",
            "nas.lan",
            "printer.home.arpa",
            "metadata.google.internal",
            "intranet",
        ] {
            assert!(
                !host_may_use_tun_fake_ip(blocked),
                "{blocked} must not use TUN Fake-IP exemption"
            );
            assert!(!resolved_ip_allowed(
                fake_v4,
                host_may_use_tun_fake_ip(blocked)
            ));
        }

        // Literal 198.18.x.x URLs are still rejected outright.
        let literal = parse_fetchable_url("http://198.18.0.104/").unwrap();
        assert!(refuse_non_public_target(&literal).is_err());
    }
}
