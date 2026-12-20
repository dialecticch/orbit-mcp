//! The owner page's token, and any link that carries it, never reaches the
//! agent. The agent opens the page with `open_owner_wizard`, which hands the
//! BROWSER a one-time code (never the token, never on argv) and answers with a
//! plain sentence; `orbit-mcp owner-url` prints the tokened link for the user's
//! own terminal only.
//!
//! A static guard over the code that could build or read the owner link or
//! token, plus the agent-facing skills. Runtime coverage of the mandate
//! presentation lives in `write_tools.rs`
//! (`the_wizard_mandate_presentation_never_carries_the_owner_token`).
#[path = "support/production_scan.rs"]
mod production_scan;
use production_scan::{production, rust_files};
use std::path::Path;

const ROOT: &str = env!("CARGO_MANIFEST_DIR");

/// Builders of the owner link, matched as bare identifiers so an alias or a
/// method reference is still seen.
const BUILDERS: [&str; 5] = [
    "owner_url_from",
    "owner_url_waiting",
    "owner_landing_url_from",
    "owner_page_url_from",
    // The bare name too (`use crate::host_ops::{owner_url}`); the boundary check
    // keeps it from matching the longer names above.
    "owner_url",
];

fn builder_uses(code: &str) -> Vec<&'static str> {
    BUILDERS
        .iter()
        .copied()
        .filter(|b| {
            code.match_indices(b).any(|(i, _)| {
                let after = code[i + b.len()..].chars().next();
                !after.is_some_and(|c| c.is_alphanumeric() || c == '_')
            })
        })
        .collect()
}

fn files() -> Vec<(String, String)> {
    let mut files = Vec::new();
    rust_files(&Path::new(ROOT).join("src"), &mut files);
    files
        .into_iter()
        .map(|f| {
            let rel = f
                .strip_prefix(ROOT)
                .unwrap()
                .to_string_lossy()
                .replace('\\', "/");
            (rel, std::fs::read_to_string(&f).unwrap())
        })
        .collect()
}

/// The guard's own scanner sees production code after an early test module.
#[test]
fn the_scanner_sees_production_code_after_a_test_module() {
    let planted = "fn a() {}\n#[cfg(test)]\nmod early;\n#[cfg(test)]\nmod tests {\n    fn t() { let x = \"{\"; crate::host_ops::owner_url_from(&s); }\n}\n\npub fn late() -> String {\n    crate::host_ops::owner_url_from(&settings).unwrap()\n}\n";
    let code = production(planted);
    assert!(code.contains("pub fn late()"), "{code}");
    assert_eq!(builder_uses(&code), vec!["owner_url_from"]);
    let alias = production("use crate::host_ops::owner_url_from as u;\nfn f() { u(&s) }\n");
    assert_eq!(builder_uses(&alias), vec!["owner_url_from"]);
    let only_test =
        production("#[cfg(test)]\nmod tests {\n    fn t() { owner_url_from(&s); }\n}\n");
    assert!(builder_uses(&only_test).is_empty());
    let doc = production(
        "/// see #[cfg(test)] below\npub fn f() { crate::host_ops::owner_url_from(&s); }\n",
    );
    assert_eq!(
        builder_uses(&doc),
        vec!["owner_url_from"],
        "a cfg in a doc comment hides nothing"
    );
    let bare = production("use crate::host_ops::{owner_url};\nfn f() { owner_url() }\n");
    assert_eq!(builder_uses(&bare), vec!["owner_url"]);
}

/// Only the CLI (`main.rs` prints to the user's own terminal), the module
/// that defines the builders, and the local opener may build the owner link.
#[test]
fn only_the_cli_and_the_local_opener_build_the_owner_link() {
    let allowed = ["src/host_ops.rs", "src/main.rs"];
    // Per file, per builder: owner_launch.rs is the opener itself and takes the
    // link only as its `owner_url` argument, to cut it down to its origin plus a
    // one-time code (exercised below). Every other builder name is still scanned
    // there.
    let allowed_uses: &[(&str, &str)] = &[("src/owner_launch.rs", "owner_url")];
    let opener_file = "src/tools/write_tools.rs";
    let mut offenders = Vec::new();
    for (rel, src) in files() {
        if allowed.contains(&rel.as_str()) {
            continue;
        }
        let code = production(&src);
        if rel == opener_file {
            // The one sanctioned use: `open_owner_wizard` waits for the page,
            // then hands the link to `open_owner_page_at`, which gives the
            // browser a one-time code and never returns the link.
            let opener = code
                .split("pub(crate) async fn open_owner_wizard(")
                .nth(1)
                .and_then(|body| body.split("\n    }\n").next())
                .expect("open_owner_wizard exists");
            assert_eq!(builder_uses(opener), vec!["owner_url_waiting"]);
            // `open_owner_page_at` is `open_owner_page` with an optional Rules key (#336): only
            // a known key is added to the launch, never the link, and both answers are built
            // from whether it opened and, for a rule, the rule's place; never from the link.
            assert!(opener.contains("open_owner_page_at("));
            assert!(opener.contains("wizard_open_answer(opened)"));
            assert!(opener.contains("rule_page_open_answer(opened, p)"));
            let elsewhere = code.replacen(opener, "", 1);
            for b in builder_uses(&elsewhere) {
                offenders.push((rel.clone(), b));
            }
            continue;
        }
        for b in builder_uses(&code) {
            if !allowed_uses.contains(&(rel.as_str(), b)) {
                offenders.push((rel.clone(), b));
            }
        }
    }
    assert!(
        offenders.is_empty(),
        "an agent-facing path builds the tokened owner link: {offenders:?}"
    );
    // host_ops.rs may not grow another public owner-link builder under a new
    // name.
    let host_ops =
        production(&std::fs::read_to_string(Path::new(ROOT).join("src/host_ops.rs")).unwrap());
    let mut builders: Vec<_> = host_ops
        .lines()
        .filter_map(|l| l.trim().strip_prefix("pub fn owner_"))
        .map(|rest| rest.split('(').next().unwrap().to_string())
        .collect();
    builders.sort();
    builders.dedup();
    assert_eq!(
        builders,
        [
            "landing_url_from",
            "page_url_from",
            // Only wraps text around a link the CLI already built; builds none.
            "serve_text",
            "url",
            "url_from",
            "url_waiting"
        ],
        "a new public owner-link builder needs a place in this guard"
    );
}

/// The token file is named only where it is created, served, printed for
/// the user's terminal, configured, or excluded from a support bundle.
#[test]
fn only_the_owner_page_and_the_cli_read_the_token_file() {
    let allowed = [
        "src/settings.rs",
        "src/owner/mod.rs",
        "src/host_ops.rs",
        "src/support_bundle.rs",
    ];
    let offenders: Vec<_> = files()
        .into_iter()
        .filter(|(rel, _)| !allowed.contains(&rel.as_str()))
        // Whole-file test modules (`tests.rs`, and the per-feature
        // `*_tests.rs` ones, each mounted under `#[cfg(test)]`) build their
        // own hermetic settings.
        .filter(|(rel, _)| {
            !rel.ends_with("/tests.rs")
                && !rel.ends_with("_tests.rs")
                && !rel.contains("/zz_acceptance")
        })
        .filter(|(_, src)| {
            let code = production(src);
            code.contains("token_file") || code.contains("owner-token")
        })
        .map(|(rel, _)| rel)
        .collect();
    assert!(
        offenders.is_empty(),
        "the owner token file is named on an agent path: {offenders:?}"
    );
}

/// No skill tells the agent to relay a tokened link, read the token, or run
/// the command that prints it.
#[test]
fn skills_never_carry_the_owner_token_or_a_tokened_link() {
    let mut stack = vec![Path::new(ROOT).join("skills")];
    let mut offenders = Vec::new();
    while let Some(dir) = stack.pop() {
        for e in std::fs::read_dir(&dir).unwrap() {
            let p = e.unwrap().path();
            if p.is_dir() {
                stack.push(p);
            } else if p.extension().is_some_and(|x| x == "md") {
                let text = std::fs::read_to_string(&p).unwrap();
                for needle in [
                    "?token=",
                    "&token=",
                    "#token=",
                    "owner-token",
                    "token_file",
                    "owner-url",
                ] {
                    if text.contains(needle) {
                        offenders.push((p.display().to_string(), needle));
                    }
                }
            }
        }
    }
    assert!(offenders.is_empty(), "{offenders:?}");
}

/// The opener really puts only a one-time code on the browser's argv.
#[cfg(feature = "write")]
#[test]
fn the_opener_never_puts_the_token_on_argv() {
    let dir = tempfile::tempdir().unwrap();
    let mut argv = String::new();
    orbit_mcp::owner_launch::open_owner_page(
        dir.path(),
        "http://localhost:8437/#token=long-lived-owner-token",
        100,
        None,
        |cmd| {
            argv = cmd
                .get_args()
                .map(|a| a.to_string_lossy().to_string())
                .chain(std::iter::once(
                    cmd.get_program().to_string_lossy().to_string(),
                ))
                .collect::<Vec<_>>()
                .join(" ");
            Ok(())
        },
    )
    .unwrap();
    assert!(!argv.contains("long-lived-owner-token"), "{argv}");
    assert!(
        argv.contains("http://localhost:8437/launch?code="),
        "{argv}"
    );
}
