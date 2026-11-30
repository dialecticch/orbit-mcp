//! Guard on the size of the action futures: awaiting simulate or execute without spawning keeps
//! the whole state machine on the caller's stack.
//!
//! Sizes are read from the futures' types without running them, so no network is needed. The
//! toolchain is pinned, so the numbers are reproducible.

use super::*;
use crate::writes::timings::StallMarker;

/// The size of the future `f` returns, for one instantiation of its lifetimes.
fn simulate_size<'a, Fut>(
    _: impl FnOnce(
        &'a PipelineCtx,
        &'a str,
        &'a CallSpec,
        Option<SimBackend>,
        Address,
        ExecTarget,
        &'a StallMarker,
    ) -> Fut,
) -> usize {
    std::mem::size_of::<Fut>()
}

fn execute_size<'a, Fut>(
    _: impl FnOnce(&'a PipelineCtx, &'a str, &'a CallSpec, ExecuteArgsCore, &'a StallMarker) -> Fut,
) -> usize {
    std::mem::size_of::<Fut>()
}

#[allow(clippy::type_complexity)]
fn gather_size<'a, Fut>(
    _: impl FnOnce(
        &'a PipelineCtx,
        &'a str,
        &'a MachineConfig,
        &'a CallSpec,
        &'a BuiltCall,
        &'a SimulationResult,
        Address,
        bool,
    ) -> Fut,
) -> usize {
    std::mem::size_of::<Fut>()
}

/// Size budgets for the gather, simulate and execute futures; they leave room for ordinary
/// growth, not for another inline await of a large future.
#[test]
fn the_action_futures_stay_small_enough_for_a_test_thread() {
    let gather = gather_size(core_perp::gather);
    assert!(
        gather <= 4 * 1024,
        "the HyperCore gather must stay boxed: its future is {gather} B"
    );
    let simulate = simulate_size(simulate_with_policy);
    assert!(
        simulate <= 8 * 1024,
        "simulate_with_policy's future is {simulate} B; await the large ones through on_heap"
    );
    let execute = execute_size(execute_with_policy);
    assert!(
        execute <= 8 * 1024,
        "execute_with_policy's future is {execute} B; await the large ones through on_heap"
    );
}
