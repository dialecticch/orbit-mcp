//! The install path is only as good as its weakest reference: the Homebrew
//! formula, `self-update.sh` and the skills must all name the same repo and the
//! formula must track the crate version. These are mechanical guards.

use std::path::{Path, PathBuf};

/// The one repo slug of Orbit's source repo. GitHub redirects renamed repos, so a
/// former name appears to work in a browser and fails under `gh release
/// download`. Binaries are served from the public DIST repo (`DIST_REPO` in
/// src/host_ops.rs); releases are cut here.
const CANONICAL_SLUG: &str = "dialecticch/orbit-mcp";
const RETIRED_SLUGS: &[&str] = &["MakinaHQ/makinax-mcp", "MakinaHQ/makina-lite-mcp"];

fn repo_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

#[test]
#[cfg(unix)]
fn readonly_guard_distinguishes_package_metadata_from_write_schema() {
    use std::os::unix::fs::PermissionsExt;
    let tmp = tempfile::tempdir().unwrap();
    let bin = tmp.path().join("fixture-binary");
    for (marker, allowed) in [
        (
            "content_only positions runtime_requirements manage_position",
            true,
        ),
        ("What to simulate: kind = manage_position", false),
        ("WRITE-PIPELINE", false),
        ("cloudkms", false),
        ("kms.googleapis", false),
        ("signer construction failed", false),
        ("call simulate_action first", false),
    ] {
        std::fs::write(
            &bin,
            format!("#!/bin/sh\n# {marker}\necho 'fixture [read-only]'\n"),
        )
        .unwrap();
        std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o700)).unwrap();
        let output = std::process::Command::new("bash")
            .arg(repo_root().join("scripts/assert-readonly.sh"))
            .arg(&bin)
            .output()
            .unwrap();
        assert_eq!(
            output.status.success(),
            allowed,
            "marker {marker}: {}",
            String::from_utf8_lossy(&output.stdout)
        );
    }
}

fn tracked_text_files(root: &Path) -> Vec<PathBuf> {
    let out = std::process::Command::new("git")
        .arg("-C")
        .arg(root)
        .args(["ls-files"])
        .output()
        .expect("git ls-files");
    String::from_utf8_lossy(&out.stdout)
        .lines()
        .map(|l| root.join(l))
        .filter(|p| {
            matches!(
                p.extension().and_then(|e| e.to_str()),
                Some("rs" | "md" | "toml" | "sh" | "rb" | "yml" | "yaml")
            )
        })
        .collect()
}

#[test]
fn every_repo_reference_uses_the_canonical_slug() {
    let root = repo_root();
    let mut offenders: Vec<String> = Vec::new();
    for path in tracked_text_files(&root) {
        let Ok(body) = std::fs::read_to_string(&path) else {
            continue;
        };
        // This test names the retired slugs, so skip itself.
        if path.ends_with("release_plumbing.rs") {
            continue;
        }
        for retired in RETIRED_SLUGS {
            for (i, line) in body.lines().enumerate() {
                if !line.contains(retired) {
                    continue;
                }
                // A Homebrew TAP name is not a GitHub repo slug even though they are
                // spelled the same: `brew tap dialecticch/orbit` expands to
                // `dialecticch/homebrew-orbit`, while the bare slug is a retired
                // source repo. Every brew form that takes a TAP name is allowed.
                if ["tap", "trust", "untap"]
                    .iter()
                    .any(|verb| line.contains(&format!("brew {verb} {retired}")))
                    || line.contains(&format!("brew install {retired}/"))
                    || line.contains(&format!("brew trust --formula {retired}/"))
                    || line.contains(&format!(
                        "homebrew-{}",
                        retired.trim_start_matches("MakinaHQ/")
                    ))
                {
                    continue;
                }
                // Makina's public makinaX repository now lives at one of these slugs.
                // Cargo.toml's two pinned git dependencies name it; nothing else may.
                if path.ends_with("Cargo.toml")
                    && line.contains(&format!("git = \"https://github.com/{retired}.git\", "))
                {
                    continue;
                }
                offenders.push(format!(
                    "{}:{}: `{retired}` — use `{CANONICAL_SLUG}`",
                    path.strip_prefix(&root).unwrap_or(&path).display(),
                    i + 1
                ));
            }
        }
    }
    assert!(
        offenders.is_empty(),
        "retired repo slug(s) still referenced — `gh release download` fails on these:\n{}",
        offenders.join("\n")
    );
}

/// Orbit points at its OWN repos: releases are cut from `CANONICAL_SLUG` and
/// binaries come from the public DIST repo. The makinax repo is a build
/// dependency, never where a user or the release tooling looks for Orbit.
#[test]
fn the_release_path_names_orbits_own_source_repo() {
    let root = repo_root();
    let read = |rel: &str| std::fs::read_to_string(root.join(rel)).unwrap();
    let sync = read("packaging/homebrew/sync-tap.sh");
    assert!(
        sync.contains(&format!("ORBIT_REPO:-{CANONICAL_SLUG}}}")),
        "sync-tap.sh's default source repo is not `{CANONICAL_SLUG}`"
    );
    assert!(
        !sync.to_lowercase().contains("makinahq/"),
        "sync-tap.sh still names a MakinaHQ repo; Orbit's release path uses its own repos"
    );
    // The README ships inside both tarballs and points users at the docs and
    // the tap, not at the source repository. The whole payload is checked by
    // `nothing_packaged_into_the_tarballs_names_a_private_repo`.
    let readme = read("README.md");
    assert!(
        !readme.contains(CANONICAL_SLUG),
        "the shipped README names the source repo `{CANONICAL_SLUG}`"
    );
    // A formula pointing at Orbit's own source repo is refused by
    // the release's url allowlist.
    let dir = tempfile::tempdir().unwrap();
    let f = dir.path().join("orbit-mcp.rb");
    std::fs::write(
        &f,
        read("packaging/homebrew/orbit-mcp.rb").replace(
            "dialecticch/homebrew-orbit/releases",
            &format!("{CANONICAL_SLUG}/releases"),
        ),
    )
    .unwrap();
    let (ok, log) = check_formula_urls("dialecticch/homebrew-orbit", "v0.1.0", &[&f]);
    assert!(
        !ok,
        "a formula on `{CANONICAL_SLUG}` passed the url check:\n{log}"
    );
}

/// The Homebrew formulas must track the crate version: a lagging formula makes
/// `brew install` fetch an old release or a release URL that 404s.
///
/// A formula's checksum cannot be known before its release exists, so the in-repo
/// copy carries an all-zero placeholder that `sync-tap.sh` fills from the
/// published SHA256SUMS; the placeholder must be unmistakable.
#[test]
fn an_unfilled_formula_checksum_is_obviously_a_placeholder() {
    let root = repo_root();
    for formula in ["orbit-mcp.rb", "orbit-mcp-readonly.rb"] {
        let body = std::fs::read_to_string(root.join("packaging/homebrew").join(formula)).unwrap();
        for line in body
            .lines()
            .filter(|l| l.trim_start().starts_with("sha256 "))
        {
            let hash = line.split('"').nth(1).unwrap_or_default();
            if hash.chars().all(|c| c == '0') {
                assert!(
                    line.contains("sync-tap.sh"),
                    "{formula}: a placeholder checksum must say what fills it"
                );
            } else {
                assert_eq!(hash.len(), 64, "{formula}: sha256 must be 64 hex chars");
                assert!(
                    hash.chars().all(|c| c.is_ascii_hexdigit()),
                    "{formula}: sha256 must be hex"
                );
            }
        }
    }
}

/// The formula's version, read the way every consumer reads it: the url segment
/// after `/releases/download/v`, up to the next `/`.
fn formula_version(body: &str) -> Option<String> {
    body.lines()
        .map(str::trim)
        .find_map(|l| l.strip_prefix("url \""))
        .and_then(|u| u.split("/releases/download/v").nth(1))
        .and_then(|rest| rest.split('/').next())
        .map(str::to_string)
}

/// The four `brew audit --strict` checks keep passing.
#[test]
fn the_formulas_pass_the_strict_style_rules() {
    for formula in ["orbit-mcp.rb", "orbit-mcp-readonly.rb"] {
        let body =
            std::fs::read_to_string(repo_root().join("packaging/homebrew").join(formula)).unwrap();
        let code: Vec<&str> = body
            .lines()
            .filter(|l| !l.trim_start().starts_with('#'))
            .collect();
        assert!(
            !code.iter().any(|l| l.trim_start().starts_with("version ")),
            "{formula}: a `version` line is redundant with the url (strict audit)"
        );
        assert!(
            formula_version(&body).is_some(),
            "{formula}: the url names no version"
        );
        let pos = |p: &str| {
            code.iter()
                .position(|l| l.trim_start().starts_with(p))
                .unwrap()
        };
        assert!(
            pos("desc ") < pos("homepage ")
                && pos("homepage ") < pos("url ")
                && pos("url ") < pos("sha256 "),
            "{formula}: field order desc, homepage, url, sha256"
        );
        for l in &code {
            let t = l.trim_start();
            assert!(
                l.len() <= 118 || t.starts_with("url \""),
                "{formula}: line over 118: {l}"
            );
            assert!(
                !(t.starts_with("unless ") && (t.contains("&&") || t.contains("||"))),
                "{formula}: `unless` with a logical operator: {l}"
            );
        }
        let desc = code
            .iter()
            .find_map(|l| l.trim_start().strip_prefix("desc \""))
            .unwrap();
        assert!(
            desc.trim_end_matches('"').len() <= 80,
            "{formula}: desc over 80 characters"
        );
        assert!(
            body.contains("depends_on \"git\""),
            "{formula}: git stays (decision on #40)"
        );
    }
}

/// The strict audit loads the formula from the throwaway tap, and a Homebrew with
/// tap trust refuses an untrusted tap's formula, so it must run after the trust
/// line and before the install.
#[test]
fn the_install_smoke_audits_after_trusting_the_tap() {
    let sh = std::fs::read_to_string(repo_root().join("scripts/install-smoke.sh")).unwrap();
    let at = |needle: &str| {
        sh.find(needle)
            .unwrap_or_else(|| panic!("install-smoke.sh lost `{needle}`"))
    };
    let trust = at("brew trust --formula \"$TAP/$NAME\"");
    let audit = at("brew audit --strict");
    let install = at("brew install \"$TAP/$NAME\"");
    assert!(
        trust < audit && audit < install,
        "order: trust, audit, install"
    );
}

/// `(major, minor, patch)` of a version, ignoring any prerelease suffix.
fn version_base(v: &str) -> (u64, u64, u64) {
    let mut parts = v
        .split('-')
        .next()
        .unwrap_or(v)
        .split('.')
        .map(|p| p.parse::<u64>().unwrap_or(0));
    (
        parts.next().unwrap_or(0),
        parts.next().unwrap_or(0),
        parts.next().unwrap_or(0),
    )
}

/// The in-repo formula carries a stable version, and the crate version and the
/// formula version may diverge only in one direction and only while the crate is
/// on a prerelease. The tap sync writes a prerelease tag's version into the
/// TAP's copy at release time; the copy committed here is never hand-set to a
/// prerelease.
///
/// Returns `Err(reason)` when the pairing would break an install.
fn formula_version_is_acceptable(crate_v: &str, formula_v: &str) -> Result<(), String> {
    // A prerelease hand-set in the committed formula is refused: the version a
    // tap formula carries comes from sync-tap.sh and the tag being released.
    if formula_v.contains('-') {
        return Err(format!(
            "the formula declares the prerelease {formula_v}. The committed formula carries a \
             stable version only; sync-tap.sh writes a tag's version, prerelease included, into \
             the tap's copy at release time."
        ));
    }
    if crate_v.contains('-') {
        // Prerelease development: the tap stays where it is. The formula must not
        // get ahead of what has been released, because its URL would resolve to
        // a tag that does not exist.
        if version_base(formula_v) > version_base(crate_v) {
            return Err(format!(
                "the formula declares {formula_v} but the crate is only at {crate_v} — the \
                 formula's URL resolves to /releases/download/v{formula_v}/, which has not been \
                 tagged, so `brew install` 404s."
            ));
        }
        return Ok(());
    }
    // A stable crate version means this commit is what ships: the formula must
    // name exactly it, or `brew install` fetches the wrong artifact.
    if formula_v != crate_v {
        return Err(format!(
            "the formula is pinned to {formula_v} but the crate is {crate_v}, which is a FINAL \
             version — the formula's URL would resolve to /releases/download/v{formula_v}/ and a \
             tester's `brew install` would fetch the wrong artifact or 404. Run \
             packaging/homebrew/sync-tap.sh <tag>."
        ));
    }
    Ok(())
}

/// The rule above must reject the shapes that break an install and accept a
/// stable formula beside a prerelease crate.
#[test]
fn the_formula_version_rule_accepts_rc_development_and_nothing_worse() {
    let cases: &[(&str, &str, bool)] = &[
        // (crate, formula, acceptable)
        ("0.6.3", "0.6.3", true),
        ("0.6.3", "0.6.2", false), // stable crate, stale formula: fetches the old artifact
        ("0.7.0-rc.1", "0.6.3", true), // the committed formula stays stable
        ("0.7.0-rc.4", "0.6.3", true),
        ("0.1.0-rc.1", "0.1.0", true), // Orbit's first cycle: same base, not ahead
        ("0.7.0-rc.1", "0.7.0-rc.1", false), // an RC is written by sync-tap, never committed
        ("0.7.0-rc.1", "0.8.0", false), // formula ahead of any tag: 404
        ("0.6.3", "0.6.3-rc.2", false),
    ];
    for (crate_v, formula_v, want_ok) in cases {
        let got = formula_version_is_acceptable(crate_v, formula_v);
        assert_eq!(
            got.is_ok(),
            *want_ok,
            "crate {crate_v} + formula {formula_v}: expected acceptable={want_ok}, got {got:?}"
        );
    }
}

/// Does this formula body declare `url`/`sha256` outside every conditional?
///
/// A formula that declares them only inside a platform conditional has no url
/// when the condition is false or cannot be evaluated, and Homebrew rejects the
/// formula. Split out so the parser can be tested against known-bad and
/// known-good bodies.
fn declares_unconditional_url(body: &str) -> (bool, bool) {
    let mut depth = 0i32;
    let (mut url, mut sha) = (false, false);
    for line in body.lines() {
        let t = line.trim();
        if t.starts_with('#') {
            continue;
        }
        // Only blocks that can gate a stanza. `elsif` continues a block it did not
        // open, so it must not increment.
        if t.starts_with("if ") || t.starts_with("unless ") || t.starts_with("on_") {
            depth += 1;
            continue;
        }
        if t == "end" && depth > 0 {
            depth -= 1;
            continue;
        }
        if depth == 0 {
            url |= t.starts_with("url ");
            sha |= t.starts_with("sha256 ");
        }
    }
    (url, sha)
}

/// The parser rejects a url that lives only inside a conditional.
#[test]
fn the_url_parser_rejects_a_url_that_lives_only_inside_a_conditional() {
    // The shape that breaks `brew tap`.
    let broken = "class OrbitMcp < Formula\n\n  if OS.mac? && Hardware::CPU.arm?\n    url \"https://example.invalid/x.tar.xz\"\n    sha256 \"0000\"\n  end\nend\n";
    assert_eq!(
        declares_unconditional_url(broken),
        (false, false),
        "the parser accepted a url that exists only inside `if OS.mac? …` — the exact formula \
         that fails with `formula requires at least a URL`. A guard that passes it is decoration."
    );

    // The `on_*` DSL gates just as effectively as `if`.
    let broken_on = "class X < Formula\n  on_macos do\n    url \"https://example.invalid/x.tar.xz\"\n    sha256 \"0000\"\n  end\nend\n";
    assert_eq!(declares_unconditional_url(broken_on), (false, false));

    // Positive control: a class-level url is seen, even with a platform block
    // overriding it.
    let fixed = "class X < Formula\n  url \"https://example.invalid/x.tar.xz\"\n  sha256 \"0000\"\n\n  on_linux do\n    url \"https://example.invalid/l.tar.xz\"\n    sha256 \"1111\"\n  end\nend\n";
    assert_eq!(
        declares_unconditional_url(fixed),
        (true, true),
        "a class-level url must be seen even when a platform block overrides it"
    );
}

/// Both formulas declare a url before any conditional: a conditional may narrow
/// or override what is served but must never be the only place a url is
/// declared (the install-smoke runs where the condition is true and would not
/// notice).
#[test]
fn a_formula_declares_a_url_before_any_conditional() {
    let root = repo_root();
    for formula in ["orbit-mcp.rb", "orbit-mcp-readonly.rb"] {
        let body = std::fs::read_to_string(root.join("packaging/homebrew").join(formula)).unwrap();
        let (url, sha) = declares_unconditional_url(&body);
        assert!(
            url,
            "{formula} declares no `url` outside a conditional. If that conditional is false — \
             or raises — the formula has NO url and `brew tap` refuses the whole formula with \
             `formula requires at least a URL`. Every tester is blocked at step one, pointed at \
             our packaging, with every version field correct."
        );
        assert!(
            sha,
            "{formula} declares a `url` unconditionally but no matching `sha256`"
        );
    }
}

#[test]
fn homebrew_formulas_track_the_crate_version() {
    let root = repo_root();
    let cargo = std::fs::read_to_string(root.join("Cargo.toml")).unwrap();
    let crate_version = cargo
        .lines()
        .find_map(|l| l.strip_prefix("version = \""))
        .and_then(|l| l.split('"').next())
        .expect("crate version");

    for formula in ["orbit-mcp.rb", "orbit-mcp-readonly.rb"] {
        let path = root.join("packaging/homebrew").join(formula);
        let body = std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{formula}: {e}"));
        let declared =
            formula_version(&body).unwrap_or_else(|| panic!("{formula} declares no version"));
        if let Err(why) = formula_version_is_acceptable(crate_version, &declared) {
            panic!("{formula}: {why}");
        }
    }
}

/// `$VAR` immediately followed by a non-ASCII byte can swallow that byte into the
/// identifier, so `set -u` reports "unbound variable" for a variable that is
/// set. Scanned as bytes: the defect is invisible in a rendered diff.
#[test]
fn shell_scripts_brace_variables_that_touch_non_ascii() {
    fn walk(dir: &std::path::Path, out: &mut Vec<std::path::PathBuf>) {
        for e in std::fs::read_dir(dir).unwrap().flatten() {
            let p = e.path();
            let name = p
                .file_name()
                .unwrap_or_default()
                .to_string_lossy()
                .to_string();
            if p.is_dir() {
                if !matches!(
                    name.as_str(),
                    ".git" | "target" | "node_modules" | ".claude"
                ) {
                    walk(&p, out);
                }
            } else if p.extension().is_some_and(|x| x == "sh") {
                out.push(p);
            }
        }
    }
    let root = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let mut scripts = Vec::new();
    walk(&root, &mut scripts);
    assert!(
        !scripts.is_empty(),
        "scanned no shell scripts — the walk is broken"
    );

    let ident = |b: u8| b.is_ascii_alphanumeric() || b == b'_';
    let mut hits = Vec::new();
    for s in &scripts {
        let bytes = std::fs::read(s).unwrap();
        for (n, line) in bytes.split(|b| *b == b'\n').enumerate() {
            let mut i = 0usize;
            while i + 1 < line.len() {
                // A bare `$name`; `${name}` is already unambiguous.
                if line[i] == b'$' && line[i + 1].is_ascii_alphabetic() {
                    let mut j = i + 1;
                    while j < line.len() && ident(line[j]) {
                        j += 1;
                    }
                    if j < line.len() && line[j] >= 0x80 {
                        hits.push(format!(
                            "{}:{}: {}",
                            s.strip_prefix(&root).unwrap().display(),
                            n + 1,
                            String::from_utf8_lossy(line)
                                .trim()
                                .chars()
                                .take(90)
                                .collect::<String>()
                        ));
                    }
                    i = j;
                    continue;
                }
                i += 1;
            }
        }
    }
    assert!(
        hits.is_empty(),
        "these expansions run into a non-ASCII byte and can be misparsed as a longer \
         variable name:\n  {}\n\nBrace them: `${{VAR}}…` rather than `$VAR…`.",
        hits.join("\n  "),
    );
}

/// An unquoted heredoc (`<<EOF`) expands its body, including command
/// substitution, so a backticked command name in prose (such as the "To
/// publish:" hints in `sync-tap.sh`) would run. Quoting the delimiter would break
/// the hints, which interpolate `${version}` and `$here`, so the backticks are
/// escaped and this scanner insists they stay that way.
#[test]
fn no_unquoted_heredoc_executes_its_own_prose() {
    let root = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let mut scripts = Vec::new();
    collect_shell_scripts(&root, &mut scripts);
    assert!(
        !scripts.is_empty(),
        "scanned no shell scripts — the walk is broken"
    );

    let mut hits = Vec::new();
    let mut unquoted_bodies = 0usize;
    for path in &scripts {
        let text = std::fs::read_to_string(path).unwrap_or_default();
        // Delimiter of the heredoc we are inside, if it expands its body.
        let mut open: Option<String> = None;
        for (n, line) in text.lines().enumerate() {
            if let Some(delim) = open.clone() {
                if line.trim() == delim {
                    open = None;
                    continue;
                }
                if let Some(what) = unescaped_substitution(line) {
                    hits.push(format!(
                        "{}:{}: {what} in an expanding heredoc\n      {}",
                        path.strip_prefix(&root).unwrap().display(),
                        n + 1,
                        line.trim()
                    ));
                }
                continue;
            }
            if let Some(delim) = heredoc_delimiter(line) {
                open = Some(delim);
                unquoted_bodies += 1;
            }
        }
    }

    // The scanner must have had something to scan.
    assert!(
        unquoted_bodies > 0,
        "found no unquoted heredocs at all — this test is no longer measuring anything"
    );
    assert!(
        hits.is_empty(),
        "these heredocs EXECUTE text that was written to be printed:\n  {}\n\nEscape the \
         backticks (\\`…\\`), use $(…) deliberately, or quote the delimiter (<<'EOF') if the \
         body needs no expansion.",
        hits.join("\n  "),
    );
}

/// The delimiter of an UNQUOTED heredoc opened on this line, if any.
///
/// `<<'EOF'` and `<<"EOF"` do not expand their bodies and are therefore safe;
/// only the bare form is reported.
fn heredoc_delimiter(line: &str) -> Option<String> {
    let (_, rest) = line.split_once("<<")?;
    let rest = rest.strip_prefix('-').unwrap_or(rest);
    let word: String = rest
        .trim_start()
        .chars()
        .take_while(|c| c.is_ascii_alphanumeric() || *c == '_')
        .collect();
    // A quoted delimiter starts with the quote, so `word` comes back empty.
    // `<<<` (here-string) also yields nothing useful.
    if word.is_empty() || rest.trim_start().starts_with('<') {
        return None;
    }
    Some(word)
}

/// A backtick or `$(` that the shell would evaluate — escaped ones are prose.
fn unescaped_substitution(line: &str) -> Option<&'static str> {
    let b = line.as_bytes();
    for i in 0..b.len() {
        let escaped = i > 0 && b[i - 1] == b'\\';
        if escaped {
            continue;
        }
        if b[i] == b'`' {
            return Some("a backtick command substitution");
        }
        if b[i] == b'$' && b.get(i + 1) == Some(&b'(') {
            return Some("a $(…) command substitution");
        }
    }
    None
}

/// Every `.sh` file in the repo, skipping build and VCS directories.
fn collect_shell_scripts(dir: &std::path::Path, out: &mut Vec<std::path::PathBuf>) {
    for e in std::fs::read_dir(dir).unwrap().flatten() {
        let p = e.path();
        let name = p
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .to_string();
        if p.is_dir() {
            if !matches!(
                name.as_str(),
                ".git" | "target" | "node_modules" | ".claude"
            ) {
                collect_shell_scripts(&p, out);
            }
        } else if p.extension().is_some_and(|x| x == "sh") {
            out.push(p);
        }
    }
}

/// The release must not be able to succeed while publishing somewhere nobody can
/// install from: it must refuse when it cannot upload publicly.
#[test]
fn the_release_workflow_cannot_quietly_publish_privately_only() {
    let wf = std::fs::read_to_string(repo_root().join(".github/workflows/release.yml")).unwrap();

    assert!(
        wf.contains("dialecticch/homebrew-orbit"),
        "release.yml never publishes to the public distribution repo"
    );
    assert!(
        wf.contains("secrets.DIST_REPO_TOKEN"),
        "cross-repo upload needs DIST_REPO_TOKEN — GITHUB_TOKEN is scoped to this repo and \
         cannot write to another"
    );
    // The absent-secret path must exit, not warn.
    let guard = wf
        .split("DIST_REPO_TOKEN:-")
        .nth(1)
        .expect("no empty-token guard on DIST_REPO_TOKEN");
    let window = &guard[..guard.len().min(700)];
    assert!(
        window.contains("exit 1"),
        "a missing DIST_REPO_TOKEN must FAIL the release; publishing privately only is \
         indistinguishable from success in the logs"
    );
    assert!(
        !wf.contains("continue-on-error: true"),
        "no step in the release may continue on error — a partially published release is the \
         failure mode being guarded"
    );
    // Re-cutting a tag must not leave two different binaries under one version.
    for line in wf.lines().filter(|l| l.contains("gh release upload")) {
        assert!(
            line.contains("--clobber"),
            "uploads must --clobber so a re-cut tag cannot leave two artifacts \
             for one version: {}",
            line.trim()
        );
    }
}

/// `brew tap` reads Formula/ from the tap's default branch, not from release
/// assets, so the release must update the tap.
#[test]
fn the_tap_branch_is_updated_not_just_the_release_assets() {
    let wf = std::fs::read_to_string(repo_root().join(".github/workflows/release.yml")).unwrap();
    assert!(
        wf.contains(r#"TAP_CLONE_DIR:-/tmp/tap"#)
            && wf.contains(r#"mkdir -p "$TAP/Formula""#)
            && wf.contains("git push"),
        "release.yml must clone the tap and commit the synced formulas into its Formula/ \
         directory; uploading them as release assets alone leaves `brew tap` serving stale \
         formulas"
    );
}

/// A `run: |` block ends at the first line indented less than its body.
/// Multi-line prose pasted into one terminates the scalar and makes the whole
/// workflow invalid YAML. Checked structurally rather than with a YAML parser, so
/// it needs no dependency.
#[test]
fn workflow_run_blocks_never_dedent_out_of_their_scalar() {
    let dir = repo_root().join(".github/workflows");
    let mut offenders = Vec::new();
    let mut checked = 0usize;
    for e in std::fs::read_dir(&dir).unwrap().flatten() {
        let p = e.path();
        if !p.extension().is_some_and(|x| x == "yml" || x == "yaml") {
            continue;
        }
        checked += 1;
        let body = std::fs::read_to_string(&p).unwrap();
        let name = p.file_name().unwrap().to_string_lossy().to_string();
        let lines: Vec<&str> = body.lines().collect();
        let indent = |s: &str| s.len() - s.trim_start().len();
        let mut i = 0;
        while i < lines.len() {
            let t = lines[i].trim_start();
            // A block scalar introducer: `run: |`, `run: >`, with optional
            // chomping indicators.
            if t.starts_with("run:") && {
                let rest = t["run:".len()..].trim();
                rest.starts_with('|') || rest.starts_with('>')
            } {
                let open_at = indent(lines[i]);
                // The body's indentation is set by its first non-empty line.
                let mut j = i + 1;
                while j < lines.len() && lines[j].trim().is_empty() {
                    j += 1;
                }
                if j >= lines.len() {
                    break;
                }
                let body_indent = indent(lines[j]);
                if body_indent <= open_at {
                    offenders.push(format!("{name}:{}: empty run block", i + 1));
                    i = j;
                    continue;
                }
                // Walk the body: a non-empty line that dedents to at or below
                // the introducer has left the scalar.
                let mut k = j;
                while k < lines.len() {
                    if lines[k].trim().is_empty() {
                        k += 1;
                        continue;
                    }
                    let ind = indent(lines[k]);
                    if ind < body_indent {
                        // Dedenting is only legitimate if what follows is YAML
                        // again: the next key, a list item, or a comment.
                        let t = lines[k].trim_start();
                        let looks_like_yaml = t.starts_with('#')
                            || t.starts_with("- ")
                            || t.split_once(':').is_some_and(|(k, _)| {
                                !k.is_empty()
                                    && k.chars()
                                        .all(|c| c.is_alphanumeric() || "_-.\"'".contains(c))
                            });
                        if !looks_like_yaml {
                            offenders.push(format!(
                                "{name}:{}: indented {ind}, less than its run-block body \
                                 ({body_indent}), and is not a YAML key — this ends the scalar \
                                 mid-command: {}",
                                k + 1,
                                t.chars().take(60).collect::<String>()
                            ));
                        }
                        break;
                    }
                    k += 1;
                }
                i = k;
                continue;
            }
            i += 1;
        }
    }
    assert!(
        checked > 0,
        "no workflow files scanned — the walk is broken"
    );
    assert!(
        offenders.is_empty(),
        "these lines fall out of their `run: |` block and make the workflow invalid YAML:\n  {}\n\n\
         Keep every body line indented past the block, or move prose into a heredoc/file.",
        offenders.join("\n  "),
    );
}

/// The normative manifest-schema document must be vendored and shipped: in the
/// release payload, the Homebrew payload and the catalog.
#[test]
fn the_manifest_schema_contract_is_kept_here_and_shipped() {
    let root = repo_root();
    let doc = root.join("docs/package-manifest-schema.md");
    let body = std::fs::read_to_string(&doc)
        .unwrap_or_else(|e| panic!("docs/package-manifest-schema.md must exist here: {e}"));
    assert!(
        body.contains("schema_version"),
        "the document does not look like the schema contract"
    );
    assert!(
        body.contains("CANONICAL HERE"),
        "the document must state that this repository is its home, so an editor knows an \
         edit here IS a contract change and updates the pin in the same commit"
    );

    // Shipped in the release payload, beside the other references.
    let wf = std::fs::read_to_string(root.join(".github/workflows/release.yml")).unwrap();
    assert!(
        wf.contains("cp docs/package-manifest-schema.md share/"),
        "release.yml must copy the schema contract into the shipped share/ payload — a \
         normative document that ships nowhere cannot be honoured by anyone who has not \
         got the repo"
    );

    // And the pointers name it.
    for f in [
        "packaging/homebrew/orbit-mcp.rb",
        "packaging/homebrew/orbit-mcp-readonly.rb",
    ] {
        let formula = std::fs::read_to_string(root.join(f)).unwrap();
        assert!(
            formula.contains("package-manifest-schema.md"),
            "{f} does not point at the installed schema contract"
        );
    }
}

/// The documented CLI name must exist in every channel: both tarballs and both
/// formulas, and the caveats must start at the current flow.
///
/// The variant must be identifiable without executing the artifact:
///   * the artifact keeps the distinct name (`orbit-mcp-readonly` in the
///     read-only tarball), so `tar -tf` answers the question;
///   * the installed command is `orbit-mcp` for both variants, because that is
///     what the README, every skill, `self-update` and MCP host configs invoke.
///     The read-only formula renames on install.
#[test]
fn the_two_tarballs_never_ship_identically_named_binaries() {
    let wf = std::fs::read_to_string(repo_root().join(".github/workflows/release.yml")).unwrap();

    // The read-only binary must not be renamed to the canonical name before
    // packaging, in any spelling.
    for banned in [
        "mv orbit-mcp-readonly orbit-mcp",
        "cp orbit-mcp-readonly orbit-mcp",
        "mv -f orbit-mcp-readonly orbit-mcp",
    ] {
        assert!(
            !wf.contains(banned),
            "release.yml renames the read-only binary to the canonical name before packaging \
             (`{banned}`) — both tarballs then contain `orbit-mcp` and the variant becomes \
             undiscoverable without executing it"
        );
    }

    // The read-only tarball is built from the distinct name.
    let ro_tar = wf
        .lines()
        .find(|l| l.contains("tar -cJf") && l.contains("orbit-mcp-readonly-"))
        .expect("release.yml must build a read-only tarball");
    assert!(
        ro_tar.contains(" orbit-mcp-readonly "),
        "the read-only tarball must package the DISTINCT binary name: {ro_tar}"
    );

    // The installed command stays canonical: the formula renames on install, so
    // every documented invocation keeps working for read-only users.
    let formula =
        std::fs::read_to_string(repo_root().join("packaging/homebrew/orbit-mcp-readonly.rb"))
            .unwrap();
    assert!(
        formula.contains(r#"bin.install "orbit-mcp-readonly" => "orbit-mcp""#),
        "the read-only formula must install the distinct artifact AS `orbit-mcp` — renaming \
         the installed command would break the README, every skill, self-update and MCP host \
         configs for read-only users"
    );

    // The updater has to accept both layouts, or renaming the artifact bricks
    // read-only self-update.
    let su = std::fs::read_to_string(repo_root().join("scripts/self-update.sh")).unwrap();
    assert!(
        su.contains("orbit-mcp-readonly") && su.contains(r#"mv -f "$STAGE/orbit-mcp-readonly""#),
        "self-update.sh extracts by name — it must handle the distinct read-only binary, and \
         tolerate the old layout so an upgrade or rollback across this change still works"
    );
}

/// The documented quickstart must install the build that can actually operate a
/// machine: the fork probe is `#[cfg(feature = "write")]`, so a read-only install
/// never runs the behavioural enter/exit test.
#[test]
fn the_quickstart_installs_the_operating_build() {
    let readme = std::fs::read_to_string(repo_root().join("README.md")).unwrap();
    let quickstart: Vec<&str> = readme
        .lines()
        .skip_while(|l| !l.contains("brew tap dialecticch/orbit"))
        .take(30)
        .collect();
    assert!(!quickstart.is_empty(), "the quickstart block moved");

    let runnable: Vec<&&str> = quickstart
        .iter()
        .filter(|l| l.trim_start().starts_with("brew install"))
        .collect();
    assert_eq!(
        runnable.len(),
        1,
        "exactly one install line may be runnable — the other is a commented alternative: {runnable:?}"
    );
    assert_eq!(
        runnable[0].trim(),
        "brew install dialecticch/orbit/orbit-mcp",
        "the runnable quickstart command must install the READ-WRITE build: a read-only \
         install cannot prove operability, and nothing tells the owner so until a compose \
         reports it"
    );
}

#[test]
fn the_documented_cli_name_ships_everywhere() {
    // One name: `orbit-mcp` is the command a person types and the server an MCP
    // host launches. Every tarball carries it (the read-only one under its
    // distinct artifact name, renamed on install), both formulas install it, and
    // no channel adds a second command name.
    let root = repo_root();
    let wf = std::fs::read_to_string(root.join(".github/workflows/release.yml")).unwrap();
    // Only a link to the product binary adds a command name; other links (a
    // payload, a helper) are not this test's business.
    let second_name: Vec<&str> = wf
        .lines()
        .filter(|l| l.contains("ln -sf orbit-mcp") || l.contains("ln -s orbit-mcp"))
        .collect();
    assert!(
        second_name.is_empty(),
        "release.yml links a second command name to the product binary; `orbit-mcp` is \
         the only one: {second_name:?}"
    );
    for tarline in wf.lines().filter(|l| l.contains("tar -cJf")) {
        assert!(
            tarline.contains(" orbit-mcp ") || tarline.contains(" orbit-mcp-readonly "),
            "every tarball must carry the `orbit-mcp` binary: {}",
            tarline.trim()
        );
    }
    for f in ["orbit-mcp.rb", "orbit-mcp-readonly.rb"] {
        let body = std::fs::read_to_string(root.join("packaging/homebrew").join(f)).unwrap();
        assert!(
            !body.contains("install_symlink bin/"),
            "{f}: `def install` adds a second command name"
        );
        assert!(
            body.contains(r#"bin.install "orbit-mcp""#)
                || body.contains(r#"bin.install "orbit-mcp-readonly" => "orbit-mcp""#),
            "{f}: `def install` never installs `orbit-mcp`"
        );
        assert!(
            body.contains("orbit-mcp onboard"),
            "{f}: caveats must name the onboarding entry point"
        );
    }
}

/// A package that ships without its documented first command ever having been
/// run from an actual install is a guess: the release must install-smoke the
/// packaged formula.
#[test]
fn the_release_install_smokes_the_packaged_formula() {
    let wf = std::fs::read_to_string(repo_root().join(".github/workflows/release.yml")).unwrap();
    assert!(
        wf.contains("scripts/install-smoke.sh"),
        "release.yml must brew-install the packaged formula and run the documented \
         first command before anything is published"
    );
}

/// The shipped skills must describe the product that ships beside them: the
/// guard reads the tool schema from the artifact's own binary, so a removed tool
/// or a path the tarball lacks fails the release.
#[test]
fn the_release_guards_the_shipped_skill_surface() {
    let root = repo_root();
    let wf = std::fs::read_to_string(root.join(".github/workflows/release.yml")).unwrap();
    assert!(
        wf.contains("scripts/skill-surface-guard.sh"),
        "release.yml must run the skill-surface guard on the built tarballs"
    );
    assert!(
        wf.contains("orbit-mcp-readonly-${{ matrix.triple }}.tar.xz\"")
            && wf.matches("skill-surface-guard.sh").count() >= 2,
        "the guard must run on BOTH variants — the read-only build exports fewer tools"
    );
    assert!(
        wf.contains("cp docs/BEHAVIOR-CHANGELOG.md docs/BRIDGING.md docs/operations.md"),
        "release.yml must ship the docs/ subtree the skills cite (share/docs) — a citation \
         a tester cannot follow is worse than none"
    );
    // The shipped README links docs/INSTALL.md; the download carries it beside the other docs.
    assert!(
        wf.lines()
            .any(|l| l.contains("docs/INSTALL.md") && l.trim_end().ends_with("share/docs/")),
        "release.yml must ship docs/INSTALL.md in share/docs (share/README.md links it)"
    );
}

/// Content fingerprint for the vendored-doc pin: FNV-1a 64 over the bytes,
/// plus the length. Not cryptographic — this detects EDITS, not attackers
/// (the doc is in the same repo an attacker would edit the pin in).
fn doc_fingerprint(s: &str) -> String {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in s.as_bytes() {
        h ^= u64::from(*b);
        h = h.wrapping_mul(0x0000_0100_0000_01B3);
    }
    format!("{:016x}:{}", h, s.len())
}

/// The schema document's body must not change by accident, and a deliberate
/// change must be visible in review: the body's fingerprint must equal the
/// committed pin, and a deliberate edit updates the pin in the same commit.
#[test]
fn the_contract_body_matches_its_pin() {
    let root = repo_root();
    let doc = std::fs::read_to_string(root.join("docs/package-manifest-schema.md")).unwrap();
    // The file carries an Orbit-local header; the body after the marker is the contract.
    let body = doc
        .split_once("-->")
        .map(|(_, rest)| rest.trim_start())
        .unwrap_or(doc.as_str());

    // The pin, checked everywhere (CI included).
    let pin_path = root.join("docs/package-manifest-schema.pin");
    let pin = std::fs::read_to_string(&pin_path)
        .expect("docs/package-manifest-schema.pin must exist beside the vendored doc");
    assert_eq!(
        pin.trim(),
        doc_fingerprint(body.trim()),
        "docs/package-manifest-schema.md body does not match docs/package-manifest-schema.pin. \
         This repository is the schema's home, so an edit to the body IS a contract change: \
         make it deliberately and update the pin in the same commit (write \
         doc_fingerprint(body) to the .pin), so the change shows in review as a one-line diff \
         rather than hiding inside the document"
    );
}

/// The gate job's `permissions:` block must grant the scope the release gate's
/// `gh run list` call requires; an ungranted scope makes the call 403, which the
/// gate's fallback would otherwise read like a not-yet-green ci.
#[test]
fn the_release_gate_may_read_the_workflow_runs_it_gates_on() {
    let wf = std::fs::read_to_string(repo_root().join(".github/workflows/release.yml")).unwrap();
    let gate = wf
        .split("\n  gate:\n")
        .nth(1)
        .and_then(|job| job.split("\n    steps:").next())
        .expect("release.yml must have a gate job");
    let perms = gate
        .split("\n    permissions:")
        .nth(1)
        .expect("the gate job must declare its own permissions block");
    assert!(
        perms.contains("actions: read"),
        "release.yml's gate calls `gh run list` (GET /actions/runs), but the permissions block \
         does not grant `actions: read`. A permissions block makes every UNLISTED scope `none`, \
         so the gate is blind to a ci run that exists and is green — it waits the full 20 \
         minutes and then reports the opposite of the truth. This exact hole failed v0.6.0."
    );
}

/// Extract a named step's `run: |` body out of `release.yml`, so tests execute
/// the shipped text.
fn release_step_script(step_name: &str) -> String {
    let wf = std::fs::read_to_string(repo_root().join(".github/workflows/release.yml")).unwrap();
    let step = wf
        .split(&format!("- name: {step_name}"))
        .nth(1)
        .unwrap_or_else(|| panic!("release.yml has no step named {step_name:?}"));
    let body = step
        .split_once("run: |\n")
        .unwrap_or_else(|| panic!("step {step_name:?} carries no `run: |` block"))
        .1;
    let indent = body.len() - body.trim_start_matches(' ').len();
    let mut out = String::new();
    for line in body.lines() {
        if !line.trim().is_empty() && line.len() - line.trim_start_matches(' ').len() < indent {
            break; // dedented out of the scalar
        }
        out.push_str(line.get(indent..).unwrap_or(""));
        out.push('\n');
    }
    out
}

/// Extract the gate's polling script out of the workflow so the test executes
/// the shipped text.
fn gate_wait_script() -> String {
    release_step_script("Wait for a green ci run on the tagged commit")
}

/// Run the real gate script against a stubbed `gh`. `sleep` is stubbed too, so
/// the 30s poll interval costs nothing and the real control flow is exercised.
///
/// `responses` is one line per invocation: `ok:<json>` or `fail:<message>`.
/// The last line repeats once exhausted.
fn run_gate(responses: &[&str]) -> (bool, String) {
    let dir = std::env::temp_dir().join(format!(
        "gate-{}-{}",
        std::process::id(),
        responses.join("|").len()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    // The trailing newline is load-bearing: the stub counts lines with `wc -l`,
    // which counts newlines, so a single-response scenario would otherwise report
    // 0 lines and the stub would exit 0, simulating a successful empty `gh` call.
    std::fs::write(dir.join("responses"), format!("{}\n", responses.join("\n"))).unwrap();

    // Stateful stub: line N of `responses` answers invocation N.
    std::fs::write(
        dir.join("gh"),
        "#!/usr/bin/env bash\n\
         d=$(dirname \"$0\")\n\
         n=$(cat \"$d/count\" 2>/dev/null || echo 0); n=$((n+1)); echo $n > \"$d/count\"\n\
         total=$(wc -l < \"$d/responses\"); [ \"$n\" -gt \"$total\" ] && n=$total\n\
         line=$(sed -n \"${n}p\" \"$d/responses\")\n\
         case \"$line\" in\n\
           ok:*)   printf '%s' \"${line#ok:}\"; exit 0 ;;\n\
           fail:*) printf '%s' \"${line#fail:}\" >&2; exit 1 ;;\n\
         esac\n",
    )
    .unwrap();
    // Stub sleep: the poll interval is not the behaviour under test.
    std::fs::write(dir.join("sleep"), "#!/usr/bin/env bash\nexit 0\n").unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        for f in ["gh", "sleep"] {
            std::fs::set_permissions(dir.join(f), std::fs::Permissions::from_mode(0o755)).unwrap();
        }
    }

    let path = format!("{}:{}", dir.display(), std::env::var("PATH").unwrap());
    let out = std::process::Command::new("bash")
        .arg("-c")
        .arg(gate_wait_script())
        .env("PATH", path)
        .env("GITHUB_SHA", "5a97e2dda1a779f3af9b6c7c8888abf57050753a")
        .output()
        .unwrap();
    let mut text = String::from_utf8_lossy(&out.stdout).to_string();
    text.push_str(&String::from_utf8_lossy(&out.stderr));
    let _ = std::fs::remove_dir_all(&dir);
    (out.status.success(), text)
}

/// An API error and a red ci must never take the same branch, while ci still
/// running and an absent run keep waiting.
#[test]
fn the_gate_tells_cannot_see_ci_apart_from_ci_is_not_green() {
    let green = r#"[{"status":"completed","conclusion":"success"}]"#;
    let running = r#"[{"status":"in_progress","conclusion":null}]"#;

    // A hard API failure is fatal, immediate, and names the real cause.
    let (ok, log) = run_gate(&["fail:HTTP 403: Resource not accessible by integration"]);
    assert!(!ok, "a 403 from `gh run list` must fail the gate");
    assert!(
        log.contains("permissions") && log.contains("NOT a red ci"),
        "a 403 must be reported as a permissions failure, not as a red or missing ci. \
         The old gate said \"no successful ci run appeared\" — a false statement that sends \
         someone to look at a ci that was green the whole time. Got:\n{log}"
    );
    assert!(
        !log.contains("waiting, 2/40"),
        "an API error must fail FAST — no amount of waiting fixes a 403. Got:\n{log}"
    );

    // ci still running is not an error: it waits and then succeeds when ci goes
    // green.
    let (ok, log) = run_gate(&[
        &format!("ok:{running}"),
        &format!("ok:{running}"),
        &format!("ok:{green}"),
    ]);
    assert!(
        ok,
        "a ci run that is still in progress must be WAITED ON, not refused — ci fires \
         concurrently with the release, so this is the normal path. Got:\n{log}"
    );
    assert!(
        log.contains("pending") && log.contains("ci is green"),
        "the gate must report pending while waiting, then confirm green. Got:\n{log}"
    );

    // No ci run yet (empty array) is also a wait, not a refusal.
    let (ok, log) = run_gate(&["ok:[]", "ok:[]", &format!("ok:{green}")]);
    assert!(
        ok,
        "an absent ci run must be waited on: the release workflow can start before ci has \
         registered its run. Got:\n{log}"
    );
    assert!(
        log.contains("absent"),
        "an absent run must say so. Got:\n{log}"
    );

    // A genuinely red ci still refuses, immediately.
    let (ok, log) = run_gate(&[r#"ok:[{"status":"completed","conclusion":"failure"}]"#]);
    assert!(!ok, "a red ci must refuse the release");
    assert!(
        log.contains("refusing to release"),
        "a red ci must say it is refusing. Got:\n{log}"
    );

    // Green on the first look is the fast path.
    let (ok, log) = run_gate(&[&format!("ok:{green}")]);
    assert!(ok && log.contains("ci is green"), "green must pass: {log}");

    // A fresh run on the same SHA while an earlier one was already green: the
    // green one counts at once.
    let (ok, log) = run_gate(&[
        r#"ok:[{"status":"in_progress","conclusion":null},{"status":"completed","conclusion":"success"}]"#,
    ]);
    assert!(
        ok && log.contains("ci is green"),
        "an earlier green run counts: {log}"
    );
    assert!(!log.contains("pending"), "{log}");
    // …but without a green run, a red newest run still refuses.
    let (ok, log) = run_gate(&[
        r#"ok:[{"status":"completed","conclusion":"failure"},{"status":"in_progress","conclusion":null}]"#,
    ]);
    assert!(!ok && log.contains("refusing to release"), "{log}");
}

/// The wait covers ci's slowest job (~60 min) with queue time on top.
#[test]
fn the_gate_waits_long_enough_for_the_slowest_ci_job() {
    let script = gate_wait_script();
    assert!(script.contains("for i in $(seq 1 240); do"), "{script}");
    assert!(script.contains("sleep 30"));
}

/// `skill-surface-guard.sh` must find whatever binary name `release.yml` puts in
/// each tarball, including the distinct read-only name.
#[test]
fn the_skill_guard_can_open_both_artifacts_it_is_pointed_at() {
    let root = repo_root();
    let wf = std::fs::read_to_string(root.join(".github/workflows/release.yml")).unwrap();
    let guard = std::fs::read_to_string(root.join("scripts/skill-surface-guard.sh")).unwrap();

    // Every binary name the release packages into a tarball.
    let mut packaged: Vec<String> = Vec::new();
    for line in wf.lines() {
        let t = line.trim();
        let Some(rest) = t.strip_prefix("tar -cJf ") else {
            continue;
        };
        // `tar -cJf "<dest>" bin1 bin2 share` — the members follow the dest.
        let members = rest.split_once("\" ").map_or("", |(_, m)| m);
        for m in members.split_whitespace() {
            if m.starts_with("orbit-mcp") {
                packaged.push(m.to_string());
            }
        }
    }
    assert!(
        packaged.iter().any(|p| p == "orbit-mcp"),
        "release.yml no longer packages a `orbit-mcp` — this test's parse is stale"
    );
    assert!(
        packaged.iter().any(|p| p == "orbit-mcp-readonly"),
        "release.yml no longer packages `orbit-mcp-readonly` — AM2 required the read-only \
         artifact to keep a DISTINCT name so the variant is visible in `tar -tf`"
    );

    for name in &packaged {
        assert!(
            guard.contains(&format!("$ROOT/{name}")),
            "release.yml packages `{name}`, but skill-surface-guard.sh never looks for that \
             name — it exits 2 with \"no orbit-mcp binary under …\" and the shipped skills \
             for that variant go unchecked. Packaged: {packaged:?}"
        );
    }
}

// ── The tap sync, for stable and prerelease tags ────────────────────────────
//
// `release.yml` fires on `tags: ["v*"]`, and the tap-sync step commits the
// rewritten formulas into the public tap's default branch, which is the file
// `brew install` and `brew upgrade` read. These tests run the shipped step text
// against stubbed `gh` and `git` rather than asserting on the presence of a guard
// string.

struct TapSyncRun {
    ok: bool,
    log: String,
    /// What the step wrote to `$GITHUB_STEP_SUMMARY`.
    summary: String,
    /// `packaging/homebrew/orbit-mcp.rb` as it stands AFTER the step ran.
    formula: String,
    /// `packaging/homebrew/orbit-mcp-readonly.rb` as it stands AFTER the step ran.
    formula_readonly: String,
    /// One line per stubbed `gh`/`git` invocation, in order.
    calls: String,
}

/// Execute the real "Sync the Homebrew tap" step against a throwaway copy of
/// `packaging/homebrew/` with `gh` and `git` stubbed, and report what it did.
///
/// Nothing here touches the checkout, the network, or `/tmp/tap`: the step
/// clones to `$TAP_CLONE_DIR`, which CI never sets.
fn run_tap_sync(tag: &str, case: &str) -> TapSyncRun {
    let root = repo_root();
    let script = release_step_script("Sync the Homebrew tap");
    // If the extraction ever returns the wrong (or an empty) block, every test
    // below would pass by observing nothing.
    assert!(
        script.contains("sync-tap.sh") && script.contains("git push"),
        "the extracted tap-sync step does not look like the tap-sync step — the tests below \
         would be measuring nothing:\n{script}"
    );

    let dir = std::env::temp_dir().join(format!("tapsync-{}-{case}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let work = dir.join("repo");
    let bin = dir.join("bin");
    std::fs::create_dir_all(work.join("packaging/homebrew")).unwrap();
    std::fs::create_dir_all(&bin).unwrap();
    // Every file the step copies must exist in the fake repo, or the step fails
    // on a missing source rather than on the behaviour under test; this proves
    // the harness executes the copy rather than pattern-matching it.
    for f in [
        "sync-tap.sh",
        "orbit-mcp.rb",
        "orbit-mcp-readonly.rb",
        "TAP-README.md",
    ] {
        std::fs::copy(
            root.join("packaging/homebrew").join(f),
            work.join("packaging/homebrew").join(f),
        )
        .unwrap();
    }
    // The step's formula-url check is a script of its own.
    std::fs::create_dir_all(work.join("scripts")).unwrap();
    std::fs::copy(
        root.join("scripts/check-formula-urls.sh"),
        work.join("scripts/check-formula-urls.sh"),
    )
    .unwrap();
    // Start the formulas on the wrong host, so the sync's url-host rewrite is
    // exercised.
    for f in ["orbit-mcp.rb", "orbit-mcp-readonly.rb"] {
        let path = work.join("packaging/homebrew").join(f);
        let body = std::fs::read_to_string(&path).unwrap();
        let stale = body.replace(
            "github.com/dialecticch/homebrew-orbit/releases/download/",
            &format!("github.com/{CANONICAL_SLUG}/releases/download/"),
        );
        assert_ne!(stale, body, "{f}: no release url to make stale");
        std::fs::write(&path, stale).unwrap();
    }

    // `gh release download` is the only call whose OUTPUT the step consumes:
    // sync-tap.sh reads checksums by exact asset name out of SHA256SUMS and
    // refuses to write a formula without one.
    std::fs::write(
        bin.join("gh"),
        r#"#!/usr/bin/env bash
d="$(dirname "$0")"
printf 'gh %s\n' "$*" >> "$d/calls"
if [ "${1:-}" = "release" ] && [ "${2:-}" = "download" ]; then
  out=.
  while [ $# -gt 0 ]; do
    [ "$1" = "--dir" ] && out="$2"
    shift
  done
  mkdir -p "$out"
  {
    printf '%s  %s\n' 1111111111111111111111111111111111111111111111111111111111111111 orbit-mcp-aarch64-apple-darwin.tar.xz
    printf '%s  %s\n' 2222222222222222222222222222222222222222222222222222222222222222 orbit-mcp-readonly-aarch64-apple-darwin.tar.xz
  } > "$out/SHA256SUMS"
fi
exit 0
"#,
    )
    .unwrap();
    // `git diff --cached --quiet` exits 1 for "there are staged changes", so
    // the step takes its commit+push branch — the branch that must not be
    // reachable under a prerelease tag.
    std::fs::write(
        bin.join("git"),
        r#"#!/usr/bin/env bash
d="$(dirname "$0")"
printf 'git %s\n' "$*" >> "$d/calls"
case "${1:-}" in
  clone)
    for a in "$@"; do dst="$a"; done
    mkdir -p "$dst"
    ;;
  diff)
    exit 1
    ;;
esac
exit 0
"#,
    )
    .unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        for f in ["gh", "git"] {
            std::fs::set_permissions(bin.join(f), std::fs::Permissions::from_mode(0o755)).unwrap();
        }
    }

    let summary_path = dir.join("step-summary.md");
    let out = std::process::Command::new("bash")
        .arg("-c")
        .arg(&script)
        .current_dir(&work)
        .env(
            "PATH",
            format!("{}:{}", bin.display(), std::env::var("PATH").unwrap()),
        )
        .env("GITHUB_REF_NAME", tag)
        .env("GITHUB_SHA", "5a97e2dda1a779f3af9b6c7c8888abf57050753a")
        .env("GITHUB_STEP_SUMMARY", &summary_path)
        .env("DIST_REPO_TOKEN", "stub-token-not-a-secret")
        .env("DIST_REPO", "dialecticch/homebrew-orbit")
        .env("TAP_CLONE_DIR", dir.join("tap"))
        .output()
        .unwrap();

    let mut log = String::from_utf8_lossy(&out.stdout).to_string();
    log.push_str(&String::from_utf8_lossy(&out.stderr));
    let run = TapSyncRun {
        ok: out.status.success(),
        log,
        summary: std::fs::read_to_string(&summary_path).unwrap_or_default(),
        formula: std::fs::read_to_string(work.join("packaging/homebrew/orbit-mcp.rb")).unwrap(),
        formula_readonly: std::fs::read_to_string(
            work.join("packaging/homebrew/orbit-mcp-readonly.rb"),
        )
        .unwrap(),
        calls: std::fs::read_to_string(bin.join("calls")).unwrap_or_default(),
    };
    let _ = std::fs::remove_dir_all(&dir);
    run
}

/// Under an rc tag the tap does not move. The formulas are still rendered from
/// the rc's own SHA256SUMS and url-checked, but nothing is uploaded, cloned or
/// pushed.
#[test]
fn a_prerelease_tag_does_not_move_the_tap() {
    let run = run_tap_sync("v0.1.0-rc.1", "prerelease");
    assert!(
        run.ok,
        "a prerelease must pass its dry render. Log:\n{}",
        run.log
    );
    assert!(
        run.calls.contains("gh release download v0.1.0-rc.1"),
        "the rc's checksums were not read, so nothing was rendered:\n{}",
        run.calls
    );
    assert!(
        formula_version(&run.formula).as_deref() == Some("0.1.0-rc.1")
            && run.formula.contains(
                "github.com/dialecticch/homebrew-orbit/releases/download/v0.1.0-rc.1/orbit-mcp-aarch64-apple-darwin.tar.xz"
            ),
        "the dry render did not write the rc version and the public-repo url:\n{}",
        run.formula
    );
    assert!(
        formula_version(&run.formula_readonly).as_deref() == Some("0.1.0-rc.1"),
        "the read-only formula was not rendered for the rc"
    );
    // Each formula carries its own asset's exact checksum (stub: 1..1 / 2..2).
    assert!(
        run.formula
            .contains(&format!("sha256 \"{}\"", "1".repeat(64)))
            && run
                .formula_readonly
                .contains(&format!("sha256 \"{}\"", "2".repeat(64))),
        "an rc render must fill each formula with its own asset's checksum"
    );
    for forbidden in ["gh release upload", "git clone", "git commit", "git push"] {
        assert!(
            !run.calls.contains(forbidden),
            "a prerelease reached `{forbidden}` — the tap would move:\n{}",
            run.calls
        );
    }
    let lower = run.summary.to_lowercase();
    assert!(
        run.summary.contains("v0.1.0-rc.1") && lower.contains("not moved"),
        "{}",
        run.summary
    );
    assert!(
        lower.contains("release page"),
        "say where rc testers go:\n{}",
        run.summary
    );

    let stable = run_tap_sync("v0.9.9", "prerelease-control");
    assert!(
        stable.ok && stable.calls.contains("git push"),
        "stable still publishes"
    );
    assert!(!stable.summary.to_lowercase().contains("prerelease"));
}

/// The auto-sync exists because manual syncing let the tap go stale; gating it
/// must not quietly restore that.
#[test]
fn a_stable_tag_still_syncs_the_tap() {
    let run = run_tap_sync("v0.9.9", "stable");

    assert!(run.ok, "a stable tag must sync the tap. Log:\n{}", run.log);
    assert!(
        formula_version(&run.formula).as_deref() == Some("0.9.9"),
        "a stable tag did not rewrite the formula to its own version. Formula:\n{}\nLog:\n{}",
        run.formula
            .lines()
            .filter(|l| l.contains("version") || l.contains("sha256"))
            .collect::<Vec<_>>()
            .join("\n"),
        run.log
    );
    assert!(
        !run.formula.contains(&"0".repeat(64)),
        "the placeholder checksum survived a stable sync"
    );
    for required in ["git add Formula", "git commit", "git push"] {
        assert!(
            run.calls.contains(required),
            "a stable tag never reached `{required}` — `brew tap` reads Formula/ from the tap's \
             default branch, so a sync that does not commit changes nothing. Calls made:\n{}",
            run.calls
        );
    }
}

/// No shipped skill may call the read-only build the product's default: the
/// read-write build is the default, and SKILL.md is what the agent persona
/// actually reads. This asserts the claim, not a particular install line (a
/// reporting-only skill may recommend the read-only build for itself).
#[test]
fn no_shipped_skill_calls_the_read_only_build_the_safe_default() {
    let root = repo_root();
    let mut offenders = Vec::new();
    let skills = root.join("skills");
    let mut stack = vec![skills.clone()];
    while let Some(dir) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for e in entries.flatten() {
            let p = e.path();
            if p.is_dir() {
                stack.push(p);
                continue;
            }
            if p.extension().is_some_and(|x| x == "md") {
                let body = std::fs::read_to_string(&p).unwrap_or_default();
                for (n, line) in body.lines().enumerate() {
                    let l = line.to_lowercase();
                    // The defect shape: "safe default" asserted on the same
                    // line as the read-only build.
                    if l.contains("safe default")
                        && (l.contains("read-only") || l.contains("readonly"))
                    {
                        offenders.push(format!(
                            "{}:{}: {}",
                            p.strip_prefix(&root).unwrap_or(&p).display(),
                            n + 1,
                            line.trim()
                        ));
                    }
                }
            }
        }
    }
    assert!(
        offenders.is_empty(),
        "a shipped skill calls the read-only build the \"safe default\", contradicting Ale's D4 \
         ruling and README.md. Read-write is THE DEFAULT; read-only is a narrower case \
         (dashboards, CI consumers, appliances that must not hold keys). A reporting skill may \
         still RECOMMEND read-only for itself — it may not call it the product's default:\n{}",
        offenders.join("\n")
    );
}

// ─────────────────────── the public tap README ───────────────────────
//
// The tap's public README is kept in this repo and copied to the tap by the
// release, so it cannot go stale. These tests guard that mechanism.

fn tap_readme() -> String {
    let p = repo_root().join("packaging/homebrew/TAP-README.md");
    std::fs::read_to_string(&p).unwrap_or_else(|e| panic!("read {}: {e}", p.display()))
}

/// A README under version control that the release does not copy is a file
/// nobody ships. Asserts the copy and the stage separately: `git add Formula`
/// stages only that directory, so a README copied to the tap root would be left
/// uncommitted.
#[test]
fn the_public_readme_is_synced_to_the_tap() {
    let workflow = std::fs::read_to_string(repo_root().join(".github/workflows/release.yml"))
        .expect("release.yml");
    assert!(
        workflow.contains("cp packaging/homebrew/TAP-README.md"),
        "packaging/homebrew/TAP-README.md exists but the tap-sync step does not copy it — it \
         would sit in this repo while testers keep reading the hand-maintained one"
    );
    assert!(
        workflow.contains(r#""$TAP/README.md""#),
        "the README must land at the tap ROOT, which is where GitHub renders it"
    );
    assert!(
        workflow.contains("git add Formula README.md"),
        "the README must be STAGED as well as copied — `git add Formula` covers only that \
         directory, so the copy would never be committed and the sync would report success \
         having shipped nothing"
    );
    // The `sync-tap.sh` instructions a human follows must not drift from what
    // the workflow does — that divergence is how the tap went stale before.
    let sync = std::fs::read_to_string(repo_root().join("packaging/homebrew/sync-tap.sh"))
        .expect("sync-tap.sh");
    assert!(
        sync.contains("TAP-README.md"),
        "the manual publish instructions must copy it too, or a hand-run sync silently reverts \
         the README to whatever the tap already had"
    );
}

/// Derived from the FORMULA, never asserted as a literal: a repo rename must
/// fail this test rather than silently re-break the install line.
///
/// The published README once said `brew tap MakinaHQ/makinax` + `brew install
/// makinax-mcp`. The tap repo was `homebrew-makinax-mcp`, so the tap name was
/// `makinahq/makinax-mcp`; `MakinaHQ/makinax` resolved only through GitHub's
/// rename redirect and tapped under a name that then broke `brew trust`.
#[test]
fn the_readme_install_line_matches_the_formula_tap_name() {
    let formula = std::fs::read_to_string(repo_root().join("packaging/homebrew/orbit-mcp.rb"))
        .expect("orbit-mcp.rb");
    // `homepage "https://github.com/<org>/homebrew-<tap>"` → `<org>/<tap>`,
    // lower-cased, which is exactly how brew names a tap.
    let slug = formula
        .lines()
        .find_map(|l| l.trim().strip_prefix("homepage \""))
        .and_then(|l| l.strip_suffix('"'))
        .and_then(|u| u.rsplit_once("github.com/").map(|(_, s)| s.to_string()))
        .expect("the formula must declare a homepage naming the tap repo");
    let (org, repo) = slug.split_once('/').expect("org/repo");
    let tap = format!(
        "{}/{}",
        org.to_ascii_lowercase(),
        repo.trim_start_matches("homebrew-")
    );

    let readme = tap_readme();
    assert!(
        readme.contains(&format!("brew install {tap}/orbit-mcp")),
        "the install line must name the tap the formula declares (`{tap}`): a tap name that \
         resolves only through a rename redirect breaks `brew trust`"
    );
    assert!(
        !readme.contains("brew tap "),
        "a separate `brew tap` step invites the wrong tap name; the fully-qualified `brew \
         install <tap>/<formula>` taps and installs in one step"
    );
}

/// Checked against the real command surface, not help prose: every
/// `orbit-mcp <word>` the README tells someone to type must be a command the
/// binary dispatches, and the first step is `orbit-mcp onboard`.
#[test]
fn the_readme_names_no_command_the_binary_does_not_dispatch() {
    use orbit_mcp::host_ops::SUBCOMMANDS_WITH_HELP;
    let readme = tap_readme();
    // Every `orbit-mcp <word>` the README tells someone to type.
    let mut cited: Vec<String> = Vec::new();
    for (i, _) in readme.match_indices("orbit-mcp ") {
        let rest = &readme[i + "orbit-mcp ".len()..];
        let word: String = rest
            .chars()
            .take_while(|c| c.is_ascii_alphanumeric() || *c == '-')
            .collect();
        if !word.is_empty() && !word.starts_with('-') {
            cited.push(word);
        }
    }
    assert!(
        !cited.is_empty(),
        "non-vacuity: the README must actually tell a tester what to run"
    );
    let unknown: Vec<&String> = cited
        .iter()
        .filter(|c| !SUBCOMMANDS_WITH_HELP.contains(&c.as_str()))
        .collect();
    assert!(
        unknown.is_empty(),
        "the README cites {unknown:?}, which the binary does not dispatch — the known set is \
         {SUBCOMMANDS_WITH_HELP:?}"
    );
    // And the first thing it points at is the one that walks the flow.
    assert!(
        cited.first().map(String::as_str) == Some("onboard"),
        "the first command a tester meets must be `orbit-mcp onboard`, not a lower-level one: \
         {cited:?}"
    );
}

/// A README states what the product is and how to use it, never project status.
/// This is not a keyword blacklist: it checks the mechanical shape status text
/// takes, a citation of a versioned project document and a pinned version in an
/// example, both of which go stale.
#[test]
fn the_readme_makes_no_claim_about_project_status() {
    let readme = tap_readme();
    // A versioned project document cited from a README goes stale the moment
    // the version moves, and cannot be kept current by anything here.
    assert!(
        !readme.contains("RELEASE-") && !readme.contains("-scope.md"),
        "the README cites a versioned project document; that citation is stale on the next \
         release by construction"
    );
    // A concrete version anywhere in the prose reads as the current one.
    let versionish: Vec<&str> = readme
        .split_whitespace()
        .filter(|w| {
            let w = w.trim_matches(|c: char| !c.is_ascii_alphanumeric() && c != '.');
            w.starts_with('v')
                && w.len() > 2
                && w[1..].starts_with(|c: char| c.is_ascii_digit())
                && w.contains('.')
        })
        .collect();
    assert!(
        versionish.is_empty(),
        "the README pins {versionish:?}; a version in an example reads as the current one, and \
         nothing syncs it (the published copy said `self-update --tag v0.5.0` at 0.6.3+). Use a \
         placeholder like vX.Y.Z"
    );
}

// ───────── a platform we cannot serve must be refused, not served ────

/// The formula must load everywhere and refuse only at install time on a
/// platform it cannot serve (Linux, Intel): `url`/`sha256` stay outside
/// `if OS.mac? && Hardware::CPU.arm?`, so the refusal must sit inside
/// `def install`, not at class level.
#[test]
fn an_unsupported_platform_is_refused_at_install_time_not_load_time() {
    for formula in ["orbit-mcp.rb", "orbit-mcp-readonly.rb"] {
        let body =
            std::fs::read_to_string(repo_root().join("packaging/homebrew").join(formula)).unwrap();

        // Ignore comments: the long note explaining the refusal necessarily
        // quotes the very condition this test locates.
        let code: String = body
            .lines()
            .filter(|l| !l.trim_start().starts_with('#'))
            .collect::<Vec<_>>()
            .join("\n");

        // The condition is held in a local (strict audit forbids `unless` with
        // `&&`), so the guard is the `unless` on it.
        assert!(
            code.contains("supported = OS.mac? && Hardware::CPU.arm?"),
            "{formula}: the platform condition changed"
        );
        let guard = code
            .find("unless supported")
            .unwrap_or_else(|| panic!("{formula}: no platform guard — `brew install` on Linux or Intel installs a darwin-arm binary that cannot run"));
        let install = code
            .find("def install")
            .unwrap_or_else(|| panic!("{formula}: no install block"));
        assert!(
            guard > install,
            "{formula}: the platform guard is OUTSIDE `def install`. A class-level condition is \
             evaluated when the formula LOADS, which is exactly what once broke `brew tap` — \
             a formula must load everywhere and install only where it works"
        );
        assert!(
            code[guard..].contains("odie"),
            "{formula}: the guard must ABORT the install (`odie`), not merely branch around it"
        );

        // The refusal may narrow what gets installed, never what gets declared.
        let (url, sha) = declares_unconditional_url(&body);
        assert!(
            url && sha,
            "{formula}: adding the platform guard pushed url/sha256 back inside a conditional — \
             that restores the outage the guard was added to fix"
        );

        // The refusal must say something the reader can act on.
        let msg_start = code[guard..].find("odie").unwrap() + guard;
        let msg = &code[msg_start..];
        for expected in ["x86_64-unknown-linux-gnu", "glibc 2.39", "releases"] {
            assert!(
                msg.contains(expected),
                "{formula}: the refusal must tell the reader what to do instead — missing \
                 `{expected}`. A refusal with no alternative is the same dead end as a broken \
                 install, minus the broken binary"
            );
        }
    }
}

/// An rc's notes route users through Homebrew and say it is a prerelease.
///
/// The tap sync runs for prerelease tags too (release.yml), so on an rc
/// `brew install dialecticch/orbit/orbit-mcp` resolves to that rc; the notes must
/// carry the brew route for every tag. Generated by running the workflow's own
/// note-writing shell; the only edit to the extracted block is the output path.
fn generate_dist_notes(ref_name: &str) -> String {
    let wf = std::fs::read_to_string(repo_root().join(".github/workflows/release.yml")).unwrap();
    // The note-writing block: from the PRERELEASE predicate that precedes the
    // heredoc, through the dedent that finishes the file.
    let start = wf
        .find("PRERELEASE=\"\"\n          [[ \"$GITHUB_REF_NAME\" == *-* ]] && PRERELEASE=\"--prerelease\"\n          # The dist repo")
        .expect("the notes block's PRERELEASE predicate moved");
    let end_marker = "/tmp/dist-notes.md\n";
    let end = wf[start..]
        .rfind(end_marker)
        .map(|i| start + i + end_marker.len())
        .expect("the notes block's dedent line moved");
    let block: String = wf[start..end]
        .lines()
        .map(|l| l.strip_prefix("          ").unwrap_or(l))
        .collect::<Vec<_>>()
        .join("\n");

    let dir = tempfile::tempdir().expect("tempdir");
    let out = dir.path().join("dist-notes.md");
    let script = block.replace("/tmp/dist-notes.md", &out.display().to_string());
    // Positive control on the extraction: a block that lost its heredoc would
    // produce an empty file and every assertion below would be vacuous.
    assert!(
        script.contains("<<NOTES") && script.contains("brew tap"),
        "the extracted block is not the note writer: {script}"
    );

    let sh = dir.path().join("notes.sh");
    std::fs::write(&sh, format!("set -euo pipefail\n{script}\n")).unwrap();
    let st = std::process::Command::new("bash")
        .arg(&sh)
        .env("GITHUB_REF_NAME", ref_name)
        .env("GITHUB_SHA", "0000000000000000000000000000000000000000")
        .status()
        .expect("run the extracted notes block");
    assert!(st.success(), "the notes block failed for {ref_name}");
    let notes = std::fs::read_to_string(&out).expect("notes file");
    // The block, not the word: `macOS` appears three times, so a `contains`
    // survives the heading being renamed and the block vanishing.
    assert!(
        notes.lines().any(|l| l.trim() == "macOS:"),
        "the generated notes have no macOS block, so the assertions below say nothing: {notes}"
    );
    println!(
        "--- notes for {ref_name} ({} bytes) ---\n{notes}",
        notes.len()
    );
    notes
}

#[test]
fn a_prerelease_is_downloaded_from_its_page_and_never_brew_installed() {
    let install = "brew install dialecticch/orbit/orbit-mcp";
    let brew_lines = |notes: &str| -> Vec<String> {
        notes
            .lines()
            .map(str::trim)
            .filter(|l| l.starts_with("brew "))
            .map(String::from)
            .collect()
    };
    let rc = generate_dist_notes("v0.1.0-rc.1");
    assert!(rc.contains("PRERELEASE"), "{rc}");
    assert!(
        !brew_lines(&rc).iter().any(|l| l == install),
        "brew would install STABLE, not this rc:\n{rc}"
    );
    assert!(
        rc.contains(
            "https://github.com/dialecticch/homebrew-orbit/releases/download/v0.1.0-rc.1/orbit-mcp-aarch64-apple-darwin.tar.xz"
        ),
        "{rc}"
    );
    assert!(
        rc.contains("claude mcp add --scope user orbit -- ~/orbit-rc/orbit-mcp"),
        "{rc}"
    );

    let stable = generate_dist_notes("v0.1.0");
    assert!(brew_lines(&stable).iter().any(|l| l == install), "{stable}");
    assert!(
        !stable.contains("PRERELEASE") && !stable.contains("orbit-rc"),
        "{stable}"
    );
}

// ───────────── nightly: makinax `main`, whichever form the pin takes ─────────
//
// nightly.yml runs Orbit against makinax `main` by rewriting the two
// makinax-mcp pins in a temporary copy. The pins are `rev = "<sha>"` or
// `tag = "v…"`; the rewrite must handle both. These run the shipped script.

const PIN_MARKER: &str = "makinax-mcp.git\", ";

/// `manifest` with the pin fragment of every makinax-mcp dependency replaced
/// by `pins[i]` (in order of appearance).
fn with_pins(manifest: &str, pins: &[&str]) -> String {
    let mut i = 0;
    let mut out = String::new();
    for line in manifest.split_inclusive('\n') {
        match line.find(PIN_MARKER) {
            Some(at) => {
                let head = &line[..at + PIN_MARKER.len()];
                let rest = &line[at + PIN_MARKER.len()..];
                // `rev = "…"` / `tag = "…"` / `branch = "…"`: up to the
                // fragment's closing quote.
                let open = rest.find('"').expect("a quoted pin value");
                let close = open + 1 + rest[open + 1..].find('"').expect("a closing quote");
                out.push_str(head);
                out.push_str(pins[i]);
                out.push_str(&rest[close + 1..]);
                i += 1;
            }
            None => out.push_str(line),
        }
    }
    assert_eq!(i, pins.len(), "expected {} makinax-mcp lines", pins.len());
    out
}

/// Run `scripts/makinax-on-main.sh` on a copy of `manifest`; return whether it
/// succeeded, its output and the manifest it left.
fn run_makinax_on_main(manifest: &str) -> (bool, String, String) {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("Cargo.toml");
    std::fs::write(&path, manifest).unwrap();
    let out = std::process::Command::new("bash")
        .arg(repo_root().join("scripts/makinax-on-main.sh"))
        .arg(&path)
        .output()
        .expect("run makinax-on-main.sh");
    let mut log = String::from_utf8_lossy(&out.stdout).to_string();
    log.push_str(&String::from_utf8_lossy(&out.stderr));
    (
        out.status.success(),
        log,
        std::fs::read_to_string(&path).unwrap(),
    )
}

/// The committed Cargo.toml (`git show HEAD:Cargo.toml`), never the working copy:
/// the makinax-main nightly rewrites the working copy's pins to `branch = "main"`
/// before it runs this suite.
fn committed_manifest() -> String {
    let out = std::process::Command::new("git")
        .arg("-C")
        .arg(repo_root())
        .args(["show", "HEAD:Cargo.toml"])
        .output()
        .expect("run git show HEAD:Cargo.toml");
    assert!(
        out.status.success(),
        "could not read the committed Cargo.toml: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout).expect("Cargo.toml is UTF-8")
}

/// What the nightly does to the working copy: both pins on `main`. The pin
/// tests below must still pass on that tree, because they run inside it.
#[test]
fn the_pin_tests_read_the_committed_manifest_not_the_rewritten_working_copy() {
    let committed = committed_manifest();
    let (ok, log, rewritten) = run_makinax_on_main(&committed);
    assert!(
        ok,
        "the committed manifest does not carry the two pins:\n{log}"
    );
    // The working copy in the nightly looks like `rewritten`; the tests still
    // need the pinned form, which only the commit has.
    assert_eq!(rewritten.matches("branch = \"main\"").count(), 2);
    assert_eq!(committed.matches(PIN_MARKER).count(), 2);
    let (ok_again, log_again, _) = run_makinax_on_main(&rewritten);
    assert!(
        !ok_again && log_again.contains("found 0"),
        "a working copy already on main has no pins left to rewrite:\n{log_again}"
    );
}

#[test]
fn the_nightly_repoints_either_pin_form_at_main() {
    let real = committed_manifest();
    let sha = r#"rev = "3eace6cf3ff64b8fa55c02ec28d9a7e3cc852f0c""#;
    let cases: &[(&str, String)] = &[
        ("the committed manifest", real.clone()),
        ("commit pins", with_pins(&real, &[sha, sha])),
        (
            "release-tag pins",
            with_pins(&real, &[r#"tag = "v0.8.0""#, r#"tag = "v0.8.0""#]),
        ),
        (
            "prerelease-tag pins",
            with_pins(&real, &[r#"tag = "v0.9.0-rc.1""#, r#"tag = "v0.9.0-rc.1""#]),
        ),
        ("one of each", with_pins(&real, &[sha, r#"tag = "v0.8.0""#])),
    ];
    let main = with_pins(&real, &[r#"branch = "main""#, r#"branch = "main""#]);
    for (what, manifest) in cases {
        let (ok, log, after) = run_makinax_on_main(manifest);
        assert!(ok, "{what}: the rewrite refused:\n{log}");
        // Exactly the pin fragments move; every other byte stays.
        assert_eq!(
            after, main,
            "{what}: the rewritten manifest is not the input with both pins on `main`:\n{log}"
        );
    }
}

#[test]
fn the_nightly_refuses_anything_but_exactly_two_pins() {
    let real = committed_manifest();
    let sha = r#"rev = "3eace6cf3ff64b8fa55c02ec28d9a7e3cc852f0c""#;
    let cases: &[(&str, String)] = &[
        // Half-pinned: the nightly would test one crate at the pin.
        ("one pin", with_pins(&real, &[sha, r#"branch = "main""#])),
        // Not a release tag shape: `v` is how makinax tags.
        (
            "a tag without its v",
            with_pins(&real, &[r#"tag = "0.8.0""#, r#"tag = "0.8.0""#]),
        ),
        // A short sha is not what Cargo.toml pins.
        (
            "a short sha",
            with_pins(&real, &[r#"rev = "3eace6c""#, r#"rev = "3eace6c""#]),
        ),
    ];
    for (what, manifest) in cases {
        let (ok, log, after) = run_makinax_on_main(manifest);
        assert!(!ok, "{what}: the rewrite accepted it:\n{after}");
        assert!(
            log.contains("expected the two pinned makinax-mcp dependencies"),
            "{what}: the refusal does not say what it expected:\n{log}"
        );
        assert_eq!(&after, manifest, "{what}: a refusal changed the manifest");
    }
}

/// The workflow runs the script this file tests, and updates the packages the
/// lockfile actually names.
#[test]
fn the_nightly_runs_the_tested_rewrite_on_the_locked_packages() {
    let wf = std::fs::read_to_string(repo_root().join(".github/workflows/nightly.yml")).unwrap();
    assert!(
        wf.contains("./scripts/makinax-on-main.sh Cargo.toml"),
        "nightly.yml no longer calls scripts/makinax-on-main.sh, so the tests above say \
         nothing about what the nightly does"
    );
    assert!(
        !wf.contains("perl "),
        "nightly.yml rewrites the pins inline again; keep it in the tested script"
    );
    let lock = std::fs::read_to_string(repo_root().join("Cargo.lock")).unwrap();
    let update = wf
        .lines()
        .map(str::trim)
        .find(|l| l.starts_with("cargo update"))
        .expect("nightly.yml runs `cargo update`");
    let packages: Vec<&str> = update
        .split_whitespace()
        .collect::<Vec<_>>()
        .windows(2)
        .filter(|w| w[0] == "-p")
        .map(|w| w[1])
        .collect();
    assert_eq!(packages, ["makinax", "makinax-mcp"], "{update}");
    for p in packages {
        assert!(
            lock.contains(&format!("name = \"{p}\"\n")),
            "nightly.yml updates `{p}`, which Cargo.lock does not name: `cargo update -p` fails"
        );
    }
}

// ───────────── release setup safety: fail before anything is published ─────

/// Run `scripts/check-formula-urls.sh`. Returns (ok, output).
fn check_formula_urls(dist: &str, tag: &str, formulas: &[&Path]) -> (bool, String) {
    let out = std::process::Command::new("bash")
        .arg(repo_root().join("scripts/check-formula-urls.sh"))
        .arg(dist)
        .arg(tag)
        .args(formulas)
        .output()
        .expect("run check-formula-urls.sh");
    let mut log = String::from_utf8_lossy(&out.stdout).to_string();
    log.push_str(&String::from_utf8_lossy(&out.stderr));
    (out.status.success(), log)
}

/// Every url in both formulas must be this tag's asset on the public DIST repo.
/// Positive control on the committed formulas, then every shape that must fail:
/// private repos, another host, another case, another tag, a second url that
/// points elsewhere, no url at all, and a bad read-only formula next to a good
/// read-write one.
#[test]
fn the_formula_url_check_is_an_allowlist_on_the_tag() {
    let dist = "dialecticch/homebrew-orbit";
    let root = repo_root();
    let rw_path = root.join("packaging/homebrew/orbit-mcp.rb");
    let ro_path = root.join("packaging/homebrew/orbit-mcp-readonly.rb");
    let rw = std::fs::read_to_string(&rw_path).unwrap();
    let ro = std::fs::read_to_string(&ro_path).unwrap();
    let version = formula_version(&rw).expect("the formula declares a version");
    let tag = format!("v{version}");

    let (ok, log) = check_formula_urls(dist, &tag, &[&rw_path, &ro_path]);
    assert!(
        ok,
        "the committed formulas fail the url check for {tag}:\n{log}"
    );

    let dir = tempfile::tempdir().unwrap();
    let host = "dialecticch/homebrew-orbit/releases/download/";
    let bad: Vec<(&str, String)> = vec![
        ("Orbit's source repo", rw.replace(host, "dialecticch/dialectic-orbit-mcp/releases/download/")),
        ("the makinax repo", rw.replace(host, "MakinaHQ/makina-x-mcp/releases/download/")),
        ("another case", rw.replace(host, "Dialecticch/homebrew-orbit/releases/download/")),
        ("another host", rw.replace("https://github.com/", "https://example.invalid/")),
        (
            "another tag",
            rw.replace(&format!("/download/v{version}/"), "/download/v9.9.9/"),
        ),
        (
            "a second url elsewhere",
            rw.replacen(
                "  depends_on \"git\"",
                "  on_linux do\n    url \"https://example.invalid/x.tar.xz\"\n  end\n\n  depends_on \"git\"",
                1,
            ),
        ),
        // Planted after a correct prefix: an exact check refuses what a prefix
        // check let through.
        (
            "traversal after the prefix",
            rw.replace(
                "/orbit-mcp-aarch64-apple-darwin.tar.xz",
                "/../../../evil/orbit-mcp-aarch64-apple-darwin.tar.xz",
            ),
        ),
        (
            "percent-encoded traversal",
            rw.replace(
                "/orbit-mcp-aarch64-apple-darwin.tar.xz",
                "/%2e%2e/%2e%2e/orbit-mcp-aarch64-apple-darwin.tar.xz",
            ),
        ),
        (
            "a query string",
            rw.replace(
                "orbit-mcp-aarch64-apple-darwin.tar.xz\"",
                "orbit-mcp-aarch64-apple-darwin.tar.xz?download=1\"",
            ),
        ),
        (
            "a fragment",
            rw.replace(
                "orbit-mcp-aarch64-apple-darwin.tar.xz\"",
                "orbit-mcp-aarch64-apple-darwin.tar.xz#x\"",
            ),
        ),
        (
            "a dot segment",
            rw.replace(
                "/orbit-mcp-aarch64-apple-darwin.tar.xz",
                "/./orbit-mcp-aarch64-apple-darwin.tar.xz",
            ),
        ),
        (
            "an empty segment",
            rw.replace(
                "/orbit-mcp-aarch64-apple-darwin.tar.xz",
                "//orbit-mcp-aarch64-apple-darwin.tar.xz",
            ),
        ),
        (
            "whitespace",
            rw.replace(
                "orbit-mcp-aarch64-apple-darwin.tar.xz\"",
                "orbit-mcp-aarch64-apple-darwin.tar.xz \"",
            ),
        ),
        (
            "an unexpected asset name",
            rw.replace("orbit-mcp-aarch64-apple-darwin.tar.xz", "orbit-mcp-evil.tar.xz"),
        ),
        (
            "the other formula's asset",
            rw.replace(
                "orbit-mcp-aarch64-apple-darwin.tar.xz",
                "orbit-mcp-readonly-aarch64-apple-darwin.tar.xz",
            ),
        ),
        (
            "no url",
            rw.lines()
                .filter(|l| !l.trim_start().starts_with("url "))
                .collect::<Vec<_>>()
                .join("\n"),
        ),
    ];
    for (what, body) in &bad {
        assert_ne!(body, &rw, "{what}: the mutation did not apply");
        let f = dir.path().join("orbit-mcp.rb");
        std::fs::write(&f, body).unwrap();
        let (ok, log) = check_formula_urls(dist, &tag, &[&f, &ro_path]);
        assert!(!ok, "{what}: the url check accepted it:\n{log}");
        assert!(
            log.contains("::error::"),
            "{what}: no error annotation:\n{log}"
        );
    }
    // The two diagnostics say what is wrong, as annotations, never a raw sed
    // crash: an http url, and a version sed would read as program text.
    for (what, body, says) in [
        (
            "an http url",
            rw.replace("url \"https://", "url \"http://"),
            "is not an https url",
        ),
        (
            "an unresolvable #{version}",
            rw.replace(&format!("/download/v{version}/"), "/download/v#{version}/"),
            "a traversal, encoded, query, fragment or whitespace form",
        ),
    ] {
        assert_ne!(body, rw, "{what}: the mutation did not apply");
        let f = dir.path().join("orbit-mcp.rb");
        std::fs::write(&f, &body).unwrap();
        let (ok, log) = check_formula_urls(dist, &tag, &[&f]);
        assert!(!ok, "{what}: accepted:\n{log}");
        assert!(
            log.contains("::error::") && log.contains(says),
            "{what}: {log}"
        );
        assert!(
            !log.contains("sed:"),
            "{what}: sed crashed instead of reporting:\n{log}"
        );
    }
    // A re-added `version` line that sed would read as program text is an
    // annotation, never a sed crash.
    {
        let body = rw.replacen("  homepage ", "  version \"1.0\\1\"\n  homepage ", 1);
        assert_ne!(body, rw);
        let f = dir.path().join("orbit-mcp.rb");
        std::fs::write(&f, &body).unwrap();
        let (ok, log) = check_formula_urls(dist, &tag, &[&f]);
        assert!(!ok && log.contains("is not a plain version"), "{log}");
        assert!(!log.contains("sed:"), "{log}");
    }
    // A bad read-only formula fails even when the read-write one is fine.
    let f = dir.path().join("orbit-mcp-readonly.rb");
    std::fs::write(
        &f,
        ro.replace(host, "MakinaHQ/makina-x-mcp/releases/download/"),
    )
    .unwrap();
    let (ok, log) = check_formula_urls(dist, &tag, &[&rw_path, &f]);
    assert!(!ok, "a bad read-only formula passed:\n{log}");

    // The release runs this check on both formulas, for this tag and repo.
    let step = release_step_script("Sync the Homebrew tap");
    assert!(
        step.contains(r#"./scripts/check-formula-urls.sh "$DIST_REPO" "$GITHUB_REF_NAME""#)
            && step.contains(
                "packaging/homebrew/orbit-mcp.rb packaging/homebrew/orbit-mcp-readonly.rb"
            ),
        "the tap-sync step no longer checks both formulas' urls against this tag:\n{step}"
    );
}

/// Run `scripts/gh-release-create.sh` with a stubbed `gh`: `release create`
/// fails with `failure` (or succeeds when None), and `release view` finds the
/// release only when `exists`. Returns (ok, output).
fn gh_release_create(failure: Option<&str>, exists: bool) -> (bool, String) {
    let (ok, log, _) = gh_release_create_with(
        &["v0.1.0-rc.1", "--repo", "dialecticch/homebrew-orbit"],
        failure,
        exists,
    );
    (ok, log)
}

/// As [`gh_release_create`], with explicit arguments. Also returns whether the
/// stub `gh` was invoked at all.
fn gh_release_create_with(
    args: &[&str],
    failure: Option<&str>,
    exists: bool,
) -> (bool, String, bool) {
    let dir = tempfile::tempdir().unwrap();
    let called = dir.path().join("gh-called");
    let gh = dir.path().join("gh");
    let create = match failure {
        None => "echo created; exit 0".to_string(),
        Some(msg) => format!("printf '%s\\n' '{msg}' >&2; exit 1"),
    };
    let view = if exists {
        "case \"$*\" in *'release view v0.1.0-rc.1 --repo dialecticch/homebrew-orbit'*) exit 0 ;; esac; exit 1"
    } else {
        "echo 'release not found' >&2; exit 1"
    };
    let body = format!(
        "#!/bin/sh\necho \"$*\" >> '{}'\ncase \"$2\" in\n  create) {create} ;;\n  view) {view} ;;\nesac\nexit 9\n",
        called.display()
    );
    std::fs::write(&gh, body).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&gh, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    let out = std::process::Command::new("bash")
        .arg(repo_root().join("scripts/gh-release-create.sh"))
        .args(args)
        .env(
            "PATH",
            format!(
                "{}:{}",
                dir.path().display(),
                std::env::var("PATH").unwrap()
            ),
        )
        .output()
        .unwrap();
    let mut log = String::from_utf8_lossy(&out.stdout).to_string();
    log.push_str(&String::from_utf8_lossy(&out.stderr));
    (out.status.success(), log, called.exists())
}

/// Only `--repo <owner/name>` is parsed for the confirming `gh release view`.
/// `-R <x>`, `-R<x>` and `--repo=<x>` would create the release on the target
/// but confirm "already exists" against the checked-out repo, so each is
/// refused before gh runs.
#[test]
fn release_creation_takes_the_repo_only_as_dash_dash_repo() {
    let exists = "HTTP 422: Validation Failed Release.tag_name already exists";
    for args in [
        &["v0.1.0-rc.1", "-R", "dialecticch/homebrew-orbit"][..],
        &["v0.1.0-rc.1", "-Rdialecticch/homebrew-orbit"][..],
        &["v0.1.0-rc.1", "--repo=dialecticch/homebrew-orbit"][..],
        // `-R` inside combined short flags (pflag accepts these).
        &["v0.1.0-rc.1", "-pR", "dialecticch/homebrew-orbit"][..],
        &["v0.1.0-rc.1", "-dR", "dialecticch/homebrew-orbit"][..],
        &["v0.1.0-rc.1", "-pRdialecticch/homebrew-orbit"][..],
        &[
            "v0.1.0-rc.1",
            "--prerelease",
            "-R",
            "dialecticch/homebrew-orbit",
        ][..],
    ] {
        let (ok, log, called) = gh_release_create_with(args, Some(exists), true);
        assert!(!ok, "{args:?} was accepted:\n{log}");
        assert!(
            log.contains("pass the repository to gh-release-create.sh as --repo <owner/name>"),
            "{args:?}: the refusal does not say how to pass the repo:\n{log}"
        );
        assert!(!called, "{args:?}: gh ran before the refusal");
    }
    // The supported spelling still works, and still confirms on the target.
    let (ok, log, called) = gh_release_create_with(
        &["v0.1.0-rc.1", "--repo", "dialecticch/homebrew-orbit"],
        Some(exists),
        true,
    );
    assert!(ok && called, "`--repo <owner/name>` was refused:\n{log}");
}

/// Creating a release tolerates exactly one failure, "already exists" (a
/// re-run). An empty dist repo, a bad token or the network must FAIL the step,
/// never fall through to an upload that then dies with "release not found".
#[test]
fn release_creation_tolerates_only_an_existing_release() {
    assert!(
        gh_release_create(None, false).0,
        "a successful create must pass"
    );
    // gh's tag-exists error, and the release really is there: a re-run.
    let exists = "HTTP 422: Validation Failed (https://api.github.com/repos/dialecticch/homebrew-orbit/releases) Release.tag_name already exists";
    let (ok, log) = gh_release_create(Some(exists), true);
    assert!(
        ok,
        "an existing release (a re-run) must be tolerated:\n{log}"
    );
    // The phrase alone is not enough: an unrelated error that contains it,
    // with no release for the tag, must fail.
    let (ok, log) = gh_release_create(
        Some("HTTP 422: Validation Failed: a ruleset named release already exists"),
        false,
    );
    assert!(
        !ok,
        "an unrelated `already exists` error was tolerated:\n{log}"
    );
    let (ok, log) = gh_release_create(Some(exists), false);
    assert!(
        !ok,
        "a tag-exists error with no release behind it was tolerated:\n{log}"
    );
    for failure in [
        "HTTP 422: Validation Failed (https://api.github.com/repos/dialecticch/homebrew-orbit/releases) Repository is empty.",
        "HTTP 403: Resource not accessible by personal access token",
        "HTTP 404: Not Found",
        "error connecting to api.github.com",
    ] {
        let (ok, log) = gh_release_create(Some(failure), true);
        assert!(!ok, "`{failure}` was swallowed:\n{log}");
        assert!(log.contains(failure), "the failure is not surfaced:\n{log}");
    }

    // Both release creations go through it, and nothing masks a failure.
    let wf = std::fs::read_to_string(repo_root().join(".github/workflows/release.yml")).unwrap();
    assert_eq!(
        wf.matches("./scripts/gh-release-create.sh \"$GITHUB_REF_NAME\"")
            .count(),
        2,
        "both the private and the public release must be created through gh-release-create.sh"
    );
    let code: Vec<&str> = wf
        .lines()
        .filter(|l| !l.trim_start().starts_with('#'))
        .collect();
    assert!(
        !code.iter().any(|l| l.contains("gh release create")),
        "release.yml calls `gh release create` directly again"
    );
    assert!(
        !code.iter().any(|l| l.contains("|| echo")),
        "release.yml masks a failure with `|| echo` again"
    );
}

/// What the gate's dist-readiness step does against a stubbed `gh`.
fn run_dist_ready(
    token: &str,
    repo: Result<&str, &str>,
    commits: Result<&str, &str>,
) -> (bool, String) {
    let script = release_step_script("The public distribution repo is ready");
    assert!(
        script.contains("commits?per_page=1") && script.contains("permissions.push"),
        "the extracted step is not the readiness check:\n{script}"
    );
    let dir = tempfile::tempdir().unwrap();
    let gh = dir.path().join("gh");
    let answer = |r: Result<&str, &str>| match r {
        Ok(v) => format!("echo '{v}'; exit 0"),
        Err(e) => format!("echo '{e}' >&2; exit 1"),
    };
    std::fs::write(
        &gh,
        format!(
            "#!/bin/sh\ncase \"$2\" in\n  *commits*) {} ;;\n  *) {} ;;\nesac\n",
            answer(commits),
            answer(repo)
        ),
    )
    .unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&gh, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    let out = std::process::Command::new("bash")
        .arg("-c")
        .arg(&script)
        .env(
            "PATH",
            format!(
                "{}:{}",
                dir.path().display(),
                std::env::var("PATH").unwrap()
            ),
        )
        .env("DIST_REPO_TOKEN", token)
        .env("DIST_REPO", "dialecticch/homebrew-orbit")
        .output()
        .unwrap();
    let mut log = String::from_utf8_lossy(&out.stdout).to_string();
    log.push_str(&String::from_utf8_lossy(&out.stderr));
    (out.status.success(), log)
}

/// Before anything is published, the publish job first checks that the public dist repo
/// exists, has a commit (GitHub cannot release into an empty repository), and
/// is writable with DIST_REPO_TOKEN. Each gap stops the release with an error
/// that names it.
#[test]
fn the_gate_refuses_a_dist_repo_that_cannot_take_a_release() {
    let sha = "0123456789abcdef0123456789abcdef01234567";
    let (ok, log) = run_dist_ready("t", Ok("true"), Ok(sha));
    assert!(ok, "a ready dist repo must pass:\n{log}");

    for (what, token, repo, commits, says) in [
        (
            "no token",
            "",
            Ok("true"),
            Ok(sha),
            "DIST_REPO_TOKEN is not set",
        ),
        (
            "missing repo",
            "t",
            Err("HTTP 404: Not Found"),
            Ok(sha),
            "missing or the token has no access",
        ),
        ("read-only token", "t", Ok("false"), Ok(sha), "cannot write"),
        (
            "empty repo",
            "t",
            Ok("true"),
            Err("HTTP 409: Git Repository is empty."),
            "no commit on its default branch",
        ),
        (
            "no commit listed",
            "t",
            Ok("true"),
            Ok("null"),
            "no commit on its default branch",
        ),
    ] {
        let (ok, log) = run_dist_ready(token, repo, commits);
        assert!(!ok, "{what}: the gate let the release through:\n{log}");
        assert!(
            log.contains(says),
            "{what}: the error does not say `{says}`:\n{log}"
        );
        assert!(log.contains("Nothing was published"), "{what}: {log}");
    }

    // It is the first step of the publish job, the one job that waits for the
    // approval and reads the token, before this repository's release is created.
    let wf = std::fs::read_to_string(repo_root().join(".github/workflows/release.yml")).unwrap();
    let step = wf
        .find("- name: The public distribution repo is ready")
        .unwrap();
    let gate = wf.find("\n  gate:\n").expect("a gate job");
    let build = wf.find("\n  build:\n").expect("a build job");
    let publish = wf.find("\n  publish:\n").expect("a publish job");
    let create = wf
        .find("- name: Create release")
        .expect("a create-release step");
    assert!(
        publish < step && step < create,
        "the readiness check is not in the publish job before the release is created"
    );
    assert_eq!(
        wf[publish..step].matches("- name:").count() + wf[publish..step].matches("- uses:").count(),
        1,
        "only the checkout may come before the readiness check"
    );
    let publish_header = &wf[publish..step];
    assert!(
        publish_header.contains("\n    environment: release\n"),
        "publish must wait for the release approval"
    );
    assert!(
        !wf[gate..build].contains("\n    environment:")
            && !wf[build..publish].contains("\n    environment:"),
        "gate and build must not wait for an approval (the one approval is on publish)"
    );
    assert!(
        !wf[gate..publish].contains("secrets."),
        "gate and build read no secret"
    );
    assert!(
        wf[build..publish].contains("needs: gate"),
        "build does not wait on the gate"
    );
    assert!(
        wf[publish..].contains("needs: build"),
        "publish does not wait on build"
    );
}

// ── The public payload names no private repository ─────────────────────────
//
// The tarballs, formulas, tap README and release notes are public; the source
// repositories are not. `scripts/assert-public-payload.sh` holds the list of
// private names and runs on both tarballs at release time; these tests run it on
// the repo's own sources for the same files and pin the release steps that keep
// the binaries clean.

fn assert_public_payload(target: &Path) -> (bool, String) {
    let out = std::process::Command::new("bash")
        .arg(repo_root().join("scripts/assert-public-payload.sh"))
        .arg(target)
        .output()
        .expect("run assert-public-payload.sh");
    (
        out.status.success(),
        format!(
            "{}{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        ),
    )
}

/// The repo paths the release's Package step copies into `share/`, read from the
/// shipped step rather than a hand-kept list.
fn packaged_sources() -> Vec<String> {
    let script = release_step_script("Package").replace("\\\n", " ");
    let mut out = Vec::new();
    for line in script.lines() {
        let words: Vec<&str> = line.split_whitespace().collect();
        if words.first() != Some(&"cp") {
            continue;
        }
        let args: Vec<&str> = words[1..]
            .iter()
            .copied()
            .filter(|w| !w.starts_with('-'))
            .collect();
        if let Some((dest, sources)) = args.split_last()
            && dest.starts_with("share")
        {
            out.extend(sources.iter().map(|s| s.to_string()));
        }
    }
    out
}

fn copy_tree(from: &Path, to: &Path) {
    if from.is_dir() {
        std::fs::create_dir_all(to).unwrap();
        for e in std::fs::read_dir(from).unwrap().flatten() {
            copy_tree(&e.path(), &to.join(e.file_name()));
        }
    } else {
        std::fs::create_dir_all(to.parent().unwrap()).unwrap();
        std::fs::copy(from, to).unwrap();
    }
}

/// Everything public that this repo's sources produce, checked by the
/// release's own payload script: every file the Package step puts in both
/// tarballs, both formulas, the tap README, and the dist release notes for a
/// prerelease and a stable tag.
#[test]
fn nothing_packaged_into_the_tarballs_names_a_private_repo() {
    let root = repo_root();
    let sources = packaged_sources();
    // Positive control on the parse: an extraction that found nothing would pass
    // vacuously.
    for must in ["README.md", "docs/package-manifest-schema.md", "skills"] {
        assert!(
            sources.iter().any(|s| s == must),
            "the Package step's copies were not read (no {must}): {sources:?}"
        );
    }
    let dir = tempfile::tempdir().unwrap();
    let payload = dir.path().join("payload");
    for s in &sources {
        copy_tree(&root.join(s), &payload.join("share").join(s));
    }
    for f in [
        "packaging/homebrew/orbit-mcp.rb",
        "packaging/homebrew/orbit-mcp-readonly.rb",
        "packaging/homebrew/TAP-README.md",
    ] {
        copy_tree(&root.join(f), &payload.join(f));
    }
    for tag in ["v0.1.0-rc.1", "v0.1.0"] {
        std::fs::write(
            payload.join(format!("dist-notes-{tag}.md")),
            generate_dist_notes(tag),
        )
        .unwrap();
    }
    let (ok, log) = assert_public_payload(&payload);
    assert!(ok, "a public file names a private repository:\n{log}");

    // The public tap README holds user-facing content only.
    assert!(
        !tap_readme().contains("<!--"),
        "packaging/homebrew/TAP-README.md is published verbatim as the public tap's README; \
         keep internal notes in packaging/homebrew/README.md, not in a comment there"
    );
}

/// The check must see a private name wherever it hides: in a text file, in a
/// binary's bytes, and inside a tarball. And the release must run it on both.
#[test]
fn the_payload_check_refuses_a_private_repo_even_inside_a_binary() {
    let dir = tempfile::tempdir().unwrap();
    let clean = dir.path().join("clean");
    std::fs::create_dir_all(clean.join("share")).unwrap();
    std::fs::write(clean.join("share/README.md"), "# Dialectic Orbit\n").unwrap();
    std::fs::write(
        clean.join("orbit-mcp"),
        b"\x7fELF\0makinax/crates/makinax/src/lib.rs\0",
    )
    .unwrap();
    let (ok, log) = assert_public_payload(&clean);
    assert!(ok, "a clean payload was refused:\n{log}");

    let badge = dir.path().join("badge");
    copy_tree(&clean, &badge);
    std::fs::write(
        badge.join("share/README.md"),
        "# Dialectic Orbit\n\n[![ci](https://github.com/dialecticch/dialectic-orbit-mcp/actions/workflows/ci.yml/badge.svg)](https://github.com/dialecticch/dialectic-orbit-mcp/actions/workflows/ci.yml)\n",
    )
    .unwrap();
    let (ok, log) = assert_public_payload(&badge);
    assert!(!ok, "the private-repo CI badge passed:\n{log}");
    assert!(
        log.contains("share/README.md names the private repository dialectic-orbit-mcp"),
        "{log}"
    );

    // Case does not hide it.
    let shouting = dir.path().join("shouting");
    copy_tree(&clean, &shouting);
    std::fs::write(
        shouting.join("share/README.md"),
        "Built from Dialectic-Orbit-MCP.\n",
    )
    .unwrap();
    let (ok, log) = assert_public_payload(&shouting);
    assert!(!ok, "a differently-cased private name passed:\n{log}");

    // A file that cannot be read fails the check; it was not checked.
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let locked = dir.path().join("locked");
        copy_tree(&clean, &locked);
        let f = locked.join("share/README.md");
        std::fs::set_permissions(&f, std::fs::Permissions::from_mode(0o000)).unwrap();
        // Root reads anything; the check is meaningful only when the mode bites.
        if std::fs::read(&f).is_err() {
            let (ok, log) = assert_public_payload(&locked);
            assert!(!ok, "an unreadable file passed as clean:\n{log}");
            assert!(log.contains("could not read every file"), "{log}");
        }
        std::fs::set_permissions(&f, std::fs::Permissions::from_mode(0o644)).unwrap();
    }

    let binary = dir.path().join("binary");
    copy_tree(&clean, &binary);
    std::fs::write(
        binary.join("orbit-mcp"),
        b"\x7fELF\0/home/runner/.cargo/git/checkouts/makina-x-mcp-73f3dbd6bcdda2fa/3eace6c/crates/makinax/src/sim/fork.rs\0",
    )
    .unwrap();
    let (ok, log) = assert_public_payload(&binary);
    assert!(!ok, "a binary naming the private dependency passed:\n{log}");
    assert!(
        log.contains("orbit-mcp names the private repository makina-x-mcp"),
        "{log}"
    );

    // A tarball is extracted and read the same way.
    let tarball = dir.path().join("orbit-mcp-x.tar.xz");
    let st = std::process::Command::new("tar")
        .arg("-cJf")
        .arg(&tarball)
        .arg("-C")
        .arg(&binary)
        .args(["orbit-mcp", "share"])
        .status()
        .unwrap();
    assert!(st.success());
    let (ok, log) = assert_public_payload(&tarball);
    assert!(
        !ok,
        "the tarball naming the private dependency passed:\n{log}"
    );

    let wf = std::fs::read_to_string(repo_root().join(".github/workflows/release.yml")).unwrap();
    for variant in ["orbit-mcp", "orbit-mcp-readonly"] {
        assert!(
            wf.contains(&format!(
                "./scripts/assert-public-payload.sh \"dist/{variant}-${{{{ matrix.triple }}}}.tar.xz\""
            )),
            "release.yml does not run the payload check on the {variant} tarball"
        );
    }
}

/// rustc embeds dependency source paths in the binary. The release build
/// remaps exactly the locked makinax revision's checkout, and refuses to build
/// without the remap.
#[test]
fn the_release_build_remaps_the_private_dependency_path() {
    let root = repo_root();
    let lock = std::fs::read_to_string(root.join("Cargo.lock")).unwrap();
    let rev = lock
        .lines()
        .find_map(|l| {
            l.split_once("makinax-mcp.git?")
                .and_then(|(_, r)| r.split_once('#'))
                .map(|(_, sha)| sha.trim_end_matches('"').to_string())
        })
        .expect("Cargo.lock pins makinax-mcp");
    let remap = |cargo_home: &Path, lock: &Path| {
        let out = std::process::Command::new("bash")
            .arg(root.join("scripts/private-dep-remap.sh"))
            .arg(lock)
            .env("CARGO_HOME", cargo_home)
            .output()
            .unwrap();
        (
            out.status.success(),
            String::from_utf8_lossy(&out.stdout).trim().to_string(),
            String::from_utf8_lossy(&out.stderr).to_string(),
        )
    };
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("cargo");
    let checkouts = home.join("git/checkouts/makinax-mcp-73f3dbd6bcdda2fa");
    let locked = checkouts.join(&rev[..7]);
    std::fs::create_dir_all(&locked).unwrap();
    std::fs::create_dir_all(checkouts.join("0000000")).unwrap();
    let lock_path = root.join("Cargo.lock");

    let (ok, flags, err) = remap(&home, &lock_path);
    assert!(ok, "the remap failed on the locked checkout: {err}");
    assert_eq!(
        flags,
        format!("--remap-path-prefix={}=makinax", locked.display()),
        "the remap must name exactly the locked revision's checkout"
    );

    // No checkout of the locked revision: refuse, never print nothing.
    std::fs::remove_dir_all(&locked).unwrap();
    let (ok, flags, err) = remap(&home, &lock_path);
    assert!(
        !ok && flags.is_empty(),
        "a missing checkout passed: {flags}"
    );
    assert!(err.contains("run cargo fetch --locked first"), "{err}");

    // A lock that pins no makinax revision: refuse.
    let empty = dir.path().join("Cargo.lock");
    std::fs::write(&empty, "version = 4\n").unwrap();
    let (ok, _, err) = remap(&home, &empty);
    assert!(!ok, "a lock without the pin passed");
    assert!(err.contains("found 0"), "{err}");

    // The release build uses it, after fetching, for both variants.
    let build = release_step_script("Build both variants (release)");
    let fetch = build
        .find("cargo fetch --locked")
        .expect("the build fetches first");
    let flags_at = build
        .find("RUSTFLAGS=\"$(./scripts/private-dep-remap.sh Cargo.lock)\"")
        .expect("the build sets RUSTFLAGS from private-dep-remap.sh");
    let export = build
        .find("export RUSTFLAGS")
        .expect("RUSTFLAGS is exported");
    let first_build = build
        .find("cargo build --release")
        .expect("a release build");
    assert!(
        fetch < flags_at && flags_at < export && export < first_build,
        "the remap must be computed after the fetch and exported before the first build:\n{build}"
    );
    assert!(
        build.contains("set -euo pipefail"),
        "a failed remap must stop the build"
    );
}

/// The release payload check runs on every PR, not only at a tag: ci.yml builds
/// a release binary and scans it, as release.yml does, because the binaries
/// could embed the runner's checkout path, which names the private source repo.
#[test]
fn ci_runs_the_payload_check_on_release_built_binaries() {
    let ci = std::fs::read_to_string(repo_root().join(".github/workflows/ci.yml")).unwrap();
    let step = ci
        .split("- name: Release binaries name no private repository")
        .nth(1)
        .expect("ci.yml has no release-binary payload step");
    let body = step
        .split_once("run: |\n")
        .expect("the payload step has no run block")
        .1;
    let indent = body.len() - body.trim_start_matches(' ').len();
    let script: String = body
        .lines()
        .take_while(|l| l.trim().is_empty() || l.len() - l.trim_start_matches(' ').len() >= indent)
        .map(|l| format!("{}\n", l.get(indent..).unwrap_or("")))
        .collect();
    let at = |needle: &str| {
        script
            .find(needle)
            .unwrap_or_else(|| panic!("the CI payload step lacks `{needle}`:\n{script}"))
    };
    let fetch = at("cargo fetch --locked");
    let remap = at("RUSTFLAGS=\"$(./scripts/private-dep-remap.sh Cargo.lock)\"");
    let export = at("export RUSTFLAGS");
    let rw = at("cargo build --release --locked --target-dir");
    let ro = at("cargo build --release --locked --no-default-features --target-dir");
    let check = at("./scripts/assert-public-payload.sh payload-check");
    assert!(
        fetch < remap && remap < export && export < rw && rw < ro && ro < check,
        "the CI payload step must fetch, remap, build both variants, then check:\n{script}"
    );
    for bin in ["orbit-mcp", "orbit-watchdog", "orbit-mcp-readonly"] {
        assert!(
            script.contains(&format!("payload-check/{bin}")),
            "the CI payload check does not scan {bin}:\n{script}"
        );
    }
    assert!(
        script.contains("set -euo pipefail"),
        "a failed build must fail the step"
    );
    // In the job that builds release, which runs on every PR and push.
    let job = ci.split("\n  assert-readonly-binary:\n").nth(1).unwrap();
    let job = job.split("\n  helper-code-guard:\n").next().unwrap();
    assert!(job.contains("- name: Release binaries name no private repository"));
}

/// A release binary must not carry the build machine's checkout path: the
/// docs fallback that read `CARGO_MANIFEST_DIR` is compiled only into debug
/// builds.
#[test]
fn the_source_checkout_fallback_is_debug_only() {
    let src = std::fs::read_to_string(repo_root().join("src/host_ops.rs")).unwrap();
    let at = src
        .find("fn source_checkout_docs_dir() -> Option<PathBuf> {\n    let src = PathBuf::from(env!(\"CARGO_MANIFEST_DIR\"));")
        .expect("the source-checkout docs fallback moved");
    assert!(
        src[..at].trim_end().ends_with("#[cfg(debug_assertions)]"),
        "the CARGO_MANIFEST_DIR fallback is not debug-only; release binaries would embed the \
         runner's checkout path"
    );
    assert!(src.contains("#[cfg(not(debug_assertions))]\nfn source_checkout_docs_dir() -> Option<PathBuf> {\n    None\n}"));
}

/// Run the release's "Verify variants and version" step against stub
/// binaries, inside a throwaway git repository whose HEAD is the "tag".
fn run_version_check(rw: &str, ro: &str, wd: &str) -> (bool, String) {
    let script = release_step_script("Verify variants and version");
    let dir = tempfile::tempdir().unwrap();
    let repo = dir.path();
    let git = |args: &[&str]| {
        let st = std::process::Command::new("git")
            .arg("-C")
            .arg(repo)
            .args([
                "-c",
                "user.name=t",
                "-c",
                "user.email=t@example.invalid",
                "-c",
                "commit.gpgsign=false",
            ])
            .args(args)
            .output()
            .unwrap();
        assert!(st.status.success(), "git {args:?}");
        String::from_utf8_lossy(&st.stdout).trim().to_string()
    };
    git(&["init", "-q"]);
    git(&["commit", "-q", "--allow-empty", "-m", "tagged"]);
    let sha = git(&["rev-parse", "--short=12", "HEAD"]);
    for (bin, line) in [
        ("orbit-mcp", rw),
        ("orbit-mcp-readonly", ro),
        ("orbit-watchdog", wd),
    ] {
        let p = repo.join(bin);
        std::fs::write(
            &p,
            format!("#!/bin/sh\necho '{}'\n", line.replace("<sha>", &sha)),
        )
        .unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o700)).unwrap();
        }
    }
    std::fs::write(repo.join("check.sh"), &script).unwrap();
    let out = std::process::Command::new("bash")
        .arg("check.sh")
        .current_dir(repo)
        .env("GITHUB_REF_NAME", "v0.1.0-rc.1")
        .output()
        .unwrap();
    (
        out.status.success(),
        format!(
            "{}{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        ),
    )
}

/// BUILD-INFO publishes the tagged commit and self-update compares the staged
/// binary against it, so every shipped binary must embed exactly that commit.
/// makinax's release checks this; Orbit's only refused "(unknown)".
#[test]
fn every_shipped_binary_must_embed_the_tagged_commit() {
    let rw = "orbit-mcp (Dialectic Orbit) 0.1.0-rc.1 (<sha>) [read-write]";
    let ro = "orbit-mcp (Dialectic Orbit) 0.1.0-rc.1 (<sha>) [read-only]";
    let wd = "orbit-watchdog (Dialectic Orbit) 0.1.0-rc.1 (<sha>)";
    let (ok, log) = run_version_check(rw, ro, wd);
    assert!(
        ok,
        "binaries built from the tagged commit were refused:\n{log}"
    );

    let other = "0123456789ab";
    for (what, rw2, ro2, wd2, says) in [
        (
            "read-write from another commit",
            rw.replace("<sha>", other),
            ro.to_string(),
            wd.to_string(),
            "read-write binary reports",
        ),
        (
            "read-only from another commit",
            rw.to_string(),
            ro.replace("<sha>", other),
            wd.to_string(),
            "read-only binary reports",
        ),
        (
            "watchdog from another commit",
            rw.to_string(),
            ro.to_string(),
            wd.replace("<sha>", other),
            "watchdog reports",
        ),
        (
            "a dirty tree",
            rw.replace("<sha>", "<sha>-dirty"),
            ro.to_string(),
            wd.to_string(),
            "read-write binary reports",
        ),
    ] {
        let (ok, log) = run_version_check(&rw2, &ro2, &wd2);
        assert!(!ok, "{what}: the release accepted it:\n{log}");
        assert!(
            log.contains(says),
            "{what}: the error does not say `{says}`:\n{log}"
        );
    }
}

/// The write formula's upgrade caveat is plain sentences, not two sentences run
/// into each other.
#[test]
fn the_upgrade_caveat_reads_as_sentences() {
    let rb = std::fs::read_to_string(repo_root().join("packaging/homebrew/orbit-mcp.rb")).unwrap();
    let flat = rb.split_whitespace().collect::<Vec<_>>().join(" ");
    assert!(
        !flat.contains("a running reload"),
        "the upgrade caveat is still garbled"
    );
    assert!(
        flat.contains("After `brew upgrade`, restart or reconnect your MCP host."),
        "the upgrade caveat must open with one plain instruction"
    );
    assert!(flat.contains("keeps serving the old build until it is restarted"));
}

/// `health_check` fails until `orbit-mcp init` has written a config, so the
/// paste-in install prompt runs init before it asks for the health check.
#[test]
fn the_install_prompt_runs_init_before_the_health_check() {
    let readme = std::fs::read_to_string(repo_root().join("README.md")).unwrap();
    let prompt = readme
        .lines()
        .find(|l| l.starts_with("> Install Dialectic Orbit:"))
        .expect("the paste-in install prompt moved");
    let init = prompt
        .find("orbit-mcp init")
        .expect("the prompt must run `orbit-mcp init`");
    let health = prompt
        .find("health check")
        .expect("the prompt names the health check");
    let onboard = prompt
        .find("onboarding")
        .expect("the prompt ends with onboarding");
    assert!(
        init < health && health < onboard,
        "order must be init, health check, onboarding: {prompt}"
    );
}

/// `conflicts_with "orbit-mcp-readonly"` makes Homebrew load the sibling formula
/// while installing this one, and a tap trusted only for the formula being
/// installed then refuses it. Neither formula may name the other in a way
/// Homebrew resolves; each refuses at install time when the other is present, by
/// looking at the prefix, never by loading its formula.
#[test]
fn neither_formula_makes_homebrew_load_its_sibling() {
    let root = repo_root();
    for (name, sibling) in [
        ("orbit-mcp", "orbit-mcp-readonly"),
        ("orbit-mcp-readonly", "orbit-mcp"),
    ] {
        let rb =
            std::fs::read_to_string(root.join(format!("packaging/homebrew/{name}.rb"))).unwrap();
        let code: String = rb
            .lines()
            .filter(|l| !l.trim_start().starts_with('#'))
            .collect::<Vec<_>>()
            .join("\n");
        for loads in [
            "conflicts_with",
            "depends_on \"orbit",
            "uses_from_macos \"orbit",
            "Formula[\"orbit",
        ] {
            assert!(
                !code.contains(loads),
                "{name}.rb: `{loads}` makes Homebrew load a sibling formula"
            );
        }
        assert!(
            code.contains(&format!("HOMEBREW_PREFIX/\"opt/{sibling}\"")),
            "{name}.rb must still refuse to install over {sibling}, by checking its opt prefix"
        );
    }
}

/// Every place that tells a person to `brew install` one of our formulas also
/// gives the matching trust line for Homebrew versions with tap trust, with the
/// note for older Homebrew nearby.
#[test]
fn every_documented_install_carries_its_trust_line() {
    let root = repo_root();
    // Every file that documents `brew install`, found by search rather than
    // listed, so a new one cannot be missed. The changelog records history and is
    // not an instruction.
    fn walk(dir: &std::path::Path, root: &std::path::Path, out: &mut Vec<String>) {
        for entry in std::fs::read_dir(dir).unwrap().flatten() {
            let path = entry.path();
            let name = entry.file_name().to_string_lossy().to_string();
            if path.is_dir() {
                if ![
                    "target",
                    "node_modules",
                    ".git",
                    ".superpowers",
                    "tests",
                    "dist",
                ]
                .contains(&name.as_str())
                {
                    walk(&path, root, out);
                }
            } else if [".md", ".sh", ".yml", ".rb"]
                .iter()
                .any(|ext| name.ends_with(ext))
                && name != "BEHAVIOR-CHANGELOG.md"
                && std::fs::read_to_string(&path)
                    .is_ok_and(|b| b.contains("brew install dialecticch/orbit/"))
            {
                out.push(
                    path.strip_prefix(root)
                        .unwrap()
                        .to_string_lossy()
                        .to_string(),
                );
            }
        }
    }
    let mut files = Vec::new();
    walk(&root, &root, &mut files);
    for must in [
        "README.md",
        "packaging/homebrew/TAP-README.md",
        ".github/workflows/release.yml",
        "packaging/homebrew/sync-tap.sh",
    ] {
        assert!(
            files.iter().any(|f| f == must),
            "{must} no longer documents the install? {files:?}"
        );
    }
    for rel in &files {
        let body = std::fs::read_to_string(root.join(rel)).unwrap();
        let lines: Vec<&str> = body.lines().collect();
        for (i, line) in lines.iter().enumerate() {
            let t = line.trim_start();
            let Some(formula) = t.strip_prefix("brew install dialecticch/orbit/") else {
                continue;
            };
            let formula: String = formula
                .chars()
                .take_while(|c| c.is_ascii_alphanumeric() || *c == '-')
                .collect();
            let trust = format!("brew trust --formula dialecticch/orbit/{formula}");
            let window = &lines[i.saturating_sub(3)..i];
            assert!(
                window.iter().any(|l| l.contains(&trust)),
                "{rel}:{}: `brew install …/{formula}` without `{trust}` just before it",
                i + 1
            );
        }
        assert!(
            body.contains("older Homebrew") || !body.contains("brew trust"),
            "{rel}: say that older Homebrew without `trust` skips that line"
        );
    }
}

/// No formula doc still says the formulas `conflicts_with` each other, and the
/// write caveat's pointer to the read-only build says to uninstall first.
#[test]
fn the_switch_between_builds_is_documented_as_uninstall_first() {
    let root = repo_root();
    let readme = std::fs::read_to_string(root.join("packaging/homebrew/README.md")).unwrap();
    assert!(
        !readme.contains("conflicts_with"),
        "packaging/homebrew/README.md still describes conflicts_with"
    );
    let rw = std::fs::read_to_string(root.join("packaging/homebrew/orbit-mcp.rb")).unwrap();
    let flat = rw.split_whitespace().collect::<Vec<_>>().join(" ");
    assert!(
        flat.contains(
            "Reporting-only? Run `brew uninstall orbit-mcp` first, then install dialecticch/orbit/orbit-mcp-readonly."
        ),
        "the write caveat must say to uninstall orbit-mcp before installing the read-only build"
    );
}

/// The Linux WRITE tarball carries the pinned stock anvil; the read-only tarball
/// stays lean because it is archived before any simulator is staged.
#[test]
fn the_linux_write_tarball_bundles_stock_anvil_after_the_readonly_archive() {
    let step = release_step_script("Package");
    let at = |needle: &str| {
        step.find(needle)
            .unwrap_or_else(|| panic!("Package step lost `{needle}`:\n{step}"))
    };
    let ro = at("tar -cJf \"dist/orbit-mcp-readonly-${TRIPLE}.tar.xz\"");
    let stock = at("./scripts/stage-stock-anvil.sh \"$PWD\" \"$TRIPLE\"");
    let rw = at("tar -cJf \"dist/orbit-mcp-${TRIPLE}.tar.xz\"");
    assert!(
        ro < stock && stock < rw,
        "order must be read-only tar, stage, write tar"
    );
    assert!(step.contains("if [ \"$TRIPLE\" = \"x86_64-unknown-linux-gnu\" ]; then"));

    let out = std::process::Command::new("bash")
        .arg(repo_root().join("scripts/stage-stock-anvil.sh"))
        .arg(std::env::temp_dir())
        .arg("aarch64-apple-darwin")
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(2), "non-Linux triples are refused");

    // The identity check matches the full pinned commit, and the updater
    // re-verifies the stock anvil's receipt like Base Anvil's before swapping.
    let stage = std::fs::read_to_string(repo_root().join("scripts/stage-stock-anvil.sh")).unwrap();
    assert!(
        stage.contains("grep -Fq -- \"${STOCK_ANVIL_COMMIT}\""),
        "full 40-char commit"
    );
    let su = std::fs::read_to_string(repo_root().join("scripts/self-update.sh")).unwrap();
    assert!(
        su.contains("share/anvil/BUILD-INFO")
            && su.contains("bundled stock anvil checksum mismatch"),
        "self-update must verify the bundled stock anvil"
    );
    let env = std::fs::read_to_string(repo_root().join("packaging/stock-anvil.env")).unwrap();
    for key in [
        "STOCK_ANVIL_TAG=v",
        "STOCK_ANVIL_COMMIT=",
        "STOCK_ANVIL_LINUX_SHA256=",
    ] {
        assert!(env.contains(key), "{key} missing from the pin");
    }
    for f in ["LICENSE-MIT", "LICENSE-APACHE"] {
        assert!(
            repo_root()
                .join("packaging/licenses/anvil")
                .join(f)
                .is_file(),
            "{f}: the bundled binary ships with its licence"
        );
    }
}

/// The Studio package check downloads Orbit from the PUBLIC dist repo with no
/// token. That works only while the read-only Linux tarball is built and
/// uploaded there on every tag.
#[test]
fn the_packages_gate_asset_is_published_publicly() {
    let package = release_step_script("Package");
    assert!(package.contains(
        "tar -cJf \"dist/orbit-mcp-readonly-${TRIPLE}.tar.xz\" orbit-mcp-readonly share"
    ));
    let publish = release_step_script("Publish binaries to the public distribution repo");
    assert!(
        publish.contains("gh release upload \"$GITHUB_REF_NAME\" --repo \"$DIST_REPO\" --clobber")
            && publish.contains("dist/orbit-mcp-*.tar.xz dist/SHA256SUMS dist/BUILD-INFO"),
        "every tarball, the read-only Linux one included, goes to the public repo:\n{publish}"
    );
    let wf = std::fs::read_to_string(repo_root().join(".github/workflows/release.yml")).unwrap();
    assert!(
        wf.contains("x86_64-unknown-linux-gnu"),
        "the Linux leg is still built"
    );
}

/// The Install section names the stable version. A release candidate's version
/// belongs to "Trying a release candidate" only; re-stamping the whole file must
/// not put it in both.
#[test]
fn testing_guide_install_section_names_no_release_candidate() {
    let doc = std::fs::read_to_string(repo_root().join("docs/TESTING.md")).unwrap();
    let install = doc
        .split_once("\n## Install\n")
        .expect("an Install section")
        .1
        .split_once("\n## Trying a release candidate")
        .expect("a Trying a release candidate section")
        .0;
    let install = install.split("\n## Upgrade").next().unwrap();
    assert!(
        !install.contains("-rc."),
        "a release candidate version in the Install section:\n{install}"
    );
    assert!(
        install.contains("(the current stable version)"),
        "the Install section must name the stable version"
    );
    assert!(install.contains("Trying a release candidate"));
}

/// The example tag is the release candidate being sent.
#[test]
fn testing_guide_candidate_tag_is_this_release() {
    let version = env!("CARGO_PKG_VERSION");
    if !version.contains("-rc.") {
        return;
    }
    let doc = std::fs::read_to_string(repo_root().join("docs/TESTING.md")).unwrap();
    let want = format!("TAG=v{version}");
    assert!(doc.contains(&want), "docs/TESTING.md must carry `{want}`");
}

// ───────────── no dark tests: every ignored test runs somewhere ──────
//
// Every ignored test under tests/ must be run by a workflow or script (by exact
// name, by a filter that matches it, or by its whole file), or be a named
// harness below with the reason it cannot run unattended.

/// Ignored tests that are harnesses, not regression tests: they need inputs an
/// operator supplies (artifacts, approved RPCs, checkouts) and refuse loudly
/// without them, so a nightly could only run them vacuously.
const IGNORED_HARNESSES: &[(&str, &str, &str)] = &[
    (
        "ref_align_root",
        "the_aligned_pair_composes_the_same_root",
        "fetches the public integration repositories at two revisions; run by hand when packages that share an integrations source are republished",
    ),
    (
        "approval_candidate_compile",
        "*",
        "needs an operator's isolated producer overlay and output paths",
    ),
    (
        "dashboard_package_preview",
        "*",
        "needs an explicit verified offline integrations checkout",
    ),
    (
        "operational_pipeline_fork",
        "*",
        "needs a frozen candidate and controller-prepared WALLED/G1 profiles",
    ),
    (
        "base_b20_fork",
        "*",
        "needs a pinned Base Anvil build, an archive RPC and an exact route artifact",
    ),
    (
        "gas_top_up_package",
        "*",
        "needs an explicit unsigned manifest, staged source and disposable fixture",
    ),
    (
        "morpho_borrow_trace",
        "*",
        "a diagnostic dump of command words, not an assertion test",
    ),
    (
        "e2e_two_transfers",
        "*",
        "the 0.1.4 acceptance walk: needs Orbit's own Base anvil (ORBIT_E2E_BASE_ANVIL) and an archive RPC; its step-3 screens need a browser",
    ),
    (
        "e2e_quick_setup",
        "walled::",
        "needs approved RPCs, signed manifest snapshots and pinned integrations (RC23_*)",
    ),
    (
        "fixture_curator",
        "generate::",
        "the fixture generator; scripts/resign-fixtures.sh runs it",
    ),
];

/// (file, module path within the test binary, fn name) of every ignored test.
fn ignored_tests() -> Vec<(String, String, String)> {
    let mut out = Vec::new();
    let tests = repo_root().join("tests");
    let mut files: Vec<(String, String, PathBuf)> = Vec::new();
    for e in std::fs::read_dir(&tests).unwrap().flatten() {
        let p = e.path();
        if p.extension().is_some_and(|x| x == "rs") {
            let stem = p.file_stem().unwrap().to_string_lossy().to_string();
            files.push((stem, String::new(), p));
        } else if p.is_dir() && p.join("main.rs").is_file() {
            let bin = p.file_name().unwrap().to_string_lossy().to_string();
            for m in std::fs::read_dir(&p).unwrap().flatten() {
                let mp = m.path();
                let stem = mp.file_stem().unwrap().to_string_lossy().to_string();
                let module = if stem == "main" {
                    String::new()
                } else {
                    format!("{stem}::")
                };
                files.push((bin.clone(), module, mp));
            }
        }
    }
    for (bin, module, path) in files {
        let src = std::fs::read_to_string(&path).unwrap();
        let lines: Vec<&str> = src.lines().collect();
        let mut nested = String::new();
        for (i, line) in lines.iter().enumerate() {
            let t = line.trim_start();
            if let Some(rest) = t.strip_prefix("mod ")
                && (line.starts_with("mod ") || line.starts_with("pub mod "))
            {
                nested = format!("{}::", rest.trim_end_matches(" {").trim());
            }
            if !t.starts_with("#[ignore") {
                continue;
            }
            let name = lines[i + 1..]
                .iter()
                .find_map(|l| {
                    let l = l.trim_start();
                    let l = l.strip_prefix("pub ").unwrap_or(l);
                    let l = l.strip_prefix("async ").unwrap_or(l);
                    l.strip_prefix("fn ")
                        .map(|r| r.split(['(', '<']).next().unwrap().to_string())
                })
                .expect("an ignored test names its fn");
            let module = if line.starts_with("    ") {
                format!("{module}{nested}")
            } else {
                module.clone()
            };
            out.push((bin.clone(), module, name));
        }
    }
    out
}

/// One `cargo test … --ignored` invocation: the test binary, the libtest
/// filters, and whether they must match exactly.
#[derive(Debug, Clone, PartialEq)]
struct IgnoredRun {
    bin: String,
    filters: Vec<String>,
    exact: bool,
}

impl IgnoredRun {
    /// Whether this invocation runs the test at `path` (module path + name):
    /// libtest's own rule. With `--exact` a filter must equal the full path;
    /// without it a filter is a substring; no filter runs every test.
    fn runs(&self, bin: &str, path: &str) -> bool {
        self.bin == bin
            && (self.filters.is_empty()
                || self.filters.iter().any(|f| {
                    if self.exact {
                        f == path
                    } else {
                        path.contains(f.as_str())
                    }
                }))
    }
}

/// Cargo options that take a value (so the next token is not a filter).
const CARGO_VALUE_FLAGS: &[&str] = &[
    "--test",
    "--features",
    "-F",
    "-p",
    "--package",
    "--bin",
    "--example",
    "--bench",
    "--target",
    "--target-dir",
    "--manifest-path",
    "-j",
    "--jobs",
    "--profile",
    "--color",
    "--message-format",
    "--config",
    "-Z",
];
/// libtest options that take a separate value.
const LIBTEST_VALUE_FLAGS: &[&str] = &[
    "--skip",
    "--test-threads",
    "--format",
    "--logfile",
    "--color",
    "-Z",
];

/// Shell commands in `script`: comments dropped, continuations joined.
fn shell_commands(script: &str) -> Vec<String> {
    let joined = script.replace("\\\n", " ");
    joined
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.starts_with('#'))
        .flat_map(|l| l.split(" && ").map(str::to_string).collect::<Vec<_>>())
        // A pipe, a list separator, a redirect or a trailing comment ends
        // the command: what follows is never a libtest filter.
        .map(|c| {
            let end = [" | ", " ; ", "; ", " > ", " >> ", " 2>", " #"]
                .iter()
                .filter_map(|sep| c.find(sep))
                .min()
                .unwrap_or(c.len());
            c[..end].trim().to_string()
        })
        .collect()
}

/// Parse one shell command. `t --test …` is the fork-dark runner, which always
/// passes `--exact`.
fn parse_ignored_run(cmd: &str) -> Option<IgnoredRun> {
    let toks: Vec<&str> = cmd
        .split_whitespace()
        .map(|t| t.trim_matches('"'))
        .collect();
    // `cargo test` may follow a wrapper (`scripts/nightly-retry.sh name --`).
    let (rest, runner_exact) = if let ["t", rest @ ..] = toks.as_slice()
        && rest.first() == Some(&"--test")
    {
        (rest, true)
    } else {
        let at = toks.windows(2).position(|w| w == ["cargo", "test"])?;
        (&toks[at + 2..], false)
    };
    let split = rest.iter().position(|t| *t == "--").unwrap_or(rest.len());
    let (cargo_args, libtest_args) = (&rest[..split], rest.get(split + 1..).unwrap_or(&[]));
    if !libtest_args.contains(&"--ignored") && !libtest_args.contains(&"--include-ignored") {
        return None;
    }
    let mut bin = None;
    let mut filters = Vec::new();
    let mut i = 0;
    while i < cargo_args.len() {
        let t = cargo_args[i];
        if t == "--test" {
            bin = cargo_args.get(i + 1).map(|b| b.to_string());
            i += 2;
        } else if CARGO_VALUE_FLAGS.contains(&t) {
            i += 2;
        } else if t.starts_with('-') {
            i += 1;
        } else {
            filters.push(t.to_string());
            i += 1;
        }
    }
    let mut i = 0;
    while i < libtest_args.len() {
        let t = libtest_args[i];
        if LIBTEST_VALUE_FLAGS.contains(&t) {
            i += 2;
        } else if t.starts_with('-') {
            i += 1;
        } else {
            filters.push(t.to_string());
            i += 1;
        }
    }
    let bin = bin.filter(|b| !b.contains('$'))?;
    if filters.iter().any(|f| f.contains('$')) {
        return None;
    }
    Some(IgnoredRun {
        bin,
        filters,
        exact: runner_exact || libtest_args.contains(&"--exact"),
    })
}

/// The `run:` blocks of a workflow, skipping steps whose `if:` is literally
/// false and YAML comment lines. Indentation-based: a block scalar (`|`/`>`)
/// runs until a line indented no deeper than its key.
fn workflow_run_blocks(yaml: &str) -> Vec<String> {
    let lines: Vec<&str> = yaml.lines().collect();
    let indent = |l: &str| l.len() - l.trim_start().len();
    let mut blocks = Vec::new();
    let mut i = 0;
    while i < lines.len() {
        let line = lines[i];
        let t = line.trim_start();
        let key = t.strip_prefix("- ").unwrap_or(t);
        if let Some(value) = key.strip_prefix("run:") {
            let key_indent = indent(line) + (t.len() - key.len());
            // The step's own `if:`: same step, any sibling key line.
            let step_start = (0..=i)
                .rev()
                .find(|&j| lines[j].trim_start().starts_with("- "))
                .unwrap_or(i);
            let mut step_end = i + 1;
            while step_end < lines.len()
                && (lines[step_end].trim().is_empty()
                    || indent(lines[step_end]) > indent(lines[step_start]))
            {
                step_end += 1;
            }
            let is_false = |l: &str| {
                let k = l.trim_start().trim_start_matches("- ");
                k == "if: false" || k == "if: ${{ false }}"
            };
            // The step's own `if:`, or its job's (a key at the job's indent,
            // between the job header and `steps:`).
            let job_start = (0..step_start)
                .rev()
                .find(|&j| {
                    let l = lines[j];
                    indent(l) == 2 && l.trim_end().ends_with(':') && !l.trim().starts_with('#')
                })
                .unwrap_or(0);
            let disabled = lines[step_start..step_end].iter().any(|l| is_false(l))
                || lines[job_start..step_start]
                    .iter()
                    .any(|l| indent(l) == 4 && is_false(l));
            let value = value.trim();
            let mut body = String::new();
            if value.starts_with('|') || value.starts_with('>') {
                let mut j = i + 1;
                while j < lines.len()
                    && (lines[j].trim().is_empty() || indent(lines[j]) > key_indent)
                {
                    body.push_str(lines[j]);
                    body.push('\n');
                    j += 1;
                }
                i = j;
            } else {
                body.push_str(value);
                i += 1;
            }
            if !disabled {
                blocks.push(body);
            }
            continue;
        }
        i += 1;
    }
    blocks
}

/// Scripts a block calls (`./scripts/x.sh`, `scripts/x.sh`, `bash scripts/x.sh`).
fn called_scripts(block: &str) -> Vec<String> {
    shell_commands(block)
        .iter()
        .flat_map(|c| c.split_whitespace().map(str::to_string).collect::<Vec<_>>())
        .filter_map(|t| {
            let t = t.trim_matches('"').trim_start_matches("./");
            (t.starts_with("scripts/") && t.ends_with(".sh")).then(|| t.to_string())
        })
        .collect()
}

/// Every reachable `--ignored` invocation: reachable workflow `run:` steps,
/// plus scripts those steps call (followed transitively). `read` maps a
/// repo-relative script path to its text.
fn reachable_ignored_runs(
    workflows: &[String],
    read: &dyn Fn(&str) -> Option<String>,
) -> Vec<IgnoredRun> {
    let mut runs = Vec::new();
    let mut queue: Vec<String> = Vec::new();
    for wf in workflows {
        for block in workflow_run_blocks(wf) {
            runs.extend(
                shell_commands(&block)
                    .iter()
                    .filter_map(|c| parse_ignored_run(c)),
            );
            queue.extend(called_scripts(&block));
        }
    }
    let mut seen = std::collections::BTreeSet::new();
    while let Some(script) = queue.pop() {
        if !seen.insert(script.clone()) {
            continue;
        }
        if let Some(text) = read(&script) {
            runs.extend(
                shell_commands(&text)
                    .iter()
                    .filter_map(|c| parse_ignored_run(c)),
            );
            queue.extend(called_scripts(&text));
        }
    }
    runs
}

fn repo_ignored_runs() -> Vec<IgnoredRun> {
    let mut workflows = Vec::new();
    for e in std::fs::read_dir(repo_root().join(".github/workflows"))
        .unwrap()
        .flatten()
    {
        if e.path()
            .extension()
            .is_some_and(|x| x == "yml" || x == "yaml")
        {
            workflows.push(std::fs::read_to_string(e.path()).unwrap());
        }
    }
    reachable_ignored_runs(&workflows, &|p| {
        std::fs::read_to_string(repo_root().join(p)).ok()
    })
}

#[test]
fn every_ignored_test_runs_in_a_workflow_or_is_a_named_harness() {
    let runs = repo_ignored_runs();
    let tests = ignored_tests();
    assert!(
        tests.len() > 40,
        "the scan found only {} ignored tests",
        tests.len()
    );
    let dark: Vec<String> = tests
        .iter()
        .filter(|(bin, module, name)| {
            let path = format!("{module}{name}");
            let harness = IGNORED_HARNESSES
                .iter()
                .any(|(b, m, _)| b == bin && (*m == "*" || path.starts_with(m)));
            !harness && !runs.iter().any(|r| r.runs(bin, &path))
        })
        .map(|(b, m, n)| format!("{b}: {m}{n}"))
        .collect();
    assert!(
        dark.is_empty(),
        "ignored tests no reachable workflow step or called script runs (add them to the \
         nightly fork-dark job, or name them as a harness with the reason):\n  {}",
        dark.join("\n  ")
    );
}

/// The guard's four false-green paths, each pinned red.
#[test]
fn the_dark_test_guard_has_no_false_greens() {
    let covers = |wf: &str, scripts: &[(&str, &str)], bin: &str, path: &str| {
        let scripts: Vec<(String, String)> = scripts
            .iter()
            .map(|(a, b)| (a.to_string(), b.to_string()))
            .collect();
        reachable_ignored_runs(&[wf.to_string()], &|p| {
            scripts.iter().find(|(n, _)| n == p).map(|(_, t)| t.clone())
        })
        .iter()
        .any(|r| r.runs(bin, path))
    };
    // 1. A flag before the filter is not "no filter".
    let wf = "jobs:\n  j:\n    steps:\n      - run: cargo test --test x --features write -- --ignored one_name\n";
    assert!(covers(wf, &[], "x", "one_name"));
    assert!(
        !covers(wf, &[], "x", "another_name"),
        "a flag before the filter ran the whole file"
    );
    let wf = "jobs:\n  j:\n    steps:\n      - run: cargo test --features write --test x one_name -- --ignored\n";
    assert!(!covers(wf, &[], "x", "another_name"));
    // 2. Comments count for nothing, YAML or shell.
    let wf = "jobs:\n  j:\n    steps:\n      # - run: cargo test --test x -- --ignored\n      - run: |\n          # cargo test --test x -- --ignored\n          echo hi\n";
    assert!(
        !covers(wf, &[], "x", "anything"),
        "a comment counted as a run"
    );
    // 3. --exact (and the t runner) match the whole path, not a substring.
    let wf = "jobs:\n  j:\n    steps:\n      - run: cargo test --test x e2e_policy_scenarios -- --ignored --exact\n";
    assert!(covers(wf, &[], "x", "e2e_policy_scenarios"));
    assert!(
        !covers(wf, &[], "x", "e2e_policy_scenarios_v2"),
        "--exact matched a prefix"
    );
    let wf = "jobs:\n  j:\n    steps:\n      - run: |\n          t --test x e2e_policy_scenarios -- --ignored\n";
    assert!(
        !covers(wf, &[], "x", "e2e_policy_scenarios_v2"),
        "the t runner is exact"
    );
    // ... while without --exact libtest really does run every substring match.
    let wf = "jobs:\n  j:\n    steps:\n      - run: cargo test --test x slow_chain -- --ignored\n";
    assert!(covers(wf, &[], "x", "slow_chain::a_test"));
    // A wrapper in front of cargo is still the same invocation.
    let wf = "jobs:\n  j:\n    steps:\n      - run: ./scripts/nightly-retry.sh n -- cargo test --test x one -- --ignored --exact\n";
    assert!(covers(wf, &[], "x", "one"));
    assert!(!covers(wf, &[], "x", "one_more"));
    // Pipes, redirects and trailing comments are not filters.
    for line in [
        "cargo test --test x -- --ignored | tee log",
        "cargo test --test x -- --ignored > log",
        "cargo test --test x -- --ignored # log",
    ] {
        let wf = format!("jobs:\n  j:\n    steps:\n      - run: {line}\n");
        assert!(
            covers(&wf, &[], "x", "any_test"),
            "{line}: the whole file runs"
        );
        let run = reachable_ignored_runs(&[wf], &|_| None);
        assert!(run.iter().all(|r| r.filters.is_empty()), "{line}: {run:?}");
    }
    // A job-level `if: false` disables its steps.
    let wf =
        "jobs:\n  j:\n    if: false\n    steps:\n      - run: cargo test --test x -- --ignored\n";
    assert!(!covers(wf, &[], "x", "any_test"), "a disabled job counted");
    // 4. A script counts only when a reachable step calls it.
    let script = ("scripts/s.sh", "cargo test --test x -- --ignored\n");
    let silent = "jobs:\n  j:\n    steps:\n      - run: echo nothing\n";
    assert!(
        !covers(silent, &[script], "x", "t1"),
        "an uncalled script counted"
    );
    let calls = "jobs:\n  j:\n    steps:\n      - run: ./scripts/s.sh\n";
    assert!(covers(calls, &[script], "x", "t1"));
    let disabled = "jobs:\n  j:\n    steps:\n      - if: false\n        run: ./scripts/s.sh\n";
    assert!(
        !covers(disabled, &[script], "x", "t1"),
        "a disabled step counted"
    );
}

// ───────────── nightly signal: retry only network failures ───────

/// Run `scripts/nightly-retry.sh` on a fake step. `first` is printed (and the
/// step fails) on the first attempt; `second` on any later attempt, which
/// passes when `second_ok`. Returns (class, attempts).
fn retry_case(first: &str, second: &str, second_ok: bool) -> (String, usize) {
    let dir = tempfile::tempdir().unwrap();
    let count = dir.path().join("count");
    std::fs::write(&count, "0").unwrap();
    std::fs::write(dir.path().join("first.txt"), first).unwrap();
    std::fs::write(dir.path().join("second.txt"), second).unwrap();
    let step = dir.path().join("step.sh");
    std::fs::write(
        &step,
        format!(
            "n=$(cat {c}); echo $((n+1)) > {c}\n\
             if [ \"$n\" = 0 ]; then cat {d}/first.txt; exit 1; fi\n\
             cat {d}/second.txt; exit {code}\n",
            c = count.display(),
            d = dir.path().display(),
            code = if second_ok { 0 } else { 1 },
        ),
    )
    .unwrap();
    let out = std::process::Command::new("bash")
        .arg(repo_root().join("scripts/nightly-retry.sh"))
        .args(["case", "--", "bash"])
        .arg(&step)
        .env("NIGHTLY_CLASS_DIR", dir.path())
        .env("GITHUB_STEP_SUMMARY", dir.path().join("summary"))
        .output()
        .unwrap();
    let _ = out;
    let class = std::fs::read_to_string(dir.path().join("case.class")).unwrap();
    let attempts = std::fs::read_to_string(&count)
        .unwrap()
        .trim()
        .parse()
        .unwrap();
    (class.trim().to_string(), attempts)
}

#[test]
fn the_retry_helper_retries_only_network_shaped_failures() {
    let noise = "WARN rpc failover: HTTP error 429 rate limit exceeded\n\
                 WARN fork source: Connection refused";
    // An assertion failure in a log full of RPC noise: never retried.
    let assertion = format!(
        "{noise}\nthread 'policy' panicked at tests/e2e_policy.rs:602:5:\n\
         assertion `left == right` failed: policy\n  left: \"allow\"\n right: \"deny\""
    );
    assert_eq!(retry_case(&assertion, "ok", true), ("test".into(), 1));
    // Even when the assertion message quotes an RPC error.
    let quoted = "thread 't' panicked at a.rs:1:1:\nassertion failed: got HTTP error 429";
    assert_eq!(retry_case(quoted, "ok", true), ("test".into(), 1));
    // A failing step whose only network words are noise, not its error.
    let step_noise = format!("{noise}\nerror: test failed, to rerun pass `--test x`");
    assert_eq!(retry_case(&step_noise, "ok", true), ("test".into(), 1));
    // A panic that IS a network error: retried once.
    let net =
        "thread 't' panicked at a.rs:1:1:\nRpc(\"HTTP error 429 with body: rate limit exceeded\")";
    assert_eq!(retry_case(net, "ok", true), ("flaky".into(), 2));
    assert_eq!(retry_case(net, net, false), ("network".into(), 2));
    // A fork source that says "rate limited" (JSON-RPC -32005).
    let limited = "thread 't' panicked at a.rs:1:1:\nfailed at: [\"bridge: Max retries exceeded server returned an error response: error code -32005: rate limited\"]";
    assert_eq!(retry_case(limited, "ok", true), ("flaky".into(), 2));
    // Network first, then a real failure: a test failure.
    let then_assert = "thread 't' panicked at a.rs:1:1:\nassertion `left == right` failed";
    assert_eq!(retry_case(net, then_assert, false), ("test".into(), 2));
}

/// A step whose test binary dies and leaves a child holding its stderr (an
/// aborted fork test orphans anvil) must end with the binary, not with the child;
/// a step that never ends is stopped at the step timeout.
#[test]
fn the_retry_helper_never_waits_on_an_orphan_and_stops_a_hung_step() {
    let run = |script: &str, timeout: &str| {
        let dir = tempfile::tempdir().unwrap();
        let started = std::time::Instant::now();
        let out = std::process::Command::new("bash")
            .arg(repo_root().join("scripts/nightly-retry.sh"))
            .args(["case", "--", "bash", "-c", script])
            .env("NIGHTLY_CLASS_DIR", dir.path())
            .env("NIGHTLY_STEP_TIMEOUT_S", timeout)
            .env("GITHUB_STEP_SUMMARY", dir.path().join("summary"))
            .output()
            .unwrap();
        let class = std::fs::read_to_string(dir.path().join("case.class")).unwrap();
        (
            started.elapsed(),
            class.trim().to_string(),
            String::from_utf8_lossy(&out.stdout).to_string(),
        )
    };
    // The orphan sleeps 60 s holding the step's stdout/stderr.
    let (took, class, out) = run("echo started; sleep 60 & exit 1", "600");
    assert!(took.as_secs() < 30, "waited on the orphan: {took:?}");
    assert_eq!(class, "test");
    assert!(out.contains("started"), "the log still streams: {out}");
    // A hung step: stopped at the timeout, a test failure, never retried.
    let (took, class, out) = run("sleep 60", "2");
    assert!(took.as_secs() < 30, "the timeout did not stop it: {took:?}");
    assert_eq!(class, "test");
    assert!(out.contains("timed out after 2s"), "{out}");
}
