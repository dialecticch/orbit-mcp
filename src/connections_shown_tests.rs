use super::*;

fn shown(chain_id: u64, urls: &[&str]) -> Shown {
    Shown {
        chain: "hyperevm".into(),
        chain_id,
        network: "HyperEVM".into(),
        urls: urls.iter().map(|u| u.to_string()).collect(),
        predicted: true,
    }
}

#[test]
fn hosts_never_carry_a_key_a_port_a_path_or_user_info() {
    let urls = [
        "https://user:pass@rpc.one.invalid:8545/v2/secret-key-123?token=abc".to_string(),
        "wss://rpc.two.invalid/ws/another-secret".to_string(),
        "not a url".to_string(),
    ];
    let hosts = hosts(&urls);
    assert_eq!(
        hosts,
        vec![
            "rpc.one.invalid",
            "rpc.two.invalid",
            "(an address Orbit could not read)"
        ]
    );
    let line = line(&Shown {
        urls: urls.to_vec(),
        ..shown(999, &[])
    });
    assert_eq!(
        line,
        "Connections on HyperEVM: rpc.one.invalid, rpc.two.invalid, (an address Orbit could not read)"
    );
    for secret in [
        "secret-key-123",
        "token",
        "pass",
        "8545",
        "another-secret",
        "v2",
    ] {
        assert!(!line.contains(secret), "{line}");
    }
}

#[test]
fn the_digest_binds_the_exact_list_not_only_the_hosts() {
    let a = shown(999, &["https://rpc.invalid/key-one"]);
    let same_host = shown(999, &["https://rpc.invalid/key-two"]);
    let reordered = shown(999, &["https://b.invalid/", "https://a.invalid/"]);
    let ordered = shown(999, &["https://a.invalid/", "https://b.invalid/"]);
    assert_eq!(line(&a), line(&same_host));
    assert_ne!(digest(std::slice::from_ref(&a)), digest(&[same_host]));
    assert_ne!(digest(&[ordered]), digest(&[reordered]));
    assert_ne!(
        digest(std::slice::from_ref(&a)),
        digest(&[shown(1, &["https://rpc.invalid/key-one"])])
    );
    assert_eq!(
        digest(std::slice::from_ref(&a)),
        digest(std::slice::from_ref(&a))
    );
    let k = keccak_line(std::slice::from_ref(&a));
    assert!(k.starts_with("connections_keccak: 0x"), "{k}");
    assert!(!k.contains("key-one"));
}

fn settings(dir: &std::path::Path) -> Settings {
    let raw = "[rpc_urls]\nhyperevm = \"https://rpc.hyper.invalid/k\"\nbase = \"https://base.invalid/k\"\n\n\
               [safes.b]\nchain = \"base\"\nsafe = \"0x0000000000000000000000000000000000000001\"\n\
               module = \"0x0000000000000000000000000000000000000002\"\n";
    let mut s: Settings = toml::from_str(raw).unwrap();
    s.state_dir = Some(dir.to_path_buf());
    connections_approved::enforce(&mut s, None);
    s
}

fn record(dir: &std::path::Path) -> serde_json::Value {
    serde_json::from_slice(&std::fs::read(connections_approved::path(dir)).unwrap()).unwrap()
}

/// What an approval writes: a shown network whose Safe isn't created yet keeps its exact list for
/// the arrival; one named without its hosts is kept as such; a shown network with a Safe is
/// approved and guarded at once; one with a Safe named without its hosts waits for the owner.
#[test]
fn approve_writes_what_the_signature_showed() {
    let dir = tempfile::tempdir().unwrap();
    let s = settings(dir.path());
    let hyper = Shown {
        urls: vec!["https://rpc.hyper.invalid/shown".into()],
        ..shown(999, &[])
    };
    approve(&s, std::slice::from_ref(&hyper), &[]);
    assert_eq!(
        record(dir.path())["signed"]["999"],
        serde_json::json!(["https://rpc.hyper.invalid/shown"])
    );
    approve(&s, &[], &[hyper]);
    assert_eq!(record(dir.path())["signed"]["999"], serde_json::Value::Null);
    assert!(record(dir.path())["signed"].get("999").is_some());

    let base = Shown {
        chain: "base".into(),
        chain_id: 8453,
        network: "Base".into(),
        urls: vec!["https://base.invalid/signed".into()],
        predicted: false,
    };
    approve(&s, &[], std::slice::from_ref(&base));
    assert!(connections_approved::awaiting_owner(&s, "base"));
    approve(&s, &[base], &[]);
    assert!(!connections_approved::awaiting_owner(&s, "base"));
    assert_eq!(
        record(dir.path())["chains"]["8453"],
        serde_json::json!(["https://base.invalid/signed"])
    );
}
