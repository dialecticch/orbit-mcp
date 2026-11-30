//! Traced repro of `Only one return value permitted (static)`.
//!
//! Diagnosis only: this test produces raw bytes and asserts no fix. It transpiles the
//! `dialectic/borrow` morpho-market-debt position against the pinned integrations ref and prints
//! every command word Orbit assembles, decoded field by field.
//!
//! The package declares chain 1, not 8453: `dialectic/borrow` v0.6.1 carries only a chain-1 section
//! with mainnet token addresses, so the repro is a mainnet fork.
//!
//! Requires the integrations checkout staged at the pinned ref:
//!   ORBIT_INTEGRATIONS_DIR=<path to makina-integrations@ff451e86> \
//!   cargo test --test morpho_borrow_trace --features write -- --ignored --nocapture

use std::collections::BTreeMap;

use orbit_mcp::compose::{CaliberDoc, CaliberPosition};

/// The morpho-market-debt position from `dialectic/borrow` v0.6.1, chain 1 —
/// WBTC/USDC, groupId 0. Values copied verbatim from the signed manifest.
fn debt_position() -> CaliberPosition {
    let mut vars = BTreeMap::new();
    vars.insert("label".into(), "WBTC/USDC (0x3a85...ee49)".into());
    vars.insert(
        "loan_token".into(),
        "0xa0b86991c6218b36c1d19d4a2e9eb0ce3606eb48".into(),
    );
    vars.insert(
        "market_id".into(),
        "0x3a85e619751152991742810df6ec69ce473daef99e28a64ab2340d7b7ccfee49".into(),
    );
    CaliberPosition {
        position_id: "174766438193409983501201886336714776584".into(),
        group_id: "0".into(),
        description: "WBTC/USDC (0x3a85...ee49)".into(),
        instruction_key: "morpho-market-debt".into(),
        vars,
        position_tokens: vec![],
        tags: vec![],
        source: "package:dialectic/borrow".into(),
        also_from: Vec::new(),
    }
}

/// The paired collateral leg, same market: the command may live in the group's accounting chain
/// rather than in `borrow` itself, and a group is transpiled together.
fn collateral_position() -> CaliberPosition {
    let mut vars = BTreeMap::new();
    vars.insert("label".into(), "WBTC/USDC (0x3a85...ee49)".into());
    vars.insert(
        "collateral_token".into(),
        "0x2260fac5e5542a773aa44fbcfedf7c193bc2c599".into(),
    );
    vars.insert(
        "market_id".into(),
        "0x3a85e619751152991742810df6ec69ce473daef99e28a64ab2340d7b7ccfee49".into(),
    );
    CaliberPosition {
        position_id: "171525091715730492381236890549564382999".into(),
        group_id: "0".into(),
        description: "WBTC/USDC collateral (0x3a85...ee49)".into(),
        instruction_key: "morpho-market-collateral".into(),
        vars,
        position_tokens: vec![],
        tags: vec![],
        source: "package:dialectic/borrow".into(),
        also_from: Vec::new(),
    }
}

/// Decode one weiroll command word into its constituent fields.
///
/// Layout (enso dialect, 32 bytes): `selector[0..4] · flags[4] ·
/// inputs[5..11] · output[11] · target[12..32]`.
fn decode_command(w: &[u8; 32]) -> String {
    let selector = format!("0x{:02x}{:02x}{:02x}{:02x}", w[0], w[1], w[2], w[3]);
    let flags = w[4];
    let calltype = match flags & 0x03 {
        0x00 => "DELEGATECALL",
        0x01 => "CALL",
        0x02 => "STATICCALL",
        0x03 => "CALL_WITH_VALUE",
        _ => unreachable!(),
    };
    let inputs: Vec<String> = w[5..11].iter().map(|b| format!("{b:#04x}")).collect();
    let target = alloy::primitives::Address::from_slice(&w[12..32]);
    format!(
        "sel {selector} flags {flags:#04x} [{calltype}{}{}] in [{}] out {:#04x} target {}",
        if flags & 0x80 != 0 {
            "|TUPLE_RETURN"
        } else {
            ""
        },
        if flags & 0x40 != 0 { "|EXTENDED" } else { "" },
        inputs.join(" "),
        w[11],
        target.to_checksum(None),
    )
}

#[tokio::test]
#[ignore = "requires a staged makina-integrations checkout at the pinned ref"]
async fn dump_morpho_market_debt_command_words() {
    let integrations = std::env::var("ORBIT_INTEGRATIONS_DIR")
        .expect("set ORBIT_INTEGRATIONS_DIR to a makina-integrations checkout at ff451e86");

    let doc = CaliberDoc {
        package_config: Default::default(),
        chain_id: 1,
        // The live mainnet Safe, so `caliber_address` and every per-chain
        // helper resolve exactly as they do in production.
        caliber_address: "0xe599729C2EF323B5758211ee4908CF384Eb18E44".into(),
        positions: vec![collateral_position(), debt_position()],
    };
    let yaml = orbit_mcp::compose::render_caliber_yaml(
        &doc,
        &integrations,
        &orbit_mcp::compose::SubscriberIdentity::default(),
    )
    .expect("render caliber.yaml");
    println!("───── caliber.yaml (rendered by Orbit) ─────\n{yaml}");

    let work = tempfile::tempdir().expect("workdir");
    let transpiled =
        orbit_mcp::compose::transpile::transpile(&integrations, &yaml, work.path()).await;
    let (lib, rootfile) = match transpiled {
        Ok(v) => v,
        Err(e) => {
            // A transpile failure is itself the datum — print it verbatim
            // rather than wrapping it in a conclusion.
            panic!("transpile FAILED (raw): {e}");
        }
    };
    println!("\n───── rootfile: {} ─────", rootfile.display());
    println!("root = {:?}\n", lib.root());

    for action in lib.iter() {
        println!(
            "═══ {} [{:?}] positionId {} groupId {}",
            action.qualified_name,
            action.kind,
            action.instruction.position_id,
            action.instruction.group_id
        );
        println!(
            "    affected_tokens {:?}  position_tokens {:?}  stateBitmap {:#x}",
            action.instruction.affected_tokens,
            action.instruction.position_tokens,
            action.instruction.bitmap
        );
        for (i, cmd) in action.instruction.commands.iter().enumerate() {
            let w: [u8; 32] = cmd.0;
            println!("    cmd[{i:>2}] {cmd:?}");
            println!("            {}", decode_command(&w));
        }
        println!("    state[] ({} slots):", action.instruction.state.len());
        for (i, s) in action.instruction.state.iter().enumerate() {
            println!(
                "      [{i:>2}] len {:>3}  0x{}",
                s.len(),
                alloy::hex::encode(s)
            );
        }
        println!();
    }
}
