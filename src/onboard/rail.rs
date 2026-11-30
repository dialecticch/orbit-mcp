//! Chat rail: the same wizard state the browser renders, in text.
//! [`parse`] applies the SPA adapter's refusals. Addresses are never
//! truncated. Wording may differ; the contract file must not.

use std::collections::BTreeMap;
use std::fmt;

use serde::Serialize;
use serde_json::Value;

use super::driver_api::Actor;

/// Where a receipt's facts came from: chain read, earlier receipt, or unverified.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ReceiptSource {
    VerifiedOnChain,
    FromDiskReceipt,
    Unverified,
}

impl ReceiptSource {
    fn from_wire(s: &str) -> Option<Self> {
        match s {
            "verified_on_chain" => Some(Self::VerifiedOnChain),
            "from_disk_receipt" => Some(Self::FromDiskReceipt),
            "unverified" => Some(Self::Unverified),
            _ => None,
        }
    }

    /// How a tick states its own standing, in the reader's words. Every `done` line carries one.
    /// same again.
    fn said_aloud(self, why: Option<&str>) -> String {
        match self {
            Self::VerifiedOnChain => "on chain".to_string(),
            Self::FromDiskReceipt => "from an earlier receipt, not re-read".to_string(),
            Self::Unverified => format!("unverified: {}", why.unwrap_or("")),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct StageReceipt {
    pub source: ReceiptSource,
    /// Why the facts are `unverified`. Required there, absent elsewhere.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub why: Option<String>,
    /// The machine's own provenance, rendered as-is. The rail never re-words
    /// a fact the machine already stated.
    pub detail: BTreeMap<String, String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum StageStatus {
    /// Not started, queued behind the current stage.
    Pending,
    /// Running now, unattended.
    Active,
    /// Finished. The receipt says on whose authority.
    Done,
    /// Stopped for a human.
    Waiting { on: String, actor: Actor },
    /// COULD NOT RUN. Never omitted, never rendered as done.
    Skipped { reason: String },
    /// Terminal for now, and it names whose move it is.
    Failed { reason: String, actor: Actor },
    /// The disk receipt and the chain DISAGREE — two facts, not a sentence.
    Contradicted {
        receipt_says: String,
        chain_says: String,
    },
    /// Orbit could not see (`StepVerdict::Unknown`). Distinct from `pending`, `failed` and `waiting`.
    CouldNotObserve {
        why: String,
        actor: Actor,
        /// The Safe-service classification when the service is what did not
        /// answer; absent otherwise. Optional on the wire, and absent on the
        /// way out when absent on the way in, so the contract keeps one shape.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        code: Option<String>,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum StageAuthority {
    Auto,
    NeedsOwnerSignature,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Stage {
    pub id: String,
    /// The machine's own words; no label is composed here.
    pub label: String,
    pub status: StageStatus,
    pub authority: StageAuthority,
    /// `None` serialises as `null`, not as an absent key, so "no evidence yet" is
    /// distinguishable from a missing field.
    pub receipt: Option<StageReceipt>,
}

impl Stage {
    /// A stage reads as a signing stop when it needs an owner signature AND is
    /// the one being waited on. Authority alone would prompt for stages an
    /// adopted Safe already satisfies.
    pub fn is_sign_prompt(&self) -> bool {
        self.authority == StageAuthority::NeedsOwnerSignature
            && matches!(
                self.status,
                StageStatus::Waiting { .. } | StageStatus::Active
            )
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct WizardState {
    pub stages: Vec<Stage>,
    /// The machine's cursor, not one this side keeps. Deliberately NOT
    /// required to name a stage whose kind is `active`: it frequently names a
    /// `waiting` or `pending` one, which is how resume lands mid-rail.
    pub current_stage_id: Option<String>,
    pub complete: bool,
    /// How the credential gets paid for, from the machine that pays. Carried here so
    /// the chat rail can state it too.
    pub payment_modes: Vec<crate::curator_mint::PaymentMode>,
    /// The agent's wallet, where the funding stop asks money to be sent.
    /// `None` is an Orbit with no operator key yet; a malformed value is refused.
    pub operator: Option<String>,
    /// The deposit address (the Safe), present only on a complete rail. Same shape
    /// rule as `operator`; serialised as an explicit null when absent.
    pub safe: Option<String>,
    /// The recorded tier. `None` means never asked, which is not any of the three tiers.
    pub tier: Option<String>,
    /// The first-swap measurement, when this build made one. `None` means this build
    /// does not probe swaps; the key is written even when empty.
    pub first_swap: Option<FirstSwapLine>,
}

/// The chat-side mirror of `driver_api::FirstSwap` — parsed strictly, closed
/// vocabulary (an unknown state is a refusal, not a shrug).
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum FirstSwapLine {
    Available,
    Checking,
    Unavailable { why: String },
}

impl WizardState {
    /// The stage the reader is on, if the machine named one that exists.
    pub fn current(&self) -> Option<&Stage> {
        let id = self.current_stage_id.as_deref()?;
        self.stages.iter().find(|s| s.id == id)
    }
}

/// A payload the rail will not render, named after the stage and the field.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RailRefusal {
    pub stage: String,
    pub what: String,
}

impl fmt::Display for RailRefusal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "onboarding rail: stage `{}` {}. The rail will not describe a setup it cannot \
             describe honestly — a guessed status or authority reads as a step that ran, or \
             as a signature nobody was asked for",
            self.stage, self.what
        )
    }
}

impl std::error::Error for RailRefusal {}

fn refuse(stage: &str, what: impl Into<String>) -> RailRefusal {
    RailRefusal {
        stage: stage.to_string(),
        what: what.into(),
    }
}

/// A non-empty string, or nothing; an empty string is not a value.
fn str_field<'a>(v: &'a Value, key: &str) -> Option<&'a str> {
    v.get(key)?.as_str().filter(|s| !s.is_empty())
}

fn parse_actor(stage: &str, v: &Value) -> Result<Actor, RailRefusal> {
    let raw = v.get("actor");
    raw.and_then(Value::as_str)
        .and_then(Actor::from_wire)
        .ok_or_else(|| {
            refuse(
                stage,
                format!(
                    "carries actor `{}`, which is not one of kit | user | curator",
                    raw.map(ToString::to_string)
                        .unwrap_or_else(|| "null".into())
                ),
            )
        })
}

fn parse_status(stage: &str, v: &Value) -> Result<StageStatus, RailRefusal> {
    let kind = v.get("kind").and_then(Value::as_str).unwrap_or("");
    match kind {
        "pending" => Ok(StageStatus::Pending),
        "active" => Ok(StageStatus::Active),
        "done" => Ok(StageStatus::Done),
        "waiting" => Ok(StageStatus::Waiting {
            on: str_field(v, "on")
                .ok_or_else(|| {
                    refuse(
                        stage,
                        "is `waiting` with no `on` — a stop with no stated need",
                    )
                })?
                .to_string(),
            actor: parse_actor(stage, v)?,
        }),
        "skipped" => Ok(StageStatus::Skipped {
            reason: str_field(v, "reason")
                .ok_or_else(|| refuse(stage, "is `skipped` with no reason — a silent skip"))?
                .to_string(),
        }),
        "failed" => Ok(StageStatus::Failed {
            reason: str_field(v, "reason")
                .ok_or_else(|| refuse(stage, "is `failed` with no reason"))?
                .to_string(),
            actor: parse_actor(stage, v)?,
        }),
        "could_not_observe" => Ok(StageStatus::CouldNotObserve {
            why: str_field(v, "why")
                .ok_or_else(|| {
                    refuse(
                        stage,
                        "is `could_not_observe` with no `why` — a silent could-not-check, and this \
                         one occupies a whole row of the rail",
                    )
                })?
                .to_string(),
            actor: parse_actor(stage, v)?,
            code: v.get("code").and_then(|c| c.as_str()).map(str::to_string),
        }),
        "contradicted" => {
            // Both facts or neither: one blank side would read as `unverified`.
            let receipt_says = str_field(v, "receipt_says");
            let chain_says = str_field(v, "chain_says");
            match (receipt_says, chain_says) {
                (Some(r), Some(c)) => Ok(StageStatus::Contradicted {
                    receipt_says: r.to_string(),
                    chain_says: c.to_string(),
                }),
                _ => Err(refuse(
                    stage,
                    "is `contradicted` without both sides — the whole point is the two answers",
                )),
            }
        }
        other => Err(refuse(
            stage,
            format!("carries an unknown status `{other}`"),
        )),
    }
}

fn parse_receipt(stage: &str, v: Option<&Value>) -> Result<Option<StageReceipt>, RailRefusal> {
    let Some(v) = v.filter(|v| !v.is_null()) else {
        return Ok(None);
    };
    let raw = v.get("source").and_then(Value::as_str);
    let source = raw.and_then(ReceiptSource::from_wire).ok_or_else(|| {
        refuse(
            stage,
            format!(
                "has a receipt whose source is `{}` — without provenance the rail cannot tell a \
                 chain-read fact from a config-derived one, and would state both the same way",
                raw.unwrap_or("null")
            ),
        )
    })?;
    let why = str_field(v, "why").map(ToString::to_string);
    if source == ReceiptSource::Unverified && why.is_none() {
        return Err(refuse(
            stage,
            "has an `unverified` receipt with no `why` — could-not-check with no reason",
        ));
    }
    let mut detail = BTreeMap::new();
    if let Some(map) = v.get("detail").and_then(Value::as_object) {
        for (k, val) in map {
            if let Some(s) = val.as_str() {
                detail.insert(k.clone(), s.to_string());
            }
        }
    }
    Ok(Some(StageReceipt {
        source,
        why,
        detail,
    }))
}

fn parse_stage(v: &Value) -> Result<Stage, RailRefusal> {
    let id = str_field(v, "id")
        .ok_or_else(|| refuse("<unnamed>", "has no `id`"))?
        .to_string();
    let label = str_field(v, "label")
        .ok_or_else(|| {
            refuse(
                &id,
                "has no `label` — the rail says the machine's own words",
            )
        })?
        .to_string();
    let raw_authority = v.get("authority").and_then(Value::as_str);
    let authority = match raw_authority {
        Some("auto") => StageAuthority::Auto,
        Some("needs_owner_signature") => StageAuthority::NeedsOwnerSignature,
        // No default: `auto` would narrate a stage needing a signature as running by itself.
        other => {
            return Err(refuse(
                &id,
                format!(
                    "carries authority `{}`, which is not one of auto | needs_owner_signature",
                    other.unwrap_or("null")
                ),
            ));
        }
    };
    let status = parse_status(&id, v.get("status").unwrap_or(&Value::Null))?;
    let receipt = parse_receipt(&id, v.get("receipt"))?;
    Ok(Stage {
        id,
        label,
        status,
        authority,
        receipt,
    })
}

/// Parse one driver-API payload, or refuse it. Each refusal avoids rendering a
/// confident wrong value.
pub fn parse(payload: &Value) -> Result<WizardState, RailRefusal> {
    let Some(raw) = payload.get("stages").and_then(Value::as_array) else {
        return Err(refuse(
            "<none>",
            "arrived with no `stages` array — the rail is data, and this side holds no stage \
             list of its own to fall back on",
        ));
    };
    if raw.is_empty() {
        // An empty rail means the machine described nothing.
        return Err(refuse("<none>", "arrived with an EMPTY rail"));
    }
    let stages = raw.iter().map(parse_stage).collect::<Result<Vec<_>, _>>()?;
    let current_stage_id = payload
        .get("current_stage_id")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string);
    if let Some(id) = &current_stage_id
        && !stages.iter().any(|s| &s.id == id)
    {
        return Err(refuse(
            id,
            "is named as the current stage but is not in the rail — the machine and its own \
             stage list disagree, and the rail will not pick a side",
        ));
    }
    let operator = parse_operator(payload)?;
    // A funding stop on a rail that names no operator is refused, as in
    // `Rail::validate` and the wizard adapter.
    if operator.is_none()
        && stages
            .iter()
            .any(|st| st.id == "operator_ready" && matches!(st.status, StageStatus::Waiting { .. }))
    {
        return Err(refuse(
            "operator_ready",
            "stops the user to fund the operator but the rail names no operator — a funding ask \
             with no address is a stop the reader cannot act on",
        ));
    }
    let safe = parse_safe(payload)?;
    let tier = parse_tier(payload)?;
    let first_swap = parse_first_swap(payload)?;
    Ok(WizardState {
        stages,
        current_stage_id,
        // The machine's completeness flag, not derived from the stages (a complete rail
        // may contain a skipped stage).
        complete: payload.get("complete").and_then(Value::as_bool) == Some(true),
        safe,
        tier,
        first_swap,
        payment_modes: parse_payment_modes(payload)?,
        operator,
    })
}

/// The operator address, or the refusal a malformed one earns.
/// Absent and `null` both mean no key; a present value must be the full 42-character shape and is never repaired.
fn parse_operator(payload: &Value) -> Result<Option<String>, RailRefusal> {
    let v = payload.get("operator");
    let Some(v) = v.filter(|v| !v.is_null()) else {
        return Ok(None);
    };
    let s = v.as_str().unwrap_or("");
    let full =
        s.len() == 42 && s.starts_with("0x") && s[2..].bytes().all(|b| b.is_ascii_hexdigit());
    if !full {
        return Err(refuse(
            "rail",
            format!(
                "carries operator {v}, which is not a full 42-character 0x address — this is \
                 where the funding stop sends money, and it will not be repaired or dropped"
            ),
        ));
    }
    Ok(Some(s.to_string()))
}

/// The deposit address; same shape rule as `parse_operator`.
fn parse_safe(payload: &Value) -> Result<Option<String>, RailRefusal> {
    let v = payload.get("safe");
    let Some(v) = v.filter(|v| !v.is_null()) else {
        return Ok(None);
    };
    let s = v.as_str().unwrap_or("");
    let full =
        s.len() == 42 && s.starts_with("0x") && s[2..].bytes().all(|b| b.is_ascii_hexdigit());
    if !full {
        return Err(refuse(
            "rail",
            format!(
                "carries safe {v}, which is not a full 42-character 0x address — this is the DEPOSIT address the completion screen names, and it will not be repaired or dropped"
            ),
        ));
    }
    // Completion fact: mid-run the Safe may exist without being the user's yet, so a
    // deposit address is refused until the rail is complete.
    if payload.get("complete").and_then(Value::as_bool) != Some(true) {
        return Err(refuse(
            "rail",
            "carries a safe on a rail that is not complete — the deposit address is a completion fact, and naming it early invites funds before the Safe is the user's".to_string(),
        ));
    }
    Ok(Some(s.to_string()))
}

/// The recorded tier — the record boundary's own spellings, closed.
fn parse_tier(payload: &Value) -> Result<Option<String>, RailRefusal> {
    let v = payload.get("tier");
    let Some(v) = v.filter(|v| !v.is_null()) else {
        return Ok(None);
    };
    match v.as_str() {
        Some(t @ ("free" | "basic" | "pro")) => Ok(Some(t.to_string())),
        _ => Err(refuse(
            "rail",
            format!(
                "carries tier {v}, which the record boundary would never have accepted — a wire spelling outside the tool's own set is refused, not guessed at"
            ),
        )),
    }
}

/// The first-swap line: closed vocabulary, and `unavailable` must carry a non-empty `why`.
fn parse_first_swap(payload: &Value) -> Result<Option<FirstSwapLine>, RailRefusal> {
    let v = payload.get("first_swap");
    let Some(v) = v.filter(|v| !v.is_null()) else {
        return Ok(None);
    };
    match v.get("state").and_then(Value::as_str) {
        Some("available") => Ok(Some(FirstSwapLine::Available)),
        Some("checking") => Ok(Some(FirstSwapLine::Checking)),
        Some("unavailable") => {
            let why = v.get("why").and_then(Value::as_str).unwrap_or("").trim();
            if why.is_empty() {
                return Err(refuse(
                    "rail",
                    "carries first_swap `unavailable` with no `why` — could-not with no reason is the shape this contract refuses everywhere"
                        .to_string(),
                ));
            }
            Ok(Some(FirstSwapLine::Unavailable {
                why: why.to_string(),
            }))
        }
        _ => Err(refuse(
            "rail",
            format!(
                "carries first_swap {v}, which is outside the closed vocabulary (available/checking/unavailable) — an unknown state is refused, not shrugged at"
            ),
        )),
    }
}

/// The header's "where am I" line, same rule as the browser header.
/// Denominator is the rail length; numerator counts `done` only; skips are named separately.
pub fn progress_label(s: &WizardState) -> String {
    let done = s
        .stages
        .iter()
        .filter(|x| x.status == StageStatus::Done)
        .count();
    let skipped = s
        .stages
        .iter()
        .filter(|x| matches!(x.status, StageStatus::Skipped { .. }))
        .count();
    let base = format!("{done} of {} done", s.stages.len());
    if skipped == 0 {
        base
    } else {
        format!("{base} · {skipped} skipped")
    }
}

/// The marker each status wears in the text rail.
/// All seven differ; upper-case marks a state that asks something of the reader. ASCII only, for terminals and logs.
fn marker(status: &StageStatus) -> &'static str {
    match status {
        StageStatus::Pending => "queued",
        StageStatus::Active => "RUNNING",
        StageStatus::Done => "done",
        StageStatus::Waiting { .. } => "WAITING",
        StageStatus::Skipped { .. } => "skipped",
        StageStatus::Failed { .. } => "FAILED",
        StageStatus::Contradicted { .. } => "CONFLICT",
        // Upper-case: something is owed; distinct from FAILED because the remedy differs.
        StageStatus::CouldNotObserve { .. } => "UNKNOWN",
    }
}

/// What a stage says after its label on the rail: its status, then its receipt's standing.
/// `is_focus` moves long text (ask, address, provenance) to the block below to keep rows short.
fn rail_tail(st: &Stage, is_focus: bool) -> String {
    let status = match &st.status {
        StageStatus::Done => String::new(),
        // No "could not run:" prefix: the marker already shows `skipped`, the tail gives the cause.
        StageStatus::Skipped { reason } => format!(" — {reason}"),
        StageStatus::Failed { reason, actor } => {
            format!(" — {reason} ({} move)", actor.said_aloud_possessive())
        }
        // Two facts, not one: the chain and the receipt disagree. Both addresses in full for comparison.
        StageStatus::Contradicted {
            receipt_says,
            chain_says,
        } => format!(" — your receipt says {receipt_says}, the chain says {chain_says}"),
        // The focus stage's ask lives in the block below; a non-focus `waiting` stage keeps it inline.
        StageStatus::Waiting { .. } if is_focus => String::new(),
        StageStatus::Waiting { on, actor } => {
            format!(" — waiting for {}: {on}", actor.said_aloud())
        }
        StageStatus::CouldNotObserve { why, actor, .. } => {
            format!(" — {why} ({} move)", actor.said_aloud_possessive())
        }
        StageStatus::Active => String::new(),
        // Says it is coming, so the wallet prompt is not a surprise.
        StageStatus::Pending if st.authority == StageAuthority::NeedsOwnerSignature => {
            " (needs your signature when it comes up)".to_string()
        }
        StageStatus::Pending => String::new(),
    };
    // A stage with no receipt renders with less; the focus stage's provenance moves to the block.
    let provenance = match (&st.receipt, is_focus) {
        (Some(r), false) => format!(" ({})", r.source.said_aloud(r.why.as_deref())),
        _ => String::new(),
    };
    format!("{status}{provenance}")
}

/// Refused, never defaulted: absent or empty payment modes, or an unknown mode.
fn parse_payment_modes(
    payload: &Value,
) -> Result<Vec<crate::curator_mint::PaymentMode>, RailRefusal> {
    use crate::curator_mint::PaymentMode;
    let Some(arr) = payload.get("payment_modes").and_then(Value::as_array) else {
        return Err(refuse(
            "rail",
            "states no `payment_modes` — this side will not guess how the credential is paid for",
        ));
    };
    if arr.is_empty() {
        return Err(refuse(
            "rail",
            "states an EMPTY `payment_modes` — a mandatory fact that is present and empty is as \
             useless to a reader as one that is missing",
        ));
    }
    arr.iter()
        .map(|v| match v.as_str() {
            Some("operator_pays") => Ok(PaymentMode::OperatorPays),
            Some("user_pays") => Ok(PaymentMode::UserPays),
            other => Err(refuse(
                "rail",
                format!(
                    "names payment mode {other:?}, which this build cannot describe — dropping it \
                     would hide an option the machine offered"
                ),
            )),
        })
        .collect()
}

/// The statement of who pays for the credential: the agent pays from its keystore.
/// Written without `you`/`your`, since the payer is the agent, not the reader.
pub fn payment_line(s: &WizardState) -> Option<String> {
    payment_line_for(&s.payment_modes)
}

/// The same sentence, from the modes alone, for front-ends with no rail payload.
pub fn payment_line_for(modes: &[crate::curator_mint::PaymentMode]) -> Option<String> {
    use crate::curator_mint::PaymentMode;
    if modes.is_empty() {
        return None;
    }
    if modes.contains(&PaymentMode::OperatorPays) {
        return Some(
            "The API key is free: the agent pays nothing for it and sets it up by itself — no \
             card, no checkout.\n"
                .to_string(),
        );
    }
    // A mode this renderer has no sentence for is a loud failure, not a silent `None`.
    panic!(
        "`payment_modes` carries {modes:?}, which this renderer has no sentence for — the \
         contract moved and the chat rail has not"
    )
}

/// Render the rail as text.
/// `signing_url` is the owner-page link for a signing stop and is an input; this
/// module never mints one. When a signature is needed and no link was supplied, the
/// rail says so rather than omitting the line.
pub fn render(s: &WizardState, signing_url: Option<&str>) -> String {
    let mut out = String::new();
    let headline = if s.complete {
        "Setup complete"
    } else {
        "Setting up your agent"
    };
    out.push_str(&format!("{headline} — {}\n", progress_label(s)));
    // The wallet line, from the structured field only. In the header so it does not
    // depend on which stage is the funding stop.
    if let Some(op) = &s.operator {
        out.push_str(&format!("Your agent's wallet: {op}\n"));
    }
    if let Some(line) = payment_line(s) {
        out.push_str(&line);
    }
    // The working-kit facts, from structured fields only; shown when the machine states them (on completion).
    if let Some(safe) = &s.safe {
        out.push_str(&format!("Deposit address (the Safe itself): {safe}\n"));
    }
    if let Some(tier) = &s.tier {
        out.push_str(&format!("Plan: {tier}\n"));
    }
    match &s.first_swap {
        Some(FirstSwapLine::Available) => {
            out.push_str("First swap: available — a live quote just succeeded.\n");
        }
        Some(FirstSwapLine::Checking) => {
            out.push_str("First swap: checking — a quote probe is in flight; ask again shortly.\n");
        }
        Some(FirstSwapLine::Unavailable { why }) => {
            out.push_str(&format!("First swap: unavailable right now — {why}\n"));
        }
        // This build did not probe (quote adapters are write-gated). Said only on a
        // complete rail, and never as "cannot swap".
        None => {
            if s.complete {
                out.push_str(
                    "First swap: not checked in this build — a read-only Orbit does not probe \
                     quotes; this says nothing about whether swaps work.\n",
                );
            }
        }
    }
    out.push('\n');

    let width = s
        .stages
        .iter()
        .map(|x| marker(&x.status).len())
        .max()
        .unwrap_or(0);
    for st in &s.stages {
        let focus = s.current_stage_id.as_deref() == Some(st.id.as_str());
        // The cursor lives in the gutter, not at the end of the line.
        out.push_str(&format!(
            "{} {:<width$}  {}{}\n",
            if focus { ">" } else { " " },
            marker(&st.status),
            st.label,
            rail_tail(st, focus),
        ));
    }

    // The focus block: the current stage's ask, its facts and its link.
    let Some(cur) = s.current() else {
        return out;
    };
    let mut block = String::new();
    match &cur.status {
        StageStatus::Waiting { on, actor } => {
            block.push_str(&format!("  Waiting for {}: {on}\n", actor.said_aloud()));
        }
        StageStatus::Active => block.push_str("  Running now — nothing for you to do.\n"),
        _ => {}
    }
    if let Some(r) = &cur.receipt {
        for (k, v) in &r.detail {
            // In full: an address is verified by comparing the whole string.
            block.push_str(&format!("  {k}: {v}\n"));
        }
        block.push_str(&format!("  ({})\n", r.source.said_aloud(r.why.as_deref())));
    }
    if cur.is_sign_prompt() {
        match signing_url {
            Some(url) => block.push_str(&format!(
                "  This step needs your signature. Open this and sign:\n  {url}\n"
            )),
            // Name what supplies the link; do not guess why it is absent.
            None => block.push_str(
                "  This step needs your signature. Ask your assistant to paste the signing link here in chat, or to open the owner page again. \
                 If host policy blocks this, report the blocked action; do not retry through another tool.\n",
            ),
        }
    }
    if !block.is_empty() {
        out.push('\n');
        out.push_str(&block);
    }
    out
}

#[cfg(test)]
mod contract_tests {
    //! Renders the shared wizard-driver contract samples
    //! (`testdata/wizard-driver-contract/samples.json`) and checks that required facts
    //! survive and states are told apart. The status-kind list is derived from the
    //! file, not enumerated here. These tests do not judge how the output reads.

    use std::collections::{BTreeMap, BTreeSet};

    use serde_json::json;

    use super::*;

    fn contract() -> Value {
        let p = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("testdata/wizard-driver-contract/samples.json");
        let raw = std::fs::read_to_string(&p).unwrap_or_else(|e| {
            panic!("the shared contract is unreadable at {}: {e}", p.display())
        });
        serde_json::from_str(&raw).expect("the shared contract is not valid JSON")
    }

    fn samples() -> Vec<(String, Value)> {
        contract()["samples"]
            .as_object()
            .expect("`samples` is not an object")
            .iter()
            .map(|(k, v)| (k.clone(), v["payload"].clone()))
            .collect()
    }

    /// The contract's funding sentence matches the producer's, character for character.
    /// `base` is hard-coded because every sample is on base; a sample on another chain fails by name.
    #[test]
    fn the_funding_ask_in_the_contract_is_the_one_the_machine_produces() {
        let expected = crate::onboard::quick_setup::fund_the_operator("base");
        let mut checked = 0usize;
        for (name, payload) in samples() {
            let Some(stages) = payload["stages"].as_array() else {
                continue;
            };
            for stage in stages {
                if stage["id"] != "operator_ready" || stage["status"]["kind"] != "waiting" {
                    continue;
                }
                checked += 1;
                let on = stage["status"]["on"].as_str().unwrap_or_default();
                assert_eq!(
                    on, expected,
                    "sample `{name}` states a funding ask the machine does not produce. The \
                     contract renders this sentence VERBATIM, so the two disagreeing means one \
                     of the front-ends is showing a user something no code says."
                );
            }
        }
        // Positive control: the contract must still carry a funding stop.
        assert!(
            checked > 0,
            "no sample carries `operator_ready` waiting — this test examined nothing, and the \
             one sentence a user acts on with their own money is unguarded"
        );
        assert!(expected.contains("starting gas on Base"));
        assert!(expected.contains("quoted separately"));
    }

    #[test]
    fn the_contract_is_reachable_from_here() {
        // Positive control: the assertions below are vacuous against an empty file.
        let c = contract();
        assert!(c["samples"].as_object().unwrap().len() > 2);
        assert!(c["must_be_refused"].as_object().unwrap().len() > 3);
        assert!(
            !c["required_facts"]["verbatim"]
                .as_object()
                .expect("`required_facts.verbatim` is missing — the parity mechanism is the point")
                .is_empty()
        );
    }

    #[test]
    fn every_sample_parses() {
        for (name, payload) in samples() {
            parse(&payload).unwrap_or_else(|e| panic!("sample `{name}` was refused: {e}"));
        }
    }

    #[test]
    fn every_must_be_refused_payload_is_refused() {
        let c = contract();
        let mut checked = 0;
        for (name, bad) in c["must_be_refused"].as_object().unwrap() {
            if name.starts_with('$') {
                continue;
            }
            checked += 1;
            let r = parse(&bad["payload"]);
            assert!(
                r.is_err(),
                "`{name}` was ACCEPTED. Refusal is the contract, not strictness: each of these \
                 is a place where repairing would state a confident wrong thing to someone who \
                 has no rail to check it against"
            );
        }
        assert!(checked >= 6, "only {checked} refusals exercised");
    }

    /// One real stage per status kind, taken from the contract, paired with its raw JSON.
    fn one_stage_per_kind() -> BTreeMap<String, (Value, Stage)> {
        let mut out = BTreeMap::new();
        for (_, payload) in samples() {
            let state = parse(&payload).unwrap();
            let raw = payload["stages"].as_array().unwrap().clone();
            for (raw_stage, stage) in raw.into_iter().zip(state.stages) {
                let kind = raw_stage["status"]["kind"].as_str().unwrap().to_string();
                out.entry(kind).or_insert((raw_stage, stage));
            }
        }
        out
    }

    #[test]
    fn every_status_kind_in_the_contract_gets_its_own_marker() {
        let kinds = one_stage_per_kind();
        // The contract carries seven kinds today; a floor, not an equality.
        assert!(
            kinds.len() >= 7,
            "the contract exercises only {} status kinds: {:?}",
            kinds.len(),
            kinds.keys().collect::<Vec<_>>()
        );
        let markers: BTreeSet<_> = kinds.values().map(|(_, s)| marker(&s.status)).collect();
        assert_eq!(
            markers.len(),
            kinds.len(),
            "two status kinds share a marker, so the rail cannot tell them apart: {markers:?}"
        );
    }

    #[test]
    fn the_facts_the_contract_requires_are_all_present_verbatim() {
        // The contract fixes the facts a rendering must carry, never the sentence; a dropped fact fails here.
        let c = contract();
        let verbatim = c["required_facts"]["verbatim"].as_object().unwrap();
        let mut checked = 0;

        for (name, payload) in samples() {
            let state = parse(&payload).unwrap();
            let text = render(&state, None);
            for raw_stage in payload["stages"].as_array().unwrap() {
                let kind = raw_stage["status"]["kind"].as_str().unwrap();
                let mut want: Vec<(&str, String)> = vec![];
                if let Some(fields) = verbatim.get(&format!("status.{kind}")) {
                    for f in fields.as_array().unwrap() {
                        let f = f.as_str().unwrap();
                        want.push((f, raw_stage["status"][f].as_str().unwrap().to_string()));
                    }
                }
                if let Some(src) = raw_stage["receipt"]["source"].as_str()
                    && let Some(fields) = verbatim.get(&format!("receipt.{src}"))
                {
                    for f in fields.as_array().unwrap() {
                        let f = f.as_str().unwrap();
                        want.push((f, raw_stage["receipt"][f].as_str().unwrap().to_string()));
                    }
                }
                for (field, value) in want {
                    checked += 1;
                    assert!(
                        text.contains(&value),
                        "sample `{name}`, stage `{}`: the contract requires `{field}` to survive \
                         rendering, and {value:?} is not in the output:\n{text}",
                        raw_stage["id"].as_str().unwrap()
                    );
                }
            }
        }
        // Positive control: a lookup that matched nothing would assert about no fact.
        assert!(checked >= 6, "only {checked} required facts were checked");
    }

    /// The three `actor` tokens are told apart. `user` renders as "you" to the reader,
    /// so the check is distinguishability, not verbatim text.
    #[test]
    fn the_three_actors_are_told_apart() {
        let failed = |actor: &str| {
            let p = json!({
                "stages": [{
                    "id": "proposer_set",
                    "label": "Register the operator as proposer",
                    "status": { "kind": "failed", "reason": "the tx-service is down", "actor": actor },
                    "authority": "auto"
                }],
                "complete": false,
                "payment_modes": ["operator_pays"],
                "current_stage_id": null
            });
            render(&parse(&p).unwrap(), None)
        };
        let rendered: BTreeSet<String> = ["kit", "user", "curator"]
            .iter()
            .map(|a| failed(a))
            .collect();
        assert_eq!(
            rendered.len(),
            3,
            "two actors render identically: {rendered:?}"
        );

        let waiting = |actor: &str| {
            let p = json!({
                "stages": [{
                    "id": "operator_ready",
                    "label": "Create the operator key and fund it",
                    "status": { "kind": "waiting", "on": "send gas", "actor": actor },
                    "authority": "auto"
                }],
                "complete": false,
                "payment_modes": ["operator_pays"],
                // The wrapped stage is a funding stop, refused on a rail naming no operator, so this fixture carries a wallet.
                "operator": "0x4444444444444444444444444444444444444444",
                "current_stage_id": null
            });
            render(&parse(&p).unwrap(), None)
        };
        let rendered: BTreeSet<String> = ["kit", "user", "curator"]
            .iter()
            .map(|a| waiting(a))
            .collect();
        assert_eq!(
            rendered.len(),
            3,
            "two actors render identically: {rendered:?}"
        );
    }

    /// What an `anchored` key names. An unrecognised shape panics rather than being skipped.
    enum Anchor {
        /// `status.<kind>.actor.<token>`
        StatusActor { kind: String, token: String },
        /// `payload.<field>.<token>`
        PayloadField { field: String, token: String },
    }

    /// Keys in `anchored` that are configuration rather than anchors.
    const ANCHOR_METADATA: &[&str] = &["unit", "constant"];

    fn classify_anchor(key: &str) -> Option<Anchor> {
        if key.starts_with('$') || ANCHOR_METADATA.contains(&key) {
            return None;
        }
        let parts: Vec<&str> = key.split('.').collect();
        match parts.as_slice() {
            ["status", kind, "actor", token] => Some(Anchor::StatusActor {
                kind: (*kind).to_string(),
                token: (*token).to_string(),
            }),
            ["payload", field, token] => Some(Anchor::PayloadField {
                field: (*field).to_string(),
                token: (*token).to_string(),
            }),
            _ => panic!(
                "`required_facts.anchored.{key}` is neither prose nor a shape anything here \
                 anchors on, so every selector would SKIP it and the row would check nothing. \
                 Give its shape a case, or name it with a leading `$` if it is prose"
            ),
        }
    }

    /// Does a fragment attribute the payment to the AGENT?
    fn says_the_agent_pays(fragment: &str) -> bool {
        let f = fragment.to_ascii_lowercase();
        f.contains("agent pays") || f.contains("operator pays")
    }

    /// Does a fragment tell the reader that they are the payer?
    /// Decided by which subject the verb attaches to, not by person: the correct operator-pays sentence is also second person.
    fn says_the_reader_pays(fragment: &str) -> bool {
        let f = fragment.to_ascii_lowercase().replace('\u{2019}', "'");
        [
            "you pay",
            "you will pay",
            "you'll pay",
            "you must pay",
            "your wallet",
            "your own wallet",
        ]
        .iter()
        .any(|p| f.contains(p))
    }

    /// Does a fragment address the reader directly? Word-boundary `you`/`your`,
    /// case-insensitive — the property `required_facts.anchored` names.
    fn second_person(fragment: &str) -> bool {
        fragment
            .split(|c: char| !c.is_alphanumeric())
            .any(|w| w.eq_ignore_ascii_case("you") || w.eq_ignore_ascii_case("your"))
    }

    /// The optional `code` beside `why` parses when present and is absent otherwise.
    #[test]
    fn could_not_observe_parses_the_optional_service_code() {
        let with = parse_status(
            "proposer_set",
            &json!({ "kind": "could_not_observe", "why": "Safe’s service is rate limited", "actor": "curator", "code": "rate_limited" }),
        )
        .unwrap();
        assert_eq!(
            with,
            StageStatus::CouldNotObserve {
                why: "Safe’s service is rate limited".into(),
                actor: Actor::Curator,
                code: Some("rate_limited".into()),
            }
        );
        let without = parse_status(
            "proposer_set",
            &json!({ "kind": "could_not_observe", "why": "the RPC did not answer", "actor": "kit" }),
        )
        .unwrap();
        assert!(matches!(
            without,
            StageStatus::CouldNotObserve { code: None, .. }
        ));
    }

    fn actor_stage(kind: &str, actor: &str) -> Value {
        let status = match kind {
            "failed" => {
                json!({ "kind": "failed", "reason": "the tx-service is down", "actor": actor })
            }
            "waiting" => json!({ "kind": "waiting", "on": "send gas", "actor": actor }),
            "could_not_observe" => {
                json!({ "kind": "could_not_observe", "why": "the RPC did not answer", "actor": actor })
            }
            // An unclassified anchor is a failure, not a skip (`required_facts.anchored.$unmapped_kind`).
            other => panic!(
                "`required_facts.anchored` names status `{other}`, which this renderer has no case for"
            ),
        };
        json!({
            "stages": [{
                "id": "proposer_set",
                "label": "Register the operator as proposer",
                "status": status,
                "authority": "auto"
            }],
            "complete": false,
            "payment_modes": ["operator_pays"],
            "current_stage_id": null
        })
    }

    /// The reader's own token, anchored (`required_facts.anchored`).
    /// Checked on the stage's own line, not the whole rendering: the header says "your agent", which would match second person for every payload.
    #[test]
    fn the_reader_is_addressed_in_the_second_person_and_nobody_else_is() {
        let c = contract();
        let anchored = c["required_facts"]["anchored"]
            .as_object()
            .expect("`required_facts.anchored` is missing");
        let mut checked = 0;
        for (key, value) in anchored {
            let anchor = match classify_anchor(key) {
                Some(a) => a,
                None => continue,
            };
            // Payload arm: the agent pays. The unit is the renderer's payment fragment, never the whole output.
            let Anchor::StatusActor { kind, .. } = anchor else {
                let Anchor::PayloadField { field, token } = anchor else {
                    unreachable!()
                };
                assert_eq!(
                    value.as_str(),
                    Some("agent_pays_not_the_reader"),
                    "unknown anchor for `{key}`"
                );
                assert_eq!(field, "payment_modes", "no unit is declared for `{key}`");
                let mut st = parse(&actor_stage("failed", "user")).unwrap();
                // Through the production parser, so a token the wire refuses cannot be anchored.
                st.payment_modes = parse_payment_modes(&json!({ "payment_modes": [token] }))
                    .unwrap_or_else(|e| {
                        panic!("`{key}` names a payment mode this build refuses: {e:?}")
                    });
                let fragment = payment_line(&st).unwrap_or_else(|| {
                    panic!("`{key}` is anchored and this renderer says nothing about who pays")
                });
                assert!(
                    says_the_agent_pays(&fragment),
                    "`{key}`: the payment fragment does not attribute payment to the agent: {fragment}"
                );
                // Negative half: catches a renderer telling the reader they pay when the operator does.
                assert!(
                    !says_the_reader_pays(&fragment),
                    "`{key}`: the payment fragment tells the READER they pay: {fragment}"
                );
                checked += 1;
                continue;
            };
            let kind = kind.as_str();
            assert_eq!(
                value.as_str(),
                Some("second_person"),
                "unknown anchor for `{key}`"
            );
            checked += 1;

            let line = |actor: &str| {
                let st = parse(&actor_stage(kind, actor)).unwrap().stages.remove(0);
                rail_tail(&st, false)
            };

            assert!(
                second_person(&line("user")),
                "`{kind}` with actor `user` does not address the reader: {}",
                line("user")
            );
            // Negative half: a renderer that says "you" to everyone must fail.
            for other in ["curator", "kit"] {
                assert!(
                    !second_person(&line(other)),
                    "`{kind}` with actor `{other}` addresses the READER: {}",
                    line(other)
                );
            }

            // Same payload, two units, opposite answers.
            let whole = render(&parse(&actor_stage(kind, "curator")).unwrap(), None);
            assert!(second_person(&whole));
            assert!(!second_person(&line("curator")));
        }
        // Every classified anchor must run, not just a floor of them.
        let classified = anchored
            .keys()
            .filter(|k| classify_anchor(k).is_some())
            .count();
        assert_eq!(
            checked, classified,
            "{classified} anchors are declared and {checked} were exercised — the difference was \
             SKIPPED, and a skipped anchor is a row that checks nothing"
        );
        assert!(checked >= 2, "only {checked} anchors exercised");
    }

    /// The cross product, both directions (`$bidirectional`): every declared anchor is exercised by a sample and vice versa.
    /// This polices the data; the sibling test constructs a stage per actor.
    #[test]
    fn every_anchor_has_data_and_every_actor_carrying_kind_has_an_anchor() {
        let c = contract();
        let anchored = c["required_facts"]["anchored"].as_object().unwrap();

        let mut pairs: BTreeSet<(String, String)> = BTreeSet::new();
        let mut kinds_carrying_an_actor: BTreeSet<String> = BTreeSet::new();
        for (_, payload) in samples() {
            for st in payload["stages"].as_array().unwrap() {
                let kind = st["status"]["kind"].as_str().unwrap().to_string();
                if let Some(a) = st["status"]["actor"].as_str() {
                    pairs.insert((kind.clone(), a.to_string()));
                    kinds_carrying_an_actor.insert(kind);
                }
            }
        }
        assert!(!pairs.is_empty(), "no sample carries an actor at all");

        // DECLARED -> EXERCISED: an entry with no data behind it.
        let mut declared: BTreeSet<String> = BTreeSet::new();
        for key in anchored.keys() {
            // One classifier shared with the anchor test.
            let (kind, token) = match classify_anchor(key) {
                None => continue,
                // Payload anchor: the token must appear in some sample's payload field.
                Some(Anchor::PayloadField { field, token }) => {
                    let exercised: BTreeSet<String> = samples()
                        .into_iter()
                        .flat_map(|(_, payload)| payload_tokens(&payload, &field))
                        .collect();
                    assert!(
                        exercised.contains(&token),
                        "`{key}` is declared and NO sample carries `{token}` in `{field}`, so the \
                         anchor runs over nothing and passes both halves. The fix is a sample"
                    );
                    // EXERCISED -> DECLARED: a token with no entry is an unchecked payment mode.
                    for t in &exercised {
                        assert!(
                            anchored.contains_key(&format!("payload.{field}.{t}")),
                            "`{field}` exercises `{t}` and nothing anchors it — a mode can arrive \
                             with no entry and nobody notices what the renderers say about it"
                        );
                    }
                    continue;
                }
                Some(Anchor::StatusActor { kind, token }) => (kind, token),
            };
            declared.insert(kind.clone());
            // Both halves separately: each anchor needs a positive and a negative sample.
            assert!(
                pairs.contains(&(kind.clone(), token.clone())),
                "`{key}` has NO POSITIVE half — no sample is that kind with that actor, so its \
                 loop runs over zero stages and passes. The fix is a sample, not a deletion"
            );
            let constant = c["required_facts"]["anchored"]["constant"]
                .get(format!("status.{kind}.actor"))
                .and_then(|v| v.as_str());
            let has_negative = pairs.iter().any(|(k, a)| k == &kind && a != &token);
            match constant {
                // A constant is declared, never inferred from an empty set.
                Some(v) => assert_eq!(
                    v, token,
                    "`status.{kind}.actor` is declared constant `{v}` but anchored on `{token}`"
                ),
                None => assert!(
                    has_negative,
                    "`{key}` has NO NEGATIVE half — no sample is that kind with a different actor, \
                     so the half that catches a swapped mapping has never run. Add a sample, or \
                     declare the actor constant in `anchored.constant` and say why"
                ),
            }
        }
        assert!(!declared.is_empty(), "no anchors declared");

        // EXERCISED -> DECLARED: data with no entry arrives unanchored.
        for kind in &kinds_carrying_an_actor {
            assert!(
                declared.contains(kind),
                "`{kind}` carries an actor in the samples but has no anchored entry — nothing \
                 checks that it addresses the reader in the second person"
            );
        }
    }

    #[test]
    fn no_address_is_ever_truncated() {
        // An ellipsis-truncated address compares equal to any address sharing its ends.
        let mut saw_an_address = false;
        for (name, payload) in samples() {
            let text = render(&parse(&payload).unwrap(), None);
            assert!(
                !text.contains('…') && !text.contains("..."),
                "sample `{name}` rendered an ellipsis:\n{text}"
            );
            saw_an_address |= text.split_whitespace().any(|w| {
                let w = w.trim_end_matches([',', ')', '.']);
                w.len() == 42 && w.starts_with("0x")
            });
        }
        // Positive control: the samples must contain an address.
        assert!(
            saw_an_address,
            "no sample rendered a full 42-character address"
        );
    }

    /// The cursor is a separate axis from a stage's state: the marker comes from
    /// `marker(&StageStatus)`, which cannot see it. `rail_tail` varies with focus (the
    /// ask moves to the block below), but the facts still reach the reader.
    #[test]
    fn the_cursor_never_changes_what_a_stage_is() {
        let kinds = one_stage_per_kind();
        assert!(kinds.len() >= 8, "only {} kinds", kinds.len());
        for (kind, (_, st)) in &kinds {
            // The marker column is the same with the cursor on this stage and with no cursor.
            let one = WizardState {
                safe: None,
                tier: None,
                first_swap: None,
                stages: vec![st.clone()],
                current_stage_id: Some(st.id.clone()),
                complete: false,
                payment_modes: vec![crate::curator_mint::PaymentMode::OperatorPays],
                operator: None,
            };
            let none = WizardState {
                current_stage_id: None,
                ..one.clone()
            };
            let col = |s: &WizardState| {
                render(s, None)
                    .lines()
                    .find(|l| l.contains(&st.label))
                    .map(|l| {
                        l.trim_start_matches(['>', ' '])
                            .split_whitespace()
                            .next()
                            .unwrap()
                            .to_string()
                    })
                    .unwrap_or_default()
            };
            assert_eq!(
                col(&one),
                col(&none),
                "`{kind}`: the cursor changed the marker column"
            );
        }
    }

    #[test]
    fn a_skipped_stage_never_reads_as_done_on_its_own_line() {
        let kinds = one_stage_per_kind();
        let (_, skipped) = kinds
            .get("skipped")
            .expect("the contract must exercise `skipped`");
        let (_, done) = kinds
            .get("done")
            .expect("the contract must exercise `done`");
        let line = format!("{}{}", marker(&skipped.status), rail_tail(skipped, false));
        assert!(
            !line.contains(marker(&done.status)),
            "the skipped line wears the done marker: {line}"
        );
        // The reason survives: a skip with no reason on screen is a silent no-op.
        assert!(
            line.contains("mandate already covers"),
            "the cause did not survive: {line}"
        );
    }

    /// The key prefix for a declared name at the root of a payload rather than inside a stage.
    const PAYLOAD_NS: &str = "payload.";

    /// The tokens a payload-level field contributes.
    /// A list contributes each entry, a string itself; `null` or absent contributes nothing.
    fn payload_tokens(payload: &serde_json::Value, field: &str) -> BTreeSet<String> {
        match &payload[field] {
            serde_json::Value::Array(xs) => xs
                .iter()
                .filter_map(|x| x.as_str())
                .map(String::from)
                .collect(),
            serde_json::Value::String(s) => BTreeSet::from([s.clone()]),
            _ => BTreeSet::new(),
        }
    }

    /// The closed vocabularies, checked both ways against the data: declared but
    /// unexercised fails, and exercised but undeclared fails.
    #[test]
    fn every_declared_vocabulary_is_exactly_what_the_samples_exercise() {
        let c = contract();
        let v = c["vocabularies"]
            .as_object()
            .expect("`vocabularies` is missing — the enumeration is the point");

        let declared = |key: &str| -> BTreeSet<String> {
            v[key]
                .as_array()
                .unwrap_or_else(|| panic!("`vocabularies.{key}` is not a list"))
                .iter()
                .map(|x| x.as_str().unwrap().to_string())
                .collect()
        };

        // Seeded, so a missing entry means nothing extracts this name.
        let mut stage_level: BTreeMap<&str, BTreeSet<String>> =
            ["actor", "authority", "receipt_source"]
                .into_iter()
                .map(|k| (k, BTreeSet::new()))
                .collect();
        let exercised = &mut stage_level;
        for (_, payload) in samples() {
            for st in payload["stages"].as_array().unwrap() {
                if let Some(a) = st["status"]["actor"].as_str() {
                    exercised.entry("actor").or_default().insert(a.to_string());
                }
                exercised
                    .entry("authority")
                    .or_default()
                    .insert(st["authority"].as_str().unwrap().to_string());
                if let Some(src) = st["receipt"]["source"].as_str() {
                    exercised
                        .entry("receipt_source")
                        .or_default()
                        .insert(src.to_string());
                }
            }
        }

        // The key list is derived from the file, never restated here.
        let keys: Vec<&str> = v
            .keys()
            .filter(|k| !k.starts_with('$'))
            .map(String::as_str)
            .collect();
        assert!(
            keys.len() >= 3,
            "implausibly few declared vocabularies ({keys:?}) — a filter that stopped matching \
             would leave this test asserting about nothing"
        );

        let mut checked = 0;
        for key in &keys {
            let actual = match key.strip_prefix(PAYLOAD_NS) {
                Some(field) => {
                    let mut tokens = BTreeSet::new();
                    for (_, payload) in samples() {
                        tokens.extend(payload_tokens(&payload, field));
                    }
                    tokens
                }
                // A stage-level name. `stage_paths` lists extractors; the file decides what is declared.
                None => stage_level.get(key).cloned().unwrap_or_else(|| {
                    panic!(
                        "`vocabularies.{key}` is declared and nothing here extracts it, so the \
                         assertion below would compare the declaration against an empty set and \
                         pass whenever the declaration was also empty. Give it an extractor, or \
                         name it `{PAYLOAD_NS}{key}` if it lives at the root of the payload"
                    )
                }),
            };
            checked += 1;
            assert_eq!(
                declared(key),
                actual,
                "`vocabularies.{key}` and the samples disagree — a token in one and not the other \
                 is the divergence this file exists to prevent"
            );
        }
        assert_eq!(checked, keys.len());

        // And the renderer accepts every declared token.
        for a in declared("actor") {
            assert!(
                Actor::from_wire(&a).is_some(),
                "the contract declares actor `{a}`, which this renderer refuses"
            );
        }
        for src in declared("receipt_source") {
            assert!(
                ReceiptSource::from_wire(&src).is_some(),
                "the contract declares receipt source `{src}`, which this renderer refuses"
            );
        }
    }

    /// A reason states why and never restates the status. Checked for `skipped` only:
    /// nothing is caused by being skipped, whereas "failed" can be a genuine cause.
    #[test]
    fn a_reason_gives_a_cause_rather_than_restating_its_status() {
        // Derived from `reason_discipline.mechanised`; membership follows "can a correct reason contain the word".
        let c = contract();
        let banned = c["reason_discipline"]["mechanised"]
            .as_object()
            .expect("`reason_discipline.mechanised` is missing — the ban derives from it");
        assert!(!banned.is_empty(), "no kind has the ban mechanised");
        let mut checked = 0;
        for (name, payload) in samples() {
            for raw in payload["stages"].as_array().unwrap() {
                let kind = raw["status"]["kind"].as_str().unwrap();
                let Some(rule) = banned.get(kind) else {
                    continue;
                };
                // The field is read from the contract: `skipped` carries `reason`, `could_not_observe` carries `why`.
                let field = rule["field"]
                    .as_str()
                    .expect("mechanised entry has no `field`");
                let word = rule["word"]
                    .as_str()
                    .expect("mechanised entry has no `word`");
                let reason = raw["status"][field]
                    .as_str()
                    .unwrap_or_else(|| panic!("`{kind}` carries no `{field}`"))
                    .to_lowercase();
                checked += 1;
                assert!(
                    !reason.contains(word),
                    "sample `{name}`, stage `{}`: a `{kind}` reason contains {word:?}, which \
                     restates the status instead of giving the cause — {reason:?}",
                    raw["id"].as_str().unwrap()
                );
            }
        }
        // Positive control: the samples must contain a skip.
        assert!(checked > 0, "no sample carries a skip");
    }

    #[test]
    fn the_counter_holds_still_when_a_stage_becomes_a_skip() {
        // The same rail twice, one field apart: a denominator that drops skips changes when the machine learns something.
        let rail = |last: Value| {
            let p = json!({
                "stages": [
                    { "id": "a", "label": "A", "status": { "kind": "done" }, "authority": "auto" },
                    { "id": "b", "label": "B", "status": { "kind": "pending" }, "authority": "auto" },
                    { "id": "c", "label": "C", "status": last, "authority": "auto" }
                ],
                "complete": false,
                "payment_modes": ["operator_pays"],
                "current_stage_id": null
            });
            progress_label(&parse(&p).unwrap())
        };
        assert_eq!(rail(json!({ "kind": "pending" })), "1 of 3 done");
        assert_eq!(
            rail(json!({ "kind": "skipped", "reason": "x402 is not enabled" })),
            "1 of 3 done · 1 skipped"
        );
    }

    #[test]
    fn a_signing_stop_without_a_link_says_so_and_names_what_supplies_it() {
        // Silence here would read as "no signature needed".
        let p = json!({
            "stages": [{
                "id": "mandate_signed",
                "label": "Sign the mandate",
                "status": { "kind": "waiting", "on": "sign the mandate in your wallet", "actor": "user" },
                "authority": "needs_owner_signature"
            }],
            "complete": false,
            "payment_modes": ["operator_pays"],
            "current_stage_id": "mandate_signed"
        });
        let state = parse(&p).unwrap();

        let without = render(&state, None);
        assert!(
            without.contains("This step needs your signature"),
            "{without}"
        );
        // Agent text never names the CLI command; it says who to ask.
        assert!(
            without.contains("Ask your assistant to paste the signing link here in chat"),
            "#288: offers the chat path first:\n{without}"
        );
        assert!(
            without.contains("or to open the owner page again."),
            "does not name what supplies it:\n{without}"
        );
        assert!(!without.contains("owner-url"), "{without}");
        assert!(!without.contains("owner-serve"), "{without}");

        let with = render(&state, Some("https://example.invalid/owner#t=abc"));
        assert!(
            with.contains("https://example.invalid/owner#t=abc"),
            "{with}"
        );
        // The apology must not survive alongside the link.
        assert!(!with.contains("no signing link"), "{with}");
    }

    #[test]
    fn an_auto_stage_is_never_a_signing_stop() {
        // A refusal that fired for everything would satisfy the test above.
        let p = json!({
            "stages": [{
                "id": "safe_deployed",
                "label": "Create your wallet, controlled by your approval keys",
                "status": { "kind": "active" },
                "authority": "auto"
            }],
            "complete": false,
            "payment_modes": ["operator_pays"],
            "current_stage_id": "safe_deployed"
        });
        let text = render(&parse(&p).unwrap(), None);
        assert!(!text.contains("signature"), "{text}");
    }

    #[test]
    fn what_this_side_serialises_is_what_this_side_accepts() {
        // The `Serialize` output must round-trip through `parse`, so both descriptions of the wire format agree.
        for (name, payload) in samples() {
            let once = parse(&payload).unwrap();
            let wire = serde_json::to_value(&once).unwrap();
            // Against the original payload, not a re-parse of our own output, since the parser tolerates absent keys.
            assert_eq!(
                wire, payload,
                "sample `{name}` changed shape through these types — a field was renamed, dropped, \
                 or gained on the way out"
            );
        }
    }

    /// The rendering itself, pinned as a golden string. It breaks on wording changes by design.
    #[test]
    fn this_is_what_it_looks_like() {
        let payload = samples()
            .into_iter()
            .find(|(n, _)| n == "every_status_class")
            .expect("the all-kinds sample is the one worth pinning")
            .1;
        let text = render(&parse(&payload).unwrap(), None);
        assert_eq!(text, GOLDEN, "\n--- actual ---\n{text}--- end ---");
    }

    const GOLDEN: &str = r#"Setting up your agent — 1 of 11 done · 1 skipped
Your agent's wallet: 0x7A1cE9b4F2d05Ca38b7e6D1c9f34A0B85eD29dEf
The API key is free: the agent pays nothing for it and sets it up by itself — no card, no checkout.
Plan: basic
First swap: checking — a quote probe is in flight; ask again shortly.

  done      Which situation am I in? (on chain)
> WAITING   Create the operator key and fund it
  RUNNING   Create your wallet, controlled by your approval keys
  FAILED    Set up Orbit for your wallet — Orbit could not write its receipt file, so the run stopped rather than continue with no record (Orbit's move)
  UNKNOWN   Find the Safe — the RPC for chain `base` did not answer, so this step could not be checked against the chain (your move)
  FAILED    Register the operator as proposer — the transaction service has not indexed this Safe yet (the curator's move) (unverified: the tx-service did not answer)
  UNKNOWN   Register the operator as proposer — the Safe transaction service has not indexed this Safe, so the delegate list could not be read (the curator's move)
  queued    Execute the setup batch (needs your signature when it comes up)
  FAILED    Confirm your approval keys control the wallet — the operator's balance is below the gas this transaction needs; top it up and re-run (your move)
  skipped   Sign the mandate — a signed global mandate already covers this Safe, so signing again is not needed on this run
  CONFLICT  Create your wallet, controlled by your approval keys — your receipt says 0xAAAA000000000000000000000000000000000AAA, the chain says 0xBBBB000000000000000000000000000000000BBB

  Waiting for you: Send the operator wallet its starting gas on Base: get_onboarding_status with chain=base gives the exact amount, unit and address (the estimate is live; package or registration charges are quoted separately). Wait for the user to say it is sent, then `run_quick_setup` again; Orbit checks the balance and continues.
  (from an earlier receipt, not re-read)
"#;

    #[test]
    fn refusals_name_the_stage_and_the_field() {
        // A refusal names its subject.
        let c = contract();
        let refused = |k: &str| parse(&c["must_be_refused"][k]["payload"]).unwrap_err();

        let e = refused("contradicted_missing_a_side");
        assert_eq!(e.stage, "safe_deployed");
        assert!(e.what.contains("without both sides"), "{}", e.what);

        let e = refused("failed_without_a_reason");
        assert_eq!(e.stage, "proposer_set");
        assert!(e.what.contains("no reason"), "{}", e.what);

        // The reason is present, so this cannot pass by being refused for the reason instead.
        let e = refused("failed_without_an_actor");
        assert_eq!(e.stage, "proposer_set");
        assert!(e.what.contains("actor"), "{}", e.what);

        let e = refused("skip_without_reason");
        assert!(e.what.contains("silent skip"), "{}", e.what);
    }
}
