//! A simulation names an earlier send of the same kind of action that can still go through. A hint
//! for the agent, never a refusal: doing the same thing twice on purpose stays possible.
use serde_json::{Value, json};

use crate::indexer::store::{IndexerStore, OperationRow};
use crate::writes::CallSpec;

/// On the row of a swap sent by its quote: the tokens of that quote, which is soon gone.
const SWAP_TOKENS: &str = "swap_tokens";

pub(crate) const FIELD: &str = "earlier_send_open";

const WORDS: &str = "An action like this one was sent earlier and can still go through. If this is \
the same one, don't send it again: both can run. Look it up in list_operations by its \
idempotency_key, and check the position or balance.";

/// Adds the hint to a simulation's answer. A ledger that doesn't answer adds nothing.
pub(crate) fn annotate(
    value: &mut Value,
    store: &IndexerStore,
    quotes: &crate::quotes::QuoteStore,
    machine: &str,
    call: &CallSpec,
) {
    let Ok(rows) = store.pending_operations() else {
        return;
    };
    if let (Some(open), Some(obj)) = (
        hint(&rows, machine, &asked(call, quotes, machine), quotes),
        value.as_object_mut(),
    ) {
        obj.insert(FIELD.into(), open);
    }
}

/// `detail`, the row of a swap that was sent, with the tokens the row `before` it still names.
/// Without two token addresses there it stays as it is.
pub(crate) fn keep_tokens(detail: &mut Value, before: Option<&OperationRow>) {
    if detail["kind"] != "swap" || detail["order"].is_object() {
        return;
    }
    let before = before.and_then(|r| serde_json::from_str::<Value>(&r.detail_json).ok());
    if let Some([input, output]) = before.as_ref().and_then(tokens)
        && [&input, &output]
            .iter()
            .all(|t| t.parse::<alloy::primitives::Address>().is_ok())
    {
        detail[SWAP_TOKENS] = json!({"input_token": input, "output_token": output});
    }
}

/// The call as a send's row keeps it: a swap asked for by its quote names the quote's tokens.
fn asked(call: &CallSpec, quotes: &crate::quotes::QuoteStore, machine: &str) -> Value {
    quoted(
        serde_json::to_value(call).unwrap_or_default(),
        quotes,
        machine,
    )
}

/// A swap that has only its quote's id, with the quote's tokens while the quote is still there.
fn quoted(mut call: Value, quotes: &crate::quotes::QuoteStore, machine: &str) -> Value {
    if call["kind"] == "swap"
        && tokens(&call).is_none()
        && let Some(id) = call["quote_id"].as_str()
        && let Ok(q) = quotes.get_even_if_stale(id, machine)
    {
        call[SWAP_TOKENS] = json!({
            "input_token": format!("{:?}", q.input_token),
            "output_token": format!("{:?}", q.output_token),
        });
    }
    call
}

/// The call a row was saved with. It is under `call` until the send has an answer (as text on
/// older rows), and the row itself after that. A bridge that isn't in a block yet counts as its
/// call; one that is has been sent.
fn saved(detail: &Value) -> Option<Value> {
    if let Ok(b) = serde_json::from_value::<crate::bridges::PendingBridge>(detail.clone()) {
        return b.sent_block.is_none().then(|| {
            json!({"kind": "bridge", "order": {"input_token": b.input_token,
                "output_token": b.output_token, "dest_chain": b.dest_chain}})
        });
    }
    match detail.get("call") {
        Some(Value::String(text)) => serde_json::from_str(text).ok(),
        Some(call) => Some(call.clone()),
        None => Some(detail.clone()),
    }
}

fn hint(
    rows: &[OperationRow],
    machine: &str,
    asked: &Value,
    quotes: &crate::quotes::QuoteStore,
) -> Option<Value> {
    // The newest one first: the one the agent most likely lost track of.
    let row = rows.iter().rev().find(|r| {
        r.machine == machine
            && crate::reliability::may_have_been_sent(r)
            && serde_json::from_str::<Value>(&r.detail_json)
                .ok()
                .and_then(|detail| saved(&detail))
                .is_some_and(|sent| alike(&quoted(sent, quotes, machine), asked))
    })?;
    Some(json!({
        "idempotency_key": row.id,
        "status": row.status,
        "tx_hash": row.tx_hash,
        "what_to_do": WORDS,
    }))
}

fn word(v: &Value, at: &str) -> Option<String> {
    v.pointer(at)
        .and_then(Value::as_str)
        .map(str::to_ascii_lowercase)
}

/// What a swap gives and receives, in any form its row has.
fn tokens(v: &Value) -> Option<[String; 2]> {
    ["/order", "/call/order", "/swap_tokens"]
        .iter()
        .find_map(|at| {
            Some([
                word(v, &format!("{at}/input_token"))?,
                word(v, &format!("{at}/output_token"))?,
            ])
        })
}

/// The same action on the same tokens. Amounts and prices are left out: a call prepared again
/// has a new quote. A swap whose tokens nobody knows any more counts as alike.
fn alike(sent: &Value, asked: &Value) -> bool {
    const PLACES: [&str; 8] = [
        "/kind",
        "/action",
        "/mgmt_action",
        "/to",
        "/data",
        "/order/input_token",
        "/order/output_token",
        "/order/dest_chain",
    ];
    if sent["kind"] == "swap" && asked["kind"] == "swap" {
        return match (tokens(sent), tokens(asked)) {
            (Some(sent), Some(asked)) => sent == asked,
            _ => true,
        };
    }
    word(sent, "/kind").is_some() && PLACES.iter().all(|at| word(sent, at) == word(asked, at))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::reliability::status as st;

    fn harvest(action: &str) -> CallSpec {
        CallSpec::Harvest {
            action: action.into(),
            params: Default::default(),
            swap_orders: Vec::new(),
        }
    }

    fn row(id: &str, machine: &str, status: &str, call: &CallSpec) -> OperationRow {
        OperationRow {
            id: id.into(),
            machine: machine.into(),
            kind: "execute".into(),
            status: status.into(),
            reason_code: None,
            reason: None,
            remediation: None,
            tx_hash: (status == st::PENDING).then(|| "0xab".into()),
            detail_json: json!({ "call": call }).to_string(),
            created_unix: 1,
            updated_unix: 1,
        }
    }

    use crate::pipeline::{ExecOutcome, PipelineCtx, record_operation_outcome};
    use crate::writes::{BridgeOrderArgs, ExecTarget, ExecuteArgsCore, ExecutionResult};

    const GIVES: u8 = 0xaa;
    const RECEIVES: u8 = 0xbb;

    async fn context() -> PipelineCtx {
        use crate::setup::requirements::tests_support as support;
        support::offline_pipeline_ctx(&support::demo_settings_dead_rpc()).await
    }

    fn token(byte: u8) -> String {
        format!("{:?}", alloy::primitives::Address::repeat_byte(byte))
    }

    fn quote(input: u8, output: u8, out: u64) -> crate::quotes::Quote {
        use alloy::primitives::{Address, Bytes, U256};
        crate::quotes::Quote {
            adapter: "kyber",
            input_token: Address::repeat_byte(input),
            output_token: Address::repeat_byte(output),
            input_amount: U256::from(1u64),
            expected_out: U256::from(out),
            min_out: U256::from(out),
            // Part of the id: a new quote never has the id of the one before.
            data: Bytes::from(out.to_be_bytes().to_vec()),
            execution_target: Address::ZERO,
            approval_target: Address::ZERO,
            price_impact_pct: None,
            valid_hint_s: 30,
            slippage_bps: 50,
        }
    }

    fn by_quote(ctx: &PipelineCtx, output: u8, out: u64) -> CallSpec {
        CallSpec::Swap {
            quote_id: Some(ctx.quotes.put("demo", quote(GIVES, output, out))),
            order: None,
        }
    }

    /// A send as Orbit saves it: the row from before it, with the call as it was built, then the
    /// outcome written over it by the pipeline.
    fn sent(ctx: &PipelineCtx, key: &str, call: &CallSpec, status: &str, block: Option<u64>) {
        let built = match call {
            CallSpec::Swap {
                quote_id: Some(id), ..
            } => {
                let q = ctx.quotes.get_even_if_stale(id, "demo").unwrap();
                json!({"kind": "swap", "order": {
                    "input_token": format!("{:?}", q.input_token),
                    "output_token": format!("{:?}", q.output_token)}})
            }
            other => json!(other),
        };
        let kind = crate::reliability::operation_kind(crate::writes::build::label_for(call));
        ctx.indexer
            .lock()
            .unwrap()
            .record_operation(&OperationRow {
                kind: kind.into(),
                tx_hash: None,
                detail_json: json!({
                    "broadcast_probe": {"from": token(0x11), "chain": "base", "nonce": 1,
                        "target": "mainnet"},
                    "call": crate::writes::execute::probe_call(&built.to_string()),
                })
                .to_string(),
                ..row(key, "demo", st::SEND_UNCONFIRMED, call)
            })
            .unwrap();
        outcome(ctx, key, call, status, block);
    }

    fn core(key: &str) -> ExecuteArgsCore {
        ExecuteArgsCore {
            sim_receipt: "sim1".into(),
            idempotency_key: key.into(),
            initiator: "agent".into(),
            target: ExecTarget::Mainnet,
        }
    }

    fn outcome(ctx: &PipelineCtx, key: &str, call: &CallSpec, status: &str, block: Option<u64>) {
        let done = ExecOutcome::Executed(ExecutionResult {
            timings: None,
            idempotency_key: key.into(),
            duplicate: false,
            status: status.into(),
            tx_hash: Some("0xab".into()),
            gas_used: None,
            gas: None,
            block,
            decoded_events: vec![],
            error: None,
            notes: None,
            core_order: None,
            core_transfer: None,
        });
        record_operation_outcome(ctx, "demo", &core(key), call, Ok(&done));
    }

    /// The key that a simulation of `call` names.
    fn named(ctx: &PipelineCtx, call: &CallSpec) -> Option<String> {
        let mut answer = json!({});
        let store = ctx.indexer.lock().unwrap();
        annotate(&mut answer, &store, &ctx.quotes, "demo", call);
        Some(answer.get(FIELD)?["idempotency_key"].as_str()?.into())
    }

    fn detail(ctx: &PipelineCtx, key: &str) -> Value {
        let row = ctx.indexer.lock().unwrap().get_operation(key).unwrap();
        serde_json::from_str(&row.unwrap().detail_json).unwrap()
    }

    /// By the time Orbit stops waiting for a swap its quote is gone. The row still says which
    /// tokens it was for.
    #[tokio::test]
    async fn a_swap_orbit_stopped_waiting_for_is_named_after_its_quote_is_gone() {
        let mut ctx = context().await;
        let first = by_quote(&ctx, RECEIVES, 10);
        sent(&ctx, "first", &first, "pending", None);
        let row = detail(&ctx, "first");
        assert!(row.get("call").is_none() && row["order"].is_null(), "{row}");

        ctx.quotes = std::sync::Arc::new(crate::quotes::QuoteStore::new(30));
        let again = by_quote(&ctx, RECEIVES, 11);
        assert!(json!(again)["quote_id"] != json!(first)["quote_id"]);
        assert_eq!(named(&ctx, &again).as_deref(), Some("first"));
        let other = by_quote(&ctx, 0xcc, 11);
        assert_eq!(named(&ctx, &other), None);
    }

    /// Writing the outcome never depends on the tokens: without two addresses in the row before
    /// it, the row is the one Orbit writes without them.
    #[tokio::test]
    async fn an_outcome_is_written_the_same_without_readable_tokens() {
        let call = CallSpec::Swap {
            quote_id: Some("q_gone".into()),
            order: None,
        };
        let written = |ctx: &PipelineCtx| detail(ctx, "first").to_string();
        let alone = context().await;
        outcome(&alone, "first", &call, "pending", None);
        assert!(!written(&alone).contains(SWAP_TOKENS));
        let one = json!({"input_token": token(GIVES)});
        let named = json!({"input_token": "USDC", "output_token": "WETH"});
        let odd = json!({"input_token": 1, "output_token": [token(GIVES)]});
        for before in [
            "not json".to_string(),
            "[]".into(),
            json!({"call": 7}).to_string(),
            json!({"call": {"kind": "swap", "order": null}}).to_string(),
            json!({"call": {"kind": "swap", "order": one}}).to_string(),
            json!({"call": {"kind": "swap", "order": named}}).to_string(),
            json!({"call": {"kind": "swap", "order": odd}}).to_string(),
        ] {
            let ctx = context().await;
            ctx.indexer
                .lock()
                .unwrap()
                .record_operation(&OperationRow {
                    kind: "swap".into(),
                    tx_hash: None,
                    detail_json: before.clone(),
                    ..row("first", "demo", st::SEND_UNCONFIRMED, &call)
                })
                .unwrap();
            outcome(&ctx, "first", &call, "pending", None);
            assert_eq!(written(&ctx), written(&alone), "{before}");
            let row = ctx.indexer.lock().unwrap().get_operation("first").unwrap();
            assert_eq!(row.unwrap().status, st::PENDING, "{before}");
        }
    }

    /// Only an open swap gets them, and it keeps them when its row is written over again.
    #[tokio::test]
    async fn only_an_open_swap_keeps_its_tokens_and_keeps_them_when_written_again() {
        let ctx = context().await;
        let swap = by_quote(&ctx, RECEIVES, 10);
        sent(&ctx, "first", &swap, "pending", None);
        let tokens = json!({"input_token": token(GIVES).to_lowercase(),
            "output_token": token(RECEIVES).to_lowercase()});
        for _ in 0..2 {
            assert_eq!(detail(&ctx, "first")[SWAP_TOKENS], tokens);
            outcome(&ctx, "first", &swap, "pending", None);
        }
        // The row Orbit writes for a settled one, or for another kind, has nothing new.
        for (call, status) in [
            (swap.clone(), "success"),
            (swap, "reverted"),
            (harvest("core.order"), "pending"),
            (harvest("core.order"), "success"),
        ] {
            let ctx = context().await;
            ctx.quotes.put("demo", quote(GIVES, RECEIVES, 10));
            sent(&ctx, "one", &call, status, None);
            let row = detail(&ctx, "one");
            assert!(row.get(SWAP_TOKENS).is_none(), "{status}: {row}");
            assert_eq!(row["kind"], json!(call)["kind"], "{status}: {row}");
        }
    }

    /// A refusal over an open send leaves its row exactly as it is.
    #[tokio::test]
    async fn a_refusal_changes_nothing_on_an_open_swap() {
        let ctx = context().await;
        let swap = by_quote(&ctx, RECEIVES, 10);
        sent(&ctx, "first", &swap, "pending", None);
        let before = detail(&ctx, "first");
        let refused = crate::error::Error::PolicyDenied {
            rule: "x".into(),
            explanation: "y".into(),
            remediation: None,
        };
        record_operation_outcome(&ctx, "demo", &core("first"), &swap, Err(&refused));
        assert_eq!(detail(&ctx, "first"), before);
        // One that never went out has no tokens on its row either.
        record_operation_outcome(&ctx, "demo", &core("never"), &swap, Err(&refused));
        assert!(detail(&ctx, "never").get(SWAP_TOKENS).is_none());
    }

    /// A row without its tokens: the quote says them while it is there. After that any swap may be
    /// the same one.
    #[tokio::test]
    async fn a_swap_whose_tokens_were_not_saved_goes_by_its_quote() {
        let mut ctx = context().await;
        let first = by_quote(&ctx, RECEIVES, 10);
        ctx.indexer
            .lock()
            .unwrap()
            .record_operation(&OperationRow {
                detail_json: json!(first).to_string(),
                ..row("first", "demo", st::PENDING, &first)
            })
            .unwrap();
        let other = by_quote(&ctx, 0xcc, 11);
        assert_eq!(
            named(&ctx, &by_quote(&ctx, RECEIVES, 11)).as_deref(),
            Some("first")
        );
        assert_eq!(named(&ctx, &other), None);

        ctx.quotes = std::sync::Arc::new(crate::quotes::QuoteStore::new(30));
        assert_eq!(
            named(&ctx, &by_quote(&ctx, 0xcc, 11)).as_deref(),
            Some("first")
        );
        assert_eq!(named(&ctx, &harvest("core.order")), None);
    }

    /// Every other kind of action, before and after the pipeline wrote its outcome, and no more
    /// once it is settled.
    #[tokio::test]
    async fn every_kind_is_named_while_it_is_open_and_not_after() {
        let manage = |action: &str| CallSpec::ManagePosition {
            mgmt_action: action.into(),
            mgmt_params: Default::default(),
            acct_action: None,
            acct_params: Default::default(),
        };
        let bridge = |to: &str| CallSpec::Bridge {
            order: BridgeOrderArgs {
                bridge_id: 3,
                dest_chain: to.into(),
                recipient: Some(token(0x22)),
                input_token: token(GIVES),
                output_token: token(RECEIVES),
                input_amount: "10".into(),
                min_output_amount: "9".into(),
                amounts: Default::default(),
                fill_deadline_offset_s: None,
                cctp_finality: None,
            },
        };
        let raw = |to: u8| CallSpec::Raw {
            to: token(to),
            data: "0x01".into(),
            value: None,
        };
        for (call, other) in [
            (harvest("core.order"), harvest("core.cancel")),
            (
                manage("aavev3.repay_asset.USDC"),
                manage("aavev3.repay_asset.WETH"),
            ),
            (bridge("mainnet"), bridge("arbitrum")),
            (raw(0x33), raw(0x44)),
        ] {
            let ctx = context().await;
            sent(&ctx, "open", &call, "pending", None);
            assert_eq!(named(&ctx, &call).as_deref(), Some("open"), "{call:?}");
            assert_eq!(named(&ctx, &other), None, "{other:?}");
            for settled in ["success", "reverted"] {
                let ctx = context().await;
                sent(&ctx, "done", &call, settled, Some(7));
                assert_eq!(named(&ctx, &call), None, "{settled}: {call:?}");
            }
            // The row as it is before the outcome, with the call as JSON and as text.
            for saved in [json!(call), json!(json!(call).to_string())] {
                let ctx = context().await;
                ctx.indexer
                    .lock()
                    .unwrap()
                    .record_operation(&OperationRow {
                        detail_json: json!({ "call": saved }).to_string(),
                        ..row("sent", "demo", st::SEND_UNCONFIRMED, &call)
                    })
                    .unwrap();
                assert_eq!(named(&ctx, &call).as_deref(), Some("sent"), "{saved}");
            }
        }
    }

    /// The row a swap really left on a local copy of the network, tokens not saved.
    #[tokio::test]
    async fn a_real_row_of_an_open_swap_is_named() {
        let ctx = context().await;
        ctx.indexer
            .lock()
            .unwrap()
            .record_operation(&OperationRow {
                kind: "swap".into(),
                detail_json: json!({
                    "activity_provenance": {"chain": "base", "display_label": null,
                        "module": token(0x55), "protocol": null, "safe_address": token(0x66),
                        "summary": {"kind": "swap"}, "version": 1},
                    "broadcast_probe": {"chain": "base", "from": token(0x11), "nonce": 1,
                        "recipient": null, "reduces": false, "sent_unix": 1,
                        "signed_hashes": ["0xab"], "target": "mainnet",
                        "words": "Swap 20 USDC (about $19.99) for 0.0126 WETH (about $19.97)."},
                    "kind": "swap", "order": null, "quote_id": "q_gone",
                })
                .to_string(),
                ..row("stuck", "demo", st::PENDING, &harvest("unused"))
            })
            .unwrap();
        assert_eq!(
            named(&ctx, &by_quote(&ctx, RECEIVES, 11)).as_deref(),
            Some("stuck")
        );
    }
}
