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

/// The Safe service's proposer approval for `delegate` on `chain_id`. The
/// page computes the hourly code when the owner clicks.
pub fn delegate_link(chain_id: u64, delegate: Address, safe: Address) -> String {
    format!(
        "{SIGNING_PAGE_URL}#v=1&kind=delegate&chain={chain_id}&delegate={}&safe={}",
        delegate.to_checksum(None),
        safe.to_checksum(None)
    )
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
                "{SIGNING_PAGE_URL}#v=1&kind=delegate&chain=8453&delegate=0x2222222222222222222222222222222222222222&safe=0x1111111111111111111111111111111111111111"
            )
        );
    }

    /// The page builds the delegate typed data itself; it must be byte-for-
    /// byte the message Orbit recovers against (same vector as the page test).
    #[test]
    fn the_page_vector_is_orbits_delegate_typed_data() {
        let v =
            crate::onboard::proposer::delegate_typed_data(Address::repeat_byte(0x22), 8453, 490000);
        assert_eq!(
            v,
            serde_json::json!({
                "types": {
                    "EIP712Domain": [{"name":"name","type":"string"},{"name":"version","type":"string"},{"name":"chainId","type":"uint256"}],
                    "Delegate": [{"name":"delegateAddress","type":"address"},{"name":"totp","type":"uint256"}]
                },
                "primaryType": "Delegate",
                "domain": {"name":"Safe Transaction Service","version":"1.0","chainId":8453},
                "message": {"delegateAddress":"0x2222222222222222222222222222222222222222","totp":"490000"}
            })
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
