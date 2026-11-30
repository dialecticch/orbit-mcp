//! A gate that only runs at release time is untested until release, so the smoke's answers are
//! checked on every PR.
//!
//! `scripts/install-smoke.sh` walks `orbit-mcp onboard` from a blank slate. A fixed sequence of piped
//! answers encodes an order, so a new first question shifts every answer. The answers are therefore
//! addressed by question (`scripts/smoke-onboard-answers.json`, driven by `answer-prompts.py`), and
//! this test runs the same map through the same driver, so a question added, removed or reworded
//! fails a pull request instead of the release.
//!
//! The script's map is the single producer and the test only consumes it: restating the answers here
//! would drift from the script.

use std::path::{Path, PathBuf};
use std::process::{Command, Output};

fn repo() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

/// Drive `orbit-mcp onboard` through the release smoke's own prompt driver. `CARGO_BIN_EXE_` resolves
/// at compile time, so a missing binary is a build error; `makinax` is this same binary under
/// another name (release.yml symlinks it).
fn drive(map: &Path, home: &Path, stuck_after_s: &str) -> Output {
    // The walk is about the questions after the private-beta access code, so the install already has
    // one recorded (the same seed the onboarding guidance guard uses).
    std::fs::create_dir_all(home.join("state")).unwrap();
    std::fs::write(
        home.join("state/access-code.json"),
        r#"{"code": "ORB-TEST-0000", "asked_by_curator": false, "recorded_unix": 0}"#,
    )
    .unwrap();
    // And Orbit's Terms already accepted, from the seed the release smoke copies (see
    // `the_smoke_terms_seed_is_the_terms_this_build_shows`).
    std::fs::copy(
        repo().join("scripts/smoke-terms-acceptance.json"),
        home.join("state/terms-acceptance.json"),
    )
    .unwrap();
    Command::new("python3")
        .arg(repo().join("scripts/answer-prompts.py"))
        .arg(map)
        .arg("--")
        .arg(env!("CARGO_BIN_EXE_orbit-mcp"))
        .arg("onboard")
        .env("HOME", home)
        .env("XDG_CONFIG_HOME", home.join("xdg"))
        // Never the developer's real state dir: this process writes.
        .env("ORBIT_STATE_DIR", home.join("state"))
        .env("ANSWER_PROMPTS_STUCK_S", stuck_after_s)
        .env("ORBIT_ONBOARDING_CAPABILITIES", r#"{"owner_browser":"local","reason":"Explicit local-browser fixture for the surface-choice smoke"}"#)
        .output()
        .expect(
            "python3 is required to drive the onboarding prompts — the release smoke needs it \
             too, so a machine without it cannot run that gate either. This FAILS rather than \
             skips: a skip here would report the same green as a pass.",
        )
}

fn text(out: &Output) -> String {
    format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    )
}

/// The questions this build asks are exactly the questions the release smoke has answers for, no
/// more and no fewer. The driver enforces both directions and exits 9 for either; the test adds the
/// walk, since an empty map would satisfy neither direction.
#[test]
fn the_release_smokes_answer_map_matches_the_questions_this_build_asks() {
    let home = tempfile::tempdir().expect("tempdir");
    let out = drive(
        &repo().join("scripts/smoke-onboard-answers.json"),
        home.path(),
        "30",
    );
    let transcript = text(&out);
    let code = out.status.code().unwrap_or(-1);

    assert_ne!(
        code, 9,
        "the release smoke's answer map no longer matches this build's questions. This is a \
         HARNESS failure — fix scripts/smoke-onboard-answers.json, and do NOT change the \
         product to match it.\n{transcript}"
    );
    // The walk arrives. Without this, a build that asked nothing at all would
    // pass every drift check above by having nothing to drift from.
    assert!(
        transcript.contains("Orbit onboarding"),
        "the scripted walk did not reach the state machine (exit {code}):\n{transcript}"
    );
    // What the smoke accepts (`0|3`), from the same file that says what it answers, so the two
    // cannot drift.
    let map: serde_json::Value = serde_json::from_str(
        &std::fs::read_to_string(repo().join("scripts/smoke-onboard-answers.json")).unwrap(),
    )
    .expect("the answer map is JSON");
    let accepted: Vec<i64> = map["accepted_exit_codes"]
        .as_array()
        .expect("the map lists the exit codes the smoke accepts")
        .iter()
        .map(|c| c.as_i64().expect("an exit code is a number"))
        .collect();
    assert!(
        !accepted.is_empty(),
        "no accepted exit codes — every outcome would be a failure, which is a broken \
         check rather than a strict one"
    );
    assert!(
        accepted.contains(&i64::from(code)),
        "onboard exited {code}; the release smoke accepts {accepted:?}:\n{transcript}"
    );
    for supported in ["Ethereum (mainnet)", "Base", "HyperEVM"] {
        assert!(transcript.contains(supported), "{transcript}");
    }
    for hidden in [
        "optimism",
        "robinhood",
        "configured targets",
        "quick setup on",
        "curator_auth",
        "Option 1",
    ] {
        assert!(
            !transcript.to_lowercase().contains(&hidden.to_lowercase()),
            "{transcript}"
        );
    }
    assert_eq!(
        transcript.matches("Initial setup runs on Base").count(),
        1,
        "{transcript}"
    );
    assert!(
        !transcript.contains("Choose your initial network"),
        "{transcript}"
    );
    let resumed = Command::new(env!("CARGO_BIN_EXE_orbit-mcp"))
        .arg("onboard")
        .env("XDG_CONFIG_HOME", home.path().join("xdg"))
        .env("ORBIT_STATE_DIR", home.path().join("state"))
        .output()
        .unwrap();
    let resumed = text(&resumed);
    assert_eq!(
        resumed.matches("Initial setup runs on Base").count(),
        1,
        "{resumed}"
    );
    assert!(!resumed.contains("configured targets"), "{resumed}");
    // And the walk WROTE what step 2 of the smoke goes on to assert about.
    let cfg = std::fs::read_to_string(home.path().join("xdg/orbit/config.toml"))
        .expect("the walk wrote a config");
    assert!(
        cfg.contains("[safes.my-safe]"),
        "the starter config did not write [safes.my-safe]:\n{cfg}"
    );
    assert!(
        cfg.contains("chain = \"base\""),
        "the starter is a Base placeholder:\n{cfg}"
    );
    assert_eq!(
        cfg.lines()
            .filter(|l| l.starts_with("default_context = true"))
            .count(),
        1,
        "expected exactly one default_context:\n{cfg}"
    );
}

/// The guard must fail both ways. These tests mutate the map, the mechanism under test, rather than
/// the product.
#[test]
fn a_stale_map_fails_as_a_stale_map_in_both_directions() {
    let src = std::fs::read_to_string(repo().join("scripts/smoke-onboard-answers.json"))
        .expect("the answer map is in the repo");
    let map: serde_json::Value = serde_json::from_str(&src).expect("the map is JSON");
    let prompts = map["prompts"]
        .as_array()
        .expect("prompts is a list")
        .clone();
    assert!(
        !prompts.is_empty(),
        "an empty map — every assertion below would pass vacuously"
    );

    let dir = tempfile::tempdir().expect("tempdir");

    // (1) A QUESTION THE MAP DOES NOT KNOW. Drop one entry: the product asks
    // it anyway and blocks, and the driver says which prompt it is stuck at.
    let mut short = map.clone();
    short["prompts"] = serde_json::Value::Array(prompts[1..].to_vec());
    let path = dir.path().join("missing.json");
    std::fs::write(&path, short.to_string()).unwrap();
    let home = tempfile::tempdir().expect("tempdir");
    // Six seconds, not thirty, so the guard shows losing quickly; the default stays generous for a
    // run that is already stuck.
    let out = drive(&path, home.path(), "6");
    assert_eq!(
        out.status.code(),
        Some(9),
        "a question with no answer must fail as a stale map:\n{}",
        text(&out)
    );

    // (2) AN ANSWER NO QUESTION ASKS FOR: a removed question leaves a stale entry in the map.
    let mut extra = map.clone();
    let mut with_ghost = prompts.clone();
    with_ghost.push(serde_json::json!({
        "match": "A question this build does not ask",
        "answer": "x",
        "why": "the mutation for the unused-entry direction"
    }));
    extra["prompts"] = serde_json::Value::Array(with_ghost);
    let path = dir.path().join("extra.json");
    std::fs::write(&path, extra.to_string()).unwrap();
    let home = tempfile::tempdir().expect("tempdir");
    let out = drive(&path, home.path(), "6");
    assert_eq!(
        out.status.code(),
        Some(9),
        "an answer nothing asked for must fail as a stale map:\n{}",
        text(&out)
    );
}

/// The release smoke and the guidance guard seed an accepted Terms from
/// `scripts/smoke-terms-acceptance.json`; that file must accept the Terms this build shows, or both
/// would stop at the Terms question.
#[test]
fn the_smoke_terms_seed_is_the_terms_this_build_shows() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::copy(
        repo().join("scripts/smoke-terms-acceptance.json"),
        orbit_mcp::terms::path(dir.path()),
    )
    .unwrap();
    assert!(
        orbit_mcp::terms::accepted_current(dir.path()),
        "scripts/smoke-terms-acceptance.json does not accept Terms version {} ({})",
        orbit_mcp::terms::VERSION,
        orbit_mcp::terms::text_hash()
    );
}
