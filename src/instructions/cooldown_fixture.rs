//! Test-only: the rate-limited Gas Top Up leaf, compiled by the pinned transpiler from the
//! templates in `tests/fixtures/gas-top-up-cooldown` (see SOURCE.md there). No leaf here is built by hand.
use alloy::primitives::Address;

pub const FIXTURE_DIR: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/tests/fixtures/gas-top-up-cooldown"
);
pub const OPERATOR: Address = Address::repeat_byte(0x11);
// Not 0x22…22: on HyperEVM that is HyperCore's deposit address.
pub const GUARDIAN: Address = Address::repeat_byte(0x2a);
pub const SAFE: Address = Address::repeat_byte(0x5a);
pub const INTERVAL: u64 = 28_800;

/// The two role prototypes a Gas Top Up package carries for `chain_id`, new shape.
pub fn prototypes(chain_id: u64) -> Vec<crate::compose::CaliberPosition> {
    let pinned = super::operational::cooldown_contracts(chain_id).expect("pinned chain");
    let (wrapped, forwarder) = match chain_id {
        1 => (
            "0xc02aaa39b223fe8d0a0e5c4f27ead9083c756cc2",
            "0xd87f4e983c81d89a6c018fbf66302b3c1b83e6da",
        ),
        999 => (
            "0x5555555555555555555555555555555555555555",
            "0xc866a10812358e4a06f5e41c616930c4ce1db7c1",
        ),
        _ => (
            "0x4200000000000000000000000000000000000006",
            "0x99a4a565979d6528ab31c9708e2aba92a69107cf",
        ),
    };
    [
        ("1101", "operator", "500000000000000"),
        ("1102", "guardian", "250000000000000"),
    ]
    .into_iter()
    .map(|(id, role, amount)| {
        let key = match role {
            "operator" => super::operational::COOLDOWN_KEY_OPERATOR,
            _ => super::operational::COOLDOWN_KEY_GUARDIAN,
        };
        let vars = [
            ("label", format!("Gas Top Up — {role}")),
            ("to", format!("${{config.{role}_address}}")),
            ("amount", amount.to_string()),
            ("wrapped_native_address", wrapped.to_string()),
            ("unwrap_forwarder", forwarder.to_string()),
            ("kv_store_address", format!("{:#x}", pinned.store)),
            (
                "context_helper_address",
                format!("{:#x}", pinned.timestamp_helper),
            ),
            ("math_helper_address", format!("{:#x}", pinned.math_helper)),
            (
                "boolean_helper_address",
                format!("{:#x}", pinned.revert_helper),
            ),
            ("cooldown_key", format!("{key:#x}")),
            ("min_interval", INTERVAL.to_string()),
        ];
        crate::compose::CaliberPosition {
            position_id: id.into(),
            group_id: "0".into(),
            description: format!("Gas Top Up — {role}"),
            instruction_key: "gas-top-up".into(),
            vars: vars.into_iter().map(|(k, v)| (k.to_string(), v)).collect(),
            position_tokens: vec![],
            tags: vec![],
            source: "package:dialectic/gas-top-up".into(),
            also_from: vec![],
        }
    })
    .collect()
}

/// Compile `positions` for `SAFE` with `OPERATOR` and `GUARDIAN` as the install's keys.
pub async fn compile(
    chain_id: u64,
    positions: Vec<crate::compose::CaliberPosition>,
) -> crate::Result<crate::instructions::InstructionLibrary> {
    compile_for(chain_id, positions, SAFE, OPERATOR, GUARDIAN).await
}

pub async fn compile_for(
    chain_id: u64,
    positions: Vec<crate::compose::CaliberPosition>,
    safe: Address,
    operator: Address,
    guardian: Address,
) -> crate::Result<crate::instructions::InstructionLibrary> {
    let doc = crate::compose::CaliberDoc {
        chain_id,
        caliber_address: format!("{safe:?}"),
        positions,
        package_config: Default::default(),
    };
    let identity = crate::compose::SubscriberIdentity {
        operator_address: Some(format!("{operator:?}")),
        guardian_address: Some(format!("{guardian:?}")),
        hyperliquid_signer_address: None,
    };
    let yaml = crate::compose::render_caliber_yaml(&doc, FIXTURE_DIR, &identity)?;
    let work = tempfile::tempdir().expect("tempdir");
    Ok(
        crate::compose::transpile::transpile(FIXTURE_DIR, &yaml, work.path())
            .await?
            .0,
    )
}

/// The same, for tests that are not async.
pub fn compile_blocking(
    chain_id: u64,
    positions: Vec<crate::compose::CaliberPosition>,
) -> crate::instructions::InstructionLibrary {
    std::thread::spawn(move || {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("runtime")
            .block_on(compile(chain_id, positions))
            .expect("the templates compile")
    })
    .join()
    .expect("compile thread")
}

/// One compiled leaf paying `recipient` (operator, guardian, or anyone else) on Base.
pub fn leaf_to(recipient: Address) -> crate::instructions::Action {
    let mut positions = prototypes(8453);
    let mut p = if recipient == GUARDIAN {
        positions.remove(1)
    } else {
        positions.remove(0)
    };
    if recipient != OPERATOR && recipient != GUARDIAN {
        p.vars.insert("to".into(), recipient.to_checksum(None));
        p.vars.insert(
            "cooldown_key".into(),
            format!("{:#x}", super::operational::cooldown_key_for(recipient)),
        );
    }
    let lib = compile_blocking(8453, vec![p]);
    lib.iter().next().expect("one leaf").clone()
}
