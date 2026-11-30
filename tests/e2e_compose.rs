//! Local-composition E2E: needs a staged makina-integrations
//! checkout — set ORBIT_E2E_INTEGRATIONS_DIR (instructions/, blueprints/,
//! token-lists/prod-token-list.json at the pinned ref).
//!
//! Run: ORBIT_E2E_INTEGRATIONS_DIR=… cargo test --test e2e_compose -- --ignored --nocapture

use orbit_mcp::compose;

#[tokio::test]
#[ignore = "needs staged makina-integrations assets (ORBIT_E2E_INTEGRATIONS_DIR)"]
async fn reconstruction_transpiles_deterministically() {
    let Some(assets) = std::env::var("ORBIT_E2E_INTEGRATIONS_DIR").ok() else {
        eprintln!(
            "SKIP-LOUDLY: ORBIT_E2E_INTEGRATIONS_DIR not set — cannot exercise the transpiler"
        );
        return;
    };
    // Determinism: a caliber built from package-style positions is composed
    // twice (render, transpile) and yields the same bytes and root.
    let safe = "0x5aFE00000000000000000000000000000000A001";
    let doc = compose::CaliberDoc {
        package_config: Default::default(),
        chain_id: 1,
        caliber_address: safe.into(),
        positions: vec![compose::CaliberPosition {
            position_id: "190354774460700706313461980309120708444".into(),
            group_id: "0".into(),
            description: "USDC MetaMorpho".into(),
            instruction_key: "morpho-vault-v1".into(),
            vars: [
                ("label", "USDC MetaMorpho"),
                ("asset_address", "${token_list.mainnet.USDC}"),
                (
                    "vault_address",
                    "0x8eB67A509616cd6A7c1B3c8C21D48FF57df3d458",
                ),
            ]
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect(),
            position_tokens: vec!["0x8eB67A509616cd6A7c1B3c8C21D48FF57df3d458".into()],
            tags: vec![],
            source: String::new(),
            also_from: Vec::new(),
        }],
    };
    let yaml = compose::render_caliber_yaml(&doc, &assets, &compose::SubscriberIdentity::default())
        .unwrap();
    println!("rendered caliber:\n{yaml}");

    // Reproducibility: same inputs + same ref → the SAME root, twice.
    let w1 = tempfile::tempdir().unwrap();
    let (lib1, _) = compose::transpile::transpile(&assets, &yaml, w1.path())
        .await
        .expect("transpile 1");
    let w2 = tempfile::tempdir().unwrap();
    let (lib2, _) = compose::transpile::transpile(&assets, &yaml, w2.path())
        .await
        .expect("transpile 2");
    assert_eq!(
        lib1.root(),
        lib2.root(),
        "determinism: two composes of the same inputs must agree"
    );
    println!("root (twice): {:?}", lib1.root());
}
