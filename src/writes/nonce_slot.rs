//! One reservation of a wallet's nonce across every Orbit sender. Each send saves its slot
//! (sender, network, nonce) in its ledger row before the broadcast: a `broadcast_probe`, or a
//! guardian funding row's own `operator`, `chain` and `nonce`. While such a row is unresolved
//! (`pending` or `send_unconfirmed`), its nonce stays that send's: a transaction the network
//! dropped leaves `pending` reading that nonce as free, and a second flow signing there would
//! take the slot of a send that may still be rebroadcast or replaced. Senders read their nonce
//! under the shared send gate (`send_gate`), then ask here before signing.
use crate::indexer::store::{IndexerStore, OperationRow};
use alloy::primitives::Address;

/// The refusal when another unresolved Orbit send holds the nonce.
pub const HELD: &str = "Another send from this wallet on this network is still unresolved, so nothing was sent. Try again once it has settled.";

/// The slot an unresolved row holds: `(sender, network, nonce)`. Dev (fork) sends hold none.
fn slot(row: &OperationRow) -> Option<(Address, String, u64)> {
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

/// Whether an unresolved send other than `except` (a ledger row id) holds `nonce` or a later
/// nonce of `from` on `chain`. An unreadable ledger is an error, never "free".
pub fn held_by_another(
    store: &IndexerStore,
    from: Address,
    chain: &str,
    nonce: u64,
    except: &str,
) -> Result<bool, String> {
    any_slot(store, except, |f, c, n| {
        f == from && c == chain && n >= nonce
    })
}

/// Whether an unresolved send other than `except` saved exactly this nonce: the check before
/// a saved transaction at `nonce` is sent again or replaced.
pub fn held_at(
    store: &IndexerStore,
    from: Address,
    chain: &str,
    nonce: u64,
    except: &str,
) -> Result<bool, String> {
    any_slot(store, except, |f, c, n| {
        f == from && c == chain && n == nonce
    })
}

fn any_slot(
    store: &IndexerStore,
    except: &str,
    hit: impl Fn(Address, &str, u64) -> bool,
) -> Result<bool, String> {
    let rows = store
        .pending_operations()
        .map_err(|_| "Orbit could not check its other sends from this wallet; nothing was sent.")?;
    Ok(rows
        .iter()
        .any(|r| r.id != except && slot(r).is_some_and(|(f, c, n)| hit(f, &c, n))))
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
        assert!(held_by_another(&store, me, "mainnet", 7, "guardian-funding:x").unwrap());
        assert!(!held_by_another(&store, me, "mainnet", 7, "gas_return:a").unwrap());
        assert!(!held_by_another(&store, me, "mainnet", 8, "x").unwrap());
        assert!(!held_by_another(&store, me, "base", 7, "x").unwrap());
        assert!(!held_by_another(&store, Address::repeat_byte(2), "mainnet", 7, "x").unwrap());
        store
            .record_operation(&row(
                "guardian-funding:g",
                "guardian_funding",
                "send_unconfirmed",
                serde_json::json!({"operator": me, "chain": "mainnet", "nonce": 8}),
            ))
            .unwrap();
        assert!(held_by_another(&store, me, "mainnet", 8, "gas_return:b").unwrap());
        assert!(!held_by_another(&store, me, "mainnet", 8, "guardian-funding:g").unwrap());
        assert!(held_at(&store, me, "mainnet", 8, "gas_return:b").unwrap());
        assert!(!held_at(&store, me, "mainnet", 6, "gas_return:b").unwrap());
    }
}
