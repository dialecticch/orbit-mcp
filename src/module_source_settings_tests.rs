//! `[modules] source`, resolved per network; absent, Orbit's provider where it is recorded and pinned.

use super::Settings;
use crate::chain::module_factory::{
    BASE_MODULE_FACTORY, MAKINA_FACTORY_V2, ModuleSource, module_source_for_chain,
};
use alloy::primitives::address;

const RPC: &str = "[rpc_urls]\nbase = \"http://127.0.0.1:1\"\nmainnet = \"http://127.0.0.1:2\"\n";

fn parse(extra: &str) -> Settings {
    toml::from_str(&format!("{RPC}{extra}")).expect("parses")
}

fn orbit() -> ModuleSource {
    ModuleSource::OrbitProvider {
        provider: crate::chain::module_factory::ORBIT_PROVIDER,
        factory: MAKINA_FACTORY_V2,
    }
}

/// The default: with no `[modules]` section a chain with a recorded provider and a pinned code
/// hash creates new modules through the provider; an explicit `orbit_provider` reads the same.
#[test]
fn an_absent_setting_is_the_provider_where_it_is_recorded_and_pinned() {
    let s = parse("");
    let sources = s.module_sources().expect("resolves");
    let explicit = parse("[modules]\nsource = \"orbit_provider\"\n")
        .module_sources()
        .expect("resolves");
    assert_eq!(sources, explicit);
    // The resolved path itself, then the committed one it installs (the same answers as before
    // any commit, so other tests in this process are unaffected).
    crate::chain::module_factory::install_module_sources(sources.clone());
    for id in [1u64, 8453, 999] {
        assert_eq!(sources.source_for(id), Some(orbit()), "chain {id}");
        assert_eq!(module_source_for_chain(id), Some(orbit()), "chain {id}");
    }
    assert_eq!(sources.source_for(10), None, "unmeasured stays unmeasured");
    // And it is not written back: a config re-serialized from these
    // settings carries no `[modules]` section.
    assert!(!toml::to_string(&s).unwrap().contains("modules"));
}

/// Both tables decide the default: a chain missing either row stays on Makina's factory.
#[test]
fn the_default_needs_a_recorded_provider_and_a_pinned_code_hash() {
    use crate::chain::module_factory::{
        ORBIT_PROVIDER_CODE_HASHES, ORBIT_PROVIDERS, orbit_provider_source_for_chain,
    };
    for (id, _) in ORBIT_PROVIDERS {
        assert!(
            ORBIT_PROVIDER_CODE_HASHES
                .iter()
                .any(|(pinned, _)| pinned == id)
        );
        assert_eq!(orbit_provider_source_for_chain(*id), Some(orbit()));
    }
    // Optimism has neither row; nothing but the tables is consulted.
    assert_eq!(orbit_provider_source_for_chain(10), None);
    assert_eq!(
        crate::chain::module_factory::ModuleSources::default().source_for(10),
        ModuleSource::makina_for_chain(10)
    );
}

/// `source = "makina"` keeps every chain on Makina's factory, and is written back.
#[test]
fn an_explicit_makina_setting_keeps_makinas_factory() {
    for body in [
        "[modules]\nsource = \"makina\"\n",
        "[modules]\nsource = \"makina\"\n[modules.networks.base]\nsource = \"makina\"\n",
    ] {
        let s = parse(body);
        let sources = s.module_sources().expect("resolves");
        assert!(!sources.is_default());
        for id in [1u64, 8453, 999] {
            assert_eq!(sources.source_for(id), ModuleSource::makina_for_chain(id));
            assert_eq!(
                sources.source_for(id),
                Some(ModuleSource::MakinaFactory {
                    factory: BASE_MODULE_FACTORY
                })
            );
        }
        assert!(toml::to_string(&s).unwrap().contains("source = \"makina\""));
    }
    // One network set apart: the others follow the default.
    let sources = parse("[modules.networks.base]\nsource = \"makina\"\n")
        .module_sources()
        .expect("resolves");
    assert_eq!(
        sources.source_for(8453),
        ModuleSource::makina_for_chain(8453)
    );
    assert_eq!(sources.source_for(1), Some(orbit()));
}

/// No `ORBIT_PROVIDERS` entry (optimism has none): refused, naming that
/// Orbit does not fall back.
#[test]
fn orbit_provider_without_a_recorded_provider_refuses() {
    let s = parse("[modules.networks.optimism]\nsource = \"orbit_provider\"\n");
    let err = s.module_sources().unwrap_err();
    assert!(err.contains("does not fall back"), "{err}");
    assert!(err.contains("10") && err.contains("optimism"), "{err}");
}

/// The recorded provider resolves where a network asks for it by name; under a global `makina`
/// the other networks stay on Makina's factory.
#[test]
fn orbit_provider_resolves_to_the_recorded_provider() {
    let s = parse(
        "[modules]\nsource = \"makina\"\n[modules.networks.base]\nsource = \"orbit_provider\"\n",
    );
    let sources = s.module_sources().expect("resolves");
    assert_eq!(
        sources.per_chain.get(&8453),
        Some(&ModuleSource::OrbitProvider {
            provider: crate::chain::module_factory::ORBIT_PROVIDER,
            factory: MAKINA_FACTORY_V2,
        })
    );
    assert_eq!(
        sources.per_chain.len(),
        1,
        "mainnet stays makina: {sources:?}"
    );
    assert_eq!(
        sources.source_for(1),
        Some(ModuleSource::MakinaFactory {
            factory: BASE_MODULE_FACTORY
        })
    );
}

/// The refusal stops the load itself, so nothing is installed.
#[test]
fn orbit_provider_without_a_recorded_provider_refuses_the_load() {
    let dir = tempfile::tempdir().unwrap();
    let p = dir.path().join("config.toml");
    std::fs::write(
        &p,
        format!(
            "{RPC}[safes.demo]\nchain = \"base\"\nsafe = \"0x00000000000000000000000000000000000A11CE\"\nmodule = \"0x0000000000000000000000000000000000000B0B\"\n[modules.networks.optimism]\nsource = \"orbit_provider\"\n"
        ),
    )
    .unwrap();
    let err = Settings::load_from(&p).unwrap_err().to_string();
    assert!(err.contains("does not fall back"), "{err}");
}

#[test]
fn the_provider_override_is_dev_mode_only() {
    let body = "[modules.networks.base]\nsource = \"orbit_provider\"\nprovider_override = \"0x00000000000000000000000000000000000000F0\"\n";
    let err = parse(body).module_sources().unwrap_err();
    assert!(err.contains("development forks only"), "{err}");

    let s = parse(&format!("[mcp]\ndev_mode = true\n{body}"));
    let sources = s.module_sources().expect("dev mode resolves");
    assert_eq!(
        sources.per_chain.get(&8453),
        Some(&ModuleSource::OrbitProvider {
            provider: address!("00000000000000000000000000000000000000F0"),
            factory: MAKINA_FACTORY_V2,
        })
    );
    // The other networks follow the default and keep the recorded provider.
    assert_eq!(sources.source_for(1), Some(orbit()), "{sources:?}");
}

#[test]
fn an_override_on_a_makina_network_is_refused() {
    let s = parse(
        "[mcp]\ndev_mode = true\n[modules.networks.base]\nsource = \"makina\"\nprovider_override = \"0x00000000000000000000000000000000000000F0\"\n",
    );
    assert!(s.module_sources().unwrap_err().contains("only applies"));
}

#[test]
fn an_unknown_network_is_refused() {
    let s = parse("[modules.networks.nowhere]\nsource = \"makina\"\n");
    assert!(s.module_sources().unwrap_err().contains("nowhere"));
}

/// A global `orbit_provider` resolves every reachable chain by chain id, so a reachable chain
/// without a provider refuses the load, and a chain met later never falls back to Makina.
#[test]
fn a_global_orbit_provider_never_falls_back() {
    let s = parse("[modules]\nsource = \"orbit_provider\"\n");
    let sources = s
        .module_sources()
        .expect("all measured chains have a provider");
    for id in [1u64, 8453, 999] {
        assert_eq!(
            sources.source_for(id),
            Some(ModuleSource::OrbitProvider {
                provider: crate::chain::module_factory::ORBIT_PROVIDER,
                factory: MAKINA_FACTORY_V2,
            })
        );
    }
    assert_eq!(
        sources.source_for(10),
        None,
        "no provider, no Makina either"
    );

    // Reachable through rpc_urls or dev_rpc_urls, by any spelling, with no provider: Makina's
    // rule (optimism has no Makina factory either, so no module creation there).
    for body in [
        "[rpc_urls]\nop = \"http://127.0.0.1:3\"\n[modules]\nsource = \"orbit_provider\"\n"
            .to_string(),
        format!(
            "{RPC}[dev_rpc_urls]\noptimism = \"http://127.0.0.1:3\"\n[modules]\nsource = \"orbit_provider\"\n"
        ),
    ] {
        let s: Settings = toml::from_str(&body).unwrap();
        let sources = s.module_sources().expect("a global switch loads");
        assert_eq!(sources.source_for(10), None);
    }
}

/// The global switch applies where Orbit's provider is recorded; every other network keeps the
/// default rule, and health_check lists each network's resolved source with a plain reason
/// where the provider isn't used.
#[test]
fn a_global_orbit_provider_applies_where_a_provider_exists_and_says_so() {
    let s: Settings = toml::from_str(&format!(
        "{}optimism = \"http://127.0.0.1:3\"\n[modules]\nsource = \"orbit_provider\"\n",
        RPC
    ))
    .unwrap();
    let sources = s.module_sources().expect("loads");
    assert!(matches!(
        sources.source_for(8453),
        Some(ModuleSource::OrbitProvider { .. })
    ));
    assert_eq!(sources.source_for(10), None);
    let report = s.module_sources_report();
    let row = |net: &str| {
        report
            .iter()
            .find(|r| r["network"] == net)
            .unwrap_or_else(|| panic!("{net} in {report:?}"))
            .clone()
    };
    assert_eq!(row("base")["module_source"], "orbit_provider");
    assert!(row("base").get("reason").is_none());
    assert_eq!(row("optimism")["module_source"], serde_json::Value::Null);
    assert_eq!(
        row("optimism")["reason"],
        crate::settings::MODULE_SOURCE_NEITHER
    );
    // With no `[modules]` section the report is the same.
    let absent: Settings =
        toml::from_str(&format!("{RPC}optimism = \"http://127.0.0.1:3\"\n")).unwrap();
    assert_eq!(absent.module_sources_report(), report);
    // Under `makina` every network says Makina's factory, with no reason.
    let makina = parse("[modules]\nsource = \"makina\"\n").module_sources_report();
    assert!(
        makina
            .iter()
            .all(|r| r["module_source"] == "makina" && r.get("reason").is_none())
    );
    assert!(!makina.is_empty());
}

/// The refusal's own remedy works: a network that asks for the provider by name and has none
/// refuses, and the fix it names (`source = "makina"` for that network, or removing the line)
/// loads.
#[test]
fn the_refusals_suggested_fix_loads() {
    let err = parse("[modules.networks.optimism]\nsource = \"orbit_provider\"\n")
        .module_sources()
        .unwrap_err();
    assert!(
        err.contains("set source = \"makina\" for that network"),
        "{err}"
    );
    assert!(err.contains("[modules.networks.optimism]"), "{err}");
    for fixed in [
        "[modules.networks.optimism]\nsource = \"makina\"\n",
        "[modules.networks.optimism]\n",
        "[modules]\nsource = \"orbit_provider\"\n[modules.networks.optimism]\nsource = \"makina\"\n",
    ] {
        let sources = parse(fixed)
            .module_sources()
            .unwrap_or_else(|e| panic!("{fixed}: {e}"));
        assert_eq!(sources.source_for(10), None, "{fixed}");
    }
    // And the full load, which is what boots the server.
    let dir = tempfile::tempdir().unwrap();
    let p = dir.path().join("config.toml");
    std::fs::write(
        &p,
        format!(
            "{RPC}[safes.demo]\nchain = \"base\"\nsafe = \"0x00000000000000000000000000000000000A11CE\"\nmodule = \"0x0000000000000000000000000000000000000B0B\"\n[modules.networks.optimism]\nsource = \"makina\"\n"
        ),
    )
    .unwrap();
    Settings::load_from(&p).expect("the suggested fix loads");
}

/// Entries are grouped by chain id; two spellings of one chain with different settings refuse,
/// and an explicit entry beats the global.
#[test]
fn aliases_are_one_chain() {
    let err = parse(
        "[modules.networks.op]\nsource = \"makina\"\n[modules.networks.optimism]\nsource = \"orbit_provider\"\n",
    )
    .module_sources()
    .unwrap_err();
    assert!(err.contains("same network"), "{err}");
    let s = parse(
        "[modules]\nsource = \"orbit_provider\"\n[modules.networks.mainnet]\nsource = \"makina\"\n",
    );
    let sources = s.module_sources().unwrap();
    assert_eq!(sources.source_for(1), ModuleSource::makina_for_chain(1));
}

/// Loading a config never swaps the running Orbit's sources; only a commit does (a Service, a
/// committed reload, a one-shot CLI run).
#[test]
fn a_load_alone_never_changes_the_running_sources() {
    let dir = tempfile::tempdir().unwrap();
    let p = dir.path().join("config.toml");
    std::fs::write(
        &p,
        format!(
            "{RPC}[safes.demo]\nchain = \"base\"\nsafe = \"0x00000000000000000000000000000000000A11CE\"\nmodule = \"0x0000000000000000000000000000000000000B0B\"\n[modules.networks.base]\nsource = \"makina\"\n"
        ),
    )
    .unwrap();
    let loaded = Settings::load_from(&p).expect("a valid switch loads");
    assert_eq!(
        module_source_for_chain(8453),
        Some(orbit()),
        "the load installed nothing"
    );
    assert_eq!(
        loaded.module_sources().unwrap().source_for(8453),
        ModuleSource::makina_for_chain(8453)
    );
}

/// A typo in `[modules]` refuses with a plain message naming the key, never silently the
/// default.
#[test]
fn a_typo_in_modules_refuses_the_load() {
    for (body, key) in [
        ("[modules]\nsourse = \"makina\"\n", "sourse"),
        (
            "[modules.networks.base]\nsouce = \"orbit_provider\"\n",
            "souce",
        ),
    ] {
        let err = toml::from_str::<Settings>(&format!("{RPC}{body}"))
            .unwrap_err()
            .to_string();
        assert!(err.contains("unknown field") && err.contains(key), "{err}");
    }
    let dir = tempfile::tempdir().unwrap();
    let p = dir.path().join("config.toml");
    std::fs::write(
        &p,
        format!(
            "{RPC}[safes.demo]\nchain = \"base\"\nsafe = \"0x00000000000000000000000000000000000A11CE\"\nmodule = \"0x0000000000000000000000000000000000000B0B\"\n[modules]\nsourse = \"orbit_provider\"\n"
        ),
    )
    .unwrap();
    assert!(Settings::load_from(&p).is_err(), "the load refuses");
}

/// Every chain with a measured Makina factory has an Orbit provider row, so a global
/// `orbit_provider` can't start falling back to Makina silently when a chain is added.
#[test]
fn every_measured_chain_has_an_orbit_provider_row() {
    use crate::chain::module_factory::{MEASURED_FACTORIES, orbit_provider_for_chain};
    assert!(!MEASURED_FACTORIES.is_empty());
    for (chain_id, _) in MEASURED_FACTORIES {
        assert!(
            orbit_provider_for_chain(*chain_id).is_some(),
            "chain {chain_id} has a measured factory but no ORBIT_PROVIDERS row"
        );
    }
}
