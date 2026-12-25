//! An action that went out at the number (nonce) of an earlier transfer of the same wallet, so
//! only one of the two can go through (`writes::take_number`). Its row names every version of
//! those transfers. When one of them is mined after all, the action didn't happen and can't any
//! more: once that is final its key is free again. A number used by any other transaction is
//! decided as for every send.
use alloy::primitives::{Address, B256};
use alloy::providers::Provider;
use serde_json::{Value, json};

use super::{BroadcastProbe, first_send, parse_broadcast_probe, status as st};
use crate::indexer::store::OperationRow;

/// In a `broadcast_probe` (and a kept first send): the transfers it competes with.
pub(crate) const INSTEAD_OF: &str = "instead_of";

/// In a `broadcast_probe` (and a kept first send): the action closes or withdraws.
pub(crate) const CLOSES: &str = "closes";
/// In a `broadcast_probe` (and a kept first send): the action closes, withdraws or cancels an
/// order, by Orbit's own classification (`take_number::is_way_out`).
pub(crate) const WAY_OUT: &str = "way_out";
/// In a `broadcast_probe`: the earlier transfer used the number, and whether it succeeded.
const EARLIER: &str = "earlier_transfer";
/// With it: whether that is final, and else about how long that takes.
const EARLIER_FINAL: &str = "earlier_transfer_final";
const WAIT_S: &str = "wait_estimate_s";
/// On the row of an action's first versions once it was sent again at the next number: the key of
/// that action.
const SUPERSEDED: &str = "superseded_key";

/// What Activity says, for a person. One sentence per outcome.
const LINE_OPEN: &str = "This was sent in place of an earlier transfer that was still open. Only one of the two can go through.";
const LINE_DONE: &str = "This replaced an earlier transfer, which didn’t go through.";
const LINE_BOTH_FAILED: &str =
    "This action failed. The earlier transfer it replaced didn’t go through either.";
const LINE_WENT_THROUGH: &str =
    "The earlier transfer went through instead, so this action was not carried out.";
const LINE_WENT_THROUGH_FIRST: &str =
    "The earlier transfer went through first, so this action was not carried out.";
const LINE_FAILED: &str = "The earlier transfer failed, but it took this action's place, so this action was not carried out.";
const LINE_NOT_FINAL: &str = "The network hasn't made this final yet.";
/// When the action may be asked for again. The one place that says so to a person.
const LINE_ASK_AGAIN: &str = "You can ask for this action again once it’s final.";
/// The same for a way out that waits only for a "safe" block, which comes sooner.
const LINE_ASK_SOON: &str = "You can ask for this action again soon.";
/// A way out where Orbit doesn't wait for that ([`before_final`]).
const LINE_ASK_NOW: &str = "You can ask for this action again now.";
/// The same for the agent.
const WAIT: &str = "Nothing was sent twice. Ask for the action again with the SAME idempotency_key once that is final, not before.";
/// The same for a way out that waits only for a "safe" block.
const WAIT_SAFE: &str = "Nothing was sent twice. Ask for the action again with the SAME idempotency_key once the network calls that block safe, which comes sooner than final, not before.";
/// The same for a way out that needn't wait any longer.
const ASK_NOW: &str = "Tell the user. If they still want it, read the position first, then ask for the action again with the SAME idempotency_key: Orbit sends it at the next number, with today's prices, and keeps watching the first one.";
const ASK_AGAIN: &str = "Nothing was sent twice. Tell the user. If they still want the action, read the position first, then ask for it again with the SAME idempotency_key: Orbit checks it again at today's prices.";
/// Neither is mined after all: the block with the earlier transfer is gone.
const OPEN_AGAIN: &str = "The network took back the block with the earlier transfer, so either of the two can still go through. Orbit keeps checking.";

/// `ledger` reason code of an action whose number an earlier transfer used.
pub(crate) const CODE: &str = "earlier_transfer_used_the_number";

/// Networks whose blocks are called "safe" long before they are final (Base about half a minute
/// instead of a quarter of an hour, Ethereum about ten minutes instead of sixteen). A way out may
/// be asked for again from then on; everywhere else, and for everything else, only final counts.
fn before_final(chain: &str) -> bool {
    matches!(crate::chain::chain_id_for(chain), Some(1 | 8453))
}

/// Whether an action on `chain` may be asked for again from a "safe" block on.
fn goes_by_safe(chain: &str, way_out: bool) -> bool {
    way_out && before_final(chain)
}

/// What an action still waits for before it may be asked for again.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Until {
    Final,
    Safe,
    Now,
}

impl Until {
    pub(crate) fn of(won: &Won, chain: &str, way_out: bool) -> Self {
        match (goes_by_safe(chain, way_out), won.safe) {
            (false, _) => Self::Final,
            (true, false) => Self::Safe,
            (true, true) => Self::Now,
        }
    }
}

/// How the earlier transfer that used the number ended.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Won {
    pub succeeded: bool,
    /// Every connection asked for it that answers "safe" has it in such a block, the sending one
    /// among them, on a network where that is enough for a way out.
    pub safe: bool,
    /// Why it isn't confirmed yet, when the network isn't what Orbit waits for.
    pub held_up: Option<String>,
    /// The age of the newest "safe" and of the newest final block, in seconds: about how long it
    /// takes until the next one.
    safe_age: Option<i64>,
    final_age: Option<i64>,
}

impl Won {
    /// About how long until the action may be asked for again.
    fn wait_s(&self, chain: &str, way_out: bool) -> Option<i64> {
        if goes_by_safe(chain, way_out) {
            self.safe_age.or(self.final_age)
        } else {
            self.final_age
        }
    }
}

fn said(won: &Won, is_final: bool) -> String {
    let line = match (won.succeeded, is_final) {
        (true, true) => LINE_WENT_THROUGH,
        (true, false) => LINE_WENT_THROUGH_FIRST,
        (false, _) => LINE_FAILED,
    };
    if is_final {
        line.to_owned()
    } else {
        format!("{line} {LINE_NOT_FINAL}")
    }
}

/// For the agent, while it isn't final.
pub(crate) fn not_final(won: &Won, until: Until) -> String {
    let held_up = won
        .held_up
        .as_deref()
        .map_or(String::new(), |why| format!(" {why}"));
    let next = match until {
        Until::Final => WAIT,
        Until::Safe => WAIT_SAFE,
        Until::Now => ASK_NOW,
    };
    format!("{}{held_up} {next}", said(won, false))
}

/// The refusal of an action that is asked for again too early. `None`: the row isn't one.
#[cfg(feature = "write")]
pub(crate) fn too_early(row: &OperationRow) -> Option<String> {
    let detail: Value = serde_json::from_str(&row.detail_json).ok()?;
    let probe = &detail["broadcast_probe"];
    if !probe[EARLIER].is_string() || probe[EARLIER_FINAL] == true {
        return None;
    }
    let reason = row.reason.as_deref()?;
    Some(match probe[WAIT_S].as_i64() {
        Some(s) => format!("{reason} {}", estimate(s)),
        None => reason.to_owned(),
    })
}

pub(crate) fn estimate(seconds: i64) -> String {
    match (seconds + 59) / 60 {
        ..=1 => "That usually takes about a minute.".into(),
        minutes => format!("That usually takes about {minutes} minutes."),
    }
}

/// What a person is told about an action that took, or tried to take, an earlier transfer's
/// number: the category and the line in Activity, and whether it wasn't carried out.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Told {
    pub category: &'static str,
    pub line: String,
    pub not_carried_out: bool,
    pub closes: bool,
    /// About how long until it may be asked for again; `line` says it too.
    pub wait_s: Option<i64>,
}

/// `None` for every other action. `status` is the row's, or the stored answer's.
pub(crate) fn told(detail_json: &str, status: &str) -> Option<Told> {
    if is_superseded(detail_json) {
        return None;
    }
    let sent = first_send::recorded(detail_json).filter(|s| !s.instead_of.is_empty())?;
    let detail: Value = serde_json::from_str(detail_json).ok()?;
    let earlier = detail["broadcast_probe"][EARLIER].as_str();
    let mut wait_s = None;
    let (category, line) = match (earlier, status) {
        (_, st::EXECUTED | st::EXECUTED_ATTESTED | "success" | "confirmed") => {
            ("done", LINE_DONE.to_owned())
        }
        (_, st::REVERTED | "failed") => ("failed", LINE_BOTH_FAILED.to_owned()),
        (Some(how), _) => {
            let won = Won {
                succeeded: how == "succeeded",
                ..Won::default()
            };
            let is_final = detail["broadcast_probe"][EARLIER_FINAL] == true;
            let mut line = said(&won, is_final);
            if !is_final {
                // Its key is free already.
                let next = if super::never_reached_chain(status) {
                    LINE_ASK_NOW
                } else {
                    wait_s = detail["broadcast_probe"][WAIT_S].as_i64();
                    if goes_by_safe(&sent.chain, sent.way_out) {
                        LINE_ASK_SOON
                    } else {
                        LINE_ASK_AGAIN
                    }
                };
                line = format!("{line} {next}");
                // Only with a number from the network.
                if let Some(seconds) = wait_s {
                    line = format!("{line} {}", estimate(seconds));
                }
            }
            ("failed", line)
        }
        (
            None,
            st::PENDING | st::SEND_UNCONFIRMED | st::RECEIPT_UNCONFIRMED | "unknown_broadcast",
        ) => ("progress", LINE_OPEN.to_owned()),
        _ => return None,
    };
    Some(Told {
        category,
        not_carried_out: earlier.is_some() && category == "failed" && status != st::REVERTED,
        line,
        closes: sent.closes,
        wait_s,
    })
}

/// [`told`], for `list_operations` and `list_executions`. `answer` is the stored answer, which is
/// all that still says it once the action settled.
pub(crate) fn told_json(detail_json: &str, status: &str, answer: Option<&Value>) -> Option<Value> {
    let told = told(detail_json, status).or_else(|| {
        answer?.pointer("/notes/earlier_transfer")?;
        let (category, line) = match status {
            "success" | st::EXECUTED => ("done", LINE_DONE),
            "failed" | st::REVERTED => ("failed", LINE_BOTH_FAILED),
            _ => return None,
        };
        Some(Told {
            category,
            line: line.to_owned(),
            not_carried_out: false,
            closes: false,
            wait_s: None,
        })
    })?;
    Some(json!({"category": told.category, "line": told.line,
        "action_not_carried_out": told.not_carried_out, "wait_estimate_s": told.wait_s}))
}

/// `detail_json` with how the earlier transfer ended; `None` takes that back. A row that only
/// kept its number gets it on its probe.
fn noted(
    detail_json: &str,
    won: Option<&Won>,
    is_final: bool,
    wait_s: Option<i64>,
) -> Option<String> {
    let sent = first_send::recorded(detail_json)?;
    let base = if is_final {
        first_send::over(detail_json)?
    } else {
        detail_json.to_owned()
    };
    let mut detail: Value = serde_json::from_str(&base).ok()?;
    let probe = detail.get_mut("broadcast_probe")?.as_object_mut()?;
    match won {
        Some(won) => {
            let how = if won.succeeded { "succeeded" } else { "failed" };
            probe.insert(EARLIER.into(), json!(how));
            probe.insert(EARLIER_FINAL.into(), json!(is_final));
            probe.insert(WAIT_S.into(), json!(wait_s));
            if let Value::Object(sent) = sent.json() {
                for (name, value) in sent {
                    probe.entry(name).or_insert(value);
                }
            }
        }
        None => {
            for name in [EARLIER, EARLIER_FINAL, WAIT_S] {
                probe.remove(name);
            }
        }
    }
    Some(detail.to_string())
}

/// The detail and the reason of an action that an earlier transfer ended for good.
pub(crate) fn ended(detail_json: &str, won: &Won) -> Option<(String, String)> {
    Some((
        noted(detail_json, Some(won), true, None)?,
        format!("{} {ASK_AGAIN}", said(won, true)),
    ))
}

/// `op` once the network took back the block with the earlier transfer: what the row says about it
/// goes, and both are open again. `None`: it says nothing.
pub(crate) fn taken_back(op: &OperationRow, now: i64) -> Option<OperationRow> {
    is_noted(&op.detail_json).then_some(())?;
    Some(OperationRow {
        reason_code: None,
        reason: Some(OPEN_AGAIN.into()),
        detail_json: noted(&op.detail_json, None, false, None)?,
        updated_unix: now,
        ..op.clone()
    })
}

/// The first versions of `op`, whose number the earlier transfer used, as a row of their own: the
/// action goes out again at the next number, and these are still watched. Were the network to take
/// that block back, one of them could go through as well, and then both are listed and counted.
#[cfg(feature = "write")]
pub(crate) fn kept_apart(op: &OperationRow, now: i64) -> Option<OperationRow> {
    let mut sent = first_send::recorded(&op.detail_json)?;
    let id = format!("{}@{}", op.id, sent.nonce);
    let under = |amount: &mut crate::indexer::store::SpendRow| amount.ref_id = id.clone();
    sent.released.iter_mut().for_each(under);
    sent.amounts.values_mut().for_each(under);
    sent.counted = false;
    let mut detail: Value = serde_json::from_str(&op.detail_json).ok()?;
    let row = detail.as_object_mut()?;
    row.remove("first_send");
    row.insert("broadcast_probe".into(), sent.json());
    row.insert(SUPERSEDED.into(), json!(op.id));
    Some(OperationRow {
        status: st::NEVER_BROADCAST.into(),
        reason_code: Some(CODE.into()),
        reason: Some("An earlier transfer used this action's number, so it was asked for again and sent at the next one. Orbit watches this first one until that is final.".into()),
        remediation: None,
        tx_hash: None,
        detail_json: detail.to_string(),
        updated_unix: now,
        id,
        ..op.clone()
    })
}

/// The action these first versions belong to ([`kept_apart`]).
pub(crate) fn superseded_key(detail_json: &str) -> Option<String> {
    let detail: Value = serde_json::from_str(detail_json).ok()?;
    Some(detail[SUPERSEDED].as_str()?.to_owned())
}

/// Whether the row is only kept to be watched: it isn't an action of its own to anybody.
pub(crate) fn is_superseded(detail_json: &str) -> bool {
    superseded_key(detail_json).is_some()
}

/// Whether the row says that an earlier transfer used its number.
pub(crate) fn is_noted(detail_json: &str) -> bool {
    serde_json::from_str::<Value>(detail_json)
        .is_ok_and(|d| d["broadcast_probe"][EARLIER].is_string())
}

/// What became of the transfers an action competes with.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Earlier {
    /// One of them used the number, for good.
    Final(Won),
    /// One of them is mined, and that can still change.
    Mined(Won),
    /// None of them is mined there.
    NotMined,
    Unread,
}

pub(crate) fn hashes(v: &Value) -> Vec<B256> {
    v[INSTEAD_OF]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|h| h.as_str()?.parse().ok())
        .collect()
}

/// The transfers this row's send competes with. Empty for every ordinary send.
pub(crate) fn of(detail_json: &str) -> Vec<B256> {
    serde_json::from_str::<Value>(detail_json)
        .map(|d| hashes(&d["broadcast_probe"]))
        .unwrap_or_default()
}

fn hex(v: &Value) -> Option<u64> {
    u64::from_str_radix(v.as_str()?.strip_prefix("0x")?, 16).ok()
}

/// What one connection shows about a transfer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Shown {
    Unread,
    NotMined,
    Mined {
        succeeded: bool,
        safe: bool,
        is_final: bool,
    },
}

/// The newest "safe" and final block of a connection: number and age. `None`: it can't say.
#[derive(Clone, Copy, Debug, Default)]
struct Heads {
    safe: Option<(u64, Option<i64>)>,
    last: Option<(u64, Option<i64>)>,
    /// A connection without final blocks (`bridges::absence`) has only its receipt to go by.
    no_final: bool,
}

async fn heads(provider: &impl Provider, chain: &str) -> Heads {
    let head = async |tag: &'static str| {
        provider
            .raw_request::<_, Option<Value>>("eth_getBlockByNumber".into(), (tag, false))
            .await
    };
    let read = |block: Option<Value>| {
        let block = block?;
        let now = chrono::Utc::now().timestamp();
        let at = hex(&block["timestamp"]).and_then(|t| i64::try_from(t).ok());
        Some((hex(&block["number"])?, at.map(|at| (now - at).max(0))))
    };
    let (last, no_final) = match head("finalized").await {
        Ok(block) => (read(block), false),
        Err(e) => (
            None,
            e.as_error_resp()
                .is_some_and(|r| crate::bridges::absence::BRIDGE_NO_FINALITY.contains(&r.code)),
        ),
    };
    let safe = if before_final(chain) {
        head("safe").await.ok().and_then(read)
    } else {
        None
    };
    Heads {
        safe,
        last,
        no_final,
    }
}

/// What `provider` shows about `hash`, sent from `from` at `nonce`.
async fn on(
    provider: &impl Provider,
    chain: &str,
    hash: B256,
    from: Address,
    nonce: u64,
) -> (Shown, Heads) {
    let nothing = |shown| (shown, Heads::default());
    let receipt = match provider.get_transaction_receipt(hash).await {
        Err(_) => return nothing(Shown::Unread),
        Ok(None) => return nothing(Shown::NotMined),
        Ok(Some(r)) => r,
    };
    let (Some(block), true) = (
        receipt.block_number,
        receipt.transaction_hash == hash && receipt.block_hash.is_some(),
    ) else {
        return nothing(Shown::NotMined);
    };
    // The receipt has no number: the transaction itself says which one it used.
    let tx = match provider
        .raw_request::<_, Option<Value>>("eth_getTransactionByHash".into(), (hash,))
        .await
    {
        Ok(Some(tx)) => tx,
        _ => return nothing(Shown::Unread),
    };
    if receipt.from != from || hex(&tx["nonce"]) != Some(nonce) {
        return nothing(Shown::NotMined);
    }
    let heads = heads(provider, chain).await;
    let has = |head: Option<(u64, Option<i64>)>| head.is_some_and(|(n, _)| n >= block);
    let is_final = has(heads.last) || heads.no_final;
    let shown = Shown::Mined {
        succeeded: receipt.status(),
        safe: is_final || has(heads.safe),
        is_final,
    };
    (shown, heads)
}

/// Connections by name: nothing else of an address is shown.
pub(crate) fn names(urls: &[String]) -> String {
    let names: Vec<String> = urls
        .iter()
        .filter_map(|u| Some(url::Url::parse(u).ok()?.host_str()?.to_owned()))
        .collect();
    names.join(", ")
}

/// A connection this much further behind than another one is what Orbit waits for.
const BEHIND_S: i64 = crate::onboard::reference_rpc::SETTLED_BLOCK_MAX_AGE_S as i64;

/// What became of `earlier`, the transfers signed at `nonce` of `from`. The sending connection
/// decides, `sending` by name, and one of Orbit's reference connections has to show the same, where
/// there are any. Each of those is asked: a free one can be days behind with its final blocks while
/// the next one is current. A reverted transfer used the number as well.
pub(crate) async fn look(
    provider: &impl Provider,
    chain: &str,
    from: Address,
    nonce: u64,
    earlier: &[B256],
    sending: &str,
) -> Earlier {
    for hash in earlier {
        let (shown, own) = on(provider, chain, *hash, from, nonce).await;
        match shown {
            Shown::NotMined => {}
            Shown::Unread => return Earlier::Unread,
            Shown::Mined {
                succeeded,
                safe,
                is_final,
            } => {
                let one = Mined {
                    hash: *hash,
                    from,
                    nonce,
                    succeeded,
                    safe,
                    is_final,
                };
                return seconded(chain, one, own, sending).await;
            }
        }
    }
    Earlier::NotMined
}

/// A transfer as the sending connection shows it.
struct Mined {
    hash: B256,
    from: Address,
    nonce: u64,
    succeeded: bool,
    safe: bool,
    is_final: bool,
}

async fn seconded(chain: &str, one: Mined, own: Heads, sending: &str) -> Earlier {
    let urls = crate::onboard::reference_rpc::endpoints(chain);
    let limit =
        std::time::Duration::from_secs(crate::onboard::reference_rpc::REFERENCE_READ_TIMEOUT_S);
    let age = |head: Option<(u64, Option<i64>)>| head.and_then(|(_, age)| age);
    let mut won = Won {
        succeeded: one.succeeded,
        safe_age: age(own.safe),
        final_age: age(own.last),
        ..Won::default()
    };
    let newer = |a: Option<i64>, b: Option<i64>| a.into_iter().chain(b).min();
    let (mut answered, mut is_safe, mut is_final) = (false, false, urls.is_empty());
    for url in &urls {
        let Ok(node) =
            crate::chain::provider_from_endpoints(std::slice::from_ref(url), "reference")
        else {
            continue;
        };
        let asked = on(&node, chain, one.hash, one.from, one.nonce);
        let Ok((shown, heads)) = tokio::time::timeout(limit, asked).await else {
            continue;
        };
        won.safe_age = newer(won.safe_age, age(heads.safe));
        won.final_age = newer(won.final_age, age(heads.last));
        answered |= shown != Shown::Unread;
        if let Shown::Mined {
            succeeded,
            safe,
            is_final: theirs,
        } = shown
            && succeeded == one.succeeded
        {
            is_safe |= safe;
            is_final |= theirs;
        }
        if one.is_final && is_final {
            break;
        }
    }
    if one.is_final && is_final {
        return Earlier::Final(won);
    }
    won.safe = before_final(chain) && one.safe && is_safe;
    let behind = age(own.last).filter(|mine| {
        !one.is_final
            && won
                .final_age
                .is_some_and(|newest| *mine > newest + BEHIND_S)
    });
    won.held_up = if !answered && !urls.is_empty() {
        Some(format!(
            "Orbit's second connection for this network ({}) isn't answering, so Orbit can't confirm it.",
            names(&urls)
        ))
    } else {
        behind.map(|age| {
            format!(
                "The connection Orbit sends through ({sending}) is behind: its newest final block is about {} minutes old.",
                age / 60
            )
        })
    };
    Earlier::Mined(won)
}

/// What a pass does with a row that competes with an earlier transfer.
pub(crate) enum Verdict {
    /// Nothing here decides it: it is resolved like any other send.
    Ordinary,
    Wait,
    Became(&'static str, String, Option<String>),
}

pub(crate) async fn verdict(provider: &impl Provider, op: &OperationRow, sending: &str) -> Verdict {
    let earlier = of(&op.detail_json);
    let Some(BroadcastProbe {
        from, chain, nonce, ..
    }) = parse_broadcast_probe(&op.detail_json).filter(|_| !earlier.is_empty())
    else {
        return Verdict::Ordinary;
    };
    // Its own receipt decides first, whichever version it was.
    let mut own = first_send::signed_hashes(&op.detail_json);
    own.extend(op.tx_hash.as_deref().and_then(|h| h.parse::<B256>().ok()));
    match first_send::mined_among(provider, &own).await {
        Err(()) => return Verdict::Wait,
        Ok(Some(_)) => return Verdict::Ordinary,
        Ok(None) => {}
    }
    match look(provider, &chain, from, nonce, &earlier, sending).await {
        // Taken back by the network: both are open again.
        Earlier::NotMined if is_noted(&op.detail_json) => {
            match noted(&op.detail_json, None, false, None) {
                Some(detail) => Verdict::Became(st::PENDING, OPEN_AGAIN.into(), Some(detail)),
                None => Verdict::Wait,
            }
        }
        Earlier::NotMined => Verdict::Ordinary,
        Earlier::Unread => Verdict::Wait,
        Earlier::Mined(won) => {
            // A way out needn't wait for final: its key is free now, and what was signed for it
            // stays on the row and is watched (`late_sends`).
            let way_out = first_send::recorded(&op.detail_json).is_some_and(|s| s.way_out);
            let until = Until::of(&won, &chain, way_out);
            let now = until == Until::Now;
            let reason = not_final(&won, until);
            if !now && op.reason.as_deref() == Some(reason.as_str()) {
                return Verdict::Wait;
            }
            let wait_s = won.wait_s(&chain, way_out).filter(|_| !now);
            Verdict::Became(
                if now {
                    st::NEVER_BROADCAST
                } else {
                    st::PENDING
                },
                reason,
                noted(&op.detail_json, Some(&won), false, wait_s),
            )
        }
        // Every version of this action was signed at the same number, so none can arrive any more.
        Earlier::Final(won) => match ended(&op.detail_json, &won) {
            Some((detail, reason)) => Verdict::Became(st::NEVER_BROADCAST, reason, Some(detail)),
            None => Verdict::Wait,
        },
    }
}
