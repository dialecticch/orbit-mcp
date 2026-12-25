//! Records a declared request when it executes, clears it when its collect
//! executes, and decides readiness by simulating the declared collect verb with
//! a plain `eth_call` against a throwaway in-memory receipt store, under a deadline.

use std::collections::HashMap;
use std::future::Future;

use alloy::primitives::Address;

use crate::instructions::library::ActionKind;
use crate::packages::{async_actions, registry::InstalledPackage};
use crate::pipeline::{ExecOutcome, PipelineCtx};
use crate::portfolio::PortfolioDoc;
use crate::writes::{CallSpec, DecodedError, ExecTarget, SimBackend, SimReceiptStore};

use super::{CollectState, PendingCollectStore, ProbeOutcome, Transition};

/// Called from `record_operation_outcome` for agent and approved paths alike.
/// Only a successful, non-replayed `manage_position` can change the record, and
/// only when the position is governed by the package that declares it
/// (`pipeline::governed_declaration`). Best-effort: a write failure is logged.
///
/// Mainnet only: a test-fork execution (`ExecTarget::Dev`) neither records a
/// request for the real Safe nor clears a real record.
pub fn note_execution(
    ctx: &PipelineCtx,
    machine: &str,
    target: &ExecTarget,
    call: &CallSpec,
    res: std::result::Result<&ExecOutcome, &crate::Error>,
) {
    if !matches!(target, ExecTarget::Mainnet) {
        return;
    }
    let Ok(ExecOutcome::Executed(r)) = res else {
        return;
    };
    if r.duplicate || r.status != "success" {
        return;
    }
    let now = chrono::Utc::now().timestamp();
    let Some(transition) = crate::pipeline::governed_declaration(
        ctx,
        machine,
        call,
        |d, verb, position_id, _governors| super::transition(Some(&d), position_id, verb, now),
    ) else {
        return;
    };
    let store = PendingCollectStore::under(&ctx.settings.state_dir());
    let outcome = match transition {
        Transition::Record(rec) => store.record(machine, rec),
        Transition::Clear(pid) => store.clear(machine, &pid).map(|_| ()),
        Transition::Nothing => Ok(()),
    };
    if let Err(e) = outcome {
        tracing::warn!(
            machine,
            error = %e,
            "could not update the pending-collect record; the readiness probe still finds a ready exit"
        );
    }
}

/// What one simulation said, as a [`ProbeOutcome`]:
///
/// - `Ok(success)` → `Succeeds` (the collect would go through: `ready`);
/// - `Ok(!success)` WITH decoded revert data → `Reverts` (the protocol said
///   "not yet": `pending`, "being processed");
/// - `Ok(!success)` with NO revert data → `CannotRun`. makinax's `eth_call`
///   backend hands a provider error mid-call back in exactly this shape (an
///   `infrastructure` error, `raw == "0x"` — the same test makinax itself uses
///   for `infra_failure`), and a provider error must never read as "being
///   processed";
/// - `Err` → `CannotRun`.
///
/// `CannotRun` with a local record is `unknown` ("We couldn't check …"),
/// never `ready` and never nothing (`super::state_for`).
pub(crate) fn sim_outcome(
    res: std::result::Result<(bool, Option<&DecodedError>), ()>,
) -> ProbeOutcome {
    match res {
        Ok((true, _)) => ProbeOutcome::Succeeds,
        Ok((false, Some(e))) if has_revert_data(e) => ProbeOutcome::Reverts,
        Ok((false, _)) | Err(()) => ProbeOutcome::CannotRun,
    }
}

fn has_revert_data(e: &DecodedError) -> bool {
    let raw = e.raw.trim();
    !(raw.is_empty() || raw.eq_ignore_ascii_case("0x"))
}

/// How long one readiness probe may take before it reads as "could not run".
pub(crate) const PROBE_DEADLINE: std::time::Duration = std::time::Duration::from_secs(5);
/// How long all the probes of one read may take together. Each probe gets the
/// smaller of [`PROBE_DEADLINE`] and what is left; once spent, remaining
/// positions are not probed (`CannotRun`).
pub(crate) const READ_BUDGET: std::time::Duration = std::time::Duration::from_secs(10);

/// Simulate the declared collect verb for one position with the free `eth_call`
/// backend (never Tenderly, never the fork). Returns the outcome and the
/// collect action's qualified name when the root carries it.
///
/// The collect is simulated without parameters; a verb whose instruction needs
/// runtime parameters is `CannotRun`.
pub async fn probe_collect(
    ctx: &PipelineCtx,
    machine: &str,
    position_id: &str,
    collect_verb: &str,
) -> (ProbeOutcome, Option<String>) {
    probe_collect_within(ctx, machine, position_id, collect_verb, PROBE_DEADLINE).await
}

/// [`probe_collect`] with its own time limit (the read's remaining budget).
async fn probe_collect_within(
    ctx: &PipelineCtx,
    machine: &str,
    position_id: &str,
    collect_verb: &str,
    limit: std::time::Duration,
) -> (ProbeOutcome, Option<String>) {
    let (Ok(cfg), Ok(lib)) = (ctx.cfg(machine), ctx.lib(machine)) else {
        return (ProbeOutcome::CannotRun, None);
    };
    let Some(action) = lib.iter().find(|a| {
        a.kind == ActionKind::Management
            && a.action == collect_verb
            && a.instruction.position_id.to_string() == position_id
    }) else {
        return (ProbeOutcome::CannotRun, None);
    };
    let name = Some(action.qualified_name.clone());
    let Some(from) = cfg.read_operator(ctx.operator) else {
        return (ProbeOutcome::CannotRun, name);
    };
    let call = CallSpec::ManagePosition {
        mgmt_action: action.qualified_name.clone(),
        mgmt_params: Default::default(),
        acct_action: None,
        acct_params: Default::default(),
    };
    let Ok(built) = crate::writes::build_call(cfg, lib, &call) else {
        return (ProbeOutcome::CannotRun, name);
    };
    // A probe is a question, not a rehearsal: a success must never leave a
    // spendable receipt in the durable store, so it gets a throwaway one.
    let scratch = SimReceiptStore::new(ctx.settings.mcp.sim_receipt_ttl_blocks);
    let sim = crate::writes::simulate(
        machine,
        cfg,
        &built,
        from,
        SimBackend::EthCall,
        &ctx.providers,
        &ctx.forks,
        &scratch,
        &ctx.settings,
        // The free backend only; Tenderly is never consulted here.
        None,
        // The `eth_call` backend ignores the target; a value is required.
        ExecTarget::Mainnet,
    );
    let outcome = match tokio::time::timeout(limit.min(PROBE_DEADLINE), sim).await {
        Ok(res) => {
            if let Err(e) = &res {
                tracing::debug!(machine, position_id, error = %e, "collect readiness probe could not run");
            }
            sim_outcome(
                res.as_ref()
                    .map(|r| (r.success, r.error.as_ref()))
                    .map_err(|_| ()),
            )
        }
        Err(_) => {
            tracing::debug!(machine, position_id, "collect readiness probe timed out");
            ProbeOutcome::CannotRun
        }
    };
    (outcome, name)
}

/// Fill `collect` on every position whose GOVERNING package declares a
/// request-then-collect exit. Reads nothing at all when no installed package
/// declares `async_actions`.
pub async fn attach(
    ctx: &PipelineCtx,
    machine: &str,
    chain_id: u64,
    installed: &[InstalledPackage],
    doc: &mut PortfolioDoc,
) {
    attach_until(ctx, machine, chain_id, installed, doc, None).await;
}

/// [`attach`], with every probe ending by `until` as well. A probe with nothing
/// left could not run.
pub async fn attach_until(
    ctx: &PipelineCtx,
    machine: &str,
    chain_id: u64,
    installed: &[InstalledPackage],
    doc: &mut PortfolioDoc,
    until: Option<std::time::Instant>,
) {
    attach_with(
        ctx,
        machine,
        chain_id,
        installed,
        doc,
        |pid, verb, limit| async move {
            let limit = until.map_or(limit, |u| {
                limit.min(u.saturating_duration_since(std::time::Instant::now()))
            });
            if limit.is_zero() {
                return (ProbeOutcome::CannotRun, None);
            }
            probe_collect_within(ctx, machine, &pid, &verb, limit).await
        },
    )
    .await;
}

/// [`attach`] for a read served from the last snapshot because the live read
/// failed: nothing is probed. A recorded withdrawal reads `unknown` ("We
/// couldn't check …"); a position without a record says nothing.
pub async fn attach_from_snapshot(
    ctx: &PipelineCtx,
    machine: &str,
    chain_id: u64,
    installed: &[InstalledPackage],
    doc: &mut PortfolioDoc,
) {
    attach_with(ctx, machine, chain_id, installed, doc, |_, _, _| async {
        (ProbeOutcome::CannotRun, None)
    })
    .await;
}

/// [`attach`] with the probe injected (the tests count and script it).
///
/// Per position:
/// - the governing declaration comes from `pipeline::governed_position_declaration`;
/// - WITH a local record, the recorded collect verb is probed: `ready`,
///   `pending` or `unknown` (a probe that could not run is never `ready` and
///   never nothing);
/// - WITHOUT one, a HELD position probes each declared
///   collect verb, and one that would succeed is `ready`; anything else says
///   nothing, since nothing says a withdrawal exists.
///
/// Within one read, results are cached per (Safe, position, block, verb).
///
/// The read's probes share [`READ_BUDGET`]; once nothing is left, remaining
/// positions read as `CannotRun` (`unknown` with a record, `none` without).
///
/// The position's name is the governing package's curator `label`, else the
/// rootfile description — never the qualified name or a non-governor's name.
pub(crate) async fn attach_with<F, Fut>(
    ctx: &PipelineCtx,
    machine: &str,
    chain_id: u64,
    installed: &[InstalledPackage],
    doc: &mut PortfolioDoc,
    mut probe: F,
) where
    F: FnMut(String, String, std::time::Duration) -> Fut,
    Fut: Future<Output = (ProbeOutcome, Option<String>)>,
{
    if installed
        .iter()
        .all(|p| p.manifest.async_actions.is_empty())
    {
        return;
    }
    let records = PendingCollectStore::under(&ctx.settings.state_dir())
        .list(machine)
        .unwrap_or_else(|e| {
            tracing::warn!(machine, error = %e, "pending-collect record unreadable; treating it as lost");
            Vec::new()
        });
    let safe = ctx.cfg(machine).map(|c| c.safe).unwrap_or(Address::ZERO);
    let block = doc.block;
    let deadline = tokio::time::Instant::now() + READ_BUDGET;
    let mut cache: HashMap<(Address, String, u64, String), (ProbeOutcome, Option<String>)> =
        HashMap::new();
    for p in doc.positions.iter_mut() {
        let Some((verbs, curator)) = crate::pipeline::governed_position_declaration(
            ctx,
            machine,
            chain_id,
            installed,
            &p.position_id,
            |d, _| {
                let verbs = async_actions::collect_verbs(d.actions, d.instruction_key)
                    .into_iter()
                    .map(str::to_string)
                    .collect::<Vec<_>>();
                (verbs, d.label.map(str::to_string))
            },
        ) else {
            continue;
        };
        let label = curator.unwrap_or_else(|| p.description.clone());
        let held = p
            .display
            .holding_evidence
            .as_ref()
            .is_some_and(|h| h.state == "nonzero");
        let mut probe_once = async |verb: &str| {
            let key = (safe, p.position_id.clone(), block, verb.to_string());
            if let Some(hit) = cache.get(&key) {
                return hit.clone();
            }
            let left = deadline.saturating_duration_since(tokio::time::Instant::now());
            if left.is_zero() {
                return (ProbeOutcome::CannotRun, None);
            }
            let got = probe(
                p.position_id.clone(),
                verb.to_string(),
                left.min(PROBE_DEADLINE),
            )
            .await;
            cache.insert(key, got.clone());
            got
        };
        let (state, action) = match records.iter().find(|r| r.position_id == p.position_id) {
            Some(rec) => {
                let (o, a) = probe_once(&rec.collect_verb).await;
                (super::state_for(true, held, Some(o)), a)
            }
            None if held => {
                let mut found = (CollectState::None, None);
                for verb in &verbs {
                    let (o, a) = probe_once(verb).await;
                    if o == ProbeOutcome::Succeeds {
                        found = (super::state_for(false, true, Some(o)), a);
                        break;
                    }
                }
                found
            }
            None => (CollectState::None, None),
        };
        let status = super::status(state, &label, action.as_deref());
        p.display.collect = Some(super::with_lower_value_note(
            status,
            crate::pipeline::pays_the_lower_value(ctx, machine, &p.position_id),
        ));
    }
}

#[cfg(test)]
mod tests {
    use std::{
        collections::BTreeMap,
        sync::{Arc, Mutex},
    };

    use super::*;
    use crate::packages::registry::PackageRegistry;
    use crate::pending_collect::{
        CollectStatus, PendingCollect,
        test_support::{POS, install_async_fixture, stub_rpc},
    };
    use crate::pipeline::test_support::set_governor;

    const QUALIFIED: &str = "morpho.account_vault.Gauntlet WETH Balanced";
    const COLLECT: &str = "morpho.emergency_redeem_vault_v2.Gauntlet WETH Balanced";

    fn doc_with(holding: &str) -> PortfolioDoc {
        serde_json::from_value(serde_json::json!({"machine":"demo","chain":"base","as_of":"2026-10-05T00:00:00Z",
            "block":1,"data_age_seconds":0,"nav":{"amount":"10","currency":"USDC","decimals":6},
            "idle_balances":[],"positions":[{"position_id":POS,"label":QUALIFIED,
                "description":"Gauntlet WETH Balanced","value":"1","is_debt":false,"group_id":"0","last_accounted_block":1,
                "holding_evidence":{"state":holding,"source":"accounting_exposure","block":1}}],
            "guardrails":{"operating_mode":"OPEN","max_swap_loss_bps":0,"paused":false,"suspended":false,
                "max_pos_increase_loss_bps":0,"max_pos_decrease_loss_bps":0,"instr_cooldown_s":0,"root":"0x0",
                "root_matches_local_rootfile":true},
            "bridges_in_flight":[],"warnings":[]})).unwrap()
    }

    /// `rpc`: `None` keeps the dead `127.0.0.1:1`; `Some(url)` points `base`
    /// at a scripted JSON-RPC stub. `declare`: install the async fixture AND
    /// make it the position's governor.
    async fn fixture_on(
        dir: &std::path::Path,
        declare: bool,
        rpc: Option<String>,
    ) -> (PipelineCtx, Vec<InstalledPackage>) {
        let mut s = crate::setup::requirements::tests_support::demo_settings_dead_rpc();
        s.state_dir = Some(dir.to_path_buf());
        if let Some(url) = rpc {
            s.rpc_urls
                .insert("base".into(), crate::settings::Endpoints::One(url));
        }
        let mut ctx = crate::setup::requirements::tests_support::offline_pipeline_ctx(&s).await;
        ctx.libraries = Arc::new(BTreeMap::from([(
            "demo".to_string(),
            crate::setup::requirements::tests_support::base_lib().await,
        )]));
        ctx.operator = Some(
            "0x28C6c06298d514Db089934071355E5743bf21d60"
                .parse()
                .unwrap(),
        );
        if declare {
            install_async_fixture(&s);
            set_governor(&mut ctx, "demo", POS, "dialectic/made-up");
        }
        let installed = PackageRegistry::new(s.registry_dir()).list("demo").unwrap();
        (ctx, installed)
    }

    async fn fixture(dir: &std::path::Path, declare: bool) -> (PipelineCtx, Vec<InstalledPackage>) {
        fixture_on(dir, declare, None).await
    }

    fn pending(ctx: &PipelineCtx) {
        PendingCollectStore::under(&ctx.settings.state_dir())
            .record(
                "demo",
                PendingCollect {
                    position_id: POS.into(),
                    instruction_key: "made-up-key".into(),
                    request_verb: "redeem_vault_relative".into(),
                    collect_verb: "emergency_redeem_vault_v2".into(),
                    requested_unix: 1,
                },
            )
            .unwrap();
    }

    /// A provider that accepts the connection and never answers.
    async fn stalled_rpc() -> String {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/", listener.local_addr().unwrap());
        tokio::spawn(async move {
            let mut held = Vec::new();
            while let Ok((sock, _)) = listener.accept().await {
                held.push(sock);
            }
        });
        url
    }

    /// The fixture package on `POS`, under another id and with an optional
    /// curator label.
    fn async_package(package_id: &str, label: Option<&str>) -> InstalledPackage {
        use crate::packages::test_support::{VECTORS_KEY, demo_manifest, sign_manifest};
        let mut v = demo_manifest(package_id, None);
        v["chains"]["8453"]["positions"][0]["positionId"] = serde_json::json!(POS);
        v["chains"]["8453"]["positions"][0]["instructionKey"] = serde_json::json!("made-up-key");
        let vars = v["chains"]["8453"]["positions"][0]["vars"]
            .as_object_mut()
            .unwrap();
        match label {
            Some(l) => {
                vars.insert("label".into(), serde_json::json!(l));
            }
            None => {
                vars.remove("label");
            }
        }
        v["async_actions"] = serde_json::json!({ "made-up-key": [{
            "request": ["redeem_vault_relative"], "collect": "emergency_redeem_vault_v2" }] });
        v["directions"] = serde_json::json!({ "emergency_redeem_vault_v2": "decrease" });
        sign_manifest(&mut v, VECTORS_KEY);
        InstalledPackage {
            package_id: package_id.into(),
            version: "1.0.1".into(),
            installed_at_unix: 0,
            api_key: None,
            manifest: serde_json::from_value(v).unwrap(),
            content_hash: None,
            signed_manifest: None,
        }
    }

    #[tokio::test]
    async fn a_safe_with_no_declared_exit_gets_no_collect_field() {
        let dir = tempfile::tempdir().unwrap();
        let (ctx, installed) = fixture(dir.path(), false).await;
        let mut doc = doc_with("nonzero");
        attach(&ctx, "demo", 8453, &installed, &mut doc).await;
        assert!(doc.positions[0].display.collect.is_none());
    }

    /// Only the governing package speaks for the position. Installed but not governing: nothing.
    #[tokio::test]
    async fn a_declaring_package_that_does_not_govern_the_position_is_not_consulted() {
        let dir = tempfile::tempdir().unwrap();
        let (mut ctx, _) = fixture(dir.path(), false).await;
        install_async_fixture(&ctx.settings);
        set_governor(&mut ctx, "demo", POS, "someone/else");
        let installed = PackageRegistry::new(ctx.settings.registry_dir())
            .list("demo")
            .unwrap();
        pending(&ctx);
        let mut doc = doc_with("nonzero");
        attach(&ctx, "demo", 8453, &installed, &mut doc).await;
        assert!(doc.positions[0].display.collect.is_none());
    }

    /// Provider down while a withdrawal is pending: reads "We couldn't check …",
    /// never ready and never nothing.
    #[tokio::test]
    async fn a_pending_request_whose_check_cannot_run_reads_unknown_never_ready() {
        let dir = tempfile::tempdir().unwrap();
        let (ctx, installed) = fixture(dir.path(), true).await;
        pending(&ctx);
        let mut doc = doc_with("nonzero");
        attach(&ctx, "demo", 8453, &installed, &mut doc).await; // the RPC is dead: 127.0.0.1:1
        assert_eq!(
            doc.positions[0].display.collect,
            Some(CollectStatus {
                state: CollectState::Unknown,
                status_for_the_user: Some(
                    "We couldn't check your Vault A withdrawal just now.".into()
                ),
                next: None,
            })
        );
    }

    #[tokio::test]
    async fn without_a_record_an_unreachable_check_says_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let (ctx, installed) = fixture(dir.path(), true).await;
        let mut doc = doc_with("nonzero");
        attach(&ctx, "demo", 8453, &installed, &mut doc).await;
        let c = doc.positions[0].display.collect.clone().unwrap();
        assert_eq!((c.state, c.status_for_the_user), (CollectState::None, None));
    }

    #[tokio::test]
    async fn a_damaged_record_file_reads_as_lost() {
        let dir = tempfile::tempdir().unwrap();
        let (ctx, installed) = fixture(dir.path(), true).await;
        std::fs::create_dir_all(dir.path().join("pending-collects")).unwrap();
        std::fs::write(dir.path().join("pending-collects/demo.json"), "{not json").unwrap();
        let mut doc = doc_with("zero");
        attach(&ctx, "demo", 8453, &installed, &mut doc).await;
        assert_eq!(
            doc.positions[0].display.collect.clone().unwrap().state,
            CollectState::None
        );
    }

    #[tokio::test]
    async fn a_collect_verb_missing_from_the_root_cannot_be_probed() {
        let dir = tempfile::tempdir().unwrap();
        let (ctx, _) = fixture(dir.path(), true).await;
        let (o, action) = probe_collect(&ctx, "demo", POS, "not_in_the_root").await;
        assert_eq!((o, action), (ProbeOutcome::CannotRun, None));
    }

    /// A collect whose instruction needs runtime parameters cannot run (`unknown`
    /// with a record) and is never guessed `ready`; a parameter-free collect on
    /// the same provider runs.
    #[tokio::test]
    async fn a_collect_that_needs_parameters_cannot_be_probed() {
        let dir = tempfile::tempdir().unwrap();
        let (ctx, _) = fixture_on(dir.path(), true, Some(stub_rpc("ok").await)).await;
        let (free, _) = probe_collect(&ctx, "demo", POS, "emergency_redeem_vault_v2").await;
        assert_eq!(free, ProbeOutcome::Succeeds);
        let (o, action) = probe_collect(&ctx, "demo", POS, "redeem_vault").await;
        assert_eq!(o, ProbeOutcome::CannotRun);
        assert_eq!(
            action.as_deref(),
            Some("morpho.redeem_vault.Gauntlet WETH Balanced")
        );
    }

    /// What the simulation said → the probe outcome.
    #[test]
    fn only_a_revert_with_data_reads_as_being_processed() {
        let reverted = crate::writes::decode_revert(&[0xde, 0xad, 0xbe, 0xef]);
        let provider = DecodedError::infrastructure("rpc_error", "upstream unavailable".into());
        assert_eq!(sim_outcome(Ok((true, None))), ProbeOutcome::Succeeds);
        assert_eq!(
            sim_outcome(Ok((false, Some(&reverted)))),
            ProbeOutcome::Reverts
        );
        assert_eq!(
            sim_outcome(Ok((false, Some(&provider)))),
            ProbeOutcome::CannotRun
        );
        assert_eq!(sim_outcome(Ok((false, None))), ProbeOutcome::CannotRun);
        assert_eq!(sim_outcome(Err(())), ProbeOutcome::CannotRun);
    }

    /// End to end through a real `eth_call` simulation against a
    /// scripted provider: a pending withdrawal reads `ready` when the collect
    /// would succeed, `pending` when it reverts with data, and `unknown` —
    /// never "being processed" — when the provider fails mid-call. Without a
    /// record, a held position whose collect succeeds is recovered as `ready`.
    #[tokio::test]
    async fn the_simulation_decides_ready_pending_or_unknown() {
        let cases = [
            (
                "ok",
                true,
                CollectState::Ready,
                Some("Your Vault A withdrawal is ready to collect."),
            ),
            (
                "revert",
                true,
                CollectState::Pending,
                Some("Your Vault A withdrawal is being processed. This can take a few days."),
            ),
            (
                "down",
                true,
                CollectState::Unknown,
                Some("We couldn't check your Vault A withdrawal just now."),
            ),
            (
                "ok",
                false,
                CollectState::Ready,
                Some("Your Vault A withdrawal is ready to collect."),
            ),
            ("revert", false, CollectState::None, None),
            ("down", false, CollectState::None, None),
        ];
        for (mode, recorded, state, words) in cases {
            let dir = tempfile::tempdir().unwrap();
            let (ctx, installed) = fixture_on(dir.path(), true, Some(stub_rpc(mode).await)).await;
            if recorded {
                pending(&ctx);
            }
            let mut doc = doc_with("nonzero");
            attach(&ctx, "demo", 8453, &installed, &mut doc).await;
            let c = doc.positions[0].display.collect.clone().unwrap();
            assert_eq!(c.state, state, "{mode}, recorded={recorded}");
            assert_eq!(
                c.status_for_the_user.as_deref(),
                words,
                "{mode}, recorded={recorded}"
            );
            assert_eq!(
                c.next.is_some(),
                state == CollectState::Ready,
                "{mode}, recorded={recorded}: `next` only when ready"
            );
            if let Some(next) = c.next {
                assert!(next.contains(COLLECT), "{next}");
            }
        }
    }

    /// One read simulates a position's collect once, however often the
    /// read lists it.
    #[tokio::test]
    async fn one_read_probes_a_position_once() {
        let dir = tempfile::tempdir().unwrap();
        let (ctx, installed) = fixture(dir.path(), true).await;
        for recorded in [true, false] {
            if recorded {
                pending(&ctx);
            } else {
                PendingCollectStore::under(&ctx.settings.state_dir())
                    .clear("demo", POS)
                    .unwrap();
            }
            let mut doc = doc_with("nonzero");
            let again = doc.positions[0].clone();
            doc.positions.push(again);
            let calls = Arc::new(Mutex::new(Vec::<(String, String)>::new()));
            let seen = calls.clone();
            attach_with(&ctx, "demo", 8453, &installed, &mut doc, |pid, verb, _| {
                seen.lock().unwrap().push((pid, verb));
                async { (ProbeOutcome::Reverts, Some(COLLECT.to_string())) }
            })
            .await;
            assert_eq!(
                *calls.lock().unwrap(),
                vec![(POS.to_string(), "emergency_redeem_vault_v2".to_string())],
                "recorded={recorded}"
            );
            let want = if recorded {
                CollectState::Pending
            } else {
                CollectState::None
            };
            for p in &doc.positions {
                assert_eq!(p.display.collect.as_ref().unwrap().state, want);
            }
        }
    }

    /// A held position with no record whose collect would succeed reads `ready`; one not held is
    /// never probed at all.
    #[tokio::test]
    async fn a_lost_record_is_recovered_only_for_a_held_position() {
        let dir = tempfile::tempdir().unwrap();
        let (ctx, installed) = fixture(dir.path(), true).await;
        for (holding, want, probed) in [
            ("nonzero", CollectState::Ready, 1),
            ("zero", CollectState::None, 0),
        ] {
            let mut doc = doc_with(holding);
            let calls = Arc::new(Mutex::new(0));
            let seen = calls.clone();
            attach_with(&ctx, "demo", 8453, &installed, &mut doc, |_, _, _| {
                *seen.lock().unwrap() += 1;
                async { (ProbeOutcome::Succeeds, Some(COLLECT.to_string())) }
            })
            .await;
            assert_eq!(
                doc.positions[0].display.collect.as_ref().unwrap().state,
                want
            );
            assert_eq!(*calls.lock().unwrap(), probed, "{holding}");
        }
    }

    /// The sentence names the position by the curator's label, else by its description — never the qualified name,
    /// never a token symbol alone.
    #[tokio::test]
    async fn the_owner_reads_the_curator_label_else_the_description() {
        let dir = tempfile::tempdir().unwrap();
        let (mut ctx, _) = fixture(dir.path(), true).await;
        pending(&ctx);
        let run = async |ctx: &PipelineCtx| {
            let installed = PackageRegistry::new(ctx.settings.registry_dir())
                .list("demo")
                .unwrap();
            let mut doc = doc_with("nonzero");
            attach_with(ctx, "demo", 8453, &installed, &mut doc, |_, _, _| async {
                (ProbeOutcome::Succeeds, Some(COLLECT.to_string()))
            })
            .await;
            doc.positions[0]
                .display
                .collect
                .clone()
                .unwrap()
                .status_for_the_user
                .unwrap()
        };
        let labelled = run(&ctx).await;
        assert_eq!(labelled, "Your Vault A withdrawal is ready to collect.");

        // The governing package without a curator `label` var, and a package
        // that does NOT govern the position offering a name for it (listed
        // first): the non-governor never names the position.
        let registry = PackageRegistry::new(ctx.settings.registry_dir());
        registry
            .install("demo", async_package("dialectic/made-up", None))
            .unwrap();
        registry
            .install(
                "demo",
                async_package("a-curator/other", Some("Not The Governor")),
            )
            .unwrap();
        set_governor(&mut ctx, "demo", POS, "dialectic/made-up");
        let described = run(&ctx).await;
        assert_eq!(
            described,
            "Your Gauntlet WETH Balanced withdrawal is ready to collect."
        );
        for text in [&labelled, &described] {
            assert!(
                !text.contains(QUALIFIED) && !text.contains(COLLECT),
                "{text}"
            );
            assert_ne!(text.as_str(), "Your WETH withdrawal is ready to collect.");
        }
    }

    /// A ready probe leaves no spendable receipt in the durable store.
    #[tokio::test]
    async fn a_ready_probe_mints_no_receipt() {
        let dir = tempfile::tempdir().unwrap();
        let (mut ctx, installed) = fixture_on(dir.path(), true, Some(stub_rpc("ok").await)).await;
        ctx.receipts = Arc::new(crate::writes::sim_receipt_store(
            ctx.settings.mcp.sim_receipt_ttl_blocks,
            &ctx.settings.state_dir(),
        ));
        pending(&ctx);
        let mut doc = doc_with("nonzero");
        attach(&ctx, "demo", 8453, &installed, &mut doc).await;
        assert_eq!(
            doc.positions[0].display.collect.as_ref().unwrap().state,
            CollectState::Ready
        );
        let receipts = ctx.settings.state_dir().join("sim-receipts");
        let minted: Vec<_> = std::fs::read_dir(&receipts)
            .map(|d| d.flatten().map(|e| e.file_name()).collect())
            .unwrap_or_default();
        assert!(minted.is_empty(), "the probe minted receipts: {minted:?}");
    }

    /// A provider that accepts and never answers must
    /// not hold the read. The probe gives up at its deadline and the recorded
    /// withdrawal reads `unknown`.
    #[tokio::test]
    async fn a_stalled_provider_reads_unknown_within_the_deadline() {
        let dir = tempfile::tempdir().unwrap();
        let (ctx, installed) = fixture_on(dir.path(), true, Some(stalled_rpc().await)).await;
        pending(&ctx);
        let mut doc = doc_with("nonzero");
        let started = std::time::Instant::now();
        tokio::time::timeout(
            std::time::Duration::from_secs(15),
            attach(&ctx, "demo", 8453, &installed, &mut doc),
        )
        .await
        .expect("the read did not finish: the probe has no deadline");
        assert!(
            started.elapsed() < PROBE_DEADLINE + std::time::Duration::from_secs(2),
            "{:?}",
            started.elapsed()
        );
        assert_eq!(
            doc.positions[0].display.collect.as_ref().unwrap().state,
            CollectState::Unknown
        );
    }

    /// The fallback for a failed live read (served from the
    /// snapshot because the live read failed) probes nothing. A recorded
    /// withdrawal reads `unknown`; a held position with no record says
    /// nothing — even against a provider that would answer. (A healthy
    /// snapshot read still probes: `tools::tests::a_read_from_a_healthy_snapshot_still_checks_a_recorded_withdrawal`.)
    #[tokio::test]
    async fn the_failed_live_read_fallback_never_probes() {
        for recorded in [true, false] {
            let dir = tempfile::tempdir().unwrap();
            let (ctx, installed) = fixture_on(dir.path(), true, Some(stub_rpc("ok").await)).await;
            if recorded {
                pending(&ctx);
            }
            let mut doc = doc_with("nonzero");
            attach_from_snapshot(&ctx, "demo", 8453, &installed, &mut doc).await;
            let c = doc.positions[0].display.collect.clone().unwrap();
            if recorded {
                assert_eq!(
                    (c.state, c.status_for_the_user.as_deref()),
                    (
                        CollectState::Unknown,
                        Some("We couldn't check your Vault A withdrawal just now.")
                    )
                );
            } else {
                assert_eq!((c.state, c.status_for_the_user), (CollectState::None, None));
            }
        }
    }

    /// The probes of one read share a 10-second budget. Three recorded withdrawals on three positions against a
    /// provider that never answers: the read ends within the budget (not
    /// 3 × 5 s) and every one of them reads `unknown`.
    #[tokio::test]
    async fn one_read_spends_at_most_its_budget_on_a_stalled_provider() {
        const THIRD: &str = "777";
        let dir = tempfile::tempdir().unwrap();
        let (mut ctx, _) = fixture_on(dir.path(), false, Some(stalled_rpc().await)).await;
        // The fixture root plus a third parameter-free collect on a made-up
        // position.
        let root = dir.path().join("root.toml");
        let fixture = std::fs::read_to_string(format!(
            "{}/tests/fixtures/base_rootfile.toml",
            env!("CARGO_MANIFEST_DIR")
        ))
        .unwrap();
        let third = fixture[fixture
            .find("[instructions.morpho.emergency_redeem_vault_v2.\"Steakhouse High Yield USDC\"]")
            .unwrap()..]
            .split("\n\n")
            .next()
            .unwrap()
            .replace("Steakhouse High Yield USDC", "Third Vault")
            .replace("124950897666043067778490963210168271104", THIRD);
        std::fs::write(&root, format!("{fixture}\n{third}\n")).unwrap();
        ctx.libraries = Arc::new(BTreeMap::from([(
            "demo".to_string(),
            crate::instructions::library::InstructionLibrary::load(
                &crate::settings::RootfileSource::Local(root),
            )
            .await
            .unwrap(),
        )]));
        let positions = [POS, "124950897666043067778490963210168271104", THIRD];
        let mut pkg = async_package("dialectic/made-up", Some("Vault A"));
        {
            let mut v = serde_json::to_value(&pkg.manifest).unwrap();
            let first = v["chains"]["8453"]["positions"][0].clone();
            v["chains"]["8453"]["positions"] = serde_json::Value::Array(
                positions
                    .iter()
                    .map(|pid| {
                        let mut p = first.clone();
                        p["positionId"] = serde_json::json!(pid);
                        p
                    })
                    .collect(),
            );
            pkg.manifest = serde_json::from_value(v).unwrap();
        }
        let installed = vec![pkg];
        let prov = crate::packages::provenance::build(8453, &[], &installed);
        let mut map = crate::packages::provenance::ProvenanceMap::new();
        map.insert("demo".into(), prov);
        ctx.provenance = Arc::new(std::sync::RwLock::new(map));
        let store = PendingCollectStore::under(&ctx.settings.state_dir());
        for pid in positions {
            store
                .record(
                    "demo",
                    PendingCollect {
                        position_id: pid.into(),
                        instruction_key: "made-up-key".into(),
                        request_verb: "redeem_vault_relative".into(),
                        collect_verb: "emergency_redeem_vault_v2".into(),
                        requested_unix: 1,
                    },
                )
                .unwrap();
        }
        let mut doc = doc_with("nonzero");
        let row = doc.positions[0].clone();
        doc.positions = positions
            .iter()
            .map(|pid| {
                let mut r = row.clone();
                r.position_id = pid.to_string();
                r
            })
            .collect();
        let started = std::time::Instant::now();
        tokio::time::timeout(
            std::time::Duration::from_secs(30),
            attach(&ctx, "demo", 8453, &installed, &mut doc),
        )
        .await
        .expect("the read did not finish");
        let took = started.elapsed();
        assert!(
            took < std::time::Duration::from_secs(10 + 2),
            "one read took {took:?}"
        );
        for p in &doc.positions {
            assert_eq!(
                p.display.collect.as_ref().map(|c| c.state),
                Some(CollectState::Unknown),
                "{}",
                p.position_id
            );
        }
    }
}
