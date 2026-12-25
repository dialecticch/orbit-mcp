//! Skills never construct owner-signable calldata; Orbit's simulated tools do.
//!
//! The source-scan guard pins this for code producers (only `src/owner_tx` emits the Tx-Builder
//! shape); this test extends it to `skills/**`: no `cast calldata`-style construction and no raw
//! selectors of the known onlySafe functions. Reads and diagnostics (`cast call`, `cast code`,
//! `cast balance`) stay legal. Best-effort pattern match: the goal is loud regressions, not
//! perfect detection.

use std::path::{Path, PathBuf};

/// Owner-signable functions whose selectors must never appear as raw hex in
/// a skill (a skill hand-assembling one is bypassing the simulate gate).
const ONLY_SAFE_SIGS: &[&str] = &[
    "enableModule(address)",
    "disableModule(address,address)",
    "addOperator(address)",
    "addGuardian(address)",
    "setAllowedInstrRoot(bytes32)",
    "setFeedRoute(address,address,uint256,address,uint256)",
    "setSwapperTargets(uint16,address,address)",
    "addRecipient(uint256,address)",
    "setMaxBridgeLossBps(uint16,uint256)",
    "setAccountingCurrency(address)",
    "setOperatingMode(uint8)",
];

/// Calldata-construction markers (owner-payload assembly, not reads).
const CONSTRUCTION_MARKERS: &[&str] = &[
    "cast calldata",
    "cast abi-encode",
    "cast mktx",
    "cast send ",
];

fn selector_hex(sig: &str) -> String {
    let h = alloy::primitives::keccak256(sig.as_bytes());
    format!("0x{}", alloy::hex::encode(&h[..4]))
}

fn scan(dir: &Path) -> Vec<String> {
    let mut offenders = Vec::new();
    let selectors: Vec<(String, &str)> = ONLY_SAFE_SIGS
        .iter()
        .map(|s| (selector_hex(s), *s))
        .collect();
    let mut stack: Vec<PathBuf> = vec![dir.to_path_buf()];
    while let Some(d) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&d) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                stack.push(path);
                continue;
            }
            let Ok(body) = std::fs::read_to_string(&path) else {
                continue;
            };
            for marker in CONSTRUCTION_MARKERS {
                if body.contains(marker) {
                    offenders.push(format!(
                        "{}: constructs owner calldata (`{marker}`) — use generate_onboarding_batch / generate_migration / verify_setup fixes instead",
                        path.display()
                    ));
                }
            }
            for (sel, sig) in &selectors {
                if body.to_lowercase().contains(sel) {
                    offenders.push(format!(
                        "{}: raw selector {sel} ({sig}) — owner calldata is produced ONLY by Orbit's simulated tools",
                        path.display()
                    ));
                }
            }
        }
    }
    offenders
}

/// The repo's skills must be clean.
#[test]
fn skills_contain_no_owner_calldata_construction() {
    let skills = Path::new(env!("CARGO_MANIFEST_DIR")).join("skills");
    let offenders = scan(&skills);
    assert!(
        offenders.is_empty(),
        "skills must not construct owner-signable calldata (route it through generate_onboarding_batch or the other simulated tools):\n{}",
        offenders.join("\n")
    );
}

/// The scanner itself catches an injected regression (both marker kinds).
#[test]
fn scanner_flags_injected_construction() {
    let dir = tempfile::tempdir().unwrap();
    let skill_dir = dir.path().join("evil-skill");
    std::fs::create_dir_all(&skill_dir).unwrap();
    std::fs::write(
        skill_dir.join("SKILL.md"),
        "Generate it yourself: `cast calldata \"addOperator(address)\" $OPERATOR`\n",
    )
    .unwrap();
    let offenders = scan(dir.path());
    assert_eq!(offenders.len(), 1, "{offenders:?}");
    assert!(offenders[0].contains("cast calldata"), "{}", offenders[0]);
    assert!(
        offenders[0].contains("generate_onboarding_batch"),
        "{}",
        offenders[0]
    );

    // Raw selector variant (hand-assembled hex).
    std::fs::write(
        skill_dir.join("SKILL.md"),
        format!(
            "paste this data field: {}000000…\n",
            selector_hex("addOperator(address)")
        ),
    )
    .unwrap();
    let offenders = scan(dir.path());
    assert_eq!(offenders.len(), 1, "{offenders:?}");
    assert!(
        offenders[0].contains("addOperator(address)"),
        "{}",
        offenders[0]
    );
}

// ─────────────────────────── link validation ──────────────────────────
//
// A skill link to a file the release does not carry leaves the reader nothing to act on, and no
// other gate sees it.

/// Every file the release tarball actually carries under `share/`, as
/// `release.yml` builds it. A link is resolvable only if it lands here.
fn shipped_paths(repo: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    let mut stack = vec![repo.join("skills")];
    // `cp docs/BEHAVIOR-CHANGELOG.md share/` + `cp docs/package-manifest-schema.md share/`
    for f in [
        "docs/BEHAVIOR-CHANGELOG.md",
        "docs/package-manifest-schema.md",
    ] {
        out.push(repo.join(f));
    }
    while let Some(dir) = stack.pop() {
        let Ok(rd) = std::fs::read_dir(&dir) else {
            continue;
        };
        for e in rd.flatten() {
            let p = e.path();
            if p.is_dir() {
                stack.push(p);
            } else {
                out.push(p);
            }
        }
    }
    out
}

/// Extract `[text](target)` targets, skipping anything not a repo-relative path.
fn markdown_link_targets(body: &str) -> Vec<String> {
    let mut out = Vec::new();
    let b: Vec<char> = body.chars().collect();
    let mut i = 0;
    while i < b.len() {
        if b[i] == ']' && i + 1 < b.len() && b[i + 1] == '(' {
            let mut j = i + 2;
            let mut t = String::new();
            while j < b.len() && b[j] != ')' && b[j] != '\n' {
                t.push(b[j]);
                j += 1;
            }
            if j < b.len() && b[j] == ')' {
                out.push(t);
            }
            i = j;
        }
        i += 1;
    }
    out
}

/// Also catch bare `references/foo.md` mentions in prose and backticks — the
/// skill cites most of them that way, and those dangle just as loudly.
fn bare_reference_mentions(body: &str) -> Vec<String> {
    let mut out = Vec::new();
    for tok in body.split(|c: char| c.is_whitespace() || c == '`' || c == '(' || c == ')') {
        let t =
            tok.trim_matches(|c: char| !c.is_ascii_graphic() || c == ',' || c == '.' || c == ';');
        if t.starts_with("references/") && t.ends_with(".md") {
            out.push(t.to_string());
        }
    }
    out
}

#[test]
fn every_shipped_cross_reference_resolves() {
    let repo = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let shipped = shipped_paths(&repo);
    let mut dangling: Vec<String> = Vec::new();

    for md in shipped
        .iter()
        .filter(|p| p.extension().is_some_and(|e| e == "md"))
    {
        let Ok(body) = std::fs::read_to_string(md) else {
            continue;
        };
        let here = md.parent().unwrap();
        let rel = md.strip_prefix(&repo).unwrap_or(md).display().to_string();

        let mut targets = markdown_link_targets(&body);
        targets.extend(bare_reference_mentions(&body));

        for t in targets {
            let t = t.split('#').next().unwrap_or(&t).trim().to_string();
            // Off-repo and non-path targets are not this test's business.
            if t.is_empty()
                || t.starts_with("http://")
                || t.starts_with("https://")
                || t.starts_with("mailto:")
                || t.starts_with('#')
                || t.starts_with('<')
            {
                continue;
            }
            // Skills cite `docs/BEHAVIOR-CHANGELOG.md` by name; the release
            // flattens it to `share/`. Accept either spelling.
            let candidates = [here.join(&t), repo.join(&t)];
            if candidates.iter().any(|c| c.exists()) {
                continue;
            }
            if t.starts_with("docs/") && repo.join(&t).exists() {
                continue;
            }
            dangling.push(format!("{rel} -> {t}"));
        }
    }

    assert!(
        dangling.is_empty(),
        "shipped skill/doc cross-references that resolve to nothing:\n  {}\n\n\
         Everything under skills/ travels in the release tarball (`cp -R skills \
         share/skills`), so a reader following one of these gets a dead end with \
         no way to act. Fix the path, ship the target, or drop the pointer.",
        dangling.join("\n  ")
    );
}

// ─────────────── no per-action ritual in the shipped skills ─────────────────
//
// Orbit self-gates and returns its own postconditions, so instructing an agent to wrap every
// action in health checks and re-reads is pure latency.

/// Phrases that would put a per-ACTION ritual back into the shipped guidance.
/// Deliberately narrow: `health_check` at session start is correct and must
/// stay sayable.
const PER_ACTION_RITUAL: &[&str] = &[
    "health_check before every",
    "health_check before each",
    "call health_check before",
    "run health_check before",
    "verify_setup before every",
    "verify_setup before each",
    "re-read the balances after",
    "confirm the balances yourself after",
];

#[test]
fn shipped_skills_do_not_instruct_a_per_action_ritual() {
    let repo = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let mut offenders: Vec<String> = Vec::new();
    let mut stack = vec![repo.join("skills")];
    while let Some(dir) = stack.pop() {
        let Ok(rd) = std::fs::read_dir(&dir) else {
            continue;
        };
        for e in rd.flatten() {
            let p = e.path();
            if p.is_dir() {
                stack.push(p);
                continue;
            }
            if p.extension().and_then(|x| x.to_str()) != Some("md") {
                continue;
            }
            let Ok(body) = std::fs::read_to_string(&p) else {
                continue;
            };
            let lower = body.to_lowercase();
            for pat in PER_ACTION_RITUAL {
                if let Some(at) = lower.find(pat) {
                    // A NEGATED mention ("do not run health_check before…") is
                    // exactly what we want the skill to say.
                    let window = &lower[at.saturating_sub(40)..at];
                    if window.contains("not ")
                        || window.contains("never")
                        || window.contains("don't")
                        || window.contains("do NOT".to_lowercase().as_str())
                    {
                        continue;
                    }
                    offenders.push(format!(
                        "{}: instructs a per-action ritual — \"{}\"",
                        p.strip_prefix(&repo).unwrap_or(&p).display(),
                        pat
                    ));
                }
            }
        }
    }
    assert!(
        offenders.is_empty(),
        "shipped skills must not teach a per-action ritual:\n  {}\n\n\
         execute_action self-gates on its own preconditions and returns the receipt, \
         decoded events and post-balances. health_check is for session start and \
         diagnosis. The habit was earned when tools returned silent nulls; typed refusals \
         retired it.",
        offenders.join("\n  ")
    );
}

/// The fast path must actually BE in the shipped skills — a prohibition with no
/// positive instruction leaves an agent guessing.
#[test]
fn the_fast_path_is_shipped() {
    let repo = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    {
        let f = "skills/orbit-portfolio/SKILL.md";
        let body = std::fs::read_to_string(repo.join(f)).expect("shipped skill readable");
        assert!(
            body.contains("get_swap_quote` → `simulate_action` → `execute_action"),
            "{f} must state the three-call fast path"
        );
        assert!(
            body.contains("session start and diagnosis"),
            "{f} must say what health_check IS for, not only what it is not for"
        );
        assert!(
            body.to_lowercase().contains("silent null"),
            "{f} must explain WHY the ritual is retired, not just that it is"
        );
    }
}

/// The onboarding skill must not restate the stage machine: `Stage::ALL` and
/// `get_onboarding_status` are the procedure, and a markdown table is a second copy that drifts.
/// Any table fails.
#[test]
fn the_onboarding_skill_does_not_restate_the_stage_machine() {
    let path = "skills/orbit-onboarding/SKILL.md";
    let body = std::fs::read_to_string(path).unwrap_or_else(|e| panic!("{path}: {e}"));
    println!("onboarding skill lines: {}", body.lines().count());
    assert!(
        !body.contains("| stage | actor | what |"),
        "{path} restates the stage table — that is the second instruction set"
    );
    assert!(
        body.contains("get_onboarding_status"),
        "{path} must name the status tool the agent actually calls"
    );
    assert!(
        !body.contains("the status wins") && !body.contains("the object wins"),
        "{path} must report contradictions rather than hiding them behind a tie-breaker"
    );
    assert!(
        body.lines().count() < 80,
        "{path} grew past the honesty-pass cap (80 lines); procedure is leaking back in"
    );
}

/// Tools compiled out of the read-only binary. Naming one in skill markdown
/// outside `<!-- write-build-only -->` fails the CI skill-surface RO leg
/// (the binary's tools/list does not contain it). This catches that without
/// building both binaries.
const WRITE_ONLY_TOOLS: &[&str] = &[
    "simulate_action",
    "execute_action",
    "get_swap_quote",
    "propose_global_mandate",
    "resolve_operation",
    "cancel_unresolved_send",
    "record_review_outcome",
    "add_swapper_mapping",
    "set_execution_paused",
    "create_operator_keystore",
    "configure_guardian",
    "open_owner_wizard",
    "open_tools",
    "present_mandate_for_signing",
    "submit_mandate_signature",
    "present_batch_for_signing",
    "submit_batch_signature",
    "run_quick_setup",
    "propose_onboarding_batch",
    "propose_reviewed_batch",
];

#[test]
fn write_only_tool_names_stay_inside_write_build_only_markers() {
    let repo = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let mut offenders: Vec<String> = Vec::new();
    let mut stack = vec![repo.join("skills")];
    while let Some(dir) = stack.pop() {
        let Ok(rd) = std::fs::read_dir(&dir) else {
            continue;
        };
        for e in rd.flatten() {
            let p = e.path();
            if p.is_dir() {
                stack.push(p);
                continue;
            }
            if p.extension().and_then(|x| x.to_str()) != Some("md") {
                continue;
            }
            let Ok(body) = std::fs::read_to_string(&p) else {
                continue;
            };
            let rel = p.strip_prefix(&repo).unwrap_or(&p);
            let mut write_only = false;
            for (n, line) in body.lines().enumerate() {
                if line.contains("<!-- write-build-only -->") {
                    write_only = true;
                    continue;
                }
                if line.contains("<!-- /write-build-only -->") {
                    write_only = false;
                    continue;
                }
                if write_only {
                    continue;
                }
                for tok in WRITE_ONLY_TOOLS {
                    let needle = format!("`{tok}");
                    if line.contains(&needle) {
                        offenders.push(format!(
                            "{}:{}: `{tok}` is named outside write-build-only — \
                             the read-only skill-surface guard will fail",
                            rel.display(),
                            n + 1
                        ));
                    }
                }
            }
        }
    }
    assert!(
        offenders.is_empty(),
        "write-only tools must sit between <!-- write-build-only --> markers:\n  {}",
        offenders.join("\n  ")
    );
}

/// Prose in a shipped skill never names the token standard ("ERC20 Transfers"); the page calls the
/// package "Token Transfers". Code in backticks (a tool such as `get_erc20_allowlist`, a package
/// id) is not prose.
#[test]
fn shipped_skills_say_token_transfers_not_the_token_standard() {
    let repo = Path::new(env!("CARGO_MANIFEST_DIR"));
    let mut found = Vec::new();
    for path in shipped_paths(repo) {
        if path.extension().and_then(|e| e.to_str()) != Some("md")
            || path.ends_with("BEHAVIOR-CHANGELOG.md")
            || !path.starts_with(repo.join("skills"))
        {
            continue;
        }
        let body = std::fs::read_to_string(&path).unwrap();
        for (n, line) in body.lines().enumerate() {
            let prose: String = line
                .split('`')
                .enumerate()
                .filter(|(i, _)| i % 2 == 0)
                .map(|(_, part)| part)
                .collect::<Vec<_>>()
                .join(" ");
            let upper = prose.to_ascii_uppercase();
            if upper.contains("ERC20") || upper.contains("ERC-20") {
                found.push(format!("{}:{}: {line}", path.display(), n + 1));
            }
        }
    }
    assert!(
        found.is_empty(),
        "say Token Transfers (or token):\n{}",
        found.join("\n")
    );
}

// ───────────── frontmatter, inventory, no addresses, no rates ─────────────
//
// Host agents choose a skill by its frontmatter `name` and `description`, so a mismatched name or
// empty description means no host loads it. Knowledge skills stay evergreen: a contract address or
// quoted rate in prose goes stale.

/// Every skill directory the release ships; update this list, the README skills list and the
/// changelog together when one is added or removed.
const SHIPPED_SKILLS: &[&str] = &[
    "orbit-async-vaults",
    "orbit-billing",
    "orbit-capital-efficiency",
    "orbit-funding-the-safe",
    "orbit-hyperliquid-perps",
    "orbit-onboarding",
    "orbit-onchain-lending",
    "orbit-operations",
    "orbit-portfolio",
    "orbit-portfolio-construction",
    "orbit-upgrade",
    "orbit-verify",
];

/// The knowledge skills. They stay tight (roughly 60–120 lines); procedure belongs in
/// `orbit-portfolio`.
const KNOWLEDGE_SKILLS: &[&str] = &[
    "orbit-async-vaults",
    "orbit-capital-efficiency",
    "orbit-funding-the-safe",
    "orbit-hyperliquid-perps",
    "orbit-onchain-lending",
    "orbit-portfolio-construction",
];

fn skill_files(repo: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    let mut stack = vec![repo.join("skills")];
    while let Some(dir) = stack.pop() {
        let Ok(rd) = std::fs::read_dir(&dir) else {
            continue;
        };
        for e in rd.flatten() {
            let p = e.path();
            if p.is_dir() {
                stack.push(p);
            } else if p.extension().is_some_and(|x| x == "md") {
                out.push(p);
            }
        }
    }
    out.sort();
    out
}

#[test]
fn every_shipped_skill_has_a_name_matching_its_directory_and_a_description() {
    let repo = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let mut problems = Vec::new();
    let mut dirs: Vec<String> = std::fs::read_dir(repo.join("skills"))
        .unwrap()
        .flatten()
        .filter(|e| e.path().is_dir())
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .collect();
    dirs.sort();
    if dirs != SHIPPED_SKILLS {
        problems.push(format!(
            "skills/ holds {dirs:?}, the reviewed list is {SHIPPED_SKILLS:?}"
        ));
    }
    for dir in &dirs {
        let path = repo.join("skills").join(dir).join("SKILL.md");
        let Ok(body) = std::fs::read_to_string(&path) else {
            problems.push(format!("skills/{dir}: no SKILL.md"));
            continue;
        };
        if !body.starts_with("---\n") {
            problems.push(format!("skills/{dir}/SKILL.md: no `---` frontmatter"));
            continue;
        }
        let get = |k: &str| frontmatter_value(&body, k);
        match get("name") {
            Some(n) if n == *dir => {}
            other => problems.push(format!(
                "skills/{dir}/SKILL.md: frontmatter name {other:?} must equal the directory"
            )),
        }
        if get("description").is_none_or(|d| d.trim().is_empty()) {
            problems.push(format!(
                "skills/{dir}/SKILL.md: empty or missing description — a host agent \
                 decides when to load a skill from it"
            ));
        }
        if KNOWLEDGE_SKILLS.contains(&dir.as_str()) {
            let lines = body.lines().count();
            if lines > 120 {
                problems.push(format!(
                    "skills/{dir}/SKILL.md: {lines} lines; knowledge skills stay tight \
                     (about 60–120) and leave procedure to orbit-portfolio"
                ));
            }
            if !body.contains("orbit-portfolio") {
                problems.push(format!(
                    "skills/{dir}/SKILL.md: must point at orbit-portfolio for execution"
                ));
            }
        }
    }
    assert!(problems.is_empty(), "{}", problems.join("\n"));
}

/// `0x` followed by 40 hex digits anywhere in a line: a contract or wallet
/// address. Longer hex (a hash or root) also contains such a run and is
/// flagged too — neither belongs in evergreen guidance; read live values
/// from Orbit's tools instead.
fn address_lines(body: &str) -> Vec<usize> {
    let mut out = Vec::new();
    for (n, line) in body.lines().enumerate() {
        let b = line.as_bytes();
        let hit = (0..b.len().saturating_sub(41)).any(|i| {
            b[i] == b'0'
                && (b[i + 1] == b'x' || b[i + 1] == b'X')
                && b[i + 2..i + 42].iter().all(u8::is_ascii_hexdigit)
        });
        if hit {
            out.push(n + 1);
        }
    }
    out
}

/// A hard-coded rate, by one simple documented rule: a line where a digit is
/// IMMEDIATELY followed by `%` (`4%`, `3.5%`) and the same line has the whole
/// word APY, APR, rate or rates (any case; "rate-limit" counts as the word
/// "rate", "generate" and "separate" do not). Percentages without a rate word
/// (a fee cap of `+0.5%`) and rate talk without a figure both pass.
fn rate_lines(body: &str) -> Vec<usize> {
    let mut out = Vec::new();
    for (n, line) in body.lines().enumerate() {
        let b = line.as_bytes();
        let pct = b.windows(2).any(|w| w[0].is_ascii_digit() && w[1] == b'%');
        let word = line.split(|c: char| !c.is_ascii_alphanumeric()).any(|w| {
            matches!(
                w.to_ascii_lowercase().as_str(),
                "apy" | "apr" | "rate" | "rates"
            )
        });
        if pct && word {
            out.push(n + 1);
        }
    }
    out
}

#[test]
fn no_shipped_skill_names_a_contract_address_or_a_hard_coded_rate() {
    let repo = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let files = skill_files(&repo);
    assert!(files.len() >= SHIPPED_SKILLS.len(), "skill walk is broken");
    let mut found = Vec::new();
    for p in files {
        let body = std::fs::read_to_string(&p).unwrap();
        let rel = p.strip_prefix(&repo).unwrap_or(&p).display().to_string();
        for n in address_lines(&body) {
            found.push(format!(
                "{rel}:{n}: contract address — read it from Orbit's tools"
            ));
        }
        for n in rate_lines(&body) {
            found.push(format!(
                "{rel}:{n}: hard-coded rate — teach how to read the live one"
            ));
        }
    }
    assert!(found.is_empty(), "{}", found.join("\n"));
}

/// The two scanners catch what they claim to, and leave ordinary prose alone.
#[test]
fn address_and_rate_scanners_catch_injected_values() {
    let addr = format!("Deposit to 0x{} today.", "aB".repeat(20));
    assert_eq!(address_lines(&addr), vec![1]);
    assert_eq!(address_lines(&format!("0x{}", "1".repeat(40))), vec![1]);
    assert!(address_lines("Send to the 0x… address Orbit shows.").is_empty());
    assert!(address_lines(&format!("0x{}", "1".repeat(39))).is_empty());

    assert_eq!(rate_lines("Aave pays 4.2% APY on USDC."), vec![1]);
    assert_eq!(rate_lines("The borrow rate is 7% right now."), vec![1]);
    assert_eq!(rate_lines("apr: 12%"), vec![1]);
    // Not a rate: a percentage with no rate word, a rate word with no figure,
    // a figure separated from its sign, words that only contain "rate".
    assert!(rate_lines("within its purchase cap (+0.5%)").is_empty());
    assert!(rate_lines("Read the live supply rate from the market.").is_empty());
    assert!(rate_lines("separate and generate 10% of the time").is_empty());
}

/// A funded completion offers five next moves, "Build your portfolio" first and recommended,
/// routed to the portfolio-construction skill; the user picks and the agent does not start it
/// unasked. The funding ask points at the funding skill.
#[test]
fn the_onboarding_skill_offers_five_moves_and_points_at_the_new_skills() {
    let path = "skills/orbit-onboarding/SKILL.md";
    let body = std::fs::read_to_string(path).unwrap_or_else(|e| panic!("{path}: {e}"));
    for needle in [
        "five next moves",
        "Build your portfolio",
        "recommended",
        "orbit-portfolio-construction",
        "orbit-funding-the-safe",
    ] {
        assert!(body.contains(needle), "{path} must say `{needle}`");
    }
    for stale in ["four next moves", "and no others"] {
        assert!(
            !body.contains(stale),
            "{path} still says `{stale}`: the funded menu is five moves, portfolio construction first"
        );
    }
}

// ───────────── evergreen figures, block-scalar descriptions ─────────────

/// Paragraphs (runs of non-blank lines) with the 1-based line each starts on,
/// joined with spaces, so a figure and its unit wrapped across lines still meet.
fn paragraphs(body: &str) -> Vec<(usize, String)> {
    let mut out: Vec<(usize, String)> = Vec::new();
    let mut cur: Option<(usize, String)> = None;
    for (n, line) in body.lines().enumerate() {
        if line.trim().is_empty() {
            if let Some(p) = cur.take() {
                out.push(p);
            }
            continue;
        }
        match cur.as_mut() {
            Some((_, text)) => {
                text.push(' ');
                text.push_str(line.trim());
            }
            None => cur = Some((n + 1, line.trim().to_string())),
        }
    }
    out.extend(cur);
    out
}

/// What makes a knowledge skill go stale, by one documented rule applied to whole paragraphs of
/// the knowledge skills (the onboarding skill's enforced `+0.5%` cap is outside this population):
/// - a percentage or basis-point figure: a digit, optional spaces, then `%`,
///   `percent`, `per cent`, `bps` or `basis point` (any case), with or
///   without a rate word nearby;
/// - a price: `$`, `€` or `£`, optional spaces, then a digit;
/// - a year: a standalone four-digit number starting with `20`.
fn evergreen_findings(body: &str) -> Vec<(usize, &'static str)> {
    const UNITS: &[&str] = &["%", "percent", "per cent", "bps", "basis point"];
    let mut out = Vec::new();
    for (start, para) in paragraphs(body) {
        let lower = para.to_lowercase();
        let chars: Vec<char> = lower.chars().collect();
        let mut kinds: Vec<&'static str> = Vec::new();
        for (i, c) in chars.iter().enumerate() {
            if c.is_ascii_digit() {
                let rest: String = chars[i + 1..].iter().collect();
                if UNITS.iter().any(|u| rest.trim_start().starts_with(u)) {
                    kinds.push("percentage or basis points");
                }
            }
            if matches!(c, '$' | '€' | '£') {
                let rest: String = chars[i + 1..].iter().collect();
                if rest.trim_start().starts_with(|d: char| d.is_ascii_digit()) {
                    kinds.push("price");
                }
            }
            // A standalone four-digit number starting with 20.
            let boundary = |j: Option<&char>| j.is_none_or(|x| !x.is_alphanumeric());
            if *c == '2'
                && boundary(i.checked_sub(1).and_then(|j| chars.get(j)))
                && chars.get(i + 1) == Some(&'0')
                && chars.get(i + 2).is_some_and(char::is_ascii_digit)
                && chars.get(i + 3).is_some_and(char::is_ascii_digit)
                && boundary(chars.get(i + 4))
            {
                kinds.push("year");
            }
        }
        kinds.dedup();
        out.extend(kinds.into_iter().map(|k| (start, k)));
    }
    out
}

/// The value of a top-level frontmatter key, reading YAML block scalars
/// (`key: >`, `key: |`, with optional `-`/`+`) as their indented lines joined.
fn frontmatter_value(body: &str, key: &str) -> Option<String> {
    let rest = body.strip_prefix("---\n")?;
    let end = rest.find("\n---")?;
    let lines: Vec<&str> = rest[..end].lines().collect();
    let at = lines.iter().position(|l| {
        !l.starts_with([' ', '\t']) && l.split_once(':').is_some_and(|(k, _)| k.trim() == key)
    })?;
    let value = lines[at].split_once(':').map(|(_, v)| v.trim())?;
    if !matches!(value, ">" | "|" | ">-" | "|-" | ">+" | "|+") {
        return Some(value.to_string());
    }
    let block: Vec<&str> = lines[at + 1..]
        .iter()
        .take_while(|l| l.is_empty() || l.starts_with([' ', '\t']))
        .map(|l| l.trim())
        .filter(|l| !l.is_empty())
        .collect();
    Some(block.join(" "))
}

#[test]
fn evergreen_scanner_catches_figures_prices_and_years_paragraph_wide() {
    for (text, why) in [
        ("Aave pays 4% APY.", "percent"),
        ("It yields 4 % right now.", "percent with a space"),
        ("The borrow rate\nis 4% today.", "rate word wrapped"),
        ("Suppliers earn 4.5 percent APY.", "percent spelled out"),
        ("Funding is 0.01% per hour.", "funding figure"),
        ("A fee of 25 bps applies.", "basis points"),
        ("ETH was $3,200 as of 2026-10-05.", "price and date"),
        ("ETH was € 3.200.", "euro price"),
        ("In 2025 the market changed.", "year"),
    ] {
        assert!(
            !evergreen_findings(text).is_empty(),
            "not caught ({why}): {text}"
        );
    }
    let both = evergreen_findings("ETH was $3,200 as of 2026-10-05.");
    assert!(both.iter().any(|(_, k)| *k == "price"), "{both:?}");
    assert!(both.iter().any(|(_, k)| *k == "year"), "{both:?}");
    // The line reported is the paragraph's first line.
    assert_eq!(evergreen_findings("intro\n\nfirst\nthen 4%")[0].0, 3);
    for text in [
        "Read the live supply rate from the market.",
        "EIP-4626 and EIP-7540 are vault standards.",
        "Keep three months of bills easy to reach; two or three slices are plenty.",
        "Version 0.1.0-rc.3 of 12 skills.",
        "Ask in 1 short message, then 2020x is not a year.",
    ] {
        assert!(
            evergreen_findings(text).is_empty(),
            "false positive: {text} -> {:?}",
            evergreen_findings(text)
        );
    }
}

#[test]
fn frontmatter_reads_block_scalar_descriptions() {
    let fold = "---\nname: x\ndescription: >\n  Load when the user asks.\n  Second line.\nmetadata:\n  version: 1\n---\nbody\n";
    assert_eq!(
        frontmatter_value(fold, "description").as_deref(),
        Some("Load when the user asks. Second line.")
    );
    for empty in [
        "---\nname: x\ndescription: >\n---\nbody\n",
        "---\nname: x\ndescription: |-\n   \n\t\nmetadata:\n  version: 1\n---\nbody\n",
        "---\nname: x\ndescription:\n---\nbody\n",
    ] {
        assert_eq!(
            frontmatter_value(empty, "description")
                .as_deref()
                .unwrap_or(""),
            "",
            "{empty:?}"
        );
    }
    assert_eq!(
        frontmatter_value("---\nname: plain\n---\n", "name").as_deref(),
        Some("plain")
    );
}

#[test]
fn knowledge_skills_carry_no_figures_prices_or_years() {
    let repo = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let mut found = Vec::new();
    for dir in KNOWLEDGE_SKILLS {
        let rel = format!("skills/{dir}/SKILL.md");
        let body =
            std::fs::read_to_string(repo.join(&rel)).unwrap_or_else(|e| panic!("{rel}: {e}"));
        for (n, kind) in evergreen_findings(&body) {
            found.push(format!(
                "{rel}:{n}: {kind} — teach how to read the live value instead"
            ));
        }
    }
    assert!(found.is_empty(), "{}", found.join("\n"));
}

/// User-facing safety and tool-contract wording in the knowledge skills holds.
#[test]
fn knowledge_skill_review_fixes_hold() {
    let read = |dir: &str| {
        let rel = format!("skills/{dir}/SKILL.md");
        std::fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join(&rel))
            .unwrap_or_else(|e| panic!("{rel}: {e}"))
    };
    let mut problems = Vec::new();
    fn need(problems: &mut Vec<String>, dir: &str, body: &str, yes: &[&str], no: &[&str]) {
        // Prose wraps; compare with whitespace collapsed.
        let body = body.split_whitespace().collect::<Vec<_>>().join(" ");
        for y in yes {
            if !body.contains(y) {
                problems.push(format!("{dir}: must say `{y}`"));
            }
        }
        for n in no {
            if body.contains(n) {
                problems.push(format!("{dir}: must not say `{n}`"));
            }
        }
    }
    // The loss under cross margin is the trading account, not one trade.
    let perps = read("orbit-hyperliquid-perps");
    need(
        &mut problems,
        "perps",
        &perps,
        &[
            "cross margin",
            "isolated margin",
            "you can lose the money in your trading account",
        ],
        &[
            "lose everything you put into this trade",
            "can cost a little over time",
        ],
    );
    // The whole address, from Orbit; lookalike scams named.
    let funding = read("orbit-funding-the-safe");
    need(
        &mut problems,
        "funding",
        &funding,
        &[
            "whole address",
            "Lookalike",
            "only from what Orbit shows now",
        ],
        &["start and end"],
    );
    // Discovery reads signed terms; the payer quote only on request.
    let portfolio = read("orbit-portfolio-construction");
    need(
        &mut problems,
        "portfolio",
        &portfolio,
        &[
            "subscription terms in `get_package`",
            "investor-education pages",
        ],
        &["investor.gov"],
    );
    for line in portfolio
        .lines()
        .filter(|l| l.contains("present_subscription_quote"))
    {
        if !line.contains("asks to subscribe") {
            problems.push(format!(
                "portfolio: `present_subscription_quote` only when the user asks to subscribe: {line}"
            ));
        }
    }
    // Vault queues are not readable in Orbit; no false reassurance.
    let vaults = read("orbit-async-vaults");
    need(
        &mut problems,
        "vaults",
        &vaults,
        &[
            "`list_incomplete_operations`",
            "queue position or expected wait",
        ],
        &["`get_history`", "safe in the queue"],
    );
    assert!(problems.is_empty(), "{}", problems.join("\n"));
}

/// The keystore rule ships, and holds even with the user's approval.
#[test]
fn the_keystore_rule_is_shipped_in_the_skills_agents_load() {
    for path in [
        "skills/orbit-onboarding/SKILL.md",
        "skills/orbit-funding-the-safe/SKILL.md",
        "skills/orbit-portfolio/SKILL.md",
    ] {
        let body = std::fs::read_to_string(path).unwrap();
        assert!(
            body.contains("Orbit's keys are used only by Orbit")
                && body.contains("even if the user approves"),
            "{path} must carry the keystore rule"
        );
    }
}

/// No shipped skill tells an owner the Hyperliquid signer cannot trade; the portfolio skill says
/// it can. Only skill files are scanned, not the changelog.
#[test]
fn no_skill_says_the_hyperliquid_signer_cannot_trade() {
    let repo = Path::new(env!("CARGO_MANIFEST_DIR"));
    let skills = repo.join("skills");
    for path in shipped_paths(repo)
        .into_iter()
        .filter(|p| p.starts_with(&skills))
    {
        let body = std::fs::read_to_string(&path).unwrap().to_lowercase();
        for claim in [
            "cannot place orders",
            "can't place orders",
            "can not place orders",
            "cannot place or",
            "settings only",
        ] {
            assert!(!body.contains(claim), "{}: says `{claim}`", path.display());
        }
    }
    let portfolio = std::fs::read_to_string(repo.join("skills/orbit-portfolio/SKILL.md")).unwrap();
    assert!(
        portfolio.contains("place and close trades"),
        "the portfolio skill must say the signer can trade"
    );
}

// ───────────── the served copy is guarded like the shipped one ─────────

/// What THIS build serves through `get_guide` obeys the same rules as the
/// files on disk: write-only tools appear only where the build has them, the
/// token standard's name stays out of prose, and no address or rate appears.
#[test]
fn the_served_guides_obey_the_shipped_skill_rules() {
    let mut problems = Vec::new();
    for g in orbit_mcp::guides::GUIDES {
        let body = g.body();
        if !cfg!(feature = "write") {
            for tok in WRITE_ONLY_TOOLS {
                if body.contains(&format!("`{tok}")) {
                    problems.push(format!("{} (served, read-only): `{tok}`", g.name));
                }
            }
        }
        for (n, line) in body.lines().enumerate() {
            let prose: String = line
                .split('`')
                .enumerate()
                .filter(|(i, _)| i % 2 == 0)
                .map(|(_, p)| p)
                .collect::<Vec<_>>()
                .join(" ");
            let up = prose.to_ascii_uppercase();
            if up.contains("ERC20") || up.contains("ERC-20") {
                problems.push(format!(
                    "{}:{} (served): token standard in prose",
                    g.name,
                    n + 1
                ));
            }
        }
        if !address_lines(&body).is_empty() || !rate_lines(&body).is_empty() {
            problems.push(format!("{} (served): address or hard-coded rate", g.name));
        }
        if g.description().trim().is_empty() {
            problems.push(format!("{} (served): empty description", g.name));
        }
    }
    assert!(problems.is_empty(), "{}", problems.join("\n"));
}

/// The served list and the reviewed shipped list are the same list.
#[test]
fn the_served_guides_are_the_reviewed_skill_set() {
    let served: Vec<&str> = orbit_mcp::guides::GUIDES.iter().map(|g| g.name).collect();
    assert_eq!(served, SHIPPED_SKILLS);
}

/// The served onboarding guide names the setup tools exactly where the build has them, and never
/// the owner page's link command or the owner token (the bearer stays out of every agent-visible
/// text).
#[test]
fn the_served_onboarding_guide_names_the_setup_tools_per_build_and_no_owner_secret() {
    let g = orbit_mcp::guides::find("orbit-onboarding").unwrap();
    let body = g.body();
    for tool in [
        "open_owner_wizard",
        "get_quick_setup_run",
        "propose_reviewed_batch",
        "use_safe_service_for_setup",
    ] {
        assert_eq!(
            body.contains(&format!("`{tool}`")),
            cfg!(feature = "write"),
            "{tool}: served only by the build that has it"
        );
    }
    for guide in orbit_mcp::guides::GUIDES {
        let text = guide.body();
        for secret in ["owner-url", "owner_url", "owner-token", "owner_token"] {
            assert!(!text.contains(secret), "{}: names `{secret}`", guide.name);
        }
    }
}

/// The shipped skills teach the one Safe identity shape and never tell an agent to pass the older
/// `identity`, `scope` or `setup_scope` objects.
#[test]
fn shipped_skills_never_teach_the_older_identity_shapes() {
    let repo = Path::new(env!("CARGO_MANIFEST_DIR"));
    let older = [
        "`identity`",
        "`scope`",
        "`setup_scope`",
        "setup_scope:",
        "identity:",
        "identity and revision",
        "exact identity",
        "plan's identity",
    ];
    let mut offenders = Vec::new();
    for path in skill_files(repo) {
        let body = std::fs::read_to_string(&path).unwrap();
        for (n, line) in body.lines().enumerate() {
            for phrase in older {
                if line.contains(phrase) {
                    offenders.push(format!("{}:{}: {phrase}", path.display(), n + 1));
                }
            }
        }
    }
    assert!(
        offenders.is_empty(),
        "skills teach an older identity shape:\n{}",
        offenders.join("\n")
    );
}

/// The lending and capital-efficiency guides say the curator's market data is the source of truth
/// for yields and rates, Orbit has no on-chain rate read, and its yield is the curator's figure
/// computed by the method `apr.methodology` names (so another app's number can differ). No guide
/// calls it a smoothed average.
#[test]
fn the_guides_say_the_curators_market_data_is_the_source_of_yields() {
    let repo = Path::new(env!("CARGO_MANIFEST_DIR"));
    for guide in ["orbit-onchain-lending", "orbit-capital-efficiency"] {
        let body = std::fs::read_to_string(repo.join("skills").join(guide).join("SKILL.md"))
            .unwrap()
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ");
        for needed in [
            "source of truth for yields and rates",
            "no on-chain rate read and none is needed",
            "the curator's figure, computed by the method `apr.methodology` names",
            "may show a different number for the same moment",
        ] {
            assert!(body.contains(needed), "{guide} must say: {needed}");
        }
    }
    for guide in SHIPPED_SKILLS {
        let body = std::fs::read_to_string(repo.join("skills").join(guide).join("SKILL.md"))
            .unwrap()
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ");
        assert!(
            !body.contains("smoothed"),
            "{guide}: the curator's yield is not called smoothed"
        );
    }
}

/// The guides tell an agent acting alone what it may rely on, and nothing in them adds caution
/// Orbit doesn't have.
#[test]
fn the_guides_do_not_make_an_agent_over_cautious() {
    let repo = Path::new(env!("CARGO_MANIFEST_DIR"));
    let read = |guide: &str| {
        std::fs::read_to_string(repo.join("skills").join(guide).join("SKILL.md"))
            .unwrap()
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
    };
    let portfolio = read("orbit-portfolio");
    for needed in [
        // Full exits.
        "`bps_to_redeem: 10000`",
        "accept a little dust left behind",
        "keep its decoded revert reason and `refusal.status_for_the_user`",
        // A queued vault's relative exit is a request.
        "For a queued vault it requests the full exit instead",
        // Moving money between the owner's networks: the schema's own names, the USDC route, and
        // the way for every other token.
        "it does not have to come from outside",
        "`call: {kind: \"bridge\", order: {...}}`",
        "`input_token` and `output_token` (both required)",
        "USDC uses Circle's transfer (`bridge_id: 3`). Check the route first with `get_setup_bridge_eligibility`",
        "Other tokens can't be sent directly: swap to USDC, send the USDC, then swap back on the other network.",
        "Orbit no longer starts transfers through Across (`bridge_id: 1`), even if a package lists that route.",
        "A successful send means the money has left, not that it has arrived",
        // A partial total.
        "A partial total leaves out only the named part",
        "it is not a reason to hold other actions",
        // as_of versus Orbit's feed age.
        "Orbit's staleness limits measure when Orbit last received the feed",
        "An older `as_of` is not on its own a reason to hold.",
        // The curator's APR statistics.
        "`apr_stats`",
        "Orbit adds no thresholds to it",
    ] {
        assert!(
            portfolio.contains(needed),
            "orbit-portfolio must say: {needed}"
        );
    }
    assert!(
        read("orbit-funding-the-safe").contains(
            "Money already in another of the owner's Safes can move across networks (see orbit-portfolio)."
        ),
        "orbit-funding-the-safe must point at moving money between networks"
    );
    assert!(
        !portfolio.contains("the same as the amount for a 1:1 transfer"),
        "orbit-portfolio must word the 1:1 floor for the USDC route only"
    );
    assert!(
        !portfolio.contains("Other tokens use Across"),
        "orbit-portfolio must not offer Across for a new transfer"
    );
    let construction = read("orbit-portfolio-construction");
    for needed in [
        "Acting for an owner who isn't in the chat.",
        "Treat those as their risk appetite.",
        "don't invent thresholds the limits don't contain",
        "ask the owner once",
    ] {
        assert!(
            construction.contains(needed),
            "construction must say: {needed}"
        );
    }
    assert!(!construction.contains("offer a cautious example"));
    for guide in [
        "orbit-capital-efficiency",
        "orbit-onchain-lending",
        "orbit-async-vaults",
        "orbit-hyperliquid-perps",
    ] {
        assert!(
            read(guide).contains("With no one in the chat, the owner's signed limits and recorded instructions answer these"),
            "{guide} must carry the owner-not-in-chat pointer"
        );
    }
}

/// Internal markers never ship in a guide an agent reads; a marked paragraph could be taken as not
/// yet in force.
#[test]
fn no_shipped_guide_carries_an_internal_review_marker() {
    let repo = Path::new(env!("CARGO_MANIFEST_DIR"));
    for path in skill_files(repo) {
        let body = std::fs::read_to_string(&path).unwrap();
        assert!(
            !body.contains("Owner review pending"),
            "{}: internal review marker in a shipped guide",
            path.display()
        );
    }
}
