//! Secret scan over `tests/fixtures/real/**` with a positive control proving the guard fails on a
//! planted key-shaped string.
//!
//! Scans for RPC keys in URL paths or queries and bare credentials; the generic endpoint detector
//! would flag the public hosts that provenance notes name.

use std::path::Path;

const KEY_MARKERS: &[&str] = &[
    "alchemy.com/v2/",
    "alchemy.com/v3/",
    "infura.io/v3/",
    "infura.io/v2/",
    "quiknode.pro/",
    "gateway.tenderly.co/",
    "/v2/",
    "/v3/",
    "apikey",
    "api_key",
    "x-api-key",
    "authorization:",
    "bearer ",
    "private_key",
    "passphrase",
];

/// Every `.json`/`.md` file under `dir`, recursively.
fn scan_files(dir: &Path, out: &mut Vec<std::path::PathBuf>) {
    for entry in std::fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            scan_files(&path, out);
        } else if path
            .extension()
            .is_some_and(|e| e == "json" || e == "md" || e == "txt")
        {
            out.push(path);
        }
    }
}

/// `None` when clean; `Some(marker)` for the first key-shaped marker found,
/// case-insensitively.
fn find_key_marker(text: &str) -> Option<&'static str> {
    let lower = text.to_lowercase();
    KEY_MARKERS
        .iter()
        .find(|marker| lower.contains(&marker.to_lowercase()))
        .copied()
}

fn fixtures_real_dir() -> std::path::PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("fixtures")
        .join("real")
}

#[test]
fn the_real_fixture_corpus_carries_no_key_shaped_string() {
    let mut files = Vec::new();
    scan_files(&fixtures_real_dir(), &mut files);
    assert!(!files.is_empty(), "the corpus directory must not be empty");
    for path in &files {
        let text = std::fs::read_to_string(path).unwrap();
        assert!(
            find_key_marker(&text).is_none(),
            "{}: carries a key-shaped marker — this must never be committed",
            path.display()
        );
    }
}

/// Positive control: the guard must fail on a key-shaped string (pattern from
/// `tests/fixtures/redact-adversarial-cases.txt`).
#[test]
fn the_guard_fails_on_a_planted_key_shaped_string() {
    let planted = "https://eth-mainnet.g.alchemy.com/v2/K9x7Abc123Def456Ghi";
    assert!(find_key_marker(planted).is_some(), "{planted}");

    let also_planted = "Authorization: Bearer sk-not-a-real-key-but-key-shaped";
    assert!(find_key_marker(also_planted).is_some());

    // Clean provenance prose must not trip the guard.
    let clean = "Captured read-only from https://ethereum-rpc.publicnode.com \
                 and https://api.hyperliquid.xyz/info, no RPC key.";
    assert_eq!(find_key_marker(clean), None, "{clean}");
}
