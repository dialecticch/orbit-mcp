//! Bounded Core ledger evidence, not a proof of EVM settlement.
//! Protocol ledger hashes are never passed to eth_getTransactionReceipt.
//! Source: Hyperliquid Info userNonFundingLedgerUpdates and WsSpotTransfer.
use alloy::primitives::{Address, B256};
use serde::Serialize;
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};

pub const WINDOW_MS: u64 = 24 * 60 * 60 * 1000;
pub const MAX_ROWS: usize = 500;

#[derive(Debug, Serialize)]
pub struct LedgerTransfer {
    pub core_hash: B256,
    pub source_time_ms: u64,
    pub kind: String,
    pub source_account: Address,
    pub destination_account: Address,
    /// A Core source label, not a verified linked ERC20 or token index.
    pub asset_label: String,
    pub amount_units: Option<String>,
    pub evm_settlement: &'static str,
}

#[derive(Debug, Serialize)]
pub struct TransferObservations {
    pub account: Address,
    pub endpoint: &'static str,
    pub start_time_ms: u64,
    pub end_time_ms: u64,
    pub observed_at_ms: Option<u64>,
    pub rows: Vec<LedgerTransfer>,
    pub coverage: &'static str,
    pub issues: BTreeSet<&'static str>,
    pub reconciliation: &'static str,
}

impl TransferObservations {
    pub fn unavailable(account: Address, end: u64) -> Self {
        Self {
            account,
            endpoint: "userNonFundingLedgerUpdates",
            start_time_ms: end.saturating_sub(WINDOW_MS),
            end_time_ms: end,
            observed_at_ms: None,
            rows: vec![],
            coverage: "unavailable",
            issues: BTreeSet::from(["ledger_unavailable"]),
            reconciliation: "evm_counterpart_unverified_not_added_to_nav",
        }
    }
}

fn units(value: &Value) -> Option<String> {
    // Numeric JSON fractions have already passed through f64; never label
    // their rounded representation exact. Integer u64 and decimal strings are exact.
    let text = value
        .as_str()
        .map(str::to_owned)
        .or_else(|| value.as_u64().map(|v| v.to_string()))?;
    if text.is_empty() || text.len() > 128 {
        return None;
    }
    let mut parts = text.split('.');
    if !parts.next()?.bytes().all(|c| c.is_ascii_digit()) || text.starts_with('.') {
        return None;
    }
    if let Some(fraction) = parts.next()
        && (fraction.is_empty() || !fraction.bytes().all(|c| c.is_ascii_digit()))
    {
        return None;
    }
    (parts.next().is_none() && text.bytes().any(|c| (b'1'..=b'9').contains(&c))).then_some(text)
}

// Only this endpoint preserves numeric lexemes. Global serde_json number
// semantics (including payment revision serialization) remain unchanged.
fn numeric_units(text: &str) -> Option<String> {
    if text.len() > 128 || text.starts_with('-') {
        return None;
    }
    let (mantissa, exponent) = match text.split_once(['e', 'E']) {
        Some((m, e)) => (m, e.parse::<i32>().ok()?),
        None => (text, 0),
    };
    if !(-128..=128).contains(&exponent) {
        return None;
    }
    let point = mantissa.find('.').unwrap_or(mantissa.len()) as i32 + exponent;
    let digits = mantissa.replace('.', "");
    if digits.is_empty() || !digits.bytes().all(|c| c.is_ascii_digit()) {
        return None;
    }
    let result = if point <= 0 {
        format!("0.{}{}", "0".repeat((-point) as usize), digits)
    } else if point as usize >= digits.len() {
        format!("{}{}", digits, "0".repeat(point as usize - digits.len()))
    } else {
        let (whole, fraction) = digits.split_at(point as usize);
        format!("{whole}.{fraction}")
    };
    units(&Value::String(result))
}

pub fn parse_bytes(
    account: Address,
    end: u64,
    observed: u64,
    bytes: &[u8],
) -> TransferObservations {
    use serde_json::value::RawValue;
    // Match the transport bound even when called outside the HTTP reader.
    if bytes.len() > 512 * 1024 {
        return TransferObservations::unavailable(account, end);
    }
    let Ok(raw_rows) = serde_json::from_slice::<Vec<Box<RawValue>>>(bytes) else {
        return TransferObservations::unavailable(account, end);
    };
    let rows: Vec<Value> = raw_rows
        .iter()
        .take(MAX_ROWS)
        .map(|raw| {
            let Ok(mut fields) = serde_json::from_str::<BTreeMap<String, Box<RawValue>>>(raw.get())
            else {
                return Value::Null;
            };
            let Some(delta) = fields.remove("delta") else {
                return Value::Null;
            };
            let Ok(delta) = serde_json::from_str::<BTreeMap<String, Box<RawValue>>>(delta.get())
            else {
                return Value::Null;
            };
            let mut row: serde_json::Map<String, Value> = fields
                .into_iter()
                .map(|(key, value)| {
                    (
                        key,
                        serde_json::from_str(value.get()).unwrap_or(Value::Null),
                    )
                })
                .collect();
            let delta: serde_json::Map<String, Value> = delta
                .into_iter()
                .map(|(key, value)| {
                    let parsed = if matches!(key.as_str(), "amount" | "usdc")
                        && !value.get().starts_with('"')
                    {
                        numeric_units(value.get())
                            .map(Value::String)
                            .unwrap_or(Value::Null)
                    } else {
                        serde_json::from_str(value.get()).unwrap_or(Value::Null)
                    };
                    (key, parsed)
                })
                .collect();
            row.insert("delta".into(), Value::Object(delta));
            Value::Object(row)
        })
        .collect();
    parse(account, end, observed, &Value::Array(rows))
}

pub fn parse(account: Address, end: u64, observed: u64, body: &Value) -> TransferObservations {
    let mut result = TransferObservations::unavailable(account, end);
    result.observed_at_ms = Some(observed);
    let Some(rows) = body.as_array() else {
        return result;
    };
    result.issues.clear();
    result.coverage = "bounded_window";
    if account.is_zero() || observed < end || observed.saturating_sub(end) > 60_000 {
        result.issues.insert("ledger_scope_or_time_invalid");
        result.coverage = "partial";
        return result;
    }
    if rows.len() >= MAX_ROWS {
        result.issues.insert("ledger_row_limit_reached");
    }
    let mut identities = BTreeMap::new();
    let mut duplicates = BTreeSet::new();
    for row in rows.iter().take(MAX_ROWS) {
        let delta = &row["delta"];
        let Some(kind) = delta["type"].as_str() else {
            result.issues.insert("ledger_row_invalid");
            continue;
        };
        if !matches!(
            kind,
            "spotTransfer" | "internalTransfer" | "subAccountTransfer"
        ) {
            // Unknown/new transfer variants cannot silently turn into no transfers.
            result
                .issues
                .insert("ledger_kind_outside_transfer_coverage");
            continue;
        }
        let parsed = (|| {
            let hash = row["hash"].as_str()?.parse::<B256>().ok()?;
            let time = row["time"].as_u64()?;
            let from = delta["user"].as_str()?.parse::<Address>().ok()?;
            let to = delta["destination"].as_str()?.parse::<Address>().ok()?;
            if hash.is_zero()
                || time < result.start_time_ms
                || time > end
                || from.is_zero()
                || to.is_zero()
                || (from != account && to != account)
            {
                return None;
            }
            let (asset, amount) = if kind == "spotTransfer" {
                (delta["token"].as_str()?, &delta["amount"])
            } else {
                ("USDC", &delta["usdc"])
            };
            if asset.is_empty() || asset.len() > 128 || asset.chars().any(char::is_control) {
                return None;
            }
            Some(LedgerTransfer {
                core_hash: hash,
                source_time_ms: time,
                kind: kind.into(),
                source_account: from,
                destination_account: to,
                asset_label: asset.into(),
                amount_units: units(amount),
                evm_settlement: "unverified",
            })
        })();
        let Some(transfer) = parsed else {
            result.issues.insert("ledger_row_scope_or_identity_invalid");
            continue;
        };
        if transfer.amount_units.is_none() {
            result.issues.insert("ledger_amount_unavailable");
        }
        // Multiple rows for one hash are ambiguous, even when amounts agree.
        let key = transfer.core_hash;
        if identities.insert(key, transfer).is_some() {
            duplicates.insert(key);
        }
    }
    if !duplicates.is_empty() {
        result.issues.insert("ledger_hash_ambiguous");
    }
    result.rows = identities
        .into_iter()
        .filter_map(|(hash, row)| (!duplicates.contains(&hash)).then_some(row))
        .collect();
    result
        .rows
        .sort_by_key(|row| (row.source_time_ms, row.core_hash));
    if !result.issues.is_empty() {
        result.coverage = "partial";
    }
    result
}

/// Whether a full-history `userNonFundingLedgerUpdates` answer shows a transfer out of `account` (a
/// `send` or `spotTransfer` it sent, or a `withdraw`); Hyperliquid charges its one-time account
/// activation fee on the first one. `Some(true)` only on that positive evidence; `Some(false)` when
/// the answer lists none; `None` when the answer is not a ledger. Callers treat `None` like
/// `Some(false)`.
pub fn outbound_send_seen(account: Address, body: &Value) -> Option<bool> {
    let rows = body.as_array()?;
    let out = rows.iter().any(|row| {
        let delta = &row["delta"];
        match delta["type"].as_str() {
            Some("withdraw") => true,
            Some("send" | "spotTransfer") => {
                delta["user"]
                    .as_str()
                    .and_then(|u| u.parse::<Address>().ok())
                    == Some(account)
            }
            _ => false,
        }
    });
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    fn row(account: Address) -> Value {
        json!({"time":1000,"hash":B256::repeat_byte(4),"delta":{"type":"spotTransfer","user":account,"destination":Address::repeat_byte(3),"token":"HYPE","amount":"0.000500000000000001"}})
    }
    #[test]
    fn raw_numeric_amounts_preserve_exact_decimal_lexemes() {
        let account = Address::repeat_byte(2);
        for (lexeme, expected) in [
            ("0.0005", Some("0.0005")),
            (
                "0.000500000000000000000001",
                Some("0.000500000000000000000001"),
            ),
            ("5e-7", Some("0.0000005")),
            ("12.34e2", Some("1234")),
            ("9007199254740993.0001", Some("9007199254740993.0001")),
            ("-1", None),
            ("0", None),
            ("1e129", None),
            ("1e-129", None),
            ("true", None),
            ("null", None),
        ] {
            for kind in ["spotTransfer", "internalTransfer", "subAccountTransfer"] {
                let mut fixture = row(account);
                fixture["delta"]["type"] = json!(kind);
                let field = if kind == "spotTransfer" {
                    "amount"
                } else {
                    "usdc"
                };
                fixture["delta"][field] = json!("LEXEME");
                let bytes = json!([fixture]).to_string().replace("\"LEXEME\"", lexeme);
                let result = parse_bytes(account, 2000, 2001, bytes.as_bytes());
                assert_eq!(
                    result.rows[0].amount_units.as_deref(),
                    expected,
                    "{kind}: {lexeme}"
                );
                assert_eq!(result.rows[0].evm_settlement, "unverified");
                assert_eq!(
                    result.coverage,
                    if expected.is_some() {
                        "bounded_window"
                    } else {
                        "partial"
                    }
                );
                assert!(
                    parse_bytes(Address::repeat_byte(9), 2000, 2001, bytes.as_bytes())
                        .rows
                        .is_empty()
                );
            }
        }
        assert_eq!(
            parse_bytes(account, 2000, 2001, b"[{bad]").coverage,
            "unavailable"
        );
        assert_eq!(
            parse_bytes(account, 2000, 2001, &vec![b' '; 512 * 1024 + 1]).coverage,
            "unavailable"
        );
        assert!(
            parse_bytes(
                account,
                2000,
                2001,
                json!(vec![row(account); MAX_ROWS + 1])
                    .to_string()
                    .as_bytes()
            )
            .issues
            .contains("ledger_row_limit_reached")
        );
    }
    #[test]
    fn exact_units_are_observations_and_never_evm_credit() {
        let account = Address::repeat_byte(2);
        let result = parse(account, 2000, 2001, &json!([row(account)]));
        assert_eq!(
            result.rows[0].amount_units.as_deref(),
            Some("0.000500000000000001")
        );
        assert_eq!(result.rows[0].evm_settlement, "unverified");
        assert_eq!(result.coverage, "bounded_window");
        assert!(
            parse(account, 2000, 2001, &json!([row(Address::repeat_byte(8))]))
                .rows
                .is_empty()
        );
        let duplicate = parse(account, 2000, 2001, &json!([row(account), row(account)]));
        assert!(duplicate.rows.is_empty());
        assert!(duplicate.issues.contains("ledger_hash_ambiguous"));
    }
    #[test]
    fn malformed_numeric_stale_and_truncated_evidence_stays_partial() {
        let account = Address::repeat_byte(2);
        let mut numeric = row(account);
        numeric["delta"]["amount"] = json!(0.0005);
        let result = parse(account, 2000, 2001, &json!([numeric]));
        assert!(result.rows[0].amount_units.is_none());
        assert_eq!(result.coverage, "partial");
        assert!(
            parse(account, 2000, 62001, &json!([row(account)]))
                .rows
                .is_empty()
        );
        assert!(parse(account, 2000, 2001, &json!({})).rows.is_empty());
        assert!(
            parse(account, 2000, 2001, &json!(vec![row(account); MAX_ROWS]))
                .issues
                .contains("ledger_row_limit_reached")
        );
    }
}
