//! The client's only outside dependency: one HTTP call. Orbit plugs in its own
//! HTTP client (with the `reqwest` feature, [`RelayHttp`] wraps a
//! `reqwest::Client` this crate configures itself); tests use
//! [`crate::relay::fake::FakeRelay`].

use std::future::Future;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Method {
    Get,
    Put,
    Post,
    Delete,
}

/// One call. Identifiers and tokens travel only in `headers`, never in `url`.
#[derive(Clone, Debug)]
pub struct HttpRequest {
    pub method: Method,
    pub url: String,
    pub headers: Vec<(&'static str, String)>,
    pub body: Vec<u8>,
}

#[derive(Clone, Debug, Default)]
pub struct HttpResponse {
    pub status: u16,
    /// Lower-case names.
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

impl HttpResponse {
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(n, _)| n.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.as_str())
    }
}

/// Sends one call. `Err` is "couldn't reach it" (connection, timeout); any
/// HTTP answer, including 4xx and 5xx, is `Ok`. The error text must not
/// carry headers or bodies.
pub trait Transport: Send + Sync {
    fn send(&self, req: HttpRequest) -> impl Future<Output = Result<HttpResponse, String>> + Send;
}

/// Largest answer body the reqwest adapter reads.
pub const MAX_BODY: usize = 64 * 1024;

/// The reqwest transport. It can only be built here, so it never follows a
/// redirect (the client refuses 3xx answers) and only speaks https.
#[derive(Clone, Debug)]
pub struct RelayHttp(reqwest::Client);

/// Reaching the relay or curator.
const CONNECT_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(10);
/// One whole call, answer included. Longer than the longest read the relay may hold open
/// ([`super::portal::MAX_WAIT_S`]), so a waiting read is never cut short.
const CALL_TIMEOUT: std::time::Duration =
    std::time::Duration::from_secs(super::portal::MAX_WAIT_S + 15);

impl RelayHttp {
    /// https only, no redirects.
    pub fn new() -> Result<Self, String> {
        Self::build(true)
    }

    /// No redirects, but plain http allowed: only for tests against a relay
    /// on 127.0.0.1 or localhost ([`crate::relay::Client::new`] refuses other http).
    #[doc(hidden)]
    pub fn new_for_local_tests() -> Result<Self, String> {
        Self::build(false)
    }

    fn build(https_only: bool) -> Result<Self, String> {
        Self::build_with(https_only, CALL_TIMEOUT)
    }

    fn build_with(https_only: bool, call: std::time::Duration) -> Result<Self, String> {
        reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .https_only(https_only)
            .connect_timeout(CONNECT_TIMEOUT)
            .timeout(call)
            .build()
            .map(Self)
            .map_err(|_| "http client unavailable".to_string())
    }
}

impl Transport for RelayHttp {
    async fn send(&self, req: HttpRequest) -> Result<HttpResponse, String> {
        let method = match req.method {
            Method::Get => reqwest::Method::GET,
            Method::Put => reqwest::Method::PUT,
            Method::Post => reqwest::Method::POST,
            Method::Delete => reqwest::Method::DELETE,
        };
        let mut b = self.0.request(method, &req.url);
        for (n, v) in req.headers {
            b = b.header(n, v);
        }
        // Never the URL or headers in the error: only the kind of failure.
        let resp = b.body(req.body).send().await.map_err(|e| {
            if e.is_timeout() {
                "timeout".to_string()
            } else {
                "unreachable".to_string()
            }
        })?;
        let status = resp.status().as_u16();
        let headers = resp
            .headers()
            .iter()
            .filter_map(|(n, v)| Some((n.as_str().to_string(), v.to_str().ok()?.to_string())))
            .collect();
        // Relay and curator answers are small; never buffer more than this.
        if resp.content_length().is_some_and(|n| n > MAX_BODY as u64) {
            return Err("body too large".to_string());
        }
        let mut resp = resp;
        let mut body = Vec::new();
        while let Some(chunk) = resp
            .chunk()
            .await
            .map_err(|_| "body unreadable".to_string())?
        {
            if body.len() + chunk.len() > MAX_BODY {
                return Err("body too large".to_string());
            }
            body.extend_from_slice(&chunk);
        }
        Ok(HttpResponse {
            status,
            headers,
            body,
        })
    }
}
