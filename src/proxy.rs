const HIDDEN: &str = "<redacted>";

pub(crate) fn is_endpoint_variable(key: &str) -> bool {
    ["HTTP_PROXY", "HTTPS_PROXY", "ALL_PROXY"]
        .iter()
        .any(|name| key.eq_ignore_ascii_case(name))
}

/// For display only. Keep a recognizable endpoint, not optional userinfo or
/// URL suffixes. A malformed or ambiguous value is not safe to display.
pub(crate) fn display_endpoint(value: &str) -> String {
    let Some((scheme, tail)) = value.split_once("://") else {
        return HIDDEN.into();
    };
    if !matches!(
        scheme,
        "http" | "https" | "socks4" | "socks4a" | "socks5" | "socks5h"
    ) || tail
        .chars()
        .any(|ch| ch.is_whitespace() || ch.is_control() || ch == '\\')
    {
        return HIDDEN.into();
    }
    let end = tail.find(['/', '?', '#']).unwrap_or(tail.len());
    let (authority, suffix) = tail.split_at(end);
    let (credentials, host) = match authority.rsplit_once('@') {
        Some((_, host)) => (true, host),
        None if suffix.contains('@') => return HIDDEN.into(),
        None => (false, authority),
    };
    if host.is_empty() {
        return HIDDEN.into();
    }
    let marker = if credentials { "<redacted>@" } else { "" };
    format!("{scheme}://{marker}{host}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_proxy_endpoints_are_visible() {
        for (input, expected) in [
            ("http://127.0.0.1:3128", "http://127.0.0.1:3128"),
            ("http://[::1]:3128", "http://[::1]:3128"),
            (
                "https://name:p%40ss@[::1]:3128/?key=ignore#private",
                "https://<redacted>@[::1]:3128",
            ),
            (
                "socks5://name@proxy.test:1080",
                "socks5://<redacted>@proxy.test:1080",
            ),
            ("https://proxy.test?token=hidden", "https://proxy.test"),
            ("https://unescaped-password/part@proxy.test", HIDDEN),
            ("username:password@proxy.test", HIDDEN),
            ("https://user:some\\secret@proxy.test", HIDDEN),
        ] {
            assert_eq!(display_endpoint(input), expected);
        }
        assert!(is_endpoint_variable("http_proxy"));
        assert!(is_endpoint_variable("All_Proxy"));
        assert!(!is_endpoint_variable("NO_PROXY"));
    }
}
