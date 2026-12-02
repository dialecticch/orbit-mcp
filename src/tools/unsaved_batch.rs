//! `get_reviewed_batch_status` for a Safe transaction Orbit never saved a
//! review for: a plain answer about the transaction.
//!
//! The Safe's transaction list says which nonce the transaction has and
//! what it claims happened; the CHAIN decides, because the list indexes
//! executions late:
//!
//! - `executed` / `reverted` only with the Safe's own `ExecutionSuccess` /
//!   `ExecutionFailure` for this hash in the receipt of the transaction the
//!   list names, and the Safe's nonce past it;
//! - `superseded` ("can never run") only when the Safe's nonce is past it AND
//!   a different transaction ran at THAT nonce: its Safe hash, recomputed from
//!   the list's fields with our nonce, is the hash whose execution event the
//!   chain shows (the Safe runs exactly one transaction per nonce, and the
//!   hash commits to the nonce);
//! - anything else past its turn is `unknown`: check again shortly.
//!
//! Nothing is signed, proposed or simulated here.
use super::Service;
use super::finalize_setup::ReviewedBatchStatusArgs;
use alloy::primitives::{Address, B256, U256, keccak256};
use rmcp::ErrorData as McpError;
use serde_json::{Value, json};

alloy::sol! {
    #[sol(rpc)]
    interface IUnsavedBatchSafe {
        function nonce() external view returns (uint256);
    }
}

/// What the Safe's transaction list said about one hash.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Listed {
    /// The list doesn't have it.
    Absent,
    /// The list couldn't be read (unsupported network, busy, malformed).
    Unreadable,
    Found {
        safe: Address,
        nonce: u64,
        executed: bool,
        /// `None` while not executed, or when the list doesn't say.
        successful: Option<bool>,
        tx_hash: Option<B256>,
    },
}

/// Read the list's answer for `hash`.
pub(crate) fn parse_listed(status: u16, body: &str, hash: B256) -> Listed {
    if status == 404 {
        return Listed::Absent;
    }
    if status != 200 {
        return Listed::Unreadable;
    }
    let Ok(v) = serde_json::from_str::<Value>(body) else {
        return Listed::Unreadable;
    };
    parse_entry(&v, hash).unwrap_or(Listed::Unreadable)
}

fn parse_entry(v: &Value, hash: B256) -> Option<Listed> {
    let same_hash = v["safeTxHash"]
        .as_str()
        .and_then(|h| h.parse::<B256>().ok())
        == Some(hash);
    let safe = v["safe"].as_str().and_then(|s| s.parse::<Address>().ok());
    let nonce = v["nonce"]
        .as_u64()
        .or_else(|| v["nonce"].as_str().and_then(|n| n.parse().ok()));
    // The Queue Service has no `isExecuted`: a row is executed once it names its
    // transaction (`txHash`), and `failed` is the opposite of the old
    // `isSuccessful`, null until executed.
    let tx_hash = match &v["txHash"] {
        Value::Null => None,
        Value::String(h) => Some(h.parse::<B256>().ok()?),
        _ => return None,
    };
    match (same_hash, safe, nonce) {
        (true, Some(safe), Some(nonce)) => Some(Listed::Found {
            safe,
            nonce,
            executed: tx_hash.is_some(),
            successful: v["failed"].as_bool().map(|failed| !failed),
            tx_hash,
        }),
        _ => None,
    }
}

/// The transactions the list says executed at `nonce`, kept only when the
/// list's own fields, hashed with THAT nonce, give the listed `safeTxHash`
/// (a list that files a real execution under the wrong nonce never proves
/// our turn was taken). `(safe_tx_hash, transaction_hash)`.
pub(crate) fn parse_executed_at(
    body: &str,
    safe: Address,
    chain_id: u64,
    nonce: u64,
) -> Vec<(B256, B256)> {
    let Ok(v) = serde_json::from_str::<Value>(body) else {
        return vec![];
    };
    v["results"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|r| {
            let listed: B256 = r["safeTxHash"].as_str()?.parse().ok()?;
            // Executed: it names its transaction.
            let tx: B256 = r["txHash"].as_str()?.parse().ok()?;
            (bound_hash(r, safe, chain_id, nonce)? == listed).then_some((listed, tx))
        })
        .collect()
}

/// The Safe transaction hash of one listed entry's fields at `nonce`.
fn bound_hash(r: &Value, safe: Address, chain_id: u64, nonce: u64) -> Option<B256> {
    let uint = |k: &str| -> Option<U256> {
        match &r[k] {
            Value::String(s) => s.parse().ok(),
            Value::Number(n) => n.as_u64().map(U256::from),
            Value::Null => Some(U256::ZERO),
            _ => None,
        }
    };
    let addr = |k: &str| -> Option<Address> {
        match &r[k] {
            Value::String(s) => s.parse().ok(),
            Value::Null => Some(Address::ZERO),
            _ => None,
        }
    };
    let data = match &r["data"] {
        Value::String(s) => alloy::hex::decode(s).ok()?,
        Value::Null => vec![],
        _ => return None,
    };
    let tx = crate::onboard::propose::SafeTx {
        // The Queue Service sends a zero address as null; a missing field is no answer.
        to: match r.get("to")? {
            Value::Null => Address::ZERO,
            v => v.as_str()?.parse().ok()?,
        },
        value: uint("value")?,
        data: data.into(),
        operation: u8::try_from(r["operation"].as_u64()?).ok()?,
        safeTxGas: uint("safeTxGas")?,
        baseGas: uint("baseGas")?,
        gasPrice: uint("gasPrice")?,
        gasToken: addr("gasToken")?,
        refundReceiver: addr("refundReceiver")?,
        nonce: U256::from(nonce),
    };
    Some(crate::onboard::propose::safe_tx_hash(safe, chain_id, &tx))
}

/// What the chain showed for one Safe transaction hash.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Evidence {
    Success,
    Failure,
    /// Nothing was found, or nothing could be read.
    None,
}

/// One receipt log: emitting address, topics, data.
pub(crate) type RawLog = (Address, Vec<B256>, Vec<u8>);

/// The Safe's own execution event for `hash` among one receipt's logs. Safe
/// versions differ only in whether txHash is indexed; the exact layout is
/// required, never payment bytes read as a hash.
pub(crate) fn execution_in(logs: &[RawLog], safe: Address, hash: B256) -> Evidence {
    for (address, topics, data) in logs {
        if *address != safe {
            continue;
        }
        let kind = match topics.first() {
            Some(t) if *t == keccak256("ExecutionSuccess(bytes32,uint256)") => Evidence::Success,
            Some(t) if *t == keccak256("ExecutionFailure(bytes32,uint256)") => Evidence::Failure,
            _ => continue,
        };
        let matches = match (topics.len(), data.len()) {
            (2, 32) => topics[1] == hash,
            (1, 64) => data[..32] == hash[..],
            _ => false,
        };
        if matches {
            return kind;
        }
    }
    Evidence::None
}

/// What the chain says, gathered once per answer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Chain {
    /// The Safe's current nonce, when it could be read.
    pub nonce: Option<U256>,
    /// This hash's execution in the receipt the list names.
    pub ours: Evidence,
    /// A DIFFERENT transaction's execution at this nonce, read on chain.
    pub other_ran_at_nonce: bool,
}

impl Chain {
    fn unread() -> Self {
        Self {
            nonce: None,
            ours: Evidence::None,
            other_ran_at_nonce: false,
        }
    }
}

const NO_REVIEW: &str = "Orbit has no saved review for this transaction.";

/// The plain answer for one listed transaction against what the chain shows.
pub(crate) fn classify(listed: &Listed, expected_safe: Address, chain: &Chain) -> Value {
    let answer = |state: &str, sentence: String, retry: bool| json!({"state": state, "sentence": sentence, "retry": retry});
    let check_again = |why: &str| {
        answer(
            "unknown",
            format!("{NO_REVIEW} {why} Nothing was sent. Check again shortly."),
            true,
        )
    };
    let (nonce, executed) = match listed {
        Listed::Absent => {
            return answer(
                "not_found",
                format!(
                    "{NO_REVIEW} Your Safe's transaction list doesn't have it either, so there \
                     is nothing to sign for it."
                ),
                false,
            );
        }
        Listed::Unreadable => {
            return check_again("Your Safe's transaction list couldn't be read just now.");
        }
        Listed::Found { safe, .. } if *safe != expected_safe => {
            return answer(
                "other_safe",
                format!("{NO_REVIEW} This transaction belongs to a different Safe."),
                false,
            );
        }
        Listed::Found {
            nonce, executed, ..
        } => (U256::from(*nonce), *executed),
    };
    let Some(current) = chain.nonce else {
        return check_again("Your Safe couldn't be read just now to tell what happened to it.");
    };
    if current > nonce {
        return match (chain.ours, chain.other_ran_at_nonce) {
            (Evidence::Success, _) => answer(
                "executed",
                format!("{NO_REVIEW} It has already run. Nothing to sign for it."),
                false,
            ),
            (Evidence::Failure, _) => answer(
                "reverted",
                format!(
                    "{NO_REVIEW} It ran and failed, so nothing it would have changed was \
                     changed. Nothing to sign for it."
                ),
                false,
            ),
            (Evidence::None, true) => answer(
                "superseded",
                format!(
                    "{NO_REVIEW} A different transaction already took its place in your \
                     Safe's queue, so this one can never run. Nothing to sign for it, and it \
                     can be left as it is."
                ),
                false,
            ),
            (Evidence::None, false) => check_again(
                "Its turn in your Safe's queue has passed, but Orbit can't yet confirm \
                 whether it ran or another transaction took its place.",
            ),
        };
    }
    // Not yet its turn on chain: a list that says it ran is ahead of itself.
    if executed {
        return check_again("Your Safe's transaction list and the network disagree about it.");
    }
    if current == nonce {
        answer(
            "queued_next",
            format!(
                "{NO_REVIEW} It hasn't run yet and is next in your Safe's queue, waiting for \
                 your wallets to approve and run it. Orbit didn't review it, so check what it \
                 does before approving it."
            ),
            false,
        )
    } else {
        answer(
            "queued_behind",
            format!(
                "{NO_REVIEW} It hasn't run yet and is waiting behind other transactions in \
                 your Safe's queue. Orbit didn't review it, so check what it does before \
                 approving it."
            ),
            false,
        )
    }
}

impl Service {
    /// The answer for a hash with no saved review on this Safe.
    pub(crate) async fn unsaved_batch_status(
        &self,
        cfg: &crate::settings::MachineConfig,
        args: &ReviewedBatchStatusArgs,
    ) -> Result<Value, McpError> {
        let chain_id = crate::chain::chain_id_for(&cfg.chain);
        if cfg.safe != args.expected_safe || chain_id != Some(args.expected_chain_id) {
            return Err(McpError::invalid_params(
                "This Safe or network isn't the one named. Nothing was checked; name the Safe \
                 again from list_safes.",
                Some(json!({"code": "safe_identity_mismatch", "retry": false})),
            ));
        }
        let listed = self.listed(args).await;
        let chain = match &listed {
            Listed::Found {
                safe,
                nonce,
                tx_hash,
                ..
            } if *safe == cfg.safe => self.chain_facts(cfg, args, *nonce, *tx_hash).await,
            _ => Chain::unread(),
        };
        let mut body = classify(&listed, cfg.safe, &chain);
        body["reviewed_by_orbit"] = json!(false);
        body["safe"] = json!(args.safe);
        body["safe_address"] = json!(cfg.safe);
        body["chain_id"] = json!(args.expected_chain_id);
        body["safe_tx_hash"] = json!(args.safe_tx_hash);
        if let Listed::Found { nonce, tx_hash, .. } = &listed {
            body["nonce"] = json!(nonce);
            body["transaction_hash"] = json!(tx_hash);
        }
        if let Some(current) = chain.nonce {
            body["safe_nonce"] = json!(current.to_string());
        }
        body["source"] = json!(
            "the Safe's transaction list for the nonce; what happened is read from the network"
        );
        Ok(body)
    }
}

#[cfg(not(test))]
impl Service {
    /// The Queue Service, which holds proposals, executed or not.
    fn service_base(chain_id: u64) -> Option<String> {
        crate::onboard::proposer::queue_base(chain_id)
    }

    /// The Safe's transaction list's answer for `args.safe_tx_hash`.
    async fn listed(&self, args: &ReviewedBatchStatusArgs) -> Listed {
        let Some(base) = Self::service_base(args.expected_chain_id) else {
            return Listed::Unreadable;
        };
        let url = format!("{base}/multisig-transactions/{:#x}", args.safe_tx_hash);
        let http = crate::onboard::service_reads::Client::for_state(&self.settings().state_dir());
        match crate::onboard::service_reads::get_fresh(&http, &url).await {
            Ok(answer) => parse_listed(answer.status, &answer.body, args.safe_tx_hash),
            Err(_) => Listed::Unreadable,
        }
    }

    /// The chain's evidence: the Safe's nonce, this hash's execution in the
    /// receipt the list names, and (past its turn, with no execution of its
    /// own) a different transaction's execution at that nonce.
    async fn chain_facts(
        &self,
        cfg: &crate::settings::MachineConfig,
        args: &ReviewedBatchStatusArgs,
        nonce: u64,
        tx_hash: Option<B256>,
    ) -> Chain {
        use alloy::providers::Provider as _;
        let mut chain = Chain::unread();
        let providers = self.providers();
        let Ok(provider) = providers.get(&cfg.chain) else {
            return chain;
        };
        chain.nonce = IUnsavedBatchSafe::new(cfg.safe, &provider)
            .nonce()
            .call()
            .await
            .ok();
        if !chain.nonce.is_some_and(|n| n > U256::from(nonce)) {
            return chain;
        }
        let in_receipt = async |hash: B256, safe_tx: B256| -> Evidence {
            match provider.get_transaction_receipt(hash).await {
                Ok(Some(r)) => {
                    let logs: Vec<RawLog> = r
                        .inner
                        .logs()
                        .iter()
                        .map(|l| (l.address(), l.topics().to_vec(), l.data().data.to_vec()))
                        .collect();
                    execution_in(&logs, cfg.safe, safe_tx)
                }
                _ => Evidence::None,
            }
        };
        if let Some(hash) = tx_hash {
            chain.ours = in_receipt(hash, args.safe_tx_hash).await;
        }
        if chain.ours != Evidence::None {
            return chain;
        }
        let Some(base) = Self::service_base(args.expected_chain_id) else {
            return chain;
        };
        let url = format!(
            "{base}/safes/{}/multisig-transactions?chainId={}&nonce={nonce}&executed=true&limit=20",
            cfg.safe, args.expected_chain_id
        );
        let http = crate::onboard::service_reads::Client::for_state(&self.settings().state_dir());
        let Ok(answer) = crate::onboard::service_reads::get_fresh(&http, &url).await else {
            return chain;
        };
        if answer.status != 200 {
            return chain;
        }
        for (other, hash) in
            parse_executed_at(&answer.body, cfg.safe, args.expected_chain_id, nonce)
        {
            if other == args.safe_tx_hash {
                continue;
            }
            if in_receipt(hash, other).await != Evidence::None {
                chain.other_ran_at_nonce = true;
                break;
            }
        }
        chain
    }
}

/// Unit tests never reach the real service or a network: they set both.
#[cfg(test)]
impl Service {
    async fn listed(&self, _args: &ReviewedBatchStatusArgs) -> Listed {
        tests::LISTED.with(|l| l.borrow().clone().unwrap_or(Listed::Unreadable))
    }

    async fn chain_facts(
        &self,
        _cfg: &crate::settings::MachineConfig,
        _args: &ReviewedBatchStatusArgs,
        _nonce: u64,
        _tx_hash: Option<B256>,
    ) -> Chain {
        tests::CHAIN.with(|c| c.borrow().clone().unwrap_or_else(Chain::unread))
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    thread_local! {
        /// The Safe service's answer in unit tests (none: unreadable).
        pub(crate) static LISTED: std::cell::RefCell<Option<Listed>> =
            const { std::cell::RefCell::new(None) };
        /// The chain's evidence in unit tests (none: unreadable).
        pub(crate) static CHAIN: std::cell::RefCell<Option<Chain>> =
            const { std::cell::RefCell::new(None) };
    }

    const SAFE: Address = Address::repeat_byte(0x11);
    const HASH: B256 = B256::repeat_byte(0xab);

    fn listed(nonce: u64, executed: bool, successful: Option<bool>) -> Listed {
        Listed::Found {
            safe: SAFE,
            nonce,
            executed,
            successful,
            tx_hash: None,
        }
    }

    fn chain(nonce: Option<u64>, ours: Evidence, other: bool) -> Chain {
        Chain {
            nonce: nonce.map(U256::from),
            ours,
            other_ran_at_nonce: other,
        }
    }

    fn state(l: &Listed, c: Chain) -> String {
        classify(l, SAFE, &c)["state"].as_str().unwrap().to_owned()
    }

    /// A batch at nonce 8, never run, with the Safe at nonce 9 and another
    /// transaction's execution at 8 on chain: superseded.
    #[test]
    fn a_batch_whose_turn_was_taken_is_superseded_in_plain_words() {
        let v = classify(
            &listed(8, false, None),
            SAFE,
            &chain(Some(9), Evidence::None, true),
        );
        assert_eq!(v["state"], "superseded");
        let sentence = v["sentence"].as_str().unwrap();
        assert!(sentence.contains("can never run"), "{sentence}");
        assert!(sentence.contains("Nothing to sign"), "{sentence}");
        assert!(
            !sentence.contains("artifact") && !sentence.contains("nonce"),
            "plain: {sentence}"
        );
        assert_eq!(v["retry"], false);
    }

    /// The list indexes executions late. Right after the owners run it,
    /// the chain's nonce has moved because of THIS transaction while the
    /// list still says not executed: never "can never run", and never
    /// "executed" on the list's word.
    #[test]
    fn a_late_list_never_turns_a_run_transaction_into_superseded() {
        let v = classify(
            &listed(8, false, None),
            SAFE,
            &chain(Some(9), Evidence::None, false),
        );
        assert_eq!(v["state"], "unknown");
        assert_eq!(v["retry"], true);
        assert!(!v["sentence"].as_str().unwrap().contains("never run"));
        // The list says executed, the chain shows nothing for it: unknown.
        assert_eq!(
            state(
                &listed(8, true, Some(true)),
                chain(Some(9), Evidence::None, false)
            ),
            "unknown"
        );
        // The list says executed, the chain hasn't moved past it: unknown.
        assert_eq!(
            state(
                &listed(8, true, Some(true)),
                chain(Some(8), Evidence::Success, false)
            ),
            "unknown"
        );
    }

    #[test]
    fn executed_and_reverted_rest_on_the_chain() {
        assert_eq!(
            state(
                &listed(8, true, None),
                chain(Some(9), Evidence::Success, false)
            ),
            "executed"
        );
        assert_eq!(
            state(
                &listed(8, true, Some(true)),
                chain(Some(9), Evidence::Failure, false)
            ),
            "reverted"
        );
        // The list hasn't caught up, the chain shows this hash ran.
        assert_eq!(
            state(
                &listed(8, false, None),
                chain(Some(9), Evidence::Success, false)
            ),
            "executed"
        );
    }

    #[test]
    fn every_listed_case_has_its_own_state() {
        let none = || chain(Some(9), Evidence::None, false);
        assert_eq!(state(&listed(9, false, None), none()), "queued_next");
        assert_eq!(state(&listed(11, false, None), none()), "queued_behind");
        assert_eq!(
            state(&listed(8, false, None), chain(None, Evidence::None, false)),
            "unknown"
        );
        assert_eq!(state(&Listed::Absent, none()), "not_found");
        assert_eq!(state(&Listed::Unreadable, none()), "unknown");
        let other = Listed::Found {
            safe: Address::repeat_byte(0x22),
            nonce: 8,
            executed: false,
            successful: None,
            tx_hash: None,
        };
        assert_eq!(state(&other, none()), "other_safe");
        assert_eq!(classify(&Listed::Unreadable, SAFE, &none())["retry"], true);
    }

    #[test]
    fn the_execution_event_is_matched_exactly() {
        let success = keccak256("ExecutionSuccess(bytes32,uint256)");
        let failure = keccak256("ExecutionFailure(bytes32,uint256)");
        let unindexed = |at: Address, topic: B256, hash: B256| -> RawLog {
            let mut data = hash.to_vec();
            data.extend([0u8; 32]);
            (at, vec![topic], data)
        };
        assert_eq!(
            execution_in(&[unindexed(SAFE, success, HASH)], SAFE, HASH),
            Evidence::Success
        );
        assert_eq!(
            execution_in(&[unindexed(SAFE, failure, HASH)], SAFE, HASH),
            Evidence::Failure
        );
        // Indexed (Safe 1.4.1).
        let indexed: RawLog = (SAFE, vec![success, HASH], vec![0u8; 32]);
        assert_eq!(execution_in(&[indexed], SAFE, HASH), Evidence::Success);
        // Another hash, another contract: nothing.
        assert_eq!(
            execution_in(
                &[unindexed(SAFE, success, B256::repeat_byte(1))],
                SAFE,
                HASH
            ),
            Evidence::None
        );
        assert_eq!(
            execution_in(
                &[unindexed(Address::repeat_byte(9), success, HASH)],
                SAFE,
                HASH
            ),
            Evidence::None
        );
    }

    #[test]
    fn the_list_answer_is_read_strictly() {
        let body = |hash: B256, nonce: &str| {
            format!(
                r#"{{"safe":"{SAFE}","safeTxHash":"{hash:#x}","chainId":"8453","nonce":{nonce},"txHash":null,"failed":null}}"#
            )
        };
        assert_eq!(
            parse_listed(200, &body(HASH, "8"), HASH),
            listed(8, false, None)
        );
        // The service answers nonces as numbers or strings.
        assert_eq!(
            parse_listed(200, &body(HASH, "\"8\""), HASH),
            listed(8, false, None)
        );
        // Another hash, a missing field, a server error: never a guess.
        assert_eq!(
            parse_listed(200, &body(B256::repeat_byte(1), "8"), HASH),
            Listed::Unreadable
        );
        assert_eq!(parse_listed(200, "{}", HASH), Listed::Unreadable);
        assert_eq!(parse_listed(503, "", HASH), Listed::Unreadable);
        assert_eq!(parse_listed(429, "", HASH), Listed::Unreadable);
        assert_eq!(parse_listed(404, "", HASH), Listed::Absent);
        // Executed: `txHash` names it; `failed` is the opposite of success.
        let tx = B256::repeat_byte(0x55);
        let executed = |failed: &str| {
            format!(
                r#"{{"safe":"{SAFE}","safeTxHash":"{HASH:#x}","nonce":"8","txHash":"{tx:#x}","failed":{failed}}}"#
            )
        };
        assert_eq!(
            parse_listed(200, &executed("false"), HASH),
            Listed::Found {
                safe: SAFE,
                nonce: 8,
                executed: true,
                successful: Some(true),
                tx_hash: Some(tx)
            }
        );
        assert_eq!(
            parse_listed(200, &executed("true"), HASH),
            Listed::Found {
                safe: SAFE,
                nonce: 8,
                executed: true,
                successful: Some(false),
                tx_hash: Some(tx)
            }
        );
        // The old fields alone are not read: still pending.
        let old = format!(
            r#"{{"safe":"{SAFE}","safeTxHash":"{HASH:#x}","nonce":8,"isExecuted":true,"isSuccessful":true,"transactionHash":"{tx:#x}"}}"#
        );
        assert_eq!(parse_listed(200, &old, HASH), listed(8, false, None));
    }

    /// An executed entry counts only when its own fields, hashed
    /// with OUR nonce, give its listed hash. A real execution the list files
    /// under the wrong nonce never makes ours "superseded".
    #[test]
    fn an_execution_listed_at_the_wrong_nonce_never_takes_our_turn() {
        let to = Address::repeat_byte(0x33);
        let entry_at = |real_nonce: u64| {
            let fields = crate::onboard::propose::SafeTx {
                to,
                value: U256::ZERO,
                data: vec![0x12, 0x34].into(),
                operation: 0,
                safeTxGas: U256::ZERO,
                baseGas: U256::ZERO,
                gasPrice: U256::ZERO,
                gasToken: Address::ZERO,
                refundReceiver: Address::ZERO,
                nonce: U256::from(real_nonce),
            };
            let hash = crate::onboard::propose::safe_tx_hash(SAFE, 8453, &fields);
            json!({"safeTxHash": format!("{hash:#x}"), "txHash": format!("{:#x}", B256::repeat_byte(0x55)),
                   "failed": false, "to": to.to_string(), "value": "0", "data": "0x1234",
                   "operation": 0, "safeTxGas": "0", "baseGas": "0", "gasPrice": "0",
                   "gasToken": null, "refundReceiver": null, "nonce": "8", "chainId": "8453"})
        };
        let page = |entry: Value| json!({"results": [entry]}).to_string();
        // Really at nonce 8: kept.
        let kept = parse_executed_at(&page(entry_at(8)), SAFE, 8453, 8);
        assert_eq!(kept.len(), 1);
        // Really at nonce 9, listed under 8: dropped, so the answer is unknown.
        assert!(parse_executed_at(&page(entry_at(9)), SAFE, 8453, 8).is_empty());
        // Another Safe or network: the hash doesn't bind either.
        assert!(parse_executed_at(&page(entry_at(8)), Address::repeat_byte(1), 8453, 8).is_empty());
        assert!(parse_executed_at(&page(entry_at(8)), SAFE, 1, 8).is_empty());
        // Missing fields or not executed: never kept.
        let mut partial = entry_at(8);
        partial.as_object_mut().unwrap().remove("to");
        assert!(parse_executed_at(&page(partial), SAFE, 8453, 8).is_empty());
        let mut queued = entry_at(8);
        queued["txHash"] = Value::Null;
        assert!(parse_executed_at(&page(queued), SAFE, 8453, 8).is_empty());
        // With no proven other execution, a passed turn is unknown.
        assert_eq!(
            state(
                &listed(8, false, None),
                chain(Some(9), Evidence::None, false)
            ),
            "unknown"
        );
    }

    /// Through the tool: a hash Orbit never saved answers in plain words,
    /// writes nothing and says Orbit didn't review it.
    #[tokio::test]
    async fn an_unsaved_hash_gets_a_plain_answer_through_the_tool() {
        let dir = tempfile::tempdir().unwrap();
        let service = crate::tools::tests::offline_service(dir.path()).await;
        let cfg = service.machine_cfg("demo").unwrap();
        let args = || ReviewedBatchStatusArgs {
            safe: "demo".into(),
            expected_safe: cfg.safe,
            expected_chain_id: crate::chain::chain_id_for(&cfg.chain).unwrap(),
            safe_tx_hash: HASH,
        };
        LISTED.with(|l| {
            *l.borrow_mut() = Some(Listed::Found {
                safe: cfg.safe,
                nonce: 8,
                executed: true,
                successful: Some(true),
                tx_hash: None,
            })
        });
        // The list's word alone is not enough to say it ran.
        let v = service.reviewed_batch_status(args()).await.unwrap();
        assert_eq!(v["state"], "unknown", "{v}");
        CHAIN.with(|c| *c.borrow_mut() = Some(chain(Some(9), Evidence::Success, false)));
        let v = service.reviewed_batch_status(args()).await.unwrap();
        LISTED.with(|l| *l.borrow_mut() = None);
        CHAIN.with(|c| *c.borrow_mut() = None);
        assert_eq!(v["state"], "executed", "{v}");
        assert_eq!(v["reviewed_by_orbit"], false);
        assert_eq!(v["nonce"], 8);
        assert_eq!(v["safe_nonce"], "9");
        // Another Safe or network named: refused before anything is read.
        let mut other = args();
        other.expected_chain_id += 1;
        let e = service.reviewed_batch_status(other).await.unwrap_err();
        assert_eq!(e.data.unwrap()["code"], "safe_identity_mismatch");
        let entries: Vec<_> = std::fs::read_dir(dir.path())
            .unwrap()
            .filter_map(Result::ok)
            .map(|e| e.file_name())
            .filter(|n| n == "onboarding-finalization" || n == "onboarding-reviewed-artifacts")
            .collect();
        assert!(entries.is_empty(), "nothing written: {entries:?}");
    }
}
