//! On a blank slate, exactly ONE remedy is on screen, and it is the right one.
//!
//! The property asserted is the count, not the phrasing: the competing generic remedy must be
//! ABSENT beside the quick-setup correction, and the surviving one must be PRESENT (a binary
//! that printed nothing would satisfy only the first half).

use std::path::Path;
use std::process::{Command, Output, Stdio};

/// A HOME and an XDG config root that contain nothing, so "no config" is the
/// state under test rather than an accident of the developer's machine — and
/// so a run that WRITES is visible as a non-empty directory afterwards.
fn blank(args: &[&str], home: &Path) -> Command {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_orbit-mcp"));
    cmd.args(args)
        .env("HOME", home)
        .env("XDG_CONFIG_HOME", home.join("xdg"))
        .env("ORBIT_STATE_DIR", home.join("state"));
    cmd
}

fn run_blank(args: &[&str], home: &Path) -> Output {
    blank(args, home)
        .stdin(Stdio::null())
        .output()
        .expect("binary spawns")
}

// `quick-setup` runs only with a person at the terminal (DIA-3420), and this
// file tests its own words to that person.
#[cfg(feature = "write")]
#[path = "support/pty.rs"]
mod pty;

/// The generic `Settings::load` remedy, which must not appear beside
/// the quick-setup correction. Kept as the literal substring the reader sees.
const GENERIC_REMEDY: &str = "run `orbit-mcp init` to create one";

/// The other half of the forked remedy: the route for a user who ALREADY has a
/// Safe. Asserted separately from [`GENERIC_REMEDY`] because these are two
/// different users, and a message that serves one and strands the other is the
/// defect this file catches, in both directions.
const ADOPT_REMEDY: &str = "`orbit-mcp onboard` adopts it";

#[cfg(feature = "write")]
#[test]
fn blank_slate_quick_setup_offers_exactly_one_remedy() {
    let home = tempfile::tempdir().unwrap();
    let out = pty::output_at_terminal(blank(
        &[
            "quick-setup",
            "--chain",
            "base",
            "--signers",
            "0x0000000000000000000000000000000000000001",
        ],
        home.path(),
    ));
    let stderr = String::from_utf8_lossy(&out.stderr);

    assert_eq!(
        out.status.code(),
        Some(2),
        "a blank slate must refuse, not proceed\nstderr: {stderr}"
    );

    // The correction survives; without this the assertion below is satisfied
    // by a binary that says nothing. The refusal must hand the reader a route.
    assert!(
        stderr.contains("does this whole walk"),
        "the quick-setup route correction is gone:\n{stderr}"
    );
    assert!(
        !stderr.contains("wrong door"),
        "the refusal still calls `onboard` the wrong door — on a blank slate it asks which \
         describes you and routes to quick setup:\n{stderr}"
    );
    assert!(
        stderr.contains("orbit-mcp init") && stderr.contains("keystore-create"),
        "the correction must still spell out the steps that work:\n{stderr}"
    );

    // And the competing one is gone.
    assert!(
        !stderr.contains(GENERIC_REMEDY),
        "two remedies on one screen, and `onboard` is the wrong one here:\n{stderr}"
    );

    // The diagnosis is still stated: the reader has to learn WHICH path was
    // looked at, or the refusal is unactionable.
    assert!(
        stderr.contains("no configuration file at") && stderr.contains("config.toml"),
        "the refusal must name the config path it could not find:\n{stderr}"
    );

    // A refusal writes nothing.
    let entries: Vec<_> = std::fs::read_dir(home.path())
        .map(|it| it.flatten().map(|e| e.path()).collect())
        .unwrap_or_default();
    assert!(
        entries.is_empty(),
        "a refused run must leave the slate blank, found: {entries:?}"
    );
}

/// The other half of the pair: where the generic remedy is NOT misleading it
/// must still be there, and it must answer BOTH users.
///
/// The invariant is *"no surface asks for a Safe address before the user has
/// been told 'I don't have one' is supported"*, not *"never mention
/// `onboard`"*; both halves are asserted by name.
#[test]
fn the_generic_remedy_still_answers_a_command_that_needs_a_config() {
    let home = tempfile::tempdir().unwrap();
    let out = run_blank(&["get_context"], home.path());
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains(GENERIC_REMEDY),
        "a tool that genuinely needs a config must still be pointed at a first \
         command that needs no Safe address:\n{stderr}"
    );
    assert!(
        stderr.contains(ADOPT_REMEDY),
        "the user who ALREADY HAS a Safe must still be routed onward — `init` \
         writes placeholders and does not adopt their Safe:\n{stderr}"
    );
}

/// `onboard`'s configured-targets block must not print a row for a
/// route the user never declared: an unactionable instruction-shaped line reads as a missing step.
#[test]
fn the_targets_block_says_nothing_about_a_route_nobody_declared() {
    let home = tempfile::tempdir().unwrap();
    let cfg = home.path().join("xdg").join("orbit");
    std::fs::create_dir_all(&cfg).unwrap();
    std::fs::write(
        cfg.join("config.toml"),
        r#"
[rpc_urls]
base = "http://127.0.0.1:1"

[safes.base-safe]
chain = "base"
safe = "0xe599729C1Ac4c6B6B34c6693Ad0Cc9Bc1a9d8E44"
module = "0x6d4131Ca2c0417D29760D2e860dE62D432C3F5eB"
default_context = true
"#,
    )
    .unwrap();

    let out = run_blank(&["onboard"], home.path());
    let all = format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    // Non-vacuity: the block must actually be on screen, or this asserts nothing.
    assert!(
        all.contains("configured targets") && all.contains("[safes.base-safe]"),
        "the targets block did not render, so the assertion below is empty:\n{all}"
    );
    assert!(
        !all.contains("no route declared"),
        "an unactionable instruction-shaped line: there is no command that changes it:\n{all}"
    );
}
