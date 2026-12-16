use super::*;
use crate::settings::Settings;

fn addr(n: u8) -> Address {
    Address::repeat_byte(n)
}

fn settings(state: &Path, safes: &str) -> Settings {
    let mut s: Settings = toml::from_str(safes).unwrap();
    s.state_dir = Some(state.to_path_buf());
    s
}

fn keystore(dir: &Path, role: &str, address: Address) {
    std::fs::create_dir_all(dir.join("keystore")).unwrap();
    std::fs::write(
        dir.join("keystore").join(format!("{role}.json")),
        serde_json::json!({"address": hex::encode(address.as_slice()), "crypto": {}}).to_string(),
    )
    .unwrap();
}

fn proposer(dir: &Path, chain_id: u64, safe: Address, address: Address) {
    std::fs::create_dir_all(dir.join("proposer-keys")).unwrap();
    std::fs::write(
        dir.join("proposer-keys")
            .join(format!("{chain_id}-{}.json", hex::encode(safe.as_slice()))),
        serde_json::json!({"schema_version": 1, "chain_id": chain_id, "safe": safe,
            "address": address, "private_key": "never-read"})
        .to_string(),
    )
    .unwrap();
}

#[test]
fn operator_guardian_and_every_proposal_key_are_held_on_every_network() {
    let dir = tempfile::tempdir().unwrap();
    keystore(dir.path(), "operator", addr(0x11));
    keystore(dir.path(), "guardian", addr(0x12));
    proposer(dir.path(), 8453, addr(0x01), addr(0x13));
    proposer(dir.path(), 999, addr(0x02), addr(0x14));
    let s = settings(
        dir.path(),
        &format!(
            "[safes.a]\nchain = \"base\"\nsafe = \"{}\"\nmodule = \"{}\"\nguardian_address = \"{}\"\noperator_address = \"{}\"\n",
            addr(0x01),
            addr(0x03),
            addr(0x15),
            addr(0x16)
        ),
    );
    let held = HeldAddresses::collect(&s, Some(addr(0x17))).unwrap();
    // Keys on this computer: operator and guardian keystores, both proposal
    // keys, the live signer.
    for n in [0x11, 0x12, 0x13, 0x14, 0x17] {
        assert!(held.contains(addr(n)), "{n:#x} must be held");
        let refused = held.refuse(addr(n)).unwrap_err().to_string();
        assert!(refused.contains(REFUSED), "{refused}");
    }
    // A declared guardian or operator may be held elsewhere: refused as a role,
    // never claimed as a wallet on this computer.
    for n in [0x15, 0x16] {
        let refused = held.refuse(addr(n)).unwrap_err().to_string();
        assert!(refused.contains(REFUSED_ROLE), "{refused}");
    }
    assert!(held.refuse(addr(0x40)).is_ok());
    assert!(!held.contains(Address::ZERO));
}

/// Every Safe's Hyperliquid key, a replaced one included, is Orbit's own wallet; one that can't be
/// read refuses.
#[cfg(feature = "write")]
#[test]
fn every_safes_hyperliquid_key_is_held() {
    let dir = tempfile::tempdir().unwrap();
    let cfg = dir.path().join("config.toml");
    std::fs::write(&cfg, "").unwrap();
    let one = crate::hl_key::ensure(dir.path(), addr(0x01), &cfg).unwrap();
    let two = crate::hl_key::ensure(dir.path(), addr(0x02), &cfg).unwrap();
    let s = settings(dir.path(), "");
    let held = HeldAddresses::collect(&s, None).unwrap();
    for key in [one, two] {
        assert!(held.refuse(key).unwrap_err().to_string().contains(REFUSED));
    }
    let replaced = dir
        .path()
        .join("keystore/hyperliquid")
        .join(format!("{:#x}", addr(0x01)))
        .join("2");
    std::fs::create_dir_all(&replaced).unwrap();
    std::fs::write(replaced.join("hyperliquid.json"), "{}").unwrap();
    assert!(HeldAddresses::collect(&s, None).is_err());
}

#[test]
fn gas_top_up_roles_may_be_allowed_explicitly() {
    let held = HeldAddresses::from_addresses([addr(1), addr(2), addr(3)]);
    assert!(held.refuse_except(addr(1), &[addr(1), addr(2)]).is_ok());
    assert!(held.refuse_except(addr(2), &[addr(1), addr(2)]).is_ok());
    assert!(held.refuse_except(addr(3), &[addr(1), addr(2)]).is_err());
}

#[test]
fn an_unreadable_wallet_file_refuses_instead_of_passing() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(dir.path().join("keystore")).unwrap();
    std::fs::write(dir.path().join("keystore").join("guardian.json"), "{}").unwrap();
    let s = settings(dir.path(), "");
    let e = HeldAddresses::collect(&s, None).unwrap_err().to_string();
    assert!(e.contains("Nothing was saved"), "{e}");

    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(dir.path().join("proposer-keys")).unwrap();
    std::fs::write(
        dir.path().join("proposer-keys").join("8453-00.json"),
        "{\"private_key\":\"secret-value\"}",
    )
    .unwrap();
    let e = HeldAddresses::collect(&settings(dir.path(), ""), None)
        .unwrap_err()
        .to_string();
    assert!(
        !e.contains("secret-value"),
        "file contents never reach a message"
    );
    assert_eq!(e, Error::InvalidParams(UNREADABLE.into()).to_string());
}

#[test]
fn no_wallet_files_is_an_empty_list_not_an_error() {
    let dir = tempfile::tempdir().unwrap();
    let held = HeldAddresses::collect(&settings(dir.path(), ""), None).unwrap();
    assert_eq!(held, HeldAddresses::default());
}

/// Token Transfers refuses Orbit's own wallets when the destinations are
/// checked for saving and again when they are composed.
#[test]
fn token_transfers_refuse_held_recipients_at_save_and_compose() {
    use crate::erc20_allowlist as erc20;
    let held = HeldAddresses::from_addresses([addr(0x21)]);
    let entry = |n: u8| erc20::Erc20AllowlistEntry {
        token_address: addr(0x01).to_checksum(None),
        recipient: addr(n).to_checksum(None),
    };
    assert!(erc20::refuse_held(&[entry(0x22)], &held).is_ok());
    let refused = erc20::refuse_held(&[entry(0x22), entry(0x21)], &held).unwrap_err();
    assert!(refused.to_string().contains(REFUSED), "{refused}");

    // A draft saved before the rule existed is refused at compose.
    let dir = tempfile::tempdir().unwrap();
    let draft = erc20::save(dir.path(), "base", vec![entry(0x21)]).unwrap();
    let composed = erc20::compose_positions(
        &draft,
        "base",
        "safe",
        addr(0x03),
        addr(0x04),
        "unused",
        &held,
    )
    .unwrap_err();
    assert!(composed.to_string().contains(REFUSED), "{composed}");
}

/// Gas Top Up's own operator and guardian rows stay allowed; any other row
/// paying one of Orbit's wallets is refused.
#[test]
fn gas_top_up_custom_rows_refuse_held_but_keep_the_two_roles() {
    use crate::gas_top_up::{GasRecipient, refuse_held_recipients};
    let (operator, guardian, proposal) = (addr(0x31), addr(0x32), addr(0x33));
    let held = HeldAddresses::from_addresses([operator, guardian, proposal]);
    let row = |a: Address| GasRecipient {
        recipient: a.to_checksum(None),
        amount: "0.001".into(),
    };
    let roles = [operator, guardian];
    assert!(refuse_held_recipients(None, &held, &roles).is_ok());
    assert!(
        refuse_held_recipients(
            Some(&[row(operator), row(guardian), row(addr(0x34))]),
            &held,
            &roles
        )
        .is_ok()
    );
    let refused =
        refuse_held_recipients(Some(&[row(operator), row(proposal)]), &held, &roles).unwrap_err();
    assert!(refused.to_string().contains(REFUSED), "{refused}");
    // Another Safe's guardian is not this Safe's role row.
    assert!(refuse_held_recipients(Some(&[row(guardian)]), &held, &[operator]).is_err());
}

/// A batch that allows a bridge recipient never allows one of Orbit's own
/// wallets; other calls and other contracts are not judged.
#[test]
fn bridge_recipient_calls_refuse_held_wallets() {
    let module = addr(0x09);
    let held = HeldAddresses::from_addresses([addr(0x41)]);
    let add = |to: Address, recipient: &str| crate::owner_tx::OwnerCall {
        to,
        sig: "addRecipient(uint256,address)".into(),
        args: vec!["8453".into(), recipient.into()],
        summary: String::new(),
    };
    let own = addr(0x41).to_checksum(None);
    let other = addr(0x42).to_checksum(None);
    assert!(refuse_bridge_calls(&held, &[add(module, &other)], module).is_ok());
    let refused =
        refuse_bridge_calls(&held, &[add(module, &other), add(module, &own)], module).unwrap_err();
    assert!(refused.to_string().contains(REFUSED), "{refused}");
    // Not this module's allow-list: not this rule's business.
    assert!(refuse_bridge_calls(&held, &[add(addr(0x01), &own)], module).is_ok());
    // An unparsable recipient refuses rather than passing.
    assert!(refuse_bridge_calls(&held, &[add(module, "not-an-address")], module).is_err());
}

/// A watchdog guardian keystore at a custom path is one of Orbit's own
/// wallets too; an unreadable watchdog configuration refuses.
#[test]
fn a_custom_watchdog_guardian_keystore_is_held() {
    let dir = tempfile::tempdir().unwrap();
    let custom = dir.path().join("elsewhere");
    std::fs::create_dir_all(&custom).unwrap();
    std::fs::write(
        custom.join("g.json"),
        serde_json::json!({"address": hex::encode(addr(0x61).as_slice())}).to_string(),
    )
    .unwrap();
    let wd = crate::watchdog_runtime::directory(dir.path());
    std::fs::create_dir_all(&wd).unwrap();
    std::fs::write(
        wd.join("watchdog.toml"),
        format!(
            "[guardian]\ntype = \"keystore\"\npath = \"{}\"\n",
            custom.join("g.json").display()
        ),
    )
    .unwrap();
    let held = HeldAddresses::collect(&settings(dir.path(), ""), None).unwrap();
    assert!(
        held.refuse(addr(0x61))
            .unwrap_err()
            .to_string()
            .contains(REFUSED)
    );
    std::fs::write(wd.join("watchdog.toml"), "not toml [").unwrap();
    assert!(HeldAddresses::collect(&settings(dir.path(), ""), None).is_err());
}
