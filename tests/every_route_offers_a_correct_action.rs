//! For each onboarding route: is there at least one executable command on the screen that is
//! correct for that route? This counts actions, not words: a route offering zero correct actions
//! is invisible to wording assertions.
//!
//! * HaveSafe (a Safe, no module): `orbit-mcp quick-setup` deploys a new Safe and does not count;
//!   `discover-module` must be offered.
//! * AddChain (base done, mainnet being added): the chain being added must appear as an action.
//!
//! Stated as the property so any further route that loses its action fails here too.

use std::path::Path;
use std::process::{Command, Output, Stdio};

fn run_onboard(config: &str, home: &Path) -> Output {
    let cfg = home.join("xdg").join("orbit");
    std::fs::create_dir_all(&cfg).unwrap();
    std::fs::write(cfg.join("config.toml"), config).unwrap();
    // These routes come after the access code, so the install already has one recorded (the same
    // seed the guidance guard uses).
    std::fs::create_dir_all(home.join("state")).unwrap();
    std::fs::write(
        home.join("state/access-code.json"),
        r#"{"code": "ORB-TEST-0000", "asked_by_curator": false, "recorded_unix": 0}"#,
    )
    .unwrap();
    Command::new(env!("CARGO_BIN_EXE_orbit-mcp"))
        .arg("onboard")
        .env("HOME", home)
        .env("XDG_CONFIG_HOME", home.join("xdg"))
        .env("ORBIT_STATE_DIR", home.join("state"))
        .stdin(Stdio::null())
        .output()
        .expect("binary spawns")
}

/// Every `orbit-mcp <verb>` the screen tells the reader to type.
fn commands_offered(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    for (i, _) in text.match_indices("orbit-mcp ") {
        let rest = &text[i + "orbit-mcp ".len()..];
        let verb: String = rest
            .chars()
            .take_while(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || *c == '-')
            .collect();
        if !verb.is_empty() {
            out.push(verb);
        }
    }
    out.sort();
    out.dedup();
    out
}

const SAFE: &str = "0xe599729C1Ac4c6B6B34c6693Ad0Cc9Bc1a9d8E44";
const MODULE: &str = "0x6d4131Ca2c0417D29760D2e860dE62D432C3F5eB";
const ZERO: &str = "0x0000000000000000000000000000000000000000";

fn config(entries: &[(&str, &str, &str)]) -> String {
    let mut s = String::from(
        "[rpc_urls]\nbase = \"http://127.0.0.1:1\"\nmainnet = \"http://127.0.0.1:1\"\n",
    );
    for (i, (name, chain, module)) in entries.iter().enumerate() {
        s.push_str(&format!(
            "\n[safes.{name}]\nchain = \"{chain}\"\nsafe = \"{SAFE}\"\nmodule = \"{module}\"\n"
        ));
        if i == 0 {
            s.push_str("default_context = true\n");
        }
    }
    s
}

/// A route is served when the screen offers a command that can actually move it
/// forward. `quick-setup` does not count for a route that already has a Safe:
/// it deploys a NEW one, and its own point-of-action line says so.
fn assert_offers_one_of(route: &str, text: &str, acceptable: &[&str]) {
    let offered = commands_offered(text);
    assert!(
        !offered.is_empty(),
        "{route}: the screen offers no command at all:\n{text}"
    );
    assert!(
        offered.iter().any(|c| acceptable.contains(&c.as_str())),
        "{route}: no command on screen can move this route forward.\n\
         offered: {offered:?}\nwanted one of: {acceptable:?}\n\n{text}"
    );
}

#[test]
fn have_safe_is_offered_a_way_to_get_a_module() {
    for chain in ["base", "mainnet"] {
        let home = tempfile::tempdir().unwrap();
        let out = run_onboard(&config(&[("existing-safe", chain, ZERO)]), home.path());
        let text = format!(
            "{}{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        // `discover-module` finds and verifies an existing module; `configure_safe`
        // adopts one by address. Either moves this user forward. `quick-setup` does
        // not: they already have the Safe.
        assert_offers_one_of(
            "have_safe",
            &text,
            &["discover-module", "configure_safe", "call"],
        );
    }
}

#[test]
fn add_a_chain_is_offered_an_action_for_the_chain_being_added() {
    let home = tempfile::tempdir().unwrap();
    let out = run_onboard(
        &config(&[
            ("base-safe", "base", MODULE),
            ("mainnet-safe", "mainnet", ZERO),
        ]),
        home.path(),
    );
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    // The chain being ADDED must appear as something to act on, not only the
    // one that is finished.
    let mainnet_actions = text
        .lines()
        .filter(|l| l.contains("mainnet") && (l.contains("orbit-mcp ") || l.contains("you:")))
        .count();
    assert!(
        mainnet_actions > 0,
        "add_chain: the chain being added appears in no action line; \
         the only suggestion points at finished work:\n{text}"
    );
}

/// The control: a blank slate is quick setup's case, so it must keep offering it.
#[test]
fn a_blank_slate_is_still_offered_quick_setup() {
    let home = tempfile::tempdir().unwrap();
    let out = run_onboard(
        &config(&[("my-safe", "base", ZERO)]).replace(SAFE, ZERO),
        home.path(),
    );
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    assert_offers_one_of("blank_slate", &text, &["quick-setup", "init"]);
}

/// The rail promises one next action: a screen with two "DO THIS NEXT" markers must fail.
#[test]
fn every_route_marks_exactly_one_next_action_or_none() {
    let cases: [(&str, String); 3] = [
        ("have_safe", config(&[("base-safe", "base", ZERO)])),
        (
            "add_chain",
            config(&[
                ("base-safe", "base", MODULE),
                ("mainnet-safe", "mainnet", ZERO),
            ]),
        ),
        (
            "blank_slate",
            config(&[("my-safe", "base", ZERO)]).replace(SAFE, ZERO),
        ),
    ];
    for (route, cfg) in cases {
        let home = tempfile::tempdir().unwrap();
        let out = run_onboard(&cfg, home.path());
        let text = format!(
            "{}{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        let marks = text.lines().filter(|l| l.starts_with("[>]")).count();
        assert!(
            marks <= 1,
            "{route}: the legend says `[>] DO THIS NEXT`, singular, and the screen \
             has {marks} of them:\n{text}"
        );
    }
}
