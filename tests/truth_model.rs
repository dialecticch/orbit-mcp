//! The guard that makes the degradation class unwritable.
//!
//! ## The rule
//!
//! > No boolean, amount or scale that reaches a surface or gates a money
//! > decision may be computed from data that failed to parse or failed to read.
//!
//! ## Scope — read this before adding an allowlist entry
//!
//! The guard scans a **named list of truth-bearing files** for a **named list
//! of substitution patterns**. Both lists are deliberately narrow, because the
//! of substitution patterns**. Both lists are deliberately narrow: flagging every
//! `unwrap_or`/`.ok()` site in `src/` would get the test switched off.
//!
//! **In scope** (`TRUTH_BEARING`): the safety rails and the money path — the
//! circuit breaker, the simulator's balance diffs, the portfolio snapshot, the
//! policy registry and engine, the pipeline, the owner page, bridge resolution
//! and the write path. A wrong value in any of these is either a disarmed rail
//! or a wrong number shown to someone deciding where to put money.
//!
//! **Deliberately NOT in scope, and why:**
//!
//! - **Everything outside `TRUTH_BEARING`.** Config parsing, CLI plumbing,
//!   catalog rendering and package metadata degrade into *cosmetic* wrongness.
//!   Widening the guard there buys little and costs the guard's credibility.
//! - **`.ok()` and `.unwrap_or_default()` in general.** Both are overwhelmingly
//!   used on genuinely optional values (`Option` chaining, empty-collection
//!   defaults). Matching them produces mostly false positives, which is how a
//!   guard dies. The patterns below are the ones where the substituted value is
//!   *plausible* — zero loss, zero balance, 18 decimals, `false` for paused —
//!   and therefore silently wrong rather than visibly wrong.
//! - **Test code.** `#[cfg(test)]` blocks and `tests/` construct fixtures
//!   deliberately.
//!
//! **What this means in practice:** the guard cannot prove the absence of the
//! defect. It makes the specific, repeatedly-shipped instances of it fail the
//! build, and it makes silencing one a visible line in a diff with a written
//! justification, rather than a `.unwrap_or(0)` nobody notices in review.

use std::path::{Path, PathBuf};

// Locates the pinned makinax sources (a git dependency) for the repo-wide walk.
#[path = "support/dep_sources.rs"]
mod dep_sources;

/// Files where a substituted value is a safety or money defect.
const TRUTH_BEARING: &[&str] = &[
    "src/pipeline/breaker.rs",
    "src/pipeline/mod.rs",
    "src/portfolio/mod.rs",
    "src/portfolio/exposure.rs",
    "src/policy/registry.rs",
    "src/policy/engine.rs",
    "src/policy/global_eval.rs",
    "src/writes/simulate.rs",
    // The simulation entry point lives in the makinax crate (the property is repo-wide, so the
    // guard follows the file); the product wrapper above stays in the list.
    "makinax/src/sim/simulate.rs",
    "src/writes/execute.rs",
    "src/owner/mod.rs",
    "src/bridges/resolve.rs",
    "src/bridges/cctp_resolve.rs",
    // The zero-guarded root comparison lives in the makinax crate; the product's `RootOnChain`
    // fact stays in the root shadow.
    "makinax/src/instructions/verify.rs",
    "src/instructions/mod.rs",
];

/// Substitutions where the replacement value is *plausible*, and therefore silently wrong.
const BANNED: &[(&str, &str)] = &[
    (
        "unwrap_or(U256::ZERO)",
        "a failed read/parse becomes a zero amount — the breaker cannot trip on it and \
         balance diffs are fabricated",
    ),
    (
        "unwrap_or(18)",
        "a failed decimals() read becomes 18 dp — a 6-dp token is then off by 10^12",
    ),
    (
        "unwrap_or(false)",
        "a failed read becomes a benign `false` — an unreadable `paused()` renders as operable",
    ),
    (
        "unwrap_or(0)",
        "a failed read/parse becomes zero — indistinguishable from a genuine zero",
    ),
];

/// Sites that match a banned pattern but are NOT the defect, each with the
/// reason it is safe. Adding an entry here is the supported way to silence the
/// guard — and it is a reviewable line in a diff, which is the point.
///
/// Format: `(file suffix, the line's distinguishing substring, why it is safe)`.
const ALLOWED: &[(&str, &str, &str)] = &[
    (
        "src/pipeline/mod.rs",
        "chain_id_for",
        "chain id lookup for a chain already validated at config load; 0 is never used as an \
         amount or a scale",
    ),
    (
        "src/policy/engine.rs",
        "d.delta.parse::<i128>().map(|v| v > 0)",
        "classifies a diff's SIGN for direction detection; an unparseable delta must not be \
         counted as an increase, and the accompanying `nav_unknown` path denies increases \
         wholesale when data is bad",
    ),
    (
        "src/policy/engine.rs",
        "d.delta.parse::<i128>().map(|v| v < 0)",
        "as above, for the decrease direction — treating an unparseable delta as 'not a \
         decrease' is the conservative reading",
    ),
    (
        "src/pipeline/mod.rs",
        "r.position_id == position_id && r.collect_verb == verb",
        "D5 (#45): an unreadable pending-collect store reads as 'no open record', which only \
         withholds the collect step's cadence exemption — the call stays rate-limited. The \
         default never relaxes a limit and is never shown as a fact",
    ),
    (
        "src/bridges/resolve.rs",
        ".max(p.dest_scan_from.unwrap_or(0))",
        "no saved start yet, not a failed read: `max()` keeps the later of two start blocks, and 0 \
         is never the later one, so the search starts at the block worked out from the send time",
    ),
    (
        "src/policy/registry.rs",
        ".unwrap_or(0)",
        "`max()` over a possibly-empty version iterator: no prior version genuinely means a \
         floor of 0. Not a failed read — there is nothing to read",
    ),
    (
        "src/pipeline/mod.rs",
        "notional_raw: policy.spend_notional_raw.unwrap_or(U256::ZERO)",
        "run_execute explicitly refuses an increase with no authorized notional immediately \
         before this row. Non-increases do not require deployment-value caps; a missing \
         deployment charge is zero while the reservation still counts toward cadence. \
         This is a policy-budget row, never a replacement portfolio or oracle valuation",
    ),
    (
        "src/portfolio/exposure.rs",
        ".map(|n| n.is_negative())",
        "reports which chains were floored, for display only; the aggregate's own `ok` flag is \
         already cleared by the `net_floored` parse immediately above, so an unreadable row \
         cannot render as a verified aggregate",
    ),
];

/// Paths in `TRUTH_BEARING` and `ALLOWED` are relative to the repository
/// root, except that a `makinax/` prefix names a file in the makinax crate —
/// a pinned git dependency, read from cargo's checkout of that rev — so the
/// guard covers the product's `src/` and makinax's `src/` alike.
fn resolve(rel: &str) -> PathBuf {
    match rel.strip_prefix("makinax/") {
        Some(rest) => dep_sources::package_dir("makinax").join(rest),
        None => Path::new(env!("CARGO_MANIFEST_DIR")).join(rel),
    }
}

/// Strip `#[cfg(test)]` modules — fixtures construct degenerate values on
/// purpose.
fn without_test_modules(body: &str) -> String {
    let mut out = String::with_capacity(body.len());
    let mut lines = body.lines().peekable();
    while let Some(line) = lines.next() {
        if line.trim_start().starts_with("#[cfg(test)]") {
            // Skip to the end of the following `mod … { … }` by brace depth.
            // A `mod x;` declaration (its body lives in another file) ends
            // at its `;`: without this stop, the brace search would run on
            // and swallow the NEXT item, hiding it from the scan.
            let mut depth = 0usize;
            let mut entered = false;
            for inner in lines.by_ref() {
                if !entered && inner.trim_end().ends_with(';') && !inner.contains('{') {
                    break;
                }
                depth += inner.matches('{').count();
                if depth > 0 {
                    entered = true;
                }
                depth = depth.saturating_sub(inner.matches('}').count());
                if entered && depth == 0 {
                    break;
                }
            }
            continue;
        }
        out.push_str(line);
        out.push('\n');
    }
    out
}

/// How many preceding lines an ALLOWED needle may sit on.
///
/// A method chain puts the substitution and its distinguishing expression on
/// different lines — `.map(|n| n.is_negative())` then `.unwrap_or(false)` — so
/// a same-line match would exempt nothing. Deliberately small: a wide window
/// would let one exemption cover unrelated neighbours.
const ALLOW_CONTEXT_LINES: usize = 4;

fn scan() -> Vec<String> {
    let mut offenders = Vec::new();
    for rel in TRUTH_BEARING {
        let path = resolve(rel);
        let body = std::fs::read_to_string(&path)
            .unwrap_or_else(|e| panic!("truth-bearing file {} is unreadable: {e}", path.display()));
        let body = without_test_modules(&body);
        let lines: Vec<&str> = body.lines().collect();
        for (lineno, line) in lines.iter().enumerate() {
            let trimmed = line.trim();
            if trimmed.starts_with("//") || trimmed.starts_with("///") {
                continue;
            }
            for (pattern, why) in BANNED {
                if !line.contains(pattern) {
                    continue;
                }
                let ctx_from = lineno.saturating_sub(ALLOW_CONTEXT_LINES);
                let context = lines[ctx_from..=lineno].join("\n");
                let excused = ALLOWED
                    .iter()
                    .any(|(f, needle, _)| rel.ends_with(f) && context.contains(needle));
                if excused {
                    continue;
                }
                offenders.push(format!(
                    "{}:{} `{}`\n      {}\n      line: {}",
                    rel,
                    lineno + 1,
                    pattern,
                    why,
                    trimmed
                ));
            }
        }
    }
    offenders
}

/// A truth-bearing surface may not substitute a plausible value for an unread fact.
#[test]
fn no_plausible_default_for_an_unread_fact() {
    let offenders = scan();
    assert!(
        offenders.is_empty(),
        "\n{} truth-bearing degradation site(s) found.\n\n\
         Each substitutes a PLAUSIBLE value for data that could not be read or parsed, which \
         is the defect class the truth model exists to close.\n\n\
         Fix by carrying the failure instead of overwriting it:\n\
         \x20   let v = Tri::from_result(erc20.decimals().call().await, \"decimals()\");\n\n\
         …and rendering `Tri::Unknown` at the surface. If a site genuinely is safe, add it to \
         ALLOWED in this file WITH the reason — a silenced guard must be visible in the \
         diff.\n\n{}\n",
        offenders.len(),
        offenders.join("\n\n")
    );
}

/// The guard must actually fire: a deliberately reintroduced degradation is caught. Runs the real
/// matcher over a synthetic body, so a scan that silently matches nothing (wrong path, renamed
/// file) cannot pass forever.
#[test]
fn the_guard_catches_a_reintroduced_degradation() {
    // Every banned pattern must be detected in a realistic line.
    let samples = [
        (
            "unwrap_or(U256::ZERO)",
            "        realized_loss_raw: r.realized_loss_raw.parse().unwrap_or(U256::ZERO),",
        ),
        (
            "unwrap_or(18)",
            "        let dec = erc20.decimals().call().await.unwrap_or(18);",
        ),
        (
            "unwrap_or(false)",
            "        let paused = m.paused().call().await.unwrap_or(false);",
        ),
        ("unwrap_or(0)", "        let n = s.parse().unwrap_or(0);"),
    ];
    for (pattern, line) in samples {
        assert!(
            line.contains(pattern),
            "sample for `{pattern}` does not contain it — the test itself is broken"
        );
        let matched = BANNED.iter().any(|(p, _)| line.contains(p));
        assert!(
            matched,
            "the guard would NOT catch a reintroduced `{pattern}`: {line}"
        );
    }

    // And the scan must be non-vacuous: the files it names must exist and be
    // non-trivial, or it enforces nothing while passing.
    for rel in TRUTH_BEARING {
        let path = resolve(rel);
        let body = std::fs::read_to_string(&path)
            .unwrap_or_else(|e| panic!("TRUTH_BEARING names {rel}, which does not exist: {e}"));
        assert!(
            body.len() > 500,
            "TRUTH_BEARING names {rel}, which is suspiciously small ({} bytes) — has it moved?",
            body.len()
        );
    }
}

/// Every allowlist entry must still match something. A stale exemption is an
/// exemption nobody re-justified, and it silently widens the hole.
#[test]
fn allowlist_has_no_dead_entries() {
    let mut dead = Vec::new();
    for (file, needle, _) in ALLOWED {
        let path = resolve(file);
        let body = std::fs::read_to_string(&path).unwrap_or_default();
        if !body.contains(needle) {
            dead.push(format!("{file}: `{needle}` no longer appears"));
        }
    }
    assert!(
        dead.is_empty(),
        "stale allowlist entries — the code changed but the exemption stayed:\n{}",
        dead.join("\n")
    );
}

/// Every allowlist entry carries a non-trivial written reason.
#[test]
fn allowlist_entries_are_justified() {
    for (file, needle, why) in ALLOWED {
        assert!(
            why.len() > 40,
            "allowlist entry {file}/`{needle}` has no real justification: {why:?}"
        );
    }
}

/// A one-line `#[cfg(test)] mod x;` hides only itself: the item after it is
/// still scanned, and a braced test module is still stripped whole.
#[test]
fn the_stripper_stops_at_a_declared_test_module() {
    let body = "fn a() {}\n\
                #[cfg(test)]\n\
                mod preview_tests;\n\
                pub fn after() -> u32 {\n    read().unwrap_or(0)\n}\n\
                #[cfg(test)]\n\
                mod tests {\n    fn t() { x.unwrap_or(0); }\n}\n\
                fn tail() {}\n";
    let out = without_test_modules(body);
    assert!(out.contains("pub fn after()"), "{out}");
    assert!(
        out.contains("read().unwrap_or(0)"),
        "the item after a declared test module must stay in scope: {out}"
    );
    assert!(!out.contains("mod preview_tests"), "{out}");
    assert!(
        !out.contains("x.unwrap_or(0)"),
        "braced test module stripped: {out}"
    );
    assert!(out.contains("fn tail()"), "{out}");
}
