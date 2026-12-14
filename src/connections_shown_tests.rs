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
fn addresses_show_host_and_port_never_a_key_a_path_or_user_info() {
    let urls = [
        "https://user:pass@rpc.one.invalid:8545/v2/secret-key-123?token=abc#frag".to_string(),
        "wss://rpc.two.invalid:443/ws/another-secret".to_string(),
        "http://127.0.0.1:8545/".to_string(),
    ];
    assert_eq!(
        addresses(&urls).unwrap(),
        vec!["rpc.one.invalid:8545", "rpc.two.invalid", "127.0.0.1:8545"]
    );
    let line = line(&Shown {
        urls: urls.to_vec(),
        ..shown(999, &[])
    });
    assert_eq!(
        line,
        "Connections on HyperEVM: rpc.one.invalid:8545, rpc.two.invalid, 127.0.0.1:8545"
    );
    for secret in [
        "secret-key-123",
        "token",
        "pass",
        "user",
        "another-secret",
        "v2",
        "frag",
    ] {
        assert!(!line.contains(secret), "{line}");
    }
}

/// A swap to plain http, or to another port on the same host, reads differently in the text.
/// No entry carries a scheme, so none can equal a configured address.
#[test]
fn a_scheme_or_port_change_reads_differently() {
    let https = address("https://rpc.invalid/key").unwrap();
    let http = address("http://rpc.invalid/key").unwrap();
    let port = address("https://rpc.invalid:8545/key").unwrap();
    assert_eq!(https, "rpc.invalid");
    assert_eq!(http, "rpc.invalid (not encrypted)");
    assert_eq!(port, "rpc.invalid:8545");
    assert_ne!(https, http);
    assert_ne!(https, port);
    // The scheme's default port is the same address.
    assert_eq!(address("https://rpc.invalid:443/").unwrap(), https);
}

/// Plain http or ws to another computer says so; to this computer it doesn't.
#[test]
fn plain_connections_to_another_computer_say_not_encrypted() {
    assert_eq!(
        address("ws://rpc.invalid:8546").unwrap(),
        "rpc.invalid:8546 (not encrypted)"
    );
    // An IP address can name a private node: never shown.
    assert_eq!(
        address("http://10.0.0.5:8545").unwrap(),
        "a private address (not encrypted)"
    );
    for local in [
        "http://localhost:8545",
        "http://127.0.0.1:8545",
        "http://[::1]:8545",
    ] {
        assert!(
            !address(local).unwrap().contains("not encrypted"),
            "{local}"
        );
    }
    assert!(
        !address("https://rpc.invalid")
            .unwrap()
            .contains("not encrypted")
    );
}

/// An entry Orbit can't read is never shown (no raw fallback) and the network isn't shown at all.
#[test]
fn an_unreadable_entry_is_never_shown_nor_approved() {
    for raw in [
        "not a url secret-key",
        "file:///etc/secret",
        "unix:/tmp/sock",
        "https://",
    ] {
        assert_eq!(address(raw), None, "{raw}");
    }
    let bad = shown(999, &["https://rpc.invalid/k", "not a url secret-key"]);
    assert!(!readable(&bad));
    let good = Shown {
        chain_id: 1,
        ..shown(1, &["https://rpc.invalid/k"])
    };
    let (shown, not_shown) = split_readable(vec![bad.clone(), good.clone()]);
    assert_eq!(shown, vec![good]);
    assert_eq!(not_shown, vec![bad]);
}

#[test]
fn the_digest_binds_the_exact_list_not_only_the_hosts() {
    let a = shown(999, &["https://rpc.invalid/key-one"]);
    let same_host = shown(999, &["https://rpc.invalid/key-two"]);
    let reordered = shown(999, &["https://b.invalid/", "https://a.invalid/"]);
    let ordered = shown(999, &["https://a.invalid/", "https://b.invalid/"]);
    // A path-only change: the same text, another binding.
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

/// Security review: a host is shown whole or not at all. A long lookalike is never cut into the
/// good provider's name; punycode is shown as it is; a host just under the cap shows in full.
#[test]
fn a_host_is_shown_whole_or_not_at_all() {
    let lookalike = format!(
        "https://rpc.good.com.{}.evil.xyz/key",
        "a".repeat(crate::owner_text::SIGNED_HOST_MAX)
    );
    assert_eq!(address(&lookalike), None);
    assert_eq!(addresses(&[lookalike]), None, "the list is unreadable");
    assert_eq!(
        address("https://xn--fa-hia.de/rpc").as_deref(),
        Some("xn--fa-hia.de")
    );
    // A host long enough to be a credential is never shown, cut or whole.
    let host = format!(
        "{}.example",
        "a".repeat(crate::owner_text::SIGNED_HOST_MAX - 8)
    );
    assert_eq!(host.len(), crate::owner_text::SIGNED_HOST_MAX);
    assert_eq!(
        address(&format!("https://{host}/rpc")).as_deref(),
        Some("a private address")
    );
    assert_eq!(
        address("https://[::1]:8545/").as_deref(),
        Some("[::1]:8545")
    );
}

/// No shown address equals or contains a configured one: a path-less public address reads as its
/// host, so the owner page's scrub has nothing to change in the text the owner signs.
#[test]
fn no_address_quotes_a_configured_one() {
    let urls: Vec<String> = [
        "https://base.drpc.org",
        "https://base.drpc.org/",
        "https://mainnet.base.org",
        "http://127.0.0.1:8545",
        "https://rpc.one.invalid:8545",
        "wss://my-own-node.example.com",
    ]
    .iter()
    .map(|s| s.to_string())
    .collect();
    let shown = addresses(&urls).unwrap();
    assert_eq!(
        shown,
        vec![
            "base.drpc.org",
            "base.drpc.org",
            "mainnet.base.org",
            "127.0.0.1:8545",
            "rpc.one.invalid:8545",
            "a private address at example.com",
        ]
    );
    for a in &shown {
        assert!(!a.contains("://"), "{a}");
        for u in &urls {
            assert!(!a.contains(u.trim_end_matches('/')), "{a} quotes {u}");
        }
    }
}

/// Round 1 (security): a hidden host names its provider's domain, never a subdomain label (where
/// a key can live), so two private connections at different providers read differently. An IP
/// address or a two-label host (the name itself) stays a private address.
#[test]
fn a_hidden_host_names_its_provider_only() {
    assert_eq!(
        address("https://k3y-abc.base-mainnet.quiknode.pro/t/").as_deref(),
        Some("a private address at quiknode.pro")
    );
    assert_eq!(
        address("https://base-mainnet.g.alchemy.com/v2/k").as_deref(),
        Some("a private address at alchemy.com")
    );
    assert_eq!(
        address("https://node.my-company-nodes.co.uk").as_deref(),
        Some("a private address at my-company-nodes.co.uk")
    );
    assert_eq!(
        address("https://my-private-node-host.io").as_deref(),
        Some("a private address")
    );
    assert_eq!(
        address("http://10.0.0.5:8545").as_deref(),
        Some("a private address (not encrypted)")
    );
    let shown = address("https://k3y-abc.base-mainnet.quiknode.pro/t/").unwrap();
    assert!(
        !shown.contains("k3y") && !shown.contains("base-mainnet"),
        "{shown}"
    );
}
