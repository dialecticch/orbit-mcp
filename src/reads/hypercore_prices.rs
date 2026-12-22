//! Identity-bound Core spot marks, denominated in Core USDC units, never USD.
//! Source: official Info spotMetaAndAssetCtxs. Universe is sparse: join contexts
//! by explicit market index AND coin, not by zipping the two arrays.
use super::hypercore_account::{CoreSnapshot, Freshness};
use alloy::primitives::U256;
use serde::Serialize;
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};

pub(super) const USDC_ID: u128 = 0x6d1e7cde53ba9467b783cb7c530ce054;
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct SpotValuation {
    pub amount_quote: String,
    pub quote_coin: String,
    pub quote_token: u64,
    pub quote_token_id: String,
    pub base_token_id: String,
    pub market_index: Option<u64>,
    pub mark_quote_per_unit: String,
    pub observed_at_ms: u64,
    pub source: &'static str,
    pub status: &'static str,
}
#[derive(Clone)]
pub(super) struct Token {
    pub id: u128,
    pub name: String,
    pub details: Value,
}
#[derive(Clone)]
struct Mark {
    base: Token,
    quote: Token,
    quote_index: u64,
    index: Option<u64>,
    price: String,
}
pub struct SpotPrices {
    pub(super) identities: BTreeMap<u64, Token>,
    marks: BTreeMap<u64, Mark>,
    observed: u64,
    issue: &'static str,
}
fn token_id(v: &Value) -> Option<u128> {
    let text = v.as_str()?.strip_prefix("0x")?;
    if text.is_empty() || text.len() > 32 || !text.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let id = u128::from_str_radix(text, 16).ok()?;
    (id != 0).then_some(id)
}
pub(super) fn parts(text: &str) -> Option<(U256, usize)> {
    if text.is_empty() || text.len() > 79 {
        return None;
    }
    let (whole, fraction) = text.split_once('.').unwrap_or((text, ""));
    if whole.is_empty()
        || fraction.len() > 36
        || !whole
            .bytes()
            .chain(fraction.bytes())
            .all(|b| b.is_ascii_digit())
        || text.ends_with('.')
    {
        return None;
    }
    let digits = format!("{whole}{fraction}");
    Some((U256::from_str_radix(&digits, 10).ok()?, fraction.len()))
}
pub(super) fn product(a: &str, b: &str) -> Option<String> {
    let (a, ad) = parts(a)?;
    let (b, bd) = parts(b)?;
    let digits = a.checked_mul(b)?.to_string();
    let scale = ad + bd;
    if scale == 0 {
        return Some(digits);
    }
    let padded = format!("{:0>width$}", digits, width = scale + 1);
    let (whole, fraction) = padded.split_at(padded.len() - scale);
    let fraction = fraction.trim_end_matches('0');
    Some(if fraction.is_empty() {
        whole.into()
    } else {
        format!("{whole}.{fraction}")
    })
}
/// `f` on the size of a signed amount, the sign kept: portfolio margin reports borrowed USDC as a
/// negative balance, and a debt must lower the total rather than drop out of it.
pub(super) fn signed(text: &str, f: impl Fn(&str) -> Option<String>) -> Option<String> {
    let Some(size) = text.strip_prefix('-') else {
        return f(text);
    };
    let out = f(size)?;
    Some(if parts(&out)?.0.is_zero() {
        out
    } else {
        format!("-{out}")
    })
}
/// `text` with at most `scale` fractional digits, rounded down (a display value never overstates a
/// holding). `None` for anything [`parts`] refuses.
pub(super) fn truncate_scale(text: &str, scale: usize) -> Option<String> {
    parts(text)?;
    let Some((whole, fraction)) = text.split_once('.') else {
        return Some(text.to_owned());
    };
    let fraction = fraction[..fraction.len().min(scale)].trim_end_matches('0');
    Some(if fraction.is_empty() {
        whole.to_owned()
    } else {
        format!("{whole}.{fraction}")
    })
}
impl SpotPrices {
    /// The USDC mark of one Core token, only when its index and name both match the verified
    /// metadata (no fallback, no guess).
    pub fn usdc_mark(&self, token_index: u64, name: &str) -> Option<&str> {
        self.marks
            .get(&token_index)
            .filter(|m| m.base.name == name && m.index.is_some())
            .map(|m| m.price.as_str())
    }
    pub fn parse(body: Option<&Value>, observed: u64, now: u64) -> Self {
        let mut out = Self {
            marks: BTreeMap::new(),
            identities: BTreeMap::new(),
            observed,
            issue: "spot_market_metadata_unavailable",
        };
        if observed == 0 || observed > now || now - observed > 60_000 {
            out.issue = "spot_market_observation_not_fresh";
            return out;
        }
        let Some(body) = body.and_then(Value::as_array).filter(|b| b.len() == 2) else {
            return out;
        };
        let Some(tokens) = body[0]["tokens"].as_array().filter(|t| t.len() <= 4096) else {
            return out;
        };
        let Some(universe) = body[0]["universe"].as_array().filter(|t| t.len() <= 4096) else {
            return out;
        };
        let Some(contexts) = body[1].as_array().filter(|t| t.len() <= 8192) else {
            return out;
        };
        let mut identities = BTreeMap::new();
        let mut ids = BTreeSet::new();
        for token in tokens {
            let Some(index) = token["index"].as_u64() else {
                return out;
            };
            let Some(id) = token_id(&token["tokenId"]) else {
                return out;
            };
            let Some(name) = token["name"]
                .as_str()
                .filter(|s| !s.is_empty() && s.len() <= 128 && !s.chars().any(char::is_control))
            else {
                return out;
            };
            if !ids.insert(id)
                || identities
                    .insert(
                        index,
                        Token {
                            id,
                            name: name.into(),
                            details: token.clone(),
                        },
                    )
                    .is_some()
            {
                out.issue = "spot_token_identity_ambiguous";
                return out;
            }
        }
        let Some((&quote_index, quote)) = identities
            .iter()
            .find(|(_, t)| t.id == USDC_ID && t.name == "USDC")
        else {
            out.issue = "spot_quote_identity_unverified";
            return out;
        };
        out.identities = identities.clone();
        let mut market_ids = BTreeSet::new();
        let mut market_names = BTreeSet::new();
        let mut context_names = BTreeSet::new();
        let mut duplicate_contexts = BTreeSet::new();
        for context in contexts {
            if let Some(name) = context["coin"].as_str()
                && !context_names.insert(name)
            {
                duplicate_contexts.insert(name);
            }
        }
        // Validate all market identities before using any mark from this response.
        for market in universe {
            let Some(index) = market["index"].as_u64() else {
                return out;
            };
            let Some(name) = market["name"].as_str() else {
                return out;
            };
            if !market_ids.insert(index) || !market_names.insert(name) {
                out.issue = "spot_market_identity_ambiguous";
                return out;
            }
        }
        let mut candidates = BTreeMap::new();
        let mut ambiguous = BTreeSet::new();
        for market in universe {
            let Some(pair) = market["tokens"].as_array().filter(|p| p.len() == 2) else {
                continue;
            };
            if pair[1].as_u64() != Some(quote_index) {
                continue;
            }
            let Some(base_index) = pair[0].as_u64() else {
                continue;
            };
            if base_index == quote_index {
                continue;
            }
            let Some(base) = identities.get(&base_index) else {
                continue;
            };
            let index = market["index"].as_u64().expect("validated");
            let name = market["name"].as_str().expect("validated");
            // Multiple USDC markets for the same base are not silently ranked.
            if candidates.insert(base_index, (base, index, name)).is_some() {
                ambiguous.insert(base_index);
            }
        }
        out.issue = "spot_usdc_mark_unavailable_or_ambiguous";
        for (base_index, (base, index, name)) in candidates {
            if ambiguous.contains(&base_index) || duplicate_contexts.contains(name) {
                continue;
            }
            let Some(context) = usize::try_from(index).ok().and_then(|i| contexts.get(i)) else {
                continue;
            };
            if context["coin"].as_str() != Some(name) {
                continue;
            }
            let Some(price) = context["markPx"]
                .as_str()
                .filter(|p| parts(p).is_some_and(|(n, _)| !n.is_zero()))
            else {
                continue;
            };
            out.marks.insert(
                base_index,
                Mark {
                    base: base.clone(),
                    quote: quote.clone(),
                    quote_index,
                    index: Some(index),
                    price: price.into(),
                },
            );
        }
        // A balance in the quote asset is already in quote units; no USD peg implied.
        out.marks.insert(
            quote_index,
            Mark {
                base: quote.clone(),
                quote: quote.clone(),
                quote_index,
                index: None,
                price: "1".into(),
            },
        );
        out
    }
    pub fn apply(&self, snapshot: &mut CoreSnapshot) {
        let fresh = snapshot
            .spot
            .provenance
            .as_ref()
            .is_some_and(|p| p.freshness == Freshness::Fresh);
        for row in &mut snapshot.spot.rows {
            row.valuation = None;
            row.valuation_issue = Some(if fresh {
                self.issue
            } else {
                "spot_balance_observation_not_fresh"
            });
            if !fresh {
                continue;
            }
            let Some(mark) = self.marks.get(&row.token) else {
                continue;
            };
            if row.coin != mark.base.name {
                row.valuation_issue = Some("spot_balance_token_metadata_mismatch");
                continue;
            }
            let Some(amount) = signed(&row.total_units, |u| product(u, &mark.price)) else {
                row.valuation_issue = Some("spot_value_precision_or_overflow");
                continue;
            };
            row.valuation = Some(SpotValuation {
                amount_quote: amount,
                quote_coin: mark.quote.name.clone(),
                quote_token: mark.quote_index,
                quote_token_id: format!("{:#034x}", mark.quote.id),
                base_token_id: format!("{:#034x}", mark.base.id),
                market_index: mark.index,
                mark_quote_per_unit: mark.price.clone(),
                observed_at_ms: self.observed,
                source: "spotMetaAndAssetCtxs",
                status: "indicative_quote_units_not_usd",
            });
            row.valuation_issue = None;
        }
    }
}

#[cfg(test)]
pub(super) fn test_market() -> Value {
    let mut contexts = vec![Value::Null; 108];
    contexts[107] = serde_json::json!({"coin":"@107","markPx":"77.435"});
    serde_json::json!([{"tokens":[
        {"name":"USDC","index":0,"tokenId":"0x6d1e7cde53ba9467b783cb7c530ce054"},
        {"name":"HYPE","index":150,"tokenId":"0x0d01dc56dcaaca66ad901c959b4011ec"},
        {"name":"HYPE","index":151,"tokenId":"0x1234"}
    ],"universe":[{"name":"@107","index":107,"tokens":[150,0]}]},contexts])
}
#[cfg(test)]
mod tests {
    use super::super::hypercore_account::{
        AccountIdentity, AccountKind, Observation, parse_account,
    };
    use super::*;
    use serde_json::json;
    fn account() -> CoreSnapshot {
        let identity = AccountIdentity::configured(
            "0x2222222222222222222222222222222222222222",
            AccountKind::Master,
        )
        .unwrap();
        let address = identity.address().to_string();
        let mode = json!("unifiedAccount");
        let spot = json!({"balances":[{"coin":"HYPE","token":150,"total":"0.0005","hold":"0.0001"},{"coin":"USDC","token":0,"total":"2","hold":"0"},{"coin":"HYPE","token":151,"total":"1","hold":"0"}]});
        let perps = json!({"time":1000,"marginSummary":{"accountValue":"12"},"assetPositions":[]});
        let obs = |body| Observation {
            queried_account: &address,
            observed_at_ms: 1000,
            body,
        };
        parse_account(
            identity,
            Some(&obs(&mode)),
            Some(&obs(&spot)),
            Some(&obs(&perps)),
            1001,
            60000,
        )
    }
    #[test]
    fn sparse_market_identity_prices_total_once_in_quote_units() {
        let mut snapshot = account();
        SpotPrices::parse(Some(&test_market()), 1000, 1001).apply(&mut snapshot);
        let value = snapshot.spot.rows[0].valuation.as_ref().unwrap();
        assert_eq!(value.amount_quote, "0.0387175");
        assert_eq!(value.quote_coin, "USDC");
        assert_eq!(value.quote_token, 0);
        assert_eq!(value.market_index, Some(107));
        assert_eq!(value.observed_at_ms, 1000);
        assert_eq!(value.base_token_id, "0x0d01dc56dcaaca66ad901c959b4011ec");
        assert_eq!(
            snapshot.spot.rows[1]
                .valuation
                .as_ref()
                .unwrap()
                .amount_quote,
            "2"
        );
        assert!(
            snapshot.spot.rows[2].valuation.is_none(),
            "same symbol is not token identity"
        );
        assert_eq!(
            snapshot.native_perps.reported_equity_usd.as_deref(),
            Some("12")
        );
        assert!(snapshot.combined_nav_usd.is_none());
    }
    #[test]
    fn refuses_ambiguous_missing_stale_or_mismatched_price_evidence() {
        for case in 0..9 {
            let mut market = test_market();
            let mut snapshot = account();
            match case {
                0 => market[1][107]["coin"] = json!("@106"),
                1 => market[1][107]["markPx"] = Value::Null,
                2 => market[1][107]["markPx"] = json!("-1"),
                3 => {
                    let duplicate = market[0]["tokens"][1].clone();
                    market[0]["tokens"].as_array_mut().unwrap().push(duplicate);
                }
                4 => {
                    let mut duplicate = market[0]["universe"][0].clone();
                    duplicate["index"] = json!(108);
                    duplicate["name"] = json!("@108");
                    market[0]["universe"]
                        .as_array_mut()
                        .unwrap()
                        .push(duplicate);
                }
                5 => snapshot.spot.rows[0].coin = "USDC".into(),
                6 => snapshot.spot.provenance.as_mut().unwrap().freshness = Freshness::Stale,
                7 => market[0]["tokens"][0]["tokenId"] = json!("0x5678"),
                8 => {
                    let duplicate = market[1][107].clone();
                    market[1].as_array_mut().unwrap().push(duplicate);
                }
                _ => unreachable!(),
            }
            SpotPrices::parse(Some(&market), 1000, 1001).apply(&mut snapshot);
            assert!(snapshot.spot.rows[0].valuation.is_none(), "case {case}");
            assert!(snapshot.spot.rows[0].valuation_issue.is_some());
            assert_eq!(snapshot.spot.rows[0].total_units, "0.0005");
            assert!(snapshot.combined_nav_usd.is_none());
        }
        for observed in [0, 1002] {
            let mut snapshot = account();
            SpotPrices::parse(Some(&test_market()), observed, 1001).apply(&mut snapshot);
            assert!(snapshot.spot.rows[0].valuation.is_none());
        }
        let mut snapshot = account();
        SpotPrices::parse(Some(&test_market()), 1000, 62000).apply(&mut snapshot);
        assert!(snapshot.spot.rows[0].valuation.is_none());
    }
    #[test]
    fn exact_multiplication_refuses_loss_or_overflow() {
        assert_eq!(
            product("9007199254740993.0001", "0.0005").as_deref(),
            Some("4503599627370.49650005")
        );
        assert_eq!(product("0", "77.435").as_deref(), Some("0"));
        assert!(product(&U256::MAX.to_string(), "2").is_none());
        assert!(product("-1", "2").is_none());
        assert!(product("1e2", "2").is_none());
        assert!(product("0.0000000000000000000000000000000000001", "1").is_none());
    }
}
