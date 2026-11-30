//! The ETH starting suggestion for a new operator on Ethereum and Base.
//! A recommendation, never an execution threshold or quote. HyperEVM has no
//! counterpart: its ask is its own native shortfall.

/// 0.0005 ETH. The one copy: the operator-funding reserve floor and the
/// recommendation shown beside it read it from here.
pub const STARTING_GAS_WEI: u64 = 500_000_000_000_000;
