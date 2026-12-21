//! The signature return, Orbit's side (protocol 1.3).

use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD as B64;
use rand::RngCore;
use serde::{Deserialize, Serialize};

use crate::relay::envelope::{Dir, LinkKeys, token_hash};
use crate::relay::link::{self, LinkError};
use crate::relay::transport::{HttpRequest, HttpResponse, Method, Transport};

/// Answers a page may write per mailbox (protocol 1.5).
pub const MAX_ANSWERS: u32 = 4;
/// A mailbox never lives longer than this (protocol 1.3).
pub const MAX_LIFETIME_S: u64 = 24 * 3600;
/// Orbit deletes a mailbox no sooner than this after writing the receipt, so
/// an open page still sees it (protocol 1.3, 15 Dec evening).
pub const RECEIPT_GRACE_S: u64 = 180;
/// A pass is used for opens only while it has at least this much time left.
pub const PASS_MARGIN_S: u64 = 60;
/// Mailboxes one pass may open (protocol 3).
pub const PASS_MAX_MAILBOXES: u32 = 5;
/// Request kinds that may use the relay in v1 (protocol 1.5).
pub const KINDS: [&str; 2] = ["message", "delegate"];

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Error {
    /// The relay or curator couldn't be reached; keep the pending return.
    Unreachable(String),
    /// An HTTP refusal: status and the `error` code, if any.
    Refused { status: u16, code: String },
    /// The link fragment or request was refused before anything was sent.
    Link(LinkError),
    /// Kind not allowed on the relay in v1.
    Kind,
    /// `expires_at` not in the future, or more than 24 h ahead.
    Expiry,
    /// Past `expires_at`: drop the pending return and ask again.
    Expired,
    /// Deleting now would hide the receipt from an open page; try at `at`.
    TooEarly { at: u64 },
    /// Curator gives no passes (relay passes off).
    PassesOff,
    /// Curator's daily pass count for this install is used up.
    PassLimit,
    /// The receipt code isn't `[a-z0-9_]{1,64}`.
    ReceiptCode,
    /// A relay or curator URL that isn't https (or local http).
    Url,
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Error::Unreachable(why) => write!(f, "relay unreachable ({why})"),
            Error::Refused { status, code } => write!(f, "relay refused: {status} {code}"),
            Error::Link(e) => write!(f, "{e}"),
            Error::Kind => f.write_str("request kind not allowed on the relay"),
            Error::Expiry => f.write_str("expiry must be in the next 24 hours"),
            Error::Expired => f.write_str("request expired"),
            Error::TooEarly { at } => write!(f, "mailbox can be deleted from {at}"),
            Error::PassesOff => f.write_str("relay passes are off"),
            Error::PassLimit => f.write_str("relay pass limit reached for today"),
            Error::ReceiptCode => f.write_str("receipt code must be [a-z0-9_]{1,64}"),
            Error::Url => f.write_str("relay and curator URLs must use https"),
        }
    }
}

impl std::error::Error for Error {}

impl From<LinkError> for Error {
    fn from(e: LinkError) -> Self {
        Error::Link(e)
    }
}

mod hex32 {
    use serde::{Deserialize, Deserializer, Serializer};
    pub fn serialize<S: Serializer>(v: &[u8; 32], s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(&hex::encode(v))
    }
    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<[u8; 32], D::Error> {
        let s = String::deserialize(d)?;
        hex::decode(&s)
            .ok()
            .and_then(|b| b.try_into().ok())
            .ok_or_else(|| serde::de::Error::custom("expected 64 hex characters"))
    }
}

/// One sign link waiting for its answer. Orbit keeps it in its state dir
/// (mode 600): it holds the link secret and Orbit's own token.
#[derive(Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct PendingReturn {
    #[serde(with = "hex32")]
    k: [u8; 32],
    #[serde(with = "hex32")]
    t_o: [u8; 32],
    pub kind: String,
    pub request_hash: String,
    pub expires_at: u64,
    /// Highest answer number already read.
    pub after: u32,
    /// When the receipt was written (unix s), if it was.
    pub receipt_at: Option<u64>,
}

impl std::fmt::Debug for PendingReturn {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PendingReturn")
            .field("k", &"[redacted]")
            .field("t_o", &"[redacted]")
            .field("kind", &self.kind)
            .field("request_hash", &self.request_hash)
            .field("expires_at", &self.expires_at)
            .field("after", &self.after)
            .field("receipt_at", &self.receipt_at)
            .finish()
    }
}

impl PendingReturn {
    /// A new return for `request_fragment` (`#v=…&kind=…`, without `r`).
    /// Returns it and the full fragment for the link, with `&r=` last.
    pub fn new(request_fragment: &str, expires_at: u64, now: u64) -> Result<(Self, String), Error> {
        let kind = link::param(request_fragment, "kind").ok_or(Error::Kind)?;
        if !KINDS.contains(&kind) {
            return Err(Error::Kind);
        }
        if expires_at <= now || expires_at > now + MAX_LIFETIME_S {
            return Err(Error::Expiry);
        }
        let mut k = [0u8; 32];
        let mut t_o = [0u8; 32];
        rand::rngs::OsRng.fill_bytes(&mut k);
        rand::rngs::OsRng.fill_bytes(&mut t_o);
        let fragment = link::attach_r(request_fragment, &k)?;
        Ok((
            Self {
                k,
                t_o,
                kind: kind.to_string(),
                request_hash: link::request_hash(request_fragment),
                expires_at,
                after: 0,
                receipt_at: None,
            },
            fragment,
        ))
    }

    /// Rebuilds a return from a full link fragment and Orbit's token, e.g.
    /// for the shared test vectors. Orbit itself uses [`PendingReturn::new`].
    pub fn from_link(link_fragment: &str, t_o: [u8; 32], expires_at: u64) -> Result<Self, Error> {
        let (request, k) = link::split_r(link_fragment)?;
        let kind = link::param(request, "kind").ok_or(Error::Kind)?;
        if !KINDS.contains(&kind) {
            return Err(Error::Kind);
        }
        Ok(Self {
            k,
            t_o,
            kind: kind.to_string(),
            request_hash: link::request_hash(request),
            expires_at,
            after: 0,
            receipt_at: None,
        })
    }

    pub fn keys(&self) -> LinkKeys {
        LinkKeys::derive(&self.k)
    }

    pub fn is_expired(&self, now: u64) -> bool {
        now >= self.expires_at
    }

    /// The earliest time Orbit may delete the mailbox.
    pub fn close_due(&self) -> u64 {
        self.receipt_at.map_or(0, |t| t + RECEIPT_GRACE_S)
    }

    fn mailbox_header(&self) -> String {
        B64.encode(self.keys().m)
    }

    fn bearer(&self) -> String {
        format!("Bearer {}", B64.encode(self.t_o))
    }
}

/// One answer that opened, belongs to this request and is well formed. Orbit
/// still checks the signature exactly as a pasted one (O4) and uses the first
/// valid answer; the relay could have stored junk from anyone holding the link.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Answer {
    pub seq: u32,
    pub kind: String,
    pub signature: String,
    pub signer_address: Option<String>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct WireAnswer {
    v: u8,
    kind: String,
    request_hash: String,
    signature: String,
    signer_address: Option<String>,
}

/// What one collect found.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Collected {
    /// In the order the page wrote them.
    pub answers: Vec<Answer>,
    /// Messages that didn't open or didn't belong to this request.
    pub rejected: u32,
    /// Why each of them was not accepted, in order (`seq` is `None` when the relay gave no usable
    /// number). Codes only, never content.
    pub refused: Vec<Refusal>,
    /// The relay no longer has the mailbox (closed, expired or restarted).
    pub gone: bool,
}

/// One answer Orbit didn't accept, and why.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Refusal {
    pub seq: Option<u32>,
    pub reason: &'static str,
}

/// Orbit's receipt to an open page.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Receipt {
    Received,
    /// `refused: <code>`, code `[a-z0-9_]{1,64}`.
    Refused(String),
}

/// A pass from curator, reused for its 10 minutes (up to 5 mailboxes).
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PassGrant {
    pub pass: String,
    pub exp: u64,
}

impl std::fmt::Debug for PassGrant {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PassGrant")
            .field("pass", &"[redacted]")
            .field("exp", &self.exp)
            .finish()
    }
}

/// Keeps the current pass so Orbit asks curator at most once per 10 minutes.
#[derive(Default, Debug)]
pub struct PassCache {
    grant: Option<PassGrant>,
    used: u32,
}

impl PassCache {
    /// The cached pass if it has time and mailboxes left; counts one use.
    pub fn take(&mut self, now: u64) -> Option<String> {
        let g = self.grant.as_ref()?;
        if now + PASS_MARGIN_S >= g.exp || self.used >= PASS_MAX_MAILBOXES {
            return None;
        }
        self.used += 1;
        Some(g.pass.clone())
    }

    pub fn put(&mut self, grant: PassGrant) {
        self.grant = Some(grant);
        self.used = 0;
    }
}

fn valid_signature(s: &str) -> bool {
    s.len() > 2
        && s.len() <= 4096
        && s.starts_with("0x")
        && s[2..].bytes().all(|b| b.is_ascii_hexdigit())
}

fn valid_address(s: &str) -> bool {
    s.len() == 42 && s.starts_with("0x") && s[2..].bytes().all(|b| b.is_ascii_hexdigit())
}

/// Opens and checks one message; `None` if it doesn't belong to `p`.
pub fn open_answer(p: &PendingReturn, seq: u32, sealed: &[u8]) -> Option<Answer> {
    check_answer(p, seq, sealed).ok()
}

/// [`open_answer`], with the reason when an answer is not accepted (a code, never its content).
pub fn check_answer(p: &PendingReturn, seq: u32, sealed: &[u8]) -> Result<Answer, &'static str> {
    if !(1..=MAX_ANSWERS).contains(&seq) {
        return Err("sequence_out_of_range");
    }
    let plain = p
        .keys()
        .open(Dir::P2o, seq, sealed)
        .ok_or("does_not_decrypt")?;
    let a: WireAnswer = serde_json::from_slice(&plain).map_err(|_| "not_an_answer")?;
    // Keys in the protocol's order, nothing else: the bytes must be exactly
    // what this struct writes.
    if serde_json::to_vec(&a).ok().as_deref() != Some(plain.as_slice()) {
        return Err("not_canonical");
    }
    if a.v != 1 {
        return Err("wrong_version");
    }
    if a.kind != p.kind {
        return Err("wrong_kind");
    }
    if a.request_hash != p.request_hash {
        return Err("other_request");
    }
    if !valid_signature(&a.signature) {
        return Err("bad_signature_format");
    }
    if !a.signer_address.as_deref().is_none_or(valid_address) {
        return Err("bad_signer_address");
    }
    Ok(Answer {
        seq,
        kind: a.kind,
        signature: a.signature,
        signer_address: a.signer_address,
    })
}

/// Codes the relay and curator send: `[a-z0-9_]{1,64}`. Anything else is
/// shown as `unknown`, so a hostile server can't put text in Orbit's output.
fn valid_code(c: &str) -> bool {
    (1..=64).contains(&c.len())
        && c.bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
}

pub(crate) fn refused(r: &HttpResponse) -> Error {
    let code = serde_json::from_slice::<serde_json::Value>(&r.body)
        .ok()
        .and_then(|v| v.get("error")?.as_str().map(str::to_string))
        .map(|c| {
            if valid_code(&c) {
                c
            } else {
                "unknown".to_string()
            }
        })
        .unwrap_or_default();
    Error::Refused {
        status: r.status,
        code,
    }
}

fn base_url(u: String) -> Result<String, Error> {
    let parsed = url::Url::parse(&u).map_err(|_| Error::Url)?;
    // No user info: "http://127.0.0.1:80@relay.example" names relay.example.
    if !parsed.username().is_empty() || parsed.password().is_some() {
        return Err(Error::Url);
    }
    let ok = match (parsed.scheme(), parsed.host()) {
        ("https", Some(_)) => true,
        ("http", Some(url::Host::Domain("localhost"))) => true,
        ("http", Some(url::Host::Ipv4(ip))) => ip == std::net::Ipv4Addr::LOCALHOST,
        ("http", Some(url::Host::Ipv6(ip))) => ip.is_loopback(),
        _ => false,
    };
    // Query or fragment on a base URL would corrupt every path built on it.
    if ok && parsed.query().is_none() && parsed.fragment().is_none() {
        // Return the parsed form so later requests see the same host.
        Ok(parsed.as_str().trim_end_matches('/').to_string())
    } else {
        Err(Error::Url)
    }
}

/// Orbit's side of the relay. `relay` and `curator` are base URLs without a
/// trailing slash.
pub struct Client<T> {
    transport: T,
    relay: String,
    curator: String,
}

impl<T: Transport> Client<T> {
    /// Both URLs must be `https://`, or `http://` to 127.0.0.1, localhost or
    /// [::1] for local tests. User info (`name@`) is refused.
    pub fn new(
        transport: T,
        relay: impl Into<String>,
        curator: impl Into<String>,
    ) -> Result<Self, Error> {
        let relay = base_url(relay.into())?;
        let curator = base_url(curator.into())?;
        Ok(Self {
            transport,
            relay,
            curator,
        })
    }

    pub(crate) async fn call(
        &self,
        method: Method,
        url: String,
        headers: Vec<(&'static str, String)>,
        body: Vec<u8>,
    ) -> Result<HttpResponse, Error> {
        self.transport
            .send(HttpRequest {
                method,
                url,
                headers,
                body,
            })
            .await
            .map_err(Error::Unreachable)
            .and_then(|r| {
                // Never follow a redirect: give the transport a client that
                // doesn't (reqwest: `redirect::Policy::none()`).
                if (300..400).contains(&r.status) {
                    Err(Error::Refused {
                        status: r.status,
                        code: "redirect".into(),
                    })
                } else {
                    Ok(r)
                }
            })
    }

    pub(crate) fn relay_url(&self) -> &str {
        &self.relay
    }

    /// A pass from curator for this install's key (`POST /v1/relay-pass`).
    pub async fn fetch_pass(&self, orbit_key: &str) -> Result<PassGrant, Error> {
        let r = self
            .call(
                Method::Post,
                format!("{}/v1/relay-pass", self.curator),
                vec![("authorization", format!("Bearer {orbit_key}"))],
                Vec::new(),
            )
            .await?;
        match r.status {
            200 => serde_json::from_slice(&r.body).map_err(|_| refused(&r)),
            404 => Err(Error::PassesOff),
            429 => Err(Error::PassLimit),
            _ => Err(refused(&r)),
        }
    }

    /// A pass: the cached one while it lasts, else a fresh one from curator.
    pub async fn pass(
        &self,
        cache: &mut PassCache,
        orbit_key: &str,
        now: u64,
    ) -> Result<String, Error> {
        if let Some(p) = cache.take(now) {
            return Ok(p);
        }
        cache.put(self.fetch_pass(orbit_key).await?);
        cache.take(now).ok_or(Error::PassesOff)
    }

    /// Opens the mailbox (`POST /v1/mailbox`). Safe to repeat.
    pub async fn open(&self, p: &PendingReturn, pass: &str, now: u64) -> Result<(), Error> {
        if p.is_expired(now) {
            return Err(Error::Expired);
        }
        let keys = p.keys();
        let body = serde_json::json!({
            "write_sha256": token_hash(&keys.w),
            "read_sha256": token_hash(&keys.rd),
            "orbit_sha256": token_hash(&p.t_o),
            "expires_at": p.expires_at,
            "kind": "sign",
        });
        let r = self
            .call(
                Method::Post,
                format!("{}/v1/mailbox", self.relay),
                vec![
                    ("x-relay-mailbox", p.mailbox_header()),
                    ("x-relay-pass", pass.to_string()),
                    ("content-type", "application/json".into()),
                ],
                body.to_string().into_bytes(),
            )
            .await?;
        match r.status {
            200 | 201 => Ok(()),
            _ => Err(refused(&r)),
        }
    }

    /// Reads every new answer (`GET /v1/message`, no waiting). Call on every
    /// wake, before other work. Past expiry it returns `Expired`: drop the
    /// pending return and ask again.
    pub async fn collect(&self, p: &mut PendingReturn, now: u64) -> Result<Collected, Error> {
        if p.is_expired(now) {
            return Err(Error::Expired);
        }
        let mut out = Collected::default();
        // At most one read per slot, whatever the relay answers.
        for _ in 0..MAX_ANSWERS {
            if p.after >= MAX_ANSWERS {
                break;
            }
            let r = self
                .call(
                    Method::Get,
                    format!("{}/v1/message", self.relay),
                    vec![
                        ("x-relay-mailbox", p.mailbox_header()),
                        ("authorization", p.bearer()),
                        ("x-relay-dir", "p2o".into()),
                        ("x-relay-after", p.after.to_string()),
                        ("x-relay-wait", "0".into()),
                    ],
                    Vec::new(),
                )
                .await?;
            match r.status {
                200 => {}
                204 => break,
                404 => {
                    out.gone = true;
                    break;
                }
                _ => return Err(refused(&r)),
            }
            // A number must move forward; anything else ends this collect.
            let mut refuse = |seq: Option<u32>, reason: &'static str| {
                out.rejected += 1;
                out.refused.push(Refusal { seq, reason });
            };
            let Some(seq) = r.header("x-relay-seq").and_then(|s| s.parse::<u32>().ok()) else {
                refuse(None, "no_sequence_number");
                break;
            };
            if seq <= p.after {
                refuse(Some(seq), "sequence_not_after_cursor");
                break;
            }
            if seq > MAX_ANSWERS {
                refuse(Some(seq), "sequence_out_of_range");
                break;
            }
            p.after = seq;
            match check_answer(p, seq, &r.body) {
                Ok(a) => out.answers.push(a),
                Err(reason) => refuse(Some(seq), reason),
            }
        }
        Ok(out)
    }

    /// Writes the receipt once (`PUT /v1/message`, o2p, number 1) and starts
    /// the 3-minute wait before the mailbox may be deleted. A second call
    /// does nothing.
    pub async fn write_receipt(
        &self,
        p: &mut PendingReturn,
        receipt: &Receipt,
        now: u64,
    ) -> Result<(), Error> {
        if p.receipt_at.is_some() {
            return Ok(());
        }
        if p.is_expired(now) {
            return Err(Error::Expired);
        }
        let text = match receipt {
            Receipt::Received => "received".to_string(),
            Receipt::Refused(code) => {
                let ok = !code.is_empty()
                    && code.len() <= 64
                    && code
                        .bytes()
                        .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_');
                if !ok {
                    return Err(Error::ReceiptCode);
                }
                format!("refused: {code}")
            }
        };
        let sealed = p.keys().seal(Dir::O2p, 1, text.as_bytes());
        let r = self
            .call(
                Method::Put,
                format!("{}/v1/message", self.relay),
                vec![
                    ("x-relay-mailbox", p.mailbox_header()),
                    ("authorization", p.bearer()),
                    ("x-relay-dir", "o2p".into()),
                    ("x-relay-seq", "1".into()),
                    ("content-type", "application/octet-stream".into()),
                ],
                sealed,
            )
            .await?;
        match r.status {
            200 | 201 => {
                p.receipt_at = Some(now);
                Ok(())
            }
            // Already written (e.g. an earlier try whose answer was lost).
            409 if matches!(refused(&r), Error::Refused { ref code, .. } if code == "slot_taken") =>
            {
                p.receipt_at = Some(now);
                Ok(())
            }
            _ => Err(refused(&r)),
        }
    }

    /// Deletes the mailbox (`DELETE /v1/mailbox`), but never sooner than 3
    /// minutes after the receipt. Already gone counts as done.
    pub async fn close(&self, p: &PendingReturn, now: u64) -> Result<(), Error> {
        let due = p.close_due();
        if now < due {
            return Err(Error::TooEarly { at: due });
        }
        let r = self
            .call(
                Method::Delete,
                format!("{}/v1/mailbox", self.relay),
                vec![
                    ("x-relay-mailbox", p.mailbox_header()),
                    ("authorization", p.bearer()),
                ],
                Vec::new(),
            )
            .await?;
        match r.status {
            200 | 204 | 404 => Ok(()),
            _ => Err(refused(&r)),
        }
    }
}
