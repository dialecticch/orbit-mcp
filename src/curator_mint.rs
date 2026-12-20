//! Package-access key mint: `POST {endpoint}/v1/register` mints a Safe-bound `dlk_` key at no fee.
//!
//! Each request is signed by this install's operator EOA:
//!
//! ```text
//! sig = EIP-191 personal_sign(MINT_DOMAIN ++ JCS({aud, chain_id, issued_at, safe}))
//! ```
//!
//! `issued_at` is integer unix seconds, fresh on every attempt (see [`fresh_issued_at`]).
//! `safe` is signed exactly as sent in the body (EIP-55 checksum).
//!
//! The minted key goes from the response body straight to the credential store;
//! [`Outcome::Minted`] carries a [`Receipt`] and no key.

use alloy::primitives::Address;

use crate::{Error, Result};

/// The EIP-191 message prefix.
pub const MINT_DOMAIN: &str = "dialectic-register/1\n";

/// How a package-access key is obtained in this build.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PaymentMode {
    /// The operator keystore signs the request; nothing is charged.
    OperatorPays,
    /// The user's own wallet would sign. Not built.
    UserPays,
}

/// What this build supports.
pub fn payment_modes() -> &'static [PaymentMode] {
    &[PaymentMode::OperatorPays]
}

// ── user-facing words ───────────────────────────────────────────────────────

/// The curator still asks for the legacy payment.
pub const UPDATE_ORBIT_WHY: &str = "Orbit couldn't get its free access key: the service still \
     asks for the old payment, which this version of Orbit no longer makes. Nothing was charged.";
pub const UPDATE_ORBIT_HINT: &str = "Update Orbit, then try again.";
/// The slug reported for the legacy payment answer.
pub const PAYMENT_REQUIRED: &str = "payment_required";

pub const REGISTRATION_REFUSED: &str = "registration_refused";
pub const REFUSED_WHY: &str =
    "Orbit can't get an access key for this wallet. Nothing was charged and nothing was created.";
pub const REFUSED_HINT: &str = "Trying again will not change this.";
/// A residence answer whose link Orbit won't relay.
pub const RESIDENCE_UNREADABLE_WHY: &str = "Orbit couldn't get its access key right now. \
     Nothing was charged; try again shortly.";
/// The curator refused the signed origin (`wrong_audience`) or the body's `aud`
/// isn't the signed one (`mint_signature_invalid`).
pub const AUDIENCE_WHY: &str =
    "This package's provider couldn't be reached correctly; update Orbit or try again.";
pub const NOT_OPERATOR_WHY: &str = "Orbit can't get an access key for this wallet yet: this \
     computer's agent isn't recorded as this wallet's agent. Nothing was charged.";
pub const NOT_OPERATOR_HINT: &str = "Finish setting up the wallet, then try again.";
pub const CHECKS_UNAVAILABLE_WHY: &str =
    "Orbit couldn't get its access key right now. Nothing was charged; it tries again by itself.";
pub const CLOCK_WHY: &str = "Orbit's request for its access key arrived too late or twice. \
     Nothing was charged; it tries again with a fresh request.";
pub const NO_ANSWER_WHY: &str =
    "Orbit couldn't reach the service for its access key. Nothing was charged; try again shortly.";

/// The plain sentence for a key the curator minted as provisional.
pub const PROVISIONAL_WORDS: &str = "Your access key is ready. It finishes activating by itself \
     once your Orbit wallet is set up; there's nothing to do.";
/// The plain sentence for a confirmed key.
pub const CONFIRMED_WORDS: &str = "Your access key is ready.";

pub const CODE_INVALID: &str = "code_invalid";
pub const CODE_REQUIRED: &str = "code_required";
pub const CODE_STORE_UNAVAILABLE: &str = "code_store_unavailable";
pub const RATE_LIMITED: &str = "rate_limited";

/// The curator's state for a newly minted key.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum KeyState {
    /// Minted; confirmed once the curator sees the Safe's module record.
    Provisional,
    Confirmed,
    /// The curator did not say; treated as confirmed.
    Unstated,
}

impl KeyState {
    fn from_body(body: &serde_json::Value) -> Self {
        let said = body
            .get("key_state")
            .or_else(|| body.get("state"))
            .or_else(|| body.get("receipt").and_then(|r| r.get("state")))
            .and_then(|v| v.as_str());
        match said {
            Some("provisional") => KeyState::Provisional,
            Some("confirmed") => KeyState::Confirmed,
            _ => KeyState::Unstated,
        }
    }

    pub fn kind(&self) -> &'static str {
        match self {
            KeyState::Provisional => "provisional",
            KeyState::Confirmed => "confirmed",
            KeyState::Unstated => "unstated",
        }
    }

    /// The plain sentence shown to the user and the agent.
    pub fn owner_words(&self) -> &'static str {
        match self {
            KeyState::Provisional => PROVISIONAL_WORDS,
            KeyState::Confirmed | KeyState::Unstated => CONFIRMED_WORDS,
        }
    }
}

/// The non-secret half of a mint. Safe to print, log and return.
#[derive(Debug, Clone, PartialEq, Eq, serde::Deserialize, serde::Serialize)]
pub struct Receipt {
    pub key_id: String,
    pub last4: String,
    pub expires_ns: u64,
    pub safe: Address,
}

/// What one `POST /v1/register` produced.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    Minted {
        receipt: Receipt,
        key_state: KeyState,
    },
    /// 404: the curator is not issuing keys automatically.
    FeatureNotEnabled,
    /// 403 `country_not_supported`: setup can't start from this country.
    CountryNotSupported,
    /// 403 `residence_check_needed` or `residence_check_pending` with a link
    /// Orbit relays: the owner confirms their country, then the same call is
    /// made again with the ticket.
    Residence(crate::residence::Check),
    /// Terminal for this attempt; the words say what to do.
    Refused {
        code: String,
        why: String,
        hint: String,
    },
    /// Worth trying again later.
    Wait { code: String, why: String },
    /// A malformed request or answer; not fixed by retrying.
    Bug { code: String, why: String },
}

pub fn error_code(body: &serde_json::Value) -> String {
    body.get("error")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string()
}

/// Map one `POST /v1/register` answer onto an outcome, by (status, slug).
pub fn classify(status: u16, body: &serde_json::Value) -> Outcome {
    let code = error_code(body);
    let refused = |why: &str, hint: &str| Outcome::Refused {
        code: code.clone(),
        why: why.into(),
        hint: hint.into(),
    };
    let wait = |why: &str| Outcome::Wait {
        code: code.clone(),
        why: why.into(),
    };
    match (status, code.as_str()) {
        (200..=299, _) => match body
            .get("receipt")
            .cloned()
            .map(serde_json::from_value::<Receipt>)
        {
            Some(Ok(receipt)) => Outcome::Minted {
                receipt,
                key_state: KeyState::from_body(body),
            },
            _ => Outcome::Bug {
                code: "unreadable_success".into(),
                why: "the service said the key was made, but Orbit couldn't read its answer. \
                      Nothing was charged."
                    .into(),
            },
        },
        (404, _) => Outcome::FeatureNotEnabled,
        // Legacy curator still negotiating a payment.
        (402, _) => Outcome::Refused {
            code: PAYMENT_REQUIRED.into(),
            why: UPDATE_ORBIT_WHY.into(),
            hint: UPDATE_ORBIT_HINT.into(),
        },
        (400, "bad_safe") => Outcome::Bug {
            code: code.clone(),
            why: "the service couldn't read the wallet address Orbit sent. Nothing was charged."
                .into(),
        },
        // Signature window or replay: a fresh request (new issued_at) can pass.
        (400 | 401 | 403, "stale_request" | "issued_at_out_of_window" | "replayed" | "replay") => {
            wait(CLOCK_WHY)
        }
        (403, crate::access_code::COUNTRY_NOT_SUPPORTED_CODE) => Outcome::CountryNotSupported,
        (403, crate::residence::NEEDED | crate::residence::PENDING) => {
            match crate::residence::read(status, body) {
                crate::residence::Answer::Check(c) => Outcome::Residence(c),
                // A link Orbit won't relay: no key, and nothing for the owner to open.
                _ => wait(RESIDENCE_UNREADABLE_WHY),
            }
        }
        (403, CODE_INVALID) => refused(
            crate::access_code::INVALID,
            crate::access_code::ASK_OWNER_HINT,
        ),
        (403, CODE_REQUIRED) => refused(
            crate::access_code::REQUIRED_AT_MINT,
            crate::access_code::ASK_OWNER_HINT,
        ),
        (503, CODE_STORE_UNAVAILABLE) => wait(crate::access_code::STORE_UNAVAILABLE_AT_MINT),
        (429, _) => wait(crate::access_code::RATE_LIMITED_AT_MINT),
        // The signed origin isn't the curator's, or the body's `aud` isn't the signed one.
        (400, "mint_signature_invalid") | (403, "wrong_audience") => {
            refused(AUDIENCE_WHY, "Nothing was charged.")
        }
        // `not_safe_operator`: the signer is neither an owner of the Safe nor the operator of a
        // module enabled on it.
        (403, "not_operator" | "not_owner" | "not_safe_operator") => {
            refused(NOT_OPERATOR_WHY, NOT_OPERATOR_HINT)
        }
        (400 | 401 | 403, _) => refused(REFUSED_WHY, REFUSED_HINT),
        (500..=599, _) => wait(CHECKS_UNAVAILABLE_WHY),
        (other, _) => {
            tracing::info!(status = other, "unrecognised access-key answer");
            wait(
                "Orbit got an answer it doesn't recognise while getting its access key. \
                  Nothing was charged; try again shortly.",
            )
        }
    }
}

// ── the signed request ─────────────────────────────────────────────────────

/// The exact bytes the operator signs (EIP-191 adds its own prefix):
/// [`MINT_DOMAIN`] followed by the RFC 8785 canonical JSON of
/// `{aud, chain_id, issued_at, safe}`. `aud` is the origin the request is sent to
/// ([`audience`]); `safe` is the string sent in the body.
pub fn mint_message(aud: &str, safe: &str, chain_id: u64, issued_at: i64) -> Vec<u8> {
    let payload = serde_json::json!({
        "aud": aud,
        "safe": safe,
        "chain_id": chain_id,
        "issued_at": issued_at,
    });
    let mut out = MINT_DOMAIN.as_bytes().to_vec();
    out.extend(serde_jcs::to_vec(&payload).expect("four plain fields serialize"));
    out
}

/// The canonical origin of an endpoint, as Curator Server normalises it:
/// `scheme://host[:port]`, lowercase, no path, port only when not the scheme's
/// default. `None` for anything that isn't an absolute http(s) URL with a host.
pub fn audience(endpoint: &str) -> Option<String> {
    let url = reqwest::Url::parse(endpoint.trim()).ok()?;
    let scheme = url.scheme().to_ascii_lowercase();
    if scheme != "https" && scheme != "http" {
        return None;
    }
    let host = url.host_str()?.to_ascii_lowercase();
    Some(match url.port() {
        Some(port) => format!("{scheme}://{host}:{port}"),
        None => format!("{scheme}://{host}"),
    })
}

/// The access code belongs to this curator alone; it is never sent with a mint for another curator.
pub const ACCESS_CODE_CURATOR: &str = crate::packages::catalog::FEED_CURATOR;

/// A new `issued_at` for every attempt, never the same value twice in this process
/// (the curator refuses a repeated message as a replay).
pub fn fresh_issued_at(now_unix: i64) -> i64 {
    use std::sync::atomic::{AtomicI64, Ordering};
    static LAST: AtomicI64 = AtomicI64::new(0);
    let mut prev = LAST.load(Ordering::SeqCst);
    loop {
        let next = now_unix.max(prev + 1);
        match LAST.compare_exchange(prev, next, Ordering::SeqCst, Ordering::SeqCst) {
            Ok(_) => return next,
            Err(seen) => prev = seen,
        }
    }
}

/// One mint attempt's inputs (no signer, no store).
#[derive(Debug, Clone)]
pub struct MintRequest<'a> {
    pub endpoint: &'a str,
    /// The curator id the key is filed under (`[packages.trusted_curators]`).
    pub curator: &'a str,
    pub safe: Address,
    pub chain_id: u64,
    /// Unix seconds; from [`fresh_issued_at`] in production.
    pub issued_at: i64,
    /// The stored access code; sent as `code` only when `curator` is
    /// [`ACCESS_CODE_CURATOR`].
    pub code: Option<String>,
    /// The kept residence ticket; sent as `residence_ticket` only when
    /// `curator` is [`ACCESS_CODE_CURATOR`].
    pub residence_ticket: Option<String>,
}

/// The register URL for a curator base URL.
pub fn register_url(endpoint: &str) -> String {
    format!("{}/v1/register", endpoint.trim_end_matches('/'))
}

/// The signed body: `{safe, chain_id, code?, mint: "free", issued_at, aud,
/// operator, sig}`. The signature is checked to recover to the operator
/// before it is returned.
pub async fn signed_body(
    req: &MintRequest<'_>,
    signer: &(dyn alloy::signers::Signer + Send + Sync),
) -> Result<serde_json::Value> {
    let safe = req.safe.to_checksum(None);
    let aud = audience(req.endpoint).ok_or_else(|| {
        Error::Config("the access-key service address isn't a web address; nothing was sent".into())
    })?;
    let message = mint_message(&aud, &safe, req.chain_id, req.issued_at);
    let signature = signer
        .sign_message(&message)
        .await
        .map_err(|e| Error::Config(format!("Orbit couldn't sign its access-key request: {e}")))?;
    let recovered = signature.recover_address_from_msg(&message).map_err(|e| {
        Error::Config(format!(
            "the access-key request signature is unreadable: {e}"
        ))
    })?;
    if recovered != signer.address() {
        return Err(Error::Config(
            "the access-key request signature doesn't belong to this Orbit's agent; nothing was sent"
                .into(),
        ));
    }
    let mut body = serde_json::json!({
        "safe": safe,
        "chain_id": req.chain_id,
        "mint": "free",
        "issued_at": req.issued_at,
        "aud": aud,
        "operator": signer.address().to_checksum(None),
        "sig": format!("0x{}", alloy::hex::encode(signature.as_bytes())),
    });
    if let Some(code) = req
        .code
        .as_deref()
        .map(str::trim)
        .filter(|c| !c.is_empty() && req.curator == ACCESS_CODE_CURATOR)
    {
        body["code"] = serde_json::json!(code);
    }
    if let Some(ticket) = req
        .residence_ticket
        .as_deref()
        .filter(|t| crate::residence::is_ticket(t) && req.curator == ACCESS_CODE_CURATOR)
    {
        body[crate::residence::TICKET_FIELD] = serde_json::json!(ticket);
    }
    Ok(body)
}

/// Said when a test build (acceptance-fixtures) would mint a key at a curator that isn't on this
/// computer.
pub const FIXTURES_MINT_REFUSED: &str = "test build (acceptance-fixtures): a key is minted only at \
     a loopback curator (ORBIT_TEST_CURATOR_URL), so nothing was signed or sent";

/// Whether this build refuses to mint at `endpoint`: only a test build, only a non-loopback one.
pub fn fixtures_refuses_mint(endpoint: &str) -> bool {
    cfg!(feature = "acceptance-fixtures") && !crate::onboard::rpc_choice::is_loopback_rpc(endpoint)
}

/// Mint a key: one signed POST, no payment header, the key straight to the
/// store. No retry inside; a retry is a new call with a fresh `issued_at`.
pub async fn mint(
    http: &reqwest::Client,
    req: &MintRequest<'_>,
    signer: &(dyn alloy::signers::Signer + Send + Sync),
    store: &crate::credentials::CredentialStore,
) -> Result<Outcome> {
    let url = register_url(req.endpoint);
    // A test build (acceptance-fixtures) mints only at a loopback curator: refused before
    // anything is signed, whatever endpoint the caller resolved.
    if fixtures_refuses_mint(req.endpoint) {
        return Err(Error::Config(FIXTURES_MINT_REFUSED.into()));
    }
    let body = signed_body(req, signer).await?;
    let resp = match http
        .post(&url)
        .header(crate::residence::HEADER, crate::residence::HEADER_VALUE)
        .json(&body)
        .send()
        .await
    {
        Ok(r) => r,
        Err(e) => {
            tracing::warn!(error = %crate::redact::url(&e.to_string()), "access-key request failed");
            return Ok(Outcome::Wait {
                code: "unreachable".into(),
                why: NO_ANSWER_WHY.into(),
            });
        }
    };
    let status = resp.status().as_u16();
    let answer = resp.json::<serde_json::Value>().await.unwrap_or_default();
    let outcome = classify(status, &answer);
    if let Outcome::Minted { receipt, .. } = &outcome {
        if receipt.safe != req.safe {
            return Ok(Outcome::Bug {
                code: "receipt_for_another_safe".into(),
                why: "the service answered for a different wallet, so Orbit kept nothing.".into(),
            });
        }
        let Some(key) = answer
            .get("secret")
            .and_then(|s| s.get("api_key"))
            .and_then(|k| k.as_str())
        else {
            return Ok(Outcome::Bug {
                code: "minted_without_key".into(),
                why: "the service said the key was made but sent none. Nothing was charged; \
                      try again."
                    .into(),
            });
        };
        store.store(req.curator, key, &url, req.issued_at, Some(req.safe))?;
    }
    Ok(outcome)
}

#[cfg(test)]
#[path = "curator_mint_tests.rs"]
mod tests;

#[cfg(test)]
mod fixtures_mint_tests {
    /// G1: a test build (acceptance-fixtures) mints only at a loopback curator, refused before
    /// signing; a normal build mints wherever it resolved (unchanged).
    #[test]
    fn a_test_build_mints_only_at_a_loopback_curator() {
        let on = cfg!(feature = "acceptance-fixtures");
        assert_eq!(
            super::fixtures_refuses_mint("https://feed.dialectic.com"),
            on
        );
        assert_eq!(
            super::fixtures_refuses_mint("http://127.0.0.1.evil.example"),
            on
        );
        assert!(!super::fixtures_refuses_mint("http://127.0.0.1:18481"));
    }

    /// The refusal comes before the signature and the request: the plain reason, nothing sent.
    #[cfg(feature = "acceptance-fixtures")]
    #[tokio::test]
    async fn a_test_build_mint_at_the_real_feed_signs_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let store = crate::credentials::CredentialStore::new(dir.path().to_path_buf());
        let req = super::MintRequest {
            endpoint: "https://feed.dialectic.com",
            curator: "dialectic",
            safe: alloy::primitives::Address::repeat_byte(1),
            chain_id: 8453,
            issued_at: 0,
            code: None,
            residence_ticket: None,
        };
        let e = super::mint(
            &reqwest::Client::new(),
            &req,
            &alloy::signers::local::PrivateKeySigner::random(),
            &store,
        )
        .await
        .err()
        .unwrap();
        assert!(e.to_string().contains(super::FIXTURES_MINT_REFUSED), "{e}");
    }
}
