//! Shared status estimate; reads only, never prepares a quote or changes a plan.
use super::Service;
use crate::onboard::funding::{Component, reserves, summarize};
use alloy::primitives::U256;
use alloy::{primitives::Address, providers::Provider};
use serde_json::{Value, json};

/// The only starting suggestion is Base and Ethereum's ETH figure. HyperEVM gets none: its ask is
/// its own native shortfall, never an ETH amount converted at a market price.
#[cfg(feature = "write")]
pub(crate) fn starting_recommendation(chain: &str) -> Option<U256> {
    matches!(chain, "base" | "mainnet")
        .then(|| U256::from(crate::reads::funding_recommendation::STARTING_GAS_WEI))
}

/// The gas the agent budgets for sending the setup approval (`execTransaction` with the owner's
/// signatures): about twice the measured gas of the free-tier corridor batch (18 calls, module
/// creation first), leaving room for paid packages' extra calls. A budget, never a quote.
#[cfg(feature = "write")]
pub(crate) const SETUP_APPROVAL_GAS: u64 = 2_000_000;
/// The calldata size the L1 data fee is budgeted for: about twice the measured 4 KB MultiSend payload.
#[cfg(feature = "write")]
pub(crate) const SETUP_APPROVAL_CALLDATA_BYTES: usize = 8_192;

/// The bound every funding read runs under. The Base estimate, the Relay pricing of later networks
/// and the Base offer each get their own (run side by side), so a slow Relay never blanks the Base figure.
#[cfg(feature = "write")]
const FUNDING_READ_BOUND: std::time::Duration = std::time::Duration::from_secs(25);

/// The later-networks row is priced beside the estimate, outside its scope
/// check: it joins the ask only if the networks and the signed route it was
/// priced for are still the configured ones.
#[cfg(feature = "write")]
pub(crate) fn later_scope_unchanged(
    before_chains: &[String],
    before_routes: Option<&crate::packages::gas_routes::RelayRoutes>,
    after_chains: &[String],
    after_routes: Option<&crate::packages::gas_routes::RelayRoutes>,
) -> bool {
    before_chains == after_chains && before_routes == after_routes
}

/// The setup need at the ceiling (twice today's price, applied once to the parts priced at today's
/// price). The figure the owner funds and the plan line they sign both use it.
#[cfg(feature = "write")]
pub(crate) fn setup_shortfall_ceiling(block: &Value) -> Result<U256, String> {
    let need = setup_shortfall(block)?;
    if need.is_zero() {
        return Ok(need);
    }
    let extra = block["ceiling_extra_wei"]
        .as_str()
        .and_then(|s| s.parse::<U256>().ok())
        .unwrap_or_default();
    Ok(need.saturating_add(extra))
}

/// What one later network's setup still needs from its operator, from that network's own funding
/// block. Only a complete estimate counts: a block with an unpriced part, or none, is never a figure to send.
#[cfg(feature = "write")]
pub(crate) fn setup_shortfall(block: &Value) -> Result<U256, String> {
    if let Some(why) = block.get("unavailable") {
        return Err(why
            .as_str()
            .unwrap_or("setup estimate unavailable")
            .to_string());
    }
    if block.get("shortfall_wei").is_none_or(Value::is_null) {
        return Err("part of this network's setup couldn't be priced".into());
    }
    match crate::onboard::quick_setup::starting_gas_bound(block) {
        Ok(Some(need)) => Ok(need),
        Ok(None) => Err("this network's setup estimate carries no figure".into()),
        Err(field) => Err(format!(
            "this network's setup estimate is unreadable ({field})"
        )),
    }
}

/// The funding block: the summary of every row, plus the estimate's own fields.
#[cfg(feature = "write")]
pub(crate) fn assemble(balance: Option<U256>, components: &[Component], fields: Value) -> Value {
    let mut value = summarize(balance, components);
    if let Value::Object(fields) = fields {
        for (key, field) in fields {
            value[key] = field;
        }
    }
    value
}

/// How long the offer's dry plan (Relay quote, simulation, reserve check) may take at the setup stop
/// before the direct ask stands alone.
#[cfg(feature = "write")]
const OFFER_BOUND: std::time::Duration = std::time::Duration::from_secs(10);

/// Whether this network's operator can be funded from the agent's gas on Base through the signed
/// route (installed, or the pinned curator's package in the signed catalog). Offered only when a
/// plan for this need would pass prepare's own quote, simulation, fee and reserve checks now, at a
/// price up to a minute old; the plan itself asks for its own. A transfer already on its way is
/// named instead. Writes and sends nothing.
#[cfg(feature = "write")]
pub(crate) async fn route_offer(
    ctx: &crate::pipeline::PipelineCtx,
    route: &super::gas_route_tools::GasRoute,
    chain: &str,
    operator: Address,
    machine: Option<&str>,
    need: Option<U256>,
    ceiling: Option<U256>,
) -> Value {
    const SOURCE: &str = "base";
    if chain == SOURCE {
        return json!({"available": false, "reason": "no_signed_route"});
    }
    // The person sends it themselves, so Orbit offers nothing.
    let hold = crate::gas_route::by_hand::current(ctx, chain);
    if hold == crate::gas_route::by_hand::Hold::Damaged {
        // Who sends it can't be read, and gas may be on its way: nobody is asked to send any.
        return json!({"available": false, "reason": "by_hand_unread"});
    }
    if hold.holds() {
        let mut offer = json!({"available": false, "reason": "by_hand", "by_hand": true});
        // They are told that an earlier transfer can still arrive as well.
        if crate::gas_route::by_hand::earlier_may_still_arrive(ctx, chain) {
            offer["may_still_arrive"] = json!(true);
        }
        return offer;
    }
    // A route already sent to this wallet is checked, never planned again,
    // so a resumed setup is idempotent.
    if let Some(id) = crate::chain::chain_id_for(chain) {
        match crate::gas_route::pending_route_to(ctx, id, operator) {
            Ok(Some(plan_id)) => {
                let mut offer = json!({"available": false, "reason": "route_in_flight",
                    "plan_id": plan_id, "next_call": "get_gas_send_status"});
                // Relay couldn't deliver it yet: the user may rather send gas than wait.
                if crate::gas_route::may_still_arrive(ctx, plan_id) {
                    offer["may_still_arrive"] = json!(true);
                }
                return offer;
            }
            Ok(None) => {}
            Err(_) => return json!({"available": false, "reason": "earlier_route_unreadable"}),
        }
    }
    let routes = match route {
        super::gas_route_tools::GasRoute::Installed(r)
        | super::gas_route_tools::GasRoute::Catalog(r) => r,
        super::gas_route_tools::GasRoute::None => {
            return json!({"available": false, "reason": "no_signed_route"});
        }
        super::gas_route_tools::GasRoute::Unreadable(_) => {
            return json!({"available": false, "reason": "route_unreadable"});
        }
    };
    let served = |c: &str| {
        crate::chain::chain_id_for(c)
            .and_then(|id| routes.contracts(id))
            .is_some()
    };
    if !served(SOURCE) || !served(chain) {
        return json!({"available": false, "reason": "no_signed_route"});
    }
    if need.is_some_and(|n| n.is_zero()) {
        return json!({"available": false, "reason": "not_needed"});
    }
    match tokio::time::timeout(
        OFFER_BOUND,
        crate::gas_route::route_would_fit(ctx, routes, SOURCE, chain, need, ceiling),
    )
    .await
    {
        Ok(Ok(())) => {
            let mut arguments = json!({"to_chain": chain});
            if let Some(name) = machine {
                arguments["safe"] = json!(name);
            }
            // The offer names the one call that plans it.
            json!({"available": true, "from_chain": SOURCE,
                "next_call": "prepare_gas_route", "arguments": arguments})
        }
        Ok(Err(crate::gas_route::PlanError::Reserve(_))) => {
            json!({"available": false, "reason": "no_spare_source_gas", "from_chain": SOURCE})
        }
        Ok(Err(crate::gas_route::PlanError::NothingToSend(_))) => {
            json!({"available": false, "reason": "not_needed"})
        }
        // The source can't pay the deposit at all.
        Ok(Err(crate::gas_route::PlanError::Underfunded(_))) => {
            json!({"available": false, "reason": "no_spare_source_gas", "from_chain": SOURCE})
        }
        // Not "no": Orbit may well be able to in a minute.
        Ok(Err(crate::gas_route::PlanError::Transient(why)))
            if why == crate::gas_route::relay::BUSY =>
        {
            json!({"available": false, "reason": "route_price_pending", "from_chain": SOURCE})
        }
        Ok(Err(crate::gas_route::PlanError::Transient(_))) => {
            json!({"available": false, "reason": "route_unpriced"})
        }
        Ok(Err(
            crate::gas_route::PlanError::Other(_)
            | crate::gas_route::PlanError::AboveCap(_)
            | crate::gas_route::PlanError::NeedAboveCap(_)
            | crate::gas_route::PlanError::ByHand(_),
        )) => {
            json!({"available": false, "reason": "route_unpriced"})
        }
        Err(_) => json!({"available": false, "reason": "source_unreadable"}),
    }
}

/// On Base, the gas each later network's operator and guardian need up to their floors there, priced
/// into ETH by Relay's own quote. The later networks are priced side by side, each under `bound`, and
/// the whole under `bound` too. `None` (no row) only without a signed route or a later network; any
/// read, quote or arithmetic that fails leaves the row unpriced (redacted detail), never invented.
///
/// `needs` holds each later network's own setup shortfall (the same estimate its setup stop asks for,
/// net of what the operator already holds there). A network in `needs` is priced to that shortfall,
/// never below its operator and guardian floors; one whose setup could not be priced leaves the whole
/// row unpriced. A network not in `needs` is priced to its floors.
#[cfg(feature = "write")]
pub(crate) async fn later_chains_gas(
    routes: Option<&crate::packages::gas_routes::RelayRoutes>,
    rpc_chains: Vec<String>,
    providers: &crate::chain::Providers,
    operator: Address,
    needs: &std::collections::BTreeMap<String, Result<U256, String>>,
    bound: std::time::Duration,
) -> Option<Component> {
    use crate::gas_route::{relay, relay_pace};
    const NAME: &str = "later_chains_gas";
    let routes = routes?;
    let base_id = crate::chain::chain_id_for("base")?;
    let contracts = routes.contracts(base_id)?.to_vec();
    let later = crate::gas_route::later_chains(rpc_chains, routes, "base");
    if later.is_empty() {
        return None;
    }
    let unpriced = |why: &str| {
        Some(Component::unknown(
            NAME,
            crate::onboard::funding::safe_diagnostic(why),
        ))
    };
    let price_one = |chain: String| {
        let contracts = &contracts;
        async move {
            let to_id = crate::chain::chain_id_for(&chain)
                .ok_or_else(|| format!("{chain} is not a known network"))?;
            let p = providers
                .get(&chain)
                .map_err(|_| format!("{chain} RPC unavailable"))?;
            let (Ok(price), Ok(have)) = (
                crate::setup::going_fee_per_gas(p).await,
                p.get_balance(operator).await,
            ) else {
                return Err(format!("{chain} gas price or balance unavailable"));
            };
            let floors =
                crate::setup::gas_floor_wei(crate::setup::GasRole::Operator, price).saturating_add(
                    crate::setup::gas_floor_wei(crate::setup::GasRole::Guardian, price),
                );
            let out = floors.saturating_sub(have);
            let out = match needs.get(&chain) {
                None => out,
                Some(Ok(setup)) => out.max(*setup),
                Some(Err(why)) => return Err(why.clone()),
            };
            if out.is_zero() {
                return Ok(U256::ZERO);
            }
            let request = relay::QuoteRequest {
                user: operator,
                recipient: operator,
                origin_chain_id: base_id,
                destination_chain_id: to_id,
                amount_out: out,
            };
            // Read often and only shown: a price from a moment ago is enough.
            relay_pace::price_to_show(&routes.api_base, contracts, &request)
                .await
                .map(|q| q.value)
        }
    };
    let each = later.into_iter().map(|chain| {
        let label = chain.clone();
        let priced = price_one(chain);
        async move {
            tokio::time::timeout(bound, priced)
                .await
                .unwrap_or_else(|_| Err(format!("Relay's price for {label} took too long")))
        }
    });
    let Ok(results) = tokio::time::timeout(bound, futures::future::join_all(each)).await else {
        return unpriced("Relay's price for your other networks took too long");
    };
    let mut total = U256::ZERO;
    for result in results {
        match result.and_then(|v| {
            total
                .checked_add(v)
                .ok_or_else(|| "The total is out of range".to_string())
        }) {
            Ok(sum) => total = sum,
            Err(why) => return unpriced(&why),
        }
    }
    Some(Component::known(
        NAME,
        total,
        "Gas for your other networks, sent there later from Base through Relay",
    ))
}

#[cfg(feature = "write")]
impl Service {
    /// Called for the owner page's own requests only: the page shows this answer's funding list, so
    /// its setup fee is the most a later replacement of the setup transaction may cost without
    /// asking. What the agent reads doesn't count: Orbit can't know that a person saw it.
    pub(crate) fn setup_fee_on_page(
        &self,
        answer: Result<rmcp::model::CallToolResult, rmcp::ErrorData>,
    ) -> Result<rmcp::model::CallToolResult, rmcp::ErrorData> {
        let block = answer
            .as_ref()
            .ok()
            .and_then(|r| r.content.iter().find_map(|c| c.as_text()))
            .and_then(|t| serde_json::from_str::<Value>(&t.text).ok())
            .map(|body| body["operator_funding"].clone())
            .unwrap_or_default();
        let fee = block["components"]
            .as_array()
            .into_iter()
            .flatten()
            .find(|c| c["name"] == "remaining_setup_fees")
            .and_then(|c| c["amount_wei"].as_str()?.parse::<U256>().ok())
            .filter(|fee| !fee.is_zero());
        let chain = block["chain"].as_str().and_then(crate::chain::chain_id_for);
        if let (Some(fee), Some(chain)) = (fee, chain) {
            crate::onboard::setup_send::fee_shown(&self.settings().state_dir(), chain, fee);
        }
        answer
    }

    pub(crate) async fn remaining_operator_funding(
        &self,
        chain: &str,
        operator: Address,
        machine: Option<&str>,
    ) -> Value {
        // The route is read once per estimate (Base never needs it: its offer is for other networks).
        let route = if chain == "base" {
            None
        } else {
            Some(self.gas_route().await)
        };
        self.operator_funding_with(chain, operator, machine, route.as_ref(), true)
            .await
    }

    /// The destination's setup need for `prepare_gas_route`: the same
    /// estimate as the setup stop, without the offer and without the Base
    /// later-networks row (a route into Base never pre-funds other networks).
    pub(crate) async fn setup_need(
        &self,
        chain: &str,
        operator: Address,
        machine: Option<&str>,
    ) -> Option<U256> {
        let block = self
            .operator_funding_with(chain, operator, machine, None, false)
            .await;
        crate::onboard::quick_setup::starting_gas_bound(&block)
            .ok()
            .flatten()
    }

    /// The setup need now and at the ceiling, and the price per gas it was worked out at, from one
    /// estimate.
    pub(crate) async fn setup_need_with_ceiling(
        &self,
        chain: &str,
        operator: Address,
        machine: Option<&str>,
    ) -> Option<SetupNeed> {
        let block = self
            .operator_funding_with(chain, operator, machine, None, false)
            .await;
        let need = crate::onboard::quick_setup::starting_gas_bound(&block)
            .ok()
            .flatten()?;
        let extra = block["ceiling_extra_wei"]
            .as_str()
            .and_then(|s| s.parse::<U256>().ok())
            .unwrap_or_default();
        Some(SetupNeed {
            need,
            ceiling: if need.is_zero() {
                need
            } else {
                need.saturating_add(extra)
            },
            price: block["gas_price_wei"].as_str().and_then(|p| p.parse().ok()),
        })
    }

    async fn operator_funding_with(
        &self,
        chain: &str,
        operator: Address,
        machine: Option<&str>,
        offer_route: Option<&super::gas_route_tools::GasRoute>,
        later_row: bool,
    ) -> Value {
        // The later-networks row is priced from the installed route or the signed catalog route, so the
        // one Base figure covers every configured network before anything is installed. The installed
        // list is local; the scope re-check below compares it without any remote call.
        let installed = if later_row && chain == "base" {
            self.signed_relay_routes().ok().flatten()
        } else {
            None
        };
        let routes = if later_row && chain == "base" {
            match self.gas_route().await {
                super::gas_route_tools::GasRoute::Installed(r)
                | super::gas_route_tools::GasRoute::Catalog(r) => Some(r),
                _ => None,
            }
        } else {
            None
        };
        // The figure's later networks are exactly the ones the spending plan funds: the chosen networks
        // when a choice is recorded (connected or not, read through the default connection), else the configured ones.
        let rpc_chains = self.figure_later_networks(routes.as_ref());
        let priced_for = rpc_chains.clone();
        // The Base extra is an optional row: it runs under its own bound
        // beside the estimate, never inside its budget.
        let later = self.with_chosen_connections(async {
            let providers = self.providers();
            let needs = match &routes {
                Some(r) => self.later_setup_needs(r, operator).await,
                None => Default::default(),
            };
            later_chains_gas(
                routes.as_ref(),
                rpc_chains,
                &providers,
                operator,
                &needs,
                FUNDING_READ_BOUND,
            )
            .await
        });
        let (result, later) = tokio::join!(
            tokio::time::timeout(
                FUNDING_READ_BOUND,
                self.observe_operator_funding(chain, operator, machine),
            ),
            later
        );
        let mut value = match result {
            Ok(Ok((balance, mut components, fields)))
                if later.is_none()
                    || later_scope_unchanged(
                        &priced_for,
                        installed.as_ref(),
                        &self.figure_later_networks(routes.as_ref()),
                        self.signed_relay_routes().ok().flatten().as_ref(),
                    ) =>
            {
                components.extend(later);
                assemble(balance, &components, fields)
            }
            Ok(Ok(_)) => {
                json!({"chain":chain,"address":operator,"unavailable":"Funding scope changed during the estimate; refresh before funding"})
            }
            Ok(Err(message)) => json!({"chain":chain,"address":operator,"unavailable":message}),
            Err(_) => {
                json!({"chain":chain,"address":operator,"unavailable":"Funding estimate timed out. Refresh before funding."})
            }
        };
        // A starting recommendation is not an execution threshold or quote.
        if let Some(start) = starting_recommendation(chain) {
            value["recommended_initial_wei"] = json!(start.to_string());
            value["recommendation_asset"] = json!("ETH");
            // The note names the SAFER of the two bounds, never the constant; same computation as the ask.
            value["recommendation_note"] = json!(
                match crate::onboard::quick_setup::starting_gas_bound(&value) {
                    Ok(Some(start)) if !start.is_zero() => format!(
                        "Start with {} ETH. Current fees and retained reserves may require more; readiness uses verified balances and costs.",
                        crate::onboard::quick_setup::four_decimals(start)
                    ),
                    // A bound that was read and says nothing is needed.
                    Ok(Some(_)) => "This wallet already covers what this estimate can price."
                        .to_owned(),
                    // No figure is safe to print: one of the bounds on it could not be read, or none was carried.
                    _ => "The starting amount can't be worked out yet because one of the figures it depends on could not be read. Read this again in a moment; nothing is wrong with your Safe."
                        .to_owned(),
                }
            );
        }
        // The offer is checked against this estimate's own need, so "Orbit can cover this" is only said
        // when a plan for it would pass.
        if let Some(route) = offer_route
            && value.get("unavailable").is_none()
        {
            let need = crate::onboard::quick_setup::starting_gas_bound(&value)
                .ok()
                .flatten();
            // What the figure on Base counts for this network, so one price from Relay serves both.
            let ceiling = setup_shortfall_ceiling(&value).ok();
            // The payment the person sent themselves has arrived.
            if need.is_some_and(|n| n.is_zero()) {
                crate::gas_route::by_hand::lift_now(
                    &self.pipeline(),
                    chain,
                    crate::gas_route::by_hand::Lift::Arrived,
                )
                .await;
            }
            value["gas_route_offer"] = route_offer(
                &self.pipeline(),
                route,
                chain,
                operator,
                machine,
                need,
                ceiling,
            )
            .await;
            self.note_plan_on_offer(chain, &mut value["gas_route_offer"]);
        }
        // The one figure to send, formatted where the agent's ask is.
        if let Some(amount) = crate::onboard::quick_setup::send_amount(&value) {
            value["send_amount"] = json!(amount);
            // The mock's "About $X": only from a readable, fresh price.
            if let Ok(Some(wei)) = crate::onboard::quick_setup::starting_gas_bound(&value)
                && let Some(usd) = self.send_amount_usd(chain, wei).await
            {
                value["send_amount_usd"] = json!(usd);
            }
        }
        // The known part alone, for when the full figure is not usable (part of it could not be priced).
        if let Some(known) = crate::onboard::quick_setup::known_shortfall_amount(&value) {
            value["known_shortfall_amount"] = json!(known);
        }
        advice_only_with_an_amount(&mut value);
        value
    }

    /// The spending plan already approved this spend, so nobody is asked again.
    pub(crate) fn note_plan_on_offer(&self, chain: &str, offer: &mut Value) {
        if offer["reason"] == "by_hand"
            || offer["reason"] == "by_hand_unread"
            || !self.funding_plan_covers_route(chain)
        {
            return;
        }
        // Without a price for the moment, the plan's next run moves the gas.
        if offer["available"] == true || offer["reason"] == "route_price_pending" {
            offer["funding_plan"] = json!(true);
        }
        if offer["available"] != true && self.funding_plan_tops_up_base() {
            // The agent is short on Base, and the approved plan has its Safe top it up first, then
            // moves the gas.
            offer["funding_plan"] = json!(true);
            offer["funding_plan_top_up"] = json!(true);
        }
    }

    /// The later networks the one gas figure on Base covers. The figure's later-networks row and a
    /// spending plan's routes both come from here, so a plan never routes to a network the figure
    /// didn't include.
    pub(crate) fn funding_ask_later_networks(
        &self,
        routes: &crate::packages::gas_routes::RelayRoutes,
    ) -> Vec<String> {
        // With the chosen networks recorded, exactly those, connected or not (priced through the default
        // connection); without them, the configured ones.
        let settings = self.settings();
        let chosen = crate::onboard::funding_plan::chosen_networks(&settings.state_dir());
        crate::gas_route::later_chains(
            crate::onboard::funding_plan::plan_networks(
                settings.rpc_urls.keys().cloned(),
                chosen.as_deref(),
            ),
            routes,
            "base",
        )
    }

    /// The networks the Base figure's later row prices: the same list the spending plan routes to.
    /// No route, no row.
    pub(crate) fn figure_later_networks(
        &self,
        routes: Option<&crate::packages::gas_routes::RelayRoutes>,
    ) -> Vec<String> {
        let ctx = self.pipeline();
        routes
            .map(|r| self.funding_ask_later_networks(r))
            .unwrap_or_default()
            .into_iter()
            // Not asked for on Base as well when the person sends it there themselves.
            .filter(|chain| !crate::gas_route::by_hand::current(&ctx, chain).holds())
            .collect()
    }

    /// Each later network's own setup shortfall for the operator,
    /// read side by side under the funding bound. The estimate is the one
    /// that network's setup stop shows (without its own later row), for the
    /// Safe already configured there if there is exactly one.
    async fn later_setup_needs(
        &self,
        routes: &crate::packages::gas_routes::RelayRoutes,
        operator: Address,
    ) -> std::collections::BTreeMap<String, Result<U256, String>> {
        let settings = self.settings();
        let later = self.funding_ask_later_networks(routes);
        let each = later.into_iter().map(|chain| {
            let mut on_chain = settings
                .machines
                .iter()
                .filter(|(_, m)| m.chain == chain)
                .map(|(name, _)| name.clone());
            let machine = match (on_chain.next(), on_chain.next()) {
                (Some(one), None) => Some(one),
                _ => None,
            };
            async move {
                let block = self
                    .setup_estimate(&chain, operator, machine.as_deref())
                    .await;
                // The figure funds the line's ceiling, never less than what the plan later asks to sign.
                let need = setup_shortfall_ceiling(&block);
                (chain, need)
            }
        });
        // A chosen network with no configured connection is read through Orbit's default public one.
        self.with_chosen_connections(futures::future::join_all(each))
            .await
            .into_iter()
            .collect()
    }

    /// The figures of one network's setup estimate (rows, shortfall and the
    /// starting recommendation), as its setup stop computes them, without
    /// the later-networks row or the route offer.
    async fn setup_estimate(&self, chain: &str, operator: Address, machine: Option<&str>) -> Value {
        match tokio::time::timeout(
            FUNDING_READ_BOUND,
            self.observe_operator_funding(chain, operator, machine),
        )
        .await
        {
            Ok(Ok((balance, components, fields))) => {
                let mut value = assemble(balance, &components, fields);
                if let Some(start) = starting_recommendation(chain) {
                    value["recommended_initial_wei"] = json!(start.to_string());
                }
                value
            }
            Ok(Err(message)) => json!({"chain": chain, "unavailable": message}),
            Err(_) => json!({"chain": chain, "unavailable": "Funding estimate timed out"}),
        }
    }

    async fn observe_operator_funding(
        &self,
        chain: &str,
        operator: Address,
        machine: Option<&str>,
    ) -> Result<(Option<U256>, Vec<Component>, Value), String> {
        let network = crate::kit_chain::network_by_key(chain).ok_or("Unknown funding network")?;
        let ctx = self.pipeline();
        let provider = ctx
            .providers
            .get(chain)
            .map_err(|_| "Connect the selected network RPC before funding")?;
        let chain_id = crate::chain::chain_id_for(chain).ok_or("Unknown funding chain")?;
        if crate::chain::read_cache::chain_id(provider)
            .await
            .map_err(|_| "Funding chain identity unavailable")?
            != chain_id
        {
            return Err("Funding RPC chain differs from the selected network".into());
        }
        let balance = provider.get_balance(operator).await.ok();
        let price = crate::setup::going_fee_per_gas(provider)
            .await
            .map_err(|_| "Current gas price unavailable")?;
        let (operator_reserve, guardian_reserve) =
            reserves(price).ok_or("Current gas price is invalid")?;
        let cfg = machine
            .and_then(|m| ctx.settings.machines.get(m))
            .filter(|c| c.chain == chain);
        if cfg.is_some_and(|c| c.read_operator(self.signer_operator()) != Some(operator)) {
            return Err(
                "Selected Safe uses a different operator; refresh its funding scope".into(),
            );
        }
        let mut components = vec![Component::known(
            "operator_reserve",
            if matches!(chain, "base" | "mainnet") {
                operator_reserve.max(U256::from(
                    crate::reads::funding_recommendation::STARTING_GAS_WEI,
                ))
            } else {
                operator_reserve
            },
            "Current action reserve; excludes remaining transaction fees",
        )];
        // Package access is free, so nothing for it is funded.
        let package_access_included: Option<U256> = None;
        // Later setup calls depend on an already deployed Safe and its owner set.
        // Do not substitute action gas constants for unestimatable deployment calls.
        let module_deployed = match cfg.filter(|c| !c.module.is_zero()) {
            Some(c) => provider
                .get_code_at(c.module)
                .await
                .ok()
                .map(|b| !b.is_empty()),
            None => Some(false),
        };
        let safe_deployed = match cfg.filter(|c| !c.safe.is_zero()) {
            Some(c) => provider
                .get_code_at(c.safe)
                .await
                .ok()
                .map(|b| !b.is_empty()),
            None => Some(false),
        };
        let setup_complete = if let Some(c) =
            cfg.filter(|_| module_deployed == Some(true) && safe_deployed == Some(true))
        {
            crate::chain::module::ISafe::new(c.safe, provider)
                .getOwners()
                .call()
                .await
                .ok()
                .is_some_and(|owners| !owners.is_empty() && !owners.contains(&operator))
        } else {
            false
        };
        // Priced on a fork in this network's own unit, or left unpriced with the reason; never a converted
        // figure. The rehearsal runs beside the first-deployment and guardian reads, adding no serial time
        // inside the 25 s envelope.
        // The agent sends the setup approval (the one batch) and pays for it, so the owner needs no gas on
        // any network. Priced from a measured gas budget at the live price, until the batch has run.
        let _ = module_deployed;
        let setup_row = async {
            if setup_complete {
                Component::known(
                    "remaining_setup_fees",
                    U256::ZERO,
                    "Your setup approval has been sent; nothing more to pay for setup",
                )
            } else {
                match crate::writes::protection_budget::quote_budget(
                    provider,
                    chain_id,
                    SETUP_APPROVAL_GAS,
                    SETUP_APPROVAL_CALLDATA_BYTES,
                    price,
                )
                .await
                {
                    Ok(fee) => Component::known(
                        "remaining_setup_fees",
                        fee,
                        "Sending your setup approval: your agent pays for it, so you need no gas",
                    ),
                    Err(why) => Component::unknown("remaining_setup_fees", why),
                }
            }
        };
        // An operator Safe that already exists contributes no row.
        let first_deployment_row = async {
            if safe_deployed == Some(false) {
                crate::onboard::funding::first_deployment_component(
                    crate::onboard::funding::first_deployment_fee(
                        provider,
                        &crate::onboard::quick_setup::recorded_seed(
                            &crate::onboard::quick_setup::Store::new(
                                ctx.settings.state_dir().join("quick-setup"),
                            ),
                            chain,
                            operator,
                        )
                        .ok()
                        .flatten()
                        .unwrap_or_else(|| {
                            // An upgraded install's next network is priced as it will be created (the earlier way, plus its
                            // handover) before its wallets are recorded too.
                            crate::onboard::deploy::SafeSeed::fee_stand_in(operator)
                                .with_earlier_safes(
                                    crate::onboard::quick_setup::Store::new(
                                        ctx.settings.state_dir().join("quick-setup"),
                                    )
                                    .safes_created()
                                    .unwrap_or_default(),
                                )
                        }),
                        chain_id,
                        price,
                    )
                    .await,
                )
            } else {
                None
            }
        };
        let guardian_rows = async {
            let mut rows: Vec<Component> = vec![];
            let guardian = cfg
                .and_then(|c| {
                    crate::settings::guardian_address_for(c, &ctx.settings.state_dir())
                        .map(|g| g.address)
                })
                .or_else(|| {
                    crate::settings::keystore_recorded_address(
                        &crate::settings::guardian_keystore_path(&ctx.settings.state_dir()),
                    )
                });
            let guardian_balance = match guardian {
                Some(g) if g != operator && !g.is_zero() => provider.get_balance(g).await.ok(),
                _ => None,
            };
            let missing = guardian_balance.map(|b| guardian_reserve.saturating_sub(b));
            let mut route = "unknown";
            if missing == Some(U256::ZERO) {
                route = "already_funded";
                rows.push(Component::known(
                    "guardian_principal",
                    U256::ZERO,
                    "Guardian already covers its current reserve",
                ));
                rows.push(Component::known(
                    "protection_fees",
                    U256::ZERO,
                    "No guardian funding transaction needed",
                ));
            } else if let Some(missing) = missing {
                // A configured active Safe permission can require one refill or a
                // conversion plus refill. Only its actual reviewed plan prices both.
                #[cfg_attr(not(feature = "write"), allow(unused_mut))]
                let mut preferred = None;
                #[cfg(feature = "write")]
                if let (Some(name), Some(c), Some(g)) = (
                    machine,
                    cfg.filter(|_| module_deployed == Some(true)),
                    guardian,
                ) {
                    let root = crate::instructions::verify::fetch_onchain_root(provider, c.module)
                        .await
                        .ok()
                        .map(|r| format!("{r:?}"));
                    let health = self.gas_health(name, root.as_deref()).await;
                    let permission = &health["active_top_up_permission"];
                    if permission["status"] != "unknown" {
                        preferred = permission["permissions"].as_array().and_then(|rows| {
                            let candidates: Vec<_> = rows
                                .iter()
                                .filter(|p| {
                                    p["recipient"]
                                        .as_str()
                                        .and_then(|s| s.parse::<Address>().ok())
                                        == Some(g)
                                })
                                .collect();
                            match candidates.as_slice() {
                                [] => Some(false),
                                [p] => p["amount_base_units"]
                                    .as_str()
                                    .and_then(|s| s.parse::<U256>().ok())
                                    .map(|amount| amount >= missing),
                                _ => None,
                            }
                        });
                    }
                    if preferred == Some(true) {
                        route = "safe_permission";
                        rows.push(Component::known("guardian_principal", U256::ZERO, "Paid from Safe assets; Safe balances and any conversion require their own review"));
                        let identity = crate::watchdog_settings::Identity {
                            safe: name.into(),
                            expected_safe: c.safe,
                            expected_chain_id: chain_id,
                        };
                        rows.push(match super::protection_tools::remaining_reviewed_fee(&ctx, &identity, price).await {
                            Ok(Some(fee)) => Component::known("protection_fees", fee, "Remaining transactions from the current reviewed Safe funding plan"),
                            _ => Component::unknown("protection_fees", "Review the preferred Safe funding plan to price its exact refill and any conversion; no operator-native principal assumed"),
                        });
                    }
                }
                // Before deployment, native funding is an explicit fallback scenario,
                // not a claim that a future Safe route has been selected.
                if module_deployed == Some(false) || preferred == Some(false) {
                    route = "native_fallback_estimate";
                    rows.push(Component::known(
                        "guardian_principal",
                        missing,
                        "Native fallback scenario: only the guardian's current reserve shortfall",
                    ));
                    rows.push(match crate::writes::protection_budget::quote_budget(provider, chain_id, crate::writes::protection_budget::NATIVE_TRANSFER_GAS, 0, price * 2).await {
                        Ok(fee) => Component::known("protection_fees", fee, "Native fallback fee budget, including supported rollup fees; refresh before review"),
                        Err(_) => Component::unknown("protection_fees", "Native fallback transaction fees could not be read"),
                    });
                } else if preferred != Some(true) {
                    rows.push(Component::unknown(
                        "guardian_principal",
                        "Active funding route is unverified; no native fallback amount assumed",
                    ));
                    rows.push(Component::unknown(
                        "protection_fees",
                        "Review the current funding route before pricing its transactions",
                    ));
                }
            } else {
                rows.push(Component::unknown(
                    "guardian_principal",
                    "Guardian identity or balance unavailable",
                ));
                rows.push(Component::unknown(
                    "protection_fees",
                    "Guardian funding need is unknown",
                ));
            }
            (rows, route, guardian_balance)
        };
        let (setup_row, first_deployment_row, (rows, route, guardian_balance)) =
            tokio::join!(setup_row, first_deployment_row, guardian_rows);
        // The setup need at the ceiling (twice today's price) applies once to each part priced at today's
        // price: the setup approval's fees, the guardian's reserve shortfall and the agent's own
        // price-based reserve. Parts already at the ceiling and fixed amounts are not scaled.
        let ceiling_extra = {
            let setup_fees = setup_row.amount.unwrap_or_default();
            let guardian = guardian_balance
                .map(|b| {
                    guardian_reserve
                        .saturating_mul(U256::from(2u8))
                        .saturating_sub(b)
                        .saturating_sub(guardian_reserve.saturating_sub(b))
                })
                .unwrap_or_default();
            let floor = if matches!(chain, "base" | "mainnet") {
                U256::from(crate::reads::funding_recommendation::STARTING_GAS_WEI)
            } else {
                U256::ZERO
            };
            let reserve = operator_reserve
                .saturating_mul(U256::from(2u8))
                .max(floor)
                .saturating_sub(operator_reserve.max(floor));
            setup_fees.saturating_add(guardian).saturating_add(reserve)
        };
        components.push(setup_row);
        components.extend(first_deployment_row);
        components.extend(rows);
        let current = self.settings();
        let binding = |settings: &crate::settings::Settings| {
            machine
                .and_then(|name| settings.machines.get(name))
                .map(|c| {
                    (
                        c.safe,
                        c.module,
                        c.chain.clone(),
                        c.read_operator(Some(operator)),
                        crate::settings::guardian_address_for(c, &settings.state_dir())
                            .map(|g| g.address),
                    )
                })
        };
        if self.signer_operator() != Some(operator)
            || binding(&ctx.settings) != binding(&current)
            || ctx.settings.state_dir() != current.state_dir()
            || ctx.settings.rpc_urls.get(chain).map(|r| r.list())
                != current.rpc_urls.get(chain).map(|r| r.list())
        {
            return Err("Funding scope changed during the estimate; refresh before funding".into());
        }
        let fields = json!({
            "chain": chain,
            "chain_id": chain_id,
            "address": operator.to_checksum(None),
            "asset": network.native_symbol,
            "protection_route": route,
            "gas_price_wei": price.to_string(),
            "fees_unusually_high": crate::setup::fees_unusually_high(chain, price)
                .then(|| high_fees_advice(chain, setup_complete)),
            "ceiling_extra_wei": ceiling_extra.to_string(),
            "guardian_reserve_wei": guardian_reserve.to_string(),
            "guardian_balance_wei": guardian_balance.map(|b| b.to_string()),
            "package_access_included_wei": package_access_included.map(|v| v.to_string()),
            "observed_at": chrono::Utc::now().to_rfc3339(),
        });
        Ok((balance, components, fields))
    }
}

/// [`Service::setup_need_with_ceiling`]'s answer.
#[cfg(feature = "write")]
#[derive(Clone, Copy, Debug)]
pub(crate) struct SetupNeed {
    pub need: U256,
    pub ceiling: U256,
    pub price: Option<u128>,
}

/// The advice speaks of "this amount": without one in the same answer (nothing is needed, or it
/// can't be worked out), it is left out.
#[cfg(feature = "write")]
fn advice_only_with_an_amount(value: &mut Value) {
    if value.get("send_amount").is_none()
        && value.get("known_shortfall_amount").is_none()
        && let Some(advice) = value.get_mut("fees_unusually_high")
    {
        *advice = Value::Null;
    }
}

/// Said beside an amount while fees are unusually high. It recommends waiting and holds nothing
/// back: the amount is there, and the user may go on with it.
#[cfg(feature = "write")]
pub(crate) fn high_fees_advice(chain: &str, setup_done: bool) -> String {
    format!(
        "Network fees on {} are unusually high right now, so this amount is much larger than usual. That usually passes within about an hour. Orbit recommends waiting; you can also go on with the amount shown. Nothing is lost, and you can go on from here later without starting again.{}",
        crate::kit_chain::display_name(chain),
        if setup_done {
            ""
        } else {
            " Protection there isn't on yet."
        }
    )
}

/// The bound on [`Service::send_amount_usd`]'s read: the owner page's read
/// bound where that page is built, the same figure otherwise.
#[cfg(feature = "write")]
const NATIVE_PRICE_READ_TIMEOUT: std::time::Duration =
    crate::owner::needs_sources::OWNER_READ_TIMEOUT;
#[cfg(not(feature = "write"))]
const NATIVE_PRICE_READ_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(8);

impl Service {
    /// The US-dollar value of `wei` of this network's native coin, from the
    /// module oracle's reference price for its wrapped native coin, read on
    /// a configured Safe on this network whose module exists. `None` when
    /// there is no such Safe, no wrapped-native price route, or the price
    /// can't be read or is stale (the oracle refuses a stale feed): never a
    /// guess.
    #[cfg(feature = "write")]
    pub(crate) async fn send_amount_usd(&self, chain: &str, wei: U256) -> Option<String> {
        usd_figure(wei, self.native_price(chain).await?)
    }

    /// The native coin's 18-decimal USD price on `chain`, read through the
    /// first configured module there; `None` when no route or price is read.
    pub(crate) async fn native_price(&self, chain: &str) -> Option<U256> {
        let chain_id = crate::chain::chain_id_for(chain)?;
        let wrapped = crate::weth::weth_for(chain_id)?;
        let settings = self.settings();
        let module = settings
            .machines
            .values()
            .find(|m| {
                !m.module.is_zero() && crate::chain::chain_id_for(&m.chain) == Some(chain_id)
            })?
            .module;
        let providers = self.providers();
        let provider = providers.get(chain).ok()?;
        tokio::time::timeout(
            NATIVE_PRICE_READ_TIMEOUT,
            native_price_of(&provider, module, wrapped),
        )
        .await
        .ok()
        .flatten()
    }
}

/// [`Service::send_amount_usd`]'s read: a registered route and a price the
/// oracle answers (it reverts on a stale feed), else `None`.
#[cfg(all(test, feature = "write"))]
async fn native_usd<P: Provider<alloy::network::Ethereum>>(
    provider: &P,
    module: Address,
    wrapped: Address,
    wei: U256,
) -> Option<String> {
    usd_figure(wei, native_price_of(provider, module, wrapped).await?)
}

/// The oracle's 18-decimal price for `wrapped`: a registered route and a
/// price it answers, else `None`.
async fn native_price_of<P: Provider<alloy::network::Ethereum>>(
    provider: &P,
    module: Address,
    wrapped: Address,
) -> Option<U256> {
    let read = crate::reads::oracle::read_price(provider, module, wrapped, None)
        .await
        .ok()?;
    if !read.registered {
        return None;
    }
    read.price?.parse().ok()
}

/// Dollars for `wei` at an 18-decimal reference `price` (USD per whole coin),
/// to 2 decimals, rounded UP so the figure is never understated. `None` for
/// a zero price or an overflow.
pub(crate) fn usd_figure(wei: U256, price: U256) -> Option<String> {
    if price.is_zero() {
        return None;
    }
    let one = U256::from(10u64).pow(U256::from(18u8));
    // USD in 18 decimals, then whole cents, rounded up.
    let usd18 = wei.checked_mul(price)?.div_ceil(one);
    let cents = usd18.div_ceil(U256::from(10u64).pow(U256::from(16u8)));
    let whole = cents / U256::from(100u8);
    let frac = cents % U256::from(100u8);
    Some(format!("{whole}.{:02}", frac.to::<u64>()))
}

#[cfg(not(feature = "write"))]
impl Service {
    pub(crate) async fn remaining_operator_funding(
        &self,
        chain: &str,
        operator: Address,
        _machine: Option<&str>,
    ) -> Value {
        let providers = self.providers();
        let read = async {
            let network =
                crate::kit_chain::network_by_key(chain).ok_or("Unknown funding network")?;
            let provider = providers
                .get(chain)
                .map_err(|_| "Funding RPC unavailable")?;
            if Some(
                crate::chain::read_cache::chain_id(provider)
                    .await
                    .map_err(|_| "Funding chain identity unavailable")?,
            ) != crate::chain::chain_id_for(chain)
            {
                return Err("Funding chain mismatch");
            }
            let balance = provider.get_balance(operator).await.ok();
            let price = crate::setup::going_fee_per_gas(provider)
                .await
                .map_err(|_| "Current gas price unavailable")?;
            let (reserve, _) = reserves(price).ok_or("Invalid gas price")?;
            let mut v = summarize(
                balance,
                &[
                    Component::known("operator_reserve", reserve, "Current action reserve"),
                    Component::unknown(
                        "remaining_setup_and_protection",
                        "Use the write-enabled owner setup to price remaining transactions and its reviewed funding route",
                    ),
                ],
            );
            v["chain"] = json!(chain);
            v["address"] = json!(operator.to_checksum(None));
            v["asset"] = json!(network.native_symbol);
            // The read-only build never includes package access.
            v["package_access_included_wei"] = Value::Null;
            // The same one figure the write build gives.
            if let Some(amount) = crate::onboard::quick_setup::send_amount(&v) {
                v["send_amount"] = json!(amount);
            }
            Ok::<_, &str>(v)
        };
        match tokio::time::timeout(std::time::Duration::from_secs(25), read).await {
            Ok(Ok(v)) => v,
            _ => {
                json!({"chain":chain,"address":operator,"unavailable":"Funding estimate unavailable; refresh before funding"})
            }
        }
    }
}

#[cfg(all(test, feature = "write"))]
mod tests {
    use super::*;

    /// The mock's "About $X": dollars to 2 decimals, rounded up, never down.
    #[test]
    fn the_send_amount_in_dollars_rounds_up_to_the_cent() {
        let price = U256::from(3_000u64) * U256::from(10u64).pow(U256::from(18u8));
        // 0.0076 ETH at $3000 = $22.80 exactly.
        assert_eq!(
            usd_figure(U256::from(7_600_000_000_000_000u64), price).as_deref(),
            Some("22.80")
        );
        // A hair over rounds up to the next cent.
        assert_eq!(
            usd_figure(U256::from(7_600_000_000_000_001u64), price).as_deref(),
            Some("22.81")
        );
        assert_eq!(usd_figure(U256::from(1u8), price).as_deref(), Some("0.01"));
        assert!(usd_figure(U256::from(1u8), U256::ZERO).is_none());
    }

    /// Only a registered route with a price the oracle answers gives the
    /// figure; a stale feed (the oracle reverts) or no route omits it.
    #[tokio::test]
    async fn the_dollar_figure_needs_a_readable_fresh_price() {
        let wei = U256::from(7_600_000_000_000_000u64);
        let word = |b: bool| format!("0x{:064x}", u8::from(b));
        let price = format!(
            "0x{:064x}",
            U256::from(3_000u64) * U256::from(10u64).pow(U256::from(18u8))
        );
        let read = |answers: Vec<Result<String, ()>>| async move {
            let a = alloy::providers::mock::Asserter::new();
            for x in answers {
                match x {
                    Ok(v) => a.push_success(&v),
                    Err(()) => a.push_failure_msg("execution reverted: stale price"),
                }
            }
            let p = alloy::providers::ProviderBuilder::new().connect_mocked_client(a);
            native_usd(&p, Address::repeat_byte(1), Address::repeat_byte(2), wei).await
        };
        assert_eq!(
            read(vec![Ok(word(true)), Ok(price)]).await.as_deref(),
            Some("22.80")
        );
        // Stale: the price call reverts. Omitted.
        assert!(read(vec![Ok(word(true)), Err(())]).await.is_none());
        // No route for the wrapped coin. Omitted.
        assert!(read(vec![Ok(word(false))]).await.is_none());
        // Unreadable. Omitted.
        assert!(read(vec![Err(())]).await.is_none());
    }

    #[test]
    fn hyperevm_gets_no_converted_eth_suggestion_and_asks_in_hype() {
        assert!(starting_recommendation("hyperevm").is_none());
        assert_eq!(
            starting_recommendation("base"),
            Some(U256::from(
                crate::reads::funding_recommendation::STARTING_GAS_WEI
            ))
        );
        let block = json!({"address": "0x1111111111111111111111111111111111111111",
            "balance_wei": "0", "known_shortfall_wei": "1000000000000000", "status": "partial"});
        assert_eq!(
            crate::onboard::quick_setup::starting_gas_bound(&block),
            Ok(Some(U256::from(1_000_000_000_000_000u64)))
        );
        let ask = crate::onboard::quick_setup::fund_the_operator_from("hyperevm", &block);
        assert!(ask.contains("0.001 HYPE on HyperEVM"), "{ask}");
        assert!(!ask.contains("ETH"), "{ask}");
    }
}

#[cfg(all(test, feature = "write"))]
#[path = "operator_funding_tests.rs"]
mod setup_shortfall_tests;
