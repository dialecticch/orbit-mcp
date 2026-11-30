//! A selection whose saved settings send money to someone other than this Safe's own operator
//! and guardian needs the owner's limits before its root is composed, on a Safe that already
//! finished setup too. The default Gas Top Up (operator and guardian) never does.

use super::*;
use crate::erc20_allowlist::Erc20AllowlistEntry;
use crate::gas_top_up::{GasRecipient, GasTopUpValues};
use crate::onboard::corridor::{BASIC_OPS, GAS_TOP_UP, STARTER_KIT, TOKEN_TRANSFERS};
use crate::onboarding::{Stage, StageState};
use crate::packages::{registry::InstalledPackage, test_support::*};
use crate::tools::write_tools::ProposeGlobalMandateArgs;
use alloy::primitives::Address;

const OPERATOR: Address = Address::repeat_byte(0xa1);
const GUARDIAN: Address = Address::repeat_byte(0xa2);
const STRANGER: Address = Address::repeat_byte(0xee);
const TOKEN: Address = Address::repeat_byte(0x70);

fn install(svc: &Service, id: &str) {
    // No positions of its own: nothing in the manifest asks for limits.
    let mut raw = content_only_manifest(id);
    sign_manifest(&mut raw, VECTORS_KEY);
    svc.inner
        .packages
        .install(
            "demo",
            InstalledPackage {
                package_id: id.to_string(),
                version: "1.0.0".into(),
                installed_at_unix: 0,
                api_key: None,
                manifest: crate::packages::verify_manifest(&raw).unwrap(),
                content_hash: crate::packages::raw_manifest_content_hash(&raw),
                signed_manifest: None,
            },
        )
        .unwrap();
}

/// A Safe that finished its first setup with the two free packages, Gas Top Up and Token Transfers
/// installed, and no limits ever signed.
async fn finished_free_safe(dir: &std::path::Path) -> Service {
    let svc = crate::tools::tests::offline_service_with(dir, |s| {
        let demo = s.machines.get_mut("demo").unwrap();
        demo.operator_address = Some(OPERATOR);
        demo.guardian_address = Some(GUARDIAN);
    })
    .await;
    for id in [STARTER_KIT, BASIC_OPS, GAS_TOP_UP, TOKEN_TRANSFERS] {
        install(&svc, id);
    }
    let cfg = svc.settings().machines["demo"].clone();
    assert!(
        svc.first_setup_complete("demo", &cfg),
        "the fixture is a Safe past its first setup"
    );
    svc
}

fn ids() -> Vec<String> {
    [STARTER_KIT, BASIC_OPS, GAS_TOP_UP, TOKEN_TRANSFERS]
        .iter()
        .map(|s| s.to_string())
        .collect()
}

fn save_gas(svc: &Service, rows: Option<Vec<(Address, &str)>>) {
    let settings = svc.settings();
    let cfg = &settings.machines["demo"];
    let mut values = crate::gas_top_up::defaults(&cfg.chain).unwrap();
    values.recipients = rows.map(|rows| {
        rows.into_iter()
            .map(|(to, amount)| GasRecipient {
                recipient: to.to_checksum(None),
                amount: amount.into(),
            })
            .collect()
    });
    let values: GasTopUpValues = values;
    crate::gas_top_up::save_scoped(&settings.state_dir(), &cfg.chain, values, Some(cfg.safe))
        .unwrap();
}

fn save_transfers(svc: &Service, recipients: &[Address]) {
    let settings = svc.settings();
    let cfg = &settings.machines["demo"];
    let entries = recipients
        .iter()
        .map(|to| Erc20AllowlistEntry {
            token_address: TOKEN.to_checksum(None),
            recipient: to.to_checksum(None),
        })
        .collect();
    crate::erc20_allowlist::save_scoped(&settings.state_dir(), &cfg.chain, entries, Some(cfg.safe))
        .unwrap();
}

async fn compose_gate(svc: &Service) -> Result<(), String> {
    crate::onboarding::require(
        &svc.onboarding_status_for("demo").await,
        Stage::MandateDrafted,
        "compose_root",
    )
}

#[tokio::test]
async fn the_default_gas_top_up_never_owes_limits() {
    let dir = tempfile::tempdir().unwrap();
    let svc = finished_free_safe(dir.path()).await;
    let cfg = svc.settings().machines["demo"].clone();

    // No draft saved at all, the legacy operator and guardian pair, and the same two
    // wallets written out as rows: none of them pays anyone else.
    assert!(!svc.mandate_required_for_ids("demo", ids()));
    save_gas(&svc, None);
    assert!(!svc.mandate_required_for_ids("demo", ids()));
    save_gas(&svc, Some(vec![(OPERATOR, "0.005"), (GUARDIAN, "0.0025")]));
    assert!(!svc.mandate_required_for_ids("demo", ids()));
    assert!(!svc.setup_limits_owed("demo", &cfg));
    compose_gate(&svc)
        .await
        .expect("composing the default Gas Top Up asks for no limits");
    let status = svc.onboarding_status_for("demo").await;
    for stage in [Stage::MandateDrafted, Stage::MandateSigned] {
        let row = status.stages.iter().find(|r| r.stage == stage).unwrap();
        assert_eq!(row.state, StageState::Done, "{row:?}");
    }
}

#[tokio::test]
async fn a_custom_gas_recipient_owes_limits_before_its_root() {
    let dir = tempfile::tempdir().unwrap();
    let svc = finished_free_safe(dir.path()).await;
    let cfg = svc.settings().machines["demo"].clone();
    save_gas(&svc, Some(vec![(OPERATOR, "0.005"), (STRANGER, "1")]));

    assert!(svc.mandate_required_for_ids("demo", ids()));
    assert!(svc.setup_limits_owed("demo", &cfg));
    // A selection without Gas Top Up does not carry the recipient.
    assert!(
        !svc.mandate_required_for_ids("demo", [STARTER_KIT.to_string(), BASIC_OPS.to_string()])
    );
    // compose_root's gate refuses in the words it already uses for a package with positions.
    let refusal = compose_gate(&svc).await.expect_err("limits come first");
    assert!(refusal.contains("mandate_drafted"), "{refusal}");
    assert!(refusal.contains("propose_global_mandate"), "{refusal}");
    let typed = crate::tools::compose_tools::mandate_required(refusal);
    assert_eq!(typed.data.unwrap()["code"], "mandate_required");

    // Skipping the settings carries no recipient, so nothing is owed.
    let state = svc.settings().state_dir();
    crate::gas_top_up::skip_scoped(&state, &cfg.chain, Some(cfg.safe)).unwrap();
    assert!(!svc.mandate_required_for_ids("demo", ids()));
}

#[tokio::test]
async fn token_transfers_recipients_owe_limits_until_they_are_drafted() {
    let dir = tempfile::tempdir().unwrap();
    let svc = finished_free_safe(dir.path()).await;
    let cfg = svc.settings().machines["demo"].clone();

    // Token Transfers installed with no recipient saved: nothing leaves, nothing owed.
    assert!(!svc.mandate_required_for_ids("demo", ids()));
    compose_gate(&svc).await.expect("no recipient, no limits");

    save_transfers(&svc, &[STRANGER]);
    assert!(svc.mandate_required_for_ids("demo", ids()));
    assert!(svc.setup_limits_owed("demo", &cfg));
    assert!(
        !svc.mandate_required_for_ids("demo", [STARTER_KIT.to_string(), GAS_TOP_UP.to_string()])
    );
    compose_gate(&svc).await.expect_err("limits come first");

    // With the owner's limits drafted the gate opens, as for any package that needs them.
    svc.propose_global_core(ProposeGlobalMandateArgs {
        based_on_proposal: None,
        carry_over: None,
        expected_base: None,
        answers: Default::default(),
        profile: Some(
            serde_json::from_value(serde_json::json!({
                "intent": "yield", "intended_deposit": "1000", "risk": "cautious",
            }))
            .unwrap(),
        ),
        accept_scope_contradiction: None,
        overrides: Default::default(),
    })
    .await
    .expect("the owner's limits propose");
    compose_gate(&svc)
        .await
        .expect("with the limits drafted, composing the recipients is allowed");

    // Skipped: the recipients are not carried.
    let state = svc.settings().state_dir();
    crate::erc20_allowlist::skip_scoped(&state, &cfg.chain, Some(cfg.safe)).unwrap();
    assert!(!svc.mandate_required_for_ids("demo", ids()));
}
