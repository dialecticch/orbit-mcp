//! The portal mailbox addressing (protocol 4.1a(c), 4.1a(d)) against the
//! page's own vectors (`testdata/portal-v1-mailbox-vectors.json`, made by the
//! page's pairing.js and carried over from the orbit-relay client).

use crate::relay::PageTokens;
use crate::relay::envelope::token_hash;
use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD as B64;
use serde_json::Value;

const FILE: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/testdata/portal-v1-mailbox-vectors.json"
);

fn arr<const N: usize>(v: &Value) -> [u8; N] {
    hex::decode(v.as_str().unwrap())
        .unwrap()
        .try_into()
        .unwrap()
}

fn check(t: &PageTokens, want: &Value) {
    assert_eq!(hex::encode(t.m), want["m"].as_str().unwrap());
    assert_eq!(B64.encode(t.m), want["mailbox_header"].as_str().unwrap());
    assert_eq!(hex::encode(t.w), want["w"].as_str().unwrap());
    assert_eq!(hex::encode(t.rd), want["rd"].as_str().unwrap());
    assert_eq!(token_hash(&t.w), want["write_sha256"].as_str().unwrap());
    assert_eq!(token_hash(&t.rd), want["read_sha256"].as_str().unwrap());
}

#[test]
fn the_portal_mailboxes_are_addressed_as_the_page_addresses_them() {
    let v: Value = serde_json::from_str(&std::fs::read_to_string(FILE).unwrap()).unwrap();
    let cases = v["cases"].as_array().unwrap();
    assert!(cases.len() >= 2);
    for case in cases {
        check(&PageTokens::code(&arr::<32>(&case["L"])), &case["code"]);
        check(&PageTokens::inbox(&arr::<32>(&case["S"])), &case["inbox"]);
    }
}
