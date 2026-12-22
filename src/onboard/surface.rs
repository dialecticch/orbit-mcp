//! First question of onboarding: owner-page wizard or this chat. The machine records the
//! choice so `get_onboarding_status` can refuse to ask for a Safe address until it exists.

use serde::{Deserialize, Serialize};

/// Where the human wants to run setup.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Surface {
    /// Owner-page wizard (recommended).
    Wizard,
    /// Continue in the agent conversation.
    Chat,
}

impl Surface {
    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "wizard" | "ui" | "owner_page" | "owner-page" => Some(Self::Wizard),
            "chat" | "conversation" | "agent" => Some(Self::Chat),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Wizard => "wizard",
            Self::Chat => "chat",
        }
    }
}

/// `<state_dir>/onboarding-surface.json`
pub fn path(state_dir: &std::path::Path) -> std::path::PathBuf {
    state_dir.join("onboarding-surface.json")
}

pub fn requested(state_dir: &std::path::Path) -> Option<Surface> {
    let raw = std::fs::read_to_string(path(state_dir)).ok()?;
    let v: serde_json::Value = serde_json::from_str(&raw).ok()?;
    v.get("surface")
        .and_then(|s| s.as_str())
        .and_then(Surface::parse)
}

pub fn load(state_dir: &std::path::Path) -> Option<Surface> {
    requested(state_dir)
}

pub fn record(state_dir: &std::path::Path, surface: Surface) -> std::io::Result<()> {
    let access = super::access::decision(state_dir);
    let body = serde_json::json!({
        "surface": surface.as_str(),
        "access": access,
        "recorded_unix": std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs() as i64)
            .unwrap_or(0),
    });
    std::fs::create_dir_all(state_dir)?;
    crate::perms::write_private(&path(state_dir), &serde_json::to_vec_pretty(&body)?)
}

/// Explicit initial chain, shared by wizard and chat. No endpoint is inferred.
pub fn load_chain(state_dir: &std::path::Path) -> Option<String> {
    let raw = std::fs::read_to_string(state_dir.join("onboarding-chain.json")).ok()?;
    let v: serde_json::Value = serde_json::from_str(&raw).ok()?;
    v.get("chain").and_then(|v| v.as_str()).map(str::to_owned)
}

pub fn record_chain(state_dir: &std::path::Path, chain: &str) -> std::io::Result<()> {
    std::fs::create_dir_all(state_dir)?;
    std::fs::write(
        state_dir.join("onboarding-chain.json"),
        serde_json::to_vec_pretty(&serde_json::json!({ "chain": chain }))?,
    )
}

pub fn choose_chain_next() -> String {
    // One billed starting network: explain once, ask nothing, record it.
    if let Some((key, once)) = only_initial_network() {
        return format!(
            "{once} Record chain={key} with record_onboarding_surface using the selected surface; recording a chain spends nothing and deploys nothing."
        );
    }
    let choices = crate::kit_chain::network_capabilities()
        .iter()
        .filter(|n| {
            n["new_setup_available"] == true
                && n["quick_setup"] == true
                && n["initial_setup_available"] == true
        })
        .filter_map(|n| n["chain"].as_str())
        .map(offered_name)
        .collect::<Vec<_>>()
        .join(", ");
    format!(
        "Choose your initial network: {choices}. Record the choice with record_onboarding_surface using the selected surface and chain. Add other chains later in Manage."
    )
}

/// The one network a first setup can start on, with what the owner is told once. `None` when there
/// is a choice to make.
pub fn only_initial_network() -> Option<(String, String)> {
    let offered: Vec<serde_json::Value> = crate::kit_chain::network_capabilities()
        .into_iter()
        .filter(|n| n["new_setup_available"] == true && n["quick_setup"] == true)
        .collect();
    let (initial, later): (Vec<_>, Vec<_>) = offered
        .iter()
        .filter_map(|n| Some((n["chain"].as_str()?, n["initial_setup_available"] == true)))
        .partition(|(_, first)| *first);
    let [(key, _)] = initial.as_slice() else {
        return None;
    };
    if later.is_empty() {
        return None;
    }
    let later: Vec<String> = later.iter().map(|(chain, _)| offered_name(chain)).collect();
    Some((
        (*key).to_owned(),
        format!(
            "Initial setup runs on {}; {} can be added from Manage after onboarding. Tell the user this once and do not ask which network.",
            offered_name(key),
            later.join(" and ")
        ),
    ))
}

fn offered_name(chain: &str) -> String {
    match chain {
        "mainnet" => "Ethereum (mainnet)".to_owned(),
        chain => crate::kit_chain::display_name(chain),
    }
}

pub fn existing_chain_next(chain: &str) -> String {
    if let Err(reason) = crate::kit_chain::new_setup_availability(chain) {
        return reason;
    }
    if crate::kit_chain::new_safe_support(chain).is_ok() {
        return crate::kit_chain::explicit_setup_next(chain);
    }
    not_available_yet_next(chain)
}

/// A network Orbit knows but can't create a Safe on. No existing Safe is offered either: a new
/// user couldn't finish that way.
fn not_available_yet_next(chain: &str) -> String {
    format!(
        "Setup isn't available on {} yet: Orbit can't create a Safe there, and it can't use one the user already has. Tell the user that, and offer a network whose quick_setup is true in get_onboarding_status.networks.",
        crate::kit_chain::display_name(chain)
    )
}

/// The block `get_onboarding_status` publishes until a choice exists.
pub fn ask_first_json(state_dir: &std::path::Path) -> serde_json::Value {
    let access = super::access::decision(state_dir);
    // The read-only build offers no wizard it cannot run.
    #[cfg(not(feature = "write"))]
    return serde_json::json!({
        "id": "surface",
        "question": "Setup continues here in chat; this build has no setup wizard.",
        "choices": ["chat"],
        "access": access,
        "record_with": "record_onboarding_surface",
        "do_not_ask_for": "a Safe address — record the surface first",
    });
    #[cfg(feature = "write")]
    serde_json::json!({
        "id": "surface",
        "question": "Choose the owner-page wizard in your own browser or continue in chat.",
        "choices": ["wizard", "chat"],
        "warning": "On a remote host or VM, the browser link may need a private connection. If it does not open, continue in chat; progress is saved.",
        "access": access,
        "record_with": "record_onboarding_surface",
        "do_not_ask_for": "a Safe address — choose the surface first",
    })
}

pub fn blank_slate_next(_state_dir: &std::path::Path) -> &'static str {
    #[cfg(not(feature = "write"))]
    return "This build has no setup wizard, so do not ask the user to choose: call record_onboarding_surface with surface=chat and follow its next. Do not ask for a Safe address before this.";
    #[cfg(feature = "write")]
    "Ask once: wizard in your own browser or chat (record_onboarding_surface: wizard | chat). A remote host or VM may need a private connection; if the link does not open, continue in chat with saved progress. Do not ask for environment proof or a Safe address before this choice."
}

pub fn wizard_next_for(_state_dir: &std::path::Path) -> String {
    wizard_next().into()
}

/// After the wizard is chosen, the agent opens the page with an MCP call (the bearer link
/// never passes through chat), tells the user, then stops and waits. Nothing here asks the
/// user for a terminal.
pub fn wizard_next() -> &'static str {
    // The read-only build has neither the tool nor the wizard's write steps; it says so and
    // goes on in chat.
    #[cfg(not(feature = "write"))]
    {
        "This Orbit is the read-only build, so the setup wizard is not available here. Tell the user plainly that setup continues in chat, then call record_onboarding_surface with surface=chat and follow its next."
    }
    #[cfg(feature = "write")]
    {
        "Call open_owner_wizard: it opens the setup page in a browser on the computer where Orbit runs (the user may not be at that computer; its tell_the_user offers chat first); the link never passes through chat. Tell the user what its tell_the_user says, then stop and wait: the owner finishes setup in the wizard, which asks for the network connection, the owner wallets and the recovery backup itself, so do not create keys or ask for any of those in chat. When the user says setup is done, call get_onboarding_status and follow completion.next. If the page cannot open here, follow the answer's next; if host policy denies opening it, report that specific denial and offer chat. If open_owner_wizard is not among your tools (an HTTP-hosted chat), do not name it. If this chat runs inside the user's Orbit page, tell them: \"On this page, open Settings, then Setup, and follow the steps there; tell me when it's done.\" Then stop and wait the same way. Otherwise tell them the setup page can't be opened from here, call record_onboarding_surface with surface=chat, and continue in chat."
    }
}

/// The read-only build's `record_onboarding_surface`
/// description. It has no setup wizard, so the tool does not ask for a choice.
#[cfg(not(feature = "write"))]
pub const READ_ONLY_SURFACE_DESCRIPTION: &str = "LOCAL-STATE WRITE. This read-only build has no setup wizard: record surface=chat and continue in chat; do not ask the user to choose. Do not ask environment or browser-proof questions. Preserve authentication, signing and spend consent. Then follow `next`. Offer only networks whose quick_setup is true in get_onboarding_status.networks.";

/// The `init` epilogue's surface line, by build. The read-only
/// build has no setup wizard, so it does not offer one.
pub fn init_surface_line() -> &'static str {
    #[cfg(feature = "write")]
    {
        "Choose browser wizard or chat once. A remote or VM link may need a private connection; if it does not open, continue in chat with saved progress."
    }
    #[cfg(not(feature = "write"))]
    {
        "Setup continues in chat; this build has no setup wizard."
    }
}

/// What `open_owner_wizard` answers. The link is never in it.
pub fn wizard_open_answer(opened: Result<(), String>) -> serde_json::Value {
    match opened {
        Ok(()) => serde_json::json!({
            "opened": true,
            "tell_the_user": "I've opened your Orbit setup page in the browser on the computer where Orbit runs. If you can't see it, tell me and we'll continue here in chat. Otherwise finish setup there; I'll wait here. Tell me when it's done.",
            "next": "Relay tell_the_user, then stop and wait while the owner finishes setup in the wizard; if they say they cannot see it, call record_onboarding_surface with surface=chat and continue in chat. Do not create keys or ask for the network connection, owner wallets or recovery backup in chat. When the user says setup is done, call get_onboarding_status and follow completion.next.",
        }),
        Err(why) => serde_json::json!({
            "opened": false,
            "why": why,
            "tell_the_user": "I can't open your setup page from here. We can continue here in chat, or you can open it later from a browser on the computer where Orbit runs; your progress is saved either way.",
            "next": "Relay tell_the_user. If the user agrees, call record_onboarding_surface with surface=chat and follow its next. Never ask the user to copy a link or run a command.",
        }),
    }
}

/// Mandate proposals follow the recorded surface. The chat signing pack
/// retains the owner signature and decoded-document review gates.
pub fn mandate_signing_next(surface: Option<Surface>, proposal_id: &str) -> String {
    match surface {
        Some(Surface::Wizard) => format!(
            "Call present_mandate_for_signing and paste its signing_link in chat, complete (it works on any device); the owner can instead review and sign on the setup page if they are at the computer where Orbit runs. {}",
            mandate_decline_next(proposal_id)
        ),
        _ => format!(
            "Call present_mandate_for_signing with proposal_id={proposal_id}. Show the decoded terms and exact EIP-191 message in full, then paste its signing_link in chat, complete including everything after the #, as plain text, for the owner to sign with their own wallet. Then submit_mandate_signature with the presentation_id and owner's signature. The owner console is optional. {}",
            mandate_decline_next(proposal_id)
        ),
    }
}

/// How the owner says no from chat, beside every signing `next`.
pub fn mandate_decline_next(proposal_id: &str) -> String {
    format!(
        "If the owner says no, call present_mandate_for_signing with proposal_id={proposal_id} and decline=true: the proposal is declined as on the owner page, nothing is signed and the active rules stay."
    )
}

/// No real Safe and no quick-setup receipt yet — the first question is the
/// surface, not a Safe address.
pub fn is_blank_slate(
    machines: &std::collections::BTreeMap<String, crate::settings::MachineConfig>,
    store: &crate::onboard::quick_setup::Store,
    chains: impl IntoIterator<Item = impl AsRef<str>>,
) -> bool {
    if machines
        .values()
        .any(|m| m.safe != alloy::primitives::Address::ZERO)
    {
        return false;
    }
    for chain in chains {
        for state in crate::onboard::quick_setup::QuickSetupState::ORDER {
            if store.get(chain.as_ref(), state).ok().flatten().is_some() {
                return false;
            }
        }
    }
    true
}

/// Packages installed or the owner batch proposed/executed: not a first-run
/// blank slate. Corridor-only marks `mandate_drafted` / `mandate_signed` Done
/// without a document — that is not started work.
pub fn status_has_started_work(body: &serde_json::Value) -> bool {
    const STARTED: &[&str] = &["packages_ready", "batch_proposed", "batch_executed"];
    body.get("stages")
        .and_then(|s| s.as_array())
        .into_iter()
        .flatten()
        .any(|s| {
            let stage = s.get("stage").and_then(|v| v.as_str()).unwrap_or("");
            let state = s.get("state").and_then(|v| v.as_str()).unwrap_or("");
            state == "done" && STARTED.contains(&stage)
        })
}

#[cfg(test)]
mod tests {
    /// A new user can't finish with a Safe they already have, so nothing they or their agent read
    /// on the way in offers one.
    #[test]
    fn no_text_for_a_new_user_offers_an_existing_safe() {
        let mut texts = vec![
            super::choose_chain_next(),
            super::blank_slate_next(std::path::Path::new("/nonexistent")).to_owned(),
            super::not_available_yet_next("mainnet"),
            crate::kit_chain::not_available_yet_note("mainnet"),
            crate::onboard::linear::keystore_next().to_owned(),
            crate::onboard::linear::collect_inputs_next().to_owned(),
            crate::onboard::linear::CONTINUE_IN_CHAT.to_owned(),
            include_str!("../../skills/orbit-onboarding/SKILL.md").to_owned(),
        ];
        for network in crate::kit_chain::network_capabilities() {
            texts.push(network["note"].as_str().unwrap().to_owned());
            texts.push(super::existing_chain_next(
                network["chain"].as_str().unwrap(),
            ));
        }
        for text in texts {
            let lower = text.to_lowercase();
            for offer in [
                "connect an existing",
                "connecting an existing",
                "connect-existing",
                "new or existing safe",
                "configure_safe",
            ] {
                assert!(!lower.contains(offer), "{offer}: {text}");
            }
        }
        assert_eq!(
            crate::kit_chain::not_available_yet_note("mainnet"),
            "Setup isn't available on Ethereum yet. Choose another network, or ask your agent which ones you can add now."
        );
    }

    use super::*;

    #[test]
    fn chat_mandate_uses_reviewed_signing_pack_without_a_portal() {
        for surface in [Some(Surface::Chat), None] {
            let next = mandate_signing_next(surface, "gp_test");
            assert!(next.starts_with("Call present_mandate_for_signing"));
            assert!(next.contains("proposal_id=gp_test"));
            assert!(next.contains("decoded terms and exact EIP-191 message"));
            assert!(next.contains("submit_mandate_signature"));
            assert!(next.contains("signing_link"));
            assert!(!next.contains("owner-url"));
        }
        assert!(
            mandate_signing_next(Some(Surface::Wizard), "gp_test")
                .contains("paste its signing_link")
        );
        // Every surface names the chat path to decline.
        for surface in [Some(Surface::Wizard), Some(Surface::Chat), None] {
            let next = mandate_signing_next(surface, "gp_test");
            assert!(
                next.contains("proposal_id=gp_test and decline=true"),
                "{next}"
            );
        }
    }

    #[cfg(feature = "write")]
    #[test]
    fn ask_first_preserves_both_choices_without_claiming_browser_access() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(
            ask_first_json(dir.path())["choices"],
            serde_json::json!(["wizard", "chat"])
        );
        super::super::access::record(
            dir.path(),
            super::super::access::Evidence {
                owner_browser: super::super::access::BrowserAccess::Local,
                reason: "User confirmed their own browser on this host".into(),
                secure_file_download: false,
            },
        )
        .unwrap();
        let v = ask_first_json(dir.path());
        let q = v["question"].as_str().unwrap();
        assert!(q.contains("own browser"), "{q}");
        assert!(q.contains("wizard"), "{q}");
        assert!(q.contains("chat"), "{q}");
        assert!(
            !q.to_lowercase().contains("safe address"),
            "the question itself must not ask for a Safe: {q}"
        );
        assert!(
            v["do_not_ask_for"]
                .as_str()
                .unwrap()
                .to_lowercase()
                .contains("safe"),
            "{}",
            v["do_not_ask_for"]
        );
        let next = blank_slate_next(dir.path());
        assert!(next.contains("record_onboarding_surface"), "{next}");
        assert!(next.contains("own browser"), "{next}");
        // The wizard hand-over is an MCP call the agent makes, then it stops and waits;
        // nothing asks the user for a terminal.
        let w = wizard_next();
        // The read-only build has no such tool and no wizard; it says so and goes on in chat.
        #[cfg(not(feature = "write"))]
        {
            assert!(!w.contains("open_owner_wizard"), "{w}");
            assert!(w.contains("surface=chat"), "{w}");
        }
        // An agent without the tool (an HTTP-hosted chat) gets a plain
        // hand-over instead of a call it cannot make.
        #[cfg(feature = "write")]
        {
            assert!(w.contains("not among your tools"), "{w}");
            // Plain steps for an agent without the tool: the page's real path is Settings,
            // then its Setup (or Resume setup) button.
            assert!(w.contains("open Settings, then Setup"), "{w}");
            assert!(w.contains("open_owner_wizard"), "{w}");
            assert!(w.contains("stop and wait"), "{w}");
            assert!(w.contains("get_onboarding_status"), "{w}");
        }
        for technical in ["owner-url", "terminal", "orbit-mcp", "RPC"] {
            assert!(!w.contains(technical), "{technical}: {w}");
        }
        assert!(!w.contains("hand over the printed"), "{w}");
    }

    /// The answer to open_owner_wizard never carries the link, and
    /// tells the agent what to say and to stop and wait.
    #[test]
    fn the_wizard_open_answer_keeps_the_link_out_of_chat() {
        let opened = wizard_open_answer(Ok(()));
        assert_eq!(opened["opened"], true);
        let tell = opened["tell_the_user"].as_str().unwrap();
        assert!(tell.contains("opened"), "{tell}");
        assert!(opened["next"].as_str().unwrap().contains("stop and wait"));
        let failed = wizard_open_answer(Err("no display".into()));
        assert_eq!(failed["opened"], false);
        assert!(
            failed["next"]
                .as_str()
                .unwrap()
                .contains("record_onboarding_surface")
        );
        for v in [&opened, &failed] {
            let text = v.to_string();
            for secret in ["http", "token", "127.0.0.1", "localhost"] {
                assert!(!text.contains(secret), "{secret}: {text}");
            }
            let tell = v["tell_the_user"].as_str().unwrap();
            for technical in ["owner-url", "terminal", "orbit-mcp", "RPC", "_"] {
                assert!(!tell.contains(technical), "{technical}: {tell}");
            }
        }
    }

    /// The read-only build does not offer a wizard it
    /// cannot run; it goes straight to chat.
    #[cfg(not(feature = "write"))]
    #[test]
    fn the_read_only_build_offers_only_chat() {
        let dir = tempfile::tempdir().unwrap();
        let v = ask_first_json(dir.path());
        assert_eq!(v["choices"], serde_json::json!(["chat"]), "{v}");
        let next = blank_slate_next(dir.path());
        assert!(
            next.contains("surface=chat") && !next.contains("own browser"),
            "{next}"
        );
        let w = wizard_next();
        assert!(
            !w.contains("open_owner_wizard") && w.contains("surface=chat"),
            "{w}"
        );
        // The surface tool itself does not ask "wizard or chat".
        let d = crate::tools::Service::tool_descriptor("record_onboarding_surface")
            .and_then(|t| t.description)
            .expect("the tool is in the read-only build");
        assert!(!d.contains("wizard or chat") && d.contains("chat"), "{d}");
    }

    /// `init` offers the wizard only in the write build.
    #[test]
    fn init_offers_the_wizard_only_where_it_exists() {
        let line = init_surface_line();
        assert_eq!(
            line.contains("wizard or chat"),
            cfg!(feature = "write"),
            "{line}"
        );
        assert!(line.contains("chat"), "{line}");
    }

    #[test]
    fn aliases_parse() {
        assert_eq!(Surface::parse("wizard"), Some(Surface::Wizard));
        assert_eq!(Surface::parse("UI"), Some(Surface::Wizard));
        assert_eq!(Surface::parse("chat"), Some(Surface::Chat));
        assert_eq!(Surface::parse("nope"), None);
    }

    #[test]
    fn round_trip_on_disk() {
        let dir = tempfile::tempdir().unwrap();
        assert!(load(dir.path()).is_none());
        super::super::access::record(
            dir.path(),
            super::super::access::Evidence {
                owner_browser: super::super::access::BrowserAccess::Local,
                reason: "User confirmed local browser".into(),
                secure_file_download: false,
            },
        )
        .unwrap();
        record(dir.path(), Surface::Wizard).unwrap();
        assert_eq!(load(dir.path()), Some(Surface::Wizard));
    }

    #[test]
    fn blank_slate_is_before_a_safe_or_a_receipt() {
        let store = crate::onboard::quick_setup::Store::new(tempfile::tempdir().unwrap().path());
        let empty: std::collections::BTreeMap<String, crate::settings::MachineConfig> =
            Default::default();
        assert!(is_blank_slate(&empty, &store, ["base"]));
    }

    #[test]
    fn packages_mean_work_has_started_but_a_skipped_mandate_does_not() {
        assert!(!status_has_started_work(&serde_json::json!({
            "stages": [{"stage": "identity_ok", "state": "pending"}]
        })));
        assert!(status_has_started_work(&serde_json::json!({
            "stages": [
                {"stage": "identity_ok", "state": "pending"},
                {"stage": "packages_ready", "state": "done"}
            ]
        })));
        assert!(
            !status_has_started_work(&serde_json::json!({
                "stages": [{"stage": "mandate_drafted", "state": "done"}]
            })),
            "corridor-only marks mandate stages Done without a document"
        );
    }
}
