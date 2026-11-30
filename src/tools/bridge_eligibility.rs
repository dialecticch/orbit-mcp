//! Read-only evidence for a copyable add-chain prompt, never a transfer quote.
use super::Service;
use crate::{
    bridges::{metadata, metadata_rpc},
    chain::{
        RootProvider,
        module::{IBridgeEncoder, IERC20, IMakinaXModule, ISafe},
    },
    instructions::InstructionLibrary,
    packages::registry::{InstalledPackage, PackageRegistry},
    settings::{MachineConfig, Settings},
    watchdog_settings::Identity,
};
use alloy::{
    primitives::{B256, U256, keccak256},
    providers::Provider,
};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{collections::BTreeMap, time::Duration};

#[derive(Clone, Debug, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct Args {
    pub source: Identity,
    pub destination: Identity,
}

fn selected(settings: &Settings, identity: &Identity) -> Result<MachineConfig, String> {
    let cfg = settings
        .machines
        .get(&identity.safe)
        .ok_or("Bridge Safe is no longer configured")?;
    if cfg.safe != identity.expected_safe
        || cfg.safe.is_zero()
        || cfg.module.is_zero()
        || crate::chain::chain_id_for(&cfg.chain) != Some(identity.expected_chain_id)
        || cfg.rootfile.is_none()
    {
        return Err(
            "Bridge Safe, chain, module or configured root is unavailable or changed".into(),
        );
    }
    Ok(cfg.clone())
}

fn root(
    libraries: &BTreeMap<String, InstructionLibrary>,
    identity: &Identity,
) -> Result<B256, String> {
    libraries
        .get(&identity.safe)
        .filter(|library| !library.is_placeholder())
        .map(InstructionLibrary::root)
        .filter(|value| *value != B256::ZERO)
        .ok_or("Bridge Safe has no active loaded instruction library".into())
}

fn package_revision(packages: &[InstalledPackage]) -> Result<B256, String> {
    serde_json::to_vec(packages)
        .map(keccak256)
        .map_err(|_| "Installed bridge package evidence is unreadable".into())
}

fn context(settings: &Settings, args: &Args) -> Result<Value, String> {
    let source = selected(settings, &args.source)?;
    let destination = selected(settings, &args.destination)?;
    if args.source.expected_chain_id == args.destination.expected_chain_id {
        return Err("Bridge source and destination must be different chains".into());
    }
    Ok(json!({
        "source": source, "destination": destination,
        "sourceRpc": settings.rpc_urls.get(&source.chain),
        "destinationRpc": settings.rpc_urls.get(&destination.chain),
        "state": settings.state_dir(), "registry": settings.registry_dir()
    }))
}

fn scope(identity: &Identity, cfg: &MachineConfig) -> Value {
    json!({"safe":identity.safe,"chain":crate::kit_chain::canonicalize(&cfg.chain),
        "chainId":identity.expected_chain_id,"address":cfg.safe})
}

fn unchanged(
    before: &Value,
    after: &Value,
    roots: [B256; 2],
    current_roots: [B256; 2],
    revision: B256,
    current_revision: B256,
) -> Result<(), String> {
    if before != after || roots != current_roots || revision != current_revision {
        return Err(
            "Bridge Safe, RPC, root or package context changed during verification; refresh".into(),
        );
    }
    Ok(())
}

async fn active_module(
    provider: &RootProvider,
    cfg: &MachineConfig,
    loaded: B256,
    block: u64,
) -> Result<(), String> {
    for address in [cfg.safe, cfg.module] {
        if provider
            .get_code_at(address)
            .block_id(block.into())
            .await
            .map_err(|_| "Bridge Safe/module code could not be read")?
            .is_empty()
        {
            return Err("Bridge Safe or module has no deployed code".into());
        }
    }
    if !ISafe::new(cfg.safe, provider)
        .isModuleEnabled(cfg.module)
        .block(block.into())
        .call()
        .await
        .map_err(|_| "Bridge module binding could not be verified")?
    {
        return Err("Bridge module is not enabled on the selected Safe".into());
    }
    let module = IMakinaXModule::new(cfg.module, provider);
    let onchain = module
        .allowedInstrRoot()
        .block(block.into())
        .call()
        .await
        .map_err(|_| "Bridge module root could not be verified")?;
    if !crate::instructions::verify::matches(loaded, onchain) {
        return Err("Bridge Safe's loaded root is not the active on-chain root".into());
    }
    if module
        .paused()
        .block(block.into())
        .call()
        .await
        .map_err(|_| "Bridge pause state is unknown")?
        || module
            .suspendedByProvider()
            .block(block.into())
            .call()
            .await
            .map_err(|_| "Bridge suspension state is unknown")?
    {
        return Err("Bridge module is paused or suspended".into());
    }
    Ok(())
}

async fn observe(
    source: &RootProvider,
    destination: &RootProvider,
    configs: [&MachineConfig; 2],
    roots: [B256; 2],
    route: &metadata::Route,
) -> Result<U256, String> {
    // Native bridge sends have no Merkle leaf: reuse the signed route verifier
    // and inspect active module controls.
    let (sb, db) = metadata_rpc::verify_route(source, destination, Some(configs[0].module), route)
        .await
        .map_err(|_| "Signed bridge deployment or route could not be verified")?;
    active_module(source, configs[0], roots[0], sb).await?;
    active_module(destination, configs[1], roots[1], db).await?;
    let module = IMakinaXModule::new(configs[0].module, source);
    // CCTP has no route table. The encoder answers `getCctpDomain(chainId)`
    // with the Circle domain it will send to, which must equal the signed
    // deployment's domain. Compared for equality, never for non-zero: mainnet's
    // Circle domain is 0. `bridges::metadata` is CCTP-only by construction.
    match IBridgeEncoder::new(route.source.encoder, source)
        .getCctpDomain(U256::from(route.to_chain))
        .block(sb.into())
        .call()
        .await
    {
        Ok(domain) if domain == route.destination.domain => {}
        Ok(domain) => {
            return Err(format!(
                "Signed bridge route expects CCTP domain {} for chain {}, but the active encoder \
                 sends to domain {domain}",
                route.destination.domain, route.to_chain
            ));
        }
        Err(e) => {
            // Keep the decoded reason: only a named revert is a fact about the
            // route; a bare revert or transport failure is not.
            let decoded = crate::chain::taxonomy::decode_contract_error(&e);
            return Err(if decoded.code == "cctp_domain_not_registered" {
                // Names who must act: the domain mapping is
                // `who: makina` in every manifest, so no owner call can supply it.
                format!(
                    "Signed bridge route to chain {} is not registered on the active encoder \
                     (CctpDomainNotRegistered) — this registration is Makina's to make on the \
                     encoder, and nothing in your owner batch can supply it; your part of the \
                     setup may already be complete",
                    route.to_chain
                )
            } else {
                format!(
                    "CCTP domain for chain {} could not be read from the active encoder: {}",
                    route.to_chain, decoded.explanation
                )
            });
        }
    }
    if !module
        .isWhitelistedRecipient(U256::from(route.to_chain), configs[1].safe)
        .block(sb.into())
        .call()
        .await
        .map_err(|_| "Bridge recipient permission is unknown")?
    {
        return Err(
            "Destination Safe is not an allowed bridge recipient — this is your owner \
                    batch's call (addRecipient), which generate_onboarding_batch and compose_root \
                    include when the destination Safe is configured"
                .into(),
        );
    }
    if module
        .getMaxBridgeLossBps(route.source.bridge_id)
        .block(sb.into())
        .call()
        .await
        .map_err(|_| "Bridge loss cap is unknown")?
        .is_zero()
    {
        return Err(
            "The active module bridge loss cap is zero — this is your owner batch's call \
                    (setMaxBridgeLossBps), prefilled from the curator's suggestion"
                .into(),
        );
    }
    IERC20::new(route.source.usdc, source)
        .balanceOf(configs[0].safe)
        .block(sb.into())
        .call()
        .await
        .map_err(|_| "Canonical source USDC balance is unknown".into())
}

fn result(
    args: &Args,
    configs: [&MachineConfig; 2],
    balance: U256,
    started: chrono::DateTime<chrono::Utc>,
    now: chrono::DateTime<chrono::Utc>,
) -> Result<Value, String> {
    let expires = started + chrono::Duration::seconds(30);
    if now < started || now >= expires {
        return Err("Bridge observations expired; refresh before displaying the prompt".into());
    }
    // The source balance is reported beside the route, never as a second
    // verdict about it: every way a route can be unavailable returns `Err`
    // before this point. No balance minimum applies here; limits belong to
    // Circle, the module (`maxBridgeLossBps`) and the signed manifest.
    Ok(
        json!({"source":scope(&args.source, configs[0]),"destination":scope(&args.destination, configs[1]),
        "canonicalUsdc":true,"balanceRaw":balance.to_string(),"decimals":6,
        "routeAvailable":true,"expiresAt":expires.to_rfc3339(),
        "reason":Value::Null}),
    )
}

impl Service {
    pub(crate) async fn bridge_eligibility(&self, args: Args) -> Result<Value, String> {
        let started = chrono::Utc::now();
        tokio::time::timeout(Duration::from_secs(25), async {
            let settings = self.settings();
            let captured = context(&settings, &args)?;
            let source = selected(&settings, &args.source)?;
            let destination = selected(&settings, &args.destination)?;
            let libraries = self.libraries();
            let roots = [
                root(&libraries, &args.source)?,
                root(&libraries, &args.destination)?,
            ];
            let packages = PackageRegistry::new(settings.registry_dir())
                .list(&args.source.safe)
                .map_err(|_| "Installed bridge packages could not be read")?;
            let revision = package_revision(&packages)?;
            let scope = crate::bridges::selection::BridgeScope::for_machine(
                &self.providers(),
                &source,
                &packages,
            )
            .await;
            let route = metadata::route_from_installed(
                &packages,
                &settings.packages.trusted_curators,
                &scope,
                args.source.expected_chain_id,
                args.destination.expected_chain_id,
            )
            .map_err(|refusal| {
                // An install that only needs checking again says so, with its
                // next step; anything else keeps the plain sentence.
                if crate::packages::registry::is_reverification(&refusal) {
                    refusal
                } else {
                    "No supported signed CCTP route is installed for these chains".into()
                }
            })?;
            let providers = self.providers();
            for cfg in [&source, &destination] {
                if providers.endpoints(&cfg.chain).map(<[String]>::to_vec)
                    != settings.rpc_urls.get(&cfg.chain).map(|value| value.list())
                {
                    return Err("Bridge RPC configuration is pending reload".into());
                }
            }
            let balance = observe(
                providers
                    .get(&source.chain)
                    .map_err(|_| "Source RPC unavailable")?,
                providers
                    .get(&destination.chain)
                    .map_err(|_| "Destination RPC unavailable")?,
                [&source, &destination],
                roots,
                &route,
            )
            .await?;
            let current = self.settings();
            let current_libraries = self.libraries();
            let current_packages = PackageRegistry::new(current.registry_dir())
                .list(&args.source.safe)
                .map_err(|_| "Installed bridge packages changed or became unreadable")?;
            unchanged(
                &captured,
                &context(&current, &args)?,
                roots,
                [
                    root(&current_libraries, &args.source)?,
                    root(&current_libraries, &args.destination)?,
                ],
                revision,
                package_revision(&current_packages)?,
            )?;
            result(
                &args,
                [&source, &destination],
                balance,
                started,
                chrono::Utc::now(),
            )
        })
        .await
        .map_err(|_| "Bridge eligibility could not be verified before its deadline")?
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloy::{
        primitives::Address, providers::ProviderBuilder, sol_types::SolValue,
        transports::mock::Asserter,
    };

    #[tokio::test]
    async fn service_refuses_unknown_scopes_without_creating_bridge_state() {
        let dir = tempfile::tempdir().unwrap();
        let service = crate::tools::tests::offline_service(dir.path()).await;
        let before = std::fs::read_dir(dir.path()).unwrap().count();
        let (_, args) = fixture(&routes().remove(0));
        assert!(
            service
                .bridge_eligibility(args)
                .await
                .unwrap_err()
                .contains("no longer configured")
        );
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), before);
    }

    fn routes() -> Vec<metadata::Route> {
        let value: Value = serde_json::from_str(include_str!(
            "../../tests/fixtures/cctp-six-paths.unsigned.json"
        ))
        .unwrap();
        let config: metadata::BridgeConfiguration =
            serde_json::from_value(value["bridge_configuration"].clone()).unwrap();
        config
            .paths
            .iter()
            .map(|path| config.route(path.from_chain, path.to_chain).unwrap())
            .collect()
    }
    fn chain(id: u64) -> &'static str {
        match id {
            1 => "mainnet",
            8453 => "base",
            999 => "hyperevm",
            _ => panic!("fixture chain"),
        }
    }
    fn fixture(route: &metadata::Route) -> (Settings, Args) {
        let settings = serde_json::from_value(json!({"safes":{
            "source":{"chain":chain(route.from_chain),"safe":Address::repeat_byte(1),"module":Address::repeat_byte(2),"rootfile":"local:/no-read-source"},
            "destination":{"chain":chain(route.to_chain),"safe":Address::repeat_byte(3),"module":Address::repeat_byte(4),"rootfile":"local:/no-read-destination"}
        },"rpc_urls":{chain(route.from_chain):"http://127.0.0.1:1/private-token",chain(route.to_chain):"http://127.0.0.1:2"}})).unwrap();
        let args = Args {
            source: Identity {
                safe: "source".into(),
                expected_safe: Address::repeat_byte(1),
                expected_chain_id: route.from_chain,
            },
            destination: Identity {
                safe: "destination".into(),
                expected_safe: Address::repeat_byte(3),
                expected_chain_id: route.to_chain,
            },
        };
        (settings, args)
    }
    fn word(value: impl SolValue) -> String {
        alloy::hex::encode_prefixed(value.abi_encode())
    }
    fn provider(responses: &[String]) -> RootProvider {
        let mock = Asserter::new();
        for response in responses {
            mock.push_success(response);
        }
        ProviderBuilder::new().connect_mocked_client(mock).erased()
    }
    fn endpoint(chain: u64, deployment: &metadata::Deployment) -> Vec<String> {
        vec![
            format!("0x{chain:x}"),
            "0x2a".into(),
            "0x01".into(),
            "0x01".into(),
            "0x01".into(),
            word(U256::from(deployment.domain)),
            word(U256::from(1)),
            word(deployment.message_transmitter),
            word(U256::from(6)),
        ]
    }
    fn active(root: B256) -> Vec<String> {
        vec![
            "0x01".into(),
            "0x01".into(),
            word(true),
            word(root),
            word(false),
            word(false),
        ]
    }
    fn answers(route: &metadata::Route) -> (Vec<String>, Vec<String>) {
        let mut source = endpoint(route.from_chain, &route.source);
        source.extend([
            word(route.source.registry),
            word(route.source.encoder),
            word(route.source.token_messenger),
            word(U256::from(route.destination.domain)),
            word(route.destination.token_messenger.into_word()),
        ]);
        let mut destination = endpoint(route.to_chain, &route.destination);
        destination.extend([
            word(route.source.token_messenger.into_word()),
            word(Address::repeat_byte(0x77)),
            word(route.destination.usdc),
        ]);
        source.extend(active(B256::repeat_byte(5)));
        destination.extend(active(B256::repeat_byte(6)));
        source.extend([
            // getCctpDomain(to_chain): the SIGNED destination domain, exactly.
            // For a route into mainnet this word is zero and must pass.
            word(U256::from(route.destination.domain)),
            word(true),
            word(U256::from(50)),
            word(U256::from(10_000_000)),
        ]);
        (source, destination)
    }
    #[tokio::test]
    async fn all_six_signed_route_shapes_use_real_read_verifier_without_writes() {
        for route in routes() {
            let (settings, args) = fixture(&route);
            let (source, destination) = answers(&route);
            let balance = observe(
                &provider(&source),
                &provider(&destination),
                [
                    &settings.machines["source"],
                    &settings.machines["destination"],
                ],
                [B256::repeat_byte(5), B256::repeat_byte(6)],
                &route,
            )
            .await
            .unwrap();
            assert_eq!(balance, U256::from(10_000_000));
            let now = chrono::Utc::now();
            let output = result(
                &args,
                [
                    &settings.machines["source"],
                    &settings.machines["destination"],
                ],
                balance,
                now,
                now,
            )
            .unwrap();
            assert_eq!(output["routeAvailable"], true);
            assert_eq!(output["source"]["chainId"], route.from_chain);
            assert_eq!(output["destination"]["chainId"], route.to_chain);
            assert_eq!(output["balanceRaw"], "10000000");
            assert!(!output.to_string().contains("private-token"));
        }
    }
    #[tokio::test]
    async fn unrooted_disabled_paused_unknown_and_inactive_controls_refuse() {
        let route = routes().remove(0);
        let (settings, _) = fixture(&route);
        let (source, destination) = answers(&route);
        let roots = [B256::repeat_byte(5), B256::repeat_byte(6)];
        for (source_side, index, bad) in [
            (true, 0, "0xffff".into()),
            (true, 14, "0x".into()),
            (true, 16, word(false)),
            (true, 17, word(B256::ZERO)),
            (true, 18, word(true)),
            (true, 19, word(true)),
            // The encoder sends to a different domain than the signed route
            // names. Not `word(false)`: zero is correct for a route into mainnet.
            (true, 20, word(U256::from(route.destination.domain + 1))),
            (true, 21, word(false)),
            (true, 22, word(U256::ZERO)),
            (true, 23, "0x".into()),
            (false, 14, word(false)),
            (false, 15, word(B256::ZERO)),
        ] {
            let mut s = source.clone();
            let mut d = destination.clone();
            if source_side {
                s[index] = bad;
            } else {
                d[index] = bad;
            }
            assert!(
                observe(
                    &provider(&s),
                    &provider(&d),
                    [
                        &settings.machines["source"],
                        &settings.machines["destination"]
                    ],
                    roots,
                    &route
                )
                .await
                .is_err(),
                "side {source_side} index {index}"
            );
        }
    }
    /// A revert with data. `push_failure_msg` builds an internal error carrying
    /// a string, so `as_revert_data()` sees nothing and the named path would
    /// never be exercised.
    fn revert_payload(encoded: &[u8]) -> alloy::rpc::json_rpc::ErrorPayload {
        alloy::rpc::json_rpc::ErrorPayload {
            code: 3,
            message: "execution reverted".into(),
            data: Some(
                serde_json::value::to_raw_value(&format!("0x{}", alloy::hex::encode(encoded)))
                    .unwrap(),
            ),
        }
    }
    enum Fail {
        Payload(alloy::rpc::json_rpc::ErrorPayload),
        Transport(&'static str),
    }
    /// Answers normally up to `index`, then fails that read as `how`.
    fn failing_at(responses: &[String], index: usize, how: Fail) -> RootProvider {
        let mock = Asserter::new();
        for response in &responses[..index] {
            mock.push_success(response);
        }
        match how {
            Fail::Payload(p) => mock.push_failure(p),
            Fail::Transport(msg) => mock.push_failure_msg(msg),
        }
        ProviderBuilder::new().connect_mocked_client(mock).erased()
    }

    /// The signed fixture has routes into mainnet, whose Circle domain is 0.
    /// Those must pass: zero is a real answer, not an absence. The fixture must
    /// actually contain such a route.
    #[tokio::test]
    async fn a_route_into_mainnet_answers_domain_zero_and_passes() {
        let into_mainnet: Vec<_> = routes().into_iter().filter(|r| r.to_chain == 1).collect();
        assert!(
            !into_mainnet.is_empty(),
            "the fixture must include a route into mainnet, or this proves nothing"
        );
        for route in into_mainnet {
            assert_eq!(route.destination.domain, 0, "mainnet's Circle domain is 0");
            let (settings, _) = fixture(&route);
            let (source, destination) = answers(&route);
            assert_eq!(source[20], word(U256::ZERO), "the domain read answers zero");
            observe(
                &provider(&source),
                &provider(&destination),
                [
                    &settings.machines["source"],
                    &settings.machines["destination"],
                ],
                [B256::repeat_byte(5), B256::repeat_byte(6)],
                &route,
            )
            .await
            .unwrap_or_else(|e| {
                panic!(
                    "route {}->{} refused: {e}",
                    route.from_chain, route.to_chain
                )
            });
        }
    }

    /// Three ways the domain read can fail, and only one is a fact about the
    /// route: the named revert. A bare revert with empty data is what the
    /// encoder returns for a missing selector, and a transport failure is the RPC.
    #[tokio::test]
    async fn only_a_named_revert_is_reported_as_not_registered() {
        use alloy::sol_types::SolError;
        let route = routes().remove(0);
        let (settings, _) = fixture(&route);
        let (source, destination) = answers(&route);
        let named = crate::chain::taxonomy::IMakinaXErrors::CctpDomainNotRegistered {}.abi_encode();
        for (label, how, is_a_fact_about_the_route) in [
            (
                "named CctpDomainNotRegistered",
                Fail::Payload(revert_payload(&named)),
                true,
            ),
            (
                "bare revert, empty data",
                Fail::Payload(revert_payload(&[])),
                false,
            ),
            (
                "transport failure",
                Fail::Transport("connection refused"),
                false,
            ),
        ] {
            let err = observe(
                &failing_at(&source, 20, how),
                &provider(&destination),
                [
                    &settings.machines["source"],
                    &settings.machines["destination"],
                ],
                [B256::repeat_byte(5), B256::repeat_byte(6)],
                &route,
            )
            .await
            .expect_err(label);
            if is_a_fact_about_the_route {
                assert!(
                    err.contains("is not registered") && err.contains("CctpDomainNotRegistered"),
                    "{label}: {err}"
                );
            } else {
                assert!(
                    err.contains("could not be read") && !err.contains("not registered"),
                    "{label} must not be reported as a registration verdict: {err}"
                );
            }
        }
    }

    /// A disagreement between the signed deployment and the chain names BOTH
    /// domains, so the reader can see which side to doubt.
    #[tokio::test]
    async fn a_domain_mismatch_names_both_domains() {
        let route = routes().remove(0);
        let (settings, _) = fixture(&route);
        let (mut source, destination) = answers(&route);
        let expected = route.destination.domain;
        source[20] = word(U256::from(expected + 1));
        let err = observe(
            &provider(&source),
            &provider(&destination),
            [
                &settings.machines["source"],
                &settings.machines["destination"],
            ],
            [B256::repeat_byte(5), B256::repeat_byte(6)],
            &route,
        )
        .await
        .unwrap_err();
        assert!(
            err.contains(&format!("domain {expected} "))
                && err.contains(&format!("domain {}", expected + 1)),
            "{err}"
        );
    }

    #[test]
    fn balances_and_expiry_are_exact_not_rounded_or_extended() {
        let route = routes().remove(0);
        let (settings, args) = fixture(&route);
        let configs = [
            &settings.machines["source"],
            &settings.machines["destination"],
        ];
        let start = chrono::Utc::now();
        for raw in [0, 1, 9_999_999, 10_000_000] {
            let output = result(
                &args,
                configs,
                U256::from(raw),
                start,
                start + chrono::Duration::seconds(24),
            )
            .unwrap();
            // The route's availability does not depend on how much is in the
            // Safe. A 1 USDC balance is a 1 USDC transfer, not a closed route.
            assert_eq!(output["routeAvailable"], true, "balance {raw}");
            assert_eq!(output["reason"], serde_json::Value::Null, "balance {raw}");
            assert_eq!(output["balanceRaw"], raw.to_string());
            assert_eq!(
                output["expiresAt"],
                (start + chrono::Duration::seconds(30)).to_rfc3339()
            );
        }
        assert!(
            result(
                &args,
                configs,
                U256::MAX,
                start,
                start + chrono::Duration::seconds(30)
            )
            .is_err()
        );
        assert!(
            result(
                &args,
                configs,
                U256::MAX,
                start,
                start - chrono::Duration::seconds(1)
            )
            .is_err()
        );
    }
    #[test]
    fn exact_safe_chain_and_configured_root_are_required() {
        let route = routes().remove(0);
        let (mut settings, args) = fixture(&route);
        assert!(context(&settings, &args).is_ok());
        let mut wrong = args.clone();
        wrong.source.expected_safe = Address::repeat_byte(9);
        assert!(context(&settings, &wrong).is_err());
        wrong = args.clone();
        wrong.destination.expected_chain_id = route.from_chain;
        assert!(context(&settings, &wrong).is_err());
        wrong = args.clone();
        wrong.destination = wrong.source.clone();
        assert!(context(&settings, &wrong).is_err());
        settings.machines.get_mut("source").unwrap().rootfile = None;
        assert!(context(&settings, &args).is_err());
        assert!(root(&BTreeMap::new(), &args.source).is_err());
        let mut libraries = BTreeMap::new();
        libraries.insert("source".into(), InstructionLibrary::empty("unrooted"));
        assert!(root(&libraries, &args.source).is_err());
    }
    #[test]
    fn context_changes_across_reads_are_rejected() {
        let route = routes().remove(0);
        let (settings, args) = fixture(&route);
        let before = context(&settings, &args).unwrap();
        let roots = [B256::repeat_byte(5), B256::repeat_byte(6)];
        let revision = B256::repeat_byte(7);
        assert!(unchanged(&before, &before, roots, roots, revision, revision).is_ok());
        let mut changed = settings.clone();
        changed.machines.get_mut("source").unwrap().module = Address::repeat_byte(9);
        assert!(
            unchanged(
                &before,
                &context(&changed, &args).unwrap(),
                roots,
                roots,
                revision,
                revision
            )
            .is_err()
        );
        changed = settings.clone();
        changed.rpc_urls.insert(
            chain(route.from_chain).into(),
            crate::settings::Endpoints::One("http://127.0.0.1:9".into()),
        );
        assert!(
            unchanged(
                &before,
                &context(&changed, &args).unwrap(),
                roots,
                roots,
                revision,
                revision
            )
            .is_err()
        );
        assert!(
            unchanged(
                &before,
                &before,
                roots,
                [roots[0], B256::repeat_byte(9)],
                revision,
                revision
            )
            .is_err()
        );
        assert!(unchanged(&before, &before, roots, roots, revision, B256::ZERO).is_err());
    }
    #[test]
    fn missing_disabled_or_wrong_direction_signed_routes_are_not_inferred() {
        assert!(
            metadata::route_from_installed(
                &[],
                &Default::default(),
                &crate::bridges::selection::BridgeScope::Published,
                1,
                8453
            )
            .is_err()
        );
        let mut value: Value = serde_json::from_str(include_str!(
            "../../tests/fixtures/cctp-six-paths.unsigned.json"
        ))
        .unwrap();
        value["verification"]["manifest_sig"] = json!("synthetic-not-a-signature");
        let mut manifest: crate::packages::PackageManifest = serde_json::from_value(value).unwrap();
        let configuration = manifest.bridge_configuration.as_mut().unwrap();
        for path in &mut configuration.paths {
            path.enabled = false;
        }
        manifest.bridges.clear();
        let package = InstalledPackage {
            package_id: manifest.package_id.clone(),
            version: manifest.version.clone(),
            installed_at_unix: 0,
            api_key: None,
            content_hash: Some("synthetic".into()),
            signed_manifest: None,
            manifest,
        };
        assert!(
            metadata::route_from_installed(
                &[package],
                &Default::default(),
                &crate::bridges::selection::BridgeScope::Published,
                1,
                8453
            )
            .is_err()
        );
    }
}
