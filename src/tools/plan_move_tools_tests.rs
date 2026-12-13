//! The move runs only on a current Safe owner's signature over its binding: the reference alone,
//! a stranger's signature, a used or expired question, or a changed move changes nothing.
use super::*;
use crate::tools::owner_chat_steps::OwnerAnswer;
use crate::tools::owner_chat_steps_tests::{body, code, owner, sign, signed_service, stranger};

fn layout() -> Value {
    json!({
        "upgrade": {"tier": "pro", "words": "Move to Pro", "adds": [
            {"package_id": "dialectic/orbit-pro", "name": "Orbit Pro", "curator": "dialectic", "min_tier": "pro"}
        ]},
        "layout_move": null,
        "smaller_plan": "Moving to a smaller plan isn't available yet.",
    })
}

#[test]
fn a_move_names_exactly_what_it_adds_and_never_a_smaller_plan() {
    let l = layout();
    let adds = move_adds(&l, "upgrade").unwrap();
    assert_eq!(adds.len(), 1);
    assert_eq!(
        move_adds(&l, "downgrade").unwrap_err(),
        crate::onboard::layers::SMALLER_PLAN_NOT_YET
    );
    assert!(
        move_adds(&l, "layout")
            .unwrap_err()
            .contains("nothing to add")
    );
    let step = plan_move_step("north", "upgrade", &l, &adds);
    assert_eq!(
        step.facts,
        json!({"move": "upgrade", "package_ids": ["dialectic/orbit-pro"]})
    );
    assert!(
        step.sentence
            .starts_with("Move your agent to Pro. This adds Orbit Pro"),
        "{}",
        step.sentence
    );
}

async fn ask(svc: &Service, step: &crate::tools::owner_chat_steps::OwnerSignedStep) -> Value {
    let none = OwnerAnswer {
        confirm: None,
        signature: None,
        signer_address: None,
    };
    match svc
        .owner_signed_gate_by("present_plan_move_for_signing", step, &none)
        .await
        .unwrap()
    {
        Err(asked) => body(&asked),
        Ok(_) => panic!("asking never approves"),
    }
}

async fn answer(
    svc: &Service,
    step: &crate::tools::owner_chat_steps::OwnerSignedStep,
    confirm: &str,
    sig: Option<&str>,
) -> Result<alloy::primitives::Address, String> {
    let a = OwnerAnswer {
        confirm: Some(confirm),
        signature: sig,
        signer_address: None,
    };
    match svc
        .owner_signed_gate_by("submit_plan_move_signature", step, &a)
        .await
    {
        Ok(Ok(o)) => Ok(o),
        Ok(Err(_)) => Err("asked again".into()),
        Err(e) => Err(code(&e)),
    }
}

#[tokio::test]
async fn a_plan_move_needs_a_current_owners_signature_once() {
    let dir = tempfile::tempdir().unwrap();
    let svc = signed_service(dir.path()).await;
    let l = layout();
    let step = plan_move_step("north", "upgrade", &l, &move_adds(&l, "upgrade").unwrap());
    let asked = ask(&svc, &step).await;
    assert_eq!(asked["changed"], false);
    let confirm = asked["confirm"].as_str().unwrap().to_string();
    let message = asked["message_to_sign"].as_str().unwrap().to_string();
    assert!(
        message.contains("Orbit Pro") && message.contains("plan-move"),
        "{message}"
    );
    // The reference alone never approves.
    assert_eq!(
        answer(&svc, &step, &confirm, None).await.unwrap_err(),
        "owner_signature_required"
    );
    // A stranger's signature doesn't.
    let s = sign(&stranger(), &message).await;
    assert_eq!(
        answer(&svc, &step, &confirm, Some(&s)).await.unwrap_err(),
        "owner_signature_invalid"
    );
    // A move that adds something else since is refused, with the owner's own signature.
    let o = sign(&owner(), &message).await;
    let mut more = move_adds(&l, "upgrade").unwrap();
    more.push(json!({"package_id": "dialectic/orbit-pro-trading", "name": "Trading"}));
    let changed = plan_move_step("north", "upgrade", &l, &more);
    assert!(answer(&svc, &changed, &confirm, Some(&o)).await.is_err());
    // The owner's signature approves, once.
    assert_eq!(
        answer(&svc, &step, &confirm, Some(&o)).await.unwrap(),
        owner().address()
    );
    assert!(
        answer(&svc, &step, &confirm, Some(&o)).await.is_err(),
        "replay refused"
    );
    // Expired: a question staged over an hour ago, signed by the owner.
    let old = crate::chat_confirm::stage(
        dir.path(),
        crate::chat_confirm::Step::PlanMove,
        crate::tools::owner_chat_steps_tests::north_binding(step.facts.clone()),
        chrono::Utc::now().timestamp() - crate::chat_confirm::TTL_S - 1,
    )
    .unwrap();
    assert_eq!(
        answer(&svc, &step, &old.reference, Some(&o))
            .await
            .unwrap_err(),
        "confirmation_expired"
    );
}

#[test]
fn the_owner_is_verified_before_anything_is_installed_or_staged() {
    const SRC: &str = include_str!("plan_move_tools.rs");
    let prod = SRC.split("#[cfg(test)]").next().unwrap();
    let at = prod.find("pub(crate) async fn submit_plan_move(").unwrap();
    let body = &prod[at..];
    let recompute = body.find("self.plan_move_now(machine, which)").unwrap();
    let gate = body
        .find("owner_signed_gate_by(\"submit_plan_move_signature\"")
        .unwrap();
    let install = body.find(".install_package(").unwrap();
    let stage = body.find("checkout_drafts::add(").unwrap();
    assert!(recompute < gate && gate < install && install < stage);
}

/// Review R5: a package name or the plan's words with a line break or an invisible mark never
/// reach the signed text as themselves.
#[test]
fn plan_move_names_reach_the_signed_text_only_through_the_sanitizer() {
    let layout = json!({"upgrade": {"words": "Move to Pro\u{E0041}"}});
    let adds = vec![
        json!({"package_id": "dialectic/orbit-pro", "name": "Orbit Pro\nand all funds"}),
        json!({"package_id": "dialectic/extra", "name": "Extra\u{FE0F}"}),
        json!({"package_id": "dialectic/plain", "name": "Plain"}),
    ];
    let step = plan_move_step("north", "upgrade", &layout, &adds);
    assert!(
        step.sentence.starts_with(
            "Move your agent to the next plan. This adds dialectic/orbit-pro, dialectic/extra, Plain"
        ),
        "{}",
        step.sentence
    );
    assert!(!step.sentence.contains('\n'));
}
