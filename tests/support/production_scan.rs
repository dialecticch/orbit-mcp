//! Shared by the source guards (`owner_text_scan.rs`, `owner_token_never_reaches_the_agent.rs`):
//! the Rust files under a directory, and a file's production code. Included with `#[path]`.
#![allow(dead_code)]
use std::path::{Path, PathBuf};

/// Every `.rs` file under `dir` (the owner page's web sources skipped).
pub fn rust_files(dir: &Path, out: &mut Vec<PathBuf>) {
    for e in std::fs::read_dir(dir).unwrap() {
        let p = e.unwrap().path();
        if p.is_dir() {
            if p.file_name().is_some_and(|n| n == "web") {
                continue;
            }
            rust_files(&p, out);
        } else if p.extension().is_some_and(|x| x == "rs") {
            out.push(p);
        }
    }
}

/// The production code of a file: everything except the BODIES of
/// `#[cfg(test)]` items (brace-matched, wherever they sit), `#[cfg(test)]
/// mod x;` declarations, and `//` comments. Test fixtures may spell a tokened
/// link to prove it is refused; production code after an early test module
/// is still scanned.
pub fn production(src: &str) -> String {
    // Comments first: a `#[cfg(test)]` spelled in a doc comment must not make the scan skip the
    // production item after it.
    let uncommented = src
        .lines()
        .map(|l| match l.find("//") {
            Some(i) if !l[..i].contains('"') => &l[..i],
            _ => l,
        })
        .collect::<Vec<_>>()
        .join("\n");
    let mut out = String::with_capacity(uncommented.len());
    let mut rest = uncommented.as_str();
    while let Some(at) = rest.find("#[cfg(test)]") {
        out.push_str(&rest[..at]);
        let after = &rest[at..];
        // The item the attribute applies to: up to its `;` or its `{ … }`.
        let semi = after.find(';');
        let brace = after.find('{');
        match (semi, brace) {
            (Some(s), Some(b)) if s < b => rest = &after[s + 1..],
            (Some(s), None) => rest = &after[s + 1..],
            (_, Some(b)) => {
                rest = &after[matching_brace(after, b)..];
            }
            (None, None) => rest = "",
        }
    }
    out.push_str(rest);
    out
}

/// The index just past the `}` that closes the `{` at `open`, skipping
/// braces inside string and char literals.
pub fn matching_brace(text: &str, open: usize) -> usize {
    let bytes = text.as_bytes();
    let (mut depth, mut i) = (0usize, open);
    while i < bytes.len() {
        match bytes[i] {
            b'"' => {
                i += 1;
                while i < bytes.len() && bytes[i] != b'"' {
                    if bytes[i] == b'\\' {
                        i += 1;
                    }
                    i += 1;
                }
            }
            b'\'' if i + 2 < bytes.len() && bytes[i + 2] == b'\'' => i += 2,
            b'{' => depth += 1,
            b'}' => {
                depth -= 1;
                if depth == 0 {
                    return i + 1;
                }
            }
            _ => {}
        }
        i += 1;
    }
    bytes.len()
}
