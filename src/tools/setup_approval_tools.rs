//! One owner signature for the spending plan and the limits, from
//! chat and from the owner page.
//!
//! The first call stages one question (`chat_confirm::Step::SetupApproval`,
//! one nonce, one hour) about exactly the spending plan waiting for approval
//! and the limits that go with it, and answers with the combined text
//! (`onboard::setup_approval`) and every limits row in plain words.
//!
//! The combined path only ever carries limits that keep the rules
//! the owner already signed (a carry-over adding Safes, its rules compared
//! byte for byte with the active limits, the Safe list aside), or, with no
//! limits signed yet, the first limits this approval itself drafted from the
//! setup answers, shown in full. Any other waiting proposal is signed on its
//! own (`combined_not_available`). The signed text says which it is.
//!
//! Before the first Safe exists, the combined approval is
//! answered on the owner page only; chat may present it and points there.
//!
//! The second call verifies the owner's signature over that exact text,
//! rebuilt from the staged records, for every Safe (configured: its pinned
//! owners; not created yet: its recorded seed, which must equal an existing
//! Safe's on-chain wallets, and the live factory), from one wallet Orbit
//! doesn't keep here, then checks the plan half. Activation verifies again,
//! uses the question up only then, and writes the limits; then
//! the plan. If the plan half fails after the limits were written, the
//! limits stay (they only govern) and the answer says to sign the plan alone.
//!
//! The two separate signatures keep working unchanged.

use super::Service;
use super::owner_chat_steps::refusal;
use crate::chat_confirm::{self, Refused, Step};
use crate::onboard::funding_plan as fp;
use crate::onboard::setup_approval as sa;
use crate::safety::audit_log::AuditOutcome;
use alloy::primitives::{Address, keccak256};
use rmcp::ErrorData as McpError;
use serde_json::{Value, json};

/// No limits were ever activated on this Orbit: no limits document or record on disk
/// ([`crate::policy::ever_governed::never_governed`]) and no activated limits in the proposal
/// journal. Unreadable counts as activated (fail closed).
pub(crate) fn never_governed(ctx: &crate::pipeline::PipelineCtx) -> bool {
    crate::policy::ever_governed::never_governed(&ctx.mandates)
        && ctx.indexer.lock().ok().is_some_and(|i| {
            i.activated_proposal_bodies(crate::policy::g1_runtime::GLOBAL_PROPOSAL_KEY)
                .is_ok_and(|b| b.is_empty())
        })
}

const SIGNATURE_UNREADABLE: Refused = Refused {
    code: "owner_signature_unreadable",
    message: "That signature couldn't be read. Nothing was changed. Ask the owner to copy the whole signature again.",
};
const PLAN_CHANGED: Refused = Refused {
    code: "confirmation_changed",
    message: "The spending plan changed or ran out of time since you were asked, so nothing was changed. Ask again for a fresh approval.",
};

/// The owner's words once both halves are done.
pub const APPROVED: &str = "Your spending plan is approved and your limits are active.";

/// Where the approval was asked or answered.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Surface {
    Chat,
    OwnerPage,
}

impl Surface {
    fn label(self) -> &'static str {
        match self {
            Self::Chat => "mcp",
            Self::OwnerPage => "owner_page",
        }
    }

    fn asker(self) -> &'static str {
        match self {
            Self::Chat => "agent",
            Self::OwnerPage => "owner",
        }
    }
}

/// The two separate steps that fit the state now: the plan
/// first (on the page before the first Safe exists), the limits once the
/// new Safe exists, as setup asks for them.
fn two_signatures_next(first_setup: bool) -> &'static str {
    if first_setup {
        "Use the two separate steps: the owner approves the spending plan on their owner page (open_owner_wizard), and signs the limits once their Safe exists, when setup asks for them."
    } else {
        "Use the two separate steps: present_funding_plan_for_signing for the spending plan now, then the limits once the new Safe exists (run_quick_setup drafts them, or propose_global_mandate with carry_over: true), signed with present_mandate_for_signing."
    }
}

/// Who signs, as the answer and the owner page say it; a Safe not created yet is mentioned only
/// when the message names one.
const WHO_SIGNS: &str = "One wallet that controls every Safe in the message signs. Your agent's own wallet never counts.";
const WHO_SIGNS_WITH_NEW: &str = "One wallet that controls every Safe in the message signs, including a Safe not created yet. Your agent's own wallet never counts.";

/// What the agent does after presenting.
const SHOW_THEN_LINK: &str = "Show the owner the spending plan, limits_change, every row of `mandate` and each `connections.shown` line word for word before anything else. Then relay tell_the_user with signing_link complete, and wait. Only when the owner pastes a signature back, call submit_setup_approval_signature with confirm set to this reference and signature set to what they pasted (signer_address only for a contract wallet). If they say no, do nothing: nothing was changed.";
const SHOW_THEN_PAGE: &str = "Show the owner the spending plan, limits_change, every row of `mandate` and each `connections.shown` line word for word. Before their first Safe exists this is approved on their owner page, not from chat: call open_owner_wizard and relay its tell_the_user. If it couldn't open the page, tell the owner to open their owner page in a browser on the computer where Orbit runs. Never ask for or send a link. Nothing was changed.";

/// One answer at a time per install. Two submits of the same
/// question run one after the other; the second gets the first's answer
/// (never a false "plan not approved" for a plan the first approved).
/// Kept with the surface that gave it and whether it was first
/// setup ([`Kept`]), so a first-setup answer given on the owner page is never
/// handed back to chat, where first setup is refused; any other repeat gets
/// the kept answer on either surface.
type Answered = std::collections::HashMap<(String, alloy::primitives::B256), Kept>;

/// One kept answer.
#[derive(Clone)]
struct Kept {
    answer: Value,
    surface: Surface,
    first_setup: bool,
}

/// Whether a kept answer may be given back on `surface`. Only
/// chat asking again for a first-setup answer is refused: before the first
/// Safe exists, chat can't answer it.
fn kept_answer_for(kept: &Kept, surface: Surface) -> Result<Value, &'static str> {
    // The refusal code, from the one refusal it stands for.
    if surface == Surface::Chat && kept.surface == Surface::OwnerPage && kept.first_setup {
        return Err(sa::OWNER_PAGE_NEEDED.code);
    }
    Ok(kept.answer.clone())
}

fn submit_lock(state: &std::path::Path) -> std::sync::Arc<tokio::sync::Mutex<Answered>> {
    static LOCKS: std::sync::LazyLock<
        std::sync::Mutex<
            std::collections::HashMap<
                std::path::PathBuf,
                std::sync::Arc<tokio::sync::Mutex<Answered>>,
            >,
        >,
    > = std::sync::LazyLock::new(Default::default);
    LOCKS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .entry(state.to_path_buf())
        .or_default()
        .clone()
}

/// How many finished answers an install keeps for a repeated submit.
const ANSWERS_KEPT: usize = 16;

/// Exactly what one combined question is about.
pub(crate) struct Combined {
    pub record: fp::Record,
    pub proposal: crate::indexer::MandateProposal,
    pub doc: crate::policy::global::GlobalMandate,
    pub parts: sa::Parts,
    pub plan_lines: Vec<String>,
    /// What the limits do, in the signed text.
    pub limits_head: String,
    /// No governed Safe exists yet.
    pub first_setup: bool,
    /// The governed Safes that exist (configured), sorted.
    pub configured: Vec<String>,
    /// The currency the limits are denominated in,
    /// read once when the question is asked and bound into it (empty until
    /// then).
    pub denomination: String,
    /// F3: the networks these limits first cover, with their connections.
    pub connections: Vec<crate::connections_shown::Shown>,
}

impl Combined {
    /// F3: the networks whose connections fit in the text (shown), in order, and those that don't
    /// (named, their connections not shown: no room, or an entry Orbit can't read; they wait for the owner's wallet once their Safe exists).
    pub(crate) fn connections_split(
        &self,
    ) -> (
        Vec<crate::connections_shown::Shown>,
        Vec<crate::connections_shown::Shown>,
    ) {
        let room = sa::MAX_LINES.saturating_sub(sa::base_lines(&self.parts, &self.plan_lines));
        // A network with an entry Orbit can't read is never shown, nor approved by this signature.
        let (mut shown, unreadable) =
            crate::connections_shown::split_readable(self.connections.clone());
        let mut not_shown = shown.split_off(room.min(shown.len()));
        not_shown.extend(unreadable);
        (shown, not_shown)
    }

    /// What the staged question binds: the Safe list (scoping the question),
    /// every part of the check code, and what the text says the limits do.
    fn binding(&self) -> Value {
        let safes: Vec<Value> = self
            .parts
            .safes
            .iter()
            .map(|s| {
                json!({
                    "chain_id": s.chain_id,
                    "address": format!("{:#x}", s.address),
                    "predicted": s.predicted,
                })
            })
            .collect();
        let canonical = serde_jcs::to_vec(&safes).unwrap_or_default();
        let digest = keccak256([b"orbit-setup-approval-safes/1\n".as_slice(), &canonical].concat());
        // F3: the exact lists of the networks shown, and which were named without their connections.
        let (shown, not_shown) = self.connections_split();
        json!({
            "safes": safes,
            "safes_digest": format!("{digest:x}"),
            "connections": {
                "shown": format!("{:#x}", crate::connections_shown::digest(&shown)),
                "networks": shown.iter().map(|c| c.chain_id).collect::<Vec<_>>(),
                "not_shown": not_shown.iter().map(|c| c.chain_id).collect::<Vec<_>>(),
            },
            "facts": {
                "bundle": format!("{:#x}", self.parts.bundle()),
                "plan_digest": format!("{:#x}", self.parts.plan_digest),
                "plan_expires_at": self.parts.plan_expires_at,
                "proposal_id": self.parts.proposal_id,
                "mandate_keccak": format!("{:#x}", self.parts.mandate_keccak),
                "limits_head": self.limits_head,
                "denomination": self.denomination,
            },
        })
    }

    /// The question about these limits in `denomination`: bound, and named
    /// in the signed limits line.
    fn with_denomination(mut self, denomination: String) -> Self {
        self.limits_head = sa::limits_head_counted_in(&self.limits_head, &denomination);
        self.denomination = denomination;
        self
    }

    fn signed(&self, nonce: &str) -> sa::Signed {
        sa::Signed {
            parts: self.parts.clone(),
            plan_lines: self.plan_lines.clone(),
            limits_head: self.limits_head.clone(),
            connection_lines: self
                .connections_split()
                .0
                .iter()
                .map(crate::connections_shown::line)
                .collect(),
            nonce: nonce.to_string(),
        }
    }
}

/// F3: the connections the question shows, as the page and chat show them: per network, its addresses without paths
/// (the text's own line), and the networks named without their connections.
fn connections_shown_json(combined: &Combined) -> Value {
    let (shown, not_shown) = combined.connections_split();
    json!({
        "shown": shown.iter().map(|c| json!({
            "network": c.network,
            "chain_id": c.chain_id,
            "addresses": crate::connections_shown::addresses(&c.urls).unwrap_or_default(),
            "line": crate::connections_shown::line(c),
        })).collect::<Vec<_>>(),
        "not_shown": not_shown.iter().map(|c| c.network.clone()).collect::<Vec<_>>(),
    })
}

/// The Safes not created yet a question covers.
fn predicted_parts(combined: &Combined) -> Vec<sa::SafePart> {
    combined
        .parts
        .safes
        .iter()
        .filter(|s| s.predicted)
        .cloned()
        .collect()
}

fn too_long(first_setup: bool) -> McpError {
    McpError::invalid_params(
        sa::TOO_LONG.message,
        Some(json!({"code": sa::TOO_LONG.code, "next": two_signatures_next(first_setup)})),
    )
}

fn not_available(r: Refused, first_setup: bool) -> McpError {
    McpError::invalid_params(
        r.message,
        Some(json!({"code": r.code, "next": two_signatures_next(first_setup)})),
    )
}

fn now() -> i64 {
    chrono::Utc::now().timestamp()
}

/// A refusal from activation, said as a tool error.
fn activation_refusal(r: crate::owner::G1ActivationRefusal) -> McpError {
    let (crate::owner::G1ActivationRefusal::Forbidden(v)
    | crate::owner::G1ActivationRefusal::Unprocessable(v)) = r;
    let code = v["error"]
        .as_str()
        .or(v["outcome"].as_str())
        .unwrap_or("activation_refused")
        .to_string();
    McpError::invalid_params(
        v["explanation"]
            .as_str()
            .map(crate::redact::scrub)
            .unwrap_or_else(|| "Your limits weren't activated, so nothing was changed.".into()),
        Some(json!({"code": code})),
    )
}

/// The answer once the limits are active: both halves done, or (the plan
/// lapsed or changed between the halves) the limits active and the plan
/// to be signed on its own. The limits stay: they only govern.
///
/// In a first setup (no Safe yet) the plan's own signed step refuses from
/// chat, so the plan is approved on its own on the owner page: the agent
/// opens it, and the owner's words name no tool.
fn after_both_halves(
    signer: Address,
    limits: Value,
    plan: std::result::Result<Value, String>,
    first_setup: bool,
) -> Value {
    match plan {
        Ok(plan) => json!({
            "status": "approved",
            "owner_sentence": APPROVED,
            "signed_by": signer,
            "limits": limits,
            "plan": plan,
            "next": "Call run_funding_plan, then continue setup. Ask nobody to sign the plan or the limits again.",
        }),
        Err(why) => {
            let (step, tool) = if first_setup {
                (
                    "Approve the spending plan on its own on your owner page to continue.",
                    "open_owner_wizard",
                )
            } else {
                (
                    "Sign the spending plan on its own to continue.",
                    "present_funding_plan_for_signing",
                )
            };
            json!({
                "status": "limits_active_plan_not_approved",
                "owner_sentence": format!(
                    "Your limits are active. The spending plan wasn't approved: {} {step}",
                    plan_reason_for_owner(&why)
                ),
                "signed_by": signer,
                "limits": limits,
                "next": {"tool": tool, "args": {}},
            })
        }
    }
}

/// Fallback owner words for a plan approval that failed for a reason the
/// spending plan's own words don't cover.
const PLAN_NOT_APPROVED_NOW: &str = "Orbit couldn't approve it just now. Try again in a moment.";

/// The reason in the owner's sentence is one of the spending
/// plan's own owner words, or a plain sentence. Anything else (a key or
/// file error, say) is technical: it is logged, never shown.
fn plan_reason_for_owner(why: &str) -> &'static str {
    const OWNER_WORDS: [&str; 9] = [
        fp::EXPIRED,
        fp::CHANGED,
        fp::NOT_APPROVED,
        fp::STOPPED_COST,
        fp::STOPPED_CHANGED,
        fp::COMPLETE,
        fp::UNFINISHED,
        fp::UNVERIFIED_APPROVAL,
        fp::PLAN_BUSY,
    ];
    match OWNER_WORDS.iter().find(|w| **w == why) {
        Some(w) => w,
        None => {
            tracing::warn!(
                detail = %crate::redact::scrub(why),
                "setup approval: the limits are active but the spending plan couldn't be approved"
            );
            PLAN_NOT_APPROVED_NOW
        }
    }
}

/// The rules of a limits document, the Safe list, its version
/// and its signing stamps aside. Two documents with equal rules hold the
/// same caps, review, scope, cadence, overlays and renewal, byte for byte.
fn rules_of(m: &crate::policy::global::GlobalMandate) -> String {
    let mut c = m.clone();
    c.mandate.safes.clear();
    c.mandate.version = 0;
    c.mandate.activated_at = None;
    c.mandate.activated_by = None;
    c.mandate.activation_keccak = None;
    c.mandate.caps_unvalidated = None;
    c.overlay_scope = None;
    toml::to_string_pretty(&c).unwrap_or_default()
}

/// The limits proposal this approval drafted, when it drafted one.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct Drafted {
    proposal_id: String,
    mandate_keccak: String,
}

fn drafted_path(state: &std::path::Path) -> std::path::PathBuf {
    state.join("setup-approval").join("drafted.json")
}

fn record_drafted(state: &std::path::Path, d: &Drafted) -> Result<(), String> {
    let path = drafted_path(state);
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    }
    crate::perms::write_private(&path, &serde_json::to_vec(d).map_err(|e| e.to_string())?)
        .map_err(|e| e.to_string())
}

fn was_drafted_here(state: &std::path::Path, p: &crate::indexer::MandateProposal) -> bool {
    std::fs::read(drafted_path(state))
        .ok()
        .and_then(|raw| serde_json::from_slice::<Drafted>(&raw).ok())
        .is_some_and(|d| {
            d.proposal_id == p.id
                && d.mandate_keccak == format!("{:#x}", keccak256(p.mandate_toml.as_bytes()))
        })
}

impl Service {
    /// The pending limits proposals (at most one in practice: a new one
    /// supersedes the rest).
    pub(crate) fn pending_limits_proposals(
        &self,
    ) -> Result<Vec<crate::indexer::MandateProposal>, Refused> {
        Ok(self
            .pipeline()
            .indexer
            .lock()
            .map_err(|_| chat_confirm::UNREADABLE)?
            .list_proposals(now())
            .map_err(|_| chat_confirm::UNREADABLE)?
            .into_iter()
            .filter(|p| p.machine == crate::policy::g1_runtime::GLOBAL_PROPOSAL_KEY)
            .collect())
    }

    /// The Safes the plan pays for that aren't created yet: each network's
    /// plan line names the address the owner's wallets create it at.
    fn plan_predicted(
        &self,
        record: &fp::Record,
    ) -> Result<Vec<(String, crate::policy::overlay_scope::SafeBinding)>, Refused> {
        let mut out: Vec<(String, crate::policy::overlay_scope::SafeBinding)> = Vec::new();
        let configured = crate::policy::overlay_scope::configured_identities(&self.settings());
        for line in &record.terms.lines {
            let address = line.safe_address.ok_or(sa::NOT_AVAILABLE)?;
            let (chain, chain_id) = crate::policy::overlay_scope::canonical_chain(&line.chain)
                .map_err(|_| sa::NOT_AVAILABLE)?;
            // A Safe that exists at this identity is not one to predict.
            if configured
                .iter()
                .any(|c| c.chain_id == chain_id && c.safe == address)
            {
                continue;
            }
            let name = crate::onboard::corridor::machine_name(&chain);
            match out.iter().find(|(n, _)| *n == name) {
                Some((_, b)) if b.safe != address || b.chain_id != chain_id => {
                    return Err(sa::NOT_AVAILABLE);
                }
                Some(_) => {}
                None => out.push((
                    name,
                    crate::policy::overlay_scope::SafeBinding {
                        chain,
                        chain_id,
                        safe: address,
                        predicted: true,
                    },
                )),
            }
        }
        Ok(out)
    }

    /// [`never_governed`] on this service's pipeline.
    pub(super) fn never_governed(&self) -> bool {
        never_governed(&self.pipeline())
    }

    /// Whether no Safe exists yet.
    fn no_safe_yet(&self) -> bool {
        super::owner_chat_steps::configured_safes(&self.settings()).is_empty()
    }

    /// What the waiting limits do, or why they can't ride on the
    /// combined signature. A carry-over keeps every rule of the active
    /// limits and every Safe they cover, and only adds Safes; first limits
    /// (none active) must be the ones this approval drafted.
    pub(crate) fn limits_head(
        &self,
        proposal: &crate::indexer::MandateProposal,
        doc: &crate::policy::global::GlobalMandate,
    ) -> Result<String, Refused> {
        match self.pipeline().mandates.active_global() {
            Some(active) => {
                if rules_of(&active) != rules_of(doc) {
                    return Err(sa::LIMITS_CHANGE_RULES);
                }
                let mut before: Vec<String> = active.mandate.safes.clone();
                if let Some(scope) = &active.overlay_scope {
                    before.extend(scope.pending.keys().cloned());
                }
                if !before.iter().all(|s| doc.mandate.safes.contains(s)) {
                    return Err(sa::LIMITS_CHANGE_RULES);
                }
                let scope = doc.overlay_scope.as_ref().ok_or(sa::NOT_AVAILABLE)?;
                // A carry-over keeps every Safe where it is.
                // Each binding of the active limits, a Safe not created yet
                // included, must name the same (chain id, address) in the new
                // document, and one not created yet stays marked so. Moving a
                // Safe is a change, signed on its own.
                if let Some(was) = &active.overlay_scope {
                    for (name, b) in was.all_bindings() {
                        let still_pending = was.pending.contains_key(name);
                        let same = scope.safes.get(name).is_some_and(|n| {
                            n.chain_id == b.chain_id
                                && n.safe == b.safe
                                && (!still_pending || n.predicted)
                        });
                        if !same {
                            return Err(sa::LIMITS_CHANGE_RULES);
                        }
                    }
                }
                let mut added: Vec<String> = Vec::new();
                for name in doc.mandate.safes.iter().filter(|s| !before.contains(s)) {
                    let b = scope.safes.get(name).ok_or(sa::NOT_AVAILABLE)?;
                    let network = crate::kit_chain::display_name(&b.chain);
                    if !added.contains(&network) {
                        added.push(network);
                    }
                }
                if added.is_empty() {
                    return Err(sa::NOT_AVAILABLE);
                }
                Ok(sa::limits_head_carry_over(doc.mandate.version, &added))
            }
            // "your first limits" only on a true first setup:
            // no limits ever activated on this Orbit (not merely none loaded
            // now). After a rollback, or with signed limits that can't be
            // loaded, the combined path is refused.
            None if !self.never_governed() => Err(sa::LIMITS_NOT_IN_FORCE),
            None if was_drafted_here(&self.settings().state_dir(), proposal) => Ok(
                sa::limits_head_first(doc.mandate.version, &sa::first_limits_basics(doc)?),
            ),
            None => Err(sa::LIMITS_CHANGE_RULES),
        }
    }

    /// The plan waiting for approval and the one limits proposal waiting
    /// for a signature, checked to fit together: the proposal is one the
    /// combined path may carry, it names every Safe the plan
    /// pays for, at the same identity, and its Safe list still matches
    /// configuration (a Safe not created yet is skipped).
    pub(crate) fn setup_approval_now(&self) -> Result<Combined, Refused> {
        let record = self
            .awaiting_funding_plan()
            .map_err(|_| sa::NOT_AVAILABLE)?;
        if record.terms.lines.is_empty() {
            return Err(sa::NOT_AVAILABLE);
        }
        let pending = self.pending_limits_proposals()?;
        let [proposal] = pending.as_slice() else {
            return Err(sa::NOT_AVAILABLE);
        };
        let doc = crate::policy::global::parse_global(&proposal.mandate_toml)
            .map_err(|_| sa::NOT_AVAILABLE)?;
        let scope = doc.overlay_scope.as_ref().ok_or(sa::NOT_AVAILABLE)?;
        let settings = self.settings();
        crate::policy::overlay_scope::validate_settings(&doc, &settings)
            .map_err(|_| sa::NOT_AVAILABLE)?;
        let limits_head = self.limits_head(proposal, &doc)?;
        let state = settings.state_dir();
        let operator = self.pipeline().operator.filter(|a| !a.is_zero());
        let mut safes = Vec::with_capacity(doc.mandate.safes.len());
        let mut configured = Vec::new();
        for name in &doc.mandate.safes {
            let b = scope.safes.get(name).ok_or(sa::NOT_AVAILABLE)?;
            let exists = settings
                .machines
                .get(name)
                .is_some_and(|c| !c.safe.is_zero());
            if exists {
                configured.push(name.clone());
            }
            safes.push(if b.predicted && !exists {
                // The approval keys a Safe not created yet is created with, read from the
                // recorded setup answers every time: they are named in the signed text and bound
                // by the check code, so answers changed after the owner was asked no longer fit.
                let seed = sa::recorded_seed_for(
                    &state,
                    &b.chain,
                    operator.ok_or(sa::SETUP_INPUTS_UNREADABLE)?,
                )?;
                sa::SafePart::not_created_yet(
                    b.chain.clone(),
                    b.chain_id,
                    b.safe,
                    seed.owners,
                    seed.threshold,
                )
            } else {
                // A Safe that exists is named with the keys of Orbit's stored owner record for it,
                // read locally every time (none named without a record; never a refusal), so a
                // record changed after the owner was asked no longer fits.
                let (owners, threshold) = sa::recorded_keys(&state, &b.chain, b.chain_id, b.safe);
                sa::SafePart::existing(b.chain.clone(), b.chain_id, b.safe, owners, threshold)
            });
        }
        configured.sort();
        for line in &record.terms.lines {
            let address = line.safe_address.ok_or(sa::NOT_AVAILABLE)?;
            if !safes
                .iter()
                .any(|s| s.chain_id == line.chain_id && s.address == address)
            {
                return Err(sa::NOT_AVAILABLE);
            }
        }
        let connections = crate::connections_shown::newly_covered(
            &settings,
            self.pipeline().mandates.active_global().as_ref(),
            &doc,
        );
        Ok(Combined {
            connections,
            plan_lines: fp::signed_lines(&record.terms.lines),
            parts: sa::Parts {
                plan_digest: record.digest,
                plan_expires_at: record.terms.expires_at,
                proposal_id: proposal.id.clone(),
                mandate_keccak: keccak256(proposal.mandate_toml.as_bytes()),
                safes,
            },
            first_setup: configured.is_empty(),
            configured,
            denomination: String::new(),
            limits_head,
            record,
            proposal: proposal.clone(),
            doc,
        })
    }

    fn audit_setup_approval(
        &self,
        surface: Surface,
        by: &str,
        outcome: AuditOutcome,
        code: Option<&str>,
    ) {
        self.pipeline().audit.record(
            "setup_approval",
            "",
            "n/a",
            outcome,
            &json!({"by": by, "surface": surface.label(), "step": Step::SetupApproval.name(), "code": code})
                .to_string(),
            None,
            None,
            None,
            code,
        );
    }

    /// The one currency the
    /// limits are denominated in. Each governed Safe that exists is read on
    /// Orbit's reference connection; each Safe not created yet takes the
    /// currency its prepared setup plan fixes (the one Orbit's setup batch
    /// leaves the module with), and with no prepared plan the combined path
    /// is refused. All must be the same denomination (the pinned dollar
    /// equivalence aside); anything unreadable or different refuses.
    async fn denomination_for(
        &self,
        configured: &[String],
        predicted: &[sa::SafePart],
    ) -> Result<String, Refused> {
        let settings = self.settings();
        let state = settings.state_dir();
        let mut found = sa::configured_denomination(&settings, configured).await?;
        for part in predicted {
            let d = match crate::onboard::setup_plan::load(&state, &part.chain) {
                Ok(Some(_)) => sa::denomination_of(
                    part.chain_id,
                    crate::onboard::setup_batch::PLANNED_ACCOUNTING_CURRENCY,
                ),
                _ => return Err(sa::CURRENCY_NOT_PLANNED),
            };
            match &found {
                None => found = Some(d),
                Some(f) if !sa::same_denomination(f, &d) => return Err(sa::CURRENCY_MIXED),
                Some(_) => {}
            }
        }
        found.ok_or(sa::CURRENCY_UNREADABLE)
    }

    async fn denomination_now(&self, combined: &Combined) -> Result<String, Refused> {
        self.denomination_for(&combined.configured, &predicted_parts(combined))
            .await
    }

    /// The wallets and threshold each Safe not created yet would
    /// be created with, shown to the owner; with an existing confirmed
    /// Safe, they must equal its on-chain wallets and threshold.
    async fn predicted_owners_for(
        &self,
        configured: &[String],
        predicted: &[sa::SafePart],
    ) -> Result<std::collections::BTreeMap<(u64, Address), (Vec<Address>, u64)>, Refused> {
        let mut out = std::collections::BTreeMap::new();
        if predicted.is_empty() {
            return Ok(out);
        }
        let ctx = self.pipeline();
        let operator = ctx
            .operator
            .filter(|a| !a.is_zero())
            .ok_or(sa::SETUP_INPUTS_UNREADABLE)?;
        let source = match configured
            .iter()
            .find(|n| {
                ctx.settings
                    .machines
                    .get(*n)
                    .is_some_and(|c| c.chain == "base")
            })
            .or(configured.first())
        {
            Some(name) => Some(sa::source_owners(&ctx, name).await?),
            None => None,
        };
        let state = self.settings().state_dir();
        for s in predicted {
            let seed = sa::recorded_seed_for(&state, &s.chain, operator)?;
            sa::owners_match_source(&seed, source.as_ref())?;
            out.insert((s.chain_id, s.address), (seed.owners, seed.threshold));
        }
        Ok(out)
    }

    /// A limits proposal drafted in this call is withdrawn when
    /// the call then refuses, so "Nothing was changed" is true.
    fn withdraw_draft(&self, id: &str) {
        let state = self.settings().state_dir();
        let withdrawn = self
            .pipeline()
            .indexer
            .lock()
            .map_err(|_| ())
            .and_then(|i| i.withdraw_pending_proposal(id).map_err(|_| ()));
        if withdrawn.is_err() {
            tracing::warn!(proposal_id = %id, "could not withdraw a limits draft after a refusal");
        }
        let path = drafted_path(&state);
        let ours = std::fs::read(&path)
            .ok()
            .and_then(|raw| serde_json::from_slice::<Drafted>(&raw).ok())
            .is_some_and(|d| d.proposal_id == id);
        if ours {
            let _ = std::fs::remove_file(path);
        }
    }

    /// First call: drafts the limits when none are waiting (only after the
    /// text is known to fit), stages the one question and answers with the
    /// combined text and every limits row. Nothing is approved.
    pub(crate) async fn present_setup_approval(&self, surface: Surface) -> Result<Value, McpError> {
        let answer = self.present_setup_approval_inner(surface).await;
        match &answer {
            Ok(_) => self.audit_setup_approval(
                surface,
                surface.asker(),
                AuditOutcome::SignatureRequested,
                None,
            ),
            Err(e) => {
                let code = e
                    .data
                    .as_ref()
                    .and_then(|d| d["code"].as_str())
                    .unwrap_or("refused")
                    .to_string();
                self.audit_setup_approval(
                    surface,
                    surface.asker(),
                    AuditOutcome::Refused,
                    Some(&code),
                );
            }
        }
        answer
    }

    async fn present_setup_approval_inner(&self, surface: Surface) -> Result<Value, McpError> {
        let no_safe = self.no_safe_yet();
        let record = self
            .awaiting_funding_plan()
            .map_err(|_| not_available(sa::NOT_AVAILABLE, no_safe))?;
        let predicted = self
            .plan_predicted(&record)
            .map_err(|r| not_available(r, no_safe))?;
        // The length is known before anything is drafted.
        let settings = self.settings();
        let mut addresses: Vec<Address> = settings
            .machines
            .values()
            .filter(|c| !c.safe.is_zero())
            .map(|c| c.safe)
            .collect();
        addresses.extend(predicted.iter().map(|(_, b)| b.safe));
        addresses.sort();
        addresses.dedup();
        if !sa::fits(addresses.len(), fp::signed_lines(&record.terms.lines).len()) {
            return Err(too_long(no_safe));
        }
        let mut drafted_now: Option<String> = None;
        if self.pending_limits_proposals().map_err(refusal)?.is_empty() {
            let active = self.pipeline().mandates.active_global();
            // With no limits in force, only a true first setup
            // drafts first limits; refused before anything is drafted.
            if active.is_none() && !self.never_governed() {
                return Err(not_available(sa::LIMITS_NOT_IN_FORCE, no_safe));
            }
            let configured = self.pipeline().mandates.configured_safes().to_vec();
            let uncovered = active.as_ref().is_none_or(|a| {
                configured
                    .iter()
                    .any(|s| !crate::policy::g1_runtime::names_safe(a, s))
            });
            if predicted.is_empty() && !uncovered {
                return Err(not_available(sa::NOT_AVAILABLE, no_safe));
            }
            // Every refusal that doesn't need the draft runs
            // before anything is drafted: the currency (configured Safes and
            // each new Safe's setup plan) and the new Safes' wallets.
            let configured = super::owner_chat_steps::configured_safes(&settings);
            let parts: Vec<sa::SafePart> = predicted
                .iter()
                // Only the network and address are used here; the keys are read and checked by
                // `predicted_owners_for` right below.
                .map(|(_, b)| {
                    sa::SafePart::not_created_yet(
                        b.chain.clone(),
                        b.chain_id,
                        b.safe,
                        Vec::new(),
                        0,
                    )
                })
                .collect();
            self.denomination_for(&configured, &parts)
                .await
                .map_err(|r| not_available(r, no_safe))?;
            self.predicted_owners_for(&configured, &parts)
                .await
                .map_err(refusal)?;
            let drafted = self.draft_setup_limits(&predicted).await;
            let id = drafted["proposal_id"]
                .as_str()
                .filter(|_| drafted["generated"] == true);
            let Some(id) = id else {
                return Err(McpError::invalid_params(
                    sa::NOT_AVAILABLE.message,
                    Some(json!({
                        "code": sa::NOT_AVAILABLE.code,
                        "why": drafted["why"].clone(),
                        "next": two_signatures_next(no_safe),
                    })),
                ));
            };
            let toml = self
                .pipeline()
                .indexer
                .lock()
                .map_err(|_| refusal(chat_confirm::UNREADABLE))?
                .get_proposal(id)
                .ok()
                .flatten()
                .map(|p| p.mandate_toml);
            let Some(toml) = toml else {
                self.withdraw_draft(id);
                return Err(refusal(chat_confirm::UNREADABLE));
            };
            drafted_now = Some(id.to_string());
            if record_drafted(
                &settings.state_dir(),
                &Drafted {
                    proposal_id: id.to_string(),
                    mandate_keccak: format!("{:#x}", keccak256(toml.as_bytes())),
                },
            )
            .is_err()
            {
                self.withdraw_draft(id);
                return Err(refusal(chat_confirm::UNREADABLE));
            }
        }
        // A refusal from here on withdraws the draft this call
        // made, so "Nothing was changed" stays true.
        let answer = self.present_drafted(surface, no_safe).await;
        if answer.is_err()
            && let Some(id) = &drafted_now
        {
            self.withdraw_draft(id);
        }
        answer
    }

    /// The question about the waiting plan and limits, staged, with every
    /// limits row. Nothing is drafted here.
    async fn present_drafted(&self, surface: Surface, no_safe: bool) -> Result<Value, McpError> {
        let settings = self.settings();

        let combined = self
            .setup_approval_now()
            .map_err(|r| not_available(r, no_safe))?;
        // Limits drafted before the Safe existed recorded it as unavailable; once
        // Orbit created it at exactly the signed address, with the module this
        // install recorded creating for it, the question is asked against it.
        // Anything else is left for activation's scope check to refuse.
        if let Err(e) = crate::owner::proposal_records::refresh_created_scope(
            &self.pipeline(),
            &combined.proposal,
        ) {
            tracing::warn!(
                error = %crate::redact::scrub(&e.to_string()),
                "could not refresh a limits proposal's scope"
            );
        }
        let denomination = self
            .denomination_now(&combined)
            .await
            .map_err(|r| not_available(r, no_safe))?;
        let combined = combined.with_denomination(denomination);
        // Every limits row, in the currency the Safes that exist
        // count value in, or no question at all.
        let ctx = self.pipeline();
        let (currency, currency_by_safe) =
            crate::owner::limits_currency_of(&ctx, combined.configured.clone()).await;
        let mut rows = super::write_tools::readable_terms_or_refusal(
            &combined.proposal.id,
            &combined.proposal.mandate_toml,
            &currency,
        )
        .map_err(|why| {
            McpError::invalid_params(
                crate::redact::scrub(&why),
                Some(json!({"code": sa::NOT_AVAILABLE.code, "next": two_signatures_next(no_safe)})),
            )
        })?;
        // Limits drafted before a Safe existed still mark it; its row says so only while true.
        crate::owner::rows::chain_scope_rows_of_created(
            &mut rows,
            &combined.proposal.mandate_toml,
            &combined.configured,
        );
        // The new Safe's wallets, checked. Every Safe's keys are shown from the parts the text
        // and the check code are built from ([`sa::Parts::shown`]).
        self.predicted_owners_for(&combined.configured, &predicted_parts(&combined))
            .await
            .map_err(refusal)?;
        // The text must fit before anything is staged.
        combined
            .signed(&"0".repeat(32))
            .text()
            .map_err(|_| too_long(combined.first_setup))?;
        let staged = chat_confirm::stage(
            &settings.state_dir(),
            Step::SetupApproval,
            combined.binding(),
            now(),
        )
        .map_err(|_| refusal(chat_confirm::UNREADABLE))?;
        let message = combined
            .signed(&staged.nonce)
            .text()
            .map_err(|_| too_long(combined.first_setup))?;
        let parts = combined.parts.shown();
        let who_signs = if combined.parts.safes.iter().any(|s| s.predicted) {
            WHO_SIGNS_WITH_NEW
        } else {
            WHO_SIGNS
        };
        let mut out = json!({
            "status": "needs_owner_signature",
            "changed": false,
            "message_to_sign": message,
            "limits_change": combined.limits_head,
            "limits_currency": combined.denomination,
            "mandate": rows,
            "currency_by_safe": currency_by_safe,
            "who_signs": who_signs,
            "check_code_parts": parts,
            "connections": connections_shown_json(&combined),
            "plan": fp::public(&combined.record, now()),
            "proposal_id": combined.proposal.id,
            "limits_version": combined.doc.mandate.version,
            "confirm": staged.reference,
            "expires_at": staged.expires_at,
            "valid_for_s": chat_confirm::TTL_S,
        });
        if surface == Surface::Chat {
            if combined.first_setup {
                out["answer_on"] = json!("owner_page");
                out["next"] = json!(SHOW_THEN_PAGE);
            } else {
                let link = crate::signing_page::message_link(&message);
                out["signing_link"] = json!(link);
                out["tell_the_user"] = json!(crate::signing_page::tell_the_user(
                    "approve your spending plan and your limits together",
                    &link
                ));
                out["paste_rule"] = json!(crate::signing_page::PASTE_RULE);
                out["next"] = json!(SHOW_THEN_LINK);
            }
        }
        Ok(out)
    }

    /// Second call: the owner's signature over exactly the staged combined
    /// text approves both halves, limits first.
    pub(crate) async fn submit_setup_approval(
        &self,
        surface: Surface,
        confirm: &str,
        signature: &str,
        signer_address: Option<&str>,
    ) -> Result<Value, McpError> {
        let answer = self
            .submit_setup_approval_inner(surface, confirm, signature, signer_address)
            .await;
        match &answer {
            // A kept answer evaluated nothing; its audit line
            // says it was a repeat of that confirm.
            Ok((v, true)) => self.audit_setup_approval(
                surface,
                "repeat_of_confirm",
                AuditOutcome::PolicyEvaluated,
                v["status"].as_str().filter(|s| *s != "approved"),
            ),
            Ok((v, false)) => self.audit_setup_approval(
                surface,
                "owner_signature",
                AuditOutcome::PolicyEvaluated,
                v["status"].as_str().filter(|s| *s != "approved"),
            ),
            Err(e) => {
                let code = e
                    .data
                    .as_ref()
                    .and_then(|d| d["code"].as_str())
                    .unwrap_or("refused")
                    .to_string();
                self.audit_setup_approval(
                    surface,
                    surface.asker(),
                    AuditOutcome::Refused,
                    Some(&code),
                );
            }
        }
        answer.map(|(v, _)| v)
    }

    /// The answer, and whether it is a kept one given back.
    async fn submit_setup_approval_inner(
        &self,
        surface: Surface,
        confirm: &str,
        signature: &str,
        signer_address: Option<&str>,
    ) -> Result<(Value, bool), McpError> {
        if signature.trim().is_empty() {
            return Err(refusal(super::owner_chat_steps::SIGNATURE_REQUIRED));
        }
        // Per install, one submit at a time; the same question
        // answered with the same signature again gets the first answer.
        let lock = submit_lock(&self.settings().state_dir());
        let mut answered = lock.lock().await;
        let key = (confirm.to_string(), keccak256(signature.trim().as_bytes()));
        if let Some(kept) = answered.get(&key) {
            return kept_answer_for(kept, surface)
                .map(|v| (v, true))
                .map_err(|_| refusal(sa::OWNER_PAGE_NEEDED));
        }
        let (answer, first_setup) = self
            .submit_setup_approval_locked(surface, confirm, signature, signer_address)
            .await?;
        if answered.len() >= ANSWERS_KEPT {
            answered.clear();
        }
        answered.insert(
            key,
            Kept {
                answer: answer.clone(),
                surface,
                first_setup,
            },
        );
        Ok((answer, false))
    }

    async fn submit_setup_approval_locked(
        &self,
        surface: Surface,
        confirm: &str,
        signature: &str,
        signer_address: Option<&str>,
    ) -> Result<(Value, bool), McpError> {
        let combined = self
            .setup_approval_now()
            .map_err(|r| not_available(r, self.no_safe_yet()))?;
        // Before the first Safe exists, only the owner page (the
        // owner's own token) answers; chat can't prove the owner signed.
        if surface == Surface::Chat && combined.first_setup {
            return Err(refusal(sa::OWNER_PAGE_NEEDED));
        }
        let state = self.settings().state_dir();
        // The currency bound into the question when it
        // was asked, used exactly as bound; never read again here.
        let bound =
            chat_confirm::staged_binding(&state, Step::SetupApproval, &combined.binding(), confirm)
                .and_then(|b| b["facts"]["denomination"].as_str().map(str::to_string))
                .ok_or_else(|| refusal(chat_confirm::UNKNOWN))?;
        if bound == sa::UNKNOWN_DENOMINATION {
            return Err(refusal(sa::CURRENCY_UNREADABLE));
        }
        let combined = combined.with_denomination(bound);
        let binding = combined.binding();
        let at = now();
        // A bad signature never burns the question: check and verify here;
        // activation uses it up only after its own checks.
        let staged = chat_confirm::check(&state, Step::SetupApproval, confirm, &binding, at)
            .map_err(refusal)?;
        let signed = combined.signed(&staged.nonce);
        let message = signed.text().map_err(|_| too_long(combined.first_setup))?;
        let sig = crate::onboard::paste::parse_pasted_signature(signature)
            .map_err(|_| refusal(SIGNATURE_UNREADABLE))?;
        let signer_address: Option<Address> = match signer_address.map(str::parse) {
            None => None,
            Some(Ok(a)) => Some(a),
            Some(Err(_)) => return Err(refusal(SIGNATURE_UNREADABLE)),
        };
        let held = self.held_here().map_err(refusal)?;
        let ctx = self.pipeline();
        // Every check of both halves before any write. The limits half: the
        // signature over the combined text for every Safe, one signer, never
        // a wallet kept here.
        let signer = crate::owner::verify_setup_approval_signature(
            &ctx,
            &combined.doc,
            &message,
            &sig.0,
            signer_address,
            &held,
        )
        .await
        .map_err(activation_refusal)?
        .0;
        // The plan half: still the same plan, waiting, for this agent, and
        // still within its lifetime.
        if combined.record.terms.expires_at <= at
            || ctx.operator != Some(combined.record.terms.operator)
        {
            return Err(refusal(PLAN_CHANGED));
        }
        // (a) The limits: verified again inside activation, the question used
        // up there, then written and journalled.
        let consume = crate::owner::SetupConsume {
            state: state.clone(),
            reference: confirm.to_string(),
            binding,
            at,
        };
        let limits = crate::owner::activate_g1_presigned(
            &ctx,
            &combined.proposal,
            &signed,
            &sig.0,
            signer_address,
            &held,
            Some(&consume),
            // The currency bound into the question,
            // recorded unchanged by the activation commit.
            &combined.denomination,
        )
        .await
        .map_err(activation_refusal)?;
        // F3: the connections the text showed, bound by the question just used up, are approved
        // (or kept for a Safe not created yet); those it had no room for wait for the owner.
        let (shown, not_shown) = combined.connections_split();
        crate::connections_shown::approve(&self.settings(), &shown, &not_shown);
        // (b) The plan, with who signed.
        let plan = self
            .approve_funding_plan_by(combined.record.digest, Some(signer))
            .await;
        Ok((
            after_both_halves(signer, limits, plan, combined.first_setup),
            combined.first_setup,
        ))
    }
}

#[cfg(test)]
#[path = "setup_approval_tools_tests.rs"]
mod tests;
