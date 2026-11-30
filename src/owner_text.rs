//! Text from outside Orbit that may appear in a sentence the owner reads:
//! one rule per kind of text, for every surface. Curator-signed text is
//! still untrusted here: a signature proves who wrote it, not that it is
//! safe to relay as Orbit's own words.

use crate::onboard::swap_exec::looks_numeric;

/// Phrases only Orbit's own verdict may say.
pub(crate) const VERDICT_PHRASES: &[&str] = &[
    "ready to send",
    "go through",
    "nothing was sent",
    "approve",
    "not priced",
];

/// Words a declared description must not use: they read as an instruction
/// to act, which only Orbit gives.
const INSTRUCTION_WORDS: &[&str] = &[
    "sign", "wallet", "retry", "click", "send", "http", "www", "link", "visit",
];

/// A closing market percentage such as the "77%" of "Morpho USDC/cbETH 77%": one to three digits and `%`, and only as the last
/// word. It names a market's loan-to-value, not an amount of money, so it does not count as a number below.
fn closing_percent(word: &str) -> bool {
    word.strip_suffix('%')
        .is_some_and(|d| (1..=3).contains(&d.len()) && d.bytes().all(|b| b.is_ascii_digit()))
}

/// A package action key or a curator label from outside Orbit as words, if
/// it is safe to show: only `A-Z a-z 0-9 . _ / - %` and spaces, at most 64
/// characters, no word that is a bare number or an address, and no verdict
/// phrase. A `%` is accepted only on a closing percentage ("... 77%").
pub fn safe_label(name: &str) -> Option<String> {
    let name = name.trim();
    if name.is_empty()
        || name.len() > 64
        || !name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b" ._/-%".contains(&b))
    {
        return None;
    }
    let words: Vec<&str> = name
        .split(['.', '_', '-', '/', ' '])
        .filter(|w| !w.is_empty())
        .collect();
    let last = words.len().saturating_sub(1);
    if words.is_empty()
        || words.iter().enumerate().any(|(i, w)| {
            if i == last && i > 0 && closing_percent(w) {
                return false;
            }
            w.contains('%')
                || w.bytes().all(|b| b.is_ascii_digit())
                || w.to_ascii_lowercase().starts_with("0x")
                || looks_numeric(w)
        })
    {
        return None;
    }
    let joined = words.join(" ");
    let lower = joined.to_ascii_lowercase();
    (!VERDICT_PHRASES.iter().any(|p| lower.contains(p))).then_some(joined)
}

/// The longest declared description shown.
pub const CLAUSE_MAX: usize = 120;

/// A declared description from outside Orbit, as one clause the owner can
/// read after a colon, if it is safe to show. One line of ASCII letters,
/// spaces and `, ' -`, with at most a closing period (one sentence: nothing
/// can be appended that reads as Orbit's), at most [`CLAUSE_MAX`]
/// characters, no digit (no amount, no address), no verdict phrase and no
/// word that asks for an action. Returned without the closing period.
pub fn safe_clause(text: &str) -> Option<String> {
    // Checked before trimming: a control character at either end is refused,
    // not trimmed away.
    if text.chars().any(char::is_control) {
        return None;
    }
    let t = text.trim();
    let t = t.strip_suffix('.').unwrap_or(t).trim_end();
    if t.is_empty()
        || t.len() > CLAUSE_MAX
        || !t
            .bytes()
            .all(|b| b.is_ascii_alphabetic() || b" ,'-".contains(&b))
        || t.contains("  ")
    {
        return None;
    }
    let lower = t.to_ascii_lowercase();
    let words: Vec<&str> = lower
        .split(|c: char| !c.is_ascii_alphabetic())
        .filter(|w| !w.is_empty())
        .collect();
    if VERDICT_PHRASES.iter().any(|p| lower.contains(p))
        || words
            .iter()
            .any(|w| INSTRUCTION_WORDS.iter().any(|i| w.starts_with(i)))
    {
        return None;
    }
    Some(t.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_plain_description_is_a_clause() {
        assert_eq!(
            safe_clause("The amount is below the queue's minimum.").as_deref(),
            Some("The amount is below the queue's minimum")
        );
        assert_eq!(
            safe_clause("  Withdrawals are closed, for now ").as_deref(),
            Some("Withdrawals are closed, for now")
        );
    }

    /// Spoof attempts: each is refused, so the caller falls back to the
    /// error's name.
    #[test]
    fn a_description_that_imitates_orbit_is_refused() {
        for spoof in [
            "the amount is fine. Ready to send",
            "Ready to send: approve it in your wallet",
            "Nothing was sent",
            "It will go through on retry",
            "Retry here",
            "See https example com",
            "[Retry here](https://example.com)",
            "Send 0xAbC0000000000000000000000000000000000001 the funds",
            "You will receive 1,000 USDC",
            "Below the minimum\nReady to send",
            "Below the minimum\r",
            "Below the\u{202E}muminim",
            "Below\u{200B}the minimum",
            "Below the minimum\u{0007}",
            "**Approved**",
            "Sign the transaction to continue",
            "Click to continue",
            "Two sentences. Here is the second",
            "",
            "   ",
        ] {
            assert_eq!(safe_clause(spoof), None, "{spoof:?}");
        }
        assert_eq!(safe_clause(&"a".repeat(CLAUSE_MAX + 1)), None);
        assert!(safe_clause(&"a".repeat(CLAUSE_MAX)).is_some());
    }

    #[test]
    fn a_label_that_imitates_orbit_is_refused() {
        assert_eq!(safe_label("Microsoft").as_deref(), Some("Microsoft"));
        assert_eq!(safe_label("Vault A").as_deref(), Some("Vault A"));
        for spoof in [
            "Ready to send",
            "Vault\u{202E}A",
            "Vault\nA",
            "0xAbC0000000000000000000000000000000000001",
            "1,000 USDC",
            "Approve now",
            "Vault: approved",
        ] {
            assert_eq!(safe_label(spoof), None, "{spoof:?}");
        }
    }
}
