use super::state;

fn keystore_signer(dir: &std::path::Path, pass: Option<&str>) -> crate::settings::SignerConfig {
    serde_json::from_value(serde_json::json!({
        "type": "keystore",
        "path": dir.join("keystore/operator.json"),
        "passphrase_file": pass.map(|p| dir.join("keystore").join(p)),
    }))
    .unwrap()
}

/// A saved operator wallet with no passphrase file is `locked`; one with its file is only not
/// loaded yet.
#[test]
fn a_saved_wallet_without_its_passphrase_is_locked() {
    let dir = tempfile::tempdir().unwrap();
    let ks = dir.path().join("keystore");
    let none = keystore_signer(dir.path(), None);
    assert_eq!(state(dir.path(), &none, false), "absent");
    assert_eq!(state(dir.path(), &none, true), "live");
    std::fs::create_dir_all(&ks).unwrap();
    std::fs::write(ks.join("operator.json"), "{}").unwrap();
    std::fs::write(ks.join("guardian.pass"), "x").unwrap();
    assert_eq!(state(dir.path(), &none, false), "locked");
    let pointed = keystore_signer(dir.path(), Some("operator.pass"));
    assert_eq!(state(dir.path(), &pointed, false), "locked");
    std::fs::write(ks.join("operator.pass"), "x").unwrap();
    assert_eq!(state(dir.path(), &none, false), "not_loaded");
    assert_eq!(state(dir.path(), &pointed, false), "not_loaded");
    assert_eq!(state(dir.path(), &pointed, true), "live");
}
