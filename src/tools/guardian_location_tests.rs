//! DIA-3421 / DIA-3547 from chat: `configure_guardian` and the operator answer. Temporary state and
//! config; nothing reaches a chain.

use super::owner_chat_steps_tests::{NORTH, body, code, owner, sign, signed_service, stranger};
use super::write_tools::ConfigureGuardianArgs;
use alloy::primitives::Address;
use rmcp::handler::server::wrapper::Parameters;

fn args(
    guardian: Option<Address>,
    this_computer: Option<bool>,
    answer: Option<(String, String)>,
) -> Parameters<ConfigureGuardianArgs> {
    let (confirm, signature) = answer.unzip();
    Parameters(ConfigureGuardianArgs {
        machine: Some("north".into()),
        guardian_address: guardian,
        this_computer,
        confirm,
        signature,
        signer_address: None,
    })
}

fn config(dir: &std::path::Path) -> String {
    std::fs::read_to_string(dir.join("config.toml")).unwrap()
}

/// The config file the Service reloads from: the same Safe it was built with.
fn write_config(dir: &std::path::Path, svc: &super::Service) {
    let settings = svc.settings();
    std::fs::write(
        dir.join("config.toml"),
        format!(
            r#"[mcp]
position_index_db = "{db}"
audit_log = "{audit}"

[rpc_urls]
base = "{rpc}"

[safes.north]
chain = "base"
safe = "{NORTH:?}"
module = "0x00000000000000000000000000000000000000a0"
rootfile = "local:{root}/tests/fixtures/base_rootfile.toml"
default_context = true
"#,
            db = dir.join("t.db").display(),
            audit = dir.join("audit.jsonl").display(),
            rpc = settings.rpc_urls["base"].list()[0],
            root = env!("CARGO_MANIFEST_DIR"),
        ),
    )
    .unwrap();
}

/// Refusals come before any signature and save nothing; once a Safe is set up the move is the
/// owner's step, a stranger's signature saves nothing, and the owner's saves it.
#[tokio::test(flavor = "multi_thread")]
async fn keeping_the_guardian_on_another_device_is_the_owners_signed_choice() {
    let dir = tempfile::tempdir().unwrap();
    let svc = signed_service(dir.path()).await;
    write_config(dir.path(), &svc);
    // A key Orbit keeps here (its guardian) and a proposal key.
    let local_guardian = Address::repeat_byte(0x51);
    let proposal_key = Address::repeat_byte(0x52);
    std::fs::create_dir_all(dir.path().join("keystore")).unwrap();
    std::fs::write(
        dir.path().join("keystore/guardian.json"),
        format!("{{\"address\":\"{}\"}}", hex::encode(local_guardian)),
    )
    .unwrap();
    std::fs::create_dir_all(dir.path().join("proposer-keys")).unwrap();
    std::fs::write(
        dir.path().join("proposer-keys/base-north.json"),
        format!("{{\"address\":\"{proposal_key:?}\"}}"),
    )
    .unwrap();
    let before = config(dir.path());
    for (bad, want) in [
        (Address::ZERO, "guardian_zero"),
        (NORTH, "guardian_is_safe"),
        (local_guardian, "guardian_is_orbits"),
        (proposal_key, "guardian_is_orbits"),
    ] {
        let e = svc
            .configure_guardian(args(Some(bad), None, None))
            .await
            .unwrap_err();
        assert_eq!(code(&e), want, "{bad}");
        assert_eq!(config(dir.path()), before, "nothing written for {bad}");
    }
    // Both places at once, or neither: refused.
    for (g, here) in [(Some(Address::repeat_byte(0x77)), Some(true)), (None, None)] {
        let e = svc
            .configure_guardian(args(g, here, None))
            .await
            .unwrap_err();
        assert_eq!(code(&e), "conflicting_request");
    }
    // Already on this computer: nothing to sign, nothing written.
    let same = body(
        &svc.configure_guardian(args(None, Some(true), None))
            .await
            .unwrap(),
    );
    assert_eq!(same["changed"], false, "{same}");
    assert_eq!(config(dir.path()), before);

    let guardian = Address::repeat_byte(0x77);
    let asked = body(
        &svc.configure_guardian(args(Some(guardian), None, None))
            .await
            .unwrap(),
    );
    assert_eq!(asked["status"], "needs_owner_signature", "{asked}");
    let message = asked["message_to_sign"].as_str().unwrap();
    assert!(message.contains("another device"), "{message}");
    assert!(message.contains(&guardian.to_checksum(None)), "{message}");
    assert_eq!(config(dir.path()), before);
    let e = svc
        .configure_guardian(args(
            Some(guardian),
            None,
            Some((
                asked["confirm"].as_str().unwrap().into(),
                sign(&stranger(), message).await,
            )),
        ))
        .await
        .unwrap_err();
    assert_eq!(code(&e), "owner_signature_invalid", "{e:?}");
    assert_eq!(config(dir.path()), before);

    let asked = body(
        &svc.configure_guardian(args(Some(guardian), None, None))
            .await
            .unwrap(),
    );
    let done = body(
        &svc.configure_guardian(args(
            Some(guardian),
            None,
            Some((
                asked["confirm"].as_str().unwrap().into(),
                sign(&owner(), asked["message_to_sign"].as_str().unwrap()).await,
            )),
        ))
        .await
        .unwrap(),
    );
    assert_eq!(done["changed"], true, "{done}");
    assert_eq!(done["kept_on"], "another_device");
    // Its module isn't created yet: the setup batch adds the guardian, so nothing is staged and
    // there is no move to wait for (a created module: module_settings::checkout's guardian test).
    assert_eq!(done["safe_change"]["needed"], false, "{done}");
    let status: serde_json::Value = serde_json::from_str(
        &svc.get_onboarding_status(Parameters(crate::tools::OnboardingStatusArgs {
            detail: None,
            machine: Some("north".into()),
            chain: None,
        }))
        .await
        .unwrap()
        .content[0]
            .as_text()
            .unwrap()
            .text,
    )
    .unwrap();
    assert!(status.get("guardian_move").is_none(), "{status}");
    let written: toml::Value = toml::from_str(&config(dir.path())).unwrap();
    assert_eq!(
        written["safes"]["north"]["guardian_address"]
            .as_str()
            .unwrap(),
        guardian.to_checksum(None)
    );
    // The settings reloaded: Orbit now reads it as kept on another device.
    let settings = svc.settings();
    assert_eq!(
        crate::settings::guardian_kept(&settings.machines["north"], dir.path()),
        Some(crate::settings::GuardianKept::AnotherDevice)
    );
    // The same address again changes nothing and asks nothing.
    let same = body(
        &svc.configure_guardian(args(Some(guardian), None, None))
            .await
            .unwrap(),
    );
    assert_eq!(same["changed"], false, "{same}");

    // Check-then-write: the page gate sees no change and asks for no signature; the config
    // changes before the handler runs; the handler refuses and writes nothing.
    let page_body = serde_json::json!({
        "kept_on": "another_device",
        "guardian_address": guardian.to_checksum(None),
    });
    let gate = svc
        .page_owner_step("/api/settings/guardian/north", &page_body, "request")
        .await
        .unwrap();
    assert!(gate.is_none(), "no change, so no signature asked");
    write_config(dir.path(), &svc); // the declaration is gone: the guardian is back here
    svc.apply_refresh().await;
    let between = config(dir.path());
    let e = svc
        .move_guardian(
            "north",
            crate::tools::guardian_location::GuardianMove::AnotherDevice(guardian),
            crate::tools::guardian_location::Approval::NoChange,
        )
        .await
        .unwrap_err();
    assert_eq!(e.code, "confirmation_changed");
    assert_eq!(config(dir.path()), between, "nothing written");
    // A signature given for another starting point is refused the same way.
    let e = svc
        .move_guardian(
            "north",
            crate::tools::guardian_location::GuardianMove::AnotherDevice(guardian),
            crate::tools::guardian_location::Approval::Signed {
                declared_now: Some(Address::repeat_byte(0x78)),
            },
        )
        .await
        .unwrap_err();
    assert_eq!(e.code, "confirmation_changed");
    assert_eq!(config(dir.path()), between, "nothing written");
}

/// The operator step states where the guardian is kept: on this computer by default, created with
/// it; nothing here when every Safe keeps it on another device.
#[test]
fn the_operator_answer_says_where_the_guardian_is_kept() {
    use super::write_tools::guardian_answer;
    let g = Address::repeat_byte(0x33);
    let created = guardian_answer(Some(g), Some(g), false);
    assert_eq!(created["status"], "created");
    assert_eq!(created["kept_on"], "this_computer");
    assert_eq!(created["address"], g.to_checksum(None));
    let tell = created["tell_the_user"].as_str().unwrap();
    assert!(
        tell.contains("on this computer") && tell.contains("Settings"),
        "{tell}"
    );
    let existing = guardian_answer(None, Some(g), false);
    assert_eq!(existing["status"], "already_here");
    assert_eq!(existing["kept_on"], "this_computer");
    let elsewhere = guardian_answer(None, None, true);
    assert_eq!(elsewhere["status"], "not_created");
    assert_eq!(elsewhere["kept_on"], "another_device");
    assert!(elsewhere.get("address").is_none());
    for v in [&created, &elsewhere] {
        let t = v["tell_the_user"].as_str().unwrap();
        assert!(!t.contains('_') && !t.contains("guardian"), "{t}");
    }
}

/// Creating the agent's wallet makes no guardian key here when every Safe keeps it elsewhere; with
/// no Safe yet, or any Safe without one elsewhere, the default stands.
#[test]
fn only_a_guardian_kept_elsewhere_everywhere_skips_the_local_key() {
    use super::write_tools::guardian_kept_elsewhere;
    let dir = tempfile::tempdir().unwrap();
    let settings = |safes: &str| {
        let mut s: crate::settings::Settings = toml::from_str(&format!("[mcp]\n{safes}")).unwrap();
        s.state_dir = Some(dir.path().to_path_buf());
        s
    };
    let safe = |name: &str, guardian: Option<Address>| {
        format!(
            "[safes.{name}]\nchain = \"base\"\nsafe = \"{NORTH:?}\"\nmodule = \"0x00000000000000000000000000000000000000a0\"\n{}\n",
            guardian
                .map(|g| format!("guardian_address = \"{g:?}\""))
                .unwrap_or_default()
        )
    };
    let g = Address::repeat_byte(0x77);
    assert!(!guardian_kept_elsewhere(&settings("")));
    assert!(!guardian_kept_elsewhere(&settings(&safe("north", None))));
    assert!(guardian_kept_elsewhere(&settings(&safe("north", Some(g)))));
    assert!(!guardian_kept_elsewhere(&settings(&format!(
        "{}{}",
        safe("north", Some(g)),
        safe("south", None)
    ))));
}
