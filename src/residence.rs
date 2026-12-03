//! The residence check: Dialectic's curator asks an owner whose agent runs on
//! a computer in the US to confirm their country on their own device.
//!
//! On `POST /v1/codes/check` and `POST /v1/register`, a request from a US
//! address with no residence record is answered 403 `residence_check_needed`
//! with a one-time `link` and its `ticket`; while the owner hasn't finished,
//! the same call answers 403 `residence_check_pending` with the same link.
//! Orbit relays the link to the owner and keeps the ticket, then sends it as
//! `residence_ticket` when the same call is made again. The curator answers
//! these codes only to a client that sends [`HEADER`].
//!
//! The link is relayed only when it is the curator's own residence page
//! ([`LINK_PREFIX`]); any other link is refused and never shown.

use serde_json::Value;

/// The request header that says this Orbit understands the residence codes.
pub const HEADER: &str = "X-Orbit-Residence";
/// Its value.
pub const HEADER_VALUE: &str = "1";
/// The body field the kept ticket is sent in.
pub const TICKET_FIELD: &str = "residence_ticket";
/// The owner hasn't confirmed their country yet: relay the link.
pub const NEEDED: &str = "residence_check_needed";
/// The owner opened the link but hasn't finished: the same link.
pub const PENDING: &str = "residence_check_pending";
/// The only page a residence link may open.
pub const LINK_PREFIX: &str = "https://feed.dialectic.com/residence/";
/// A ticket is kept at most this long, whatever the answer says.
pub const MAX_TICKET_S: u64 = 3600;
/// When the answer names no lifetime.
pub const DEFAULT_TICKET_S: u64 = 900;

/// The owner's sentence, with the link. Approved wording.
pub fn owner_words(link: &str) -> String {
    format!(
        "Orbit's catalog can't confirm where you are, because your agent runs on a computer in \
         the US. Open this link on your own phone or computer to confirm your country: {link}"
    )
}

/// The agent's `next` for both codes.
pub const NEXT: &str = "Relay owner_words to the owner exactly as written, with the link in \
     full. Wait until the owner says they have confirmed their country, then call the same tool \
     again with the same arguments: Orbit sends the confirmation with it. Do not open the link \
     yourself, do not change it, and do not suggest a VPN or another country.";

/// One residence answer Orbit can relay.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Check {
    /// [`NEEDED`] or [`PENDING`].
    pub code: &'static str,
    /// The curator's residence page, verbatim.
    pub link: String,
    pub ticket: String,
    /// How long the ticket lasts, capped at [`MAX_TICKET_S`].
    pub expires_in_s: u64,
}

impl Check {
    /// The error data the agent and the owner page read.
    pub fn data(&self) -> Value {
        serde_json::json!({
            "code": self.code,
            "link": self.link,
            "owner_words": owner_words(&self.link),
            "next": NEXT,
        })
    }

    pub fn owner_words(&self) -> String {
        owner_words(&self.link)
    }
}

/// What one answer says about residence.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Answer {
    /// Not a residence answer.
    None,
    /// A residence answer Orbit can relay.
    Check(Check),
    /// A residence code whose link or ticket Orbit won't relay.
    Refused,
}

/// Read one answer. Only a 403 with one of the two codes is a residence answer.
pub fn read(status: u16, body: &Value) -> Answer {
    let code = match body.get("error").and_then(Value::as_str) {
        Some(NEEDED) if status == 403 => NEEDED,
        Some(PENDING) if status == 403 => PENDING,
        _ => return Answer::None,
    };
    let link = body.get("link").and_then(Value::as_str).unwrap_or("");
    let ticket = body.get("ticket").and_then(Value::as_str).unwrap_or("");
    if !is_feed_link(link) || !is_ticket(ticket) {
        tracing::warn!(
            code,
            "a residence answer carried a link or ticket Orbit won't relay"
        );
        return Answer::Refused;
    }
    let expires_in_s = body
        .get("expires_in_s")
        .and_then(Value::as_u64)
        .unwrap_or(DEFAULT_TICKET_S)
        .min(MAX_TICKET_S);
    Answer::Check(Check {
        code,
        link: link.to_string(),
        ticket: ticket.to_string(),
        expires_in_s,
    })
}

/// The curator's residence page and nothing else: `https`, the feed's host,
/// the `/residence/` path, one plain path segment, no query, fragment or
/// credentials.
pub fn is_feed_link(link: &str) -> bool {
    let Some(rest) = link.strip_prefix(LINK_PREFIX) else {
        return false;
    };
    if rest.is_empty()
        || rest.len() > 128
        || !rest
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
    {
        return false;
    }
    // The text check above is the rule; the parse confirms a browser reads it the same way.
    reqwest::Url::parse(link).is_ok_and(|u| {
        u.scheme() == "https"
            && u.host_str() == Some("feed.dialectic.com")
            && u.port().is_none()
            && u.username().is_empty()
            && u.password().is_none()
            && u.query().is_none()
            && u.fragment().is_none()
            && u.as_str() == link
    })
}

/// `rt_` and letters or digits.
pub fn is_ticket(ticket: &str) -> bool {
    ticket.strip_prefix("rt_").is_some_and(|rest| {
        !rest.is_empty() && rest.len() <= 128 && rest.bytes().all(|b| b.is_ascii_alphanumeric())
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn needed(link: &str) -> Value {
        json!({"error": NEEDED, "link": link, "ticket": "rt_ABC234", "expires_in_s": 900})
    }

    #[test]
    fn a_feed_link_is_relayed_with_its_ticket() {
        let link = "https://feed.dialectic.com/residence/rt_ABC234";
        let Answer::Check(c) = read(403, &needed(link)) else {
            panic!("not read");
        };
        assert_eq!(c.code, NEEDED);
        assert_eq!(c.link, link);
        assert_eq!(c.ticket, "rt_ABC234");
        assert_eq!(c.expires_in_s, 900);
        let data = c.data();
        assert_eq!(data["code"], NEEDED);
        assert_eq!(data["link"], link);
        assert_eq!(
            data["owner_words"],
            format!(
                "Orbit's catalog can't confirm where you are, because your agent runs on a \
                 computer in the US. Open this link on your own phone or computer to confirm \
                 your country: {link}"
            )
        );
        assert_eq!(data["next"], NEXT);
    }

    #[test]
    fn pending_is_read_the_same_way() {
        let mut body = needed("https://feed.dialectic.com/residence/rt_ABC234");
        body["error"] = json!(PENDING);
        assert!(matches!(read(403, &body), Answer::Check(c) if c.code == PENDING));
    }

    #[test]
    fn any_other_link_is_refused() {
        for link in [
            "",
            "http://feed.dialectic.com/residence/rt_ABC234",
            "https://feed.dialectic.com.evil.example/residence/rt_ABC234",
            "https://evil.example/residence/rt_ABC234",
            "https://feed.dialectic.com/residence/",
            "https://feed.dialectic.com/residence/rt_ABC234?next=https://evil.example",
            "https://feed.dialectic.com/residence/rt_ABC234#x",
            "https://feed.dialectic.com/residence/../sign/rt_ABC234",
            "https://feed.dialectic.com/residence/rt_ABC234/more",
            "https://user@feed.dialectic.com/residence/rt_ABC234",
            "https://feed.dialectic.com:444/residence/rt_ABC234",
            "https://FEED.dialectic.com/residence/rt_ABC234",
            "https://feed.dialectic.com/residence/rt ABC",
        ] {
            assert_eq!(read(403, &needed(link)), Answer::Refused, "{link}");
        }
    }

    #[test]
    fn a_bad_ticket_is_refused() {
        for ticket in ["", "rt_", "ABC234", "rt_ab/c", "rt_ab c"] {
            let mut body = needed("https://feed.dialectic.com/residence/rt_ABC234");
            body["ticket"] = json!(ticket);
            assert_eq!(read(403, &body), Answer::Refused, "{ticket}");
        }
    }

    #[test]
    fn only_a_403_with_a_residence_code_is_one() {
        let link = "https://feed.dialectic.com/residence/rt_ABC234";
        assert_eq!(read(400, &needed(link)), Answer::None);
        assert_eq!(
            read(403, &json!({"error": "country_not_supported"})),
            Answer::None
        );
        assert_eq!(read(403, &json!({})), Answer::None);
    }

    #[test]
    fn a_ticket_lifetime_is_capped_and_defaulted() {
        let link = "https://feed.dialectic.com/residence/rt_ABC234";
        let mut body = needed(link);
        body["expires_in_s"] = json!(10_000_000);
        assert!(matches!(read(403, &body), Answer::Check(c) if c.expires_in_s == MAX_TICKET_S));
        body.as_object_mut().unwrap().remove("expires_in_s");
        assert!(matches!(read(403, &body), Answer::Check(c) if c.expires_in_s == DEFAULT_TICKET_S));
    }
}
