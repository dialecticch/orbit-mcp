//! Import boundary: the product's deployment, setup-batch and migration code must depend only on
//! makinax, so that moving these files out of the product is a file move, not a refactor. The same
//! lexer and `use`-tree reader also check that the product uses makinax only through `makinax::ext`
//! (`the_product_uses_makinax_only_through_ext`) and reaches makinax's instruction loader only
//! through the product's refusing wrapper (`no_product_code_bypasses_the_wrapper_loader`).
//!
//! This test reads the source of every file in [`SELF_CONTAINED`] and checks every path it names:
//! code, `use` trees and paths quoted in attribute strings such as `serialize_with = "crate::…"`
//! (a string right after `=`); comments and other strings are skipped. The rule, per path:
//!
//! 1. `crate::…` must resolve into the self-contained set itself
//!    ([`SELF_CONTAINED_MODULES`]) or start with one of
//!    [`ALLOWED_CRATE_PATHS`].
//! 2. `crate::chain::…` is allowed only where it is a pure re-export of
//!    makinax. Root `src/chain/mod.rs` re-exports `makinax::chain::*` and adds
//!    product shadows (items it defines itself, such as `ProvidersExt` or the
//!    signer and taxonomy wrappers that restore product wording). A path that
//!    names one of those locally defined items is a product dependency, not a
//!    makinax one, and fails. The shadow list is read from `src/chain/mod.rs`
//!    on every run, so a new shadow is caught without editing this test.
//!    `crate::chain::module_factory` stays in the product and is itself part
//!    of the self-contained set.
//! 3. `super::…` is resolved against the file's own module path (including
//!    inline `mod x { … }` nesting) and then checked as rule 1, so a
//!    `use super::*;` at the top of a file escapes the set and fails, while
//!    the same line inside a nested `mod tests` does not.
//! 4. `makinax::…` (also written `::makinax::…`) must go through
//!    `makinax::ext`, the library's only supported integration API. Aliasing
//!    the crate (`use makinax as mx;`) fails, since paths through the alias
//!    would escape this check.
//!
//! `use` groups (`crate::{a, b::{c, d}}`, across lines, with any whitespace)
//! are expanded into one path per leaf before checking.
//!
//! Test code inside these files is checked too: it moves with the file.
//!
//! The dependencies on product code that remain today are listed, per file
//! and item with a reason, in [`KNOWN_PRODUCT_EDGES`] (see its docs for the
//! granularity). That list is shrink-only: an edge not in it fails, and a
//! listed edge that no longer occurs fails too.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

/// Files and directories (walked recursively) that form the self-contained set.
const SELF_CONTAINED: &[&str] = &[
    "src/onboard/deploy.rs",
    "src/onboard/proposer.rs",
    "src/onboard/discover.rs",
    "src/onboard/setup_batch.rs",
    "src/onboard/wire.rs",
    "src/chain/module_factory.rs",
    "src/migrate",
    "src/atomic_file.rs",
];

/// The module paths of [`SELF_CONTAINED`]: a path into any of them stays
/// inside the set.
const SELF_CONTAINED_MODULES: &[&str] = &[
    "crate::onboard::deploy",
    "crate::onboard::proposer",
    "crate::onboard::discover",
    "crate::onboard::setup_batch",
    "crate::onboard::wire",
    "crate::chain::module_factory",
    "crate::migrate",
    "crate::atomic_file",
];

/// Product paths that are neutral: the error type (which maps from and to
/// `makinax::Error` variant by variant), the makinax re-exports under
/// `crate::chain` (see rule 2 in the module docs for the shadows excluded),
/// and the test-only locator of makinax's pinned sources
/// (`tests/support/dep_sources.rs`, which names nothing but makinax and
/// travels with a test by the same `#[path]` include).
const ALLOWED_CRATE_PATHS: &[&str] = &[
    "crate::error",
    "crate::Result",
    "crate::Error",
    "crate::chain",
    "crate::dep_sources",
];

// ---------------------------------------------------------------------------
// Lexing: strip comments, keep string literal contents aside.
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq)]
enum Tok {
    Ident(String),
    Path,        // `::`
    Open,        // `{`
    Close,       // `}`
    Comma,       // `,`
    Star,        // `*`
    Eq,          // `=`
    Gt,          // `>` (not part of `=>` or `->`)
    Str(String), // string literal contents
    Other,
}

/// Tokens with their 1-based line numbers.
fn lex(src: &str) -> Vec<(Tok, usize)> {
    let b: Vec<char> = src.chars().collect();
    let mut out = Vec::new();
    let mut i = 0;
    let mut line = 1;
    while i < b.len() {
        let c = b[i];
        if c == '\n' {
            line += 1;
            i += 1;
            continue;
        }
        if c.is_whitespace() {
            i += 1;
            continue;
        }
        // Line comment (including doc comments).
        if c == '/' && b.get(i + 1) == Some(&'/') {
            while i < b.len() && b[i] != '\n' {
                i += 1;
            }
            continue;
        }
        // Block comment, nested.
        if c == '/' && b.get(i + 1) == Some(&'*') {
            let mut depth = 0;
            while i < b.len() {
                if b[i] == '/' && b.get(i + 1) == Some(&'*') {
                    depth += 1;
                    i += 2;
                } else if b[i] == '*' && b.get(i + 1) == Some(&'/') {
                    depth -= 1;
                    i += 2;
                    if depth == 0 {
                        break;
                    }
                } else {
                    if b[i] == '\n' {
                        line += 1;
                    }
                    i += 1;
                }
            }
            continue;
        }
        // Raw strings: r"…", r#"…"#, br"…".
        let raw_start = if c == 'r' {
            Some(i + 1)
        } else if c == 'b' && b.get(i + 1) == Some(&'r') {
            Some(i + 2)
        } else {
            None
        };
        if let Some(mut j) = raw_start {
            let mut hashes = 0;
            while b.get(j) == Some(&'#') {
                hashes += 1;
                j += 1;
            }
            if b.get(j) == Some(&'"') && (hashes > 0 || j == raw_start.unwrap()) {
                let start_line = line;
                j += 1;
                let mut s = String::new();
                loop {
                    if j >= b.len() {
                        break;
                    }
                    if b[j] == '"' && (0..hashes).all(|k| b.get(j + 1 + k) == Some(&'#')) {
                        j += 1 + hashes;
                        break;
                    }
                    if b[j] == '\n' {
                        line += 1;
                    }
                    s.push(b[j]);
                    j += 1;
                }
                out.push((Tok::Str(s), start_line));
                i = j;
                continue;
            }
        }
        // Normal and byte strings.
        if c == '"' || (c == 'b' && b.get(i + 1) == Some(&'"')) {
            let start_line = line;
            let mut j = if c == 'b' { i + 2 } else { i + 1 };
            let mut s = String::new();
            while j < b.len() && b[j] != '"' {
                if b[j] == '\\' {
                    j += 1;
                }
                if j < b.len() {
                    if b[j] == '\n' {
                        line += 1;
                    }
                    s.push(b[j]);
                }
                j += 1;
            }
            out.push((Tok::Str(s), start_line));
            i = j + 1;
            continue;
        }
        // Char literal vs lifetime: 'x', '\n', '\u{..}' are literals; 'a is a lifetime.
        if c == '\'' {
            if b.get(i + 1) == Some(&'\\') {
                let mut j = i + 2;
                while j < b.len() && b[j] != '\'' {
                    j += 1;
                }
                i = j + 1;
                out.push((Tok::Other, line));
                continue;
            }
            if b.get(i + 2) == Some(&'\'') {
                i += 3;
                out.push((Tok::Other, line));
                continue;
            }
            i += 1; // lifetime tick; the name lexes as an ident
            out.push((Tok::Other, line));
            continue;
        }
        if c.is_alphanumeric() || c == '_' {
            let mut j = i;
            while j < b.len() && (b[j].is_alphanumeric() || b[j] == '_') {
                j += 1;
            }
            let word: String = b[i..j].iter().collect();
            // `r#ident` raw identifiers.
            out.push((Tok::Ident(word), line));
            i = j;
            continue;
        }
        let tok = match c {
            ':' if b.get(i + 1) == Some(&':') => {
                i += 1;
                Tok::Path
            }
            // `=>` and `->` end in `>` but never close a generic.
            '=' | '-' if b.get(i + 1) == Some(&'>') => {
                i += 1;
                Tok::Other
            }
            '>' => Tok::Gt,
            '{' => Tok::Open,
            '}' => Tok::Close,
            ',' => Tok::Comma,
            '*' => Tok::Star,
            '=' => Tok::Eq,
            _ => Tok::Other,
        };
        out.push((tok, line));
        i += 1;
    }
    out
}

// ---------------------------------------------------------------------------
// Path extraction.
// ---------------------------------------------------------------------------

/// A fully expanded path as written (`crate::a::b`, `super::super::x`, …),
/// with the line it starts on and the module it was written in.
#[derive(Debug, Clone)]
struct Found {
    path: Vec<String>,
    line: usize,
    module: Vec<String>,
}

/// Parse a path tail after `prefix` starting at `toks[i]` (which is the token
/// after the leading `::`), expanding groups. Returns the index after it.
fn parse_tree(
    toks: &[(Tok, usize)],
    mut i: usize,
    prefix: Vec<String>,
    line: usize,
    module: &[String],
    out: &mut Vec<Found>,
) -> usize {
    let mut path = prefix;
    loop {
        match toks.get(i).map(|t| &t.0) {
            Some(Tok::Ident(w)) => {
                path.push(w.clone());
                i += 1;
                if toks.get(i).map(|t| &t.0) == Some(&Tok::Path) {
                    i += 1;
                    continue;
                }
                out.push(Found {
                    path,
                    line,
                    module: module.to_vec(),
                });
                return i;
            }
            Some(Tok::Star) => {
                path.push("*".into());
                out.push(Found {
                    path,
                    line,
                    module: module.to_vec(),
                });
                return i + 1;
            }
            Some(Tok::Open) => {
                i += 1;
                loop {
                    match toks.get(i).map(|t| &t.0) {
                        Some(Tok::Close) => return i + 1,
                        Some(Tok::Comma) => i += 1,
                        None => return i,
                        Some(_) => {
                            let before = i;
                            i = parse_tree(toks, i, path.clone(), line, module, out);
                            // Skip `as alias` and anything else up to the next separator.
                            while !matches!(
                                toks.get(i).map(|t| &t.0),
                                None | Some(Tok::Comma) | Some(Tok::Close)
                            ) {
                                i += 1;
                            }
                            if i == before {
                                i += 1;
                            }
                        }
                    }
                }
            }
            _ => {
                out.push(Found {
                    path,
                    line,
                    module: module.to_vec(),
                });
                return i;
            }
        }
    }
}

/// Is `toks[i]` the first segment of a path, rather than a later segment
/// (`foo::crate` is not a root)? An extern crate (`extern_root`, i.e.
/// `makinax`) may also start a path with a leading `::`, as in
/// `::makinax::chain`. Such a `::` continues a path only after a path
/// segment (an identifier that is not a keyword) or after a generic's `>`
/// (`Vec::<u8>::x`); after anything else (a keyword such as `match`, `if` or
/// `return`, `=>`, `(`, `,`, `=`, the start of the text) it starts one.
fn at_root(toks: &[(Tok, usize)], i: usize, extern_root: bool) -> bool {
    if i == 0 || toks[i - 1].0 != Tok::Path {
        return true;
    }
    if !extern_root {
        return false;
    }
    match i.checked_sub(2).map(|j| &toks[j].0) {
        None => true,
        Some(Tok::Ident(k)) => is_keyword(k),
        Some(Tok::Gt) => false,
        Some(_) => true,
    }
}

/// Rust keywords that can precede a leading `::` (strict and reserved).
/// `crate`, `self`, `super` and `Self` are absent: they are path segments.
fn is_keyword(w: &str) -> bool {
    matches!(
        w,
        "as" | "async"
            | "await"
            | "break"
            | "const"
            | "continue"
            | "dyn"
            | "else"
            | "enum"
            | "extern"
            | "fn"
            | "for"
            | "if"
            | "impl"
            | "in"
            | "let"
            | "loop"
            | "match"
            | "mod"
            | "move"
            | "mut"
            | "pub"
            | "ref"
            | "return"
            | "static"
            | "struct"
            | "trait"
            | "type"
            | "unsafe"
            | "use"
            | "where"
            | "while"
            | "yield"
            | "box"
            | "become"
            | "do"
            | "try"
    )
}

/// Every `crate::`, `super::`, `self::` and `makinax::` path in `src`, with
/// the module it appears in (`file_module` plus inline `mod` nesting).
fn extract(src: &str, file_module: &[String]) -> Vec<Found> {
    let toks = lex(src);
    let mut out = Vec::new();
    // Stack of (brace depth at which the inline module's body opened, name).
    let mut mods: Vec<(usize, String)> = Vec::new();
    let mut depth = 0usize;
    let module_now = |mods: &Vec<(usize, String)>| {
        let mut m = file_module.to_vec();
        m.extend(mods.iter().map(|(_, n)| n.clone()));
        m
    };
    let mut i = 0;
    while i < toks.len() {
        let (tok, line) = &toks[i];
        match tok {
            Tok::Open => {
                depth += 1;
                i += 1;
            }
            Tok::Close => {
                if mods.last().is_some_and(|(d, _)| *d == depth) {
                    mods.pop();
                }
                depth = depth.saturating_sub(1);
                i += 1;
            }
            Tok::Ident(w) if w == "mod" => {
                if let (Some((Tok::Ident(name), _)), Some((Tok::Open, _))) =
                    (toks.get(i + 1), toks.get(i + 2))
                {
                    depth += 1;
                    mods.push((depth, name.clone()));
                    i += 3;
                } else {
                    i += 1;
                }
            }
            // A `use` tree, from its first token: this also reads trees
            // that open with a group or a leading `::` (`use {makinax};`,
            // `use ::{makinax};`), which name no root before the brace.
            Tok::Ident(w) if w == "use" => {
                let mut j = i + 1;
                if toks.get(j).map(|t| &t.0) == Some(&Tok::Path) {
                    j += 1;
                }
                if matches!(toks.get(j).map(|t| &t.0), Some(Tok::Ident(_) | Tok::Open)) {
                    let module = module_now(&mods);
                    let mut tree = Vec::new();
                    i = parse_tree(&toks, j, Vec::new(), *line, &module, &mut tree);
                    out.extend(tree.into_iter().filter(|f| {
                        matches!(
                            f.path.first().map(String::as_str),
                            Some("crate" | "super" | "self" | "makinax")
                        )
                    }));
                } else {
                    i += 1;
                }
            }
            Tok::Ident(w)
                if matches!(w.as_str(), "crate" | "super" | "self" | "makinax")
                    && toks.get(i + 1).map(|t| &t.0) == Some(&Tok::Path)
                    && at_root(&toks, i, w == "makinax") =>
            {
                let module = module_now(&mods);
                i = parse_tree(&toks, i + 2, vec![w.clone()], *line, &module, &mut out);
            }
            // `extern crate makinax as mx;` / `extern crate makinax;`: every
            // path through the alias (or through `crate::makinax::…`) would
            // escape this check, so the crate itself is reported (as a bare
            // `makinax`, which is never under ext). The `use` forms of the
            // same (`use makinax as mx;`, `pub use makinax;`, `use
            // {makinax};`) are leaves of a `use` tree, read above.
            Tok::Ident(w)
                if w == "makinax"
                    && (matches!(toks.get(i + 1).map(|t| &t.0), Some(Tok::Ident(a)) if a == "as")
                        || (i > 0
                            && matches!(&toks[i - 1].0, Tok::Ident(k) if k == "crate")
                            && toks.get(i + 1).map(|t| &t.0) != Some(&Tok::Path)))
                    && at_root(&toks, i, true) =>
            {
                out.push(Found {
                    path: vec![w.clone()],
                    line: *line,
                    module: module_now(&mods),
                });
                i += 1;
            }
            Tok::Str(s) => {
                // Paths quoted in attributes: `serialize_with = "crate::x::f"`,
                // `with = "Vec<makinax::chain::X>"`. Only a string that is
                // assigned (`= "…"`) names a path; any other path-shaped
                // string is text (e.g. a schema id).
                let assigned = i > 0 && toks[i - 1].0 == Tok::Eq;
                let t = s.trim();
                let t = t.strip_prefix("::").unwrap_or(t);
                let is_path = t.split("::").all(|seg| {
                    !seg.is_empty() && seg.chars().all(|c| c.is_alphanumeric() || c == '_')
                });
                let module = module_now(&mods);
                if assigned
                    && is_path
                    && t.contains("::")
                    && ["crate::", "super::", "self::", "makinax::"]
                        .iter()
                        .any(|p| t.starts_with(p))
                {
                    out.push(Found {
                        path: t.split("::").map(String::from).collect(),
                        line: *line,
                        module,
                    });
                } else if assigned {
                    // A type or expression in the string: every makinax path
                    // inside it (after `<`, `&`, a leading `::`, …) counts.
                    out.extend(
                        extract(s, &module)
                            .into_iter()
                            .filter(|f| f.path.first().map(String::as_str) == Some("makinax"))
                            .map(|f| Found { line: *line, ..f }),
                    );
                }
                i += 1;
            }
            _ => i += 1,
        }
    }
    out
}

/// Resolve `super`/`self` against `module`; returns `crate::…` or `makinax::…`.
/// `None` for a `super` that climbs above the crate root.
fn resolve(f: &Found) -> Option<Vec<String>> {
    let mut segs = f.path.iter();
    let first = segs.next()?;
    match first.as_str() {
        "crate" | "makinax" => Some(f.path.clone()),
        "self" | "super" => {
            let mut base = f.module.clone(); // ["crate", ...]
            let mut rest: Vec<String> = Vec::new();
            let mut climbing = true;
            for s in f.path.iter() {
                if climbing && s == "super" {
                    if base.len() <= 1 {
                        return None;
                    }
                    base.pop();
                } else if climbing && s == "self" {
                } else {
                    climbing = false;
                    rest.push(s.clone());
                }
            }
            base.extend(rest);
            Some(base)
        }
        _ => None,
    }
}

fn starts_with(path: &[String], prefix: &str) -> bool {
    let p: Vec<&str> = prefix.split("::").collect();
    path.len() >= p.len() && path.iter().zip(&p).all(|(a, b)| a == b)
}

/// Items `src/chain/mod.rs` defines itself (product shadows), as full paths
/// under `crate::chain`, e.g. `crate::chain::signer::build_wallet`.
fn chain_shadows(chain_mod_src: &str) -> BTreeSet<String> {
    let toks = lex(chain_mod_src);
    let mut out = BTreeSet::new();
    let mut mods: Vec<(usize, String)> = Vec::new();
    let mut depth = 0usize;
    // Item bodies (fn/impl/trait) are skipped by depth: only items directly
    // in `crate::chain` or one of its inline modules are recorded.
    let mut i = 0;
    while i < toks.len() {
        match &toks[i].0 {
            Tok::Open => depth += 1,
            Tok::Close => {
                if mods.last().is_some_and(|(d, _)| *d == depth) {
                    mods.pop();
                }
                depth = depth.saturating_sub(1);
            }
            Tok::Ident(w) if w == "mod" => {
                if let (Some((Tok::Ident(name), _)), Some((Tok::Open, _))) =
                    (toks.get(i + 1), toks.get(i + 2))
                {
                    if name == "tests" {
                        // Skip the whole test module.
                        let mut d = 0usize;
                        let mut j = i + 2;
                        while j < toks.len() {
                            match toks[j].0 {
                                Tok::Open => d += 1,
                                Tok::Close => {
                                    d -= 1;
                                    if d == 0 {
                                        break;
                                    }
                                }
                                _ => {}
                            }
                            j += 1;
                        }
                        i = j + 1;
                        continue;
                    }
                    depth += 1;
                    mods.push((depth, name.clone()));
                    i += 3;
                    continue;
                }
            }
            Tok::Ident(w)
                if matches!(
                    w.as_str(),
                    "fn" | "trait" | "struct" | "enum" | "const" | "static" | "type"
                ) && depth == mods.len() =>
            {
                if let Some((Tok::Ident(name), _)) = toks.get(i + 1) {
                    let mut p = String::from("crate::chain");
                    for (_, m) in &mods {
                        p.push_str("::");
                        p.push_str(m);
                    }
                    p.push_str("::");
                    p.push_str(name);
                    out.insert(p);
                }
            }
            _ => {}
        }
        i += 1;
    }
    out
}

/// The verdict for one resolved path, or `None` when it is allowed.
fn violation(resolved: &[String], shadows: &BTreeSet<String>) -> Option<&'static str> {
    let joined = resolved.join("::");
    if resolved.len() == 1 && resolved[0] == "makinax" {
        return Some("aliasing makinax hides its paths from this check");
    }
    if resolved.first().map(String::as_str) == Some("makinax") {
        return (!starts_with(resolved, "makinax::ext"))
            .then_some("makinax path outside makinax::ext");
    }
    if SELF_CONTAINED_MODULES
        .iter()
        .any(|m| starts_with(resolved, m))
    {
        return None;
    }
    if starts_with(resolved, "crate::chain") {
        // `crate::chain::*` would glob-import the shadows too.
        let glob_over_shadows = resolved.last().map(String::as_str) == Some("*") && {
            let parent = resolved[..resolved.len() - 1].join("::");
            shadows
                .iter()
                .any(|s| s.rsplit_once("::").map(|(p, _)| p) == Some(parent.as_str()))
        };
        let names_shadow = shadows
            .iter()
            .any(|s| joined == *s || joined.starts_with(&format!("{s}::")));
        if names_shadow || glob_over_shadows {
            return Some("product shadow in crate::chain, not a makinax re-export");
        }
    }
    if ALLOWED_CRATE_PATHS.iter().any(|a| starts_with(resolved, a)) {
        return None;
    }
    Some("product path")
}

fn module_of(rel: &Path) -> Vec<String> {
    // src/a/b.rs -> crate::a::b ; src/a/mod.rs -> crate::a
    let mut m = vec!["crate".to_string()];
    let comps: Vec<String> = rel
        .strip_prefix("src")
        .unwrap()
        .components()
        .map(|c| c.as_os_str().to_string_lossy().to_string())
        .collect();
    for (k, c) in comps.iter().enumerate() {
        let c = c.trim_end_matches(".rs");
        if k + 1 == comps.len() && (c == "mod" || c == "lib") {
            break;
        }
        m.push(c.to_string());
    }
    m
}

fn files(root: &Path, rel: &str, out: &mut Vec<PathBuf>) {
    let p = root.join(rel);
    if p.is_dir() {
        let mut entries: Vec<_> = std::fs::read_dir(&p).unwrap().flatten().collect();
        entries.sort_by_key(|e| e.path());
        for e in entries {
            let name = e.file_name().to_string_lossy().to_string();
            files(root, &format!("{rel}/{name}"), out);
        }
    } else if rel.ends_with(".rs") {
        assert!(
            p.is_file(),
            "{rel} is listed as self-contained but does not exist"
        );
        out.push(PathBuf::from(rel));
    }
}

/// One path that leaves the set.
#[derive(Debug)]
struct Violation {
    /// Repo-relative file, e.g. `src/migrate/export.rs`.
    file: String,
    /// The resolved `crate::…`/`makinax::…` path; `None` when a `super`
    /// climbs above the crate root.
    resolved: Option<Vec<String>>,
    /// `file:line: path — why`, for the failure message.
    message: String,
}

fn check_source(
    rel: &Path,
    src: &str,
    shadows: &BTreeSet<String>,
    out: &mut Vec<Violation>,
) -> usize {
    let file = rel.to_string_lossy().replace('\\', "/");
    let found = extract(src, &module_of(rel));
    for f in &found {
        let written = f.path.join("::");
        match resolve(f) {
            None => out.push(Violation {
                file: file.clone(),
                resolved: None,
                message: format!("{file}:{}: `{written}` climbs above the crate root", f.line),
            }),
            Some(r) => {
                if let Some(why) = violation(&r, shadows) {
                    let resolved = r.join("::");
                    let shown = if written == resolved {
                        format!("`{written}`")
                    } else {
                        format!("`{written}` (= `{resolved}`)")
                    };
                    out.push(Violation {
                        file: file.clone(),
                        resolved: Some(r),
                        message: format!("{file}:{}: {shown} — {why}", f.line),
                    });
                }
            }
        }
    }
    found.len()
}

/// Why an edge is product, shared by the entries below.
const PKG: &str = "the signed-package model (manifests, runtime requirements, installed \
    packages, reconciled caps) is product (spec 4.3)";
const REQ: &str = "the product requirement model and verify_setup (derive, labels, statuses, \
    probes)";
const SETTINGS: &str = "product settings: config file, per-Safe config, state directory \
    (makinax is stateless and has only its neutral config types)";
const LIB: &str = "the product InstructionLibrary newtype (compose-artifact refusals, \
    Rootedness) and its builder returning the product Error";
const FEED: &str = "feed_required_tokens: product feed logic";
const BRIDGE_SCOPE: &str = "which of a signed package's bridge sections a module's registry \
    selects (Starter Kit 0.10.0 additional_registries); one product reader for every caller";
const INDEX: &str = "the product event index (makinax is stateless)";
const TX_SERVICE: &str = "Safe transaction-service client, credentials and advice texts; \
    Safe transaction-service calls are product (spec 4.3)";

/// The known product edges: the EXACT to-do list for moving these files into
/// makinax later. Each entry is (file, item, reason): every path from `file`
/// that resolves to `item` (or to something under it, such as an enum
/// variant or an associated function) is a known product dependency.
///
/// Granularity: ITEM level, so a new neutral item under a module that is
/// already listed for some other item is still caught (most product modules
/// here also re-export neutral makinax items). Two entries name a whole
/// module because everything in it is product: `onboard::service_reads` (the
/// Safe transaction-service client) and `packages::test_support` (test
/// fixtures, glob-imported).
///
/// Shrink-only. The test fails on a product edge that is not listed here
/// (route it through `makinax::ext`, pass the product data in as a parameter,
/// or move a neutral item into the set instead of adding a line), and on a
/// listed edge that no longer occurs (delete its line, so the list never
/// claims a dependency that is gone).
const KNOWN_PRODUCT_EDGES: &[(&str, &str, &str)] = &[
    // Deployment.
    (
        "src/onboard/proposer.rs",
        "crate::onboard::service_reads",
        TX_SERVICE,
    ),
    // Setup batches.
    (
        "src/onboard/setup_batch.rs",
        "crate::setup::CheckStatus",
        REQ,
    ),
    (
        "src/onboard/setup_batch.rs",
        "crate::setup::requirements::Requirement",
        REQ,
    ),
    (
        "src/onboard/setup_batch.rs",
        "crate::setup::requirements::label",
        REQ,
    ),
    (
        "src/onboard/setup_batch.rs",
        "crate::setup::requirements::derive",
        REQ,
    ),
    (
        "src/onboard/setup_batch.rs",
        "crate::setup::requirements::derive_declared",
        REQ,
    ),
    (
        "src/onboard/setup_batch.rs",
        "crate::setup::requirements::feed_route_target",
        REQ,
    ),
    (
        "src/onboard/setup_batch.rs",
        "crate::setup::requirements::LossCapKind",
        REQ,
    ),
    (
        "src/onboard/setup_batch.rs",
        "crate::setup::requirements::tests_support::demo_settings",
        "test fixture: product demo Settings",
    ),
    (
        "src/onboard/setup_batch.rs",
        "crate::packages::ReconciledCap",
        PKG,
    ),
    (
        "src/onboard/setup_batch.rs",
        "crate::packages::CapInput",
        PKG,
    ),
    (
        "src/onboard/setup_batch.rs",
        "crate::packages::reconcile_loss_caps",
        PKG,
    ),
    (
        "src/onboard/setup_batch.rs",
        "crate::packages::FeedRouteArgs::parse",
        "decodes a package RuntimeRequirement; the neutral type and its positional decoder \
         are in migrate::types",
    ),
    (
        "src/onboard/setup_batch.rs",
        "crate::packages::SwapperArgs",
        "decoder of a signed package's swapper declaration, defined beside RuntimeRequirement",
    ),
    (
        "src/onboard/setup_batch.rs",
        "crate::packages::RuntimeRequirement",
        PKG,
    ),
    (
        "src/onboard/setup_batch.rs",
        "crate::packages::ReqCall",
        PKG,
    ),
    (
        "src/onboard/setup_batch.rs",
        "crate::packages::PackageManifest",
        PKG,
    ),
    (
        "src/onboard/setup_batch.rs",
        "crate::packages::verify_manifest",
        PKG,
    ),
    (
        "src/onboard/setup_batch.rs",
        "crate::packages::registry::InstalledPackage",
        PKG,
    ),
    (
        "src/onboard/setup_batch.rs",
        "crate::settings::MachineConfig",
        SETTINGS,
    ),
    (
        "src/onboard/setup_batch.rs",
        "crate::settings::GuardianSource",
        SETTINGS,
    ),
    (
        "src/onboard/setup_batch.rs",
        "crate::settings::Settings",
        SETTINGS,
    ),
    (
        "src/onboard/setup_batch.rs",
        "crate::instructions::InstructionLibrary",
        LIB,
    ),
    (
        "src/onboard/setup_batch.rs",
        "crate::instructions::library::InstructionLibrary",
        LIB,
    ),
    (
        "src/onboard/setup_batch.rs",
        "crate::setup::requirements::tests_support::published_scope",
        "test fixture: the bridge scope of a package as published",
    ),
    // Migration.
    ("src/migrate/mod.rs", "crate::settings::state_dir", SETTINGS),
    ("src/migrate/mod.rs", "crate::settings::Settings", SETTINGS),
    (
        "src/migrate/mod.rs",
        "crate::instructions::InstructionLibrary",
        LIB,
    ),
    (
        "src/migrate/mod.rs",
        "crate::instructions::feed_required_tokens",
        FEED,
    ),
    (
        "src/migrate/batch.rs",
        "crate::setup::requirements::tests_support::base_lib",
        "test fixture: a product instruction library",
    ),
    (
        "src/migrate/export.rs",
        "crate::indexer::IndexerStore",
        INDEX,
    ),
    (
        "src/migrate/export.rs",
        "crate::indexer::event_sync::ScanStart",
        INDEX,
    ),
    (
        "src/migrate/export.rs",
        "crate::indexer::event_sync::resolve_scan_start",
        INDEX,
    ),
    (
        "src/migrate/export.rs",
        "crate::packages::registry::InstalledPackage",
        PKG,
    ),
    (
        "src/migrate/export.rs",
        "crate::packages::FeedRouteArgs::all_declared",
        PKG,
    ),
    (
        "src/migrate/export.rs",
        "crate::packages::verify_manifest",
        PKG,
    ),
    (
        "src/migrate/export.rs",
        "crate::packages::test_support",
        "test fixtures: signed demo packages",
    ),
    (
        "src/migrate/export.rs",
        "crate::settings::Settings",
        SETTINGS,
    ),
    (
        "src/migrate/export.rs",
        "crate::settings::MachineConfig",
        SETTINGS,
    ),
    (
        "src/migrate/export.rs",
        "crate::settings::SAFE_CONFIG_PATH",
        "the product's `safes.<name>` remedy path",
    ),
    (
        "src/migrate/export.rs",
        "crate::instructions::InstructionLibrary",
        LIB,
    ),
    (
        "src/migrate/export.rs",
        "crate::instructions::feed_required_tokens",
        FEED,
    ),
    (
        "src/migrate/export.rs",
        "crate::bridges::selection::BridgeScope",
        BRIDGE_SCOPE,
    ),
    (
        "src/migrate/export.rs",
        "crate::bridges::selection::select",
        BRIDGE_SCOPE,
    ),
    (
        "src/migrate/simulate.rs",
        "crate::bridges::selection::BridgeScope",
        BRIDGE_SCOPE,
    ),
    (
        "src/migrate/simulate.rs",
        "crate::chain::ProvidersExt",
        "providers built from product Settings, including its dev_rpc_urls",
    ),
    (
        "src/migrate/simulate.rs",
        "crate::setup::requirements::derive",
        REQ,
    ),
    (
        "src/migrate/simulate.rs",
        "crate::setup::requirements::derive_declared",
        REQ,
    ),
    (
        "src/migrate/simulate.rs",
        "crate::setup::probe::run_checks",
        REQ,
    ),
    (
        "src/migrate/simulate.rs",
        "crate::setup::probe::root_check",
        REQ,
    ),
    ("src/migrate/simulate.rs", "crate::setup::CheckStatus", REQ),
    (
        "src/migrate/simulate.rs",
        "crate::packages::registry::InstalledPackage",
        PKG,
    ),
    (
        "src/migrate/simulate.rs",
        "crate::settings::Settings",
        SETTINGS,
    ),
    (
        "src/migrate/simulate.rs",
        "crate::settings::MachineConfig",
        SETTINGS,
    ),
    (
        "src/migrate/simulate.rs",
        "crate::instructions::InstructionLibrary",
        LIB,
    ),
    (
        "src/migrate/simulate.rs",
        "crate::instructions::builder::build_instruction",
        LIB,
    ),
    (
        "src/migrate/simulate.rs",
        "crate::owner_tx::sim::SafeForkSession",
        "the product SafeForkSession wrapper, acquired from product Settings",
    ),
    (
        "src/migrate/simulate.rs",
        "crate::writes::ForkManager",
        "the product ForkManager wrapper (product spawn options and anvil path)",
    ),
    (
        "src/migrate/simulate.rs",
        "crate::writes::taxonomy",
        "the taxonomy shadow that restores product revert wording",
    ),
];

/// Apply the ratchet: every violation must be covered by an edge, and every
/// edge must cover at least one violation. Returns (unlisted, stale).
fn ratchet(violations: &[Violation], known: &[(&str, &str, &str)]) -> (Vec<String>, Vec<String>) {
    let covers = |v: &Violation, (file, target, _): &(&str, &str, &str)| {
        v.file == *file
            && v.resolved
                .as_deref()
                .is_some_and(|r| starts_with(r, target))
    };
    let unlisted = violations
        .iter()
        .filter(|v| !known.iter().any(|k| covers(v, k)))
        .map(|v| v.message.clone())
        .collect();
    let stale = known
        .iter()
        .filter(|k| !violations.iter().any(|v| covers(v, k)))
        .map(|(file, target, _)| format!("{file} -> {target}"))
        .collect();
    (unlisted, stale)
}

#[test]
fn deployment_setup_and_migration_depend_only_on_makinax() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let shadows = chain_shadows(&std::fs::read_to_string(root.join("src/chain/mod.rs")).unwrap());
    assert!(
        shadows.contains("crate::chain::ProvidersExt")
            && shadows.contains("crate::chain::taxonomy::decode_revert"),
        "the shadow reader no longer finds the known product shadows in src/chain/mod.rs: {shadows:?}"
    );

    let mut all = Vec::new();
    for rel in SELF_CONTAINED {
        files(root, rel, &mut all);
    }
    assert!(
        all.len() >= SELF_CONTAINED.len(),
        "walked too few files: {all:?}"
    );

    let mut violations = Vec::new();
    let mut paths_seen = 0;
    for rel in &all {
        let src = std::fs::read_to_string(root.join(rel)).unwrap();
        paths_seen += check_source(rel, &src, &shadows, &mut violations);
    }
    assert!(
        paths_seen > 50,
        "the matcher found only {paths_seen} paths; it is not reading the code"
    );

    for (file, _, reason) in KNOWN_PRODUCT_EDGES {
        assert!(
            all.iter().any(|f| f.to_string_lossy() == *file),
            "{file} is not in the set"
        );
        assert!(
            !reason.trim().is_empty(),
            "{file}: every known edge needs a reason"
        );
    }

    let (unlisted, stale) = ratchet(&violations, KNOWN_PRODUCT_EDGES);
    assert!(
        unlisted.is_empty(),
        "{} import(s) leave the self-contained set (deployment, setup batches, migration) \
         and are not known product edges. Route them through makinax::ext, pass the product \
         data in as a parameter, or move the neutral item into the set:\n{}",
        unlisted.len(),
        unlisted.join("\n")
    );
    assert!(
        stale.is_empty(),
        "KNOWN_PRODUCT_EDGES lists edges that no longer exist; delete these lines (the list \
         only shrinks):\n{}",
        stale.join("\n")
    );
}

const PLANTED: &str = r#"
use crate::settings::Settings;
use crate::{
    Error,
    chain::{
        RootProvider,
        ProvidersExt as _,
    },
    packages::{registry::InstalledPackage,
        FeedRouteArgs},
};
use   crate :: portfolio
    :: apply_read_operator;
use super::*;
use super::service_reads;
use makinax::owner::batch::OwnerCall;
use makinax::ext::OwnerCall as Fine;
use crate::chain::taxonomy::decode_revert;
use crate::chain::taxonomy::DecodedError;
use crate::chain::module_factory::BASE_MODULE_FACTORY;
use crate::migrate::ModuleSnapshot;
use self::local::Thing;
use ::makinax::chain::module;
use makinax as mx;
fn g() -> ::makinax::ext::Result<()> { Ok(()) }
// use crate::commented::Out;
/* use crate::block::Comment; */
#[derive(serde::Serialize)]
struct S {
    #[serde(serialize_with = "crate::onboard::propose::checksummed")]
    a: u8,
}
fn f() {
    let _ = "text that mentions crate::not::a::path in prose";
    let _ = f("crate::schema::Id");
    let _ = crate::indexer::event_sync::find_deploy_block;
    let _ = super::super::super::too_far;
}
mod inner {
    use super::*;
    use super::super::escapes;
    mod deeper {
        use super::super::Fine2;
    }
}
"#;

fn planted_shadows() -> BTreeSet<String> {
    chain_shadows(
        "pub use makinax::chain::*;\n\
         pub mod taxonomy { pub use makinax::chain::taxonomy::*; pub fn decode_revert() {} }\n\
         pub trait ProvidersExt { fn from_settings(); }\n\
         #[cfg(test)] mod tests { fn not_a_shadow() {} }",
    )
}

/// The matcher must not pass vacuously: every planted shape is caught, and
/// every allowed shape is not.
#[test]
fn the_matcher_catches_planted_violations() {
    let shadows = planted_shadows();
    assert_eq!(
        shadows.iter().cloned().collect::<Vec<_>>(),
        vec![
            "crate::chain::ProvidersExt",
            "crate::chain::taxonomy::decode_revert"
        ]
    );

    let mut v = Vec::new();
    check_source(
        Path::new("src/onboard/proposer.rs"),
        PLANTED,
        &shadows,
        &mut v,
    );
    let joined = v
        .iter()
        .map(|v| v.message.as_str())
        .collect::<Vec<_>>()
        .join("\n");
    let expect = [
        "crate::settings::Settings",
        "crate::chain::ProvidersExt",
        "crate::packages::registry::InstalledPackage",
        "crate::packages::FeedRouteArgs",
        "crate::portfolio::apply_read_operator",
        "`super::*` (= `crate::onboard::*`)",
        "`super::service_reads` (= `crate::onboard::service_reads`)",
        "makinax::owner::batch::OwnerCall",
        "crate::chain::taxonomy::decode_revert",
        "crate::onboard::propose::checksummed",
        "crate::indexer::event_sync::find_deploy_block",
        "`super::super::super::too_far` climbs above the crate root",
        "`super::super::escapes` (= `crate::onboard::escapes`)",
        "`makinax::chain::module` — makinax path outside makinax::ext",
        "`makinax` — aliasing makinax hides its paths from this check",
    ];
    for e in expect {
        assert!(
            joined.contains(e),
            "planted `{e}` not caught; got:\n{joined}"
        );
    }
    for fine in [
        "makinax::ext::OwnerCall",
        "RootProvider",
        "DecodedError",
        "module_factory",
        "crate::migrate",
        "Error`",
        "commented",
        "block::Comment",
        "not::a::path",
        "schema::Id",
        "Fine2",
        "crate::onboard::proposer::*",
        "local::Thing",
        "makinax::ext::Result",
    ] {
        assert!(
            !joined.contains(fine),
            "`{fine}` flagged but allowed; got:\n{joined}"
        );
    }
    assert_eq!(v.len(), expect.len(), "unexpected extra hits:\n{joined}");

    // `self::` resolves against the file's own module: from `onboard/mod.rs`
    // it reaches a product sibling.
    let mut v = Vec::new();
    check_source(
        Path::new("src/onboard/mod.rs"),
        "use self::service_reads::get;\nmod t { use self::x; }",
        &shadows,
        &mut v,
    );
    let joined = v
        .iter()
        .map(|v| v.message.as_str())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        joined.contains("`self::service_reads::get` (= `crate::onboard::service_reads::get`)"),
        "{joined}"
    );
    assert!(
        joined.contains("`self::x` (= `crate::onboard::t::x`)"),
        "{joined}"
    );
    assert_eq!(v.len(), 2, "{joined}");
}

/// Both ratchet directions, planted: an edge that is not listed fails, a
/// listed edge that no longer occurs fails, and a listed edge that occurs
/// passes. A `super` climbing above the root is never coverable.
#[test]
fn the_ratchet_fails_both_ways() {
    let shadows = planted_shadows();
    let mut v = Vec::new();
    check_source(
        Path::new("src/onboard/proposer.rs"),
        PLANTED,
        &shadows,
        &mut v,
    );
    let file = "src/onboard/proposer.rs";

    // Everything listed, per module: only the root-climbing path is left.
    let all: &[(&str, &str, &str)] = &[
        (file, "crate::settings", "r"),
        (file, "crate::chain::ProvidersExt", "r"),
        (file, "crate::chain::taxonomy::decode_revert", "r"),
        (file, "crate::packages", "r"),
        (file, "crate::portfolio", "r"),
        (file, "crate::onboard", "r"),
        (file, "crate::indexer", "r"),
        (file, "makinax::owner", "r"),
        (file, "makinax::chain", "r"),
    ];
    let (unlisted, stale) = ratchet(&v, all);
    assert_eq!(unlisted.len(), 2, "{unlisted:?}");
    assert!(unlisted[0].contains("aliasing makinax"), "{unlisted:?}");
    assert!(
        unlisted[1].contains("climbs above the crate root"),
        "{unlisted:?}"
    );
    assert!(stale.is_empty(), "{stale:?}");

    // Item level: listing one item of a module does not cover another item of
    // the same module (a new neutral item there must still be caught).
    let item_level: Vec<_> = all
        .iter()
        .copied()
        .filter(|(_, t, _)| *t != "crate::packages")
        .chain([(file, "crate::packages::FeedRouteArgs", "r")])
        .collect();
    let (unlisted, stale) = ratchet(&v, &item_level);
    assert!(
        unlisted
            .iter()
            .any(|m| m.contains("crate::packages::registry::InstalledPackage")),
        "{unlisted:?}"
    );
    assert!(
        !unlisted
            .iter()
            .any(|m| m.contains("crate::packages::FeedRouteArgs")),
        "{unlisted:?}"
    );
    assert!(stale.is_empty(), "{stale:?}");

    // (a) An edge not in the list fails: drop `crate::indexer`.
    let without: Vec<_> = all
        .iter()
        .copied()
        .filter(|(_, t, _)| *t != "crate::indexer")
        .collect();
    let (unlisted, _) = ratchet(&v, &without);
    assert!(
        unlisted
            .iter()
            .any(|m| m.contains("crate::indexer::event_sync::find_deploy_block")),
        "{unlisted:?}"
    );

    // (b) A listed edge that no longer exists fails.
    let mut with_gone = all.to_vec();
    with_gone.push((file, "crate::gas_top_up", "r"));
    let (_, stale) = ratchet(&v, &with_gone);
    assert_eq!(stale, vec![format!("{file} -> crate::gas_top_up")]);

    // An edge is per file: the same target listed for another file covers nothing here.
    let other_file: Vec<_> = all
        .iter()
        .map(|(f, t, r)| {
            if *t == "crate::settings" {
                ("src/migrate/mod.rs", *t, *r)
            } else {
                (*f, *t, *r)
            }
        })
        .collect();
    let (unlisted, stale) = ratchet(&v, &other_file);
    assert!(
        unlisted
            .iter()
            .any(|m| m.contains("crate::settings::Settings")),
        "{unlisted:?}"
    );
    assert_eq!(
        stale,
        vec!["src/migrate/mod.rs -> crate::settings".to_string()]
    );
}

// ---------------------------------------------------------------------------
// The whole product: makinax only through `makinax::ext`.
// ---------------------------------------------------------------------------

/// The product crate's Rust sources, walked recursively: library and
/// binaries, build script, integration tests and examples. Tests count as
/// product: they are compiled against the same boundary.
const PRODUCT_ROOTS: &[&str] = &["build.rs", "src", "tests", "examples"];

/// Files not scanned, each with the reason.
const NOT_SCANNED: &[(&str, &str)] = &[(
    "tests/import_boundary.rs",
    "this checker: its fixtures name forbidden paths on purpose, and \
     `the_product_matcher_catches_planted_violations` pins what it catches",
)];

/// Every `.rs` file under [`PRODUCT_ROOTS`], skipping `node_modules`
/// (the owner console's web build) and [`NOT_SCANNED`].
fn product_files(root: &Path) -> Vec<PathBuf> {
    fn walk(root: &Path, rel: &str, out: &mut Vec<PathBuf>) {
        let p = root.join(rel);
        if p.is_dir() {
            let mut entries: Vec<_> = std::fs::read_dir(&p).unwrap().flatten().collect();
            entries.sort_by_key(|e| e.path());
            for e in entries {
                let name = e.file_name().to_string_lossy().to_string();
                if name != "node_modules" {
                    walk(root, &format!("{rel}/{name}"), out);
                }
            }
        } else if rel.ends_with(".rs") && !NOT_SCANNED.iter().any(|(f, _)| *f == rel) {
            out.push(PathBuf::from(rel));
        }
    }
    let mut out = Vec::new();
    for rel in PRODUCT_ROOTS {
        assert!(
            root.join(rel).exists(),
            "{rel} is a product root but does not exist"
        );
        walk(root, rel, &mut out);
    }
    out
}

/// The module a product file is compiled as. Only `src/` files form the
/// library's module tree; any other file is its own crate root.
fn product_module_of(rel: &Path) -> Vec<String> {
    if rel.starts_with("src") {
        module_of(rel)
    } else {
        vec!["crate".to_string()]
    }
}

/// Every makinax path in `src` that is not under `makinax::ext`, as
/// `file:line: path — why`. Returns the number of makinax paths seen.
fn makinax_outside_ext(rel: &Path, src: &str, out: &mut Vec<String>) -> usize {
    let file = rel.to_string_lossy().replace('\\', "/");
    let mut seen = 0;
    for f in extract(src, &product_module_of(rel)) {
        // `crate::makinax::…` (or `self::`/`super::` reaching it) goes
        // through a re-export of the crate under the product's root, which
        // launders any makinax path past the check below.
        if let Some(r) = resolve(&f)
            && r.first().map(String::as_str) == Some("crate")
            && r.get(1).map(String::as_str) == Some("makinax")
        {
            seen += 1;
            out.push(format!(
                "{file}:{}: `{}` — makinax re-exported under the crate root",
                f.line,
                f.path.join("::")
            ));
            continue;
        }
        if f.path.first().map(String::as_str) != Some("makinax") {
            continue;
        }
        seen += 1;
        if let Some(why) = violation(&f.path, &BTreeSet::new()) {
            out.push(format!(
                "{file}:{}: `{}` — {why}",
                f.line,
                f.path.join("::")
            ));
        }
    }
    seen
}

/// `makinax::ext` is the library's only supported API, so the product
/// (library, binaries, tests, examples) names makinax through it alone.
/// `makinax_mcp_server::…`, the neutral server crate, is a different crate
/// and is allowed.
#[test]
fn the_product_uses_makinax_only_through_ext() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let all = product_files(root);
    assert!(all.len() > 300, "walked too few files: {}", all.len());
    for (file, reason) in NOT_SCANNED {
        assert!(
            root.join(file).is_file(),
            "{file} is not scanned but does not exist"
        );
        assert!(
            !reason.trim().is_empty(),
            "{file}: every skip needs a reason"
        );
    }

    let mut bad = Vec::new();
    let mut seen = 0;
    for rel in &all {
        let src = std::fs::read_to_string(root.join(rel)).unwrap();
        seen += makinax_outside_ext(rel, &src, &mut bad);
    }
    assert!(
        seen > 50,
        "the matcher found only {seen} makinax paths; it is not reading the code"
    );
    assert!(
        bad.is_empty(),
        "{} makinax path(s) outside makinax::ext. Use the ext re-export, or stop \
         using the item:\n{}",
        bad.len(),
        bad.join("\n")
    );

    // The dependency is not renamed: a renamed crate (`mx = { package =
    // "makinax" }`) would hide every path from the matcher.
    let manifest = std::fs::read_to_string(root.join("Cargo.toml")).unwrap();
    for line in manifest.lines() {
        let l = line.trim();
        if l.contains("package = \"makinax\"") {
            panic!("Cargo.toml renames the makinax dependency: {l}");
        }
    }
}

/// The product-wide matcher does not pass vacuously.
#[test]
fn the_product_matcher_catches_planted_violations() {
    let planted = r#"
pub use makinax::chain::*;
pub use makinax::ext::chains;
use makinax::{ext::Error, sim::fork};
use ::makinax::owner::batch::OwnerCall;
pub use makinax;
extern crate makinax;
use makinax as mx;
use makinax_mcp_server::MakinaxService;
use makinax_mcp::Fine;
// use makinax::commented::KNOWN;
/// [`makinax::doc::by_key`]
#[derive(serde::Serialize)]
struct S {
    #[serde(serialize_with = "makinax::util::ser")]
    a: u8,
}
fn schema_id() -> &'static str { "makinax::SchemaId" }
fn f() -> makinax::ext::Result<()> {
    let _ = makinax::Error::Config("x".into());
    let _ = crate::makinax::hidden;
    Ok(())
}
pub use ::makinax;
pub use {makinax};
pub use ::{makinax};
fn m(x: u8) {
    match ::makinax::chain::A {}
    if ::makinax::chain::B {}
    let _ = (::makinax::chain::C, ::makinax::chain::D);
    let _ = x == ::makinax::chain::E;
    return ::makinax::chain::F;
    Some(v) => ::makinax::chain::G,
    let _ = Vec::<u8>::makinax::not_a_crate;
    let _ = foo::makinax::not_a_crate;
}
#[serde(with = "::makinax::chain::lead")]
#[schemars(with = "Vec<makinax::chain::Inner>")]
struct T;
"#;
    for rel in ["src/lib.rs", "tests/some_test.rs", "build.rs"] {
        let mut v = Vec::new();
        let seen = makinax_outside_ext(Path::new(rel), planted, &mut v);
        let joined = v.join("\n");
        for e in [
            "`makinax::chain::*`",
            "`makinax::sim::fork`",
            "`makinax::owner::batch::OwnerCall`",
            "`makinax::Error::Config`",
            "`makinax::util::ser`",
            "`crate::makinax::hidden` — makinax re-exported under the crate root",
            "`makinax::chain::A`",
            "`makinax::chain::B`",
            "`makinax::chain::C`",
            "`makinax::chain::D`",
            "`makinax::chain::E`",
            "`makinax::chain::F`",
            "`makinax::chain::G`",
            "`makinax::chain::lead`",
            "`makinax::chain::Inner`",
        ] {
            assert!(
                joined.contains(e),
                "{rel}: planted {e} not caught; got:\n{joined}"
            );
        }
        // The bare crate name, six times: `pub use makinax;`, `extern crate
        // makinax;`, `use makinax as mx;`, `pub use ::makinax;`, `pub use
        // {makinax};`, `pub use ::{makinax};`.
        let bare = v
            .iter()
            .filter(|m| m.contains("`makinax` — aliasing"))
            .count();
        assert_eq!(bare, 6, "{rel}: {joined}");
        for fine in [
            "ext::chains",
            "ext::Error",
            "ext::Result",
            "makinax_mcp",
            "commented",
            "doc::by_key",
            "SchemaId",
            "not_a_crate",
        ] {
            assert!(
                !joined.contains(fine),
                "{rel}: `{fine}` flagged; got:\n{joined}"
            );
        }
        assert_eq!(v.len(), 21, "{rel}: unexpected hits:\n{joined}");
        assert_eq!(seen, 24, "{rel}: {joined}");
    }
}

// ---------------------------------------------------------------------------
// makinax's instruction loader: only through the product's refusing wrapper.
// ---------------------------------------------------------------------------

/// The one file that may reach makinax's instruction library: the product's
/// `InstructionLibrary` newtype, whose loader refuses rejected compose
/// artifacts. Any other route to makinax's loader skips that refusal.
const LOADER_WRAPPER: &str = "src/instructions/mod.rs";

/// A name a `use` (or `extern crate … as`) brings into scope, and the path
/// it stands for. A glob import (`glob`) and an `as _` import have no name.
#[derive(Debug, Clone)]
struct Binding {
    name: Option<String>,
    path: Vec<String>,
    glob: bool,
}

/// Read one `use` tree from `toks[i]`, under `prefix`. Every leaf becomes a
/// binding (its alias, its last segment, or none for `_` and globs) and a
/// path (the full imported path, `…::*` for a glob). `self` in a group
/// names the group's own prefix (`a::{self as e}` binds `e` to `a`).
fn use_tree(
    toks: &[(Tok, usize)],
    mut i: usize,
    prefix: Vec<String>,
    binds: &mut Vec<Binding>,
    paths: &mut Vec<Vec<String>>,
) -> usize {
    let mut path = prefix;
    loop {
        match toks.get(i).map(|t| &t.0) {
            Some(Tok::Ident(w)) => {
                let is_self = w == "self" && toks.get(i + 1).map(|t| &t.0) != Some(&Tok::Path);
                if !is_self {
                    path.push(w.clone());
                }
                i += 1;
                if toks.get(i).map(|t| &t.0) == Some(&Tok::Path) {
                    i += 1;
                    continue;
                }
                let mut name = path.last().cloned();
                if matches!(toks.get(i).map(|t| &t.0), Some(Tok::Ident(a)) if a == "as") {
                    name = match toks.get(i + 1).map(|t| &t.0) {
                        Some(Tok::Ident(a)) if a != "_" => Some(a.clone()),
                        _ => None,
                    };
                    i += 2;
                }
                binds.push(Binding {
                    name,
                    path: path.clone(),
                    glob: false,
                });
                paths.push(path);
                return i;
            }
            Some(Tok::Star) => {
                binds.push(Binding {
                    name: None,
                    path: path.clone(),
                    glob: true,
                });
                path.push("*".into());
                paths.push(path);
                return i + 1;
            }
            Some(Tok::Open) => {
                i += 1;
                loop {
                    match toks.get(i).map(|t| &t.0) {
                        Some(Tok::Close) => return i + 1,
                        Some(Tok::Comma) => i += 1,
                        None => return i,
                        Some(_) => {
                            let before = i;
                            i = use_tree(toks, i, path.clone(), binds, paths);
                            if i == before {
                                i += 1;
                            }
                        }
                    }
                }
            }
            _ => return i,
        }
    }
}

/// Every path written in `src` (in code, `use` trees and assigned strings;
/// comments skipped), and every binding its imports create. File-wide: a
/// binding in one inline module is applied to the whole file, which can
/// only over-report.
fn paths_and_bindings(src: &str) -> (Vec<(Vec<String>, usize)>, Vec<Binding>) {
    let toks = lex(src);
    let mut paths = Vec::new();
    let mut binds = Vec::new();
    let mut i = 0;
    while i < toks.len() {
        let line = toks[i].1;
        match &toks[i].0 {
            Tok::Ident(w) if w == "use" => {
                let mut j = i + 1;
                if toks.get(j).map(|t| &t.0) == Some(&Tok::Path) {
                    j += 1;
                }
                let mut ps = Vec::new();
                i = use_tree(&toks, j, Vec::new(), &mut binds, &mut ps).max(i + 1);
                paths.extend(ps.into_iter().map(|p| (p, line)));
            }
            // `extern crate x as y;`
            Tok::Ident(w)
                if w == "extern"
                    && matches!(toks.get(i + 1).map(|t| &t.0), Some(Tok::Ident(c)) if c == "crate") =>
            {
                if let Some(Tok::Ident(krate)) = toks.get(i + 2).map(|t| &t.0) {
                    let name = match (toks.get(i + 3).map(|t| &t.0), toks.get(i + 4).map(|t| &t.0))
                    {
                        (Some(Tok::Ident(a)), Some(Tok::Ident(n))) if a == "as" => n.clone(),
                        _ => krate.clone(),
                    };
                    binds.push(Binding {
                        name: Some(name),
                        path: vec![krate.clone()],
                        glob: false,
                    });
                }
                i += 3;
            }
            Tok::Ident(w)
                if toks.get(i + 1).map(|t| &t.0) == Some(&Tok::Path) && at_root(&toks, i, true) =>
            {
                let mut p = vec![w.clone()];
                let mut j = i + 1;
                while toks.get(j).map(|t| &t.0) == Some(&Tok::Path) {
                    match toks.get(j + 1).map(|t| &t.0) {
                        Some(Tok::Ident(s)) => {
                            p.push(s.clone());
                            j += 2;
                        }
                        _ => break,
                    }
                }
                paths.push((p, line));
                i = j;
            }
            Tok::Str(s) if i > 0 && toks[i - 1].0 == Tok::Eq => {
                let (inner, _) = paths_and_bindings(s);
                paths.extend(inner.into_iter().map(|(p, _)| (p, line)));
                i += 1;
            }
            _ => i += 1,
        }
    }
    (paths, binds)
}

/// Resolves a path against one file's bindings. Named imports substitute a
/// path's first segment (repeatedly: `use makinax::ext as e; use e as f;`).
/// A glob import can supply a bare name only when the glob is over a
/// makinax module (after the named imports are applied): a glob over a
/// product module (`use super::*`) cannot reach makinax by itself, and any
/// makinax import in that module is already in the file-wide bindings.
struct Resolver<'a> {
    named: Vec<&'a Binding>,
    makinax_globs: Vec<Vec<String>>,
}

impl<'a> Resolver<'a> {
    fn new(binds: &'a [Binding]) -> Self {
        let named: Vec<&Binding> = binds
            .iter()
            .filter(|b| !b.glob && b.name.is_some())
            .collect();
        let bare = Resolver {
            named: named.clone(),
            makinax_globs: Vec::new(),
        };
        let mut makinax_globs: Vec<Vec<String>> = binds
            .iter()
            .filter(|b| b.glob)
            .flat_map(|b| bare.canonical(&b.path))
            .filter(|c| c.first().map(String::as_str) == Some("makinax"))
            .collect();
        makinax_globs.sort();
        makinax_globs.dedup();
        Resolver {
            named,
            makinax_globs,
        }
    }

    /// Every path `path` can stand for. `crate::makinax::…` (a re-export of
    /// the crate) is `makinax::…`. Breadth-first over distinct paths, so
    /// alias cycles and repeated names terminate.
    fn canonical(&self, path: &[String]) -> Vec<Vec<String>> {
        let norm = |mut p: Vec<String>| {
            if p.first().map(String::as_str) == Some("crate")
                && p.get(1).map(String::as_str) == Some("makinax")
            {
                p.remove(0);
            }
            p
        };
        let mut seen: BTreeSet<Vec<String>> = BTreeSet::new();
        let mut queue = std::collections::VecDeque::new();
        let start = norm(path.to_vec());
        seen.insert(start.clone());
        queue.push_back(start);
        let mut out = Vec::new();
        while let Some(p) = queue.pop_front() {
            out.push(p.clone());
            let Some(first) = p.first().cloned() else {
                continue;
            };
            if first == "makinax" || seen.len() > 512 {
                continue;
            }
            for b in &self.named {
                if b.name.as_deref() == Some(first.as_str()) {
                    let next = norm(b.path.iter().chain(&p[1..]).cloned().collect());
                    if next.len() <= 32 && seen.insert(next.clone()) {
                        queue.push_back(next);
                    }
                }
            }
            for g in &self.makinax_globs {
                let next: Vec<String> = g.iter().chain(&p).cloned().collect();
                if seen.insert(next.clone()) {
                    out.push(next);
                }
            }
        }
        out
    }
}

/// A canonical path into makinax's instruction library, or to its type
/// (whose `load` has no refusal).
fn is_makinax_loader(p: &[String]) -> bool {
    starts_with(p, "makinax::instructions") || starts_with(p, "makinax::ext::InstructionLibrary")
}

/// Every place in `src` that reaches makinax's instruction loader, by any
/// import, alias, group, `self` rename or glob, as `line: path (= canonical)`.
fn loader_routes(src: &str) -> Vec<String> {
    let (paths, binds) = paths_and_bindings(src);
    let resolver = Resolver::new(&binds);
    let mut out = Vec::new();
    for (p, line) in &paths {
        let written = p.join("::");
        // A glob over a module that exports the library brings it in unnamed.
        let globbed = p.last().map(String::as_str) == Some("*");
        let base = if globbed { &p[..p.len() - 1] } else { &p[..] };
        for c in resolver.canonical(base) {
            let hit = if globbed {
                c == ["makinax"]
                    || is_makinax_loader(&[c.clone(), vec!["InstructionLibrary".into()]].concat())
            } else {
                is_makinax_loader(&c)
            };
            if hit {
                out.push(format!("{line}: `{written}` (= `{}`)", c.join("::")));
                break;
            }
        }
    }
    out
}

/// The rejected-artifact refusal lives only in the product's wrapper
/// ([`LOADER_WRAPPER`]), so no other product file may reach makinax's
/// instruction library by any path: that route would load an artifact the
/// wrapper refuses.
#[test]
fn no_product_code_bypasses_the_wrapper_loader() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let all = product_files(root);
    assert!(
        all.iter().any(|f| f.to_string_lossy() == LOADER_WRAPPER),
        "the guard lost its exemption target {LOADER_WRAPPER}"
    );
    let wrapper = std::fs::read_to_string(root.join(LOADER_WRAPPER)).unwrap();
    assert!(
        !loader_routes(&wrapper).is_empty(),
        "the wrapper no longer reaches makinax's loader; the guard would pass vacuously"
    );
    let mut offenders = Vec::new();
    for rel in all.iter().filter(|f| f.to_string_lossy() != LOADER_WRAPPER) {
        let src = std::fs::read_to_string(root.join(rel)).unwrap();
        for hit in loader_routes(&src) {
            offenders.push(format!("{}:{hit}", rel.display()));
        }
    }
    assert!(
        offenders.is_empty(),
        "product code reaches makinax's instruction library outside {LOADER_WRAPPER} \
         (use crate::instructions instead):\n{}",
        offenders.join("\n")
    );
}

/// Every route to makinax's loader is caught, however it is imported or
/// renamed, and unrelated makinax imports are not, so the guard above
/// cannot pass vacuously.
#[test]
fn the_bypass_matcher_catches_aliased_imports() {
    let planted = [
        "makinax::instructions::InstructionLibrary::load(&src)",
        "use makinax::instructions::InstructionLibrary;\nInstructionLibrary::load(&s)",
        "use makinax::instructions::library::InstructionLibrary as L;",
        "use makinax::instructions as mx;\nmx::InstructionLibrary::load(&s)",
        "use makinax::instructions;",
        "use makinax :: instructions :: *;",
        "use makinax::{config, instructions::InstructionLibrary};",
        "use makinax::{\n    config::RootfileSource,\n    instructions,\n};",
        "use makinax::{chain::{module}, instructions as mx};",
        "use makinax::*;",
        "use makinax::{*};",
        "use makinax as mx;\nmx::instructions::InstructionLibrary::load(&s)",
        "extern crate makinax as mx;\nmx::ext::InstructionLibrary::load(&s)",
        "use ::makinax as mx;\nfn f() { mx::ext::InstructionLibrary::load(&s) }",
        "makinax::ext::InstructionLibrary::load(&src)",
        "let l = ::makinax::ext::InstructionLibrary::load(&src);",
        "use makinax::ext::{Action, InstructionLibrary};",
        "use makinax::ext::{\n    Action,\n    InstructionLibrary as L,\n};",
        "use makinax::{ext::InstructionLibrary};",
        "use makinax::ext::*;",
        "use makinax::ext::*;\nInstructionLibrary::load(&s)",
        "use makinax::ext as mx;\nmx::InstructionLibrary::load(&s)",
        // Further forms: `ext` itself imported, then used.
        "use makinax::ext;\next::InstructionLibrary::load(src)",
        "use makinax::{ext};\next::InstructionLibrary::load(src)",
        "use makinax::{ext as e};\ne::InstructionLibrary::load(src)",
        "use makinax::ext::{self as e};\ne::InstructionLibrary::load(src)",
        "use makinax::ext::{self};\next::InstructionLibrary::load(src)",
        // Chained aliases and a re-export under the crate root.
        "use makinax::ext;\nuse ext::InstructionLibrary as L;",
        "use makinax::ext as e;\nuse e as f;\nf::InstructionLibrary::load(src)",
        "crate::makinax::ext::InstructionLibrary::load(src)",
        "type L = Vec<makinax::ext::InstructionLibrary>;",
        "#[serde(with = \"makinax::instructions::library\")]",
    ];
    for p in planted {
        assert!(!loader_routes(p).is_empty(), "matcher missed: {p}");
    }
    let clean = [
        "use makinax::ext::RootfileSource;",
        "use makinax::ext::bindings::IMakinaXModule;",
        "use makinax::ext::{RootfileSource, bindings};",
        "use makinax::ext;\next::RootfileSource::Local(p)",
        "use makinax::ext::{Action, ActionKind};",
        "makinax::ext::instructions::build_instruction(a, p)",
        "crate::instructions::InstructionLibrary::load(&s)",
        "use crate::instructions::InstructionLibrary;\nInstructionLibrary::load(&s)",
        "// makinax::ext::InstructionLibrary::load in a comment",
        "let msg = format!(\"makinax::instructions is where it lives\");",
    ];
    for c in clean {
        assert!(
            loader_routes(c).is_empty(),
            "false positive: {c}: {:?}",
            loader_routes(c)
        );
    }
}
