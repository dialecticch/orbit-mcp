use rmcp::ServiceExt;
use tracing_subscriber::{EnvFilter, fmt};

use orbit_mcp::{settings::Settings, tools::Service};

/// Wizard: create an encrypted keystore + print the role's config snippet.
/// Interactive I/O only — the testable core lives in keystore_wizard.
#[cfg(feature = "write")]
fn keystore_create(dir_arg: Option<String>, role_arg: Option<String>) -> eyre::Result<()> {
    use orbit_mcp::keystore_wizard as kw;
    let role = kw::parse_role(role_arg.as_deref())
        .map_err(|e| eyre::eyre!(orbit_mcp::redact::scrub(&e)))?;
    let dir = dir_arg
        .map(std::path::PathBuf::from)
        .unwrap_or_else(orbit_mcp::settings::default_keystore_dir);

    // DIA-3420: `main` lets this run only with a person at the terminal, so the
    // passphrase is $ORBIT_KEYSTORE_PASSPHRASE or that person's answer. An
    // empty answer has Orbit make a strong one; either way it is stored 0600
    // beside the keystore in the 0700 state dir and `[signer]` is wired.
    let pass: Option<String> = if let Ok(p) = std::env::var("ORBIT_KEYSTORE_PASSPHRASE") {
        Some(p)
    } else {
        let p = rpassword::prompt_password(format!(
            "New {} keystore passphrase (press Enter to have Orbit make one): ",
            role.name
        ))?;
        if p.is_empty() {
            None
        } else {
            let c = rpassword::prompt_password("Confirm passphrase: ")?;
            if p != c {
                eyre::bail!("passphrases do not match");
            }
            Some(p)
        }
    };

    // One flow for every surface (this CLI, the `create_operator_keystore`
    // tool, the console); the passphrase does not come back out of it.
    let cfg_path = orbit_mcp::settings::Settings::default_path();
    let p = kw::provision(&dir, role, pass.as_deref(), &cfg_path, time_now_unix())?;
    println!("{}", p.report);
    Ok(())
}

/// Unix time without pulling `SystemTime` handling into every call site.
fn time_now_unix() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

/// `orbit-mcp register-api-key --curator <name> --safe <address>`: the
/// credential's only local surface. This is the interactive shell around
/// `credentials` (prompt, echo-off read, validation call, printing).
///
/// It does not accept the value from argv or the environment (refused first by
/// `parse_register_args`), and it does not store an unvalidated key: a key
/// that 401s or a curator that cannot be reached both store nothing.
async fn register_api_key(argv: &[String]) -> i32 {
    use std::io::{IsTerminal, Read};

    use orbit_mcp::credentials::{self as cred, RegisterRequest, Validation};

    // The secret-bearing refusal outranks everything, including `--help` and
    // reading the config: a key on the command line is already in `ps`.
    if let Some(refusal) = cred::refuse_secret_bearing_flag(argv) {
        eprintln!("register-api-key: {refusal}");
        return 2;
    }
    // Answered before the config is touched, so `--help` only describes.
    if argv.iter().any(|a| a == "--help" || a == "-h") {
        println!("{}", orbit_mcp::host_ops::REGISTER_API_KEY_HELP);
        return 0;
    }

    // Settings may be absent early in onboarding; fall back to the compiled-in
    // curator pins so `--curator` can still default.
    let settings = orbit_mcp::settings::Settings::load().ok();
    let known: Vec<String> = match &settings {
        Some(s) if !s.packages.trusted_curators.is_empty() => {
            s.packages.trusted_curators.keys().cloned().collect()
        }
        _ => orbit_mcp::packages::catalog::BUILTIN_CURATOR_PINS
            .iter()
            .map(|(id, _)| id.to_string())
            .collect(),
    };

    let req = match cred::parse_register_args(argv, &known) {
        Ok(r) => r,
        Err(e) => {
            eprintln!(
                "register-api-key: {}",
                orbit_mcp::redact::scrub(&e.to_string())
            );
            return 2;
        }
    };
    let curator = match &req {
        RegisterRequest::Help => {
            println!("{}", orbit_mcp::host_ops::REGISTER_API_KEY_HELP);
            return 0;
        }
        RegisterRequest::Register { curator, .. } | RegisterRequest::Forget { curator } => {
            curator.clone()
        }
    };

    let dir = settings
        .as_ref()
        .map(|s| s.credentials_dir())
        .unwrap_or_else(|| orbit_mcp::settings::state_dir().join("credentials"));
    let store = cred::CredentialStore::new(dir);
    // The audit log records that a credential was registered or removed on
    // this machine (curator + last4, never the value). Opened at the configured
    // path, or the default beside the state dir when no config loads.
    #[cfg(feature = "write")]
    let audit = {
        let audit_path = settings
            .as_ref()
            .map(|s| s.mcp.audit_log.clone())
            .unwrap_or_else(|| orbit_mcp::settings::state_dir().join("audit.jsonl"));
        match orbit_mcp::safety::AuditLog::open(&audit_path) {
            Ok(a) => Some(a),
            Err(e) => {
                eprintln!(
                    "register-api-key: the audit log at {} could not be opened ({e}); the \
                     credential operation will proceed but will NOT be recorded there",
                    audit_path.display()
                );
                None
            }
        }
    };
    // The read-only distribution has no audit log; say so.
    #[cfg(not(feature = "write"))]
    eprintln!(
        "register-api-key: read-only build — this credential change is NOT recorded in an audit \
         log (the read-only distribution has none)"
    );

    if matches!(req, RegisterRequest::Forget { .. }) {
        return match store.forget(&curator) {
            Ok(existed) => {
                #[cfg(feature = "write")]
                if let Some(a) = &audit {
                    cred::audit_forgotten(a, "cli", &curator, existed);
                }
                if existed {
                    println!("{curator} feed credential removed.");
                } else {
                    println!("no {curator} feed credential was registered — nothing to remove.");
                }
                0
            }
            Err(e) => {
                eprintln!(
                    "register-api-key: {}",
                    orbit_mcp::redact::scrub(&e.to_string())
                );
                1
            }
        };
    }

    // Where to validate. Installed packages first: their manifests are local and
    // already verified, so this works when the catalog host is unreachable.
    let mut manifests: Vec<orbit_mcp::packages::PackageManifest> = Vec::new();
    if let Some(s) = &settings {
        let reg = orbit_mcp::packages::registry::PackageRegistry::new(s.registry_dir());
        for machine in s.machines.keys() {
            for p in reg.list(machine).unwrap_or_default() {
                manifests.push(p.manifest);
            }
        }
    }
    let mut serving = cred::validation_target(&manifests, &curator);
    let mut catalog_total = 0usize;
    if let Some(s) = &settings
        && let Some(url) = s.packages.catalog_url.as_deref()
        && serving.is_none()
        // The feed's catalog needs the key being registered; the builtin target below covers it.
        && orbit_mcp::packages::catalog::readable_before_key(url)
    {
        match orbit_mcp::packages::catalog::fetch_catalog(url, &s.packages.trusted_curators).await {
            Ok(cat) => {
                catalog_total = cat
                    .packages
                    .iter()
                    .filter(|m| m.curator.id == curator)
                    .filter(|m| m.chains.values().any(|c| c.feed.is_some()))
                    .count();
                if serving.is_none() {
                    serving = cred::validation_target(&cat.packages, &curator);
                }
            }
            Err(e) => {
                // Not fatal: an installed package may already have given an endpoint.
                // Reported because it changes the count printed at the end.
                eprintln!(
                    "register-api-key: the package catalog could not be read ({})",
                    orbit_mcp::redact::scrub(&e.to_string())
                );
            }
        }
    }
    if serving.is_none() {
        let trusted = settings
            .as_ref()
            .map(|s| s.packages.trusted_curators.clone())
            .unwrap_or_default();
        serving = cred::builtin_validation_target(&curator, &trusted);
    }
    let Some(target) = serving else {
        eprintln!(
            "register-api-key: no feed endpoint is known for curator `{curator}`, so a key cannot \
             be validated and NOTHING was stored.\n\nThe endpoint comes from a package manifest. \
             Either the catalog is unreachable, or `{curator}` publishes no feed-serving package. \
             Check `[packages].catalog_url` in your config and try again."
        );
        return 5;
    };

    // A TTY gets an echo-off prompt; anything else reads stdin, so
    // `orbit-mcp register-api-key --curator dialectic --safe <address> < keyfile` automates it.
    let key = if std::io::stdin().is_terminal() {
        // The prompt goes to stderr: stdout may be piped.
        orbit_mcp::stderr_scrub::prompt(&format!("{curator} feed API key (not echoed): "));
        let _ = std::io::Write::flush(&mut std::io::stderr());
        match rpassword::read_password() {
            Ok(k) => {
                eprintln!();
                k
            }
            Err(e) => {
                eprintln!(
                    "\nregister-api-key: could not read the key: {}",
                    orbit_mcp::redact::scrub(&e.to_string())
                );
                return 2;
            }
        }
    } else {
        let mut buf = String::new();
        if let Err(e) = std::io::stdin().read_to_string(&mut buf) {
            eprintln!(
                "register-api-key: could not read the key from stdin: {}",
                orbit_mcp::redact::scrub(&e.to_string())
            );
            return 2;
        }
        buf
    };
    let key = key.trim().to_string();
    if key.is_empty() {
        let safe = match &req {
            RegisterRequest::Register { safe: Some(s), .. } => Some(format!("{s:?}")),
            _ => None,
        };
        let register = orbit_mcp::key_scope::register_command(&curator, safe.as_deref());
        eprintln!(
            "register-api-key: no key was supplied — nothing was stored.\n\nType it at the prompt, \
             or pipe it in: `{register} < keyfile`"
        );
        return 2;
    }

    eprintln!("validating against {} …", target.endpoint);
    match cred::validate(&target, &key).await {
        Validation::Accepted => {}
        // The key is good but the subscription is not: store it, because
        // `get_billing_status` needs a registered key to report what is owed.
        Validation::NotEntitled { http, detail } => {
            eprintln!(
                "register-api-key: the key is VALID — `{curator}` accepted it — but the \
                 subscription does not currently entitle it (HTTP {http}: {detail}).\n\n\
                 Storing it anyway: this is a billing state, not a bad credential, and \
                 `get_billing_status` needs a registered key to tell you what is owed. \
                 Feed reads will fail until the subscription is active."
            );
        }
        Validation::Rejected { http, detail } => {
            eprintln!(
                "register-api-key: `{curator}` REJECTED this key (HTTP {http}: {detail}). Nothing \
                 was stored.\n\nThat is the curator's verdict on the credential, not a problem \
                 with this machine — check the key you were issued, or that the subscription is \
                 active."
            );
            return 4;
        }
        Validation::Unreachable(why) => {
            eprintln!(
                "register-api-key: the key could NOT be validated ({why}). Nothing was stored.\n\n\
                 This is not a verdict on your key — the curator did not answer. Storing it here \
                 would mean claiming a validation that never happened, which is exactly how a bad \
                 key surfaces three package installs later. Retry when `{}` answers.",
                target.endpoint
            );
            return 5;
        }
    }

    // Only Safe-bound credentials are stored. The Safe comes from `--safe`, and
    // the curator's billing status must name the same Safe before the file is
    // written; a key bound to no Safe is refused with the curator's own sentence.
    let RegisterRequest::Register {
        safe: Some(safe), ..
    } = &req
    else {
        eprintln!(
            "register-api-key: pass `--safe <address>`: this release stores Safe-bound credentials \
             only, and an unscoped key is refused at every install and quote. Nothing was stored.\n\n\
             orbit-mcp register-api-key --curator {curator} --safe 0x<your Safe address>"
        );
        return 2;
    };
    let safe = *safe;
    match cred::validate_binding(&target, &key).await {
        cred::Binding::Bound(bound) if bound == safe => {}
        cred::Binding::Bound(other) => {
            eprintln!(
                "register-api-key: `{curator}` binds this key to {other}, not to {safe}. Nothing was \
                 stored; register the key for the Safe it was issued to, or ask the curator for a key \
                 for this one."
            );
            return 4;
        }
        cred::Binding::Unbound => {
            eprintln!(
                "register-api-key: {} Nothing was stored.",
                cred::COMP_KEY_UNBOUND_NOTICE
            );
            return 4;
        }
        cred::Binding::Rejected { http, detail } => {
            eprintln!(
                "register-api-key: `{curator}` did not accept this key for billing status (HTTP {http}: {detail}). Nothing was stored."
            );
            return 4;
        }
        cred::Binding::Unreachable(why) => {
            eprintln!(
                "register-api-key: the key's Safe binding could NOT be read ({why}). Nothing was stored; retry when the curator answers."
            );
            return 5;
        }
    }
    let stored = match store.store(
        &curator,
        &key,
        &target.endpoint,
        time_now_unix(),
        Some(safe),
    ) {
        Ok(c) => c,
        Err(e) => {
            eprintln!(
                "register-api-key: could not store the credential: {}",
                orbit_mcp::redact::scrub(&e.to_string())
            );
            return 1;
        }
    };
    #[cfg(feature = "write")]
    if let Some(a) = &audit {
        cred::audit_stored(a, "cli", &curator, &stored);
    }
    // Only the last four characters of the key are ever printed.
    let count = if catalog_total > 0 {
        format!("{catalog_total} catalog package(s)")
    } else {
        "installed packages".to_string()
    };
    println!(
        "{curator} feed credential stored ({}) for Safe {safe}. {count} can now authenticate — \
         `install_package` needs no api_key.",
        stored.last4()
    );
    0
}

/// `orbit-mcp owner-serve`: serve only the owner endpoint, in the foreground,
/// until Ctrl-C.
///
/// - Takes the single-instance role or refuses cleanly: an acting server
///   already serves the page, so the remedy there is `owner-url`. Never seizes
///   the lock.
/// - No standing pollers (`Service::new_cli`); it holds only the owner endpoint
///   lock, and runs short bridge passes (settle, claim a ready CCTP transfer)
///   while no other Orbit acts, taking the acting role for each pass only.
/// - Foreground on purpose: nothing is daemonised, and the lifetime is the
///   terminal's.
#[cfg(feature = "write")]
async fn owner_serve() -> i32 {
    let settings = match Settings::load() {
        Ok(s) => s,
        Err(e) => {
            eprintln!(
                "owner-serve: configuration could not be loaded: {}",
                orbit_mcp::redact::scrub(&e.to_string())
            );
            return 2;
        }
    };
    if !settings.owner.enabled {
        eprintln!("owner-serve: the owner endpoint is disabled ([owner].enabled = false)");
        return 2;
    }
    // Takes the owner endpoint lock (once, inside `spawn_owner_endpoint_as`), not
    // the acting lock: this process runs no pollers and signs no claims.
    let service = match Service::new_cli(settings).await {
        Ok(s) => s,
        Err(e) => {
            eprintln!(
                "owner-serve: could not start Orbit: {}",
                orbit_mcp::redact::scrub(&e.to_string())
            );
            return 1;
        }
    };
    match service
        .spawn_owner_endpoint_as(Some(orbit_mcp::single_instance::HolderKind::OwnerServe))
        .await
    {
        Ok(Some(_port)) => {}
        // Another process already serves the owner endpoint (disabled is checked above).
        Ok(None) => {
            eprintln!(
                "owner-serve: {}",
                service
                    .owner_endpoint_failure()
                    .unwrap_or_else(|| "the owner endpoint did not start".into())
            );
            return 3;
        }
        Err(e) => {
            eprintln!(
                "owner-serve: could not bind the owner endpoint: {}",
                orbit_mcp::redact::scrub(&e.to_string())
            );
            return 1;
        }
    }
    // This foreground server serves console tool calls, so it follows config.toml.
    service.spawn_config_watch();
    // While the page is open, a transfer on its way is moved forward and a ready
    // claim is made whenever no other Orbit acts for this state directory (the
    // role is held for each short pass only, so an MCP host that starts
    // meanwhile still takes it over).
    service.spawn_bridge_claim_watch(orbit_mcp::single_instance::HolderKind::OwnerServe);
    // The same for a stop-loss given with a perp order, once that order fills.
    service.spawn_perp_stop_watch(orbit_mcp::single_instance::HolderKind::OwnerServe);
    // Probe through the same path `owner-url` uses, since a printed URL asserts
    // that something answers.
    //
    // What is printed follows the route (see `landing_root`): the mandate page
    // bare, the console index with the token on a localhost bind.
    //
    // This human-controlled foreground command may print an authenticated
    // loopback link. Agent guidance must not launch and capture it or ask a
    // user to paste its output into chat. Authentication remains unchanged.
    match orbit_mcp::host_ops::owner_url() {
        Ok(_) => {
            let settings = Settings::load().ok();
            // Land the user on what is waiting for them. A local read of pending
            // proposals, not a chain call, so the link prints promptly; an error
            // reads as "no mandate awaits" and lands on the situation tree.
            let a_mandate_awaits = service
                .pipeline_snapshot()
                .indexer
                .lock()
                .ok()
                .and_then(|g| g.list_proposals(chrono::Utc::now().timestamp()).ok())
                .is_some_and(|p| !p.is_empty());
            let page = settings.as_ref().and_then(|s| {
                orbit_mcp::host_ops::owner_landing_url_from(s, a_mandate_awaits).ok()
            });
            // The sentence is chosen by inspecting the link: `/proposed_mandate`
            // is inert without an EIP-191 signature, and the console index is not.
            match page {
                Some(url) if url.contains("token=") => println!(
                    "{url}\n\nThat link carries this session's owner token, which is what the \
                     console needs to load at all — open it as-is. It is a localhost link: it \
                     opens through this machine or an explicit SSH forward. Keep it out of chat and \
                     captured logs. `orbit-mcp owner-url --wait` prints it on request."
                ),
                Some(url) => println!(
                    "{url}\n\nThat link carries NO token and is safe to paste anywhere — mandate \
                     signing is gated by the Safe owner's EIP-191 signature, not by a token. The \
                     rest of the console needs the token: run `orbit-mcp owner-url` for that link."
                ),
                None => println!(
                    "the owner page is up. Run `orbit-mcp owner-url` for the link with its token."
                ),
            }
        }
        Err(e) => {
            eprintln!(
                "owner-serve: serving, but the self-probe failed: {}",
                orbit_mcp::redact::scrub(&e.to_string())
            );
            return 1;
        }
    }
    eprintln!("owner page serving in the FOREGROUND — Ctrl-C to stop. (Nothing is daemonised.)");
    let _ = tokio::signal::ctrl_c().await;
    eprintln!("owner-serve: stopped");
    0
}

/// The runtime with Orbit's worker stack
/// ([`orbit_mcp::runtime::WORKER_STACK_BYTES`]), not tokio's default.
fn main() -> eyre::Result<()> {
    orbit_mcp::runtime::build()?.block_on(run())
}

async fn run() -> eyre::Result<()> {
    // The simulation fork watch's pipe is created before anything in this
    // process can spawn a child, so no child inherits its write end (macOS has
    // no atomic close-on-exec pipe).
    #[cfg(feature = "write")]
    orbit_mcp::writes::fork::prepare_fork_watch();
    // Orbit's stderr is a scrubbing pipe from the first line, so nothing a child
    // process prints (such as a keyed fork URL) reaches a log unscrubbed.
    if let Err(e) = orbit_mcp::stderr_scrub::install() {
        eprintln!("orbit-mcp: stderr scrubbing unavailable ({e}); continuing");
    }
    // A test build says so before anything else (no-op in a release).
    orbit_mcp::acceptance_fixtures::announce("orbit-mcp");
    let argv: Vec<String> = std::env::args().collect();
    if matches!(
        argv.get(1).map(String::as_str),
        Some("--version") | Some("-V")
    ) {
        // Positive identification for installed binaries: variant + commit,
        // no config needed. assert-readonly.sh and ops checks rely on this.
        println!(
            "orbit-mcp (Dialectic Orbit) {} ({}) [{}]{}",
            env!("CARGO_PKG_VERSION"),
            env!("ORBIT_GIT_SHA"),
            if cfg!(feature = "write") {
                "read-write"
            } else {
                "read-only"
            },
            orbit_mcp::acceptance_fixtures::VERSION_SUFFIX,
        );
        return Ok(());
    }
    // `<anything> --help` must describe, never do: one early check ahead of every
    // subcommand branch and the tool dispatch, so a help probe never writes a
    // config, builds an archive, runs checks or starts a server. A command with
    // its own help gets it; the global text is the fallback.
    if argv.len() > 2
        && !argv[1].starts_with('-')
        && argv[2..].iter().any(|a| a == "--help" || a == "-h")
    {
        // `orbit-mcp call <tool> --help` asks about the TOOL, not about `call`.
        let subject = if argv[1] == "call" && argv.len() > 3 && !argv[2].starts_with('-') {
            argv[2].as_str()
        } else {
            argv[1].as_str()
        };
        if let Some(text) = orbit_mcp::host_ops::subcommand_help(subject) {
            println!("{text}");
            return Ok(());
        }
        // A TOOL describes itself from its own MCP schema.
        if let Some(tool) = orbit_mcp::tools::Service::tool_descriptor(subject) {
            println!("{}", orbit_mcp::tool_help::render(&tool));
            return Ok(());
        }
        // Nothing by that name: an error, not the global help with exit 0.
        eprintln!(
            "orbit-mcp: unknown command `{subject}` — nothing by that name, so there is no help for \
             it. `orbit-mcp --help` lists the commands; `orbit-mcp <tool> --help` describes a tool."
        );
        std::process::exit(2);
    }
    // Tool invocation from the shell is dispatched here, before anything else:
    //
    //  1. The CLI's own stdout is a wire too (agents and scripts parse the
    //     tool's JSON), so `cli::try_run` claims fd 1 for itself via
    //     `stdio::claim()` rather than borrowing the server's claim below
    //     (`tests/stdout_is_the_wire.rs` is the positive control).
    //  2. It must precede `Settings::load`'s diagnostic-mode fallback, which
    //     starts an MCP server.
    //
    // `try_run` returns None for anything that is not a tool name, so every
    // subcommand below still reaches its own branch.
    //
    // The state dir is hardened unconditionally before any path that can touch it.
    {
        let state = orbit_mcp::settings::state_dir();
        if state.exists() {
            let _ = orbit_mcp::perms::harden_dir(&state);
        }
    }
    if let Some(code) = orbit_mcp::cli::try_run(&argv[1..]).await {
        std::process::exit(code);
    }
    if argv.get(1).map(String::as_str) == Some("self-update") {
        // M6: one parse feeds the check and the run; going back from a shell needs a person at
        // the terminal, and an unattended --tag run is floored and newer than the installed one.
        let script_args = match orbit_mcp::cli::self_update_shell_args(
            &argv[2..],
            orbit_mcp::cli::this_process_at_terminal(),
        ) {
            Ok(args) => args,
            Err(why) => {
                eprintln!("orbit-mcp: {why}");
                std::process::exit(2);
            }
        };
        // Prebuilt-only, deterministic — never a compile.
        let run = orbit_mcp::host_ops::run_self_update(&script_args);
        // One audit row per attempt, at the configured audit log or the default
        // one. The read-only distribution has none, and says so.
        #[cfg(feature = "write")]
        {
            let audit_path = orbit_mcp::settings::Settings::load_allowing_no_safes()
                .map(|s| s.mcp.audit_log)
                .unwrap_or_else(|_| orbit_mcp::settings::state_dir().join("audit.jsonl"));
            match orbit_mcp::safety::AuditLog::open(&audit_path) {
                Ok(audit) => orbit_mcp::update_policy::audit_attempt(
                    &audit,
                    orbit_mcp::update_policy::Initiator::AgentCli,
                    &orbit_mcp::update_policy::requested_label_from_args(&argv[2..]),
                    &orbit_mcp::update_policy::AttemptOutcome::of_run(&run),
                ),
                Err(e) => eprintln!(
                    "self-update: the audit log at {} could not be opened ({e}); this attempt is \
                     not recorded there",
                    audit_path.display()
                ),
            }
        }
        #[cfg(not(feature = "write"))]
        eprintln!("self-update: read-only build — this attempt is not recorded in an audit log");
        let status = run.map_err(|e| {
            eyre::eyre!("{}", orbit_mcp::redact::scrub(&format!("self-update: {e}")))
        })?;
        std::process::exit(status.code().unwrap_or(1));
    }
    if argv.get(1).map(String::as_str) == Some("support-bundle") {
        // Redacted state archive. Runs before the stdout takeover like every
        // printing subcommand; the manifest says what was excluded and why.
        let out = argv
            .iter()
            .position(|a| a == "--out")
            .and_then(|i| argv.get(i + 1).cloned())
            .map(std::path::PathBuf::from)
            .unwrap_or_else(std::env::temp_dir);
        let state = orbit_mcp::settings::state_dir();
        let config = orbit_mcp::settings::Settings::default_path();
        // Capture the read-tool transcripts support asks for. Best-effort: an
        // unloadable config ships an empty commands/ rather than no bundle, and
        // each failing call ships its error text as the transcript.
        let mut transcripts: Vec<(&'static str, String)> = Vec::new();
        if let Ok(settings) = Settings::load() {
            for tool in [
                "health_check",
                "get_onboarding_status",
                "verify_setup",
                "list_safes",
                "list_packages",
                "package_health",
            ] {
                // Support needs the whole health answer, not the short one.
                let args = if tool == "health_check" {
                    serde_json::json!({"detail": true})
                } else {
                    serde_json::json!({})
                };
                let r = orbit_mcp::cli::call_tool(settings.clone(), tool, args).await;
                transcripts.push((
                    tool,
                    match r {
                        Ok(v) => serde_json::to_string_pretty(&v).unwrap_or_default(),
                        Err(e) => serde_json::json!({ "error": e }).to_string(),
                    },
                ));
            }
        }
        match orbit_mcp::support_bundle::build(&state, &config, &out, &transcripts) {
            Ok(archive) => {
                println!("wrote {}", archive.display());
                println!(
                    "Review BUNDLE-MANIFEST.json inside before sending: it lists every file \
                     with its disposition (included | included_redacted | excluded+reason). \
                     Keystores, token files and binary stores are excluded by CONTENT shape, \
                     and secret values are redacted by VALUE pattern — never by filename."
                );
                return Ok(());
            }
            Err(e) => {
                eprintln!(
                    "support-bundle: {}",
                    orbit_mcp::redact::scrub(&e.to_string())
                );
                std::process::exit(2);
            }
        }
    }
    if argv.get(1).map(String::as_str) == Some("doctor") {
        let clean = argv.iter().any(|a| a == "--clean");
        let roots: Vec<std::path::PathBuf> = argv[2..]
            .iter()
            .filter(|a| !a.starts_with("--"))
            .map(std::path::PathBuf::from)
            .collect();
        let roots = if roots.is_empty() {
            vec![dirs::home_dir().unwrap_or_else(|| std::path::PathBuf::from("."))]
        } else {
            roots
        };
        // Where the updater keeps the previous binary.
        let bin = std::env::current_exe()
            .ok()
            .and_then(|exe| orbit_mcp::host_ops::installed_orbit(&exe).ok())
            .map(|o| o.dir)
            .unwrap_or_else(|| dirs::home_dir().unwrap_or_default().join(".orbit/bin"));
        // Credential permissions: finds the package registry (which carries the
        // curator API key) and anything else under the state dir that is
        // loose, including files from an older build or a backup.
        let mut loose = orbit_mcp::perms::loose_credential_files(&orbit_mcp::settings::state_dir());
        // The config is credential-bearing by role (it carries RPC provider
        // keys), so a loose config is remediated even if no key is recognized in it.
        if let Some(f) = orbit_mcp::perms::loose_by_role(
            &orbit_mcp::settings::Settings::default_path(),
            "the config carries RPC provider keys and is readable beyond its owner",
        ) {
            loose.push(f);
        }
        if loose.is_empty() {
            println!("credentials: no state file is readable beyond its owner");
        } else {
            for f in &loose {
                println!(
                    "INSECURE {} (mode {}) — {}",
                    f.path.display(),
                    f.mode,
                    f.why
                );
            }
            println!(
                "\nFix: chmod 600 the files above and chmod 700 their directories. They hold \n\
                 credentials, so a shared or backed-up home exposes them. Files this build \n\
                 writes are created 0600; these predate that or came from elsewhere."
            );
        }
        // The position database's own integrity check (read only).
        if let Ok(settings) = orbit_mcp::settings::Settings::load() {
            let db = &settings.mcp.position_index_db;
            if db.exists() {
                match orbit_mcp::indexer::integrity::check_path(db) {
                    Ok(report) => println!(
                        "database: {}",
                        orbit_mcp::indexer::integrity::words(&report)
                    ),
                    Err(why) => println!("database: the integrity check couldn't run: {why}"),
                }
                // Always show the facts, and the reclaim step when it is worth it.
                if let Ok((size, free)) = orbit_mcp::indexer::integrity::file_space_path(db) {
                    println!(
                        "database: {}",
                        orbit_mcp::indexer::integrity::space_facts(size, free)
                    );
                    if let Some(line) = orbit_mcp::indexer::integrity::space_words(size, free) {
                        println!("database: {line}");
                    }
                }
            }
        }
        // The swapped binary, started as a host starts it.
        if let Ok(exe) = std::env::current_exe() {
            println!(
                "{}",
                orbit_mcp::host_ops::host_load_line(&orbit_mcp::host_ops::host_load_check(
                    &exe,
                    orbit_mcp::host_ops::HOST_LOAD_TIMEOUT
                ))
            );
        }
        let report = orbit_mcp::host_ops::doctor_disk(&roots, &bin, 5, clean);
        for (p, b) in &report.cargo_targets {
            println!(
                "cargo build cache: {} ({})",
                p.display(),
                orbit_mcp::host_ops::human_bytes(*b)
            );
        }
        for (p, b) in &report.prev_binaries {
            println!(
                "previous binary (kept for rollback): {} ({})",
                p.display(),
                orbit_mcp::host_ops::human_bytes(*b)
            );
        }
        println!(
            "reclaimable (build caches only): {}{}",
            orbit_mcp::host_ops::human_bytes(report.reclaimable_bytes),
            if report.cleaned {
                " — CLEANED"
            } else {
                " — run with --clean to remove (build caches ONLY; keys/config/registry/migrations are never touched)"
            }
        );
        return Ok(());
    }
    // Global help; every subcommand is listed there.
    if matches!(
        argv.get(1).map(String::as_str),
        Some("--help") | Some("-h") | Some("help")
    ) {
        println!("{}", orbit_mcp::host_ops::help());
        return Ok(());
    }
    if argv.get(1).map(String::as_str) == Some("repair-database") {
        // Rebuild positions.db without its damaged readings. Never while another
        // Orbit uses the file: a running server would keep writing to the old one.
        let settings = orbit_mcp::settings::Settings::load()?;
        let db = settings.mcp.position_index_db.clone();
        if !db.exists() {
            println!(
                "There is no position database at {} yet; nothing to repair.",
                db.display()
            );
            return Ok(());
        }
        let state_dir = settings.state_dir();
        if orbit_mcp::single_instance::acting_holder(&state_dir).is_some()
            || orbit_mcp::single_instance::endpoint_holder_kind(&state_dir).is_some()
        {
            eprintln!(
                "Orbit is still running (your agent's session or `owner-serve`). \
                 Stop it, then run this again. Nothing was changed."
            );
            std::process::exit(2);
        }
        // Hold the acting lock while the file is rebuilt.
        let role = orbit_mcp::single_instance::acquire(&state_dir);
        if !role.is_acting() {
            eprintln!(
                "Orbit is starting or still running. Stop it, then run this again. Nothing was changed."
            );
            std::process::exit(2);
        }
        let compact = argv[2..].iter().any(|a| a == "--compact");
        let now = chrono::Utc::now().timestamp();
        let outcome = if compact {
            orbit_mcp::indexer::repair::compact(&db, now)
        } else {
            orbit_mcp::indexer::repair::repair(&db, now)
        };
        orbit_mcp::single_instance::release(&role);
        match outcome {
            Ok(orbit_mcp::indexer::repair::Outcome::Sound) => {
                println!(
                    "Orbit's position database passed its integrity check; nothing was changed."
                );
            }
            Ok(orbit_mcp::indexer::repair::Outcome::Repaired { backup, copied }) => {
                println!(
                    "Repaired. Every record was kept ({} tables copied exactly); only the past \
                     portfolio readings were left out, and Orbit takes a new one on its next poll.",
                    copied.len()
                );
                println!("The damaged file is kept at {}.", backup.display());
                println!(
                    "Start Orbit again; `orbit-mcp doctor` should now say the database passed its check."
                );
            }
            Ok(orbit_mcp::indexer::repair::Outcome::Compacted {
                backup,
                copied,
                bytes_before,
                bytes_after,
            }) => {
                println!(
                    "Compacted. Every record was kept ({} tables copied exactly); the file went \
                     from {:.1} MB to {:.1} MB.",
                    copied.len(),
                    bytes_before as f64 / 1_000_000.0,
                    bytes_after as f64 / 1_000_000.0
                );
                println!(
                    "The old file is kept at {}. Once Orbit runs well again, delete it to free the space.",
                    backup.display()
                );
            }
            Err(why) => {
                eprintln!("The repair didn't run: {why}");
                std::process::exit(1);
            }
        }
        return Ok(());
    }
    if argv.get(1).map(String::as_str) == Some("init") {
        // `--path` is rejected loudly: `Settings::load` reads exactly one location.
        if argv.iter().any(|a| a == "--path") {
            eprintln!(
                "init: `--path` was removed — nothing ever read a config outside the default \
                 location, so a config written elsewhere was a dead end. init writes {}.",
                Settings::default_path().display()
            );
            std::process::exit(2);
        }
        let path = orbit_mcp::settings::Settings::default_path();
        let force = argv.iter().any(|a| a == "--force");
        match orbit_mcp::host_ops::write_starter_config(&path, force) {
            Ok(p) => {
                println!("wrote {}", p.display());
                // The next step is `orbit-mcp onboard`; residual manual detail lives behind it.
                println!(
                    "\nNext: run `orbit-mcp get_onboarding_status` and follow its next action.\n\
                     {}\n\
                     Follow the selected network's setup requirements, backup acknowledgement, \
                     package selection and owner review/signing steps. Keep keys and bearer links private.\n\
                     For the owner page, keep your connected MCP host running; with no MCP process, \
                     run `orbit-mcp owner-serve` in your private terminal, then `orbit-mcp owner-url --wait`.\n\
                     Do not start a second server or concurrent signing process.\n\n\
                     Config: {}\nReference and skills: {}",
                    orbit_mcp::onboard::surface::init_surface_line(),
                    p.display(),
                    orbit_mcp::host_ops::shipped_docs_dir()
                        .map(|d| d.display().to_string())
                        .unwrap_or_else(|| "(not found beside this binary)".into()),
                );
                return Ok(());
            }
            Err(e) => {
                eprintln!("init: {}", orbit_mcp::redact::scrub(&e.to_string()));
                std::process::exit(2);
            }
        }
    }
    // The module address is derived, not supplied: the Safe knows which modules
    // it has enabled and a makinaX module answers an interface nothing else
    // does. Runs before config load, as it tells you what to put in the config.
    if argv.get(1).map(String::as_str) == Some("discover-module") {
        let arg = |k: &str| {
            argv.iter()
                .position(|a| a == k)
                .and_then(|i| argv.get(i + 1).cloned())
        };
        let (Some(safe_s), Some(chain)) = (arg("--safe"), arg("--chain")) else {
            eprintln!(
                "usage: orbit-mcp discover-module --safe <address> --chain <name> [--module <address>] [--rpc <url>] [--name <safe-name>]\n\
                 \n\
                 Finds and VERIFIES the makinaX module for a Safe, and prints the config lines\n\
                 to paste. With --module it verifies THAT address directly — enablement is\n\
                 reported, never required (a new user's module is not enabled until the owner\n\
                 batch runs). Without --module it enumerates the Safe's ENABLED modules.\n\
                 --rpc defaults to the [rpc_urls] entry for <chain> in your config."
            );
            std::process::exit(2);
        };
        let safe: alloy::primitives::Address = match safe_s.parse() {
            Ok(a) => a,
            Err(e) => {
                eprintln!("discover-module: `{safe_s}` is not an address: {e}");
                std::process::exit(2);
            }
        };
        // An explicit --rpc works with no config at all.
        let rpc = match arg("--rpc") {
            Some(u) => u,
            None => match Settings::load().ok().and_then(|s| {
                s.rpc_urls
                    .get(&chain)
                    .and_then(|e| e.primary().map(str::to_string))
            }) {
                Some(u) => u,
                None => {
                    eprintln!(
                        "discover-module: no RPC for chain `{chain}` — pass --rpc <url>, or add \
                         it under [rpc_urls] in your config"
                    );
                    std::process::exit(2);
                }
            },
        };
        let url: reqwest::Url = match rpc.parse() {
            Ok(u) => u,
            Err(e) => {
                eprintln!(
                    "discover-module: `{}` is not a URL: {e}",
                    orbit_mcp::redact::scrub(&rpc)
                );
                std::process::exit(2);
            }
        };
        use alloy::providers::{Provider, ProviderBuilder};
        let provider = ProviderBuilder::new()
            .connect_client(orbit_mcp::chain::pacing::client(url))
            .erased();
        let name = arg("--name").unwrap_or_else(|| "my-safe".to_string());
        // A candidate address is verified directly: a new module is not enabled
        // until the owner batch runs, so enumeration cannot see it. Enablement
        // is reported, never a precondition.
        if let Some(module_s) = arg("--module") {
            let module: alloy::primitives::Address = match module_s.parse() {
                Ok(a) => a,
                Err(e) => {
                    eprintln!("discover-module: `{module_s}` is not an address: {e}");
                    std::process::exit(2);
                }
            };
            let v = orbit_mcp::onboard::discover::verify_candidate(
                &provider, safe, module, &chain, &name,
            )
            .await;
            println!(
                "Candidate {}  [{}]  code {} bytes  enabled on {}: {}",
                v.candidate.address,
                if v.candidate.verified {
                    "VERIFIED makinaX module"
                } else {
                    "not a makinaX module"
                },
                v.candidate.code_bytes,
                safe.to_checksum(None),
                match v.enabled {
                    Some(true) => "yes",
                    Some(false) => "not yet (normal before the owner batch)",
                    None => "unverified (read failed)",
                },
            );
            for m in &v.candidate.matched {
                println!("      matched: {m}");
            }
            for m in &v.candidate.did_not_match {
                println!("      no match: {m}");
            }
            println!("\n{}", v.verdict);
            if let Some(s) = &v.config_snippet {
                println!("\nAdd to your config (review it first — nothing was adopted):\n\n{s}");
            }
            std::process::exit(if v.candidate.verified { 0 } else { 1 });
        }
        match orbit_mcp::onboard::discover::discover(&provider, safe, &chain, &name).await {
            Ok(d) => {
                println!(
                    "Safe {} on {} — {} module(s) enabled\n",
                    d.safe, d.chain, d.enabled_modules
                );
                for c in &d.candidates {
                    println!(
                        "  slot {}  {}  [{}]  code {} bytes",
                        c.slot,
                        c.address,
                        if c.verified {
                            "VERIFIED makinaX module"
                        } else {
                            "not a makinaX module"
                        },
                        c.code_bytes
                    );
                    for m in &c.matched {
                        println!("      matched: {m}");
                    }
                    for m in &c.did_not_match {
                        println!("      no match: {m}");
                    }
                }
                println!("\n{}", d.verdict);
                if let Some(s) = &d.config_snippet {
                    println!(
                        "\nAdd to your config (review it first — nothing was adopted):\n\n{s}"
                    );
                }
                return Ok(());
            }
            Err(e) => {
                eprintln!(
                    "discover-module: {}",
                    orbit_mcp::redact::scrub(&e.to_string())
                );
                std::process::exit(1);
            }
        }
    }
    if argv.get(1).map(String::as_str) == Some("hyperliquid-stop") {
        // A brake must not depend on the thing it stops: no server, agent or MCP host.
        let resume = argv.iter().skip(2).any(|a| a == "--resume");
        let Some(safe) = argv.get(2).filter(|a| !a.starts_with("--")) else {
            eprintln!("hyperliquid-stop: name the Safe. `orbit-mcp hyperliquid-stop --help`");
            std::process::exit(2);
        };
        let settings = match orbit_mcp::settings::Settings::load() {
            Ok(s) => s,
            Err(e) => {
                eprintln!(
                    "hyperliquid-stop: config: {}",
                    orbit_mcp::redact::scrub(&e.to_string())
                );
                std::process::exit(2);
            }
        };
        let Some(cfg) = settings.machines.get(safe.as_str()) else {
            eprintln!(
                "hyperliquid-stop: no Safe named `{safe}` is configured. Configured: {}",
                settings
                    .machines
                    .keys()
                    .cloned()
                    .collect::<Vec<_>>()
                    .join(", ")
            );
            std::process::exit(2);
        };
        if resume {
            // DIA-3544: only the Safe's owner lets Orbit use its Hyperliquid key again, with
            // their wallet; a shell (an agent's too) can only stop it.
            eprintln!("{}", orbit_mcp::host_ops::HYPERLIQUID_RESUME_REFUSAL);
            std::process::exit(2);
        }
        let stop = orbit_mcp::hl_agent::LocalStop::for_safe(&settings.state_dir(), cfg.safe);
        match stop.engage() {
            Ok(()) => {
                println!(
                    "Stopped. Orbit refuses every Hyperliquid account change for `{safe}` from now on, and has read that back to be sure.\n\n\
                     This does NOT remove its registration at Hyperliquid. The key stays registered as an API wallet for the Safe until it is removed at the exchange."
                );
                return Ok(());
            }
            Err(e) => {
                eprintln!(
                    "hyperliquid-stop: {}",
                    orbit_mcp::redact::scrub(&e.to_string())
                );
                std::process::exit(2);
            }
        }
    }
    if argv.get(1).map(String::as_str) == Some("owner-url") {
        // Prints the owner page URL and token on stdout, after probing the port
        // (a printed URL asserts that something answers there). `--wait` is
        // opt-in: a person at a shell wants the immediate answer.
        let wait = argv.iter().skip(2).find_map(|a| {
            a.strip_prefix("--wait").map(|rest| {
                rest.strip_prefix('=')
                    .and_then(|n| n.parse().ok())
                    .unwrap_or(15u64)
            })
        });
        let answer = match wait {
            None => orbit_mcp::host_ops::owner_url(),
            Some(secs) => match orbit_mcp::settings::Settings::load() {
                Ok(settings) => orbit_mcp::host_ops::owner_url_waiting(
                    &settings,
                    std::time::Duration::from_secs(secs),
                ),
                Err(e) => Err(format!("config: {e}")),
            },
        };
        // `--tunnel` prints the SSH command for the owner's own computer and the
        // link that matches its local port.
        let tunnel = argv.iter().skip(2).any(|a| a == "--tunnel");
        let answer = match answer {
            Ok(u) if tunnel => match orbit_mcp::settings::Settings::load() {
                Ok(settings) => {
                    let remote = settings.owner.port;
                    let token = u.rsplit("#token=").next().unwrap_or_default();
                    let local = orbit_mcp::host_ops::tunnel_local_port(token, remote);
                    match orbit_mcp::host_ops::tunnel_for(
                        &u,
                        remote,
                        local,
                        &orbit_mcp::host_ops::ssh_target_hint(),
                    ) {
                        Some((cmd, link)) => {
                            println!("{cmd}");
                            println!("{link}");
                            eprintln!("{}", orbit_mcp::host_ops::TUNNEL_PORT_HINT);
                            return Ok(());
                        }
                        None => Ok(u),
                    }
                }
                Err(e) => Err(format!("config: {e}")),
            },
            other => other,
        };
        match answer {
            Ok(u) => {
                println!("{u}");
                // `--open` hands the link to the browser; the URL still goes to
                // stdout first. Opt-in, since a VM over SSH should not open a
                // browser. The browser gets a one-time /launch code, never the
                // owner token on its command line.
                #[cfg(feature = "write")]
                if argv.iter().skip(2).any(|a| a == "--open")
                    && let Err(e) = orbit_mcp::owner_launch::open_owner_page(
                        &orbit_mcp::settings::state_dir(),
                        &u,
                        chrono::Utc::now().timestamp(),
                        None,
                        orbit_mcp::owner_launch::run_launcher,
                    )
                {
                    eprintln!(
                        "owner-url: the link above is correct; this machine could not open a browser for it ({e})"
                    );
                }
                #[cfg(not(feature = "write"))]
                if argv.iter().skip(2).any(|a| a == "--open") {
                    eprintln!(
                        "owner-url: --open needs the read-write build; open the link above yourself"
                    );
                }
                return Ok(());
            }
            Err(e) => {
                eprintln!("owner-url: {}", orbit_mcp::redact::scrub(&e.to_string()));
                std::process::exit(2);
            }
        }
    }
    if argv.get(1).map(String::as_str) == Some("owner-serve") {
        // The way to bring the owner page up without an MCP host: a foreground
        // lifetime the user controls, nothing daemonised.
        #[cfg(feature = "write")]
        {
            std::process::exit(owner_serve().await);
        }
        #[cfg(not(feature = "write"))]
        {
            eprintln!(
                "owner-serve: the owner page (the console, approvals, mandate signing) is part \
                 of the read-write build — this binary is read-only."
            );
            std::process::exit(2);
        }
    }
    // The credential's local surface, available in both build variants: the
    // read-only build installs packages and polls curator feeds too.
    if argv.get(1).map(String::as_str) == Some("register-api-key") {
        std::process::exit(register_api_key(&argv[2..]).await);
    }
    if argv.get(1).map(String::as_str) == Some("recovery-export") {
        #[cfg(feature = "write")]
        {
            let result = orbit_mcp::cli::parse_args(&argv[2..]).and_then(|args| {
                if args
                    .as_object()
                    .is_some_and(|args| args.keys().any(|k| k != "recipient" && k != "output"))
                {
                    return Err("recovery-export accepts only --recipient and --output".into());
                }
                let recipient = match args.get("recipient") {
                    None => None,
                    Some(value) => Some(
                        value
                            .as_str()
                            .ok_or("--recipient must be an age public recipient")?,
                    ),
                };
                let output = args["output"]
                    .as_str()
                    .ok_or("Provide --output in the host's private download directory")?;
                {
                    use std::io::{BufRead as _, IsTerminal as _, Write as _};
                    orbit_mcp::recovery::confirm_at_terminal(
                        std::io::stdin().is_terminal(),
                        std::io::stdout().is_terminal(),
                        std::path::Path::new(output),
                        |prompt| {
                            eprint!("{prompt}");
                            std::io::stderr().flush()?;
                            let mut line = String::new();
                            std::io::stdin().lock().read_line(&mut line)?;
                            Ok(line)
                        },
                    )?;
                }
                orbit_mcp::recovery::export_private(
                    &orbit_mcp::settings::state_dir(),
                    recipient,
                    std::path::Path::new(output),
                )
            });
            match result {
                Ok(value) => {
                    println!("{value}");
                    return Ok(());
                }
                Err(error) => {
                    eprintln!(
                        "recovery-export: {}",
                        orbit_mcp::redact::scrub(&error.to_string())
                    );
                    std::process::exit(2);
                }
            }
        }
        #[cfg(not(feature = "write"))]
        {
            eprintln!("recovery-export requires the read-write build");
            std::process::exit(2);
        }
    }
    if argv.get(1).map(String::as_str) == Some("keystore-create") {
        #[cfg(feature = "write")]
        {
            // DIA-3420: it makes a key, like `create_operator_keystore`.
            if let Some(why) = orbit_mcp::cli::subcommand_refusal(
                "keystore-create",
                orbit_mcp::cli::this_process_at_terminal(),
            ) {
                eprintln!("orbit-mcp: {why}");
                std::process::exit(2);
            }
            let dir = argv
                .iter()
                .position(|a| a == "--path")
                .and_then(|i| argv.get(i + 1).cloned());
            let role = argv
                .iter()
                .position(|a| a == "--role")
                .and_then(|i| argv.get(i + 1).cloned());
            return keystore_create(dir, role);
        }
        #[cfg(not(feature = "write"))]
        {
            eprintln!(
                "error: keystore-create requires the read-write build (this is the read-only distribution)"
            );
            std::process::exit(2);
        }
    }
    // An unknown positional must not fall through to full MCP-server startup,
    // which would take the instance lock and create state files before anyone
    // notices a typo. Reached only after every named subcommand and the tool
    // dispatch (`cli::try_run`) have declined, and before config load. Bare
    // `makinax` (no args) still starts the server: that is the MCP-host contract.
    if let Some(cmd) = argv.get(1).filter(|a| !a.starts_with('-')) {
        eprintln!("orbit-mcp: unknown command `{cmd}` — run `orbit-mcp --help`");
        std::process::exit(2);
    }

    let dev_flag = argv.iter().any(|a| a == "--dev");

    // Route all logs to stderr: rmcp's stdio transport owns stdout for the
    // JSON-RPC protocol, so any stdout write corrupts the stream. This is the
    // deliberate exception to the info-to-stdout / warn-to-stderr split the
    // standalone binaries use.
    fmt()
        // Every log line is scrubbed on its way out.
        .with_writer(orbit_mcp::redact::ScrubbingMakeWriter(std::io::stderr))
        .with_env_filter(
            EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info")),
        )
        .init();
    // A panic message goes through the same scrub as a log line (it can quote
    // an error that carries an endpoint).
    std::panic::set_hook(Box::new(|info| {
        eprintln!(
            "{}\n{}",
            orbit_mcp::redact::scrub(&info.to_string()),
            std::backtrace::Backtrace::capture()
        );
    }));

    // Claim the protocol descriptor before anything else runs, so everything
    // after this point (service and provider construction, any dependency that
    // prints) writes to stderr if it touches fd 1.
    let claimed_stdout = orbit_mcp::stdio::claim();
    // Load-check mode, before settings, the diagnostic branch or any service:
    // list the tools, refuse the rest, leave.
    if std::env::var(orbit_mcp::host_ops::LOAD_CHECK_ENV).as_deref() == Ok("1") {
        orbit_mcp::host_ops::serve_load_check(std::io::stdin().lock(), claimed_stdout);
        std::process::exit(0);
    }
    let protocol_stdout = tokio::fs::File::from_std(claimed_stdout);

    // A config failure must not kill the process: through an MCP host that shows
    // only "Connection closed". Come up in diagnostic mode instead: a valid MCP
    // server with one tool that reports the error and its remedy. The CLI path
    // still prints the message directly.
    let mut settings = match Settings::load() {
        Ok(s) => s,
        Err(e) => {
            let problem = e.to_string();
            tracing::error!(error = %problem, "configuration could not be loaded — starting in DIAGNOSTIC MODE so the agent can report why; will self-promote when a valid config appears");
            spawn_stdin_watchdog();
            // The diagnostic server promotes itself when a valid config appears,
            // so onboarding needs no host restart. Checked on every request, plus
            // this watcher for hosts that never re-poll; tools/list_changed
            // re-advertises the real surface.
            let svc = orbit_mcp::tools::promote::PromotableService::new(problem, dev_flag);
            log_startup_diagnostics(orbit_mcp::startup_diag::StartupFacts {
                mode: "diagnostic",
                role: "none".into(),
                holder_pid: None,
                tool_count: 1,
                tools_list_bytes: None,
            });
            // Only the write build needs a post-serve handle (fork shutdown).
            #[cfg(feature = "write")]
            let svc_after = svc.clone();
            let watcher = svc.clone();
            let server = svc.serve((tokio::io::stdin(), protocol_stdout)).await?;
            let peer = server.peer().clone();
            tokio::spawn(async move {
                use orbit_mcp::tools::promote::Promotion;
                loop {
                    tokio::time::sleep(std::time::Duration::from_secs(2)).await;
                    match watcher.try_promote().await {
                        Promotion::Now => {
                            watcher.record_notification_result(
                                peer.notify_tool_list_changed().await.is_ok(),
                            );
                            break;
                        }
                        Promotion::Already => break,
                        Promotion::No => {}
                    }
                }
            });
            server.waiting().await?;
            // A promoted write service has warm anvil forks — Drop does not
            // kill them (same rule as the normal path below).
            #[cfg(feature = "write")]
            if let Some(forks) = svc_after.promoted_fork_manager() {
                forks.shutdown();
            }
            std::process::exit(0);
        }
    };
    if dev_flag {
        settings.mcp.dev_mode = true;
        settings.forced_dev_mode = true;
    }
    // A CWD config.toml is not read; warn when it diverges from the real config.
    if let Some(warning) = orbit_mcp::settings::divergence_warning() {
        tracing::warn!("{warning}");
    }
    tracing::info!(
        machines = settings.machines.len(),
        chains = settings.rpc_urls.len(),
        mode = ?settings.mcp.mode,
        dev_mode = settings.mcp.dev_mode,
        "loaded settings"
    );
    // The environment chooses which keys and config load; say so when it moved them.
    let paths = orbit_mcp::settings::ResolvedPaths::of(&settings);
    if paths.redirected() {
        tracing::warn!(
            state_dir = %paths.state_dir.display(),
            state_dir_set_by = paths.state_dir_set_by.unwrap_or("default"),
            config = %paths.config.display(),
            config_set_by = paths.config_set_by.unwrap_or("default"),
            "an environment variable moved Orbit's state or config away from the default"
        );
    } else {
        tracing::info!(
            state_dir = %paths.state_dir.display(),
            config = %paths.config.display(),
            "resolved paths"
        );
    }

    // One acting Orbit per state directory, acquired before any daemon starts:
    // two processes sharing a state dir would both run pollers, and each
    // portfolio poller can sign a CCTP claim.
    let state_dir = orbit_mcp::settings::state_dir();
    let role = orbit_mcp::single_instance::acquire_as(
        &state_dir,
        Some(orbit_mcp::single_instance::HolderKind::McpHost),
    );
    if let Some(note) = role.boot_note() {
        tracing::warn!("{note}");
    }
    let acting = role.is_acting();

    let service = Service::new(settings).await?;
    // Records both roles, not just the demotion: `None` on the service means a
    // one-shot CLI service, and only a process that recorded a role may later
    // promote itself. Recording an observing role also starts the watch that
    // promotes this process if the holder exits. `health_check` reports the
    // demotion as blocking (holder pid and what is disabled).
    service.record_role(role.clone());
    // Both roles serve tool calls, so both follow config.toml.
    service.spawn_config_watch();
    let (tool_count, tools_list_bytes) = service.tools_list_size();
    log_startup_diagnostics(orbit_mcp::startup_diag::StartupFacts {
        mode: "normal",
        role: if acting {
            "acting".into()
        } else {
            "observing".into()
        },
        holder_pid: match &role {
            orbit_mcp::single_instance::Role::Observing { holder_pid, .. } => Some(*holder_pid),
            _ => None,
        },
        tool_count,
        tools_list_bytes: Some(tools_list_bytes),
    });
    if acting {
        service.spawn_poller();
    }
    #[cfg(feature = "write")]
    if acting {
        match service.spawn_owner_endpoint().await {
            Ok(Some(port)) => tracing::info!(port, "owner endpoint listening (127.0.0.1 only)"),
            Ok(None) => tracing::info!("owner endpoint disabled by config"),
            Err(e) => {
                // Not warn-and-continue: without the endpoint every above-threshold
                // action is unactionable. Recorded on the service so
                // `health_check` reports it as `blocking`.
                tracing::error!(
                    error = %e,
                    "OWNER ENDPOINT DOWN — no confirmation can be approved until this is fixed; \
                     above-threshold actions will queue and never resolve"
                );
                service.record_owner_endpoint_failure(e.to_string());
            }
        }
    }
    tracing::info!("starting stdio transport");

    // A disconnected server must die rather than linger holding the owner-page
    // port. A watchdog thread polls fd 0 for HUP/ERR without consuming rmcp's
    // data; when the client end closes it gives the transport a grace period to
    // shut down cleanly, then hard-exits.
    spawn_stdin_watchdog();

    // Positive control for the stdout boundary: with this set, the server
    // deliberately emits a NON-JSON line the way the transpiler does. The
    // guard test asserts it never reaches the protocol stream. Debug-only, so
    // released binaries do not carry it.
    #[cfg(debug_assertions)]
    if std::env::var("ORBIT_TEST_STRAY_STDOUT").is_ok() {
        println!("STRAY-NOT-JSON: pretending to be the transpiler");
    }

    #[cfg(feature = "write")]
    let forks = service.fork_manager();
    let server = service.serve((tokio::io::stdin(), protocol_stdout)).await?;
    // The watchdog's parent-gone retirement signals here so the orderly
    // teardown below (fork shutdown, lock release) runs; its own exit(0)
    // after the grace period stays as the backstop.
    tokio::select! {
        r = server.waiting() => { r?; }
        _ = RETIRE_SIGNAL.notified() => {}
    }
    tracing::info!("stdio transport closed; exiting");
    // `process::exit` does not run destructors, so the warm anvil forks must be
    // killed explicitly.
    #[cfg(feature = "write")]
    forks.shutdown();
    orbit_mcp::single_instance::release(&role);
    // Exit now rather than rely on runtime teardown to release the owner port.
    std::process::exit(0);
}

// fd-1 ownership lives in `orbit_mcp::stdio::claim`, shared with the CLI.

fn log_startup_diagnostics(facts: orbit_mcp::startup_diag::StartupFacts) {
    orbit_mcp::startup_diag::log(&facts);
}

/// Raised by the watchdog thread when this server's agent app is gone.
static RETIRE_SIGNAL: tokio::sync::Notify = tokio::sync::Notify::const_new();

fn spawn_stdin_watchdog() {
    // A server retires only itself, on its own evidence: its client end of
    // stdin closed, or the agent app that started it is gone (its parent
    // changed since boot). It never signals or kills another process; the
    // watchdog and `owner-serve` run detached by design.
    // SAFETY: getppid has no preconditions and touches no memory.
    let boot_parent = unsafe { libc::getppid() };
    std::thread::spawn(move || {
        loop {
            std::thread::sleep(std::time::Duration::from_secs(
                orbit_mcp::host_ops::STDIN_POLL_S,
            ));
            let mut pfd = libc::pollfd {
                fd: 0,
                events: 0,
                revents: 0,
            };
            let rc = unsafe { libc::poll(&mut pfd, 1, 0) };
            if rc > 0 && (pfd.revents & (libc::POLLHUP | libc::POLLERR | libc::POLLNVAL)) != 0 {
                tracing::warn!("stdin closed (client disconnected); exiting in 3s");
                std::thread::sleep(std::time::Duration::from_secs(
                    orbit_mcp::host_ops::STDIN_EXIT_S,
                ));
                std::process::exit(0);
            }
            // SAFETY: as above.
            let now_parent = unsafe { libc::getppid() };
            if orbit_mcp::single_instance::parent_is_gone(boot_parent, now_parent) {
                tracing::warn!(
                    "the agent app that started this server is gone (it was reparented); \
                     exiting in 3s"
                );
                RETIRE_SIGNAL.notify_one();
                std::thread::sleep(std::time::Duration::from_secs(3));
                std::process::exit(0);
            }
        }
    });
}
