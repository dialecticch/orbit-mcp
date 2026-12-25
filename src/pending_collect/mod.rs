//! Request-then-collect exits, tracked generically. The curator-signed
//! package names which verbs start an exit and which verb collects it
//! (`packages::async_actions`); this module keeps the local record (`store`)
//! and decides which state a position is in. Orbit knows no protocol here.
//! The readiness probe (write builds) is in `probe`.

#[cfg(feature = "write")]
pub mod probe;
pub mod store;

/// Fixture for `probe::note_execution`'s tests: a passthrough to the shared
/// `packages::test_support` async-request package. `POS` is its position id,
/// over `tests/fixtures/base_rootfile.toml`.
#[cfg(test)]
pub mod test_support {
    pub const POS: &str = "139413950872178327618780794029720272648";

    pub fn install_async_fixture(s: &crate::settings::Settings) {
        crate::packages::test_support::install_async_request_package(s.registry_dir(), "demo");
    }

    /// A JSON-RPC stub for the probe's `eth_call`: `ok` answers every call,
    /// `revert` reverts WITH data, `down` fails with a provider error that
    /// carries none (the shape makinax hands back as `Ok(success: false)`).
    pub async fn stub_rpc(mode: &'static str) -> String {
        use axum::Json;
        use serde_json::{Value, json};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/", listener.local_addr().unwrap());
        let handler = move |Json(req): Json<Value>| async move {
            let id = req["id"].clone();
            let ok = |r: Value| Json(json!({"jsonrpc":"2.0","id":id,"result":r}));
            let err = |e: Value| Json(json!({"jsonrpc":"2.0","id":req["id"],"error":e}));
            match req["method"].as_str().unwrap_or_default() {
                "eth_chainId" => ok(json!("0x2105")),
                "eth_blockNumber" => ok(json!("0x10")),
                "eth_estimateGas" => ok(json!("0x5208")),
                "eth_call" => match mode {
                    "ok" => ok(json!(format!("0x{}", "00".repeat(64)))),
                    "revert" => {
                        err(json!({"code":3,"message":"execution reverted","data":"0xdeadbeef"}))
                    }
                    _ => err(json!({"code":-32000,"message":"upstream unavailable"})),
                },
                other => err(json!({"code":-32601,"message":format!("unexpected {other}")})),
            }
        };
        tokio::spawn(async move {
            axum::serve(
                listener,
                axum::Router::new().route("/", axum::routing::post(handler)),
            )
            .await
            .unwrap();
        });
        url
    }
}

use serde::{Deserialize, Serialize};

pub use store::{PendingCollect, PendingCollectStore};

use crate::packages::{
    async_actions::{self, PositionDeclaration},
    registry::InstalledPackage,
};
use crate::portfolio::PortfolioDoc;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CollectState {
    None,
    Pending,
    Ready,
    Unknown,
}

/// What simulating the declared collect verb said.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProbeOutcome {
    Succeeds,
    Reverts,
    /// No simulation could be run: provider error, no operator, the verb is not
    /// in the root, or the call could not be built.
    CannotRun,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CollectStatus {
    pub state: CollectState,
    /// The owner's sentence, relayed as it stands (owner_words covers it).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status_for_the_user: Option<String>,
    /// The agent's instruction, only when `ready`. Never relayed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next: Option<String>,
}

/// The one mapping. With a local record the probe decides (and a probe that
/// could not run is `unknown`, never `ready` or `none`). Without one, only a
/// HELD position whose collect succeeds is `ready` (a lost record is
/// recovered); anything else is `none`, since nothing says a withdrawal exists.
pub fn state_for(has_record: bool, held: bool, probe: Option<ProbeOutcome>) -> CollectState {
    match (has_record, probe) {
        (true, Some(ProbeOutcome::Succeeds)) => CollectState::Ready,
        (true, Some(ProbeOutcome::Reverts)) => CollectState::Pending,
        (true, Some(ProbeOutcome::CannotRun) | None) => CollectState::Unknown,
        (false, Some(ProbeOutcome::Succeeds)) if held => CollectState::Ready,
        (false, _) => CollectState::None,
    }
}

/// The owner's words. How long settling takes is up to the protocol, so the
/// sentence never names a time.
pub fn words(state: CollectState, label: &str) -> Option<String> {
    match state {
        CollectState::None => None,
        CollectState::Pending => Some(format!(
            "Your {label} withdrawal is being processed. This can take a few days."
        )),
        CollectState::Ready => Some(format!("Your {label} withdrawal is ready to collect.")),
        CollectState::Unknown => Some(format!(
            "We couldn't check your {label} withdrawal just now."
        )),
    }
}

/// Said beside a waiting withdrawal that pays the lower of two values: the position is still shown
/// at today's price. Words only, the shown value stays as it is.
pub const MAY_PAY_LESS: &str =
    "Its value is shown at today's price. You may be paid less than that.";

/// Adds [`MAY_PAY_LESS`] while the withdrawal waits. In every other state nothing is added.
pub fn with_lower_value_note(
    mut status: CollectStatus,
    pays_the_lower_value: bool,
) -> CollectStatus {
    if pays_the_lower_value
        && status.state == CollectState::Pending
        && let Some(s) = status.status_for_the_user.as_mut()
    {
        s.push(' ');
        s.push_str(MAY_PAY_LESS);
    }
    status
}

fn next_hint(collect_action: &str) -> String {
    format!(
        "The withdrawal can be collected now. Offer to collect it: simulate_action, then \
         execute_action, with call {{\"kind\":\"manage_position\",\"mgmt_action\":{}}}.",
        serde_json::to_string(collect_action).unwrap_or_default()
    )
}

pub fn status(state: CollectState, label: &str, collect_action: Option<&str>) -> CollectStatus {
    CollectStatus {
        state,
        status_for_the_user: words(state, label),
        next: match (state, collect_action) {
            (CollectState::Ready, Some(a)) => Some(next_hint(a)),
            _ => None,
        },
    }
}

/// What an executed verb does to the local record.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Transition {
    Record(PendingCollect),
    Clear(String),
    Nothing,
}

pub fn transition(
    decl: Option<&PositionDeclaration<'_>>,
    position_id: &str,
    verb: &str,
    now: i64,
) -> Transition {
    let Some(d) = decl else {
        return Transition::Nothing;
    };
    if let Some(pair) = async_actions::pair_for_request(d.actions, d.instruction_key, verb) {
        return Transition::Record(PendingCollect {
            position_id: position_id.into(),
            instruction_key: d.instruction_key.into(),
            request_verb: verb.into(),
            collect_verb: pair.collect.clone(),
            requested_unix: now,
        });
    }
    if async_actions::pair_for_collect(d.actions, d.instruction_key, verb).is_some() {
        return Transition::Clear(position_id.into());
    }
    Transition::Nothing
}

/// The curator's `label` var for a position on this chain, from an installed
/// package that GOVERNS it (`governors`, the position's entry in the machine's
/// provenance). A package that merely declares the position never names it.
/// Any governing package counts, with or without a declared exit.
pub fn curator_label<'a>(
    installed: &'a [InstalledPackage],
    governors: &[crate::packages::provenance::PackageRef],
    chain_id: u64,
    position_id: &str,
) -> Option<&'a str> {
    let (_, pos) = async_actions::position_for(
        installed
            .iter()
            .filter(|p| governors.iter().any(|g| g.package_id == p.package_id)),
        chain_id,
        position_id,
    )?;
    pos.vars.get("label").and_then(|v| v.as_str())
}

/// A package position is named by its GOVERNING curator's label (for example
/// "Apple"), never by the on-chain qualified name. A `display_label` already
/// set (linked pairs) is kept. `provenance` is the machine's (`None`: nothing
/// governs, nothing is named).
pub fn apply_curator_labels(
    doc: &mut PortfolioDoc,
    installed: &[InstalledPackage],
    provenance: Option<&crate::packages::provenance::MachineProvenance>,
    chain_id: u64,
) {
    let Some(prov) = provenance else {
        return;
    };
    for p in doc
        .positions
        .iter_mut()
        .filter(|p| p.display.display_label.is_none())
    {
        let governors = prov.governors_of(&p.position_id);
        if let Some(label) = curator_label(installed, governors, chain_id, &p.position_id) {
            p.display.display_label = Some(label.to_string());
        }
    }
}

/// `get_onboarding_status`'s `async_actions` value: one row per position whose
/// state is not `none`, or `None` when there is nothing to say.
pub fn rows_for_status(doc: &PortfolioDoc) -> Option<serde_json::Value> {
    let rows: Vec<serde_json::Value> = doc
        .positions
        .iter()
        .filter_map(|p| {
            let c = p.display.collect.as_ref()?;
            (c.state != CollectState::None).then(|| {
                serde_json::json!({
                    "position_id": p.position_id,
                    "state": c.state,
                    "status_for_the_user": c.status_for_the_user,
                    "next": c.next,
                })
            })
        })
        .collect();
    (!rows.is_empty()).then(|| serde_json::json!({ "positions": rows }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::packages::{registry::InstalledPackage, test_support::*};

    fn installed() -> Vec<InstalledPackage> {
        let mut v = demo_manifest("dialectic/made-up", None);
        v["async_actions"] = serde_json::json!({ "morpho-vault-v1": [{ "request": ["ask_out"], "collect": "take_out" }] });
        v["directions"] = serde_json::json!({ "take_out": "decrease" });
        sign_manifest(&mut v, VECTORS_KEY);
        let manifest: crate::packages::PackageManifest = serde_json::from_value(v).unwrap();
        vec![InstalledPackage {
            package_id: manifest.package_id.clone(),
            version: "1.0.0".into(),
            installed_at_unix: 0,
            api_key: None,
            manifest,
            content_hash: None,
            signed_manifest: None,
        }]
    }

    fn doc(positions: serde_json::Value) -> PortfolioDoc {
        serde_json::from_value(serde_json::json!({"machine":"demo","chain":"base","as_of":"2026-10-05T00:00:00Z",
            "block":1,"data_age_seconds":0,"nav":{"amount":"10","currency":"USDC","decimals":6},
            "idle_balances":[],"positions":positions,
            "guardrails":{"operating_mode":"OPEN","max_swap_loss_bps":0,"paused":false,"suspended":false,
                "max_pos_increase_loss_bps":0,"max_pos_decrease_loss_bps":0,"instr_cooldown_s":0,"root":"0x0",
                "root_matches_local_rootfile":true},
            "bridges_in_flight":[],"warnings":[]})).unwrap()
    }

    fn position(pid: &str) -> serde_json::Value {
        serde_json::json!({"position_id":pid,"label":"made.look.T","description":"from the rootfile",
            "value":"1","is_debt":false,"group_id":"0","last_accounted_block":1})
    }

    #[test]
    fn the_state_follows_the_record_and_the_probe() {
        // `CollectState::None` is not glob-imported: it would shadow `Option::None`,
        // and bare `None` here means "no probe ran".
        use CollectState::{Pending, Ready, Unknown};
        use ProbeOutcome::*;
        assert_eq!(state_for(true, true, Some(Succeeds)), Ready);
        assert_eq!(state_for(true, false, Some(Reverts)), Pending);
        assert_eq!(state_for(true, true, Some(CannotRun)), Unknown);
        assert_eq!(state_for(true, true, None), Unknown);
        assert_eq!(
            state_for(false, true, Some(Succeeds)),
            Ready,
            "a lost record is recovered"
        );
        assert_eq!(state_for(false, true, Some(Reverts)), CollectState::None);
        assert_eq!(state_for(false, true, Some(CannotRun)), CollectState::None);
        assert_eq!(state_for(false, false, None), CollectState::None);
    }

    #[test]
    fn the_words_are_plain_and_promise_no_time() {
        assert_eq!(words(CollectState::None, "Apple"), None);
        assert_eq!(
            words(CollectState::Pending, "Apple").unwrap(),
            "Your Apple withdrawal is being processed. This can take a few days."
        );
        assert_eq!(
            words(CollectState::Ready, "Apple").unwrap(),
            "Your Apple withdrawal is ready to collect."
        );
        assert_eq!(
            words(CollectState::Unknown, "Apple").unwrap(),
            "We couldn't check your Apple withdrawal just now."
        );
        for s in [
            CollectState::Pending,
            CollectState::Ready,
            CollectState::Unknown,
        ] {
            let text = words(s, "Apple").unwrap();
            assert!(
                crate::onboard::owner_words::jargon(&text, &[]).is_empty(),
                "{text}"
            );
            assert!(
                !text.chars().any(|c| c.is_ascii_digit()),
                "no time promise: {text}"
            );
        }
    }

    #[test]
    fn only_a_waiting_withdrawal_says_that_it_may_pay_less() {
        use CollectState::{Pending, Ready, Unknown};
        let said = |state, lower| {
            with_lower_value_note(status(state, "Apple", None), lower)
                .status_for_the_user
                .unwrap()
        };
        let waiting = said(Pending, true);
        assert_eq!(
            waiting,
            "Your Apple withdrawal is being processed. This can take a few days. Its value is \
             shown at today's price. You may be paid less than that."
        );
        assert!(crate::onboard::owner_words::jargon(&waiting, &[]).is_empty());
        assert_eq!(said(Pending, false), words(Pending, "Apple").unwrap());
        for state in [Ready, Unknown] {
            assert_eq!(said(state, true), words(state, "Apple").unwrap());
        }
        let nothing = with_lower_value_note(status(CollectState::None, "Apple", None), true);
        assert_eq!(nothing.status_for_the_user, None);
    }

    #[test]
    fn next_appears_only_when_ready_and_is_never_relayed_text() {
        let ready = status(CollectState::Ready, "Apple", Some("made.take_out.Apple"));
        assert!(
            ready
                .next
                .as_deref()
                .unwrap()
                .contains("\"made.take_out.Apple\"")
        );
        assert!(
            status(CollectState::Pending, "Apple", Some("made.take_out.Apple"))
                .next
                .is_none()
        );
        assert!(status(CollectState::Ready, "Apple", None).next.is_none());
        let v = serde_json::json!({ "positions": [{ "collect": ready }] });
        let relayed: Vec<String> = crate::onboard::owner_words::user_fields(&v)
            .into_iter()
            .map(|(p, _)| p)
            .collect();
        assert_eq!(
            relayed,
            vec![".positions[0].collect.status_for_the_user".to_string()]
        );
    }

    #[test]
    fn a_declared_request_records_its_collect_and_the_collect_clears() {
        let pkgs = installed();
        let decl =
            crate::packages::async_actions::declaration_for(&pkgs, 8453, "dialectic/made-up-pos-a");
        assert_eq!(
            transition(decl.as_ref(), "dialectic/made-up-pos-a", "ask_out", 7),
            Transition::Record(PendingCollect {
                position_id: "dialectic/made-up-pos-a".into(),
                instruction_key: "morpho-vault-v1".into(),
                request_verb: "ask_out".into(),
                collect_verb: "take_out".into(),
                requested_unix: 7
            })
        );
        assert_eq!(
            transition(decl.as_ref(), "dialectic/made-up-pos-a", "take_out", 7),
            Transition::Clear("dialectic/made-up-pos-a".into())
        );
        assert_eq!(
            transition(decl.as_ref(), "dialectic/made-up-pos-a", "put_in", 7),
            Transition::Nothing
        );
        assert_eq!(transition(None, "x", "ask_out", 7), Transition::Nothing);
    }

    #[test]
    fn a_package_position_is_named_by_its_curator_label() {
        let mut d = doc(serde_json::json!([
            position("dialectic/made-up-pos-a"),
            position("not-a-package-position")
        ]));
        let pkgs = installed();
        let prov = crate::packages::provenance::build(8453, &[], &pkgs);
        apply_curator_labels(&mut d, &pkgs, Some(&prov), 8453);
        assert_eq!(
            d.positions[0].display.display_label.as_deref(),
            Some("Vault A")
        );
        assert_eq!(d.positions[1].display.display_label, None);
        let mut kept = doc(serde_json::json!([position("dialectic/made-up-pos-a")]));
        kept.positions[0].display.display_label = Some("Linked pair".into());
        apply_curator_labels(&mut kept, &pkgs, Some(&prov), 8453);
        assert_eq!(
            kept.positions[0].display.display_label.as_deref(),
            Some("Linked pair")
        );
    }

    /// `curator_label` does not require a declared async exit: a package with no
    /// `async_actions` still carries a `label` var that reaches `display_label`.
    #[test]
    fn a_package_position_with_no_declared_exit_is_still_named_by_its_curator_label() {
        let mut v = demo_manifest("dialectic/no-exits", None);
        sign_manifest(&mut v, VECTORS_KEY);
        let manifest: crate::packages::PackageManifest = serde_json::from_value(v).unwrap();
        assert!(
            manifest.async_actions.is_empty(),
            "fixture must declare no async_actions at all"
        );
        let pkgs = vec![InstalledPackage {
            package_id: manifest.package_id.clone(),
            version: "1.0.0".into(),
            installed_at_unix: 0,
            api_key: None,
            manifest,
            content_hash: None,
            signed_manifest: None,
        }];
        let prov = crate::packages::provenance::build(8453, &[], &pkgs);
        assert_eq!(
            curator_label(
                &pkgs,
                prov.governors_of("dialectic/no-exits-pos-a"),
                8453,
                "dialectic/no-exits-pos-a"
            ),
            Some("Vault A")
        );
        let mut d = doc(serde_json::json!([position("dialectic/no-exits-pos-a")]));
        apply_curator_labels(&mut d, &pkgs, Some(&prov), 8453);
        assert_eq!(
            d.positions[0].display.display_label.as_deref(),
            Some("Vault A")
        );
    }

    /// Only a GOVERNING package names a position: when provenance says another
    /// package governs it, the declaring package's label is not shown; with no
    /// provenance nothing is named.
    #[test]
    fn a_package_that_does_not_govern_the_position_never_names_it() {
        let pkgs = installed();
        let mut prov = crate::packages::provenance::MachineProvenance::default();
        prov.governors.insert(
            "dialectic/made-up-pos-a".into(),
            vec![crate::packages::provenance::PackageRef {
                package_id: "someone/else".into(),
                has_feed: false,
                directions: Default::default(),
                egress: vec![],
            }],
        );
        let mut d = doc(serde_json::json!([position("dialectic/made-up-pos-a")]));
        apply_curator_labels(&mut d, &pkgs, Some(&prov), 8453);
        assert_eq!(d.positions[0].display.display_label, None);
        apply_curator_labels(&mut d, &pkgs, None, 8453);
        assert_eq!(d.positions[0].display.display_label, None);
    }

    #[test]
    fn the_status_rows_list_only_positions_with_something_to_say() {
        let mut d = doc(serde_json::json!([
            position("a"),
            position("b"),
            position("c")
        ]));
        d.positions[0].display.collect = Some(status(
            CollectState::Ready,
            "Apple",
            Some("made.take_out.Apple"),
        ));
        d.positions[1].display.collect = Some(status(CollectState::None, "Tesla", None));
        let rows = rows_for_status(&d).unwrap();
        assert_eq!(rows["positions"].as_array().unwrap().len(), 1);
        assert_eq!(rows["positions"][0]["position_id"], "a");
        assert_eq!(rows["positions"][0]["state"], "ready");
        assert_eq!(
            rows["positions"][0]["status_for_the_user"],
            "Your Apple withdrawal is ready to collect."
        );
        let quiet = doc(serde_json::json!([position("a")]));
        assert!(rows_for_status(&quiet).is_none());
    }
}
