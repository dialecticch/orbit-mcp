//! The link part (protocol 1.1 and 1.4): `&r=` carries the link secret `K`,
//! always last and exactly once; `request_hash` covers everything before it.

use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD as B64;
use sha2::{Digest, Sha256};

/// Why a link fragment was refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LinkError {
    /// Doesn't start with `#`, or has an empty or nameless part.
    Malformed,
    /// No `r`, `r` twice, or `r` not last.
    RPlacement,
    /// `r` isn't 43 base64url characters (32 bytes).
    RLength,
    /// The request already carries an `r` (when attaching one).
    AlreadyHasR,
}

impl std::fmt::Display for LinkError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            LinkError::Malformed => "link fragment malformed",
            LinkError::RPlacement => "link secret missing, repeated or not last",
            LinkError::RLength => "link secret has the wrong length",
            LinkError::AlreadyHasR => "request already carries a link secret",
        })
    }
}

impl std::error::Error for LinkError {}

fn params(fragment: &str) -> Result<Vec<(&str, &str)>, LinkError> {
    let body = fragment.strip_prefix('#').ok_or(LinkError::Malformed)?;
    if body.is_empty() {
        return Err(LinkError::Malformed);
    }
    body.split('&')
        .map(|p| match p.split_once('=') {
            Some((n, v)) if !n.is_empty() => Ok((n, v)),
            _ => Err(LinkError::Malformed),
        })
        .collect()
}

/// The value of parameter `name` in a fragment, if present once.
pub fn param<'a>(fragment: &'a str, name: &str) -> Option<&'a str> {
    let ps = params(fragment).ok()?;
    let mut it = ps.iter().filter(|(n, _)| *n == name);
    let v = it.next()?.1;
    it.next().is_none().then_some(v)
}

/// `fragment` + `&r=<b64url(K)>`. The request must not carry an `r` already.
pub fn attach_r(request_fragment: &str, k: &[u8; 32]) -> Result<String, LinkError> {
    if params(request_fragment)?.iter().any(|(n, _)| *n == "r") {
        return Err(LinkError::AlreadyHasR);
    }
    Ok(format!("{request_fragment}&r={}", B64.encode(k)))
}

/// Splits a full fragment into the request part (what `request_hash` covers)
/// and `K`. `r` must be present once, last, and exactly 43 characters.
pub fn split_r(fragment: &str) -> Result<(&str, [u8; 32]), LinkError> {
    let ps = params(fragment)?;
    let rs = ps.iter().filter(|(n, _)| *n == "r").count();
    if rs != 1 || ps.last().map(|(n, _)| *n) != Some("r") || ps.len() < 2 {
        return Err(LinkError::RPlacement);
    }
    let cut = fragment.rfind("&r=").ok_or(LinkError::RPlacement)?;
    let r = &fragment[cut + 3..];
    if r.len() != 43 {
        return Err(LinkError::RLength);
    }
    let bytes = B64.decode(r).map_err(|_| LinkError::RLength)?;
    let k: [u8; 32] = bytes.try_into().map_err(|_| LinkError::RLength)?;
    Ok((&fragment[..cut], k))
}

/// Hex SHA-256 of the request part: from `#` up to, not including, `&r=`.
pub fn request_hash(request_part: &str) -> String {
    hex::encode(Sha256::digest(request_part.as_bytes()))
}
