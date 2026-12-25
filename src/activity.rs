//! Presentation provenance recorded with an operation, independent of current configuration.
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
enum Summary {
    ManagePosition { mgmt_action: String },
    Harvest { action: String },
    Swap {},
    Bridge {},
    Raw {},
    GasTopUp {},
    GuardianFunding {},
    GasRoute {},
    GasRouteRefunded {},
    GasRouteFailed {},
    GasReturn {},
    Erc20Transfer {},
    GuardianPause {},
}

impl Summary {
    fn identity(&self) -> (&'static str, String) {
        match self {
            Self::ManagePosition { mgmt_action } => (
                "manage_position",
                format!("Manage position · {mgmt_action}"),
            ),
            Self::Harvest { action } => ("harvest", format!("Harvest · {action}")),
            Self::Swap {} => ("swap", "Swap".into()),
            Self::Bridge {} => ("bridge", "Bridge".into()),
            Self::Raw {} => ("raw", "Contract call".into()),
            Self::GuardianFunding {} => {
                ("guardian_funding", "Guardian funding from operator".into())
            }
            Self::GasTopUp {} => ("gas_top_up", "Gas top-up".into()),
            Self::GasRoute {} => ("gas_route", "Gas sent to another network".into()),
            Self::GasRouteRefunded {} => ("gas_route", "Gas transfer refunded".into()),
            Self::GasRouteFailed {} => ("gas_route", "Gas transfer didn't complete".into()),
            Self::GasReturn {} => ("gas_return", "Leftover gas returned".into()),
            Self::Erc20Transfer {} => ("erc20_transfer", "Token transfer".into()),
            Self::GuardianPause {} => ("guardian_pause", "Paused on-chain".into()),
        }
    }
}

#[derive(Debug, Serialize, Deserialize)]
struct Recorded {
    version: u8,
    chain: String,
    #[serde(default)]
    safe_address: Option<alloy::primitives::Address>,
    #[serde(default)]
    protocol: Option<String>,
    #[serde(default)]
    display_label: Option<String>,
    summary: Summary,
}

/// Additive JSON member: old typed operation/result readers ignore it.
pub fn record(summary: &Value, chain: &str) -> Value {
    serde_json::from_value::<Summary>(summary.clone())
        .ok()
        .and_then(|summary| {
            serde_json::to_value(Recorded {
                version: 1,
                chain: chain.into(),
                safe_address: None,
                protocol: None,
                display_label: None,
                summary,
            })
            .ok()
        })
        .unwrap_or(Value::Null)
}

/// Recognize operational instructions from their committed command/data flow.
/// An investment HARVEST remains an action, regardless of its display name.
pub fn record_with_library(
    summary: &Value,
    chain: &str,
    lib: &crate::instructions::InstructionLibrary,
    safe: alloy::primitives::Address,
) -> Value {
    let mut typed = summary.clone();
    if let Some(name) = summary.get("action").and_then(Value::as_str)
        && summary.get("kind").and_then(Value::as_str) == Some("harvest")
        && let Ok(action) = lib.get(name)
    {
        if crate::instructions::operational::decode_fixed(action).is_ok() {
            typed = json!({"kind":"gas_top_up"});
        } else if crate::instructions::operational::decode_erc20(action).is_ok() {
            typed = json!({"kind":"erc20_transfer"});
        }
    }
    let mut recorded = record(&typed, chain);
    if recorded.is_object() {
        recorded["safe_address"] = json!(safe);
        let name = summary
            .get("mgmt_action")
            .or_else(|| summary.get("action"))
            .and_then(Value::as_str);
        if let Some(name) = name
            && let Ok(action) = lib.get(name)
        {
            recorded["protocol"] = json!(action.protocol);
            if !matches!(
                typed["kind"].as_str(),
                Some("gas_top_up" | "erc20_transfer")
            ) {
                recorded["display_label"] = json!(format!(
                    "{} · {}",
                    action.action.replace('_', " "),
                    action.token
                ));
            }
        }
    }
    recorded
}

/// An executed gas leaf aimed at HyperCore's deposit address credited
/// the forwarder. Read from the operation's recorded call against the
/// current library, so history is never retargeted by a later edit.
pub const CORE_ESCROW_DETAIL: &str = "Credited forwarder escrow, not Safe Core HYPE";
pub fn core_escrow_detail(
    chain: &str,
    lib: Option<&crate::instructions::InstructionLibrary>,
    operation: Option<&Value>,
) -> Option<&'static str> {
    let operation = operation?;
    if operation.get("kind").and_then(Value::as_str) != Some("harvest") {
        return None;
    }
    let action = lib?.get(operation.get("action")?.as_str()?).ok()?;
    let transfer = crate::instructions::operational::decode_fixed(action).ok()?;
    crate::gas_top_up::core_deposit_recipient(chain, transfer.recipient)
        .then_some(CORE_ESCROW_DETAIL)
}

pub fn transaction_url(chain: &str, hash: &str) -> Option<String> {
    if hash.len() != 66
        || !hash.starts_with("0x")
        || !hash[2..].bytes().all(|b| b.is_ascii_hexdigit())
    {
        return None;
    }
    let host = match crate::kit_chain::canonicalize(chain).as_str() {
        "mainnet" => "etherscan.io",
        "base" => "basescan.org",
        "optimism" => "optimistic.etherscan.io",
        "hyperevm" => "hyperevmscan.io",
        "robinhood" => "robinhoodchain.blockscout.com",
        _ => return None,
    };
    Some(format!("https://{host}/tx/{hash}"))
}

fn recorded(value: &Value) -> Option<Recorded> {
    serde_json::from_value::<Recorded>(value.get("activity_provenance")?.clone())
        .ok()
        .filter(|r| r.version == 1)
}

/// Only same-identity operation rows may be supplied by the caller.
pub fn describe(result: Option<&Value>, operation: Option<&Value>, hash: Option<&str>) -> Value {
    let provenance = result
        .and_then(recorded)
        .or_else(|| operation.and_then(recorded));
    let safe_address = provenance.as_ref().and_then(|r| r.safe_address);
    let protocol = provenance.as_ref().and_then(|r| r.protocol.clone());
    let display_label = provenance.as_ref().and_then(|r| r.display_label.clone());
    let (summary, chain, source) = if let Some(r) = result.and_then(recorded) {
        (Some(r.summary), Some(r.chain), "execution")
    } else if let Some(r) = operation.and_then(recorded) {
        (Some(r.summary), Some(r.chain), "operation")
    } else if let Some(op) = operation {
        if let Ok(bridge) = serde_json::from_value::<crate::bridges::PendingBridge>(op.clone()) {
            // A destination receipt is not the source transaction.
            let chain = (hash == bridge.source_tx.as_deref()).then_some(bridge.source_chain);
            (Some(Summary::Bridge {}), chain, "operation")
        } else {
            // An older probe row carries the call as a JSON string.
            let call = match op.get("call") {
                Some(serde_json::Value::String(text)) => {
                    serde_json::from_str(text).unwrap_or_default()
                }
                Some(call) => call.clone(),
                None => op.clone(),
            };
            let summary = serde_json::from_value::<Summary>(call).ok();
            let source = if summary.is_some() {
                "operation"
            } else {
                "unknown"
            };
            (summary, None, source)
        }
    } else {
        (None, None, "unknown")
    };
    let identity = summary.map(|s| s.identity());
    let url = chain
        .as_deref()
        .zip(hash)
        .and_then(|(c, h)| transaction_url(c, h));
    let category = identity.as_ref().and_then(|(kind, _)| match *kind {
        "gas_top_up" | "erc20_transfer" | "guardian_funding" | "gas_route" | "gas_return"
        | "guardian_pause" => Some("operations"),
        "manage_position" | "harvest" | "swap" | "bridge" => Some("actions"),
        _ => None,
    });
    json!({"category":category,"kind":identity.as_ref().map(|i|i.0), "label":display_label.or_else(||identity.as_ref().map(|i|i.1.clone())),"safe_address":safe_address,"protocol":protocol,
        "chain":chain, "transaction_url":url, "source":source})
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn activity_provenance_requires_recorded_chain_and_typed_action() {
        let hash = format!("0x{}", "a".repeat(64));
        let op = json!({"kind":"swap"});
        let legacy = describe(None, Some(&op), Some(&hash));
        assert_eq!(legacy["label"], "Swap");
        assert!(legacy["transaction_url"].is_null());
        let result = json!({"activity_provenance":record(&op,"base")});
        assert_eq!(
            describe(Some(&result), Some(&op), Some(&hash))["transaction_url"],
            format!("https://basescan.org/tx/{hash}")
        );
        assert!(transaction_url("unknown", &hash).is_none());
        assert!(transaction_url("base", "javascript:alert(1)").is_none());
        assert!(describe(None, Some(&json!({"kind":"deposit"})), Some(&hash))["label"].is_null());
    }
}

#[derive(Serialize, Deserialize)]
pub struct Cursor {
    pub since: i64,
    pub at: i64,
    pub id: String,
    pub scope: String,
}
impl Cursor {
    pub fn parse(raw: Option<&str>, scope: &str) -> Result<Option<Self>, String> {
        let Some(raw) = raw else {
            return Ok(None);
        };
        if raw.len() > 8192 {
            return Err("Invalid activity cursor".into());
        }
        let c: Self = hex::decode(raw)
            .ok()
            .and_then(|v| serde_json::from_slice(&v).ok())
            .ok_or("Invalid activity cursor")?;
        if c.scope != scope || c.id.is_empty() || c.id.len() > 1024 {
            return Err("Activity cursor does not match these filters".into());
        }
        Ok(Some(c))
    }
    pub fn encode(since: i64, at: i64, id: &str, scope: &str) -> String {
        hex::encode(
            serde_json::to_vec(&Self {
                since,
                at,
                id: id.into(),
                scope: scope.into(),
            })
            .unwrap_or_default(),
        )
    }
}

/// A send recorded as not sent that the network has after all (`operation_corrected`).
pub const CORRECTED_EXECUTED: &str =
    "An action Orbit had marked as not sent went through after all";
pub const CORRECTED_REVERTED: &str =
    "An action Orbit had marked as not sent reached the network after all, but failed there";
pub const CORRECTED_PENDING: &str =
    "A transfer Orbit had marked as not sent is on its way after all";

/// Event names are the indexer's decoded event vocabulary, not instruction types.
pub fn describe_event(kind: &str, payload: &Value, hash: &str) -> Value {
    let (category, label) = match kind {
        "PositionManaged" => (Some("actions"), "Position updated"),
        "Swap" => (Some("actions"), "Swap"),
        "BridgeSent" => (Some("actions"), "Bridge sent"),
        "BridgeSettled" => (Some("actions"), "Bridge settled"),
        "BridgeRefunded" => (Some("actions"), "Bridge refunded"),
        "MandateActivated" => (Some("mandate_events"), "Mandate activated"),
        "MandateDeactivated" => (Some("mandate_events"), "Mandate deactivated"),
        // The Activity row names the plan and the collection state
        // ("Subscription payment · Basic · collected"), never a bare report.
        "SubscriptionCollectionObserved" => {
            let tier = payload
                .get("tier")
                .and_then(|t| t.as_str())
                .map(|t| {
                    let mut c = t.chars();
                    c.next()
                        .map(|f| f.to_uppercase().collect::<String>() + c.as_str())
                        .unwrap_or_default()
                })
                .filter(|t| !t.is_empty());
            let state = match payload.get("state").and_then(|s| s.as_str()) {
                Some("active") => "collected",
                Some("not_collected") => "not collected yet",
                Some("pending" | "awaiting_index" | "sending") => "pending",
                _ => "reported",
            };
            return json!({"category":"subscription_payments","kind":kind,
                "label":format!("Subscription payment · {} · {state}", tier.as_deref().unwrap_or("plan")),
                "chain":"base","transaction_url":transaction_url("base", hash)});
        }
        "AllowedInstrRootChanged" => (Some("safe_events"), "Permissions updated"),
        // An outcome the agent relayed from chat never reads as the owner's own action.
        "ReviewOutcomeRecorded"
            if matches!(
                payload.get("source").and_then(Value::as_str),
                Some("record_review_outcome" | "agent_chat")
            ) =>
        {
            (
                Some("safe_events"),
                "Review outcome relayed from chat by the agent",
            )
        }
        "ReviewOutcomeRecorded" => match payload.get("source").and_then(Value::as_str) {
            Some("veto_window_elapsed") => (Some("safe_events"), "Review window ended; action ran"),
            _ => (Some("safe_events"), "Owner review recorded"),
        },
        // An approval the agent relayed from chat, shown as such.
        "AgentChatApproval" => (
            Some("safe_events"),
            "Approved in chat, recorded by the agent",
        ),
        "Paused" => (Some("safe_events"), "Module paused"),
        "Unpaused" => (Some("safe_events"), "Module unpaused"),
        "Suspended" => (Some("safe_events"), "Module suspended"),
        "Unsuspended" => (Some("safe_events"), "Module resumed"),
        "OperatorAdded" => (Some("safe_events"), "Operator added"),
        "OperatorRemoved" => (Some("safe_events"), "Operator removed"),
        "ProtectionStartedAfterPayment" => (
            Some("safe_events"),
            "Protection was started after its payment arrived",
        ),
        "ProtectionStartedPaymentOpen" => (
            Some("safe_events"),
            "Protection was started; the earlier payment is still open",
        ),
        "ProtectionPaymentClosing" => (
            Some("safe_events"),
            "Orbit is closing a protection payment that is no longer needed, for the network fee",
        ),
        "ProtectionPaymentArrived" => (
            Some("safe_events"),
            "The earlier protection payment went through after all, so it wasn't closed",
        ),
        "ProtectionPaymentClosed" => (
            Some("safe_events"),
            "A protection payment that was no longer needed was closed; only the network fee was paid",
        ),
        "operation_corrected" => (
            Some("safe_events"),
            match payload.get("status").and_then(Value::as_str) {
                Some("reverted") => CORRECTED_REVERTED,
                Some("pending") => CORRECTED_PENDING,
                _ => CORRECTED_EXECUTED,
            },
        ),
        "LossHoldsReset" => (Some("safe_events"), "Loss check holds lifted by the owner"),
        _ => (None, kind),
    };
    let chain = payload.get("activity_chain").and_then(Value::as_str);
    json!({"category":category,"kind":kind,"label":label,"chain":chain,"safe_address":payload.get("activity_safe_address"),"protocol":serde_json::Value::Null,
        "transaction_url":chain.and_then(|c|transaction_url(c,hash)),"source":"event"})
}

#[cfg(feature = "write")]
pub fn mandate_event(
    ctx: &crate::pipeline::PipelineCtx,
    machines: &[String],
    kind: &str,
    reference: &str,
    payload: Value,
) {
    let guard = ctx.indexer.lock().unwrap();
    for machine in machines {
        let mut payload = payload.clone();
        if let Some(cfg) = ctx.settings.machines.get(machine) {
            payload["activity_chain"] = json!(cfg.chain);
            payload["activity_safe_address"] = json!(cfg.safe);
        }
        let row = crate::indexer::EventRow {
            machine: machine.clone(),
            block: 0,
            tx_hash: format!("mandate:{kind}:{reference}"),
            log_index: 0,
            kind: kind.into(),
            initiator: "human".into(),
            payload_json: payload.to_string(),
            ts_unix: Some(chrono::Utc::now().timestamp()),
        };
        if let Err(error) = guard.insert_event(&row) {
            tracing::warn!(%error,"Mandate history could not be recorded");
        }
    }
}

#[cfg(test)]
mod boundary_tests {
    use super::*;
    #[test]
    fn activity_cursor_filters_and_event_categories_are_explicit() {
        let raw = Cursor::encode(1, 2, "id", "executions:all");
        assert_eq!(
            Cursor::parse(Some(&raw), "executions:all")
                .unwrap()
                .unwrap()
                .since,
            1
        );
        assert!(Cursor::parse(Some(&raw), "operations:all").is_err());
        assert!(Cursor::parse(Some("garbage"), "executions:all").is_err());
        let event = describe_event("SubscriptionCollectionObserved", &json!({}), "0xunknown");
        assert_eq!(event["category"], "subscription_payments");
        assert!(event["transaction_url"].is_null());
        assert_eq!(
            describe_event("MandateActivated", &json!({}), "mandate:id")["category"],
            "mandate_events"
        );
        assert!(describe_event("unrecognized", &json!({}), "0xunknown")["category"].is_null());
        let harvest = json!({"kind":"harvest","action":"gas_topup"});
        let result = json!({"activity_provenance":record(&harvest,"base")});
        assert_eq!(describe(Some(&result), None, None)["category"], "actions");
    }
}
