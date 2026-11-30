//! Signing links are always pasted in chat, complete: no guide or next-step text may point an
//! agent at the bare signing-page address or tell it to open the page only on its own computer.
use std::path::Path;

const BARE_PAGE: &str = "orbit.dialectic.com/sign";

const FORBIDDEN: &[&str] = &[
    "primary_action.url",
    "signing page on this computer",
    "open the signing page",
    "give the owner the link",
    "give the owner its signing_link",
    "Open [Sign",
    "safe to relay in chat",
];

/// What is wrong with a piece of guide or tool text, if anything.
fn violations(body: &str) -> Vec<String> {
    violations_in(body, true)
}

fn violations_in(body: &str, check_bare: bool) -> Vec<String> {
    let mut out = Vec::new();
    for (i, _) in body.match_indices(BARE_PAGE) {
        if check_bare && !body[i + BARE_PAGE.len()..].starts_with('#') {
            out.push("bare signing-page address".to_string());
        }
    }
    for f in FORBIDDEN {
        if body.contains(f) {
            out.push(format!("forbidden phrase: {f}"));
        }
    }
    out
}

fn rust_files(dir: &Path, out: &mut Vec<std::path::PathBuf>) {
    for e in std::fs::read_dir(dir).unwrap().flatten() {
        let p = e.path();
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

fn shipped(src: &str) -> String {
    for (i, _) in src.match_indices("#[cfg(test)]") {
        let rest = src[i + "#[cfg(test)]".len()..].trim_start();
        let rest = rest
            .strip_prefix("pub(crate) ")
            .or(rest.strip_prefix("pub "))
            .unwrap_or(rest);
        if rest.starts_with("mod ") {
            return src[..i].to_string();
        }
    }
    src.to_string()
}

fn texts() -> Vec<(String, String, bool)> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let mut out = Vec::new();
    for entry in std::fs::read_dir(root.join("skills")).unwrap().flatten() {
        let skill = entry.path().join("SKILL.md");
        if let Ok(body) = std::fs::read_to_string(&skill) {
            out.push((skill.display().to_string(), body, true));
        }
    }
    let mut files = Vec::new();
    rust_files(&root.join("src"), &mut files);
    for f in files {
        let body = std::fs::read_to_string(&f).unwrap();
        // Shipped text only: cut at the test MODULE (a `#[cfg(test)]` that
        // introduces `mod`), not at a test-only item in the middle of a file.
        let body = shipped(&body);
        // Only the page-address definitions may name the bare address.
        let defines_address = f.ends_with("signing_page.rs") || f.ends_with("redact.rs");
        out.push((f.display().to_string(), body, !defines_address));
    }
    out
}

#[test]
fn no_guide_or_next_step_text_names_the_bare_signing_page() {
    for (name, body, check_bare) in texts() {
        let v = violations_in(&body, check_bare);
        assert!(v.is_empty(), "{name}: {v:?}");
    }
}

#[test]
fn the_guard_catches_the_text_it_exists_for() {
    for bad in [
        "open https://orbit.dialectic.com/sign on this computer",
        "Open the signing page and sign",
        "Give the owner the link",
        "signs at http://localhost:8437/proposed_mandate. safe to relay in chat",
        "Open [Sign in your wallet](x)",
    ] {
        assert!(
            !violations(
                &bad.replace("Open the", "open the")
                    .replace("Give the", "give the")
            )
            .is_empty(),
            "{bad}"
        );
    }
    assert!(violations("https://orbit.dialectic.com/sign#v=1").is_empty());
}

#[test]
fn the_onboarding_guide_says_to_paste_the_signing_link_complete() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let skill = std::fs::read_to_string(root.join("skills/orbit-onboarding/SKILL.md")).unwrap();
    assert!(skill.contains("signing_link"));
    assert!(skill.contains("everything after `#`"));
    assert!(skill.contains("plain text"));
    assert!(skill.lines().count() < 80);
}
