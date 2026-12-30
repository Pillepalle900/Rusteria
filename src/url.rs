/// Address bar input: open it as an address or search for it.
pub fn to_url(input: &str, search: &str) -> String {
    let s = input.trim();
    let b = s.as_bytes();
    if s.contains("://") || s.starts_with("about:") || s.starts_with("edge:") { return s.into() }
    if b.len() > 2 && b[0].is_ascii_alphabetic() && b[1] == b':' && (b[2] == b'\\' || b[2] == b'/') {
        return format!("file:///{}", s.replace('\\', "/").replace('%', "%25").replace('#', "%23"));
    }
    let host = s.split(['/', '?', '#', ':']).next().unwrap_or("");
    if !s.contains(char::is_whitespace) {
        if host == "localhost" || host.parse::<std::net::Ipv4Addr>().is_ok() { return format!("http://{s}") }
        let tld = host.rsplit('.').next().unwrap_or("");
        if host.contains('.') && tld.chars().count() >= 2 && !tld.contains(|c: char| c.is_ascii_digit()) {
            return format!("https://{s}");
        }
    }
    let q: String = s.bytes().map(|b| match b {
        b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9' | b'-' | b'_' | b'.' => (b as char).to_string(),
        _ => format!("%{b:02X}"),
    }).collect();
    search.replace("%s", &q)
}

/// Host of an unencrypted address on the internet. Local devices are exempt, they rarely have certificates.
pub fn insecure_host(url: &str) -> Option<String> {
    let rest = url.get(..7).filter(|s| s.eq_ignore_ascii_case("http://")).map(|_| &url[7..])?;
    let authority = rest.split(['/', '?', '#', '\\']).next()?;
    let host = authority.rsplit('@').next()?.to_ascii_lowercase();
    if host.starts_with('[') {
        let ip: std::net::Ipv6Addr = host[1..].split(']').next()?.parse().ok()?;
        return (!ip.is_loopback() && !ip.is_unique_local() && !ip.is_unicast_link_local()).then_some(host);
    }
    let host = host.split(':').next()?.trim_end_matches('.').to_string();
    let local = match host.parse::<std::net::Ipv4Addr>() {
        Ok(ip) => ip.is_loopback() || ip.is_private() || ip.is_link_local(),
        Err(_) => host == "localhost" || host.ends_with(".localhost") || host.ends_with(".local") || !host.contains('.'),
    };
    (!local).then_some(host)
}

/// file: address on another computer. Opening one would send it the Windows login hash.
pub fn is_network_file(url: &str) -> bool {
    url.get(..7).is_some_and(|s| s.eq_ignore_ascii_case("file://")) && (!url[7..].starts_with('/') || url[7..].starts_with("//"))
}

#[test]
fn insecure_and_network() {
    for (u, h) in [("http://a.de/x", Some("a.de")), ("HTTP://user@b.de:80/", Some("b.de")), ("http://localhost.evil.com/", Some("localhost.evil.com")),
        ("http://127.0.0.1@c.de/", Some("c.de")), ("http://8.8.8.8/", Some("8.8.8.8")), ("https://a.de/", None), ("http://localhost:3000/", None),
        ("http://192.168.1.1/", None), ("http://[::1]/", None), ("http://nas/", None)] { assert_eq!(insecure_host(u).as_deref(), h, "{u}") }
    assert!(is_network_file("file://server/x") && is_network_file("file:////server/x") && !is_network_file("file:///C:/x"));
}

#[test]
fn inputs() {
    for (i, o) in [
        ("example.com", "https://example.com"),
        (" https://a.de/x ", "https://a.de/x"),
        ("localhost:3000/a", "http://localhost:3000/a"),
        ("192.168.0.1", "http://192.168.0.1"),
        ("C:\\a b#.html", "file:///C:/a b%23.html"),
        ("rust lang", "https://duckduckgo.com/?q=rust%20lang"),
        ("3.14", "https://duckduckgo.com/?q=3.14"),
        ("how to?", "https://duckduckgo.com/?q=how%20to%3F"),
        ("ä", "https://duckduckgo.com/?q=%C3%A4"),
    ] { assert_eq!(to_url(i, "https://duckduckgo.com/?q=%s"), o) }
}
