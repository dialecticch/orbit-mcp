//! Read-only remaining-funding arithmetic. Unknown components never become zero.
// Needed only by this file's own `#[cfg(test)]` submodules (via `use super::*`),
// which the unused-import lint does not see through for an anonymous trait import.
#[allow(unused_imports)]
use crate::chain::ProvidersExt as _;
use alloy::primitives::U256;
use serde_json::{Value, json};

pub fn reserves(price: u128) -> Option<(U256, U256)> {
    if price == 0
        || price
            > u128::MAX
                / (crate::setup::ACTION_GAS_UNITS * crate::setup::OPERATOR_ACTION_RESERVE * 2)
    {
        return None;
    }
    Some((
        crate::setup::gas_floor_wei(crate::setup::GasRole::Operator, price),
        crate::setup::gas_floor_wei(crate::setup::GasRole::Guardian, price),
    ))
}

/// The one clause an unpriced row says. The machinery behind it is kept verbatim
/// under Technical details.
pub const UNPRICED_ROW: &str = "Couldn't be priced yet, so this total may be low.";

/// Keep the host's single next instruction consistent with the selected chain's
/// authoritative driver. Other chains and earlier input/backup questions win.
pub fn align_chat_next(body: &mut Value, chain: &str) {
    if body["current"] == "prepare_selected_packages"
        && body["quick_setup"][chain]["next"]["state"] == "batch_proposed"
    {
        body["quick_setup"][chain]["next"]["why"] = body["next"].clone();
        body["quick_setup"][chain]["next"]["next_action"] = body["next"].clone();
        return;
    }
    if body["quick_setup"][chain]["next"]["kind"] != "needs_person"
        || body["quick_setup"][chain]["next"]["state"] != "operator_ready"
    {
        return;
    }
    let ask = super::quick_setup::fund_the_operator_from(chain, &body["operator_funding"]);
    body["quick_setup"][chain]["next"]["why"] = json!(ask);
    // Under an approved spending plan nobody is asked.
    body["quick_setup"][chain]["next"]["next_action"] =
        if body["operator_funding"]["gas_route_offer"]["funding_plan"] == true {
            json!(ask)
        } else {
            json!(format!("you: {ask}"))
        };
    if body["current"] == "deploy" {
        body["next"] = json!(ask);
        if let Some(words) =
            super::quick_setup::gas_ask_for_the_owner(chain, &body["operator_funding"])
        {
            body["tell_the_user"] = json!(words);
        }
        let offer = &body["operator_funding"]["gas_route_offer"];
        let plan_goes_on =
            offer["funding_plan"] == true && offer["reason"] == "route_price_pending";
        body["summary"] = json!(if plan_goes_on {
            "Next: Orbit moves the gas with the spending plan you approved. You don't need to send anything."
        } else {
            "Next: add gas to your agent's wallet so Orbit can create your Safe."
        });
        if body["rail"].is_object() {
            body["rail"]["next"] = json!(ask);
        }
    }
}

/// What a component is called in front of a person: sentence fragments, not field
/// names.
pub fn plain_name(name: &str) -> &'static str {
    match name {
        "remaining_setup_fees" => "sending your setup approval",
        "next_safe_deployment_fee" => "creating the Safe",
        "protection_fees" => "turning on protection",
        "guardian_principal" => "the guardian's gas",
        "operator_reserve" => "the agent's action reserve",
        "credential_allowance" => "package access",
        "credential_preparation" => "preparing package access",
        "package_access" => "package access",
        "later_chains_gas" => "gas for your other networks",
        _ => "part of this setup",
    }
}

#[derive(Clone)]
pub struct Component {
    pub name: &'static str,
    pub amount: Option<U256>,
    pub note: String,
    /// The plain name, for the row a person reads.
    pub label: &'static str,
    /// The diagnostic, verbatim, for Technical details only; never concatenated
    /// into `note`.
    pub detail: Option<String>,
}
impl Component {
    pub fn known(name: &'static str, amount: U256, note: impl Into<String>) -> Self {
        Self {
            name,
            amount: Some(amount),
            note: note.into(),
            label: plain_name(name),
            detail: None,
        }
    }
    /// An unpriced component. The argument is the diagnostic (why it could not be
    /// priced), kept for Technical details and not shown on the row.
    pub fn unknown(name: &'static str, detail: impl Into<String>) -> Self {
        Self {
            name,
            amount: None,
            note: UNPRICED_ROW.to_string(),
            label: plain_name(name),
            detail: Some(detail.into()),
        }
    }
}

/// The same fact as a standalone sentence for a surface with no rows, naming what
/// is missing: "Sending your setup approval couldn't be priced yet, so this total
/// may be low."
pub fn unpriced_sentence(components: &[Component]) -> Option<String> {
    let names: Vec<&str> = components
        .iter()
        .filter(|c| c.amount.is_none())
        .map(|c| c.label)
        .collect();
    let (first, rest) = names.split_first()?;
    let mut list = String::new();
    let mut chars = first.chars();
    if let Some(c) = chars.next() {
        list.extend(c.to_uppercase());
        list.push_str(chars.as_str());
    }
    for (i, name) in rest.iter().enumerate() {
        list.push_str(if i + 1 == rest.len() { " and " } else { ", " });
        list.push_str(name);
    }
    Some(format!(
        "{list} couldn't be priced yet, so this total may be low."
    ))
}

pub fn summarize(balance: Option<U256>, components: &[Component]) -> Value {
    let known = components
        .iter()
        .filter_map(|c| c.amount)
        .try_fold(U256::ZERO, |a, b| a.checked_add(b));
    let complete = known.is_some() && components.iter().all(|c| c.amount.is_some());
    let required = known.filter(|_| complete);
    json!({
        "kind":"gas_reserve", "basis":"remaining_work_estimate", "estimated":true,
        "status":if complete && balance.is_some() { "estimated" } else { "partial" },
        "balance_wei":balance.map(|v|v.to_string()),
        "required_total_wei":required.map(|v|v.to_string()),
        "reserve_wei":required.map(|v|v.to_string()),
        "shortfall_wei":required.zip(balance).map(|(r,b)|r.saturating_sub(b).to_string()),
        "known_required_wei":known.map(|v|v.to_string()),
        "known_shortfall_wei":known.zip(balance).map(|(r,b)|r.saturating_sub(b).to_string()),
        "components":components.iter().map(|c|json!({"name":c.name,"label":c.label,"amount_wei":c.amount.map(|v|v.to_string()),"note":c.note,"detail":c.detail})).collect::<Vec<_>>(),
        "unpriced_note":unpriced_sentence(components),
        "package_costs":"not_quoted", "additional_assets":[],
        // The subscription sentence is fixed wording.
        "note":"Estimate at current gas prices; refresh before funding. It includes sending your setup approval, which your agent pays for. Your plan's subscription is paid separately, from your wallet. Unpriced costs are excluded from the known minimum."
    })
}

/// What pricing the first Safe deployment found.
#[derive(Debug, PartialEq, Eq)]
pub enum DeploymentFee {
    Priced(U256),
    /// The deterministic Safe for this operator already has code: there is
    /// nothing to create, so there is no row and no "failed".
    AlreadyDeployed,
}

/// Keep diagnostics out of the arithmetic: failure still contributes no known
/// cost, and an existing Safe contributes no row at all.
pub fn first_deployment_component(result: Result<DeploymentFee, String>) -> Option<Component> {
    match result {
        Ok(DeploymentFee::AlreadyDeployed) => None,
        Ok(DeploymentFee::Priced(fee)) => Some(Component::known(
            "next_safe_deployment_fee",
            fee,
            "Current estimate for the first Safe deployment only; the later setup calls are their own row",
        )),
        // The row says one clause; the estimator's own words are kept whole for
        // Technical details, redacted but otherwise untouched.
        Err(error) => Some(Component::unknown(
            "next_safe_deployment_fee",
            safe_diagnostic(&error),
        )),
    }
}

/// Does the operator's deterministic Safe already exist? `None` when it cannot be
/// read, which never counts as yes.
#[cfg(feature = "write")]
async fn safe_already_deployed(
    provider: &crate::chain::RootProvider,
    seed: &super::deploy::SafeSeed,
) -> Option<bool> {
    use alloy::providers::Provider;
    alloy::sol! {
        #[sol(rpc)]
        interface IFactoryCode { function proxyCreationCode() external pure returns (bytes); }
    }
    let code = IFactoryCode::new(super::deploy::SAFE_PROXY_FACTORY, provider)
        .proxyCreationCode()
        .call()
        .await
        .ok()?;
    let predicted = seed.predict_pinned(&code).ok()?;
    Some(!provider.get_code_at(predicted).await.ok()?.is_empty())
}

pub(crate) fn safe_diagnostic(error: &str) -> String {
    // This vetted text redactor handles URLs embedded in structured errors,
    // query/userinfo credentials, and secret-looking values outside URLs.
    // Its added final newline is useful for files, not a scalar UI note.
    crate::support_bundle::redact_text(error)
        .0
        .trim_end_matches('\n')
        .to_string()
}

/// The gas budgeted for handing a Safe created the earlier way (owned by the agent's
/// key) to the owner's wallets: `execTransaction` of the handover batch, one wallet
/// added per owner and the agent's key removed. 115,339 gas measured on an Ethereum
/// fork for one wallet; about twice that leaves room for several. A budget priced at
/// the live gas price, never a quote.
#[cfg(feature = "write")]
pub const EARLIER_RELEASE_HANDOVER_GAS: u64 = 240_000;
/// Its calldata, for the L1 data fee on rollups (a few wallets).
#[cfg(feature = "write")]
pub const EARLIER_RELEASE_HANDOVER_CALLDATA_BYTES: usize = 1_024;

/// Price only the concrete first deployment call. Later calls need deployed
/// state, so success here never makes the entire setup budget complete.
#[cfg(feature = "write")]
pub async fn first_deployment_fee(
    provider: &crate::chain::RootProvider,
    // The recorded owner wallets, or before they're recorded a one-owner stand-in
    // (`SafeSeed::fee_stand_in`) that only prices the call.
    seed: &super::deploy::SafeSeed,
    chain_id: u64,
    price: u128,
) -> Result<DeploymentFee, String> {
    let operator = seed.operator;
    use alloy::{network::TransactionBuilder, providers::Provider, sol_types::SolCall};
    alloy::sol! {
        function createProxyWithNonce(address singleton, bytes initializer, uint256 saltNonce) external returns (address proxy);
    }
    // A network added by an install whose Safe an earlier release created is created
    // the same way and then handed over, so the handover is priced with it.
    let (initializer, salt_nonce, handover) = if seed.earlier_safes.is_empty() {
        (seed.initializer(), seed.salt_nonce(), None)
    } else {
        let code = super::quick_setup::proxy_creation_code(provider)
            .await
            .map_err(|why| format!("Safe deployment fee: {why}"))?;
        let (initializer, salt_nonce) = seed.creation(&code);
        let handover = seed
            .continues_earlier_release(&code)
            .then(|| seed.predict(&code));
        (initializer, salt_nonce, handover)
    };
    let data = createProxyWithNonceCall {
        singleton: super::deploy::SAFE_L2_SINGLETON,
        initializer: initializer.into(),
        saltNonce: salt_nonce,
    }
    .abi_encode();
    let request = alloy::rpc::types::TransactionRequest::default()
        .with_from(operator)
        .with_to(super::deploy::SAFE_PROXY_FACTORY)
        .with_input(data.clone());
    // Some nodes refuse to estimate for a sender with no balance, though the call
    // sends no value, which is the agent's state on a network it hasn't funded. Asked
    // again with the sender's balance overridden for the estimate only; nodes that
    // don't take overrides keep the first answer.
    let first = provider.estimate_gas(request.clone()).await;
    let first = match first {
        Err(e)
            if e.to_string()
                .to_ascii_lowercase()
                .contains("insufficient funds") =>
        {
            let overrides = serde_json::json!({
                format!("{operator:#x}"): {"balance": "0xffffffffffffffffffffffffffff"}
            });
            provider
                .raw_request::<_, alloy::primitives::U64>(
                    "eth_estimateGas".into(),
                    (request.clone(), "latest", overrides),
                )
                .await
                .map(|g| g.to::<u64>())
                .map_err(|_| e)
        }
        other => other,
    };
    let (gas, bytes) = match (first, handover) {
        (Ok(gas), Some(_)) => (
            gas.saturating_add(EARLIER_RELEASE_HANDOVER_GAS),
            data.len() + EARLIER_RELEASE_HANDOVER_CALLDATA_BYTES,
        ),
        (Ok(gas), None) => (gas, data.len()),
        (Err(error), handover) => {
            // An existing Safe makes creation revert; that is done, not failed. An
            // earlier-release Safe still the agent's key's needs its handover, priced
            // alone, so setup doesn't stall outside the plan.
            if safe_already_deployed(provider, seed).await == Some(true) {
                match handover {
                    Some(safe) => match super::quick_setup::earlier_safe_still_the_agents(
                        provider, safe, operator,
                    )
                    .await
                    {
                        Ok(true) => (
                            EARLIER_RELEASE_HANDOVER_GAS,
                            EARLIER_RELEASE_HANDOVER_CALLDATA_BYTES,
                        ),
                        Ok(false) => return Ok(DeploymentFee::AlreadyDeployed),
                        Err(why) => {
                            return Err(format!("Safe handover fee: {}", safe_diagnostic(&why)));
                        }
                    },
                    None => return Ok(DeploymentFee::AlreadyDeployed),
                }
            } else {
                return Err(format!(
                    "Safe deployment eth_estimateGas failed: {}",
                    safe_diagnostic(&error.to_string())
                ));
            }
        }
    };
    crate::writes::protection_budget::quote_budget(
        provider,
        chain_id,
        gas,
        bytes,
        price
            .checked_mul(2)
            .ok_or("Safe deployment fee budget failed: gas price overflow")?,
    )
    .await
    .map(DeploymentFee::Priced)
    .map_err(|error| {
        format!(
            "Safe deployment fee budget failed: {}",
            safe_diagnostic(&error)
        )
    })
}

#[cfg(all(test, feature = "write"))]
#[path = "funding_handover_tests.rs"]
mod handover_tests;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_later_networks_row_has_a_plain_name() {
        assert_eq!(
            plain_name("later_chains_gas"),
            "gas for your other networks"
        );
    }

    #[test]
    fn deployment_diagnostic_redacts_credentials_and_keeps_partial_arithmetic() {
        let cases = [
            (
                "request https://rpc.example/v2/AbCdEfGh1234567890SECRET failed",
                "AbCdEfGh1234567890SECRET",
            ),
            (
                "request https://rpc.example/path?token=querySecret123&chain=base failed",
                "querySecret123",
            ),
            (
                "request https://alice:userinfoSecret@rpc.example/path failed",
                "userinfoSecret",
            ),
            (
                r#"nested {"url":"https://rpc.example/path?apikey=embeddedSecret","reason":"connection refused"}"#,
                "embeddedSecret",
            ),
            (
                r#"nested {"api_key":"outsideUrlSecret"} connection refused"#,
                "outsideUrlSecret",
            ),
        ];
        for (raw, secret) in cases {
            let component = first_deployment_component(Err(format!(
                "Safe deployment eth_estimateGas failed: {raw}"
            )))
            .unwrap();
            assert!(component.amount.is_none());
            // The diagnostic lives in `detail`, verbatim after redaction; the row a
            // person reads is the one clause.
            let detail = component.detail.clone().expect("a diagnostic");
            assert!(detail.contains("eth_estimateGas failed"), "{detail}");
            assert!(!detail.contains(secret), "{detail}");
            // No path or userinfo survives, and a private host is not shown.
            assert!(
                !detail.contains("rpc.example/") && !detail.contains("@rpc.example"),
                "{detail}"
            );
            assert_eq!(component.note, UNPRICED_ROW);
            assert!(!component.note.contains(secret));
            let status = summarize(
                Some(U256::from(3)),
                &[Component::known("reserve", U256::from(10), ""), component],
            );
            assert_eq!(status["status"], "partial");
            assert!(status["required_total_wei"].is_null());
            assert!(status["shortfall_wei"].is_null());
            assert!(status["components"][1]["amount_wei"].is_null());
            assert_eq!(status["known_shortfall_wei"], "7");
        }
        assert_eq!(
            first_deployment_component(Ok(DeploymentFee::Priced(U256::from(42))))
                .unwrap()
                .amount,
            Some(U256::from(42))
        );
    }

    /// Every unpriced row says the same single clause, names the thing in words,
    /// and none of the machinery reaches it.
    #[test]
    fn an_unpriced_row_says_one_clause_and_keeps_the_machinery_behind_it() {
        let components = [
            Component::known("operator_reserve", U256::from(5), "Current action reserve"),
            Component::unknown(
                "remaining_setup_fees",
                "later calls depend on deployed state",
            ),
            first_deployment_component(Err("Safe deployment eth_estimateGas failed: boom".into()))
                .unwrap(),
        ];
        for unpriced in &components[1..] {
            assert_eq!(
                unpriced.note,
                "Couldn't be priced yet, so this total may be low."
            );
            for banned in [
                "partial estimate",
                "zero-cost",
                "(",
                ")",
                ";",
                "not yet priced",
            ] {
                assert!(!unpriced.note.contains(banned), "{}", unpriced.note);
            }
        }
        assert_eq!(components[1].label, "sending your setup approval");
        assert_eq!(components[2].label, "creating the Safe");
        assert_eq!(
            unpriced_sentence(&components).as_deref(),
            Some(
                "Sending your setup approval and creating the Safe couldn't be priced yet, so this total may be low."
            )
        );
        // One unpriced component reads as the standalone sentence.
        assert_eq!(
            unpriced_sentence(&components[..2]).as_deref(),
            Some("Sending your setup approval couldn't be priced yet, so this total may be low.")
        );
        // Nothing unpriced says nothing at all.
        assert_eq!(unpriced_sentence(&components[..1]), None);
        let summary = summarize(Some(U256::ZERO), &components);
        assert_eq!(
            summary["unpriced_note"],
            "Sending your setup approval and creating the Safe couldn't be priced yet, so this total may be low."
        );
        assert_eq!(summary["components"][2]["label"], "creating the Safe");
        assert!(
            summary["components"][2]["detail"]
                .as_str()
                .expect("a diagnostic")
                .contains("eth_estimateGas")
        );
        assert!(summary["components"][0]["detail"].is_null());
    }

    #[cfg(feature = "write")]
    #[tokio::test]
    async fn deployment_rpc_and_rollup_budget_failures_reach_unknown_component_with_phase() {
        use axum::{Json, Router, routing::post};
        use std::sync::{Arc, Mutex};
        for estimate_fails in [true, false] {
            let calls = Arc::new(Mutex::new(Vec::<String>::new()));
            let app=Router::new().route("/",post({let calls=calls.clone();move |Json(request):Json<Value>| {let calls=calls.clone();async move {
                let method=request["method"].as_str().unwrap().to_owned();calls.lock().unwrap().push(method.clone());
                if method=="eth_estimateGas" && !estimate_fails {return Json(json!({"jsonrpc":"2.0","id":request["id"],"result":"0x5208"}));}
                assert!(matches!(method.as_str(),"eth_estimateGas"|"eth_call"));
                Json(json!({"jsonrpc":"2.0","id":request["id"],"error":{"code":-32000,"message":"connection refused for https://rpc.example/v2/AbCdEfGh1234567890SECRET"}}))
            }}}));
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let url = format!("http://{}", listener.local_addr().unwrap());
            let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
            let settings: crate::settings::Settings =
                serde_json::from_value(json!({"rpc_urls":{"base":url},"safes":{}})).unwrap();
            let providers = crate::chain::Providers::from_settings(&settings)
                .await
                .unwrap();
            let result = first_deployment_fee(
                providers.get("base").unwrap(),
                &super::super::deploy::SafeSeed::fee_stand_in(
                    alloy::primitives::Address::repeat_byte(2),
                ),
                8453,
                1,
            )
            .await;
            let component = first_deployment_component(result).expect("a priced or unpriced row");
            assert!(component.amount.is_none());
            let detail = component.detail.clone().expect("a diagnostic");
            assert!(!detail.contains("AbCdEfGh1234567890SECRET"));
            assert_eq!(component.note, UNPRICED_ROW);
            if estimate_fails {
                assert!(detail.contains("eth_estimateGas failed"));
                assert!(detail.contains("connection refused"));
                // A private host is not shown.
                assert!(!detail.contains("rpc.example"));
                assert_eq!(
                    *calls.lock().unwrap(),
                    vec!["eth_estimateGas", "eth_call"],
                    "the existing-Safe check read the factory, failed, and kept the original diagnostic"
                );
            } else {
                assert!(detail.contains("fee budget failed"));
                assert!(detail.contains("Base protection data fee is unavailable"));
                assert_eq!(*calls.lock().unwrap(), vec!["eth_estimateGas", "eth_call"]);
            }
            let summary = summarize(Some(U256::ZERO), &[component]);
            assert!(summary["required_total_wei"].is_null());
            assert_eq!(summary["status"], "partial");
            server.abort();
        }
    }
    #[test]
    fn current_reserves_exceed_fixed_base_permission_defaults() {
        let (operator, guardian) = reserves(1_004_909_475).unwrap();
        assert_eq!(operator.to_string(), "3617674110000000");
        assert_eq!(guardian.to_string(), "753682106250000");
        assert!(reserves(0).is_none());
        assert!(reserves(u128::MAX).is_none());
    }
    #[test]
    fn unknown_cost_or_balance_never_asserts_a_complete_shortfall() {
        let c = [
            Component::known("reserve", U256::from(10), ""),
            Component::unknown("setup", "not priced"),
        ];
        let v = summarize(Some(U256::from(20)), &c);
        assert_eq!(v["known_shortfall_wei"], "0");
        assert!(v["shortfall_wei"].is_null());
        assert!(v["required_total_wei"].is_null());
        assert!(summarize(None, &c)["known_shortfall_wei"].is_null());
    }
    #[test]
    fn completed_work_and_funded_guardian_are_not_counted_again() {
        let c = [
            Component::known("reserve", U256::from(10), ""),
            Component::known("setup", U256::ZERO, "complete"),
            Component::known("guardian", U256::ZERO, "funded"),
        ];
        let v = summarize(Some(U256::from(7)), &c);
        assert_eq!(v["required_total_wei"], "10");
        assert_eq!(v["shortfall_wei"], "3");
    }
    #[test]
    fn overflowing_components_are_unknown() {
        let c = [
            Component::known("a", U256::MAX, ""),
            Component::known("b", U256::from(1), ""),
        ];
        assert!(summarize(Some(U256::ZERO), &c)["required_total_wei"].is_null());
    }

    #[test]
    fn chat_funding_uses_selected_chain_and_does_not_skip_earlier_steps() {
        let mut body = json!({"current":"deploy", "next":"run_quick_setup", "rail":{},
            "operator_funding":{"asset":"ETH","address":"0x1111111111111111111111111111111111111111","balance_wei":"0","known_shortfall_wei":"500000000000000","recommended_initial_wei":"500000000000000"},
            "quick_setup":{"base":{"next":{"kind":"needs_person","state":"operator_ready"}},"mainnet":{"next":{"kind":"run","state":"safe_deployed"}}}});
        align_chat_next(&mut body, "mainnet");
        assert_eq!(body["next"], "run_quick_setup");
        align_chat_next(&mut body, "base");
        // The summary is the owner's line; next is the agent's.
        assert_eq!(
            body["summary"],
            "Next: add gas to your agent's wallet so Orbit can create your Safe."
        );
        assert_eq!(body["next"], body["quick_setup"]["base"]["next"]["why"]);
        assert!(body["next"].as_str().unwrap().contains("0.0005"));
        // `next` points at the owner's sentence, so the answer carries it.
        assert!(
            body["tell_the_user"]
                .as_str()
                .unwrap()
                .starts_with("Please send 0.0005 ETH on Base to your agent's wallet: 0x1111"),
            "{body}"
        );
        body["current"] = json!("collect_inputs");
        body["next"] = json!("record owners");
        align_chat_next(&mut body, "base");
        assert_eq!(body["next"], "record owners");
        body["current"] = json!("prepare_selected_packages");
        body["next"] = json!("Confirm package selection");
        body["quick_setup"]["base"]["next"]["state"] = json!("batch_proposed");
        align_chat_next(&mut body, "base");
        assert_eq!(body["quick_setup"]["base"]["next"]["why"], body["next"]);
        let unavailable =
            json!({"unavailable":"timeout", "recommended_initial_wei":"500000000000000"});
        assert!(super::super::quick_setup::starting_gas_bound(&unavailable).is_err());
    }

    #[test]
    fn funding_keeps_buffer_plus_credential_and_subtracts_existing_native_once() {
        let components = [
            Component::known("operator_reserve", U256::from(500_000_000_000_000u64), ""),
            Component::known(
                "credential_allowance",
                U256::from(400_000_000_000_000u64),
                "",
            ),
            Component::known(
                "credential_preparation",
                U256::from(10_000_000_000_000u64),
                "",
            ),
        ];
        let mut v = summarize(Some(U256::from(300_000_000_000_000u64)), &components);
        v["recommended_initial_wei"] = json!("500000000000000");
        assert_eq!(v["known_shortfall_wei"], "610000000000000");
        assert_eq!(
            super::super::quick_setup::starting_gas_bound(&v)
                .unwrap()
                .unwrap(),
            U256::from(610_000_000_000_000u64)
        );
        v["balance_wei"] = json!("910000000000000");
        v["known_shortfall_wei"] = json!("0");
        assert_eq!(
            super::super::quick_setup::starting_gas_bound(&v).unwrap(),
            Some(U256::ZERO)
        );
    }

    /// The deterministic Safe already exists, so pricing its creation reverts. That is
    /// "done", not a failure, and the row is dropped.
    #[cfg(feature = "write")]
    #[tokio::test]
    async fn an_existing_safe_drops_the_deployment_row() {
        use axum::{Json, Router, routing::post};
        // The pinned factory's real creation code.
        let creation_code =
            alloy::sol_types::SolValue::abi_encode(&alloy::primitives::Bytes::from(
                alloy::hex::decode(
                    include_str!("../../tests/fixtures/safe_proxy_creation_code_1_4_1.hex").trim(),
                )
                .unwrap(),
            ));
        let code_hex = format!("0x{}", alloy::hex::encode(creation_code));
        let app = Router::new().route("/", post(move |Json(request): Json<Value>| {
            let code_hex = code_hex.clone();
            async move {
                let result = match request["method"].as_str().unwrap() {
                    "eth_estimateGas" => return Json(json!({"jsonrpc":"2.0","id":request["id"],
                        "error":{"code":-32000,"message":"execution reverted: Create2 call failed"}})),
                    "eth_call" => json!(code_hex),
                    "eth_getCode" => json!("0x6080604052"),
                    other => panic!("unexpected {other}"),
                };
                Json(json!({"jsonrpc":"2.0","id":request["id"],"result":result}))
            }
        }));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let settings: crate::settings::Settings =
            serde_json::from_value(json!({"rpc_urls":{"base":url},"safes":{}})).unwrap();
        let providers = crate::chain::Providers::from_settings(&settings)
            .await
            .unwrap();
        let fee = first_deployment_fee(
            providers.get("base").unwrap(),
            &super::super::deploy::SafeSeed::fee_stand_in(alloy::primitives::Address::repeat_byte(
                2,
            )),
            8453,
            1,
        )
        .await
        .unwrap();
        assert!(matches!(fee, DeploymentFee::AlreadyDeployed));
        assert!(
            first_deployment_component(Ok(fee)).is_none(),
            "no row, no alarm"
        );
        server.abort();
    }
}
