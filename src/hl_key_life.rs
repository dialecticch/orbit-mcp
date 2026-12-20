//! DIA-3417: how long Orbit's Hyperliquid key for a Safe still works, and the words for it.
//!
//! Hyperliquid stops accepting a key at the expiry it lists for it. Orbit says so ahead of time, on
//! the owner page and to the agent, and the owner replaces the key with one approval. Nothing is
//! replaced on its own.
//!
//! The texts are the owner's approved wording: change none of them here without their approval.

use crate::reads::hypercore::ExtraAgent;
use alloy::primitives::Address;

/// How long before the expiry the notice starts: two weeks.
pub const NOTICE_MS: u64 = 14 * 24 * 60 * 60 * 1000;

/// Where Orbit's key for one Safe stands at Hyperliquid.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeyLife {
    /// Orbit has never seen a key of its own listed for this Safe.
    Never,
    /// Listed and working. `None`: Hyperliquid reports no expiry.
    Working { until_ms: Option<u64> },
    /// Listed and working, with the expiry close.
    ExpiringSoon { until_ms: u64 },
    /// Past its expiry, whether Hyperliquid still lists it or not.
    Expired,
    /// Listed with an expiry Orbit can't read. Orbit doesn't use the key meanwhile.
    ExpiryUnreadable,
    /// Orbit saw it listed before, and Hyperliquid no longer lists it.
    NoLongerListed,
}

/// Where the key stands. `address`: the wallet of Orbit's that acts for the Safe
/// ([`crate::hl_key::identity`]). `listed`: a list that was read; a failed read has no answer here.
/// `seen_before`: Orbit has seen `address` listed for this Safe. `last_expiry_ms`: the expiry
/// Hyperliquid last reported for it, so a key dropped from the list at its expiry reads as expired.
pub fn key_life(
    address: Address,
    listed: &[ExtraAgent],
    seen_before: bool,
    last_expiry_ms: Option<u64>,
    now_ms: u64,
) -> KeyLife {
    let rows: Vec<&ExtraAgent> = listed.iter().filter(|a| a.address == address).collect();
    if rows.is_empty() {
        return match (seen_before, last_expiry_ms) {
            (false, _) => KeyLife::Never,
            (true, Some(until)) if until <= now_ms => KeyLife::Expired,
            (true, _) => KeyLife::NoLongerListed,
        };
    }
    // Listed under several names, the key works for as long as the longest of them.
    let readable: Vec<Option<u64>> = rows
        .iter()
        .filter(|a| !a.expiry_unreadable)
        .map(|a| a.valid_until_ms)
        .collect();
    if readable.contains(&None) {
        return KeyLife::Working { until_ms: None };
    }
    match readable.into_iter().flatten().max() {
        Some(until) if until > now_ms => {
            if until - now_ms <= NOTICE_MS {
                KeyLife::ExpiringSoon { until_ms: until }
            } else {
                KeyLife::Working {
                    until_ms: Some(until),
                }
            }
        }
        _ if rows.iter().any(|a| a.expiry_unreadable) => KeyLife::ExpiryUnreadable,
        _ => KeyLife::Expired,
    }
}

/// The wallet of Orbit's whose standing is told: the one Hyperliquid lists (`orbit` in the order
/// they act: the Safe's keys newest first, then the operator), else the one it listed last, unless
/// the owner removed it. A key made for a replacement that isn't listed yet is never it, so the
/// notice about the old key stays until the new one works.
pub fn told_about(
    orbit: &[Address],
    listed: &[ExtraAgent],
    seen: &crate::owner::hyperliquid_signer::Seen,
) -> Option<Address> {
    orbit
        .iter()
        .find(|o| listed.iter().any(|a| a.address == **o))
        .or_else(|| {
            orbit
                .iter()
                .filter(|o| seen.agents.contains_key(*o))
                .max_by_key(|o| seen.agents[*o].last_seen_ms)
                .filter(|o| !seen.removed.contains_key(*o))
        })
        .copied()
}

/// The keys a new registration must not name: every one Hyperliquid listed at some point or the
/// owner removed. It takes a key once. `used`: those marked beside their files.
pub fn spent_for_batch(
    used: &[Address],
    seen: &crate::owner::hyperliquid_signer::Seen,
) -> Vec<Address> {
    seen.agents
        .keys()
        .chain(seen.removed.keys())
        .chain(used)
        .copied()
        .collect()
}

/// The keys a permissions step must not name, because Hyperliquid won't take them again: those the
/// owner removed, and those listed once that don't work any more. `used`: every key known to have
/// been listed. One that is listed and working isn't spent. When the list can't be read (`None`), a
/// key past its last known expiry counts as used up.
pub fn spent_for_step(
    used: &[Address],
    listed: Option<&[ExtraAgent]>,
    seen: &crate::owner::hyperliquid_signer::Seen,
    now_ms: u64,
) -> Vec<Address> {
    let until = |a: &Address| seen.agents.get(a).and_then(|s| s.valid_until_ms);
    used.iter()
        .chain(seen.agents.keys())
        .filter(|a| match listed {
            Some(listed) => matches!(
                key_life(**a, listed, true, until(a), now_ms),
                KeyLife::Expired | KeyLife::NoLongerListed
            ),
            None => until(a).is_some_and(|at| at <= now_ms),
        })
        .chain(seen.removed.keys())
        .copied()
        .collect()
}

/// How long the page says the new key is ready, from when Orbit first saw it listed: a day.
pub const DONE_SHOWN_MS: u64 = 24 * 60 * 60 * 1000;

/// Where a replacement stands, for the page: the state's word and its text. `batch_status` is what
/// the chain says about the batch. `None`: nothing to say about one (never prepared, can't run any
/// more, long finished, or approved for so long without Hyperliquid listing the key that the plain
/// status says more).
pub fn replacement(
    replaces: &crate::owner::hyperliquid_signer::Replaces,
    batch_status: &str,
    executed_at_ms: Option<u64>,
    listed: &[ExtraAgent],
    first_seen_ms: Option<u64>,
    now_ms: u64,
    waiting_max_ms: u64,
) -> Option<(&'static str, String)> {
    if let Some(row) = listed.iter().find(|a| a.address == replaces.key) {
        // Listed some other way while the batch still waits: the replacement hasn't happened.
        if batch_status == "awaiting_owner_execution" {
            return None;
        }
        return (first_seen_ms.is_some_and(|at| now_ms.saturating_sub(at) <= DONE_SHOWN_MS))
            .then(|| row.valid_until_ms.and_then(replaced))
            .flatten()
            .map(|text| ("done", text));
    }
    match batch_status {
        "awaiting_owner_execution" => Some(("prepared", prepared(replaces))),
        "executed"
            if executed_at_ms.is_none_or(|at| now_ms.saturating_sub(at) <= waiting_max_ms) =>
        {
            Some(("waiting", REPLACE_WAITING.to_owned()))
        }
        _ => None,
    }
}

/// What the prepared approval does. It never claims more than the batch does.
pub fn prepared(replaces: &crate::owner::hyperliquid_signer::Replaces) -> String {
    if !replaces.left.is_empty() && replaces.left_main {
        crate::hl_key::switch_partial(&replaces.left)
    } else if !replaces.left.is_empty() {
        crate::hl_key::replace_partial(&replaces.left)
    } else if replaces.old_listed {
        REPLACE_PREPARED.to_owned()
    } else {
        REPLACE_PREPARED_NO_OLD.to_owned()
    }
}

/// What the owner page shows for a standing.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct OwnerNotice {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    pub text: String,
    /// The "Replace key" button is offered.
    pub replace: bool,
}

/// The "Replace key" button.
pub const REPLACE_BUTTON: &str = "Replace key";
/// The approval is ready, and the old key is removed by it.
/// For the owner, under the removed signer step in the next update after a replacement: only
/// where Orbit can tell a replacement came before and Hyperliquid lists the new key.
pub const REPLACED_STEP_REMOVED: &str = "Removed the finished step that registered Orbit's previous key. Orbit's new key stays on your Hyperliquid account.";
pub const REPLACE_PREPARED: &str = "Once this is approved, Orbit uses a new key for this wallet on Hyperliquid, and the old one is removed there.";
/// The approval is ready, and Hyperliquid lists no old key to remove.
pub const REPLACE_PREPARED_NO_OLD: &str =
    "Once this is approved, Orbit uses a new key for this wallet on Hyperliquid.";
/// Approved, and Hyperliquid doesn't list the new key yet.
pub const REPLACE_WAITING: &str = "The new key is approved. Waiting for Hyperliquid to confirm it.";

const CANT: &str = "Orbit can't set stop-loss or take-profit orders there, or change leverage or margin. Stop-losses already in place may no longer work, so check your open positions on Hyperliquid. Replacing the key takes one approval, signed the usual way for this wallet.";

/// The expiry as a date, e.g. "3 March 2027" (UTC).
pub fn date(ms: u64) -> Option<String> {
    i64::try_from(ms)
        .ok()
        .and_then(chrono::DateTime::from_timestamp_millis)
        .map(|d| d.format("%-d %B %Y").to_string())
}

/// The new key works. `None` when Hyperliquid reports no readable date for it.
pub fn replaced(until_ms: u64) -> Option<String> {
    date(until_ms).map(|d| {
        format!("Orbit's new Hyperliquid key for this wallet is ready. It expires on {d}.")
    })
}

impl KeyLife {
    /// The word agents and the page read.
    pub fn code(&self) -> &'static str {
        match self {
            Self::Never => "never_registered",
            Self::Working { .. } => "working",
            Self::ExpiringSoon { .. } => "expiring_soon",
            Self::Expired => "expired",
            Self::ExpiryUnreadable => "expiry_unreadable",
            Self::NoLongerListed => "no_longer_listed",
        }
    }

    /// What the owner page says; nothing while the key works and its expiry isn't close.
    pub fn owner_notice(&self) -> Option<OwnerNotice> {
        let notice = |title: Option<String>, text: &str, replace| {
            Some(OwnerNotice {
                title,
                text: text.to_owned(),
                replace,
            })
        };
        match self {
            Self::Never | Self::Working { .. } => None,
            Self::ExpiringSoon { until_ms } => notice(
                Some(format!(
                    "Orbit's Hyperliquid key for this wallet expires on {}",
                    date(*until_ms)?
                )),
                "After that, Orbit can't set stop-loss or take-profit orders there, or change leverage or margin. Stop-losses already in place may stop working too, so replace the key before then. It takes one approval, signed the usual way for this wallet.",
                true,
            ),
            Self::Expired => notice(
                Some("Orbit's Hyperliquid key for this wallet has expired".into()),
                CANT,
                true,
            ),
            Self::ExpiryUnreadable => notice(
                None,
                "Orbit couldn't check when its Hyperliquid key for this wallet expires. It will try again. Until then, Orbit won't make changes there. If this lasts, check for an Orbit update.",
                false,
            ),
            Self::NoLongerListed => notice(
                Some("Hyperliquid no longer lists Orbit's key for this wallet".into()),
                CANT,
                true,
            ),
        }
    }

    /// What the agent reads in status answers.
    pub fn agent_line(&self) -> Option<String> {
        match self {
            Self::Never | Self::Working { .. } => None,
            Self::ExpiringSoon { until_ms } => Some(format!(
                "Orbit's Hyperliquid key for this wallet expires on {}; after that Orbit can't set stop-losses or take-profits there or change leverage or margin, and stop-losses already in place may stop working. The owner can replace it with one approval.",
                date(*until_ms)?
            )),
            Self::Expired => Some("Orbit's Hyperliquid key for this wallet has expired: Orbit can't set stop-losses or take-profits there or change leverage or margin, and stop-losses already in place may no longer work. The owner can replace it with one approval.".into()),
            Self::ExpiryUnreadable => Some("Orbit couldn't check when its Hyperliquid key for this wallet expires, so it won't make changes there until it can. It will try again; if this lasts, check for an Orbit update.".into()),
            Self::NoLongerListed => Some("Hyperliquid no longer lists Orbit's key for this wallet: Orbit can't set stop-losses or take-profits there or change leverage or margin, and stop-losses already in place may no longer work. The owner can replace it with one approval.".into()),
        }
    }
}

/// Reads that must agree before the owner is told a key is gone (no longer listed, or expired), and
/// the least time between two of them: a node behind the one that took a registration can answer
/// without it for up to a minute (the order watch's young-row hold uses the same minute).
pub const GONE_READS: u32 = 2;
pub const GONE_READ_GAP_MS: u64 = 60 * 1000;

/// What the order watch's reads say about Orbit's key being gone, counted. One file per Safe.
#[derive(Clone, Debug, Default, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Gone {
    /// `no_longer_listed` | `expired` ([`KeyLife::code`]).
    pub state: String,
    pub key: Address,
    /// The first read that said so.
    pub since_ms: u64,
    /// The last read that was counted: a read within [`GONE_READ_GAP_MS`] of it isn't.
    pub last_counted_ms: u64,
    pub reads: u32,
}

pub fn gone_path(state_dir: &std::path::Path, safe: Address) -> std::path::PathBuf {
    state_dir
        .join("hyperliquid")
        .join(format!("key-gone-{safe:#x}.json"))
}

pub fn load_gone(state_dir: &std::path::Path, safe: Address) -> Option<Gone> {
    serde_json::from_slice(&std::fs::read(gone_path(state_dir, safe)).ok()?).ok()
}

/// The count after one read. `life`: what the read says about the key told about. `quiet`: the
/// owner stopped, removed or declined Orbit's key, or a replacement is under way; a gone key isn't
/// counted then, so the count starts over once that ends (a re-added key gets its minute).
pub fn note_read(
    prev: Option<Gone>,
    life: Option<(Address, KeyLife)>,
    quiet: bool,
    now_ms: u64,
) -> Option<Gone> {
    let (key, life) = life?;
    if quiet || !matches!(life, KeyLife::NoLongerListed | KeyLife::Expired) {
        return None;
    }
    match prev {
        Some(mut g) if g.state == life.code() && g.key == key => {
            if now_ms >= g.last_counted_ms.saturating_add(GONE_READ_GAP_MS) {
                g.reads = g.reads.saturating_add(1);
                g.last_counted_ms = now_ms;
            }
            Some(g)
        }
        _ => Some(Gone {
            state: life.code().into(),
            key,
            since_ms: now_ms,
            last_counted_ms: now_ms,
            reads: 1,
        }),
    }
}

/// Record one read ([`note_read`]). Nothing to count removes the file.
pub fn record_read(
    state_dir: &std::path::Path,
    safe: Address,
    life: Option<(Address, KeyLife)>,
    quiet: bool,
    now_ms: u64,
) -> Result<(), String> {
    let path = gone_path(state_dir, safe);
    match note_read(load_gone(state_dir, safe), life, quiet, now_ms) {
        None => match std::fs::remove_file(&path) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e.to_string()),
            _ => Ok(()),
        },
        Some(g) => {
            if let Some(dir) = path.parent() {
                std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
            }
            let tmp = path.with_extension("json.tmp");
            std::fs::write(&tmp, serde_json::to_vec(&g).map_err(|e| e.to_string())?)
                .map_err(|e| e.to_string())?;
            std::fs::rename(&tmp, &path).map_err(|e| e.to_string())
        }
    }
}

/// What the counted reads agree on, once there are enough of them.
pub fn gone_life(g: &Gone) -> Option<KeyLife> {
    if g.reads < GONE_READS {
        return None;
    }
    match g.state.as_str() {
        "no_longer_listed" => Some(KeyLife::NoLongerListed),
        "expired" => Some(KeyLife::Expired),
        _ => None,
    }
}

/// How long a replacement just made keeps the gone-key notice back: the status tool's own wait for
/// a replacement (`WAITING_LONG_MS`). Steps never expire, so a replacement left unapproved, or
/// executed and never listed, would otherwise keep a wallet without a working key silent for good;
/// after this the count runs and the notice comes back (its button opens the settings where the
/// prepared replacement is).
pub const REPLACEMENT_QUIET_MS: u64 = 10 * 60 * 1000;

/// Where the status tool leaves the key's note out, from local records only: the owner stopped or
/// removed Orbit's key (its own notice says so), declined it, or a batch replacing it was made less
/// than [`REPLACEMENT_QUIET_MS`] ago and its new key isn't listed yet.
#[cfg(feature = "write")]
pub fn note_quiet(state_dir: &std::path::Path, machine: &str, safe: Address) -> bool {
    note_quiet_at(state_dir, machine, safe, crate::reads::hypercore::now())
}

/// The latest permissions step replaces Orbit's key, was made less than [`REPLACEMENT_QUIET_MS`]
/// ago, and its new key isn't listed yet.
#[cfg(feature = "write")]
pub fn replacement_in_flight(
    latest: Option<&crate::owner::hyperliquid_signer::Artifact>,
    seen: &crate::owner::hyperliquid_signer::Seen,
    now_ms: u64,
) -> bool {
    latest
        // A step dated ahead of this clock (a clock stepped back, a hand-edited file) never
        // stretches the bound.
        .filter(|a| {
            a.created_at_ms <= now_ms
                && now_ms < a.created_at_ms.saturating_add(REPLACEMENT_QUIET_MS)
        })
        .and_then(|a| a.replaces.as_ref())
        .is_some_and(|r| !seen.agents.contains_key(&r.key))
}

/// [`note_quiet`] at `now_ms`.
#[cfg(feature = "write")]
pub fn note_quiet_at(
    state_dir: &std::path::Path,
    machine: &str,
    safe: Address,
    now_ms: u64,
) -> bool {
    use crate::owner::hyperliquid_signer as route;
    crate::hl_agent::LocalStop::for_safe(state_dir, safe).engaged()
        || crate::perp_markets::load(state_dir, safe)
            .ok()
            .flatten()
            .is_some_and(|d| crate::perp_markets::declined(&d))
        || replacement_in_flight(
            route::load_all(state_dir, machine).first(),
            &route::load_seen(state_dir, machine),
            now_ms,
        )
}

/// A removal of `key` was prepared for this Safe (Orbit's own, after the owner declined its
/// signer). Once the key is gone, that removal is what the owner is told, also before the agent
/// finalizes it and the stop is recorded; never "no longer lists", which would read as a surprise.
#[cfg(feature = "write")]
pub fn removal_prepared(
    state_dir: &std::path::Path,
    machine: &str,
    safe: Address,
    key: Address,
) -> bool {
    crate::owner::hyperliquid_signer::load_removal(state_dir, machine)
        .is_some_and(|r| r.safe == safe && r.operator == key)
}

/// Whether the order watch counts nothing for a gone `key`: [`note_quiet`], except that a decline
/// with a prepared removal of that key is still counted (the removal is said instead).
#[cfg(feature = "write")]
pub fn count_quiet(
    state_dir: &std::path::Path,
    machine: &str,
    safe: Address,
    key: Option<Address>,
) -> bool {
    if crate::hl_agent::LocalStop::for_safe(state_dir, safe).engaged() {
        return true;
    }
    if key.is_some_and(|k| removal_prepared(state_dir, machine, safe, k)) {
        return false;
    }
    note_quiet(state_dir, machine, safe)
}

/// The note for a stop given with an order while Orbit's key is gone, from the counted reads: the
/// stopped notice's own detail after Orbit's prepared removal, else the status tool's note where it
/// would say it.
#[cfg(feature = "write")]
pub fn gone_note(state_dir: &std::path::Path, machine: &str, safe: Address) -> Option<String> {
    let gone = load_gone(state_dir, safe)?;
    if removal_prepared(state_dir, machine, safe, gone.key) && gone.reads >= GONE_READS {
        return Some(crate::hl_agent::SIGNER_STOPPED_DETAIL.to_owned());
    }
    let life = gone_life(&gone)?;
    if note_quiet(state_dir, machine, safe) {
        return None;
    }
    life.agent_line()
}

#[cfg(test)]
mod tests {
    use super::*;

    const DAY: u64 = 24 * 60 * 60 * 1000;
    /// 3 March 2027, 17:35 UTC.
    const EXPIRY: u64 = 1_804_095_300_000;

    fn key() -> Address {
        Address::repeat_byte(1)
    }

    fn row(until: Option<u64>, unreadable: bool) -> ExtraAgent {
        ExtraAgent {
            address: key(),
            name: "safe-operator".into(),
            valid_until_ms: until,
            expiry_unreadable: unreadable,
        }
    }

    #[test]
    fn the_notice_starts_two_weeks_before_the_expiry() {
        let at = |now| key_life(key(), &[row(Some(EXPIRY), false)], true, None, now);
        assert_eq!(
            at(EXPIRY - 14 * DAY - 1),
            KeyLife::Working {
                until_ms: Some(EXPIRY)
            }
        );
        let soon = KeyLife::ExpiringSoon { until_ms: EXPIRY };
        assert_eq!(at(EXPIRY - 14 * DAY), soon);
        assert_eq!(at(EXPIRY - 1), soon);
        assert_eq!(at(EXPIRY), KeyLife::Expired);
    }

    #[test]
    fn a_key_missing_from_the_list_is_told_apart() {
        let other = ExtraAgent {
            address: Address::repeat_byte(9),
            ..row(Some(EXPIRY), false)
        };
        let gone = |seen, last, now| key_life(key(), std::slice::from_ref(&other), seen, last, now);
        assert_eq!(gone(false, None, 1), KeyLife::Never);
        assert_eq!(gone(true, None, 1), KeyLife::NoLongerListed);
        assert_eq!(
            gone(true, Some(EXPIRY), EXPIRY - 1),
            KeyLife::NoLongerListed
        );
        assert_eq!(gone(true, Some(EXPIRY), EXPIRY), KeyLife::Expired);
    }

    #[test]
    fn an_unreadable_expiry_is_never_called_expired_or_working() {
        let life = |rows: &[ExtraAgent]| key_life(key(), rows, true, None, EXPIRY);
        assert_eq!(life(&[row(None, true)]), KeyLife::ExpiryUnreadable);
        assert_eq!(
            life(&[row(Some(EXPIRY - 1), false), row(None, true)]),
            KeyLife::ExpiryUnreadable
        );
        assert_eq!(
            life(&[row(None, false)]),
            KeyLife::Working { until_ms: None }
        );
        // Two names: the longer one decides.
        assert_eq!(
            life(&[
                row(Some(EXPIRY - 1), false),
                row(Some(EXPIRY + 30 * DAY), false)
            ]),
            KeyLife::Working {
                until_ms: Some(EXPIRY + 30 * DAY)
            }
        );
    }

    /// The approved wording, word for word.
    #[test]
    fn the_words_are_the_approved_ones() {
        let soon = KeyLife::ExpiringSoon { until_ms: EXPIRY };
        let n = soon.owner_notice().unwrap();
        assert_eq!(
            n.title.as_deref(),
            Some("Orbit's Hyperliquid key for this wallet expires on 3 March 2027")
        );
        assert_eq!(
            n.text,
            "After that, Orbit can't set stop-loss or take-profit orders there, or change leverage or margin. Stop-losses already in place may stop working too, so replace the key before then. It takes one approval, signed the usual way for this wallet."
        );
        assert_eq!(
            soon.agent_line().as_deref(),
            Some(
                "Orbit's Hyperliquid key for this wallet expires on 3 March 2027; after that Orbit can't set stop-losses or take-profits there or change leverage or margin, and stop-losses already in place may stop working. The owner can replace it with one approval."
            )
        );
        let cant = "Orbit can't set stop-loss or take-profit orders there, or change leverage or margin. Stop-losses already in place may no longer work, so check your open positions on Hyperliquid. Replacing the key takes one approval, signed the usual way for this wallet.";
        for (life, title) in [
            (
                KeyLife::Expired,
                "Orbit's Hyperliquid key for this wallet has expired",
            ),
            (
                KeyLife::NoLongerListed,
                "Hyperliquid no longer lists Orbit's key for this wallet",
            ),
        ] {
            let n = life.owner_notice().unwrap();
            assert_eq!((n.title.as_deref(), n.text.as_str()), (Some(title), cant));
            assert!(n.replace);
            assert!(life.agent_line().unwrap().starts_with(title));
        }
        let n = KeyLife::ExpiryUnreadable.owner_notice().unwrap();
        assert_eq!((n.title, n.replace), (None, false));
        assert_eq!(
            replaced(EXPIRY).as_deref(),
            Some(
                "Orbit's new Hyperliquid key for this wallet is ready. It expires on 3 March 2027."
            )
        );
        for quiet in [KeyLife::Never, KeyLife::Working { until_ms: None }] {
            assert!(quiet.owner_notice().is_none() && quiet.agent_line().is_none());
        }
    }

    fn at(address: Address, until: Option<u64>) -> ExtraAgent {
        ExtraAgent {
            address,
            ..row(until, false)
        }
    }

    /// The notice stays about the key that worked until the new one is listed; a wallet the owner
    /// removed is never the subject, and neither is a key that was never listed.
    #[test]
    fn the_standing_told_is_the_key_that_acts_or_acted_last() {
        use crate::owner::hyperliquid_signer::{load_seen, record_agents, record_removed};
        let dir = tempfile::tempdir().unwrap();
        let (new, old, main) = (
            Address::repeat_byte(3),
            Address::repeat_byte(2),
            Address::repeat_byte(1),
        );
        let orbit = [new, old, main];
        let seen = || load_seen(dir.path(), "m");
        assert_eq!(told_about(&orbit, &[], &seen()), None, "never listed");
        record_agents(dir.path(), "m", &[at(main, None)], 1).unwrap();
        record_agents(dir.path(), "m", &[at(old, Some(EXPIRY))], 2).unwrap();
        assert_eq!(
            told_about(&orbit, &[at(old, Some(EXPIRY))], &seen()),
            Some(old)
        );
        assert_eq!(told_about(&orbit, &[], &seen()), Some(old), "dropped");
        // Dropped at its expiry: expired, because the expiry is remembered.
        let last = seen().agents[&old].valid_until_ms;
        assert_eq!(last, Some(EXPIRY));
        assert_eq!(key_life(old, &[], true, last, EXPIRY), KeyLife::Expired);
        assert_eq!(
            key_life(old, &[], true, last, EXPIRY - DAY),
            KeyLife::NoLongerListed
        );
        assert_eq!(
            told_about(&orbit, &[at(old, Some(EXPIRY)), at(new, None)], &seen()),
            Some(new)
        );
        record_removed(dir.path(), "m", old, 3).unwrap();
        assert_eq!(
            told_about(&orbit, &[], &seen()),
            None,
            "the owner removed it"
        );
    }

    /// A key Hyperliquid listed once is remembered even when the Safe's record is lost, a working one
    /// stays the one to name, and one that expired or was dropped is never named again.
    #[test]
    fn a_used_up_key_is_never_named_in_a_step() {
        use crate::owner::hyperliquid_signer::{load_seen, observe_agents, seen_path};
        let dir = tempfile::tempdir().unwrap();
        let state = dir.path();
        let cfg = state.join("config.toml");
        std::fs::write(&cfg, "").unwrap();
        let safe = Address::repeat_byte(0x5a);
        let key = crate::hl_key::ensure(state, safe, &cfg).unwrap();
        let spent = |listed: Option<&[ExtraAgent]>, machine: &str, now| {
            spent_for_step(
                &crate::hl_key::once_listed(state, safe),
                listed,
                &load_seen(state, machine),
                now,
            )
        };
        assert!(spent(Some(&[]), "m", 1).is_empty(), "never listed: usable");
        let on = [at(key, Some(EXPIRY))];
        observe_agents(state, "m", safe, &on, 1).unwrap();
        assert!(spent(Some(&on), "m", 2).is_empty(), "listed and working");
        assert_eq!(spent(Some(&on), "m", EXPIRY)[0], key, "expired");
        assert_eq!(spent(Some(&[]), "m", 2)[0], key, "dropped");
        // The list can't be read: only a key past its known expiry counts as used up.
        assert!(spent(None, "m", 2).is_empty());
        assert_eq!(spent(None, "m", EXPIRY)[0], key);
        // Added again under another name, with no record of its own.
        assert_eq!(spent(Some(&[]), "again", 2), vec![key]);
        // A new registration: the mark alone is enough.
        let used = crate::hl_key::once_listed(state, safe);
        assert_eq!(spent_for_batch(&used, &load_seen(state, "again")), [key]);
        // The next key is a new one, and the used one keeps its file.
        let next = crate::hl_key::ensure_fresh(state, safe, &cfg, &used).unwrap();
        assert_ne!(next, key);
        assert_eq!(crate::hl_key::keys(state, safe), vec![next, key]);
        // A record that can't be read is kept aside, and every key counts as used from then on.
        std::fs::write(seen_path(state, "m"), b"{").unwrap();
        observe_agents(state, "m", safe, &[], 3).unwrap();
        assert_eq!(
            std::fs::read(seen_path(state, "m").with_extension("json.bad")).unwrap(),
            b"{"
        );
        assert_eq!(crate::hl_key::once_listed(state, safe), vec![next, key]);
    }

    /// A removal takes off every wallet of Orbit's listed under the names it removed, and not a key
    /// first seen after it was prepared.
    #[test]
    fn a_removal_records_every_wallet_it_took_off() {
        use crate::owner::hyperliquid_signer::{
            Removal, load_seen, record_agents, removed_wallets,
        };
        let dir = tempfile::tempdir().unwrap();
        let (acting, main, later, other) = (
            Address::repeat_byte(1),
            Address::repeat_byte(2),
            Address::repeat_byte(3),
            Address::repeat_byte(4),
        );
        let named = |a, name: &str| ExtraAgent {
            name: name.into(),
            ..at(a, None)
        };
        let before = [
            named(acting, "safe-operator"),
            named(main, "trader"),
            named(other, "mine"),
        ];
        record_agents(dir.path(), "m", &before, 5).unwrap();
        record_agents(dir.path(), "m", &[named(later, "safe-operator")], 20).unwrap();
        let removal = Removal {
            machine: "m".into(),
            safe: Address::repeat_byte(0x5a),
            operator: acting,
            names: vec!["trader".into(), "safe-operator".into()],
            root: None,
            batch: None,
            created_at_ms: 10,
            agent: None,
        };
        assert_eq!(
            removed_wallets(
                &removal,
                &[later, acting, main],
                &load_seen(dir.path(), "m")
            ),
            vec![acting, main]
        );
    }

    /// A replacement that leaves Orbit's older separate key under a name says the old key stays;
    /// one that leaves the main key keeps the main key's sentence.
    #[test]
    fn a_partial_replacement_names_the_key_that_stays() {
        use crate::owner::hyperliquid_signer::Replaces;
        let mut r = Replaces {
            key: Address::repeat_byte(3),
            old_listed: true,
            left: vec!["bot".into()],
            left_main: false,
        };
        assert_eq!(
            prepared(&r),
            "This approval registers a new key for Orbit, but Orbit's old key stays registered on your Hyperliquid account under \"bot\"."
        );
        r.left_main = true;
        assert_eq!(prepared(&r), crate::hl_key::switch_partial(&r.left));
    }

    /// A replacement says prepared, waiting, done, and nothing once it can't run, has waited too
    /// long or finished a day ago. It never claims the old key goes where the batch can't do it.
    #[test]
    fn a_replacement_says_where_it_stands() {
        use crate::owner::hyperliquid_signer::Replaces;
        let new = Address::repeat_byte(3);
        let mut r = Replaces {
            key: new,
            old_listed: true,
            left: vec![],
            left_main: false,
        };
        let say = |r: &Replaces, status: &str, ran, listed: &[ExtraAgent], first, now| {
            replacement(r, status, ran, listed, first, now, 100)
        };
        assert_eq!(
            say(&r, "awaiting_owner_execution", None, &[], None, 0),
            Some(("prepared", REPLACE_PREPARED.into()))
        );
        assert_eq!(
            say(&r, "executed", Some(10), &[], None, 50),
            Some(("waiting", REPLACE_WAITING.into()))
        );
        assert_eq!(say(&r, "executed", Some(10), &[], None, 111), None);
        for over in ["stale", "superseded", "reverted"] {
            assert_eq!(say(&r, over, None, &[], None, 0), None, "{over}");
        }
        let listed = [at(new, Some(EXPIRY))];
        // Listed by the permissions step while the batch still waits: nothing was replaced.
        assert_eq!(
            say(&r, "awaiting_owner_execution", None, &listed, Some(5), 6),
            None
        );
        let (state, text) = say(&r, "listed", None, &listed, Some(5), 6).unwrap();
        assert_eq!(state, "done");
        assert_eq!(Some(text), replaced(EXPIRY));
        assert_eq!(
            say(&r, "listed", None, &listed, Some(5), 6 + DONE_SHOWN_MS),
            None
        );
        r.old_listed = false;
        assert_eq!(prepared(&r), REPLACE_PREPARED_NO_OLD);
        r.left = vec![String::new()];
        assert!(prepared(&r).contains("stays registered"));
    }
}
