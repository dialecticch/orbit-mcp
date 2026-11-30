//! Read surfaces show the limits that govern the others while a configured Safe has not started its setup.

use super::*;

/// `demo` is set up; `a-new` sorts first, is configured, and has not started its setup.
async fn ctx_with_unset_safe() -> PipelineCtx {
    let mut settings = crate::setup::requirements::tests_support::demo_settings(false);
    let dir = tempfile::tempdir().unwrap().keep();
    settings.state_dir = Some(dir.clone());
    let mut fresh = settings.machines["demo"].clone();
    fresh.rootfile = None;
    fresh.safe = Address::repeat_byte(9);
    settings.machines.insert("a-new".into(), fresh);
    let path = dir.join("mandates").join("global.toml");
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(
        &path,
        "[mandate]\nschema = \"g1\"\nversion = 2\nsafes = [\"demo\"]\n\
         [global.cadence]\nmax_actions_per_hour = 4\nmax_actions_per_day = 20\n\
         [global.caps]\nper_tx = \"500\"\ndaily_deployment = \"2000\"\n\
         [global.review]\nmode = \"veto_window\"\nabove_per_tx = \"100\"\nabove_daily = \"500\"\n",
    )
    .unwrap();
    crate::setup::requirements::tests_support::offline_pipeline_ctx_with_global(&settings, path)
        .await
}

#[tokio::test]
async fn owner_surfaces_show_the_limits_while_a_new_safe_is_unset() {
    let ctx = ctx_with_unset_safe().await;
    assert_eq!(
        ctx.mandates.configured_safes().first().map(String::as_str),
        Some("a-new"),
        "the fixture must put the unset Safe first"
    );
    let stamp = fleet_governance(&ctx).expect("the signed limits govern the set-up fleet");
    assert_eq!(stamp.schema, "g1");
    assert_eq!(stamp.version, 2);
    let limits = crate::owner::agent_state::limits(&ctx).expect("the Agent page shows the limits");
    assert_eq!(limits["per_action"], "500");
    assert!(
        crate::owner::agent_state::actions_today(&ctx, chrono::Utc::now().timestamp()).is_some()
    );
}

/// Once the new Safe's setup may have run, the fleet is mixed and the
/// surfaces report no single governance.
#[tokio::test]
async fn a_mixed_fleet_still_shows_no_single_governance() {
    let ctx = ctx_with_unset_safe().await;
    let record = crate::onboard::zero_root_update::binding_path(&ctx.settings.state_dir(), "a-new");
    std::fs::create_dir_all(record.parent().unwrap()).unwrap();
    std::fs::write(record, b"{}").unwrap();
    assert!(fleet_governance(&ctx).is_none());
    assert!(crate::owner::agent_state::limits(&ctx).is_none());
}
