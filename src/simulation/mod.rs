//! Re-export of `makinax::ext::sim::tenderly` (the `tenderly` feature, which
//! this product's `write` feature enables).
pub mod tenderly {
    pub use makinax::ext::TenderlyClient;
    pub use makinax::ext::sim::tenderly::*;
}

pub use tenderly::{AssetChange, SimulationOutcome, TenderlyClient};
