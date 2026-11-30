//! `docs/mandate.md` is the spec of record: every TOML example in it is loaded through the real
//! parsers, so a field rename that misses the docs turns this red.
#![cfg(feature = "write")]

use orbit_mcp::policy::{
    global::{parse_global, validate_global},
    mandate::{parse_mandate, validate_mandate},
};

const SPEC: &str = include_str!("../docs/mandate.md");

/// Every ```toml fenced block, tagged with the line it opens on so a failure
/// names a place in the file rather than an index into a list.
fn toml_blocks() -> Vec<(usize, String)> {
    let mut out = Vec::new();
    let mut open: Option<(usize, Vec<String>)> = None;
    for (i, line) in SPEC.lines().enumerate() {
        let fence = line.trim_start().starts_with("```");
        match open.take() {
            None => {
                if fence && line.trim_start().starts_with("```toml") {
                    open = Some((i + 1, Vec::new()));
                }
            }
            Some((start, body)) => {
                if fence {
                    out.push((start, body.join("\n")));
                } else {
                    let mut body = body;
                    body.push(line.to_string());
                    open = Some((start, body));
                }
            }
        }
    }
    assert!(open.is_none(), "an unterminated ```toml fence in the spec");
    out
}

/// Precondition: the extractor must find examples, or every assertion below would pass vacuously.
#[test]
fn the_extractor_actually_finds_the_examples() {
    let blocks = toml_blocks();
    assert!(
        blocks.len() >= 3,
        "expected at least the per-chain fields block, the G1 document and \
         [circuit_breaker]; found {}",
        blocks.len()
    );
    let complete: Vec<_> = blocks
        .iter()
        .filter(|(_, b)| b.contains("[mandate]"))
        .collect();
    assert_eq!(
        complete.len(),
        2,
        "expected exactly two COMPLETE documents (per-chain and G1); found {} — \
         if a schema was added, this test needs to know about it",
        complete.len()
    );
    assert!(
        blocks.iter().any(|(_, b)| b.contains("schema = \"g1\"")),
        "the spec of record does not contain a G1 document at all"
    );
}

#[test]
fn every_toml_example_in_the_spec_is_syntactically_valid() {
    for (line, body) in toml_blocks() {
        toml::from_str::<toml::Value>(&body)
            .unwrap_or_else(|e| panic!("docs/mandate.md:{line} is not valid TOML: {e}"));
    }
}

/// A retired key in an example is worse than an undocumented one: the reader follows the spec and
/// is refused, quoting the key the spec gave them.
#[test]
fn no_example_hands_out_a_key_the_loader_refuses() {
    for (line, body) in toml_blocks() {
        if let Err(e) = orbit_mcp::policy::mandate::refuse_retired_debt_key(&body) {
            panic!("docs/mandate.md:{line} documents a key the loader refuses: {e}");
        }
    }
}

/// The retired name in prose is checked too: a reader cannot tell which occurrences the parser
/// sees, and substituting the new name mechanically inverts the policy.
///
/// A heuristic: the retired name may appear only on a line that also says it is retired, which
/// allows the migration note and rejects a reference that presents it as live.
#[test]
fn no_sentence_in_the_spec_names_a_retired_field_as_if_it_were_live() {
    const RETIRED: [&str; 1] = ["deny_debt_positions"];
    const MARKS_IT_RETIRED: [&str; 4] = ["retired", "renamed", "INVERTED", "REFUSED"];

    for (i, line) in SPEC.lines().enumerate() {
        for name in RETIRED {
            if line.contains(name) && !MARKS_IT_RETIRED.iter().any(|m| line.contains(m)) {
                panic!(
                    "docs/mandate.md:{} names the retired field `{name}` without saying it is \
                     retired, so it reads as a live field: {line:?}",
                    i + 1
                );
            }
        }
    }
}

/// Complete documents must load and validate, not merely parse as TOML; validation is where the
/// cap-vs-threshold rules live.
#[test]
fn every_complete_document_in_the_spec_loads_and_validates() {
    let mut seen_per_chain = false;
    let mut seen_g1 = false;

    for (line, body) in toml_blocks() {
        if !body.contains("[mandate]") {
            continue;
        }
        if body.contains("schema = \"g1\"") {
            seen_g1 = true;
            let m = parse_global(&body).unwrap_or_else(|e| {
                panic!("docs/mandate.md:{line} is not a loadable G1 document: {e}")
            });
            validate_global(&m).unwrap_or_else(|e| {
                panic!("docs/mandate.md:{line} is a G1 document that does not validate: {e}")
            });
        } else {
            seen_per_chain = true;
            let m = parse_mandate(&body).unwrap_or_else(|e| {
                panic!("docs/mandate.md:{line} is not a loadable per-chain mandate: {e}")
            });
            // OPEN is the strictest of the four for a mandate's own contents:
            // it is where the review rail is not optional.
            validate_mandate(&m, "OPEN").unwrap_or_else(|e| {
                panic!("docs/mandate.md:{line} does not validate in OPEN mode: {e}")
            });
        }
    }

    assert!(seen_per_chain, "no per-chain example was reached");
    assert!(seen_g1, "no G1 example was reached");
}

/// The conversion instructions and the refusal that enforces them must name the same three parts.
#[test]
fn the_documented_conversion_names_every_part_the_refusal_names() {
    for part in [
        "[global.caps]",
        "[global.cadence]",
        "[global.review]",
        "[global.scope]",
        "safes",
        "schema = \"g1\"",
    ] {
        assert!(
            SPEC.contains(part),
            "the spec's conversion instructions omit {part:?}, which the refusal names"
        );
    }
}
