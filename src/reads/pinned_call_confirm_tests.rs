//! Inside a confirming scope (a live HyperCore policy gather) every pinned precompile read must be
//! answered identically by a reference.
use super::*;
use crate::onboard::rpc_stub_tests_support as rpc;

const READ: Address = TOKEN_INFO;

async fn endpoint(answer: u8) -> RootProvider {
    let s = rpc::state(100, 0x11);
    s.lock()
        .unwrap()
        .calls
        .insert((READ, vec![0u8; 32]), vec![answer; 32]);
    crate::chain::provider_from_endpoints(&[rpc::serve(s).await], "stub").unwrap()
}

async fn read(ep: &RootProvider) -> Result<Bytes, PinnedReadError> {
    let pinned = PinnedEndpoints {
        primary: ep,
        urls: &[],
        cooldown_dir: None,
    };
    pinned_call(&pinned, READ, Bytes::from(vec![0u8; 32]), 100).await
}

#[tokio::test]
async fn outside_a_confirming_scope_reads_are_unchanged() {
    let configured = endpoint(7).await;
    assert_eq!(read(&configured).await.unwrap(), Bytes::from(vec![7u8; 32]));
}

#[tokio::test]
async fn a_lying_connection_is_refused_and_an_honest_one_passes() {
    let configured = endpoint(7).await;
    let honest = endpoint(7).await;
    let liar_reference = endpoint(9).await;
    let ok = confirming(async {
        confirm_with(honest.clone());
        read(&configured).await
    })
    .await;
    assert_eq!(ok.unwrap(), Bytes::from(vec![7u8; 32]));
    let (refused, noted) = confirming_noted(async {
        confirm_with(liar_reference.clone());
        read(&configured).await
    })
    .await;
    let refused = refused.unwrap_err();
    assert!(refused.to_string().contains("differs"), "{refused}");
    // The difference is handed back to be recorded.
    assert!(
        noted.contradiction.as_ref().is_some_and(|(w, fact)| {
            w.contains("differs") && w.contains("block 100") && *fact == core_fact(READ, &[0u8; 32])
        }),
        "{noted:?}"
    );
    assert!(noted.agreed.is_empty(), "nothing agreed");
    // An agreeing read is reported by its key, the fact a later pause lift checks.
    let (_, noted) = confirming_noted(async {
        confirm_with(honest.clone());
        read(&configured).await
    })
    .await;
    assert_eq!(noted.agreed, vec![core_fact(READ, &[0u8; 32])]);
}

#[tokio::test]
async fn no_reference_established_refuses() {
    let configured = endpoint(7).await;
    let refused = confirming(read(&configured)).await.unwrap_err();
    assert!(refused.to_string().contains("reference"), "{refused}");
}

/// A reference that does not answer (or answers `0x`, not serving the read) proves nothing: the
/// read goes ahead, unconfirmed. So does a block no reference could confirm. Only a different
/// answer refuses.
#[tokio::test]
async fn a_silent_reference_or_none_leaves_the_read_unconfirmed() {
    let configured = endpoint(7).await;
    let silent =
        crate::chain::provider_from_endpoints(&["http://127.0.0.1:1".into()], "stub").unwrap();
    let (got, unconfirmed) = confirming_noted(async {
        confirm_with(silent.clone());
        read(&configured).await
    })
    .await;
    assert_eq!(got.unwrap(), Bytes::from(vec![7u8; 32]));
    assert!(
        unconfirmed.unconfirmed,
        "a read no reference confirmed is marked"
    );
    let honest = endpoint(7).await;
    let (got, unconfirmed) = confirming_noted(async {
        confirm_with(honest.clone());
        read(&configured).await
    })
    .await;
    assert_eq!(got.unwrap(), Bytes::from(vec![7u8; 32]));
    assert!(!unconfirmed.unconfirmed, "a confirmed read is not marked");
    let (_, unconfirmed) = confirming_noted(async { confirm_unavailable() }).await;
    assert!(
        unconfirmed.unconfirmed,
        "no reference for the block is marked"
    );
    let empty = {
        let s = rpc::state(100, 0x11);
        s.lock()
            .unwrap()
            .calls
            .insert((READ, vec![0u8; 32]), vec![]);
        crate::chain::provider_from_endpoints(&[rpc::serve(s).await], "stub").unwrap()
    };
    let got = confirming(async {
        confirm_with(empty.clone());
        read(&configured).await
    })
    .await;
    assert_eq!(got.unwrap(), Bytes::from(vec![7u8; 32]));
    let got = confirming(async {
        confirm_unavailable();
        assert!(matches!(confirming_reference(), Ok(None)));
        read(&configured).await
    })
    .await;
    assert_eq!(got.unwrap(), Bytes::from(vec![7u8; 32]));
}

/// HyperCore's mark, oracle and spot price move between two honest answers for the same block, so a
/// different price is no proof that a connection lies: it never pauses the network.
#[tokio::test]
async fn a_price_that_moved_between_two_reads_is_no_contradiction() {
    use alloy::sol_types::SolValue;
    for last in [0x06u8, 0x07, 0x08] {
        let mut raw = [0u8; 20];
        raw[18..].copy_from_slice(&[0x08, last]);
        let to = Address::from(raw);
        let input = 107u32.abi_encode();
        let serve = async |price: u64| {
            let s = rpc::state(100, 0x11);
            s.lock()
                .unwrap()
                .calls
                .insert((to, input.clone()), price.abi_encode());
            crate::chain::provider_from_endpoints(&[rpc::serve(s).await], "stub").unwrap()
        };
        let (configured, reference) = (serve(65_101_000).await, serve(65_135_000).await);
        let (prices, noted) = confirming_noted(async {
            confirm_with(reference.clone());
            let pinned = PinnedEndpoints {
                primary: &configured,
                urls: &[],
                cooldown_dir: None,
            };
            pinned_price(&pinned, to, Bytes::from(input.clone()), 100).await
        })
        .await;
        assert_eq!(noted.contradiction, None, "{to:#x} would pause the network");
        assert_eq!(prices.unwrap(), (65_101_000, 65_135_000), "both answers");
        assert!(noted.agreed.is_empty(), "nor did they agree");
        assert!(!noted.unconfirmed, "the reference answered");
        // A price of zero, or no price, on either side is no price at all.
        for bad in [0u64.abi_encode(), vec![1, 2, 3]] {
            let broken = {
                let s = rpc::state(100, 0x11);
                s.lock().unwrap().calls.insert((to, input.clone()), bad);
                crate::chain::provider_from_endpoints(&[rpc::serve(s).await], "stub").unwrap()
            };
            for (ours, theirs) in [(&configured, &broken), (&broken, &configured)] {
                let (price, noted) = confirming_noted(async {
                    confirm_with(theirs.clone());
                    let pinned = PinnedEndpoints {
                        primary: ours,
                        urls: &[],
                        cooldown_dir: None,
                    };
                    pinned_price(&pinned, to, Bytes::from(input.clone()), 100).await
                })
                .await;
                assert!(price.is_err(), "{price:?}");
                assert_eq!(noted.contradiction, None);
            }
        }
    }
}
