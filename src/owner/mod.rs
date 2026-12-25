//! Owner endpoint: approvals the agent cannot reach, plus the console.
//! Confirmations and mandate activation happen only here (no MCP approve
//! tool). Console routes call the same `#[tool]` methods. Bind 127.0.0.1;
//! `/api` is bearer-gated; no CORS. Token is not the security boundary
//! for activation (EIP-191 is). Zero-friction browser guards sit on top.

/// The owner page's access-code step.
pub mod access_code_route;
pub mod activation;
#[cfg(feature = "write")]
pub mod activity_feed;
#[cfg(feature = "write")]
pub mod agent_state;
/// The ordered change plan.
pub mod change_plan;
pub mod checkout_drafts;
pub mod checkout_review;
/// The page's checkout steps (owner route, not a tool).
pub mod checkout_route;
pub mod console;
pub mod core_hype_top_up;
pub(crate) mod first_reading;
pub mod hyperliquid_signer;
pub mod module_last_good;
pub mod module_settings;
#[cfg(feature = "write")]
pub mod needs_not_carried_out;
#[cfg(feature = "write")]
pub mod needs_sources;
#[cfg(feature = "write")]
pub mod needs_you;
#[cfg(feature = "write")]
pub mod onchain_pause;
#[cfg(feature = "write")]
pub(crate) mod overview;
pub(crate) mod owner_pin_gate;
pub mod owner_signed;
mod page;
/// Pending changes from local records.
pub mod pending_changes;
pub mod permission_review;
#[cfg(feature = "write")]
pub mod plain_words;
#[cfg(feature = "write")]
pub(crate) mod portal_holdings;
pub mod portal_pairings;
mod portal_pairings_route;
#[cfg(feature = "write")]
mod portal_routes;
#[cfg(feature = "write")]
pub(crate) mod portal_snapshot;
pub(crate) mod proposal_records;
#[cfg(feature = "write")]
pub mod protection_status;
#[cfg(feature = "write")]
pub mod readiness;
#[cfg(feature = "write")]
pub mod renewal_route;
pub mod rows;
pub mod rpc_settings;
#[cfg(feature = "write")]
pub mod rules_read;
pub mod safe_settings;
pub mod stop_for_good;
#[cfg(feature = "write")]
pub mod stop_for_good_route;
pub mod subscription_checkout;
pub(crate) mod version_check;

use std::sync::Arc;

use axum::{
    Router,
    extract::{Path, Query, State},
    http::{HeaderMap, StatusCode},
    response::{Html, IntoResponse, Json},
    routing::{delete, get, post},
};

use crate::{
    error::{Error, Result},
    pipeline::PipelineCtx,
    policy::mandate::parse_mandate,
    safety::audit_log::AuditOutcome,
};

/// What the owner endpoint stands on.
///
/// Console routes call the same `#[tool]` methods the MCP surface serves, so production hands the
/// page the whole [`crate::tools::Service`]. `CeremonyOnly` is for fork E2E tests that build a
/// `PipelineCtx` by hand and only exercise the signature ceremonies: console routes then answer a
/// named 503 (`console_unavailable`). Production never constructs this variant.
pub enum Substrate {
    Orbit(crate::tools::Service),
    CeremonyOnly(Arc<std::sync::RwLock<PipelineCtx>>),
}

/// Zero-friction browser guards on top of the owner token: `hosts` are the
/// host names of the bound address.
#[derive(Clone, Debug)]
pub(crate) struct GuardConfig {
    pub(crate) hosts: Vec<String>,
}

/// `name:port`, lowercased, one trailing dot dropped from the name. `None`
/// for anything without an explicit port.
fn normalize_host(raw: &str) -> Option<String> {
    let raw = raw.trim();
    // `[v6]:port`, `[v6]`, `name:port` or `name`. The port is not part of the identity: rebinding
    // is about the name, and an SSH forward to another local port must keep working.
    let name = if let Some(rest) = raw.strip_prefix('[') {
        let (inside, after) = rest.split_once(']')?;
        if !(after.is_empty()
            || after
                .strip_prefix(':')
                .is_some_and(|p| p.bytes().all(|b| b.is_ascii_digit()) && !p.is_empty()))
        {
            return None;
        }
        return Some(format!("[{}]", inside.to_ascii_lowercase()));
    } else {
        match raw.rsplit_once(':') {
            Some((name, port)) => {
                if port.is_empty()
                    || !port.bytes().all(|b| b.is_ascii_digit())
                    || name.contains(':')
                {
                    return None;
                }
                name
            }
            None => raw,
        }
    };
    let name = name.strip_suffix('.').unwrap_or(name);
    if name.is_empty() || name.ends_with('.') {
        return None;
    }
    Some(name.to_ascii_lowercase())
}

/// Every host name that names the bound address: on loopback `127.0.0.1`, `localhost` and `[::1]`;
/// on a tailnet the configured IP and, when Tailscale reports one, its MagicDNS name. Any port.
pub(crate) fn guard_hosts(
    tailnet: bool,
    addr: std::net::IpAddr,
    magic_dns: Option<&str>,
) -> Vec<String> {
    let names: Vec<String> = if tailnet {
        let mut v = vec![addr.to_string()];
        if let Some(name) = magic_dns {
            v.push(name.to_string());
        }
        v
    } else {
        vec!["127.0.0.1".into(), "localhost".into(), "[::1]".into()]
    };
    names.iter().filter_map(|n| normalize_host(n)).collect()
}

/// This machine's MagicDNS name, from `tailscale status --json` (`Self.DNSName`).
pub(crate) fn magic_dns_name(status_json: &str) -> Option<String> {
    let v: serde_json::Value = serde_json::from_str(status_json).ok()?;
    let name = v.get("Self")?.get("DNSName")?.as_str()?.trim();
    let name = name.strip_suffix('.').unwrap_or(name);
    (!name.is_empty()).then(|| name.to_ascii_lowercase())
}

/// Where Tailscale's command line may be: on PATH, or (macOS) inside the app bundle.
const TAILSCALE_CLIS: &[&str] = &[
    "tailscale",
    "/Applications/Tailscale.app/Contents/MacOS/Tailscale",
];

/// Best effort: ask the local Tailscale for this machine's MagicDNS name.
/// Missing or slow Tailscale means only the IP is accepted; that is logged once.
async fn local_magic_dns_name() -> Option<String> {
    let name = magic_dns_name_from(TAILSCALE_CLIS).await;
    if name.is_none() {
        tracing::info!(
            "owner page: Tailscale's machine name could not be read, so only the tailnet IP is accepted"
        );
    }
    name
}

/// The first of `clis` that reports this machine's MagicDNS name. All probes share one 3 s
/// deadline.
async fn magic_dns_name_from(clis: &[&str]) -> Option<String> {
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(3);
    for cli in clis {
        let Ok(Ok(out)) = tokio::time::timeout_at(
            deadline,
            tokio::process::Command::new(cli)
                .args(["status", "--json"])
                .kill_on_drop(true)
                .output(),
        )
        .await
        else {
            if tokio::time::Instant::now() >= deadline {
                return None;
            }
            continue;
        };
        if out.status.success()
            && let Some(name) = magic_dns_name(&String::from_utf8_lossy(&out.stdout))
        {
            return Some(name);
        }
    }
    None
}

const ELSEWHERE: &str = "This page only answers requests that come from itself.";

/// Whether the request's `Host` names the bound address (defeats DNS rebinding).
fn host_is_ours(headers: &HeaderMap, cfg: &GuardConfig) -> bool {
    headers
        .get("host")
        .and_then(|v| v.to_str().ok())
        .and_then(normalize_host)
        .is_some_and(|h| cfg.hosts.contains(&h))
}

/// The one shared browser check for every non-open route, on top of the
/// owner token (zero friction for the page itself):
/// 1. the `Host` name is the bound address (defeats DNS rebinding);
/// 2. an `Origin`, when sent, is that same origin, and `Sec-Fetch-Site`, when
///    sent, is same-origin or none (defeats cross-site requests), except a
///    top-level navigation to a page;
/// 3. a POST or DELETE carries `Content-Type: application/json` (a cross-site form
///    cannot, and no CORS preflight is ever granted).
pub(crate) fn guard_request(
    exposure: Exposure,
    method: &axum::http::Method,
    path: &str,
    headers: &HeaderMap,
    cfg: &GuardConfig,
) -> std::result::Result<(), (StatusCode, &'static str)> {
    if exposure == Exposure::Open {
        return Ok(());
    }
    if !host_is_ours(headers, cfg) {
        return Err((StatusCode::FORBIDDEN, ELSEWHERE));
    }
    // A top-level navigation to a page (a link clicked in a chat or mail) opens it: the initiator
    // cannot read the response and a page GET has no effect. APIs and other methods never get this.
    let header = |k: &str| headers.get(k).and_then(|v| v.to_str().ok());
    let navigation = (method == axum::http::Method::GET || method == axum::http::Method::HEAD)
        && !path.starts_with("/api/")
        && header("sec-fetch-mode") == Some("navigate")
        && header("sec-fetch-dest") == Some("document");
    if !navigation {
        if headers.contains_key("origin") && !owner_origin_matches(headers) {
            return Err((StatusCode::FORBIDDEN, ELSEWHERE));
        }
        if let Some(site) = headers.get("sec-fetch-site")
            && !matches!(site.to_str(), Ok("same-origin" | "none"))
        {
            return Err((StatusCode::FORBIDDEN, ELSEWHERE));
        }
    }
    if method == axum::http::Method::POST || method == axum::http::Method::DELETE {
        let json = headers
            .get(axum::http::header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .and_then(|v| v.split(';').next())
            .is_some_and(|v| v.trim().eq_ignore_ascii_case("application/json"));
        if !json {
            return Err((
                StatusCode::UNSUPPORTED_MEDIA_TYPE,
                "The owner page sends JSON; this request was refused.",
            ));
        }
    }
    Ok(())
}

async fn guard_layer(
    State(state): State<AppState>,
    request: axum::extract::Request,
    next: axum::middleware::Next,
) -> axum::response::Response {
    let path = request
        .extensions()
        .get::<axum::extract::MatchedPath>()
        .map(|p| p.as_str().to_string());
    let method = request.method().clone();
    // HEAD is served wherever GET is.
    let table_method = if method == axum::http::Method::HEAD {
        "GET"
    } else {
        method.as_str()
    };
    // A matched route that is not in the table cannot exist (`mount`); an
    // unmatched request is the router's 404. Fail closed either way.
    let exposure = path.as_deref().and_then(|p| {
        ROUTES
            .iter()
            .find(|(m, rp, _)| *m == table_method && *rp == p)
            .map(|(_, _, e)| *e)
    });
    let Some(exposure) = exposure else {
        return (
            StatusCode::NOT_FOUND,
            Json(serde_json::json!({"error": "not found"})),
        )
            .into_response();
    };
    let uri_path = request.uri().path().to_string();
    if let Err((status, why)) = guard_request(
        exposure,
        &method,
        &uri_path,
        request.headers(),
        &state.guard,
    ) {
        let mut body = serde_json::json!({"error": why});
        // The access-code step shows `message`, so a browser-guard refusal says plainly what to do.
        if path.as_deref() == Some(access_code_route::ROUTE) {
            body["message"] = serde_json::json!(access_code_route::REFRESH_PAGE);
        }
        return (
            status,
            [(axum::http::header::CACHE_CONTROL, "no-store")],
            Json(body),
        )
            .into_response();
    }
    // DIA-3418: the token alone never runs an owner-signed route.
    if let Exposure::OwnerSigned(scope) = exposure {
        return owner_signed::enforce(state, scope, request, next).await;
    }
    next.run(request).await
}

#[derive(Clone)]
struct AppState {
    /// Browser guards on top of the token; fixed at bind.
    guard: Arc<GuardConfig>,
    /// Shared with the MCP service — refresh_state swaps the inner ctx, so
    /// owner handlers snapshot at request entry (hot-reload pattern).
    ctx: Arc<std::sync::RwLock<PipelineCtx>>,
    /// The tool substrate the console dispatches to. `None` ONLY under
    /// [`Substrate::CeremonyOnly`]; the console handler names that case.
    service: Option<crate::tools::Service>,
    token: Arc<String>,
    /// Rate limiting: `read_bucket` is a per-source attempt limit on the tokenless reads;
    /// `sig_failures` is a per-source limit on definitive signature failures at the approve route.
    /// A valid or infra-unverifiable signature is never throttled.
    read_bucket: Arc<RateBuckets>,
    sig_failures: Arc<RateBuckets>,
    /// Per-source limit on asking for an owner confirmation (`/api/owner-sign/begin`): each one
    /// stages a file and reads the Safe's owners on a paid connection. 30 a minute; a person
    /// clicking never reaches it.
    owner_sign_begins: Arc<RateBuckets>,
}

impl AppState {
    fn ctx(&self) -> PipelineCtx {
        self.ctx.read().unwrap().clone()
    }
}

/// Per-source fixed-window counters: one caller must not be able to exhaust another's budget.
struct RateBuckets {
    window_s: i64,
    max_hits: u32,
    map: std::sync::Mutex<std::collections::HashMap<std::net::IpAddr, (i64, u32)>>,
}

impl RateBuckets {
    fn new(window_s: i64, max_hits: u32) -> Self {
        Self {
            window_s,
            max_hits,
            map: std::sync::Mutex::new(std::collections::HashMap::new()),
        }
    }

    /// Charge one hit against `ip`'s bucket; `true` = budget exceeded.
    fn charge(&self, ip: std::net::IpAddr, now: i64) -> bool {
        let mut map = self.map.lock().unwrap();
        // Opportunistic GC: expired windows are dead weight; without this an
        // address-rotating caller grows the map without bound.
        if map.len() > 1024 {
            map.retain(|_, (start, _)| now - *start < self.window_s);
        }
        let e = map.entry(ip).or_insert((now, 0));
        if now - e.0 >= self.window_s {
            *e = (now, 0);
        }
        e.1 += 1;
        e.1 > self.max_hits
    }

    /// Whether this source is already over the limit, without charging it.
    ///
    /// The pre-verify gate reads this so exhaustion yields exactly one response before any
    /// verification runs; otherwise the limiter would be a brute-force oracle.
    fn exhausted(&self, ip: std::net::IpAddr, now: i64) -> bool {
        let map = self.map.lock().unwrap();
        match map.get(&ip) {
            Some((start, hits)) => now - *start < self.window_s && *hits > self.max_hits,
            None => false,
        }
    }
}

/// The rate limit's answer on the owner page's own actions, in plain words.
fn slow_down_response() -> axum::response::Response {
    (
        StatusCode::TOO_MANY_REQUESTS,
        [(axum::http::header::CACHE_CONTROL, "no-store")],
        Json(serde_json::json!({
            "error": crate::access_code::SLOW_DOWN,
            "code": "rate_limited",
            "retry_after_s": 60,
        })),
    )
        .into_response()
}

fn rate_limited_response() -> axum::response::Response {
    (
        StatusCode::TOO_MANY_REQUESTS,
        Json(serde_json::json!({"error": "rate_limited", "retry_after_s": 60})),
    )
        .into_response()
}

/// Read or create the bearer token file (0600).
pub fn load_or_create_token(path: &std::path::Path) -> Result<String> {
    if let Ok(t) = std::fs::read_to_string(path) {
        let t = t.trim().to_string();
        if !t.is_empty() {
            return Ok(t);
        }
    }
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| Error::Config(format!("token dir: {}", e)))?;
    }
    use rand::RngCore;
    let mut bytes = [0u8; 32];
    rand::thread_rng().fill_bytes(&mut bytes);
    let token = alloy::primitives::hex::encode(bytes);
    // Restricted at creation (no window at the umask); a failure to restrict is an error.
    crate::perms::write_private(path, token.as_bytes())
        .map_err(|e| Error::Config(format!("token write: {}", e)))?;
    Ok(token)
}

/// A non-secret identity for "which server is this", published on the open `/livez` route and
/// compared by `owner-url` before it prints a token.
///
/// A bare TCP connect only says something is listening, so the server publishes a
/// preimage-resistant fingerprint of the token it holds and the client compares it with a
/// fingerprint of its own token. Nothing secret crosses the wire, and a foreign listener cannot
/// produce a matching value. Domain-separated over a 256-bit random token.
pub(crate) fn token_fingerprint(token: &str) -> String {
    use sha2::{Digest, Sha256};
    let mut h = Sha256::new();
    h.update(b"makinax-owner-token-fingerprint-v1\0");
    h.update(token.trim().as_bytes());
    hex::encode(&h.finalize()[..16])
}

/// The old host-wide cookie is not an authentication credential; browser sessions keep the bearer
/// in origin-scoped sessionStorage.
const OWNER_COOKIE: &str = "makinax_owner";

fn bearer_matches(headers: &HeaderMap, token: &str) -> bool {
    headers
        .get("authorization")
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "))
        // Compared in constant time: how long a wrong token takes says nothing about the right one.
        .is_some_and(|offered| {
            crate::secrets::constant_time_eq(offered.as_bytes(), token.as_bytes())
        })
}

fn authed(state: &AppState, headers: &HeaderMap) -> bool {
    bearer_matches(headers, &state.token)
}

macro_rules! require_auth {
    ($state:expr, $headers:expr) => {
        if !authed(&$state, &$headers) {
            return (StatusCode::UNAUTHORIZED, Json(serde_json::json!({"error": "unauthorized"}))).into_response();
        }
    };
}

async fn owner_script() -> axum::response::Response {
    (
        [
            (
                axum::http::header::CONTENT_TYPE,
                "text/javascript; charset=utf-8",
            ),
            (axum::http::header::CACHE_CONTROL, "no-store"),
        ],
        page::split().1.clone(),
    )
        .into_response()
}

async fn index(State(state): State<AppState>) -> axum::response::Response {
    let ctx = state.ctx();
    let csp = page::csp(
        ctx.settings.packages.billing_url(),
        ctx.settings
            .owner
            .wc_project_id
            .as_deref()
            .is_some_and(|w| !w.trim().is_empty()),
    );
    // Cookies are host-scoped, not port-scoped: expire the legacy secret and never exchange URL
    // credentials into a host-wide cookie. The SPA moves the URL token into sessionStorage.
    (
        [
            (
                axum::http::header::SET_COOKIE,
                format!("{OWNER_COOKIE}=; Path=/; Max-Age=0; HttpOnly; SameSite=Strict"),
            ),
            (axum::http::header::CACHE_CONTROL, "no-store".to_owned()),
            (
                axum::http::header::REFERRER_POLICY,
                "no-referrer".to_owned(),
            ),
            (axum::http::header::CONTENT_SECURITY_POLICY, csp),
        ],
        Html(page::split().0.clone()),
    )
        .into_response()
}

pub(super) fn owner_origin_matches(headers: &HeaderMap) -> bool {
    let Some(origin) = headers
        .get("origin")
        .and_then(|v| v.to_str().ok())
        .and_then(|v| reqwest::Url::parse(v).ok())
    else {
        return false;
    };
    let Some(host) = headers.get("host").and_then(|v| v.to_str().ok()) else {
        return false;
    };
    let Ok(expected) = reqwest::Url::parse(&format!("{}://{host}", origin.scheme())) else {
        return false;
    };
    ["http", "https"].contains(&origin.scheme())
        && origin.username().is_empty()
        && origin.password().is_none()
        && origin.origin() == expected.origin()
}

#[derive(serde::Deserialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
enum ModuleSettingsRequest {
    Inspect {
        #[serde(default)]
        selection: module_settings::Selection,
    },
    Prepare {
        edit: module_settings::Edit,
        #[serde(default)]
        selection: module_settings::Selection,
        expected_base: Option<module_settings::Snapshot>,
    },
    Export {
        review_id: String,
    },
    Confirm {
        review_id: String,
    },
    Cancel {
        review_id: String,
    },
    SaveMapping {
        review_id: String,
        adapter: String,
        expected: Option<u16>,
    },
}

async fn module_overview(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(machine): Path<String>,
) -> axum::response::Response {
    require_auth!(state, headers);
    let ctx = state.ctx();
    let Some(cfg) = ctx.settings.machines.get(&machine) else {
        return (
            StatusCode::UNPROCESSABLE_ENTITY,
            Json(serde_json::json!({"error":"Select a configured Safe"})),
        )
            .into_response();
    };
    let reviews = match module_settings::saved_reviews(&ctx, &machine) {
        Ok(reviews) => reviews,
        Err(error) => {
            return (
                StatusCode::UNPROCESSABLE_ENTITY,
                Json(serde_json::json!({"error":error})),
            )
                .into_response();
        }
    };
    let now = chrono::Utc::now().timestamp();
    let state_dir = ctx.settings.state_dir();
    // A failed read shows the last good one, marked stale; changes always read again.
    let (snapshot, error, read) =
        match module_settings::inspect(&ctx, &machine, Default::default()).await {
            Ok(snapshot) => {
                let _ = module_last_good::save(&state_dir, &snapshot, now);
                (
                    Some(snapshot),
                    None,
                    module_last_good::read(true, Some(now)),
                )
            }
            Err(error) => {
                match module_last_good::load_for(&state_dir, &machine, &cfg.chain, cfg.safe, now) {
                    Some((saved, at)) => (
                        Some(saved),
                        Some(error),
                        module_last_good::read(false, Some(at)),
                    ),
                    None => (None, Some(error), module_last_good::read(false, None)),
                }
            }
        };
    let mut token_metadata = serde_json::Map::new();
    if let Some(snapshot) = &snapshot {
        let guard = ctx.indexer.lock().unwrap();
        for token in snapshot.state.feeds.keys() {
            if let Ok(Some((Some(symbol), _))) =
                guard.get_token_meta(&cfg.chain, &format!("{token:?}"))
            {
                token_metadata.insert(format!("{token:?}"),serde_json::json!({"symbol":symbol,"name":serde_json::Value::Null,"source":"indexed_token_metadata"}));
            }
        }
    }
    let feed_symbols = match &snapshot {
        Some(snapshot) => feed_symbols(&state, &ctx, snapshot).await,
        None => serde_json::Map::new(),
    };
    ([("cache-control", "no-store")], Json(serde_json::json!({"token_metadata":token_metadata,"feed_symbols":feed_symbols,"machine":machine,"snapshot":snapshot,"snapshot_error":error,"read":read,"reviews":reviews,"local_swappers":cfg.swappers,"safe_url":crate::kit_chain::safe_queue_url(&cfg.chain,cfg.safe)}))).into_response()
}

/// The registered feeds' tokens with the names already stored for them, under the
/// configured network name or its reference key; `None` where nothing is stored.
fn stored_feed_tokens(
    store: &crate::indexer::store::IndexerStore,
    chain: &str,
    chain_id: u64,
    feeds: &std::collections::BTreeMap<alloy::primitives::Address, module_settings::FeedRoute>,
) -> Vec<crate::packages::manifest_tokens::PackageToken> {
    let reference = crate::kit_chain::network_by_id(chain_id).map(|c| c.key.to_string());
    feeds
        .iter()
        .filter(|(_, route)| route.registered)
        .map(|(token, _)| {
            let address = format!("0x{token:x}");
            let symbol = std::iter::once(chain)
                .chain(reference.as_deref())
                .find_map(|chain| store.get_token_meta(chain, &address).ok().flatten()?.0);
            crate::packages::manifest_tokens::PackageToken {
                chain_id,
                address,
                symbol,
                used_by_positions: Vec::new(),
            }
        })
        .collect()
}

/// Each registered feed's token (lower-case address) with the symbol the token
/// itself reports, or `null` when it can't be read: the stored name first,
/// then one bounded, cached read of the token (`fill_token_symbols`). Never a
/// guess.
async fn feed_symbols(
    state: &AppState,
    ctx: &PipelineCtx,
    snapshot: &module_settings::Snapshot,
) -> serde_json::Map<String, serde_json::Value> {
    let mut tokens = {
        let guard = ctx.indexer.lock().unwrap();
        stored_feed_tokens(
            &guard,
            &snapshot.chain,
            snapshot.chain_id,
            &snapshot.state.feeds,
        )
    };
    if let Some(service) = state.service.as_ref() {
        service.fill_token_symbols(&ctx.settings, &mut tokens).await;
    }
    tokens
        .into_iter()
        .map(|t| {
            (
                t.address,
                t.symbol.map_or(serde_json::Value::Null, Into::into),
            )
        })
        .collect()
}

async fn module_change(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(machine): Path<String>,
    body: Option<Json<serde_json::Value>>,
) -> axum::response::Response {
    require_auth!(state, headers);
    if !owner_origin_matches(&headers) {
        return (StatusCode::FORBIDDEN, Json(serde_json::json!({"error":"Open Settings from this owner page before making changes"}))).into_response();
    }
    let Some(request) =
        body.and_then(|Json(v)| serde_json::from_value::<ModuleSettingsRequest>(v).ok())
    else {
        return (
            StatusCode::BAD_REQUEST,
            Json(serde_json::json!({"error":"Invalid module settings request"})),
        )
            .into_response();
    };
    let ctx = state.ctx();
    let _guard = ctx.send_lock.lock().await;
    let ctx = state.ctx();
    let value: std::result::Result<serde_json::Value, module_settings::Refusal> = match request {
        ModuleSettingsRequest::Inspect { selection } => {
            module_settings::inspect(&ctx, &machine, selection)
                .await
                .map(|v| serde_json::json!(v))
        }
        // A guardian change is staged only by the owner's signed move (Settings → Wallets).
        ModuleSettingsRequest::Prepare {
            edit: module_settings::Edit::SetGuardian { .. },
            ..
        } => Err(module_settings::Refusal::from(
            "Move the protection wallet from its place in Settings.",
        )),
        ModuleSettingsRequest::Prepare {
            edit,
            selection,
            expected_base,
        } => module_settings::prepare(&ctx, &machine, edit, selection, expected_base)
            .await
            .map(|v| serde_json::json!(v)),
        ModuleSettingsRequest::Export { review_id } => {
            module_settings::export(&ctx, &machine, &review_id)
                .await
                .map(|v| serde_json::json!(v))
        }
        ModuleSettingsRequest::Confirm { review_id } => {
            module_settings::confirm(&ctx, &machine, &review_id)
                .await
                .map(|v| serde_json::json!(v))
        }
        ModuleSettingsRequest::SaveMapping {
            review_id,
            adapter,
            expected,
        } => module_settings::save_mapping(&ctx, &machine, &review_id, &adapter, expected)
            .await
            .map(|()| serde_json::json!({"saved":true,"reload_required":true})),
        ModuleSettingsRequest::Cancel { review_id } => {
            module_settings::cancel(&ctx, &machine, &review_id)
                .map(|()| serde_json::json!({"review_id":review_id,"status":"cancelled"}))
        }
    };
    match value {
        Ok(value) => ([("cache-control", "no-store")], Json(value)).into_response(),
        Err(error) => (
            StatusCode::UNPROCESSABLE_ENTITY,
            Json(serde_json::json!({"error":error})),
        )
            .into_response(),
    }
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct SafeLabelChange {
    display_name: String,
    expected_safe: alloy::primitives::Address,
    expected_chain: String,
}
/// "Confirm these approval keys" on Settings, Safe. Owner page only.
async fn safe_owners_confirm(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(machine): Path<String>,
    body: axum::body::Bytes,
) -> axum::response::Response {
    require_auth!(state, headers);
    if !owner_origin_matches(&headers) {
        return (
            StatusCode::FORBIDDEN,
            Json(
                serde_json::json!({"error":"Open settings from this owner page before confirming"}),
            ),
        )
            .into_response();
    }
    let Ok(input) = serde_json::from_slice::<owner_pin_gate::ConfirmRequest>(&body) else {
        return (
            StatusCode::BAD_REQUEST,
            Json(serde_json::json!({"error":"Invalid confirmation request"})),
        )
            .into_response();
    };
    let ctx = state.ctx();
    // The authorization is the reference connections plus, where needed, a
    // signature from a recorded wallet; the origin check only keeps other
    // pages out.
    match owner_pin_gate::confirm_from_owner_page(&ctx, &machine, &input).await {
        owner_pin_gate::ConfirmOutcome::Done(v)
        | owner_pin_gate::ConfirmOutcome::SignatureRequired(v) => {
            ([("cache-control", "no-store")], Json(v)).into_response()
        }
        owner_pin_gate::ConfirmOutcome::Refused(error) => (
            StatusCode::UNPROCESSABLE_ENTITY,
            Json(serde_json::json!({"confirmed": false, "error": error})),
        )
            .into_response(),
    }
}

async fn safe_label(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(machine): Path<String>,
    body: axum::body::Bytes,
) -> axum::response::Response {
    require_auth!(state, headers);
    let input: SafeLabelChange = match serde_json::from_slice(&body) {
        Ok(input) => input,
        Err(_) => {
            return (
                StatusCode::BAD_REQUEST,
                Json(serde_json::json!({"error":"Invalid Safe name request"})),
            )
                .into_response();
        }
    };
    let ctx = state.ctx();
    let Some(cfg) = ctx.settings.machines.get(&machine) else {
        return (
            StatusCode::UNPROCESSABLE_ENTITY,
            Json(serde_json::json!({"error":"Select a configured Safe"})),
        )
            .into_response();
    };
    if cfg.safe != input.expected_safe
        || crate::kit_chain::canonicalize(&cfg.chain)
            != crate::kit_chain::canonicalize(&input.expected_chain)
    {
        return (
            StatusCode::CONFLICT,
            Json(serde_json::json!({"error":"Safe context changed. Refresh before saving."})),
        )
            .into_response();
    }
    match crate::safe_labels::set(&ctx.settings.state_dir(), cfg, &input.display_name) {
        Ok(label) => (
            [("cache-control", "no-store")],
            Json(serde_json::json!({"machine":machine,"display_name":label})),
        )
            .into_response(),
        Err(error) => (
            StatusCode::UNPROCESSABLE_ENTITY,
            Json(serde_json::json!({"error":error})),
        )
            .into_response(),
    }
}

async fn safe_overview(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(machine): Path<String>,
    Query(query): Query<std::collections::HashMap<String, String>>,
) -> axum::response::Response {
    require_auth!(state, headers);
    let offset = match query.get("offset") {
        None => 0,
        Some(value) => match value.parse::<usize>() {
            Ok(offset) if offset <= 10_000 => offset,
            _ => {
                return (
                    StatusCode::BAD_REQUEST,
                    Json(serde_json::json!({"error":"Invalid proposer page"})),
                )
                    .into_response();
            }
        },
    };
    let delegator = match query.get("delegator") {
        None => None,
        Some(raw) => match raw.parse::<alloy::primitives::Address>() {
            Ok(address) if !address.is_zero() => Some(address),
            _ => {
                return (
                    StatusCode::BAD_REQUEST,
                    Json(serde_json::json!({"error":"Invalid proposer owner"})),
                )
                    .into_response();
            }
        },
    };
    match safe_settings::overview(&state.ctx(), &machine, offset, delegator).await {
        Ok(value) => ([("cache-control", "no-store")], Json(value)).into_response(),
        Err(error) => (
            StatusCode::UNPROCESSABLE_ENTITY,
            Json(serde_json::json!({"error":error})),
        )
            .into_response(),
    }
}

async fn rpc_overview(
    State(state): State<AppState>,
    headers: HeaderMap,
) -> axum::response::Response {
    require_auth!(state, headers);
    let settings = state.ctx().settings.clone();
    let reach = |chain: &str| {
        state
            .service
            .as_ref()
            .and_then(|svc| svc.chain_reachability(&settings, chain))
    };
    match rpc_settings::overview(&settings, &reach) {
        Ok(value) => ([("cache-control", "no-store")], Json(value)).into_response(),
        Err(error) => (
            StatusCode::UNPROCESSABLE_ENTITY,
            Json(serde_json::json!({"error":error})),
        )
            .into_response(),
    }
}

async fn safe_service_overview(
    State(state): State<AppState>,
    headers: HeaderMap,
) -> axum::response::Response {
    require_auth!(state, headers);
    match crate::onboard::service_credentials::overview(&state.ctx().settings.state_dir()) {
        Ok(value) => Json(value).into_response(),
        Err(error) => (
            StatusCode::UNPROCESSABLE_ENTITY,
            Json(serde_json::json!({"error":error})),
        )
            .into_response(),
    }
}

async fn safe_service_save(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: Option<Json<serde_json::Value>>,
) -> axum::response::Response {
    require_auth!(state, headers);
    if !owner_origin_matches(&headers) {
        return (
            StatusCode::FORBIDDEN,
            Json(serde_json::json!({"error":"Open settings from this owner page before saving"})),
        )
            .into_response();
    }
    let Some(edit) = body.and_then(|Json(value)| {
        serde_json::from_value::<crate::onboard::service_credentials::Edit>(value).ok()
    }) else {
        return (
            StatusCode::BAD_REQUEST,
            Json(serde_json::json!({"error":"Invalid Safe service settings request"})),
        )
            .into_response();
    };
    let ctx = state.ctx();
    let _guard = ctx.send_lock.lock().await;
    match crate::onboard::service_credentials::save(&state.ctx().settings.state_dir(), edit) {
        Ok(value) => Json(value).into_response(),
        Err(error) => (
            StatusCode::UNPROCESSABLE_ENTITY,
            Json(serde_json::json!({"error":error})),
        )
            .into_response(),
    }
}

/// DIA-3421: keep a Safe's protection wallet on another device, or on this computer again. Owner-signed
/// once a Safe is set up (`owner_signed`); the change itself is the one chat's `configure_guardian` runs.
async fn guardian_save(
    State(state): State<AppState>,
    Path(machine): Path<String>,
    gate: Option<axum::Extension<owner_signed::Gate>>,
    headers: HeaderMap,
    body: Option<Json<serde_json::Value>>,
) -> axum::response::Response {
    require_auth!(state, headers);
    if !owner_origin_matches(&headers) {
        return (
            StatusCode::FORBIDDEN,
            Json(serde_json::json!({"error":"Open settings from this owner page before saving"})),
        )
            .into_response();
    }
    #[cfg(feature = "write")]
    {
        let Some(service) = state.service.as_ref() else {
            return (
                StatusCode::SERVICE_UNAVAILABLE,
                Json(serde_json::json!({"error":"This can't be changed from this page right now. Nothing was changed."})),
            )
                .into_response();
        };
        let Some(to) = body.and_then(|Json(value)| {
            crate::tools::guardian_location::GuardianMove::from_body(&value)
        }) else {
            return (
                StatusCode::BAD_REQUEST,
                Json(serde_json::json!({"error":crate::owner::owner_signed::words::UNREADABLE_REQUEST})),
            )
                .into_response();
        };
        // The gate's own decision, never a fresh one: see `owner_signed::Gate`.
        let approval = crate::tools::guardian_location::Approval::from_gate(
            gate.as_ref().map(|axum::Extension(g)| g),
        );
        match service.move_guardian(&machine, to, approval).await {
            Ok(value) => Json(value).into_response(),
            Err(r) => (
                StatusCode::UNPROCESSABLE_ENTITY,
                Json(serde_json::json!({"error": r.message, "code": r.code})),
            )
                .into_response(),
        }
    }
    #[cfg(not(feature = "write"))]
    {
        let _ = (machine, body, gate);
        (
            StatusCode::SERVICE_UNAVAILABLE,
            Json(serde_json::json!({"error":"This can't be changed from this page right now. Nothing was changed."})),
        )
            .into_response()
    }
}

/// DIA-3417 / DIA-3544: the owner's answers about Orbit's Hyperliquid key (`hl_owner_steps`). The
/// signed ones act on the gate's own decision, checked again under the monitor's lock.
async fn hyperliquid_answer(
    State(state): State<AppState>,
    Path(machine): Path<String>,
    gate: Option<axum::Extension<owner_signed::Gate>>,
    uri: axum::http::Uri,
    headers: HeaderMap,
    body: Option<Json<serde_json::Value>>,
) -> axum::response::Response {
    require_auth!(state, headers);
    if !owner_origin_matches(&headers) {
        return (
            StatusCode::FORBIDDEN,
            Json(serde_json::json!({"error":"Open settings from this owner page before saving"})),
        )
            .into_response();
    }
    #[cfg(feature = "write")]
    {
        use owner_signed::Gate;
        let Some(service) = state.service.as_ref() else {
            return (
                StatusCode::SERVICE_UNAVAILABLE,
                Json(serde_json::json!({"error":"This can't be changed from this page right now. Nothing was changed."})),
            )
                .into_response();
        };
        let gate = gate.map(|axum::Extension(g)| g);
        let signed = match &gate {
            Some(Gate::Signed { facts }) => Some(facts),
            _ => None,
        };
        let done = match uri.path().rsplit('/').next() {
            Some("resume") => match gate {
                Some(Gate::Signed { .. } | Gate::NotNeeded) => {
                    service.hl_resume_apply(&machine, signed)
                }
                _ => Err(crate::tools::hl_owner_steps::refused::NO_SIGNATURE),
            },
            Some("self-trading") => {
                let Some(on) = body
                    .as_ref()
                    .and_then(|Json(v)| v.get("on"))
                    .and_then(serde_json::Value::as_bool)
                else {
                    return (
                        StatusCode::BAD_REQUEST,
                        Json(serde_json::json!({"error":crate::owner::owner_signed::words::UNREADABLE_REQUEST})),
                    )
                        .into_response();
                };
                service.hl_self_trading_apply(&machine, on, signed, None)
            }
            _ => service.hl_notice_seen(&machine),
        };
        match done {
            Ok(sentence) => {
                Json(serde_json::json!({"ok": true, "sentence": sentence})).into_response()
            }
            Err(r) => (
                StatusCode::UNPROCESSABLE_ENTITY,
                Json(serde_json::json!({"error": r.message, "code": r.code})),
            )
                .into_response(),
        }
    }
    #[cfg(not(feature = "write"))]
    {
        let _ = (machine, body, gate, uri);
        (
            StatusCode::SERVICE_UNAVAILABLE,
            Json(serde_json::json!({"error":"This can't be changed from this page right now. Nothing was changed."})),
        )
            .into_response()
    }
}

async fn watchdog_overview(
    State(state): State<AppState>,
    headers: HeaderMap,
    Query(query): Query<std::collections::HashMap<String, String>>,
) -> axum::response::Response {
    require_auth!(state, headers);
    #[cfg(feature = "write")]
    {
        let identity = serde_json::json!({"safe":query.get("safe"),"expected_safe":query.get("expected_safe"),
            "expected_chain_id":query.get("expected_chain_id").and_then(|s|s.parse::<u64>().ok())});
        let Ok(identity) = serde_json::from_value::<crate::watchdog_settings::Identity>(identity)
        else {
            return (
                StatusCode::BAD_REQUEST,
                Json(
                    serde_json::json!({"error":"An exact watchdog wallet and chain are required"}),
                ),
            )
                .into_response();
        };
        match crate::watchdog_settings::overview(&state.ctx().settings, &identity) {
            Ok(value) => Json(value).into_response(),
            Err(error) => (
                StatusCode::UNPROCESSABLE_ENTITY,
                Json(serde_json::json!({"error":error})),
            )
                .into_response(),
        }
    }
    #[cfg(not(feature = "write"))]
    {
        let _ = query;
        (StatusCode::NOT_IMPLEMENTED,Json(serde_json::json!({"error":"Watchdog local management requires the write-enabled Orbit"}))).into_response()
    }
}

async fn watchdog_apply(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: Option<Json<serde_json::Value>>,
) -> axum::response::Response {
    require_auth!(state, headers);
    if !owner_origin_matches(&headers) {
        return (StatusCode::FORBIDDEN,Json(serde_json::json!({"error":"Open watchdog settings from this owner page before applying"}))).into_response();
    }
    #[cfg(feature = "write")]
    {
        let Some(edit) = body.and_then(|Json(value)| {
            serde_json::from_value::<crate::watchdog_settings::Edit>(value).ok()
        }) else {
            return (
                StatusCode::BAD_REQUEST,
                Json(serde_json::json!({"error":"Invalid watchdog settings request"})),
            )
                .into_response();
        };
        let ctx = state.ctx();
        let _guard = ctx.send_lock.lock().await;
        match crate::watchdog_settings::apply(&state.ctx().settings, edit) {
            Ok(value) => Json(value).into_response(),
            Err(error) => (
                StatusCode::UNPROCESSABLE_ENTITY,
                Json(serde_json::json!({"error":error})),
            )
                .into_response(),
        }
    }
    #[cfg(not(feature = "write"))]
    {
        let _ = body;
        (StatusCode::NOT_IMPLEMENTED,Json(serde_json::json!({"error":"Watchdog local management requires the write-enabled Orbit"}))).into_response()
    }
}

async fn rpc_save(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: Option<Json<serde_json::Value>>,
) -> axum::response::Response {
    require_auth!(state, headers);
    if !owner_origin_matches(&headers) {
        return (
            StatusCode::FORBIDDEN,
            Json(serde_json::json!({"error":"Open settings from this owner page before saving"})),
        )
            .into_response();
    }
    let Some(edit) =
        body.and_then(|Json(value)| serde_json::from_value::<rpc_settings::RpcEdit>(value).ok())
    else {
        return (
            StatusCode::BAD_REQUEST,
            Json(serde_json::json!({"error":"Invalid RPC settings request"})),
        )
            .into_response();
    };
    let ctx = state.ctx();
    let _guard = ctx.send_lock.lock().await;
    let current = state.ctx();
    match rpc_settings::save(&current.settings, edit).await {
        Ok(value) => ([("cache-control", "no-store")], Json(value)).into_response(),
        Err(error) => {
            let mut body = serde_json::json!({"error": error});
            if let Some(sentence) = rpc_settings::owner_sentence(error) {
                body["sentence"] = sentence.into();
            }
            (StatusCode::UNPROCESSABLE_ENTITY, Json(body)).into_response()
        }
    }
}

async fn recovery_status(
    State(state): State<AppState>,
    headers: HeaderMap,
) -> axum::response::Response {
    require_auth!(state, headers);
    Json(crate::recovery::browser_status(
        &state.ctx().settings.state_dir(),
    ))
    .into_response()
}

async fn recovery_download(
    State(state): State<AppState>,
    headers: HeaderMap,
) -> axum::response::Response {
    require_auth!(state, headers);
    let dir = state.ctx().settings.state_dir();
    match tokio::task::spawn_blocking(move || crate::recovery::download(&dir)).await {
        Ok(Ok((id, bytes))) => (
            [
                ("content-type", "application/json".to_string()),
                (
                    "content-disposition",
                    "attachment; filename=orbit-recovery.json".to_string(),
                ),
                ("cache-control", "no-store".to_string()),
                ("x-recovery-id", id),
            ],
            bytes,
        )
            .into_response(),
        Ok(Err(error)) => (
            StatusCode::UNPROCESSABLE_ENTITY,
            Json(serde_json::json!({"error":error})),
        )
            .into_response(),
        Err(_) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(serde_json::json!({"error":"Recovery export did not complete"})),
        )
            .into_response(),
    }
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct RecoveryAcknowledgement {
    download_id: Option<String>,
    delivery_revision: Option<String>,
    saved_by_user: bool,
}

async fn recovery_acknowledge(
    State(state): State<AppState>,
    axum::extract::ConnectInfo(peer): axum::extract::ConnectInfo<std::net::SocketAddr>,
    headers: HeaderMap,
    body: Option<Json<serde_json::Value>>,
) -> axum::response::Response {
    require_auth!(state, headers);
    let input: RecoveryAcknowledgement = match body.and_then(|Json(v)| serde_json::from_value(v).ok()) {
        Some(input) => input,
        None => return (StatusCode::BAD_REQUEST, Json(serde_json::json!({"error":"Provide the current download_id and saved_by_user acknowledgement"}))).into_response(),
    };
    if !input.saved_by_user {
        return (
            StatusCode::BAD_REQUEST,
            Json(serde_json::json!({"error":"Confirm only after saving your recovery file"})),
        )
            .into_response();
    }
    let dir = state.ctx().settings.state_dir();
    let now = chrono::Utc::now().timestamp();
    // A download code is a secret the owner's page holds: guessing it is charged like a failed
    // signature, and a source over the limit is refused before any code is checked.
    let by_code = input.download_id.is_some() && input.delivery_revision.is_none();
    if by_code && state.sig_failures.exhausted(peer.ip(), now) {
        return slow_down_response();
    }
    let result = match (
        input.download_id.as_deref(),
        input.delivery_revision.as_deref(),
    ) {
        (Some(id), None) => crate::recovery::acknowledge(&dir, id),
        (None, Some(revision)) => crate::recovery::acknowledge_browser(&dir, revision),
        _ => Err("Provide exactly one current download_id or delivery_revision".into()),
    };
    match result {
        Ok(()) => Json(crate::recovery::status(&dir)).into_response(),
        Err(_) if by_code && state.sig_failures.charge(peer.ip(), now) => slow_down_response(),
        Err(error) => (
            StatusCode::UNPROCESSABLE_ENTITY,
            Json(serde_json::json!({"error":error})),
        )
            .into_response(),
    }
}

/// The message for a stored proposal. One function, so the string the page displays and the string
/// the server verifies cannot differ; the domain (per-chain or global) is decided here, keyed on the
/// proposal's own identity.
// Without connections lines: the form tests read (the source checks split on a test attribute).
#[cfg_attr(not(test), allow(dead_code))]
pub(crate) fn message_for_proposal(
    p: &crate::indexer::MandateProposal,
) -> std::result::Result<String, String> {
    message_for_proposal_in(p, None)
}

/// What a limits text needs to show the connections of the networks it first covers (F3): the
/// settings in effect and the limits in force.
pub(crate) struct LimitsTextCx<'a> {
    pub settings: &'a crate::settings::Settings,
    pub active: Option<crate::policy::global::GlobalMandate>,
}

impl<'a> LimitsTextCx<'a> {
    pub(crate) fn of(ctx: &'a PipelineCtx) -> Self {
        Self {
            settings: &ctx.settings,
            active: ctx.mandates.active_global(),
        }
    }

    /// The connections a text for `doc` shows: the newly covered networks whose every entry Orbit
    /// can read.
    pub(crate) fn shown(
        &self,
        doc: &crate::policy::global::GlobalMandate,
    ) -> Vec<crate::connections_shown::Shown> {
        self.split(doc).0
    }

    /// (shown, not shown): a newly covered network with an entry Orbit can't read is never shown
    /// nor approved by the signature; it waits for the owner's wallet.
    pub(crate) fn split(
        &self,
        doc: &crate::policy::global::GlobalMandate,
    ) -> (
        Vec<crate::connections_shown::Shown>,
        Vec<crate::connections_shown::Shown>,
    ) {
        crate::connections_shown::split_readable(crate::connections_shown::newly_covered(
            self.settings,
            self.active.as_ref(),
            doc,
        ))
    }
}

/// [`message_for_proposal`] with the connections of every network the limits first cover (F3).
/// Every production surface (the page, the present tool, the approve routes) builds the text
/// here with `cx`, and activation rebuilds it the same way, so what is shown is what verifies.
pub(crate) fn message_for_proposal_in(
    p: &crate::indexer::MandateProposal,
    cx: Option<&LimitsTextCx<'_>>,
) -> std::result::Result<String, String> {
    if p.machine == crate::policy::g1_runtime::GLOBAL_PROPOSAL_KEY {
        let doc = crate::policy::global::parse_global(&p.mandate_toml)
            .map_err(|e| format!("stored G1 proposal no longer parses: {e}"))?;
        if doc.mandate.safes.is_empty() {
            return Err("the G1 proposal governs no safes".to_string());
        }
        // Binds the SORTED safe set — adding a safe changes which funds the
        // caps govern, so it must invalidate an earlier signature.
        let shown = cx.map(|c| c.shown(&doc)).unwrap_or_default();
        return global_limits_message_with(&doc, &p.mandate_toml, &shown);
    }
    Ok(activation::activation_message(&p.machine, &p.mandate_toml))
}

/// The text an owner signs to activate the global limits `doc` (parsed from `mandate_toml`): the
/// domain line, the safes, every limits row in plain words ([`rows::signed_limit_lines`]) and the
/// document's hash. Built from the document alone, so the page, the present tool and every
/// verifier get the same text. Refused when the rows can't be put into a signable text or the
/// text would pass the signing page's size; never shortened and never offered without the rows.
// Without connections lines: the form tests read (the source checks split on a test attribute).
#[cfg_attr(not(test), allow(dead_code))]
pub(crate) fn global_limits_message(
    doc: &crate::policy::global::GlobalMandate,
    mandate_toml: &str,
) -> std::result::Result<String, String> {
    global_limits_message_with(doc, mandate_toml, &[])
}

/// [`global_limits_message`] showing `shown` networks' connections (F3): one
/// `Connections on <Network>: hosts` line each after the limits rows, and `connections_keccak`
/// binding their exact lists. With nothing shown the text is exactly [`global_limits_message`].
pub(crate) fn global_limits_message_with(
    doc: &crate::policy::global::GlobalMandate,
    mandate_toml: &str,
    shown: &[crate::connections_shown::Shown],
) -> std::result::Result<String, String> {
    let mut limits = rows::signed_limit_lines(doc)?;
    if !shown.is_empty() {
        limits.extend(shown.iter().map(crate::connections_shown::line));
        limits.push(crate::connections_shown::keccak_line(shown));
    }
    let message = activation::global_activation_message_with_limits(
        &doc.mandate.safes,
        &limits,
        mandate_toml,
    );
    if message.len() > crate::signing_page::MAX_MESSAGE_BYTES {
        return Err(rows::LIMITS_TOO_LONG.into());
    }
    if !crate::signing_page::message_is_signable(&message) {
        return Err(rows::UNSIGNABLE_LIMITS.into());
    }
    Ok(message)
}

/// How [`activate_g1_with_signature`] refuses, split by the HTTP class the approve handler maps each to.
pub(crate) enum G1ActivationRefusal {
    /// The signature did not verify as a governed Safe owner's.
    Forbidden(serde_json::Value),
    /// Everything else — parse, provider, decimals, registry.
    Unprocessable(serde_json::Value),
}

/// The one G1 activation flow: verify the owner signature over the served message, stamp the
/// document with who/what/when, check accounting decimals for every governed safe, `activate_global`,
/// then mark the proposal activated.
///
/// No MCP surface may authorize: nothing reaches `activate_global` except through
/// `verify_signature_over` succeeding against a governed Safe's owner set. Rate limiting is the
/// caller's: `Forbidden` is a wrong signature (charged), `Unprocessable` says nothing about the
/// signature (unreadable owners, a Safe not run here) and is never charged.
///
/// This part holds `send_lock`. It returns the governed Safes so [`activate_g1_with_signature`]
/// can snapshot them after the lock is released (empty for an already-activated retry).
async fn activate_g1_locked(
    ctx: &PipelineCtx,
    proposal: &crate::indexer::MandateProposal,
    served_message: &str,
    sig_bytes: &[u8],
    signer_address: Option<alloy::primitives::Address>,
    mode: G1Signature<'_>,
) -> std::result::Result<(serde_json::Value, Vec<String>), G1ActivationRefusal> {
    // Snapshot-clone, the same shape every handler takes.
    let ctx = ctx.clone();
    // Share the mutation boundary with proposal creation/rejection. A signature
    // verified after an await must not resurrect a rejected or superseded draft.
    let _proposal_guard = ctx.send_lock.lock().await;
    let recovering = ctx
        .indexer
        .lock()
        .unwrap()
        .get_proposal(&proposal.id)
        .map_err(|_| {
            G1ActivationRefusal::Unprocessable(
                serde_json::json!({"error":"pending_state_unavailable"}),
            )
        })?;
    if let Some(p) = recovering {
        proposal_records::recover(&ctx, &p).map_err(|e| G1ActivationRefusal::Unprocessable(serde_json::json!({"approved":false,"error":"activation_recovery_required","explanation":e.to_string()})))?;
    }
    let current = ctx
        .indexer
        .lock()
        .unwrap()
        .get_proposal(&proposal.id)
        .map_err(|_| {
            G1ActivationRefusal::Unprocessable(
                serde_json::json!({"approved":false,"error":"pending_state_unavailable"}),
            )
        })?
        .ok_or_else(|| {
            G1ActivationRefusal::Unprocessable(
                serde_json::json!({"approved":false,"outcome":"unknown"}),
            )
        })?;
    if current.machine != proposal.machine || current.mandate_toml != proposal.mandate_toml {
        return Err(G1ActivationRefusal::Unprocessable(
            serde_json::json!({"approved":false,"outcome":"changed_since_review"}),
        ));
    }
    if current.status == "activated" {
        return Ok((already_approved_json(&ctx, &current), Vec::new()));
    }
    require_pending_proposal(&ctx, proposal).map_err(|reason| {
        G1ActivationRefusal::Unprocessable(serde_json::json!({"approved":false,"outcome":reason}))
    })?;
    let doc = match crate::policy::global::parse_global(&proposal.mandate_toml) {
        Ok(d) => d,
        Err(e) => {
            return Err(G1ActivationRefusal::Unprocessable(
                serde_json::json!({ "approved": false, "error": format!("stored G1 proposal no longer parses: {e}") }),
            ));
        }
    };
    // F3: the connections the limits' own text shows for the networks it first covers, read now
    // under `send_lock` against the limits in force before this activation. The text the caller
    // served must be the one these lists make: a list changed since the owner was shown it is not
    // approved. (The combined setup approval binds its lists in its staged question.)
    let connections = match mode {
        G1Signature::Limits => {
            let (shown, unreadable) = LimitsTextCx::of(&ctx).split(&doc);
            let expected = global_limits_message_with(&doc, &proposal.mandate_toml, &shown)
                .map_err(|e| {
                    G1ActivationRefusal::Unprocessable(
                        serde_json::json!({"approved": false, "error": e}),
                    )
                })?;
            if expected != served_message {
                return Err(G1ActivationRefusal::Unprocessable(serde_json::json!({
                    "approved": false,
                    "outcome": "changed_since_review",
                    "error": "connections_changed",
                    "explanation": CONNECTIONS_CHANGED,
                })));
            }
            (shown, unreadable)
        }
        G1Signature::SetupApproval { .. } => (Vec::new(), Vec::new()),
    };
    // Verification is its own part (the limits' own text, or the combined setup-approval text);
    // everything below is the commit part, shared by both.
    let (verified, authorizing) = match mode {
        G1Signature::Limits => {
            verify_limits_signature(
                &ctx,
                proposal,
                &doc,
                served_message,
                sig_bytes,
                signer_address,
            )
            .await?
        }
        G1Signature::SetupApproval { held, .. } => {
            verify_setup_approval_signature(
                &ctx,
                &doc,
                served_message,
                sig_bytes,
                signer_address,
                held,
            )
            .await?
        }
    };
    // The verified signer is persisted with the document: `doc` is stamped before it is written.
    let mut doc = doc;
    crate::policy::overlay_scope::validate_settings(&doc, &ctx.settings).map_err(|reason| {
        G1ActivationRefusal::Unprocessable(serde_json::json!({
            "approved": false, "error": "global.overlay_scope", "explanation": reason,
        }))
    })?;
    doc.mandate.activated_by = Some(format!("{verified:?}"));
    doc.mandate.activation_keccak = Some(format!("{:?}", activation::mandate_hash(served_message)));
    doc.mandate.activated_at = Some(chrono::Utc::now().to_rfc3339());

    // The accounting-decimals check runs for every governed safe this host configures, on the
    // projection the engine will evaluate, before activation: a cap the safe cannot represent is
    // refused here; an RPC outage is noted (caps_unvalidated), never a blocker.
    let mut caps_notes: Vec<String> = Vec::new();
    for safe in &doc.mandate.safes {
        // Refused, not skipped, so the decimals check does not depend on the order of earlier checks.
        // A Safe not created yet has no module to read decimals from; only the combined setup
        // approval reaches here with one. It is noted, never skipped silently.
        if matches!(mode, G1Signature::SetupApproval { .. })
            && ctx
                .settings
                .machines
                .get(safe)
                .is_none_or(|c| c.safe.is_zero())
            && doc
                .overlay_scope
                .as_ref()
                .and_then(|s| s.safes.get(safe))
                .is_some_and(|b| b.predicted)
        {
            caps_notes.push(format!(
                "caps were NOT validated against `{safe}`'s accounting decimals: it is not \
                 created yet. Once it is, check get_context for it."
            ));
            continue;
        }
        let Some(m) = ctx.settings.machines.get(safe) else {
            return Err(G1ActivationRefusal::Unprocessable(serde_json::json!({
                "approved": false,
                "error": "activation_refused",
                "explanation": format!(
                    "safe `{safe}` is not configured on this host, so its accounting decimals \
                     cannot be checked against the signed caps"
                ),
            })));
        };
        let projection = crate::policy::g1_runtime::project_for_action(&doc, &m.chain, safe);
        match caps_representable_at_safe_decimals(&ctx, safe, &projection).await {
            Ok(None) => {}
            Ok(Some(n)) => caps_notes.push(n),
            Err(e) => {
                return Err(G1ActivationRefusal::Unprocessable(serde_json::json!({
                    "approved": false,
                    "error": "activation_refused",
                    "explanation": format!("safe `{safe}`: {e}"),
                })));
            }
        }
    }
    if !caps_notes.is_empty() {
        doc.mandate.caps_unvalidated = Some(caps_notes.join(" | "));
    }
    require_pending_proposal(&ctx, proposal).map_err(|reason| {
        G1ActivationRefusal::Unprocessable(serde_json::json!({"approved":false,"outcome":reason}))
    })?;
    let stamped = toml::to_string_pretty(&doc).map_err(|e| {
        G1ActivationRefusal::Unprocessable(serde_json::json!({"error":e.to_string()}))
    })?;
    // The currency the limits were signed in is staged now and published by this commit right after
    // the limits are written; a refusal from here on drops it. It is the one currency every governed
    // Safe counts value in, read on the reference connection; unreadable refuses (try again), and
    // different currencies record nothing, so that Safe runs exits only (fail closed).
    let denomination = match mode {
        G1Signature::SetupApproval { denomination, .. } => Some(denomination.to_string()),
        G1Signature::Limits
            if doc
                .overlay_scope
                .as_ref()
                .is_some_and(|s| s.safes.values().any(|b| b.predicted)) =>
        {
            let governed: Vec<String> = doc
                .mandate
                .safes
                .iter()
                .filter(|s| {
                    ctx.settings
                        .machines
                        .get(*s)
                        .is_some_and(|c| !c.safe.is_zero())
                })
                .cloned()
                .collect();
            match crate::onboard::setup_approval::configured_denomination(&ctx.settings, &governed)
                .await
            {
                Ok(d) => d,
                Err(r) if r == crate::onboard::setup_approval::CURRENCY_MIXED => None,
                Err(r) => {
                    return Err(G1ActivationRefusal::Unprocessable(serde_json::json!({
                        "approved": false,
                        "error": r.code,
                        "retryable": true,
                        "explanation": r.message,
                    })));
                }
            }
        }
        G1Signature::Limits => None,
    };
    let staged_denomination = match denomination {
        Some(d) => Some(
            crate::onboard::setup_approval::stage_denomination(
                &ctx.settings.state_dir(),
                doc.mandate.version,
                alloy::primitives::keccak256(proposal.mandate_toml.as_bytes()),
                doc.mandate.activation_keccak.as_deref().unwrap_or_default(),
                &d,
            )
            .map_err(|_| {
                G1ActivationRefusal::Unprocessable(serde_json::json!({
                    "approved": false,
                    "error": "confirmation_unreadable",
                    "explanation": "Orbit couldn't save which currency your limits count in, so nothing was changed. Try again in a moment.",
                }))
            })?,
        ),
        None => None,
    };
    // The combined question is used up here, after every check passed and before anything is
    // written, under `send_lock`.
    if let G1Signature::SetupApproval {
        consume: Some(c), ..
    } = mode
    {
        crate::chat_confirm::redeem(
            &c.state,
            crate::chat_confirm::Step::SetupApproval,
            &c.reference,
            &c.binding,
            c.at,
        )
        .map_err(|r| {
            G1ActivationRefusal::Unprocessable(
                serde_json::json!({"approved": false, "error": r.code, "explanation": r.message}),
            )
        })?;
    }
    proposal_records::begin(&ctx, proposal, &stamped, "activated").map_err(|e| G1ActivationRefusal::Unprocessable(serde_json::json!({"approved":false,"error":"activation_refused","explanation":e.to_string()})))?;
    if let Err(e) = ctx.mandates.activate_global(&doc) {
        let recovery = proposal_records::abort_if_uncommitted(&ctx, proposal);
        return Err(G1ActivationRefusal::Unprocessable(
            serde_json::json!({ "approved": false, "error": if recovery.is_ok(){"activation_refused"}else{"activation_recovery_required"}, "explanation": e.to_string(), "proposal_id":proposal.id }),
        ));
    }
    // The limits are written; the currency record is published as part of this commit. A failed
    // publish leaves a Safe signed before it existed on exits only (fail closed).
    if let Some(staged) = staged_denomination
        && let Err(e) = staged.commit()
    {
        tracing::warn!(error = %e, "could not record the currency the limits were signed in");
    }
    proposal_records::finish(&ctx, proposal).map_err(|e| G1ActivationRefusal::Unprocessable(serde_json::json!({"approved":false,"error":"activation_recovery_required","explanation":e.to_string(),"proposal_id":proposal.id})))?;
    // F3: the connections this signature showed are approved (or kept for a Safe not created yet).
    crate::connections_shown::approve(&ctx.settings, &connections.0, &connections.1);
    crate::activity::mandate_event(
        &ctx,
        &doc.mandate.safes,
        "MandateActivated",
        &proposal.id,
        {
            let mut detail = serde_json::json!({"schema":"g1","proposal_id":proposal.id,"mandate":doc,"signed_by":format!("{verified:?}")});
            // The exact combined text signed, kept for audit beside the document it activated.
            if matches!(mode, G1Signature::SetupApproval { .. }) {
                detail["signed_text"] = serde_json::json!(served_message);
                detail["signed_as"] = serde_json::json!("setup_approval");
            }
            detail
        },
    );
    let mut answer = serde_json::json!({
        "approved": true,
        "schema": "g1",
        "version": doc.mandate.version,
        "safes": doc.mandate.safes,
        "signed_by": format!("{verified:?}"),
        "authorizing_safe": authorizing,
        "provenance": doc.provenance(),
        "atomic": "every configured safe switched to the global schema in one write; there is no state where some evaluate G1 and others per-chain",
    });
    mark_g1_activated(&mut answer, doc.mandate.version);
    Ok((answer, doc.mandate.safes.clone()))
}

/// F3: the limits text no longer matches the connections in effect.
pub(crate) const CONNECTIONS_CHANGED: &str = "The connections shown with these limits changed since you were asked, so nothing was changed. Check your limits again, then sign.";

/// How an activation's signature is checked.
#[derive(Clone, Copy)]
pub(crate) enum G1Signature<'a> {
    /// The limits' own text, served by `/api/pending` ([`message_for_proposal`]).
    Limits,
    /// The combined setup-approval text (`onboard::setup_approval`). Every configured Safe is checked
    /// as for [`Self::Limits`]; a Safe not created yet against its recorded seed and the live factory;
    /// one signer across every Safe, never a wallet Orbit keeps here.
    SetupApproval {
        held: &'a crate::held_addresses::HeldAddresses,
        /// The staged question, used up once every check passed and before the first write.
        consume: Option<&'a SetupConsume>,
        /// The currency bound into the question and named in the signed text, recorded by the
        /// activation commit.
        denomination: &'a str,
    },
}

/// The staged combined question activation uses up.
pub(crate) struct SetupConsume {
    pub state: std::path::PathBuf,
    pub reference: String,
    pub binding: serde_json::Value,
    pub at: i64,
}

/// The limits' own verification: the first governed configured Safe's pinned owners verify the
/// signature, then every other governed Safe must have the same signer as owner.
async fn verify_limits_signature(
    ctx: &PipelineCtx,
    proposal: &crate::indexer::MandateProposal,
    doc: &crate::policy::global::GlobalMandate,
    served_message: &str,
    sig_bytes: &[u8],
    signer_address: Option<alloy::primitives::Address>,
) -> std::result::Result<(alloy::primitives::Address, String), G1ActivationRefusal> {
    let ctx = ctx.clone();
    // The first governed Safe's owner set verifies the signature itself; the same one the pre-check
    // showed (`authorizing_safe_for`).
    let (authorizing, _auth_safe, auth_chain) = match authorizing_safe_for(&ctx, proposal) {
        Ok(t) => t,
        Err(e) => {
            return Err(G1ActivationRefusal::Unprocessable(
                serde_json::json!({ "approved": false, "error": e }),
            ));
        }
    };
    // The authorizing Safe's owners as pinned, after the chain agreed.
    let pinned = owner_pin_gate::pinned_owners(&ctx, &authorizing, owner_read_bound())
        .await
        .map_err(|r| G1ActivationRefusal::Unprocessable(r.body(&authorizing, "approved")))?;
    let verified = match ctx.providers.get(&auth_chain) {
        Ok(provider) => match verify_signature_bounded(
            provider,
            &auth_chain,
            &pinned,
            // The served message: the same String `/api/pending` handed the page.
            served_message,
            sig_bytes,
            signer_address,
            "a global activation signature",
        )
        .await
        {
            Ok(a) => a,
            // A failed owner read says nothing about the signature: retryable and never charged.
            Err(Error::Rpc(_)) => {
                return Err(G1ActivationRefusal::Unprocessable(serde_json::json!({
                    "approved": false,
                    "error": "owners_unreadable",
                    "retryable": true,
                    "explanation": "We couldn't check your wallet right now. Try again in a moment.",
                })));
            }
            Err(e) => {
                return Err(G1ActivationRefusal::Forbidden(serde_json::json!({
                    "approved": false,
                    "error": "owner_signature_invalid",
                    "explanation": owner_pin_gate::with_way_out(&ctx, &authorizing, e.to_string()),
                    "note": "a G1 document is signed over its OWN domain — a signature made for a per-chain mandate over the same bytes will not verify here",
                })));
            }
        },
        Err(e) => {
            return Err(G1ActivationRefusal::Unprocessable(
                serde_json::json!({ "approved": false, "error": format!("provider: {e}") }),
            ));
        }
    };
    // One signature, from a wallet that owns every governed Safe. The authorizing Safe is skipped:
    // the verification above already proved the signer is among its owners.
    let others: Vec<String> = doc
        .mandate
        .safes
        .iter()
        .filter(|s| **s != authorizing)
        .cloned()
        .collect();
    let owner_check =
        require_signer_owns_every_governed_safe(&ctx, &others, verified, OwnerCheckFor::Activation);
    if let Err(refusal) = owner_check.await {
        // Only a wrong signer is the signature's fault (403, charged); unreadable owners and a Safe
        // not run here are 422 and never charged.
        return Err(match refusal.body("approved") {
            (true, v) => G1ActivationRefusal::Forbidden(v),
            (false, v) => G1ActivationRefusal::Unprocessable(v),
        });
    }
    Ok((verified, authorizing))
}

/// The combined text's verification, inside activation, so no MCP tool authorizes on its own.
/// Configured governed Safes: their pinned owners, the first verifying the signature and the rest
/// checked for the same signer. Governed Safes not created yet: the recorded seed, the live pinned
/// factory and the signature against the seed's owners. One signer across all; a wallet Orbit keeps
/// here never counts.
pub(crate) async fn verify_setup_approval_signature(
    ctx: &PipelineCtx,
    doc: &crate::policy::global::GlobalMandate,
    message: &str,
    sig_bytes: &[u8],
    signer_address: Option<alloy::primitives::Address>,
    held: &crate::held_addresses::HeldAddresses,
) -> std::result::Result<(alloy::primitives::Address, String), G1ActivationRefusal> {
    let refused = |r: crate::chat_confirm::Refused, forbidden: bool| {
        let v = serde_json::json!({"approved": false, "error": r.code, "explanation": r.message});
        if forbidden {
            G1ActivationRefusal::Forbidden(v)
        } else {
            G1ActivationRefusal::Unprocessable(v)
        }
    };
    // A setup placeholder (no address yet) is not a Safe that exists.
    let exists = |name: &str| {
        ctx.settings
            .machines
            .get(name)
            .is_some_and(|c| !c.safe.is_zero())
    };
    let mut configured: Vec<String> = doc
        .mandate
        .safes
        .iter()
        .filter(|s| exists(s))
        .cloned()
        .collect();
    configured.sort();
    let predicted: Vec<(String, crate::policy::overlay_scope::SafeBinding)> = doc
        .overlay_scope
        .as_ref()
        .map(|scope| {
            scope
                .safes
                .iter()
                .filter(|(name, b)| b.predicted && !exists(name))
                .map(|(n, b)| (n.clone(), b.clone()))
                .collect()
        })
        .unwrap_or_default();
    // Every governed Safe is either configured or a Safe not created yet.
    if configured.len() + predicted.len() != doc.mandate.safes.len() {
        return Err(refused(
            crate::onboard::setup_approval::NOT_AVAILABLE,
            false,
        ));
    }
    let mut signer: Option<alloy::primitives::Address> = None;
    let mut authorizing = String::new();
    if let Some(first) = configured.first() {
        let cfg = &ctx.settings.machines[first];
        let pinned = owner_pin_gate::pinned_owners(ctx, first, owner_read_bound())
            .await
            .map_err(|r| G1ActivationRefusal::Unprocessable(r.body(first, "approved")))?;
        let provider = ctx
            .providers
            .get(&cfg.chain)
            .map_err(|_| refused(crate::onboard::setup_approval::NETWORK_UNREADABLE, false))?;
        let verified = verify_signature_bounded(
            provider,
            &cfg.chain,
            &pinned,
            message,
            sig_bytes,
            signer_address,
            "the setup approval",
        )
        .await
        .map_err(|e| match e {
            Error::Rpc(_) => refused(crate::onboard::setup_approval::NETWORK_UNREADABLE, false),
            // Which Safe is checked first depends on the names, so this refusal names the way out too.
            _ => {
                let r = crate::onboard::setup_approval::SIGNATURE_INVALID;
                G1ActivationRefusal::Forbidden(serde_json::json!({
                    "approved": false,
                    "error": r.code,
                    "explanation": owner_pin_gate::with_way_out(ctx, first, r.message.into()),
                }))
            }
        })?;
        let others: Vec<String> = configured[1..].to_vec();
        if let Err(refusal) = require_signer_owns_every_governed_safe(
            ctx,
            &others,
            verified,
            OwnerCheckFor::Activation,
        )
        .await
        {
            return Err(match refusal.body("approved") {
                (true, v) => G1ActivationRefusal::Forbidden(v),
                (false, v) => G1ActivationRefusal::Unprocessable(v),
            });
        }
        signer = Some(verified);
        authorizing = first.clone();
    }
    // With an existing confirmed Safe, a Safe not created yet must be created with exactly its
    // wallets and threshold, read on chain now.
    let source = if predicted.is_empty() {
        None
    } else {
        match configured
            .iter()
            .find(|n| ctx.settings.machines[*n].chain == "base")
            .or(configured.first())
        {
            Some(name) => Some(
                crate::onboard::setup_approval::source_owners(ctx, name)
                    .await
                    .map_err(|r| refused(r, false))?,
            ),
            None => None,
        }
    };
    for (name, b) in &predicted {
        let verified = crate::onboard::setup_approval::verify_predicted_signer(
            ctx,
            &b.chain,
            b.chain_id,
            b.safe,
            message,
            sig_bytes,
            signer_address,
            source.as_ref(),
        )
        .await
        .map_err(|r| {
            refused(
                r,
                r.code == crate::onboard::setup_approval::NO_COMMON_OWNER.code,
            )
        })?;
        if signer.is_some_and(|s| s != verified) {
            return Err(refused(
                crate::onboard::setup_approval::NO_COMMON_OWNER,
                true,
            ));
        }
        signer = Some(verified);
        if authorizing.is_empty() {
            authorizing = name.clone();
        }
    }
    let signer =
        signer.ok_or_else(|| refused(crate::onboard::setup_approval::NOT_AVAILABLE, false))?;
    if held.contains(signer) {
        return Err(refused(
            crate::onboard::setup_approval::OPERATOR_SIGNATURE,
            true,
        ));
    }
    Ok((signer, authorizing))
}

/// [`activate_g1_locked`], then, once the activation is committed and `send_lock` is released,
/// record a NAV snapshot for every governed Safe so the fleet's 24h spend can be scaled at once.
/// Never fails or rolls back the activation.
pub(crate) async fn activate_g1_with_signature(
    ctx: &PipelineCtx,
    proposal: &crate::indexer::MandateProposal,
    served_message: &str,
    sig_bytes: &[u8],
    signer_address: Option<alloy::primitives::Address>,
) -> std::result::Result<serde_json::Value, G1ActivationRefusal> {
    let (mut answer, governed) = activate_g1_locked(
        ctx,
        proposal,
        served_message,
        sig_bytes,
        signer_address,
        G1Signature::Limits,
    )
    .await?;
    if !governed.is_empty() {
        answer["snapshots"] =
            snapshot_governed_safes(ctx, &governed, ACTIVATION_SNAPSHOT_READ_TIMEOUT_S).await;
    }
    Ok(answer)
}

/// The limits half of the one-signature setup approval. Same flow as
/// [`activate_g1_with_signature`] (journal, stamp, decimals, `activate_global`, snapshots); only the
/// verification differs: the combined text is verified again here, every Safe included.
/// `activation_keccak` is the combined text's.
pub(crate) async fn activate_g1_presigned(
    ctx: &PipelineCtx,
    proposal: &crate::indexer::MandateProposal,
    signed: &crate::onboard::setup_approval::Signed,
    sig_bytes: &[u8],
    signer_address: Option<alloy::primitives::Address>,
    held: &crate::held_addresses::HeldAddresses,
    consume: Option<&SetupConsume>,
    denomination: &str,
) -> std::result::Result<serde_json::Value, G1ActivationRefusal> {
    // The text is rebuilt here from its parts, and the parts must commit to exactly this proposal;
    // no caller-built text is trusted.
    let changed = || {
        G1ActivationRefusal::Unprocessable(serde_json::json!({
            "approved": false, "error": "confirmation_changed",
            "explanation": crate::chat_confirm::CHANGED.message,
        }))
    };
    if signed.parts.proposal_id != proposal.id
        || signed.parts.mandate_keccak
            != alloy::primitives::keccak256(proposal.mandate_toml.as_bytes())
    {
        return Err(changed());
    }
    let combined_text = signed.text().map_err(|_| changed())?;
    let (mut answer, governed) = activate_g1_locked(
        ctx,
        proposal,
        &combined_text,
        sig_bytes,
        signer_address,
        G1Signature::SetupApproval {
            held,
            consume,
            denomination,
        },
    )
    .await?;
    if !governed.is_empty() {
        let configured: Vec<String> = governed
            .into_iter()
            .filter(|s| ctx.settings.machines.contains_key(s))
            .collect();
        answer["snapshots"] =
            snapshot_governed_safes(ctx, &configured, ACTIVATION_SNAPSHOT_READ_TIMEOUT_S).await;
    }
    Ok(answer)
}

/// Per-Safe budget for the snapshots taken right after an activation: the poller's own.
pub(crate) const ACTIVATION_SNAPSHOT_READ_TIMEOUT_S: u64 =
    crate::portfolio::poller::MACHINE_POLL_TIMEOUT_S;

/// Per-Safe budget for the self-heal read on the WRITE path (no recorded
/// accounting scale): a transaction is waiting behind it, so it is short.
pub(crate) const SELF_HEAL_READ_TIMEOUT_S: u64 = 10;

/// Self-heal on the write path: snapshot the governed Safes that have no recorded accounting scale,
/// each read bounded by [`SELF_HEAL_READ_TIMEOUT_S`] because a transaction is waiting behind it.
///
/// Only the wait is bounded: each read runs in the background on the activation budget
/// ([`first_reading`]), so one that outlasts this wait is still running when the refusal it leads to
/// says Orbit is reading the Safe, and the next call joins it.
pub(crate) async fn self_heal_snapshots(
    ctx: &PipelineCtx,
    missing: &[String],
) -> serde_json::Value {
    first_reading::wait(
        first_reading::start(ctx, missing),
        std::time::Duration::from_secs(SELF_HEAL_READ_TIMEOUT_S),
    )
    .await
}

/// A Safe whose reading was not recorded, why in plain words, and the step that records it.
pub(crate) fn not_recorded_row(safe: &str, reason: &str) -> serde_json::Value {
    serde_json::json!({
        "safe": safe,
        "snapshot": "not_recorded",
        "reason": reason,
        "next": format!("get_portfolio with safe `{safe}` and fresh: true records it"),
    })
}

/// One NAV snapshot per governed Safe this computer runs, in parallel, each bounded by the poller's
/// per-Safe budget. Best-effort: a failed read is reported with the step that records it. Never
/// takes `send_lock`.
pub(crate) async fn snapshot_governed_safes(
    ctx: &PipelineCtx,
    safes: &[String],
    read_timeout_s: u64,
) -> serde_json::Value {
    let reads = safes.iter().map(|safe| async move {
        let outcome: std::result::Result<(), &'static str> = async {
            let cfg = ctx
                .settings
                .machines
                .get(safe)
                .ok_or("this computer does not run this Safe")?;
            let lib = ctx
                .libraries
                .get(safe)
                .ok_or("this Safe's permissions are not loaded yet")?;
            let provider = ctx
                .providers
                .get(&cfg.chain)
                .map_err(|_| "its network is not reachable right now")?;
            tokio::time::timeout(
                std::time::Duration::from_secs(read_timeout_s),
                crate::portfolio::refresh_snapshot_on(
                    safe,
                    cfg,
                    lib,
                    provider,
                    ctx.providers.endpoints(&cfg.chain).unwrap_or(&[]),
                    cfg.read_operator(ctx.operator),
                    &ctx.indexer,
                    ctx.settings.mcp.poll_interval_s,
                ),
            )
            .await
            .map_err(|_| "the read took too long")?
            .map_err(|_| "the read failed")?;
            Ok(())
        }
        .await;
        match outcome {
            Ok(()) => serde_json::json!({"safe": safe, "snapshot": "recorded"}),
            Err(reason) => not_recorded_row(safe, reason),
        }
    });
    serde_json::Value::Array(futures::future::join_all(reads).await)
}

/// The G1 activation answer names its outcome and the version now in force, as every other
/// approval answer does.
fn mark_g1_activated(answer: &mut serde_json::Value, version: impl serde::Serialize) {
    answer["outcome"] = serde_json::json!("activated");
    answer["policy"] = serde_json::json!({ "mandate_version": version });
}

fn authorizing_safe_for(
    ctx: &PipelineCtx,
    p: &crate::indexer::MandateProposal,
) -> std::result::Result<(String, alloy::primitives::Address, String), String> {
    let name = if p.machine == crate::policy::g1_runtime::GLOBAL_PROPOSAL_KEY {
        let doc = crate::policy::global::parse_global(&p.mandate_toml)
            .map_err(|e| format!("stored G1 proposal no longer parses: {e}"))?;
        if doc.mandate.safes.is_empty() {
            return Err("the G1 proposal governs no safes".to_string());
        }
        // The first governed safe this Orbit has configured, in sorted order. The signature is
        // verified against this Safe's owners; ownership of every other governed Safe is checked
        // separately, so it must be one we can read (a document may name a safe this host does not run).
        let mut sorted: Vec<&String> = doc.mandate.safes.iter().collect();
        sorted.sort();
        sorted
            .into_iter()
            .find(|s| ctx.settings.machines.contains_key(*s))
            .cloned()
            .ok_or_else(|| {
                format!(
                    "this G1 proposal governs {:?}, and none of them is configured on this \
                     host — the owner set cannot be read from here",
                    doc.mandate.safes
                )
            })?
    } else {
        p.machine.clone()
    };
    let cfg = ctx
        .settings
        .machines
        .get(&name)
        .ok_or_else(|| format!("unknown safe `{name}` for this proposal"))?;
    Ok((name, cfg.safe, cfg.chain.clone()))
}

/// What the owner is told about who signs a mandate.
pub const WHO_SIGNS: &str = "One signature activates this mandate. Sign with an approval key you \
     control that is on every wallet it covers.";

/// What an owner check is guarding: the words differ, the rule does not.
#[derive(Clone, Copy)]
pub(crate) enum OwnerCheckFor {
    Activation,
    Rollback,
}

impl OwnerCheckFor {
    fn rule(self) -> &'static str {
        match self {
            Self::Activation => {
                "A mandate is activated by one signature from an approval key that controls every wallet it covers."
            }
            Self::Rollback => {
                "Global limits are rolled back by one signature from an approval key that controls every wallet they cover."
            }
        }
    }
    fn nothing_done(self) -> &'static str {
        match self {
            Self::Activation => "Nothing was activated.",
            Self::Rollback => "Nothing was rolled back.",
        }
    }
}

/// How the owner check refuses. Only [`Self::NotOwner`] is the signature's fault; the other three
/// say nothing about the signer, so they are never charged against the signature rate limiter.
pub(crate) enum OwnerCheckRefusal {
    /// The signer does not own every governed Safe (403).
    NotOwner(String),
    /// A governed Safe's owners could not be read (network error or too slow). Retryable (422
    /// `owners_unreadable`).
    Unreadable(String),
    /// A governed Safe is not run by this computer, so its owners cannot be
    /// confirmed here (422 `safe_not_run_here`).
    NotRunHere(String),
    /// A governed Safe's owners are not the recorded ones, or none are recorded. Never the
    /// signature's fault (422). Carries the gate's body.
    NotConfirmed(serde_json::Value),
}

impl OwnerCheckRefusal {
    /// The refusal body, keyed by the route's own result field
    /// (`approved` / `deactivated`), and whether it is the signer's fault.
    fn body(self, result_key: &str) -> (bool, serde_json::Value) {
        let (forbidden, error, retryable, explanation) = match self {
            Self::NotConfirmed(mut v) => {
                v[result_key] = serde_json::json!(false);
                return (false, v);
            }
            Self::NotOwner(m) => (true, "signer_not_owner_of_every_safe", false, m),
            Self::Unreadable(m) => (false, "owners_unreadable", true, m),
            Self::NotRunHere(m) => (false, "safe_not_run_here", false, m),
        };
        let mut v = serde_json::json!({
            "error": error,
            "retryable": retryable,
            "explanation": explanation,
        });
        v[result_key] = serde_json::json!(false);
        (forbidden, v)
    }
}

/// Every on-chain owner read made while `send_lock` is held is bounded, so one hung network cannot
/// stall every send on this computer.
pub(crate) const OWNER_READ_TIMEOUT_S: u64 = 10;

/// [`OWNER_READ_TIMEOUT_S`] as a bound for one pinned-owner read.
pub(crate) fn owner_read_bound() -> std::time::Duration {
    std::time::Duration::from_secs(OWNER_READ_TIMEOUT_S)
}

/// [`activation::verify_signature_over`] bounded by [`OWNER_READ_TIMEOUT_S`]; a read that runs out
/// of time is an RPC failure. A `signer_address` is classified and its EIP-1271 verdict read on a
/// reference connection for `chain` as well as on `provider`; with no reference the hinted path
/// refuses (retryable, never charged).
pub(crate) async fn verify_signature_bounded(
    provider: &crate::chain::RootProvider,
    chain: &str,
    pinned_owners: &[alloy::primitives::Address],
    message: &str,
    signature: &[u8],
    signer_address: Option<alloy::primitives::Address>,
    what: &str,
) -> crate::Result<alloy::primitives::Address> {
    tokio::time::timeout(std::time::Duration::from_secs(OWNER_READ_TIMEOUT_S), async {
        let reference = match signer_address {
            Some(_) => crate::onboard::reference_rpc::reference_provider(chain).await,
            None => None,
        };
        activation::verify_signature_over(
            provider,
            reference.as_ref(),
            pinned_owners,
            message,
            signature,
            signer_address,
            what,
        )
        .await
    })
    .await
    .unwrap_or_else(|_| {
        Err(Error::Rpc(format!(
            "reading the Safe's owner wallets took longer than {OWNER_READ_TIMEOUT_S}s (cannot verify {what})"
        )))
    })
}

/// The activation signer must be an owner of every Safe the document governs, not just of the one
/// whose owner set verified the signature.
pub(crate) fn signer_owns_every_safe(
    signer: alloy::primitives::Address,
    owner_sets: &[(String, Vec<alloy::primitives::Address>)],
    purpose: OwnerCheckFor,
) -> std::result::Result<(), String> {
    let missing: Vec<&str> = owner_sets
        .iter()
        .filter(|(_, owners)| !owners.contains(&signer))
        .map(|(name, _)| name.as_str())
        .collect();
    if missing.is_empty() {
        return Ok(());
    }
    Err(format!(
        "This approval key does not control {}. {} {}",
        missing.join(", "),
        purpose.rule(),
        purpose.nothing_done()
    ))
}

/// The plain sentence for a governed Safe this computer does not run, shared by the refusal and the
/// pre-sign owner list.
fn not_run_here(name: &str, purpose: OwnerCheckFor) -> String {
    format!(
        "Orbit cannot confirm this approval key controls {name}, because this computer does not run that \
         wallet. Sign from the Orbit that runs every wallet this mandate covers. {}",
        purpose.nothing_done()
    )
}

/// The wallets that own every Safe — the only ones that can activate.
/// Sorted and unique; empty when there are no owner sets.
pub(crate) fn owners_of_every_safe(
    sets: &[Vec<alloy::primitives::Address>],
) -> Vec<alloy::primitives::Address> {
    let Some((first, rest)) = sets.split_first() else {
        return Vec::new();
    };
    let mut common: Vec<_> = first
        .iter()
        .copied()
        .filter(|a| rest.iter().all(|s| s.contains(a)))
        .collect();
    common.sort();
    common.dedup();
    common
}

/// Reads every governed Safe's owner set on chain and applies [`signer_owns_every_safe`]. Fails
/// closed: a Safe this computer does not run, or whose owners cannot be read in time, refuses.
/// Each read is bounded by [`OWNER_READ_TIMEOUT_S`] (callers hold `send_lock`).
pub(crate) async fn require_signer_owns_every_governed_safe(
    ctx: &PipelineCtx,
    safes: &[String],
    signer: alloy::primitives::Address,
    purpose: OwnerCheckFor,
) -> std::result::Result<(), OwnerCheckRefusal> {
    require_signer_owns_every_governed_safe_within(
        ctx,
        safes,
        signer,
        purpose,
        std::time::Duration::from_secs(OWNER_READ_TIMEOUT_S),
    )
    .await
}

async fn require_signer_owns_every_governed_safe_within(
    ctx: &PipelineCtx,
    safes: &[String],
    signer: alloy::primitives::Address,
    purpose: OwnerCheckFor,
    bound: std::time::Duration,
) -> std::result::Result<(), OwnerCheckRefusal> {
    // A Safe this computer does not run needs no read: judge those first.
    for name in safes {
        if !ctx.settings.machines.contains_key(name) {
            return Err(OwnerCheckRefusal::NotRunHere(not_run_here(name, purpose)));
        }
    }
    // Read the rest in parallel, so the worst case under `send_lock` is one bound, not one per Safe.
    // Each answer is the pinned owner set, and only once the chain agreed with it.
    let reads = safes
        .iter()
        .map(|name| async move { (name, owner_pin_gate::pinned_owners(ctx, name, bound).await) });
    let mut owner_sets = Vec::with_capacity(safes.len());
    let mut unreadable: Option<&String> = None;
    let mut untrusted: Option<(&String, owner_pin_gate::PinRefusal)> = None;
    for (name, owners) in futures::future::join_all(reads).await {
        match owners {
            Ok(o) => owner_sets.push((name.clone(), o)),
            Err(owner_pin_gate::PinRefusal::Unreadable) => unreadable = unreadable.or(Some(name)),
            Err(r) => untrusted = untrusted.or(Some((name, r))),
        }
    }
    // A readable Safe that proves the signer is not an owner is the
    // signature's fault (403, charged) and outranks an unreadable one.
    signer_owns_every_safe(signer, &owner_sets, purpose).map_err(|words| {
        OwnerCheckRefusal::NotOwner(
            owner_sets
                .iter()
                .filter(|(_, owners)| !owners.contains(&signer))
                .fold(words, |words, (name, _)| {
                    owner_pin_gate::with_way_out(ctx, name, words)
                }),
        )
    })?;
    if let Some((name, refusal)) = untrusted {
        return Err(OwnerCheckRefusal::NotConfirmed(refusal.fields(name)));
    }
    if let Some(name) = unreadable {
        return Err(OwnerCheckRefusal::Unreadable(format!(
            "Orbit could not read who owns {name} right now. {} Please try again in a moment.",
            purpose.nothing_done()
        )));
    }
    Ok(())
}

/// F3: one network's connections as a limits row, in the signed line's words.
fn connections_row(s: &crate::connections_shown::Shown) -> rows::Row {
    rows::Row {
        label: format!("Connections on {}", s.network),
        value: crate::connections_shown::addresses(&s.urls)
            .unwrap_or_default()
            .join(", "),
    }
}

/// Each proposal carries the exact message the server will verify, so no wallet UI reconstructs the
/// format; `message_for_proposal` is the single place the domain is decided. On the error path the
/// field is omitted rather than filled with a plausible-looking string. Shared by the token-gated
/// `/api/pending` and the tokenless `/api/proposed_mandate`. `currencies[i]` is what proposal `i`'s
/// governed Safes count value in ([`limits_currency`]); a missing entry renders amounts as unread.
fn render_proposals(
    proposals: &[crate::indexer::MandateProposal],
    currencies: &[rows::SigningCurrency],
    perps: bool,
    cx: Option<&LimitsTextCx<'_>>,
) -> Vec<serde_json::Value> {
    proposals
        .iter()
        .enumerate()
        .map(|(i, pr)| {
            let currency = currencies
                .get(i)
                .cloned()
                .unwrap_or(rows::SigningCurrency::Unread);
            let mut v = serde_json::to_value(pr).unwrap_or_default();
            if let Some(obj) = v.as_object_mut() {
                match message_for_proposal_in(pr, cx) {
                    Ok(m) => {
                        obj.insert("message_to_sign".into(), serde_json::Value::String(m));
                    }
                    Err(e) => {
                        obj.insert("message_error".into(), serde_json::Value::String(e));
                    }
                }
                obj.insert(
                    "schema".into(),
                    serde_json::Value::String(
                        if pr.machine == crate::policy::g1_runtime::GLOBAL_PROPOSAL_KEY {
                            "g1".into()
                        } else {
                            "per_chain".into()
                        },
                    ),
                );
                // The plain-language rows travel with the message on the same shared seam, so the two
                // pages cannot show a different explanation. Same omit-rather-than-fabricate rule as
                // `message_to_sign`: a mandate this server cannot read gets an error, never a partial list.
                match rows::mandate_rows_for(&pr.mandate_toml, &currency, perps) {
                    Ok(mut r) => {
                        // F3: the connections the text shows, one row each, in the same words.
                        if let (Some(cx), Ok(doc)) = (
                            cx.filter(|_| {
                                pr.machine == crate::policy::g1_runtime::GLOBAL_PROPOSAL_KEY
                            }),
                            crate::policy::global::parse_global(&pr.mandate_toml),
                        ) {
                            r.extend(cx.shown(&doc).iter().map(connections_row));
                        }
                        obj.insert("rows".into(), serde_json::to_value(r).unwrap_or_default());
                    }
                    Err(e) => {
                        obj.insert("rows_error".into(), serde_json::Value::String(e));
                    }
                }
                if let Some(context) = crate::policy::feed_review::for_proposal(pr) {
                    obj.insert(
                        "feed_review".into(),
                        serde_json::to_value(context).unwrap_or_default(),
                    );
                }
            }
            v
        })
        .collect()
}

/// The Safes a mandate document governs: a G1 document's own list, or the
/// per-chain document's one Safe.
fn governed_names(machine: &str, mandate_toml: &str) -> Vec<String> {
    if machine == crate::policy::g1_runtime::GLOBAL_PROPOSAL_KEY {
        crate::policy::global::parse_global(mandate_toml)
            .map(|m| m.mandate.safes)
            .unwrap_or_default()
    } else {
        vec![machine.to_string()]
    }
}

/// What the governed Safes count value in, read live from each Safe's module (the accounting
/// currency the policy enforces the caps in): the currency the signing terms show, and one line per
/// Safe naming the currency and its address. A Safe whose module cannot be read just now, or two
/// Safes that disagree, leave the amounts in a neutral unit with a note. The Safes are read at once,
/// each within [`LIMITS_CURRENCY_READ_TIMEOUT`].
///
/// USDC reads as dollars only when it is the address in Orbit's own chain table
/// (`chain::assets::usdc_for`); package metadata is not a source, since installed manifests cannot
/// be re-verified here. Any other token reads by its own ticker ("125.00 USDC").
pub(crate) async fn limits_currency(
    ctx: &PipelineCtx,
    machine: &str,
    mandate_toml: &str,
) -> (rows::SigningCurrency, Vec<String>) {
    limits_currency_of(ctx, governed_names(machine, mandate_toml)).await
}

/// [`limits_currency`] for the given Safe names (the combined approval reads only the Safes that exist).
pub(crate) async fn limits_currency_of(
    ctx: &PipelineCtx,
    names: Vec<String>,
) -> (rows::SigningCurrency, Vec<String>) {
    use rows::SigningCurrency;
    const UNVERIFIED: &str = "unavailable — current module currency could not be verified";
    let reads = names.into_iter().map(|name| async move {
        let Some(cfg) = ctx.settings.machines.get(&name) else {
            return (
                SigningCurrency::Unread,
                format!("{name}: unavailable (wallet is not configured)"),
            );
        };
        let usdc: Vec<alloy::primitives::Address> = crate::chain::chain_id_for(&cfg.chain)
            .and_then(crate::chain::assets::usdc_for)
            .into_iter()
            .collect();
        let (shown, currency) = match ctx.providers.get(&cfg.chain) {
            Ok(provider) => {
                let read = async {
                    match crate::pipeline::ccy_context(provider, cfg.module).await {
                        Ok((address, _)) if address == alloy::primitives::Address::ZERO => (
                            SigningCurrency::Dollars,
                            crate::portfolio::ORACLE_REFERENCE_CURRENCY.to_string(),
                        ),
                        Ok((address, _)) => {
                            let token = crate::chain::module::IERC20::new(address, provider);
                            let symbol = token.symbol().call().await.ok();
                            let label = symbol.clone().unwrap_or_else(|| "Token".into());
                            (
                                SigningCurrency::from_module(address, &usdc, symbol.as_deref()),
                                format!("{label} ({})", address.to_checksum(None)),
                            )
                        }
                        // Before the setup batch creates the module (no code there yet) of a planned
                        // setup, its currency is the planned one: the US-dollar reference. A module
                        // with code, or a code read that fails, stays unread.
                        Err(_) => {
                            let no_code_yet =
                                alloy::providers::Provider::get_code_at(provider, cfg.module)
                                    .await
                                    .ok()
                                    .map(|c| c.is_empty());
                            let planned = crate::onboard::setup_plan::load(
                                &ctx.settings.state_dir(),
                                &cfg.chain,
                            )
                            .is_ok_and(|p| p.is_some());
                            planned_currency_before_module(no_code_yet, planned)
                                .unwrap_or((SigningCurrency::Unread, UNVERIFIED.into()))
                        }
                    }
                };
                tokio::time::timeout(LIMITS_CURRENCY_READ_TIMEOUT, read)
                    .await
                    .unwrap_or_else(|_| (SigningCurrency::Unread, UNVERIFIED.into()))
            }
            Err(_) => (
                SigningCurrency::Unread,
                "unavailable — network is not configured".into(),
            ),
        };
        (shown, format!("{name} on {}: {currency}", cfg.chain))
    });
    let (per_safe, lines): (Vec<_>, Vec<_>) =
        futures::future::join_all(reads).await.into_iter().unzip();
    (SigningCurrency::common(per_safe), lines)
}

/// Whether perpetuals are in use anywhere on this Orbit: the perps package is installed on a
/// configured Safe, or selected in a recorded setup plan. Unreadable counts as in use, so a perps
/// limit is never hidden where it may apply.
pub(crate) fn perps_in_use(ctx: &PipelineCtx) -> bool {
    let registry = crate::packages::registry::PackageRegistry::new(ctx.settings.registry_dir());
    let state = ctx.settings.state_dir();
    ctx.settings.machines.iter().any(|(name, cfg)| {
        registry.list(name).map_or(true, |list| {
            any_perps_package(list.iter().map(|p| p.package_id.as_str()))
        }) || crate::onboard::setup_plan::load(&state, &cfg.chain).map_or(true, |plan| {
            plan.is_some_and(|p| any_perps_package(p.package_ids.iter().map(String::as_str)))
        })
    })
}

/// Any perps template package (the legacy perps package or the Pro perps layer), from the one list
/// `perp_markets` keeps.
fn any_perps_package<'a>(mut ids: impl Iterator<Item = &'a str>) -> bool {
    ids.any(crate::perp_markets::is_template_package)
}

/// The currency shown for a Safe whose module Orbit's planned setup has not created yet
/// (`no_code_yet`: the code read succeeded and found none): the planned accounting currency, the
/// oracle's US-dollar reference ([`crate::onboard::setup_batch::PLANNED_ACCOUNTING_CURRENCY`]).
/// `None` otherwise, so an unreadable module never reads as dollars.
fn planned_currency_before_module(
    no_code_yet: Option<bool>,
    planned: bool,
) -> Option<(rows::SigningCurrency, String)> {
    (no_code_yet == Some(true)
        && planned
        && crate::onboard::setup_batch::PLANNED_ACCOUNTING_CURRENCY.is_zero())
    .then(|| {
        (
            rows::SigningCurrency::Dollars,
            format!(
                "{} (planned; set when your setup runs)",
                crate::portfolio::ORACLE_REFERENCE_CURRENCY
            ),
        )
    })
}

/// Per-Safe budget for the live currency read beside a mandate an owner is
/// reading: past it the amounts are shown in a neutral unit.
const LIMITS_CURRENCY_READ_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(5);

/// Attach measured denomination without changing the signed mandate or message.
async fn render_proposals_with_currency(
    ctx: &PipelineCtx,
    proposals: &[crate::indexer::MandateProposal],
) -> Vec<serde_json::Value> {
    let mut currencies = Vec::new();
    let mut denominations = Vec::new();
    for proposal in proposals {
        let (c, d) = limits_currency(ctx, &proposal.machine, &proposal.mandate_toml).await;
        currencies.push(c);
        denominations.push(d);
    }
    let mut rendered = render_proposals(
        proposals,
        &currencies,
        perps_in_use(ctx),
        Some(&LimitsTextCx::of(ctx)),
    );
    for (value, denominations) in rendered.iter_mut().zip(denominations) {
        if let Some(rows) = value
            .get_mut("rows")
            .and_then(serde_json::Value::as_array_mut)
        {
            rows.insert(
                0,
                serde_json::json!({"label":"Currency", "value": denominations.join("; ")}),
            );
        }
    }
    rendered
}

/// The fixed signing page an agent may hand the owner in chat: no token in the URL, and every
/// action it can reach is inert without a Safe-owner EIP-191 signature.
async fn proposed_mandate_page(
    State(state): State<AppState>,
    axum::extract::ConnectInfo(peer): axum::extract::ConnectInfo<std::net::SocketAddr>,
) -> axum::response::Response {
    // The unauthenticated reads get the attempt limit.
    if state
        .read_bucket
        .charge(peer.ip(), chrono::Utc::now().timestamp())
    {
        return rate_limited_response();
    }
    (
        [(
            axum::http::header::CONTENT_SECURITY_POLICY,
            page::mandate_csp(),
        )],
        Html(page::MANDATE_PAGE),
    )
        .into_response()
}

/// The one read the signing page needs: pending mandate proposals with their exact messages.
/// Tokenless and narrow: it discloses the proposed mandate's contents, while confirmations, config
/// and breaker state stay behind the token on `/api/pending`.
async fn api_proposed_mandate(
    State(state): State<AppState>,
    axum::extract::ConnectInfo(peer): axum::extract::ConnectInfo<std::net::SocketAddr>,
) -> axum::response::Response {
    if state
        .read_bucket
        .charge(peer.ip(), chrono::Utc::now().timestamp())
    {
        return rate_limited_response();
    }
    let ctx = state.ctx();
    let now = chrono::Utc::now().timestamp();
    let proposals = {
        let guard = ctx.indexer.lock().unwrap();
        guard.list_proposals(now)
    };
    let proposals = match proposals {
        Ok(proposals) => proposals,
        Err(_) => return pending_storage_error(),
    };
    Json(serde_json::json!({ "proposals": render_proposals_with_currency(&ctx, &proposals).await }))
        .into_response()
}

/// Exact authenticated lookup retains terminal records for reload/deep links.
async fn api_proposal_record(
    State(state): State<AppState>,
    Path(id): Path<String>,
    headers: HeaderMap,
) -> axum::response::Response {
    require_auth!(state, headers);
    let ctx = state.ctx();
    let stored = ctx.indexer.lock().unwrap().get_proposal(&id);
    match stored {
        Ok(Some(p)) => {
            let (currency, _) = limits_currency(&ctx, &p.machine, &p.mandate_toml).await;
            let mut values = render_proposals(
                std::slice::from_ref(&p),
                &[currency],
                perps_in_use(&ctx),
                Some(&LimitsTextCx::of(&ctx)),
            );
            let mut value = values.remove(0);
            if proposal_records::enrich(&ctx, &p, &mut value).is_err() {
                return pending_storage_error();
            }
            Json(serde_json::json!({"proposal":value})).into_response()
        }
        Ok(None) => (
            StatusCode::NOT_FOUND,
            Json(serde_json::json!({"error":"unknown_proposal","proposal_id":id})),
        )
            .into_response(),
        Err(_) => pending_storage_error(),
    }
}

async fn api_pending(
    State(state): State<AppState>,
    headers: HeaderMap,
) -> axum::response::Response {
    require_auth!(state, headers);
    let ctx = state.ctx();
    let now = chrono::Utc::now().timestamp();
    let (confirmations, proposals) = {
        let guard = ctx.indexer.lock().unwrap();
        (
            guard.list_pending(None, now),
            guard.list_proposals(now).and_then(|mut proposals| {
                proposals.extend(guard.activating_proposals()?);
                Ok(proposals)
            }),
        )
    };
    let (confirmations, proposals) = match (confirmations, proposals) {
        (Ok(confirmations), Ok(proposals)) => (confirmations, proposals),
        _ => return pending_storage_error(),
    };
    // Every item a human decides on carries a plain-language summary composed server-side; calldata
    // and raw JSON are detail views.
    let confirmations: Vec<serde_json::Value> = confirmations
        .iter()
        .map(|c| {
            let mut v = serde_json::to_value(c).unwrap_or_default();
            if let Some(obj) = v.as_object_mut() {
                obj.insert(
                    "human".into(),
                    serde_json::Value::String(human_confirmation(&state, c)),
                );
            }
            v
        })
        .collect();
    let mut rendered = render_proposals_with_currency(&ctx, &proposals).await;
    for (p, v) in proposals.iter().zip(rendered.iter_mut()) {
        if proposal_records::enrich(&ctx, p, v).is_err() {
            return pending_storage_error();
        }
    }
    let proposals = rendered;
    // Circuit breaker (v0.2): uncleared trips get a plain-language report +
    // a reset action. Escalated trips can ONLY be reset here.
    let breaker_trips: Vec<serde_json::Value> = ctx
        .settings
        .machines
        .keys()
        .filter_map(|m| {
            let guard = ctx.indexer.lock().unwrap();
            let t = guard.latest_breaker_trip(m).ok().flatten()?;
            if t.cleared_unix.is_some() {
                return None;
            }
            let evidence: serde_json::Value = serde_json::from_str(&t.evidence_json).unwrap_or_default();
            Some(serde_json::json!({
                "machine": m,
                "tripped_unix": t.tripped_unix,
                "reason": t.reason,
                "escalated": t.escalated,
                "evidence": evidence,
                "human": format!(
                    "The loss circuit breaker on `{m}` is TRIPPED: {}. While tripped, the agent cannot \
                     increase positions or swap out of the accounting currency; exits stay allowed. {}",
                    t.reason,
                    if t.escalated {
                        "This is an ESCALATED re-trip: it will NOT reset automatically — review the actions below and reset only if you understand the losses."
                    } else {
                        "It resets automatically once the detection window passes clean, or you can reset it now."
                    },
                ),
            }))
        })
        .collect();
    // Loss-check holds (positions whose action could not be checked for
    // loss), read-only. `owner_only` of them lift only by the owner's reset.
    let breaker_holds: Vec<serde_json::Value> = ctx
        .settings
        .machines
        .keys()
        .filter_map(|m| {
            let held = crate::pipeline::breaker::unmeasured_holds(&ctx.indexer, m).ok()?;
            if held.is_empty() {
                return None;
            }
            Some(serde_json::json!({
                "machine": m,
                "positions": held.len(),
                "owner_only": held.iter().filter(|h| h.owner_reset_only).count(),
            }))
        })
        .collect();
    Json(serde_json::json!({
        "confirmations": confirmations,
        "proposals": proposals,
        "breaker_trips": breaker_trips,
        "breaker_holds": breaker_holds,
    }))
    .into_response()
}

/// The answer to an owner write from another origin (or none).
pub(super) fn wrong_origin() -> axum::response::Response {
    (
        StatusCode::FORBIDDEN,
        Json(serde_json::json!({"error":"This page couldn't confirm it's yours. Reload it and try again."})),
    )
        .into_response()
}

fn pending_storage_error() -> axum::response::Response {
    (
        StatusCode::SERVICE_UNAVAILABLE,
        [("cache-control", "no-store")],
        Json(serde_json::json!({"error":"pending_state_unavailable","retryable":true})),
    )
        .into_response()
}

/// Plain-language action summary from the stored summary/sim/policy context.
fn human_confirmation(state: &AppState, c: &crate::indexer::PendingConfirmation) -> String {
    let ctx = state.ctx();
    let summary: serde_json::Value = serde_json::from_str(&c.summary_json).unwrap_or_default();
    let sim: serde_json::Value = serde_json::from_str(&c.sim_json).unwrap_or_default();
    let chain = ctx
        .settings
        .machines
        .get(&c.machine)
        .map(|m| m.chain.clone())
        .unwrap_or_default();

    // Resolve a token address to "SYMBOL" + humanized amount when the
    // metadata cache knows it; fall back to raw units + address.
    let fmt_amount = |token: &str, raw: &str| -> String {
        let meta = ctx
            .indexer
            .lock()
            .unwrap()
            .get_token_meta(&chain, token)
            .ok()
            .flatten();
        match meta {
            Some((symbol, Some(dec))) => {
                let amount = raw
                    .parse::<alloy::primitives::U256>()
                    .map(|v| crate::portfolio::humanize_u256(v, dec))
                    .unwrap_or_else(|_| raw.to_string());
                format!("{} {}", amount, symbol.unwrap_or_else(|| token.to_string()))
            }
            _ => format!("{} units of {}", raw, token),
        }
    };

    let action = match summary["kind"].as_str() {
        Some("swap") => {
            let o = &summary["order"];
            format!(
                "Swap {} → at least {} (swapper id {})",
                fmt_amount(
                    o["input_token"].as_str().unwrap_or("?"),
                    o["input_amount"].as_str().unwrap_or("?")
                ),
                fmt_amount(
                    o["output_token"].as_str().unwrap_or("?"),
                    o["min_output_amount"].as_str().unwrap_or("?")
                ),
                // "?" like its neighbours: swapper 0 is a real id, so it must not double as unreadable.
                o["swapper_id"]
                    .as_u64()
                    .map(|v| v.to_string())
                    .unwrap_or_else(|| "?".into()),
            )
        }
        Some("manage_position") => format!(
            "Manage position: {} {}",
            summary["mgmt_action"].as_str().unwrap_or("?"),
            serde_json::to_string(&summary["mgmt_params"]).unwrap_or_default(),
        ),
        Some("harvest") => format!("Harvest: {}", summary["action"].as_str().unwrap_or("?")),
        other => format!("{} action", other.unwrap_or("unknown")),
    };

    let expected = sim["expected"]
        .as_object()
        .map(|e| {
            format!(
                " Expected value {} (change {}).",
                e.get("value").and_then(|v| v.as_str()).unwrap_or("?"),
                e.get("change").and_then(|v| v.as_str()).unwrap_or("?")
            )
        })
        .unwrap_or_default();

    format!(
        "{} on {}.{} Queued because: {}. Expires {}.",
        action,
        c.machine,
        expected,
        c.reason,
        chrono::DateTime::from_timestamp(c.expires_unix, 0)
            .map(|d| d.to_rfc3339_opts(chrono::SecondsFormat::Secs, true))
            .unwrap_or_default(),
    )
}

async fn confirmation_approve(
    State(state): State<AppState>,
    Path(id): Path<String>,
    headers: HeaderMap,
) -> axum::response::Response {
    require_auth!(state, headers);
    let ctx = state.ctx();
    match crate::pipeline::run_confirmed(
        &ctx,
        &id,
        &crate::pipeline::ReviewResolution::owner_page("approved"),
    )
    .await
    {
        Ok(result) => {
            Json(serde_json::json!({ "approved": true, "result": result })).into_response()
        }
        Err(e) => {
            let mut body = approve_refusal_body(&e);
            // What the review is now: `pending` (it can be approved again: a busy gate, or a
            // recheck that refused only on a wallet's reading), `unresolved` (the send may land),
            // `failed`, ... The card reads it, never the text.
            let status = ctx
                .indexer
                .lock()
                .unwrap()
                .get_pending(&id)
                .ok()
                .flatten()
                .map(|p| p.status);
            if let Some(status) = status {
                body["review"] = status.into();
            }
            (StatusCode::UNPROCESSABLE_ENTITY, Json(body)).into_response()
        }
    }
}

/// The page's answer when an approved review didn't run to a send with a known outcome: the text
/// as before, plus `code` (and `retry` where Orbit can say it) so the card can say which case it is
/// without reading the text. `broadcast_unknown`: the send went out and its outcome isn't known
/// (never sent again by Orbit); `policy_denied`: a check after the signature refused, nothing was
/// sent; `refused`: Orbit refused the input, nothing was sent; `sim_failed`: the check just before
/// sending showed it wouldn't go through, nothing was sent; `other`: anything else. The rule is
/// for the page to pick its sentence, never to show.
pub(crate) fn approve_refusal_body(e: &Error) -> serde_json::Value {
    let mut body = serde_json::json!({ "approved": false, "error": e.to_string() });
    let (code, retry, rule): (String, Option<bool>, Option<String>) = match e {
        Error::PolicyDenied { rule, .. } => {
            ("policy_denied".into(), Some(false), Some(rule.clone()))
        }
        Error::InputRefused { code, .. } => (format!("refused:{code}"), Some(false), None),
        // The re-simulation after the signature: nothing was sent. A swap whose price moved past
        // the approved minimum lands here too (the requote keeps the approved floor).
        Error::SimFailed { code, .. } => ("sim_failed".into(), Some(false), Some(code.clone())),
        _ => match e.server_side_data() {
            Some(d) => {
                // The agent route's advice (an unknown send: never again under a new key).
                if let Some(next) = d["next"].as_str() {
                    body["next"] = next.into();
                }
                (
                    d["code"].as_str().unwrap_or("other").to_owned(),
                    d["retry"].as_bool(),
                    None,
                )
            }
            None => ("other".into(), None, None),
        },
    };
    body["code"] = code.into();
    if let Some(r) = retry {
        body["retry"] = r.into();
    }
    if let Some(r) = rule {
        body["rule"] = r.into();
    }
    body
}

async fn confirmation_reject(
    State(state): State<AppState>,
    Path(id): Path<String>,
    headers: HeaderMap,
) -> axum::response::Response {
    require_auth!(state, headers);
    let ctx = state.ctx();
    let res = {
        let guard = ctx.indexer.lock().unwrap();
        match guard.get_pending(&id) {
            Ok(Some(p)) if p.status == "pending" => match guard.object_pending(&id, None) {
                Ok(true) => Ok(p.machine),
                Ok(false) => Err(Error::InvalidParams(format!(
                    "pending `{id}` is no longer waiting"
                ))),
                Err(e) => Err(e),
            },
            Ok(Some(p)) => Err(Error::InvalidParams(format!(
                "pending `{}` is {}",
                id, p.status
            ))),
            Ok(None) => Err(Error::InvalidParams(format!("unknown pending id `{}`", id))),
            Err(e) => Err(e),
        }
    };
    match res {
        Ok(machine) => {
            // Same attestation shape as record_review_outcome: every review resolution is
            // reconstructable from the ledger.
            let resolution = crate::pipeline::ReviewResolution::owner_page("objected");
            let _ = ctx
                .indexer
                .lock()
                .unwrap()
                .insert_event(&crate::indexer::EventRow {
                    machine: machine.clone(),
                    block: 0,
                    tx_hash: format!("review-outcome:{id}"),
                    log_index: 1,
                    kind: "ReviewOutcomeRecorded".into(),
                    initiator: "human".into(),
                    payload_json: serde_json::to_string(&resolution).unwrap_or_default(),
                    ts_unix: Some(chrono::Utc::now().timestamp()),
                });
            ctx.audit.record(
                "review_outcome",
                &machine,
                "n/a",
                AuditOutcome::ConfirmationRejected,
                &serde_json::json!({ "pending_id": id, "attestation": resolution }).to_string(),
                None,
                None,
                None,
                None,
            );
            Json(serde_json::json!({ "rejected": true })).into_response()
        }
        Err(e) => (
            StatusCode::UNPROCESSABLE_ENTITY,
            Json(serde_json::json!({ "rejected": false, "error": e.to_string() })),
        )
            .into_response(),
    }
}

#[derive(Debug, serde::Deserialize, Default)]
pub(crate) struct ActivationBody {
    /// 0x-hex EIP-191 signature over `activation_message(...)` by a Safe owner.
    pub(crate) signature: Option<String>,
    /// Contract signer (EIP-1271), when the owner is itself a contract.
    pub(crate) signer_address: Option<String>,
}

/// The active G1 document, plus the exact message an owner must sign to roll it back. Read-only;
/// the message is not a capability, since only a Safe-owner signature over it does anything.
fn global_mandate_coverage(
    doc: &crate::policy::global::GlobalMandate,
    settings: &crate::settings::Settings,
) -> serde_json::Value {
    // Active document provenance and its signed identities are required for a
    // positive coverage claim. Names alone cannot bind an address or chain.
    let verified = doc.mandate.activated_by.is_some()
        && doc.mandate.activation_keccak.is_some()
        && doc.overlay_scope.is_some()
        && crate::policy::overlay_scope::validate_settings(doc, settings).is_ok();
    let rows: Vec<_> = settings.machines.iter().map(|(name, cfg)| {
        let chain_id = crate::chain::chain_id_for(&cfg.chain);
        let status = if !verified || chain_id.is_none() || cfg.safe.is_zero() { "unknown" }
            else if doc.overlay_scope.as_ref().is_some_and(|scope|scope.safes.contains_key(name)) { "covered" } else { "uncovered" };
        serde_json::json!({"safe":name,"chain":cfg.chain,"chain_id":chain_id,"address":cfg.safe,"status":status})
    }).collect();
    let uncovered: Vec<_> = rows
        .iter()
        .filter(|r| r["status"] == "uncovered")
        .map(|r| r["safe"].clone())
        .collect();
    let status = if !uncovered.is_empty() {
        "partial"
    } else if !verified || rows.is_empty() || rows.iter().any(|r| r["status"] == "unknown") {
        "unknown"
    } else {
        "covered"
    };
    serde_json::json!({"status":status,"verification":if verified {"active_signed_scope"} else {"unknown"},"safes":rows,"uncovered_safes":uncovered})
}

async fn global_mandate_get(
    State(state): State<AppState>,
    headers: HeaderMap,
) -> axum::response::Response {
    require_auth!(state, headers);
    let ctx = state.ctx();
    let Some(doc) = ctx.mandates.active_global() else {
        // Whether any Safe still has limits of its own: only when none does may the page say that
        // amounts are not limited at all.
        let per_safe_limits = ctx.settings.machines.keys().any(|machine| {
            let mode = crate::pipeline::operating_mode_for(&ctx, machine);
            crate::pipeline::governing_mandate(&ctx, machine, &mode).is_some()
        });
        return Json(serde_json::json!({
            "active": false,
            "schema": "per_chain",
            "per_safe_limits": per_safe_limits,
            "explanation": "Global limits are not configured. Review each wallet’s limits separately.",
        }))
        .into_response();
    };
    let toml_s = match toml::to_string_pretty(&doc) {
        Ok(s) => s,
        Err(e) => {
            return (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(serde_json::json!({ "error": format!("global mandate serialize: {e}") })),
            )
                .into_response();
        }
    };
    Json(serde_json::json!({
        "active": true,
        "schema": "g1",
        "version": doc.mandate.version,
        "safes": doc.mandate.safes,
        "caps": doc.global.caps,
        "coverage": global_mandate_coverage(&doc, &ctx.settings),
        "rows": rows::mandate_rows_for(
            &toml_s,
            &limits_currency(&ctx, crate::policy::g1_runtime::GLOBAL_PROPOSAL_KEY, &toml_s)
                .await
                .0,
            perps_in_use(&ctx),
        )
        .ok(),
        "activated_at": doc.mandate.activated_at,
        "activated_by": doc.mandate.activated_by,
        "source": "active signed global mandate",
        "deactivation_message_to_sign": activation::global_deactivation_message(
            &doc.mandate.safes,
            &toml_s,
        ),
        "note": "rolling back removes EVERY global-NAV cap and returns each safe to its own per-chain mandate. That is a loosening, so it requires a Safe-owner signature over its own domain — an activation signature will not verify here.",
    }))
    .into_response()
}

/// Roll the fleet back to per-chain, behind a Safe-owner signature.
///
/// Deliberately not an MCP tool: removing every global cap is a loosening, and an agent must never
/// be able to perform one on itself.
async fn global_mandate_deactivate(
    State(state): State<AppState>,
    body: Option<Json<ActivationBody>>,
) -> axum::response::Response {
    global_mandate_deactivate_core(state.ctx(), body.map(|Json(b)| b).unwrap_or_default()).await
}

/// The rollback itself, shared by the route and the chat path (`owner_signed_step`
/// end_global_limits). The same Safe-owner signature over the deactivation domain is required either way.
pub(crate) async fn global_mandate_deactivate_core(
    ctx: PipelineCtx,
    body: ActivationBody,
) -> axum::response::Response {
    // No token here: this route is inert without a Safe-owner EIP-191 signature over the
    // deactivation domain, and the signing flow must not need a secret the agent never places in chat.
    //
    // No rate limit: this is the owner's way to stop the agent, so a stranger must not be able to
    // hold it at 429. The way out is never blocked.
    let _proposal_guard = ctx.send_lock.lock().await;
    let inflight = ctx.indexer.lock().unwrap().activating_proposals();
    match inflight {
        Ok(p)
            if p.iter()
                .any(|p| p.machine == crate::policy::g1_runtime::GLOBAL_PROPOSAL_KEY) =>
        {
            return (
                StatusCode::CONFLICT,
                Json(
                    serde_json::json!({"deactivated":false,"error":"activation_recovery_required"}),
                ),
            )
                .into_response();
        }
        Err(_) => return pending_storage_error(),
        _ => {}
    }

    let Some(doc) = ctx.mandates.active_global() else {
        return (
            StatusCode::UNPROCESSABLE_ENTITY,
            Json(serde_json::json!({
                "deactivated": false,
                "error": "no_global_mandate",
                "explanation": "Global limits are not active; there is nothing to roll back.",
            })),
        )
            .into_response();
    };
    let toml_s = match toml::to_string_pretty(&doc) {
        Ok(s) => s,
        Err(e) => {
            return (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(
                    serde_json::json!({ "deactivated": false, "error": format!("serialize: {e}") }),
                ),
            )
                .into_response();
        }
    };

    // Resolved once: the string offered in the refusal body and the string verified below are the same value.
    let served_message = activation::global_deactivation_message(&doc.mandate.safes, &toml_s);

    let Some(sig_hex) = body.signature.as_deref().filter(|s| !s.is_empty()) else {
        return (
            StatusCode::UNAUTHORIZED,
            Json(serde_json::json!({
                "deactivated": false,
                "error": "owner_signature_required",
                "explanation": "rolling back a global mandate removes every global-NAV cap — a loosening. It requires an EIP-191 signature by a Safe owner, exactly like activation; the owner token alone cannot do it (the agent's UID can read that token).",
                "message_to_sign": served_message,
            })),
        )
            .into_response();
    };
    let sig_bytes = match alloy::primitives::hex::decode(sig_hex.trim_start_matches("0x")) {
        Ok(b) => b,
        Err(e) => {
            return (
                StatusCode::UNPROCESSABLE_ENTITY,
                Json(serde_json::json!({ "deactivated": false, "error": format!("signature hex: {e}") })),
            )
                .into_response();
        }
    };
    let signer_address = match body.signer_address.as_deref().map(str::parse) {
        Some(Ok(a)) => Some(a),
        Some(Err(e)) => {
            return (
                StatusCode::UNPROCESSABLE_ENTITY,
                Json(serde_json::json!({ "deactivated": false, "error": format!("signer_address: {e}") })),
            )
                .into_response();
        }
        None => None,
    };

    // The first governed Safe verifies the signature; the owner check below then requires the signer to
    // own every governed Safe, same rule as activation.
    let Some(authorizing) = doc.mandate.safes.first().cloned() else {
        return (
            StatusCode::UNPROCESSABLE_ENTITY,
            Json(serde_json::json!({ "deactivated": false, "error": "the active G1 document governs no safes" })),
        )
            .into_response();
    };
    let Some(mcfg) = ctx.settings.machines.get(&authorizing) else {
        return (
            StatusCode::UNPROCESSABLE_ENTITY,
            Json(serde_json::json!({ "deactivated": false, "error": format!("unknown safe `{authorizing}` in the active G1 document") })),
        )
            .into_response();
    };
    // The authorizing Safe's owners as pinned, after the chain agreed.
    let pinned = match owner_pin_gate::pinned_owners(&ctx, &authorizing, owner_read_bound()).await {
        Ok(o) => o,
        Err(r) => {
            return (
                StatusCode::UNPROCESSABLE_ENTITY,
                Json(r.body(&authorizing, "deactivated")),
            )
                .into_response();
        }
    };
    let verified = match ctx.providers.get(&mcfg.chain) {
        Ok(provider) => match verify_signature_bounded(
            provider,
            &mcfg.chain,
            &pinned,
            &served_message,
            &sig_bytes,
            signer_address,
            "a global mandate rollback",
        )
        .await
        {
            Ok(a) => a,
            // A connection that could not answer says nothing about the signature: retryable.
            Err(Error::Rpc(_)) => {
                return (
                    StatusCode::UNPROCESSABLE_ENTITY,
                    Json(serde_json::json!({
                        "deactivated": false,
                        "error": "owners_unreadable",
                        "retryable": true,
                        "explanation": "We couldn't check your wallet right now. Try again in a moment.",
                    })),
                )
                    .into_response();
            }
            Err(e) => {
                return (
                    StatusCode::FORBIDDEN,
                    Json(serde_json::json!({
                        "deactivated": false,
                        "error": "owner_signature_invalid",
                        "explanation": e.to_string(),
                        "note": "rollback is signed over its OWN domain — a signature made to ACTIVATE this same document will not verify here, which is what stops an authorization to add caps from being replayed to remove them",
                    })),
                )
                    .into_response();
            }
        },
        Err(e) => {
            return (
                StatusCode::UNPROCESSABLE_ENTITY,
                Json(
                    serde_json::json!({ "deactivated": false, "error": format!("provider: {e}") }),
                ),
            )
                .into_response();
        }
    };

    // Same signer rule as activation (an owner of every governed Safe), failing closed the same way.
    // The authorizing Safe was proved by the verification above.
    let others: Vec<String> = doc
        .mandate
        .safes
        .iter()
        .filter(|s| **s != authorizing)
        .cloned()
        .collect();
    let owner_check =
        require_signer_owns_every_governed_safe(&ctx, &others, verified, OwnerCheckFor::Rollback);
    if let Err(refusal) = owner_check.await {
        let (forbidden, v) = refusal.body("deactivated");
        let status = if forbidden {
            StatusCode::FORBIDDEN
        } else {
            StatusCode::UNPROCESSABLE_ENTITY
        };
        return (status, Json(v)).into_response();
    }

    let removed = match ctx.mandates.deactivate_global() {
        Ok(d) => d,
        Err(e) => {
            return (
                StatusCode::UNPROCESSABLE_ENTITY,
                Json(serde_json::json!({ "deactivated": false, "error": "rollback_refused", "explanation": e.to_string() })),
            )
                .into_response();
        }
    };
    tracing::warn!(
        version = removed.mandate.version,
        signer = %verified,
        "G1 rollback authorized by a Safe owner"
    );
    ctx.audit.record(
        "global_mandate_deactivate",
        &authorizing,
        "n/a",
        AuditOutcome::MandateDeactivated,
        &serde_json::json!({
            "version": removed.mandate.version,
            "safes": removed.mandate.safes,
            "signed_by": format!("{verified:?}"),
        })
        .to_string(),
        None,
        None,
        None,
        None,
    );
    crate::activity::mandate_event(
        &ctx,
        &removed.mandate.safes,
        "MandateDeactivated",
        &format!(
            "{}:{}",
            removed.mandate.version,
            chrono::Utc::now().timestamp()
        ),
        serde_json::json!({"schema":"g1","mandate":removed,"signed_by":format!("{verified:?}")}),
    );
    Json(serde_json::json!({
        "deactivated": true,
        "schema": "per_chain",
        "rolled_back_version": removed.mandate.version,
        "safes": removed.mandate.safes,
        "signed_by": format!("{verified:?}"),
        "atomic": "one removal returned EVERY safe to its own per-chain mandate; there is no state where some evaluate G1 and others per-chain",
        "note": "per-safe mandate files were never deleted — each safe is governed again by the mandate it already had. Check each with get_context before acting.",
    }))
    .into_response()
}

/// Validate a mandate's caps against one safe's real accounting decimals: the activation-time check
/// that a syntactically valid cap can be represented where the money moves. A `per_tx` with more
/// fractional digits than the safe's accounting currency carries denies every action, exits
/// included. Both activation paths call this helper (G1: every governed safe, on the projection the
/// engine will evaluate); it needs a chain read, so it lives here and not in the registry.
///
/// `Ok(None)`: decimals read, caps representable. `Ok(Some)`: the decimals read failed (RPC/config);
/// skipped, with a note to stamp as `caps_unvalidated`. `Err(msg)`: decimals read and a cap does not
/// parse there: refuse.
async fn caps_representable_at_safe_decimals(
    ctx: &PipelineCtx,
    machine: &str,
    mandate: &crate::policy::Mandate,
) -> std::result::Result<Option<String>, String> {
    let note = |e: String| {
        format!(
            "caps were NOT validated against `{machine}`'s accounting decimals (could not read \
             them: {e}). If they do not parse there, every action on it will be denied \
             `mandate.unparseable_cap` — check get_context once the RPC is reachable."
        )
    };
    let cfg = match ctx.cfg(machine) {
        Ok(c) => c,
        Err(e) => return Ok(Some(note(e.to_string()))),
    };
    let provider = match ctx.providers.get(&cfg.chain) {
        Ok(p) => p,
        Err(e) => return Ok(Some(note(e.to_string()))),
    };
    // Bounded like every other chain read made under `send_lock`.
    let read = tokio::time::timeout(
        std::time::Duration::from_secs(OWNER_READ_TIMEOUT_S),
        crate::pipeline::ccy_context(provider, cfg.module),
    )
    .await;
    match read {
        Ok(Ok((_, d))) => crate::policy::mandate::validate_mandate_for_safe(mandate, d)
            .map(|_| None)
            .map_err(|e| e.to_string()),
        Ok(Err(e)) => Ok(Some(note(e.to_string()))),
        Err(_) => Ok(Some(note(format!(
            "the read took longer than {OWNER_READ_TIMEOUT_S}s"
        )))),
    }
}

async fn proposal_approve(
    State(state): State<AppState>,
    Path(id): Path<String>,
    axum::extract::ConnectInfo(peer): axum::extract::ConnectInfo<std::net::SocketAddr>,
    body: Option<Json<ActivationBody>>,
) -> axum::response::Response {
    // No token here: activation is inert without a Safe-owner EIP-191 signature over the exact
    // mandate bytes (verified below), so the fixed `/proposed_mandate` URL can be handed to the owner
    // in chat. The limiter counts definitive signature failures only (absent or malformed), never
    // attempts: a valid signature is always served, and an on-chain verification error is not charged
    // because it may be Orbit's own infra.
    let ctx = state.ctx();
    // Recover only this explicitly retried activation; GET never writes.
    {
        let _guard = ctx.send_lock.lock().await;
        let stored = ctx.indexer.lock().unwrap().get_proposal(&id);
        match stored {
            Ok(Some(p)) => {
                if let Err(e) = proposal_records::recover(&ctx, &p) {
                    return (StatusCode::CONFLICT,Json(serde_json::json!({"approved":false,"error":"activation_recovery_required","explanation":e.to_string(),"proposal_id":id}))).into_response();
                }
            }
            Err(_) => return pending_storage_error(),
            _ => {}
        }
    }
    let now = chrono::Utc::now().timestamp();
    let proposal = {
        let guard = ctx.indexer.lock().unwrap();
        guard.get_proposal(&id)
    };
    // Each outcome (activated, already_approved, each failure mode) is separately named, and every
    // response carries the current policy state.
    let proposal = match proposal {
        Ok(Some(p)) if p.status == "pending" && p.expires_unix >= now => p,
        Ok(Some(p)) if p.status == "approved" || p.status == "activated" => {
            return (
                StatusCode::OK,
                Json(already_approved_json(&ctx, &p)),
            )
                .into_response()
        }
        Ok(Some(p)) if p.status == "superseded" => {
            return (
                StatusCode::UNPROCESSABLE_ENTITY,
                Json(serde_json::json!({
                    "approved": false,
                    "outcome": "superseded",
                    "error": "this proposal was superseded by a newer one for the same machine — sign the newest proposal instead",
                    "policy": policy_state_json(&ctx, &p.machine),
                })),
            )
                .into_response()
        }
        Ok(Some(p)) => {
            let outcome = if p.status == "pending" { "expired".to_string() } else { p.status.clone() };
            return (
                StatusCode::UNPROCESSABLE_ENTITY,
                Json(serde_json::json!({
                    "approved": false,
                    "outcome": outcome,
                    "error": format!("proposal is {outcome} — propose a fresh mandate"),
                    "policy": policy_state_json(&ctx, &p.machine),
                })),
            )
                .into_response()
        }
        Err(_) => return pending_storage_error(),
        Ok(None) => {
            return (
                StatusCode::NOT_FOUND,
                Json(serde_json::json!({ "approved": false, "outcome": "unknown", "error": "unknown proposal id" })),
            )
                .into_response()
        }
    };

    // The message, resolved once for this request: the "what should I sign?" refusal body, the
    // per-chain verification and the global verification all use this exact String, the one
    // `/api/pending` served the page.
    let served_message = match message_for_proposal_in(&proposal, Some(&LimitsTextCx::of(&ctx))) {
        Ok(m) => m,
        Err(e) => {
            return (
                StatusCode::UNPROCESSABLE_ENTITY,
                Json(serde_json::json!({ "approved": false, "error": e })),
            )
                .into_response();
        }
    };

    // SECURITY RAIL: activation requires a Safe-owner signature over the exact mandate bytes. The
    // bearer token alone can never activate (it is agent-readable on this host).
    let body = body.map(|Json(b)| b).unwrap_or_default();
    let definitive_failure = || {
        state
            .sig_failures
            .charge(peer.ip(), chrono::Utc::now().timestamp())
    };
    let Some(sig_hex) = body.signature.as_deref().filter(|s| !s.trim().is_empty()) else {
        if definitive_failure() {
            return rate_limited_response();
        }
        return (
            StatusCode::FORBIDDEN,
            Json(serde_json::json!({
                "approved": false,
                "error": "owner_signature_required",
                "explanation": "mandate activation requires an EIP-191 signature by a Safe owner over the activation message — the owner token alone cannot activate (it is readable by the agent's UID)",
                "message_to_sign": served_message,
            })),
        )
            .into_response();
    };
    let sig_bytes = match alloy::primitives::hex::decode(sig_hex.trim_start_matches("0x")) {
        Ok(b) => b,
        Err(e) => {
            if definitive_failure() {
                return rate_limited_response();
            }
            return (
                StatusCode::UNPROCESSABLE_ENTITY,
                Json(
                    serde_json::json!({ "approved": false, "error": format!("signature hex: {e}") }),
                ),
            )
                .into_response();
        }
    };
    let signer_address = match body.signer_address.as_deref().map(str::parse) {
        Some(Ok(a)) => Some(a),
        Some(Err(e)) => {
            if definitive_failure() {
                return rate_limited_response();
            }
            return (
                StatusCode::UNPROCESSABLE_ENTITY,
                Json(
                    serde_json::json!({ "approved": false, "error": format!("signer_address: {e}") }),
                ),
            )
                .into_response();
        }
        None => None,
    };
    // G1 (global) activation. A global proposal is stored under a reserved key no safe can have, so
    // the branch is on identity. It verifies a signature over the global domain; a per-chain
    // signature over the same bytes produces a different message and is refused.
    if proposal.machine == crate::policy::g1_runtime::GLOBAL_PROPOSAL_KEY {
        // Count first: an exhausted source gets the limiter's one response before any verification
        // runs (see `RateBuckets::exhausted`).
        if state
            .sig_failures
            .exhausted(peer.ip(), chrono::Utc::now().timestamp())
        {
            return rate_limited_response();
        }
        return match activate_g1_with_signature(
            &ctx,
            &proposal,
            &served_message,
            &sig_bytes,
            signer_address,
        )
        .await
        {
            Ok(v) => Json(v).into_response(),
            Err(G1ActivationRefusal::Forbidden(v)) => {
                // A failed verification charges the limiter. On exhaustion the limiter speaks, not
                // the signature, since naming the signature would invite trying again.
                if definitive_failure() {
                    return rate_limited_response();
                }
                (StatusCode::FORBIDDEN, Json(v)).into_response()
            }
            Err(G1ActivationRefusal::Unprocessable(v)) => {
                (StatusCode::UNPROCESSABLE_ENTITY, Json(v)).into_response()
            }
        };
    }

    let _proposal_guard = ctx.send_lock.lock().await;
    if let Err(reason) = require_pending_proposal(&ctx, &proposal) {
        return (
            StatusCode::CONFLICT,
            Json(serde_json::json!({"approved":false,"outcome":reason})),
        )
            .into_response();
    }
    let chain = match ctx.settings.machines.get(&proposal.machine) {
        Some(m) => m.chain.clone(),
        None => return (
            StatusCode::UNPROCESSABLE_ENTITY,
            Json(serde_json::json!({ "approved": false, "error": "unknown machine for proposal" })),
        )
            .into_response(),
    };
    // The Safe's owners as pinned, after the chain agreed.
    let pinned =
        match owner_pin_gate::pinned_owners(&ctx, &proposal.machine, owner_read_bound()).await {
            Ok(o) => o,
            Err(r) => {
                return (
                    StatusCode::UNPROCESSABLE_ENTITY,
                    Json(r.body(&proposal.machine, "approved")),
                )
                    .into_response();
            }
        };
    let verified_signer = match ctx.providers.get(&chain) {
        Ok(provider) => {
            match verify_signature_bounded(
                provider,
                &chain,
                &pinned,
                &served_message,
                &sig_bytes,
                signer_address,
                "an activation signature",
            )
            .await
            {
                Ok(a) => a,
                Err(Error::Rpc(_)) => {
                    return (
                        StatusCode::UNPROCESSABLE_ENTITY,
                        Json(serde_json::json!({
                            "approved": false,
                            "error": "owners_unreadable",
                            "retryable": true,
                            "explanation": "We couldn't check your wallet right now. Try again in a moment.",
                        })),
                    )
                        .into_response();
                }
                Err(e) => {
                    return (
                        StatusCode::FORBIDDEN,
                        Json(serde_json::json!({ "approved": false, "error": "owner_signature_invalid", "explanation": e.to_string() })),
                    )
                        .into_response()
                }
            }
        }
        Err(e) => {
            return (
                StatusCode::UNPROCESSABLE_ENTITY,
                Json(serde_json::json!({ "approved": false, "error": format!("provider: {e}") })),
            )
                .into_response();
        }
    };
    tracing::info!(proposal = %id, signer = %verified_signer, "mandate activation signature verified");

    // The caps were validated at a nominal 18 decimals when written; convert them at this safe's real
    // accounting decimals before the signature takes effect, via the shared cap detector. If the chain
    // read fails the activation is not refused: the response says the check could not run.
    let per_chain_mandate = match parse_mandate(&proposal.mandate_toml) {
        Ok(m) => m,
        Err(e) => {
            return (
                StatusCode::UNPROCESSABLE_ENTITY,
                Json(serde_json::json!({ "approved": false, "error": e.to_string() })),
            )
                .into_response();
        }
    };
    // The same check the G1 branch runs, on the one per-chain safe.
    let decimals_note = match caps_representable_at_safe_decimals(
        &ctx,
        &proposal.machine,
        &per_chain_mandate,
    )
    .await
    {
        Ok(note) => note,
        Err(e) => {
            return (
                StatusCode::UNPROCESSABLE_ENTITY,
                Json(serde_json::json!({ "approved": false, "error": e })),
            )
                .into_response();
        }
    };

    if let Err(reason) = require_pending_proposal(&ctx, &proposal) {
        return (
            StatusCode::CONFLICT,
            Json(serde_json::json!({"approved":false,"outcome":reason})),
        )
            .into_response();
    }
    let activate = || -> Result<crate::policy::Mandate> {
        let mut mandate = parse_mandate(&proposal.mandate_toml)?;
        mandate.mandate.activated_at =
            Some(chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true));
        // Persist the unvalidated notice on the mandate, not just in this response.
        mandate.mandate.caps_unvalidated = decimals_note.clone();
        let stamped = toml::to_string_pretty(&mandate).map_err(|e| Error::Internal(e.into()))?;
        proposal_records::begin(&ctx, &proposal, &stamped, "approved")?;
        if let Err(e) = ctx.mandates.activate(&proposal.machine, &mandate) {
            proposal_records::abort_if_uncommitted(&ctx, &proposal)?;
            return Err(e);
        }
        proposal_records::finish(&ctx, &proposal)?;
        Ok(mandate)
    };
    match activate() {
        Ok(activated) => {
            crate::activity::mandate_event(&ctx, std::slice::from_ref(&proposal.machine), "MandateActivated", &id,
                serde_json::json!({"schema":"per_chain","proposal_id":id,"mandate":activated,"signed_by":format!("{verified_signer:?}")}));
            ctx.audit.record(
                "owner_endpoint",
                &proposal.machine,
                "n/a",
                AuditOutcome::MandateActivated,
                &serde_json::json!({
                    "proposal_id": id,
                    "diff": proposal.diff_json,
                    "activation_signer": format!("{verified_signer:?}"),
                    "mandate_keccak": format!("{:?}", activation::mandate_hash(&proposal.mandate_toml)),
                })
                .to_string(),
                None,
                None,
                None,
                None,
            );
            Json(serde_json::json!({
                "approved": true,
                "outcome": "activated",
                "policy": {
                    "active": true,
                    "mandate_version": activated.mandate.version,
                    "activated_at": activated.mandate.activated_at,
                    // Present only when the decimals check could not run.
                    "caps_unvalidated": decimals_note,
                },
            }))
            .into_response()
        }
        // The registry refuses stale (superseded-version) activations: the caller must sign the newest proposal.
        Err(e) if e.to_string().contains("stale activation refused") => (
            StatusCode::CONFLICT,
            Json(serde_json::json!({
                "approved": false,
                "outcome": "stale_version",
                "error": e.to_string(),
                "policy": policy_state_json(&ctx, &proposal.machine),
            })),
        )
            .into_response(),
        Err(e) => (
            StatusCode::UNPROCESSABLE_ENTITY,
            Json(serde_json::json!({ "approved": false, "outcome": "activation_failed", "error": e.to_string() })),
        )
            .into_response(),
    }
}

/// Current policy state for a machine, so activate responses are self-confirming.
pub(crate) fn policy_state_json(
    ctx: &crate::pipeline::PipelineCtx,
    machine: &str,
) -> serde_json::Value {
    // Operating mode via the latest snapshot's guardrails (same source propose_mandate uses);
    // conservative default OPEN.
    let mode = crate::pipeline::operating_mode_for(ctx, machine);
    // The same resolution the engine uses; the description is the shared stamp.
    let mut out = serde_json::Map::new();
    match crate::pipeline::governing_mandate(ctx, machine, &mode) {
        Some((m, stamp)) => {
            out.insert("active".into(), true.into());
            stamp.embed(&mut out);
            out.insert(
                "activated_at".into(),
                serde_json::to_value(m.mandate.activated_at).unwrap_or_default(),
            );
        }
        None => {
            out.insert("active".into(), false.into());
            crate::governance::GovernanceStamp::absent(&mut out);
        }
    }
    serde_json::Value::Object(out)
}

fn require_pending_proposal(
    ctx: &PipelineCtx,
    expected: &crate::indexer::MandateProposal,
) -> std::result::Result<(), String> {
    proposal_records::check_scope(ctx, expected).map_err(|e| e.to_string())?;
    let current = ctx
        .indexer
        .lock()
        .unwrap()
        .get_proposal(&expected.id)
        .map_err(|_| "pending_state_unavailable".to_string())?
        .ok_or_else(|| "unknown".to_string())?;
    if current.machine != expected.machine || current.mandate_toml != expected.mandate_toml {
        return Err("changed_since_review".into());
    }
    if current.status != "pending" {
        return Err(current.status);
    }
    if current.expires_unix < chrono::Utc::now().timestamp() {
        return Err("expired".into());
    }
    Ok(())
}

fn already_approved_json(
    ctx: &PipelineCtx,
    p: &crate::indexer::MandateProposal,
) -> serde_json::Value {
    let mut body = serde_json::json!({"approved":true,"outcome":"already_approved","proposal_id":p.id,
        "explanation":"This proposal was previously activated; no policy was changed by this retry."});
    if p.machine == crate::policy::g1_runtime::GLOBAL_PROPOSAL_KEY {
        body["schema"] = "g1".into();
        if let Ok(doc) = crate::policy::global::parse_global(&p.mandate_toml) {
            body["version"] = doc.mandate.version.into();
            body["safes"] = serde_json::json!(doc.mandate.safes);
        }
        body["current_global_version"] =
            serde_json::json!(ctx.mandates.active_global().map(|d| d.mandate.version));
    } else {
        body["policy"] = policy_state_json(ctx, &p.machine);
    }
    body
}

async fn proposal_reject(
    State(state): State<AppState>,
    Path(id): Path<String>,
    headers: HeaderMap,
) -> axum::response::Response {
    require_auth!(state, headers);
    let ctx = state.ctx();
    let _guard = ctx.send_lock.lock().await;
    let result = ctx
        .indexer
        .lock()
        .unwrap()
        .reject_proposal(&id, chrono::Utc::now().timestamp());
    // The page's decline is in the audit trail too, as the chat's is (`decline_mandate_proposal`).
    let (outcome, audit_code) = match &result {
        Ok(Some(status)) if status == "rejected" => (
            crate::safety::audit_log::AuditOutcome::PolicyEvaluated,
            None,
        ),
        Ok(_) => (
            crate::safety::audit_log::AuditOutcome::Refused,
            Some("proposal_not_pending"),
        ),
        Err(_) => (
            crate::safety::audit_log::AuditOutcome::Errored,
            Some("proposal_unreadable"),
        ),
    };
    ctx.audit.record(
        "mandate_proposal_decline",
        "",
        "n/a",
        outcome,
        &serde_json::json!({"by": "owner", "surface": "owner_page", "proposal_id": id, "code": audit_code})
            .to_string(),
        None,
        None,
        None,
        audit_code,
    );
    let (code, body) = match result {
        Ok(Some(status)) if status == "rejected" => (
            StatusCode::OK,
            serde_json::json!({"rejected":true,"outcome":status,"proposal_id":id}),
        ),
        Ok(Some(status)) => (
            StatusCode::CONFLICT,
            serde_json::json!({"rejected":false,"outcome":status,"proposal_id":id}),
        ),
        Ok(None) => (
            StatusCode::NOT_FOUND,
            serde_json::json!({"rejected":false,"outcome":"unknown","proposal_id":id}),
        ),
        Err(_) => return pending_storage_error(),
    };
    (code, [("cache-control", "no-store")], Json(body)).into_response()
}

async fn breaker_reset(
    State(state): State<AppState>,
    Path(machine): Path<String>,
    gate: Option<axum::Extension<owner_signed::Gate>>,
    headers: HeaderMap,
) -> axum::response::Response {
    require_auth!(state, headers);
    let ctx = state.ctx();
    if !ctx.settings.machines.contains_key(&machine) {
        return (
            StatusCode::NOT_FOUND,
            Json(serde_json::json!({"error": "unknown machine"})),
        )
            .into_response();
    }
    let now = chrono::Utc::now().timestamp();
    // M1: with a signature, exactly what the owner was shown and signed, under the clear's one
    // lock; a hold that lands later stays. Without an owner wallet yet, the token's reset.
    let cleared = match gate.map(|axum::Extension(g)| g) {
        Some(owner_signed::Gate::Signed { facts }) => {
            match crate::pipeline::breaker::owner_reset_as_signed(
                &ctx.indexer,
                &machine,
                &facts,
                now,
            ) {
                Ok(None) => {
                    return (
                        StatusCode::CONFLICT,
                        Json(serde_json::json!({
                            "reset": false,
                            "code": "confirmation_changed",
                            "error": owner_signed::words::CHANGED,
                        })),
                    )
                        .into_response();
                }
                Ok(Some(cleared)) => Ok(cleared),
                Err(e) => Err(e),
            }
        }
        _ => crate::pipeline::breaker::owner_reset(&ctx.indexer, &machine, now),
    };
    match cleared {
        Ok(true) => {
            ctx.audit.record(
                "owner_endpoint",
                &machine,
                "n/a",
                crate::safety::audit_log::AuditOutcome::PolicyEvaluated,
                &serde_json::json!({ "breaker_reset": true, "by": "owner" }).to_string(),
                None,
                None,
                None,
                None,
            );
            Json(serde_json::json!({ "reset": true })).into_response()
        }
        Ok(false) => (
            StatusCode::UNPROCESSABLE_ENTITY,
            Json(serde_json::json!({ "reset": false, "error": "nothing to reset: no uncleared trip and no position on hold" })),
        )
            .into_response(),
        Err(e) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(serde_json::json!({ "reset": false, "error": e.to_string() })),
        )
            .into_response(),
    }
}

/// Boot config for the in-page SPA (RainbowKit/wagmi). Token-authed like the
/// rest of /api. `wc_project_id` is a PUBLIC client id, not a secret — the SPA
/// needs it before it initializes wagmi, so it fetches this first.
async fn api_config(State(state): State<AppState>, headers: HeaderMap) -> axum::response::Response {
    require_auth!(state, headers);
    let ctx = state.ctx();
    Json(serde_json::json!({
        "wc_project_id": ctx.settings.owner.wc_project_id,
        "page": "spa",
        "onboarding_chain": onboarding_chain(&ctx.settings),
        "networks": crate::kit_chain::network_capabilities(),
        // The preset columns, from the one producer; static spec data (see `crate::presets`).
        "presets": crate::presets::served(),
    }))
    .into_response()
}

/// Which chain this Orbit is being set up on, decided here rather than in the browser: the
/// default-context machine's chain (exactly one machine may carry `default_context`; the loader
/// enforces it). `None` when there is none, so the page states what it could not resolve. It does
/// not re-check for an `[rpc_urls]` entry: `Settings::validate` refuses to load such a config.
fn onboarding_chain(settings: &crate::settings::Settings) -> Option<&str> {
    settings
        .machines
        .values()
        .find(|m| m.default_context)
        .map(|m| m.chain.as_str())
}

/// The Safe owner set for a proposal's machine: the addresses the endpoint will accept an activation
/// signature from. Powers the SPA's pre-sign guard (UX only; the authoritative check is the
/// ecrecover and getOwners verification inside `proposal_approve`). An on-chain read failure
/// degrades to `owners: null` rather than pretending the owner set is empty.
async fn proposal_owners(
    State(state): State<AppState>,
    Path(id): Path<String>,
    headers: HeaderMap,
) -> axum::response::Response {
    require_auth!(state, headers);
    let ctx = state.ctx();
    let now = chrono::Utc::now().timestamp();
    let proposal = match ctx.indexer.lock().unwrap().get_proposal(&id) {
        Ok(Some(p)) => p,
        Ok(None) => {
            return (
                StatusCode::NOT_FOUND,
                Json(serde_json::json!({ "error": "unknown proposal id" })),
            )
                .into_response();
        }
        Err(e) => {
            return (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(serde_json::json!({ "error": e.to_string() })),
            )
                .into_response();
        }
    };
    let _ = now;
    let (authorizing, safe, chain) = match authorizing_safe_for(&ctx, &proposal) {
        Ok(t) => t,
        Err(e) => {
            return (
                StatusCode::UNPROCESSABLE_ENTITY,
                Json(serde_json::json!({ "error": e })),
            )
                .into_response();
        }
    };
    let base = serde_json::json!({
        "machine": proposal.machine,
        "authorizing_safe": authorizing,
        "safe": format!("{safe:?}"),
    });
    let provider = match ctx.providers.get(&chain) {
        Ok(p) => p,
        Err(e) => return degraded_owners(base, &e.to_string()),
    };
    let safe_c = crate::chain::module::ISafe::new(safe, provider);
    let owners = match safe_c.getOwners().call().await {
        Ok(o) => o,
        Err(e) => return degraded_owners(base, &format!("getOwners failed: {e}")),
    };
    let threshold = safe_c
        .getThreshold()
        .call()
        .await
        .ok()
        .map(|t| t.to::<u64>());
    let mut out = base;
    out["owners"] = serde_json::json!(owners.iter().map(|a| format!("{a:?}")).collect::<Vec<_>>());
    out["threshold"] = serde_json::json!(threshold);
    // For a G1 proposal, the pre-sign guard lists only wallets that own every governed Safe.
    if proposal.machine == crate::policy::g1_runtime::GLOBAL_PROPOSAL_KEY
        && let Ok(doc) = crate::policy::global::parse_global(&proposal.mandate_toml)
    {
        let mut sets = Vec::new();
        for name in &doc.mandate.safes {
            let Some(cfg) = ctx.settings.machines.get(name) else {
                // Submit always refuses this case, so the page must not invite a signature.
                out["owners"] = serde_json::json!([]);
                out["note"] = serde_json::json!(not_run_here(name, OwnerCheckFor::Activation));
                out["who_signs"] = serde_json::json!(WHO_SIGNS);
                return Json(out).into_response();
            };
            let Ok(p) = ctx.providers.get(&cfg.chain) else {
                return degraded_owners(out, &format!("{name}'s network is not reachable"));
            };
            match crate::chain::module::ISafe::new(cfg.safe, p)
                .getOwners()
                .call()
                .await
            {
                Ok(o) => sets.push(o),
                Err(_) => {
                    return degraded_owners(
                        out,
                        &format!("the owner wallets of {name} could not be read"),
                    );
                }
            }
        }
        out["owners"] = serde_json::json!(
            owners_of_every_safe(&sets)
                .iter()
                .map(|a| format!("{a:?}"))
                .collect::<Vec<_>>()
        );
        out["who_signs"] = serde_json::json!(WHO_SIGNS);
    }
    Json(out).into_response()
}

fn degraded_owners(mut base: serde_json::Value, note: &str) -> axum::response::Response {
    base["owners"] = serde_json::Value::Null;
    base["note"] = serde_json::json!(format!(
        "could not read the Safe owner set on-chain ({note}); the pre-sign guard is unavailable — you may still sign, and the endpoint verifies your signature against the wallets that control the Safe at submit time"
    ));
    Json(base).into_response()
}

#[cfg(feature = "write")]
/// Trade a one-time launch code for the session. The redirect carries the token to the browser
/// privately (never on a command line); the page moves it into session storage and out of history.
async fn owner_launch(
    State(state): State<AppState>,
    headers: HeaderMap,
    axum::extract::Query(q): axum::extract::Query<std::collections::BTreeMap<String, String>>,
) -> axum::response::Response {
    let no_store = [
        (axum::http::header::CACHE_CONTROL, "no-store".to_string()),
        (
            axum::http::header::REFERRER_POLICY,
            "no-referrer".to_string(),
        ),
    ];
    // The route is open (no token yet), but it hands the token on: like every route that does
    // anything, it answers only under a name of the bound address. Checked before the code is
    // redeemed, so a request under another name does not spend it.
    if !host_is_ours(&headers, &state.guard) {
        return (StatusCode::FORBIDDEN, no_store, ELSEWHERE).into_response();
    }
    let dir = state.ctx().settings.state_dir();
    let code = q.get("code").cloned().unwrap_or_default();
    let ok = !code.is_empty()
        && crate::owner_launch::redeem(&dir, &code, chrono::Utc::now().timestamp());
    if !ok {
        return (
            StatusCode::NOT_FOUND,
            no_store,
            "This setup link has expired. Ask your agent to open the setup page again.",
        )
            .into_response();
    }
    (
        StatusCode::SEE_OTHER,
        no_store,
        [(
            axum::http::header::LOCATION,
            // The fragment, never a query string: a fragment never reaches a server, a log or a Referer.
            format!(
                "{}#token={}",
                launch_landing(q.get("rule").map(String::as_str)),
                state.token.trim()
            ),
        )],
    )
        .into_response()
}

#[cfg(test)]
mod launch_landing_tests {
    /// A launch on a known limit lands on Rules with that row; anything else lands on the page.
    #[test]
    fn a_launch_lands_on_the_rule_only_for_a_known_key() {
        assert_eq!(
            super::launch_landing(Some("caps.per_tx")),
            "/?nav_v=1&nav_page=rules&nav_rule=caps.per_tx"
        );
        assert_eq!(
            super::launch_landing(Some("perp-markets")),
            "/?nav_v=1&nav_page=rules&nav_rule=perp-markets"
        );
        assert_eq!(super::launch_landing(Some("x\"><script>")), "/");
        assert_eq!(super::launch_landing(None), "/");
    }
}

/// Where a launch lands: Rules on one row for a key the page opens on, else the page itself. Any
/// other `rule` is dropped, never echoed.
fn launch_landing(rule: Option<&str>) -> String {
    match rule.and_then(crate::owner::plain_words::place_by_key) {
        Some(p) => format!("/?nav_v=1&nav_page=rules&nav_rule={}", p.key),
        None => "/".into(),
    }
}

/// Unauthenticated liveness signal for an external uptime monitor. Returns 200 with per-service
/// heartbeat ages; 503 if the MCP's own poller heartbeat has gone stale. Exposes only liveness,
/// never secrets.
async fn livez(State(state): State<AppState>) -> axum::response::Response {
    let now = chrono::Utc::now().timestamp();
    let dir = match &state.service {
        Some(svc) => crate::reliability::heartbeat_dir_in(&svc.state_dir()),
        None => crate::reliability::heartbeat_dir(),
    };
    let services: Vec<serde_json::Value> = crate::reliability::SERVICES
        .iter()
        .map(|svc| {
            let age = crate::reliability::heartbeat_age(&dir, svc, now);
            serde_json::json!({
                "service": svc,
                "age_s": age,
                // `age == None` means the service has never beaten, which is the worst case.
                "stale": age.map(|a| a > crate::reliability::HEARTBEAT_STALE_S).unwrap_or(true),
                "never_beat": age.is_none(),
            })
        })
        .collect();
    // Not-yet-beaten right after boot counts as ok (the poller's first cycle
    // hasn't landed); a stale beat means the poller wedged.
    let mcp_ok = crate::reliability::heartbeat_age(&dir, "mcp", now)
        .map(|a| a <= crate::reliability::HEARTBEAT_STALE_S)
        .unwrap_or(true);
    let status = if mcp_ok {
        StatusCode::OK
    } else {
        StatusCode::SERVICE_UNAVAILABLE
    };
    (
        status,
        Json(serde_json::json!({
            "ok": mcp_ok,
            "unix": now,
            "services": services,
            // Which server this is. Non-secret by construction (see `token_fingerprint`); `owner-url`
            // compares it before printing a token, so a port collision refuses.
            "owner_token_fp": token_fingerprint(&state.token),
        })),
    )
        .into_response()
}

/// The Owner Console's one route `POST /api/console/{action}` with the tool's JSON args as the
/// body (absent body = `{}`).
///
/// The handler is thin (auth, name lookup, dispatch, status mapping); `console::console_dispatch`
/// decides everything. A typed refusal maps its JSON-RPC code (invalid params 400, internal 500,
/// else 422) and carries the message verbatim; an `is_error` result is 422 with its text; an
/// unknown action is 404 listing the registry; a ceremony-only substrate is 503, named.
async fn console_no_store(
    request: axum::extract::Request,
    next: axum::middleware::Next,
) -> axum::response::Response {
    let mut response = next.run(request).await;
    response.headers_mut().insert(
        axum::http::header::CACHE_CONTROL,
        axum::http::HeaderValue::from_static("no-store"),
    );
    response
}

/// Discover arguments without calling the action or reading private state.
async fn console_schema(
    State(state): State<AppState>,
    Path(action): Path<String>,
    headers: HeaderMap,
) -> axum::response::Response {
    require_auth!(state, headers);
    let Some(resolved) = console::ConsoleAction::from_name(&action) else {
        return (
            StatusCode::NOT_FOUND,
            Json(serde_json::json!({
                "error": format!("unknown console action `{action}`"),
                "actions": console::CONSOLE_ACTIONS.iter().map(|r| r.name).collect::<Vec<_>>(),
            })),
        )
            .into_response();
    };
    let Some(descriptor) = crate::tools::Service::tool_descriptor(resolved.row().mcp_tool) else {
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    };
    let mut value = serde_json::to_value(descriptor).expect("tool descriptor serializes");
    if resolved == console::ConsoleAction::CreateKeystore {
        value["console_response_handling"] = serde_json::json!(
            "Private user interface only: POST returns a recovery backup with paired passphrases. Do not call through agent tools or capture the response in transcripts/logs. For chat key creation use the native MCP or CLI tool, which returns a pointer."
        );
    }
    Json(value).into_response()
}

async fn console_call(
    State(state): State<AppState>,
    Path(action): Path<String>,
    headers: HeaderMap,
    body: Option<Json<serde_json::Value>>,
) -> axum::response::Response {
    require_auth!(state, headers);
    let Some(service) = state.service.as_ref() else {
        return (
            StatusCode::SERVICE_UNAVAILABLE,
            Json(serde_json::json!({
                "error": "console_unavailable",
                "explanation": "this owner endpoint was started without Orbit's tool substrate; the console requires the Service the MCP tools run on",
            })),
        )
            .into_response();
    };
    let Some(resolved) = console::ConsoleAction::from_name(&action) else {
        return (
            StatusCode::NOT_FOUND,
            Json(serde_json::json!({
                "error": format!("unknown console action `{action}`"),
                "actions": console::CONSOLE_ACTIONS.iter().map(|r| r.name).collect::<Vec<_>>(),
            })),
        )
            .into_response();
    };
    // Browser refreshes must originate on the authenticated owner page.
    // Bearer-authenticated non-browser clients need not send Origin.
    if resolved == console::ConsoleAction::RefreshBridgeOperation
        && headers.contains_key("origin")
        && !owner_origin_matches(&headers)
    {
        return (
            StatusCode::FORBIDDEN,
            Json(serde_json::json!({"error":"Owner origin required"})),
        )
            .into_response();
    }
    let input = body
        .map(|Json(v)| v)
        .unwrap_or_else(|| serde_json::json!({}));
    // Handing a network's gas back to Orbit is the owner page's alone: the tool behind this action
    // doesn't know the field, and a paired browser's calls don't come through here.
    #[cfg(feature = "write")]
    if resolved == console::ConsoleAction::GetFundingPlan && input.get("hand_back").is_some() {
        return match own_page_body(&headers, input) {
            Ok(args) => plan_answer(
                crate::heap_future::on_heap(|| service.hand_back_gas_transfer(args)).await,
            ),
            Err(refused) => refused,
        };
    }
    let outcome = if owner_origin_matches(&headers) {
        crate::heap_future::on_heap(|| {
            console::console_dispatch_from_page(service, resolved, input)
        })
        .await
    } else {
        crate::heap_future::on_heap(|| console::console_dispatch(service, resolved, input)).await
    };
    console_response(outcome)
}

/// The console route's answer for one outcome: a refusal keeps its message and data, with the
/// status its code names.
fn console_response(outcome: console::ConsoleOutcome) -> axum::response::Response {
    match outcome {
        console::ConsoleOutcome::Ok(v) => Json(v).into_response(),
        console::ConsoleOutcome::Refused {
            code,
            message,
            data,
        } => {
            let status = match rmcp::model::ErrorCode(code) {
                rmcp::model::ErrorCode::INVALID_PARAMS => StatusCode::BAD_REQUEST,
                rmcp::model::ErrorCode::INTERNAL_ERROR => StatusCode::INTERNAL_SERVER_ERROR,
                _ => StatusCode::UNPROCESSABLE_ENTITY,
            };
            (
                status,
                Json(serde_json::json!({ "error": message, "code": code, "data": data })),
            )
                .into_response()
        }
        console::ConsoleOutcome::ToolError { message } => (
            StatusCode::UNPROCESSABLE_ENTITY,
            Json(console::tool_error_body(&message)),
        )
            .into_response(),
    }
}

/// The wizard's rail for one chain, in the ratified envelope. Every exit is an envelope, including
/// failures, so a surface has one render switch; each refusal picks the outcome whose remedy
/// matches, and the HTTP status follows the envelope. `Rail::validate` runs before emit (an empty
/// `stages`, a `skipped` with a blank `reason` or a `current_stage_id` naming no stage deserialize
/// fine); its failure is `invalid_rail`, never a 500.
async fn onboarding_rail(
    State(state): State<AppState>,
    axum::extract::Query(q): axum::extract::Query<std::collections::BTreeMap<String, String>>,
    headers: HeaderMap,
) -> axum::response::Response {
    require_auth!(state, headers);
    use crate::onboard::envelope::Envelope;

    // Deliberately not an envelope: every envelope outcome carries a non-empty `chain`, and
    // `Envelope::validate` refuses a blank one. A request that named no chain is a bad request, so a
    // consumer classifying the non-envelope body as `malformed` is not misled.
    let Some(chain) = q.get("chain").map(String::as_str).filter(|c| !c.is_empty()) else {
        return (
            StatusCode::BAD_REQUEST,
            Json(serde_json::json!({
                "error": "no `chain` was asked for — this endpoint answers about one chain at a \
                          time, as `?chain=<name>`",
            })),
        )
            .into_response();
    };

    // `CeremonyOnly` has no tool substrate, so nothing can be asked.
    let Some(service) = state.service.as_ref() else {
        return rail_response(Envelope::CouldNotObserve {
            chain: chain.to_string(),
            why: "this server is running in ceremony-only mode and has no tool substrate, so no \
                  setup state can be read"
                .into(),
            actor: crate::onboard::driver_api::Actor::Orbit,
        });
    };

    let ctx = state.ctx();
    // No network connection for this chain is a setting to make, not a read to retry.
    if let Some(no_connection) = no_connection_envelope(
        chain,
        ctx.settings.rpc_urls.contains_key(chain),
        service.has_provider(chain),
    ) {
        return rail_response(no_connection);
    }

    let scope = match crate::onboard::setup_scope::from_query(&q) {
        Ok(v) => crate::onboard::setup_scope::for_read(&service.pipeline().settings, chain, v),
        Err(e) => {
            return rail_response(Envelope::CouldNotObserve {
                chain: chain.into(),
                why: e,
                actor: crate::onboard::driver_api::Actor::User,
            });
        }
    };
    let identity = match crate::onboard::setup_scope::validate_for_read(
        &service.pipeline().settings,
        chain,
        scope.as_ref(),
    ) {
        Ok(v) => v,
        Err(e) => {
            return rail_response(Envelope::CouldNotObserve {
                chain: chain.into(),
                why: e,
                actor: crate::onboard::driver_api::Actor::User,
            });
        }
    };
    // A first-swap quote for a module already recorded is asked alongside the verdicts; one the
    // verdicts adopt in this call is asked after them.
    let module_recorded = || {
        service
            .quick_setup_store()
            .get(
                chain,
                crate::onboard::quick_setup::QuickSetupState::ModuleDeployed,
            )
            .ok()
            .flatten()
            .and_then(|r| r.actual)
            .is_some()
    };
    let module_before = module_recorded();
    #[cfg(feature = "write")]
    // Boxed so the rail handler does not carry both state machines inline.
    let ((operator, safe, verdicts), early_swap) = futures::join!(
        Box::pin(crate::read_timing::timed(
            "rail_verdicts",
            service.quick_setup_verdicts(chain)
        )),
        Box::pin(async {
            if module_before {
                Some(
                    crate::read_timing::timed("rail_first_swap", service.first_swap_status(chain))
                        .await,
                )
            } else {
                None
            }
        }),
    );
    #[cfg(not(feature = "write"))]
    let (operator, safe, verdicts) = service.quick_setup_verdicts(chain).await;
    // This Service's store, never the process-global `Store::at_state_dir`: the marker must come from
    // the same store the verdicts did.
    let running = crate::onboard::progress::read(&service.quick_setup_store(), chain);
    // The recorded plan tier, same store discipline as the marker above.
    let tier = crate::onboard::quick_setup::recorded_tier(&service.quick_setup_store(), chain);
    // The free Working Kit is a first-swap quote once the module exists. `None` means this build does
    // not probe or there is no module yet, not "cannot swap".
    let module_live = module_before || module_recorded();
    #[cfg(feature = "write")]
    let first_swap = match early_swap {
        Some(early) => early,
        None if module_live => service.first_swap_status(chain).await,
        None => None,
    };
    #[cfg(not(feature = "write"))]
    let first_swap = {
        let _ = module_live;
        crate::onboard::first_swap::none_because_this_build_cannot_probe()
    };
    if crate::onboard::setup_scope::validate_for_read(
        &service.pipeline().settings,
        chain,
        scope.as_ref(),
    )
    .as_ref()
    .ok()
        != Some(&identity)
    {
        return rail_response(Envelope::CouldNotObserve {
            chain: chain.into(),
            why: "Setup scope changed during observation; refresh before continuing".into(),
            actor: crate::onboard::driver_api::Actor::User,
        });
    }
    let envelope = checked_rail(
        chain,
        crate::onboard::compose::compose(&verdicts, &running, operator, safe, tier, first_swap),
    );
    let status = if matches!(&envelope, Envelope::Rail { .. }) {
        StatusCode::OK
    } else {
        StatusCode::UNPROCESSABLE_ENTITY
    };
    match crate::onboard::envelope::ScopedEnvelope::new(envelope, identity) {
        Ok(scoped) => (status, Json(scoped)).into_response(),
        Err(why) => rail_response(Envelope::InvalidRail {
            chain: chain.into(),
            why,
            actor: crate::onboard::driver_api::Actor::Orbit,
        }),
    }
}

/// The last `run_quick_setup` lines and stop reason for one chain. Not part of the (frozen) rail
/// contract. Missing is `exists: false`, never a 404.
async fn onboarding_last_run(
    State(state): State<AppState>,
    axum::extract::Query(q): axum::extract::Query<std::collections::BTreeMap<String, String>>,
    headers: HeaderMap,
) -> axum::response::Response {
    require_auth!(state, headers);
    let Some(chain) = q.get("chain").map(String::as_str).filter(|c| !c.is_empty()) else {
        return (
            StatusCode::BAD_REQUEST,
            Json(serde_json::json!({
                "error": "no `chain` was asked for — this endpoint answers about one chain at a \
                          time, as `?chain=<name>`",
            })),
        )
            .into_response();
    };
    let Some(service) = state.service.as_ref() else {
        return Json(serde_json::json!({ "exists": false, "chain": chain })).into_response();
    };
    let scope = match crate::onboard::setup_scope::from_query(&q) {
        Ok(v) => crate::onboard::setup_scope::for_read(&service.pipeline().settings, chain, v),
        Err(e) => {
            return (
                StatusCode::BAD_REQUEST,
                Json(serde_json::json!({"error":e})),
            )
                .into_response();
        }
    };
    let identity = match crate::onboard::setup_scope::validate_for_read(
        &service.pipeline().settings,
        chain,
        scope.as_ref(),
    ) {
        Ok(v) => v,
        Err(e) => {
            return (StatusCode::CONFLICT, Json(serde_json::json!({"error":e}))).into_response();
        }
    };
    // A saved run names no Safe. Without this Safe's own receipts it belongs to another setup.
    let its_own =
        crate::onboard::setup_scope::validate(&service.pipeline().settings, chain, scope.as_ref())
            .is_ok();
    if !its_own {
        return Json(serde_json::json!({ "exists": false, "chain": chain,"setup_scope":identity }))
            .into_response();
    }
    let path = service.quick_setup_store().last_run_path(chain);
    let last = match std::fs::read(path) {
        Ok(bytes) => match serde_json::from_slice::<crate::onboard::last_run::LastRun>(&bytes) {
            Ok(v) if v.chain == chain => Some(v),
            _ => {
                return (
                    StatusCode::SERVICE_UNAVAILABLE,
                    Json(serde_json::json!({"error":"Saved setup request is unreadable"})),
                )
                    .into_response();
            }
        },
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
        Err(_) => {
            return (
                StatusCode::SERVICE_UNAVAILABLE,
                Json(serde_json::json!({"error":"Saved setup request is unavailable"})),
            )
                .into_response();
        }
    };
    match last {
        Some(rec) => {
            // A send reported as failed may still sit in the mempool.
            #[cfg(feature = "write")]
            let send_pending = if rec
                .broadcast
                .as_ref()
                .is_some_and(|b| b.state == "send_failed")
            {
                service.operator_send_pending(chain).await
            } else {
                None
            };
            // The read-only build sends nothing.
            #[cfg(not(feature = "write"))]
            let send_pending: Option<bool> = None;
            // What became of an unconfirmed send.
            #[cfg(feature = "write")]
            let send_fate = match rec.broadcast.as_ref() {
                Some(b) if b.state == "unconfirmed" => service.operator_send_fate(chain, b).await,
                _ => None,
            };
            #[cfg(not(feature = "write"))]
            let send_fate: Option<crate::onboard::last_run::SendFate> = None;
            use crate::onboard::last_run::SendFate;
            // `send_dropped`: true once the send cannot be seen any more (or
            // can never land), false while it may still land, null unknown.
            let send_dropped = send_fate.map(|f| f != SendFate::MayLand);
            let send_replaced = send_fate == Some(SendFate::Replaced);
            let mut v = serde_json::to_value(&rec).unwrap_or(serde_json::json!({}));
            if let Some(obj) = v.as_object_mut() {
                obj.insert("exists".into(), serde_json::json!(true));
                obj.insert("setup_scope".into(), serde_json::json!(identity));
                obj.insert("send_pending".into(), serde_json::json!(send_pending));
                obj.insert("send_dropped".into(), serde_json::json!(send_dropped));
                obj.insert("send_replaced".into(), serde_json::json!(send_replaced));
            }
            Json(v).into_response()
        }
        None => Json(serde_json::json!({ "exists": false, "chain": chain,"setup_scope":identity }))
            .into_response(),
    }
}

#[cfg(feature = "write")]
async fn onboarding_artifact(
    State(state): State<AppState>,
    axum::extract::Query(q): axum::extract::Query<std::collections::BTreeMap<String, String>>,
    headers: HeaderMap,
) -> axum::response::Response {
    require_auth!(state, headers);
    let Some(service) = state.service.as_ref() else {
        return (
            StatusCode::SERVICE_UNAVAILABLE,
            Json(serde_json::json!({"error":"Setup service unavailable"})),
        )
            .into_response();
    };
    let scope = match crate::onboard::setup_scope::from_query(&q) {
        Ok(s) => s,
        Err(e) => {
            return (
                StatusCode::BAD_REQUEST,
                Json(serde_json::json!({"error":e})),
            )
                .into_response();
        }
    };
    let reviewed = match q
        .get("reviewed_batch")
        .map(|v| serde_json::from_str(v))
        .transpose()
    {
        Ok(v) => v,
        Err(e) => {
            return (
                StatusCode::BAD_REQUEST,
                Json(serde_json::json!({"error":e.to_string()})),
            )
                .into_response();
        }
    };
    let args = crate::tools::finalize_setup::SetupArtifactArgs {
        chain: q.get("chain").cloned().unwrap_or_default(),
        setup_scope: scope,
        reviewed_batch: reviewed,
    };
    match service.recover_setup_artifact(&args) {
        Ok(v) => Json(v).into_response(),
        Err(e) => (
            StatusCode::CONFLICT,
            Json(serde_json::json!({"error":crate::redact::scrub(&e.message)})),
        )
            .into_response(),
    }
}

/// The owner page's route for confirming the protection line.
#[cfg(feature = "write")]
pub(crate) const PROTECTION_ACK_ROUTE: &str = "/api/onboarding/protection-ack";

#[cfg(feature = "write")]
#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct ProtectionAckBody {
    safe: String,
    setup_digest: alloy::primitives::B256,
    protection_revision: alloy::primitives::B256,
}

/// The owner, on their own page, confirms the protection line shown on the setup review they are
/// about to approve. Owner token and same origin; the only writer of that consent.
#[cfg(feature = "write")]
async fn onboarding_protection_ack(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: std::result::Result<Json<ProtectionAckBody>, axum::extract::rejection::JsonRejection>,
) -> axum::response::Response {
    require_auth!(state, headers);
    if !owner_origin_matches(&headers) {
        return (
            StatusCode::FORBIDDEN,
            Json(serde_json::json!({"error":"Owner origin required"})),
        )
            .into_response();
    }
    let Ok(Json(args)) = body else {
        return (
            StatusCode::BAD_REQUEST,
            Json(serde_json::json!({"error":"Invalid request"})),
        )
            .into_response();
    };
    let Some(service) = state.service.as_ref() else {
        return (
            StatusCode::SERVICE_UNAVAILABLE,
            Json(serde_json::json!({"error":"Setup service unavailable"})),
        )
            .into_response();
    };
    match service.record_owner_protection_ack(
        &args.safe,
        args.setup_digest,
        args.protection_revision,
    ) {
        Ok(v) => Json(v).into_response(),
        Err(e) => (StatusCode::CONFLICT, Json(serde_json::json!({"error": e}))).into_response(),
    }
}

#[cfg(feature = "write")]
#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct OwnerExportedBody {
    safe: String,
    safe_tx_hash: alloy::primitives::B256,
}

/// Remember that the owner downloaded this reviewed change's file, so the page does not offer the
/// Safe-app route for it after a reload. Only a change Orbit reviewed can be marked.
#[cfg(feature = "write")]
async fn onboarding_exported(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: std::result::Result<Json<OwnerExportedBody>, axum::extract::rejection::JsonRejection>,
) -> axum::response::Response {
    require_auth!(state, headers);
    let Ok(Json(args)) = body else {
        return (
            StatusCode::BAD_REQUEST,
            Json(serde_json::json!({"error":"Invalid request"})),
        )
            .into_response();
    };
    let Some(service) = state.service.as_ref() else {
        return (
            StatusCode::SERVICE_UNAVAILABLE,
            Json(serde_json::json!({"error":"Setup service unavailable"})),
        )
            .into_response();
    };
    let target = match service.reviewed_target(&args.safe, args.safe_tx_hash) {
        Ok(t) => t,
        Err(e) => {
            return (
                StatusCode::CONFLICT,
                Json(serde_json::json!({"error":crate::redact::scrub(&e.message)})),
            )
                .into_response();
        }
    };
    match crate::tools::proposal_journal::record_owner_export(
        &service.state_dir(),
        target.chain_id,
        target.safe,
        target.safe_tx_hash,
    ) {
        Ok(()) => Json(serde_json::json!({"recorded": true})).into_response(),
        Err(e) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(serde_json::json!({"error":e})),
        )
            .into_response(),
    }
}

/// What the Orbit version panel shows: the version this Orbit runs.
async fn self_update_overview(
    State(state): State<AppState>,
    headers: HeaderMap,
) -> axum::response::Response {
    require_auth!(state, headers);
    (
        [("cache-control", "no-store")],
        Json(serde_json::json!({ "version": crate::update_policy::RUNNING_VERSION })),
    )
        .into_response()
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct OwnerUpdateRequest {
    tag: Option<String>,
    #[serde(default)]
    rollback: bool,
}

/// The refusal for a version choice that did not come from the owner page.
const VERSION_CHOICE_REFUSAL: &str =
    "Choose the version on the owner page, or ask your assistant to update it in chat.";

/// The owner installs a chosen version, or goes back to the previous one. Same strict release names
/// as everywhere; the owner is not floored.
async fn self_update_owner(
    State(state): State<AppState>,
    gate: Option<axum::Extension<owner_signed::Gate>>,
    headers: HeaderMap,
    body: std::result::Result<Json<OwnerUpdateRequest>, axum::extract::rejection::JsonRejection>,
) -> axum::response::Response {
    use crate::update_policy::{AttemptOutcome, Caller, Initiator, UpdateRequest};
    require_auth!(state, headers);
    // Every authenticated attempt leaves one audit row.
    let ctx = state.ctx();
    let audit = |requested: &str, outcome: AttemptOutcome| {
        crate::update_policy::audit_attempt(&ctx.audit, Initiator::OwnerPage, requested, &outcome);
    };
    let requested = match &body {
        Ok(Json(r)) => crate::update_policy::requested_label(r.tag.as_deref(), r.rollback),
        Err(_) => "not a release name".to_string(),
    };
    if !owner_origin_matches(&headers) {
        audit(&requested, AttemptOutcome::Refused("owner_origin_required"));
        return (
            StatusCode::FORBIDDEN,
            Json(serde_json::json!({"error": VERSION_CHOICE_REFUSAL})),
        )
            .into_response();
    }
    let refused = |r: crate::update_policy::UpdateRefusal| {
        (
            StatusCode::BAD_REQUEST,
            Json(serde_json::json!({"error": r.message, "code": r.code})),
        )
            .into_response()
    };
    let Ok(Json(request)) = body else {
        audit(&requested, AttemptOutcome::Refused("invalid_request"));
        return refused(crate::update_policy::UpdateRefusal {
            code: "invalid_request",
            message: crate::update_policy::NOT_A_RELEASE.into(),
        });
    };
    let going_back = request.rollback;
    let parsed = UpdateRequest::from_inputs(request.tag.as_deref(), request.rollback);
    // The gate's decision has to fit the request this route read.
    if matches!(gate, Some(axum::Extension(owner_signed::Gate::NotNeeded)))
        && parsed.as_ref().is_ok_and(UpdateRequest::needs_owner_yes)
    {
        audit(
            &requested,
            AttemptOutcome::Refused(owner_signed::REQUIRED_CODE),
        );
        return (
            StatusCode::FORBIDDEN,
            Json(serde_json::json!({
                "error": owner_signed::words::REQUIRED,
                "code": owner_signed::REQUIRED_CODE,
            })),
        )
            .into_response();
    }
    let args = match parsed.and_then(|r| r.script_args(Caller::Owner)) {
        Ok(args) => args,
        Err(r) => {
            audit(&requested, AttemptOutcome::Refused(r.code));
            return refused(r);
        }
    };
    audit(&requested, AttemptOutcome::Started);
    let outcome =
        tokio::task::spawn_blocking(move || crate::host_ops::run_self_update(&args)).await;
    let attempt = match &outcome {
        Ok(run) => AttemptOutcome::of_run(run),
        Err(_) => AttemptOutcome::Failed,
    };
    audit(&requested, attempt.clone());
    match attempt {
        AttemptOutcome::Installed => Json(serde_json::json!({
            "installed": true,
            "note": crate::update_policy::UPDATED_PAGE_NOTE,
        }))
        .into_response(),
        AttemptOutcome::Refused("update_running") => (
            StatusCode::CONFLICT,
            Json(serde_json::json!({"error": crate::update_policy::ALREADY_RUNNING, "code": "update_running"})),
        )
            .into_response(),
        AttemptOutcome::Refused("managed_by_homebrew") => (
            StatusCode::CONFLICT,
            Json(serde_json::json!({"error": crate::update_policy::USE_HOMEBREW, "code": "managed_by_homebrew"})),
        )
            .into_response(),
        AttemptOutcome::Refused("cant_update_in_place") => (
            StatusCode::CONFLICT,
            Json(serde_json::json!({"error": crate::update_policy::NOT_IN_PLACE, "code": "cant_update_in_place"})),
        )
            .into_response(),
        AttemptOutcome::Refused("owner_step_required") => (
            StatusCode::CONFLICT,
            Json(serde_json::json!({
                "error": "The newest release is older than the version you have, so nothing was changed. To go back, enter that version.",
                "code": "newest_is_older",
            })),
        )
            .into_response(),
        _ => (
            StatusCode::UNPROCESSABLE_ENTITY,
            Json(serde_json::json!({
                "error": if going_back {
                    "Orbit couldn't go back, so it stays on the version it has. There may be no earlier version kept on this computer."
                } else {
                    "This version couldn't be installed, so Orbit stays on the version it has. Check the version name and try again."
                },
                "code": "update_failed",
            })),
        )
            .into_response(),
    }
}

/// The owner page's approval of the spending plan.
pub const FUNDING_PLAN_APPROVE: &str = "/api/onboarding/funding-plan/approve";

/// The key spending-plan approvals are tagged with, derived from the owner page's token, so a plan
/// file written without that token can't be marked approved. The key is 32 bytes (a hash of the
/// token); a missing or empty token gives none and fails closed. The token never leaves this function.
pub fn funding_plan_approval_key(
    settings: &crate::settings::Settings,
) -> std::result::Result<[u8; 32], String> {
    let unavailable = || "Your owner page isn't set up yet, so a spending plan can't be approved.";
    let token = std::fs::read_to_string(&settings.owner.token_file).map_err(|_| unavailable())?;
    let token = token.trim();
    // Any token the owner page accepts gives a key; an empty or missing one gives none.
    if token.is_empty() {
        return Err(unavailable().into());
    }
    Ok(derive_funding_plan_key(token.as_bytes()))
}

/// The derivation behind [`funding_plan_approval_key`].
pub(crate) fn derive_funding_plan_key(token: &[u8]) -> [u8; 32] {
    alloy::primitives::keccak256(
        [b"orbit-funding-plan-approval-key/1\n".as_slice(), token].concat(),
    )
    .0
}

/// The owner confirmed "Fund gas from Orbit wallet" for the amount the page showed
/// (`get_add_network_gas_check`'s revision and `gas_top_up.total_wei`). Owner token and same origin,
/// never an agent tool. 200 `{accepted, job}`; 409 `{error, data:{code, retry}}` with code
/// `changed`, `running`, `unavailable` or the gas route's own refusal code.
#[cfg(feature = "write")]
async fn onboarding_confirm_base_gas_top_up(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: std::result::Result<
        Json<crate::tools::base_gas_top_up::ConfirmBaseGasTopUp>,
        axum::extract::rejection::JsonRejection,
    >,
) -> axum::response::Response {
    require_auth!(state, headers);
    if !owner_origin_matches(&headers) {
        return (
            StatusCode::FORBIDDEN,
            Json(serde_json::json!({"error":"This page couldn't confirm it's yours. Reload it and try again."})),
        )
            .into_response();
    }
    let Ok(Json(body)) = body else {
        return (
            StatusCode::BAD_REQUEST,
            Json(serde_json::json!({"error":"This confirmation couldn't be read. Reload the page and try again."})),
        )
            .into_response();
    };
    let Some(service) = state.service.as_ref() else {
        return (
            StatusCode::SERVICE_UNAVAILABLE,
            Json(serde_json::json!({"error":"Orbit isn't ready yet. Try again in a moment."})),
        )
            .into_response();
    };
    match service.confirm_base_gas_top_up(body).await {
        Ok(v) => Json(v).into_response(),
        Err(r) => (
            StatusCode::from_u16(r.status).unwrap_or(StatusCode::CONFLICT),
            Json(serde_json::json!({
                "error": r.message,
                "data": {"code": r.code, "retry": r.code != "unavailable"},
            })),
        )
            .into_response(),
    }
}

/// The owner's "Set aside and start fresh". The Service method re-checks everything under a lock and
/// records the outcome in the audit log.
#[cfg(feature = "write")]
async fn onboarding_set_aside_wallets(
    State(state): State<AppState>,
    gate: Option<axum::Extension<owner_signed::Gate>>,
    headers: HeaderMap,
) -> axum::response::Response {
    require_auth!(state, headers);
    if !owner_origin_matches(&headers) {
        return (
            StatusCode::FORBIDDEN,
            Json(serde_json::json!({"error":"Owner origin required"})),
        )
            .into_response();
    }
    let Some(service) = state.service.as_ref() else {
        return (
            StatusCode::SERVICE_UNAVAILABLE,
            Json(serde_json::json!({"error":"Setup service unavailable"})),
        )
            .into_response();
    };
    // Review LOW 3: exactly the wallets the owner signed for, checked under the set-aside lock.
    let signed = match gate.map(|axum::Extension(g)| g) {
        Some(owner_signed::Gate::Signed { facts }) => Some(facts),
        _ => None,
    };
    match service
        .set_aside_unused_wallets_as_signed(signed.as_ref())
        .await
    {
        Ok(v) => Json(v).into_response(),
        Err(r) => (
            StatusCode::CONFLICT,
            Json(serde_json::json!({
                "error": r.message,
                "data": {"code": r.code, "folder": r.folder},
            })),
        )
            .into_response(),
    }
}

/// The owner's approval of exactly the spending plan the page showed (its digest). An owner-page
/// action (owner token and same origin), never an agent tool; the plan's rules are in
/// `onboard::funding_plan`.
#[cfg(feature = "write")]
#[derive(Debug, serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct FundingPlanApproval {
    digest: alloy::primitives::B256,
}

#[cfg(feature = "write")]
async fn onboarding_approve_funding_plan(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: std::result::Result<Json<FundingPlanApproval>, axum::extract::rejection::JsonRejection>,
) -> axum::response::Response {
    require_auth!(state, headers);
    if !owner_origin_matches(&headers) {
        return (
            StatusCode::FORBIDDEN,
            Json(serde_json::json!({"error":"This page couldn't confirm it's yours. Reload it and try again."})),
        )
            .into_response();
    }
    let Ok(Json(body)) = body else {
        return (
            StatusCode::BAD_REQUEST,
            Json(serde_json::json!({"error":"This approval couldn't be read. Reload the page and try again."})),
        )
            .into_response();
    };
    let Some(service) = state.service.as_ref() else {
        return (
            StatusCode::SERVICE_UNAVAILABLE,
            Json(serde_json::json!({"error":"Orbit isn't ready yet. Try again in a moment."})),
        )
            .into_response();
    };
    match service.approve_funding_plan_for_owner(body.digest).await {
        Ok(v) => Json(v).into_response(),
        Err(e) => (
            StatusCode::CONFLICT,
            Json(serde_json::json!({"error": crate::redact::scrub(&e)})),
        )
            .into_response(),
    }
}

/// The owner page ends Orbit's own gas transfer to a network, so the person can send it
/// themselves. Under the console's path, but a route of its own: no agent tool stands behind it,
/// and a paired browser, which reaches console actions only, never does.
pub const END_PLAN_GAS_TRANSFER: &str = "/api/console/end_plan_gas_transfer";

/// Owner origin, a readable body and a running service, for the two calls about who sends a
/// network's gas. The token is checked before.
#[cfg(feature = "write")]
fn own_page_body<T: serde::de::DeserializeOwned>(
    headers: &HeaderMap,
    body: serde_json::Value,
) -> std::result::Result<T, axum::response::Response> {
    if !owner_origin_matches(headers) {
        return Err((
            StatusCode::FORBIDDEN,
            Json(serde_json::json!({"error":"This page couldn't confirm it's yours. Reload it and try again."})),
        )
            .into_response());
    }
    serde_json::from_value(body).map_err(|_| {
        (
            StatusCode::BAD_REQUEST,
            Json(serde_json::json!({"error":"This request couldn't be read. Reload the page and try again."})),
        )
            .into_response()
    })
}

#[cfg(feature = "write")]
fn plan_answer(
    answer: std::result::Result<serde_json::Value, crate::tools::funding_plan_tools::PlanRefused>,
) -> axum::response::Response {
    console_response(match answer {
        Ok(v) => console::ConsoleOutcome::Ok(v),
        Err(e) => console::unwrap_result(Err(e.to_mcp())),
    })
}

#[cfg(feature = "write")]
async fn end_plan_gas_transfer(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: Option<Json<serde_json::Value>>,
) -> axum::response::Response {
    require_auth!(state, headers);
    let args = match own_page_body(&headers, body.map(|Json(v)| v).unwrap_or_default()) {
        Ok(args) => args,
        Err(refused) => return refused,
    };
    let Some(service) = state.service.as_ref() else {
        return (
            StatusCode::SERVICE_UNAVAILABLE,
            Json(serde_json::json!({"error":"Orbit isn't ready yet. Try again in a moment."})),
        )
            .into_response();
    };
    plan_answer(crate::heap_future::on_heap(|| service.end_plan_gas_transfer(args)).await)
}

/// The owner page's one signature for the spending plan and the limits. Owner token and same
/// origin, like every setup approval route; the wallet signature over the combined text is what
/// authorizes, verified again inside activation.
pub const SETUP_APPROVAL_QUESTION: &str = "/api/onboarding/setup-approval/question";
/// The answer to [`SETUP_APPROVAL_QUESTION`].
pub const SETUP_APPROVAL_APPROVE: &str = "/api/onboarding/setup-approval/approve";

#[cfg(feature = "write")]
#[derive(Debug, serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct SetupApprovalQuestion {}

#[cfg(feature = "write")]
#[derive(Debug, serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct SetupApprovalAnswer {
    confirm: String,
    signature: String,
    #[serde(default)]
    signer_address: Option<String>,
}

/// A refusal from the setup-approval core, in the page's shape: the plain sentence, its code, and
/// (when the two signatures are the way on) what to do instead.
#[cfg(feature = "write")]
fn setup_approval_refusal(e: rmcp::ErrorData) -> axum::response::Response {
    let code = e
        .data
        .as_ref()
        .and_then(|d| d["code"].as_str())
        .unwrap_or("refused")
        .to_string();
    let status = if code == "owner_signature_invalid" || code == "operator_signature" {
        StatusCode::FORBIDDEN
    } else {
        StatusCode::CONFLICT
    };
    // Every refusal a second try of the same signature can't change goes to the two separate steps.
    let two_signatures = matches!(
        code.as_str(),
        "combined_too_long"
            | "combined_not_available"
            | "no_common_owner"
            | "predicted_safe_owners_differ"
            | "predicted_from_earlier_install"
            | "limits_currency_unreadable"
    );
    (
        status,
        Json(serde_json::json!({
            "error": crate::redact::scrub(&e.message),
            "code": code,
            "two_signatures": two_signatures,
        })),
    )
        .into_response()
}

#[cfg(feature = "write")]
async fn onboarding_setup_approval_question(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: std::result::Result<Json<SetupApprovalQuestion>, axum::extract::rejection::JsonRejection>,
) -> axum::response::Response {
    require_auth!(state, headers);
    if !owner_origin_matches(&headers) {
        return (
            StatusCode::FORBIDDEN,
            Json(serde_json::json!({"error":"This page couldn't confirm it's yours. Reload it and try again."})),
        )
            .into_response();
    }
    if body.is_err() {
        return (
            StatusCode::BAD_REQUEST,
            Json(serde_json::json!({"error":"This request couldn't be read. Reload the page and try again."})),
        )
            .into_response();
    }
    let Some(service) = state.service.as_ref() else {
        return (
            StatusCode::SERVICE_UNAVAILABLE,
            Json(serde_json::json!({"error":"Orbit isn't ready yet. Try again in a moment."})),
        )
            .into_response();
    };
    match service
        .present_setup_approval(crate::tools::setup_approval_tools::Surface::OwnerPage)
        .await
    {
        Ok(mut v) => {
            // The page signs in the owner's own wallet: no link to paste.
            if let Some(o) = v.as_object_mut() {
                for chat_only in ["signing_link", "tell_the_user", "paste_rule", "next"] {
                    o.remove(chat_only);
                }
            }
            Json(v).into_response()
        }
        Err(e) => setup_approval_refusal(e),
    }
}

#[cfg(feature = "write")]
async fn onboarding_setup_approval_approve(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: std::result::Result<Json<SetupApprovalAnswer>, axum::extract::rejection::JsonRejection>,
) -> axum::response::Response {
    require_auth!(state, headers);
    if !owner_origin_matches(&headers) {
        return (
            StatusCode::FORBIDDEN,
            Json(serde_json::json!({"error":"This page couldn't confirm it's yours. Reload it and try again."})),
        )
            .into_response();
    }
    let Ok(Json(body)) = body else {
        return (
            StatusCode::BAD_REQUEST,
            Json(serde_json::json!({"error":"This approval couldn't be read. Reload the page and try again."})),
        )
            .into_response();
    };
    let Some(service) = state.service.as_ref() else {
        return (
            StatusCode::SERVICE_UNAVAILABLE,
            Json(serde_json::json!({"error":"Orbit isn't ready yet. Try again in a moment."})),
        )
            .into_response();
    };
    match service
        .submit_setup_approval(
            crate::tools::setup_approval_tools::Surface::OwnerPage,
            &body.confirm,
            &body.signature,
            body.signer_address.as_deref(),
        )
        .await
    {
        Ok(v) => Json(v).into_response(),
        Err(e) => setup_approval_refusal(e),
    }
}

/// The owner's module-wait choice from the setup step or a permissions update. An owner-page action
/// (owner token and same origin), never an agent tool. Records the choice only; the batch that sets
/// it is prepared again by the page and signed by the owner.
#[cfg(feature = "write")]
async fn setup_module_cooldown(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: std::result::Result<Json<ModuleCooldownChoice>, axum::extract::rejection::JsonRejection>,
) -> axum::response::Response {
    require_auth!(state, headers);
    if !owner_origin_matches(&headers) {
        return (
            StatusCode::FORBIDDEN,
            Json(serde_json::json!({"error":"Owner origin required"})),
        )
            .into_response();
    }
    let Ok(Json(choice)) = body else {
        return (
            StatusCode::BAD_REQUEST,
            Json(serde_json::json!({"error":"Invalid choice"})),
        )
            .into_response();
    };
    let Some(service) = state.service.as_ref() else {
        return (
            StatusCode::SERVICE_UNAVAILABLE,
            Json(serde_json::json!({"error":"Setup service unavailable"})),
        )
            .into_response();
    };
    if !crate::setup::cooldowns::can_save(choice.chain_id) {
        return (
            StatusCode::BAD_REQUEST,
            Json(serde_json::json!({"error":"Unknown network"})),
        )
            .into_response();
    }
    let seconds = match module_cooldown_seconds(&choice) {
        Ok(seconds) => seconds,
        // Both or neither is a mistake of the caller, not a sentence for the person.
        Err(e) => {
            let for_the_person = choice.seconds.is_some() != choice.care_level.is_some();
            return cooldown_refusal(&e, for_the_person);
        }
    };
    let source = if choice.care_level.is_some() {
        crate::setup::cooldowns::WaitSource::CareLevel
    } else {
        crate::setup::cooldowns::WaitSource::Owner
    };
    match crate::setup::cooldowns::save_from(&service.state_dir(), choice.chain_id, seconds, source)
    {
        Ok(()) => {
            let mut saved = serde_json::json!({"saved": true, "seconds": seconds});
            if let Some(level) = choice
                .care_level
                .as_deref()
                .and_then(crate::onboard::quick_setup::normalize_preset)
            {
                saved["care_level"] = serde_json::json!(level);
            }
            Json(saved).into_response()
        }
        // Not written: the page says what the person can do next.
        Err(e) => cooldown_refusal(&e, false),
    }
}

/// A refused wait. The page shows `data.owner_words`, never `error`; without them it uses its own
/// sentence.
#[cfg(feature = "write")]
fn cooldown_refusal(why: &str, for_the_person: bool) -> axum::response::Response {
    let mut body = serde_json::json!({"error": why});
    if for_the_person {
        body["data"] = serde_json::json!({"owner_words": why});
    }
    (StatusCode::BAD_REQUEST, Json(body)).into_response()
}

/// The page sends either the seconds or the care level, never both; the care level sets the wait
/// (`wait_for_care_level`).
#[cfg(feature = "write")]
fn module_cooldown_seconds(choice: &ModuleCooldownChoice) -> std::result::Result<u64, String> {
    match (choice.seconds, choice.care_level.as_deref()) {
        (Some(seconds), None) => crate::setup::cooldowns::validate(seconds).map(|()| seconds),
        (None, Some(level)) => crate::setup::cooldowns::wait_for_care_level_name(level)
            .ok_or_else(|| "Choose a care level: cautious, balanced or active.".to_string()),
        _ => Err("Send either the wait or the care level.".to_string()),
    }
}

#[cfg(feature = "write")]
#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct ModuleCooldownChoice {
    chain_id: u64,
    #[serde(default)]
    seconds: Option<u64>,
    #[serde(default)]
    care_level: Option<String>,
}

#[cfg(all(test, feature = "write"))]
mod setup_approval_refusal_tests {
    /// A combined-approval refusal that a second try can't change sends the page to the two separate
    /// signatures.
    #[tokio::test]
    async fn a_refusal_that_cannot_change_offers_the_two_signatures() {
        let body = |code: &'static str| async move {
            let e =
                rmcp::ErrorData::invalid_params("no", Some(serde_json::json!({ "code": code })));
            let r = super::setup_approval_refusal(e);
            let bytes = axum::body::to_bytes(r.into_body(), 1 << 16).await.unwrap();
            serde_json::from_slice::<serde_json::Value>(&bytes).unwrap()
        };
        for code in [
            "combined_too_long",
            "combined_not_available",
            "no_common_owner",
            "predicted_safe_owners_differ",
            "predicted_from_earlier_install",
            "limits_currency_unreadable",
        ] {
            assert_eq!(body(code).await["two_signatures"], true, "{code}");
        }
        for code in ["owner_signature_invalid", "confirmation_changed", "refused"] {
            assert_eq!(body(code).await["two_signatures"], false, "{code}");
        }
    }
}

#[cfg(all(test, feature = "write"))]
mod module_cooldown_choice_tests {
    use super::{ModuleCooldownChoice, module_cooldown_seconds};

    fn choice(v: serde_json::Value) -> ModuleCooldownChoice {
        serde_json::from_value(v).unwrap()
    }

    /// `{chain_id, care_level}` sets the care level's wait; `{chain_id, seconds}` still works; both or
    /// neither refuse.
    #[test]
    fn the_route_takes_the_care_level_or_the_seconds() {
        let level = choice(serde_json::json!({"chain_id": 8453, "care_level": "balanced"}));
        assert_eq!(module_cooldown_seconds(&level), Ok(120));
        let level = choice(serde_json::json!({"chain_id": 8453, "care_level": "Cautious"}));
        assert_eq!(module_cooldown_seconds(&level), Ok(600));
        let seconds = choice(serde_json::json!({"chain_id": 8453, "seconds": 1800}));
        assert_eq!(module_cooldown_seconds(&seconds), Ok(1800));
        for bad in [
            serde_json::json!({"chain_id": 8453}),
            serde_json::json!({"chain_id": 8453, "seconds": 30, "care_level": "active"}),
            serde_json::json!({"chain_id": 8453, "care_level": "reckless"}),
        ] {
            assert!(
                module_cooldown_seconds(&choice(bad.clone())).is_err(),
                "{bad}"
            );
        }
        assert!(
            serde_json::from_value::<ModuleCooldownChoice>(
                serde_json::json!({"chain_id": 8453, "minutes": 2})
            )
            .is_err()
        );
    }
}

#[cfg(feature = "write")]
async fn onboarding_finalize(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: std::result::Result<
        Json<crate::tools::finalize_setup::SetupArtifactArgs>,
        axum::extract::rejection::JsonRejection,
    >,
) -> axum::response::Response {
    require_auth!(state, headers);
    if !owner_origin_matches(&headers) {
        return (
            StatusCode::FORBIDDEN,
            Json(serde_json::json!({"error":"Owner origin required"})),
        )
            .into_response();
    }
    let Ok(Json(args)) = body else {
        return (
            StatusCode::BAD_REQUEST,
            Json(serde_json::json!({"error":"Invalid setup finalization request"})),
        )
            .into_response();
    };
    let Some(service) = state.service.as_ref() else {
        return (
            StatusCode::SERVICE_UNAVAILABLE,
            Json(serde_json::json!({"error":"Setup service unavailable"})),
        )
            .into_response();
    };
    match service.finalize_setup_artifact(&args).await {
        Ok(v) => {
            // The setup executed; protection turns on under the consent its review disclosed, off this
            // request (the page's protection read shows it running or done).
            #[cfg(feature = "write")]
            if let Some(machine) = args.reviewed_batch.as_ref().map(|id| id.safe.clone()) {
                let service = service.clone();
                tokio::spawn(async move {
                    let _ = service.enable_protection_after_setup(&machine).await;
                });
            }
            Json(v).into_response()
        }
        Err(e) => (
            StatusCode::CONFLICT,
            // The code tells the page whether trying again can help.
            Json(serde_json::json!({"error":crate::redact::scrub(&e.message),
                "code":e.data.as_ref().map(|d| d["code"].clone())})),
        )
            .into_response(),
    }
}

/// `validate` before emit, as its own function so the refusal is reachable by a test with a
/// hand-built invalid rail.
fn checked_rail(
    chain: &str,
    rail: crate::onboard::driver_api::Rail,
) -> crate::onboard::envelope::Envelope {
    use crate::onboard::envelope::Envelope;
    match rail.validate() {
        Ok(()) => Envelope::Rail {
            chain: chain.to_string(),
            rail,
        },
        // Orbit's own bug, named as such rather than a 500.
        Err(why) => Envelope::InvalidRail {
            chain: chain.to_string(),
            why,
            actor: crate::onboard::driver_api::Actor::Orbit,
        },
    }
}

/// The rail's answer when Orbit has no network connection for `chain` (no `[rpc_urls]` entry, or
/// none loaded yet): `not_addressable`, said in plain words with the next step, never a retryable
/// "could not observe".
fn no_connection_envelope(
    chain: &str,
    configured: bool,
    loaded: bool,
) -> Option<crate::onboard::envelope::Envelope> {
    if configured && loaded {
        return None;
    }
    let network = crate::kit_chain::display_name(chain);
    Some(crate::onboard::envelope::Envelope::NotAddressable {
        chain: chain.to_string(),
        why: format!(
            "Orbit has no network connection set for {network} yet, so it can't check it. \
             Choose how Orbit connects to {network}, then continue."
        ),
        actor: crate::onboard::driver_api::Actor::User,
    })
}

/// Serialize an envelope, with the HTTP status following the outcome: `200` for a rail, `422` for the
/// refusals; a refusal is never a bare status code with no body.
fn rail_response(e: crate::onboard::envelope::Envelope) -> axum::response::Response {
    let status = match &e {
        crate::onboard::envelope::Envelope::Rail { .. } => StatusCode::OK,
        _ => StatusCode::UNPROCESSABLE_ENTITY,
    };
    match serde_json::to_value(&e) {
        Ok(v) => (status, Json(v)).into_response(),
        // Serializing an envelope cannot fail in practice; handled without `unwrap`.
        Err(err) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(serde_json::json!({
                "outcome": "could_not_observe",
                "chain": e.chain(),
                "why": format!("the rail could not be serialized: {err}"),
                "actor": "kit",
            })),
        )
            .into_response(),
    }
}

/// How a route may be reached. The boundary is per-route, decided by what the route can do without
/// the owner's private key.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Exposure {
    /// Bearer token required (`require_auth!` in the handler). The default: these routes read
    /// privileged state or act on the token alone, and the agent's UID can read the token file, so
    /// they are the human-in-the-loop rail.
    TokenGated,
    /// No token, no state the token protects: static shells and liveness.
    Open,
    /// No token, deliberately: the route is inert without a Safe-owner EIP-191 signature (verified in
    /// the handler), or is the narrow read that signing flow needs. What it discloses without a token
    /// is the proposed mandate's contents.
    SignatureGated,
    /// DIA-3418: the bearer token and a Safe owner's wallet signature for exactly this request
    /// (`owner_signed`), checked before the handler runs. The token alone shows nothing about who is
    /// asking; a token-only request is refused with 403 `owner_signature_required`.
    OwnerSigned(owner_signed::Scope),
}

/// The route registry. `router` builds from this table and `mount` panics on an undeclared entry, so
/// a route cannot exist without a row here. A route added later is `TokenGated` until declared
/// otherwise.
pub const ROUTES: &[(&str, &str, Exposure)] = &[
    ("GET", "/", Exposure::Open),
    // The page's own script (no inline script under the page's CSP).
    ("GET", page::SCRIPT_ROUTE, Exposure::Open),
    ("GET", "/livez", Exposure::Open),
    // The browser is opened here with a one-time code, never with the owner token. Inert without a
    // live code (single use, seconds); it answers 404, never the token-401.
    #[cfg(feature = "write")]
    ("GET", "/launch", Exposure::Open),
    ("GET", "/proposed_mandate", Exposure::SignatureGated),
    ("GET", "/api/proposed_mandate", Exposure::SignatureGated),
    ("GET", "/api/config", Exposure::TokenGated),
    ("GET", "/api/settings/safe/{machine}", Exposure::TokenGated),
    (
        "POST",
        "/api/settings/safe/{machine}/label",
        Exposure::TokenGated,
    ),
    // The owner confirms the wallets that control a Safe (owner origin required in the handler).
    (
        "POST",
        "/api/settings/safe/{machine}/wallets/confirm",
        Exposure::TokenGated,
    ),
    (
        "GET",
        "/api/settings/module/{machine}",
        Exposure::TokenGated,
    ),
    (
        "POST",
        "/api/settings/module/{machine}",
        Exposure::TokenGated,
    ),
    ("GET", "/api/settings/rpcs", Exposure::TokenGated),
    // DIA-3418: a changed connection list on a network with a Safe needs the owner's signature.
    (
        "POST",
        "/api/settings/rpcs",
        Exposure::OwnerSigned(owner_signed::Scope::Always),
    ),
    ("GET", "/api/settings/safe-service", Exposure::TokenGated),
    (
        "POST",
        "/api/settings/safe-service",
        Exposure::OwnerSigned(owner_signed::Scope::Always),
    ),
    // DIA-3421: where a Safe's protection wallet is kept changes who can pause the agent.
    (
        "POST",
        "/api/settings/guardian/{machine}",
        Exposure::OwnerSigned(owner_signed::Scope::Always),
    ),
    // DIA-3417 / DIA-3544: only the owner lets Orbit use its stopped Hyperliquid key again
    // ("I placed these" when Hyperliquid showed orders Orbit didn't send).
    (
        "POST",
        "/api/hyperliquid/{machine}/resume",
        Exposure::OwnerSigned(owner_signed::Scope::Always),
    ),
    // DIA-3417 (owner Q7 b): "I also trade this account myself" on is signed; off is one click.
    (
        "POST",
        "/api/hyperliquid/{machine}/self-trading",
        Exposure::OwnerSigned(owner_signed::Scope::Always),
    ),
    // The notice (with "I also trade this account myself") goes away; an alert never does.
    (
        "POST",
        "/api/hyperliquid/{machine}/notice-seen",
        Exposure::TokenGated,
    ),
    ("GET", version_check::VERSION_ROUTE, Exposure::TokenGated),
    ("GET", "/api/settings/watchdog", Exposure::TokenGated),
    // DIA-3418: only a loosening needs the owner's signature; tightening stays one click.
    (
        "POST",
        "/api/settings/watchdog",
        Exposure::OwnerSigned(owner_signed::Scope::Always),
    ),
    ("GET", "/api/recovery/status", Exposure::TokenGated),
    (
        "POST",
        "/api/recovery/download",
        Exposure::OwnerSigned(owner_signed::Scope::Always),
    ),
    // DIA-3545: "I saved it" with the download's own code stays one click; without it, the owner signs.
    (
        "POST",
        "/api/recovery/acknowledge",
        Exposure::OwnerSigned(owner_signed::Scope::UnlessBackupCode),
    ),
    ("GET", "/api/pending", Exposure::TokenGated),
    (
        "POST",
        "/api/confirmations/{id}/approve",
        Exposure::OwnerSigned(owner_signed::Scope::Always),
    ),
    (
        "POST",
        "/api/confirmations/{id}/reject",
        Exposure::TokenGated,
    ),
    (
        "POST",
        "/api/proposals/{id}/approve",
        Exposure::SignatureGated,
    ),
    ("GET", "/api/proposals/{id}/owners", Exposure::TokenGated),
    ("GET", "/api/proposals/{id}", Exposure::TokenGated),
    ("POST", "/api/proposals/{id}/reject", Exposure::TokenGated),
    ("GET", "/api/global-mandate", Exposure::TokenGated),
    (
        "POST",
        "/api/global-mandate/deactivate",
        Exposure::SignatureGated,
    ),
    (
        "POST",
        "/api/breaker/{machine}/reset",
        Exposure::OwnerSigned(owner_signed::Scope::Always),
    ),
    // The wizard's rail. The path is contract (`envelope::PATH`). Token-gated like every other
    // privileged read: the rail discloses the operator's address, the Safe under construction and the
    // reader's own receipts.
    ("GET", crate::onboard::envelope::PATH, Exposure::TokenGated),
    ("GET", crate::onboard::last_run::PATH, Exposure::TokenGated),
    #[cfg(feature = "write")]
    ("GET", "/api/onboarding/artifact", Exposure::TokenGated),
    #[cfg(feature = "write")]
    ("POST", "/api/onboarding/finalize", Exposure::TokenGated),
    // The owner downloaded a reviewed change's file: an owner-page route, never an agent tool.
    #[cfg(feature = "write")]
    ("POST", "/api/onboarding/exported", Exposure::TokenGated),
    // The owner confirms the protection line their setup review showed: consent for automatic
    // protection (owner token and same origin), never an agent tool.
    #[cfg(feature = "write")]
    ("POST", PROTECTION_ACK_ROUTE, Exposure::TokenGated),
    // Set aside never-used saved wallets. Moves key files, so owner-page only (owner token and same
    // origin); the read is the `check_unused_wallets` tool.
    #[cfg(feature = "write")]
    (
        "POST",
        "/api/onboarding/set-aside-wallets",
        Exposure::OwnerSigned(owner_signed::Scope::Always),
    ),
    // The owner's module-wait choice. Owner token and same origin.
    #[cfg(feature = "write")]
    ("POST", crate::setup::cooldowns::ROUTE, Exposure::TokenGated),
    // The owner approves the spending plan. Owner token and same origin; never an agent tool.
    #[cfg(feature = "write")]
    // DIA-3418: outside first setup (one combined signature) the plan alone needs the owner's signature.
    (
        "POST",
        FUNDING_PLAN_APPROVE,
        Exposure::OwnerSigned(owner_signed::Scope::Always),
    ),
    // The owner confirms the Base gas top-up amount shown when adding a network. Owner token and same
    // origin; never an agent tool.
    #[cfg(feature = "write")]
    (
        "POST",
        crate::tools::base_gas_top_up::CONFIRM_ROUTE,
        Exposure::TokenGated,
    ),
    // One signature for the plan and the limits. Owner token and same origin; the wallet signature
    // authorizes.
    #[cfg(feature = "write")]
    ("POST", SETUP_APPROVAL_QUESTION, Exposure::TokenGated),
    #[cfg(feature = "write")]
    ("POST", SETUP_APPROVAL_APPROVE, Exposure::TokenGated),
    // The owner's access code (owner token and same origin).
    ("POST", access_code_route::ROUTE, Exposure::TokenGated),
    ("POST", checkout_route::ROUTE, Exposure::TokenGated),
    // One-step automatic renewal (owner token and same origin; the wallet signature authorizes).
    #[cfg(feature = "write")]
    ("POST", renewal_route::ROUTE, Exposure::TokenGated),
    // The Owner Console. One route; `{action}` is a row of `console::CONSOLE_ACTIONS`, and the body is
    // the tool's own JSON args. Token-gated; the tool behind it applies its own gates. POST for reads
    // too: the body is decoded by rmcp's own `parse_json_object`, so an input-shape refusal is
    // word-identical on both surfaces.
    ("POST", console::CONSOLE_ROUTE, Exposure::TokenGated),
    // Owner token and same origin; it only ever stops a send.
    #[cfg(feature = "write")]
    ("POST", END_PLAN_GAS_TRANSFER, Exposure::TokenGated),
    // GET describes arguments only; it never calls the action.
    ("GET", console::CONSOLE_ROUTE, Exposure::TokenGated),
    // The owner's own update step. Installing a chosen version or going back is refused to the
    // agent's `self_update` tool (owner token and same origin).
    ("GET", SELF_UPDATE_ROUTE, Exposure::TokenGated),
    // DIA-3418: going back needs the owner's signature; moving forward stays one click.
    (
        "POST",
        SELF_UPDATE_ROUTE,
        Exposure::OwnerSigned(owner_signed::Scope::Always),
    ),
    // The agent's running/paused state and the owner's Pause (owner token and same origin). The same
    // flag as `set_execution_paused`.
    #[cfg(feature = "write")]
    ("GET", agent_state::ROUTE, Exposure::TokenGated),
    #[cfg(feature = "write")]
    ("POST", agent_state::ROUTE, Exposure::TokenGated),
    // Home's summary, Needs you and Activity in the owner's words, and clearing a failed attempt.
    #[cfg(feature = "write")]
    ("GET", portal_routes::HOME_ROUTE, Exposure::TokenGated),
    #[cfg(feature = "write")]
    ("GET", protection_status::ROUTE, Exposure::TokenGated),
    #[cfg(feature = "write")]
    ("GET", portal_routes::NEEDS_YOU_ROUTE, Exposure::TokenGated),
    #[cfg(feature = "write")]
    ("GET", portal_routes::ACTIVITY_ROUTE, Exposure::TokenGated),
    #[cfg(feature = "write")]
    (
        "POST",
        portal_routes::DISMISS_ROUTE,
        Exposure::OwnerSigned(owner_signed::Scope::Always),
    ),
    // The Rules and Billing pages' reads.
    #[cfg(feature = "write")]
    ("GET", portal_routes::RULES_ROUTE, Exposure::TokenGated),
    #[cfg(feature = "write")]
    ("GET", portal_routes::RECIPIENTS_ROUTE, Exposure::TokenGated),
    #[cfg(feature = "write")]
    ("GET", portal_routes::BILLING_ROUTE, Exposure::TokenGated),
    #[cfg(feature = "write")]
    (
        "GET",
        portal_routes::PLAN_LAYOUT_ROUTE,
        Exposure::TokenGated,
    ),
    // The pending-changes badge and tray read.
    #[cfg(feature = "write")]
    (
        "GET",
        portal_routes::PENDING_CHANGES_ROUTE,
        Exposure::TokenGated,
    ),
    // Pause is both an off-chain flag and this optional on-chain step.
    #[cfg(feature = "write")]
    ("GET", onchain_pause::ROUTE, Exposure::TokenGated),
    #[cfg(feature = "write")]
    ("POST", onchain_pause::ROUTE, Exposure::TokenGated),
    // Stop for good: one owner step removes Orbit's keys from the wallet on a network.
    #[cfg(feature = "write")]
    ("GET", stop_for_good_route::ROUTE, Exposure::TokenGated),
    #[cfg(feature = "write")]
    ("POST", stop_for_good_route::ROUTE, Exposure::TokenGated),
    // Browsers paired through the remote portal (relay protocol §4.1a): list, end one.
    ("GET", portal_pairings_route::ROUTE, Exposure::TokenGated),
    ("DELETE", portal_pairings_route::ROUTE, Exposure::TokenGated),
    // DIA-3418: the question for one owner-signed request (nothing changes).
    ("POST", owner_signed::BEGIN_ROUTE, Exposure::TokenGated),
];

/// The owner's update route (Settings, Wallet, Orbit version).
pub const SELF_UPDATE_ROUTE: &str = "/api/self-update";

fn mount(r: Router<AppState>, method: &str, path: &str) -> Router<AppState> {
    match (method, path) {
        ("GET", "/") => r.route(path, get(index)),
        ("GET", page::SCRIPT_ROUTE) => r.route(path, get(owner_script)),
        ("GET", "/livez") => r.route(path, get(livez)),
        #[cfg(feature = "write")]
        ("GET", "/launch") => r.route(path, get(owner_launch)),
        ("GET", "/proposed_mandate") => r.route(path, get(proposed_mandate_page)),
        ("GET", "/api/proposed_mandate") => r.route(path, get(api_proposed_mandate)),
        ("GET", "/api/config") => r.route(path, get(api_config)),
        ("GET", "/api/settings/safe/{machine}") => r.route(path, get(safe_overview)),
        ("POST", "/api/settings/safe/{machine}/label") => r.route(path, post(safe_label)),
        ("POST", "/api/settings/safe/{machine}/wallets/confirm") => {
            r.route(path, post(safe_owners_confirm))
        }
        ("GET", "/api/settings/module/{machine}") => r.route(path, get(module_overview)),
        ("POST", "/api/settings/module/{machine}") => r.route(path, post(module_change)),
        ("GET", "/api/settings/rpcs") => r.route(path, get(rpc_overview)),
        ("POST", "/api/settings/rpcs") => r.route(path, post(rpc_save)),
        ("GET", "/api/settings/safe-service") => r.route(
            path,
            get(safe_service_overview).layer(axum::middleware::from_fn(console_no_store)),
        ),
        ("POST", "/api/settings/safe-service") => r.route(
            path,
            post(safe_service_save)
                .layer(axum::extract::DefaultBodyLimit::max(8192))
                .layer(axum::middleware::from_fn(console_no_store)),
        ),
        ("POST", "/api/hyperliquid/{machine}/resume")
        | ("POST", "/api/hyperliquid/{machine}/self-trading")
        | ("POST", "/api/hyperliquid/{machine}/notice-seen") => r.route(
            path,
            post(hyperliquid_answer)
                .layer(axum::extract::DefaultBodyLimit::max(8192))
                .layer(axum::middleware::from_fn(console_no_store)),
        ),
        ("POST", "/api/settings/guardian/{machine}") => r.route(
            path,
            post(guardian_save)
                .layer(axum::extract::DefaultBodyLimit::max(8192))
                .layer(axum::middleware::from_fn(console_no_store)),
        ),
        ("GET", version_check::VERSION_ROUTE) => r.route(
            path,
            get(version_check::version_get).layer(axum::middleware::from_fn(console_no_store)),
        ),
        ("GET", "/api/settings/watchdog") => r.route(
            path,
            get(watchdog_overview).layer(axum::middleware::from_fn(console_no_store)),
        ),
        ("POST", "/api/settings/watchdog") => r.route(
            path,
            post(watchdog_apply)
                .layer(axum::extract::DefaultBodyLimit::max(8192))
                .layer(axum::middleware::from_fn(console_no_store)),
        ),
        ("GET", "/api/recovery/status") => r.route(
            path,
            get(recovery_status).layer(axum::middleware::from_fn(console_no_store)),
        ),
        ("POST", "/api/recovery/download") => r.route(path, post(recovery_download)),
        ("POST", "/api/recovery/acknowledge") => r.route(path, post(recovery_acknowledge)),
        ("GET", "/api/pending") => r.route(
            path,
            get(api_pending).layer(axum::middleware::from_fn(console_no_store)),
        ),
        ("POST", "/api/confirmations/{id}/approve") => r.route(path, post(confirmation_approve)),
        ("POST", "/api/confirmations/{id}/reject") => r.route(path, post(confirmation_reject)),
        ("POST", "/api/proposals/{id}/approve") => r.route(path, post(proposal_approve)),
        ("GET", "/api/proposals/{id}/owners") => r.route(path, get(proposal_owners)),
        ("GET", "/api/proposals/{id}") => r.route(
            path,
            get(api_proposal_record).layer(axum::middleware::from_fn(console_no_store)),
        ),
        ("POST", "/api/proposals/{id}/reject") => r.route(path, post(proposal_reject)),
        ("GET", "/api/global-mandate") => r.route(path, get(global_mandate_get)),
        ("POST", "/api/global-mandate/deactivate") => {
            r.route(path, post(global_mandate_deactivate))
        }
        ("POST", "/api/breaker/{machine}/reset") => r.route(path, post(breaker_reset)),
        ("POST", "/api/console/{action}") => r.route(
            path,
            post(console_call).layer(axum::middleware::from_fn(console_no_store)),
        ),
        #[cfg(feature = "write")]
        ("POST", END_PLAN_GAS_TRANSFER) => r.route(
            path,
            post(end_plan_gas_transfer)
                .layer(axum::extract::DefaultBodyLimit::max(1024))
                .layer(axum::middleware::from_fn(console_no_store)),
        ),
        ("GET", "/api/console/{action}") => r.route(
            path,
            get(console_schema).layer(axum::middleware::from_fn(console_no_store)),
        ),
        ("GET", "/api/onboarding/rail") => r.route(
            path,
            get(onboarding_rail).layer(axum::middleware::from_fn(console_no_store)),
        ),
        ("GET", "/api/onboarding/last-run") => r.route(
            path,
            get(onboarding_last_run).layer(axum::middleware::from_fn(console_no_store)),
        ),
        #[cfg(feature = "write")]
        ("GET", "/api/onboarding/artifact") => r.route(
            path,
            get(onboarding_artifact).layer(axum::middleware::from_fn(console_no_store)),
        ),
        #[cfg(feature = "write")]
        ("POST", "/api/onboarding/finalize") => r.route(
            path,
            post(onboarding_finalize)
                .layer(axum::extract::DefaultBodyLimit::max(16384))
                .layer(axum::middleware::from_fn(console_no_store)),
        ),
        #[cfg(feature = "write")]
        ("POST", SETUP_APPROVAL_QUESTION) => r.route(
            path,
            post(onboarding_setup_approval_question)
                .layer(axum::extract::DefaultBodyLimit::max(1024))
                .layer(axum::middleware::from_fn(console_no_store)),
        ),
        #[cfg(feature = "write")]
        ("POST", SETUP_APPROVAL_APPROVE) => r.route(
            path,
            post(onboarding_setup_approval_approve)
                .layer(axum::extract::DefaultBodyLimit::max(4096))
                .layer(axum::middleware::from_fn(console_no_store)),
        ),
        #[cfg(feature = "write")]
        ("POST", FUNDING_PLAN_APPROVE) => r.route(
            path,
            post(onboarding_approve_funding_plan)
                .layer(axum::extract::DefaultBodyLimit::max(1024))
                .layer(axum::middleware::from_fn(console_no_store)),
        ),
        #[cfg(feature = "write")]
        ("POST", crate::tools::base_gas_top_up::CONFIRM_ROUTE) => r.route(
            path,
            post(onboarding_confirm_base_gas_top_up)
                .layer(axum::extract::DefaultBodyLimit::max(1024))
                .layer(axum::middleware::from_fn(console_no_store)),
        ),
        #[cfg(feature = "write")]
        ("POST", "/api/onboarding/set-aside-wallets") => r.route(
            path,
            post(onboarding_set_aside_wallets)
                .layer(axum::extract::DefaultBodyLimit::max(1024))
                .layer(axum::middleware::from_fn(console_no_store)),
        ),
        #[cfg(feature = "write")]
        ("POST", crate::setup::cooldowns::ROUTE) => r.route(
            path,
            post(setup_module_cooldown)
                .layer(axum::extract::DefaultBodyLimit::max(1024))
                .layer(axum::middleware::from_fn(console_no_store)),
        ),
        #[cfg(feature = "write")]
        ("POST", PROTECTION_ACK_ROUTE) => r.route(
            path,
            post(onboarding_protection_ack)
                .layer(axum::extract::DefaultBodyLimit::max(4096))
                .layer(axum::middleware::from_fn(console_no_store)),
        ),
        #[cfg(feature = "write")]
        ("POST", "/api/onboarding/exported") => r.route(
            path,
            post(onboarding_exported)
                .layer(axum::extract::DefaultBodyLimit::max(4096))
                .layer(axum::middleware::from_fn(console_no_store)),
        ),
        ("POST", access_code_route::ROUTE) => r.route(
            path,
            post(access_code_route::access_code_post)
                .layer(axum::extract::DefaultBodyLimit::max(1024))
                .layer(axum::middleware::from_fn(console_no_store)),
        ),
        ("POST", checkout_route::ROUTE) => r.route(
            path,
            post(checkout_route::checkout_post)
                .layer(axum::extract::DefaultBodyLimit::max(16 * 1024))
                .layer(axum::middleware::from_fn(console_no_store)),
        ),
        #[cfg(feature = "write")]
        ("POST", renewal_route::ROUTE) => r.route(
            path,
            post(renewal_route::renewal_consent_post)
                .layer(axum::extract::DefaultBodyLimit::max(1024))
                .layer(axum::middleware::from_fn(console_no_store)),
        ),
        ("GET", SELF_UPDATE_ROUTE) => r.route(path, get(self_update_overview)),
        ("POST", SELF_UPDATE_ROUTE) => r.route(
            path,
            post(self_update_owner)
                .layer(axum::extract::DefaultBodyLimit::max(1024))
                .layer(axum::middleware::from_fn(console_no_store)),
        ),
        #[cfg(feature = "write")]
        ("GET", agent_state::ROUTE) => r.route(
            path,
            get(agent_state::agent_get).layer(axum::middleware::from_fn(console_no_store)),
        ),
        #[cfg(feature = "write")]
        ("POST", agent_state::ROUTE) => r.route(
            path,
            post(agent_state::agent_post)
                .layer(axum::extract::DefaultBodyLimit::max(256))
                .layer(axum::middleware::from_fn(console_no_store)),
        ),
        #[cfg(feature = "write")]
        ("GET", portal_routes::HOME_ROUTE) => r.route(
            path,
            get(portal_routes::home_get).layer(axum::middleware::from_fn(console_no_store)),
        ),
        #[cfg(feature = "write")]
        ("GET", protection_status::ROUTE) => r.route(
            path,
            get(portal_routes::protection_get).layer(axum::middleware::from_fn(console_no_store)),
        ),
        #[cfg(feature = "write")]
        ("GET", portal_routes::RULES_ROUTE) => r.route(
            path,
            get(portal_routes::rules_get).layer(axum::middleware::from_fn(console_no_store)),
        ),
        #[cfg(feature = "write")]
        ("GET", portal_routes::RECIPIENTS_ROUTE) => r.route(
            path,
            get(portal_routes::recipients_get).layer(axum::middleware::from_fn(console_no_store)),
        ),
        #[cfg(feature = "write")]
        ("GET", portal_routes::BILLING_ROUTE) => r.route(
            path,
            get(portal_routes::billing_get).layer(axum::middleware::from_fn(console_no_store)),
        ),
        #[cfg(feature = "write")]
        ("GET", portal_routes::PLAN_LAYOUT_ROUTE) => r.route(
            path,
            get(portal_routes::plan_layout_get).layer(axum::middleware::from_fn(console_no_store)),
        ),
        #[cfg(feature = "write")]
        ("GET", portal_routes::PENDING_CHANGES_ROUTE) => r.route(
            path,
            get(portal_routes::pending_changes_get)
                .layer(axum::middleware::from_fn(console_no_store)),
        ),
        #[cfg(feature = "write")]
        ("GET", portal_routes::NEEDS_YOU_ROUTE) => r.route(
            path,
            get(portal_routes::needs_you_get).layer(axum::middleware::from_fn(console_no_store)),
        ),
        #[cfg(feature = "write")]
        ("GET", portal_routes::ACTIVITY_ROUTE) => r.route(
            path,
            get(portal_routes::activity_get).layer(axum::middleware::from_fn(console_no_store)),
        ),
        #[cfg(feature = "write")]
        ("POST", portal_routes::DISMISS_ROUTE) => r.route(
            path,
            post(portal_routes::dismiss_post)
                .layer(axum::extract::DefaultBodyLimit::max(8192))
                .layer(axum::middleware::from_fn(console_no_store)),
        ),
        #[cfg(feature = "write")]
        ("GET", onchain_pause::ROUTE) => r.route(
            path,
            get(onchain_pause::onchain_get).layer(axum::middleware::from_fn(console_no_store)),
        ),
        #[cfg(feature = "write")]
        ("POST", onchain_pause::ROUTE) => r.route(
            path,
            post(onchain_pause::onchain_post)
                .layer(axum::extract::DefaultBodyLimit::max(256))
                .layer(axum::middleware::from_fn(console_no_store)),
        ),
        #[cfg(feature = "write")]
        ("GET", stop_for_good_route::ROUTE) => r.route(
            path,
            get(stop_for_good_route::stop_get).layer(axum::middleware::from_fn(console_no_store)),
        ),
        #[cfg(feature = "write")]
        ("POST", stop_for_good_route::ROUTE) => r.route(
            path,
            post(stop_for_good_route::stop_post)
                .layer(axum::extract::DefaultBodyLimit::max(256))
                .layer(axum::middleware::from_fn(console_no_store)),
        ),
        ("GET", portal_pairings_route::ROUTE) => r.route(
            path,
            get(portal_pairings_route::pairings_get)
                .layer(axum::middleware::from_fn(console_no_store)),
        ),
        ("DELETE", portal_pairings_route::ROUTE) => r.route(
            path,
            delete(portal_pairings_route::pairings_delete)
                .layer(axum::extract::DefaultBodyLimit::max(512))
                .layer(axum::middleware::from_fn(console_no_store)),
        ),
        ("POST", owner_signed::BEGIN_ROUTE) => r.route(
            path,
            post(owner_signed::begin)
                .layer(axum::extract::DefaultBodyLimit::max(
                    owner_signed::MAX_BODY + 4096,
                ))
                .layer(axum::middleware::from_fn(console_no_store)),
        ),
        _ => panic!("route {method} {path} is in ROUTES but has no handler in mount()"),
    }
}

/// Owner pages never send a Referer.
async fn no_referrer(
    request: axum::extract::Request,
    next: axum::middleware::Next,
) -> axum::response::Response {
    let mut response = next.run(request).await;
    response.headers_mut().insert(
        axum::http::header::REFERRER_POLICY,
        axum::http::HeaderValue::from_static("no-referrer"),
    );
    response
}

/// Every string of a JSON answer the owner page gets (except pure hex, payload fields and the texts
/// the owner signs) loses the exact secrets Orbit knows; an error answer's lose every endpoint
/// besides. A payload or signed text carrying a secret refuses the answer instead of being rewritten. Pages, files and other bodies pass untouched.
async fn scrub_json_body(
    request: axum::extract::Request,
    next: axum::middleware::Next,
) -> axum::response::Response {
    let response = next.run(request).await;
    let is_json = response
        .headers()
        .get(axum::http::header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v.starts_with("application/json"));
    // A download (the recovery file) is the owner's own file, served as it is.
    let attachment = response
        .headers()
        .get(axum::http::header::CONTENT_DISPOSITION)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v.trim_start().starts_with("attachment"));
    if !is_json || attachment {
        return response;
    }
    let (mut parts, body) = response.into_parts();
    let Ok(bytes) = axum::body::to_bytes(body, 64 << 20).await else {
        return (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(serde_json::json!({"error": "The answer could not be prepared."})),
        )
            .into_response();
    };
    let text = String::from_utf8_lossy(&bytes);
    let scrub: fn(&str) -> String =
        if parts.status.is_client_error() || parts.status.is_server_error() {
            crate::redact::scrub
        } else {
            crate::redact::known_secrets
        };
    // Every string but pure hex, payload fields and the texts the owner signs, never re-serialized;
    // a payload or text the owner signs is byte-identical, or the answer is refused.
    let out = match crate::redact::scrub_owner_answer_text(&text, scrub) {
        Ok(out) => out,
        Err(p) => {
            crate::redact::payload_secret_found(&p);
            return (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(serde_json::json!({"error": p.owner_sentence()})),
            )
                .into_response();
        }
    };
    parts.headers.remove(axum::http::header::CONTENT_LENGTH);
    axum::response::Response::from_parts(parts, axum::body::Body::from(out))
}

fn router(state: AppState) -> Router {
    let mut r = Router::new();
    for (method, path, _) in ROUTES {
        r = mount(r, method, path);
    }
    r.route_layer(axum::middleware::from_fn_with_state(
        state.clone(),
        guard_layer,
    ))
    .layer(axum::middleware::from_fn(scrub_json_body))
    .layer(axum::middleware::from_fn(no_referrer))
    .with_state(state)
}

/// Bind 127.0.0.1:<port> (port 0 = ephemeral, returned for tests) and serve
/// in a background task.
/// Resolve `[owner] bind` to a concrete address. "tailscale" discovers the machine's tailnet IPv4
/// (Tailscale assigns from CGNAT 100.64.0.0/10) so the owner page is reachable from the user's other
/// tailnet devices. A missing tailnet interface is a hard error: silently falling back to localhost
/// would leave the user believing the page is tailnet-reachable.
pub(crate) fn resolve_bind_addr(bind: &str) -> Result<std::net::IpAddr> {
    match bind {
        "localhost" => Ok(std::net::IpAddr::V4(std::net::Ipv4Addr::LOCALHOST)),
        "tailscale" => {
            let ifaces = if_addrs::get_if_addrs().map_err(|e| {
                Error::Config(format!(
                    "owner.bind = \"tailscale\": cannot enumerate interfaces: {e}"
                ))
            })?;
            ifaces
                .iter()
                .filter_map(|i| match i.ip() {
                    std::net::IpAddr::V4(v4) => Some(v4),
                    _ => None,
                })
                // 100.64.0.0/10: first octet 100, second 64..=127.
                .find(|v4| v4.octets()[0] == 100 && (64..=127).contains(&v4.octets()[1]))
                .map(std::net::IpAddr::V4)
                .ok_or_else(|| {
                    Error::Config(
                        "owner.bind = \"tailscale\" but no tailnet interface (100.64.0.0/10) was found — is tailscaled running and logged in?".into(),
                    )
                })
        }
        other => Err(Error::Config(format!(
            "owner.bind must be \"localhost\" or \"tailscale\", got {other:?}"
        ))),
    }
}

pub async fn spawn(substrate: Substrate, port: u16) -> Result<u16> {
    let (ctx, service) = match substrate {
        Substrate::Orbit(service) => (service.pipeline_handle(), Some(service)),
        Substrate::CeremonyOnly(ctx) => (ctx, None),
    };
    let bind = ctx.read().unwrap().settings.owner.bind.clone();
    let addr = resolve_bind_addr(&bind)?;
    let listener = tokio::net::TcpListener::bind((addr, port))
        .await
        .map_err(|e| Error::Config(format!("owner endpoint bind {}:{}: {}", addr, port, e)))?;
    let bound = listener
        .local_addr()
        .map_err(|e| Error::Config(format!("owner endpoint addr: {}", e)))?
        .port();
    let tailnet = bind != "localhost";
    let magic_dns = if tailnet {
        local_magic_dns_name().await
    } else {
        None
    };
    let hosts = guard_hosts(tailnet, addr, magic_dns.as_deref());
    let token_file = ctx.read().unwrap().settings.owner.token_file.clone();
    let token = Arc::new(load_or_create_token(&token_file)?);
    let state = AppState {
        guard: Arc::new(GuardConfig { hosts }),
        token,
        ctx,
        service,
        // Reads: 60/min per source, a bound on scraping the proposed mandate's contents.
        read_bucket: Arc::new(RateBuckets::new(60, 60)),
        // Definitive signature failures: 30/min per source.
        sig_failures: Arc::new(RateBuckets::new(60, 30)),
        owner_sign_begins: Arc::new(RateBuckets::new(60, 30)),
    };
    let app = router(state);
    // The bearer token is never logged: a log line goes wherever logs go (host capture, aggregators,
    // retention), and `orbit-mcp owner-url` is the deliberate way to obtain it.
    tracing::info!(
        "owner page listening on http://{}:{} — run `orbit-mcp owner-url` to get the link with its \
         token (deliberately not logged: a log line outlives the terminal)",
        addr,
        bound
    );
    tokio::spawn(async move {
        // Per-source rate limiting needs the peer address.
        let app = app.into_make_service_with_connect_info::<std::net::SocketAddr>();
        if let Err(e) = axum::serve(listener, app).await {
            tracing::error!(error = %e, "owner endpoint stopped");
        }
    });
    Ok(bound)
}

/// The message the page shows is the message the server verifies.
#[cfg(test)]
mod served_message_tests {
    use super::*;
    use crate::indexer::MandateProposal;
    use alloy::signers::{SignerSync, local::PrivateKeySigner};

    const G1_DOC: &str = r#"
[mandate]
schema = "g1"
version = 4
safes = ["mainnet_safe", "base_safe"]

[global.cadence]
max_actions_per_hour = 4
max_actions_per_day = 20

[global.caps]
per_tx = "500"
daily_deployment = "2000"

[global.review]
mode = "explicit_approval"
above_per_tx = "153.28"
above_daily = "613.12"
"#;

    #[tokio::test]
    async fn global_coverage_tracks_signed_identity_and_new_configured_safes() {
        let dir = tempfile::tempdir().unwrap();
        let svc = crate::tools::tests::offline_service(dir.path()).await;
        let mut settings = svc.pipeline().settings;
        let mut doc: crate::policy::global::GlobalMandate = toml::from_str(G1_DOC).unwrap();
        doc.mandate.safes = vec!["demo".into()];
        doc.mandate.activated_by =
            Some(format!("{:?}", alloy::primitives::Address::repeat_byte(1)));
        doc.mandate.activation_keccak =
            Some(format!("{:?}", alloy::primitives::B256::repeat_byte(2)));
        doc.overlay_scope = Some(
            crate::policy::overlay_scope::OverlayScope::from_settings(
                &doc.mandate.safes,
                &settings,
            )
            .unwrap(),
        );
        assert_eq!(
            global_mandate_coverage(&doc, &settings)["status"],
            "covered"
        );
        let mut added = settings.machines["demo"].clone();
        added.chain = "base".into();
        settings.machines.insert("new-safe".into(), added);
        let partial = global_mandate_coverage(&doc, &settings);
        assert_eq!(partial["status"], "partial");
        assert_eq!(partial["uncovered_safes"], serde_json::json!(["new-safe"]));
        settings.machines.get_mut("demo").unwrap().safe =
            alloy::primitives::Address::repeat_byte(9);
        let changed = global_mandate_coverage(&doc, &settings);
        assert_eq!(changed["status"], "unknown");
        assert!(
            changed["safes"]
                .as_array()
                .unwrap()
                .iter()
                .all(|s| s["status"] == "unknown")
        );
        doc.overlay_scope = None;
        assert_eq!(
            global_mandate_coverage(&doc, &settings)["verification"],
            "unknown"
        );
    }

    const PER_CHAIN_DOC: &str = "[mandate]\nversion = 2\nmachine = \"base_safe\"\n";

    fn proposal(machine: &str, toml: &str) -> MandateProposal {
        MandateProposal {
            id: "gp_test".into(),
            machine: machine.into(),
            mandate_toml: toml.into(),
            diff_json: "{}".into(),
            created_unix: 0,
            expires_unix: i64::MAX,
            status: "pending".into(),
        }
    }

    /// The served message for each proposal kind is the one its own domain builds; a G1 proposal is
    /// not served the per-chain string.
    #[test]
    fn the_served_message_matches_the_domain_the_proposal_belongs_to() {
        let g1 = proposal(crate::policy::g1_runtime::GLOBAL_PROPOSAL_KEY, G1_DOC);
        let served = message_for_proposal(&g1).expect("a G1 message");

        assert!(
            served.starts_with("makinaX GLOBAL mandate activation\n"),
            "a G1 proposal must be served the GLOBAL domain: {served}"
        );
        // The sorted safe set, which is what the domain binds.
        assert!(served.contains("safes: base_safe,mainnet_safe"), "{served}");
        let doc = crate::policy::global::parse_global(G1_DOC).unwrap();
        assert_eq!(
            served,
            activation::global_activation_message_with_limits(
                &["base_safe".into(), "mainnet_safe".into()],
                &rows::signed_limit_lines(&doc).unwrap(),
                G1_DOC
            ),
            "served == what the verifier's domain builds"
        );
        // The limits sit between the safes and the hash, which stays the last line.
        let bare = activation::global_activation_message(
            &["base_safe".into(), "mainnet_safe".into()],
            G1_DOC,
        );
        let (head, hash_line) = bare.rsplit_once('\n').unwrap();
        assert!(served.starts_with(&format!("{head}\n{}\n", rows::SIGNED_AMOUNTS_LINE)));
        assert!(served.ends_with(&format!("\n{hash_line}")));
        assert!(hash_line.starts_with("mandate_keccak: 0x"));

        // The per-chain string must never be what this function returns for a G1 proposal.
        let the_bug =
            activation::activation_message(crate::policy::g1_runtime::GLOBAL_PROPOSAL_KEY, G1_DOC);
        assert!(the_bug.contains("machine: *global*"), "fixture check");
        assert_ne!(
            served, the_bug,
            "a G1 proposal was served the per-chain template — this is the rc.15 defect"
        );

        // Per-chain proposals are unchanged.
        let pc = proposal("base_safe", PER_CHAIN_DOC);
        assert_eq!(
            message_for_proposal(&pc).unwrap(),
            activation::activation_message("base_safe", PER_CHAIN_DOC)
        );
        assert!(
            message_for_proposal(&pc)
                .unwrap()
                .starts_with("makinaX mandate activation\nmachine: base_safe\n")
        );
    }

    /// Rollback is distinct from both activation domains over the same document, so no signature is
    /// interchangeable.
    #[test]
    fn the_three_domains_stay_pairwise_distinct() {
        let safes = vec!["base_safe".to_string(), "mainnet_safe".to_string()];
        let g1 = proposal(crate::policy::g1_runtime::GLOBAL_PROPOSAL_KEY, G1_DOC);
        let activate = message_for_proposal(&g1).unwrap();
        let deactivate = activation::global_deactivation_message(&safes, G1_DOC);
        let per_chain = activation::activation_message("base_safe", G1_DOC);

        assert_ne!(activate, deactivate);
        assert_ne!(activate, per_chain);
        assert_ne!(deactivate, per_chain);
    }

    /// Signing the served message recovers the owner; signing the per-chain template for a global
    /// proposal recovers a stranger.
    #[test]
    fn signing_the_served_message_verifies_and_the_old_template_does_not() {
        let owner = PrivateKeySigner::random();
        let owners = vec![owner.address()];
        let g1 = proposal(crate::policy::g1_runtime::GLOBAL_PROPOSAL_KEY, G1_DOC);
        let served = message_for_proposal(&g1).unwrap();

        // Sign what the page shows, verify over the same.
        let good = owner.sign_message_sync(served.as_bytes()).unwrap();
        assert_eq!(
            activation::verify_eoa_activation(&served, &good.as_bytes(), &owners).unwrap(),
            owner.address(),
            "the served message must verify for the owner who signed it"
        );

        // The page showed the per-chain template, the owner signed that, the server verified over the
        // global domain.
        let templated =
            activation::activation_message(crate::policy::g1_runtime::GLOBAL_PROPOSAL_KEY, G1_DOC);
        let as_shipped = owner.sign_message_sync(templated.as_bytes()).unwrap();
        let err = activation::verify_eoa_activation(&served, &as_shipped.as_bytes(), &owners)
            .unwrap_err()
            .to_string();
        assert!(
            err.contains("NOT a Safe owner"),
            "the rc.15 failure must reproduce exactly: {err}"
        );

        // The same signature recovers the owner's real address over the string it was actually shown.
        assert_eq!(
            activation::verify_eoa_activation(&templated, &as_shipped.as_bytes(), &owners).unwrap(),
            owner.address(),
            "signing is faithful over whatever string is displayed — the template was the \
             sole defect"
        );
    }

    /// A proposal whose stored document no longer parses yields no message rather than a
    /// plausible-looking one.
    #[test]
    fn an_unparseable_global_proposal_serves_no_message_at_all() {
        let broken = proposal(
            crate::policy::g1_runtime::GLOBAL_PROPOSAL_KEY,
            "[mandate]\nschema = \"g1\"\nversion = \"not a number\"\n",
        );
        let err = message_for_proposal(&broken).unwrap_err();
        assert!(err.contains("no longer parses"), "{err}");
    }

    /// The served text before the action-limit lines were added: today's text without them.
    fn without_action_limit_lines(served: &str) -> String {
        let old: Vec<&str> = served
            .lines()
            .filter(|l| {
                !l.starts_with("Most actions per hour: ")
                    && !l.starts_with("Most actions per day: ")
            })
            .collect();
        assert_eq!(old.len() + 2, served.lines().count(), "{served}");
        old.join("\n")
    }

    /// A pending (unsigned) proposal is served the new text, with the action limits. A
    /// signature over the text as it read before cannot activate it.
    #[test]
    fn a_pending_proposal_is_served_the_action_limits() {
        let owner = PrivateKeySigner::random();
        let g1 = proposal(crate::policy::g1_runtime::GLOBAL_PROPOSAL_KEY, G1_DOC);
        let served = message_for_proposal(&g1).unwrap();
        assert!(
            served.contains(
                "\nMost per day: 2000\nMost actions per hour: 4\nMost actions per day: 20\n"
            ),
            "{served}"
        );
        let before = without_action_limit_lines(&served);
        assert_ne!(before, served);
        let old_signature = owner.sign_message_sync(before.as_bytes()).unwrap();
        assert!(
            activation::verify_eoa_activation(
                &served,
                &old_signature.as_bytes(),
                &[owner.address()]
            )
            .is_err(),
            "a signature over the earlier text must not activate the rebuilt one"
        );
        let signature = owner.sign_message_sync(served.as_bytes()).unwrap();
        assert_eq!(
            activation::verify_eoa_activation(&served, &signature.as_bytes(), &[owner.address()])
                .unwrap(),
            owner.address()
        );
    }

    /// Limits activated before the action-limit lines existed stay in force, unchanged: the
    /// stored document keeps its signer and the fingerprint of the text that was signed, the
    /// signature still verifies over that text, and loading never rebuilds the text.
    #[test]
    fn limits_activated_before_the_action_limit_lines_stay_in_force() {
        let dir = tempfile::tempdir().unwrap();
        let settings: crate::settings::Settings = toml::from_str(&format!(
            "[rpc_urls]\nmainnet = \"http://127.0.0.1:1\"\n\n[safes.demo]\nchain = \"mainnet\"\n\
             safe = \"0x0000000000000000000000000000000000000001\"\n\
             module = \"0x0000000000000000000000000000000000000002\"\n\
             rootfile = \"local:/tmp/x.toml\"\nmandate_path = \"{}\"\n",
            dir.path().join("demo.toml").display()
        ))
        .unwrap();
        let path = dir.path().join("mandates").join("global.toml");
        let raw = G1_DOC.replace(
            "safes = [\"mainnet_safe\", \"base_safe\"]",
            "safes = [\"demo\"]",
        );
        let mut doc = crate::policy::global::parse_global(&raw).unwrap();
        let now_served = global_limits_message(&doc, &raw).unwrap();
        let signed_then = without_action_limit_lines(&now_served);
        // Activated with the earlier text, as the activation stamps it.
        let owner = PrivateKeySigner::random();
        let signature = owner.sign_message_sync(signed_then.as_bytes()).unwrap();
        let verified = activation::verify_eoa_activation(
            &signed_then,
            &signature.as_bytes(),
            &[owner.address()],
        )
        .unwrap();
        doc.mandate.activated_by = Some(format!("{verified:?}"));
        doc.mandate.activation_keccak =
            Some(format!("{:?}", activation::mandate_hash(&signed_then)));
        doc.mandate.activated_at = Some("2026-11-27T00:00:00+00:00".into());
        let reg =
            crate::policy::registry::MandateRegistry::with_global_path(&settings, path.clone());
        reg.activate_global(&doc).unwrap();
        let on_disk = std::fs::read_to_string(&path).unwrap();

        // A fresh start after the update reads it back as it was signed.
        let restarted =
            crate::policy::registry::MandateRegistry::with_global_path(&settings, path.clone());
        let active = restarted.active_global().expect("still in force");
        assert_eq!(active.mandate, doc.mandate);
        assert_eq!(active.global, doc.global);
        assert_eq!(
            active.mandate.activation_keccak.as_deref(),
            Some(format!("{:?}", activation::mandate_hash(&signed_then)).as_str())
        );
        assert!(
            active
                .provenance()
                .starts_with(&format!("signed by {verified:?}"))
        );
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            on_disk,
            "nothing rewrites it"
        );
        // The owner's signature still verifies over what they signed; the new text is a
        // different text, never compared against the stored fingerprint.
        assert_eq!(
            activation::verify_eoa_activation(
                &signed_then,
                &signature.as_bytes(),
                &[owner.address()]
            )
            .unwrap(),
            owner.address()
        );
        assert_ne!(
            format!("{:?}", activation::mandate_hash(&now_served)),
            *active.mandate.activation_keccak.as_ref().unwrap()
        );
    }

    /// The endpoint and the verifier read from one function, asserted at source.
    #[test]
    fn the_display_path_and_the_verify_path_call_the_same_builder() {
        // Production code only: this file's own tests name the domain builders deliberately.
        const FULL: &str = include_str!("mod.rs");
        let src = FULL.split("\n#[cfg(test)]").next().expect("a prod prefix");
        assert_eq!(
            src.matches("activation::activation_message(").count(),
            1,
            "the per-chain domain must be built in exactly ONE place (message_for_proposal); \
             a second call site is how the page and the verifier drifted apart"
        );
        assert_eq!(
            src.matches("activation::global_activation_message_with_limits(")
                .count(),
            1,
            "same for the global domain"
        );
        // Both paths take their string from the same call.
        assert!(
            src.contains("match message_for_proposal_in(pr, cx)"),
            "the display path"
        );
        assert!(
            src.contains("match message_for_proposal_in(&proposal, Some(&LimitsTextCx::of(&ctx)))"),
            "the verify path"
        );
        assert!(
            src.contains("&served_message,"),
            "the verifier must receive the served string, not rebuild one"
        );
    }
}

#[cfg(test)]
mod wizard_rail_tests {
    use super::*;
    use crate::onboard::driver_api::{Actor, Authority, Rail, Stage, Status};
    use crate::onboard::envelope::Envelope;

    fn one_stage(status: Status) -> Stage {
        Stage {
            id: "safe_deployed".into(),
            label: "Create your wallet, controlled by your approval keys".into(),
            status,
            authority: Authority::Auto,
            receipt: None,
        }
    }

    /// A rail that fails the contract is refused as Orbit's bug, never emitted and never a 500. Both
    /// cases are ones the types accept and `validate` catches.
    #[test]
    fn a_rail_that_fails_its_own_contract_is_refused_as_invalid_rail() {
        // An empty rail renders as a finished-looking page for a setup that never started.
        let empty = Rail {
            stages: vec![],
            complete: false,
            current_stage_id: None,
            payment_modes: vec![crate::curator_mint::PaymentMode::OperatorPays],
            safe: None,
            tier: None,
            first_swap: None,
            operator: None,
        };
        match checked_rail("base", empty) {
            Envelope::InvalidRail { chain, why, actor } => {
                assert_eq!(chain, "base");
                assert_eq!(
                    actor,
                    Actor::Orbit,
                    "a rail failing its own check is ours, not the reader's"
                );
                assert!(
                    !why.trim().is_empty(),
                    "refused without saying what was wrong"
                );
            }
            other => panic!("an empty rail was emitted as {other:?}"),
        }

        // A mandatory prose field that is present and blank deserializes fine; only `validate` sees it.
        let blank_reason = Rail {
            stages: vec![one_stage(Status::Skipped {
                reason: "   ".into(),
            })],
            complete: false,
            current_stage_id: None,
            payment_modes: vec![crate::curator_mint::PaymentMode::OperatorPays],
            safe: None,
            tier: None,
            first_swap: None,
            operator: None,
        };
        assert!(
            matches!(
                checked_rail("base", blank_reason),
                Envelope::InvalidRail { .. }
            ),
            "a skip whose reason is whitespace is indistinguishable from work quietly not done"
        );
    }

    /// The served path is the contract's constant, not a literal beside it: `mount` matches on a
    /// string literal, so the registry row and the handler's mount could otherwise drift from
    /// `envelope::PATH`.
    #[test]
    fn the_rail_route_is_served_at_the_contracts_own_path() {
        let declared = ROUTES
            .iter()
            .find(|(_, p, _)| *p == crate::onboard::envelope::PATH)
            .unwrap_or_else(|| {
                panic!(
                    "no route is registered at the contract's path {}",
                    crate::onboard::envelope::PATH
                )
            });
        assert_eq!(declared.0, "GET");
        assert_eq!(
            declared.2,
            Exposure::TokenGated,
            "the rail discloses the operator address, the Safe under construction and the \
             reader's receipts"
        );
        // And `mount` has a handler for it; the panic in `mount` only fires when a router is built.
        assert_eq!(crate::onboard::envelope::PATH, "/api/onboarding/rail");
    }

    #[test]
    fn the_last_run_route_is_token_gated_and_not_the_rail() {
        let declared = ROUTES
            .iter()
            .find(|(_, p, _)| *p == crate::onboard::last_run::PATH)
            .unwrap_or_else(|| {
                panic!(
                    "no route is registered at {}",
                    crate::onboard::last_run::PATH
                )
            });
        assert_eq!(declared.0, "GET");
        assert_eq!(declared.2, Exposure::TokenGated);
        assert_eq!(crate::onboard::last_run::PATH, "/api/onboarding/last-run");
        assert_ne!(
            crate::onboard::last_run::PATH,
            crate::onboard::envelope::PATH,
            "last-run is a sibling of the rail, not a member of it"
        );
    }

    /// A valid rail passes through unchanged.
    #[test]
    fn a_valid_rail_is_emitted_as_a_rail() {
        let good = Rail {
            stages: vec![one_stage(Status::Done)],
            complete: true,
            current_stage_id: None,
            payment_modes: vec![crate::curator_mint::PaymentMode::OperatorPays],
            safe: None,
            tier: None,
            first_swap: None,
            operator: None,
        };
        match checked_rail("base", good) {
            Envelope::Rail { chain, rail } => {
                assert_eq!(chain, "base");
                assert_eq!(rail.stages.len(), 1);
            }
            other => panic!("a valid rail was refused as {other:?}"),
        }
    }
}

#[cfg(test)]
mod rate_bucket_tests {
    use super::RateBuckets;

    /// One caller cannot exhaust another's budget.
    #[test]
    fn one_source_cannot_exhaust_anothers_budget() {
        let b = RateBuckets::new(60, 5);
        let attacker: std::net::IpAddr = "100.64.0.66".parse().unwrap();
        let owner: std::net::IpAddr = "100.64.0.7".parse().unwrap();
        for _ in 0..50 {
            b.charge(attacker, 1_000);
        }
        assert!(b.charge(attacker, 1_000), "the attacker's bucket is spent");
        assert!(
            !b.charge(owner, 1_000),
            "the owner's bucket must be untouched by the attacker's flood"
        );
    }

    /// The window resets: a spent bucket recovers after `window_s`, so a throttle is a pause and never
    /// a permanent lockout.
    #[test]
    fn a_spent_bucket_recovers_after_the_window() {
        let b = RateBuckets::new(60, 2);
        let ip: std::net::IpAddr = "127.0.0.1".parse().unwrap();
        assert!(!b.charge(ip, 0));
        assert!(!b.charge(ip, 0));
        assert!(b.charge(ip, 0), "third hit exceeds max 2");
        assert!(!b.charge(ip, 61), "the next window starts clean");
    }
}

/// The owner page must name every policy-bearing field of the document it is asking someone to
/// sign, and explain what it is asking for.
///
/// These assert on `render_proposals`, the seam both pages share, so a row present here is present
/// on both. The field set is derived from the struct, so a new field the page never shows fails.
#[cfg(all(test, feature = "write"))]
mod cc165_consent_rows {
    use super::*;

    fn proposal(toml: &str, machine: &str) -> crate::indexer::MandateProposal {
        crate::indexer::MandateProposal {
            id: "mp_1".into(),
            machine: machine.into(),
            mandate_toml: toml.into(),
            diff_json: "{}".into(),
            created_unix: 1,
            expires_unix: 2,
            status: "pending".into(),
        }
    }

    const MANDATE: &str = r#"
[mandate]
version = 3
machine = "base-safe"
[caps]
per_tx = "500"
daily_deployment = "2000"
[cadence]
max_actions_per_hour = 4
max_actions_per_day = 20
[review]
mode = "veto_window"
above_per_tx = "250"
above_daily = "1000"
"#;

    /// The plain-language rows reach both signing surfaces.
    #[test]
    fn both_signing_surfaces_receive_the_plain_language_rows() {
        let rendered = render_proposals(
            &[proposal(MANDATE, "base-safe")],
            &[rows::SigningCurrency::Dollars],
            true,
            None,
        );
        let rows = rendered[0]["rows"]
            .as_array()
            .expect("every proposal carries rows — this is what the tokenless page lacked");
        assert!(!rows.is_empty(), "an empty row list explains nothing");
        let flat: Vec<String> = rows
            .iter()
            .map(|r| {
                format!(
                    "{}={}",
                    r["label"].as_str().unwrap_or(""),
                    r["value"].as_str().unwrap_or("")
                )
            })
            .collect();
        assert!(
            flat.iter().any(|r| r.contains("Most per action=$500")),
            "the cap being authorised must be in the payload: {flat:?}"
        );
    }

    /// The rows travel beside the signed bytes, never instead of them. The currency wording is display
    /// only: the message to sign and its keccak are the same bytes.
    #[test]
    fn currency_wording_never_moves_the_signed_message() {
        use rows::SigningCurrency::*;
        let p = proposal(MANDATE, "base-safe");
        let ps = std::slice::from_ref(&p);
        let shown: Vec<serde_json::Value> = [Dollars, Ticker("EURC".into()), Unread, Mixed]
            .into_iter()
            .map(|c| render_proposals(ps, &[c], true, None).remove(0))
            .collect();
        let message = shown[0]["message_to_sign"]
            .as_str()
            .expect("a message")
            .to_string();
        let digest = activation::mandate_hash(&message);
        for v in &shown {
            assert_eq!(v["message_to_sign"].as_str(), Some(message.as_str()));
            assert_eq!(
                activation::mandate_hash(v["message_to_sign"].as_str().unwrap()),
                digest
            );
            assert_eq!(v["mandate_toml"], shown[0]["mandate_toml"]);
        }
        assert_eq!(message, message_for_proposal(&p).unwrap());
        assert_ne!(shown[0]["rows"], shown[2]["rows"], "only the display moved");
    }

    #[test]
    fn the_rows_do_not_replace_the_message_to_sign() {
        let rendered = render_proposals(
            &[proposal(MANDATE, "base-safe")],
            &[rows::SigningCurrency::Dollars],
            true,
            None,
        );
        assert!(
            rendered[0].get("message_to_sign").is_some()
                || rendered[0].get("message_error").is_some(),
            "the signing payload must be unaffected by the display layer"
        );
        assert!(rendered[0].get("rows").is_some());
    }

    /// "One renderer" is structural: the browser has no way to read a mandate document at all, since
    /// that would need a TOML parser in the web bundle. Asserted against `package.json`'s dependency
    /// list and the page source.
    #[test]
    fn there_is_one_plain_language_renderer() {
        let root = env!("CARGO_MANIFEST_DIR");
        let pkg =
            std::fs::read_to_string(std::path::Path::new(root).join("src/owner/web/package.json"))
                .expect("the owner web package manifest");
        assert!(
            !pkg.contains("smol-toml") && !pkg.to_lowercase().contains("\"toml"),
            "a TOML parser is back in the owner web bundle — that is a SECOND reader of the \
             policy document, and a second reader is what once hid a G1 mandate's caps from the \
             owner signing them. The rows come from src/owner/rows.rs."
        );
        let page = std::fs::read_to_string(
            std::path::Path::new(root).join("src/owner/proposed_mandate.html"),
        )
        .expect("the tokenless signing page");
        assert!(
            page.contains("p.rows"),
            "the tokenless page must render the SERVER's rows"
        );
        assert!(
            !page.contains("parseToml") && !page.contains("parse as parseToml"),
            "the tokenless page must not parse the mandate itself"
        );
    }

    /// This page's two error branches are the ground the headless refusal stands on: the headless SHOW
    /// step refuses to present a mandate it cannot explain and points the user here, at a surface that
    /// shows the raw document and says what went wrong. Weakening either branch removes that alternative.
    #[test]
    fn the_signing_page_says_it_cannot_explain_rather_than_looking_explained() {
        let root = env!("CARGO_MANIFEST_DIR");
        let page = std::fs::read_to_string(
            std::path::Path::new(root).join("src/owner/proposed_mandate.html"),
        )
        .expect("the tokenless signing page");

        // Branch one: the server could not render the terms at all.
        assert!(
            page.contains("rows_error"),
            "the page must handle the server's render failure, not ignore the field"
        );
        assert!(
            page.contains("could not be explained in plain language"),
            "the failure must be stated to the reader in their own terms"
        );
        assert!(
            page.contains("Do not sign something you cannot read"),
            "the page must tell the reader NOT to sign — being informed is what makes the \
             headless refusal point here instead of stranding them"
        );

        // Branch two: rendering succeeded and produced nothing; an empty table would read as a
        // mandate that permits nothing.
        assert!(
            page.contains("No terms were rendered for this proposal"),
            "an empty render must say so; a blank table looks like a mandate with no terms"
        );
    }
}

#[cfg(all(test, feature = "write"))]
mod cc132_a4_renderer {
    use crate::owner::rows;

    /// Field names taken from the type's own serialization, never typed out.
    fn field_names<T: serde::Serialize>(v: &T) -> Vec<String> {
        match serde_json::to_value(v).expect("serializes") {
            serde_json::Value::Object(m) => m.keys().cloned().collect(),
            other => panic!("expected a struct, got {other:?}"),
        }
    }

    /// Fails on absence: a field of the signed document that the renderer does not mention is
    /// invisible to the person signing it. The test runs the renderer on a mandate whose scope has
    /// every field set and asserts the values reach the rows.
    #[test]
    fn the_signed_mandate_and_the_rendered_view_name_the_same_fields() {
        // Derived from the struct: add a field to `Scope` and this fails until the renderer shows it.
        let fields = field_names(&crate::policy::mandate::Scope::default());
        assert!(
            fields.contains(&"allow_debt_positions".to_string()),
            "sanity: the scope type must still carry the debt field, got {fields:?}"
        );

        let toml = r#"
[mandate]
version = 1
machine = "m"
[caps]
per_tx = "10"
daily_deployment = "20"
[cadence]
max_actions_per_hour = 1
max_actions_per_day = 2
[review]
mode = "veto_window"
above_per_tx = "5"
above_daily = "10"
[scope]
allow_debt_positions = true
denied_position_ids = ["pos-7"]
"#;
        let rows = rows::mandate_rows(toml, &rows::SigningCurrency::Dollars).expect("renders");
        let flat: Vec<String> = rows
            .iter()
            .map(|r| format!("{}={}", r.label, r.value))
            .collect();

        // The value is displayed, not merely the field named somewhere.
        assert!(
            flat.iter().any(|r| r == "Debt positions=allowed"),
            "the debt permission must be visible, and in the sense the document states it: {flat:?}"
        );
        assert!(
            flat.iter().any(|r| r.contains("Denied position ids=pos-7")),
            "every scope field must reach the page: {flat:?}"
        );

        // ...and it flips; a renderer that printed a constant would pass the assertion above.
        let denied = toml.replace(
            "allow_debt_positions = true",
            "allow_debt_positions = false",
        );
        let flipped =
            rows::mandate_rows(&denied, &rows::SigningCurrency::Dollars).expect("renders");
        assert!(
            flipped
                .iter()
                .any(|r| r.label == "Debt positions" && r.value == "DENIED"),
            "the row must track the field, not restate a constant: {flipped:?}"
        );
    }
}

#[cfg(test)]
mod onboarding_chain_tests {
    //! Which chain the page is handed, and the two ways it is handed nothing. The first test is the
    //! positive control: without it the file would pass over a resolver that never resolves.

    fn settings(body: &str) -> crate::settings::Settings {
        let dir = tempfile::tempdir().unwrap();
        let cfg = dir.path().join("config.toml");
        std::fs::write(&cfg, body).unwrap();
        crate::settings::Settings::load_from(&cfg).unwrap()
    }

    const TWO_CHAINS: &str = r#"
[rpc_urls]
mainnet = "http://127.0.0.1:1"
base = "http://127.0.0.1:2"
[safes.a]
chain = "base"
safe = "0x5aFE00000000000000000000000000000000A001"
module = "0x5AfE00000000000000000000000000000000B002"
default_context = true
[safes.b]
chain = "mainnet"
safe = "0x5aFE00000000000000000000000000000000A001"
module = "0x5AfE00000000000000000000000000000000B002"
"#;

    #[test]
    fn the_default_context_machine_names_the_chain() {
        // The positive control, with two configured chains (a "sole rpc_urls entry" rule would resolve
        // to nothing).
        let s = settings(TWO_CHAINS);
        assert_eq!(super::onboarding_chain(&s), Some("base"));
    }

    #[test]
    fn no_default_context_machine_resolves_to_nothing() {
        // Not "pick the first": an Orbit that has not said which safe it is about has not said which
        // chain either, and the page states that.
        let s = settings(&TWO_CHAINS.replace("default_context = true\n", ""));
        assert_eq!(super::onboarding_chain(&s), None);
    }

    /// The chain this hands out is always addressable, enforced by the loader (`Settings::load_from`
    /// refuses a machine whose chain has no `[rpc_urls]` entry); this test pins that rule.
    #[test]
    fn the_loader_refuses_a_machine_whose_chain_is_not_configured() {
        let dir = tempfile::tempdir().unwrap();
        let cfg = dir.path().join("config.toml");
        std::fs::write(
            &cfg,
            TWO_CHAINS.replace("base = \"http://127.0.0.1:2\"\n", ""),
        )
        .unwrap();
        let err = crate::settings::Settings::load_from(&cfg)
            .expect_err("a machine naming an unconfigured chain must not load");
        // The message, not just the failure: a config refused for another reason would satisfy a bare `is_err`.
        let msg = err.to_string();
        assert!(
            msg.contains("references chain `base`") && msg.contains("[rpc_urls.base]"),
            "refused, but not for the reason this test is about: {msg}"
        );
    }
}

#[cfg(test)]
mod rpc_origin_tests {
    use super::*;
    #[test]
    fn rpc_edits_require_the_owner_pages_origin() {
        let mut headers = HeaderMap::new();
        headers.insert("host", "127.0.0.1:12345".parse().unwrap());
        assert!(!owner_origin_matches(&headers));
        for origin in [
            "null",
            "https://stranger.invalid",
            "http://127.0.0.1:54321",
            "http://user@127.0.0.1:12345",
        ] {
            headers.insert("origin", origin.parse().unwrap());
            assert!(!owner_origin_matches(&headers));
        }
        headers.insert("origin", "http://127.0.0.1:12345".parse().unwrap());
        assert!(owner_origin_matches(&headers));
    }
}

#[cfg(test)]
mod module_snapshot_roundtrip_tests {
    use super::*;
    use alloy::primitives::{Address, B256};
    use module_settings::{Snapshot, State as ModuleState, Targets, controls};
    use std::collections::BTreeMap;

    fn snapshot() -> serde_json::Value {
        // Construct the same typed DTO the GET handler serializes; populated numeric-key maps
        // reproduce a failure hidden by empty fixtures.
        serde_json::to_value(Snapshot {
            machine: "demo".into(),
            chain: "mainnet".into(),
            chain_id: 1,
            safe: Address::repeat_byte(1),
            module: Address::repeat_byte(2),
            block: 100,
            inventory_complete: false,
            inventory_note: "Known active feeds only".into(),
            state: ModuleState {
                controls: Some(controls::ControlState {
                    values: BTreeMap::from([(controls::Control::SwapLossBps, Some("100".into()))]),
                    bridge_loss_bps: BTreeMap::from([(0, None), (u16::MAX, Some("125".into()))]),
                    bridge_recipients: vec![],
                    guardians: vec![],
                }),
                module_code_hash: B256::repeat_byte(3),
                owners: vec![Address::repeat_byte(4)],
                threshold: "1".into(),
                root: B256::ZERO,
                mode: 2,
                accounting_currency: Address::ZERO,
                feeds: BTreeMap::new(),
                feed_thresholds_seconds: BTreeMap::new(),
                swappers: BTreeMap::from([
                    (
                        0,
                        Targets {
                            approval: Address::ZERO,
                            execution: Address::ZERO,
                        },
                    ),
                    (
                        u16::MAX,
                        Targets {
                            approval: Address::repeat_byte(5),
                            execution: Address::repeat_byte(6),
                        },
                    ),
                ]),
            },
        })
        .unwrap()
    }

    fn request(snapshot: serde_json::Value) -> serde_json::Value {
        serde_json::json!({"action":"prepare", "edit":{"kind":"set_control","field":"swap_loss_bps","value":"125"}, "expected_base":snapshot})
    }

    #[test]
    fn serialized_get_snapshot_roundtrips_through_the_actual_tagged_post_request() {
        let before = snapshot();
        let ModuleSettingsRequest::Prepare {
            expected_base: Some(after),
            ..
        } = serde_json::from_value(request(before.clone())).unwrap()
        else {
            panic!("expected the unchanged reviewed snapshot")
        };
        assert_eq!(serde_json::to_value(after).unwrap(), before);
    }

    #[test]
    fn numeric_snapshot_ids_reject_aliases_invalid_values_and_overflow() {
        for field in ["swappers", "bridge_loss_bps"] {
            for invalid in ["00", "+1", "-1", "65536", "not-an-id"] {
                let mut before = snapshot();
                let map = if field == "swappers" {
                    &mut before["state"][field]
                } else {
                    &mut before["state"]["controls"][field]
                };
                let value = map.as_object_mut().unwrap().remove("0").unwrap();
                map.as_object_mut().unwrap().insert(invalid.into(), value);
                assert!(
                    serde_json::from_value::<ModuleSettingsRequest>(request(before)).is_err(),
                    "{field}: {invalid}"
                );
            }
        }
    }
}

#[cfg(test)]
mod zz_acceptance_r28_08b;

/// Browser cookies cannot confer owner authority, including same-origin ones.
#[cfg(test)]
mod owner_session_tests {
    use super::*;

    fn headers(pairs: &[(&'static str, &str)]) -> HeaderMap {
        let mut h = HeaderMap::new();
        for (k, v) in pairs {
            h.insert(*k, v.parse().unwrap());
        }
        h
    }

    /// The loopback names a browser may use, and on a tailnet the configured IP and its MagicDNS name
    /// (any case, optional trailing dot). The port is not compared: an SSH forward to another local
    /// port keeps working.
    #[test]
    fn the_host_check_accepts_every_name_of_the_bound_address() {
        let get = axum::http::Method::GET;
        let local = GuardConfig {
            hosts: guard_hosts(false, "127.0.0.1".parse().unwrap(), None),
        };
        let ok_local = |h: &str| {
            guard_request(
                Exposure::TokenGated,
                &get,
                "/api/pending",
                &headers(&[("host", h)]),
                &local,
            )
            .is_ok()
        };
        for ok in [
            "127.0.0.1:8437",
            "localhost:8437",
            "LOCALHOST:8437",
            "localhost.:8437",
            "[::1]:8437",
            "localhost:9000",
            "localhost",
        ] {
            assert!(ok_local(ok), "{ok}");
        }
        for bad in [
            "evil.example:8437",
            "[::2]:8437",
            "localhost..:8437",
            "localhost.evil.example:8437",
            "",
            "::1:8437",
        ] {
            assert!(!ok_local(bad), "{bad}");
        }
        let tailnet = GuardConfig {
            hosts: guard_hosts(
                true,
                "100.64.0.7".parse().unwrap(),
                Some("box.tail1234.ts.net."),
            ),
        };
        let ok_tail = |h: &str| {
            guard_request(
                Exposure::SignatureGated,
                &get,
                "/api/proposed_mandate",
                &headers(&[("host", h)]),
                &tailnet,
            )
            .is_ok()
        };
        for ok in [
            "100.64.0.7:8437",
            "box.tail1234.ts.net:8437",
            "BOX.Tail1234.TS.net.:9",
        ] {
            assert!(ok_tail(ok), "{ok}");
        }
        for bad in ["localhost:8437", "box.other.ts.net:8437"] {
            assert!(!ok_tail(bad), "{bad}");
        }
    }

    /// A DELETE (ending a paired browser) needs JSON like a POST: a cross-site
    /// fetch without it is refused before the handler runs.
    #[test]
    fn a_delete_without_json_is_refused() {
        let local = GuardConfig {
            hosts: guard_hosts(false, "127.0.0.1".parse().unwrap(), None),
        };
        let delete = axum::http::Method::DELETE;
        let host = ("host", "localhost:8437");
        let check = |h: &[(&'static str, &str)]| {
            guard_request(
                Exposure::TokenGated,
                &delete,
                "/api/owner/portal-pairings",
                &headers(h),
                &local,
            )
            .map_err(|e| e.0.as_u16())
        };
        assert_eq!(check(&[host]), Err(415));
        assert_eq!(check(&[host, ("content-type", "text/plain")]), Err(415));
        assert_eq!(
            check(&[host, ("content-type", "application/x-www-form-urlencoded")]),
            Err(415)
        );
        assert_eq!(
            check(&[host, ("content-type", "application/json; charset=utf-8")]),
            Ok(())
        );
    }

    /// The browser signals, one by one.
    #[test]
    fn the_guard_reads_each_browser_signal() {
        let local = GuardConfig {
            hosts: guard_hosts(false, "127.0.0.1".parse().unwrap(), None),
        };
        let get = axum::http::Method::GET;
        let post = axum::http::Method::POST;
        let check = |m: &axum::http::Method, path: &str, h: &[(&'static str, &str)]| {
            guard_request(Exposure::TokenGated, m, path, &headers(h), &local)
                .map_err(|e| e.0.as_u16())
        };
        let host = ("host", "localhost:8437");
        assert_eq!(
            check(&get, "/api/pending", &[host, ("origin", "null")]),
            Err(403)
        );
        assert_eq!(
            check(
                &get,
                "/api/pending",
                &[host, ("sec-fetch-site", "same-site")]
            ),
            Err(403)
        );
        assert_eq!(
            check(
                &get,
                "/api/pending",
                &[
                    host,
                    ("origin", "http://localhost:8437"),
                    ("sec-fetch-site", "same-origin")
                ]
            ),
            Ok(())
        );
        assert_eq!(
            check(
                &post,
                "/api/pending",
                &[host, ("content-type", "application/json; charset=utf-8")]
            ),
            Ok(())
        );
        assert_eq!(
            check(
                &post,
                "/api/pending",
                &[host, ("content-type", "Application/JSON")]
            ),
            Ok(())
        );
        assert_eq!(
            check(
                &post,
                "/api/pending",
                &[host, ("content-type", "text/plain")]
            ),
            Err(415)
        );
        assert_eq!(
            check(
                &post,
                "/api/pending",
                &[host, ("content-type", "application/jsonx")]
            ),
            Err(415)
        );
        assert_eq!(check(&post, "/api/pending", &[host]), Err(415));
        // A top-level navigation to a page (not an API) passes the site check; the Host check still
        // applies; an API is never a page.
        let nav = [
            host,
            ("sec-fetch-site", "cross-site"),
            ("sec-fetch-mode", "navigate"),
            ("sec-fetch-dest", "document"),
        ];
        assert_eq!(check(&get, "/proposed_mandate", &nav), Ok(()));
        assert_eq!(check(&get, "/api/proposed_mandate", &nav), Err(403));
        assert_eq!(check(&post, "/proposed_mandate", &nav), Err(403));
        assert_eq!(
            check(
                &get,
                "/proposed_mandate",
                &[("host", "evil.example:8437"), nav[1], nav[2], nav[3]]
            ),
            Err(403)
        );
        assert_eq!(
            check(
                &get,
                "/proposed_mandate",
                &[
                    host,
                    ("sec-fetch-site", "cross-site"),
                    ("sec-fetch-mode", "cors"),
                    ("sec-fetch-dest", "empty")
                ]
            ),
            Err(403)
        );
    }

    #[test]
    fn the_magicdns_name_comes_from_tailscale_status() {
        assert_eq!(
            magic_dns_name(
                r#"{"Self":{"DNSName":"box.tail1234.ts.net.","TailscaleIPs":["100.64.0.7"]}}"#
            )
            .as_deref(),
            Some("box.tail1234.ts.net")
        );
        assert_eq!(magic_dns_name(r#"{"Self":{"DNSName":""}}"#), None);
        assert_eq!(magic_dns_name("not json"), None);
    }

    /// With no `tailscale` on PATH, the app bundle's CLI still gives the name.
    #[cfg(unix)]
    #[tokio::test]
    async fn the_magicdns_name_is_found_when_tailscale_is_not_on_path() {
        use std::os::unix::fs::PermissionsExt;
        assert!(TAILSCALE_CLIS.contains(&"/Applications/Tailscale.app/Contents/MacOS/Tailscale"));
        let dir = tempfile::tempdir().unwrap();
        let cli = dir.path().join("Tailscale");
        std::fs::write(
            &cli,
            "#!/bin/sh\necho '{\"Self\":{\"DNSName\":\"box.tail1234.ts.net.\"}}'\n",
        )
        .unwrap();
        std::fs::set_permissions(&cli, std::fs::Permissions::from_mode(0o755)).unwrap();
        let missing = dir.path().join("no-such-tailscale");
        let name = magic_dns_name_from(&[missing.to_str().unwrap(), cli.to_str().unwrap()]).await;
        assert_eq!(name.as_deref(), Some("box.tail1234.ts.net"));
        assert_eq!(
            magic_dns_name_from(&[missing.to_str().unwrap()]).await,
            None
        );
        // Two hanging CLIs share one 3 s deadline, not 3 s each.
        let hang = dir.path().join("hang");
        std::fs::write(&hang, "#!/bin/sh\nsleep 30\n").unwrap();
        std::fs::set_permissions(&hang, std::fs::Permissions::from_mode(0o755)).unwrap();
        let started = std::time::Instant::now();
        assert_eq!(
            magic_dns_name_from(&[hang.to_str().unwrap(), hang.to_str().unwrap()]).await,
            None
        );
        assert!(
            started.elapsed() < std::time::Duration::from_secs(5),
            "{:?}",
            started.elapsed()
        );
    }

    #[test]
    fn only_an_explicit_bearer_authenticates() {
        let mut headers = HeaderMap::new();
        headers.insert("host", "localhost:8437".parse().unwrap());
        headers.insert("cookie", "makinax_owner=abc".parse().unwrap());
        for site in ["same-origin", "none", "same-site", "cross-site"] {
            headers.insert("sec-fetch-site", site.parse().unwrap());
            assert!(!bearer_matches(&headers, "abc"));
        }
        headers.insert("authorization", "Bearer wrong".parse().unwrap());
        assert!(!bearer_matches(&headers, "abc"));
        headers.insert("authorization", "Bearer abc".parse().unwrap());
        assert!(bearer_matches(&headers, "abc"));
        // CLI/MCP clients do not need browser fetch metadata or cookies.
        headers.remove("sec-fetch-site");
        headers.remove("cookie");
        assert!(bearer_matches(&headers, "abc"));
        // The whole token and nothing else: a prefix, a longer value, the same length with one
        // character off, another scheme and an empty value are all refused.
        for wrong in [
            "Bearer ab",
            "Bearer abcd",
            "Bearer abd",
            "Bearer ",
            "Bearer  abc",
            "bearer abc",
            "Basic abc",
            "abc",
        ] {
            headers.insert("authorization", wrong.parse().unwrap());
            assert!(!bearer_matches(&headers, "abc"), "{wrong}");
        }
    }

    /// The token comparison goes through the constant-time helper, not `==`.
    #[test]
    fn the_owner_token_is_compared_in_constant_time() {
        let prod = include_str!("mod.rs").split("#[cfg(test)]").next().unwrap();
        let start = prod.find("fn bearer_matches(").unwrap();
        let body = &prod[start..start + prod[start..].find("\n}\n").unwrap()];
        assert!(body.contains("constant_time_eq("), "{body}");
        assert!(!body.contains("== token"), "{body}");
    }

    /// The signing page is served with a policy that allows its one inline script by hash and
    /// nothing else, and everything the server sends is escaped before it becomes markup.
    #[tokio::test]
    async fn the_signing_page_sends_csp_and_escapes_what_it_shows() {
        use base64::Engine as _;
        use sha2::{Digest, Sha256};
        let response = proposed_mandate_page(
            State(page_state(None, None).await),
            axum::extract::ConnectInfo("127.0.0.1:1".parse().unwrap()),
        )
        .await;
        assert_eq!(response.status(), StatusCode::OK);
        let csp = response.headers()["content-security-policy"]
            .to_str()
            .unwrap()
            .to_string();
        let html = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap();
        let html = String::from_utf8(html.to_vec()).unwrap();
        assert_eq!(html, page::MANDATE_PAGE);
        // One script, inline, and the policy names exactly its hash (the bytes the browser hashes
        // are the text between the tags, as served).
        assert_eq!(html.matches("<script").count(), 1);
        let script = html
            .split_once("<script>")
            .unwrap()
            .1
            .split_once("</script>")
            .unwrap()
            .0;
        assert!(!script.contains('\r'));
        let hash = base64::engine::general_purpose::STANDARD.encode(Sha256::digest(script));
        for part in [
            "default-src 'self'",
            format!("script-src 'sha256-{hash}';").as_str(),
            "style-src 'self' 'unsafe-inline'",
            "connect-src 'self'",
            "frame-ancestors 'none'",
            "base-uri 'none'",
            "object-src 'none'",
        ] {
            assert!(csp.contains(part), "{part}: {csp}");
        }
        assert!(
            !csp.contains("unsafe-eval") && !csp.contains("script-src 'self'"),
            "{csp}"
        );
        assert_eq!(csp.matches("'unsafe-inline'").count(), 1, "{csp}");
        // Nothing the policy would refuse: no inline handler attribute, no `javascript:` URL, no
        // script or style fetched from elsewhere, no eval.
        for refused in [
            " onclick=",
            " onload=",
            " onerror=",
            "javascript:",
            "eval(",
            "<link",
            " src=",
        ] {
            assert!(!html.contains(refused), "{refused}");
        }
        // The proposal's id and wallet key never reach markup unescaped.
        assert!(
            !script.contains("+ p.id +") && !script.contains("+ p.machine"),
            "{script}"
        );
        assert!(script.contains("esc(p.id)") && script.contains("esc(p.machine)"));
        assert!(script.contains("const id = attr(p.id);"));
        // A page with no inline script gets a policy under which none runs.
        assert!(page::mandate_csp_for("<p>hello</p>").contains("script-src 'none';"));
    }

    async fn page_state(billing: Option<&str>, wc: Option<&str>) -> AppState {
        let mut settings: crate::settings::Settings = toml::from_str("").unwrap();
        settings.packages.billing_url = billing.map(String::from);
        settings.owner.wc_project_id = wc.map(String::from);
        let ctx = crate::setup::requirements::tests_support::offline_pipeline_ctx(&settings).await;
        AppState {
            ctx: Arc::new(std::sync::RwLock::new(ctx)),
            service: None,
            token: Arc::new("t".into()),
            guard: Arc::new(GuardConfig { hosts: vec![] }),
            read_bucket: Arc::new(RateBuckets::new(60, 60)),
            sig_failures: Arc::new(RateBuckets::new(60, 30)),
            owner_sign_begins: Arc::new(RateBuckets::new(60, 30)),
        }
    }

    /// The page carries no inline script: its one module is served from `page::SCRIPT_ROUTE`, and the
    /// policy allows only this origin's scripts, the billing service's origin for the checkout, and
    /// nothing that can frame the page.
    #[tokio::test]
    async fn owner_page_sends_csp() {
        let response = index(State(
            page_state(Some("https://billing.example.org/x"), None).await,
        ))
        .await;
        let csp = response.headers()["content-security-policy"]
            .to_str()
            .unwrap()
            .to_string();
        for part in [
            "default-src 'self'",
            "script-src 'self';",
            "style-src 'self' 'unsafe-inline'",
            "img-src 'self' data:",
            "frame-src 'self' blob:",
            "connect-src 'self' https://billing.example.org",
            "frame-ancestors 'none'",
            "base-uri 'none'",
        ] {
            assert!(csp.contains(part), "{part}: {csp}");
        }
        assert!(
            !csp.contains("unsafe-eval") && !csp.contains("walletconnect"),
            "{csp}"
        );
        let html = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap();
        let html = String::from_utf8(html.to_vec()).unwrap();
        // Every <script> in the served page has a src (no inline code), and the served script is the
        // build's module, unchanged.
        let tags: Vec<&str> = html
            .match_indices("<script")
            .map(|(i, _)| &html[i..i + 80.min(html.len() - i)])
            .collect();
        assert_eq!(tags.len(), 1, "{tags:?}");
        assert!(tags[0].starts_with(&format!(
            "<script type=\"module\" src=\"{}\"></script>",
            page::SCRIPT_ROUTE
        )));
        let (_, script) = page::split();
        assert!(script.len() > 1000 && page::PAGE.contains(script.as_str()));
        assert!(!html.contains(script.as_str()));
        let js = owner_script().await;
        assert!(
            js.headers()["content-type"]
                .to_str()
                .unwrap()
                .starts_with("text/javascript")
        );
        // WalletConnect's hosts are allowed only when the owner set it up.
        let wc = index(State(page_state(None, Some("abc")).await)).await;
        let wc = wc.headers()["content-security-policy"].to_str().unwrap();
        assert!(
            wc.contains("wss://relay.walletconnect.org")
                && wc.contains("connect-src 'self' wss://"),
            "{wc}"
        );
    }

    #[tokio::test]
    async fn page_clears_legacy_cookie_without_issuing_any_secret() {
        let response = index(State(page_state(None, None).await)).await;
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(
            response.headers()["set-cookie"],
            "makinax_owner=; Path=/; Max-Age=0; HttpOnly; SameSite=Strict"
        );
        assert_eq!(response.headers()["cache-control"], "no-store");
        assert_eq!(response.headers()["referrer-policy"], "no-referrer");
        assert!(!response.headers().contains_key("location"));
    }
}

#[cfg(test)]
mod g1_activation_answer_tests {
    #[test]
    fn a_g1_activation_names_its_outcome_and_version() {
        let mut answer = serde_json::json!({"approved": true, "schema": "g1", "version": 2});
        super::mark_g1_activated(&mut answer, 2);
        assert_eq!(answer["outcome"], "activated");
        assert_eq!(answer["policy"]["mandate_version"], 2);
        assert_eq!(answer["approved"], true);
    }
}

#[cfg(test)]
mod signer_scope_tests {
    use super::*;
    use alloy::primitives::Address;

    #[test]
    fn a_signer_must_own_every_governed_safe() {
        let a = Address::repeat_byte(0xa1);
        let b = Address::repeat_byte(0xb2);
        let sets = vec![
            ("base-safe".to_string(), vec![a, b]),
            ("hyperevm-safe".to_string(), vec![b]),
        ];
        assert!(signer_owns_every_safe(b, &sets, OwnerCheckFor::Activation).is_ok());
        let err = signer_owns_every_safe(a, &sets, OwnerCheckFor::Activation).unwrap_err();
        assert!(
            err.contains("hyperevm-safe") && !err.contains("base-safe"),
            "{err}"
        );
        assert!(err.contains("Nothing was activated"), "{err}");
        assert!(!err.to_lowercase().contains("co-owner"), "{err}");
    }

    #[test]
    fn the_owner_list_before_signing_is_the_owners_of_every_safe() {
        let (a, b, c) = (
            Address::repeat_byte(0xa1),
            Address::repeat_byte(0xb2),
            Address::repeat_byte(0xc3),
        );
        assert_eq!(
            owners_of_every_safe(&[vec![a, b, c], vec![c, b], vec![b, c]]),
            vec![b, c]
        );
        assert!(owners_of_every_safe(&[]).is_empty());
    }

    /// The helper's own refusals, by kind (the end-to-end "nothing is written" proof is
    /// `owner_read_tests`).
    #[tokio::test]
    async fn an_unreadable_owner_set_refuses() {
        let mut s = crate::setup::requirements::tests_support::demo_settings_dead_rpc();
        let dir = tempfile::tempdir().unwrap();
        s.state_dir = Some(dir.path().to_path_buf());
        // A recorded owner set, so the dead network is what refuses.
        let demo = &s.machines["demo"];
        let pin = crate::onboard::owner_pin::OwnerPin::new(
            8453,
            demo.safe,
            &[Address::repeat_byte(1)],
            1,
            crate::onboard::owner_pin::PinSource::SetupBatch,
        )
        .unwrap();
        crate::onboard::owner_pin::save_first(dir.path(), "base", &pin).unwrap();
        let ctx = crate::setup::requirements::tests_support::offline_pipeline_ctx(&s).await;
        let err = require_signer_owns_every_governed_safe(
            &ctx,
            &["demo".to_string()],
            Address::repeat_byte(1),
            OwnerCheckFor::Activation,
        )
        .await
        .unwrap_err();
        let OwnerCheckRefusal::Unreadable(m) = err else {
            panic!("a dead network is unreadable, not a wrong signer");
        };
        assert!(
            m.contains("demo") && m.contains("Nothing was activated"),
            "{m}"
        );
        let err = require_signer_owns_every_governed_safe(
            &ctx,
            &["not-on-this-computer".to_string()],
            Address::repeat_byte(1),
            OwnerCheckFor::Activation,
        )
        .await
        .unwrap_err();
        let OwnerCheckRefusal::NotRunHere(m) = err else {
            panic!("a Safe not run here is its own refusal");
        };
        assert!(m.contains("not-on-this-computer"), "{m}");
    }
}

#[cfg(test)]
mod activation_snapshot_tests {
    use super::*;

    async fn ctx() -> PipelineCtx {
        let dir = tempfile::tempdir().unwrap();
        let mut s = crate::setup::requirements::tests_support::demo_settings_dead_rpc();
        s.state_dir = Some(dir.keep());
        let mut ctx = crate::setup::requirements::tests_support::offline_pipeline_ctx(&s).await;
        ctx.libraries = std::sync::Arc::new(std::collections::BTreeMap::from([(
            "demo".to_string(),
            crate::setup::requirements::tests_support::base_lib().await,
        )]));
        ctx
    }

    /// A dead RPC is reported per Safe; nothing raises.
    #[tokio::test]
    async fn activation_snapshots_report_a_dead_rpc_without_failing() {
        let ctx = ctx().await;
        let v = snapshot_governed_safes(&ctx, &["demo".into(), "elsewhere".into()], 5).await;
        let rows = v.as_array().expect("one row per governed Safe");
        assert_eq!(rows.len(), 2);
        for row in rows {
            assert_eq!(row["snapshot"], "not_recorded", "{row}");
            let next = row["next"].as_str().unwrap();
            assert!(
                next.contains("get_portfolio") && !next.contains("refresh_state"),
                "{next}"
            );
            assert!(
                !row.to_string().contains("127.0.0.1"),
                "no endpoint reaches the answer: {row}"
            );
        }
    }

    /// The reads never take the send lock: holding it here must not stall them.
    #[tokio::test]
    async fn send_lock_is_free_while_snapshots_are_read() {
        let ctx = ctx().await;
        let _held = ctx.send_lock.lock().await;
        let done = tokio::time::timeout(
            std::time::Duration::from_secs(30),
            snapshot_governed_safes(&ctx, &["demo".into()], 5),
        )
        .await;
        assert!(done.is_ok(), "snapshot reads waited on send_lock");
    }

    /// The write-path self-heal read is bounded to 10 s (a send is waiting behind it); the activation
    /// snapshots keep the poller's budget. Against an RPC that accepts the connection and never
    /// answers, the self-heal gives up at 10 s (virtual time) and reports it.
    #[tokio::test(start_paused = true)]
    async fn the_self_heal_read_is_bounded_to_ten_seconds() {
        const { assert!(ACTIVATION_SNAPSHOT_READ_TIMEOUT_S > SELF_HEAL_READ_TIMEOUT_S) };
        // Accepts into the backlog, never reads or answers.
        let stalled = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", stalled.local_addr().unwrap());
        let dir = tempfile::tempdir().unwrap();
        let mut s = crate::setup::requirements::tests_support::demo_settings_dead_rpc();
        s.state_dir = Some(dir.path().to_path_buf());
        s.rpc_urls =
            serde_json::from_value(serde_json::json!({"base": url, "mainnet": url})).unwrap();
        let mut ctx = crate::setup::requirements::tests_support::offline_pipeline_ctx(&s).await;
        ctx.libraries = std::sync::Arc::new(std::collections::BTreeMap::from([(
            "demo".to_string(),
            crate::setup::requirements::tests_support::base_lib().await,
        )]));
        let started = tokio::time::Instant::now();
        let v = self_heal_snapshots(&ctx, &["demo".into()]).await;
        let took = started.elapsed();
        assert_eq!(v[0]["reason"], "the read took too long", "{v}");
        assert!(
            took >= std::time::Duration::from_secs(SELF_HEAL_READ_TIMEOUT_S)
                && took < std::time::Duration::from_secs(SELF_HEAL_READ_TIMEOUT_S + 1),
            "{took:?}"
        );
        drop(stalled);
    }

    /// Source order: the locked part never calls the snapshot reads, and the
    /// wrapper calls them only after the locked part has returned.
    #[test]
    fn snapshots_run_after_the_locked_activation_returns() {
        const OWNER: &str = include_str!("mod.rs");
        let prod = OWNER.split("\n#[cfg(test)]").next().unwrap_or(OWNER);
        let locked_start = prod
            .find("async fn activate_g1_locked(")
            .expect("locked part");
        let locked_end = locked_start + prod[locked_start..].find("\n}\n").expect("fn end");
        assert!(!prod[locked_start..locked_end].contains("snapshot_governed_safes("));
        assert!(prod[locked_start..locked_end].contains("ctx.send_lock.lock().await"));
        let wrapper = prod
            .find("pub(crate) async fn activate_g1_with_signature(")
            .unwrap();
        let call_locked = wrapper + prod[wrapper..].find("activate_g1_locked(").unwrap();
        let call_snap = wrapper + prod[wrapper..].find("snapshot_governed_safes(").unwrap();
        assert!(call_locked < call_snap);
    }
}

/// Owner-read behaviour, driven against a local JSON-RPC stand-in that answers `getOwners` per Safe.
#[cfg(test)]
mod owner_read_tests {
    use super::*;
    use alloy::primitives::Address;
    use std::sync::atomic::{AtomicUsize, Ordering};

    const NORTH: Address = Address::repeat_byte(0xa1);
    const SOUTH: Address = Address::repeat_byte(0xb2);
    /// A third Safe whose owner read always fails.
    const EAST: Address = Address::repeat_byte(0xc3);
    /// The canonical Anvil #0 vector key — never a real wallet.
    const KEY: &str = "0xac0974bec39a17e36ba4a6b4d238ff944bacb478cbed5efcae784d7bf4f2ff80";

    #[derive(Clone, Copy)]
    enum South {
        /// Owned by someone else.
        OtherOwner,
        /// Owned by the test signer too.
        OwnedToo,
        /// The read fails (a network error).
        Fails,
        /// The read answers after this many milliseconds.
        Slow(u64),
    }

    fn signer() -> alloy::signers::local::PrivateKeySigner {
        KEY.parse().unwrap()
    }

    /// A JSON-RPC stand-in for Base: NORTH is owned by the test signer, SOUTH as `south` says. Counts
    /// the reads of NORTH's owners.
    async fn owners_rpc(south: South, north_reads: Arc<AtomicUsize>) -> String {
        use alloy::sol_types::{SolCall as _, SolValue as _};
        let me = signer().address();
        let app = axum::Router::new().route(
            "/",
            axum::routing::post(move |Json(req): Json<serde_json::Value>| {
                let north_reads = north_reads.clone();
                async move {
                    let id = req["id"].clone();
                    let ok = |result: serde_json::Value| {
                        Json(serde_json::json!({"jsonrpc":"2.0","id":id.clone(),"result":result}))
                    };
                    match req["method"].as_str().unwrap_or_default() {
                        "eth_chainId" => ok(serde_json::json!("0x2105")),
                        "eth_blockNumber" => ok(serde_json::json!("0x10")),
                        "eth_call" => {
                            let to: Address = req["params"][0]["to"]
                                .as_str()
                                .unwrap_or_default()
                                .parse()
                                .unwrap_or_default();
                            let input = req["params"][0]["input"]
                                .as_str()
                                .or(req["params"][0]["data"].as_str())
                                .unwrap_or_default()
                                .to_string();
                            // The pinned read asks for the threshold too.
                            let threshold = input.starts_with(&format!(
                                "0x{}",
                                alloy::hex::encode(
                                    crate::chain::module::ISafe::getThresholdCall::SELECTOR
                                )
                            ));
                            if to == EAST {
                                return Json(serde_json::json!({
                                    "jsonrpc":"2.0","id":id,
                                    "error":{"code":-32000,"message":"upstream unavailable"}
                                }));
                            }
                            if threshold {
                                if let South::Slow(ms) = south
                                    && to == SOUTH
                                {
                                    tokio::time::sleep(std::time::Duration::from_millis(ms)).await;
                                }
                                return ok(serde_json::json!(format!(
                                    "0x{}",
                                    alloy::hex::encode(
                                        alloy::primitives::U256::from(1).abi_encode()
                                    )
                                )));
                            }
                            let owners = if to == NORTH {
                                north_reads.fetch_add(1, Ordering::SeqCst);
                                vec![me]
                            } else {
                                match south {
                                    South::OtherOwner => vec![Address::repeat_byte(0x77)],
                                    South::OwnedToo => vec![me],
                                    South::Slow(ms) => {
                                        tokio::time::sleep(std::time::Duration::from_millis(ms))
                                            .await;
                                        vec![me]
                                    }
                                    South::Fails => {
                                        return Json(serde_json::json!({
                                            "jsonrpc":"2.0","id":id,
                                            "error":{"code":-32000,"message":"upstream unavailable"}
                                        }));
                                    }
                                }
                            };
                            ok(serde_json::json!(format!(
                                "0x{}",
                                alloy::hex::encode((owners,).abi_encode_params())
                            )))
                        }
                        _ => ok(serde_json::Value::Null),
                    }
                }
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        format!("http://{addr}")
    }

    async fn ctx_with(south: South) -> (PipelineCtx, Arc<AtomicUsize>, std::path::PathBuf) {
        ctx_with_east(south, false).await
    }

    async fn ctx_with_east(
        south: South,
        east: bool,
    ) -> (PipelineCtx, Arc<AtomicUsize>, std::path::PathBuf) {
        let reads = Arc::new(AtomicUsize::new(0));
        let rpc = owners_rpc(south, reads.clone()).await;
        let root = env!("CARGO_MANIFEST_DIR");
        let east_safe = if east {
            format!(
                "[safes.east]\nchain = \"base\"\nsafe = \"{EAST:?}\"\nmodule = \"0x00000000000000000000000000000000000000c4\"\nrootfile = \"local:{root}/tests/fixtures/base_rootfile.toml\"\n"
            )
        } else {
            String::new()
        };
        let toml = format!(
            r#"
[mcp]
[rpc_urls]
base = "{rpc}"
[safes.north]
chain = "base"
safe = "{NORTH:?}"
module = "0x00000000000000000000000000000000000000a2"
rootfile = "local:{root}/tests/fixtures/base_rootfile.toml"
[safes.south]
chain = "base"
safe = "{SOUTH:?}"
module = "0x00000000000000000000000000000000000000b3"
rootfile = "local:{root}/tests/fixtures/base_rootfile.toml"
{east_safe}"#
        );
        let mut s: crate::settings::Settings = ::config::Config::builder()
            .add_source(::config::File::from_str(&toml, ::config::FileFormat::Toml))
            .build()
            .unwrap()
            .try_deserialize()
            .unwrap();
        let dir = tempfile::tempdir().unwrap().keep();
        s.state_dir = Some(dir.clone());
        let global = dir.join("global-mandate.toml");
        let ctx = crate::setup::requirements::tests_support::offline_pipeline_ctx_with_global(
            &s,
            global.clone(),
        )
        .await;
        // The owners recorded at setup, equal to what the stub serves.
        let me = signer().address();
        let south_owners = match south {
            South::OtherOwner => vec![Address::repeat_byte(0x77)],
            _ => vec![me],
        };
        for (safe, owners) in [(NORTH, vec![me]), (SOUTH, south_owners), (EAST, vec![me])] {
            let pin = crate::onboard::owner_pin::OwnerPin::new(
                8453,
                safe,
                &owners,
                1,
                crate::onboard::owner_pin::PinSource::SetupBatch,
            )
            .unwrap();
            crate::onboard::owner_pin::save_first(&dir, "base", &pin).unwrap();
        }
        (ctx, reads, global)
    }

    const DOC: &str = r#"
[mandate]
schema = "g1"
version = 1
safes = ["north", "south"]

[global.cadence]
max_actions_per_hour = 4
max_actions_per_day = 20

[global.caps]
per_tx = "100"
daily_deployment = "500"

[global.review]
mode = "explicit_approval"
above_per_tx = "50"
above_daily = "200"
"#;

    fn seed(ctx: &PipelineCtx, doc: &str) -> crate::indexer::MandateProposal {
        let now = chrono::Utc::now().timestamp();
        let p = crate::indexer::MandateProposal {
            id: "gp_owner_reads".into(),
            machine: crate::policy::g1_runtime::GLOBAL_PROPOSAL_KEY.into(),
            mandate_toml: doc.into(),
            diff_json: "{}".into(),
            created_unix: now,
            expires_unix: now + 3600,
            status: "pending".into(),
        };
        ctx.indexer.lock().unwrap().insert_proposal(&p).unwrap();
        p
    }

    async fn sign(message: &str) -> String {
        let sig = alloy::signers::Signer::sign_message(&signer(), message.as_bytes())
            .await
            .unwrap();
        format!("0x{}", alloy::hex::encode(sig.as_bytes()))
    }

    fn state(ctx: &PipelineCtx) -> AppState {
        AppState {
            ctx: Arc::new(std::sync::RwLock::new(ctx.clone())),
            service: None,
            token: Arc::new("t".into()),
            // Handlers are called directly here; the browser guard is the
            // router's middleware and is not exercised.
            guard: Arc::new(GuardConfig { hosts: vec![] }),
            read_bucket: Arc::new(RateBuckets::new(60, 60)),
            sig_failures: Arc::new(RateBuckets::new(60, 30)),
            owner_sign_begins: Arc::new(RateBuckets::new(60, 30)),
        }
    }

    async fn body(r: axum::response::Response) -> (u16, serde_json::Value) {
        let status = r.status().as_u16();
        let bytes = axum::body::to_bytes(r.into_body(), usize::MAX)
            .await
            .unwrap();
        (status, serde_json::from_slice(&bytes).unwrap_or_default())
    }

    /// The way out is named only for a wallet this Orbit never set up, and only while that step can
    /// work: not once limits existed.
    #[tokio::test]
    async fn the_way_out_is_named_only_for_a_wallet_never_set_up_here_before_any_limits() {
        use crate::onboard::owner_pin;
        let (mut ctx, _, global) = ctx_with(South::OtherOwner).await;
        let state = ctx.settings.state_dir();
        let other = [Address::repeat_byte(0x77)];
        // As for a connected wallet: its owners come from the reference connections.
        std::fs::remove_file(owner_pin::path(&state, 8453, SOUTH)).unwrap();
        let pin = owner_pin::OwnerPin::new(8453, SOUTH, &other, 1, owner_pin::PinSource::Reference)
            .unwrap();
        owner_pin::save_first(&state, "base", &pin).unwrap();
        let safes = ["north".to_string(), "south".to_string()];
        let refused = async |ctx: &PipelineCtx| {
            let r = require_signer_owns_every_governed_safe(
                ctx,
                &safes,
                signer().address(),
                OwnerCheckFor::Activation,
            )
            .await;
            let (forbidden, v) = r.unwrap_err().body("approved");
            assert!(forbidden);
            assert_eq!(v["error"], "signer_not_owner_of_every_safe", "{v}");
            assert_eq!(v["retryable"], false, "{v}");
            v["explanation"].as_str().unwrap().to_owned()
        };
        let way_out = owner_pin::way_out("south");
        assert!(!refused(&ctx).await.contains("out of Orbit"), "set up here");
        ctx.settings.machines.get_mut("south").unwrap().rootfile = None;
        let words = refused(&ctx).await;
        assert!(words.ends_with(&way_out), "{words}");
        assert_eq!(words.matches("out of Orbit").count(), 1, "{words}");
        let marker = crate::policy::ever_governed::marker_beside(&global);
        std::fs::write(marker, "first_recorded_unix = 1\n").unwrap();
        assert!(
            !refused(&ctx).await.contains("out of Orbit"),
            "limits existed"
        );
    }

    /// A wallet that owns one governed Safe but not the other is refused end to end, and no global
    /// mandate is written.
    #[tokio::test]
    async fn a_signer_owning_only_some_safes_is_refused_and_nothing_is_written() {
        let (ctx, _, global) = ctx_with(South::OtherOwner).await;
        let p = seed(&ctx, DOC);
        let msg = message_for_proposal(&p).unwrap();
        let sig = alloy::hex::decode(sign(&msg).await.trim_start_matches("0x")).unwrap();
        let Err(G1ActivationRefusal::Forbidden(v)) =
            activate_g1_with_signature(&ctx, &p, &msg, &sig, None).await
        else {
            panic!("a partial owner must be refused as forbidden");
        };
        assert_eq!(v["error"], "signer_not_owner_of_every_safe", "{v}");
        assert!(v["explanation"].as_str().unwrap().contains("south"), "{v}");
        assert!(ctx.mandates.active_global().is_none());
        assert!(!global.exists(), "nothing is written");
    }

    /// Owners that cannot be read are a distinct, retryable refusal that never counts against the
    /// signature rate limiter.
    #[tokio::test]
    async fn unreadable_owners_are_retryable_and_never_rate_limited() {
        let (ctx, _, _) = ctx_with(South::Fails).await;
        let p = seed(&ctx, DOC);
        let msg = message_for_proposal(&p).unwrap();
        let sig = sign(&msg).await;
        let st = state(&ctx);
        let peer: std::net::SocketAddr = "127.0.0.9:1".parse().unwrap();
        for _ in 0..35 {
            let r = proposal_approve(
                State(st.clone()),
                Path(p.id.clone()),
                axum::extract::ConnectInfo(peer),
                Some(Json(ActivationBody {
                    signature: Some(sig.clone()),
                    signer_address: None,
                })),
            )
            .await;
            let (status, v) = body(r).await;
            assert_eq!(status, 422, "{v}");
            assert_eq!(v["error"], "owners_unreadable", "{v}");
            assert_eq!(v["retryable"], true, "{v}");
            let words = v["explanation"].as_str().unwrap();
            assert!(
                words.contains("south") && words.contains("try again"),
                "{words}"
            );
            assert!(!words.contains("127.0.0.1"), "{words}");
        }
        assert!(ctx.mandates.active_global().is_none());
    }

    /// A Safe that proves the signer is not an owner (403, charged) outranks one whose owners cannot be
    /// read, in either order; a Safe not run here is judged first, without any read.
    #[tokio::test]
    async fn a_proven_wrong_signer_outranks_an_unreadable_safe() {
        let (ctx, reads, _) = ctx_with_east(South::OtherOwner, true).await;
        let me = signer().address();
        for order in [["south", "east"], ["east", "south"]] {
            let order: Vec<String> = order.iter().map(|s| s.to_string()).collect();
            let r = require_signer_owns_every_governed_safe(
                &ctx,
                &order,
                me,
                OwnerCheckFor::Activation,
            )
            .await;
            assert!(
                matches!(r, Err(OwnerCheckRefusal::NotOwner(_))),
                "{order:?}"
            );
        }
        let only_unreadable = vec!["east".to_string()];
        let r = require_signer_owns_every_governed_safe(
            &ctx,
            &only_unreadable,
            me,
            OwnerCheckFor::Activation,
        )
        .await;
        assert!(matches!(r, Err(OwnerCheckRefusal::Unreadable(_))));
        let before = reads.load(Ordering::SeqCst);
        let r = require_signer_owns_every_governed_safe(
            &ctx,
            &["north".to_string(), "ghost".to_string()],
            me,
            OwnerCheckFor::Activation,
        )
        .await;
        assert!(matches!(r, Err(OwnerCheckRefusal::NotRunHere(_))));
        assert_eq!(
            reads.load(Ordering::SeqCst),
            before,
            "no read before a not-run-here refusal"
        );
    }

    /// The remaining Safes are read in parallel, so two slow reads cost one bound under the send lock.
    #[tokio::test]
    async fn owner_reads_run_in_parallel() {
        // Three 1 s reads: serial would take 3 s; parallel takes about 1 s.
        // The 2 s threshold leaves a full second of margin either way.
        let (ctx, _, _) = ctx_with(South::Slow(1_000)).await;
        let started = std::time::Instant::now();
        let r = require_signer_owns_every_governed_safe(
            &ctx,
            &[
                "south".to_string(),
                "south".to_string(),
                "south".to_string(),
            ],
            signer().address(),
            OwnerCheckFor::Activation,
        )
        .await;
        assert!(r.is_ok());
        assert!(started.elapsed() < std::time::Duration::from_millis(2_000));
    }

    /// The activation stands while every snapshot fails.
    #[tokio::test]
    async fn activation_succeeds_while_all_snapshots_fail() {
        let (ctx, _, global) = ctx_with(South::OwnedToo).await;
        let p = seed(&ctx, DOC);
        let msg = message_for_proposal(&p).unwrap();
        let sig = alloy::hex::decode(sign(&msg).await.trim_start_matches("0x")).unwrap();
        let v = activate_g1_with_signature(&ctx, &p, &msg, &sig, None)
            .await
            .unwrap_or_else(|_| panic!("activation must succeed"));
        assert_eq!(v["approved"], true, "{v}");
        assert!(ctx.mandates.active_global().is_some());
        assert!(global.exists());
        let rows = v["snapshots"].as_array().unwrap();
        assert_eq!(rows.len(), 2, "{v}");
        assert!(rows.iter().all(|r| r["snapshot"] == "not_recorded"), "{v}");
    }

    /// An owner read under the send lock is bounded.
    #[tokio::test]
    async fn a_slow_owner_read_is_bounded() {
        let (ctx, _, _) = ctx_with(South::Slow(3_000)).await;
        let started = std::time::Instant::now();
        let r = require_signer_owns_every_governed_safe_within(
            &ctx,
            &["south".to_string()],
            signer().address(),
            OwnerCheckFor::Activation,
            std::time::Duration::from_millis(200),
        )
        .await;
        assert!(started.elapsed() < std::time::Duration::from_secs(2));
        assert!(
            matches!(r, Err(OwnerCheckRefusal::Unreadable(ref m)) if m.contains("south")),
            "a timed-out read is unreadable, not a wrong signer"
        );
    }

    /// A governed Safe this computer does not run is its own refusal, neither a wrong signer nor a
    /// network fault.
    #[tokio::test]
    async fn a_safe_not_run_here_is_its_own_refusal() {
        let (ctx, _, _) = ctx_with(South::OtherOwner).await;
        let r = require_signer_owns_every_governed_safe(
            &ctx,
            &["elsewhere".to_string()],
            signer().address(),
            OwnerCheckFor::Activation,
        )
        .await;
        assert!(
            matches!(r, Err(OwnerCheckRefusal::NotRunHere(ref m)) if m.contains("elsewhere") && m.contains("Nothing was activated")),
        );
    }

    /// The authorizing Safe's owners are read once per activation (the signature check already proved
    /// the signer owns it).
    #[tokio::test]
    async fn the_authorizing_safe_is_read_once() {
        let (ctx, north_reads, _) = ctx_with(South::OtherOwner).await;
        let p = seed(&ctx, DOC);
        let msg = message_for_proposal(&p).unwrap();
        let sig = alloy::hex::decode(sign(&msg).await.trim_start_matches("0x")).unwrap();
        let _ = activate_g1_with_signature(&ctx, &p, &msg, &sig, None).await;
        assert_eq!(north_reads.load(Ordering::SeqCst), 1);
    }

    /// The pre-sign owner list for a mandate naming a Safe this computer does not run says so plainly
    /// and offers no wallet to sign with.
    #[tokio::test]
    async fn presign_owners_refuse_plainly_for_a_safe_not_run_here() {
        let (ctx, _, _) = ctx_with(South::OtherOwner).await;
        let p = seed(
            &ctx,
            &DOC.replace(r#"["north", "south"]"#, r#"["north", "elsewhere"]"#),
        );
        let mut headers = HeaderMap::new();
        headers.insert(
            axum::http::header::AUTHORIZATION,
            "Bearer t".parse().unwrap(),
        );
        let (status, v) =
            body(proposal_owners(State(state(&ctx)), Path(p.id.clone()), headers).await).await;
        assert_eq!(status, 200, "{v}");
        assert_eq!(v["owners"], serde_json::json!([]), "{v}");
        let note = v["note"].as_str().unwrap();
        assert!(
            note.contains("elsewhere") && note.contains("does not run"),
            "{note}"
        );
        assert!(!note.contains("you may still sign"), "{note}");
    }

    /// Rolling back global limits needs the same signer, an owner of every governed Safe.
    #[tokio::test]
    async fn rollback_requires_an_owner_of_every_safe() {
        let (ctx, _, _) = ctx_with(South::OtherOwner).await;
        let doc = crate::policy::global::parse_global(DOC).unwrap();
        ctx.mandates
            .activate_global(&doc)
            .expect("seed an active global mandate");
        let active = ctx.mandates.active_global().unwrap();
        let toml_s = toml::to_string_pretty(&active).unwrap();
        let msg = activation::global_deactivation_message(&active.mandate.safes, &toml_s);
        let r = global_mandate_deactivate(
            State(state(&ctx)),
            Some(Json(ActivationBody {
                signature: Some(sign(&msg).await),
                signer_address: None,
            })),
        )
        .await;
        let (status, v) = body(r).await;
        assert_eq!(status, 403, "{v}");
        assert_eq!(v["error"], "signer_not_owner_of_every_safe", "{v}");
        assert!(
            v["explanation"]
                .as_str()
                .unwrap()
                .contains("Nothing was rolled back"),
            "{v}"
        );
        assert!(ctx.mandates.active_global().is_some(), "still active");
    }

    /// Declining on the page is in the audit trail, under the same name as the chat's decline, with who
    /// and where.
    #[tokio::test]
    async fn a_page_decline_is_audited_like_the_chat_one() {
        let (ctx, _, _) = ctx_with(South::OtherOwner).await;
        let p = seed(&ctx, DOC);
        let mut headers = HeaderMap::new();
        headers.insert(
            axum::http::header::AUTHORIZATION,
            "Bearer t".parse().unwrap(),
        );
        let (status, v) =
            body(proposal_reject(State(state(&ctx)), Path(p.id.clone()), headers.clone()).await)
                .await;
        assert_eq!(status, 200, "{v}");
        assert_eq!(v["rejected"], true, "{v}");
        // An id with no proposal: refused, and audited as such.
        let (status, _) =
            body(proposal_reject(State(state(&ctx)), Path("gp_none".into()), headers).await).await;
        assert_eq!(status, 404);
        let rows: Vec<serde_json::Value> = std::fs::read_to_string(ctx.audit.path())
            .unwrap()
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .filter(|r: &serde_json::Value| r["tool"] == "mandate_proposal_decline")
            .collect();
        assert_eq!(rows.len(), 2, "{rows:?}");
        let params: serde_json::Value =
            serde_json::from_str(rows[0]["params_json"].as_str().unwrap()).unwrap();
        assert_eq!(params["by"], "owner");
        assert_eq!(params["surface"], "owner_page");
        assert_eq!(params["proposal_id"], p.id.as_str());
        assert_eq!(rows[0]["outcome"], "policy_evaluated");
        assert_eq!(rows[1]["outcome"], "refused");
        assert_eq!(rows[1]["error"], "proposal_not_pending");
    }
}

#[cfg(all(test, feature = "write"))]
#[path = "setup_connection_tests.rs"]
mod setup_connection_tests;

#[cfg(all(test, feature = "write"))]
#[path = "existing_safe_read_tests.rs"]
mod existing_safe_read_tests;

/// The owner writes (pause and resume, on-chain pause, dismiss) need the owner token and the page's
/// own origin.
#[cfg(all(test, feature = "write"))]
mod origin_guard_tests {
    use super::*;
    fn test_app_state(ctx: &PipelineCtx) -> AppState {
        AppState {
            ctx: Arc::new(std::sync::RwLock::new(ctx.clone())),
            service: None,
            token: Arc::new("t".into()),
            guard: Arc::new(GuardConfig { hosts: vec![] }),
            read_bucket: Arc::new(RateBuckets::new(60, 60)),
            sig_failures: Arc::new(RateBuckets::new(60, 30)),
            owner_sign_begins: Arc::new(RateBuckets::new(60, 30)),
        }
    }
    fn headers(origin: Option<&str>) -> HeaderMap {
        let mut h = HeaderMap::new();
        h.insert("authorization", "Bearer t".parse().unwrap());
        h.insert("host", "127.0.0.1:7777".parse().unwrap());
        if let Some(o) = origin {
            h.insert("origin", o.parse().unwrap());
        }
        h
    }
    async fn ctx() -> PipelineCtx {
        let settings: crate::settings::Settings = toml::from_str("").unwrap();
        crate::setup::requirements::tests_support::offline_pipeline_ctx(&settings).await
    }
    #[tokio::test]
    async fn the_new_owner_writes_refuse_another_origin_or_none() {
        let ctx = ctx().await;
        for origin in [None, Some("https://evil.example")] {
            let r = agent_state::agent_post(
                State(test_app_state(&ctx)),
                headers(origin),
                Ok(Json(agent_state::PauseBody { paused: false })),
            )
            .await;
            assert_eq!(r.status(), StatusCode::FORBIDDEN, "agent {origin:?}");
            let r = portal_routes::dismiss_post(
                State(test_app_state(&ctx)),
                headers(origin),
                Ok(Json(serde_json::json!({"id": "op"}))),
            )
            .await;
            assert_eq!(r.status(), StatusCode::FORBIDDEN, "dismiss {origin:?}");
            let r = onchain_pause::onchain_post(
                State(test_app_state(&ctx)),
                headers(origin),
                Ok(Json(onchain_pause::Body {
                    action: onchain_pause::Action::Resume,
                })),
            )
            .await;
            assert_eq!(r.status(), StatusCode::FORBIDDEN, "onchain {origin:?}");
        }
        // The page's own origin gets past the guard (to the next check).
        let r = portal_routes::dismiss_post(
            State(test_app_state(&ctx)),
            headers(Some("http://127.0.0.1:7777")),
            Ok(Json(serde_json::json!({"id": "op"}))),
        )
        .await;
        assert_ne!(r.status(), StatusCode::FORBIDDEN);
    }
}

#[cfg(test)]
mod version_choice_wording_tests {
    #[test]
    fn the_version_choice_refusal_offers_chat_too() {
        assert!(super::VERSION_CHOICE_REFUSAL.contains("in chat"));
    }
}

#[cfg(test)]
mod ov_server2_tests {
    use super::*;

    /// The Pro perps layer counts as perps, as the legacy package does; other packages don't.
    #[test]
    fn the_pro_perps_layer_shows_the_perps_rows() {
        assert!(any_perps_package(["dialectic/orbit-pro-perps"].into_iter()));
        assert!(any_perps_package(
            ["dialectic/hyperliquid-perps"].into_iter()
        ));
        assert!(!any_perps_package(
            ["dialectic/starter-kit", "dialectic/orbit-pro"].into_iter()
        ));
    }

    /// Through the real read: a setup plan that selects the Pro perps layer shows the perps rows; one
    /// without perps doesn't.
    #[tokio::test]
    async fn a_setup_plan_with_the_pro_perps_layer_is_perps_in_use() {
        let dir = tempfile::tempdir().unwrap();
        let svc = crate::tools::tests::offline_service(dir.path()).await;
        let ctx = svc.pipeline_snapshot();
        let chain = ctx.settings.machines["demo"].chain.clone();
        assert!(!perps_in_use(&ctx), "nothing installed or selected");
        let plan = |ids: &[&str]| crate::onboard::setup_plan::SetupPlan {
            package_ids: ids.iter().map(|s| s.to_string()).collect(),
            proposal_transport: crate::onboard::setup_plan::ProposalTransport::OwnerExport,
        };
        crate::onboard::setup_plan::record(
            &ctx.settings.state_dir(),
            &chain,
            &plan(&["dialectic/starter-kit", "dialectic/orbit-pro-perps"]),
        )
        .unwrap();
        assert!(perps_in_use(&ctx));
    }

    #[test]
    fn a_planned_module_not_created_yet_counts_in_dollars() {
        use rows::SigningCurrency;
        assert!(matches!(
            planned_currency_before_module(Some(true), true),
            Some((SigningCurrency::Dollars, _))
        ));
        // Code there, a failed code read, or no planned setup: unread.
        assert!(planned_currency_before_module(Some(false), true).is_none());
        assert!(planned_currency_before_module(None, true).is_none());
        assert!(planned_currency_before_module(Some(true), false).is_none());
        assert_eq!(rows::money("500", &SigningCurrency::Dollars), "$500");
        let unread = rows::money("500", &SigningCurrency::Unread);
        assert_eq!(
            unread,
            "500 (amount shown when Orbit can read your wallet's currency)"
        );
        assert!(!unread.contains("could not"), "{unread}");
    }
    #[test]
    fn no_network_connection_is_named_and_not_retried() {
        use crate::onboard::envelope::Envelope;
        for (configured, loaded) in [(false, false), (true, false), (false, true)] {
            match no_connection_envelope("mainnet", configured, loaded) {
                Some(Envelope::NotAddressable { chain, why, actor }) => {
                    assert_eq!(chain, "mainnet");
                    assert!(
                        why.contains("no network connection set for Ethereum"),
                        "{why}"
                    );
                    assert!(
                        why.contains("Choose how Orbit connects to Ethereum"),
                        "{why}"
                    );
                    assert!(!why.contains('`') && !why.contains("rpc"), "{why}");
                    assert_eq!(actor, crate::onboard::driver_api::Actor::User);
                }
                other => panic!("{other:?}"),
            }
        }
        assert!(no_connection_envelope("mainnet", true, true).is_none());
    }
}

/// The access-key step on the owner page: a residence answer from the key service, through the
/// real mint path, the console's refusal and the page's answer scrub, keeps its link whole.
#[cfg(all(test, feature = "write"))]
mod residence_link_page_tests {
    use super::*;

    #[tokio::test]
    async fn the_residence_link_survives_the_console_scrub() {
        use tower::ServiceExt as _;
        const LINK: &str = "https://feed.dialectic.com/residence/rt_CONSOLE234";
        let app = Router::new().route(
            "/v1/register",
            axum::routing::post(|| async {
                (
                    StatusCode::FORBIDDEN,
                    Json(serde_json::json!({
                        "error": "residence_check_needed",
                        "link": LINK,
                        "ticket": "rt_CONSOLE234",
                        "expires_in_s": 900,
                    })),
                )
            }),
        );
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", l.local_addr().unwrap());
        tokio::spawn(async move { axum::serve(l, app).await.unwrap() });
        let dir = tempfile::tempdir().unwrap();
        let store = crate::credentials::CredentialStore::new(dir.path().join("credentials"));
        let signer = alloy::signers::local::PrivateKeySigner::random();
        let identity = crate::watchdog_settings::Identity {
            safe: "base-safe".into(),
            expected_safe: alloy::primitives::Address::repeat_byte(0x11),
            expected_chain_id: 8453,
        };
        let safe = identity.expected_safe;
        let report = crate::install_mint::buy(
            &reqwest::Client::new(),
            &url,
            safe,
            8453,
            &signer,
            &store,
            1_763_700_000,
            crate::install_mint::Context {
                package_id: "package access",
                curator: "dialectic",
                chain: "base",
                safe: Some(safe),
            },
            dir.path(),
        )
        .await;
        let answer =
            crate::tools::credential_tools::access_answer(&identity, &report, false).unwrap_err();
        let err = crate::tools::credential_tools::residence_error(&answer).expect("an error");
        let outcome = console::unwrap_result(Err(err));
        // The page's own answer path: the console's response, then the answer scrub.
        let page = Router::new()
            .route(
                "/answer",
                axum::routing::post(move || {
                    let outcome = outcome.clone();
                    async move { console_response(outcome) }
                }),
            )
            .layer(axum::middleware::from_fn(scrub_json_body));
        let resp = page
            .oneshot(
                axum::http::Request::builder()
                    .method("POST")
                    .uri("/answer")
                    .body(axum::body::Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert!(resp.status().is_client_error(), "{}", resp.status());
        let bytes = axum::body::to_bytes(resp.into_body(), 1 << 20)
            .await
            .unwrap();
        let v: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(v["data"]["code"], crate::residence::NEEDED, "{v}");
        assert_eq!(v["data"]["link"], LINK, "{v}");
        assert_eq!(
            v["data"]["owner_words"],
            crate::residence::owner_words(LINK)
        );
        assert_eq!(v["error"], crate::residence::owner_words(LINK));
        assert!(!v.to_string().contains("[endpoint]"), "{v}");
    }
}

/// The page's answer scrub never rewrites a text the owner signs: kept byte for byte, or the
/// answer is refused when it would carry a configured secret.
#[cfg(test)]
mod signed_text_scrub_tests {
    use super::*;

    async fn through_the_scrub(answer: serde_json::Value) -> (StatusCode, serde_json::Value) {
        use tower::ServiceExt as _;
        let page = Router::new()
            .route(
                "/answer",
                axum::routing::post(move || {
                    let answer = answer.clone();
                    async move { Json(answer) }
                }),
            )
            .layer(axum::middleware::from_fn(scrub_json_body));
        let resp = page
            .oneshot(
                axum::http::Request::builder()
                    .method("POST")
                    .uri("/answer")
                    .body(axum::body::Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        let status = resp.status();
        let bytes = axum::body::to_bytes(resp.into_body(), 1 << 20)
            .await
            .unwrap();
        (status, serde_json::from_slice(&bytes).unwrap())
    }

    #[tokio::test]
    async fn a_signed_text_with_a_configured_secret_is_refused_not_rewritten() {
        let configured = "https://page-scrub.invalid/v2/PAGESCRUBSECRET123456";
        crate::redact::register_endpoint(configured, Some("your Base endpoint"));
        let message = format!("The new list: primary {configured}");
        let (status, v) = through_the_scrub(serde_json::json!({
            "sentence": "fine",
            "message_to_sign": message,
            "signing_link": crate::signing_page::message_link(&message),
            "confirm": "c",
        }))
        .await;
        assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR, "{v}");
        assert!(v.get("message_to_sign").is_none(), "{v}");
        assert!(!v.to_string().contains("PAGESCRUBSECRET"), "{v}");
        assert!(v["error"].as_str().unwrap().contains("Safe app"), "{v}");
    }

    #[tokio::test]
    async fn a_signed_text_without_a_secret_is_kept_byte_for_byte() {
        // Configured without a path: the whole address is a known secret, its bare host is not.
        crate::redact::register_endpoint("https://skeep.invalid", Some("your Base endpoint"));
        let message = "The new list: primary skeep.invalid.".to_string();
        let (status, v) = through_the_scrub(serde_json::json!({
            "sentence": "Saved for https://skeep.invalid",
            "message_to_sign": message,
            "signing_link": crate::signing_page::message_link(&message),
        }))
        .await;
        assert_eq!(status, StatusCode::OK, "{v}");
        assert_eq!(v["message_to_sign"], message.as_str());
        assert_eq!(
            v["signing_link"],
            crate::signing_page::message_link(&message).as_str()
        );
        assert!(
            !v["sentence"]
                .as_str()
                .unwrap()
                .contains("https://skeep.invalid"),
            "{v}"
        );
    }
}

#[cfg(test)]
mod feed_symbols_tests {
    use super::*;
    use alloy::primitives::Address;

    fn route(registered: bool) -> module_settings::FeedRoute {
        module_settings::FeedRoute {
            registered,
            first: Address::ZERO,
            second: Address::ZERO,
        }
    }

    #[test]
    fn stored_names_are_used_and_unknown_tokens_stay_empty() {
        let store =
            crate::indexer::store::IndexerStore::open(std::path::Path::new(":memory:")).unwrap();
        let reference = crate::kit_chain::network_by_id(8453)
            .expect("a supported network")
            .key;
        let named = Address::repeat_byte(0xab);
        let by_reference = Address::repeat_byte(0xcd);
        let unknown = Address::repeat_byte(0xef);
        let unregistered = Address::repeat_byte(0x12);
        store
            .put_token_meta("my-base", &format!("0x{named:x}"), Some("WETH"), Some(18))
            .unwrap();
        store
            .put_token_meta(
                reference,
                &format!("0x{by_reference:X}"),
                Some("cbBTC"),
                Some(8),
            )
            .unwrap();
        let feeds = std::collections::BTreeMap::from([
            (named, route(true)),
            (by_reference, route(true)),
            (unknown, route(true)),
            (unregistered, route(false)),
        ]);

        let tokens = stored_feed_tokens(&store, "my-base", 8453, &feeds);
        let found: Vec<(String, Option<String>)> =
            tokens.into_iter().map(|t| (t.address, t.symbol)).collect();
        assert_eq!(
            found,
            vec![
                (format!("0x{named:x}"), Some("WETH".to_string())),
                (format!("0x{by_reference:x}"), Some("cbBTC".to_string())),
                (format!("0x{unknown:x}"), None),
            ]
        );
    }
}

/// The owner page says "wallet", never "Safe", in these sentences (Product, 20 Dec). Each is
/// pinned word for word; the inline refusals by their source line.
#[cfg(test)]
mod wallet_words_tests {
    #[test]
    fn the_owner_page_sentences_say_wallet() {
        // Setup approval refusal: the page shows it as the line (wizard/SetupApprovalOne.tsx).
        assert_eq!(
            crate::onboard::setup_approval::NO_COMMON_OWNER.message,
            "This approval needs one approval key that can approve for every wallet it covers, and this signature isn't from one. Nothing was changed."
        );
        assert_eq!(
            super::owner_signed::words::NOT_OWNER,
            "That signature isn't from one of your approval keys, or it was made for a different change. Nothing was changed."
        );
        assert_eq!(
            super::owner_signed::words::NO_COMMON_OWNER,
            "This change needs one approval key that can approve for every wallet it affects, and no single key can. Nothing was changed."
        );
        assert_eq!(
            super::owner_signed::words::NO_SAFE_HERE,
            "Orbit can't find your wallet right now, so it can't ask you to confirm this. Nothing was changed."
        );
        assert_eq!(
            crate::tools::subscription_checkout_tools::PACKAGE_REINSTALL_REQUIRED_WORDS,
            "The subscription package on this wallet is older than the version its publisher offers now. Nothing was charged. Reinstalling the package brings in the current version."
        );
        // Inline refusals and notes, each in its own file.
        for (src, line) in [
            (
                include_str!("mod.rs"),
                "{name}: unavailable (wallet is not configured)",
            ),
            (
                include_str!("mod.rs"),
                "An exact watchdog wallet and chain are required",
            ),
            (
                include_str!("module_settings/controls.rs"),
                "On-chain settings or wallet identity changed; refresh the draft before review",
            ),
            (
                include_str!("module_settings/feed_inventory.rs"),
                "\"Wallet scope unavailable\"",
            ),
            (
                include_str!("module_settings/feed_inventory.rs"),
                "RPC chain differs from the configured wallet",
            ),
            (
                include_str!("owner_pin_gate.rs"),
                "Refused(\"Select a configured wallet\"",
            ),
        ] {
            assert!(src.contains(line), "{line}");
        }
    }
}

#[cfg(test)]
mod approve_refusal_body_tests {
    /// The page's 422 carries the review's status after the refusal, read from the review itself.
    #[test]
    fn the_approve_refusal_carries_the_review_status() {
        let src = include_str!("mod.rs");
        let f = &src[src.find("async fn confirmation_approve(").unwrap()..];
        let f = &f[..f.find("\n}\n").unwrap()];
        let err = &f[f.find("let mut body = approve_refusal_body(&e);").unwrap()..];
        assert!(err.contains(".get_pending(&id)"));
        assert!(err.contains("body[\"review\"] = status.into();"));
        assert!(err.find("body[\"review\"]").unwrap() < err.find("UNPROCESSABLE_ENTITY").unwrap());
    }

    use super::*;

    /// The review card tells the cases apart by `code`, never by the text.
    #[test]
    fn each_refusal_carries_its_code() {
        let unknown = approve_refusal_body(&Error::BroadcastUnknown("x".into()));
        assert_eq!(unknown["approved"], false);
        assert_eq!(unknown["code"], "broadcast_unknown");
        assert_eq!(unknown["retry"], false);
        assert_eq!(unknown["next"], crate::writes::execute::UNCERTAIN_NEXT);
        let denied = approve_refusal_body(&Error::PolicyDenied {
            rule: "global.caps.concentration.nav_stale_safe".into(),
            explanation: "e".into(),
            remediation: None,
        });
        assert_eq!(denied["code"], "policy_denied");
        assert_eq!(denied["rule"], "global.caps.concentration.nav_stale_safe");
        let refused = approve_refusal_body(&Error::InputRefused {
            code: "gas_top_up_too_early",
            message: "m".into(),
        });
        assert_eq!(refused["code"], "refused:gas_top_up_too_early");
        let sim = approve_refusal_body(&Error::SimFailed {
            code: "min_output".into(),
            explanation: "e".into(),
            remediation: None,
            details: None,
        });
        assert_eq!(sim["code"], "sim_failed");
        assert_eq!(sim["rule"], "min_output");
        let other = approve_refusal_body(&Error::InvalidParams("p".into()));
        assert_eq!(other["code"], "other");
        assert!(other["error"].as_str().is_some());
    }
}
