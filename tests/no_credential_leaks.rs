//! A keyed URL must never appear in an error string or a tool response.
//! This exercises the real surfaces, not the redactor in isolation.

/// Shapes that actually occur in this repo's configs, with the key in the path
/// or the query — the thing that must never come out the other side.
const KEYED: &[&str] = &[
    "https://mainnet.gateway.tenderly.co/FakeKey1FakeKey1FakeK1",
    "https://base.gateway.tenderly.co/FakeKey2FakeKey2FakeK2",
    "https://eth-mainnet.g.alchemy.com/v2/FakeKey3FakeKey3FakeK3",
    "https://rpc.example.com/x?apikey=s3cr3tValue123456",
];

/// The secret PART of each URL above — what must be absent from output.
/// A private host is not shown either; diagnosis keeps a neutral label such as
/// "your Base endpoint".
const SECRETS: &[&str] = &[
    "FakeKey1FakeKey1FakeK1",
    "FakeKey2FakeKey2FakeK2",
    "FakeKey3FakeKey3FakeK3",
    "s3cr3tValue123456",
];

fn assert_clean(context: &str, text: &str) {
    for secret in SECRETS {
        assert!(
            !text.contains(secret),
            "{context} leaked a credential (`{secret}`):\n{text}"
        );
    }
}

/// The fork-backend error is the one that reaches the agent verbatim through
/// the write tools' error payload, and its Display renders `fork_source`.
#[cfg(feature = "write")]
#[test]
fn fork_backend_errors_never_carry_the_key_or_a_private_host() {
    for url in KEYED {
        let e = orbit_mcp::Error::ForkBackend {
            chain: "base".into(),
            phase: "spawn".into(),
            fork_source: orbit_mcp::redact::url(url),
            detail: orbit_mcp::redact::url(&format!("connection refused talking to {url}")),
        };
        let rendered = e.to_string();
        assert_clean("Error::ForkBackend Display", &rendered);
        // A private host is not shown either (it can identify the endpoint, or
        // be its credential).
        let host = url.split('/').nth(2).unwrap();
        let host = host.rsplit('@').next().unwrap();
        assert!(
            !rendered.contains(host),
            "a private host survived redaction: {rendered}"
        );
    }
}

/// The watchdog heartbeat is read back by `health_check` and returned to the
/// agent as `reliability.heartbeats[].last_error`. Its errors come from
/// alloy/reqwest over the configured RPC URLs, and reqwest's Display includes
/// `for url (…)`.
#[test]
fn watchdog_last_error_reaches_health_check_redacted() {
    let dir = tempfile::tempdir().unwrap();
    for url in KEYED {
        // The shape reqwest actually produces.
        let raw = format!("base_safe: error sending request for url ({url}): connection closed");
        orbit_mcp::reliability::beat_with(dir.path(), "watchdog", 1_800_000_000, Some((3, &raw)));

        let (n, stored) = orbit_mcp::reliability::heartbeat_failure(dir.path(), "watchdog")
            .expect("failure recorded");
        assert_eq!(n, 3);
        assert_clean("heartbeat last_error (the health_check payload)", &stored);
        assert!(
            stored.contains("connection closed"),
            "the diagnosis must survive: {stored}"
        );

        // The timestamp must still parse for old readers.
        assert_eq!(
            orbit_mcp::reliability::heartbeat_age(dir.path(), "watchdog", 1_800_000_060),
            Some(60)
        );
    }
}

/// Whatever else a redacted string is embedded in, the credential is gone,
/// including a URL followed by trailing punctuation.
#[test]
fn credentials_survive_no_embedding() {
    for url in KEYED {
        for wrapper in [
            format!("fork source: {url}"),
            format!("(fork source: {url}): timed out"),
            format!("failed talking to {url}."),
            format!("[{url}]"),
            format!("\"{url}\","),
        ] {
            assert_clean("embedded URL", &orbit_mcp::redact::url(&wrapper));
        }
    }
}

// ── the feed credential has exactly one way in, and it is not argv ──

/// Asserted against the shipped binary: it refuses every spelling of an
/// `--api-key` flag, and the refusal never echoes the refused value.
#[test]
fn the_binary_never_accepts_a_feed_credential_on_the_command_line() {
    use std::process::{Command, Stdio};

    const SEEDED: &str = "sk_live_SEEDED_CREDENTIAL_9876";
    let home = tempfile::tempdir().unwrap();

    for flag in [
        "--api-key",
        "--api_key",
        "--apikey",
        "--key",
        "--token",
        "--secret",
        "--bearer",
        "--credential",
    ] {
        let out = Command::new(env!("CARGO_BIN_EXE_orbit-mcp"))
            .args(["register-api-key", "--curator", "dialectic", flag, SEEDED])
            .env("HOME", home.path())
            .env("XDG_CONFIG_HOME", home.path().join("xdg"))
            .stdin(Stdio::null())
            .output()
            .expect("binary spawns");

        assert_eq!(
            out.status.code(),
            Some(2),
            "`{flag}` must be REFUSED, not quietly accepted or ignored\nstdout: {}\nstderr: {}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr),
        );
        let all = format!(
            "{}{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        assert!(
            !all.contains(SEEDED),
            "the refusal echoed the credential it was refusing — that is the leak, one layer \
             down: {all}"
        );
        assert!(
            all.contains("rotate"),
            "a key that reached argv is already in `ps` and in shell history; the refusal has to \
             say so: {all}"
        );
        // And nothing was stored on the strength of a refused invocation.
        assert!(
            !home.path().join(".orbit/credentials").exists(),
            "a refused registration must store nothing"
        );
    }
}

/// No environment variable supplies the credential either, shown differentially.
///
/// The same invocation runs twice, the second with every plausible credential
/// variable exported; byte-identical output means none is a source.
#[test]
fn the_binary_never_reads_a_feed_credential_from_the_environment() {
    use std::process::{Command, Stdio};

    const SEEDED: &str = "sk_live_ENVIRONMENT_SEEDED_4321";

    let run = |with_env: bool| {
        let home = tempfile::tempdir().unwrap();
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_orbit-mcp"));
        cmd.args(["register-api-key", "--curator", "dialectic"])
            .env("HOME", home.path())
            .env("XDG_CONFIG_HOME", home.path().join("xdg"))
            .stdin(Stdio::null());
        if with_env {
            for name in [
                "ORBIT_API_KEY",
                "ORBIT_CURATOR_API_KEY",
                "ORBIT_DIALECTIC_API_KEY",
                "ORBIT_FEED_API_KEY",
                "API_KEY",
                "FEED_API_KEY",
                "CURATOR_API_KEY",
            ] {
                cmd.env(name, SEEDED);
            }
        }
        let out = cmd.output().expect("binary spawns");
        let text = format!(
            "{}{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        let stored = home.path().join(".orbit/credentials").exists();
        (out.status.code(), text, stored)
    };

    let (bare_code, bare_text, bare_stored) = run(false);
    let (env_code, env_text, env_stored) = run(true);

    // The command must exist, or identical runs only prove an unknown-command error.
    assert!(
        !bare_text.contains("unknown command"),
        "`register-api-key` must be a real command for this test to mean anything: {bare_text}"
    );

    assert_eq!(
        (bare_code, bare_stored),
        (env_code, env_stored),
        "exporting a credential variable changed what the command DID — it is a source, and it \
         must not be.\nbare: {bare_text}\nwith env: {env_text}"
    );
    assert_eq!(
        bare_text, env_text,
        "exporting a credential variable changed what the command SAID — it read it"
    );
    assert!(
        !env_text.contains(SEEDED),
        "the environment value reached the output: {env_text}"
    );
    assert!(
        !env_stored,
        "nothing may ever be stored from an environment variable"
    );
}

/// An error string that can enter a result or a log is redacted at its source.
/// Every `McpError::*(…)`, `eyre!(…)` and `Report::msg(…)` whose message carries
/// an error value goes through `redact::scrub`; alloy and reqwest errors carry
/// the full request URL.
#[test]
fn no_error_constructor_embeds_a_raw_error() {
    let mut hits = Vec::new();
    let mut stack = vec![std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src")];
    let mut files = 0;
    while let Some(d) = stack.pop() {
        for e in std::fs::read_dir(&d).unwrap() {
            let p = e.unwrap().path();
            if p.is_dir() {
                stack.push(p);
                continue;
            }
            let name = p.file_name().unwrap().to_string_lossy().to_string();
            if p.extension().is_none_or(|x| x != "rs")
                || name == "tests.rs"
                || name.ends_with("_tests.rs")
            {
                continue;
            }
            files += 1;
            for call in raw_error_constructors(&std::fs::read_to_string(&p).unwrap()) {
                hits.push(format!("{}: {call}", p.display()));
            }
        }
    }
    assert!(files > 200, "the scan saw too few files: {files}");
    assert!(
        hits.is_empty(),
        "raw error in an error constructor:\n{}",
        hits.join("\n")
    );
}

/// The guard's own reading: each shape it must catch, and what it must pass.
#[test]
fn the_raw_error_guard_reads_every_shape() {
    for bad in [
        r#"McpError::internal_error(format!("read: {e}"), None)"#,
        r#"McpError::internal_error(format!("read: {err:?}"), None)"#,
        r#"McpError::invalid_params(format!("read {}: {}", name, e), None)"#,
        r#"McpError::internal_error(e.to_string(), None)"#,
        r#"McpError::internal_error(e, None)"#,
        r#"eyre::eyre!("sqlite open {}: {}", path.display(), e)"#,
        r#"eyre!("fetch: {error}")"#,
        r#"eyre::eyre!(e)"#,
        r#"eyre!(e.to_string())"#,
        r#"McpError::internal_error(format!("read: {:?}", e), None)"#,
        r#"eyre!("decode {:#?}", err)"#,
    ] {
        assert_eq!(raw_error_constructors(bad).len(), 1, "missed: {bad}");
    }
    for ok in [
        r#"McpError::internal_error(crate::redact::scrub(&format!("read: {e}")), None)"#,
        r#"McpError::invalid_params(format!("bad name {name}"), None)"#,
        r#"eyre::eyre!("{}", crate::redact::scrub(&format!("x {e}")))"#,
        r#"McpError::invalid_params("plain words", None)"#,
    ] {
        assert!(raw_error_constructors(ok).is_empty(), "flagged: {ok}");
    }
}

const ERR_NAMES: [&str; 5] = ["e", "err", "error", "source", "cause"];

/// The error constructors in `src` whose first argument carries a raw error.
fn raw_error_constructors(src: &str) -> Vec<String> {
    let flat = src.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut out = Vec::new();
    for ctor in ["McpError::", "eyre!(", "Report::msg("] {
        for (at, _) in flat.match_indices(ctor) {
            let rest = &flat[at + ctor.len()..];
            let open = if ctor == "McpError::" {
                match rest.find('(') {
                    Some(i)
                        if rest[..i]
                            .bytes()
                            .all(|b| b.is_ascii_lowercase() || b == b'_') =>
                    {
                        i + 1
                    }
                    _ => continue,
                }
            } else {
                0
            };
            let args = &rest[open..];
            let all = balanced(args);
            let first = split_top(all).into_iter().next().unwrap_or_default();
            let first = first.trim();
            if first.contains("redact::") {
                continue;
            }
            let carries = |text: &str| {
                ERR_NAMES.iter().any(|n| {
                    ["}", ":?}", ":#}", ":#?}"]
                        .iter()
                        .any(|end| text.contains(&format!("{{{n}{end}")))
                })
            };
            let bare = |t: &str| {
                let t = t.trim().trim_start_matches('&');
                ERR_NAMES
                    .iter()
                    .any(|n| t == *n || t == format!("{n}.to_string()"))
            };
            let literal_with = |text: &str| {
                let parts = split_top(text);
                let positional = ["{}", "{:?}", "{:#?}", "{:#}"]
                    .iter()
                    .any(|p| parts[0].contains(p));
                parts.first().is_some_and(|f| f.trim().starts_with('"'))
                    && (carries(parts[0].as_str())
                        || (positional && parts[1..].iter().any(|a| bare(a))))
            };
            let flagged = if ctor == "McpError::" {
                bare(first)
                    || first
                        .strip_prefix("format!(")
                        .is_some_and(|f| literal_with(balanced(f)))
            } else {
                bare(first) || literal_with(all)
            };
            if flagged {
                out.push(format!("{ctor}{}", &rest[..rest.len().min(open + 90)]));
            }
        }
    }
    out
}

/// The text up to the parenthesis that closes the one just opened.
fn balanced(s: &str) -> &str {
    let (mut depth, mut in_str, mut esc) = (1, false, false);
    for (i, c) in s.char_indices() {
        if in_str {
            match (esc, c) {
                (true, _) => esc = false,
                (false, '\\') => esc = true,
                (false, '"') => in_str = false,
                _ => {}
            }
            continue;
        }
        match c {
            '"' => in_str = true,
            '(' | '[' | '{' => depth += 1,
            ')' | ']' | '}' => {
                depth -= 1;
                if depth == 0 {
                    return &s[..i];
                }
            }
            _ => {}
        }
    }
    s
}

/// Top-level comma-separated arguments.
fn split_top(s: &str) -> Vec<String> {
    let (mut out, mut cur, mut depth, mut in_str, mut esc) =
        (Vec::new(), String::new(), 0, false, false);
    for c in s.chars() {
        if in_str {
            cur.push(c);
            match (esc, c) {
                (true, _) => esc = false,
                (false, '\\') => esc = true,
                (false, '"') => in_str = false,
                _ => {}
            }
            continue;
        }
        match c {
            '"' => in_str = true,
            '(' | '[' | '{' => depth += 1,
            ')' | ']' | '}' => depth -= 1,
            ',' if depth == 0 => {
                out.push(std::mem::take(&mut cur));
                continue;
            }
            _ => {}
        }
        cur.push(c);
    }
    if !cur.trim().is_empty() {
        out.push(cur);
    }
    out
}

/// The fork simulator Orbit spawns writes its fork URL to the stderr it inherits;
/// Orbit's stderr is a scrubbing pipe, so the keyed fork URL must not appear in it.
#[cfg(all(unix, feature = "write"))]
#[test]
fn a_spawned_simulator_never_writes_the_fork_key_to_the_log() {
    use std::os::unix::fs::PermissionsExt;
    let home = tempfile::tempdir().unwrap();
    let dir = home.path();
    let anvil = dir.join("fake-anvil");
    std::fs::write(
        &anvil,
        "#!/bin/sh\nif [ \"$1\" = \"--version\" ]; then echo 'anvil Version: 1.8.5-stable'; exit 0; fi\n\
         echo \"Error #0: error sending request for url ($*)\" >&2\nexit 1\n",
    )
    .unwrap();
    std::fs::set_permissions(&anvil, std::fs::Permissions::from_mode(0o755)).unwrap();
    let key = "ForkChildKey0123456789";
    let token = "ForkChildTok9876";
    let xdg = dir.join("xdg");
    std::fs::create_dir_all(xdg.join("orbit")).unwrap();
    std::fs::write(
        xdg.join("orbit/config.toml"),
        format!(
            r#"
[mcp]
position_index_db = "{db}"
audit_log = "{audit}"

[rpc_urls]
base = "http://127.0.0.1:9"

[fork]
anvil_path = "{anvil}"
base_anvil_path = "{anvil}"
timeout_ms = 2000
retries = 0

[fork.source_rpc_urls]
base = "https://user:pw@forksub.alchemy.example/v2/{key}?token={token}"
mainnet = "https://forksub.alchemy.example/v2/{key}?token={token}"

[safes.demo]
chain = "base"
safe = "0x0000000000000000000000000000000000000001"
module = "0x0000000000000000000000000000000000000002"
default_context = true
"#,
            db = dir.join("t.db").display(),
            audit = dir.join("audit.jsonl").display(),
            anvil = anvil.display(),
        ),
    )
    .unwrap();
    let out = std::process::Command::new(env!("CARGO_BIN_EXE_orbit-mcp"))
        .args(["health_check"])
        .env("HOME", dir)
        .env("XDG_CONFIG_HOME", &xdg)
        .env("ORBIT_STATE_DIR", dir.join("state"))
        .stdin(std::process::Stdio::null())
        .output()
        .expect("binary spawns");
    let stderr = String::from_utf8_lossy(&out.stderr);
    let stdout = String::from_utf8_lossy(&out.stdout);
    // The fake simulator ran and its line reached stderr.
    assert!(
        stderr.contains("Error #0: error sending request"),
        "the child's stderr line never arrived: {stderr}"
    );
    for text in [&*stderr, &*stdout] {
        for secret in [key, token, "forksub.alchemy.example"] {
            assert!(!text.contains(secret), "{secret} leaked:\n{text}");
        }
    }
}
