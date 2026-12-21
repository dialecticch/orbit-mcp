//! CPace over ristretto255 with SHA-512, as in draft-irtf-cfrg-cpace-21
//! (sections 7.2, 8.1, 8.3 and appendix A), Orbit's side (the responder: the
//! page sends its share first). The page's `public/portal/cpace.js` is the
//! other side; both are held to the draft's appendix B.3 vectors.
//!
//! Composed from curve25519-dalek primitives under Security's six conditions
//! (remote-portal-0119-build-brief-2026-12-20.md, P2):
//! 1. hash-to-curve is `RistrettoPoint::from_uniform_bytes` over the draft's
//!    64-byte SHA-512 output of the generator string;
//! 2. a scalar comes from 64 random bytes through
//!    `Scalar::from_bytes_mod_order_wide`, and zero is drawn again;
//! 3. the peer's point must decode canonically, and the identity is refused
//!    (as is an identity product);
//! 4. ISK and the transcript are exactly draft-21's, with the same DSI strings
//!    as cpace.js;
//! 5. secrets are zeroized (the scalar, the random bytes, `K` and the ISK);
//! 6. the B.3 vectors and the page's cross-vectors run in CI (tests below and
//!    `portal::keys` tests).
//!
//! Associated data is empty in portal v1, as on the page.

use curve25519_dalek::ristretto::{CompressedRistretto, RistrettoPoint};
use curve25519_dalek::scalar::Scalar;
use curve25519_dalek::traits::Identity;
use sha2::{Digest, Sha512};
use zeroize::{Zeroize, Zeroizing};

/// The draft's domain separation strings for ristretto255 (cpace.js `DSI`, `DSI_ISK`).
pub const DSI: &[u8] = b"CPaceRistretto255";
pub const DSI_ISK: &[u8] = b"CPaceRistretto255_ISK";
/// SHA-512's input block size, which pads the generator string (A.2).
const S_IN_BYTES: usize = 128;

/// LEB128 length prefix (A.1.1).
pub fn prepend_len(data: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(data.len() + 3);
    let mut n = data.len();
    loop {
        if n < 128 {
            out.push(n as u8);
        } else {
            out.push((n as u8 & 0x7f) | 0x80);
        }
        n /= 128;
        if n == 0 {
            break;
        }
    }
    out.extend_from_slice(data);
    out
}

/// `lv_cat` (A.1.2): each argument with its length prefix.
pub fn lv_cat(parts: &[&[u8]]) -> Vec<u8> {
    parts.iter().flat_map(|p| prepend_len(p)).collect()
}

/// The generator string (A.2): DSI, PRS, zero padding to the hash block, CI, sid.
pub fn generator_string(dsi: &[u8], prs: &[u8], ci: &[u8], sid: &[u8]) -> Zeroizing<Vec<u8>> {
    let used = prepend_len(prs).len() + prepend_len(dsi).len();
    let zpad = S_IN_BYTES.saturating_sub(1).saturating_sub(used);
    Zeroizing::new(lv_cat(&[dsi, prs, &vec![0u8; zpad], ci, sid]))
}

/// The internal generator `g` (condition 1).
pub fn calculate_generator(prs: &[u8], ci: &[u8], sid: &[u8]) -> RistrettoPoint {
    let gs = generator_string(DSI, prs, ci, sid);
    let mut h: [u8; 64] = Sha512::digest(gs.as_slice()).into();
    let g = RistrettoPoint::from_uniform_bytes(&h);
    h.zeroize();
    g
}

/// A secret scalar from 64 random bytes reduced mod ℓ, never zero (condition 2).
pub fn sample_scalar(mut random: impl FnMut(&mut [u8; 64])) -> Zeroizing<Scalar> {
    loop {
        let mut wide = [0u8; 64];
        random(&mut wide);
        let s = Scalar::from_bytes_mod_order_wide(&wide);
        wide.zeroize();
        if s != Scalar::ZERO {
            return Zeroizing::new(s);
        }
    }
}

/// `y·g`, encoded.
pub fn scalar_mult(y: &Scalar, g: &RistrettoPoint) -> [u8; 32] {
    (g * y).compress().to_bytes()
}

/// `scalar_mult_vfy` (condition 3): `None` when the peer's share isn't a
/// canonical encoding, is the identity, or gives the identity.
pub fn scalar_mult_vfy(y: &Scalar, x: &[u8]) -> Option<Zeroizing<[u8; 32]>> {
    let bytes: [u8; 32] = x.try_into().ok()?;
    // `decompress` refuses every non-canonical ristretto encoding.
    let p = CompressedRistretto(bytes).decompress()?;
    if p == RistrettoPoint::identity() {
        return None;
    }
    let k = p * y;
    if k == RistrettoPoint::identity() {
        return None;
    }
    Some(Zeroizing::new(k.compress().to_bytes()))
}

/// `transcript_ir` (8.3): the initiator's share and AD, then the responder's.
pub fn transcript_ir(ya: &[u8], ad_a: &[u8], yb: &[u8], ad_b: &[u8]) -> Vec<u8> {
    let mut t = lv_cat(&[ya, ad_a]);
    t.extend(lv_cat(&[yb, ad_b]));
    t
}

/// ISK (condition 4): SHA-512(lv_cat(DSI_ISK, sid, K) ‖ transcript_ir).
pub fn isk(
    sid: &[u8],
    k: &[u8],
    ya: &[u8],
    ad_a: &[u8],
    yb: &[u8],
    ad_b: &[u8],
) -> Zeroizing<[u8; 64]> {
    let mut h = Sha512::new();
    let mut head = lv_cat(&[DSI_ISK, sid, k]);
    h.update(&head);
    head.zeroize();
    h.update(transcript_ir(ya, ad_a, yb, ad_b));
    Zeroizing::new(h.finalize().into())
}

/// Orbit's half of one exchange. The secret scalar is wiped when this drops.
pub struct Responder {
    y: Zeroizing<Scalar>,
    /// Orbit's share `Yb`, sent to the page.
    pub share: [u8; 32],
}

impl std::fmt::Debug for Responder {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Responder([redacted])")
    }
}

impl Responder {
    /// A new exchange with the operating system's randomness.
    pub fn start(prs: &[u8], ci: &[u8], sid: &[u8]) -> Self {
        Self::start_with(prs, ci, sid, |b| {
            use rand::RngCore;
            rand::rngs::OsRng.fill_bytes(b)
        })
    }

    /// A new exchange with the given randomness (tests).
    pub fn start_with(
        prs: &[u8],
        ci: &[u8],
        sid: &[u8],
        random: impl FnMut(&mut [u8; 64]),
    ) -> Self {
        let g = calculate_generator(prs, ci, sid);
        let y = sample_scalar(random);
        let share = scalar_mult(&y, &g);
        Self { y, share }
    }

    /// From a fixed scalar (the draft's vectors only).
    #[cfg(test)]
    fn from_scalar(prs: &[u8], ci: &[u8], sid: &[u8], y: Scalar) -> Self {
        let g = calculate_generator(prs, ci, sid);
        let share = scalar_mult(&y, &g);
        Self {
            y: Zeroizing::new(y),
            share,
        }
    }

    /// The ISK from the page's share `Ya`, or `None` when that share is
    /// refused. Consumes the exchange: a scalar is used once.
    pub fn finish(self, sid: &[u8], ya: &[u8]) -> Option<Zeroizing<[u8; 64]>> {
        let k = scalar_mult_vfy(&self.y, ya)?;
        Some(isk(sid, k.as_slice(), ya, &[], &self.share, &[]))
    }
}

#[cfg(test)]
#[path = "cpace_tests.rs"]
mod tests;
