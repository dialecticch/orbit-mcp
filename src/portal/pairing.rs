//! Pairing a browser by a one-time link (relay-protocol-v1 §4.1a(b), (c), (e),
//! (f)), Orbit's side of the page's `public/portal/pairing.js`.
//!
//! The agent asks for a link ([`new_link`]); Orbit opens a `code` mailbox at the
//! relay and runs [`run_code_session`] in the background for at most 10 minutes.
//! The page and Orbit run CPace over the link secret `L`, the person signs the
//! login text in their wallet, Orbit checks it, and the pairing is stored.
//!
//! Security's rules for this part (P3, 20 Dec):
//! - (a) `sid` = `m_c` is derived here from `L`, never taken from the page;
//! - (b) the page's tag is checked before anything else in its login; a wrong
//!   tag ends the session: no more attempts under this `L`;
//! - (c) `L` is single use: it lives only in this session's memory, and the
//!   session ends on success, on 3 failed attempts or at expiry;
//! - (d) "Valid until" must be after now and at most 7 days + 5 minutes ahead,
//!   and it becomes the pairing's expiry;
//! - (e) the signature and its signer (an owner, read on chain now) are checked,
//!   and the session line must equal this exchange's, before `S` is kept or
//!   anything is sealed to the page;
//! - (f) `S` and `t_o` go to disk only in owner-only files and are never logged;
//! - (g) a `pv` list without a version this Orbit speaks is refused.

use std::future::Future;
use std::path::{Path, PathBuf};

use alloy::primitives::Address;
use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD as B64;
use serde::{Deserialize, Serialize};
use zeroize::Zeroizing;

use super::cpace::Responder;
use super::keys::{self, PV_LIST, SessionKeys};
use crate::relay::client::Error as RelayError;
use crate::relay::{Client, PageTokens, PortalMailbox, Read, Transport, Written};

/// How long a paired browser stays connected at most (owner, 20 Dec: 7 days).
/// The page signs this as "Valid until"; Orbit refuses a later one.
pub const PAIRING_MAX_DAYS: u64 = 7;
/// Clock slack allowed on "Valid until" (§4.1a(b) step 5).
pub const VALID_UNTIL_SLACK_S: u64 = 300;
/// Attempts per link (§4.1a(b)).
pub const MAX_ATTEMPTS: u32 = 3;
/// The code mailbox is deleted at least this long after step 4 (§4.1a(c)), so
/// the page can still read the answer.
pub const CLOSE_AFTER_PAIRED_S: u64 = 180;
/// The code mailbox kept for a restart to delete (owner-only).
pub const CODE_FILE: &str = "portal-code.json";
/// The longest login text the page sends (§4.1a(b): `message` ≤ 400 bytes).
const MESSAGE_MAX_BYTES: usize = 400;
/// `signature` ≤ 4096 hex digits.
const SIGNATURE_MAX_HEX: usize = 4096;

/// The portal's address in the link and in the login text.
pub const PORTAL_URL: &str = "https://orbit.dialectic.com/portal";

/// The login text, byte for byte as the page's `LOGIN_TEXT_DRAFT` (pairing.js,
/// orbit-landing 370d02d; the owner kept its words on 20 Dec).
pub fn login_text(session: &str, valid_until: &str) -> String {
    [
        "Orbit portal pairing".to_string(),
        "This browser will see your Orbit and can pause it. It can't move money or approve anything."
            .to_string(),
        "Portal: orbit.dialectic.com".to_string(),
        format!("Session: {session}"),
        format!("Valid until: {valid_until} UTC"),
    ]
    .join("\n")
}

/// "YYYY-MM-DD HH:MM" in UTC (pairing.js `formatUtcMinute`).
pub fn format_utc_minute(unix_s: u64) -> Option<String> {
    let t = chrono::DateTime::from_timestamp(i64::try_from(unix_s).ok()?, 0)?;
    Some(t.format("%Y-%m-%d %H:%M").to_string())
}

fn parse_utc_minute(text: &str) -> Option<u64> {
    if text.len() != 16 {
        return None;
    }
    let t = chrono::NaiveDateTime::parse_from_str(text, "%Y-%m-%d %H:%M").ok()?;
    let unix = u64::try_from(t.and_utc().timestamp()).ok()?;
    // Round trip: only the canonical spelling is accepted.
    (format_utc_minute(unix).as_deref() == Some(text)).then_some(unix)
}

/// A new link: the secret `L` (kept by the caller, in memory only) and the URL
/// the person opens. The URL is a secret: never logged, never in Activity.
pub fn new_link() -> (Zeroizing<[u8; 32]>, Zeroizing<String>) {
    let mut l = Zeroizing::new([0u8; 32]);
    {
        use rand::RngCore;
        rand::rngs::OsRng.fill_bytes(l.as_mut());
    }
    let url = Zeroizing::new(link_for(&l));
    (l, url)
}

fn link_for(l: &[u8; 32]) -> String {
    format!("{PORTAL_URL}#v=1&k={}", B64.encode(l))
}

/// Why a pairing attempt was refused: the page's codes (§4.1a(b)), plus
/// `owners_unread` when no reference connection could say who owns the wallet
/// (the page shows its general "try again" sentence for it).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Refusal {
    BadTag,
    BadMessage,
    Expired,
    BadSignature,
    NotOwner,
    AttemptsUsed,
    PvUnsupported,
    OwnersUnread,
}

impl Refusal {
    pub fn code(self) -> &'static str {
        match self {
            Refusal::BadTag => "bad_tag",
            Refusal::BadMessage => "bad_message",
            Refusal::Expired => "expired",
            Refusal::BadSignature => "bad_signature",
            Refusal::NotOwner => "not_owner",
            Refusal::AttemptsUsed => "attempts_used",
            Refusal::PvUnsupported => "pv_unsupported",
            Refusal::OwnersUnread => "owners_unread",
        }
    }
}

fn refused_body(r: Refusal) -> Vec<u8> {
    serde_json::json!({"v": 1, "t": "refused", "code": r.code()})
        .to_string()
        .into_bytes()
}

fn b64_exact<const N: usize>(s: &str) -> Option<[u8; N]> {
    let bytes = B64.decode(s).ok()?;
    let arr: [u8; N] = bytes.try_into().ok()?;
    // Canonical only, as the page's `fromB64u`.
    (B64.encode(arr) == s).then_some(arr)
}

/// Step 1, strictly: unknown and duplicate keys are refused by serde.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Hello {
    v: u32,
    t: String,
    pv: Vec<u32>,
    ya: String,
}

/// Step 3, strictly.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Login {
    v: u32,
    t: String,
    tag: String,
    message: String,
    signature: String,
    signer_address: Option<String>,
}

/// One attempt after step 2: its keys and transcript hash.
pub struct Exchange {
    keys: SessionKeys,
    th: [u8; 32],
    pv: u32,
}

impl std::fmt::Debug for Exchange {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Exchange([redacted])")
    }
}

/// Step 2: answer the page's hello. `Ok` holds the share body for o2p and the
/// attempt's keys; `Err` the refusal to send in the clear in its place.
pub fn answer_hello(l: &[u8; 32], body: &[u8]) -> Result<(Vec<u8>, Exchange), Refusal> {
    let hello: Hello = serde_json::from_slice(body).map_err(|_| Refusal::BadMessage)?;
    if hello.v != 1 || hello.t != "hello" || hello.pv.is_empty() || hello.pv.len() > 16 {
        return Err(Refusal::BadMessage);
    }
    // (g) the highest version both speak.
    let pv = hello
        .pv
        .iter()
        .copied()
        .filter(|v| PV_LIST.contains(v))
        .max()
        .ok_or(Refusal::PvUnsupported)?;
    let ya: [u8; 32] = b64_exact(&hello.ya).ok_or(Refusal::BadMessage)?;
    // (a) sid from L, here.
    let sid = PageTokens::code(l).m;
    let orbit = Responder::start(l, &keys::ci(), &sid);
    let yb = orbit.share;
    let isk = orbit.finish(&sid, &ya).ok_or(Refusal::BadMessage)?;
    // The pv list "as sent": the page sends JSON.stringify of a list of integers, which is
    // what serde_json writes for the same list.
    let pv_text = serde_json::to_string(&hello.pv).map_err(|_| Refusal::BadMessage)?;
    let th = keys::transcript_hash(&sid, &ya, &pv_text, &yb, pv);
    let keys = SessionKeys::from_isk(isk);
    let tag = keys.orbit_tag(&th);
    let share = serde_json::json!({
        "v": 1, "t": "share", "pv": pv, "yb": B64.encode(yb), "tag": B64.encode(tag),
    })
    .to_string()
    .into_bytes();
    Ok((share, Exchange { keys, th, pv }))
}

/// What a checked login says: the text, the signature, the hint and the
/// pairing's expiry ("Valid until").
pub struct LoginFacts {
    pub message: String,
    pub signature: Vec<u8>,
    pub signer_hint: Option<Address>,
    pub valid_until: u64,
}

/// Step 5 up to the signature: open the login under `k_c` in slot `seq`, check
/// the page's tag first (b), then the body, the exact text with this
/// exchange's session (e) and "Valid until" (d).
pub fn open_login(
    ex: &Exchange,
    l: &[u8; 32],
    seq: u32,
    sealed: &[u8],
    now: u64,
) -> Result<LoginFacts, Refusal> {
    let sid = PageTokens::code(l).m;
    // Someone without this exchange's key can't produce a body that opens: like a wrong tag.
    let plain = ex
        .keys
        .open_code(&sid, seq, sealed)
        .ok_or(Refusal::BadTag)?;
    let login: Login = serde_json::from_slice(&plain).map_err(|_| Refusal::BadMessage)?;
    if login.v != 1 || login.t != "login" {
        return Err(Refusal::BadMessage);
    }
    let tag: [u8; 32] = b64_exact(&login.tag).ok_or(Refusal::BadTag)?;
    if !ex.keys.page_tag_ok(&ex.th, &tag) {
        return Err(Refusal::BadTag);
    }
    if login.message.len() > MESSAGE_MAX_BYTES {
        return Err(Refusal::BadMessage);
    }
    let sig_hex = login
        .signature
        .strip_prefix("0x")
        .filter(|h| (2..=SIGNATURE_MAX_HEX).contains(&h.len()))
        .ok_or(Refusal::BadSignature)?;
    let signature = hex::decode(sig_hex).map_err(|_| Refusal::BadSignature)?;
    let signer_hint = match login.signer_address.as_deref() {
        None => None,
        Some(a) if a.len() == 42 && a.starts_with("0x") => {
            Some(a.parse::<Address>().map_err(|_| Refusal::BadMessage)?)
        }
        Some(_) => return Err(Refusal::BadMessage),
    };
    // The text: exactly the template with this exchange's session and a canonical time.
    let until_text = login
        .message
        .rsplit_once("\nValid until: ")
        .and_then(|(_, rest)| rest.strip_suffix(" UTC"))
        .ok_or(Refusal::BadMessage)?;
    let valid_until = parse_utc_minute(until_text).ok_or(Refusal::BadMessage)?;
    if login.message != login_text(&keys::session_text(&ex.th), until_text) {
        return Err(Refusal::BadMessage);
    }
    if valid_until <= now {
        return Err(Refusal::Expired);
    }
    if valid_until > now + PAIRING_MAX_DAYS * 86_400 + VALID_UNTIL_SLACK_S {
        return Err(Refusal::BadMessage);
    }
    Ok(LoginFacts {
        message: login.message,
        signature,
        signer_hint,
        valid_until,
    })
}

/// Who signed, if it is an owner of a wallet this Orbit manages, read on chain
/// now. The live check reads the owners through Orbit's reference connections
/// and checks the signature as for sign links (EIP-191, or EIP-1271 with the
/// hint).
pub trait OwnerCheck: Send + Sync {
    fn owner(
        &self,
        message: &str,
        signature: &[u8],
        hint: Option<Address>,
    ) -> impl Future<Output = Result<Address, Refusal>> + Send;
}

/// The pairing as stored (`owner/portal_pairings.rs` row plus the portal's own
/// fields). `secret` is `S` and `inbox` holds `t_o`: the store is owner-only.
#[derive(Serialize, Deserialize)]
pub struct StoredPairing {
    pub id: String,
    pub owner: String,
    pub created_unix: i64,
    pub expires_unix: i64,
    pub last_used_unix: Option<i64>,
    pub pv: u32,
    pub secret: String,
    pub inbox: PortalMailbox,
}

/// The code mailbox kept on disk while a session runs, so a restart can delete it.
#[derive(Serialize, Deserialize)]
struct CodeFile {
    mailbox: PortalMailbox,
}

fn code_path(state_dir: &Path) -> PathBuf {
    state_dir.join(CODE_FILE)
}

/// Write `bytes` to `path` owner-only (0600), through a temp file and rename.
pub(crate) fn write_private(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let tmp = path.with_extension(format!("tmp.{}", std::process::id()));
    {
        use std::io::Write;
        let mut opts = std::fs::OpenOptions::new();
        opts.write(true).create(true).truncate(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600);
        }
        let mut f = opts.open(&tmp)?;
        f.write_all(bytes)?;
        f.sync_all()?;
    }
    std::fs::rename(tmp, path)
}

/// Keep the open code mailbox on disk (owner-only) until it is deleted.
pub fn remember_code(state_dir: &Path, mb: &PortalMailbox) -> std::io::Result<()> {
    let bytes = serde_json::to_vec(&CodeFile {
        mailbox: mb.clone(),
    })
    .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
    write_private(&code_path(state_dir), &bytes)
}

/// A code mailbox an earlier run left open, if any (to delete at start).
pub fn leftover_code(state_dir: &Path) -> Option<PortalMailbox> {
    let bytes = std::fs::read(code_path(state_dir)).ok()?;
    serde_json::from_slice::<CodeFile>(&bytes)
        .ok()
        .map(|c| c.mailbox)
}

/// Forget the code mailbox once it is deleted at the relay.
pub fn forget_code(state_dir: &Path) {
    let _ = std::fs::remove_file(code_path(state_dir));
}

/// How a session ended. Codes and ids only: never the link, a key or a token.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Outcome {
    Paired {
        pairing_id: String,
        owner: Address,
        expires_at: u64,
    },
    /// No pairing: the last refusal, or none when the page never came.
    NotPaired { last: Option<Refusal> },
    /// The relay dropped the mailbox or couldn't be reached.
    RelayLost,
}

/// Wait for the page's message in p2o slot `seq` until the mailbox expires. A later slot is given
/// back with its own number: the page has moved on.
async fn wait_for<T: Transport>(
    client: &Client<T>,
    mb: &PortalMailbox,
    seq: u32,
    clock: &(impl Fn() -> u64 + Sync),
) -> Result<Option<(u32, Vec<u8>)>, RelayError> {
    loop {
        let now = clock();
        if mb.is_expired(now) {
            return Ok(None);
        }
        match client.read_p2o(mb, seq - 1, 25, now).await? {
            Read::Message { seq: got, sealed } => return Ok(Some((got, sealed))),
            Read::Nothing => continue,
            Read::Gone => {
                return Err(RelayError::Refused {
                    status: 404,
                    code: "gone".into(),
                });
            }
        }
    }
}

/// Run one link's code session to its end. `store` keeps a successful pairing
/// (it returns `Err` when the store can't be written: then nothing is sealed as
/// paired). The code mailbox is deleted at the end; after a pairing, no sooner
/// than [`CLOSE_AFTER_PAIRED_S`].
pub async fn run_code_session<T, C, S>(
    client: &Client<T>,
    mb: &PortalMailbox,
    l: Zeroizing<[u8; 32]>,
    check: &C,
    store: S,
    clock: impl Fn() -> u64 + Sync,
    sleep: impl Fn(u64) -> std::pin::Pin<Box<dyn Future<Output = ()> + Send>> + Sync,
) -> Outcome
where
    T: Transport,
    C: OwnerCheck,
    S: Fn(&StoredPairing) -> std::io::Result<()> + Sync,
{
    let sid = PageTokens::code(&l).m;
    let mut last = None;
    let mut outcome = None;
    // The hello of a later attempt, read while this one waited for its login.
    let mut ahead: Option<(u32, Vec<u8>)> = None;
    for attempt in 1..=MAX_ATTEMPTS {
        let (s1, s2) = (2 * attempt - 1, 2 * attempt);
        let hello = match ahead.take() {
            Some((seq, b)) if seq == s1 => b,
            // Skipped by the page: it counts as used.
            Some(later) => {
                ahead = Some(later);
                continue;
            }
            None => match wait_for(client, mb, s1, &clock).await {
                Ok(Some((seq, b))) if seq == s1 => b,
                Ok(_) => break,
                Err(_) => {
                    outcome = Some(Outcome::RelayLost);
                    break;
                }
            },
        };
        let ex = match answer_hello(&l, &hello) {
            Ok((share, ex)) => {
                if !matches!(
                    client.write_o2p(mb, s1, &share, clock()).await,
                    Ok(Written::Stored)
                ) {
                    outcome = Some(Outcome::RelayLost);
                    break;
                }
                ex
            }
            Err(r) => {
                last = Some(r);
                let _ = client.write_o2p(mb, s1, &refused_body(r), clock()).await;
                continue;
            }
        };
        let login = match wait_for(client, mb, s2, &clock).await {
            Ok(Some((seq, b))) if seq == s2 => b,
            // The page started over (a reload, another tab, a declined signature): this exchange is
            // dropped for good, and the attempt counts as used. Hellos are in the odd slots.
            Ok(Some((seq, b))) if seq % 2 == 1 => {
                ahead = Some((seq, b));
                continue;
            }
            Ok(_) => break,
            Err(_) => {
                outcome = Some(Outcome::RelayLost);
                break;
            }
        };
        let reply = |r: Refusal| ex.keys.seal_code(&sid, s2, &refused_body(r));
        let facts = match open_login(&ex, &l, s2, &login, clock()) {
            Ok(f) => f,
            Err(Refusal::BadTag) => {
                // (b) Someone in the middle: no more attempts under this L.
                last = Some(Refusal::BadTag);
                let _ = client
                    .write_o2p(mb, s2, &reply(Refusal::BadTag), clock())
                    .await;
                break;
            }
            Err(r) => {
                last = Some(r);
                let _ = client.write_o2p(mb, s2, &reply(r), clock()).await;
                continue;
            }
        };
        let owner = match check
            .owner(&facts.message, &facts.signature, facts.signer_hint)
            .await
        {
            Ok(a) => a,
            Err(r) => {
                last = Some(r);
                let _ = client.write_o2p(mb, s2, &reply(r), clock()).await;
                continue;
            }
        };
        // (e) Checked: now S, the pairing and its inbox.
        let now = clock();
        let s = ex.keys.pairing_secret();
        let mut id = [0u8; 16];
        {
            use rand::RngCore;
            rand::rngs::OsRng.fill_bytes(&mut id);
        }
        let Ok(inbox) = PortalMailbox::inbox(&s, None, facts.valid_until, now) else {
            last = Some(Refusal::BadMessage);
            break;
        };
        let pairing = StoredPairing {
            id: hex::encode(id),
            owner: owner.to_checksum(None),
            created_unix: now as i64,
            expires_unix: facts.valid_until as i64,
            last_used_unix: None,
            pv: ex.pv,
            secret: hex::encode(s.as_slice()),
            inbox,
        };
        if store(&pairing).is_err() {
            last = Some(Refusal::BadMessage);
            let _ = client
                .write_o2p(mb, s2, &reply(Refusal::BadMessage), clock())
                .await;
            break;
        }
        let paired = serde_json::json!({
            "v": 1, "t": "paired", "pairing_id": pairing.id, "expires_at": facts.valid_until, "pv": ex.pv,
        })
        .to_string()
        .into_bytes();
        let _ = client
            .write_o2p(mb, s2, &ex.keys.seal_code(&sid, s2, &paired), clock())
            .await;
        outcome = Some(Outcome::Paired {
            pairing_id: pairing.id,
            owner,
            expires_at: facts.valid_until,
        });
        sleep(CLOSE_AFTER_PAIRED_S).await;
        break;
    }
    drop(l);
    let _ = client.close_portal(mb).await;
    outcome.unwrap_or(Outcome::NotPaired { last })
}

#[cfg(test)]
#[path = "pairing_tests.rs"]
mod tests;
