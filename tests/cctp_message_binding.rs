//! Pure binding checks on the producer's exact unsigned six-path fixture.
//! No signatures, RPC, transactions, or claim/settlement success are implied.
use alloy::primitives::{Address, U256};
use orbit_mcp::bridges::{
    PendingBridge,
    metadata::{BridgeConfiguration, Finality, Route, verify_pending_message},
};
use serde_json::{Value, json};

const AMOUNT: u64 = 5_000_000;
const MINIMUM: u64 = 4_950_000;
fn sender() -> Address {
    Address::from([0x33; 20])
}
fn recipient() -> Address {
    Address::from([0x44; 20])
}
fn config() -> BridgeConfiguration {
    let v: Value =
        serde_json::from_str(include_str!("fixtures/cctp-six-paths.unsigned.json")).unwrap();
    assert_eq!(v["schema_version"], "5");
    serde_json::from_value(v["bridge_configuration"].clone()).unwrap()
}
fn routes() -> Vec<Route> {
    let c = config();
    let routes: Vec<_> = c
        .paths
        .iter()
        .filter(|p| p.enabled)
        .map(|p| {
            let mut r = c.route(p.from_chain, p.to_chain).unwrap();
            r.message_sender = Some(sender());
            r
        })
        .collect();
    assert_eq!(routes.len(), 6);
    routes
}
fn word(message: &mut [u8], offset: usize, n: u64) {
    message[offset..offset + 32].copy_from_slice(&U256::from(n).to_be_bytes::<32>());
}
fn addr(message: &mut [u8], offset: usize, a: Address) {
    message[offset..offset + 32].copy_from_slice(a.into_word().as_slice());
}
fn u32_at(message: &mut [u8], offset: usize, n: u32) {
    message[offset..offset + 4].copy_from_slice(&n.to_be_bytes());
}
fn message(r: &Route) -> Vec<u8> {
    // Circle V2 packed header (148 bytes) + burn body (228 bytes).
    let mut m = vec![0; 376];
    u32_at(&mut m, 0, 1);
    u32_at(&mut m, 4, r.source.domain);
    u32_at(&mut m, 8, r.destination.domain);
    word(&mut m, 12, 42); // synthetic nonce, not an observed attestation
    addr(&mut m, 44, r.source.token_messenger);
    addr(&mut m, 76, r.destination.token_messenger);
    let finality = match r.finality {
        Finality::Standard => 2000,
        Finality::Fast => 1000,
    };
    u32_at(&mut m, 140, finality);
    u32_at(&mut m, 144, finality);
    u32_at(&mut m, 148, 1);
    addr(&mut m, 152, r.source.usdc);
    addr(&mut m, 184, recipient());
    word(&mut m, 216, AMOUNT);
    addr(&mut m, 248, sender());
    word(&mut m, 280, AMOUNT - MINIMUM);
    word(&mut m, 312, 1); // executed fee within the recorded budget
    word(&mut m, 344, 1_000_000); // synthetic expiration block
    m
}
fn chain(id: u64) -> &'static str {
    match id {
        1 => "mainnet",
        8453 => "base",
        999 => "hyperevm",
        _ => panic!("unexpected fixture chain"),
    }
}
fn pending(r: &Route) -> PendingBridge {
    serde_json::from_value(json!({
        "cctp_route":r, "bridge":orbit_mcp::bridges::BridgeKind::CctpV2.label(), "bridge_id":3,
        "source_chain":chain(r.from_chain), "dest_chain":chain(r.to_chain),
        "dest_chain_id":r.to_chain, "input_token":r.source.usdc,
        "output_token":r.destination.usdc, "input_amount":AMOUNT.to_string(),
        "min_output_amount":MINIMUM.to_string(), "output_amount":MINIMUM.to_string(),
        "recipient":recipient(), "sent_unix":1, "state":"sent"
    }))
    .unwrap()
}
fn accepts(r: &Route, m: &[u8]) -> bool {
    r.verify_message(m, recipient(), U256::from(AMOUNT), U256::from(MINIMUM))
        .is_ok()
}

#[test]
fn six_directed_paths_bind_valid_messages_and_pending_operations() {
    let directions: std::collections::BTreeSet<_> = routes()
        .iter()
        .map(|r| (r.from_chain, r.to_chain))
        .collect();
    assert_eq!(
        directions,
        [
            (1, 8453),
            (1, 999),
            (8453, 1),
            (8453, 999),
            (999, 1),
            (999, 8453)
        ]
        .into_iter()
        .collect()
    );
    for r in routes() {
        let mut m = message(&r);
        assert!(accepts(&r, &m));
        assert!(verify_pending_message(&pending(&r), &m).is_ok());
        word(&mut m, 312, AMOUNT - MINIMUM); // inclusive fee boundary
        assert!(accepts(&r, &m));
    }
}

#[test]
fn each_bound_message_field_and_every_truncation_refuses() {
    for r in routes() {
        let valid = message(&r);
        // Mutate one field at a time, retaining a valid positive control.
        for (name, byte) in [
            ("header version", 3),
            ("source domain", 7),
            ("destination domain", 11),
            ("header sender", 75),
            ("header recipient", 107),
            ("destination caller", 139),
            ("minimum finality", 143),
            ("burn version", 151),
            ("burn token", 183),
            ("mint recipient", 215),
            ("burn amount", 247),
            ("module sender", 279),
            ("maximum fee", 311),
        ] {
            let mut bad = valid.clone();
            bad[byte] ^= 1;
            assert!(
                !accepts(&r, &bad),
                "accepted {name} on {} -> {}",
                r.from_chain,
                r.to_chain
            );
            assert!(
                verify_pending_message(&pending(&r), &bad).is_err(),
                "pending accepted {name}"
            );
        }
        let mut bad = valid.clone();
        u32_at(&mut bad, 144, 1999);
        assert!(!accepts(&r, &bad), "underfinalized message accepted");
        let mut bad = valid.clone();
        word(&mut bad, 312, AMOUNT - MINIMUM + 1);
        assert!(!accepts(&r, &bad), "executed fee exceeds budget");
        for n in 0..valid.len() {
            assert!(!accepts(&r, &valid[..n]), "accepted truncation {n}");
        }
        assert!(
            r.verify_message(
                &valid,
                recipient(),
                U256::from(AMOUNT),
                U256::from(MINIMUM + 1)
            )
            .is_err()
        );
        assert!(
            r.verify_message(
                &valid,
                recipient(),
                U256::from(AMOUNT),
                U256::from(AMOUNT + 1)
            )
            .is_err()
        );
    }
}

#[test]
fn fast_finality_uses_its_own_threshold_only_on_capable_sources() {
    for mut r in routes().into_iter().filter(|r| r.source.capabilities.fast) {
        r.finality = Finality::Fast;
        let mut m = message(&r);
        assert!(accepts(&r, &m));
        u32_at(&mut m, 144, 999);
        assert!(!accepts(&r, &m));
        u32_at(&mut m, 144, 1000);
        u32_at(&mut m, 140, 2000);
        assert!(!accepts(&r, &m));
    }
}

#[test]
fn pending_chain_token_recipient_amount_and_floor_cannot_drift() {
    for r in routes() {
        let p = serde_json::to_value(pending(&r)).unwrap();
        for (field, wrong) in [
            ("source_chain", json!(chain(r.to_chain))),
            ("dest_chain", json!(chain(r.from_chain))),
            ("dest_chain_id", json!(r.from_chain)),
            ("input_token", json!(recipient())),
            ("output_token", json!(recipient())),
            ("recipient", json!(sender())),
            ("input_amount", json!((AMOUNT + 1).to_string())),
            ("min_output_amount", json!((MINIMUM + 1).to_string())),
        ] {
            let mut bad = p.clone();
            bad[field] = wrong;
            let bad: PendingBridge = serde_json::from_value(bad).unwrap();
            assert!(
                verify_pending_message(&bad, &message(&r)).is_err(),
                "accepted altered {field}"
            );
        }
    }
}

#[test]
fn pending_snapshot_survives_package_route_retarget_and_disable() {
    for r in routes() {
        let saved = serde_json::to_vec(&pending(&r)).unwrap();
        let mut updated = config();
        updated
            .deployments
            .get_mut(&r.to_chain.to_string())
            .unwrap()
            .token_messenger = Address::from([0x55; 20]);
        let new_route = updated.route(r.from_chain, r.to_chain).unwrap();
        assert_ne!(new_route.destination, r.destination);
        updated
            .paths
            .iter_mut()
            .find(|p| p.from_chain == r.from_chain && p.to_chain == r.to_chain)
            .unwrap()
            .enabled = false;
        assert!(updated.route(r.from_chain, r.to_chain).is_none());
        let restored: PendingBridge = serde_json::from_slice(&saved).unwrap();
        assert_eq!(restored.cctp_route.as_ref(), Some(&r));
        assert!(verify_pending_message(&restored, &message(&r)).is_ok());
        // A message for new deployment facts must not claim the old operation.
        let mut new_route = new_route;
        new_route.message_sender = Some(sender());
        assert!(verify_pending_message(&restored, &message(&new_route)).is_err());
    }
}

#[test]
fn legacy_missing_sender_or_route_deserializes_but_cannot_claim() {
    for r in routes() {
        let mut old = serde_json::to_value(pending(&r)).unwrap();
        old["cctp_route"]
            .as_object_mut()
            .unwrap()
            .remove("message_sender");
        let p: PendingBridge = serde_json::from_value(old.clone()).unwrap();
        assert!(p.cctp_route.as_ref().unwrap().message_sender.is_none());
        assert!(verify_pending_message(&p, &message(&r)).is_err());
        old.as_object_mut().unwrap().remove("cctp_route");
        let p: PendingBridge = serde_json::from_value(old).unwrap();
        assert!(verify_pending_message(&p, &message(&r)).is_err());
    }
}

#[test]
fn escalation_only_offers_calldata_for_bound_complete_messages() {
    use orbit_mcp::bridges::{
        cctp,
        cctp_claim::{ESCALATE_AFTER_S, Escalation, escalation},
        iris::Attestation,
    };
    let complete = |m: Vec<u8>| Attestation::Complete {
        message: m.into(),
        attestation: vec![0x77; 65].into(),
        forward_state: None,
        nonce: None,
    };
    // Synthetic nonempty attestation exercises rendering, NOT Circle signature validation.
    for r in routes() {
        let mut p = pending(&r);
        let now = p.sent_unix + ESCALATE_AFTER_S + 1;
        let m = message(&r);
        let expected = format!(
            "0x{}",
            alloy::primitives::hex::encode(cctp::claim_calldata(
                &m.clone().into(),
                &vec![0x77; 65].into()
            ))
        );
        match escalation(&p, &complete(m.clone()), now) {
            Some(Escalation::Claimable {
                transmitter,
                calldata,
                ..
            }) => {
                assert_eq!(transmitter, r.destination.message_transmitter.to_string());
                assert_eq!(calldata, expected);
            }
            other => panic!("valid bound message not claimable: {other:?}"),
        }
        let mut corrupt = m.clone();
        corrupt[215] ^= 1;
        for bad in [corrupt, vec![], m[..375].to_vec()] {
            assert!(matches!(
                escalation(&p, &complete(bad), now),
                Some(Escalation::Unattested { .. })
            ));
        }
        p.cctp_route.as_mut().unwrap().message_sender = None;
        assert!(matches!(
            escalation(&p, &complete(m.clone()), now),
            Some(Escalation::Unattested { .. })
        ));
        p.cctp_route = None;
        assert!(matches!(
            escalation(&p, &complete(m), now),
            Some(Escalation::Unattested { .. })
        ));
    }
}

#[test]
fn iris_selects_the_matching_burn_in_a_multi_message_transaction() {
    use orbit_mcp::bridges::iris::{Attestation, interpret_for_pending};
    let routes = routes();
    let first = &routes[0];
    let second = routes
        .iter()
        .find(|r| r.from_chain == first.from_chain && r.to_chain != first.to_chain)
        .unwrap();
    let entry = |m: Vec<u8>| json!({"status":"complete", "message":alloy::hex::encode_prefixed(m), "attestation":"0x77"});
    for order in [
        vec![entry(message(first)), entry(message(second))],
        vec![entry(message(second)), entry(message(first))],
    ] {
        let body = json!({"messages":order}).to_string();
        for route in [first, second] {
            match interpret_for_pending(200, &body, &pending(route)) {
                Attestation::Complete {
                    message: actual, ..
                } => assert_eq!(actual.as_ref(), message(route)),
                other => panic!("matching message was not selected: {other:?}"),
            }
        }
    }
    // Two indistinguishable burns with different nonces cannot be assigned by order.
    let mut twin = message(first);
    word(&mut twin, 12, 43);
    let body = json!({"messages":[entry(message(first)),entry(twin)]}).to_string();
    assert_eq!(
        interpret_for_pending(200, &body, &pending(first)),
        Attestation::Pending
    );
    let body = json!({"messages":[entry(message(first)),entry(message(first))]}).to_string();
    assert!(matches!(
        interpret_for_pending(200, &body, &pending(first)),
        Attestation::Complete { .. }
    ));
}
