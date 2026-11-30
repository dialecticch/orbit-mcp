//! Orbit's vocabulary must not become the agent's words: agents repeat what Orbit hands them, so
//! text in a field an agent relays to the user must be in owner words. This finds the words that
//! are not.

/// Where a pending mandate waits on the owner page. One constant, pinned against the page's
/// navigation table by test.
pub const MANDATE_PROPOSALS_LOCATION: &str = "Settings → Approvals → Mandate proposals";

/// Keys whose value an agent relays to the user as it stands.
pub fn is_user_field(key: &str) -> bool {
    matches!(
        key,
        "tell_the_user"
            | "owner_summary"
            | "where_the_user_collects_it"
            | "readiness_note"
            | "summary"
            | "question"
            | "warning"
            | "who_pays"
    ) || key.ends_with("_for_the_user")
}

/// Fields relayed by where they sit rather than by name: the completion's reason, and a postponed
/// backup's `next`, which the skill tells the agent to keep true in what it says.
fn is_user_path(
    path: &str,
    parent: &serde_json::Map<String, serde_json::Value>,
    key: &str,
) -> bool {
    // A `why` beside the answer (first_swap, the wizard answer) is relayed;
    // one inside a structured `next` is the agent's instruction.
    (key == "why" && !path.ends_with(".next"))
        || (key == "reason" && path.ends_with(".completion"))
        || (key == "next"
            && path.ends_with(".recovery_backup")
            && parent.get("deferred") == Some(&serde_json::json!(true)))
}

/// Every user-facing text in a tool answer, with where it sits.
pub fn user_fields(value: &serde_json::Value) -> Vec<(String, String)> {
    fn walk(path: &str, v: &serde_json::Value, out: &mut Vec<(String, String)>) {
        match v {
            serde_json::Value::Object(map) => {
                for (k, v) in map {
                    let here = format!("{path}.{k}");
                    if (is_user_field(k) || is_user_path(path, map, k))
                        && let Some(text) = v.as_str()
                    {
                        out.push((here.clone(), text.to_string()));
                    }
                    walk(&here, v, out);
                }
            }
            serde_json::Value::Array(items) => {
                for (i, v) in items.iter().enumerate() {
                    walk(&format!("{path}[{i}]"), v, out);
                }
            }
            _ => {}
        }
    }
    let mut out = Vec::new();
    walk("", value, &mut out);
    out
}

/// A host path, however it is wrapped: `/var/…`, (/var/…), "~/.orbit/…", or
/// a Windows drive path.
fn is_host_path(word: &str) -> bool {
    let w = word.trim_matches(|c: char| "`'\"()[]{}<>,;:.".contains(c));
    let b = w.as_bytes();
    (w.starts_with('/') && w[1..].contains('/'))
        || w.starts_with("~/")
        || (b.len() > 3
            && b[0].is_ascii_alphabetic()
            && b[1] == b':'
            && (b[2] == b'\\' || b[2] == b'/'))
}

/// `0x`/`0X` and exactly 64 hex digits anywhere in `text` (inside a link,
/// after a label, glued after a word), with no hex digit after them.
fn contains_hash(text: &str) -> bool {
    let b = text.as_bytes();
    (0..b.len().saturating_sub(1)).any(|i| {
        b[i] == b'0'
            && (b[i + 1] == b'x' || b[i + 1] == b'X')
            && b.len() >= i + 66
            && b[i + 2..i + 66].iter().all(u8::is_ascii_hexdigit)
            && b.get(i + 66).is_none_or(|c| !c.is_ascii_hexdigit())
    })
}

/// "block 21,345,678", "block number N", "blocks N", "Block #N", "block no. N".
fn contains_block_number(text: &str) -> bool {
    let words: Vec<&str> = text.split_whitespace().collect();
    let bare = |w: &str| {
        w.trim_matches(|c: char| !c.is_ascii_alphanumeric())
            .to_ascii_lowercase()
    };
    words.iter().enumerate().any(|(i, w)| {
        if !matches!(bare(w).as_str(), "block" | "blocks") {
            return false;
        }
        let mut j = i + 1;
        if words
            .get(j)
            .is_some_and(|n| matches!(bare(n).as_str(), "number" | "no" | ""))
        {
            j += 1;
        }
        words.get(j).is_some_and(|n| {
            let digits: String = n
                .trim_start_matches('#')
                .trim_end_matches(|c: char| !c.is_ascii_digit())
                .chars()
                .filter(|c| *c != ',')
                .collect();
            !digits.is_empty() && digits.bytes().all(|c| c.is_ascii_digit())
        })
    })
}

/// The technical words in `text`: "RPC", the token standard's name, Orbit's
/// CLI, a tool name, a host path, a bearer link.
pub fn jargon(text: &str, tool_names: &[String]) -> Vec<String> {
    let mut found: Vec<String> = text
        .split(|c: char| !(c.is_ascii_alphanumeric() || c == '_' || c == '-'))
        .filter(|w| {
            *w == "RPC"
                || *w == "RPCs"
                || *w == "orbit-mcp"
                // The page says "Token Transfers" (or "token").
                || *w == "ERC20"
                || *w == "ERC-20"
                // Legacy tab name, not used on the page.
                || *w == "Ceremonies"
                || tool_names.iter().any(|t| t == w)
        })
        .map(str::to_string)
        .collect();
    if contains_hash(text) {
        found.push("a transaction hash".into());
    }
    if contains_block_number(text) {
        found.push("a block number".into());
    }
    if text.contains("token=") {
        found.push("token=".into());
    }
    if text.split_whitespace().any(is_host_path) {
        found.push("a host path".into());
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn it_finds_what_an_agent_should_not_repeat() {
        let tools = vec!["verify_setup".to_string()];
        assert_eq!(jargon("Send me the private RPC URL", &tools), ["RPC"]);
        assert_eq!(
            jargon("Run verify_setup for the full verdict", &tools),
            ["verify_setup"]
        );
        assert_eq!(
            jargon("run orbit-mcp recovery-export", &tools),
            ["orbit-mcp"]
        );
        for path in [
            "it is at /var/x/state/keystore/operator.pass",
            "at `/var/x/a.pass`.",
            "(see /var/x/a.pass)",
            "in ~/.orbit/state",
            "at C:\\orbit\\a.pass",
        ] {
            assert_eq!(jargon(path, &tools), ["a host path"], "{path}");
        }
        assert!(jargon("send 1/2 of it, and/or wait", &tools).is_empty());
        assert!(jargon("Your network connection address from Alchemy.", &tools).is_empty());
        // The page calls the package "Token Transfers"; the token standard's name is not an owner
        // word. Identifiers stay legal.
        assert_eq!(jargon("skip ERC20 Transfers for now", &tools), ["ERC20"]);
        assert_eq!(jargon("an ERC-20 token", &tools), ["ERC-20"]);
        assert!(
            jargon(
                "read get_erc20_allowlist; package dialectic/erc20-transfers",
                &tools
            )
            .is_empty()
        );
    }

    #[test]
    fn it_reads_every_field_an_agent_relays() {
        let v = serde_json::json!({
            "a": {"tell_the_user": "x"}, "readiness_note": "y", "next": "z",
            "completion": {"reason": "r"}, "summary": "s",
            "ask_first": {"question": "q", "warning": "w"},
            "payment": {"who_pays": "p"}, "first_swap": {"base": {"why": "f"}},
            "recovery_backup": {"deferred": true, "next": "n"},
            "other": {"reason": "not relayed", "next": "not relayed"},
            "quick_setup": {"base": {"next": {"why": "the agent's instruction"}}},
        });
        let fields = user_fields(&v);
        assert_eq!(fields.len(), 9, "{fields:?}");
        let quiet = serde_json::json!({"recovery_backup": {"deferred": false, "next": "n"}});
        assert!(user_fields(&quiet).is_empty());
    }

    #[test]
    fn the_mandate_location_is_a_real_place_on_the_owner_page() {
        let nav = include_str!("../owner/web/src/console/ownerNavigation.ts");
        assert!(
            nav.contains("label: 'Approvals'"),
            "group renamed: update MANDATE_PROPOSALS_LOCATION"
        );
        assert!(
            nav.contains("label: 'Mandate proposals'"),
            "item renamed: update MANDATE_PROPOSALS_LOCATION"
        );
        assert_eq!(
            MANDATE_PROPOSALS_LOCATION,
            "Settings → Approvals → Mandate proposals"
        );
        assert_eq!(
            jargon("Open the pending mandate in Ceremonies", &[]),
            ["Ceremonies"]
        );
    }

    #[test]
    fn hashes_and_block_numbers_are_not_owner_words() {
        let hash = format!("0x{}", "ab".repeat(32));
        assert_eq!(
            jargon(&format!("It went through as {hash}."), &[]),
            ["a transaction hash"]
        );
        assert_eq!(
            jargon("Confirmed in block 21345678.", &[]),
            ["a block number"]
        );
        assert_eq!(
            jargon("Confirmed at Block #21345678", &[]),
            ["a block number"]
        );
        // Addresses are allowed (the skills show them on their own line); so is the verb.
        assert!(jargon(&format!("Send to 0x{}", "12".repeat(20)), &[]).is_empty());
        assert!(
            jargon(
                "Exits are never blocked, and caps block increases only.",
                &[]
            )
            .is_empty()
        );
        assert!(is_user_field("owner_summary"));
    }

    /// A hash glued to a link, a label or upper-case `0X` is still a hash; an address or a longer
    /// hex run is not.
    #[test]
    fn a_hash_is_found_wherever_it_sits() {
        let hex = "ab".repeat(32);
        for text in [
            format!("See https://basescan.org/tx/0x{hex}"),
            format!("hash:0x{hex}"),
            format!("tx=0x{hex}&chain=8453"),
            format!("It went through as 0X{}.", hex.to_uppercase()),
            format!("(0x{hex})"),
            // Glued straight after a hex letter.
            format!("of0x{hex}"),
            format!("a0X{}", hex.to_uppercase()),
        ] {
            assert_eq!(jargon(&text, &[]), ["a transaction hash"], "{text}");
        }
        assert!(jargon(&format!("data 0x{hex}ab"), &[]).is_empty());
        assert!(
            jargon(
                &format!("see https://basescan.org/address/0x{}", "12".repeat(20)),
                &[]
            )
            .is_empty()
        );
    }

    /// Owner text carries no hashes and no explorer transaction links, so neither the server
    /// instructions nor the onboarding skill tells the agent to offer one.
    #[test]
    fn the_guidance_never_offers_a_transaction_link() {
        for (name, text) in [
            ("server instructions", include_str!("../tools/mod.rs")),
            (
                "onboarding skill",
                include_str!("../../skills/orbit-onboarding/SKILL.md"),
            ),
        ] {
            let lower = text.to_lowercase();
            assert!(!lower.contains("transaction link"), "{name}");
            assert!(
                lower.contains("transaction hashes, explorer links"),
                "{name}"
            );
        }
    }

    #[test]
    fn block_numbers_are_found_in_their_usual_spellings() {
        for text in [
            "Confirmed in block 21,345,678.",
            "Confirmed in block number 21345678.",
            "It ran in blocks 21345678 to 21345680.",
            "Block no. 21345678",
            "block # 21345678",
        ] {
            assert_eq!(jargon(text, &[]), ["a block number"], "{text}");
        }
        assert!(
            jargon(
                "Exits are never blocked, and caps block increases only.",
                &[]
            )
            .is_empty()
        );
        assert!(jargon("Caps block new deposits; numbers stay the same.", &[]).is_empty());
    }
}
