//! Who may move the installed Orbit to which release.
//!
//! Release names have one strict shape, `vX.Y.Z` or `vX.Y.Z-rc.N`, checked
//! here before the updater script ever sees one (and checked again inside the
//! script). The agent may bring Orbit forward: to the newest release, or to
//! a chosen release newer than the one running, through the same
//! checksum check and atomic swap. Going back (a chosen release older than or
//! equal to the one running, or the previous binaries) needs the owner: their
//! wallet's signature through a signing link in chat
//! (`tools::owner_chat_steps`), the owner page, or a terminal.

use std::cmp::Ordering;
use std::fmt;

/// The version this process runs. The agent's updates never go below it.
pub const RUNNING_VERSION: &str = env!("CARGO_PKG_VERSION");

/// The two triples a release publishes; nothing else reaches a URL.
pub const PUBLISHED_TRIPLES: [&str; 2] = ["aarch64-apple-darwin", "x86_64-unknown-linux-gnu"];

/// A release version: `X.Y.Z` or `X.Y.Z-rc.N`, each number 1 to 9 ASCII
/// digits. A stable release is newer than every rc of the same `X.Y.Z`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ReleaseVersion {
    pub major: u32,
    pub minor: u32,
    pub patch: u32,
    pub rc: Option<u32>,
}

fn number(s: &str) -> Option<u32> {
    if s.is_empty() || s.len() > 9 || !s.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    s.parse().ok()
}

impl ReleaseVersion {
    /// `X.Y.Z` or `X.Y.Z-rc.N`, nothing else.
    pub fn parse(s: &str) -> Option<Self> {
        let (core, rc) = match s.split_once('-') {
            Some((core, pre)) => (core, Some(number(pre.strip_prefix("rc.")?)?)),
            None => (s, None),
        };
        let mut parts = core.split('.');
        let major = number(parts.next()?)?;
        let minor = number(parts.next()?)?;
        let patch = number(parts.next()?)?;
        if parts.next().is_some() {
            return None;
        }
        Some(Self {
            major,
            minor,
            patch,
            rc,
        })
    }

    /// The version this binary runs.
    pub fn running() -> Self {
        Self::parse(RUNNING_VERSION).expect("the crate version is a release version")
    }

    fn key(&self) -> (u32, u32, u32, u64) {
        (
            self.major,
            self.minor,
            self.patch,
            self.rc.map_or(u64::MAX, u64::from),
        )
    }
}

impl Ord for ReleaseVersion {
    fn cmp(&self, other: &Self) -> Ordering {
        self.key().cmp(&other.key())
    }
}

impl PartialOrd for ReleaseVersion {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl fmt::Display for ReleaseVersion {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}.{}.{}", self.major, self.minor, self.patch)?;
        if let Some(rc) = self.rc {
            write!(f, "-rc.{rc}")?;
        }
        Ok(())
    }
}

/// A release name: `v` followed by a [`ReleaseVersion`]. Its `Display` is
/// rebuilt from the parsed numbers, so nothing of the raw input is passed on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ReleaseTag(pub ReleaseVersion);

impl ReleaseTag {
    pub fn parse(s: &str) -> Option<Self> {
        ReleaseVersion::parse(s.strip_prefix('v')?).map(Self)
    }
}

impl fmt::Display for ReleaseTag {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "v{}", self.0)
    }
}

/// What was asked for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UpdateRequest {
    /// The newest release.
    Latest,
    /// One chosen release.
    Tag(ReleaseTag),
    /// Back to the binaries kept from before the last update.
    Rollback,
}

/// Who is asking. The agent reaches the updater through MCP; the owner
/// through the owner page or a terminal.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Caller {
    Agent,
    Owner,
}

/// Why an update request was not run. `message` is plain owner wording.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UpdateRefusal {
    pub code: &'static str,
    pub message: String,
}

pub const NOT_A_RELEASE: &str = "That is not an Orbit release name. Release names look like v0.1.3 or v0.1.3-rc.2. Nothing was changed.";
pub const BOTH_ASKED: &str =
    "Choose either a version or going back to the previous one, not both. Nothing was changed.";

/// Going back needs the owner's yes.
pub const OWNER_STEP: &str = "Going back to an earlier version of Orbit, or installing the same one again, needs the owner's yes, signed with their own wallet. Nothing was changed.";

/// The updater refused to go below the floor (exit status 3 of the script).
pub const DOWNGRADE_EXIT: i32 = 3;
/// Another update holds the script's cross-process lock (exit status 4).
pub const LOCKED_EXIT: i32 = 4;
/// Homebrew installed this Orbit, so only Homebrew updates it; nothing changed.
pub const HOMEBREW_EXIT: i32 = 5;
/// What to do instead of [`HOMEBREW_EXIT`]'s update.
pub const USE_HOMEBREW: &str = if cfg!(feature = "write") {
    "Homebrew installed this Orbit, so Homebrew updates it. Run `brew upgrade orbit-mcp` in a terminal, then restart your agent. Nothing was changed."
} else {
    "Homebrew installed this Orbit, so Homebrew updates it. Run `brew upgrade orbit-mcp-readonly` in a terminal, then restart your agent. Nothing was changed."
};
/// What an agent is told after an update. Only macOS has services the updater restarts.
pub const UPDATED_NOTE: &str = if cfg!(target_os = "macos") {
    "binaries swapped atomically; services restarted (MCP last — if this connection dropped, reconnect and run health_check). Going back to the previous version needs the owner's yes: call self_update with rollback to get the question for them."
} else {
    "binaries swapped atomically, in the folder this Orbit runs from. This session still runs the old version: restart it (reconnect Orbit in your app), then run health_check. A watchdog that runs as a service needs its own restart. Going back to the previous version needs the owner's yes: call self_update with rollback to get the question for them."
};
/// The same for the owner page.
pub const UPDATED_PAGE_NOTE: &str = if cfg!(target_os = "macos") {
    "Orbit restarts with this version. Refresh this page in a minute."
} else {
    "This version is installed. Restart your agent to start using it."
};
/// The folder Orbit runs from can't be updated in place (exit status 6); nothing changed.
pub const NOT_IN_PLACE_EXIT: i32 = 6;
/// What to do instead of [`NOT_IN_PLACE_EXIT`]'s update.
pub const NOT_IN_PLACE: &str = "Orbit couldn't update itself in the folder it runs from, so nothing was changed. Restart your agent and try the update once more. If that doesn't help, download the new release, unpack it into a new folder, and point your agent at the Orbit in it.";
/// On a test (rc) release, "newest" is usually the older stable one, so this
/// refusal is the normal answer there. A later test release can be installed
/// by its name.
pub const NEWEST_IS_OLDER: &str = "The newest release Orbit found is older than the version installed, so nothing was changed. That is expected on a test release until the next stable release is out. To install a later test release, ask for it by its name (vX.Y.Z-rc.N), newer than the version running now.";
/// A chosen release newer than the running one but not newer than what is
/// installed on disk: the answer is to restart the session, never a signing
/// link. The same version is never reinstalled over the rollback copy.
pub const TAG_NOT_NEWER_INSTALLED: &str = "This computer already has that version or a newer one installed, and this session is still running an older Orbit, so nothing was changed. Restart your agent's session (reconnect Orbit in your app) to load the installed version. Don't ask again for this version before that.";

impl UpdateRequest {
    /// Read the two inputs every surface takes. A tag that is not a release
    /// name is refused here, before any script runs.
    pub fn from_inputs(tag: Option<&str>, rollback: bool) -> Result<Self, UpdateRefusal> {
        match (tag, rollback) {
            (Some(_), true) => Err(UpdateRefusal {
                code: "conflicting_request",
                message: BOTH_ASKED.into(),
            }),
            (Some(tag), false) => {
                ReleaseTag::parse(tag)
                    .map(Self::Tag)
                    .ok_or_else(|| UpdateRefusal {
                        code: "invalid_release_name",
                        message: NOT_A_RELEASE.into(),
                    })
            }
            (None, true) => Ok(Self::Rollback),
            (None, false) => Ok(Self::Latest),
        }
    }

    /// The updater's arguments for this request from this caller, or the
    /// refusal. "Newest" is floored at the running version for every caller.
    /// A named version newer than the running one is allowed to the agent with
    /// the same floor; anything else from the agent needs the owner's yes
    /// ([`Self::needs_owner_yes`]).
    pub fn script_args(&self, caller: Caller) -> Result<Vec<String>, UpdateRefusal> {
        match (caller, self) {
            (_, Self::Latest) => Ok(floor_args()),
            (Caller::Agent, Self::Tag(tag)) if !self.needs_owner_yes() => {
                let mut args = vec!["--tag".into(), tag.to_string()];
                args.extend(floor_args());
                Ok(args)
            }
            (Caller::Agent, Self::Tag(_) | Self::Rollback) => Err(UpdateRefusal {
                code: "owner_step_required",
                message: OWNER_STEP.into(),
            }),
            (Caller::Owner, Self::Tag(tag)) => Ok(vec!["--tag".into(), tag.to_string()]),
            (Caller::Owner, Self::Rollback) => Ok(vec!["--rollback".into()]),
        }
    }
}

impl UpdateRequest {
    /// Going back, or installing the running version again: the agent runs it
    /// only on the owner's signature.
    pub fn needs_owner_yes(&self) -> bool {
        match self {
            Self::Latest => false,
            Self::Tag(tag) => tag.0 <= ReleaseVersion::running(),
            Self::Rollback => true,
        }
    }

    /// What the owner is asked about, bound into the chat confirmation: the
    /// request and the version running when it was asked.
    pub fn owner_yes_binding(&self) -> serde_json::Value {
        serde_json::json!({
            "requested": self.label(),
            "running": ReleaseVersion::running().to_string(),
        })
    }

    /// The plain sentence the signed message opens with.
    pub fn owner_question(&self) -> String {
        let running = ReleaseVersion::running();
        match self {
            Self::Tag(tag) if tag.0 == running => format!(
                "Orbit will install version {running} again, the version it runs now. Signing this lets it go ahead."
            ),
            Self::Tag(tag) => format!(
                "Orbit will go back from version {running} to the earlier version {}. Signing this lets it go ahead.",
                tag.0
            ),
            _ => format!(
                "Orbit will go back from version {running} to the version it ran before its last update. Signing this lets it go ahead."
            ),
        }
    }

    fn label(&self) -> String {
        match self {
            Self::Latest => "latest".into(),
            Self::Tag(tag) => tag.to_string(),
            Self::Rollback => "rollback".into(),
        }
    }
}

fn floor_args() -> Vec<String> {
    vec!["--floor".into(), ReleaseVersion::running().to_string()]
}

/// Check updater arguments from any surface (the CLI passes its argv here
/// verbatim) and rebuild them from parsed values. Refuses anything that is
/// not one of the updater's own flags with a valid value. A request for the
/// newest release always carries the floor.
pub fn checked_script_args(args: &[String]) -> Result<Vec<String>, String> {
    let mut out = Vec::with_capacity(args.len());
    let mut it = args.iter();
    let (mut tag, mut rollback) = (false, false);
    let mut seen: Vec<&str> = Vec::new();
    while let Some(flag) = it.next() {
        // M6: one value per option. The script would act on a later one than a check read, so a
        // repeated option is refused and nothing runs.
        if seen.contains(&flag.as_str()) {
            return Err(format!(
                "{flag} was given more than once. Give each option once. Nothing was changed."
            ));
        }
        seen.push(flag.as_str());
        match flag.as_str() {
            "--newer-than-installed" => out.push(NEWER_THAN_INSTALLED.into()),
            "--tag" => {
                let tag_value = it
                    .next()
                    .and_then(|v| ReleaseTag::parse(v))
                    .ok_or_else(|| NOT_A_RELEASE.to_string())?;
                tag = true;
                out.extend(["--tag".to_string(), tag_value.to_string()]);
            }
            "--floor" => {
                let floor = it
                    .next()
                    .and_then(|v| ReleaseVersion::parse(v))
                    .ok_or_else(|| "--floor needs a version such as 0.1.3".to_string())?;
                out.extend(["--floor".to_string(), floor.to_string()]);
            }
            "--triple" => {
                let triple = it
                    .next()
                    .and_then(|v| PUBLISHED_TRIPLES.iter().find(|t| **t == v.as_str()))
                    .ok_or_else(|| {
                        format!(
                            "--triple must be one of the published triples: {}",
                            PUBLISHED_TRIPLES.join(", ")
                        )
                    })?;
                out.extend(["--triple".to_string(), (*triple).to_string()]);
            }
            "--rollback" => {
                rollback = true;
                out.push("--rollback".into());
            }
            _ => {
                return Err("unknown self-update option (use --tag vX.Y.Z or --rollback)".into());
            }
        }
    }
    if tag && rollback {
        return Err(BOTH_ASKED.into());
    }
    if !tag && !rollback && !out.iter().any(|a| a == "--floor") {
        out.extend(floor_args());
    }
    Ok(out)
}

/// M6: the updater option that refuses (exit 3) a chosen release not newer than the installed
/// binary, compared by version. The unattended shell adds it to every `--tag` run.
pub const NEWER_THAN_INSTALLED: &str = "--newer-than-installed";

/// M6: whether the shell's `self-update` arguments may go back to an older Orbit: `--rollback`, a
/// `--tag` not newer than `running`, or a `--floor` below it. Moving to a newer release is not.
pub fn goes_back_from(args: &[String], running: ReleaseVersion) -> bool {
    let value = |flag: &str| {
        args.iter()
            .position(|a| a == flag)
            .and_then(|i| args.get(i + 1))
    };
    args.iter().any(|a| a == "--rollback")
        || value("--tag")
            .and_then(|t| ReleaseTag::parse(t))
            .is_some_and(|t| t.0 <= running)
        || value("--floor")
            .and_then(|f| ReleaseVersion::parse(f))
            .is_some_and(|f| f < running)
}

/// M6: the updater's arguments for `orbit-mcp self-update` from a shell, from ONE parse
/// ([`checked_script_args`], which refuses a repeated option) that both the check and the run
/// use. Without a person at the terminal, going back ([`goes_back_from`]) is refused with
/// `refusal`, and a `--tag` run always carries `--floor <running>` and
/// [`NEWER_THAN_INSTALLED`], as the agent's does. `Err`: nothing runs (exit 2).
pub fn shell_script_args(
    args: &[String],
    attended: bool,
    running: ReleaseVersion,
    refusal: &str,
) -> Result<Vec<String>, String> {
    let mut out = checked_script_args(args)?;
    if attended {
        return Ok(out);
    }
    if goes_back_from(&out, running) {
        return Err(refusal.to_string());
    }
    if out.iter().any(|a| a == "--tag") {
        if !out.iter().any(|a| a == "--floor") {
            out.extend(["--floor".to_string(), running.to_string()]);
        }
        if !out.iter().any(|a| a == NEWER_THAN_INSTALLED) {
            out.push(NEWER_THAN_INSTALLED.into());
        }
    }
    Ok(out)
}

/// One update at a time within this process, held for the whole run; a
/// second request is refused rather than queued. Across processes (several
/// MCP servers, the owner page, the CLI) the script's own lock decides
/// (`.update.lock` in the install dir, exit 4).
pub static UPDATE_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// What looks like an Orbit fault after an upgrade but isn't. Returned with a
/// finished update; the same list is in the upgrade guide.
pub const EXPECTED_AFTER_UPDATE: &[&str] = &[
    "The app still lists the old tools or an old tool count: it keeps its tool list until it restarts. Restart or refresh the app.",
    "health_check says an older Orbit acts and this one only watches: an app opened before the update still runs the older Orbit. Close or restart that app; this one takes over within the minute. When both run the same version, that is normal: one app acts and the other watches.",
    "health_check suggests compacting the history database: normal once old history has been thinned. It is optional; run `orbit-mcp repair-database --compact` while Orbit is not running.",
    "verify_setup is not ready only because a wait-between-actions setting is missing on a network: a gap in that Safe's setup from before, not new. The next permissions update fixes it.",
    "A small swap or repay quote or simulation fails for lack of balance: the Safe's idle balance is too low; no limit is refusing it. Name the balance; do not call it a refusal.",
    "The watchdog has no total-loss limit: that is the owner's choice, not a fault.",
    "health_check shows a stale heartbeat, or feeds marked stale because their data is older than two polls, in the first minutes after the update (a feed is never called fresh on data that old): the new Orbit is still starting its background work. It settles by itself; an action fetches fresh market data first, so nothing is sent on old data. Check again later.",
    "After updating, restart the watchdog so it runs the new version: it keeps running, and protecting, through the update. health_check says when the running watchdog is from an older Orbit; restart it with restart_watchdog, passing get_watchdog_settings' restart.call_args exactly as given.",
    "A call refused with identity_shape_removed: it named the Safe in an older form, which 0.1.5 no longer takes. Call again with the refusal's use_instead, which is the whole call in the current form. The separate chat confirmations for Gas Top Up, Token Transfers and perp markets are gone too: the owner's signature on the batch approves saved values.",
    "An add-network step refused with add_chain_revision_outdated: the reference is from 0.1.2. Read get_add_chain_context again and confirm with the owner.",
    "Tool answers arrive as compact JSON, and get_onboarding_status on a finished setup leaves out the finished setup steps; everything that can still change is there. Pass detail: true for every stage.",
    "An owner is asked once more to approve Orbit's proposal key for a Safe: Safe moved its queue to a new service and didn't carry that Safe's approval over. It's the same single approval as before, not a new setup step.",
    "From 19 January 2027, a proposal-key signing link made before the update no longer works: ask the agent for a new one.",
];

/// How the agent treats one of [`EXPECTED_AFTER_UPDATE`].
pub const EXPECTED_AFTER_UPDATE_RULE: &str = "These are expected after an upgrade, not bugs. When a refusal or failure is one of them, tell the owner which one in one line, and do not report it as an Orbit problem.";

pub const ALREADY_RUNNING: &str = "An update is already running. Try again when it has finished.";

/// Who started an update attempt, as the audit row names it. The agent's
/// MCP tool and the `orbit-mcp self-update` command are both `agent` (the
/// agent may have a shell); `surface` tells them apart.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Initiator {
    AgentMcp,
    AgentCli,
    OwnerPage,
    /// Run through the agent's MCP tool on a verified signature from a wallet
    /// that controls the Safe (`tools::owner_chat_steps`).
    OwnerSignature,
}

impl Initiator {
    fn by(self) -> &'static str {
        match self {
            Self::AgentMcp | Self::AgentCli => "agent",
            Self::OwnerPage => "owner_page",
            Self::OwnerSignature => "owner_signature",
        }
    }
    fn surface(self) -> &'static str {
        match self {
            Self::AgentMcp | Self::OwnerSignature => "mcp",
            Self::AgentCli => "cli",
            Self::OwnerPage => "owner_page",
        }
    }
}

/// What was asked for, as the audit row names it: the release name rebuilt
/// from its numbers, "latest", "rollback", or "not a release name" (the raw
/// input is never written).
pub fn requested_label(tag: Option<&str>, rollback: bool) -> String {
    match (tag, rollback) {
        (Some(t), _) => {
            ReleaseTag::parse(t).map_or_else(|| "not a release name".to_string(), |t| t.to_string())
        }
        (None, true) => "rollback".into(),
        (None, false) => "latest".into(),
    }
}

/// The same label from updater arguments (the CLI's argv).
pub fn requested_label_from_args(args: &[String]) -> String {
    let tag = args
        .iter()
        .position(|a| a == "--tag")
        .map(|i| args.get(i + 1).map_or("", String::as_str));
    requested_label(tag, args.iter().any(|a| a == "--rollback"))
}

/// How an update attempt ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AttemptOutcome {
    /// Written before the run: a successful update restarts the services,
    /// which may end this process before the outcome row.
    Started,
    Installed,
    Refused(&'static str),
    Failed,
}

impl AttemptOutcome {
    /// From the updater run itself.
    pub fn of_run(run: &std::io::Result<std::process::ExitStatus>) -> Self {
        match run {
            Ok(status) if status.success() => Self::Installed,
            Ok(status) if status.code() == Some(DOWNGRADE_EXIT) => {
                Self::Refused("owner_step_required")
            }
            Ok(status) if status.code() == Some(LOCKED_EXIT) => Self::Refused("update_running"),
            Ok(status) if status.code() == Some(HOMEBREW_EXIT) => {
                Self::Refused("managed_by_homebrew")
            }
            Ok(status) if status.code() == Some(NOT_IN_PLACE_EXIT) => {
                Self::Refused("cant_update_in_place")
            }
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => Self::Refused("update_running"),
            Err(e) if e.kind() == std::io::ErrorKind::Unsupported => {
                Self::Refused("cant_update_in_place")
            }
            Err(e) if e.kind() == std::io::ErrorKind::InvalidInput => {
                Self::Refused("invalid_release_name")
            }
            _ => Self::Failed,
        }
    }
}

/// The audit row's params: who, from where, what was asked, and how it ended.
pub fn audit_params(
    initiator: Initiator,
    requested: &str,
    outcome: &AttemptOutcome,
) -> serde_json::Value {
    let (label, code) = match outcome {
        AttemptOutcome::Started => ("started", None),
        AttemptOutcome::Installed => ("installed", None),
        AttemptOutcome::Refused(code) => ("refused", Some(*code)),
        AttemptOutcome::Failed => ("failed", None),
    };
    serde_json::json!({
        "by": initiator.by(),
        "surface": initiator.surface(),
        "requested": requested,
        "outcome": label,
        "code": code,
    })
}

/// One audit row per update attempt, through the same audit log as every other
/// decision. The read-only build has no audit log; its CLI says so.
#[cfg(feature = "write")]
pub fn audit_attempt(
    audit: &crate::safety::AuditLog,
    initiator: Initiator,
    requested: &str,
    outcome: &AttemptOutcome,
) {
    use crate::safety::audit_log::AuditOutcome;
    let (kind, error) = match outcome {
        AttemptOutcome::Started => (AuditOutcome::UpdateStarted, None),
        AttemptOutcome::Installed => (AuditOutcome::Executed, None),
        AttemptOutcome::Refused(code) => (AuditOutcome::Refused, Some(*code)),
        AttemptOutcome::Failed => (AuditOutcome::Errored, Some("update_failed")),
    };
    audit.record(
        "self_update",
        "",
        "local",
        kind,
        &audit_params(initiator, requested, outcome).to_string(),
        None,
        None,
        None,
        error,
    );
}

#[cfg(test)]
#[path = "update_policy_tests.rs"]
mod tests;
