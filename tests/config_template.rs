//! The config template the README tells you to copy boots on both build
//! variants: a scan for `data_feed` ignores the explanatory comment, and the
//! shipped `[signer]` block stays commented (read-only builds refuse it).

use std::io::Write;

/// `example.config.toml` loads as-is, with only the placeholders a user must
/// obviously fill in (RPC URLs are real public endpoints in the template).
#[test]
fn shipped_example_config_loads_on_this_build() {
    let src = format!("{}/example.config.toml", env!("CARGO_MANIFEST_DIR"));
    let raw = std::fs::read_to_string(&src).expect("example.config.toml exists");
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("config.toml");
    let mut f = std::fs::File::create(&path).unwrap();
    f.write_all(raw.as_bytes()).unwrap();
    drop(f);

    let settings = orbit_mcp::settings::Settings::load_from(&path)
        .unwrap_or_else(|e| panic!("the documented template must boot as shipped: {e}"));
    assert!(
        !settings.machines.is_empty(),
        "the template must define a [safes.*] block"
    );
}

/// The retired-surface refusals fire on a real block and stay quiet about a
/// commented one.
#[test]
fn retired_surfaces_are_refused_only_when_actually_present() {
    let dir = tempfile::tempdir().unwrap();
    let base = r#"
[mcp]
[rpc_urls]
base = "http://127.0.0.1:1"
[safes.demo]
chain = "base"
safe = "0x5aFE00000000000000000000000000000000A001"
module = "0x5AfE00000000000000000000000000000000b001"
rootfile = "local:/dev/null"
"#;

    // Commented mentions, including the exact wording the template uses.
    let path = dir.path().join("commented.toml");
    std::fs::write(
        &path,
        format!(
            "{base}\n# a standalone [safes.<name>.data_feed] block is RETIRED\n# [machines.old]\n"
        ),
    )
    .unwrap();
    orbit_mcp::settings::Settings::load_from(&path)
        .expect("a comment mentioning a retired surface must not refuse boot");

    // A real data_feed block still refuses, and names the safe.
    let path = dir.path().join("real_feed.toml");
    std::fs::write(
        &path,
        format!("{base}\n[safes.demo.data_feed]\nendpoint = \"https://x\"\n"),
    )
    .unwrap();
    let err = orbit_mcp::settings::Settings::load_from(&path)
        .unwrap_err()
        .to_string();
    assert!(err.contains("data_feed") && err.contains("demo"), "{err}");

    // A real [machines.*] section still refuses.
    let path = dir.path().join("real_machines.toml");
    std::fs::write(
        &path,
        r#"
[mcp]
[rpc_urls]
base = "http://127.0.0.1:1"
[machines.demo]
chain = "base"
safe = "0x5aFE00000000000000000000000000000000A001"
module = "0x5AfE00000000000000000000000000000000b001"
rootfile = "local:/dev/null"
"#,
    )
    .unwrap();
    let err = orbit_mcp::settings::Settings::load_from(&path)
        .unwrap_err()
        .to_string();
    assert!(err.contains("[safes.<name>]"), "{err}");
}

/// `orbit-mcp init` writes a config that loads; a missing config names the path
/// and points at init.
#[test]
fn init_writes_a_config_that_loads_and_missing_config_names_the_path() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("nested").join("config.toml");

    let missing = orbit_mcp::settings::Settings::load_from(&path)
        .unwrap_err()
        .to_string();
    assert!(
        missing.contains("init"),
        "a missing config must point at init: {missing}"
    );
    assert!(
        missing.contains("config.toml"),
        "and name the path: {missing}"
    );

    orbit_mcp::host_ops::write_starter_config(&path, false).expect("init writes");
    let settings = orbit_mcp::settings::Settings::load_from(&path)
        .unwrap_or_else(|e| panic!("init must write a VALID config: {e}"));
    assert_eq!(settings.machines.len(), 1);

    // Never clobbers a live config without --force.
    let err = orbit_mcp::host_ops::write_starter_config(&path, false).unwrap_err();
    assert_eq!(err.kind(), std::io::ErrorKind::AlreadyExists);
    orbit_mcp::host_ops::write_starter_config(&path, true).expect("--force overwrites");
}

/// No shipped user-facing string tells someone to write a config field under the
/// retired `[machines.<name>]` section; the canonical section is `safes`
/// (`settings::SAFE_CONFIG_PATH`).
///
/// The needle is `machines.<name>.` with the field-access dot, so the loader's
/// own refusal (`` `[machines.<name>]` is retired ``) does not match.
#[test]
fn no_shipped_remedy_names_the_retired_config_section() {
    let root = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut offenders = Vec::new();
    let mut stack = vec![root];
    while let Some(dir) = stack.pop() {
        let Ok(rd) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in rd.flatten() {
            let p = entry.path();
            if p.is_dir() {
                // The bundled owner-page build output is not Orbit source.
                if p.file_name()
                    .is_some_and(|n| n == "node_modules" || n == "dist")
                {
                    continue;
                }
                stack.push(p);
            } else if p.extension().is_some_and(|e| e == "rs") {
                let Ok(body) = std::fs::read_to_string(&p) else {
                    continue;
                };
                for (i, line) in body.lines().enumerate() {
                    if line.contains("machines.<name>.") {
                        offenders.push(format!("{}:{}", p.display(), i + 1));
                    }
                }
            }
        }
    }
    assert!(
        offenders.is_empty(),
        "these strings name the RETIRED `machines.<name>` section the loader refuses — use \
         `{}` (settings::SAFE_CONFIG_PATH):\n  {}",
        orbit_mcp::settings::SAFE_CONFIG_PATH,
        offenders.join("\n  "),
    );
}

/// The starter config documents the owner port with its real default.
///
/// The number is derived, not pinned, so retuning the default does not break
/// the test.
#[test]
fn the_starter_config_documents_the_owner_port() {
    let cfg = orbit_mcp::host_ops::starter_config();
    assert!(
        cfg.contains("[owner]"),
        "the starter config emits no [owner] section, so the port is discoverable only by \
         reading the annotated example or the binary:\n{cfg}"
    );
    let port = orbit_mcp::settings::OwnerConfig::default_port();
    assert!(
        cfg.contains(&format!("port = {port}")),
        "the starter config does not state the owner port's actual default ({port}):\n{cfg}"
    );
    // The section must be commented, or `init` would write a config that pins
    // the port and stops following the default.
    assert!(
        cfg.contains("# [owner]"),
        "the [owner] block is live rather than commented — `init` would then pin the port"
    );
    println!("starter config documents [owner].port = {port}");
}
