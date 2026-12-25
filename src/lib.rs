//! A stacked `#[test]` attribute orphans the test below it, and both lints are
//! warn-by-default, so they are denied here. `dead_code` is denied only under
//! `cfg(test)`: production has legitimately cfg-gated unused items, but a dead
//! test is always a bug.
#![deny(duplicate_macro_attributes)]
#![cfg_attr(test, deny(dead_code))]
// Clippy classes allowed with reason:
//
// `result_large_err` stays enabled; clippy.toml raises its threshold to 176 bytes.
//
// `large_enum_variant`: the `Error` enum's variants carry their remediation by
// design; equalising them would mean boxing payloads.
//
// `type_complexity`: `(status, reason, detail)` resolver tuples read better
// inline than behind an alias.
//
// `too_many_arguments`: `writes::execute` threads its collaborators explicitly
// rather than through a god-struct, which keeps the write path auditable.
#![allow(clippy::large_enum_variant)]
#![allow(clippy::type_complexity)]
#![allow(clippy::too_many_arguments)]

/// The running image's identity: `version+sha`, baked in at compile time.
///
/// One expression consumed by both the MCP `initialize` handshake
/// (`serverInfo.version`) and the `health_check` tool (`version`), so the two
/// cannot drift. Never derive it from config or anything on disk: it must come
/// from the image that is serving, so a stale process exposes itself.
pub const BUILD_IDENTITY: &str = concat!(env!("CARGO_PKG_VERSION"), "+", env!("ORBIT_GIT_SHA"));

/// The test-only `acceptance-fixtures` switch for the loopback fixture curator.
/// Off in every release build.
pub mod acceptance_fixtures;
/// The early-access code (check, store, gate).
pub mod access_code;
pub mod activation;
/// Orbit-supported chains. Adding a chain is a row here, not a guessed address.
pub mod activity;
/// Whole-file writes a reader never catches half-done.
pub mod atomic_file;
pub mod bridges;
/// What the chain said about a hash we broadcast. Not write-gated, like
/// [`truth`]: the budget reconciler in `indexer` reaches the same decision
/// ("a read that failed is not a negative answer"), so both share one vocabulary.
pub mod broadcast_outcome;
pub mod chain;
/// Owner steps confirmed in chat (a one-time review reference).
pub mod chat_confirm;
/// `orbit-mcp <tool> --json` — the shell surface over the same MCP dispatch.
pub mod cli;
pub mod compose;
/// The last approved connection list per network, and the
/// reload gate that keeps it in effect.
pub mod connections_approved;
#[cfg(feature = "write")]
pub mod connections_shown;
/// Order blocks for HyperCore orders sent before 0.1.18, from their mined receipts.
#[cfg(feature = "write")]
pub mod core_order_backfill;
/// Curator feed credentials, stored beside the curator — the local surface
/// that keeps a bearer secret out of the agent's transcript.
pub mod credentials;
/// The onboarding STATE MACHINE: ordered stages, enforced, with shared predicates.
pub mod cross_surface;
/// The free, operator-signed package-access key mint.
pub mod curator_mint;
pub mod erc20_allowlist;
pub mod error;
pub mod feed;
pub mod file_lock;
pub mod fork_diagnosis;
#[cfg(feature = "write")]
pub mod gas_route;
pub mod gas_top_up;
pub mod governance;
pub mod guardian_move;
pub mod guides;
/// Deep async paths keep their futures on the heap.
pub mod heap_future;
pub mod held_addresses;
pub mod hl_agent;
pub mod hl_closed;
pub mod hl_exchange;
/// DIA-3417: Orbit's own Hyperliquid key, kept apart from the operator.
pub mod hl_key;
#[cfg(feature = "write")]
pub mod hl_key_life;
/// DIA-3417: Hyperliquid orders and fills Orbit did not send.
pub mod hl_monitor;
#[cfg(feature = "write")]
pub mod hl_protective_fills;
pub mod host_ops;
pub mod indexer;
/// Minting a curator credential at install time, and reporting what happened.
/// Not write-gated: the decision and every sentence compile in the read-only build.
pub mod install_mint;
pub mod instructions;
/// The one gate every request that carries a curator key goes through:
/// origin-exact, never cleartext.
pub mod key_scope;
#[cfg(feature = "write")]
pub mod keystore_wizard;
pub mod kit_chain;
pub mod migrate;
pub mod onboard;
pub mod onboarding;
pub mod onboarding_quick_setup;
/// The pre-send hook every module send passes: only pipeline-approved calls.
#[cfg(feature = "write")]
pub mod orbit_hook;
#[cfg(feature = "write")]
pub mod owner;
/// One-time launch codes that open the owner page without the owner token on
/// any command line.
#[cfg(feature = "write")]
pub mod owner_launch;
/// Owner-added transfer targets (the third composed-leaf source). Read-class
/// store; the leaf is live only after the owner signs the root.
pub mod owner_targets;
/// Text from outside Orbit in an owner sentence: one sanitizer per kind.
pub mod owner_text;
pub mod owner_tx;
pub mod packages;
/// Request-then-collect exits a package declares (`async_actions`): the local
/// pending record, its plain words, and (write builds) the readiness probe.
pub mod pending_collect;
/// Filesystem permissions for credential-bearing state. Not write-gated: a
/// read-only install holds the same curator API key in its package registry.
pub mod perms;
pub mod perp_markets;
#[cfg(feature = "write")]
pub mod pipeline;
#[cfg(feature = "write")]
pub mod policy;
/// The remote portal, Orbit's side (relay-protocol-v1 §4): view and pause
/// from a paired browser. Write builds only, like the relay it uses.
#[cfg(feature = "write")]
pub mod portal;
pub mod portfolio;
pub mod presets;
#[cfg(feature = "write")]
pub mod quote_store;
#[cfg(feature = "write")]
pub mod quotes;
/// Per-sub-read timing for the slow status reads.
pub mod read_timing;
pub mod reads;
#[cfg(feature = "write")]
pub mod recovery;
pub mod redact;
/// Plain owner words for refusals the module makes on chain (spec §8).
pub mod refusals;
/// The signature return through the blind relay (relay-protocol-v1 §1):
/// the vendored client, and Orbit's store and wake-time collection.
#[cfg(feature = "write")]
pub mod relay;
pub mod reliability;
pub mod residence;
pub mod rpc_usage;
/// The tokio runtime both binaries run on.
pub mod runtime;
pub mod safe_config;
/// The Safe's fallback handler (Safe-level health).
pub mod safe_fallback;
pub mod safe_labels;
#[cfg(feature = "write")]
pub mod safety;
pub mod secrets;
pub mod settings;
pub mod settings_consent;
pub mod setup;
/// Operator-key signing allowlist. Test-only: not a bridge, not a payment path.
#[cfg(test)]
mod signing_inventory;
pub mod stderr_scrub;
/// What the contract behind a failed batch step returned.
pub mod step_reason;
// Locates the pinned makinax sources for the source-reading guards; shared
// with the integration tests, which include the same file by path.
#[cfg(test)]
#[path = "../tests/support/dep_sources.rs"]
pub(crate) mod dep_sources;
// Which lines of a Rust source are test items (braces counted in code
// only); shared with `tests/brand_guard.rs` by path.
/// `orbit-mcp <tool> --help`, rendered from the tool's own MCP schema.
/// The countries Orbit can send to billing: the assigned ISO codes.
pub mod countries;
#[cfg(test)]
#[path = "../tests/support/rust_regions.rs"]
pub(crate) mod rust_regions;
pub mod signing_page;
#[cfg(feature = "write")]
pub mod simulation;
/// One acting Orbit per state directory — pollers, claim signing, owner endpoint.
pub mod single_instance;
/// Test builds only: how deep a watched thread's stack goes.
#[cfg(all(test, feature = "write"))]
pub(crate) mod stack_probe;
pub mod startup_diag;
/// The truth model: unknown is a value, not a benign default. Not write-gated:
/// a read-only build reports the same facts and must degrade the same way.
pub mod stdio;
/// `orbit-mcp support-bundle` — redacted state archive, value-pattern redaction.
pub mod support_bundle;
/// Orbit's Terms, accepted at first setup and held until the key exists.
pub mod terms;
pub mod tool_help;
pub mod tools;
pub mod truth;
/// Which release the updater may install, and for whom.
pub mod update_policy;
pub mod upgrade_011;
pub mod vat_checkout;
#[cfg(feature = "write")]
pub mod watchdog_autostart;
#[cfg(feature = "write")]
pub mod watchdog_config;
pub mod watchdog_hyperliquid;
#[cfg(feature = "write")]
pub mod watchdog_restart;
pub mod watchdog_runtime;
#[cfg(feature = "write")]
pub mod watchdog_settings;
/// Canonical WETH addresses.
pub mod weth;
#[cfg(feature = "write")]
pub mod writes;

pub use error::{Error, Result};
