//! Shared curator HTTP client and local-connect classification.
//!
//! One shared client keeps a single connection pool, and a failed local bind
//! is retried, so an exhausted ephemeral-port range is never reported as a
//! down curator.

use std::sync::OnceLock;
use std::time::Duration;

/// One process-wide client for curator HTTPS (feed, status, billing).
/// `reqwest::Client` is an Arc internally — clone is the pool.
pub fn curator_http_client() -> reqwest::Client {
    static CLIENT: OnceLock<reqwest::Client> = OnceLock::new();
    CLIENT
        .get_or_init(|| pooled(Duration::from_secs(10)))
        .clone()
}

/// Credential validation GETs. 15s: a hung curator must not stall
/// `register-api-key`.
pub fn http_client_15s() -> reqwest::Client {
    static CLIENT: OnceLock<reqwest::Client> = OnceLock::new();
    CLIENT
        .get_or_init(|| pooled(Duration::from_secs(15)))
        .clone()
}

/// Catalog / mint GETs and POSTs. 30s.
/// POST sites must not wrap this in [`get_with_local_retry`].
pub fn http_client_30s() -> reqwest::Client {
    static CLIENT: OnceLock<reqwest::Client> = OnceLock::new();
    CLIENT
        .get_or_init(|| pooled(Duration::from_secs(30)))
        .clone()
}

/// `check_now` POST only. A join can wait ~30s; do not share the 10s feed
/// client, and do not retry — a POST is not idempotent here.
pub fn check_now_http_client() -> reqwest::Client {
    static CLIENT: OnceLock<reqwest::Client> = OnceLock::new();
    CLIENT
        .get_or_init(|| pooled(Duration::from_secs(45)))
        .clone()
}

fn pooled(timeout: Duration) -> reqwest::Client {
    reqwest::Client::builder()
        .timeout(timeout)
        .pool_max_idle_per_host(8)
        .pool_idle_timeout(Duration::from_secs(90))
        .tcp_keepalive(Duration::from_secs(30))
        .build()
        .unwrap_or_default()
}

/// True when the failure is Orbit host failing to open a source socket
/// (ephemeral-port exhaustion, local bind, or a route blip) — retryable,
/// and never a claim that the curator is down.
pub fn is_transient_local_connect(msg: &str) -> bool {
    let m = msg.to_ascii_lowercase();
    m.contains("cannot assign requested address")
        || m.contains("address already in use")
        || m.contains("network is unreachable")
        || m.contains("no route to host")
        || m.contains("os error 99")
        || m.contains("os error 49")
        || m.contains("os error 48")
        || m.contains("os error 51")
}

pub fn local_connect_last_error(err: &reqwest::Error) -> String {
    let msg = err.to_string();
    if is_transient_local_connect(&msg) {
        format!(
            "local connect failed ({msg}) — Orbit host could not open a source socket \
             (ephemeral-port exhaustion or a route blip). This is NOT a curator outage; \
             feed.dialectic.com can be serving fresh data while this process cannot bind."
        )
    } else {
        format!("data feed fetch failed: {msg}")
    }
}

/// Retry a GET when the host cannot bind a source port. 401/402/HTTP errors
/// are not retried here — those are classified after a response arrives.
pub async fn get_with_local_retry(
    send: impl Fn() -> reqwest::RequestBuilder,
) -> Result<reqwest::Response, reqwest::Error> {
    let mut delay = Duration::from_millis(40);
    let mut last = None;
    for attempt in 0..4 {
        match send().send().await {
            Ok(r) => return Ok(r),
            Err(e) => {
                if attempt + 1 < 4 && is_transient_local_connect(&e.to_string()) {
                    tokio::time::sleep(delay).await;
                    delay *= 2;
                    last = Some(e);
                    continue;
                }
                return Err(e);
            }
        }
    }
    Err(last.expect("retry loop"))
}

/// A response body as text, read only up to `cap` bytes (after any
/// decompression): a server that answers with more is refused instead of
/// being read into memory. The text is decoded as UTF-8, as these JSON,
/// TOML and HTML bodies are.
pub async fn text_capped(mut resp: reqwest::Response, cap: usize) -> Result<String, String> {
    let too_large = || format!("the answer is larger than Orbit reads ({} KiB)", cap / 1024);
    if resp.content_length().is_some_and(|n| n > cap as u64) {
        return Err(too_large());
    }
    let mut bytes: Vec<u8> = Vec::new();
    while let Some(chunk) = resp.chunk().await.map_err(|e| e.to_string())? {
        if bytes.len() + chunk.len() > cap {
            return Err(too_large());
        }
        bytes.extend_from_slice(&chunk);
    }
    let text = String::from_utf8_lossy(&bytes);
    Ok(text.strip_prefix('\u{feff}').unwrap_or(&text).to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A body within the cap is returned whole; one past it is refused, with
    /// or without a declared length, and never read to the end.
    #[tokio::test]
    async fn a_body_past_the_cap_is_refused() {
        use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
        // Serves `GET /<n>` an `n`-byte body; `/chunked/<n>` sends it without a length.
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let server = tokio::spawn(async move {
            loop {
                let (mut sock, _) = listener.accept().await.unwrap();
                tokio::spawn(async move {
                    let mut buf = vec![0u8; 2048];
                    let n = sock.read(&mut buf).await.unwrap_or(0);
                    let head = String::from_utf8_lossy(&buf[..n]).to_string();
                    let path = head.split_whitespace().nth(1).unwrap_or("/0").to_string();
                    let size: usize = path.rsplit('/').next().unwrap().parse().unwrap();
                    let body = "é".repeat(size / 2);
                    let _ = if path.starts_with("/chunked/") {
                        let head = "HTTP/1.1 200 OK\r\nconnection: close\r\n\r\n";
                        sock.write_all(format!("{head}{body}").as_bytes()).await
                    } else {
                        let head = format!(
                            "HTTP/1.1 200 OK\r\ncontent-length: {}\r\nconnection: close\r\n\r\n",
                            body.len()
                        );
                        sock.write_all(format!("{head}{body}").as_bytes()).await
                    };
                });
            }
        });
        let client = reqwest::Client::new();
        let get = |path: String| {
            let (client, base) = (client.clone(), base.clone());
            async move { client.get(format!("{base}{path}")).send().await.unwrap() }
        };
        for path in ["/1024", "/chunked/1024"] {
            let text = text_capped(get(path.into()).await, 1024).await.unwrap();
            assert_eq!(text, "é".repeat(512), "{path}");
        }
        for path in ["/1026", "/chunked/1026", "/4000000", "/chunked/4000000"] {
            let err = text_capped(get(path.into()).await, 1024).await.unwrap_err();
            assert!(err.contains("larger than Orbit reads"), "{path}: {err}");
        }
        server.abort();
    }

    #[test]
    fn named_clients_exist_for_get_vs_check_now_timeouts() {
        // Distinct OnceLocks: a 10s feed GET must not share a 45s check_now
        // POST timeout. Construction is the proof they are wired.
        let _ = curator_http_client();
        let _ = http_client_15s();
        let _ = http_client_30s();
        let _ = check_now_http_client();
    }
}
