//! Orbit's owner signing page: a static page reachable only by direct link.
//! Orbit puts what is signed in the URL fragment, which browsers never send to
//! a server; the owner signs with their own wallet and pastes the signature
//! back for Orbit to verify.

use alloy::primitives::Address;
use base64::Engine as _;

/// Address of the static signing page.
pub const SIGNING_PAGE_URL: &str = "https://orbit.dialectic.com/sign";

/// The one rule every signing-link answer and guide repeats. The
/// agent cannot assume the owner can see the screen of the computer it runs
/// on, so the link always travels through chat, whole, as plain text.
pub const PASTE_RULE: &str = "Paste signing_link in chat exactly as given, as plain text (not Markdown), complete, including everything after the #. Never shorten it, never send only the page address, and never assume the user can see this computer's screen.";

/// The ready-to-relay sentence: the whole link sits inside it, on its own
/// line, as plain text.
pub fn tell_the_user(what: &str, link: &str) -> String {
    format!(
        "Open this link on the device that holds your wallet to {what}, check it matches, sign, then paste the signature back to me:\n{link}"
    )
}

/// The same for the owner's limits, in their words.
pub fn limits_tell_the_user(link: &str) -> String {
    format!(
        "Open this link on the device that holds your wallet to approve your limits, check they match, sign, then paste the signature back to me:\n{link}"
    )
}

/// The link version of a proposer approval: `2` is the Queue Service's typed
/// data (domain `Safe Queue Service` with the Safe in it, `action: "add"`).
/// Orbit builds only this version. A `v=1` delegate link is an older Orbit's,
/// over the Transaction Service's typed data.
pub const DELEGATE_LINK_VERSION: &str = "2";

/// 19 January 2027, 00:00 UTC: Safe switches off the Transaction Service's
/// delegate endpoints. Until then the page still signs an older Orbit's `v=1`
/// delegate link (that Orbit registers it on the Transaction Service); from
/// then on it refuses one as outdated.
pub const DELEGATE_V1_ACCEPTED_UNTIL: u64 = 1_800_316_800;

/// Safe's proposer approval for `delegate` on `chain_id`, for this `safe` only.
/// The page computes the hourly code when the owner clicks.
pub fn delegate_link(chain_id: u64, delegate: Address, safe: Address) -> String {
    format!(
        "{SIGNING_PAGE_URL}#v={DELEGATE_LINK_VERSION}&kind=delegate&chain={chain_id}&delegate={}&safe={}",
        delegate.to_checksum(None),
        safe.to_checksum(None)
    )
}

/// What the page reads from a proposer-approval link.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DelegateLink {
    /// 2, or 1 for an older Orbit's link before [`DELEGATE_V1_ACCEPTED_UNTIL`].
    pub version: u8,
    pub chain_id: u64,
    pub delegate: Address,
    pub safe: Address,
}

/// The page's reading of a proposer-approval link at `now_unix`, mirrored (the
/// page's `sign-core.js` must agree): `v=2` always; a `v=1` delegate link (an
/// older Orbit's, over the Transaction Service's typed data) only before
/// [`DELEGATE_V1_ACCEPTED_UNTIL`], and [`LinkRefusal::Outdated`] from then on.
pub fn parse_delegate_fragment(fragment: &str, now_unix: u64) -> Result<DelegateLink, LinkRefusal> {
    let mut params: std::collections::BTreeMap<&str, &str> = Default::default();
    for pair in fragment.strip_prefix('#').unwrap_or(fragment).split('&') {
        let (key, value) = pair.split_once('=').ok_or(LinkRefusal::Incomplete)?;
        if params.insert(key, value).is_some() {
            return Err(LinkRefusal::Incomplete);
        }
    }
    if params.get("kind") != Some(&"delegate") {
        return Err(LinkRefusal::Unsupported);
    }
    let version = match params.get("v") {
        Some(&DELEGATE_LINK_VERSION) => 2,
        Some(&"1") if now_unix < DELEGATE_V1_ACCEPTED_UNTIL => 1,
        Some(&"1") => return Err(LinkRefusal::Outdated),
        _ => return Err(LinkRefusal::Unsupported),
    };
    let address = |key: &str| -> Result<Address, LinkRefusal> {
        let raw = params.get(key).copied().unwrap_or("");
        if raw.len() != 42 || !raw.starts_with("0x") {
            return Err(LinkRefusal::Incomplete);
        }
        raw.parse().map_err(|_| LinkRefusal::Incomplete)
    };
    let chain = params.get("chain").copied().unwrap_or("");
    if chain.is_empty()
        || chain.len() > 10
        || chain.starts_with('0')
        || !chain.bytes().all(|c| c.is_ascii_digit())
    {
        return Err(LinkRefusal::Incomplete);
    }
    Ok(DelegateLink {
        version,
        chain_id: chain.parse().map_err(|_| LinkRefusal::Incomplete)?,
        delegate: address("delegate")?,
        safe: address("safe")?,
    })
}

/// The longest message the page takes, in UTF-8 bytes: its link carries at most 16384 base64url
/// characters of text ([`parse_message_fragment`]). Orbit never asks for a signature over more.
pub const MAX_MESSAGE_BYTES: usize = 12288;

/// What the page agrees to sign as a plain message. Never exactly 32 bytes (a Safe transaction
/// hash ground into "text" could then be signed as an owner approval), and
/// only printable characters: Unicode letters, marks, numbers, punctuation,
/// symbols and space separators (L, M, N, P, S, Zs), plus line feed and tab.
/// Everything else is refused: every control and format character (bidi
/// controls, zero-width characters, a byte-order mark, a soft hyphen), line
/// and paragraph separators, a carriage return. The landing page's
/// `sign-core.js` applies the identical rule; shared vectors pin both.
pub fn message_is_signable(text: &str) -> bool {
    text.len() != 32 && is_printable(text)
}

/// The character rule of [`message_is_signable`] alone, for a part of a message (one line of
/// it, say): only the characters the page signs, whatever the length.
pub fn is_printable(text: &str) -> bool {
    static PRINTABLE: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
        regex::Regex::new(r"^[\p{L}\p{M}\p{N}\p{P}\p{S}\p{Zs}\n\t]*$").expect("static pattern")
    });
    PRINTABLE.is_match(text)
}

/// Why a signing link is refused (the page shows its own sentence).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LinkRefusal {
    /// Not a version this page knows, or not a plain message.
    Unsupported,
    /// A parameter is missing, repeated, or not exactly base64url.
    Incomplete,
    /// The decoded text is not one the page signs.
    NotSignable,
    /// A proposer approval built by an older Orbit for Safe's Transaction
    /// Service, from 19 January 2027; the page asks for a new link.
    Outdated,
}

/// The page's own reading of a message link, mirrored exactly: the fragment
/// is split on `&` and `=` with NO percent-decoding (a repeated key is
/// refused), `text` must be plain base64url without padding and at most
/// 16384 characters, its bytes must be valid UTF-8 (never lossy), and the
/// text must pass [`message_is_signable`].
pub fn parse_message_fragment(fragment: &str) -> Result<String, LinkRefusal> {
    let mut params: std::collections::BTreeMap<&str, &str> = Default::default();
    for pair in fragment.strip_prefix('#').unwrap_or(fragment).split('&') {
        let (key, value) = pair.split_once('=').ok_or(LinkRefusal::Incomplete)?;
        if params.insert(key, value).is_some() {
            return Err(LinkRefusal::Incomplete);
        }
    }
    if params.get("v") != Some(&"1") || params.get("kind") != Some(&"message") {
        return Err(LinkRefusal::Unsupported);
    }
    let raw = params.get("text").copied().unwrap_or("");
    if raw.is_empty()
        || raw.len() > 16384
        || !raw
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || c == b'-' || c == b'_')
    {
        return Err(LinkRefusal::Incomplete);
    }
    let bytes = base64::engine::general_purpose::URL_SAFE_NO_PAD
        .decode(raw)
        .map_err(|_| LinkRefusal::Incomplete)?;
    let text = String::from_utf8(bytes).map_err(|_| LinkRefusal::Incomplete)?;
    if !message_is_signable(&text) {
        return Err(LinkRefusal::NotSignable);
    }
    Ok(text)
}

/// A plain text message (EIP-191), byte for byte.
pub fn message_link(text: &str) -> String {
    debug_assert!(
        message_is_signable(text),
        "Orbit never builds a signing link the page would refuse"
    );
    let encoded = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(text.as_bytes());
    format!("{SIGNING_PAGE_URL}#v=1&kind=message&text={encoded}")
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The message rule is an allowlist, and the page and Orbit decode a link
    /// the same way; both run these shared vectors.
    #[test]
    fn the_shared_signing_vectors_agree() {
        let v: serde_json::Value = serde_json::from_str(include_str!(
            "../tests/fixtures/signing-message-vectors.json"
        ))
        .unwrap();
        let vectors = v["vectors"].as_array().unwrap();
        assert!(vectors.len() > 30);
        for case in vectors {
            let fragment = case["fragment"].as_str().unwrap();
            let want = case["signable"].as_bool().unwrap();
            assert_eq!(
                parse_message_fragment(fragment).is_ok(),
                want,
                "{}: {fragment}",
                case["name"]
            );
        }
    }

    /// Bidi controls (U+202A–U+202E, U+2066–U+2069) make the
    /// visible order differ from the signed bytes; they count as control
    /// characters, as on the signing page.
    #[test]
    fn bidi_controls_are_refused_like_control_characters() {
        for cp in (0x202a..=0x202e).chain(0x2066..=0x2069) {
            let c = char::from_u32(cp).unwrap();
            let text = format!("pay {c}{}", "b".repeat(40));
            assert!(!message_is_signable(&text), "U+{cp:04X}");
        }
        assert!(message_is_signable(&format!(
            "plain text, {}",
            "b".repeat(40)
        )));
    }
    use alloy::primitives::Address;

    const MANDATE_B64: &str = "bWFraW5hWCBHTE9CQUwgbWFuZGF0ZSBhY3RpdmF0aW9uCnNhZmVzOiBiYXNlLXNhZmUsaHlwZXItc2FmZQptYW5kYXRlX2tlY2NhazogMHhhYmFiYWJhYmFiYWJhYmFiYWJhYmFiYWJhYmFiYWJhYmFiYWJhYmFiYWJhYmFiYWJhYmFiYWJhYmFiYWJhYmFi";

    #[test]
    fn message_links_carry_the_exact_text_in_the_fragment_only() {
        let text = format!(
            "makinaX GLOBAL mandate activation\nsafes: base-safe,hyper-safe\nmandate_keccak: 0x{}",
            "ab".repeat(32)
        );
        let link = message_link(&text);
        assert_eq!(
            link,
            format!("{SIGNING_PAGE_URL}#v=1&kind=message&text={MANDATE_B64}")
        );
        assert!(
            !link.split('#').next().unwrap().contains('?'),
            "nothing before the fragment"
        );
        assert_eq!(
            message_link("Grüße — ✓"),
            format!("{SIGNING_PAGE_URL}#v=1&kind=message&text=R3LDvMOfZSDigJQg4pyT")
        );
        let back = base64::engine::general_purpose::URL_SAFE_NO_PAD
            .decode(link.rsplit("text=").next().unwrap())
            .unwrap();
        assert_eq!(String::from_utf8(back).unwrap(), text);
    }

    #[test]
    fn delegate_links_name_chain_operator_and_safe() {
        let link = delegate_link(8453, Address::repeat_byte(0x22), Address::repeat_byte(0x11));
        assert_eq!(
            link,
            format!(
                "{SIGNING_PAGE_URL}#v=2&kind=delegate&chain=8453&delegate=0x2222222222222222222222222222222222222222&safe=0x1111111111111111111111111111111111111111"
            )
        );
        let fragment = link.split_once('#').unwrap().1;
        assert_eq!(
            parse_delegate_fragment(fragment, DELEGATE_V1_ACCEPTED_UNTIL + 1),
            Ok(DelegateLink {
                version: 2,
                chain_id: 8453,
                delegate: Address::repeat_byte(0x22),
                safe: Address::repeat_byte(0x11),
            })
        );
    }

    /// An older Orbit's `v=1` link is still signed until Safe switches the
    /// Transaction Service's delegates off (19 January 2027, as the page does),
    /// and refused as outdated from then on.
    #[test]
    fn an_old_delegate_link_is_accepted_until_the_cutoff_then_outdated() {
        let old = "v=1&kind=delegate&chain=8453&delegate=0x2222222222222222222222222222222222222222&safe=0x1111111111111111111111111111111111111111";
        assert_eq!(
            DELEGATE_V1_ACCEPTED_UNTIL, 1_800_316_800,
            "2027-01-19T00:00:00Z"
        );
        let before = parse_delegate_fragment(old, DELEGATE_V1_ACCEPTED_UNTIL - 1).unwrap();
        assert_eq!(before.version, 1);
        assert_eq!(before.chain_id, 8453);
        for at in [
            DELEGATE_V1_ACCEPTED_UNTIL,
            DELEGATE_V1_ACCEPTED_UNTIL + 86_400,
        ] {
            assert_eq!(parse_delegate_fragment(old, at), Err(LinkRefusal::Outdated));
        }
        for bad in [
            "v=3&kind=delegate&chain=8453&delegate=0x2222222222222222222222222222222222222222&safe=0x1111111111111111111111111111111111111111",
            "v=2&kind=delegate&chain=08453&delegate=0x2222222222222222222222222222222222222222&safe=0x1111111111111111111111111111111111111111",
            "v=2&kind=delegate&chain=8453&delegate=0x22&safe=0x1111111111111111111111111111111111111111",
            "v=2&kind=delegate&chain=8453&delegate=0x2222222222222222222222222222222222222222",
            "v=2&kind=delegate&v=2&chain=8453&delegate=0x2222222222222222222222222222222222222222&safe=0x1111111111111111111111111111111111111111",
            "v=1&kind=delegate&chain=8453&delegate=0x22&safe=0x1111111111111111111111111111111111111111",
            "v=2&kind=message&text=aGVsbG8",
        ] {
            assert!(parse_delegate_fragment(bad, 0).is_err(), "{bad}");
        }
        // Message links keep their own version.
        assert!(parse_message_fragment("v=2&kind=message&text=aGVsbG8").is_err());
    }

    /// Orbit itself never builds a `v=1` delegate link again, whatever it names.
    #[test]
    fn orbit_builds_only_v2_delegate_links() {
        for (chain, byte) in [(1u64, 0x01u8), (8453, 0x22), (999, 0xab)] {
            let link = delegate_link(
                chain,
                Address::repeat_byte(byte),
                Address::repeat_byte(0x11),
            );
            let fragment = link.split_once('#').unwrap().1;
            assert!(fragment.starts_with("v=2&kind=delegate&"), "{link}");
            assert!(!fragment.contains("v=1"), "{link}");
            assert_eq!(
                parse_delegate_fragment(fragment, u64::MAX).unwrap().version,
                2
            );
        }
    }

    /// The page builds the delegate typed data itself; it must be byte-for-
    /// byte the message Orbit recovers against (same vector as the page test
    /// and the `sign-core.js` hand-off in the design note).
    #[test]
    fn the_page_vector_is_orbits_delegate_typed_data() {
        let v = crate::onboard::proposer::delegate_typed_data(
            Address::repeat_byte(0x22),
            8453,
            Address::repeat_byte(0x11),
            490000,
        );
        assert_eq!(
            v,
            serde_json::json!({
                "types": {
                    "EIP712Domain": [{"name":"name","type":"string"},{"name":"version","type":"string"},{"name":"chainId","type":"uint256"},{"name":"safe","type":"address"}],
                    "Delegate": [{"name":"delegateAddress","type":"address"},{"name":"totp","type":"uint256"},{"name":"action","type":"string"}]
                },
                "primaryType": "Delegate",
                "domain": {"name":"Safe Queue Service","version":"1.0","chainId":8453,"safe":"0x1111111111111111111111111111111111111111"},
                "message": {"delegateAddress":"0x2222222222222222222222222222222222222222","totp":"490000","action":"add"}
            })
        );
        // The digest of that vector, computed outside Rust (Foundry `cast`).
        assert_eq!(
            crate::onboard::proposer::delegate_signing_hash(
                Address::repeat_byte(0x22),
                8453,
                Address::repeat_byte(0x11),
                490000
            ),
            "0x487bd6236c9047c591cd16ba7292167c6326ea723176b8f33a43c9450ac2ac82"
                .parse::<alloy::primitives::B256>()
                .unwrap()
        );
    }

    /// The same refusal the page makes.
    #[test]
    fn hash_shaped_and_control_character_messages_are_not_signable() {
        assert!(!message_is_signable(&"a".repeat(32)));
        assert!(message_is_signable(&"a".repeat(31)));
        assert!(message_is_signable(&"a".repeat(33)));
        assert!(!message_is_signable(
            "hello\u{0}world, long enough to not be thirty-two"
        ));
        assert!(!message_is_signable(
            "bell\u{7} in a message that is long enough here"
        ));
        assert!(message_is_signable(
            "line one\nline two\n\tindented, long enough"
        ));
        // Allowlist: a carriage return is not one of the permitted characters.
        assert!(!message_is_signable(
            "line one\r\nline two, long enough to not be 32"
        ));
        let mandate = format!(
            "makinaX GLOBAL mandate activation\nsafes: base-safe,hyper-safe\nmandate_keccak: 0x{}",
            "ab".repeat(32)
        );
        assert!(message_is_signable(&mandate));
    }
}
