#![cfg(feature = "write")]
//! Onboarding-batch acceptance against real chain state, on both chains.
//!
//! With the packages installed, the batch Orbit generates applies cleanly in one
//! pass on a fork of the chain's current state, and afterwards nothing that a
//! Safe owner could fix is still unmet, including the bridge loss caps at the
//! values the curator signed.
//!
//! Uses the shipped signed manifest (checksum asserted) and the same
//! `SafeForkSession::apply` the tool uses to prove a batch before delivering it.
//! The requirement set is composed from the same public derivation functions
//! `generate_onboarding_batch` calls, in the same order.
//!
//! Not covered: the MCP tool's own glue (argument handling, the registry read,
//! the report JSON).
//!
//! Requires `anvil` on PATH and an archive RPC per chain:
//!   ORBIT_E2E_RPC_MAINNET=<url> ORBIT_E2E_RPC_BASE=<url> \
//!     cargo test --test e2e_onboard_batch --features write -- --ignored --nocapture
//! and the subject modules, `ORBIT_E2E_MODULE` (Base) and `ORBIT_E2E_MAINNET_MODULE`
//! (tests/support/e2e_accounts.rs).

use alloy::primitives::Address;
use orbit_mcp::chain::ProvidersExt as _;
use orbit_mcp::{
    chain::Providers,
    owner_tx::sim::{ApplyFailure, SafeForkSession},
    packages::{PackageManifest, registry::InstalledPackage, verify_manifest},
    settings::Settings,
    setup::{CheckStatus, Fixer, requirements},
    writes::ForkManager,
};

#[path = "support/e2e_accounts.rs"]
mod e2e_accounts;
use e2e_accounts::E2eAccount;

/// Both machines share this Safe address; each network has its own module.
const SAFE: &str = "0xe599729C2EF323B5758211ee4908CF384Eb18E44";
/// The modules are not recorded in the repository.
static BASE_MODULE: E2eAccount = E2eAccount::new("ORBIT_E2E_MODULE");
static MAINNET_MODULE: E2eAccount = E2eAccount::new("ORBIT_E2E_MAINNET_MODULE");
/// The configured operator. No key exists for it and no module has registered it, so the
/// batch itself must carry `addOperator`.
const OPERATOR: &str = "0x1111111111111111111111111111111111111111";

/// The catalog's signed starter kit, byte-identical, verified before use.
const SHIPPED_MANIFEST: &str = include_str!("fixtures/dialectic-starter-kit-0.7.1.manifest.json");

fn shipped_manifest() -> PackageManifest {
    let v: serde_json::Value = serde_json::from_str(SHIPPED_MANIFEST).unwrap();
    verify_manifest(&v).expect("the vendored manifest is the curator's signed artifact")
}

fn installed_starter_kit() -> Vec<InstalledPackage> {
    let manifest = shipped_manifest();
    vec![InstalledPackage {
        package_id: manifest.package_id.clone(),
        version: manifest.version.clone(),
        installed_at_unix: 0,
        api_key: None,
        manifest,
        content_hash: None,
        signed_manifest: None,
    }]
}

fn settings_for(chain: &str, rpc: &str, rootfile: &str, module: &E2eAccount) -> Settings {
    let toml = format!(
        r#"
[mcp]
mode = "read-write"

[rpc_urls]
{chain} = "{rpc}"

[fork]
timeout_ms = 180000
retries = 3
retry_backoff_ms = 3000

[fork.source_rpc_urls]
{chain} = "{rpc}"

[safes.subject]
chain = "{chain}"
safe = "{SAFE}"
module = "{module}"
rootfile = "local:{root}/{rootfile}"
operator_address = "{OPERATOR}"
default_context = true
"#,
        root = env!("CARGO_MANIFEST_DIR"),
    );
    ::config::Config::builder()
        .add_source(::config::File::from_str(&toml, ::config::FileFormat::Toml))
        .build()
        .unwrap()
        .try_deserialize()
        .unwrap()
}

/// The requirement set `generate_onboarding_batch` derives, in its order.
///
/// `scope_out` mirrors the tool's own scoping decision: declared requirements
/// are derived against the INTENDED composition, and the caller uses
/// `out_of_scope_reason` to decide what may be held against readiness.
fn derive_batch_requirements(
    machine: &str,
    cfg: &orbit_mcp::settings::MachineConfig,
    settings: &Settings,
    lib: &orbit_mcp::instructions::InstructionLibrary,
    installed: &[InstalledPackage],
    chain_id: u64,
    operator: Option<Address>,
) -> (
    Vec<requirements::Requirement>,
    std::collections::BTreeSet<Address>,
) {
    let mut reqs = requirements::derive(machine, cfg, lib, settings, operator);
    let scope = requirements::intended_tokens(
        orbit_mcp::instructions::feed_required_tokens(lib.iter()),
        installed,
        chain_id,
        &orbit_mcp::bridges::selection::BridgeScope::Published,
    );
    reqs.extend(requirements::derive_declared(
        chain_id,
        installed,
        Some(&scope),
        &orbit_mcp::bridges::selection::BridgeScope::Published,
    ));
    requirements::drop_inferred_routes_that_are_declared(&mut reqs);
    let recipients = requirements::derive_bridge_recipients(
        cfg,
        settings,
        installed,
        chain_id,
        &reqs,
        &orbit_mcp::bridges::selection::BridgeScope::Published,
    );
    reqs.extend(recipients);
    (reqs, scope)
}

/// Requirements a Safe owner could fix and that are still unmet, split into what
/// the onboarding batch is answerable for and what it deliberately is not.
///
/// The only member of the second group is `root_matches`: root rotation is never
/// part of onboarding, so it is split out and printed rather than filtered away.
fn unmet_owner_items(
    checks: &[orbit_mcp::setup::Check],
    reqs: &[requirements::Requirement],
    scope: &std::collections::BTreeSet<Address>,
) -> (Vec<String>, Vec<String>) {
    // `run_checks` emits one check per requirement, in order.
    let (outside, batch): (Vec<_>, Vec<_>) = std::iter::zip(reqs, checks)
        .filter(|(req, c)| {
            c.status == CheckStatus::Missing
                && c.fix.as_ref().is_some_and(|f| f.owner == Fixer::SafeOwner)
                && requirements::out_of_scope_reason(req, scope).is_none()
        })
        .partition(|(req, _)| matches!(req, requirements::Requirement::RootMatches));
    let render = |v: Vec<(&requirements::Requirement, &orbit_mcp::setup::Check)>| {
        v.into_iter()
            .map(|(_, c)| format!("{}: {}", c.requirement, c.detail))
            .collect()
    };
    (render(batch), render(outside))
}

/// `getMaxBridgeLossBps(id)` as the chain answers it. `None` = unreadable, kept
/// distinct from a value.
async fn read_cap(
    providers: &Providers,
    chain: &str,
    cfg: &orbit_mcp::settings::MachineConfig,
    bridge_id: u16,
) -> Option<u32> {
    let p = providers.get(chain).ok()?;
    orbit_mcp::chain::module::IMakinaXModule::new(cfg.module, p)
        .getMaxBridgeLossBps(bridge_id)
        .call()
        .await
        .ok()
        .and_then(|v| u32::try_from(v).ok())
}

async fn one_chain(
    machine_label: &str,
    chain: &str,
    rpc_env: &str,
    rootfile: &str,
    module: &E2eAccount,
) {
    if !e2e_accounts::configured(&[module]) {
        return;
    }
    let rpc = std::env::var(rpc_env)
        .unwrap_or_else(|_| panic!("{rpc_env} must point at an archive RPC for {chain}"));
    let settings = settings_for(chain, &rpc, rootfile, module);
    let cfg = settings.machines["subject"].clone();
    let chain_id = orbit_mcp::chain::chain_id_for(chain).expect("known chain");
    let installed = installed_starter_kit();
    let providers = Providers::from_settings(&settings)
        .await
        .expect("provider bundle");
    let lib = orbit_mcp::instructions::InstructionLibrary::load(cfg.rootfile.as_ref().unwrap())
        .await
        .expect("rootfile");

    // Where the Safe has the module switched off, the batch must switch it on first.
    let enabled = orbit_mcp::chain::module::ISafe::new(cfg.safe, providers.get(chain).unwrap())
        .isModuleEnabled(cfg.module)
        .call()
        .await
        .expect("isModuleEnabled");
    println!("\n═════ {machine_label} ({chain}, chain id {chain_id}) ═════");
    println!(
        "safe {:?} module {:?} enabled={enabled}",
        cfg.safe, cfg.module
    );
    println!(
        "installed: {} {}",
        installed[0].package_id, installed[0].version
    );

    let operator: Option<Address> = Some(OPERATOR.parse().unwrap());
    let (reqs, scope) = derive_batch_requirements(
        "subject", &cfg, &settings, &lib, &installed, chain_id, operator,
    );
    let checks =
        orbit_mcp::setup::probe::run_checks(&providers, &settings, "subject", &cfg, &lib, &reqs)
            .await;
    let (before, before_outside) = unmet_owner_items(&checks, &reqs, &scope);
    println!("pre-state unmet safe_owner items: {}", before.len());
    for b in &before {
        println!("  · {b}");
    }
    for b in &before_outside {
        println!("  · (outside onboarding, not counted) {b}");
    }

    let suspect: std::collections::BTreeSet<String> = checks
        .iter()
        .filter(|c| orbit_mcp::setup::is_suspect_vault_share_route(c))
        .map(|c| c.requirement.clone())
        .collect();
    let pairs: Vec<(requirements::Requirement, CheckStatus)> = reqs
        .iter()
        .cloned()
        .zip(checks.iter().map(|c| c.status))
        .collect();
    let caps = orbit_mcp::packages::suggested_loss_caps(
        &installed,
        chain_id,
        &orbit_mcp::bridges::selection::BridgeScope::Published,
    );
    println!(
        "reconciled caps: {:?}",
        caps.iter()
            .map(|c| (c.bridge_id, c.bps))
            .collect::<Vec<_>>()
    );
    let plan = orbit_mcp::onboard::plan_calls(
        "subject",
        &cfg,
        Some(enabled),
        None,
        None,
        &pairs,
        &suspect,
        false,
        &caps,
        &Default::default(),
        &Default::default(),
        &orbit_mcp::chain::module_factory::CreationRoute::Restricted,
        &orbit_mcp::onboard::setup_batch::ModulePrediction::NotRead,
    );
    println!("planned {} call(s):", plan.calls.len());
    for (i, c) in plan.calls.iter().enumerate() {
        println!("  #{} {} {:?} args={:?}", i + 1, c.sig, c.to, c.args);
    }
    for n in &plan.notes {
        println!("  note: {n}");
    }
    assert!(
        plan.calls.iter().any(|c| c.sig.starts_with("addOperator")),
        "the unregistered operator must be in the batch, or the one-pass property has nothing \
         to exercise"
    );
    if !enabled {
        assert!(
            plan.calls[0].sig.starts_with("enableModule"),
            "a module that is switched off must be switched on first: {:?}",
            plan.calls.iter().map(|c| &c.sig).collect::<Vec<_>>()
        );
    }

    let (batch, _summary) = orbit_mcp::owner_tx::build_batch(
        &format!("makina-onboard-{machine_label}"),
        "onboarding-batch acceptance",
        chain_id,
        cfg.safe,
        1_754_100_000_000,
        &plan.calls,
    )
    .expect("batch builds");
    println!(
        "───── RAW BATCH JSON ({machine_label}) ─────\n{}",
        serde_json::to_string_pretty(&batch).unwrap()
    );

    // One pass. The tool refuses to deliver an artifact whose calls revert; a
    // `Reverted` here is a defect, reported with the call that did it.
    let forks = ForkManager::new();
    let session = SafeForkSession::acquire(&settings, &forks, chain, cfg.safe)
        .await
        .expect("fork session (anvil on PATH? archive RPC?)");
    match session.apply(&batch, 0).await {
        Ok(n) => {
            assert_eq!(n, plan.calls.len(), "every call applied");
            println!("applied {n}/{} call(s) in one pass", plan.calls.len());
        }
        Err(ApplyFailure::Reverted {
            call_index,
            call,
            decoded,
        }) => {
            session.teardown().await;
            panic!("call #{call_index} ({call}) REVERTED: {decoded}");
        }
        Err(ApplyFailure::Infra(reason)) => {
            session.teardown().await;
            panic!("simulation infra failure: {reason}");
        }
    }

    // Post-application, the full picture, not only the calls' own checks.
    let mut forked = settings.clone();
    forked.rpc_urls.insert(
        chain.to_string(),
        orbit_mcp::settings::Endpoints::One(session.url().to_string()),
    );
    let fork_providers = Providers::from_settings(&forked)
        .await
        .expect("fork provider bundle");
    let enabled_after =
        orbit_mcp::chain::module::ISafe::new(cfg.safe, fork_providers.get(chain).unwrap())
            .isModuleEnabled(cfg.module)
            .call()
            .await
            .expect("isModuleEnabled on the fork");
    let (post_reqs, post_scope) = derive_batch_requirements(
        "subject", &cfg, &forked, &lib, &installed, chain_id, operator,
    );
    let post = orbit_mcp::setup::probe::run_checks(
        &fork_providers,
        &forked,
        "subject",
        &cfg,
        &lib,
        &post_reqs,
    )
    .await;
    let (after, after_outside) = unmet_owner_items(&post, &post_reqs, &post_scope);
    let unverified: Vec<&str> = post
        .iter()
        .filter(|c| c.status == CheckStatus::Unverified)
        .map(|c| c.requirement.as_str())
        .collect();
    println!(
        "post-state: {} unmet safe_owner item(s) in the batch's scope, {} outside it, {} unverified",
        after.len(),
        after_outside.len(),
        unverified.len()
    );
    for a in &after {
        println!("  ✗ {a}");
    }
    // Named every run, so the denominator of "zero unmet" is explicit.
    for a in &after_outside {
        println!(
            "  — NOT counted: {a}\n      root rotation is a separate deliberate act and is never \
             part of an onboarding batch (the planner says so in its own notes). In THIS checkout \
             the local rootfile was recomposed on 2026-07-08 and the on-chain root was never \
             rotated to match — a state fact about the safe, not something this batch could fix."
        );
    }
    for u in &unverified {
        println!("  ? {u} (could not verify — not the same as unmet)");
    }
    // The loss caps specifically.
    for c in &post {
        if c.requirement.contains("bridge_loss_cap") {
            println!("  cap → {} [{:?}] {}", c.requirement, c.status, c.detail);
        }
    }

    session.teardown().await;

    assert!(
        enabled_after,
        "{machine_label}: the module must be enabled after the batch"
    );
    assert!(
        after.is_empty(),
        "{machine_label}: one signature must complete owner setup; still unmet: {after:?}"
    );
    // The exclusion is bounded: `root_matches` and nothing else may sit outside
    // the batch's scope.
    assert!(
        after_outside.len() <= 1 && after_outside.iter().all(|s| s.starts_with("root_matches")),
        "{machine_label}: only root_matches may be excluded, got {after_outside:?}"
    );
}

#[tokio::test]
#[ignore = "requires anvil and a mainnet archive RPC"]
async fn mainnet_onboarding_batch_applies_in_one_pass() {
    one_chain(
        "mainnet_safe",
        "mainnet",
        "ORBIT_E2E_RPC_MAINNET",
        "tests/fixtures/mainnet_rootfile.toml",
        &MAINNET_MODULE,
    )
    .await;
}

#[tokio::test]
#[ignore = "requires anvil and a Base archive RPC"]
async fn base_onboarding_batch_applies_in_one_pass() {
    one_chain(
        "base_safe",
        "base",
        "ORBIT_E2E_RPC_BASE",
        "tests/fixtures/base_rootfile.toml",
        &BASE_MODULE,
    )
    .await;
}

/// An explicit `bridge_loss_cap_bps` override is a request, proven against state
/// where every requirement already passes: a diff-driven planner emits nothing
/// here, so an owner instruction must carry the call on its own. Runs on a fork
/// of current state, so the precondition is production.
async fn one_chain_override(
    machine_label: &str,
    chain: &str,
    rpc_env: &str,
    rootfile: &str,
    module: &E2eAccount,
) {
    if !e2e_accounts::configured(&[module]) {
        return;
    }
    let rpc = std::env::var(rpc_env)
        .unwrap_or_else(|_| panic!("{rpc_env} must point at an archive RPC for {chain}"));
    let settings = settings_for(chain, &rpc, rootfile, module);
    let cfg = settings.machines["subject"].clone();
    let chain_id = orbit_mcp::chain::chain_id_for(chain).expect("known chain");
    let installed = installed_starter_kit();
    let lib = orbit_mcp::instructions::InstructionLibrary::load(cfg.rootfile.as_ref().unwrap())
        .await
        .expect("rootfile");

    let forks = ForkManager::new();
    let session = SafeForkSession::acquire(&settings, &forks, chain, cfg.safe)
        .await
        .expect("fork session (anvil on PATH? archive RPC?)");
    let mut forked = settings.clone();
    forked.rpc_urls.insert(
        chain.to_string(),
        orbit_mcp::settings::Endpoints::One(session.url().to_string()),
    );
    let providers = Providers::from_settings(&forked)
        .await
        .expect("fork provider bundle");

    // Every module setter reverts while the Safe has the module switched off, so the
    // batch must know which state it starts from.
    let enabled = orbit_mcp::chain::module::ISafe::new(cfg.safe, providers.get(chain).unwrap())
        .isModuleEnabled(cfg.module)
        .call()
        .await
        .expect("isModuleEnabled");
    let cap_before = read_cap(&providers, chain, &cfg, 1).await;
    println!("\n═════ owner override — {machine_label} ({chain}) ═════");
    println!("current on-chain getMaxBridgeLossBps(1) = {cap_before:?} bps");

    // The requirement set as it stands, with its real statuses, so a passing cap
    // check means this test exercises the precondition rather than a fixture.
    let (reqs, _scope) = derive_batch_requirements(
        "subject",
        &cfg,
        &forked,
        &lib,
        &installed,
        chain_id,
        Some(OPERATOR.parse().unwrap()),
    );
    let checks =
        orbit_mcp::setup::probe::run_checks(&providers, &forked, "subject", &cfg, &lib, &reqs)
            .await;
    let cap_check_passes = std::iter::zip(&reqs, &checks)
        .filter(|(_, c)| c.requirement.contains("bridge_loss_cap"))
        .all(|(_, c)| c.status == CheckStatus::Ok);
    println!("every bridge_loss_cap check currently passes: {cap_check_passes}");

    let pairs: Vec<(requirements::Requirement, CheckStatus)> = reqs
        .iter()
        .cloned()
        .zip(checks.iter().map(|c| c.status))
        .collect();
    let caps = orbit_mcp::packages::suggested_loss_caps(
        &installed,
        chain_id,
        &orbit_mcp::bridges::selection::BridgeScope::Published,
    );
    // A value the module already holds rightly plans no call, so ask for another one.
    let requested = if cap_before == Some(500) {
        400u32
    } else {
        500u32
    };
    let overrides: std::collections::BTreeMap<u16, u32> = [(1u16, requested)].into_iter().collect();
    let current: std::collections::BTreeMap<u16, Option<u32>> =
        [(1u16, cap_before)].into_iter().collect();

    let plan = orbit_mcp::onboard::plan_calls(
        "subject",
        &cfg,
        Some(enabled),
        None,
        None,
        &pairs,
        &Default::default(),
        false,
        &caps,
        &overrides,
        &current,
        &orbit_mcp::chain::module_factory::CreationRoute::Restricted,
        &orbit_mcp::onboard::setup_batch::ModulePrediction::NotRead,
    );
    let cap_calls: Vec<_> = plan
        .calls
        .iter()
        .filter(|c| c.sig.starts_with("setMaxBridgeLossBps"))
        .collect();
    println!("planned cap call(s) from the override: {}", cap_calls.len());
    for c in &cap_calls {
        println!("  {} args={:?}", c.sig, c.args);
        println!("  summary: {}", c.summary);
    }
    for n in plan
        .notes
        .iter()
        .filter(|n| n.contains("bridge_loss_cap_bps"))
    {
        println!("  note: {n}");
    }
    assert_eq!(
        cap_calls.len(),
        1,
        "an explicit override must emit exactly one cap call, notes: {:?}",
        plan.notes
    );
    assert_eq!(
        cap_calls[0].args,
        vec!["1".to_string(), requested.to_string()]
    );
    assert!(
        cap_calls[0].summary.contains("owner_override"),
        "the owner's number is never presented as the curator's: {}",
        cap_calls[0].summary
    );

    let (batch, _) = orbit_mcp::owner_tx::build_batch(
        &format!("makina-override-{machine_label}"),
        "owner-override acceptance",
        chain_id,
        cfg.safe,
        1_754_100_000_000,
        &plan.calls,
    )
    .expect("override batch builds");
    println!(
        "───── RAW OVERRIDE BATCH ({machine_label}) ─────\n{}",
        serde_json::to_string_pretty(&batch).unwrap()
    );

    let applied = session.apply(&batch, 0).await;
    let after = read_cap(&providers, chain, &cfg, 1).await;
    println!("applied: {applied:?}");
    println!("post-state getMaxBridgeLossBps(1) = {after:?} bps");

    // The inverse, on the state the override just produced: asking for the value
    // already held emits nothing, and says so.
    let now_held: std::collections::BTreeMap<u16, Option<u32>> =
        [(1u16, after)].into_iter().collect();
    let repeat = orbit_mcp::onboard::plan_calls(
        "subject",
        &cfg,
        Some(true),
        None,
        None,
        &pairs,
        &Default::default(),
        false,
        &caps,
        &overrides,
        &now_held,
        &orbit_mcp::chain::module_factory::CreationRoute::Restricted,
        &orbit_mcp::onboard::setup_batch::ModulePrediction::NotRead,
    );
    let repeat_caps = repeat
        .calls
        .iter()
        .filter(|c| c.sig.starts_with("setMaxBridgeLossBps"))
        .count();
    let said_so = repeat
        .notes
        .iter()
        .any(|n| n.contains("already holds") && n.contains("nothing to do"));
    println!("same-value override → {repeat_caps} cap call(s); explained: {said_so}");
    session.teardown().await;

    assert!(applied.is_ok(), "the override call must apply: {applied:?}");
    assert_eq!(
        after,
        Some(requested),
        "the post-state must hold the owner's value"
    );
    assert_eq!(repeat_caps, 0, "a same-value override must emit nothing");
    assert!(said_so, "and must say why it emitted nothing");
}

#[tokio::test]
#[ignore = "requires anvil and a mainnet archive RPC"]
async fn an_owner_override_is_a_request_mainnet() {
    one_chain_override(
        "mainnet_safe",
        "mainnet",
        "ORBIT_E2E_RPC_MAINNET",
        "tests/fixtures/mainnet_rootfile.toml",
        &MAINNET_MODULE,
    )
    .await;
}

#[tokio::test]
#[ignore = "requires anvil and a Base archive RPC"]
async fn an_owner_override_is_a_request_base() {
    one_chain_override(
        "base_safe",
        "base",
        "ORBIT_E2E_RPC_BASE",
        "tests/fixtures/base_rootfile.toml",
        &BASE_MODULE,
    )
    .await;
}
