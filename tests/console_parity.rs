#![cfg(feature = "write")]
//! One substrate, three surfaces: enforced.
//!
//! The Owner Console is a deterministic front-end over the SAME `#[tool]`
//! methods the MCP surface serves. Two things keep three surfaces from being
//! three products, and this file holds both:
//!
//! 1. **Structural.** Every console action names a tool the build serves; the
//!    console route is declared `TokenGated` in `owner::ROUTES`; the enum and
//!    the table are one declaration (a variant cannot exist without a row);
//!    production never boots the page without the substrate.
//! 2. **Behavioral.** For every action, ONE input answered by the route and
//!    by the MCP wire (`cli::call_tool` — the CLI IS the third surface, and it
//!    drives a real `tools/call` over a duplex pipe) must be the SAME JSON,
//!    refusals included — the two-surfaces defect usually lives in the error
//!    path, so refusals are compared by their exact message.

use orbit_mcp::owner::{
    self,
    console::{CONSOLE_ACTIONS, ConsoleAction},
};
use orbit_mcp::tools::Service;

#[test]
fn every_console_action_is_a_served_tool_and_the_route_is_token_gated() {
    let tools = Service::tool_names();
    for row in CONSOLE_ACTIONS {
        assert!(
            tools.iter().any(|t| t == row.mcp_tool),
            "console action `{}` names tool `{}`, which this build does not serve",
            row.name,
            row.mcp_tool
        );
        assert!(
            std::ptr::eq(row.action.row(), row),
            "ConsoleAction::row() must return THE table row for `{}`",
            row.name
        );
        assert_eq!(
            ConsoleAction::from_name(row.name),
            Some(row.action),
            "from_name must round-trip `{}`",
            row.name
        );
    }
    let names: std::collections::BTreeSet<_> = CONSOLE_ACTIONS.iter().map(|r| r.name).collect();
    assert_eq!(
        names.len(),
        CONSOLE_ACTIONS.len(),
        "duplicate console action name in CONSOLE_ACTIONS"
    );
    let route = owner::ROUTES
        .iter()
        .find(|(m, p, _)| *m == "POST" && *p == owner::console::CONSOLE_ROUTE)
        .expect("the console route must be declared in owner::ROUTES");
    assert_eq!(
        route.2,
        owner::Exposure::TokenGated,
        "the console route is bearer-gated like every other privileged read"
    );
    assert_eq!(ConsoleAction::from_name("no_such_action"), None);
}

/// Production never boots the page without the substrate.
///
/// `Substrate::CeremonyOnly` exists for three fork E2E tests that build a
/// `PipelineCtx` by hand. If it were ever constructed on a production path
/// the console would answer 503 forever and nothing else would go red — so
/// the guard reads the CODE (comments stripped) of every file that can spawn
/// the endpoint, demands the production constructor by name, and allows
/// `CeremonyOnly(` ONLY as a destructuring match arm (`CeremonyOnly(x) =>`),
/// which is the single legitimate mention outside a test: `spawn` taking it
/// apart. A construction (`CeremonyOnly(Arc::new(..))`, `CeremonyOnly(h)` as
/// an argument or on an arm's right-hand side) has no ` =>` after it and fails.
#[test]
fn production_never_constructs_the_ceremony_only_substrate() {
    let root = env!("CARGO_MANIFEST_DIR");
    let tools_src = std::fs::read_to_string(format!("{root}/src/tools/mod.rs")).unwrap();
    assert!(
        tools_src.contains("crate::owner::Substrate::Orbit(self.clone())"),
        "spawn_owner_endpoint must hand the WHOLE Service to owner::spawn"
    );
    /// Count mentions of the form `Substrate::CeremonyOnly(<ident>) =>`.
    fn arm_shaped(code: &str) -> usize {
        code.match_indices("Substrate::CeremonyOnly(")
            .filter(|(i, m)| {
                let rest = &code[i + m.len()..];
                let Some(close) = rest.find(')') else {
                    return false;
                };
                let ident = &rest[..close];
                !ident.is_empty()
                    && ident.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
                    && rest[close + 1..].starts_with(" =>")
            })
            .count()
    }
    let mut arms_seen = 0;
    for f in [
        "src/tools/mod.rs",
        "src/tools/promote.rs",
        "src/main.rs",
        "src/owner/mod.rs",
        "src/owner/console.rs",
    ] {
        let s = std::fs::read_to_string(format!("{root}/{f}")).unwrap();
        for (i, line) in s.lines().enumerate() {
            let code = line.split("//").next().unwrap_or("");
            let mentions = code.matches("Substrate::CeremonyOnly(").count();
            if mentions == 0 {
                continue;
            }
            let arms = arm_shaped(code);
            assert_eq!(
                mentions,
                arms,
                "{f}:{}: Substrate::CeremonyOnly constructed on a production path (only the `CeremonyOnly(x) =>` arm is allowed): {}",
                i + 1,
                line.trim()
            );
            arms_seen += arms;
        }
    }
    assert_eq!(
        arms_seen, 1,
        "exactly one production site takes CeremonyOnly apart (owner::spawn); found {arms_seen}"
    );
}

// ─── Behavioral half ─────────────────────────────────────────────────────────

const ROOTFILE_FIXTURE: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/tests/fixtures/uniswap-x-filler-20260617.toml"
);

/// The same offline settings the owner-endpoint tests use: dead RPC
/// (127.0.0.1:1), one safe `demo`, the Service's own state dir. Both the route's
/// Service and `cli::call_tool`'s Service are built from THIS value, so they
/// read the same sqlite file and the same state dir — two processes' worth of
/// surfaces over one world.
fn offline_settings(dir: &std::path::Path) -> orbit_mcp::settings::Settings {
    // The state dir must be a real path: the checkout stores refuse a symlinked
    // ancestor, and macOS's temp dir lives under the `/var` symlink.
    let dir = &dir.canonicalize().unwrap();
    // A local catalog of the vendored manifests (tests/fixtures/signed-manifests),
    // so the package actions have a real "ok" leg without a network.
    //
    // These bytes were signed by `0x7721a889…5ae0`, which no longer matches the
    // shipped pin, so the fixture declares the anchor its own bytes were signed
    // under (the `[packages.trusted_curators]` block below); the subject here is
    // that the console route and the MCP wire answer identically.
    let signed =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/signed-manifests");
    let packages: Vec<serde_json::Value> = ["dialectic-starter-kit", "dialectic-usd-yield"]
        .iter()
        .map(|p| {
            let raw = std::fs::read_to_string(signed.join(format!("{p}.manifest.json"))).unwrap();
            serde_json::from_str(&raw).unwrap()
        })
        .collect();
    let cat = dir.join("catalog.json");
    std::fs::write(
        &cat,
        serde_json::to_string_pretty(&serde_json::json!({
            "schema_version": "1",
            "packages": packages,
        }))
        .unwrap(),
    )
    .unwrap();
    let toml = format!(
        r#"
[mcp]
position_index_db = "{db}"
audit_log = "{audit}"

[owner]
port = 0
token_file = "{token}"

[packages]
catalog_url = "{cat}"
dir = "{pkgs}"

# The key the vendored fixtures were signed under — retired 2026-08-24. See
# the comment above `offline_settings`; delete this when they are re-vendored.
[packages.trusted_curators]
dialectic = "0x7721a889635da3a720af469e64170e5638005ae0"

[rpc_urls]
mainnet = "http://127.0.0.1:1"

[safes.demo]
chain = "mainnet"
safe = "0x0000000000000000000000000000000000000001"
module = "0x0000000000000000000000000000000000000002"
rootfile = "local:{rootfile}"
"#,
        db = dir.join("t.db").display(),
        audit = dir.join("audit.jsonl").display(),
        token = dir.join("owner-token").display(),
        rootfile = ROOTFILE_FIXTURE,
        cat = cat.display(),
        pkgs = dir.join("packages").display(),
    );
    let mut settings: orbit_mcp::settings::Settings = toml::from_str(&toml).unwrap();
    settings.state_dir = Some(dir.to_path_buf());
    // The wait between actions is fixed, so the batch fixtures compare an answer,
    // not the question.
    orbit_mcp::setup::cooldowns::save(dir, 1, 120).unwrap();
    // The config an EDIT would write back to (configure_safe): the fixture's
    // own file, never the developer's real one.
    settings.config_path = Some(dir.join("config.toml"));
    settings
}

struct Fixture {
    action: ConsoleAction,
    input: serde_json::Value,
    /// Whether the WIRE is expected to answer (true) or refuse (false). Asserted
    /// so a fixture table whose "ok" inputs are quietly refused on both sides
    /// cannot read as a green comparison of the success path.
    expect_ok: bool,
}

/// One success-shaped and one refusal-shaped input per action. EXHAUSTIVE:
/// adding a `ConsoleAction` variant breaks this match until it gets a fixture.
/// Inputs pin every clock-dependent default (`since`, `from`, `to`) so the two
/// surfaces answer about the same window — a difference here must be a
/// producer difference, never a clock read.
fn fixtures() -> Vec<Fixture> {
    let mut v = Vec::new();
    for row in CONSOLE_ACTIONS {
        let (ok, refused) = match row.action {
            // Live health observations are covered by the focused HTTP test;
            // malformed arguments exercise exact wire/HTTP refusal parity.
            ConsoleAction::HealthCheck => (
                serde_json::json!({"bogus":1}),
                serde_json::json!({"bogus":true}),
            ),
            // Medium is the default, so setting it again changes nothing.
            ConsoleAction::SetRpcUsageMode => (
                serde_json::json!({"mode":"medium"}),
                serde_json::json!({"mode":"fast"}),
            ),
            // Nothing is paused in the fixture, so it answers at once.
            ConsoleAction::RecheckNetworkPause => (
                serde_json::json!({"chain":"base"}),
                serde_json::json!({"bogus":1}),
            ),
            ConsoleAction::AcknowledgeRecovery => (
                serde_json::json!({"acknowledgement_code":"wrong-code","saved_by_user":true}),
                serde_json::json!({"acknowledgement_code":"wrong-code","saved_by_user":false}),
            ),
            ConsoleAction::RefreshBridgeOperation => (
                serde_json::json!({"safe":"demo","expected_safe":"0x0000000000000000000000000000000000000001","expected_chain_id":1,"operation_id":"missing","expected_revision":"0x0000000000000000000000000000000000000000000000000000000000000000"}),
                serde_json::json!({"safe":"demo"}),
            ),
            ConsoleAction::RefreshState => (serde_json::json!({}), serde_json::json!({"bogus":2})),
            // A quote on a chain without a rail is a typed answer
            // (`unavailable_on_chain`), identical on both surfaces, no RPC.
            ConsoleAction::GetCredentialQuote => (
                serde_json::json!({"safe":"demo","expected_safe":"0x0000000000000000000000000000000000000001","expected_chain_id":1}),
                serde_json::json!({"safe":"missing"}),
            ),
            // The mint is free and `revision` is ignored, so the mainnet Safe gets
            // the same typed `unavailable_on_chain` answer as the quote (no issuance
            // there), with no request sent.
            ConsoleAction::AcquireCredential => (
                serde_json::json!({"safe":"demo","expected_safe":"0x0000000000000000000000000000000000000001","expected_chain_id":1,"revision":format!("0x{}","00".repeat(32))}),
                serde_json::json!({"revision":"invalid"}),
            ),
            // The demo Safe is on Ethereum, which has no Core route: prepare
            // refuses deterministically, status answers "none".
            ConsoleAction::PrepareCoreHypeTopUp => (
                serde_json::json!({"safe":"demo","expected_safe":"0x0000000000000000000000000000000000000001","expected_chain_id":1,"amount_hype":"0.05"}),
                serde_json::json!({"safe":"missing"}),
            ),
            ConsoleAction::CoreHypeTopUpStatus => (
                serde_json::json!({"safe":"demo","expected_safe":"0x0000000000000000000000000000000000000001","expected_chain_id":1}),
                serde_json::json!({"safe":"missing"}),
            ),
            // Base is where the gas comes from, so checking it refuses
            // deterministically; no top-up has run, so status is "none".
            ConsoleAction::AddNetworkGasCheck => (
                serde_json::json!({"chain":"base"}),
                serde_json::json!({"bogus":1}),
            ),
            ConsoleAction::BaseGasTopUpStatus => {
                (serde_json::json!({}), serde_json::json!({"bogus":1}))
            }
            ConsoleAction::ProtectionPlan | ConsoleAction::PrepareOperatorGuardianFunding => (
                serde_json::json!({"safe":"demo","expected_safe":"0x0000000000000000000000000000000000000001","expected_chain_id":1}),
                serde_json::json!({"safe":"missing"}),
            ),
            ConsoleAction::EnableGuardianProtection => (
                serde_json::json!({"safe":"demo","expected_safe":"0x0000000000000000000000000000000000000001","expected_chain_id":1,"revision":format!("0x{}","00".repeat(32))}),
                serde_json::json!({"revision":"invalid"}),
            ),
            ConsoleAction::OperatorGuardianFundingStatus
            | ConsoleAction::ExecuteOperatorGuardianFunding => (
                serde_json::json!({"safe":"demo","expected_safe":"0x0000000000000000000000000000000000000001","expected_chain_id":1,"plan_id":format!("0x{}","00".repeat(32))}),
                serde_json::json!({"plan_id":"invalid"}),
            ),
            // `{"safe": "no-such-safe"}` is not a refusal: the tool answers a
            // blank-slate status for an unconfigured name. The refusal leg here is an
            // input-shape error, which must also be word-identical: both surfaces
            // decode through rmcp's own `parse_json_object`.
            ConsoleAction::AddChainContext => (
                serde_json::json!({"source_safe":"demo","expected_source_safe":"0x0000000000000000000000000000000000000001","expected_source_chain_id":1,"chain":"base","return_to":"manage_networks"}),
                serde_json::json!({"source_safe":"missing"}),
            ),
            ConsoleAction::OnboardingStatus => (
                serde_json::json!({ "safe": "demo" }),
                serde_json::json!({ "safe": "demo", "bogus": 1 }),
            ),
            ConsoleAction::RecordSurface => (
                serde_json::json!({ "surface": "chat" }),
                serde_json::json!({ "surface": "invalid" }),
            ),
            // No persisted setup plan exists in this fixture: both surfaces
            // must refuse an export transition without inventing one.
            ConsoleAction::OwnerExportSetup => (
                serde_json::json!({ "chain": "base" }),
                serde_json::json!({ "chain": "../../unknown" }),
            ),
            // The fixture has no operator: both surfaces refuse the Safe app
            // switch before any network read, and write nothing.
            ConsoleAction::SafeServiceSetup => (
                serde_json::json!({ "chain": "base" }),
                serde_json::json!({ "chain": "../../unknown" }),
            ),
            ConsoleAction::ListOperations => (
                serde_json::json!({ "since": "0", "limit": 10 }),
                serde_json::json!({ "since": "not-a-timestamp" }),
            ),
            ConsoleAction::ListExecutions => (
                serde_json::json!({ "since": "0", "limit": 10 }),
                serde_json::json!({ "since": "not-a-timestamp" }),
            ),
            // No snapshot exists in this fixture, so a live read refuses on
            // the dead RPC. Cached success is exercised separately below.
            ConsoleAction::GetPortfolio | ConsoleAction::GetBalances => (
                serde_json::json!({ "safe": "demo" }),
                serde_json::json!({ "safe": "demo", "bogus": 1 }),
            ),
            ConsoleAction::GetHistory => (
                serde_json::json!({ "safe": "demo", "view": "events", "from": "0", "to": "1900000000" }),
                serde_json::json!({ "safe": "demo", "view": "no-such-view", "from": "0", "to": "1" }),
            ),
            // No feed-bearing package is installed in this fixture, so the
            // "ok" leg is the explicit no-curator note; the refusal leg is an
            // unconfigured safe (machine_cfg refuses it).
            ConsoleAction::ListSafes => {
                (serde_json::json!({}), serde_json::json!({ "bogus": true }))
            }
            ConsoleAction::SubscriptionQuote => (
                serde_json::json!({ "safe": "demo", "tier": "pro" }),
                serde_json::json!({ "safe": "demo", "tier": "invalid" }),
            ),
            ConsoleAction::ConfirmSubscription => (
                serde_json::json!({ "tier": "invalid" }),
                serde_json::json!({}),
            ),
            ConsoleAction::BillingStatus => (
                serde_json::json!({ "safe": "demo" }),
                serde_json::json!({ "safe": "no-such-safe" }),
            ),
            // Consent gate: check_now refuses until confirm_subscription.
            // Both legs are refusals (this fixture has no spoken confirm).
            ConsoleAction::CheckNow => (
                serde_json::json!({ "safe": "demo", "tier": "pro" }),
                serde_json::json!({ "safe": "demo", "tier": "not-a-tier" }),
            ),
            // `apply_config: false` — the "ok" leg REPORTS (dead RPC: every
            // probe reads "could not check", identification "could not run")
            // and writes nothing; the refusal leg is a lower-cased address,
            // refused at the checksum boundary on both surfaces.
            ConsoleAction::ConfigureSafe => (
                serde_json::json!({
                    "safe": "0xf39Fd6e51aad88F6F4ce6aB8827279cffFb92266",
                    "chains": [{ "chain": "mainnet" }],
                    "apply_config": false
                }),
                serde_json::json!({ "safe": "0xf39fd6e51aad88f6f4ce6ab8827279cfffb92266" }),
            ),
            // Both surfaces write the same receipt into the same store; the
            // answer describes what was recorded, not what it replaced, so the
            // second writer answers word-for-word like the first.
            // Passive draft reads use predeployment Base. Mutation refusal
            // fixtures name the configured mainnet Safe but omit its mandatory
            // identity/revision guards; they cannot silently alter consent.
            ConsoleAction::GetPerpPermissions | ConsoleAction::SkipPerpMarkets => (
                serde_json::json!({"safe":"demo"}),
                serde_json::json!({"safe":17}),
            ),
            ConsoleAction::SavePerpMarkets => (
                serde_json::json!({"safe":"demo","baseline_root":"0x0000000000000000000000000000000000000000000000000000000000000000","markets":[]}),
                serde_json::json!({"safe":"demo","markets":[{}]}),
            ),
            // No saved wallet in this fixture. The check answers "nothing to set
            // aside" on both surfaces. The move is an owner route, not an action
            // (tests/owner_set_aside_route.rs).
            ConsoleAction::CheckUnusedWallets => {
                (serde_json::json!({}), serde_json::json!({"bogus":1}))
            }
            // No agent wallet and no plan in this fixture; both legs refuse alike.
            // The approval is an owner route.
            ConsoleAction::GetFundingPlan => {
                (serde_json::json!({}), serde_json::json!({"bogus":1}))
            }
            // Local records only; an empty answer offline.
            ConsoleAction::PendingChanges => {
                (serde_json::json!({}), serde_json::json!({"bogus":1}))
            }
            // Offline, the signed catalog can't be read: both legs refuse, word for
            // word.
            ConsoleAction::Plans => (
                serde_json::json!({"safe":"demo"}),
                serde_json::json!({"safe":"demo","bogus":1}),
            ),
            // Nothing pending offline; an empty plan on both legs.
            ConsoleAction::ChangePlan => (serde_json::json!({}), serde_json::json!({"bogus":1})),
            ConsoleAction::RunFundingPlan => {
                (serde_json::json!({}), serde_json::json!({"bogus":1}))
            }
            // A known token answers from Orbit's own list, with no RPC. A network
            // with no setup to set aside is refused.
            ConsoleAction::SetAsideAddChain => (
                serde_json::json!({"safe":"demo","chain":"base"}),
                serde_json::json!({"safe":"demo","chain":"base","extra":1}),
            ),
            ConsoleAction::GetTokenInfo => (
                serde_json::json!({"chain":"base","token_address":"0x833589fCD6eDb6E08f4c7C32D4f71b54bdA02913"}),
                serde_json::json!({"chain":"base","token_address":"0x12"}),
            ),
            ConsoleAction::GetGasTopUp | ConsoleAction::GetAllowlist => (
                serde_json::json!({ "chain": "base" }),
                serde_json::json!({ "chain": "../../unknown" }),
            ),
            ConsoleAction::SaveGasTopUp => (
                serde_json::json!({"chain":"mainnet","safe":"demo", "values":{"unit":"ETH","operator_amount":"0.001","guardian_amount":"0.0005"}}),
                serde_json::json!({"chain":"base", "values":{"unit":"ETH","operator_amount":"-1","guardian_amount":"0.0005"}}),
            ),
            ConsoleAction::SaveAllowlist => (
                serde_json::json!({"chain":"mainnet","safe":"demo","entries":[{"token_address":"0x0000000000000000000000000000000000000010","recipient":"0x0000000000000000000000000000000000000020"}]}),
                serde_json::json!({"chain":"base","entries":[{"token_address":"0x0000000000000000000000000000000000000000","recipient":"0x0000000000000000000000000000000000000020"}]}),
            ),
            ConsoleAction::SkipGasTopUp | ConsoleAction::SkipAllowlist => (
                serde_json::json!({"chain":"mainnet","safe":"demo"}),
                serde_json::json!({"chain":"nowhere"}),
            ),
            // These operations require live evidence or a reviewed artifact.
            // Offline parity covers real precondition refusals, not invented
            // success. Their execution paths belong to isolated fork tests.
            ConsoleAction::SetupFundingBalances
            | ConsoleAction::SetupBridgeEligibility
            | ConsoleAction::SubscriptionApproval
            | ConsoleAction::PrepareSubscriptionApproval
            | ConsoleAction::ExecuteSubscriptionApproval
            | ConsoleAction::UpdateCheckoutDraft
            | ConsoleAction::CheckoutStatus
            | ConsoleAction::CheckoutExport
            | ConsoleAction::PrepareCheckout
            | ConsoleAction::FinalizeCheckout
            | ConsoleAction::RereviewCheckoutSubscription
            | ConsoleAction::CloseCheckout
            | ConsoleAction::CheckoutProposal
            | ConsoleAction::ProposeCheckout
            | ConsoleAction::ReplaceCheckoutReview
            | ConsoleAction::ReviewedBatchStatus
            | ConsoleAction::SimulateReviewedSetup
            | ConsoleAction::WatchdogSettings
            | ConsoleAction::ApplyWatchdogSettings
            | ConsoleAction::RestartWatchdog
            | ConsoleAction::PrepareWatchdog
            | ConsoleAction::ComposeRoot
            | ConsoleAction::FinalizeRoot => (
                serde_json::json!({"safe":"demo"}),
                serde_json::json!({"safe":"no-such-safe"}),
            ),
            // A read given only a configured Safe name resolves its address, chain and
            // module from config. With no saved draft or review this fixture has a
            // real answer: the empty draft at revision 0, and
            // `{"review":null,"recovery":"empty"}`. The other reads in the group above
            // refuse on input alone (a missing exact ID, `review_id` or
            // `safe_tx_hash`; no guardian for the watchdog), on every platform.
            ConsoleAction::CheckoutDraft | ConsoleAction::CheckoutReview => (
                serde_json::json!({"safe":"demo"}),
                serde_json::json!({"safe":"no-such-safe"}),
            ),
            // Both legs refuse before any network: a function the module
            // does not have, and an unknown Safe. The simulated, registered
            // path is tests/owner_change.rs on a fork.
            ConsoleAction::ProposeOwnerChange => (
                serde_json::json!({"safe":"demo","function":"noSuchFunction","args":[]}),
                serde_json::json!({"safe":"no-such-safe","function":"addOperator","args":[]}),
            ),
            // No setup batch waits in this fixture, so both legs refuse before any
            // chain read; the second names no network.
            ConsoleAction::DiscardSetupBatch => (
                serde_json::json!({"chain":"mainnet","safe":"demo"}),
                serde_json::json!({"chain":"nowhere"}),
            ),
            ConsoleAction::SelectSetupPackages => (
                serde_json::json!({"chain":"mainnet","package_ids":["dialectic/starter-kit","dialectic/basic-ops-subscribe"]}),
                serde_json::json!({"chain":"mainnet","package_ids":[]}),
            ),
            // Even the successful "not ready" result includes checked_at.
            // Keep exact equality rather than normalize away timestamps; test
            // missing-Safe and malformed-input refusals on these two surfaces.
            ConsoleAction::FirstAction => (
                serde_json::json!({"safe":"no-such-safe"}),
                serde_json::json!({"safe":"demo","bogus":true}),
            ),
            ConsoleAction::RecordInputs => (
                serde_json::json!({
                    "chain": "mainnet",
                    "signers": ["0xf39Fd6e51aad88F6F4ce6aB8827279cffFb92266"],
                    "threshold": 1,
                    "setup_plan": {
                        "package_ids": ["dialectic/starter-kit"],
                        "proposal_transport": "safe_service"
                    }
                }),
                serde_json::json!({ "chain": "mainnet", "signers": [], "threshold": 1 }),
            ),
            // Both legs refusals: private without url; unknown kind. The
            // success path writes [rpc_urls] and is the tool's own test.
            ConsoleAction::RecordRpcProfile => (
                serde_json::json!({ "kind": "private" }),
                serde_json::json!({ "kind": "not-a-kind" }),
            ),
            ConsoleAction::ListPackages => (
                serde_json::json!({}),
                serde_json::json!({ "chain": "not-a-number" }),
            ),
            ConsoleAction::GetPackage => (
                serde_json::json!({ "package_id": "dialectic/starter-kit" }),
                serde_json::json!({ "package_id": "nobody/nothing" }),
            ),
            // The audit gate needs the chain for its deep tier and the rootfile
            // cross-check; offline, the fast tier still installs a catalog package
            // into the fixture registry (both surfaces, same registry; the second
            // install is the same answer). The refusal leg is a package the catalog
            // does not carry.
            ConsoleAction::InstallPackage => (
                serde_json::json!({ "safe": "demo", "package_id": "dialectic/starter-kit" }),
                serde_json::json!({ "safe": "demo", "package_id": "nobody/nothing" }),
            ),
            // Flag off in this fixture: list answers (and says the flag state); add
            // refuses naming the flag, which is the parity claim. Both legs of
            // removal refuse word-identically: removal is not idempotent (the route
            // would remove, then the wire would refuse), so the first leg names a
            // package that isn't installed and the second is an input-shape error.
            ConsoleAction::RemovePackage => (
                serde_json::json!({ "safe": "demo", "package_id": "nobody/nothing" }),
                serde_json::json!({ "safe": "demo", "bogus": 1 }),
            ),
            ConsoleAction::ListOwnerTargets => (
                serde_json::json!({ "safe": "demo" }),
                serde_json::json!({ "safe": "no-such-safe" }),
            ),
            // Both legs are refusals here: a well-formed add is refused by the flag
            // (word-identical on both surfaces), and there is no idempotent success
            // input for a write that refuses duplicate labels. The success path is
            // the tool's own unit test; `expect_ok` for this row is set below.
            ConsoleAction::AddOwnerTarget => (
                serde_json::json!({ "safe": "demo", "label": "x", "recipient": "0xf39Fd6e51aad88F6F4ce6aB8827279cffFb92266", "kind": "erc20", "token": "0xdAC17F958D2ee523a2206206994597C13D831ec7" }),
                serde_json::json!({ "safe": "demo", "label": "x", "recipient": "0xf39Fd6e51aad88F6F4ce6aB8827279cffFb92266", "kind": "erc20", "token": "0xdAC17F958D2ee523a2206206994597C13D831ec7", "bogus": 1 }),
            ),
            // The search needs no Safe but reads a live market feed, so both legs are
            // network-free refusals: an invalid DEX name, and an input-shape error.
            ConsoleAction::SearchPerpMarkets => (
                serde_json::json!({ "dex": "not a dex!" }),
                serde_json::json!({ "bogus": 1 }),
            ),
            ConsoleAction::RemoveOwnerTarget => (
                serde_json::json!({ "safe": "demo", "label": "never-added" }),
                serde_json::json!({ "safe": "demo" }),
            ),
            // Both legs are refusals: a keystore write is not idempotent (the route
            // would create, then the wire would refuse to clobber), so the first leg
            // is an unknown role, refused word-identically, and the second an
            // input-shape error. The success path is the tool's own test.
            ConsoleAction::CreateKeystore => (
                serde_json::json!({ "role": "no-such-role" }),
                serde_json::json!({ "role": "operator", "bogus": 1 }),
            ),
            // The interview (no answers) is pure and deterministic; a partial answer
            // set is refused before any write. The proposal leg is a write and is
            // proven byte-identical across surfaces by its own test below.
            ConsoleAction::ProposeMandate => (
                serde_json::json!({}),
                serde_json::json!({ "answers": { "global.caps.per_tx": "1" } }),
            ),
            // Offline (dead RPC, no signer, no recorded inputs) both legs refuse: the
            // first for a configured chain with no recorded inputs, the second for an
            // unconfigured chain. A run that signs and broadcasts has no offline
            // "ok" leg; its success path is the fork rehearsal.
            ConsoleAction::RunQuickSetup => (
                serde_json::json!({ "chain": "mainnet" }),
                serde_json::json!({ "chain": "nowhere" }),
            ),
            // The batch for the fixture's demo safe. Offline, the module's wait
            // between actions cannot be read, so it refuses plainly on both
            // surfaces; the refusal leg is an unknown safe.
            ConsoleAction::OnboardingBatch => (
                serde_json::json!({ "safe": "demo" }),
                serde_json::json!({ "safe": "no-such-safe" }),
            ),
            // Both legs are refusals, deterministic and network-free: the fixture has
            // no reviewed batch, which is resolved first (before the signer, the
            // chain, the tx-service, the delegate list); the second leg is an unknown
            // safe. The signed/proposed path is the fork rehearsal.
            ConsoleAction::ProposeBatch => (
                serde_json::json!({ "safe": "demo" }),
                serde_json::json!({ "safe": "no-such-safe" }),
            ),
            // The approval is of Orbit's own propose-only key, created offline, so the
            // staged Safe answers; an unknown safe refuses.
            ConsoleAction::PresentProposer => (
                serde_json::json!({ "safe": "demo" }),
                serde_json::json!({ "safe": "no-such-safe" }),
            ),
            // An unknown presentation, then a malformed argument.
            ConsoleAction::SubmitProposer => (
                serde_json::json!({ "presentation_id": "show_unknown", "signature": "0x00" }),
                serde_json::json!({ "presentation_id": "show_unknown", "bogus": 1 }),
            ),
            // Status answers for the staged mainnet Safe; the HyperEVM-only tools
            // refuse it, identically on both surfaces.
            ConsoleAction::HlSignerStatus | ConsoleAction::HlAccountSettings => (
                serde_json::json!({"safe":"demo","expected_safe":"0x0000000000000000000000000000000000000001","expected_chain_id":1}),
                serde_json::json!({"safe":"no-such-safe","expected_safe":"0x0000000000000000000000000000000000000001","expected_chain_id":1}),
            ),
            ConsoleAction::HlSignerPrepare | ConsoleAction::HlAccountPresent => (
                serde_json::json!({"safe":"demo","expected_safe":"0x0000000000000000000000000000000000000001","expected_chain_id":1,"wallets":[],"action":{}}),
                serde_json::json!({"safe":"no-such-safe","bogus":1}),
            ),
            ConsoleAction::HlAccountSubmit => (
                serde_json::json!({ "presentation_id": "show_unknown", "signature": "0x00" }),
                serde_json::json!({ "presentation_id": "show_unknown", "bogus": 1 }),
            ),
            // The setup batch signed on the page. The staged Safe has no batch to
            // present; an unknown presentation refuses.
            ConsoleAction::PresentBatch => (
                serde_json::json!({ "safe": "demo" }),
                serde_json::json!({ "safe": "no-such-safe" }),
            ),
            ConsoleAction::SubmitBatchSignature => (
                serde_json::json!({ "presentation_id": "show_unknown", "signature": "0x00" }),
                serde_json::json!({ "presentation_id": "show_unknown", "bogus": 1 }),
            ),
            ConsoleAction::ProposeReviewedBatch => (
                serde_json::json!({ "safe": "demo", "safe_tx_hash": format!("0x{}", "09".repeat(32)) }),
                serde_json::json!({ "safe": "no-such-safe", "safe_tx_hash": format!("0x{}", "09".repeat(32)) }),
            ),
            // This fixture configures no billing service and holds no Dialectic key
            // for the demo Safe, so nothing reaches a network. The success-shaped leg
            // is a well-formed call for the staged Safe; the refusal leg an unknown
            // Safe (or a tier that isn't a plan).
            ConsoleAction::StartCheckout => (
                serde_json::json!({ "safe": "demo", "tier": "pro" }),
                serde_json::json!({ "safe": "demo", "tier": "not-a-tier" }),
            ),
            ConsoleAction::ChangeCountry => (
                serde_json::json!({ "safe": "demo", "country": "AT", "user_reply": "I moved to Austria" }),
                serde_json::json!({ "safe": "no-such-safe", "country": "AT", "user_reply": "I moved to Austria" }),
            ),
            ConsoleAction::GetReceipt => (
                serde_json::json!({ "safe": "demo", "tx_hash": format!("0x{}", "09".repeat(32)) }),
                serde_json::json!({ "safe": "no-such-safe", "tx_hash": format!("0x{}", "09".repeat(32)) }),
            ),
            ConsoleAction::RequestInvoice => (
                serde_json::json!({ "safe": "demo", "tx_hash": format!("0x{}", "09".repeat(32)), "name": "A Person", "postal_address": "1 Street, Town" }),
                serde_json::json!({ "safe": "no-such-safe", "tx_hash": format!("0x{}", "09".repeat(32)), "name": "A Person", "postal_address": "1 Street, Town" }),
            ),
        };
        // The one write with no idempotent success input (see its arm).
        let first_leg_answers = !matches!(
            row.action,
            ConsoleAction::HealthCheck
                | ConsoleAction::AcknowledgeRecovery
                | ConsoleAction::RefreshBridgeOperation
                | ConsoleAction::PrepareCoreHypeTopUp
                | ConsoleAction::AddNetworkGasCheck
                | ConsoleAction::GetPortfolio
                | ConsoleAction::GetBalances
                | ConsoleAction::ProtectionPlan
                | ConsoleAction::EnableGuardianProtection
                | ConsoleAction::PrepareOperatorGuardianFunding
                | ConsoleAction::OperatorGuardianFundingStatus
                | ConsoleAction::ExecuteOperatorGuardianFunding
                | ConsoleAction::SetupFundingBalances
            | ConsoleAction::SetupBridgeEligibility
                | ConsoleAction::SubscriptionApproval
            | ConsoleAction::PrepareSubscriptionApproval
            | ConsoleAction::ExecuteSubscriptionApproval
                | ConsoleAction::UpdateCheckoutDraft
            | ConsoleAction::CheckoutStatus
            | ConsoleAction::CheckoutExport
            | ConsoleAction::PrepareCheckout
            | ConsoleAction::FinalizeCheckout
            | ConsoleAction::RereviewCheckoutSubscription
            | ConsoleAction::CloseCheckout
            | ConsoleAction::CheckoutProposal
            | ConsoleAction::ProposeCheckout
            | ConsoleAction::ReplaceCheckoutReview
                | ConsoleAction::ReviewedBatchStatus
                | ConsoleAction::ProposeOwnerChange
            | ConsoleAction::SimulateReviewedSetup
                | ConsoleAction::WatchdogSettings
                | ConsoleAction::ApplyWatchdogSettings
                | ConsoleAction::RestartWatchdog
                | ConsoleAction::PrepareWatchdog
                | ConsoleAction::ComposeRoot
                | ConsoleAction::FinalizeRoot
                | ConsoleAction::SelectSetupPackages
                | ConsoleAction::DiscardSetupBatch
                | ConsoleAction::FirstAction
                // Legacy mutation args lack the mandatory configured-Safe guards;
                // exercise matching refusals. Guarded success is covered in feature_scope.
                | ConsoleAction::SaveGasTopUp
                | ConsoleAction::SkipGasTopUp
                | ConsoleAction::SaveAllowlist
                | ConsoleAction::SkipAllowlist
                | ConsoleAction::SearchPerpMarkets
                | ConsoleAction::SavePerpMarkets
                | ConsoleAction::SkipPerpMarkets
                | ConsoleAction::AddOwnerTarget
                | ConsoleAction::CreateKeystore
                | ConsoleAction::RemovePackage
                | ConsoleAction::RunQuickSetup
                | ConsoleAction::ProposeBatch
                | ConsoleAction::ProposeReviewedBatch
                | ConsoleAction::SubmitProposer
                | ConsoleAction::PresentBatch
                | ConsoleAction::SubmitBatchSignature
                | ConsoleAction::GetFundingPlan
                | ConsoleAction::RunFundingPlan
                | ConsoleAction::Plans
                | ConsoleAction::HlAccountSettings
                | ConsoleAction::HlSignerPrepare
                | ConsoleAction::HlAccountPresent
                | ConsoleAction::RecordRpcProfile
                | ConsoleAction::RecordInputs
                | ConsoleAction::CheckNow
                | ConsoleAction::ConfirmSubscription
                | ConsoleAction::SubscriptionQuote
                | ConsoleAction::OwnerExportSetup
                | ConsoleAction::SafeServiceSetup
                // No add-a-network setup exists in the fixture: both legs refuse.
                | ConsoleAction::SetAsideAddChain
                // Offline, the wait cannot be read: a plain refusal.
                | ConsoleAction::OnboardingBatch
                // The fixture's only Safe is on Ethereum and plans are paid on Base, so
                // the payer check refuses before any billing or chain read, word for
                // word on both surfaces. start_checkout isn't here: its Terms check
                // comes first and answers `terms_needed` on both surfaces.
                | ConsoleAction::ChangeCountry
                | ConsoleAction::GetReceipt
                | ConsoleAction::RequestInvoice
        );
        v.push(Fixture {
            action: row.action,
            input: ok,
            expect_ok: first_leg_answers,
        });
        v.push(Fixture {
            action: row.action,
            input: refused,
            expect_ok: false,
        });
    }
    v
}

/// The route and the MCP wire answer every fixture identically: the JSON on
/// success, the exact message on refusal. Nothing is stripped or normalised.
#[tokio::test(flavor = "multi_thread")]
async fn the_route_and_the_mcp_wire_answer_every_fixture_identically() {
    let dir = tempfile::tempdir().unwrap();
    let settings = offline_settings(dir.path());
    let service = Service::new_cli(settings.clone()).await.unwrap();
    let port = owner::spawn(owner::Substrate::Orbit(service), 0)
        .await
        .unwrap();
    let token = std::fs::read_to_string(dir.path().join("owner-token")).unwrap();
    let client = reqwest::Client::new();
    let mut compared = 0;
    for f in fixtures() {
        let row = f.action.row();
        let r = client
            .post(format!("http://127.0.0.1:{port}/api/console/{}", row.name))
            .bearer_auth(token.trim())
            .json(&f.input)
            .send()
            .await
            .unwrap();
        let route_status = r.status().as_u16();
        let route_body: serde_json::Value = r.json().await.unwrap();
        let wire = orbit_mcp::cli::call_tool(settings.clone(), row.mcp_tool, f.input.clone()).await;
        assert_eq!(
            wire.is_ok(),
            f.expect_ok,
            "{}: fixture {} was meant to be {} by the wire, got {:?}",
            row.name,
            f.input,
            if f.expect_ok { "answered" } else { "refused" },
            wire
        );
        match wire {
            Ok(mut wire_json) => {
                let mut route_body = route_body;
                // Separate live observations have distinct timestamps. Validate
                // both timestamps, then compare every billing field exactly.
                if row.action == ConsoleAction::BillingStatus {
                    for value in [&mut route_body, &mut wire_json] {
                        let observed = value
                            .as_object_mut()
                            .unwrap()
                            .remove("observed_at")
                            .unwrap();
                        let instant =
                            chrono::DateTime::parse_from_rfc3339(observed.as_str().unwrap())
                                .unwrap();
                        assert!(
                            (chrono::Utc::now() - instant.with_timezone(&chrono::Utc))
                                .num_seconds()
                                .abs()
                                < 120
                        );
                    }
                }
                assert_eq!(
                    route_status, 200,
                    "{}: the wire answered but the route refused ({route_status}): {route_body}",
                    row.name
                );
                assert_eq!(
                    route_body, wire_json,
                    "{}: console != MCP wire for input {}",
                    row.name, f.input
                );
            }
            Err(wire_msg) => {
                assert_ne!(
                    route_status, 200,
                    "{}: the wire refused (`{wire_msg}`) but the route answered 200: {route_body}",
                    row.name
                );
                assert_eq!(
                    route_body["error"].as_str().unwrap_or_default(),
                    wire_msg,
                    "{}: the two surfaces refuse with different words for input {}",
                    row.name,
                    f.input
                );
            }
        }
        compared += 1;
    }
    // Every action was compared on both legs; a fixture table that silently
    // shrank would otherwise read as green.
    assert_eq!(compared, CONSOLE_ACTIONS.len() * 2);
}

/// A five-question profile: one full input for both surfaces.
fn profile_input() -> serde_json::Value {
    serde_json::json!({
        "profile": {
            "intent": "yield",
            "allow_debt": false,
            "assets": ["USDC"],
            "intended_deposit": "100000",
            "risk": "balanced"
        }
    })
}

/// The proposal a console submit produces is byte-identical to the one the MCP
/// wire produces for the same input (the stored `mandate_toml` and the
/// `message_to_sign` the owner signs), and 20 runs through one surface yield the
/// same bytes. Ids and timestamps are the only fields allowed to differ.
#[tokio::test(flavor = "multi_thread")]
async fn a_console_proposal_is_byte_identical_to_the_wires_and_stable_over_twenty_runs() {
    let dir = tempfile::tempdir().unwrap();
    let settings = offline_settings(dir.path());
    let service = Service::new_cli(settings.clone()).await.unwrap();
    let port = owner::spawn(owner::Substrate::Orbit(service.clone()), 0)
        .await
        .unwrap();
    let token = std::fs::read_to_string(dir.path().join("owner-token")).unwrap();
    let client = reqwest::Client::new();

    // (a) route vs wire, same input.
    let r = client
        .post(format!(
            "http://127.0.0.1:{port}/api/console/propose_global_mandate"
        ))
        .bearer_auth(token.trim())
        .json(&profile_input())
        .send()
        .await
        .unwrap();
    assert_eq!(r.status().as_u16(), 200, "{}", r.text().await.unwrap());
    let route: serde_json::Value = r.json().await.unwrap();
    let wire =
        orbit_mcp::cli::call_tool(settings.clone(), "propose_global_mandate", profile_input())
            .await
            .expect("the wire proposes");
    assert_eq!(route["stage"], "proposed");
    assert_eq!(route["proposed_version"], wire["proposed_version"]);
    assert_eq!(route["owner_values"], wire["owner_values"]);
    assert_eq!(
        route["message_to_sign"], wire["message_to_sign"],
        "the owner would sign different bytes depending on the surface"
    );
    let stored = |id: &str| -> String {
        // The SAME sqlite file both Services opened.
        let store =
            orbit_mcp::indexer::IndexerStore::open(&settings.mcp.position_index_db).unwrap();
        store
            .get_proposal(id)
            .unwrap()
            .expect("stored")
            .mandate_toml
    };
    let a = stored(route["proposal_id"].as_str().unwrap());
    let b = stored(wire["proposal_id"].as_str().unwrap());
    assert_eq!(a, b, "stored mandate_toml differs between surfaces");
    assert_ne!(
        route["proposal_id"], wire["proposal_id"],
        "distinct proposals, same bytes"
    );

    // (b) twenty runs through the wire: same bytes every time.
    let mut bodies = std::collections::BTreeSet::new();
    let mut messages = std::collections::BTreeSet::new();
    for _ in 0..20 {
        let v =
            orbit_mcp::cli::call_tool(settings.clone(), "propose_global_mandate", profile_input())
                .await
                .unwrap();
        bodies.insert(stored(v["proposal_id"].as_str().unwrap()));
        messages.insert(v["message_to_sign"].as_str().unwrap().to_string());
    }
    assert_eq!(bodies.len(), 1, "mandate_toml varied across runs");
    assert_eq!(messages.len(), 1, "message_to_sign varied across runs");
    assert!(bodies.contains(&a));
}

#[tokio::test(flavor = "multi_thread")]
async fn cached_portfolio_and_balances_match_mcp_and_require_owner_token() {
    let dir = tempfile::tempdir().unwrap();
    let settings = offline_settings(dir.path());
    let row = orbit_mcp::indexer::SnapshotRow {
        machine: "demo".into(),
        block: 42,
        // Both surfaces clamp future timestamps to age zero, avoiding a
        // clock-boundary flake while comparing identical cached facts.
        ts_unix: chrono::Utc::now().timestamp() + 3600,
        nav: "2.000000".into(),
        nav_currency: "USDC".into(),
        nav_decimals: Some(6),
        positions_json: "[]".into(),
        warnings_json: "[]".into(),
        guardrails_json: r#"{"operating_mode":"WALLED","paused":false,"suspended":false,
            "max_swap_loss_bps":50,"max_pos_increase_loss_bps":50,
            "max_pos_decrease_loss_bps":50,"instr_cooldown_s":null,
            "root":"0x00","root_matches_local_rootfile":false}"#
            .into(),
        balances_json: r#"[{"address":"0x0000000000000000000000000000000000000003",
            "symbol":"USDC","decimals":6,"raw":"2000000","amount":"2.000000",
            "value":"2.000000"}]"#
            .into(),
    };
    {
        let store = orbit_mcp::indexer::IndexerStore::open(&dir.path().join("t.db")).unwrap();
        store.insert_snapshot(&row).unwrap();
    }
    let service = Service::new_cli(settings.clone()).await.unwrap();
    let port = owner::spawn(owner::Substrate::Orbit(service), 0)
        .await
        .unwrap();
    let token = std::fs::read_to_string(dir.path().join("owner-token")).unwrap();
    let client = reqwest::Client::new();
    for name in ["get_portfolio", "get_balances"] {
        let url = format!("http://127.0.0.1:{port}/api/console/{name}");
        let input = serde_json::json!({"safe":"demo"});
        let refused = client.post(&url).json(&input).send().await.unwrap();
        assert!(!refused.status().is_success());
        let reply = client
            .post(&url)
            .bearer_auth(token.trim())
            .json(&input)
            .send()
            .await
            .unwrap();
        assert!(reply.status().is_success());
        let body: serde_json::Value = reply.json().await.unwrap();
        let wire = orbit_mcp::cli::call_tool(settings.clone(), name, input)
            .await
            .unwrap();
        assert_eq!(body, wire, "{name}: cached console and MCP differ");
        if name == "get_portfolio" {
            assert_eq!(body["idle_balances"][0]["value"], "2.000000");
            assert_eq!(body["idle_balances"][0]["quantity_unit"], "USDC");
        } else {
            assert_eq!(body["balances"][0]["value"], "2.000000");
            assert_eq!(body["accounting_currency"], "USDC");
        }
    }
}

#[tokio::test]
async fn bridge_refresh_success_matches_native_wire_and_http_with_exact_review() {
    use alloy::primitives::keccak256;
    use orbit_mcp::indexer::store::OperationRow;
    use serde_json::{Value, json};
    let dir = tempfile::tempdir().unwrap();
    let settings = offline_settings(dir.path());
    let service = Service::new_cli(settings.clone()).await.unwrap();
    let store = service.pipeline_snapshot().indexer.clone();
    let cfg = settings.machines["demo"].clone();
    let diagnostic = "RPC unavailable https://rpc.example/v2/syntheticCredential1234567890";
    let op = OperationRow {id:"bridge-wire".into(),machine:"demo".into(),kind:"bridge".into(),status:"pending".into(),reason_code:None,reason:Some(diagnostic.into()),remediation:Some(diagnostic.into()),tx_hash:None,created_unix:1,updated_unix:1,detail_json:json!({"bridge":"cctp_v2","bridge_id":3,"source_chain":cfg.chain,"dest_chain":"base","dest_chain_id":8453,"input_token":cfg.safe,"output_token":cfg.safe,"input_amount":"50","min_output_amount":"50","output_amount":"50","recipient":cfg.safe,"sent_unix":1,"state":"sent","reason":diagnostic}).to_string()};
    store.lock().unwrap().record_operation(&op).unwrap();
    let port = owner::spawn(owner::Substrate::Orbit(service), 0)
        .await
        .unwrap();
    let token = std::fs::read_to_string(dir.path().join("owner-token")).unwrap();
    let list = orbit_mcp::cli::call_tool(settings.clone(), "list_operations", json!({"since":"0"}))
        .await
        .unwrap();
    assert!(!list.to_string().contains("syntheticCredential"));
    // The private host is not shown either.
    assert!(!list.to_string().contains("rpc.example"));
    let args = list["operations"][0]["bridge_refresh"].clone();
    let mut http: Value = reqwest::Client::new()
        .post(format!(
            "http://127.0.0.1:{port}/api/console/refresh_bridge_operation"
        ))
        .bearer_auth(token.trim())
        .json(&args)
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    let http_row = store
        .lock()
        .unwrap()
        .get_operation(&op.id)
        .unwrap()
        .unwrap();
    store.lock().unwrap().record_operation(&op).unwrap();
    let mut native = orbit_mcp::cli::call_tool(settings.clone(), "refresh_bridge_operation", args)
        .await
        .unwrap();
    let native_row = store
        .lock()
        .unwrap()
        .get_operation(&op.id)
        .unwrap()
        .unwrap();
    for (response, row) in [(&mut http, http_row), (&mut native, native_row)] {
        assert_eq!(response["network_action"], "read_only");
        assert_eq!(response["outcome"], "updated");
        assert_eq!(response["operation"]["status"], "pending");
        assert_eq!(response["operation"]["id"], op.id);
        assert!(!response.to_string().contains("syntheticCredential"));
        for (key, value) in serde_json::to_value(&row).unwrap().as_object().unwrap() {
            if matches!(key.as_str(), "reason" | "remediation") {
                let expected = value.as_str().map(orbit_mcp::redact::url);
                assert_eq!(response["operation"][key], json!(expected));
            } else {
                assert_eq!(&response["operation"][key], value);
            }
        }
        // The review binds the row's meaning (status, hashes and settlement
        // facts), not the bookkeeping the resolver re-saves.
        let d: orbit_mcp::bridges::PendingBridge = serde_json::from_str(&row.detail_json).unwrap();
        let semantic = json!({
            "id": row.id, "machine": row.machine, "kind": row.kind, "status": row.status, "tx_hash": row.tx_hash,
            "state": d.state, "source_tx": d.source_tx, "sent_block": d.sent_block, "deposit_id": d.deposit_id,
            "attestation_status": d.attestation_status, "claim_tx": d.claim_tx, "received_tx": d.received_tx,
            "received_amount": d.received_amount, "chain": cfg.chain, "safe": cfg.safe, "module": cfg.module,
        });
        let revision = keccak256(serde_json::to_vec(&semantic).unwrap());
        assert_eq!(
            response["operation"]["bridge_refresh"]["expected_revision"],
            json!(revision)
        );
        assert!((chrono::Utc::now().timestamp() - row.updated_unix).abs() < 30);
        // Two real calls can cross a second boundary. Validate each observed
        // timestamp/digest above, then compare every other response byte.
        response["operation"]
            .as_object_mut()
            .unwrap()
            .remove("updated_unix");
        response["operation"]["bridge_refresh"]
            .as_object_mut()
            .unwrap()
            .remove("expected_revision");
    }
    assert_eq!(http, native);
}

#[tokio::test]
async fn http_chat_schema_discovery_and_health_are_authenticated_and_generated() {
    let dir = tempfile::tempdir().unwrap();
    let service = Service::new_cli(offline_settings(dir.path()))
        .await
        .unwrap();
    let port = owner::spawn(owner::Substrate::Orbit(service), 0)
        .await
        .unwrap();
    let token = std::fs::read_to_string(dir.path().join("owner-token")).unwrap();
    let client = reqwest::Client::new();
    let base = format!("http://127.0.0.1:{port}/api/console");
    let denied = client
        .get(format!("{base}/create_operator_keystore"))
        .send()
        .await
        .unwrap();
    assert_eq!(denied.status(), 401);
    assert_eq!(denied.headers()["cache-control"], "no-store");
    for row in CONSOLE_ACTIONS {
        let response = client
            .get(format!("{base}/{}", row.name))
            .bearer_auth(token.trim())
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), 200);
        assert_eq!(response.headers()["cache-control"], "no-store");
        let mut actual: serde_json::Value = response.json().await.unwrap();
        if row.action == ConsoleAction::CreateKeystore {
            assert!(
                actual["console_response_handling"]
                    .as_str()
                    .unwrap()
                    .contains("paired passphrases")
            );
            actual
                .as_object_mut()
                .unwrap()
                .remove("console_response_handling");
        }
        let expected =
            serde_json::to_value(Service::tool_descriptor(row.mcp_tool).unwrap()).unwrap();
        assert_eq!(actual, expected, "{} schema drift", row.name);
    }
    assert!(
        !dir.path().join("keystore").exists(),
        "GET must not provision keys"
    );
    let unknown = client
        .get(format!("{base}/unknown"))
        .bearer_auth(token.trim())
        .send()
        .await
        .unwrap();
    assert_eq!(unknown.status(), 404);
    let body: serde_json::Value = unknown.json().await.unwrap();
    assert!(
        body["actions"]
            .as_array()
            .unwrap()
            .contains(&serde_json::json!("acknowledge_recovery_backup"))
    );
    let health = client
        .post(format!("{base}/health_check"))
        .bearer_auth(token.trim())
        .json(&serde_json::json!({}))
        .send()
        .await
        .unwrap();
    assert_eq!(health.status(), 200);
    let body: serde_json::Value = health.json().await.unwrap();
    assert!(body.get("version").is_some());
}

#[tokio::test]
async fn http_chat_recovery_ack_preserves_code_attestation_and_stale_refusals() {
    let dir = tempfile::Builder::new()
        .tempdir_in(std::env::temp_dir().canonicalize().unwrap())
        .unwrap();
    let settings = offline_settings(dir.path());
    let service = Service::new_cli(settings).await.unwrap();
    let port = owner::spawn(owner::Substrate::Orbit(service), 0)
        .await
        .unwrap();
    let token = std::fs::read_to_string(dir.path().join("owner-token")).unwrap();
    let config = dir.path().join("test-recovery-config.toml");
    std::fs::write(&config, "[mcp]\n").unwrap();
    // Disposable fixture keys only; the test never prints backup bytes.
    for role in ["operator", "guardian"] {
        orbit_mcp::keystore_wizard::provision(
            &dir.path().join("keystore"),
            orbit_mcp::keystore_wizard::parse_role(Some(role)).unwrap(),
            None,
            &config,
            1,
        )
        .unwrap();
    }
    let export_code = |name: &str| {
        let path = dir.path().join(name);
        orbit_mcp::recovery::export_private(dir.path(), None, &path).unwrap();
        let file: serde_json::Value =
            serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
        file["acknowledgement_code"].as_str().unwrap().to_owned()
    };
    let old = export_code("first.json");
    let code = export_code("second.json");
    let client = reqwest::Client::new();
    let url = format!("http://127.0.0.1:{port}/api/console/acknowledge_recovery_backup");
    for (candidate, saved, expected) in [
        ("wrong-code", true, 400),
        (old.as_str(), true, 400),
        (code.as_str(), false, 400),
        (code.as_str(), true, 200),
    ] {
        let response = client
            .post(&url)
            .bearer_auth(token.trim())
            .json(&serde_json::json!({"acknowledgement_code":candidate,"saved_by_user":saved}))
            .send()
            .await
            .unwrap();
        assert_eq!(response.status().as_u16(), expected);
        assert_eq!(response.headers()["cache-control"], "no-store");
        let body = response.text().await.unwrap();
        assert!(!body.contains(&code));
        assert!(!body.contains("passphrase"));
        assert_eq!(
            orbit_mcp::recovery::status(dir.path())["saved_by_user"],
            expected == 200
        );
    }
}

/// Each family's canonical shape and its older shape, on the route and on the
/// MCP wire. Both surfaces answer each form identically; the older form is
/// refused (`identity_shape_removed`), the canonical never is.
#[tokio::test(flavor = "multi_thread")]
async fn the_older_identity_shapes_are_refused_alike_on_both_surfaces() {
    let dir = tempfile::tempdir().unwrap();
    let settings = offline_settings(dir.path());
    let service = Service::new_cli(settings.clone()).await.unwrap();
    let port = owner::spawn(owner::Substrate::Orbit(service), 0)
        .await
        .unwrap();
    let token = std::fs::read_to_string(dir.path().join("owner-token")).unwrap();
    let client = reqwest::Client::new();
    let demo = "0x0000000000000000000000000000000000000001";
    let module = "0x0000000000000000000000000000000000000002";
    let id = || serde_json::json!({"safe":"demo","expected_safe":demo,"expected_chain_id":1});
    let zero = format!("0x{}", "00".repeat(32));
    // (action, older shape, canonical shape)
    let cases = [
        (
            ConsoleAction::AcquireCredential,
            serde_json::json!({"identity": id(), "revision": zero}),
            serde_json::json!({"safe":"demo","revision": zero}),
        ),
        (
            ConsoleAction::EnableGuardianProtection,
            serde_json::json!({"identity": id(), "revision": zero}),
            serde_json::json!({"safe":"demo","revision": zero}),
        ),
        (
            ConsoleAction::OperatorGuardianFundingStatus,
            serde_json::json!({"identity": id(), "plan_id": zero}),
            serde_json::json!({"safe":"demo","plan_id": zero}),
        ),
        (
            ConsoleAction::ExecuteOperatorGuardianFunding,
            serde_json::json!({"identity": id(), "plan_id": zero}),
            serde_json::json!({"safe":"demo","plan_id": zero}),
        ),
        (
            ConsoleAction::CheckoutReview,
            serde_json::json!({"scope":{"safe":"demo","expected_safe":demo,"expected_chain_id":1,"module":module}}),
            serde_json::json!({"safe":"demo"}),
        ),
        (
            ConsoleAction::CheckoutStatus,
            serde_json::json!({"scope":{"safe":"demo","expected_safe":demo,"expected_chain_id":1,"module":module}}),
            serde_json::json!({"safe":"demo","expected_module":module}),
        ),
        (
            ConsoleAction::SubscriptionApproval,
            serde_json::json!({"scope":{"safe":"demo","expected_safe":demo,"expected_chain_id":1,"module":module},"review_id":zero}),
            serde_json::json!({"safe":"demo","review_id":zero}),
        ),
        (
            ConsoleAction::CheckoutDraft,
            serde_json::json!({"safe":"demo","expected_safe":demo,"expected_chain_id":1,"module":module}),
            serde_json::json!({"safe":"demo"}),
        ),
        (
            ConsoleAction::AddChainContext,
            serde_json::json!({"source_safe":"demo","expected_source_safe":demo,"expected_source_chain_id":1,"destination_chain":"base","return_to":"manage_networks"}),
            serde_json::json!({"source_safe":"demo","chain":"base"}),
        ),
        (
            ConsoleAction::SetAsideAddChain,
            serde_json::json!({"safe":"demo","chain":"base"}),
            serde_json::json!({"source_safe":"demo","chain":"base"}),
        ),
        (
            ConsoleAction::SetupBridgeEligibility,
            serde_json::json!({"source": id(), "destination": id()}),
            serde_json::json!({"source_safe":"demo","safe":"demo"}),
        ),
        (
            ConsoleAction::SelectSetupPackages,
            serde_json::json!({"chain":"mainnet","package_ids":["dialectic/starter-kit"],
                "setup_scope":{"destination_safe":"demo","expected_destination_safe":demo,"expected_destination_chain_id":1}}),
            serde_json::json!({"chain":"mainnet","package_ids":["dialectic/starter-kit"],"safe":"demo"}),
        ),
    ];
    // One surface's answer: Ok(json) or Err(message, data).
    type Answer = Result<serde_json::Value, (String, serde_json::Value)>;
    for (action, older, canonical) in cases {
        let row = action.row();
        let mut answers: Vec<(Answer, Answer)> = Vec::new();
        for input in [&older, &canonical] {
            let r = client
                .post(format!("http://127.0.0.1:{port}/api/console/{}", row.name))
                .bearer_auth(token.trim())
                .json(input)
                .send()
                .await
                .unwrap();
            let status = r.status().as_u16();
            let body: serde_json::Value = r.json().await.unwrap();
            let route: Answer = if status == 200 {
                Ok(body)
            } else {
                Err((
                    body["error"].as_str().unwrap().to_string(),
                    body["data"].clone(),
                ))
            };
            let wire: Answer =
                orbit_mcp::cli::call_tool(settings.clone(), row.mcp_tool, input.clone())
                    .await
                    .map_err(|m| (m, serde_json::Value::Null));
            match (&route, &wire) {
                (Ok(a), Ok(b)) => assert_eq!(a, b, "{}: console != wire for {input}", row.name),
                (Err((a, _)), Err((b, _))) => {
                    assert_eq!(a, b, "{}: different words for {input}", row.name)
                }
                _ => panic!("{}: {route:?} vs {wire:?} for {input}", row.name),
            }
            answers.push((route, wire));
        }
        // The older form is refused on both surfaces, in the same words, with the
        // call in the one shape; the canonical form never is.
        let (old, new) = (&answers[0].0, &answers[1].0);
        match old {
            Err((message, data)) => {
                assert!(
                    message.starts_with("Nothing was done"),
                    "{}: {message}",
                    row.name
                );
                assert_eq!(
                    data["code"], "identity_shape_removed",
                    "{}: {data}",
                    row.name
                );
                assert_eq!(data["removed_in"], "0.1.5", "{}", row.name);
                assert!(data["use_instead"].is_object(), "{}: {data}", row.name);
            }
            Ok(v) => panic!("{}: the older form was answered: {v}", row.name),
        }
        if let Err((_, data)) = new {
            assert_ne!(data["code"], "identity_shape_removed", "{}", row.name);
        }
    }
}

/// A call that names no Safe and misses another field is answered with every
/// gap at once, in the same words on both surfaces.
#[tokio::test(flavor = "multi_thread")]
async fn an_empty_identity_call_names_every_gap_on_both_surfaces() {
    let dir = tempfile::tempdir().unwrap();
    let settings = offline_settings(dir.path());
    let service = Service::new_cli(settings.clone()).await.unwrap();
    let port = owner::spawn(owner::Substrate::Orbit(service), 0)
        .await
        .unwrap();
    let token = std::fs::read_to_string(dir.path().join("owner-token")).unwrap();
    let client = reqwest::Client::new();
    // acquire_credential mints a free key and its `revision` is optional
    // (ignored), so the only gap it can name is the Safe.
    for (action, other) in [
        (ConsoleAction::AcquireCredential, None),
        (ConsoleAction::EnableGuardianProtection, Some("`revision`")),
        (ConsoleAction::SubscriptionApproval, Some("`review_id`")),
    ] {
        let row = action.row();
        let r = client
            .post(format!("http://127.0.0.1:{port}/api/console/{}", row.name))
            .bearer_auth(token.trim())
            .json(&serde_json::json!({}))
            .send()
            .await
            .unwrap();
        assert_ne!(r.status().as_u16(), 200, "{}", row.name);
        let body: serde_json::Value = r.json().await.unwrap();
        let route = body["error"].as_str().unwrap().to_string();
        let wire = orbit_mcp::cli::call_tool(settings.clone(), row.mcp_tool, serde_json::json!({}))
            .await
            .unwrap_err();
        assert_eq!(
            route, wire,
            "{}: the surfaces name different gaps",
            row.name
        );
        assert!(
            route.contains("`safe`") && other.is_none_or(|o| route.contains(o)),
            "{}: {route}",
            row.name
        );
    }
}

/// A batch against a network that never answers must end, plainly and quickly.
/// Offline, the first read fails and refuses (for a wallet this install has no module record
/// of, whether its module is switched on); were it to reach simulation, the fork deadline
/// answers "NOT verified".
#[tokio::test(flavor = "multi_thread")]
async fn a_batch_simulated_against_a_silent_network_ends_plainly() {
    let dir = tempfile::tempdir().unwrap();
    let settings = offline_settings(dir.path());
    orbit_mcp::cli::call_tool(
        settings.clone(),
        "install_package",
        serde_json::json!({ "safe": "demo", "package_id": "dialectic/starter-kit" }),
    )
    .await
    .unwrap();
    let started = std::time::Instant::now();
    let answer = tokio::time::timeout(
        std::time::Duration::from_secs(120),
        orbit_mcp::cli::call_tool(
            settings,
            "generate_onboarding_batch",
            serde_json::json!({"safe":"demo","bridge_loss_cap_bps":{"1":50}}),
        ),
    )
    .await
    .expect("batch generation must not wait on a silent network");
    match answer {
        Err(e) => assert!(
            e.starts_with(
                "Orbit couldn't check this wallet's planned module just now, so setup wasn't prepared again; try again in a moment"
            ),
            "{e}"
        ),
        Ok(v) => assert!(
            v["sim"]
                .as_str()
                .is_some_and(|s| s.starts_with("NOT verified")),
            "{v}"
        ),
    }
    assert!(started.elapsed() < std::time::Duration::from_secs(120));
}
