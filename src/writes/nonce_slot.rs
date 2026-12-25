//! One reservation of a wallet's nonce across every Orbit sender. Each send saves its slot
//! (sender, network, nonce) in its ledger row before the broadcast: a `broadcast_probe`, or a
//! guardian funding row's own `operator`, `chain` and `nonce`. While such a row is unresolved
//! (`pending` or `send_unconfirmed`), its nonce stays that send's: a transaction the network
//! dropped leaves `pending` reading that nonce as free, and a second flow signing there would
//! take the slot of a send that may still be rebroadcast or replaced. Senders read their nonce
//! under the shared send gate (`send_gate`), then ask here before signing.
use crate::indexer::store::{IndexerStore, OperationRow};
use alloy::primitives::Address;

/// The owner's sentence when another unresolved Orbit send holds the nonce.
pub const HELD: &str = "Another send from this wallet on this network is still unresolved, so nothing was sent. Try again once it has settled.";
/// [`HELD`] for a payment to the protection wallet, with where the person can settle it.
pub const HELD_BY_PROTECTION: &str = "The payment to your protection wallet is still open on this network, so nothing was sent. Settings › Protection shows it, and you can close it there if it's no longer needed.";
/// The stable code of that refusal.
pub const CODE: &str = "send_unresolved";
const MARK: &str = " (held by operation `";

/// The unresolved send that holds a nonce: its ledger row id and kind (never an address).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Holder {
    pub id: String,
    pub kind: String,
}

impl Holder {
    /// The refusal text: [`HELD`], then the holding operation, which [`refusal_data`] reads
    /// back wherever the text becomes a tool refusal.
    pub fn refusal(&self) -> String {
        format!("{HELD}{MARK}{}`, {})", self.id, self.kind)
    }

    fn owner_words(&self) -> &'static str {
        if self.kind == "guardian_funding" {
            HELD_BY_PROTECTION
        } else {
            HELD
        }
    }

    /// The exact call that settles the holding send, by its kind.
    pub fn next(&self) -> String {
        let attest = format!(
            "If its transaction is on chain, call resolve_operation with operation_id `{id}`, finding \"executed\", that transaction's hash as evidence and attested_by; if the network dropped it, call resolve_operation with operation_id `{id}`, finding \"not_executed\", evidence and attested_by (Orbit first checks on a reference connection that the send never mined and its nonce is unused). Then send again.",
            id = self.id
        );
        // A gas transfer's bytes aren't sent again after its review window: a new plan takes its
        // number.
        if let Some(plan_id) = self
            .id
            .strip_prefix("gas_route:")
            .or_else(|| self.id.strip_prefix("gas_return:"))
        {
            return format!(
                "Call get_gas_send_status with plan_id `{plan_id}`. If it says that a new plan can replace this transfer, prepare that plan and show it to the user. {attest}"
            );
        }
        match self.id.strip_prefix("guardian-funding:") {
            Some(plan_id) if self.kind == "guardian_funding" => format!(
                "Call execute_operator_guardian_funding with plan_id `{plan_id}` and the same safe: it records the transfer if one of its attempts mined, and otherwise sends it again at its own nonce. If get_protection_plan has close_payment with status not_needed, the payment can be closed instead: tell the user its words; they can close it in Settings › Protection, or agree here to the fee it names. {attest}"
            ),
            _ => format!(
                "Call list_incomplete_operations to see operation `{}`. {attest}",
                self.id
            ),
        }
    }
}

/// The refusal's `data` for a tool answer whose message carries [`Holder::refusal`]:
/// `code`, `owner_words`, `operation` and `next`. `None` for any other message.
pub fn refusal_data(message: &str) -> Option<serde_json::Value> {
    let rest = &message[message.find(MARK)? + MARK.len()..];
    let (id, rest) = rest.split_once("`, ")?;
    let kind = rest.split_once(')')?.0;
    let holder = Holder {
        id: id.to_string(),
        kind: kind.to_string(),
    };
    Some(serde_json::json!({
        "code": CODE,
        "owner_words": holder.owner_words(),
        "operation": {"id": holder.id, "kind": holder.kind},
        "next": holder.next(),
    }))
}

/// A tool refusal whose message carries a held nonce gets its `data` ([`refusal_data`]), unless
/// it already has some.
pub fn with_data(mut e: rmcp::ErrorData) -> rmcp::ErrorData {
    if e.data.is_none()
        && let Some(data) = refusal_data(&e.message)
    {
        e.data = Some(data);
    }
    e
}

/// The slot an unresolved row holds: `(sender, network, nonce)`. Dev (fork) sends hold none.
pub(crate) fn slot(row: &OperationRow) -> Option<(Address, String, u64)> {
    if let Some(p) = crate::reliability::parse_broadcast_probe(&row.detail_json) {
        return (p.target != "dev").then_some((p.from, p.chain, p.nonce));
    }
    if row.kind != "guardian_funding" {
        return None;
    }
    let d: serde_json::Value = serde_json::from_str(&row.detail_json).ok()?;
    Some((
        d.get("operator")?.as_str()?.parse().ok()?,
        d.get("chain")?.as_str()?.to_string(),
        d.get("nonce")?.as_u64()?,
    ))
}

/// The unresolved send other than `except` (a ledger row id) that holds `nonce` or a later
/// nonce of `from` on `chain`. An unreadable ledger is an error, never "free".
pub fn held_by_another(
    store: &IndexerStore,
    from: Address,
    chain: &str,
    nonce: u64,
    except: &str,
) -> Result<Option<Holder>, String> {
    held_by_others(store, from, chain, nonce, &[except])
}

/// [`held_by_another`], leaving out every row in `except`.
pub fn held_by_others(
    store: &IndexerStore,
    from: Address,
    chain: &str,
    nonce: u64,
    except: &[&str],
) -> Result<Option<Holder>, String> {
    any_slot(store, except, |f, c, n| {
        f == from && c == chain && n >= nonce
    })
}

/// The unresolved send other than those in `except` that saved exactly this nonce: the check before
/// a saved transaction at `nonce` is sent again or replaced.
pub fn held_at(
    store: &IndexerStore,
    from: Address,
    chain: &str,
    nonce: u64,
    except: &[&str],
) -> Result<Option<Holder>, String> {
    any_slot(store, except, |f, c, n| {
        f == from && c == chain && n == nonce
    })
}

fn any_slot(
    store: &IndexerStore,
    except: &[&str],
    hit: impl Fn(Address, &str, u64) -> bool,
) -> Result<Option<Holder>, String> {
    let rows = store
        .pending_operations()
        .map_err(|_| "Orbit could not check its other sends from this wallet; nothing was sent.")?;
    Ok(rows
        .iter()
        .find(|r| {
            !except.contains(&r.id.as_str()) && slot(r).is_some_and(|(f, c, n)| hit(f, &c, n))
        })
        .map(|r| Holder {
            id: r.id.clone(),
            kind: r.kind.clone(),
        }))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(id: &str, kind: &str, status: &str, detail: serde_json::Value) -> OperationRow {
        OperationRow {
            id: id.into(),
            machine: "demo".into(),
            kind: kind.into(),
            status: status.into(),
            reason_code: None,
            reason: None,
            remediation: None,
            tx_hash: None,
            detail_json: detail.to_string(),
            created_unix: 1,
            updated_unix: 1,
        }
    }

    /// A probed send and a guardian funding row each hold their nonce while unresolved, for
    /// everyone but themselves; a settled row, another wallet, network or an earlier nonce
    /// hold nothing; a fork send never does.
    #[test]
    fn an_unresolved_send_holds_its_nonce_for_every_other_sender() {
        let dir = tempfile::tempdir().unwrap();
        let store = IndexerStore::open(&dir.path().join("i.db")).unwrap();
        let me = Address::repeat_byte(1);
        let probe = |n: u64, target: &str| {
            serde_json::json!({"broadcast_probe": {"from": format!("{me:?}"), "chain": "mainnet",
                "nonce": n, "target": target}})
        };
        store
            .record_operation(&row(
                "gas_return:a",
                "operator_native",
                "pending",
                probe(7, "mainnet"),
            ))
            .unwrap();
        store
            .record_operation(&row("fork", "execute", "pending", probe(9, "dev")))
            .unwrap();
        store
            .record_operation(&row("done", "execute", "executed", probe(9, "mainnet")))
            .unwrap();
        assert!(
            held_by_another(&store, me, "mainnet", 7, "guardian-funding:x")
                .unwrap()
                .is_some()
        );
        assert!(
            !held_by_another(&store, me, "mainnet", 7, "gas_return:a")
                .unwrap()
                .is_some()
        );
        assert!(
            !held_by_another(&store, me, "mainnet", 8, "x")
                .unwrap()
                .is_some()
        );
        assert!(
            !held_by_another(&store, me, "base", 7, "x")
                .unwrap()
                .is_some()
        );
        assert!(
            !held_by_another(&store, Address::repeat_byte(2), "mainnet", 7, "x")
                .unwrap()
                .is_some()
        );
        store
            .record_operation(&row(
                "guardian-funding:g",
                "guardian_funding",
                "send_unconfirmed",
                serde_json::json!({"operator": me, "chain": "mainnet", "nonce": 8}),
            ))
            .unwrap();
        assert!(
            held_by_another(&store, me, "mainnet", 8, "gas_return:b")
                .unwrap()
                .is_some()
        );
        assert!(
            !held_by_another(&store, me, "mainnet", 8, "guardian-funding:g")
                .unwrap()
                .is_some()
        );
        assert!(
            held_at(&store, me, "mainnet", 8, &["gas_return:b"])
                .unwrap()
                .is_some()
        );
        assert!(
            !held_at(&store, me, "mainnet", 6, &["gas_return:b"])
                .unwrap()
                .is_some()
        );
    }
}
