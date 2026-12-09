//! Browser addresses as the reference judges them (SPEC-011 R4b, FR-2): `normalizeCdpEndpoint` and
//! `normalizeBrowserUrl` of `src/tools/browser.ts`. URLs are parsed by the WHATWG rules, as Node parses them.
use crate::files::Files;
use mcp_terminal_core::text;
use url::Url;

const LOOPBACK: [&str; 4] = ["127.0.0.1", "localhost", "[::1]", "::1"];

/// `/^[a-z]+:\/\//i`
fn slashed_scheme(s: &str) -> bool {
    let letters = s.bytes().take_while(u8::is_ascii_alphabetic).count();
    letters > 0 && s[letters..].starts_with("://")
}

/// A CDP address: a port, `host:port`, or a URL with `http(s)` or `ws(s)`, on loopback unless `full_access`.
pub fn cdp_endpoint(input: &str, full_access: bool) -> Result<String, String> {
    let trimmed = input.trim_matches(text::js_space);
    let candidate = if !trimmed.is_empty() && trimmed.bytes().all(|b| b.is_ascii_digit()) {
        format!("http://127.0.0.1:{trimmed}")
    } else if slashed_scheme(trimmed) {
        trimmed.to_owned()
    } else {
        format!("http://{trimmed}")
    };
    let parsed = Url::parse(&candidate).map_err(|_| format!("Invalid CDP endpoint: {input}"))?;
    if !matches!(parsed.scheme(), "http" | "https" | "ws" | "wss") {
        return Err(format!("CDP endpoint must use http(s) or ws(s): {input}"));
    }
    let host = parsed.host_str().unwrap_or("").to_lowercase();
    if !full_access && !LOOPBACK.contains(&host.as_str()) {
        return Err(
            "Only loopback CDP endpoints (127.0.0.1 / localhost) are allowed unless FULL_ACCESS=true."
                .to_owned(),
        );
    }
    let href = parsed.as_str();
    Ok(if parsed.scheme().starts_with("http") {
        href.strip_suffix('/').unwrap_or(href).to_owned()
    } else {
        href.to_owned()
    })
}

/// `/^[a-z][a-z0-9+.-]*:/i`
fn has_scheme(s: &str) -> bool {
    let b = s.as_bytes();
    if !b.first().is_some_and(u8::is_ascii_alphabetic) {
        return false;
    }
    let n = b
        .iter()
        .take_while(|c| c.is_ascii_alphanumeric() || matches!(c, b'+' | b'.' | b'-'))
        .count();
    b.get(n) == Some(&b':')
}

/// `/^[a-z0-9.-]+:\d+(?:[/?#]|$)/i`: a host and port, which a scheme check would take for a scheme.
fn host_and_port(s: &str) -> bool {
    let b = s.as_bytes();
    let n = b
        .iter()
        .take_while(|c| c.is_ascii_alphanumeric() || matches!(c, b'.' | b'-'))
        .count();
    if n == 0 || b.get(n) != Some(&b':') {
        return false;
    }
    let digits = b[n + 1..].iter().take_while(|c| c.is_ascii_digit()).count();
    digits > 0 && matches!(b.get(n + 1 + digits), None | Some(b'/' | b'?' | b'#'))
}

/// A page address: `http(s)`, `about:blank`, or `file:` inside FILES_ROOT and not server configuration.
pub fn browser_url(input: &str, files: &Files, tool: &str) -> Result<String, String> {
    let trimmed = input.trim_matches(text::js_space);
    let candidate = if has_scheme(trimmed) && !host_and_port(trimmed) {
        trimmed.to_owned()
    } else {
        format!("http://{trimmed}")
    };
    let parsed = Url::parse(&candidate).map_err(|_| format!("Invalid URL: {input}"))?;
    match parsed.scheme() {
        "http" | "https" => return Ok(parsed.as_str().to_owned()),
        _ if parsed.as_str() == "about:blank" => return Ok(parsed.as_str().to_owned()),
        "file" => {
            let path = parsed
                .to_file_path()
                .map_err(|()| "File URL path must be absolute".to_owned())?;
            files.browser_file(&path.to_string_lossy(), tool)?;
            return Ok(parsed.as_str().to_owned());
        }
        _ => {}
    }
    Err(format!(
        "Unsupported URL scheme \"{}:\". Only http, https, file and about:blank are allowed.",
        parsed.scheme()
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cdp_addresses_are_read_as_the_reference_reads_them() {
        assert_eq!(
            cdp_endpoint(" 9333 ", false).as_deref(),
            Ok("http://127.0.0.1:9333")
        );
        assert_eq!(
            cdp_endpoint("localhost:9333", false).as_deref(),
            Ok("http://localhost:9333")
        );
        assert_eq!(
            cdp_endpoint("ws://127.0.0.1:9333/devtools/browser/x", false).as_deref(),
            Ok("ws://127.0.0.1:9333/devtools/browser/x")
        );
        assert_eq!(
            cdp_endpoint("http://[::1]:9333/", false).as_deref(),
            Ok("http://[::1]:9333")
        );
        assert!(
            cdp_endpoint("http://10.0.0.5:9222", false)
                .unwrap_err()
                .starts_with("Only loopback")
        );
        assert_eq!(
            cdp_endpoint("http://10.0.0.5:9222", true).as_deref(),
            Ok("http://10.0.0.5:9222")
        );
        assert!(
            cdp_endpoint("ftp://127.0.0.1", false)
                .unwrap_err()
                .starts_with("CDP endpoint must use")
        );
        assert!(
            cdp_endpoint("http://[", false)
                .unwrap_err()
                .starts_with("Invalid CDP endpoint")
        );
    }

    #[test]
    fn schemes_and_bare_hosts_are_told_apart() {
        assert!(has_scheme("javascript:alert(1)") && !host_and_port("javascript:alert(1)"));
        assert!(has_scheme("localhost:8080") && host_and_port("localhost:8080"));
        assert!(host_and_port("example.com:80/x") && !host_and_port("mailto:x@y"));
        assert!(!has_scheme("example.com"));
    }
}
