//! Circle CCTP v2 send side. The codec is re-exported from
//! `makinax::ext::bridges::cctp`; [`validate_route`] is shadowed to take this
//! product's signed [`Route`] and wording. [`Route`] and makinax's
//! [`CctpRoute`] share one serialized shape, with conversions here.

pub use makinax::ext::bridges::cctp::*;
pub use makinax::ext::{CctpCapabilities, CctpDeployment, CctpFinality, CctpRoute};

use alloy::primitives::{Address, U256};

use super::metadata::{Capabilities, Deployment, Finality, Route};
use crate::{Error, Result};

/// This product's wording for makinax's
/// [`ROUTE_TOKENS_OR_FINALITY_DIFFER`], in plain words.
pub const TOKENS_OR_FINALITY_DIFFER: &str = "This transfer doesn't match the route your packages \
     signed for these two networks: its token or its speed (standard or fast) is different. \
     Nothing was sent.";

/// makinax's error, in this product's words: the one CCTP refusal whose
/// neutral text differs is matched on the EXACT exported constant.
pub(crate) fn restore_product_wording(e: makinax::ext::Error) -> Error {
    match e {
        makinax::ext::Error::InvalidParams(m) if m == ROUTE_TOKENS_OR_FINALITY_DIFFER => {
            Error::InvalidParams(TOKENS_OR_FINALITY_DIFFER.into())
        }
        other => other.into(),
    }
}

/// Validate a CCTP send against a signed route and derive its path. The
/// route is validated as a signed-package fact first ([`Route::validate`]).
pub fn validate_route(
    route: &Route,
    input_token: Address,
    output_token: Address,
    input_amount: U256,
    min_output_amount: U256,
    finality: CctpFinality,
) -> Result<CctpSend> {
    route.validate().map_err(Error::InvalidParams)?;
    makinax::ext::bridges::cctp::validate_route(
        &CctpRoute::from(route),
        input_token,
        output_token,
        input_amount,
        min_output_amount,
        finality,
    )
    .map_err(restore_product_wording)
}

impl From<Finality> for CctpFinality {
    fn from(f: Finality) -> Self {
        match f {
            Finality::Standard => CctpFinality::Standard,
            Finality::Fast => CctpFinality::Fast,
        }
    }
}

impl From<CctpFinality> for Finality {
    fn from(f: CctpFinality) -> Self {
        match f {
            CctpFinality::Standard => Finality::Standard,
            CctpFinality::Fast => Finality::Fast,
        }
    }
}

impl From<&Deployment> for CctpDeployment {
    fn from(d: &Deployment) -> Self {
        let Deployment {
            domain,
            usdc,
            token_messenger,
            message_transmitter,
            registry,
            encoder,
            bridge_id,
            capabilities: Capabilities { standard, fast },
        } = d.clone();
        CctpDeployment {
            domain,
            usdc,
            token_messenger,
            message_transmitter,
            registry,
            encoder,
            bridge_id,
            capabilities: CctpCapabilities { standard, fast },
        }
    }
}

impl From<&CctpDeployment> for Deployment {
    fn from(d: &CctpDeployment) -> Self {
        let CctpDeployment {
            domain,
            usdc,
            token_messenger,
            message_transmitter,
            registry,
            encoder,
            bridge_id,
            capabilities: CctpCapabilities { standard, fast },
        } = d.clone();
        Deployment {
            domain,
            usdc,
            token_messenger,
            message_transmitter,
            registry,
            encoder,
            bridge_id,
            capabilities: Capabilities { standard, fast },
        }
    }
}

impl From<&Route> for CctpRoute {
    fn from(r: &Route) -> Self {
        let Route {
            from_chain,
            to_chain,
            source,
            destination,
            finality,
            message_sender,
        } = r;
        CctpRoute {
            from_chain: *from_chain,
            to_chain: *to_chain,
            source: source.into(),
            destination: destination.into(),
            finality: (*finality).into(),
            message_sender: *message_sender,
        }
    }
}

impl From<&CctpRoute> for Route {
    fn from(r: &CctpRoute) -> Self {
        let CctpRoute {
            from_chain,
            to_chain,
            source,
            destination,
            finality,
            message_sender,
        } = r;
        Route {
            from_chain: *from_chain,
            to_chain: *to_chain,
            source: source.into(),
            destination: destination.into(),
            finality: (*finality).into(),
            message_sender: *message_sender,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn deployment(domain: u32, byte: u8, fast: bool) -> Deployment {
        Deployment {
            domain,
            usdc: Address::repeat_byte(byte),
            token_messenger: Address::repeat_byte(byte + 1),
            message_transmitter: Address::repeat_byte(byte + 2),
            registry: Address::repeat_byte(byte + 3),
            encoder: Address::repeat_byte(byte + 4),
            bridge_id: 3,
            capabilities: Capabilities {
                standard: true,
                fast,
            },
        }
    }

    fn route(finality: Finality, sender: Option<Address>) -> Route {
        Route {
            from_chain: 8453,
            to_chain: 1,
            source: deployment(6, 0x10, true),
            destination: deployment(0, 0x40, false),
            finality,
            message_sender: sender,
        }
    }

    /// The conversion is lossless both ways, and the two types serialize to
    /// the SAME JSON — which is what lets a built call's recorded
    /// `cctp_route` and a persisted `PendingBridge` keep their exact shape.
    #[test]
    fn route_conversion_is_lossless_and_shape_identical() {
        for r in [
            route(Finality::Standard, None),
            route(Finality::Fast, Some(Address::repeat_byte(9))),
        ] {
            let neutral = CctpRoute::from(&r);
            assert_eq!(Route::from(&neutral), r, "round trip");
            assert_eq!(
                serde_json::to_string(&neutral).unwrap(),
                serde_json::to_string(&r).unwrap(),
                "same serialized shape"
            );
            let back: Route =
                serde_json::from_str(&serde_json::to_string(&neutral).unwrap()).unwrap();
            assert_eq!(back, r);
        }
    }

    /// makinax's structural check accepts exactly the routes the signed
    /// package check accepts, across every single-field defect.
    #[test]
    fn the_neutral_route_check_agrees_with_the_package_check() {
        let good = route(Finality::Standard, None);
        let mut cases = vec![good.clone()];
        let mut r = good.clone();
        r.from_chain = 0;
        cases.push(r);
        let mut r = good.clone();
        r.to_chain = 1 << 53;
        cases.push(r);
        let mut r = good.clone();
        r.to_chain = r.from_chain;
        cases.push(r);
        let mut r = good.clone();
        r.destination.domain = r.source.domain;
        cases.push(r);
        let mut r = good.clone();
        r.source.bridge_id = 1;
        cases.push(r);
        let mut r = good.clone();
        r.destination.encoder = Address::ZERO;
        cases.push(r);
        let mut r = good.clone();
        r.source.usdc = Address::ZERO;
        cases.push(r);
        let mut r = good.clone();
        r.finality = Finality::Fast;
        r.source.capabilities.fast = false;
        cases.push(r);
        let mut r = good;
        r.finality = Finality::Fast; // the source serves fast: valid
        cases.push(r);
        for r in cases {
            assert_eq!(
                r.validate().is_ok(),
                CctpRoute::from(&r).validate().is_ok(),
                "{r:?}"
            );
        }
    }

    /// The token/finality refusal uses this product's exact wording, and other
    /// errors pass through unchanged.
    #[test]
    fn validate_route_keeps_the_signed_path_wording() {
        let r = route(Finality::Standard, None);
        let e = validate_route(
            &r,
            Address::repeat_byte(0x99),
            r.destination.usdc,
            U256::from(1u64),
            U256::from(1u64),
            CctpFinality::Standard,
        )
        .unwrap_err();
        assert_eq!(
            e.to_string(),
            Error::InvalidParams(TOKENS_OR_FINALITY_DIFFER.into()).to_string()
        );
        let e = validate_route(
            &r,
            r.source.usdc,
            r.destination.usdc,
            U256::ZERO,
            U256::ZERO,
            CctpFinality::Standard,
        )
        .unwrap_err();
        assert!(
            e.to_string().contains("CCTP input amount must be positive"),
            "{e}"
        );
        // A route the package check refuses keeps the package check's text.
        let mut bad = r.clone();
        bad.source.bridge_id = 1;
        let e = validate_route(
            &bad,
            r.source.usdc,
            r.destination.usdc,
            U256::from(1u64),
            U256::from(1u64),
            CctpFinality::Standard,
        )
        .unwrap_err();
        assert_eq!(
            e.to_string(),
            Error::InvalidParams(bad.validate().unwrap_err()).to_string()
        );
        let ok = validate_route(
            &r,
            r.source.usdc,
            r.destination.usdc,
            U256::from(10u64),
            U256::from(10u64),
            CctpFinality::Standard,
        )
        .unwrap();
        assert!(ok.self_claim);
    }
}
