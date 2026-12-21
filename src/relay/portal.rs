//! Orbit's side of the portal mailboxes (protocol 4.1a(c) and 4.2): the
//! `code` mailbox where a page and Orbit meet once, and the `inbox` a paired
//! page and Orbit share for up to 7 days.
//!
//! This module only addresses mailboxes and moves bytes. The keys that seal
//! what travels in them (`k_c`, the inbox's `p2o`/`o2p` keys) belong to the
//! portal's key schedule, not to the relay client.
//!
//! Derivations, HKDF-SHA256 with salt `orbit-portal-v1` (not the sign links'
//! `orbit-relay-v1`, so the two kinds never share an id or token):
//! - from the link secret `L`: `code-mailbox` (16 bytes), `code-page-write`,
//!   `code-page-read` (32 bytes each);
//! - from the pairing secret `S`: `inbox` (16 bytes), `page-write`,
//!   `page-read` (32 bytes each).
//!
//! Orbit's own token `t_o` is random for both and never derived.

use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD as B64;
use hkdf::Hkdf;
use rand::RngCore;
use serde::{Deserialize, Serialize};
use sha2::Sha256;

use crate::relay::client::{Client, Error, refused};
use crate::relay::envelope::token_hash;
use crate::relay::transport::{Method, Transport};

pub const SALT: &[u8] = b"orbit-portal-v1";

/// Longest a code mailbox may live at the relay (protocol 4.1a(c)).
pub const CODE_MAX_LIFETIME_S: u64 = 15 * 60;
/// Orbit's own, shorter limit for a code (protocol 4.1a(c)).
pub const CODE_LIFETIME_S: u64 = 10 * 60;
/// Slots each way in a code mailbox; seq outside 1..=6 gets 400.
pub const CODE_SLOTS: u32 = 6;
/// Longest an inbox may live from now, at every (re-)open (protocol 4.2).
pub const INBOX_MAX_LIFETIME_S: u64 = 7 * 24 * 3600;
/// Pause slots page -> Orbit in an inbox (protocol 4.2).
pub const INBOX_P2O_SLOTS: u32 = 4;
/// Largest snapshot Orbit may write (protocol 4.2).
pub const SNAPSHOT_MAX_BYTES: usize = 128 * 1024;
/// Largest message in any other slot.
pub const MESSAGE_MAX_BYTES: usize = 4096;
/// The relay waits at most this long on a read (protocol 3a).
pub const MAX_WAIT_S: u64 = 25;

/// The two portal kinds (`"kind"` in the open body).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PortalKind {
    Code,
    Inbox,
}

impl PortalKind {
    pub fn as_str(self) -> &'static str {
        match self {
            PortalKind::Code => "code",
            PortalKind::Inbox => "inbox",
        }
    }

    fn max_lifetime_s(self) -> u64 {
        match self {
            PortalKind::Code => CODE_MAX_LIFETIME_S,
            PortalKind::Inbox => INBOX_MAX_LIFETIME_S,
        }
    }

    fn p2o_slots(self) -> u32 {
        match self {
            PortalKind::Code => CODE_SLOTS,
            PortalKind::Inbox => INBOX_P2O_SLOTS,
        }
    }
}

/// The page's side of one portal mailbox: its id and the page's two tokens.
/// Orbit needs the tokens only to send their hashes when it opens the
/// mailbox.
#[derive(Clone, PartialEq, Eq)]
pub struct PageTokens {
    pub m: [u8; 16],
    pub w: [u8; 32],
    pub rd: [u8; 32],
}

impl std::fmt::Debug for PageTokens {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("PageTokens([redacted])")
    }
}

fn derive(ikm: &[u8; 32], id_info: &str, w_info: &str, rd_info: &str) -> PageTokens {
    let hk = Hkdf::<Sha256>::new(Some(SALT), ikm);
    let mut m = [0u8; 16];
    let mut w = [0u8; 32];
    let mut rd = [0u8; 32];
    hk.expand(id_info.as_bytes(), &mut m).expect("16 bytes");
    hk.expand(w_info.as_bytes(), &mut w).expect("32 bytes");
    hk.expand(rd_info.as_bytes(), &mut rd).expect("32 bytes");
    PageTokens { m, w, rd }
}

impl PageTokens {
    /// `m_c`, `w_c`, `rd_c` from the link secret `L` (protocol 4.1a(c)).
    pub fn code(l: &[u8; 32]) -> Self {
        derive(l, "code-mailbox", "code-page-write", "code-page-read")
    }

    /// The inbox id and the page's tokens from the pairing secret `S`
    /// (protocol 4.1a(d)).
    pub fn inbox(s: &[u8; 32]) -> Self {
        derive(s, "inbox", "page-write", "page-read")
    }
}

/// One portal mailbox as Orbit keeps it: kind, id, the hashes of the page's
/// tokens, Orbit's own token and the expiry. Holds no key that opens a
/// message, but `t_o` lets anyone act as Orbit on this mailbox: store it like
/// a pending return (state dir, owner-only).
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PortalMailbox {
    pub kind: PortalKind,
    #[serde(with = "hex16")]
    pub m: [u8; 16],
    pub write_sha256: String,
    pub read_sha256: String,
    #[serde(with = "hex32")]
    pub t_o: [u8; 32],
    pub expires_at: u64,
}

impl std::fmt::Debug for PortalMailbox {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PortalMailbox")
            .field("kind", &self.kind)
            .field("expires_at", &self.expires_at)
            .finish_non_exhaustive()
    }
}

mod hex16 {
    use serde::{Deserialize, Deserializer, Serializer};
    pub fn serialize<S: Serializer>(v: &[u8; 16], s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(&hex::encode(v))
    }
    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<[u8; 16], D::Error> {
        let s = String::deserialize(d)?;
        hex::decode(s)
            .ok()
            .and_then(|b| b.try_into().ok())
            .ok_or_else(|| serde::de::Error::custom("expected 32 hex characters"))
    }
}

mod hex32 {
    use serde::{Deserialize, Deserializer, Serializer};
    pub fn serialize<S: Serializer>(v: &[u8; 32], s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(&hex::encode(v))
    }
    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<[u8; 32], D::Error> {
        let s = String::deserialize(d)?;
        hex::decode(s)
            .ok()
            .and_then(|b| b.try_into().ok())
            .ok_or_else(|| serde::de::Error::custom("expected 64 hex characters"))
    }
}

fn random_t_o() -> [u8; 32] {
    let mut t = [0u8; 32];
    rand::rngs::OsRng.fill_bytes(&mut t);
    t
}

impl PortalMailbox {
    fn new(
        kind: PortalKind,
        page: &PageTokens,
        t_o: [u8; 32],
        expires_at: u64,
        now: u64,
    ) -> Result<Self, Error> {
        let mb = Self {
            kind,
            m: page.m,
            write_sha256: token_hash(&page.w),
            read_sha256: token_hash(&page.rd),
            t_o,
            expires_at,
        };
        mb.check_expiry(now)?;
        Ok(mb)
    }

    /// A code mailbox for link secret `L`, living `CODE_LIFETIME_S` from now.
    pub fn code(l: &[u8; 32], now: u64) -> Self {
        Self::new(
            PortalKind::Code,
            &PageTokens::code(l),
            random_t_o(),
            now + CODE_LIFETIME_S,
            now,
        )
        .expect("10 minutes is within the code limit")
    }

    /// An inbox for pairing secret `S`. `t_o` is the one Orbit stored with
    /// the pairing (the relay refuses other hashes on a re-open); `None`
    /// makes a new one, at pairing time. `expires_at` is the pairing's
    /// expiry; [`PortalMailbox::reopen_expiry`] caps it at 7 days from now.
    pub fn inbox(
        s: &[u8; 32],
        t_o: Option<[u8; 32]>,
        expires_at: u64,
        now: u64,
    ) -> Result<Self, Error> {
        Self::new(
            PortalKind::Inbox,
            &PageTokens::inbox(s),
            t_o.unwrap_or_else(random_t_o),
            Self::reopen_expiry(expires_at, now),
            now,
        )
    }

    /// The expiry for an inbox (re-)open: the pairing's expiry, capped at 7
    /// days from now (protocol 4.2).
    pub fn reopen_expiry(pairing_expires_at: u64, now: u64) -> u64 {
        pairing_expires_at.min(now + INBOX_MAX_LIFETIME_S)
    }

    fn check_expiry(&self, now: u64) -> Result<(), Error> {
        if self.expires_at <= now || self.expires_at - now > self.kind.max_lifetime_s() {
            return Err(Error::Expiry);
        }
        Ok(())
    }

    pub fn is_expired(&self, now: u64) -> bool {
        now >= self.expires_at
    }

    pub fn mailbox_header(&self) -> String {
        B64.encode(self.m)
    }

    pub fn bearer(&self) -> String {
        format!("Bearer {}", B64.encode(self.t_o))
    }

    fn headers(&self) -> Vec<(&'static str, String)> {
        vec![
            ("x-relay-mailbox", self.mailbox_header()),
            ("authorization", self.bearer()),
        ]
    }
}

/// What a read found.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Read {
    /// A message numbered above `after`: its number and sealed bytes.
    Message { seq: u32, sealed: Vec<u8> },
    /// Nothing newer (yet).
    Nothing,
    /// The relay doesn't hold this mailbox (deleted, expired, restarted, or
    /// never opened): the same 404 a wrong token gets.
    Gone,
}

/// How a write ended.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Written {
    /// Stored (or the same bytes were already there: a retry).
    Stored,
    /// Code mailbox: the slot holds other bytes. Inbox: the snapshot slot
    /// already holds this or a higher number.
    Taken,
    /// The relay doesn't hold this mailbox.
    Gone,
}

impl<T: Transport> Client<T> {
    /// Opens a portal mailbox (`POST /v1/mailbox`, `"kind":"code"` or
    /// `"inbox"`). Safe to repeat. For an inbox, every run re-opens it with
    /// the same hashes and a new expiry ([`PortalMailbox::reopen_expiry`]);
    /// the relay keeps its messages and the pass slot isn't used again.
    pub async fn open_portal(&self, mb: &PortalMailbox, pass: &str, now: u64) -> Result<(), Error> {
        mb.check_expiry(now)?;
        let body = serde_json::json!({
            "write_sha256": mb.write_sha256,
            "read_sha256": mb.read_sha256,
            "orbit_sha256": token_hash(&mb.t_o),
            "expires_at": mb.expires_at,
            "kind": mb.kind.as_str(),
        });
        let r = self
            .call(
                Method::Post,
                format!("{}/v1/mailbox", self.relay_url()),
                vec![
                    ("x-relay-mailbox", mb.mailbox_header()),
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

    /// Reads the first page -> Orbit message numbered above `after`
    /// (`GET /v1/message`), waiting up to `wait_s` (capped at 25 s). The
    /// bytes are returned sealed: the caller opens them with its own key and
    /// AAD. A number that isn't above `after` or is past the kind's slots is
    /// refused here, so a misbehaving relay can't loop the caller.
    pub async fn read_p2o(
        &self,
        mb: &PortalMailbox,
        after: u32,
        wait_s: u64,
        now: u64,
    ) -> Result<Read, Error> {
        if mb.is_expired(now) {
            return Err(Error::Expired);
        }
        let mut headers = mb.headers();
        headers.push(("x-relay-dir", "p2o".into()));
        headers.push(("x-relay-after", after.to_string()));
        headers.push(("x-relay-wait", wait_s.min(MAX_WAIT_S).to_string()));
        let r = self
            .call(
                Method::Get,
                format!("{}/v1/message", self.relay_url()),
                headers,
                Vec::new(),
            )
            .await?;
        match r.status {
            200 => {}
            204 => return Ok(Read::Nothing),
            404 => return Ok(Read::Gone),
            _ => return Err(refused(&r)),
        }
        let seq = r
            .header("x-relay-seq")
            .and_then(|s| s.parse::<u32>().ok())
            .filter(|&s| s > after && s <= mb.kind.p2o_slots())
            .ok_or(Error::Refused {
                status: 200,
                code: "bad_seq".into(),
            })?;
        Ok(Read::Message {
            seq,
            sealed: r.body,
        })
    }

    /// Writes an Orbit -> page message (`PUT /v1/message`, o2p). Code
    /// mailbox: write-once slots 1..=6. Inbox: the snapshot, which only a
    /// higher number replaces.
    pub async fn write_o2p(
        &self,
        mb: &PortalMailbox,
        seq: u32,
        sealed: &[u8],
        now: u64,
    ) -> Result<Written, Error> {
        if mb.is_expired(now) {
            return Err(Error::Expired);
        }
        let (max_seq, max_bytes) = match mb.kind {
            PortalKind::Code => (CODE_SLOTS, MESSAGE_MAX_BYTES),
            PortalKind::Inbox => (u32::MAX, SNAPSHOT_MAX_BYTES),
        };
        if seq == 0 || seq > max_seq || sealed.len() > max_bytes {
            return Err(Error::Refused {
                status: 400,
                code: "bad_message".into(),
            });
        }
        let mut headers = mb.headers();
        headers.push(("x-relay-dir", "o2p".into()));
        headers.push(("x-relay-seq", seq.to_string()));
        headers.push(("content-type", "application/octet-stream".into()));
        let r = self
            .call(
                Method::Put,
                format!("{}/v1/message", self.relay_url()),
                headers,
                sealed.to_vec(),
            )
            .await?;
        match r.status {
            200 | 201 => Ok(Written::Stored),
            409 => Ok(Written::Taken),
            404 => Ok(Written::Gone),
            _ => Err(refused(&r)),
        }
    }

    /// Frees a pause slot Orbit has applied (`DELETE /v1/message`, p2o).
    /// Inbox only; call it only after the pause and its `pause_id` are
    /// stored (protocol 3a). Idempotent; already gone counts as done.
    pub async fn free_p2o(&self, mb: &PortalMailbox, seq: u32, now: u64) -> Result<(), Error> {
        if mb.kind != PortalKind::Inbox {
            return Err(Error::Kind);
        }
        if mb.is_expired(now) {
            return Err(Error::Expired);
        }
        if seq == 0 || seq > INBOX_P2O_SLOTS {
            return Err(Error::Refused {
                status: 400,
                code: "bad_seq".into(),
            });
        }
        let mut headers = mb.headers();
        headers.push(("x-relay-dir", "p2o".into()));
        headers.push(("x-relay-seq", seq.to_string()));
        let r = self
            .call(
                Method::Delete,
                format!("{}/v1/message", self.relay_url()),
                headers,
                Vec::new(),
            )
            .await?;
        match r.status {
            200 | 204 | 404 => Ok(()),
            _ => Err(refused(&r)),
        }
    }

    /// Deletes a portal mailbox (`DELETE /v1/mailbox`): a code mailbox at
    /// least 3 minutes after step 4, after 3 failed attempts or at expiry;
    /// an inbox when the pairing ends. The caller keeps those times. Already
    /// gone counts as done.
    pub async fn close_portal(&self, mb: &PortalMailbox) -> Result<(), Error> {
        let r = self
            .call(
                Method::Delete,
                format!("{}/v1/mailbox", self.relay_url()),
                mb.headers(),
                Vec::new(),
            )
            .await?;
        match r.status {
            200 | 204 | 404 => Ok(()),
            _ => Err(refused(&r)),
        }
    }
}
