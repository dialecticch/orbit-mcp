//! Probing with `--help` must describe, never do, and it must describe the thing asked about:
//! `<subcommand> --help` and `<tool> --help` print that command's own help, not the global text
//! (which also contains `USAGE`).
//!
//! Everything here runs against the real binaries in an isolated HOME that must
//! stay byte-empty.

use std::path::Path;
use std::process::{Command, Output, Stdio};

fn run(bin: &str, args: &[&str], home: &Path) -> Output {
    Command::new(bin)
        .args(args)
        .env("HOME", home)
        .env("XDG_CONFIG_HOME", home.join("xdg"))
        .stdin(Stdio::null())
        .output()
        .expect("binary spawns")
}

fn assert_byte_empty(home: &Path, context: &str) {
    let entries: Vec<_> = std::fs::read_dir(home)
        .map(|it| it.flatten().map(|e| e.path()).collect())
        .unwrap_or_default();
    assert!(
        entries.is_empty(),
        "{context}: the isolated HOME must stay byte-empty, found: {entries:?}"
    );
}

#[test]
fn every_subcommand_help_describes_that_subcommand_and_never_falls_through() {
    for cmd in orbit_mcp::host_ops::SUBCOMMANDS_WITH_HELP {
        for flag in ["--help", "-h"] {
            let home = tempfile::tempdir().unwrap();
            let out = run(env!("CARGO_BIN_EXE_orbit-mcp"), &[cmd, flag], home.path());
            assert_eq!(
                out.status.code(),
                Some(0),
                "`{cmd} {flag}` must exit 0 having done nothing\nstdout: {}\nstderr: {}",
                String::from_utf8_lossy(&out.stdout),
                String::from_utf8_lossy(&out.stderr),
            );
            let stdout = String::from_utf8_lossy(&out.stdout);
            // This is that command's help; "contains USAGE" would be satisfied by the global text.
            let dedicated = orbit_mcp::host_ops::subcommand_help(cmd)
                .unwrap_or_else(|| panic!("`{cmd}` is listed as having help but has none"));
            assert_eq!(
                stdout.trim(),
                dedicated.trim(),
                "`{cmd} {flag}` printed help for something else"
            );
            // It also names the command it describes, so a block that forgot to say which command
            // it is for fails.
            assert!(
                stdout.contains(&format!("orbit-mcp {cmd}")),
                "`{cmd} {flag}` never names the command it describes:\n{stdout}"
            );
            assert_byte_empty(home.path(), &format!("{cmd} {flag}"));
        }
    }
}

/// `<tool> --help` lists that tool's own arguments and its accepted enum values, generated from
/// the MCP schema. Run over every tool the binary offers; each must name itself and must not be
/// the global help.
#[test]
fn every_tool_can_describe_its_own_schema_without_being_given_bad_input() {
    let global = orbit_mcp::host_ops::HELP;
    for tool in orbit_mcp::tools::Service::tool_names() {
        let home = tempfile::tempdir().unwrap();
        let out = run(
            env!("CARGO_BIN_EXE_orbit-mcp"),
            &[&tool, "--help"],
            home.path(),
        );
        assert_eq!(
            out.status.code(),
            Some(0),
            "`{tool} --help` must exit 0\nstderr: {}",
            String::from_utf8_lossy(&out.stderr),
        );
        let stdout = String::from_utf8_lossy(&out.stdout);
        assert!(
            stdout.contains(&format!("USAGE  orbit-mcp {tool}")),
            "`{tool} --help` must describe {tool}:\n{stdout}"
        );
        assert!(
            !stdout.contains(global),
            "`{tool} --help` fell through to the global help — a confident non-answer, which is \
             what sent both live agents to probing with malformed input"
        );
        assert_byte_empty(home.path(), &format!("{tool} --help"));
    }
}

/// The words the interview shows must be findable without sending bad input: every accepted value
/// in the schema must be readable from the tool's own help.
#[test]
fn enum_values_reach_the_help_instead_of_only_the_serde_error() {
    let Some(tool) = orbit_mcp::tools::Service::tool_names()
        .into_iter()
        .find(|t| t == "propose_global_mandate")
    else {
        // Write-only tool; nothing to assert in the read-only build.
        return;
    };
    let descriptor = orbit_mcp::tools::Service::tool_descriptor(&tool).expect("descriptor");
    let home = tempfile::tempdir().unwrap();
    let out = run(
        env!("CARGO_BIN_EXE_orbit-mcp"),
        &[&tool, "--help"],
        home.path(),
    );
    let stdout = String::from_utf8_lossy(&out.stdout);

    // Every enum value anywhere in the schema, gathered from the schema rather than typed here.
    let mut values: Vec<String> = Vec::new();
    fn walk(v: &serde_json::Value, out: &mut Vec<String>) {
        match v {
            serde_json::Value::Object(m) => {
                if let Some(list) = m.get("enum").and_then(|e| e.as_array()) {
                    out.extend(list.iter().filter_map(|x| x.as_str()).map(str::to_string));
                }
                for val in m.values() {
                    walk(val, out);
                }
            }
            serde_json::Value::Array(a) => a.iter().for_each(|x| walk(x, out)),
            _ => {}
        }
    }
    walk(
        &serde_json::Value::Object((*descriptor.input_schema).clone()),
        &mut values,
    );
    assert!(
        !values.is_empty(),
        "non-vacuous: this tool's schema must actually carry enum values, or the loop below \
         asserts nothing"
    );
    for v in values {
        assert!(
            stdout.contains(&v),
            "`{tool} --help` never mentions the accepted value `{v}` — an agent can only find it \
             by sending bad input and reading the serde error, which is what happened:\n{stdout}"
        );
    }
}

/// A name that is neither a subcommand nor a tool must REFUSE, not print
/// unrelated text and succeed.
#[test]
fn help_for_an_unknown_command_refuses_rather_than_answering_something_else() {
    let home = tempfile::tempdir().unwrap();
    let out = run(
        env!("CARGO_BIN_EXE_orbit-mcp"),
        &["definitely-not-a-command", "--help"],
        home.path(),
    );
    assert_eq!(
        out.status.code(),
        Some(2),
        "unknown `--help` must refuse: success is a claim that the question was answered\nstdout: {}",
        String::from_utf8_lossy(&out.stdout),
    );
    assert!(
        String::from_utf8_lossy(&out.stderr).contains("unknown command"),
        "stderr must name the problem: {}",
        String::from_utf8_lossy(&out.stderr),
    );
    assert_byte_empty(home.path(), "unknown --help");
}

/// The watchdog binary only exists in the write build (`required-features`),
/// so the read-only test run has nothing to spawn.
#[cfg(feature = "write")]
#[test]
fn watchdog_help_describes_and_performs_nothing() {
    let home = tempfile::tempdir().unwrap();
    let out = run(
        env!("CARGO_BIN_EXE_orbit-watchdog"),
        &["--help"],
        home.path(),
    );
    assert_eq!(
        out.status.code(),
        Some(0),
        "watchdog --help must exit 0, not a Rust error\nstderr: {}",
        String::from_utf8_lossy(&out.stderr),
    );
    assert!(String::from_utf8_lossy(&out.stdout).contains("USAGE"));
    assert_byte_empty(home.path(), "watchdog --help");
}

#[test]
fn an_unknown_command_refuses_and_creates_no_state() {
    let home = tempfile::tempdir().unwrap();
    let out = run(
        env!("CARGO_BIN_EXE_orbit-mcp"),
        &["definitely-not-a-command"],
        home.path(),
    );
    assert_eq!(
        out.status.code(),
        Some(2),
        "an unknown command must exit 2, not start a server\nstdout: {}\nstderr: {}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr),
    );
    assert!(
        String::from_utf8_lossy(&out.stderr).contains("unknown command"),
        "stderr must name the problem: {}",
        String::from_utf8_lossy(&out.stderr),
    );
    assert!(
        !home.path().join(".orbit").exists(),
        "a typo must not create the state directory"
    );
    assert_byte_empty(home.path(), "unknown command");
}

/// Every command the binary dispatches must be in `SUBCOMMANDS_WITH_HELP`, so `<command> --help`
/// never denies a command that runs.
///
/// Read from the source because dispatch is a `match`/`if` chain with no runtime enumeration; the
/// scan carries a floor and named members so a refactor of the idiom fails instead of passing
/// vacuously.
#[test]
fn every_dispatched_subcommand_has_its_own_help() {
    fn names_between(hay: &str, prefix: &str, suffix: &str) -> Vec<String> {
        let mut out = Vec::new();
        for (i, _) in hay.match_indices(prefix) {
            let rest = &hay[i + prefix.len()..];
            let name: String = rest
                .chars()
                .take_while(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || *c == '-')
                .collect();
            if !name.is_empty() && rest[name.len()..].starts_with(suffix) {
                out.push(name);
            }
        }
        out
    }

    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let main_rs = std::fs::read_to_string(root.join("src/main.rs")).unwrap();
    let cli_rs = std::fs::read_to_string(root.join("src/cli.rs")).unwrap();

    let mut dispatched = names_between(
        &main_rs,
        "argv.get(1).map(String::as_str) == Some(\"",
        "\")",
    );
    dispatched.extend(names_between(&cli_rs, "name == \"", "\""));
    dispatched.sort();
    dispatched.dedup();

    // Non-vacuity: the scan must still be finding the dispatch sites. Both
    // halves are named, so a refactor of EITHER idiom fails here.
    assert!(
        dispatched.len() >= 10,
        "the dispatch scan found only {dispatched:?} — the idiom moved and this guard is no \
         longer measuring anything"
    );
    for known in ["init", "keystore-create", "onboard", "quick-setup"] {
        assert!(
            dispatched.iter().any(|d| d == known),
            "the dispatch scan missed `{known}`, which main.rs/cli.rs demonstrably dispatch: \
             {dispatched:?}"
        );
    }

    let undocumented: Vec<&String> = dispatched
        .iter()
        .filter(|d| !orbit_mcp::host_ops::SUBCOMMANDS_WITH_HELP.contains(&d.as_str()))
        .collect();
    assert!(
        undocumented.is_empty(),
        "these commands are dispatched but `<cmd> --help` REFUSES them: {undocumented:?}"
    );

    // And each one is reachable from the global list, which is where a reader
    // who does not already know the name has to find it.
    let global = orbit_mcp::host_ops::HELP;
    let unlisted: Vec<&String> = dispatched
        .iter()
        .filter(|d| !global.contains(&format!("orbit-mcp {d}")))
        .collect();
    assert!(
        unlisted.is_empty(),
        "these commands are dispatched but `orbit-mcp --help` never names them: {unlisted:?}"
    );
}

/// Every file below `dir`, with its content.
#[cfg(feature = "write")]
fn tree(dir: &Path) -> std::collections::BTreeMap<std::path::PathBuf, Vec<u8>> {
    let mut out = std::collections::BTreeMap::new();
    for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let p = e.path();
        if p.is_dir() {
            out.extend(tree(&p));
        } else {
            out.insert(p.clone(), std::fs::read(&p).unwrap());
        }
    }
    out
}

/// A link made by a command that ends right away can never be answered. From a shell
/// `portal_link` refuses before it reads the config or the state folder, so an open link stays.
#[cfg(feature = "write")]
#[test]
fn portal_link_from_a_shell_makes_no_link_and_leaves_an_open_one() {
    // The config loads and the store holds no curator key: a build without the refusal gets as
    // far as the tool, but never to the network.
    let home = tempfile::tempdir().unwrap();
    let config = home.path().join("xdg/orbit");
    let state = home.path().join(".orbit");
    std::fs::create_dir_all(&config).unwrap();
    std::fs::create_dir_all(&state).unwrap();
    std::fs::write(
        config.join("config.toml"),
        "[mcp]\nmode = \"read-write\"\n[owner]\nenabled = false\n\
         [rpc_urls]\nbase = \"http://127.0.0.1:9\"\n\
         [safes.test]\nchain = \"base\"\ndefault_context = true\n\
         safe = \"0x0000000000000000000000000000000000000a11\"\n\
         module = \"0x0000000000000000000000000000000000000b22\"\n",
    )
    .unwrap();
    std::fs::write(state.join("portal-code.json"), "an open link").unwrap();
    let before = tree(home.path());

    for args in [&["portal_link"][..], &["call", "portal_link"][..]] {
        let out = Command::new(env!("CARGO_BIN_EXE_orbit-mcp"))
            .args(args)
            .env("HOME", home.path())
            .env("XDG_CONFIG_HOME", home.path().join("xdg"))
            .env_remove("ORBIT_STATE_DIR")
            .stdin(Stdio::null())
            .output()
            .expect("binary spawns");
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert_eq!(out.status.code(), Some(2), "{args:?}: {stderr}");
        assert!(out.stdout.is_empty(), "{args:?}: nothing to pass on");
        assert!(
            stderr.contains(
                "A link made this way can't work, because this command ends right away. Call \
                 `portal_link` as a tool of the Orbit your app keeps running. If your app doesn't \
                 show that tool, ask the person to restart Orbit in the app, then try again."
            ),
            "{args:?}: {stderr}"
        );
        assert_eq!(tree(home.path()), before, "{args:?}: nothing was touched");
    }
}
