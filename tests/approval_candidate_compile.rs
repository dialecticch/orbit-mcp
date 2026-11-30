//! Compile the unsigned producer overlay with the consumer's pinned compiler.
//! This proves compiler shape only; WALLED execution is a separate acceptance.
use orbit_mcp::{
    compose::transpile,
    instructions::{
        ActionKind,
        operational::{AccountingRole, accounting_role},
    },
};

#[tokio::test]
#[ignore = "requires explicit isolated producer overlay and output paths"]
async fn approval_candidate_has_executable_zero_accounting() {
    let source = std::env::var("ORBIT_APPROVAL_SOURCE").expect("isolated overlay required");
    let output = std::path::PathBuf::from(
        std::env::var("ORBIT_APPROVAL_OUTPUT").expect("private output required"),
    );
    for path in [&source, output.to_str().unwrap()] {
        assert!(path.starts_with("/private/tmp/") || path.starts_with("/tmp/"));
    }
    let mut results = Vec::new();
    for (chain, token) in [
        ("mainnet", "0xA0b86991c6218b36c1d19D4a2e9Eb0cE3606eB48"),
        ("base", "0x833589fCD6eDb6E08f4c7C32D4f71b54bdA02913"),
        ("hyperevm", "0xb88339CB7199b77E23DB6E890353E22632Ba630f"),
    ] {
        let yaml = format!(
            r#"config:
  safe_address:
    type: address
    value: "0x1111111111111111111111111111111111111111"
positions:
  - id: "901"
    group_id: "0"
    description: "Subscription approval"
    instructions: !include "../../../instructions-x/approve.yaml"
    vars:
      label: "subscription"
      token_address: "{token}"
      spender: "0x4f9503ca72a22785832fef0ecc91e8c77770a388"
      amount: "5000000"
"#
        );
        let (lib, path) = transpile::transpile(&source, &yaml, &output.join(chain))
            .await
            .unwrap();
        let actions: Vec<_> = lib.iter().collect();
        assert_eq!(actions.len(), 3);
        let account = actions
            .iter()
            .find(|a| a.kind == ActionKind::Accounting)
            .unwrap();
        assert_eq!(account.instruction.commands.len(), 1);
        assert!(account.params.is_empty());
        assert_eq!(
            accounting_role(account, actions.iter().copied()),
            AccountingRole::AllowancePermission
        );
        for a in &actions {
            assert!(a.params.is_empty(), "all permissions remain pinned");
        }
        results.push(serde_json::json!({"chain":chain,"token":token,"rootfile":path,"root":lib.root(),"actions":actions.iter().map(|a|serde_json::json!({"name":a.qualified_name,"leaf":a.leaf_hash,"commands":a.instruction.commands.len()})).collect::<Vec<_>>() }));
    }
    std::fs::write(
        output.join("compiled.json"),
        serde_json::to_vec_pretty(&results).unwrap(),
    )
    .unwrap();
}
