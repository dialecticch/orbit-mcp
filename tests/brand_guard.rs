//! No old product name reaches a user or an agent.
//!
//! The product is Dialectic Orbit (`orbit-mcp`). Its earlier names — the
//! `makinax-mcp` binary, the "makinaX Agent Kit", `MAKINAX_*`/`MLM_*`
//! environment variables, `~/.makinax` — must not appear in anything the
//! product ships or says: source (messages, tool text, comments that become
//! doc strings), skills, docs, packaging, scripts, the README, the config
//! template and the owner page's source.
//!
//! What stays legitimate, and why it does not trip this guard:
//! - The `makinax` library and the on-chain makinaX module keep their names.
//!   Bare `makinax` / `makinaX` is not a forbidden token, so `use makinax::…`,
//!   `makinax::ext` and "your makinaX module" pass untouched.
//! - "Starter Kit" is the name of a curator package, not of this product, so
//!   that exact phrase is masked before the whole-word `Kit` check.
//! - Historical records are not product copy: the shipped sections of
//!   `docs/BEHAVIOR-CHANGELOG.md` (everything from the first shipped makinax
//!   release heading down, which records what those releases were called).
//!   They are still read for the retired module name, which never appears
//!   anywhere (`RETIRED_EVERYWHERE`).
//! - Anything else is allowed only by an exact `ALLOW` entry: one file, one
//!   token, one line fragment, and a reason. An entry that no longer matches a
//!   line fails the guard too, so the list cannot rot into a blanket pass.

use std::path::{Path, PathBuf};

const FORBIDDEN: &[(&str, &str)] = &[
    ("MAKINAX_", "env var"),
    ("MLM_", "env var"),
    ("~/.makinax", "path"),
    (".config/makinax", "path"),
    ("makinax-mcp", "binary"),
    ("makinax-watchdog", "binary"),
    ("makinaX Agent Kit", "product name"),
    ("Agent Kit", "product name"),
    ("Kit", "product name"),
    ("KIT", "product name"),
    (KIT_PHRASE, "product name (lowercase kit)"),
    (RETIRED_CLI, "retired command"),
    ("makina-onboarding", "skill"),
    ("makina-portfolio", "skill"),
    ("makina-verify", "skill"),
    ("makina-operator", "keychain"),
    ("makina-guardian", "keychain"),
    ("makina-curator", "keychain"),
    ("makinax_status", "tool"),
    ("makina-owner-page", "web package"),
    ("makina-lite", "retired module name"),
    ("MakinaLite", "retired module name"),
    ("Beta", "product copy"),
    ("beta", "product copy (lowercase)"),
    ("BETA", "product copy (capitals)"),
    // Temp-dir names reach user-visible output ("Rootfile successfully
    // transpiled to: …/makinax-audit-dry-…").
    (
        MAKINAX_LITERAL,
        "makinax- / makinax_ name (temp dir or file)",
    ),
    // The catalog repo is private: the catalog is the feed's `/v1/catalog`,
    // read with the access key. A link to the repo is a 404 for every user.
    ("dialectic-catalog", "private catalog repo"),
    (
        "raw.githubusercontent.com/dialecticch",
        "private catalog host",
    ),
];

/// Checked in historical records too: the module is MakinaXModule, and its
/// retired name is not quoted even in history.
/// The private catalog repo is not named in history either: the changelog
/// ships in the public tarballs.
const RETIRED_EVERYWHERE: &[&str] = &[
    "makina-lite",
    "MakinaLite",
    "dialectic-catalog",
    "raw.githubusercontent.com/dialecticch",
];

/// Tokens matched as whole words (ASCII alphanumerics and `_` delimit them),
/// so `Beta` does not trip on `BetaFeature` and `Kit` does not trip on
/// `KitChain` — those are code identifiers, not copy. `beta` likewise does
/// not trip on the curator's `free_beta` billing-mode token.
const WHOLE_WORD: &[&str] = &["Beta", "beta", "BETA", "Kit", "KIT"];

/// The product is never called a beta, in any case ("the free beta", "while
/// the beta lasts"). A whole-word `beta`/`BETA` is still not copy in three
/// narrow shapes, checked by [`beta_is_an_identifier`], and two of them only
/// where copy cannot be:
/// - a semver prerelease tag (`v0.1.0-beta`, `1.0.0-beta.27`), the word
///   following `<digit>-`: only in tests and scripts ([`Where::Test`],
///   [`Where::Script`]). In product code "Orbit 1.0-beta" is copy.
/// - a quoted fixture name (`'beta'`, `"beta"`, `` `beta` ``), the same quote
///   closing it immediately: only in tests and fixtures. In product code a
///   `"beta"` literal is exactly what a UI badge would be.
/// - a dotted key (`[safes.beta]`): the word follows `<identifier>.`.
///
/// Anything else, such as a fixture file name, needs an exact `ALLOW` entry.
const BETA_TOKENS: &[&str] = &["beta", "BETA"];

/// Where a line sits, for the exemptions that only hold outside product code.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Where {
    Product,
    /// A test file, a fixture, or the test region of a Rust source file.
    Test,
    Script,
}

/// Pseudo-token for a `makinax-` / `makinax_` NAME in code: a string literal
/// that starts with it (a temp-dir prefix in any spelling — `.prefix(…)`, a
/// `const`, `format!`, `concat!`, `join(…)`), or a `mktemp` line naming it.
/// The old name reached users through temp paths; the only such literals left
/// are the wire formats in [`MAKINAX_WIRE_LITERALS`]. Matched by
/// [`makinax_literal_at`].
const MAKINAX_LITERAL: &str = "<makinax literal>";

/// `makinax-`/`makinax_` literals that are wire formats or labels, not names a
/// user sees: signing and hash domains, a cookie, file formats, a JSON key,
/// the compose family label, the neutral server crate's own label. Changing
/// any of them breaks stored data or signatures.
const MAKINAX_WIRE_LITERALS: &[&str] = &[
    "makinax-only",
    "makinax-curator-register",
    "makinax-subscription-review/",
    "makinax-subscription-approval/",
    "makinax-owner-token-fingerprint-v1",
    "makinax_owner",
    "makinax-operator-backup-v1",
    "makinax-recovery-v1",
    "makinax-mcp/",
    "makinax_only_instructions",
];

/// Source files the literal check reads (code, not prose).
const CODE_EXTENSIONS: &[&str] = &["rs", "ts", "tsx", "js", "mjs", "sh", "py", "rb"];

/// Pseudo-token for "the kit", "your kit", "agent kit", "kit's",
/// "kit-wide"…: lowercase `kit` used as the product's name. Matched by
/// [`kit_phrase_at`], not by substring, so code identifiers (`let kit`,
/// `update-kit`, `data-kit-state`, `working_kit`) are not product copy.
const KIT_PHRASE: &str = "<kit phrase>";

/// Pseudo-token for the retired command: `makinax` followed by a CLI
/// subcommand (also across a line break and comment markers), at the start
/// of a code span, or at the start of a shell line. The library forms
/// (`makinax::…`, `use makinax`, `makinax` the crate) and "makinaX module"
/// are not commands. Matched per FILE by [`retired_cli_hits`].
const RETIRED_CLI: &str = "<retired command>";

/// Words that, before a lowercase `kit`, make it the product's name.
const KIT_DETERMINERS: &[&str] = &[
    "the",
    "this",
    "that",
    "your",
    "our",
    "a",
    "an",
    "each",
    "any",
    "every",
    "one",
    "same",
    "existing",
    "running",
    "already-running",
    "acting",
    "installed",
    "unconfigured",
    "content-only",
    "agent",
    "free",
    "second",
    "another",
    "whole",
];

/// Suffixes that make `kit-<word>` the product's name ("kit-wide").
const KIT_COMPOUNDS: &[&str] = &[
    "wide",
    "supported",
    "side",
    "chain",
    "owned",
    "built",
    "config",
    "internals",
    "level",
];

/// Phrases blanked before matching: they contain a forbidden token but name
/// something that is not this product.
const MASKED_PHRASES: &[(&str, &str)] = &[
    (
        "Starter Kit",
        "a curator package's name (the free feeds package), not this product",
    ),
    ("starter kit", "the same package name, lowercase in prose"),
    ("starter-kit", "the Starter Kit package id"),
    (
        "working kit",
        "the free plan's name (the free working kit), not this product",
    ),
    ("Working Kit", "the free plan's name, capitalised"),
    (
        "WORKING KIT",
        "the free plan's name, in an emphasised doc comment",
    ),
    (
        "WORKING-KIT",
        "the free plan's name, hyphenated in a comment heading",
    ),
    (
        "`kit`",
        "the wizard-driver contract's `actor` wire token (Actor::Orbit serialises as it)",
    ),
    ("actor: kit", "the same wire token, quoted as a field value"),
    ("kit.lock", "the single-instance lock file's name on disk"),
];

/// `(file, token, line fragment, reason)`. A hit of `token` on a line of
/// `file` that contains `line fragment` is allowed.
const ALLOW: &[(&str, &str, &str, &str)] = &[
    (
        "src/signing_inventory.rs",
        "makinax-mcp",
        "(crate::dep_sources::server_src(), \"makinax-mcp/\")",
        "a source-tree walk over the neutral server crate, labelled with its own name",
    ),
    (
        "src/signing_inventory.rs",
        "makinax-mcp",
        "\"makinax-mcp/tools/exec.rs\".to_string()",
        "the neutral server's sanctioned signing file, under that crate's label",
    ),
    (
        "scripts/makinax-on-main.sh",
        "makinax-mcp",
        "repo='makinax-mcp'",
        "Makina's public repository, which the two pinned makinax dependencies name",
    ),
    (
        "scripts/makinax-on-main.sh",
        MAKINAX_LITERAL,
        "repo='makinax-mcp'",
        "the same repository name, as the shell literal the pin pattern is built from",
    ),
    (
        "scripts/private-dep-remap.sh",
        "makinax-mcp",
        "repo='makinax-mcp'",
        "Makina's public repository, as Cargo.lock and cargo's checkout directory name it",
    ),
    (
        "scripts/private-dep-remap.sh",
        MAKINAX_LITERAL,
        "repo='makinax-mcp'",
        "the same repository name, as the shell literal the lock pattern is built from",
    ),
    (
        "scripts/assert-public-payload.sh",
        "dialectic-catalog",
        "  dialectic-catalog",
        "the release payload check's own list of private names it refuses",
    ),
    (
        "src/owner/web/src/console-preview.tsx",
        "beta",
        "ok(['alpha','beta'].map(",
        "a sample Safe name in the dev-only console preview (console-preview.html), not bundled into the page",
    ),
    (
        "src/support_bundle.rs",
        "beta",
        "state.join(\"beta-key-basic.txt\")",
        "the same fixture file, created by the scrubber's test",
    ),
    (
        "src/access_code.rs",
        "beta",
        "https://orbit.dialectic.com/beta",
        "the address of the public page where a person without an access code joins the list",
    ),
    (
        "src/owner/web/src/console/fixtures/starter-kit-details18.json",
        "Kit",
        "No curator feed \\u2014 your Kit reads the oracles directly.",
        "the curator's signed Starter Kit package description, quoted verbatim",
    ),
];

/// Directories and files the guard reads, relative to the repo root.
const SCANNED: &[&str] = &[
    "src",
    "skills",
    "docs",
    "packaging",
    "scripts",
    "README.md",
    "CONTRIBUTING.md",
    "example.config.toml",
];

/// Never read: build output and dependencies.
const SKIPPED_DIRS: &[&str] = &[
    "src/owner/web/node_modules",
    "src/owner/web/dist",
    "scripts/__pycache__",
];

/// Within `src/owner/web`, only `src/` is the page's source; the rest is
/// tooling and preview scaffolding. The guard follows the task's scope.
const WEB_ROOT: &str = "src/owner/web";
const WEB_SRC: &str = "src/owner/web/src";

/// The changelog's first shipped heading. Everything from here down is
/// released history.
const CHANGELOG: &str = "docs/BEHAVIOR-CHANGELOG.md";
const FIRST_SHIPPED_HEADING: &str = "## 0.7.1-rc.2";

fn repo_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

fn rel(root: &Path, p: &Path) -> String {
    p.strip_prefix(root)
        .unwrap_or(p)
        .to_string_lossy()
        .replace('\\', "/")
}

fn walk(root: &Path, dir: &Path, out: &mut Vec<PathBuf>) {
    let r = rel(root, dir);
    if SKIPPED_DIRS.contains(&r.as_str()) {
        return;
    }
    if r == WEB_ROOT {
        walk(root, &root.join(WEB_SRC), out);
        return;
    }
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    let mut entries: Vec<_> = entries.flatten().map(|e| e.path()).collect();
    entries.sort();
    for p in entries {
        if p.is_dir() {
            walk(root, &p, out);
        } else if p.is_file() {
            out.push(p);
        }
    }
}

fn scanned_files(root: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    for s in SCANNED {
        let p = root.join(s);
        if p.is_dir() {
            walk(root, &p, &mut out);
        } else if p.is_file() {
            out.push(p);
        }
    }
    out
}

fn is_word_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_'
}

/// Whether `line` contains `token`, as a whole word when the token asks for
/// it, judged as product code.
fn hits(line: &str, token: &str) -> bool {
    hits_in(line, token, Where::Product)
}

/// [`hits`], for a line in `place`.
fn hits_in(line: &str, token: &str, place: Where) -> bool {
    let whole = WHOLE_WORD.contains(&token);
    let bytes = line.as_bytes();
    let mut from = 0;
    while let Some(i) = line[from..].find(token) {
        let start = from + i;
        let end = start + token.len();
        if !whole {
            return true;
        }
        let before_ok = start == 0 || !is_word_byte(bytes[start - 1]);
        let after_ok = end >= bytes.len() || !is_word_byte(bytes[end]);
        if before_ok
            && after_ok
            && !(BETA_TOKENS.contains(&token) && beta_is_an_identifier(bytes, start, end, place))
        {
            return true;
        }
        from = end;
    }
    false
}

/// Whether the whole-word `beta` at `bytes[start..end]` is one of the
/// identifier shapes listed at [`BETA_TOKENS`], not product copy.
fn beta_is_an_identifier(bytes: &[u8], start: usize, end: usize, place: Where) -> bool {
    let at = |i: usize| bytes.get(i).copied();
    let prev = start.checked_sub(1).and_then(at);
    let prev2 = start.checked_sub(2).and_then(at);
    let next = at(end);
    let semver =
        place != Where::Product && prev == Some(b'-') && prev2.is_some_and(|b| b.is_ascii_digit());
    let quoted = place == Where::Test && matches!(prev, Some(b'\'' | b'"' | b'`')) && next == prev;
    let dotted = prev == Some(b'.') && prev2.is_some_and(is_word_byte);
    semver || quoted || dotted
}

/// Where a file sits, before any in-file test region.
fn file_place(file: &str) -> Where {
    if file.starts_with("scripts/") {
        return Where::Script;
    }
    let test_file = file.starts_with("tests/")
        || file.contains("/fixtures/")
        || file.ends_with("/tests.rs")
        || file.ends_with("_test.rs")
        || file.ends_with("_tests.rs")
        || file.contains(".test.");
    if test_file {
        Where::Test
    } else {
        Where::Product
    }
}

// Which lines of a Rust source are test code, braces counted in code only
// (shared with the key-sending guard in `src/key_scope.rs`).
#[path = "support/rust_regions.rs"]
mod rust_regions;
use rust_regions::rust_test_lines;

/// Every forbidden hit in one file's text, as `(line number, token, line)`.
fn file_hits(file: &str, body: &str) -> Vec<(usize, &'static str, String)> {
    let mut found = Vec::new();
    let mut historical = false;
    let base = file_place(file);
    let test_lines = if file.ends_with(".rs") {
        rust_test_lines(body)
    } else {
        Vec::new()
    };
    for (i, line) in body.lines().enumerate() {
        if file == CHANGELOG && line.trim_end() == FIRST_SHIPPED_HEADING {
            historical = true;
        }
        let place = if base == Where::Product && test_lines.get(i).copied().unwrap_or(false) {
            Where::Test
        } else {
            base
        };
        let masked = mask(line);
        for (token, _) in FORBIDDEN {
            if historical && !RETIRED_EVERYWHERE.contains(token) {
                continue;
            }
            let hit = match *token {
                KIT_PHRASE => kit_phrase_at(&masked),
                RETIRED_CLI => false, // whole-file scan below
                MAKINAX_LITERAL => makinax_literal_at(file, line),
                t => hits_in(&masked, t, place),
            };
            if hit {
                found.push((i + 1, *token, line.to_string()));
            }
        }
    }
    // The retired command can wrap across lines, so it is found on the
    // file's current (non-historical) text as a whole.
    let current = if file == CHANGELOG {
        body.split(&format!("\n{FIRST_SHIPPED_HEADING}\n"))
            .next()
            .unwrap_or("")
    } else {
        body
    };
    let lines: Vec<&str> = body.lines().collect();
    for n in retired_cli_hits(current) {
        let line = lines.get(n - 1).copied().unwrap_or("").to_string();
        found.push((n, RETIRED_CLI, line));
    }
    found
}

/// Whether `line` of `file` names something `makinax-…`/`makinax_…` in code
/// (see [`MAKINAX_LITERAL`]). Comments are prose, not names, and are skipped.
fn makinax_literal_at(file: &str, line: &str) -> bool {
    let code = std::path::Path::new(file)
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| CODE_EXTENSIONS.contains(&e));
    let t = line.trim_start();
    if !code || t.starts_with("//") || t.starts_with('*') || t.starts_with("/*") {
        return false;
    }
    if t.starts_with('#') && !file.ends_with(".rs") {
        return false; // a shell/python/ruby comment
    }
    if line.contains("mktemp") && line.contains("makinax") {
        return true;
    }
    let bytes = line.as_bytes();
    for needle in ["makinax-", "makinax_"] {
        let mut from = 0;
        while let Some(i) = line[from..].find(needle) {
            let start = from + i;
            from = start + needle.len();
            let quoted = start > 0 && matches!(bytes[start - 1], b'"' | b'\'' | b'`');
            if !quoted {
                continue;
            }
            let lit = &line[start..];
            if !MAKINAX_WIRE_LITERALS.iter().any(|w| lit.starts_with(w)) {
                return true;
            }
        }
    }
    false
}

fn mask(line: &str) -> String {
    let mut s = line.to_string();
    for (phrase, _) in MASKED_PHRASES {
        s = s.replace(phrase, &" ".repeat(phrase.len()));
    }
    s
}

/// Whether `line` (already masked) uses lowercase `kit` as the product name.
fn kit_phrase_at(line: &str) -> bool {
    let bytes = line.as_bytes();
    let mut from = 0;
    while let Some(i) = line[from..].find("kit") {
        let start = from + i;
        let end = start + 3;
        from = end;
        if start > 0 && is_word_byte(bytes[start - 1]) {
            continue;
        }
        if end < bytes.len() && is_word_byte(bytes[end]) {
            continue;
        }
        // `kit's` / `kit’s`
        let after = &line[end..];
        if after.starts_with("'s") || after.starts_with("\u{2019}s") {
            return true;
        }
        if let Some(rest) = after.strip_prefix('-') {
            let word: String = rest
                .chars()
                .take_while(|c| c.is_ascii_alphanumeric())
                .collect();
            if KIT_COMPOUNDS.contains(&word.as_str()) {
                return true;
            }
        }
        // The word before, if it is separated from `kit` by spaces only.
        let before = line[..start].trim_end_matches(' ');
        if before.len() == start {
            continue; // `-kit`, `(kit`, `"kit`: an identifier or a token
        }
        let prev: String = before
            .chars()
            .rev()
            .take_while(|c| c.is_ascii_alphanumeric() || *c == '-')
            .collect::<Vec<_>>()
            .into_iter()
            .rev()
            .collect();
        if KIT_DETERMINERS.contains(&prev.to_ascii_lowercase().as_str()) {
            return true;
        }
    }
    false
}

/// Every retired-command hit in one file's text, as 1-based line numbers:
/// a code span opening with `makinax ` (`` `makinax owner-url` ``), or
/// `makinax` followed — also across a line break — by a subcommand, a flag
/// or a tool name, which covers shell lines (`$ makinax call …`) too.
fn retired_cli_hits(text: &str) -> Vec<usize> {
    let mut commands: Vec<&str> = orbit_mcp::host_ops::SUBCOMMANDS_WITH_HELP.to_vec();
    commands.extend([
        "help",
        "<tool>",
        "<cmd>",
        "<command>",
        "--help",
        "--version",
        "-h",
        "-V",
    ]);
    let bytes = text.as_bytes();
    let line_of = |i: usize| text[..i].matches('\n').count() + 1;
    let mut out = Vec::new();
    let mut from = 0;
    while let Some(i) = text[from..].find("makinax") {
        let start = from + i;
        let end = start + "makinax".len();
        from = end;
        let prev = if start > 0 { bytes[start - 1] } else { b'\n' };
        if is_word_byte(prev) || matches!(prev, b'-' | b'.' | b':' | b'/') {
            continue;
        }
        if end < bytes.len() && (is_word_byte(bytes[end]) || bytes[end] == b'-') {
            continue; // `makinax_mcp`, `makinax-mcp` (its own token)
        }
        let rest = &text[end..];
        if rest.trim_start().starts_with("::") {
            continue; // the library path, also spaced (`makinax :: instructions`)
        }
        // Start of a code span: `makinax <anything>`.
        if prev == b'`' && rest.starts_with(' ') {
            out.push(line_of(start));
            continue;
        }
        // `makinax <subcommand>`, also wrapped: skip whitespace, line breaks
        // and comment/quote continuation markers between the two.
        let mut k = 0;
        let rb = rest.as_bytes();
        loop {
            while k < rb.len() && (rb[k] == b' ' || rb[k] == b'\t') {
                k += 1;
            }
            if k < rb.len() && rb[k] == b'\\' {
                k += 1;
                continue;
            }
            if k < rb.len() && rb[k] == b'\n' {
                k += 1;
                while k < rb.len()
                    && matches!(rb[k], b' ' | b'\t' | b'/' | b'!' | b'*' | b'#' | b'>')
                {
                    k += 1;
                }
                continue;
            }
            break;
        }
        if k == 0 {
            continue; // `makinax` with no following word: a name, not a command
        }
        let word: String = rest[k..]
            .chars()
            .take_while(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '<' | '>'))
            .collect();
        // A subcommand, a flag, or a snake_case MCP tool name (`makinax
        // health_check`) is a command line; so is anything at the start of a
        // shell line (`makinax …`, `$ makinax …`) that reads as one.
        let tool_shaped = word.contains('_')
            && word
                .chars()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_');
        if commands.contains(&word.as_str()) || tool_shaped || word.starts_with("--") {
            out.push(line_of(start));
        }
    }
    out
}

/// Every forbidden hit in the scanned tree, as `(file, line number, token,
/// line)`, before the allowlist is applied.
fn all_hits(root: &Path) -> Vec<(String, usize, &'static str, String)> {
    let mut found = Vec::new();
    for path in scanned_files(root) {
        let Ok(body) = std::fs::read_to_string(&path) else {
            continue; // not text (images, fonts): nothing a reader sees as copy
        };
        let file = rel(root, &path);
        for (n, token, line) in file_hits(&file, &body) {
            found.push((file.clone(), n, token, line));
        }
    }
    found
}

#[test]
fn no_old_brand_is_visible() {
    let root = repo_root();
    let found = all_hits(&root);
    let mut used = vec![false; ALLOW.len()];
    let mut offenders = Vec::new();
    for (file, n, token, line) in &found {
        let allowed = ALLOW
            .iter()
            .position(|(f, t, frag, _)| f == file && t == token && line.contains(frag));
        match allowed {
            Some(k) => used[k] = true,
            None => {
                let what = FORBIDDEN
                    .iter()
                    .find(|(t, _)| t == token)
                    .map(|(_, w)| *w)
                    .unwrap_or("");
                offenders.push(format!("{file}:{n}: `{token}` ({what}): {}", line.trim()));
            }
        }
    }
    let stale: Vec<String> = ALLOW
        .iter()
        .zip(&used)
        .filter(|(_, u)| !**u)
        .map(|((f, t, frag, _), _)| format!("{f}: `{t}` on a line containing `{frag}`"))
        .collect();
    assert!(
        offenders.is_empty(),
        "{} old product name(s) are still visible:\n{}",
        offenders.len(),
        offenders.join("\n")
    );
    assert!(
        stale.is_empty(),
        "allowlist entries that no longer match anything (remove them):\n{}",
        stale.join("\n")
    );
}

#[test]
fn the_guard_reads_the_places_it_claims_to() {
    let root = repo_root();
    let files: Vec<String> = scanned_files(&root).iter().map(|p| rel(&root, p)).collect();
    for must in [
        "src/tools/mod.rs",
        "README.md",
        "example.config.toml",
        "src/owner/web/src/main.tsx",
        CHANGELOG,
    ] {
        assert!(
            files.iter().any(|f| f == must),
            "the guard does not read {must}"
        );
    }
    for never in [
        "src/owner/web/dist/index.html",
        "src/owner/web/package.json",
    ] {
        assert!(!files.iter().any(|f| f == never), "the guard reads {never}");
    }
    assert!(
        !files.iter().any(|f| f.contains("/node_modules/")),
        "the guard reads node_modules"
    );
}

#[test]
fn whole_word_tokens_do_not_trip_on_identifiers() {
    assert!(hits("the Beta release", "Beta"));
    assert!(!hits("a BetaFeature flag", "Beta"));
    assert!(hits("Kit's lock", "Kit"));
    assert!(!hits("KitChain", "Kit"));
    assert!(!hits(&mask("the Starter Kit package"), "Kit"));
    assert!(hits("makinax-mcp-readonly", "makinax-mcp"));
}

#[test]
fn beta_in_any_case_is_caught_outside_identifiers() {
    for planted in [
        "You’re on the free beta.",
        "There is nothing to pay while the beta lasts.",
        "so free-beta manifests with",
        "(unbound key, payments paused, free beta)",
        "THE BETA ENDS SOON",
        "a beta of Orbit",
    ] {
        let m = mask(planted);
        assert!(
            BETA_TOKENS
                .iter()
                .chain(["Beta"].iter())
                .any(|t| hits(&m, t)),
            "planted beta copy was not caught: {planted}"
        );
    }
    let caught_in = |line: &str, place: Where| {
        let m = mask(line);
        BETA_TOKENS
            .iter()
            .chain(["Beta"].iter())
            .any(|t| hits_in(&m, t, place))
    };
    // Identifiers, anywhere.
    for fine in [
        "billingMode==='free_beta'",
        "\"mode\": \"free_beta\"",
        "[safes.beta]",
        "a BetaFeature flag",
        "alphabetagamma",
    ] {
        for place in [Where::Product, Where::Test, Where::Script] {
            assert!(
                !caught_in(fine, place),
                "{place:?}: identifier tripped: {fine}"
            );
        }
    }
    // Fixture names and tag shapes: fine in tests (and tags in scripts)...
    for fine in [
        "v0.1.0-beta",
        "1.0.0-beta.27",
        "refuses v0.1.0-beta.1 as a tag",
        "safe:'beta'",
        "vec![\"alpha\".into(), \"beta\".into()]",
        "the `beta` fixture Safe",
    ] {
        assert!(
            !caught_in(fine, Where::Test),
            "test fixture tripped: {fine}"
        );
    }
    for tag in ["v0.1.0-beta", "1.0.0-beta.27"] {
        assert!(!caught_in(tag, Where::Script), "script tag tripped: {tag}");
    }
    // ...and copy in product code.
    for planted in [
        "<span className=\"badge\">{\"beta\"}</span>",
        "label: \"beta\",",
        "tag: 'BETA'",
        "Orbit 1.0-beta is here",
        "Welcome to Orbit 1.0-beta.",
    ] {
        assert!(
            caught_in(planted, Where::Product),
            "product copy passed: {planted}"
        );
    }
    // A quoted "beta" in a script is not a test fixture either.
    assert!(caught_in("echo \"beta\"", Where::Script));
}

#[test]
fn the_guard_knows_where_a_line_sits() {
    assert_eq!(
        file_place("src/owner/web/src/console/BillingPanel.tsx"),
        Where::Product
    );
    assert_eq!(
        file_place("src/owner/web/src/console/billing.test.tsx"),
        Where::Test
    );
    assert_eq!(
        file_place("src/owner/web/src/console/fixtures/x.json"),
        Where::Test
    );
    assert_eq!(file_place("src/tools/tests.rs"), Where::Test);
    assert_eq!(file_place("scripts/self-update.sh"), Where::Script);
    assert_eq!(file_place("src/host_ops.rs"), Where::Product);
    let src = "#[cfg(test)]\nmod a;\nfn p1() {}\n#[cfg(test)]\nmod t {\n    fn x() { y() }\n}\nfn p2() {}\n#[test]\nfn t2() {\n}\n";
    assert_eq!(
        rust_test_lines(src),
        vec![
            true, true, false, true, true, true, true, false, true, true, true
        ]
    );
}

/// The test region ends where the test item ends. A product `"beta"` after a
/// body-less `#[cfg(test)] mod x;`, or after a closed `#[cfg(test)] mod x {
/// }` block, is product copy and is caught; the same literal inside the
/// block is a fixture and is not.
#[test]
fn product_code_after_a_test_module_is_still_product_code() {
    let after_decl = "#[cfg(test)]\nmod add_chain_context_tests;\n\nfn badge() -> &'static str {\n    \"beta\"\n}\n";
    let hits = file_hits("src/tools/mod.rs", after_decl);
    assert!(
        hits.iter().any(|(n, t, _)| *n == 5 && *t == "beta"),
        "a product \"beta\" after `#[cfg(test)] mod x;` passed: {hits:?}"
    );
    let after_block = "#[cfg(test)]\nmod tests {\n    const SAFE: &str = \"beta\";\n}\n\nconst TAG: &str = \"Orbit 1.0-beta\";\nconst LABEL: &str = \"beta\";\n";
    let hits = file_hits("src/owner/mod.rs", after_block);
    let lines: Vec<usize> = hits
        .iter()
        .filter(|(_, t, _)| *t == "beta")
        .map(|(n, _, _)| *n)
        .collect();
    assert_eq!(
        lines,
        vec![6, 7],
        "only the product literals after the closed test block are copy: {hits:?}"
    );
}

/// Braces inside literals and comments are not structure. Each test module
/// below holds a `{` or `}` that is not code, then a fixture `"beta"`; product
/// copy follows it. The region must end at the module's real closing brace: the
/// product `"beta"` is caught, the fixture is not.
#[test]
fn braces_in_literals_and_comments_do_not_move_a_test_region() {
    let cases: &[(&str, &str)] = &[
        ("byte string", r#"    const BAD: &[u8] = b"{not json";"#),
        ("string", r#"    const OPEN: &str = "{";"#),
        ("raw string", r##"    const RAW: &str = r#"{"a": "#;"##),
        // Read as a plain string, this one leaves its `{` in code.
        (
            "raw string with quotes",
            r##"    const RAW: &str = r#"say "{" here"#;"##,
        ),
        ("char", r#"    const C: char = '{';"#),
        ("byte char", r#"    const B: u8 = b'{';"#),
        ("escaped char", r#"    const Q: char = '\'';"#),
        ("line comment", r#"    // a stray } in a comment"#),
        ("block comment", r#"    /* { */"#),
        ("closing string", r#"    const CLOSE: &str = "}";"#),
    ];
    for (what, tricky) in cases {
        let src = format!(
            "#[cfg(test)]\nmod tests {{\n{tricky}\n    const FIX: &str = \"beta\";\n    fn lt<'a>(x: &'a str) -> &'a str {{ x }}\n}}\n\nconst LABEL: &str = \"beta\";\n"
        );
        let lines: Vec<usize> = file_hits("src/owner/mod.rs", &src)
            .into_iter()
            .filter(|(_, t, _)| *t == "beta")
            .map(|(n, _, _)| n)
            .collect();
        assert_eq!(
            lines,
            vec![8],
            "{what}: only the product \"beta\" after the test module is copy:\n{src}"
        );
    }
    // The real case: credentials.rs's test module holds `b"{not json"`, and
    // the product items after it are scanned as product again.
    let body = std::fs::read_to_string(repo_root().join("src/credentials.rs")).unwrap();
    let test = rust_test_lines(&body);
    for item in [
        "pub const LEGACY_UNSCOPED_NOTICE",
        "pub fn unavailable_on_chain_notice",
    ] {
        let at = body
            .lines()
            .position(|l| l.starts_with(item))
            .unwrap_or_else(|| panic!("credentials.rs no longer has `{item}`"));
        assert!(!test[at], "credentials.rs `{item}` is scanned as test code");
    }
}

#[test]
fn every_makinax_temp_spelling_is_caught() {
    for planted in [
        ".prefix(\"makinax-audit-dry-\")",
        ".prefix(&format!(\"makinax-audit-dry-{chain_id}-\"))",
        "const TMP_PREFIX: &str = \"makinax_tmp_\";",
        "let p = concat!(\"makinax-\", \"scratch\");",
        "let d = std::env::temp_dir().join(\"makinax_scratch\");",
        "tempfile::Builder::new().prefix(&format!(\"makinax_{}\", id))",
    ] {
        assert!(
            makinax_literal_at("src/x.rs", planted),
            "a makinax temp name passed: {planted}"
        );
    }
    assert!(makinax_literal_at(
        "scripts/x.sh",
        "WORK=$(mktemp -d /tmp/makinax.XXXXXX)"
    ));
    assert!(makinax_literal_at(
        "scripts/x.sh",
        "d=\"$(mktemp -d)\"/makinax-x; x='makinax_y'"
    ));
    for fine in [
        "keccak256([b\"makinax-subscription-review/1\\n\".as_slice(), &c].concat())",
        "h.update(b\"makinax-owner-token-fingerprint-v1\\0\");",
        "const OWNER_COOKIE: &str = \"makinax_owner\";",
        "format: \"makinax-operator-backup-v1\",",
        "Family::MakinaX => \"makinax-only\",",
        "use makinax::ext::build_batch;",
        "// the old makinax-audit-dry- prefix leaked",
        "let s = makinax_mcp_server::Server::new();",
        ".prefix(\"orbit-audit-dry-\")",
    ] {
        assert!(!makinax_literal_at("src/x.rs", fine), "tripped: {fine}");
    }
    // Prose is not code.
    assert!(!makinax_literal_at(
        "docs/x.md",
        "`makinax_verify_setup.py`"
    ));
}

#[test]
fn lowercase_kit_as_the_product_name_is_caught() {
    for planted in [
        "Saving adds this connection to your kit.",
        "Adding `base` to a kit that already runs on `mainnet`.",
        "\"the kit\"",
        "They live on the kit-wide stream",
        "the kit's lock",
        "stop THIS KIT signing",
        "the Agent Kit",
        "an agent kit",
    ] {
        let m = mask(planted);
        assert!(
            kit_phrase_at(&m) || hits(&m, "Kit") || hits(&m, "KIT"),
            "planted product-name kit was not caught: {planted}"
        );
    }
    for fine in [
        "the free working kit is live",
        "let kit = root.join(\"orbit-mcp\");",
        "action:'update-kit'",
        "data-kit-state=\"matched\"",
        "the wire token is `kit`",
        "~/.orbit/kit.lock",
        "the starter kit has that shape",
        "mod working_kit;",
    ] {
        let m = mask(fine);
        assert!(
            !kit_phrase_at(&m) && !hits(&m, "Kit") && !hits(&m, "KIT"),
            "not product copy, but tripped: {fine}"
        );
    }
}

#[test]
fn the_retired_command_is_caught_even_wrapped() {
    for planted in [
        "get it yourself with `makinax\nowner-url` and do not paste it",
        "run makinax onboard to begin",
        "/// A one-shot `makinax\n/// <tool>` invocation",
        "```sh\nmakinax --version\n```",
        "$ makinax call health_check",
        "use `makinax register-api-key --curator x`",
    ] {
        assert!(
            !retired_cli_hits(planted).is_empty(),
            "planted retired command was not caught: {planted:?}"
        );
    }
    for fine in [
        "use makinax::ext::build_batch;",
        "`makinax::chains::KNOWN`",
        "so `makinax :: instructions` and",
        "your makinaX module",
        "makinax = { path = \"crates/makinax\" }",
        "the makinax library is stateless",
        "crates/makinax/src",
        "chain code that moved into makinax carries",
    ] {
        assert!(
            retired_cli_hits(fine).is_empty(),
            "library or module wording tripped the retired-command check: {fine:?}"
        );
    }
}

#[test]
fn the_mcp_server_calls_itself_orbit() {
    assert!(include_str!("../src/tools/mod.rs").contains("Implementation::new(\"orbit\""));
    assert!(include_str!("../src/tools/diagnostic.rs").contains("Implementation::new(\"orbit\""));
}
