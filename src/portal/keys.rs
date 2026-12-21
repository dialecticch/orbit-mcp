//! The portal's key schedule (relay-protocol-v1 §4.1a(b)-(d)), Orbit's side
//! of the page's `public/portal/pairing.js` and `bytes.js`. HKDF-SHA256 with
//! the salt `orbit-portal-v1` throughout; AES-256-GCM messages as
//! nonce(12) ‖ ciphertext ‖ tag; HMAC-SHA256 key confirmation.
//!
//! The mailbox addressing (`m`, the page's tokens) is the vendored relay
//! client's [`crate::relay::PageTokens`]; this module holds the keys that
//! seal and open what goes through those mailboxes.
//!
//! Versioning: every pairing message carries `v` and the protocol version
//! list `pv`, and both go into the transcript hash. A later version (a second,
//! post-quantum key share in the read-write portal) is a new `pv` value with
//! its own fields, so a v1 transcript can never be replayed as a later one.

use aes_gcm::aead::{Aead, KeyInit, Payload};
use aes_gcm::{Aes256Gcm, Nonce};
use hkdf::Hkdf;
use hmac::{Hmac, Mac};
use sha2::{Digest, Sha256};
use zeroize::{Zeroize, Zeroizing};

/// HKDF salt (bytes.js `SALT`; the vendored client's `relay::portal::SALT`).
pub const SALT: &[u8] = crate::relay::portal::SALT;
/// The page's origin, as pairing.js `PORTAL_ORIGIN`.
pub const PORTAL_ORIGIN: &str = "https://orbit.dialectic.com";
/// CPace channel identifier (pairing.js `CI`).
pub fn ci() -> Vec<u8> {
    format!("orbit-portal-v1|{PORTAL_ORIGIN}").into_bytes()
}
/// The portal protocol versions this Orbit speaks (pairing.js `PV_LIST`).
pub const PV_LIST: &[u32] = &[1];

type HmacSha256 = Hmac<Sha256>;

/// `len` bytes of HKDF-SHA256(salt, ikm) expanded with `info`.
pub fn hkdf<const N: usize>(ikm: &[u8], info: &str) -> Zeroizing<[u8; N]> {
    let mut out = Zeroizing::new([0u8; N]);
    Hkdf::<Sha256>::new(Some(SALT), ikm)
        .expand(info.as_bytes(), out.as_mut())
        .expect("HKDF output length is within bounds");
    out
}

/// 2-byte big-endian length ‖ x (bytes.js `lv`). The pairing fields are short;
/// a longer one is a programming error.
pub fn lv(x: &[u8]) -> Vec<u8> {
    let n = u16::try_from(x.len()).expect("lv field over 65535 bytes");
    let mut out = n.to_be_bytes().to_vec();
    out.extend_from_slice(x);
    out
}

/// The transcript hash `th` (pairing.js `transcriptHash`):
/// SHA-256(lv(CI) ‖ lv(sid) ‖ lv(ya) ‖ lv(pv list as the page sent it) ‖ lv(yb) ‖ lv(pv)).
pub fn transcript_hash(sid: &[u8], ya: &[u8], pv_list_text: &str, yb: &[u8], pv: u32) -> [u8; 32] {
    let mut h = Sha256::new();
    for part in [
        lv(&ci()),
        lv(sid),
        lv(ya),
        lv(pv_list_text.as_bytes()),
        lv(yb),
        lv(pv.to_string().as_bytes()),
    ] {
        h.update(part);
    }
    h.finalize().into()
}

/// The session id the person sees in the login text: the first 32 hex digits of `th`.
pub fn session_text(th: &[u8; 32]) -> String {
    hex::encode(&th[..16])
}

/// Keys of one pairing attempt, from the CPace ISK (pairing.js `sessionKeys`).
pub struct SessionKeys {
    ko: Zeroizing<[u8; 32]>,
    kp: Zeroizing<[u8; 32]>,
    kc: Zeroizing<[u8; 32]>,
    isk: Zeroizing<[u8; 64]>,
}

impl std::fmt::Debug for SessionKeys {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("SessionKeys([redacted])")
    }
}

impl SessionKeys {
    pub fn from_isk(isk: Zeroizing<[u8; 64]>) -> Self {
        Self {
            ko: hkdf::<32>(isk.as_slice(), "confirm-orbit"),
            kp: hkdf::<32>(isk.as_slice(), "confirm-page"),
            kc: hkdf::<32>(isk.as_slice(), "code-channel"),
            isk,
        }
    }

    /// Orbit's confirmation tag: HMAC(Ko, "orbit|" ‖ th).
    pub fn orbit_tag(&self, th: &[u8; 32]) -> [u8; 32] {
        let mut m =
            <HmacSha256 as Mac>::new_from_slice(self.ko.as_slice()).expect("any key length");
        m.update(b"orbit|");
        m.update(th);
        m.finalize().into_bytes().into()
    }

    /// Whether `tag` is the page's confirmation, HMAC(Kp, "page|" ‖ th), in constant time.
    pub fn page_tag_ok(&self, th: &[u8; 32], tag: &[u8]) -> bool {
        let mut m =
            <HmacSha256 as Mac>::new_from_slice(self.kp.as_slice()).expect("any key length");
        m.update(b"page|");
        m.update(th);
        m.verify_slice(tag).is_ok()
    }

    /// Seal a code-channel message (Orbit → page) in slot `seq`.
    pub fn seal_code(&self, m: &[u8; 16], seq: u32, plaintext: &[u8]) -> Vec<u8> {
        seal(&self.kc, &code_aad(m, "o2p", seq), plaintext)
    }

    /// Open a code-channel message (page → Orbit) from slot `seq`.
    pub fn open_code(&self, m: &[u8; 16], seq: u32, body: &[u8]) -> Option<Zeroizing<Vec<u8>>> {
        open(&self.kc, &code_aad(m, "p2o", seq), body)
    }

    /// The pairing secret `S` (§4.1a(d)), once the login has been accepted.
    pub fn pairing_secret(&self) -> Zeroizing<[u8; 32]> {
        hkdf::<32>(self.isk.as_slice(), "pairing-secret")
    }
}

/// The AAD of a code-channel message (pairing.js `codeAad`):
/// "orbit-portal-v1|code|" ‖ m ‖ "|" dir "|" ‖ u32be(seq).
pub fn code_aad(m: &[u8; 16], dir: &str, seq: u32) -> Vec<u8> {
    let mut a = b"orbit-portal-v1|code|".to_vec();
    a.extend_from_slice(m);
    a.extend_from_slice(format!("|{dir}|").as_bytes());
    a.extend_from_slice(&seq.to_be_bytes());
    a
}

/// A pairing's two message keys, from `S` (pairing.js `pairingKeysFromBase`).
pub struct PairingKeys {
    /// page → Orbit (pause requests).
    p2o: Zeroizing<[u8; 32]>,
    /// Orbit → page (snapshots, receipts).
    o2p: Zeroizing<[u8; 32]>,
}

impl std::fmt::Debug for PairingKeys {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("PairingKeys([redacted])")
    }
}

impl PairingKeys {
    pub fn from_secret(s: &[u8; 32]) -> Self {
        Self {
            p2o: hkdf::<32>(s, "p2o"),
            o2p: hkdf::<32>(s, "o2p"),
        }
    }

    /// Seal a message for the page under `aad` (the snapshot's AAD is part 4's).
    pub fn seal_o2p(&self, aad: &[u8], plaintext: &[u8]) -> Vec<u8> {
        seal(&self.o2p, aad, plaintext)
    }

    /// Open a message from the page under `aad`.
    pub fn open_p2o(&self, aad: &[u8], body: &[u8]) -> Option<Zeroizing<Vec<u8>>> {
        open(&self.p2o, aad, body)
    }
}

/// nonce(12) ‖ AES-256-GCM(key, nonce, aad, plaintext) (bytes.js `seal`).
pub fn seal(key: &[u8; 32], aad: &[u8], plaintext: &[u8]) -> Vec<u8> {
    let mut nonce = [0u8; 12];
    {
        use rand::RngCore;
        rand::rngs::OsRng.fill_bytes(&mut nonce);
    }
    seal_with_nonce(key, aad, plaintext, nonce)
}

fn seal_with_nonce(key: &[u8; 32], aad: &[u8], plaintext: &[u8], nonce: [u8; 12]) -> Vec<u8> {
    let cipher = Aes256Gcm::new(key.into());
    let ct = cipher
        .encrypt(
            &Nonce::from(nonce),
            Payload {
                msg: plaintext,
                aad,
            },
        )
        .expect("AES-GCM encryption of an in-memory message");
    let mut out = nonce.to_vec();
    out.extend(ct);
    out
}

/// The plaintext, or `None` when the body doesn't open under this key and AAD (bytes.js `open`).
pub fn open(key: &[u8; 32], aad: &[u8], body: &[u8]) -> Option<Zeroizing<Vec<u8>>> {
    if body.len() < 28 {
        return None;
    }
    let nonce = Nonce::from(<[u8; 12]>::try_from(&body[..12]).ok()?);
    let cipher = Aes256Gcm::new(key.into());
    cipher
        .decrypt(
            &nonce,
            Payload {
                msg: &body[12..],
                aad,
            },
        )
        .ok()
        .map(Zeroizing::new)
}

/// Wipe a buffer that held secret bytes.
pub fn wipe(b: &mut [u8]) {
    b.zeroize();
}

/// Test-only access to the page's half (the simulated page in pairing tests).
#[cfg(test)]
pub(crate) fn tests_kp(k: &SessionKeys) -> Zeroizing<[u8; 32]> {
    k.kp.clone()
}
#[cfg(test)]
pub(crate) fn tests_seal_p2o(k: &PairingKeys, aad: &[u8], plain: &[u8]) -> Vec<u8> {
    seal(&k.p2o, aad, plain)
}
#[cfg(test)]
pub(crate) fn tests_seal_p2o_code(
    k: &SessionKeys,
    m: &[u8; 16],
    seq: u32,
    plain: &[u8],
) -> Vec<u8> {
    seal(&k.kc, &code_aad(m, "p2o", seq), plain)
}
#[cfg(test)]
pub(crate) fn tests_open_o2p_code(
    k: &SessionKeys,
    m: &[u8; 16],
    seq: u32,
    body: &[u8],
) -> Option<Zeroizing<Vec<u8>>> {
    open(&k.kc, &code_aad(m, "o2p", seq), body)
}

#[cfg(test)]
#[path = "keys_tests.rs"]
mod tests;
