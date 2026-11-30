//! The same Safe address on two networks; signing for the second executes on the second.
use super::batch_chain;
use crate::settings::MachineConfig;

const SHARED: &str = "0x00000000000000000000000000000000000000a1";
const MODULE: &str = "0x00000000000000000000000000000000000000b2";

fn machine(chain: &str) -> MachineConfig {
    toml::from_str(&format!(
        "chain = \"{chain}\"\nsafe = \"{SHARED}\"\nmodule = \"{MODULE}\"\n"
    ))
    .unwrap()
}

#[test]
fn the_same_safe_on_two_networks_signs_for_the_presented_one() {
    let machines = [machine("base"), machine("arbitrum")];
    let safe = SHARED.parse().unwrap();
    let arbitrum = crate::chain::chain_id_for("arbitrum").unwrap();
    let base = crate::chain::chain_id_for("base").unwrap();
    assert_eq!(
        batch_chain(machines.iter(), safe, arbitrum).as_deref(),
        Some("arbitrum"),
        "the second network's presentation runs on the second network"
    );
    assert_eq!(
        batch_chain(machines.iter(), safe, base).as_deref(),
        Some("base")
    );
    // Order never decides it.
    let reversed = [machine("arbitrum"), machine("base")];
    assert_eq!(
        batch_chain(reversed.iter(), safe, base).as_deref(),
        Some("base")
    );
}

#[test]
fn a_network_without_that_safe_is_refused() {
    let machines = [machine("base")];
    let safe = SHARED.parse().unwrap();
    let arbitrum = crate::chain::chain_id_for("arbitrum").unwrap();
    assert_eq!(batch_chain(machines.iter(), safe, arbitrum), None);
    let other = "0x00000000000000000000000000000000000000c3"
        .parse()
        .unwrap();
    let base = crate::chain::chain_id_for("base").unwrap();
    assert_eq!(batch_chain(machines.iter(), other, base), None);
}
