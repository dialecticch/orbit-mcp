//! A call the parser could not read is answered in plain words.
//!
//! `inputs::name_every_gap` names missing and unknown fields. What is left is
//! a value in the wrong form; the parser's own sentence ("failed to
//! deserialize parameters: invalid type: …") is not shown. The useful part
//! (what was given, what is taken) is kept, without the parser's framing or
//! line and column numbers.

/// The `data.code` of this refusal.
pub(crate) const CODE: &str = "value_not_readable";

pub(crate) fn unreadable_value(parser: &str) -> rmcp::ErrorData {
    let what = plain(parser);
    let mut message =
        "Nothing was done. A value in this call isn't in a form this tool takes".to_string();
    match &what {
        Some(w) => message.push_str(&format!(": {w}.")),
        None => message.push('.'),
    }
    message.push_str(" The tool's description and schema list each field and its form.");
    rmcp::ErrorData::invalid_params(message, Some(serde_json::json!({ "code": CODE })))
}

/// What the parser said about the value, without its framing, or `None`.
fn plain(parser: &str) -> Option<String> {
    let body = parser
        .split_once("failed to deserialize parameters:")
        .map_or(parser, |(_, rest)| rest)
        .trim();
    let body = match body.rfind(" at line ") {
        Some(i) => &body[..i],
        None => body,
    };
    if let Some(rest) = body.strip_prefix("unknown variant ") {
        let (given, accepted) = rest.split_once(", expected ")?;
        let accepted = accepted.trim_start_matches("one of ");
        return Some(format!(
            "{given} isn't one of the accepted values ({accepted})"
        ));
    }
    for prefix in ["invalid type: ", "invalid value: "] {
        if let Some(rest) = body.strip_prefix(prefix) {
            let (given, expected) = rest.split_once(", expected ")?;
            return Some(format!("got {given} where it takes {expected}"));
        }
    }
    None
}

#[cfg(test)]
#[path = "parse_refusal_tests.rs"]
mod tests;
