//! The owner page must name every policy-bearing field of the document it is
//! asking someone to sign.
//!
//! The plain-language rows are rendered server-side by `src/owner/rows.rs` from
//! the policy engine's own types. The field-set guard and the check that a row is
//! emitted with the right polarity live in-crate (`owner::cc132_a4_renderer`);
//! these tests only read files, so they build under both feature sets.

use std::path::PathBuf;

fn renderer_src() -> String {
    let p: PathBuf = [env!("CARGO_MANIFEST_DIR"), "src/owner/rows.rs"]
        .iter()
        .collect();
    std::fs::read_to_string(&p).unwrap_or_else(|e| panic!("read {}: {e}", p.display()))
}

/// The retired spelling must not survive anywhere in the renderer: the Rust
/// refuses a document carrying `deny_debt_positions`, so there is no fallback
/// that reads the old key.
#[test]
fn the_renderer_does_not_read_a_retired_key() {
    let src = renderer_src();
    for line in src.lines() {
        let code = line.trim_start();
        if code.starts_with("//") || code.starts_with('*') {
            continue; // the comment explaining the rename is allowed to name it
        }
        assert!(
            !code.contains("deny_debt_positions"),
            "the renderer still reads the retired key, which the Rust refuses to load: {code}"
        );
    }
}

/// The built bundle is what the owner page serves and it is checked in, so a
/// source fix that is never rebuilt changes nothing. A current bundle consumes
/// `rows_error` (which only the new source references) and carries no TOML
/// parser. CI's `owner-page` job gates staleness in general; this is the cheap
/// local half.
#[test]
fn the_shipped_bundle_was_rebuilt_after_the_renderer_moved() {
    let p: PathBuf = [env!("CARGO_MANIFEST_DIR"), "src/owner/web/dist/index.html"]
        .iter()
        .collect();
    let Ok(bundle) = std::fs::read_to_string(&p) else {
        eprintln!(
            "NOTE: no built bundle at {} — the owner page bundle was NOT checked.",
            p.display()
        );
        return;
    };
    assert!(
        !bundle.contains("deny_debt_positions"),
        "the SHIPPED owner-page bundle still reads the retired key — a green diff over an \
         unchanged artifact."
    );
    assert!(
        bundle.contains("rows_error"),
        "the shipped bundle does not consume the server-rendered rows, so it was built from the \
         source that parsed the mandate itself: run scripts/build-owner-page.sh and commit dist/"
    );
    assert!(
        !bundle.contains("smol-toml"),
        "a TOML parser is back in the SHIPPED bundle — a second reader of the policy document is \
         what once hid a G1 mandate's caps from the owner signing them"
    );
}
