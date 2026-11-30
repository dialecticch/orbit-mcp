//! Operator-facing strings must read as sentences. A multi-line `format!` without `\` continuations
//! bakes the source indentation into the string (`…NOT proof the                      transaction was
//! not broadcast…`). Scanned over the source because the defect is invisible at the call site; only
//! the emitted string is wrong.

use std::path::{Path, PathBuf};

// Locates the pinned makinax sources (a git dependency) for the repo-wide walk.
#[path = "support/dep_sources.rs"]
mod dep_sources;

/// Files where long space runs are deliberate COLUMN ALIGNMENT, not prose:
/// CLI help/config templates and SQL DDL. Adding a file here should be a
/// conscious "this is a table, not a sentence" decision.
const ALIGNED_BY_DESIGN: &[&str] = &[
    "src/host_ops.rs",      // --help output and the config template
    "src/indexer/store.rs", // CREATE TABLE column alignment
    "src/bin/watchdog.rs",  // --help output (AX-07 gave the watchdog one)
];

/// Long enough that no prose has it, short enough to catch a modest indent.
const RUN: usize = 12;

/// Does this source line carry baked-in indentation inside a live string?
fn offends(line: &str) -> bool {
    let body = line.trim_start();
    if body.starts_with("//") {
        return false;
    }
    let run = " ".repeat(RUN);
    let Some(at) = body.find(&run) else {
        return false;
    };
    // Trailing whitespace is rustfmt's job.
    if body[at..].trim().is_empty() {
        return false;
    }
    // Padding that lines a TRAILING comment up into a column, or a run sitting
    // inside one. Neither is ever emitted.
    if body[at..].trim_start().starts_with("//") || body[..at].contains(" //") {
        return false;
    }
    true
}

/// Markdown under a directory — the shipped skills are installed artifacts,
/// so their prose is operator-facing too.
fn md_files(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for e in entries.flatten() {
        let p = e.path();
        if p.is_dir() {
            md_files(&p, out);
        } else if p.extension().is_some_and(|x| x == "md") {
            out.push(p);
        }
    }
}

fn rs_files(dir: &Path, out: &mut Vec<PathBuf>) {
    for e in std::fs::read_dir(dir).unwrap().flatten() {
        let p = e.path();
        if p.is_dir() {
            rs_files(&p, out);
        } else if p.extension().is_some_and(|x| x == "rs") {
            out.push(p);
        }
    }
}

/// `ALIGNED_BY_DESIGN` exempts whole files, which is too coarse for `src/host_ops.rs`: it holds
/// `--help` output and the config template, where column alignment is deliberate, but also
/// `OWNER_PAGE_GUIDANCE`, which is prose an agent reads. This names that prose explicitly rather than
/// widening the walk. Two spaces is already wrong in a sentence, so the threshold here is 2, not
/// `RUN`.
#[test]
fn agent_facing_prose_constants_carry_no_baked_in_indentation() {
    let prose: &[(&str, &str)] = &[(
        "host_ops::OWNER_PAGE_GUIDANCE",
        orbit_mcp::host_ops::OWNER_PAGE_GUIDANCE,
    )];
    // POSITIVE CONTROL: an empty list would pass every assertion below while
    // examining nothing, which is the failure this whole test exists to name.
    assert!(
        !prose.is_empty(),
        "no agent-facing prose constant is listed, so this test examined nothing"
    );
    for (name, text) in prose {
        assert!(
            !text.contains("  "),
            "{name} carries a run of spaces inside a sentence an agent relays verbatim — \
             `cargo fmt` collapses line continuations and keeps the padding as content: {text:?}"
        );
        assert!(
            !text.contains('\n'),
            "{name} carries a newline; it is relayed inside other sentences: {text:?}"
        );
    }
    println!("agent-facing prose constants checked: {}", prose.len());
}

#[test]
fn operator_facing_strings_have_no_baked_in_indentation() {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let mut files = Vec::new();
    rs_files(&root.join("src"), &mut files);
    // Repo-wide: operator-facing strings that moved into makinax are still
    // shipped by this product (read from its pinned git checkout).
    let makinax_src = dep_sources::makinax_src();
    rs_files(&makinax_src, &mut files);
    assert!(!files.is_empty(), "scanned nothing — the walk is broken");

    let mut hits = Vec::new();
    for f in &files {
        let rel = match f.strip_prefix(&root) {
            Ok(r) => r.to_string_lossy().to_string(),
            Err(_) => format!(
                "makinax/src/{}",
                f.strip_prefix(&makinax_src).unwrap().to_string_lossy()
            ),
        };
        if ALIGNED_BY_DESIGN.contains(&rel.as_str()) {
            continue;
        }
        for (i, line) in std::fs::read_to_string(f).unwrap().lines().enumerate() {
            if offends(line) {
                hits.push(format!(
                    "{rel}:{}: …{}",
                    i + 1,
                    line.trim().chars().take(110).collect::<String>()
                ));
            }
        }
    }

    assert!(
        hits.is_empty(),
        "these strings carry baked-in source indentation:\n  {}\n\n\
         Break the literal with a trailing `\\` so the continuation's indentation is not \
         part of the string. These are what a stranded tester reads.",
        hits.join("\n  "),
    );
}

/// Positive control: a scan that silently stops matching reads like a clean tree, so these are the
/// shapes it must keep catching.
#[test]
fn the_detector_still_recognises_the_defect_it_was_written_for() {
    let bad = [
        r#"    "the broadcast outcome is UNKNOWN, not failed; the operation is                  recorded pending""#,
        r#"        "caps were NOT validated (could not read them: {e}).              If they do not parse there""#,
    ];
    for line in bad {
        assert!(offends(line), "must still be caught: {line}");
    }

    let fine = [
        r#"                "a properly continued string — \"#,
        r#"        "capacity": { "deposit_open": true },              // missing withdraw_open"#,
        r#"    // a comment aligned                     however it likes"#,
        r#"    let url = "https://example.com/x";"#,
    ];
    for line in fine {
        assert!(!offends(line), "must not fire on: {line}");
    }
}

/// No operator-facing string may point at a path that only exists in the source repo
/// (`example.config.toml in the repo`, `skills/orbit-onboarding in the repo`,
/// `packaging/watchdog.example.toml`): the reader cannot open the repo. Shipped files are named by
/// their installed path, and this asserts the phrasing never comes back.
#[test]
fn shipped_text_never_points_into_the_source_repo() {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let mut files = Vec::new();
    rs_files(&root.join("src"), &mut files);
    // Text that moved into makinax is still shipped by this product (read
    // from its pinned git checkout).
    rs_files(&dep_sources::makinax_src(), &mut files);
    // Homebrew caveats and the shipped data files (including the skills, which are installed
    // artifacts) are read by every installer, so both count.
    for f in [
        "packaging/homebrew/orbit-mcp.rb",
        "packaging/homebrew/orbit-mcp-readonly.rb",
        "example.config.toml",
        "packaging/watchdog.example.toml",
    ] {
        files.push(root.join(f));
    }
    let mut shipped_md = Vec::new();
    md_files(&root.join("skills"), &mut shipped_md);
    files.extend(shipped_md);

    // Phrases that promise a checkout the reader does not have. Each carries a trailing boundary on
    // purpose: "in the report" contains "in the repo" and points at nothing.
    const DANGLING: &[&str] = &[
        "in the repo ",
        "in the repo)",
        "in the repo/",
        "in the repo,",
        "in the repo.",
        "in this repo",
        "from the repo",
    ];

    let mut hits = Vec::new();
    for f in &files {
        let Ok(body) = std::fs::read_to_string(f) else {
            continue;
        };
        let rel = f
            .strip_prefix(&root)
            .unwrap_or(f)
            .to_string_lossy()
            .to_string();
        for (i, line) in body.lines().enumerate() {
            let t = line.trim_start();
            // Source comments explain things to developers, who DO have the
            // checkout. Only emitted text matters.
            if t.starts_with("//") || t.starts_with('#') {
                continue;
            }
            for phrase in DANGLING {
                if line.contains(phrase) {
                    hits.push(format!(
                        "{rel}:{}: “{phrase}” — {}",
                        i + 1,
                        t.trim().chars().take(80).collect::<String>()
                    ));
                }
            }
        }
    }
    assert!(
        hits.is_empty(),
        "these shipped strings point at a repo the reader cannot open:\n  {}\n\n\
         Ship the file and name its installed path (host_ops::shipped_docs_dir) instead.",
        hits.join("\n  "),
    );
}

/// Onboarding-path tools must never call the flow a migration: the migration reassurance line must
/// not appear in `compose_root`'s response. The migration tools keep their wording; the
/// compose/onboard path carries its own (`FUNDS_NEVER_MOVE_COMPOSE`).
#[test]
fn onboarding_path_tools_do_not_borrow_migration_copy() {
    let src = concat!(
        include_str!("../src/tools/mod.rs"),
        include_str!("../src/tools/onboard_tools.rs"),
        include_str!("../src/tools/compose_tools.rs"),
    );
    for tool in [
        "async fn compose_root(",
        "async fn generate_onboarding_batch(",
    ] {
        let start = src.find(tool).unwrap_or_else(|| panic!("{tool} exists"));
        let end = src[start..]
            .find("\n    #[tool(")
            .map(|e| start + e)
            .unwrap_or(src.len());
        let body = &src[start..end];
        assert!(
            !body.contains("migrate::FUNDS_NEVER_MOVE"),
            "{tool} borrows the migration reassurance line — onboarding is not a migration"
        );
        assert!(
            body.contains("FUNDS_NEVER_MOVE_COMPOSE"),
            "{tool} must carry the compose-path wording"
        );
    }
}

/// Every compose_root refusal past the `.rejected.toml` write goes through `refuse(…)`, which records
/// the audit row that makes the artifact traceable to why; a bare `McpError::invalid_params` in this
/// span is a refusal that would vanish.
#[test]
fn compose_refusals_past_the_rejected_artifact_are_audited() {
    let src = include_str!("../src/tools/compose_tools.rs");
    let start = src
        .find("let refuse = |reason: String|")
        .expect("refuse helper exists");
    let end = start
        + src[start..]
            .find("// PROMOTE. Everything that could refuse has now returned")
            .expect("promotion marker exists");
    let span = &src[start..end];
    // Skip past the helper's own body (it legitimately constructs the error).
    let body_start = span.find("};").map(|i| i + 2).unwrap_or(0);
    let span = &span[body_start..];
    assert_eq!(
        span.matches("return Err(McpError::invalid_params(").count(),
        0,
        "a refusal in the rejected-artifact span bypasses the audit — route it through refuse()"
    );
    // The one internal-class arm (harness instability) audits BEFORE
    // returning; its `let _ = refuse(…)` is the receipt.
    assert!(
        span.contains("let _ = refuse(reason.clone());"),
        "the infra arm must audit too"
    );
}

/// Every response field a shipped skill instructs the agent to use by name must be a field the named
/// tool's source actually emits. Narrow by design: these four are the ones whose drift shipped stale
/// prose.
#[test]
fn skill_named_response_fields_exist_in_the_tools_that_emit_them() {
    let tools_src = concat!(
        include_str!("../src/tools/mod.rs"),
        include_str!("../src/tools/onboard_tools.rs"),
        include_str!("../src/tools/compose_tools.rs"),
    );
    let body_of = |tool: &str| {
        let start = tools_src
            .find(&format!("async fn {tool}("))
            .unwrap_or_else(|| panic!("{tool} exists"));
        let end = tools_src[start..]
            .find("\n    #[tool(")
            .map(|e| start + e)
            .unwrap_or(tools_src.len());
        &tools_src[start..end]
    };
    for (tool, field) in [
        ("compose_root", "\"tx_builder_json\""),
        ("compose_root", "\"installation\""),
        ("compose_root", "\"sim\""),
        ("generate_onboarding_batch", "\"tx_builder_json\""),
        ("generate_onboarding_batch", "\"nothing_to_do\""),
    ] {
        assert!(
            body_of(tool).contains(field),
            "skills instruct agents to read {field} from {tool}, but the tool no longer emits \
             it — update the skills (and skill-surface-guard) with the surface change"
        );
    }
}

/// The README's front door is `orbit-mcp onboard`, not a hand-edit: the Quickstart's config step must
/// name `onboard`; any hand-edit instruction must sit under a reporting-only marker.
#[test]
fn readme_quickstart_leads_with_onboard_not_a_hand_edit() {
    let readme = include_str!("../README.md");
    let quickstart = readme
        .split("## Quickstart")
        .nth(1)
        .and_then(|s| s.split("\n## ").next())
        .expect("Quickstart section exists");
    assert!(
        quickstart.contains("orbit-mcp onboard"),
        "the Quickstart must name `orbit-mcp onboard` as the config step"
    );
    // Any `$EDITOR …config.toml` hand-edit must be inside a reporting-only
    // <details> block, never the primary path.
    if let Some(idx) = quickstart.find("$EDITOR") {
        let before = &quickstart[..idx];
        let block = before
            .rfind("<details>")
            .map(|d| &before[d..])
            .unwrap_or("");
        assert!(
            block.to_lowercase().contains("reporting-only")
                || block.to_lowercase().contains("hand-write"),
            "a `$EDITOR config.toml` instruction must be marked reporting-only, \
             not the front door"
        );
    }
}
