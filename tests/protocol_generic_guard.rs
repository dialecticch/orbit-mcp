//! Orbit is protocol-generic. No protocol-specific instruction key may appear in
//! production `src/`: protocol data arrives as package vars and reviewed
//! templates, never as code.
//!
//! `erc4626` is exempt: it names an on-chain standard (the venue verifier a
//! curator declares), not a protocol.

use std::path::Path;

// Locates the pinned makinax sources (a git dependency) for the repo-wide walk.
#[path = "support/dep_sources.rs"]
mod dep_sources;

/// The hyphenated instruction-key shapes that used to be compiled into Orbit
/// (INSTRUCTION_MANIFEST / KNOWN_INSTRUCTION_KEYS / ERC4626_CLASS /
/// reconstruct match-arms); they must not reappear in production code.
const FORBIDDEN: &[&str] = &[
    "morpho-vault",
    "morpho-lend",
    "morpho-market",
    "aavev3-supply",
    "aavev3-borrow",
    "curve-v7",
    "convex-curve",
    "susds-vault",
];

fn scan(dir: &Path, hits: &mut Vec<String>) {
    for e in std::fs::read_dir(dir).unwrap().flatten() {
        let p = e.path();
        if p.is_dir() {
            // Skip the vendored owner web bundle and any target dirs.
            let name = p.file_name().unwrap().to_string_lossy().to_string();
            if name == "web" || name == "target" {
                continue;
            }
            scan(&p, hits);
            continue;
        }
        if p.extension().and_then(|x| x.to_str()) != Some("rs") {
            continue;
        }
        let body = std::fs::read_to_string(&p).unwrap();
        let mut in_tests = false;
        for (i, line) in body.lines().enumerate() {
            let t = line.trim_start();
            // Everything from the first test module to EOF is test code.
            if t.starts_with("#[cfg(test)]") || t.starts_with("mod tests") {
                in_tests = true;
            }
            if in_tests || t.starts_with("//") || t.starts_with("///") {
                continue;
            }
            for needle in FORBIDDEN {
                if line.contains(needle) {
                    hits.push(format!(
                        "{}:{}: `{needle}` — {}",
                        p.display(),
                        i + 1,
                        line.trim()
                    ));
                }
            }
        }
    }
}

#[test]
fn no_protocol_specific_instruction_keys_in_production_code() {
    let manifest_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
    let mut hits = Vec::new();
    scan(&manifest_dir.join("src"), &mut hits);
    // The property is repo-wide: chain code that moved into makinax must
    // stay just as protocol-generic as it was in src/. makinax is a pinned
    // git dependency, read from cargo's checkout of that rev.
    scan(&dep_sources::makinax_src(), &mut hits);
    scan(&dep_sources::server_src(), &mut hits);
    assert!(
        hits.is_empty(),
        "protocol-specific instruction keys in production code (adding \
         a protocol must not need a .rs edit — data comes from packages + \
         reviewed templates):\n  {}",
        hits.join("\n  ")
    );
}
