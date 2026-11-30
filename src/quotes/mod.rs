//! Swap quoting. The quote types, adapter trait, best-quote selection and the Kyber
//! adapter live in `makinax::ext` and are re-exported here; this module adds the
//! stateful [`QuoteStore`] (`crate::quote_store`) and the client name sent to aggregators.

pub use makinax::ext::fetch::{classify_quote_error, quote_all};
pub use makinax::ext::{
    Quote, QuoteAdapter, QuoteRequest, QuoteSummary, best_quote, default_adapters,
    default_adapters_named, min_out_for,
};

pub mod kyber {
    pub use makinax::ext::fetch::Kyber;
}

pub use crate::quote_store::{QuoteStore, StoredQuote};

/// The client name sent to the aggregators: the HTTP `User-Agent` on every
/// adapter call and KyberSwap's `source` field. Vendors may key rate limits or
/// attribution on it, so it is pinned (see the test below).
pub const CLIENT_NAME: &str = "orbit-mcp";

/// This product's adapter list: Kyber only. The Odos adapter is compiled into
/// makinax through the neutral MCP server's features and is switched off here by config.
pub fn product_adapters() -> Vec<std::sync::Arc<dyn QuoteAdapter>> {
    default_adapters_named(
        &makinax::ext::FetchConfig {
            odos: Some(false),
            ..Default::default()
        },
        CLIENT_NAME,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What reaches the wire is byte-for-byte the User-Agent and the build request's `source`.
    #[test]
    fn the_vendor_client_name_reaches_the_wire_unchanged() {
        let headers = kyber::Kyber::new(CLIENT_NAME).headers();
        assert_eq!(
            headers.get("user-agent").and_then(|v| v.to_str().ok()),
            Some("orbit-mcp")
        );
        let req = QuoteRequest {
            chain: "base",
            input_token: alloy::primitives::Address::repeat_byte(1),
            output_token: alloy::primitives::Address::repeat_byte(2),
            input_amount: alloy::primitives::U256::from(3u64),
            slippage_bps: 50,
            module: alloy::primitives::Address::repeat_byte(9),
        };
        let body = kyber::Kyber::new(CLIENT_NAME).build_body(&serde_json::json!({}), &req);
        assert_eq!(body["source"], "orbit-mcp");
        let names: Vec<_> = product_adapters().iter().map(|a| a.name()).collect();
        assert_eq!(names, ["kyber"], "Odos is retired (D23)");
    }
}
