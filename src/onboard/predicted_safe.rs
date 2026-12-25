//! The Safe's address before it is deployed.
//!
//! The Safe is created owned by the owner's wallets (`deploy::SafeSeed`), so the agent's key never
//! controls it, and this is the address the dollars go to during "Fund it". It is given only when
//! the owner's wallets are recorded, the factory's creation code is the pinned one, and, if a
//! contract is already there, its owners and threshold are the recorded ones. The same seed and
//! producer feed the deploy, so the two can't disagree. The address is the same on every network;
//! an earlier-release install keeps the address its Safe already has on every network it adds
//! (`SafeSeed::continues_earlier_release`), shown once that network's Safe is created and handed to
//! the owner's wallets.
use alloy::{primitives::Address, providers::Provider};

/// What the owner reads beside the address.
pub const OWNED_BY_YOUR_WALLETS: &str = "This is your Safe's address. It's created owned by \
     your wallets; Orbit's agent never owns it.";

alloy::sol! {
    #[sol(rpc)]
    interface IPredictedSafeOwners {
        function getOwners() external view returns (address[] memory);
        function getThreshold() external view returns (uint256);
    }
}

/// Earlier-release installs: what the owner reads instead of the address until the Safe created the
/// earlier way is handed to their wallets.
pub const NOT_YET_IN_YOUR_WALLETS: &str = "Orbit shows your Safe's address here once \
     it's set up and in your wallets' hands. Don't send anything before then.";

/// Where `seed`'s Safe is on this provider's network: [`predict`]'s address and checks, except that
/// an earlier-release install's next network is named before it is handed over. For naming the Safe
/// a plan line is for, never for showing an address money is sent to.
pub async fn address<P: Provider>(
    provider: &P,
    seed: &super::deploy::SafeSeed,
) -> Result<Address, String> {
    predict_for(provider, seed, false).await.map(|(a, _)| a)
}

/// The predicted Safe for `seed` on this provider's network, and whether a contract is already
/// there (then checked to be owned exactly as recorded). For an earlier-release install's next
/// network ([`super::deploy::SafeSeed::continues_earlier_release`]) the address is given only once
/// that Safe exists and is the owner's.
pub async fn predict<P: Provider>(
    provider: &P,
    seed: &super::deploy::SafeSeed,
) -> Result<(Address, bool), String> {
    predict_for(provider, seed, true).await
}

async fn predict_for<P: Provider>(
    provider: &P,
    seed: &super::deploy::SafeSeed,
    for_money: bool,
) -> Result<(Address, bool), String> {
    let code = super::quick_setup::proxy_creation_code(provider).await?;
    let safe = seed.predict_pinned(&code)?;
    let earlier = seed.continues_earlier_release(&code);
    let deployed = !provider
        .get_code_at(safe)
        .await
        .map_err(|_| "the network couldn't be read".to_string())?
        .is_empty();
    if earlier && !deployed {
        return if for_money {
            Err(NOT_YET_IN_YOUR_WALLETS.into())
        } else {
            Ok((safe, false))
        };
    }
    if deployed {
        let s = IPredictedSafeOwners::new(safe, provider);
        let owners = s
            .getOwners()
            .call()
            .await
            .map_err(|_| "the wallets that control the Safe couldn't be read".to_string())?;
        let threshold = s
            .getThreshold()
            .call()
            .await
            .map_err(|_| "the Safe's threshold couldn't be read".to_string())?;
        if earlier && owners == vec![seed.operator] {
            return if for_money {
                Err(NOT_YET_IN_YOUR_WALLETS.into())
            } else {
                Ok((safe, false))
            };
        }
        if !owners_match(&owners, threshold, seed) {
            return Err("The Safe at this address isn't owned by your recorded wallets.".into());
        }
    }
    Ok((safe, deployed))
}

/// Whether a deployed Safe is owned exactly as recorded: the same wallets
/// (Safe lists them in its own linked-list order) and the same threshold.
pub fn owners_match(
    owners: &[Address],
    threshold: alloy::primitives::U256,
    seed: &super::deploy::SafeSeed,
) -> bool {
    let mut a = owners.to_vec();
    let mut b = seed.owners.clone();
    a.sort();
    b.sort();
    a == b && threshold == alloy::primitives::U256::from(seed.threshold)
}

alloy::sol! {
    #[sol(rpc)]
    interface IPredictedSafeToken {
        function balanceOf(address owner) external view returns (uint256);
    }
}

/// Changing the recorded wallets after money may be at the old address.
pub const WALLETS_LOCKED_BY_FUNDS: &str = "Money has already been sent to your Safe's address, so \
     the wallets that control it can't change before it's created. Finish setup with these \
     wallets; you can change them later in the Safe app. Nothing was changed.";
/// The same, when Orbit couldn't check.
pub const WALLETS_UNCHECKED: &str = "Orbit couldn't check whether money is already at your \
     Safe's address, so the wallets weren't changed. Try again in a moment.";

/// Whether money may already be at the Safe's predicted address, so the owner set it is derived
/// from must not change: a contract there, or any native balance, or any USDC.
pub async fn money_may_be_there<P: Provider>(
    provider: &P,
    chain_id: u64,
    safe: Address,
) -> Result<bool, String> {
    const READ: &str = "the network couldn't be read";
    // The balances are read on the network they're for, asked each time: "nothing there" lets the
    // address go.
    if provider
        .get_chain_id()
        .await
        .map_err(|_| READ.to_string())?
        != chain_id
    {
        return Err("the connection answers for another network".to_string());
    }
    if !provider
        .get_code_at(safe)
        .await
        .map_err(|_| READ.to_string())?
        .is_empty()
    {
        return Ok(true);
    }
    if !provider
        .get_balance(safe)
        .await
        .map_err(|_| READ.to_string())?
        .is_zero()
    {
        return Ok(true);
    }
    match crate::chain::assets::usdc_for(chain_id) {
        Some(usdc) => Ok(!IPredictedSafeToken::new(usdc, provider)
            .balanceOf(safe)
            .call()
            .await
            .map_err(|_| READ.to_string())?
            .is_zero()),
        None => Ok(false),
    }
}

/// Shown instead of the address until Orbit can actually create the Safe.
pub const AFTER_FEES: &str = "Your wallet's address appears once fees have arrived.";

/// Whether Orbit can create the Safe now, so an address shown for money is one it will deploy: the
/// module factory's permissionless route is open, and the agent's funding block positively shows
/// the fee for creating the Safe (`next_safe_deployment_fee`) covered by its balance. Fails closed:
/// a missing row, a missing key or anything unparseable is "not yet". (A Safe that already exists
/// is shown by [`block`] from the chain's own answer.)
pub fn can_deploy_now(funding: &serde_json::Value, route_free: bool) -> bool {
    if !route_free || funding.get("unavailable").is_some() {
        return false;
    }
    let Some(row) = funding["components"].as_array().and_then(|rows| {
        rows.iter()
            .find(|c| c["name"] == "next_safe_deployment_fee")
    }) else {
        return false;
    };
    let parse = |v: &serde_json::Value| {
        v.as_str()
            .and_then(|s| s.parse::<alloy::primitives::U256>().ok())
    };
    match (parse(&row["amount_wei"]), parse(&funding["balance_wei"])) {
        (Some(fee), Some(balance)) => balance >= fee,
        _ => false,
    }
}

/// The status block: the address, whether it exists yet, whose it is (the recorded wallets and
/// threshold), or why it isn't shown yet.
pub fn block(
    chain: &str,
    result: Result<(Address, bool), String>,
    seed: Option<&super::deploy::SafeSeed>,
    deployable: bool,
) -> serde_json::Value {
    match result {
        Ok((_, false)) if !deployable => serde_json::json!({
            "chain": chain,
            "waiting_for_fees": true,
            "note": AFTER_FEES,
        }),
        Ok((address, deployed)) => serde_json::json!({
            "chain": chain,
            "address": address,
            "deployed": deployed,
            "owned_by": OWNED_BY_YOUR_WALLETS,
            "owners": seed.map(|s| s.owners.clone()).unwrap_or_default(),
            "threshold": seed.map(|s| s.threshold),
        }),
        Err(why) => serde_json::json!({"chain": chain, "unavailable": why}),
    }
}

/// An address is shown for money only once it is recorded ([`remember_shown`] succeeded). Otherwise
/// the owner sees the "appears once fees have arrived" line instead, never an address Orbit could
/// later lose track of.
pub fn keep_if_recorded(
    chain: &str,
    block: serde_json::Value,
    recorded: bool,
) -> serde_json::Value {
    if block.get("address").is_none() || recorded {
        return block;
    }
    serde_json::json!({
        "chain": chain,
        "waiting_for_fees": true,
        "note": AFTER_FEES,
    })
}

/// An address that was shown for money, with the wallets and threshold it belongs to. Kept for
/// good, append-only, so a later wallet change never loses an address money may still arrive at.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct ShownAddress {
    pub chain: String,
    pub address: Address,
    pub owners: Vec<Address>,
    pub threshold: u64,
    pub operator: Address,
    pub first_shown_unix: i64,
}

impl ShownAddress {
    /// Whether this address belongs to `seed` (the current wallets).
    pub fn is_for(&self, seed: &super::deploy::SafeSeed) -> bool {
        self.owners == seed.owners
            && self.threshold == seed.threshold
            && self.operator == seed.operator
    }
}

fn shown_path(state: &std::path::Path) -> std::path::PathBuf {
    state.join("predicted-safes.json")
}

/// Every address ever shown for money. A missing file is none; an unreadable
/// one is an error, never "none".
pub fn shown(state: &std::path::Path) -> Result<Vec<ShownAddress>, String> {
    match std::fs::read(shown_path(state)) {
        Ok(bytes) => serde_json::from_slice(&bytes)
            .map_err(|_| "the record of shown Safe addresses couldn't be read".to_string()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Vec::new()),
        Err(_) => Err("the record of shown Safe addresses couldn't be read".to_string()),
    }
}

/// Remember an address shown for money (once per network and address).
pub fn remember_shown(
    state: &std::path::Path,
    chain: &str,
    address: Address,
    seed: &super::deploy::SafeSeed,
    now: i64,
) -> Result<(), String> {
    let mut all = shown(state)?;
    if all.iter().any(|a| a.chain == chain && a.address == address) {
        return Ok(());
    }
    all.push(ShownAddress {
        chain: chain.to_string(),
        address,
        owners: seed.owners.clone(),
        threshold: seed.threshold,
        operator: seed.operator,
        first_shown_unix: now,
    });
    let bytes = serde_json::to_vec_pretty(&all).map_err(|e| e.to_string())?;
    crate::perms::write_private(&shown_path(state), &bytes).map_err(|e| e.to_string())
}

#[cfg(test)]
#[path = "predicted_safe_tests.rs"]
mod tests;
