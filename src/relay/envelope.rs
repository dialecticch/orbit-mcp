//! Keys and sealing (protocol 1.2 and 1.4): HKDF-SHA256 from `K` with salt
//! `orbit-relay-v1`; AES-256-GCM, a random 12-byte nonce, AAD
//! `orbit-relay-v1|` ‖ m ‖ `|p2o|` or `|o2p|` ‖ seq (u32 big-endian); on the
//! wire `nonce ‖ ciphertext ‖ tag`.

use aes_gcm::aead::{Aead, Payload};
use aes_gcm::{Aes256Gcm, KeyInit, Nonce};
use hkdf::Hkdf;
use rand::RngCore;
use sha2::{Digest, Sha256};

pub const SALT: &[u8] = b"orbit-relay-v1";

/// Which way a message travels.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Dir {
    /// Page to Orbit: answers.
    P2o,
    /// Orbit to page: the receipt.
    O2p,
}

impl Dir {
    pub fn as_str(self) -> &'static str {
        match self {
            Dir::P2o => "p2o",
            Dir::O2p => "o2p",
        }
    }
}

/// Everything one link secret `K` yields.
#[derive(Clone)]
pub struct LinkKeys {
    pub m: [u8; 16],
    pub k_p2o: [u8; 32],
    pub k_o2p: [u8; 32],
    pub w: [u8; 32],
    pub rd: [u8; 32],
}

impl std::fmt::Debug for LinkKeys {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("LinkKeys([redacted])")
    }
}

fn expand(hk: &Hkdf<Sha256>, info: &str) -> [u8; 32] {
    let mut out = [0u8; 32];
    hk.expand(info.as_bytes(), &mut out)
        .expect("32 bytes is a valid HKDF-SHA256 length");
    out
}

impl LinkKeys {
    pub fn derive(k: &[u8; 32]) -> Self {
        let hk = Hkdf::<Sha256>::new(Some(SALT), k);
        let mut m = [0u8; 16];
        m.copy_from_slice(&expand(&hk, "mailbox")[..16]);
        Self {
            m,
            k_p2o: expand(&hk, "p2o"),
            k_o2p: expand(&hk, "o2p"),
            w: expand(&hk, "page-write"),
            rd: expand(&hk, "page-read"),
        }
    }

    pub fn aad(&self, dir: Dir, seq: u32) -> Vec<u8> {
        let mut a = Vec::with_capacity(SALT.len() + 16 + 5 + 4 + 1);
        a.extend_from_slice(SALT);
        a.push(b'|');
        a.extend_from_slice(&self.m);
        a.push(b'|');
        a.extend_from_slice(dir.as_str().as_bytes());
        a.push(b'|');
        a.extend_from_slice(&seq.to_be_bytes());
        a
    }

    fn cipher(&self, dir: Dir) -> Aes256Gcm {
        let key = match dir {
            Dir::P2o => &self.k_p2o,
            Dir::O2p => &self.k_o2p,
        };
        Aes256Gcm::new_from_slice(key).expect("32-byte key")
    }

    /// Seal with a given nonce. Only test vectors fix the nonce.
    #[doc(hidden)]
    pub fn seal_with_nonce(&self, dir: Dir, seq: u32, plain: &[u8], nonce: [u8; 12]) -> Vec<u8> {
        let aad = self.aad(dir, seq);
        let ct = self
            .cipher(dir)
            .encrypt(
                &Nonce::from(nonce),
                Payload {
                    msg: plain,
                    aad: &aad,
                },
            )
            .expect("AES-GCM encryption of a small message");
        let mut out = nonce.to_vec();
        out.extend_from_slice(&ct);
        out
    }

    pub fn seal(&self, dir: Dir, seq: u32, plain: &[u8]) -> Vec<u8> {
        let mut nonce = [0u8; 12];
        rand::rngs::OsRng.fill_bytes(&mut nonce);
        self.seal_with_nonce(dir, seq, plain, nonce)
    }

    /// `None` for anything that doesn't open under exactly this mailbox,
    /// direction and number.
    pub fn open(&self, dir: Dir, seq: u32, sealed: &[u8]) -> Option<Vec<u8>> {
        if sealed.len() < 12 + 16 {
            return None;
        }
        let (nonce, ct) = sealed.split_at(12);
        let nonce = Nonce::from(<[u8; 12]>::try_from(nonce).ok()?);
        let aad = self.aad(dir, seq);
        self.cipher(dir)
            .decrypt(&nonce, Payload { msg: ct, aad: &aad })
            .ok()
    }
}

/// Hex SHA-256 of a token, as the relay stores it.
pub fn token_hash(t: &[u8; 32]) -> String {
    hex::encode(Sha256::digest(t))
}
