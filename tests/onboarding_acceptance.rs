//! Onboarding acceptance suite: the refusal paths of the onboarding flow, exercised
//! at the highest layer that runs headless. Fork-dependent halves run behind
//! `--ignored` in the e2e_* suites.

use orbit_mcp::truth::{ExposureDirection, Tri, nav_unknown_denial};

// ── a corrupted feed row ⇒ unknown; increases denied, exits still permitted ──

#[test]
fn corrupted_data_denies_increases_and_never_exits() {
    // The binding, at the single site that encodes it.
    let nav: Tri<u64> = Tri::unknown("feed row for USDC failed to parse");
    assert!(
        nav_unknown_denial(&nav, ExposureDirection::Increase).is_some(),
        "an increase on unmeasurable NAV must deny"
    );
    for exit_like in [ExposureDirection::Decrease, ExposureDirection::Neutral] {
        assert!(
            nav_unknown_denial(&nav, exit_like).is_none(),
            "an exit is NEVER blocked by a data defect ({exit_like:?})"
        );
    }
}

// ── an unreachable RPC ⇒ unknown, never a confident number ──────────────────

#[test]
fn an_unreachable_read_is_unknown_not_a_number() {
    // The conversion every site uses: the failure survives as the reason.
    let read: Result<u64, &str> = Err("connection refused");
    let t = Tri::from_result(read, "decimals()");
    assert!(t.is_unknown());
    assert!(t.why().unwrap().contains("connection refused"));
    assert_eq!(
        serde_json::to_string(&Tri::<bool>::unverifiable()).unwrap(),
        "\"unverifiable\"",
        "unknown renders as the sentinel, never as a fabricated value"
    );
}

// ── a mandate whose review rail cannot fire ⇒ refused at proposal ───────────

#[cfg(feature = "write")]
#[test]
fn a_dead_review_rail_is_refused_at_proposal() {
    use orbit_mcp::policy::profile::{Intent, Profile, RiskTier, coherence_check, derive};

    // $36.57 NAV with per_tx=1000, above_per_tx=500: a rail at 13.7× NAV that
    // could never fire.
    let mut m = derive(
        &Profile {
            intent: Intent::Yield,
            assets: vec!["USDC".into()],
            intended_deposit: "36.57".into(),
            risk: RiskTier::Cautious,
            // The debt question is answered explicitly; these fixtures are about
            // cap coherence.
            allow_debt: Some(false),
            no_review: false,
        },
        vec!["my-safe".into()],
        1,
    )
    .expect("the derived document is coherent by construction");
    m.global.caps.per_tx = "1000".into();
    if let Some(r) = &mut m.global.review {
        r.above_per_tx = "500".into();
    }

    let err = coherence_check(&m, "36.57").expect_err("27× NAV must be unproposable");
    assert!(err.to_string().contains("INCOHERENT"), "{err}");

    // The profile-derived rail can fire.
    let good = derive(
        &Profile {
            intent: Intent::Yield,
            assets: vec!["USDC".into()],
            intended_deposit: "50".into(),
            risk: RiskTier::Cautious,
            // The debt question is answered explicitly; these fixtures are about
            // cap coherence.
            allow_debt: Some(false),
            no_review: false,
        },
        vec!["my-safe".into()],
        1,
    )
    .unwrap();
    let above: f64 = good.global.review.unwrap().above_per_tx.parse().unwrap();
    assert!(
        above > 0.0 && above < 50.0,
        "the rail binds below the money"
    );
}

// ── a managed position with no exit path ⇒ composition refuses ──────────────

#[test]
fn a_position_without_an_exit_refuses_composition() {
    use orbit_mcp::compose::exit_coverage::exit_gaps_over;
    use orbit_mcp::instructions::library::ActionKind;

    let gaps = exit_gaps_over(
        vec![
            (
                "p-aave".to_string(),
                "aave.deposit.USDC",
                ActionKind::Management,
            ),
            (
                "p-aave".to_string(),
                "aave.account.USDC",
                ActionKind::Accounting,
            ),
        ]
        .into_iter(),
        &orbit_mcp::packages::provenance::MachineProvenance::default(),
    )
    .gaps;
    assert_eq!(gaps.len(), 1, "deposit-with-no-withdraw is a fund trap");
    assert_eq!(gaps[0].position_id, "p-aave");
}

// ── an ordering violation (compose before mandate) ⇒ refused, naming the stage ─

#[test]
fn composing_before_a_mandate_refuses_by_stage_name() {
    use orbit_mcp::onboarding::{Stage, StageFacts, require, status};

    // Packages installed; no mandate anywhere.
    let facts = StageFacts {
        chains: vec!["base".into()],
        identity_verified: Tri::Known(true),
        operator_key: Tri::Known(true),
        guardian_key: Tri::Known(true),
        discovery: Some(Tri::Known(true)),
        scope: Some(Tri::Known(true)),
        packages_installed: 1,
        feeds_authenticated: Tri::Known(true),
        venue_mandate_required: true,
        mandate_drafted: Tri::Known(false),
        ..Default::default()
    };
    let st = status("my-safe", &facts);
    let err = require(&st, Stage::MandateDrafted, "compose_root")
        .expect_err("U4 must be unwritable, not merely discouraged");
    assert!(err.contains("mandate_drafted"), "{err}");
    assert!(err.contains("policy precedes authorization"), "{err}");
}

// ── a second Orbit process ⇒ cannot start pollers or sign ───────────────────

#[test]
fn a_second_process_cannot_act() {
    use orbit_mcp::single_instance::acquire;

    let dir = tempfile::tempdir().unwrap();
    assert!(acquire(dir.path()).is_acting());
    std::fs::write(dir.path().join("kit.lock"), "1").unwrap(); // live pid, not ours
    let second = acquire(dir.path());
    assert!(
        !second.is_acting(),
        "each portfolio poller can sign CCTP claims; two acting instances is a \
         duplicate-signing condition"
    );
    assert!(second.boot_note().unwrap().contains("claim signing"));
}

// ── the seeded-secret redaction primitive, by VALUE pattern ─────────────────

/// The redaction primitive every outbound path routes through must match the
/// secret VALUE, not a filename pattern.
#[test]
fn redaction_matches_the_value_not_the_filename() {
    use orbit_mcp::redact;

    let seeded = "https://eth-mainnet.alchemyapi.io/v2/SEEDEDsecretKEY1234567890abcdef";
    let out = redact::url(seeded);
    assert!(
        !out.contains("SEEDEDsecretKEY1234567890abcdef"),
        "the secret VALUE must not survive: {out}"
    );
    // A private host is not shown (it can identify the endpoint, or be its
    // credential); diagnosis keeps a neutral label.
    assert!(!out.contains("alchemyapi.io"), "{out}");
    assert!(out.contains("[endpoint]"), "{out}");

    let q = "rpc failed: https://rpc.example.com/?apikey=sk_live_SEEDED123456";
    let out = redact::url(q);
    assert!(!out.contains("sk_live_SEEDED123456"), "{out}");
}

// ── the three human actions, and no more ────────────────────────────────────

/// The signing session is exactly three human acts (mandate signature, one
/// batch, funding); everything before it is actor `user`/`kit` local work.
#[test]
fn the_flow_has_exactly_three_signing_session_acts() {
    use orbit_mcp::onboarding::Stage;

    let owner_acts: Vec<&Stage> = Stage::ALL.iter().filter(|s| s.actor() == "owner").collect();
    assert_eq!(
        owner_acts.len(),
        2,
        "owner acts are the mandate signature and the ONE batch: {owner_acts:?}"
    );

    let funding: Vec<&Stage> = Stage::ALL
        .iter()
        .filter(|s| s.label() == "funded")
        .collect();
    assert_eq!(funding.len(), 1, "funding is the third human act, last");

    // Both owner acts and funding come after every kit stage: batch last,
    // funding after.
    let last_kit = Stage::ALL.iter().rposition(|s| s.actor() == "kit").unwrap();
    let first_owner = Stage::ALL
        .iter()
        .position(|s| s.actor() == "owner")
        .unwrap();
    assert!(
        last_kit < first_owner,
        "every kit stage precedes the signing session — the human is asked once, at the end"
    );
}
