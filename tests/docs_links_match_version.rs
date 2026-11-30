//! The docs links in the guides and the server instructions point at this
//! release's frozen docs version (the package version without a pre-release
//! suffix). Bump them at each cut, after the docs site publishes that version.

const BASE: &str = "https://docs.orbit.dialectic.com/";

#[test]
fn docs_links_name_this_release() {
    let version = env!("CARGO_PKG_VERSION");
    let release = version.split('-').next().unwrap();
    let want = format!("{BASE}{release}/");
    let root = env!("CARGO_MANIFEST_DIR");
    let mut checked = 0;
    let mut files: Vec<std::path::PathBuf> = std::fs::read_dir(format!("{root}/skills"))
        .unwrap()
        .map(|e| e.unwrap().path().join("SKILL.md"))
        .filter(|p| p.exists())
        .collect();
    files.push(format!("{root}/src/tools/mod.rs").into());
    for f in files {
        let text = std::fs::read_to_string(&f).unwrap();
        for (i, _) in text.match_indices(BASE) {
            let rest = &text[i..];
            assert!(
                rest.starts_with(&want),
                "{} links docs for another version: {}",
                f.display(),
                &rest[..rest.find([' ', ')', '\n']).unwrap_or(rest.len())]
            );
            checked += 1;
        }
    }
    assert!(
        checked >= 12,
        "expected the guide footers and the instructions line, saw {checked}"
    );
}
