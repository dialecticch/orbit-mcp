//! `get_perp_market_data`: read-only Hyperliquid perp market data for an agent
//! researching a trade. It never signs, sends or changes state, and its figures
//! never reach a policy decision (see `reads::perp_market_data`).
use super::Service;
use crate::reads::perp_market_data::{self as data, InfoFailure, MarketAsk};
use alloy::{primitives::B256, providers::Provider};
use rmcp::{
    ErrorData as McpError,
    handler::server::wrapper::Parameters,
    model::{CallToolResult, Content},
    tool, tool_router,
};
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::BTreeSet;

/// The most markets one call takes: the same bound `save_perp_markets` puts
/// on a Safe's market list.
const MAX_MARKETS: usize = 64;

#[derive(Debug, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PerpMarketDataArgs {
    /// 1 to 64 markets: a symbol such as "ETH", or an exact MarketRef from
    /// search_perp_markets. Native Hyperliquid markets only.
    pub markets: Vec<MarketAsk>,
    /// Optional. A Safe's name: each market then says whether this Safe may
    /// trade it (`granted`).
    #[serde(default)]
    pub safe: Option<String>,
    /// Optional. Hours of history ending now: funding payments and candles.
    /// Funding covers at most the latest 500 hourly payments (Hyperliquid's
    /// limit per read) and says so when shortened. A dense candle window
    /// (thousands of candles) can be too large to read: ask for fewer hours
    /// or a wider candle_interval.
    #[serde(default)]
    pub history_hours: Option<u32>,
    /// Optional candle interval: 1m, 3m, 5m, 15m, 30m, 1h, 2h, 4h, 8h, 12h,
    /// 1d, 3d, 1w or 1M. Default 1h. Used only with history_hours.
    #[serde(default)]
    pub candle_interval: Option<String>,
}

/// Whether the named Safe may trade each market.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Granted {
    /// Read from the Safe's current, verified permissions.
    Known(BTreeSet<u32>),
    /// Not answerable; the words say why.
    Unknown(&'static str),
}

pub(crate) const NOT_HYPEREVM: &str =
    "This Safe isn't on HyperEVM, so it can't trade Hyperliquid perps.";
pub(crate) const UNVERIFIED: &str =
    "Orbit couldn't confirm this Safe's current permissions just now, so granted is left blank.";

/// The perp market asset IDs a verified permission set grants.
pub(crate) fn granted_assets(positions: &[crate::compose::CaliberPosition]) -> BTreeSet<u32> {
    positions
        .iter()
        .filter(|p| {
            crate::perp_markets::is_template_source(&p.source)
                && p.instruction_key == "hyperliquid-perp"
        })
        .filter_map(|p| p.vars.get("asset").and_then(|a| a.parse::<u32>().ok()))
        .collect()
}

/// One history series with its window, or its refusal in plain words.
fn history_part(
    got: Result<Value, InfoFailure>,
    words: fn(InfoFailure) -> &'static str,
    start: u64,
    end: u64,
    shortened: Option<&str>,
) -> Value {
    let mut v = match got {
        Ok(v) => v,
        Err(failure) => return json!({"error": words(failure)}),
    };
    v["from"] = data::iso(start);
    v["to"] = data::iso(end);
    if let Some(words) = shortened {
        v["shortened"] = json!(words);
    }
    v
}

/// What one market's history read came to.
struct History {
    value: Value,
    /// Hyperliquid asked for less traffic: later markets skip their reads.
    busy: bool,
    funding_read: bool,
    candles_read: bool,
}

fn busy_words() -> &'static str {
    data::refusal_words(InfoFailure::Refused(Some(429)))
}

fn refuse(words: impl Into<String>) -> Result<CallToolResult, McpError> {
    Ok(CallToolResult::error(vec![Content::text(
        crate::redact::scrub(&words.into()),
    )]))
}

impl Service {
    /// The markets the Safe's active, verified permissions grant, read the
    /// same way `get_perp_permissions` verifies them.
    async fn perp_granted(&self, name: &str) -> Granted {
        let Ok(cfg) = self.machine_cfg(name) else {
            return Granted::Unknown(UNVERIFIED);
        };
        if crate::chain::chain_id_for(&cfg.chain) != Some(999) {
            return Granted::Unknown(NOT_HYPEREVM);
        }
        let providers = self.providers();
        let Ok(provider) = providers.get(&cfg.chain) else {
            return Granted::Unknown(UNVERIFIED);
        };
        let root = tokio::time::timeout(std::time::Duration::from_secs(5), async {
            if provider.get_chain_id().await.ok()? != 999 {
                return None;
            }
            crate::instructions::verify::fetch_onchain_root(&provider, cfg.module)
                .await
                .ok()
        })
        .await
        .ok()
        .flatten();
        let Some(root) = root else {
            return Granted::Unknown(UNVERIFIED);
        };
        if root == B256::ZERO {
            return Granted::Known(BTreeSet::new());
        }
        let installed = self
            .inner
            .packages
            .list(name)
            .map(|l| {
                l.iter()
                    .any(|p| crate::perp_markets::is_template_package(&p.package_id))
            })
            .unwrap_or(false);
        let libs = self.libraries();
        let verified = libs.get(name).is_some_and(|l| l.root() == root);
        match crate::compose::load_caliber_for_root(
            &self.settings().state_dir(),
            name,
            &format!("{root:?}"),
        ) {
            Some(stored) if verified && stored.produced_root.parse::<B256>().ok() == Some(root) => {
                Granted::Known(if installed {
                    granted_assets(&stored.doc.positions)
                } else {
                    BTreeSet::new()
                })
            }
            _ => Granted::Unknown(UNVERIFIED),
        }
    }

    /// The tool against `endpoint`: the Info endpoint, or a test stub.
    pub(crate) async fn perp_market_data_at(
        &self,
        args: PerpMarketDataArgs,
        endpoint: &str,
    ) -> Result<CallToolResult, McpError> {
        // Free checks first: bad input never costs a read.
        if args.markets.is_empty() {
            return refuse("Name at least one market, such as \"ETH\".");
        }
        if args.markets.len() > MAX_MARKETS {
            return refuse(format!(
                "At most {MAX_MARKETS} markets per call; this asked for {}.",
                args.markets.len()
            ));
        }
        if args
            .markets
            .iter()
            .any(|m| matches!(m, MarketAsk::Symbol(s) if s.trim().is_empty() || s.len() > 128))
        {
            return refuse("A market symbol is empty or too long.");
        }
        let history = match args.history_hours {
            None if args.candle_interval.is_some() => {
                return refuse("candle_interval needs history_hours: say how many hours back.");
            }
            None => None,
            Some(0) => return refuse("history_hours must be at least 1."),
            Some(hours) => {
                let interval = args
                    .candle_interval
                    .as_deref()
                    .unwrap_or(data::DEFAULT_INTERVAL);
                let Some(step) = data::interval_ms(interval) else {
                    let names: Vec<_> = data::INTERVALS.iter().map(|(n, _)| *n).collect();
                    return refuse(format!(
                        "Hyperliquid doesn't offer \"{interval}\" candles. Choose one of: {}.",
                        names.join(", ")
                    ));
                };
                Some((hours, interval.to_owned(), step))
            }
        };
        let safe = match args.safe.as_deref() {
            Some(s) => match self.resolve_machine(Some(s.into())) {
                Ok((name, _)) => match self.machine_cfg(&name) {
                    Ok(_) => Some(name),
                    Err(e) => return refuse(e.message.to_string()),
                },
                Err(e) => return refuse(e.message.to_string()),
            },
            None => None,
        };
        let Some(http) = data::fetch::client() else {
            return refuse(data::refusal_words(InfoFailure::Refused(None)));
        };
        let granted = async {
            match &safe {
                Some(name) => Some(self.perp_granted(name).await),
                None => None,
            }
        };
        let (current, granted) = tokio::join!(data::fetch::current(&http, endpoint), granted);
        let (mut markets, predicted, fetched_at) = match current {
            Ok(c) => c,
            Err(failure) => return refuse(data::refusal_words(failure)),
        };
        // A HIP-3 market (`xyz:NVDA`) is listed by its own dex.
        let named = data::fetch::named_dexes(&http, endpoint, &args.markets).await;
        let hip3_read = matches!(&named, Ok(m) if !m.is_empty());
        match named {
            Ok(more) => markets.extend(more),
            Err(failure) => return refuse(data::refusal_words(failure)),
        }
        // Only the reads that answered.
        let mut reads = vec!["metaAndAssetCtxs"];
        if hip3_read {
            reads.push("perpDexs");
        }
        if predicted.is_some() {
            reads.push("predictedFundings");
        }
        let (mut funding_read, mut candles_read) = (false, false);
        let mut rows = Vec::with_capacity(args.markets.len());
        let mut busy = false;
        let mut seen = BTreeSet::new();
        for ask in &args.markets {
            let market = match data::resolve(&markets, ask) {
                Ok(m) => m,
                Err(words) => {
                    rows.push(json!({"asked": ask.label(), "error": words}));
                    continue;
                }
            };
            if !seen.insert(market.asset_id) {
                continue;
            }
            let mut row = json!({
                "asked": ask.label(),
                "market": crate::perp_markets::MarketRef {
                    environment: "mainnet".into(),
                    dex: market.dex.clone(),
                    asset_id: market.asset_id,
                    name: market.name.clone(),
                },
                "current": data::current(market, predicted.as_ref().and_then(|p| p.get(&market.name))),
            });
            if let Some(Granted::Known(set)) = &granted {
                row["granted"] = json!(set.contains(&market.asset_id));
            }
            if let Some((hours, interval, step)) = &history {
                row["history"] = if busy {
                    json!({"error": busy_words()})
                } else {
                    let h = self
                        .perp_history(&http, endpoint, &market.name, *hours, interval, *step)
                        .await;
                    busy = h.busy;
                    funding_read |= h.funding_read;
                    candles_read |= h.candles_read;
                    h.value
                };
            }
            rows.push(row);
        }
        if funding_read {
            reads.push("fundingHistory");
        }
        if candles_read {
            reads.push("candleSnapshot");
        }
        let mut out = json!({
            "markets": rows,
            "provenance": {
                "source": data::SOURCE,
                "endpoint": endpoint,
                "reads": reads,
                "fetched_at": data::iso(fetched_at),
                "status": "indicative",
                "note": "Indicative market data from Hyperliquid, for research. It is not a confirmed fact: Orbit's limits and checks never use it, and prices move between this read and any order.",
            },
        });
        if predicted.is_none() {
            out["provenance"]["predicted_funding"] =
                json!("The next funding rate couldn't be read just now, so it is left out.");
        }
        if let Some(name) = &safe {
            out["safe"] = match &granted {
                Some(Granted::Unknown(words)) => {
                    json!({"name": name, "granted": "unknown", "note": words})
                }
                _ => json!({"name": name, "granted": "verified"}),
            };
        }
        // Compact, single-encoded.
        Ok(CallToolResult::success(vec![Content::text(
            serde_json::to_string(&out).unwrap_or_default(),
        )]))
    }

    /// Funding and candles for one market, one read each. A 429 skips the
    /// candle read and, through `busy`, every later market's reads.
    async fn perp_history(
        &self,
        http: &reqwest::Client,
        endpoint: &str,
        coin: &str,
        hours: u32,
        interval: &str,
        step: u64,
    ) -> History {
        let end = crate::reads::hypercore::now();
        let (f_start, f_short) =
            data::window_start(end, hours, 3_600_000, data::FUNDING_ROWS_PER_READ);
        let (c_start, c_short) = data::window_start(end, hours, step, data::CANDLES_AVAILABLE);
        let rate_limited =
            |r: &Result<Value, InfoFailure>| matches!(r, Err(InfoFailure::Refused(Some(429))));
        let got = data::fetch::funding(http, endpoint, coin, f_start, end).await;
        let mut busy = rate_limited(&got);
        let funding_read = got.is_ok();
        let funding = history_part(
            got,
            data::refusal_words,
            f_start,
            end,
            f_short.then_some(
                "Hyperliquid returns at most the latest 500 funding payments per read, so this starts later than asked.",
            ),
        );
        let mut candles_read = false;
        let candles = if busy {
            json!({"error": busy_words()})
        } else {
            let got = data::fetch::candles(http, endpoint, coin, interval, c_start, end).await;
            busy = rate_limited(&got);
            candles_read = got.is_ok();
            let mut c = history_part(
                got,
                data::candle_words,
                c_start,
                end,
                c_short.then_some(
                    "Hyperliquid serves only the latest 5000 candles, so this starts later than asked.",
                ),
            );
            if candles_read {
                c["interval"] = json!(interval);
            }
            c
        };
        History {
            value: json!({"hours": hours, "funding": funding, "candles": candles}),
            busy,
            funding_read,
            candles_read,
        }
    }
}

#[tool_router(router = perp_market_data_tool_router, vis = "pub(crate)")]
impl Service {
    #[tool(
        description = "READ. Hyperliquid perp market data for research, by symbol (\"ETH\") or exact MarketRef from search_perp_markets, up to 64 markets. Per market now: mark, oracle and mid price, premium and basis, hourly and annualised funding with the predicted next rate, open interest, 24h volume and max leverage. With safe, `granted` says whether that Safe may trade it. Optional history_hours adds funding payments (with an average) and candles at candle_interval (default 1h); funding covers at most the latest 500 payments, and a dense candle window can be too large to read, so ask for fewer hours or a wider interval. Fewer markets keep a history answer small. Values are indicative, with source and fetch time; Orbit's limits never use them. No signing or trading."
    )]
    pub(crate) async fn get_perp_market_data(
        &self,
        Parameters(args): Parameters<PerpMarketDataArgs>,
    ) -> Result<CallToolResult, McpError> {
        self.perp_market_data_at(args, &crate::reads::hypercore::info_url())
            .await
    }
}

#[cfg(test)]
#[path = "perp_market_data_tests.rs"]
mod tests;
