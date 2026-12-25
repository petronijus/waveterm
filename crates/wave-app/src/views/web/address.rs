//! What to load for what was typed into the address bar.

use std::net::Ipv4Addr;

use percent_encoding::{AsciiSet, NON_ALPHANUMERIC, utf8_percent_encode};

const DEFAULT_SEARCH: &str = "https://www.google.com/search?q={query}";

/// As JavaScript's `encodeURIComponent`.
const COMPONENT: &AsciiSet = &NON_ALPHANUMERIC
    .remove(b'-')
    .remove(b'_')
    .remove(b'.')
    .remove(b'!')
    .remove(b'~')
    .remove(b'*')
    .remove(b'\'')
    .remove(b'(')
    .remove(b')');

/// An address as it is, a host with a scheme, anything else as a search.
/// `search` is `web:defaultsearch` of the settings.
pub fn to_url(typed: &str, search: &str) -> String {
    let typed = typed.trim();
    if ["http:", "https:", "file:", "about:"].iter().any(|scheme| typed.starts_with(scheme)) {
        return typed.to_owned();
    }
    let host = typed.split(['/', '?', '#']).next().unwrap_or_default();
    let (name, port) = host.split_once(':').map_or((host, None), |(name, port)| (name, Some(port)));
    let has_port = port.is_none_or(|port| port.parse::<u16>().is_ok());
    if has_port && (name == "localhost" || name.parse::<Ipv4Addr>().is_ok()) {
        return format!("http://{typed}");
    }
    if has_port && is_domain(name) {
        return format!("https://{typed}");
    }
    let search = if search.is_empty() { DEFAULT_SEARCH } else { search };
    search.replacen("{query}", &utf8_percent_encode(typed, COMPONENT).to_string(), 1)
}

fn is_domain(name: &str) -> bool {
    let is_name = |c: char| c.is_ascii_alphanumeric() || c == '.' || c == '-';
    name.rsplit_once('.').is_some_and(|(rest, top)| {
        !rest.is_empty() && rest.chars().all(is_name) && top.len() >= 2 && top.chars().all(|c| c.is_ascii_alphabetic())
    })
}

#[cfg(test)]
mod tests {
    use super::to_url;

    #[test]
    fn typed_addresses_become_urls() {
        for (typed, url) in [
            ("https://example.com/a?b", "https://example.com/a?b"),
            (" example.com/path ", "https://example.com/path"),
            ("Example.COM", "https://Example.COM"),
            ("example.com:8443/x", "https://example.com:8443/x"),
            ("localhost:8080/x", "http://localhost:8080/x"),
            ("127.0.0.1:3000", "http://127.0.0.1:3000"),
            ("file:///etc/hosts", "file:///etc/hosts"),
            ("about:blank", "about:blank"),
        ] {
            assert_eq!(to_url(typed, "https://find.me/{query}"), url, "{typed}");
        }
    }

    #[test]
    fn the_rest_is_searched_for() {
        for (typed, query) in [
            ("rust gpui", "rust%20gpui"),
            ("žluť", "%C5%BElu%C5%A5"),
            ("a+b&c=(d)", "a%2Bb%26c%3D(d)"),
            ("what is example.com", "what%20is%20example.com"),
            ("1.5", "1.5"),
            ("note:this", "note%3Athis"),
        ] {
            assert_eq!(to_url(typed, "https://find.me/?q={query}&x"), format!("https://find.me/?q={query}&x"));
            assert_eq!(to_url(typed, ""), format!("https://www.google.com/search?q={query}"));
        }
    }
}
