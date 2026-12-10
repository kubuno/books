//! Anti-SSRF guard for server-side fetches of user-supplied URLs (cover downloads).
//!
//! The verdict is given on the RESOLVED addresses, never on the hostname alone:
//! a public-looking name that resolves to a private address (DNS rebinding, a
//! wildcard record such as `127.0.0.1.nip.io`) is refused. Callers pin the
//! connection to the validated addresses so a second lookup cannot answer
//! differently.

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};

/// True for addresses a server-side fetch must never reach: loopback,
/// unspecified, multicast, private, CGNAT/VPN (100.64.0.0/10), link-local
/// (cloud metadata 169.254.169.254), benchmarking, reserved and documentation
/// ranges, IPv6 ULA/link-local, and IPv4 embedded in IPv6 (mapped, NAT64, 6to4).
pub fn is_blocked_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => is_blocked_v4(v4),
        IpAddr::V6(v6) => is_blocked_v6(v6),
    }
}

fn is_blocked_v4(v4: Ipv4Addr) -> bool {
    let o = v4.octets();
    v4.is_loopback()
        || v4.is_private()
        || v4.is_link_local()
        || v4.is_unspecified()
        || v4.is_broadcast()
        || v4.is_documentation()
        || v4.is_multicast()
        || o[0] == 0
        // CGNAT / shared address space 100.64.0.0/10 (also Tailscale-style VPNs)
        || (o[0] == 100 && (o[1] & 0xC0) == 0x40)
        // IETF protocol assignments 192.0.0.0/24
        || (o[0] == 192 && o[1] == 0 && o[2] == 0)
        // Benchmarking 198.18.0.0/15
        || (o[0] == 198 && (o[1] & 0xFE) == 18)
        // Reserved 240.0.0.0/4
        || o[0] >= 240
}

fn is_blocked_v6(v6: Ipv6Addr) -> bool {
    if let Some(v4) = v6.to_ipv4_mapped() {
        return is_blocked_v4(v4);
    }
    let seg = v6.segments();
    // IPv4-compatible (::a.b.c.d, deprecated) and NAT64 (64:ff9b::/96): judge the embedded IPv4.
    if seg[..6] == [0, 0, 0, 0, 0, 0] || (seg[0] == 0x64 && seg[1] == 0xff9b && seg[2..6] == [0, 0, 0, 0]) {
        let v4 = Ipv4Addr::new((seg[6] >> 8) as u8, seg[6] as u8, (seg[7] >> 8) as u8, seg[7] as u8);
        return is_blocked_v4(v4);
    }
    // 6to4 (2002::/16) embeds the IPv4 in the next 32 bits.
    if seg[0] == 0x2002 {
        let v4 = Ipv4Addr::new((seg[1] >> 8) as u8, seg[1] as u8, (seg[2] >> 8) as u8, seg[2] as u8);
        return is_blocked_v4(v4);
    }
    v6.is_loopback()
        || v6.is_unspecified()
        || v6.is_multicast()
        // Unique local fc00::/7
        || (seg[0] & 0xfe00) == 0xfc00
        // Link-local fe80::/10
        || (seg[0] & 0xffc0) == 0xfe80
        // Documentation 2001:db8::/32
        || (seg[0] == 0x2001 && seg[1] == 0x0db8)
}

/// Resolves `host` and returns its socket addresses, all validated. Fails when
/// the host is empty, a path, unresolvable, or when ANY resolved address is
/// internal (a name answering with one public and one private address is a
/// classic bypass).
pub async fn resolve_public(host: &str, port: u16) -> Result<Vec<SocketAddr>, String> {
    let host = host
        .trim()
        .strip_prefix('[')
        .and_then(|r| r.strip_suffix(']'))
        .unwrap_or_else(|| host.trim());
    if host.is_empty() || host.contains('/') {
        return Err("invalid host".into());
    }
    if let Ok(ip) = host.parse::<IpAddr>() {
        if is_blocked_ip(ip) {
            return Err(format!("internal address refused: {ip}"));
        }
        return Ok(vec![SocketAddr::new(ip, port)]);
    }
    let addrs: Vec<SocketAddr> = tokio::net::lookup_host((host, port))
        .await
        .map_err(|_| format!("cannot resolve host: {host}"))?
        .collect();
    if addrs.is_empty() {
        return Err(format!("no address for host: {host}"));
    }
    if addrs.iter().any(|a| is_blocked_ip(a.ip())) {
        return Err(format!("host {host} resolves to an internal address"));
    }
    Ok(addrs)
}

/// Validates an http(s) URL and resolves its host. Returns the parsed URL and
/// the validated addresses to pin the connection to.
pub async fn check_url(url: &str) -> Result<(reqwest::Url, Vec<SocketAddr>), String> {
    let parsed = reqwest::Url::parse(url).map_err(|_| "invalid URL".to_string())?;
    if !matches!(parsed.scheme(), "http" | "https") {
        return Err("only http and https URLs are allowed".into());
    }
    if !parsed.username().is_empty() || parsed.password().is_some() {
        return Err("credentials in the URL are not allowed".into());
    }
    let host = parsed.host_str().ok_or("missing host")?.to_string();
    let port = parsed.port_or_known_default().unwrap_or(80);
    let addrs = resolve_public(&host, port).await?;
    Ok((parsed, addrs))
}

/// Maximum number of redirects `guarded_get` follows.
const MAX_REDIRECTS: usize = 5;

/// Sends a GET to a user-supplied URL, safely. Every hop (the URL itself and
/// each redirect target) is resolved and validated, and the connection is
/// pinned to the validated addresses, so neither DNS rebinding nor a redirect
/// to an internal service can reach the private network. Redirects are
/// followed here, by hand, because the HTTP client would follow them without
/// asking the guard. Returns the final response and its URL.
pub async fn guarded_get(
    url: &str,
    headers: &[(reqwest::header::HeaderName, &str)],
    timeout: Option<std::time::Duration>,
) -> Result<reqwest::Response, String> {
    let (mut current, mut addrs) = check_url(url).await?;
    for _ in 0..=MAX_REDIRECTS {
        let host = current.host_str().ok_or("missing host")?.to_string();
        let mut builder = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .resolve_to_addrs(&host, &addrs);
        if let Some(t) = timeout {
            builder = builder.timeout(t);
        }
        let client = builder.build().map_err(|e| e.to_string())?;
        let mut req = client.get(current.clone());
        for (k, v) in headers {
            req = req.header(k.clone(), *v);
        }
        let resp = req.send().await.map_err(|e| e.to_string())?;
        if !resp.status().is_redirection() {
            return Ok(resp);
        }
        let location = resp
            .headers()
            .get(reqwest::header::LOCATION)
            .and_then(|v| v.to_str().ok())
            .ok_or("redirect without a Location header")?;
        let next = current.join(location).map_err(|_| "invalid redirect target".to_string())?;
        let (next, next_addrs) = check_url(next.as_str()).await?;
        current = next;
        addrs = next_addrs;
    }
    Err("too many redirects".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn blocked(s: &str) -> bool {
        is_blocked_ip(s.parse().unwrap())
    }

    #[test]
    fn blocks_internal_ranges() {
        for ip in [
            "127.0.0.1", "10.1.2.3", "172.16.0.1", "192.168.1.1", "169.254.169.254", "0.0.0.0",
            "100.64.0.1", "100.127.255.1", "198.18.0.1", "240.0.0.1", "255.255.255.255",
            "::1", "::", "fe80::1", "fd00::1", "::ffff:127.0.0.1", "::ffff:10.0.0.1",
            "64:ff9b::7f00:1", "2002:7f00:1::1", "::7f00:1", "ff02::1", "2001:db8::1",
        ] {
            assert!(blocked(ip), "{ip} must be blocked");
        }
    }

    #[test]
    fn allows_public_addresses() {
        for ip in ["8.8.8.8", "1.1.1.1", "93.184.216.34", "100.63.0.1", "100.128.0.1", "2606:4700:4700::1111"] {
            assert!(!blocked(ip), "{ip} must be allowed");
        }
    }

    #[tokio::test]
    async fn rejects_literals_and_localhost() {
        assert!(resolve_public("127.0.0.1", 80).await.is_err());
        assert!(resolve_public("[::1]", 80).await.is_err());
        assert!(resolve_public("localhost", 80).await.is_err());
        assert!(resolve_public("", 80).await.is_err());
        assert!(resolve_public("8.8.8.8", 80).await.is_ok());
    }

    #[tokio::test]
    async fn check_url_rules() {
        assert!(check_url("ftp://example.com/x").await.is_err());
        assert!(check_url("http://127.0.0.1:8080/x").await.is_err());
        assert!(check_url("http://user:pw@8.8.8.8/").await.is_err());
        assert!(check_url("not a url").await.is_err());
        assert!(check_url("https://8.8.8.8/hook").await.is_ok());
    }
}
