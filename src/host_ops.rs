//! Host-appliance operations: prebuilt-only self-update and disk doctor.
//! The host never compiles — `self-update` consumes the CI artifact
//! (checksum-verified, atomic, rollback-capable). `doctor --disk` finds
//! regenerable Cargo `target/` caches; it never deletes rollback binaries.

use std::path::{Path, PathBuf};

/// Public download host (Homebrew tap + binaries). This crate's repo is
/// private. Every consumer must name this value; `dist_host_is_single_sourced`
/// fails if any of them names something else.
pub const DIST_REPO: &str = "dialecticch/homebrew-orbit";

/// The deterministic updater, embedded so prebuilt hosts (which have no
/// source checkout) still carry it. Guard test asserts it never compiles.
pub const SELF_UPDATE_SH: &str = include_str!("../scripts/self-update.sh");

/// The only environment the updater runs with. The proxy variables pass:
/// curl tunnels through them with TLS still verified end to end. What
/// replaces the trust store (SSL_CERT_FILE, SSL_CERT_DIR, CURL_CA_BUNDLE)
/// never passes.
pub const UPDATER_ENV: [&str; 11] = [
    "PATH",
    "HOME",
    "TMPDIR",
    "LANG",
    "LC_ALL",
    "HTTPS_PROXY",
    "https_proxy",
    "HTTP_PROXY",
    "http_proxy",
    "ALL_PROXY",
    "NO_PROXY",
];

/// The Orbit an update replaces: the one that is running. Updating any other folder would leave the
/// agent on the old version.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InstalledOrbit {
    pub dir: PathBuf,
    /// `orbit-mcp`, or `orbit-mcp-readonly` as the read-only archive names it.
    pub name: String,
}

/// The installed Orbit behind a running executable's path, or why it can't be updated in place.
pub fn installed_orbit(exe: &Path) -> Result<InstalledOrbit, String> {
    // Linux reports a file that was replaced while it runs as "<path> (deleted)": an earlier update
    // in this same process put the new file at that path. Going back in this process renames the
    // running file to "<path>.rolledback" and puts the previous one at the path.
    let shown = exe.to_string_lossy();
    let exe = match shown.strip_suffix(" (deleted)") {
        Some(path) if !exe.exists() => PathBuf::from(path),
        _ => exe.to_path_buf(),
    };
    let exe = match exe.to_str().and_then(|p| p.strip_suffix(".rolledback")) {
        Some(path) => PathBuf::from(path),
        None => exe,
    };
    let exe = exe.canonicalize().unwrap_or(exe);
    let name = exe
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or_default()
        .to_owned();
    let Some(dir) = exe.parent().filter(|d| d.is_absolute()) else {
        return Err(UNKNOWN_INSTALL.into());
    };
    if !["orbit-mcp", "orbit-mcp-readonly"].contains(&name.as_str()) {
        return Err(UNKNOWN_INSTALL.into());
    }
    // A cargo build folder: cargo's cache tag and its own .rustc_info.json side by side.
    if dir
        .ancestors()
        .any(|d| d.join("CACHEDIR.TAG").is_file() && d.join(".rustc_info.json").is_file())
    {
        return Err(BUILT_FROM_SOURCE.into());
    }
    Ok(InstalledOrbit {
        dir: dir.to_path_buf(),
        name,
    })
}

const BUILT_FROM_SOURCE: &str = "This Orbit was built from source on this computer, so it has no release to update. Nothing was changed.";
const UNKNOWN_INSTALL: &str = "Orbit can't tell where it is installed, because its file has another name than in the release. Nothing was changed. Unpack the new release over the folder Orbit runs from.";

/// The variant of this build, as `--version` and BUILD-INFO name it.
pub const VARIANT: &str = if cfg!(feature = "write") {
    "read-write"
} else {
    "read-only"
};

/// Materialize the embedded updater and run it with `args`. Staging is an
/// exclusively-created unpredictable 0700 tempdir (never a predictable path).
///
/// The arguments are checked and rebuilt first
/// (`update_policy::checked_script_args`), so a release name that is not
/// `vX.Y.Z[-rc.N]` never reaches the script, whichever surface sent it, and a
/// request for the newest release always carries the version floor. Within
/// this process one update runs at a time; across processes the script's own
/// lock decides (exit 4).
pub fn run_self_update(args: &[String]) -> std::io::Result<std::process::ExitStatus> {
    let args = crate::update_policy::checked_script_args(args)
        .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidInput, e))?;
    let _running = match crate::update_policy::UPDATE_LOCK.try_lock() {
        Ok(guard) => guard,
        Err(std::sync::TryLockError::Poisoned(p)) => p.into_inner(),
        Err(std::sync::TryLockError::WouldBlock) => {
            return Err(std::io::Error::new(
                std::io::ErrorKind::WouldBlock,
                crate::update_policy::ALREADY_RUNNING,
            ));
        }
    };
    let installed = std::env::current_exe()
        .map_err(|_| UNKNOWN_INSTALL.to_string())
        .and_then(|exe| installed_orbit(&exe))
        // Unsupported = refused before anything ran (`update_policy::AttemptOutcome::of_run`).
        .map_err(|why| std::io::Error::new(std::io::ErrorKind::Unsupported, why))?;
    let dir = tempfile::Builder::new()
        .prefix("orbit-self-update-")
        .tempdir()?; // exclusive-create, mode 0700, random suffix
    let script = dir.path().join("self-update.sh");
    std::fs::write(&script, SELF_UPDATE_SH)?;
    // The updater downloads and swaps a binary: it gets no passphrase, no
    // test seam and no inherited shell setup.
    let mut cmd = updater_command(&script, &args, &installed);
    cmd.status()
    // `dir` drops here → the staging tree is removed even on error paths.
}

/// The updater's command: `bash <script> <args>` with a cleared environment
/// plus [`UPDATER_ENV`], and what only this process knows: which install to update and its variant.
/// Nothing the caller's environment says about those, or about the script's test seams
/// (ORBIT_UPDATE_SOURCE, ORBIT_PRINT_URL …), BASH_ENV or exported BASH_FUNC_*, reaches a
/// production run; tests call the script directly.
pub fn updater_command(
    script: &Path,
    args: &[String],
    installed: &InstalledOrbit,
) -> std::process::Command {
    let mut cmd = std::process::Command::new("bash");
    cmd.arg(script).args(args);
    cmd.env_clear();
    for key in UPDATER_ENV {
        if let Some(value) = std::env::var_os(key) {
            cmd.env(key, value);
        }
    }
    cmd.env("ORBIT_BIN_DIR", &installed.dir)
        .env("ORBIT_BIN_NAME", &installed.name)
        .env("ORBIT_VARIANT", VARIANT);
    cmd
}

#[derive(Debug, Default, serde::Serialize)]
pub struct DiskReport {
    /// Cargo `target/` build caches found (path, bytes) — REGENERABLE; the
    /// only thing `--clean` removes.
    pub cargo_targets: Vec<(PathBuf, u64)>,
    /// Rollback/orphaned binaries under the install dir (path, bytes) —
    /// reported, NEVER auto-removed (`*.prev` is the rollback).
    pub prev_binaries: Vec<(PathBuf, u64)>,
    pub reclaimable_bytes: u64,
    pub cleaned: bool,
}

fn dir_size(p: &Path) -> u64 {
    let mut total = 0u64;
    let mut stack = vec![p.to_path_buf()];
    while let Some(d) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&d) else {
            continue;
        };
        for e in entries.flatten() {
            let path = e.path();
            if let Ok(md) = e.metadata() {
                if md.is_dir() {
                    stack.push(path);
                } else {
                    total += md.len();
                }
            }
        }
    }
    total
}

/// A directory is a CARGO BUILD CACHE only when cargo's own marker says so
/// (`CACHEDIR.TAG`) — the conservative test that keeps `--clean` incapable
/// of touching anything hand-made (keys/config/registry/migrations are
/// never inside a cargo target dir).
fn is_cargo_target(p: &Path) -> bool {
    p.file_name().is_some_and(|n| n == "target") && p.join("CACHEDIR.TAG").is_file()
}

/// Scan `roots` (bounded depth) for cargo build caches + previous-version
/// binaries under `bin_dir`. `clean=true` removes ONLY the build caches.
pub fn doctor_disk(roots: &[PathBuf], bin_dir: &Path, max_depth: usize, clean: bool) -> DiskReport {
    let mut report = DiskReport::default();
    for root in roots {
        let mut stack = vec![(root.clone(), 0usize)];
        while let Some((dir, depth)) = stack.pop() {
            if is_cargo_target(&dir) {
                let size = dir_size(&dir);
                report.reclaimable_bytes += size;
                report.cargo_targets.push((dir, size));
                continue; // never descend further into a cache
            }
            if depth >= max_depth {
                continue;
            }
            let Ok(entries) = std::fs::read_dir(&dir) else {
                continue;
            };
            for e in entries.flatten() {
                let p = e.path();
                if p.is_dir()
                    && !p
                        .file_name()
                        .is_some_and(|n| n.to_string_lossy().starts_with('.'))
                {
                    stack.push((p, depth + 1));
                }
            }
        }
    }
    if let Ok(entries) = std::fs::read_dir(bin_dir) {
        for e in entries.flatten() {
            let p = e.path();
            let name = p
                .file_name()
                .map(|n| n.to_string_lossy().to_string())
                .unwrap_or_default();
            if name.ends_with(".prev") || name.ends_with(".rolledback") {
                let size = e.metadata().map(|m| m.len()).unwrap_or(0);
                report.prev_binaries.push((p, size));
            }
        }
    }
    if clean {
        for (p, _) in &report.cargo_targets {
            let _ = std::fs::remove_dir_all(p);
        }
        report.cleaned = true;
    }
    report
}

pub fn human_bytes(b: u64) -> String {
    const G: u64 = 1 << 30;
    const M: u64 = 1 << 20;
    if b >= G {
        format!("{:.1} GiB", b as f64 / G as f64)
    } else {
        format!("{:.1} MiB", b as f64 / M as f64)
    }
}

// ── the CLI surface a first-time operator needs ─────────────

/// Every subcommand, so an unknown arg never looks like a hang.
///
/// A function rather than a const so DOCS can name the path on THIS machine.
pub fn help() -> String {
    let docs = shipped_docs_dir()
        .map(|d| d.display().to_string())
        .unwrap_or_else(|| "(reference files not found beside this binary)".into());
    format!(
        "{HELP}\nREFERENCE {docs}\n          example.config.toml · watchdog.example.toml · \
         package-manifest-schema.md · skills/"
    )
}

/// Per-subcommand help, for the commands that have their own.
///
/// `None` means "not a subcommand": the caller goes on to try the TOOL
/// registry (`tool_help::render`, generated from the MCP schema) and then
/// REFUSES. The global help answers `orbit-mcp --help` and nothing else.
pub fn subcommand_help(name: &str) -> Option<&'static str> {
    match name {
        "onboard" => Some(ONBOARD_HELP),
        "quick-setup" => Some(QUICK_SETUP_HELP),
        "call" => Some(CALL_HELP),
        "init" => Some(INIT_HELP),
        "discover-module" => Some(DISCOVER_MODULE_HELP),
        "owner-serve" => Some(OWNER_SERVE_HELP),
        "owner-url" => Some(OWNER_URL_HELP),
        "self-update" => Some(SELF_UPDATE_HELP),
        "support-bundle" => Some(SUPPORT_BUNDLE_HELP),
        "doctor" => Some(DOCTOR_HELP),
        "repair-database" => Some(REPAIR_DATABASE_HELP),
        "keystore-create" => Some(KEYSTORE_CREATE_HELP),
        "recovery-export" => Some(RECOVERY_EXPORT_HELP),
        "register-api-key" => Some(REGISTER_API_KEY_HELP),
        "hyperliquid-stop" => Some(HYPERLIQUID_STOP_HELP),
        _ => None,
    }
}

/// Every subcommand that has dedicated help — the list the guard iterates so
/// a new command cannot be added without one.
pub const SUBCOMMANDS_WITH_HELP: &[&str] = &[
    "onboard",
    "quick-setup",
    "call",
    "init",
    "discover-module",
    "owner-serve",
    "owner-url",
    "self-update",
    "support-bundle",
    "doctor",
    "repair-database",
    "keystore-create",
    "recovery-export",
    "register-api-key",
    "hyperliquid-stop",
];

/// Stopping Orbit from using its Hyperliquid signer, as a CLI command: it
/// needs no running server and no agent, since a safety control must not be
/// reachable only through the thing it controls.
pub const HYPERLIQUID_STOP_HELP: &str = "\
USAGE  orbit-mcp hyperliquid-stop <safe>      stop Orbit signing for that Safe

Stops Orbit using its own Hyperliquid signer for one Safe. It takes effect
at once, needs no running server, and is read back to be sure. Every account
change for that Safe is refused until the Safe's owner lets Orbit act again,
with their wallet: on the owner page, or through the agent
(set_hyperliquid_agent_stopped), which asks the owner to sign.

IT DOES NOT REMOVE THE REGISTRATION AT HYPERLIQUID. The key stays registered
as an API wallet for the Safe until it is removed at the exchange, so anything
else holding that key could still use it. This stops only Orbit.";

/// DIA-3544: `hyperliquid-stop --resume` no longer resumes: only the owner does, with their wallet.
pub const HYPERLIQUID_RESUME_REFUSAL: &str = "hyperliquid-stop: resuming needs the Safe owner's wallet, so it isn't done from a shell. Nothing was changed. Open the owner page and choose Hyperliquid, or ask your agent to resume it (set_hyperliquid_agent_stopped); it asks the owner to sign.";

pub const RECOVERY_EXPORT_HELP: &str = "\
USAGE  orbit-mcp recovery-export --output /private/path/recovery.json [--recipient age1…]

Create a combined operator + guardian backup at a private path. Requires the
read-write build; no host download declaration or public recipient is required.
Refuses existing output files. Prints only file metadata, never recovery contents.

Run it yourself in an interactive terminal: it asks you to type `export` and
refuses when stdin or stdout is not a terminal, so an agent's shell cannot run
it unattended. (A program can still fake a terminal; running Orbit as its own
OS user is what keeps an agent away from the keys.)

Anyone with the backup can access these keys: it contains encrypted keystores
and their paired passphrases. Store it securely. Optional --recipient encrypts
the whole file for an age public recipient from the user's device.

Privately view or copy it using your terminal, authenticated owner page, or a
private download. After saving securely (decrypting if needed), give your agent
the confirmation code written in the file (confirmation_code).
Creating a file on the host does not complete recovery. Never send its contents
or a private age identity in chat.
";

pub const ONBOARD_HELP: &str = "\
USAGE  orbit-mcp onboard [--safe NAME] [--access-code CODE]

Where you are in onboarding, who must act next, and the one command that
moves it forward. Resumable: nothing is remembered between runs — the whole
state is re-derived from your config, the state directory and the chain every
time, so it is safe to run repeatedly and safe to run after a crash.

  --safe NAME   the safe to report on. Omit for the default context (the
                `[safes.<name>]` block with `default_context = true`).
  --access-code CODE
                your Orbit access code, for a run with no terminal to ask in.
                A flag ends up in your shell history; ORBIT_ACCESS_CODE=CODE
                in the environment does the same without that. In a terminal,
                onboard asks for it first (not shown as you type).

Each stage reports WHO must act — `user`, `kit`, or `owner` — and the exact
next action. Stages whose evidence is a read that FAILED report `unknown`,
never `done`: a green tick derived from an unreadable chain is the one answer
that must never appear.";

/// `orbit-mcp quick-setup --help`: the flags of a dispatched command.
pub const QUICK_SETUP_HELP: &str = "\
USAGE  orbit-mcp quick-setup --chain <c> --signers <a,b> --threshold <n> [--rpc <url>]

Deploy a Safe AND its makinaX module with the operator key, from nothing.
Read-write build only.

  --chain c       the chain to deploy on (must have a `[rpc_urls]` entry, or
                  pass --rpc).
  --signers a,b   the addresses that will OWN the Safe after handover. The
                  operator deploys as sole owner, wires everything, and hands
                  over to these signers.
  --threshold n   how many of those signers must sign afterwards. Default 1;
                  it cannot exceed the number of signers.
  --rpc url       use this endpoint instead of the configured one.

THIS DEPLOYS A NEW SAFE. If you already have one, this is not your command —
`orbit-mcp onboard` adopts an existing Safe. `onboard` also handles the no-Safe
case: on a blank slate it asks which describes you and routes to this command.
Run it directly when you already know you have no Safe.

The module is deployed from a factory, and a factory address is recorded per
chain. On a chain with no recorded factory the run REFUSES BEFORE deploying a
Safe — it will not spend a Safe it cannot finish wiring. `None` from the
table means not measured, not that no factory exists in the world.

Re-running is how it resumes. Nothing is remembered between runs: the state is
re-derived from the chain and the on-disk receipts every time, so it is safe to
re-run after a crash or a refusal. It SIGNS AND BROADCASTS, so it takes the
single-instance lock and refuses while another Orbit process is acting on the
same state directory. For the same reason it runs only when a person is at the
terminal. Anywhere else it does nothing and exits 2: agents and scripts call
`run_quick_setup` through the MCP connection.

STDOUT carries exactly one JSON document describing how the run ended; the
run's own narration goes to stderr.";

pub const CALL_HELP: &str = "\
USAGE  orbit-mcp call <tool> [--key value …]
       orbit-mcp call <tool> '{\"key\": value, …}'
       orbit-mcp <tool> [--key value …]

Call any MCP tool from the shell, over the same dispatch an MCP host uses —
not a parallel implementation, so a tool cannot behave differently here.

  orbit-mcp <tool> --help        what THAT tool takes, its required arguments
                                 and its accepted enum values
  orbit-mcp call <tool> …        the explicit form; use it when a tool name
                                 collides with a subcommand name

ARGUMENTS  `--key value`, or `--key=value`. A bare `--flag` is `true`.
           Values that parse as JSON scalars arrive typed (`--fresh true` is a
           bool); a value opening with `[` or `{` is parsed as JSON, so
           structured arguments work:

             orbit-mcp compose_root --add_packages '[{\"package_id\":\"x/y\"}]'

           Or pass the whole arguments as ONE JSON object, exactly as an MCP
           host sends them (nothing else on the line after the tool name):

             orbit-mcp call get_balances '{\"safe\":\"my-safe\",\"fresh\":true}'

OUTPUT     the tool's own JSON on stdout. A REFUSAL is not a malfunction: the
           server's own message goes to stderr and the exit code is non-zero,
           so a script can branch on it.

TERMINAL   a tool that signs, sends or makes keys runs from the shell only
           when a person is at the terminal. Anywhere else it does nothing and
           exits 2: agents and scripts call it through the MCP connection.";

pub const INIT_HELP: &str = "\
USAGE  orbit-mcp init [--force]

Write a minimal VALID config.toml — 0600, at the one path every command reads
— and print what to fill in next.

  --force   overwrite an existing config. Without it, an existing file is left
            untouched and the path is printed.

The generated file is valid as written: it boots. The values in it are
placeholders and are marked as such — `orbit-mcp discover-module` finds and
verifies the module address, and `orbit-mcp onboard` says what remains.";

pub const DISCOVER_MODULE_HELP: &str = "\
USAGE  orbit-mcp discover-module --safe <addr> --chain <name> [--module <addr>] [--rpc <url>]

Find and VERIFY a Safe's makinaX module, then print the config lines for it.

  --safe <addr>    the Safe address (required)
  --chain <name>   a chain name from your `[rpc_urls]` (required)
  --module <addr>  verify THIS address directly instead of enumerating the
                   Safe's enabled modules. Enablement is reported, never
                   required — a module that is not yet enabled is a fact you
                   need, not a reason to refuse
  --rpc <url>      an RPC endpoint to use instead of the configured one

NOTHING IS ADOPTED. The config snippet is printed for you to review and paste.
Every candidate is reported with what matched and what did not, so a
`not a makinaX module` verdict can be checked rather than trusted.";

/// Shared guidance for the wizard and owner-page transport diagnostics.
/// A connected MCP process owns the page; CLI-only startup belongs to the user.
pub const OWNER_PAGE_GUIDANCE: &str = concat!(
    "For the wizard, keep the configured read-write MCP host connected; its process serves the owner page. ",
    "Do not start a second server. For CLI-only use with no running MCP process, the user can run ",
    "`orbit-mcp owner-serve` in their own terminal and leave it in the foreground until finished. ",
    "Do not run write CLI commands against that same state while it holds the process lock. ",
    "To open the page, call `open_owner_wizard`: it opens the browser on the computer where Orbit runs (the user may not be at that computer; offer chat routes first) and never puts the link in chat. ",
    "Never run a command that prints the owner page's link yourself, and never relay that link: it carries the owner's access token. A CLI-only user opens it from their own terminal, through their private browser path. On a remote host or VM, a private connection to the configured loopback port may be needed. If the page does not open, continue in chat with saved progress. ",
    "If host policy denies startup or link access, report that specific denial; do not retry the action ",
    "through another tool. Offer the user-controlled terminal path, or continue chat setup through ",
    "the connected MCP tools. Chat setup does not require owner-serve or the owner portal.",
);

pub const OWNER_SERVE_HELP: &str = "\
USAGE  orbit-mcp owner-serve

Serve the owner page in the FOREGROUND until Ctrl-C. Nothing is daemonised:
the page's lifetime is this terminal's, under your eyes. The listener uses
[owner].bind and [owner].port (default localhost:8437); it exposes authenticated
owner actions. Keep an already-connected MCP host running instead of starting
a second server. Do not run concurrent write CLI commands against this state.

Why this exists: the owner page is otherwise served only while an MCP host
session is connected, so a user who closed the host had approvals and mandate
signing with no way to reach them.

On a loopback bind, startup stdout can include an authenticated link. Run this
command in your own terminal, open the link locally, and keep it out of chat
and captured logs. `orbit-mcp owner-url --wait` prints the authenticated link
once after readiness and server-identity checks. Requires the read-write build.";

pub const OWNER_URL_HELP: &str = "\
USAGE  orbit-mcp owner-url [--wait[=SECONDS]] [--tunnel]

Print the owner-page URL WITH its bearer token once. Run in your own terminal
and open the link locally; keep it out of chat and captured logs. --wait polls
readiness for up to 15 seconds by default; it does not start a server.

--tunnel prints, instead, the SSH command to run on your own computer when
Orbit runs on another host, and the link that matches it. Its local port is
not Orbit's own (a local Orbit may hold that one) and stays the same for this
install; if it is taken on your computer, change it in both lines.

It PROBES the port first and refuses if nothing is listening, because printing
a URL is an assertion that something answers at the other end. The token file
survives restarts, so \"a token exists\" must never stand in for \"the page is
up\" — that inversion is how a cold run reached the signing stage holding a
dead URL.

The token gates approvals. Do not send an owner to this page to sign: the
mandate's signing_link (from present_mandate_for_signing) is what gets pasted
in chat, complete.";

pub const SELF_UPDATE_HELP: &str = "\
USAGE  orbit-mcp self-update [--tag vX.Y.Z] [--rollback]

Prebuilt-only upgrade: the host never compiles. The CI artifact is downloaded,
checksum-verified, installed atomically, and the previous binary is kept.

  --tag vX.Y.Z   install a specific release instead of the latest
  --rollback     restore the kept previous binary

Going back (--rollback, or a --tag not newer than the running version) runs
only with a person at this terminal; from a script it is refused.

Updates the Orbit you run, in its own folder: the binary, and the docs and
skills that came with it. A read-only Orbit stays read-only. An Orbit installed
with Homebrew is updated with Homebrew instead (brew upgrade). An upgrade never
touches your keys, mandates or anything else under ~/.orbit.

Restart your agent afterwards so it starts the new version.";

pub const SUPPORT_BUNDLE_HELP: &str = "\
USAGE  orbit-mcp support-bundle [--out DIR]

A redacted state archive you can hand to support.

  --out DIR   where to write it (default: the current directory)

Redaction matches the VALUE, never the filename — a scan keyed on filenames
answers a question nobody asked, and the first hand-built version renamed a
file while shipping the live key inside it. Keystores, passphrase files, the
owner token and curator feed credentials are EXCLUDED outright; API keys and
credential-bearing RPC URLs are redacted in place.

Every file is listed in BUNDLE-MANIFEST.json with what was done to it —
`included`, `included_redacted`, or `excluded` with the reason — so support can
see the shape of what they did not get.";

pub const REPAIR_DATABASE_HELP: &str = "\
USAGE  orbit-mcp repair-database             repair damaged portfolio history
       orbit-mcp repair-database --compact   give back unused space

Repairs Orbit's position database (positions.db) when `orbit-mcp doctor` or
health_check says its saved portfolio history is damaged. Stop Orbit first
(your agent's session and `owner-serve`); it refuses while either is running.

It rebuilds the file beside the old one, copying every table except the past
portfolio readings, checks the new file and its row counts, and only then puts
it in place. The damaged file is kept as positions.db.damaged-<time>; nothing
is deleted. Actions, spending, mandates and every other record are copied
exactly. If the damage is anywhere else, it changes nothing and says so.

--compact rebuilds a sound file the same way with every table, the portfolio
readings included, so the space old readings left unused is given back. The
same checks run, and the old file is kept as positions.db.before-compact-<time>
(delete it once Orbit runs well to free the space). Doctor and health_check say
when there is unused space to reclaim.";

pub const DOCTOR_HELP: &str = "\
USAGE  orbit-mcp doctor [--disk] [--clean] [PATHS…]

Report state that is not as it should be.

  --disk        report reclaimable build caches under PATHS (default: sensible
                development roots)
  --clean       actually delete what --disk reports
  PATHS…        roots to scan

Also reports state files whose permissions are looser than a credential
deserves, and starts this binary the way an MCP host does to check that it
loads its tools (after a binary swap, a host that still says it can't load
Orbit is holding a stale entry: remove and re-add it). NEVER touches keys,
config, mandates or the position index — the only thing --clean removes is
build output.";

/// How long the doctor waits for the handshake and the tool list. A
/// healthy start answers in a few seconds; this is only how long the doctor
/// is willing to wait before saying it didn't.
pub const HOST_LOAD_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(30);

/// Start `exe` as an MCP host does (stdio, no arguments) and ask it
/// for its tools. `Ok(n)` is the number of tools it serves.
pub fn host_load_check(exe: &Path, timeout: std::time::Duration) -> Result<usize, String> {
    host_load_check_with(exe, timeout, &[]).map(|r| r.tools)
}

/// The environment variable that starts Orbit in its
/// list-only mode ([`serve_load_check`]): it answers the handshake and
/// `tools/list` and refuses everything else. It is checked before settings
/// are loaded, so it never builds a service, promotes itself, takes the
/// instance lock or starts anything.
pub const LOAD_CHECK_ENV: &str = "ORBIT_LOAD_CHECK";

/// The load-check mode's whole server. It answers
/// `initialize` and `tools/list` from the published registry and refuses
/// everything else, `tools/call` included, with a fixed sentence. No
/// settings are read, no service is built, nothing is locked or started.
/// Returns when its input closes.
pub fn serve_load_check(input: impl std::io::BufRead, mut output: impl std::io::Write) {
    const REFUSED: &str = "Orbit is running in its load-check mode, which only lists its tools. Start it without ORBIT_LOAD_CHECK to use them.";
    for line in input.lines().map_while(Result::ok) {
        let Ok(req) = serde_json::from_str::<serde_json::Value>(&line) else {
            continue;
        };
        let Some(id) = req.get("id").cloned() else {
            continue; // a notification: nothing to answer
        };
        let answer = match req["method"].as_str() {
            Some("initialize") => serde_json::json!({"jsonrpc":"2.0","id":id,"result":{
                "protocolVersion": req["params"]["protocolVersion"].as_str().unwrap_or("2024-11-05"),
                "capabilities": {"tools": {}},
                "serverInfo": {"name": "orbit", "version": crate::BUILD_IDENTITY},
            }}),
            Some("tools/list") => serde_json::json!({"jsonrpc":"2.0","id":id,"result":{
                "tools": crate::tools::Service::published_tools(),
            }}),
            _ => {
                serde_json::json!({"jsonrpc":"2.0","id":id,"error":{"code":-32601,"message":REFUSED}})
            }
        };
        if writeln!(output, "{answer}")
            .and_then(|_| output.flush())
            .is_err()
        {
            return;
        }
    }
}

/// The stdio server's own exit after its input closes: the stdin watchdog
/// looks every [`STDIN_POLL_S`] seconds and exits [`STDIN_EXIT_S`] later
/// (`main::spawn_stdin_watchdog`); the transport usually ends sooner.
pub const STDIN_POLL_S: u64 = 2;
pub const STDIN_EXIT_S: u64 = 3;

/// What the host-load check saw.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HostLoad {
    pub tools: usize,
    /// The child left on its own once its input closed (never killed).
    pub exited_cleanly: bool,
}

/// [`host_load_check`] with extra environment for the child (tests isolate
/// its state folder this way).
pub fn host_load_check_with(
    exe: &Path,
    timeout: std::time::Duration,
    envs: &[(&str, &str)],
) -> Result<HostLoad, String> {
    use std::io::{BufRead, Write};
    let mut cmd = std::process::Command::new(exe);
    cmd.env(LOAD_CHECK_ENV, "1");
    for (k, v) in envs {
        cmd.env(k, v);
    }
    let mut child = cmd
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .spawn()
        .map_err(|e| format!("it could not be started: {e}"))?;
    let mut stdin = child.stdin.take().ok_or("its input could not be opened")?;
    let stdout = child
        .stdout
        .take()
        .ok_or("its output could not be opened")?;
    let frames = [
        serde_json::json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{
            "protocolVersion":"2024-11-05","capabilities":{},
            "clientInfo":{"name":"orbit-doctor","version":env!("CARGO_PKG_VERSION")}}}),
        serde_json::json!({"jsonrpc":"2.0","method":"notifications/initialized"}),
        serde_json::json!({"jsonrpc":"2.0","id":2,"method":"tools/list"}),
    ];
    for f in frames {
        let _ = writeln!(stdin, "{f}");
    }
    let _ = stdin.flush();
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        for line in std::io::BufReader::new(stdout)
            .lines()
            .map_while(Result::ok)
        {
            if let Ok(v) = serde_json::from_str::<serde_json::Value>(&line)
                && v["id"] == 2
            {
                let _ = tx.send(v);
                return;
            }
        }
    });
    let answer = rx.recv_timeout(timeout);
    // Close its input and let it leave by itself, as a host's disconnect
    // does; only one that is still there after its own exit time is killed.
    drop(stdin);
    let until =
        std::time::Instant::now() + std::time::Duration::from_secs(STDIN_POLL_S + STDIN_EXIT_S + 1);
    let mut exited_cleanly = false;
    while std::time::Instant::now() < until {
        if let Ok(Some(_)) = child.try_wait() {
            exited_cleanly = true;
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    if !exited_cleanly {
        let _ = child.kill();
        let _ = child.wait();
    }
    let answer = answer.map_err(|_| {
        format!(
            "it did not list its tools within {} seconds",
            timeout.as_secs()
        )
    })?;
    let tools = answer["result"]["tools"]
        .as_array()
        .map(Vec::len)
        .ok_or_else(|| "its answer had no tool list".to_string())?;
    Ok(HostLoad {
        tools,
        exited_cleanly,
    })
}

/// The doctor's line for the host-load check.
pub fn host_load_line(result: &Result<usize, String>) -> String {
    match result {
        Ok(n) => format!(
            "host load: this binary starts and lists its {n} tools as an MCP host expects. If \
             your host still says Orbit failed to load after a binary swap or restart, its entry \
             is stale: remove the Orbit entry from the host and add it again (Orbit's config \
             and state are not touched)."
        ),
        Err(why) => format!(
            "host load: FAILED — {why}. An MCP host can't load Orbit until this works; run \
             `orbit-mcp --version` to check the binary, and restore the previous one with \
             `orbit-mcp self-update --rollback` if the swap broke it."
        ),
    }
}

pub const KEYSTORE_CREATE_HELP: &str = "\
USAGE  orbit-mcp keystore-create [--path DIR] [--role operator|guardian]

Create an encrypted keystore and wire it into your config. Read-write build
only. It makes a key, so it runs only when a person is at the terminal.
Anywhere else it does nothing and exits 2: agents call
`create_operator_keystore` through the MCP connection instead.

  --role operator   the key that broadcasts every action and pays gas
  --role guardian   the key that pauses. It rides the same owner batch as the
                    operator — deferring it is what left a previous install
                    permanently without a watchdog
  --path DIR        where to write the keystore (default: the state directory)

PASSPHRASE: $ORBIT_KEYSTORE_PASSPHRASE if it is set; otherwise you are asked,
with echo off. Press Enter instead to have Orbit make a strong one. Either way
it is stored 0600 beside the keystore.

The key material never leaves this machine and is never shown to an agent.";

/// `orbit-mcp register-api-key --help`
///
/// Says WHY there is no `--api-key` flag.
pub const REGISTER_API_KEY_HELP: &str = "\
USAGE  orbit-mcp register-api-key --curator <name> --safe <address> [--forget]

Store a curator's feed credential on THIS machine, where Orbit can find it
and an agent cannot be handed it.

  orbit-mcp register-api-key --curator dialectic --safe <your Safe address>
      prompts on the terminal with echo OFF, validates the key against the
      curator, stores it 0600, and prints only the last four characters.

  orbit-mcp register-api-key --curator dialectic --safe <your Safe address> < keyfile
      the automation path — the key is read from stdin when stdin is not a
      terminal.

  orbit-mcp register-api-key --curator dialectic --forget
      remove a stored credential.

THERE IS NO --api-key FLAG, AND NO ENVIRONMENT VARIABLE. That is deliberate,
not an omission. A value on the command line is visible to every user on this
machine via `ps`, is written to your shell history, and is captured verbatim
by any harness that logs the commands it runs. An environment variable is
inherited by every child process Orbit spawns. The whole purpose of this
command is that the credential goes from you to disk without passing through
anything that keeps a transcript — including your agent's.

Run this BEFORE installing packages. Once a curator's credential is
registered, `install_package` resolves it from storage and needs no api_key.

VALIDATION  The key is checked against the curator's /v1/billing_status
            endpoint BEFORE it is stored. That request carries the credential
            and NOTHING else — no package id — so validity never depends on
            some content package existing and being served. A rejected key
            fails here, loudly, instead of surfacing as `api_key_rejected`
            several installs later.

            Three outcomes, deliberately distinct:
              200      valid, stored.
              401      the curator does not recognise the key. Not stored.
              402/403  the key is VALID and the subscription does not entitle
                       it. STORED, and said plainly — that is a billing state,
                       not a bad credential, and reading billing status needs
                       a registered key.
            Anything else (a 500, a proxy 502, no answer at all) is NOT a
            verdict: nothing is stored, because an unreachable curator has not
            said your key is bad.

STORED AT   ~/.orbit/credentials/<curator>.json   (0600, in a 0700 dir)
            Never included in `orbit-mcp support-bundle`.";

pub const HELP: &str = "\
orbit-mcp — Dialectic Orbit. One binary, one name: the CLI a person types
(onboarding, tool calls, host commands) and the stdio server an MCP host
launches.

USAGE
  orbit-mcp onboard [--safe NAME]  where you are in onboarding, who must act, and
                                  the next action — resumable; state is re-derived
                                  from config, disk and chain on every run. On a
                                  blank slate it ASKS WHICH DESCRIBES YOU — no
                                  Safe yet, or you already have one — and only
                                  the second branch asks for an address, then
                                  writes the config itself (one block per chain,
                                  no hand-editing)
  orbit-mcp quick-setup --chain <c> --signers <a,b> --threshold <n> [--rpc <url>]
                                  NO Safe yet? deploy one AND its module with the
                                  operator key, then hand it to those signers
                                  (read-write build only; needs a recorded module
                                  factory on that chain). Re-run to resume. It deploys
                                  a NEW Safe — to adopt one you already have, use
                                  `onboard`. Runs only when a person is at the
                                  terminal; agents call `run_quick_setup` over MCP
  orbit-mcp <tool> [--key value…]  call ANY MCP tool from the shell over the same
                                  dispatch (`orbit-mcp call <tool> …` is the explicit
                                  form). Values are scalars OR JSON: a value that
                                  starts with [ or { is parsed as JSON, e.g.
                                  orbit-mcp compose_root --add_packages '[{\"package_id\":\"dialectic/borrow\"}]'
                                  A refusal exits non-zero with the server's own message.
                                  EACH CALL IS ITS OWN PROCESS, so nothing the server
                                  holds in memory survives to the next command. A
                                  `quote_id` from get_swap_quote is the one that bites:
                                  it cannot be simulated or executed from a second
                                  invocation. Swap from an MCP host session, where one
                                  process spans quote, simulate and execute.
                                  A tool that signs, sends or makes keys runs here only
                                  when a person is at the terminal; agents and scripts
                                  call it through the MCP connection.
  orbit-mcp                       run the MCP server on stdio (what an MCP host launches)
  orbit-mcp --dev                 run with dev-mode relaxations (fork targets, severity override)
  orbit-mcp init [--force]        write a minimal VALID config.toml (0600, at the one
                                  path every command reads) and print the next steps
  orbit-mcp discover-module --safe <addr> --chain <name> [--module <addr>] [--rpc <url>]
                                  find and VERIFY a Safe's makinaX module and print the
                                  config lines (nothing is adopted automatically). With
                                  --module: verify that address directly — enablement is
                                  reported, never required
  orbit-mcp owner-serve           serve the owner page in the FOREGROUND (Ctrl-C stops it) —
                                  the page's lifetime is otherwise your MCP host session's
  orbit-mcp owner-url             print the owner-page URL WITH its bearer token — PROBES
                                  the port first and refuses if nothing is listening
  orbit-mcp self-update [--tag vX.Y.Z] [--rollback]
                                  prebuilt-only upgrade: checksum-verified, atomic, rollback kept
  orbit-mcp support-bundle [--out DIR]
                                  redacted state archive for support (value-pattern
                                  redaction; the manifest lists every exclusion)
  orbit-mcp doctor [--disk] [--clean] [PATHS…]
                                  report reclaimable build caches (never touches keys/config/state)
  orbit-mcp repair-database [--compact]
                                  rebuild a position database whose saved portfolio history
                                  is damaged, or (--compact) give back its unused space; keeps
                                  the old file as a backup (stop Orbit first)
  orbit-mcp keystore-create [--path DIR] [--role operator|guardian]
                                  create an encrypted keystore (read-write build only).
                                  Runs only when a person is at the terminal; agents
                                  call `create_operator_keystore` over MCP
  orbit-mcp recovery-export --recipient <age1…> --output <backup.age>
                                  export recovery to a private file, with optional encryption (read-write)
  orbit-mcp hyperliquid-stop <safe>
                                  stop Orbit using its own Hyperliquid signer for that Safe
                                  — immediate, needs no server, and does NOT remove the
                                  registration at the exchange
  orbit-mcp register-api-key --curator <name> --safe <address> [--forget]
                                  store a curator's feed credential LOCALLY — prompts with
                                  echo off (or reads stdin), validates it against the
                                  curator BEFORE storing, prints only a last-4. Do this
                                  BEFORE installing packages. The key is never an argument
                                  and never an environment variable: give it to this
                                  command, never to an agent
  orbit-mcp --version | -V        variant + version + commit
  orbit-mcp --help | -h           this text

CONFIG   ~/.config/orbit/config.toml   (override with XDG_CONFIG_HOME)
STATE    ~/.orbit/                      keys, mandates, packages, migrations, index
                                         (override with ORBIT_STATE_DIR)
BINARIES the folder Orbit runs from     self-update replaces the binary, docs and skills there";

/// Where the reference files the product points at actually live, on THIS
/// machine.
///
/// Resolution order, all derived from the running binary so it works for a
/// Homebrew install, a tarball unpacked anywhere, and a source checkout alike:
///  1. `ORBIT_SHARE_DIR` — explicit override
///  2. `<bin>/../share/orbit` — Homebrew's `pkgshare` layout
///  3. `<bin>/share` and `<bin>/..` — a tarball unpacked in place
///  4. `CARGO_MANIFEST_DIR` — a source checkout, in DEBUG builds only. A
///     release binary must not carry the build machine's checkout path.
pub fn shipped_docs_dir() -> Option<PathBuf> {
    if let Ok(explicit) = std::env::var("ORBIT_SHARE_DIR") {
        let p = PathBuf::from(explicit);
        if p.is_dir() {
            return Some(p);
        }
    }
    let exe = std::env::current_exe().ok()?;
    docs_dir_for_exe(&exe).or_else(source_checkout_docs_dir)
}

/// The docs beside the REAL executable (a symlink on PATH resolves to the
/// unpacked archive first), then beside the path it was invoked by.
fn docs_dir_for_exe(exe: &std::path::Path) -> Option<PathBuf> {
    let real = exe.canonicalize().unwrap_or_else(|_| exe.to_path_buf());
    real.parent()
        .and_then(docs_dir_near)
        .or_else(|| exe.parent().and_then(docs_dir_near))
}

/// The installed docs beside a binary in `bin`: each Homebrew formula's
/// `pkgshare` (`share/orbit-mcp` for the read-write formula,
/// `share/orbit-mcp-readonly` for the read-only one), then an unpacked
/// tarball's `share/` or the binary's own directory.
fn docs_dir_near(bin: &std::path::Path) -> Option<PathBuf> {
    let candidates = [
        bin.join("../share/orbit"),
        bin.join("../share/orbit-mcp"),
        bin.join("../share/orbit-mcp-readonly"),
        bin.join("share"),
        bin.to_path_buf(),
    ];
    for c in candidates {
        if c.join("example.config.toml").is_file() {
            return c.canonicalize().ok().or(Some(c));
        }
    }
    None
}

/// The source checkout's own docs, for `cargo run` during development.
#[cfg(debug_assertions)]
fn source_checkout_docs_dir() -> Option<PathBuf> {
    let src = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    src.join("example.config.toml").is_file().then_some(src)
}

/// Release builds have no source checkout to fall back to.
#[cfg(not(debug_assertions))]
fn source_checkout_docs_dir() -> Option<PathBuf> {
    None
}

/// The config `init` writes.
///
/// A function, not a const, because `mode` must match the installed build.
///
/// Deliberately emits NO `rootfile`: it is per-Safe and per-composition, so
/// there is no value to pre-fill. The safe boots UNROOTED and the path out is
/// `install_package` (starter-kit + basic-ops) → `compose_root` (no
/// mandate) → owner signature.
pub fn starter_config() -> String {
    let mode = if cfg!(feature = "write") {
        "read-write"
    } else {
        "read-only"
    };
    let shipped = shipped_docs_dir()
        .map(|d| d.display().to_string())
        .unwrap_or_else(|| "the installed share directory".into());
    format!(
        r#"# Dialectic Orbit — starter config. `orbit-mcp init` wrote this.
#
# Fully annotated version, installed alongside the binary:
#   {shipped}/example.config.toml
#
# MINIMUM to boot: one [rpc_urls] entry and one [safes.<name>] with `chain`,
# `safe` and `module`. Everything else below is commented, in the order you
# will need it.

[mcp]
mode = "{mode}"   # matches the build you installed

[rpc_urls]
# One entry per chain you operate on. Any HTTP JSON-RPC endpoint, or an
# ordered list of them (primary first). These are free public endpoints:
# enough to boot and read, slow and rate-limited for real use. Base lists
# three because no free endpoint serves everything alone (one refuses
# receipt reads, two refuse past log scans). Setup asks for a private
# endpoint (Alchemy, Infura, Tenderly…) and keeps a public one behind it as
# a fallback for reads; a fallback's "cannot answer" or missing receipt
# never outranks the primary's.
mainnet = "https://ethereum-rpc.publicnode.com"
{base_rpc_line}

# One [safes.<name>] block per Safe. `name` is what tool args call `safe`.
[safes.my-safe]
chain = "base"                                   # must match an [rpc_urls] key
safe = "0x0000000000000000000000000000000000000000"      # ← YOUR SAFE. The one value nobody can derive for you.
module = "0x0000000000000000000000000000000000000000"    # its makinaX module — `orbit-mcp discover-module` finds and verifies this
default_context = true                           # the safe used when a call omits `safe`

# NO `rootfile` line yet, and that is correct. A rootfile is per-Safe and
# per-composition, so none can exist before you compose one. This safe boots
# UNROOTED: it can be inspected, have packages installed, and compose a root —
# it cannot execute, because there is nothing to execute. The way out:
# Follow get_onboarding_status.next and the selected network's setup_requirements.
# Follow ask_first.choices (the read-only build offers chat only). Preserve
# the complete explicit package selection, verify required credentials and
# spend approval, then follow the
# returned owner review/signing transport. Finalize the reviewed root only
# after its execution is verified on-chain. No package set is universal.
# rootfile = "local:/absolute/path/to/composed.rootfile.toml"
# rootfile_pin = "0x…"        # the root the file must compute — wrong-file guard
# deploy_block = 12345678     # module deploy block (scan start). Discovered once
                              # and cached if unset — needs an archive RPC; on a
                              # free RPC, pin it (find it on any block explorer)
# operator_address = "0x…"    # REQUIRED in read-only builds for valuation calls
# guardian_address = "0x…"    # REQUIRED for the watchdog's pause path

# The owner page — the console, approvals, and mandate signing. It is served
# by a RUNNING server (`orbit-mcp owner-serve`, or an MCP host session), and
# `orbit-mcp owner-url` prints the link with its token.
#
# Emitted commented with its DEFAULT, because the port is otherwise invisible:
# nothing prints it, and finding it meant reading the annotated example or the
# binary itself. Uncomment to move it — one Orbit per port, per state directory.
# [owner]
# port = 8437                 # the default. Change it if 8437 is taken
# bind = "localhost"          # "localhost" (default) or a LAN/tailnet address
# enabled = true              # false disables the page entirely

# Curated packages. `catalog_url` accepts https:// or a local path.
#
# The default is the Dialectic feed's catalog. Orbit reads it with your access
# key, which onboarding sets up; without one, nothing is read and nothing is
# bought. Every manifest is verified against its curator signature when it is
# fetched, so the catalog host cannot forge a package.
# [packages]
# catalog_url = "{catalog}"
# [packages.trusted_curators]
# dialectic = "0x…"   # the curator's signing key. MUST reach you OUT OF BAND.
                      # The catalog asserts its own pubkey; taking the pin from
                      # the document it authenticates would prove nothing, so
                      # Orbit deliberately does not ship it.

# Local composition. `integrations_ref` is the REVIEWED commit roots are built
# against; composing off an unreviewed ref changes what your leaves permit.
# [compose]
# integrations_dir = "/absolute/path/to/makina-integrations"
# integrations_ref = "{INTEGRATIONS_REF}"
# integrations_repo = "{INTEGRATIONS_REPO}"

# Fork simulation (read-write). Needs foundry (anvil) on PATH. Defaults to the
# [rpc_urls] endpoint for the chain; set this only to use a different source.
# [fork.source_rpc_urls]
# base = "https://base-rpc.publicnode.com"

# Signing (read-write build only). Create one with `orbit-mcp keystore-create`.
# [signer]
# type = "keystore"
# path = "/absolute/path/to/operator.json"
# keychain_service = "orbit-operator"
"#,
        base_rpc_line = starter_base_rpc_line(),
        INTEGRATIONS_REF = crate::compose::REVIEWED_INTEGRATIONS_REF,
        INTEGRATIONS_REPO = crate::compose::INTEGRATIONS_REPO,
        catalog = crate::packages::catalog::default_catalog_url(),
    )
}

/// The starter config's `base = …` line: Base's ordered public endpoint
/// list, primary first, from the one table that defines it.
fn starter_base_rpc_line() -> String {
    let list: Vec<String> = crate::kit_chain::public_rpcs_for("base")
        .iter()
        .map(|u| format!("\"{u}\""))
        .collect();
    format!("base = [{}]", list.join(", "))
}

/// Write `STARTER_CONFIG` to `path`. Never clobbers without `force` — a
/// config holds live Safe/module addresses.
pub fn write_starter_config(
    path: &std::path::Path,
    force: bool,
) -> std::io::Result<std::path::PathBuf> {
    if path.exists() && !force {
        return Err(std::io::Error::new(
            std::io::ErrorKind::AlreadyExists,
            format!(
                "{} already exists — pass --force to overwrite (it is not backed up)",
                path.display()
            ),
        ));
    }
    // Activate [packages].catalog_url as `write_bootstrap_config` does: the
    // URL is a known constant already in the template.
    // The curator PIN stays commented in both paths: its value is a
    // deliberate, out-of-band user act and the catalog cannot vouch for it.
    let mut cfg = starter_config();
    if let Some(activated) = cfg.find("# [packages]\n# catalog_url = ").map(|_| {
        cfg.replacen(
            "# [packages]\n# catalog_url = ",
            "[packages]\ncatalog_url = ",
            1,
        )
    }) {
        cfg = activated;
    }
    // The config carries RPC provider keys, so it gets 0600 in a 0700 dir via
    // the one shared writer (which also keeps a --force overwrite at 0600).
    crate::perms::write_private(path, cfg.as_bytes())?;
    Ok(path.to_path_buf())
}

/// One selected chain of the bootstrap interview: the same Safe on each,
/// its own module identification per chain.
pub struct BootstrapChain {
    pub chain: String,
    /// Only for a chain without a built-in default endpoint.
    pub rpc: Option<String>,
    /// Checksummed, when discovery verified exactly one module ON THIS CHAIN.
    pub module: Option<String>,
    pub deploy_block: Option<u64>,
}

/// What `orbit-mcp onboard` learned in its bootstrap interview: one
/// `[safes.*]` block per selected chain.
pub struct BootstrapValues<'a> {
    /// Checksummed. The one value nobody can derive for the user.
    pub safe: &'a str,
    /// In interview order, never empty; the FIRST carries `default_context`.
    pub chains: &'a [BootstrapChain],
}

/// Write the config `onboard` derives from its interview + discovery — the
/// starter template with the REAL values substituted, so nothing needs
/// hand-editing.
///
/// Substitution over the one starter template rather than a second
/// generator: two templates would drift, and the unit test asserts every
/// substitution actually landed AND the result loads.
pub fn write_bootstrap_config(
    path: &std::path::Path,
    v: &BootstrapValues,
) -> std::io::Result<std::path::PathBuf> {
    if path.exists() {
        // Only ever called for a MISSING config. A corrupt one is the user's
        // file: never overwrite it.
        return Err(std::io::Error::new(
            std::io::ErrorKind::AlreadyExists,
            format!("{} already exists", path.display()),
        ));
    }
    let [first, rest @ ..] = v.chains else {
        return Err(std::io::Error::other(
            "bootstrap selected no chains — the interview must not reach the writer empty",
        ));
    };
    let mut cfg = starter_config();
    let sub = |cfg: &mut String, from: &str, to: &str| -> std::io::Result<()> {
        if !cfg.contains(from) {
            // The template drifted under the substitution — refuse loudly
            // rather than write a config that silently kept a placeholder.
            return Err(std::io::Error::other(format!(
                "starter template drifted: `{from}` not found"
            )));
        }
        *cfg = cfg.replacen(from, to, 1);
        Ok(())
    };
    // The header names the writer: `onboard`, not `init`.
    sub(
        &mut cfg,
        "starter config. `orbit-mcp init` wrote this.",
        "config. `orbit-mcp onboard` wrote this.",
    )?;
    // The template's one block becomes the FIRST chain's block; its name says
    // which chain it is (the interview's convention is `mainnet-safe`), and it keeps
    // `default_context` — exactly one across the file, enforced at load.
    sub(
        &mut cfg,
        "[safes.my-safe]",
        &format!("[safes.{}-safe]", first.chain),
    )?;
    sub(
        &mut cfg,
        "safe = \"0x0000000000000000000000000000000000000000\"",
        &format!("safe = \"{}\"", v.safe),
    )?;
    sub(
        &mut cfg,
        "chain = \"base\"",
        &format!("chain = \"{}\"", first.chain),
    )?;
    if let Some(m) = &first.module {
        sub(
            &mut cfg,
            "module = \"0x0000000000000000000000000000000000000000\"",
            &format!("module = \"{m}\""),
        )?;
    }
    if let Some(b) = first.deploy_block {
        sub(
            &mut cfg,
            "# deploy_block = 12345678  ",
            &format!("deploy_block = {b}  "),
        )?;
    }
    // Custom RPC endpoints, one [rpc_urls] line per chain that needs one.
    for c in v.chains {
        if let Some(rpc) = &c.rpc {
            let base_line = format!("{}\n", starter_base_rpc_line());
            sub(
                &mut cfg,
                &base_line,
                &format!("{base_line}{} = \"{rpc}\"\n", c.chain),
            )?;
        }
    }
    // Every further chain gets its own compact [safes.<chain>-safe] block —
    // same Safe, its own chain and module. Inserted before the rootfile
    // explainer so the education reads once, after all the blocks.
    if !rest.is_empty() {
        let mut blocks = String::new();
        for c in rest {
            blocks.push_str(&format!(
                "\n[safes.{}-safe]\nchain = \"{}\"\n",
                c.chain, c.chain
            ));
            blocks.push_str(&format!("safe = \"{}\"\n", v.safe));
            match &c.module {
                Some(m) => blocks.push_str(&format!("module = \"{m}\"\n")),
                None => blocks.push_str(
                    "module = \"0x0000000000000000000000000000000000000000\"    # its makinaX \
                     module on this chain — `orbit-mcp discover-module` finds and verifies this\n",
                ),
            }
            if let Some(b) = c.deploy_block {
                blocks.push_str(&format!("deploy_block = {b}\n"));
            }
        }
        sub(
            &mut cfg,
            "\n\n# NO `rootfile` line yet",
            &format!("\n{blocks}\n# NO `rootfile` line yet"),
        )?;
    }
    // Activate [packages].catalog_url: a known constant already in the
    // template. The curator PIN stays commented: its value is a deliberate,
    // out-of-band user act, and that warning is preserved verbatim.
    sub(
        &mut cfg,
        "# [packages]\n# catalog_url = ",
        "[packages]\ncatalog_url = ",
    )?;
    crate::perms::write_private(path, cfg.as_bytes())?;
    Ok(path.to_path_buf())
}

/// The local port for a tunnel from the owner's own computer. Never
/// `remote_port` (a local Orbit on that computer holds Orbit's port), in the
/// dynamic range, and always the same for this install (derived from the
/// token, so the link stays the same). No "is it free" probe:
/// this host is not the owner's computer, so a probe here proves nothing;
/// [`TUNNEL_PORT_HINT`] says what to do if it is taken there.
pub fn tunnel_local_port(token: &str, remote_port: u16) -> u16 {
    const FIRST: u16 = 49152;
    const SPAN: u16 = u16::MAX - FIRST;
    let digest = alloy::primitives::keccak256(token.trim().as_bytes());
    let start = u16::from_be_bytes([digest[0], digest[1]]) % SPAN;
    let port = FIRST + start;
    if port == remote_port {
        FIRST + (start + 1) % SPAN
    } else {
        port
    }
}

/// The one line printed beside the tunnel.
pub const TUNNEL_PORT_HINT: &str = "If your computer says that local port is already in use, \
     pick another number above 49151 and change it in both lines.";

/// The SSH tunnel command and the matching link for a page served on
/// this host's loopback, or `None` when `url` is not a loopback link (a
/// page bound to a reachable address needs no tunnel).
pub fn tunnel_for(
    url: &str,
    remote_port: u16,
    local_port: u16,
    ssh_target: &str,
) -> Option<(String, String)> {
    let rest = url
        .strip_prefix(&format!("http://localhost:{remote_port}"))
        .or_else(|| url.strip_prefix(&format!("http://127.0.0.1:{remote_port}")))?;
    Some((
        format!("ssh -N -L {local_port}:127.0.0.1:{remote_port} {ssh_target}"),
        format!("http://localhost:{local_port}{rest}"),
    ))
}

/// Who to SSH to for [`tunnel_for`]: this session's user at the address
/// this SSH session reached, when known.
pub fn ssh_target_hint() -> String {
    let user = std::env::var("USER").unwrap_or_else(|_| "you".into());
    let host = std::env::var("SSH_CONNECTION")
        .ok()
        .and_then(|c| c.split_whitespace().nth(2).map(str::to_string))
        .unwrap_or_else(|| "this-host".into());
    format!("{user}@{host}")
}

/// The owner page URL with its bearer token, from the SAME config the server
/// reads. Printing it is the point: stderr is invisible inside an MCP host.
pub fn owner_url() -> Result<String, String> {
    let settings = crate::settings::Settings::load().map_err(|e| e.to_string())?;
    owner_url_from(&settings)
}

/// Waiting for a page this build cannot serve would be a slower way to say the
/// same thing, so it refuses immediately with the same sentence.
#[cfg(not(feature = "write"))]
pub fn owner_url_waiting(
    settings: &crate::settings::Settings,
    _deadline: std::time::Duration,
) -> Result<String, String> {
    owner_url_from(settings)
}

/// The read-only build has no owner page at all (the endpoint is compiled
/// out with the write feature), so there is no URL to print.
#[cfg(not(feature = "write"))]
pub fn owner_url_from(_settings: &crate::settings::Settings) -> Result<String, String> {
    Err(
        "the owner page (the console, approvals, mandate signing) is part of the read-write \
         build — this binary is read-only"
            .into(),
    )
}

/// Ask a listener who it is, WITHOUT sending it anything secret.
///
/// A hand-rolled HTTP/1.0 GET over the socket we already opened, rather than a
/// client library: `reqwest` is async-only in this build (no `blocking`
/// feature), this path is sync, and the request is two lines. `None` means
/// "did not answer as an Orbit owner page" — unreachable, not HTTP, no JSON,
/// or no `owner_token_fp` — and every one of those FAILS CLOSED at the call
/// site, because the alternative to knowing is not printing a secret anyway.
#[cfg(feature = "write")]
fn probe_identity(addr: &std::net::SocketAddr) -> Option<String> {
    use std::io::{Read, Write};
    let mut sock =
        std::net::TcpStream::connect_timeout(addr, std::time::Duration::from_millis(800)).ok()?;
    sock.set_read_timeout(Some(std::time::Duration::from_millis(1500)))
        .ok()?;
    sock.set_write_timeout(Some(std::time::Duration::from_millis(800)))
        .ok()?;
    // HTTP/1.0 so the server closes the connection itself and the read ends
    // without us having to parse a length.
    write!(sock, "GET /livez HTTP/1.0\r\nHost: {addr}\r\n\r\n").ok()?;
    let mut raw = Vec::new();
    // Bounded: a hostile or wrong listener must not be able to stream forever.
    //
    // The read's exit is deliberately ignored: a peer that closes while our
    // request sits unread delivers its response AND an ECONNRESET, and on
    // macOS `read_to_end` then returns Err with the bytes already in `raw`.
    // Judge the BYTES: the security property comes from the fingerprint
    // comparison below, never from a clean TCP close.
    let _ = sock.take(64 * 1024).read_to_end(&mut raw);
    if raw.is_empty() {
        return None;
    }
    let text = String::from_utf8_lossy(&raw);
    let body = text.split("\r\n\r\n").nth(1)?;
    let v: serde_json::Value = serde_json::from_str(body.trim()).ok()?;
    v.get("owner_token_fp")?.as_str().map(str::to_string)
}

/// Printing a URL is an ASSERTION that something answers at the
/// other end, so this PROBES the port before printing. The token file
/// persists across server restarts, so "token exists" must never stand in
/// for "page is up".
#[cfg(feature = "write")]
pub fn owner_url_from(settings: &crate::settings::Settings) -> Result<String, String> {
    if !settings.owner.enabled {
        return Err("the owner endpoint is disabled ([owner].enabled = false)".into());
    }
    let token = std::fs::read_to_string(&settings.owner.token_file).map_err(|e| {
        format!(
            "no owner token at {} ({e}) — it is generated when the owner page first serves; {}",
            settings.owner.token_file.display(),
            OWNER_PAGE_GUIDANCE
        )
    })?;
    let ip = crate::owner::resolve_bind_addr(&settings.owner.bind).map_err(|e| e.to_string())?;
    let port = settings.owner.port;
    let addr = std::net::SocketAddr::new(ip, port);
    if let Err(e) =
        std::net::TcpStream::connect_timeout(&addr, std::time::Duration::from_millis(800))
    {
        return Err(format!(
            "the owner page is NOT up — nothing is listening on {addr} ({e}).\n\
             The page is served by a RUNNING Orbit server; its lifetime is that server's \
             lifetime, and every CLI command (including this one) exits immediately. Bring it \
             up: {OWNER_PAGE_GUIDANCE}"
        ));
    }
    // A socket that answers is not OUR server. Challenge it before
    // printing a bearer credential at it.
    owner_link_after_identity(
        addr,
        &token,
        &settings.owner.bind,
        probe_identity(&addr).as_deref(),
    )
}

/// Turn a `/livez` identity (or its absence) into a tokened URL or a refusal.
///
/// Split from the socket so the three identity arms can be tested without a
/// fake HTTP server. The real owner page is already driven in
/// `tests/owner_url_readiness.rs`.
#[cfg(feature = "write")]
fn owner_link_after_identity(
    addr: std::net::SocketAddr,
    token: &str,
    bind: &str,
    fp: Option<&str>,
) -> Result<String, String> {
    // Fail closed. No token of our own means nothing that
    // answers can be ours; an empty identity is never a match.
    if token.trim().is_empty() {
        return Err(format!(
            "something is listening on {addr}, but this state directory has no owner token yet, \
             so it is NOT this state directory's owner page. Start this Orbit's owner page \
             (`orbit-mcp owner-serve`), then re-run `orbit-mcp owner-url`."
        ));
    }
    let want = crate::owner::token_fingerprint(token);
    match fp {
        Some(fp) if !fp.is_empty() && fp == want => {
            let host = if bind == "localhost" {
                "localhost".to_string()
            } else {
                addr.ip().to_string()
            };
            // The token rides in the fragment: a browser never sends
            // it to a server, a log or a Referer. The page still accepts
            // `?token=` from older links.
            Ok(format!(
                "http://{}:{}/#token={}",
                host,
                addr.port(),
                token.trim()
            ))
        }
        Some(fp) => Err(format!(
            "something IS listening on {addr}, but it is NOT this state directory's owner \
             page — it reports a different owner token (fingerprint {fp}, expected {want}).\n\
             Printing the link would marry YOUR token to SOMEONE ELSE's server: you would \
             land unauthorized, and a bearer credential would be offered to a server that \
             never issued it.\n\
             Most likely a second Orbit server, or an SSH tunnel, already holds port \
             {}. Stop it, or set a different [owner].port for this state directory, then \
             re-run `orbit-mcp owner-url`.",
            addr.port()
        )),
        None => Err(format!(
            "something is listening on {addr}, but it did not answer as an Orbit owner \
             page (no identity on /livez).\n\
             Refusing rather than guessing: printing the link would offer your owner token \
             to whatever that is. Free the port, or set a different [owner].port for this \
             state directory."
        )),
    }
}

/// `owner-url --wait`: the same answer, for a caller that just started the
/// server and has no other way to know when it is up (the agent cannot read
/// the backgrounded server's stdout).
///
/// **Two gates, not one.** On a cold start the token file does not exist
/// either; it is written when the page first serves. Polling the port alone
/// would still fail on the token read, so the whole answer is retried and the
/// caller gets the last refusal verbatim.
///
/// `deadline` is when it stops STARTING attempts, not a ceiling on elapsed
/// time: an attempt already in flight carries its own 800ms connect timeout.
#[cfg(feature = "write")]
pub fn owner_url_waiting(
    settings: &crate::settings::Settings,
    deadline: std::time::Duration,
) -> Result<String, String> {
    let started = std::time::Instant::now();
    let mut last = owner_url_from(settings);
    while last.is_err() && started.elapsed() < deadline {
        std::thread::sleep(std::time::Duration::from_millis(200));
        last = owner_url_from(settings);
    }
    last
}

/// Tokenless mandate-signing route, protected by the Safe owner's signature.
/// This helper is not the authenticated console URL. Startup may choose an
/// authenticated console link instead; neither command should be captured
/// by an agent when it can print a bearer credential.
#[cfg(feature = "write")]
pub fn owner_page_url_from(settings: &crate::settings::Settings) -> Result<String, String> {
    let ip = crate::owner::resolve_bind_addr(&settings.owner.bind).map_err(|e| e.to_string())?;
    let host = if settings.owner.bind == "localhost" {
        "localhost".to_string()
    } else {
        ip.to_string()
    };
    Ok(format!(
        "http://{}:{}/proposed_mandate",
        host, settings.owner.port
    ))
}

/// The page to LAND a human on: always the full owner page (the console
/// index), never the bare signing view (#60). Limits waiting for a signature
/// are listed there under what needs the owner, so landing on the console
/// still shows them; `owner-serve` prints [`owner_page_url_from`]'s tokenless
/// `/proposed_mandate` beside it as the link that is safe to share.
///
/// The owner token file is read best-effort (see [`landing_root`]), so an
/// unreadable token degrades the link rather than failing to produce one.
///
/// [`owner_page_url_from`] is left unchanged for its other caller,
/// `onboarding.rs`, whose guard refuses to relay a URL that carries a token.
///
/// `write`-gated like [`owner_page_url_from`]: the read-only build has no
/// owner page at all, so `crate::owner` does not exist there.
#[cfg(feature = "write")]
pub fn owner_landing_url_from(settings: &crate::settings::Settings) -> Result<String, String> {
    let ip = crate::owner::resolve_bind_addr(&settings.owner.bind).map_err(|e| e.to_string())?;
    let host = if settings.owner.bind == "localhost" {
        "localhost".to_string()
    } else {
        ip.to_string()
    };
    // Best-effort: an unreadable token is a reason to print the tokenless
    // link, never a reason to print none. `owner-serve` calls this only after
    // `owner_url` has already read the same file, so the common path has it.
    let token = std::fs::read_to_string(&settings.owner.token_file).ok();
    Ok(landing_root(&host, settings.owner.port, token.as_deref()))
}

/// What `owner-serve` prints once the page answers (#60): the owner page
/// first, then, when limits wait for a signature, the tokenless signing link
/// as the one that is safe to share. Plain words for the owner; the port note
/// is there because an SSH tunnel usually reaches the page on another port.
#[cfg(feature = "write")]
pub fn owner_serve_text(landing: &str, signing: Option<&str>) -> String {
    let mut out = if landing.contains("token=") {
        format!(
            "Your owner page: {landing}\n\nOpen it as-is: it carries this session's owner token, \
             which the page needs to open. Keep it out of chats and shared logs. \
             `orbit-mcp owner-url --wait` prints it again."
        )
    } else {
        format!(
            "Your owner page: {landing}\n\nIt needs this session's owner token to open: \
             run `orbit-mcp owner-url` for the full link."
        )
    };
    if let Some(sign) = signing {
        out.push_str(&format!(
            "\n\nNew limits are waiting for your signature. They are listed on your owner \
             page. To sign them on another device, this link is safe to share — it carries \
             no token, and only your wallet's signature approves the limits: {sign}"
        ));
    }
    out.push_str(
        "\n\nThrough an SSH tunnel, open the page on your tunnel's local port: change the \
         port number in these links to match it.",
    );
    out
}

/// The console index link, isolated so both of its arms
/// are testable.
///
/// `/proposed_mandate` is inert without owner EIP-191 and may go out bare.
/// The console index cannot render without a token. Localhost tokened `/`
/// links may be printed; non-localhost must not — the console runs operator
/// key actions.
#[cfg(feature = "write")]
fn landing_root(host: &str, port: u16, token: Option<&str>) -> String {
    match token {
        Some(t) if host == "localhost" => format!("http://{host}:{port}/#token={}", t.trim()),
        _ => format!("http://{host}:{port}/"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The tunnel from the owner's own computer uses
    /// a local port other than Orbit's own (a local Orbit holds 8437 there),
    /// stable per install, and the link matches that port.
    #[test]
    fn the_tunnel_uses_a_stable_local_port_and_a_matching_link() {
        let url = "http://localhost:8437/#token=tok123";
        let port = tunnel_local_port("tok123", 8437);
        assert_ne!(port, 8437);
        assert!(port >= 49152, "{port}");
        assert_eq!(port, tunnel_local_port("tok123", 8437), "stable");
        // Never Orbit's own port, even when the token lands on it.
        assert_ne!(tunnel_local_port("tok123", port), port);
        assert!(TUNNEL_PORT_HINT.contains("both lines"));
        let (cmd, link) = tunnel_for(url, 8437, port, "me@203.0.113.7").unwrap();
        assert_eq!(
            cmd,
            format!("ssh -N -L {port}:127.0.0.1:8437 me@203.0.113.7")
        );
        assert_eq!(link, format!("http://localhost:{port}/#token=tok123"));
        // A page bound to a reachable address needs no tunnel.
        assert!(tunnel_for("http://100.64.0.7:8437/#token=tok123", 8437, port, "me@h").is_none());
    }

    #[cfg(feature = "write")]
    fn owner_settings(port: u16, token_file: &std::path::Path) -> crate::settings::Settings {
        let dir = tempfile::tempdir().unwrap();
        let cfg = dir.path().join("config.toml");
        std::fs::write(
            &cfg,
            format!(
                r#"
[rpc_urls]
mainnet = "http://127.0.0.1:1"
[safes.s]
chain = "mainnet"
safe = "0x5aFE00000000000000000000000000000000A001"
module = "0x5AfE00000000000000000000000000000000B002"
default_context = true
[owner]
port = {port}
token_file = "{tf}"
"#,
                tf = token_file.display()
            ),
        )
        .unwrap();
        crate::settings::Settings::load_from(&cfg).unwrap()
    }

    /// #60: the owner always lands on the full owner page, even when limits
    /// wait; the bare signing view is printed beside it as the shareable link,
    /// never as the landing page.
    #[cfg(feature = "write")]
    #[test]
    fn the_landing_page_is_the_full_owner_page_even_when_limits_wait() {
        let dir = tempfile::tempdir().unwrap();
        let token_file = dir.path().join("owner-token");
        std::fs::write(&token_file, "tok123\n").unwrap();
        let s = owner_settings(8437, &token_file);

        let landing = owner_landing_url_from(&s).unwrap();
        assert_eq!(landing, "http://localhost:8437/#token=tok123");
        let signing = owner_page_url_from(&s).unwrap();
        assert!(signing.ends_with("/proposed_mandate"), "{signing}");

        let waiting = owner_serve_text(&landing, Some(&signing));
        let first_link = waiting.find(&landing).expect("owner page printed");
        let sign_link = waiting.find(&signing).expect("signing link printed");
        assert!(
            first_link < sign_link,
            "the owner page must come first: {waiting}"
        );
        assert!(waiting.contains("safe to share"), "{waiting}");
        assert!(waiting.contains("tunnel's local port"), "{waiting}");

        let nothing_waiting = owner_serve_text(&landing, None);
        assert!(
            !nothing_waiting.contains("/proposed_mandate"),
            "{nothing_waiting}"
        );
        assert!(nothing_waiting.contains("tunnel's local port"));

        // A tokenless landing (tailnet bind, unreadable token) says how to get
        // the full link instead of claiming it carries a token.
        let bare = owner_serve_text("http://100.64.0.7:8437/", None);
        assert!(bare.contains("orbit-mcp owner-url"), "{bare}");
        assert!(
            !bare.contains("carries this session's owner token"),
            "{bare}"
        );
    }

    /// The console index CANNOT RENDER without a token, so a tokenless link
    /// to it is an error screen. The localhost token is relayable; this pins
    /// that scope: localhost gets the token, other hosts never.
    ///
    /// A pure formatter and not the settings path: `owner.bind` accepts exactly
    /// "localhost" or "tailscale", and the tailscale arm needs a live
    /// 100.64/10 interface to resolve. Here both arms are reachable.
    #[cfg(feature = "write")]
    #[test]
    fn the_console_root_carries_a_token_only_on_localhost() {
        assert_eq!(
            landing_root("localhost", 8437, Some("tok123\n")),
            "http://localhost:8437/#token=tok123",
            "the localhost console root must carry its token — without one the \
             page the link opens is a fatal error div"
        );
        assert_eq!(
            landing_root("100.64.0.7", 8437, Some("tok123\n")),
            "http://100.64.0.7:8437/",
            "the owner's ruling was about a LOCALHOST link; a tailnet bind puts \
             the console on a network, and this token runs operator-key actions"
        );
        assert_eq!(
            landing_root("localhost", 8437, None),
            "http://localhost:8437/",
            "no readable token is not a reason to print no link — it is a reason \
             to print the one that is true"
        );
    }

    /// Identity challenge after `/livez`: a foreign fingerprint, a missing
    /// identity, and a match. Socket I/O is `owner_url_readiness` (real page)
    /// plus the dead-port arm below — not a hand-rolled HTTP server.
    #[cfg(feature = "write")]
    #[test]
    fn owner_url_refuses_a_listener_that_is_not_this_state_dirs_server() {
        let addr: std::net::SocketAddr = "127.0.0.1:8437".parse().unwrap();
        let theirs = crate::owner::token_fingerprint("someone-elses-token");
        let err =
            owner_link_after_identity(addr, "our-token\n", "localhost", Some(&theirs)).unwrap_err();
        assert!(
            !err.contains("our-token"),
            "the refusal must not carry the token it declined to print: {err}"
        );
        assert!(
            err.contains("NOT this state directory's owner page"),
            "the refusal must say WHY, not just fail: {err}"
        );
        assert!(
            err.contains("8437"),
            "the refusal must name the contested port: {err}"
        );
    }

    #[cfg(feature = "write")]
    #[test]
    fn owner_url_still_prints_for_our_own_server() {
        let addr: std::net::SocketAddr = "127.0.0.1:8437".parse().unwrap();
        let ours = crate::owner::token_fingerprint("our-token");
        let url = owner_link_after_identity(addr, "our-token\n", "localhost", Some(&ours)).unwrap();
        assert_eq!(url, "http://localhost:8437/#token=our-token");
    }

    #[cfg(feature = "write")]
    #[test]
    fn owner_url_refuses_a_listener_that_is_not_orbit() {
        let addr: std::net::SocketAddr = "127.0.0.1:8437".parse().unwrap();
        let err = owner_link_after_identity(addr, "our-token\n", "localhost", None).unwrap_err();
        assert!(
            !err.contains("our-token"),
            "the refusal must not carry the token: {err}"
        );
        assert!(
            err.contains("did not answer as an Orbit owner page"),
            "the refusal must name what it could not establish: {err}"
        );
    }

    /// The fingerprint is an IDENTITY, not a disclosure.
    #[cfg(feature = "write")]
    #[test]
    fn the_fingerprint_distinguishes_servers_without_revealing_the_token() {
        let a = crate::owner::token_fingerprint("token-a");
        let b = crate::owner::token_fingerprint("token-b");
        assert_ne!(a, b, "two servers must not share an identity");
        assert_eq!(
            a,
            crate::owner::token_fingerprint("token-a\n"),
            "trailing newline is a file artefact, not a different token"
        );
        assert!(
            !a.contains("token-a"),
            "the fingerprint must not contain the token: {a}"
        );
        assert_eq!(a.len(), 32, "128 bits, hex");
    }

    /// Dead port → refusal that names the probed address and the remedy, never
    /// a URL. A matching live page is `tests/owner_url_readiness.rs`.
    #[cfg(feature = "write")]
    #[test]
    fn owner_url_probes_the_port_before_printing() {
        let dir = tempfile::tempdir().unwrap();
        let token_file = dir.path().join("owner-token");
        std::fs::write(&token_file, "tok123\n").unwrap();

        let dead_port = {
            let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            l.local_addr().unwrap().port()
        };
        let err = owner_url_from(&owner_settings(dead_port, &token_file)).unwrap_err();
        assert!(
            err.contains(&format!("127.0.0.1:{dead_port}")),
            "the refusal must name the probed address: {err}"
        );
        assert!(
            err.contains("owner-serve"),
            "the refusal must name the remedy: {err}"
        );
        assert!(!err.contains("token="), "no URL in a refusal: {err}");
    }

    /// The config carries RPC provider keys, so `init` must create it 0600
    /// in a 0700 dir, and a `--force` overwrite must not loosen it. doctor's
    /// remedy text says "Files this build writes are created 0600"; this
    /// makes that sentence true for the config.
    #[cfg(unix)]
    #[test]
    fn init_writes_a_private_config_and_keeps_it_private_on_force() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("cfg/config.toml");
        write_starter_config(&path, false).unwrap();
        let mode = |p: &std::path::Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(&path), 0o600, "config file must be owner-only");
        assert_eq!(
            mode(path.parent().unwrap()),
            0o700,
            "config dir must be owner-only"
        );
        write_starter_config(&path, true).unwrap();
        assert_eq!(
            mode(&path),
            0o600,
            "a --force overwrite must not loosen the config"
        );
    }

    /// Both Homebrew formulas install their docs to `pkgshare`, which is
    /// `share/<formula name>`, the read-only formula's (`orbit-mcp-readonly`)
    /// included. Derived from the formulas, not a literal list.
    #[test]
    fn each_formulas_installed_docs_are_found() {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
        for formula in ["orbit-mcp", "orbit-mcp-readonly"] {
            let body = std::fs::read_to_string(
                root.join("packaging/homebrew")
                    .join(format!("{formula}.rb")),
            )
            .unwrap();
            assert!(
                body.contains("pkgshare.install Dir[\"share/*\"]"),
                "{formula}.rb no longer installs its docs to pkgshare"
            );
            let prefix = tempfile::tempdir().unwrap();
            let bin = prefix.path().join("bin");
            let share = prefix.path().join("share").join(formula);
            std::fs::create_dir_all(&bin).unwrap();
            std::fs::create_dir_all(&share).unwrap();
            std::fs::write(share.join("example.config.toml"), "# docs\n").unwrap();
            assert_eq!(
                docs_dir_near(&bin),
                Some(share.canonicalize().unwrap()),
                "the {formula} formula's installed docs are not found"
            );
        }
        // An unpacked tarball still works, and nothing found is None.
        let t = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(t.path().join("share")).unwrap();
        std::fs::write(t.path().join("share/example.config.toml"), "# docs\n").unwrap();
        assert_eq!(
            docs_dir_near(t.path()),
            Some(t.path().join("share").canonicalize().unwrap())
        );
        let empty = tempfile::tempdir().unwrap();
        assert_eq!(docs_dir_near(empty.path()), None);
    }

    /// A release unpacked as-is and run through a PATH symlink must
    /// still find its own share/.
    #[cfg(unix)]
    #[test]
    fn an_unpacked_archive_reached_through_a_symlink_finds_its_share_dir() {
        let pkg = tempfile::tempdir().unwrap();
        std::fs::write(pkg.path().join("orbit-mcp"), "bin").unwrap();
        std::fs::create_dir_all(pkg.path().join("share")).unwrap();
        std::fs::write(pkg.path().join("share/example.config.toml"), "# docs\n").unwrap();
        let path_dir = tempfile::tempdir().unwrap();
        let link = path_dir.path().join("orbit-mcp");
        std::os::unix::fs::symlink(pkg.path().join("orbit-mcp"), &link).unwrap();
        assert_eq!(
            docs_dir_for_exe(&link),
            Some(pkg.path().join("share").canonicalize().unwrap())
        );
    }

    #[test]
    fn init_writes_a_config_that_can_reach_the_catalog() {
        let default = crate::packages::catalog::default_catalog_url();
        // The feed's catalog, never a git host (the catalog repo is private).
        assert_eq!(default, "https://feed.dialectic.com/v1/catalog");
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        write_starter_config(&path, false).unwrap();
        let body = std::fs::read_to_string(&path).unwrap();
        assert!(
            body.contains(&format!("catalog_url = \"{default}\"")),
            "init must write catalog_url LIVE, not commented — otherwise \
             `orbit-mcp init` then `list_packages` refuses while the answer sits \
             commented out in the file init just wrote:\n{body}"
        );
        assert!(
            !body.contains("# catalog_url = "),
            "the catalog_url line must not ALSO remain commented:\n{body}"
        );
        // The pin stays commented — it cannot come from the catalog.
        assert!(
            body.contains("# dialectic = ") || body.contains("# [packages.trusted_curators]"),
            "the curator pin must stay commented (out-of-band by design):\n{body}"
        );
        // And the whole thing must still parse as the config we ship.
        let parsed: toml::Value = toml::from_str(&body).expect("starter config must be valid TOML");
        assert_eq!(
            parsed
                .get("packages")
                .and_then(|p| p.get("catalog_url"))
                .and_then(|v| v.as_str()),
            Some(default.as_str()),
            "the activated catalog_url must survive a real TOML parse"
        );
    }

    /// the config `onboard` writes from its interview must carry
    /// the REAL values (no placeholder a human must hand-edit), must LOAD,
    /// and must never overwrite an existing file. The template-drift guard
    /// inside `write_bootstrap_config` turns a silent kept-placeholder into
    /// a loud error; this proves the substitutions land today.
    #[test]
    fn bootstrap_config_substitutes_real_values_and_loads() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("cfg/config.toml");
        let chains = [BootstrapChain {
            chain: "unichain".into(),
            rpc: Some("https://unichain.example/rpc".into()),
            module: Some("0x5AfE00000000000000000000000000000000B002".into()),
            deploy_block: Some(1234),
        }];
        let v = BootstrapValues {
            safe: "0x5aFE00000000000000000000000000000000A001",
            chains: &chains,
        };
        write_bootstrap_config(&path, &v).unwrap();
        let raw = std::fs::read_to_string(&path).unwrap();
        assert!(raw.contains(v.safe), "safe substituted");
        assert!(raw.contains("chain = \"unichain\""), "chain substituted");
        assert!(
            raw.contains("unichain = \"https://unichain.example/rpc\""),
            "custom chain got its rpc entry"
        );
        assert!(
            raw.contains("0x5AfE00000000000000000000000000000000B002"),
            "module substituted"
        );
        assert!(raw.contains("deploy_block = 1234"), "deploy_block active");
        assert!(
            !raw.contains("safe = \"0x0000000000000000000000000000000000000000\""),
            "no placeholder safe survives"
        );
        // A test build refuses this starter config at load (real feed catalog); pinned there.
        let Some(s) = crate::settings::load_unless_fixtures_refuse(&path) else {
            return;
        };
        assert!(
            s.machines.contains_key("unichain-safe"),
            "block named by chain"
        );
        assert!(s.rpc_urls.contains_key("unichain"));
        // Never overwrites: a corrupt config is the user's file.
        assert!(write_bootstrap_config(&path, &v).is_err());
    }

    /// The known-chain shape: no rpc override, no module (discovery failed) —
    /// placeholders stay for the module ONLY, and the file still loads.
    #[test]
    fn bootstrap_config_without_discovery_still_loads() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        let chains = [BootstrapChain {
            chain: "mainnet".into(),
            rpc: None,
            module: None,
            deploy_block: None,
        }];
        let v = BootstrapValues {
            safe: "0x5aFE00000000000000000000000000000000A001",
            chains: &chains,
        };
        write_bootstrap_config(&path, &v).unwrap();
        // A test build refuses this starter config at load (real feed catalog); pinned there.
        let Some(s) = crate::settings::load_unless_fixtures_refuse(&path) else {
            return;
        };
        assert!(s.machines.contains_key("mainnet-safe"));
    }

    /// A Safe on two chains produces TWO `[safes.*]` blocks — same Safe,
    /// per-chain module — with exactly one `default_context`, and the file
    /// LOADS (the loader itself enforces the one-default rule, so loading is
    /// the proof).
    #[test]
    fn bootstrap_two_chains_writes_two_blocks_with_one_default() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        let chains = [
            BootstrapChain {
                chain: "mainnet".into(),
                rpc: None,
                module: Some("0x5AfE00000000000000000000000000000000B002".into()),
                deploy_block: Some(7),
            },
            BootstrapChain {
                chain: "base".into(),
                rpc: None,
                module: None,
                deploy_block: None,
            },
        ];
        let v = BootstrapValues {
            safe: "0x5aFE00000000000000000000000000000000A001",
            chains: &chains,
        };
        write_bootstrap_config(&path, &v).unwrap();
        // A test build refuses this starter config at load (real feed catalog); pinned there.
        let Some(s) = crate::settings::load_unless_fixtures_refuse(&path) else {
            return;
        };
        let mainnet = &s.machines["mainnet-safe"];
        let base = &s.machines["base-safe"];
        assert_eq!(mainnet.chain, "mainnet");
        assert_eq!(base.chain, "base");
        assert_eq!(mainnet.safe, base.safe, "one Safe, present on both chains");
        assert!(
            mainnet.default_context && !base.default_context,
            "exactly one default_context, on the first selected chain"
        );
        // Per-chain module: found on mainnet, still the discoverable
        // placeholder on base.
        assert_eq!(
            format!("{:#x}", mainnet.module),
            "0x5afe00000000000000000000000000000000b002"
        );
        assert_eq!(
            format!("{:#x}", base.module),
            format!("0x{}", "0".repeat(40))
        );

        // Selecting nothing is an interview bug, not a writable config.
        let empty = BootstrapValues {
            safe: v.safe,
            chains: &[],
        };
        assert!(write_bootstrap_config(&dir.path().join("x.toml"), &empty).is_err());
    }

    /// A feature absent from `--help` is a feature a new user cannot find:
    /// `onboard` and the generic tool dispatch must both be listed.
    #[test]
    fn help_names_the_onboarding_entry_point_and_tool_dispatch() {
        assert!(
            HELP.contains("orbit-mcp onboard"),
            "--help must list the onboarding entry point"
        );
        assert!(
            HELP.contains("<tool>"),
            "--help must list the generic tool dispatch"
        );
        assert!(
            HELP.contains("orbit-mcp"),
            "--help must still explain the server name an MCP host launches"
        );
    }

    /// The updater must NEVER compile: no cargo invocation, no source
    /// fallback — the artifact-missing path says retry, not build.
    #[test]
    fn self_update_script_never_compiles() {
        for forbidden in ["cargo build", "cargo install", "cargo "] {
            assert!(
                !SELF_UPDATE_SH.contains(forbidden),
                "self-update.sh must not invoke `{forbidden}` — prebuilt only"
            );
        }
        assert!(SELF_UPDATE_SH.contains("NEVER compile"), "states the rule");
        assert!(
            SELF_UPDATE_SH.contains("checksum mismatch"),
            "hard checksum abort present"
        );
        assert!(SELF_UPDATE_SH.contains(".prev"), "rollback copies kept");
    }

    /// Reads a packaging file from the repo. Test-only; the shipped binary
    /// carries the updater via include_str! and needs no checkout.
    fn packaging(rel: &str) -> String {
        std::fs::read_to_string(std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join(rel))
            .unwrap_or_else(|e| panic!("{rel}: {e}"))
    }

    /// Every consumer of the download host names DIST_REPO, and none of them
    /// names the private source repo. A stale host left in the updater would
    /// break only the UPDATE path. Asserted against the constant, so changing
    /// it fails here until every consumer follows.
    #[test]
    fn dist_host_is_single_sourced() {
        // Orbit's own source repo, and the private makinax repo it builds from.
        const PRIVATE: &[&str] = &["dialecticch/dialectic-orbit-mcp", "MakinaHQ/makina-x-mcp"];
        let consumers = [
            (
                "scripts/self-update.sh (embedded)",
                SELF_UPDATE_SH.to_string(),
            ),
            (
                "packaging/homebrew/orbit-mcp.rb",
                packaging("packaging/homebrew/orbit-mcp.rb"),
            ),
            (
                "packaging/homebrew/orbit-mcp-readonly.rb",
                packaging("packaging/homebrew/orbit-mcp-readonly.rb"),
            ),
            (
                "packaging/homebrew/sync-tap.sh",
                packaging("packaging/homebrew/sync-tap.sh"),
            ),
        ];
        for (name, body) in &consumers {
            assert!(
                body.contains(DIST_REPO),
                "{name} does not name the distribution host `{DIST_REPO}` — downloads would \
                 resolve somewhere else"
            );
        }
        // The formulas and the updater must not reach for the PRIVATE repo at
        // all: its assets 404 unauthenticated.
        for (name, body) in consumers.iter().filter(|(n, _)| !n.contains("sync-tap")) {
            for private in PRIVATE {
                assert!(
                    !body.contains(private),
                    "{name} still references the private repo `{private}` — its release assets \
                     404 without credentials, so a tester's download fails"
                );
            }
        }
        // sync-tap.sh legitimately names BOTH: it reads checksums from the
        // private release and writes a formula pointing at the public host.
        // What it must not do is let the formula host be hand-maintained.
        let sync = packaging("packaging/homebrew/sync-tap.sh");
        assert!(
            sync.contains("releases/download/") && sync.contains("DIST_REPO"),
            "sync-tap.sh must rewrite the formula's URL host from DIST_REPO, not trust the \
             checked-in value"
        );
    }

    /// The updater must not need the GitHub CLI or an account: it cannot
    /// authenticate to a private repo at all.
    #[test]
    fn the_updater_needs_no_github_credentials() {
        for forbidden in ["gh release", "gh api", "gh auth"] {
            assert!(
                !SELF_UPDATE_SH.contains(forbidden),
                "self-update.sh must not invoke `{forbidden}` — the dist repo is public and \
                 fetchable with curl; requiring credentials is the bug being fixed"
            );
        }
        assert!(
            SELF_UPDATE_SH.contains("curl"),
            "downloads over plain HTTPS"
        );
    }

    /// What the updater actually RESOLVES, not merely what it contains.
    /// Runs the real script with ORBIT_PRINT_URL=1, which prints the URL and
    /// exits before any download, so this is a no-network test.
    #[test]
    fn the_resolved_download_url_points_at_the_public_host() {
        let dir = tempfile::tempdir().unwrap();
        let script = dir.path().join("self-update.sh");
        std::fs::write(&script, SELF_UPDATE_SH).unwrap();
        let out = std::process::Command::new("bash")
            .arg(&script)
            // The triple is HOST-derived; pin it so the expected URL is the
            // same on every runner — the property under test is the HOST.
            .args(["--tag", "v9.9.9", "--triple", "aarch64-apple-darwin"])
            .env("ORBIT_PRINT_URL", "1")
            .env("ORBIT_BIN_DIR", dir.path().join("bin"))
            .env("ORBIT_SKIP_SERVICES", "1")
            // A minimal PATH keeps `command -v brew` from resolving: the
            // updater refuses on a Homebrew-managed install, before --print-url
            // prints anything. The test measures URL RESOLUTION, not the
            // host's package manager.
            .env("PATH", "/usr/bin:/bin")
            .output()
            .expect("bash");
        let url = String::from_utf8_lossy(&out.stdout).trim().to_string();
        assert!(
            out.status.success(),
            "print-url run failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        assert_eq!(
            url,
            format!(
                "https://github.com/{DIST_REPO}/releases/download/v9.9.9/\
                 orbit-mcp-aarch64-apple-darwin.tar.xz"
            ),
            "the updater resolved {url}"
        );
        assert!(
            !url.contains("makina-x-mcp"),
            "resolved URL still points at the private repo: {url}"
        );
    }

    /// doctor --disk: reports cargo caches (CACHEDIR.TAG marker) + prev
    /// binaries; --clean removes ONLY the caches, never protected paths.
    #[test]
    fn doctor_disk_reports_and_cleans_only_build_caches() {
        let root = tempfile::tempdir().unwrap();
        // A real-looking cargo target cache.
        let tgt = root.path().join("clone-a/target");
        std::fs::create_dir_all(tgt.join("release")).unwrap();
        std::fs::write(
            tgt.join("CACHEDIR.TAG"),
            "Signature: 8a477f597d28d172789f06886806bc55",
        )
        .unwrap();
        std::fs::write(tgt.join("release/big.o"), vec![0u8; 4096]).unwrap();
        // A directory NAMED target that is NOT a cargo cache (no marker):
        // protected.
        let decoy = root.path().join("notes/target");
        std::fs::create_dir_all(&decoy).unwrap();
        std::fs::write(decoy.join("keys.json"), "precious").unwrap();
        // Bin dir with a rollback binary.
        let bin = root.path().join("bin");
        std::fs::create_dir_all(&bin).unwrap();
        std::fs::write(bin.join("orbit-mcp.prev"), vec![0u8; 128]).unwrap();
        std::fs::write(bin.join("orbit-mcp"), vec![0u8; 128]).unwrap();

        let report = doctor_disk(&[root.path().to_path_buf()], &bin, 4, false);
        assert_eq!(report.cargo_targets.len(), 1, "{report:?}");
        assert!(report.reclaimable_bytes >= 4096);
        assert_eq!(report.prev_binaries.len(), 1);
        assert!(!report.cleaned);
        assert!(
            tgt.exists() && decoy.join("keys.json").exists(),
            "report-only touched nothing"
        );

        let report = doctor_disk(&[root.path().to_path_buf()], &bin, 4, true);
        assert!(report.cleaned);
        assert!(!tgt.exists(), "cargo cache removed");
        assert!(
            decoy.join("keys.json").exists(),
            "non-cache `target` dir untouched"
        );
        assert!(
            bin.join("orbit-mcp.prev").exists(),
            "rollback binary NEVER auto-removed"
        );
        assert!(bin.join("orbit-mcp").exists());
    }

    /// The identity check fails closed. An empty or blank
    /// token, or a listener answering an empty fingerprint, is never "ours",
    /// so the tokened link is never printed for a foreign listener.
    #[cfg(feature = "write")]
    #[test]
    fn owner_url_never_matches_an_empty_identity() {
        let addr: std::net::SocketAddr = "127.0.0.1:8437".parse().unwrap();
        assert!(owner_link_after_identity(addr, "", "localhost", Some("")).is_err());
        let blank = crate::owner::token_fingerprint("  \n");
        assert!(owner_link_after_identity(addr, "  \n", "localhost", Some(&blank)).is_err());
        let ours = crate::owner::token_fingerprint("our-token");
        assert!(owner_link_after_identity(addr, "our-token", "localhost", Some("")).is_err());
        assert!(owner_link_after_identity(addr, "our-token", "localhost", Some(&ours)).is_ok());
    }
}

#[cfg(test)]
#[path = "host_load_tests.rs"]
mod host_load_tests;
