//! Paid-plan checkout, receipts and invoices with
//! the billing service (`[packages] billing_url`).
//!
//! What the person reads is the billing service's own text (`owner_words`),
//! shown verbatim; `text_hash` is the SHA-256 of exactly those words, and the
//! billing service refuses an acceptance of any other text. Orbit never
//! accepts for the person: the agent passes the person's own reply, and Orbit
//! records it only when that reply itself says "Subscribe and pay".
//!
//! Kept on this computer (`billing-checkout.json`, per Safe and chain): the
//! checkout in progress (its id, plan, the served text and hash, the
//! withdrawal line) and the signed "checkout complete" statement per plan,
//! which check_now carries to the curator. Never the email, the address or
//! the invoice name: those go to the billing service only and are not
//! written here or logged.
//!
//! A billing service that is down or unset never blocks the Free plan, an
//! existing plan, feeds or renewals of a Safe that already holds a statement:
//! checkout waits ("try again shortly"), everything else goes on.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use alloy::primitives::Address;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

/// What the person replies to place the order (chat); the page's pay button
/// starts with the same words.
pub const CONSENT_WORD: &str = "Subscribe and pay";
/// Said before the order ask in chat and under the pay control on the page,
/// for every country. Billing's own line is shown when it sends one; this is
/// Orbit's when it sends none ([`withdrawal_line`]).
pub const WITHDRAWAL_LINE: &str = "By paying, you ask for your plan to start now. If you withdraw \
     within 14 days, you pay only for the days used and we refund the rest.";

/// Billing unreachable or failing: nothing changed, the current plan stays.
pub const BILLING_DOWN: &str = "Plans can't be bought right now. Please try again shortly. \
     Your current plan and your Free plan keep working. Nothing was charged.";
/// Billing refused Orbit's key (401): said as it is, never as "no plan".
pub const BILLING_SIGN_IN: &str = "Orbit couldn't sign in to billing; try again shortly. \
     Nothing was changed.";
/// A reply longer than billing takes. The question stays open.
pub const REPLY_TOO_LONG: &str = "That reply is too long to send. Please answer again in a few \
     words. Nothing was changed.";
/// The checkout the reply or link was for is no longer open.
pub const CHECKOUT_ENDED: &str = "That checkout isn't open any more, so it can't be finished \
     from here. Nothing was changed. Start again to continue.";
/// Billing couldn't take a request for a reason the person can't act on.
pub const BILLING_NOT_TAKEN: &str = "Billing couldn't take that just now. Please try again \
     shortly. Nothing was changed.";
/// Billing is overloaded (503, 429).
pub const BILLING_BUSY: &str = "Billing is busy; try again shortly. Nothing was changed.";
/// A reply that asks a question, isn't sure, sets a condition or says no.
/// The sentence names only the word the open question asks for.
pub const HEDGED_SUBSCRIBE: &str = "To go ahead, reply Subscribe and pay once you're sure.";
pub const HEDGED_CONFIRM: &str = "To go ahead, reply Confirm once you're sure.";

/// The agent passed no reply in which the person orders.
/// Said to the agent (`next`), never to the person.
pub const NEEDS_REPLY: &str = "Not sent: Orbit needs the person's own clear yes to the order \
     question (\"Subscribe and pay\", or a plain yes such as \"yes\" or \"ok\"). Nothing was \
     changed.";
/// No checkout started for this wallet (or it ended).
pub const NO_CHECKOUT: &str = "There's no checkout in progress for this wallet. Start one \
     with start_checkout for the plan the person chose. Nothing was changed.";
/// No access key for this wallet yet.
pub const NO_KEY: &str = "Plans can't be bought from this wallet yet. Finish setup first, \
     then try again. Nothing was charged.";
/// The curator wants a checkout before this payment (403 `checkout_needed`).
pub const CHECKOUT_NEEDED: &str = "Before this payment, please confirm your details for the \
     plan. Nothing was charged, and your current plan and your Free plan keep working.";
/// The person's country isn't open for paid plans (403 `market_closed`).
pub const MARKET_CLOSED: &str =
    "Paid plans aren't available in your country yet. Your Free plan keeps working.";
/// A reply bound to an earlier question (or to none): consent belongs to the
/// latest question only.
/// Said to the agent (`next`), never to the person.
pub const REPLY_OUTDATED: &str =
    "Not sent: that reply was to an earlier question. Nothing was changed.";
/// A closed country, said before anything else is asked (start, or a
/// declared country). Orbit's fallback when billing gave no words.
pub const MARKET_CLOSED_AT_START: &str = MARKET_CLOSED;
/// Billing's slug for a country of residence Orbit isn't offered in (403
/// `excluded_market` at start, `status: excluded_market` on a submit).
pub const EXCLUDED_MARKET: &str = "excluded_market";
/// The words for that answer, when billing gave none.
pub const MARKET_EXCLUDED: &str =
    "Orbit isn't available in your country, so this plan can't be bought. Nothing was charged.";
/// The same, only when the country the person declared is the United States
/// or one of its territories ([`US_AND_TERRITORIES`]).
pub const MARKET_EXCLUDED_US: &str = "Orbit isn't available to people who live in the United \
     States, so this plan can't be bought. Nothing was charged.";
/// The United States and its territories, as two-letter countries.
pub const US_AND_TERRITORIES: [&str; 7] = ["US", "PR", "GU", "VI", "AS", "MP", "UM"];

/// Orbit's own words for an excluded market, when billing gave none. The
/// United States is named only when the country the person declared in this
/// checkout is the United States or one of its territories; a country Orbit
/// doesn't know (the pre-filled one) or any other gets the plain sentence.
pub fn excluded_words(declared: Option<&str>) -> &'static str {
    match declared.and_then(country_code) {
        Some(c) if US_AND_TERRITORIES.contains(&c.as_str()) => MARKET_EXCLUDED_US,
        _ => MARKET_EXCLUDED,
    }
}
/// Billing refused the start as asked (400): never retried with less (the
/// renewal consent or the declared country would be dropped).
pub const START_REFUSED: &str = "Billing couldn't start this checkout; try again shortly. \
     Nothing was charged, and your current plan and your Free plan keep working.";
/// The word the person replies to a country change's question (chat).
pub const CONFIRM_WORD: &str = "Confirm";
/// A country change's question, when billing gave none.
pub const COUNTRY_QUESTION: &str = "Change your country of residence as you asked? Your plan and \
     price stay the same, and nothing is charged. Reply Confirm to save.";
/// The agent passed no reply in which the person confirms the country change.
/// Said to the agent (`next`), never to the person.
pub const COUNTRY_NEEDS_CONFIRM: &str = "Not sent: Orbit needs the person's own clear yes to the \
     country question (\"Confirm\", or a plain yes such as \"yes\" or \"ok\"). Nothing was changed.";
/// Billing can't do a country update on its own (no evidence-only mode).
pub const COUNTRY_NOT_AVAILABLE: &str = "Your country can't be changed here just now. Please try \
     again later. Nothing was changed, and your plan keeps working as before.";
/// A country change to a country where paid plans aren't sold.
pub const COUNTRY_CLOSED: &str = "Paid plans aren't available in that country yet, so your \
     country wasn't changed. Your current plan keeps working as before.";
/// The person said no to the country change.
pub const COUNTRY_NOT_CHANGED: &str = "Your country wasn't changed. Your plan stays as it is.";
/// The receipt, when billing's page has no readable text.
pub const RECEIPT_READY: &str = "Your receipt is ready. You can also open it any time in Orbit: \
     Billing, then Receipt next to the payment.";

/// change_country without the person's own words.
pub const COUNTRY_REPLY_NEEDED: &str = "Not changed: Orbit needs the person's own words asking \
     to update the country they live in. Nothing was changed.";
/// change_country with no paid plan on this wallet.
pub const COUNTRY_NO_PLAN: &str = "There's no running plan to update yet. Nothing was changed.";
/// change_country for a paid plan that has no country on file.
pub const COUNTRY_NOT_ON_FILE: &str = "Your plan is active, but no country is on file for it \
     yet, so there's nothing to change. Orbit asks for your country the next time your plan is \
     bought or renewed with a checkout. Nothing was changed, and your plan keeps working as before.";
/// change_country for a paid plan whose payment billing hasn't recorded yet.
pub const COUNTRY_PAYMENT_RECORDING: &str = "Your latest payment is still being recorded, so \
     your country can't be changed just yet. Please try again in a few minutes. Nothing was \
     changed, and your plan keeps working as before.";
/// change_country to the country already on file.
pub const COUNTRY_UNCHANGED: &str = "That's already the country on file for your plan. \
     Nothing was changed.";
/// The checkout link is offered only after the person's own reply.
pub const LINK_NEEDS_REPLY: &str = "The checkout link comes after the person's own reply to \
     the payment question. Show them the plan details and ask first, then call \
     submit_checkout with their reply. Nothing was changed.";
/// The page's address step (the billing service's words name chat options).
pub const PAGE_NEEDS_ADDRESS: &str = "Your country doesn't match where you're connecting from. \
     Please add your billing address in that country.";
/// The page's re-shown text after the country changed how the price is taxed.
pub const PAGE_TEXT_CHANGED: &str =
    "The plan details changed for the country you chose. Please read them again.";
/// A finished checkout the billing service hasn't confirmed yet.
pub const NOT_CONFIRMED_YET: &str =
    "Your details aren't confirmed yet. Please try again in a moment. Nothing was charged.";
/// No receipt for that payment (not recorded yet, or not this wallet's).
pub const RECEIPT_NOT_FOUND: &str = "There's no receipt for that payment yet. A new payment \
     can take a few minutes to be recorded; try again shortly.";
/// No billing service on this Orbit, so no receipts or invoices.
pub const RECEIPTS_UNAVAILABLE: &str = "Receipts aren't available yet.";
/// The curator asks for a checkout this Orbit can't run (no
/// billing service). Said plainly, never as a loop back to a checkout.
pub const PAID_UNAVAILABLE: &str = "Paid plans can't be bought from this Orbit right now. \
     Your current plan and Free keep working.";
/// The code that goes with [`PAID_UNAVAILABLE`], in tool answers and on the owner page's plan step.
pub const PAID_UNAVAILABLE_CODE: &str = "paid_unavailable";
/// The invoice request was recorded.
pub const INVOICE_REQUESTED: &str = "Thanks. We'll email your invoice.";
/// The invoice form needs both fields.
pub const INVOICE_NEEDS_DETAILS: &str =
    "Please give the name and the postal address for the invoice. Nothing was sent.";

/// Which wallet the checkout is for: the paying Safe and its chain (the key's
/// binding at the billing service).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Scope {
    pub safe: Address,
    pub chain_id: u64,
}

impl Scope {
    fn key(&self) -> String {
        format!(
            "{}:{}",
            self.chain_id,
            format!("{:#x}", self.safe).to_lowercase()
        )
    }
}

/// The checkout in progress, as served. No personal data.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Checkout {
    pub checkout_id: String,
    pub tier: String,
    pub terms_version: u64,
    pub terms_url: String,
    /// The pre-contract text currently shown, and its hash.
    pub owner_words: String,
    pub text_hash: String,
    #[serde(default)]
    pub withdrawal_line: Option<String>,
    /// The hash whose acceptance Orbit posted (the person's reply to it).
    #[serde(default)]
    pub consented_hash: Option<String>,
    pub started_at: i64,
    /// The open question the person's next reply must answer: a
    /// reply is taken only with this id, so a consent always belongs to the
    /// latest question. `None`: no question is open (after needs_address).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub question_id: Option<String>,
    /// Why the checkout runs: a plan payment, or a country update
    /// for the current plan with no payment.
    #[serde(default, skip_serializing_if = "Purpose::is_plan")]
    pub purpose: Purpose,
    /// The plan's signed terms (price, period, token, payee)
    /// when the plan details were shown. The person's "Subscribe and pay" consents
    /// to a payment of exactly these terms, and no others.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shown_terms: Option<crate::onboard::subscribe::QuotedTier>,
    /// A country change's own question (billing's words), asked in place of
    /// the payment question.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub question: Option<String>,
    /// The owner has signed automatic renewal of this plan: the order ask
    /// then also says the payment repeats.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub auto_renew: bool,
}

/// What a checkout is for.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Purpose {
    /// Buying or changing a plan: the payment follows.
    #[default]
    Plan,
    /// The person moved: new evidence for the current plan, nothing to pay.
    CountryChange,
}

impl Purpose {
    fn is_plan(&self) -> bool {
        *self == Purpose::Plan
    }
    pub fn as_str(&self) -> &'static str {
        match self {
            Purpose::Plan => "plan",
            Purpose::CountryChange => "country_change",
        }
    }
}

/// A fresh question id: unique per question, not a secret (the agent sees
/// it); it only binds a reply to the question it answers.
fn new_question_id(checkout_id: &str) -> String {
    use std::sync::atomic::{AtomicU64, Ordering};
    static N: AtomicU64 = AtomicU64::new(0);
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or_default();
    let n = N.fetch_add(1, Ordering::Relaxed);
    let h = crate::terms::hash_of(&format!("{checkout_id}:{nanos}:{n}:{}", std::process::id()));
    format!("q-{}", &h[..16])
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct SafeEntry {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    checkout: Option<Checkout>,
    /// Plan id → the signed statement `{payload, sig}`.
    #[serde(default)]
    attestations: BTreeMap<String, Value>,
    /// The automatic-renewal offer whose answer is awaited (chat).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    renewal_offer: Option<RenewalOffer>,
    /// Plan id → when the person said "no, ask me each time" (unix seconds).
    /// That plan's renewal isn't offered again.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    renewal_declined: BTreeMap<String, i64>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct StoreFile {
    #[serde(default)]
    safes: BTreeMap<String, SafeEntry>,
}

pub fn path(state_dir: &Path) -> PathBuf {
    state_dir.join("billing-checkout.json")
}

fn load_file(state_dir: &Path) -> StoreFile {
    std::fs::read(path(state_dir))
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or_default()
}

fn save_file(state_dir: &Path, f: &StoreFile) -> std::io::Result<()> {
    std::fs::create_dir_all(state_dir)?;
    let body = serde_json::to_vec_pretty(f).map_err(std::io::Error::other)?;
    crate::perms::write_private(&path(state_dir), &body)
}

fn edit(state_dir: &Path, scope: Scope, f: impl FnOnce(&mut SafeEntry)) -> std::io::Result<()> {
    let mut file = load_file(state_dir);
    f(file.safes.entry(scope.key()).or_default());
    save_file(state_dir, &file)
}

pub fn checkout(state_dir: &Path, scope: Scope) -> Option<Checkout> {
    load_file(state_dir)
        .safes
        .get(&scope.key())
        .and_then(|e| e.checkout.clone())
}

fn set_checkout(state_dir: &Path, scope: Scope, c: Option<Checkout>) -> std::io::Result<()> {
    edit(state_dir, scope, |e| e.checkout = c)
}

/// The stored statement for this plan, when it names this Safe, chain and plan.
/// Keep the plan's signed terms shown with this checkout (see
/// [`Checkout::shown_terms`]). Answers the final question, which now names
/// that price; `None` when the checkout is no longer open or wasn't saved.
pub fn set_shown_terms(
    state_dir: &Path,
    scope: Scope,
    checkout_id: &str,
    terms: crate::onboard::subscribe::QuotedTier,
) -> Option<String> {
    let mut c = checkout(state_dir, scope).filter(|c| c.checkout_id == checkout_id)?;
    c.shown_terms = Some(terms);
    let question = question_for(&c);
    set_checkout(state_dir, scope, Some(c)).ok()?;
    Some(question)
}

pub fn attestation_for(state_dir: &Path, scope: Scope, tier: &str) -> Option<Value> {
    load_file(state_dir)
        .safes
        .get(&scope.key())
        .and_then(|e| e.attestations.get(tier).cloned())
        .filter(|a| attestation_matches(a, scope, tier))
}

/// Drop a statement the curator no longer takes (a new checkout is needed).
pub fn forget_attestation(state_dir: &Path, scope: Scope, tier: &str) {
    let _ = edit(state_dir, scope, |e| {
        e.attestations.remove(tier);
    });
}

/// Whether a statement is for this Safe, chain and plan (shape only; the
/// curator verifies the signature).
pub fn attestation_matches(a: &Value, scope: Scope, tier: &str) -> bool {
    let p = &a["payload"];
    let safe_ok = p["safe"]
        .as_str()
        .and_then(|s| s.parse::<Address>().ok())
        .is_some_and(|s| s == scope.safe);
    safe_ok
        && p["chain_id"].as_u64() == Some(scope.chain_id)
        && p["tier"].as_str() == Some(tier)
        && a["sig"].as_str().is_some_and(|s| s.starts_with("0x"))
}

pub(crate) fn store_attestation(state_dir: &Path, scope: Scope, tier: &str, a: &Value) -> bool {
    if !attestation_matches(a, scope, tier) {
        return false;
    }
    edit(state_dir, scope, |e| {
        e.attestations.insert(tier.to_string(), a.clone());
        if e.checkout.as_ref().is_some_and(|c| c.tier == tier) {
            e.checkout = None;
        }
    })
    .is_ok()
}

/// The one closed list of plain yeses, in three parts.
///
/// `YES`: a plain yes to any yes-or-no question Orbit asks; all the
/// automatic-renewal offer takes ([`renewal::read_renewal_reply`]).
pub(crate) const YES: [&str; 6] = ["yes", "yeah", "yep", "ok", "okay", "sure"];
/// Also a yes to the order question and to a country change's question.
const YES_GO_ON: [&[&str]; 4] = [
    &["confirm"],
    &["confirmed"],
    &["go", "ahead"],
    &["do", "it"],
];
/// Also a yes to the order question, and to no other.
const YES_ORDER: [&[&str]; 2] = [&["pay"], &["subscribe"]];
/// The words that may stand before a plain yes ("please go ahead", "great, yes").
const LEAD_IN: [&str; 13] = [
    "please", "pls", "alright", "great", "fine", "good", "sounds", "thanks", "thank", "you",
    "just", "let's", "lets",
];

/// Replies that hedge: never a yes, whatever else they say.
const HEDGES: [&str; 14] = [
    "not sure",
    "unsure",
    "don't understand",
    "dont understand",
    "do not understand",
    "don't get",
    "what is",
    "what's",
    "whats",
    "what am i",
    "what does",
    "confused",
    "no idea",
    "i guess",
];
/// Words that refuse or negate: the one refusal list.
const NEGATORS: [&str; 11] = [
    "no", "not", "don't", "dont", "never", "won't", "wont", "can't", "cant", "cannot", "nope",
];
/// A reply that opens with one of these (or with "do not") is a no.
const OPENS_REFUSING: [&str; 8] = [
    "no", "nope", "don't", "dont", "stop", "cancel", "wait", "never",
];
/// Words that defer, set a condition or change the subject of the yes.
const DEFER: [&str; 39] = [
    "but",
    "later",
    "think",
    "thinking",
    "maybe",
    "perhaps",
    "if",
    "unless",
    "rather",
    "first",
    "hold",
    "wait",
    "yet",
    "tomorrow",
    "next",
    "refuse",
    "should",
    "would",
    "could",
    "might",
    "until",
    "after",
    "before",
    "when",
    "once",
    "soon",
    "check",
    "ask",
    "decide",
    "expensive",
    "instead",
    "cheaper",
    "different",
    "another",
    "other",
    "actually",
    "though",
    "however",
    "except",
];
/// A sentence that opens like a question ("Is it okay to subscribe", "Do I
/// subscribe") is no yes, even without a question mark. "Do it" stays an
/// instruction.
const ASKS: [&str; 17] = [
    "is", "are", "am", "do", "does", "did", "can", "will", "shall", "what", "how", "why", "where",
    "which", "who", "whats", "isn't",
];
/// Question words: anywhere in a reply to the order or country question
/// they make it no yes ("confirm what this costs").
const WONDERS: [&str; 8] = [
    "what", "how", "why", "where", "which", "who", "whats", "whether",
];
/// The only words that may stand beside a plain yes. "Okay, I'm sending it
/// now: Confirm" and "Okay, just the word: Confirm" are plain too.
const PLAIN: [&str; 54] = [
    "sending",
    "here",
    "word",
    "my",
    "reply",
    "answer",
    "is",
    "that's",
    "alright",
    "subscribe",
    "pay",
    "confirm",
    "yes",
    "yeah",
    "yep",
    "ok",
    "okay",
    "k",
    "sure",
    "please",
    "pls",
    "me",
    "now",
    "i",
    "i'm",
    "im",
    "i'd",
    "i'll",
    "want",
    "to",
    "agree",
    "go",
    "ahead",
    "let's",
    "lets",
    "and",
    "the",
    "plan",
    "basic",
    "pro",
    "it",
    "do",
    "thanks",
    "thank",
    "you",
    "great",
    "fine",
    "then",
    "so",
    "just",
    "understand",
    "understood",
    "good",
    "sounds",
];
/// Words of the refund or Terms line: a sentence with one of them (and no
/// consent word) acknowledges that line, and its "no" or "can't" is no refusal.
const ACK: [&str; 10] = [
    "refund",
    "refunds",
    "no-refund",
    "withdraw",
    "withdrawal",
    "14",
    "14-day",
    "terms",
    "days",
    "day",
];

/// The question a reply answers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Asked {
    /// A plan checkout's order question ("To order, reply Subscribe and pay.").
    Order,
    /// A country change's question ("Reply Confirm to save.").
    CountryChange,
}

/// How the person's own reply to the open question reads.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reading {
    /// A clear yes to that question.
    Yes,
    /// A question, a doubt, a condition, a deferral or a no: never a yes.
    NotSure,
    /// Neither: nothing in it answers the question (a country or an email
    /// alone, another subject).
    Unanswered,
}

/// What the open checkout sells: a reply to its order question that names
/// another plan or another amount is not a clear yes to it.
#[derive(Debug, Clone, Copy)]
pub struct Open<'a> {
    /// The checkout's plan (`basic`, `pro`).
    pub tier: &'a str,
    /// The price shown with the checkout, as shown ("0.02"), when known.
    pub price: Option<&'a str>,
    /// The payment period shown with the checkout, when known.
    pub period_s: Option<u64>,
}

/// The plan names a reply may use.
const TIERS: [&str; 3] = ["free", "basic", "pro"];

/// Whether a lower-cased piece of a reply is an email address and nothing
/// else. An address whose last label is itself a word that holds back
/// ("…@x.com.no", which may be "…@x.com. No") is not taken for one.
fn is_email(piece: &str) -> bool {
    let Some((local, domain)) = piece.split_once('@') else {
        return false;
    };
    let labels: Vec<&str> = domain.split('.').collect();
    let last = labels.last().copied().unwrap_or_default();
    !local.is_empty()
        && local
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "._%+-".contains(c))
        && labels.len() >= 2
        && labels
            .iter()
            .all(|l| !l.is_empty() && l.chars().all(|c| c.is_ascii_alphanumeric() || c == '-'))
        && last.len() >= 2
        && last.chars().all(|c| c.is_ascii_alphabetic())
        && !(NEGATORS.contains(&last)
            || OPENS_REFUSING.contains(&last)
            || DEFER.contains(&last)
            || WONDERS.contains(&last))
}

/// The reply, lower-cased, typographic apostrophes made plain, and email
/// addresses left out: an address says nothing about the question, and its
/// dots would split it into sentences. Only a piece that is an address and
/// nothing else is left out ([`is_email`]); pieces end at a space and at
/// `, ; : ( ) < > ! ?`, so a word glued to an address ("ab@x.com,no") stays
/// and is read.
fn normalised(user_reply: &str) -> String {
    let lowered = user_reply.to_lowercase().replace(['’', '‘'], "'");
    let mut out = String::with_capacity(lowered.len());
    let mut piece = String::new();
    for c in lowered.chars().chain([' ']) {
        if c.is_whitespace() || ",;:()<>!?".contains(c) {
            let bare = piece.trim_end_matches('.');
            if !is_email(bare) {
                out.push_str(&piece);
            } else if bare.len() < piece.len() {
                out.push('.');
            }
            piece.clear();
            out.push(c);
        } else {
            piece.push(c);
        }
    }
    out.trim().to_string()
}

/// The numbers written in a normalised reply ("0.02", "0,02", "30", the 14
/// of "14-day").
fn numbers(r: &str) -> Vec<f64> {
    let c: Vec<char> = r.chars().collect();
    let mut found = Vec::new();
    let mut i = 0;
    while i < c.len() {
        if !c[i].is_ascii_digit() {
            i += 1;
            continue;
        }
        let mut n = String::new();
        while i < c.len()
            && (c[i].is_ascii_digit()
                || (matches!(c[i], '.' | ',') && c.get(i + 1).is_some_and(char::is_ascii_digit)))
        {
            n.push(if c[i] == ',' { '.' } else { c[i] });
            i += 1;
        }
        // A number Orbit can't read is no number of this checkout.
        found.push(n.parse().unwrap_or(f64::NAN));
    }
    found
}

/// A normalised reply that speaks of something other than the open checkout:
/// it names a plan that isn't the checkout's, or a number that is neither
/// its price, nor its period, nor the 14 days of the withdrawal line.
fn reply_contradicts(r: &str, open: &Open<'_>) -> bool {
    if words(r)
        .iter()
        .any(|w| TIERS.contains(w) && *w != open.tier.to_lowercase())
    {
        return true;
    }
    let period = open.period_s.map(|s| match s {
        s if s % 86400 == 0 => s / 86400,
        s if s % 3600 == 0 => s / 3600,
        s => s,
    });
    let known = [
        Some(14.0),
        open.price
            .and_then(|p| p.trim().replace(',', ".").parse().ok()),
        period.map(|p| p as f64),
    ];
    numbers(r)
        .iter()
        .any(|n| !known.iter().flatten().any(|k: &f64| (k - n).abs() < 1e-9))
}

/// The words of a piece of a normalised reply.
fn words(t: &str) -> Vec<&str> {
    t.split(|c: char| !(c.is_alphanumeric() || c == '\'' || c == '-'))
        .map(|w| w.trim_matches(|c| c == '-' || c == '\''))
        .filter(|w| !w.is_empty())
        .collect()
}

/// The sentences of a normalised reply, each as its words.
fn sentences(r: &str) -> Vec<Vec<&str>> {
    r.split(['.', '!', '?', ';', ',', ':', '\n', '—', '–', '(', ')'])
        .map(words)
        .filter(|w| !w.is_empty())
        .collect()
}

/// A sentence with a word that only a consent uses.
fn has_consent_word(w: &[&str]) -> bool {
    w.iter()
        .any(|x| matches!(*x, "subscribe" | "confirm" | "confirmed"))
}

/// A normalised reply that can never be a yes: it asks, doubts, defers, sets
/// a condition or refuses. A "no" or "can't" inside an acknowledgement of the
/// refund line ("I understand I can't get a refund") is no refusal; one in a
/// sentence with a consent word ("don't subscribe and pay") always is.
fn reply_holds_back(r: &str) -> bool {
    if reply_unsure(r) {
        return true;
    }
    let all = words(r);
    let first = all.first().copied().unwrap_or_default();
    if OPENS_REFUSING.contains(&first) || (first == "do" && all.get(1) == Some(&"not")) {
        return true;
    }
    sentences(r).iter().any(|w| {
        let do_it = w[0] == "do" && w.get(1) == Some(&"it");
        let refuses = w
            .iter()
            .any(|x| NEGATORS.contains(x) || matches!(*x, "stop" | "cancel"));
        let acknowledges = !has_consent_word(w) && w.iter().any(|x| ACK.contains(x));
        w.iter().any(|x| DEFER.contains(x) || WONDERS.contains(x))
            || (ASKS.contains(&w[0]) && !do_it)
            || (refuses && !acknowledges)
    })
}

/// Read the person's own reply to the open question.
///
/// A clear yes is one of two things, and never a reply that holds back
/// ([`reply_holds_back`]):
/// - the words the question asks for, anywhere in the reply and in any case,
///   with whatever else around them (a country, an email address, "yes",
///   "please"): "subscribe and pay" for an order, "confirm" or "confirmed"
///   for a country change;
/// - a plain yes from the closed list ([`YES`], [`YES_GO_ON`], and for an
///   order [`YES_ORDER`]) that opens the reply (after courtesy words at
///   most), with nothing but the plain words of [`PLAIN`] in the rest of it.
///   An email address may stand beside it; a country name may not ("yes,
///   Switzerland" is asked again: Orbit has no list of country names).
///
/// With `open` (an order), a reply that names another plan or another
/// amount than the open checkout's ([`reply_contradicts`]) is no clear yes
/// either, whatever else it says: the question is asked again.
///
/// The email and the country are never read from here: they come from the
/// tool's own arguments.
pub fn read_reply(user_reply: &str, asked: Asked, open: Option<&Open<'_>>) -> Reading {
    let r = normalised(user_reply);
    if reply_holds_back(&r) {
        return Reading::NotSure;
    }
    if open.is_some_and(|o| reply_contradicts(&r, o)) {
        return Reading::Unanswered;
    }
    let said = sentences(&r);
    let own: &[&[&str]] = match asked {
        Asked::Order => &[&["subscribe", "and", "pay"]],
        Asked::CountryChange => &[&["confirm"], &["confirmed"]],
    };
    let says_own = said
        .iter()
        .any(|w| own.iter().any(|p| w.windows(p.len()).any(|x| x == *p)));
    if says_own {
        return Reading::Yes;
    }
    let all = words(&r);
    let lead = all
        .iter()
        .position(|w| !LEAD_IN.contains(w))
        .map_or(&[][..], |i| &all[i..]);
    let order_only: &[&[&str]] = match asked {
        Asked::Order => &YES_ORDER,
        Asked::CountryChange => &[],
    };
    let opens_yes = YES.iter().any(|y| lead.first() == Some(y))
        || YES_GO_ON
            .iter()
            .chain(order_only)
            .any(|p| lead.starts_with(p));
    // A bare yes pays: beside it only the closed list counts as plain (no
    // country name, no sentence about the refund line, nothing else).
    // A number that got here is the open checkout's own price or period.
    let plain = all.iter().all(|x| {
        PLAIN.contains(x)
            || *x == "confirmed"
            || (open.is_some() && x.chars().all(|c| c.is_ascii_digit()))
    });
    if opens_yes && plain {
        Reading::Yes
    } else {
        Reading::Unanswered
    }
}

/// Whether the person's own reply places an order, whatever the checkout.
#[cfg(test)]
pub fn reply_consents(user_reply: &str) -> bool {
    read_reply(user_reply, Asked::Order, None) == Reading::Yes
}

/// Whether the person's own reply confirms a country change ([`read_reply`]).
#[cfg(test)]
pub fn reply_confirms(user_reply: &str) -> bool {
    read_reply(user_reply, Asked::CountryChange, None) == Reading::Yes
}

/// A reply that asks a question, says the person isn't sure, sets a
/// condition or says no is no yes, whatever word it also has ("I'm not sure
/// what I'm confirming… Confirm").
pub fn reply_hedged(user_reply: &str) -> bool {
    reply_holds_back(&normalised(user_reply))
}

/// The reply asks something or says the person isn't sure (`r` lower case).
fn reply_unsure(r: &str) -> bool {
    r.contains('?') || HEDGES.iter().any(|h| r.contains(h))
}

/// The line a plan checkout shows before the order ask (chat) and under the
/// pay control (page): billing's own when it sent one, Orbit's otherwise.
/// The one place that decides it; no country is looked at here.
pub fn withdrawal_line(billing_line: Option<&str>) -> &str {
    billing_line
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .unwrap_or(WITHDRAWAL_LINE)
}

/// A payment period in words ("30 days"), as the plan details say it.
fn period_words(period_s: u64) -> String {
    match period_s {
        86400 => "day".into(),
        s if s % 86400 == 0 => format!("{} days", s / 86400),
        s if s % 3600 == 0 => format!("{} hours", s / 3600),
        s => format!("{s} seconds"),
    }
}

/// The order ask in chat. The amount is the plan's signed price as shown
/// with this checkout; without it (the price couldn't be read) the ask names
/// only the reply. The payment is said to repeat only when the owner has
/// signed automatic renewal of this plan.
pub fn order_ask(
    terms: Option<&crate::onboard::subscribe::QuotedTier>,
    auto_renew: bool,
) -> String {
    let mut ask = format!("To order, reply {CONSENT_WORD}.");
    if let Some(t) = terms {
        ask.push_str(&format!(
            " You will pay {} {} now",
            t.amount_human, t.token_symbol
        ));
        if auto_renew {
            ask.push_str(&format!(
                ", and every {} until you stop",
                period_words(t.period_s)
            ));
        }
        ask.push('.');
    }
    ask
}

/// The chat's final payment question: the withdrawal line, then the order ask.
pub fn final_question(
    billing_line: Option<&str>,
    terms: Option<&crate::onboard::subscribe::QuotedTier>,
    auto_renew: bool,
) -> String {
    format!(
        "{}\n\n{}",
        withdrawal_line(billing_line),
        order_ask(terms, auto_renew)
    )
}

/// The final question for this checkout. A country update pays nothing: its
/// own question (billing's words), no order ask and no withdrawal line.
pub fn question_for(c: &Checkout) -> String {
    shown(&question_as_kept(c)).into_owned()
}

fn question_as_kept(c: &Checkout) -> String {
    match c.purpose {
        Purpose::Plan => final_question(
            c.withdrawal_line.as_deref(),
            c.shown_terms.as_ref(),
            c.auto_renew,
        ),
        Purpose::CountryChange => c
            .question
            .clone()
            .filter(|q| !q.trim().is_empty())
            .unwrap_or_else(|| COUNTRY_QUESTION.into()),
    }
}

// ── Automatic renewal, offered before the plan details ──────────────────────

/// The automatic-renewal offer whose answer is awaited: the plan, and the
/// plan's signed price and period as the person was shown them.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RenewalOffer {
    pub tier: String,
    /// The plan's signed price for one period, as its quote states it. This
    /// is the maximum the consent names; Orbit never picks another number.
    pub max_price_per_period: String,
    pub period_s: u64,
    /// A reply is taken only with this id.
    pub question_id: String,
    /// The other plan a signed consent names now (the signature replaces it).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub replaces: Option<String>,
}

#[cfg(feature = "write")]
mod renewal;
#[cfg(feature = "write")]
pub use renewal::*;

/// What a `needs_acceptance` answer asks for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Ask {
    /// New pre-contract text (the declared country is taxed differently):
    /// show it and ask again.
    NewText,
    /// The withdrawal line is needed for the declared country: ask the final
    /// question again with it.
    Line(String),
    /// The acceptance wasn't on file: ask again.
    Again,
}

/// The pre-contract text always carries the Terms link; the billing service's
/// short messages never do. A message with a second paragraph carries the
/// withdrawal line there.
pub fn needs_acceptance_kind(owner_words: &str, terms_url: &str) -> Ask {
    if !terms_url.is_empty() && owner_words.contains(terms_url) {
        return Ask::NewText;
    }
    match owner_words.rsplit_once("\n\n") {
        Some((_, line)) if !line.trim().is_empty() => Ask::Line(line.trim().to_string()),
        _ => Ask::Again,
    }
}

pub fn hash_of(text: &str) -> String {
    crate::terms::hash_of(text)
}

/// The most Orbit reads of one billing answer. Billing's answers are a few
/// kilobytes (a receipt page is the largest); a body past this is not one.
const BILLING_BODY_CAP: usize = 256 * 1024;

/// A character never shown from a text the billing service sent: an ASCII
/// or C1 control other than newline and tab, or a character that overrides
/// the direction text is laid out in. No text billing writes has one, so
/// for its real words this changes nothing.
fn never_shown(c: char) -> bool {
    (c.is_ascii_control() && c != '\n' && c != '\t')
        || ('\u{80}'..='\u{9f}').contains(&c)
        || matches!(
            c,
            '\u{061C}' | '\u{200E}' | '\u{200F}' | '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}'
        )
}

/// A text from the billing service as it is shown, without the characters
/// that are [`never_shown`]. Only for showing: `text_hash` is the hash of the
/// words as billing sent them, so the words are checked, kept and accepted
/// as received, and this is applied to what leaves for the person.
pub fn shown(text: &str) -> std::borrow::Cow<'_, str> {
    if text.contains(never_shown) {
        text.chars()
            .filter(|c| !never_shown(*c))
            .collect::<String>()
            .into()
    } else {
        text.into()
    }
}

/// [`shown`] for every text in an answer.
fn shown_answer(mut v: Value) -> Value {
    fn walk(v: &mut Value) {
        match v {
            Value::String(s) => {
                if s.contains(never_shown) {
                    *s = shown(s).into_owned();
                }
            }
            Value::Array(a) => a.iter_mut().for_each(walk),
            Value::Object(o) => o.values_mut().for_each(walk),
            _ => {}
        }
    }
    walk(&mut v);
    v
}

/// Why a billing call didn't answer the question.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Fail {
    /// Unreachable, slow, or failing on its side: try again shortly.
    Down,
    /// Overloaded (503, 429): try again shortly.
    Busy,
    /// It said no, with its own slug and plain words.
    Refused {
        status: u16,
        error: String,
        owner_words: Option<String>,
    },
    /// The key may not go to this address (not https or loopback).
    KeyNotSent,
}

impl Fail {
    /// Billing refused Orbit's key: unknown, revoked or expired.
    fn sign_in(&self) -> bool {
        match self {
            Fail::Refused { status: 401, .. } => true,
            Fail::Refused {
                status: 403, error, ..
            } => error == "key_revoked",
            _ => false,
        }
    }
    /// The checkout (or one of its links) has ended, or isn't this Safe's.
    fn ended(&self) -> bool {
        matches!(
            self,
            Fail::Refused {
                status: 404 | 410,
                ..
            }
        )
    }
    fn slug(&self) -> &str {
        match self {
            Fail::Refused { error, .. } => error,
            _ => "",
        }
    }

    /// The words to show for this failure.
    pub fn words(&self) -> String {
        match self {
            Fail::Down | Fail::KeyNotSent => BILLING_DOWN.into(),
            Fail::Busy => BILLING_BUSY.into(),
            // Billing's words for a refused key would read as a verdict on
            // the plan; it is a sign-in problem.
            _ if self.sign_in() => BILLING_SIGN_IN.into(),
            _ if self.slug() == "too_long" => REPLY_TOO_LONG.into(),
            _ if self.slug() == "bad_accepted_at" => BILLING_NOT_TAKEN.into(),
            _ if self.ended() => CHECKOUT_ENDED.into(),
            Fail::Refused { owner_words, .. } => owner_words
                .clone()
                .filter(|w| !w.trim().is_empty())
                .unwrap_or_else(|| BILLING_NOT_TAKEN.into()),
        }
    }
    /// The answer for this failure: plain words and the one next step. `free_kept` is said only
    /// where the plan could not be bought (billing down or busy), never for a request billing
    /// did not take.
    fn answer(&self) -> Value {
        match self {
            _ if self.sign_in() => json!({
                "state": "try_later", "reason": "billing_sign_in", "owner_words": self.words(),
                "next": "Nothing was changed. Try the same call again shortly; if it keeps \
                         answering this, tell the person owner_words.",
            }),
            Fail::Busy => json!({
                "state": "try_later", "reason": "billing_busy", "owner_words": self.words(),
                "free_kept": true,
            }),
            _ if self.slug() == "too_long" => json!({
                "state": "reply_needed", "reason": "too_long", "owner_words": self.words(),
                "next": "Nothing was sent. Tell the person owner_words and ask for a shorter \
                         reply in their own words.",
            }),
            _ if self.slug() == "bad_accepted_at" => json!({
                "state": "try_later", "reason": "clock", "owner_words": self.words(),
                "next": "Nothing was changed. This computer's date and time look wrong to \
                         billing: check them, then make the same call again.",
            }),
            _ if self.ended() => json!({
                "state": "expired", "reason": "checkout_ended", "owner_words": self.words(),
                "next": "Nothing was changed. Call start_checkout again for the plan: it says \
                         at once if the details were already confirmed, and starts a new \
                         checkout otherwise.",
            }),
            Fail::Refused { error, .. } => json!({
                "state": "refused", "reason": error, "owner_words": self.words(),
                "next": "Tell the person owner_words. Nothing was changed.",
            }),
            _ => json!({"state": "try_later", "owner_words": self.words(), "free_kept": true}),
        }
    }

    /// [`Self::answer`] for a checkout that is open on this computer. An ended checkout is
    /// dropped and `next` names the call that starts its kind again; a refused reply keeps the
    /// question open and returns it with its `question_id`.
    fn answer_for(&self, state_dir: &Path, scope: Scope, c: &Checkout) -> Value {
        let mut v = self.answer();
        let country_change = c.purpose == Purpose::CountryChange;
        if self.ended() {
            let _ = set_checkout(state_dir, scope, None);
            if country_change {
                v["next"] = json!(
                    "Nothing was changed. If the person still wants the change, call \
                     change_country again with their own words."
                );
            }
        } else if matches!(self.slug(), "too_long" | "bad_accepted_at") {
            v["final_question"] = json!(question_for(c));
            v["question_id"] = json!(c.question_id);
            v["next"] = json!(if self.slug() == "too_long" {
                "Nothing was sent and the question is still open. Tell the person owner_words, \
                 ask final_question again, and call submit_checkout with their shorter reply \
                 and this same question_id."
            } else {
                "Nothing was changed and the question is still open. This computer's date and \
                 time look wrong to billing: check them, then call submit_checkout again with \
                 the person's reply and this same question_id."
            });
        }
        v
    }
}

/// The one curator whose key the billing service takes (it introspects it).
pub const BILLING_CURATOR: &str = "dialectic";

/// The key sent to billing: the Dialectic key stored for exactly this Safe.
/// Never another curator's key, never a package's leftover key; `None` means
/// "finish setup first".
pub fn billing_key_from(
    store: &crate::credentials::CredentialStore,
    scope: Scope,
) -> Option<String> {
    store
        .key_for_safe(BILLING_CURATOR, scope.safe)
        .map(|k| k.api_key)
        .filter(|k| !k.trim().is_empty())
}

/// The billing service, reached with the Safe's key. Its address is only
/// ever the configured `[packages] billing_url`, never one from a package.
pub struct Billing<'a> {
    http: &'a reqwest::Client,
    base: String,
    key: &'a str,
}

impl<'a> Billing<'a> {
    /// `None` when no billing service is configured.
    pub fn new(http: &'a reqwest::Client, base: Option<&str>, key: &'a str) -> Option<Self> {
        let base = base.map(str::trim).filter(|u| !u.is_empty())?;
        Some(Self {
            http,
            base: base.trim_end_matches('/').to_string(),
            key,
        })
    }

    pub fn base(&self) -> &str {
        &self.base
    }

    async fn send(
        &self,
        method: reqwest::Method,
        path: &str,
        body: Option<&Value>,
    ) -> Result<(u16, String), Fail> {
        let url = format!("{}{path}", self.base);
        // The frozen interface sends the key to billing (it introspects it by
        // hash with the curator); only over https or to a loopback address.
        let Some(bearer) = crate::key_scope::wire_bearer(&url, Some(self.key)) else {
            return Err(Fail::KeyNotSent);
        };
        let mut req = self.http.request(method, &url).bearer_auth(bearer);
        if let Some(b) = body {
            req = req.json(b);
        }
        let resp = req.send().await.map_err(|_| Fail::Down)?;
        let status = resp.status().as_u16();
        let text = crate::feed::text_capped(resp, BILLING_BODY_CAP)
            .await
            .map_err(|_| Fail::Down)?;
        if (200..300).contains(&status) {
            return Ok((status, text));
        }
        if status == 429 || status == 503 {
            tracing::info!(status, "billing service busy");
            return Err(Fail::Busy);
        }
        if status >= 500 {
            tracing::info!(status, "billing service unavailable");
            return Err(Fail::Down);
        }
        let v: Value = serde_json::from_str(&text).unwrap_or(Value::Null);
        Err(Fail::Refused {
            status,
            error: v["error"].as_str().unwrap_or("refused").to_string(),
            owner_words: v["owner_words"].as_str().map(|w| shown(w).into_owned()),
        })
    }

    async fn json(
        &self,
        method: reqwest::Method,
        path: &str,
        body: Option<&Value>,
    ) -> Result<Value, Fail> {
        let (_, text) = self.send(method, path, body).await?;
        serde_json::from_str::<Value>(&text)
            .ok()
            .filter(Value::is_object)
            .ok_or(Fail::Down)
    }

    /// `POST /v1/checkout/start {tier, country?, auto_renew?: {max_price}}`.
    /// `country`: the country the person said they live in, which
    /// billing checks before anything else is asked. `auto_renew`:
    /// the owner's signed renewal consent, so the text says it renews.
    /// Never retried without them: a start billing refuses is refused here.
    pub async fn start(&self, tier: &str, opts: &StartOpts) -> Result<Value, Fail> {
        let mut body = json!({"tier": tier});
        if let Some(c) = opts.country.as_deref() {
            body["country"] = json!(c);
        }
        if let Some(max) = opts.auto_renew_max.as_deref() {
            body["auto_renew"] = json!({"max_price": max});
        }
        // Billing's evidence-only country change is asked for by
        // name (it was never sent before, so billing ran a plan checkout).
        if opts.purpose == Purpose::CountryChange {
            body["purpose"] = json!("country_change");
        }
        self.json(reqwest::Method::POST, "/v1/checkout/start", Some(&body))
            .await
    }

    /// `POST /v1/terms/acceptance` for the pre-contract text served for a checkout.
    pub async fn accept(
        &self,
        terms_version: u64,
        text_hash: &str,
        method: &str,
        now: i64,
    ) -> Result<(), Fail> {
        let at = chrono::DateTime::from_timestamp(now, 0)
            .unwrap_or_default()
            .to_rfc3339_opts(chrono::SecondsFormat::Secs, true);
        let mut body = json!({
            "terms_version": terms_version,
            "text_hash": text_hash,
            "method": method,
            "accepted_at": at,
        });
        let path = "/v1/terms/acceptance";
        match self.send(reqwest::Method::POST, path, Some(&body)).await {
            // This computer's clock is ahead of billing's. The acceptance is being made now, so
            // it is sent once more without a time and billing records its own.
            Err(Fail::Refused {
                status: 400, error, ..
            }) if error == "bad_accepted_at" => {
                if let Some(o) = body.as_object_mut() {
                    o.remove("accepted_at");
                }
                self.send(reqwest::Method::POST, path, Some(&body))
                    .await
                    .map(|_| ())
            }
            other => other.map(|_| ()),
        }
    }

    pub async fn submit(&self, body: &Value) -> Result<Value, Fail> {
        self.json(reqwest::Method::POST, "/v1/checkout/submit", Some(body))
            .await
    }

    pub async fn link(&self, checkout_id: &str) -> Result<Value, Fail> {
        self.json(
            reqwest::Method::POST,
            "/v1/checkout/link",
            Some(&json!({"checkout_id": checkout_id})),
        )
        .await
    }

    /// The latest statement for the key's Safe; `None` when there is none.
    pub async fn attestation(&self) -> Result<Option<Value>, Fail> {
        match self
            .json(reqwest::Method::GET, "/v1/attestation", None)
            .await
        {
            Ok(v) => Ok(Some(v)),
            Err(Fail::Refused { status: 404, .. }) => Ok(None),
            Err(e) => Err(e),
        }
    }

    /// The receipt page; `None` when there's no such payment for this Safe.
    pub async fn receipt(
        &self,
        chain_id: u64,
        tx_hash: &str,
        log_index: u64,
    ) -> Result<Option<String>, Fail> {
        let path = format!(
            "/v1/documents/receipt?chain_id={chain_id}&tx_hash={}&log_index={log_index}",
            tx_hash.trim().to_lowercase()
        );
        match self.send(reqwest::Method::GET, &path, None).await {
            Ok((_, html)) => Ok(Some(html)),
            Err(Fail::Refused { status: 404, .. }) => Ok(None),
            Err(e) => Err(e),
        }
    }

    pub async fn invoice(&self, body: &Value) -> Result<(), Fail> {
        self.send(
            reqwest::Method::POST,
            "/v1/documents/invoice-request",
            Some(body),
        )
        .await
        .map(|_| ())
    }
}

/// What a checkout start carries besides the plan.
#[derive(Debug, Clone, Default)]
pub struct StartOpts {
    /// Two letters, upper case: the country the person said they live in.
    pub country: Option<String>,
    /// The owner's signed maximum per period, when renewal is on for this plan.
    pub auto_renew_max: Option<String>,
    pub purpose: Purpose,
}

/// A two-letter country as typed ("de", " AT ") → "DE", only when it is an
/// officially assigned code ([`crate::countries::ASSIGNED`]); anything else
/// `None`: a name, a retired code (SU, YU …), a reserved one (UK, EU).
pub fn country_code(c: &str) -> Option<String> {
    crate::countries::code(c)
}

/// Asked again when Orbit can't place the country it was given.
pub const COUNTRY_ASK: &str = "Which country do you live in?";
/// What the agent does when the country it passed isn't a country code.
pub const COUNTRY_CODE_NEXT: &str = "Orbit couldn't place that country, so nothing was sent and \
     nothing was changed. Pass country as the two-letter code of the country the person named \
     (for example AT for Austria, GB for the United Kingdom). If you aren't sure which country \
     they mean, ask them and wait for their answer; never guess one.";

/// The answer for a country Orbit can't place. Nothing was sent to billing.
fn country_needed() -> Value {
    json!({"state": "country_needed", "owner_words": COUNTRY_ASK, "next": COUNTRY_CODE_NEXT})
}

/// The details with the country as an assigned code, or `None`.
fn placed(d: &Details) -> Option<Details> {
    Some(Details {
        country: country_code(&d.country)?,
        ..d.clone()
    })
}

/// What the person may be asked, and what the agent does next, after a
/// checkout is complete.
const NEXT_AFTER_COMPLETE: &str = "The person's details are confirmed. Continue the payment \
     as before: present_subscription_quote for this plan, confirm_subscription after the \
     person agrees, then the one approval and check_now. check_now carries the confirmed \
     checkout by itself.";

/// A closed country, told before the email is asked. Nothing is
/// kept for it but the open checkout (if any), which the next start replaces.
fn closed_first(words: Option<String>) -> Value {
    json!({
        "needed": true,
        "state": "closed_market",
        "free_kept": true,
        "owner_words": words.filter(|w| !w.trim().is_empty()).unwrap_or_else(|| MARKET_CLOSED_AT_START.into()),
        "next": "Tell the person owner_words exactly as written, before asking for anything \
                 else, and don't ask for their email. Don't suggest choosing a different \
                 country. Only if the person says, unprompted, that they live somewhere else, \
                 call start_checkout again with the plan and the country they named.",
    })
}

/// A country of residence Orbit isn't offered in, told at start. Nothing is kept.
fn excluded_first(words: Option<String>, declared: Option<&str>) -> Value {
    json!({
        "needed": true,
        "state": "closed_market",
        "reason": EXCLUDED_MARKET,
        "owner_words": words.filter(|w| !w.trim().is_empty()).unwrap_or_else(|| excluded_words(declared).into()),
        "next": EXCLUDED_NEXT,
    })
}

/// What the agent does after an `excluded_market` answer.
const EXCLUDED_NEXT: &str = "Tell the person owner_words exactly as written and stop. Don't ask \
     for their email, don't offer a paid plan again, and don't suggest choosing a different \
     country. Nothing was charged.";

/// `start_checkout` when no checkout runs: no billing service, or billing answered that none is
/// needed.
fn not_needed() -> Value {
    json!({
        "needed": false, "state": "not_needed",
        "next": "No checkout is needed on this Orbit. Continue with present_subscription_quote.",
    })
}

/// Billing's start answer that says no checkout is needed: `{"needed": false}` and no checkout.
fn start_says_not_needed(s: &Value) -> bool {
    s["needed"] == false && s["checkout_id"].is_null()
}

/// Whether billing answers a plan start with "no checkout needed" right now. Asked each time and
/// never remembered; a failed call is `false`.
pub async fn checkout_not_offered(b: &Billing<'_>, tier: &str) -> bool {
    let opts = StartOpts {
        country: None,
        auto_renew_max: None,
        purpose: Purpose::Plan,
    };
    b.start(tier, &opts)
        .await
        .is_ok_and(|s| start_says_not_needed(&s))
}

/// `start_checkout`: begin a checkout for `tier`, or say none is needed.
pub async fn start(
    b: Option<&Billing<'_>>,
    state_dir: &Path,
    scope: Scope,
    tier: &str,
    opts: &StartOpts,
    now: i64,
) -> Value {
    shown_answer(start_as_served(b, state_dir, scope, tier, opts, now).await)
}

async fn start_as_served(
    b: Option<&Billing<'_>>,
    state_dir: &Path,
    scope: Scope,
    tier: &str,
    opts: &StartOpts,
    now: i64,
) -> Value {
    let Some(b) = b else {
        return not_needed();
    };
    let plan = opts.purpose == Purpose::Plan;
    if plan && attestation_for(state_dir, scope, tier).is_some() {
        return json!({"needed": false, "state": "ready", "next": NEXT_AFTER_COMPLETE});
    }
    // A checkout finished elsewhere (the link, or another install of this
    // Safe): take the billing service's latest statement when it is for this
    // plan. A failed read just means a new checkout.
    if plan
        && let Ok(Some(a)) = b.attestation().await
        && store_attestation(state_dir, scope, tier, &a)
    {
        return json!({"needed": false, "state": "ready", "next": NEXT_AFTER_COMPLETE});
    }
    let previous = checkout(state_dir, scope);
    let s = match b.start(tier, opts).await {
        Ok(s) => s,
        Err(Fail::Refused {
            status: 403,
            error,
            owner_words,
        }) if error == "closed_market" || error == "market_closed" || error == EXCLUDED_MARKET => {
            let excluded = error == EXCLUDED_MARKET;
            let _ = set_checkout(state_dir, scope, None);
            if opts.purpose == Purpose::CountryChange {
                // The person has a plan: never the Free-plan wording.
                let fallback = if excluded {
                    COUNTRY_NOT_CHANGED
                } else {
                    COUNTRY_CLOSED
                };
                let mut answer = json!({"state": "closed_market", "purpose": "country_change",
                    "owner_words": owner_words.filter(|w| !w.trim().is_empty()).unwrap_or_else(|| fallback.into()),
                    "next": "Tell the person owner_words. Their country wasn't changed and their plan keeps working; nothing else to do."});
                if excluded {
                    answer["reason"] = json!(EXCLUDED_MARKET);
                }
                return answer;
            }
            if excluded {
                return excluded_first(owner_words, opts.country.as_deref());
            }
            return closed_first(owner_words);
        }
        // No running paid plan to update.
        Err(Fail::Refused {
            status: 409, error, ..
        }) if opts.purpose == Purpose::CountryChange && error == "no_plan" => {
            return json!({"state": "no_plan", "purpose": "country_change",
                "owner_words": COUNTRY_NO_PLAN, "next": "Tell the person owner_words. Nothing was changed."});
        }
        Err(Fail::Refused {
            status: 400, error, ..
        }) => {
            return json!({"state": "refused", "reason": error, "owner_words": START_REFUSED,
                "free_kept": true, "next": "Tell the person owner_words. Nothing was started; try again later."});
        }
        Err(e) => return e.answer(),
    };
    // Billing runs no checkout right now: nothing is kept, and an earlier open checkout is dropped
    // so no later step is sent for it. A plan goes on as without a billing service; a country
    // change can't be made.
    if start_says_not_needed(&s) {
        let _ = set_checkout(state_dir, scope, None);
        if plan {
            return not_needed();
        }
        return json!({"state": "refused", "reason": "country_change_unavailable",
            "owner_words": COUNTRY_NOT_AVAILABLE,
            "next": "Tell the person owner_words. Nothing was changed; try again later."});
    }
    let pre = &s["precontract"];
    let (Some(id), Some(words), Some(hash), Some(version), Some(url)) = (
        s["checkout_id"].as_str(),
        pre["owner_words"].as_str(),
        pre["text_hash"].as_str(),
        pre["terms_version"].as_u64(),
        pre["terms_url"].as_str(),
    ) else {
        return Fail::Down.answer();
    };
    // Shown verbatim, so it must be exactly the words the hash names; the
    // Terms link becomes a link, so only an https one is taken.
    if hash_of(words) != hash.to_lowercase() || !terms_url_ok(url) {
        return Fail::Down.answer();
    }
    let country_change = opts.purpose == Purpose::CountryChange;
    // A country change runs only on billing's evidence-only
    // mode, which asks its own question. A billing service without it would
    // ask for the plan's order reply and withdrawal line again: refused instead.
    if country_change && s["kind"] != "country_change" {
        return json!({"state": "refused", "reason": "country_change_unavailable",
            "owner_words": COUNTRY_NOT_AVAILABLE,
            "next": "Tell the person owner_words. Nothing was changed; try again later."});
    }
    // A plan checkout always carries the line, whatever the country: billing's
    // own, or Orbit's when billing sent none.
    let line =
        (!country_change).then(|| withdrawal_line(pre["withdrawal_line"].as_str()).to_string());
    let mut c = Checkout {
        checkout_id: id.to_string(),
        tier: tier.to_string(),
        terms_version: version,
        terms_url: url.to_string(),
        owner_words: words.to_string(),
        text_hash: hash.to_lowercase(),
        withdrawal_line: line.clone(),
        consented_hash: None,
        started_at: now,
        question_id: None,
        purpose: opts.purpose,
        shown_terms: None,
        question: s["final_question"]
            .as_str()
            .map(str::to_string)
            .filter(|_| country_change),
        auto_renew: !country_change && opts.auto_renew_max.is_some(),
    };
    c.question_id = Some(new_question_id(id));
    if set_checkout(state_dir, scope, Some(c.clone())).is_err() {
        return Fail::Down.answer();
    }
    // The pre-filled country is closed and the person hasn't said where they
    // live: say so first (a billing service that doesn't refuse at start).
    let closed = s["closed"].as_bool().unwrap_or(false);
    if closed && opts.country.is_none() {
        return closed_first(None);
    }
    // Asked again for a declared country: the same words need no second read.
    let unchanged = previous.as_ref().is_some_and(|p| {
        p.tier == c.tier && p.text_hash == c.text_hash && p.withdrawal_line == c.withdrawal_line
    });
    if country_change {
        let q = question_for(&c);
        return json!({
            "needed": true,
            "state": "started",
            "purpose": "country_change",
            "checkout_id": id,
            "tier": tier,
            // The page shows the question; there are no plan details to read.
            "owner_words": q,
            "text_hash": c.text_hash,
            "withdrawal_line": null,
            "ip_country": s["ip_country"],
            "prefill_country": s["prefill_country"],
            "final_question": q,
            "question_id": c.question_id,
            // Billing: the new country is taxed differently, so the question
            // carries the updated plan text (and the withdrawal line where
            // required), and the person's Confirm accepts them.
            "terms_changed": s["terms_changed"].as_bool().unwrap_or(false),
            "next": "This only updates the country for the person's current plan; nothing is \
                     charged and no email is needed. Ask final_question exactly as written, all of \
                     it (with terms_changed it also carries the updated plan details, which the \
                     person's Confirm accepts), and wait. Then call submit_checkout with the new \
                     country, this question_id and their own reply as typed (leave email empty).",
        });
    }
    json!({
        "needed": true,
        "state": "started",
        "purpose": opts.purpose.as_str(),
        "checkout_id": id,
        "tier": tier,
        "owner_words": words,
        "text_hash": c.text_hash,
        "terms_version": version,
        "terms_url": url,
        "withdrawal_line": line,
        "ip_country": s["ip_country"],
        "prefill_country": s["prefill_country"],
        "closed": false,
        "text_unchanged": unchanged,
        "final_question": question_for(&c),
        "question_id": c.question_id,
        "next": if unchanged {
            "The plan details are the same as already shown: don't show them again. Ask for \
             the person's email if they haven't given it, then ask final_question exactly as \
             written and call submit_checkout with their email, country, this question_id and \
             their own reply. Never answer for the person."
        } else {
            "Show owner_words to the person exactly as written (the Terms link is in it). In \
             the same message ask which country they live in first (suggest prefill_country \
             when it is set), then their email. If they name a country other than \
             prefill_country, call start_checkout again with the plan and that country before \
             anything else: it says at once if paid plans aren't available there. Then ask \
             final_question exactly as written and call submit_checkout with their email, \
             country, this question_id and their own reply. Never answer for the person."
        },
    })
}

/// The details the person gives (chat or page). Never written to disk.
#[derive(Debug, Clone, Default)]
pub struct Details {
    pub email: String,
    pub country: String,
    pub billing_address: Option<String>,
}

fn submit_body(c: &Checkout, d: &Details, withdrawal_reply: Option<&str>) -> Value {
    let mut body = json!({
        "checkout_id": c.checkout_id,
        "country": d.country.trim().to_uppercase(),
    });
    // A country change keeps the email billing already holds.
    if !d.email.trim().is_empty() || c.purpose == Purpose::Plan {
        body["email"] = json!(d.email);
    }
    if let Some(a) = d
        .billing_address
        .as_deref()
        .map(str::trim)
        .filter(|a| !a.is_empty())
    {
        body["billing_address"] = json!(a);
    }
    if let Some(r) = withdrawal_reply {
        // A country change's answer is to its own question, not a
        // withdrawal consent: nothing is bought.
        let field = match c.purpose {
            Purpose::Plan => "withdrawal_reply",
            Purpose::CountryChange => "confirm_reply",
        };
        body[field] = json!(r);
    }
    body
}

/// Open a new question on the checkout and say it: the reply that
/// answers it comes with this id, and only that reply goes on.
fn ask_again(state_dir: &Path, scope: Scope, mut c: Checkout, state: &str, words: &str) -> Value {
    let id = new_question_id(&c.checkout_id);
    c.question_id = Some(id.clone());
    let _ = set_checkout(state_dir, scope, Some(c.clone()));
    let q = question_for(&c);
    let then = if c.purpose == Purpose::CountryChange {
        "Ask final_question exactly as written and wait for their new answer. Then call \
         submit_checkout again with the same country (and billing_address, if they gave \
         one), this question_id and their new reply as typed."
    } else {
        "Ask final_question exactly as written, all of it (the 14-day line, then the \
         order ask) and wait for their new answer. Then call \
         submit_checkout again with the same email, country (and billing_address, if \
         they gave one), this question_id and their new reply as typed."
    };
    // `words` is what happened, for the agent; the person is shown the question again and
    // nothing else.
    let next = if words == q {
        then.to_string()
    } else {
        format!("{words} {then}")
    };
    json!({
        "state": state,
        "owner_words": q,
        "final_question": q,
        "withdrawal_line": c.withdrawal_line,
        "question_id": id,
        "next": next,
    })
}

/// `submit_checkout`: the person's details and their own reply to the
/// latest question.
///
/// - The reply must come with the open question's id; a reply to an earlier
///   question (or with none) is refused, nothing is sent, and the question
///   is asked again.
/// - The address step (`billing_address` with no reply) sends nothing: it
///   asks the final question again, and only a new reply completes.
pub async fn submit(
    b: Option<&Billing<'_>>,
    state_dir: &Path,
    scope: Scope,
    d: &Details,
    user_reply: Option<&str>,
    question_id: Option<&str>,
    now: i64,
) -> Value {
    shown_answer(submit_as_served(b, state_dir, scope, d, user_reply, question_id, now).await)
}

async fn submit_as_served(
    b: Option<&Billing<'_>>,
    state_dir: &Path,
    scope: Scope,
    d: &Details,
    user_reply: Option<&str>,
    question_id: Option<&str>,
    now: i64,
) -> Value {
    let Some(b) = b else {
        return json!({"state": "not_needed", "next": "No checkout is needed on this Orbit."});
    };
    let Some(mut c) = checkout(state_dir, scope) else {
        return json!({"state": "no_checkout", "owner_words": NO_CHECKOUT});
    };
    let country_change = c.purpose == Purpose::CountryChange;
    let needs_reply = if country_change {
        COUNTRY_NEEDS_CONFIRM
    } else {
        NEEDS_REPLY
    };
    let reply = user_reply.map(str::trim).filter(|r| !r.is_empty());
    // The person finished a country change on the link
    // page. Billing's own statement for this checkout is the result (never
    // the agent's word): complete, with the saved words; no second Confirm.
    if reply.is_none()
        && country_change
        && let Ok(Some(a)) = b.attestation().await
        && a["payload"]["checkout_id"].as_str() == Some(c.checkout_id.as_str())
        && store_attestation(state_dir, scope, &c.tier, &a)
    {
        let _ = set_checkout(state_dir, scope, None);
        return json!({"state": "complete", "tier": c.tier, "purpose": "country_change",
            "owner_words": COUNTRY_SAVED, "next": NEXT_AFTER_COUNTRY});
    }
    let Some(reply) = reply else {
        let address = d
            .billing_address
            .as_deref()
            .is_some_and(|a| !a.trim().is_empty());
        let q = question_for(&c);
        return if address {
            ask_again(state_dir, scope, c, "question", &q)
        } else {
            ask_again(state_dir, scope, c, "reply_needed", needs_reply)
        };
    };
    let fresh = matches!(
        (c.question_id.as_deref(), question_id.map(str::trim)),
        (Some(open), Some(given)) if open == given
    );
    if !fresh {
        return ask_again(state_dir, scope, c, "reply_outdated", REPLY_OUTDATED);
    }
    let read = if country_change {
        read_reply(reply, Asked::CountryChange, None)
    } else {
        let open = Open {
            tier: &c.tier,
            price: c.shown_terms.as_ref().map(|t| t.amount_human.as_str()),
            period_s: c.shown_terms.as_ref().map(|t| t.period_s),
        };
        read_reply(reply, Asked::Order, Some(&open))
    };
    if read == Reading::NotSure {
        let q = question_for(&c);
        return json!({
            "state": "reply_needed", "reason": "not_sure",
            "owner_words": if country_change { HEDGED_CONFIRM } else { HEDGED_SUBSCRIBE },
            "final_question": q, "question_id": c.question_id,
            "next": "Tell the person owner_words, then ask final_question again if they want \
                     to go on. Answer their question first if they asked one. Nothing was sent.",
        });
    }
    if read != Reading::Yes {
        // The question stays open under the same id: the person is shown it again, and the
        // agent is told what was missing.
        let q = question_for(&c);
        return json!({
            "state": "reply_needed", "owner_words": q,
            "final_question": q, "question_id": c.question_id,
            "next": format!(
                "{needs_reply} Show the person owner_words exactly as written, all of it, and \
                 wait for their own answer; never write it for them. Then call submit_checkout \
                 again with the same details, this question_id and their new reply as typed."
            ),
        });
    }
    // Only an assigned country code goes to billing. The question stays open, so the same
    // reply can be sent again with the country placed.
    let Some(d) = placed(d) else {
        return country_needed();
    };
    let d = &d;
    // A country change buys nothing: no pre-contract acceptance is recorded.
    if !country_change && c.consented_hash.as_deref() != Some(c.text_hash.as_str()) {
        if let Err(e) = b.accept(c.terms_version, &c.text_hash, "agent", now).await {
            return e.answer_for(state_dir, scope, &c);
        }
        c.consented_hash = Some(c.text_hash.clone());
        let _ = set_checkout(state_dir, scope, Some(c.clone()));
    }
    // The reply answers the question it was asked under: a plan's question
    // always carries the withdrawal line, a country change's is its own.
    let r = match b.submit(&submit_body(&c, d, Some(reply))).await {
        Ok(r) => r,
        // The plan stopped running between start and submit.
        Err(Fail::Refused {
            status: 409, error, ..
        }) if c.purpose == Purpose::CountryChange && error == "no_plan" => {
            let _ = set_checkout(state_dir, scope, None);
            return json!({"state": "no_plan", "purpose": "country_change",
                "owner_words": COUNTRY_NO_PLAN, "next": "Tell the person owner_words. Nothing was changed."});
        }
        Err(e) => return e.answer_for(state_dir, scope, &c),
    };
    // Billing answered: this reply is used up. Whatever comes next is a new
    // question with its own id.
    c.question_id = None;
    let _ = set_checkout(state_dir, scope, Some(c.clone()));
    outcome(state_dir, scope, c, &r, Surface::Agent, Some(&d.country))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Surface {
    Agent,
    Page,
}

/// After a country update completes: no payment follows.
const NEXT_AFTER_COUNTRY: &str = "The person's country is updated for their current plan. \
     Nothing was charged and nothing else is needed; the next renewal uses the new country. \
     Tell them owner_words.";
/// Orbit's words when a country update completes.
pub const COUNTRY_SAVED: &str =
    "Your country is updated. Nothing was charged; your next renewal uses it.";

/// Map a `CheckoutResult` (from Orbit's keyed submit, or the page's direct
/// one) to what the surface shows, updating the local checkout.
///
/// `declared` is the country the person gave with this submit, when Orbit
/// has it (the browser's direct submit doesn't pass through Orbit).
fn outcome(
    state_dir: &Path,
    scope: Scope,
    c: Checkout,
    r: &Value,
    surface: Surface,
    declared: Option<&str>,
) -> Value {
    shown_answer(outcome_as_served(state_dir, scope, c, r, surface, declared))
}

fn outcome_as_served(
    state_dir: &Path,
    scope: Scope,
    mut c: Checkout,
    r: &Value,
    surface: Surface,
    declared: Option<&str>,
) -> Value {
    let words = r["owner_words"].as_str().unwrap_or_default().to_string();
    let country_change = c.purpose == Purpose::CountryChange;
    match r["status"].as_str() {
        Some("complete") => {
            let stored = r
                .get("attestation")
                .is_some_and(|a| store_attestation(state_dir, scope, &c.tier, a));
            if !stored {
                return json!({"state": "waiting", "owner_words": NOT_CONFIRMED_YET});
            }
            if country_change {
                // Billing's own words name the new country; Orbit adds that
                // nothing was charged.
                let said = if words.trim().is_empty() {
                    COUNTRY_SAVED.to_string()
                } else {
                    format!("{} Nothing was charged.", words.trim())
                };
                let _ = set_checkout(state_dir, scope, None);
                return json!({"state": "complete", "purpose": "country_change", "tier": c.tier,
                    "owner_words": said, "next": NEXT_AFTER_COUNTRY});
            }
            json!({"state": "complete", "tier": c.tier, "owner_words": words, "next": NEXT_AFTER_COMPLETE})
        }
        Some("closed_market") if country_change => {
            let _ = set_checkout(state_dir, scope, None);
            json!({
                "state": "closed_market", "purpose": "country_change",
                "owner_words": if words.trim().is_empty() { COUNTRY_CLOSED.to_string() } else { words },
                "next": "Tell the person owner_words. Their country wasn't changed and their plan keeps working.",
            })
        }
        Some(EXCLUDED_MARKET) if country_change => {
            let _ = set_checkout(state_dir, scope, None);
            json!({
                "state": "closed_market", "purpose": "country_change", "reason": EXCLUDED_MARKET,
                "owner_words": if words.trim().is_empty() { COUNTRY_NOT_CHANGED.to_string() } else { words },
                "next": "Tell the person owner_words. Their country wasn't changed and their plan keeps working.",
            })
        }
        Some(EXCLUDED_MARKET) => {
            let _ = set_checkout(state_dir, scope, None);
            json!({
                "state": "closed_market", "reason": EXCLUDED_MARKET,
                "owner_words": if words.trim().is_empty() { excluded_words(declared).to_string() } else { words },
                "next": EXCLUDED_NEXT,
            })
        }
        // Billing's own question for a country change, asked (again).
        Some("needs_confirmation") if country_change => {
            // Either a new question (the words changed since
            // start: show them and ask again), or, after the browser's
            // unkeyed submit, "confirm the updated terms in Orbit": the same
            // question stands and the Confirm goes over the keyed path.
            // Billing's machine `reason` decides; the wording is only the
            // fallback for a billing service that doesn't send it.
            // `awaiting_confirm`: the question was asked and this submit
            // carried no Confirm: the same question again, no error.
            let reason = r["reason"].as_str();
            let new_question = match reason {
                Some("confirm_in_orbit" | "awaiting_confirm") => false,
                Some("question_changed" | "country_mismatch") => true,
                _ => words.to_lowercase().contains("reply confirm"),
            };
            if !new_question && reason != Some("awaiting_confirm") && surface == Surface::Page {
                let _ = set_checkout(state_dir, scope, Some(c));
                return json!({"state": "confirm_in_orbit", "purpose": "country_change",
                    "owner_words": words});
            }
            if new_question {
                c.question = Some(words.clone());
            }
            let q = question_for(&c);
            ask_again(state_dir, scope, c, "question", &q)
        }
        Some("not_changed") if country_change => {
            let _ = set_checkout(state_dir, scope, None);
            json!({
                "state": "not_changed", "purpose": "country_change",
                "owner_words": if words.trim().is_empty() { COUNTRY_NOT_CHANGED.to_string() } else { words },
                "next": "Tell the person owner_words. Nothing changed.",
            })
        }
        Some("closed_market") => {
            let _ = set_checkout(state_dir, scope, None);
            json!({
                "state": "closed_market", "free_kept": true,
                "owner_words": if words.is_empty() { MARKET_CLOSED.to_string() } else { words },
                "next": "Tell the person exactly this. Nothing was charged; do not offer a paid plan again for this country.",
            })
        }
        Some("needs_address") => {
            // No question is open until the address is given.
            c.question_id = None;
            let _ = set_checkout(state_dir, scope, Some(c));
            json!({
                "state": "needs_address",
                "owner_words": if surface == Surface::Page { PAGE_NEEDS_ADDRESS.to_string() } else { words },
                "next": "Show owner_words. If the person types a billing address in the country \
                         they gave, call submit_checkout with billing_address and the same email \
                         (none for a country change) and country, and NO user_reply: Orbit then \
                         gives the final question again, and only the person's new answer to it \
                         completes. Or call checkout_link and give them the link to finish on \
                         their phone or computer.",
            })
        }
        Some("needs_acceptance") => match needs_acceptance_kind(&words, &c.terms_url) {
            Ask::NewText => {
                c.text_hash = hash_of(&words);
                c.owner_words = words.clone();
                c.consented_hash = None;
                c.question_id = Some(new_question_id(&c.checkout_id));
                let _ = set_checkout(state_dir, scope, Some(c.clone()));
                json!({
                    "state": "needs_acceptance",
                    "changed": "text",
                    "owner_words": words,
                    "text_hash": c.text_hash,
                    "withdrawal_line": c.withdrawal_line,
                    "final_question": question_for(&c),
                    "question_id": c.question_id,
                    "notice": if surface == Surface::Page { Some(PAGE_TEXT_CHANGED) } else { None },
                    "next": "The plan details changed for the country the person gave. Show \
                             owner_words exactly as written, ask final_question again, and \
                             call submit_checkout with their new reply and this question_id.",
                })
            }
            Ask::Line(line) => {
                c.withdrawal_line = Some(line.clone());
                c.question_id = Some(new_question_id(&c.checkout_id));
                let _ = set_checkout(state_dir, scope, Some(c.clone()));
                json!({
                    "state": "needs_acceptance",
                    "changed": "withdrawal_line",
                    "withdrawal_line": line,
                    "final_question": question_for(&c),
                    "owner_words": question_for(&c),
                    "question_id": c.question_id,
                    "next": "Ask final_question exactly as written, then call submit_checkout \
                             with the person's new reply and this question_id.",
                })
            }
            Ask::Again => {
                c.consented_hash = None;
                c.question_id = Some(new_question_id(&c.checkout_id));
                let _ = set_checkout(state_dir, scope, Some(c.clone()));
                json!({
                    "state": "needs_acceptance",
                    "changed": "none",
                    "owner_words": c.owner_words,
                    "text_hash": c.text_hash,
                    "final_question": question_for(&c),
                    "question_id": c.question_id,
                    "next": "Show owner_words exactly as written, ask final_question again, \
                             and call submit_checkout with the person's new reply and this \
                             question_id.",
                })
            }
        },
        _ => Fail::Down.answer(),
    }
}

/// The current paid plan's statement on this computer: the plan whose
/// statement was issued last, and the country it carries.
pub fn current_statement(state_dir: &Path, scope: Scope) -> Option<(String, Option<String>)> {
    statement_for(state_dir, scope, None)
}

/// A country change is for the plan that is paid, never for a
/// newer checkout that was confirmed but not paid. With `paid` given, only
/// that tier's statement counts.
pub fn statement_for(
    state_dir: &Path,
    scope: Scope,
    paid: Option<&str>,
) -> Option<(String, Option<String>)> {
    let file = load_file(state_dir);
    let entry = file.safes.get(&scope.key())?;
    entry
        .attestations
        .iter()
        .filter(|(tier, a)| attestation_matches(a, scope, tier))
        .filter(|(tier, _)| paid.is_none_or(|p| p == tier.as_str()))
        .max_by_key(|(_, a)| a["payload"]["issued_at"].as_u64().unwrap_or_default())
        .map(|(tier, a)| {
            (
                tier.clone(),
                a["payload"]["country"].as_str().and_then(country_code),
            )
        })
}

/// What billing status says is paid, for [`change_country`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PaidTier {
    /// A paid plan (basic or pro) is current.
    Tier(String),
    /// Billing status says no paid plan (free or ended).
    None,
    /// Billing status couldn't be read: fall back to the statements on file.
    Unknown,
}

/// `change_country`: the person moved. A checkout for the current
/// plan in country-update mode: new evidence for the new country, no
/// payment; the address step when the countries disagree, and the plan
/// details accepted again only because billing asks for it.
///
/// Billing's evidence-only mode (`purpose: country_change`,
/// answered with `kind: "country_change"` and its own question). No email,
/// no order reply, no withdrawal line and no pre-contract acceptance; the
/// person replies "Confirm". A billing service without the mode is refused
/// in plain words (see [`COUNTRY_NOT_AVAILABLE`]).
pub async fn change_country(
    b: Option<&Billing<'_>>,
    state_dir: &Path,
    scope: Scope,
    country: &str,
    user_reply: &str,
    auto_renew_max: Option<String>,
    now: i64,
) -> Value {
    change_country_paid(
        b,
        state_dir,
        scope,
        country,
        user_reply,
        auto_renew_max,
        PaidTier::Unknown,
        now,
    )
    .await
}

/// [`change_country`] for the plan billing status says is paid.
#[allow(clippy::too_many_arguments)]
pub async fn change_country_paid(
    b: Option<&Billing<'_>>,
    state_dir: &Path,
    scope: Scope,
    country: &str,
    user_reply: &str,
    auto_renew_max: Option<String>,
    paid: PaidTier,
    now: i64,
) -> Value {
    let Some(b) = b else {
        return json!({"state": "not_needed", "owner_words": COUNTRY_NO_PLAN});
    };
    let paid = match paid {
        PaidTier::None => return json!({"state": "no_plan", "owner_words": COUNTRY_NO_PLAN}),
        PaidTier::Tier(t) => Some(t),
        PaidTier::Unknown => None,
    };
    if user_reply.trim().is_empty() {
        return json!({"state": "reply_needed", "owner_words": COUNTRY_REPLY_NEEDED});
    }
    let Some(code) = country_code(country) else {
        return country_needed();
    };
    let mut current = statement_for(state_dir, scope, paid.as_deref());
    if current.is_none() {
        // A failed read is said as it is (sign-in, busy, down),
        // never as "no running plan"; only billing's own answer is that.
        match b.attestation().await {
            Ok(Some(a)) => {
                if let Some(tier) = a["payload"]["tier"].as_str().map(str::to_string)
                    && store_attestation(state_dir, scope, &tier, &a)
                {
                    current = statement_for(state_dir, scope, paid.as_deref());
                }
            }
            Ok(None) => {}
            Err(e) => return e.answer(),
        }
    }
    let Some((tier, on_file)) = current else {
        // A plan Orbit sees as paid, bought without a checkout: there is no country to change.
        if paid.is_some() {
            return json!({"state": "refused", "reason": "no_country_on_file",
                "purpose": "country_change", "owner_words": COUNTRY_NOT_ON_FILE,
                "next": "Tell the person owner_words. Nothing was changed, and there is nothing to retry: the country is asked when start_checkout next runs a checkout for their plan."});
        }
        return json!({"state": "no_plan", "owner_words": COUNTRY_NO_PLAN});
    };
    if on_file.as_deref() == Some(code.as_str()) {
        return json!({"state": "unchanged", "country": code, "owner_words": COUNTRY_UNCHANGED});
    }
    let opts = StartOpts {
        country: Some(code.clone()),
        auto_renew_max,
        purpose: Purpose::CountryChange,
    };
    let mut r = start(Some(b), state_dir, scope, &tier, &opts, now).await;
    // Orbit sees the plan paid while billing has no running plan: billing records a payment
    // some minutes after it is made.
    if paid.is_some() && r["state"] == "no_plan" {
        return json!({"state": "refused", "reason": "payment_not_recorded",
            "purpose": "country_change", "country": code,
            "owner_words": COUNTRY_PAYMENT_RECORDING,
            "next": "Tell the person owner_words. Nothing was changed. When the person asks again in a few minutes, call change_country again with the same country."});
    }
    r["country"] = json!(code);
    r
}

/// The country on file for this plan (the statement's), for the page.
pub fn declared_country(state_dir: &Path, scope: Scope, tier: &str) -> Option<String> {
    attestation_for(state_dir, scope, tier)
        .and_then(|a| a["payload"]["country"].as_str().and_then(country_code))
}

/// `checkout_link.next` for a plan checkout.
pub const LINK_NEXT_PLAN: &str = "Give the person the link exactly. When they say they've \
     finished, continue with present_subscription_quote and confirm_subscription; check_now \
     picks up the finished checkout by itself. If they say the link no longer opens, call \
     checkout_link again for a new one; if that answers expired, start_checkout again.";

/// `checkout_link.next` for a country change. Nothing
/// is charged, so it never names the plan-payment steps.
pub const LINK_NEXT_COUNTRY: &str = "Give the person the link exactly. When they say they've \
     finished on the page, call submit_checkout with the new country, an empty email and no \
     reply: Orbit reads billing's record of the page. complete: say owner_words (nothing was \
     charged) and stop; question, \
     ask final_question exactly as written and pass their own reply with its question_id; \
     not_changed or closed_market, say owner_words. Nothing is charged for a country change: \
     do not call present_subscription_quote, confirm_subscription or check_now for it. If they \
     say the link no longer opens, call checkout_link again for a new one; if that answers \
     expired, change_country again.";

/// `checkout_link`: a one-time link to finish the checkout in the person's
/// own browser (their real connection), after their reply.
pub async fn link(b: Option<&Billing<'_>>, state_dir: &Path, scope: Scope) -> Value {
    let Some(b) = b else {
        return json!({"state": "not_needed", "next": "No checkout is needed on this Orbit."});
    };
    let Some(c) = checkout(state_dir, scope) else {
        return json!({"state": "no_checkout", "owner_words": NO_CHECKOUT});
    };
    // A plan's link follows the person's "Subscribe and pay"; a country change's
    // follows their answer to its question (billing has taken it).
    let replied = match c.purpose {
        Purpose::Plan => c.consented_hash.as_deref() == Some(c.text_hash.as_str()),
        Purpose::CountryChange => c.question_id.is_none(),
    };
    if !replied {
        return json!({"state": "reply_needed", "owner_words": LINK_NEEDS_REPLY});
    }
    match b.link(&c.checkout_id).await {
        Ok(l) => match l["link_url"].as_str() {
            Some(url) => shown_answer(json!({
                "state": "link",
                "link_url": url,
                "expires_at": l["expires_at"],
                "owner_words": format!(
                    "Open this link on your phone or computer to finish your details: {url}"
                ),
                "next": match c.purpose {
                    Purpose::Plan => LINK_NEXT_PLAN,
                    Purpose::CountryChange => LINK_NEXT_COUNTRY,
                },
            })),
            None => Fail::Down.answer(),
        },
        Err(e) => e.answer_for(state_dir, scope, &c),
    }
}

/// Page, "Subscribe and pay": record the page acceptance of the text the
/// page showed, and hand back where the browser submits directly.
pub async fn page_confirm(
    b: Option<&Billing<'_>>,
    state_dir: &Path,
    scope: Scope,
    checkout_id: &str,
    text_hash: &str,
    now: i64,
) -> Value {
    let Some(b) = b else {
        return json!({"state": "not_needed"});
    };
    let Some(mut c) = checkout(state_dir, scope).filter(|c| c.checkout_id == checkout_id) else {
        return json!({"state": "no_checkout", "owner_words": NOT_CONFIRMED_YET});
    };
    // "Confirm" on the country card buys nothing: no pre-contract acceptance.
    if c.purpose == Purpose::Plan {
        let hash = text_hash.trim().to_lowercase();
        // The billing service refuses an acceptance of a text it didn't serve
        // for this checkout, so a re-shown text is taken by its hash.
        if let Err(e) = b.accept(c.terms_version, &hash, "page", now).await {
            return e.answer_for(state_dir, scope, &c);
        }
        c.text_hash = hash.clone();
        c.consented_hash = Some(hash);
        let _ = set_checkout(state_dir, scope, Some(c.clone()));
    }
    match b.link(&c.checkout_id).await {
        Ok(l) => match l["link_url"].as_str() {
            Some(url) => json!({"state": "ready", "submit_url": format!("{url}/submit")}),
            None => Fail::Down.answer(),
        },
        Err(e) => e.answer_for(state_dir, scope, &c),
    }
}

/// Page: the browser's own submit answered; keep Orbit's side in step and
/// say what the card shows. A complete answer is confirmed with the billing
/// service itself: the statement is never taken from the browser.
pub async fn page_result(
    b: Option<&Billing<'_>>,
    state_dir: &Path,
    scope: Scope,
    r: &Value,
) -> Value {
    let Some(c) = checkout(state_dir, scope) else {
        return json!({"state": "no_checkout", "owner_words": NOT_CONFIRMED_YET});
    };
    if r["status"] == "complete" {
        let tier = c.tier.clone();
        // A country update replaces the plan's statement: always take the
        // new one from billing (the old one is for the old country).
        if c.purpose == Purpose::CountryChange {
            let Some(b) = b else {
                return json!({"state": "not_needed"});
            };
            return match b.attestation().await {
                Ok(Some(a))
                    if a["payload"]["checkout_id"].as_str() == Some(c.checkout_id.as_str())
                        && store_attestation(state_dir, scope, &tier, &a) =>
                {
                    let _ = set_checkout(state_dir, scope, None);
                    json!({"state": "complete", "tier": tier, "purpose": "country_change",
                        "owner_words": COUNTRY_SAVED})
                }
                Ok(_) => json!({"state": "waiting", "owner_words": NOT_CONFIRMED_YET}),
                Err(e) => e.answer(),
            };
        }
        return page_done(b, state_dir, scope, &tier).await;
    }
    let mut r = r.clone();
    if let Some(o) = r.as_object_mut() {
        o.remove("attestation");
    }
    outcome(state_dir, scope, c, &r, Surface::Page, None)
}

/// Page: a country change whose new tax treatment the
/// browser's unkeyed submit can't accept (billing kept its evidence). The
/// owner's own "Confirm" press on that question finishes it over the
/// keyed path, with the same Confirm. Only for an open country change.
pub async fn page_country_confirm(
    b: Option<&Billing<'_>>,
    state_dir: &Path,
    scope: Scope,
    d: &Details,
) -> Value {
    let Some(b) = b else {
        return json!({"state": "not_needed"});
    };
    let Some(c) = checkout(state_dir, scope).filter(|c| c.purpose == Purpose::CountryChange) else {
        return json!({"state": "no_checkout", "owner_words": NOT_CONFIRMED_YET});
    };
    let Some(d) = placed(d) else {
        return country_needed();
    };
    let d = &d;
    match b.submit(&submit_body(&c, d, Some(CONFIRM_WORD))).await {
        Ok(r) => outcome(state_dir, scope, c, &r, Surface::Page, Some(&d.country)),
        Err(Fail::Refused {
            status: 409, error, ..
        }) if error == "no_plan" => {
            let _ = set_checkout(state_dir, scope, None);
            json!({"state": "no_plan", "owner_words": COUNTRY_NO_PLAN})
        }
        Err(e) => e.answer_for(state_dir, scope, &c),
    }
}

/// Page: the withdrawal line the declared country needs when the page's
/// pre-filled country didn't (the browser's submit can't show it). Asked
/// over the keyed path with no reply, which stops before any evidence.
pub async fn page_withdrawal_line(
    b: Option<&Billing<'_>>,
    state_dir: &Path,
    scope: Scope,
    d: &Details,
) -> Value {
    let Some(b) = b else {
        return json!({"state": "not_needed"});
    };
    let Some(c) = checkout(state_dir, scope) else {
        return json!({"state": "no_checkout", "owner_words": NOT_CONFIRMED_YET});
    };
    let Some(d) = placed(d) else {
        return country_needed();
    };
    let d = &d;
    match b.submit(&submit_body(&c, d, None)).await {
        Ok(r) => outcome(state_dir, scope, c, &r, Surface::Page, Some(&d.country)),
        Err(e) => e.answer_for(state_dir, scope, &c),
    }
}

/// Page: after the browser's checkout completed, take the statement from
/// the billing service (never from the browser).
pub async fn page_done(
    b: Option<&Billing<'_>>,
    state_dir: &Path,
    scope: Scope,
    tier: &str,
) -> Value {
    let Some(b) = b else {
        return json!({"state": "not_needed"});
    };
    if attestation_for(state_dir, scope, tier).is_some() {
        return json!({"state": "complete", "tier": tier});
    }
    match b.attestation().await {
        Ok(Some(a)) if store_attestation(state_dir, scope, tier, &a) => {
            json!({"state": "complete", "tier": tier})
        }
        Ok(_) => json!({"state": "waiting", "owner_words": NOT_CONFIRMED_YET}),
        Err(e) => e.answer(),
    }
}

/// check_now: the statement for this plan, from this computer or (when
/// none is kept) the billing service. Never blocks: `None` sends without.
pub async fn statement_for_collect(
    b: Option<&Billing<'_>>,
    state_dir: &Path,
    scope: Scope,
    tier: &str,
) -> Option<Value> {
    if let Some(a) = attestation_for(state_dir, scope, tier) {
        return Some(a);
    }
    let b = b?;
    let a = tokio::time::timeout(std::time::Duration::from_secs(10), b.attestation())
        .await
        .ok()?
        .ok()??;
    store_attestation(state_dir, scope, tier, &a).then_some(a)
}

/// Whether a Terms link may be shown as a link: an https URL with a host,
/// no spaces or control characters.
pub fn terms_url_ok(url: &str) -> bool {
    let Some(rest) = url.strip_prefix("https://") else {
        return false;
    };
    let host = rest.split(['/', '?', '#']).next().unwrap_or_default();
    !host.is_empty() && !url.chars().any(|c| c.is_whitespace() || c.is_control())
}

/// Whether the curator of a collect is Dialectic, at Dialectic's own origin
/// (the configured signed catalog's): only then does the checkout statement
/// go with it, and only then do its checkout refusals touch the statement.
pub fn is_billing_curator(curator: &str, endpoint: &str, catalog_url: Option<&str>) -> bool {
    let Some(catalog) = catalog_url.map(str::trim).filter(|c| !c.is_empty()) else {
        return false;
    };
    let origin = |u: &str| {
        reqwest::Url::parse(u.trim())
            .ok()
            .map(|u| u.origin().ascii_serialization())
            .filter(|o| o != "null")
    };
    curator == BILLING_CURATOR && origin(endpoint).is_some() && origin(endpoint) == origin(catalog)
}

/// [`curator_refusal`] for one collect: only Dialectic's own answer counts;
/// `checkout_needed` then drops the stored statement for the plan.
#[allow(clippy::too_many_arguments)]
pub fn curator_refusal_for(
    state_dir: &Path,
    scope: Scope,
    tier: &str,
    curator: &str,
    endpoint: &str,
    catalog_url: Option<&str>,
    status: u16,
    body: &str,
) -> Option<(&'static str, String)> {
    if !is_billing_curator(curator, endpoint, catalog_url) {
        return None;
    }
    let r = curator_refusal(status, body)?;
    if r.0 == "checkout_needed" {
        forget_attestation(state_dir, scope, tier);
    }
    Some(r)
}

/// A curator 403 that asks for a checkout or says the market is closed:
/// `(slug, plain words)`. Free access is kept in both.
pub fn curator_refusal(status: u16, body: &str) -> Option<(&'static str, String)> {
    if status != 403 {
        return None;
    }
    let v: Value = serde_json::from_str(body).ok()?;
    let words = v["owner_words"]
        .as_str()
        .map(str::trim)
        .filter(|w| !w.is_empty())
        .map(str::to_string);
    match v["error"].as_str()? {
        "checkout_needed" => Some((
            "checkout_needed",
            words.unwrap_or_else(|| CHECKOUT_NEEDED.into()),
        )),
        "market_closed" => Some((
            "market_closed",
            words.unwrap_or_else(|| MARKET_CLOSED.into()),
        )),
        _ => None,
    }
}

/// Whether this Orbit has a billing service (the same test as [`Billing::new`]).
pub fn billing_configured(billing_url: Option<&str>) -> bool {
    billing_url.is_some_and(|u| !u.trim().is_empty())
}

/// get_receipt / request_invoice on an Orbit with no billing service.
pub fn receipts_unavailable() -> Value {
    json!({"state": "not_available", "owner_words": RECEIPTS_UNAVAILABLE})
}

/// `get_receipt`: the receipt page for a payment of this Safe, tried at
/// each log position Orbit read for it. The chat gets it as text (never a
/// file path), the page its own HTML for a sandboxed frame.
pub async fn receipt(
    b: Option<&Billing<'_>>,
    state_dir: &Path,
    scope: Scope,
    tx_hash: &str,
    log_indexes: &[u64],
) -> Value {
    let Some(b) = b else {
        return receipts_unavailable();
    };
    let tx = tx_hash.trim().to_lowercase();
    if !is_tx_hash(&tx) {
        return json!({"state": "not_found", "owner_words": RECEIPT_NOT_FOUND});
    }
    let _ = state_dir;
    for i in log_indexes {
        match b.receipt(scope.chain_id, &tx, *i).await {
            Ok(Some(html)) => {
                // The receipt itself, never a file path on the
                // computer Orbit runs on (the person may be elsewhere).
                let text = receipt_text(&html);
                return json!({
                    "state": "ready",
                    "log_index": i,
                    "html": html,
                    "text": text,
                    "owner_words": if text.is_empty() {
                        RECEIPT_READY.to_string()
                    } else {
                        format!("Here is your receipt:\n\n{text}\n\nYou can also open it any time in Orbit: Billing, then Receipt next to the payment.")
                    },
                    "next": "Show the person owner_words as written (the receipt itself, as text). \
                             Never offer a file path. The receipt carries no email or address.",
                });
            }
            Ok(None) => continue,
            Err(e) => return e.answer(),
        }
    }
    json!({"state": "not_found", "owner_words": RECEIPT_NOT_FOUND})
}

/// Billing's receipt page as plain lines: a heading, the seller, then one
/// "label: value" line per row. Styles and scripts are dropped; the common
/// entities are decoded.
pub fn receipt_text(html: &str) -> String {
    let lower = html.to_ascii_lowercase();
    let mut body = String::with_capacity(html.len());
    let mut i = 0;
    while i < html.len() {
        let rest = &lower[i..];
        let skip = ["<style", "<script", "<head", "<title"]
            .iter()
            .find(|t| rest.starts_with(**t))
            .map(|t| format!("</{}", &t[1..]));
        if let Some(close) = skip {
            match rest.find(&close) {
                Some(end) => {
                    let after = i + end;
                    i = after
                        + lower[after..]
                            .find('>')
                            .map(|g| g + 1)
                            .unwrap_or(lower.len() - after);
                    continue;
                }
                None => break,
            }
        }
        if rest.starts_with('<') {
            let end = rest.find('>').map(|g| g + 1).unwrap_or(rest.len());
            let tag = &rest[..end];
            if tag.starts_with("</th") {
                body.push_str(": ");
            } else if [
                "</tr", "</h1", "</h2", "</h3", "</div", "</p", "<br", "</li", "</table",
            ]
            .iter()
            .any(|t| tag.starts_with(t))
            {
                body.push('\n');
            }
            i += end;
            continue;
        }
        let ch = html[i..].chars().next().unwrap_or(' ');
        body.push(ch);
        i += ch.len_utf8();
    }
    let decoded = body
        .replace("&nbsp;", " ")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&#39;", "'")
        .replace("&amp;", "&");
    let lines = decoded
        .lines()
        .map(|l| l.split_whitespace().collect::<Vec<_>>().join(" "))
        .filter(|l| !l.is_empty())
        .collect::<Vec<_>>()
        .join("\n");
    shown(&lines).into_owned()
}

/// `request_invoice`: recorded by the billing service, which emails it.
pub async fn request_invoice(
    b: Option<&Billing<'_>>,
    scope: Scope,
    tx_hash: &str,
    log_indexes: &[u64],
    name: &str,
    postal_address: &str,
) -> Value {
    let Some(b) = b else {
        return receipts_unavailable();
    };
    let (name, postal) = (name.trim(), postal_address.trim());
    if name.is_empty() || postal.is_empty() {
        return json!({"state": "details_needed", "owner_words": INVOICE_NEEDS_DETAILS});
    }
    let tx = tx_hash.trim().to_lowercase();
    if !is_tx_hash(&tx) {
        return json!({"state": "not_found", "owner_words": RECEIPT_NOT_FOUND});
    }
    for i in log_indexes {
        match b
            .invoice(&json!({
                "chain_id": scope.chain_id, "tx_hash": tx, "log_index": i,
                "name": name, "postal_address": postal,
            }))
            .await
        {
            Ok(()) => return json!({"state": "requested", "owner_words": INVOICE_REQUESTED}),
            Err(Fail::Refused { status: 404, .. }) => continue,
            Err(e) => return e.answer(),
        }
    }
    json!({"state": "not_found", "owner_words": RECEIPT_NOT_FOUND})
}

pub fn is_tx_hash(s: &str) -> bool {
    s.len() == 66 && s.starts_with("0x") && s[2..].chars().all(|c| c.is_ascii_hexdigit())
}

/// The USDC Transfer logs from `safe` in a transaction receipt: the log
/// positions a payment can have. Pure, over the receipt's logs.
pub fn transfer_log_indexes(
    logs: &[(Address, Vec<alloy::primitives::B256>, Option<u64>)],
    token: Address,
    safe: Address,
) -> Vec<u64> {
    let transfer =
        <crate::chain::module::IERC20::Transfer as alloy::sol_types::SolEvent>::SIGNATURE_HASH;
    logs.iter()
        .filter(|(addr, topics, _)| {
            *addr == token
                && topics.first() == Some(&transfer)
                && topics
                    .get(1)
                    .is_some_and(|t| Address::from_word(*t) == safe)
        })
        .filter_map(|(_, _, i)| *i)
        .collect()
}

#[cfg(test)]
#[path = "vat_checkout_tests.rs"]
pub(crate) mod tests;
