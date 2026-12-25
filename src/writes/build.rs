//! Shared build step of the write pipeline: resolve a CallSpec into concrete
//! calldata (BuiltCall) + the identity key sim receipts bind to.
//!
//! The encoding moved to `makinax::ext`. What stays here is this
//! product's own:
//!
//! - the call-spec types the MCP tool schemas are generated from
//!   ([`CallSpec`], [`BridgeOrderArgs`], [`SwapOrderArgs`]): their doc
//!   comments SHIP to the agent, so they keep this product's wording; each
//!   converts field-for-field into makinax's (same serde shape);
//! - [`build_call`]/[`build_call_with_cctp`] over `&MachineConfig` and a
//!   signed deployment [`Route`], keeping this product's refusal wording and
//!   its operational-token measurement on harvests.

use serde::{Deserialize, Serialize};

pub use makinax::ext::build::{empty_accounting_for, parse_hex};
pub use makinax::ext::{BuiltCall, call_key};

use crate::{
    bridges::{cctp::CctpRoute, metadata::Route},
    error::{Error, Result},
    instructions::{InstructionLibrary, builder::ParamMap},
    settings::MachineConfig,
};

/// What to simulate/execute. `kind` discriminates; the old dev-mode write
/// tools map 1:1 onto the first three variants.
#[derive(Debug, Clone, Deserialize, Serialize, schemars::JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case")]
// The published schema takes no other field, and the tools refuse one (`tools::inputs::whole_call`).
// Not serde's own rule: calls Orbit saved earlier are read with this type too.
#[schemars(deny_unknown_fields)]
pub enum CallSpec {
    ManagePosition {
        /// Qualified management action name, e.g. "aavev3.add_collateral.USDC".
        mgmt_action: String,
        /// Amounts are in BASE UNITS (the token's smallest unit), not token
        /// units: with 6 decimals, 20 USDC is "20000000" and "20" is
        /// 0.00002 USDC. The token's decimals are in get_balances or
        /// get_portfolio. A failed simulation restates the amount it read.
        #[serde(default)]
        mgmt_params: ParamMap,
        /// Accounting action override. Default: the rootfile's paired accounting
        /// instruction for the position, or (if none exists) the contract's
        /// empty-accounting sentinel — legal outside lockdown/WALLED mode.
        acct_action: Option<String>,
        #[serde(default)]
        acct_params: ParamMap,
    },
    Harvest {
        /// Qualified harvest action name: a `kind: "harvest"` entry from
        /// list_actions (`qualified_name`). One marked `claims_rewards`
        /// takes no params: Orbit fills the claim for this Safe, paid only
        /// to the Safe, and answers `nothing_to_claim` when there is none.
        action: String,
        /// That action's runtime params, by the names list_actions gives in
        /// its `params`; same encoding as `mgmt_params`. Amounts are in BASE
        /// UNITS (the token's smallest unit), not token units: with 6
        /// decimals, 20 USDC is "20000000".
        #[serde(default)]
        params: ParamMap,
        /// Usually leave this out. No Orbit tool builds a harvest swap order,
        /// and a get_swap_quote `quote_id` is not accepted here. To turn the
        /// harvested tokens into another token, harvest first, then swap with
        /// get_swap_quote and `kind: "swap"`. Only a caller that already holds
        /// a complete order (see its fields) passes one.
        #[serde(default)]
        swap_orders: Vec<SwapOrderArgs>,
    },
    Swap {
        /// Preferred: a fresh quote from get_swap_quote. The pipeline resolves
        /// it into a concrete order before building.
        #[serde(default)]
        quote_id: Option<String>,
        /// Dev-mode only when passed raw (without a quote_id).
        #[serde(default)]
        order: Option<SwapOrderArgs>,
    },
    Raw {
        to: String,
        /// 0x-hex calldata.
        data: String,
        /// Decimal wei; default 0.
        value: Option<String>,
    },
    Bridge {
        order: BridgeOrderArgs,
    },
}

#[derive(Debug, Deserialize, Serialize, schemars::JsonSchema, Clone)]
#[schemars(deny_unknown_fields)]
pub struct BridgeOrderArgs {
    // This field's doc ships in the MCP tool schema; `bridges::BridgeKind` is the single source for the ids, and `the_bridge_id_schema_doc_agrees_with_bridge_kind` asserts the doc agrees with it. Keep the doc short.
    /// On-chain bridge id: 1 = Across v4, 2 = LayerZero OFT, 3 = Circle CCTP v2.
    /// Only CCTP can be sent; Across and LayerZero are refused.
    /// CHOOSING: USDC → CCTP. Another token: swap to USDC, send it, swap back. See docs/BRIDGING.md.
    pub bridge_id: u16,
    /// Destination chain NAME (e.g. "mainnet") — resolved via chain_id_for.
    pub dest_chain: String,
    /// Defaults (resolve_call): matching [[safes.X.bridge_intents]] recipient,
    /// else the Safe configured on dest_chain. Refused before simulating when
    /// it is neither (`bridge_destination_no_safe`,
    /// `bridge_recipient_not_allowed`).
    #[serde(default)]
    pub recipient: Option<String>,
    /// The token to send: its address, or its symbol when exactly one of this
    /// Safe's tokens on the source chain has it.
    pub input_token: String,
    /// The token to receive: its address, or its symbol when exactly one of
    /// the Safe's tokens on the destination chain has it.
    pub output_token: String,
    /// Older form: uint256 decimal string, raw input-token units. Prefer
    /// `amount` (token units) or `amount_raw`.
    #[serde(default)]
    pub input_amount: String,
    /// Older form: uint256 decimal string, raw output-token units — the
    /// on-chain floor. Prefer `min_output` (token units) or `min_output_raw`.
    ///
    /// For CCTP this chooses SELF-CLAIM or FORWARDED delivery: equality with
    /// input_amount gives maxFee=0 and requests a 1:1 self-claim; a lower floor
    /// assigns the difference as the forwarding fee budget. The signed directed
    /// path must support the selected finality. Current Circle fees and the
    /// verified encoder govern whether the requested budget is sufficient;
    /// never assume a network pair is free or reuse an old fee quote.
    /// Compare the current fee with the transfer size before approving: a fixed
    /// fee has a larger percentage impact on a small transfer.
    #[serde(default)]
    pub min_output_amount: String,
    /// #110: the same amounts under the one rule; settled into
    /// `input_amount`/`min_output_amount` before anything is built.
    #[serde(flatten)]
    pub amounts: BridgeAmounts,
    /// Across: seconds past deposit for the fill deadline. Default 3600.
    ///
    /// AFTERWARDS, for either protocol: settlement is decided by a
    /// destination-chain event and nothing else. Check with
    /// `list_incomplete_operations` and read the `disposition` field (never match
    /// on status strings); `health_check` surfaces a CCTP burn that has gone
    /// unclaimed too long, with the calldata anyone can submit to finish it.
    #[serde(default)]
    pub fill_deadline_offset_s: Option<u32>,
    /// CCTP only: "standard" (DEFAULT) or "fast".
    ///
    /// Standard is the default. Availability comes from the signed directed
    /// path and is checked against its deployment. Fast is opt-in, needs a
    /// nonzero fee budget, and can require re-attestation after expiration.
    /// Request a current route quote; neither tier implies a universal fee.
    #[serde(default)]
    pub cctp_finality: Option<String>,
}

/// #110: a bridge's amounts under the one rule. `amount` is in token units
/// ("50" is 50 USDC) and `amount_raw` in base units; the same for the floor.
/// Give each once: these, or the older `input_amount`/`min_output_amount`.
#[derive(Debug, Default, Deserialize, Serialize, schemars::JsonSchema, Clone, PartialEq, Eq)]
pub struct BridgeAmounts {
    /// How much to send, in token units: "50" is 50 USDC, "0.05" is 0.05 WETH.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub amount: Option<String>,
    /// How much to send, in base units: "50000000" is 50 USDC.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub amount_raw: Option<String>,
    /// The least that must arrive, in the output token's units. The same
    /// floor `min_output_amount` sets; see it for how CCTP reads it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub min_output: Option<String>,
    /// The least that must arrive, in the output token's base units.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub min_output_raw: Option<String>,
}

impl BridgeAmounts {
    pub fn is_empty(&self) -> bool {
        *self == Self::default()
    }
}

impl BridgeOrderArgs {
    /// Caller finality must be explicit and supported by the signed path.
    pub fn cctp_finality(&self) -> Result<crate::bridges::cctp::CctpFinality> {
        match self.cctp_finality.as_deref() {
            None | Some("standard") => Ok(crate::bridges::cctp::CctpFinality::Standard),
            Some("fast") => Ok(crate::bridges::cctp::CctpFinality::Fast),
            _ => Err(Error::InvalidParams(
                "cctp_finality must be standard or fast".into(),
            )),
        }
    }
}

/// A complete swap order, as the module executes it. Orbit builds one from a
/// get_swap_quote `quote_id`; a raw one (a swap `order` without a quote, or a
/// harvest `swap_orders` entry) is passed as is.
#[derive(Debug, Deserialize, Serialize, schemars::JsonSchema, Clone)]
#[schemars(deny_unknown_fields)]
pub struct SwapOrderArgs {
    /// The module's registered swapper id for the router the `data` calls:
    /// the Safe's `[safes.<name>.swappers]` mapping (a swapper_not_configured
    /// refusal names it). Never a guess.
    pub swapper_id: u16,
    /// The token sold: a 0x address (symbols are not accepted here).
    pub input_token: String,
    /// The token bought: a 0x address (symbols are not accepted here).
    pub output_token: String,
    /// uint256 as decimal string, in the input token's base units.
    pub input_amount: String,
    /// uint256 as decimal string, in the output token's base units: the
    /// on-chain floor.
    pub min_output_amount: String,
    /// Hex-encoded calldata blob the swapper expects (`0x...`): the router
    /// call itself. Orbit does not produce it outside a quote.
    pub data: String,
}

impl From<&SwapOrderArgs> for makinax::ext::SwapOrderArgs {
    fn from(o: &SwapOrderArgs) -> Self {
        let SwapOrderArgs {
            swapper_id,
            input_token,
            output_token,
            input_amount,
            min_output_amount,
            data,
        } = o.clone();
        Self {
            swapper_id,
            input_token,
            output_token,
            input_amount,
            min_output_amount,
            data,
        }
    }
}

impl From<&BridgeOrderArgs> for makinax::ext::BridgeOrderArgs {
    fn from(o: &BridgeOrderArgs) -> Self {
        let BridgeOrderArgs {
            bridge_id,
            dest_chain,
            recipient,
            input_token,
            output_token,
            input_amount,
            min_output_amount,
            // Settled into the two fields above before a call is built
            // (`tools::inputs`); an unsettled amount leaves them empty and
            // the build refuses.
            amounts: _,
            fill_deadline_offset_s,
            cctp_finality,
        } = o.clone();
        Self {
            bridge_id,
            dest_chain,
            recipient,
            input_token,
            output_token,
            input_amount,
            min_output_amount,
            fill_deadline_offset_s,
            cctp_finality,
        }
    }
}

impl From<&CallSpec> for makinax::ext::CallSpec {
    fn from(spec: &CallSpec) -> Self {
        use makinax::ext::CallSpec as M;
        match spec.clone() {
            CallSpec::ManagePosition {
                mgmt_action,
                mgmt_params,
                acct_action,
                acct_params,
            } => M::ManagePosition {
                mgmt_action,
                mgmt_params,
                acct_action,
                acct_params,
            },
            CallSpec::Harvest {
                action,
                params,
                swap_orders,
            } => M::Harvest {
                action,
                params,
                swap_orders: swap_orders.iter().map(Into::into).collect(),
            },
            CallSpec::Swap { quote_id, order } => M::Swap {
                quote_id,
                order: order.as_ref().map(Into::into),
            },
            CallSpec::Raw { to, data, value } => M::Raw { to, data, value },
            CallSpec::Bridge { order } => M::Bridge {
                order: (&order).into(),
            },
        }
    }
}

/// The label for a call spec: `BuiltCall::label` is set from it and the operations-ledger `kind` is derived from it (`reliability::operation_kind`).
pub fn label_for(spec: &CallSpec) -> &'static str {
    makinax::ext::build::label_for(&spec.into())
}

pub fn build_call(
    cfg: &MachineConfig,
    lib: &InstructionLibrary,
    spec: &CallSpec,
) -> Result<BuiltCall> {
    build_call_with_cctp(cfg, lib, spec, None)
}

/// This product's refusals where makinax words its own neutrally.
const UNRESOLVED_BRIDGE: &str = "unresolved bridge order (recipient=None) reached build_call — pipeline::resolve_call must run first";
const UNSETTLED_BRIDGE: &str = "This bridge has no settled amount or minimum output, so nothing was built. Give `amount` or `amount_raw`, and `min_output` or `min_output_raw`.";
const CCTP_PATH_REQUIRED: &str = "CCTP requires a verified signed deployment path";

pub fn build_call_with_cctp(
    cfg: &MachineConfig,
    lib: &InstructionLibrary,
    spec: &CallSpec,
    cctp_route: Option<&Route>,
) -> Result<BuiltCall> {
    // The two "unresolved" refusals name this product's pipeline; each is the first check of its arm in makinax too, so ordering between refusals is unchanged.
    match spec {
        CallSpec::Swap {
            quote_id,
            order: None,
        } => {
            return Err(Error::InvalidParams(format!(
                "unresolved swap (quote_id {:?}) reached build_call — pipeline::resolve_call must run first",
                quote_id
            )));
        }
        // An order that skipped settling (`tools::inputs`) has an empty amount or floor, which the integer parser would read as 0; refused before any number parse.
        CallSpec::Bridge { order }
            if order.input_amount.trim().is_empty()
                || order.min_output_amount.trim().is_empty()
                || !order.amounts.is_empty() =>
        {
            return Err(Error::InvalidParams(UNSETTLED_BRIDGE.to_string()));
        }
        CallSpec::Bridge { order } if order.recipient.is_none() => {
            return Err(Error::InvalidParams(UNRESOLVED_BRIDGE.to_string()));
        }
        _ => {}
    }

    // A signed route is validated as a package fact before makinax sees it. An invalid one is withheld, and its refusal is reported at the point makinax asks for the route, after the checks that precede route validation.
    let (neutral, invalid) = match cctp_route {
        None => (None, None),
        Some(route) => match route.validate() {
            Ok(()) => (Some(CctpRoute::from(route)), None),
            Err(reason) => (None, Some(reason)),
        },
    };

    // The swapper id of a swap order was bound on-chain to the quote's router by `pipeline::resolve_call`, so makinax's config-mapping check is not applied here.
    let mut built = match makinax::ext::build::encode_call(
        &cfg.module_config(),
        lib,
        &spec.into(),
        neutral.as_ref(),
    ) {
        Ok(built) => built,
        Err(makinax::ext::Error::InvalidParams(msg))
            if msg == makinax::ext::build::CCTP_ROUTE_REQUIRED =>
        {
            return Err(match (cctp_route, invalid, spec) {
                // The route was supplied but failed validation; the route-chain check and finality parse run here, in that order.
                (Some(route), Some(reason), CallSpec::Bridge { order }) => {
                    let dest = crate::chain::chain_id_for(&order.dest_chain);
                    let source = crate::chain::chain_id_for(&cfg.chain);
                    if Some(route.from_chain) != source || Some(route.to_chain) != dest {
                        Error::InvalidParams("CCTP route differs from bridge order chains".into())
                    } else if let Err(e) = order.cctp_finality() {
                        e
                    } else {
                        Error::InvalidParams(reason)
                    }
                }
                _ => Error::InvalidParams(CCTP_PATH_REQUIRED.into()),
            });
        }
        Err(e) => return Err(crate::bridges::cctp::restore_product_wording(e)),
    };

    // Observe committed operational token outflows without changing the
    // HARVEST instruction, its Merkle leaf, or its policy direction.
    if let CallSpec::Harvest { action, params, .. } = spec {
        let a = lib.get(action)?;
        crate::perp_markets::check_cancel_params(a, params).map_err(Error::InvalidParams)?;
        built
            .affected_tokens
            .extend(crate::instructions::operational::measurement_tokens(
                lib.get(action)?,
            ));
        built.affected_tokens.sort();
        built.affected_tokens.dedup();
    }
    Ok(built)
}

/// A rewards-claim harvest (`writes::reward_claim`), with the claim words prepared by `pipeline::resolve_call` filled into the leaf's `MerklClaimData` slots.
/// Otherwise the plain harvest encoding; `call_key` covers the filled words, so a receipt for an older answer cannot authorise a newer one.
pub fn build_reward_claim(
    cfg: &MachineConfig,
    lib: &InstructionLibrary,
    spec: &CallSpec,
    claim: &crate::writes::reward_claim::PreparedClaim,
) -> Result<BuiltCall> {
    encode_reward_claim(cfg.module, lib, spec, claim)
}

/// [`build_reward_claim`] for a module address, so tests can drive a real module with no Orbit config.
pub fn encode_reward_claim(
    module: alloy::primitives::Address,
    lib: &InstructionLibrary,
    spec: &CallSpec,
    claim: &crate::writes::reward_claim::PreparedClaim,
) -> Result<BuiltCall> {
    use alloy::sol_types::SolCall;
    let CallSpec::Harvest {
        action,
        params,
        swap_orders,
    } = spec
    else {
        return Err(Error::Internal(eyre::eyre!(
            "claim words reached a call that is not a harvest"
        )));
    };
    if !swap_orders.is_empty() {
        return Err(Error::InvalidParams(
            "A rewards claim takes no swap orders. Claim first, then swap with get_swap_quote."
                .into(),
        ));
    }
    let a = lib.get(action)?;
    if !crate::writes::reward_claim::is_reward_claim(a) {
        return Err(Error::Internal(eyre::eyre!(
            "claim words reached `{action}`, which is not a rewards claim"
        )));
    }
    let inst = makinax::ext::instructions::build_instruction_with_meta(a, params, &claim.meta)?;
    let mut affected = inst.affectedTokens.clone();
    affected.extend(claim.rewards.iter().map(|r| r.token));
    affected.extend(crate::instructions::operational::measurement_tokens(a));
    affected.sort();
    affected.dedup();
    let data = crate::chain::module::IMakinaXModule::harvestCall {
        instruction: inst,
        swapOrders: vec![],
    }
    .abi_encode();
    Ok(BuiltCall {
        to: module,
        data: data.into(),
        value: alloy::primitives::U256::ZERO,
        label: label_for(spec),
        summary_json: serde_json::to_string(&serde_json::json!({
            "kind": "harvest", "action": action, "params": params, "swap_orders": [],
            "claims": claim.rewards,
        }))
        .unwrap_or_default(),
        affected_tokens: affected,
        is_manage_position: false,
        has_real_accounting: false,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::chain::module::IMakinaXModule;
    use alloy::primitives::U256;
    use alloy::sol_types::SolCall;

    #[tokio::test]
    async fn bridge_call_encodes_send_out_bridge_transfer() {
        let cfg =
            crate::setup::requirements::tests_support::demo_settings_dead_rpc().machines["demo"]
                .clone();
        let lib = crate::setup::requirements::tests_support::base_lib().await;
        let args = BridgeOrderArgs {
            bridge_id: 1,
            dest_chain: "mainnet".into(),
            recipient: Some("0x5aFE00000000000000000000000000000000A001".into()),
            input_token: "0x4200000000000000000000000000000000000006".into(),
            output_token: "0xC02aaA39b223FE8D0A0e5C4F27eAD9083C756Cc2".into(),
            input_amount: "1000000000000000".into(),
            min_output_amount: "990000000000000".into(),
            amounts: Default::default(),
            fill_deadline_offset_s: None,
            cctp_finality: None,
        };
        let built = build_call(&cfg, &lib, &CallSpec::Bridge { order: args }).unwrap();
        assert_eq!(built.label, "bridge");
        assert_eq!(built.to, cfg.module);
        assert_eq!(
            &built.data[..4],
            IMakinaXModule::sendOutBridgeTransferCall::SELECTOR
        );
        let decoded = IMakinaXModule::sendOutBridgeTransferCall::abi_decode(&built.data).unwrap();
        assert_eq!(decoded.order.bridgeId, 1);
        assert_eq!(decoded.order.destinationChainId, U256::from(1u64));
        let extra = crate::bridges::across::encode_extra_data(
            "0xC02aaA39b223FE8D0A0e5C4F27eAD9083C756Cc2"
                .parse()
                .unwrap(),
            3600,
        );
        assert_eq!(decoded.order.extraData, extra);
    }

    #[tokio::test]
    async fn bridge_call_requires_resolved_recipient_and_known_bridge() {
        let cfg =
            crate::setup::requirements::tests_support::demo_settings_dead_rpc().machines["demo"]
                .clone();
        let lib = crate::setup::requirements::tests_support::base_lib().await;
        let mk = |bridge_id: u16, recipient: Option<String>| BridgeOrderArgs {
            bridge_id,
            dest_chain: "mainnet".into(),
            recipient,
            input_token: "0x4200000000000000000000000000000000000006".into(),
            output_token: "0xC02aaA39b223FE8D0A0e5C4F27eAD9083C756Cc2".into(),
            input_amount: "1000000000000000".into(),
            min_output_amount: "990000000000000".into(),
            amounts: Default::default(),
            fill_deadline_offset_s: None,
            cctp_finality: None,
        };

        // An unresolved recipient reaching build_call names resolve_call in the error.
        let err = build_call(&cfg, &lib, &CallSpec::Bridge { order: mk(1, None) }).unwrap_err();
        let msg = err.to_string();
        assert!(msg.contains("resolve_call"), "{msg}");

        // Even with a resolved recipient, an unknown bridge id is refused: build_call must not trust a caller that bypassed the pipeline.
        let err = build_call(
            &cfg,
            &lib,
            &CallSpec::Bridge {
                order: mk(
                    99,
                    Some("0x5aFE00000000000000000000000000000000A001".into()),
                ),
            },
        )
        .unwrap_err();
        assert!(err.to_string().contains("99"), "{}", err);
    }

    /// The shipped schema doc and `BridgeKind` must name the same protocols.
    ///
    /// Asserted against the generated schema, which is the artifact that ships.
    #[test]
    fn the_bridge_id_schema_doc_agrees_with_bridge_kind() {
        use crate::bridges::BridgeKind;

        let schema = serde_json::to_value(schemars::schema_for!(BridgeOrderArgs)).unwrap();
        let doc = schema
            .pointer("/properties/bridge_id/description")
            .and_then(|d| d.as_str())
            .expect("bridge_id must carry a description into the tool schema")
            .to_string();

        // Every id Orbit recognises must be named, and named correctly.
        for kind in [BridgeKind::AcrossV4, BridgeKind::LzV2, BridgeKind::CctpV2] {
            let id = kind.id();
            let name = kind.protocol();
            // The protocol word closest to its id; a transposition puts the wrong word next to the number.
            let needle_a = format!("{id} = {name}");
            assert!(
                doc.contains(&needle_a),
                "the shipped schema doc must say `{needle_a}` (BridgeKind is the measured \
                 authority); it says: {doc}"
            );
        }
        // And it must not carry a transposed pairing in any form.
        for wrong in ["CCTP (2)", "LZ (3)", "2 = Circle CCTP", "3 = LayerZero"] {
            assert!(
                !doc.contains(wrong),
                "the shipped schema doc still carries the transposed pairing `{wrong}`: {doc}"
            );
        }
        // It must not send another token to a bridge Orbit refuses.
        assert!(
            doc.contains("Across and LayerZero are refused") && !doc.contains("→ Across"),
            "{doc}"
        );
        // It must also not claim CCTP is unbuildable.
        for stale in ["Only Across is buildable", "only Across is buildable"] {
            assert!(
                !doc.contains(stale),
                "the shipped schema doc still says CCTP cannot be built: {doc}"
            );
        }
    }

    /// The decision content an agent needs must survive into the shipped schema.
    ///
    /// Asserts, against the generated schema and keyed on load-bearing phrases rather than exact sentences: which field selects the CCTP path, that cost is flat (so rate-heavy at small size), and where to look afterwards (read `disposition`, not a status string).
    #[test]
    fn the_shipped_schema_carries_the_bridge_decision() {
        let schema = serde_json::to_value(schemars::schema_for!(BridgeOrderArgs)).unwrap();
        let field = |name: &str| -> String {
            schema
                .pointer(&format!("/properties/{name}/description"))
                .and_then(|d| d.as_str())
                .unwrap_or_default()
                .to_string()
        };
        let whole = serde_json::to_string(&schema).unwrap();

        // The path-selection rule, on the field that decides it.
        let floor = field("min_output_amount");
        for needle in ["1:1", "SELF-CLAIM", "FORWARDED", "signed directed"] {
            assert!(
                floor.contains(needle),
                "min_output_amount's shipped description must explain the CCTP path choice \
                 (missing {needle:?}): {floor}"
            );
        }

        // Quote and size guidance must not freeze a historical fee.
        assert!(
            floor.contains("current fee") && floor.contains("transfer size"),
            "the shipped schema must require current fee and size comparison: {floor}"
        );

        // Where to check afterwards, and the disposition rule.
        assert!(
            whole.contains("list_incomplete_operations") && whole.contains("disposition"),
            "the shipped schema must say where to check status and to read `disposition`"
        );

        // Fast stays opt-in with its hazard named, wherever that lives.
        assert!(
            whole.contains("re-attestation") && whole.contains("opt-in"),
            "Fast's expiry hazard and opt-in status must reach the caller"
        );
    }

    /// This product's refusal wording, where makinax words its own neutrally.
    #[tokio::test]
    async fn the_product_refusals_keep_their_exact_wording() {
        let cfg =
            crate::setup::requirements::tests_support::demo_settings_dead_rpc().machines["demo"]
                .clone();
        let lib = crate::setup::requirements::tests_support::base_lib().await;
        let err = build_call(
            &cfg,
            &lib,
            &CallSpec::Swap {
                quote_id: Some("q_1".into()),
                order: None,
            },
        )
        .unwrap_err();
        assert_eq!(
            err.to_string(),
            Error::InvalidParams(
                "unresolved swap (quote_id Some(\"q_1\")) reached build_call — pipeline::resolve_call must run first".into()
            )
            .to_string()
        );
        let order = |bridge_id: u16, recipient: Option<&str>| BridgeOrderArgs {
            bridge_id,
            dest_chain: "mainnet".into(),
            recipient: recipient.map(Into::into),
            input_token: "0x833589fCD6eDb6E08f4c7C32D4f71b54bdA02913".into(),
            output_token: "0xA0b86991c6218b36c1d19D4a2e9Eb0cE3606eB48".into(),
            input_amount: "1000000".into(),
            min_output_amount: "1000000".into(),
            amounts: Default::default(),
            fill_deadline_offset_s: None,
            cctp_finality: None,
        };
        let err = build_call(
            &cfg,
            &lib,
            &CallSpec::Bridge {
                order: order(1, None),
            },
        )
        .unwrap_err();
        assert_eq!(
            err.to_string(),
            Error::InvalidParams(
                "unresolved bridge order (recipient=None) reached build_call — pipeline::resolve_call must run first".into()
            )
            .to_string()
        );
        let recipient = Some("0x2222222222222222222222222222222222222222");
        let err = build_call(
            &cfg,
            &lib,
            &CallSpec::Bridge {
                order: order(3, recipient),
            },
        )
        .unwrap_err();
        assert_eq!(
            err.to_string(),
            Error::InvalidParams("CCTP requires a verified signed deployment path".into())
                .to_string()
        );

        // A signed route the package check refuses keeps the package check's text, after the route-chain check.
        let good = six_path_route(8453, 1);
        let mut bad = good.clone();
        bad.source.bridge_id = 1;
        let err = build_call_with_cctp(
            &cfg,
            &lib,
            &CallSpec::Bridge {
                order: order(3, recipient),
            },
            Some(&bad),
        )
        .unwrap_err();
        assert_eq!(
            err.to_string(),
            Error::InvalidParams(bad.validate().unwrap_err()).to_string()
        );
        let mut elsewhere = bad.clone();
        elsewhere.to_chain = 10;
        let err = build_call_with_cctp(
            &cfg,
            &lib,
            &CallSpec::Bridge {
                order: order(3, recipient),
            },
            Some(&elsewhere),
        )
        .unwrap_err();
        assert_eq!(
            err.to_string(),
            Error::InvalidParams("CCTP route differs from bridge order chains".into()).to_string()
        );
        // And tokens that are not the route's keep the signed-path wording.
        let mut wrong = order(3, recipient);
        wrong.input_token = "0x4200000000000000000000000000000000000006".into();
        let err = build_call_with_cctp(&cfg, &lib, &CallSpec::Bridge { order: wrong }, Some(&good))
            .unwrap_err();
        assert_eq!(
            err.to_string(),
            Error::InvalidParams(crate::bridges::cctp::TOKENS_OR_FINALITY_DIFFER.into())
                .to_string()
        );
    }

    fn six_path_route(from: u64, to: u64) -> Route {
        let v: serde_json::Value = serde_json::from_str(include_str!(
            "../../tests/fixtures/cctp-six-paths.unsigned.json"
        ))
        .unwrap();
        let c: crate::bridges::metadata::BridgeConfiguration =
            serde_json::from_value(v["bridge_configuration"].clone()).unwrap();
        c.route(from, to).unwrap()
    }

    /// A CCTP build records the signed route in `summary_json`: the metadata `Route` with this module as sender, serialized in place; the ledger and the claim path read it back.
    #[tokio::test]
    async fn a_cctp_build_records_the_route_exactly_as_before() {
        let cfg =
            crate::setup::requirements::tests_support::demo_settings_dead_rpc().machines["demo"]
                .clone();
        let lib = crate::setup::requirements::tests_support::base_lib().await;
        let route = six_path_route(8453, 1);
        let order = BridgeOrderArgs {
            bridge_id: 3,
            dest_chain: "mainnet".into(),
            recipient: Some("0x2222222222222222222222222222222222222222".into()),
            input_token: format!("{:?}", route.source.usdc),
            output_token: format!("{:?}", route.destination.usdc),
            input_amount: "1000000".into(),
            min_output_amount: "1000000".into(),
            amounts: Default::default(),
            fill_deadline_offset_s: None,
            cctp_finality: None,
        };
        let built = build_call_with_cctp(
            &cfg,
            &lib,
            &CallSpec::Bridge {
                order: order.clone(),
            },
            Some(&route),
        )
        .unwrap();
        // The same computation, verbatim.
        let mut summary = serde_json::json!({ "kind": "bridge", "order": order });
        let mut recorded = route.clone();
        recorded.message_sender = Some(cfg.module);
        summary["cctp_route"] = serde_json::to_value(recorded).unwrap();
        assert_eq!(built.summary_json, serde_json::to_string(&summary).unwrap());
        assert_eq!(built.affected_tokens, vec![route.source.usdc]);
        let decoded = IMakinaXModule::sendOutBridgeTransferCall::abi_decode(&built.data).unwrap();
        assert_eq!(decoded.order.bridgeId, 3);
    }

    /// The schema says where a harvest's values come from, that a quote id is not a harvest swap order, and that tokens are addresses.
    #[test]
    fn a_harvest_schema_says_where_its_values_come_from() {
        let schema = serde_json::to_string(&schemars::schema_for!(CallSpec)).unwrap();
        for needle in [
            "Qualified harvest action name",
            "is not accepted here",
            "No Orbit tool builds a harvest swap order",
            "swappers]` mapping",
            "The token sold: a 0x address",
            "The token bought: a 0x address",
        ] {
            assert!(schema.contains(needle), "missing {needle}: {schema}");
        }
    }

    /// Every variant converts into makinax's spec with the same serialized shape.
    #[test]
    fn every_call_spec_converts_with_the_same_serialized_shape() {
        let swap = SwapOrderArgs {
            swapper_id: 1,
            input_token: "0x01".into(),
            output_token: "0x02".into(),
            input_amount: "3".into(),
            min_output_amount: "2".into(),
            data: "0x".into(),
        };
        let specs = [
            CallSpec::ManagePosition {
                mgmt_action: "a.b.c".into(),
                mgmt_params: [(
                    "x".to_string(),
                    crate::instructions::builder::ParamValue::Str("1".into()),
                )]
                .into(),
                acct_action: Some("a.acct.c".into()),
                acct_params: Default::default(),
            },
            CallSpec::Harvest {
                action: "h".into(),
                params: Default::default(),
                swap_orders: vec![swap.clone()],
            },
            CallSpec::Swap {
                quote_id: Some("q".into()),
                order: Some(swap),
            },
            CallSpec::Raw {
                to: "0x03".into(),
                data: "0x04".into(),
                value: Some("5".into()),
            },
            CallSpec::Bridge {
                order: BridgeOrderArgs {
                    bridge_id: 3,
                    dest_chain: "mainnet".into(),
                    recipient: None,
                    input_token: "0x05".into(),
                    output_token: "0x06".into(),
                    input_amount: "7".into(),
                    min_output_amount: "7".into(),
                    amounts: Default::default(),
                    fill_deadline_offset_s: Some(60),
                    cctp_finality: Some("fast".into()),
                },
            },
        ];
        for spec in &specs {
            let neutral = makinax::ext::CallSpec::from(spec);
            assert_eq!(
                serde_json::to_value(&neutral).unwrap(),
                serde_json::to_value(spec).unwrap()
            );
            assert_eq!(label_for(spec), makinax::ext::build::label_for(&neutral));
        }
    }
}
/// An empty amount or floor (an order that skipped settling) is refused before any number is parsed; "" must never build as 0.
#[tokio::test]
async fn an_unsettled_bridge_amount_never_builds() {
    let cfg = crate::setup::requirements::tests_support::demo_settings_dead_rpc().machines["demo"]
        .clone();
    let lib = crate::setup::requirements::tests_support::base_lib().await;
    let order = |input: &str, floor: &str, amounts: BridgeAmounts| BridgeOrderArgs {
        bridge_id: 1,
        dest_chain: "mainnet".into(),
        recipient: Some("0x5aFE00000000000000000000000000000000A001".into()),
        input_token: "0x4200000000000000000000000000000000000006".into(),
        output_token: "0xC02aaA39b223FE8D0A0e5C4F27eAD9083C756Cc2".into(),
        input_amount: input.into(),
        min_output_amount: floor.into(),
        amounts,
        fill_deadline_offset_s: None,
        cctp_finality: None,
    };
    let units = BridgeAmounts {
        min_output: Some("1".into()),
        ..Default::default()
    };
    for o in [
        order("1000", "", Default::default()),
        order("", "990", Default::default()),
        order(" ", " ", Default::default()),
        order("1000", "990", units),
    ] {
        let e = build_call(&cfg, &lib, &CallSpec::Bridge { order: o }).unwrap_err();
        assert!(e.to_string().contains("amount"), "{e}");
    }
}
