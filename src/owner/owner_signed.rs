//! DIA-3418: owner-page actions that need the owner's wallet, not only the page's token.
//!
//! The owner token is readable by every program running as the owner's user, so it cannot show that
//! a person chose. A route declared [`super::Exposure::OwnerSigned`] refuses a token-only request
//! with 403 `owner_signature_required` before its handler runs. The page then asks at
//! [`BEGIN_ROUTE`] for the question (the text to sign, a one-time reference and the public signing
//! link), the owner signs it with a wallet that controls the Safe, and the page repeats exactly the
//! same request with the answer in [`HEADER`].
//!
//! There is no new verifier: the question is a `chat_confirm` review checked by the class-A owner
//! check chat already uses (`tools::owner_chat_steps`). It is bound to the request's digest
//! ([`request_digest`]: method, path, canonical JSON body), used once, and lapses after an hour.

use super::{AppState, Exposure, ROUTES, authed};
use axum::{
    Json,
    extract::State,
    http::{HeaderMap, StatusCode},
    response::IntoResponse,
};
use base64::Engine as _;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

/// The request header carrying the owner's answer (base64url JSON, [`Proof`]).
pub const HEADER: &str = "x-orbit-owner-signature";
/// `POST {"path", "body"}`: the question for exactly that request.
pub const BEGIN_ROUTE: &str = "/api/owner-sign/begin";
/// The refusal code the page turns into the confirm card.
pub const REQUIRED_CODE: &str = "owner_signature_required";
/// The largest request body a signed route reads.
pub const MAX_BODY: usize = 64 * 1024;

/// The plain sentences the page shows. No codes, nothing technical.
pub mod words {
    /// The token alone was refused; the page opens the confirm card.
    pub const REQUIRED: &str = "Confirm this with your wallet to continue. Nothing was changed.";
    pub const EXPIRED: &str =
        "That confirmation ran out of time or was already used. Nothing was changed. Try again.";
    pub const CHANGED: &str = "Something changed since you were asked, so that signature no longer fits. Nothing was changed. Try again.";
    pub const NOT_OWNER: &str = "That signature isn't from one of your approval keys, or it was made for a different change. Nothing was changed.";
    pub const NO_COMMON_OWNER: &str = "This change needs one approval key that can approve for every wallet it affects, and no single key can. Nothing was changed.";
    pub const UNREADABLE: &str = "That signature couldn't be read. Nothing was changed. Try again.";
    /// The settings changed since the page read them, before any signature was asked.
    pub const CHANGED_BEFORE_ASKING: &str = "Something changed since this page was loaded. Nothing was changed. Reload the page and try again.";
    pub const UNAVAILABLE: &str = "Orbit couldn't check this confirmation right now. Nothing was changed. Try again in a moment.";
    pub const UNKNOWN_ROUTE: &str = "This change can't be confirmed here. Nothing was changed.";
    pub const NO_SAFE_HERE: &str = "Orbit can't find your wallet right now, so it can't ask you to confirm this. Nothing was changed.";
    pub const UNREADABLE_REQUEST: &str =
        "This request couldn't be read. Nothing was changed. Reload the page and try again.";
    /// Review LOW 5: the record that a Safe was set up here couldn't be saved.
    pub const RECORD_UNSAVED: &str = "Orbit couldn't save a record on this computer, so it can't take owner steps from this page right now. Nothing was changed. Check that the computer has free space, then try again.";
}

/// What the gate decided for one request, handed to the route's handler as a request extension.
/// A handler whose change depends on state the gate read checks that state again under its own lock
/// against this decision, so a change made in between never runs without the signature it needs.
#[derive(Debug, Clone)]
pub enum Gate {
    /// No Safe was ever set up here: no owner wallet to ask.
    NoOwnerYet,
    /// The route's scope waived the signature for this body.
    Waived,
    /// The step said this request changes nothing that needs the owner.
    NotNeeded,
    /// The owner signed exactly this question; `facts` are what they signed for.
    Signed { facts: Value },
}

/// When a signed route asks for the signature.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Scope {
    /// Whenever the step says the request needs the owner (`page_owner_step`): always for most
    /// routes; for connections only a changed list, for the watchdog only a loosening, for the Orbit
    /// version only going back.
    Always,
    /// DIA-3545: "I saved my backup" with the backup's own code (`download_id`) stays one click. The
    /// code reaches only the browser that did the (signed) download, and the handler checks it.
    /// Without it, the owner signs.
    UnlessBackupCode,
}

impl Scope {
    /// The request runs on the token alone.
    pub fn waived(self, body: &Value) -> bool {
        match self {
            Self::Always => false,
            Self::UnlessBackupCode => body
                .get("download_id")
                .and_then(Value::as_str)
                .is_some_and(|c| !c.trim().is_empty()),
        }
    }
}

/// The digest a page question is bound to: method, path and the canonical (JCS) body.
pub fn request_digest(method: &str, path: &str, body: &Value) -> String {
    let canonical = serde_jcs::to_vec(body).unwrap_or_default();
    let mut bytes = format!("orbit-owner-page/1\n{method}\n{path}\n").into_bytes();
    bytes.extend_from_slice(&canonical);
    format!("{:x}", alloy::primitives::keccak256(bytes))
}

/// The owner's answer, as the page sends it in [`HEADER`].
#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Proof {
    pub confirm: String,
    pub signature: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub signer_address: Option<String>,
}

pub fn encode_proof(p: &Proof) -> String {
    base64::engine::general_purpose::URL_SAFE_NO_PAD
        .encode(serde_json::to_vec(p).unwrap_or_default())
}

pub fn parse_proof(header: &str) -> Option<Proof> {
    let raw = base64::engine::general_purpose::URL_SAFE_NO_PAD
        .decode(header.trim().trim_end_matches('='))
        .ok()?;
    serde_json::from_slice(&raw).ok()
}

/// The body as JSON for the digest: an empty body is `null`; anything else must be a JSON object,
/// the one shape every page request has and the steps read by field name.
pub fn body_value(bytes: &[u8]) -> Option<Value> {
    if bytes.iter().all(u8::is_ascii_whitespace) {
        return Some(Value::Null);
    }
    serde_json::from_slice(bytes).ok().filter(Value::is_object)
}

/// A concrete path fits a table path with `{param}` segments.
pub fn route_matches(pattern: &str, path: &str) -> bool {
    let p: Vec<&str> = pattern.split('/').collect();
    let q: Vec<&str> = path.split('/').collect();
    p.len() == q.len()
        && p.iter()
            .zip(&q)
            .all(|(a, b)| (a.starts_with('{') && a.ends_with('}') && !b.is_empty()) || a == b)
}

/// The signed route a concrete POST path is, with its scope.
pub fn signed_route(path: &str) -> Option<Scope> {
    ROUTES.iter().find_map(|(m, p, e)| match e {
        Exposure::OwnerSigned(scope) if *m == "POST" && route_matches(p, path) => Some(*scope),
        _ => None,
    })
}

fn refuse(status: StatusCode, code: &str, error: &str) -> axum::response::Response {
    (
        status,
        [(axum::http::header::CACHE_CONTROL, "no-store")],
        Json(json!({"error": error, "code": code})),
    )
        .into_response()
}

fn unauthorized() -> axum::response::Response {
    (
        StatusCode::UNAUTHORIZED,
        [(axum::http::header::CACHE_CONTROL, "no-store")],
        Json(json!({"error": "unauthorized"})),
    )
        .into_response()
}

/// Before any Safe is set up here there is no owner wallet to ask: the page works as before.
fn no_owner_yet(state: &AppState) -> bool {
    !safe_was_set_up(&state.ctx().settings)
}

/// The sticky record that a Safe was set up on this host (`<state_dir>/owner-safe-set-up`).
pub const SAFE_SET_UP_MARKER: &str = "owner-safe-set-up";

/// Whether a Safe was ever set up here. Sticky: once a Safe is configured, removing it from the
/// config file does not turn the owner's signature off again. Written the first time a Safe is
/// seen; the approved-connections record's guarded networks count too.
pub fn safe_was_set_up(settings: &crate::settings::Settings) -> bool {
    set_up_record(settings).unwrap_or(true)
}

/// [`safe_was_set_up`], with `Err` when a Safe is configured but the sticky record couldn't be
/// written (review LOW 5): the signed routes then refuse rather than rely on the config alone.
pub fn set_up_record(settings: &crate::settings::Settings) -> Result<bool, &'static str> {
    let configured = settings.machines.values().any(|c| !c.safe.is_zero());
    // A unit test's settings without their own state folder never touch the real one.
    if cfg!(test) && settings.state_dir.is_none() {
        return Ok(configured);
    }
    let dir = settings.state_dir();
    let marker = dir.join(SAFE_SET_UP_MARKER);
    if configured {
        if !marker.exists() {
            let written = std::fs::create_dir_all(&dir).and_then(|_| {
                std::fs::write(
                    &marker,
                    b"A Safe was set up on this host; the owner page asks the owner's wallet for its owner-only actions.\n",
                )
            });
            if let Err(e) = written {
                tracing::warn!(error = %e, "could not record that a Safe was set up here");
                return Err("record_unsaved");
            }
        }
        return Ok(true);
    }
    Ok(marker.exists() || crate::connections_approved::any_guarded(settings))
}

/// Run a signed route's request only with the owner's answer to exactly it, unless its scope or its
/// step waives the signature.
pub(super) async fn enforce(
    state: AppState,
    scope: Scope,
    request: axum::extract::Request,
    next: axum::middleware::Next,
) -> axum::response::Response {
    if !authed(&state, request.headers()) {
        return unauthorized();
    }
    let (parts, body) = request.into_parts();
    let Ok(bytes) = axum::body::to_bytes(body, MAX_BODY).await else {
        return refuse(
            StatusCode::PAYLOAD_TOO_LARGE,
            "request_too_large",
            words::UNREADABLE_REQUEST,
        );
    };
    // The handler learns what the gate decided (`Gate`), so it can refuse a request whose state
    // changed after a "no signature needed" decision instead of re-deciding on a later read.
    let rebuilt = |gate: Gate| {
        let mut parts = parts.clone();
        parts.extensions.insert(gate);
        axum::extract::Request::from_parts(parts, axum::body::Body::from(bytes.clone()))
    };
    // Not JSON: refused here, so a route that ignores its body never runs on one the digest can't name.
    let Some(value) = body_value(&bytes) else {
        return refuse(
            StatusCode::BAD_REQUEST,
            "request_unreadable",
            words::UNREADABLE_REQUEST,
        );
    };
    // Review LOW 5: fail closed when the record that a Safe was set up here can't be saved.
    if set_up_record(&state.ctx().settings).is_err() {
        return refuse(
            StatusCode::SERVICE_UNAVAILABLE,
            "record_unsaved",
            words::RECORD_UNSAVED,
        );
    }
    if no_owner_yet(&state) {
        return next.run(rebuilt(Gate::NoOwnerYet)).await;
    }
    if scope.waived(&value) {
        return next.run(rebuilt(Gate::Waived)).await;
    }
    let path = parts.uri.path().to_string();
    let proof = parts
        .headers
        .get(HEADER)
        .and_then(|v| v.to_str().ok())
        .map(parse_proof);
    #[cfg(feature = "write")]
    {
        // No owner check without the tool substrate (a ceremony-only page): refused, fail closed.
        let Some(service) = state.service.as_ref() else {
            return match proof {
                None => refuse(StatusCode::FORBIDDEN, REQUIRED_CODE, words::REQUIRED),
                Some(_) => refuse(
                    StatusCode::SERVICE_UNAVAILABLE,
                    "owner_signature_unavailable",
                    words::UNAVAILABLE,
                ),
            };
        };
        let digest = request_digest(parts.method.as_str(), &path, &value);
        let ask = match service.page_owner_step(&path, &value, &digest).await {
            Ok(None) => return next.run(rebuilt(Gate::NotNeeded)).await,
            Ok(Some(ask)) => ask,
            Err(r) => return refuse(StatusCode::CONFLICT, r.code, &r.message),
        };
        let Some(proof) = proof else {
            audit(&state, &path, ask.step.name(), "needs_owner_signature");
            return refuse(StatusCode::FORBIDDEN, REQUIRED_CODE, words::REQUIRED);
        };
        let Some(proof) = proof else {
            audit(&state, &path, ask.step.name(), "owner_signature_unreadable");
            return refuse(
                StatusCode::FORBIDDEN,
                "owner_signature_unreadable",
                words::UNREADABLE,
            );
        };
        match service
            .page_redeem(
                &ask,
                &proof.confirm,
                &proof.signature,
                proof.signer_address.as_deref(),
            )
            .await
        {
            Ok(_) => {
                audit(&state, &path, ask.step.name(), "owner_signature");
                next.run(rebuilt(Gate::Signed {
                    facts: ask.facts.clone(),
                }))
                .await
            }
            Err(r) => {
                audit(&state, &path, ask.step.name(), r.code);
                refuse(StatusCode::FORBIDDEN, r.code, &r.message)
            }
        }
    }
    #[cfg(not(feature = "write"))]
    {
        // No owner check in this build: a change that needs the owner's wallet is refused.
        let _ = (path, proof, next, rebuilt);
        refuse(StatusCode::FORBIDDEN, REQUIRED_CODE, words::UNKNOWN_ROUTE)
    }
}

#[cfg(feature = "write")]
fn audit(state: &AppState, path: &str, step: &str, code: &str) {
    let outcome = if code == "owner_signature" {
        crate::safety::audit_log::AuditOutcome::PolicyEvaluated
    } else {
        crate::safety::audit_log::AuditOutcome::Refused
    };
    state.ctx().audit.record(
        "owner_page_signature",
        "n/a",
        "n/a",
        outcome,
        &json!({"route": path, "step": step, "surface": "owner_page", "code": code}).to_string(),
        None,
        None,
        None,
        Some(code),
    );
}

/// `POST {path, body}` where `body` is the exact request body text the page will send.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct BeginBody {
    path: String,
    #[serde(default)]
    body: Option<String>,
}

/// The question for one signed request: the sentence, the exact text to sign, the one-time
/// reference, the public signing link and when it lapses. Nothing changes.
pub(super) async fn begin(
    State(state): State<AppState>,
    axum::extract::ConnectInfo(peer): axum::extract::ConnectInfo<std::net::SocketAddr>,
    headers: HeaderMap,
    body: axum::body::Bytes,
) -> axum::response::Response {
    if !authed(&state, &headers) {
        return unauthorized();
    }
    // Each question stages a file and reads the Safe's owners on a paid connection.
    if state
        .owner_sign_begins
        .charge(peer.ip(), chrono::Utc::now().timestamp())
    {
        return super::slow_down_response();
    }
    let Ok(b) = serde_json::from_slice::<BeginBody>(&body) else {
        return refuse(
            StatusCode::BAD_REQUEST,
            "request_unreadable",
            words::UNREADABLE_REQUEST,
        );
    };
    let Some(value) = body_value(b.body.as_deref().unwrap_or_default().as_bytes()) else {
        return refuse(
            StatusCode::BAD_REQUEST,
            "request_unreadable",
            words::UNREADABLE_REQUEST,
        );
    };
    let Some(scope) = signed_route(&b.path) else {
        return refuse(
            StatusCode::BAD_REQUEST,
            "owner_signature_not_needed",
            words::UNKNOWN_ROUTE,
        );
    };
    if scope.waived(&value) || no_owner_yet(&state) {
        return refuse(
            StatusCode::CONFLICT,
            "owner_signature_not_needed",
            words::UNKNOWN_ROUTE,
        );
    }
    #[cfg(feature = "write")]
    {
        let Some(service) = state.service.as_ref() else {
            return refuse(
                StatusCode::SERVICE_UNAVAILABLE,
                "owner_signature_unavailable",
                words::UNAVAILABLE,
            );
        };
        let digest = request_digest("POST", &b.path, &value);
        let ask = match service.page_owner_step(&b.path, &value, &digest).await {
            Ok(Some(ask)) => ask,
            Ok(None) => {
                return refuse(
                    StatusCode::CONFLICT,
                    "owner_signature_not_needed",
                    words::UNKNOWN_ROUTE,
                );
            }
            Err(r) => return refuse(StatusCode::CONFLICT, r.code, &r.message),
        };
        match service.page_stage(&ask).await {
            Ok(q) => (
                [(axum::http::header::CACHE_CONTROL, "no-store")],
                Json(json!({
                    "sentence": q.sentence,
                    "message_to_sign": q.message,
                    "signing_link": crate::signing_page::message_link(&q.message),
                    "confirm": q.confirm,
                    "expires_at": q.expires_at,
                })),
            )
                .into_response(),
            Err(r) => refuse(StatusCode::CONFLICT, r.code, &r.message),
        }
    }
    #[cfg(not(feature = "write"))]
    {
        refuse(
            StatusCode::CONFLICT,
            "owner_signature_unavailable",
            words::UNKNOWN_ROUTE,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Review LOW 5: a Safe configured but the sticky record can't be written: the record reads
    /// as an error (the signed routes refuse with plain words), never as "no owner yet".
    #[test]
    fn an_unwritable_set_up_record_fails_closed() {
        let d = tempfile::tempdir().unwrap();
        let blocker = d.path().join("a-file");
        std::fs::write(&blocker, b"x").unwrap();
        let toml = format!(
            "[safes.a]\nchain = \"base\"\nsafe = \"{}\"\nmodule = \"{}\"\n",
            alloy::primitives::Address::repeat_byte(1),
            alloy::primitives::Address::repeat_byte(3),
        );
        let mut settings: crate::settings::Settings = toml::from_str(&toml).unwrap();
        settings.state_dir = Some(blocker.join("state"));
        assert_eq!(set_up_record(&settings), Err("record_unsaved"));
        assert!(safe_was_set_up(&settings), "still asks the owner's wallet");
        settings.state_dir = Some(d.path().join("state"));
        assert_eq!(set_up_record(&settings), Ok(true));
        assert!(d.path().join("state").join(SAFE_SET_UP_MARKER).exists());
        assert!(!words::RECORD_UNSAVED.contains('_'));
    }

    #[test]
    fn the_digest_names_method_path_and_canonical_body() {
        let a = request_digest("POST", "/api/x", &json!({"b": 1, "a": 2}));
        assert_eq!(
            a,
            request_digest("POST", "/api/x", &json!({"a": 2, "b": 1}))
        );
        assert_ne!(
            a,
            request_digest("POST", "/api/y", &json!({"a": 2, "b": 1}))
        );
        assert_ne!(
            a,
            request_digest("POST", "/api/x", &json!({"a": 3, "b": 1}))
        );
        assert_ne!(a, request_digest("GET", "/api/x", &json!({"a": 2, "b": 1})));
    }

    #[test]
    fn a_concrete_path_fits_its_table_pattern_only() {
        assert!(route_matches(
            "/api/confirmations/{id}/approve",
            "/api/confirmations/p1/approve"
        ));
        assert!(!route_matches(
            "/api/confirmations/{id}/approve",
            "/api/confirmations//approve"
        ));
        assert!(!route_matches(
            "/api/confirmations/{id}/approve",
            "/api/confirmations/p1/reject"
        ));
        assert!(!route_matches("/api/settings/rpcs", "/api/settings/rpcs/x"));
    }

    #[test]
    fn saying_the_backup_is_saved_needs_its_code_or_a_signature() {
        let s = Scope::UnlessBackupCode;
        assert!(s.waived(&json!({"download_id": "ABCD-EFGH", "saved_by_user": true})));
        for body in [
            json!({"delivery_revision": "00", "saved_by_user": true}),
            json!({"download_id": "", "saved_by_user": true}),
            json!({"download_id": "  ", "saved_by_user": true}),
            json!({"download_id": 7, "saved_by_user": true}),
            json!(null),
        ] {
            assert!(!s.waived(&body), "{body}");
        }
        assert!(!Scope::Always.waived(&json!({"download_id": "ABCD"})));
    }

    #[test]
    fn a_proof_round_trips_through_the_header_and_nothing_else_parses() {
        let p = Proof {
            confirm: "r".into(),
            signature: "0x00".into(),
            signer_address: None,
        };
        let back = parse_proof(&encode_proof(&p)).unwrap();
        assert_eq!(back.confirm, "r");
        assert!(parse_proof("not base64 json").is_none());
        let extra = base64::engine::general_purpose::URL_SAFE_NO_PAD
            .encode(br#"{"confirm":"r","signature":"s","passkey":{}}"#);
        assert!(parse_proof(&extra).is_none(), "no other kind of proof");
    }

    #[test]
    fn an_empty_body_is_null_and_anything_else_must_be_json() {
        assert_eq!(body_value(b""), Some(Value::Null));
        assert_eq!(body_value(b"  \n"), Some(Value::Null));
        assert_eq!(body_value(b"{}"), Some(json!({})));
        assert_eq!(body_value(b"not json"), None);
    }

    #[test]
    fn the_page_texts_are_short_and_plain() {
        for text in [
            words::REQUIRED,
            words::EXPIRED,
            words::CHANGED,
            words::NOT_OWNER,
            words::NO_COMMON_OWNER,
            words::UNREADABLE,
            words::UNAVAILABLE,
            words::UNKNOWN_ROUTE,
            words::RECORD_UNSAVED,
            words::UNREADABLE_REQUEST,
        ] {
            assert!(text.lines().count() <= 6, "{text}");
            assert!(!text.contains('_'), "no codes in owner text: {text}");
        }
    }
}
