//! `orbit-mcp <tool> --json` — every MCP tool reachable from a shell.
//!
//! The CLI builds the same [`Service`] the server uses and speaks JSON-RPC to it
//! over an in-memory pipe, so dispatch, gating and argument decoding are
//! identical to an MCP host's.
//!
//! - One-shot commands use [`Service::new_cli`], which starts no feed pollers.
//! - Stdout is this surface's wire: the call claims fd 1 through
//!   [`crate::stdio::claim`], as the server does, because library code prints to
//!   it. Guarded by `tests/stdout_is_the_wire.rs`.

use std::time::Duration;

use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

use crate::{settings::Settings, tools::Service};

/// How often a one-shot `run_quick_setup` asks the background run how far it
/// got. A polling interval, not a limit: the call still ends within
/// [`CALL_TIMEOUT`].
const QUICK_SETUP_POLL: Duration = Duration::from_secs(2);

/// The end of a one-shot quick-setup poll, or `None` while the run goes on: a
/// finished run gives its full result (or its error sentence); any other answer
/// (stopped part-way, nothing to report) is returned as it is.
fn quick_setup_poll_done(poll: &serde_json::Value) -> Option<Result<serde_json::Value, String>> {
    match poll["status"].as_str() {
        Some("running") => None,
        Some("finished") if poll["ok"] == true => Some(Ok(poll["result"].clone())),
        Some("finished") if poll["ok"] == false => Some(Err(poll["error"]["message"]
            .as_str()
            .unwrap_or("quick setup stopped")
            .to_string())),
        _ => Some(Ok(poll.clone())),
    }
}

/// How long a single CLI tool call may take before giving up.
///
/// Generous: `compose_root` spawns an anvil fork and probes every position
/// several times, which legitimately takes minutes.
const CALL_TIMEOUT: Duration = Duration::from_secs(600);

/// Parse `--key value` / `--key=value` / `--flag` into a JSON object.
///
/// Values are kept as strings unless they parse as JSON scalars, so
/// `--fresh true` arrives as a bool and `--safe my-safe` as a string. An
/// address like `0x5aFE…` is NOT valid JSON, so it stays a string — which is
/// what every tool's schema expects.
pub fn parse_args(argv: &[String]) -> Result<serde_json::Value, String> {
    parse_args_keeping_text(argv, &|_| false)
}

/// [`parse_args`] for one tool: every argument the tool's own input schema
/// declares as text is passed as the raw text, never as a typed scalar.
///
/// Read from the same descriptor the server advertises, so it follows every
/// tool's schema instead of a list of key names.
pub fn parse_tool_args(tool: &str, argv: &[String]) -> Result<serde_json::Value, String> {
    let text_keys = crate::tools::Service::tool_descriptor(tool)
        .map(|t| text_keys(&t.input_schema))
        .unwrap_or_default();
    parse_args_keeping_text(argv, &|k| text_keys.iter().any(|t| t == k))
}

/// The top-level properties a JSON schema declares as text only: `"string"`,
/// optionally nullable (`["string","null"]`, or an `anyOf` of the two). A
/// property that also takes a number, a bool or a structure is left to the
/// generic typing.
fn text_keys(schema: &serde_json::Map<String, serde_json::Value>) -> Vec<String> {
    fn only_text(prop: &serde_json::Value) -> bool {
        let non_null_types = |t: &serde_json::Value| -> Option<Vec<String>> {
            match t {
                serde_json::Value::String(s) => Some(vec![s.clone()]),
                serde_json::Value::Array(a) => a
                    .iter()
                    .map(|x| x.as_str().map(str::to_string))
                    .collect::<Option<Vec<_>>>(),
                _ => None,
            }
            .map(|v| v.into_iter().filter(|s| s != "null").collect())
        };
        if let Some(t) = prop.get("type") {
            return non_null_types(t).is_some_and(|v| v == ["string"]);
        }
        for key in ["anyOf", "oneOf"] {
            if let Some(alts) = prop.get(key).and_then(|a| a.as_array()) {
                let mut saw_text = false;
                for alt in alts {
                    match alt.get("type").and_then(non_null_types).as_deref() {
                        Some([]) => {}
                        Some([s]) if s == "string" => saw_text = true,
                        _ => return false,
                    }
                }
                return saw_text;
            }
        }
        false
    }
    schema
        .get("properties")
        .and_then(|p| p.as_object())
        .map(|props| {
            props
                .iter()
                .filter(|(_, prop)| only_text(prop))
                .map(|(k, _)| k.clone())
                .collect()
        })
        .unwrap_or_default()
}

fn parse_args_keeping_text(
    argv: &[String],
    keep_text: &dyn Fn(&str) -> bool,
) -> Result<serde_json::Value, String> {
    let scalar = |v: &str, k: &str| {
        if keep_text(k) {
            serde_json::Value::String(v.to_string())
        } else {
            scalar(v, k)
        }
    };
    // `orbit-mcp call <tool> '{"key": value, …}'`: one JSON object is the
    // tool's whole arguments, exactly as an MCP host sends them.
    if let [only] = argv
        && only.trim_start().starts_with('{')
    {
        return match serde_json::from_str::<serde_json::Value>(only) {
            Ok(v @ serde_json::Value::Object(_)) => Ok(v),
            _ => Err(format!(
                "`{only}` is not a JSON object — pass the arguments as one JSON object \
                 (`'{{\"key\": \"value\"}}'`) or as `--name value`"
            )),
        };
    }
    let mut map = serde_json::Map::new();
    let mut i = 0;
    while i < argv.len() {
        let tok = &argv[i];
        let Some(key) = tok.strip_prefix("--") else {
            return Err(format!(
                "unexpected argument `{tok}` — tool arguments are `--name value`, or the \
                 whole arguments as one JSON object"
            ));
        };
        if let Some((k, v)) = key.split_once('=') {
            map.insert(k.to_string(), scalar(v, k));
            i += 1;
            continue;
        }
        // A bare `--flag` not followed by a value is `true`.
        let next = argv.get(i + 1);
        match next {
            Some(v) if !v.starts_with("--") => {
                map.insert(key.to_string(), scalar(v, key));
                i += 2;
            }
            _ => {
                map.insert(key.to_string(), serde_json::Value::Bool(true));
                i += 1;
            }
        }
    }
    Ok(serde_json::Value::Object(map))
}

fn scalar(v: &str, key: &str) -> serde_json::Value {
    // Token amounts stay decimal strings; coercing them to JSON integers
    // would be refused by the tool schemas.
    if matches!(
        key,
        "input_amount"
            | "input_amount_raw"
            | "input_amount_human"
            | "min_output_amount"
            | "output_amount"
            | "amount"
            | "amount_raw"
            | "min_output"
            | "min_output_raw"
    ) {
        return serde_json::Value::String(v.to_string());
    }
    match v {
        "true" => return serde_json::Value::Bool(true),
        "false" => return serde_json::Value::Bool(false),
        _ => {}
    }
    if let Ok(n) = v.parse::<i64>() {
        return serde_json::json!(n);
    }
    // A value that opens with `[` or `{` is structured JSON, e.g.
    // `--add_packages '[{"package_id":"…"}]'`. Falls back to a string when it
    // does not parse, so the tool reports the deserialize error.
    let t = v.trim_start();
    if (t.starts_with('[') || t.starts_with('{'))
        && let Ok(j) = serde_json::from_str::<serde_json::Value>(v)
    {
        return j;
    }
    // Anything else — addresses, names, hex roots — stays a string.
    serde_json::Value::String(v.to_string())
}

/// Call one tool against an in-process server and return its raw result.
///
/// The returned value is the tool's own JSON payload when it emits one, or the
/// text content otherwise — the same bytes an MCP host would receive.
/// Append `tool`'s generated usage when the refusal says the call itself could
/// not be read (missing, unknown or unreadable fields).
fn with_help_for_unreadable_call(message: String, err: &serde_json::Value, tool: &str) -> String {
    let unreadable = matches!(
        err.pointer("/data/code").and_then(|c| c.as_str()),
        Some("missing_or_unknown_fields" | "value_not_readable")
    );
    match crate::tools::Service::tool_descriptor(tool).filter(|_| unreadable) {
        Some(descriptor) => format!("{message}\n\n{}", crate::tool_help::render(&descriptor)),
        None => message,
    }
}

pub async fn call_tool(
    settings: Settings,
    tool: &str,
    args: serde_json::Value,
) -> Result<serde_json::Value, String> {
    call_tool_for(settings, tool, args, false).await
}

/// [`call_tool`], and with `shell_help` an unreadable call's refusal also
/// carries the tool's usage. Only the shell one-shot asks for it, so every
/// other caller keeps the MCP host's exact words.
async fn call_tool_for(
    settings: Settings,
    tool: &str,
    args: serde_json::Value,
    shell_help: bool,
) -> Result<serde_json::Value, String> {
    let service = Service::new_cli(settings)
        .await
        .map_err(|e| format!("could not start Orbit: {e}"))?;
    // The shell one-shot (the only caller with `shell_help`) first moves an
    // in-flight transfer forward, claiming a ready one, but only when no other
    // Orbit acts for this state directory.
    if shell_help {
        let outcome = service
            .claim_in_flight_once(crate::single_instance::HolderKind::Cli)
            .await;
        tracing::debug!(?outcome, "one-shot bridge pass");
        #[cfg(feature = "write")]
        {
            let outcome = service
                .perp_stops_once(crate::single_instance::HolderKind::Cli)
                .await;
            tracing::debug!(outcome, "one-shot perp stop pass");
        }
    }
    // Hold the fork manager outside the task the service is moved into, so the
    // anvil children can be reaped when the call ends: the one-shot exits via
    // `std::process::exit`, which runs no destructors.
    // Write-only: the read-only build has no fork probe to reap.
    #[cfg(feature = "write")]
    let forks = service.fork_manager();

    // Both ends of one pipe; the server half is handed to rmcp as the stdio
    // transport hands it stdin/stdout.
    let (client_side, server_side) = tokio::io::duplex(1 << 20);
    let (srv_rx, srv_tx) = tokio::io::split(server_side);
    let server = tokio::spawn(async move {
        if let Ok(running) = rmcp::ServiceExt::serve(service, (srv_rx, srv_tx)).await {
            let _ = running.waiting().await;
        }
    });

    let (cli_rx, mut cli_tx) = tokio::io::split(client_side);
    let mut reader = BufReader::new(cli_rx).lines();

    let handshake = serde_json::json!({
        "jsonrpc": "2.0", "id": 1, "method": "initialize",
        "params": {
            "protocolVersion": "2024-11-05",
            "capabilities": {},
            "clientInfo": { "name": "orbit-cli", "version": env!("CARGO_PKG_VERSION") }
        }
    });
    let call = serde_json::json!({
        "jsonrpc": "2.0", "id": 2, "method": "tools/call",
        "params": { "name": tool, "arguments": args }
    });

    let exchange = async {
        for frame in [
            handshake.to_string(),
            serde_json::json!({"jsonrpc":"2.0","method":"notifications/initialized"}).to_string(),
            call.to_string(),
        ] {
            cli_tx.write_all(frame.as_bytes()).await.ok();
            cli_tx.write_all(b"\n").await.ok();
        }
        cli_tx.flush().await.ok();
        let mut waiting_for: i64 = 2;
        let mut quick_setup: Option<(serde_json::Value, serde_json::Value)> = None;
        while let Ok(Some(line)) = reader.next_line().await {
            let Ok(msg) = serde_json::from_str::<serde_json::Value>(&line) else {
                continue;
            };
            if msg.get("id").and_then(|v| v.as_i64()) != Some(waiting_for) {
                continue;
            }
            // A known tool's refusal arrives as an `isError` result; it is read
            // like a JSON-RPC error.
            let refused = (msg.pointer("/result/isError") == Some(&serde_json::Value::Bool(true)))
                .then(|| {
                    let message = msg
                        .pointer("/result/content/0/text")
                        .cloned()
                        .unwrap_or_default();
                    let data = msg
                        .pointer("/result/content/1/text")
                        .and_then(|t| t.as_str())
                        .and_then(|t| serde_json::from_str::<serde_json::Value>(t).ok())
                        .map(|v| v["data"].clone())
                        .unwrap_or(serde_json::Value::Null);
                    serde_json::json!({"message": message, "data": data})
                });
            if let Some(err) = msg.get("error").or(refused.as_ref()) {
                // A tool refusal is not a CLI malfunction: its message is
                // surfaced verbatim.
                let message = err
                    .get("message")
                    .and_then(|m| m.as_str())
                    .unwrap_or("tool call failed")
                    .to_string();
                // In the shell, a call the tool could not read also gets the
                // tool's generated help, as `<tool> --help` prints it.
                return Err(if shell_help {
                    with_help_for_unreadable_call(message, err, tool)
                } else {
                    message
                });
            }
            let text = msg
                .pointer("/result/content/0/text")
                .and_then(|t| t.as_str())
                .unwrap_or_default()
                .to_string();
            // Tools emit JSON as text content; hand back structure when it is
            // structured, and the string when it is prose.
            let value = serde_json::from_str::<serde_json::Value>(&text)
                .unwrap_or(serde_json::Value::String(text));
            // `run_quick_setup` answers `in_progress` and keeps going in the
            // background; a one-shot follows the run to its end through
            // `get_quick_setup_run`.
            if waiting_for == 2 && tool == "run_quick_setup" && value["in_progress"] == true {
                quick_setup = Some((value["chain"].clone(), value["run_id"].clone()));
            } else if waiting_for > 2 {
                if let Some(done) = quick_setup_poll_done(&value) {
                    return done;
                }
            } else {
                return Ok(value);
            }
            let Some((chain, run_id)) = &quick_setup else {
                return Ok(value);
            };
            tokio::time::sleep(QUICK_SETUP_POLL).await;
            waiting_for += 1;
            let poll = serde_json::json!({
                "jsonrpc": "2.0", "id": waiting_for, "method": "tools/call",
                "params": { "name": "get_quick_setup_run",
                            "arguments": { "chain": chain, "run_id": run_id } }
            });
            cli_tx.write_all(poll.to_string().as_bytes()).await.ok();
            cli_tx.write_all(b"\n").await.ok();
            cli_tx.flush().await.ok();
        }
        Err("Orbit closed the connection without answering".to_string())
    };

    let out = match tokio::time::timeout(CALL_TIMEOUT, exchange).await {
        Ok(r) => r,
        Err(_) => Err(format!(
            "`{tool}` did not answer within {}s",
            CALL_TIMEOUT.as_secs()
        )),
    };
    server.abort();
    // `abort()` only schedules cancellation, so the service may outlive this
    // call; reap the anvil children synchronously on every path.

    #[cfg(feature = "write")]
    forks.shutdown();
    out
}

/// A one-shot run commits its settings' module sources, as a Service does,
/// before anything reads a chain's source. A config whose sources don't resolve
/// exits 2 with the reason.
pub fn commit_one_shot_sources(settings: &Settings) -> Result<(), i32> {
    settings.commit_module_sources().map_err(|e| {
        eprintln!("orbit-mcp: {}", crate::redact::scrub(&e));
        2
    })
}

/// Take `--access-code <code>` (or `--access-code=<code>`) out of `onboard`'s
/// arguments. `Err` when the flag has no value.
pub(crate) fn split_access_code(argv: &[String]) -> Result<(Option<String>, Vec<String>), String> {
    let mut code = None;
    let mut rest = Vec::with_capacity(argv.len());
    let mut it = argv.iter();
    while let Some(a) = it.next() {
        if let Some(v) = a.strip_prefix("--access-code=") {
            code = Some(v.to_string());
        } else if a == "--access-code" {
            match it.next() {
                Some(v) if !v.starts_with("--") => code = Some(v.clone()),
                _ => return Err("--access-code needs the code after it".into()),
            }
        } else {
            rest.push(a.clone());
        }
    }
    Ok((code, rest))
}

/// `onboard`'s first step. A code given with `--access-code` is checked;
/// otherwise, while one is needed, a terminal asks for it (typed without echo)
/// and a non-interactive run says how to pass it. The code is never printed in
/// full: an accepted one is shown masked. `Err(3)` means "not finished".
/// An accepted code that could not be written to this computer.
pub(crate) const SAVE_FAILED: &str =
    "Orbit couldn't save the access code on this computer. Nothing was changed; try again.";

/// The environment variable a non-interactive run can pass the code in, kept
/// out of the command line (and so out of shell history).
pub const ACCESS_CODE_ENV: &str = "ORBIT_ACCESS_CODE";

pub(crate) async fn onboard_access_code_step(
    settings: &Settings,
    flag: Option<&str>,
    interactive: bool,
    read_code: &mut dyn FnMut() -> Option<String>,
    endpoint: &str,
) -> Result<(), i32> {
    use crate::access_code::{self as ac, CheckOutcome};
    let state_dir = settings.state_dir();
    let http = crate::feed::http_client_15s();
    let say = |outcome: CheckOutcome| match outcome {
        CheckOutcome::Accepted => {
            let masked = ac::stored_code(&state_dir)
                .map(|c| ac::mask(&c))
                .unwrap_or_default();
            println!("{} ({masked})", outcome.message());
        }
        // The approved sentence with its link, then run the same command again.
        other if other.is_residence() => match ac::kept_residence_check(&state_dir) {
            Some(check) => println!("{}", check.owner_words()),
            None => println!("{}", ac::TRY_LATER),
        },
        other => println!("{}", other.message()),
    };
    let check = |code: String| {
        let http = http.clone();
        let state_dir = state_dir.clone();
        let safe = ac::known_safe(settings);
        async move { ac::check_and_record(&http, endpoint, &state_dir, &code, safe).await }
    };
    // A save failure is reported as one, never as "couldn't check".
    let saved = |r: std::io::Result<CheckOutcome>| {
        r.map_err(|_| {
            println!("{SAVE_FAILED}");
            1
        })
    };
    if let Some(code) = flag {
        let outcome = saved(check(code.to_string()).await)?;
        say(outcome);
        return if outcome == CheckOutcome::Accepted {
            Ok(())
        } else {
            Err(3)
        };
    }
    if !ac::needed(settings) {
        return Ok(());
    }
    if !interactive {
        println!("Orbit onboarding");
        println!("{}", ac::QUESTION);
        println!(
            "Set {ACCESS_CODE_ENV}=<code> for this run, or run `orbit-mcp onboard --access-code <code>`."
        );
        return Err(3);
    }
    println!("{}", ac::QUESTION);
    for _ in 0..3 {
        let Some(code) = read_code() else {
            return Err(3);
        };
        if code.trim().is_empty() {
            println!("Run `orbit-mcp onboard --access-code <code>` when you have one.");
            return Err(3);
        }
        let outcome = saved(check(code).await)?;
        say(outcome);
        match outcome {
            CheckOutcome::Accepted => return Ok(()),
            CheckOutcome::Invalid | CheckOutcome::NeedsAccessCode => continue,
            CheckOutcome::TryLater
            | CheckOutcome::SlowDown
            | CheckOutcome::CountryNotSupported
            | CheckOutcome::ResidenceNeeded
            | CheckOutcome::ResidencePending => {
                return Err(3);
            }
        }
    }
    Err(3)
}

/// Said beside a connected Safe that was never set up, while the next step is a new setup.
const SETUP_CREATES_A_NEW_SAFE: &str = "Setup creates a new Safe. Using a Safe you already have \
     isn't possible yet; the new one can have the same approval keys.";

/// `orbit-mcp onboard [--safe NAME]`. Onboarding state is never persisted: every
/// stage is re-derived from config, disk and chain on each call, so the command
/// is idempotent and a stage can go backwards.
pub async fn run_onboard(argv: &[String]) -> i32 {
    let (access_code, argv) = match split_access_code(argv) {
        Ok(v) => v,
        Err(e) => {
            eprintln!("orbit-mcp: {e}");
            return 2;
        }
    };
    let argv = argv.as_slice();
    // The access code comes first, before any question or file.
    {
        let probe = match Settings::load() {
            Ok(s) => Some(s),
            Err(_) if !Settings::default_path().exists() => toml::from_str::<Settings>("").ok(),
            Err(_) => None,
        };
        if let Some(probe) = probe {
            use std::io::IsTerminal as _;
            let interactive = std::io::stdin().is_terminal();
            let mut read =
                || rpassword::prompt_password("Access code (not shown as you type): ").ok();
            // The flag wins; else ORBIT_ACCESS_CODE (kept out of argv).
            let from_env = std::env::var(ACCESS_CODE_ENV)
                .ok()
                .filter(|c| !c.trim().is_empty());
            if let Err(code) = onboard_access_code_step(
                &probe,
                access_code.as_deref().or(from_env.as_deref()),
                interactive,
                &mut read,
                &crate::access_code::check_endpoint(),
            )
            .await
            {
                return code;
            }
        }
    }
    let args = match parse_args(argv) {
        Ok(a) => a,
        Err(e) => {
            eprintln!("orbit-mcp: {}", crate::redact::scrub(&e.to_string()));
            return 2;
        }
    };
    let settings = match Settings::load() {
        Ok(s) => s,
        Err(e) => {
            let path = Settings::default_path();
            if path.exists() {
                // A config that EXISTS but does not load is the user's file
                // with a defect in it — report, never overwrite, never
                // interview over the top of it.
                eprintln!(
                    "orbit-mcp: configuration could not be loaded: {}",
                    crate::redact::scrub(&e.to_string())
                );
                return 2;
            }
            // No config at all: onboarding bootstraps one. The Safe address is
            // the one value nobody can derive; everything else is derived
            // (module via discovery) or defaulted (public RPCs).
            match bootstrap_config(&path).await {
                Ok(s) => s,
                Err(code) => return code,
            }
        }
    };

    if let Err(code) = commit_one_shot_sources(&settings) {
        return code;
    }
    let status = match call_tool(settings, "get_onboarding_status", args).await {
        Ok(v) => v,
        Err(e) => {
            eprintln!("orbit-mcp: {}", crate::redact::scrub(&e.to_string()));
            return 1;
        }
    };

    // The initial network choice is the whole next step. Detailed status
    // remains available through the explicit get_onboarding_status tool.
    if status["initial_setup"] == true
        && status["initial_chain"].is_null()
        && status["initial_chain_can_change"] == true
        && matches!(
            status["onboarding_surface"].as_str(),
            Some("chat" | "wizard")
        )
    {
        println!("Orbit onboarding");
        if let Some(next) = status["next"].as_str() {
            println!("{next}");
        }
        return 3;
    }

    // Human-readable: this is the command a person runs to ask "where am I".
    // With no safe and no default context the tool answers `safe: null` plus
    // `safe_note` and the per-chain quick-setup picture; render those.
    if status["safe"].is_null() {
        println!("Orbit onboarding — no safe selected");
        if let Some(note) = status["safe_note"].as_str() {
            println!("  {note}");
        }
        print_targets(&status);
        print_quick_setup(&status);
        print_stages(&status);
        return 3;
    }
    println!(
        "Orbit onboarding — {}",
        status["safe"].as_str().unwrap_or("?")
    );
    print_targets(&status);
    print_quick_setup(&status);
    print_stages(&status);
    // A connected Safe that was never set up doesn't hold back a new setup, and can't be set up itself.
    if status["initial_setup"] == true {
        println!("{SETUP_CREATES_A_NEW_SAFE}");
    }
    if status["ready"].as_bool() == Some(true) {
        0
    } else {
        // Non-zero so a script can loop until ready, but distinct from a hard
        // failure: 3 means "not finished", not "broken".
        3
    }
}

fn print_stages(status: &serde_json::Value) {
    let Some(stages) = status["stages"].as_array() else {
        return;
    };
    println!(
        "  [x] done   [>] DO THIS NEXT   [ ] pending   [!] blocked   [?] unknown\n\
         (some stages are independent, so a done one can sit above the next action)"
    );
    println!();
    let current = status["current"].as_str();
    for s in stages {
        let is_current = current.is_some() && s["stage"].as_str() == current;
        let mark = if is_current {
            "[>]"
        } else {
            match s["state"].as_str().unwrap_or("") {
                "done" => "[x]",
                "blocked" => "[!]",
                "unknown" => "[?]",
                _ => "[ ]",
            }
        };
        println!(
            "{mark} {:<16} {:<8} {}",
            s["label"].as_str().unwrap_or(""),
            s["actor"].as_str().unwrap_or(""),
            s["what"].as_str().unwrap_or("")
        );
        if let Some(why) = s["blocking_reason"].as_str() {
            println!("      ↳ {why}");
        }
        if let Some(c) = s["contact"].as_str() {
            println!("      ↳ contact: {c}");
        }
    }
    println!();
    if let Some(summary) = status["summary"].as_str().filter(|s| !s.is_empty()) {
        println!("{summary}");
    }
    if let Some(next) = stages
        .iter()
        .find(|s| current.is_some() && s["stage"].as_str() == current)
        .and_then(|s| s["next_action"].as_str())
        .filter(|n| !n.is_empty())
    {
        println!("next action: {next}");
    }
}

/// Every configured target, before anything about "next". Renders the tool's
/// answer and computes nothing, so the CLI and the console show the same
/// picture of the same config.
fn print_targets(status: &serde_json::Value) {
    let Some(targets) = status["targets"].as_array().filter(|t| !t.is_empty()) else {
        return;
    };
    println!("\n  configured targets");
    for t in targets {
        let name = t["name"].as_str().unwrap_or("?");
        let chain = t["chain"].as_str().unwrap_or("?");
        let safe = t["safe"].as_str().unwrap_or("?");
        let module = t["module"].as_str().unwrap_or("no module recorded");
        println!("    [safes.{name}] on {chain}");
        println!("      safe {safe}");
        println!("      module {module}");
        // What the user said, printed only when they said something.
        if let Some(route) = t["declared_route"].as_str() {
            println!("      route declared: {route}");
        }
        for note in t["notes"].as_array().into_iter().flatten() {
            if let Some(n) = note.as_str() {
                println!("      · {n}");
            }
        }
    }
}

fn print_quick_setup(status: &serde_json::Value) {
    let Some(chains) = status["quick_setup"].as_object() else {
        return;
    };
    if let Some(note) = status["quick_setup_note"].as_str() {
        println!("  quick setup: {note}");
    }
    for (chain, pic) in chains {
        let reached = pic["reached"].as_str().unwrap_or("?");
        // A chain that already has a Safe and a module states the fact and does
        // not offer the stage: quick setup deploys a new Safe and refuses on
        // this chain. The picture stays in the JSON; the evidence line below
        // prints when there is evidence.
        if let Some(why) = pic["not_needed"].as_str() {
            println!("  quick setup on {chain}: not needed — {why}");
            let ran_before = pic["steps"]
                .as_array()
                .is_some_and(|steps| steps.iter().any(|s| s["verdict"] == "done"));
            if ran_before {
                println!("      · an earlier quick-setup run on this chain reached {reached}");
            }
            continue;
        }
        match pic["stopped_because"].as_str() {
            Some(why) => println!("  quick setup on {chain}: reached {reached} — {why}"),
            None => println!("  quick setup on {chain}: reached {reached}"),
        }
        // Actor + next command, the same shape every other stage line has.
        if let Some(next) = pic["next"]["next_action"].as_str() {
            println!("      ↳ {next}");
        }
    }
}

/// One line from stdin, prompt on stdout. `None` = EOF/error (not a tty and
/// nothing piped); the caller bails with guidance rather than looping.
fn ask(question: &str) -> Option<String> {
    use std::io::Write;
    print!("{question}");
    std::io::stdout().flush().ok();
    let mut s = String::new();
    match std::io::stdin().read_line(&mut s) {
        Ok(0) | Err(_) => None,
        Ok(_) => Some(s.trim().to_string()),
    }
}

/// What the first onboarding question decides: the owner-page wizard or the
/// agent conversation. Both routes continue from the starter config, whose
/// zero-address placeholder `get_onboarding_status` reads as "no safe
/// configured".
#[derive(Debug, PartialEq, Eq, Clone, Copy)]
pub(crate) enum Route {
    /// Owner-page wizard (recommended). May need SSH port-forward.
    Wizard,
    /// Continue in the agent conversation.
    Chat,
}

/// The answer to "Your Safe address". Kept for `orbit-mcp onboard` /
/// `configure_safe`; `init` no longer asks.
#[allow(dead_code)]
#[derive(Debug, PartialEq)]
pub(crate) enum SafeAnswer {
    Address(alloy::primitives::Address),
    NoSafeYet,
}

/// Lowercase, apostrophes dropped ("don't" and "dont" are the same answer),
/// whitespace collapsed, trailing punctuation trimmed.
fn normalize(s: &str) -> String {
    s.to_lowercase()
        .replace(['\u{2019}', '\''], "")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .trim_end_matches(['.', '!', '?'])
        .to_string()
}

/// The single definition of "I have no Safe", shared by both questions so the
/// menu and the prompt route the same answer the same way.
#[allow(dead_code)] // kept with ask_safe_address for `orbit-mcp onboard`
fn means_no_safe(n: &str) -> bool {
    matches!(
        n,
        "no" | "n" | "none" | "nope" | "not yet" | "new" | "nothing" | "neither"
    ) || n.contains("dont have")
        || n.contains("do not have")
        || n.contains("havent got")
        || n.contains("have not got")
        || n.contains("need one")
        || n.contains("need a safe")
        || n.contains("no safe")
        || n.contains("deploy")
}

/// The mirror of [`means_no_safe`], checked only after it: "i dont have one"
/// contains "have one".
#[allow(dead_code)] // kept: the have-safe reading of an answer; ask_safe_address uses means_no_safe
fn means_has_safe(n: &str) -> bool {
    matches!(
        n,
        "yes" | "y" | "yeah" | "yep" | "have" | "existing" | "already"
    ) || n.contains("i have")
        || n.contains("already have")
        || n.contains("have one")
        || n.contains("have a safe")
        || n.contains("existing")
}

/// The flow question, asked before anything that assumes an answer to it.
pub(crate) fn choose_route(ask: &mut dyn FnMut(&str) -> Option<String>) -> Option<Route> {
    // `concat!` of whole lines rather than a `\`-continued literal, which
    // would put source indentation into the menu text.
    const Q: &str = concat!(
        "How do you want to set up? Ask this before any Safe address.\n",
        "  1) Owner-page wizard (recommended) — may need SSH port-forward to open the UI\n",
        "  2) Continue in this conversation (chat)\n",
        "Your answer [1 or 2]: ",
    );
    let mut prompt = Q.to_string();
    loop {
        let ans = ask(&prompt)?;
        let n = normalize(&ans);
        match n.as_str() {
            "1" | "wizard" | "ui" | "console" => return Some(Route::Wizard),
            "2" | "chat" | "conversation" | "agent" => return Some(Route::Chat),
            _ if n.contains("wizard")
                || n.contains("console")
                || n.contains("owner-page")
                || n.contains("owner page") =>
            {
                return Some(Route::Wizard);
            }
            _ if n.contains("chat") || n.contains("conversation") => {
                return Some(Route::Chat);
            }
            // Never a silent re-ask: an unanswered question must not look
            // identical to the last one.
            "" => prompt = format!("  Nothing entered — 1 or 2, whichever fits.\n{Q}"),
            other => {
                prompt = format!("  I did not understand `{other}` — please answer 1 or 2.\n{Q}")
            }
        }
    }
}

/// The Safe-address question; "I don't have one" is an accepted answer and the
/// prompt says so.
#[allow(dead_code)] // `init` no longer asks; `orbit-mcp onboard` still needs this
pub(crate) fn ask_safe_address(ask: &mut dyn FnMut(&str) -> Option<String>) -> Option<SafeAnswer> {
    const Q: &str = "Your Safe address (0x…) — or say \"I don't have one\": ";
    let mut prompt = Q.to_string();
    loop {
        let raw = ask(&prompt)?;
        let ans = raw.trim();
        let n = normalize(ans);
        if means_no_safe(&n) {
            return Some(SafeAnswer::NoSafeYet);
        }
        if ans.is_empty() {
            prompt =
                format!("  Nothing entered — paste the address, or say \"I don't have one\".\n{Q}");
            continue;
        }
        match ans.parse() {
            Ok(a) => return Some(SafeAnswer::Address(a)),
            Err(e) => {
                prompt = format!(
                    "  `{ans}` is not an address ({e}) — try again, or say \"I don't have one\".\n{Q}"
                )
            }
        }
    }
}

/// What the enumeration step of the bootstrap walk concluded.
#[derive(Debug, PartialEq)]
pub(crate) enum ModuleChoice {
    /// Adopt this verified, already-enabled module (address, deploy_block).
    Adopt(String, Option<u64>),
    /// Enumeration cannot answer — fall through to asking for the address.
    AskAddress,
}

/// Offer what enumeration found; never ask for what is already known. Pure
/// over the `Discovery` result and an answer source, so every branch is
/// unit-testable without a chain:
///
/// - exactly one verified makinaX module → one yes/no, not an address;
/// - several → a numbered pick, with "none of these" routing to the address
///   question;
/// - zero → the verdict says which zero it is (no modules enabled vs modules
///   enabled but none makinaX), then the address question runs.
pub(crate) fn choose_from_enumeration(
    outcome: &crate::Result<crate::onboard::discover::Discovery>,
    ask: &mut dyn FnMut(&str) -> Option<String>,
) -> ModuleChoice {
    let d = match outcome {
        Ok(d) => d,
        Err(e) => {
            println!(
                "  enumeration could not run now ({}).",
                crate::redact::scrub(&e.to_string())
            );
            return ModuleChoice::AskAddress;
        }
    };
    let verified: Vec<_> = d.candidates.iter().filter(|c| c.verified).collect();
    match verified.len() {
        1 => {
            let c = verified[0];
            println!(
                "  found a makinaX module ENABLED on this Safe: {} (slot {})",
                c.address, c.slot
            );
            for m in &c.matched {
                println!("      matched: {m}");
            }
            let ans = ask("Use this module? [Y/n]: ")
                .unwrap_or_default()
                .to_lowercase();
            if ans.is_empty() || ans == "y" || ans == "yes" {
                ModuleChoice::Adopt(c.address.clone(), d.proposed_deploy_block)
            } else {
                ModuleChoice::AskAddress
            }
        }
        0 => {
            // The verdict carries the distinct wording for the two zero cases;
            // repeat it verbatim.
            println!("  {}", d.verdict);
            ModuleChoice::AskAddress
        }
        n => {
            println!("  {n} enabled modules answered the makinaX interface:");
            for (i, c) in verified.iter().enumerate() {
                println!("    [{}] {} (slot {})", i + 1, c.address, c.slot);
            }
            let ans = ask("Which one? [number, or 0 for none of these]: ").unwrap_or_default();
            match ans.parse::<usize>() {
                // deploy_block only travels with an unambiguous single find;
                // a picked one is discovered lazily by Orbit.
                Ok(k) if (1..=n).contains(&k) => {
                    ModuleChoice::Adopt(verified[k - 1].address.clone(), None)
                }
                _ => ModuleChoice::AskAddress,
            }
        }
    }
}

// The probe, the built-in chain set and their endpoints live in
// `safe_config`, the non-interactive core shared with the `configure_safe`
// tool and the console's Addresses form.
pub(crate) use crate::safe_config::ProbeOutcome;

/// One chain the user selected; `rpc` only for a chain the template has no
/// endpoint for.
#[allow(dead_code)] // kept with choose_chains for `orbit-mcp onboard`
#[derive(Debug, PartialEq)]
pub(crate) struct ChainPick {
    pub chain: String,
    pub rpc: Option<String>,
}

/// Confirm or narrow the probed chain set: a multi-select, never a single
/// choice. Pure over the probe results and an answer source; `None` on EOF.
///
/// Grammar: Enter = every chain where the Safe was found (when any); otherwise
/// names, comma/space separated. A known-but-not-found name stays selectable.
/// An unknown name is a new chain: its RPC URL is asked for, skipped if none
/// is given.
#[allow(dead_code)] // `init` no longer enumerates; `orbit-mcp onboard` still needs this
pub(crate) fn choose_chains(
    probes: &[(String, ProbeOutcome)],
    ask: &mut dyn FnMut(&str) -> Option<String>,
) -> Option<Vec<ChainPick>> {
    let found: Vec<&str> = probes
        .iter()
        .filter(|(_, o)| matches!(o, ProbeOutcome::Safe))
        .map(|(c, _)| c.as_str())
        .collect();
    if found.len() == 1 && probes.len() > 1 {
        // The single-chain answer is a FINDING to state, not a silent
        // narrowing (a user expecting a pair must see which half is missing).
        let checked: Vec<&str> = probes.iter().map(|(c, _)| c.as_str()).collect();
        println!(
            "  your Safe was found on {} only (checked: {}).",
            found[0],
            checked.join(", ")
        );
    }
    let prompt = if found.is_empty() {
        "Chains to use (names, comma or space separated — the Safe was not found, so there is \
         no default): "
            .to_string()
    } else {
        format!("Chains to use [Enter = {}]: ", found.join(", "))
    };
    loop {
        let ans = ask(&prompt)?;
        let tokens: Vec<String> = ans
            .split([',', ' '])
            .map(|t| t.trim().to_lowercase())
            .filter(|t| !t.is_empty())
            .collect();
        if tokens.is_empty() {
            if found.is_empty() {
                continue;
            }
            return Some(
                found
                    .iter()
                    .map(|c| ChainPick {
                        chain: c.to_string(),
                        rpc: None,
                    })
                    .collect(),
            );
        }
        let mut picks: Vec<ChainPick> = Vec::new();
        for name in tokens {
            if picks.iter().any(|p| p.chain == name) {
                continue;
            }
            match probes.iter().find(|(c, _)| *c == name) {
                Some((_, ProbeOutcome::Safe)) => picks.push(ChainPick {
                    chain: name,
                    rpc: None,
                }),
                Some((_, ProbeOutcome::ContractNotSafe)) => {
                    println!(
                        "  NOTE: the contract on {name} does not answer like a Safe — keeping it because you chose it; identification below will tell you more."
                    );
                    picks.push(ChainPick {
                        chain: name,
                        rpc: None,
                    });
                }
                Some((_, ProbeOutcome::NoContract)) => {
                    println!(
                        "  NOTE: no contract was found at that address on {name} — keeping it \
                         because you chose it; the walk below verifies identity."
                    );
                    picks.push(ChainPick {
                        chain: name,
                        rpc: None,
                    });
                }
                Some((_, ProbeOutcome::Unreachable(_))) => {
                    println!(
                        "  NOTE: {name} could not be checked — written as-is; the walk \
                         verifies it once the chain is reachable."
                    );
                    picks.push(ChainPick {
                        chain: name,
                        rpc: None,
                    });
                }
                None => {
                    let u = ask(&format!("RPC URL for `{name}`: "))?;
                    if u.is_empty() {
                        println!(
                            "  `{name}` has no built-in endpoint, so an RPC URL is required — \
                             skipped."
                        );
                        continue;
                    }
                    picks.push(ChainPick {
                        chain: name,
                        rpc: Some(u),
                    });
                }
            }
        }
        if picks.is_empty() {
            println!("  nothing selected — try again.");
            continue;
        }
        return Some(picks);
    }
}

/// The guidance printed when stdin has nothing to answer with, shared by the
/// interview and the per-chain identification it drives.
fn no_input_guidance() -> i32 {
    // Names the next step without pointing back at `onboard`, which cannot ask
    // anything when stdin is empty.
    eprintln!(
        "orbit-mcp: no config yet, and no input to ask with (stdin is not a terminal). Either \
         run `orbit-mcp init` — it writes a starter config with no questions, and `orbit-mcp \
         onboard` then shows you where you are — or run `orbit-mcp owner-serve` and use the \
         console, which asks the same questions in a browser."
    );
    2
}

/// Enumerate first, then ask the address question, for one chain. Run per
/// selected chain, because the same Safe may have the module enabled on one
/// chain and not another.
#[allow(dead_code)] // have-safe interview; init no longer asks for an address first
async fn identify_module_on_chain(
    rpc: &str,
    safe: alloy::primitives::Address,
    chain: &str,
    name: &str,
) -> Result<(Option<String>, Option<u64>), i32> {
    let mut module: Option<String> = None;
    let mut deploy_block = None;
    match rpc.parse::<reqwest::Url>() {
        Ok(url) => {
            use alloy::providers::{Provider, ProviderBuilder};
            let provider = ProviderBuilder::new()
                .connect_client(crate::chain::pacing::client(url))
                .erased();
            println!("\nSearching the Safe's ENABLED modules on {chain}…");
            let outcome = crate::onboard::discover::discover(&provider, safe, chain, name).await;
            let choice = choose_from_enumeration(&outcome, &mut |q| ask(q));
            match choice {
                ModuleChoice::Adopt(m, b) => {
                    module = Some(m);
                    deploy_block = b;
                }
                ModuleChoice::AskAddress => {
                    let Some(ans) = ask(&format!(
                        "Module address on {chain} from your Makina handoff (0x…, or Enter to \
                         leave it unknown for now): ",
                    )) else {
                        return Err(no_input_guidance());
                    };
                    if ans.is_empty() {
                        println!(
                            "  Left unknown — supply it before the owner batch; the status \
                             below shows what remains."
                        );
                    } else {
                        match ans.parse::<alloy::primitives::Address>() {
                            Ok(m) => {
                                println!("\nVerifying that module on {chain}…");
                                // An unreachable RPC keeps the typed address,
                                // marked unverified; a reachable chain that
                                // says no-code / wrong interface is not written.
                                match provider.get_code_at(m).await {
                                    Err(e) => {
                                        println!(
                                            "  could not reach the chain to verify ({e}) — \
                                             writing it UNVERIFIED; `orbit-mcp discover-module \
                                             --module` re-checks it later."
                                        );
                                        module = Some(m.to_checksum(None));
                                    }
                                    Ok(code) if code.is_empty() => {
                                        println!(
                                            "  {} has NO CODE on {chain} — not written. Check \
                                             the address and chain against your handoff; the \
                                             status below shows what remains.",
                                            m.to_checksum(None)
                                        );
                                    }
                                    Ok(_) => {
                                        let v = crate::onboard::discover::verify_candidate(
                                            &provider, safe, m, chain, name,
                                        )
                                        .await;
                                        println!("  {}", v.verdict);
                                        if v.candidate.verified {
                                            module = Some(v.candidate.address.clone());
                                        } else {
                                            for line in &v.candidate.did_not_match {
                                                println!("    no match: {line}");
                                            }
                                            println!(
                                                "  Not written — the status below shows what \
                                                 remains."
                                            );
                                        }
                                    }
                                }
                            }
                            Err(e) => println!(
                                "  `{ans}` is not an address ({e}) — writing the config \
                                 without a module; `orbit-mcp discover-module --module` can add \
                                 it later."
                            ),
                        }
                    }
                }
            }
        }
        Err(e) => println!(
            "  `{}` is not a URL ({e}); skipping module identification.",
            crate::redact::scrub(rpc)
        ),
    }
    Ok((module, deploy_block))
}

/// The blank-slate branch of the interview. Writes the same starter config
/// `orbit-mcp init` writes: its zero-address placeholder is what
/// `get_onboarding_status` reads as "no safe configured".
fn bootstrap_without_a_safe(path: &std::path::Path) -> Result<Settings, i32> {
    match crate::host_ops::write_starter_config(path, false) {
        Ok(p) => println!("\nwrote {}", p.display()),
        Err(e) => {
            eprintln!(
                "orbit-mcp: could not write the config: {}",
                crate::redact::scrub(&e.to_string())
            );
            return Err(2);
        }
    }
    Settings::load().map_err(|e| {
        eprintln!(
            "orbit-mcp: the config just written did not load: {}",
            crate::redact::scrub(&e.to_string())
        );
        1
    })
}

/// The zero-config interview: Safe + chain in, working config out, discovery
/// run inside the flow.
///
/// Reads plain stdin, so it works on a tty and piped. Discovery is best-effort:
/// offline or unverified, the config is still written (module left as the
/// documented placeholder) and the state machine renders what remains.
async fn bootstrap_config(path: &std::path::Path) -> Result<Settings, i32> {
    let no_input = no_input_guidance;
    println!(
        "Orbit onboarding — no config yet. A few questions (only for what nobody can \
         derive), then Orbit takes over.\n"
    );

    // The flow question comes first.
    println!(
        "On a remote host or VM, the browser link may need a private connection. If it does not open, continue in chat; progress is saved."
    );
    let route = choose_route(&mut |q| ask(q));
    let Some(route) = route else {
        return Err(no_input());
    };

    // The surface is recorded first; init writes the starter config.
    let settings = bootstrap_without_a_safe(path)?;
    let surface = match route {
        Route::Wizard => crate::onboard::surface::Surface::Wizard,
        Route::Chat => crate::onboard::surface::Surface::Chat,
    };
    if let Err(error) = crate::onboard::surface::record(&settings.state_dir(), surface) {
        eprintln!(
            "Could not record onboarding surface: {}",
            crate::redact::scrub(&error.to_string())
        );
        return Err(2);
    }
    Ok(settings)
}

/// Tools that can sign and broadcast a transaction from a one-shot CLI call
/// (`execute_action` directly; `record_review_outcome` no longer executes
/// anything since DIA-3422). This is the set the cross-process send gate
/// (`writes::send_gate`) serialises. Asserted against the write build's tool
/// registry so a renamed signing tool cannot slip out. Read/simulate/config
/// tools are deliberately absent.
const SIGNING_TOOLS: &[&str] = &[
    "execute_subscription_approval",
    "execute_action",
    "fund_guardian",
    "execute_operator_guardian_funding",
    "send_prepared_gas",
    "enable_guardian_protection",
    "run_quick_setup",
];

/// Whether a person can be at this process's terminal: stdin and stdout are
/// both a terminal. The one test for "a person at a terminal", shared by
/// `recovery::confirm_at_terminal` (DIA-3416) and the shell gate on signing
/// and key tools ([`shell_refusal`], DIA-3420). It lives here because the
/// read-only build has the shell but not `recovery`. Friction, not isolation:
/// a program can allocate a pseudo-terminal.
pub fn at_terminal(stdin_is_tty: bool, stdout_is_tty: bool) -> bool {
    stdin_is_tty && stdout_is_tty
}

/// DIA-3420: tools that make keys. With every `Broadcast` tool in
/// `tools::annotations::EFFECTS`, a one-shot shell call runs them only at a
/// person's terminal.
pub const KEY_CUSTODY_TOOLS: &[&str] = &[
    "create_operator_keystore",
    "configure_guardian",
    // DIA-3417: makes Orbit's separate Hyperliquid key on first use.
    "prepare_hyperliquid_signer",
    // Review LOW 18: composing a Hyperliquid root makes that key too, when there is none yet.
    "compose_root",
];

/// DIA-3420: whether `orbit-mcp <tool>` from a shell needs a person at a
/// terminal: every tool whose effect is `Broadcast` (signs, sends, or hands
/// something to a service that will), plus [`KEY_CUSTODY_TOOLS`]. `EFFECTS`
/// is the single source of truth.
pub fn needs_terminal(tool: &str) -> bool {
    use crate::tools::annotations::{EFFECTS, Effect};
    KEY_CUSTODY_TOOLS.contains(&tool)
        || EFFECTS
            .iter()
            .any(|(name, effect)| *name == tool && *effect == Effect::Broadcast)
}

/// DIA-3420: shell subcommands that do what a gated tool does (sign, send or
/// make keys), each with the MCP tool an agent calls instead. They take the
/// same terminal check.
pub const GATED_SUBCOMMANDS: &[(&str, &str)] = &[
    ("quick-setup", "run_quick_setup"),
    ("keystore-create", "create_operator_keystore"),
];

/// [`at_terminal`] for this process's own stdin and stdout.
pub fn this_process_at_terminal() -> bool {
    use std::io::IsTerminal as _;
    at_terminal(
        std::io::stdin().is_terminal(),
        std::io::stdout().is_terminal(),
    )
}

/// DIA-3420: the one refusal for the shell gate. `command` is what was typed
/// after `orbit-mcp`; `mcp_tool` is the tool the agent calls instead.
fn terminal_refusal(command: &str, mcp_tool: &str) -> String {
    format!(
        "{command} signs, sends or makes keys, so from a shell it runs only at a person's \
         terminal. Nothing was done. Call {mcp_tool} through your MCP connection instead, or ask \
         the owner to run `orbit-mcp {command}` in their own terminal."
    )
}

/// DIA-3420: why `orbit-mcp <tool>` from a shell refuses, if it does. An MCP
/// host can ask the user before each tool call; a shell call skips that, so a
/// tool that signs, sends or makes keys runs only with a person at the
/// terminal ([`at_terminal`], the same test `recovery-export` uses).
/// This is friction, not a boundary: a program can fake a terminal. The
/// owner's signatures and the on-chain limits are the boundaries.
pub fn shell_refusal(tool: &str, attended: bool) -> Option<String> {
    (!attended && needs_terminal(tool)).then(|| terminal_refusal(tool, tool))
}

/// Why `orbit-mcp portal_link` from a shell refuses, at a person's terminal too: only the process
/// that made a link can answer it, and a one-shot ends right after its answer.
#[cfg(feature = "write")]
const LINK_NEEDS_A_RUNNING_ORBIT: &str = "A link made this way can't work, because this command ends right away. Call `portal_link` as a tool of the Orbit your app keeps running. If your app doesn't show that tool, ask the person to restart Orbit in the app, then try again.";

/// A tool that only works in an Orbit that keeps running, refused from a shell.
fn one_shot_refusal(tool: &str) -> Option<&'static str> {
    #[cfg(feature = "write")]
    if tool == "portal_link" {
        return Some(LINK_NEEDS_A_RUNNING_ORBIT);
    }
    let _ = tool;
    None
}

/// M6: `orbit-mcp self-update` going back to an older Orbit from a shell runs only at a person's
/// terminal, as the gated subcommands do.
pub const SELF_UPDATE_BACK_REFUSAL: &str = "Going back to an earlier Orbit version from a shell runs only at a person's terminal. Nothing was done. Ask the owner to run `orbit-mcp self-update` with the same options in their own terminal, or to go back from the owner page.";

/// M6: the updater's arguments for `orbit-mcp self-update` from this shell
/// (`update_policy::shell_script_args`): one parse for the check and the run; going back needs a
/// person at the terminal; an unattended `--tag` run is floored and must be newer than the
/// installed binary. Moving to a newer release stays open. `Err`: nothing runs (exit 2).
pub fn self_update_shell_args(args: &[String], attended: bool) -> Result<Vec<String>, String> {
    crate::update_policy::shell_script_args(
        args,
        attended,
        crate::update_policy::ReleaseVersion::running(),
        SELF_UPDATE_BACK_REFUSAL,
    )
}

/// DIA-3420: [`shell_refusal`] for a [`GATED_SUBCOMMANDS`] entry, naming its
/// MCP tool. `None` for any other subcommand, or with a person at the
/// terminal.
pub fn subcommand_refusal(command: &str, attended: bool) -> Option<String> {
    if attended {
        return None;
    }
    GATED_SUBCOMMANDS
        .iter()
        .find(|(name, _)| *name == command)
        .map(|(name, tool)| terminal_refusal(name, tool))
}

/// Why `orbit-mcp quick-setup` refuses when another process holds `kit.lock`.
/// Names the holder; leave `owner-serve` / an MCP host up and run there.
#[cfg(feature = "write")]
fn quick_setup_lock_held_message(holder_pid: u32) -> String {
    quick_setup_lock_held_message_for(
        crate::single_instance::holder_kind(&crate::settings::state_dir()),
        holder_pid,
    )
}

/// The message, from a holder kind that is given rather than read off this
/// machine, so tests do not depend on the host's state dir.
#[cfg(feature = "write")]
fn quick_setup_lock_held_message_for(
    kind: Option<crate::single_instance::HolderKind>,
    holder_pid: u32,
) -> String {
    // One line, by holder kind; the reasoning lives in the debug log.
    tracing::debug!(
        holder_pid,
        ?kind,
        "quick-setup signs and broadcasts; another process holds Orbit's lock, so it is refused here. Run quick setup on the acting session (run_quick_setup) or the owner-page wizard."
    );
    format!(
        "orbit-mcp: {}",
        crate::single_instance::signer_refusal_line(kind, holder_pid)
    )
}

/// `orbit-mcp quick-setup` on a first setup in chat, before the Safe exists,
/// refuses without `--owner-started` (same rule and words as
/// `run_quick_setup`). `None` lets the run proceed.
#[cfg(feature = "write")]
pub(crate) fn quick_setup_cli_start_refusal(
    settings: &Settings,
    chain: &str,
    args: &serde_json::Value,
) -> Option<[String; 2]> {
    let store = crate::onboard::quick_setup::Store::new(settings.state_dir().join("quick-setup"));
    let started = args.get("owner-started") == Some(&serde_json::Value::Bool(true));
    crate::tools::write_tools::owner_start_needed_on_host(settings, &store, chain, started).then(
        || {
            [
                crate::tools::write_tools::OWNER_START_REFUSAL.to_string(),
                "Once the owner has said start, run this again with --owner-started.".to_string(),
            ]
        },
    )
}

/// `orbit-mcp quick-setup --chain <c> --signers <a,b> --threshold <n> [--rpc <url>]`
///
/// The shipped surface over `onboard::runner::run_quick_setup`, the same
/// function the owner console's start/resume button calls. Stdout carries
/// exactly one JSON document describing how the run ended; the run's own
/// sentences go to stderr. Re-running the command resumes: receipts and the
/// chain are the whole memory. No Safe transaction-service API key is needed.
#[cfg(feature = "write")]
pub async fn run_quick_setup_cli(argv: &[String]) -> i32 {
    use crate::onboard::quick_setup::{QuickSetupInputs, Store};
    use crate::onboard::runner::{RunRequest, run_quick_setup};

    let args = match parse_args(argv) {
        Ok(a) => a,
        Err(e) => {
            eprintln!("orbit-mcp: {}", crate::redact::scrub(&e.to_string()));
            return 2;
        }
    };
    let want = |k: &str| args.get(k).and_then(|v| v.as_str()).map(str::to_string);

    let Some(chain) = want("chain") else {
        eprintln!("orbit-mcp: --chain is required (the chain name as configured)");
        return 2;
    };
    let Some(signers_raw) = want("signers") else {
        eprintln!(
            "orbit-mcp: --signers is required — the addresses that will own the Safe when the \
             operator hands it over"
        );
        return 2;
    };
    let mut signers = Vec::new();
    for part in signers_raw
        .split(',')
        .map(str::trim)
        .filter(|p| !p.is_empty())
    {
        match part.parse::<alloy::primitives::Address>() {
            Ok(a) => signers.push(a),
            Err(e) => {
                eprintln!("orbit-mcp: `{part}` is not an address: {e}");
                return 2;
            }
        }
    }
    if signers.is_empty() {
        eprintln!("orbit-mcp: --signers named nobody; the Safe would have no wallet to hand to");
        return 2;
    }
    // `parse_args` types a bare integer as a JSON number, so it is read as a
    // number or string. An absent flag defaults; a present-but-unreadable one
    // is an error.
    let threshold: u64 = match args.get("threshold") {
        None => 1,
        Some(serde_json::Value::Number(n)) => match n.as_u64() {
            Some(v) => v,
            None => {
                eprintln!("orbit-mcp: --threshold `{n}` is not a positive whole number");
                return 2;
            }
        },
        Some(serde_json::Value::String(t)) => match t.parse() {
            Ok(v) => v,
            Err(e) => {
                eprintln!("orbit-mcp: --threshold `{t}` is not a number: {e}");
                return 2;
            }
        },
        Some(other) => {
            eprintln!("orbit-mcp: --threshold `{other}` is not a number");
            return 2;
        }
    };
    if threshold == 0 || threshold > signers.len() as u64 {
        eprintln!(
            "orbit-mcp: --threshold {threshold} cannot be met by {} signer(s)",
            signers.len()
        );
        return 2;
    }

    // Quick setup deploys the Safe, so a config that names none is the
    // expected starting state, not an error.
    let settings = match Settings::load_allowing_no_safes() {
        Ok(s) => s,
        Err(e) => {
            // A missing config prints its own diagnosis and a single remedy,
            // never the generic message, whose remedy (`orbit-mcp onboard`)
            // asks for a Safe address that this user does not have.
            if !Settings::default_path().exists() {
                // One eprintln per line: a `\`-continued literal would carry
                // source indentation into the message.
                eprintln!(
                    "orbit-mcp: no configuration file at {}",
                    Settings::default_path().display()
                );
                eprintln!();
                eprintln!(
                    "Quick setup deploys the Safe for you, and it needs a config first. \
                     `orbit-mcp onboard` does this whole walk — it asks which describes you, \
                     writes the starter config, and routes back here. By hand instead:"
                );
                eprintln!("  1. `orbit-mcp init` — writes a starter config");
                eprintln!(
                    "  2. `orbit-mcp keystore-create --role operator` — creates the key this signs \
                     with"
                );
                eprintln!("  3. fund that operator address (well under $2 of gas on an L2)");
                eprintln!("  4. re-run this command");
            } else {
                eprintln!(
                    "orbit-mcp: configuration could not be loaded: {}",
                    crate::redact::scrub(&e.to_string())
                );
            }
            return 2;
        }
    };
    // Quick setup deploys a Safe, so it waits for the access code before any
    // chain or config write. This headless one-shot checks only the access
    // code; the Terms are asked on the page and in chat.
    if crate::access_code::needed(&settings) {
        println!("{}", crate::access_code::NEEDED_REFUSAL);
        println!("{}", crate::access_code::QUESTION);
        println!(
            "Set {ACCESS_CODE_ENV}=<code> and run `orbit-mcp onboard`, or run `orbit-mcp onboard --access-code <code>`."
        );
        return 3;
    }
    // This one-shot run commits its settings' module sources.
    if let Err(code) = commit_one_shot_sources(&settings) {
        return code;
    }

    // The CLI never calls `record_quick_setup_inputs`: the runner checks a
    // `collect_inputs` receipt only when one exists, so these lines are
    // printed here for the human.
    for line in [
        crate::onboard::context::adding_a_chain_line(
            &chain,
            &crate::onboard::context::set_up_elsewhere(&settings, &chain),
        ),
        crate::onboard::context::deploys_a_new_safe_line(
            &chain,
            &crate::onboard::context::configured_on_chain(&settings.machines, &chain),
        ),
    ]
    .into_iter()
    .flatten()
    {
        eprintln!("orbit-mcp: {line}");
    }

    let rpc = match want("rpc").or_else(|| {
        settings
            .rpc_urls
            .get(&chain)
            .and_then(|e| e.primary().map(str::to_string))
    }) {
        Some(u) => u,
        None => {
            eprintln!("orbit-mcp: no RPC configured for chain `{chain}`, and no --rpc given");
            return 2;
        }
    };

    // The shell is gated like run_quick_setup: a first setup in chat does not
    // create the Safe without the owner's start.
    if let Some(refusal) = quick_setup_cli_start_refusal(&settings, &chain, &args) {
        for line in refusal {
            eprintln!("orbit-mcp: {line}");
        }
        return 2;
    }

    // This subcommand signs and broadcasts (it deploys a Safe and a module with
    // the operator key). A per-process send lock cannot serialize two
    // processes, so it takes the same single-instance lock as every other
    // signing one-shot.
    let signing_role = crate::single_instance::acquire_as(
        &crate::settings::state_dir(),
        Some(crate::single_instance::HolderKind::Cli),
    );
    if !signing_role.is_acting() {
        let pid = match &signing_role {
            crate::single_instance::Role::Observing { holder_pid, .. } => *holder_pid,
            crate::single_instance::Role::Acting { .. } => 0,
        };
        eprintln!("{}", quick_setup_lock_held_message(pid));
        crate::single_instance::release(&signing_role);
        return 2;
    }

    let store = Store::at_state_dir();
    let inputs = match QuickSetupInputs::for_cli_resume(&store, &chain, signers, threshold) {
        Ok(inputs) => inputs,
        Err(error) => {
            eprintln!("orbit-mcp: {}", crate::redact::scrub(&error.to_string()));
            crate::single_instance::release(&signing_role);
            return 2;
        }
    };

    let wallet =
        match crate::chain::signer::build_wallet(&settings.signer, settings.mcp.dev_mode).await {
            Ok(Some(w)) => w,
            Ok(None) => {
                eprintln!(
                    "orbit-mcp: this configuration has no signer, and quick setup deploys a Safe — \
                 configure a keystore signer (`orbit-mcp keystore-create`)"
                );
                crate::single_instance::release(&signing_role);
                return 2;
            }
            Err(e) => {
                eprintln!(
                    "orbit-mcp: the operator signer could not be built: {}",
                    crate::redact::scrub(&e.to_string())
                );
                crate::single_instance::release(&signing_role);
                return 2;
            }
        };
    let operator = <alloy::network::EthereumWallet as alloy::network::NetworkWallet<
        alloy::network::Ethereum,
    >>::default_signer_address(&wallet);

    // The same key, in the form that signs a hash rather than a transaction:
    // `PROPOSER_SET` signs one off-chain EIP-712 message. Built before anything
    // is deployed, so a config that cannot produce it refuses at the start.
    let proposer = match crate::chain::signer::build_hash_signer(
        &settings.signer,
        settings.mcp.dev_mode,
    )
    .await
    {
        Ok(Some(s)) => s,
        Ok(None) => {
            eprintln!(
                "orbit-mcp: this configuration has no signer, and quick setup registers the \
                     operator as the Safe's proposer — configure a keystore signer (`orbit-mcp \
                     keystore-create`)"
            );
            crate::single_instance::release(&signing_role);
            return 2;
        }
        Err(e) => {
            eprintln!(
                "orbit-mcp: the operator key could not be built as a hash signer, which \
                     `proposer_set` needs: {e}"
            );
            crate::single_instance::release(&signing_role);
            return 2;
        }
    };

    let url: alloy::transports::http::reqwest::Url = match rpc.parse() {
        Ok(u) => u,
        Err(e) => {
            eprintln!(
                "orbit-mcp: `{}` is not a URL: {e}",
                crate::redact::scrub(&rpc)
            );
            crate::single_instance::release(&signing_role);
            return 2;
        }
    };
    use alloy::providers::Provider as _;
    let reader = alloy::providers::ProviderBuilder::new()
        .connect_client(crate::chain::pacing::client(url.clone()))
        .erased();
    let wallet = crate::onboard::creation_sent::wallet(&wallet, operator, store.state_dir());
    let signed = alloy::providers::ProviderBuilder::new()
        .with_simple_nonce_management()
        .wallet(wallet)
        .connect_client(crate::chain::pacing::client(url))
        .erased();

    let chain_id = match alloy::providers::Provider::get_chain_id(&reader).await {
        Ok(id) => id,
        Err(e) => {
            eprintln!(
                "orbit-mcp: the chain id could not be read from {}: {}",
                crate::redact::scrub(&rpc),
                crate::redact::scrub(&e.to_string())
            );
            crate::single_instance::release(&signing_role);
            return 2;
        }
    };

    // The global mandate, when one is on disk. Read directly rather than
    // through a registry handle: this one-shot only needs to know whether the
    // ceremony is already covered.
    let mandate_path = crate::policy::registry::default_global_mandate_path();
    // This one-shot establishes the active view.
    crate::policy::registry::record_landed_at(&mandate_path, &settings.state_dir(), &settings);
    // The registry's canonical view, so the coverage check reads configured
    // keys like every other consumer.
    let mandate = std::fs::read_to_string(&mandate_path)
        .ok()
        .and_then(|src| crate::policy::global::parse_global(&src).ok())
        .map(|m| crate::policy::registry::canonical_view_in(&m, &settings));

    let req = RunRequest {
        chain_id,
        chain_name: &chain,
        // The one endpoint is the run's own, which the re-read covers already.
        receipt_rpcs: Vec::new(),
        operator,
        inputs,
        proposer,
        mandate: mandate.as_ref(),
        // This one-shot has no corridor to draft a mandate beside an owner
        // batch, so it never stops for one.
        mandate_need: crate::onboard::corridor::MandateNeed::None,
        configured_safe: None,
    };

    eprintln!("orbit-mcp quick-setup: chain {chain} (id {chain_id}), operator {operator}");
    let http = reqwest::Client::new();
    let report = run_quick_setup(&signed, &reader, &http, &store, &req).await;

    for line in &report.lines {
        eprintln!("  {line}");
    }
    eprintln!(
        "  reached: {}{}",
        report.reached.label(),
        if report.complete { " (complete)" } else { "" }
    );

    // As soon as Safe+module exist, write `[safes.*]` and the starter-kit
    // swapper line.
    if let (Some(safe), Some(module)) = (report.safe, report.module) {
        use crate::onboard::corridor::{self, ExistingMachine};
        let path = settings.config_path();
        let existing = ExistingMachine::from_settings(&settings);
        let now = chrono::Utc::now().timestamp();
        // The module's own deploy block when the receipt has none, read on this
        // run's endpoint.

        let deploy_block = corridor::deploy_block_to_record(
            report.deploy_block,
            existing.iter().any(|m| m.safe == safe && m.chain == chain),
            Some(&reader),
            &[],
            module,
            corridor::RECORD_DEPLOY_BLOCK_BUDGET,
        )
        .await;
        match corridor::record_deployed_safe(
            &path,
            &chain,
            safe,
            module,
            &existing,
            now,
            deploy_block,
        ) {
            Ok(out) => match corridor::write_starter_swapper(&path, out.machine(), now + 1) {
                Ok(_) => {
                    eprintln!();
                    eprintln!(
                        "{}",
                        corridor::working_kit_next(out.machine(), report.complete)
                    );
                }
                Err(e) => {
                    eprintln!();
                    eprintln!(
                        "`{}` is in Orbit's config but the starter-kit swapper mapping \
                             was not written: {e}",
                        out.machine()
                    );
                }
            },
            Err(e) => {
                eprintln!();
                eprintln!(
                    "the Safe is on chain ({safe}) but could not be written into {}: {e}",
                    path.display()
                );
            }
        }
    }

    crate::single_instance::release(&signing_role);

    let doc = serde_json::json!({
        "chain": report.chain,
        "reached": report.reached.label(),
        "complete": report.complete,
        "stopped": report.stopped,
        "lines": report.lines,
        "safe": report.safe.map(|a| a.to_string()),
        "module": report.module.map(|a| a.to_string()),
    });
    println!("{doc}");
    if report.complete || report.stopped.is_none() {
        0
    } else {
        1
    }
}

/// The `orbit-mcp <tool> [--args…]` entry point.
///
/// Returns `None` when `argv` is not a tool invocation, so `main` can fall
/// through to the server path.
pub async fn try_run(argv: &[String]) -> Option<i32> {
    let name = argv.first()?.as_str();
    if name.starts_with('-') {
        return None;
    }
    // The opinionated entry point.
    if name == "onboard" {
        return Some(run_onboard(&argv[1..]).await);
    }
    #[cfg(feature = "write")]
    if name == "quick-setup" {
        // DIA-3420: it deploys and signs like `run_quick_setup`.
        if let Some(why) = subcommand_refusal(name, this_process_at_terminal()) {
            eprintln!("orbit-mcp: {why}");
            return Some(2);
        }
        return Some(run_quick_setup_cli(&argv[1..]).await);
    }
    // `call` is the explicit form; a bare tool name works too, but only for a
    // name the server actually offers, so a mistyped subcommand still reaches
    // main's own dispatch.
    let (tool, rest) = if name == "call" {
        (argv.get(1)?.as_str(), &argv[2.min(argv.len())..])
    } else if crate::tools::Service::tool_names()
        .iter()
        .any(|t| t == name)
    {
        (name, &argv[1..])
    } else {
        return None;
    };

    // Before anything is read or written: no link is made, and an open one stays.
    if let Some(why) = one_shot_refusal(tool) {
        eprintln!("orbit-mcp: {why}");
        return Some(2);
    }
    // DIA-3420: before anything is read or written, a tool that signs, sends
    // or makes keys needs a person at the terminal.
    if let Some(why) = shell_refusal(tool, this_process_at_terminal()) {
        eprintln!("orbit-mcp: {why}");
        return Some(2);
    }

    let args = match parse_tool_args(tool, rest) {
        Ok(a) => a,
        Err(e) => {
            eprintln!("orbit-mcp: {}", crate::redact::scrub(&e.to_string()));
            return Some(2);
        }
    };

    // `configure_safe` is how a Safe gets into the config, so it must load
    // without a `[safes.*]` entry; every other tool keeps that requirement.
    let settings = match if tool == "configure_safe" {
        Settings::load_allowing_no_safes()
    } else {
        Settings::load()
    } {
        Ok(s) => s,
        Err(e) => {
            eprintln!(
                "orbit-mcp: configuration could not be loaded: {}",
                crate::redact::scrub(&e.to_string())
            );
            return Some(2);
        }
    };
    // Committed before the tool runs, as the Service does.
    if let Err(code) = commit_one_shot_sources(&settings) {
        return Some(code);
    }

    // A one-shot that signs does not take `kit.lock`: the operator nonce race
    // is closed by the send gate, which every sender (including this one-shot's
    // pipeline) takes via `<state>/send.lock`. `kit.lock` means "this process
    // runs the pollers and signs bridge claims".
    // Claim fd 1 before the tool runs: the tool's JSON is this surface's wire,
    // and library code (the transpiler crate) prints to stdout. Everything else
    // in the process lands on stderr.
    let real_stdout = crate::stdio::claim();

    // Positive control for the stdout boundary, as in the server: with this set
    // the CLI deliberately emits a non-JSON line. Debug-only.
    #[cfg(debug_assertions)]
    if std::env::var("ORBIT_TEST_STRAY_STDOUT").is_ok() {
        println!("STRAY-NOT-JSON: pretending to be the transpiler");
    }

    if SIGNING_TOOLS.contains(&tool) {
        tracing::debug!(
            tool,
            "signing one-shot: serialized by the send gate, not refused on kit.lock"
        );
    }

    match call_tool_for(settings, tool, args, true).await {
        Ok(v) => {
            // Write the result to the claimed descriptor, not `println!`: fd 1
            // now points at stderr. See `crate::stdio`.
            use std::io::Write as _;
            let mut out = real_stdout;
            let _ = writeln!(
                out,
                "{}",
                serde_json::to_string_pretty(&v).unwrap_or_default()
            );
            let _ = out.flush();
            Some(0)
        }
        Err(e) => {
            // The refusal goes to stderr and the exit code is non-zero, so a
            // script can branch on it; the message is the server's own.
            eprintln!("orbit-mcp: {}", crate::redact::scrub(&e.to_string()));
            Some(1)
        }
    }
}

#[cfg(test)]
#[path = "cli_help_tests.rs"]
mod help_tests;

#[cfg(test)]
mod tests {
    use super::*;

    /// `orbit-mcp quick-setup` on a chat first setup refuses to create the Safe
    /// without `--owner-started`, with the tool's words; with it, or on the
    /// wizard, it proceeds.
    #[cfg(feature = "write")]
    #[tokio::test]
    async fn the_shell_quick_setup_waits_for_the_owners_start() {
        let dir = tempfile::tempdir().unwrap();
        let svc =
            crate::tools::tests::offline_service_with(dir.path(), |s| s.machines.clear()).await;
        let settings = svc.settings();
        let args = |extra: &[&str]| {
            let mut argv: Vec<String> = vec!["--chain".into(), "base".into()];
            argv.extend(extra.iter().map(|s| s.to_string()));
            parse_args(&argv).unwrap()
        };
        let refusal = quick_setup_cli_start_refusal(&settings, "base", &args(&[]))
            .expect("a chat first setup waits for the start");
        assert_eq!(refusal[0], crate::tools::write_tools::OWNER_START_REFUSAL);
        assert!(refusal[1].contains("--owner-started"), "{}", refusal[1]);
        assert!(
            quick_setup_cli_start_refusal(&settings, "base", &args(&["--owner-started"])).is_none()
        );
        crate::onboard::surface::record(dir.path(), crate::onboard::surface::Surface::Wizard)
            .unwrap();
        assert!(quick_setup_cli_start_refusal(&settings, "base", &args(&[])).is_none());
    }

    /// A one-shot `run_quick_setup` follows the background run to its end
    /// instead of exiting with the run mid-step.
    #[test]
    fn a_one_shot_quick_setup_waits_for_the_background_run() {
        use serde_json::json;
        assert!(super::quick_setup_poll_done(&json!({"status": "running"})).is_none());
        let full = json!({"complete": true, "owner_batch_ready": true});
        assert_eq!(
            super::quick_setup_poll_done(
                &json!({"status": "finished", "ok": true, "result": full})
            )
            .unwrap()
            .unwrap(),
            full
        );
        let err = super::quick_setup_poll_done(
            &json!({"status": "finished", "ok": false, "error": {"message": "stopped"}}),
        )
        .unwrap()
        .unwrap_err();
        assert_eq!(err, "stopped");
        let other = json!({"status": "stopped", "next": "run again"});
        assert_eq!(
            super::quick_setup_poll_done(&other).unwrap().unwrap(),
            other
        );
    }

    /// The busy-lock refusal is one line under 120 characters, no "REFUSED"
    /// prefix; with no recorded holder kind it names the pid.
    #[cfg(feature = "write")]
    #[test]
    fn a_busy_lock_refusal_is_one_short_line() {
        // Every kind, and none of them read from this machine.
        for kind in [
            Some(crate::single_instance::HolderKind::OwnerServe),
            Some(crate::single_instance::HolderKind::McpHost),
            Some(crate::single_instance::HolderKind::Cli),
            None,
        ] {
            let m = quick_setup_lock_held_message_for(kind, 4242);
            let line = m.strip_prefix("orbit-mcp: ").unwrap_or(&m);
            assert!(line.len() < 120, "{m}");
            assert_eq!(line.lines().count(), 1, "{m}");
            assert!(line.ends_with('.'), "{m}");
            assert!(!m.contains("REFUSED"), "{m}");
        }
        let msg = quick_setup_lock_held_message_for(None, 4242);
        let line = msg.strip_prefix("orbit-mcp: ").unwrap_or(&msg);
        assert!(line.len() < 120, "{msg}");
        assert_eq!(line.lines().count(), 1, "{msg}");
        assert!(line.ends_with('.'), "{msg}");
        assert!(!msg.contains("REFUSED"), "{msg}");
        assert!(!msg.contains("Do not start a second signer"), "{msg}");
        assert!(msg.contains("pid 4242"), "{msg}");
        assert!(
            !msg.contains(
                "Stop the other process and re-run; re-running is how this command resumes"
            ),
            "that was the deadlock: {msg}"
        );
    }

    #[test]
    fn args_parse_into_the_shapes_tool_schemas_expect() {
        let v = parse_args(&[
            "--safe".into(),
            "my-safe".into(),
            "--fresh".into(),
            "true".into(),
            "--limit=5".into(),
            "--deep".into(),
        ])
        .unwrap();
        assert_eq!(v["safe"], "my-safe");
        assert_eq!(v["fresh"], true);
        assert_eq!(v["limit"], 5);
        assert_eq!(v["deep"], true, "a bare --flag is true");
    }

    /// An address is not valid JSON and must survive as a string — coercing it
    /// would hand every tool a malformed `safe`/`token` argument.
    #[test]
    fn input_amount_stays_a_decimal_string() {
        let v = parse_args(&[
            "--input_amount".into(),
            "1000000".into(),
            "--slippage_bps".into(),
            "50".into(),
        ])
        .unwrap();
        assert!(
            v["input_amount"].is_string(),
            "CLI must not coerce input_amount to a JSON integer: {v}"
        );
        assert_eq!(v["input_amount"], "1000000");
        for key in ["input_amount_raw", "input_amount_human"] {
            let args = parse_args(&[format!("--{key}"), "1000000".into()]).unwrap();
            assert_eq!(args[key], "1000000");
        }
        assert_eq!(v["slippage_bps"], 50);
    }

    /// A number-looking value for an argument the tool's schema takes as text
    /// reaches the tool as that text; arguments the schema takes as numbers
    /// keep their number.
    // The perp tools exist only in the read-write build.
    #[cfg(feature = "write")]
    #[test]
    fn number_like_text_arguments_follow_the_tool_schema() {
        let argv = |pairs: &[(&str, &str)]| -> Vec<String> {
            pairs
                .iter()
                .flat_map(|(k, v)| [format!("--{k}"), v.to_string()])
                .collect()
        };
        let v = parse_tool_args(
            "prepare_perp_order",
            &argv(&[
                ("safe", "main"),
                ("market", "BTC"),
                ("size_usd", "11"),
                ("size", "007"),
                ("limit_price", "81907"),
                ("slippage_bps", "50"),
                ("reduce_only", "true"),
            ]),
        )
        .unwrap();
        assert_eq!(v["size_usd"], "11", "{v}");
        assert_eq!(
            v["size"], "007",
            "the raw text, not a re-printed number: {v}"
        );
        assert_eq!(v["limit_price"], "81907", "{v}");
        assert_eq!(
            v["slippage_bps"], 50,
            "a number argument stays a number: {v}"
        );
        assert_eq!(v["reduce_only"], true, "{v}");

        let v = parse_tool_args(
            "protect_position",
            &argv(&[("stop_loss_price", "79450"), ("take_profit_price", "84350")]),
        )
        .unwrap();
        assert_eq!(v["stop_loss_price"], "79450", "{v}");
        assert_eq!(v["take_profit_price"], "84350", "{v}");

        // A tool Orbit does not offer falls back to the generic typing.
        let v = parse_tool_args("no_such_tool", &argv(&[("n", "5")])).unwrap();
        assert_eq!(v["n"], 5);
    }

    /// One JSON object after the tool name is the whole arguments, as an MCP
    /// host sends them; anything else still refuses plainly.
    #[test]
    fn one_json_object_is_the_whole_arguments() {
        let one = |s: &str| vec![s.to_string()];
        let v = parse_tool_args(
            "get_swap_quote",
            &one(r#"{"safe":"hyperevm-safe","input_amount":"1","fresh":true}"#),
        )
        .unwrap();
        assert_eq!(
            v,
            serde_json::json!({"safe":"hyperevm-safe","input_amount":"1","fresh":true})
        );
        let e = parse_args(&one(r#"["not","an","object"]"#)).unwrap_err();
        assert!(e.contains("--name value"), "{e}");
        let e = parse_args(&one(r#"{"broken": "#)).unwrap_err();
        assert!(e.contains("not a JSON object"), "{e}");
        // `--name value` still works next to it.
        let v = parse_args(&["--safe".into(), "x".into()]).unwrap();
        assert_eq!(v["safe"], "x");
        assert!(crate::host_ops::CALL_HELP.contains("ONE JSON object"));
    }

    /// Every top-level `String` / `Option<String>` field of every tool is read
    /// as text.
    // The perp tools exist only in the read-write build.
    #[cfg(feature = "write")]
    #[test]
    fn every_tool_string_field_is_read_as_text() {
        let keys = |tool: &str| {
            text_keys(
                &crate::tools::Service::tool_descriptor(tool)
                    .unwrap()
                    .input_schema,
            )
        };
        let perp = keys("prepare_perp_order");
        for k in ["safe", "market", "size", "size_usd", "limit_price"] {
            assert!(perp.iter().any(|p| p == k), "{k} missing from {perp:?}");
        }
        assert!(!perp.iter().any(|p| p == "slippage_bps"), "{perp:?}");
        assert!(!perp.iter().any(|p| p == "reduce_only"), "{perp:?}");
        let protect = keys("protect_position");
        for k in ["stop_loss_price", "take_profit_price"] {
            assert!(
                protect.iter().any(|p| p == k),
                "{k} missing from {protect:?}"
            );
        }
    }

    #[test]
    fn hex_addresses_stay_strings() {
        let v = parse_args(&[
            "--token".into(),
            "0x5aFE00000000000000000000000000000000A001".into(),
        ])
        .unwrap();
        assert!(v["token"].is_string());
        assert_eq!(v["token"], "0x5aFE00000000000000000000000000000000A001");
    }

    #[test]
    fn a_positional_argument_is_refused_not_guessed() {
        let err = parse_args(&["verify_setup".into()]).unwrap_err();
        assert!(err.contains("unexpected argument"), "{err}");
    }

    /// A `[`/`{` value parses as structured JSON, so tools with structured
    /// arguments are reachable from the shell.
    #[test]
    fn structured_json_arguments_parse() {
        let v = parse_args(&[
            "--add_packages".into(),
            r#"[{"package_id":"dialectic/borrow"}]"#.into(),
        ])
        .unwrap();
        assert!(v["add_packages"].is_array(), "{v}");
        assert_eq!(v["add_packages"][0]["package_id"], "dialectic/borrow");

        let v = parse_args(&[
            "--profile".into(),
            r#"{"intent":"yield","risk":"conservative"}"#.into(),
        ])
        .unwrap();
        assert_eq!(v["profile"]["intent"], "yield");

        // A malformed JSON-shaped value stays a string; it reaches the tool and
        // gets the deserialize error, never a silent drop.
        let v = parse_args(&["--x".into(), "{not json".into()]).unwrap();
        assert!(v["x"].is_string());
    }
}

/// Every branch of the enumeration tree, driven with constructed discoveries
/// and scripted answers; no chain required.
#[cfg(test)]
mod choose_tests {
    use super::{ModuleChoice, choose_from_enumeration};
    use crate::onboard::discover::{Candidate, Discovery};

    fn candidate(addr: &str, verified: bool, slot: usize) -> Candidate {
        Candidate {
            address: addr.to_string(),
            slot,
            matched: vec![],
            did_not_match: if verified { vec![] } else { vec!["x".into()] },
            code_bytes: if verified { 45 } else { 0 },
            verified,
            unread: false,
        }
    }

    fn discovery(candidates: Vec<Candidate>, verdict: &str, block: Option<u64>) -> Discovery {
        Discovery {
            safe: "0x0e".into(),
            chain: "mainnet".into(),
            enabled_modules: candidates.len(),
            candidates,
            proposed_module: None,
            proposed_deploy_block: block,
            verdict: verdict.into(),
            config_snippet: None,
        }
    }

    fn answers(list: &[&str]) -> impl FnMut(&str) -> Option<String> {
        let owned: Vec<String> = list.iter().map(|s| s.to_string()).collect();
        let mut i = 0;
        move |_q: &str| {
            let a = owned.get(i).cloned();
            i += 1;
            a
        }
    }

    /// One enabled makinaX module: ONE yes/no, never an address question.
    #[test]
    fn one_verified_module_default_yes_adopts_it() {
        let d = Ok(discovery(
            vec![candidate("0x1333", true, 1)],
            "one verified",
            Some(42),
        ));
        let got = choose_from_enumeration(&d, &mut answers(&[""]));
        assert_eq!(got, ModuleChoice::Adopt("0x1333".into(), Some(42)));
    }

    /// "no" routes to the address question — the user wants a different one.
    #[test]
    fn one_verified_module_declined_asks_for_an_address() {
        let d = Ok(discovery(
            vec![candidate("0x1333", true, 1)],
            "one verified",
            Some(42),
        ));
        let got = choose_from_enumeration(&d, &mut answers(&["n"]));
        assert_eq!(got, ModuleChoice::AskAddress);
    }

    /// Several verified: a numbered pick adopts (deploy_block stays lazy);
    /// "0 = none of these" routes to the address question.
    #[test]
    fn multiple_verified_modules_pick_or_none() {
        let d = Ok(discovery(
            vec![candidate("0xaaaa", true, 1), candidate("0xbbbb", true, 2)],
            "two verified",
            None,
        ));
        let got = choose_from_enumeration(&d, &mut answers(&["2"]));
        assert_eq!(got, ModuleChoice::Adopt("0xbbbb".into(), None));
        let got = choose_from_enumeration(&d, &mut answers(&["0"]));
        assert_eq!(got, ModuleChoice::AskAddress);
    }

    /// Modules enabled but none is makinaX: the verdict is repeated (its
    /// distinct wording is asserted in discover's own tests) and the address
    /// question runs.
    #[test]
    fn enabled_but_none_makinax_asks_for_an_address() {
        let d = Ok(discovery(
            vec![candidate("0xcccc", false, 1)],
            "none answered",
            None,
        ));
        assert_eq!(
            choose_from_enumeration(&d, &mut answers(&[])),
            ModuleChoice::AskAddress
        );
    }

    /// No modules enabled — the normal first-time state — asks for the
    /// address after the normal-before-the-batch verdict.
    #[test]
    fn none_enabled_asks_for_an_address() {
        let d = Ok(discovery(vec![], "NORMAL before onboarding", None));
        assert_eq!(
            choose_from_enumeration(&d, &mut answers(&[])),
            ModuleChoice::AskAddress
        );
    }

    /// A dead RPC must not strand the walk: fall through to the question.
    #[test]
    fn enumeration_failure_asks_for_an_address() {
        let d: crate::Result<Discovery> = Err(crate::Error::Rpc("dead".into()));
        assert_eq!(
            choose_from_enumeration(&d, &mut answers(&[])),
            ModuleChoice::AskAddress
        );
    }
}

/// The two questions a blank-slate owner meets, driven with scripted answers
/// and no terminal.
///
/// `#[cfg(test)]` keeps this module out of the shipped library build.
#[cfg(test)]
mod route_tests {
    use super::{Route, SafeAnswer, ask_safe_address, choose_route};

    /// Records what the user was asked, not only what they answered.
    struct Fake {
        answers: Vec<String>,
        i: usize,
        seen: Vec<String>,
    }

    impl Fake {
        fn new(list: &[&str]) -> Self {
            Fake {
                answers: list.iter().map(|s| s.to_string()).collect(),
                i: 0,
                seen: Vec::new(),
            }
        }
        fn ask(&mut self) -> impl FnMut(&str) -> Option<String> + '_ {
            move |q: &str| {
                self.seen.push(q.to_string());
                let a = self.answers.get(self.i).cloned();
                self.i += 1;
                a
            }
        }
    }

    /// "I don't have one" is recognised as the no-Safe answer.
    #[test]
    fn i_dont_have_one_is_an_answer_not_an_error() {
        let mut f = Fake::new(&["I don't have one"]);
        let got = ask_safe_address(&mut f.ask());
        assert_eq!(got, Some(SafeAnswer::NoSafeYet));
    }

    /// The same meaning, the ways people actually write it.
    #[test]
    fn the_ways_people_say_they_have_no_safe_all_land_in_the_same_place() {
        for said in [
            "i don't have one",
            "I dont have one",
            "none",
            "no",
            "n",
            "I don't have a safe",
            "no safe",
            "I need one",
        ] {
            let mut f = Fake::new(&[said]);
            assert_eq!(
                ask_safe_address(&mut f.ask()),
                Some(SafeAnswer::NoSafeYet),
                "{said:?} was not understood as having no Safe"
            );
        }
    }

    /// The mirror: a real address is still a real address.
    #[test]
    fn a_real_address_is_still_a_real_address() {
        // A canonical dummy address, not a real Safe. All-digit, so there is no
        // checksum to get wrong.
        let addr = "0x1111111111111111111111111111111111111111";
        let mut f = Fake::new(&[addr]);
        match ask_safe_address(&mut f.ask()) {
            Some(SafeAnswer::Address(a)) => assert_eq!(a.to_checksum(None), addr),
            other => panic!("a valid Safe address did not parse: {other:?}"),
        }
    }

    /// Empty input re-asks and says something, so the user can tell a
    /// swallowed keystroke from a stopped program.
    #[test]
    fn empty_input_re_asks_but_says_why() {
        let mut f = Fake::new(&["", "0x1111111111111111111111111111111111111111"]);
        let got = ask_safe_address(&mut f.ask());
        assert!(matches!(got, Some(SafeAnswer::Address(_))));
        assert_eq!(f.seen.len(), 2, "empty input must re-ask exactly once here");
        assert_ne!(
            f.seen[0], f.seen[1],
            concat!(
                "the re-ask repeated the same prompt verbatim, which is what ",
                "made the loop unreadable — the second must say what happened",
            )
        );
    }

    /// The escape is visible in the prompt.
    #[test]
    fn the_prompt_itself_offers_the_way_out() {
        let mut f = Fake::new(&["none"]);
        let _ = ask_safe_address(&mut f.ask());
        let asked = f.seen.join(" ");
        assert!(
            asked.contains("don't have one"),
            "the prompt never tells the reader they may say so: {asked:?}"
        );
    }

    /// EOF still ends the question.
    #[test]
    fn eof_still_ends_the_question() {
        let mut f = Fake::new(&[]);
        assert_eq!(ask_safe_address(&mut f.ask()), None);
    }

    /// The flow question routes both ways, because a router that always returns
    /// one answer passes any single-direction test.
    #[test]
    fn the_flow_question_names_ssh_and_does_not_ask_for_a_safe() {
        let mut f = Fake::new(&["1"]);
        let _ = choose_route(&mut f.ask());
        let asked = f.seen.join(" ");
        assert!(
            asked.contains("SSH") || asked.contains("port-forward"),
            "{asked:?}"
        );
        assert!(
            !asked.to_lowercase().contains("i already have a safe"),
            "surface first, not have-a-Safe: {asked:?}"
        );
    }

    #[test]
    fn the_flow_question_routes_both_ways() {
        let mut f = Fake::new(&["1"]);
        assert_eq!(choose_route(&mut f.ask()), Some(Route::Wizard));
        let mut f = Fake::new(&["2"]);
        assert_eq!(choose_route(&mut f.ask()), Some(Route::Chat));
    }

    #[test]
    fn the_flow_question_understands_words_too() {
        for (said, want) in [
            ("wizard", Route::Wizard),
            ("console", Route::Wizard),
            ("ui", Route::Wizard),
            ("chat", Route::Chat),
            ("conversation", Route::Chat),
        ] {
            let mut f = Fake::new(&[said]);
            assert_eq!(choose_route(&mut f.ask()), Some(want), "{said:?}");
        }
    }

    /// An unrecognised answer re-asks and says it did not understand.
    #[test]
    fn an_unrecognised_answer_re_asks_visibly() {
        let mut f = Fake::new(&["banana", "2"]);
        assert_eq!(choose_route(&mut f.ask()), Some(Route::Chat));
        assert_eq!(f.seen.len(), 2);
        assert_ne!(
            f.seen[0], f.seen[1],
            "the second ask must acknowledge the first was not understood"
        );
    }

    #[test]
    fn the_flow_question_ends_on_eof() {
        let mut f = Fake::new(&[]);
        assert_eq!(choose_route(&mut f.ask()), None);
    }
}

/// The chain question is a confirm-or-narrow multi-select over probe results,
/// driven with constructed probes and scripted answers; no chain required.
#[cfg(test)]
mod choose_chains_tests {
    use super::{ChainPick, ProbeOutcome, choose_chains};

    fn answers(list: &[&str]) -> impl FnMut(&str) -> Option<String> {
        let owned: Vec<String> = list.iter().map(|s| s.to_string()).collect();
        let mut i = 0;
        move |_q: &str| {
            let a = owned.get(i).cloned();
            i += 1;
            a
        }
    }

    fn pick(chain: &str) -> ChainPick {
        ChainPick {
            chain: chain.into(),
            rpc: None,
        }
    }

    /// A Safe found on two chains: one question, Enter takes the whole found
    /// set.
    #[test]
    fn enter_confirms_every_found_chain() {
        let probes = vec![
            ("mainnet".to_string(), ProbeOutcome::Safe),
            ("base".to_string(), ProbeOutcome::Safe),
        ];
        let got = choose_chains(&probes, &mut answers(&[""])).unwrap();
        assert_eq!(got, vec![pick("mainnet"), pick("base")]);
    }

    /// Narrowing: naming a subset selects exactly it, order as typed,
    /// duplicates collapsed.
    #[test]
    fn names_narrow_the_found_set() {
        let probes = vec![
            ("mainnet".to_string(), ProbeOutcome::Safe),
            ("base".to_string(), ProbeOutcome::Safe),
        ];
        let got = choose_chains(&probes, &mut answers(&["base, base"])).unwrap();
        assert_eq!(got, vec![pick("base")]);
        let got = choose_chains(&probes, &mut answers(&["base mainnet"])).unwrap();
        assert_eq!(got, vec![pick("base"), pick("mainnet")]);
    }

    /// Found on one chain only: Enter proceeds with that one (the "found on X
    /// only (checked: …)" line prints above).
    #[test]
    fn a_single_found_chain_is_the_default() {
        let probes = vec![
            ("mainnet".to_string(), ProbeOutcome::Safe),
            ("base".to_string(), ProbeOutcome::NoContract),
        ];
        let got = choose_chains(&probes, &mut answers(&[""])).unwrap();
        assert_eq!(got, vec![pick("mainnet")]);
    }

    /// A known-but-not-found chain stays selectable (the user may know
    /// better than a flaky RPC); could-not-check likewise.
    #[test]
    fn not_found_and_unreachable_chains_are_selectable_by_name() {
        let probes = vec![
            ("mainnet".to_string(), ProbeOutcome::Safe),
            ("base".to_string(), ProbeOutcome::Unreachable("dead".into())),
        ];
        let got = choose_chains(&probes, &mut answers(&["mainnet base"])).unwrap();
        assert_eq!(got, vec![pick("mainnet"), pick("base")]);
    }

    /// An unknown name is a NEW chain: its RPC is asked for right there;
    /// declining the RPC skips it rather than blocking.
    #[test]
    fn an_unknown_name_asks_for_its_rpc() {
        let probes = vec![("mainnet".to_string(), ProbeOutcome::Safe)];
        let got = choose_chains(
            &probes,
            &mut answers(&["unichain", "https://uni.example/rpc"]),
        )
        .unwrap();
        assert_eq!(
            got,
            vec![ChainPick {
                chain: "unichain".into(),
                rpc: Some("https://uni.example/rpc".into()),
            }]
        );
        // Declined RPC → skipped → nothing selected → re-ask; then Enter
        // falls back to the found set.
        let got = choose_chains(&probes, &mut answers(&["unichain", "", ""])).unwrap();
        assert_eq!(got, vec![pick("mainnet")]);
    }

    /// Nothing found anywhere: no default exists — Enter re-asks until a
    /// name arrives; EOF surfaces as None (the caller prints the guidance).
    #[test]
    fn zero_found_has_no_default_and_eof_is_none() {
        let probes = vec![
            ("mainnet".to_string(), ProbeOutcome::NoContract),
            ("base".to_string(), ProbeOutcome::NoContract),
        ];
        let got = choose_chains(&probes, &mut answers(&["", "mainnet"])).unwrap();
        assert_eq!(got, vec![pick("mainnet")]);
        assert!(choose_chains(&probes, &mut answers(&[])).is_none());
    }
}

#[cfg(test)]
mod shell_dispatch_tests {
    use super::*;

    /// DIA-3420: every other shell subcommand, and why it stays open. A test
    /// fails when a subcommand `main` or [`try_run`] dispatches is on neither
    /// list, so a new one cannot slip past the gate.
    const OPEN_SUBCOMMANDS: &[(&str, &str)] = &[
        (
            "call",
            "dispatches a tool by name; each tool takes its own check (shell_refusal)",
        ),
        (
            "onboard",
            "checks the access code, writes the starter config and reads the status; signs, sends and makes no key",
        ),
        ("init", "writes the starter config only"),
        ("discover-module", "reads the chain only"),
        (
            "owner-serve",
            "serves the owner page, where every step needs the owner's token and, once a Safe is set up, their wallet",
        ),
        ("owner-url", "prints the owner page's link"),
        (
            "self-update",
            "moving to a newer checked release stays open, like the self_update tool; going back (--rollback, an older or the same --tag, a lower --floor) runs only at a person's terminal (self_update_shell_args)",
        ),
        (
            "support-bundle",
            "writes a private archive with secrets removed",
        ),
        ("doctor", "local checks only"),
        ("repair-database", "repairs the local position database"),
        (
            "recovery-export",
            "already needs a person at the terminal who types the confirmation (DIA-3416); no MCP tool does it",
        ),
        (
            "register-api-key",
            "stores a key the owner already has after a check with the curator; signs, sends and makes no key, and no MCP tool takes the key",
        ),
        (
            "hyperliquid-stop",
            "a brake: it only lowers risk; resuming needs the owner's wallet and is refused here (DIA-3544)",
        ),
    ];

    /// DIA-3420: from a shell with no person at the terminal, every tool that
    /// signs or sends (the `Broadcast` class) and every key tool refuses and
    /// names the MCP path; every other tool runs. At a terminal, all run.
    #[test]
    fn signing_and_key_tools_refuse_an_unattended_shell_and_others_do_not() {
        use crate::tools::annotations::{EFFECTS, Effect};
        let mut refused = 0;
        for (tool, effect) in EFFECTS {
            let why = shell_refusal(tool, false);
            if *effect == Effect::Broadcast || KEY_CUSTODY_TOOLS.contains(tool) {
                let why = why.unwrap_or_else(|| panic!("{tool} must refuse an unattended shell"));
                assert!(why.contains("MCP connection"), "{why}");
                assert!(why.contains("Nothing was done"), "{why}");
                assert!(why.contains("their own terminal"), "{why}");
                refused += 1;
            } else {
                assert!(why.is_none(), "{tool} is not a signing tool: {why:?}");
            }
            assert!(
                shell_refusal(tool, true).is_none(),
                "{tool} at a terminal runs"
            );
        }
        assert!(refused > 10, "the Broadcast class is not empty: {refused}");
        for t in [
            "execute_action",
            "run_quick_setup",
            "create_operator_keystore",
        ] {
            assert!(shell_refusal(t, false).is_some(), "{t}");
        }
        for t in ["health_check", "get_portfolio", "record_rpc_profile"] {
            assert!(shell_refusal(t, false).is_none(), "{t}");
        }
    }

    /// Every key tool is a real tool with an `EFFECTS` row, so a rename
    /// cannot slip it out of the gate.
    #[test]
    fn every_key_custody_tool_is_classified() {
        use crate::tools::annotations::EFFECTS;
        for t in KEY_CUSTODY_TOOLS {
            assert!(
                EFFECTS.iter().any(|(n, _)| n == t),
                "{t} has no EFFECTS row"
            );
        }
    }

    /// Review LOW 16 / 18: a tool that sends after the owner's signature, and one that can make
    /// the Hyperliquid key, both take the terminal check from a shell.
    #[test]
    fn signed_steps_and_root_composing_take_the_shell_gate() {
        for tool in ["owner_signed_step", "compose_root"] {
            assert!(needs_terminal(tool), "{tool}");
            assert!(shell_refusal(tool, false).is_some(), "{tool}");
            assert!(shell_refusal(tool, true).is_none(), "{tool}");
        }
    }

    /// The gate is the same "person at a terminal" test `recovery-export`
    /// uses: both streams must be a terminal.
    #[test]
    fn one_terminal_stream_is_not_enough() {
        for (stdin, stdout) in [(true, false), (false, true), (false, false)] {
            let at = at_terminal(stdin, stdout);
            assert!(!at);
            assert!(shell_refusal("execute_action", at).is_some());
        }
        assert!(shell_refusal("execute_action", at_terminal(true, true)).is_none());
    }

    /// A subcommand that does what a gated tool does refuses the same way and
    /// names that tool; the brake and every other subcommand do not.
    #[test]
    fn gated_subcommands_refuse_like_their_tool_and_name_it() {
        for (command, tool) in GATED_SUBCOMMANDS {
            assert!(needs_terminal(tool), "{command} stands for gated {tool}");
            let why = subcommand_refusal(command, false)
                .unwrap_or_else(|| panic!("{command} must refuse an unattended shell"));
            assert!(
                why.contains(&format!("Call {tool} through your MCP connection")),
                "{why}"
            );
            assert!(why.contains(&format!("`orbit-mcp {command}`")), "{why}");
            assert!(why.contains("Nothing was done"), "{why}");
            assert!(subcommand_refusal(command, true).is_none());
        }
        for (other, _) in OPEN_SUBCOMMANDS {
            assert!(subcommand_refusal(other, false).is_none(), "{other}");
        }
    }

    /// M6: `self-update` is open for a newer release, and going back is refused from a shell
    /// unless a person is at the terminal. One parse feeds the check and the run: a repeated
    /// option is refused. An unattended `--tag` run carries the floor and the installed check.
    #[test]
    fn self_update_going_back_needs_a_terminal() {
        use crate::update_policy::{
            NEWER_THAN_INSTALLED, ReleaseVersion, goes_back_from, shell_script_args,
        };
        let args = |a: &[&str]| a.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        let running = ReleaseVersion::parse("0.1.16").unwrap();
        for back in [
            &["--rollback"][..],
            &["--tag", "v0.1.15"],
            &["--tag", "v0.1.16"],
            &["--floor", "0.1.0"],
        ] {
            assert!(goes_back_from(&args(back), running), "{back:?}");
            let shell = shell_script_args(&args(back), false, running, "back");
            assert_eq!(shell, Err("back".to_string()), "{back:?}");
            assert!(shell_script_args(&args(back), true, running, "back").is_ok());
        }
        for forward in [&[][..], &["--tag", "v0.1.17"], &["--floor", "0.1.16"]] {
            assert!(!goes_back_from(&args(forward), running), "{forward:?}");
        }
        // Parser differential: a newer value first and an older one second never runs.
        for repeated in [
            &["--tag", "v0.1.17", "--tag", "v0.1.10"][..],
            &["--floor", "0.1.16", "--floor", "0.1.0"],
            &[
                "--triple",
                "aarch64-apple-darwin",
                "--triple",
                "aarch64-apple-darwin",
            ],
        ] {
            for attended in [false, true] {
                let e = shell_script_args(&args(repeated), attended, running, "back")
                    .expect_err("a repeated option is refused");
                assert!(e.contains("more than once"), "{e}");
            }
        }
        // Unattended --tag: floored at the running version, and newer than the installed binary.
        let run = shell_script_args(&args(&["--tag", "v0.1.17"]), false, running, "back").unwrap();
        assert_eq!(
            run,
            args(&[
                "--tag",
                "v0.1.17",
                "--floor",
                "0.1.16",
                NEWER_THAN_INSTALLED
            ])
        );
        let attended = shell_script_args(&args(&["--tag", "v0.1.17"]), true, running, "back");
        assert_eq!(attended.unwrap(), args(&["--tag", "v0.1.17"]));
        let why = self_update_shell_args(&args(&["--rollback"]), false).unwrap_err();
        assert!(why.contains("Nothing was done"), "{why}");
        assert!(self_update_shell_args(&args(&["--rollback"]), true).is_ok());
        assert!(self_update_shell_args(&args(&[]), false).is_ok());
    }

    /// Every subcommand `main` and `try_run` dispatch is either gated or on
    /// the open list with a reason, never both; a new one must be placed.
    #[test]
    fn every_subcommand_is_gated_or_open_with_a_reason() {
        let mut dispatched = std::collections::BTreeSet::new();
        for (source, marker) in [
            (
                include_str!("main.rs"),
                "argv.get(1).map(String::as_str) == Some(\"",
            ),
            (include_str!("cli.rs"), "if name == \""),
        ] {
            for (at, _) in source.match_indices(marker) {
                let rest = &source[at + marker.len()..];
                let name = &rest[..rest.find('"').unwrap()];
                dispatched.insert(name.to_string());
            }
        }
        assert!(
            dispatched.len() > 10,
            "the scan found the dispatch: {dispatched:?}"
        );
        for name in &dispatched {
            let gated = GATED_SUBCOMMANDS.iter().any(|(n, _)| n == name);
            let open = OPEN_SUBCOMMANDS.iter().find(|(n, _)| n == name);
            assert!(
                gated != open.is_some(),
                "`orbit-mcp {name}`: put it in GATED_SUBCOMMANDS (it signs, sends or makes keys) \
                 or in OPEN_SUBCOMMANDS with the reason it stays open, not both"
            );
            if let Some((_, why)) = open {
                assert!(!why.trim().is_empty(), "{name} needs a reason");
            }
            // M6: open for a newer release only; going back takes the terminal check.
            if name == "self-update" {
                let reason = open.map(|(_, why)| *why).unwrap_or_default();
                assert!(reason.contains("self_update_shell_args"), "{reason}");
                assert!(
                    self_update_shell_args(&["--rollback".to_string()], false).is_err(),
                    "self-update --rollback must refuse an unattended shell"
                );
            }
        }
        for (name, _) in GATED_SUBCOMMANDS.iter().chain(OPEN_SUBCOMMANDS) {
            assert!(
                dispatched.contains(*name),
                "{name} is listed but not dispatched"
            );
            assert!(
                crate::host_ops::SUBCOMMANDS_WITH_HELP.contains(name),
                "{name} has no help"
            );
        }
    }

    /// `orbit-mcp call --help` says so before anyone meets the refusal.
    #[test]
    fn the_call_help_names_the_terminal_rule() {
        assert!(crate::host_ops::CALL_HELP.contains("person is at the terminal"));
        assert!(crate::host_ops::CALL_HELP.contains("MCP connection"));
    }
}

#[cfg(test)]
mod signing_gate_tests {
    /// The SIGNING_TOOLS set must name real tools. Only meaningful in the write
    /// build, where the signing tools exist.
    #[cfg(feature = "write")]
    #[test]
    fn every_signing_tool_is_a_real_write_tool() {
        let names = crate::tools::Service::tool_names();
        for t in super::SIGNING_TOOLS {
            assert!(
                names.iter().any(|n| n == t),
                "SIGNING_TOOLS names `{t}`, which the write build does not offer — \
                 the gate is protecting a tool that no longer exists"
            );
        }
    }

    /// The read-only build offers no signing tool, so the gate never fires
    /// there.
    #[cfg(not(feature = "write"))]
    #[test]
    fn the_read_only_build_offers_no_signing_tool() {
        let names = crate::tools::Service::tool_names();
        for t in super::SIGNING_TOOLS {
            assert!(
                !names.iter().any(|n| n == t),
                "read-only build offers signing tool `{t}`"
            );
        }
    }
}

/// `onboard`'s access-code step.
#[cfg(test)]
mod access_code_step_tests {
    use super::*;

    /// A check server: `GOOD` is an access code, `REF` a referral-only one,
    /// anything else is invalid.
    async fn checker() -> String {
        let app = axum::Router::new().route(
            "/v1/codes/check",
            axum::routing::post(|axum::Json(b): axum::Json<serde_json::Value>| async move {
                match b["code"].as_str() {
                    Some("ORB-GOOD-9QXM") => (
                        axum::http::StatusCode::OK,
                        axum::Json(serde_json::json!({"valid": true, "access": true})),
                    ),
                    Some("ORB-REF0-0000") => (
                        axum::http::StatusCode::OK,
                        axum::Json(serde_json::json!({"valid": true, "access": false})),
                    ),
                    _ => (
                        axum::http::StatusCode::FORBIDDEN,
                        axum::Json(serde_json::json!({"error": "code_invalid"})),
                    ),
                }
            }),
        );
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", l.local_addr().unwrap());
        tokio::spawn(async move { axum::serve(l, app).await.unwrap() });
        url
    }

    fn settings(dir: &std::path::Path) -> Settings {
        let mut s: Settings = toml::from_str("").unwrap();
        s.state_dir = Some(dir.to_path_buf());
        s.packages.private_beta = true;
        s
    }

    fn never() -> impl FnMut() -> Option<String> {
        || panic!("no prompt expected")
    }

    #[test]
    fn the_flag_is_taken_out_of_the_arguments() {
        let argv = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        let (c, rest) =
            split_access_code(&argv(&["--safe", "x", "--access-code", "orb-1"])).unwrap();
        assert_eq!(c.as_deref(), Some("orb-1"));
        assert_eq!(rest, argv(&["--safe", "x"]));
        let (c, rest) = split_access_code(&argv(&["--access-code=ORB-2"])).unwrap();
        assert_eq!(c.as_deref(), Some("ORB-2"));
        assert!(rest.is_empty());
        assert!(split_access_code(&argv(&["--access-code"])).is_err());
        assert!(split_access_code(&argv(&["--access-code", "--safe"])).is_err());
        assert_eq!(split_access_code(&argv(&["--safe", "x"])).unwrap().0, None);
    }

    #[tokio::test]
    async fn a_flag_code_is_checked_and_kept() {
        let url = checker().await;
        let dir = tempfile::tempdir().unwrap();
        let s = settings(dir.path());
        assert_eq!(
            onboard_access_code_step(&s, Some("ORB-GOOD-9QXM"), false, &mut never(), &url).await,
            Ok(())
        );
        assert_eq!(
            crate::access_code::stored_code(dir.path()).as_deref(),
            Some("ORB-GOOD-9QXM")
        );
        // An invalid flag code is not finished, and clears nothing it shouldn't keep.
        let dir = tempfile::tempdir().unwrap();
        let s = settings(dir.path());
        assert_eq!(
            onboard_access_code_step(&s, Some("nope"), false, &mut never(), &url).await,
            Err(3)
        );
        assert_eq!(crate::access_code::stored_code(dir.path()), None);
    }

    #[tokio::test]
    async fn a_non_interactive_run_without_the_flag_stops_first() {
        let dir = tempfile::tempdir().unwrap();
        let s = settings(dir.path());
        assert_eq!(
            onboard_access_code_step(&s, None, false, &mut never(), "http://127.0.0.1:1").await,
            Err(3)
        );
        // Not needed: nothing asks.
        let mut off = settings(dir.path());
        off.packages.private_beta = false;
        assert_eq!(
            onboard_access_code_step(&off, None, true, &mut never(), "http://127.0.0.1:1").await,
            Ok(())
        );
    }

    #[tokio::test]
    async fn a_terminal_asks_again_after_a_wrong_code() {
        let url = checker().await;
        let dir = tempfile::tempdir().unwrap();
        let s = settings(dir.path());
        let mut answers = vec!["ORB-GOOD-9QXM", "ORB-REF0-0000", "wrong"];
        let mut read = || answers.pop().map(str::to_string);
        assert_eq!(
            onboard_access_code_step(&s, None, true, &mut read, &url).await,
            Ok(())
        );
        assert!(crate::access_code::stored_code(dir.path()).is_some());
        // Three wrong answers end the step, not finished.
        let dir = tempfile::tempdir().unwrap();
        let s = settings(dir.path());
        let mut read = || Some("wrong".to_string());
        assert_eq!(
            onboard_access_code_step(&s, None, true, &mut read, &url).await,
            Err(3)
        );
    }
}
