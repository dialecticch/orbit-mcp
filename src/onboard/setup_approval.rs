//! One owner signature for the spending plan and the limits.
//!
//! One EIP-191 text, in its own domain (first line [`FIRST_LINE`]), names every Safe the limits
//! cover (a Safe not created yet by the address the owner's wallets create it at), the plan's
//! lines, the limits version, the plan's expiry and one check code ([`Parts::bundle`] plus a
//! one-time nonce). A Safe is named with the approval keys that control it and how many of them
//! approve, on its own line and inside the check code: a Safe not created yet with the keys it is
//! created with (the recorded setup answers), a Safe that exists with the keys Orbit has on record
//! for it ([`recorded_keys`]; none named when there is no record). Each verifier rebuilds this text from the staged records ([`combined_text`]);
//! nothing is read from a pasted text. Other signed texts have other first lines, so a signature
//! never verifies as another.
//!
//! A Safe not created yet is checked at signing time from the recorded setup inputs and the live
//! factory ([`check_predicted`], [`verify_predicted_signer`]): its address is recomputed from the
//! seed and the pinned factory code, the signer must be one of the seed's owners, and a seed of
//! an agent-owned Safe is refused.

use alloy::primitives::{Address, B256, U256, keccak256};
use serde::Serialize;

use crate::chat_confirm::Refused;

/// The combined text's first line: its domain. No other signed text starts
/// with it.
pub const FIRST_LINE: &str = "Orbit setup approval: spending plan and limits";

/// The combined text may be up to 8 lines; above that, the two separate signatures are offered.
pub const MAX_LINES: usize = 8;

const BUNDLE_DOMAIN: &[u8] = b"orbit-setup-approval/2\n";

/// One Safe the approval covers, as the check code binds it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct SafePart {
    /// The canonical network key (for the text; the bundle binds the id).
    pub chain: String,
    pub chain_id: u64,
    pub address: Address,
    /// Not created yet: covered only once created at exactly this address.
    pub predicted: bool,
    /// The approval keys named in the signed text and bound by the check code. For a Safe not
    /// created yet: the keys it is created with, in their recorded order (the recorded setup
    /// answers). For a Safe that exists: the keys of Orbit's stored owner record, sorted
    /// ([`recorded_keys`]), or empty when there is no usable record (then no keys are named).
    pub owners: Vec<Address>,
    /// How many of `owners` approve each change (0 when `owners` is empty).
    pub threshold: u64,
}

impl SafePart {
    /// A Safe that exists, with the keys Orbit has on record for it ([`recorded_keys`]): empty
    /// and 0 when there is none, and then the text names no keys for it.
    pub fn existing(
        chain: String,
        chain_id: u64,
        address: Address,
        owners: Vec<Address>,
        threshold: u64,
    ) -> Self {
        Self {
            chain,
            chain_id,
            address,
            predicted: false,
            owners,
            threshold,
        }
    }

    /// A Safe not created yet, with the keys it is created with.
    pub fn not_created_yet(
        chain: String,
        chain_id: u64,
        address: Address,
        owners: Vec<Address>,
        threshold: u64,
    ) -> Self {
        Self {
            chain,
            chain_id,
            address,
            predicted: true,
            owners,
            threshold,
        }
    }
}

/// Most keys a Safe that exists is named with. A record with more keys names none, so naming
/// them can never make the text too long for the signing page.
pub const MOST_RECORDED_KEYS_NAMED: usize = 10;

/// The approval keys of a Safe that exists, for its line in the signed text and the check code:
/// Orbit's stored owner record for it ([`super::owner_pin::trusted`]: local only, written from
/// Orbit's reference connections or from the setup receipts of a Safe Orbit itself created, never
/// the agent-written setup answers once a record exists). Keys sorted, as the record keeps them.
/// No record, an unreadable one, or one with more than [`MOST_RECORDED_KEYS_NAMED`] keys gives no
/// keys (empty, 0): the Safe is named without them, as before. Never refuses.
pub fn recorded_keys(
    state_dir: &std::path::Path,
    chain: &str,
    chain_id: u64,
    safe: Address,
) -> (Vec<Address>, u64) {
    let qs_key = super::owner_pin::quick_setup_chain_key(chain);
    match super::owner_pin::trusted(state_dir, &qs_key, chain_id, safe) {
        Ok(Some(pin))
            if !pin.owners.is_empty()
                && pin.owners.len() <= MOST_RECORDED_KEYS_NAMED
                && pin.threshold >= 1
                && pin.threshold <= pin.owners.len() as u64 =>
        {
            (pin.owners, pin.threshold)
        }
        _ => (Vec::new(), 0),
    }
}

/// A Safe's approval keys, as its line in the signed text ends:
/// `, approved by 1 key: 0x…` or `, approved by 1 of 2 keys: 0x…, 0x…`. Addresses in full.
pub fn approval_keys_words(owners: &[Address], threshold: u64) -> String {
    let list = owners
        .iter()
        .map(|o| o.to_checksum(None))
        .collect::<Vec<_>>()
        .join(", ");
    if owners.len() == 1 && threshold == 1 {
        format!(", approved by 1 key: {list}")
    } else {
        format!(", approved by {threshold} of {} keys: {list}", owners.len())
    }
}

/// What the one check code binds; its parts are shown in the tool output and on the owner page.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Parts {
    pub plan_digest: B256,
    pub plan_expires_at: i64,
    pub proposal_id: String,
    pub mandate_keccak: B256,
    pub safes: Vec<SafePart>,
}

impl Parts {
    /// keccak(`"orbit-setup-approval/2\n"` ‖ JCS{plan_digest,
    /// plan_expires_at, proposal_id, mandate_keccak, safes:[{chain_id,
    /// address, predicted, owners, threshold}]}), the Safes sorted by (chain id, address). A
    /// Safe's approval keys are bound in their recorded order, so another key, another order or
    /// another threshold is another code.
    pub fn bundle(&self) -> B256 {
        let mut safes: Vec<serde_json::Value> = self
            .safes
            .iter()
            .map(|s| {
                serde_json::json!({
                    "chain_id": s.chain_id,
                    "address": format!("{:#x}", s.address),
                    "predicted": s.predicted,
                    "owners": s.owners.iter().map(|o| format!("{o:#x}")).collect::<Vec<_>>(),
                    "threshold": s.threshold,
                })
            })
            .collect();
        safes.sort_by_key(|v| (v["chain_id"].as_u64(), v["address"].to_string()));
        let canonical = serde_jcs::to_vec(&serde_json::json!({
            "plan_digest": format!("{:#x}", self.plan_digest),
            "plan_expires_at": self.plan_expires_at,
            "proposal_id": self.proposal_id,
            "mandate_keccak": format!("{:#x}", self.mandate_keccak),
            "safes": safes,
        }))
        .unwrap_or_default();
        keccak256([BUNDLE_DOMAIN, canonical.as_slice()].concat())
    }

    /// The parts as the tool output and the owner page show them. A Safe the text names with
    /// approval keys also carries `owners` and `threshold`, the same keys the text names.
    pub fn shown(&self) -> serde_json::Value {
        serde_json::json!({
            "plan_digest": format!("{:#x}", self.plan_digest),
            "plan_expires_at": self.plan_expires_at,
            "proposal_id": self.proposal_id,
            "mandate_keccak": format!("{:#x}", self.mandate_keccak),
            "safes": self.safes.iter().map(|s| {
                let mut row = serde_json::json!({
                    "network": crate::kit_chain::display_name(&s.chain),
                    "chain_id": s.chain_id,
                    "address": s.address.to_checksum(None),
                    "not_created_yet": s.predicted,
                });
                if !s.owners.is_empty() {
                    row["owners"] = serde_json::json!(
                        s.owners.iter().map(|o| o.to_checksum(None)).collect::<Vec<_>>()
                    );
                    row["threshold"] = serde_json::json!(s.threshold);
                }
                row
            }).collect::<Vec<_>>(),
            "check_code": format!("{:#x}", self.bundle()),
        })
    }
}

/// The text would pass [`MAX_LINES`], or the signing page's size.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TooLong {
    pub lines: usize,
}

/// Plan expiry in the plan text's own format, e.g. `D Mon YYYY, HH:MM UTC`.
pub fn readable_utc(unix: i64) -> String {
    chrono::DateTime::from_timestamp(unix, 0)
        .map(|d| d.format("%-d %b %Y, %H:%M UTC").to_string())
        .unwrap_or_default()
}

/// One address line per distinct address: `Safe 0x… on Base (8453) and
/// HyperEVM (999, not created yet), approved by 1 key: 0x…`. Base first, then by network name.
/// The line ends with the approval keys of each Safe at that address that has them
/// ([`approval_keys_words`]): a Safe not created yet always, a Safe that exists when Orbit has a
/// record ([`recorded_keys`]). The same keys on two networks are named once.
fn address_lines(safes: &[SafePart]) -> Vec<String> {
    let mut ordered: Vec<&SafePart> = safes.iter().collect();
    ordered.sort_by_key(|s| (s.chain != "base", crate::kit_chain::display_name(&s.chain)));
    let mut addresses: Vec<Address> = Vec::new();
    for s in &ordered {
        if !addresses.contains(&s.address) {
            addresses.push(s.address);
        }
    }
    addresses
        .into_iter()
        .map(|address| {
            let networks: Vec<String> = ordered
                .iter()
                .filter(|s| s.address == address)
                .map(|s| {
                    let name = crate::kit_chain::display_name(&s.chain);
                    if s.predicted {
                        format!("{name} ({}, not created yet)", s.chain_id)
                    } else {
                        format!("{name} ({})", s.chain_id)
                    }
                })
                .collect();
            let list = match networks.split_last() {
                Some((last, rest)) if !rest.is_empty() => {
                    format!("{} and {last}", rest.join(", "))
                }
                _ => networks.join(""),
            };
            // The keys of each Safe at this address that has them: a Safe not created yet is
            // created with them, a Safe that exists has them on record. The same keys on two
            // networks (in any order) are named once; a second, different set is named too,
            // never dropped. A Safe that exists without a record names none, as before.
            let same = |a: &[Address], b: &[Address]| {
                let (mut a, mut b) = (a.to_vec(), b.to_vec());
                a.sort();
                b.sort();
                a == b
            };
            let mut keys: Vec<(&[Address], u64)> = Vec::new();
            for s in ordered
                .iter()
                .filter(|s| s.address == address && (s.predicted || !s.owners.is_empty()))
            {
                if !keys
                    .iter()
                    .any(|(o, t)| *t == s.threshold && same(o, &s.owners))
                {
                    keys.push((s.owners.as_slice(), s.threshold));
                }
            }
            let keys: String = keys
                .into_iter()
                .map(|(owners, threshold)| approval_keys_words(owners, threshold))
                .collect();
            format!("Safe {} on {list}{keys}", address.to_checksum(None))
        })
        .collect()
}

/// Lines the text takes besides the address and plan lines: the first
/// line, the limits line and the check code.
const FIXED_LINES: usize = 3;

/// Whether a text with this many distinct addresses and plan lines fits, decided before anything is drafted.
pub fn fits(distinct_addresses: usize, plan_lines: usize) -> bool {
    FIXED_LINES + distinct_addresses + plan_lines <= MAX_LINES
}

/// The limits line names what changes. A carry-over keeps every signed rule and only adds Safes.
pub fn limits_head_carry_over(version: u64, added_networks: &[String]) -> String {
    let list = match added_networks.split_last() {
        Some((last, rest)) if !rest.is_empty() => format!("{} and {last}", rest.join(", ")),
        _ => added_networks.join(""),
    };
    let safes = if added_networks.len() == 1 {
        "Safe"
    } else {
        "Safes"
    };
    format!("Limits v{version}: unchanged, adding your {list} {safes}")
}

/// How the first limits' line ends, after the basic values and the currency.
pub const FIRST_LIMITS_REST: &str = "; your other first limits as shown to you";

/// First limits, drafted from the setup answers: the basic values in the signed line itself
/// ([`first_limits_basics`]), so the owner's wallet shows them; every other row is shown beside it.
pub fn limits_head_first(version: u64, basics: &str) -> String {
    format!("Limits v{version}: {basics}{FIRST_LIMITS_REST}")
}

/// The basic values of first limits, as the signed line says them: `at most 1000 per action and
/// 2500 per day, at most 4 actions an hour and 20 a day, review above 500 per action`
/// (or `, no review`). The digits are the limits document's own, the ones its rows show (the
/// action limits are the "Most actions per hour/day" rows), so every verifier rebuilds the same
/// words from the document the check code binds. A value that isn't a plain number is never put into the line:
/// the combined approval is refused and the limits are signed on their own.
pub fn first_limits_basics(doc: &crate::policy::global::GlobalMandate) -> Result<String, Refused> {
    fn plain(v: &str) -> Result<&str, Refused> {
        let ok = !v.is_empty()
            && v.len() <= 80
            && v.bytes().any(|b| b.is_ascii_digit())
            && v.bytes().all(|b| b.is_ascii_digit() || b == b'.')
            && v.bytes().filter(|b| *b == b'.').count() <= 1;
        if ok { Ok(v) } else { Err(LIMITS_NOT_PLAIN) }
    }
    let caps = &doc.global.caps;
    let review = match &doc.global.review {
        Some(r) if r.mode != crate::policy::mandate::ReviewMode::None => {
            format!("review above {} per action", plain(&r.above_per_tx)?)
        }
        _ => "no review".to_string(),
    };
    let cadence = &doc.global.cadence;
    Ok(format!(
        "at most {} per action and {} per day, at most {} actions an hour and {} a day, {review}",
        plain(&caps.per_tx)?,
        plain(&caps.daily_deployment)?,
        cadence.max_actions_per_hour,
        cadence.max_actions_per_day
    ))
}

/// The limits line with its currency: `…, counted in US dollars`, said right after the values
/// (before [`FIRST_LIMITS_REST`] on first limits).
pub fn limits_head_counted_in(head: &str, denomination: &str) -> String {
    let words = denomination_words(denomination);
    match head.strip_suffix(FIRST_LIMITS_REST) {
        Some(values) => format!("{values}, counted in {words}{FIRST_LIMITS_REST}"),
        None => format!("{head}, counted in {words}"),
    }
}

/// The exact combined text the owner signs, rebuilt from the staged
/// records. `plan_lines` are the plan's own short lines
/// (`funding_plan::signed_lines`); every cap stays bound through the plan
/// digest inside the check code. `limits_head` names what the limits do
/// ([`limits_head_carry_over`], [`limits_head_first`]).
pub fn combined_text(
    parts: &Parts,
    plan_lines: &[String],
    limits_head: &str,
    nonce: &str,
) -> Result<String, TooLong> {
    combined_text_with(parts, plan_lines, limits_head, &[], nonce)
}

/// The lines a combined text takes before any connections line: the first line, the address
/// lines, the plan lines, the limits line and the check code.
pub fn base_lines(parts: &Parts, plan_lines: &[String]) -> usize {
    FIXED_LINES + address_lines(&parts.safes).len() + plan_lines.len()
}

/// [`combined_text`] with the connections of the networks the limits first cover (F3), one
/// `Connections on <Network>: addresses` line each, after the limits line. The caller only passes the
/// lines that fit in [`MAX_LINES`] (`base_lines`); the exact lists are bound in the staged question.
pub fn combined_text_with(
    parts: &Parts,
    plan_lines: &[String],
    limits_head: &str,
    connection_lines: &[String],
    nonce: &str,
) -> Result<String, TooLong> {
    let mut lines = vec![FIRST_LINE.to_string()];
    lines.extend(address_lines(&parts.safes));
    lines.extend(plan_lines.iter().cloned());
    let until = readable_utc(parts.plan_expires_at);
    lines.push(if parts.safes.iter().any(|s| s.predicted) {
        format!(
            "{limits_head}; a Safe not created yet is covered only if created at exactly the address shown. Plan valid until {until}; limits stay until you sign new ones."
        )
    } else {
        format!(
            "{limits_head}. Plan valid until {until}; limits stay until you sign new ones."
        )
    });
    lines.extend(connection_lines.iter().cloned());
    lines.push(format!("Check code: {:#x}/{nonce}", parts.bundle()));
    if lines.len() > MAX_LINES {
        return Err(TooLong { lines: lines.len() });
    }
    let text = lines.join("\n");
    // A text the signing page would not take (too many keys to name, say) is never offered.
    if text.len() > crate::signing_page::MAX_MESSAGE_BYTES
        || !crate::signing_page::message_is_signable(&text)
    {
        return Err(TooLong { lines: lines.len() });
    }
    Ok(text)
}

/// Everything the combined text is rebuilt from, handed to activation so it rebuilds the text itself.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Signed {
    pub parts: Parts,
    pub plan_lines: Vec<String>,
    pub limits_head: String,
    /// F3: `Connections on <Network>: addresses`, one per network shown.
    pub connection_lines: Vec<String>,
    pub nonce: String,
}

impl Signed {
    pub fn text(&self) -> Result<String, TooLong> {
        combined_text_with(
            &self.parts,
            &self.plan_lines,
            &self.limits_head,
            &self.connection_lines,
            &self.nonce,
        )
    }
}

pub const TOO_LONG: Refused = Refused {
    code: "combined_too_long",
    message: "This spending plan and these limits don't fit in one short message to sign, so they are signed one after the other. Nothing was changed.",
};
/// A waiting limits proposal that changes the rules (or that this approval did not draft) is
/// signed on its own, where every change is shown.
pub const LIMITS_CHANGE_RULES: Refused = Refused {
    code: "combined_not_available",
    message: "These limits change your rules, so they are signed on their own, where you see every change. Nothing was changed.",
};
/// In first setup the combined approval is the owner page's.
pub const OWNER_PAGE_NEEDED: Refused = Refused {
    code: "owner_page_needed",
    message: "Before your first Safe exists, you approve this on your owner page. Nothing was changed.",
};
/// The wallets recorded for a Safe not created yet are not the ones that control the existing Safe now.
pub const OWNERS_DIFFER: Refused = Refused {
    code: "predicted_safe_owners_differ",
    message: "The wallets recorded for your new Safe aren't the ones that control your existing Safe now. Nothing was changed. Record the same wallets for the new network, then ask again.",
};
/// Limits were signed on this Orbit before but none are in force now (rolled back, or unloadable),
/// so new limits are signed on their own, not as first limits.
pub const LIMITS_NOT_IN_FORCE: Refused = Refused {
    code: "combined_not_available",
    message: "Limits were signed on this Orbit before but aren't in force now, so new limits are signed on their own, where you see every change. Nothing was changed.",
};
/// A basic value of the first limits isn't a plain number, so it can't go into the signed line.
pub const LIMITS_NOT_PLAIN: Refused = Refused {
    code: "combined_not_available",
    message: "These limits hold a value that can't be shown in one short message to sign, so they are signed on their own, where you see every one. Nothing was changed.",
};
pub const NOT_AVAILABLE: Refused = Refused {
    code: "combined_not_available",
    message: "There isn't both a spending plan and new limits waiting for you, so there is nothing to approve together. Nothing was changed.",
};
pub const EARLIER_INSTALL: Refused = Refused {
    code: "predicted_from_earlier_install",
    message: "Your Safe on that network will be set up the way an earlier Orbit version did it, so its limits can only be signed once it exists. Nothing was changed. Sign the spending plan and the limits one after the other.",
};
pub const FACTORY_NOT_PINNED: Refused = Refused {
    code: "factory_not_pinned",
    message: "The Safe factory on that network isn't the one Orbit checked, so Orbit can't tell where your Safe will be. Nothing was changed.",
};
pub const ADDRESS_CHANGED: Refused = Refused {
    code: "predicted_safe_changed",
    message: "The Safe address in this approval isn't the one your wallets create now. Nothing was changed. Ask again for a fresh approval.",
};
pub const OWNED_BY_OTHERS: Refused = Refused {
    code: "predicted_safe_not_yours",
    message: "A Safe already at that address isn't controlled by your recorded wallets. Nothing was changed.",
};
pub const SETUP_INPUTS_UNREADABLE: Refused = Refused {
    code: "setup_inputs_unreadable",
    message: "Orbit couldn't read the wallets recorded for your setup, so it can't check this approval. Nothing was changed. Try again in a moment.",
};
pub const SIGNATURE_INVALID: Refused = Refused {
    code: "owner_signature_invalid",
    message: "That signature isn't from a wallet that controls these Safes, or it was made for a different message. Nothing was changed.",
};
pub const OPERATOR_SIGNATURE: Refused = Refused {
    code: "operator_signature",
    message: "That signature is from a wallet Orbit keeps on this computer, which never counts as yours. Nothing was changed.",
};
/// The signer isn't among the owners of every Safe the approval covers.
pub const NO_COMMON_OWNER: Refused = Refused {
    code: "no_common_owner",
    message: "This approval needs one approval key that can approve for every wallet it covers, and this signature isn't from one. Nothing was changed.",
};
pub const NETWORK_UNREADABLE: Refused = Refused {
    code: "owners_unreadable",
    message: "Orbit couldn't check who controls this Safe right now. Nothing was changed. Try again in a moment.",
};

/// The checks on a Safe not created yet that need no signature: the seed
/// isn't an older install's, the live factory is the pinned one, it creates
/// the Safe at exactly the signed address, and a contract already there is
/// owned exactly as recorded. Whether the signer is among the seed's owners
/// is the signature check's ([`verify_predicted_signer`]).
pub fn check_predicted(
    seed: &super::deploy::SafeSeed,
    proxy_creation_code: &[u8],
    signed: Address,
    deployed: Option<(&[Address], U256)>,
) -> Result<(), Refused> {
    if keccak256(proxy_creation_code) != super::deploy::PROXY_CREATION_CODE_HASH {
        return Err(FACTORY_NOT_PINNED);
    }
    check_against_code(seed, proxy_creation_code, signed, deployed)
}

/// [`check_predicted`] past the pinned-factory check.
fn check_against_code(
    seed: &super::deploy::SafeSeed,
    proxy_creation_code: &[u8],
    signed: Address,
    deployed: Option<(&[Address], U256)>,
) -> Result<(), Refused> {
    if seed.continues_earlier_release(proxy_creation_code) {
        return Err(EARLIER_INSTALL);
    }
    if seed.predict(proxy_creation_code) != signed {
        return Err(ADDRESS_CHANGED);
    }
    if let Some((owners, threshold)) = deployed
        && !super::predicted_safe::owners_match(owners, threshold, seed)
    {
        return Err(OWNED_BY_OTHERS);
    }
    Ok(())
}

/// The seed a Safe not created yet on `chain` is made from: the wallets
/// recorded for that network, or (the same wallets own the Safe on every
/// network) the ones recorded on Base. Unreadable or absent fails closed.
pub fn recorded_seed_for(
    state_dir: &std::path::Path,
    chain: &str,
    operator: Address,
) -> Result<super::deploy::SafeSeed, Refused> {
    let store = super::quick_setup::Store::new(state_dir.join("quick-setup"));
    let read = |c: &str| super::quick_setup::recorded_seed(&store, c, operator);
    match read(chain).map_err(|_| SETUP_INPUTS_UNREADABLE)? {
        Some(seed) => Ok(seed),
        None => read("base")
            .map_err(|_| SETUP_INPUTS_UNREADABLE)?
            .ok_or(SETUP_INPUTS_UNREADABLE),
    }
}

/// The currency the combined approval's limits are denominated in, bound into the staged question
/// and the signed text, and kept beside the limits by version. Identified by the
/// accounting-currency token's address on its chain: `usd-reference` (the oracle's US-dollar
/// reference, address zero), `usdc` (the chain's canonical USDC, `chain::assets::usdc_for`),
/// otherwise `token:<chain id>:<address>`. Never a symbol. `unknown` only when no governed Safe
/// exists yet; it never covers a Safe.
///
/// One record per signed document, keyed by its version and the keccak of its proposal bytes, and
/// bound to the activation that wrote it (`activation_keccak`). Written only by the activation
/// commit, after the limits are written.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct Denomination {
    version: u64,
    mandate_keccak: String,
    activation_keccak: String,
    denomination: String,
}

/// No governed Safe exists to read the currency from (first setup).
pub const UNKNOWN_DENOMINATION: &str = "unknown";

fn denomination_dir(state: &std::path::Path) -> std::path::PathBuf {
    state.join("mandates").join("setup-approval-currency")
}

fn denomination_path(
    state: &std::path::Path,
    version: u64,
    mandate_keccak: alloy::primitives::B256,
) -> std::path::PathBuf {
    denomination_dir(state).join(format!("v{version}-{mandate_keccak:x}.json"))
}

/// The denomination of a module whose accounting currency is `acct` on
/// `chain_id`.
pub fn denomination_of(chain_id: u64, acct: Address) -> String {
    if acct.is_zero() {
        return "usd-reference".into();
    }
    if crate::chain::assets::usdc_for(chain_id).is_some_and(|u| u == acct) {
        return "usdc".into();
    }
    format!("token:{chain_id}:{acct:#x}")
}

/// The denomination as the signed text names it.
pub fn denomination_words(d: &str) -> String {
    match d {
        "usd-reference" => "US dollars".into(),
        "usdc" => "USDC".into(),
        other => match other.strip_prefix("token:").and_then(|t| t.split_once(':')) {
            Some((chain_id, address)) => format!("the token {address} on chain {chain_id}"),
            None => other.into(),
        },
    }
}

/// The denomination record of one activation, staged before the limits are written and published
/// only once they are ([`StagedDenomination::commit`], an atomic rename). Dropped uncommitted, it
/// leaves nothing behind.
pub struct StagedDenomination {
    staged: tempfile::NamedTempFile,
    path: std::path::PathBuf,
}

impl StagedDenomination {
    /// Publish the record. Run by the activation commit right after the
    /// limits are written.
    pub fn commit(self) -> Result<(), String> {
        self.staged
            .persist(&self.path)
            .map(|_| ())
            .map_err(|e| e.error.to_string())
    }
}

/// Stage the denomination the limits of `version` (proposal bytes hashing
/// to `mandate_keccak`, activated with `activation_keccak`) were signed in:
/// the value bound into the question, recorded unchanged.
pub fn stage_denomination(
    state: &std::path::Path,
    version: u64,
    mandate_keccak: alloy::primitives::B256,
    activation_keccak: &str,
    denomination: &str,
) -> Result<StagedDenomination, String> {
    use std::io::Write as _;
    let d = Denomination {
        version,
        mandate_keccak: format!("{mandate_keccak:#x}"),
        activation_keccak: activation_keccak.into(),
        denomination: denomination.into(),
    };
    let dir = denomination_dir(state);
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let mut staged = tempfile::Builder::new()
        .prefix(".staged-")
        .tempfile_in(&dir)
        .map_err(|e| e.to_string())?;
    staged
        .write_all(&serde_json::to_vec(&d).map_err(|e| e.to_string())?)
        .and_then(|_| staged.as_file().sync_all())
        .map_err(|e| e.to_string())?;
    Ok(StagedDenomination {
        staged,
        path: denomination_path(state, version, mandate_keccak),
    })
}

/// Stage and publish at once: test fixtures only (production publishes
/// from the activation commit).
#[cfg(test)]
pub fn record_denomination(
    state: &std::path::Path,
    version: u64,
    mandate_keccak: alloy::primitives::B256,
    activation_keccak: &str,
    denomination: &str,
) -> Result<(), String> {
    stage_denomination(
        state,
        version,
        mandate_keccak,
        activation_keccak,
        denomination,
    )?
    .commit()
}

/// The one pinned equivalence: the oracle's US-dollar reference and the chain's canonical USDC
/// (`usdc_for`) count as the same denomination; every other token matches only itself, by address
/// on its chain. `unknown` matches nothing.
pub fn same_denomination(a: &str, b: &str) -> bool {
    let dollars = |d: &str| d == "usd-reference" || d == "usdc";
    a != UNKNOWN_DENOMINATION && b != UNKNOWN_DENOMINATION && (a == b || (dollars(a) && dollars(b)))
}

/// Whether a created Safe whose module counts value in `denomination` is covered by the active
/// limits `g1`: a record of exactly this activation (its version and the activation stamped into
/// it) in the same denomination ([`same_denomination`]). Unreadable, missing, `unknown`, another
/// version or another activation: not covered (fail closed). Nothing here ever sets the currency.
pub fn currency_covers(
    state: &std::path::Path,
    g1: &crate::policy::global::GlobalMandate,
    denomination: &str,
) -> bool {
    let version = g1.mandate.version;
    let Some(activation) = g1.mandate.activation_keccak.as_deref() else {
        return false;
    };
    let Ok(entries) = std::fs::read_dir(denomination_dir(state)) else {
        return false;
    };
    let prefix = format!("v{version}-");
    entries.filter_map(|e| e.ok()).any(|e| {
        e.file_name()
            .to_str()
            .is_some_and(|n| n.starts_with(&prefix) && n.ends_with(".json"))
            && std::fs::read(e.path())
                .ok()
                .and_then(|raw| serde_json::from_slice::<Denomination>(&raw).ok())
                .is_some_and(|d| {
                    d.version == version
                        && d.activation_keccak == activation
                        && e.file_name().to_str()
                            == Some(&format!(
                                "v{version}-{}.json",
                                d.mandate_keccak.trim_start_matches("0x")
                            ))
                        && same_denomination(&d.denomination, denomination)
                })
    })
}

/// A module's denomination read on Orbit's REFERENCE connection for
/// `chain` (never one the agent configures), after the chain id matches.
#[cfg(feature = "write")]
pub async fn reference_denomination(chain: &str, module: Address) -> Result<String, Refused> {
    reference_denomination_or_missing(chain, module)
        .await
        .map_err(|e| {
            if e.code == MODULE_NOT_CREATED.code {
                CURRENCY_UNREADABLE
            } else {
                e
            }
        })
}

/// As [`reference_denomination`], but a module with no code yet is [`MODULE_NOT_CREATED`].
#[cfg(feature = "write")]
async fn reference_denomination_or_missing(
    chain: &str,
    module: Address,
) -> Result<String, Refused> {
    use alloy::providers::Provider as _;
    let chain_id = crate::chain::chain_id_for(chain).ok_or(CURRENCY_UNREADABLE)?;
    let bound = std::time::Duration::from_secs(10);
    let reference = super::reference_rpc::reference_provider(chain)
        .await
        .ok_or(CURRENCY_UNREADABLE)?;
    let id = tokio::time::timeout(bound, reference.get_chain_id())
        .await
        .map_err(|_| CURRENCY_UNREADABLE)?
        .map_err(|_| CURRENCY_UNREADABLE)?;
    if id != chain_id {
        return Err(CURRENCY_UNREADABLE);
    }
    let read = tokio::time::timeout(
        bound,
        crate::chain::module::IMakinaXModule::new(module, &reference)
            .accountingCurrency()
            .call(),
    )
    .await
    .map_err(|_| CURRENCY_UNREADABLE)?;
    match read {
        Ok(acct) => Ok(denomination_of(chain_id, acct)),
        // No code at the module on the reference connection: the setup batch has not created it.
        Err(_) => match tokio::time::timeout(bound, reference.get_code_at(module)).await {
            Ok(Ok(code)) if code.is_empty() => Err(MODULE_NOT_CREATED),
            _ => Err(CURRENCY_UNREADABLE),
        },
    }
}

/// The currency of a configured Safe whose module the setup batch has not created yet: the one the
/// prepared setup plan leaves it with. Without a prepared plan it stays unreadable.
#[cfg(feature = "write")]
fn planned_denomination(state: &std::path::Path, chain: &str) -> Result<String, Refused> {
    let chain_id = crate::chain::chain_id_for(chain).ok_or(CURRENCY_UNREADABLE)?;
    match super::setup_plan::load(state, chain) {
        Ok(Some(_)) => Ok(denomination_of(
            chain_id,
            super::setup_batch::PLANNED_ACCOUNTING_CURRENCY,
        )),
        _ => Err(CURRENCY_UNREADABLE),
    }
}

/// The one denomination the configured Safes `names` count value in, each read on Orbit's reference
/// connection ([`reference_denomination`]), all at once under one deadline: `None` for no Safe,
/// [`CURRENCY_MIXED`] when two differ (the pinned dollar equivalence aside), [`CURRENCY_UNREADABLE`]
/// when one can't be read.
#[cfg(feature = "write")]
pub async fn configured_denomination(
    settings: &crate::settings::Settings,
    names: &[String],
) -> Result<Option<String>, Refused> {
    let mut reads: Vec<ReadFut> = Vec::with_capacity(names.len());
    for name in names {
        let cfg = settings.machines.get(name).ok_or(CURRENCY_UNREADABLE)?;
        let (chain, module) = (cfg.chain.clone(), cfg.module);
        let state = settings.state_dir();
        reads.push(Box::pin(async move {
            match reference_denomination_or_missing(&chain, module).await {
                Err(e) if e.code == MODULE_NOT_CREATED.code => planned_denomination(&state, &chain),
                other => other,
            }
        }));
    }
    denomination_of_reads(reads, currency_read_deadline()).await
}

/// The one overall deadline for the Safes' currency reads: the existing owner-read bound.
#[cfg(feature = "write")]
fn currency_read_deadline() -> std::time::Duration {
    crate::owner::owner_read_bound()
}

/// One Safe's currency read.
#[cfg(feature = "write")]
type ReadFut = std::pin::Pin<Box<dyn std::future::Future<Output = Result<String, Refused>> + Send>>;

/// The Safes' currency reads run together under one overall deadline (callers hold `send_lock`, so
/// they must not add up). Past the deadline it refuses as unreadable (fail closed). Two readable
/// currencies that differ are [`CURRENCY_MIXED`] whatever else failed; otherwise any unreadable
/// read refuses as [`CURRENCY_UNREADABLE`].
#[cfg(feature = "write")]
async fn denomination_of_reads(
    reads: Vec<ReadFut>,
    deadline: std::time::Duration,
) -> Result<Option<String>, Refused> {
    let results = tokio::time::timeout(deadline, futures::future::join_all(reads))
        .await
        .map_err(|_| CURRENCY_UNREADABLE)?;
    let mut found: Option<String> = None;
    let mut unreadable = false;
    for r in results {
        match r {
            Err(_) => unreadable = true,
            Ok(d) => match &found {
                None => found = Some(d),
                Some(f) if !same_denomination(f, &d) => return Err(CURRENCY_MIXED),
                Some(_) => {}
            },
        }
    }
    if unreadable {
        return Err(CURRENCY_UNREADABLE);
    }
    Ok(found)
}

/// Internal: the module has no code yet. Never returned to a caller; see [`planned_denomination`].
const MODULE_NOT_CREATED: Refused = Refused {
    code: "module_not_created",
    message: "",
};
pub const CURRENCY_UNREADABLE: Refused = Refused {
    code: "limits_currency_unreadable",
    message: "Orbit couldn't confirm which currency your Safes count value in, so nothing was changed. Try again in a moment.",
};
/// Before a Safe exists, its currency must be fixed by the prepared setup plan, or the two signatures are used.
pub const CURRENCY_NOT_PLANNED: Refused = Refused {
    code: "combined_not_available",
    message: "Your setup doesn't fix yet which currency your new Safe counts value in, so the spending plan and the limits are signed one after the other. Nothing was changed.",
};
pub const CURRENCY_MIXED: Refused = Refused {
    code: "combined_not_available",
    message: "Your Safes count value in different currencies, so these limits are signed on their own. Nothing was changed.",
};

/// The plain refusal for a Safe whose currency, read, does not match the record of the currency
/// the limits were signed in. Also shown when that record is missing; signing the limits again records it.
pub const CURRENCY_DIFFERS: &str = "Orbit can't confirm your new Safe counts value in the currency your limits were signed in, so only withdrawals and exits run on it for now. Sign your limits again, including this Safe, and it runs normally.";

/// The Safe's currency could not be read just now. A retry fixes it; signing again is not needed.
pub const CURRENCY_CHECK_UNREADABLE: &str = "Orbit couldn't check which currency your new Safe counts value in just now, so only withdrawals and exits run on it for now. Try again in a moment.";

/// The refusal for a Safe signed before it existed, from its currency
/// `read` on Orbit's reference connection (`None`: unreadable) and whether
/// the record of the signed currency `covers` it: `None` when covered.
pub fn predicted_currency_words(
    read: Option<&str>,
    covers: impl FnOnce(&str) -> bool,
) -> Option<&'static str> {
    match read {
        None => Some(CURRENCY_CHECK_UNREADABLE),
        Some(d) if covers(d) => None,
        Some(_) => Some(CURRENCY_DIFFERS),
    }
}

/// A Safe not created yet, approved at an address the recorded wallets create it at. Its setup
/// skips the limits step only while the recorded wallets still make that same address.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct Approved {
    chain_id: u64,
    address: Address,
    owners: Vec<Address>,
    threshold: u64,
    operator: Address,
    /// The address an install upgraded from an earlier release has its Safe at for this operator
    /// ([`super::deploy::legacy_operator_safe`]). The address the wallets make changes only if a
    /// Safe there joins the earlier Safes; any other Safe created since leaves the address as approved.
    legacy_address: Address,
}

fn approved_path(state: &std::path::Path) -> std::path::PathBuf {
    state.join("mandates").join("predicted-approved.json")
}

fn approved(state: &std::path::Path) -> Result<Vec<Approved>, ()> {
    match std::fs::read(approved_path(state)) {
        Ok(raw) => serde_json::from_slice(&raw).map_err(|_| ()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Vec::new()),
        Err(_) => Err(()),
    }
}

/// Record that `address` on `chain_id` was checked against `seed` (the
/// pinned factory makes it from exactly these inputs).
pub fn record_predicted_approved(
    state: &std::path::Path,
    chain_id: u64,
    address: Address,
    seed: &super::deploy::SafeSeed,
    proxy_creation_code: &[u8],
) -> Result<(), String> {
    let mut all = approved(state).map_err(|_| "unreadable".to_string())?;
    let entry = Approved {
        chain_id,
        address,
        owners: seed.owners.clone(),
        threshold: seed.threshold,
        operator: seed.operator,
        legacy_address: super::deploy::legacy_operator_safe(proxy_creation_code, seed.operator),
    };
    if all.contains(&entry) {
        return Ok(());
    }
    all.push(entry);
    let path = approved_path(state);
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    }
    crate::perms::write_private(&path, &serde_json::to_vec(&all).map_err(|e| e.to_string())?)
        .map_err(|e| e.to_string())
}

/// Whether the limits' entry for a Safe not created yet covers the Safe its setup will create: the
/// entry's address was approved for exactly the wallets recorded now and for the agent key
/// `operator` this Orbit uses now. A replaced key makes the Safe at another address, so the entry
/// covers nothing. Anything unreadable: not covered.
pub fn predicted_approval_covers(
    state: &std::path::Path,
    b: &crate::policy::overlay_scope::SafeBinding,
    operator: Address,
) -> bool {
    let Ok(all) = approved(state) else {
        return false;
    };
    all.iter()
        .filter(|a| a.chain_id == b.chain_id && a.address == b.safe && a.operator == operator)
        .any(|a| {
            recorded_seed_for(state, &b.chain, a.operator).is_ok_and(|seed| {
                seed.owners == a.owners
                    && seed.threshold == a.threshold
                    && !seed.earlier_safes.contains(&a.legacy_address)
            })
        })
}

/// The wallets and approval threshold a Safe not created yet on `chain`
/// would be created with, from the recorded setup answers.
pub fn predicted_owners(
    state_dir: &std::path::Path,
    chain: &str,
    operator: Address,
) -> Result<(Vec<Address>, u64), Refused> {
    let seed = recorded_seed_for(state_dir, chain, operator)?;
    Ok((seed.owners, seed.threshold))
}

/// An existing, confirmed Safe's wallets and threshold, read on chain: its owners as pinned (the
/// chain agreed with the record), and the threshold from Orbit's reference connections, which must
/// report the same wallets and the recorded threshold. Unreadable refuses; recorded answers are never used.
#[cfg(feature = "write")]
pub async fn source_owners(
    ctx: &crate::pipeline::PipelineCtx,
    name: &str,
) -> Result<(Vec<Address>, u64), Refused> {
    let cfg = ctx.settings.machines.get(name).ok_or(NETWORK_UNREADABLE)?;
    let (mut pinned, recorded_threshold) = crate::owner::owner_pin_gate::recorded_set(ctx, name)
        .await
        .map_err(|_| NETWORK_UNREADABLE)?;
    let (mut live, threshold) = tokio::time::timeout(
        crate::owner::owner_read_bound(),
        super::reference_rpc::agreed_owner_set(&cfg.chain, cfg.safe, 1),
    )
    .await
    .map_err(|_| NETWORK_UNREADABLE)?
    .map_err(|_| NETWORK_UNREADABLE)?;
    pinned.sort();
    live.sort();
    if pinned != live || recorded_threshold != threshold {
        return Err(NETWORK_UNREADABLE);
    }
    Ok((pinned, threshold))
}

/// The seed must be created with exactly the existing Safe's wallets and threshold.
pub fn owners_match_source(
    seed: &super::deploy::SafeSeed,
    source: Option<&(Vec<Address>, u64)>,
) -> Result<(), Refused> {
    let Some((owners, threshold)) = source else {
        return Ok(());
    };
    let mut mine = seed.owners.clone();
    mine.sort();
    let mut theirs = owners.clone();
    theirs.sort();
    if mine != theirs || seed.threshold != *threshold {
        return Err(OWNERS_DIFFER);
    }
    Ok(())
}

/// Verify the combined signature for a Safe not created yet on `chain` (`chain_id`), signed at
/// `signed`. The factory code, the code at the address and a contract's owners are read on Orbit's
/// reference connection (never one the agent configures), after the connection's chain id matches;
/// the creation code must be the pinned one. Then every [`check_predicted`] check, the seed
/// against an existing confirmed Safe (`source`), and the signature against the seed's owners (a
/// contract signer classified on two connections). Returns the signer.
#[cfg(feature = "write")]
#[allow(clippy::too_many_arguments)]
pub async fn verify_predicted_signer(
    ctx: &crate::pipeline::PipelineCtx,
    chain: &str,
    chain_id: u64,
    signed: Address,
    message: &str,
    signature: &[u8],
    signer_address: Option<Address>,
    source: Option<&(Vec<Address>, u64)>,
) -> Result<Address, Refused> {
    use alloy::providers::Provider as _;
    let operator = ctx
        .operator
        .filter(|a| !a.is_zero())
        .ok_or(SETUP_INPUTS_UNREADABLE)?;
    let seed = recorded_seed_for(&ctx.settings.state_dir(), chain, operator)?;
    owners_match_source(&seed, source)?;
    let bound = crate::owner::owner_read_bound();
    let reference = super::reference_rpc::reference_provider(chain)
        .await
        .ok_or(NETWORK_UNREADABLE)?;
    let read_id = tokio::time::timeout(bound, reference.get_chain_id())
        .await
        .map_err(|_| NETWORK_UNREADABLE)?
        .map_err(|_| NETWORK_UNREADABLE)?;
    if read_id != chain_id {
        return Err(NETWORK_UNREADABLE);
    }
    let code = tokio::time::timeout(bound, super::quick_setup::proxy_creation_code(&reference))
        .await
        .map_err(|_| NETWORK_UNREADABLE)?
        .map_err(|_| NETWORK_UNREADABLE)?;
    let at_address = tokio::time::timeout(bound, reference.get_code_at(signed))
        .await
        .map_err(|_| NETWORK_UNREADABLE)?
        .map_err(|_| NETWORK_UNREADABLE)?;
    let deployed = if at_address.is_empty() {
        None
    } else {
        let s = super::predicted_safe::IPredictedSafeOwners::new(signed, &reference);
        let owners = tokio::time::timeout(bound, s.getOwners().call())
            .await
            .map_err(|_| NETWORK_UNREADABLE)?
            .map_err(|_| NETWORK_UNREADABLE)?;
        let threshold = tokio::time::timeout(bound, s.getThreshold().call())
            .await
            .map_err(|_| NETWORK_UNREADABLE)?
            .map_err(|_| NETWORK_UNREADABLE)?;
        Some((owners, threshold))
    };
    check_predicted(
        &seed,
        &code,
        signed,
        deployed.as_ref().map(|(o, t)| (o.as_slice(), *t)),
    )?;
    let configured = ctx.providers.get(chain).ok();
    if let Some(p) = configured {
        let id = tokio::time::timeout(bound, p.get_chain_id())
            .await
            .map_err(|_| NETWORK_UNREADABLE)?
            .map_err(|_| NETWORK_UNREADABLE)?;
        if id != chain_id {
            return Err(NETWORK_UNREADABLE);
        }
    }
    let signer = crate::owner::verify_signature_bounded(
        configured.unwrap_or(&reference),
        chain,
        &seed.owners,
        message,
        signature,
        signer_address,
        "the setup approval",
    )
    .await
    .map_err(|e| match e {
        crate::Error::Rpc(_) => NETWORK_UNREADABLE,
        _ => NO_COMMON_OWNER,
    })?;
    // What the setup step's skip is checked against later.
    if let Err(e) =
        record_predicted_approved(&ctx.settings.state_dir(), chain_id, signed, &seed, &code)
    {
        tracing::warn!(error = %e, "could not record the approved Safe address");
    }
    Ok(signer)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::onboard::deploy::SafeSeed;
    use alloy::signers::{SignerSync, local::PrivateKeySigner};

    /// The first-limits head of a document with the usual basic values.
    fn first_head(version: u64) -> String {
        limits_head_first(
            version,
            "at most 1000 per action and 2500 per day, at most 4 actions an hour and 20 a day, review above 500 per action",
        )
    }

    const SAFE: &str = "0x00000000000000000000000000000000000000a9";
    const KEY_1: Address = Address::with_last_byte(0x51);
    const KEY_2: Address = Address::with_last_byte(0x52);

    /// The currency reads run together under one overall deadline: three reads of 6 s finish in 6 s
    /// (sequential would be 18 s, past the 10 s bound); one that never answers refuses at the bound.
    #[cfg(feature = "write")]
    #[tokio::test(start_paused = true)]
    async fn currency_reads_run_together_under_one_deadline() {
        use std::time::Duration;
        // The deadline the reads really use is the existing owner-read bound.
        let bound = currency_read_deadline();
        assert_eq!(
            bound,
            Duration::from_secs(crate::owner::OWNER_READ_TIMEOUT_S)
        );
        let slow = |d: &'static str| async move {
            tokio::time::sleep(Duration::from_secs(6)).await;
            Ok::<String, Refused>(d.to_string())
        };
        let start = tokio::time::Instant::now();
        let got = denomination_of_reads(
            vec![
                Box::pin(slow("usdc")),
                Box::pin(slow("usd-reference")),
                Box::pin(slow("usdc")),
            ],
            bound,
        )
        .await;
        assert_eq!(got, Ok(Some("usdc".to_string())));
        assert!(
            start.elapsed() < Duration::from_secs(7),
            "{:?}",
            start.elapsed()
        );

        let start = tokio::time::Instant::now();
        let hung: ReadFut = Box::pin(async {
            std::future::pending::<()>().await;
            Ok("usdc".to_string())
        });
        let got = denomination_of_reads(vec![Box::pin(slow("usdc")), hung], bound).await;
        assert_eq!(got, Err(CURRENCY_UNREADABLE));
        assert!(start.elapsed() <= bound + Duration::from_millis(1));

        // Two currencies: mixed, even when another read failed.
        let got = denomination_of_reads(
            vec![
                Box::pin(slow("usdc")),
                Box::pin(async { Err(CURRENCY_UNREADABLE) }),
                Box::pin(slow(
                    "token:8453:0x00000000000000000000000000000000000000ee",
                )),
            ],
            bound,
        )
        .await;
        assert_eq!(got, Err(CURRENCY_MIXED));
        // No Safe: nothing to read.
        assert_eq!(denomination_of_reads(Vec::new(), bound).await, Ok(None));
    }

    fn parts(predicted_hyperevm: bool, same_address: bool) -> Parts {
        let a: Address = SAFE.parse().unwrap();
        let b: Address = "0x00000000000000000000000000000000000000b7"
            .parse()
            .unwrap();
        Parts {
            plan_digest: B256::repeat_byte(1),
            plan_expires_at: 1_795_010_400,
            proposal_id: "prop_1".into(),
            mandate_keccak: B256::repeat_byte(2),
            safes: vec![
                SafePart::existing("base".into(), 8453, a, vec![], 0),
                SafePart {
                    chain: "hyperevm".into(),
                    chain_id: 999,
                    address: if same_address { a } else { b },
                    predicted: predicted_hyperevm,
                    owners: if predicted_hyperevm {
                        vec![KEY_1]
                    } else {
                        vec![]
                    },
                    threshold: u64::from(predicted_hyperevm),
                },
            ],
        }
    }

    fn plan_lines(n: usize) -> Vec<String> {
        (0..n).map(|i| format!("Net{i}: 0.01 ETH")).collect()
    }

    #[test]
    fn the_text_names_every_safe_the_chain_id_and_not_created_yet() {
        let text = combined_text(
            &parts(true, true),
            &plan_lines(2),
            &limits_head_carry_over(3, &["HyperEVM".into()]),
            "n0nce",
        )
        .unwrap();
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(lines[0], FIRST_LINE);
        assert_eq!(
            lines[1],
            format!(
                "Safe {} on Base (8453) and HyperEVM (999, not created yet), approved by 1 key: {}",
                SAFE.parse::<Address>().unwrap().to_checksum(None),
                KEY_1.to_checksum(None)
            )
        );
        assert!(lines[4].starts_with("Limits v3: unchanged, adding your HyperEVM Safe; a Safe not created yet is covered only if created at exactly the address shown. Plan valid until "));
        assert!(lines[4].ends_with("; limits stay until you sign new ones."));
        assert_eq!(
            lines[5],
            format!("Check code: {:#x}/n0nce", parts(true, true).bundle())
        );
        assert_eq!(lines.len(), 6);
    }

    /// Up to 8 lines; above that the two signatures.
    #[test]
    fn the_text_is_at_most_eight_lines() {
        // Different addresses take a line each: 1 + 2 + 3 + 1 + 1 = 8.
        let text = combined_text(&parts(true, false), &plan_lines(3), &first_head(1), "n").unwrap();
        assert_eq!(text.lines().count(), MAX_LINES);
        assert_eq!(
            combined_text(&parts(true, false), &plan_lines(4), &first_head(1), "n"),
            Err(TooLong { lines: 9 })
        );
        // One address line leaves room for the plan's own three lines.
        assert_eq!(
            combined_text(&parts(true, true), &plan_lines(3), &first_head(1), "n")
                .unwrap()
                .lines()
                .count(),
            7
        );
    }

    fn first_setup(owners: Vec<Address>, threshold: u64) -> Parts {
        Parts {
            plan_digest: B256::repeat_byte(1),
            plan_expires_at: 1_795_010_400,
            proposal_id: "prop_1".into(),
            mandate_keccak: B256::repeat_byte(2),
            safes: vec![SafePart::not_created_yet(
                "base".into(),
                8453,
                SAFE.parse().unwrap(),
                owners,
                threshold,
            )],
        }
    }

    /// The signed text names the approval keys of a Safe not created yet, in full, on the Safe's
    /// own line: no line is added.
    #[test]
    fn a_safe_not_created_yet_is_signed_with_its_approval_keys() {
        let one = combined_text(
            &first_setup(vec![KEY_1], 1),
            &plan_lines(1),
            &first_head(1),
            "n",
        )
        .unwrap();
        assert_eq!(
            one.lines().nth(1).unwrap(),
            "Safe 0x00000000000000000000000000000000000000A9 on Base (8453, not created yet), approved by 1 key: 0x0000000000000000000000000000000000000051"
        );
        let two = combined_text(
            &first_setup(vec![KEY_1, KEY_2], 1),
            &plan_lines(1),
            &first_head(1),
            "n",
        )
        .unwrap();
        assert_eq!(
            two.lines().nth(1).unwrap(),
            "Safe 0x00000000000000000000000000000000000000A9 on Base (8453, not created yet), approved by 1 of 2 keys: 0x0000000000000000000000000000000000000051, 0x0000000000000000000000000000000000000052"
        );
        assert_eq!(one.lines().count(), two.lines().count());
        assert_eq!(
            approval_keys_words(&[KEY_1, KEY_2], 2),
            ", approved by 2 of 2 keys: 0x0000000000000000000000000000000000000051, 0x0000000000000000000000000000000000000052"
        );
        // A Safe that exists without a record names no keys, as before.
        let existing =
            combined_text(&parts(false, true), &plan_lines(1), &first_head(1), "n").unwrap();
        assert!(!existing.contains("approved by"), "{existing}");
    }

    fn created(owners: Vec<Address>, threshold: u64) -> Parts {
        Parts {
            safes: vec![SafePart::existing(
                "base".into(),
                8453,
                SAFE.parse().unwrap(),
                owners,
                threshold,
            )],
            ..first_setup(vec![], 0)
        }
    }

    /// A Safe that exists is named with the keys Orbit has on record for it, on its own line: one
    /// key, two keys, 1 of 2. No line is added.
    #[test]
    fn a_created_safe_with_a_record_is_signed_with_its_approval_keys() {
        let text = |p: &Parts| combined_text(p, &plan_lines(1), &first_head(1), "n").unwrap();
        let one = text(&created(vec![KEY_1], 1));
        assert_eq!(
            one.lines().nth(1).unwrap(),
            "Safe 0x00000000000000000000000000000000000000A9 on Base (8453), approved by 1 key: 0x0000000000000000000000000000000000000051"
        );
        let two = text(&created(vec![KEY_1, KEY_2], 1));
        assert_eq!(
            two.lines().nth(1).unwrap(),
            "Safe 0x00000000000000000000000000000000000000A9 on Base (8453), approved by 1 of 2 keys: 0x0000000000000000000000000000000000000051, 0x0000000000000000000000000000000000000052"
        );
        let both = text(&created(vec![KEY_1, KEY_2], 2));
        assert!(both.contains(", approved by 2 of 2 keys: "), "{both}");
        let none = text(&created(vec![], 0));
        for t in [&one, &two, &both] {
            assert_eq!(t.lines().count(), none.lines().count());
            assert!(t.is_ascii() && !t.contains('\r'));
        }
        // The same keys on two networks at one address are named once, whatever their order.
        let mut twice = created(vec![KEY_1, KEY_2], 1);
        twice.safes.push(SafePart::not_created_yet(
            "hyperevm".into(),
            999,
            SAFE.parse().unwrap(),
            vec![KEY_2, KEY_1],
            1,
        ));
        let line = text(&twice).lines().nth(1).unwrap().to_string();
        assert_eq!(line.matches("approved by").count(), 1, "{line}");
        // The page is shown the same keys the text names.
        let shown = created(vec![KEY_1, KEY_2], 1).shown();
        assert_eq!(
            shown["safes"][0]["owners"],
            serde_json::json!([KEY_1.to_checksum(None), KEY_2.to_checksum(None)])
        );
        assert_eq!(shown["safes"][0]["threshold"], 1);
    }

    /// A Safe that exists without a record: the text, the check code and the shown parts are
    /// exactly what 0.1.12 as sealed gave (no keys named, none bound, none shown).
    #[test]
    fn a_created_safe_without_a_record_is_unchanged() {
        let p = created(vec![], 0);
        let text = combined_text(&p, &plan_lines(1), &first_head(1), "n").unwrap();
        assert_eq!(
            text,
            format!(
                "Orbit setup approval: spending plan and limits\n\
                 Safe 0x00000000000000000000000000000000000000A9 on Base (8453)\n\
                 Net0: 0.01 ETH\n\
                 Limits v1: at most 1000 per action and 2500 per day, at most 4 actions an hour and 20 a day, review above 500 per action; your other first limits as shown to you. Plan valid until {}; limits stay until you sign new ones.\n\
                 Check code: {:#x}/n",
                readable_utc(1_795_010_400),
                p.bundle()
            )
        );
        // The check code as sealed in 456031cd (the bundle's bytes are unchanged there).
        assert_eq!(format!("{:#x}", p.bundle()), SEALED_NO_KEYS_BUNDLE);
        let shown = p.shown();
        assert!(shown["safes"][0].get("owners").is_none());
        assert!(shown["safes"][0].get("threshold").is_none());
    }

    /// keccak("orbit-setup-approval/2\n" ‖ JCS) of the fixture with `owners: [], threshold: 0`,
    /// computed outside this code (`cast keccak`) over the bytes the sealed 0.1.12 bundles.
    const SEALED_NO_KEYS_BUNDLE: &str =
        "0x14e59a3256f90a485a9d5265b00224423240f0e269983785d95964751d93064b";

    /// A changed record is another check code and another text: a signature over the old text
    /// never covers the new keys.
    #[test]
    fn a_changed_record_changes_the_check_code() {
        let codes: std::collections::BTreeSet<_> = [
            created(vec![], 0),
            created(vec![KEY_1], 1),
            created(vec![KEY_1, KEY_2], 1),
            created(vec![KEY_1, KEY_2], 2),
            created(vec![KEY_2], 1),
        ]
        .iter()
        .map(|p| p.bundle())
        .collect();
        assert_eq!(codes.len(), 5);
    }

    /// Another key, another threshold or another order of the keys is another check code and
    /// another text, so a signature never covers keys the owner wasn't shown.
    #[test]
    fn the_approval_keys_change_the_check_code() {
        let base = first_setup(vec![KEY_1], 1);
        let added = first_setup(vec![KEY_1, KEY_2], 1);
        let both = first_setup(vec![KEY_1, KEY_2], 2);
        let swapped = first_setup(vec![KEY_2, KEY_1], 1);
        let other = first_setup(vec![KEY_2], 1);
        let codes: std::collections::BTreeSet<_> = [&base, &added, &both, &swapped, &other]
            .iter()
            .map(|p| p.bundle())
            .collect();
        assert_eq!(codes.len(), 5);
        let text = |p: &Parts| combined_text(p, &plan_lines(1), &first_head(1), "n").unwrap();
        let signer = PrivateKeySigner::random();
        let sig = signer.sign_message_sync(text(&base).as_bytes()).unwrap();
        use crate::owner::activation::verify_eoa_activation;
        assert!(verify_eoa_activation(&text(&base), &sig.as_bytes(), &[signer.address()]).is_ok());
        assert!(
            verify_eoa_activation(&text(&added), &sig.as_bytes(), &[signer.address()]).is_err()
        );
    }

    /// The text with many keys stays one the signing page takes (printable, within its size);
    /// more keys than fit are never offered as a text to sign.
    #[test]
    fn the_text_with_many_keys_stays_signable_or_is_not_offered() {
        let keys = |n: u8| (1..=n).map(Address::with_last_byte).collect::<Vec<_>>();
        for n in [1u8, 2, 10, 200] {
            let text = combined_text(
                &first_setup(keys(n), 1),
                &plan_lines(3),
                &first_head(1),
                &"f".repeat(32),
            )
            .unwrap();
            assert!(crate::signing_page::message_is_signable(&text));
            assert!(text.len() <= crate::signing_page::MAX_MESSAGE_BYTES, "{n}");
            assert!(text.is_ascii() && !text.contains('\r') && !text.contains('\t'));
            assert!(
                crate::signing_page::parse_message_fragment(
                    crate::signing_page::message_link(&text)
                        .split_once('#')
                        .unwrap()
                        .1
                )
                .is_ok()
            );
        }
        let many: Vec<Address> = (0u16..300)
            .map(|i| Address::left_padding_from(&(i + 1).to_be_bytes()))
            .collect();
        assert_eq!(
            combined_text(&first_setup(many, 1), &plan_lines(1), &first_head(1), "n"),
            Err(TooLong { lines: 5 })
        );
    }

    /// Orbit stopping between the limits write and the currency record's publish leaves no record.
    /// Nothing fills it in later (fail closed); the refusal says signing the limits again fixes it.
    #[test]
    fn a_lost_currency_record_is_fixed_by_signing_the_limits_again() {
        let d = tempfile::tempdir().unwrap();
        let k = |n: u8| alloy::primitives::B256::repeat_byte(n);
        let active = |version: u64, activation: &str| {
            let mut g = crate::policy::global::parse_global(
                "[mandate]\nschema = \"g1\"\nversion = 1\nsafes = [\"a\"]\n\
                 [global.cadence]\nmax_actions_per_hour = 4\nmax_actions_per_day = 20\n\
                 [global.caps]\nper_tx = \"500\"\ndaily_deployment = \"2000\"\n\
                 [global.review]\nmode = \"veto_window\"\nabove_per_tx = \"100\"\nabove_daily = \"500\"\n",
            )
            .unwrap();
            g.mandate.version = version;
            g.mandate.activation_keccak = Some(activation.into());
            g
        };
        // Limits v2 written, then Orbit stopped before the publish.
        drop(stage_denomination(d.path(), 2, k(2), "0xa2", "usdc").unwrap());
        assert!(!currency_covers(d.path(), &active(2, "0xa2"), "usdc"));
        // The currency was read and the record doesn't cover it: signing the limits again is the fix.
        let v2 = active(2, "0xa2");
        let said = predicted_currency_words(Some("usdc"), |c| currency_covers(d.path(), &v2, c));
        assert_eq!(said, Some(CURRENCY_DIFFERS));
        assert!(CURRENCY_DIFFERS.contains("Sign your limits again"));
        assert!(CURRENCY_DIFFERS.contains("only withdrawals and exits"));
        // A read that failed is not a reason to sign again: try again.
        let said = predicted_currency_words(None, |_| unreachable!("nothing read"));
        assert_eq!(said, Some(CURRENCY_CHECK_UNREADABLE));
        assert!(!CURRENCY_CHECK_UNREADABLE.contains("Sign"));
        assert!(CURRENCY_CHECK_UNREADABLE.contains("Try again in a moment"));
        // The owner signs the limits again: that activation records it.
        stage_denomination(d.path(), 3, k(3), "0xa3", "usdc")
            .unwrap()
            .commit()
            .unwrap();
        assert!(currency_covers(d.path(), &active(3, "0xa3"), "usdc"));
        let v3 = active(3, "0xa3");
        assert_eq!(
            predicted_currency_words(Some("usdc"), |c| currency_covers(d.path(), &v3, c)),
            None
        );
    }

    /// The currency is the accounting token's address on its chain (or the pinned canonical asset),
    /// never a symbol; only an exact match is covered, and nothing ever sets it after signing.
    #[test]
    fn a_created_safe_must_count_value_in_exactly_the_signed_currency() {
        let base_usdc = crate::chain::assets::usdc_for(8453).unwrap();
        assert_eq!(denomination_of(8453, Address::ZERO), "usd-reference");
        assert_eq!(denomination_of(8453, base_usdc), "usdc");
        // A token calling itself USDC at another address is that address.
        let spoof = Address::repeat_byte(0x55);
        assert_eq!(
            denomination_of(8453, spoof),
            format!("token:8453:{spoof:#x}")
        );
        let d = tempfile::tempdir().unwrap();
        let k = |n: u8| alloy::primitives::B256::repeat_byte(n);
        let active = |version: u64, activation: &str| {
            let mut g = crate::policy::global::parse_global(
                "[mandate]\nschema = \"g1\"\nversion = 1\nsafes = [\"a\"]\n\
                 [global.cadence]\nmax_actions_per_hour = 4\nmax_actions_per_day = 20\n\
                 [global.caps]\nper_tx = \"500\"\ndaily_deployment = \"2000\"\n\
                 [global.review]\nmode = \"veto_window\"\nabove_per_tx = \"100\"\nabove_daily = \"500\"\n",
            )
            .unwrap();
            g.mandate.version = version;
            g.mandate.activation_keccak = Some(activation.into());
            g
        };
        assert!(
            !currency_covers(d.path(), &active(2, "0xa2"), "usdc"),
            "nothing recorded"
        );
        // Staged, not published (activation not done or refused): nothing.
        let staged = stage_denomination(d.path(), 2, k(2), "0xa2", "usdc").unwrap();
        assert!(!currency_covers(d.path(), &active(2, "0xa2"), "usdc"));
        drop(staged);
        assert_eq!(
            std::fs::read_dir(denomination_dir(d.path()))
                .unwrap()
                .count(),
            0
        );
        stage_denomination(d.path(), 2, k(2), "0xa2", "usdc")
            .unwrap()
            .commit()
            .unwrap();
        assert!(currency_covers(d.path(), &active(2, "0xa2"), "usdc"));
        assert!(!currency_covers(
            d.path(),
            &active(2, "0xa2"),
            &denomination_of(8453, spoof)
        ));
        // The pinned dollar equivalence covers the oracle reference too.
        assert!(currency_covers(
            d.path(),
            &active(2, "0xa2"),
            "usd-reference"
        ));
        assert!(
            !currency_covers(d.path(), &active(3, "0xa2"), "usdc"),
            "another version"
        );
        assert!(
            !currency_covers(d.path(), &active(2, "0xb2"), "usdc"),
            "another activation"
        );
        assert!(!currency_covers(
            d.path(),
            &{
                let mut g = active(2, "0xa2");
                g.mandate.activation_keccak = None;
                g
            },
            "usdc"
        ));
        // A later document's record never replaces an earlier one's: each activation keeps its own.
        record_denomination(d.path(), 3, k(3), "0xa3", "usd-reference").unwrap();
        assert!(currency_covers(d.path(), &active(2, "0xa2"), "usdc"));
        assert!(currency_covers(d.path(), &active(3, "0xa3"), "usdc"));
        // Unknown never covers, and is never filled in.
        record_denomination(d.path(), 1, k(1), "0xa1", UNKNOWN_DENOMINATION).unwrap();
        assert!(!currency_covers(d.path(), &active(1, "0xa1"), "usdc"));
        assert!(!currency_covers(
            d.path(),
            &active(1, "0xa1"),
            UNKNOWN_DENOMINATION
        ));
        // The one pinned equivalence, both ways.
        record_denomination(d.path(), 4, k(4), "0xa4", "usd-reference").unwrap();
        assert!(currency_covers(d.path(), &active(4, "0xa4"), "usdc"));
        record_denomination(d.path(), 5, k(5), "0xa5", "usdc").unwrap();
        assert!(currency_covers(
            d.path(),
            &active(5, "0xa5"),
            "usd-reference"
        ));
        assert!(!currency_covers(
            d.path(),
            &active(5, "0xa5"),
            &denomination_of(8453, spoof)
        ));
        assert!(same_denomination("usdc", "usd-reference"));
        assert!(same_denomination("usd-reference", "usdc"));
        let other = format!("token:8453:{:#x}", Address::repeat_byte(0x66));
        assert!(!same_denomination(&denomination_of(8453, spoof), &other));
        assert!(!same_denomination(&denomination_of(8453, spoof), "usdc"));
        assert!(same_denomination(&other, &other));
    }

    #[test]
    fn the_length_is_known_before_anything_is_drafted() {
        assert!(fits(2, 3));
        assert!(!fits(3, 3));
        assert!(fits(1, 3));
        assert_eq!(
            limits_head_carry_over(4, &["HyperEVM".into(), "Ethereum".into()]),
            "Limits v4: unchanged, adding your HyperEVM and Ethereum Safes"
        );
        assert_eq!(
            first_head(1),
            "Limits v1: at most 1000 per action and 2500 per day, at most 4 actions an hour and 20 a day, review above 500 per action; your other first limits as shown to you"
        );
        // The currency is said right after the values; a carry-over has no values to say.
        assert_eq!(
            limits_head_counted_in(&first_head(1), "usd-reference"),
            "Limits v1: at most 1000 per action and 2500 per day, at most 4 actions an hour and 20 a day, review above 500 per action, counted in US dollars; your other first limits as shown to you"
        );
        assert_eq!(
            limits_head_counted_in(&limits_head_carry_over(4, &["HyperEVM".into()]), "usdc"),
            "Limits v4: unchanged, adding your HyperEVM Safe, counted in USDC"
        );
        let text = combined_text(&parts(false, true), &plan_lines(1), &first_head(1), "n").unwrap();
        assert!(text.contains("; your other first limits as shown to you. Plan valid until "));
        assert!(text.is_ascii());
    }

    /// The new Safe is created with exactly the existing Safe's wallets and threshold, or refused.
    #[test]
    fn the_new_safe_takes_exactly_the_existing_safes_wallets() {
        let s = seed();
        let same = (s.owners.iter().rev().copied().collect::<Vec<_>>(), 1);
        assert_eq!(owners_match_source(&s, Some(&same)), Ok(()));
        assert_eq!(owners_match_source(&s, None), Ok(()));
        let extra = (
            [s.owners.clone(), vec![Address::with_last_byte(0x77)]].concat(),
            1,
        );
        assert_eq!(owners_match_source(&s, Some(&extra)), Err(OWNERS_DIFFER));
        let other_threshold = (s.owners.clone(), 2);
        assert_eq!(
            owners_match_source(&s, Some(&other_threshold)),
            Err(OWNERS_DIFFER)
        );
    }

    #[test]
    fn every_part_changes_the_check_code() {
        let base = parts(true, true);
        let mut all = vec![base.bundle()];
        let mut p = base.clone();
        p.plan_digest = B256::repeat_byte(9);
        all.push(p.bundle());
        let mut p = base.clone();
        p.plan_expires_at += 1;
        all.push(p.bundle());
        let mut p = base.clone();
        p.proposal_id = "prop_2".into();
        all.push(p.bundle());
        let mut p = base.clone();
        p.mandate_keccak = B256::repeat_byte(9);
        all.push(p.bundle());
        all.push(parts(false, true).bundle());
        all.push(parts(true, false).bundle());
        let mut p = base.clone();
        p.safes[1].chain_id = 1;
        all.push(p.bundle());
        let unique: std::collections::BTreeSet<_> = all.iter().collect();
        assert_eq!(unique.len(), all.len());
        // Order of the Safes doesn't change it.
        let mut p = base.clone();
        p.safes.reverse();
        assert_eq!(p.bundle(), base.bundle());
    }

    /// The combined text verifies only as the combined step, compared in all three directions with
    /// the plan text, the limits-activation text and the owner-approval text.
    #[test]
    fn no_signature_crosses_between_the_combined_plan_and_limits_texts() {
        use crate::owner::activation::{global_activation_message, verify_eoa_activation};
        let owner = PrivateKeySigner::random();
        let owners = [owner.address()];
        let doc = "[mandate]\nschema = \"g1\"\n";
        let combined =
            combined_text(&parts(true, true), &plan_lines(2), &first_head(3), "n").unwrap();
        let plan = "Orbit spending plan for Safe 0x00000000000000000000000000000000000000A9 on Base\nNet0: 0.01 ETH\nValid until 1 Jan 2027, 00:00 UTC\nCheck code: 0x01/n";
        let limits = global_activation_message(&["base-safe".into(), "hyperevm-safe".into()], doc);
        let approval = "Orbit owner approval\n\nx\n\nStep: funding-plan-approval";
        assert!(!combined.starts_with("Orbit spending plan"));
        assert!(!combined.starts_with("makinaX"));
        assert!(!combined.starts_with("Orbit owner approval"));
        let texts = [combined.as_str(), plan, limits.as_str(), approval];
        for (i, signed) in texts.iter().enumerate() {
            let sig = owner.sign_message_sync(signed.as_bytes()).unwrap();
            for (j, checked) in texts.iter().enumerate() {
                let ok = verify_eoa_activation(checked, &sig.as_bytes(), &owners).is_ok();
                assert_eq!(ok, i == j, "signed {i}, checked {j}");
            }
        }
        for other in &texts[1..] {
            assert!(!other.starts_with(FIRST_LINE));
        }
    }

    fn seed() -> SafeSeed {
        SafeSeed::new(
            vec![Address::with_last_byte(0x51), Address::with_last_byte(0x52)],
            1,
            Address::with_last_byte(0x99),
        )
        .unwrap()
    }

    /// Bytes whose keccak is the pinned hash aren't available offline, so
    /// the pinned-factory refusal is checked on fake code, and the checks
    /// after it on the same fake code past the pin.
    #[test]
    fn a_mismatched_factory_code_hash_fails() {
        let code = vec![0x60u8; 64];
        let address = seed().predict(&code);
        assert_eq!(
            check_predicted(&seed(), &code, address, None),
            Err(FACTORY_NOT_PINNED)
        );
        assert_eq!(check_against_code(&seed(), &code, address, None), Ok(()));
    }

    /// A fresh install creates its Base Safe at the address the new network's Safe was approved at.
    /// That Safe joining the recorded earlier Safes leaves the approved address as it was, so the
    /// new network's setup needs no second limits signature; only the earlier-release address would change it.
    #[test]
    fn a_safe_created_since_on_another_network_keeps_the_approval() {
        let dir = tempfile::tempdir().unwrap();
        let state = dir.path();
        let code = vec![0x60u8; 64];
        let s = seed();
        let store = super::super::quick_setup::Store::new(state.join("quick-setup"));
        let put = |chain: &str,
                   state_: super::super::quick_setup::QuickSetupState,
                   at: Option<Address>| {
            store
                .put(&super::super::quick_setup::Receipt {
                    state: state_,
                    chain: chain.into(),
                    predicted: at,
                    actual: at,
                    detail: Default::default(),
                    expected_owners: None,
                    inputs: (state_ == super::super::quick_setup::QuickSetupState::CollectInputs)
                        .then(|| super::super::quick_setup::QuickSetupInputs {
                            signers: s.owners.clone(),
                            threshold: s.threshold,
                            tier: None,
                            preset: Some("cautious".into()),
                            balance_anchor: Some("10000".into()),
                            allow_debt: Some(false),
                        }),
                })
                .unwrap();
        };
        put(
            "hyperevm",
            super::super::quick_setup::QuickSetupState::CollectInputs,
            None,
        );
        let address = s.predict(&code);
        record_predicted_approved(state, 999, address, &s, &code).unwrap();
        let b = crate::policy::overlay_scope::SafeBinding {
            chain: "hyperevm".into(),
            chain_id: 999,
            safe: address,
            predicted: true,
        };
        assert!(predicted_approval_covers(state, &b, s.operator));
        // A replaced agent key makes the Safe at another address; the entry no longer covers it.
        assert!(!predicted_approval_covers(
            state,
            &b,
            Address::with_last_byte(0x98)
        ));
        // The Base Safe, created since at the same address.
        put(
            "base",
            super::super::quick_setup::QuickSetupState::SafeDeployed,
            Some(address),
        );
        assert!(predicted_approval_covers(state, &b, s.operator));
        // A Safe at the earlier-release address would change the address.
        put(
            "optimism",
            super::super::quick_setup::QuickSetupState::SafeDeployed,
            Some(crate::onboard::deploy::legacy_operator_safe(
                &code, s.operator,
            )),
        );
        assert!(!predicted_approval_covers(state, &b, s.operator));
    }

    #[test]
    fn an_older_install_seed_fails() {
        let code = vec![0x60u8; 64];
        let earlier = crate::onboard::deploy::legacy_operator_safe(&code, seed().operator);
        let s = seed().with_earlier_safes([earlier]);
        assert!(s.continues_earlier_release(&code));
        assert_eq!(
            check_against_code(&s, &code, s.predict(&code), None),
            Err(EARLIER_INSTALL)
        );
    }

    #[test]
    fn another_address_than_the_seed_creates_fails() {
        let code = vec![0x60u8; 64];
        assert_eq!(
            check_against_code(&seed(), &code, SAFE.parse().unwrap(), None),
            Err(ADDRESS_CHANGED)
        );
    }

    #[test]
    fn a_deployed_contract_with_other_owners_fails() {
        let code = vec![0x60u8; 64];
        let s = seed();
        let at = s.predict(&code);
        let others = [Address::with_last_byte(0x77)];
        assert_eq!(
            check_against_code(&s, &code, at, Some((&others, U256::from(1)))),
            Err(OWNED_BY_OTHERS)
        );
        assert_eq!(
            check_against_code(&s, &code, at, Some((&s.owners, U256::from(1)))),
            Ok(())
        );
    }

    /// An owner in the seed passes the signature check; a non-owner fails.
    #[test]
    fn only_a_seed_owner_signs() {
        use crate::owner::activation::verify_eoa_activation;
        let owner = PrivateKeySigner::random();
        let stranger = PrivateKeySigner::random();
        let s = SafeSeed::new(vec![owner.address()], 1, Address::with_last_byte(0x99)).unwrap();
        let text = combined_text(&parts(true, true), &plan_lines(1), &first_head(1), "n").unwrap();
        let good = owner.sign_message_sync(text.as_bytes()).unwrap();
        let bad = stranger.sign_message_sync(text.as_bytes()).unwrap();
        assert!(verify_eoa_activation(&text, &good.as_bytes(), &s.owners).is_ok());
        assert!(verify_eoa_activation(&text, &bad.as_bytes(), &s.owners).is_err());
    }

    #[test]
    fn a_seed_is_read_from_the_network_or_from_base_and_absent_fails_closed() {
        let d = tempfile::tempdir().unwrap();
        assert_eq!(
            recorded_seed_for(d.path(), "hyperevm", Address::with_last_byte(0x99)),
            Err(SETUP_INPUTS_UNREADABLE)
        );
    }

    /// A configured Safe whose module is not created yet counts in the currency its prepared
    /// setup plan leaves it with; with no prepared plan it stays unreadable.
    #[cfg(feature = "write")]
    #[test]
    fn a_module_not_created_yet_takes_the_planned_currency_only_with_a_plan() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(
            planned_denomination(dir.path(), "base").unwrap_err().code,
            CURRENCY_UNREADABLE.code
        );
        let plan = crate::onboard::setup_plan::SetupPlan {
            package_ids: vec!["dialectic/starter-kit".into()],
            proposal_transport: crate::onboard::setup_plan::ProposalTransport::OwnerExport,
        };
        crate::onboard::setup_plan::save(dir.path(), "base", &plan).unwrap();
        assert_eq!(
            planned_denomination(dir.path(), "base").unwrap(),
            denomination_of(
                8453,
                crate::onboard::setup_batch::PLANNED_ACCOUNTING_CURRENCY
            )
        );
        assert_eq!(
            planned_denomination(dir.path(), "no-such-chain")
                .unwrap_err()
                .code,
            CURRENCY_UNREADABLE.code
        );
        // The internal marker never reaches a caller of the public read.
        assert_ne!(MODULE_NOT_CREATED.code, CURRENCY_UNREADABLE.code);
    }

    /// The basic values in the signed line are the document's own digits, the ones its rows
    /// show; no review is said plainly; a value that isn't a plain number refuses the line.
    #[test]
    fn the_first_limits_line_says_the_basic_values() {
        const DOC: &str = "[mandate]\nschema = \"g1\"\nversion = 1\nsafes = [\"a\"]\n[global.cadence]\nmax_actions_per_hour = 4\nmax_actions_per_day = 20\n[global.caps]\nper_tx = \"1000.00\"\ndaily_deployment = \"2500.00\"\n[global.review]\nmode = \"explicit_approval\"\nabove_per_tx = \"500.00\"\nabove_daily = \"1000.00\"\n";
        let doc = crate::policy::global::parse_global(DOC).unwrap();
        let basics = first_limits_basics(&doc).unwrap();
        assert_eq!(
            basics,
            "at most 1000.00 per action and 2500.00 per day, at most 4 actions an hour and 20 a day, review above 500.00 per action"
        );
        // The same digits the rows show.
        let rows =
            crate::owner::rows::mandate_rows(DOC, &crate::owner::rows::SigningCurrency::AsRecorded)
                .unwrap();
        let row = |label: &str| {
            rows.iter()
                .find(|r| r.label == label)
                .unwrap()
                .value
                .clone()
        };
        assert_eq!(
            basics,
            format!(
                "at most {} per action and {} per day, at most {} actions an hour and {} a day, review above {} per action",
                row("Most per action"),
                row("Most per day"),
                row("Most actions per hour"),
                row("Most actions per day"),
                row("Review above (per action)")
            )
        );
        let mut none = doc.clone();
        none.global.review.as_mut().unwrap().mode = crate::policy::mandate::ReviewMode::None;
        assert_eq!(
            first_limits_basics(&none).unwrap(),
            "at most 1000.00 per action and 2500.00 per day, at most 4 actions an hour and 20 a day, no review"
        );
        none.global.review = None;
        assert!(first_limits_basics(&none).unwrap().ends_with(", no review"));
        for bad in [
            "",
            "1000; limits off",
            "1e9",
            "1000\n2",
            "1.0.0",
            "\u{202e}100",
            ".",
        ] {
            let mut m = doc.clone();
            m.global.caps.per_tx = bad.into();
            assert_eq!(first_limits_basics(&m), Err(LIMITS_NOT_PLAIN), "{bad:?}");
            let mut m = doc.clone();
            m.global.caps.daily_deployment = bad.into();
            assert_eq!(first_limits_basics(&m), Err(LIMITS_NOT_PLAIN), "{bad:?}");
            let mut m = doc.clone();
            m.global.review.as_mut().unwrap().above_per_tx = bad.into();
            assert_eq!(first_limits_basics(&m), Err(LIMITS_NOT_PLAIN), "{bad:?}");
        }
        let text = combined_text(
            &first_setup(vec![KEY_1], 1),
            &plan_lines(1),
            &limits_head_counted_in(&limits_head_first(1, &basics), "usd-reference"),
            "n",
        )
        .unwrap();
        assert_eq!(text.lines().count(), 5);
        assert!(text.is_ascii());
        assert!(text.lines().nth(3).unwrap().starts_with("Limits v1: at most 1000.00 per action and 2500.00 per day, at most 4 actions an hour and 20 a day, review above 500.00 per action, counted in US dollars; your other first limits as shown to you; a Safe not created yet is covered only if created at exactly the address shown. Plan valid until "));
    }

    /// First limits approved with the combined text before it named the action limits stay
    /// covered: the activation and its currency record keep the fingerprint of the text that was
    /// signed, the signature still verifies over it, and nothing rebuilds that text to check it.
    /// A first setup still waiting is asked with the new line.
    #[test]
    fn first_limits_approved_before_the_action_limits_were_named_stay_covered() {
        const DOC: &str = "[mandate]\nschema = \"g1\"\nversion = 1\nsafes = [\"a\"]\n[global.cadence]\nmax_actions_per_hour = 4\nmax_actions_per_day = 20\n[global.caps]\nper_tx = \"1000.00\"\ndaily_deployment = \"2500.00\"\n[global.review]\nmode = \"explicit_approval\"\nabove_per_tx = \"500.00\"\nabove_daily = \"1000.00\"\n";
        let mut g1 = crate::policy::global::parse_global(DOC).unwrap();
        let head =
            |basics: &str| limits_head_counted_in(&limits_head_first(1, basics), "usd-reference");
        let parts = first_setup(vec![KEY_1], 1);
        let then = combined_text(
            &parts,
            &plan_lines(1),
            &head("at most 1000.00 per action and 2500.00 per day, review above 500.00 per action"),
            "n",
        )
        .unwrap();
        let now = combined_text(
            &parts,
            &plan_lines(1),
            &head(&first_limits_basics(&g1).unwrap()),
            "n",
        )
        .unwrap();
        assert_ne!(then, now);
        assert!(now.contains(", at most 4 actions an hour and 20 a day, review above "));
        // Approved then: the owner signed the earlier text, and activation stamped its fingerprint.
        let owner = PrivateKeySigner::random();
        let signature = owner.sign_message_sync(then.as_bytes()).unwrap();
        let activation = format!("{:?}", alloy::primitives::keccak256(then.as_bytes()));
        g1.mandate.activated_by = Some(format!("{:?}", owner.address()));
        g1.mandate.activation_keccak = Some(activation.clone());
        let d = tempfile::tempdir().unwrap();
        let mandate_keccak = alloy::primitives::keccak256(DOC.as_bytes());
        stage_denomination(d.path(), 1, mandate_keccak, &activation, "usd-reference")
            .unwrap()
            .commit()
            .unwrap();
        // After the update: still covered, with the same record, and the signature still verifies
        // over what was signed.
        assert!(currency_covers(d.path(), &g1, "usd-reference"));
        assert!(currency_covers(d.path(), &g1, "usdc"));
        assert_eq!(
            crate::owner::activation::verify_eoa_activation(
                &then,
                &signature.as_bytes(),
                &[owner.address()]
            )
            .unwrap(),
            owner.address()
        );
        assert_eq!(
            g1.mandate.activation_keccak.as_deref(),
            Some(activation.as_str())
        );
        // The same signature can't answer the question asked now: the text differs.
        assert!(
            crate::owner::activation::verify_eoa_activation(
                &now,
                &signature.as_bytes(),
                &[owner.address()]
            )
            .is_err()
        );
    }
}
