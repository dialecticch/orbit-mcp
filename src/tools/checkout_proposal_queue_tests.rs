// The queued transaction is the reviewed one, byte for byte, and the service's
// own record is read back against the reviewed digest before Orbit says
// "proposed". Wired from `checkout_proposal`'s test module for its scripted
// Safe-service double.
use super::*;

#[test]
fn the_proposal_carries_the_reviewed_digest_and_nonce() {
    let t = reviewed_target();
    let tx = batch_show::safe_tx(&t.preimage).unwrap();
    let p = propose::proposal_for(t.safe, t.chain_id, &tx, "0x".into());
    assert_eq!(p.safe_tx_hash, t.safe_tx_hash);
    assert_eq!(p.nonce, t.preimage.nonce.to_string());
    assert_eq!(batch_show::digest(&t.preimage).unwrap(), t.safe_tx_hash);
}

#[tokio::test]
async fn a_proposed_change_is_read_back_and_next_names_the_queue_link() {
    let dir = temporary();
    let t = reviewed_target();
    let (host, posts, task) = scripted(healthy(&t)).await;
    let v = run(dir.path(), &host, &t, 4, DelegatePresence::Registered).await;
    assert_eq!(v["outcome"], "proposed", "{v}");
    let queue = crate::kit_chain::safe_queue_url("mainnet", t.safe).unwrap();
    assert_eq!(v["safe_url"], queue.as_str());
    assert_eq!(v["primary_action"]["url"], queue.as_str());
    assert!(v["next"].as_str().unwrap().contains(&queue), "{v}");
    assert_eq!(posts.load(Ordering::SeqCst), 1);
    task.abort();
}

#[tokio::test]
async fn an_accepted_post_whose_record_differs_is_never_called_proposed() {
    for record in [
        // The service holds something else under the digest: another nonce.
        {
            let t = reviewed_target();
            let mut other = found(&t);
            other["nonce"] = json!("5");
            (200, other)
        },
        // Or nothing at all.
        (404, json!({})),
    ] {
        let dir = temporary();
        let t = reviewed_target();
        let mut s = healthy(&t);
        s.lookup_after_post = Some(record);
        let (host, posts, task) = scripted(s).await;
        let v = run(dir.path(), &host, &t, 4, DelegatePresence::Registered).await;
        assert_eq!(v["outcome"], "unknown", "{v}");
        assert_eq!(
            v["export_allowed"], false,
            "something may be queued: no file"
        );
        assert_eq!(
            journal_status(dir.path(), &t),
            Some(journal::Status::Unknown)
        );
        assert_eq!(posts.load(Ordering::SeqCst), 1);
        task.abort();
    }
}

#[tokio::test]
async fn a_service_down_at_proposal_time_hands_over_the_file_and_where_to_open_it() {
    let dir = temporary();
    let t = reviewed_target();
    let mut s = healthy(&t);
    // The lookup before any POST cannot be answered: nothing was ever sent.
    s.lookup = (503, json!({"error": "down"}));
    let (host, posts, task) = scripted(s).await;
    let v = run(dir.path(), &host, &t, 4, DelegatePresence::Registered).await;
    assert_eq!(v["reason_code"], "service_busy", "{v}");
    assert_eq!(v["export_allowed"], true, "{v}");
    assert_eq!(v["fallback"], "owner_export");
    assert_eq!(
        v["tx_builder_json"],
        t.tx_builder_json.clone().unwrap().as_str()
    );
    let builder = crate::kit_chain::safe_builder_url("mainnet", t.safe).unwrap();
    assert_eq!(v["primary_action"]["url"], builder.as_str());
    let next = v["next"].as_str().unwrap();
    assert!(
        next.starts_with(crate::tools::queue_route::EXPORT_NEXT),
        "{next}"
    );
    assert!(
        next.ends_with("Call propose_reviewed_batch again later with the same safe_tx_hash."),
        "{next}"
    );
    assert_eq!(v["service_cause"], "service_error", "{v}");
    assert_eq!(posts.load(Ordering::SeqCst), 0, "nothing was sent");
    task.abort();
}

#[tokio::test]
async fn an_unapproved_proposal_key_signs_nothing_and_offers_the_file() {
    let dir = temporary();
    let t = reviewed_target();
    let (host, posts, task) = scripted(healthy(&t)).await;
    let v = run(dir.path(), &host, &t, 4, DelegatePresence::Absent).await;
    assert_eq!(v["reason_code"], "proposer_missing", "{v}");
    assert_eq!(v["fallback"], "owner_export");
    assert_eq!(posts.load(Ordering::SeqCst), 0);
    task.abort();
}

/// The link is there on HyperEVM too, and never for a network Orbit doesn't know.
#[test]
fn every_known_network_with_a_safe_app_has_the_queue_link() {
    let safe = reviewed_target().safe;
    for chain in ["mainnet", "base", "hyperevm"] {
        let id = crate::chain::chain_id_for(chain).unwrap();
        let link = queue_link(id, safe);
        assert!(link.is_some(), "{chain}");
        assert_eq!(
            link,
            crate::kit_chain::safe_queue_url(chain, safe),
            "{chain}"
        );
    }
    assert!(queue_link(42161, safe).is_none());
    // Spelled out: another prefix opens a page without this Safe.
    let link = queue_link(999, safe).unwrap();
    let start = "https://app.safe.global/transactions/queue?safe=hyper-evm:0x";
    assert!(link.starts_with(start), "{link}");
}
