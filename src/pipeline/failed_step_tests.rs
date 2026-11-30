#![cfg(test)]
//! `module_refusal` words a failed batch step from the errors the governing package declares, and
//! only from those. Drives the real registry, provenance and label lookups the simulate and execute
//! paths use.

use super::*;
use crate::packages::test_support::{VECTORS_KEY, demo_manifest, sign_manifest};
use crate::pipeline::test_support::set_governor;
use alloy::sol_types::SolError;

const PID: &str = "139413950872178327618780794029720272648";

/// Where the made-up step fails, and the config key a package names it by.
const QUEUE: &str = "0x0000000000000000000000000000000000000a05";

fn install(registry_dir: std::path::PathBuf, package_id: &str, errors: serde_json::Value) {
    install_as(registry_dir, package_id, errors, true);
}

/// `with_bytes: false` is a record written without the curator-signed bytes: it cannot be checked
/// against the pin.
fn install_as(
    registry_dir: std::path::PathBuf,
    package_id: &str,
    errors: serde_json::Value,
    with_bytes: bool,
) {
    let mut v = demo_manifest(package_id, None);
    v["chains"]["8453"]["config"]["floor_queue"] = serde_json::json!(QUEUE);
    v["chains"]["8453"]["positions"][0]["positionId"] = serde_json::json!(PID);
    v["chains"]["8453"]["positions"][0]["instructionKey"] = serde_json::json!("made-up-key");
    v["directions"] = serde_json::json!({ "redeem_vault_relative": "decrease" });
    if !errors.is_null() {
        v["chains"]["8453"]["errors"] = errors;
    }
    sign_manifest(&mut v, VECTORS_KEY);
    crate::packages::registry::PackageRegistry::new(registry_dir)
        .install(
            "demo",
            crate::packages::registry::InstalledPackage {
                package_id: package_id.into(),
                version: "1.0.0".into(),
                installed_at_unix: 0,
                api_key: None,
                manifest: serde_json::from_value(v.clone()).unwrap(),
                content_hash: None,
                signed_manifest: with_bytes.then(|| serde_json::to_string(&v).unwrap()),
            },
        )
        .unwrap();
}

/// The simulator's error for a step whose call reverted with a bare custom
/// error (selector 0x0badf00d, a made-up error for this test): the VM's
/// `ExecutionFailed(…, "Unknown")` with the failing frame's bytes attached.
fn failed_step(traced: bool) -> crate::writes::DecodedError {
    let mut d = crate::chain::taxonomy::decode_revert(
        &crate::chain::taxonomy::IWeirollVMErrors::ExecutionFailed {
            command_index: alloy::primitives::U256::from(1u64),
            target: alloy::primitives::Address::repeat_byte(0x51),
            message: "Unknown".into(),
        }
        .abi_encode(),
    );
    if traced {
        let selector = makinax::ext::DeclaredError {
            signature: "TooSmall()".into(),
            description: None,
            contracts: vec![],
        }
        .selector()
        .unwrap();
        d.details.as_mut().unwrap()["failing_frame"] = serde_json::json!({
            "depth": 1, "to": QUEUE, "context": QUEUE,
            "output": format!("0x{}", alloy::primitives::hex::encode(selector)),
        });
    }
    d
}

async fn ctx_with(
    dir: &tempfile::TempDir,
    errors: Option<serde_json::Value>,
    governed: bool,
) -> PipelineCtx {
    let mut s = crate::setup::requirements::tests_support::demo_settings_dead_rpc();
    s.state_dir = Some(dir.path().to_path_buf());
    s.packages.trusted_curators.insert(
        "dialectic".into(),
        crate::packages::test_support::VECTORS_ADDR.parse().unwrap(),
    );
    let mut ctx = crate::setup::requirements::tests_support::offline_pipeline_ctx(&s).await;
    ctx.libraries = std::sync::Arc::new(std::collections::BTreeMap::from([(
        "demo".to_string(),
        crate::setup::requirements::tests_support::base_lib().await,
    )]));
    if let Some(errors) = errors {
        install(s.registry_dir(), "dialectic/made-up", errors);
    }
    if governed {
        set_governor(&mut ctx, "demo", PID, "dialectic/made-up");
    }
    ctx
}

fn redeem() -> CallSpec {
    CallSpec::ManagePosition {
        mgmt_action: "morpho.redeem_vault_relative.Gauntlet WETH Balanced".into(),
        mgmt_params: Default::default(),
        acct_action: None,
        acct_params: Default::default(),
    }
}

fn words(ctx: &PipelineCtx, err: &crate::writes::DecodedError) -> Option<String> {
    module_refusal(ctx, "demo", &redeem(), Some(err)).map(|r| {
        assert_eq!(r.code, crate::refusals::FAILED_STEP_REFUSED);
        r.status_for_the_user
    })
}

#[tokio::test]
async fn the_governing_package_names_the_failed_step_in_its_own_words() {
    let dir = tempfile::tempdir().unwrap();
    let errors = serde_json::json!([{
        "signature": "TooSmall()",
        "description": "The amount is under this vault's floor.",
        "contracts": ["${config.floor_queue}"]
    }]);
    let ctx = ctx_with(&dir, Some(errors), true).await;
    assert_eq!(
        words(&ctx, &failed_step(true)).as_deref(),
        Some("Vault A refused your withdrawal: the amount is under this vault's floor.")
    );
    // Untraced: the same package, but nothing to decode.
    assert_eq!(
        words(&ctx, &failed_step(false)).as_deref(),
        Some("Vault A refused your withdrawal without giving a reason.")
    );
}

/// No `contracts`: the reason, without saying which contract refused.
#[tokio::test]
async fn a_chain_wide_declaration_names_the_reason_only() {
    let dir = tempfile::tempdir().unwrap();
    let errors = serde_json::json!([
        { "signature": "TooSmall()", "description": "The amount is under the floor." }
    ]);
    let ctx = ctx_with(&dir, Some(errors), true).await;
    assert_eq!(
        words(&ctx, &failed_step(true)).as_deref(),
        Some("This step was refused: the amount is under the floor.")
    );
}

/// A scope that names a config key the package does not have is dropped,
/// never widened to chain-wide; another contract's scope does not match.
#[tokio::test]
async fn a_scope_that_does_not_cover_the_failing_contract_names_nothing() {
    for contracts in [
        serde_json::json!(["${config.no_such_key}"]),
        serde_json::json!(["0x0000000000000000000000000000000000000b07"]),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let errors = serde_json::json!([{
            "signature": "TooSmall()", "description": "Words.", "contracts": contracts
        }]);
        let ctx = ctx_with(&dir, Some(errors), true).await;
        assert_eq!(
            words(&ctx, &failed_step(true)).as_deref(),
            Some("Vault A refused your withdrawal. Orbit couldn't read the reason Vault A gave.")
        );
    }
}

/// Two governing packages declare the same error with different words. Neither is shown: the
/// declared name is.
#[test]
fn disagreeing_descriptions_fall_back_to_the_name() {
    let dir = tempfile::tempdir().unwrap();
    for (id, words) in [
        ("dialectic/one", "First words."),
        ("dialectic/two", "Other words."),
    ] {
        install(
            dir.path().to_path_buf(),
            id,
            serde_json::json!([{ "signature": "TooSmall()", "description": words }]),
        );
    }
    let installed = crate::packages::registry::PackageRegistry::new(dir.path().to_path_buf())
        .list("demo")
        .unwrap();
    let gov = |id: &str| crate::packages::provenance::PackageRef {
        package_id: id.into(),
        has_feed: false,
        directions: Default::default(),
        egress: vec![],
    };
    let trusted = std::collections::BTreeMap::from([(
        "dialectic".to_string(),
        crate::packages::test_support::VECTORS_ADDR.parse().unwrap(),
    )]);
    let both = crate::packages::declared_errors(
        &installed,
        &trusted,
        &[gov("dialectic/one"), gov("dialectic/two")],
        8453,
    );
    assert_eq!(both.len(), 1);
    assert_eq!(both[0].description, None);
    let one = crate::packages::declared_errors(&installed, &trusted, &[gov("dialectic/one")], 8453);
    assert_eq!(one[0].description.as_deref(), Some("First words."));
}

/// On the execute path the refusal reaches the payload an agent relays.
#[tokio::test]
async fn the_execute_payload_carries_the_failed_step_refusal() {
    let dir = tempfile::tempdir().unwrap();
    let ctx = ctx_with(&dir, Some(serde_json::Value::Null), true).await;
    let step = failed_step(true);
    let err = with_refusal(
        sim_failed_error(Some(&step)),
        module_refusal(&ctx, "demo", &redeem(), Some(&step)),
    );
    let payload = crate::tools::write_tools::map_exec_error_payload(err)
        .data
        .expect("payload present");
    assert_eq!(payload["code"], "sim_failed");
    assert_eq!(
        payload["refusal"]["code"],
        crate::refusals::FAILED_STEP_REFUSED
    );
    assert_eq!(
        payload["refusal"]["status_for_the_user"],
        "Vault A refused your withdrawal. Orbit couldn't read the reason Vault A gave."
    );
}

/// A package that declares nothing, an old manifest without the field, and a position no package
/// governs: never a name. The step's error was not empty, so Orbit says it couldn't read it.
#[tokio::test]
async fn without_a_governing_declaration_the_error_is_not_read() {
    let dir = tempfile::tempdir().unwrap();
    let ctx = ctx_with(&dir, Some(serde_json::Value::Null), true).await;
    assert_eq!(
        words(&ctx, &failed_step(true)).as_deref(),
        Some("Vault A refused your withdrawal. Orbit couldn't read the reason Vault A gave.")
    );

    let dir = tempfile::tempdir().unwrap();
    let errors = serde_json::json!([{ "signature": "TooSmall()", "description": "Words." }]);
    let ctx = ctx_with(&dir, Some(errors), false).await;
    assert_eq!(
        words(&ctx, &failed_step(true)).as_deref(),
        Some("This change was refused. Orbit couldn't read the reason given."),
        "a package that does not govern the position is not consulted"
    );
}

/// The same failed step, its failing frame returning `output`.
fn failed_step_returning(output: &[u8]) -> crate::writes::DecodedError {
    let mut d = failed_step(true);
    d.details.as_mut().unwrap()["failing_frame"]["output"] =
        serde_json::json!(format!("0x{}", alloy::primitives::hex::encode(output)));
    d
}

/// The failing frame returned `0x6679996d`. A fixture package that declares that error gets its own
/// words shown, on simulate and in the technical details, with the batch VM's command index and
/// target kept.
#[tokio::test]
async fn a_fixture_package_declaring_the_testers_error_has_it_decoded() {
    let dir = tempfile::tempdir().unwrap();
    let errors = serde_json::json!([{
        "signature": "HealthFactorLowerThanLiquidationThreshold()",
        "description": "Your loan would be too close to liquidation.",
        "contracts": ["${config.floor_queue}"]
    }]);
    let ctx = ctx_with(&dir, Some(errors), true).await;
    let mut step = failed_step_returning(&alloy::primitives::hex!("6679996d"));
    assert_eq!(
        words(&ctx, &step).as_deref(),
        Some("Vault A refused your withdrawal: your loan would be too close to liquidation.")
    );
    explain_failed_step(&ctx, "demo", &redeem(), Some(&mut step));
    let det = step.details.as_ref().unwrap();
    assert_eq!(det["inner_error"]["kind"], "declared_error");
    assert_eq!(
        det["inner_error"]["name"],
        "HealthFactorLowerThanLiquidationThreshold"
    );
    assert_eq!(det["inner_error"]["selector"], "0x6679996d");
    assert_eq!(det["command_index"], "1");
    assert_eq!(
        det["target"],
        format!("{:?}", alloy::primitives::Address::repeat_byte(0x51))
    );
    assert!(
        !step.explanation.contains("without giving a reason"),
        "{}",
        step.explanation
    );
    // Without the declaration: unrecognized, selector kept for the agent.
    let dir = tempfile::tempdir().unwrap();
    let ctx = ctx_with(&dir, Some(serde_json::Value::Null), true).await;
    let mut step = failed_step_returning(&alloy::primitives::hex!("6679996d"));
    assert_eq!(
        words(&ctx, &step).as_deref(),
        Some("Vault A refused your withdrawal. Orbit couldn't read the reason Vault A gave.")
    );
    explain_failed_step(&ctx, "demo", &redeem(), Some(&mut step));
    let det = step.details.as_ref().unwrap();
    assert_eq!(det["inner_error"]["kind"], "unrecognized_error");
    assert_eq!(det["inner_error"]["selector"], "0x6679996d");
}

/// An empty revert from the step reads "without giving a reason", and only an empty one does.
#[tokio::test]
async fn only_an_empty_revert_reads_without_giving_a_reason() {
    let dir = tempfile::tempdir().unwrap();
    let ctx = ctx_with(&dir, Some(serde_json::Value::Null), true).await;
    let mut step = failed_step_returning(&[]);
    assert_eq!(
        words(&ctx, &step).as_deref(),
        Some("Vault A refused your withdrawal without giving a reason.")
    );
    explain_failed_step(&ctx, "demo", &redeem(), Some(&mut step));
    assert_eq!(
        step.details.as_ref().unwrap()["inner_error"]["kind"],
        "empty_revert"
    );
}

/// Declared errors come only from installs whose stored curator-signed bytes verify against the
/// pinned key. A record without them, or a curator with no pin, declares nothing.
#[tokio::test]
async fn only_a_pinned_install_declares_errors() {
    let errors = serde_json::json!([{
        "signature": "TooSmall()",
        "description": "The amount is under this vault's floor.",
        "contracts": ["${config.floor_queue}"]
    }]);
    // No signed bytes kept.
    let dir = tempfile::tempdir().unwrap();
    let ctx = ctx_with(&dir, None, true).await;
    install_as(
        ctx.settings.registry_dir(),
        "dialectic/made-up",
        errors.clone(),
        false,
    );
    assert_eq!(
        words(&ctx, &failed_step(true)).as_deref(),
        Some("Vault A refused your withdrawal. Orbit couldn't read the reason Vault A gave.")
    );
    // Signed bytes, but no pin for the curator.
    let dir = tempfile::tempdir().unwrap();
    let mut ctx = ctx_with(&dir, Some(errors), true).await;
    ctx.settings.packages.trusted_curators.clear();
    let s = words(&ctx, &failed_step(true)).unwrap();
    assert!(!s.contains("floor"), "{s}");
}

/// Execute's own run failing after a passing simulation says so in plain words, at the top of the
/// payload and as its message.
#[test]
fn an_execute_time_failure_says_so_plainly() {
    let swap = CallSpec::Swap {
        quote_id: None,
        order: None,
    };
    let decoded = crate::writes::DecodedError {
        code: "swap_failed".into(),
        selector: "0x81ceff30".into(),
        explanation: "The swapper call reverted.".into(),
        remediation: None,
        raw: "0x81ceff30".into(),
        known: true,
        details: None,
    };
    let err = execute_time_failure(&swap, sim_failed_error(Some(&decoded)));
    let mcp = crate::tools::write_tools::map_exec_error_payload(err);
    assert_eq!(mcp.message, EXECUTE_TIME_PRICE_MOVED);
    let data = mcp.data.unwrap();
    assert_eq!(data["code"], "sim_failed");
    assert_eq!(data["in_words"], EXECUTE_TIME_PRICE_MOVED);
    assert!(
        data["technical"]
            .as_str()
            .unwrap()
            .contains("no policy evaluation")
    );
    // A refusal Orbit already worded is said after the verdict.
    let refusal = crate::refusals::for_limit(&crate::refusals::LimitHit::Wait {
        kind: crate::refusals::LimitKind::Trade,
        wait_s: 30,
        left_s: Some(12),
    });
    let err = execute_time_failure(
        &swap,
        with_refusal(sim_failed_error(Some(&decoded)), Some(refusal)),
    );
    let data = crate::tools::write_tools::map_exec_error_payload(err)
        .data
        .unwrap();
    assert_eq!(
        data["in_words"],
        format!(
            "{EXECUTE_TIME_FAILED}\nThis trade has to wait: the wait set between trades is 30 seconds, with 12 seconds left."
        )
    );
}
