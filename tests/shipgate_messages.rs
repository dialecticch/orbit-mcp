//! Guards on shipped message wording. The role-naming guard lives beside the tool in `tools::mod`,
//! because `write_tools` is crate-private.

/// Every form the claim actually shipped in, PAIRED with the wording it must
/// catch. One producer: the scan reads the needles, the liveness test reads the
/// pairs, so neither can drift from the other.
const STALE_CLAIMS: &[(&str, &str)] = &[
    (
        "asks for your Safe",
        "First run: asks for your Safe, finds which chains it lives on",
    ),
    (
        "onboard asks for a Safe",
        "which is why `onboard` cannot be it: onboard asks for a Safe address.",
    ),
    (
        "asks for a Safe address you do not have yet",
        "`orbit-mcp onboard` is the wrong door — it asks for a Safe address you do not have yet.",
    ),
];

/// `onboard` on a blank slate asks which describes you, not for a Safe up front.
///
/// Scans joined logical strings, not lines: Rust wraps prose with a trailing `\` and the runtime
/// error at `cli.rs` splits the claim across one.
#[test]
fn no_shipped_text_says_onboard_asks_for_a_safe_first() {
    let sources = [
        ("host_ops.rs", include_str!("../src/host_ops.rs")),
        ("main.rs", include_str!("../src/main.rs")),
        // The runtime error path is scanned as well as `--help`.
        ("cli.rs", include_str!("../src/cli.rs")),
    ];

    let mut hits: Vec<String> = Vec::new();
    let mut joined_strings = 0usize;
    for (name, src) in sources {
        let lines: Vec<&str> = src.lines().collect();
        let mut i = 0usize;
        while i < lines.len() {
            let first = i;
            let mut buf = lines[i].trim_start().to_string();
            // Follow Rust's string continuation: a line ending in `\` joins
            // the next with its leading whitespace stripped.
            while buf.ends_with('\\') && i + 1 < lines.len() {
                buf.pop();
                i += 1;
                buf.push_str(lines[i].trim_start());
            }
            joined_strings += 1;
            if !buf.starts_with("//") {
                for (claim, _) in STALE_CLAIMS {
                    if buf.contains(claim) {
                        hits.push(format!("{name}:{} — {}", first + 1, buf.trim()));
                    }
                }
            }
            i += 1;
        }
    }
    assert!(
        joined_strings > 1000,
        "the sources were not read ({joined_strings} logical lines), so this asserted nothing"
    );
    println!("logical lines scanned: {joined_strings}");
    assert!(
        hits.is_empty(),
        "shipped text still claims `onboard` asks for a Safe up front. It asks which describes \
         you, and only the already-have-one branch wants an address:\n  {}",
        hits.join("\n  ")
    );
}

/// Every needle must be able to match something; a needle that matches nothing can never fail.
///
/// The type pairs each needle with the wording it must catch, so a needle cannot be added without
/// a sample.
#[test]
fn each_stale_claim_needle_can_actually_match() {
    assert_pairs_are_evidence("STALE_CLAIMS", STALE_CLAIMS);
    println!("needles exercised: {}", STALE_CLAIMS.len());
}

/// The readiness failure names the probe's own budget and does not point at `[fork] timeout_ms`,
/// which the probe caps.
#[cfg(feature = "write")]
#[test]
fn the_readiness_failure_does_not_send_the_reader_to_a_knob_that_cannot_help() {
    let msg = orbit_mcp::writes::fork::readiness_error(
        "https://mainnet.example",
        "probe exceeded 1500ms",
    );
    println!("readiness message ({} bytes): {msg}", msg.len());

    // It names whose budget was exceeded.
    assert!(
        msg.contains("its own fixed") && msg.contains("budget"),
        "the message does not say the probe's own budget was exceeded: {msg}"
    );
    // It does not assert the endpoint is unreachable.
    assert!(
        !msg.contains("unreachable"),
        "the message still calls the fork backend unreachable, which is a verdict on the \
         endpoint the probe did not reach a verdict on: {msg}"
    );
    // It says the obvious knob does not govern this.
    assert!(
        msg.contains("INDEPENDENT of `[fork] timeout_ms`"),
        "the message does not say `[fork] timeout_ms` cannot move this outcome, so a reader \
         raises it and meets the identical failure: {msg}"
    );
    // The asymmetry in numbers: a probe fail is not a prediction that a write fails.
    assert!(
        msg.contains("NOT A PREDICTION")
            && msg.contains(&format!(
                "{}ms",
                orbit_mcp::settings::ForkConfig::default_timeout_ms()
            ))
            && msg.contains("no retries"),
        "the message does not state the probe/write asymmetry, so a `fail` reads as a verdict \
         on writes it is not: {msg}"
    );
    // It does not claim a mechanism it lacks: `fork_readiness` has no production consumer, and a
    // write refusing on it is a skill instruction, not enforced here.
    assert!(
        !msg.contains("refuse until"),
        "the message states an instruction as a mechanism — nothing reads `fork_readiness` to \
         refuse a write: {msg}"
    );
    // Non-vacuity: the previous sentence is one these rules reject.
    let old = "fork backend unreachable (https://mainnet.example): probe exceeded 1500ms";
    assert!(
        old.contains("unreachable") && !old.contains("INDEPENDENT of `[fork] timeout_ms`"),
        "the rules do not reject the wording they were written for"
    );
}

/// Whitespace-insensitive matching (prose wraps, a needle does not), shared by the liveness check
/// and the scan.
fn flat(t: &str) -> String {
    t.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// A pair must be evidence that the needle can fire, not a restatement of it: the sample is a
/// sentence the needle was found in, so it must be strictly longer than the needle.
fn assert_pairs_are_evidence(name: &str, pairs: &[(&str, &str)]) {
    assert!(
        !pairs.is_empty(),
        "{name} is empty, so nothing was exercised"
    );
    for (needle, shipped) in pairs {
        assert!(
            flat(shipped).contains(&flat(needle)),
            "{name}: needle `{needle}` cannot match the wording it was written for: {shipped}"
        );
        assert!(
            shipped.len() > needle.len(),
            "{name}: the sample for `{needle}` is the needle itself, which demonstrates nothing \
             — give the sentence it was found in"
        );
        // Measures length, not fidelity: a sample can still paraphrase the sentence it claims to
        // quote, and the wordings are no longer in the tree to check against.
    }
    println!("{name}: {} pairs exercised", pairs.len());
}

/// **A fork-readiness `fail` must not read as a stop.**
///
/// The probe gets a fixed budget with no retries, and nothing in the binary refuses a write on
/// readiness (`fork_readiness` has no production consumer), so shipped guidance that makes it a
/// gate instructs a stop the product does not perform. `BEHAVIOR-CHANGELOG.md` is excluded: it is
/// history.
const READINESS_GATES: &[(&str, &str)] = &[
    (
        "Fix before any write",
        "the typed reason + which `[fork]` knobs to tune. **Fix before any write.** The commonest cause",
    ),
    (
        "fork readiness passes",
        "- local root equals on-chain root;\n- fork readiness passes;\n- signer/operator/setup checks pass;",
    ),
    (
        "retain fork-readiness",
        "Confirm every configured machine still has `root_matches: true` and write builds retain fork-readiness.",
    ),
    (
        "check readiness first",
        "Don't recreate that: check readiness first, especially after RPC provider changes.",
    ),
    // The prediction, in both directions: neither is a stop.
    (
        "tells you before a write fails",
        "`health_check`'s `fork_readiness` probe tells you before a write fails. Details:",
    ),
    (
        "writes will work",
        "| `status: \"pass\"` + `latency_ms` | a warm fork spawned/reset successfully — writes will work |",
    ),
];

#[test]
fn no_shipped_guidance_makes_fork_readiness_a_gate() {
    assert_pairs_are_evidence("READINESS_GATES", READINESS_GATES);

    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    // The population is derived, not hand-listed: every root markdown is operator-facing guidance
    // unless it addresses a contributor or is a working file, so a new root document is in by
    // default.
    const ROOT_NOT_GUIDANCE: &[&str] = &[
        "CONTRIBUTING.md", // addresses a contributor, not an operator
    ];
    let mut docs: Vec<std::path::PathBuf> = std::fs::read_dir(root)
        .expect("repo root")
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|x| x == "md"))
        .filter(|p| {
            p.file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| !ROOT_NOT_GUIDANCE.contains(&n) && !n.starts_with("HANDOFF-"))
        })
        .collect();
    fn walk(d: &std::path::Path, out: &mut Vec<std::path::PathBuf>) {
        let Ok(rd) = std::fs::read_dir(d) else { return };
        for e in rd.flatten() {
            let p = e.path();
            if p.is_dir() {
                walk(&p, out);
            } else if p.extension().is_some_and(|x| x == "md") {
                out.push(p);
            }
        }
    }
    walk(&root.join("docs"), &mut docs);
    walk(&root.join("skills"), &mut docs);
    // History is not guidance: the changelog describes rules that used to hold.
    docs.retain(|p| p.file_name().is_some_and(|n| n != "BEHAVIOR-CHANGELOG.md"));

    let mut scanned = 0usize;
    let mut hits: Vec<String> = Vec::new();
    for p in &docs {
        let Ok(text) = std::fs::read_to_string(p) else {
            continue;
        };
        // Markdown wraps at ~72 chars, so a needle spanning a line break matches neither half.
        let text = flat(&text);
        scanned += 1;
        for (needle, _) in READINESS_GATES {
            if text.contains(&flat(needle)) {
                hits.push(format!(
                    "{} — {needle}",
                    p.strip_prefix(root).unwrap_or(p).display()
                ));
            }
        }
    }
    // Positive control: every file in the population must have been read; an unreadable one is
    // skipped and counted nowhere.
    assert_eq!(
        scanned,
        docs.len(),
        "{} of {} documents in the population could not be read",
        docs.len() - scanned,
        docs.len()
    );
    // Hand-list control: every markdown file directly under `docs/` must be in the population,
    // counted per tree.
    for tree in ["docs", "skills"] {
        let mut fresh = Vec::new();
        walk(&root.join(tree), &mut fresh);
        let expected = fresh
            .iter()
            .filter(|p| p.file_name().is_some_and(|n| n != "BEHAVIOR-CHANGELOG.md"))
            .count();
        let got = docs
            .iter()
            .filter(|p| p.starts_with(root.join(tree)))
            .count();
        assert_eq!(
            got, expected,
            "{got} of {expected} markdown files under {tree}/ are in the population"
        );
    }
    println!("shipped documents scanned: {scanned}");
    assert!(
        hits.is_empty(),
        "shipped guidance still makes fork readiness a gate. A `fail` from slowness is expected \
         on a public RPC, and nothing in the binary refuses a write on it:\n  {}",
        hits.join("\n  ")
    );
}

/// A stated next-step list must not walk into the product's own refusal.
///
/// `compose_root` requires `Stage::MandateDrafted`, so a route `install_package → compose_root`
/// sends the reader to a refusal for a step it never mentions.
///
/// A route needs a sequence marker (`→`, `+`, `then`, or a numbered list) rather than mere
/// co-occurrence, and it may span lines, so the window is lines. `///` docstrings are out of
/// scope: they address whoever edits the file.
#[test]
fn every_stated_route_to_compose_root_names_the_mandate_first() {
    /// Exact census of routes in shipped text (not a floor, so a narrowing that stops examining a
    /// site is caught); update it when a route is added or removed.
    // Paid routes name propose_global_mandate; corridor routes must not.
    const EXPECTED_ROUTES: usize = 9;
    /// How far a route may span. The longest real one is a six-line numbered
    /// list.
    const WINDOW: usize = 8;

    let sources = [
        ("tools/mod.rs", include_str!("../src/tools/mod.rs")),
        (
            "tools/package_tools.rs",
            include_str!("../src/tools/package_tools.rs"),
        ),
        (
            "tools/onboard_tools.rs",
            include_str!("../src/tools/onboard_tools.rs"),
        ),
        (
            "tools/migrate_tools.rs",
            include_str!("../src/tools/migrate_tools.rs"),
        ),
        (
            "tools/read_tools.rs",
            include_str!("../src/tools/read_tools.rs"),
        ),
        (
            "tools/setup_tools.rs",
            include_str!("../src/tools/setup_tools.rs"),
        ),
        (
            "tools/compose_tools.rs",
            include_str!("../src/tools/compose_tools.rs"),
        ),
        (
            "tools/owner_tools.rs",
            include_str!("../src/tools/owner_tools.rs"),
        ),
        ("host_ops.rs", include_str!("../src/host_ops.rs")),
        ("setup/probe.rs", include_str!("../src/setup/probe.rs")),
        (
            "onboard/corridor.rs",
            include_str!("../src/onboard/corridor.rs"),
        ),
        (
            "onboard/linear.rs",
            include_str!("../src/onboard/linear.rs"),
        ),
        ("setup/mod.rs", include_str!("../src/setup/mod.rs")),
    ];
    let mut checked = 0usize;
    let mut broken: Vec<String> = Vec::new();
    for (name, src) in sources {
        let lines: Vec<&str> = src.lines().collect();
        for (i, line) in lines.iter().enumerate() {
            let t = line.trim_start();
            if t.starts_with("//") || !t.contains("install_package") {
                continue;
            }
            // Look FORWARD across non-comment lines: a route may be a list.
            let window: String = lines[i..lines.len().min(i + WINDOW)]
                .iter()
                .map(|l| l.trim_start())
                .take_while(|l| !l.starts_with("//"))
                .collect::<Vec<_>>()
                .join(" ");
            let flat = window.split_whitespace().collect::<Vec<_>>().join(" ");
            let (Some(x), Some(y)) = (flat.find("install_package"), flat.find("compose_root"))
            else {
                continue;
            };
            if y < x {
                continue;
            }
            let span = &flat[x..y];
            // A numbered list is a sequence too ("2. install_package … 4. compose_root"). Digit-dot-
            // space only, not any decimal: `0.5 USDC`, `1.00 USDC` and `v0.5.2` are not list items.
            let c: Vec<char> = span.chars().collect();
            let numbered = c
                .windows(3)
                .any(|w| w[0].is_ascii_digit() && w[1] == '.' && w[2] == ' ');
            let sequenced = span.contains('\u{2192}')
                || span.contains(" + ")
                || span.contains(" then ")
                || numbered;
            if !sequenced {
                continue;
            }
            checked += 1;
            let paid = span.contains("usd-yield")
                || span.contains("eth-yield")
                || span.contains("btc-yield")
                || span.contains("borrow")
                || span.contains("yield root")
                || span.contains("paid package");
            if paid {
                if !span.contains("propose_global_mandate") {
                    broken.push(format!(
                        "{name}:{} — paid route missing mandate: {}",
                        i + 1,
                        &flat[..flat.len().min(200)]
                    ));
                }
            } else if span.contains("propose_global_mandate") {
                broken.push(format!(
                    "{name}:{} — corridor first-sitting route must be install_package then \
                     compose_root without a mandate: {}",
                    i + 1,
                    &flat[..flat.len().min(200)]
                ));
            }
        }
    }
    assert!(
        broken.is_empty(),
        "a stated route reaches compose_root without naming propose_global_mandate first — \
         following it produces a refusal for a step the list never mentions:\n  {}",
        broken.join("\n  ")
    );
    assert_eq!(
        checked, EXPECTED_ROUTES,
        "the guard examined {checked} routes and expects {EXPECTED_ROUTES}. If a route was \
         added or removed, update the census deliberately; if a narrowing stopped it seeing \
         one, that is the defect this number exists to catch"
    );
    println!("routes to compose_root examined: {checked}");
}

/// Per-position checks and chain-level limitations are separate populations.
/// An audit must not turn their counts into a coverage fraction or a mismatch finding.
#[test]
fn the_audit_summary_never_prints_a_fraction_it_cannot_mean() {
    let src = include_str!("../src/tools/package_tools.rs");
    let flat = src.split_whitespace().collect::<Vec<_>>().join(" ");
    assert!(!flat.contains("{venues_unverified} of {venues_total}"));
    assert!(!flat.contains("{l2_unverified_items} of {venues_total}"));
    assert!(!flat.contains("disagree about what was examined"));
    assert!(flat.contains("L2 audit checks or limitations remain unverified"));
    assert!(!flat.contains("could not be checked (RPC/transport)"));
    // The sibling branches: `solid` holds for a manifest with no positions, so the clean-bill arm
    // must not claim "all 0 venue(s) independently verified" over nothing examined.
    assert!(
        flat.contains("} else if venues_total == 0 {"),
        "an empty population still falls through to the clean-bill arms — a manifest with no \
         positions satisfies every `solid` condition trivially"
    );
    let empty_arm = flat
        .find("} else if venues_total == 0 {")
        .expect("checked above");
    let solid_arm = flat
        .find("all {venues_total} venue(s) independently verified")
        .expect("the clean-bill arm is gone, so the guard watches nothing");
    assert!(
        empty_arm < solid_arm,
        "the empty-population arm comes AFTER the clean-bill arm, so it never runs"
    );
    println!("mixed audit populations are reported separately");
}
