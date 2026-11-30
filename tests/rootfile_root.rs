//! The merkle root computed from a transpiler-generated rootfile equals the root in its header.
//! Pins leaf format and tree construction. The fixture carries a placeholder Safe, so its root is
//! the fixture's own; with the machine's Safe in its place it is the on-chain `allowedInstrRoot`,
//! which `tests/e2e_mainnet.rs` checks against the chain.

use alloy::primitives::{B256, keccak256};
use orbit_mcp::{instructions::InstructionLibrary, settings::RootfileSource};

fn fixture_path() -> String {
    format!(
        "{}/tests/fixtures/uniswap-x-filler-20260617.toml",
        env!("CARGO_MANIFEST_DIR")
    )
}

#[tokio::test]
async fn fixture_rootfile_reproduces_onchain_root() {
    let lib = InstructionLibrary::load(&RootfileSource::Local(fixture_path().into()))
        .await
        .expect("fixture rootfile loads");
    assert_eq!(lib.count(), 35);
    assert_eq!(
        format!("{:?}", lib.root()),
        "0x94cb71c3d3aa956153d5b7d6ecd2126bd8c35b144faec3c8af52c9028a5830df",
        "library root must match the transpiler-generated header root"
    );
}

/// `rootfile_pin` is enforced at startup: a machine whose rootfile computes a
/// different root than the pin must refuse to boot (this catches linking the
/// wrong chain's rootfile), and a correct pin must not.
#[tokio::test]
async fn rootfile_pin_gate() {
    use orbit_mcp::{settings::Settings, tools::Service};
    let dir = tempfile::tempdir().unwrap();
    let mk = |pin: &str, db: &str| {
        format!(
            r#"
[mcp]
position_index_db = "{db}"

[rpc_urls]
mainnet = "http://127.0.0.1:1"

[safes.demo]
chain = "mainnet"
safe = "0x0000000000000000000000000000000000000001"
module = "0x0000000000000000000000000000000000000002"
rootfile = "local:{rootfile}"
rootfile_pin = "{pin}"
"#,
            rootfile = fixture_path(),
        )
    };

    // The test's own state dir: the suite never writes $HOME/.orbit.
    let isolate = |mut s: Settings| {
        s.state_dir = Some(dir.path().to_path_buf());
        s.mcp.audit_log = dir.path().join("audit.jsonl");
        s
    };
    let bad: Settings = isolate(
        toml::from_str(&mk(
            "0x0000000000000000000000000000000000000000000000000000000000000bad",
            &dir.path().join("bad.db").display().to_string(),
        ))
        .unwrap(),
    );
    let err = match Service::new(bad).await {
        Ok(_) => panic!("pin mismatch must refuse to boot"),
        Err(e) => e,
    };
    assert!(err.to_string().contains("rootfile_pin"), "err: {}", err);

    let good: Settings = isolate(
        toml::from_str(&mk(
            "0x94cb71c3d3aa956153d5b7d6ecd2126bd8c35b144faec3c8af52c9028a5830df",
            &dir.path().join("good.db").display().to_string(),
        ))
        .unwrap(),
    );
    Service::new(good).await.expect("matching pin must boot");
}

/// Our loading path must agree with the transpiler crate's own end-to-end API
/// (`Rootfile::root()`), and every action's proof must verify against the
/// root under the on-chain rules (sorted-pair keccak over leaf = keccak(inner)).
#[tokio::test]
async fn library_agrees_with_transpiler_rootfile_api_and_proofs_verify() {
    let raw = std::fs::read_to_string(fixture_path()).unwrap();
    let rootfile: transpiler::types::Rootfile = toml::from_str(&raw).unwrap();
    let lib = InstructionLibrary::load(&RootfileSource::Local(fixture_path().into()))
        .await
        .unwrap();
    assert_eq!(lib.root(), rootfile.root());

    // MerkleProof.verify semantics: fold sorted-pair keccak from the leaf up.
    fn hash_pair(a: B256, b: B256) -> B256 {
        let (lo, hi) = if a <= b { (a, b) } else { (b, a) };
        let mut buf = [0u8; 64];
        buf[..32].copy_from_slice(lo.as_slice());
        buf[32..].copy_from_slice(hi.as_slice());
        keccak256(buf)
    }
    for action in lib.iter() {
        let mut cur = action.leaf_hash; // on-chain leaf = keccak(inner)
        for sib in &action.proof {
            cur = hash_pair(cur, *sib);
        }
        assert_eq!(
            cur,
            lib.root(),
            "proof for {} does not verify",
            action.qualified_name
        );
    }
}
