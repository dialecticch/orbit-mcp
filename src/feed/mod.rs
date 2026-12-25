//! Curator data-feed consumer, implementing the data-feed spec v1. The spec's
//! published signing vectors are vendored at
//! `tests/fixtures/data-feed-vectors.json`.
//!
//! Read-class by construction: verifying a signature and caching a JSON
//! document moves no funds, so this compiles into the READ-ONLY build too. A
//! reporting-only Orbit can tell you your curator has blacklisted a position;
//! refusing to would be withholding safety information, not enforcing safety.
//!
//! Three properties carry the security story:
//!
//! 1. **Verify before trusting.** A payload whose signature does not recover
//!    the CONFIGURED curator key is discarded entirely — and the staleness
//!    clock keeps running. Garbage must never refresh freshness, or an
//!    attacker who can serve us bytes can keep us permanently "fresh".
//! 2. **Domain separation.** Position payloads and severity objects are
//!    signed under different domains, so the tiny fast-path object can never
//!    be replayed as a truncated position payload.
//! 3. **Silence is not consent.** A position in the rootfile that the feed
//!    omits is treated as `caution` immediately, escalating to stale-tier
//!    treatment once the absence outlasts `max_age_s`.

/// The curator's billing picture (`GET /v1/billing_status`), read-class.
pub mod billing;
/// The pollers' spread-out grids and the curator's 429.
pub mod cadence;
mod connect;
/// How a position without a withdrawable amount is left.
pub mod exit;
/// A refused feed is asked again less often.
pub mod hold;
/// Feed signer key rotation, anchored on the manifest key.
pub mod keys;

pub use cadence::{RateLimited, advance_past};
pub use connect::{
    check_now_http_client, curator_http_client, get_with_local_retry, http_client_15s,
    http_client_30s, is_transient_local_connect, local_connect_last_error, text_capped,
};

use std::{
    collections::BTreeMap,
    sync::{Arc, RwLock},
};

use alloy::primitives::{Address, Signature};
use serde::{Deserialize, Serialize};

/// The spec's severity enum. It lives HERE, not in `policy`, because it is
/// the feed's vocabulary — `policy` is write-gated, and a read-only Orbit must
/// still be able to tell you a position was blacklisted.
/// Ordered: `Normal < Caution < Exit < Blacklist`, so the overlap rule
/// (most-conservative-wins across governing feeds) is a plain `max`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Severity {
    Normal,
    Caution,
    Exit,
    Blacklist,
}

impl Severity {
    pub fn as_str(self) -> &'static str {
        match self {
            Severity::Normal => "normal",
            Severity::Caution => "caution",
            Severity::Exit => "exit",
            Severity::Blacklist => "blacklist",
        }
    }
}

#[cfg(feature = "write")]
impl From<Severity> for crate::policy::Severity {
    fn from(s: Severity) -> Self {
        match s {
            Severity::Normal => crate::policy::Severity::Normal,
            Severity::Caution => crate::policy::Severity::Caution,
            Severity::Exit => crate::policy::Severity::Exit,
            Severity::Blacklist => crate::policy::Severity::Blacklist,
        }
    }
}

pub const DOMAIN_POSITION: &str = "makina-data-feed/1/position";
/// Fast-path domain. A payload signed under the old
/// `makina-data-feed/1/severity` domain does NOT verify.
pub const DOMAIN_STATUS: &str = "makina-data-feed/1/status";
/// Major schema version we understand. A higher major ⇒ refuse the feed
/// (fail closed on semantics, open on extensions).
pub const SUPPORTED_SCHEMA_MAJOR: &str = "1";

/// JCS (RFC 8785) canonical form with `signature` removed — the exact bytes
/// the curator signed.
pub fn canonical(payload: &serde_json::Value) -> Option<String> {
    let mut p = payload.clone();
    p.as_object_mut()?.remove("signature");
    serde_jcs::to_string(&p).ok()
}

/// Recover the signer and compare with the configured curator key.
/// Returns `false` on ANY problem: malformed signature, absent field, bad
/// canonicalization. There is no partial credit.
pub fn verify(payload: &serde_json::Value, domain: &str, curator: Address) -> bool {
    recover(payload, domain) == Some(curator)
}

/// The address that signed `payload` under `domain`, or `None` on ANY
/// problem. Never a verdict on its own: the caller compares it with the keys
/// it trusts ([`keys::TrustedKeys::accepts`]).
pub fn recover(payload: &serde_json::Value, domain: &str) -> Option<Address> {
    let jcs = canonical(payload)?;
    let sig_hex = payload.get("signature").and_then(|v| v.as_str())?;
    let bytes = alloy::hex::decode(sig_hex.trim_start_matches("0x")).ok()?;
    let sig = Signature::try_from(bytes.as_slice()).ok()?;
    let message = format!("{domain}\n{jcs}");
    sig.recover_address_from_msg(message.as_bytes()).ok()
}

/// Whether `payload` is signed under `domain` by a key `trusted`
/// accepts at `now`.
pub fn verify_trusted(
    payload: &serde_json::Value,
    domain: &str,
    trusted: &keys::TrustedKeys,
    now: i64,
) -> bool {
    recover(payload, domain).is_some_and(|a| trusted.accepts(a, now))
}

// ── wire types ──────────────────────────────────────────────────────────────

/// The `apr` block. `total_bps` and `net_of_fees` are REQUIRED: without them
/// the number is absent, or ambiguous between gross and net. `methodology` is
/// OPTIONAL: it is only a label, and its absence must not drop a measured
/// number.
#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct Apr {
    pub total_bps: i64,
    #[serde(default)]
    pub base_bps: Option<i64>,
    #[serde(default)]
    pub reward_bps: Option<i64>,
    #[serde(default)]
    pub methodology: Option<String>,
    #[serde(default)]
    pub methodology_url: Option<String>,
    pub net_of_fees: bool,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
/// `currency` follows the `Liquidity.currency` rule: a curator emitting
/// `{"amount": …}` alone must not lose the whole TVL. An amount of unknown unit
/// is parsed and kept but gated at the consumer, never computed with. `amount`
/// itself stays required.
pub struct Amount {
    pub amount: String,
    #[serde(default)]
    pub currency: Option<String>,
}

/// Exactly the contract's capacity shape (`package-manifest-schema.md`
/// §"Typed core"): `deposit_open?` and NOTHING else, so an extra or missing
/// field never discards a `deposit_open` the curator did send.
#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct Capacity {
    /// `None` = the curator published capacity but no deposit signal —
    /// distinct from `PositionFeed.capacity == None` (no capacity at all).
    #[serde(default)]
    pub deposit_open: Option<bool>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct Liquidity {
    /// `None` (JSON null) = unknown; `Some("0")` = genuinely zero. The gate
    /// treats them oppositely — see `exit_capacity_raw`.
    #[serde(default)]
    pub exit_capacity_24h: Option<String>,
    /// A courtesy, not contract (`liquidity.exit_capacity_24h?` is the
    /// only defined sub-field) — so it may never be REQUIRED: a curator
    /// omitting it must not cost us the exit capacity it did send. The
    /// USD-reference gate treats absent as not-confirmed-USD (no data,
    /// not zero).
    #[serde(default)]
    pub currency: Option<String>,
}

/// The curator's signed trailing-window statistics of a
/// position's APR (`apr_stats`), shape
/// `{"methodology": "...", "windows": {"24h": {..}, "7d": {..}}}`. Served
/// only beside `apr`, on the pro tier; values are signed bps with the same
/// sign convention as `apr.total_bps`; each window's `as_of` is when the
/// curator computed it, separate from the position's `as_of`.
///
/// Advisory data only: it never feeds policy, and Orbit adds no thresholds
/// to it. The parser is tolerant: an absent or unreadable block is no data,
/// never an error; a window that does not read is left out with a note;
/// unknown fields are ignored. Bounded by [`APR_STATS_MAX_WINDOWS`] and
/// [`APR_STATS_MAX_TEXT`] so a curator cannot flood an agent's context.
#[derive(Debug, Clone, Default, Serialize, PartialEq)]
pub struct AprStats {
    /// How the curator computed the statistics, as the curator states it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub methodology: Option<String>,
    /// Window name (as the curator names it, e.g. `24h`, `7d`) → statistics.
    pub windows: BTreeMap<String, AprWindow>,
}

/// One complete trailing window of [`AprStats`] (the curator serves a
/// window complete or not at all; one missing a field is left out).
#[derive(Debug, Clone, Deserialize, Serialize, PartialEq)]
pub struct AprWindow {
    pub mean_bps: i64,
    pub p50_bps: i64,
    pub p25_bps: i64,
    pub p75_bps: i64,
    pub min_bps: i64,
    pub max_bps: i64,
    pub n_samples: u64,
    /// When the curator computed this window (RFC 3339).
    pub as_of: String,
}

/// At most this many windows are kept per position (the curator serves
/// two). Extra windows are left out with a note.
pub const APR_STATS_MAX_WINDOWS: usize = 6;
/// Longest window name, methodology or `as_of` kept, in characters.
pub const APR_STATS_MAX_TEXT: usize = 400;

/// Reads `apr_stats` tolerantly. `None` when absent, `null`, not an object,
/// or with no readable window. Notes say what was left out.
pub fn parse_apr_stats(
    raw: Option<&serde_json::Value>,
    notes: &mut Vec<String>,
) -> Option<AprStats> {
    let obj = match raw {
        None | Some(serde_json::Value::Null) => return None,
        Some(serde_json::Value::Object(o)) => o,
        Some(_) => {
            notes.push("apr_stats omitted (not an object)".into());
            return None;
        }
    };
    let clip = |t: &str| -> String { t.chars().take(APR_STATS_MAX_TEXT).collect() };
    let methodology = obj.get("methodology").and_then(|m| m.as_str()).map(clip);
    let mut windows = BTreeMap::new();
    let mut dropped = 0usize;
    match obj.get("windows") {
        Some(serde_json::Value::Object(ws)) => {
            for (name, v) in ws {
                if windows.len() >= APR_STATS_MAX_WINDOWS
                    || name.chars().count() > APR_STATS_MAX_TEXT
                {
                    dropped += 1;
                    continue;
                }
                match serde_json::from_value::<AprWindow>(v.clone()) {
                    Ok(mut w) => {
                        w.as_of = clip(&w.as_of);
                        windows.insert(name.clone(), w);
                    }
                    Err(_) => dropped += 1,
                }
            }
        }
        None | Some(serde_json::Value::Null) => {}
        Some(_) => dropped += 1,
    }
    if dropped > 0 {
        notes.push(format!(
            "apr_stats: {dropped} window(s) left out (incomplete or unreadable, or more than {APR_STATS_MAX_WINDOWS})"
        ));
    }
    if windows.is_empty() {
        return None;
    }
    Some(AprStats {
        methodology,
        windows,
    })
}

/// Deserializing a stored or test `PositionFeed`: the same tolerant read
/// (the serialized form is the curator's shape), so `apr_stats` can never
/// fail a position.
fn tolerant_apr_stats<'de, D: serde::Deserializer<'de>>(
    d: D,
) -> Result<Option<AprStats>, D::Error> {
    let v = serde_json::Value::deserialize(d)?;
    Ok(parse_apr_stats(Some(&v), &mut Vec::new()))
}

/// The warning when Orbit has not received a feed for longer
/// than expected. It measures when Orbit last received the feed, never the
/// curator's `as_of`, and names whose number the limit is: the package's
/// declared `max_age_s`, or Orbit's default. `declared`: `Some(true)` the
/// package declared it, `Some(false)` it declares none, `None` a caller that
/// applies Orbit's default without knowing the package's value (
/// then it claims nothing about the package). No trailing period, so callers
/// can add a label.
pub fn receipt_age_warning(age_s: u64, max_age_s: u64, declared: Option<bool>) -> String {
    let whose = match declared {
        Some(true) => "the package's declared max_age_s",
        Some(false) => "Orbit's default; the package declares none",
        None => "Orbit's default",
    };
    format!(
        "Orbit last received this feed {age_s}s ago (expected within {max_age_s}s, {whose}). \
         This measures when Orbit last received the feed, not the curator's `as_of`"
    )
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct RiskFactor {
    pub key: String,
    pub value: String,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct PositionFeed {
    pub schema_version: String,
    pub position_id: String,
    pub chain_id: u64,
    /// The source row's observed timestamp, or `None` (JSON `null`) when the
    /// curator does not know the data's vintage (a source outage, an
    /// override-only serve, or a garbage timestamp). Never the serving time.
    #[serde(default)]
    pub as_of: Option<String>,
    /// `true` ⇔ `as_of` is a real observed source timestamp; `false` ⇔ the age
    /// is unknown. NOT "within TTL": a swap-sum venue's legitimately-older but
    /// verified row is `fresh: true` with an old `as_of`, and must not be
    /// called stale on age alone. `None` = the curator does not emit the field.
    #[serde(default)]
    pub fresh: Option<bool>,
    pub ttl_s: u64,
    /// The machine-actionable state agents obey (`normal|caution|exit|
    /// blacklist`); curator overrides beat source. No dual-format leniency.
    pub risk_status: String,
    /// Optional fine-grained score (0–100), per-curator semantics — advisory
    /// only, never normalized across curators, never synthesized when absent.
    #[serde(default)]
    pub risk_score: Option<f64>,
    #[serde(default)]
    pub apr: Option<Apr>,
    /// The curator's signed APR statistics; advisory only.
    #[serde(
        default,
        deserialize_with = "tolerant_apr_stats",
        skip_serializing_if = "Option::is_none"
    )]
    pub apr_stats: Option<AprStats>,
    #[serde(default)]
    pub tvl: Option<Amount>,
    #[serde(default)]
    pub capacity: Option<Capacity>,
    #[serde(default)]
    pub liquidity: Option<Liquidity>,
    /// The withdrawal queue, for a vault that has one. Information only, see [`exit`].
    #[serde(
        default,
        deserialize_with = "exit::tolerant_exit_queue",
        skip_serializing_if = "Option::is_none"
    )]
    pub exit_queue: Option<exit::ExitQueue>,
    /// The coins a pool pays out, when it pays in its own mix. Information only.
    #[serde(
        default,
        deserialize_with = "exit::tolerant_exit_mix",
        skip_serializing_if = "Option::is_none"
    )]
    pub exit_mix: Option<exit::ExitMix>,
    /// What kind of leg this is, as the curator signs it (`debt`, `supply`, `collateral`). Any other
    /// word is an unknown kind, never an error.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub leg_kind: Option<String>,
    #[serde(default)]
    pub risk_factors: Vec<RiskFactor>,
    #[serde(default)]
    pub self_issued: bool,
}

#[derive(Debug, Clone, Deserialize)]
struct StatusObject {
    schema_version: String,
    position_id: String,
    chain_id: u64,
    risk_status: String,
    #[serde(default)]
    risk_score: Option<f64>,
}

#[derive(Debug, Deserialize)]
struct Envelope {
    #[serde(default)]
    positions: Vec<serde_json::Value>,
    #[serde(default)]
    status_states: Vec<serde_json::Value>,
    /// Signed feed key rotation statements (see [`keys`]). Trusted only
    /// once they verify against the installed manifest's curator key.
    /// Kept as a raw value so `null`, or anything that is not a list,
    /// reads as absent instead of failing the whole feed.
    #[serde(default)]
    key_rotations: serde_json::Value,
}

impl Envelope {
    /// The served rotation statements; empty unless `key_rotations` is a list.
    fn rotations(&self) -> &[serde_json::Value] {
        self.key_rotations
            .as_array()
            .map(Vec::as_slice)
            .unwrap_or(&[])
    }
}

/// Two-stage parse. CORE fields (the pinned schema's top-level
/// `required`: schema_version, position_id, chain_id, as_of, ttl_s,
/// risk_status) are load-bearing — a payload failing them is genuinely
/// malformed and the REAL serde error is returned (never a hardcoded
/// cause). ADVISORY objects (apr, tvl, capacity, liquidity, risk_factors,
/// risk_score) parse independently; a shape problem degrades that field to
/// an honest omission (same as the curator omitting it) with a recorded
/// note — it must never discard a core-valid position. `risk_status` and
/// policy live in core and are unaffected.
pub fn parse_position(raw: &serde_json::Value) -> Result<(PositionFeed, Vec<String>), String> {
    #[derive(Deserialize)]
    struct Core {
        schema_version: String,
        position_id: String,
        chain_id: u64,
        // Nullable, and absent-tolerant: a curator that cannot vouch for the
        // vintage must be able to SAY so without its whole item being thrown
        // away. `fresh` carries the same fact as a boolean.
        #[serde(default)]
        as_of: Option<String>,
        #[serde(default)]
        fresh: Option<bool>,
        ttl_s: u64,
        risk_status: String,
        #[serde(default)]
        self_issued: bool,
    }
    let core: Core = serde_json::from_value(raw.clone()).map_err(|e| e.to_string())?;
    let mut notes = Vec::new();
    fn advisory<T: serde::de::DeserializeOwned>(
        raw: &serde_json::Value,
        key: &str,
        notes: &mut Vec<String>,
    ) -> Option<T> {
        match raw.get(key) {
            None | Some(serde_json::Value::Null) => None,
            Some(v) => match serde_json::from_value(v.clone()) {
                Ok(t) => Some(t),
                Err(e) => {
                    notes.push(format!("{key} omitted (advisory shape did not parse: {e})"));
                    None
                }
            },
        }
    }
    let apr = advisory::<Apr>(raw, "apr", &mut notes);
    let apr_stats = parse_apr_stats(raw.get("apr_stats"), &mut notes);
    let tvl = advisory::<Amount>(raw, "tvl", &mut notes);
    let capacity = advisory::<Capacity>(raw, "capacity", &mut notes);
    let liquidity = advisory::<Liquidity>(raw, "liquidity", &mut notes);
    let exit_queue = exit::parse_exit_queue(raw.get("exit_queue"), &mut notes);
    let exit_mix = exit::parse_exit_mix(raw.get("exit_mix"), &mut notes);
    let leg_kind = advisory::<String>(raw, "leg_kind", &mut notes);
    let risk_factors =
        advisory::<Vec<RiskFactor>>(raw, "risk_factors", &mut notes).unwrap_or_default();
    let risk_score = advisory::<f64>(raw, "risk_score", &mut notes);
    // `extra` is the curator's free-form analytics block. It is inside the
    // signature, so it arrives verified, and is then dropped because
    // PositionFeed has no member for it. The drop is noted, never silent.
    if let Some(extra) = raw.get("extra").and_then(|e| e.as_object())
        && !extra.is_empty()
    {
        notes.push(format!(
            "extra omitted ({} field(s) verified by the signature but not surfaced — Orbit has \
             no consumer for free-form analytics yet; this is a product gap, not a parse failure)",
            extra.len()
        ));
    }
    Ok((
        PositionFeed {
            schema_version: core.schema_version,
            position_id: core.position_id,
            chain_id: core.chain_id,
            as_of: core.as_of,
            fresh: core.fresh,
            ttl_s: core.ttl_s,
            risk_status: core.risk_status,
            risk_score,
            apr,
            apr_stats,
            tvl,
            capacity,
            liquidity,
            exit_queue,
            exit_mix,
            leg_kind,
            risk_factors,
            self_issued: core.self_issued,
        },
        notes,
    ))
}

pub fn parse_severity(s: &str) -> Option<Severity> {
    match s {
        "normal" => Some(Severity::Normal),
        "caution" => Some(Severity::Caution),
        "exit" => Some(Severity::Exit),
        "blacklist" => Some(Severity::Blacklist),
        _ => None,
    }
}

// ── cache ───────────────────────────────────────────────────────────────────

#[derive(Debug, Clone, Default)]
pub struct MachineFeed {
    /// position_id → last verified payload.
    pub positions: BTreeMap<String, PositionFeed>,
    /// The curator AUTHORITATIVELY does not serve this package (404 /
    /// `unknown_package`) and never has. The manifest points at a feed that
    /// does not exist — degrade to feed-less rather than letting a feed that
    /// serves nothing govern (and permanently stale) the package's
    /// positions. Set only while `last_success_unix` is None: once real data
    /// has arrived, a later 404 keeps the staleness clock running, because
    /// "the feed went away" must stay conservative (silence is not consent).
    pub feed_absent: Option<String>,
    /// Last time the endpoint answered with a PARSEABLE
    /// envelope at all — distinct from `last_success_unix`, which advances
    /// ONLY when ≥1 verified USABLE position arrived. A fresh contact with
    /// zero coverage must never look like fresh data.
    pub last_contact_unix: Option<i64>,
    /// Last risk_status seen on the FAST path, which may be newer than the
    /// full payload above. A blacklist must not wait five minutes for the
    /// slow poll.
    pub severities: BTreeMap<String, Severity>,
    /// Latest advisory risk_score per position (0–100, per-curator scale) —
    /// informational only, absent when the curator serves none.
    pub risk_scores: BTreeMap<String, f64>,
    /// Unix time of the last successful, signature-verified fetch. `None` =
    /// we have never had one, so we have no coverage claim at all.
    pub last_success_unix: Option<i64>,
    /// position_id → when we FIRST saw a verified response omit it (SPEC §7.2).
    /// Only positions from a full response are tracked: one known from the
    /// status poll alone has no entry here.
    pub first_absence_unix: BTreeMap<String, i64>,
    /// Set when the curator serves a schema major we do not understand.
    pub refused_schema: Option<String>,
    /// Set on HTTP 402: the subscription lapsed. A DISTINCT failure class
    /// from transport errors — surfaced never-silently (derived-state
    /// warnings + market context) with the resume-payment remediation, while
    /// the staleness clock does the policy work (no new increases; exits
    /// never blocked). Cleared by the next successful verified fetch.
    pub lapsed: Option<LapseInfo>,
    pub last_error: Option<String>,
    /// Rows that arrived in the last verified response and were not kept, one
    /// sentence each: a bad signature, a core-contract parse failure, an
    /// unsupported schema major, or a chain outside this Safe's scope.
    pub discarded: Vec<String>,
    /// The last time a full or fast-path response carried a row whose
    /// signature or core contract failed verification (the row was dropped).
    /// A removed package's "no verified data" status records it, so a curator
    /// answer that failed verification is never mistaken for Orbit's own
    /// no-data default.
    pub last_verification_failure_unix: Option<i64>,
    /// The curator's last "too many requests" (HTTP 429) answer,
    /// until this package's poller reads it and waits. Never a refusal: no
    /// hold, no lapse.
    pub rate_limited: Option<RateLimited>,
}

#[derive(Debug, Clone, Serialize)]
pub struct LapseInfo {
    pub package: String,
    pub since: Option<String>,
}

impl LapseInfo {
    /// The cause alone, for a deny that says its own effect and remedy. Nothing
    /// from the 402 body is repeated as it came; see [`refusal_cause`].
    pub fn cause(&self, package_id: &str) -> String {
        refusal_cause(package_id, self.since.as_deref())
    }

    /// The one warning for a feed the curator refused with
    /// HTTP 402. It states the fact and sends the reader to billing; a 402
    /// alone never says a payment is owed (billing may already be current).
    pub fn warning(&self) -> String {
        // The same fixed wording as the policy verdict's cause.
        format!(
            "{} — read get_billing_status for what the plan needs; its positions go feed-stale \
             (no new increases; exits are never blocked)",
            refusal_cause(&self.package, self.since.as_deref())
        )
    }
}

impl MachineFeed {
    pub fn age_s(&self, now: i64) -> Option<u64> {
        self.last_success_unix.map(|t| (now - t).max(0) as u64)
    }

    /// Age of the last endpoint CONTACT (any parsed envelope) — pairs with
    /// `age_s` (last USABLE data) so the distinction is legible downstream.
    pub fn contact_age_s(&self, now: i64) -> Option<u64> {
        self.last_contact_unix.map(|t| (now - t).max(0) as u64)
    }

    /// The severity for one position: the fast-path value wins when present.
    /// An absent position is `caution` — silence is not consent. One the last
    /// full response left out is at least `caution`; a stricter last status
    /// stands.
    pub fn severity_for(&self, position_id: &str) -> Severity {
        let last = self.last_severity_for(position_id);
        if self.first_absence_unix.contains_key(position_id) {
            return last.max(Severity::Caution);
        }
        last
    }

    /// The last status served for a position, whether or not the feed still
    /// covers it.
    pub(crate) fn last_severity_for(&self, position_id: &str) -> Severity {
        if let Some(s) = self.severities.get(position_id) {
            return *s;
        }
        match self.positions.get(position_id) {
            Some(p) => parse_severity(&p.risk_status).unwrap_or(Severity::Caution),
            None if self.last_success_unix.is_some() => Severity::Caution,
            // Never fetched anything: staleness handles it, not severity.
            None => Severity::Normal,
        }
    }
}

/// Cache keyed `(machine, package_id)`. Every consumer resolves a
/// position through the provenance map to ITS governing packages' feeds —
/// curator A's data binds only the positions A governs.
#[derive(Clone, Default)]
pub struct FeedCache(
    Arc<RwLock<BTreeMap<(String, String), MachineFeed>>>,
    /// Feeds whose requests are held after a refusal.
    hold::FeedHolds,
    /// Accepted feed key rotations.
    keys::FeedKeys,
    /// The status offsets this process's pollers hold.
    cadence::Slots,
);

impl FeedCache {
    // Every accessor recovers a poisoned lock: the cache holds plain data, so a
    // panic elsewhere cannot leave it half-written in a way a reader must not
    // see.
    pub fn new() -> Self {
        Self::default()
    }

    /// A cache whose feed holds persist at `holds`.
    pub fn with_holds(holds: hold::FeedHolds) -> Self {
        Self(
            Arc::default(),
            holds,
            keys::FeedKeys::default(),
            cadence::Slots::default(),
        )
    }

    /// The same cache, with feed key rotations kept in `keys`.
    pub fn with_keys(self, keys: keys::FeedKeys) -> Self {
        Self(self.0, self.1, keys, self.3)
    }

    /// The accepted feed key rotations.
    pub fn keys(&self) -> &keys::FeedKeys {
        &self.2
    }

    /// The feeds whose requests are held after a refusal.
    /// The status offsets this process's pollers hold.
    pub fn slots(&self) -> &cadence::Slots {
        &self.3
    }

    pub fn holds(&self) -> &hold::FeedHolds {
        &self.1
    }

    pub fn get(&self, machine: &str, package_id: &str) -> Option<MachineFeed> {
        self.0
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(&(machine.to_string(), package_id.to_string()))
            .cloned()
    }

    /// All feed entries for one machine: `(package_id, feed)`.
    pub fn machine_feeds(&self, machine: &str) -> Vec<(String, MachineFeed)> {
        self.0
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .iter()
            .filter(|((m, _), _)| m == machine)
            .map(|((_, p), f)| (p.clone(), f.clone()))
            .collect()
    }

    pub fn snapshot(&self) -> BTreeMap<(String, String), MachineFeed> {
        self.0
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    /// The (machine, package) of every cached feed, without cloning the feeds.
    pub fn feed_keys(&self) -> Vec<(String, String)> {
        self.0
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .keys()
            .cloned()
            .collect()
    }

    /// Drop one package's cached feed (uninstall).
    pub fn remove(&self, machine: &str, package_id: &str) {
        self.0
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(&(machine.to_string(), package_id.to_string()));
        self.1.forget(machine, package_id);
    }

    fn with_mut<R>(
        &self,
        machine: &str,
        package_id: &str,
        f: impl FnOnce(&mut MachineFeed) -> R,
    ) -> R {
        let mut guard = self
            .0
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        f(guard
            .entry((machine.to_string(), package_id.to_string()))
            .or_default())
    }

    /// The recorded 429, if it still applies for a poller that woke at
    /// `woke_unix`. It is taken either way: one that no longer applies is
    /// dropped.
    pub fn take_rate_limited(
        &self,
        machine: &str,
        package_id: &str,
        woke_unix: i64,
        now_unix: i64,
    ) -> Option<RateLimited> {
        self.0
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get_mut(&(machine.to_string(), package_id.to_string()))
            .and_then(|f| f.rate_limited.take())
            .filter(|r| r.applies(woke_unix, now_unix))
    }

    /// Test/E2E seam: install a verified LEGACY feed directly.
    /// Test/E2E seam: install a verified feed for one package.
    pub fn insert_package_for_test(&self, machine: &str, package_id: &str, feed: MachineFeed) {
        self.0
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert((machine.to_string(), package_id.to_string()), feed);
    }
}

// ── package-scoped policy sources ──────────────────────────────────────

/// Shared, hot-swappable provenance handle: machine → per-position governors.
/// Rebuilt on startup, refresh_state, and package install/remove.
pub type SharedProvenance = Arc<RwLock<crate::packages::provenance::ProvenanceMap>>;

/// The package-aware severity/staleness source: resolves every question
/// through the provenance map to the governing packages' feeds and merges
/// MOST-CONSERVATIVE-WINS. A position with no governing package has no feed
/// opinion at all — only a package that DECLARES a position may vote on it.
#[derive(Clone)]
pub struct ScopedFeedSources {
    pub cache: FeedCache,
    pub provenance: SharedProvenance,
}

impl ScopedFeedSources {
    pub fn new(cache: FeedCache, provenance: SharedProvenance) -> Self {
        Self { cache, provenance }
    }

    /// Consumed by the `StalenessSource`/`SeveritySource` impls below, which
    /// are `#[cfg(feature = "write")]` — so the read-only build genuinely has
    /// no caller. Allowed explicitly rather than left as a silent warning.
    #[cfg_attr(not(feature = "write"), allow(dead_code))]
    fn scope(
        &self,
        machine: &str,
        position_id: Option<&str>,
    ) -> crate::packages::provenance::FeedScope {
        use crate::packages::provenance::FeedScope;
        let guard = self.provenance.read().unwrap();
        match guard.get(machine) {
            Some(p) => match p.scope(position_id) {
                // Drop governors whose feed the curator authoritatively does
                // not serve (and never did): a feed that serves nothing must
                // not govern anything.
                FeedScope::Governed { feed_packages } => {
                    let live: Vec<String> = feed_packages
                        .into_iter()
                        .filter(|pkg| {
                            self.cache
                                .get(machine, pkg)
                                .is_none_or(|f| f.feed_absent.is_none())
                        })
                        .collect();
                    if live.is_empty() {
                        FeedScope::ContentOnlyGoverned
                    } else {
                        FeedScope::Governed {
                            feed_packages: live,
                        }
                    }
                }
                other => other,
            },
            // No provenance entry at all ⇒ machine predates packages and has
            // no feed: existing no-feed behavior.
            None => crate::packages::provenance::FeedScope::Ungoverned,
        }
    }

    /// Most-conservative age across the governing feeds: the OLDEST wins, and
    /// a governing feed that never fetched wins outright (`None` = no data).
    #[cfg_attr(not(feature = "write"), allow(dead_code))]
    fn merged_age(&self, machine: &str, feed_packages: &[String], now: i64) -> Option<u64> {
        let mut worst: Option<u64> = None;
        for pkg in feed_packages {
            // `?` short-circuits the whole merge: a governing feed with no data
            // EVER makes the merged age unknown, which then reads as
            // maximally stale. Do not soften this to `unwrap_or(0)`.
            let a = self.cache.get(machine, pkg).and_then(|f| f.age_s(now))?;
            worst = Some(worst.map_or(a, |w: u64| w.max(a)));
        }
        worst
    }
}

#[cfg(feature = "write")]
impl crate::policy::StalenessSource for ScopedFeedSources {
    fn feed_age_s(&self, machine: &str) -> Option<u64> {
        self.feed_view(machine, None).age_s
    }

    fn feed_view(&self, machine: &str, position_id: Option<&str>) -> crate::policy::FeedView {
        use crate::packages::provenance::FeedScope;
        let now = chrono::Utc::now().timestamp();
        match self.scope(machine, position_id) {
            FeedScope::Governed { feed_packages } => crate::policy::FeedView {
                age_s: self.merged_age(machine, &feed_packages, now),
                expects_feed: true,
                governed: true,
            },
            // Content-only governance: staleness comes from the on-chain
            // oracle routes (their own thresholds) — a curator feed must NOT
            // be demanded even under `require_market_data`.
            FeedScope::ContentOnlyGoverned => crate::policy::FeedView {
                age_s: None,
                expects_feed: false,
                governed: false,
            },
            // Ungoverned: existing no-feed semantics, scoped to just
            // these positions (require_market_data still bites).
            FeedScope::Ungoverned => crate::policy::FeedView {
                age_s: None,
                expects_feed: true,
                governed: false,
            },
        }
    }
}

#[cfg(feature = "write")]
impl crate::policy::SeveritySource for ScopedFeedSources {
    fn severity(&self, machine: &str, position_id: Option<&str>) -> crate::policy::Severity {
        self.severity_resolution(machine, position_id).level()
    }

    /// The 402 lapse of a feed governing this position, in its one
    /// warning sentence (it names the package and points to billing).
    fn feed_refusal(&self, machine: &str, position_id: Option<&str>) -> Option<String> {
        use crate::packages::provenance::FeedScope;
        let FeedScope::Governed { feed_packages } = self.scope(machine, position_id) else {
            return None;
        };
        feed_packages.iter().find_map(|pkg| {
            self.cache
                .get(machine, pkg)
                .and_then(|f| f.lapsed)
                .map(|l| l.cause(pkg))
        })
    }

    /// Distinguishes a curator-flagged caution from a no-verified-data
    /// fail-closed. A governed position whose governing feeds have NO verified
    /// cache entry (empty cache after a restart or in the one-shot CLI, feed
    /// down, subscription lapsed) is `NoVerifiedData`, not a curator signal.
    /// The fail-closed LEVEL is still Caution.
    fn severity_resolution(
        &self,
        machine: &str,
        position_id: Option<&str>,
    ) -> crate::policy::SeverityResolution {
        let live = self.live_severity_resolution(machine, position_id);
        // A removed package's last status holds until its own feed speaks
        // again, or the feed of a current package declaring the same leaf does.
        let Some(pid) = position_id else {
            return live;
        };
        let (claims, unreadable) = {
            let guard = self.provenance.read().unwrap_or_else(|e| e.into_inner());
            guard.get(machine).map_or((Vec::new(), None), |p| {
                (
                    p.retained.get(pid).cloned().unwrap_or_default(),
                    p.records_unreadable.clone(),
                )
            })
        };
        crate::packages::retired::merge_retained(live, &claims, unreadable.as_deref(), |c| {
            crate::packages::retired::lifted(c, pid, |pkg| self.cache.get(machine, pkg))
        })
    }
}

#[cfg(feature = "write")]
impl ScopedFeedSources {
    fn live_severity_resolution(
        &self,
        machine: &str,
        position_id: Option<&str>,
    ) -> crate::policy::SeverityResolution {
        use crate::policy::SeverityResolution as R;
        let Some(pid) = position_id else {
            return R::Ungoverned;
        };
        use crate::packages::provenance::FeedScope;
        match self.scope(machine, Some(pid)) {
            FeedScope::Governed { feed_packages } => {
                let mut worst: Option<Severity> = None; // a status the curator served
                let mut silent = false; // a current feed omits the position
                let mut any_verified = false;
                let mut missing: Vec<&str> = Vec::new();
                let by_design = |pkg: &str| {
                    let guard = self.provenance.read().unwrap_or_else(|e| e.into_inner());
                    guard
                        .get(machine)
                        .is_some_and(|p| p.declares_no_market_data(pid, pkg))
                };
                for pkg in &feed_packages {
                    match self.cache.get(machine, pkg) {
                        // A verified payload / status exists for this position.
                        Some(f)
                            if f.severities.contains_key(pid) || f.positions.contains_key(pid) =>
                        {
                            any_verified = true;
                            // A position the last full response left out is
                            // silent; its last status binds only when stricter.
                            let s = f.last_severity_for(pid);
                            worst = Some(worst.map_or(s, |w| w.max(s)));
                            if f.first_absence_unix.contains_key(pid) && !by_design(pkg) {
                                silent = true;
                            }
                        }
                        // A feed we have heard from that OMITS this position is
                        // a verified "silence is not consent" caution — the
                        // curator is serving but not this position — unless the
                        // package declares no curator data for it.
                        Some(f) if f.last_success_unix.is_some() => {
                            any_verified = true;
                            if !by_design(pkg) {
                                silent = true;
                            }
                        }
                        // No verified data from this governing feed at all.
                        _ => missing.push(pkg.as_str()),
                    }
                }
                let resolved = if any_verified {
                    match worst {
                        // Silence binds as caution unless a served status is at
                        // least as strict.
                        _ if silent && worst.is_none_or(|w| w < Severity::Caution) => {
                            Some(R::NotCovered)
                        }
                        Some(w) => Some(R::Curator(w.into())),
                        // Nothing served and nothing silent that binds: only
                        // packages that declare no data for it. Normal only
                        // when EVERY governing feed is verified; a governing
                        // feed with no verified data keeps the fail-closed
                        // default below.
                        None if missing.is_empty() => {
                            Some(R::Curator(crate::policy::Severity::Normal))
                        }
                        None => None,
                    }
                } else {
                    None
                };
                if let Some(r) = resolved {
                    r
                } else {
                    let mut poll_errors = Vec::new();
                    for pkg in &missing {
                        if let Some(e) = self
                            .cache
                            .get(machine, pkg)
                            .and_then(|f| f.last_error.clone())
                        {
                            poll_errors.push(format!("{pkg}: {}", crate::redact::no_urls(&e)));
                        }
                    }
                    let reason = if poll_errors.is_empty() {
                        format!(
                            "no verified curator payload for `{pid}` yet from its governing \
                             feed(s) [{}] — this process has never successfully polled (empty \
                             in-memory cache: just-started, one-shot CLI, or no credential). \
                             This is Orbit age clock (now − last_success), not a claim the \
                             curator is down",
                            missing.join(", ")
                        )
                    } else {
                        format!(
                            "no verified curator payload for `{pid}` yet from its governing \
                             feed(s) [{}] — Orbit poll failed: {}",
                            missing.join(", "),
                            poll_errors.join("; ")
                        )
                    };
                    R::NoVerifiedData { reason }
                }
            }
            _ => R::Ungoverned,
        }
    }
}

// ── fetching ────────────────────────────────────────────────────────────────

/// Classify subscription-class HTTP failures on a feed endpoint. 402 =
/// subscription lapsed (typed, never-silent, staleness does the policy work
/// — NOT an infra failure, so no retry/failover). 401 = bad/missing API key:
/// a CONFIGURATION error, distinct from a lapse. Anything else is not ours.
fn subscription_failure(
    machine: &str,
    package_id: &str,
    status: u16,
    body: &serde_json::Value,
    cache: &FeedCache,
    key_withheld: Option<&str>,
) -> Option<crate::Error> {
    match status {
        402 => {
            // Nothing from the 402 body is kept as it came: the
            // package is the local one that was asked for, and `since` only
            // a checked date.
            let pkg = package_id.to_string();
            let since = body
                .get("since")
                .and_then(|v| v.as_str())
                .and_then(checked_date);
            cache.with_mut(machine, package_id, |f| {
                f.lapsed = Some(LapseInfo {
                    package: pkg.clone(),
                    since: since.clone(),
                });
                f.last_error = Some(refused_note(since.as_deref()));
            });
            Some(crate::Error::SubscriptionLapsed {
                package_id: pkg,
                since,
            })
        }
        // A key is stored but the gate kept it from this feed, so the
        // 401 says nothing about that key. Say what happened, plainly, with
        // the next step.
        401 if key_withheld.is_some() => {
            let notice = key_withheld.unwrap_or_default().to_string();
            cache.with_mut(machine, package_id, |f| {
                f.last_error = Some(notice.clone());
            });
            Some(crate::Error::Config(notice))
        }
        401 => {
            cache.with_mut(machine, package_id, |f| {
                f.last_error =
                    Some("feed API key rejected (HTTP 401) — configuration error".into());
            });
            Some(crate::Error::Config(format!(
                "feed API key rejected (HTTP 401) for package {package_id} — configuration \
                 error (bad or missing key: set it via install_package api_key or \
                 [safes.<m>.data_feed] api_key); this is NOT a subscription lapse"
            )))
        }
        _ => None,
    }
}

/// 403 `access_code_required` on a keyed feed read. Recorded as
/// the feed's last error in plain words, and returned as a config error (the
/// a step for the user, not an infrastructure failure to retry around).
fn access_code_failure(machine: &str, package_id: &str, cache: &FeedCache) -> crate::Error {
    cache.with_mut(machine, package_id, |f| {
        f.last_error = Some(crate::access_code::DATA_REQUIRED.into());
    });
    crate::Error::Config(crate::access_code::DATA_REQUIRED.into())
}

/// The refusal's cause in fixed words. The package is the
/// local, installed package that was asked for (the 402 body's own name is
/// ignored), and `since` appears only as a checked date, written out again.
pub fn refusal_cause(package_id: &str, since: Option<&str>) -> String {
    let since = since.and_then(checked_date);
    format!(
        "the curator's feed refused access for package {package_id}{} (HTTP 402)",
        since.map(|d| format!(" since {d}")).unwrap_or_default()
    )
}

/// An RFC 3339 date or date-time as `YYYY-MM-DD`, or nothing.
fn checked_date(raw: &str) -> Option<String> {
    let raw = raw.trim();
    if raw.len() > 40 {
        return None;
    }
    chrono::NaiveDate::parse_from_str(raw, "%Y-%m-%d")
        .ok()
        .or_else(|| {
            chrono::DateTime::parse_from_rfc3339(raw)
                .ok()
                .map(|d| d.date_naive())
        })
        .map(|d| d.format("%Y-%m-%d").to_string())
}

/// The cache's `last_error` for a feed the curator refused with HTTP 402.
fn refused_note(since: Option<&str>) -> String {
    format!(
        "the curator's feed refused access{} (HTTP 402) — read get_billing_status for what the plan needs",
        since
            .and_then(checked_date)
            .map(|s| format!(" since {s}"))
            .unwrap_or_default()
    )
}

/// The answer for a feed request that a hold kept back. Nothing went
/// out; the cache keeps saying why (a restarted process gets its lapse mark
/// back from the persisted hold), and the error is the same kind the refusal
/// itself produced, so callers treat it alike.
fn held_error(
    machine: &str,
    package_id: &str,
    cache: &FeedCache,
    held: &hold::FeedHold,
) -> crate::Error {
    let next = chrono::DateTime::from_timestamp(held.next_try_unix, 0)
        .map(|t| t.to_rfc3339())
        .unwrap_or_default();
    match held.reason {
        hold::HoldReason::FeedRefused => {
            // The local package and a checked date, whatever the
            // hold file says.
            let lapse = LapseInfo {
                package: package_id.to_string(),
                since: held.refused_since.as_deref().and_then(checked_date),
            };
            cache.with_mut(machine, package_id, |f| {
                if f.lapsed.is_none() {
                    f.lapsed = Some(lapse.clone());
                }
                if f.last_error.is_none() {
                    f.last_error = Some(refused_note(lapse.since.as_deref()));
                }
            });
            tracing::debug!(safe = %machine, package = %package_id, next_try = %next, "feed request held: the curator refused access");
            crate::Error::SubscriptionLapsed {
                package_id: lapse.package,
                since: lapse.since,
            }
        }
        // Its own words, whatever this process last saw.
        hold::HoldReason::AccessCodeNeeded => {
            cache.with_mut(machine, package_id, |f| {
                f.last_error = Some(crate::access_code::DATA_REQUIRED.into());
            });
            tracing::debug!(safe = %machine, package = %package_id, next_try = %next, "feed request held: the key needs an access code");
            // Never "a new key": buying another key changes nothing.
            crate::Error::Config(format!(
                "{} The next feed request waits until {next}.",
                crate::access_code::DATA_REQUIRED
            ))
        }
        hold::HoldReason::KeyNotAccepted => {
            // The refusal's own words when this process saw it (they tell a
            // rejected key from one the gate never sent); a generic line
            // after a restart.
            let said = cache.get(machine, package_id).and_then(|f| f.last_error);
            let note = format!(
                "{}; the next feed request waits until {next}, or until a new key is saved",
                said.as_deref().unwrap_or(
                    "the curator's feed refused the request (HTTP 401) — configuration error"
                )
            );
            if said.is_none() {
                cache.with_mut(machine, package_id, |f| {
                    f.last_error = Some(note.clone());
                });
            }
            tracing::debug!(safe = %machine, package = %package_id, next_try = %next, "feed request held: the key was not accepted");
            crate::Error::Config(note)
        }
    }
}

#[derive(Debug, Clone)]
pub struct FeedClient {
    http: reqwest::Client,
    pub endpoint: String,
    pub curator: Address,
    pub chain_id: u64,
    /// Which package's feed this client polls; cache entries land under
    /// `(machine, package_id)`. Defaults to the implicit legacy package.
    pub package_id: String,
    /// Per-subscriber key (rate-limiting/attribution; payment status
    /// differentiates access), with the origin it may go to. Sent as
    /// `Authorization: Bearer` only through the shared gate
    /// ([`crate::key_scope`]): to that origin, never in cleartext.
    pub api_key: Option<crate::key_scope::ScopedKey>,
    /// What to say when `api_key` is held but the gate keeps it from a
    /// request (issued for a different address) and the feed answers 401:
    /// the plain refusal with its next step. The caller knows the curator
    /// and Safe, so it supplies the words.
    pub key_withheld_notice: Option<String>,
    /// The installed manifest's curator, which alone may rotate this
    /// feed's key. `None` (the legacy `[data_feed]` path): only `curator`
    /// verifies.
    pub anchor: Option<keys::Anchor>,
}

impl FeedClient {
    /// Package-scoped client: same verification, its own cache slot + key.
    pub fn for_package(
        endpoint: &str,
        curator: Address,
        chain_id: u64,
        package_id: &str,
        api_key: Option<crate::key_scope::ScopedKey>,
    ) -> Self {
        Self {
            http: curator_http_client(),
            endpoint: endpoint.trim_end_matches('/').to_string(),
            curator,
            chain_id,
            package_id: package_id.to_string(),
            api_key,
            key_withheld_notice: None,
            anchor: None,
        }
    }

    /// Accept the statements a response served, then the keys this
    /// feed trusts now: the declared key plus what the manifest key endorsed.
    pub fn trusted_keys(
        &self,
        cache: &FeedCache,
        served: &[serde_json::Value],
    ) -> keys::TrustedKeys {
        match &self.anchor {
            None => keys::TrustedKeys::declared_only(self.curator),
            Some(anchor) => {
                cache.keys().ingest(anchor, served);
                cache.keys().trusted(anchor, self.curator)
            }
        }
    }

    /// The notice for a 401 on `url` when a key is held but the gate did not
    /// send it there; `None` when a key went out, or none is held.
    fn withheld_notice(&self, url: &str) -> Option<&str> {
        let key = self.api_key.as_ref()?;
        let sent =
            crate::key_scope::wire_bearer(url, crate::key_scope::bearer_for(url, key)).is_some();
        if sent {
            return None;
        }
        self.key_withheld_notice.as_deref()
    }

    /// The curator serves PER PACKAGE and returns 400 without a `package`
    /// query param (the 400 fires before auth). `machine` stays as the
    /// subscriber identity. Legacy (pre-package) feeds keep machine-only.
    fn query(&self, machine: &str) -> String {
        format!("package={}&machine={machine}", url_encode(&self.package_id))
    }

    fn get_req(&self, url: &str) -> reqwest::RequestBuilder {
        crate::key_scope::authorize(self.http.get(url), url, self.api_key.as_ref())
    }

    /// A short fingerprint of the key this client sends (never the key).
    pub fn credential(&self) -> String {
        hold::fingerprint(self.api_key.as_ref())
    }

    /// The hold that keeps this client's next feed request back at
    /// `now`, if any. A hold made for another key is lifted.
    pub fn held(&self, machine: &str, cache: &FeedCache, now: i64) -> Option<hold::FeedHold> {
        cache
            .holds()
            .blocking(machine, &self.package_id, &self.credential(), now)
    }

    /// A 429 is the curator asking for fewer requests. Its wait
    /// (Retry-After, when named) is kept for the poller; it is never a
    /// refusal, so it records no hold and no lapse.
    fn note_rate_limited(&self, machine: &str, cache: &FeedCache, resp: &reqwest::Response) {
        if resp.status().as_u16() != 429 {
            return;
        }
        let now = chrono::Utc::now().timestamp();
        let retry_after_s = cadence::retry_after_s(resp.headers(), now);
        cache.with_mut(machine, &self.package_id, |f| {
            f.rate_limited = Some(RateLimited {
                at_unix: now,
                retry_after_s,
            });
        });
    }

    /// Full feed. Verified payloads replace the cache; the staleness clock is
    /// advanced ONLY when at least one payload verified.
    pub async fn poll_feed(&self, machine: &str, cache: &FeedCache) -> crate::Result<usize> {
        // A feed the curator refused is not asked again before its
        // hold ends. Every feed request path comes through here.
        if let Some(held) = self.held(machine, cache, chrono::Utc::now().timestamp()) {
            return Err(held_error(machine, &self.package_id, cache, &held));
        }
        // The discard list describes THE LATEST response, so it is emptied
        // before this attempt: a poll that never reaches the rows must not
        // leave the previous response's list standing.
        cache.with_mut(machine, &self.package_id, |f| f.discarded.clear());
        let url = format!("{}/v1/feed?{}", self.endpoint, self.query(machine));
        let resp = match connect::get_with_local_retry(|| self.get_req(&url)).await {
            Ok(r) => r,
            Err(e) => {
                let last = local_connect_last_error(&e);
                cache.with_mut(machine, &self.package_id, |f| {
                    f.last_error = Some(last.clone());
                });
                return Err(crate::Error::Rpc(last));
            }
        };
        let http_status = resp.status().as_u16();
        if http_status == 402 || http_status == 401 {
            let body: serde_json::Value = resp.json().await.unwrap_or_default();
            let err = subscription_failure(
                machine,
                &self.package_id,
                http_status,
                &body,
                cache,
                self.withheld_notice(&url),
            )
            .expect("402/401 classified");
            // Hold this feed's requests; /v1/status keeps its cadence.
            let (reason, refused) = match &err {
                crate::Error::SubscriptionLapsed { package_id, since } => (
                    hold::HoldReason::FeedRefused,
                    Some((package_id.clone(), since.clone())),
                ),
                _ => (hold::HoldReason::KeyNotAccepted, None),
            };
            cache.holds().refused(
                machine,
                &self.package_id,
                reason,
                &self.credential(),
                chrono::Utc::now().timestamp(),
                refused,
            );
            return Err(err);
        }
        self.note_rate_limited(machine, cache, &resp);
        if !resp.status().is_success() {
            let code = resp.status();
            let body = resp.text().await.unwrap_or_default();
            // A key that needs an access code is its own plain
            // state, never a bad key or a lapse. It backs off exactly as a
            // refused key does; /v1/status keeps its cadence.
            if crate::access_code::is_data_required(http_status, &body) {
                let err = access_code_failure(machine, &self.package_id, cache);
                cache.holds().refused(
                    machine,
                    &self.package_id,
                    hold::HoldReason::AccessCodeNeeded,
                    &self.credential(),
                    chrono::Utc::now().timestamp(),
                    None,
                );
                return Err(err);
            }
            let unserved =
                http_status == 404 || (http_status != 429 && body.contains("unknown_package"));
            cache.with_mut(machine, &self.package_id, |f| {
                f.last_error = Some(format!("http {code}"));
                if unserved && f.last_success_unix.is_none() {
                    f.feed_absent = Some(format!(
                        "the curator does not serve this package's feed (http {code}) and never has — treating the package as feed-less: its positions are governed by their on-chain oracle routes, not by a curator feed. If the manifest should carry a feed, the curator must re-emit it"
                    ));
                }
            });
            return Err(crate::Error::Rpc(format!("data feed http {code}")));
        }
        // The curator answered normally; any hold is over.
        cache.holds().answered(machine, &self.package_id);
        // And so is any request to slow down.
        cache.with_mut(machine, &self.package_id, |f| f.rate_limited = None);
        let env: Envelope = match resp.json().await {
            Ok(env) => env,
            Err(e) => {
                // An answer Orbit could not read is not "no data".
                let now = chrono::Utc::now().timestamp();
                cache.with_mut(machine, &self.package_id, |f| {
                    f.last_verification_failure_unix = Some(now);
                });
                return Err(crate::Error::Rpc(format!("feed json: {e}")));
            }
        };

        let trusted = self.trusted_keys(cache, env.rotations());
        let at = chrono::Utc::now().timestamp();
        let mut verified: BTreeMap<String, PositionFeed> = BTreeMap::new();
        let mut refused_schema = None;
        let mut discarded: Vec<String> = Vec::new();
        let arrived = env.positions.len();
        // A response is a Vec with no length bound, so the report needs one:
        // a warning a person cannot read is not a report.
        fn capped(all: &[String]) -> Vec<String> {
            const SHOWN: usize = 20;
            if all.len() <= SHOWN {
                return all.to_vec();
            }
            let mut out: Vec<String> = all[..SHOWN].to_vec();
            out.push(format!("and {} more", all.len() - SHOWN));
            out
        }
        // The id a row CLAIMS, for a row we are about to refuse. Unverified by
        // definition — it is reported as a label to find the row by, never as
        // a fact about a position.
        // This label comes off a row we are refusing, so it is attacker-shaped
        // input: bounded, and stripped of anything that could restructure the
        // sentence it lands in.
        let claimed = |raw: &serde_json::Value| {
            raw.get("position_id")
                .and_then(|v| v.as_str())
                .map(|v| {
                    let safe: String = v
                        .chars()
                        .filter(|c| !c.is_control() && *c != '`')
                        .take(64)
                        .collect();
                    format!("`{safe}` (claimed, unverified)")
                })
                .unwrap_or_else(|| "a row with no position_id".into())
        };
        // Whether any row failed its signature or core contract.
        let mut failed_verification = false;
        for raw in &env.positions {
            if !verify_trusted(raw, DOMAIN_POSITION, &trusted, at) {
                failed_verification = true;
                tracing::warn!(
                    machine,
                    "data feed: position signature failed verification — DISCARDED"
                );
                discarded.push(format!(
                    "{}: signature did not verify against a feed key this package trusts",
                    claimed(raw)
                ));
                continue;
            }
            let p = match parse_position(raw) {
                Ok((p, notes)) => {
                    for n in &notes {
                        tracing::debug!(machine, note = %n, "data feed: advisory field degraded to omission");
                    }
                    p
                }
                Err(e) => {
                    // The REAL serde error — never a hardcoded cause.
                    failed_verification = true;
                    tracing::warn!(machine, error = %e, "data feed: verified payload fails the CORE contract — discarded");
                    let mut why = e.to_string();
                    why.truncate(200);
                    discarded.push(format!("{}: {why}", claimed(raw)));
                    continue;
                }
            };
            if p.schema_version != SUPPORTED_SCHEMA_MAJOR {
                refused_schema = Some(p.schema_version.clone());
                discarded.push(format!(
                    "`{}`: schema_version `{}`, Orbit reads `{SUPPORTED_SCHEMA_MAJOR}`",
                    p.position_id, p.schema_version
                ));
                continue;
            }
            // Scope filter: a multi-chain package feed serves ALL its
            // chains; positions outside this machine's installed chain are
            // ignored quietly (they are not faults and never count against
            // coverage). Signature verification already happened above, so
            // this cannot be used to smuggle unverified data.
            if p.chain_id != self.chain_id {
                tracing::debug!(
                    machine,
                    got = p.chain_id,
                    want = self.chain_id,
                    "data feed: position outside the installed chain scope — ignored"
                );
                // NOT a discard to report: a multi-chain package feed serves
                // every chain it covers, so these rows are expected here and
                // listing them would put a permanent warning on a healthy feed.
                continue;
            }
            verified.insert(p.position_id.clone(), p);
        }

        if let Some(v) = refused_schema {
            let now = chrono::Utc::now().timestamp();
            cache.with_mut(machine, &self.package_id, |f| {
                f.refused_schema = Some(v.clone());
                // A refused answer is not "no data" either.
                f.last_verification_failure_unix = Some(now);
                f.last_error = Some(format!("unsupported schema_version `{v}` — feed refused"));
            });
            return Err(crate::Error::Config(format!(
                // The check is `!=`, so an OLDER major lands here too. saying
                "data feed schema_version `{v}` is not the supported `{SUPPORTED_SCHEMA_MAJOR}` — refusing feed"
            )));
        }

        let n = verified.len();
        if n == 0 {
            // Contact happened, but freshness must not
            // advance — a parsed envelope with ZERO usable positions is
            // "fetched, 0 usable", never fresh coverage.
            let now = chrono::Utc::now().timestamp();
            cache.with_mut(machine, &self.package_id, |f| {
                f.last_contact_unix = Some(now);
                if failed_verification {
                    f.last_verification_failure_unix = Some(now);
                }
                f.last_error = Some(format!(
                    "fetched, 0 usable positions of {arrived} row(s) — freshness clock NOT advanced"
                ));
                f.discarded = capped(&discarded);
            });
            return Ok(0);
        }

        let now = chrono::Utc::now().timestamp();
        cache.with_mut(machine, &self.package_id, |f| {
            // Absence bookkeeping: a position we knew about that this
            // verified response omitted starts (or continues) its clock.
            let present: Vec<String> = verified.keys().cloned().collect();
            f.first_absence_unix.retain(|pid, _| !present.contains(pid));
            for known in f.positions.keys() {
                if !verified.contains_key(known) {
                    f.first_absence_unix.entry(known.clone()).or_insert(now);
                }
            }
            for (pid, p) in verified {
                f.severities.insert(
                    pid.clone(),
                    parse_severity(&p.risk_status).unwrap_or(Severity::Caution),
                );
                match p.risk_score {
                    Some(score) => {
                        f.risk_scores.insert(pid.clone(), score);
                    }
                    None => {
                        f.risk_scores.remove(&pid);
                    }
                }
                f.positions.insert(pid, p);
            }
            f.last_success_unix = Some(now);
            f.last_contact_unix = Some(now);
            if failed_verification {
                f.last_verification_failure_unix = Some(now);
            }
            f.discarded = capped(&discarded);
            f.last_error = None;
            f.feed_absent = None;
            f.refused_schema = None;
            f.lapsed = None;
        });
        Ok(n)
    }

    /// Fast path (`/v1/status`). risk_status + latest risk_score only — cheap
    /// enough to poll every minute. Deliberately does NOT advance the
    /// staleness clock: a curator serving only tiny status objects has not
    /// refreshed our market data.
    pub async fn poll_status(&self, machine: &str, cache: &FeedCache) -> crate::Result<usize> {
        let url = format!("{}/v1/status?{}", self.endpoint, self.query(machine));
        let resp = match connect::get_with_local_retry(|| self.get_req(&url)).await {
            Ok(r) => r,
            Err(e) => {
                let last = local_connect_last_error(&e);
                cache.with_mut(machine, &self.package_id, |f| {
                    f.last_error = Some(last.clone());
                });
                return Err(crate::Error::Rpc(format!("status fetch failed: {e}")));
            }
        };
        let http_status = resp.status().as_u16();
        if http_status == 402 || http_status == 401 {
            let body: serde_json::Value = resp.json().await.unwrap_or_default();
            return Err(subscription_failure(
                machine,
                &self.package_id,
                http_status,
                &body,
                cache,
                self.withheld_notice(&url),
            )
            .expect("402/401 classified"));
        }
        self.note_rate_limited(machine, cache, &resp);
        if !resp.status().is_success() {
            let code = resp.status();
            if http_status == 403 {
                let body = resp.text().await.unwrap_or_default();
                if crate::access_code::is_data_required(http_status, &body) {
                    return Err(access_code_failure(machine, &self.package_id, cache));
                }
            }
            return Err(crate::Error::Rpc(format!("status http {code}")));
        }
        // An answered request ends any request to slow down.
        cache.with_mut(machine, &self.package_id, |f| f.rate_limited = None);
        let env: Envelope = match resp.json().await {
            Ok(env) => env,
            Err(e) => {
                // An answer Orbit could not read is not "no data".
                let now = chrono::Utc::now().timestamp();
                cache.with_mut(machine, &self.package_id, |f| {
                    f.last_verification_failure_unix = Some(now);
                });
                return Err(crate::Error::Rpc(format!("status json: {e}")));
            }
        };

        let trusted = self.trusted_keys(cache, env.rotations());
        let at = chrono::Utc::now().timestamp();
        let mut updates = Vec::new();
        // Whether any status object failed verification.
        let mut failed_verification = false;
        for raw in &env.status_states {
            if !verify_trusted(raw, DOMAIN_STATUS, &trusted, at) {
                failed_verification = true;
                tracing::warn!(
                    machine,
                    "data feed: status signature failed verification — DISCARDED"
                );
                continue;
            }
            let s = match serde_json::from_value::<StatusObject>(raw.clone()) {
                Ok(s) => s,
                Err(e) => {
                    // The REAL serde error, never a silent skip.
                    failed_verification = true;
                    tracing::warn!(machine, error = %e, "status object: verified payload fails the status contract — discarded");
                    continue;
                }
            };
            if s.schema_version != SUPPORTED_SCHEMA_MAJOR || s.chain_id != self.chain_id {
                continue;
            }
            let Some(sev) = parse_severity(&s.risk_status) else {
                continue;
            };
            updates.push((s.position_id, sev, s.risk_score));
        }
        let n = updates.len();
        if failed_verification {
            cache.with_mut(machine, &self.package_id, |f| {
                f.last_verification_failure_unix = Some(at);
            });
        }
        if n > 0 {
            cache.with_mut(machine, &self.package_id, |f| {
                for (pid, sev, score) in updates {
                    if f.severities.get(&pid) != Some(&sev) {
                        tracing::info!(machine, position = %pid, risk_status = ?sev, "curator risk_status changed");
                    }
                    f.severities.insert(pid.clone(), sev);
                    if let Some(score) = score {
                        f.risk_scores.insert(pid, score);
                    }
                }
            });
        }
        Ok(n)
    }
}

/// Builds the package's feed client again from the credentials on file
/// now, so a poller whose key was refused notices a newly saved key.
pub type ClientRebuild = Box<dyn Fn() -> Option<FeedClient> + Send + Sync>;

/// Split-cadence poller (SPEC §2): severity every `severity_poll_s` (default
/// 60), the full feed every `feed_poll_s` (default 300). No webhooks: an
/// inbound listener would contradict local-first operation.
/// Each poller's grids are offset by its `(machine, package_id)` and a
/// 429 holds it back (see [`cadence`]).
pub fn spawn_poller(
    machine: String,
    mut client: FeedClient,
    cache: FeedCache,
    severity_poll_s: u64,
    feed_poll_s: u64,
    rebuild: Option<ClientRebuild>,
) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        tracing::info!(
            machine = %machine, endpoint = %client.endpoint, curator = ?client.curator,
            package = %client.package_id, severity_poll_s, feed_poll_s, "data feed poller started"
        );
        // ABSOLUTE cadences. Each timer's next deadline is a
        // point on a fixed grid (start + offset + N*period), so per-request
        // latency never accumulates into the schedule. Latency longer than a
        // period skips the missed grid points instead of bursting.
        // The offsets spread a process's pollers over the period.
        use tokio::time::{Instant, sleep_until};
        let status_period = std::time::Duration::from_secs(severity_poll_s.max(1));
        let feed_period = std::time::Duration::from_secs(feed_poll_s.max(1));
        // Held for the poller's life; aborting the task frees it.
        let slot = cache.slots().claim(
            status_period,
            cadence::preferred_status_offset(&machine, &client.package_id, status_period),
        );
        let schedule = cadence::poll_schedule(
            &machine,
            &client.package_id,
            slot.offset_ms,
            status_period,
            feed_period,
        );
        // The grids sit on the process epoch, so a poller started while the
        // process runs keeps its spacing from the ones already running.
        let mut cadence = cadence::Cadence::new(
            schedule,
            status_period,
            feed_period,
            cache.slots().epoch(),
            Instant::now(),
        );
        // After a 429, no full feed / no status request before these.
        let mut wait_until: Option<(Instant, Instant)> = None;
        loop {
            sleep_until(cadence.next_wake()).await;
            let woke = Instant::now();
            let woke_unix = chrono::Utc::now().timestamp();
            let feed_waiting = wait_until.is_some_and(|(feed, _)| woke < feed);
            let status_waiting = wait_until.is_some_and(|(_, status)| woke < status);
            if cadence.feed_due(woke) {
                // While held, pick up a key saved since the refusal (a
                // different key lifts the hold), then skip the request
                // quietly until the hold ends. The status poll below is
                // never held.
                if let Some(rebuild) = &rebuild
                    && cache.holds().get(&machine, &client.package_id).is_some()
                    && let Some(fresh) = rebuild()
                    && fresh.credential() != client.credential()
                {
                    client = fresh;
                }
                let now = chrono::Utc::now().timestamp();
                if !feed_waiting && client.held(&machine, &cache, now).is_none() {
                    match client.poll_feed(&machine, &cache).await {
                        Ok(n) => {
                            tracing::debug!(machine = %machine, positions = n, "feed refreshed")
                        }
                        Err(e) => {
                            tracing::warn!(machine = %machine, error = %e, "feed poll failed (staleness clock keeps running)")
                        }
                    }
                }
                cadence.feed_done(woke);
            }
            // The status poll keeps its own cadence; only a
            // 429 in this wake keeps it back.
            let mut limited = take_wait(
                &cache,
                &machine,
                &client,
                &cadence,
                woke,
                woke_unix,
                &mut wait_until,
            );
            if cadence.status_due(woke) {
                if !status_waiting
                    && !limited
                    && let Err(e) = client.poll_status(&machine, &cache).await
                {
                    match &e {
                        crate::Error::SubscriptionLapsed { .. } => {
                            tracing::warn!(machine = %machine, error = %e, "status poll: the curator's feed refused access (HTTP 402, no retry — see get_billing_status)")
                        }
                        _ => tracing::debug!(machine = %machine, error = %e, "status poll failed"),
                    }
                }
                cadence.status_done(woke);
            }
            limited |= take_wait(
                &cache,
                &machine,
                &client,
                &cadence,
                woke,
                woke_unix,
                &mut wait_until,
            );
            if limited {
                tracing::info!(
                    machine = %machine, package = %client.package_id,
                    "the curator asked for fewer requests (HTTP 429): waiting before the next one"
                );
            }
        }
    })
}

/// After a 429, the poller sends nothing more in this wake. With a
/// Retry-After it sends nothing before the wait ends, counted from this wake
/// for its own 429 (from the 429 itself for one another request met), and
/// never past its next full-feed point nor, for the status poll,
/// past its next status point (a status is never more than one
/// status period late); without one it waits for its next grid points. Says
/// whether a 429 was read.
fn take_wait(
    cache: &FeedCache,
    machine: &str,
    client: &FeedClient,
    cadence: &cadence::Cadence,
    woke: tokio::time::Instant,
    woke_unix: i64,
    wait_until: &mut Option<(tokio::time::Instant, tokio::time::Instant)>,
) -> bool {
    let now_unix = chrono::Utc::now().timestamp();
    let Some(limited) = cache.take_rate_limited(machine, &client.package_id, woke_unix, now_unix)
    else {
        return false;
    };
    // A Retry-After too large for the clock is the longest wait allowed.
    let after = |from: tokio::time::Instant, s: u64| {
        from.checked_add(std::time::Duration::from_secs(s))
            .unwrap_or_else(|| cadence.next_feed())
    };
    let asked = match (limited.retry_after_s, limited.until_unix()) {
        (Some(s), _) if limited.at_unix >= woke_unix => after(woke, s),
        (_, Some(until)) => after(
            tokio::time::Instant::now(),
            u64::try_from(until - now_unix).unwrap_or(0),
        ),
        _ => woke,
    };
    *wait_until = Some((
        cadence.feed_wait_until(asked),
        cadence.status_wait_until(asked, woke),
    ));
    true
}

/// Minimal RFC-3986 component encoding (package ids contain `/`).
pub fn url_encode(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' => {
                out.push(b as char)
            }
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A poisoned cache lock is recovered, not re-panicked.
    #[test]
    fn a_poisoned_feed_cache_still_reads_and_writes() {
        let cache = FeedCache::new();
        let poisoner = cache.clone();
        let _ = std::thread::spawn(move || {
            let _guard = poisoner.0.write().unwrap();
            panic!("poison the lock");
        })
        .join();
        assert!(cache.0.is_poisoned());
        cache.insert_package_for_test("demo", "pkg/a", MachineFeed::default());
        assert!(cache.get("demo", "pkg/a").is_some());
        assert_eq!(cache.machine_feeds("demo").len(), 1);
    }

    fn vectors() -> serde_json::Value {
        let path = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/fixtures/data-feed-vectors.json"
        );
        serde_json::from_str(&std::fs::read_to_string(path).expect("vectors.json")).unwrap()
    }

    fn curator() -> Address {
        use std::str::FromStr;
        Address::from_str(vectors()["signer_address"].as_str().unwrap()).unwrap()
    }

    /// The consumer verifies the spec's published vectors. If this breaks, we
    /// have silently forked the standard.
    #[test]
    fn verifies_the_published_spec_vectors() {
        let v = vectors();
        for vec in v["vectors"].as_array().unwrap() {
            let domain = vec["domain"].as_str().unwrap();
            assert!(
                verify(&vec["payload"], domain, curator()),
                "{}: must verify",
                vec["name"]
            );
        }
    }

    #[test]
    fn rejects_tampered_wrong_key_and_cross_domain() {
        let v = vectors();
        let vec = &v["vectors"][0]; // a position payload
        let payload = &vec["payload"];

        // tampered field
        let mut tampered = payload.clone();
        tampered["risk_status"] = serde_json::json!("normal");
        tampered["apr"]["total_bps"] = serde_json::json!(99_999);
        assert!(
            !verify(&tampered, DOMAIN_POSITION, curator()),
            "tampered payload must fail"
        );

        // wrong curator key
        let other = Address::from_slice(&[7u8; 20]);
        assert!(
            !verify(payload, DOMAIN_POSITION, other),
            "wrong key must fail"
        );

        // cross-domain replay
        assert!(
            !verify(payload, DOMAIN_STATUS, curator()),
            "cross-domain replay must fail"
        );

        // missing / malformed signature
        let mut unsigned = payload.clone();
        unsigned.as_object_mut().unwrap().remove("signature");
        assert!(!verify(&unsigned, DOMAIN_POSITION, curator()));
        let mut junk = payload.clone();
        junk["signature"] = serde_json::json!("0xdeadbeef");
        assert!(!verify(&junk, DOMAIN_POSITION, curator()));
    }

    /// Silence is not consent: a position the feed omits is `caution`, but a
    /// feed we have never fetched says nothing at all (staleness's job).
    #[test]
    fn missing_position_is_caution_only_after_a_successful_fetch() {
        let mut f = MachineFeed::default();
        assert_eq!(f.severity_for("1"), Severity::Normal);
        f.last_success_unix = Some(1_800_000_000);
        assert_eq!(f.severity_for("1"), Severity::Caution);
    }

    /// The fast path wins: a blacklist from the 60s severity poll must not
    /// wait for the 5-minute full feed.
    #[test]
    fn fast_path_severity_overrides_the_slow_payload() {
        let v = vectors();
        let normal: PositionFeed =
            serde_json::from_value(v["vectors"][0]["payload"].clone()).unwrap();
        let pid = normal.position_id.clone();
        let mut f = MachineFeed {
            last_success_unix: Some(1_800_000_000),
            ..Default::default()
        };
        f.positions.insert(pid.clone(), normal);
        f.severities.insert(pid.clone(), Severity::Normal);
        assert_eq!(f.severity_for(&pid), Severity::Normal);
        f.severities.insert(pid.clone(), Severity::Blacklist);
        assert_eq!(f.severity_for(&pid), Severity::Blacklist);
    }

    #[test]
    fn unparseable_severity_string_is_caution_never_normal() {
        let mut f = MachineFeed {
            last_success_unix: Some(1),
            ..Default::default()
        };
        let mut p: PositionFeed =
            serde_json::from_value(vectors()["vectors"][0]["payload"].clone()).unwrap();
        p.risk_status = "blaklist".into(); // curator typo
        let pid = p.position_id.clone();
        f.positions.insert(pid.clone(), p);
        assert_eq!(
            f.severity_for(&pid),
            Severity::Caution,
            "a typo must never read as normal"
        );
    }

    // ── feed contract ──────────────────────────────────

    /// Sign a payload exactly like the curator server does (JCS minus
    /// `signature`, `<domain>\n<jcs>`, EIP-191) with the vectors key.
    fn sign_payload(v: &mut serde_json::Value, domain: &str) {
        use alloy::signers::{SignerSync, local::PrivateKeySigner};
        let signer: PrivateKeySigner =
            "0xac0974bec39a17e36ba4a6b4d238ff944bacb478cbed5efcae784d7bf4f2ff80"
                .parse()
                .unwrap();
        let jcs = canonical(v).unwrap();
        let sig = signer
            .sign_message_sync(format!("{domain}\n{jcs}").as_bytes())
            .unwrap();
        v["signature"] = serde_json::json!(format!("0x{}", alloy::hex::encode(sig.as_bytes())));
    }

    /// The contract is RENAMED, not versioned: an old `severity`-keyed payload
    /// does not parse (no dual-format leniency), and a signature under the old
    /// severity-era domain string does not verify.
    #[test]
    fn old_severity_wire_format_refused() {
        let v = vectors();
        // Fabricate the old shape.
        let mut old = v["vectors"][0]["payload"].clone();
        let obj = old.as_object_mut().unwrap();
        let rs = obj.remove("risk_status").unwrap();
        obj.insert("severity".into(), rs);
        assert!(
            serde_json::from_value::<PositionFeed>(old).is_err(),
            "old `severity` field must NOT parse — the contract renamed, not versioned"
        );

        // Old-domain signature: correctly signed bytes under the retired
        // domain string must fail against the status domain.
        let mut status_obj = serde_json::json!({
            "schema_version": "1", "position_id": "p1", "chain_id": 8453u64,
            "as_of": "2026-07-22T00:00:00Z", "ttl_s": 60, "risk_status": "blacklist",
        });
        sign_payload(&mut status_obj, "makina-data-feed/1/severity"); // retired domain
        assert!(
            !verify(&status_obj, DOMAIN_STATUS, curator()),
            "severity-era domain must fail"
        );
        sign_payload(&mut status_obj, DOMAIN_STATUS);
        assert!(verify(&status_obj, DOMAIN_STATUS, curator()));
    }

    /// risk_score: parsed + cached when present, simply absent otherwise —
    /// never synthesized, never normalized.
    #[test]
    fn risk_score_present_or_absent_never_synthesized() {
        let v = vectors();
        let scored: PositionFeed =
            serde_json::from_value(v["vectors"][0]["payload"].clone()).unwrap();
        assert_eq!(
            scored.risk_score,
            Some(23.0),
            "vector `normal` carries risk_score 23"
        );
        let unscored: PositionFeed =
            serde_json::from_value(v["vectors"][1]["payload"].clone()).unwrap();
        assert_eq!(
            unscored.risk_score, None,
            "vector `blacklist` has none — stays none"
        );
    }

    /// Outage mode: the server serves STATUS-ONLY positions (risk_status, no
    /// metrics) for overridden positions. They parse, the risk_status binds,
    /// and the absent metrics behave like honest omission.
    #[test]
    fn status_only_position_parses_and_binds() {
        let p: PositionFeed = serde_json::from_value(serde_json::json!({
            "schema_version": "1", "position_id": "p1", "chain_id": 8453u64,
            "as_of": "2026-07-22T00:00:00Z", "ttl_s": 300, "risk_status": "exit",
        }))
        .expect("status-only position parses");
        assert!(
            p.apr.is_none() && p.tvl.is_none() && p.capacity.is_none() && p.liquidity.is_none()
        );
        let mut f = MachineFeed {
            last_success_unix: Some(1_800_000_000),
            ..Default::default()
        };
        f.positions.insert("p1".into(), p);
        assert_eq!(
            f.severity_for("p1"),
            Severity::Exit,
            "risk_status binds as usual"
        );
    }

    // ── mock HTTP endpoint: Bearer auth + 402/401 semantics ─────────────────

    /// One-shot HTTP responder; returns (port, handle→captured request text).
    async fn one_shot(
        status_line: &'static str,
        body: &'static str,
    ) -> (u16, tokio::task::JoinHandle<String>) {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = l.local_addr().unwrap().port();
        let h = tokio::spawn(async move {
            let (mut sock, _) = l.accept().await.unwrap();
            let mut buf = vec![0u8; 8192];
            let n = sock.read(&mut buf).await.unwrap();
            let req = String::from_utf8_lossy(&buf[..n]).to_string();
            let resp = format!(
                "HTTP/1.1 {status_line}\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                body.len()
            );
            sock.write_all(resp.as_bytes()).await.unwrap();
            req
        });
        (port, h)
    }

    /// The curator REQUIRES `package=` (it 400s without it) — the outgoing query must
    /// carry the url-encoded package id plus the machine identity.
    #[tokio::test]
    async fn feed_requests_carry_encoded_package_param() {
        let (port, h) = one_shot("200 OK", r#"{"positions":[]}"#).await;
        let cache = FeedCache::new();
        let client = FeedClient::for_package(
            &format!("http://127.0.0.1:{port}"),
            curator(),
            8453,
            "dialectic/usd-yield",
            Some(crate::key_scope::ScopedKey::new(
                "k",
                format!("http://127.0.0.1:{port}"),
            )),
        );
        let _ = client.poll_feed("m1", &cache).await;
        let req = h.await.unwrap();
        let line = req.lines().next().unwrap_or_default().to_string();
        assert!(line.contains("package=dialectic%2Fusd-yield"), "{line}");
        assert!(line.contains("machine=m1"), "{line}");
    }

    /// A keyed feed or status read answered 403
    /// `access_code_required` says so in plain words, on both reads.
    #[tokio::test]
    async fn access_code_required_is_its_own_plain_state_on_the_feed() {
        for status_read in [false, true] {
            let (port, h) = one_shot("403 Forbidden", r#"{"error":"access_code_required"}"#).await;
            let cache = FeedCache::new();
            let client = FeedClient::for_package(
                &format!("http://127.0.0.1:{port}"),
                curator(),
                8453,
                "dialectic/usd-yield",
                Some(crate::key_scope::ScopedKey::new(
                    "k",
                    format!("http://127.0.0.1:{port}"),
                )),
            );
            let err = if status_read {
                client.poll_status("m1", &cache).await.unwrap_err()
            } else {
                client.poll_feed("m1", &cache).await.unwrap_err()
            };
            let _ = h.await;
            assert!(
                err.to_string().contains(crate::access_code::DATA_REQUIRED),
                "{err}"
            );
            let f = cache.get("m1", "dialectic/usd-yield").unwrap_or_default();
            assert_eq!(
                f.last_error.as_deref(),
                Some(crate::access_code::DATA_REQUIRED),
                "status_read={status_read}"
            );
            // The feed backs off exactly as for a refused key; status does not.
            let held = client.held("m1", &cache, chrono::Utc::now().timestamp());
            assert_eq!(held.is_some(), !status_read, "status_read={status_read}");
            if let Some(h) = held {
                assert_eq!(h.reason, hold::HoldReason::AccessCodeNeeded);
                // The same back-off as a refused key, its own sentence.
                for n in [1, 2, 5, 30] {
                    assert_eq!(
                        hold::HoldReason::AccessCodeNeeded.wait_s(n),
                        hold::HoldReason::KeyNotAccepted.wait_s(n)
                    );
                }
                assert_eq!(h.reason.state(), "backing_off");
                assert!(
                    h.reason
                        .note()
                        .starts_with(crate::access_code::DATA_REQUIRED)
                );
                assert!(!h.reason.note().contains("turned down"));
                // Never suggests buying (or saving) another key.
                assert!(!h.reason.note().contains("new key"));
                // The next request is held, never sent, and still says why.
                let again = client.poll_feed("m1", &cache).await.unwrap_err();
                assert!(
                    again
                        .to_string()
                        .contains(crate::access_code::DATA_REQUIRED),
                    "{again}"
                );
                assert!(!again.to_string().contains("new key"), "{again}");
            }
        }
    }

    #[test]
    fn transient_local_connect_errors_are_recognized() {
        for msg in [
            "error sending request for url (https://feed.dialectic.com/v1/feed): \
             client error (Connect): tcp connect error: Cannot assign requested address (os error 49)",
            "error creating a client to connect: Address already in use (os error 48)",
            "tcp connect error: Network is unreachable (os error 51)",
            "connect error: os error 99",
        ] {
            assert!(
                is_transient_local_connect(msg),
                "must classify as local/transient: {msg}"
            );
        }
        for msg in [
            "error sending request: HTTP status client error (401 Unauthorized)",
            "error sending request: HTTP status client error (402 Payment Required)",
            "error decoding response body",
        ] {
            assert!(
                !is_transient_local_connect(msg),
                "must NOT retry as local-bind: {msg}"
            );
        }
    }

    /// A transport failure is recorded in `last_error`, so the host copy never
    /// reads "not polled or unreachable/lapsed".
    #[tokio::test]
    async fn a_refused_connect_is_recorded_on_the_cache() {
        let cache = FeedCache::new();
        let client = FeedClient::for_package(
            "http://127.0.0.1:1",
            curator(),
            8453,
            "dialectic/usd-yield",
            Some(crate::key_scope::ScopedKey::new("k", "http://127.0.0.1:1")),
        );
        let err = client
            .poll_feed("m1", &cache)
            .await
            .expect_err("nothing listens on :1");
        let f = cache
            .get("m1", "dialectic/usd-yield")
            .expect("cache slot after a failed poll");
        let last = f
            .last_error
            .as_deref()
            .expect("transport failure must set last_error");
        assert!(
            last.contains("fetch failed") || last.contains("connect") || last.contains("error"),
            "last_error must name the transport failure: {last}"
        );
        assert!(
            !last.contains("unreachable/lapsed"),
            "must not collapse a local connect failure into curator-down: {last}"
        );
        assert!(format!("{err}").contains("data feed fetch failed"), "{err}");
    }

    /// `as_of` is NULLABLE and a sibling `fresh` boolean exists, both inside the
    /// signature: `as_of: null` must not fail the core parse and discard the
    /// position.
    #[test]
    fn a_null_as_of_is_honest_metadata_not_a_rejected_payload() {
        // The exact shape for "the age is unknown".
        let raw = serde_json::json!({
            "schema_version": "1", "position_id": "p", "chain_id": 8453,
            "as_of": serde_json::Value::Null, "fresh": false,
            "ttl_s": 600, "risk_status": "caution",
        });
        let (p, notes) =
            parse_position(&raw).expect("a null as_of must PARSE, not discard the position");
        assert!(p.as_of.is_none());
        assert_eq!(p.fresh, Some(false));
        // The binding field survives untouched — risk_status is what gates.
        assert_eq!(p.risk_status, "caution");
        assert!(
            notes.is_empty(),
            "a nullable core field is not an advisory degradation: {notes:?}"
        );

        // A real timestamp with fresh:true — the swap-sum case. `fresh` means
        // "the age is KNOWN", not "the age is small", so an older-but-verified
        // row is legitimate.
        let raw = serde_json::json!({
            "schema_version": "1", "position_id": "p", "chain_id": 8453,
            "as_of": "2026-07-20T00:00:00Z", "fresh": true,
            "ttl_s": 600, "risk_status": "normal",
        });
        let (p, _) = parse_position(&raw).unwrap();
        assert_eq!(p.as_of.as_deref(), Some("2026-07-20T00:00:00Z"));
        assert_eq!(p.fresh, Some(true));

        // A curator emitting neither field name must still parse, and
        // `fresh: None` must not be read as `fresh: false`.
        let raw = serde_json::json!({
            "schema_version": "1", "position_id": "p", "chain_id": 8453,
            "as_of": "2026-07-25T00:00:00Z", "ttl_s": 600, "risk_status": "normal",
        });
        let (p, _) = parse_position(&raw).unwrap();
        assert_eq!(p.fresh, None);
        assert!(p.as_of.is_some());

        // A genuinely malformed core field still fails LOUDLY with the real
        // serde error — nullability is not permissiveness.
        let err = parse_position(&serde_json::json!({
            "schema_version": "1", "position_id": "p", "chain_id": "not-a-number",
            "as_of": serde_json::Value::Null, "ttl_s": 600, "risk_status": "normal",
        }))
        .unwrap_err();
        // The REAL serde error, verbatim. It does NOT name the field:
        // `serde_json::from_value` carries no path.
        assert!(err.contains("expected u64"), "{err}");
    }

    /// Two-stage parse — core strict with the REAL serde error;
    /// advisory shape problems degrade to omission notes; risk_status
    /// (policy) lives in core and is unaffected.
    #[test]
    fn parse_position_core_strict_advisory_degrades() {
        let raw = serde_json::json!({
            "schema_version": "1", "position_id": "p", "chain_id": 8453,
            "as_of": "2026-07-25T00:00:00Z", "ttl_s": 600, "risk_status": "exit",
            "capacity": { "deposit_open": "yes" },             // wrong type
            "apr": { "total_bps": "not-a-number" },            // wrong type
            "tvl": { "amount": "123", "currency": "USDC" },    // valid
        });
        let (p, notes) = parse_position(&raw).unwrap();
        assert_eq!(p.risk_status, "exit", "policy channel intact");
        assert!(p.capacity.is_none() && p.apr.is_none());
        assert!(p.tvl.is_some(), "valid advisory objects survive");
        assert_eq!(notes.len(), 2, "{notes:?}");
        assert!(
            notes
                .iter()
                .any(|n| n.starts_with("capacity omitted") && n.contains("invalid type")),
            "{notes:?}"
        );
        assert!(
            notes.iter().any(|n| n.starts_with("apr omitted")),
            "{notes:?}"
        );

        // Core failure: real serde detail, names the field.
        let bad = serde_json::json!({ "schema_version": "1", "position_id": "p", "chain_id": 8453,
                                       "as_of": "t", "ttl_s": 600 });
        let e = parse_position(&bad).unwrap_err();
        assert!(
            e.contains("risk_status") && e.contains("missing field"),
            "{e}"
        );
    }

    /// The contract (`docs/package-manifest-schema.md` §"Typed core") defines
    /// `capacity.deposit_open?` as optional and the ONLY capacity sub-field.
    /// `{"deposit_open": true}` with no `withdraw_open` must parse with zero
    /// notes and the received value PRESERVED.
    #[test]
    fn capacity_per_contract_parses_and_is_preserved() {
        let core = serde_json::json!({
            "schema_version": "1", "position_id": "p", "chain_id": 8453,
            "as_of": "2026-08-07T00:00:00Z", "ttl_s": 600, "risk_status": "normal",
        });

        // (1) the live server shape: deposit_open alone.
        let mut raw = core.clone();
        raw["capacity"] = serde_json::json!({ "deposit_open": true });
        let (p, notes) = parse_position(&raw).unwrap();
        assert_eq!(notes, Vec::<String>::new(), "no omission note: {notes:?}");
        assert_eq!(
            p.capacity.as_ref().and_then(|c| c.deposit_open),
            Some(true),
            "received deposit_open must be preserved"
        );

        // (2) no capacity at all is DISTINCT from
        // present-with-unknown-subfield.
        let (absent, notes) = parse_position(&core).unwrap();
        assert!(absent.capacity.is_none(), "absent capacity stays None");
        assert!(notes.is_empty(), "{notes:?}");
        let mut raw = core.clone();
        raw["capacity"] = serde_json::json!({});
        let (empty, notes) = parse_position(&raw).unwrap();
        assert!(notes.is_empty(), "{notes:?}");
        let cap = empty.capacity.expect("present-with-unknown != absent");
        assert_eq!(cap.deposit_open, None);

        // (3) same class: `liquidity.currency` is a courtesy the contract
        // never defines (`liquidity.exit_capacity_24h?` is the only
        // sub-field). Its absence must not discard the exit capacity.
        let mut raw = core.clone();
        raw["liquidity"] = serde_json::json!({ "exit_capacity_24h": "9000000" });
        let (p, notes) = parse_position(&raw).unwrap();
        assert!(notes.is_empty(), "{notes:?}");
        assert_eq!(
            p.liquidity
                .as_ref()
                .and_then(|l| l.exit_capacity_24h.as_deref()),
            Some("9000000"),
            "received exit_capacity_24h must be preserved without currency"
        );
    }

    /// No feed struct requires a field the vendored contract marks `?` or
    /// omits. The contract line is asserted from the in-repo document, and the
    /// struct shapes are pinned by exhaustive destructuring: adding a field to
    /// `Capacity` or `Liquidity` fails this test until the contract grows it.
    #[test]
    fn feed_structs_require_nothing_beyond_the_vendored_contract() {
        let contract = std::fs::read_to_string(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/docs/package-manifest-schema.md"
        ))
        .expect("the vendored contract ships in-repo");
        let typed_core = contract
            .lines()
            .find(|l| l.contains("Typed core"))
            .expect("§Typed core");
        for path in ["`capacity.deposit_open?`", "`liquidity.exit_capacity_24h?`"] {
            assert!(
                typed_core.contains(path),
                "contract drifted: {path} not in the typed core — re-derive the structs"
            );
        }

        // Contract-enumerated structs deserialize from the empty object:
        // every sub-field is either `?` in the contract or a tolerated
        // courtesy — none may be required.
        let cap: Capacity = serde_json::from_value(serde_json::json!({})).unwrap();
        let Capacity { deposit_open } = cap; // exhaustive: contract fields only
        assert_eq!(deposit_open, None);
        let liq: Liquidity = serde_json::from_value(serde_json::json!({})).unwrap();
        let Liquidity {
            exit_capacity_24h,
            currency,
        } = liq;
        assert_eq!(exit_capacity_24h, None);
        assert_eq!(currency, None);

        // EVERY advisory struct on the parse path. For apr/tvl the contract
        // names no sub-fields; what may be REQUIRED is the semantic core
        // recorded on each struct's doc comment: Amount = its amount; Apr = the
        // number + its fee basis. Everything else parses as absent.
        let a: Amount = serde_json::from_value(serde_json::json!({"amount": "12500000"})).unwrap();
        let Amount { amount, currency } = a;
        assert_eq!(amount, "12500000", "a unit-less TVL is kept, never dropped");
        assert_eq!(currency, None);
        let apr: Apr =
            serde_json::from_value(serde_json::json!({"total_bps": 830, "net_of_fees": true}))
                .unwrap();
        let Apr {
            total_bps,
            base_bps,
            reward_bps,
            methodology,
            methodology_url,
            net_of_fees,
        } = apr;
        assert_eq!((total_bps, net_of_fees), (830, true));
        assert_eq!((base_bps, reward_bps), (None, None));
        assert_eq!((methodology, methodology_url), (None, None));
        // And the ruled-required cores genuinely refuse: an apr without its
        // number or fee basis is ambiguous, not merely unlabelled.
        assert!(serde_json::from_value::<Apr>(serde_json::json!({"net_of_fees": true})).is_err());
        assert!(serde_json::from_value::<Apr>(serde_json::json!({"total_bps": 1})).is_err());
        assert!(serde_json::from_value::<Amount>(serde_json::json!({"currency": "USD"})).is_err());
        // RiskFactor is a key/value PAIR — half a pair carries nothing.
        assert!(serde_json::from_value::<RiskFactor>(serde_json::json!({"key": "note"})).is_err());
        let rf: RiskFactor =
            serde_json::from_value(serde_json::json!({"key": "curator_note", "value": "x"}))
                .unwrap();
        let RiskFactor { key, value } = rf;
        assert_eq!((key.as_str(), value.as_str()), ("curator_note", "x"));
    }

    /// Cadences are ABSOLUTE. Simulate the poller's schedule
    /// with per-request latency: fire times stay ON the N*period grid, and
    /// latency longer than a period skips grid points instead of bursting.
    #[tokio::test(start_paused = true)]
    async fn poll_cadence_is_absolute_not_drifting() {
        use std::time::Duration;
        use tokio::time::Instant;
        let start = Instant::now();
        let period = Duration::from_secs(300);
        let latency = Duration::from_secs(7);

        // The poller loop shape: wake at the deadline, spend `latency` in
        // the request, then advance to the next grid point.
        let mut next = start;
        let mut fire_offsets = Vec::new();
        let mut now = start;
        for _ in 0..4 {
            now = now.max(next); // sleep_until(next)
            fire_offsets.push(now.duration_since(start).as_secs());
            now += latency; // request runs
            next = advance_past(next, period, now - latency);
        }
        assert_eq!(
            fire_offsets,
            vec![0, 300, 600, 900],
            "fires stay on the grid; latency ({latency:?}) never accumulates"
        );

        // Independent timers: the 60s status grid is unaffected by a slow
        // 300s feed request finishing at t=307 — status deadlines remain
        // 60,120,… (advance_past from the woke time keeps the grid).
        let status = advance_past(
            start,
            Duration::from_secs(60),
            start + Duration::from_secs(307),
        );
        assert_eq!(
            status.duration_since(start).as_secs(),
            360,
            "next grid point after 307s is 360s, not 307+60"
        );

        // Latency longer than a period: skip, don't burst.
        let after = advance_past(start, period, start + Duration::from_secs(650));
        assert_eq!(after.duration_since(start).as_secs(), 900);
    }

    /// A parsed envelope with ZERO usable positions records
    /// CONTACT but never advances the usable-data freshness clock.
    #[tokio::test]
    async fn empty_refresh_updates_contact_not_freshness() {
        let (port, h) = one_shot("200 OK", r#"{"positions":[]}"#).await;
        let cache = FeedCache::new();
        // Seed prior usable data.
        cache.with_mut("m", "dialectic/usd-yield", |f| {
            f.last_success_unix = Some(1_000_000);
        });
        let client = FeedClient::for_package(
            &format!("http://127.0.0.1:{port}"),
            curator(),
            8453,
            "dialectic/usd-yield",
            None,
        );
        let n = client.poll_feed("m", &cache).await.unwrap();
        h.await.unwrap();
        assert_eq!(n, 0);
        let f = cache.get("m", "dialectic/usd-yield").unwrap();
        assert_eq!(
            f.last_success_unix,
            Some(1_000_000),
            "usable-data age must NOT advance"
        );
        assert!(f.last_contact_unix.unwrap() > 1_000_000, "contact recorded");
        assert!(
            f.last_error.as_deref().unwrap().contains("0 usable"),
            "{:?}",
            f.last_error
        );
        assert!(
            f.last_error.as_deref().unwrap().contains("NOT advanced"),
            "{:?}",
            f.last_error
        );
    }

    /// 402 on the SLOW path: Bearer key sent, typed lapse returned, the lapse
    /// recorded never-silently in the cache, staleness clock untouched — and
    /// exactly one request (a lapse is not an infra failure; no retry).
    #[tokio::test]
    async fn feed_402_is_typed_lapse_with_bearer_auth() {
        let (port, h) = one_shot(
            "402 Payment Required",
            r#"{"error":"lapsed","package":"dialectic/usd-yield","since":"2026-07-20"}"#,
        )
        .await;
        let cache = FeedCache::new();
        let client = FeedClient::for_package(
            &format!("http://127.0.0.1:{port}"),
            curator(),
            8453,
            "dialectic/usd-yield",
            Some(crate::key_scope::ScopedKey::new(
                "k-secret",
                format!("http://127.0.0.1:{port}"),
            )),
        );
        let err = client.poll_feed("m", &cache).await.unwrap_err();
        match &err {
            crate::Error::SubscriptionLapsed { package_id, since } => {
                assert_eq!(package_id, "dialectic/usd-yield");
                assert_eq!(since.as_deref(), Some("2026-07-20"));
            }
            other => panic!("expected SubscriptionLapsed, got {other:?}"),
        }
        // The 402 alone is stated as a fact, never as a
        // payment owed; billing says what the plan needs.
        assert!(
            err.to_string().contains("feed refused access"),
            "the fact is named: {err}"
        );
        assert!(err.to_string().contains("get_billing_status"), "{err}");
        assert!(!err.to_string().contains("resume payment"), "{err}");
        assert!(!err.to_string().to_lowercase().contains("lapsed"), "{err}");
        assert!(err.to_string().contains("exits are never blocked"));
        let req = h.await.unwrap();
        let lower = req.to_ascii_lowercase();
        assert!(
            lower.contains("authorization: bearer k-secret"),
            "Bearer sent: {req}"
        );
        assert!(lower.starts_with("get /v1/feed"), "{req}");
        // Never-silent: the lapse is recorded on the cache entry…
        let f = cache.get("m", "dialectic/usd-yield").unwrap();
        let lapse = f.lapsed.as_ref().expect("lapse recorded");
        assert_eq!(lapse.package, "dialectic/usd-yield");
        assert_eq!(lapse.since.as_deref(), Some("2026-07-20"));
        let warning = lapse.warning();
        assert!(warning.contains("feed refused access"), "{warning}");
        assert!(warning.contains("get_billing_status"), "{warning}");
        assert!(!warning.contains("resume payment"), "{warning}");
        assert!(warning.contains("exits are never blocked"), "{warning}");
        // …and the staleness clock was NOT advanced (positions go feed-stale).
        assert!(f.last_success_unix.is_none());
    }

    /// 402 on the FAST path (/v1/status): same typed lapse, Bearer sent.
    #[tokio::test]
    async fn status_402_is_typed_lapse() {
        let (port, h) = one_shot(
            "402 Payment Required",
            r#"{"error":"lapsed","package":"p"}"#,
        )
        .await;
        let cache = FeedCache::new();
        let client = FeedClient::for_package(
            &format!("http://127.0.0.1:{port}"),
            curator(),
            8453,
            "p",
            Some(crate::key_scope::ScopedKey::new(
                "k2",
                format!("http://127.0.0.1:{port}"),
            )),
        );
        let err = client.poll_status("m", &cache).await.unwrap_err();
        assert!(
            matches!(err, crate::Error::SubscriptionLapsed { .. }),
            "{err:?}"
        );
        let req = h.await.unwrap().to_ascii_lowercase();
        assert!(req.starts_with("get /v1/status"), "{req}");
        assert!(req.contains("authorization: bearer k2"), "{req}");
    }

    /// 401 is a CONFIGURATION error (bad/missing key) — a distinct message
    /// from a lapse, and no lapse is recorded.
    #[tokio::test]
    async fn feed_401_is_config_error_not_lapse() {
        let (port, _h) = one_shot("401 Unauthorized", r#"{"error":"unauthorized"}"#).await;
        let cache = FeedCache::new();
        let client = FeedClient::for_package(
            &format!("http://127.0.0.1:{port}"),
            curator(),
            8453,
            "p",
            None,
        );
        let err = client.poll_feed("m", &cache).await.unwrap_err();
        assert!(matches!(err, crate::Error::Config(_)), "{err:?}");
        assert!(err.to_string().contains("configuration error"), "{err}");
        assert!(
            err.to_string().contains("NOT a subscription lapse"),
            "{err}"
        );
        assert!(cache.get("m", "p").unwrap().lapsed.is_none());
    }

    /// A key is held but was issued for a different address than
    /// this feed, so the gate does not send it. The 401 that follows is
    /// explained in the same plain words as billing, with the next step;
    /// the plain "bad or missing key" text is kept for when no key is held.
    #[tokio::test]
    async fn a_401_after_the_gate_withheld_the_key_says_so_plainly() {
        let (port, h) = one_shot("401 Unauthorized", r#"{"error":"unauthorized"}"#).await;
        let cache = FeedCache::new();
        let notice = crate::key_scope::key_not_for_this_feed(
            "dialectic",
            Some("0x00000000000000000000000000000000000000a1"),
        );
        let mut client = FeedClient::for_package(
            &format!("http://127.0.0.1:{port}"),
            curator(),
            8453,
            "p",
            Some(crate::key_scope::ScopedKey::new(
                "dlk_elsewhere",
                "https://feed.dialectic.com/v1/register",
            )),
        );
        client.key_withheld_notice = Some(notice.clone());
        let err = client.poll_feed("m", &cache).await.unwrap_err();
        let req = h.await.unwrap().to_ascii_lowercase();
        assert!(!req.contains("authorization"), "the key went out: {req}");
        assert!(err.to_string().contains(&notice), "{err}");
        assert!(!err.to_string().contains("bad or missing key"), "{err}");
        let f = cache.get("m", "p").unwrap();
        assert_eq!(f.last_error.as_deref(), Some(notice.as_str()));
        assert!(f.lapsed.is_none());
    }

    /// Outage mode, omission half: a verified response that OMITS a
    /// previously-served position starts its first-absence clock (existing
    /// escalation machinery), while the served status-only position stays
    /// bound. Exercised through the real HTTP client + verifier.
    #[tokio::test]
    async fn omitted_position_starts_absence_clock() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        // Two sequential /v1/feed responses: both positions, then only p1
        // (status-only, as the outage mode serves overridden positions).
        let mk = |pid: &str| {
            let mut p = serde_json::json!({
                "schema_version": "1", "position_id": pid, "chain_id": 8453u64,
                "as_of": "2026-07-22T00:00:00Z", "ttl_s": 300, "risk_status": "caution",
            });
            sign_payload(&mut p, DOMAIN_POSITION);
            p
        };
        let body1 = serde_json::json!({ "positions": [mk("p1"), mk("p2")] }).to_string();
        let body2 = serde_json::json!({ "positions": [mk("p1")] }).to_string();
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = l.local_addr().unwrap().port();
        tokio::spawn(async move {
            for body in [body1, body2] {
                let (mut sock, _) = l.accept().await.unwrap();
                let mut buf = vec![0u8; 8192];
                let _ = sock.read(&mut buf).await.unwrap();
                let resp = format!(
                    "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                    body.len()
                );
                sock.write_all(resp.as_bytes()).await.unwrap();
            }
        });
        let cache = FeedCache::new();
        let client = FeedClient::for_package(
            &format!("http://127.0.0.1:{port}"),
            curator(),
            8453,
            "p",
            None,
        );
        assert_eq!(client.poll_feed("m", &cache).await.unwrap(), 2);
        assert!(cache.get("m", "p").unwrap().first_absence_unix.is_empty());
        assert_eq!(client.poll_feed("m", &cache).await.unwrap(), 1);
        let f = cache.get("m", "p").unwrap();
        assert!(
            f.first_absence_unix.contains_key("p2"),
            "absence clock started for p2"
        );
        assert_eq!(
            f.severity_for("p2"),
            Severity::Caution,
            "silence is not consent"
        );
        assert_eq!(
            f.severity_for("p1"),
            Severity::Caution,
            "served status-only position stays bound"
        );
        assert!(f.lapsed.is_none());
    }

    /// Package-scoped severity + staleness resolution (write-gated: the
    /// policy traits only exist in the write build).
    #[cfg(feature = "write")]
    mod scoped {
        use super::super::*;
        use crate::packages::{
            provenance::{self, ProvenanceMap},
            registry::InstalledPackage,
            test_support::*,
            verify_manifest,
        };
        use crate::policy::{
            SeveritySource, StalenessSource, StalenessTier, effective_tier, mandate::parse_mandate,
        };

        const M: &str = "m";
        // demo_manifest position ids (see packages::test_support).
        const USD_A: &str = "dialectic/usd-yield-pos-a";
        const USD_B: &str = "dialectic/usd-yield-pos-b"; // the overlap venue
        const ETH_A: &str = "dialectic/eth-yield-pos-a";

        fn install(v: &serde_json::Value) -> InstalledPackage {
            let m = verify_manifest(v).unwrap();
            InstalledPackage {
                package_id: m.package_id.clone(),
                version: m.version.clone(),
                installed_at_unix: 0,
                api_key: None,
                manifest: m,
                content_hash: None,
                signed_manifest: None,
            }
        }

        /// Two feed-bearing packages; eth-yield also governs USD_B (overlap).
        fn two_installed() -> Vec<InstalledPackage> {
            let mut a = demo_manifest("dialectic/usd-yield", Some("http://a"));
            sign_manifest(&mut a, VECTORS_KEY);
            let mut b = demo_manifest("dialectic/eth-yield", Some("http://b"));
            b["chains"]["8453"]["positions"][0]["positionId"] = serde_json::json!(ETH_A);
            b["chains"]["8453"]["positions"][1]["positionId"] = serde_json::json!(USD_B);
            sign_manifest(&mut b, VECTORS_KEY);
            vec![install(&a), install(&b)]
        }

        fn scoped_with(prov: provenance::MachineProvenance) -> (FeedCache, ScopedFeedSources) {
            let cache = FeedCache::new();
            let mut map = ProvenanceMap::new();
            map.insert(M.to_string(), prov);
            let sources = ScopedFeedSources::new(cache.clone(), Arc::new(RwLock::new(map)));
            (cache, sources)
        }

        /// A restart while the curator's endpoint is down leaves a governed
        /// position with NO cache entry at all (`FeedCache` is in-memory). Its
        /// severity must fail closed, not report `Normal` for a position no
        /// curator has vouched for since boot.
        #[test]
        fn a_governed_position_with_no_curator_data_is_caution_not_normal() {
            let prov = provenance::build(8453, &[], &two_installed());
            let (cache, s) = scoped_with(prov);

            // Fresh boot, feed down: nothing cached for either package.
            assert_eq!(
                s.severity(M, Some(USD_A)),
                crate::policy::Severity::Caution,
                "silence is not consent — a governed position with no data must stop increases"
            );

            // And the staleness rail agrees, so the two cannot disagree about
            // the same position.
            let view = s.feed_view(M, Some(USD_A));
            assert!(view.governed && view.age_s.is_none());
            assert_eq!(
                effective_tier(&mandate(false), view),
                StalenessTier::L2,
                "fail-closed regardless of require_market_data (default false)"
            );

            // Once the curator ACTUALLY reports normal, it is normal — the
            // conservatism is about absence, not a permanent downgrade.
            cache.insert_package_for_test(
                M,
                "dialectic/usd-yield",
                feed_aged(5, &[(USD_A, Severity::Normal)]),
            );
            assert_eq!(s.severity(M, Some(USD_A)), crate::policy::Severity::Normal);

            // A position NO package governs keeps its old semantics: the
            // absence machinery handles it, not a severity downgrade.
            let prov = provenance::build(8453, &["foreign-pos".to_string()], &two_installed());
            let (_c, s2) = scoped_with(prov);
            assert_eq!(
                s2.severity(M, Some("foreign-pos")),
                crate::policy::Severity::Normal,
                "ungoverned positions must not be dragged down with governed ones"
            );
        }

        fn feed_aged(age_s: i64, sevs: &[(&str, Severity)]) -> MachineFeed {
            let now = chrono::Utc::now().timestamp();
            let mut f = MachineFeed {
                last_success_unix: Some(now - age_s),
                ..Default::default()
            };
            for (pid, s) in sevs {
                f.severities.insert(pid.to_string(), *s);
            }
            f
        }

        fn mandate(require_market_data: bool) -> crate::policy::mandate::Mandate {
            parse_mandate(&format!(
                r#"
[mandate]
version = 1
machine = "m"
[caps]
per_tx = "500"
daily_deployment = "2000"
[cadence]
max_actions_per_hour = 4
max_actions_per_day = 12
[staleness]
l1_after_s = 3600
l2_after_s = 21600
require_market_data = {require_market_data}
[review]
mode = "explicit_approval"
above_per_tx = "250"
above_daily = "1000"
"#
            ))
            .unwrap()
        }

        #[test]
        fn severity_resolves_via_governing_package() {
            let prov = provenance::build(8453, &[], &two_installed());
            let (cache, s) = scoped_with(prov);
            cache.insert_package_for_test(
                M,
                "dialectic/usd-yield",
                feed_aged(10, &[(USD_A, Severity::Caution)]),
            );
            cache.insert_package_for_test(
                M,
                "dialectic/eth-yield",
                feed_aged(10, &[(ETH_A, Severity::Normal)]),
            );
            assert_eq!(s.severity(M, Some(USD_A)), crate::policy::Severity::Caution);
            assert_eq!(s.severity(M, Some(ETH_A)), crate::policy::Severity::Normal);
        }

        /// A governed position whose governing feeds have NO
        /// verified cache entry (the one-shot CLI / just-started server) is
        /// `NoVerifiedData` — the fail-closed LEVEL is still Caution, but it
        /// is NOT a curator signal. A verified payload is `Curator(level)`.
        #[test]
        fn empty_cache_is_no_verified_data_not_a_curator_caution() {
            use crate::policy::SeverityResolution as R;
            let prov = provenance::build(8453, &[], &two_installed());
            let (cache, s) = scoped_with(prov);

            // Nothing in the cache for the governing feeds → NoVerifiedData,
            // level Caution.
            match s.severity_resolution(M, Some(USD_A)) {
                R::NoVerifiedData { reason } => {
                    assert!(reason.contains("no verified curator payload"), "{reason}");
                    assert!(reason.contains(USD_A), "{reason}");
                    assert!(
                        !reason.contains("unreachable/lapsed"),
                        "empty cache is Orbit poll state, not a curator outage: {reason}"
                    );
                }
                other => panic!("expected NoVerifiedData, got {other:?}"),
            }

            // A local bind failure is named as such, not blamed on the curator.
            cache.with_mut(M, "dialectic/usd-yield", |f| {
                f.last_error = Some(
                    "Cannot assign requested address (os error 49) — local ephemeral port \
                     exhaustion, not a curator outage"
                        .into(),
                );
            });
            match s.severity_resolution(M, Some(USD_A)) {
                R::NoVerifiedData { reason } => {
                    assert!(
                        reason.contains("Cannot assign requested address"),
                        "must name Orbit-side connect error: {reason}"
                    );
                    assert!(
                        !reason.contains("unreachable/lapsed"),
                        "must not OR a local bind failure with curator-down: {reason}"
                    );
                }
                other => panic!("expected NoVerifiedData, got {other:?}"),
            }
            cache.with_mut(M, "dialectic/usd-yield", |f| {
                f.last_error = None;
            });
            assert_eq!(s.severity(M, Some(USD_A)), crate::policy::Severity::Caution);

            // A VERIFIED payload arrives → Curator(Caution), a real signal.
            cache.insert_package_for_test(
                M,
                "dialectic/usd-yield",
                feed_aged(10, &[(USD_A, Severity::Caution)]),
            );
            assert_eq!(
                s.severity_resolution(M, Some(USD_A)),
                R::Curator(crate::policy::Severity::Caution)
            );

            // A swap (no position id) is Ungoverned regardless.
            assert_eq!(s.severity_resolution(M, None), R::Ungoverned);
        }

        /// `NoVerifiedData`'s reason
        /// joins each missing package's raw `last_error` verbatim
        /// (`poll_errors.join("; ")`), and that text flows straight into the
        /// policy denial an agent receives
        /// (`policy::sources::unverified_reason()` →
        /// `pipeline::evaluate_with_severity_reason`). A feed endpoint's own
        /// fetch error can carry the endpoint's URL, key included — same
        /// leak class as `get_market_context`'s `last_error` warning, lower
        /// in the stack.
        #[test]
        fn no_verified_data_names_no_endpoint_in_a_poll_error() {
            use crate::policy::SeverityResolution as R;
            let prov = provenance::build(8453, &[], &two_installed());
            let (cache, s) = scoped_with(prov);
            cache.with_mut(M, "dialectic/usd-yield", |f| {
                f.last_error = Some(
                    "provider error: https://feed.example.invalid/v2/SECRETKEY123 timed out".into(),
                );
            });
            match s.severity_resolution(M, Some(USD_A)) {
                R::NoVerifiedData { reason } => {
                    assert!(
                        reason.contains("Orbit poll failed"),
                        "the poll error disappeared instead of being redacted: {reason}"
                    );
                    assert!(!reason.contains("SECRETKEY123"), "key leaked: {reason}");
                    assert!(
                        !reason.contains("feed.example.invalid"),
                        "host leaked: {reason}"
                    );
                    assert!(!reason.contains("://"), "a URL reached the agent: {reason}");
                }
                other => panic!("expected NoVerifiedData, got {other:?}"),
            }
        }

        #[test]
        fn overlap_most_conservative_severity_wins() {
            let prov = provenance::build(8453, &[], &two_installed());
            let (cache, s) = scoped_with(prov);
            // Curator A says normal; curator B blacklists the same venue.
            cache.insert_package_for_test(
                M,
                "dialectic/usd-yield",
                feed_aged(10, &[(USD_B, Severity::Normal)]),
            );
            cache.insert_package_for_test(
                M,
                "dialectic/eth-yield",
                feed_aged(10, &[(USD_B, Severity::Blacklist)]),
            );
            assert_eq!(
                s.severity(M, Some(USD_B)),
                crate::policy::Severity::Blacklist,
                "any governing feed saying blacklist is binding"
            );
        }

        #[test]
        fn stale_feed_gates_only_its_positions() {
            let prov = provenance::build(8453, &[], &two_installed());
            let (cache, s) = scoped_with(prov);
            let m = mandate(true);
            cache.insert_package_for_test(
                M,
                "dialectic/usd-yield",
                feed_aged(100, &[(USD_A, Severity::Normal)]),
            );
            cache.insert_package_for_test(
                M,
                "dialectic/eth-yield",
                feed_aged(4_000, &[(ETH_A, Severity::Normal)]),
            );
            // Fresh package's position stays fresh…
            assert_eq!(
                effective_tier(&m, s.feed_view(M, Some(USD_A))),
                StalenessTier::Fresh
            );
            // …only the stale package's position hits the staleness policy.
            assert_eq!(
                effective_tier(&m, s.feed_view(M, Some(ETH_A))),
                StalenessTier::L1
            );
            // The overlap venue takes the MOST CONSERVATIVE (oldest) age.
            assert_eq!(
                effective_tier(&m, s.feed_view(M, Some(USD_B))),
                StalenessTier::L1
            );
        }

        #[test]
        fn content_only_positions_exempt_from_feed_staleness() {
            let mut v = content_only_manifest("dialectic/starter-kit");
            sign_manifest(&mut v, VECTORS_KEY);
            let prov = provenance::build(8453, &[], &[install(&v)]);
            let (_cache, s) = scoped_with(prov);
            // Even with require_market_data, a content-only machine is exempt:
            // its staleness lives in the on-chain oracle routes.
            let m = mandate(true);
            let view = s.feed_view(M, None);
            assert!(!view.expects_feed);
            assert_eq!(effective_tier(&m, view), StalenessTier::None);
        }

        #[test]
        fn ungoverned_position_keeps_require_market_data_behavior() {
            let prov = provenance::build(8453, &[], &two_installed());
            let (_cache, s) = scoped_with(prov);
            let view = s.feed_view(M, Some("user-added-pos"));
            assert!(view.expects_feed && view.age_s.is_none());
            // require_market_data=true still denies increases…
            assert_eq!(effective_tier(&mandate(true), view), StalenessTier::L2);
            // …and without it, staleness stays inert — exactly the old no-feed case.
            assert_eq!(effective_tier(&mandate(false), view), StalenessTier::None);
        }

        /// A feed only votes on positions its package DECLARES. A rootfile
        /// position no installed package declares is UNGOVERNED: it gets no
        /// `caution` from a feed that never served it.
        #[test]
        fn a_feed_never_votes_on_positions_its_package_does_not_declare() {
            // usd-yield declares pos-a/pos-b; "foreign-pos" is in the rootfile
            // but belongs to no package.
            let prov = provenance::build(
                8453,
                &[USD_A.to_string(), "foreign-pos".to_string()],
                &two_installed(),
            );
            let (cache, s) = scoped_with(prov);
            // The package feed serves its own position and is silent on the
            // foreign one (as any real package feed is).
            cache.insert_package_for_test(
                M,
                "dialectic/usd-yield",
                feed_aged(10, &[(USD_A, Severity::Normal)]),
            );
            cache.insert_package_for_test(
                M,
                "dialectic/eth-yield",
                feed_aged(10, &[(ETH_A, Severity::Normal)]),
            );

            // The governed position keeps its governing package's verdict…
            assert_eq!(s.severity(M, Some(USD_A)), crate::policy::Severity::Normal);
            // …and the ungoverned one is NOT dragged to caution by feeds that
            // do not serve it.
            assert_eq!(
                s.severity(M, Some("foreign-pos")),
                crate::policy::Severity::Normal
            );
        }

        /// A package whose feed the curator does NOT serve (404 /
        /// unknown_package, never any data) stops governing — its positions
        /// fall back to their on-chain oracle routes instead of being
        /// permanently stale behind a feed that does not exist. A feed that
        /// HAS served and then 404s keeps governing (silence is not consent:
        /// an outage must not silently drop risk governance).
        #[test]
        fn a_feed_the_curator_does_not_serve_stops_governing() {
            let prov = provenance::build(8453, &[], &two_installed());
            let (cache, s) = scoped_with(prov);

            // usd-yield's endpoint answers unknown_package and never served.
            let absent = MachineFeed {
                feed_absent: Some("curator does not serve this package".into()),
                ..Default::default()
            };
            cache.insert_package_for_test(M, "dialectic/usd-yield", absent);
            // eth-yield is healthy.
            cache.insert_package_for_test(
                M,
                "dialectic/eth-yield",
                feed_aged(10, &[(ETH_A, Severity::Normal)]),
            );

            // The dangling package's position is no longer feed-governed:
            // no curator feed is demanded for it.
            let view = s.feed_view(M, Some(USD_A));
            assert!(
                !view.expects_feed,
                "a feed that is not served must not be demanded: {view:?}"
            );
            assert_eq!(effective_tier(&mandate(true), view), StalenessTier::None);
            // The healthy package is unaffected.
            assert!(s.feed_view(M, Some(ETH_A)).expects_feed);

            // Once real data HAS arrived, a later outage keeps governing.
            let mut served_then_down = feed_aged(10_000, &[(USD_A, Severity::Normal)]);
            served_then_down.feed_absent = None; // cleared by the success
            cache.insert_package_for_test(M, "dialectic/usd-yield", served_then_down);
            assert!(
                s.feed_view(M, Some(USD_A)).expects_feed,
                "an outage must not drop governance"
            );
        }

        /// A FEED-LESS package (feed: none — the Starter Kit) never
        /// demands a curator feed, at position OR machine level (machine
        /// level gates swaps, so an Ungoverned verdict there would block
        /// them on a feed that does not exist).
        #[test]
        fn feedless_packages_never_demand_a_curator_feed() {
            use crate::packages::provenance::FeedScope;
            let mut v = demo_manifest("dialectic/starter-kit", None); // feed: None
            sign_manifest(&mut v, VECTORS_KEY);
            let pkg = crate::packages::registry::InstalledPackage {
                package_id: "dialectic/starter-kit".into(),
                version: "1.0.0".into(),
                installed_at_unix: 0,
                api_key: None,
                manifest: serde_json::from_value(v).unwrap(),
                content_hash: None,
                signed_manifest: None,
            };
            // Orbit's OWN declared position (demo_manifest ids).
            let own = "dialectic/starter-kit-pos-a";
            let prov = provenance::build(8453, &[own.to_string()], std::slice::from_ref(&pkg));
            assert!(
                prov.feed_packages.is_empty(),
                "no feed block ⇒ no feed package"
            );
            assert_eq!(prov.feedless_packages, vec!["dialectic/starter-kit"]);
            // Position level: governed, but by a feed-less package ⇒ exempt.
            assert_eq!(prov.scope(Some(own)), FeedScope::ContentOnlyGoverned);
            assert!(!prov.expects_feed(Some(own)));
            // Machine level (swaps): also exempt — NOT Ungoverned.
            assert_eq!(prov.scope(None), FeedScope::ContentOnlyGoverned);
            assert!(!prov.expects_feed(None));

            let (_, s) = scoped_with(prov);
            let view = s.feed_view(M, Some(own));
            assert!(!view.expects_feed);
            assert_eq!(
                effective_tier(&mandate(true), view),
                StalenessTier::None,
                "require_market_data must not demand a curator feed for a feed-less package"
            );
        }

        #[test]
        fn machine_level_severity_stays_normal_for_none_pid() {
            let prov = provenance::build(8453, &[], &two_installed());
            let (cache, s) = scoped_with(prov);
            cache.insert_package_for_test(
                M,
                "dialectic/usd-yield",
                feed_aged(10, &[(USD_A, Severity::Blacklist)]),
            );
            // A blacklisted vault must not freeze an unrelated swap.
            assert_eq!(s.severity(M, None), crate::policy::Severity::Normal);
        }
    }
}

#[cfg(test)]
mod extra_omission_tests {
    use super::*;

    /// A curator's `extra` block rides inside the signature, arrives verified,
    /// and is then discarded. The drop is noted, so a curator can tell "not
    /// surfaced" from "not received".
    #[test]
    fn a_dropped_extra_block_is_reported_not_silently_discarded() {
        let raw = serde_json::json!({
            "schema_version": "1", "position_id": "p", "chain_id": 8453,
            "as_of": "2026-07-25T00:00:00Z", "ttl_s": 600, "risk_status": "normal",
            "extra": { "apr_structure": {}, "returns_stats": {}, "utilization": 0.4 },
        });
        let (_p, notes) = parse_position(&raw).expect("core parses");
        let note = notes
            .iter()
            .find(|n| n.starts_with("extra omitted"))
            .unwrap_or_else(|| panic!("the drop must be stated: {notes:?}"));
        assert!(
            note.contains("3 field"),
            "must count what was dropped: {note}"
        );
        assert!(
            note.contains("product gap") && !note.contains("did not parse"),
            "must not read as a parse failure — the data was fine, we have nowhere to put it: {note}"
        );
    }

    /// No `extra`, no note. A curator who sends none should not be told
    /// something was dropped.
    #[test]
    fn no_extra_means_no_note() {
        let raw = serde_json::json!({
            "schema_version": "1", "position_id": "p", "chain_id": 8453,
            "as_of": "2026-07-25T00:00:00Z", "ttl_s": 600, "risk_status": "normal",
        });
        let (_p, notes) = parse_position(&raw).unwrap();
        assert!(
            !notes.iter().any(|n| n.starts_with("extra omitted")),
            "{notes:?}"
        );
        let empty = serde_json::json!({
            "schema_version": "1", "position_id": "p", "chain_id": 8453,
            "as_of": "2026-07-25T00:00:00Z", "ttl_s": 600, "risk_status": "normal",
            "extra": {},
        });
        let (_p, notes) = parse_position(&empty).unwrap();
        assert!(
            !notes.iter().any(|n| n.starts_with("extra omitted")),
            "{notes:?}"
        );
    }
}

#[cfg(test)]
mod apr_stats_tests {
    use super::*;

    fn vectors() -> serde_json::Value {
        let path = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/fixtures/data-feed-vectors.json"
        );
        serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap()
    }

    fn apr_stats_vector() -> serde_json::Value {
        vectors()["vectors"]
            .as_array()
            .unwrap()
            .iter()
            .find(|v| v["name"] == "position_fresh_pro_apr_stats")
            .expect("the curator's apr_stats vector")
            .clone()
    }

    fn base() -> serde_json::Value {
        serde_json::json!({
            "schema_version": "1", "position_id": "p", "chain_id": 8453,
            "as_of": "2026-11-16T00:00:00Z", "ttl_s": 600, "risk_status": "normal",
            "apr": { "total_bps": 512, "net_of_fees": true, "methodology": "spot" },
        })
    }

    fn window(mean: i64) -> serde_json::Value {
        serde_json::json!({ "mean_bps": mean, "p50_bps": 1, "p25_bps": 0, "p75_bps": 2,
            "min_bps": -3, "max_bps": 9, "n_samples": 48, "as_of": "2026-11-16T00:00:00Z" })
    }

    /// Against the curator's signed vector: the position verifies with
    /// `apr_stats` inside the signature, and the statistics reach PositionFeed
    /// as signed, beside the live APR, with the curator's methodology text.
    #[test]
    fn the_signed_vector_verifies_and_its_apr_stats_pass_through() {
        let vec = apr_stats_vector();
        let signer: Address = vectors()["signer_address"]
            .as_str()
            .unwrap()
            .parse()
            .unwrap();
        assert!(verify(&vec["payload"], DOMAIN_POSITION, signer));
        let mut tampered = vec["payload"].clone();
        tampered["apr_stats"]["windows"]["24h"]["mean_bps"] = serde_json::json!(9999);
        assert!(
            !verify(&tampered, DOMAIN_POSITION, signer),
            "apr_stats is inside the signature"
        );
        let (p, notes) = parse_position(&vec["payload"]).unwrap();
        assert!(notes.is_empty(), "{notes:?}");
        let st = p.apr_stats.expect("apr_stats kept");
        let sent = &vec["payload"]["apr_stats"];
        assert_eq!(st.methodology.as_deref(), sent["methodology"].as_str());
        // The curator's final methodology text.
        assert_eq!(
            st.methodology.as_deref(),
            Some(
                "Statistics of this venue's spot APR (net of fees) sampled about every 30 minutes \
                 over each trailing window; as_of is when the window was computed. Advisory, not \
                 a forecast."
            )
        );
        assert_eq!(
            st.windows.keys().collect::<Vec<_>>(),
            ["24h", "7d"],
            "both windows kept"
        );
        for (name, w) in &st.windows {
            assert_eq!(
                serde_json::to_value(w).unwrap(),
                sent["windows"][name],
                "{name} passes through as signed"
            );
        }
        assert_eq!(
            p.apr.unwrap().total_bps,
            vec["payload"]["apr"]["total_bps"].as_i64().unwrap(),
            "the live rate is unchanged"
        );
    }

    /// Absent, null or malformed: no data, never an error, and the position
    /// itself always survives. An incomplete window is left out.
    #[test]
    fn absent_or_unreadable_apr_stats_is_no_data_never_an_error() {
        let (p, notes) = parse_position(&base()).unwrap();
        assert!(p.apr_stats.is_none());
        assert!(notes.is_empty(), "{notes:?}");
        for bad in [
            serde_json::Value::Null,
            serde_json::json!("x"),
            serde_json::json!([1, 2]),
            serde_json::json!({}),
            serde_json::json!({"methodology": "m"}),
            serde_json::json!({"windows": "high"}),
            serde_json::json!({"windows": {"24h": {"mean_bps": 1}, "7d": {"mean_bps": "lots"}}}),
        ] {
            let mut raw = base();
            raw["apr_stats"] = bad.clone();
            let (p, _notes) = parse_position(&raw).unwrap_or_else(|e| panic!("{bad}: {e}"));
            assert!(p.apr_stats.is_none(), "{bad}");
            assert_eq!(p.position_id, "p");
        }
        // A complete window survives beside an incomplete one.
        let mut raw = base();
        raw["apr_stats"] =
            serde_json::json!({"windows": {"24h": window(5), "7d": {"mean_bps": 1}}});
        let (p, notes) = parse_position(&raw).unwrap();
        let st = p.apr_stats.unwrap();
        assert_eq!(st.windows.len(), 1);
        assert_eq!(st.windows["24h"].min_bps, -3, "signed bps kept");
        assert!(st.methodology.is_none());
        assert!(
            notes.iter().any(|n| n.starts_with("apr_stats:")),
            "{notes:?}"
        );
    }

    /// The size cap: windows and text are bounded.
    #[test]
    fn apr_stats_are_capped() {
        let mut ws = serde_json::Map::new();
        for i in 0..20 {
            ws.insert(format!("w{i:02}"), window(i));
        }
        let mut raw = base();
        raw["apr_stats"] = serde_json::json!({"methodology": "m".repeat(5000), "windows": ws});
        let (p, notes) = parse_position(&raw).unwrap();
        let st = p.apr_stats.unwrap();
        assert_eq!(st.windows.len(), APR_STATS_MAX_WINDOWS);
        assert_eq!(st.methodology.unwrap().chars().count(), APR_STATS_MAX_TEXT);
        assert!(notes.iter().any(|n| n.contains("left out")), "{notes:?}");
    }

    /// A PositionFeed round-trips through serde with its statistics, and a
    /// stored or test payload never fails on them.
    #[test]
    fn a_position_feed_round_trips_its_apr_stats() {
        let (p, _) = parse_position(&apr_stats_vector()["payload"]).unwrap();
        let back: PositionFeed = serde_json::from_value(serde_json::to_value(&p).unwrap()).unwrap();
        assert_eq!(back.apr_stats, p.apr_stats);
        assert!(back.apr_stats.is_some());
        let mut junk = base();
        junk["apr_stats"] = serde_json::json!(42);
        let q: PositionFeed = serde_json::from_value(junk).unwrap();
        assert!(q.apr_stats.is_none());
    }

    /// `extra` stays dropped (with its note) even beside `apr_stats`.
    #[test]
    fn extra_stays_dropped_beside_apr_stats() {
        let mut raw = base();
        raw["apr_stats"] = serde_json::json!({"windows": {"24h": window(7)}});
        raw["extra"] = serde_json::json!({"returns_stats": {}});
        let (p, notes) = parse_position(&raw).unwrap();
        assert!(p.apr_stats.is_some());
        assert!(
            notes.iter().any(|n| n.starts_with("extra omitted")),
            "{notes:?}"
        );
    }

    /// Never "the curator's freshness SLA" for Orbit's own
    /// default, and always says what the age measures.
    #[test]
    fn the_receipt_age_warning_names_whose_limit_and_what_it_measures() {
        let default = receipt_age_warning(1200, 900, Some(false));
        assert_eq!(
            default,
            "Orbit last received this feed 1200s ago (expected within 900s, Orbit's default; \
             the package declares none). This measures when Orbit last received the feed, not \
             the curator's `as_of`"
        );
        let declared = receipt_age_warning(5000, 4500, Some(true));
        assert!(
            declared.contains("expected within 4500s, the package's declared max_age_s"),
            "{declared}"
        );
        // A caller that doesn't know the package's value claims
        // nothing about it.
        let unknown = receipt_age_warning(1000, 900, None);
        assert!(
            unknown.contains("expected within 900s, Orbit's default)"),
            "{unknown}"
        );
        assert!(!unknown.contains("declare"), "{unknown}");
        for w in [&default, &declared, &unknown] {
            assert!(!w.contains("SLA"), "{w}");
            assert!(!w.contains("lapsed"), "{w}");
        }
    }
}

#[cfg(test)]
#[path = "lapse_words_tests.rs"]
mod lapse_words_tests;

#[cfg(test)]
#[path = "cadence_tests.rs"]
mod cadence_tests;
