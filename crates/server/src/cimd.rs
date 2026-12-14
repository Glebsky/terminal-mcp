//! SPEC-015, third slice: Client ID Metadata Documents. A `client_id` that is an `https` URL names
//! the document that describes the client; the server fetches it under strict limits, only from a
//! public address, and keeps it a short while. Nothing of it is stored on disk.

use serde_json::Value;
use std::collections::HashMap;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::sync::Mutex;
use std::time::Duration;
use tokio::sync::Semaphore;

const URL_MOST: usize = 2048;
const BODY_MOST: usize = 5 * 1024;
const CONNECT: Duration = Duration::from_secs(2);
const WHOLE: Duration = Duration::from_secs(5);
const KEEP_DEFAULT_MS: u64 = 300_000;
const KEEP_MOST_MS: u64 = 3_600_000;
const KEEP_FAILED_MS: u64 = 60_000;
const PER_HOST_PER_MIN: usize = 10;
const ALL_PER_MIN: usize = 30;

fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64)
}

/// Whether `client_id` is meant as a metadata document.
pub fn is_document(client_id: &str) -> bool {
    client_id.starts_with("https://")
}

fn public_v4(a: Ipv4Addr) -> bool {
    let o = a.octets();
    !(a.is_private()
        || a.is_loopback()
        || a.is_link_local()
        || a.is_unspecified()
        || a.is_broadcast()
        || a.is_multicast()
        || a.is_documentation()
        || o[0] == 0
        || o[0] >= 240
        || (o[0] == 100 && (o[1] & 0xc0) == 64)
        || (o[0] == 192 && o[1] == 0 && o[2] == 0)
        || (o[0] == 198 && (o[1] & 0xfe) == 18))
}

fn public_v6(a: Ipv6Addr) -> bool {
    if let Some(v4) = a.to_ipv4_mapped() {
        return public_v4(v4);
    }
    let s = a.segments();
    !(a.is_loopback()
        || a.is_unspecified()
        || a.is_multicast()
        || s[..6].iter().all(|x| *x == 0)
        || (s[0] & 0xfe00) == 0xfc00
        || (s[0] & 0xffc0) == 0xfe80
        || (s[0] == 0x2001 && s[1] == 0x0db8)
        || (s[0] == 0x0064 && s[1] == 0xff9b)
        || s[0] == 0x2002)
}

/// FR-14: only an address on the public internet may be asked.
pub fn public(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(a) => public_v4(a),
        IpAddr::V6(a) => public_v6(a),
    }
}

/// FR-13: `https`, a host, a path that is not `/`, no user, query, fragment or dot segments.
fn well_formed(id: &str) -> Option<url::Url> {
    if id.len() > URL_MOST
        || id.contains("/./")
        || id.contains("/../")
        || id.ends_with("/.")
        || id.ends_with("/..")
    {
        return None;
    }
    let url = url::Url::parse(id).ok()?;
    let fine = url.scheme() == "https"
        && url.host_str().is_some()
        && url.username().is_empty()
        && url.password().is_none()
        && url.query().is_none()
        && url.fragment().is_none()
        && url.path() != "/"
        && !url.path().is_empty();
    fine.then_some(url)
}

/// FR-15: redirect addresses of a document: `https`, or `http` to `127.0.0.1` or `[::1]`.
fn redirect_fine(uri: &str) -> bool {
    let Ok(url) = url::Url::parse(uri) else {
        return false;
    };
    url.fragment().is_none()
        && match url.scheme() {
            "https" => url.host_str().is_some(),
            "http" => matches!(url.host_str(), Some("127.0.0.1" | "[::1]")),
            _ => false,
        }
}

/// FR-15: the client a document describes, as `oauth.json` would keep it, or why not.
fn judge(id: &str, doc: &Value) -> Result<Value, &'static str> {
    if doc["client_id"].as_str() != Some(id) {
        return Err("client_id of the document is not its URL");
    }
    let name: String = doc["client_name"]
        .as_str()
        .unwrap_or_default()
        .trim()
        .chars()
        .take(64)
        .collect();
    if name.is_empty() {
        return Err("client_name is required");
    }
    if doc["token_endpoint_auth_method"]
        .as_str()
        .is_some_and(|m| m != "none")
        || doc
            .as_object()
            .is_some_and(|o| o.keys().any(|k| k.starts_with("client_secret")))
    {
        return Err("only public clients (token_endpoint_auth_method none)");
    }
    let uris: Vec<&str> = doc["redirect_uris"]
        .as_array()
        .map(|l| l.iter().filter_map(Value::as_str).collect())
        .unwrap_or_default();
    let count = doc["redirect_uris"].as_array().map_or(0, Vec::len);
    if uris.is_empty()
        || uris.len() != count
        || uris.len() > 10
        || !uris.iter().all(|u| redirect_fine(u))
    {
        return Err("redirect_uris: 1 to 10 https or 127.0.0.1/[::1] addresses");
    }
    Ok(
        serde_json::json!({ "client_id": id, "client_name": name, "redirect_uris": uris, "document": true }),
    )
}

/// How long a document may be kept: `max-age` of `Cache-Control`, 5 minutes without one, never
/// more than an hour, not at all with `no-store` or `no-cache`.
fn keep_ms(cache_control: Option<&str>) -> u64 {
    let Some(value) = cache_control else {
        return KEEP_DEFAULT_MS;
    };
    let mut keep = KEEP_DEFAULT_MS;
    for part in value.split(',').map(|p| p.trim().to_ascii_lowercase()) {
        if part == "no-store" || part == "no-cache" {
            return 0;
        }
        if let Some(age) = part
            .strip_prefix("max-age=")
            .and_then(|a| a.parse::<u64>().ok())
        {
            keep = age.saturating_mul(1000);
        }
    }
    keep.min(KEEP_MOST_MS)
}

/// A document as it was fetched, or why it was refused, and until when it is kept.
type Kept = (u64, Result<Value, &'static str>);

pub struct Documents {
    kept: Mutex<HashMap<String, Kept>>,
    asked: Mutex<Vec<(u64, String)>>,
    running: Semaphore,
}

impl Default for Documents {
    fn default() -> Self {
        Self {
            kept: Mutex::new(HashMap::new()),
            asked: Mutex::new(Vec::new()),
            running: Semaphore::new(2),
        }
    }
}

impl Documents {
    /// The client `id` names, fetched or kept; `Err` with the reason is `invalid_client`.
    pub async fn client(&self, id: &str) -> Result<Value, &'static str> {
        let now = now_ms();
        if let Some((until, kept)) = self.kept.lock().unwrap_or_else(|e| e.into_inner()).get(id)
            && *until > now
        {
            return kept.clone();
        }
        let url = well_formed(id).ok_or("client_id is not a valid https document URL")?;
        let host = url.host_str().unwrap_or_default().to_owned();
        {
            let mut asked = self.asked.lock().unwrap_or_else(|e| e.into_inner());
            asked.retain(|(t, _)| now.saturating_sub(*t) < 60_000);
            if asked.len() >= ALL_PER_MIN
                || asked.iter().filter(|(_, h)| *h == host).count() >= PER_HOST_PER_MIN
            {
                return Err("too many client documents fetched; try again in a minute");
            }
            asked.push((now, host.clone()));
        }
        let Ok(_turn) = self.running.try_acquire() else {
            return Err("client documents are being fetched; try again");
        };
        let (outcome, keep) = match tokio::time::timeout(WHOLE, fetch(&url, &host)).await {
            Ok(Ok((doc, keep))) => (judge(id, &doc), keep),
            Ok(Err(why)) => (Err(why), KEEP_FAILED_MS),
            Err(_) => (Err("the client document took too long"), KEEP_FAILED_MS),
        };
        let keep = if outcome.is_err() {
            KEEP_FAILED_MS
        } else {
            keep
        };
        if keep > 0 {
            let mut kept = self.kept.lock().unwrap_or_else(|e| e.into_inner());
            kept.retain(|_, (until, _)| *until > now);
            if kept.len() < 256 {
                kept.insert(id.to_owned(), (now + keep, outcome.clone()));
            }
        }
        outcome
    }
}

/// One fetch: the name is resolved first, every address must be public, and the connection goes
/// to the address that was checked. No proxy, no redirect, at most 5 KiB.
async fn fetch(url: &url::Url, host: &str) -> Result<(Value, u64), &'static str> {
    let port = url.port_or_known_default().unwrap_or(443);
    let addrs: Vec<SocketAddr> = match host.parse::<IpAddr>() {
        Ok(ip) => vec![SocketAddr::new(ip, port)],
        Err(_) => tokio::time::timeout(CONNECT, tokio::net::lookup_host((host, port)))
            .await
            .map_err(|_| "the client document host does not resolve in time")?
            .map_err(|_| "the client document host does not resolve")?
            .collect(),
    };
    if addrs.is_empty() || !addrs.iter().all(|a| public(a.ip())) {
        return Err("the client document host is not a public address");
    }
    let client = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .no_proxy()
        .connect_timeout(CONNECT)
        .timeout(WHOLE)
        .resolve(host, addrs[0])
        .build()
        .map_err(|_| "no HTTP client")?;
    let mut response = client
        .get(url.as_str())
        .header(reqwest::header::ACCEPT, "application/json")
        .send()
        .await
        .map_err(|_| "the client document cannot be fetched")?;
    if response.status() != reqwest::StatusCode::OK {
        return Err("the client document did not answer 200");
    }
    let header = |name| {
        response
            .headers()
            .get(name)
            .and_then(|v| v.to_str().ok())
            .map(str::to_owned)
    };
    if header(reqwest::header::CONTENT_TYPE)
        .is_some_and(|t| !t.to_ascii_lowercase().contains("json"))
    {
        return Err("the client document is not JSON");
    }
    let keep = keep_ms(header(reqwest::header::CACHE_CONTROL).as_deref());
    if response
        .content_length()
        .is_some_and(|n| n > BODY_MOST as u64)
    {
        return Err("the client document is larger than 5 KiB");
    }
    let mut body = Vec::new();
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|_| "the client document cannot be read")?
    {
        body.extend_from_slice(&chunk);
        if body.len() > BODY_MOST {
            return Err("the client document is larger than 5 KiB");
        }
    }
    let doc = serde_json::from_slice(&body).map_err(|_| "the client document is not JSON")?;
    Ok((doc, keep))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn only_public_addresses_and_strict_urls() {
        for ip in [
            "127.0.0.1",
            "10.1.2.3",
            "192.168.0.1",
            "169.254.169.254",
            "100.64.0.1",
            "::1",
            "fe80::1",
            "fd00::1",
            "::ffff:127.0.0.1",
        ] {
            assert!(!public(ip.parse().unwrap()), "{ip}");
        }
        assert!(public("8.8.8.8".parse().unwrap()));
        assert!(well_formed("https://app.example.com/client.json").is_some());
        for bad in [
            "http://a.example/c",
            "https://a.example/",
            "https://u@a.example/c",
            "https://a.example/c?x=1",
            "https://a.example/c#f",
        ] {
            assert!(well_formed(bad).is_none(), "{bad}");
        }
    }

    #[test]
    fn a_document_must_name_itself_and_safe_redirects() {
        let id = "https://app.example.com/client.json";
        let good = json!({ "client_id": id, "client_name": "App", "redirect_uris": ["http://127.0.0.1/cb"] });
        assert!(judge(id, &good).is_ok());
        let other = json!({ "client_id": "https://evil.example/c", "client_name": "App", "redirect_uris": ["https://a.example/cb"] });
        assert!(judge(id, &other).is_err());
        let local = json!({ "client_id": id, "client_name": "App", "redirect_uris": ["http://localhost/cb"] });
        assert!(judge(id, &local).is_err());
        let secret = json!({ "client_id": id, "client_name": "App", "redirect_uris": ["https://a.example/cb"], "client_secret": "x" });
        assert!(judge(id, &secret).is_err());
        assert_eq!(keep_ms(Some("max-age=86400")), KEEP_MOST_MS);
        assert_eq!(keep_ms(Some("no-store")), 0);
    }
}
