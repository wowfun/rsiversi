//! URL policy for native child views. The Web address bar consumes the same fixture.
use std::net::IpAddr;
use url::Url;

const MAX_GUEST_URL_BYTES: usize = 16 * 1024;

fn host(url: &Url) -> &str {
    url.host_str().unwrap_or_default().trim_end_matches('.')
}

fn address(name: &str) -> Option<IpAddr> {
    name.trim_matches(['[', ']'])
        .parse::<IpAddr>()
        .ok()
        .map(|ip| ip.to_canonical())
}

fn loopback(name: &str, ip: Option<IpAddr>) -> bool {
    name == "localhost" || name.ends_with(".localhost") || ip.is_some_and(|ip| ip.is_loopback())
}

/// Detect the workbench listener and its aliases, including subresource requests.
pub fn is_host_endpoint(origin: &Url, url: &Url) -> bool {
    if origin.port_or_known_default() != url.port_or_known_default() {
        return false;
    }
    let name = host(url);
    let ip = address(name);
    name == host(origin) || loopback(name, ip) || ip.is_some_and(|ip| ip.is_unspecified())
}

/// Parse an address before initial loading, redirects, history, external opens or popup hints.
pub fn guest_url(origin: &Url, raw: &str) -> Option<Url> {
    if raw.len() > MAX_GUEST_URL_BYTES
        || !raw.is_ascii()
        || raw.bytes().any(|byte| byte.is_ascii_control())
    {
        return None;
    }
    let url = Url::parse(raw).ok()?;
    if !matches!(url.scheme(), "http" | "https")
        || url.as_str().len() > MAX_GUEST_URL_BYTES
        || !url.username().is_empty()
        || url.password().is_some()
    {
        return None;
    }
    let name = host(&url);
    let ip = address(name);
    let local = loopback(name, ip);
    if (local || name == host(origin))
        && origin.port_or_known_default() == url.port_or_known_default()
    {
        return None;
    }
    // Permit only explicit fixture ports, and never the workbench port.
    if local
        && (url.port().is_none()
            || !matches!(url.host_str(), Some("127.0.0.1" | "[::1]" | "localhost")))
    {
        return None;
    }
    if ip.is_some_and(|ip| {
        ip.is_unspecified()
            || match ip {
                IpAddr::V4(ip) => ip.is_link_local(),
                IpAddr::V6(ip) => ip.is_unicast_link_local(),
            }
    }) {
        return None;
    }
    Some(url)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[derive(serde::Deserialize)]
    struct Corpus {
        origin: String,
        allowed: Vec<String>,
        entered: Vec<[String; 2]>,
        blocked: Vec<String>,
    }

    #[test]
    fn guest_redirects_and_popup_requests_share_the_web_origin_policy() {
        let cases: Corpus = serde_json::from_str(include_str!("../guest-addresses.json")).unwrap();
        let origin = Url::parse(&cases.origin).unwrap();
        for raw in cases.allowed {
            assert!(guest_url(&origin, &raw).is_some(), "{raw}");
        }
        for raw in cases.blocked {
            assert!(guest_url(&origin, &raw).is_none(), "{raw}");
        }
        for [input, encoded] in cases.entered {
            assert!(guest_url(&origin, &input).is_none());
            assert_eq!(guest_url(&origin, &encoded).unwrap().as_str(), encoded);
        }
        let mut limit = String::from("https://example.com/");
        limit.push_str(&"a".repeat(16 * 1024 - limit.len()));
        assert!(guest_url(&origin, &limit).is_some());
        limit.push('x');
        assert!(guest_url(&origin, &limit).is_none());
        // An interior space expands to three bytes even when the input fits.
        limit.truncate(limit.len() - 3);
        limit.push_str(" x");
        assert!(guest_url(&origin, &limit).is_none());
        assert!(is_host_endpoint(
            &origin,
            &Url::parse("http://[::ffff:127.0.0.2]:8787/").unwrap()
        ));
    }
}
