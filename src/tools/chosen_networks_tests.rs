//! A chosen network without a configured connection is read through Orbit's
//! default public connection, only while a plan or the gas figure is priced;
//! a network not chosen stays out.
use super::*;
use crate::onboard::funding_plan as fp;

fn routes() -> crate::packages::gas_routes::RelayRoutes {
    serde_json::from_value(serde_json::json!({
        "api_base": "https://relay.example",
        "chains": {"8453": {"contracts": ["0x1111111111111111111111111111111111111111"]},
                   "999": {"contracts": ["0x2222222222222222222222222222222222222222"]},
                   "1": {"contracts": ["0x3333333333333333333333333333333333333333"]}}
    }))
    .unwrap()
}

// Release behaviour: a test build (acceptance-fixtures) has no public default.
#[cfg(not(feature = "acceptance-fixtures"))]
#[tokio::test]
async fn a_chosen_network_without_a_connection_is_read_through_the_default() {
    let dir = tempfile::tempdir().unwrap();
    let svc = crate::tools::tests::offline_service(dir.path()).await;
    // Before any choice: only the configured network.
    assert!(svc.providers().get("hyperevm").is_err());
    assert!(
        !svc.with_chosen_connections(async { svc.providers().get("hyperevm").is_ok() })
            .await
    );
    fp::record_chosen_networks(dir.path(), &["hyperevm".to_string()]).unwrap();
    let (by_providers, by_pipeline, endpoints, configured, not_chosen) = svc
        .with_chosen_connections(async {
            (
                svc.providers().get("hyperevm").is_ok(),
                svc.pipeline().providers.get("hyperevm").is_ok(),
                svc.providers()
                    .endpoints("hyperevm")
                    .map(<[String]>::to_vec),
                svc.providers().endpoints("mainnet").map(<[String]>::to_vec),
                svc.providers().get("arbitrum").is_ok(),
            )
        })
        .await;
    assert!(by_providers && by_pipeline);
    let defaults: Vec<String> = crate::kit_chain::public_rpcs_for("hyperevm")
        .into_iter()
        .map(str::to_string)
        .collect();
    assert!(!defaults.is_empty());
    assert_eq!(endpoints, Some(defaults));
    // The configured connection is kept as it is; a network not chosen
    // isn't added.
    assert_eq!(configured, Some(vec!["http://127.0.0.1:1".to_string()]));
    assert!(!not_chosen);
    // Outside the pricing, nothing changed.
    assert!(svc.providers().get("hyperevm").is_err());
    assert!(svc.pipeline().providers.get("hyperevm").is_err());
    // The settings every send signs through never gain the default.
    assert!(!svc.settings().rpc_urls.contains_key("hyperevm"));
}

#[tokio::test]
async fn the_gas_figure_and_the_plan_cover_the_chosen_networks() {
    // Both read the same list, which holds every chosen network the signed
    // route serves, configured or not.
    let dir = tempfile::tempdir().unwrap();
    let svc = crate::tools::tests::offline_service(dir.path()).await;
    assert_eq!(svc.funding_ask_later_networks(&routes()), vec!["mainnet"]);
    fp::record_chosen_networks(dir.path(), &["base".to_string(), "hyperevm".to_string()]).unwrap();
    // With a choice, the configured but unchosen mainnet is out.
    assert_eq!(svc.funding_ask_later_networks(&routes()), vec!["hyperevm"]);
}

// Release behaviour: a test build (acceptance-fixtures) has no public default.
#[cfg(not(feature = "acceptance-fixtures"))]
#[tokio::test]
async fn only_chosen_networks_without_a_connection_get_the_default() {
    let dir = tempfile::tempdir().unwrap();
    let settings = crate::tools::tests::offline_service(dir.path())
        .await
        .settings();
    let got = default_connections(&settings, &["mainnet".to_string(), "hyperevm".to_string()]);
    assert_eq!(got.len(), 1);
    assert_eq!(got[0].0, "hyperevm");
}

#[tokio::test]
async fn the_base_figure_prices_exactly_the_networks_the_plan_funds() {
    // The figure's own later-networks list.
    let dir = tempfile::tempdir().unwrap();
    let svc = crate::tools::tests::offline_service(dir.path()).await;
    // No route: no later row at all.
    assert!(svc.figure_later_networks(None).is_empty());
    // Without a choice: the configured networks the route serves.
    assert_eq!(svc.figure_later_networks(Some(&routes())), vec!["mainnet"]);
    // With one: the chosen networks only, connected or not.
    fp::record_chosen_networks(dir.path(), &["base".to_string(), "hyperevm".to_string()]).unwrap();
    assert_eq!(svc.figure_later_networks(Some(&routes())), vec!["hyperevm"]);
    // And the figure is built from that list, read through the chosen
    // networks' default connections, and re-checked against it.
    const SRC: &str = include_str!("operator_funding.rs");
    let at = SRC.find("async fn operator_funding_with(").unwrap();
    let body = &SRC[at..at + 4500];
    assert!(body.contains("let rpc_chains = self.figure_later_networks(routes.as_ref());"));
    assert!(body.contains("let later = self.with_chosen_connections(async {"));
    assert!(body.contains("&self.figure_later_networks(routes.as_ref()),"));
    assert!(!body.contains("rpc_urls.keys().cloned().collect()"));
}

/// In a fixture build the default for a chosen network is the local fork the
/// references point at, never the real network; an override that isn't all
/// loopback leaves the network out; without an override the public default
/// stays.
#[tokio::test]
async fn a_fixture_build_prices_a_chosen_network_on_its_fork_never_the_real_one() {
    let dir = tempfile::tempdir().unwrap();
    let settings = crate::tools::tests::offline_service(dir.path())
        .await
        .settings();
    let chosen = ["hyperevm".to_string(), "arbitrum".to_string()];
    let fork = "http://127.0.0.1:18701".to_string();
    let got = default_connections_with(&settings, &chosen, |c| match c {
        "hyperevm" => Some(vec![fork.clone()]),
        "arbitrum" => Some(vec![]),
        _ => None,
    });
    assert_eq!(got, vec![("hyperevm".to_string(), vec![fork.clone()])]);
    // No override (a release build): the public default.
    let release = default_connections_with(&settings, &chosen, |_| None);
    let public: Vec<String> = crate::kit_chain::public_rpcs_for("hyperevm")
        .into_iter()
        .map(str::to_string)
        .collect();
    assert_eq!(release[0], ("hyperevm".to_string(), public));
    // The production entry point takes the override only in a fixture build;
    // a plain test build has none.
    #[cfg(not(feature = "acceptance-fixtures"))]
    assert_eq!(
        default_connections(&settings, &chosen),
        default_connections_with(&settings, &chosen, |_| None)
    );
    // A fixture build without the override never falls back to the public default.
    #[cfg(feature = "acceptance-fixtures")]
    if crate::acceptance_fixtures::reference_override("hyperevm") == Some(vec![])
        && crate::acceptance_fixtures::reference_override("arbitrum") == Some(vec![])
    {
        assert!(default_connections(&settings, &chosen).is_empty());
    }
}
