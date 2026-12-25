//! HyperCore transfer preflight. A withdraw to HyperEVM is a Core action the EVM receipt can never
//! prove (CoreWriter validates nothing), so Orbit checks what Core will need before simulating, and
//! afterwards reads Core's state, never the receipt, to say what happened.
use alloy::primitives::{Address, U256};
use serde_json::{Value, json};

use crate::tools::WITHDRAW_AMOUNT_UNIT;
use crate::{Error, Result, writes::corewriter::CoreWriterEvidence};

/// A withdraw with no spot HYPE at all is dropped by HyperCore after the EVM transaction succeeds,
/// so it is refused before anything is sent. Zero against non-zero only: no per-withdraw figure is
/// published and Orbit invents none.
pub const CORE_HYPE_MISSING: &str = "core_hype_missing";
/// The top-level execute status for a transaction HyperEVM confirmed whose
/// HyperCore effect has not been confirmed yet. Never "success".
pub const SENT_WAITING_FOR_HYPERLIQUID: &str =
    crate::broadcast_outcome::exec_status::SENT_WAITING_FOR_HYPERLIQUID;
/// What a sent transfer says when Core did not confirm it inside execute.
pub const NOT_CONFIRMED_YET_LINE: &str = "Sent, but not confirmed: HyperEVM accepted the transaction, and Hyperliquid has not shown the move yet. Hyperliquid may have refused it; if so, the funds stayed where they were. Do not send it again yet. Check list_executions in a few minutes, or the Safe's Hyperliquid account history, to see whether the move went through.";
/// The whole balance may meet a Hyperliquid fee; said, not refused.
pub const WHOLE_BALANCE_NOTE: &str = "This moves your whole USDC balance. If Hyperliquid takes a transfer fee from it, it may refuse; a slightly smaller amount avoids that.";
/// A class transfer spends no HYPE, but a later withdraw will.
pub const CLASS_NO_HYPE_NOTE: &str =
    "Your trading account holds no HYPE; a later withdraw to HyperEVM needs a little for gas.";
/// A withdraw that would leave less than Hyperliquid's one-time activation fee plus Core gas on spot
/// USDC, on the account's first transfer out.
pub const CORE_ACTIVATION_FEE_NEEDED: &str = "core_activation_fee_needed";
/// The documented fee: 1 USDC (1 quote token), in 8-decimal Core units.
const ACTIVATION_FEE_8DP: u64 = 100_000_000;
/// A transfer from HyperCore to HyperEVM costs 200k gas at the base gas price of the next HyperEVM
/// block.
pub const CORE_TO_EVM_GAS_UNITS: u128 = 200_000;
const USDC_SYSTEM: Address =
    alloy::primitives::address!("2000000000000000000000000000000000000000");

/// The Core transfer this call would place, read from the captured intent.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TransferKind {
    /// Action 13 `sendAsset` of USDC to the USDC system address: amount in 8-decimal Core units.
    WithdrawToEvm { amount_8dp: u64 },
    /// Action 7 `usdClassTransfer` between perp and spot: amount in the 6-decimal USD units of the
    /// perp collateral.
    ClassTransfer { amount_6dp: u64, to_perp: bool },
    /// Action 1, the bounded HYPE spot buy (spot asset 10107, buy, IOC). Not a transfer, but its
    /// Core effect is judged the same way: spot USDC must cover it before, and spot HYPE must rise
    /// after. Size and highest price on the 8-decimal wire.
    SpotBuy { sz_8dp: u64, limit_px_8dp: u64 },
    /// Action 13 `sendAsset` of USDC (token 0) between two of the Safe's OWN perp dexes, the
    /// default dex and one HIP-3 dex, to the Safe itself (the dex-margin actions). The amount is
    /// USDC token wei, 8 decimals (proven live 2 Dec: 500000000 moved exactly 5 USDC), NOT the
    /// 6-decimal perp USD of a deposit or a class transfer.
    DexMove {
        amount_8dp: u64,
        source_dex: u32,
        destination_dex: u32,
    },
}

/// A dex move that would leave its dex above the leverage limit.
pub const DEX_MOVE_OVER_LEVERAGE: &str = "dex_move_over_leverage";

/// The refusal when the Safe's Hyperliquid spot USDC does not cover the purchase at its highest
/// price.
pub const SPOT_BUY_USDC_SHORT: &str = "spot_usdc_insufficient_for_buy";
/// What a sent spot buy says until Core shows the HYPE.
pub const SPOT_BUY_SENT_LINE: &str = "Your HYPE purchase is confirmed on HyperEVM. Hyperliquid has not reported the result yet; this updates automatically.";

/// The one spot buy this call places, read from the captured intent: exactly one Core action, sent
/// by this Safe, an action-1 buy on a reviewed spot-buy market. `None` for anything else.
pub fn spot_buy_intent(
    evidence: Option<&CoreWriterEvidence>,
    safe: Address,
) -> Option<TransferKind> {
    use alloy::sol_types::SolValue;
    let evidence = evidence?;
    if !evidence.complete || evidence.account != safe || evidence.actions.len() != 1 {
        return None;
    }
    let data: &[u8] = evidence.actions[0].as_ref();
    if data.len() != 4 + 7 * 32 || data[..4] != [1, 0, 0, 1] {
        return None;
    }
    let order = crate::pipeline::core_perp::CoreLimitOrder::abi_decode(&data[4..]).ok()?;
    let asset = order.asset.to_string();
    (order.isBuy
        && !order.reduceOnly
        && crate::perp_markets::SPOT_BUY_MARKETS
            .iter()
            .any(|(a, _)| *a == asset))
    .then_some(TransferKind::SpotBuy {
        sz_8dp: order.sz,
        limit_px_8dp: order.limitPx,
    })
}

/// Perp-account USDC of the Safe's Core account at one observation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CorePerp {
    pub withdrawable_usdc: String,
    pub equity_usdc: String,
    pub observed_at_ms: u64,
}

/// Whether Core's valuation was verified for this preflight: the exchange's equity against the
/// margin precompile.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Valuation {
    Verified,
    Unverified(&'static str),
}

/// Spot balances of the Safe's Core account at one observation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CoreSpot {
    pub usdc: String,
    pub hype: String,
    pub observed_at_ms: u64,
}

/// How far before the recorded send time the ledger is searched for a dex move. The send time is
/// taken after the HyperEVM receipt, and HyperCore may apply the action before that receipt is
/// seen, which Orbit waits up to two minutes for: the search starts as much earlier as the order
/// check allows (`hl_monitor::RECORDED_AFTER_MS`).
pub const DEX_MOVE_LEDGER_MARGIN_S: i64 = 150;

/// The Safe's Hyperliquid ledger as read for a sent dex move: the exchange's names for the move's
/// dexes (`perpDexs`; `""` is the default dex) and the `userNonFundingLedgerUpdates` rows from
/// `start_ms`.
#[derive(Clone, Debug, PartialEq)]
pub struct DexMoveLedger {
    pub names: Vec<(u32, String)>,
    pub rows: Value,
    pub start_ms: u64,
    /// The sends in Orbit's own records these rows could belong to ([`send_group`]).
    pub group: SendGroup,
}

/// Where a dex move's ledger search starts: the send time less the margin, in milliseconds.
pub fn dex_move_ledger_start_ms(sent_unix: i64) -> u64 {
    u64::try_from(sent_unix.saturating_sub(DEX_MOVE_LEDGER_MARGIN_S))
        .unwrap_or(0)
        .saturating_mul(1000)
}

/// The ledger for the move a sent block records, read now; `None` when it could not be read (or
/// the block names no dexes).
pub async fn read_dex_move_ledger(
    safe: Address,
    sent: &Value,
    group: SendGroup,
) -> Option<DexMoveLedger> {
    let dex = |k: &str| sent[k].as_u64().and_then(|d| u32::try_from(d).ok());
    let (source, destination) = (dex("source_dex")?, dex("destination_dex")?);
    let start_ms = dex_move_ledger_start_ms(group.earliest());
    let (names, rows) =
        crate::pipeline::core_perp::dex::ledger_since(safe, &[source, destination], start_ms)
            .await?;
    Some(DexMoveLedger {
        names,
        rows,
        start_ms,
        group,
    })
}

fn word(bytes: &[u8], i: usize) -> Option<&[u8]> {
    bytes.get(4 + 32 * i..4 + 32 * (i + 1))
}

/// True when this call's only Core intent is a class transfer between the Safe's OWN spot and perp
/// accounts (action 7), in either direction.
///
/// Policy treats it as neutral: no exposure changes and there is nothing to price. A withdraw to
/// HyperEVM (action 13) is NOT this. An unreadable or ambiguous capture answers `false`.
pub fn is_internal_class_transfer(evidence: Option<&CoreWriterEvidence>, safe: Address) -> bool {
    matches!(
        transfer_intent(evidence, safe),
        Ok(Some(TransferKind::ClassTransfer { .. }))
    )
}

/// True when this call's only Core intent moves the Safe's OWN USDC inside its own Hyperliquid
/// account: a class transfer (action 7) or a move between two of its perp dexes (action 13 to the
/// Safe itself). Same asset, same owner, 1:1: neutral. Which dexes may be moved between is the
/// transfer preflight's to check (`gather`), before this is ever asked.
pub fn is_internal_transfer(evidence: Option<&CoreWriterEvidence>, safe: Address) -> bool {
    matches!(
        transfer_intent(evidence, safe),
        Ok(Some(
            TransferKind::ClassTransfer { .. } | TransferKind::DexMove { .. }
        ))
    )
}

/// The one transfer intent in the evidence, or `None` when the call places no
/// transfer; an ambiguous or foreign capture is a typed refusal.
pub fn transfer_intent(
    evidence: Option<&CoreWriterEvidence>,
    safe: Address,
) -> Result<Option<TransferKind>> {
    let Some(evidence) = evidence else {
        return Ok(None);
    };
    let transfers: Vec<&[u8]> = evidence
        .actions
        .iter()
        .map(|a| a.as_ref())
        .filter(|data: &&[u8]| {
            data.len() >= 4 && data[..3] == [1, 0, 0] && matches!(data[3], 7 | 13)
        })
        .collect();
    if transfers.is_empty() {
        return Ok(None);
    }
    if !evidence.complete || evidence.account != safe {
        return Err(refused(
            "core_transfer_unverified",
            "The simulation produced a HyperCore transfer that was not sent by this Safe or could not be read completely, so Orbit cannot check it. Nothing was sent.",
            "CoreWriter evidence incomplete or from another sender",
        ));
    }
    if transfers.len() > 1 {
        return Err(refused(
            "core_transfer_ambiguous",
            "The simulation produced more than one HyperCore transfer, so Orbit cannot attribute the amount. Nothing was sent. Simulate one transfer at a time.",
            "more than one transfer action captured",
        ));
    }
    let data = transfers[0];
    let amount = |i: usize| -> Result<u64> {
        let w = word(data, i).ok_or_else(|| refused("core_transfer_unverified", "The HyperCore transfer payload is malformed, so Orbit cannot read its amount. Nothing was sent.", "short payload"))?;
        u64::try_from(U256::from_be_slice(w)).map_err(|_| {
            refused(
                "core_transfer_unverified",
                "The HyperCore transfer amount is out of range. Nothing was sent.",
                "amount exceeds u64",
            )
        })
    };
    match data[3] {
        13 => {
            let destination = word(data, 0).map(|w| Address::from_slice(&w[12..]));
            let token = word(data, 4).map(U256::from_be_slice);
            // A move between the Safe's own perp dexes: to the Safe itself, USDC, from the default
            // dex to one HIP-3 dex or back. Whether that dex is declared is checked with the
            // signed block (`gather`).
            if destination == Some(safe) && token == Some(U256::ZERO) && data.len() == 4 + 6 * 32 {
                let dex = |i: usize| {
                    word(data, i)
                        .map(U256::from_be_slice)
                        .and_then(|v| u32::try_from(v).ok())
                };
                let sub_account = word(data, 1).map(U256::from_be_slice);
                return match (sub_account, dex(2), dex(3)) {
                    (Some(sub), Some(from), Some(to))
                        if sub.is_zero()
                            && from != to
                            && (from == 0 || to == 0)
                            && from != u32::MAX
                            && to != u32::MAX =>
                    {
                        Ok(Some(TransferKind::DexMove {
                            amount_8dp: amount(5)?,
                            source_dex: from,
                            destination_dex: to,
                        }))
                    }
                    _ => Err(refused(
                        "core_transfer_unverified",
                        DEX_MOVE_UNSUPPORTED,
                        "sendAsset to the Safe is not a move between the default perp dex and one other dex",
                    )),
                };
            }
            if destination != Some(USDC_SYSTEM)
                || token != Some(U256::ZERO)
                || data.len() != 4 + 6 * 32
            {
                return Err(refused(
                    "core_transfer_unverified",
                    "The HyperCore transfer is not a USDC withdraw to HyperEVM, which is the only transfer this preflight covers. Nothing was sent.",
                    "sendAsset destination or token differ from the USDC system address",
                ));
            }
            Ok(Some(TransferKind::WithdrawToEvm {
                amount_8dp: amount(5)?,
            }))
        }
        _ => {
            let to_perp = word(data, 1).is_some_and(|w| w[31] == 1);
            Ok(Some(TransferKind::ClassTransfer {
                amount_6dp: amount(0)?,
                to_perp,
            }))
        }
    }
}

/// A move to the Safe that is not between the default perp dex and a dex the package declares.
pub const DEX_MOVE_UNSUPPORTED: &str = "This would move USDC to a Hyperliquid venue your installed package doesn't include, so Orbit won't send it. Nothing was sent.";

/// A declared Hyperliquid transfer whose simulation captured no HyperCore actions (it fell back
/// from the fork): nothing it would move can be checked, so it is refused, as an order is.
pub const CORE_TRANSFER_NOT_TESTED: &str = "core_transfer_not_tested";

/// The Hyperliquid package verbs that write a USDC transfer to HyperCore through CoreWriter.
/// `deposit_usdc_for_perp` is a HyperEVM transfer with its own path and is not one of them.
pub const CORE_TRANSFER_VERBS: [&str; 5] = [
    "withdraw_usdc_to_evm",
    "transfer_usdc_perp_to_spot",
    "transfer_usdc_spot_to_perp",
    crate::packages::MOVE_TO_DEX_VERB,
    crate::packages::MOVE_FROM_DEX_VERB,
];

/// Whether `call` names a rooted Hyperliquid action that writes a transfer to HyperCore.
fn declares_core_transfer(
    ctx: &super::PipelineCtx,
    machine: &str,
    call: &crate::writes::build::CallSpec,
) -> Result<bool> {
    use crate::writes::build::CallSpec;
    let name = match call {
        CallSpec::ManagePosition { mgmt_action, .. } => mgmt_action,
        CallSpec::Harvest { action, .. } => action,
        _ => return Ok(false),
    };
    let action = ctx.lib(machine)?.get(name)?;
    Ok(action.protocol == "hyperliquid" && CORE_TRANSFER_VERBS.contains(&action.action.as_str()))
}

/// A new order's refusal: the two connections give different positions.
pub(crate) const CORE_POSITION_DIFFERS: &str = "core_position_differs";
/// An order's refusal: the two connections give different market details.
pub(crate) const CORE_MARKET_DIFFERS: &str = "core_market_differs";
/// A new order's refusal: the position couldn't be read.
pub(crate) const CORE_POSITION_UNREAD: &str = "core_position_unread";

/// The agent's next step for each refusal reason, and whether the same call can pass later
/// (`retry`). Only an unreadable Core, or a simulator that could not run, can change on its own.
pub(crate) fn refusal_next(reason_code: &str) -> (&'static str, Option<bool>) {
    match reason_code {
        SPOT_BUY_USDC_SHORT => (
            "Nothing was sent; the Safe's Hyperliquid spot account holds less USDC than this purchase can cost. Move USDC to spot (transfer_usdc_perp_to_spot) or ask the owner for USDC on Hyperliquid spot, then simulate again.",
            Some(false),
        ),
        CORE_ACTIVATION_FEE_NEEDED => (
            "Nothing was sent; this is the Safe's first transfer out of Hyperliquid, which carries a one-time 1 USDC fee. Lower the amount to at most the figure in the message, then simulate again. After that first transfer goes through, the rest can follow.",
            Some(false),
        ),
        CORE_HYPE_MISSING => (
            "Nothing was sent; Hyperliquid needs a little HYPE on the Safe's Hyperliquid spot account to move funds to HyperEVM. Ask the owner to send HYPE to the Safe's address (in the message) on Hyperliquid spot, then simulate again. The same call is refused until that HYPE arrives.",
            Some(false),
        ),
        "core_balance_unverified" | "core_valuation_unverified" => (
            "Nothing was sent; HyperCore could not be read just now. Wait a moment, then simulate the same call again.",
            Some(true),
        ),
        CORE_POSITION_DIFFERS => (
            "Nothing was sent; run recheck_network_pause in a moment. Once it says the pause lifted, simulate the order again. This refusal doesn't hold back a close; the limits still apply to it.",
            Some(false),
        ),
        CORE_MARKET_DIFFERS => (
            "Nothing was sent; run recheck_network_pause in a moment. Once it says the pause lifted, simulate the order again.",
            Some(false),
        ),
        CORE_POSITION_UNREAD => (
            "Nothing was sent; wait a moment, then simulate the same order again. This refusal doesn't hold back a close; the limits still apply to it.",
            Some(true),
        ),
        "spot_balance_insufficient" => (
            "Nothing was sent; lower the amount to what the trading account holds, then simulate again.",
            Some(false),
        ),
        "perp_withdrawable_insufficient" => (
            "Nothing was sent; lower the amount to at most what the message says the perp account can release now, then simulate again.",
            Some(false),
        ),
        "core_transfer_ambiguous" => (
            "Nothing was sent; this call makes more than one HyperCore transfer. Send one transfer per call, then simulate again. The same call is refused every time.",
            Some(false),
        ),
        DEX_MOVE_OVER_LEVERAGE => (
            "Nothing was sent; moving this much would leave the venue it leaves above the leverage limit. Move less, or reduce positions or resting orders on that venue first, then simulate again.",
            Some(false),
        ),
        CORE_TRANSFER_NOT_TESTED => (
            "Nothing was sent; Orbit couldn't test-run this Hyperliquid move on its full simulator just now, so it couldn't check it. Simulate the same call again with backend \"fork\" or no backend; if it is refused again, wait a few minutes, then try again.",
            Some(true),
        ),
        "core_transfer_unverified" => (
            "Nothing was sent; Orbit can't check this HyperCore transfer (it checks a USDC withdraw to HyperEVM, or a nonzero USDC move between spot and perp, sent by this Safe). Change the call; the same call is refused every time.",
            Some(false),
        ),
        _ => (
            "Nothing was sent; adjust the amount or wait for Core to be readable, then simulate again.",
            None,
        ),
    }
}

/// The zero-HYPE refusal, naming the account when it is known.
fn no_core_hype(account: Option<Address>) -> Error {
    let to = account.map_or_else(|| "your Safe's address".to_owned(), |a| a.to_checksum(None));
    refused(
        CORE_HYPE_MISSING,
        &format!(
            "Hyperliquid needs a little HYPE on your Hyperliquid spot account to move funds to HyperEVM, and this account holds none, so Hyperliquid would drop the withdraw. Nothing was sent. Send HYPE to {to} on Hyperliquid spot, then try again."
        ),
        "spot HYPE is zero; Hyperliquid FAQ: HyperCore to EVM transfers need HYPE on HyperCore spot",
    )
}

/// The zero-HYPE refusal with the Safe's own Core account in it; every other error passes through
/// unchanged. When the Safe's library holds a composed top-up (`top_up`, the qualified name of its
/// `buy_spot` action), the refusal's `next` names it; otherwise `next` stays the static sentence
/// from [`refusal_next`].
pub fn name_account(e: Error, account: Address, top_up: Option<&str>) -> Error {
    match &e {
        Error::CoreTransferRefused { reason_code, .. } if reason_code == CORE_HYPE_MISSING => {
            match (no_core_hype(Some(account)), top_up) {
                (
                    Error::CoreTransferRefused {
                        reason_code,
                        message,
                        technical,
                        ..
                    },
                    Some(name),
                ) => Error::CoreTransferRefused {
                    reason_code,
                    message,
                    technical,
                    next: Some(top_up_next(name)),
                },
                (named, _) => named,
            }
        }
        _ => e,
    }
}

/// The `core_hype_missing` step when the Safe can buy its own Core HYPE.
fn top_up_next(name: &str) -> String {
    format!(
        "Nothing was sent; Hyperliquid needs a little HYPE on the Safe's Hyperliquid spot account to move funds to HyperEVM. {}, then simulate this withdraw again. The same call is refused until that HYPE arrives.",
        crate::perp_markets::core_hype_step(Some(name))
    )
}

fn refused(reason_code: &str, message: &str, technical: &str) -> Error {
    Error::CoreTransferRefused {
        reason_code: reason_code.into(),
        message: message.into(),
        technical: technical.into(),
        next: None,
    }
}

/// 8-decimal Core units as a decimal string.
pub fn units_8(value: u64) -> String {
    let raw = format!("{value:0>9}");
    let (whole, frac) = raw.split_at(raw.len() - 8);
    let frac = frac.trim_end_matches('0');
    if frac.is_empty() {
        whole.to_owned()
    } else {
        format!("{whole}.{frac}")
    }
}

fn units(text: &str) -> Option<U256> {
    crate::portfolio::Signed::parse_units(text, 8).ok()
}

/// More than the spot balance is refused on Hyperliquid's own figure.
fn over_balance(held: &str, requested: &str) -> Error {
    refused(
        "spot_balance_insufficient",
        &format!(
            "Your trading account holds {held} USDC on spot, less than the {requested} USDC requested. Nothing was sent."
        ),
        "requested amount exceeds spot USDC",
    )
}

/// Core→EVM gas priced in 8-decimal USDC, rounded up: 200k gas × the HyperEVM gas price (wei of
/// HYPE) × HYPE's USDC spot mark. `None` when the mark does not parse; never a default.
pub fn core_gas_usdc_8dp(gas_price_wei: u128, hype_mark_usdc: &str) -> Option<u64> {
    let mark = units(hype_mark_usdc)?;
    let scaled = U256::from(CORE_TO_EVM_GAS_UNITS)
        .checked_mul(U256::from(gas_price_wei))?
        .checked_mul(mark)?;
    let one = U256::from(10u64).pow(U256::from(18u64));
    let ceil = scaled.div_ceil(one);
    u64::try_from(ceil).ok()
}

/// On the account's first transfer out (`sent_before` not `Some(true)`; an unreadable ledger counts
/// as a first send), the amount plus the 1 USDC activation fee plus Core gas must fit in spot USDC.
/// Otherwise refused with the largest amount that fits, in whole cents.
pub fn activation_fee_check(
    amount_8dp: u64,
    spot_usdc: &str,
    sent_before: Option<bool>,
    gas_usdc_8dp: Option<u64>,
) -> Result<()> {
    if sent_before == Some(true) {
        return Ok(());
    }
    let Some(usdc) = units(spot_usdc) else {
        return Err(refused(
            "core_balance_unverified",
            "Your Safe's Hyperliquid balances could not be read just now, so Orbit cannot tell whether this withdraw will go through. Nothing was sent; try again in a minute.",
            "spot USDC unparsable at the activation check",
        ));
    };
    let Some(gas) = gas_usdc_8dp else {
        return Err(refused(
            "core_balance_unverified",
            "This is the first transfer out of your Safe's Hyperliquid account, and the current transfer cost could not be read just now, so Orbit cannot tell whether this withdraw will go through. Nothing was sent; try again in a minute.",
            "first outbound Core transfer: HyperEVM gas price or HYPE mark unavailable",
        ));
    };
    let reserve = U256::from(ACTIVATION_FEE_8DP) + U256::from(gas);
    if U256::from(amount_8dp) + reserve <= usdc {
        return Ok(());
    }
    let cent = U256::from(1_000_000u64);
    let max = (usdc.saturating_sub(reserve) / cent) * cent;
    let technical = "first outbound Core transfer: amount + 1 USDC activation fee (Hyperliquid docs) + 200k gas × HyperEVM gas price exceeds spot USDC";
    if max.is_zero() {
        return Err(refused(
            CORE_ACTIVATION_FEE_NEEDED,
            "Hyperliquid charges a one-time 1 USDC fee on this account's first transfer out, and the USDC on your Hyperliquid spot account does not cover it yet. Nothing was sent. Add USDC on Hyperliquid spot, then try again.",
            technical,
        ));
    }
    let max = units_8(u64::try_from(max).unwrap_or(0));
    Err(refused(
        CORE_ACTIVATION_FEE_NEEDED,
        &format!(
            "Hyperliquid charges a one-time 1 USDC fee on this account's first transfer out. Send up to {max} USDC now; the rest can follow."
        ),
        technical,
    ))
}

/// The live Core→EVM gas cost in USDC, through the chain's provider gas price and Hyperliquid's HYPE
/// spot mark.
async fn core_gas_now(
    ctx: &super::PipelineCtx,
    cfg: &crate::settings::MachineConfig,
) -> Option<u64> {
    use alloy::providers::Provider as _;
    let provider = ctx.providers.get(&cfg.chain).ok()?;
    let (price, mark) = tokio::join!(
        provider.get_gas_price(),
        crate::reads::hypercore::hype_mark_usdc()
    );
    core_gas_usdc_8dp(price.ok()?, &mark?)
}

/// The plan the preflight lets through: what Core will hold afterwards.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TransferPlan {
    pub kind: TransferKind,
    pub amount_usdc: String,
    pub before: CoreSpot,
    pub expected_usdc_after: String,
    /// The perp side of a class transfer, when it was read.
    pub perp_before: Option<CorePerp>,
    pub expected_perp_usdc_after: Option<String>,
    /// Plain sentences that do not block: a likely shortfall Orbit cannot price is reported here and
    /// Hyperliquid makes the final call.
    pub notes: Vec<String>,
}

/// The typed preflight. Refuses before any simulation result is trusted; never guesses when Core is
/// unreadable. Three reason families, kept distinct: unreadable (`core_balance_unverified`), over
/// Hyperliquid's own balance (`spot_balance_insufficient`, `perp_withdrawable_insufficient`) and
/// unverified valuation (`core_valuation_unverified`).
pub fn preflight(
    kind: TransferKind,
    spot: Option<&CoreSpot>,
    perp: Option<&CorePerp>,
    valuation: &Valuation,
) -> Result<TransferPlan> {
    let amount_8dp = match &kind {
        TransferKind::WithdrawToEvm { amount_8dp } => *amount_8dp,
        TransferKind::SpotBuy {
            sz_8dp,
            limit_px_8dp,
        } => return spot_buy_preflight(kind.clone(), *sz_8dp, *limit_px_8dp, spot),
        TransferKind::DexMove { amount_8dp, .. } => {
            return dex_move_preflight(kind.clone(), *amount_8dp, spot);
        }
        TransferKind::ClassTransfer {
            amount_6dp,
            to_perp,
        } => {
            return class_transfer_preflight(
                kind.clone(),
                *amount_6dp,
                *to_perp,
                spot,
                perp,
                valuation,
            );
        }
    };
    let Some(spot) = spot else {
        return Err(refused(
            "core_balance_unverified",
            "Your Safe's Hyperliquid balances could not be read just now, so Orbit cannot tell whether this withdraw will go through. Nothing was sent; try again in a minute.",
            "spotClearinghouseState unavailable",
        ));
    };
    let (Some(hype), Some(usdc)) = (units(&spot.hype), units(&spot.usdc)) else {
        return Err(refused(
            "core_balance_unverified",
            "Your Safe's Hyperliquid balances could not be read just now, so Orbit cannot tell whether this withdraw will go through. Nothing was sent; try again in a minute.",
            "spot balance strings unparsable",
        ));
    };
    let amount = U256::from(amount_8dp);
    if amount > usdc {
        return Err(over_balance(&spot.usdc, &units_8(amount_8dp)));
    }
    if hype.is_zero() {
        return Err(no_core_hype(None));
    }
    let mut notes = vec![];
    if amount == usdc {
        notes.push(WHOLE_BALANCE_NOTE.to_owned());
    }
    Ok(TransferPlan {
        amount_usdc: units_8(amount_8dp),
        expected_usdc_after: units_8(u64::try_from(usdc - amount).unwrap_or(0)),
        before: spot.clone(),
        kind,
        perp_before: None,
        expected_perp_usdc_after: None,
        notes,
    })
}

/// A spot buy spends at most size × highest price of the Safe's spot USDC and needs no HYPE. An
/// unreadable balance refuses; it is never read as enough.
fn spot_buy_preflight(
    kind: TransferKind,
    sz_8dp: u64,
    limit_px_8dp: u64,
    spot: Option<&CoreSpot>,
) -> Result<TransferPlan> {
    let unread = || {
        refused(
            "core_balance_unverified",
            "Your Safe's Hyperliquid spot balance could not be read just now, so Orbit cannot tell whether this purchase is covered. Nothing was sent; try again in a minute.",
            "spotClearinghouseState unavailable or unparsable",
        )
    };
    let spot = spot.ok_or_else(unread)?;
    let usdc = units(&spot.usdc).ok_or_else(unread)?;
    units(&spot.hype).ok_or_else(unread)?;
    // Rounded UP: the most this purchase can cost.
    let product = U256::from(sz_8dp) * U256::from(limit_px_8dp);
    let scale = U256::from(100_000_000u64);
    let cost = product / scale + U256::from(u8::from(!(product % scale).is_zero()));
    let cost_text = units_8(u64::try_from(cost).unwrap_or(u64::MAX));
    if cost > usdc {
        return Err(refused(
            SPOT_BUY_USDC_SHORT,
            &format!(
                "Your trading account holds {} USDC on spot, less than the {cost_text} USDC this HYPE purchase can cost. Nothing was sent.",
                spot.usdc
            ),
            "size x highest price exceeds spot USDC",
        ));
    }
    Ok(TransferPlan {
        amount_usdc: cost_text,
        expected_usdc_after: units_8(u64::try_from(usdc - cost).unwrap_or(0)),
        before: spot.clone(),
        kind,
        perp_before: None,
        expected_perp_usdc_after: None,
        notes: vec![],
    })
}

/// A dex move changes no spot balance: the plan carries the amount and spot as it was. The
/// leaving dex is judged by [`dex_move_check`] in `gather`, which reads it.
fn dex_move_preflight(
    kind: TransferKind,
    amount_8dp: u64,
    spot: Option<&CoreSpot>,
) -> Result<TransferPlan> {
    if amount_8dp == 0 {
        return Err(refused(
            "core_transfer_unverified",
            "The transfer amount is zero, so there is nothing to move. Nothing was sent.",
            "zero sendAsset between perp dexes",
        ));
    }
    let before = spot.cloned().unwrap_or(CoreSpot {
        usdc: "unavailable".into(),
        hype: "unavailable".into(),
        observed_at_ms: 0,
    });
    Ok(TransferPlan {
        amount_usdc: units_8(amount_8dp),
        expected_usdc_after: before.usdc.clone(),
        before,
        kind,
        perp_before: None,
        expected_perp_usdc_after: None,
        notes: vec![],
    })
}

/// A dex move only between the default dex and a HIP-3 dex the signed block declares. Pure.
pub fn dex_move_declared(
    source_dex: u32,
    destination_dex: u32,
    block: Option<&crate::packages::HyperliquidBlock>,
) -> Result<()> {
    let hip3 = source_dex.max(destination_dex);
    if source_dex.min(destination_dex) != 0
        || hip3 == 0
        || !block.is_some_and(|b| b.declares_dex(hip3))
    {
        return Err(refused(
            "core_transfer_unverified",
            DEX_MOVE_UNSUPPORTED,
            "the move's dex is not declared by the installed package",
        ));
    }
    Ok(())
}

/// The dex a margin move LEAVES, from that dex's own `clearinghouseState` and
/// `frontendOpenOrders`, all in 8-decimal USDC.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LeavingDex {
    /// What Hyperliquid says this dex can release now.
    pub withdrawable_8dp: U256,
    /// The dex's account value.
    pub equity_8dp: U256,
    /// Its gross position notional plus its resting orders that are not reduce-only.
    pub gross_8dp: U256,
    /// Any open position or any resting order on it.
    pub open: bool,
}

/// The leverage limit a dex move is held to, from the active mandate.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MoveLimit {
    /// No limit applies (no global mandate, or one without a perp leverage limit).
    NotLimited,
    /// `gross ÷ equity` at most this, 2 decimals (300 is 3.00×), and how to name it.
    Limit(U256, &'static str),
    /// The mandate allows no perps.
    Disallowed,
    /// The limit could not be read as written.
    Unreadable,
}

/// The limit the active mandate sets, as a dex move reads it.
pub fn move_limit(global: Option<&crate::policy::global::GlobalMandate>) -> MoveLimit {
    let Some((raw, named)) = global.and_then(crate::policy::global_eval::perp_leverage_source)
    else {
        return MoveLimit::NotLimited;
    };
    match crate::policy::global::perp_leverage_cap(raw) {
        Ok(Some(cap)) => MoveLimit::Limit(cap, named),
        Ok(None) => MoveLimit::Disallowed,
        Err(_) => MoveLimit::Unreadable,
    }
}

/// The dex-margin policy (HIP3-DESIGN §6), on the dex the move LEAVES: the receiving dex only gets
/// safer. Pure.
/// - unreadable: refused (never guessed);
/// - more than Hyperliquid's own withdrawable figure: refused;
/// - no open position and no resting order there: allowed;
/// - otherwise allowed only if that dex stays within the leverage limit after the move.
pub fn dex_move_check(
    amount_8dp: u64,
    leaving: Option<&LeavingDex>,
    limit: &MoveLimit,
) -> Result<()> {
    let Some(leaving) = leaving else {
        return Err(refused(
            "core_balance_unverified",
            "Your Safe's perp account balance could not be read just now, so Orbit cannot tell whether this transfer will succeed. Nothing was sent. Check again.",
            "clearinghouseState or frontendOpenOrders of the leaving dex unavailable",
        ));
    };
    let amount = U256::from(amount_8dp);
    if amount > leaving.withdrawable_8dp {
        return Err(refused(
            "perp_withdrawable_insufficient",
            &format!(
                "Your perp account can release up to {} USDC now, less than the {} USDC requested; open positions keep the rest as margin. Nothing was sent.",
                units_8(u64::try_from(leaving.withdrawable_8dp).unwrap_or(u64::MAX)),
                units_8(amount_8dp)
            ),
            "requested amount exceeds the leaving dex's withdrawable USDC",
        ));
    }
    if !leaving.open {
        return Ok(());
    }
    let after = leaving.equity_8dp.saturating_sub(amount);
    let (cap, named) = match limit {
        MoveLimit::NotLimited => return Ok(()),
        MoveLimit::Limit(cap, named) => (*cap, *named),
        MoveLimit::Disallowed | MoveLimit::Unreadable => {
            return Err(refused(
                DEX_MOVE_OVER_LEVERAGE,
                "This move would take margin from a Hyperliquid venue with open positions or orders, and your limits can't measure that venue's leverage. Nothing was sent.",
                "perp leverage limit disallows perps or is unreadable",
            ));
        }
    };
    // gross ÷ equity_after > cap  ⇔  gross × 100 > equity_after × cap(2dp)
    if after.is_zero() || leaving.gross_8dp * U256::from(100u64) > after * cap {
        let ratio = if after.is_zero() {
            None
        } else {
            Some(leaving.gross_8dp * U256::from(100u64) / after)
        };
        return Err(refused(
            DEX_MOVE_OVER_LEVERAGE,
            &match ratio {
                Some(r) => format!(
                    "Moving {} USDC would put that Hyperliquid venue's leverage at {}×; {named} is {}×. Nothing was sent.",
                    units_8(amount_8dp),
                    crate::portfolio::humanize_u256(r, 2),
                    crate::portfolio::humanize_u256(cap, 2),
                ),
                None => format!(
                    "Moving {} USDC would leave that Hyperliquid venue with open positions and no value to measure leverage against. Nothing was sent.",
                    units_8(amount_8dp)
                ),
            },
            "the leaving dex would be above the perp leverage limit after the move",
        ));
    }
    Ok(())
}

/// A class transfer moves USDC between the same account's spot and perp sides. Spot side: no more
/// than the spot balance; perp side: only the withdrawable part can leave; both sides need a
/// verified valuation. Core HYPE is not spent, so having none is a note, not a block.
fn class_transfer_preflight(
    kind: TransferKind,
    amount_6dp: u64,
    to_perp: bool,
    spot: Option<&CoreSpot>,
    perp: Option<&CorePerp>,
    valuation: &Valuation,
) -> Result<TransferPlan> {
    let amount = U256::from(amount_6dp) * U256::from(100u64);
    let amount_text = crate::reads::hypercore::units_6(amount_6dp);
    if amount.is_zero() {
        return Err(refused(
            "core_transfer_unverified",
            "The transfer amount is zero, so there is nothing to move. Nothing was sent.",
            "zero usdClassTransfer",
        ));
    }
    let spot_usdc = spot.and_then(|s| units(&s.usdc));
    let perp_withdrawable = perp.and_then(|p| units(&p.withdrawable_usdc));
    if to_perp {
        let Some(usdc) = spot_usdc else {
            return Err(refused(
                "core_balance_unverified",
                "Your Safe's Core spot balance could not be read just now, so Orbit cannot tell whether this transfer will succeed. Nothing was sent. Check again.",
                "spotClearinghouseState unavailable or unparsable",
            ));
        };
        if amount > usdc {
            return Err(over_balance(
                spot.map(|s| s.usdc.as_str()).unwrap_or("0"),
                &amount_text,
            ));
        }
    } else {
        let Some(withdrawable) = perp_withdrawable else {
            return Err(refused(
                "core_balance_unverified",
                "Your Safe's perp account balance could not be read just now, so Orbit cannot tell whether this transfer will succeed. Nothing was sent. Check again.",
                "clearinghouseState unavailable or unparsable",
            ));
        };
        if amount > withdrawable {
            return Err(refused(
                "perp_withdrawable_insufficient",
                &format!(
                    "Your perp account can release up to {} USDC now, less than the {amount_text} USDC requested; open positions keep the rest as margin. Nothing was sent.",
                    units_8(u64::try_from(withdrawable).unwrap_or(u64::MAX))
                ),
                "requested amount exceeds the perp account's withdrawable USDC",
            ));
        }
    }
    if let Valuation::Unverified(why) = valuation {
        return Err(refused(
            "core_valuation_unverified",
            "Orbit could not verify Core's valuation just now (the exchange and the chain disagree, or one of them could not be read), so it cannot classify this transfer. Nothing was sent. Check again.",
            why,
        ));
    }
    let mut notes = vec![];
    if spot
        .and_then(|s| units(&s.hype))
        .is_some_and(|h| h.is_zero())
    {
        notes.push(CLASS_NO_HYPE_NOTE.to_owned());
    }
    if to_perp && spot_usdc == Some(amount) {
        notes.push(WHOLE_BALANCE_NOTE.to_owned());
    }
    let after = |base: Option<U256>, add: bool| {
        base.map(|b| {
            let v = if add {
                b + amount
            } else {
                b.saturating_sub(amount)
            };
            units_8(u64::try_from(v).unwrap_or(u64::MAX))
        })
    };
    let before = spot.cloned().unwrap_or(CoreSpot {
        usdc: "unavailable".into(),
        hype: "unavailable".into(),
        observed_at_ms: perp.map(|p| p.observed_at_ms).unwrap_or(0),
    });
    Ok(TransferPlan {
        amount_usdc: amount_text,
        expected_usdc_after: after(spot_usdc, !to_perp).unwrap_or_else(|| "unavailable".into()),
        before,
        kind,
        perp_before: perp.cloned(),
        expected_perp_usdc_after: after(perp_withdrawable, to_perp),
        notes,
    })
}

/// The preflight for one simulated call: a typed refusal, the plan for a
/// withdraw, or `None` when the call places no Core transfer. HyperEVM only;
/// the intent comes from the captured CoreWriter evidence, so a declared
/// Hyperliquid transfer simulated without it (a fallback from the fork) is
/// refused rather than read as "no transfer".
pub async fn gather(
    ctx: &super::PipelineCtx,
    machine: &str,
    cfg: &crate::settings::MachineConfig,
    call: &crate::writes::build::CallSpec,
    sim: &crate::writes::simulate::SimulationResult,
) -> Result<Option<TransferPlan>> {
    if crate::chain::chain_id_for(&cfg.chain) != Some(999) || !sim.success {
        return Ok(None);
    }
    if (sim.backend != "fork" || sim.core_writer.is_none())
        && declares_core_transfer(ctx, machine, call)?
    {
        return Err(refused(
            CORE_TRANSFER_NOT_TESTED,
            "Orbit couldn't test-run this Hyperliquid move just now, so it couldn't check it. Nothing was sent. Try again in a few minutes.",
            "a declared HyperCore transfer was simulated without the fork's CoreWriter evidence",
        ));
    }
    // A spot buy is checked against spot USDC before, and judged by spot HYPE after, through the
    // same plan.
    let Some(kind) = transfer_intent(sim.core_writer.as_ref(), cfg.safe)?
        .or_else(|| spot_buy_intent(sim.core_writer.as_ref(), cfg.safe))
    else {
        return Ok(None);
    };
    // A move between the Safe's own perp dexes: only to and from a dex the signed block declares,
    // and checked on the dex it leaves.
    if let TransferKind::DexMove {
        amount_8dp,
        source_dex,
        destination_dex,
    } = kind
    {
        let block = crate::pipeline::core_perp::dex::declared_block(ctx, machine)
            .ok()
            .flatten();
        dex_move_declared(source_dex, destination_dex, block.as_ref())?;
        let declared = crate::pipeline::core_perp::dex::declared_dexes(block.as_ref());
        let leaving =
            crate::pipeline::core_perp::dex::leaving_dex(cfg.safe, source_dex, &declared).await;
        // The exchange's figure must agree with the chain's for the dex it leaves.
        if let Some(l) = &leaving
            && let Valuation::Unverified(why) = valuation_check_on(
                ctx,
                cfg,
                source_dex,
                &units_8(u64::try_from(l.equity_8dp).unwrap_or(u64::MAX)),
            )
            .await
        {
            return Err(refused(
                "core_valuation_unverified",
                "Orbit could not verify Core's valuation just now (the exchange and the chain disagree, or one of them could not be read), so it cannot classify this transfer. Nothing was sent. Check again.",
                why,
            ));
        }
        dex_move_check(
            amount_8dp,
            leaving.as_ref(),
            &move_limit(ctx.mandates.active_global().as_ref()),
        )?;
    }
    let spot = crate::reads::hypercore::safe_core_spot(cfg.safe).await.map(
        |(usdc, hype, observed_at_ms)| CoreSpot {
            usdc,
            hype,
            observed_at_ms,
        },
    );
    let (perp, valuation) = match &kind {
        TransferKind::WithdrawToEvm { .. }
        | TransferKind::SpotBuy { .. }
        | TransferKind::DexMove { .. } => (None, Valuation::Verified),
        TransferKind::ClassTransfer { .. } => {
            let perp = crate::reads::hypercore::safe_core_perp(cfg.safe).await.map(
                |(withdrawable_usdc, equity_usdc, observed_at_ms)| CorePerp {
                    withdrawable_usdc,
                    equity_usdc,
                    observed_at_ms,
                },
            );
            let valuation = match &perp {
                Some(p) => valuation_check(ctx, cfg, &p.equity_usdc).await,
                None => Valuation::Unverified("perp account unreadable"),
            };
            (perp, valuation)
        }
    };
    let plan = preflight(kind, spot.as_ref(), perp.as_ref(), &valuation).map_err(|e| {
        let top_up = ctx.lib(machine).ok().and_then(|lib| {
            crate::perp_markets::spot_buy_action(lib, &ctx.settings.state_dir(), machine)
        });
        name_account(e, cfg.safe, top_up.as_deref())
    })?;
    // The first transfer out also pays Hyperliquid's one-time activation fee; an unreadable ledger
    // counts as a first send.
    if let TransferKind::WithdrawToEvm { amount_8dp } = plan.kind {
        let sent_before = crate::reads::hypercore::safe_core_sent_before(cfg.safe).await;
        let gas = if sent_before == Some(true) {
            None
        } else {
            core_gas_now(ctx, cfg).await
        };
        activation_fee_check(amount_8dp, &plan.before.usdc, sent_before, gas)?;
    }
    Ok(Some(plan))
}

/// The exchange's account value against the margin precompile at the current block, within one
/// cent.
async fn valuation_check(
    ctx: &super::PipelineCtx,
    cfg: &crate::settings::MachineConfig,
    equity_usdc: &str,
) -> Valuation {
    valuation_check_on(ctx, cfg, 0, equity_usdc).await
}

/// [`valuation_check`] on one perp dex.
async fn valuation_check_on(
    ctx: &super::PipelineCtx,
    cfg: &crate::settings::MachineConfig,
    dex: u32,
    equity_usdc: &str,
) -> Valuation {
    use alloy::providers::Provider as _;
    let Ok(provider) = ctx.providers.get(&cfg.chain) else {
        return Valuation::Unverified("HyperEVM RPC unavailable");
    };
    let Ok(block) = provider.get_block_number().await else {
        return Valuation::Unverified("current block unavailable");
    };
    let state_dir = ctx.settings.state_dir();
    let pinned = crate::reads::pinned_call::PinnedEndpoints {
        primary: provider,
        urls: ctx.providers.endpoints(&cfg.chain).unwrap_or(&[]),
        cooldown_dir: Some(&state_dir),
    };
    let Ok(margin) = crate::reads::hypercore_margin::read_at(&pinned, cfg.safe, dex, block).await
    else {
        return Valuation::Unverified("margin precompile unavailable");
    };
    let Some(info) = units(equity_usdc) else {
        return Valuation::Unverified("exchange equity unparsable");
    };
    let precompile = margin.amounts.account_value;
    if precompile < 0 {
        return Valuation::Unverified("negative precompile equity");
    }
    // Precompile equity is 6-decimal USDC; the Info figure parses to 8 dp.
    let precompile = U256::from(precompile.unsigned_abs()) * U256::from(100u64);
    let diff = if info > precompile {
        info - precompile
    } else {
        precompile - info
    };
    if diff <= U256::from(1_000_000u64) {
        Valuation::Verified
    } else {
        Valuation::Unverified("exchange equity and precompile equity disagree")
    }
}

/// Whether the call is the package's USDC deposit for perps (an EVM-side transfer, no CoreWriter
/// intent).
pub fn is_perp_deposit(
    ctx: &super::PipelineCtx,
    machine: &str,
    call: &crate::writes::build::CallSpec,
) -> bool {
    use crate::writes::build::CallSpec;
    let name = match call {
        CallSpec::ManagePosition { mgmt_action, .. } => mgmt_action,
        CallSpec::Harvest { action, .. } => action,
        _ => return false,
    };
    ctx.lib(machine)
        .ok()
        .and_then(|lib| lib.get(name).ok())
        .is_some_and(|a| a.protocol == "hyperliquid" && a.action == "deposit_usdc_for_perp")
}

pub const WITHDRAW_SENT_LINE: &str = "Your withdraw transaction is confirmed on HyperEVM. HyperCore has not reported the result yet; this updates automatically.";

/// How long HyperCore gets before absence becomes an answer. Orders use their own venue lifecycle: a
/// resting order can stay open indefinitely.
pub const CORE_SETTLE_WINDOW_S: i64 = 600;

fn window_over(sent_unix: i64, now_unix: i64) -> bool {
    now_unix.saturating_sub(sent_unix) > CORE_SETTLE_WINDOW_S
}

/// Nothing proves the move either way: said so, and not to be sent again yet.
fn not_confirmed() -> Value {
    json!({
        "execution": "evm_confirmed_core_pending",
        "status_line": NOT_CONFIRMED_YET_LINE,
        "activity_detail": "HyperEVM confirmed · Hyperliquid not confirmed yet",
    })
}

/// The answer for a transfer HyperEVM accepted and HyperCore never made, once the window has
/// passed. It tells the person to send again, so only Hyperliquid's own ledger, read in full, leads
/// here: never a balance.
fn core_never_reflected(sent_unix: i64, now_unix: i64) -> Option<Value> {
    window_over(sent_unix, now_unix).then(|| {
        json!({
            "execution": "core_not_reflected",
            "status_line": "HyperEVM accepted the transaction, but Hyperliquid's own record shows no such move more than ten minutes later; Hyperliquid may have refused it. Your funds did not move. Check Hyperliquid, fix the cause, then send again.",
            "activity_detail": "HyperEVM confirmed · HyperCore not reflected",
        })
    })
}

/// The sent line for a class transfer, naming the amount and the direction.
pub fn class_sent_line(amount_usdc: Option<&str>, to_perp: bool) -> String {
    let direction = if to_perp {
        "from spot to perps"
    } else {
        "from perps to spot"
    };
    let what = match amount_usdc.map(str::trim).filter(|a| !a.is_empty()) {
        Some(amount) => format!("Your transfer of {amount} USDC {direction}"),
        // A transfer whose amount is not to hand still states its direction.
        None => format!("Your transfer {direction}"),
    };
    format!(
        "{what} is confirmed on HyperEVM. HyperCore has not reported the result yet; this updates automatically."
    )
}

/// The amount a withdraw moves, read back in plain USDC beside what spot holds, so a unit slip
/// shows before anything is sent.
pub fn amount_line(plan: &TransferPlan) -> Option<String> {
    match plan.kind {
        TransferKind::WithdrawToEvm { .. } => Some(format!(
            "This withdraw sends {} USDC from Hyperliquid spot to HyperEVM; spot holds {} USDC, {} USDC stays. {WITHDRAW_AMOUNT_UNIT}",
            plan.amount_usdc, plan.before.usdc, plan.expected_usdc_after
        )),
        _ => None,
    }
}

/// Whether a sent Core transfer's reply keeps the order block (`core_order`). Only the spot buy is
/// an order; a withdraw or class transfer speaks through its own `core_transfer` block alone.
pub fn keeps_order_block(kind: &TransferKind) -> bool {
    matches!(kind, TransferKind::SpotBuy { .. })
}

pub fn sent_block(plan: &TransferPlan) -> Value {
    if let TransferKind::DexMove {
        source_dex,
        destination_dex,
        ..
    } = plan.kind
    {
        // Spot does not move, so it is judged on Hyperliquid's own ledger ([`dex_move_outcome`]).
        return json!({
            "kind": "dex_move",
            "source_dex": source_dex,
            "destination_dex": destination_dex,
            "execution": "evm_confirmed_core_pending",
            "status_line": NOT_CONFIRMED_YET_LINE,
            "activity_detail": "HyperEVM confirmed · HyperCore pending",
            "amount_usdc": plan.amount_usdc,
            "notes": plan.notes,
        });
    }
    if let TransferKind::SpotBuy { sz_8dp, .. } = plan.kind {
        return json!({
            "kind": "spot_buy",
            "execution": "evm_confirmed_core_pending",
            "status_line": SPOT_BUY_SENT_LINE,
            "activity_detail": "HyperEVM confirmed · HyperCore pending",
            "size_hype": units_8(sz_8dp),
            "max_cost_usdc": plan.amount_usdc,
            "before": {"usdc": plan.before.usdc, "hype": plan.before.hype, "observed_at_ms": plan.before.observed_at_ms},
        });
    }
    if let TransferKind::ClassTransfer { to_perp, .. } = plan.kind {
        return json!({
            "kind": "class_transfer",
            "direction": if to_perp { "to_perp" } else { "to_spot" },
            "execution": "evm_confirmed_core_pending",
            "status_line": class_sent_line(Some(&plan.amount_usdc), to_perp),
            "activity_detail": "HyperEVM confirmed · HyperCore pending",
            "amount_usdc": plan.amount_usdc,
            "before": {"usdc": plan.before.usdc, "hype": plan.before.hype, "observed_at_ms": plan.before.observed_at_ms, "perp_withdrawable_usdc": plan.perp_before.as_ref().map(|p| p.withdrawable_usdc.clone())},
            "expected_usdc_after": plan.expected_usdc_after,
            "expected_perp_usdc_after": plan.expected_perp_usdc_after,
            "notes": plan.notes,
        });
    }
    json!({
        "kind": "withdraw_to_evm",
        "execution": "evm_confirmed_core_pending",
        "status_line": WITHDRAW_SENT_LINE,
        "activity_detail": "HyperEVM confirmed · HyperCore pending",
        "amount_usdc": plan.amount_usdc,
        "amount_line": amount_line(plan),
        "before": {"usdc": plan.before.usdc, "hype": plan.before.hype, "observed_at_ms": plan.before.observed_at_ms},
        "expected_usdc_after": plan.expected_usdc_after,
        "notes": plan.notes,
    })
}

/// Said before money goes to Hyperliquid, when the Safe has no HYPE there: getting it back needs
/// some, and how to get it. Words only; no rule reads them.
pub async fn way_back_note(
    ctx: &super::PipelineCtx,
    machine: &str,
    safe: Address,
) -> Option<String> {
    let hype = crate::reads::hypercore::safe_core_spot(safe)
        .await
        .map(|(_, hype, _)| hype);
    let top_up = ctx.lib(machine).ok().and_then(|lib| {
        crate::perp_markets::spot_buy_action(lib, &ctx.settings.state_dir(), machine)
    });
    way_back_words(hype.as_deref(), top_up.as_deref())
}

/// [`way_back_note`]'s words. `hype` is the Safe's spot HYPE on Hyperliquid, `None` when it couldn't
/// be read.
fn way_back_words(hype: Option<&str>, top_up: Option<&str>) -> Option<String> {
    const NEED: &str = "Getting money back out of Hyperliquid needs a little HYPE in the Safe's \
                        Hyperliquid spot account";
    match hype.and_then(crate::perp_markets::decimal_8) {
        Some(0) => Some(format!(
            "{NEED}, and it holds none. After this deposit: {}.",
            crate::perp_markets::core_hype_step(top_up)
        )),
        Some(_) => None,
        None => Some(format!(
            "{NEED}. Orbit couldn't read just now whether it holds any."
        )),
    }
}

/// The line a deposit's success carries: the next withdraw's need.
pub fn deposit_line(hype_now: Option<&str>) -> String {
    match hype_now {
        Some(hype) => format!(
            "Deposited to perp. Withdrawing later needs Core HYPE on your Safe; you hold {hype} HYPE."
        ),
        None => "Deposited to perp. Withdrawing later needs Core HYPE on your Safe; its Core HYPE could not be read just now.".into(),
    }
}

/// Execute's own Core confirmation. Reads Core up to `attempts` times, `delay` apart, and judges
/// each read with [`core_outcome`]. Returns the sent block updated with the verdict:
/// `core_executed` when Core moved the balance, otherwise still `evm_confirmed_core_pending` with
/// the not-confirmed-yet line. An unreadable Core is never a pass.
pub async fn confirm_after_send<F, Fut>(
    sent: &Value,
    sent_unix: i64,
    attempts: u32,
    delay: std::time::Duration,
    read: F,
) -> Value
where
    F: FnMut() -> Fut,
    Fut: std::future::Future<Output = Option<CoreSpot>>,
{
    confirm_after_send_with(sent, sent_unix, attempts, delay, read, core_outcome).await
}

/// [`confirm_after_send`] for a dex move: the same loop, judging the Safe's ledger with
/// [`dex_move_outcome`].
pub async fn confirm_dex_move_after_send<F, Fut>(
    sent: &Value,
    sent_unix: i64,
    attempts: u32,
    delay: std::time::Duration,
    read: F,
) -> Value
where
    F: FnMut() -> Fut,
    Fut: std::future::Future<Output = Option<DexMoveLedger>>,
{
    confirm_after_send_with(sent, sent_unix, attempts, delay, read, dex_move_outcome).await
}

async fn confirm_after_send_with<T, F, Fut>(
    sent: &Value,
    sent_unix: i64,
    attempts: u32,
    delay: std::time::Duration,
    mut read: F,
    judge: fn(&Value, Option<&T>, i64, i64) -> Value,
) -> Value
where
    F: FnMut() -> Fut,
    Fut: std::future::Future<Output = Option<T>>,
{
    let mut block = sent.clone();
    for attempt in 0..attempts.max(1) {
        if attempt > 0 && !delay.is_zero() {
            tokio::time::sleep(delay).await;
        }
        let now = read().await;
        let verdict = judge(
            sent,
            now.as_ref(),
            sent_unix,
            chrono::Utc::now().timestamp(),
        );
        if verdict["execution"] == "core_executed" {
            if let (Some(b), Some(v)) = (block.as_object_mut(), verdict.as_object()) {
                for (k, val) in v {
                    b.insert(k.clone(), val.clone());
                }
            }
            return block;
        }
    }
    block["execution"] = json!("evm_confirmed_core_pending");
    block["status_line"] = json!(NOT_CONFIRMED_YET_LINE);
    block["activity_detail"] = json!("HyperEVM confirmed · Hyperliquid not confirmed yet");
    block
}

/// The top-level execute status a Core transfer block allows: "success" only
/// when HyperCore confirmed the move.
pub fn headline_status(block: &Value) -> &'static str {
    if block["execution"] == "core_executed" {
        crate::broadcast_outcome::exec_status::SUCCESS
    } else {
        SENT_WAITING_FOR_HYPERLIQUID
    }
}

/// What a later Core read says about a sent withdraw. Three states, never
/// collapsed; "withdrawn" only when Core's spot USDC moved by the amount.
pub fn core_outcome(
    sent: &Value,
    now_spot: Option<&CoreSpot>,
    sent_unix: i64,
    now_unix: i64,
) -> Value {
    let amount = sent["amount_usdc"].as_str().and_then(units);
    let before_usdc = sent["before"]["usdc"].as_str().and_then(units);
    let before_hype = sent["before"]["hype"].as_str().and_then(units);
    let class = sent["kind"] == "class_transfer";
    let to_perp = sent["direction"] == "to_perp";
    if sent["kind"] == "spot_buy" {
        return spot_buy_outcome(before_hype, now_spot, sent_unix, now_unix);
    }
    // Spot never shows a move between perp dexes: never judged from it, never called failed. The
    // ledger is read and judged by [`dex_move_outcome`].
    if sent["kind"] == "dex_move" {
        return json!({"execution": "evm_confirmed_core_pending", "status_line": NOT_CONFIRMED_YET_LINE, "activity_detail": "HyperEVM confirmed · HyperCore pending"});
    }
    let pending_line = if class {
        class_sent_line(sent["amount_usdc"].as_str(), to_perp)
    } else {
        WITHDRAW_SENT_LINE.to_owned()
    };
    let Some(spot) = now_spot else {
        return json!({"execution": "evm_confirmed_core_pending", "status_line": pending_line, "activity_detail": "HyperEVM confirmed · HyperCore pending (Core unreadable just now)"});
    };
    let now_usdc = units(&spot.usdc);
    let now_hype = units(&spot.hype);
    if class {
        // The spot side moves in both directions: down when USDC goes to
        // perp, up when it comes back. Judged on Core's own numbers only.
        let moved = match (amount, before_usdc, now_usdc) {
            (Some(amount), Some(before), Some(now)) if to_perp => {
                before.saturating_sub(now) >= amount
            }
            (Some(amount), Some(before), Some(now)) => now.saturating_sub(before) >= amount,
            _ => false,
        };
        if moved {
            let line = format!(
                "Moved {} USDC {}. Spot USDC now: {}.",
                sent["amount_usdc"].as_str().unwrap_or("?"),
                if to_perp {
                    "from spot to perp"
                } else {
                    "from perp to spot"
                },
                spot.usdc
            );
            return json!({"execution": "core_executed", "status_line": line, "activity_detail": "HyperEVM confirmed · HyperCore executed"});
        }
        if window_over(sent_unix, now_unix) {
            return not_confirmed();
        }
        return json!({"execution": "evm_confirmed_core_pending", "status_line": class_sent_line(sent["amount_usdc"].as_str(), to_perp), "activity_detail": "HyperEVM confirmed · HyperCore pending"});
    }
    if let (Some(amount), Some(before), Some(now)) = (amount, before_usdc, now_usdc)
        && before.saturating_sub(now) >= amount
    {
        let gas = match (before_hype, now_hype) {
            (Some(b), Some(n)) => units_8(u64::try_from(b.saturating_sub(n)).unwrap_or(0)),
            _ => "unknown".into(),
        };
        let mut line = format!(
            "Withdrawn: {} USDC is on HyperEVM. Core gas used: {gas} HYPE. Core HYPE remaining: {}.",
            sent["amount_usdc"].as_str().unwrap_or("?"),
            spot.hype
        );
        if now_hype.is_some_and(|n| n.is_zero()) {
            line.push_str(" Your trading account has no HYPE left for the next withdraw's gas.");
        }
        return json!({"execution": "core_executed", "status_line": line, "activity_detail": "HyperEVM confirmed · HyperCore executed", "core_hype_remaining": spot.hype, "core_gas_used_hype": gas});
    }
    if window_over(sent_unix, now_unix) {
        return not_confirmed();
    }
    json!({"execution": "evm_confirmed_core_pending", "status_line": WITHDRAW_SENT_LINE, "activity_detail": "HyperEVM confirmed · HyperCore pending"})
}

/// What the Safe's Hyperliquid ledger says about a sent dex move. Balances are never the judge:
/// a venue's value moves with its positions.
/// - moved only when the ledger shows this move after the send: a `send` from the Safe to itself
///   of exactly the amount in USDC, from the source dex to the destination dex by the names
///   `perpDexs` gives (`""` is the default dex);
/// - the ledger or the names unreadable: pending, said so (never a pass);
/// - no such entry: pending, and after [`CORE_SETTLE_WINDOW_S`] the same not-reflected answer as
///   the other transfers, but only when the read covered the whole window (it started by the send
///   time and was not cut at the row limit). Never "failed".
pub fn dex_move_outcome(
    sent: &Value,
    now: Option<&DexMoveLedger>,
    sent_unix: i64,
    now_unix: i64,
) -> Value {
    let unreadable = || json!({"execution": "evm_confirmed_core_pending", "status_line": NOT_CONFIRMED_YET_LINE, "activity_detail": "HyperEVM confirmed · HyperCore pending (Core unreadable just now)"});
    let dex = |k: &str| sent[k].as_u64().and_then(|d| u32::try_from(d).ok());
    let amount = sent["amount_usdc"].as_str().and_then(units);
    let (Some(now), Some(source), Some(destination), Some(amount)) =
        (now, dex("source_dex"), dex("destination_dex"), amount)
    else {
        return unreadable();
    };
    let name = |d: u32| {
        now.names
            .iter()
            .find(|(n, _)| *n == d)
            .map(|(_, v)| v.as_str())
    };
    let (Some(source_name), Some(destination_name), Some(rows)) =
        (name(source), name(destination), now.rows.as_array())
    else {
        return unreadable();
    };
    let same_move = |row: &Value| {
        let delta = &row["delta"];
        let same_account = matches!(
            (
                delta["user"].as_str().and_then(|a| a.parse::<Address>().ok()),
                delta["destination"].as_str().and_then(|a| a.parse::<Address>().ok()),
            ),
            (Some(from), Some(to)) if from == to && !from.is_zero()
        );
        delta["type"] == "send"
            && same_account
            && delta["sourceDex"].as_str() == Some(source_name)
            && delta["destinationDex"].as_str() == Some(destination_name)
            && delta["token"] == "USDC"
            && delta["amount"].as_str().and_then(units) == Some(amount)
    };
    let verdict = proof(now, rows, same_move, sent_unix, now_unix);
    if matches!(verdict, Proof::Done) {
        let hip3 = source.max(destination);
        let venue = name(hip3)
            .filter(|_| hip3 != 0)
            .and_then(crate::writes::in_words::safe_venue);
        let amount_text = sent["amount_usdc"].as_str().unwrap_or("?");
        let line = match (venue, destination != 0) {
            (Some(v), true) => {
                format!("Moved {amount_text} USDC in your Hyperliquid account to the {v} markets.")
            }
            (Some(v), false) => format!(
                "Moved {amount_text} USDC in your Hyperliquid account back from the {v} markets."
            ),
            (None, _) => format!("Moved {amount_text} USDC between your Hyperliquid venues."),
        };
        return json!({"execution": "core_executed", "status_line": line, "activity_detail": "HyperEVM confirmed · HyperCore executed"});
    }
    if let Proof::NotMade(answer) = verdict {
        return answer;
    }
    json!({"execution": "evm_confirmed_core_pending", "status_line": NOT_CONFIRMED_YET_LINE, "activity_detail": "HyperEVM confirmed · HyperCore pending"})
}

/// Two sends further apart than this never share a ledger row ([`row_is_near`]) (s).
pub const EQUAL_SEND_REACH_S: i64 = DEX_MOVE_LEDGER_MARGIN_S + CORE_SETTLE_WINDOW_S;

/// How far around a send Orbit's records are read for its group (s), and at most how many.
const GROUP_READ_S: i64 = 6 * 60 * 60;
const GROUP_READ_ROWS: u32 = 5_000;

/// A send and every equal send its ledger rows could be mixed up with: those within
/// [`EQUAL_SEND_REACH_S`] of it, those within that of them, and so on. The rows are counted for the
/// whole group, so each send of it gets the same answer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SendGroup {
    /// When each was recorded; this send's own time included.
    pub times: Vec<i64>,
    /// The records were read, and far enough to know the whole group.
    pub complete: bool,
}

impl SendGroup {
    /// A send with no other near it.
    pub fn alone(sent_unix: i64) -> Self {
        Self {
            times: vec![sent_unix],
            complete: true,
        }
    }

    fn unknown(sent_unix: i64) -> Self {
        Self {
            complete: false,
            ..Self::alone(sent_unix)
        }
    }

    fn earliest(&self) -> i64 {
        self.times.iter().copied().min().unwrap_or(0)
    }
}

/// Could this record be a send equal to `sent`: the same kind, direction, dexes and amount? One that
/// can't be read, or whose outcome or content isn't known, could be.
fn could_be_equal(row: &crate::indexer::store::ExecutionRow, sent: &Value) -> bool {
    let amount = |v: &Value| v["amount_usdc"].as_str().and_then(units);
    let Ok(v) = serde_json::from_str::<Value>(&row.result_json) else {
        return true;
    };
    let other = &v["core_transfer"];
    if other.is_object() {
        return ["kind", "direction", "source_dex", "destination_dex"]
            .iter()
            .all(|k| other[*k] == sent[*k])
            && (amount(other).is_none() || amount(other) == amount(sent));
    }
    if row.status == crate::broadcast_outcome::exec_status::REVERTED {
        return false;
    }
    let orders = [&v["core_order"], &v["core_order_sent"]];
    if orders.iter().any(|o| o["order"].is_object()) {
        return false;
    }
    // An open outcome, or a HyperCore send that isn't an order and has no block of its own.
    crate::broadcast_outcome::is_unresolved_exec_status(&row.status)
        || orders.iter().any(|o| o.is_object())
}

/// The group of the send `key`. `rows`: every record of the Safe from `from_unix` on.
pub fn send_group(
    rows: &[crate::indexer::store::ExecutionRow],
    key: &str,
    sent: &Value,
    sent_unix: i64,
    from_unix: i64,
    to_unix: i64,
) -> SendGroup {
    let mut others: Vec<i64> = rows
        .iter()
        .filter(|r| r.idempotency_key != key && could_be_equal(r, sent))
        .map(|r| r.ts_unix)
        .collect();
    let reach = EQUAL_SEND_REACH_S;
    let mut times = vec![sent_unix];
    let mut next = 0;
    while let Some(member) = times.get(next).copied() {
        next += 1;
        let (joins, rest) = others
            .into_iter()
            .partition(|t| t.abs_diff(member) <= reach.unsigned_abs());
        others = rest;
        times.extend::<Vec<i64>>(joins);
    }
    // A member this near the edge of what was read could have another beyond it.
    let complete = times
        .iter()
        .all(|t| t.saturating_sub(reach) >= from_unix && t.saturating_add(reach) <= to_unix);
    SendGroup { times, complete }
}

/// [`send_group`] from the store.
pub fn send_group_in(
    store: &crate::indexer::store::IndexerStore,
    machine: &str,
    key: &str,
    sent: &Value,
    sent_unix: i64,
) -> SendGroup {
    let from = sent_unix.saturating_sub(GROUP_READ_S);
    let to = sent_unix.saturating_add(GROUP_READ_S);
    match store.executions_page(
        Some(machine),
        from,
        Some((to.saturating_add(1), "")),
        GROUP_READ_ROWS,
    ) {
        Ok(rows) if rows.len() < GROUP_READ_ROWS as usize => {
            send_group(&rows, key, sent, sent_unix, from, to)
        }
        // Not read, or cut off.
        _ => SendGroup::unknown(sent_unix),
    }
}

/// What the ledger proves about one send, the same for every kind of move. `same_move`: is a row
/// this move, whatever its time?
enum Proof {
    /// This send has such a row, and its group has at least as many of them as sends.
    Done,
    /// The whole ledger was read, the window is over, and nothing in it could be this move.
    NotMade(Value),
    Open,
}

fn proof(
    now: &DexMoveLedger,
    rows: &[Value],
    same_move: impl Fn(&Value) -> bool,
    sent_unix: i64,
    now_unix: i64,
) -> Proof {
    let group = &now.group;
    if !group.complete {
        return Proof::Open;
    }
    let near = |row: &Value| row_is_near(row, sent_unix);
    let own = rows.iter().any(|r| same_move(r) && near(r));
    let found = rows
        .iter()
        .filter(|r| same_move(r) && group.times.iter().any(|t| row_is_near(r, *t)))
        .count();
    if own && found >= group.times.len() {
        return Proof::Done;
    }
    // A row near the send that Orbit doesn't recognise, one without a time, or the same move at
    // another time could be this one; a second equal send leaves it open too.
    let could_be_it = |r: &Value| near(r) || same_move(r) || r["time"].as_u64().is_none();
    let covered = rows.len() < crate::reads::hypercore_transfers::MAX_ROWS
        && now.start_ms <= dex_move_ledger_start_ms(group.earliest());
    if covered
        && group.times.len() == 1
        && !rows.iter().any(could_be_it)
        && let Some(answer) = core_never_reflected(sent_unix, now_unix)
    {
        return Proof::NotMade(answer);
    }
    Proof::Open
}

/// Was this ledger row written for a send made at `sent_unix`? From the margin before it to the end
/// of the settle window: a later move of the same amount is another send's.
fn row_is_near(row: &Value, sent_unix: i64) -> bool {
    let start_ms = dex_move_ledger_start_ms(sent_unix);
    let end_ms = u64::try_from(sent_unix.saturating_add(CORE_SETTLE_WINDOW_S))
        .unwrap_or(0)
        .saturating_mul(1000);
    row["time"]
        .as_u64()
        .is_some_and(|t| t >= start_ms && t <= end_ms)
}

/// What a later read says about a withdraw or a move between spot and perps, from the Safe's own
/// Hyperliquid ledger. Today's balance is never the judge: a deposit since then can hide a
/// withdraw that worked, and a payment can look like one.
/// - done only when the ledger shows it: this Safe, exactly the amount, near the send;
/// - not reflected only when the settle window is over and the ledger, read in full from the send
///   on, holds no row at all near the send and no such move later: a row Orbit doesn't recognise
///   could be this one;
/// - anything else: not confirmed, and not to be sent again yet.
pub fn ledger_outcome(
    sent: &Value,
    now: Option<&DexMoveLedger>,
    safe: Address,
    sent_unix: i64,
    now_unix: i64,
) -> Value {
    let pending = not_confirmed;
    let class = sent["kind"] == "class_transfer";
    let to_perp = sent["direction"] == "to_perp";
    let amount = sent["amount_usdc"].as_str().and_then(units);
    let (Some(now), Some(amount)) = (now, amount) else {
        return pending();
    };
    let Some(rows) = now.rows.as_array() else {
        return pending();
    };
    if !class && sent["kind"] != "withdraw_to_evm" {
        return pending();
    }
    let address = |v: &Value| v.as_str().and_then(|a| a.parse::<Address>().ok());
    let same_move = |row: &Value| {
        let delta = &row["delta"];
        let moved = |key: &str| delta[key].as_str().and_then(units) == Some(amount);
        if class {
            delta["type"] == "accountClassTransfer"
                && delta["toPerp"].as_bool() == Some(to_perp)
                && moved("usdc")
        } else {
            (delta["type"] == "send" || delta["type"] == "spotTransfer")
                && address(&delta["user"]) == Some(safe)
                && address(&delta["destination"]) == Some(USDC_SYSTEM)
                && delta["token"] == "USDC"
                && moved("amount")
        }
    };
    let verdict = proof(now, rows, same_move, sent_unix, now_unix);
    if matches!(verdict, Proof::Done) {
        let amount = sent["amount_usdc"].as_str().unwrap_or("?");
        let line = match (class, to_perp) {
            (true, true) => format!("Moved {amount} USDC from spot to perp."),
            (true, false) => format!("Moved {amount} USDC from perp to spot."),
            _ => format!("Withdrawn: {amount} USDC left Hyperliquid for HyperEVM."),
        };
        return json!({"execution": "core_executed", "status_line": line, "activity_detail": "HyperEVM confirmed · HyperCore executed"});
    }
    if let Proof::NotMade(answer) = verdict {
        return answer;
    }
    pending()
}

/// The ledger for a withdraw or a move between spot and perps; `None` when it could not be read.
pub async fn read_ledger(safe: Address, group: SendGroup) -> Option<DexMoveLedger> {
    let start_ms = dex_move_ledger_start_ms(group.earliest());
    let (names, rows) = crate::pipeline::core_perp::dex::ledger_since(safe, &[], start_ms).await?;
    Some(DexMoveLedger {
        names,
        rows,
        start_ms,
        group,
    })
}

/// A HYPE purchase nothing is known about: its record holds no order Hyperliquid can be asked for.
pub const SPOT_BUY_UNKNOWN_LINE: &str = "Orbit can't tell whether this HYPE purchase went through. Check the order history on Hyperliquid before you buy again.";

/// What a HYPE purchase came to, from its own order's result
/// ([`order_outcome`](crate::pipeline::core_perp::order_outcome)), never from today's balance.
pub fn spot_buy_result(order: &Value) -> Value {
    let size = order["sz"].as_str().unwrap_or("?");
    let (execution, line) = match order["state"].as_str() {
        Some("filled") => (
            "core_executed",
            format!("Bought {size} HYPE on Hyperliquid spot."),
        ),
        // An immediate-or-cancel order never rests: what didn't fill at once was cancelled.
        Some("partially_filled") => (
            "core_executed",
            format!(
                "Bought {size} HYPE on Hyperliquid spot, less than you asked for. The rest was cancelled."
            ),
        ),
        Some("no_fill") => (
            "core_not_filled",
            "Not bought: Hyperliquid didn't fill this HYPE purchase. Nothing was spent.".into(),
        ),
        Some("pending" | "unreadable") => ("evm_confirmed_core_pending", SPOT_BUY_SENT_LINE.into()),
        _ => ("evm_confirmed_core_pending", SPOT_BUY_UNKNOWN_LINE.into()),
    };
    json!({"execution": execution, "status_line": line, "activity_detail": line})
}

/// A sent spot buy is done only when Core spot HYPE rose above the balance read before it was sent.
fn spot_buy_outcome(
    before_hype: Option<U256>,
    now_spot: Option<&CoreSpot>,
    sent_unix: i64,
    now_unix: i64,
) -> Value {
    let Some(spot) = now_spot else {
        return json!({"execution": "evm_confirmed_core_pending", "status_line": SPOT_BUY_SENT_LINE, "activity_detail": "HyperEVM confirmed · HyperCore pending (Core unreadable just now)"});
    };
    if let (Some(before), Some(now)) = (before_hype, units(&spot.hype))
        && now > before
    {
        let bought = units_8(u64::try_from(now - before).unwrap_or(u64::MAX));
        return json!({
            "execution": "core_executed",
            "status_line": format!("Bought {bought} HYPE on Hyperliquid spot. Spot HYPE now: {}.", spot.hype),
            "activity_detail": "HyperEVM confirmed · HyperCore executed",
            "core_hype_now": spot.hype,
            "core_hype_bought": bought,
        });
    }
    if window_over(sent_unix, now_unix) {
        return not_confirmed();
    }
    json!({"execution": "evm_confirmed_core_pending", "status_line": SPOT_BUY_SENT_LINE, "activity_detail": "HyperEVM confirmed · HyperCore pending"})
}

#[cfg(test)]
#[path = "core_transfer_dex_tests.rs"]
mod dex_tests;

#[cfg(test)]
mod tests {
    use super::*;
    use alloy::primitives::Bytes;
    use alloy::sol_types::SolCall;

    /// Real encoder output for 1.0 USDC (action 13, 8 dp).
    const ACTION13_1_USDC: &str = "0x0100000d0000000000000000000000002000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000ffffffff00000000000000000000000000000000000000000000000000000000ffffffff00000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000005f5e100";

    fn evidence(actions: Vec<Bytes>, safe: Address, complete: bool) -> CoreWriterEvidence {
        CoreWriterEvidence {
            dropped_ours: false,
            account: safe,
            actions,
            complete,
        }
    }
    fn spot(usdc: &str, hype: &str) -> CoreSpot {
        CoreSpot {
            usdc: usdc.into(),
            hype: hype.into(),
            observed_at_ms: 1,
        }
    }
    fn code(e: Error) -> String {
        match e {
            Error::CoreTransferRefused { reason_code, .. } => reason_code,
            other => panic!("{other}"),
        }
    }

    /// Action 7 for 1.000000 USDC in both directions: ntl = 1000000 = 0x0f4240, raw 6-decimal,
    /// nothing rescaled; a 68-byte payload; the full sendRawAction calldata is selector 0x17938e13 +
    /// offset 0x20 + length 0x44 + payload + 28 zero bytes. Then the three refusal families kept
    /// distinct: unreadable, unsafe, unverified valuation.
    #[test]
    fn action7_payload_pins_one_usdc_in_six_decimals_and_the_preflight_names_each_refusal() {
        const TO_PERP: &str = "0100000700000000000000000000000000000000000000000000000000000000000f42400000000000000000000000000000000000000000000000000000000000000001";
        const TO_SPOT: &str = "0100000700000000000000000000000000000000000000000000000000000000000f42400000000000000000000000000000000000000000000000000000000000000000";
        let safe = Address::repeat_byte(0x11);
        let payload = |to_perp: bool| {
            let mut data = vec![1u8, 0, 0, 7];
            data.extend(U256::from(1_000_000u64).to_be_bytes::<32>());
            let mut flag = [0u8; 32];
            flag[31] = u8::from(to_perp);
            data.extend(flag);
            let bytes = Bytes::from(data);
            assert_eq!(bytes.len(), 68);
            assert_eq!(
                alloy::hex::encode(&bytes),
                if to_perp { TO_PERP } else { TO_SPOT }
            );
            let calldata = crate::owner::hyperliquid_signer::sendRawActionCall {
                data: bytes.clone(),
            }
            .abi_encode();
            let expected = format!(
                "17938e13{:0>64x}{:0>64x}{}{}",
                0x20u64,
                0x44u64,
                if to_perp { TO_PERP } else { TO_SPOT },
                "00".repeat(28)
            );
            assert_eq!(
                alloy::hex::encode(&calldata),
                expected,
                "sendRawAction calldata, toPerp={to_perp}"
            );
            bytes
        };
        for to_perp in [true, false] {
            let kind = transfer_intent(Some(&evidence(vec![payload(to_perp)], safe, true)), safe)
                .unwrap()
                .expect("a class transfer");
            assert_eq!(
                kind,
                TransferKind::ClassTransfer {
                    amount_6dp: 1_000_000,
                    to_perp
                }
            );
        }
        assert_eq!(crate::reads::hypercore::units_6(1_000_000), "1");
        assert_ne!(
            units_8(1_000_000),
            "1",
            "the 6-decimal slot is not the 8-decimal spot scale"
        );
        let to_perp = TransferKind::ClassTransfer {
            amount_6dp: 1_000_000,
            to_perp: true,
        };
        let to_spot = TransferKind::ClassTransfer {
            amount_6dp: 1_000_000,
            to_perp: false,
        };
        let perp = CorePerp {
            withdrawable_usdc: "3.0".into(),
            equity_usdc: "4.5".into(),
            observed_at_ms: 1,
        };
        let ok = Valuation::Verified;
        // Unreadable: the side the amount leaves must be readable.
        assert_eq!(
            code(preflight(to_perp.clone(), None, Some(&perp), &ok).unwrap_err()),
            "core_balance_unverified"
        );
        assert_eq!(
            code(preflight(to_spot.clone(), Some(&spot("6.0", "0.0134")), None, &ok).unwrap_err()),
            "core_balance_unverified"
        );
        // Unsafe: the fee margin on spot, the withdrawable part on perp.
        let big_to_perp = TransferKind::ClassTransfer {
            amount_6dp: 6_500_000,
            to_perp: true,
        };
        let e = preflight(big_to_perp, Some(&spot("6.0", "0.0134")), Some(&perp), &ok).unwrap_err();
        assert_eq!(code(e), "spot_balance_insufficient");
        let big_to_spot = TransferKind::ClassTransfer {
            amount_6dp: 4_000_000,
            to_perp: false,
        };
        let e = preflight(big_to_spot, Some(&spot("6.0", "0.0134")), Some(&perp), &ok).unwrap_err();
        assert!(
            e.to_string().contains("can release up to 3 USDC now"),
            "{e}"
        );
        // The refusal restates how much was asked for.
        assert!(
            e.to_string().contains("less than the 4 USDC requested"),
            "{e}"
        );
        assert_eq!(code(e), "perp_withdrawable_insufficient");
        // Unverified valuation is its own refusal, after the safety checks.
        let e = preflight(
            to_perp.clone(),
            Some(&spot("6.0", "0.0134")),
            Some(&perp),
            &Valuation::Unverified("disagree"),
        )
        .unwrap_err();
        assert_eq!(code(e), "core_valuation_unverified");
        // Verified and safe: the plan, with the perp side and the gas note.
        let plan = preflight(to_spot.clone(), Some(&spot("6.0", "0")), Some(&perp), &ok).unwrap();
        assert_eq!(plan.amount_usdc, "1");
        assert_eq!(plan.expected_usdc_after, "7");
        assert_eq!(plan.expected_perp_usdc_after.as_deref(), Some("2"));
        assert_eq!(
            plan.notes.len(),
            1,
            "zero Core HYPE is a note for a class transfer, not a block"
        );
        let sent = sent_block(&plan);
        assert_eq!(sent["kind"], "class_transfer");
        assert_eq!(sent["direction"], "to_spot");
        // The line names the amount and the direction, following the block rather than a direction
        // written into the test.
        let line = sent["status_line"].as_str().unwrap();
        assert!(line.contains("from perps to spot"), "{line}");
        assert!(line.contains("of 1 USDC"), "{line}");
        assert!(!line.contains('↔'), "the arrow glyph is back: {line}");
        assert_eq!(
            line,
            class_sent_line(sent["amount_usdc"].as_str(), sent["direction"] == "to_perp"),
            "the block and the helper must agree"
        );
        // Both directions, and the no-amount fallback, keep the direction.
        assert!(class_sent_line(Some("25"), false).contains("of 25 USDC from perps to spot"));
        assert!(class_sent_line(None, true).contains("Your transfer from spot to perps is"));
        assert!(class_sent_line(Some("  "), true).contains("Your transfer from spot to perps is"));
        let done = core_outcome(&sent, Some(&spot("7.0", "0.0005")), 100, 200);
        assert_eq!(done["execution"], "core_executed");
        assert!(
            done["status_line"]
                .as_str()
                .unwrap()
                .starts_with("Moved 1 USDC from perp to spot.")
        );
        assert_eq!(
            core_outcome(&sent, Some(&spot("6.0", "0.0005")), 100, 200)["execution"],
            "evm_confirmed_core_pending"
        );
        assert_eq!(
            core_outcome(&sent, Some(&spot("6.0", "0.0005")), 100, 900)["status_line"],
            NOT_CONFIRMED_YET_LINE
        );
        let zero = TransferKind::ClassTransfer {
            amount_6dp: 0,
            to_perp: true,
        };
        assert_eq!(
            code(preflight(zero, Some(&spot("6.0", "0.0134")), Some(&perp), &ok).unwrap_err()),
            "core_transfer_unverified"
        );
    }

    /// A class transfer is INTERNAL in both directions, read from the payload rather than from the
    /// action's name: there is no oracle route for USDC that is already USDC and a CoreWriter action
    /// leaves no EVM flow to price.
    #[test]
    fn a_class_transfer_is_internal_both_ways_and_a_withdraw_to_evm_is_not() {
        let safe = Address::repeat_byte(0x11);
        let class = |to_perp: bool| {
            let mut data = vec![1u8, 0, 0, 7];
            data.extend(U256::from(1_000_000u64).to_be_bytes::<32>());
            let mut flag = [0u8; 32];
            flag[31] = u8::from(to_perp);
            data.extend(flag);
            Bytes::from(data)
        };
        for to_perp in [true, false] {
            assert!(
                is_internal_class_transfer(Some(&evidence(vec![class(to_perp)], safe, true)), safe),
                "action 7 moves the Safe's own USDC between its own accounts (to_perp={to_perp})"
            );
        }
        // Action 13 leaves Core for HyperEVM: a real movement of funds out of the venue that keeps
        // whatever direction it already had.
        assert!(
            !is_internal_class_transfer(
                Some(&evidence(
                    vec![ACTION13_1_USDC.parse::<Bytes>().unwrap()],
                    safe,
                    true
                )),
                safe
            ),
            "a withdraw to HyperEVM is not an internal transfer"
        );
        // Nothing captured, and a capture belonging to another account: both
        // answer false, so an unreadable payload never widens a classification.
        assert!(!is_internal_class_transfer(None, safe));
        assert!(
            !is_internal_class_transfer(
                Some(&evidence(
                    vec![class(true)],
                    Address::repeat_byte(0x22),
                    true
                )),
                safe
            ),
            "a foreign capture is a refusal, not a neutral verdict"
        );
    }

    /// Case D: the payload layout and the 8-decimal scale, read as a withdraw.
    #[test]
    fn action13_payload_reads_as_a_one_usdc_withdraw_and_wei_scale_is_never_assumed() {
        let safe = Address::repeat_byte(0x11);
        let bytes: Bytes = ACTION13_1_USDC.parse().unwrap();
        let kind = transfer_intent(Some(&evidence(vec![bytes.clone()], safe, true)), safe).unwrap();
        assert_eq!(
            kind,
            Some(TransferKind::WithdrawToEvm {
                amount_8dp: 100_000_000
            })
        );
        assert_eq!(units_8(100_000_000), "1");
        assert_ne!(
            units_8(100_000_000),
            "0.0000000001",
            "1e8 is one USDC, never a wei reading"
        );
        assert!(transfer_intent(Some(&evidence(vec![bytes.clone()], safe, false)), safe).is_err());
        assert!(
            transfer_intent(
                Some(&evidence(
                    vec![bytes.clone()],
                    Address::repeat_byte(0x22),
                    true
                )),
                safe
            )
            .is_err()
        );
        assert_eq!(
            code(
                transfer_intent(
                    Some(&evidence(vec![bytes.clone(), bytes.clone()], safe, true)),
                    safe
                )
                .unwrap_err()
            ),
            "core_transfer_ambiguous"
        );
        let order = Bytes::from(vec![1u8, 0, 0, 1]);
        assert_eq!(
            transfer_intent(Some(&evidence(vec![order], safe, true)), safe).unwrap(),
            None
        );
        assert_eq!(transfer_intent(None, safe).unwrap(), None);
    }

    #[test]
    fn a_withdraw_is_refused_only_above_the_spot_balance() {
        let withdraw = |amount: u64| TransferKind::WithdrawToEvm { amount_8dp: amount };
        let e = preflight(
            withdraw(600_000_001),
            Some(&spot("6.0", "0.0134")),
            None,
            &Valuation::Verified,
        )
        .unwrap_err();
        assert_eq!(code(e), "spot_balance_insufficient");
        let text = preflight(
            withdraw(600_000_001),
            Some(&spot("6.0", "0.0134")),
            None,
            &Valuation::Verified,
        )
        .unwrap_err()
        .to_string();
        assert!(text.contains("holds 6.0 USDC on spot"), "{text}");
        for amount in [600_000_000u64, 599_000_000, 100_000_000] {
            assert!(
                preflight(
                    withdraw(amount),
                    Some(&spot("6.0", "0.0005")),
                    None,
                    &Valuation::Verified
                )
                .is_ok()
            );
        }
        assert_eq!(
            code(
                preflight(
                    withdraw(100_000_000),
                    Some(&spot("6.0", "0")),
                    None,
                    &Valuation::Verified,
                )
                .unwrap_err()
            ),
            CORE_HYPE_MISSING
        );
    }

    /// Zero HYPE refuses (no minimum is invented: zero against non-zero only); an unreadable balance
    /// refuses as unknown; any non-zero HYPE lets the withdraw through.
    #[test]
    fn a_withdraw_with_no_core_hype_is_refused_and_unknown_is_never_a_pass() {
        let withdraw = TransferKind::WithdrawToEvm {
            amount_8dp: 100_000_000,
        };
        for hype in ["0", "0.0", "0.00000000"] {
            let e = preflight(
                withdraw.clone(),
                Some(&spot("6.0", hype)),
                None,
                &Valuation::Verified,
            )
            .unwrap_err();
            let text = e.to_string();
            assert_eq!(code(e), CORE_HYPE_MISSING, "hype={hype}");
            assert!(text.contains("Nothing was sent"), "{text}");
            assert!(text.contains("HYPE"), "{text}");
        }
        // The refusal names the Safe's own Hyperliquid account to send to.
        let account = Address::repeat_byte(0xbc);
        let named = name_account(
            preflight(
                withdraw.clone(),
                Some(&spot("6.0", "0")),
                None,
                &Valuation::Verified,
            )
            .unwrap_err(),
            account,
            None,
        );
        let text = named.to_string();
        assert!(text.contains(&account.to_checksum(None)), "{text}");
        assert!(
            text.contains("Hyperliquid needs a little HYPE on your Hyperliquid spot account to move funds to HyperEVM"),
            "{text}"
        );
        assert_eq!(code(named), CORE_HYPE_MISSING);
        // Other refusals are left as they are.
        let other = name_account(
            preflight(withdraw.clone(), None, None, &Valuation::Verified).unwrap_err(),
            account,
            None,
        );
        assert_eq!(code(other), "core_balance_unverified");
        // Unreadable (no read at all, or an unparsable HYPE figure): unknown.
        for unreadable in [None, Some(spot("6.0", "unavailable"))] {
            let e = preflight(
                withdraw.clone(),
                unreadable.as_ref(),
                None,
                &Valuation::Verified,
            )
            .unwrap_err();
            let text = e.to_string();
            assert_eq!(code(e), "core_balance_unverified");
            assert!(text.contains("try again in a minute"), "{text}");
        }
        // Any HYPE at all: allowed, and no HYPE note travels with it.
        let plan = preflight(
            withdraw,
            Some(&spot("6.0", "0.00000001")),
            None,
            &Valuation::Verified,
        )
        .unwrap();
        assert!(plan.notes.is_empty(), "{:?}", plan.notes);
        // The agent's next step names the fix and is not a blind retry.
        let (next, retry) = refusal_next(CORE_HYPE_MISSING);
        assert!(next.contains("HYPE") && next.contains("spot"), "{next}");
        assert!(next.contains("Nothing was sent"), "{next}");
        assert_eq!(retry, Some(false));
    }

    /// Execute confirms the Core effect itself, within the post-broadcast re-ask budget. Core
    /// confirmed: success. Not seen in that window (or Core unreadable): never success.
    #[tokio::test]
    async fn execute_reports_success_only_when_hypercore_confirmed_the_move() {
        let plan = preflight(
            TransferKind::WithdrawToEvm {
                amount_8dp: 100_000_000,
            },
            Some(&spot("6.0", "0.0134")),
            None,
            &Valuation::Verified,
        )
        .unwrap();
        let sent = sent_block(&plan);
        let now = chrono::Utc::now().timestamp();
        let zero = std::time::Duration::ZERO;

        // Core never moves: waiting, said plainly, never success.
        let mut reads = 0u32;
        let block = confirm_after_send(&sent, now, 3, zero, || {
            reads += 1;
            async { Some(spot("6.0", "0.0134")) }
        })
        .await;
        assert_eq!(reads, 3, "every attempt reads Core");
        assert_eq!(headline_status(&block), SENT_WAITING_FOR_HYPERLIQUID);
        assert_ne!(headline_status(&block), "success");
        // The operations row still reads the mined EVM transaction as executed.
        assert_eq!(
            crate::broadcast_outcome::operation_status(SENT_WAITING_FOR_HYPERLIQUID),
            crate::reliability::status::EXECUTED
        );
        assert_eq!(block["execution"], "evm_confirmed_core_pending");
        assert_eq!(block["status_line"], NOT_CONFIRMED_YET_LINE);
        assert!(NOT_CONFIRMED_YET_LINE.contains("list_executions"));
        assert!(!NOT_CONFIRMED_YET_LINE.to_lowercase().contains("withdrawn"));
        assert_eq!(
            block["before"]["usdc"], "6.0",
            "the later check keeps its baseline"
        );
        assert_eq!(block["amount_usdc"], "1");

        // Core unreadable every time: unknown is not success either.
        let block = confirm_after_send(&sent, now, 2, zero, || async { None }).await;
        assert_eq!(headline_status(&block), SENT_WAITING_FOR_HYPERLIQUID);

        // Core moves on the second read: success, with Core's own line.
        let mut n = 0u32;
        let block = confirm_after_send(&sent, now, 5, zero, || {
            n += 1;
            let moved = n >= 2;
            async move {
                Some(if moved {
                    spot("5.0", "0.0034")
                } else {
                    spot("6.0", "0.0134")
                })
            }
        })
        .await;
        assert_eq!(n, 2, "stops reading once Core confirms");
        assert_eq!(headline_status(&block), "success");
        assert_eq!(block["execution"], "core_executed");
        assert!(
            block["status_line"]
                .as_str()
                .unwrap()
                .starts_with("Withdrawn: 1 USDC is on HyperEVM.")
        );

        // A class transfer follows the same rule.
        let class = preflight(
            TransferKind::ClassTransfer {
                amount_6dp: 1_000_000,
                to_perp: false,
            },
            Some(&spot("6.0", "0")),
            Some(&CorePerp {
                withdrawable_usdc: "3.0".into(),
                equity_usdc: "4.5".into(),
                observed_at_ms: 1,
            }),
            &Valuation::Verified,
        )
        .unwrap();
        let sent = sent_block(&class);
        let block =
            confirm_after_send(&sent, now, 1, zero, || async { Some(spot("6.0", "0")) }).await;
        assert_eq!(headline_status(&block), SENT_WAITING_FOR_HYPERLIQUID);
        assert_eq!(block["kind"], "class_transfer");
        let block =
            confirm_after_send(&sent, now, 1, zero, || async { Some(spot("7.0", "0")) }).await;
        assert_eq!(headline_status(&block), "success");
    }

    /// Case A: EVM success with Core failure is never "withdrawn"; Core's own
    /// balance decides, and a stale wait is said as such.
    #[test]
    fn a_sent_withdraw_is_withdrawn_only_when_core_moved_the_balance() {
        let plan = preflight(
            TransferKind::WithdrawToEvm {
                amount_8dp: 100_000_000,
            },
            Some(&spot("6.0", "0.0134")),
            None,
            &Valuation::Verified,
        )
        .unwrap();
        let sent = sent_block(&plan);
        assert_eq!(sent["execution"], "evm_confirmed_core_pending");
        assert_eq!(sent["status_line"], WITHDRAW_SENT_LINE);
        let text = serde_json::to_string(&sent).unwrap();
        assert!(!text.to_lowercase().contains("withdrawn"));
        // Core unchanged, within the window: still pending.
        assert_eq!(
            core_outcome(&sent, Some(&spot("6.0", "0.0134")), 100, 200)["execution"],
            "evm_confirmed_core_pending"
        );
        // Core unchanged after ten minutes: a balance can't tell (a deposit since may hide the
        // withdraw), so never withdrawn and never "send again".
        let late = core_outcome(&sent, Some(&spot("6.0", "0.0134")), 100, 800);
        assert_eq!(late["execution"], "evm_confirmed_core_pending");
        assert_eq!(late["status_line"], NOT_CONFIRMED_YET_LINE);
        // Core moved by the amount: withdrawn, with gas and what is left.
        let done = core_outcome(&sent, Some(&spot("5.0", "0.0034")), 100, 200);
        assert_eq!(done["execution"], "core_executed");
        let line = done["status_line"].as_str().unwrap();
        assert_eq!(
            line,
            "Withdrawn: 1 USDC is on HyperEVM. Core gas used: 0.01 HYPE. Core HYPE remaining: 0.0034.",
            "some HYPE remains, so no warning"
        );
        // Core unreadable: pending, said so.
        assert_eq!(
            core_outcome(&sent, None, 100, 900)["execution"],
            "evm_confirmed_core_pending"
        );
        assert!(deposit_line(Some("0.0134")).contains("you hold 0.0134 HYPE"));
        // Before the deposit: only when there is none, or it can't be read, and with the way to get it.
        let none = way_back_words(Some("0.0"), Some("hyperliquid.buy_spot.HYPE")).unwrap();
        assert!(none.contains("it holds none"), "{none}");
        assert!(none.contains("run hyperliquid.buy_spot.HYPE"), "{none}");
        let owner = way_back_words(Some("0"), None).unwrap();
        assert!(owner.contains("Ask the owner to send HYPE"), "{owner}");
        assert_eq!(way_back_words(Some("0.0134"), None), None);
        for unread in [None, Some("?")] {
            let s = way_back_words(unread, None).unwrap();
            assert!(s.contains("couldn't read just now"), "{s}");
        }
    }

    /// 0.50 HYPE at no more than 25 USDC (action 1, spot asset 10107, buy, IOC), as the reviewed leaf
    /// encodes it.
    fn spot_buy_payload(is_buy: bool, asset: u32) -> Bytes {
        use alloy::sol_types::SolValue;
        let mut data = vec![1u8, 0, 0, 1];
        data.extend(
            crate::pipeline::core_perp::CoreLimitOrder {
                asset,
                isBuy: is_buy,
                limitPx: 2_500_000_000,
                sz: 50_000_000,
                reduceOnly: false,
                tif: 3,
                cloid: 0,
            }
            .abi_encode(),
        );
        Bytes::from(data)
    }

    #[test]
    fn only_a_safes_spot_buy_payload_is_a_spot_buy_intent() {
        let safe = Address::repeat_byte(0x11);
        let buy = spot_buy_intent(
            Some(&evidence(vec![spot_buy_payload(true, 10107)], safe, true)),
            safe,
        );
        assert_eq!(
            buy,
            Some(TransferKind::SpotBuy {
                sz_8dp: 50_000_000,
                limit_px_8dp: 2_500_000_000,
            })
        );
        // A sale, a perp order, another sender, an incomplete capture, or a
        // call with more than one Core action is not one.
        for e in [
            evidence(vec![spot_buy_payload(false, 10107)], safe, true),
            evidence(vec![spot_buy_payload(true, 159)], safe, true),
            evidence(
                vec![spot_buy_payload(true, 10107)],
                Address::repeat_byte(0x22),
                true,
            ),
            evidence(vec![spot_buy_payload(true, 10107)], safe, false),
            evidence(
                vec![spot_buy_payload(true, 10107), spot_buy_payload(true, 10107)],
                safe,
                true,
            ),
        ] {
            assert_eq!(spot_buy_intent(Some(&e), safe), None);
        }
        assert_eq!(spot_buy_intent(None, safe), None);
        // It is no transfer: the transfer preflight's own reading is unchanged.
        assert_eq!(
            transfer_intent(
                Some(&evidence(vec![spot_buy_payload(true, 10107)], safe, true)),
                safe
            )
            .unwrap(),
            None
        );
    }

    #[test]
    fn a_spot_buy_needs_readable_spot_usdc_for_its_whole_cost_and_no_hype() {
        let kind = TransferKind::SpotBuy {
            sz_8dp: 50_000_000,
            limit_px_8dp: 2_500_000_000,
        };
        // Unreadable: refused, retryable, never guessed.
        assert_eq!(
            code(preflight(kind.clone(), None, None, &Valuation::Verified).unwrap_err()),
            "core_balance_unverified"
        );
        // Less spot USDC than 0.5 x 25 = 12.5: refused with its own reason.
        let Err(e) = preflight(
            kind.clone(),
            Some(&spot("12.4", "0")),
            None,
            &Valuation::Verified,
        ) else {
            panic!("accepted");
        };
        let text = e.to_string();
        assert!(text.contains("12.4") && text.contains("12.5"), "{text}");
        assert_eq!(code(e), SPOT_BUY_USDC_SHORT);
        // Enough USDC and no HYPE at all: that is the point of the buy.
        let plan = preflight(kind, Some(&spot("12.5", "0")), None, &Valuation::Verified).unwrap();
        assert_eq!(plan.amount_usdc, "12.5");
        assert_eq!(plan.expected_usdc_after, "0");
        assert_eq!(plan.before.hype, "0");
        let (next, retry) = refusal_next(SPOT_BUY_USDC_SHORT);
        assert!(
            next.starts_with("Nothing was sent;") && next.contains("USDC"),
            "{next}"
        );
        assert_eq!(retry, Some(false));
    }

    /// Execute says success only once Core spot HYPE rose.
    #[tokio::test]
    async fn a_spot_buy_is_success_only_once_core_spot_hype_rose() {
        let plan = preflight(
            TransferKind::SpotBuy {
                sz_8dp: 50_000_000,
                limit_px_8dp: 2_500_000_000,
            },
            Some(&spot("44.0", "0")),
            None,
            &Valuation::Verified,
        )
        .unwrap();
        let sent = sent_block(&plan);
        assert_eq!(sent["kind"], "spot_buy");
        assert_eq!(sent["execution"], "evm_confirmed_core_pending");
        let text = sent["status_line"].as_str().unwrap();
        assert!(!text.to_lowercase().contains("bought"), "{text}");
        let now = chrono::Utc::now().timestamp();
        let zero = std::time::Duration::ZERO;
        // HYPE unchanged or unreadable: never success.
        let block =
            confirm_after_send(&sent, now, 2, zero, || async { Some(spot("44.0", "0")) }).await;
        assert_eq!(headline_status(&block), SENT_WAITING_FOR_HYPERLIQUID);
        let block = confirm_after_send(&sent, now, 2, zero, || async { None }).await;
        assert_eq!(headline_status(&block), SENT_WAITING_FOR_HYPERLIQUID);
        // HYPE rose: success, with Core's own figure.
        let block = confirm_after_send(&sent, now, 2, zero, || async {
            Some(spot("31.6", "0.4965"))
        })
        .await;
        assert_eq!(headline_status(&block), "success");
        let line = block["status_line"].as_str().unwrap();
        assert!(line.contains("0.4965 HYPE"), "{line}");
        assert_eq!(block["core_hype_now"], "0.4965");
        // Unchanged after the window: a balance can't tell, so it isn't to be sent again yet.
        let late = core_outcome(&sent, Some(&spot("44.0", "0")), 100, 800);
        assert_eq!(late["execution"], "evm_confirmed_core_pending");
        assert_eq!(late["status_line"], NOT_CONFIRMED_YET_LINE);
    }

    /// With a composed top-up the zero-HYPE refusal names it; without one it keeps the static
    /// sentence.
    #[test]
    fn the_zero_hype_refusal_names_the_safes_own_top_up_when_it_has_one() {
        let safe = Address::repeat_byte(0x11);
        let missing = || no_core_hype(None);
        let with = name_account(missing(), safe, Some("hyperliquid.buy_spot.HYPE"));
        let Error::CoreTransferRefused { next, .. } = &with else {
            panic!("{with}");
        };
        let next = next.as_deref().unwrap();
        assert!(next.starts_with("Nothing was sent;"), "{next}");
        assert!(next.contains("hyperliquid.buy_spot.HYPE"), "{next}");
        assert!(next.contains("simulate this withdraw again"), "{next}");
        let without = name_account(missing(), safe, None);
        let Error::CoreTransferRefused { next, message, .. } = &without else {
            panic!("{without}");
        };
        assert_eq!(next, &None, "the static owner sentence applies");
        assert!(message.contains(&safe.to_checksum(None)));
        // Any other refusal is untouched.
        let other = name_account(
            refused("spot_balance_insufficient", "m", "t"),
            safe,
            Some("hyperliquid.buy_spot.HYPE"),
        );
        assert!(matches!(
            other,
            Error::CoreTransferRefused { next: None, .. }
        ));
    }

    /// The account's first transfer out carries Hyperliquid's one-time 1 USDC activation fee plus
    /// Core gas (both taken from spot USDC on that first send). The amount must leave both;
    /// otherwise the withdraw is refused with the largest amount that fits.
    #[test]
    fn first_send_reserves_activation_fee() {
        // Gas: 200k × 1 gwei = 0.0002 HYPE; at 25 USDC/HYPE that is 0.005 USDC.
        let gas = core_gas_usdc_8dp(1_000_000_000, "25").unwrap();
        assert_eq!(gas, 500_000);
        // Ceil, never round the cost down: 200k × 1 wei × 1 = 2e-13 USDC.
        assert_eq!(core_gas_usdc_8dp(1, "1"), Some(1));
        assert_eq!(core_gas_usdc_8dp(1, "abc"), None);
        // 44 USDC held, 43 asked: leaves exactly 1, short of 1 + gas.
        let e = activation_fee_check(4_300_000_000, "44.0", Some(false), Some(gas)).unwrap_err();
        let Error::CoreTransferRefused {
            reason_code,
            message,
            ..
        } = &e
        else {
            panic!("{e}");
        };
        assert_eq!(reason_code, CORE_ACTIVATION_FEE_NEEDED);
        assert_eq!(
            message,
            "Hyperliquid charges a one-time 1 USDC fee on this account's first transfer out. Send up to 42.99 USDC now; the rest can follow."
        );
        let (next, retry) = refusal_next(CORE_ACTIVATION_FEE_NEEDED);
        assert_eq!(retry, Some(false));
        assert!(next.starts_with("Nothing was sent;"), "{next}");
        // The whole balance is refused too; the suggested amount passes.
        assert!(activation_fee_check(4_400_000_000, "44.0", Some(false), Some(gas)).is_err());
        assert!(activation_fee_check(4_299_000_000, "44.0", Some(false), Some(gas)).is_ok());
        // Too little to cover the fee at all: no "send up to 0".
        let e = activation_fee_check(10_000_000, "1.0", Some(false), Some(gas)).unwrap_err();
        let text = e.to_string();
        assert!(!text.contains("up to 0"), "{text}");
        assert!(text.contains("one-time 1 USDC fee"), "{text}");
        // A first send whose gas cost cannot be read is never a pass.
        let e = activation_fee_check(100_000_000, "44.0", Some(false), None).unwrap_err();
        assert_eq!(code(e), "core_balance_unverified");
        // The ledger reader: inbound rows only means no send out yet.
        let safe: Address = "0x5afe00000000000000000000000000000000c002"
            .parse()
            .unwrap();
        let inbound = json!([
            {"time": 1, "hash": "0x01", "delta": {"type": "send", "user": "0x6b9e773128f453f5c2c60935ee2de2cbc5390a24", "destination": "0x5afe00000000000000000000000000000000c002", "token": "USDC", "amount": "44.0", "fee": "0.0"}},
            {"time": 2, "hash": "0x02", "delta": {"type": "accountClassTransfer", "usdc": "44.0", "toPerp": false}},
            {"time": 3, "hash": "0x03", "delta": {"type": "spotTransfer", "user": "0x2222222222222222222222222222222222222222", "destination": "0x5afe00000000000000000000000000000000c002", "token": "HYPE", "amount": "0.01", "fee": "0.0"}}
        ]);
        assert_eq!(
            crate::reads::hypercore_transfers::outbound_send_seen(safe, &inbound),
            Some(false)
        );
    }

    /// Once the ledger shows a transfer out of this account, the activation is settled and no fee is
    /// held back.
    #[test]
    fn later_send_no_reserve() {
        let safe: Address = "0x5afe00000000000000000000000000000000c002"
            .parse()
            .unwrap();
        for delta in [
            json!({"type": "send", "user": "0x5afe00000000000000000000000000000000c002", "destination": "0x2000000000000000000000000000000000000000", "token": "USDC", "amount": "10.0", "fee": "1.001726"}),
            json!({"type": "spotTransfer", "user": "0x5AFE00000000000000000000000000000000C002", "destination": "0x1111111111111111111111111111111111111111", "token": "USDC", "amount": "1.0", "fee": "0.0"}),
            json!({"type": "withdraw", "usdc": "5.0", "nonce": 1, "fee": "1.0"}),
        ] {
            let body = json!([{"time": 1, "hash": "0x01", "delta": delta}]);
            assert_eq!(
                crate::reads::hypercore_transfers::outbound_send_seen(safe, &body),
                Some(true),
                "{body}"
            );
        }
        // Settled: the whole balance passes this check (gas not needed).
        assert!(activation_fee_check(4_400_000_000, "44.0", Some(true), None).is_ok());
    }

    /// An unreadable ledger is read as a first send, so the fee is held back rather than risked.
    #[test]
    fn ledger_unreadable_reserves() {
        let safe: Address = "0x5afe00000000000000000000000000000000c002"
            .parse()
            .unwrap();
        for body in [json!(null), json!({"error": "x"}), json!("nope")] {
            assert_eq!(
                crate::reads::hypercore_transfers::outbound_send_seen(safe, &body),
                None
            );
        }
        let gas = core_gas_usdc_8dp(1_000_000_000, "25").unwrap();
        let e = activation_fee_check(4_400_000_000, "44.0", None, Some(gas)).unwrap_err();
        assert_eq!(code(e), CORE_ACTIVATION_FEE_NEEDED);
        assert!(activation_fee_check(4_299_000_000, "44.0", None, Some(gas)).is_ok());
    }

    /// When the bounded confirm does not see the move, the answer says Hyperliquid may have refused it
    /// and how to check, not just "pending".
    #[tokio::test]
    async fn not_confirmed_says_may_be_refused() {
        let plan = preflight(
            TransferKind::WithdrawToEvm {
                amount_8dp: 100_000_000,
            },
            Some(&spot("6.0", "0.0134")),
            None,
            &Valuation::Verified,
        )
        .unwrap();
        let sent = sent_block(&plan);
        let now = chrono::Utc::now().timestamp();
        let block = confirm_after_send(&sent, now, 1, std::time::Duration::ZERO, || async {
            Some(spot("6.0", "0.0134"))
        })
        .await;
        let line = block["status_line"].as_str().unwrap();
        assert!(line.contains("Hyperliquid may have refused it"), "{line}");
        assert!(line.contains("list_executions"), "{line}");
        assert!(line.contains("account history"), "{line}");
        assert!(!line.to_lowercase().contains("pending"), "{line}");
        assert_eq!(headline_status(&block), SENT_WAITING_FOR_HYPERLIQUID);
    }

    #[test]
    fn only_the_spot_buy_keeps_the_order_wording() {
        assert!(!keeps_order_block(&TransferKind::WithdrawToEvm {
            amount_8dp: 498_746
        }));
        assert!(!keeps_order_block(&TransferKind::ClassTransfer {
            amount_6dp: 1_000_000,
            to_perp: true
        }));
        assert!(keeps_order_block(&TransferKind::SpotBuy {
            sz_8dp: 1,
            limit_px_8dp: 1
        }));
    }

    #[test]
    fn a_withdraw_reads_its_amount_back_in_plain_usdc() {
        use crate::tools::{CLASS_AMOUNT_UNIT, listed_amount_unit};
        let plan = TransferPlan {
            kind: TransferKind::WithdrawToEvm {
                amount_8dp: 498_746,
            },
            amount_usdc: units_8(498_746),
            before: spot("0.498746", "0.01"),
            expected_usdc_after: "0.49375854".into(),
            perp_before: None,
            expected_perp_usdc_after: None,
            notes: vec![],
        };
        let line = amount_line(&plan).unwrap();
        assert!(line.contains("sends 0.00498746 USDC"), "{line}");
        assert!(line.contains("spot holds 0.498746 USDC"), "{line}");
        assert!(line.contains("\"100000000\" is 1 USDC"), "{line}");
        assert_eq!(sent_block(&plan)["amount_line"], line.as_str());
        assert_eq!(
            listed_amount_unit("withdraw_usdc_to_evm"),
            Some(WITHDRAW_AMOUNT_UNIT)
        );
        assert_eq!(
            listed_amount_unit("transfer_usdc_perp_to_spot"),
            Some(CLASS_AMOUNT_UNIT)
        );
        assert_eq!(listed_amount_unit("place_limit_order"), None);
    }
}
