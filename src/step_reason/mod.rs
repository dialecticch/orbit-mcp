//! What the contract behind a failed batch step actually returned.
//!
//! The module's batch VM wraps a failed step in `ExecutionFailed`, and writes
//! "Unknown" as its message whenever the step's revert carried no string,
//! which covers both a revert with no data and any custom error. So the
//! wrapper alone cannot tell "gave no reason" from "gave a reason Orbit
//! cannot read". The simulator's trace can: the failing frame's `output` is
//! the revert data of the call the failure started in. This module reads
//! that output first and falls back to the wrapper only when no frame was
//! traced.
//!
//! Generic Orbit infrastructure: a custom error is named only from the
//! errors the governing curator-signed package declares (pinned installs
//! only), or from the few common ones in [`KNOWN_ERRORS`]. Orbit keeps no list
//! of protocol errors.

use makinax::ext::{
    DECLARED_ERROR, DeclaredError, DecodedError, REFUSED_WITHOUT_A_REASON, decode_failing_frame,
};

#[cfg(test)]
mod tests;

/// The decoded error code of a failed batch step.
pub const FAILED_STEP_CODE: &str = "weiroll_execution_failed";

/// What the failed step's contract returned.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StepReason {
    /// A custom error the governing package declares. `description` is the
    /// package's text as signed, NOT yet checked for owner text: a wording
    /// passes it through [`crate::owner_text::safe_clause`] first.
    Declared {
        name: String,
        description: Option<String>,
        /// The declaration names the contract that failed (`true`), or is
        /// chain-wide and does not say which contract raised it.
        scoped: bool,
    },
    /// `Error(string)`: a reason was given. Its text is never quoted.
    Message,
    /// `Error(string)` with a text from [`KNOWN_TEXTS`]: said in Orbit's own words.
    Known { words: &'static str },
    /// A custom error from [`KNOWN_ERRORS`]: said in Orbit's own words.
    KnownError {
        name: &'static str,
        words: &'static str,
    },
    /// `Panic(uint256)`: the contract stopped on an internal check.
    Panic,
    /// Another error Orbit's own decoder reads (the module's own errors, a
    /// nested batch failure). A reason was given.
    Other,
    /// Non-empty revert data that no declaration matches.
    Unrecognized { selector: String },
    /// The call reverted with no data at all.
    Empty,
    /// The simulator tried to trace the call and could not (the network
    /// connection refuses traces, or the trace timed out), and the batch VM
    /// saw no string reason. The VM's report cannot tell an empty revert
    /// from a custom error, so Orbit could not read the reason: it never
    /// says that none was given.
    Unreadable,
    /// No failing frame was traced: only the batch VM's own report is known.
    Untraced { reason_given: bool },
}

impl StepReason {
    fn kind(&self) -> &'static str {
        match self {
            Self::Declared { .. } => "declared_error",
            Self::Message | Self::Known { .. } => "error_string",
            Self::KnownError { .. } => "known_error",
            Self::Panic => "panic",
            Self::Other => "other_known_error",
            Self::Unrecognized { .. } => "unrecognized_error",
            Self::Empty => "empty_revert",
            Self::Unreadable => "unreadable",
            Self::Untraced { .. } => "untraced",
        }
    }
}

/// The failed step's reason, with the failing frame's own decoding when one
/// was traced. `None` when `err` is not a failed batch step.
pub fn read(
    err: &DecodedError,
    declared: &[DeclaredError],
) -> Option<(StepReason, Option<DecodedError>)> {
    if err.code != FAILED_STEP_CODE {
        return None;
    }
    let Some(inner) = decode_failing_frame(err, declared) else {
        let det = |k: &str| err.details.as_ref().and_then(|d| d.get(k));
        let reason_given = det("reason_given").and_then(|v| v.as_bool());
        // A trace was tried and failed: when the VM saw no string either
        // (`reason_given` false, or already rewritten to unknown), the
        // reason is one Orbit could not read.
        if det("failing_frame_unavailable").is_some() && reason_given != Some(true) {
            return Some((StepReason::Unreadable, None));
        }
        return Some((
            StepReason::Untraced {
                reason_given: reason_given.unwrap_or(true),
            },
            None,
        ));
    };
    let reason = classify(&inner);
    Some((reason, Some(inner)))
}

/// Texts of the common token contracts, and what Orbit says for each. Only an exact text counts: a
/// contract can write anything, so its own words never reach the reader, not even in part.
const KNOWN_TEXTS: &[(&str, &str)] = &[
    (
        "ERC20: transfer amount exceeds balance",
        "a token transfer was larger than the balance it was taken from",
    ),
    (
        "transfer amount exceeds balance",
        "a token transfer was larger than the balance it was taken from",
    ),
    (
        "ERC20: transfer amount exceeds allowance",
        "a token transfer was larger than what was approved for it",
    ),
    (
        "ERC20: insufficient allowance",
        "a token transfer was larger than what was approved for it",
    ),
    (
        "transfer amount exceeds allowance",
        "a token transfer was larger than what was approved for it",
    ),
];

/// Orbit's words for the text inside `raw` (an `Error(string)`), when the whole text is a known one.
fn known_text(raw: &str) -> Option<&'static str> {
    use alloy::sol_types::SolError;
    let data = alloy::hex::decode(raw).ok()?;
    let text = alloy::sol_types::Revert::abi_decode(&data).ok()?.reason;
    KNOWN_TEXTS
        .iter()
        .find(|(known, _)| *known == text)
        .map(|(_, words)| *words)
}

/// Custom errors with a common signature that says what it means: selector, number of fixed-size
/// arguments, name, and what Orbit says. Only the exact selector with exactly that much data counts.
/// The arguments are never shown, and a package's own declaration goes first.
const KNOWN_ERRORS: &[(&str, usize, &str, &str)] = &[
    (
        "7e273289",
        1,
        "ERC721NonexistentToken",
        "it needs a token that doesn't exist, such as a withdrawal ticket that was already claimed or never made",
    ),
    (
        "db42144d",
        3,
        "InsufficientBalance",
        "a balance it draws on is smaller than this amount",
    ),
    (
        "17d431f4",
        0,
        "SlippageProtection",
        "the result would be below the minimum that was given",
    ),
];

/// The name and Orbit's words for the custom error in `raw`, when it is a known one.
fn known_error(raw: &str) -> Option<(&'static str, &'static str)> {
    let data = alloy::hex::decode(raw).ok()?;
    let (selector, args) = data.split_at_checked(4)?;
    let selector = alloy::hex::encode(selector);
    KNOWN_ERRORS
        .iter()
        .find(|(known, count, ..)| *known == selector && args.len() == count * 32)
        .map(|(_, _, name, words)| (*name, *words))
}

fn classify(inner: &DecodedError) -> StepReason {
    let det = |k: &str| {
        inner
            .details
            .as_ref()
            .and_then(|d| d.get(k))
            .and_then(|v| v.as_str())
            .map(str::to_string)
    };
    match inner.code.as_str() {
        DECLARED_ERROR => StepReason::Declared {
            name: det("name").unwrap_or_default(),
            description: det("description"),
            scoped: det("scope").as_deref() == Some("contract"),
        },
        "revert_string" => match known_text(&inner.raw) {
            Some(words) => StepReason::Known { words },
            None => StepReason::Message,
        },
        "panic" => StepReason::Panic,
        _ if inner.raw == "0x" => StepReason::Empty,
        _ if !inner.known => match known_error(&inner.raw) {
            Some((name, words)) => StepReason::KnownError { name, words },
            None => StepReason::Unrecognized {
                selector: if inner.selector.len() > 2 {
                    inner.selector.clone()
                } else {
                    inner.raw.clone()
                },
            },
        },
        _ => StepReason::Other,
    }
}

/// Rewrite a failed step's technical details from its failing frame, so the
/// agent-facing record says what the contract returned instead of the batch
/// VM's "no reason" placeholder.
///
/// Adds `details.inner_error` (`kind`, `selector`, and the declared `name`
/// or the unrecognized `data`), and sets `inner_message`, `reason_given`
/// and the reason inside `explanation` to match; anything the simulator
/// appended after that reason is kept. `command_index`, `target` and
/// `failing_frame` are kept as they are. A declared description is never
/// copied here: only the declared name, which is a Solidity identifier.
/// A step whose trace was tried and failed, with no string from the batch
/// VM, gets `inner_error.kind: unreadable` and `reason_given: null`.
/// Untraced and other errors are left unchanged.
pub fn annotate(err: &mut DecodedError, declared: &[DeclaredError]) {
    let (reason, inner_error, inner_message) = match read(err, declared) {
        Some((StepReason::Unreadable, _)) => (
            StepReason::Unreadable,
            serde_json::json!({ "kind": StepReason::Unreadable.kind() }),
            UNREADABLE_MESSAGE.to_string(),
        ),
        Some((reason, Some(inner))) => {
            let Some((inner_error, inner_message)) = traced_words(&reason, &inner) else {
                return;
            };
            (reason, inner_error, inner_message)
        }
        _ => return,
    };
    rewrite(err, &reason, inner_error, &inner_message);
}

/// The agent-facing reason for a step whose failing call could not be
/// traced and whose batch VM saw no string.
const UNREADABLE_MESSAGE: &str =
    "the contract refused with an error Orbit couldn't read (the failing call could not be traced)";

/// `inner_error` and `inner_message` for a traced reason.
fn traced_words(reason: &StepReason, inner: &DecodedError) -> Option<(serde_json::Value, String)> {
    let mut inner_error = serde_json::json!({
        "kind": reason.kind(),
        "selector": inner.selector,
    });
    let inner_message = match reason {
        StepReason::Declared { name, scoped, .. } => {
            inner_error["name"] = serde_json::json!(name);
            inner_error["scope"] = serde_json::json!(if *scoped { "contract" } else { "chain" });
            format!("{name} (declared by the package that governs this position)")
        }
        StepReason::Unrecognized { selector } => {
            inner_error["data"] = serde_json::json!(inner.raw);
            format!("the contract refused with an error Orbit couldn't read ({selector})")
        }
        StepReason::KnownError { name, words } => {
            inner_error["name"] = serde_json::json!(name);
            inner_error["data"] = serde_json::json!(inner.raw);
            format!("{name}: {words}")
        }
        StepReason::Empty => REFUSED_WITHOUT_A_REASON.to_string(),
        StepReason::Message | StepReason::Known { .. } | StepReason::Panic | StepReason::Other => {
            if matches!(reason, StepReason::Other) {
                inner_error["code"] = serde_json::json!(inner.code);
            }
            inner.explanation.clone()
        }
        StepReason::Unreadable | StepReason::Untraced { .. } => return None,
    };
    Some((inner_error, inner_message))
}

/// Write the reason into the failed step's details and explanation.
fn rewrite(
    err: &mut DecodedError,
    reason: &StepReason,
    inner_error: serde_json::Value,
    inner_message: &str,
) {
    let Some(serde_json::Value::Object(det)) = err.details.as_mut() else {
        return;
    };
    let field = |k: &str| {
        det.get(k)
            .and_then(|v| v.as_str())
            .unwrap_or("?")
            .to_string()
    };
    // Only the reason inside the explanation is replaced: the simulator
    // appends its own notes after it (" — …": the vault probe, the token the
    // Safe is short of), and they stay.
    let old = format!(
        "Weiroll command #{} reverted calling {}: {}",
        field("command_index"),
        field("target"),
        field("inner_message"),
    );
    if let Some(rest) = err.explanation.strip_prefix(&old) {
        err.explanation = format!(
            "Weiroll command #{} reverted calling {}: {inner_message}{rest}",
            field("command_index"),
            field("target"),
        );
    }
    det.insert("inner_message".into(), serde_json::json!(inner_message));
    // Unreadable: whether a reason was given is not known.
    let reason_given = match reason {
        StepReason::Empty => serde_json::json!(false),
        StepReason::Unreadable => serde_json::Value::Null,
        _ => serde_json::json!(true),
    };
    det.insert("reason_given".into(), reason_given);
    det.insert("inner_error".into(), inner_error);
}
