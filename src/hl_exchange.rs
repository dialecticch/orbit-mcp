//! Hyperliquid Exchange actions signed by a registered agent wallet. This module
//! builds the exact bytes an owner wallet signs (msgpack action → phantom agent →
//! EIP-712 `Agent` typed data), recovers the signer from a pasted signature, and
//! posts to `/exchange` behind a loopback-only base-URL seam. It never holds a
//! key: presentations are stored, signatures are transported. The account
//! leverage set here is the exchange's margin schedule; it is not the mandate's
//! `max_perp_leverage` cap and nothing in policy reads it.
//!
//! Wire facts (hyperliquid-python-sdk `hyperliquid/utils/signing.py`):
//! `action_hash = keccak(msgpack(action) ‖ nonce u64 BE ‖
//! 0x00 | 0x01‖vault ‖ [0x00‖expires_after u64 BE])`; phantom agent
//! `{source: "a" (mainnet) | "b" (testnet), connectionId}`; domain
//! `{name "Exchange", version "1", chainId 1337, verifyingContract 0x0}`,
//! primary type `Agent {string source; bytes32 connectionId}`.
use alloy::{
    primitives::{Address, B256, U256, keccak256},
    sol_types::{Eip712Domain, SolStruct},
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

alloy::sol! {
    #[allow(missing_docs)]
    struct Agent {
        string source;
        bytes32 connectionId;
    }
}

pub const MAINNET_SOURCE: &str = "a";
pub const EXCHANGE_URL: &str = "https://api.hyperliquid.xyz/exchange";
/// How long a presented action stays signable; the nonce is the presentation
/// time in milliseconds and Hyperliquid refuses nonces older than a day, so
/// five minutes keeps the card honest ("Valid for 5 minutes").
pub const PRESENTATION_TTL_MS: u64 = 5 * 60 * 1000;

/// The Exchange endpoint, or the loopback mock that
/// `ORBIT_HYPERLIQUID_EXCHANGE_URL` points at; never a third value.
pub fn exchange_url() -> String {
    exchange_url_from(std::env::var("ORBIT_HYPERLIQUID_EXCHANGE_URL").ok())
}

/// The override counts only when its host IS a loopback address (the parsed
/// host, never a prefix of the text: `http://localhost.example` is not one).
fn exchange_url_from(over: Option<String>) -> String {
    exchange_override(over).unwrap_or_else(|| exchange_default().to_owned())
}

fn exchange_override(over: Option<String>) -> Option<String> {
    over.filter(|u| u.starts_with("http://") && crate::onboard::rpc_choice::is_loopback_rpc(u))
}

/// A test build's (acceptance-fixtures) Exchange address without a loopback override: a closed
/// port on this computer. `submit` refuses before that anyway.
#[cfg(feature = "acceptance-fixtures")]
pub const FIXTURES_NO_EXCHANGE: &str = "http://127.0.0.1:9/exchange";
/// Said when a test build would send a signed action with no loopback Exchange set.
#[cfg(feature = "acceptance-fixtures")]
pub const FIXTURES_EXCHANGE_REFUSED: &str = "test build (acceptance-fixtures): no loopback \
     ORBIT_HYPERLIQUID_EXCHANGE_URL is set, so nothing was sent";

fn exchange_default() -> &'static str {
    #[cfg(feature = "acceptance-fixtures")]
    return FIXTURES_NO_EXCHANGE;
    #[cfg(not(feature = "acceptance-fixtures"))]
    EXCHANGE_URL
}

/// A msgpack value with insertion-ordered maps: Hyperliquid hashes the action
/// exactly as its SDK packs the dict, so field order is part of the message.
#[derive(Clone, Debug, PartialEq)]
pub enum Pack {
    Str(String),
    UInt(u64),
    Int(i64),
    Bool(bool),
    Map(Vec<(String, Pack)>),
    /// An order action carries a LIST of orders (and a cancel a list of cancels).
    Array(Vec<Pack>),
}

impl Pack {
    pub fn to_json(&self) -> Value {
        match self {
            Self::Str(s) => json!(s),
            Self::UInt(n) => json!(n),
            Self::Int(n) => json!(n),
            Self::Bool(b) => json!(b),
            Self::Map(pairs) => {
                let mut map = serde_json::Map::new();
                for (k, v) in pairs {
                    map.insert(k.clone(), v.to_json());
                }
                Value::Object(map)
            }
            Self::Array(items) => Value::Array(items.iter().map(Pack::to_json).collect()),
        }
    }
}

fn pack_str(out: &mut Vec<u8>, s: &str) {
    let b = s.as_bytes();
    match b.len() {
        n if n < 32 => out.push(0xa0 | n as u8),
        n if n < 256 => out.extend([0xd9, n as u8]),
        n if n < 65_536 => {
            out.push(0xda);
            out.extend((n as u16).to_be_bytes());
        }
        n => {
            out.push(0xdb);
            out.extend((n as u32).to_be_bytes());
        }
    }
    out.extend(b);
}

fn pack_uint(out: &mut Vec<u8>, n: u64) {
    match n {
        n if n < 128 => out.push(n as u8),
        n if n < 256 => out.extend([0xcc, n as u8]),
        n if n < 65_536 => {
            out.push(0xcd);
            out.extend((n as u16).to_be_bytes());
        }
        n if n < 4_294_967_296 => {
            out.push(0xce);
            out.extend((n as u32).to_be_bytes());
        }
        n => {
            out.push(0xcf);
            out.extend(n.to_be_bytes());
        }
    }
}

fn pack_int(out: &mut Vec<u8>, n: i64) {
    if n >= 0 {
        return pack_uint(out, n as u64);
    }
    match n {
        n if n >= -32 => out.push(n as i8 as u8),
        n if n >= i8::MIN as i64 => out.extend([0xd0, n as i8 as u8]),
        n if n >= i16::MIN as i64 => {
            out.push(0xd1);
            out.extend((n as i16).to_be_bytes());
        }
        n if n >= i32::MIN as i64 => {
            out.push(0xd2);
            out.extend((n as i32).to_be_bytes());
        }
        n => {
            out.push(0xd3);
            out.extend(n.to_be_bytes());
        }
    }
}

/// msgpack bytes (spec: fixmap/map16, fixstr/str8/16/32, positive and
/// negative fixint and the sized ints, true/false).
pub fn pack(value: &Pack) -> Vec<u8> {
    let mut out = Vec::new();
    pack_into(&mut out, value);
    out
}

fn pack_into(out: &mut Vec<u8>, value: &Pack) {
    match value {
        Pack::Str(s) => pack_str(out, s),
        Pack::UInt(n) => pack_uint(out, *n),
        Pack::Int(n) => pack_int(out, *n),
        Pack::Bool(b) => out.push(if *b { 0xc3 } else { 0xc2 }),
        Pack::Map(pairs) => {
            match pairs.len() {
                n if n < 16 => out.push(0x80 | n as u8),
                n => {
                    out.push(0xde);
                    out.extend((n as u16).to_be_bytes());
                }
            }
            for (k, v) in pairs {
                pack_str(out, k);
                pack_into(out, v);
            }
        }
        Pack::Array(items) => {
            match items.len() {
                n if n < 16 => out.push(0x90 | n as u8),
                n => {
                    out.push(0xdc);
                    out.extend((n as u16).to_be_bytes());
                }
            }
            for item in items {
                pack_into(out, item);
            }
        }
    }
}

/// `connectionId`: keccak of the packed action, the nonce, and the absent
/// vault marker. Orbit never signs for a vault or with an expiry.
pub fn connection_id(action: &Pack, nonce_ms: u64) -> B256 {
    let mut data = pack(action);
    data.extend(nonce_ms.to_be_bytes());
    data.push(0x00);
    keccak256(data)
}

fn domain() -> Eip712Domain {
    Eip712Domain::new(
        Some(std::borrow::Cow::Borrowed("Exchange")),
        Some(std::borrow::Cow::Borrowed("1")),
        Some(U256::from(1337u64)),
        Some(Address::ZERO),
        None,
    )
}

/// The 32 bytes the agent wallet signs (`\x19\x01 ‖ domain ‖ struct`).
pub fn signing_hash(connection: B256) -> B256 {
    Agent {
        source: MAINNET_SOURCE.into(),
        connectionId: connection,
    }
    .eip712_signing_hash(&domain())
}

/// The EIP-712 JSON a wallet prompt or `cast wallet sign --data` consumes.
pub fn typed_data(connection: B256) -> Value {
    json!({
        "types": {
            "EIP712Domain": [
                {"name": "name", "type": "string"},
                {"name": "version", "type": "string"},
                {"name": "chainId", "type": "uint256"},
                {"name": "verifyingContract", "type": "address"}
            ],
            "Agent": [
                {"name": "source", "type": "string"},
                {"name": "connectionId", "type": "bytes32"}
            ]
        },
        "primaryType": "Agent",
        "domain": {"name": "Exchange", "version": "1", "chainId": 1337, "verifyingContract": format!("{:#x}", Address::ZERO)},
        "message": {"source": MAINNET_SOURCE, "connectionId": format!("{connection:#x}")}
    })
}

/// Why a pasted signature is refused, by name.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SignatureRefusal {
    Malformed,
    /// A text-message (EIP-191) signature over the digest: the wrong kind.
    WrongKind {
        recovered: Address,
    },
    /// Valid, but from a wallet Hyperliquid does not list for the Safe.
    NotRegistered {
        recovered: Address,
    },
}

/// Recover the wallet behind a 65-byte signature over the typed-data hash.
/// A signature that instead recovers under the EIP-191 prefix over the same
/// hash is named as the wrong kind, so the card can say Etherscan's
/// sign-message page cannot produce this one.
pub fn recover(signature_hex: &str, connection: B256) -> Result<Address, SignatureRefusal> {
    let raw = alloy::hex::decode(signature_hex.trim().trim_start_matches("0x"))
        .map_err(|_| SignatureRefusal::Malformed)?;
    if raw.len() != 65 {
        return Err(SignatureRefusal::Malformed);
    }
    let mut bytes = raw;
    if bytes[64] >= 27 {
        bytes[64] -= 27;
    }
    let parsed = alloy::primitives::Signature::try_from(bytes.as_slice())
        .map_err(|_| SignatureRefusal::Malformed)?;
    let hash = signing_hash(connection);
    parsed
        .recover_address_from_prehash(&hash)
        .map_err(|_| SignatureRefusal::Malformed)
}

/// Whether the same bytes recover under EIP-191 over the digest text, which
/// is what a sign-message page produces.
pub fn recovers_as_personal_sign(signature_hex: &str, connection: B256) -> Option<Address> {
    let raw = alloy::hex::decode(signature_hex.trim().trim_start_matches("0x")).ok()?;
    if raw.len() != 65 {
        return None;
    }
    let mut bytes = raw;
    if bytes[64] >= 27 {
        bytes[64] -= 27;
    }
    let parsed = alloy::primitives::Signature::try_from(bytes.as_slice()).ok()?;
    let hash = signing_hash(connection);
    let text = format!("{hash:#x}");
    parsed
        .recover_address_from_prehash(&alloy::primitives::eip191_hash_message(text.as_bytes()))
        .ok()
}

/// The `/exchange` request body Hyperliquid expects for an agent-signed action.
pub fn request_body(
    action: &Pack,
    nonce_ms: u64,
    signature_hex: &str,
) -> Result<Value, SignatureRefusal> {
    let raw = alloy::hex::decode(signature_hex.trim().trim_start_matches("0x"))
        .map_err(|_| SignatureRefusal::Malformed)?;
    if raw.len() != 65 {
        return Err(SignatureRefusal::Malformed);
    }
    let v = if raw[64] >= 27 { raw[64] } else { raw[64] + 27 };
    Ok(json!({
        "action": action.to_json(),
        "nonce": nonce_ms,
        "signature": {
            "r": format!("0x{}", alloy::hex::encode(&raw[..32])),
            "s": format!("0x{}", alloy::hex::encode(&raw[32..64])),
            "v": v
        },
        "vaultAddress": Value::Null
    }))
}

/// The catalog of account-settings actions (Spec 3 §2). Every action ships
/// with its consequence sentence; `consequence` is not optional, so an
/// action without one cannot be constructed.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(tag = "action", rename_all = "snake_case")]
pub enum AccountAction {
    SetLeverage {
        asset: u32,
        cross: bool,
        leverage: u32,
    },
    SwitchToIsolated {
        asset: u32,
        leverage: u32,
    },
    SwitchToCross {
        asset: u32,
        leverage: u32,
    },
    AddIsolatedMargin {
        asset: u32,
        /// USDC in token units ("50" is 50 USDC); `amount` is accepted too (#110).
        #[serde(alias = "amount")]
        usdc: String,
    },
    RemoveIsolatedMargin {
        asset: u32,
        /// USDC in token units ("50" is 50 USDC); `amount` is accepted too (#110).
        #[serde(alias = "amount")]
        usdc: String,
    },
}

/// What the card shows: headline, the setting row (from → to) and the
/// consequence sentence, given the market label, the current setting and the
/// mandate cap line.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Card {
    pub headline: String,
    pub setting_from: String,
    pub setting_to: String,
    pub consequence: String,
    /// Always false. Kept so existing readers keep their shape: an isolated
    /// market no longer pauses the agent, because the account's margin summary
    /// already counts isolated positions toward every limit (#158).
    pub agent_orders_paused: bool,
}

fn usdc_micros(text: &str) -> Result<i64, String> {
    let (whole, fraction) = text.trim().split_once('.').unwrap_or((text.trim(), ""));
    if whole.is_empty()
        || !whole.bytes().all(|b| b.is_ascii_digit())
        || fraction.len() > 6
        || !fraction.bytes().all(|b| b.is_ascii_digit())
    {
        return Err("Enter a USDC amount with at most six decimals.".into());
    }
    let micros: i64 = format!("{whole}{:0<6}", fraction)
        .parse()
        .map_err(|_| "USDC amount out of range.".to_string())?;
    if micros <= 0 {
        return Err("Enter a USDC amount above zero.".into());
    }
    Ok(micros)
}

impl AccountAction {
    pub fn asset(&self) -> u32 {
        match self {
            Self::SetLeverage { asset, .. }
            | Self::SwitchToIsolated { asset, .. }
            | Self::SwitchToCross { asset, .. }
            | Self::AddIsolatedMargin { asset, .. }
            | Self::RemoveIsolatedMargin { asset, .. } => *asset,
        }
    }

    /// The wire action, packed in the SDK's field order.
    pub fn to_pack(&self) -> Result<Pack, String> {
        Ok(match self {
            Self::SetLeverage {
                asset,
                cross,
                leverage,
            } => {
                if *leverage == 0 {
                    return Err("Leverage must be at least 1×.".into());
                }
                Pack::Map(vec![
                    ("type".into(), Pack::Str("updateLeverage".into())),
                    ("asset".into(), Pack::UInt(u64::from(*asset))),
                    ("isCross".into(), Pack::Bool(*cross)),
                    ("leverage".into(), Pack::UInt(u64::from(*leverage))),
                ])
            }
            Self::SwitchToIsolated { asset, leverage } => Pack::Map(vec![
                ("type".into(), Pack::Str("updateLeverage".into())),
                ("asset".into(), Pack::UInt(u64::from(*asset))),
                ("isCross".into(), Pack::Bool(false)),
                ("leverage".into(), Pack::UInt(u64::from((*leverage).max(1)))),
            ]),
            Self::SwitchToCross { asset, leverage } => Pack::Map(vec![
                ("type".into(), Pack::Str("updateLeverage".into())),
                ("asset".into(), Pack::UInt(u64::from(*asset))),
                ("isCross".into(), Pack::Bool(true)),
                ("leverage".into(), Pack::UInt(u64::from((*leverage).max(1)))),
            ]),
            Self::AddIsolatedMargin { asset, usdc } => Pack::Map(vec![
                ("type".into(), Pack::Str("updateIsolatedMargin".into())),
                ("asset".into(), Pack::UInt(u64::from(*asset))),
                ("isBuy".into(), Pack::Bool(true)),
                ("ntli".into(), Pack::Int(usdc_micros(usdc)?)),
            ]),
            Self::RemoveIsolatedMargin { asset, usdc } => Pack::Map(vec![
                ("type".into(), Pack::Str("updateIsolatedMargin".into())),
                ("asset".into(), Pack::UInt(u64::from(*asset))),
                ("isBuy".into(), Pack::Bool(true)),
                ("ntli".into(), Pack::Int(-usdc_micros(usdc)?)),
            ]),
        })
    }

    /// The card, with the consequence sentences.
    pub fn card(&self, market: &str, current: &str, mandate_cap: Option<&str>) -> Card {
        let cap = mandate_cap
            .map(|c| match c {
                "no perps" => "your limits allow no perp positions".into(),
                c => format!("your leverage limit of {c} still applies"),
            })
            .unwrap_or_else(|| "your limits still apply".into());
        match self {
            Self::SetLeverage {
                cross, leverage, ..
            } => {
                let mode = if *cross { "cross" } else { "isolated" };
                Card {
                    headline: format!("Set {market} to {mode} {leverage}×."),
                    setting_from: current.into(),
                    setting_to: format!("{} {leverage}×", if *cross { "Cross" } else { "Isolated" }),
                    consequence: format!(
                        "This changes how much margin Hyperliquid requires and where liquidation sits for {market}. This does not change what your agent may do: {cap}."
                    ),
                    agent_orders_paused: false,
                }
            }
            Self::SwitchToIsolated { leverage, .. } => Card {
                headline: format!("Switch {market} to isolated margin."),
                setting_from: current.into(),
                setting_to: format!("Isolated {leverage}×"),
                // Isolated positions count toward every limit, so nothing pauses (#158).
                consequence: "This changes where liquidation sits for this position. Your agent keeps trading within your limits, and this position still counts toward them. Existing positions stay.".into(),
                agent_orders_paused: false,
            },
            Self::SwitchToCross { leverage, .. } => Card {
                headline: format!("Switch {market} back to cross margin."),
                setting_from: current.into(),
                setting_to: format!("Cross {leverage}×"),
                consequence: "This position shares margin with the rest of your perp account again. Your limits stay the same.".into(),
                agent_orders_paused: false,
            },
            Self::AddIsolatedMargin { usdc, .. } => Card {
                headline: format!("Add {usdc} USDC of margin to {market}."),
                setting_from: current.into(),
                setting_to: format!("+{usdc} USDC margin"),
                consequence: format!(
                    "Moves {usdc} USDC from your perp account balance into this position's margin. Withdrawable balance drops by the same amount."
                ),
                agent_orders_paused: false,
            },
            Self::RemoveIsolatedMargin { usdc, .. } => Card {
                headline: format!("Take {usdc} USDC of margin out of {market}."),
                setting_from: current.into(),
                setting_to: format!("−{usdc} USDC margin"),
                consequence:
                    "Liquidation moves closer for this position. Hyperliquid refuses amounts that would leave too little margin."
                        .into(),
                agent_orders_paused: false,
            },
        }
    }
}

/// Hyperliquid's answer to `/exchange`, reduced to what the card says.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct ExchangeOutcome {
    /// `ok` | `rejected` | `busy` | `unreachable`
    pub status: &'static str,
    /// The plain reason when Hyperliquid gave one, never raw JSON.
    pub reason: Option<String>,
    pub raw: Value,
}

/// Read Hyperliquid's response shape: `{"status":"ok",...}` or
/// `{"status":"err","response":"<text>"}`.
pub fn outcome_of(http_status: u16, body: &Value) -> ExchangeOutcome {
    if http_status == 429 {
        return ExchangeOutcome {
            status: "busy",
            reason: None,
            raw: body.clone(),
        };
    }
    if body["status"] == "ok" {
        return ExchangeOutcome {
            status: "ok",
            reason: None,
            raw: body.clone(),
        };
    }
    let text = body["response"]
        .as_str()
        .map(str::to_owned)
        .or_else(|| body["error"].as_str().map(str::to_owned))
        .unwrap_or_default();
    let reason = plain_reason(&text);
    ExchangeOutcome {
        status: if http_status >= 500 || text.is_empty() {
            "unreachable"
        } else {
            "rejected"
        },
        reason,
        raw: body.clone(),
    }
}

/// A plain sentence for the reasons the card names; unknown text stays behind
/// Technical details.
pub fn plain_reason(text: &str) -> Option<String> {
    let lower = text.to_ascii_lowercase();
    if lower.contains("does not exist") || lower.contains("user or api wallet") {
        Some("This wallet isn't a Hyperliquid signer for this Safe yet.".into())
    } else if lower.contains("leverage") && lower.contains("max") {
        Some("Leverage above the market's maximum.".into())
    } else if lower.contains("insufficient margin") || lower.contains("not enough margin") {
        Some("Not enough margin to remove.".into())
    } else if lower.contains("open order") {
        Some("Open orders are in the way.".into())
    } else if lower.contains("nonce") {
        Some("This signer was used from another app just now.".into())
    } else if text.is_empty() {
        None
    } else {
        Some(text.chars().take(160).collect())
    }
}

/// POST the signed action. `Err`: it never left this machine. A send that got no readable answer may
/// have been carried out; it is `Ok` with status `unreachable`, like a 5xx.
pub async fn submit(body: &Value) -> Result<ExchangeOutcome, String> {
    // A test build never sends a signed action without its loopback stand-in.
    #[cfg(feature = "acceptance-fixtures")]
    if exchange_override(std::env::var("ORBIT_HYPERLIQUID_EXCHANGE_URL").ok()).is_none() {
        return Err(FIXTURES_EXCHANGE_REFUSED.into());
    }
    submit_to(&exchange_url(), body).await
}

async fn submit_to(url: &str, body: &Value) -> Result<ExchangeOutcome, String> {
    let http = reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(8))
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .map_err(|e| e.to_string())?;
    let response = match http.post(url).json(body).send().await {
        Ok(r) => r,
        Err(e) if e.is_connect() || e.is_builder() => {
            return Err(crate::redact::url(&e.to_string()));
        }
        Err(e) => {
            return Ok(ExchangeOutcome {
                status: "unreachable",
                reason: None,
                raw: json!({"error": crate::redact::url(&e.to_string())}),
            });
        }
    };
    let status = response.status().as_u16();
    let text = response.text().await.unwrap_or_default();
    let parsed: Value = serde_json::from_str(&text).unwrap_or_else(|_| json!({"response": text}));
    Ok(outcome_of(status, &parsed))
}

// Protective orders. Exactly one kind of order can be expressed here: a
// reduce-only trigger that guards a position Orbit has just read. Three layers
// hold it, each with its own test:
//  1. TYPE (here): `ProtectiveOrder` has no reduce-only field; the packer always
//     writes `r: true` and a `trigger`. Side and size come from a
//     `PositionToGuard`, which only a signed position size can make.
//  2. SCOPE (`hl_agent::in_scope`): re-parses the packed bytes and refuses any
//     `order` that is not reduce-only with a trigger and a `tpsl`.
//  3. EXCHANGE: Hyperliquid refuses a reduce-only order that would increase or
//     flip a position.

/// An exact, positive decimal in Hyperliquid's wire form (the SDK's
/// `float_to_wire`: at most 8 decimals, trailing zeros stripped). Never a
/// float.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WireDecimal(String);

/// Mantissa and scale of a canonical decimal: value = m / 10^scale.
fn decimal_parts(text: &str) -> Option<(u128, u32)> {
    let (whole, fraction) = text.split_once('.').unwrap_or((text, ""));
    let m: u128 = format!("{whole}{fraction}").parse().ok()?;
    Some((m, fraction.len() as u32))
}

pub(crate) fn decimal_text(m: u128, scale: u32) -> String {
    let digits = format!("{m:0>width$}", width = scale as usize + 1);
    let (whole, fraction) = digits.split_at(digits.len() - scale as usize);
    let fraction = fraction.trim_end_matches('0');
    if fraction.is_empty() {
        whole.to_owned()
    } else {
        format!("{whole}.{fraction}")
    }
}

impl WireDecimal {
    /// Plain digits with an optional fraction: no sign, no exponent, no
    /// spaces, at most 8 decimals, above zero.
    pub fn parse(text: &str) -> Result<Self, String> {
        let refuse = || {
            format!(
                "“{}” is not a price or size Orbit can send: use plain digits, like 38 or 0.41.",
                text.chars().take(24).collect::<String>()
            )
        };
        let (whole, fraction) = text.split_once('.').unwrap_or((text, ""));
        if whole.is_empty()
            || whole.len() > 20
            || !whole.bytes().all(|b| b.is_ascii_digit())
            || (text.contains('.') && fraction.is_empty())
            || fraction.len() > 8
            || !fraction.bytes().all(|b| b.is_ascii_digit())
        {
            return Err(refuse());
        }
        let (m, scale) = decimal_parts(text).ok_or_else(refuse)?;
        if m == 0 {
            return Err(refuse());
        }
        Ok(Self(decimal_text(m, scale)))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// Exact numeric order (never a float).
    pub fn value_cmp(&self, other: &Self) -> std::cmp::Ordering {
        let ((a, sa), (b, sb)) = (self.parts(), other.parts());
        let scale = sa.max(sb);
        let widen = |m: u128, s: u32| m.checked_mul(10u128.pow(scale - s));
        match (widen(a, sa), widen(b, sb)) {
            (Some(x), Some(y)) => x.cmp(&y),
            // 20 whole digits and 8 decimals fit u128 comfortably; this arm
            // exists so the comparison is total rather than panicking.
            _ => (a / 10u128.pow(sa)).cmp(&(b / 10u128.pow(sb))),
        }
    }

    /// Money text for the words: at least two decimals ("38" → "$38.00") and
    /// thousands grouped like every other Orbit sentence ("79450" →
    /// "$79,450.00"). The digits themselves are never rounded.
    pub fn dollars(&self) -> String {
        let (whole, frac) = self.0.split_once('.').unwrap_or((&self.0, ""));
        let mut grouped = String::with_capacity(whole.len() + whole.len() / 3);
        for (i, c) in whole.chars().enumerate() {
            if i > 0 && (whole.len() - i).is_multiple_of(3) {
                grouped.push(',');
            }
            grouped.push(c);
        }
        format!("${grouped}.{frac:0<2}")
    }

    /// Mantissa and scale: value = m / 10^scale.
    pub(crate) fn parts(&self) -> (u128, u32) {
        decimal_parts(&self.0).expect("canonical by construction")
    }
}

/// The open position a protective order guards, as the exchange reported
/// it. The ONLY source of an order's side and size.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PositionToGuard {
    asset: u32,
    long: bool,
    size: WireDecimal,
    sz_decimals: u32,
}

impl PositionToGuard {
    /// From the exchange's signed size (`szi`): negative is a short.
    pub fn from_signed_size(
        asset: u32,
        signed_size: &str,
        sz_decimals: u32,
    ) -> Result<Self, String> {
        let (long, magnitude) = match signed_size.strip_prefix('-') {
            Some(rest) => (false, rest),
            None => (true, signed_size),
        };
        let size = WireDecimal::parse(magnitude)
            .map_err(|_| "There is no open position in this market to protect.".to_owned())?;
        if sz_decimals > 6 {
            return Err("Hyperliquid described this market in a way Orbit cannot price. Nothing was placed.".into());
        }
        Ok(Self {
            asset,
            long,
            size,
            sz_decimals,
        })
    }
    pub fn asset(&self) -> u32 {
        self.asset
    }
    pub fn is_long(&self) -> bool {
        self.long
    }
    pub fn size(&self) -> &WireDecimal {
        &self.size
    }
}

/// Decimals a price may carry on Hyperliquid's perp grid: at most five
/// significant figures (whole numbers always allowed) and at most
/// `6 - szDecimals` decimals.
fn price_decimals_allowed(m: u128, scale: u32, sz_decimals: u32) -> u32 {
    let whole = m / 10u128.pow(scale);
    let sig = if whole > 0 {
        5u32.saturating_sub(whole.to_string().len() as u32)
    } else {
        // Leading zeros after the point do not count as significant.
        let digits = m.to_string().len() as u32;
        5 + (scale - digits)
    };
    sig.min(6 - sz_decimals)
}

fn on_price_grid(price: &WireDecimal, sz_decimals: u32) -> bool {
    let (m, scale) = price.parts();
    scale <= price_decimals_allowed(m, scale, sz_decimals)
}

/// `m / 10^scale` onto the perp price grid, rounded up when `up` and down
/// otherwise; repeated once if rounding crossed a power of ten. Zero when a
/// price rounds to nothing.
pub(crate) fn to_price_grid(m: u128, scale: u32, sz_decimals: u32, up: bool) -> (u128, u32) {
    let (mut num, mut sc) = (m, scale);
    for _ in 0..2 {
        let allowed = price_decimals_allowed(num, sc, sz_decimals);
        if sc <= allowed {
            break;
        }
        let div = 10u128.pow(sc - allowed);
        let q = num / div;
        let carry = up && num % div != 0;
        num = q + u128::from(carry);
        sc = allowed;
    }
    (num, sc)
}

/// `trigger × (10000 ∓ bps) / 10000`, rounded onto the price grid TOWARD the
/// trigger, so the result is never worse than the curator's bound.
pub(crate) fn worst_price(
    trigger: &WireDecimal,
    bps: u32,
    sell: bool,
    sz_decimals: u32,
) -> Option<WireDecimal> {
    let (m, scale) = trigger.parts();
    let factor = if sell {
        10_000u128.checked_sub(u128::from(bps))?
    } else {
        10_000 + u128::from(bps)
    };
    // value = m*factor / 10^(scale+4)
    let (num, sc) = to_price_grid(m.checked_mul(factor)?, scale + 4, sz_decimals, sell);
    if num == 0 {
        return None;
    }
    WireDecimal::parse(&decimal_text(num, sc)).ok()
}

/// One reduce-only trigger order guarding one position.
///
/// There is no field for reduce-only, side or size: see the module note.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProtectiveOrder {
    asset: u32,
    is_buy: bool,
    size: WireDecimal,
    kind: crate::packages::ProtectiveKind,
    trigger_px: WireDecimal,
    /// `Some` only from the curator's `market_slippage_bps`.
    worst_px: Option<WireDecimal>,
    /// A client order id, so a placement can be found again after a restart. An id only: it
    /// changes nothing about what the order can do.
    cloid: Option<u128>,
}

impl ProtectiveOrder {
    /// The order that closes `position` when `trigger` is reached. A
    /// stop-loss with the curator's `market_slippage_bps` executes at market
    /// within that bound; without it, and for every take-profit, it is a
    /// limit at the trigger price itself.
    pub fn guarding(
        position: &PositionToGuard,
        kind: crate::packages::ProtectiveKind,
        trigger: WireDecimal,
        curator_slippage_bps: Option<u32>,
    ) -> Result<Self, String> {
        if !on_price_grid(&trigger, position.sz_decimals) {
            return Err(format!(
                "Hyperliquid accepts at most five significant figures and {} decimals for this market's prices, so {} can't be used. Choose a nearby price.",
                6 - position.sz_decimals,
                trigger.as_str()
            ));
        }
        let sell = position.long;
        // Only the stop-loss leg exits at market once triggered; a take-profit
        // stays a limit at its trigger.
        let curator_slippage_bps = match kind {
            crate::packages::ProtectiveKind::StopLoss => curator_slippage_bps,
            crate::packages::ProtectiveKind::TakeProfit => None,
        };
        let worst_px = match curator_slippage_bps {
            None => None,
            Some(bps) => Some(worst_price(&trigger, bps, sell, position.sz_decimals).ok_or_else(
                || "The package's worst-price allowance gives no usable price here. Nothing was placed.".to_owned(),
            )?),
        };
        Ok(Self {
            asset: position.asset,
            is_buy: !sell,
            size: position.size.clone(),
            kind,
            trigger_px: trigger,
            worst_px,
            cloid: None,
        })
    }

    /// The same order with a client order id.
    pub fn with_cloid(mut self, cloid: u128) -> Self {
        self.cloid = Some(cloid);
        self
    }
    pub fn cloid(&self) -> Option<u128> {
        self.cloid
    }

    pub fn kind(&self) -> crate::packages::ProtectiveKind {
        self.kind
    }
    pub fn trigger_price(&self) -> &WireDecimal {
        &self.trigger_px
    }
    pub fn worst_price(&self) -> Option<&WireDecimal> {
        self.worst_px.as_ref()
    }
    pub fn is_buy(&self) -> bool {
        self.is_buy
    }
    pub fn size(&self) -> &WireDecimal {
        &self.size
    }

    /// For `hl_agent`'s build-failing guard test. No `..`: adding a field to
    /// this struct stops this compiling.
    #[cfg(test)]
    pub(crate) fn every_field_for_the_guard_test(&self) -> [&'static str; 7] {
        let Self {
            asset: _,
            is_buy: _,
            size: _,
            kind: _,
            trigger_px: _,
            worst_px: _,
            cloid: _,
        } = self;
        [
            "asset",
            "is_buy",
            "size",
            "kind",
            "trigger_px",
            "worst_px",
            "cloid",
        ]
    }

    /// The SDK's `order_request_to_order_wire` field order. `r` is the
    /// literal `true`: there is nothing that could make it false.
    pub fn to_pack(&self) -> Pack {
        let limit = self.worst_px.as_ref().unwrap_or(&self.trigger_px);
        let mut fields = vec![
            ("a".into(), Pack::UInt(u64::from(self.asset))),
            ("b".into(), Pack::Bool(self.is_buy)),
            ("p".into(), Pack::Str(limit.as_str().into())),
            ("s".into(), Pack::Str(self.size.as_str().into())),
            ("r".into(), Pack::Bool(true)),
            (
                "t".into(),
                Pack::Map(vec![(
                    "trigger".into(),
                    Pack::Map(vec![
                        ("isMarket".into(), Pack::Bool(self.worst_px.is_some())),
                        (
                            "triggerPx".into(),
                            Pack::Str(self.trigger_px.as_str().into()),
                        ),
                        ("tpsl".into(), Pack::Str(self.kind.wire().into())),
                    ]),
                )]),
            ),
        ];
        // The SDK appends `c` last, only when there is one.
        if let Some(cloid) = self.cloid {
            fields.push(("c".into(), Pack::Str(cloid_text(cloid))));
        }
        Pack::Map(fields)
    }
}

/// A client order id on the wire: `0x` and 32 lowercase hex digits, as the SDK writes it.
pub fn cloid_text(cloid: u128) -> String {
    format!("{cloid:#034x}")
}

/// The groupings Orbit places (see `packages::PROTECTIVE_GROUPINGS`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ProtectiveGrouping {
    PositionTpsl,
    Na,
}

impl ProtectiveGrouping {
    pub fn from_declared(text: &str) -> Option<Self> {
        match text {
            "positionTpsl" => Some(Self::PositionTpsl),
            "na" => Some(Self::Na),
            _ => None,
        }
    }
    pub fn wire(self) -> &'static str {
        match self {
            Self::PositionTpsl => "positionTpsl",
            Self::Na => "na",
        }
    }
}

/// One resting protective order to cancel, by the exchange's order id. Only
/// ids Orbit has just read as this account's reduce-only triggers are ever
/// put here (the tool's job; `hl_agent::in_scope` checks the bytes).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CancelProtective {
    pub asset: u32,
    pub oid: u64,
}

/// The two exchange actions protective orders may sign.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ProtectiveAction {
    Place {
        orders: Vec<ProtectiveOrder>,
        grouping: ProtectiveGrouping,
    },
    Cancel {
        cancels: Vec<CancelProtective>,
    },
}

impl ProtectiveAction {
    pub fn to_pack(&self) -> Result<Pack, String> {
        match self {
            Self::Place { orders, grouping } => {
                if orders.is_empty() {
                    return Err("There is nothing to place.".into());
                }
                Ok(Pack::Map(vec![
                    ("type".into(), Pack::Str("order".into())),
                    (
                        "orders".into(),
                        Pack::Array(orders.iter().map(ProtectiveOrder::to_pack).collect()),
                    ),
                    ("grouping".into(), Pack::Str(grouping.wire().into())),
                ]))
            }
            Self::Cancel { cancels } => {
                if cancels.is_empty() {
                    return Err("There is nothing to cancel.".into());
                }
                Ok(Pack::Map(vec![
                    ("type".into(), Pack::Str("cancel".into())),
                    (
                        "cancels".into(),
                        Pack::Array(
                            cancels
                                .iter()
                                .map(|c| {
                                    Pack::Map(vec![
                                        ("a".into(), Pack::UInt(u64::from(c.asset))),
                                        ("o".into(), Pack::UInt(c.oid)),
                                    ])
                                })
                                .collect(),
                        ),
                    ),
                ]))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloy::hex;

    /// Produced with eth_account (EIP-712 + secp256k1): key 0x11…11, action
    /// updateLeverage asset 0 cross 5×, nonce 1700000000000, no vault.
    const KEY_ADDRESS: &str = "0x19E7E376E7C213B7E7e7e46cc70A5dD086DAff2A";
    const ACTION_MSGPACK: &str = "84a474797065ae7570646174654c65766572616765a5617373657400a7697343726f7373c3a86c6576657261676505";
    const CONNECTION_ID: &str = "4a2f0def3cccafc69efda4409db55f1144941a44fb0deecd2687ecd80db99c2e";
    const MESSAGE_HASH: &str = "e8c85aa61b09b5af31623825a905dea6ef756f2e925b3bf19dd431c38927c2f1";
    const SIGNATURE: &str = "55e97652574531f3ab0e059fc4dcae66dcb93121b6652f44b0e6c0674ae54a290bebff59a60ef5683433b3231de2adcea2eacbf17d2f06141b3008413e1ae9691b";

    #[test]
    fn known_good_vector_from_eth_account_pins_msgpack_connection_id_hash_and_recovery() {
        let action = AccountAction::SetLeverage {
            asset: 0,
            cross: true,
            leverage: 5,
        }
        .to_pack()
        .unwrap();
        assert_eq!(hex::encode(pack(&action)), ACTION_MSGPACK);
        let connection = connection_id(&action, 1_700_000_000_000);
        assert_eq!(hex::encode(connection), CONNECTION_ID);
        assert_eq!(hex::encode(signing_hash(connection)), MESSAGE_HASH);
        let recovered = recover(SIGNATURE, connection).unwrap();
        assert_eq!(format!("{recovered:#x}"), KEY_ADDRESS.to_ascii_lowercase());
        let typed = typed_data(connection);
        assert_eq!(typed["domain"]["chainId"], 1337);
        assert_eq!(typed["message"]["source"], "a");
        assert_eq!(
            typed["message"]["connectionId"],
            format!("0x{CONNECTION_ID}")
        );
        let body = request_body(&action, 1_700_000_000_000, SIGNATURE).unwrap();
        assert_eq!(body["action"]["type"], "updateLeverage");
        assert_eq!(body["signature"]["v"], 27);
        assert_eq!(body["vaultAddress"], Value::Null);
        // Same bytes, a different nonce: a different message, a different signer.
        assert_ne!(
            recover(SIGNATURE, connection_id(&action, 1_700_000_000_001)).unwrap(),
            recovered
        );
        assert!(recovers_as_personal_sign(SIGNATURE, connection).is_none_or(|a| a != recovered));
        assert_eq!(
            recover("0x1234", connection),
            Err(SignatureRefusal::Malformed)
        );
    }

    #[test]
    fn msgpack_encoder_matches_the_spec_for_every_shape_the_actions_use() {
        assert_eq!(pack(&Pack::UInt(127)), [0x7f]);
        assert_eq!(pack(&Pack::UInt(128)), [0xcc, 0x80]);
        assert_eq!(pack(&Pack::UInt(256)), [0xcd, 0x01, 0x00]);
        assert_eq!(pack(&Pack::UInt(70_000)), [0xce, 0x00, 0x01, 0x11, 0x70]);
        assert_eq!(pack(&Pack::Int(-1)), [0xff]);
        assert_eq!(pack(&Pack::Int(-32)), [0xe0]);
        assert_eq!(pack(&Pack::Int(-33)), [0xd0, 0xdf]);
        assert_eq!(pack(&Pack::Int(-129)), [0xd1, 0xff, 0x7f]);
        assert_eq!(
            pack(&Pack::Int(-50_000_000)),
            [0xd2, 0xfd, 0x05, 0x0f, 0x80]
        );
        assert_eq!(pack(&Pack::Bool(true)), [0xc3]);
        assert_eq!(pack(&Pack::Str("a".repeat(40))).len(), 42);
        let margin = AccountAction::RemoveIsolatedMargin {
            asset: 3,
            usdc: "50".into(),
        }
        .to_pack()
        .unwrap();
        assert_eq!(
            hex::encode(pack(&margin)),
            "84a474797065b475706461746549736f6c617465644d617267696ea5617373657403a56973427579c3a46e746c69d2fd050f80"
        );
        assert!(
            AccountAction::AddIsolatedMargin {
                asset: 3,
                usdc: "0".into()
            }
            .to_pack()
            .is_err()
        );
        assert!(
            AccountAction::SetLeverage {
                asset: 0,
                cross: true,
                leverage: 0
            }
            .to_pack()
            .is_err()
        );
    }

    #[test]
    fn every_action_carries_its_consequence_sentence_verbatim() {
        let cards = [
            AccountAction::SetLeverage {
                asset: 1,
                cross: true,
                leverage: 2,
            }
            .card(
                "ETH-PERP",
                "Cross 20×",
                Some("3× your trading account's value"),
            ),
            AccountAction::SwitchToIsolated {
                asset: 1,
                leverage: 20,
            }
            .card("ETH-PERP", "Cross 20×", None),
            AccountAction::SwitchToCross {
                asset: 1,
                leverage: 20,
            }
            .card("ETH-PERP", "Isolated 20×", None),
            AccountAction::AddIsolatedMargin {
                asset: 1,
                usdc: "50".into(),
            }
            .card("ETH-PERP", "Isolated 20×", None),
            AccountAction::RemoveIsolatedMargin {
                asset: 1,
                usdc: "50".into(),
            }
            .card("ETH-PERP", "Isolated 20×", None),
        ];
        assert_eq!(cards[0].headline, "Set ETH-PERP to cross 2×.");
        assert_eq!(
            cards[0].consequence,
            "This changes how much margin Hyperliquid requires and where liquidation sits for ETH-PERP. This does not change what your agent may do: your leverage limit of 3× your trading account's value still applies."
        );
        assert_eq!(cards[0].setting_to, "Cross 2×");
        assert!(!cards[0].agent_orders_paused);
        assert_eq!(cards[1].headline, "Switch ETH-PERP to isolated margin.");
        // Isolated positions count toward every limit, so nothing pauses (#158).
        assert_eq!(
            cards[1].consequence,
            "This changes where liquidation sits for this position. Your agent keeps trading within your limits, and this position still counts toward them. Existing positions stay."
        );
        assert!(!cards[1].agent_orders_paused);
        let capped = AccountAction::SwitchToIsolated {
            asset: 1,
            leverage: 20,
        }
        .card(
            "ETH-PERP",
            "Cross 20×",
            Some("3× your trading account's value"),
        );
        // With a leverage limit set the card says the same: no pause (#158).
        assert_eq!(capped.consequence, cards[1].consequence);
        assert!(!capped.agent_orders_paused);
        assert!(
            !AccountAction::SetLeverage {
                asset: 1,
                cross: false,
                leverage: 5
            }
            .card(
                "ETH-PERP",
                "Cross 20×",
                Some("3× your trading account's value")
            )
            .agent_orders_paused
        );
        assert_eq!(
            cards[2].consequence,
            "This position shares margin with the rest of your perp account again. Your limits stay the same."
        );
        assert_eq!(cards[3].headline, "Add 50 USDC of margin to ETH-PERP.");
        assert_eq!(
            cards[3].consequence,
            "Moves 50 USDC from your perp account balance into this position's margin. Withdrawable balance drops by the same amount."
        );
        assert_eq!(cards[4].headline, "Take 50 USDC of margin out of ETH-PERP.");
        assert_eq!(
            cards[4].consequence,
            "Liquidation moves closer for this position. Hyperliquid refuses amounts that would leave too little margin."
        );
        for card in &cards {
            assert!(!card.consequence.is_empty());
        }
    }

    #[test]
    fn exchange_answers_reduce_to_named_outcomes() {
        assert_eq!(
            outcome_of(200, &json!({"status":"ok","response":{"type":"default"}})).status,
            "ok"
        );
        assert_eq!(outcome_of(429, &json!({})).status, "busy");
        let rejected = outcome_of(
            200,
            &json!({"status":"err","response":"Invalid leverage value: max leverage is 50"}),
        );
        assert_eq!(rejected.status, "rejected");
        assert_eq!(
            rejected.reason.as_deref(),
            Some("Leverage above the market's maximum.")
        );
        assert_eq!(
            outcome_of(
                200,
                &json!({"status":"err","response":"User or API Wallet 0xabc does not exist."})
            )
            .reason
            .as_deref(),
            Some("This wallet isn't a Hyperliquid signer for this Safe yet.")
        );
        assert_eq!(
            outcome_of(502, &json!({"response":""})).status,
            "unreachable"
        );
        assert_eq!(
            outcome_of(
                200,
                &json!({"status":"err","response":"Cannot switch leverage type with open orders"})
            )
            .reason
            .as_deref(),
            Some("Open orders are in the way.")
        );
    }
}

#[cfg(test)]
mod acceptance_gap_a_exchange {
    //! Real agent signatures from the pinned vector key (0x11..11) against the
    //! real seams: wrong-kind (EIP-191 sign-message) detection, connectionId
    //! binding across every action field, the exchange-URL loopback guard, and the
    //! outcome/plain-reason branches.
    use super::*;
    use alloy::primitives::eip191_hash_message;
    use alloy::signers::{SignerSync, local::PrivateKeySigner};

    fn agent() -> PrivateKeySigner {
        format!("0x{}", "11".repeat(32)).parse().unwrap()
    }
    fn base() -> Pack {
        AccountAction::SetLeverage {
            asset: 0,
            cross: true,
            leverage: 5,
        }
        .to_pack()
        .unwrap()
    }
    fn sig_over(hash: alloy::primitives::B256, signer: &PrivateKeySigner) -> String {
        let s = signer.sign_hash_sync(&hash).unwrap();
        alloy::hex::encode(s.as_bytes())
    }

    // The EIP-712 agent signature recovers to the agent under recover(); a
    // sign-message (EIP-191) signature over the same digest text recovers to the
    // agent only under recovers_as_personal_sign: the wrong-kind card.
    #[test]
    fn a_sign_message_signature_is_detected_as_the_wrong_kind() {
        let agent = agent();
        let connection = connection_id(&base(), 1_700_000_000_000);

        // Correct: the wallet signs the typed-data hash.
        let good = sig_over(signing_hash(connection), &agent);
        assert_eq!(recover(&good, connection).unwrap(), agent.address());
        // The correct signature does NOT look like a personal_sign of the agent.
        assert!(recovers_as_personal_sign(&good, connection).is_none_or(|a| a != agent.address()));

        // Wrong kind: an Etherscan-style sign-message over the digest text.
        let text = format!("{:#x}", signing_hash(connection));
        let personal = sig_over(eip191_hash_message(text.as_bytes()), &agent);
        // recover() (the gate the tool uses to admit a signer) does NOT return
        // the agent for a personal_sign, so it can never be posted as valid.
        assert_ne!(recover(&personal, connection).unwrap(), agent.address());
        // but recovers_as_personal_sign() names it, so the card can say why the
        // sign-message signature was refused.
        assert_eq!(
            recovers_as_personal_sign(&personal, connection),
            Some(agent.address())
        );
    }

    // connectionId binds every field of the action, not just the nonce: a
    // presentation digest can never be reused for a different setting.
    #[test]
    fn connection_id_binds_every_action_field() {
        let n = 1_700_000_000_000u64;
        let c = |a: AccountAction| connection_id(&a.to_pack().unwrap(), n);
        let base = c(AccountAction::SetLeverage {
            asset: 0,
            cross: true,
            leverage: 5,
        });
        assert_ne!(
            base,
            c(AccountAction::SetLeverage {
                asset: 1,
                cross: true,
                leverage: 5
            }),
            "asset"
        );
        assert_ne!(
            base,
            c(AccountAction::SetLeverage {
                asset: 0,
                cross: false,
                leverage: 5
            }),
            "cross"
        );
        assert_ne!(
            base,
            c(AccountAction::SetLeverage {
                asset: 0,
                cross: true,
                leverage: 10
            }),
            "leverage"
        );
        // A different action TYPE (updateIsolatedMargin, not updateLeverage) differs.
        assert_ne!(
            base,
            c(AccountAction::AddIsolatedMargin {
                asset: 0,
                usdc: "50".into()
            }),
            "action type"
        );
        // Add vs remove margin differ only by the sign of the delta, yet the digest differs.
        assert_ne!(
            c(AccountAction::AddIsolatedMargin {
                asset: 0,
                usdc: "50".into()
            }),
            c(AccountAction::RemoveIsolatedMargin {
                asset: 0,
                usdc: "50".into()
            }),
            "margin direction"
        );
        // Note: SwitchToCross{5} intentionally equals SetLeverage{cross,5} -- the
        // digest reflects the on-chain action, not the UI label. Verify that identity.
        assert_eq!(
            base,
            c(AccountAction::SwitchToCross {
                asset: 0,
                leverage: 5
            })
        );
        // And the nonce still matters.
        assert_ne!(
            base,
            connection_id(
                &AccountAction::SetLeverage {
                    asset: 0,
                    cross: true,
                    leverage: 5
                }
                .to_pack()
                .unwrap(),
                n + 1
            ),
            "nonce"
        );
    }

    // A real agent signature made for one setting does not admit the agent for
    // a different setting or nonce: an action swap after signing is refused.
    #[test]
    fn a_signature_admits_the_agent_only_for_its_exact_action() {
        let agent = agent();
        let n = 1_700_000_000_000u64;
        let signed_for = connection_id(&base(), n);
        let sig = sig_over(signing_hash(signed_for), &agent);
        assert_eq!(recover(&sig, signed_for).unwrap(), agent.address());
        // Swap the leverage the owner thought they signed for.
        let swapped = connection_id(
            &AccountAction::SetLeverage {
                asset: 0,
                cross: true,
                leverage: 40,
            }
            .to_pack()
            .unwrap(),
            n,
        );
        assert_ne!(recover(&sig, swapped).unwrap(), agent.address());
        // Swap the nonce (replay to a different request).
        assert_ne!(
            recover(&sig, connection_id(&base(), n + 1)).unwrap(),
            agent.address()
        );
    }

    /// Release builds: with no loopback override, Hyperliquid's own Exchange and Info.
    #[cfg(not(feature = "acceptance-fixtures"))]
    #[test]
    fn a_release_build_defaults_to_hyperliquid() {
        assert_eq!(exchange_default(), "https://api.hyperliquid.xyz/exchange");
        assert_eq!(
            crate::reads::hypercore::info_default(),
            "https://api.hyperliquid.xyz/info"
        );
    }

    /// Test builds (acceptance-fixtures): never Hyperliquid's hosts. Without a loopback override the
    /// defaults are a closed port here, and a signed action is refused before anything is sent.
    #[cfg(feature = "acceptance-fixtures")]
    #[tokio::test]
    #[allow(clippy::await_holding_lock)] // the env lock must cover the whole send
    async fn a_test_build_never_reaches_hyperliquid() {
        assert!(!exchange_default().contains("hyperliquid"));
        assert!(!crate::reads::hypercore::info_default().contains("hyperliquid"));
        let _env = crate::reads::hypercore::INFO_URL_ENV
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let saved = std::env::var("ORBIT_HYPERLIQUID_EXCHANGE_URL").ok();
        unsafe { std::env::remove_var("ORBIT_HYPERLIQUID_EXCHANGE_URL") };
        assert_eq!(
            submit(&json!({"action": {}})).await.err().as_deref(),
            Some(FIXTURES_EXCHANGE_REFUSED)
        );
        unsafe { std::env::remove_var("ORBIT_HYPERLIQUID_INFO_URL") };
        assert!(!crate::reads::hypercore::info_url().contains("hyperliquid"));
        assert!(!crate::pipeline::core_perp::info_endpoint_for_tests().contains("hyperliquid"));
        // The wording reads (market names, quote token) too.
        assert!(
            !crate::writes::in_words::info_read()
                .0
                .contains("hyperliquid")
        );
        if let Some(v) = saved {
            unsafe { std::env::set_var("ORBIT_HYPERLIQUID_EXCHANGE_URL", v) };
        }
    }

    // The exchange URL is honoured only on loopback; a non-loopback host is
    // ignored and the default stands.
    #[test]
    fn exchange_url_is_loopback_only() {
        let saved = std::env::var("ORBIT_HYPERLIQUID_EXCHANGE_URL").ok();
        unsafe {
            std::env::set_var(
                "ORBIT_HYPERLIQUID_EXCHANGE_URL",
                "https://evil.example/exchange",
            );
        }
        assert_eq!(exchange_url(), exchange_default());
        unsafe {
            std::env::set_var("ORBIT_HYPERLIQUID_EXCHANGE_URL", "http://127.0.0.1:8080");
        }
        assert_eq!(exchange_url(), "http://127.0.0.1:8080");
        match saved {
            Some(v) => unsafe { std::env::set_var("ORBIT_HYPERLIQUID_EXCHANGE_URL", v) },
            None => unsafe { std::env::remove_var("ORBIT_HYPERLIQUID_EXCHANGE_URL") },
        }
    }

    // The host is parsed: a name that only starts like a loopback address is
    // another machine, and the real endpoint stands.
    /// Only a send that never left says nothing was sent. One whose answer was lost may have been
    /// carried out, and a second try would move margin twice.
    #[tokio::test]
    async fn a_lost_answer_is_never_reported_as_not_sent() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/exchange", listener.local_addr().unwrap());
        let taken = tokio::spawn(async move {
            use tokio::io::AsyncReadExt;
            // Reads the request, then closes without answering.
            let (mut s, _) = listener.accept().await.unwrap();
            let mut buf = [0u8; 4096];
            s.read(&mut buf).await.unwrap()
        });
        let lost = submit_to(&url, &json!({"action": "x"})).await.unwrap();
        assert!(taken.await.unwrap() > 0, "it was sent");
        assert_eq!(lost.status, "unreachable");
        // Nothing listens there any more: it never left.
        assert!(submit_to(&url, &json!({"action": "x"})).await.is_err());
    }

    #[test]
    fn exchange_url_override_needs_a_loopback_host_not_a_loopback_prefix() {
        for other in [
            "http://localhost.evil.example/exchange",
            "http://127.0.0.1.evil.example/exchange",
            "http://127.0.0.1@evil.example/exchange",
            "http://localhost:80@evil.example/exchange",
            "https://127.0.0.1:8080",
            "not a url",
        ] {
            assert_eq!(
                exchange_url_from(Some(other.into())),
                // The build's own default stands: the real Exchange, or in a test build the
                // closed local port.
                exchange_default(),
                "{other}"
            );
        }
        for local in [
            "http://127.0.0.1:8080",
            "http://127.0.0.1:8080/exchange",
            "http://localhost:8080",
            "http://[::1]:8080",
        ] {
            assert_eq!(exchange_url_from(Some(local.into())), local);
        }
        assert_eq!(exchange_url_from(None), exchange_default());
    }

    // The outcome/plain-reason branches the named-outcomes test does not cover.
    #[test]
    fn outcome_covers_the_remaining_reasons_and_transport_boundary() {
        // nonce clash -> "used from another app".
        let nonce = outcome_of(
            200,
            &json!({"status":"err","response":"Nonce 123 already used"}),
        );
        assert_eq!(nonce.status, "rejected");
        assert_eq!(
            nonce.reason.as_deref(),
            Some("This signer was used from another app just now.")
        );
        // insufficient margin.
        let margin = outcome_of(
            200,
            &json!({"status":"err","response":"Insufficient margin to place order"}),
        );
        assert_eq!(
            margin.reason.as_deref(),
            Some("Not enough margin to remove.")
        );
        // unknown text is passed through, truncated to 160 chars, never raw JSON.
        let long = "z".repeat(300);
        let unknown = outcome_of(200, &json!({"status":"err","response":long}));
        assert_eq!(unknown.status, "rejected");
        assert_eq!(unknown.reason.as_deref().map(str::len), Some(160));
        // a 5xx WITH a reason is still a transport failure, never "rejected".
        let five = outcome_of(
            503,
            &json!({"status":"err","response":"Leverage above max"}),
        );
        assert_eq!(five.status, "unreachable");
        // status "err" with a non-string response and no error field -> empty -> unreachable.
        let objresp = outcome_of(200, &json!({"status":"err","response":{"code":7}}));
        assert_eq!(objresp.status, "unreachable");
        assert!(objresp.reason.is_none());
    }

    // request_body carries the real signature split and the pinned envelope.
    #[test]
    fn request_body_carries_the_signature_split_and_null_vault() {
        let agent = agent();
        let n = 1_700_000_000_000u64;
        let connection = connection_id(&base(), n);
        let sig = sig_over(signing_hash(connection), &agent);
        let body = request_body(&base(), n, &sig).unwrap();
        assert_eq!(body["action"]["type"], "updateLeverage");
        assert_eq!(body["nonce"], n);
        assert_eq!(body["vaultAddress"], Value::Null);
        let r = body["signature"]["r"].as_str().unwrap();
        let s = body["signature"]["s"].as_str().unwrap();
        assert!(r.starts_with("0x") && r.len() == 66);
        assert!(s.starts_with("0x") && s.len() == 66);
        assert!(matches!(
            body["signature"]["v"].as_u64(),
            Some(27) | Some(28)
        ));
        // A malformed signature is refused, never packed into a body.
        assert!(request_body(&base(), n, "0xdead").is_err());
    }
}

/// The only order this module can pack is a reduce-only trigger whose side and
/// size come from a position, never from a caller.
#[cfg(test)]
mod protective_wire_tests {
    use super::*;
    use crate::packages::ProtectiveKind;

    fn long(size: &str) -> PositionToGuard {
        PositionToGuard::from_signed_size(159, size, 2).expect("a long")
    }
    fn short(size: &str) -> PositionToGuard {
        PositionToGuard::from_signed_size(159, size, 2).expect("a short")
    }
    fn field<'a>(pack: &'a Pack, key: &str) -> &'a Pack {
        let Pack::Map(fields) = pack else {
            panic!("not a map")
        };
        &fields
            .iter()
            .find(|(k, _)| k == key)
            .unwrap_or_else(|| panic!("no {key}"))
            .1
    }

    #[test]
    fn msgpack_arrays_follow_the_spec() {
        assert_eq!(pack(&Pack::Array(vec![])), [0x90]);
        assert_eq!(
            pack(&Pack::Array(vec![Pack::UInt(1), Pack::Bool(true)])),
            [0x92, 0x01, 0xc3]
        );
        let sixteen = Pack::Array((0..16).map(Pack::UInt).collect());
        let bytes = pack(&sixteen);
        assert_eq!(&bytes[..3], &[0xdc, 0x00, 0x10]);
        assert_eq!(bytes.len(), 3 + 16);
        assert_eq!(Pack::Array(vec![Pack::UInt(1)]).to_json(), json!([1]));
    }

    #[test]
    fn wire_decimals_are_canonical_and_exact() {
        for (input, wire) in [
            ("38", "38"),
            ("38.00", "38"),
            ("0.4100", "0.41"),
            ("2.5", "2.5"),
            ("0.00000001", "0.00000001"),
            ("1234.5", "1234.5"),
        ] {
            assert_eq!(WireDecimal::parse(input).unwrap().as_str(), wire, "{input}");
        }
        for bad in [
            "",
            "-1",
            "+1",
            "1e3",
            "0",
            "0.000",
            "1.",
            ".5",
            "1.123456789",
            "NaN",
            " 1",
            "1,5",
            &"9".repeat(40),
        ] {
            assert!(WireDecimal::parse(bad).is_err(), "{bad:?} must be refused");
        }
    }

    /// Side and size come from the position read: a long is guarded by a
    /// SELL of its whole size, a short by a BUY. There is no other input.
    #[test]
    fn side_and_size_come_from_the_position_only() {
        let l = long("2.5");
        assert!(l.is_long());
        assert_eq!(l.size().as_str(), "2.5");
        let s = short("-2.5");
        assert!(!s.is_long());
        assert_eq!(s.size().as_str(), "2.5");
        // A flat position cannot be guarded.
        assert!(PositionToGuard::from_signed_size(159, "0", 2).is_err());
        assert!(PositionToGuard::from_signed_size(159, "-0.0", 2).is_err());
        assert!(PositionToGuard::from_signed_size(159, "abc", 2).is_err());

        let sl = ProtectiveOrder::guarding(
            &l,
            ProtectiveKind::StopLoss,
            WireDecimal::parse("38").unwrap(),
            None,
        )
        .unwrap();
        let packed = sl.to_pack();
        assert_eq!(
            field(&packed, "b"),
            &Pack::Bool(false),
            "a long's stop SELLS"
        );
        assert_eq!(field(&packed, "s"), &Pack::Str("2.5".into()));
        let sl = ProtectiveOrder::guarding(
            &s,
            ProtectiveKind::StopLoss,
            WireDecimal::parse("52").unwrap(),
            None,
        )
        .unwrap();
        assert_eq!(
            field(&sl.to_pack(), "b"),
            &Pack::Bool(true),
            "a short's stop BUYS"
        );
    }

    /// Layer 1 of 3: the packer cannot write anything but `r: true` and a
    /// `trigger`. There is no field to set false.
    #[test]
    fn every_packed_protective_order_is_reduce_only_with_a_trigger() {
        for position in [long("2.5"), short("-0.31")] {
            for kind in [ProtectiveKind::StopLoss, ProtectiveKind::TakeProfit] {
                for slippage in [None, Some(500u32)] {
                    let order = ProtectiveOrder::guarding(
                        &position,
                        kind,
                        WireDecimal::parse("40").unwrap(),
                        slippage,
                    )
                    .unwrap();
                    let p = order.to_pack();
                    let Pack::Map(fields) = &p else { panic!() };
                    let keys: Vec<&str> = fields.iter().map(|(k, _)| k.as_str()).collect();
                    assert_eq!(
                        keys,
                        ["a", "b", "p", "s", "r", "t"],
                        "the SDK's field order"
                    );
                    assert_eq!(field(&p, "r"), &Pack::Bool(true));
                    let trigger = field(field(&p, "t"), "trigger");
                    let Pack::Map(t) = trigger else { panic!() };
                    let tkeys: Vec<&str> = t.iter().map(|(k, _)| k.as_str()).collect();
                    assert_eq!(tkeys, ["isMarket", "triggerPx", "tpsl"]);
                    assert_eq!(field(trigger, "tpsl"), &Pack::Str(kind.wire().into()));
                    assert_eq!(field(trigger, "triggerPx"), &Pack::Str("40".into()));
                    // Only a stop-loss exits at market; a take-profit stays a limit
                    // at its trigger whatever the package says.
                    let market = slippage.is_some() && kind == ProtectiveKind::StopLoss;
                    assert_eq!(field(trigger, "isMarket"), &Pack::Bool(market));
                }
            }
        }
    }

    /// Prices in the words group thousands like every other Orbit sentence, and
    /// keep every digit the exchange will use.
    #[test]
    fn dollars_group_thousands_and_keep_every_digit() {
        let d = |s: &str| WireDecimal::parse(s).unwrap().dollars();
        assert_eq!(d("79450"), "$79,450.00");
        assert_eq!(d("84350.5"), "$84,350.50");
        assert_eq!(d("1234567.25"), "$1,234,567.25");
        assert_eq!(d("100000"), "$100,000.00");
        assert_eq!(d("999"), "$999.00");
        assert_eq!(d("38"), "$38.00");
        assert_eq!(d("0.41234"), "$0.41234");
    }

    /// With the curator's allowance only the stop-loss exits at market; the
    /// take-profit stays a limit at its own trigger.
    #[test]
    fn only_the_stop_loss_uses_the_curators_market_allowance() {
        let trigger = || WireDecimal::parse("40").unwrap();
        let sl =
            ProtectiveOrder::guarding(&long("2.5"), ProtectiveKind::StopLoss, trigger(), Some(500))
                .unwrap();
        assert!(sl.worst_price().is_some(), "a stop-loss exits at market");
        let tp = ProtectiveOrder::guarding(
            &long("2.5"),
            ProtectiveKind::TakeProfit,
            trigger(),
            Some(500),
        )
        .unwrap();
        assert_eq!(tp.worst_price(), None, "a take-profit stays a limit");
        let sl = ProtectiveOrder::guarding(&long("2.5"), ProtectiveKind::StopLoss, trigger(), None)
            .unwrap();
        assert_eq!(
            sl.worst_price(),
            None,
            "no allowance: a limit at the trigger"
        );
    }

    /// Without the curator's allowance the stop is a limit at the user's trigger
    /// price. With it, the worst price is the allowance, rounded toward the
    /// trigger so it is never worse than the curator's bound.
    #[test]
    fn the_worst_price_is_the_curators_or_the_trigger_itself() {
        let l = long("2.5");
        let at_trigger = ProtectiveOrder::guarding(
            &l,
            ProtectiveKind::StopLoss,
            WireDecimal::parse("38").unwrap(),
            None,
        )
        .unwrap();
        assert_eq!(field(&at_trigger.to_pack(), "p"), &Pack::Str("38".into()));
        assert!(at_trigger.worst_price().is_none());
        // 5% under 38 for a sell: 36.1.
        let market = ProtectiveOrder::guarding(
            &l,
            ProtectiveKind::StopLoss,
            WireDecimal::parse("38").unwrap(),
            Some(500),
        )
        .unwrap();
        assert_eq!(field(&market.to_pack(), "p"), &Pack::Str("36.1".into()));
        assert_eq!(market.worst_price().unwrap().as_str(), "36.1");
        // 5% over 52 for a buy (a short's stop): 54.6.
        let s = short("-1");
        let up = ProtectiveOrder::guarding(
            &s,
            ProtectiveKind::StopLoss,
            WireDecimal::parse("52").unwrap(),
            Some(500),
        )
        .unwrap();
        assert_eq!(field(&up.to_pack(), "p"), &Pack::Str("54.6".into()));
        // Rounded TOWARD the trigger: 1% under 33.333 is 32.99967; five
        // significant figures and szDecimals 2 (4 decimals) give 33.000, not 32.999.
        let odd = ProtectiveOrder::guarding(
            &l,
            ProtectiveKind::StopLoss,
            WireDecimal::parse("33.333").unwrap(),
            Some(100),
        )
        .unwrap();
        assert_eq!(odd.worst_price().unwrap().as_str(), "33");
        // A buy rounds DOWN toward its trigger.
        let odd_up = ProtectiveOrder::guarding(
            &s,
            ProtectiveKind::StopLoss,
            WireDecimal::parse("33.333").unwrap(),
            Some(100),
        )
        .unwrap();
        assert_eq!(odd_up.worst_price().unwrap().as_str(), "33.666");
    }

    /// A trigger price off the exchange's grid is refused in plain words, never
    /// silently rounded.
    #[test]
    fn an_off_grid_trigger_price_is_refused_not_rounded() {
        let l = long("2.5");
        // szDecimals 2 → at most 4 decimals; and at most 5 significant figures.
        let why = ProtectiveOrder::guarding(
            &l,
            ProtectiveKind::StopLoss,
            WireDecimal::parse("38.123456").unwrap(),
            None,
        )
        .unwrap_err();
        assert!(why.contains("Hyperliquid"), "{why}");
        assert!(
            ProtectiveOrder::guarding(
                &l,
                ProtectiveKind::StopLoss,
                WireDecimal::parse("38.123").unwrap(),
                None
            )
            .is_ok()
        );
        assert!(
            ProtectiveOrder::guarding(
                &l,
                ProtectiveKind::StopLoss,
                WireDecimal::parse("38.1234").unwrap(),
                None
            )
            .is_err(),
            "six significant figures"
        );
        // Whole numbers are always on the grid.
        assert!(
            ProtectiveOrder::guarding(
                &l,
                ProtectiveKind::StopLoss,
                WireDecimal::parse("123456").unwrap(),
                None
            )
            .is_ok()
        );
    }

    #[test]
    fn the_order_action_and_cancel_action_pack_in_the_sdks_shape() {
        let l = long("2.5");
        let sl = ProtectiveOrder::guarding(
            &l,
            ProtectiveKind::StopLoss,
            WireDecimal::parse("38").unwrap(),
            None,
        )
        .unwrap();
        let tp = ProtectiveOrder::guarding(
            &l,
            ProtectiveKind::TakeProfit,
            WireDecimal::parse("52").unwrap(),
            None,
        )
        .unwrap();
        let place = ProtectiveAction::Place {
            orders: vec![sl, tp],
            grouping: ProtectiveGrouping::PositionTpsl,
        }
        .to_pack()
        .unwrap();
        let Pack::Map(top) = &place else { panic!() };
        assert_eq!(
            top.iter().map(|(k, _)| k.as_str()).collect::<Vec<_>>(),
            ["type", "orders", "grouping"]
        );
        assert_eq!(field(&place, "type"), &Pack::Str("order".into()));
        assert_eq!(field(&place, "grouping"), &Pack::Str("positionTpsl".into()));
        let Pack::Array(orders) = field(&place, "orders") else {
            panic!()
        };
        assert_eq!(orders.len(), 2);
        // Exact bytes of the stop-loss order wire, by the msgpack spec:
        // {a:159, b:false, p:"38", s:"2.5", r:true, t:{trigger:{isMarket:false, triggerPx:"38", tpsl:"sl"}}}
        assert_eq!(
            alloy::hex::encode(pack(&orders[0])),
            concat!(
                "86",
                "a161",
                "cc9f",
                "a162",
                "c2",
                "a170",
                "a23338",
                "a173",
                "a3322e35",
                "a172",
                "c3",
                "a174",
                "81",
                "a774726967676572",
                "83",
                "a869734d61726b6574",
                "c2",
                "a9747269676765725078",
                "a23338",
                "a47470736c",
                "a2736c"
            )
        );
        let cancel = ProtectiveAction::Cancel {
            cancels: vec![CancelProtective {
                asset: 159,
                oid: 77,
            }],
        }
        .to_pack()
        .unwrap();
        assert_eq!(field(&cancel, "type"), &Pack::Str("cancel".into()));
        let Pack::Array(c) = field(&cancel, "cancels") else {
            panic!()
        };
        assert_eq!(
            c[0],
            Pack::Map(vec![
                ("a".into(), Pack::UInt(159)),
                ("o".into(), Pack::UInt(77))
            ])
        );
        // Empty lists are not actions.
        assert!(
            ProtectiveAction::Place {
                orders: vec![],
                grouping: ProtectiveGrouping::Na
            }
            .to_pack()
            .is_err()
        );
        assert!(
            ProtectiveAction::Cancel { cancels: vec![] }
                .to_pack()
                .is_err()
        );
        assert_eq!(
            ProtectiveGrouping::from_declared("na"),
            Some(ProtectiveGrouping::Na)
        );
        assert_eq!(ProtectiveGrouping::from_declared("normalTpsl"), None);
    }
}
