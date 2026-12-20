//! Safe-only controls verified against makina-x 6168e175. A getter is evidence
//! of current state only; export still proves the exact setter on a fork.
use super::*;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Control {
    PositionIncreaseLossBps,
    PositionDecreaseLossBps,
    SwapLossBps,
    InstructionCooldownSeconds,
    SwapCooldownSeconds,
    BridgeCooldownSeconds,
}
impl Control {
    pub fn is_bps(self) -> bool {
        matches!(
            self,
            Self::PositionIncreaseLossBps | Self::PositionDecreaseLossBps | Self::SwapLossBps
        )
    }
    pub fn setter(self) -> &'static str {
        match self {
            Self::PositionIncreaseLossBps => "setMaxPositionIncreaseLossBps(uint256)",
            Self::PositionDecreaseLossBps => "setMaxPositionDecreaseLossBps(uint256)",
            Self::SwapLossBps => "setMaxSwapLossBps(uint256)",
            Self::InstructionCooldownSeconds => "setInstrCooldownDuration(uint256)",
            Self::SwapCooldownSeconds => "setSwapCooldownDuration(uint256)",
            Self::BridgeCooldownSeconds => "setBridgeCooldownDuration(uint256)",
        }
    }
}
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Recipient {
    /// Decimal uint256 string. Never round through a JavaScript number.
    pub destination_chain_id: String,
    pub recipient: Address,
}
#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
pub struct RecipientState {
    #[serde(flatten)]
    pub recipient: Recipient,
    pub allowed: Option<bool>,
}
/// One guardian's module permission (`isGuardian`); `None` when it could not be read.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
pub struct GuardianState {
    pub guardian: Address,
    pub authorized: Option<bool>,
}
#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
pub struct ControlState {
    pub values: BTreeMap<Control, Option<String>>,
    #[serde(deserialize_with = "super::deserialize_u16_map")]
    pub bridge_loss_bps: BTreeMap<u16, Option<String>>,
    pub bridge_recipients: Vec<RecipientState>,
    /// Read only for the guardians a review selects (absent from older reviews).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub guardians: Vec<GuardianState>,
}
pub fn uint(value: &str) -> Result<U256> {
    if value.is_empty() || value.len() > 78 || !value.bytes().all(|b| b.is_ascii_digit()) {
        return Err("Use a whole nonnegative decimal value within uint256".into());
    }
    let number = value.parse::<U256>().map_err(|_| "Value exceeds uint256")?;
    if number.to_string() != value {
        return Err("Use canonical decimal notation without leading zeros".into());
    }
    Ok(number)
}
pub fn recipient_valid(value: &Recipient) -> Result<()> {
    if uint(&value.destination_chain_id)?.is_zero() || value.recipient.is_zero() {
        return Err("Destination chain and recipient must be nonzero".into());
    }
    Ok(())
}
pub fn shape(edit: &Edit) -> Result<()> {
    match edit {
        Edit::SetControl { field, value } => {
            let value = uint(value)?;
            if field.is_bps() && value > U256::from(10_000) {
                return Err("Loss tolerance must be 0 through 10000 basis points".into());
            }
        }
        Edit::SetBridgeLoss { bps, .. } if *bps > 10_000 => {
            return Err("Loss tolerance must be 0 through 10000 basis points".into());
        }
        Edit::SetBridgeRecipient {
            destination_chain_id,
            recipient,
            ..
        } => {
            recipient_valid(&Recipient {
                destination_chain_id: destination_chain_id.clone(),
                recipient: *recipient,
            })?;
        }
        Edit::SetGuardian { guardian, .. } if guardian.is_zero() => {
            return Err("Guardian must be nonzero".into());
        }
        _ => {}
    }
    Ok(())
}
pub async fn read(
    provider: &RootProvider,
    module: Address,
    block: u64,
    selection: &Selection,
) -> ControlState {
    let m = IMakinaXModule::new(module, provider);
    let (increase, decrease, swap, instruction_cooldown, swap_cooldown, bridge_cooldown) = tokio::join!(
        async {
            m.maxPositionIncreaseLossBps()
                .block(block.into())
                .call()
                .await
        },
        async {
            m.maxPositionDecreaseLossBps()
                .block(block.into())
                .call()
                .await
        },
        async { m.maxSwapLossBps().block(block.into()).call().await },
        async { m.instrCooldownDuration().block(block.into()).call().await },
        async { m.swapCooldownDuration().block(block.into()).call().await },
        async { m.bridgeCooldownDuration().block(block.into()).call().await },
    );
    let mut state = ControlState {
        values: BTreeMap::from([
            (
                Control::PositionIncreaseLossBps,
                increase.ok().map(|v| v.to_string()),
            ),
            (
                Control::PositionDecreaseLossBps,
                decrease.ok().map(|v| v.to_string()),
            ),
            (Control::SwapLossBps, swap.ok().map(|v| v.to_string())),
            (
                Control::InstructionCooldownSeconds,
                instruction_cooldown.ok().map(|v| v.to_string()),
            ),
            (
                Control::SwapCooldownSeconds,
                swap_cooldown.ok().map(|v| v.to_string()),
            ),
            (
                Control::BridgeCooldownSeconds,
                bridge_cooldown.ok().map(|v| v.to_string()),
            ),
        ]),
        ..Default::default()
    };
    for id in &selection.bridge_ids {
        state.bridge_loss_bps.insert(
            *id,
            m.getMaxBridgeLossBps(*id)
                .block(block.into())
                .call()
                .await
                .ok()
                .map(|v| v.to_string()),
        );
    }
    for recipient in &selection.bridge_recipients {
        let allowed = match uint(&recipient.destination_chain_id) {
            Ok(chain) => m
                .isWhitelistedRecipient(chain, recipient.recipient)
                .block(block.into())
                .call()
                .await
                .ok(),
            Err(_) => None,
        };
        state.bridge_recipients.push(RecipientState {
            recipient: recipient.clone(),
            allowed,
        });
    }
    for guardian in &selection.guardians {
        state.guardians.push(GuardianState {
            guardian: *guardian,
            authorized: m
                .isGuardian(*guardian)
                .block(block.into())
                .call()
                .await
                .ok(),
        });
    }
    state
}
pub fn apply(state: &mut State, edit: &Edit) -> Result<()> {
    shape(edit)?;
    let controls = state
        .controls
        .as_mut()
        .ok_or("Refresh the on-chain controls before editing")?;
    match edit {
        Edit::SetControl { field, value } => {
            let current = controls
                .values
                .get_mut(field)
                .filter(|v| v.is_some())
                .ok_or("This control could not be read on the deployed module")?;
            // A cooldown must be one of setup's choices (0 included); the value already on chain is no change.
            if !field.is_bps() && current.as_deref() != Some(value.as_str()) {
                // Values beyond u64 are refused too; the sentence names the value as entered.
                let seconds = value.parse::<u64>().unwrap_or(u64::MAX);
                crate::setup::cooldowns::validate(seconds).map_err(|sentence| Refusal {
                    sentence: sentence.replace(&seconds.to_string(), value).into(),
                    detail: None,
                    retry: false,
                })?;
            }
            *current = Some(value.clone());
        }
        Edit::SetBridgeLoss { id, bps } => {
            let current = controls
                .bridge_loss_bps
                .get_mut(id)
                .filter(|v| v.is_some())
                .ok_or("Inspect this bridge ID before editing its loss tolerance")?;
            *current = Some(bps.to_string());
        }
        Edit::SetBridgeRecipient {
            destination_chain_id,
            recipient,
            allowed,
        } => {
            let current = controls
                .bridge_recipients
                .iter_mut()
                .find(|r| {
                    r.recipient.destination_chain_id == *destination_chain_id
                        && r.recipient.recipient == *recipient
                })
                .filter(|r| r.allowed.is_some())
                .ok_or("Inspect this destination and recipient before editing")?;
            current.allowed = Some(*allowed);
        }
        Edit::SetGuardian {
            guardian,
            authorized,
        } => {
            let current = controls
                .guardians
                .iter_mut()
                .find(|g| g.guardian == *guardian)
                .filter(|g| g.authorized.is_some())
                .ok_or("Inspect this guardian before editing")?;
            current.authorized = Some(*authorized);
        }
        _ => return Err("Unsupported on-chain control".into()),
    }
    Ok(())
}
pub fn require_base(expected: Option<&Snapshot>, current: &Snapshot, edit: &Edit) -> Result<()> {
    if !matches!(
        edit,
        Edit::SetControl { .. } | Edit::SetBridgeLoss { .. } | Edit::SetBridgeRecipient { .. }
    ) && expected.is_none()
    {
        return Ok(());
    }
    let expected = expected.ok_or("Refresh and supply the on-chain snapshot being edited")?;
    if expected.machine != current.machine
        || expected.chain != current.chain
        || expected.chain_id != current.chain_id
        || expected.safe != current.safe
        || expected.module != current.module
        || expected.state != current.state
        || expected.block > current.block
    {
        return Err(
            "On-chain settings or wallet identity changed; refresh the draft before review".into(),
        );
    }
    Ok(())
}
pub fn call(edit: &Edit) -> Result<(&'static str, Vec<String>, &'static str)> {
    shape(edit)?;
    Ok(match edit {
        Edit::SetControl { field, value } => (
            field.setter(),
            vec![value.clone()],
            "Update the reviewed on-chain loss tolerance or cooldown",
        ),
        Edit::SetBridgeLoss { id, bps } => (
            "setMaxBridgeLossBps(uint16,uint256)",
            vec![id.to_string(), bps.to_string()],
            "Update the reviewed bridge-ID loss tolerance; route availability is unchanged",
        ),
        Edit::SetBridgeRecipient {
            destination_chain_id,
            recipient,
            allowed,
        } => (
            if *allowed {
                "addRecipient(uint256,address)"
            } else {
                "removeRecipient(uint256,address)"
            },
            vec![destination_chain_id.clone(), format!("{recipient:?}")],
            "Update the reviewed destination-chain recipient permission; no bridge is sent",
        ),
        Edit::SetGuardian {
            guardian,
            authorized,
        } => (
            if *authorized {
                "addGuardian(address)"
            } else {
                "removeGuardian(address)"
            },
            vec![format!("{guardian:?}")],
            if *authorized {
                "Let this protection wallet pause the agent"
            } else {
                "Stop this protection wallet from pausing the agent"
            },
        ),
        _ => return Err("Unsupported on-chain control".into()),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[tokio::test]
    async fn control_read_pins_block_and_distinguishes_zero_from_failed_getter() {
        use axum::{Json, Router, routing::post};
        let failed = format!(
            "0x{}",
            hex::encode(&keccak256("maxSwapLossBps()").as_slice()[..4])
        );
        let seen = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let requests = seen.clone();
        let app = Router::new().route("/", post(move |Json(v): Json<serde_json::Value>| {
            let failed = failed.clone(); let requests = requests.clone();
            async move {
                requests.lock().unwrap().push(v.clone());
                let input = v["params"][0]["input"].as_str().or_else(|| v["params"][0]["data"].as_str());
                if input == Some(failed.as_str()) {
                    Json(serde_json::json!({"jsonrpc":"2.0","id":v["id"],"error":{"code":-32000,"message":"unsupported getter"}}))
                } else {
                    Json(serde_json::json!({"jsonrpc":"2.0","id":v["id"],"result":format!("0x{}", "00".repeat(32))}))
                }
            }
        }));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/", listener.local_addr().unwrap());
        let server = tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });
        let provider = alloy::providers::ProviderBuilder::new()
            .connect_http(url.parse().unwrap())
            .erased();
        let state = read(
            &provider,
            Address::repeat_byte(1),
            77,
            &Selection {
                bridge_ids: vec![2],
                bridge_recipients: vec![Recipient {
                    destination_chain_id: "8453".into(),
                    recipient: Address::repeat_byte(7),
                }],
                ..Default::default()
            },
        )
        .await;
        server.abort();
        assert_eq!(state.values[&Control::SwapLossBps], None);
        assert_eq!(
            state.values[&Control::PositionIncreaseLossBps],
            Some("0".into())
        );
        assert_eq!(state.bridge_loss_bps[&2], Some("0".into()));
        assert_eq!(state.bridge_recipients[0].allowed, Some(false));
        let requests = seen.lock().unwrap();
        assert_eq!(requests.len(), 8);
        assert!(
            requests
                .iter()
                .all(|r| r["method"] == "eth_call" && r["params"][1] == "0x4d")
        );
    }
}
