//! Owner-facing text speaks to the owner as "you" and never implies co-owners.
//! The owner page's own copy is pinned by `src/owner/web/src/ownerWords.test.ts`;
//! this guard covers the Rust strings the owner page and owner messages show.
#[path = "support/production_scan.rs"]
mod production_scan;
use production_scan::{production, rust_files};
use std::path::Path;

const ROOT: &str = env!("CARGO_MANIFEST_DIR");

/// Lowercased phrases that imply co-owners or speak about "the owners"
/// (the same set as the owner page's TS guard, plus the plain word "owners" and
/// "their owners").
const FORBIDDEN: [&str; 16] = [
    // "N of M must approve" reads as other people.
    "must approve",
    "your owners",
    "their owners",
    "its owners",
    "the owners",
    "safe owners",
    "selected owners",
    "current owners",
    "other owners",
    "another owner",
    "each owner",
    "co-owner",
    "owners approve",
    "owners still",
    "owners must",
    "check with your owners",
];

/// String literals that are code identifiers, not text anyone reads: a JSON
/// key and an HTTP route. Kept tiny and explicit.
const IDENTIFIERS: [&str; 2] = ["owners", "/api/proposals/{id}/owners"];

/// Every string literal in `code` as a reader sees it: escapes `\n`, `\t`
/// and `\r` read as a space, a line continuation joins, raw strings
/// (`r"…"`, `r#"…"#`) keep their inner quotes, and `//` or `/* */` comments
/// outside a string are skipped (a `'"'` char literal too).
fn literals(code: &str) -> Vec<(usize, String)> {
    let mut out = Vec::new();
    let b: Vec<char> = code.chars().collect();
    let (mut i, mut line) = (0, 1);
    while i < b.len() {
        let c = b[i];
        if c == '\n' {
            line += 1;
            i += 1;
            continue;
        }
        if c == '/' && b.get(i + 1) == Some(&'/') {
            while i < b.len() && b[i] != '\n' {
                i += 1;
            }
            continue;
        }
        if c == '/' && b.get(i + 1) == Some(&'*') {
            i += 2;
            while i + 1 < b.len() && !(b[i] == '*' && b[i + 1] == '/') {
                if b[i] == '\n' {
                    line += 1;
                }
                i += 1;
            }
            i += 2;
            continue;
        }
        if c == '\'' && i + 2 < b.len() && b[i + 1] == '"' && b[i + 2] == '\'' {
            i += 3;
            continue;
        }
        // A raw string: `r`, any number of `#`, then `"`; it ends at `"` and
        // the same number of `#`.
        let ident_before = i > 0 && (b[i - 1].is_alphanumeric() || b[i - 1] == '_');
        if c == 'r' && !ident_before {
            let mut j = i + 1;
            while j < b.len() && b[j] == '#' {
                j += 1;
            }
            if j < b.len() && b[j] == '"' {
                let hashes = j - i - 1;
                let start = line;
                let mut text = String::new();
                let mut k = j + 1;
                while k < b.len() {
                    if b[k] == '"' && (0..hashes).all(|h| b.get(k + 1 + h) == Some(&'#')) {
                        break;
                    }
                    if b[k] == '\n' {
                        line += 1;
                    }
                    text.push(b[k]);
                    k += 1;
                }
                out.push((start, text));
                i = k + 1 + hashes;
                continue;
            }
        }
        if c == '"' {
            let start = line;
            let mut text = String::new();
            i += 1;
            while i < b.len() && b[i] != '"' {
                if b[i] == '\n' {
                    line += 1;
                }
                if b[i] == '\\' && i + 1 < b.len() {
                    match b[i + 1] {
                        'n' | 't' | 'r' => text.push(' '),
                        '\n' => {
                            // A line continuation: the break and the next
                            // line's indentation are not part of the text.
                            line += 1;
                            i += 2;
                            while i < b.len() && b[i].is_whitespace() {
                                if b[i] == '\n' {
                                    line += 1;
                                }
                                i += 1;
                            }
                            continue;
                        }
                        other => text.push(other),
                    }
                    i += 2;
                    continue;
                }
                text.push(b[i]);
                i += 1;
            }
            out.push((start, text));
        }
        i += 1;
    }
    out
}

/// `{placeholder}` spans removed: a format argument named `owners` is code.
fn without_placeholders(s: &str) -> String {
    let mut out = String::new();
    let mut depth = 0;
    for c in s.chars() {
        match c {
            '{' => depth += 1,
            '}' if depth > 0 => depth -= 1,
            _ if depth == 0 => out.push(c),
            _ => {}
        }
    }
    out
}

/// Every production string in src/ (owner page, owner messages, tool text the
/// agent relays): no co-owner wording, and not the word "owners" at all outside
/// the identifier allowlist. Test-only files are skipped.
#[test]
fn owner_facing_rust_strings_never_imply_co_owners() {
    let mut files = Vec::new();
    rust_files(&Path::new(ROOT).join("src"), &mut files);
    files.retain(|f| {
        let name = f.file_name().unwrap().to_string_lossy();
        name != "tests.rs" && !name.ends_with("_tests.rs") && !name.starts_with("test_support")
    });
    let word = |text: &str| {
        text.split(|c: char| !c.is_alphanumeric() && c != '-' && c != '_')
            .any(|w| w == "owners")
    };
    let mut hits = Vec::new();
    for f in &files {
        let code = production(&std::fs::read_to_string(f).unwrap());
        for (line, lit) in literals(&code) {
            if IDENTIFIERS.contains(&lit.as_str()) {
                continue;
            }
            let lower = without_placeholders(&lit).to_lowercase();
            // Whole words: "the ownership" is not "the owners".
            let has = |p: &str| {
                lower.match_indices(p).any(|(i, _)| {
                    let before = lower[..i].chars().next_back();
                    let after = lower[i + p.len()..].chars().next();
                    !before.is_some_and(char::is_alphanumeric)
                        && !after.is_some_and(char::is_alphanumeric)
                })
            };
            let phrase = FORBIDDEN
                .iter()
                .find(|p| has(p))
                .copied()
                .or(word(&lower).then_some("owners"));
            if let Some(phrase) = phrase {
                hits.push(format!(
                    "{} (production line {line}): {phrase}: {}",
                    f.strip_prefix(ROOT).unwrap().display(),
                    lit.chars().take(120).collect::<String>()
                ));
            }
        }
    }
    assert!(
        files.len() > 200,
        "the scan saw too few files: {}",
        files.len()
    );
    assert!(
        hits.is_empty(),
        "co-owner wording:\n  {}",
        hits.join("\n  ")
    );
}

/// The guard itself sees what it must: a plain "owners" in text, a phrase
/// across a line break, and not an identifier or a placeholder.
#[test]
fn the_guard_reads_literals_the_way_the_code_holds_them() {
    let code = "let a = \"have your \\\n owners sign\"; let b = \"owners\"; let c = format!(\"x {owners} y\"); let d = '\"';";
    let lits = literals(code);
    assert_eq!(lits.len(), 3, "{lits:?}");
    assert!(lits[0].1.contains("owners sign"));
    assert_eq!(lits[1].1, "owners");
    assert!(!without_placeholders(&lits[2].1).contains("owners"));

    // An escape is whitespace to a reader, a raw string has its own quotes, and a
    // comment after a string is not a string.
    let text = |code: &str| {
        literals(code)
            .into_iter()
            .map(|(_, t)| t)
            .collect::<Vec<_>>()
            .join(" | ")
    };
    assert!(text(r#"let a = "done.\nOwners must";"#).contains("done. Owners must"));
    assert!(text(r#"let a = "tab\towners";"#).contains("tab owners"));
    assert!(text(r##"let a = r#"say "hi" to the owners"#;"##).contains("say \"hi\" to the owners"));
    let commented = text(r#"let a = "fine"; // "the owners" in a comment"#);
    assert!(!commented.contains("owners"), "{commented}");
}
