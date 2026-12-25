//! §4.3 exclusions, the size cap, seq across restarts, and that the page's
//! own AAD opens what Orbit seals.

use serde_json::json;

use super::*;
use crate::owner::activity_feed::Entry;

const S: [u8; 32] = [7u8; 32];
const INBOX: [u8; 16] = [3u8; 16];

fn row(i: usize, technical: Value) -> Entry {
    Entry {
        id: format!("x:{i}"),
        time: 1_800_000_000 - i as i64,
        category: "failed",
        kind: "swap",
        title: "Swap didn't go through".into(),
        line: "The network refused it".into(),
        network: Some("Base".into()),
        review_id: Some("rv-1".into()),
        dismiss_id: Some("op-1".into()),
        technical,
    }
}

fn parts() -> Parts {
    Parts {
        orbit_version: "0.1.19".into(),
        home: json!({"state": "running", "limits": {"daily_usd": "500"}}),
        needs_you: vec![NeedLine {
            title: "Approve a swap".into(),
            count: 1,
        }],
        activity: vec![
            row(
                0,
                json!({
                    "reason": "error sending request for url (https://base-mainnet.example.com/v2/abcdef0123456789)",
                    "note": "see wss://node.example.org/ws/k3y",
                    "tx": "0xabc",
                }),
            ),
            row(
                1,
                json!({"review": {"calldata": "0xdeadbeef", "signing_request": "…"}, "tx": "0x1"}),
            ),
        ],
        rules: [(
            "main".to_string(),
            json!({"daily": "500", "rpc_url": "https://x.example/key"}),
        )]
        .into(),
        paused: false,
        onchain_pause: vec![OnchainPause {
            chain: 8453,
            paused: false,
            read_at: 1_800_000_000,
        }],
        pending_changes: vec![Titled {
            title: "Add Arbitrum".into(),
        }],
        protection: vec![Wallet {
            chain: 8453,
            safe: format!("0x{}", "11".repeat(20)),
            module: Some(format!("0x{}", "22".repeat(20))),
            name: "main".into(),
            not_confirmed: false,
            status: json!({"status": "on", "recovery": {"backup": "…"}, "access_code": "123456"}),
        }],
        ..Default::default()
    }
}

fn open(seq: u32, body: &[u8]) -> Value {
    let keys = PairingKeys::from_secret(&S);
    // The page's key and AAD (portal-core.js): k_o2p = HKDF(S, "o2p").
    let k = crate::portal::keys::hkdf::<32>(&S, "o2p");
    let plain = crate::portal::keys::open(&k, &inbox_aad(&INBOX, "o2p", seq), body)
        .expect("the page opens it");
    drop(keys);
    serde_json::from_slice(&plain).unwrap()
}

#[test]
fn the_page_opens_it_and_reads_the_fields_it_checks() {
    let body = seal(
        &PairingKeys::from_secret(&S),
        &INBOX,
        &"ab".repeat(16),
        1,
        5,
        1_800_000_100,
        &parts(),
    )
    .unwrap();
    let v = open(5, &body);
    assert_eq!(v["v"], 1);
    assert_eq!(v["pv"], 1);
    assert_eq!(v["seq"], 5);
    assert_eq!(v["created_at"], 1_800_000_100u64);
    assert_eq!(v["orbit_version"], "0.1.19");
    assert_eq!(v["pairing_id"], "ab".repeat(16));
    assert_eq!(v["agent"], json!({"paused": false}));
    assert_eq!(
        v["needs_you"],
        json!([{"title": "Approve a swap", "count": 1}])
    );
    assert_eq!(v["protection"][0]["chain"], 8453);
    assert_eq!(v["onchain_pause"][0]["read_at"], 1_800_000_000u64);
    // Another seq's AAD does not open it.
    let k = crate::portal::keys::hkdf::<32>(&S, "o2p");
    assert!(crate::portal::keys::open(&k, &inbox_aad(&INBOX, "o2p", 6), &body).is_none());
}

#[test]
fn nothing_section_4_3_excludes_leaves() {
    let body = seal(
        &PairingKeys::from_secret(&S),
        &INBOX,
        &"ab".repeat(16),
        1,
        1,
        1,
        &parts(),
    )
    .unwrap();
    let v = open(1, &body);
    let text = v.to_string();
    for banned in [
        "://",
        "abcdef0123456789",
        "k3y",
        "recovery",
        "access_code",
        "rpc_url",
        "123456",
        "review_id",
        "dismiss_id",
        "rv-1",
        "op-1",
        "calldata",
        "deadbeef",
        "signing_request",
    ] {
        assert!(!text.contains(banned), "{banned} left in {text}");
    }
    // The activity row keeps its words and its other technical fields.
    assert_eq!(v["activity"][0]["technical"]["tx"], "0xabc");
    assert!(
        v["activity"][0]["technical"]["reason"]
            .as_str()
            .unwrap()
            .contains("[url removed]")
    );
    assert!(v["activity"][1]["technical"].get("review").is_none());
    assert_eq!(v["rules"]["main"]["daily"], "500");
}

#[test]
fn activity_is_cut_first_to_fit_and_only_fifty_go() {
    let mut p = parts();
    let big = "x".repeat(4_000);
    p.activity = (0..80).map(|i| row(i, json!({"note": big}))).collect();
    let body = seal(&PairingKeys::from_secret(&S), &INBOX, "id", 1, 1, 1, &p).unwrap();
    assert!(body.len() <= SNAPSHOT_MAX);
    let v = open(1, &body);
    let n = v["activity"].as_array().unwrap().len();
    assert!(n < ACTIVITY_MAX && n > 0, "{n}");
    // Newest first is kept.
    assert_eq!(v["activity"][0]["id"], "x:0");
    p.activity.truncate(3);
    p.home = json!({"huge": "y".repeat(SNAPSHOT_MAX)});
    assert_eq!(
        seal(&PairingKeys::from_secret(&S), &INBOX, "id", 1, 1, 1, &p).unwrap_err(),
        SealError::TooBig
    );
}

#[test]
fn seq_only_goes_up_across_restarts_and_ends_at_u32_max() {
    let dir = tempfile::tempdir().unwrap();
    assert_eq!(next_seq(dir.path(), "a").unwrap(), Some(1));
    assert_eq!(next_seq(dir.path(), "a").unwrap(), Some(2));
    assert_eq!(next_seq(dir.path(), "b").unwrap(), Some(1));
    // A "restart" is just reading the file again.
    assert_eq!(next_seq(dir.path(), "a").unwrap(), Some(3));
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(dir.path().join(SEQ_FILE))
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o600);
    }
    std::fs::write(
        dir.path().join(SEQ_FILE),
        format!(r#"{{"a":{}}}"#, u32::MAX),
    )
    .unwrap();
    assert_eq!(next_seq(dir.path(), "a").unwrap(), None);
    forget_seq(dir.path(), "a").unwrap();
    assert_eq!(next_seq(dir.path(), "a").unwrap(), Some(1));
}

#[test]
fn urls_are_stripped_and_plain_words_kept() {
    assert_eq!(strip_urls("no link here"), "no link here");
    assert_eq!(
        strip_urls("call https://rpc.example/abc failed; retry"),
        "call [url removed] failed; retry"
    );
    assert_eq!(strip_urls("a \"wss://x/y\" b"), "a \"[url removed]\" b");
    assert_eq!(strip_urls("://dangling"), "[url removed]");
}

fn holding(i: usize, kind: HoldingKind, value: Option<&str>) -> Holding {
    Holding {
        id: format!("8453:0x{}:token:{i}", "11".repeat(20)),
        chain: 8453,
        safe: format!("0x{}", "11".repeat(20)),
        wallet: "main".into(),
        account: Some("0xacc".into()),
        kind,
        name: "USDC".into(),
        asset: Some("USDC".into()),
        asset_address: Some(format!("0x{}", "22".repeat(20))),
        amount: Some("1250.5".into()),
        protocol: Some("aavev3".into()),
        group: Some("g".into()),
        value_usd: value.map(str::to_owned),
        priced: if value.is_some() {
            Priced::Now
        } else {
            Priced::No
        },
        counted: true,
        as_of: 1_800_000_000,
    }
}

fn with_holdings(rows: Vec<Holding>) -> Parts {
    let mut p = parts();
    p.holdings = Some(Holdings {
        v: 1,
        rows,
        not_read: vec![NotRead {
            chain: 999,
            safe: "0x33".into(),
            wallet: "trading".into(),
            account: None,
            what: "hyperliquid",
        }],
        left_out: vec![],
        transfer_checks: vec![],
        more: 0,
        complete: true,
    });
    p
}

fn sealed(p: &Parts) -> Value {
    let body = seal(&PairingKeys::from_secret(&S), &INBOX, "id", 1, 1, 1, p).unwrap();
    assert!(body.len() <= SNAPSHOT_MAX);
    open(1, &body)
}

/// Every field of a row and of a not-read entry reaches the page, and none is one the exclusion
/// rule drops.
#[test]
fn a_full_holdings_row_survives_sealing_unchanged() {
    let p = with_holdings(vec![holding(0, HoldingKind::HlEquity, Some("-3.50"))]);
    let sent = sealed(&p)["holdings"].clone();
    assert_eq!(
        sent,
        serde_json::to_value(p.holdings.as_ref().unwrap()).unwrap()
    );
    let mut cleaned = sent.clone();
    clean(&mut cleaned);
    assert_eq!(cleaned, sent);
    assert_eq!(sent["rows"][0].as_object().unwrap().len(), 16);
    // An older Orbit's snapshot has no such field, so the page can tell the two apart.
    assert!(sealed(&parts()).get("holdings").is_none());
}

#[test]
fn holdings_text_carries_no_links_and_stays_short() {
    let mut r = holding(0, HoldingKind::Token, None);
    r.name = format!("visit https://x.example/key {}", "é".repeat(200));
    let v = sealed(&with_holdings(vec![r]));
    let name = v["holdings"]["rows"][0]["name"].as_str().unwrap();
    assert!(!name.contains("://"), "{name}");
    assert_eq!(name.chars().count(), LABEL_MAX);
}

/// Too much to send: activity goes first, then the smallest holdings, and the page is told.
#[test]
fn holdings_are_cut_last_and_never_silently() {
    // 251 rows of ordinary size: one too many.
    let mut rows: Vec<Holding> = (0..249)
        .map(|i| holding(i, HoldingKind::Token, Some(&format!("{}", i + 1))))
        .collect();
    rows.push(holding(249, HoldingKind::Loan, Some("0.01")));
    rows.push(holding(250, HoldingKind::Token, None));
    let mut p = with_holdings(rows);
    p.activity = (0..50)
        .map(|i| row(i, json!({"note": "x".repeat(900)})))
        .collect();
    let v = sealed(&p);
    let h = &v["holdings"];
    assert_eq!(
        (h["more"].clone(), h["complete"].clone()),
        (json!(1), json!(false))
    );
    let kept = h["rows"].as_array().unwrap();
    assert_eq!(kept.len(), 250);
    assert!(kept.iter().any(|r| r["kind"] == "loan"));
    assert!(kept.iter().any(|r| r["value_usd"].is_null()));
    assert!(
        kept.iter().all(|r| r["value_usd"] != "1"),
        "the smallest went"
    );
    assert!(v["activity"].as_array().unwrap().len() < 50);
    // Rows too long for the space even with no activity: more are cut, and it is still sent.
    for r in &mut p.holdings.as_mut().unwrap().rows {
        r.id = "i".repeat(700);
    }
    let v = sealed(&p);
    let (n, more) = (
        v["holdings"]["rows"].as_array().unwrap().len(),
        v["holdings"]["more"].as_u64().unwrap() as usize,
    );
    assert!(n > 50 && n < 250, "{n}");
    assert_eq!(n + more, 251);
    assert!(v["activity"].as_array().unwrap().is_empty());
}
