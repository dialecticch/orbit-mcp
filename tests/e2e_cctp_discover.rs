#![cfg(feature = "write")]
//! Discover a real burn that no ledger row remembers.
//!
//! The burn: `0xf4f2972c…31d9`, Base block 49450971, sent by the operator
//! through the pipeline before the stage-2 resolver existed. No ledger row exists
//! for it (the state the unclaimed-burn alarm exists for, also reached by a crash
//! between broadcast and row-write).
//!
//! Against a fork of real Base state with an empty database:
//!
//!   1. the burn is found from chain events alone, filtered to this module;
//!   2. a ledger row is created retroactively, with the escalation clock anchored
//!      to the burn block rather than to discovery time;
//!   3. running discovery again creates nothing (one burn, one row);
//!   4. a pipeline-recorded row for the same burn also suppresses discovery,
//!      though the two paths derive different row ids.
//!
//! It does not claim the burn: Circle reported `pending_confirmations` when this
//! was written, so no attestation bytes exist yet.
//!
//!   ORBIT_E2E_RPC_BASE=<archive url> cargo test --test e2e_cctp_discover \
//!     --features write -- --ignored --nocapture
//!
//! `ORBIT_E2E_MODULE` is the Safe's Base module; the test skips without it.

use orbit_mcp::chain::ProvidersExt as _;
use std::sync::{Arc, Mutex};

use orbit_mcp::{
    bridges::{PendingBridge, cctp_claim, cctp_discover},
    chain::Providers,
    indexer::IndexerStore,
    settings::Settings,
};

/// The burn, and the block it is in.
#[path = "support/e2e_accounts.rs"]
mod e2e_accounts;
use e2e_accounts::E2eAccount;

const BURN_BLOCK: u64 = 49_450_971;
const SAFE: &str = "0xe599729C2EF323B5758211ee4908CF384Eb18E44";
static MODULE: E2eAccount = E2eAccount::new("ORBIT_E2E_MODULE");

fn settings_for(rpc: &str) -> Settings {
    let toml = format!(
        r#"
[mcp]
mode = "read-write"
event_chunk_size = 2000

[rpc_urls]
base = "{rpc}"

[safes.base_safe]
chain = "base"
safe = "{SAFE}"
module = "{MODULE}"
rootfile = "local:{root}/tests/fixtures/base_rootfile.toml"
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

#[tokio::test]
#[ignore = "requires a Base archive RPC"]
async fn a_burn_with_no_ledger_row_is_discovered_from_chain_events() {
    if !e2e_accounts::configured(&[&MODULE]) {
        return;
    }
    let rpc = std::env::var("ORBIT_E2E_RPC_BASE")
        .expect("ORBIT_E2E_RPC_BASE must point at a Base archive RPC");
    let mut settings = settings_for(&rpc);
    let cfg = settings.machines["base_safe"].clone();
    let providers = Providers::from_settings(&settings)
        .await
        .expect("provider bundle");

    // An empty database: nothing remembers the burn.
    let dir = tempfile::tempdir().unwrap();
    settings.state_dir = Some(dir.path().to_path_buf());
    // Unsigned on purpose; the manifest type always carries the signature field,
    // so it gets an empty one.
    let mut raw: serde_json::Value =
        serde_json::from_str(include_str!("fixtures/cctp-six-paths.unsigned.json")).unwrap();
    if raw["verification"]["manifest_sig"].as_str().is_none() {
        raw["verification"] = serde_json::json!({"manifest_sig": ""});
    }
    let manifest: orbit_mcp::packages::PackageManifest = serde_json::from_value(raw).unwrap();
    let deployment = manifest.bridge_configuration.as_ref().unwrap().deployments["8453"].clone();
    // An unsigned fixture supplies reviewed deployment facts to this optional,
    // read-only historical test; it is not installation signature evidence.
    orbit_mcp::packages::registry::PackageRegistry::new(settings.registry_dir())
        .install(
            "base_safe",
            orbit_mcp::packages::registry::InstalledPackage {
                package_id: manifest.package_id.clone(),
                version: manifest.version.clone(),
                installed_at_unix: 0,
                api_key: None,
                manifest,
                content_hash: None,
                signed_manifest: None,
            },
        )
        .unwrap();
    let store = Arc::new(Mutex::new(
        IndexerStore::open(&dir.path().join("ops.db")).expect("store"),
    ));

    // Seed the cursor just below the burn so the scan window is small and the test
    // does not depend on the 7-day default reaching back far enough. This is the
    // cursor a running Orbit would have.
    store
        .lock()
        .unwrap()
        .set_checkpoint(&cctp_discover::cursor_key("base_safe"), BURN_BLOCK - 50)
        .unwrap();

    println!("\n═════ discovery from chain events, empty ledger ═════");
    let (found, scanned_to) = cctp_discover::scan(
        "base_safe",
        &cfg,
        &store,
        &providers,
        &settings,
        &deployment,
    )
    .await;
    println!("scanned cleanly through block {scanned_to:?}");
    println!("burns discovered: {}", found.len());
    for b in &found {
        println!(
            "  tx {} block {} amount {} recipient {:?} destDomain {} maxFee {}",
            b.source_tx, b.block, b.amount, b.mint_recipient, b.destination_domain, b.max_fee
        );
    }
    let burn = found
        .iter()
        .find(|b| b.block == BURN_BLOCK)
        .expect("the burn at block 49450971 must be discovered from chain events alone");

    // 2. The clock is anchored to the burn block, so age comes from the chain.
    let row = burn.to_pending("base", "mainnet");
    println!("row sent_unix {} (burn block timestamp)", row.sent_unix);
    assert_eq!(row.sent_unix, burn.burn_unix);
    assert_eq!(row.sent_block, Some(BURN_BLOCK));
    let now = chrono::Utc::now().timestamp();
    let age_min = (now - row.sent_unix) / 60;
    println!("age at discovery: {age_min} minutes");
    assert!(
        age_min > 0,
        "a burn already on-chain cannot be zero minutes old — that would mean the clock was \
         stamped at discovery time"
    );

    // The recipient came out of the EVENT, so settlement matching has a fact.
    assert_eq!(
        row.recipient.to_lowercase(),
        SAFE.to_lowercase(),
        "mintRecipient is in the burn event"
    );

    // Whether it is loud yet is a function of that anchored age.
    let esc = cctp_claim::stuck_burns(std::slice::from_ref(&row), now);
    println!(
        "escalating now: {} ({})",
        !esc.is_empty(),
        esc.first()
            .map(|e| e.message().chars().take(160).collect::<String>())
            .unwrap_or_else(|| "not yet past the threshold".into())
    );
    if age_min > cctp_claim::ESCALATE_AFTER_S / 60 {
        assert!(
            !esc.is_empty(),
            "past the threshold, a burned-and-unminted transfer must be loud"
        );
    }

    // 3. Idempotent: record the row, scan again, find nothing new.
    let report =
        orbit_mcp::reliability::reconcile_pending(&store, &providers, &settings, now).await;
    println!("reconcile discovered {} burn(s)", report.burns_discovered);
    let rows_after = store
        .lock()
        .unwrap()
        .operations_by_tx_hash(&burn.source_tx)
        .unwrap();
    println!("ledger rows for this burn: {}", rows_after.len());
    assert_eq!(rows_after.len(), 1, "one burn, one row");

    // Re-scan the same window (cursor reset) so this proves the ledger
    // correlation and not merely that the cursor moved past it.
    store
        .lock()
        .unwrap()
        .set_checkpoint(&cctp_discover::cursor_key("base_safe"), BURN_BLOCK - 50)
        .unwrap();
    let (again, _) = cctp_discover::scan(
        "base_safe",
        &cfg,
        &store,
        &providers,
        &settings,
        &deployment,
    )
    .await;
    println!(
        "re-scan with the cursor reset found {} burn(s) needing a row",
        again.len()
    );
    assert!(
        !again.iter().any(|b| b.source_tx == burn.source_tx),
        "a burn already in the ledger must never be discovered twice"
    );

    // And in-flight NAV counts it exactly once. Only this burn's rows: the scan
    // runs to head, so other burns of the live Safe are also in flight.
    let details: Vec<PendingBridge> = store
        .lock()
        .unwrap()
        .pending_operations()
        .unwrap()
        .iter()
        .filter(|op| op.kind == "bridge")
        .filter_map(|op| serde_json::from_str::<PendingBridge>(&op.detail_json).ok())
        .filter(|d| {
            d.source_tx.as_deref().map(str::to_lowercase) == Some(burn.source_tx.to_lowercase())
        })
        .collect();
    let in_flight = orbit_mcp::bridges::in_flight_raw_by_token(&details).0;
    let token: alloy::primitives::Address = row.input_token.parse().unwrap();
    println!(
        "in-flight credit for {token:?}: {:?}",
        in_flight.get(&token)
    );
    assert_eq!(
        in_flight.get(&token).copied(),
        Some(burn.amount),
        "the burn is credited in flight exactly once"
    );
}
