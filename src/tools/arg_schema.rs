//! Schema types for arguments whose Rust type already says more than `String`.
//!
//! `Address` and `B256` do not implement `JsonSchema`, so these schemas
//! publish the exact hex shape (forty or sixty-four digits) instead of a bare
//! "string".
//!
//! The patterns describe the parser: alloy takes lowercase, uppercase and
//! EIP-55 mixed case, with or without the `0x` prefix, so the schema must not
//! be stricter. `an_address_argument_says_it_is_an_address` holds the pattern
//! and the parser together on a table of both.

use schemars::{JsonSchema, Schema, SchemaGenerator, json_schema};
use std::borrow::Cow;

/// 40 hex digits, any case, `0x` optional -- exactly what alloy parses.
pub const ADDRESS_PATTERN: &str = "^(0x)?[0-9a-fA-F]{40}$";
/// 64 hex digits, any case, `0x` optional -- exactly what alloy parses.
pub const B256_PATTERN: &str = "^(0x)?[0-9a-fA-F]{64}$";

/// Schema for a field parsed as an `alloy::primitives::Address`.
pub struct EvmAddress;

impl JsonSchema for EvmAddress {
    fn schema_name() -> Cow<'static, str> {
        "EvmAddress".into()
    }
    fn schema_id() -> Cow<'static, str> {
        "makinax::EvmAddress".into()
    }
    fn json_schema(_: &mut SchemaGenerator) -> Schema {
        json_schema!({
            "type": "string",
            "pattern": ADDRESS_PATTERN,
            "description": "A 20-byte EVM address as hex, e.g. 0x5aFE00000000000000000000000000000000A001. Any case; the 0x prefix is optional.",
        })
    }
}

/// Schema for a field parsed as an `alloy::primitives::B256` — a 32-byte id
/// or hash.
pub struct Bytes32;

impl JsonSchema for Bytes32 {
    fn schema_name() -> Cow<'static, str> {
        "Bytes32".into()
    }
    fn schema_id() -> Cow<'static, str> {
        "makinax::Bytes32".into()
    }
    fn json_schema(_: &mut SchemaGenerator) -> Schema {
        json_schema!({
            "type": "string",
            "pattern": B256_PATTERN,
            "description": "A 32-byte value as hex, e.g. a transaction hash or an artifact id. Any case; the 0x prefix is optional.",
        })
    }
}

/// Schema for `execute_action`'s `sim_receipt`: the receipt id, or the
/// whole `sim_receipt` object `simulate_action` returns, passed back as is.
pub struct SimReceipt;

impl JsonSchema for SimReceipt {
    fn schema_name() -> Cow<'static, str> {
        "SimReceipt".into()
    }
    fn schema_id() -> Cow<'static, str> {
        "makinax::SimReceipt".into()
    }
    fn json_schema(_: &mut SchemaGenerator) -> Schema {
        json_schema!({
            "description": "The sim_receipt from simulate_action: its id string, or the whole sim_receipt object as returned.",
            "anyOf": [
                {"type": "string"},
                {
                    "type": "object",
                    "properties": {
                        "id": {"type": "string"},
                        "issued_block": {"type": "integer"},
                        "valid_for_s": {"type": "integer"}
                    },
                    "required": ["id"]
                }
            ]
        })
    }
}

/// The message for a `sim_receipt` that is neither form, naming the field.
pub const SIM_RECEIPT_SHAPE: &str = "sim_receipt must be the receipt from simulate_action: pass its `sim_receipt` object as returned, or its `sim_receipt.id` string";

/// Deserialize `sim_receipt` from the id string or the receipt object.
pub fn sim_receipt_id<'de, D: serde::Deserializer<'de>>(d: D) -> Result<String, D::Error> {
    use serde::{Deserialize, de::Error};
    match serde_json::Value::deserialize(d)? {
        serde_json::Value::String(id) => Ok(id),
        serde_json::Value::Object(map) => match map.get("id") {
            Some(serde_json::Value::String(id)) => Ok(id.clone()),
            _ => Err(D::Error::custom(SIM_RECEIPT_SHAPE)),
        },
        _ => Err(D::Error::custom(SIM_RECEIPT_SHAPE)),
    }
}

#[cfg(test)]
mod sim_receipt_tests {
    #[derive(serde::Deserialize, Debug)]
    struct Args {
        #[serde(deserialize_with = "super::sim_receipt_id")]
        sim_receipt: String,
    }
    fn parse(v: serde_json::Value) -> Result<String, String> {
        serde_json::from_value::<Args>(serde_json::json!({ "sim_receipt": v }))
            .map(|a| a.sim_receipt)
            .map_err(|e| e.to_string())
    }

    /// The receipt object simulate_action returns is accepted as is,
    /// and a wrong shape names the field to pass.
    #[test]
    fn sim_receipt_takes_the_id_or_the_object_simulate_returns() {
        assert_eq!(parse(serde_json::json!("sr_1")).unwrap(), "sr_1");
        assert_eq!(
            parse(serde_json::json!({"id": "sr_1", "issued_block": 10, "valid_for_s": 40}))
                .unwrap(),
            "sr_1"
        );
        for bad in [
            serde_json::json!({"issued_block": 10}),
            serde_json::json!(7),
            serde_json::json!({"id": 7}),
        ] {
            let e = parse(bad).unwrap_err();
            assert!(e.contains("sim_receipt.id"), "{e}");
        }
    }
}
