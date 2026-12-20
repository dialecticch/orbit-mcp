//! Hyperliquid signer registration: an owner-reviewed Safe batch that registers one or more
//! owner wallets, or Orbit's operator wallet, as the Safe's Hyperliquid API wallets through
//! CoreWriter action 9. A registered wallet can trade the Safe's Core account. Orbit prepares,
//! simulates and records; owners execute; the state is read back only from Hyperliquid's
//! `extraAgents` list, never from a proposal. Nothing here sends.
use std::path::{Path, PathBuf};

use alloy::{
    primitives::{Address, B256},
    sol_types::{SolCall, SolValue},
};
use serde::{Deserialize, Serialize};

use crate::{
    onboard::batch_show::BatchPreimage,
    owner::core_hype_top_up::{preimage_from_batch, preimage_matches_batch},
    owner_tx::{TxBuilderBatch, ValueCall},
};

pub const ROUTE: &str = "hyperliquid_signer";
/// The CoreWriter system contract on HyperEVM (Hyperliquid docs, "Interacting
/// with HyperCore": `sendRawAction(bytes)` at 0x3333…3333).
pub const CORE_WRITER: Address =
    alloy::primitives::address!("3333333333333333333333333333333333333333");
/// Encoding version 1, action 9 "Add API wallet": `abi.encode(address, string)`.
pub const ACTION_PREFIX: [u8; 4] = [1, 0, 0, 9];
/// 14 characters, deliberately: Hyperliquid caps an extra agent's name at 16 and
/// `signer_names` appends `-2`, `-3` … for further wallets, so a longer base would produce a
/// name that cannot be registered for the second wallet.
pub const DEFAULT_NAME: &str = "dialectic-safe";
/// HyperCore's own limit. CoreWriter is fire-and-forget, so a name over this length is
/// discarded silently; it is checked before a batch is built.
pub const MAX_NAME_LEN: usize = 16;
/// The fixed, non-empty name Orbit's operator is registered under, on both the separate signer
/// batch and the package step. Reserved for the operator: refused for owner wallets. 13
/// characters, so it can never replace the main (unnamed) agent nor collide with
/// `dialectic-safe*`.
pub const OPERATOR_NAME: &str = "safe-operator";
/// The agent address a removal approves under each name Hyperliquid lists for Orbit's
/// operator. Approving the zero address under a name removes that named API wallet, as
/// Hyperliquid's own app does on "Remove". It is never a signer: the registration route refuses
/// it, and Orbit never lists or remembers it as one.
///
/// Not 0x…dEaD: that is an existing Hyperliquid user and HyperCore refuses it as an agent.
pub const REMOVED_AGENT: Address = Address::ZERO;

/// The owner's sentences on this route.
pub const OPTION_B_SENTENCE: &str = "One more approval adds Orbit's signer to your Hyperliquid account, now that your first deposit has arrived.";
pub const STEP_WAITING_DEPOSIT: &str = "Orbit adds its signer once your first deposit reaches your Hyperliquid account. Nothing else is needed from you.";
pub const STEP_SENT: &str = "Orbit added its signer. Hyperliquid usually confirms within a minute.";
pub const STEP_ACTIVE: &str = "Orbit's signer is active on your Hyperliquid account.";
pub const STEP_NOT_CONFIRMED: &str = "Hyperliquid hasn't confirmed Orbit's signer. Ask your agent to check it; nothing needs to be sent twice.";
pub const REMOVED: &str = "Orbit's signer is removed from your Hyperliquid account. Orbit can't set stop-loss or take-profit orders for you anymore.";
/// Before execution: what the removal batch will do.
pub const REMOVAL_PREPARED: &str = "Once you approve this in your wallet, Orbit's signer is removed from your Hyperliquid account, and Orbit can no longer set stop-loss or take-profit orders for you.";
/// Before execution, when Hyperliquid lists no signer of Orbit's: the batch only keeps it from being added.
pub const REMOVAL_PREPARED_STEP_ONLY: &str = "Hyperliquid doesn't list Orbit's signer for this wallet. Once you approve this in your wallet, Orbit can no longer add it.";
/// After execution, while Hyperliquid still lists Orbit's wallet.
pub const REMOVAL_STILL_LISTED: &str = "Your approval ran, but Hyperliquid still lists Orbit's signer on your Hyperliquid account. Orbit has stopped using it. Ask your agent to check it; nothing needs to be sent twice.";
/// A removal prepared by an older Orbit, not yet approved, which would not take effect at
/// Hyperliquid.
pub const REMOVAL_STALE: &str = "The removal prepared earlier won't remove Orbit's signer from your Hyperliquid account, so please don't approve it. Your agent prepares a new one for you.";
/// A removal from an older Orbit ran, and Hyperliquid still lists the signer.
pub const REMOVAL_REDO: &str = "Your approval ran, but Hyperliquid still lists Orbit's signer on your Hyperliquid account. Orbit has stopped using it. One more approval removes it there.";
/// A registration batch the Safe has moved past while Hyperliquid doesn't list its wallets. It
/// can never run, so it is not waiting.
pub const REGISTRATION_STALE: &str = "No signer yet. The registration prepared earlier can't be used any more, because your wallet has moved past it. Your agent can prepare a new one for you to approve.";
/// A removal batch the Safe has moved past while Hyperliquid still lists Orbit's signer. It can
/// never run, so it is not waiting.
pub const REMOVAL_SUPERSEDED: &str = "The removal prepared earlier can't be used any more, because your wallet has moved past it, and Hyperliquid still lists Orbit's signer. Your agent prepares a new one for you.";
/// The owner declined Orbit's signer, the permissions no longer carry it, and Hyperliquid still
/// lists it.
pub const DECLINED_STILL_LISTED: &str = "You chose Hyperliquid without Orbit's signer, but Hyperliquid still lists it on your Hyperliquid account. Orbit has stopped using it. One approval removes it there.";
/// The owner chose "without Orbit's signer" while Orbit's key was already registered on their
/// Hyperliquid account. Orbit keeps using it; one approval removes it.
pub const DECLINED_STILL_REGISTERED: &str = "You chose Hyperliquid without Orbit's signer. Orbit's signer was already registered on your Hyperliquid account, so it stays there and Orbit keeps using it for stop-loss and take-profit orders. One approval removes it.";
/// A decline while a sent step isn't listed yet.
pub const STILL_BEING_ADDED: &str = "Orbit's signer is still being added at Hyperliquid, so this change can't be prepared yet. Try again in a minute.";
/// The owner chose the package without Orbit's signer.
pub const DECLINED: &str = "You set up Hyperliquid without Orbit's signer, so Orbit can't set stop-loss or take-profit orders for you.";
/// The owner saved "without Orbit's signer", but the permissions their Safe signed still carry
/// Orbit's signer step. Worded from what is signed: the step is held, not gone.
pub const DECLINE_NOT_APPROVED: &str = "You chose Hyperliquid without Orbit's signer, but your wallet hasn't approved that change yet, so Orbit is holding its signer step. Approve the change in your wallet, or choose Orbit's signer again to let it go ahead.";
/// Orbit's signer can't be added while its removal waits.
pub const REMOVAL_PENDING: &str = "A removal of Orbit's signer is waiting for your approval, so Orbit won't prepare adding it again at the same time. Approve the removal in your wallet, or, if you no longer want it, ask your agent to discard it first. Nothing was prepared.";
/// A prepared removal that can't run any more (the Safe moved past it) or would remove nothing,
/// set aside when Orbit's signer is prepared again.
pub const REMOVAL_SET_ASIDE: &str = "The removal of Orbit's signer prepared earlier can't be used any more, so Orbit set it aside. Please don't approve it in your wallet.";
/// A prepared removal whose state couldn't be checked.
pub const REMOVAL_UNREADABLE: &str = "Orbit couldn't check the removal of its signer that was prepared earlier, so nothing was prepared. Try again in a minute.";
/// The prepared removal was discarded.
pub const REMOVAL_DISCARDED: &str = "The removal of Orbit's signer that was waiting is discarded. Please don't approve the old removal in your wallet.";

alloy::sol! {
    #[allow(missing_docs)]
    function sendRawAction(bytes data);
}

/// The consent sentence, with the wallet filled in: it says plainly that the wallet can trade.
/// For `orbit_wallet` (Orbit's own operator wallet) the line says what it can do (trade, and
/// move funds into a trading pool someone else runs), what it can't (withdraw to another
/// wallet), and what that means if it were ever stolen.
pub fn consent_line(wallet: Address, orbit_wallet: bool) -> String {
    if orbit_wallet {
        format!(
            "Once you approve, Orbit's wallet {wallet:#x} can place and close trades on this Safe's Hyperliquid account and move funds into a trading pool someone else runs, without the agent's mandate limits, but it can't withdraw to another wallet. Orbit uses it to change leverage and margin and to set stop-loss and take-profit orders for you. If Orbit's wallet were ever stolen, someone could trade your money away or move it into a pool someone else runs, so keep only what you're ready to risk on Hyperliquid. You can remove the signer anytime."
        )
    } else {
        format!(
            "Once you approve, {wallet:#x} can place and close trades and change settings on this Safe's Hyperliquid account directly, without the agent's mandate limits. Anything it does is on you."
        )
    }
}
pub const CONSENT_SECOND_LINE: &str =
    "Hyperliquid attributes what it does to the Safe; the wallet never holds the Safe's funds.";

/// Letters, digits and dashes, 1 to 16 characters, no leading or trailing
/// dash. The length is HyperCore's, not ours: see `MAX_NAME_LEN`.
pub fn valid_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= MAX_NAME_LEN
        && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
        && !name.starts_with('-')
        && !name.ends_with('-')
}

/// One name per wallet: the base for the first, `-2`, `-3`, … after it.
pub fn signer_names(base: &str, count: usize) -> Vec<String> {
    (0..count)
        .map(|i| {
            if i == 0 {
                base.to_owned()
            } else {
                format!("{base}-{}", i + 1)
            }
        })
        .collect()
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Signer {
    pub address: Address,
    pub name: String,
}

/// The raw CoreWriter action for one wallet.
pub fn action_bytes(signer: &Signer) -> Vec<u8> {
    let mut out = ACTION_PREFIX.to_vec();
    out.extend((signer.address, signer.name.clone()).abi_encode_params());
    out
}

/// Is `name` the operator's reserved name (any letter case)?
pub fn is_reserved(name: &str) -> bool {
    name.eq_ignore_ascii_case(OPERATOR_NAME)
}

/// The CoreWriter calls that remove Orbit's signer: one action 9 per name Hyperliquid lists for
/// the operator, approving [`REMOVED_AGENT`] (the zero address) under that same name. Never a
/// name that isn't listed. Every name must be one HyperCore accepts.
pub fn removal_calls(names: &[String]) -> Result<Vec<ValueCall>, String> {
    if names.is_empty() || names.len() > 8 {
        return Err("a signer removal names one to eight listed names".into());
    }
    let mut seen = std::collections::BTreeSet::new();
    names
        .iter()
        .map(|name| {
            if !valid_name(name) || !seen.insert(name.to_ascii_lowercase()) {
                return Err(format!(
                    "Orbit can't remove the signer named `{name}` itself; remove it at Hyperliquid."
                ));
            }
            let signer = Signer {
                address: REMOVED_AGENT,
                name: name.clone(),
            };
            Ok(ValueCall {
                to: CORE_WRITER,
                value: alloy::primitives::U256::ZERO,
                data: sendRawActionCall {
                    data: action_bytes(&signer).into(),
                }
                .abi_encode(),
                summary: format!(
                    "remove Orbit's signer ({name}) from this Safe's Hyperliquid account"
                ),
            })
        })
        .collect()
}

/// The same calls as owner-batch entries (they ride a permissions update).
pub fn removal_owner_calls(names: &[String]) -> Result<Vec<crate::owner_tx::OwnerCall>, String> {
    Ok(removal_calls(names)?
        .into_iter()
        .map(|c| {
            let raw = sendRawActionCall::abi_decode(&c.data)
                .expect("built above")
                .data;
            crate::owner_tx::OwnerCall {
                to: CORE_WRITER,
                sig: "sendRawAction(bytes)".into(),
                args: vec![format!("0x{}", alloy::hex::encode(raw))],
                summary: format!("sendRawAction: {}", c.summary),
            }
        })
        .collect())
}

/// The only shape a removal signs: exactly [`removal_calls`] for `names`.
pub fn verify_removal(calls: &[ValueCall], names: &[String]) -> Result<(), String> {
    let expected = removal_calls(names)?;
    if calls.len() == expected.len()
        && calls
            .iter()
            .zip(&expected)
            .all(|(c, e)| c.to == e.to && c.value.is_zero() && c.data == e.data)
    {
        Ok(())
    } else {
        Err("a signer removal is exactly one CoreWriter call per listed name".into())
    }
}

/// The names Hyperliquid lists for `wallet`, in list order.
pub fn listed_names(listed: &[Signer], wallet: Address) -> Vec<String> {
    listed
        .iter()
        .filter(|s| s.address == wallet)
        .map(|s| s.name.clone())
        .collect()
}

/// One prepared removal. `root`: the permissions update it rides, whose root drops the signer
/// step; `batch`: a plain owner batch when the live root has no step to drop.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Removal {
    pub machine: String,
    pub safe: Address,
    pub operator: Address,
    /// The names the batch removes (empty: Hyperliquid listed none).
    #[serde(default)]
    pub names: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub root: Option<B256>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub batch: Option<Artifact>,
    pub created_at_ms: u64,
    /// The agent the batch approves under each name. Absent on an older record, which approved
    /// 0x…dEaD.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent: Option<Address>,
}

/// Does this removal record carry the removal that works at Hyperliquid (the zero address
/// under each name)? A record that names no signer is current: it only drops the step. A plain
/// batch is checked by its bytes; a permissions update by the agent recorded with it (older
/// records carry none and approved 0x…dEaD).
pub fn removal_is_current(removal: &Removal) -> bool {
    if removal.names.is_empty() {
        return true;
    }
    match &removal.batch {
        Some(a) => {
            let Ok(batch) = serde_json::from_str::<serde_json::Value>(&a.tx_builder_json) else {
                return false;
            };
            let Ok(expected) = removal_calls(&removal.names) else {
                return false;
            };
            batch["transactions"].as_array().is_some_and(|txs| {
                txs.len() == expected.len()
                    && expected.iter().zip(txs).all(|(e, t)| {
                        t["to"].as_str().and_then(|x| x.parse::<Address>().ok()) == Some(e.to)
                            && t["value"].as_str() == Some("0")
                            && t["data"].as_str().map(str::to_ascii_lowercase)
                                == Some(format!("0x{}", alloy::hex::encode(&e.data)))
                    })
            })
        }
        None => removal.agent == Some(REMOVED_AGENT),
    }
}

pub fn removal_path(state: &Path, machine: &str) -> PathBuf {
    artifact_dir(state, machine).join("removal.json")
}

pub fn save_removal(state: &Path, removal: &Removal) -> Result<(), String> {
    if let Some(a) = &removal.batch {
        let batch: TxBuilderBatch =
            serde_json::from_str(&a.tx_builder_json).map_err(|e| e.to_string())?;
        preimage_matches_batch(&a.preimage, &batch)?;
    }
    let dir = artifact_dir(state, &removal.machine);
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    crate::perms::write_private(
        &removal_path(state, &removal.machine),
        &serde_json::to_vec(removal).map_err(|e| e.to_string())?,
    )
    .map_err(|e| e.to_string())
}

/// Forget a prepared removal (the caller has checked it never executed). Nothing on chain
/// changes. Absent already is fine.
pub fn discard_removal(state: &Path, machine: &str) -> Result<(), String> {
    match std::fs::remove_file(removal_path(state, machine)) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e.to_string()),
    }
}

/// The recorded removal for this Safe, if a readable one exists.
pub fn load_removal(state: &Path, machine: &str) -> Option<Removal> {
    let path = removal_path(state, machine);
    if !std::fs::symlink_metadata(&path).is_ok_and(|m| m.is_file()) {
        return None;
    }
    let r: Removal = serde_json::from_slice(&std::fs::read(path).ok()?).ok()?;
    (r.machine == machine).then_some(r)
}

/// One `sendRawAction` call per wallet, in order.
pub fn route_calls(signers: &[Signer]) -> Result<Vec<ValueCall>, String> {
    if signers.is_empty() {
        return Err("choose at least one owner wallet".into());
    }
    if signers.len() > 8 {
        return Err("at most eight signers in one batch".into());
    }
    let mut seen = std::collections::BTreeSet::new();
    let mut calls = Vec::with_capacity(signers.len());
    for signer in signers {
        if signer.address.is_zero() {
            return Err("a signer wallet is missing".into());
        }
        if !valid_name(&signer.name) {
            return Err(
                "a signer name must be letters, digits and dashes, 1 to 16 characters (Hyperliquid's limit; a longer name is dropped by HyperCore without an error)".into(),
            );
        }
        if !seen.insert(signer.address) {
            return Err("the same wallet is listed twice".into());
        }
        calls.push(ValueCall {
            to: CORE_WRITER,
            value: alloy::primitives::U256::ZERO,
            data: sendRawActionCall {
                data: action_bytes(signer).into(),
            }
            .abi_encode(),
            summary: format!(
                "register {} ({:#x}) as Hyperliquid signer for this Safe",
                signer.name, signer.address
            ),
        });
    }
    Ok(calls)
}

/// The only shape this route signs: every call is a value-free
/// `sendRawAction` to CoreWriter whose payload is action 9 over an owner
/// wallet and a valid name. Returns the signers the calls describe.
pub fn verify_route(calls: &[ValueCall]) -> Result<Vec<Signer>, String> {
    if calls.is_empty() || calls.len() > 8 {
        return Err("a signer registration is one to eight calls".into());
    }
    let mut signers = Vec::with_capacity(calls.len());
    for call in calls {
        if call.to != CORE_WRITER || !call.value.is_zero() {
            return Err("every call must go to CoreWriter without value".into());
        }
        let decoded = sendRawActionCall::abi_decode(&call.data)
            .map_err(|_| "a call is not sendRawAction".to_string())?;
        let raw = decoded.data.as_ref();
        if raw.len() < 4 || raw[..4] != ACTION_PREFIX {
            return Err("a call is not CoreWriter action 9 (add API wallet)".into());
        }
        let (address, name) = <(Address, String)>::abi_decode_params(&raw[4..])
            .map_err(|_| "the action payload is not (address, string)".to_string())?;
        let signer = Signer { address, name };
        if !valid_name(&signer.name) || signer.address.is_zero() {
            return Err("the action names an invalid wallet or name".into());
        }
        if action_bytes(&signer) != raw {
            return Err("the action payload is not canonical".into());
        }
        signers.push(signer);
    }
    Ok(signers)
}

/// The wallets a batch's own calls register on Hyperliquid, read from the calls themselves and
/// never from labels saved beside them. `None` unless every call is a value-free CoreWriter
/// action 9 in canonical form; a removal shows as [`REMOVED_AGENT`].
pub fn registered_wallets(
    preimage: &crate::onboard::batch_show::BatchPreimage,
) -> Option<Vec<Address>> {
    if preimage.calls.is_empty() || preimage.calls.len() > 16 || preimage.value_route {
        return None;
    }
    let mut out = Vec::with_capacity(preimage.calls.len());
    for call in &preimage.calls {
        if call.to != CORE_WRITER || !call.value.is_zero() {
            return None;
        }
        let data = alloy::hex::decode(call.data.trim_start_matches("0x")).ok()?;
        let decoded = sendRawActionCall::abi_decode(&data).ok()?;
        let raw = decoded.data.as_ref();
        if raw.len() < 4 || raw[..4] != ACTION_PREFIX {
            return None;
        }
        let (address, name) = <(Address, String)>::abi_decode_params(&raw[4..]).ok()?;
        let signer = Signer { address, name };
        if !valid_name(&signer.name) || action_bytes(&signer) != raw {
            return None;
        }
        out.push(address);
    }
    Some(out)
}

/// One prepared registration, immutable once written.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Artifact {
    pub machine: String,
    pub chain: String,
    pub chain_id: u64,
    pub safe: Address,
    pub signers: Vec<Signer>,
    pub preimage: BatchPreimage,
    pub safe_tx_hash: B256,
    pub tx_builder_json: String,
    pub from_block: u64,
    pub created_at_ms: u64,
    pub simulation: String,
    /// Set when this batch replaces Orbit's key.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub replaces: Option<Replaces>,
    /// Prepared while the saved choice was "without Orbit's signer". Once the Safe executes it,
    /// that choice is cleared.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub after_decline: bool,
    /// Issue 199: the batch the owners sign says that approving it also lets Orbit use its
    /// Hyperliquid key again. Only such a batch lifts a removal's stop when it executes; one
    /// without it (prepared before the removal settled, or by 0.1.18) leaves the stop to the
    /// owner's resume.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub resumes_line: bool,
}

/// What a batch that replaces Orbit's Hyperliquid key does about the old one.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Replaces {
    /// The new key.
    pub key: Address,
    /// Hyperliquid listed the old one when the batch was prepared, so the batch removes it.
    pub old_listed: bool,
    /// Names the batch can't remove the old one under.
    #[serde(default)]
    pub left: Vec<String>,
    /// One of those names belongs to Orbit's main key, not only to its older separate key.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub left_main: bool,
}

pub fn artifact_dir(state: &Path, machine: &str) -> PathBuf {
    state
        .join("hyperliquid-signer")
        .join(alloy::hex::encode(machine))
}

pub fn save(state: &Path, artifact: &Artifact) -> Result<PathBuf, String> {
    use std::io::Write;
    let batch: TxBuilderBatch =
        serde_json::from_str(&artifact.tx_builder_json).map_err(|e| e.to_string())?;
    preimage_matches_batch(&artifact.preimage, &batch)?;
    let dir = artifact_dir(state, &artifact.machine);
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let path = dir.join(format!("{:x}.json", artifact.safe_tx_hash));
    let mut temp = tempfile::NamedTempFile::new_in(&dir).map_err(|e| e.to_string())?;
    temp.write_all(&serde_json::to_vec(artifact).map_err(|e| e.to_string())?)
        .map_err(|e| e.to_string())?;
    temp.as_file().sync_all().map_err(|e| e.to_string())?;
    temp.persist_noclobber(&path)
        .map_err(|_| "this exact batch is already recorded".to_string())?;
    Ok(path)
}

/// Every recorded registration for a Safe, newest first; unreadable or
/// tampered files are skipped, never guessed at.
pub fn load_all(state: &Path, machine: &str) -> Vec<Artifact> {
    // Never through a symlink: neither the directory nor a file in it.
    let dir = artifact_dir(state, machine);
    if !std::fs::symlink_metadata(&dir).is_ok_and(|m| m.is_dir() && !m.file_type().is_symlink()) {
        return Vec::new();
    }
    let Ok(entries) = std::fs::read_dir(&dir) else {
        return Vec::new();
    };
    let mut out: Vec<Artifact> = entries
        .filter_map(|e| {
            let path = e.ok()?.path();
            (path.extension().is_some_and(|x| x == "json")
                && path
                    .file_name()
                    .is_some_and(|n| n != "seen.json" && n != "removal.json"))
            .then(|| crate::watchdog_config::read(&path).ok())
            .flatten()
        })
        .filter_map(|bytes| serde_json::from_slice::<Artifact>(&bytes).ok())
        .filter(|a| {
            a.machine == machine
                && serde_json::from_str::<TxBuilderBatch>(&a.tx_builder_json)
                    .ok()
                    .is_some_and(|b| {
                        preimage_matches_batch(&a.preimage, &b).is_ok()
                            && preimage_from_batch(a.safe, a.chain_id, a.preimage.nonce, &b).is_ok()
                    })
                && crate::onboard::batch_show::digest(&a.preimage).ok() == Some(a.safe_tx_hash)
        })
        .collect();
    out.sort_by_key(|a| std::cmp::Reverse(a.created_at_ms));
    out
}

/// Wallets Hyperliquid has listed for this Safe at some point, so a wallet
/// that later disappears from the list is known as deregistered and is never
/// offered again (Hyperliquid refuses to re-add a removed agent address).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Seen {
    pub agents: std::collections::BTreeMap<Address, SeenAgent>,
    /// Wallets whose removal the owner executed, with when Orbit saw it. Deregistered from then
    /// on, even while Hyperliquid still lists them.
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub removed: std::collections::BTreeMap<Address, u64>,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SeenAgent {
    pub name: String,
    pub first_seen_ms: u64,
    pub last_seen_ms: u64,
    /// The expiry Hyperliquid last reported for it. A key dropped from the list at its expiry
    /// then reads as expired, not as removed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub valid_until_ms: Option<u64>,
}

pub fn seen_path(state: &Path, machine: &str) -> PathBuf {
    artifact_dir(state, machine).join("seen.json")
}

pub fn load_seen(state: &Path, machine: &str) -> Seen {
    std::fs::read(seen_path(state, machine))
        .ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .unwrap_or_default()
}

/// One change of the record at a time: in this process by the mutex, and between processes sharing
/// the state directory by a file lock. A record that exists and can't be read is an error, never an
/// empty one: writing over it would forget which keys Hyperliquid will not take again. With `safe`,
/// the cut-off file is kept beside the new one as `seen.json.bad`, and
/// every key of that Safe counts as used from then on, so none is registered a second time (one
/// Hyperliquid lists goes on working). The new record replaces the old one whole.
fn update_seen(
    state: &Path,
    machine: &str,
    safe: Option<Address>,
    change: impl FnOnce(&mut Seen),
) -> Result<Seen, String> {
    static SEEN: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let _one = SEEN.lock().unwrap_or_else(|e| e.into_inner());
    let dir = artifact_dir(state, machine);
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let mut tries = 0;
    let _file = loop {
        let file = std::fs::OpenOptions::new()
            .create(true)
            .truncate(false)
            .read(true)
            .write(true)
            .open(dir.join("seen.lock"))
            .map_err(|e| e.to_string())?;
        match crate::file_lock::ExclusiveFileLock::try_lock(file).map_err(|e| e.to_string())? {
            Some(held) => break held,
            None if tries < 50 => {
                tries += 1;
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
            None => return Err("the record of Hyperliquid signers is in use".into()),
        }
    };
    let path = seen_path(state, machine);
    let before = match std::fs::read(&path) {
        Ok(bytes) => match (serde_json::from_slice::<Seen>(&bytes), safe) {
            (Ok(seen), _) => Some(seen),
            (Err(_), Some(safe)) => {
                crate::hl_key::mark_listed(state, safe, &crate::hl_key::keys(state, safe))?;
                std::fs::rename(&path, path.with_extension("json.bad"))
                    .map_err(|e| e.to_string())?;
                None
            }
            (Err(e), None) => return Err(e.to_string()),
        },
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
        Err(e) => return Err(e.to_string()),
    };
    let mut seen = before.clone().unwrap_or_default();
    change(&mut seen);
    if before.as_ref() != Some(&seen) {
        use std::io::Write as _;
        let mut temp = tempfile::NamedTempFile::new_in(&dir).map_err(|e| e.to_string())?;
        temp.write_all(&serde_json::to_vec(&seen).map_err(|e| e.to_string())?)
            .map_err(|e| e.to_string())?;
        temp.as_file().sync_all().map_err(|e| e.to_string())?;
        temp.persist(&path).map_err(|e| e.to_string())?;
    }
    Ok(seen)
}

/// Put a fresh list into the record: every wallet on it, with the time.
fn note_listed(seen: &mut Seen, listed: &[Signer], now_ms: u64) {
    // The zero address is what a removal approves; it is no one's signer and is never
    // remembered as one.
    for signer in listed.iter().filter(|s| !s.address.is_zero()) {
        let entry = seen.agents.entry(signer.address).or_insert(SeenAgent {
            name: signer.name.clone(),
            first_seen_ms: now_ms,
            last_seen_ms: now_ms,
            valid_until_ms: None,
        });
        entry.name = signer.name.clone();
        entry.last_seen_ms = now_ms;
    }
}

/// The wallets seen before that `listed` omits.
fn gone(seen: &Seen, listed: &[Signer]) -> Vec<Address> {
    seen.agents
        .keys()
        .filter(|a| !a.is_zero() && !listed.iter().any(|s| s.address == **a))
        .copied()
        .collect()
}

/// Record a fresh `extraAgents` answer; returns the wallets seen before that
/// the answer no longer lists.
pub fn record_seen(
    state: &Path,
    machine: &str,
    listed: &[Signer],
    now_ms: u64,
) -> Result<Vec<Address>, String> {
    let seen = update_seen(state, machine, None, |seen| {
        note_listed(seen, listed, now_ms)
    })?;
    Ok(gone(&seen, listed))
}

/// [`record_seen`] for a list with expiries: each wallet's last readable one is remembered too.
pub fn record_agents(
    state: &Path,
    machine: &str,
    agents: &[crate::reads::hypercore::ExtraAgent],
    now_ms: u64,
) -> Result<Vec<Address>, String> {
    record_list(state, machine, None, agents, now_ms)
}

fn record_list(
    state: &Path,
    machine: &str,
    safe: Option<Address>,
    agents: &[crate::reads::hypercore::ExtraAgent],
    now_ms: u64,
) -> Result<Vec<Address>, String> {
    let listed: Vec<Signer> = agents
        .iter()
        .map(|a| Signer {
            address: a.address,
            name: a.name.clone(),
        })
        .collect();
    let seen = update_seen(state, machine, safe, |seen| {
        note_listed(seen, &listed, now_ms);
        for (address, entry) in &mut seen.agents {
            let mut rows = agents
                .iter()
                .filter(|a| a.address == *address && !a.expiry_unreadable)
                .map(|a| a.valid_until_ms)
                .peekable();
            if rows.peek().is_some() {
                // Under several names, the longest counts; no expiry is the longest.
                entry.valid_until_ms = rows
                    .collect::<Option<Vec<u64>>>()
                    .and_then(|all| all.into_iter().max());
            }
        }
    })?;
    Ok(gone(&seen, &listed))
}

/// Remember a list Orbit just read for a Safe, wherever it was read: in the Safe's record, and
/// beside each key of Orbit's on it, so a key Hyperliquid listed once stays known as used even
/// when the record is lost or the Safe is added again under another name.
pub fn observe_agents(
    state: &Path,
    machine: &str,
    safe: Address,
    agents: &[crate::reads::hypercore::ExtraAgent],
    now_ms: u64,
) -> Result<Vec<Address>, String> {
    let listed: Vec<Address> = agents.iter().map(|a| a.address).collect();
    crate::hl_key::mark_listed(state, safe, &listed)?;
    record_list(state, machine, Some(safe), agents, now_ms)
}

/// Wallets seen before that the current list omits, and wallets whose
/// removal the owner executed.
pub fn deregistered(seen: &Seen, listed: &[Signer]) -> Vec<Address> {
    let mut out: Vec<Address> = seen
        .agents
        .keys()
        .filter(|a| !a.is_zero() && !listed.iter().any(|s| s.address == **a))
        .copied()
        .collect();
    for a in seen.removed.keys() {
        if !a.is_zero() && !out.contains(a) {
            out.push(*a);
        }
    }
    out
}

/// Record that the owner's removal of `wallet` executed, keeping the newest
/// time seen.
pub fn record_removed(
    state: &Path,
    machine: &str,
    wallet: Address,
    now_ms: u64,
) -> Result<(), String> {
    if wallet.is_zero() {
        return Err("the zero address is no one's signer".into());
    }
    update_seen(state, machine, None, |seen| {
        // The newest execution seen, so each removal record can tell whether it is the one that ran.
        let at = seen.removed.entry(wallet).or_insert(now_ms);
        *at = (*at).max(now_ms);
    })
    .map(|_| ())
}

/// Record an executed removal: every wallet it took off, in one write.
pub fn record_removal(
    state: &Path,
    removal: &Removal,
    orbit: &[Address],
    now_ms: u64,
) -> Result<(), String> {
    update_seen(state, &removal.machine, Some(removal.safe), |seen| {
        for wallet in removed_wallets(removal, orbit, seen) {
            let at = seen.removed.entry(wallet).or_insert(now_ms);
            *at = (*at).max(now_ms);
        }
    })
    .map(|_| ())
}

/// The wallets an executed removal took off: the one it was prepared for, and every other wallet
/// of Orbit's last listed under a name it removed.
pub fn removed_wallets(removal: &Removal, orbit: &[Address], seen: &Seen) -> Vec<Address> {
    std::iter::once(removal.operator)
        .chain(orbit.iter().copied().filter(|w| {
            *w != removal.operator
                && seen.agents.get(w).is_some_and(|s| {
                    s.first_seen_ms <= removal.created_at_ms && removal.names.contains(&s.name)
                })
        }))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloy::hex;

    #[test]
    fn the_consent_line_says_the_wallet_can_trade_outside_the_mandate() {
        let line = super::consent_line(alloy::primitives::Address::repeat_byte(0x12), true);
        assert!(line.contains("place and close trades"), "{line}");
        assert!(
            line.contains("without the agent's mandate limits"),
            "{line}"
        );
        // Orbit's wallet does more than leverage and margin, and "can't withdraw" must not read
        // as "your money is safe".
        assert!(
            line.contains("move funds into a trading pool someone else runs"),
            "{line}"
        );
        assert!(
            line.contains("but it can't withdraw to another wallet"),
            "{line}"
        );
        // Every use Orbit makes of it, (b) path included.
        assert!(line.contains("stop-loss and take-profit"), "{line}");
        assert!(line.contains("change leverage and margin"), "{line}");
        assert!(!line.contains("vault"), "plain words: {line}");
        assert!(
            line.contains("keep only what you're ready to risk"),
            "{line}"
        );
        assert!(line.contains("remove the signer anytime"), "{line}");
        for gone in [
            "only for leverage and margin",
            "It can't withdraw your money",
            "on you",
        ] {
            assert!(!line.contains(gone), "{gone}: {line}");
        }
        // An owner's own wallet: the same warning, and no promise about how
        // Orbit uses it (Orbit does not use it).
        let own = super::consent_line(alloy::primitives::Address::repeat_byte(0x12), false);
        assert!(own.contains("without the agent's mandate limits"), "{own}");
        assert!(!own.contains("Orbit uses it"), "{own}");
    }

    #[test]
    fn action_nine_bytes_are_pinned_and_round_trip_through_verify() {
        let signer = Signer {
            address: Address::repeat_byte(0x11),
            name: DEFAULT_NAME.into(),
        };
        let bytes = action_bytes(&signer);
        assert_eq!(&bytes[..4], &[1, 0, 0, 9]);
        // abi.encode(address, string): the address word, the string offset (0x40),
        // the length (14 = 0x0e) and the padded name.
        assert_eq!(
            hex::encode(&bytes[4..]),
            "0000000000000000000000001111111111111111111111111111111111111111\
             0000000000000000000000000000000000000000000000000000000000000040\
             000000000000000000000000000000000000000000000000000000000000000e\
             6469616c65637469632d73616665000000000000000000000000000000000000"
        );
        let calls = route_calls(std::slice::from_ref(&signer)).unwrap();
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].to, CORE_WRITER);
        assert!(calls[0].value.is_zero());
        assert_eq!(&calls[0].data[..4], &sendRawActionCall::SELECTOR);
        assert_eq!(verify_route(&calls).unwrap(), vec![signer.clone()]);
        let mut tampered = calls.clone();
        tampered[0].value = alloy::primitives::U256::from(1);
        assert!(verify_route(&tampered).is_err());
        let mut other = calls;
        other[0].data[4 + 32 + 3] ^= 1;
        assert!(verify_route(&other).is_err());
    }

    #[test]
    fn names_are_validated_and_suffixed() {
        assert!(valid_name(DEFAULT_NAME));
        assert!(!valid_name(""));
        assert!(!valid_name("-lead"));
        assert!(!valid_name("has space"));
        assert!(!valid_name(&"a".repeat(MAX_NAME_LEN + 1)));
        // The old 21-character default, which HyperCore drops silently, is invalid.
        assert!(!valid_name("dialectic-safe-signer"));
        // And the default must survive being suffixed, or the second wallet registers a name
        // that cannot exist.
        for name in signer_names(DEFAULT_NAME, 9) {
            assert!(
                valid_name(&name),
                "{name} cannot be registered on HyperCore"
            );
        }
        assert_eq!(
            signer_names("dialectic-safe", 3),
            vec!["dialectic-safe", "dialectic-safe-2", "dialectic-safe-3"]
        );
        assert!(route_calls(&[]).is_err());
        let dup = Signer {
            address: Address::repeat_byte(1),
            name: "x".into(),
        };
        assert!(route_calls(&[dup.clone(), dup]).is_err());
    }

    #[test]
    fn seen_agents_remember_deregistered_wallets() {
        let dir = tempfile::tempdir().unwrap();
        let a = Signer {
            address: Address::repeat_byte(1),
            name: "a".into(),
        };
        let b = Signer {
            address: Address::repeat_byte(2),
            name: "b".into(),
        };
        assert!(
            record_seen(dir.path(), "m", &[a.clone(), b.clone()], 1)
                .unwrap()
                .is_empty()
        );
        let gone = record_seen(dir.path(), "m", std::slice::from_ref(&a), 2).unwrap();
        assert_eq!(gone, vec![b.address]);
        let seen = load_seen(dir.path(), "m");
        assert_eq!(seen.agents[&a.address].last_seen_ms, 2);
        assert_eq!(deregistered(&seen, &[a]), vec![b.address]);
        assert!(
            load_all(dir.path(), "m").is_empty(),
            "seen.json is not an artifact"
        );
    }
}
