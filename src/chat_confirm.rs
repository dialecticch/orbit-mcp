//! A one-time review of an owner step asked for from chat.
//!
//! The first call stages a review bound to exactly what was asked and answers with the review's
//! reference: the keccak digest of its canonical (JCS) contents under a domain prefix. A second
//! call names that reference.
//!
//! A reference is good once: it is consumed by atomically renaming the staged file, so of two calls
//! racing for one reference exactly one runs. A wrong reference changes nothing (the staged one
//! still works); an expired one, or one whose request changed since (for example a different
//! running version), is refused.
//!
//! The reference is not owner proof: the agent receives it in the same answer and can pass it back
//! itself. A step that loosens or undoes a control protecting the owner from the agent therefore
//! also needs an owner signature over a message that carries this review's `nonce` and expiry
//! (`tools::owner_chat_steps`). [`check`] verifies a reference without using it up, so a bad
//! signature never burns the owner's question; [`redeem`] then uses it up.

use alloy::primitives::keccak256;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

/// How long the owner has to answer: the hour a chat presentation stays
/// signable (`onboard::headless::PRESENTATION_TTL`, pinned by a test).
pub const TTL_S: i64 = 60 * 60;

const VERSION: u32 = 1;
const DOMAIN: &[u8] = b"orbit-chat-confirm/1\n";
const DIR: &str = "chat-confirm";

/// The steps confirmed this way. Each has one staged review at a time; a
/// new question replaces the earlier one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Step {
    /// Going back to an earlier Orbit version (a chosen older or equal
    /// release, or the previous binaries).
    OrbitVersionBack,
    /// Clearing the loss breaker of one Safe.
    LossBreakerReset,
    /// Replacing, removing or reordering a set-up network's connections.
    ConnectionChange,
    /// A watchdog change that protects less.
    WatchdogLoosening,
    /// Setting aside the agent wallets saved here.
    SetAsideWallets,
    /// Approving the one spending plan from chat.
    FundingPlanApproval,
    /// Moving a Safe to its next plan's parts or the new layout.
    PlanMove,
    /// Clearing a failed attempt from the owner's Activity.
    ClearFailedOperation,
    /// The spending plan and the limits, approved with one owner signature over one combined text
    /// (`onboard::setup_approval`).
    SetupApproval,
    /// Emptying the guardian's gas while protection is on: the guardian can no longer pause.
    GuardianGasReturn,
    /// Approving one review item, from chat or the owner page (DIA-3422: any review).
    ReviewApproval,
    /// Downloading the recovery backup from the owner page: it holds the agent's keys.
    RecoveryDownload,
    /// Saying on the owner page that the recovery backup was saved, without the download's own code.
    RecoveryAcknowledge,
    /// Changing the Safe service settings (its address or API key) from the owner page.
    SafeServiceChange,
    /// DIA-3421: moving a Safe's guardian between this computer and another device.
    GuardianLocation,
    /// DIA-3417: "I placed these": the owner says the orders Orbit didn't send on the Safe's
    /// Hyperliquid account are theirs, and Orbit uses its Hyperliquid key again.
    HyperliquidOrdersAck,
    /// DIA-3544: letting Orbit use its stopped Hyperliquid key again.
    HyperliquidResume,
    /// DIA-3417 (owner Q7 b): "I also trade this account myself": orders Orbit didn't send are a
    /// notice, and Orbit's key keeps working.
    HyperliquidSelfTrading,
}

impl Step {
    /// The step's name, as the signed message and the staged file name it.
    pub fn name(self) -> &'static str {
        match self {
            Self::OrbitVersionBack => "orbit-version-back",
            Self::LossBreakerReset => "loss-breaker-reset",
            Self::ConnectionChange => "connection-change",
            Self::WatchdogLoosening => "watchdog-loosening",
            Self::SetAsideWallets => "set-aside-wallets",
            Self::FundingPlanApproval => "funding-plan-approval",
            Self::PlanMove => "plan-move",
            Self::ClearFailedOperation => "clear-failed-operation",
            Self::SetupApproval => "setup-approval",
            Self::GuardianGasReturn => "guardian-gas-return",
            Self::ReviewApproval => "review-approval",
            Self::RecoveryDownload => "recovery-download",
            Self::RecoveryAcknowledge => "recovery-acknowledge",
            Self::SafeServiceChange => "safe-service-change",
            Self::GuardianLocation => "guardian-location",
            Self::HyperliquidOrdersAck => "hyperliquid-orders-ack",
            Self::HyperliquidResume => "hyperliquid-resume",
            Self::HyperliquidSelfTrading => "hyperliquid-self-trading",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Review {
    version: u32,
    step: String,
    /// Exactly what the owner is asked about (for a version change: what was
    /// requested and the version running when it was asked).
    binding: serde_json::Value,
    issued_at: i64,
    expires_at: i64,
    /// Unique per question, so a signature over one question never fits a
    /// later question about the same facts.
    nonce: String,
    reference: String,
}

impl Review {
    fn digest(&self) -> Result<String, String> {
        let mut payload = self.clone();
        payload.reference.clear();
        let canonical =
            serde_jcs::to_vec(&payload).map_err(|_| "Could not prepare the question")?;
        Ok(format!("{:x}", keccak256([DOMAIN, &canonical].concat())))
    }
}

/// What the first call hands back: the reference to pass with the owner's
/// answer, and when it lapses (unix seconds).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Staged {
    pub reference: String,
    pub expires_at: i64,
    pub nonce: String,
}

fn fresh_nonce(now: i64) -> String {
    static COUNTER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let n = COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let seed = format!("{now}:{nanos}:{}:{n}", std::process::id());
    format!("{:x}", keccak256(seed.as_bytes()))[..32].to_string()
}

/// Why a confirmation was not accepted. `message` is plain user wording.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Refused {
    pub code: &'static str,
    pub message: &'static str,
}

pub const UNKNOWN: Refused = Refused {
    code: "confirmation_unknown",
    message: "That confirmation isn't the one Orbit asked the owner about, or it was already used. Nothing was changed. Ask again to get a fresh question for the owner.",
};
pub const EXPIRED: Refused = Refused {
    code: "confirmation_expired",
    message: "That confirmation has expired. Nothing was changed. Ask again to get a fresh question for the owner.",
};
pub const CHANGED: Refused = Refused {
    code: "confirmation_changed",
    message: "Something changed since the owner was asked, so that answer no longer fits. Nothing was changed. Ask again to get a fresh question for the owner.",
};
pub const UNREADABLE: Refused = Refused {
    code: "confirmation_unreadable",
    message: "Orbit couldn't read the question it saved for the owner. Nothing was changed. Ask again to get a fresh one.",
};

/// One staged question per step and per Safe list, so asking about a second Safe never cancels
/// the first Safe's question. The scope is the binding's Safe-list digest.
fn scope(binding: &serde_json::Value) -> String {
    let safes = binding["safes_digest"]
        .as_str()
        .filter(|d| !d.is_empty() && d.bytes().all(|b| b.is_ascii_hexdigit()))
        .map(|d| format!("-{}", &d[..d.len().min(16)]))
        .unwrap_or_default();
    // A step about one item of a Safe (a review, a failed attempt) is also scoped by that item, so
    // two items never replace each other. A page question is scoped by its request's digest: a
    // question begun for another request never replaces the owner's (review LOW 1).
    let item = ["pending_id", "operation_id", "request"]
        .iter()
        .find_map(|k| binding["facts"][*k].as_str())
        .map(|id| {
            let h = keccak256(id.as_bytes());
            format!("-{}", &format!("{h:x}")[..16])
        })
        .unwrap_or_default();
    format!("{safes}{item}")
}

/// A reference staged for this step under another Safe list: the Safe list changed since the
/// owner was asked.
fn staged_elsewhere(state: &Path, step: Step, reference: &str) -> bool {
    let prefix = step.name().to_string();
    std::fs::read_dir(state.join(DIR))
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| {
            let n = e.file_name().to_string_lossy().to_string();
            n.starts_with(&prefix) && n.ends_with(".json")
        })
        .filter_map(|e| read(&e.path()).ok().flatten())
        .any(|r| {
            r.step == step.name()
                && crate::secrets::constant_time_eq(r.reference.as_bytes(), reference.as_bytes())
        })
}

fn path(state: &Path, step: Step, binding: &serde_json::Value) -> PathBuf {
    state
        .join(DIR)
        .join(format!("{}{}.json", step.name(), scope(binding)))
}

/// Stage the question for `step` about exactly `binding`, replacing any
/// earlier one for the same step.
pub fn stage(
    state: &Path,
    step: Step,
    binding: serde_json::Value,
    now: i64,
) -> Result<Staged, String> {
    let mut review = Review {
        version: VERSION,
        step: step.name().into(),
        binding,
        issued_at: now,
        expires_at: now + TTL_S,
        nonce: fresh_nonce(now),
        reference: String::new(),
    };
    review.reference = review.digest()?;
    let dir = state.join(DIR);
    std::fs::create_dir_all(&dir).map_err(|_| "Could not save the question for the owner")?;
    let _ = crate::perms::harden_dir(&dir);
    let bytes = serde_json::to_vec(&review).map_err(|_| "Could not save the question")?;
    crate::perms::write_private(&path(state, step, &review.binding), &bytes)
        .map_err(|_| "Could not save the question for the owner")?;
    Ok(Staged {
        reference: review.reference,
        expires_at: review.expires_at,
        nonce: review.nonce,
    })
}

fn read(path: &Path) -> Result<Option<Review>, Refused> {
    match std::fs::read(path) {
        Ok(raw) => serde_json::from_slice(&raw)
            .map(Some)
            .map_err(|_| UNREADABLE),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(_) => Err(UNREADABLE),
    }
}

fn judge(
    review: &Review,
    step: Step,
    binding: &serde_json::Value,
    now: i64,
) -> Result<(), Refused> {
    let intact = review.version == VERSION
        && review.step == step.name()
        && review.issued_at <= now
        && review.expires_at - review.issued_at == TTL_S
        && review.digest().is_ok_and(|d| d == review.reference);
    if !intact {
        return Err(CHANGED);
    }
    if review.expires_at <= now {
        return Err(EXPIRED);
    }
    if &review.binding != binding {
        return Err(CHANGED);
    }
    Ok(())
}

/// Check `reference` against the staged review of `step` without using it
/// up: the staged question as [`Staged`] when it is the one asked about
/// exactly `binding`, still within its hour.
pub fn check(
    state: &Path,
    step: Step,
    reference: &str,
    binding: &serde_json::Value,
    now: i64,
) -> Result<Staged, Refused> {
    let reference = reference.trim().to_ascii_lowercase();
    let unknown = || {
        if staged_elsewhere(state, step, &reference) {
            CHANGED
        } else {
            UNKNOWN
        }
    };
    let review = read(&path(state, step, binding))?.ok_or_else(unknown)?;
    if !crate::secrets::constant_time_eq(review.reference.as_bytes(), reference.as_bytes()) {
        return Err(unknown());
    }
    judge(&review, step, binding, now)?;
    Ok(Staged {
        reference: review.reference,
        expires_at: review.expires_at,
        nonce: review.nonce,
    })
}

/// The binding a staged question was asked about, found by the part of it that names the
/// question's file (`scope`: the Safe list and any item id) and its reference. Nothing is judged or
/// used up; the caller passes the full binding to [`check`] and [`redeem`] as usual.
pub fn staged_binding(
    state: &Path,
    step: Step,
    scope_of: &serde_json::Value,
    reference: &str,
) -> Option<serde_json::Value> {
    let reference = reference.trim().to_ascii_lowercase();
    let review = read(&path(state, step, scope_of)).ok().flatten()?;
    (review.step == step.name()
        && crate::secrets::constant_time_eq(review.reference.as_bytes(), reference.as_bytes()))
    .then_some(review.binding)
}

/// Redeem the owner's answer: `Ok` once, for the staged reference of `step`,
/// when it is still within its hour and was asked about exactly `binding`.
pub fn redeem(
    state: &Path,
    step: Step,
    reference: &str,
    binding: &serde_json::Value,
    now: i64,
) -> Result<(), Refused> {
    let live = path(state, step, binding);
    let reference = reference.trim().to_ascii_lowercase();
    let matches =
        |r: &Review| crate::secrets::constant_time_eq(r.reference.as_bytes(), reference.as_bytes());
    let unknown = || {
        if staged_elsewhere(state, step, &reference) {
            CHANGED
        } else {
            UNKNOWN
        }
    };
    let Some(staged) = read(&live)? else {
        return Err(unknown());
    };
    // A wrong reference changes nothing: the staged question still stands.
    if !matches(&staged) {
        return Err(unknown());
    }
    // Consume: of two redemptions racing for one reference, one rename wins.
    let taken = state.join(DIR).join(format!(
        "{}{}.used-{reference}",
        step.name(),
        scope(binding)
    ));
    if std::fs::rename(&live, &taken).is_err() {
        return Err(UNKNOWN);
    }
    let taken_review = read(&taken);
    let _ = std::fs::remove_file(&taken);
    // What was taken is what is judged: a question staged between the read
    // and the rename is judged on its own contents.
    let review = taken_review?.ok_or(UNKNOWN)?;
    if !matches(&review) {
        return Err(UNKNOWN);
    }
    judge(&review, step, binding, now)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const STEP: Step = Step::OrbitVersionBack;

    fn binding() -> serde_json::Value {
        json!({"requested":"v0.1.2","running":"0.1.3"})
    }

    /// Two items of one Safe (two reviews, two failed attempts) each keep their own question.
    #[test]
    fn questions_for_two_items_of_one_safe_stand_side_by_side() {
        let d = tempfile::tempdir().unwrap();
        let a = json!({"safes_digest": "aa11", "facts": {"pending_id": "pc_1"}});
        let b = json!({"safes_digest": "aa11", "facts": {"pending_id": "pc_2"}});
        let sa = stage(d.path(), Step::ReviewApproval, a.clone(), 100).unwrap();
        let sb = stage(d.path(), Step::ReviewApproval, b.clone(), 100).unwrap();
        redeem(d.path(), Step::ReviewApproval, &sa.reference, &a, 101).unwrap();
        redeem(d.path(), Step::ReviewApproval, &sb.reference, &b, 101).unwrap();
        let c = json!({"safes_digest": "aa11", "facts": {"operation_id": "op1"}});
        let e = json!({"safes_digest": "aa11", "facts": {"operation_id": "op2"}});
        let sc = stage(d.path(), Step::ClearFailedOperation, c.clone(), 100).unwrap();
        let se = stage(d.path(), Step::ClearFailedOperation, e.clone(), 100).unwrap();
        redeem(d.path(), Step::ClearFailedOperation, &sc.reference, &c, 101).unwrap();
        redeem(d.path(), Step::ClearFailedOperation, &se.reference, &e, 101).unwrap();
    }

    /// A question about a second Safe never cancels the first's.
    #[test]
    fn questions_for_two_safes_stand_side_by_side() {
        let d = tempfile::tempdir().unwrap();
        let a = json!({"safes_digest": "aa11", "facts": 1});
        let b = json!({"safes_digest": "bb22", "facts": 1});
        let sa = stage(d.path(), Step::LossBreakerReset, a.clone(), 100).unwrap();
        let sb = stage(d.path(), Step::LossBreakerReset, b.clone(), 100).unwrap();
        redeem(d.path(), Step::LossBreakerReset, &sa.reference, &a, 101).unwrap();
        redeem(d.path(), Step::LossBreakerReset, &sb.reference, &b, 101).unwrap();
        // A reference for one Safe never redeems for the other: it is
        // reported as changed (the Safe list moved), and still stands.
        let sa = stage(d.path(), Step::LossBreakerReset, a.clone(), 100).unwrap();
        assert_eq!(
            redeem(d.path(), Step::LossBreakerReset, &sa.reference, &b, 101),
            Err(CHANGED)
        );
        redeem(d.path(), Step::LossBreakerReset, &sa.reference, &a, 101).unwrap();
    }

    #[test]
    fn a_staged_reference_runs_once() {
        let d = tempfile::tempdir().unwrap();
        let s = stage(d.path(), STEP, binding(), 100).unwrap();
        assert_eq!(s.expires_at, 100 + TTL_S);
        assert_eq!(s.reference.len(), 64);
        redeem(d.path(), STEP, &s.reference, &binding(), 101).unwrap();
        assert_eq!(
            redeem(d.path(), STEP, &s.reference, &binding(), 102),
            Err(UNKNOWN),
            "reused"
        );
    }

    #[test]
    fn a_check_does_not_use_the_reference_up() {
        let d = tempfile::tempdir().unwrap();
        let s = stage(d.path(), STEP, binding(), 100).unwrap();
        assert_eq!(
            check(d.path(), STEP, &s.reference, &binding(), 101),
            Ok(s.clone())
        );
        assert_eq!(
            check(d.path(), STEP, &s.reference, &binding(), 100 + TTL_S),
            Err(EXPIRED)
        );
        redeem(d.path(), STEP, &s.reference, &binding(), 102).unwrap();
        assert_eq!(
            check(d.path(), STEP, &s.reference, &binding(), 103),
            Err(UNKNOWN)
        );
        let again = stage(d.path(), STEP, binding(), 100).unwrap();
        assert_ne!(again.nonce, s.nonce, "every question has its own nonce");
    }

    #[test]
    fn a_wrong_reference_changes_nothing() {
        let d = tempfile::tempdir().unwrap();
        let s = stage(d.path(), STEP, binding(), 100).unwrap();
        assert_eq!(
            redeem(d.path(), STEP, &"0".repeat(64), &binding(), 101),
            Err(UNKNOWN)
        );
        assert_eq!(redeem(d.path(), STEP, "", &binding(), 101), Err(UNKNOWN));
        // The other step's question is a different file.
        assert_eq!(
            redeem(
                d.path(),
                Step::LossBreakerReset,
                &s.reference,
                &binding(),
                101
            ),
            Err(UNKNOWN)
        );
        redeem(d.path(), STEP, &s.reference.to_uppercase(), &binding(), 101).unwrap();
    }

    #[test]
    fn an_expired_reference_is_refused_and_used_up() {
        let d = tempfile::tempdir().unwrap();
        let s = stage(d.path(), STEP, binding(), 100).unwrap();
        assert_eq!(
            redeem(d.path(), STEP, &s.reference, &binding(), 100 + TTL_S),
            Err(EXPIRED)
        );
        assert_eq!(
            redeem(d.path(), STEP, &s.reference, &binding(), 101),
            Err(UNKNOWN)
        );
    }

    #[test]
    fn a_different_request_is_refused() {
        let d = tempfile::tempdir().unwrap();
        let s = stage(d.path(), STEP, binding(), 100).unwrap();
        let other = json!({"requested":"v0.1.1","running":"0.1.3"});
        assert_eq!(
            redeem(d.path(), STEP, &s.reference, &other, 101),
            Err(CHANGED)
        );
    }

    #[test]
    fn a_new_question_replaces_the_old_one() {
        let d = tempfile::tempdir().unwrap();
        let first = stage(d.path(), STEP, binding(), 100).unwrap();
        let second = stage(d.path(), STEP, binding(), 200).unwrap();
        assert_ne!(first.reference, second.reference);
        assert_eq!(
            redeem(d.path(), STEP, &first.reference, &binding(), 201),
            Err(UNKNOWN)
        );
        redeem(d.path(), STEP, &second.reference, &binding(), 201).unwrap();
    }

    /// Review LOW 1: a page question begun for another request (another body) never replaces the
    /// owner's question; each redeems with its own request.
    #[test]
    fn a_question_for_another_page_request_never_replaces_the_owners() {
        let d = tempfile::tempdir().unwrap();
        let page = |request: &str| json!({"safes_digest": "ab", "facts": {"request": request}});
        let owners = stage(d.path(), STEP, page("r-owner"), 100).unwrap();
        let other = stage(d.path(), STEP, page("r-agent"), 150).unwrap();
        redeem(d.path(), STEP, &owners.reference, &page("r-owner"), 201).unwrap();
        redeem(d.path(), STEP, &other.reference, &page("r-agent"), 201).unwrap();
    }

    #[test]
    fn an_edited_review_is_refused() {
        let d = tempfile::tempdir().unwrap();
        let s = stage(d.path(), STEP, binding(), 100).unwrap();
        let p = path(d.path(), STEP, &binding());
        let mut review: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&p).unwrap()).unwrap();
        review["expires_at"] = json!(100 + 10 * TTL_S);
        std::fs::write(&p, review.to_string()).unwrap();
        assert_eq!(
            redeem(d.path(), STEP, &s.reference, &binding(), 101),
            Err(CHANGED)
        );
    }

    /// The combined question is its own step: a reference staged for the plan alone never redeems
    /// it, and the reverse.
    #[test]
    fn the_setup_approval_is_its_own_step() {
        let d = tempfile::tempdir().unwrap();
        let b = json!({"safes_digest": "aa11", "facts": {"bundle": "0x01"}});
        let plan = stage(d.path(), Step::FundingPlanApproval, b.clone(), 100).unwrap();
        let both = stage(d.path(), Step::SetupApproval, b.clone(), 100).unwrap();
        assert_ne!(Step::SetupApproval.name(), Step::FundingPlanApproval.name());
        assert!(check(d.path(), Step::SetupApproval, &plan.reference, &b, 101).is_err());
        assert!(
            check(
                d.path(),
                Step::FundingPlanApproval,
                &both.reference,
                &b,
                101
            )
            .is_err()
        );
        redeem(d.path(), Step::SetupApproval, &both.reference, &b, 101).unwrap();
        assert_eq!(
            redeem(d.path(), Step::SetupApproval, &both.reference, &b, 102),
            Err(UNKNOWN),
            "one nonce, used once"
        );
    }

    #[test]
    fn a_staged_binding_is_found_by_its_scope_and_reference_only() {
        let d = tempfile::tempdir().unwrap();
        let b = json!({"safes_digest": "aa11", "facts": {"denomination": "usdc"}});
        let s = stage(d.path(), Step::SetupApproval, b.clone(), 100).unwrap();
        let scope_only = json!({"safes_digest": "aa11"});
        assert_eq!(
            staged_binding(d.path(), Step::SetupApproval, &scope_only, &s.reference),
            Some(b)
        );
        assert_eq!(
            staged_binding(d.path(), Step::SetupApproval, &scope_only, &"0".repeat(64)),
            None
        );
    }

    #[cfg(feature = "write")]
    #[test]
    fn the_hour_is_the_chat_presentation_hour() {
        assert_eq!(
            TTL_S as u64,
            crate::onboard::headless::PRESENTATION_TTL.as_secs()
        );
    }
}
