//! The one switch for the loopback fixture curator.
//!
//! A paid package's access must be granted by its issuer over `https`. Unit
//! tests, and a binary built with the TEST-ONLY cargo feature
//! `acceptance-fixtures`, may also take that grant from a plain-`http`
//! curator on the loopback address (`127.0.0.1` or `::1`), which is where the
//! fixture curator (`tests/fixtures/curator/serve.py`) runs. Nothing else
//! changes: the curator key is still pinned in config, every manifest is
//! still signature-checked, and the issuer must still answer for the exact
//! Safe and tier.
//!
//! The feature is off by default and never in a release artifact:
//! `scripts/assert-no-acceptance-fixtures.sh` fails any binary carrying
//! [`MARKER`], and release.yml runs it on every shipped binary.

/// True in unit tests and in an `acceptance-fixtures` build; false in every
/// release build.
pub const fn loopback_curator_allowed() -> bool {
    cfg!(test) || cfg!(feature = "acceptance-fixtures")
}

/// Whether `url` is a plain-`http` curator on the loopback address that this
/// build may take a paid-package grant from. `localhost` is not accepted: a
/// name can resolve elsewhere.
pub fn is_allowed_loopback_curator(url: &reqwest::Url) -> bool {
    loopback_curator_allowed()
        && url.scheme() == "http"
        // The parser normalises the address (`127.1` reads `127.0.0.1`,
        // `[0:0::1]` reads `[::1]`), so the exact strings are the test.
        && matches!(url.host_str(), Some("127.0.0.1" | "[::1]"))
}

/// The TEST-ONLY environment variable that points Orbit's reference
/// connections (the compiled-in public endpoints it checks facts, prices and
/// receipts against) at local forks, so a module action can run on a fork
/// whose Safe the real network has never seen. Format:
/// `base=http://127.0.0.1:18645,http://127.0.0.1:18685;mainnet=http://127.0.0.1:18646`.
///
/// Read only by an `acceptance-fixtures` build ([`reference_override`]); a
/// release build never reads it. It comes from the process environment
/// alone: no config key, owner-page request or agent tool argument reaches
/// it. Every URL must be plain `http` on `127.0.0.1` or `[::1]`; one that is
/// not voids the whole override for that run, which then has no reference at
/// all (fail closed: never the public list, never a partial list).
pub const REFERENCE_OVERRIDE_ENV: &str = "ORBIT_TEST_REFERENCE_RPCS";

/// Whether this build may take [`REFERENCE_OVERRIDE_ENV`] at all. Unlike
/// [`loopback_curator_allowed`], unit tests do not count: they set their
/// references per thread, and a plain `cargo test` proves the release
/// behaviour (`reference_override_is_off_without_the_feature`).
pub const fn reference_override_allowed() -> bool {
    cfg!(feature = "acceptance-fixtures")
}

/// The override for `chain` (already canonical, e.g. `base`), from `raw`
/// (the variable's value). `None`: no override, the compiled-in list
/// applies. `Some(empty)`: an override was given but is not all loopback, so
/// this chain has no reference.
pub fn parse_reference_override(
    allowed: bool,
    raw: Option<&str>,
    chain: &str,
) -> Option<Vec<String>> {
    if !allowed {
        return None;
    }
    let raw = raw?.trim();
    if raw.is_empty() {
        return None;
    }
    let mut out = None;
    for entry in raw.split(';').map(str::trim).filter(|e| !e.is_empty()) {
        let Some((key, urls)) = entry.split_once('=') else {
            return Some(Vec::new());
        };
        let mut list = Vec::new();
        for url in urls.split(',').map(str::trim).filter(|u| !u.is_empty()) {
            match reqwest::Url::parse(url) {
                Ok(u)
                    if u.scheme() == "http"
                        && matches!(u.host_str(), Some("127.0.0.1" | "[::1]")) =>
                {
                    list.push(url.to_string());
                }
                _ => return Some(Vec::new()),
            }
        }
        if key.trim() == chain {
            out = Some(list);
        }
    }
    out
}

/// The reference override for `chain` in this process, if this build allows
/// one ([`reference_override_allowed`]) and the environment names it.
pub fn reference_override(chain: &str) -> Option<Vec<String>> {
    // The variable is read in this block alone, compiled only into an
    // `acceptance-fixtures` build: a release binary holds no reader for it
    // (and the release gate checks its bytes for the name).
    // In a test build the compiled-in public references are never used: a chain the variable
    // doesn't name (or no variable at all) has no reference, as a non-loopback list already does.
    #[cfg(feature = "acceptance-fixtures")]
    {
        let raw = std::env::var(REFERENCE_OVERRIDE_ENV).ok();
        Some(
            parse_reference_override(reference_override_allowed(), raw.as_deref(), chain)
                .unwrap_or_default(),
        )
    }
    #[cfg(not(feature = "acceptance-fixtures"))]
    {
        let _ = chain;
        None
    }
}

/// Compiled in only with the feature. The release gate greps every shipped
/// binary for it and fails on a hit.
#[cfg(feature = "acceptance-fixtures")]
pub const MARKER: &str = "ORBIT-ACCEPTANCE-FIXTURES-BUILD";

/// The `--version` suffix: empty in a release build.
pub const VERSION_SUFFIX: &str = if cfg!(feature = "acceptance-fixtures") {
    " [acceptance-fixtures]"
} else {
    ""
};

/// Said on stderr when the process starts, in an `acceptance-fixtures`
/// build only.
pub fn announce(binary: &str) {
    #[cfg(feature = "acceptance-fixtures")]
    eprintln!(
        "{binary}: {MARKER} — TEST BUILD, NOT A RELEASE. Paid packages may be granted by a \
         loopback http fixture curator, and its reference connections may be local forks \
         (ORBIT_TEST_REFERENCE_RPCS). Use it only in a scratch HOME against local forks."
    );
    #[cfg(not(feature = "acceptance-fixtures"))]
    let _ = binary;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_loopback_address_over_http_is_a_fixture_curator() {
        let ok = |s: &str| is_allowed_loopback_curator(&reqwest::Url::parse(s).unwrap());
        assert!(ok("http://127.0.0.1:18481"));
        assert!(ok("http://[::1]:18481/v1/catalog"));
        assert!(ok("http://127.1:18481"));
        assert!(!ok("http://localhost:18481"));
        assert!(!ok("http://127.0.0.2:18481"));
        assert!(!ok("http://10.0.0.1:18481"));
        assert!(!ok("http://curator.example"));
        // https is the release path, decided by the caller, not here.
        assert!(!ok("https://127.0.0.1:18481"));
    }
    #[test]
    fn reference_override_is_off_without_the_feature() {
        // The process-level gate: a release build (no feature) never takes
        // the override, whatever the environment holds.
        assert_eq!(
            reference_override_allowed(),
            cfg!(feature = "acceptance-fixtures")
        );
        let raw = Some("base=http://127.0.0.1:18645");
        assert_eq!(parse_reference_override(false, raw, "base"), None);
        if !cfg!(feature = "acceptance-fixtures") {
            assert_eq!(reference_override("base"), None);
        } else if std::env::var(REFERENCE_OVERRIDE_ENV).is_err() {
            // A test build never falls back to the compiled-in public references: with no
            // override, every chain has none.
            assert_eq!(reference_override("base"), Some(vec![]));
            assert_eq!(reference_override("hyperevm"), Some(vec![]));
        }
    }

    #[test]
    fn reference_override_takes_only_loopback_http_and_fails_closed() {
        let p = |raw: &str, chain: &str| parse_reference_override(true, Some(raw), chain);
        let two = "base=http://127.0.0.1:18645, http://127.0.0.1:18685;mainnet=http://[::1]:18646";
        assert_eq!(
            p(two, "base"),
            Some(vec![
                "http://127.0.0.1:18645".into(),
                "http://127.0.0.1:18685".into()
            ])
        );
        assert_eq!(p(two, "mainnet"), Some(vec!["http://[::1]:18646".into()]));
        // A chain it does not name keeps the compiled-in list.
        assert_eq!(p(two, "hyperevm"), None);
        assert_eq!(parse_reference_override(true, None, "base"), None);
        assert_eq!(p("  ", "base"), None);
        // Anything not loopback http voids the override: no reference at all.
        for bad in [
            "base=https://mainnet.base.org",
            "base=http://localhost:18645",
            "base=http://10.0.0.1:8545",
            "base=https://127.0.0.1:18645",
            "base=http://127.0.0.1:18645;mainnet=https://eth.example",
            "base",
            "base=not a url",
        ] {
            assert_eq!(p(bad, "base"), Some(vec![]), "{bad}");
        }
    }

    /// The override is read from the process environment in this file only,
    /// and only through the gated function: no config, owner API or tool
    /// argument names it.
    #[test]
    fn reference_override_is_reachable_only_from_the_environment() {
        fn walk(dir: &std::path::Path, out: &mut Vec<std::path::PathBuf>) {
            for e in std::fs::read_dir(dir).unwrap() {
                let p = e.unwrap().path();
                if p.is_dir() {
                    walk(&p, out);
                } else if p.extension().is_some_and(|x| x == "rs") {
                    out.push(p);
                }
            }
        }
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        let mut files = Vec::new();
        walk(&root, &mut files);
        let name = REFERENCE_OVERRIDE_ENV;
        let mut hits = Vec::new();
        for f in &files {
            let src = std::fs::read_to_string(f).unwrap();
            if src.contains(name) || src.contains("REFERENCE_OVERRIDE_ENV") {
                hits.push(f.strip_prefix(&root).unwrap().display().to_string());
            }
        }
        assert_eq!(hits, vec!["acceptance_fixtures.rs".to_string()], "{hits:?}");
        // The one reader of the variable sits behind the build gate.
        let src = include_str!("acceptance_fixtures.rs");
        let body = &src[src.find("pub fn reference_override(").unwrap()..];
        let body = &body[..body.find("\n}\n").unwrap()];
        let gate = body
            .find("#[cfg(feature = \"acceptance-fixtures\")]")
            .unwrap();
        let read = body.find("std::env::var(REFERENCE_OVERRIDE_ENV)").unwrap();
        let other = body
            .find("#[cfg(not(feature = \"acceptance-fixtures\"))]")
            .unwrap();
        assert!(gate < read && read < other, "{body}");
        assert_eq!(body.matches("std::env::var").count(), 1, "{body}");
        // Reference reads take it in the non-test branch only, before the
        // compiled-in list, and nowhere else.
        let rpc = include_str!("onboard/reference_rpc.rs");
        assert_eq!(
            rpc.matches("acceptance_fixtures::reference_override(")
                .count(),
            2
        );
        for f in ["pub fn endpoints(", "pub fn rotation("] {
            let b = &rpc[rpc.find(f).unwrap()..];
            let b = &b[..b.find("\n}\n").unwrap()];
            assert!(
                b.contains("acceptance_fixtures::reference_override("),
                "{f}"
            );
        }
    }
}
