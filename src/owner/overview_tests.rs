use serde_json::{Value, json};

use super::*;
use crate::owner::{portal_routes, portal_snapshot, protection_status};
use crate::tools::owner_chat_steps_tests::{owner, signed_service_with};

const NOW: i64 = 1_797_885_600;

fn address(name: &str) -> alloy::primitives::Address {
    alloy::primitives::Address::repeat_byte(if name == "main" { 0x31 } else { 0x32 })
}

/// A finished setup with protection on and the backup saved.
fn status(name: &str, chain: &str) -> Value {
    json!({
        "safe": name,
        "batch_prerequisites": {
            "machine": name, "chain": chain, "safe_address": address(name).to_checksum(None),
            "first_setup_complete": true,
        },
        "protection": {"ready": true, "status": "healthy", "chain": chain},
        "recovery_backup": {"required": true, "saved_by_user": true},
    })
}

fn with(mut status: Value, pointer: &str, value: Value) -> Value {
    *status.pointer_mut(pointer).expect(pointer) = value;
    status
}

fn wallet(name: &str, chain: &str, status: Option<Value>) -> WalletRead {
    WalletRead {
        safe: name.into(),
        address: address(name).to_checksum(None),
        chain: chain.into(),
        status,
        not_confirmed: false,
    }
}

/// The reads these statuses give, made as `portal_routes::wallet_reads` makes them.
fn reads(wallets: Vec<WalletRead>) -> WalletReads {
    let unread = json!({"status": "unknown"});
    WalletReads {
        protection: wallets
            .iter()
            .map(|w| {
                let mut verdict = w
                    .status
                    .as_ref()
                    .map_or(unread.clone(), |s| s["protection"].clone());
                verdict["chain"] = json!(w.chain);
                protection_status::entry(&w.safe, &verdict, false, NOW)
            })
            .collect(),
        readiness: vec![],
        none_set_up: false,
        wallets,
    }
}

fn plan(state: &str, tier: &str) -> PlanRead {
    PlanRead {
        safe: "main".into(),
        address: address("main").to_checksum(None),
        chain: "base".into(),
        status: Some(json!({"curators": [{"plan": {
            "status": state, "tier": tier, "next_payment_due": "2026-12-20T09:00:00Z",
        }}]})),
    }
}

/// The store's list, read and empty.
fn listed() -> Option<Listed> {
    Some(Listed::default())
}

fn shown(o: &Overview) -> Vec<(String, String)> {
    o.needs
        .iter()
        .flatten()
        .map(|n| (n.id.clone(), n.title.clone()))
        .collect()
}

fn one(status: Value) -> Vec<(String, String)> {
    let r = reads(vec![wallet("main", "base", Some(status))]);
    shown(&overview(listed(), &r, None, NOW))
}

fn item(id: &str, title: &str) -> Vec<(String, String)> {
    vec![(id.into(), title.into())]
}

#[test]
fn each_state_of_a_wallet_asks_for_one_thing() {
    let ok = || status("main", "base");
    assert!(one(ok()).is_empty(), "a finished setup asks for nothing");
    assert_eq!(
        one(with(ok(), "/recovery_backup/saved_by_user", json!(false))),
        item("backup:main", "Save your backup")
    );
    let guard = |s: &str| {
        with(
            ok(),
            "/protection",
            json!({"ready": false, "status": s, "chain": "base"}),
        )
    };
    assert_eq!(
        one(guard("needs_funding")),
        item("protection:main", "Protection on Base needs network fees")
    );
    assert_eq!(
        one(guard("needs_watchdog")),
        item("protection:main", "Protection isn’t running on Base")
    );
    assert_eq!(
        one(guard("watchdog_stuck")),
        item("protection:main", "Protection on Base needs a restart")
    );
    let mut off = guard("needs_watchdog");
    off["protection"]["turned_off"] = json!(true);
    off["protection"]["reason"] = json!("Turned off since Monday.");
    let r = reads(vec![wallet("main", "base", Some(off))]);
    let o = overview(listed(), &r, None, NOW);
    assert_eq!(
        shown(&o),
        item("protection:main", "Protection is turned off on Base")
    );
    let detail = o.needs.as_ref().unwrap()[0].detail.as_deref();
    assert_eq!(detail, Some("Turned off since Monday."));
    assert!(
        one(guard("unknown")).is_empty(),
        "protection that couldn't be checked doesn't undo a finished setup"
    );
    assert_eq!(
        one(with(
            ok(),
            "/batch_prerequisites/first_setup_complete",
            json!(false)
        )),
        item("setup:main", "Finish setting up Base")
    );
    let mut update = ok();
    update["batch_prerequisites"]["root_update"] =
        json!({"state": "waiting", "tx_builder_json": {"transactions": []}});
    update["protection"] = Value::Null;
    assert_eq!(
        one(update),
        item("root:main", "Approve a permissions update on Base")
    );
}

#[test]
fn an_installation_without_a_wallet_asks_for_the_first_setup() {
    let mut r = reads(vec![]);
    r.none_set_up = true;
    assert_eq!(
        shown(&overview(listed(), &r, None, NOW)),
        item("setup", "Finish setting up your agent")
    );
    // An owner none of the wallets belongs to is not a new installation.
    let r = reads(vec![wallet("main", "base", Some(status("main", "base")))]);
    let o = overview(listed(), &r.only(|_| false), None, NOW);
    assert!(shown(&o).is_empty());
}

#[test]
fn protection_on_never_stands_beside_a_status_that_says_off() {
    let mut r = reads(vec![wallet("main", "base", Some(status("main", "base")))]);
    let line = |r: &WalletReads| overview(listed(), r, None, NOW).protection;
    assert_eq!(line(&r), Some("on"));
    let s = r.wallets[0].status.as_mut().unwrap();
    s["protection"] = json!({"ready": false, "status": "needs_watchdog", "chain": "base"});
    assert_eq!(line(&r), Some("off"));
}

#[test]
fn a_due_plan_is_listed_once() {
    let r = reads(vec![wallet("main", "base", Some(status("main", "base")))]);
    let due = overview(listed(), &r, Some(&plan("due", "pro")), NOW);
    assert_eq!(
        shown(&due),
        item("plan-due", "Your Pro plan needs renewing")
    );
    let detail = due.needs.as_ref().unwrap()[0].detail.clone();
    assert_eq!(
        detail.as_deref(),
        Some("Payment was due on 20 December 2026.")
    );
    let paid = overview(listed(), &r, Some(&plan("current", "pro")), NOW);
    assert!(shown(&paid).is_empty());

    let w = wallet("main", "base", None);
    let renewal = notice(
        "renewal:main".into(),
        "Renew".into(),
        None,
        &w,
        "billing",
        NOW,
    );
    let both = overview(
        Some(vec![renewal].into()),
        &r,
        Some(&plan("due", "pro")),
        NOW,
    );
    assert_eq!(shown(&both), item("renewal:main", "Renew"));
}

/// Two finished networks and one unsaved backup: one item, also when the readiness line names the
/// second wallet.
#[test]
fn an_unsaved_backup_is_asked_for_once() {
    let unsaved = |safe: &str, chain: &str| {
        let s = with(
            status(safe, chain),
            "/recovery_backup/saved_by_user",
            json!(false),
        );
        wallet(safe, chain, Some(s))
    };
    let mut r = reads(vec![unsaved("main", "base"), unsaved("second", "hyperevm")]);
    let once = item("backup:main", "Save your backup");
    assert_eq!(shown(&overview(listed(), &r, None, NOW)), once);
    r.readiness = vec![
        json!({"safe": "second", "chain": "hyperevm", "readiness": {"ready": false, "items": [
            {"key": "backup_unsaved", "chain": "hyperevm", "words": "Your backup isn't saved.",
             "action": null, "blocks_trading": false},
        ]}}),
    ];
    assert_eq!(shown(&overview(listed(), &r, None, NOW)), once);
}

#[test]
fn the_readiness_line_is_dropped_only_for_the_same_fact() {
    let line = |key: &str, words: &str, chain: &str| {
        json!({"safe": "main", "chain": chain, "readiness": {"ready": false, "items": [
            {"key": key, "chain": chain, "words": words, "action": null, "blocks_trading": false},
        ]}})
    };
    let unsaved = with(
        status("main", "base"),
        "/recovery_backup/saved_by_user",
        json!(false),
    );
    let mut r = reads(vec![wallet("main", "base", Some(unsaved))]);
    r.readiness = vec![line("backup_unsaved", "Your backup isn't saved.", "base")];
    assert_eq!(
        shown(&overview(listed(), &r, None, NOW)),
        item("backup:main", "Save your backup")
    );
    r.readiness = vec![line("protection_off", "Protection is off.", "base")];
    let titles = shown(&overview(listed(), &r, None, NOW));
    assert_eq!(titles.len(), 2, "another fact stays: {titles:?}");
}

#[test]
fn what_could_not_be_read_is_said() {
    let r = reads(vec![
        wallet("main", "base", Some(status("main", "base"))),
        wallet("hyper", "hyperevm", None),
    ]);
    let mut unread_plan = plan("due", "pro");
    unread_plan.status = None;
    let o = overview(listed(), &r, Some(&unread_plan), NOW);
    let named: Vec<_> = o
        .not_read
        .iter()
        .map(|u| (u.safe.as_str(), u.what))
        .collect();
    assert_eq!(named, [("hyper", "setup"), ("main", "plan")]);
    assert_eq!(o.protection, Some("unread"));

    let o = overview(None, &r, None, NOW);
    assert!(o.needs.is_none(), "a failed list is not an empty one");
    assert!(!o.part(None).needs_read);
}

/// A curator that was asked and didn't report the plan leaves it unread; without a key or a package
/// nothing was asked, and a free installation never says it couldn't check.
#[tokio::test]
async fn a_plan_is_unread_only_when_a_curator_was_asked() {
    use crate::tools::billing_feed_access_tests as billing;
    const DOWN: &str = "http://127.0.0.1:1";
    let dir = tempfile::tempdir().unwrap();
    let service = billing::service(dir.path(), DOWN).await;
    let free = portal_routes::plan_answer(&service, "demo").await;
    assert!(free.is_some(), "no package");

    billing::install_with_key(&service, DOWN, None);
    let no_key = portal_routes::plan_answer(&service, "demo").await.unwrap();
    assert_eq!(no_key["curators"][0]["read"], "no_key", "{no_key}");

    billing::install(&service, DOWN);
    assert!(portal_routes::plan_answer(&service, "demo").await.is_none());
    assert!(!portal_routes::plan_kept(None));
}

#[test]
fn a_due_plan_is_read_again_each_time() {
    assert!(portal_routes::plan_kept(
        plan("current", "pro").status.as_ref()
    ));
    assert!(!portal_routes::plan_kept(
        plan("due", "pro").status.as_ref()
    ));
}

/// Who controls a wallet couldn't be read: said, beside a list that was read otherwise.
#[tokio::test]
async fn an_approval_key_check_that_failed_is_said() {
    let dir = tempfile::tempdir().unwrap();
    let down = crate::tools::billing_feed_access_tests::service(dir.path(), "http://127.0.0.1:1");
    let list = needs_sources::wallets_read(&down.await.pipeline(), NOW).await;
    let what: Vec<_> = list
        .unread
        .iter()
        .map(|u| (u.safe.as_str(), u.what))
        .collect();
    assert_eq!(what, [("demo", "wallet")]);
    let r = reads(vec![wallet("main", "base", Some(status("main", "base")))]);
    let o = overview(Some(list), &r, None, NOW);
    assert!(shown(&o).is_empty() && o.needs.is_some());
    assert_eq!(o.part(None).not_read[0].what, "wallet");

    let dir = tempfile::tempdir().unwrap();
    let safes = [("main", address("main"), vec![owner().address()])];
    let up = signed_service_with(dir.path(), &safes).await;
    let list = needs_sources::wallets_read(&up.pipeline(), NOW).await;
    assert!(list.unread.is_empty(), "{:?}", list.unread);
}

#[test]
fn protection_is_on_only_when_every_wallet_has_it() {
    let read = |state: &str, read: &str| json!({"state": state, "read": {"status": read}});
    let e = |state: &str| read(state, "fresh");
    let with_reason =
        json!({"state": "needs_restart", "reason": "It stopped.", "read": {"status": "fresh"}});
    let turned_off =
        json!({"state": "needs_restart", "turned_off": true, "read": {"status": "fresh"}});
    let protection = |entries: &[Value]| {
        super::protection(&WalletReads {
            protection: entries.to_vec(),
            ..Default::default()
        })
    };
    assert_eq!(protection(&[]), None);
    for (entry, said) in [
        (e("on"), Some("on")),
        (e("off"), Some("off")),
        (read("off", "stale"), Some("off")),
        (with_reason, Some("off")),
        (turned_off, Some("off")),
        // Healthy, waiting only for new settings.
        (e("needs_restart"), Some("on")),
        (read("on", "stale"), Some("unread")),
        (read("needs_restart", "stale"), Some("unread")),
        (read("unknown", "unread"), Some("unread")),
        (e("catching_up"), None),
    ] {
        assert_eq!(protection(std::slice::from_ref(&entry)), said, "{entry}");
    }
    assert_eq!(protection(&[e("on"), e("on")]), Some("on"));
    assert_eq!(protection(&[e("on"), e("off")]), Some("off"));
    assert_eq!(protection(&[e("off"), e("unknown")]), Some("off"));
    assert_eq!(
        protection(&[e("catching_up"), e("unknown")]),
        Some("unread")
    );
    assert_eq!(protection(&[e("on"), e("catching_up")]), None);
}

#[test]
fn a_wallet_without_a_protection_reading_is_unread() {
    let mut r = reads(vec![
        wallet("main", "base", Some(status("main", "base"))),
        wallet("hyper", "hyperevm", Some(status("hyper", "hyperevm"))),
    ]);
    assert_eq!(protection(&r), Some("on"));
    r.protection.pop();
    assert_eq!(protection(&r), Some("unread"), "one wallet is missing");
    r.protection[0]["state"] = json!("catching_up");
    assert_eq!(protection(&r), Some("unread"));
    r.protection.clear();
    assert_eq!(protection(&r), Some("unread"), "nothing was read");
}

#[test]
fn terms_are_open_accepted_or_unknown() {
    let dir = tempfile::tempdir().unwrap();
    let mut s: crate::settings::Settings = toml::from_str("").unwrap();
    s.state_dir = Some(dir.path().to_path_buf());
    s.packages.terms_gate = true;
    assert_eq!(crate::terms::overview_state(&s), Some("open"));
    std::fs::write(crate::terms::path(dir.path()), "{").unwrap();
    assert_eq!(crate::terms::overview_state(&s), None);
    s.packages.terms_gate = false;
    assert_eq!(crate::terms::overview_state(&s), Some("accepted"));
}

/// Orbit's own overview and the paired page's snapshot, from the same reads.
async fn both(r: WalletReads, p: Option<PlanRead>, owned: &[&str]) -> (Value, Value) {
    let dir = tempfile::tempdir().unwrap();
    let safes = [
        ("main", address("main"), vec![owner().address()]),
        ("hyper", address("hyper"), vec![owner().address()]),
    ];
    let service = signed_service_with(dir.path(), &safes).await;
    let owned: Vec<String> = owned.iter().map(|s| s.to_string()).collect();
    let given = || std::future::ready((r.clone(), p.clone()));
    let home = portal_routes::home_doc(&service, &service.pipeline(), NOW, given()).await;
    let parts = portal_snapshot::parts_from(&service, &owned, vec![], given()).await;
    let paired = json!({
        "needs_you": parts.needs_you, "overview": parts.overview, "protection": parts.protection,
    });
    (home, paired)
}

fn titles(home: &Value) -> Vec<String> {
    let list = home["needs_you"].as_array().expect("a list that was read");
    list.iter()
        .map(|n| n["title"].as_str().unwrap().to_owned())
        .collect()
}

fn paired_titles(paired: &Value) -> Vec<String> {
    let mut out = vec![];
    for n in paired["needs_you"].as_array().unwrap() {
        for _ in 0..n["count"].as_u64().unwrap() {
            out.push(n["title"].as_str().unwrap().to_owned());
        }
    }
    out
}

#[tokio::test]
async fn both_pages_show_the_same_list_and_protection() {
    let unsaved = with(
        status("main", "base"),
        "/recovery_backup/saved_by_user",
        json!(false),
    );
    let no_fees = with(
        status("hyper", "base"),
        "/protection",
        json!({"ready": false, "status": "needs_funding", "chain": "base"}),
    );
    let healthy = || Some(status("hyper", "base"));
    let main = || Some(status("main", "base"));
    let cases = [
        ("nothing to do", main(), healthy(), None, "on"),
        (
            "backup and fees",
            Some(unsaved),
            Some(no_fees),
            Some(plan("due", "basic")),
            "off",
        ),
        ("one wallet unread", main(), None, None, "unread"),
    ];
    for (case, first, second, p, protection) in cases {
        let r = reads(vec![
            wallet("main", "base", first),
            wallet("hyper", "base", second),
        ]);
        let (home, paired) = both(r, p, &["main", "hyper"]).await;
        let (mut own, mut other) = (titles(&home), paired_titles(&paired));
        if case == "backup and fees" {
            for t in [
                "Save your backup",
                "Protection on Base needs network fees",
                "Your Basic plan needs renewing",
            ] {
                assert!(own.iter().any(|o| o == t), "{case}: {t} missing in {own:?}");
            }
        }
        own.sort();
        other.sort();
        assert_eq!(own, other, "{case}");
        assert_eq!(home["overview"]["protection"], protection, "{case}");
        assert_eq!(home["overview"], paired["overview"], "{case}");
        let states = |rows: &Value, at: &str| -> Vec<Value> {
            let rows = rows.as_array().unwrap();
            rows.iter()
                .map(|e| e.pointer(at).unwrap().clone())
                .collect()
        };
        assert_eq!(
            states(&home["protection"]["networks"], "/state"),
            states(&paired["protection"], "/status/state"),
            "{case}"
        );
    }
}

#[tokio::test]
async fn a_paired_page_gets_only_its_owners_wallets() {
    let r = reads(vec![
        wallet("main", "base", Some(status("main", "base"))),
        wallet("hyper", "base", None),
    ]);
    let (_, paired) = both(r, None, &["main"]).await;
    assert_eq!(paired["overview"]["not_read"], json!([]));
    assert_eq!(paired["overview"]["protection"], "on");
    assert_eq!(paired["protection"].as_array().unwrap().len(), 1);
}

/// A connected wallet Orbit can't confirm as the user's: neither page asks to finish its setup, save
/// a backup for it or pay its network fees. What is asked for the other wallet stays.
#[tokio::test]
async fn nothing_is_asked_for_a_wallet_not_confirmed_as_the_users() {
    let open = |name: &str| {
        with(
            status(name, "base"),
            "/batch_prerequisites/first_setup_complete",
            json!(false),
        )
    };
    let no_fees = with(
        status("hyper", "base"),
        "/protection",
        json!({"ready": false, "status": "needs_funding", "chain": "base"}),
    );
    let unsaved = with(
        status("hyper", "base"),
        "/recovery_backup/saved_by_user",
        json!(false),
    );
    for asked in [open("hyper"), no_fees, unsaved] {
        let own = Some(open("main"));
        let mut r = reads(vec![
            wallet("main", "base", own),
            wallet("hyper", "base", Some(asked)),
        ]);
        r.readiness = vec![
            json!({"safe": "hyper", "chain": "base", "readiness": {"ready": false, "items": [
                {"key": "gas_low", "chain": "base", "words": "Your wallet needs network fees.",
                 "action": null, "blocks_trading": true},
            ]}}),
        ];
        let before = overview(listed(), &r, None, NOW).needs.unwrap().len();
        assert_eq!(before, 3, "asked for a wallet that is the user's");
        r.wallets[1].not_confirmed = true;
        let (home, paired) = both(r, None, &["main", "hyper"]).await;
        assert_eq!(titles(&home), ["Finish setting up Base"]);
        assert_eq!(paired_titles(&paired), titles(&home));
    }
}

/// The paired page is told which wallet isn't confirmed, so it never shows that address in full.
#[tokio::test]
async fn the_paired_page_is_told_which_wallet_is_not_confirmed() {
    let dir = tempfile::tempdir().unwrap();
    let safes = [
        ("main", address("main"), vec![owner().address()]),
        ("hyper", address("hyper"), vec![owner().address()]),
    ];
    let service = signed_service_with(dir.path(), &safes).await;
    let stranger = alloy::primitives::Address::repeat_byte(0xee);
    let id = crate::chain::chain_id_for(&service.settings().machines["hyper"].chain).unwrap();
    crate::onboard::connected_safe::mark(
        &service.settings().state_dir(),
        id,
        address("hyper"),
        &[stranger],
    )
    .unwrap();
    let r = reads(vec![
        wallet("main", "base", Some(status("main", "base"))),
        wallet("hyper", "base", Some(status("hyper", "base"))),
    ]);
    let owned = ["main".to_string(), "hyper".to_string()];
    let given = std::future::ready((r, None));
    let parts = portal_snapshot::parts_from(&service, &owned, vec![], given).await;
    let sent = json!(parts.protection);
    let entry = |name: &str| {
        let rows = sent.as_array().unwrap();
        rows.iter().find(|w| w["name"] == name).unwrap().clone()
    };
    assert_eq!(entry("hyper")["not_confirmed"], true);
    assert!(entry("main").get("not_confirmed").is_none());
}
