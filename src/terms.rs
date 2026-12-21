//! Orbit's Terms, accepted at the first setup step.
//!
//! The acceptance happens before any key exists, so it is held here, in the
//! state dir (`terms-acceptance.json`: version, text hash, method, time, and
//! how it was given; no personal data), and posted ONCE to the billing service's
//! `/v1/terms/acceptance` with the key after the mint. With no billing URL
//! configured, or billing unreachable, it stays queued and a later call with
//! a key tries again. It never blocks setup.
//!
//! The text is bundled in Orbit and versioned ([`VERSION`]); both surfaces
//! show [`TEXT`] verbatim and `text_hash` is the SHA-256 of exactly that
//! text. The billing service holds the same text as `setup_text` for this
//! version in its `config/texts/terms.toml` and accepts only that hash; the
//! two are byte-identical, pinned by [`TEXT_SHA256`] on both sides.
//!
//! The text hash is the identity of what was accepted, never the version
//! number alone: an earlier text ([`EARLIER_TEXTS`]) carried the same number
//! as the Terms this build shows. New Terms are asked at a fresh setup and at
//! the next paid checkout. An install that is already set up and accepted an
//! earlier text is not asked when it upgrades: no banner, no hint.
//!
//! In chat the notice rides on the first thing setup needs from the owner
//! ([`NoticeAction`]): while an access code is asked, sending the code after
//! seeing the notice is the acceptance ([`accept_by_action`]). Where no such
//! action carries it, the owner replies "I accept" ([`accept_from_agent`]).
//! On the page the button is the acceptance.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

// ── The Terms this build shows: the ONE block to change with the words. ──
/// Where this version of the Terms is published.
macro_rules! terms_address {
    () => {
        "https://docs.orbit.dialectic.com/terms/v1"
    };
}
/// Orbit's Privacy Policy.
macro_rules! privacy_address {
    () => {
        "https://docs.orbit.dialectic.com/privacy"
    };
}
/// The Terms version this build shows: billing's positive integer version.
pub const VERSION: u32 = 1;
/// The exact text both surfaces show (hashed as is): byte-identical to
/// billing's `setup_text` for [`VERSION`]. It names the version and carries
/// both addresses.
pub const TEXT: &str = concat!(
    "By accepting, you agree to Orbit's Terms of Service (version 1) and confirm that you don't \
     live in the United States and aren't there now. Terms: ",
    terms_address!(),
    " Privacy Policy, for your information: ",
    privacy_address!()
);
/// SHA-256 of [`TEXT`]; the billing service pins the same value. When the
/// text changes, `terms::tests::setup_terms_hash_is_pinned` fails and prints
/// the value to put here.
pub const TEXT_SHA256: &str = "c0cb5f47ebd7e2a17990b0dac0c84b91106856a20ab49d39330fc4975156d3d0";
/// The hash of each earlier text. They are told apart from the Terms this
/// build shows by hash alone: the first one was also numbered 1 by the builds
/// that showed it, and it is not a version any more. An install that accepted
/// one of these and is already set up is not asked again when it upgrades
/// ([`earlier_stands`]); billing no longer lists them.
pub const EARLIER_TEXTS: &[&str] =
    &["c1bd1f40a7ab041d8a0f822eec5d56f76e97a1e7d2f073fcd8f8a98d260d24af"];
// ── End of the block. ──

/// Where the Terms are published: billing's `url` for [`VERSION`].
pub const URL: &str = terms_address!();
/// Orbit's Privacy Policy, for information; it is in [`TEXT`] too.
pub const PRIVACY_URL: &str = privacy_address!();
/// The page button, exactly.
pub const PAGE_BUTTON: &str = "Accept Terms and continue";
/// What the person replies in chat.
pub const CHAT_REPLY: &str = "I accept";
/// The chat ask that rides with the access-code question (the agent shows
/// [`TEXT`] and this, in the same message).
pub const CHAT_ASK: &str = "To continue, reply \"I accept\".";
/// The chat ask after [`TEXT`] in the first setup question while an access
/// code is asked: sending the code is the acceptance. The owner's exact
/// words (26 Nov 2026).
pub const CHAT_ASK_CODE: &str = "Send your access code to accept Orbit's Terms and continue.";
/// The chat ask after [`TEXT`] once no access code is asked and the notice
/// rides on the first setup answer.
///
/// WORDING PENDING APPROVAL: neither the owner nor counsel has approved this
/// sentence, and no build shows it. [`NoticeAction::FirstSetupAnswer`] does
/// not carry the acceptance yet ([`NoticeAction::carries_acceptance`]), so
/// that question still ends with [`CHAT_ASK`].
pub const CHAT_ASK_FIRST_ANSWER: &str =
    "Answer the question below to accept Orbit's Terms and continue.";

/// Said when the agent passed no reply in which the person accepts.
pub const NEEDS_REPLY: &str = "The Terms weren't accepted: Orbit needs the person's own reply \
     \"I accept\". Show them the Terms and wait for their answer. Nothing was changed.";
/// Said when the version or hash isn't the text this Orbit shows.
/// Said to the owner when their access code is kept and the Terms are still
/// to be accepted (the instruction to the agent is in `next`).
pub const ONE_MORE_STEP: &str = "One more step: please accept Orbit's Terms.";
pub const WRONG_TEXT: &str = "The Terms weren't accepted: they don't match the Terms this Orbit \
     shows. Show the Terms from get_onboarding_status exactly as written. Nothing was changed.";
pub const SAVE_FAILED: &str =
    "Orbit couldn't save the Terms acceptance on this computer. Try again.";
pub const ACCEPTED: &str = "Thanks, the Terms are accepted.";

/// How often a queued acceptance is offered again (seconds); internal pacing
/// of a background retry, not a limit anyone sees.
const RETRY_AFTER_SECS: i64 = 60;
/// Refusals in a row for a key billing doesn't take (401/403) before the
/// re-send drops to one try a day (Security, 20 Dec).
const DEAD_KEY_REFUSALS: u32 = 3;
const DEAD_KEY_EVERY_SECS: i64 = 86_400;

/// SHA-256 of [`TEXT`], lowercase hex.
pub fn text_hash() -> String {
    hash_of(TEXT)
}

/// Whether `hash` is the hash of the Terms this build shows. This, and not
/// the version number, is what "the current Terms" means everywhere.
pub fn is_current_text(hash: &str) -> bool {
    hash.eq_ignore_ascii_case(&text_hash())
}

pub fn hash_of(text: &str) -> String {
    use sha2::Digest as _;
    alloy::hex::encode(sha2::Sha256::digest(text.as_bytes()))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Method {
    Page,
    Agent,
}

/// How an acceptance was given. Kept on this computer only: billing receives
/// [`Method`] and never this ([`Acceptance::wire`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum By {
    /// The owner's own reply in chat ("I accept").
    Reply,
    /// The page's "Accept Terms and continue".
    Button,
    /// The access code, sent after the notice was shown.
    AccessCode,
    /// The first setup answer, given after the notice was shown.
    FirstAnswer,
}

impl By {
    /// What billing is told: the page's button is `page`, everything said
    /// or done in chat is `agent`, as before.
    pub fn method(self) -> Method {
        match self {
            By::Button => Method::Page,
            By::Reply | By::AccessCode | By::FirstAnswer => Method::Agent,
        }
    }
}

impl From<Method> for By {
    /// How a record without `by` was given: the only two ways there were.
    fn from(method: Method) -> Self {
        match method {
            Method::Page => By::Button,
            Method::Agent => By::Reply,
        }
    }
}

/// What is kept locally. The first four fields are what billing receives.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Acceptance {
    pub terms_version: u32,
    pub text_hash: String,
    pub method: Method,
    pub accepted_at: i64,
    /// How it was given. Local only, never sent. A record written before
    /// this field existed has none; [`Acceptance::how`] reads it from
    /// `method`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub by: Option<By>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub posted_at: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_try_at: Option<i64>,
    /// Set when billing answered that it does not hold this text (an earlier
    /// text): the record stays as what this install accepted, and is never
    /// offered to billing again.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub not_sent_at: Option<i64>,
    /// What the last try did, as a code: `no_billing_url`, `no_key`,
    /// `refused:<status>`, `unreachable`, `posted`, `not_sent_again`. Local only.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_outcome: Option<String>,
    /// 401/403 refusals in a row (a key billing no longer takes).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dead_key_refusals: Option<u32>,
    /// The Safe whose key posts this acceptance ([`bound_key`]). Set once.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bound_safe: Option<alloy::primitives::Address>,
    /// The Safe of the paid checkout that asked for this acceptance, if one
    /// did ([`note_checkout_safe`]). Local only.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context_safe: Option<alloy::primitives::Address>,
}

/// How long a checkout's Safe stays the context of an acceptance given after
/// it asked for the Terms.
const CHECKOUT_CONTEXT_SECS: i64 = 3_600;

/// The Safe of the last paid checkout that asked for the Terms, per state dir.
static CHECKOUT_SAFE: std::sync::LazyLock<
    std::sync::Mutex<
        std::collections::BTreeMap<std::path::PathBuf, (alloy::primitives::Address, i64)>,
    >,
> = std::sync::LazyLock::new(Default::default);

/// A paid checkout for `safe` asked for the Terms: an acceptance recorded within the hour is
/// bound to that Safe's key (Security, 21 Dec).
pub fn note_checkout_safe(state_dir: &Path, safe: alloy::primitives::Address, now: i64) {
    CHECKOUT_SAFE
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(state_dir.to_path_buf(), (safe, now));
}

fn checkout_context(state_dir: &Path, now: i64) -> Option<alloy::primitives::Address> {
    CHECKOUT_SAFE
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(state_dir)
        .filter(|(_, at)| (0..=CHECKOUT_CONTEXT_SECS).contains(&(now - at)))
        .map(|(safe, _)| safe)
}

impl Acceptance {
    /// Whether this is an acceptance of the Terms this build shows. The text
    /// hash decides; the number does not (an earlier text had the same one).
    pub fn is_current(&self) -> bool {
        is_current_text(&self.text_hash)
    }
    /// Whether this is an acceptance of an earlier text ([`EARLIER_TEXTS`]).
    pub fn is_earlier(&self) -> bool {
        EARLIER_TEXTS
            .iter()
            .any(|h| self.text_hash.eq_ignore_ascii_case(h))
    }
    /// Whether it still waits to be sent to billing.
    pub fn waits_to_be_sent(&self) -> bool {
        self.posted_at.is_none() && self.not_sent_at.is_none()
    }
    /// How it was given: `by`, or for a record from before that field, the
    /// way its `method` names (a reply in chat, the button on the page).
    pub fn how(&self) -> By {
        self.by.unwrap_or_else(|| self.method.into())
    }
    /// The body of `POST /v1/terms/acceptance` (frozen interface): the four
    /// fields and nothing else. `by` stays on this computer.
    pub fn wire(&self) -> serde_json::Value {
        serde_json::json!({
            "terms_version": self.terms_version,
            "text_hash": self.text_hash,
            "method": self.method,
            // Billing takes an RFC 3339 time, not unix seconds.
            "accepted_at": chrono::DateTime::from_timestamp(self.accepted_at, 0)
                .unwrap_or_default()
                .to_rfc3339_opts(chrono::SecondsFormat::Secs, true),
        })
    }
}

pub fn path(state_dir: &Path) -> PathBuf {
    state_dir.join("terms-acceptance.json")
}

pub fn load(state_dir: &Path) -> Option<Acceptance> {
    std::fs::read(path(state_dir))
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
}

fn save(state_dir: &Path, a: &Acceptance) -> std::io::Result<()> {
    std::fs::create_dir_all(state_dir)?;
    let body = serde_json::to_vec_pretty(a).map_err(std::io::Error::other)?;
    crate::perms::write_private(&path(state_dir), &body)
}

/// Whether the Terms this build shows are accepted on this install.
pub fn accepted_current(state_dir: &Path) -> bool {
    load(state_dir).is_some_and(|a| a.is_current())
}

/// Whether this install accepted an earlier text ([`EARLIER_TEXTS`]).
pub fn accepted_earlier(state_dir: &Path) -> bool {
    load(state_dir).is_some_and(|a| a.is_earlier())
}

/// Whether an earlier acceptance still stands for everything but a paid
/// checkout: the install accepted an earlier text and is already set up
/// (it holds an access key, or its wallet is configured). Such an install is
/// not asked again when it upgrades; [`checkout_gate`] asks at its next plan
/// purchase.
pub fn earlier_stands(settings: &crate::settings::Settings) -> bool {
    (crate::access_code::has_working_key(settings)
        || crate::access_code::has_configured_safe(settings))
        && accepted_earlier(&settings.state_dir())
}

/// Why an acceptance was not recorded.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Refusal {
    NeedsReply,
    WrongText,
    SaveFailed,
}

impl Refusal {
    pub fn message(&self) -> &'static str {
        match self {
            Refusal::NeedsReply => NEEDS_REPLY,
            Refusal::WrongText => WRONG_TEXT,
            Refusal::SaveFailed => SAVE_FAILED,
        }
    }
    pub fn state(&self) -> &'static str {
        match self {
            Refusal::NeedsReply => "terms_reply_needed",
            Refusal::WrongText => "terms_text_mismatch",
            Refusal::SaveFailed => "try_later",
        }
    }
}

/// Record an acceptance of the shown text. The hash must be the one this
/// build shows (and the number with it): an acceptance of other words is not
/// recorded, whatever number it carries. Accepting the same text again keeps
/// the first record.
pub fn accept(
    state_dir: &Path,
    terms_version: u32,
    hash: &str,
    method: Method,
    now: i64,
) -> Result<(), Refusal> {
    accept_as(state_dir, terms_version, hash, method.into(), now)
}

/// [`accept`], naming how it was given; billing's `method` follows from it
/// ([`By::method`]).
fn accept_as(
    state_dir: &Path,
    terms_version: u32,
    hash: &str,
    by: By,
    now: i64,
) -> Result<(), Refusal> {
    if !is_current_text(hash) || terms_version != VERSION {
        return Err(Refusal::WrongText);
    }
    if accepted_current(state_dir) {
        return Ok(());
    }
    // A newer text replacing an acceptance this install already sent keeps the
    // Safe whose key sent it (Security, 20 Dec): attribution doesn't change, and
    // it never falls back to an older key.
    let inherited = load(state_dir)
        .filter(|prev| prev.posted_at.is_some())
        .and_then(|prev| prev.bound_safe);
    save(
        state_dir,
        &Acceptance {
            terms_version: VERSION,
            text_hash: text_hash(),
            method: by.method(),
            accepted_at: now,
            by: Some(by),
            posted_at: None,
            last_try_at: None,
            not_sent_at: None,
            last_outcome: None,
            dead_key_refusals: None,
            bound_safe: inherited,
            context_safe: checkout_context(state_dir, now),
        },
    )
    .map_err(|_| Refusal::SaveFailed)
}

/// Replies that hedge: never an acceptance, whatever else they say.
const HEDGES: [&str; 10] = [
    "not sure",
    "unsure",
    "don't understand",
    "dont understand",
    "do not understand",
    "confused",
    "no idea",
    "i guess",
    "what is",
    "what are",
];
/// Words that refuse, defer or set a condition: one of them anywhere in the
/// reply and it is no acceptance.
const REFUSE: [&str; 30] = [
    "no", "not", "don't", "dont", "never", "nothing", "won't", "wont", "can't", "cant", "cannot",
    "refuse", "nope", "until", "unless", "but", "later", "if", "maybe", "perhaps", "think",
    "first", "wait", "hold", "lawyer", "check", "before", "after", "rather", "yet",
];
/// The only words that may stand beside an agreement in its sentence.
const PLAIN: [&str; 41] = [
    "i", "accept", "yes", "ok", "okay", "sure", "the", "terms", "these", "them", "and", "privacy",
    "policy", "please", "thanks", "thank", "you", "fine", "of", "service", "orbit's", "orbits",
    "orbit", "all", "it", "both", "agree", "read", "have", "i've", "ive", "now", "accepted",
    "agreed", "here", "is", "my", "access", "code", "to", "with",
];

/// The reply, lower-cased, with typographic apostrophes made plain.
fn normalised(user_reply: &str) -> String {
    user_reply.trim().to_lowercase().replace(['’', '‘'], "'")
}

/// The sentences of a normalised reply, each as its words. Words shaped like
/// an access code are left out: a code says nothing about the Terms.
fn sentences(reply: &str) -> impl Iterator<Item = Vec<&str>> {
    reply
        .split(['.', '!', ';', ',', ':', '\n', '—', '–', '(', ')'])
        .map(|clause| {
            clause
                .split(|c: char| !(c.is_alphanumeric() || c == '\'' || c == '-'))
                .map(|w| w.trim_matches(|c| c == '-' || c == '\''))
                .filter(|w| !w.is_empty() && !code_shaped(w))
                .collect()
        })
}

/// Whether a lower-cased word has the shape of an access code, in any way a
/// person may type one: `orb-7k2p-9qxm`, or without the prefix or the hyphens
/// (then only letters and digits, eight or more, with a digit among them, so
/// an ordinary word is never taken for a code).
fn code_shaped(word: &str) -> bool {
    if !word.chars().all(|c| c.is_ascii_alphanumeric() || c == '-') {
        return false;
    }
    let body = || word.chars().filter(char::is_ascii_alphanumeric);
    match word.strip_prefix("orb-") {
        Some(rest) => rest.chars().filter(char::is_ascii_alphanumeric).count() >= 6,
        None => body().count() >= 8 && body().any(|c| c.is_ascii_digit()),
    }
}

/// Whether the person's own reply, as the agent relays it, accepts. It must
/// say one of "I accept", "I agree", "accepted" or "agreed" (any case). A
/// reply with only the access code, an empty reply, a bare "yes", "ok" or
/// "accept", or a refusal does not.
///
/// The sentence that agrees must be plain agreement, and no sentence may
/// refuse, defer, hedge or ask. The access code may stand in the same
/// sentence ("ORB-ABCD-1234 and I accept"); another sentence may carry the
/// person's choice ("chat please"). A bare "accepted" or "agreed" in a
/// sentence about the code ("my code is accepted") says nothing about the
/// Terms and does not count.
pub fn reply_accepts(user_reply: &str) -> bool {
    let r = normalised(user_reply);
    if r.contains('?') || HEDGES.iter().any(|h| r.contains(h)) {
        return false;
    }
    let mut accepted = false;
    for w in sentences(&r) {
        if w.iter().any(|x| REFUSE.contains(x)) {
            return false;
        }
        let says_i = w
            .windows(2)
            .any(|p| p == ["i", "accept"] || p == ["i", "agree"]);
        let says_done =
            w.iter().any(|x| matches!(*x, "accepted" | "agreed")) && !w.contains(&"code");
        if says_i || says_done {
            if !w.iter().all(|x| PLAIN.contains(x)) {
                return false;
            }
            accepted = true;
        }
    }
    accepted
}

/// Whether the person's reply objects: it asks, hedges, refuses, defers or
/// sets a condition. Such a reply is never an acceptance, and an action sent
/// with it does not accept either ([`accept_by_action`]'s callers check it).
pub fn reply_objects(user_reply: &str) -> bool {
    let r = normalised(user_reply);
    r.contains('?')
        || HEDGES.iter().any(|h| r.contains(h))
        || sentences(&r).any(|w| w.iter().any(|x| REFUSE.contains(x)))
}

/// The chat path: the agent passes the person's reply; Orbit decides.
pub fn accept_from_agent(
    state_dir: &Path,
    terms_version: u32,
    hash: &str,
    user_reply: &str,
    now: i64,
) -> Result<(), Refusal> {
    if !reply_accepts(user_reply) {
        return Err(Refusal::NeedsReply);
    }
    accept_as(state_dir, terms_version, hash, By::Reply, now)
}

/// The first thing setup needs from the owner in chat. The Terms notice
/// rides on it: [`TEXT`], then the ask that names the action
/// ([`NoticeAction::chat_ask`]), in the one first question.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NoticeAction {
    /// The access code (`[packages] private_beta`, or a code the server
    /// asked for).
    AccessCode,
    /// The first setup answer, where no access code is asked.
    FirstSetupAnswer,
}

impl NoticeAction {
    /// Whether doing the action, after the notice was shown, is the
    /// acceptance in this build. The access code: yes. The first setup
    /// answer: not yet. Its sentence ([`CHAT_ASK_FIRST_ANSWER`]) awaits
    /// approval, and no setup tool takes the shown hash for that answer;
    /// until both exist the owner replies "I accept" there, as before.
    pub fn carries_acceptance(self) -> bool {
        match self {
            NoticeAction::AccessCode => true,
            NoticeAction::FirstSetupAnswer => false,
        }
    }
    /// The line after [`TEXT`] in the first question.
    pub fn chat_ask(self) -> &'static str {
        match self {
            NoticeAction::AccessCode => CHAT_ASK_CODE,
            NoticeAction::FirstSetupAnswer if self.carries_acceptance() => CHAT_ASK_FIRST_ANSWER,
            NoticeAction::FirstSetupAnswer => CHAT_ASK,
        }
    }
    /// How an acceptance given by this action is recorded.
    pub fn by(self) -> By {
        match self {
            NoticeAction::AccessCode => By::AccessCode,
            NoticeAction::FirstSetupAnswer => By::FirstAnswer,
        }
    }
}

/// The action the notice rides on for this install, from its settings and
/// state: the access code while one is asked, otherwise the first setup
/// answer. With `[packages] private_beta = false` nothing asks for a code,
/// so the notice moves to the first setup question.
pub fn notice_action(settings: &crate::settings::Settings) -> NoticeAction {
    if crate::access_code::needed(settings) {
        NoticeAction::AccessCode
    } else {
        NoticeAction::FirstSetupAnswer
    }
}

/// Record an acceptance given by doing `action`. The caller has made sure
/// the action itself succeeded (the code check answered accepted) and that
/// the owner's reply, when it has one, does not object ([`reply_objects`]).
/// `shown_hash` is the agent's statement that it showed the notice first:
/// the `text_hash` of the question it showed. A hash that is not the one
/// this build shows records nothing, and neither does an action that does
/// not carry the acceptance in this build.
pub fn accept_by_action(
    state_dir: &Path,
    action: NoticeAction,
    shown_hash: &str,
    now: i64,
) -> Result<(), Refusal> {
    if !action.carries_acceptance() {
        return Err(Refusal::NeedsReply);
    }
    accept_as(state_dir, VERSION, shown_hash.trim(), action.by(), now)
}

/// Whether first setup must still ask for the Terms: a blank install (no
/// key, no configured Safe) with this text not accepted, whatever
/// `private_beta` says. A working install is never asked again here.
pub fn needed(settings: &crate::settings::Settings) -> bool {
    settings.packages.terms_gate
        && !crate::access_code::has_working_key(settings)
        && !crate::access_code::has_configured_safe(settings)
        && !accepted_current(&settings.state_dir())
}

/// Whether this install, working or blank, is still to be asked for the
/// Terms outside a checkout: it has no acceptance of the Terms this build
/// shows, and none of an earlier text that still stands
/// ([`earlier_stands`]). Never blocks anything; the page and the agent ask
/// once, quietly.
pub fn not_accepted(settings: &crate::settings::Settings) -> bool {
    settings.packages.terms_gate
        && !accepted_current(&settings.state_dir())
        && !earlier_stands(settings)
}

/// The banner's question for the overview: `accepted` when no page asks for the Terms, `open` while
/// they wait. `None`: an acceptance is on file but couldn't be read, so neither is known.
pub fn overview_state(settings: &crate::settings::Settings) -> Option<&'static str> {
    if !not_accepted(settings) {
        return Some("accepted");
    }
    let state_dir = settings.state_dir();
    match std::fs::read(path(&state_dir)) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Some("open"),
        _ => load(&state_dir).map(|_| "open"),
    }
}

/// Whether a paid checkout asks for the Terms first: any install without an
/// acceptance of the Terms this build shows, an earlier text included.
pub fn checkout_asks(settings: &crate::settings::Settings) -> bool {
    settings.packages.terms_gate && !accepted_current(&settings.state_dir())
}

/// The page's quiet banner, until the Terms are accepted.
pub const PENDING_BANNER: &str = "Please review and accept Orbit's Terms";
/// Said at a paid checkout before the Terms are accepted.
pub const CHECKOUT_FIRST: &str = "Before you choose a paid plan, please accept Orbit's Terms.";
/// The agent's hint on an install that hasn't accepted them.
pub const PENDING_HINT: &str = "Orbit's Terms aren't accepted on this Orbit yet. Ask once, when it \
     fits the conversation: show the person owner_words exactly as written (the link is in it) \
     with chat_ask, and pass their own whole reply to record_terms_reply; never accept for them. \
     Nothing is blocked: trading, exits and protection keep working. Only a paid plan needs the \
     Terms first. Don't ask again if they don't answer.";
/// What start_checkout asks the agent to do while the Terms are pending.
pub const CHECKOUT_NEXT: &str = "Show owner_words to the person exactly as written (the Terms \
     text and link, and the ask to reply \"I accept\"), and wait for their own answer. Pass it \
     whole to record_terms_reply as user_reply, then call start_checkout again with the same \
     tier. Never write \"I accept\" for them. Nothing else is affected: the current plan and \
     everything Orbit does keep working.";

/// Whether `terms_pending` goes on this status read: on every read, the
/// page's and the agent's alike, while the Terms aren't accepted. No
/// one-time state, so every surface answers the same.
pub fn pending_hint(settings: &crate::settings::Settings) -> bool {
    not_accepted(settings)
}

/// `terms_pending` on the status: the hint and what to show.
pub fn pending_hint_json() -> serde_json::Value {
    serde_json::json!({
        "hint": PENDING_HINT,
        "owner_words": TEXT,
        "chat_ask": CHAT_ASK,
        "terms_url": URL,
        "privacy_url": PRIVACY_URL,
        "terms_version": VERSION,
        "text_hash": text_hash(),
        "record_with": "record_terms_reply",
        "blocking": false,
    })
}

/// start_checkout's first check: `Some` (the Terms to accept first) while
/// this install hasn't accepted the current text. The same accept paths
/// as first setup: the page's "Accept Terms and continue", or the person's
/// own "I accept" through record_terms_reply.
pub fn checkout_gate(settings: &crate::settings::Settings) -> Option<serde_json::Value> {
    if !checkout_asks(settings) {
        return None;
    }
    Some(serde_json::json!({
        "needed": true,
        "state": "terms_needed",
        "owner_words": format!("{CHECKOUT_FIRST} {TEXT} {CHAT_ASK}"),
        "terms": status_json(settings),
        "next": CHECKOUT_NEXT,
        "next_action": {"tool": "record_terms_reply", "args": {"user_reply": "<the person's own reply>"}},
    }))
}

/// `terms` on `get_onboarding_status`: what to show and whether to ask.
pub fn status_json(settings: &crate::settings::Settings) -> serde_json::Value {
    serde_json::json!({
        "needed": needed(settings),
        "pending": not_accepted(settings),
        "banner": PENDING_BANNER,
        "accepted": accepted_current(&settings.state_dir()),
        "terms_version": VERSION,
        "terms_url": URL,
        "privacy_url": PRIVACY_URL,
        "owner_words": TEXT,
        "text_hash": text_hash(),
        "button": PAGE_BUTTON,
        // The line actually asked: while the first question asks for the
        // access code, sending the code is the acceptance.
        "chat_ask": if needed(settings) { notice_action(settings).chat_ask() } else { CHAT_ASK },
    })
}

/// What one flush did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Flush {
    NothingQueued,
    NotConfigured,
    NotYet,
    Posted,
    Queued,
    /// Billing does not hold this (earlier) text: it is not offered again.
    NotSentAgain,
}

/// Post a queued acceptance once, with the key, as what it is (its own text
/// hash). A failure keeps it queued for a later call, with one exception: an
/// acceptance of an earlier text that billing answers it does not hold (422
/// `unknown_text`) is not offered again. Nothing here blocks or fails setup,
/// and nothing is shown to anyone.
pub async fn flush(
    http: &reqwest::Client,
    billing_url: Option<&str>,
    api_key: &str,
    state_dir: &Path,
    now: i64,
) -> Flush {
    let Some(mut a) = load(state_dir) else {
        return Flush::NothingQueued;
    };
    if !a.waits_to_be_sent() {
        return Flush::NothingQueued;
    }
    let recent = |every: i64| a.last_try_at.is_some_and(|t| now - t < every && now >= t);
    if recent(RETRY_AFTER_SECS)
        || (a.dead_key_refusals.unwrap_or(0) >= DEAD_KEY_REFUSALS && recent(DEAD_KEY_EVERY_SECS))
    {
        return Flush::NotYet;
    }
    let Some(base) = billing_url.map(str::trim).filter(|u| !u.is_empty()) else {
        note(state_dir, &mut a, now, "no_billing_url");
        return Flush::NotConfigured;
    };
    a.last_try_at = Some(now);
    let _ = save(state_dir, &a);
    let url = format!("{}/v1/terms/acceptance", base.trim_end_matches('/'));
    // The frozen interface sends the key to billing (it introspects it by
    // hash with the curator); only over https or to a loopback address.
    let Some(bearer) = crate::key_scope::wire_bearer(&url, Some(api_key)) else {
        note(state_dir, &mut a, now, "no_billing_url");
        return Flush::NotConfigured;
    };
    let post = |body: serde_json::Value| http.post(&url).bearer_auth(bearer).json(&body).send();
    let first = post(a.wire()).await;
    // Billing refuses a time ahead of its own (this computer's clock was ahead when the Terms
    // were accepted). Sent once more without the time, billing records its own.
    let sent = match first {
        Ok(r) if r.status().as_u16() == 400 => {
            let slug = r
                .json::<serde_json::Value>()
                .await
                .ok()
                .and_then(|v| v["error"].as_str().map(str::to_string));
            if slug.as_deref() != Some("bad_accepted_at") {
                a.dead_key_refusals = None;
                note(state_dir, &mut a, now, "refused:400");
                tracing::info!(status = 400, "terms acceptance kept for later");
                return Flush::Queued;
            }
            let mut body = a.wire();
            if let Some(o) = body.as_object_mut() {
                o.remove("accepted_at");
            }
            post(body).await
        }
        other => other,
    };
    match sent {
        Ok(r) if r.status().is_success() => {
            a.posted_at = Some(now);
            a.dead_key_refusals = None;
            a.last_outcome = Some("posted".into());
            tracing::info!(outcome = "posted", "terms acceptance");
            match save(state_dir, &a) {
                Ok(()) => Flush::Posted,
                Err(_) => Flush::Queued,
            }
        }
        Ok(r) => {
            let status = r.status().as_u16();
            let unknown_text = status == 422
                && r.json::<serde_json::Value>()
                    .await
                    .is_ok_and(|v| v["error"] == "unknown_text");
            // Billing lists only the current text. An earlier one it refuses
            // will be refused every time, so it leaves the queue; the record
            // stays as what this install accepted. The current text refused
            // this way (billing not updated yet) stays queued.
            if unknown_text && !a.is_current() {
                a.not_sent_at = Some(now);
                a.last_outcome = Some("not_sent_again".into());
                if save(state_dir, &a).is_ok() {
                    tracing::info!("terms acceptance of an earlier text is not sent again");
                    return Flush::NotSentAgain;
                }
            }
            a.dead_key_refusals = if matches!(status, 401 | 403) {
                Some(a.dead_key_refusals.unwrap_or(0) + 1)
            } else {
                None
            };
            note(state_dir, &mut a, now, &format!("refused:{status}"));
            tracing::info!(status, "terms acceptance kept for later");
            Flush::Queued
        }
        Err(_) => {
            note(state_dir, &mut a, now, "unreachable");
            tracing::info!("terms acceptance kept for later: billing unreachable");
            Flush::Queued
        }
    }
}

/// Record a try's outcome (codes only; never the key or the text).
fn note(state_dir: &Path, a: &mut Acceptance, now: i64, outcome: &str) {
    a.last_try_at = Some(now);
    a.last_outcome = Some(outcome.to_owned());
    let _ = save(state_dir, a);
    tracing::info!(outcome, "terms acceptance");
}

/// The Safe whose key posts the acceptance (Security, 20 + 21 Dec). The acceptance names no
/// Safe, so this key decides whose acceptance billing records. Only Safes in the current config
/// (`safes`), with the key stored for them now:
/// - the one already bound, and never another once bound;
/// - else a key that existed when the acceptance was given (registered before it): the paid
///   checkout's Safe that asked for it, else the only one, else the most recently registered;
/// - else the first key registered at or after it (the key this setup makes).
///
/// A key that existed at the acceptance always wins over a later one, so a key made after
/// the acceptance never takes it over. A replaced key counts from its replacement.
fn bound_key(
    a: &Acceptance,
    store: &crate::credentials::CredentialStore,
    curator: &str,
    safes: &[alloy::primitives::Address],
) -> Option<(alloy::primitives::Address, String)> {
    let read = |safe: alloy::primitives::Address| {
        store
            .get_for_safe(curator, safe)
            .ok()
            .flatten()
            .map(|(c, _)| (safe, c))
            .filter(|(_, c)| !c.api_key.trim().is_empty())
    };
    if let Some(safe) = a.bound_safe {
        return safes
            .contains(&safe)
            .then(|| read(safe))
            .flatten()
            .map(|(s, c)| (s, c.api_key));
    }
    let live: Vec<_> = safes.iter().filter_map(|s| read(*s)).collect();
    let (before, after): (Vec<_>, Vec<_>) = live
        .into_iter()
        .partition(|(_, c)| c.registered_at_unix < a.accepted_at);
    let chosen = if before.is_empty() {
        after.into_iter().min_by_key(|(_, c)| c.registered_at_unix)
    } else if let Some(hit) = a
        .context_safe
        .and_then(|ctx| before.iter().find(|(s, _)| *s == ctx).cloned())
    {
        Some(hit)
    } else {
        before.into_iter().max_by_key(|(_, c)| c.registered_at_unix)
    };
    chosen.map(|(s, c)| (s, c.api_key))
}

/// [`flush`] for an install: the billing URL from config, the key of the Safe
/// the acceptance is bound to. Quiet when there is nothing to do.
pub async fn flush_for(
    settings: &crate::settings::Settings,
    store: &crate::credentials::CredentialStore,
    curator: &str,
    safes: &[alloy::primitives::Address],
) -> Flush {
    let state_dir = settings.state_dir();
    let Some(mut a) = load(&state_dir).filter(Acceptance::waits_to_be_sent) else {
        return Flush::NothingQueued;
    };
    let now = chrono::Utc::now().timestamp();
    let Some((safe, key)) = bound_key(&a, store, curator, safes) else {
        if !a
            .last_try_at
            .is_some_and(|t| now - t < RETRY_AFTER_SECS && now >= t)
        {
            note(&state_dir, &mut a, now, "no_key");
        }
        return Flush::NotYet;
    };
    if a.bound_safe.is_none() {
        a.bound_safe = Some(safe);
        let _ = save(&state_dir, &a);
    }
    flush(
        &crate::feed::http_client_15s(),
        settings.packages.billing_url(),
        &key,
        &state_dir,
        now,
    )
    .await
}

/// `reliability.terms_acceptance` on health_check while an acceptance waits to
/// be sent: codes and times only (no text for the person). `None` once sent.
pub fn health_json(state_dir: &Path) -> Option<serde_json::Value> {
    let a = load(state_dir).filter(Acceptance::waits_to_be_sent)?;
    Some(serde_json::json!({
        "waiting": true,
        "since": a.accepted_at,
        "last_try_at": a.last_try_at,
        "last_outcome": a.last_outcome,
    }))
}

#[cfg(test)]
#[path = "terms_tests.rs"]
mod tests;
