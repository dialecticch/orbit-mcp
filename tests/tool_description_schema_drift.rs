//! A tool's description and its schema describe one thing; this compares the two.
//!
//! Routing lives in tool `next` responses rather than a markdown document, which only holds if the
//! prose a host reads keeps matching the schema.
//!
//! # The population is derived, never pinned
//!
//! The tools come from `tools/list` on the real spawned binary, the same surface a host sees. A
//! count written here would be the defect the guard exists to catch.
//!
//! # Served versus annotated
//!
//! `orbit_status` belongs to `DiagnosticService`: `promote.rs` keeps it out of the promoted
//! `tools/list` while still answering the name. The number of `#[tool(` annotations therefore
//! exceeds the served population by that one tool.

use std::io::{BufRead, BufReader, Write};
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::time::Duration;

/// Every tool the built server serves, as `(name, description, schema)`.
fn served_tools() -> Vec<(String, String, serde_json::Value)> {
    let dir = tempfile::tempdir().expect("tempdir");
    let cfg_dir = dir.path().join("orbit");
    std::fs::create_dir_all(&cfg_dir).expect("config dir");
    std::fs::write(
        cfg_dir.join("config.toml"),
        format!(
            "[mcp]\nposition_index_db = \"{db}\"\naudit_log = \"{audit}\"\n\n\
             [owner]\nport = 0\ntoken_file = \"{token}\"\n\n\
             [fork]\nprobe = \"off\"\n\n[rpc_urls]\nmainnet = \"http://127.0.0.1:1\"\n\n\
             [safes.demo]\nchain = \"mainnet\"\n\
             safe = \"0x0000000000000000000000000000000000000001\"\n\
             module = \"0x0000000000000000000000000000000000000002\"\n\
             rootfile = \"local:{rootfile}\"\ndefault_context = true\n",
            db = dir.path().join("t.db").display(),
            audit = dir.path().join("audit.jsonl").display(),
            token = dir.path().join("owner-token").display(),
            rootfile = concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/tests/fixtures/uniswap-x-filler-20260617.toml"
            ),
        ),
    )
    .expect("write config");

    let mut child = Command::new(env!("CARGO_BIN_EXE_orbit-mcp"))
        .env("XDG_CONFIG_HOME", dir.path())
        // Hermetic: never the developer's real state directory.
        .env("HOME", dir.path())
        .env_remove("ORBIT__MCP__MODE")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .expect("spawn the server binary");

    let mut stdin = child.stdin.take().expect("stdin");
    let stdout = child.stdout.take().expect("stdout");
    let (tx, rx) = mpsc::channel::<serde_json::Value>();
    std::thread::spawn(move || {
        for line in BufReader::new(stdout).lines() {
            let Ok(line) = line else { return };
            if let Ok(v) = serde_json::from_str::<serde_json::Value>(&line)
                && tx.send(v).is_err()
            {
                return;
            }
        }
    });

    writeln!(
        stdin,
        r#"{{"jsonrpc":"2.0","id":1,"method":"initialize","params":{{"protocolVersion":"2024-11-05","capabilities":{{}},"clientInfo":{{"name":"drift-guard","version":"0"}}}}}}"#
    )
    .expect("send initialize");
    rx.recv_timeout(Duration::from_secs(30))
        .expect("initialize response");
    writeln!(
        stdin,
        r#"{{"jsonrpc":"2.0","method":"notifications/initialized"}}"#
    )
    .expect("send initialized");
    // A finished setup lists fewer tools; check the whole served set.
    #[cfg(feature = "write")]
    {
        writeln!(
            stdin,
            r#"{{"jsonrpc":"2.0","id":3,"method":"tools/call","params":{{"name":"open_tools","arguments":{{"group":"all"}}}}}}"#
        )
        .expect("send open_tools");
        let mut opened = serde_json::Value::Null;
        for _ in 0..10 {
            let v = rx
                .recv_timeout(Duration::from_secs(30))
                .expect("open_tools response");
            if v["id"] == 3 {
                opened = v;
                break;
            }
        }
        assert!(
            opened.get("error").is_none() && opened["result"]["isError"] != true,
            "open_tools failed: {opened}"
        );
    }
    writeln!(stdin, r#"{{"jsonrpc":"2.0","id":2,"method":"tools/list"}}"#)
        .expect("send tools/list");
    // Take the response whose id is 2. A notification or another frame can
    // arrive first, and reading "the next message" would silently measure it.
    let mut listed = serde_json::Value::Null;
    for _ in 0..10 {
        let v = rx
            .recv_timeout(Duration::from_secs(30))
            .expect("tools/list response");
        if v["id"] == 2 {
            listed = v;
            break;
        }
    }
    // Killed AND reaped. `kill` alone leaves a zombie until this process
    // exits, and this test spawns a server on every run.
    let _ = child.kill();
    let _ = child.wait();
    assert!(
        !listed.is_null(),
        "no frame with id 2 arrived — tools/list was never answered"
    );

    listed["result"]["tools"]
        .as_array()
        .unwrap_or_else(|| panic!("tools/list returned no array: {listed}"))
        .iter()
        .map(|t| {
            (
                t["name"].as_str().unwrap_or_default().to_string(),
                t["description"].as_str().unwrap_or_default().to_string(),
                t["inputSchema"].clone(),
            )
        })
        .collect()
}

/// Does this description mention this argument by name?
///
/// Word boundaries on the raw identifier, so `chain` does not match `chains`
/// and a substring of a longer word is not a mention.
fn mentions(description: &str, arg: &str) -> bool {
    description
        .split(|c: char| !(c.is_alphanumeric() || c == '_'))
        .any(|w| w == arg)
}

/// Every argument a tool requires must be named in the prose an agent reads before calling it.
///
/// Required rather than every property: an omitted optional argument still leaves a working call,
/// while a missing required one leaves a refusal whose cause is invisible.
#[test]
fn every_required_argument_is_named_in_the_description_that_sells_the_tool() {
    let tools = served_tools();
    // Derived and asserted plausible rather than pinned.
    assert!(
        tools.len() >= 40,
        "tools/list returned only {} tools — the population is wrong, and every assertion below \
         would be about a fraction of the surface",
        tools.len()
    );
    println!("derived population: {} tools", tools.len());

    let mut checked = 0usize;
    let mut drifted: Vec<String> = Vec::new();
    for (name, description, schema) in &tools {
        let Some(required) = schema["required"].as_array() else {
            continue;
        };
        for arg in required.iter().filter_map(|a| a.as_str()) {
            checked += 1;
            if !mentions(description, arg) {
                drifted.push(format!(
                    "{name} requires `{arg}` and its own description never says so"
                ));
            }
        }
    }
    // Positive control: a run that examined no argument would assert nothing.
    assert!(
        checked >= 10,
        "only {checked} required arguments were examined across {} tools — the schema walk is \
         broken, not the descriptions",
        tools.len()
    );
    println!("required arguments examined: {checked}");

    assert!(
        drifted.is_empty(),
        "a tool's prose and its schema disagree about what it needs:\n  {}\n\n\
         The text did not change; the schema moved out from under it. Name the argument in the \
         description, or stop requiring it.",
        drifted.join("\n  ")
    );
}

/// The older Safe identity shapes are refused and no longer published: no property is marked
/// `deprecated`, no tool's schema carries an older shape, and no description names one, so an
/// agent learns only the current shape.
#[test]
fn no_tool_publishes_or_names_a_removed_identity_shape() {
    // The older shapes, per tool, as `identity_compat`'s table lists them.
    const REMOVED: &[(&str, &[&str])] = &[
        ("acquire_credential", &["identity"]),
        ("restart_watchdog", &["identity"]),
        ("get_checkout_status", &["scope"]),
        ("get_checkout_draft", &["module"]),
        ("record_quick_setup_inputs", &["setup_scope"]),
        ("run_quick_setup", &["setup_scope"]),
        ("record_rpc_profile", &["setup_scope"]),
        (
            "get_add_chain_context",
            &[
                "destination_chain",
                "destination_safe",
                "expected_destination_safe",
            ],
        ),
        ("set_aside_add_chain", &["safe"]),
        ("get_setup_bridge_eligibility", &["source", "destination"]),
    ];
    let tools = served_tools();
    let mut marked: Vec<String> = Vec::new();
    for (name, _, schema) in &tools {
        let Some(props) = schema["properties"].as_object() else {
            continue;
        };
        for (arg, prop) in props {
            if prop["deprecated"] == true {
                marked.push(format!("{name} still publishes `{arg}` as deprecated"));
            }
        }
    }
    assert!(
        marked.is_empty(),
        "a removed shape is back in the schema:\n  {}",
        marked.join("\n  ")
    );
    let mut checked = 0usize;
    let mut found: Vec<String> = Vec::new();
    for (tool, keys) in REMOVED {
        let Some((_, description, schema)) = tools.iter().find(|(n, _, _)| n == tool) else {
            continue;
        };
        checked += 1;
        for key in *keys {
            if !schema["properties"][key].is_null() {
                found.push(format!("{tool} publishes the older `{key}`"));
            }
            // `safe` is the current name everywhere else; only its old
            // meaning on set_aside_add_chain is gone, so prose may use it.
            if *key != "safe" && mentions(description, key) {
                found.push(format!("{tool} names the older `{key}` in its description"));
            }
        }
    }
    // Positive control: the tools above are served on both builds in part; a run that found none
    // asserted nothing.
    assert!(
        checked >= 3,
        "only {checked} of the identity-table tools were served — the population is wrong"
    );
    assert!(
        found.is_empty(),
        "an older identity shape is still offered:\n  {}",
        found.join("\n  ")
    );
}
