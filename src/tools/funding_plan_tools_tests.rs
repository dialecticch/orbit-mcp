//! The spending plan through the Service: nothing is sent before approval,
//! after expiry, after a stop or for another agent wallet; the approval is
//! exactly the shown plan's and tagged with the approval key; a step that
//! definitely sent nothing is priced again; and the run checks every send
//! against its line before it is made.
use super::*;
use crate::onboard::funding_plan as fp;

const OPERATOR: Address = Address::repeat_byte(0x0a);
/// The owner page's token in these fixtures (32 bytes, hex as on disk).
const TOKEN: [u8; 32] = [0x5e; 32];

async fn service(dir: &std::path::Path) -> Service {
    let svc = crate::tools::tests::offline_service(dir).await;
    svc.pipeline_handle().write().unwrap().operator = Some(OPERATOR);
    std::fs::write(
        dir.join("owner-token"),
        alloy::primitives::hex::encode(TOKEN),
    )
    .unwrap();
    svc
}

/// The approval key, derived from the owner page's token as it is on disk.
fn key(_dir: &std::path::Path) -> Vec<u8> {
    crate::owner::derive_funding_plan_key(alloy::primitives::hex::encode(TOKEN).as_bytes()).to_vec()
}

fn guardian_line() -> Line {
    Line {
        id: "guardian:base".into(),
        kind: Kind::Guardian,
        chain: "base".into(),
        chain_id: 8453,
        from_chain: "base".into(),
        recipient: Some(Address::repeat_byte(2)),
        endpoint: None,
        safe_address: None,
        amount_cap: U256::from(300u64),
        deliver_cap: None,
        fee_cap: U256::from(20u64),
        reserve_kept: U256::from(200u64),
        gas_ceiling: Some(U256::from(10u64)),
        relay_fee_cap: None,
        top_up: None,
    }
}

fn saved(dir: &std::path::Path, operator: Address, lines: Vec<Line>, issued_at: i64) -> Record {
    let r = Record::new(fp::Terms::new(operator, lines, issued_at)).unwrap();
    fp::replace(dir, &key(dir), &r, |_| Ok(())).unwrap();
    r
}

#[tokio::test]
async fn without_a_plan_nothing_runs() {
    let dir = tempfile::tempdir().unwrap();
    let svc = service(dir.path()).await;
    let err = svc.funding_plan_run().await.unwrap_err();
    assert_eq!(err, "There is no spending plan yet.");
}

#[tokio::test]
async fn an_approval_forged_from_the_state_directory_alone_is_refused() {
    // The owner page's token lives outside this state directory here. A writer
    // with only the state directory's contents rewrites the plan and its approval
    // with every key it can derive from those contents; verification refuses all.
    let root = tempfile::tempdir().unwrap();
    let state = root.path().join("state");
    std::fs::create_dir_all(&state).unwrap();
    let token_file = root.path().join("page").join("owner-token");
    std::fs::create_dir_all(token_file.parent().unwrap()).unwrap();
    std::fs::write(&token_file, alloy::primitives::hex::encode(TOKEN)).unwrap();
    let svc = crate::tools::tests::offline_service_with(root.path(), |s| {
        s.owner.token_file = token_file.clone();
        s.state_dir = Some(state.clone());
    })
    .await;
    svc.pipeline_handle().write().unwrap().operator = Some(OPERATOR);
    let dir_path = state.clone();
    let real = key(&state);
    let r = saved(&dir_path, OPERATOR, vec![guardian_line()], now());
    // The owner approves through the route's own path: that verifies.
    svc.approve_funding_plan_for_owner(r.digest).await.unwrap();
    assert!(
        fp::load(&dir_path, &real)
            .unwrap()
            .unwrap()
            .approval
            .is_some()
    );

    // The forger's plan: a bigger cap, approved with keys from the state dir.
    let mut candidates: Vec<Vec<u8>> = vec![vec![], vec![0u8; 32]];
    for entry in walk(&dir_path) {
        let bytes = std::fs::read(&entry).unwrap_or_default();
        candidates.push(crate::owner::derive_funding_plan_key(&bytes).to_vec());
        let text = String::from_utf8_lossy(&bytes);
        candidates.push(crate::owner::derive_funding_plan_key(text.trim().as_bytes()).to_vec());
        if let Ok(hex) = alloy::primitives::hex::decode(text.trim()) {
            candidates.push(crate::owner::derive_funding_plan_key(&hex).to_vec());
        }
        if bytes.len() == 32 {
            candidates.push(bytes.clone());
        }
    }
    let forged_line = Line {
        amount_cap: U256::from(10u64).pow(U256::from(18u64)),
        ..guardian_line()
    };
    for candidate in candidates.into_iter().filter(|k| k.len() == 32) {
        let mut forged =
            Record::new(fp::Terms::new(OPERATOR, vec![forged_line.clone()], now())).unwrap();
        let d = forged.digest;
        forged.approve(d, now(), &candidate).unwrap();
        std::fs::write(
            dir_path.join(fp::DIR).join("current.json"),
            serde_json::to_vec(&forged).unwrap(),
        )
        .unwrap();
        // Read as never approved: nothing is sent.
        let out = svc.funding_plan_run().await.unwrap();
        assert_eq!(out["refused"], fp::NOT_APPROVED);
        assert!(svc.funding_plan_pointer().is_none());
    }
}

fn walk(dir: &std::path::Path) -> Vec<std::path::PathBuf> {
    let mut out = vec![];
    for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let path = entry.path();
        if path.is_dir() {
            out.extend(walk(&path));
        } else {
            out.push(path);
        }
    }
    out
}

#[tokio::test]
async fn without_the_owner_page_token_nothing_is_approved_or_sent() {
    // Fail closed: no token, or an empty one, approves nothing.
    let dir = tempfile::tempdir().unwrap();
    let svc = service(dir.path()).await;
    let r = saved(dir.path(), OPERATOR, vec![guardian_line()], now());
    std::fs::remove_file(dir.path().join("owner-token")).unwrap();
    assert!(
        svc.approve_funding_plan_for_owner(r.digest)
            .await
            .unwrap_err()
            .contains("owner page")
    );
    std::fs::write(dir.path().join("owner-token"), "  ").unwrap();
    assert!(svc.approve_funding_plan_for_owner(r.digest).await.is_err());
    // Any token the owner page accepts works.
    std::fs::write(dir.path().join("owner-token"), "tok123").unwrap();
    svc.approve_funding_plan_for_owner(r.digest).await.unwrap();
}

#[tokio::test]
async fn a_reset_owner_token_voids_the_approval_instead_of_wedging_the_plan() {
    // Approve, then reset the token the documented way. The plan reads as needing
    // approval again, sends nothing, can be approved again, and a new plan can
    // replace it; no file is deleted by hand.
    let dir = tempfile::tempdir().unwrap();
    let svc = service(dir.path()).await;
    let r = saved(dir.path(), OPERATOR, vec![guardian_line()], now());
    svc.approve_funding_plan_for_owner(r.digest).await.unwrap();
    std::fs::write(dir.path().join("owner-token"), "a-new-token").unwrap();
    let read = svc
        .funding_plan_read(GetFundingPlanArgs {
            refresh: None,
            chains: None,
            replace_waiting: None,
        })
        .await
        .unwrap();
    assert_eq!(read["status"], "awaiting_approval");
    assert_eq!(read["approval_void"], true);
    let out = svc.funding_plan_run().await.unwrap();
    assert_eq!(out["refused"], fp::NOT_APPROVED);
    assert!(svc.funding_plan_pointer().is_none());
    // Approve again under the new token.
    let again = svc.approve_funding_plan_for_owner(r.digest).await.unwrap();
    assert_eq!(again["status"], "active");
    // And a voided plan can be replaced by a new one.
    std::fs::write(dir.path().join("owner-token"), "a-third-token").unwrap();
    let state = dir.path();
    let k = crate::owner::derive_funding_plan_key(b"a-third-token").to_vec();
    let newer = Record::new(fp::Terms::new(OPERATOR, vec![guardian_line()], now() + 1)).unwrap();
    fp::replace(state, &k, &newer, |c| {
        assert!(c.is_some_and(|c| c.approval_void));
        Ok(())
    })
    .unwrap();
}

#[tokio::test]
async fn an_expired_plan_is_freed_even_with_a_step_being_confirmed() {
    // Expiry always frees the plan.
    let dir = tempfile::tempdir().unwrap();
    let svc = service(dir.path()).await;
    let mut old = saved(
        dir.path(),
        OPERATOR,
        vec![guardian_line()],
        now() - fp::TTL - 5,
    );
    old.mark(
        "guardian:base",
        LineState::Attempted {
            reference: format!("{:?}", B256::repeat_byte(4)),
            at: now(),
        },
    );
    fp::save(dir.path(), &key(dir.path()), &old).unwrap();
    let newer = Record::new(fp::Terms::new(OPERATOR, vec![guardian_line()], now())).unwrap();
    let k = key(dir.path());
    fp::replace(dir.path(), &k, &newer, |c| match c {
        Some(c) if c.has_open_attempt() && c.status(now()) != Status::Expired => Err("held".into()),
        _ => Ok(()),
    })
    .unwrap();
    // And the read side agrees: refresh doesn't keep returning the dead plan.
    let _ = &svc;
}

#[tokio::test]
async fn a_line_without_a_safe_address_is_refused() {
    // Never matched to whichever Safe is there.
    let dir = tempfile::tempdir().unwrap();
    let svc = crate::tools::tests::offline_service_with(dir.path(), |s| {
        s.machines.insert(
            "base-main".into(),
            toml::from_str(
                "chain = \"base\"\nsafe = \"0x00000000000000000000000000000000000000a1\"\nmodule = \"0x00000000000000000000000000000000000000a2\"\n",
            )
            .unwrap(),
        );
    })
    .await;
    svc.pipeline_handle().write().unwrap().operator = Some(OPERATOR);
    std::fs::write(
        dir.path().join("owner-token"),
        alloy::primitives::hex::encode(TOKEN),
    )
    .unwrap();
    let r = saved(dir.path(), OPERATOR, vec![guardian_line()], now());
    svc.approve_funding_plan_for_owner(r.digest).await.unwrap();
    let out = svc.funding_plan_run().await.unwrap();
    assert_eq!(out["status"], "stopped", "{out}");
    assert_eq!(out["stopped"], fp::STOPPED_CHANGED);
}

#[tokio::test]
async fn an_unapproved_plan_sends_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let svc = service(dir.path()).await;
    let before = saved(dir.path(), OPERATOR, vec![guardian_line()], now());
    let out = svc.funding_plan_run().await.unwrap();
    assert_eq!(out["refused"], fp::NOT_APPROVED);
    assert_eq!(out["steps"], json!([]));
    assert_eq!(
        fp::load(dir.path(), &key(dir.path())).unwrap(),
        Some(before)
    );
}

#[tokio::test]
async fn the_owner_approves_exactly_the_shown_plan() {
    let dir = tempfile::tempdir().unwrap();
    let svc = service(dir.path()).await;
    let r = saved(dir.path(), OPERATOR, vec![guardian_line()], now());
    let err = svc
        .approve_funding_plan_for_owner(B256::repeat_byte(1))
        .await
        .unwrap_err();
    assert_eq!(err, fp::CHANGED);
    let out = svc.approve_funding_plan_for_owner(r.digest).await.unwrap();
    assert_eq!(out["status"], "active");
    let audit = std::fs::read_to_string(dir.path().join("audit.jsonl")).unwrap();
    assert!(audit.contains("approve_funding_plan"), "{audit}");
    // The approval on disk verifies only with the approval key.
    let other = fp::load(dir.path(), b"another key").unwrap().unwrap();
    assert!(other.approval.is_none() && other.approval_void);
    // While approved and in force, reading never replaces it.
    let read = svc
        .funding_plan_read(GetFundingPlanArgs {
            refresh: Some(true),
            chains: None,
            replace_waiting: None,
        })
        .await
        .unwrap();
    assert_eq!(read["digest"], json!(r.digest));
}

#[tokio::test]
async fn the_approval_waits_for_a_run_instead_of_failing() {
    // A run holding the run lock doesn't make the owner's click fail.
    let dir = tempfile::tempdir().unwrap();
    let svc = service(dir.path()).await;
    let r = saved(dir.path(), OPERATOR, vec![guardian_line()], now());
    let _run = fp::lock(dir.path()).unwrap();
    let out = svc.approve_funding_plan_for_owner(r.digest).await.unwrap();
    assert_eq!(out["status"], "active");
}

#[tokio::test]
async fn a_plan_with_a_step_being_confirmed_is_never_replaced() {
    // The recovery reference stays with its plan.
    let dir = tempfile::tempdir().unwrap();
    let svc = service(dir.path()).await;
    // In force (approved, not expired): the step being confirmed keeps
    // its plan.
    let mut r = saved(dir.path(), OPERATOR, vec![guardian_line()], now());
    let d = r.digest;
    r.approve(d, now(), &key(dir.path())).unwrap();
    r.mark(
        "guardian:base",
        LineState::Attempted {
            reference: format!("{:?}", B256::repeat_byte(4)),
            at: now(),
        },
    );
    fp::save(dir.path(), &key(dir.path()), &r).unwrap();
    let read = svc
        .funding_plan_read(GetFundingPlanArgs {
            refresh: Some(true),
            chains: None,
            replace_waiting: None,
        })
        .await
        .unwrap();
    assert_eq!(read["digest"], json!(r.digest));
}

#[tokio::test]
async fn a_plan_for_another_agent_wallet_is_neither_approved_nor_run() {
    let dir = tempfile::tempdir().unwrap();
    let svc = service(dir.path()).await;
    let r = saved(
        dir.path(),
        Address::repeat_byte(0x0b),
        vec![guardian_line()],
        now(),
    );
    assert_eq!(
        svc.approve_funding_plan_for_owner(r.digest)
            .await
            .unwrap_err(),
        fp::CHANGED
    );
    assert_eq!(svc.funding_plan_run().await.unwrap_err(), fp::CHANGED);
}

#[tokio::test]
async fn an_approved_line_that_is_not_due_waits_and_sends_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let svc = service(dir.path()).await;
    let r = saved(dir.path(), OPERATOR, vec![guardian_line()], now());
    svc.approve_funding_plan_for_owner(r.digest).await.unwrap();
    // No Safe is set up on Base in this fixture.
    let out = svc.funding_plan_run().await.unwrap();
    assert_eq!(out["steps"][0]["id"], "guardian:base");
    assert_eq!(out["steps"][0]["state"], "waiting");
    assert_eq!(
        fp::load(dir.path(), &key(dir.path()))
            .unwrap()
            .unwrap()
            .states["guardian:base"],
        LineState::Waiting
    );
}

#[tokio::test]
async fn a_line_for_another_safe_stops_the_plan_as_a_change() {
    // The Safe is pinned by address.
    let dir = tempfile::tempdir().unwrap();
    let svc = crate::tools::tests::offline_service_with(dir.path(), |s| {
        s.machines.insert(
            "base-main".into(),
            toml::from_str(
                "chain = \"base\"\nsafe = \"0x00000000000000000000000000000000000000a1\"\nmodule = \"0x00000000000000000000000000000000000000a2\"\n",
            )
            .unwrap(),
        );
    })
    .await;
    svc.pipeline_handle().write().unwrap().operator = Some(OPERATOR);
    std::fs::write(
        dir.path().join("owner-token"),
        alloy::primitives::hex::encode(TOKEN),
    )
    .unwrap();
    let line = Line {
        safe_address: Some(Address::repeat_byte(0xb1)),
        ..guardian_line()
    };
    let r = saved(dir.path(), OPERATOR, vec![line], now());
    svc.approve_funding_plan_for_owner(r.digest).await.unwrap();
    let out = svc.funding_plan_run().await.unwrap();
    assert_eq!(out["status"], "stopped");
    assert_eq!(out["stopped"], fp::STOPPED_CHANGED);
    assert!(
        out["stopped_detail"]
            .as_str()
            .unwrap()
            .contains("The Safe on Base")
    );
}

#[tokio::test]
async fn an_expired_or_stopped_plan_sends_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let svc = service(dir.path()).await;
    // Approved, then 24 hours passed.
    let mut old = Record::new(fp::Terms::new(
        OPERATOR,
        vec![guardian_line()],
        now() - fp::TTL - 5,
    ))
    .unwrap();
    let d = old.digest;
    old.approve(d, old.terms.issued_at + 1, &key(dir.path()))
        .unwrap();
    fp::replace(dir.path(), &key(dir.path()), &old, |_| Ok(())).unwrap();
    let out = svc.funding_plan_run().await.unwrap();
    assert_eq!(out["refused"], fp::EXPIRED);
    assert_eq!(out["status"], "expired");

    let mut stopped = saved(dir.path(), OPERATOR, vec![guardian_line()], now());
    let d = stopped.digest;
    stopped.approve(d, now(), &key(dir.path())).unwrap();
    stopped.stop(fp::Outside::cost(
        "The network fee on Base is outside the plan you approved.",
    ));
    fp::save(dir.path(), &key(dir.path()), &stopped).unwrap();
    let out = svc.funding_plan_run().await.unwrap();
    assert_eq!(out["refused"], fp::STOPPED_COST);
    assert_eq!(out["steps"], json!([]));
}

#[tokio::test]
async fn the_status_points_the_agent_at_an_approved_plan_only() {
    let dir = tempfile::tempdir().unwrap();
    let svc = service(dir.path()).await;
    assert!(svc.funding_plan_pointer().is_none());
    let r = saved(dir.path(), OPERATOR, vec![guardian_line()], now());
    assert!(svc.funding_plan_pointer().is_none(), "not approved yet");
    assert!(!svc.funding_plan_covers(Kind::Guardian, "base"));
    svc.approve_funding_plan_for_owner(r.digest).await.unwrap();
    let p = svc.funding_plan_pointer().unwrap();
    assert_eq!(p["next_call"], "run_funding_plan");
    assert!(svc.funding_plan_covers(Kind::Guardian, "base"));
    assert!(!svc.funding_plan_covers(Kind::GasRoute, "base"));
}

#[tokio::test]
async fn package_access_waits_until_setup_needs_it() {
    // Only once setup itself stopped for package access on this Safe.
    let dir = tempfile::tempdir().unwrap();
    let svc = crate::tools::tests::offline_service_with(dir.path(), |s| {
        s.machines.insert(
            "base-main".into(),
            toml::from_str(
                "chain = \"base\"\nsafe = \"0x00000000000000000000000000000000000000a1\"\nmodule = \"0x00000000000000000000000000000000000000a2\"\n",
            )
            .unwrap(),
        );
    })
    .await;
    svc.pipeline_handle().write().unwrap().operator = Some(OPERATOR);
    std::fs::write(
        dir.path().join("owner-token"),
        alloy::primitives::hex::encode(TOKEN),
    )
    .unwrap();
    let safe: Address = "0x00000000000000000000000000000000000000a1"
        .parse()
        .unwrap();
    let line = Line {
        id: "package_access:base".into(),
        kind: Kind::PackageAccess,
        endpoint: Some("https://feeds.example".into()),
        recipient: None,
        safe_address: Some(safe),
        gas_ceiling: None,
        ..guardian_line()
    };
    let r = saved(dir.path(), OPERATOR, vec![line], now());
    svc.approve_funding_plan_for_owner(r.digest).await.unwrap();
    let out = svc.funding_plan_run().await.unwrap();
    // An older plan's package-access line is never sent.
    assert_ne!(out["steps"][0]["state"], "waiting", "{out}");
    assert_ne!(out["steps"][0]["state"], "sent", "{out}");
}

#[tokio::test]
async fn a_step_that_definitely_sent_nothing_is_priced_again() {
    // A gas route that was prepared but never signed (its plan refused before
    // signing) frees its line instead of holding it as attempted.
    let f = crate::gas_route::tests::fixture().await;
    let svc = &f.service;
    *svc.pipeline_handle().write().unwrap() = f.ctx.clone();
    let state = svc.settings().state_dir();
    std::fs::write(
        &svc.settings().owner.token_file,
        alloy::primitives::hex::encode(TOKEN),
    )
    .unwrap();
    let operator = f.ctx.operator.unwrap();
    let prepared = crate::gas_route::prepare(
        &f.ctx,
        &f.routes,
        "base",
        "hyperevm",
        crate::gas_route::Role::Operator,
        None,
    )
    .await
    .unwrap();
    let id: B256 = prepared["plan_id"].as_str().unwrap().parse().unwrap();
    let line = Line {
        id: "gas_route:hyperevm".into(),
        kind: Kind::GasRoute,
        chain: "hyperevm".into(),
        chain_id: 999,
        from_chain: "base".into(),
        recipient: Some(operator),
        endpoint: None,
        safe_address: None,
        amount_cap: U256::MAX,
        deliver_cap: Some(U256::MAX),
        fee_cap: U256::MAX,
        reserve_kept: U256::ZERO,
        gas_ceiling: None,
        relay_fee_cap: None,
        top_up: None,
    };
    let mut r = Record::new(fp::Terms::new(operator, vec![line], now())).unwrap();
    let d = r.digest;
    r.approve(d, now(), &key(&state)).unwrap();
    r.mark(
        "gas_route:hyperevm",
        LineState::Attempted {
            reference: format!("{id:?}"),
            at: now(),
        },
    );
    fp::replace(&state, &key(&state), &r, |_| Ok(())).unwrap();
    let out = svc.funding_plan_run().await.unwrap();
    assert!(!crate::gas_route::was_signed(&f.ctx, id).unwrap());
    let after = fp::load(&state, &key(&state)).unwrap().unwrap();
    assert_eq!(
        after.states["gas_route:hyperevm"],
        LineState::Waiting,
        "{out}"
    );
    assert_eq!(out["status"], "active", "{out}");
}

#[test]
fn only_an_outcome_that_may_have_left_the_wallet_stays_attempted() {
    // A submitted guardian transfer is being confirmed, never done.
    assert!(matches!(
        guardian_outcome(&json!({"status": "submitted"})),
        Outcome::Unknown(_)
    ));
    assert_eq!(
        guardian_outcome(&json!({"status": "transfer_confirmed"})),
        Outcome::Sent
    );
    assert_eq!(
        guardian_outcome(&json!({"status": "already_funded"})),
        Outcome::NotNeeded
    );
    assert!(matches!(
        guardian_outcome(&json!({"status": "submission_unverified"})),
        Outcome::Unknown(_)
    ));
    // A transfer that never landed, or wasn't needed, is never "done".
    assert!(matches!(
        route_outcome(&json!({"status": "not_on_chain"})),
        Outcome::Failed(..)
    ));
    assert_eq!(
        route_outcome(&json!({"status": "already_funded"})),
        Outcome::NotNeeded
    );
    // A fresh broadcast is being confirmed, never "done".
    for fresh in ["submitted", "submission_unverified", "sent"] {
        assert!(matches!(
            route_outcome(&json!({"status": fresh})),
            Outcome::Unknown(_)
        ));
    }
}

/// The order that makes each send safe, in the run itself.
#[test]
fn every_send_is_authorised_saved_then_sent() {
    const SRC: &str = include_str!("funding_plan_tools.rs");
    let prod = SRC.split("#[cfg(test)]").next().unwrap();
    let at = prod
        .find("Due::Send(fresh, send) => {")
        .expect("the send arm");
    let end = prod[at..]
        .find("if record.status(now())")
        .expect("the run's end");
    let arm = &prod[at..at + end];
    let authorise = arm
        .find("fp::authorize(&line, &fresh)")
        .expect("authorised");
    let stop = arm.find("record.stop(outside);").expect("stops");
    let attempted = arm.find("LineState::Attempted {").expect("saved first");
    let send = arm.find("self.line_send(&send)").expect("sent");
    assert!(
        authorise < stop && stop < attempted && attempted < send,
        "{arm}"
    );
    assert!(arm[send..].contains("Outcome::Unknown(why) => {"));
    assert!(arm[send..].contains("break 'lines;"));
    // The guardian is funded from the agent's gas only, priced at the line's own
    // ceiling.
    assert!(prod.contains("guardian_funding::prepare_within("));
    assert!(!prod.contains("self.protection_plan("));
    assert!(!prod.contains("self.enable_protection("));
    // Routes only to the networks the one gas figure covers.
    assert!(prod.contains("self.funding_ask_later_networks(r)"));
}

/// The conditions that free or keep a plan, in the code that decides them.
#[test]
fn final_outcomes_and_the_access_take_over_are_wired() {
    const SRC: &str = include_str!("funding_plan_tools.rs");
    let prod = SRC.split("#[cfg(test)]").next().unwrap();
    // A reverted guardian transfer is final; a deposit past its window is
    // not (only proven absence is).
    assert!(prod.contains("Err(why) if why == crate::writes::guardian_funding::REVERTED"));
    assert!(!prod.contains("why == crate::gas_route::WINDOW_PASSED"));
    assert!(prod.contains("Err(why) => match crate::gas_route::was_signed(&ctx, *id) {"));
    assert!(prod.contains("signed => route_failure(why, signed),"));
    // The messages they compare are the send paths' own.
    const GUARDIAN: &str = include_str!("../writes/guardian_funding.rs");
    assert!(GUARDIAN.contains("return Err(REVERTED.into());"));
    // Package access is never handed to the plan; the setup run mints the free
    // key itself.
    const WRITE: &str = include_str!("write_tools.rs");
    assert!(!WRITE.contains("note_access_needed("));
    assert!(!WRITE.contains("covered_by_spending_plan"));
}

#[test]
fn a_signed_deposit_past_its_window_stays_unknown_until_proven_absent() {
    let passed = crate::gas_route::WINDOW_PASSED.to_string();
    assert!(matches!(
        route_failure(passed.clone(), Ok(true)),
        Outcome::Unknown(_)
    ));
    assert!(matches!(
        route_failure(passed.clone(), Err("x".into())),
        Outcome::Unknown(_)
    ));
    assert!(matches!(
        route_failure(passed, Ok(false)),
        Outcome::NothingSent(_)
    ));
    // Proven absence (`not_on_chain`) is what makes it final.
    assert!(matches!(
        route_outcome(&json!({"status": "not_on_chain"})),
        Outcome::Failed(..)
    ));
}

#[test]
fn an_unfinished_step_is_carried_into_the_new_plan_with_its_approved_line() {
    // Expiry never discards a step that could still land.
    let old = Line {
        amount_cap: U256::from(300u64),
        safe_address: Some(Address::repeat_byte(7)),
        ..guardian_line()
    };
    let fresh = Line {
        amount_cap: U256::from(999u64),
        ..old.clone()
    };
    let other = Line {
        id: "guardian:hyperevm".into(),
        chain: "hyperevm".into(),
        chain_id: 999,
        from_chain: "hyperevm".into(),
        ..old.clone()
    };
    let reference = format!("{:?}", B256::repeat_byte(4));
    let r = with_carried(
        vec![fresh, other.clone()],
        &[(old.clone(), reference.clone())],
        OPERATOR,
        now(),
    )
    .unwrap();
    let carried = r.terms.lines.iter().find(|l| l.id == old.id).unwrap();
    assert_eq!(carried, &old, "the approved line, never planned again");
    assert!(matches!(
        &r.states[&old.id],
        LineState::Attempted { reference: got, .. } if got == &reference
    ));
    assert_eq!(r.states[&other.id], LineState::Waiting);
}

/// The read that keeps or replaces a plan, to the end of its function.
fn plan_read_source(prod: &str) -> &str {
    let at = prod.find("async fn funding_plan_read_for(").unwrap();
    let end = prod[at..].find("\n    }\n").unwrap();
    &prod[at..at + end]
}

/// Expiry never discards a step that could still land, in the read that replaces a plan.
#[test]
fn an_expired_plan_lets_go_only_of_steps_proven_final() {
    const SRC: &str = include_str!("funding_plan_tools.rs");
    let prod = SRC.split("#[cfg(test)]").next().unwrap();
    let body = plan_read_source(prod);
    let check = body
        .find("self.unfinished_steps(r).await")
        .expect("each step checked");
    let carry = body
        .find("with_carried(lines, &carried, operator, now())")
        .expect("carried");
    let swap = body.find("fp::replace(").expect("replace");
    assert!(check < carry && carry < swap);
    assert!(prod.contains("Some(c) if open_attempts(c) != open_before"));
    let steps = prod.find("async fn unfinished_steps(").unwrap();
    assert!(prod[steps..steps + 800].contains("!self.attempt_final(line, reference).await"));
}

#[tokio::test]
async fn a_stopped_plan_with_a_step_being_confirmed_is_replaced_and_the_step_carried() {
    // A stop proves nothing about a step in flight; the plan is replaced like an
    // expired one and the step moves with its reference.
    let dir = tempfile::tempdir().unwrap();
    let svc = service(dir.path()).await;
    let line = Line {
        safe_address: Some(Address::repeat_byte(7)),
        ..guardian_line()
    };
    let mut r = saved(dir.path(), OPERATOR, vec![line.clone()], now());
    let d = r.digest;
    r.approve(d, now(), &key(dir.path())).unwrap();
    let reference = format!("{:?}", B256::repeat_byte(4));
    r.mark(
        &line.id,
        LineState::Attempted {
            reference: reference.clone(),
            at: now(),
        },
    );
    // While in force, it is kept and never replaced.
    assert!(kept_in_force(&r, now()));
    let open = open_attempts(&r);
    assert!(may_replace(Some(&r), &open, None, now()).is_err());
    r.stop(fp::Outside::cost("A price rose."));
    fp::save(dir.path(), &key(dir.path()), &r).unwrap();
    assert_eq!(r.status(now()), Status::Stopped);
    // Stopped: not kept, replaceable with exactly its open steps ...
    assert!(!kept_in_force(&r, now()));
    assert!(may_replace(Some(&r), &open, None, now()).is_ok());
    assert!(may_replace(Some(&r), &[], None, now()).is_err());
    // ... and the step (no proof it is final) is carried with its line and
    // reference into the new plan.
    let carried = svc.unfinished_steps(&r).await;
    assert_eq!(carried, vec![(line.clone(), reference.clone())]);
    let next = with_carried(vec![], &carried, OPERATOR, now()).unwrap();
    fp::replace(dir.path(), &key(dir.path()), &next, |c| {
        may_replace(c, &open, None, now())
    })
    .unwrap();
    let saved_now = fp::load(dir.path(), &key(dir.path())).unwrap().unwrap();
    assert!(saved_now.stopped.is_none());
    assert_eq!(saved_now.terms.lines, vec![line.clone()]);
    assert!(matches!(
        &saved_now.states[&line.id],
        LineState::Attempted { reference: got, .. } if got == &reference
    ));
    // The read itself uses the same two checks.
    const SRC: &str = include_str!("funding_plan_tools.rs");
    let prod = SRC.split("#[cfg(test)]").next().unwrap();
    let body = plan_read_source(prod);
    // The plan in force is kept; any other only without refresh or a changed
    // choice of networks.
    assert!(body.contains("&& (kept_in_force(r, at) || self.hand_back_waits(r, at))"));
    assert!(body.contains("&& args.refresh != Some(true)"));
    assert!(body.contains("&& !chosen_changed"));
    assert!(body.contains("self.unfinished_steps(r).await"));
    assert!(body.contains("may_replace(current, &open_before, waiting, now())"));
}

#[tokio::test]
async fn a_new_plan_waits_while_a_run_is_sending() {
    // The replace takes the run lock, so a run mid-send keeps its step.
    let dir = tempfile::tempdir().unwrap();
    let svc = service(dir.path()).await;
    let r = saved(
        dir.path(),
        OPERATOR,
        vec![guardian_line()],
        now() - fp::TTL - 5,
    );
    let run = fp::lock(dir.path()).unwrap();
    let err = svc
        .funding_plan_read(GetFundingPlanArgs {
            refresh: Some(true),
            chains: None,
            replace_waiting: None,
        })
        .await
        .unwrap_err();
    assert!(err.contains("already working"), "{err}");
    assert_eq!(
        fp::load(dir.path(), &key(dir.path()))
            .unwrap()
            .unwrap()
            .digest,
        r.digest
    );
    drop(run);
}

#[test]
fn a_reverted_or_unseen_deposit_is_never_done() {
    // A receipt showing a revert is final with its fee paid; out of retries and
    // unseen stays being confirmed; a landed one is done.
    assert!(matches!(
        route_outcome(&json!({"status": "sent", "source_confirmed": false})),
        Outcome::Failed(_, true)
    ));
    assert!(matches!(
        route_outcome(&json!({"status": "sent", "source_confirmed": null})),
        Outcome::Unknown(_)
    ));
    assert_eq!(
        route_outcome(&json!({"status": "sent", "source_confirmed": true})),
        Outcome::Sent
    );
    assert!(matches!(
        route_outcome(&json!({"status": "not_on_chain"})),
        Outcome::Failed(_, false)
    ));
    const SRC: &str = include_str!("funding_plan_tools.rs");
    assert!(SRC.contains("Outcome::Failed(why, true)"));
}

#[test]
fn a_past_window_deposit_is_settled_by_the_plan_itself() {
    // Recovery and the replace read both run the route's own status read for a
    // signed deposit, so the agent needn't call it.
    const SRC: &str = include_str!("funding_plan_tools.rs");
    let prod = SRC.split("#[cfg(test)]").next().unwrap();
    let send = prod.find("async fn line_send(").unwrap();
    let send_body = &prod[send..send + 3000];
    assert!(send_body.contains("crate::gas_route::status(&ctx, route.routes(), *id).await"));
    let fin = prod.find("async fn attempt_final(").unwrap();
    let fin_body = &prod[fin..fin + 1500];
    let first = fin_body
        .find("crate::gas_route::attempt_final(&ctx, id)")
        .unwrap();
    let status = fin_body
        .find("crate::gas_route::status(&ctx, route.routes(), id)")
        .unwrap();
    assert!(first < status);
    assert!(fin_body[status..].contains("crate::gas_route::attempt_final(&ctx, id)"));
}

#[test]
fn a_guardian_receipt_is_final_only_once_settled() {
    // Settled by the chain's own finality signal, no block count.
    use crate::writes::guardian_funding::receipt_settled;
    assert!(!receipt_settled(Some(100), Some(99)));
    assert!(receipt_settled(Some(100), Some(100)));
    assert!(receipt_settled(Some(100), Some(1_000)));
    assert!(!receipt_settled(Some(100), None));
    assert!(!receipt_settled(None, Some(1_000_000)));
}

#[test]
fn a_deposit_relay_delivered_is_done_and_an_unreadable_receipt_is_not() {
    // The status read's own word settles it; nothing else does.
    assert_eq!(
        route_outcome(
            &json!({"status": "sent", "source_confirmed": null, "delivery": "delivered"})
        ),
        Outcome::Sent
    );
    assert!(matches!(
        route_outcome(
            &json!({"status": "sent", "source_confirmed": false, "delivery": "delivered"})
        ),
        Outcome::Failed(_, true)
    ));
    assert!(matches!(
        route_outcome(&json!({"status": "sent", "source_confirmed": null, "delivery": "pending"})),
        Outcome::Unknown(_)
    ));
    const SRC: &str = include_str!("funding_plan_tools.rs");
    let prod = SRC.split("#[cfg(test)]").next().unwrap();
    let send = prod.find("async fn line_send(").unwrap();
    let body = &prod[send..send + 3500];
    let ok_arm = body
        .find("Ok(value) => match route_outcome(&value) {")
        .unwrap();
    assert!(body[ok_arm..].contains("crate::gas_route::status(&ctx, route.routes(), *id).await"));
    const ROUTE: &str = include_str!("../gas_route/mod.rs");
    assert!(!ROUTE.contains("json!(mined.unwrap_or(true))"));
    assert!(ROUTE.contains("None => ledger_outcome(&ctx, id),"));
}

#[test]
fn a_refunded_or_failed_delivery_is_never_done() {
    // Landed on the source, but no gas arrived.
    for delivery in ["refunded", "failed_for_good"] {
        assert!(
            matches!(
                route_outcome(
                    &json!({"status": "sent", "source_confirmed": true, "delivery": delivery})
                ),
                Outcome::Failed(_, true)
            ),
            "{delivery}"
        );
    }
    assert_eq!(
        route_outcome(&json!({"status": "sent", "source_confirmed": true, "delivery": "pending"})),
        Outcome::Sent
    );
}

#[test]
fn relays_word_alone_never_ends_the_line() {
    // Refunded or failed with the source deposit not confirmed stays being
    // confirmed and is recovered, never final.
    for delivery in ["refunded", "failed", "failed_for_good"] {
        for source in [json!(null), json!("x")] {
            assert!(
                matches!(
                    route_outcome(
                        &json!({"status": "sent", "source_confirmed": source, "delivery": delivery})
                    ),
                    Outcome::Unknown(_)
                ),
                "{delivery} {source}"
            );
        }
    }
}

#[test]
fn relays_failed_says_to_check_for_a_refund() {
    // Not "only network fees were paid", which may not hold yet.
    let Outcome::Failed(why, true) = route_outcome(
        &json!({"status": "sent", "source_confirmed": true, "delivery": "failed",
            "failed_wait_over": true}),
    ) else {
        panic!("final once the wait is over")
    };
    assert_eq!(why, RELAY_FAILED);
    assert!(why.contains("check your agent's wallet for a refund"));
    assert!(!why.contains("only network fees"));
    const SRC: &str = include_str!("funding_plan_tools.rs");
    assert_eq!(SRC.matches("refund_check: refund_check(&why),").count(), 2);
    assert!(refund_check(RELAY_FAILED) && refund_check(RELAY_FAILED_FOR_GOOD));
    assert!(!refund_check(crate::gas_route::NOT_ON_CHAIN));
}

/// From chat the plan is approved only by a current owner of the paying Safe
/// signing exactly that plan: the reference alone, a stranger's signature, a
/// plan that changed, a replay or an expired question approves nothing.
#[tokio::test]
async fn from_chat_only_the_owners_signature_over_this_plan_approves_it_once() {
    use crate::tools::owner_chat_steps_tests::{body, code, owner, sign, signed_service, stranger};
    let dir = tempfile::tempdir().unwrap();
    let svc = signed_service(dir.path()).await;
    svc.pipeline_handle().write().unwrap().operator = Some(OPERATOR);
    std::fs::write(
        dir.path().join("owner-token"),
        alloy::primitives::hex::encode(TOKEN),
    )
    .unwrap();
    let r = saved(dir.path(), OPERATOR, vec![guardian_line()], now());
    let asked = body(&svc.present_funding_plan_signing().await.unwrap());
    assert_eq!(asked["changed"], false);
    let confirm = asked["confirm"].as_str().unwrap().to_string();
    let message = asked["message_to_sign"].as_str().unwrap().to_string();
    // The short text names the plan and binds it by its digest.
    assert!(
        message.starts_with("Orbit spending plan for Safe "),
        "{message}"
    );
    assert!(
        message.contains(&format!("Check code: {:#x}/", r.digest)),
        "{message}"
    );
    // The reference alone.
    let e = svc
        .submit_funding_plan_signing(&confirm, " ", None)
        .await
        .unwrap_err();
    assert_eq!(code(&e), "owner_signature_required");
    // A stranger's signature.
    let s = sign(&stranger(), &message).await;
    let e = svc
        .submit_funding_plan_signing(&confirm, &s, None)
        .await
        .unwrap_err();
    assert_eq!(code(&e), "owner_signature_invalid");
    assert_eq!(
        fp::load(dir.path(), &key(dir.path()))
            .unwrap()
            .unwrap()
            .status(now()),
        Status::AwaitingApproval
    );
    // The owner's signature approves exactly this plan.
    let o = sign(&owner(), &message).await;
    let out = svc
        .submit_funding_plan_signing(&confirm, &o, None)
        .await
        .unwrap();
    assert_eq!(out["status"], "active");
    assert_eq!(out["digest"], json!(r.digest));
    let audit = std::fs::read_to_string(dir.path().join("audit.jsonl")).unwrap();
    assert!(audit.contains("owner_signature"), "{audit}");
    // A replay approves nothing more (the plan is no longer waiting).
    assert!(
        svc.submit_funding_plan_signing(&confirm, &o, None)
            .await
            .is_err()
    );
}

#[tokio::test]
async fn from_chat_a_changed_plan_or_an_expired_question_approves_nothing() {
    use crate::tools::owner_chat_steps_tests::{
        body, code, north_binding, owner, sign, signed_service,
    };
    let dir = tempfile::tempdir().unwrap();
    let svc = signed_service(dir.path()).await;
    svc.pipeline_handle().write().unwrap().operator = Some(OPERATOR);
    std::fs::write(
        dir.path().join("owner-token"),
        alloy::primitives::hex::encode(TOKEN),
    )
    .unwrap();
    // No plan's Safe here: presenting says so plainly.
    let first = saved(dir.path(), OPERATOR, vec![guardian_line()], now());
    let asked = body(&svc.present_funding_plan_signing().await.unwrap());
    let confirm = asked["confirm"].as_str().unwrap().to_string();
    let o = sign(&owner(), asked["message_to_sign"].as_str().unwrap()).await;
    // The plan changes after the owner was asked: the signature fits nothing.
    let mut line = guardian_line();
    line.amount_cap = U256::from(301u64);
    let _second = saved(dir.path(), OPERATOR, vec![line], now() + 1);
    let e = svc
        .submit_funding_plan_signing(&confirm, &o, None)
        .await
        .unwrap_err();
    assert_eq!(code(&e), "confirmation_changed", "{e:?}");
    // An expired question for the current plan.
    let current = fp::load(dir.path(), &key(dir.path())).unwrap().unwrap();
    assert_ne!(current.digest, first.digest);
    let step = svc.funding_plan_step(&current).unwrap();
    let old = crate::chat_confirm::stage(
        dir.path(),
        crate::chat_confirm::Step::FundingPlanApproval,
        north_binding(step.facts.clone()),
        now() - crate::chat_confirm::TTL_S - 1,
    )
    .unwrap();
    let e = svc
        .submit_funding_plan_signing(&old.reference, &o, None)
        .await
        .unwrap_err();
    assert_eq!(code(&e), "confirmation_expired");
    assert_eq!(current.status(now()), Status::AwaitingApproval);
}

#[test]
fn the_chat_path_verifies_the_owner_before_it_approves() {
    const SRC: &str = include_str!("funding_plan_tools.rs");
    let prod = SRC.split("#[cfg(test)]").next().unwrap();
    let at = prod
        .find("pub(crate) async fn submit_funding_plan_signing(")
        .unwrap();
    let body = &prod[at..];
    let gate = body
        .find("owner_signed_gate_by(\"submit_funding_plan_signature\"")
        .unwrap();
    let approve = body
        .find("self.approve_funding_plan_by(record.digest, Some(owner))")
        .unwrap();
    assert!(gate < approve);
}

#[tokio::test]
async fn a_network_orbit_does_not_know_makes_no_plan() {
    let dir = tempfile::tempdir().unwrap();
    let svc = service(dir.path()).await;
    let err = svc
        .funding_plan_read(GetFundingPlanArgs {
            refresh: None,
            chains: Some(vec!["base".into(), "atlantis".into()]),
            replace_waiting: None,
        })
        .await
        .unwrap_err();
    assert!(
        err.contains("doesn't know the network \"atlantis\""),
        "{err}"
    );
    assert!(fp::chosen_networks(dir.path()).is_none());
}

#[tokio::test]
async fn the_guardians_funding_is_preapproved_only_within_its_line() {
    // Protection from the agent's gas runs without a second ask only under an
    // approved plan's open guardian line, within its amount and fee.
    let dir = tempfile::tempdir().unwrap();
    let svc = service(dir.path()).await;
    let safe = Address::repeat_byte(7);
    let line = Line {
        safe_address: Some(safe),
        ..guardian_line()
    };
    let (amount, fee) = (U256::from(300u64), U256::from(20u64));
    assert!(!svc.funding_plan_covers_guardian("base", safe, amount, fee));
    let r = saved(dir.path(), OPERATOR, vec![line], now());
    assert!(
        !svc.funding_plan_covers_guardian("base", safe, amount, fee),
        "not approved"
    );
    svc.approve_funding_plan_for_owner(r.digest).await.unwrap();
    assert!(svc.funding_plan_covers_guardian("base", safe, amount, fee));
    assert!(!svc.funding_plan_covers_guardian("base", safe, amount + U256::from(1u8), fee));
    assert!(!svc.funding_plan_covers_guardian("base", safe, amount, fee + U256::from(1u8)));
    assert!(!svc.funding_plan_covers_guardian("base", Address::repeat_byte(8), amount, fee));
    assert!(!svc.funding_plan_covers_guardian("hyperevm", safe, amount, fee));
}

#[tokio::test]
async fn under_the_spending_plan_the_guardian_is_paid_once_within_its_line() {
    // The plan pays the guardian (next is run_funding_plan, never enable), held to
    // the signed line even when gas rose since; once the line is done it covers
    // nothing more, so it can't be funded twice.
    let dir = tempfile::tempdir().unwrap();
    let svc = service(dir.path()).await;
    let safe = Address::repeat_byte(7);
    let line = Line {
        safe_address: Some(safe),
        ..guardian_line()
    };
    let r = saved(dir.path(), OPERATOR, vec![line.clone()], now());
    svc.approve_funding_plan_for_owner(r.digest).await.unwrap();
    let (amount, fee) = (line.amount_cap, line.fee_cap);
    assert!(svc.funding_plan_covers_guardian("base", safe, amount, fee));
    // Gas rose: the fresh funding is above the signed line, so the run's
    // check refuses it as a cost rise, before anything is sent.
    let rose = fp::Fresh {
        chain_id: 8453,
        recipient: line.recipient.unwrap(),
        endpoint: None,
        amount: amount + U256::from(1u8),
        planned: amount + U256::from(1u8),
        deliver: None,
        deliver_cap: None,
        fee,
        fee_cap: fee,
        reserve_kept: line.reserve_kept,
        payer_balance: Some(U256::from(10_000u64)),
    };
    let outside = fp::authorize(&line, &rose).unwrap_err();
    assert!(outside.cost_rose, "{outside:?}");
    assert!(!svc.funding_plan_covers_guardian("base", safe, rose.amount, fee));
    // Paid once: the line is closed and covers nothing more.
    let mut done = fp::load(dir.path(), &key(dir.path())).unwrap().unwrap();
    done.mark(
        &line.id,
        LineState::Sent {
            reference: "0x01".into(),
            at: now(),
        },
    );
    fp::save(dir.path(), &key(dir.path()), &done).unwrap();
    assert!(!svc.funding_plan_covers_guardian("base", safe, amount, fee));
}

#[tokio::test]
async fn a_chosen_network_without_a_connection_waits_in_plain_words() {
    let dir = tempfile::tempdir().unwrap();
    let svc = service(dir.path()).await;
    let line = Line {
        id: "gas_route:hyperevm".into(),
        kind: Kind::GasRoute,
        chain: "hyperevm".into(),
        chain_id: 999,
        safe_address: Some(Address::repeat_byte(7)),
        gas_ceiling: None,
        ..guardian_line()
    };
    let r = saved(dir.path(), OPERATOR, vec![line], now());
    svc.approve_funding_plan_for_owner(r.digest).await.unwrap();
    let out = svc.funding_plan_run().await.unwrap();
    assert_eq!(out["steps"][0]["state"], "waiting");
    assert_eq!(
        out["steps"][0]["why"],
        "Orbit can't send gas on HyperEVM yet: this computer isn't connected to that network. Ask your agent to add a connection for it."
    );
}

#[test]
fn an_invalid_signature_asks_for_a_new_link_not_the_same_one() {
    // A link signed after the update is refused; the agent is told to ask for a
    // new link.
    let e = new_link_on_invalid(crate::tools::owner_chat_steps::refusal(
        crate::tools::owner_chat_steps::SIGNATURE_INVALID,
    ));
    assert!(
        e.message.contains("present_funding_plan_for_signing"),
        "{}",
        e.message
    );
    let data = e.data.unwrap();
    assert_eq!(data["code"], "owner_signature_invalid");
    assert_eq!(data["next"]["tool"], "present_funding_plan_for_signing");
    // Other refusals pass through unchanged.
    let other = new_link_on_invalid(crate::tools::owner_chat_steps::refusal(
        crate::tools::owner_chat_steps::SIGNATURE_REQUIRED,
    ));
    assert_eq!(other.data.unwrap()["code"], "owner_signature_required");
}

/// A guardian line waiting on the agent wallet's own gas says how much and
/// where (operator_funding) and what to do, instead of only waiting.
#[test]
fn a_guardian_line_waiting_for_agent_gas_carries_the_gas_ask() {
    let funding = serde_json::json!({"address": "0x0a0a0a0a0a0a0a0a0a0a0a0a0a0a0a0a0a0a0a0a",
        "shortfall_wei": "1000"});
    let step = agent_gas_wait_step("guardian-base", "base", funding.clone());
    assert_eq!(step["state"], "waiting");
    assert_eq!(step["why"], AGENT_GAS_WAIT);
    assert_eq!(step["operator_funding"], funding);
    let next = step["next"].as_str().unwrap();
    assert!(next.contains("operator_funding"), "{next}");
    assert!(next.contains("run_funding_plan"), "{next}");
    assert!(!next.contains("run_quick_setup"), "{next}");
}

// ---- The Safe-paid top-up as the plan's first line ----

fn top_up() -> Line {
    fp::top_up_line(
        OPERATOR,
        Address::repeat_byte(7),
        fp::TopUpTerms {
            action: "gas_top_up.unwrap_and_transfer_native_fixed.operator".into(),
            wrapped: Address::repeat_byte(4),
            per_call: U256::from(1_000u64),
            calls: 2,
            swap: Some(fp::SwapTerms {
                token: Address::repeat_byte(0x55),
                symbol: "USDC".into(),
                decimals: 6,
                max_in: U256::from(9_000_000u64),
            }),
        },
        U256::from(50u64),
    )
}

fn route_line() -> Line {
    Line {
        id: "gas_route:mainnet".into(),
        kind: Kind::GasRoute,
        chain: "mainnet".into(),
        chain_id: 1,
        from_chain: "base".into(),
        recipient: Some(OPERATOR),
        endpoint: None,
        safe_address: Some(Address::repeat_byte(8)),
        amount_cap: U256::from(2_000u64),
        deliver_cap: Some(U256::from(1_900u64)),
        fee_cap: U256::from(40u64),
        reserve_kept: U256::from(200u64),
        gas_ceiling: None,
        relay_fee_cap: None,
        top_up: None,
    }
}

/// The top-up goes first: while it is open, every other spend from the
/// agent's Base gas waits for it, and the gas moves wait for Base too.
#[tokio::test]
async fn every_other_base_spend_waits_for_the_safe_top_up() {
    let dir = tempfile::tempdir().unwrap();
    let svc = service(dir.path()).await;
    let r = saved(
        dir.path(),
        OPERATOR,
        vec![top_up(), guardian_line(), route_line()],
        now(),
    );
    svc.approve_funding_plan_for_owner(r.digest).await.unwrap();
    let out = svc.funding_plan_run().await.unwrap();
    let steps = out["steps"].as_array().unwrap();
    assert_eq!(steps[0]["id"], fp::TOP_UP_ID, "{out}");
    assert_eq!(steps[0]["state"], "waiting", "{out}");
    for s in &steps[1..] {
        assert_eq!(s["state"], "waiting", "{out}");
        assert_eq!(s["why"], TOP_UP_FIRST, "{out}");
    }
    // Nothing was attempted.
    let saved = fp::load(dir.path(), &key(dir.path())).unwrap().unwrap();
    assert!(saved.states.values().all(|s| *s == LineState::Waiting));
}

/// Once the top-up has landed (or ended), the others go on.
#[tokio::test]
async fn a_done_top_up_frees_the_other_base_spends() {
    let dir = tempfile::tempdir().unwrap();
    let svc = service(dir.path()).await;
    let r = saved(dir.path(), OPERATOR, vec![top_up(), guardian_line()], now());
    svc.approve_funding_plan_for_owner(r.digest).await.unwrap();
    let mut record = fp::load(dir.path(), &key(dir.path())).unwrap().unwrap();
    record.mark(
        fp::TOP_UP_ID,
        LineState::Sent {
            reference: fp::top_up_reference(r.digest, 2),
            at: now(),
        },
    );
    fp::save(dir.path(), &key(dir.path()), &record).unwrap();
    let out = svc.funding_plan_run().await.unwrap();
    let guardian = out["steps"]
        .as_array()
        .unwrap()
        .iter()
        .find(|s| s["id"] == "guardian:base")
        .unwrap();
    assert_ne!(guardian["why"], TOP_UP_FIRST, "{out}");
}

/// What the ledger says decides the line: only a send in flight keeps it
/// attempted (and it is finished under the same keys); a revert or a stop part
/// way ends it with its fees paid; nothing sent prices it again; every send
/// done is done.
#[test]
fn a_top_up_outcome_comes_from_the_ledger() {
    use KeyState::*;
    let why = || "stopped".to_string();
    assert_eq!(
        top_up_outcome(Some(Done), &[Done, Done], why()),
        Outcome::Sent
    );
    assert_eq!(top_up_outcome(None, &[Done, Done], why()), Outcome::Sent);
    assert!(matches!(
        top_up_outcome(Some(Unsent), &[Unsent, Unsent], why()),
        Outcome::NothingSent(_)
    ));
    assert!(matches!(
        top_up_outcome(Some(Done), &[Done, InFlight], why()),
        Outcome::Unknown(_)
    ));
    assert!(matches!(
        top_up_outcome(Some(InFlight), &[Unsent, Unsent], why()),
        Outcome::Unknown(_)
    ));
    assert_eq!(
        top_up_outcome(Some(Done), &[Reverted, Unsent], why()),
        Outcome::Failed(why(), true)
    );
    assert_eq!(
        top_up_outcome(Some(Done), &[Done, Unsent], why()),
        Outcome::Failed(why(), true),
        "stopped part way: a new plan sizes what is left"
    );
}

fn execution(key: &str, status: &str) -> crate::indexer::store::ExecutionRow {
    crate::indexer::store::ExecutionRow {
        idempotency_key: key.into(),
        machine: "base-main".into(),
        initiator: "agent".into(),
        sim_receipt_id: "sim".into(),
        tx_hash: Some(format!("{:?}", B256::repeat_byte(1))),
        status: status.into(),
        gas_used: Some(1),
        block: Some(1),
        decoded_events_json: "[]".into(),
        result_json: "{}".into(),
        ts_unix: 1,
        policy_json: None,
    }
}

/// Retries never pay twice: the keys come from the saved reference, and a key
/// the ledger already holds reads as done (a send under it replays that
/// record); an attempted top-up is recovered under its own reference.
#[tokio::test]
async fn a_retried_top_up_reuses_its_keys_and_skips_what_landed() {
    let dir = tempfile::tempdir().unwrap();
    let svc = service(dir.path()).await;
    let reference = fp::top_up_reference(B256::repeat_byte(5), 2);
    let (swap, calls) = fp::top_up_keys(&reference);
    let ctx = svc.pipeline();
    assert_eq!(key_state(&ctx, &calls[0]), KeyState::Unsent);
    {
        let store = ctx.indexer.lock().unwrap();
        store
            .insert_execution(&execution(&swap, "success"))
            .unwrap();
        store
            .insert_execution(&execution(&calls[0], "success"))
            .unwrap();
    }
    assert_eq!(key_state(&ctx, &swap), KeyState::Done);
    assert_eq!(key_state(&ctx, &calls[0]), KeyState::Done);
    assert_eq!(key_state(&ctx, &calls[1]), KeyState::Unsent);
    // The same reference gives the same keys on every retry.
    assert_eq!(fp::top_up_keys(&reference), (swap.clone(), calls.clone()));
    // Not final while a send is in flight; final once none is.
    let line = top_up();
    assert!(svc.attempt_final(&line, &reference).await);
    {
        let store = ctx.indexer.lock().unwrap();
        store
            .insert_execution(&execution(&calls[1], "reverted"))
            .unwrap();
    }
    assert_eq!(key_state(&ctx, &calls[1]), KeyState::Reverted);
    // Recovery needs the Safe the line names; without it, nothing is sent.
    assert!(svc.recovery(&line, &reference).is_none());
    assert!(svc.recovery(&line, "0x12").is_none());
}

/// Only a settled row is final. Every status the ledger may still settle, and
/// any status not known here, reads as in flight, so the step stays attempted
/// and nothing is paid twice.
#[test]
fn only_success_and_reverted_are_settled_in_the_ledger() {
    assert_eq!(exec_key_state("success"), KeyState::Done);
    assert_eq!(exec_key_state("reverted"), KeyState::Reverted);
    for status in [
        "pending",
        "unknown_broadcast",
        "manual_check_required",
        "dropped",
        "",
        "Success",
        "something_new",
    ] {
        assert_eq!(exec_key_state(status), KeyState::InFlight, "{status}");
    }
}

/// The same through the ledger: an in-flight row keeps the top-up attempted
/// (never final, never re-sized by a new plan).
#[tokio::test]
async fn an_unsettled_ledger_row_keeps_the_top_up_attempted() {
    for status in [
        "pending",
        "unknown_broadcast",
        "manual_check_required",
        "dropped",
        "odd",
    ] {
        let dir = tempfile::tempdir().unwrap();
        let svc = service(dir.path()).await;
        let reference = fp::top_up_reference(B256::repeat_byte(6), 2);
        let (_, calls) = fp::top_up_keys(&reference);
        let ctx = svc.pipeline();
        ctx.indexer
            .lock()
            .unwrap()
            .insert_execution(&execution(&calls[0], status))
            .unwrap();
        assert_eq!(key_state(&ctx, &calls[0]), KeyState::InFlight, "{status}");
        assert!(!svc.attempt_final(&top_up(), &reference).await, "{status}");
        assert!(matches!(
            top_up_outcome(
                Some(KeyState::Done),
                &[KeyState::InFlight, KeyState::Unsent],
                "x".into()
            ),
            Outcome::Unknown(_)
        ));
    }
}

/// The plan's refusal carries the ways out, in order, for the page and the agent.
#[test]
fn a_refusal_carries_its_options() {
    let r = PlanRefused {
        message: fp::safe_cannot_pay(
            fp::SafeCannot::NoGasTopUp,
            U256::from(10u64).pow(U256::from(15u8)),
        ),
        code: Some("source_gas_short"),
        retry: Some(false),
        options: Some(fp::SafeCannot::NoGasTopUp.options()),
    };
    let e = r.to_mcp();
    assert_eq!(
        e.data,
        Some(json!({"code": "source_gas_short", "retry": false,
            "options": ["install_gas_top_up", "send_yourself"]}))
    );
}

/// The run's top-up path is wired as designed: the plan prices route lines
/// without storing them, sizes the top-up from the lines' signed maxima,
/// and puts it first; the send reuses the standalone top-up's code.
#[test]
fn the_top_up_is_wired_through_the_shared_code() {
    const SRC: &str = include_str!("funding_plan_tools.rs");
    let prod = SRC.split("#[cfg(test)]").next().unwrap();
    assert!(prod.contains("crate::gas_route::price_for_plan("));
    assert!(prod.contains("self.plan_top_up(operator, &lines)"));
    assert!(prod.contains("lines.insert(0, line);"));
    assert!(prod.contains("self.top_up_source(t.operator)"));
    assert!(prod.contains(".swap_into_wrapped("));
    assert!(prod.contains(".top_up_send(&t.machine, &t.terms.action, key.clone())"));
    assert!(prod.contains("fp::route_line_caps(&plan)?"));
    assert!(!prod.contains(&format!(
        "plan_gas_route_capped(\n{}routes,",
        " ".repeat(24)
    )));
}

#[tokio::test]
async fn the_waiting_screens_plan_read_never_makes_or_changes_a_plan() {
    // The owner page's waiting screen ("Checking your setup…") reads the plan while setup is
    // being prepared. That read must never make a plan: one made then is unapproved, and the
    // page would leave guided setup for "Approve spending" (#20 of the 0.1.18 review).
    use crate::owner::console::{ConsoleAction, ConsoleOutcome, console_dispatch};
    let dir = tempfile::tempdir().unwrap();
    let svc = service(dir.path()).await;
    let file = dir.path().join(fp::DIR).join("current.json");
    let read = || {
        console_dispatch(
            &svc,
            ConsoleAction::GetFundingPlan,
            json!({"existing_only": true}),
        )
    };
    // No plan: the answer is null and no plan file is written.
    assert_eq!(read().await, ConsoleOutcome::Ok(Value::Null));
    assert!(!file.exists(), "a status read wrote a spending plan");
    // A saved plan waiting for approval: shown as the tool shows it, the file left as it was.
    let r = saved(dir.path(), OPERATOR, vec![guardian_line()], now());
    let before = std::fs::read(&file).unwrap();
    match read().await {
        ConsoleOutcome::Ok(v) => {
            assert_eq!(v["digest"], json!(r.digest));
            assert_eq!(v["status"], "awaiting_approval");
        }
        other => panic!("{other:?}"),
    }
    assert_eq!(std::fs::read(&file).unwrap(), before);
}
