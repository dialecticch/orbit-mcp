//! The early-access code, shown to users as "access code".
//!
//! One switch (`[packages] private_beta`, on in this release) decides whether
//! first setup asks for an access code before anything else. The code is
//! checked with `POST {curator}/v1/codes/check` (public, no key, never uses
//! the code up), kept once per install in the state dir, and sent in `code`
//! on both `/v1/register` calls, where the curator claims it at key mint.
//!
//! The code is not a secret, but it is never shown in full: every surface
//! that names it uses [`mask`].
//!
//! Two things keep a working owner from ever being locked out by an upgrade:
//! an install that already holds a curator key is not gated, and with the
//! switch off nothing asks. The curator can still answer `code_required` at
//! mint; that marks the code as asked for ([`Stored::asked_by_curator`]) so
//! the agent asks once even with the switch off.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

/// The question the agent asks, exactly.
pub const QUESTION: &str = "Do you have an Orbit access code?";
/// The refusal code every gated setup step answers with.
pub const NEEDED_CODE: &str = "access_code_needed";
/// The stage id in `get_onboarding_status`.
pub const STAGE: &str = "access_code";

// ── owner wording (no HTTP errors, no codes, no "curator") ─────────────────────────
pub const INVALID: &str = "That code isn't valid. Nothing was charged.";
/// The same answer during setup, where a person without a code gets the way to one.
pub const INVALID_AT_SETUP: &str = "That code isn't valid. Check it and send it again. If you \
     don't have a code, you can join the list at https://orbit.dialectic.com/beta.";
pub const NEEDS_ACCESS: &str = "That code doesn't give access yet. If you have another Orbit \
     access code, send it; if not, you can join the list at https://orbit.dialectic.com/beta.";
pub const TRY_LATER: &str = "Orbit couldn't check the code right now. Try again in a few minutes.";
pub const SLOW_DOWN: &str = "Too many tries. Wait a few minutes, then try again.";
pub const ACCEPTED: &str = "Thanks, that access code works. Setup can start.";
pub const REQUIRED_AT_MINT: &str =
    "An access code is needed to set up Orbit right now. Nothing was charged.";
pub const STORE_UNAVAILABLE_AT_MINT: &str =
    "Orbit couldn't check the access code right now. Nothing was charged. Try again later.";
pub const RATE_LIMITED_AT_MINT: &str =
    "Too many tries. Nothing was charged. Wait a few minutes, then try again.";
pub const ASK_OWNER_HINT: &str = "Ask the owner for an access code.";
/// The code check or the key mint answered 403 `country_not_supported`.
pub const COUNTRY_NOT_SUPPORTED: &str = "Orbit isn't available in the country you're connecting \
     from, so setup can't start. Nothing was created or charged. If you live elsewhere and are \
     travelling, set Orbit up once you're home.";
/// The same refusal once the wallet exists (the access-key request, or a
/// code checked on an install that already has its wallet).
pub const COUNTRY_NOT_SUPPORTED_AFTER_WALLET: &str = "Orbit isn't available in the country \
     you're connecting from, so setup can't continue. Your wallet is yours and keeps working \
     without Orbit. Orbit charged you nothing; network fees already paid can't be returned. If \
     you live elsewhere and are travelling, continue once you're home.";
/// The curator's slug for that answer; also the state and code the agent sees.
pub const COUNTRY_NOT_SUPPORTED_CODE: &str = "country_not_supported";
/// The agent's `next` for that answer.
pub const COUNTRY_NOT_SUPPORTED_NEXT: &str = "Relay this sentence to the owner exactly as written \
     and stop: setup can't start from here. Do not ask for another access code, do not retry, \
     and do not suggest a VPN or another country.";
/// The agent's `next` for that answer once the wallet exists.
pub const COUNTRY_NOT_SUPPORTED_AFTER_WALLET_NEXT: &str = "Relay this sentence to the owner \
     exactly as written and stop: setup can't continue from here. Do not ask for another access \
     code, do not retry, and do not suggest a VPN or another country.";

/// The country refusal's sentence and the agent's `next`, by whether the
/// wallet exists. Decided from Orbit's own state by the caller (a configured
/// Safe), never from the words of an answer.
pub fn country_refusal(wallet_exists: bool) -> (&'static str, &'static str) {
    if wallet_exists {
        (
            COUNTRY_NOT_SUPPORTED_AFTER_WALLET,
            COUNTRY_NOT_SUPPORTED_AFTER_WALLET_NEXT,
        )
    } else {
        (COUNTRY_NOT_SUPPORTED, COUNTRY_NOT_SUPPORTED_NEXT)
    }
}

/// [`country_refusal`] for this install: the wallet exists when a Safe is
/// configured ([`has_configured_safe`]).
pub fn country_refusal_for(settings: &crate::settings::Settings) -> (&'static str, &'static str) {
    country_refusal(has_configured_safe(settings))
}

/// The agent's `next` while a country refusal is remembered (the status and
/// every gated step): the same stop, and the one way on, which the owner opens.
pub const COUNTRY_REMEMBERED_NEXT: &str = "Relay this sentence to the owner exactly as written \
     and stop: setup can't start from here. Do not ask for another access code, do not retry, \
     and do not suggest a VPN or another country. Only if the owner later says, unprompted, that \
     they are back home and gives their access code, pass it to record_access_code: it checks again.";
/// A keyed data read answered 403 `access_code_required`.
pub const DATA_REQUIRED: &str = "This key needs an access code. Ask the Orbit team for one.";
/// Every gated setup step's refusal.
pub const NEEDED_REFUSAL: &str = "An access code is needed before setup can start. If you don't have one, you can join the \
     list at https://orbit.dialectic.com/beta. Nothing was changed.";
/// The stage's `next` for the agent.
pub const STAGE_NEXT: &str = "Setup starts with the access code. If the owner's message already \
     contains an access code, pass it to record_access_code as they typed it and do not ask. \
     Otherwise ask exactly \"Do you have an Orbit access code?\", in a reply with \
     nothing else, and pass their answer to record_access_code. Nothing else in setup runs \
     until an access code is recorded.";

/// The curator's slug for a keyed read that needs an access code.
pub const DATA_REQUIRED_SLUG: &str = "access_code_required";

/// What one code check said, in the owner's terms.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum CheckOutcome {
    /// `{"valid":true,"access":true}`: kept; setup continues.
    Accepted,
    /// `{"valid":true,"access":false}`: a referral-only code.
    NeedsAccessCode,
    /// 403 `code_invalid`.
    Invalid,
    /// 503 `code_store_unavailable`, an unreachable server, or anything
    /// unrecognised.
    TryLater,
    /// 429 `rate_limited`.
    SlowDown,
    /// 403 `country_not_supported`: not a judgement on the code.
    CountryNotSupported,
    /// 403 `residence_check_needed`: the owner confirms their country with
    /// the link ([`kept_residence_check`]); not a judgement on the code.
    ResidenceNeeded,
    /// 403 `residence_check_pending`: the owner hasn't finished yet.
    ResidencePending,
}

impl CheckOutcome {
    /// The owner page's `state`.
    pub fn state(self) -> &'static str {
        match self {
            Self::Accepted => "accepted",
            Self::NeedsAccessCode => "needs_access_code",
            Self::Invalid => "invalid",
            Self::TryLater => "try_later",
            Self::SlowDown => "slow_down",
            Self::CountryNotSupported => COUNTRY_NOT_SUPPORTED_CODE,
            Self::ResidenceNeeded => crate::residence::NEEDED,
            Self::ResidencePending => crate::residence::PENDING,
        }
    }

    /// The plain sentence for the owner.
    pub fn message(self) -> &'static str {
        match self {
            Self::Accepted => ACCEPTED,
            Self::NeedsAccessCode => NEEDS_ACCESS,
            Self::Invalid => INVALID_AT_SETUP,
            Self::TryLater => TRY_LATER,
            Self::SlowDown => SLOW_DOWN,
            Self::CountryNotSupported => COUNTRY_NOT_SUPPORTED,
            // The residence sentence carries its link ([`crate::residence::owner_words`]);
            // without one, the code check simply didn't finish.
            Self::ResidenceNeeded | Self::ResidencePending => TRY_LATER,
        }
    }

    /// A residence answer: the owner confirms their country first.
    pub fn is_residence(self) -> bool {
        matches!(self, Self::ResidenceNeeded | Self::ResidencePending)
    }
}

/// Map one `/v1/codes/check` answer. Pure.
pub fn classify_check(status: u16, body: &serde_json::Value) -> CheckOutcome {
    let slug = body.get("error").and_then(|v| v.as_str()).unwrap_or("");
    match (status, slug) {
        (200..=299, _) => {
            let valid = body.get("valid").and_then(|v| v.as_bool()) == Some(true);
            let access = body.get("access").and_then(|v| v.as_bool()) == Some(true);
            match (valid, access) {
                (true, true) => CheckOutcome::Accepted,
                (true, false) => CheckOutcome::NeedsAccessCode,
                // A 200 that says not valid is still a no.
                (false, _) if body.get("valid").is_some() => CheckOutcome::Invalid,
                _ => CheckOutcome::TryLater,
            }
        }
        (403, COUNTRY_NOT_SUPPORTED_CODE) => CheckOutcome::CountryNotSupported,
        // Only the curator's own "this code is invalid" is a no to the code.
        (403, crate::curator_mint::CODE_INVALID) => CheckOutcome::Invalid,
        (403, crate::residence::NEEDED | crate::residence::PENDING) => {
            match crate::residence::read(status, body) {
                crate::residence::Answer::Check(c) if c.code == crate::residence::PENDING => {
                    CheckOutcome::ResidencePending
                }
                crate::residence::Answer::Check(_) => CheckOutcome::ResidenceNeeded,
                // A link Orbit won't relay: nothing is said about the code.
                _ => CheckOutcome::TryLater,
            }
        }
        (429, _) => CheckOutcome::SlowDown,
        // Any other answer, a 403 included, says nothing about the code: it is kept.
        _ => CheckOutcome::TryLater,
    }
}

/// The code as sent: the owner's own typing, whitespace trimmed. Case,
/// hyphens and the `ORB-` prefix are the server's to normalise.
pub fn as_sent(raw: &str) -> &str {
    raw.trim()
}

/// The code for display: `ORB-…9QXM`. Never the whole code: at most the last
/// four letters or digits, and none when the code is that short.
pub fn mask(code: &str) -> String {
    let alnum: Vec<char> = code
        .chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .map(|c| c.to_ascii_uppercase())
        .collect();
    if alnum.len() <= 4 {
        return "ORB-…".into();
    }
    let tail: String = alnum[alnum.len() - 4..].iter().collect();
    format!("ORB-…{tail}")
}

/// The check URL for a curator base.
pub fn check_url(endpoint: &str) -> String {
    format!("{}/v1/codes/check", endpoint.trim_end_matches('/'))
}

/// Where the check goes: the Dialectic feed, or a loopback test curator
/// named by `ORBIT_TEST_CURATOR_URL` (no payment is involved, so no RPC
/// condition applies; a non-loopback override is ignored).
pub fn check_endpoint() -> String {
    #[cfg(test)]
    if let Ok(url) = TEST_CHECK_ENDPOINT.try_with(String::clone) {
        return url;
    }
    match std::env::var("ORBIT_TEST_CURATOR_URL") {
        Ok(url) if crate::onboard::rpc_choice::is_loopback_rpc(&url) => {
            url.trim_end_matches('/').to_string()
        }
        // A unit test or a test build (acceptance-fixtures) never reaches the live curator unless
        // it opts in; without a loopback test endpoint it gets an address that refuses every
        // connection (the discard port on loopback).
        #[cfg(any(test, feature = "acceptance-fixtures"))]
        _ => TEST_NO_CURATOR.into(),
        #[cfg(not(any(test, feature = "acceptance-fixtures")))]
        _ => crate::packages::catalog::DIALECTIC_FEED_ENDPOINT.into(),
    }
}

/// Tests and test builds: where the code check goes when no loopback endpoint is named.
#[cfg(any(test, feature = "acceptance-fixtures"))]
pub const TEST_NO_CURATOR: &str = "http://127.0.0.1:9";

#[cfg(test)]
tokio::task_local! {
    /// Tests only: the code check endpoint for one test's task, so a test
    /// never reaches the real curator and parallel tests don't share it.
    pub static TEST_CHECK_ENDPOINT: String;
}

/// One `POST /v1/codes/check`. A server that cannot be reached is a
/// [`CheckOutcome::TryLater`], never a refusal.
pub async fn check(http: &reqwest::Client, endpoint: &str, code: &str) -> CheckOutcome {
    check_with(http, endpoint, code, &CheckExtras::default())
        .await
        .outcome
}

/// What a code check sends besides the code.
#[derive(Debug, Clone, Default)]
pub struct CheckExtras {
    /// The kept residence ticket, sent as `residence_ticket`.
    pub residence_ticket: Option<String>,
    /// The Safe, when Orbit knows it: a Safe with a residence record passes
    /// without a link.
    pub safe: Option<alloy::primitives::Address>,
}

/// One code check's answer.
#[derive(Debug, Clone)]
pub struct Checked {
    pub outcome: CheckOutcome,
    /// The perk tier an accepted answer reported.
    pub perk: Option<String>,
    /// The residence answer, on [`CheckOutcome::ResidenceNeeded`] and
    /// [`CheckOutcome::ResidencePending`].
    pub residence: Option<crate::residence::Check>,
}

/// The check's body: the code, and the extras that are known.
pub fn check_body(code: &str, extras: &CheckExtras) -> serde_json::Value {
    let mut body = serde_json::json!({ "code": as_sent(code) });
    if let Some(ticket) = extras.residence_ticket.as_deref() {
        body[crate::residence::TICKET_FIELD] = serde_json::json!(ticket);
    }
    if let Some(safe) = extras.safe.filter(|s| !s.is_zero()) {
        body["safe"] = serde_json::json!(safe.to_checksum(None));
    }
    body
}

/// [`check`], with the perk tier and the residence answer, sending `extras`.
pub async fn check_with(
    http: &reqwest::Client,
    endpoint: &str,
    code: &str,
    extras: &CheckExtras,
) -> Checked {
    let resp = http
        .post(check_url(endpoint))
        .header(crate::residence::HEADER, crate::residence::HEADER_VALUE)
        .json(&check_body(code, extras))
        .send()
        .await;
    match resp {
        Ok(resp) => {
            let status = resp.status().as_u16();
            let body = resp.json::<serde_json::Value>().await.unwrap_or_default();
            let outcome = classify_check(status, &body);
            let perk = (outcome == CheckOutcome::Accepted)
                .then(|| perk_tier_of(&body))
                .flatten();
            let residence = match crate::residence::read(status, &body) {
                crate::residence::Answer::Check(c) => Some(c),
                _ => None,
            };
            Checked {
                outcome,
                perk,
                residence,
            }
        }
        Err(_) => Checked {
            outcome: CheckOutcome::TryLater,
            perk: None,
            residence: None,
        },
    }
}

/// Check a code and keep the answer: accepted is recorded; invalid clears the
/// stored code only when it IS the stored code (a mistyped code
/// never wipes a good one). A residence answer keeps its ticket and link
/// ([`kept_residence_check`]) and leaves the code as it was; the kept ticket
/// is sent with the check. Every other answer leaves the store as it was.
pub async fn check_and_record(
    http: &reqwest::Client,
    endpoint: &str,
    state_dir: &Path,
    raw: &str,
    safe: Option<alloy::primitives::Address>,
) -> std::io::Result<CheckOutcome> {
    let code = as_sent(raw);
    if code.is_empty() {
        return Ok(CheckOutcome::Invalid);
    }
    let extras = CheckExtras {
        residence_ticket: residence_ticket(state_dir),
        safe,
    };
    let Checked {
        outcome,
        perk,
        residence,
    } = check_with(http, endpoint, code, &extras).await;
    // Compared and cleared under the one lock; the lock can wait, so it waits
    // on a blocking thread, never an async worker.
    let (dir, code) = (state_dir.to_path_buf(), code.to_string());
    match outcome {
        CheckOutcome::Accepted => {
            off_the_runtime(move || record_with_perk(&dir, &code, perk)).await?
        }
        CheckOutcome::Invalid => {
            off_the_runtime(move || {
                clear_if(&dir, &code)?;
                forget_country_refusal(&dir)
            })
            .await?
        }
        // The country is no longer what stands in the way.
        CheckOutcome::NeedsAccessCode => {
            off_the_runtime(move || forget_country_refusal(&dir)).await?
        }
        CheckOutcome::CountryNotSupported => {
            off_the_runtime(move || remember_country_refusal(&dir, &code)).await?
        }
        CheckOutcome::ResidenceNeeded | CheckOutcome::ResidencePending => {
            if let Some(check) = residence {
                off_the_runtime(move || keep_residence(&dir, &check)).await?
            }
        }
        CheckOutcome::TryLater | CheckOutcome::SlowDown => {}
    }
    Ok(outcome)
}

/// Remember that the check of `code` was refused for the country. Only while
/// no code is stored: a working code is never shadowed by a later refusal.
pub fn remember_country_refusal(state_dir: &Path, code: &str) -> std::io::Result<()> {
    locked(state_dir, || {
        let current = load(state_dir);
        let code = as_sent(code).to_string();
        if current.code.is_some() || current.country_refused_code.as_deref() == Some(&code) {
            return Ok(());
        }
        write(
            state_dir,
            &Stored {
                recorded_unix: now_unix(),
                country_refused_code: Some(code),
                ..current
            },
        )
    })
}

/// Forget a remembered country refusal (a later check answered otherwise).
pub fn forget_country_refusal(state_dir: &Path) -> std::io::Result<()> {
    locked(state_dir, || {
        let current = load(state_dir);
        if current.country_refused_code.is_none() {
            return Ok(());
        }
        write(
            state_dir,
            &Stored {
                recorded_unix: now_unix(),
                country_refused_code: None,
                ..current
            },
        )
    })
}

/// The code whose check was last refused for the country, while setup still
/// waits for a code. `None` once any code is accepted.
pub fn country_refused_code(settings: &crate::settings::Settings) -> Option<String> {
    if !needed(settings) {
        return None;
    }
    load(&settings.state_dir())
        .country_refused_code
        .filter(|c| !c.trim().is_empty())
}

/// Whether the last code check on this install was refused for the country
/// and nothing has lifted that since.
pub fn country_refused(settings: &crate::settings::Settings) -> bool {
    country_refused_code(settings).is_some()
}

// ── the stored code ─────────────────────────────────────────────────────────

/// The file, under THIS Orbit's state dir.
pub fn path(state_dir: &Path) -> PathBuf {
    state_dir.join("access-code.json")
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Stored {
    /// The accepted code, as the owner typed it (trimmed).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub code: Option<String>,
    /// The server asked for a code at mint (or refused the stored one), so
    /// the agent asks even with `private_beta` off.
    #[serde(default)]
    pub asked_by_curator: bool,
    #[serde(default)]
    pub recorded_unix: i64,
    /// The tier of this code's active perk, from the curator's
    /// code check's `perk_tier` field. `None` when the check answered null
    /// (no perk, ended, or revoked) or didn't send it: unknown, so no paid
    /// package waits on this code and the normal plan route applies.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub perk_tier: Option<String>,
    /// The code whose check answered 403 `country_not_supported` while no
    /// code was stored: the refusal is remembered (status and the owner page
    /// keep showing it) until a later check of a code answers otherwise.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub country_refused_code: Option<String>,
    /// The residence ticket the curator gave on its last residence answer,
    /// sent again as `residence_ticket` until it is used or expires.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub residence: Option<KeptTicket>,
}

/// A residence ticket kept between calls.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct KeptTicket {
    pub ticket: String,
    /// The link that came with it, relayed again while it lasts.
    pub link: String,
    /// `residence_check_needed` or `residence_check_pending`.
    pub code: String,
    /// Unix seconds after which it is dropped.
    pub expires_unix: i64,
}

/// What is on disk. Missing or unreadable reads as nothing stored.
pub fn load(state_dir: &Path) -> Stored {
    std::fs::read(path(state_dir))
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or_default()
}

/// The stored code, for the mint path.
pub fn stored_code(state_dir: &Path) -> Option<String> {
    load(state_dir).code.filter(|c| !c.trim().is_empty())
}

/// Every read-modify-write of the file in this process, one at a
/// time (the owner route and the agent's tool can run together).
static WRITE_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// Whether a file name in the state dir is the access-code file or one of its
/// temp files: never bundled.
pub fn is_access_code_file(name: &str) -> bool {
    name.starts_with("access-code") || name.starts_with(".access-code")
}

/// One atomic write: a private (0600) temp file with a unique name, synced,
/// then renamed over the file. A failed write removes its temp file.
fn write(state_dir: &Path, stored: &Stored) -> std::io::Result<()> {
    use std::io::Write as _;
    static SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    std::fs::create_dir_all(state_dir)?;
    let target = path(state_dir);
    let tmp = state_dir.join(format!(
        ".access-code.{}.{}.{}.tmp",
        std::process::id(),
        chrono::Utc::now().timestamp_nanos_opt().unwrap_or_default(),
        SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
    ));
    let result = (|| {
        let mut opts = std::fs::OpenOptions::new();
        opts.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt as _;
            opts.mode(0o600);
        }
        let mut f = opts.open(&tmp)?;
        f.write_all(&serde_json::to_vec_pretty(stored)?)?;
        f.sync_all()?;
        std::fs::rename(&tmp, &target)
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    result
}

fn now_unix() -> i64 {
    chrono::Utc::now().timestamp()
}

/// Keep an accepted code (atomic replace).
/// Every read-modify-write of the file holds this lock: the
/// in-process mutex, then an advisory `flock` on `<state>/access-code.lock`
/// (the repo's [`crate::file_lock::ExclusiveFileLock`]), so a CLI `onboard`
/// and the running server never lose each other's update. Waits up to 5 s.
fn locked<T>(state_dir: &Path, f: impl FnOnce() -> std::io::Result<T>) -> std::io::Result<T> {
    let _in_process = WRITE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    std::fs::create_dir_all(state_dir)?;
    let lock_path = state_dir.join("access-code.lock");
    let started = std::time::Instant::now();
    let _across_processes = loop {
        let mut opts = std::fs::OpenOptions::new();
        opts.create(true).truncate(false).read(true).write(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt as _;
            opts.mode(0o600);
        }
        match crate::file_lock::ExclusiveFileLock::try_lock(opts.open(&lock_path)?)? {
            Some(lock) => break lock,
            None if started.elapsed() < std::time::Duration::from_secs(5) => {
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
            None => {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::WouldBlock,
                    "the access code is being saved by another Orbit process",
                ));
            }
        }
    };
    f()
}

/// Forget the stored code only if it IS `code`, compared and
/// cleared under the lock.
pub fn clear_if(state_dir: &Path, code: &str) -> std::io::Result<()> {
    locked(state_dir, || {
        let current = load(state_dir);
        if current.code.as_deref() != Some(as_sent(code)) {
            return Ok(());
        }
        write(
            state_dir,
            &Stored {
                code: None,
                asked_by_curator: current.asked_by_curator,
                recorded_unix: now_unix(),
                perk_tier: None,
                country_refused_code: None,
                residence: current.residence.clone(),
            },
        )
    })
}

pub fn record(state_dir: &Path, code: &str) -> std::io::Result<()> {
    record_with_perk(state_dir, code, None)
}

/// Record an accepted code with the perk tier its check reported.
pub fn record_with_perk(
    state_dir: &Path,
    code: &str,
    perk_tier: Option<String>,
) -> std::io::Result<()> {
    locked(state_dir, || {
        // A kept residence ticket is the register call's to use: it stays.
        let residence = load(state_dir).residence;
        write(
            state_dir,
            &Stored {
                code: Some(as_sent(code).to_string()),
                asked_by_curator: false,
                recorded_unix: now_unix(),
                perk_tier: perk_tier.clone(),
                country_refused_code: None,
                residence,
            },
        )
    })
}

/// Before composing a paid package that waits
/// on a code's perk, check the stored code again and keep what the check
/// answers now. True only when the code is accepted and its `perk_tier`
/// still grants `min_tier`. Any other answer (null perk, revoked, invalid,
/// unreachable) is false: fail closed, the plain refusal.
pub async fn recheck_perk_covers(
    http: &reqwest::Client,
    endpoint: &str,
    state_dir: &Path,
    min_tier: Option<&str>,
    safe: Option<alloy::primitives::Address>,
) -> bool {
    let Some(code) = stored_code(state_dir) else {
        return false;
    };
    let extras = CheckExtras {
        residence_ticket: residence_ticket(state_dir),
        // The Safe this package is for: one with a residence record passes without a link.
        safe,
    };
    let Checked {
        outcome,
        perk,
        residence,
    } = check_with(http, endpoint, &code, &extras).await;
    if let Some(check) = residence {
        let dir = state_dir.to_path_buf();
        let _ = off_the_runtime(move || keep_residence(&dir, &check)).await;
    }
    match outcome {
        CheckOutcome::Accepted => {
            let (dir, c) = (state_dir.to_path_buf(), code.clone());
            if off_the_runtime(move || record_with_perk(&dir, &c, perk))
                .await
                .is_err()
            {
                return false;
            }
            perk_covers(state_dir, min_tier)
        }
        CheckOutcome::Invalid => {
            let (dir, c) = (state_dir.to_path_buf(), code);
            let _ = off_the_runtime(move || clear_if(&dir, &c)).await;
            false
        }
        _ => false,
    }
}

/// Does the stored code's perk grant at least `min_tier`? Only
/// when a code is stored and its check reported a known tier that reaches
/// it. An unknown or missing tier on either side is no.
pub fn perk_covers(state_dir: &Path, min_tier: Option<&str>) -> bool {
    let stored = load(state_dir);
    let (Some(_), Some(perk), Some(need)) = (
        stored.code.filter(|c| !c.trim().is_empty()),
        stored.perk_tier,
        min_tier,
    ) else {
        return false;
    };
    matches!(
        (crate::packages::tier_rank(&perk), crate::packages::tier_rank(need)),
        (Some(have), Some(need)) if have >= need
    )
}

/// The perk tier a code check reported in its `perk_tier`
/// field; only a tier Orbit knows. Null or missing is unknown (`None`).
pub fn perk_tier_of(body: &serde_json::Value) -> Option<String> {
    body.get("perk_tier")
        .and_then(serde_json::Value::as_str)
        .filter(|t| crate::packages::tier_rank(t).is_some())
        .map(str::to_string)
}

/// Forget the stored code. `asked_by_curator` marks that the server asked
/// for one, so the agent asks again whatever the switch says.
pub fn clear(state_dir: &Path, asked_by_curator: bool) -> std::io::Result<()> {
    locked(state_dir, || {
        let current = load(state_dir);
        if current.code.is_none() && current.asked_by_curator == asked_by_curator {
            return Ok(());
        }
        write(
            state_dir,
            &Stored {
                code: None,
                asked_by_curator: asked_by_curator || current.asked_by_curator,
                recorded_unix: now_unix(),
                perk_tier: None,
                country_refused_code: current.country_refused_code.clone(),
                residence: current.residence.clone(),
            },
        )
    })
}

// ── the residence ticket ────────────────────────────────────────────────────

/// Keep the ticket and link of a residence answer, replacing any earlier one.
pub fn keep_residence(state_dir: &Path, check: &crate::residence::Check) -> std::io::Result<()> {
    let kept = KeptTicket {
        ticket: check.ticket.clone(),
        link: check.link.clone(),
        code: check.code.to_string(),
        expires_unix: now_unix().saturating_add(i64::try_from(check.expires_in_s).unwrap_or(0)),
    };
    locked(state_dir, || {
        let current = load(state_dir);
        if current.residence.as_ref() == Some(&kept) {
            return Ok(());
        }
        write(
            state_dir,
            &Stored {
                residence: Some(kept.clone()),
                ..current
            },
        )
    })
}

/// Drop the kept ticket (used, or expired).
pub fn drop_residence(state_dir: &Path) -> std::io::Result<()> {
    locked(state_dir, || {
        let current = load(state_dir);
        if current.residence.is_none() {
            return Ok(());
        }
        write(
            state_dir,
            &Stored {
                residence: None,
                ..current
            },
        )
    })
}

/// The kept ticket while it lasts. An expired one is dropped and is `None`.
pub fn kept_residence(state_dir: &Path) -> Option<KeptTicket> {
    let kept = load(state_dir).residence?;
    if kept.expires_unix <= now_unix() || !crate::residence::is_ticket(&kept.ticket) {
        if let Err(e) = drop_residence(state_dir) {
            tracing::warn!(error = %e, "an expired residence ticket could not be dropped");
        }
        return None;
    }
    Some(kept)
}

/// The kept ticket to send, while it lasts.
pub fn residence_ticket(state_dir: &Path) -> Option<String> {
    kept_residence(state_dir).map(|k| k.ticket)
}

/// The kept residence answer as the curator gave it, for relaying again.
pub fn kept_residence_check(state_dir: &Path) -> Option<crate::residence::Check> {
    let kept = kept_residence(state_dir)?;
    let code = match kept.code.as_str() {
        crate::residence::PENDING => crate::residence::PENDING,
        _ => crate::residence::NEEDED,
    };
    crate::residence::is_feed_link(&kept.link).then(|| crate::residence::Check {
        code,
        link: kept.link,
        ticket: kept.ticket,
        expires_in_s: u64::try_from(kept.expires_unix - now_unix()).unwrap_or(0),
    })
}

/// After a `/v1/register` answer: a refused code is cleared and asked for
/// again. Returns true when it was such an answer.
/// Run a store write (which may wait for the file lock) on a
/// blocking thread, so no async worker sleeps.
async fn off_the_runtime(
    f: impl FnOnce() -> std::io::Result<()> + Send + 'static,
) -> std::io::Result<()> {
    tokio::task::spawn_blocking(f)
        .await
        .map_err(std::io::Error::other)?
}

pub async fn note_register_outcome(
    state_dir: &Path,
    outcome: &crate::curator_mint::Outcome,
) -> bool {
    if let crate::curator_mint::Outcome::Refused { code, .. } = outcome
        && (code == crate::curator_mint::CODE_INVALID || code == crate::curator_mint::CODE_REQUIRED)
    {
        let dir = state_dir.to_path_buf();
        if let Err(e) = off_the_runtime(move || clear(&dir, true)).await {
            tracing::warn!(error = %e, "the access code could not be cleared");
        }
        return true;
    }
    false
}

/// Whether this install already holds a curator key. An upgrade must never
/// lock out a working owner, so such an install is not gated.
pub fn has_working_key(settings: &crate::settings::Settings) -> bool {
    crate::credentials::CredentialStore::new(settings.credentials_dir())
        .any_credential()
        .is_some()
}

/// Whether setup must wait for an access code. Only a fresh
/// install (no curator key, no configured Safe) is ever gated, whatever a
/// later purchase said: on a working install a refused purchase refuses on
/// its own, with the plain code message, and every other step keeps working.
/// On a fresh install the switch decides, and a purchase the server refused
/// for its code asks even with the switch off.
pub fn needed(settings: &crate::settings::Settings) -> bool {
    if has_working_key(settings) || has_configured_safe(settings) {
        return false;
    }
    let stored = load(&settings.state_dir());
    if stored.code.is_some() {
        return false;
    }
    stored.asked_by_curator || settings.packages.private_beta
}

/// The same question for an install that has no config
/// yet (diagnostic mode), where no `Settings` exist. Blank means: the release
/// switch is on, `state_dir` holds no Orbit setup, no curator key and no
/// stored code. A broken config on a working install is never blank.
pub fn needed_before_config(state_dir: &Path) -> bool {
    needed_before_config_with(
        state_dir,
        crate::settings::PackagesSection::default().private_beta,
    )
}

/// [`needed_before_config`] with the switch passed in (tests).
pub fn needed_before_config_with(state_dir: &Path, private_beta: bool) -> bool {
    if !private_beta {
        return false;
    }
    let stored = load(state_dir);
    if stored.code.is_some() {
        return false;
    }
    crate::settings::no_setup_found(state_dir).is_some()
        && crate::credentials::CredentialStore::new(state_dir.join("credentials"))
            .any_credential()
            .is_none()
}

/// Whether a real Safe is already configured: that install is past first
/// setup, so the gate never stands in its way (an upgrade must not lock a
/// working owner out). A purchase the server refuses still asks.
pub fn has_configured_safe(settings: &crate::settings::Settings) -> bool {
    settings
        .machines
        .values()
        .any(|m| m.safe != alloy::primitives::Address::ZERO)
}

/// The Safe a code check names, when this install has one: the first
/// configured Safe (by name). A Safe with a residence record passes the check
/// without a link.
pub fn known_safe(settings: &crate::settings::Settings) -> Option<alloy::primitives::Address> {
    settings
        .machines
        .values()
        .map(|m| m.safe)
        .find(|s| *s != alloy::primitives::Address::ZERO)
}

/// `{needed, masked}` for the onboarding status and the owner page.
pub fn status_json(settings: &crate::settings::Settings) -> serde_json::Value {
    let mut status = serde_json::json!({
        "needed": needed(settings),
        "masked": stored_code(&settings.state_dir()).map(|c| mask(&c)),
    });
    // A remembered country refusal rides along with its sentence, so a
    // reload or a later status read shows the same answer, not the question.
    if country_refused(settings) {
        status["state"] = serde_json::json!(COUNTRY_NOT_SUPPORTED_CODE);
        status["message"] = serde_json::json!(COUNTRY_NOT_SUPPORTED);
    }
    status
}

/// Put the access-code picture on a `get_onboarding_status` body: always
/// `access_code: {needed, masked}`; while a code is needed, a first stage
/// `access_code` and the status's `next` is the question.
pub fn apply_status(settings: &crate::settings::Settings, body: &mut serde_json::Value) {
    body["access_code"] = status_json(settings);
    // The Terms ride on the same first question.
    body["terms"] = crate::terms::status_json(settings);
    let terms = crate::terms::needed(settings);
    if !needed(settings) && !terms {
        // A working install that hasn't accepted
        // the current Terms gets a quiet hint on every status read until
        // they're accepted; `next` is untouched and nothing is blocked.
        if crate::terms::pending_hint(settings) {
            body["terms_pending"] = crate::terms::pending_hint_json();
        }
        return;
    }
    if !needed(settings) {
        apply_terms_stage(settings, body);
        return;
    }
    if country_refused(settings) {
        apply_country_refused_stage(body);
        return;
    }
    let question = first_question(settings);
    let stage = serde_json::json!({
        // Every stage carries an `id`; this one is the stage name.
        "id": STAGE,
        "stage": STAGE,
        "label": "Access code",
        "state": "needed",
        "actor": "owner",
        "what": question,
        "question": question,
        "next_action": "record_access_code",
    });
    match body.get_mut("stages").and_then(|s| s.as_array_mut()) {
        Some(stages) => stages.insert(0, stage),
        None => body["stages"] = serde_json::json!([stage]),
    }
    body["current"] = serde_json::json!(STAGE);
    body["current_stage_id"] = serde_json::json!(STAGE);
    body["next"] = serde_json::json!(if terms {
        STAGE_NEXT_WITH_TERMS
    } else {
        STAGE_NEXT
    });
    body["summary"] = serde_json::json!(question);
    // An agent that follows `ask_first` must ask for the code first.
    // The surface question it replaces comes next, so it rides along.
    let then = body.get("ask_first").filter(|v| !v.is_null()).cloned();
    let mut ask = serde_json::json!({
        "id": STAGE,
        "question": question,
        "record_with": "record_access_code",
        "do_not_ask_for": "anything else in the same reply; the access code comes first",
    });
    if terms {
        ask["terms"] = serde_json::json!({
            "terms_version": crate::terms::VERSION,
            "text_hash": crate::terms::text_hash(),
            "accepted_by": "the owner sending their access code after you showed them this question",
            "pass_hash_as": "shown_terms_hash",
            "pass_reply_as": "terms_reply",
            "never": "accept for the owner, or pass the hash for a question you did not show first",
        });
    }
    if let Some(then) = then {
        ask["then"] = then;
    }
    body["ask_first"] = ask;
}

/// The last code check was refused for the country: the stage carries that
/// sentence and the same relay-and-stop `next` as `record_access_code`, and
/// nothing asks for a code or the Terms.
fn apply_country_refused_stage(body: &mut serde_json::Value) {
    let stage = serde_json::json!({
        "id": STAGE,
        "stage": STAGE,
        "label": "Access code",
        "state": COUNTRY_NOT_SUPPORTED_CODE,
        "actor": "owner",
        "what": COUNTRY_NOT_SUPPORTED,
        "next_action": serde_json::Value::Null,
    });
    match body.get_mut("stages").and_then(|s| s.as_array_mut()) {
        Some(stages) => stages.insert(0, stage),
        None => body["stages"] = serde_json::json!([stage]),
    }
    body["current"] = serde_json::json!(STAGE);
    body["current_stage_id"] = serde_json::json!(STAGE);
    body["next"] = serde_json::json!(COUNTRY_REMEMBERED_NEXT);
    body["summary"] = serde_json::json!(COUNTRY_NOT_SUPPORTED);
    body["ask_first"] = serde_json::Value::Null;
}

/// A blank install whose code is already recorded but whose Terms aren't
/// accepted: the Terms alone.
fn apply_terms_stage(settings: &crate::settings::Settings, body: &mut serde_json::Value) {
    let question = first_question(settings);
    let stage = serde_json::json!({
        "id": TERMS_STAGE,
        "stage": TERMS_STAGE,
        "label": "Terms",
        "state": "needed",
        "actor": "owner",
        "what": question,
        "question": question,
        "next_action": "record_terms_reply",
    });
    match body.get_mut("stages").and_then(|s| s.as_array_mut()) {
        Some(stages) => stages.insert(0, stage),
        None => body["stages"] = serde_json::json!([stage]),
    }
    body["current"] = serde_json::json!(TERMS_STAGE);
    body["current_stage_id"] = serde_json::json!(TERMS_STAGE);
    body["next"] = serde_json::json!(TERMS_STAGE_NEXT);
    body["summary"] = serde_json::json!(question);
    let then = body.get("ask_first").filter(|v| !v.is_null()).cloned();
    let mut ask = serde_json::json!({
        "id": TERMS_STAGE,
        "question": question,
        "record_with": "record_terms_reply",
        "terms": {
            "terms_version": crate::terms::VERSION,
            "text_hash": crate::terms::text_hash(),
            "pass_reply_as": "user_reply",
            "never": "accept for the owner; only their own reply counts",
        },
    });
    if let Some(then) = then {
        ask["then"] = then;
    }
    body["ask_first"] = ask;
}

/// The Terms stage id in `get_onboarding_status`.
pub const TERMS_STAGE: &str = "terms";

/// The refusal every gated first-setup step returns while a code is needed.
pub fn refusal() -> rmcp::ErrorData {
    rmcp::ErrorData::invalid_params(
        NEEDED_REFUSAL,
        Some(serde_json::json!({
            "code": NEEDED_CODE,
            "question": QUESTION,
            "next": STAGE_NEXT,
            "next_action": {"tool": "record_access_code", "args": {"access_code": "<as the owner typed it>"}},
        })),
    )
}

/// Refuse a first-setup step until an access code is recorded and
/// the Terms are accepted. Both are asked in the same first message.
pub fn gate(settings: &crate::settings::Settings) -> Result<(), rmcp::ErrorData> {
    if needed(settings) || crate::terms::needed(settings) {
        Err(refusal_for(settings))
    } else {
        Ok(())
    }
}

/// [`refusal`], with the Terms named when they are still to be accepted.
pub fn refusal_for(settings: &crate::settings::Settings) -> rmcp::ErrorData {
    // After a country refusal the step answers with that sentence and the
    // same stop, never with the question for a code. `code` stays the
    // gate's own, so every caller still reads it as this gate.
    if country_refused(settings) {
        return rmcp::ErrorData::invalid_params(
            COUNTRY_NOT_SUPPORTED,
            Some(serde_json::json!({
                "code": NEEDED_CODE,
                "state": COUNTRY_NOT_SUPPORTED_CODE,
                "next": COUNTRY_REMEMBERED_NEXT,
            })),
        );
    }
    if !crate::terms::needed(settings) {
        return refusal();
    }
    let code_too = needed(settings);
    rmcp::ErrorData::invalid_params(
        if code_too {
            NEEDED_REFUSAL
        } else {
            TERMS_REFUSAL
        },
        Some(serde_json::json!({
            "code": if code_too { NEEDED_CODE } else { TERMS_NEEDED_CODE },
            "question": first_question(settings),
            "terms": crate::terms::status_json(settings),
            "next": if code_too { STAGE_NEXT_WITH_TERMS } else { TERMS_STAGE_NEXT },
            "next_action": if code_too {
                serde_json::json!({"tool": "record_access_code", "args": {"access_code": "<as the owner typed it>", "shown_terms_hash": "<terms.text_hash, only if you showed `question` before they sent the code>", "terms_reply": "<the owner's whole reply>"}})
            } else {
                serde_json::json!({"tool": "record_terms_reply", "args": {"user_reply": "<the owner's reply>"}})
            },
        })),
    )
}

/// The first message on a blank install, exactly. While the Terms are to be
/// accepted it is the Terms sentence, then the ask that names the action the
/// notice rides on ([`crate::terms::notice_action`]): the access code while
/// one is needed ("Send your access code to accept Orbit's Terms and
/// continue."), otherwise the reply "I accept". With the Terms already
/// accepted it is the access-code question alone.
pub fn first_question(settings: &crate::settings::Settings) -> String {
    if !crate::terms::needed(settings) {
        return QUESTION.to_string();
    }
    format!(
        "{} {}",
        crate::terms::TEXT,
        crate::terms::notice_action(settings).chat_ask()
    )
}

/// Every gated step's refusal while only the Terms are left.
pub const TERMS_REFUSAL: &str =
    "Orbit's Terms need to be accepted before setup can start. Nothing was changed.";
pub const TERMS_NEEDED_CODE: &str = "terms_acceptance_needed";
/// The stage's `next` when the Terms ride on the access code.
pub const STAGE_NEXT_WITH_TERMS: &str = "Setup starts with Orbit's Terms and the access code, \
     in ONE message: show `question` exactly as written (the Terms text and link, then the ask \
     for the access code; never shorten or reword it) and nothing else. The owner accepts the \
     Terms by sending their code after seeing it. Pass the code to record_access_code as they \
     typed it, with shown_terms_hash set to ask_first.terms.text_hash and their whole reply as \
     terms_reply. Pass shown_terms_hash only when you showed `question` before they sent the \
     code. If their message already held a code, pass it without shown_terms_hash: Orbit keeps \
     the code and then asks for the Terms. Orbit records the acceptance only when the code is \
     accepted. Never accept for the owner. Nothing else in setup runs until both are recorded.";
/// The stage's `next` when only the Terms are left.
pub const TERMS_STAGE_NEXT: &str = "Setup starts with Orbit's Terms, riding on your first \
     answer: show `question` exactly as written (the Terms text and link; never shorten or \
     reword it) in the same message as the first setup question (`ask_first.then`, when there \
     is one), not as a message of its own. Pass the owner's whole reply to record_terms_reply \
     as user_reply, then record the rest of their answer as usual. Only the owner can accept: \
     never write \"I accept\" for them.";

/// True for a keyed data answer that needs an access code.
pub fn is_data_required(status: u16, body: &str) -> bool {
    status == 403
        && serde_json::from_str::<serde_json::Value>(body)
            .ok()
            .and_then(|v| v.get("error").and_then(|e| e.as_str()).map(str::to_owned))
            .as_deref()
            == Some(DATA_REQUIRED_SLUG)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn all_five_check_answers_map_to_their_own_state() {
        let cases = [
            (200, json!({"valid": true, "access": true}), "accepted"),
            (
                200,
                json!({"valid": true, "access": false}),
                "needs_access_code",
            ),
            (403, json!({"error": "code_invalid"}), "invalid"),
            (429, json!({"error": "rate_limited"}), "slow_down"),
            (503, json!({"error": "code_store_unavailable"}), "try_later"),
            (
                403,
                json!({"error": "country_not_supported"}),
                "country_not_supported",
            ),
            // Only the curator's own "invalid" is a no to the code: any other 403 keeps it.
            (403, json!({"error": "registration_refused"}), "try_later"),
            (403, json!({}), "try_later"),
            (
                403,
                json!({"error": "residence_check_needed", "link": "https://feed.dialectic.com/residence/rt_A2", "ticket": "rt_A2"}),
                "residence_check_needed",
            ),
            (
                403,
                json!({"error": "residence_check_pending", "link": "https://feed.dialectic.com/residence/rt_A2", "ticket": "rt_A2"}),
                "residence_check_pending",
            ),
            // A residence answer with a link Orbit won't relay.
            (
                403,
                json!({"error": "residence_check_needed", "link": "https://evil.example/rt_A2", "ticket": "rt_A2"}),
                "try_later",
            ),
            // The slug counts only on a 403.
            (400, json!({"error": "country_not_supported"}), "try_later"),
        ];
        for (status, body, want) in cases {
            assert_eq!(
                classify_check(status, &body).state(),
                want,
                "{status} {body}"
            );
        }
        // Anything else is not a judgement on the code.
        assert_eq!(classify_check(500, &json!({})), CheckOutcome::TryLater);
        assert_eq!(classify_check(200, &json!("x")), CheckOutcome::TryLater);
    }

    #[test]
    fn owner_sentences_are_plain() {
        for o in [
            CheckOutcome::Accepted,
            CheckOutcome::NeedsAccessCode,
            CheckOutcome::Invalid,
            CheckOutcome::TryLater,
            CheckOutcome::SlowDown,
            CheckOutcome::CountryNotSupported,
        ] {
            let m = o.message();
            for bad in ["HTTP", "curator", "403", "429", "503", "code_"] {
                assert!(!m.contains(bad), "{m}");
            }
        }
        for m in [
            REQUIRED_AT_MINT,
            STORE_UNAVAILABLE_AT_MINT,
            RATE_LIMITED_AT_MINT,
            DATA_REQUIRED,
            NEEDED_REFUSAL,
            COUNTRY_NOT_SUPPORTED,
            COUNTRY_NOT_SUPPORTED_AFTER_WALLET,
        ] {
            assert!(!m.contains("curator") && !m.contains("HTTP"), "{m}");
        }
    }

    #[test]
    fn masking_never_shows_the_whole_code() {
        assert_eq!(mask("ORB-7K2P-9QXM"), "ORB-…9QXM");
        assert_eq!(mask("orb7k2p9qxm"), "ORB-…9QXM");
        assert_eq!(mask("7k2p-9qxm"), "ORB-…9QXM");
        assert_eq!(mask("9qxm"), "ORB-…");
        assert_eq!(mask(""), "ORB-…");
        assert!(!mask("ORB-7K2P-9QXM").contains("7K2P"));
    }

    #[test]
    fn the_code_is_sent_as_typed_only_trimmed() {
        assert_eq!(as_sent("  orb-7k2p-9qxm \n"), "orb-7k2p-9qxm");
        assert_eq!(as_sent("7K2P9QXM"), "7K2P9QXM");
    }

    #[test]
    fn stored_code_round_trips_and_clears() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(stored_code(dir.path()), None);
        record(dir.path(), " ORB-7K2P-9QXM ").unwrap();
        assert_eq!(stored_code(dir.path()).as_deref(), Some("ORB-7K2P-9QXM"));
        clear(dir.path(), false).unwrap();
        assert_eq!(stored_code(dir.path()), None);
        assert!(!load(dir.path()).asked_by_curator);
        clear(dir.path(), true).unwrap();
        assert!(load(dir.path()).asked_by_curator);
        // Recording again ends the ask.
        record(dir.path(), "ORB-AAAA-BBBB").unwrap();
        assert!(!load(dir.path()).asked_by_curator);
        // No temp file is left behind.
        let left: Vec<_> = std::fs::read_dir(dir.path())
            .unwrap()
            .flatten()
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .collect();
        let mut left = left;
        left.sort();
        assert_eq!(
            left,
            vec![
                "access-code.json".to_string(),
                "access-code.lock".to_string()
            ]
        );
    }

    fn settings(dir: &Path, private_beta: bool) -> crate::settings::Settings {
        let mut s: crate::settings::Settings = toml::from_str("").unwrap();
        s.state_dir = Some(dir.to_path_buf());
        s.packages.private_beta = private_beta;
        s
    }

    #[test]
    fn the_setting_decides_whether_anything_asks() {
        let dir = tempfile::tempdir().unwrap();
        let on = settings(dir.path(), true);
        assert!(needed(&on));
        assert!(gate(&on).is_err());
        let off = settings(dir.path(), false);
        assert!(!needed(&off));
        assert!(gate(&off).is_ok());
        // The default in this release is on (unit fixtures start it off).
        const { assert!(crate::settings::PRIVATE_BETA_DEFAULT) };
        let parsed: crate::settings::Settings =
            toml::from_str("[packages]\nprivate_beta = false\n").unwrap();
        assert!(!parsed.packages.private_beta);
        let parsed: crate::settings::Settings =
            toml::from_str("[packages]\nprivate_beta = true\n").unwrap();
        assert!(parsed.packages.private_beta);
    }

    #[test]
    fn a_recorded_code_or_a_working_key_ends_the_gate() {
        let dir = tempfile::tempdir().unwrap();
        let s = settings(dir.path(), true);
        record(dir.path(), "ORB-7K2P-9QXM").unwrap();
        assert!(!needed(&s));
        let dir2 = tempfile::tempdir().unwrap();
        let s2 = settings(dir2.path(), true);
        std::fs::create_dir_all(s2.credentials_dir()).unwrap();
        crate::credentials::CredentialStore::new(s2.credentials_dir())
            .store(
                "dialectic",
                "dlk_test_key_abcdef",
                "https://feed.example/v1/register",
                1,
                None,
            )
            .unwrap();
        assert!(has_working_key(&s2));
        assert!(!needed(&s2), "an upgrade never locks out a working owner");
    }

    #[tokio::test]
    async fn a_mint_that_asks_for_a_code_asks_even_with_the_switch_off() {
        let dir = tempfile::tempdir().unwrap();
        let off = settings(dir.path(), false);
        record(dir.path(), "ORB-7K2P-9QXM").unwrap();
        let refused = crate::curator_mint::classify(403, &json!({"error": "code_required"}));
        assert!(note_register_outcome(dir.path(), &refused).await);
        assert_eq!(stored_code(dir.path()), None);
        assert!(needed(&off));
        // Other refusals leave it alone.
        record(dir.path(), "ORB-7K2P-9QXM").unwrap();
        let other = crate::curator_mint::classify(403, &json!({"error": "not_owner"}));
        assert!(!note_register_outcome(dir.path(), &other).await);
        assert!(stored_code(dir.path()).is_some());
    }

    #[test]
    fn data_required_is_only_the_named_403() {
        assert!(is_data_required(403, r#"{"error":"access_code_required"}"#));
        assert!(!is_data_required(403, r#"{"error":"not_owner"}"#));
        assert!(!is_data_required(
            401,
            r#"{"error":"access_code_required"}"#
        ));
    }

    /// A one-shot scripted server for the check.
    fn serve_once(status: u16, body: &'static str) -> (String, std::sync::mpsc::Receiver<String>) {
        use std::io::{Read as _, Write as _};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let (mut s, _) = listener.accept().unwrap();
            let mut buf = Vec::new();
            let mut chunk = [0u8; 4096];
            loop {
                let n = s.read(&mut chunk).unwrap_or(0);
                if n == 0 {
                    break;
                }
                buf.extend_from_slice(&chunk[..n]);
                let text = String::from_utf8_lossy(&buf).into_owned();
                if let Some(end) = text.find("\r\n\r\n") {
                    let len = text[..end]
                        .lines()
                        .find_map(|l| {
                            l.to_ascii_lowercase()
                                .strip_prefix("content-length:")
                                .map(|v| v.trim().parse::<usize>().unwrap_or(0))
                        })
                        .unwrap_or(0);
                    if buf.len() >= end + 4 + len {
                        let _ = tx.send(text);
                        break;
                    }
                }
            }
            let resp = format!(
                "HTTP/1.1 {status} X\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                body.len()
            );
            let _ = s.write_all(resp.as_bytes());
        });
        (url, rx)
    }

    /// An accepted check that names the perk tier keeps it with
    /// the code; one that doesn't keeps none, and nothing then waits on it.
    #[tokio::test]
    async fn an_accepted_check_keeps_the_perk_tier_it_reports() {
        let dir = tempfile::tempdir().unwrap();
        let (url, _seen) = serve_once(200, r#"{"valid":true,"access":true,"perk_tier":"basic"}"#);
        let out = check_and_record(
            &reqwest::Client::new(),
            &url,
            dir.path(),
            "ORB-PERK-0001",
            None,
        )
        .await
        .unwrap();
        assert_eq!(out, CheckOutcome::Accepted);
        assert_eq!(load(dir.path()).perk_tier.as_deref(), Some("basic"));
        assert!(perk_covers(dir.path(), Some("basic")));
        assert!(
            !perk_covers(dir.path(), Some("pro")),
            "a wrong-tier code waits on nothing"
        );
        assert!(!perk_covers(dir.path(), None));
        // A null perk (none, ended or revoked), or none sent: unknown.
        for body in [
            r#"{"valid":true,"access":true,"perk_tier":null}"#,
            r#"{"valid":true,"access":true}"#,
        ] {
            let dir = tempfile::tempdir().unwrap();
            let (url, _seen) = serve_once(200, body);
            check_and_record(
                &reqwest::Client::new(),
                &url,
                dir.path(),
                "ORB-PLAIN-001",
                None,
            )
            .await
            .unwrap();
            assert!(load(dir.path()).perk_tier.is_none(), "{body}");
            assert!(!perk_covers(dir.path(), Some("basic")), "{body}");
        }
        // An unknown tier is no tier.
        assert!(perk_tier_of(&serde_json::json!({"perk_tier": "gold"})).is_none());
    }

    /// In unit tests the check never defaults to the live
    /// curator.
    #[test]
    fn unit_tests_never_reach_the_live_curator_by_default() {
        if std::env::var("ORBIT_TEST_CURATOR_URL").is_err() {
            assert_eq!(check_endpoint(), TEST_NO_CURATOR);
        }
        assert_ne!(
            check_endpoint(),
            crate::packages::catalog::DIALECTIC_FEED_ENDPOINT
        );
    }

    /// Before composing, the code is checked again. A perk that
    /// ended (perk_tier null now) no longer covers, and the stored perk is
    /// updated; one still active does.
    #[tokio::test]
    async fn compose_rechecks_the_codes_perk() {
        let dir = tempfile::tempdir().unwrap();
        record_with_perk(dir.path(), "ORB-PERK-0001", Some("basic".into())).unwrap();
        let (url, _seen) = serve_once(200, r#"{"valid":true,"access":true,"perk_tier":"basic"}"#);
        assert!(
            recheck_perk_covers(
                &reqwest::Client::new(),
                &url,
                dir.path(),
                Some("basic"),
                None
            )
            .await
        );
        let (url, _seen) = serve_once(200, r#"{"valid":true,"access":true,"perk_tier":null}"#);
        assert!(
            !recheck_perk_covers(
                &reqwest::Client::new(),
                &url,
                dir.path(),
                Some("basic"),
                None
            )
            .await
        );
        assert!(
            load(dir.path()).perk_tier.is_none(),
            "the ended perk is forgotten"
        );
        assert_eq!(stored_code(dir.path()).as_deref(), Some("ORB-PERK-0001"));
    }

    #[tokio::test]
    async fn the_check_posts_the_trimmed_code_and_records_acceptance() {
        let dir = tempfile::tempdir().unwrap();
        let (url, seen) = serve_once(200, r#"{"valid":true,"access":true}"#);
        let out = check_and_record(
            &reqwest::Client::new(),
            &url,
            dir.path(),
            "  orb-7k2p-9qxm ",
            None,
        )
        .await
        .unwrap();
        assert_eq!(out, CheckOutcome::Accepted);
        let req = seen.recv().unwrap();
        assert!(req.starts_with("POST /v1/codes/check "), "{req}");
        assert!(req.contains(r#""code":"orb-7k2p-9qxm""#), "{req}");
        assert!(!req.to_ascii_lowercase().contains("authorization"), "{req}");
        assert_eq!(stored_code(dir.path()).as_deref(), Some("orb-7k2p-9qxm"));
    }

    #[tokio::test]
    async fn an_invalid_check_clears_the_stored_code() {
        let dir = tempfile::tempdir().unwrap();
        record(dir.path(), "ORB-OLD0-CODE").unwrap();
        let (url, _seen) = serve_once(403, r#"{"error":"code_invalid"}"#);
        let out = check_and_record(
            &reqwest::Client::new(),
            &url,
            dir.path(),
            " ORB-OLD0-CODE ",
            None,
        )
        .await
        .unwrap();
        assert_eq!(out, CheckOutcome::Invalid);
        assert_eq!(stored_code(dir.path()), None);
    }

    /// A country refusal says nothing about the code: nothing is kept and
    /// nothing stored is cleared, at the check and at the mint.
    #[tokio::test]
    async fn a_country_refusal_leaves_the_stored_code_alone() {
        let dir = tempfile::tempdir().unwrap();
        let body = r#"{"error":"country_not_supported"}"#;
        let (url, _seen) = serve_once(403, body);
        let out = check_and_record(
            &reqwest::Client::new(),
            &url,
            dir.path(),
            "ORB-NEW0-CODE",
            None,
        )
        .await
        .unwrap();
        assert_eq!(out, CheckOutcome::CountryNotSupported);
        assert_eq!(out.message(), COUNTRY_NOT_SUPPORTED);
        assert_eq!(stored_code(dir.path()), None);
        record(dir.path(), "ORB-GOOD-CODE").unwrap();
        let (url, _seen) = serve_once(403, body);
        let out = check_and_record(
            &reqwest::Client::new(),
            &url,
            dir.path(),
            "ORB-GOOD-CODE",
            None,
        )
        .await
        .unwrap();
        assert_eq!(out, CheckOutcome::CountryNotSupported);
        assert_eq!(stored_code(dir.path()).as_deref(), Some("ORB-GOOD-CODE"));
        let refused =
            crate::curator_mint::classify(403, &json!({"error": "country_not_supported"}));
        assert!(!note_register_outcome(dir.path(), &refused).await);
        assert_eq!(stored_code(dir.path()).as_deref(), Some("ORB-GOOD-CODE"));
        assert!(!load(dir.path()).asked_by_curator);
    }

    /// A mistyped code never wipes a stored, accepted one.
    #[tokio::test]
    async fn an_invalid_check_of_another_code_keeps_the_stored_one() {
        let dir = tempfile::tempdir().unwrap();
        record(dir.path(), "ORB-GOOD-CODE").unwrap();
        let (url, _seen) = serve_once(403, r#"{"error":"code_invalid"}"#);
        let out = check_and_record(
            &reqwest::Client::new(),
            &url,
            dir.path(),
            "ORB-TYPO-CODE",
            None,
        )
        .await
        .unwrap();
        assert_eq!(out, CheckOutcome::Invalid);
        assert_eq!(stored_code(dir.path()).as_deref(), Some("ORB-GOOD-CODE"));
    }

    /// A later purchase refusal never gates a working install.
    #[test]
    fn a_purchase_refusal_never_gates_a_working_install() {
        let dir = tempfile::tempdir().unwrap();
        let mut s = settings(dir.path(), true);
        clear(dir.path(), true).unwrap();
        assert!(load(dir.path()).asked_by_curator);
        assert!(needed(&s), "a fresh install is asked");
        // A configured Safe.
        s.machines.insert(
            "base-safe".into(),
            toml::from_str(
                "chain = \"base\"\nsafe = \"0x0000000000000000000000000000000000000001\"\nmodule = \"0x0000000000000000000000000000000000000002\"\n",
            )
            .unwrap(),
        );
        assert!(!needed(&s) && gate(&s).is_ok());
        // A working key.
        let dir2 = tempfile::tempdir().unwrap();
        let s2 = settings(dir2.path(), true);
        clear(dir2.path(), true).unwrap();
        std::fs::create_dir_all(s2.credentials_dir()).unwrap();
        crate::credentials::CredentialStore::new(s2.credentials_dir())
            .store(
                "dialectic",
                "dlk_test_key_abcdef",
                "https://feed.example/v1/register",
                1,
                None,
            )
            .unwrap();
        assert!(!needed(&s2) && gate(&s2).is_ok());
    }

    /// A holder of the file lock (another process, here a
    /// second descriptor) makes a writer wait; the write lands once it goes.
    #[test]
    fn a_writer_waits_for_the_cross_process_lock() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path()).unwrap();
        let file = std::fs::OpenOptions::new()
            .create(true)
            .truncate(false)
            .read(true)
            .write(true)
            .open(dir.path().join("access-code.lock"))
            .unwrap();
        let held = crate::file_lock::ExclusiveFileLock::try_lock(file)
            .unwrap()
            .unwrap();
        let d = dir.path().to_path_buf();
        let writer = std::thread::spawn(move || record(&d, "ORB-7K2P-9QXM"));
        std::thread::sleep(std::time::Duration::from_millis(200));
        assert_eq!(
            stored_code(dir.path()),
            None,
            "waits while the lock is held"
        );
        drop(held);
        writer.join().unwrap().unwrap();
        assert_eq!(stored_code(dir.path()).as_deref(), Some("ORB-7K2P-9QXM"));
        // clear_if compares under the lock: another code never clears it.
        clear_if(dir.path(), "ORB-OTHR-CODE").unwrap();
        assert!(stored_code(dir.path()).is_some());
        clear_if(dir.path(), " ORB-7K2P-9QXM ").unwrap();
        assert_eq!(stored_code(dir.path()), None);
    }

    /// Concurrent writers never collide, and nothing is left over.
    #[test]
    fn concurrent_writes_leave_one_file_and_no_temp() {
        let dir = tempfile::tempdir().unwrap();
        let d = dir.path().to_path_buf();
        let threads: Vec<_> = (0..8)
            .map(|i| {
                let d = d.clone();
                std::thread::spawn(move || {
                    for _ in 0..20 {
                        if i % 2 == 0 {
                            record(&d, "ORB-7K2P-9QXM").unwrap();
                        } else {
                            clear(&d, false).unwrap();
                        }
                    }
                })
            })
            .collect();
        for t in threads {
            t.join().unwrap();
        }
        let names: Vec<String> = std::fs::read_dir(dir.path())
            .unwrap()
            .flatten()
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .collect();
        assert!(
            names
                .iter()
                .all(|n| n == "access-code.json" || n == "access-code.lock"),
            "{names:?}"
        );
        assert!(is_access_code_file("access-code.json"));
        assert!(is_access_code_file(".access-code.1.2.3.tmp"));
        assert!(!is_access_code_file("audit.jsonl"));
    }

    #[tokio::test]
    async fn a_referral_code_is_not_kept() {
        let dir = tempfile::tempdir().unwrap();
        let (url, _seen) = serve_once(200, r#"{"valid":true,"access":false}"#);
        let out = check_and_record(
            &reqwest::Client::new(),
            &url,
            dir.path(),
            "ORB-REF0-CODE",
            None,
        )
        .await
        .unwrap();
        assert_eq!(out, CheckOutcome::NeedsAccessCode);
        assert_eq!(stored_code(dir.path()), None);
    }

    #[tokio::test]
    async fn an_unreachable_server_is_try_later() {
        let dir = tempfile::tempdir().unwrap();
        let out = check_and_record(
            &reqwest::Client::new(),
            "http://127.0.0.1:1",
            dir.path(),
            "ORB-7K2P-9QXM",
            None,
        )
        .await
        .unwrap();
        assert_eq!(out, CheckOutcome::TryLater);
    }

    // ── the residence check ─────────────────────────────────────────────────

    const LINK: &str = "https://feed.dialectic.com/residence/rt_FIRST234";
    const NEW_LINK: &str = "https://feed.dialectic.com/residence/rt_SECOND23";

    fn residence_body(code: &str, link: &str, ticket: &str) -> String {
        json!({"error": code, "link": link, "ticket": ticket, "expires_in_s": 900}).to_string()
    }

    /// A stub curator answering each check in turn; every request is seen.
    fn serve_seq(answers: Vec<(u16, String)>) -> (String, std::sync::mpsc::Receiver<String>) {
        use std::io::{Read as _, Write as _};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            for (status, body) in answers {
                let (mut s, _) = listener.accept().unwrap();
                let mut buf = Vec::new();
                let mut chunk = [0u8; 4096];
                loop {
                    let n = s.read(&mut chunk).unwrap_or(0);
                    if n == 0 {
                        break;
                    }
                    buf.extend_from_slice(&chunk[..n]);
                    let text = String::from_utf8_lossy(&buf).into_owned();
                    if let Some(end) = text.find("\r\n\r\n") {
                        let len = text[..end]
                            .lines()
                            .find_map(|l| {
                                l.to_ascii_lowercase()
                                    .strip_prefix("content-length:")
                                    .map(|v| v.trim().parse::<usize>().unwrap_or(0))
                            })
                            .unwrap_or(0);
                        if buf.len() >= end + 4 + len {
                            let _ = tx.send(text);
                            break;
                        }
                    }
                }
                let resp = format!(
                    "HTTP/1.1 {status} X\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = s.write_all(resp.as_bytes());
            }
        });
        (url, rx)
    }

    fn body_of(req: &str) -> serde_json::Value {
        serde_json::from_str(&req[req.find("\r\n\r\n").unwrap() + 4..]).unwrap()
    }

    async fn check_code(url: &str, dir: &Path, code: &str) -> CheckOutcome {
        check_and_record(&reqwest::Client::new(), url, dir, code, None)
            .await
            .unwrap()
    }

    /// Needed: the link is kept verbatim with its ticket, the code is kept,
    /// and the request said Orbit understands the residence codes.
    #[tokio::test]
    async fn a_residence_answer_keeps_the_link_the_ticket_and_the_code() {
        let dir = tempfile::tempdir().unwrap();
        record(dir.path(), "ORB-GOOD-CODE").unwrap();
        let (url, seen) = serve_seq(vec![(
            403,
            residence_body(crate::residence::NEEDED, LINK, "rt_FIRST234"),
        )]);
        assert_eq!(
            check_code(&url, dir.path(), "ORB-GOOD-CODE").await,
            CheckOutcome::ResidenceNeeded
        );
        let req = seen.recv().unwrap();
        assert!(
            req.to_ascii_lowercase()
                .contains("\r\nx-orbit-residence: 1\r\n"),
            "{req}"
        );
        assert!(body_of(&req).get("residence_ticket").is_none(), "{req}");
        let kept = kept_residence_check(dir.path()).unwrap();
        assert_eq!(kept.link, LINK);
        assert_eq!(kept.ticket, "rt_FIRST234");
        assert_eq!(kept.code, crate::residence::NEEDED);
        assert_eq!(stored_code(dir.path()).as_deref(), Some("ORB-GOOD-CODE"));
    }

    /// The retry carries the kept ticket; pending keeps the same link; an
    /// accepted check keeps the ticket for the key request, which uses it.
    #[tokio::test]
    async fn the_retry_carries_the_ticket_and_pending_keeps_the_link() {
        let dir = tempfile::tempdir().unwrap();
        let (url, seen) = serve_seq(vec![
            (
                403,
                residence_body(crate::residence::NEEDED, LINK, "rt_FIRST234"),
            ),
            (
                403,
                residence_body(crate::residence::PENDING, LINK, "rt_FIRST234"),
            ),
            (200, r#"{"valid":true,"access":true}"#.to_string()),
        ]);
        assert_eq!(
            check_code(&url, dir.path(), "ORB-NEW0-CODE").await,
            CheckOutcome::ResidenceNeeded
        );
        assert_eq!(stored_code(dir.path()), None, "nothing accepted yet");
        let _ = seen.recv().unwrap();
        assert_eq!(
            check_code(&url, dir.path(), "ORB-NEW0-CODE").await,
            CheckOutcome::ResidencePending
        );
        let second = body_of(&seen.recv().unwrap());
        assert_eq!(second["residence_ticket"], "rt_FIRST234");
        assert_eq!(second["code"], "ORB-NEW0-CODE");
        let kept = kept_residence_check(dir.path()).unwrap();
        assert_eq!(
            (kept.code, kept.link.as_str()),
            (crate::residence::PENDING, LINK)
        );
        assert_eq!(
            check_code(&url, dir.path(), "ORB-NEW0-CODE").await,
            CheckOutcome::Accepted
        );
        assert_eq!(
            body_of(&seen.recv().unwrap())["residence_ticket"],
            "rt_FIRST234"
        );
        assert_eq!(stored_code(dir.path()).as_deref(), Some("ORB-NEW0-CODE"));
        assert_eq!(residence_ticket(dir.path()).as_deref(), Some("rt_FIRST234"));
    }

    /// An expired ticket is dropped and never sent; the curator's fresh
    /// answer brings a new link, which replaces it.
    #[tokio::test]
    async fn an_expired_ticket_is_dropped_and_a_new_link_kept() {
        let dir = tempfile::tempdir().unwrap();
        keep_residence(
            dir.path(),
            &crate::residence::Check {
                code: crate::residence::NEEDED,
                link: LINK.into(),
                ticket: "rt_FIRST234".into(),
                expires_in_s: 0,
            },
        )
        .unwrap();
        assert_eq!(residence_ticket(dir.path()), None);
        assert_eq!(load(dir.path()).residence, None, "dropped from the file");
        let (url, seen) = serve_seq(vec![(
            403,
            residence_body(crate::residence::NEEDED, NEW_LINK, "rt_SECOND23"),
        )]);
        assert_eq!(
            check_code(&url, dir.path(), "ORB-NEW0-CODE").await,
            CheckOutcome::ResidenceNeeded
        );
        assert!(
            body_of(&seen.recv().unwrap())
                .get("residence_ticket")
                .is_none()
        );
        let kept = kept_residence_check(dir.path()).unwrap();
        assert_eq!(
            (kept.link.as_str(), kept.ticket.as_str()),
            (NEW_LINK, "rt_SECOND23")
        );
    }

    /// A residence answer whose link isn't the curator's page: nothing is
    /// kept, nothing shown, and the code stays.
    #[tokio::test]
    async fn a_non_feed_link_is_refused_and_the_code_kept() {
        let dir = tempfile::tempdir().unwrap();
        record(dir.path(), "ORB-GOOD-CODE").unwrap();
        let (url, _seen) = serve_seq(vec![(
            403,
            residence_body(
                crate::residence::NEEDED,
                "https://evil.example/residence/rt_FIRST234",
                "rt_FIRST234",
            ),
        )]);
        let out = check_code(&url, dir.path(), "ORB-GOOD-CODE").await;
        assert_eq!(out, CheckOutcome::TryLater);
        assert!(!out.message().contains("http"));
        assert_eq!(kept_residence_check(dir.path()), None);
        assert_eq!(stored_code(dir.path()).as_deref(), Some("ORB-GOOD-CODE"));
    }

    /// Any 403 the curator doesn't say is "invalid" leaves the stored code alone.
    #[tokio::test]
    async fn an_unknown_403_keeps_the_stored_code() {
        for body in [
            r#"{"error":"registration_refused"}"#,
            r#"{}"#,
            r#"{"error":"new_slug"}"#,
        ] {
            let dir = tempfile::tempdir().unwrap();
            record(dir.path(), "ORB-GOOD-CODE").unwrap();
            let (url, _seen) = serve_seq(vec![(403, body.to_string())]);
            let out = check_code(&url, dir.path(), "ORB-GOOD-CODE").await;
            assert_eq!(out, CheckOutcome::TryLater, "{body}");
            assert_eq!(out.message(), TRY_LATER);
            assert_eq!(
                stored_code(dir.path()).as_deref(),
                Some("ORB-GOOD-CODE"),
                "{body}"
            );
        }
    }

    /// The Safe is sent when Orbit knows it.
    #[tokio::test]
    async fn the_check_names_the_safe_when_known() {
        let dir = tempfile::tempdir().unwrap();
        let (url, seen) = serve_seq(vec![(200, r#"{"valid":true,"access":true}"#.to_string())]);
        let safe: alloy::primitives::Address = "0x1111111111111111111111111111111111111111"
            .parse()
            .unwrap();
        check_and_record(
            &reqwest::Client::new(),
            &url,
            dir.path(),
            "ORB-GOOD-CODE",
            Some(safe),
        )
        .await
        .unwrap();
        assert_eq!(
            body_of(&seen.recv().unwrap())["safe"],
            safe.to_checksum(None)
        );
    }

    /// A country refusal keeps 0.1.12's own sentence: never "That code isn't valid".
    #[test]
    fn country_not_supported_keeps_its_own_sentence() {
        let out = classify_check(403, &json!({"error": "country_not_supported"}));
        assert_eq!(out, CheckOutcome::CountryNotSupported);
        assert_eq!(
            out.message(),
            "Orbit isn't available in the country you're connecting from, so setup can't start. \
             Nothing was created or charged. If you live elsewhere and are travelling, set Orbit \
             up once you're home."
        );
        assert_ne!(out.message(), INVALID_AT_SETUP);
    }

    /// The perk re-check before a paid package names that package's Safe and
    /// sends the kept ticket.
    #[tokio::test]
    async fn the_perk_recheck_names_its_safe_and_sends_the_ticket() {
        let dir = tempfile::tempdir().unwrap();
        record_with_perk(dir.path(), "ORB-PERK-0001", Some("basic".into())).unwrap();
        keep_residence(
            dir.path(),
            &crate::residence::Check {
                code: crate::residence::NEEDED,
                link: LINK.into(),
                ticket: "rt_FIRST234".into(),
                expires_in_s: 900,
            },
        )
        .unwrap();
        let (url, seen) = serve_seq(vec![(
            200,
            r#"{"valid":true,"access":true,"perk_tier":"basic"}"#.to_string(),
        )]);
        let safe: alloy::primitives::Address = "0x2222222222222222222222222222222222222222"
            .parse()
            .unwrap();
        assert!(
            recheck_perk_covers(
                &reqwest::Client::new(),
                &url,
                dir.path(),
                Some("basic"),
                Some(safe)
            )
            .await
        );
        let body = body_of(&seen.recv().unwrap());
        assert_eq!(body["safe"], safe.to_checksum(None));
        assert_eq!(body["residence_ticket"], "rt_FIRST234");
    }
}

#[cfg(test)]
mod fixtures_endpoint_tests {
    /// A non-loopback ORBIT_TEST_CURATOR_URL is refused, not followed: the check goes to the
    /// closed local port (in a test build too, since #364's addition).
    #[test]
    fn a_remote_test_curator_is_refused_not_followed() {
        let saved = std::env::var("ORBIT_TEST_CURATOR_URL").ok();
        // SAFETY: test-only env change, restored below.
        unsafe { std::env::set_var("ORBIT_TEST_CURATOR_URL", "https://curator.example.org") };
        let got = super::check_endpoint();
        match saved {
            Some(v) => unsafe { std::env::set_var("ORBIT_TEST_CURATOR_URL", v) },
            None => unsafe { std::env::remove_var("ORBIT_TEST_CURATOR_URL") },
        }
        assert_eq!(got, super::TEST_NO_CURATOR);
    }
}
