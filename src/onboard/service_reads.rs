//! Coalesce overlapping Safe-service status reads and respect rate limits.
//! Errors remain errors; a cached success never replaces a newer failed read.
use sha2::{Digest, Sha256};
use std::{
    collections::HashMap,
    io::Read,
    path::Path,
    sync::{Arc, LazyLock, Mutex},
    time::{Duration, Instant},
};

use super::service_credentials::{ORIGIN_ENV, TOKEN_FILE_ENV};
const MAX_TOKEN_BYTES: u64 = 4096;
const MAX_RESPONSE_BYTES: usize = 1024 * 1024;

/// Explicit instance context; it does not mutate process environment or cache a key.
pub struct Client {
    state: std::path::PathBuf,
}
impl Client {
    pub fn for_state(state: &Path) -> Self {
        Self {
            state: state.into(),
        }
    }
}
pub trait CredentialSource {
    fn credential_state(&self) -> Option<&Path>;
}
impl CredentialSource for Client {
    fn credential_state(&self) -> Option<&Path> {
        Some(&self.state)
    }
}
// Legacy standalone callers retain only explicitly configured environment credentials.
impl CredentialSource for reqwest::Client {
    fn credential_state(&self) -> Option<&Path> {
        None
    }
}

// Deliberately not Debug/Serialize: neither tokens nor credential fingerprints
// belong in tool responses. One snapshot owns the request AND its quota result.
#[derive(Clone)]
struct RequestIdentity {
    origin: String,
    token: Option<String>,
    fingerprint: Option<String>,
}

impl RequestIdentity {
    fn from_source(url: &str, source: &impl CredentialSource) -> Result<Self, String> {
        if super::service_credentials::external() {
            return Self::from_env(url);
        }
        let mut identity = Self::load(url, None, None)?;
        if let Some(state) = source.credential_state()
            && let Some(doc) = super::service_credentials::load(state)?
            && let (Some(origin), Some(token)) = (doc.origin, doc.api_key)
        {
            if super::service_credentials::valid_origin(&origin)? != identity.origin {
                return Err("Safe service request origin differs from the configured credential origin; no request sent".into());
            }
            identity.fingerprint = Some(format!("{:x}", Sha256::digest(token.as_bytes())));
            identity.token = Some(token);
        }
        Ok(identity)
    }

    fn from_env(url: &str) -> Result<Self, String> {
        let file = std::env::var_os(TOKEN_FILE_ENV);
        let origin = std::env::var(ORIGIN_ENV).map(Some).or_else(|e| match e {
            std::env::VarError::NotPresent => Ok(None),
            _ => Err("Safe service origin must be valid UTF-8".to_string()),
        })?;
        Self::load(url, file.as_deref().map(Path::new), origin.as_deref())
    }

    fn load(
        url: &str,
        file: Option<&Path>,
        configured_origin: Option<&str>,
    ) -> Result<Self, String> {
        let endpoint = reqwest::Url::parse(url).map_err(|_| "Invalid Safe service URL")?;
        if !endpoint.username().is_empty()
            || endpoint.password().is_some()
            || endpoint.fragment().is_some()
            || endpoint.host_str().is_none()
            || !["http", "https"].contains(&endpoint.scheme())
        {
            return Err(
                "Safe service URL must be HTTP(S) without embedded credentials or a fragment"
                    .into(),
            );
        }
        let origin = endpoint.origin().ascii_serialization();
        let (file, configured_origin) = match (file, configured_origin) {
            (None, None) => {
                return Ok(Self {
                    origin,
                    token: None,
                    fingerprint: None,
                });
            }
            (Some(file), Some(origin))
                if !file.as_os_str().is_empty() && !origin.trim().is_empty() =>
            {
                (file, origin)
            }
            _ => {
                return Err(format!(
                    "Configure both {TOKEN_FILE_ENV} and {ORIGIN_ENV}, or neither"
                ));
            }
        };
        let trusted = reqwest::Url::parse(configured_origin)
            .map_err(|_| "Invalid configured Safe service origin")?;
        let loopback = trusted
            .host_str()
            .and_then(|host| {
                host.trim_start_matches('[')
                    .trim_end_matches(']')
                    .parse::<std::net::IpAddr>()
                    .ok()
            })
            .is_some_and(|ip| ip.is_loopback());
        if trusted.host_str().is_none()
            || !trusted.username().is_empty()
            || trusted.password().is_some()
            || trusted.query().is_some()
            || trusted.fragment().is_some()
            || trusted.path() != "/"
            || !(trusted.scheme() == "https" || (trusted.scheme() == "http" && loopback))
        {
            return Err("Safe service origin must be an HTTPS origin (literal loopback HTTP is allowed for local tests), without path, credentials, query or fragment".into());
        }
        if trusted.origin().ascii_serialization() != origin {
            return Err("Safe service request origin differs from the configured credential origin; no request sent".into());
        }
        let token = read_private_token(file)?;
        let fingerprint = Some(format!("{:x}", Sha256::digest(token.as_bytes())));
        Ok(Self {
            origin,
            token: Some(token),
            fingerprint,
        })
    }

    fn key(&self, base: &str) -> String {
        match &self.fingerprint {
            Some(fingerprint) => format!("{base}#credential:{fingerprint}"),
            None => base.into(),
        }
    }

    fn quota_key(&self) -> String {
        self.key(&self.origin)
    }

    fn redact(&self, body: String) -> String {
        let Some(token) = &self.token else {
            return body;
        };
        const REDACTED: &str = "[redacted Safe service credential]";
        // Decode JSON escapes before replacing an echoed credential. Safe errors
        // can encode punctuation as unicode escapes, including in object keys.
        fn scrub(value: serde_json::Value, token: &str) -> serde_json::Value {
            match value {
                serde_json::Value::String(s) => s.replace(token, REDACTED).into(),
                serde_json::Value::Array(items) => {
                    items.into_iter().map(|v| scrub(v, token)).collect()
                }
                serde_json::Value::Object(fields) => serde_json::Value::Object(
                    fields
                        .into_iter()
                        .map(|(k, v)| (k.replace(token, REDACTED), scrub(v, token)))
                        .collect(),
                ),
                other => other,
            }
        }
        match serde_json::from_str::<serde_json::Value>(&body) {
            Ok(value) => scrub(value, token).to_string(),
            Err(_) => body.replace(token, REDACTED),
        }
    }

    fn response_body(&self, status: u16, body: String) -> String {
        if self.token.is_some()
            && status >= 400
            && serde_json::from_str::<serde_json::Value>(&body).is_err()
        {
            // Arbitrary non-JSON errors may encode a credential in an unknown
            // format. Preserve classifications, not server-controlled prose.
            if monthly_quota_exceeded(status, &body) {
                return "Monthly quota exceeded".into();
            }
            if body.contains("still not indexed") || body.contains("does not exist") {
                return "Safe is still not indexed".into();
            }
            return format!(
                "Safe service returned HTTP {status}; unstructured authenticated error details withheld"
            );
        }
        self.redact(body)
    }
}

pub(super) fn read_private_token(path: &Path) -> Result<String, String> {
    let mut options = std::fs::OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    let file = options
        .open(path)
        .map_err(|_| "Could not open private Safe service token file")?;
    let metadata = file
        .metadata()
        .map_err(|_| "Could not inspect Safe service token file")?;
    if !metadata.is_file() || metadata.len() > MAX_TOKEN_BYTES {
        return Err(
            "Safe service token file must be a bounded regular file (at most 4096 bytes)".into(),
        );
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        // SAFETY: geteuid takes no arguments and returns this process identity.
        if metadata.mode() & 0o077 != 0 || metadata.uid() != unsafe { libc::geteuid() } {
            return Err(
                "Safe service token file must be owned by this user and private (chmod 600)".into(),
            );
        }
    }
    #[cfg(not(unix))]
    return Err("Safe service token-file permissions are not yet verified on this platform".into());
    let mut raw = String::new();
    file.take(MAX_TOKEN_BYTES + 1)
        .read_to_string(&mut raw)
        .map_err(|_| "Could not read Safe service token file as UTF-8")?;
    let token = raw.trim();
    if raw.len() > MAX_TOKEN_BYTES as usize
        || token.is_empty()
        || !token.bytes().all(|b| b.is_ascii_graphic())
    {
        return Err(
            "Safe service token must be one nonempty printable ASCII token, at most 4096 bytes"
                .into(),
        );
    }
    Ok(token.into())
}

// A dedicated transport is necessary: a caller's Client may follow redirects.
// A Safe credential must never follow a redirect, even within the same origin.
static HTTP: LazyLock<Result<reqwest::Client, reqwest::Error>> = LazyLock::new(|| {
    reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(10))
        .build()
});

struct Received {
    answer: Answer,
    reset: Option<u64>,
    retry_after: Option<String>,
}

/// Said when a test build (acceptance-fixtures) would send the Safe service a signed message or a
/// key with no loopback stand-in.
pub const FIXTURES_TX_SERVICE_REFUSED: &str = "test build (acceptance-fixtures): no loopback \
     ORBIT_TX_SERVICE_URL is set, so nothing was sent";

/// Whether this build refuses a Safe service request before sending: only a test build
/// (acceptance-fixtures), and only a POST (a delegate registration or a proposal: signed messages)
/// or a request carrying a Safe API key, to anything but loopback. A key-free read is a declared
/// public read. A normal build refuses nothing here.
pub(crate) fn fixtures_refuses(url: &str, post: bool, keyed: bool) -> bool {
    cfg!(feature = "acceptance-fixtures")
        && (post || keyed)
        && !crate::onboard::rpc_choice::is_loopback_rpc(url)
}

async fn send<T: serde::Serialize + ?Sized>(
    identity: &RequestIdentity,
    url: &str,
    body: Option<&T>,
) -> Result<Received, String> {
    if fixtures_refuses(url, body.is_some(), identity.token.is_some()) {
        return Err(FIXTURES_TX_SERVICE_REFUSED.into());
    }
    let endpoint = reqwest::Url::parse(url).map_err(|_| "Invalid Safe service URL")?;
    if endpoint.origin().ascii_serialization() != identity.origin
        || !endpoint.username().is_empty()
        || endpoint.password().is_some()
        || endpoint.fragment().is_some()
    {
        return Err(
            "Safe service request differs from its validated credential origin; no request sent"
                .into(),
        );
    }
    let client = HTTP
        .as_ref()
        .map_err(|_| "Could not initialize Safe service transport")?;
    let mut request = match body {
        Some(body) => client.post(url).json(body),
        None => client.get(url),
    };
    if let Some(token) = &identity.token {
        // The shared key gate ([`crate::key_scope`]) decides as for every
        // other credential: its own origin only, never in cleartext.
        let scoped = crate::key_scope::ScopedKey::new(token.as_str(), identity.origin.as_str());
        let Some(token) = crate::key_scope::bearer_for(url, &scoped) else {
            return Err(
                "Safe service request is not to its secure validated address; no request sent"
                    .into(),
            );
        };
        let mut header = reqwest::header::HeaderValue::from_str(&format!("Bearer {token}"))
            .map_err(|_| "Invalid Safe service credential header")?;
        header.set_sensitive(true);
        request = request.header(reqwest::header::AUTHORIZATION, header);
    }
    let mut response = request
        .send()
        .await
        .map_err(|_| "Could not reach Safe's service; request outcome is unconfirmed")?;
    let status = response.status().as_u16();
    if response.status().is_redirection() {
        return Err(
            "Safe service redirect refused; configure the direct trusted service origin".into(),
        );
    }
    let reset = response
        .headers()
        .get("x-ratelimit-reset")
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.parse::<u64>().ok());
    let retry_after = response
        .headers()
        .get("retry-after")
        .and_then(|v| v.to_str().ok())
        .map(str::to_owned);
    let mut bytes = Vec::new();
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|_| "Could not read Safe service response; outcome is unconfirmed")?
    {
        if bytes.len().saturating_add(chunk.len()) > MAX_RESPONSE_BYTES {
            return Err(
                "Safe service response exceeded the allowed size; outcome is unconfirmed".into(),
            );
        }
        bytes.extend_from_slice(&chunk);
    }
    let body = if status == 401 || status == 403 {
        "Safe service authentication was rejected. Check the private token and its account/service access; no anonymous retry was made.".into()
    } else {
        identity.response_body(
            status,
            String::from_utf8(bytes).map_err(|_| "Safe service response was not UTF-8")?,
        )
    };
    Ok(Received {
        answer: Answer { status, body },
        reset,
        retry_after,
    })
}

#[derive(Clone)]
pub struct Answer {
    pub status: u16,
    pub body: String,
}
#[derive(Default)]
struct Entry {
    answer: Option<Result<Answer, String>>,
    until: Option<Instant>,
    limited: u32,
    parked: bool,
}
type Slot = Arc<tokio::sync::Mutex<Entry>>;
static READS: LazyLock<Mutex<HashMap<String, Slot>>> = LazyLock::new(Mutex::default);

/// Test-only: drop the cached reads for one origin, as a new process would
/// start. Scoped to that origin so parallel tests never see each other.
#[cfg(all(test, feature = "write"))]
pub(crate) fn forget_cached_reads_for(origin: &str) {
    if let Ok(mut reads) = READS.lock() {
        reads.retain(|key, _| !key.starts_with(origin));
    }
    // A monthly-quota stop is also process state: a loopback port reused by a
    // later test must not inherit an earlier test's exhausted quota.
    if let Ok(mut stops) = MONTHLY.lock() {
        stops.retain(|key, _| !key.starts_with(origin));
    }
}

/// A write makes the reads about it stale: drop every cached answer whose URL
/// starts with `prefix` and contains `needle` (a delegate POST drops that
/// delegate's list reads, so an "absent" read just before it is never served
/// after it).
pub fn forget_reads(prefix: &str, needle: &str) {
    if let Ok(mut reads) = READS.lock() {
        reads.retain(|key, _| !(key.starts_with(prefix) && key.contains(needle)));
    }
}

/// How long a successful Safe-details answer (indexing, owners, threshold) is
/// reused. Indexing only goes from "not yet" to "yes"; the threshold moves
/// only with an owner change, and every Safe transaction Orbit sends, proposes
/// or sees executed drops the answer at once (`forget_safe_details`). So only
/// a change made outside Orbit can show late, by at most this long; the Safe
/// contract enforces its real threshold either way. Anything but a success
/// keeps the short timings, so a newly indexed Safe is seen promptly.
pub const SAFE_DETAILS_HOLD: Duration = Duration::from_secs(120);

/// Drop every cached Safe-details answer for `safe`, on any network and
/// identity, after Orbit sent, proposed or saw executed a transaction of it:
/// that transaction may have changed its owners or threshold.
pub fn forget_safe_details(safe: alloy::primitives::Address) {
    let tail = format!("/api/v1/safes/{safe}/");
    if let Ok(mut reads) = READS.lock() {
        reads.retain(|key, _| {
            let url = key
                .split_once("#credential:")
                .map_or(key.as_str(), |(url, _)| url);
            !url.to_ascii_lowercase()
                .ends_with(&tail.to_ascii_lowercase())
        });
    }
}

struct QuotaStop {
    until: Option<Instant>,
    answer: Answer,
}
static MONTHLY: LazyLock<Mutex<HashMap<String, QuotaStop>>> = LazyLock::new(Mutex::default);
pub const RATE_LIMIT_REASON: &str = "Safe’s service is rate limited; registration or proposal status is unknown. Honor retry/backoff. If using anonymous access, create a free Safe API key at https://developer.safe.global/api-keys and give it to the agent, or enter it in the owner page under Settings → Wallet → Safe API key, then recheck the proposer path. Never repeat a registration, signature or proposal merely because this check failed. Owner export remains optional.";
pub const MONTHLY_QUOTA_REASON: &str = "Safe’s monthly API quota is exhausted. If using anonymous access, create a free Safe API key at https://developer.safe.global/api-keys and give it to the agent, or enter it in the owner page under Settings → Wallet → Safe API key. If already authenticated, wait for the account reset or review its plan; keys on the same account share quota and a new key does not reset it. Stop repeated requests. Recheck the proposer path after access is restored; registration or proposal status remains unknown. Owner export remains optional.";

/// Quota refusal text saying whether the request carried a Safe API key.
/// The fingerprint itself is never surfaced, only whether one existed.
pub fn quota_sentence(authenticated: bool) -> String {
    if authenticated {
        format!(
            "{MONTHLY_QUOTA_REASON} This request DID carry your Safe API key, so the limit is on that key’s account rather than on anonymous access — another key on the same account shares it."
        )
    } else {
        format!(
            "{MONTHLY_QUOTA_REASON} This request carried NO Safe API key, so it was anonymous — a key should lift it."
        )
    }
}
/// Every transport failure this crate formats for the Safe service starts
/// with one of these, so the typed code below is read off our own producers,
/// never off the service's prose.
pub const UNREACHABLE_PREFIX: &str = "could not reach the tx-service: ";
pub const SERVICE_ERROR_PREFIX: &str = "the tx-service answered HTTP ";
/// The service answered and does not know the new Safe yet: a wait, typed `not_indexed`, never an outage.
pub const NOT_INDEXED_PREFIX: &str = "the tx-service has not indexed ";
/// Typed classification of a Safe-service read that did not answer: `rate_limited`, `monthly_quota`,
/// `unreachable`, `service_error` or `not_indexed`; `None` when the reason did not come from the service.
/// Markers are matched anywhere in the text, so a reason wrapped in another sentence stays typed.
pub fn service_fault_code(why: &str) -> Option<&'static str> {
    if why.contains(MONTHLY_QUOTA_REASON) {
        Some("monthly_quota")
    } else if why.contains(RATE_LIMIT_REASON) {
        Some("rate_limited")
    } else if why.contains(UNREACHABLE_PREFIX) {
        Some("unreachable")
    } else if why.contains(SERVICE_ERROR_PREFIX) {
        Some("service_error")
    } else if why.contains(NOT_INDEXED_PREFIX) {
        Some("not_indexed")
    } else {
        None
    }
}
pub fn monthly_quota_exceeded(status: u16, body: &str) -> bool {
    status == 429 && body.to_ascii_lowercase().contains("monthly quota exceeded")
}
fn quota_answer(origin: &str) -> Option<Answer> {
    let mut stops = MONTHLY.lock().ok()?;
    let stop = stops.get(origin)?;
    if stop.until.is_none_or(|until| Instant::now() < until) {
        return Some(stop.answer.clone());
    }
    stops.remove(origin);
    None
}

// Only request helpers observe quota, using their captured identity. Reloading
// credentials at response time could assign an old account's failure to a new one.
fn observe_quota_for(key: &str, status: u16, body: &str, reset_seconds: Option<u64>) {
    if !monthly_quota_exceeded(status, body) {
        return;
    }
    let until =
        reset_seconds.and_then(|s| Instant::now().checked_add(Duration::from_secs(s.max(5))));
    if let Ok(mut stops) = MONTHLY.lock() {
        stops.insert(
            key.into(),
            QuotaStop {
                until,
                answer: Answer {
                    status,
                    body: body.into(),
                },
            },
        );
    }
}

fn cooldown(attempt: u32, retry_after: Option<&str>) -> Duration {
    match retry_after.and_then(|s| s.parse::<u64>().ok()) {
        Some(seconds) => Duration::from_secs(seconds.max(5)),
        None => Duration::from_secs(10u64.saturating_mul(1u64 << attempt.min(4)).min(120)),
    }
}

/// Would a request to `url` carry a Safe API key right now?
///
/// Asked at REPORTING time, so a quota refusal can say which of the two
/// situations it is. Never returns the credential or its fingerprint.
pub fn credential_attached(http: &impl CredentialSource, url: &str) -> bool {
    RequestIdentity::from_source(url, http).is_ok_and(|i| i.token.is_some())
}

pub async fn get(http: &impl CredentialSource, url: &str) -> Result<Answer, String> {
    let identity = RequestIdentity::from_source(url, http)?;
    get_with_identity(&identity, url).await
}

/// A read that decides whether something was written: never served from an
/// answer cached before that write. A rate-limit cooldown and a parked
/// monthly quota are still honoured, so this never hammers the service.
pub async fn get_fresh(http: &impl CredentialSource, url: &str) -> Result<Answer, String> {
    let identity = RequestIdentity::from_source(url, http)?;
    read_with_identity(&identity, url, true).await
}

/// A Safe-details read (`v1/safes/{safe}/`): a success is reused for
/// `SAFE_DETAILS_HOLD`, so status polling does not spend a call on the
/// threshold every time. Everything else is timed as `get`.
pub async fn get_safe_details(http: &impl CredentialSource, url: &str) -> Result<Answer, String> {
    let identity = RequestIdentity::from_source(url, http)?;
    read_held(&identity, url, false, SAFE_DETAILS_HOLD).await
}

async fn get_with_identity(identity: &RequestIdentity, url: &str) -> Result<Answer, String> {
    read_with_identity(identity, url, false).await
}

/// How long an ordinary successful answer is reused.
/// Test-only: a loopback listener for a stand-in Safe service, with nothing cached for its
/// origin. The OS can hand a test a port an earlier test just used, and the read cache and the
/// monthly-quota stops are process-wide and keyed by URL: without this, a new server could be
/// answered by the earlier one's cached reply (#326).
#[cfg(all(test, feature = "write"))]
pub(crate) async fn loopback_service() -> (tokio::net::TcpListener, String) {
    loopback_service_at("127.0.0.1:0").await
}

#[cfg(all(test, feature = "write"))]
async fn loopback_service_at(addr: &str) -> (tokio::net::TcpListener, String) {
    let listener = tokio::net::TcpListener::bind(addr).await.unwrap();
    let host = format!("http://{}", listener.local_addr().unwrap());
    forget_cached_reads_for(&host);
    (listener, host)
}

const ANSWER_HOLD: Duration = Duration::from_secs(10);

async fn read_with_identity(
    identity: &RequestIdentity,
    url: &str,
    fresh: bool,
) -> Result<Answer, String> {
    read_held(identity, url, fresh, ANSWER_HOLD).await
}

async fn read_held(
    identity: &RequestIdentity,
    url: &str,
    fresh: bool,
    hold: Duration,
) -> Result<Answer, String> {
    let origin = identity.quota_key();
    if let Some(answer) = quota_answer(&origin) {
        return Ok(answer);
    }
    let slot = {
        let mut reads = READS.lock().map_err(|_| "Safe status cache unavailable")?;
        // Only evict unused entries; active readers continue to share a slot.
        if reads.len() >= 512 {
            reads.retain(|_, slot| Arc::strong_count(slot) > 1);
        }
        reads.entry(identity.key(url)).or_default().clone()
    };
    let mut entry = slot.lock().await;
    if let Some(answer) = quota_answer(&origin) {
        return Ok(answer);
    }
    if (entry.parked || entry.until.is_some_and(|until| Instant::now() < until))
        && (!fresh || entry.limited > 0)
        && let Some(answer) = &entry.answer
    {
        return answer.clone();
    }
    let mut ttl = Duration::from_secs(5);
    let answer = match send::<serde_json::Value>(identity, url, None).await {
        Ok(response) => {
            let status = response.answer.status;
            // Safe documents this header as seconds until monthly reset,
            // not a Unix timestamp. Unknown reset parks reads for this process.
            let reset = response.reset;
            if status == 429 {
                ttl = cooldown(entry.limited, response.retry_after.as_deref());
                entry.limited = entry.limited.saturating_add(1);
            } else {
                entry.limited = 0;
                if (200..300).contains(&status) {
                    ttl = hold;
                }
            }
            let answer = response.answer;
            observe_quota_for(&origin, status, &answer.body, reset);
            Ok(answer)
        }
        Err(error) => Err(error),
    };
    entry.until = Instant::now().checked_add(ttl);
    entry.parked = entry.until.is_none();
    entry.answer = Some(answer.clone());
    answer
}

/// Never retry a write automatically: a transport failure may follow acceptance.
pub async fn post<T: serde::Serialize + ?Sized>(
    http: &impl CredentialSource,
    url: &str,
    body: &T,
) -> Result<Answer, String> {
    let identity = RequestIdentity::from_source(url, http)?;
    post_with_identity(&identity, url, body).await
}

async fn post_with_identity<T: serde::Serialize + ?Sized>(
    identity: &RequestIdentity,
    url: &str,
    body: &T,
) -> Result<Answer, String> {
    let key = identity.quota_key();
    if let Some(answer) = quota_answer(&key) {
        return Ok(answer);
    }
    let response = send(identity, url, Some(body)).await?;
    observe_quota_for(
        &key,
        response.answer.status,
        &response.answer.body,
        response.reset,
    );
    Ok(response.answer)
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};

    /// A stand-in service answering every request with `status`.
    #[cfg(feature = "write")]
    fn serve(listener: tokio::net::TcpListener, status: u16) -> tokio::task::JoinHandle<()> {
        tokio::spawn(async move {
            let app = axum::Router::new().fallback(move || async move {
                (axum::http::StatusCode::from_u16(status).unwrap(), "{}")
            });
            axum::serve(listener, app).await.unwrap()
        })
    }

    /// #326: a test server on a port an earlier test used starts with nothing cached for it.
    /// Without the reset, the earlier server's cached failure answers the new one.
    #[cfg(feature = "write")]
    #[tokio::test]
    async fn a_reused_loopback_port_never_answers_from_the_earlier_servers_cache() {
        let dir = tempfile::tempdir().unwrap();
        let client = Client::for_state(dir.path());
        let (first, host) = loopback_service().await;
        let addr = host.trim_start_matches("http://").to_owned();
        let url = format!("{host}/api/v1/safes/x/");
        let earlier = serve(first, 500);
        assert_eq!(get(&client, &url).await.unwrap().status, 500);
        earlier.abort();
        let _ = earlier.await;
        // The same port again, now answering 200: a bare rebind still reads the cached 500.
        let bare = tokio::net::TcpListener::bind(&addr).await.unwrap();
        let task = serve(bare, 200);
        assert_eq!(
            get(&client, &url).await.unwrap().status,
            500,
            "the cache outlives the server"
        );
        task.abort();
        let _ = task.await;
        // Through the helper: a fresh origin, the real answer.
        let (again, same) = loopback_service_at(&addr).await;
        assert_eq!(same, host);
        let task = serve(again, 200);
        assert_eq!(get(&client, &url).await.unwrap().status, 200);
        task.abort();
    }

    /// A Safe the service has not indexed yet is a wait with its own code, not one of the four outages.
    #[test]
    fn a_safe_the_service_has_not_indexed_is_typed_as_a_wait() {
        let safe = alloy::primitives::Address::repeat_byte(0x11);
        for why in [
            format!(
                "{NOT_INDEXED_PREFIX}{safe} yet, so whether the operator is a registered proposer \
                 for it cannot be answered — this is a WAIT, not a no"
            ),
            format!("{NOT_INDEXED_PREFIX}this Safe yet — a wait, not a refusal: body"),
        ] {
            assert_eq!(service_fault_code(&why), Some("not_indexed"), "{why}");
        }
        // The producers use the shared prefix.
        for src in [
            include_str!("evidence.rs"),
            include_str!("runner.rs"),
            include_str!("propose.rs"),
        ] {
            assert!(
                !src.contains("\"the tx-service has not indexed"),
                "a producer spells the prefix itself"
            );
        }
    }

    /// Every Safe-service failure this crate produces classifies to one of the four codes, and nothing else does.
    #[test]
    fn every_service_failure_carries_a_typed_code() {
        use crate::onboard::{propose, proposer};
        let code = |p: proposer::DelegatePresence| match p {
            proposer::DelegatePresence::Unasked(why) => service_fault_code(&why),
            other => panic!("{other:?}"),
        };
        assert_eq!(
            code(proposer::classify_delegate_list(429, "slow down")),
            Some("rate_limited")
        );
        assert_eq!(
            code(proposer::classify_delegate_list(
                429,
                "Monthly quota exceeded"
            )),
            Some("monthly_quota")
        );
        assert_eq!(
            code(proposer::classify_delegate_list(503, "down")),
            Some("service_error")
        );
        assert_eq!(
            service_fault_code(&format!("{UNREACHABLE_PREFIX}connection refused")),
            Some("unreachable")
        );
        let lookup = |s, b| match propose::classify_safe_lookup(s, b) {
            propose::SafeIndexing::Unasked(why) => service_fault_code(&why),
            other => panic!("{other:?}"),
        };
        assert_eq!(lookup(429, "slow down"), Some("rate_limited"));
        assert_eq!(lookup(502, "bad gateway"), Some("service_error"));
        for not_service in [
            "the receipt for Proposer could not be read",
            "no tx-service slug has been measured for chain 999",
            "Proposer was never evaluated",
        ] {
            assert_eq!(service_fault_code(not_service), None, "{not_service}");
        }
        // The code survives a wrap in another sentence.
        assert_eq!(
            service_fault_code(&format!(
                "whether the tx-service knows about 0x11 could not be determined, so proposer \
                 registration is NOT being attempted: {RATE_LIMIT_REASON}"
            )),
            Some("rate_limited")
        );
        assert_eq!(
            service_fault_code(&format!(
                "the proposer registration could not be delivered, so whether 0x22 is now a \
                 delegate of 0x11 is unknown (NOT 'it is not'): {MONTHLY_QUOTA_REASON}"
            )),
            Some("monthly_quota")
        );
        assert_eq!(
            service_fault_code(&format!(
                "Proposer could not be determined, so it is NOT being run: \
                 {SERVICE_ERROR_PREFIX}503 for the proposer list"
            )),
            Some("service_error")
        );
    }

    #[test]
    fn rate_limit_guidance_keeps_all_service_outcomes_unknown() {
        use crate::onboard::{propose, proposer};
        for (body, reason) in [
            ("slow down", RATE_LIMIT_REASON),
            ("Monthly quota exceeded", MONTHLY_QUOTA_REASON),
        ] {
            assert_eq!(
                proposer::classify_registration(429, body),
                proposer::ProposerRegistration::Unreachable(reason.into())
            );
            assert_eq!(
                proposer::classify_delegate_list(429, body),
                proposer::DelegatePresence::Unasked(reason.into())
            );
            assert!(
                matches!(propose::classify_safe_lookup(429, body), propose::SafeIndexing::Unasked(text) if text == reason)
            );
            assert!(
                matches!(propose::classify_proposal(429, body), propose::ProposalOutcome::Unreachable(text) if text == reason)
            );
            assert!(reason.contains("https://developer.safe.global/api-keys"));
            assert!(reason.contains("Settings → Wallet → Safe API key"));
        }
    }

    #[test]
    fn managed_safe_service_identity_is_scoped_reloaded_and_origin_bound() {
        use super::super::service_credentials::{Edit, save};
        let a = tempfile::tempdir().unwrap();
        let b = tempfile::tempdir().unwrap();
        let client = Client::for_state(a.path());
        let other = Client::for_state(b.path());
        let url = "https://api.safe.global/queue/api/v1/delegates";
        let first = save(
            a.path(),
            Edit::Set {
                revision: "absent".into(),
                origin: "https://api.safe.global".into(),
                api_key: "DISPOSABLE-A".into(),
            },
        )
        .unwrap();
        let identity = RequestIdentity::from_source(url, &client).unwrap();
        assert_eq!(identity.token.as_deref(), Some("DISPOSABLE-A"));
        assert!(
            RequestIdentity::from_source(url, &other)
                .unwrap()
                .token
                .is_none()
        );
        assert!(RequestIdentity::from_source("https://other.example/", &client).is_err());
        let second = save(
            a.path(),
            Edit::Set {
                revision: first.revision,
                origin: "https://api.safe.global".into(),
                api_key: "DISPOSABLE-B".into(),
            },
        )
        .unwrap();
        let rotated = RequestIdentity::from_source(url, &client).unwrap();
        assert_eq!(rotated.token.as_deref(), Some("DISPOSABLE-B"));
        assert_ne!(identity.quota_key(), rotated.quota_key());
        assert_eq!(
            identity.token.as_deref(),
            Some("DISPOSABLE-A"),
            "in-flight snapshot remains immutable"
        );
        save(
            a.path(),
            Edit::Remove {
                revision: second.revision,
            },
        )
        .unwrap();
        assert!(
            RequestIdentity::from_source(url, &client)
                .unwrap()
                .token
                .is_none()
        );
        assert!(
            !super::super::service_credentials::overview(b.path())
                .unwrap()
                .configured
        );
    }

    // All credentials in these tests are disposable literals. No environment
    // mutation: every request gets an explicit, immutable configuration snapshot.
    fn token_file(value: &str) -> tempfile::NamedTempFile {
        use std::io::Write;
        let mut file = tempfile::NamedTempFile::new().unwrap();
        file.write_all(value.as_bytes()).unwrap();
        file
    }

    fn identity(url: &str, file: &tempfile::NamedTempFile) -> RequestIdentity {
        let origin = reqwest::Url::parse(url)
            .unwrap()
            .origin()
            .ascii_serialization();
        RequestIdentity::load(url, Some(file.path()), Some(&origin)).unwrap()
    }

    async fn read_request(
        stream: tokio::net::TcpStream,
    ) -> (BufReader<tokio::net::TcpStream>, String) {
        let mut stream = BufReader::new(stream);
        let mut request = String::new();
        let mut length = 0;
        loop {
            let mut line = String::new();
            if stream.read_line(&mut line).await.unwrap() == 0 {
                break;
            }
            if let Some(value) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                length = value.trim().parse().unwrap();
            }
            request.push_str(&line);
            if line == "\r\n" {
                break;
            }
        }
        let mut body = vec![0; length];
        stream.read_exact(&mut body).await.unwrap();
        request.push_str(&String::from_utf8(body).unwrap());
        (stream, request)
    }

    async fn reply(
        stream: &mut BufReader<tokio::net::TcpStream>,
        status: &str,
        body: &str,
        headers: &str,
    ) {
        let response = format!(
            "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n{headers}\r\n{body}",
            body.len()
        );
        stream
            .get_mut()
            .write_all(response.as_bytes())
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn managed_key_rotation_applies_to_next_real_transport_request() {
        use super::super::service_credentials::{Edit, save};
        let state = tempfile::tempdir().unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let origin = format!("http://{}", listener.local_addr().unwrap());
        let url = format!("{origin}/managed");
        let server = tokio::spawn(async move {
            for expected in [Some("DISPOSABLE-A"), Some("DISPOSABLE-B"), None] {
                let (stream, _) = listener.accept().await.unwrap();
                let (mut stream, request) = read_request(stream).await;
                match expected {
                    Some(value) => assert!(request.to_lowercase().contains(&format!(
                        "authorization: bearer {}\r\n",
                        value.to_lowercase()
                    ))),
                    None => assert!(!request.to_lowercase().contains("authorization:")),
                }
                reply(&mut stream, "200 OK", "{}", "").await;
            }
        });
        let client = Client::for_state(state.path());
        let mut revision = "absent".to_string();
        for token in ["DISPOSABLE-A", "DISPOSABLE-B"] {
            let saved = save(
                state.path(),
                Edit::Set {
                    revision,
                    origin: origin.clone(),
                    api_key: token.into(),
                },
            )
            .unwrap();
            revision = saved.revision;
            assert_eq!(get(&client, &url).await.unwrap().status, 200);
        }
        save(state.path(), Edit::Remove { revision }).unwrap();
        assert_eq!(
            post(&client, &url, &serde_json::json!({}))
                .await
                .unwrap()
                .status,
            200
        );
        server.await.unwrap();
    }

    #[test]
    fn external_credentials_override_managed_settings_in_isolated_process() {
        let state = tempfile::tempdir().unwrap();
        super::super::service_credentials::save(
            state.path(),
            super::super::service_credentials::Edit::Set {
                revision: "absent".into(),
                origin: "https://api.safe.global".into(),
                api_key: "DISPOSABLE-MANAGED".into(),
            },
        )
        .unwrap();
        let file = token_file("DISPOSABLE-EXTERNAL");
        let outcome = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "onboard::service_reads::tests::external_credential_probe",
                "--ignored",
            ])
            .env("ORBIT_TEST_CREDENTIAL_STATE", state.path())
            .env(TOKEN_FILE_ENV, file.path())
            .env(ORIGIN_ENV, "https://api.safe.global")
            .output()
            .unwrap();
        assert!(
            outcome.status.success(),
            "isolated external configuration check failed"
        );
        assert_eq!(
            std::fs::read_to_string(file.path()).unwrap(),
            "DISPOSABLE-EXTERNAL"
        );
    }

    #[test]
    #[ignore = "invoked in isolated process by external_credentials_override_managed_settings_in_isolated_process"]
    fn external_credential_probe() {
        let state =
            std::path::PathBuf::from(std::env::var_os("ORBIT_TEST_CREDENTIAL_STATE").unwrap());
        let overview = super::super::service_credentials::overview(&state).unwrap();
        assert_eq!(overview.source, "environment");
        assert!(!overview.editable);
        assert!(
            super::super::service_credentials::save(
                &state,
                super::super::service_credentials::Edit::Remove {
                    revision: overview.revision
                }
            )
            .is_err()
        );
        let identity =
            RequestIdentity::from_source("https://api.safe.global/", &Client::for_state(&state))
                .unwrap();
        assert_eq!(identity.token.as_deref(), Some("DISPOSABLE-EXTERNAL"));
    }

    #[test]
    fn credential_configuration_requires_private_file_and_exact_origin() {
        let file = token_file("test-safe-credential\n");
        assert!(
            RequestIdentity::load(
                "https://api.safe.global/tx-service/base/",
                Some(file.path()),
                Some("https://api.safe.global")
            )
            .is_ok()
        );
        for origin in [
            "http://api.safe.global",
            "https://evil.invalid",
            "https://api.safe.global:444",
            "https://api.safe.global/path",
            "https://user@api.safe.global",
            "https://api.safe.global?x=1",
            "https://api.safe.global#x",
            "",
        ] {
            assert!(
                RequestIdentity::load(
                    "https://api.safe.global/path",
                    Some(file.path()),
                    Some(origin)
                )
                .is_err(),
                "accepted {origin}"
            );
        }
        assert!(RequestIdentity::load("https://api.safe.global", Some(file.path()), None).is_err());
        assert!(
            RequestIdentity::load(
                "https://api.safe.global",
                None,
                Some("https://api.safe.global")
            )
            .is_err()
        );
        assert!(RequestIdentity::load("https://api.safe.global", None, None).is_ok());
        assert!(
            RequestIdentity::load(
                "http://127.0.0.1:1234/path",
                Some(file.path()),
                Some("http://127.0.0.1:1234")
            )
            .is_ok()
        );
        for value in ["", "   ", "first\nsecond", "first second", "nonascii-é"] {
            assert!(read_private_token(token_file(value).path()).is_err());
        }
        assert!(read_private_token(token_file(&"a".repeat(4097)).path()).is_err());
        #[cfg(unix)]
        {
            use std::os::unix::fs::{PermissionsExt, symlink};
            std::fs::set_permissions(file.path(), std::fs::Permissions::from_mode(0o644)).unwrap();
            assert!(read_private_token(file.path()).is_err());
            std::fs::set_permissions(file.path(), std::fs::Permissions::from_mode(0o600)).unwrap();
            let dir = tempfile::tempdir().unwrap();
            let link = dir.path().join("link");
            symlink(file.path(), &link).unwrap();
            assert!(read_private_token(&link).is_err());
            assert!(read_private_token(dir.path()).is_err());
        }
    }

    #[tokio::test]
    async fn get_and_post_use_bearer_and_never_return_an_echoed_token() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/", listener.local_addr().unwrap());
        let file = token_file("disposable-safe-token");
        let identity = identity(&url, &file);
        let server = tokio::spawn(async move {
            for method in ["GET", "POST"] {
                let (stream, _) = listener.accept().await.unwrap();
                let (mut stream, request) = read_request(stream).await;
                assert!(request.starts_with(method));
                assert!(
                    request
                        .to_ascii_lowercase()
                        .contains("authorization: bearer disposable-safe-token\r\n")
                );
                if method == "POST" {
                    assert!(request.ends_with("{\"safe\":\"fixture\"}"));
                }
                reply(&mut stream, "200 OK", "disposable-safe-token", "").await;
            }
        });
        for result in [
            get_with_identity(&identity, &url).await,
            post_with_identity(&identity, &url, &serde_json::json!({"safe":"fixture"})).await,
        ] {
            let result = result.unwrap();
            assert_eq!(result.status, 200);
            assert_eq!(result.body, "[redacted Safe service credential]");
        }
        server.await.unwrap();
    }

    /// A read deciding whether a write landed is never answered from an older cache, yet still honours a 429 cooldown.
    #[tokio::test]
    async fn fresh_reads_skip_a_cached_answer_but_not_a_rate_limit_cooldown() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/fresh-read", listener.local_addr().unwrap());
        let anonymous = RequestIdentity::load(&url, None, None).unwrap();
        let server = tokio::spawn(async move {
            for status in ["404 Not Found", "200 OK", "429 Too Many Requests"] {
                let (stream, _) = listener.accept().await.unwrap();
                let (mut stream, _) = read_request(stream).await;
                reply(&mut stream, status, "{}", "").await;
            }
        });
        assert_eq!(
            get_with_identity(&anonymous, &url).await.unwrap().status,
            404
        );
        // The ordinary read is served from its cache...
        assert_eq!(
            get_with_identity(&anonymous, &url).await.unwrap().status,
            404
        );
        // ...a fresh read is not.
        assert_eq!(
            read_with_identity(&anonymous, &url, true)
                .await
                .unwrap()
                .status,
            200
        );
        assert_eq!(
            read_with_identity(&anonymous, &url, true)
                .await
                .unwrap()
                .status,
            429
        );
        // Inside the cooldown even a fresh read sends nothing.
        assert_eq!(
            read_with_identity(&anonymous, &url, true)
                .await
                .unwrap()
                .status,
            429
        );
        server.await.unwrap();
    }

    #[tokio::test]
    async fn redirect_and_cross_origin_reuse_are_refused_without_forwarding() {
        let source = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let destination = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/", source.local_addr().unwrap());
        let target = format!("http://{}/", destination.local_addr().unwrap());
        let file = token_file("redirect-fixture-token");
        let identity = identity(&url, &file);
        let location = format!("Location: {target}\r\n");
        let server = tokio::spawn(async move {
            for _ in 0..2 {
                let (stream, _) = source.accept().await.unwrap();
                let (mut stream, _) = read_request(stream).await;
                reply(&mut stream, "307 Temporary Redirect", "", &location).await;
            }
        });
        assert!(
            get_with_identity(&identity, &url)
                .await
                .err()
                .unwrap()
                .contains("redirect refused")
        );
        assert!(
            post_with_identity(&identity, &url, &serde_json::json!({}))
                .await
                .err()
                .unwrap()
                .contains("redirect refused")
        );
        assert!(
            send::<serde_json::Value>(&identity, &target, None)
                .await
                .is_err()
        );
        assert!(
            tokio::time::timeout(Duration::from_millis(50), destination.accept())
                .await
                .is_err()
        );
        server.await.unwrap();
    }

    #[tokio::test]
    async fn authentication_failure_is_actionable_and_not_retried_anonymously() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/", listener.local_addr().unwrap());
        let file = token_file("auth-fixture-token");
        let identity = identity(&url, &file);
        let server = tokio::spawn(async move {
            for status in ["401 Unauthorized", "403 Forbidden"] {
                let (stream, _) = listener.accept().await.unwrap();
                let (mut stream, request) = read_request(stream).await;
                assert!(
                    request
                        .to_ascii_lowercase()
                        .contains("authorization: bearer auth-fixture-token")
                );
                reply(
                    &mut stream,
                    status,
                    "auth-fixture-token should not escape",
                    "",
                )
                .await;
            }
            assert!(
                tokio::time::timeout(Duration::from_millis(50), listener.accept())
                    .await
                    .is_err()
            );
        });
        for result in [
            get_with_identity(&identity, &url).await,
            post_with_identity(&identity, &url, &serde_json::json!({})).await,
        ] {
            let result = result.unwrap();
            assert!(result.body.contains("authentication was rejected"));
            assert!(!result.body.contains("auth-fixture-token"));
        }
        server.await.unwrap();
    }

    #[tokio::test]
    async fn anonymous_monthly_stop_does_not_poison_authenticated_identity_and_writes_park() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/", listener.local_addr().unwrap());
        let anonymous = RequestIdentity::load(&url, None, None).unwrap();
        let first_file = token_file("first-identity");
        let first = identity(&url, &first_file);
        let second_file = token_file("second-identity");
        let second = identity(&url, &second_file);
        let server = tokio::spawn(async move {
            for credential in [None, Some("first-identity"), Some("second-identity")] {
                let (stream, _) = listener.accept().await.unwrap();
                let (mut stream, request) = read_request(stream).await;
                if let Some(credential) = credential {
                    assert!(
                        request
                            .to_ascii_lowercase()
                            .contains(&format!("authorization: bearer {credential}"))
                    );
                } else {
                    assert!(!request.to_ascii_lowercase().contains("authorization:"));
                }
                if credential == Some("second-identity") {
                    reply(&mut stream, "200 OK", "{}", "").await;
                } else {
                    reply(
                        &mut stream,
                        "429 Too Many Requests",
                        "Monthly quota exceeded",
                        "X-RateLimit-Reset: 7200\r\n",
                    )
                    .await;
                }
            }
            assert!(
                tokio::time::timeout(Duration::from_millis(50), listener.accept())
                    .await
                    .is_err()
            );
        });
        assert_eq!(
            get_with_identity(&anonymous, &url).await.unwrap().status,
            429
        );
        assert_eq!(
            post_with_identity(&first, &url, &serde_json::json!({}))
                .await
                .unwrap()
                .status,
            429
        );
        assert_eq!(get_with_identity(&second, &url).await.unwrap().status, 200);
        assert_eq!(
            get_with_identity(&first, &format!("{url}other"))
                .await
                .unwrap()
                .status,
            429
        );
        assert_eq!(
            post_with_identity(&first, &format!("{url}write"), &serde_json::json!({}))
                .await
                .unwrap()
                .status,
            429
        );
        assert_eq!(
            get_with_identity(&anonymous, &format!("{url}other"))
                .await
                .unwrap()
                .status,
            429
        );
        assert!(quota_answer(&second.quota_key()).is_none());
        server.await.unwrap();
    }

    #[tokio::test]
    async fn failed_post_is_not_retried_and_response_size_is_bounded() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/", listener.local_addr().unwrap());
        let anonymous = RequestIdentity::load(&url, None, None).unwrap();
        let server = tokio::spawn(async move {
            let (stream, _) = listener.accept().await.unwrap();
            let (stream, _) = read_request(stream).await;
            drop(stream); // A write might already have been accepted at this point.
            let (stream, _) = listener.accept().await.unwrap();
            let (mut stream, request) = read_request(stream).await;
            assert!(
                request.starts_with("GET"),
                "must not silently retry the POST"
            );
            // Header alone is insufficient: the bounded chunk reader enforces it.
            reply(
                &mut stream,
                "200 OK",
                &"x".repeat(MAX_RESPONSE_BYTES + 1),
                "",
            )
            .await;
        });
        assert!(
            post_with_identity(&anonymous, &url, &serde_json::json!({}))
                .await
                .err()
                .unwrap()
                .contains("unconfirmed")
        );
        assert!(
            get_with_identity(&anonymous, &url)
                .await
                .err()
                .unwrap()
                .contains("exceeded")
        );
        server.await.unwrap();
    }
    #[test]
    fn cooldown_is_bounded_and_honors_retry_after() {
        assert_eq!(cooldown(0, None).as_secs(), 10);
        assert_eq!(cooldown(1, None).as_secs(), 20);
        assert_eq!(cooldown(100, None).as_secs(), 120);
        assert_eq!(cooldown(0, Some("42")).as_secs(), 42);
        assert_eq!(cooldown(0, Some("7200")).as_secs(), 7200);
        assert_eq!(cooldown(0, Some("0")).as_secs(), 5);
    }
    #[tokio::test]
    async fn monthly_quota_stops_other_paths_until_reset_without_live_service_calls() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let count = Arc::new(AtomicUsize::new(0));
        let calls = count.clone();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let origin = format!("http://{}", listener.local_addr().unwrap());
        let server = tokio::spawn(async move {
            loop {
                let (mut stream, _) = listener.accept().await.unwrap();
                let mut request = [0; 4096];
                let read = stream.read(&mut request).await.unwrap();
                assert!(
                    read > 0,
                    "request arrived before returning the quota response"
                );
                calls.fetch_add(1, Ordering::SeqCst);
                let body = r#"{"detail":"Monthly quota exceeded"}"#;
                let response = format!(
                    "HTTP/1.1 429 Too Many Requests\r\nX-RateLimit-Reset: 7200\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                stream.write_all(response.as_bytes()).await.unwrap();
            }
        });
        let http = reqwest::Client::new();
        let first = get(&http, &format!("{origin}/delegates")).await.unwrap();
        assert!(monthly_quota_exceeded(first.status, &first.body));
        let second = get(&http, &format!("{origin}/safes")).await.unwrap();
        assert!(monthly_quota_exceeded(second.status, &second.body));
        assert_eq!(count.load(Ordering::SeqCst), 1);
        assert!(
            MONTHLY.lock().unwrap()[&origin]
                .until
                .unwrap()
                .duration_since(Instant::now())
                .as_secs()
                > 7000
        );
        MONTHLY.lock().unwrap().get_mut(&origin).unwrap().until = Some(Instant::now());
        get(&http, &format!("{origin}/after-reset")).await.unwrap();
        assert_eq!(count.load(Ordering::SeqCst), 2);
        MONTHLY.lock().unwrap().get_mut(&origin).unwrap().until = None;
        assert!(quota_answer(&origin).is_some());
        assert!(!monthly_quota_exceeded(503, &first.body));
        assert!(!monthly_quota_exceeded(429, "Too many requests"));
        MONTHLY.lock().unwrap().remove(&origin);
        server.abort();
    }

    #[tokio::test]
    async fn overlapping_reads_share_result_and_429_never_reuses_success() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
        let count = Arc::new(AtomicUsize::new(0));
        let calls = count.clone();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/", listener.local_addr().unwrap());
        // Uses Tokio directly so the test also runs in read-only builds, where Axum is compiled out.
        let server = tokio::spawn(async move {
            loop {
                let (stream, _) = listener.accept().await.unwrap();
                let mut stream = BufReader::new(stream);
                loop {
                    let mut line = String::new();
                    if stream.read_line(&mut line).await.unwrap() == 0 || line == "\r\n" {
                        break;
                    }
                }
                let status = if calls.fetch_add(1, Ordering::SeqCst) == 1 {
                    "429 Too Many Requests"
                } else {
                    "200 OK"
                };
                let body = "{\"results\":[{}]}";
                let response = format!(
                    "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                stream
                    .get_mut()
                    .write_all(response.as_bytes())
                    .await
                    .unwrap();
            }
        });
        let http = reqwest::Client::new();
        let (a, b, c) = tokio::join!(get(&http, &url), get(&http, &url), get(&http, &url));
        assert_eq!(
            (a.unwrap().status, b.unwrap().status, c.unwrap().status),
            (200, 200, 200)
        );
        assert_eq!(count.load(Ordering::SeqCst), 1);
        let slot = READS.lock().unwrap()[&url].clone();
        slot.lock().await.until = None;
        assert_eq!(get(&http, &url).await.unwrap().status, 429);
        assert_eq!(get(&http, &url).await.unwrap().status, 429);
        assert_eq!(count.load(Ordering::SeqCst), 2);
        slot.lock().await.until = None;
        assert_eq!(get(&http, &url).await.unwrap().status, 200);
        server.abort();
    }

    /// Safe details are held for two minutes on success only, and any Safe
    /// transaction Orbit sends or sees executed drops them on every identity.
    #[tokio::test]
    async fn safe_details_are_held_and_orbits_own_owner_changes_drop_them() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
        let count = Arc::new(AtomicUsize::new(0));
        let calls = count.clone();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let host = format!("http://{}", listener.local_addr().unwrap());
        let server = tokio::spawn(async move {
            loop {
                let (stream, _) = listener.accept().await.unwrap();
                let mut stream = BufReader::new(stream);
                let mut first = String::new();
                loop {
                    let mut line = String::new();
                    if stream.read_line(&mut line).await.unwrap() == 0 || line == "\r\n" {
                        break;
                    }
                    if first.is_empty() {
                        first = line;
                    }
                }
                calls.fetch_add(1, Ordering::SeqCst);
                let status = if first.contains("/safes/0x2222") {
                    "404 Not Found"
                } else {
                    "200 OK"
                };
                let body = "{\"threshold\":1}";
                let response = format!(
                    "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                stream
                    .get_mut()
                    .write_all(response.as_bytes())
                    .await
                    .unwrap();
            }
        });
        let http = reqwest::Client::new();
        let safe = alloy::primitives::Address::repeat_byte(0x11);
        let other = alloy::primitives::Address::repeat_byte(0x33);
        let url = format!("{host}/tx-service/base/api/v1/safes/{safe}/");
        let other_url = format!("{host}/tx-service/base/api/v1/safes/{other}/");
        let held = |url: &str| {
            let slot = READS.lock().unwrap()[url].clone();
            let until = slot.try_lock().unwrap().until.unwrap();
            until.saturating_duration_since(Instant::now())
        };

        assert_eq!(get_safe_details(&http, &url).await.unwrap().status, 200);
        assert_eq!(get_safe_details(&http, &url).await.unwrap().status, 200);
        assert_eq!(
            count.load(Ordering::SeqCst),
            1,
            "the second read is served from the hold"
        );
        assert!(held(&url) > Duration::from_secs(100));

        // A Safe the service does not know yet is asked again soon.
        let missing = alloy::primitives::Address::repeat_byte(0x22);
        let missing_url = format!("{host}/tx-service/base/api/v1/safes/{missing}/");
        assert_eq!(
            get_safe_details(&http, &missing_url).await.unwrap().status,
            404
        );
        assert!(held(&missing_url) <= Duration::from_secs(5));

        // The same details held under a credential are dropped too.
        let credentialed = format!("{url}#credential:test");
        let slot = READS.lock().unwrap()[&url].clone();
        READS.lock().unwrap().insert(credentialed.clone(), slot);
        assert_eq!(
            get_safe_details(&http, &other_url).await.unwrap().status,
            200
        );
        let before = count.load(Ordering::SeqCst);

        forget_safe_details(safe);
        {
            let reads = READS.lock().unwrap();
            assert!(!reads.contains_key(&url) && !reads.contains_key(&credentialed));
            assert!(
                reads.contains_key(&other_url),
                "another Safe keeps its answer"
            );
        }
        assert_eq!(get_safe_details(&http, &url).await.unwrap().status, 200);
        assert_eq!(
            count.load(Ordering::SeqCst),
            before + 1,
            "the next read asks the service"
        );
        server.abort();
    }
}

#[cfg(test)]
mod independent_review {
    use super::*;
    #[test]
    fn captured_identity_survives_private_file_rotation_without_cache_collision() {
        use std::io::Write;
        let mut f = tempfile::NamedTempFile::new().unwrap();
        f.write_all(b"disposable-first").unwrap();
        let url = "http://127.0.0.1:19001/review";
        let old =
            RequestIdentity::load(url, Some(f.path()), Some("http://127.0.0.1:19001")).unwrap();
        std::fs::write(f.path(), b"disposable-second").unwrap();
        let new =
            RequestIdentity::load(url, Some(f.path()), Some("http://127.0.0.1:19001")).unwrap();
        assert_ne!(old.key(url), new.key(url));
        observe_quota_for(&old.quota_key(), 429, "Monthly quota exceeded", Some(60));
        assert!(quota_answer(&old.quota_key()).is_some());
        assert!(quota_answer(&new.quota_key()).is_none());
        assert!(old.redact("disposable-first".into()).contains("redacted"));
    }
    #[test]
    fn endpoint_credentials_and_named_loopback_are_rejected_without_path_leaks() {
        use std::io::Write;
        let mut f = tempfile::NamedTempFile::new().unwrap();
        f.write_all(b"disposable-review").unwrap();
        for (url, origin) in [
            (
                "https://user:pass@api.safe.global/x",
                "https://api.safe.global",
            ),
            (
                "https://api.safe.global/x#secret",
                "https://api.safe.global",
            ),
            ("http://localhost:19002/x", "http://localhost:19002"),
        ] {
            let err = RequestIdentity::load(url, Some(f.path()), Some(origin))
                .err()
                .unwrap();
            assert!(!err.contains("pass"));
            assert!(!err.contains(f.path().to_str().unwrap()));
        }
    }
    #[test]
    fn authenticated_non_json_errors_keep_only_fixed_classifications() {
        let id = RequestIdentity {
            origin: "https://api.safe.global".into(),
            token: Some("disposable-review".into()),
            fingerprint: None,
        };
        let encoded = "<error>disposable%2Dreview</error>";
        assert!(!id.response_body(500, encoded.into()).contains("disposable"));
        assert_eq!(
            id.response_body(429, format!("Monthly quota exceeded {encoded}")),
            "Monthly quota exceeded"
        );
        assert_eq!(
            id.response_body(400, format!("still not indexed {encoded}")),
            "Safe is still not indexed"
        );
        let echoed = r#"{"disposable\u002dreview":[{"nested":"disposable\u002dreview"}]}"#;
        let clean = id.response_body(400, echoed.into());
        assert!(!clean.contains("disposable"));
    }

    #[test]
    fn encoded_json_token_echo_must_be_redacted() {
        let id = RequestIdentity {
            origin: "https://api.safe.global".into(),
            token: Some("disposable-review".into()),
            fingerprint: None,
        };
        let echoed = r#"{"detail":"disposable\u002dreview"}"#;
        let returned = id.redact(echoed.into());
        let parsed: serde_json::Value = serde_json::from_str(&returned).unwrap();
        // An encoded echo must not retain the recoverable token.
        assert_ne!(parsed["detail"], "disposable-review");
    }
}
#[cfg(test)]
mod acceptance_e1_classifier {
    //! The service-fault classifier is a contains-match: a typed reason classifies even when wrapped
    //! in another sentence, and an unrelated failure falls through to `None`.
    use super::*;

    #[test]
    fn a_wrapped_typed_reason_still_classifies_on_every_marker() {
        let wrap = |r: &str| {
            format!("run_quick_setup stopped at proposer_set: {r} — check status before retrying.")
        };
        assert_eq!(
            service_fault_code(&wrap(RATE_LIMIT_REASON)),
            Some("rate_limited")
        );
        assert_eq!(
            service_fault_code(&wrap(MONTHLY_QUOTA_REASON)),
            Some("monthly_quota")
        );
        assert_eq!(
            service_fault_code(&wrap(&format!("{UNREACHABLE_PREFIX}connection refused"))),
            Some("unreachable")
        );
        assert_eq!(
            service_fault_code(&wrap(&format!(
                "{SERVICE_ERROR_PREFIX}503 Service Unavailable"
            ))),
            Some("service_error")
        );
        // Deeply nested (executor inside driver inside runner) still classifies.
        let deep = format!("driver: executor: {}", wrap(RATE_LIMIT_REASON));
        assert_eq!(service_fault_code(&deep), Some("rate_limited"));
    }

    #[test]
    fn an_unrelated_failure_reaches_the_generic_branch() {
        for other in [
            "the RPC did not return a simulation result",
            "operator wallet has insufficient gas",
            "user rejected the request",
            "econnreset while reading the module",
            "",
        ] {
            assert_eq!(service_fault_code(other), None, "must not type: {other}");
        }
    }

    #[test]
    fn the_bare_markers_classify_and_are_distinct() {
        // The two long reasons are different strings, so one never masks the other.
        assert_eq!(service_fault_code(RATE_LIMIT_REASON), Some("rate_limited"));
        assert_eq!(
            service_fault_code(MONTHLY_QUOTA_REASON),
            Some("monthly_quota")
        );
        assert_ne!(RATE_LIMIT_REASON, MONTHLY_QUOTA_REASON);
    }
}

#[cfg(test)]
mod fixtures_gate_tests {
    use super::*;

    /// A normal build refuses nothing here (its behaviour is unchanged). A test build
    /// (acceptance-fixtures) refuses a POST (the delegate registration, a proposal) or a keyed
    /// request to anything but loopback, before sending; a key-free read is a declared public read.
    #[test]
    fn a_test_build_never_sends_the_safe_service_a_signature_or_a_key() {
        let real = "https://api.safe.global/queue/api/v1/delegates/";
        let local = "http://127.0.0.1:8899/queue/api/v1/delegates/";
        let on = cfg!(feature = "acceptance-fixtures");
        assert_eq!(
            fixtures_refuses(real, true, false),
            on,
            "delegate or proposal POST"
        );
        assert_eq!(fixtures_refuses(real, false, true), on, "keyed read");
        assert!(!fixtures_refuses(real, false, false), "key-free read stays");
        for (post, keyed) in [(true, false), (false, true), (true, true)] {
            assert!(!fixtures_refuses(local, post, keyed), "loopback stand-in");
        }
        // Look-alikes are not loopback.
        assert_eq!(
            fixtures_refuses(
                "http://127.0.0.1.evil.example/queue/api/v1/delegates/",
                true,
                false
            ),
            on
        );
    }

    /// The refusal happens before any request: a test build's POST to the real service returns
    /// the plain reason with no connection made.
    #[cfg(feature = "acceptance-fixtures")]
    #[tokio::test]
    async fn a_test_build_post_to_the_real_service_is_refused_before_sending() {
        let identity = RequestIdentity {
            origin: "https://api.safe.global".into(),
            token: None,
            fingerprint: None,
        };
        let e = send(
            &identity,
            "https://api.safe.global/queue/api/v1/delegates/",
            Some(&serde_json::json!({})),
        )
        .await
        .err()
        .unwrap();
        assert_eq!(e, FIXTURES_TX_SERVICE_REFUSED);
    }
}
