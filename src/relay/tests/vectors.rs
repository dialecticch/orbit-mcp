//! The shared test vectors (protocol 1.7). Runs every vector file present:
//! Orbit's own `relay-v1-vectors.json` (made by `scripts/relay-vectors.py`
//! from the spec alone) and the relay's provisional file.

use crate::relay::envelope::{Dir, LinkKeys, token_hash};
use crate::relay::link::{self, LinkError};
use crate::relay::{PendingReturn, open_answer};
use serde_json::Value;

const FILES: [&str; 2] = [
    concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/testdata/relay-v1-vectors.json"
    ),
    concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/testdata/relay-v1-vectors.provisional.json"
    ),
];

fn files() -> Vec<Value> {
    let found: Vec<Value> = FILES
        .iter()
        .filter_map(|f| std::fs::read_to_string(f).ok())
        .map(|s| serde_json::from_str(&s).unwrap())
        .collect();
    assert!(!found.is_empty(), "no vector file");
    found
}

fn h(v: &Value, k: &str) -> Vec<u8> {
    hex::decode(v[k].as_str().unwrap_or_else(|| panic!("{k}"))).unwrap()
}

fn arr<const N: usize>(b: Vec<u8>) -> [u8; N] {
    b.try_into().unwrap()
}

fn pending(v: &Value, case: &Value) -> PendingReturn {
    PendingReturn::from_link(
        case["fragment"].as_str().unwrap(),
        arr(h(v, "t_o")),
        u64::MAX,
    )
    .unwrap()
}

#[test]
fn keys_tokens_and_aad_match() {
    for v in files() {
        let k: [u8; 32] = arr(h(&v, "K"));
        let keys = LinkKeys::derive(&k);
        assert_eq!(keys.m.to_vec(), h(&v, "m"));
        assert_eq!(keys.k_p2o.to_vec(), h(&v, "k_p2o"));
        assert_eq!(keys.k_o2p.to_vec(), h(&v, "k_o2p"));
        assert_eq!(keys.w.to_vec(), h(&v, "w"));
        assert_eq!(keys.rd.to_vec(), h(&v, "rd"));
        assert_eq!(token_hash(&keys.w), v["sha256_w"]);
        assert_eq!(token_hash(&keys.rd), v["sha256_rd"]);
        assert_eq!(token_hash(&arr(h(&v, "t_o"))), v["sha256_t_o"]);
        assert_eq!(keys.aad(Dir::P2o, 1), h(&v, "aad_p2o_seq1"));
        assert_eq!(keys.aad(Dir::P2o, 2), h(&v, "aad_p2o_seq2"));
    }
}

#[test]
fn link_parts_request_hash_and_sealed_answers_match() {
    for v in files() {
        let k: [u8; 32] = arr(h(&v, "K"));
        let nonce: [u8; 12] = arr(h(&v, "nonce"));
        let keys = LinkKeys::derive(&k);
        for case in v["cases"].as_array().unwrap() {
            let frag = case["fragment"].as_str().unwrap();
            let (request, k2) = link::split_r(frag).unwrap();
            assert_eq!(k2, k);
            assert_eq!(link::attach_r(request, &k).unwrap(), frag);
            assert_eq!(link::request_hash(request), case["request_hash"]);
            let plain = case["plaintext"].as_str().unwrap().as_bytes();
            let sealed = h(case, "sealed_p2o_seq1");
            assert_eq!(keys.seal_with_nonce(Dir::P2o, 1, plain, nonce), sealed);
            let a =
                open_answer(&pending(&v, case), 1, &sealed).expect("the vector answer is accepted");
            assert_eq!(a.kind, case["kind"]);
            assert_eq!(a.seq, 1);
        }
        let receipt = v["receipt_plaintext"].as_str().unwrap().as_bytes();
        assert_eq!(
            keys.seal_with_nonce(Dir::O2p, 1, receipt, nonce),
            h(&v, "sealed_o2p_seq1")
        );
    }
}

#[test]
fn negative_vectors_all_fail() {
    for v in files() {
        let keys = LinkKeys::derive(&arr(h(&v, "K")));
        let nonce: [u8; 12] = arr(h(&v, "nonce"));
        let cases = v["cases"].as_array().unwrap();
        let (case, other) = (&cases[0], &cases[1]);
        let p = pending(&v, case);
        let sealed = h(case, "sealed_p2o_seq1");

        let mut flipped = sealed.clone();
        *flipped.last_mut().unwrap() ^= 1;
        assert!(open_answer(&p, 1, &flipped).is_none(), "tag flipped");
        assert!(open_answer(&p, 2, &sealed).is_none(), "seq changed");
        assert!(
            keys.open(Dir::O2p, 1, &sealed).is_none(),
            "direction swapped"
        );

        let other_k: [u8; 32] = std::array::from_fn(|i| 0xff - i as u8);
        let (req, _) = link::split_r(case["fragment"].as_str().unwrap()).unwrap();
        let other_m =
            PendingReturn::from_link(&link::attach_r(req, &other_k).unwrap(), [0; 32], u64::MAX)
                .unwrap();
        assert!(
            open_answer(&other_m, 1, &sealed).is_none(),
            "m from another K"
        );

        // An answer naming the other link's request, sealed for this mailbox.
        let moved = case["plaintext"].as_str().unwrap().replace(
            case["request_hash"].as_str().unwrap(),
            other["request_hash"].as_str().unwrap(),
        );
        let s = keys.seal_with_nonce(Dir::P2o, 1, moved.as_bytes(), nonce);
        assert!(
            open_answer(&p, 1, &s).is_none(),
            "request_hash of another link"
        );

        let plain = case["plaintext"].as_str().unwrap();
        let extra = plain.replacen('}', r#","x":1}"#, 1);
        let s = keys.seal_with_nonce(Dir::P2o, 1, extra.as_bytes(), nonce);
        assert!(open_answer(&p, 1, &s).is_none(), "extra JSON key");
        let reordered = plain
            .replacen(r#"{"v":1,"kind""#, r#"{"kind""#, 1)
            .replacen('}', r#","v":1}"#, 1);
        assert!(serde_json::from_str::<Value>(&reordered).is_ok());
        let s = keys.seal_with_nonce(Dir::P2o, 1, reordered.as_bytes(), nonce);
        assert!(open_answer(&p, 1, &s).is_none(), "keys out of order");

        let frag = case["fragment"].as_str().unwrap();
        let (req, k) = link::split_r(frag).unwrap();
        let r = &frag[req.len()..];
        assert_eq!(
            link::split_r(&format!("{req}{r}&x=1")),
            Err(LinkError::RPlacement),
            "r not last"
        );
        assert_eq!(
            link::split_r(&format!("{req}{r}{r}")),
            Err(LinkError::RPlacement),
            "r twice"
        );
        assert_eq!(
            link::split_r(&frag[..frag.len() - 1]),
            Err(LinkError::RLength),
            "r 42"
        );
        assert_eq!(
            link::split_r(&format!("{frag}A")),
            Err(LinkError::RLength),
            "r 44"
        );
        assert_eq!(link::attach_r(frag, &k), Err(LinkError::AlreadyHasR));
    }
}
