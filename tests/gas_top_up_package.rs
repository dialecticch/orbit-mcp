#![cfg(feature = "write")]
//! Real consumer/transpiler packets for explicitly supplied unsigned Anvil fixtures.
//! No signature verification or production install is claimed by this test.
use alloy::{
    primitives::{Address, U256},
    sol_types::{SolCall, SolValue},
};
use orbit_mcp::{
    chain::module::IMakinaXModule,
    compose::{self, CaliberDoc, CaliberPosition, SubscriberIdentity},
    instructions::{
        ActionKind,
        builder::{self, ParamValue},
    },
    packages::ChainSection,
};
use serde_json::{Value, json};
use std::{collections::BTreeMap, path::Path};

// Unsigned fixture envelope. Production PackageManifest continues to require
// verification fields; this test exercises composition, not authentication.
#[derive(serde::Deserialize)]
struct PackageManifest {
    package_id: String,
    chains: BTreeMap<String, ChainSection>,
}

fn positions(manifest: &PackageManifest, chain: u64) -> Vec<CaliberPosition> {
    manifest.chains[&chain.to_string()]
        .positions
        .iter()
        .map(|p| CaliberPosition {
            position_id: p.position_id.clone(),
            group_id: p.group_id.clone().unwrap_or_else(|| "0".into()),
            description: p.position_id.clone(),
            instruction_key: p.instruction_key.clone(),
            vars: p
                .vars
                .iter()
                .map(|(k, v)| (k.clone(), v.as_str().expect("string fixture var").into()))
                .collect(),
            position_tokens: p.position_tokens.clone(),
            tags: p.tags.clone(),
            source: manifest.package_id.clone(),
            also_from: Vec::new(),
        })
        .collect()
}
async fn compile(
    doc: &CaliberDoc,
    assets: &str,
    identity: &SubscriberIdentity,
) -> orbit_mcp::instructions::InstructionLibrary {
    let yaml = compose::render_caliber_yaml(doc, assets, identity).unwrap();
    let work = tempfile::tempdir().unwrap();
    compose::transpile::transpile(assets, &yaml, work.path())
        .await
        .expect("actual pinned transpiler")
        .0
}
fn calldata(instruction: IMakinaXModule::Instruction) -> String {
    alloy::hex::encode_prefixed(
        IMakinaXModule::harvestCall {
            instruction,
            swapOrders: vec![],
        }
        .abi_encode(),
    )
}

#[tokio::test]
#[ignore = "requires explicit unsigned manifest, staged source and disposable Anvil fixture"]
async fn gas_package_pins_both_recipients_and_amounts() {
    let env =
        |key| std::env::var(key).unwrap_or_else(|_| panic!("{key} required; never skip silently"));
    let fixture: Value =
        serde_json::from_str(&std::fs::read_to_string(env("GAS_FIXTURE")).unwrap()).unwrap();
    assert_eq!(fixture["test_only"], true);
    let manifest: PackageManifest =
        serde_json::from_str(&std::fs::read_to_string(env("GAS_MANIFEST")).unwrap()).unwrap();
    let assets = env("GAS_SOURCE");
    let chain = fixture["chain_id"].as_u64().unwrap();
    let identity = SubscriberIdentity {
        operator_address: Some(fixture["operator"].as_str().unwrap().into()),
        guardian_address: Some(fixture["guardian"].as_str().unwrap().into()),
        hyperliquid_signer_address: None,
    };
    let mut doc = CaliberDoc {
        chain_id: chain,
        caliber_address: fixture["safe"].as_str().unwrap().into(),
        positions: positions(&manifest, chain),
        package_config: manifest.chains[&chain.to_string()].config.clone(),
    };
    assert_eq!(doc.positions.len(), 2);
    for p in &doc.positions {
        assert_eq!(p.instruction_key, "gas-top-up");
        assert_eq!(
            p.vars["unwrap_forwarder"].to_lowercase(),
            fixture["forwarder"].as_str().unwrap().to_lowercase()
        );
        assert_eq!(
            p.vars["wrapped_native_address"].to_lowercase(),
            fixture["wrapper"].as_str().unwrap().to_lowercase()
        );
    }
    // Audit identities must also be valid addresses accepted by the transpiler.
    assert_eq!(
        compile(&doc, &assets, &SubscriberIdentity::for_package_audit())
            .await
            .iter()
            .count(),
        2
    );
    let mut packets = vec![];
    for name in ["gas_alone", "gas_with_payment"] {
        if name == "gas_with_payment" {
            let payment: PackageManifest = serde_json::from_str(
                &std::fs::read_to_string(env("GAS_PAYMENT_MANIFEST")).unwrap(),
            )
            .unwrap();
            doc.positions.extend(positions(&payment, chain));
            for (key, value) in &payment.chains[&chain.to_string()].config {
                if let Some(old) = doc.package_config.insert(key.clone(), value.clone()) {
                    assert_eq!(old, *value, "config conflict");
                }
            }
        }
        let lib = compile(&doc, &assets, &identity).await;
        let gas: Vec<_> = lib
            .iter()
            .filter(|a| a.action == "unwrap_and_transfer_native_fixed")
            .collect();
        assert_eq!(gas.len(), 2);
        assert!(!lib.iter().any(|a| a.action == "unwrap_and_transfer_native"));
        if name == "gas_alone" {
            assert_eq!(lib.iter().count(), 2);
        } else {
            assert!(lib.iter().count() > 2);
        }
        let mut changed = identity.clone();
        changed.operator_address = Some(fixture["outsider"].as_str().unwrap().into());
        assert_ne!(
            lib.root(),
            compile(&doc, &assets, &changed).await.root(),
            "operator rotation changes root"
        );
        changed = identity.clone();
        changed.guardian_address = Some(fixture["outsider"].as_str().unwrap().into());
        assert_ne!(
            lib.root(),
            compile(&doc, &assets, &changed).await.root(),
            "guardian rotation changes root"
        );
        let mut amount_doc = doc.clone();
        let amount: U256 = amount_doc.positions[0].vars["amount"].parse().unwrap();
        amount_doc.positions[0]
            .vars
            .insert("amount".into(), (amount + U256::from(1)).to_string());
        assert_ne!(
            lib.root(),
            compile(&amount_doc, &assets, &identity).await.root(),
            "amount change requires new root"
        );
        let mut actions = vec![];
        for a in gas {
            assert_eq!(a.kind, ActionKind::Harvest);
            assert!(a.params.is_empty());
            let p = doc
                .positions
                .iter()
                .find(|p| p.position_id == a.instruction.position_id.to_string())
                .unwrap();
            let role = if p.vars["to"] == "${config.operator_address}" {
                "operator"
            } else {
                assert_eq!(p.vars["to"], "${config.guardian_address}");
                "guardian"
            };
            let recipient: Address = fixture[role].as_str().unwrap().parse().unwrap();
            let amount: U256 = p.vars["amount"].parse().unwrap();
            let inst = builder::build_instruction(a, &BTreeMap::new()).unwrap();
            for key in ["to", "amount"] {
                assert!(
                    builder::build_instruction(
                        a,
                        &[(key.into(), ParamValue::Str("1".into()))].into()
                    )
                    .is_err(),
                    "execution cannot override fixed {key}"
                );
            }
            let mut tampered = BTreeMap::new();
            for (key, before, after) in [
                (
                    "recipient",
                    recipient.abi_encode(),
                    fixture["outsider"]
                        .as_str()
                        .unwrap()
                        .parse::<Address>()
                        .unwrap()
                        .abi_encode(),
                ),
                (
                    "amount",
                    amount.abi_encode(),
                    (amount + U256::from(1)).abi_encode(),
                ),
            ] {
                let mut bad = inst.clone();
                let slot = bad
                    .state
                    .iter_mut()
                    .find(|s| s.as_ref() == before.as_slice())
                    .expect("fixed value appears in state");
                *slot = after.into();
                tampered.insert(key, calldata(bad));
            }
            actions.push(json!({"name":a.qualified_name,"recipient":recipient,"amount":amount.to_string(),"calldata":calldata(inst),"tampered":tampered}));
        }
        packets.push(json!({"name":name,"chain_id":chain,"safe":doc.caliber_address,"root":lib.root(),"actions":actions}));
    }
    assert_ne!(packets[0]["root"], packets[1]["root"]);
    let output = env("GAS_PACKETS");
    assert!(!Path::new(&output).exists(), "fresh packet output required");
    std::fs::write(output, serde_json::to_string_pretty(&packets).unwrap()).unwrap();
}
