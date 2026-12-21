//! Orbit's CPace and key schedule against the page's own code: the vectors in
//! `testdata/portal-v1-pairing-vectors.json` were made by orbit-landing
//! 370d02d's cpace.js, pairing.js and bytes.js (node, WebCrypto), with fixed
//! scalars and nonces.

use super::*;
use crate::portal::cpace;
use crate::relay::PageTokens;
use curve25519_dalek::scalar::Scalar;
use serde_json::Value;

const FILE: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/testdata/portal-v1-pairing-vectors.json"
);

fn unhex(v: &Value) -> Vec<u8> {
    hex::decode(v.as_str().unwrap()).unwrap()
}

fn fixed<const N: usize>(v: &Value) -> [u8; N] {
    unhex(v).try_into().unwrap()
}

fn vectors() -> Value {
    serde_json::from_str(&std::fs::read_to_string(FILE).unwrap()).unwrap()
}

#[test]
fn the_constants_are_the_pages() {
    let v = vectors();
    assert_eq!(ci(), v["ci"].as_str().unwrap().as_bytes());
    let pv: Vec<u32> = serde_json::from_value(v["pv_list"].clone()).unwrap();
    assert_eq!(pv, PV_LIST);
    assert_eq!(serde_json::to_string(PV_LIST).unwrap(), "[1]");
}

#[test]
fn orbit_derives_what_the_page_derives() {
    let v = vectors();
    let cases = v["cases"].as_array().unwrap();
    assert!(cases.len() >= 2);
    for c in cases {
        let l: [u8; 32] = fixed(&c["L"]);
        let sid = PageTokens::code(&l).m;
        assert_eq!(
            hex::encode(sid),
            c["sid"].as_str().unwrap(),
            "{}",
            c["name"]
        );
        // The page is the initiator, Orbit the responder.
        let ya = Scalar::from_bytes_mod_order_wide(&fixed(&c["ya_wide"]));
        let yb = Scalar::from_bytes_mod_order_wide(&fixed(&c["yb_wide"]));
        let g = cpace::calculate_generator(&l, &ci(), &sid);
        let ya_share = cpace::scalar_mult(&ya, &g);
        let yb_share = cpace::scalar_mult(&yb, &g);
        assert_eq!(hex::encode(ya_share), c["Ya"].as_str().unwrap());
        assert_eq!(hex::encode(yb_share), c["Yb"].as_str().unwrap());
        let k = cpace::scalar_mult_vfy(&yb, &ya_share).unwrap();
        let isk = cpace::isk(&sid, k.as_slice(), &ya_share, b"", &yb_share, b"");
        assert_eq!(hex::encode(isk.as_slice()), c["ISK"].as_str().unwrap());

        let pv_text = c["pv_list_text"].as_str().unwrap();
        let th = transcript_hash(&sid, &ya_share, pv_text, &yb_share, 1);
        assert_eq!(hex::encode(th), c["th"].as_str().unwrap());
        assert_eq!(session_text(&th), c["session"].as_str().unwrap());

        let keys = SessionKeys::from_isk(isk);
        assert_eq!(
            hex::encode(keys.orbit_tag(&th)),
            c["orbit_tag"].as_str().unwrap()
        );
        assert!(keys.page_tag_ok(&th, &unhex(&c["page_tag"])));
        let mut bad = unhex(&c["page_tag"]);
        bad[0] ^= 1;
        assert!(!keys.page_tag_ok(&th, &bad));
        assert!(
            !keys.page_tag_ok(&th, &unhex(&c["orbit_tag"])),
            "the two tags differ"
        );

        // The page's sealed login (p2o, slot 2) opens under Orbit's code key, only there.
        let sealed = unhex(&c["login_sealed_p2o_seq2"]);
        assert_eq!(
            keys.open_code(&sid, 2, &sealed).unwrap().as_slice(),
            c["login_plain"].as_str().unwrap().as_bytes()
        );
        assert!(keys.open_code(&sid, 4, &sealed).is_none(), "another slot");
        let nonce: [u8; 12] = fixed(&c["code_nonce"]);
        assert_eq!(
            seal_with_nonce(
                &keys.kc,
                &code_aad(&sid, "p2o", 2),
                c["login_plain"].as_str().unwrap().as_bytes(),
                nonce
            ),
            sealed
        );

        // The pairing secret and its keys.
        let s = keys.pairing_secret();
        assert_eq!(hex::encode(s.as_slice()), c["S"].as_str().unwrap());
        let pk = PairingKeys::from_secret(&s);
        assert_eq!(
            hex::encode(pk.o2p.as_slice()),
            c["o2p_key"].as_str().unwrap()
        );
        let p2o = unhex(&c["p2o_sealed"]);
        let aad = c["p2o_aad"].as_str().unwrap().as_bytes();
        assert_eq!(
            pk.open_p2o(aad, &p2o).unwrap().as_slice(),
            c["p2o_plain"].as_str().unwrap().as_bytes()
        );
        assert!(pk.open_p2o(b"other", &p2o).is_none());
        // What Orbit seals for the page opens under the o2p key, not the p2o one.
        let out = pk.seal_o2p(b"snap", b"hello page");
        assert_eq!(
            open(&pk.o2p, b"snap", &out).unwrap().as_slice(),
            b"hello page"
        );
        assert!(open(&pk.p2o, b"snap", &out).is_none());
    }
}

#[test]
fn a_wrong_link_secret_gives_keys_that_do_not_confirm() {
    let v = vectors();
    let c = &v["cases"][0];
    let l: [u8; 32] = fixed(&c["L"]);
    let sid = PageTokens::code(&l).m;
    let ya = Scalar::from_bytes_mod_order_wide(&fixed(&c["ya_wide"]));
    let ya_share = cpace::scalar_mult(&ya, &cpace::calculate_generator(&l, &ci(), &sid));
    // Orbit with another L: its tag never verifies on the page's keys.
    let mut other = l;
    other[0] ^= 1;
    let orbit = cpace::Responder::start(&other, &ci(), &sid);
    let yb = orbit.share;
    let orbit_isk = orbit.finish(&sid, &ya_share).unwrap();
    let page_k = cpace::scalar_mult_vfy(&ya, &yb).unwrap();
    let page_isk = cpace::isk(&sid, page_k.as_slice(), &ya_share, b"", &yb, b"");
    assert_ne!(orbit_isk.as_slice(), page_isk.as_slice());
    let th = transcript_hash(&sid, &ya_share, "[1]", &yb, 1);
    let page_side = SessionKeys::from_isk(page_isk);
    let orbit_side = SessionKeys::from_isk(orbit_isk);
    let mut m = <HmacSha256 as Mac>::new_from_slice(page_side.ko.as_slice()).unwrap();
    m.update(b"orbit|");
    m.update(&th);
    assert!(m.verify_slice(&orbit_side.orbit_tag(&th)).is_err());
}

#[test]
fn a_short_or_tampered_body_does_not_open() {
    let key = [7u8; 32];
    let sealed = seal(&key, b"a", b"x");
    assert_eq!(sealed.len(), 12 + 1 + 16);
    assert!(open(&key, b"a", &sealed[..27]).is_none());
    let mut t = sealed.clone();
    t[13] ^= 1;
    assert!(open(&key, b"a", &t).is_none());
    // Each seal draws a fresh nonce.
    assert_ne!(seal(&key, b"a", b"x")[..12], sealed[..12]);
}
