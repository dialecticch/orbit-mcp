pub mod build;
#[cfg(feature = "write")]
pub mod cancel;
pub(crate) mod cancel_follow;
pub mod corewriter;
pub(crate) mod earlier_top_up;
pub mod execute;
pub mod fork;
pub mod fork_check;
#[cfg(feature = "write")]
pub mod fork_proxy;
#[cfg(feature = "write")]
pub mod fork_readiness;
pub mod in_words;
pub mod nonce_slot;
#[cfg(feature = "write")]
pub(crate) mod open_like;
pub(crate) mod sent_words;
/// Re-exported from `makinax::ext::sim::gas`.
pub mod gas {
    pub use makinax::ext::GasBudget;
    pub use makinax::ext::sim::gas::*;
}
#[cfg(feature = "write")]
pub mod gas_return;
#[cfg(feature = "write")]
pub mod guardian_conversion;
#[cfg(feature = "write")]
pub mod guardian_funding;
#[cfg(feature = "write")]
pub mod operator_native;
pub mod protection_budget;
pub mod protection_first;
pub mod receipt_window;
#[cfg(feature = "write")]
pub(crate) mod replace_send;
pub(crate) mod same_number;
pub(crate) mod signed_hash;
pub(crate) mod take_number;
// A Safe's Merkl rewards claim, filled into a `MerklClaimData` leaf.
pub mod reward_claim;
pub mod run_on;
/// Re-exported from `makinax::ext`.
pub mod receipts {
    pub use makinax::ext::{SimReceipt, SimReceiptStore};
}
pub mod send_gate;
pub mod simulate;
/// Re-exported from `makinax::ext::sim::{timings, trace, weiroll_diag}`.
pub use makinax::ext::sim::{timings, trace, weiroll_diag};

pub use crate::chain::taxonomy::{self, DecodedError, decode_revert};
pub use build::{BridgeOrderArgs, BuiltCall, CallSpec, SwapOrderArgs, build_call, call_key};
pub use execute::{ExecTarget, ExecuteArgsCore, ExecutionResult, execute};
pub use fork::ForkManager;
pub use receipts::{SimReceipt, SimReceiptStore};
pub use run_on::RunOn;
pub use simulate::{SimBackend, SimulationResult, simulate};

/// This product's durable receipt store: receipts live in `<state_dir>/sim-receipts`, one file
/// per receipt, so a simulation run by one process can be spent by another (a CLI simulate, an
/// agent execute).
pub fn sim_receipt_store(ttl_blocks: u64, state_dir: &std::path::Path) -> SimReceiptStore {
    SimReceiptStore::in_dir(ttl_blocks, &state_dir.join("sim-receipts"))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Receipts land in the product's state dir and stay spendable across processes (two
    /// stores over one state dir).
    #[test]
    fn receipts_live_in_the_state_dirs_sim_receipts_directory() {
        let dir = tempfile::tempdir().unwrap();
        let key = alloy::primitives::B256::repeat_byte(3);
        let r = sim_receipt_store(20, dir.path()).issue(key, 100);
        assert!(
            dir.path().join("sim-receipts").join(&r.id).is_file(),
            "receipt {} not under <state_dir>/sim-receipts",
            r.id
        );
        sim_receipt_store(20, dir.path())
            .verify_and_consume(&r.id, key, 110)
            .expect("another process spends it");
    }

    /// Pins this product's own write tools: both must apply the deadline at the tool boundary.
    #[test]
    fn both_write_tools_are_bounded_and_the_refusal_is_typed() {
        const SRC: &str = include_str!("../tools/write_tools.rs");
        let prod = SRC.split("\n#[cfg(test)]").next().expect("prod prefix");

        // Whitespace-insensitive: rustfmt owns the layout.
        assert_eq!(
            prod.matches("tokio::time::timeout(").count(),
            3,
            "three bounded calls: simulate_action AND execute_action (each by the evaluation \
             deadline) and present_mandate_for_signing's relay attach (by ATTACH_BUDGET) — an \
             unbounded one is where the next multi-minute no-return hides"
        );
        assert_eq!(
            prod.matches("super::relay_wake::ATTACH_BUDGET,").count(),
            1,
            "the third bounded call is the relay attach and only that"
        );
        // The deadline starts BEFORE the inline refresh, so
        // the whole call is bounded; the evaluation gets what is left.
        assert!(
            prod.matches("CallDeadline::starting_now(EVALUATION_DEADLINE)")
                .count()
                >= 2,
            "…and both by the SAME named deadline, not an inline literal"
        );
        assert_eq!(prod.matches("deadline.remaining(),").count(), 2);
        assert!(prod.contains("stall_refusal(\"simulate_action\""));
        assert!(prod.contains("execute_stall_refusal(&machine, &idempotency_key, sent, &stall)"));
        assert!(
            prod.contains("\"code\": \"evaluation_timeout\""),
            "the refusal must be TYPED, not a bare string a caller has to parse"
        );
        assert!(
            prod.contains("last_completed_phase"),
            "…and must carry where it stopped"
        );
        assert!(
            prod.contains("list_incomplete_operations"),
            "a timeout on the EXECUTE path must not imply nothing happened — a broadcast \
             already sent is in the ledger"
        );
    }
}
