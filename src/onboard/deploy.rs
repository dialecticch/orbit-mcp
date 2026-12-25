//! Address derivation for the two quick-setup deploy steps.
//! Pure prediction — no chain writes. Callers predict-then-check so resume
//! can ask the chain about a specific address rather than hunting.

use alloy::primitives::{Address, B256, keccak256};
use alloy::sol_types::{SolCall, SolValue};

/// Canonical `SafeProxyFactory` 1.4.1. Same address, same bytecode, on
/// Ethereum and Base.
pub const SAFE_PROXY_FACTORY: Address =
    alloy::primitives::address!("4e1DCf7AD4e460CfD30791CCC4F9c8a4f820ec67");

/// **`SafeL2` 1.4.1 — the pinned singleton, both chains.** See the module docs
/// for why this is not the per-chain convention.
pub const SAFE_L2_SINGLETON: Address =
    alloy::primitives::address!("29fcB43b46531BcA003ddC8FCB67FFE91900C762");

/// Canonical `CompatibilityFallbackHandler` 1.4.1. In the initializer, so it is
/// in the address.
pub const SAFE_FALLBACK_HANDLER: Address =
    alloy::primitives::address!("fd0732Dc9E303f09fCEf3a7388Ad10A83459Ec99");

/// Attributes Orbit-created modules: the ASCII bytes of `"dialectic-orbit"`,
/// left-aligned and right-padded with zeros to 32 bytes.
///
/// Passed as `createModuleFree`'s `referralKey`; the factory emits it verbatim in
/// `MakinaXModuleCreated` and it does not affect the module's address.
pub const ORBIT_REFERRAL_KEY: B256 =
    alloy::primitives::b256!("6469616c65637469632d6f726269740000000000000000000000000000000000");

/// The salt nonce of the agent-key-owned Safe (`quick_setup_initializer`).
///
/// Fixed so the same operator reaches the same Safe address on every chain.
/// Changing it changes every predicted address: a new value is a new generation
/// of Safes. Production uses it only via [`legacy_operator_safe`] and
/// [`SafeSeed::continues_earlier_release`].
pub const QUICK_SETUP_SALT_NONCE: u64 = 1;

/// The versioned salt for quick-setup MODULES, before the factory namespaces it.
///
/// Zero is safe here: `createModuleFree` has no `ZeroSalt` guard and namespaces
/// the salt as `keccak256(abi.encode(msg.sender, salt))`, so the effective salt
/// is non-zero and cannot collide with another sender's. Changing it is a new
/// generation of modules.
pub const QUICK_SETUP_MODULE_SALT: B256 = B256::ZERO;

alloy::sol! {
    /// `Safe.setup`, used only to ENCODE the initializer; must match the
    /// singleton's ABI exactly because the bytes are hashed into the address.
    #[allow(missing_docs)]
    function setup(
        address[] owners,
        uint256 threshold,
        address to,
        bytes data,
        address fallbackHandler,
        address paymentToken,
        uint256 payment,
        address paymentReceiver
    );
}

/// An agent-key-owned Safe's `setup(...)` calldata: the operator as sole owner
/// at threshold 1 (salt nonce [`QUICK_SETUP_SALT_NONCE`]).
///
/// Used in production only for an install that already has Safes created this
/// way and adds a network ([`SafeSeed::continues_earlier_release`]).
pub fn quick_setup_initializer(operator: Address) -> Vec<u8> {
    setupCall {
        owners: vec![operator],
        threshold: alloy::primitives::U256::from(1),
        to: Address::ZERO,
        data: Default::default(),
        fallbackHandler: SAFE_FALLBACK_HANDLER,
        paymentToken: Address::ZERO,
        payment: alloy::primitives::U256::ZERO,
        paymentReceiver: Address::ZERO,
    }
    .abi_encode()
    // The `…Call` encoding prepends the 4-byte selector, which the factory hashes.
}

/// Where an agent-key-owned quick-setup Safe sits: the same CREATE2 rule applied
/// to [`quick_setup_initializer`] and [`QUICK_SETUP_SALT_NONCE`], so it is one
/// address on every network.
pub fn legacy_operator_safe(proxy_creation_code: &[u8], operator: Address) -> Address {
    predict_safe_address(
        proxy_creation_code,
        SAFE_L2_SINGLETON,
        &quick_setup_initializer(operator),
        QUICK_SETUP_SALT_NONCE,
    )
}

/// Where `createProxyWithNonce(singleton, initializer, saltNonce)` will put the
/// Safe.
///
/// `proxy_creation_code` must be read from the factory (`proxyCreationCode`)
/// rather than hardcoded: it is the CREATE2 preimage, so a stale copy predicts
/// a plausible address for a contract that will never exist. It is identical on
/// both target chains today, which is a measurement rather than a rule.
pub fn predict_safe_address(
    proxy_creation_code: &[u8],
    singleton: Address,
    initializer: &[u8],
    salt_nonce: u64,
) -> Address {
    // salt = keccak256(keccak256(initializer) ++ uint256(saltNonce))
    let mut salt_preimage = Vec::with_capacity(64);
    salt_preimage.extend_from_slice(keccak256(initializer).as_slice());
    salt_preimage.extend_from_slice(
        alloy::primitives::U256::from(salt_nonce)
            .abi_encode()
            .as_slice(),
    );
    let salt: B256 = keccak256(&salt_preimage);

    // initcode = proxyCreationCode ++ abi.encode(singleton)
    let mut initcode = proxy_creation_code.to_vec();
    initcode.extend_from_slice(singleton.abi_encode().as_slice());

    SAFE_PROXY_FACTORY.create2(salt, keccak256(&initcode))
}

/// keccak256 of `SafeProxyFactory.proxyCreationCode()` for the pinned factory.
/// The prediction reads the code live; this hash is what the live read must
/// match before an address is shown for money to be sent to.
pub const PROXY_CREATION_CODE_HASH: B256 =
    alloy::primitives::b256!("1856e0ee08399d74e0ea0b03adca210aeade6f748969ac023cdcb4dd62dcaf5f");

/// The salt-nonce domain for Safes created owned by the owner's wallets.
const OWNER_SAFE_SALT_DOMAIN: &[u8] = b"orbit-quick-setup-v2";

/// What a quick-setup Safe is created FROM. The owner's wallets and threshold
/// are its owners from creation; the agent's key (`operator`) is never an owner,
/// it only seeds the salt so one Orbit's Safe has the same address on every
/// network and two Orbits sharing owner wallets never collide.
///
/// The single producer of the initializer, salt nonce and predicted address.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SafeSeed {
    pub owners: Vec<Address>,
    pub threshold: u64,
    pub operator: Address,
    /// The Safes this install already created, on any network. Decides
    /// [`Self::continues_earlier_release`].
    pub earlier_safes: Vec<Address>,
}

impl SafeSeed {
    /// The owners in their recorded order and the threshold, checked: at
    /// least one owner, no zero or repeated address, the agent's key not
    /// among them, and 1 ≤ threshold ≤ owners.
    pub fn new(owners: Vec<Address>, threshold: u64, operator: Address) -> Result<Self, String> {
        if owners.is_empty() {
            return Err("No owner wallets are recorded for this Safe.".into());
        }
        if owners.iter().any(|o| o.is_zero()) {
            return Err("An owner wallet is the zero address.".into());
        }
        let mut seen = std::collections::BTreeSet::new();
        if owners.iter().any(|o| !seen.insert(*o)) {
            return Err("An owner wallet is listed twice.".into());
        }
        if owners.contains(&operator) {
            return Err("The agent's own key can't be an owner of the Safe.".into());
        }
        if threshold == 0 || threshold > owners.len() as u64 {
            return Err(format!(
                "The approval threshold must be between 1 and {}.",
                owners.len()
            ));
        }
        Ok(Self {
            owners,
            threshold,
            operator,
            earlier_safes: Vec::new(),
        })
    }

    /// The same seed, knowing the Safes this install already created.
    pub fn with_earlier_safes(mut self, safes: impl IntoIterator<Item = Address>) -> Self {
        for safe in safes {
            if !safe.is_zero() && !self.earlier_safes.contains(&safe) {
                self.earlier_safes.push(safe);
            }
        }
        self
    }

    /// Whether this install's Safe was created owned by the agent's key and handed
    /// over, at [`legacy_operator_safe`]. A network it adds gets its Safe the same
    /// way so the address is the same everywhere; Orbit hands it to the owner's
    /// wallets right after creating it. A fresh install is never this.
    pub fn continues_earlier_release(&self, proxy_creation_code: &[u8]) -> bool {
        self.earlier_safes
            .contains(&legacy_operator_safe(proxy_creation_code, self.operator))
    }

    /// What the factory is called with: `(initializer, salt nonce)`.
    pub fn creation(&self, proxy_creation_code: &[u8]) -> (Vec<u8>, alloy::primitives::U256) {
        if self.continues_earlier_release(proxy_creation_code) {
            (
                quick_setup_initializer(self.operator),
                alloy::primitives::U256::from(QUICK_SETUP_SALT_NONCE),
            )
        } else {
            (self.initializer(), self.salt_nonce())
        }
    }

    /// Prices the creation call before the owner's wallets are recorded: one
    /// stand-in owner, threshold 1. Only used to estimate gas.
    pub fn fee_stand_in(operator: Address) -> Self {
        Self {
            // Never 0x…01: that is the Safe's own SENTINEL_OWNERS, which `setup`
            // refuses (GS203).
            owners: vec![Address::with_last_byte(2)],
            threshold: 1,
            operator,
            earlier_safes: Vec::new(),
        }
    }

    /// `Safe.setup(owners, threshold, 0x0, "", fallbackHandler, 0x0, 0, 0x0)`,
    /// selector included (the factory hashes it).
    pub fn initializer(&self) -> Vec<u8> {
        setupCall {
            owners: self.owners.clone(),
            threshold: alloy::primitives::U256::from(self.threshold),
            to: Address::ZERO,
            data: Default::default(),
            fallbackHandler: SAFE_FALLBACK_HANDLER,
            paymentToken: Address::ZERO,
            payment: alloy::primitives::U256::ZERO,
            paymentReceiver: Address::ZERO,
        }
        .abi_encode()
    }

    /// `uint256(keccak256("orbit-quick-setup-v2" ‖ operator))`.
    pub fn salt_nonce(&self) -> alloy::primitives::U256 {
        let mut preimage = OWNER_SAFE_SALT_DOMAIN.to_vec();
        preimage.extend_from_slice(self.operator.as_slice());
        alloy::primitives::U256::from_be_bytes(keccak256(&preimage).0)
    }

    /// Where the pinned factory puts this Safe, from its live creation code.
    pub fn predict(&self, proxy_creation_code: &[u8]) -> Address {
        let (initializer, salt_nonce) = self.creation(proxy_creation_code);
        predict_safe_address_u256(
            proxy_creation_code,
            SAFE_L2_SINGLETON,
            &initializer,
            salt_nonce,
        )
    }

    /// The same, refusing a factory whose live creation code isn't the
    /// pinned one: the address shown for money must be one this exact
    /// factory deploys to.
    pub fn predict_pinned(&self, proxy_creation_code: &[u8]) -> Result<Address, String> {
        if keccak256(proxy_creation_code) != PROXY_CREATION_CODE_HASH {
            return Err("The Safe factory on this network isn't the one Orbit checked.".into());
        }
        Ok(self.predict(proxy_creation_code))
    }
}

/// [`predict_safe_address`] with a full-width salt nonce.
pub fn predict_safe_address_u256(
    proxy_creation_code: &[u8],
    singleton: Address,
    initializer: &[u8],
    salt_nonce: alloy::primitives::U256,
) -> Address {
    let mut salt_preimage = Vec::with_capacity(64);
    salt_preimage.extend_from_slice(keccak256(initializer).as_slice());
    salt_preimage.extend_from_slice(salt_nonce.abi_encode().as_slice());
    let salt: B256 = keccak256(&salt_preimage);
    let mut initcode = proxy_creation_code.to_vec();
    initcode.extend_from_slice(singleton.abi_encode().as_slice());
    SAFE_PROXY_FACTORY.create2(salt, keccak256(&initcode))
}

/// The `Safe.execTransaction` signature blob for a **pre-validated** owner.
///
/// Encoding is `r = owner (left-padded), s = 0, v = 1`, which Safe accepts when
/// `msg.sender` is that owner — no ECDSA signature, nothing to sign off-chain.
///
/// # This is valid in exactly one window
///
/// It works only while **the operator is an owner, the threshold is 1, and the
/// operator is `msg.sender`**. All three stop holding at
/// `OWNERSHIP_TRANSFERRED`. Callers must assert the precondition rather than
/// the mechanism: reused afterwards this produces a well-formed blob that the
/// Safe rejects, which is a runtime revert rather than a compile error.
pub fn prevalidated_signature(owner: Address) -> Vec<u8> {
    let mut sig = Vec::with_capacity(65);
    sig.extend_from_slice(&[0u8; 12]); // left-pad the address into 32 bytes
    sig.extend_from_slice(owner.as_slice());
    sig.extend_from_slice(&[0u8; 32]); // s = 0
    sig.push(1); // v = 1 → "pre-validated, msg.sender is the owner"
    sig
}

/// Whether a pre-validated signature from `operator` can be used right now.
///
/// The precondition, expressed so a caller cannot assert the mechanism by
/// accident. `owners`/`threshold` are read from the Safe, and `sender` is who
/// will actually submit the transaction.
pub fn prevalidated_signature_is_valid(
    owners: &[Address],
    threshold: u64,
    operator: Address,
    sender: Address,
) -> Result<(), String> {
    if threshold != 1 {
        return Err(format!(
            "threshold is {threshold}, not 1 — a pre-validated signature satisfies exactly one \
             owner, so it cannot meet this Safe's threshold"
        ));
    }
    if !owners.contains(&operator) {
        return Err(format!(
            "{operator} is not an owner of this Safe — the pre-validated encoding names an owner \
             and the Safe checks it. Ownership has probably already been transferred"
        ));
    }
    if sender != operator {
        return Err(format!(
            "the transaction would be sent by {sender}, but the pre-validated signature names \
             {operator}; Safe requires msg.sender to BE that owner"
        ));
    }
    Ok(())
}

#[cfg(test)]
pub(crate) mod tests {
    /// The Safe an earlier release created for this operator is recognised at
    /// the address that release predicted.
    #[test]
    fn a_safe_created_before_owner_wallet_seeding_is_recognised() {
        let code = alloy::hex::decode(PROXY_CREATION_CODE_1_4_1).unwrap();
        let operator = Address::repeat_byte(7);
        assert_eq!(
            legacy_operator_safe(&code, operator),
            predict_safe_address(
                &code,
                SAFE_L2_SINGLETON,
                &quick_setup_initializer(operator),
                QUICK_SETUP_SALT_NONCE
            )
        );
        let owners = SafeSeed::new(vec![Address::repeat_byte(9)], 1, operator).unwrap();
        assert_ne!(legacy_operator_safe(&code, operator), owners.predict(&code));
    }

    /// The stand-in that prices a not-yet-recorded network's Safe creation is a
    /// valid owner: not the sentinel (0x…01), not zero, not the agent's key.
    #[test]
    fn the_fee_stand_in_is_an_owner_a_safe_accepts() {
        let operator = Address::repeat_byte(7);
        let seed = SafeSeed::fee_stand_in(operator);
        for owner in &seed.owners {
            assert_ne!(*owner, Address::with_last_byte(1), "the Safe's sentinel");
            assert!(!owner.is_zero());
            assert_ne!(*owner, operator);
        }
        assert_eq!(seed.threshold, 1);
    }

    use super::*;
    use alloy::primitives::address;

    const OPERATOR: Address = address!("00000000000000000000000000000000000000A1");
    const OTHER: Address = address!("00000000000000000000000000000000000000B2");

    #[test]
    fn the_referral_key_is_dialectic_orbit_padded_to_32_bytes() {
        assert_eq!(
            ORBIT_REFERRAL_KEY,
            B256::right_padding_from(b"dialectic-orbit")
        );
    }

    /// The fork-measured pair, pinned as a regression vector.
    ///
    /// If any input to the derivation drifts, this address moves.
    #[test]
    fn the_safe_derivation_reproduces_the_fork_measured_address() {
        // proxyCreationCode of SafeProxyFactory 1.4.1 (keccak 0x1856e0ee…af5f),
        // held as bytes so the derivation is testable offline.
        let creation_code = alloy::hex::decode(PROXY_CREATION_CODE_1_4_1).unwrap();
        let init = quick_setup_initializer(OPERATOR);
        let predicted = predict_safe_address(
            &creation_code,
            SAFE_L2_SINGLETON,
            &init,
            QUICK_SETUP_SALT_NONCE,
        );
        assert_eq!(
            predicted,
            address!("8839B0Ea4D7690e2999a2f9023ec7Cdf8406cB38"),
            "the Safe derivation no longer reproduces the address measured on a Base fork"
        );
    }

    /// A changed creation-code byte changes the address (the parameter is used).
    #[test]
    fn the_creation_code_is_part_of_the_preimage() {
        let mut code = alloy::hex::decode(PROXY_CREATION_CODE_1_4_1).unwrap();
        let init = quick_setup_initializer(OPERATOR);
        let a = predict_safe_address(&code, SAFE_L2_SINGLETON, &init, QUICK_SETUP_SALT_NONCE);
        code[10] ^= 0xff;
        let b = predict_safe_address(&code, SAFE_L2_SINGLETON, &init, QUICK_SETUP_SALT_NONCE);
        assert_ne!(
            a, b,
            "the creation code did not affect the predicted address"
        );
    }

    /// Each input moves the address; a derivation ignoring one gives a stable,
    /// plausible, wrong address.
    #[test]
    fn every_input_changes_the_predicted_safe() {
        let code = alloy::hex::decode(PROXY_CREATION_CODE_1_4_1).unwrap();
        let base = predict_safe_address(
            &code,
            SAFE_L2_SINGLETON,
            &quick_setup_initializer(OPERATOR),
            QUICK_SETUP_SALT_NONCE,
        );
        // different operator
        assert_ne!(
            base,
            predict_safe_address(
                &code,
                SAFE_L2_SINGLETON,
                &quick_setup_initializer(OTHER),
                QUICK_SETUP_SALT_NONCE
            ),
            "operator is not in the address"
        );
        // different singleton — the whole reason the pin matters
        assert_ne!(
            base,
            predict_safe_address(
                &code,
                address!("41675C099F32341bf84BFc5382aF534df5C7461a"),
                &quick_setup_initializer(OPERATOR),
                QUICK_SETUP_SALT_NONCE
            ),
            "singleton is not in the address — then the per-chain convention would be harmless, \
             and it is not"
        );
        // different salt nonce
        assert_ne!(
            base,
            predict_safe_address(
                &code,
                SAFE_L2_SINGLETON,
                &quick_setup_initializer(OPERATOR),
                QUICK_SETUP_SALT_NONCE + 1
            ),
            "salt nonce is not in the address"
        );
    }

    /// The initializer carries the 4-byte selector, which the factory hashes.
    #[test]
    fn the_initializer_is_selector_prefixed_setup_calldata() {
        let init = quick_setup_initializer(OPERATOR);
        assert_eq!(
            &init[..4],
            &alloy::hex!("b63e800d"),
            "initializer does not begin with the setup(...) selector"
        );
        assert!(
            init.len() > 4 + 32 * 8,
            "initializer is too short to carry eight setup arguments"
        );
    }

    /// The pre-validated blob's shape, byte for byte; Safe reads fixed offsets.
    #[test]
    fn the_prevalidated_signature_is_owner_then_zero_then_v_equals_one() {
        let sig = prevalidated_signature(OPERATOR);
        assert_eq!(sig.len(), 65, "a Safe signature word is 65 bytes");
        assert_eq!(
            &sig[..12],
            &[0u8; 12],
            "address must be left-padded to 32 bytes"
        );
        assert_eq!(
            &sig[12..32],
            OPERATOR.as_slice(),
            "r must be the owner address"
        );
        assert_eq!(&sig[32..64], &[0u8; 32], "s must be zero");
        assert_eq!(sig[64], 1, "v must be 1 for the pre-validated form");
    }

    /// Each clause of the precondition is tested separately.
    #[test]
    fn the_prevalidated_precondition_names_which_clause_failed() {
        // The valid window: sole owner, threshold 1, sender is the operator.
        assert!(prevalidated_signature_is_valid(&[OPERATOR], 1, OPERATOR, OPERATOR).is_ok());

        let e =
            prevalidated_signature_is_valid(&[OPERATOR, OTHER], 2, OPERATOR, OPERATOR).unwrap_err();
        assert!(e.contains("threshold is 2"), "{e}");

        let e = prevalidated_signature_is_valid(&[OTHER], 1, OPERATOR, OPERATOR).unwrap_err();
        assert!(e.contains("not an owner"), "{e}");

        let e = prevalidated_signature_is_valid(&[OPERATOR], 1, OPERATOR, OTHER).unwrap_err();
        assert!(e.contains("msg.sender"), "{e}");
    }

    /// After ownership transfer the operator is not an owner and the threshold is
    /// the user's, so the precondition must refuse before it becomes an on-chain
    /// revert.
    #[test]
    fn a_prevalidated_signature_is_refused_after_ownership_transfers() {
        let signers = [OTHER, address!("00000000000000000000000000000000000000C3")];
        let err = prevalidated_signature_is_valid(&signers, 2, OPERATOR, OPERATOR)
            .expect_err("the pre-validated encoding must not survive ownership transfer");
        assert!(
            err.contains("threshold is 2"),
            "the refusal must name what changed: {err}"
        );
        // And with a threshold-1 handover, it still fails on ownership.
        let err = prevalidated_signature_is_valid(&[OTHER], 1, OPERATOR, OPERATOR)
            .expect_err("operator is no longer an owner");
        assert!(err.contains("not an owner"), "{err}");
    }

    /// The module half of the fork measurement, reusing the module predictor.
    ///
    /// The sender is the SAFE, not the operator; swapping them gives a different,
    /// plausible, wrong address.
    #[test]
    fn the_module_derivation_reproduces_the_fork_measured_address() {
        use crate::chain::module_factory::{free_deployment_salt, predict_module_address};

        let safe = address!("8839B0Ea4D7690e2999a2f9023ec7Cdf8406cB38");
        let impl_at_measurement = address!("6c70b126aEd600254E0E23e44D59F0209A88216F");
        let salt = alloy::primitives::b256!(
            "0000000000000000000000000000000000000000000000000000000000000001"
        );
        let predicted = predict_module_address(
            impl_at_measurement,
            free_deployment_salt(safe, salt),
            crate::chain::module_factory::BASE_MODULE_FACTORY,
        );
        assert_eq!(
            predicted,
            address!("AA88e566532E7f68De49869fba3CB3EEaE1e2671"),
            "the module derivation no longer reproduces the fork-measured address"
        );

        // The sender axis: keyed to the safe, never to the operator's hot key.
        let if_operator_had_sent = predict_module_address(
            impl_at_measurement,
            free_deployment_salt(OPERATOR, salt),
            crate::chain::module_factory::BASE_MODULE_FACTORY,
        );
        assert_ne!(
            predicted, if_operator_had_sent,
            "module address is not sender-keyed — then routing through the safe would buy nothing"
        );
    }

    /// `proxyCreationCode` of SafeProxyFactory 1.4.1, byte-identical on Ethereum
    /// and Base (keccak `0x1856e0ee08399d74e0ea0b03adca210aeade6f748969ac023cdcb4dd62dcaf5f`).
    pub(crate) const PROXY_CREATION_CODE_1_4_1: &str = "608060405234801561001057600080fd5b506040516101e63803806101e68339818101604052602081101561003357600080fd5b8101908080519060200190929190505050600073ffffffffffffffffffffffffffffffffffffffff168173ffffffffffffffffffffffffffffffffffffffff1614156100ca576040517f08c379a00000000000000000000000000000000000000000000000000000000081526004018080602001828103825260228152602001806101c46022913960400191505060405180910390fd5b806000806101000a81548173ffffffffffffffffffffffffffffffffffffffff021916908373ffffffffffffffffffffffffffffffffffffffff1602179055505060ab806101196000396000f3fe608060405273ffffffffffffffffffffffffffffffffffffffff600054167fa619486e0000000000000000000000000000000000000000000000000000000060003514156050578060005260206000f35b3660008037600080366000845af43d6000803e60008114156070573d6000fd5b3d6000f3fea264697066735822122003d1488ee65e08fa41e58e888a9865554c535f2c77126a82cb4c0f917f31441364736f6c63430007060033496e76616c69642073696e676c65746f6e20616464726573732070726f7669646564";
}

#[cfg(test)]
mod the_pins_still_match_the_chain {
    use super::*;
    use alloy::providers::{Provider as _, ProviderBuilder};

    async fn provider(url: &str) -> crate::chain::provider::RootProvider {
        ProviderBuilder::new()
            .connect_http(url.parse().expect("url"))
            .erased()
    }

    alloy::sol! {
        #[sol(rpc)]
        #[allow(missing_docs)]
        interface ISafeProxyFactory {
            function proxyCreationCode() external pure returns (bytes);
        }
    }

    /// Every pinned constant re-read from both target chains; `--ignored` (live).
    ///
    /// Guards against a stale creation-code copy and re-asserts identical code at
    /// identical addresses on Ethereum and Base.
    #[tokio::test]
    #[ignore = "live chain read"]
    async fn pinned_safe_contracts_are_identical_on_ethereum_and_base() {
        let eth = provider("https://ethereum-rpc.publicnode.com").await;
        let base = provider("https://base.gateway.tenderly.co").await;

        for (label, addr) in [
            ("SafeProxyFactory 1.4.1", SAFE_PROXY_FACTORY),
            ("SafeL2 1.4.1 (pinned singleton)", SAFE_L2_SINGLETON),
            ("CompatibilityFallbackHandler 1.4.1", SAFE_FALLBACK_HANDLER),
        ] {
            let e = eth.get_code_at(addr).await.expect("eth code");
            let b = base.get_code_at(addr).await.expect("base code");
            assert!(!e.is_empty(), "{label} is not deployed on ethereum");
            assert!(!b.is_empty(), "{label} is not deployed on base");
            assert_eq!(
                e, b,
                "{label} has DIFFERENT bytecode on ethereum and base — the single-rule \
                 derivation and the cross-chain address promise both rest on it being the same"
            );
        }

        // The CREATE2 preimage itself.
        let live = ISafeProxyFactory::new(SAFE_PROXY_FACTORY, &base)
            .proxyCreationCode()
            .call()
            .await
            .expect("proxyCreationCode");
        let pinned = alloy::hex::decode(tests::PROXY_CREATION_CODE_1_4_1).expect("pinned hex");
        assert_eq!(
            live.to_vec(),
            pinned,
            "the pinned proxyCreationCode no longer matches the factory. Every Safe address this \
             flow has predicted was derived from the pinned copy, so this is a generation change, \
             not a patch"
        );

        let live_eth = ISafeProxyFactory::new(SAFE_PROXY_FACTORY, &eth)
            .proxyCreationCode()
            .call()
            .await
            .expect("proxyCreationCode on ethereum");
        assert_eq!(
            live_eth.to_vec(),
            pinned,
            "proxyCreationCode differs on ethereum — one derivation rule cannot serve both chains"
        );
    }
}

#[cfg(test)]
#[path = "deploy_seed_tests.rs"]
mod seed_tests;
