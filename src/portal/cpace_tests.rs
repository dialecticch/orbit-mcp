//! draft-irtf-cfrg-cpace-21 appendix A.1 and B.3 (ristretto255, SHA-512):
//! the same values the page's test/portal/cpace.test.mjs checks.

use super::*;

fn unhex(h: &str) -> Vec<u8> {
    hex::decode(h.split_whitespace().collect::<String>()).unwrap()
}

fn scalar_le(h: &str) -> Scalar {
    Scalar::from_bytes_mod_order(unhex(h).try_into().unwrap())
}

const PRS: &[u8] = b"Password";
const CI: &str = "0b415f696e69746961746f720b425f726573706f6e646572";
const SID: &str = "7e4b4791d6a8ef019b936c79fb7f2c57";
const YA_SCALAR: &str = "da3d23700a9e5699258aef94dc060dfda5ebb61f02a5ea77fad53f4ff0976d08";
const YB_SCALAR: &str = "d2316b454718c35362d83d69df6320f38578ed5984651435e2949762d900b80d";

#[test]
fn the_length_prefix_matches_a_1() {
    assert_eq!(hex::encode(prepend_len(b"")), "00");
    assert_eq!(hex::encode(prepend_len(b"1234")), "0431323334");
    assert_eq!(&hex::encode(prepend_len(&[0u8; 128]))[..4], "8001");
    assert_eq!(
        hex::encode(lv_cat(&[b"1234", b"5", b"", b"678"])),
        "043132333401350003363738"
    );
}

#[test]
fn the_draft_b_3_vectors_hold() {
    let ci = unhex(CI);
    let sid = unhex(SID);
    let gs = generator_string(DSI, PRS, &ci, &sid);
    assert_eq!(gs.len(), 170);
    assert_eq!(
        hex::encode(gs.as_slice()),
        format!(
            "11435061636552697374726574746f3235350850617373776f726464{}180b415f696e69746961746f720b425f726573706f6e646572107e4b4791d6a8ef019b936c79fb7f2c57",
            "00".repeat(100)
        )
    );
    let g = calculate_generator(PRS, &ci, &sid);
    assert_eq!(
        hex::encode(g.compress().to_bytes()),
        "222b6b195fe84b1652badb6f6a3ae3d24341e7306967f0b8115b40d5698c7e56"
    );
    let ya = scalar_le(YA_SCALAR);
    let yb = scalar_le(YB_SCALAR);
    let ya_share = scalar_mult(&ya, &g);
    let yb_share = scalar_mult(&yb, &g);
    assert_eq!(
        hex::encode(ya_share),
        "d6bac480f2c386c394efc7c47adb9925dcd2630b64f240c50f8d0eec482b9157"
    );
    assert_eq!(
        hex::encode(yb_share),
        "3ea7e0b19560d7c0b0f5734f63b955286dfa8232b5ebe63324e2d9e7433f7258"
    );
    let k = scalar_mult_vfy(&ya, &yb_share).unwrap();
    assert_eq!(
        hex::encode(k.as_slice()),
        "80b69a8a76457ab6a4d7f887a4bf6b55a2f80ac19c333f917a05fc9887c8b40f"
    );
    assert_eq!(
        scalar_mult_vfy(&yb, &ya_share).unwrap().as_slice(),
        k.as_slice()
    );
    let isk = isk(&sid, k.as_slice(), &ya_share, b"ADa", &yb_share, b"ADb");
    assert_eq!(
        hex::encode(isk.as_slice()),
        "b69effbf61b51d56401c0f65601abe428de8206feaaf0e32198896dcae7b35cd2b38950a39dfd5d4a79164614c2984f7daa460b588c1e80c3fa2068af7900447"
    );
    // Orbit's responder with the draft's scalar gives the draft's share.
    let r = Responder::from_scalar(PRS, &ci, &sid, yb);
    assert_eq!(r.share, yb_share);
}

#[test]
fn an_invalid_or_identity_share_is_refused() {
    let y = scalar_le(YA_SCALAR);
    // The identity's encoding.
    assert!(scalar_mult_vfy(&y, &[0u8; 32]).is_none());
    // Not a canonical encoding (and not a field element).
    assert!(scalar_mult_vfy(&y, &[0xff; 32]).is_none());
    // A non-canonical variant of a valid point: the top bit set.
    let mut g = calculate_generator(PRS, &unhex(CI), &unhex(SID))
        .compress()
        .to_bytes();
    g[31] |= 0x80;
    assert!(scalar_mult_vfy(&y, &g).is_none());
    // Wrong lengths.
    assert!(scalar_mult_vfy(&y, &[1u8; 31]).is_none());
    assert!(scalar_mult_vfy(&y, &[1u8; 33]).is_none());
    // A responder refuses them too.
    let r = Responder::start(PRS, &unhex(CI), &unhex(SID));
    assert!(r.finish(&unhex(SID), &[0u8; 32]).is_none());
}

#[test]
fn a_zero_draw_is_drawn_again() {
    // ℓ itself reduces to zero; the second draw is 1.
    let ell: [u8; 32] = Scalar::ZERO.to_bytes();
    let mut calls = 0;
    let s = sample_scalar(|b| {
        calls += 1;
        *b = [0u8; 64];
        if calls == 1 {
            b[..32].copy_from_slice(&ell);
        } else {
            b[0] = 1;
        }
    });
    assert_eq!(calls, 2);
    assert_eq!(*s, Scalar::ONE);
}

#[test]
fn both_sides_agree_and_a_wrong_secret_does_not() {
    let ci = unhex(CI);
    let sid = unhex(SID);
    // The page's side, done here with the same primitives.
    let g = calculate_generator(PRS, &ci, &sid);
    let ya = sample_scalar(|b| {
        use rand::RngCore;
        rand::rngs::OsRng.fill_bytes(b)
    });
    let ya_share = scalar_mult(&ya, &g);
    let orbit = Responder::start(PRS, &ci, &sid);
    let yb_share = orbit.share;
    let page_isk = isk(
        &sid,
        scalar_mult_vfy(&ya, &yb_share).unwrap().as_slice(),
        &ya_share,
        b"",
        &yb_share,
        b"",
    );
    assert_eq!(
        orbit.finish(&sid, &ya_share).unwrap().as_slice(),
        page_isk.as_slice()
    );
    // An attacker without the secret gets a different key.
    let evil = Responder::start(b"Passw0rd", &ci, &sid);
    let yb_evil = evil.share;
    let page_with_evil = isk(
        &sid,
        scalar_mult_vfy(&ya, &yb_evil).unwrap().as_slice(),
        &ya_share,
        b"",
        &yb_evil,
        b"",
    );
    assert_ne!(
        evil.finish(&sid, &ya_share).unwrap().as_slice(),
        page_with_evil.as_slice()
    );
}
