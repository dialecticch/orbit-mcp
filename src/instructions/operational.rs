//! Exact root-command decoders for additional simulation balance observations.
//! These facts select measurements; they never authorize execution or bypass policy.
use alloy::primitives::{Address, B256, U256};

/// The fixed native transfer without a minimum interval (two calls).
pub const FIXED_ACTION: &str = "unwrap_and_transfer_native_fixed";
/// The fixed native transfer that refuses to run twice within its interval (eight calls).
pub const FIXED_COOLDOWN_ACTION: &str = "unwrap_and_transfer_native_fixed_cooldown";
/// Is `verb` one of the two fixed native-transfer actions?
pub fn is_fixed_action(verb: &str) -> bool {
    verb == FIXED_ACTION || verb == FIXED_COOLDOWN_ACTION
}

/// The longest interval a rate-limited top-up may carry: 30 days.
pub const COOLDOWN_MAX_INTERVAL: u64 = 2_592_000;
/// keccak256("dialectic.orbit.gas-top-up.last.v1:operator")
pub const COOLDOWN_KEY_OPERATOR: B256 =
    alloy::primitives::b256!("cd0e63bdea682b2a9a02102ed86664d74762e1becc4ea6da0505d78c86b29dce");
/// keccak256("dialectic.orbit.gas-top-up.last.v1:guardian")
pub const COOLDOWN_KEY_GUARDIAN: B256 =
    alloy::primitives::b256!("61f8a419d86fe5b361b17ed4b28b90266fa1c65850909e063517947d7a6d7b20");
/// The key of any other recipient: keccak256 of the same prefix and the recipient's
/// lowercase 0x address.
pub fn cooldown_key_for(recipient: Address) -> B256 {
    alloy::primitives::keccak256(format!("dialectic.orbit.gas-top-up.last.v1:{recipient:#x}"))
}

/// The four contracts a rate-limited top-up calls besides the wrapper and the forwarder.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CooldownContracts {
    /// The per-caller key-value store holding the time of the Safe's last send.
    pub store: Address,
    /// `blockTimestamp()`.
    pub timestamp_helper: Address,
    /// `add(uint256,uint256)` and `gt(uint256,uint256)`.
    pub math_helper: Address,
    /// `revertIfTrue(bool)`.
    pub revert_helper: Address,
}

/// The contracts Orbit accepts for a rate-limited top-up, per chain, with the keccak256 of
/// the code each must carry (store, timestamp helper, math helper, revert helper). The one
/// call that enforces the interval returns nothing, so an address without code would let
/// every send pass: composing a root checks the code on chain against these hashes first
/// (see [`cooldown_code_hashes`]).
const COOLDOWN_CONTRACTS: [(u64, CooldownContracts, [B256; 4]); 3] = {
    use alloy::primitives::{address, b256};
    const STORE: Address = address!("50d3e87133533ce8d142a6d09eb635d0ea98433e");
    const STORE_CODE: B256 =
        b256!("55c8ffa239eb59ca1d34b69533a2b4bcc1a0b01c5ef54a74f232e0e60fb31cf7");
    const TIMESTAMP_CODE: B256 =
        b256!("0af3efae58aec38115842e258128de703573a913930766d7de5be05fafc9c47b");
    const MATH_CODE: B256 =
        b256!("f5ff928d392ee6378e55b7f3918facb06f5b02f9a36202aee2dd756799c1b7e4");
    const REVERT_CODE: B256 =
        b256!("98b4a6d14e35cb53e09de51b607ef89de3d3843775aeb4996708adb6cda43047");
    const REVERT_CODE_BASE: B256 =
        b256!("5e2dde4491201ce2399517ec6a818fd5f3340973f68b21b98fe70bd3a0398b72");
    [
        (
            1,
            CooldownContracts {
                store: STORE,
                timestamp_helper: address!("0f431322e1ff2500d4c5a4e090a7da7344f953be"),
                math_helper: address!("3d623b199e290358416415ea7e05b635e442e3c0"),
                revert_helper: address!("00c93e3b09ca2f544487d4298339765eadcd8353"),
            },
            [STORE_CODE, TIMESTAMP_CODE, MATH_CODE, REVERT_CODE],
        ),
        (
            8453,
            CooldownContracts {
                store: STORE,
                timestamp_helper: address!("0f431322e1ff2500d4c5a4e090a7da7344f953be"),
                math_helper: address!("3d623b199e290358416415ea7e05b635e442e3c0"),
                revert_helper: address!("8dc60173f37b34998fd5b2aef47dd68c68cc22c4"),
            },
            [STORE_CODE, TIMESTAMP_CODE, MATH_CODE, REVERT_CODE_BASE],
        ),
        (
            999,
            CooldownContracts {
                store: STORE,
                timestamp_helper: address!("e448a0d8f46be38fb0773979aa6926781281f046"),
                math_helper: address!("0891ac2f3b0d2ea21693534b1b37fe2586daa685"),
                revert_helper: address!("640fdf1ecf9d86d3ffbd6437a9f6e50dee0d2381"),
            },
            [STORE_CODE, TIMESTAMP_CODE, MATH_CODE, REVERT_CODE],
        ),
    ]
};

/// The contracts a rate-limited top-up must call on `chain_id`; `None` where Orbit has none.
pub fn cooldown_contracts(chain_id: u64) -> Option<CooldownContracts> {
    COOLDOWN_CONTRACTS
        .iter()
        .find(|(id, _, _)| *id == chain_id)
        .map(|(_, c, _)| *c)
}

/// Each accepted contract on `chain_id` with the keccak256 its on-chain code must have.
pub fn cooldown_code_hashes(chain_id: u64) -> Option<[(Address, B256); 4]> {
    COOLDOWN_CONTRACTS
        .iter()
        .find(|(id, _, _)| *id == chain_id)
        .map(|(_, c, h)| {
            [
                (c.store, h[0]),
                (c.timestamp_helper, h[1]),
                (c.math_helper, h[2]),
                (c.revert_helper, h[3]),
            ]
        })
}

/// The six position values the rate-limited top-up adds to the two-call one.
pub const COOLDOWN_VARS: [&str; 6] = [
    "kv_store_address",
    "context_helper_address",
    "math_helper_address",
    "boolean_helper_address",
    "cooldown_key",
    "min_interval",
];

/// Check the rate-limit values of one Gas Top Up position before anything is composed
/// from it. `Ok(None)`: the position carries none of them (the two-call shape).
/// `Ok(Some(seconds))`: all six are present, the store and helpers are the ones Orbit
/// accepts on `chain_id`, the interval is above zero and at most 30 days, and the key is
/// `expected_key`. Anything else is refused in words that name the value.
pub fn check_cooldown_vars<'a>(
    chain_id: u64,
    expected_key: B256,
    var: impl Fn(&str) -> Option<&'a str>,
) -> Result<Option<u64>, String> {
    let present = COOLDOWN_VARS.iter().filter(|k| var(k).is_some()).count();
    if present == 0 {
        return Ok(None);
    }
    if present != COOLDOWN_VARS.len() {
        return Err(format!(
            "A Gas Top Up with a minimum interval needs all of: {}",
            COOLDOWN_VARS.join(", ")
        ));
    }
    let Some(accepted) = cooldown_contracts(chain_id) else {
        return Err(format!(
            "Orbit has no store and helper addresses for a Gas Top Up with a minimum interval on chain {chain_id}"
        ));
    };
    for (key, want) in [
        ("kv_store_address", accepted.store),
        ("context_helper_address", accepted.timestamp_helper),
        ("math_helper_address", accepted.math_helper),
        ("boolean_helper_address", accepted.revert_helper),
    ] {
        if var(key).and_then(|v| v.parse::<Address>().ok()) != Some(want) {
            return Err(format!(
                "Gas Top Up {key} must be {want:#x} on chain {chain_id}"
            ));
        }
    }
    let interval = var("min_interval")
        .filter(|v| !v.is_empty() && v.bytes().all(|b| b.is_ascii_digit()))
        .and_then(|v| v.parse::<u64>().ok())
        .filter(|v| (1..=COOLDOWN_MAX_INTERVAL).contains(v))
        .ok_or_else(|| {
            format!(
                "Gas Top Up min_interval must be whole seconds from 1 to {COOLDOWN_MAX_INTERVAL}"
            )
        })?;
    let key = var("cooldown_key")
        .filter(|v| v.len() == 66 && v.starts_with("0x"))
        .and_then(|v| v.parse::<B256>().ok());
    if key != Some(expected_key) {
        return Err(format!(
            "Gas Top Up cooldown_key must be {expected_key:#x} for this recipient"
        ));
    }
    Ok(Some(interval))
}

/// The minimum interval a rate-limited top-up carries, with everything that enforces it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Cooldown {
    pub contracts: CooldownContracts,
    /// Where this Safe's last send is recorded in the store.
    pub key: B256,
    /// Seconds that must pass between two sends.
    pub interval: u64,
}

impl Cooldown {
    /// Are these the contracts Orbit accepts on `chain_id`? The decoder alone only knows
    /// they are the accepted set of some chain.
    pub fn pinned_on(&self, chain_id: u64) -> bool {
        cooldown_contracts(chain_id) == Some(self.contracts)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NativeTransfer {
    pub wrapped_token: Address,
    pub forwarder: Address,
    pub recipient: Address,
    pub amount: U256,
    /// `Some` for the eight-call shape, `None` for the two-call shape.
    pub cooldown: Option<Cooldown>,
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TokenTransfer {
    pub token: Address,
    pub recipient: Address,
    pub amount_parameter: String,
}

pub fn measurement_tokens(action: &crate::instructions::Action) -> Vec<Address> {
    if let Ok(transfer) = decode_fixed(action) {
        return vec![transfer.wrapped_token];
    }
    if let Ok(transfer) = decode_erc20(action) {
        return vec![transfer.token];
    }
    if let Ok(deposit) = decode_hyperliquid_deposit(action) {
        return vec![deposit.token];
    }
    Vec::new()
}

/// The fixed native transfer a root commits, in either of its two exact shapes: the
/// two-call one (approve, unwrapAndSend) or the eight-call one that first refuses to run
/// within its minimum interval. Anything else is not a fixed native transfer.
pub fn decode_fixed(action: &crate::instructions::Action) -> Result<NativeTransfer, &'static str> {
    if action.instruction.commands.len() == 8 {
        return decode_fixed_cooldown(action);
    }
    decode_fixed_plain(action)
}

/// One plain CALL of the script: selector, flag byte 1, exactly `N` state-slot arguments
/// followed by the end marker and zero padding, and a return slot or none.
fn plain_call<const N: usize>(
    command: &[u8],
    signature: &str,
    returns: bool,
) -> Result<([usize; N], Option<usize>, Address), &'static str> {
    const UNEXPECTED: &str = "Unexpected selector, call type, argument layout or return slot";
    let selector = alloy::primitives::keccak256(signature);
    if command.len() != 32 || command[..4] != selector[..4] || command[4] != 1 {
        return Err(UNEXPECTED);
    }
    let mut args = [0usize; N];
    for (slot, byte) in args.iter_mut().zip(&command[5..5 + N]) {
        if *byte >= 128 {
            return Err(UNEXPECTED);
        }
        *slot = usize::from(*byte);
    }
    if command[5 + N] != 255 || command[6 + N..11].iter().any(|b| *b != 0) {
        return Err(UNEXPECTED);
    }
    let ret = match (returns, command[11]) {
        (false, 255) => None,
        (true, index) if index < 128 => Some(usize::from(index)),
        _ => return Err(UNEXPECTED),
    };
    Ok((args, ret, Address::from_slice(&command[12..])))
}

/// The eight plain CALLs of the rate-limited fixed native transfer, and nothing else:
/// 1. store.get(key) -> last
/// 2. timestamp.blockTimestamp() -> now
/// 3. math.add(last, interval) -> next
/// 4. math.gt(next, now) -> too_early
/// 5. revert.revertIfTrue(too_early)
/// 6. store.set(key, now)
/// 7. wrapped.approve(forwarder, amount)
/// 8. forwarder.unwrapAndSend(recipient, amount)
///
/// Key, interval, forwarder, amount and recipient are words the root commits. Each value
/// a later call reads must be the one the named earlier call returned: the slots are
/// followed call by call, so a slot written again holds the newer value only. The store
/// and the three helpers must be a set Orbit accepts (see [`cooldown_contracts`]).
fn decode_fixed_cooldown(
    action: &crate::instructions::Action,
) -> Result<NativeTransfer, &'static str> {
    use alloy::primitives::U128;
    #[derive(Clone, Copy, PartialEq, Eq)]
    enum Held {
        Last,
        Now,
        Next,
        TooEarly,
    }
    const WIRING: &str = "A call does not read the value the earlier call returned";
    let i = &action.instruction;
    if !action.params.is_empty()
        || !i.inputs_slots.is_empty()
        || i.commands.len() != 8
        || action.kind != crate::instructions::ActionKind::Harvest
        || i.instruction_type != transpiler::types::InstructionType::Harvest
        || i.is_debt
    {
        return Err("Not the static eight-call HARVEST instruction");
    }
    let c = &i.commands;
    let (get, get_ret, store) = plain_call::<1>(c[0].as_slice(), "get(bytes32)", true)?;
    let (_, now_ret, timestamp_helper) =
        plain_call::<0>(c[1].as_slice(), "blockTimestamp()", true)?;
    let (add, add_ret, math_helper) =
        plain_call::<2>(c[2].as_slice(), "add(uint256,uint256)", true)?;
    let (gt, gt_ret, gt_target) = plain_call::<2>(c[3].as_slice(), "gt(uint256,uint256)", true)?;
    let (revert, _, revert_helper) = plain_call::<1>(c[4].as_slice(), "revertIfTrue(bool)", false)?;
    let (set, _, set_target) = plain_call::<2>(c[5].as_slice(), "set(bytes32,bytes32)", false)?;
    let (approve, _, wrapped_token) =
        plain_call::<2>(c[6].as_slice(), "approve(address,uint256)", false)?;
    let (send, _, send_target) =
        plain_call::<2>(c[7].as_slice(), "unwrapAndSend(address,uint256)", false)?;

    // What each state slot holds as the script runs. A slot a call returned into no
    // longer holds a committed word.
    let mut held = [None::<Held>; 128];
    let committed = |held: &[Option<Held>; 128], index: usize| -> Result<&[u8], &'static str> {
        if held[index].is_some() {
            return Err("A committed argument is overwritten by a returned value");
        }
        if (i.bitmap & (U128::from(1u128 << 127) >> index)).is_zero() {
            return Err("A call argument is not committed by the root bitmap");
        }
        let word = i.state.get(index).ok_or("State index out of bounds")?;
        if word.len() != 32 {
            return Err("Expected a static ABI word");
        }
        Ok(word.as_ref())
    };
    let reads = |held: &[Option<Held>; 128], index: usize, want: Held| {
        if held[index] == Some(want) {
            Ok(())
        } else {
            Err(WIRING)
        }
    };
    let ret = |index: Option<usize>| index.ok_or(WIRING);

    let key = committed(&held, get[0])?;
    held[ret(get_ret)?] = Some(Held::Last);
    held[ret(now_ret)?] = Some(Held::Now);
    reads(&held, add[0], Held::Last)?;
    let interval = committed(&held, add[1])?;
    held[ret(add_ret)?] = Some(Held::Next);
    reads(&held, gt[0], Held::Next)?;
    reads(&held, gt[1], Held::Now)?;
    held[ret(gt_ret)?] = Some(Held::TooEarly);
    reads(&held, revert[0], Held::TooEarly)?;
    let set_key = committed(&held, set[0])?;
    reads(&held, set[1], Held::Now)?;
    let spender = committed(&held, approve[0])?;
    let approved = committed(&held, approve[1])?;
    let to = committed(&held, send[0])?;
    let sent = committed(&held, send[1])?;

    let address = |word: &[u8]| -> Result<Address, &'static str> {
        if word[..12] != [0; 12] {
            return Err("Address word has nonzero padding");
        }
        let a = Address::from_slice(&word[12..]);
        if a.is_zero() {
            return Err("Zero address");
        }
        Ok(a)
    };
    let forwarder = address(spender)?;
    let recipient = address(to)?;
    let amount = U256::from_be_slice(approved);
    if wrapped_token.is_zero()
        || forwarder != send_target
        || approved != sent
        || amount.is_zero()
        || recipient == forwarder
        || wrapped_token == forwarder
    {
        return Err("Wrapper, forwarder, recipient or fixed amount relationship is invalid");
    }
    let contracts = CooldownContracts {
        store,
        timestamp_helper,
        math_helper,
        revert_helper,
    };
    if set_target != store
        || gt_target != math_helper
        || !COOLDOWN_CONTRACTS.iter().any(|(_, c, _)| *c == contracts)
    {
        return Err("The store or a helper is not one Orbit accepts for a rate-limited top-up");
    }
    if [store, timestamp_helper, math_helper, revert_helper]
        .iter()
        .any(|a| *a == wrapped_token || *a == forwarder || *a == recipient)
    {
        return Err("Wrapper, forwarder, recipient or fixed amount relationship is invalid");
    }
    let interval = U256::from_be_slice(interval);
    if interval.is_zero() || interval > U256::from(COOLDOWN_MAX_INTERVAL) {
        return Err("The minimum interval must be above zero and at most 30 days");
    }
    let key = B256::from_slice(key);
    if key.as_slice() != set_key
        || ![
            COOLDOWN_KEY_OPERATOR,
            COOLDOWN_KEY_GUARDIAN,
            cooldown_key_for(recipient),
        ]
        .contains(&key)
    {
        return Err("The interval key is not the one for this recipient");
    }
    Ok(NativeTransfer {
        wrapped_token,
        forwarder,
        recipient,
        amount,
        cooldown: Some(Cooldown {
            contracts,
            key,
            interval: interval.to::<u64>(),
        }),
    })
}

fn decode_fixed_plain(
    action: &crate::instructions::Action,
) -> Result<NativeTransfer, &'static str> {
    use alloy::primitives::{U128, keccak256};
    let i = &action.instruction;
    if !action.params.is_empty()
        || !i.inputs_slots.is_empty()
        || i.commands.len() != 2
        || action.kind != crate::instructions::ActionKind::Harvest
        || i.instruction_type != transpiler::types::InstructionType::Harvest
        || i.is_debt
    {
        return Err("Not the static two-call HARVEST instruction");
    }
    let selectors = [
        keccak256("approve(address,uint256)"),
        keccak256("unwrapAndSend(address,uint256)"),
    ];
    let mut words = Vec::new();
    let mut targets = Vec::new();
    for (cmd, selector) in i.commands.iter().zip(selectors) {
        let c = cmd.as_slice();
        if c[..4] != selector[..4] || c[4] != 1 || c[7..12] != [255, 0, 0, 0, 255] {
            return Err("Unexpected selector, call type, argument layout or return slot");
        }
        targets.push(Address::from_slice(&c[12..]));
        for index in &c[5..7] {
            let index = usize::from(*index);
            if index >= 128 || (i.bitmap & (U128::from(1u128 << 127) >> index)).is_zero() {
                return Err("A call argument is not committed by the root bitmap");
            }
            let word = i.state.get(index).ok_or("State index out of bounds")?;
            if word.len() != 32 {
                return Err("Expected a static ABI word");
            }
            words.push(word.as_ref());
        }
    }
    let address = |word: &[u8]| -> Result<Address, &'static str> {
        if word[..12] != [0; 12] {
            return Err("Address word has nonzero padding");
        }
        let a = Address::from_slice(&word[12..]);
        if a.is_zero() {
            return Err("Zero address");
        }
        Ok(a)
    };
    let forwarder = address(words[0])?;
    let recipient = address(words[2])?;
    let amount = U256::from_be_slice(words[1]);
    if targets[0].is_zero()
        || forwarder != targets[1]
        || words[1] != words[3]
        || amount.is_zero()
        || recipient == forwarder
        || targets[0] == forwarder
    {
        return Err("Wrapper, forwarder, recipient or fixed amount relationship is invalid");
    }
    Ok(NativeTransfer {
        wrapped_token: targets[0],
        forwarder,
        recipient,
        amount,
        cooldown: None,
    })
}

pub fn decode_erc20(action: &crate::instructions::Action) -> Result<TokenTransfer, &'static str> {
    use alloy::primitives::{U128, keccak256};
    let i = &action.instruction;
    if i.commands.len() != 1
        || i.inputs_slots.len() != 1
        || action.params.len() != 1
        || i.is_debt
        || i.instruction_type != transpiler::types::InstructionType::Harvest
        || action.kind != crate::instructions::ActionKind::Harvest
    {
        return Err("Expected one HARVEST transfer call and one amount slot");
    }
    let c = i.commands[0].as_slice();
    let selector = keccak256("transfer(address,uint256)");
    if c[..4] != selector[..4] || c[4] != 1 || c[7..12] != [255, 0, 0, 0, 255] {
        return Err("Unexpected token transfer selector, call type or argument layout");
    }
    let recipient_index = usize::from(c[5]);
    let amount_index = usize::from(c[6]);
    if recipient_index >= 128
        || amount_index >= 128
        || recipient_index == amount_index
        || (i.bitmap & (U128::from(1u128 << 127) >> recipient_index)).is_zero()
        || !(i.bitmap & (U128::from(1u128 << 127) >> amount_index)).is_zero()
    {
        return Err("Recipient must be root-pinned and amount must be the separate runtime word");
    }
    let slot = &i.inputs_slots[0];
    let param = &action.params[0];
    if slot.index != amount_index
        || slot.r#type != transpiler::types::InputSlotType::Uint
        || slot.meta_type.is_some()
        || param.state_index != amount_index
        || param.name != slot.name
        || param.kind != "uint"
        || param.has_meta_type
    {
        return Err("The only input must be the uint256 amount argument");
    }
    let recipient = i
        .state
        .get(recipient_index)
        .ok_or("Recipient index out of bounds")?;
    let amount = i
        .state
        .get(amount_index)
        .ok_or("Amount index out of bounds")?;
    if recipient.len() != 32 || recipient[..12] != [0; 12] || amount.len() != 32 {
        return Err("Invalid static recipient or runtime amount ABI word");
    }
    let recipient = Address::from_slice(&recipient[12..]);
    let token = Address::from_slice(&c[12..]);
    if recipient.is_zero() || token.is_zero() {
        return Err("Zero token or recipient");
    }
    Ok(TokenTransfer {
        token,
        recipient,
        amount_parameter: slot.name.clone(),
    })
}

/// Reviewed Hyperliquid depositFor shape. Only the amount is writable; token,
/// deposit wallet, recipient and uint32 destination are committed by the root.
/// This provides a token to observe, never a policy classification or exemption.
pub fn decode_hyperliquid_deposit(
    action: &crate::instructions::Action,
) -> Result<TokenTransfer, &'static str> {
    use alloy::primitives::{U128, address, keccak256};
    let i = &action.instruction;
    if action.kind != crate::instructions::ActionKind::Harvest
        || i.instruction_type != transpiler::types::InstructionType::Harvest
        || i.is_debt
        || i.commands.len() != 2
        || i.inputs_slots.len() != 1
        || action.params.len() != 1
    {
        return Err("Expected the two-call HARVEST USDC deposit shape");
    }
    let a = i.commands[0].as_slice();
    let d = i.commands[1].as_slice();
    if a[..4] != keccak256("approve(address,uint256)")[..4]
        || a[4] != 1
        || a[7..12] != [255, 0, 0, 0, 255]
        || d[..4] != keccak256("depositFor(address,uint256,uint32)")[..4]
        || d[4] != 1
        || d[8..12] != [255, 0, 0, 255]
    {
        return Err("Unexpected deposit selector, flags, argument layout or result slot");
    }
    let token = Address::from_slice(&a[12..]);
    let wallet = Address::from_slice(&d[12..]);
    if token != address!("b88339cb7199b77e23db6e890353e22632ba630f")
        || wallet != address!("6b9e773128f453f5c2c60935ee2de2cbc5390a24")
        || a[6] != d[6]
    {
        return Err("Deposit token, wallet or shared amount binding differs");
    }
    let [spender, amount, recipient, destination] = [a[5], a[6], d[5], d[7]].map(usize::from);
    let indices = [spender, amount, recipient, destination];
    if indices.iter().any(|i| *i >= 128)
        || indices
            .iter()
            .copied()
            .collect::<std::collections::BTreeSet<_>>()
            .len()
            != 4
    {
        return Err("Deposit arguments must use four distinct static words");
    }
    let words: Vec<_> = indices
        .iter()
        .map(|index| i.state.get(*index).filter(|v| v.len() == 32))
        .collect();
    if words.iter().any(Option::is_none) {
        return Err("Missing static deposit word");
    }
    for index in [spender, recipient, destination] {
        if (i.bitmap & (U128::from(1u128 << 127) >> index)).is_zero() {
            return Err("Deposit argument is not root-pinned");
        }
    }
    if !(i.bitmap & (U128::from(1u128 << 127) >> amount)).is_zero() {
        return Err("Deposit amount must be the runtime slot");
    }
    let slot = &i.inputs_slots[0];
    let param = &action.params[0];
    if slot.index != amount
        || slot.r#type != transpiler::types::InputSlotType::Uint
        || slot.meta_type.is_some()
        || param.state_index != amount
        || param.name != slot.name
        || param.kind != "uint"
        || param.has_meta_type
    {
        return Err("Deposit amount input does not match its command binding");
    }
    let pinned_spender = words[0].unwrap();
    let pinned_recipient = words[2].unwrap();
    if pinned_spender.as_ref() != wallet.into_word().as_slice()
        || pinned_recipient[..12] != [0; 12]
        || U256::from_be_slice(words[3].unwrap()) != U256::ZERO
    {
        return Err("Invalid pinned spender, recipient or deposit destination");
    }
    let recipient = Address::from_slice(&pinned_recipient[12..]);
    if recipient.is_zero() {
        return Err("Zero deposit recipient");
    }
    Ok(TokenTransfer {
        token,
        recipient,
        amount_parameter: slot.name.clone(),
    })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AccountingRole {
    Holding,
    AllowancePermission,
}

/// Presentation/NAV membership only. This classification is never consulted by
/// execution policy. Unknown shapes remain holdings, including unknown zero values.
pub fn accounting_role<'a>(
    accounting: &crate::instructions::Action,
    actions: impl Iterator<Item = &'a crate::instructions::Action>,
) -> AccountingRole {
    use crate::instructions::ActionKind;
    use alloy::primitives::{U128, keccak256};
    let i = &accounting.instruction;
    let holding = AccountingRole::Holding;
    if accounting.kind != ActionKind::Accounting
        || i.is_debt
        || !i.position_tokens.is_empty()
        || !accounting.params.is_empty()
        || !i.inputs_slots.is_empty()
        || i.state.len() != 2
        || i.state[0].len() != 32
        || i.state[1].len() != 32
        || U256::from_be_slice(&i.state[0]) != U256::ZERO
        || U256::from_be_slice(&i.state[1]) != U256::MAX
    {
        return holding;
    }
    let mut token = None;
    let mut count = 0;
    for a in actions
        .filter(|a| a.kind == ActionKind::Management && a.instruction.position_id == i.position_id)
    {
        let m = &a.instruction;
        if m.is_debt
            || !m.position_tokens.is_empty()
            || m.commands.len() != 1
            || !m.inputs_slots.is_empty()
            || !a.params.is_empty()
        {
            return holding;
        }
        let c = m.commands[0].as_slice();
        if c[..4] != keccak256("approve(address,uint256)")[..4]
            || c[4] != 1
            || c[7..12] != [255, 0, 0, 0, 255]
        {
            return holding;
        }
        let target = Address::from_slice(&c[12..]);
        if target.is_zero() || token.is_some_and(|token| token != target) {
            return holding;
        }
        token = Some(target);
        for index in [c[5], c[6]].map(usize::from) {
            if index >= 128
                || (m.bitmap & (U128::from(1u128 << 127) >> index)).is_zero()
                || !m.state.get(index).is_some_and(|word| word.len() == 32)
            {
                return holding;
            }
        }
        let recipient = &m.state[usize::from(c[5])];
        if recipient[..12] != [0; 12] || Address::from_slice(&recipient[12..]).is_zero() {
            return holding;
        }
        count += 1;
    }
    if count == 0 {
        return holding;
    }
    // One no-argument decimals read whose return is ignored, or an empty
    // program, carries no asset valuation.
    if !i.commands.is_empty() {
        if i.commands.len() != 1 {
            return holding;
        }
        let c = i.commands[0].as_slice();
        if c[..4] != keccak256("decimals()")[..4]
            || c[4] != 1
            || c[5..12] != [255, 0, 0, 0, 0, 0, 255]
            || Some(Address::from_slice(&c[12..])) != token
        {
            return holding;
        }
    }
    AccountingRole::AllowancePermission
}

#[cfg(test)]
#[path = "operational_cooldown_tests.rs"]
mod cooldown_tests;
