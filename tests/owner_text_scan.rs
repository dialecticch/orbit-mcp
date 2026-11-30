//! No tool may build an owner-page address into its answer, and no
//! source line may assemble a token query. `open_owner_wizard` hands its
//! address to the browser launcher only (`owner_url_waiting`), which is allowed.
#[path = "support/production_scan.rs"]
mod production_scan;
use production_scan::{production, rust_files};
use std::path::Path;

/// The line up to its first `//` that is not inside a string literal.
fn strip_line_comment(line: &str) -> &str {
    let bytes = line.as_bytes();
    let (mut in_str, mut i) = (false, 0);
    while i < bytes.len() {
        match bytes[i] {
            b'\\' if in_str => i += 1,
            b'"' => in_str = !in_str,
            b'/' if !in_str && bytes.get(i + 1) == Some(&b'/') => return &line[..i],
            _ => {}
        }
        i += 1;
    }
    line
}

#[test]
fn the_comment_strip_keeps_urls_inside_strings() {
    assert_eq!(
        strip_line_comment(r#"let u = "http://x/?token=1"; // note"#),
        r#"let u = "http://x/?token=1"; "#
    );
    assert_eq!(strip_line_comment("// all comment"), "");
}

#[test]
fn tool_answers_never_carry_an_owner_page_address_or_token() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let mut files = Vec::new();
    rust_files(&root.join("src/tools"), &mut files);
    rust_files(&root.join("src/onboard"), &mut files);
    let mut offenders = Vec::new();
    for f in files {
        // Test modules may spell a tokened URL to prove it is refused or
        // redacted; only production code is scanned (brace-aware). Line numbers
        // then refer to the production text.
        let body = production(&std::fs::read_to_string(&f).unwrap());
        for (n, line) in body.lines().enumerate() {
            // A `//` inside a string literal (`"http://…?token="`) is not a
            // comment: cut only at a `//` outside quotes.
            let code = strip_line_comment(line);
            for needle in [
                "owner_url_from(",
                "owner_landing_url_from(",
                "owner_page_url_from(",
                "?token=",
                "&tab=ceremonies",
            ] {
                if code.contains(needle) {
                    offenders.push(format!(
                        "{}:{}: {needle}",
                        f.strip_prefix(root).unwrap().display(),
                        n + 1
                    ));
                }
            }
        }
    }
    assert!(
        offenders.is_empty(),
        "owner-page address in a tool answer:\n  {}",
        offenders.join("\n  "),
    );
}

/// An agent cannot usefully run `orbit-mcp owner-url` itself: its output is the
/// bearer-tokened link, so agent-facing text must say who to ask ("ask your
/// assistant to open the owner page again", or call `open_owner_wizard`) instead
/// of naming the command. Codebase-wide.
///
/// Exemptions:
/// - `src/host_ops.rs`, `src/main.rs`: CLI `--help` text and the `owner-url`
///   /`owner-serve` subcommand handlers' own output, printed in the user's own
///   terminal after they typed that command.
/// - `src/owner/mod.rs`: one `tracing::info!` server log line (never an MCP
///   tool response); the token itself is withheld from it.
/// - `src/tools/tests.rs`: entirely test code; its negative assertions are what
///   this guard wants.
#[test]
fn agent_facing_text_never_names_the_owner_url_command() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let mut files = Vec::new();
    rust_files(&root.join("src"), &mut files);
    const EXEMPT: &[&str] = &[
        "src/host_ops.rs",
        "src/main.rs",
        "src/owner/mod.rs",
        // Entirely test code: `#[cfg(test)] pub(crate) mod tests;` gates the whole
        // file from its parent, so `production()` (which only strips nested
        // `#[cfg(test)]` items within a file) has no boundary to strip.
        "src/tools/tests.rs",
    ];
    let mut offenders = Vec::new();
    for f in files {
        let rel = f.strip_prefix(root).unwrap();
        if EXEMPT.iter().any(|e| rel == Path::new(e)) {
            continue;
        }
        let body = production(&std::fs::read_to_string(&f).unwrap());
        for (n, line) in body.lines().enumerate() {
            let code = strip_line_comment(line);
            if code.contains("owner-url") {
                offenders.push(format!("{}:{}", rel.display(), n + 1));
            }
        }
    }
    assert!(
        offenders.is_empty(),
        "agent-facing text names `owner-url`, outside the reviewed exemptions:\n  {}",
        offenders.join("\n  "),
    );
}
