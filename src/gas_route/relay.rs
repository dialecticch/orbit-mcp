//! The Relay API client, the one protocol-specific integration in Orbit. It
//! trusts only curator-signed data (`packages::gas_routes`) and checks every
//! answer against the request Orbit built itself before anything is signed.
//!
//! Paths read from a quote (anything missing or renamed is refused as
//! [`CHANGED`], never guessed):
//! - `steps[]`: exactly one, `kind == "transaction"`, its `requestId` (used
//!   only to ask for status) and exactly one `items[].data` with `from`,
//!   `to`, `chainId`, `value`, `data`;
//! - `details.recipient`, `details.currencyIn.{amount, currency.{chainId,
//!   address}}`, `details.currencyOut.{amount, currency.{chainId, address}}`;
//! - `protocol.v2.orderId` and `protocol.v2.paymentDetails.{depository,
//!   currency, amount}`.
//!
//! The deposit calldata is `selector ‖ depositor word ‖ orderId` (68 bytes):
//! the depositor must be Orbit's own paying wallet (refunds come back to it)
//! and the order id must be the quote's. The status path reads `status`.
use alloy::primitives::{Address, B256, Bytes, U256};
use alloy::sol_types::SolCall;
use serde_json::{Value, json};

alloy::sol! {
    /// The Relay depository's native deposit: the only function Orbit calls
    /// on a signed Relay contract. A curator rotating to another ABI fails
    /// closed here until Orbit learns it.
    function depositNative(address depositor, bytes32 id);
}

const MAX_BODY: usize = 256 * 1024;
const TIMEOUT: std::time::Duration = std::time::Duration::from_secs(10);
/// A field Orbit depends on is missing or has another shape.
pub const CHANGED: &str = "Relay's answer changed; nothing was sent";
/// Relay's "too many requests" for a price, in the words the owner and the agent read (Relay's name
/// and the HTTP status are in the log). It doesn't say whether anything was sent: a run of the
/// spending plan may have sent another network's gas before.
pub const BUSY: &str =
    "Orbit couldn't get a price for moving this gas right now. Try again in a minute.";

/// What Orbit asks Relay for: exactly `amount_out` of native gas delivered
/// to `recipient` on the destination, paid by `user` on the origin, any
/// refund back to `user` on the origin.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QuoteRequest {
    pub user: Address,
    pub recipient: Address,
    pub origin_chain_id: u64,
    pub destination_chain_id: u64,
    pub amount_out: U256,
}

impl QuoteRequest {
    pub fn body(&self) -> Value {
        json!({
            "user": self.user,
            "recipient": self.recipient,
            "originChainId": self.origin_chain_id,
            "destinationChainId": self.destination_chain_id,
            "originCurrency": Address::ZERO,
            "destinationCurrency": Address::ZERO,
            "amount": self.amount_out.to_string(),
            "tradeType": "EXACT_OUTPUT",
            "refundTo": self.user,
        })
    }
}

/// A Relay answer that matches Orbit's own request field by field. Not "safe to
/// sign" on its own: `value` has no cap here, so the caller must refuse a
/// `value` above its gas cap before signing. The deposit calldata commits only
/// to `(depositor, order id)`; the recipient and delivered amount bind through
/// Relay's off-chain order, which is why the caller keeps every route to a
/// wallet's own gas floor.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct VerifiedQuote {
    /// Relay's request id: the key for status reads only.
    pub request_id: B256,
    /// The order id the deposit calldata carries.
    pub order_id: B256,
    pub to: Address,
    pub data: Bytes,
    pub value: U256,
    pub amount_out: U256,
    /// Relay's own fee inside `value` (`fees.relayer`), when the quote states it
    /// in the native gas of the source network. Used only to size a spending-plan
    /// line's headroom, never to accept a quote.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub relayer_fee: Option<U256>,
}

fn field<'a>(v: &'a Value, path: &[&str]) -> Result<&'a Value, String> {
    path.iter()
        .try_fold(v, |at, key| at.get(*key))
        .filter(|v| !v.is_null())
        .ok_or_else(|| CHANGED.to_string())
}

fn address(v: &Value, path: &[&str]) -> Result<Address, String> {
    field(v, path)?
        .as_str()
        .and_then(|s| s.parse().ok())
        .ok_or_else(|| CHANGED.to_string())
}

fn word(v: &Value, path: &[&str]) -> Result<B256, String> {
    field(v, path)?
        .as_str()
        .and_then(|s| s.parse().ok())
        .ok_or_else(|| CHANGED.to_string())
}

fn amount(v: &Value, path: &[&str]) -> Result<U256, String> {
    field(v, path)?
        .as_str()
        .and_then(|s| s.parse().ok())
        .ok_or_else(|| CHANGED.to_string())
}

fn chain(v: &Value, path: &[&str]) -> Result<u64, String> {
    field(v, path)?.as_u64().ok_or_else(|| CHANGED.to_string())
}

/// The deposit calldata shape `verify_quote` accepts, re-checked on saved
/// bytes before any rebroadcast: Relay's native deposit, crediting `user`,
/// carrying `order_id`, nothing more.
pub fn deposit_binds(data: &[u8], user: Address, order_id: B256) -> bool {
    data.len() == 4 + 32 + 32
        && data[..4] == depositNativeCall::SELECTOR
        && data[4..36] == *B256::left_padding_from(user.as_slice()).as_slice()
        && data[36..68] == *order_id.as_slice()
}

/// The recipient, networks and amounts are checked against Relay's `details`
/// summary and the deposit calldata, not against `protocol.v2.orderData`: the
/// API writes both and the order is not bindable locally. The gas-floor cap
/// bounds what an inconsistent answer can cost.
///
/// `origin_contracts` must be the signed list for the ORIGIN chain only
/// (`RelayRoutes::contracts(origin_chain_id)`), never a union across chains.
pub fn verify_quote(
    body: &Value,
    req: &QuoteRequest,
    origin_contracts: &[Address],
) -> Result<VerifiedQuote, String> {
    let steps = field(body, &["steps"])?
        .as_array()
        .ok_or_else(|| CHANGED.to_string())?;
    let [step] = steps.as_slice() else {
        return Err(format!(
            "Relay asked for {} steps; Orbit sends exactly one",
            steps.len()
        ));
    };
    if field(step, &["kind"])? != "transaction" {
        return Err("Relay's step is not a transaction".into());
    }
    let request_id = word(step, &["requestId"])?;
    let items = field(step, &["items"])?
        .as_array()
        .ok_or_else(|| CHANGED.to_string())?;
    let [item] = items.as_slice() else {
        return Err("Relay asked for more than one transaction".into());
    };
    let data = field(item, &["data"])?;
    let to = address(data, &["to"])?;
    let from = address(data, &["from"])?;
    let source = chain(data, &["chainId"])?;
    let value = amount(data, &["value"])?;
    let calldata: Bytes = field(data, &["data"])?
        .as_str()
        .and_then(|s| s.parse().ok())
        .ok_or_else(|| CHANGED.to_string())?;
    let details = field(body, &["details"])?;
    let recipient = address(details, &["recipient"])?;
    let in_amount = amount(details, &["currencyIn", "amount"])?;
    let in_chain = chain(details, &["currencyIn", "currency", "chainId"])?;
    let in_token = address(details, &["currencyIn", "currency", "address"])?;
    let amount_out = amount(details, &["currencyOut", "amount"])?;
    let out_chain = chain(details, &["currencyOut", "currency", "chainId"])?;
    let out_token = address(details, &["currencyOut", "currency", "address"])?;
    let v2 = field(body, &["protocol", "v2"])?;
    let order_id = word(v2, &["orderId"])?;
    let depository = address(v2, &["paymentDetails", "depository"])?;
    let deposit_token = address(v2, &["paymentDetails", "currency"])?;
    let deposit_amount = amount(v2, &["paymentDetails", "amount"])?;

    if !origin_contracts.contains(&to) {
        return Err(
            "Relay's transaction calls a contract the signed Gas Top Up package doesn't list"
                .into(),
        );
    }
    if depository != to {
        return Err("Relay's deposit contract and transaction target differ".into());
    }
    if source != req.origin_chain_id {
        return Err("Relay's transaction is for another network".into());
    }
    if from != req.user {
        return Err("Relay's transaction is for another sender".into());
    }
    // selector ‖ depositor word ‖ order id, and nothing else.
    if calldata.len() != 4 + 32 + 32 {
        return Err("Relay's deposit isn't the expected shape".into());
    }
    if calldata[..4] != depositNativeCall::SELECTOR {
        return Err("Relay's transaction calls another function than a deposit".into());
    }
    if calldata[4..36] != *B256::left_padding_from(req.user.as_slice()).as_slice() {
        return Err("Relay's deposit would credit another wallet".into());
    }
    if calldata[36..68] != *order_id.as_slice() {
        return Err("Relay's transaction doesn't carry its own order id".into());
    }
    if recipient != req.recipient {
        return Err("Relay's answer delivers to another wallet".into());
    }
    if in_chain != req.origin_chain_id || out_chain != req.destination_chain_id {
        return Err("Relay's answer is for other networks".into());
    }
    if in_token != Address::ZERO || out_token != Address::ZERO || deposit_token != Address::ZERO {
        return Err("Relay's answer isn't native gas on both sides".into());
    }
    if in_amount != value || deposit_amount != value {
        return Err("Relay's amount and transaction value differ".into());
    }
    if amount_out < req.amount_out {
        return Err("Relay would deliver less than requested".into());
    }
    // The part of `value` that is Relay's fee, when stated in the source
    // network's native gas and within the value.
    let relayer_fee = body
        .get("fees")
        .and_then(|f| f.get("relayer"))
        .filter(|r| {
            chain(r, &["currency", "chainId"]).ok() == Some(req.origin_chain_id)
                && address(r, &["currency", "address"]).ok() == Some(Address::ZERO)
        })
        .and_then(|r| amount(r, &["amount"]).ok())
        .filter(|f| *f <= value);
    Ok(VerifiedQuote {
        request_id,
        order_id,
        to,
        data: calldata,
        value,
        amount_out,
        relayer_fee,
    })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Delivery {
    Pending,
    /// Relay waits for the deposit. On its way like `Pending`, but no sign that
    /// Relay is working on it: an address that doesn't know the request may
    /// answer the same.
    #[serde(rename = "pending")]
    Waiting,
    Delivered,
    Refunded,
    /// Relay says it failed. Not the end: Relay can still try again or refund it.
    Failed,
    /// It failed, and so did the refund: Relay does nothing more on its own.
    FailedForGood,
    Unknown,
}

/// Relay's own word for the request. Only `success` is "delivered".
/// [`delivery`] for OUR deposit: when Relay names the deposit transaction(s)
/// it saw (`inTxHashes`), `deposit` must be among them, or the word may be
/// about another deposit and counts as `Unknown`. Hex case is ignored.
pub fn delivery_for(body: &Value, deposit: alloy::primitives::B256) -> Delivery {
    if let Some(seen) = body["inTxHashes"].as_array().filter(|a| !a.is_empty()) {
        let ours = format!("{deposit:#x}");
        if !seen
            .iter()
            .filter_map(Value::as_str)
            .any(|h| h.eq_ignore_ascii_case(&ours))
        {
            return Delivery::Unknown;
        }
    }
    delivery(body)
}

pub fn delivery(body: &Value) -> Delivery {
    match body["status"].as_str() {
        Some("success") => Delivery::Delivered,
        Some("refund" | "refunded") => Delivery::Refunded,
        Some("failure" | "failed") if refund_failed(body) => Delivery::FailedForGood,
        Some("failure" | "failed") => Delivery::Failed,
        Some("waiting") => Delivery::Waiting,
        Some("pending" | "depositing" | "delayed" | "submitted") => Delivery::Pending,
        _ => Delivery::Unknown,
    }
}

/// Relay names why it couldn't refund. It writes "N/A" or `null` when no refund failed; anything
/// that isn't words says nothing. The reason itself is never shown.
fn refund_failed(body: &Value) -> bool {
    body["refundFailReason"]
        .as_str()
        .map(str::trim)
        .is_some_and(|why| !why.is_empty() && !why.eq_ignore_ascii_case("n/a"))
}

/// A test build (acceptance-fixtures, or unit tests) may reach a plain-http loopback stand-in; any
/// other address, and every address in a release build, is https only (as the Core Info read,
/// `core_perp::info_https_only`).
fn client(api_base: &str) -> Result<reqwest::Client, String> {
    reqwest::Client::builder()
        .timeout(TIMEOUT)
        .redirect(reqwest::redirect::Policy::none())
        .https_only(crate::pipeline::core_perp::info_https_only(
            api_base,
            cfg!(any(test, feature = "acceptance-fixtures")),
        ))
        .build()
        .map_err(|_| "Relay client unavailable".into())
}

async fn read_json(response: reqwest::Response) -> Result<Value, String> {
    let status = response.status();
    if !status.is_success() {
        return Err(format!("Relay answered HTTP {}", status.as_u16()));
    }
    if response
        .content_length()
        .is_some_and(|n| n > MAX_BODY as u64)
    {
        return Err("Relay's answer is too large".into());
    }
    // Streamed, so a body without a length never buffers past the cap.
    let mut response = response;
    let mut bytes = Vec::new();
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|_| "Relay's answer was interrupted".to_string())?
    {
        if bytes.len() + chunk.len() > MAX_BODY {
            return Err("Relay's answer is too large".into());
        }
        bytes.extend_from_slice(&chunk);
    }
    serde_json::from_slice(&bytes).map_err(|_| "Relay's answer is malformed".into())
}

pub async fn quote(api_base: &str, req: &QuoteRequest) -> Result<Value, String> {
    let url = format!("{}/quote", api_base.trim_end_matches('/'));
    let response = client(api_base)?
        .post(url)
        .json(&req.body())
        .send()
        .await
        .map_err(|_| "Relay is unreachable right now".to_string())?;
    note_refusal(api_base, req, &response);
    if response.status() == reqwest::StatusCode::TOO_MANY_REQUESTS {
        return Err(BUSY.into());
    }
    read_json(response).await
}

/// Log a refused price request with its reason, and have the reads that only inform stay away
/// after "too many requests".
fn note_refusal(api_base: &str, req: &QuoteRequest, response: &reqwest::Response) {
    let status = response.status();
    if status.is_success() {
        return;
    }
    let named = response
        .headers()
        .get(reqwest::header::RETRY_AFTER)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.trim().parse().ok())
        .map(std::time::Duration::from_secs);
    let away = (status == reqwest::StatusCode::TOO_MANY_REQUESTS)
        .then(|| super::relay_pace::note_refused(api_base, named));
    tracing::warn!(
        status = status.as_u16(),
        from_chain = req.origin_chain_id,
        to_chain = req.destination_chain_id,
        named_wait_s = named.map(|d| d.as_secs()),
        shown_prices_pause_s = away.map(|d| d.as_secs()),
        "Relay refused a price request"
    );
}

pub async fn status(api_base: &str, request_id: B256) -> Result<Value, String> {
    let url = format!(
        "{}/intents/status/v2?requestId={request_id:#x}",
        api_base.trim_end_matches('/')
    );
    let response = client(api_base)?
        .get(url)
        .send()
        .await
        .map_err(|_| "Relay is unreachable right now".to_string())?;
    read_json(response).await
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Relay's word counts for our deposit only: when Relay names the deposit
    /// transaction(s) it saw, ours must be among them, else the word is Unknown.
    #[test]
    fn relays_word_counts_only_for_our_deposit() {
        let ours = alloy::primitives::B256::repeat_byte(0xab);
        let other = alloy::primitives::B256::repeat_byte(0xcd);
        let body = |hashes: serde_json::Value| serde_json::json!({"status": "success", "inTxHashes": hashes});
        assert_eq!(
            delivery_for(&body(serde_json::json!([ours])), ours),
            Delivery::Delivered
        );
        assert_eq!(
            delivery_for(
                &body(serde_json::json!([format!("{ours:#x}")
                    .to_uppercase()
                    .replace("0X", "0x")])),
                ours
            ),
            Delivery::Delivered,
            "hex case does not matter"
        );
        assert_eq!(
            delivery_for(&body(serde_json::json!([other])), ours),
            Delivery::Unknown
        );
        assert_eq!(
            delivery_for(&serde_json::json!({"status": "success"}), ours),
            Delivery::Delivered,
            "Relay names no deposit: its word stands"
        );
        assert_eq!(
            delivery_for(
                &serde_json::json!({"status": "refund", "inTxHashes": [other]}),
                ours
            ),
            Delivery::Unknown
        );
    }
    use serde_json::json;

    const USER: Address = Address::repeat_byte(0x0a);
    const DEPOSIT: Address = Address::repeat_byte(0x11);
    const REQUEST_ID: B256 = B256::repeat_byte(0x77);
    const ORDER_ID: B256 = B256::repeat_byte(0x66);

    fn request() -> QuoteRequest {
        QuoteRequest {
            user: USER,
            recipient: USER,
            origin_chain_id: 8453,
            destination_chain_id: 999,
            amount_out: U256::from(5_000u64),
        }
    }

    /// Deposit calldata as Relay builds it: selector, depositor word, order id.
    fn calldata(depositor: Address, order_id: B256) -> String {
        let mut out = vec![0x49, 0x29, 0x0c, 0x1c];
        out.extend_from_slice(B256::left_padding_from(depositor.as_slice()).as_slice());
        out.extend_from_slice(order_id.as_slice());
        format!("0x{}", alloy::primitives::hex::encode(out))
    }

    /// The live quote shape, with every address and id replaced by a placeholder.
    fn answer() -> Value {
        json!({
            "requestId": REQUEST_ID,
            "steps": [{
                "id": "deposit",
                "action": "Confirm transaction in your wallet",
                "description": "Depositing funds to the relayer to execute the swap for HYPE",
                "kind": "transaction",
                "requestId": REQUEST_ID,
                "depositAddress": "",
                "items": [{
                    "status": "incomplete",
                    "data": {
                        "from": USER, "to": DEPOSIT, "chainId": 8453, "value": "1234",
                        "data": calldata(USER, ORDER_ID),
                        "gas": "32399", "maxFeePerGas": "7000000", "maxPriorityFeePerGas": "1000000"
                    },
                    "check": {"endpoint": format!("/intents/status?requestId={REQUEST_ID:#x}"), "method": "GET"}
                }]
            }],
            "fees": {},
            "details": {
                "operation": "swap",
                "sender": USER,
                "recipient": USER,
                "currencyIn": {"amount": "1234", "currency": {"chainId": 8453, "address": Address::ZERO}},
                "currencyOut": {"amount": "5000", "currency": {"chainId": 999, "address": Address::ZERO}}
            },
            "protocol": {"v2": {
                "orderId": ORDER_ID,
                "hubType": "onchain",
                "orderData": {"version": "v1", "solver": Address::repeat_byte(0x33)},
                "paymentDetails": {"chainId": "base", "depository": DEPOSIT, "currency": Address::ZERO, "amount": "1234"}
            }}
        })
    }

    #[test]
    fn relays_own_fee_is_read_only_in_the_source_networks_gas() {
        // Sizes a plan line's headroom only.
        assert_eq!(
            verify_quote(&answer(), &request(), &[DEPOSIT])
                .unwrap()
                .relayer_fee,
            None
        );
        let mut a = answer();
        a["fees"] = json!({"relayer": {"amount": "200",
            "currency": {"chainId": 8453, "address": Address::ZERO}}});
        let q = verify_quote(&a, &request(), &[DEPOSIT]).unwrap();
        assert_eq!(q.relayer_fee, Some(U256::from(200u64)));
        // Another network's currency, a token, or more than the value: none.
        for bad in [
            json!({"amount": "200", "currency": {"chainId": 999, "address": Address::ZERO}}),
            json!({"amount": "200", "currency": {"chainId": 8453, "address": Address::repeat_byte(1)}}),
            json!({"amount": "1235", "currency": {"chainId": 8453, "address": Address::ZERO}}),
        ] {
            a["fees"] = json!({"relayer": bad});
            assert_eq!(
                verify_quote(&a, &request(), &[DEPOSIT])
                    .unwrap()
                    .relayer_fee,
                None
            );
        }
    }

    #[test]
    fn a_matching_relay_answer_is_accepted_as_quoted() {
        let q = verify_quote(&answer(), &request(), &[DEPOSIT]).unwrap();
        assert_eq!(q.to, DEPOSIT);
        assert_eq!(q.value, U256::from(1234u64));
        assert_eq!(q.amount_out, U256::from(5000u64));
        assert_eq!(q.request_id, REQUEST_ID, "the status key");
        assert_eq!(q.order_id, ORDER_ID);
        let body = request().body();
        assert_eq!(body["tradeType"], "EXACT_OUTPUT");
        assert_eq!(body["refundTo"], json!(USER));
        assert_eq!(body["amount"], "5000");
    }

    #[test]
    fn every_mismatch_in_a_relay_answer_is_refused() {
        type Mutate = Box<dyn Fn(&mut Value)>;
        let cases: Vec<(&str, Mutate)> = vec![
            (
                "unlisted contract",
                Box::new(|v| {
                    v["steps"][0]["items"][0]["data"]["to"] = json!(Address::repeat_byte(0x99));
                    v["protocol"]["v2"]["paymentDetails"]["depository"] =
                        json!(Address::repeat_byte(0x99));
                }),
            ),
            (
                "depository is not the target",
                Box::new(|v| {
                    v["protocol"]["v2"]["paymentDetails"]["depository"] =
                        json!(Address::repeat_byte(0x99))
                }),
            ),
            (
                "other source chain",
                Box::new(|v| v["steps"][0]["items"][0]["data"]["chainId"] = json!(1)),
            ),
            (
                "other sender",
                Box::new(|v| {
                    v["steps"][0]["items"][0]["data"]["from"] = json!(Address::repeat_byte(0x99))
                }),
            ),
            (
                "other recipient",
                Box::new(|v| v["details"]["recipient"] = json!(Address::repeat_byte(0x99))),
            ),
            (
                "other destination",
                Box::new(|v| v["details"]["currencyOut"]["currency"]["chainId"] = json!(10)),
            ),
            (
                "not native out",
                Box::new(|v| {
                    v["details"]["currencyOut"]["currency"]["address"] =
                        json!(Address::repeat_byte(0x99))
                }),
            ),
            (
                "not native in",
                Box::new(|v| {
                    v["details"]["currencyIn"]["currency"]["address"] =
                        json!(Address::repeat_byte(0x99))
                }),
            ),
            (
                "deposit not native",
                Box::new(|v| {
                    v["protocol"]["v2"]["paymentDetails"]["currency"] =
                        json!(Address::repeat_byte(0x99))
                }),
            ),
            (
                "value differs",
                Box::new(|v| v["details"]["currencyIn"]["amount"] = json!("9999")),
            ),
            (
                "deposit amount differs",
                Box::new(|v| v["protocol"]["v2"]["paymentDetails"]["amount"] = json!("9999")),
            ),
            (
                "delivers less",
                Box::new(|v| v["details"]["currencyOut"]["amount"] = json!("4999")),
            ),
            (
                "order id not in calldata",
                Box::new(|v| {
                    v["steps"][0]["items"][0]["data"]["data"] =
                        json!(calldata(USER, B256::repeat_byte(0x99)))
                }),
            ),
            (
                "order id elsewhere",
                Box::new(|v| v["protocol"]["v2"]["orderId"] = json!(REQUEST_ID)),
            ),
            (
                "other depositor",
                Box::new(|v| {
                    v["steps"][0]["items"][0]["data"]["data"] =
                        json!(calldata(Address::repeat_byte(0x99), ORDER_ID))
                }),
            ),
            (
                "longer calldata",
                Box::new(|v| {
                    let d = format!(
                        "{}00",
                        v["steps"][0]["items"][0]["data"]["data"].as_str().unwrap()
                    );
                    v["steps"][0]["items"][0]["data"]["data"] = json!(d);
                }),
            ),
            (
                "empty calldata",
                Box::new(|v| v["steps"][0]["items"][0]["data"]["data"] = json!("0x")),
            ),
            (
                "two steps",
                Box::new(|v| {
                    let s = v["steps"][0].clone();
                    v["steps"].as_array_mut().unwrap().push(s);
                }),
            ),
            (
                "two transactions",
                Box::new(|v| {
                    let i = v["steps"][0]["items"][0].clone();
                    v["steps"][0]["items"].as_array_mut().unwrap().push(i);
                }),
            ),
            (
                "signature step",
                Box::new(|v| v["steps"][0]["kind"] = json!("signature")),
            ),
            (
                "source chain of the amount alone",
                Box::new(|v| v["details"]["currencyIn"]["currency"]["chainId"] = json!(1)),
            ),
            (
                "transaction value alone",
                Box::new(|v| v["steps"][0]["items"][0]["data"]["value"] = json!("1235")),
            ),
            (
                "selector differs",
                Box::new(|v| {
                    let mut data = calldata(USER, ORDER_ID);
                    data.replace_range(2..10, "deadbeef");
                    v["steps"][0]["items"][0]["data"]["data"] = json!(data);
                }),
            ),
        ];
        for (name, mutate) in cases {
            let mut body = answer();
            mutate(&mut body);
            let err = verify_quote(&body, &request(), &[DEPOSIT]).unwrap_err();
            // Refused by its own check, never by a fixture typo reading as
            // a changed shape.
            assert_ne!(err, CHANGED, "{name}");
        }
    }

    /// A field Orbit depends on that is missing or renamed is never guessed.
    #[test]
    fn a_changed_relay_answer_is_refused_without_guessing() {
        let paths: [&[&str]; 13] = [
            &["steps"],
            &["steps", "0", "requestId"],
            &["steps", "0", "items", "0", "data", "to"],
            &["steps", "0", "items", "0", "data", "data"],
            &["steps", "0", "items", "0", "data", "value"],
            &["steps", "0", "items", "0", "data", "chainId"],
            &["steps", "0", "items", "0", "data", "from"],
            &["details", "recipient"],
            &["details", "currencyIn", "amount"],
            &["details", "currencyOut", "currency", "chainId"],
            &["protocol", "v2", "orderId"],
            &["protocol", "v2", "paymentDetails", "depository"],
            &["protocol", "v2", "paymentDetails", "amount"],
        ];
        for path in paths {
            let mut body = answer();
            let (last, parents) = path.split_last().unwrap();
            let mut at = &mut body;
            for p in parents {
                at = match p.parse::<usize>() {
                    Ok(i) => &mut at[i],
                    Err(_) => &mut at[*p],
                };
            }
            at.as_object_mut().unwrap().remove(*last);
            assert_eq!(
                verify_quote(&body, &request(), &[DEPOSIT]).unwrap_err(),
                CHANGED,
                "{path:?}"
            );
        }
    }

    #[test]
    fn delivery_words_never_claim_arrival_without_relay_success() {
        assert_eq!(delivery(&json!({"status": "success"})), Delivery::Delivered);
        for s in ["refund", "refunded"] {
            assert_eq!(delivery(&json!({"status": s})), Delivery::Refunded);
        }
        for s in ["failure", "failed"] {
            assert_eq!(delivery(&json!({"status": s})), Delivery::Failed);
            for (why, then) in [
                (json!("N/A"), Delivery::Failed),
                (json!(null), Delivery::Failed),
                (json!(" "), Delivery::Failed),
                (json!(7), Delivery::Failed),
                (json!("AMOUNT_TOO_LOW_TO_REFUND"), Delivery::FailedForGood),
            ] {
                assert_eq!(
                    delivery(&json!({"status": s, "refundFailReason": why})),
                    then,
                    "{why}"
                );
            }
        }
        for s in ["pending", "depositing", "delayed", "submitted"] {
            assert_eq!(delivery(&json!({"status": s})), Delivery::Pending);
        }
        assert_eq!(delivery(&json!({"status": "waiting"})), Delivery::Waiting);
        assert_eq!(json!(Delivery::Waiting), json!("pending"), "shown alike");
        assert_eq!(delivery(&json!({})), Delivery::Unknown);
        assert_eq!(delivery(&json!({"status": "unknown"})), Delivery::Unknown);
        assert_eq!(delivery(&json!({"status": "SUCCESS!"})), Delivery::Unknown);
    }

    /// The client against a local stub: Orbit's own request goes out, the
    /// status is read by request id, and no network is touched.
    #[tokio::test]
    async fn the_client_sends_orbits_request_and_reads_status_from_a_stub() {
        use axum::{
            Json, Router,
            extract::Query,
            routing::{get, post},
        };
        let asked = std::sync::Arc::new(std::sync::Mutex::new(Vec::<Value>::new()));
        let app = Router::new()
            .route(
                "/quote",
                post({
                    let asked = asked.clone();
                    move |Json(req): Json<Value>| {
                        let asked = asked.clone();
                        async move {
                            asked.lock().unwrap().push(req);
                            Json(answer())
                        }
                    }
                }),
            )
            .route(
                "/intents/status/v2",
                get(
                    |Query(q): Query<std::collections::HashMap<String, String>>| async move {
                        assert_eq!(q["requestId"], format!("{REQUEST_ID:#x}"));
                        Json(json!({"status": "waiting"}))
                    },
                ),
            );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let body = quote(&base, &request()).await.unwrap();
        assert_eq!(asked.lock().unwrap()[0], request().body());
        assert!(verify_quote(&body, &request(), &[DEPOSIT]).is_ok());
        let s = status(&format!("{base}/"), REQUEST_ID).await.unwrap();
        assert_eq!(delivery(&s), Delivery::Waiting);
        assert!(quote(&format!("{base}/nothing"), &request()).await.is_err());
    }
}

#[cfg(test)]
mod relay_client_https_tests {
    /// The relay client takes the same rule as the Core Info read: never plain http in a release
    /// build, and in a test build only to a loopback stand-in.
    #[test]
    fn the_relay_client_is_https_only_except_a_test_builds_loopback() {
        use crate::pipeline::core_perp::info_https_only;
        assert!(info_https_only("http://127.0.0.1:9", false));
        assert!(!info_https_only("http://127.0.0.1:9", true));
        assert!(info_https_only("http://relay.example", true));
        let src = include_str!("relay.rs");
        assert!(!src.contains(&format!("https_only(!cfg!{}", "(test))")));
        assert!(src.contains("cfg!(any(test, feature = \"acceptance-fixtures\"))"));
    }
}
