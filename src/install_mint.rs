//! Getting a package-access key at install time, and saying so.
//!
//! The key is free: installing a package whose curator serves this Safe mints
//! one silently through [`crate::curator_mint::mint`], signed by the operator;
//! no payment, no transaction. A required mint that fails must not persist the
//! package.

/// Who and what an install is deciding about, for the sentences below.
#[derive(Debug, Clone, Copy)]
pub struct Context<'a> {
    pub package_id: &'a str,
    pub curator: &'a str,
    /// The chain's NAME, because the sentence is read by a person.
    pub chain: &'a str,
    /// The Safe the install is for, when known.
    pub safe: Option<alloy::primitives::Address>,
}

/// What this install is going to do about a key.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Plan {
    /// Mint one, from this endpoint.
    Buy { endpoint: String },
    /// Mint nothing, for this reason.
    Skip(Skip),
}

/// Why an install is not minting a key. Each becomes one sentence.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Skip {
    /// This package declares no data feed **on the chain being installed to**.
    NoFeedHere,
    /// The caller passed an `api_key` on the tool call.
    CallerSuppliedKey,
    /// A key for this `(curator, safe)` is already stored.
    AlreadyHeld,
}

/// Should this install mint a credential, and from where?
///
/// The condition is per chain: the manifest must carry a feed in the
/// [`ChainSection`] of this chain, not on any chain. `install_package`'s chain
/// gate checks `chain_ids()` (a union of `chains` keys and `metadata.chains`),
/// which does not establish that this chain is served.
///
/// [`ChainSection`]: crate::packages::ChainSection
pub fn decide(
    manifest: &crate::packages::PackageManifest,
    chain_id: u64,
    caller_supplied_key: bool,
    already_held: bool,
) -> Plan {
    let Some(feed) = manifest
        .chain_section(chain_id)
        .and_then(|s| s.feed.as_ref())
    else {
        return Plan::Skip(Skip::NoFeedHere);
    };
    if caller_supplied_key {
        return Plan::Skip(Skip::CallerSuppliedKey);
    }
    if already_held {
        return Plan::Skip(Skip::AlreadyHeld);
    }
    // The endpoint is this chain's own feed endpoint, the one the poller authenticates against.
    Plan::Buy {
        endpoint: feed.endpoint.trim_end_matches('/').to_string(),
    }
}

/// Why a build that would otherwise mint cannot.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CannotSign {
    /// Read-only build: no signer compiled in.
    ReadOnlyBuild,
    /// A signing build whose `[signer]` is `unsigned` or would not load.
    NoOperatorKey,
}

/// The minted key, for the receipt line (never the key itself).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Minted {
    pub key_id: String,
    /// The key's last four characters, the only part that leaves the store.
    pub last4: String,
    pub key_state: crate::curator_mint::KeyState,
}

/// Whether this report allows `install_package` to persist the record.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Persist {
    Allow,
    Refuse,
}

/// How the note of a mint that produced no key begins.
const NOT_INSTALLED_PREFIX: &str = "the package was NOT installed: ";

/// What kind of answer a mint that produced no key was, from the service's own
/// answer (never from the words): it decides whether trying again can help.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Kind {
    /// Anything without a kind of its own (no signer, a malformed answer, an
    /// access-code or audience refusal, a service not issuing keys).
    #[default]
    Other,
    /// Busy or unreachable for a moment: trying again shortly is right.
    Wait,
    /// Too many tries, or the code can't be checked right now: trying again
    /// later is right, not at once.
    Hold,
    /// The service still asks for the old payment: Orbit needs an update.
    UpdateNeeded,
    /// The service doesn't accept this wallet's agent yet (`not_safe_operator`
    /// and its older names): it can once the service does.
    NotYet,
    /// The registration itself was refused: trying again will not change it.
    Final,
}

/// What happened about the key on this install, as one reportable fact.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Report {
    note: String,
    minted: Option<Minted>,
    persist: Persist,
    /// A stable code for a refusal the agent must tell apart, with its `next`.
    code: Option<(&'static str, &'static str)>,
    kind: Kind,
    /// The residence answer to relay, with its link.
    residence: Option<crate::residence::Check>,
}

impl Report {
    /// Always false: a key is never charged for.
    pub fn charged(&self) -> bool {
        false
    }

    /// A required mint that failed must not leave the package recorded.
    pub fn allows_persist(&self) -> bool {
        self.persist == Persist::Allow
    }

    /// The minted key's state, when one was minted on this install.
    pub fn minted(&self) -> Option<&Minted> {
        self.minted.as_ref()
    }

    /// Nothing to mint.
    pub fn skipped(skip: Skip, ctx: Context<'_>) -> Self {
        let Context {
            package_id,
            curator,
            chain,
            ..
        } = ctx;
        let note = match skip {
            Skip::NoFeedHere => format!(
                "nothing was charged: `{package_id}` declares no data feed on {chain}, so it \
                 needs no access key there."
            ),
            Skip::CallerSuppliedKey => format!(
                "nothing was charged: this call supplied an `api_key`, which this install used \
                 for `{curator}`."
            ),
            Skip::AlreadyHeld => format!(
                "nothing was charged: an access key for `{curator}` on this safe is already \
                 stored, and one is all a safe needs."
            ),
        };
        Self {
            note,
            minted: None,
            persist: Persist::Allow,
            code: None,
            kind: Kind::default(),
            residence: None,
        }
    }

    /// This build would have minted one and cannot sign the request.
    pub fn cannot_sign(why: CannotSign, ctx: Context<'_>) -> Self {
        let Context { curator, safe, .. } = ctx;
        let register =
            crate::key_scope::register_command(curator, safe.map(|s| format!("{s:?}")).as_deref());
        let note = match why {
            CannotSign::ReadOnlyBuild => format!(
                "nothing was charged and the package was NOT installed: this is a READ-ONLY build, \
                 which has no signer and so cannot get an access key. `{curator}` serves a feed \
                 this safe holds no key for. Use a build that can sign, or run `{register}` if \
                 you already hold a key."
            ),
            CannotSign::NoOperatorKey => format!(
                "nothing was charged and the package was NOT installed: Orbit has no operator \
                 signer configured, so it cannot get an access key. `{curator}` serves a feed \
                 this safe holds no key for. Create the operator keystore \
                 (`create_operator_keystore`, live immediately — no restart), or run \
                 `{register}` if you already hold a key."
            ),
        };
        Self {
            note,
            minted: None,
            persist: Persist::Refuse,
            code: None,
            kind: Kind::default(),
            residence: None,
        }
    }

    /// The mint was refused for the country the request came from.
    /// `wallet_exists`: the Safe the key was asked for is a configured one,
    /// so the sentence is the one for a wallet that already exists.
    pub fn country_not_supported(wallet_exists: bool) -> Self {
        let (sentence, next) = crate::access_code::country_refusal(wallet_exists);
        Self {
            note: format!("{NOT_INSTALLED_PREFIX}{sentence}"),
            minted: None,
            persist: Persist::Refuse,
            code: Some((crate::access_code::COUNTRY_NOT_SUPPORTED_CODE, next)),
            kind: Kind::default(),
            residence: None,
        }
    }

    /// The curator asks the owner to confirm their country with a link.
    pub fn residence(check: crate::residence::Check) -> Self {
        Self {
            note: format!("{NOT_INSTALLED_PREFIX}{}", check.owner_words()),
            minted: None,
            persist: Persist::Refuse,
            code: Some((check.code, crate::residence::NEXT)),
            kind: Kind::Wait,
            residence: Some(check),
        }
    }

    /// The residence answer, when this report is one.
    pub fn residence_check(&self) -> Option<&crate::residence::Check> {
        self.residence.as_ref()
    }

    /// The error data for a refusal the agent must branch on: today the
    /// residence answer (`code`, `link`, `owner_words`, `next`).
    pub fn error_data(&self) -> Option<serde_json::Value> {
        self.residence.as_ref().map(crate::residence::Check::data)
    }

    /// The kind of a mint that produced no key.
    pub fn kind(&self) -> Kind {
        self.kind
    }

    /// The same report with its kind named.
    pub fn of_kind(mut self, kind: Kind) -> Self {
        self.kind = kind;
        self
    }

    /// The report for one `/v1/register` answer that made no key.
    /// `wallet_exists` as for [`Report::country_not_supported`].
    pub fn from_unminted(
        outcome: &crate::curator_mint::Outcome,
        curator: &str,
        wallet_exists: bool,
    ) -> Self {
        use crate::curator_mint::{self as cm, Outcome};
        match outcome {
            Outcome::Minted { .. } => Self::not_minted(""),
            Outcome::FeatureNotEnabled => Self::not_minted(format!(
                "`{curator}` isn't issuing access keys automatically yet."
            )),
            Outcome::CountryNotSupported => Self::country_not_supported(wallet_exists),
            Outcome::Residence(check) => Self::residence(check.clone()),
            Outcome::Refused { code, why, hint } => Self::not_minted(format!("{why} {hint}"))
                .of_kind(match code.as_str() {
                    cm::PAYMENT_REQUIRED => Kind::UpdateNeeded,
                    "not_operator" | "not_owner" | "not_safe_operator" => Kind::NotYet,
                    // The owner is asked for a code; the mint is tried again with it.
                    cm::CODE_INVALID | cm::CODE_REQUIRED => Kind::Other,
                    "mint_signature_invalid" | "wrong_audience" => Kind::Other,
                    _ => Kind::Final,
                }),
            Outcome::Wait { code, why } => Self::not_minted(format!(
                "{why} Installing this package again tries once more."
            ))
            .of_kind(match code.as_str() {
                cm::RATE_LIMITED | cm::CODE_STORE_UNAVAILABLE => Kind::Hold,
                _ => Kind::Wait,
            }),
            Outcome::Bug { why, .. } => Self::not_minted(why.clone()),
        }
    }

    /// The refusal's stable code, when it has one.
    pub fn code(&self) -> Option<&'static str> {
        self.code.map(|(code, _)| code)
    }

    /// What the agent does after a coded refusal.
    pub fn next(&self) -> Option<&'static str> {
        self.code.map(|(_, next)| next)
    }

    /// The owner's words for a refused mint: the note without its lead-in.
    pub fn owner_words(&self) -> &str {
        self.note.trim_start_matches(NOT_INSTALLED_PREFIX)
    }

    /// `install_package`'s refusal text for a report that does not allow the install.
    pub fn install_refusal(&self, package_id: &str) -> String {
        let said = format!("REFUSED: `{package_id}` was not installed. {}", self.note);
        match self.code {
            Some((code, next)) => format!("{said} [{code}] {next}"),
            None => said,
        }
    }

    /// A sentence said before the report's own note.
    pub fn with_preface(mut self, preface: &str) -> Self {
        self.note = format!("{preface} {}", self.note);
        self
    }

    /// The attempt ran and produced no key; `why` is already plain words.
    pub fn not_minted(why: impl Into<String>) -> Self {
        Self {
            note: format!(
                "{NOT_INSTALLED_PREFIX}{} Nothing was charged.",
                why.into().trim_end_matches(" Nothing was charged.")
            ),
            minted: None,
            persist: Persist::Refuse,
            code: None,
            kind: Kind::default(),
            residence: None,
        }
    }

    /// A key was minted, free.
    pub fn minted_key(minted: Minted, ctx: Context<'_>) -> Self {
        let note = format!(
            "nothing was charged: a free access key for `{}` on this safe was set up (key ending \
             {}). {}",
            ctx.curator,
            minted.last4,
            minted.key_state.owner_words()
        );
        Self {
            note,
            minted: Some(minted),
            persist: Persist::Allow,
            code: None,
            kind: Kind::default(),
            residence: None,
        }
    }

    pub fn to_json(&self) -> serde_json::Value {
        serde_json::json!({
            "charged": false,
            "note": self.note,
            "say_before": serde_json::Value::Null,
            "say_after": self.note,
            "receipt": self.minted.as_ref().map(|m| serde_json::json!({
                "key_id": m.key_id,
                "key_last4": m.last4,
                "key_state": m.key_state.kind(),
                "owner_words": m.key_state.owner_words(),
            })),
        })
    }
}

/// Where one Safe's mints take turns, so two installs never mint twice.
pub fn purchase_lock_path(
    state_dir: &std::path::Path,
    safe: alloy::primitives::Address,
) -> std::path::PathBuf {
    state_dir
        .join("purchase-locks")
        .join(format!("{safe:#x}.lock"))
}

/// The per-Safe mint lock, waited for on a blocking thread up to 30 s;
/// `None` when another mint for this Safe still holds it.
pub async fn purchase_lock(
    state_dir: &std::path::Path,
    safe: alloy::primitives::Address,
) -> Option<crate::file_lock::ExclusiveFileLock> {
    purchase_lock_within(state_dir, safe, std::time::Duration::from_secs(30)).await
}

/// [`purchase_lock`], waiting at most `wait`.
pub async fn purchase_lock_within(
    state_dir: &std::path::Path,
    safe: alloy::primitives::Address,
    wait: std::time::Duration,
) -> Option<crate::file_lock::ExclusiveFileLock> {
    let path = purchase_lock_path(state_dir, safe);
    tokio::task::spawn_blocking(move || {
        std::fs::create_dir_all(path.parent()?).ok()?;
        let started = std::time::Instant::now();
        loop {
            let mut opts = std::fs::OpenOptions::new();
            opts.create(true).truncate(false).read(true).write(true);
            #[cfg(unix)]
            {
                use std::os::unix::fs::OpenOptionsExt as _;
                opts.mode(0o600);
            }
            match crate::file_lock::ExclusiveFileLock::try_lock(opts.open(&path).ok()?) {
                Ok(Some(lock)) => return Some(lock),
                Ok(None) if started.elapsed() < wait => {
                    std::thread::sleep(std::time::Duration::from_millis(50));
                }
                _ => return None,
            }
        }
    })
    .await
    .ok()
    .flatten()
}

/// Said when the mint lock for this Safe is busy.
pub const PURCHASE_BUSY: &str =
    "Orbit is already getting this wallet's access key. Try again in a minute.";

/// After a Dialectic `/v1/register` answer: a residence answer keeps its
/// ticket and link; a minted key used the ticket, so it is dropped.
pub async fn note_residence(state_dir: &std::path::Path, outcome: &crate::curator_mint::Outcome) {
    use crate::curator_mint::Outcome;
    let dir = state_dir.to_path_buf();
    let write = match outcome {
        Outcome::Residence(check) => {
            let check = check.clone();
            tokio::task::spawn_blocking(move || crate::access_code::keep_residence(&dir, &check))
                .await
        }
        Outcome::Minted { .. } => {
            tokio::task::spawn_blocking(move || crate::access_code::drop_residence(&dir)).await
        }
        _ => return,
    };
    if let Ok(Err(e)) | Err(e) = write.map_err(std::io::Error::other) {
        tracing::warn!(error = %e, "the residence ticket could not be kept or dropped");
    }
}

/// Mint a key (free, operator-signed), and describe what happened. No retry
/// inside: a later install tries again with a fresh request.
#[cfg(feature = "write")]
#[allow(clippy::too_many_arguments)]
pub async fn buy(
    http: &reqwest::Client,
    endpoint: &str,
    safe: alloy::primitives::Address,
    chain_id: u64,
    signer: &(dyn alloy::signers::Signer + Send + Sync),
    store: &crate::credentials::CredentialStore,
    now_unix: i64,
    ctx: Context<'_>,
    state_dir: &std::path::Path,
) -> Report {
    use crate::curator_mint::Outcome;
    let Some(_one_mint_at_a_time) = purchase_lock(state_dir, safe).await else {
        return Report::not_minted(PURCHASE_BUSY).of_kind(Kind::Wait);
    };
    // Another install may have minted while this one waited.
    if store.key_for_safe(ctx.curator, safe).is_some() {
        return Report::skipped(Skip::AlreadyHeld, ctx);
    }
    let req = crate::curator_mint::MintRequest {
        endpoint,
        curator: ctx.curator,
        safe,
        chain_id,
        issued_at: crate::curator_mint::fresh_issued_at(now_unix),
        // The code is Dialectic's; another curator's package never gets it.
        code: (ctx.curator == crate::curator_mint::ACCESS_CODE_CURATOR)
            .then(|| crate::access_code::stored_code(state_dir))
            .flatten(),
        // The residence ticket is Dialectic's too.
        residence_ticket: (ctx.curator == crate::curator_mint::ACCESS_CODE_CURATOR)
            .then(|| crate::access_code::residence_ticket(state_dir))
            .flatten(),
    };
    let outcome = match crate::curator_mint::mint(http, &req, signer, store).await {
        Ok(o) => o,
        Err(e) => return Report::not_minted(e.to_string()),
    };
    // A refused access code is cleared, so the agent asks for one again
    // (only Dialectic's own answer can say a code is wrong).
    if ctx.curator == crate::curator_mint::ACCESS_CODE_CURATOR {
        crate::access_code::note_register_outcome(state_dir, &outcome).await;
        note_residence(state_dir, &outcome).await;
    }
    match outcome {
        Outcome::Minted { receipt, key_state } => Report::minted_key(
            Minted {
                key_id: receipt.key_id,
                last4: receipt.last4,
                key_state,
            },
            ctx,
        ),
        // The key is asked for a configured Safe: the wallet exists.
        other => Report::from_unminted(
            &other,
            ctx.curator,
            safe != alloy::primitives::Address::ZERO,
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::packages::PackageManifest;

    fn manifest(mut json: serde_json::Value) -> PackageManifest {
        crate::packages::test_support::sign_manifest(
            &mut json,
            crate::packages::test_support::VECTORS_KEY,
        );
        serde_json::from_value(json).expect("fixture manifest parses")
    }

    fn ctx<'a>() -> Context<'a> {
        Context {
            package_id: "dialectic/usd-yield",
            curator: "dialectic",
            chain: "base",
            safe: None,
        }
    }

    /// A feed on this chain with no credential yet plans a mint.
    #[test]
    fn a_feed_on_this_chain_with_no_credential_buys_one() {
        let m = manifest(crate::packages::test_support::demo_manifest(
            "dialectic/usd-yield",
            Some("https://feed.dialectic.ch/"),
        ));
        assert_eq!(
            decide(&m, 8453, false, false),
            Plan::Buy {
                // The trailing slash is dropped because `register_url` appends `/v1/register`.
                endpoint: "https://feed.dialectic.ch".into()
            }
        );
    }

    /// A manifest that serves a feed on Base and claims Ethereum only through
    /// `metadata.chains` passes the chain gate on both, but plans no mint on Ethereum.
    #[test]
    fn a_feed_on_another_chain_is_not_a_feed_here() {
        let mut raw = crate::packages::test_support::demo_manifest(
            "dialectic/usd-yield",
            Some("https://feed.dialectic.ch"),
        );
        // Claims mainnet in metadata, carries no chain section for it.
        raw["metadata"]["chains"] = serde_json::json!([8453, 1]);
        let m = manifest(raw);

        assert!(
            m.chain_ids().contains(&1),
            "the fixture must pass install_package's chain gate on mainnet, or this test is \
             about a package that never reaches the decision"
        );
        assert_eq!(
            decide(&m, 1, false, false),
            Plan::Skip(Skip::NoFeedHere),
            "a mainnet install must not buy a credential for a Base-only feed"
        );
        // The same manifest still buys on the chain it serves.
        assert!(matches!(decide(&m, 8453, false, false), Plan::Buy { .. }));
    }

    #[test]
    fn a_package_with_no_feed_anywhere_never_buys() {
        let m = manifest(crate::packages::test_support::content_only_manifest(
            "dialectic/basic-ops-subscribe",
        ));
        for chain_id in [8453, 999] {
            assert_eq!(
                decide(&m, chain_id, false, false),
                Plan::Skip(Skip::NoFeedHere)
            );
        }
    }

    #[test]
    fn a_caller_supplied_key_and_a_stored_one_each_stop_the_purchase() {
        let m = manifest(crate::packages::test_support::demo_manifest(
            "dialectic/usd-yield",
            Some("https://feed.dialectic.ch"),
        ));
        assert_eq!(
            decide(&m, 8453, true, false),
            Plan::Skip(Skip::CallerSuppliedKey)
        );
        assert_eq!(decide(&m, 8453, false, true), Plan::Skip(Skip::AlreadyHeld));
    }

    #[test]
    fn every_report_says_nothing_was_charged_and_what_to_do() {
        let reports = [
            Report::skipped(Skip::NoFeedHere, ctx()),
            Report::skipped(Skip::CallerSuppliedKey, ctx()),
            Report::skipped(Skip::AlreadyHeld, ctx()),
            Report::cannot_sign(CannotSign::ReadOnlyBuild, ctx()),
            Report::cannot_sign(CannotSign::NoOperatorKey, ctx()),
            Report::not_minted(crate::curator_mint::UPDATE_ORBIT_WHY),
        ];
        for r in &reports {
            let v = r.to_json();
            assert_eq!(v["charged"], serde_json::json!(false));
            assert!(v["receipt"].is_null(), "{v}");
            let note = v["note"].as_str().unwrap().to_lowercase();
            assert!(note.contains("nothing was charged"), "{note}");
            for gone in ["weth", "x402", "permit2", "settle", "operator funds"] {
                assert!(!note.contains(gone), "{note}");
            }
        }
        assert!(!Report::cannot_sign(CannotSign::NoOperatorKey, ctx()).allows_persist());
        assert!(Report::skipped(Skip::NoFeedHere, ctx()).allows_persist());
    }

    #[cfg(feature = "write")]
    #[tokio::test]
    async fn an_install_mints_a_free_key_and_says_so_plainly() {
        let app = axum::Router::new().route(
            "/v1/register",
            axum::routing::post(|| async {
                axum::Json(serde_json::json!({
                    "receipt": {"key_id": "k9", "last4": "wxyz", "expires_ns": 0,
                                "safe": "0x1111111111111111111111111111111111111111"},
                    "secret": {"api_key": "dlk_free_wxyz"},
                    "key_state": "provisional",
                }))
            }),
        );
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", l.local_addr().unwrap());
        tokio::spawn(async move { axum::serve(l, app).await.unwrap() });
        let dir = tempfile::tempdir().unwrap();
        let store = crate::credentials::CredentialStore::new(dir.path().join("credentials"));
        let signer: alloy::signers::local::PrivateKeySigner =
            "0xac0974bec39a17e36ba4a6b4d238ff944bacb478cbed5efcae784d7bf4f2ff80"
                .parse()
                .unwrap();
        let safe = "0x1111111111111111111111111111111111111111"
            .parse()
            .unwrap();
        let report = buy(
            &reqwest::Client::new(),
            &url,
            safe,
            8453,
            &signer,
            &store,
            1_763_700_000,
            ctx(),
            dir.path(),
        )
        .await;
        assert!(report.allows_persist());
        let v = report.to_json();
        assert_eq!(v["charged"], false);
        assert_eq!(v["receipt"]["key_state"], "provisional");
        assert_eq!(
            v["receipt"]["owner_words"],
            crate::curator_mint::PROVISIONAL_WORDS
        );
        assert!(v["receipt"].get("amount_base_units").is_none());
        assert!(store.key_for_safe("dialectic", safe).is_some());
        // A second install mints nothing.
        let again = buy(
            &reqwest::Client::new(),
            &url,
            safe,
            8453,
            &signer,
            &store,
            1_763_700_001,
            ctx(),
            dir.path(),
        )
        .await;
        assert!(again.minted().is_none());
    }
}

#[cfg(test)]
mod residence_tests {
    use super::*;

    fn check(ticket: &str) -> crate::residence::Check {
        crate::residence::Check {
            code: crate::residence::NEEDED,
            link: format!("https://feed.dialectic.com/residence/{ticket}"),
            ticket: ticket.into(),
            expires_in_s: 900,
        }
    }

    /// A residence answer at the mint keeps its ticket; a minted key used it,
    /// so it is dropped; any other answer leaves it.
    #[tokio::test]
    async fn the_ticket_is_kept_then_dropped_once_a_key_is_minted() {
        use crate::curator_mint::{KeyState, Outcome, Receipt};
        let dir = tempfile::tempdir().unwrap();
        note_residence(dir.path(), &Outcome::Residence(check("rt_MINT2345"))).await;
        assert_eq!(
            crate::access_code::residence_ticket(dir.path()).as_deref(),
            Some("rt_MINT2345")
        );
        note_residence(dir.path(), &Outcome::FeatureNotEnabled).await;
        assert!(crate::access_code::residence_ticket(dir.path()).is_some());
        note_residence(
            dir.path(),
            &Outcome::Minted {
                receipt: Receipt {
                    key_id: "k1".into(),
                    last4: "abcd".into(),
                    expires_ns: 0,
                    safe: alloy::primitives::Address::repeat_byte(0x11),
                },
                key_state: KeyState::Confirmed,
            },
        )
        .await;
        assert_eq!(crate::access_code::residence_ticket(dir.path()), None);
    }
}
