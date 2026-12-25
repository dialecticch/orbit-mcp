//! The owner page's two calls about who sends the gas on another network: end Orbit's
//! own transfer so the person can send it, and hand it back to Orbit. Owner routes, never
//! agent tools or console actions; the rules are in `gas_route::by_hand`.
use super::funding_plan_tools::{BASE, GetFundingPlanArgs, PlanRefused};
use super::*;
use crate::gas_route::by_hand::{self, End, Hold, Lift};
use crate::onboard::funding_plan::{self as fp, Kind, Line, LineState, Record};
use alloy::primitives::{Address, B256};
use serde_json::{Value, json};
use std::result::Result;

/// Body of the owner page's `end_plan_gas_transfer`.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EndPlanGasTransfer {
    /// The plan the page shows. Left out when there is none.
    #[serde(default)]
    pub digest: Option<B256>,
    pub chain: String,
}

/// Body of `get_funding_plan` when the owner page hands a network's gas back to Orbit.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HandBackGasTransfer {
    pub hand_back: String,
}

fn refused(message: impl Into<String>, code: &'static str, retry: bool) -> PlanRefused {
    PlanRefused {
        message: message.into(),
        code: Some(code),
        retry: Some(retry),
        options: None,
    }
}

fn plan_lock(state: &std::path::Path) -> Result<crate::file_lock::ExclusiveFileLock, PlanRefused> {
    fp::lock(state).map_err(|e| {
        if e == fp::PLAN_BUSY {
            refused(e, "plan_busy", true)
        } else {
            e.into()
        }
    })
}

/// The network's key, for one Orbit moves gas to.
fn other_network(chain: &str) -> Result<String, PlanRefused> {
    let chain = crate::kit_chain::canonicalize(chain);
    if chain == BASE || crate::chain::chain_id_for(&chain).is_none() {
        return Err(refused(
            "Orbit doesn't move network fees there.",
            "unknown_network",
            false,
        ));
    }
    Ok(chain)
}

fn gas_line<'a>(record: &'a Record, chain: &str) -> Option<&'a Line> {
    record
        .terms
        .lines
        .iter()
        .find(|l| l.kind == Kind::GasRoute && l.chain == chain)
}

impl Service {
    /// End Orbit's own gas transfer to `chain`, so the person can send it themselves. Only
    /// `state: "ended"` means the address may be shown: from then on Orbit sends nothing
    /// there. It never sends anything itself.
    pub(crate) async fn end_plan_gas_transfer(
        &self,
        args: EndPlanGasTransfer,
    ) -> Result<Value, PlanRefused> {
        let chain = other_network(&args.chain)?;
        let ctx = self.pipeline();
        if ctx.operator.is_none_or(|a| a.is_zero()) {
            return Err("Your agent's wallet isn't set up.".into());
        }
        let state = self.settings().state_dir();
        // No run is mid-plan while this decides.
        let _run = plan_lock(&state)?;
        let answer = |word: &str| {
            let mut out = json!({"state": word, "chain": chain});
            if word == "ended" && by_hand::earlier_may_still_arrive(&ctx, &chain) {
                out["may_still_arrive"] = json!(true);
            }
            out
        };
        // Already set: the same answer whatever the plan holds by now. A plan that was to hand it
        // back no longer does; if that can't be saved, the address isn't shown.
        if by_hand::keep(&ctx, &chain).await? {
            self.mark_ended(&chain).await;
            return Ok(answer("ended"));
        }
        let plan = fp::load(&state, &self.funding_plan_key()?)?;
        let mut step = None;
        if let Some(digest) = args.digest {
            let record = plan
                .as_ref()
                .filter(|r| r.digest == digest)
                .ok_or_else(|| refused(fp::CHANGED, "plan_changed", true))?;
            let line = gas_line(record, &chain).ok_or_else(|| {
                refused(
                    "This spending plan moves no network fees there.",
                    "no_gas_step",
                    false,
                )
            })?;
            match record.states.get(&line.id) {
                Some(LineState::Sent { .. }) => return Ok(answer("sent")),
                // With a file that can't be read the transfers are looked at, and it is written anew.
                Some(LineState::NotNeeded { .. })
                    if by_hand::current(&ctx, &chain) != Hold::Damaged =>
                {
                    return Ok(answer("not_needed"));
                }
                _ => {}
            }
        }
        // The plan's own step is read too, also without its digest.
        if let Some(LineState::Attempted { reference, .. } | LineState::Failed { reference, .. }) =
            plan.as_ref()
                .and_then(|r| r.states.get(&gas_line(r, &chain)?.id))
        {
            step = reference.parse::<B256>().ok();
        }
        let route = crate::heap_future::on_heap(|| self.gas_route()).await;
        let ended =
            by_hand::end(&ctx, route.routes(), &chain, plan.map(|r| r.digest), step).await?;
        Ok(match ended {
            End::Ended => {
                // The hold is what counts; a step not marked now is marked by the next run.
                self.mark_ended(&chain).await;
                answer("ended")
            }
            End::Sent => answer("sent"),
            End::Unknown => answer("unknown"),
        })
    }

    /// The saved plan's open gas step on `chain` is over. The file keeps `not_needed`, which
    /// every version reads; answers say `ended`. The caller holds the plan's lock.
    async fn mark_ended(&self, chain: &str) {
        let state = self.settings().state_dir();
        let Ok(key) = self.funding_plan_key() else {
            return;
        };
        let Ok(Some(mut record)) = fp::load(&state, &key) else {
            return;
        };
        let Some(id) = gas_line(&record, chain).map(|l| l.id.clone()) else {
            return;
        };
        if !record.states.get(&id).is_some_and(LineState::open) {
            return;
        }
        record.mark(
            &id,
            LineState::NotNeeded {
                at: chrono::Utc::now().timestamp(),
            },
        );
        if super::funding_plan_tools::fp_save(&state, &key, &record)
            .await
            .is_err()
        {
            tracing::warn!("a gas step the person took over couldn't be marked in the plan");
        }
    }

    /// A due gas step on a network whose gas the person sends themselves; `None` when they
    /// don't. `Ok`: nothing is left to do for it. `Err`: why it waits. Nothing is priced or sent.
    pub(super) async fn by_hand_due(
        &self,
        record: &Record,
        line: &Line,
        operator: Address,
    ) -> Option<Result<(), String>> {
        let ctx = self.pipeline();
        let hold = by_hand::current(&ctx, &line.chain);
        if !hold.holds() {
            return None;
        }
        let machine = self.plan_safe(&line.chain).map(|s| s.0);
        let need = self
            .setup_need_with_ceiling(&line.chain, operator, machine.as_deref())
            .await
            .map(|n| n.need);
        if need.is_some_and(|n| n.is_zero()) {
            by_hand::lift_now(&ctx, &line.chain, Lift::Arrived).await;
            return Some(Ok(()));
        }
        Some(match hold {
            Hold::Held { handed_back } if handed_back != Some(record.digest) => Ok(()),
            _ => Err(by_hand::held_words(&line.chain)),
        })
    }

    /// Note `record` as the plan that hands `chain`'s gas back. Refused when it has no such step.
    pub(super) async fn note_hand_back(
        &self,
        chain: &str,
        record: &Record,
    ) -> Result<(), PlanRefused> {
        if gas_line(record, chain).is_none() {
            return Err(refused(
                "Orbit has no network fees to send there right now. Try again in a moment.",
                "no_gas_step",
                true,
            ));
        }
        let (ctx, chain, digest) = (self.pipeline(), chain.to_owned(), record.digest);
        tokio::task::spawn_blocking(move || by_hand::hand_back_with(&ctx, &chain, digest))
            .await
            .map_err(|_| fp::CHANGED.to_string())??;
        Ok(())
    }

    /// `record` hands a network's gas back and waits for the owner's approval. A plain refresh
    /// keeps it: pages and agents send that without a click, and the plan made instead would
    /// leave the hold in place although the owner had just approved.
    pub(super) fn hand_back_waits(&self, record: &Record, at: i64) -> bool {
        record.status(at) == fp::Status::AwaitingApproval
            && by_hand::networks(&self.pipeline())
                .into_iter()
                .any(|(_, hold)| {
                    hold == Hold::Held {
                        handed_back: Some(record.digest),
                    }
                })
    }

    /// For the setup status while such a plan waits: it may have taken the place of an approved
    /// one, whose other steps then wait with it, so the agent can remind the person.
    pub(super) fn hand_back_pointer(&self, record: &Record, at: i64) -> Option<Value> {
        if !self.hand_back_waits(record, at) {
            return None;
        }
        let guardian = record.terms.lines.iter().any(|l| {
            l.kind == Kind::Guardian && record.states.get(&l.id).is_some_and(LineState::open)
        });
        let protection = if guardian {
            " The gas for the wallet that protects their positions waits for it too."
        } else {
            ""
        };
        Some(
            json!({"status": "awaiting_approval", "digest": record.digest,
            "expires_at": record.terms.expires_at,
            "guardian_gas_waits": guardian,
            "next": format!("The user handed network fees back to Orbit, and the new spending plan needs their approval. Orbit sends nothing from it until then.{protection} Remind them: they approve it on the owner page, or in chat with present_funding_plan_for_signing."),
            "next_call": "present_funding_plan_for_signing"}),
        )
    }

    /// The person can't send it after all: a new plan in which Orbit does, for what is still
    /// missing. The hold ends only once the owner approves that plan. `hand_back` says what
    /// happened: `enough_there`, `transfer_open`, `wallet_unread`, or `plan` with the plan.
    pub(crate) async fn hand_back_gas_transfer(
        &self,
        args: HandBackGasTransfer,
    ) -> Result<Value, PlanRefused> {
        let chain = other_network(&args.hand_back)?;
        let ctx = self.pipeline();
        let operator = ctx
            .operator
            .filter(|a| !a.is_zero())
            .ok_or("Your agent's wallet isn't set up.")?;
        let chain_id = crate::chain::chain_id_for(&chain).ok_or("Unknown network")?;
        let says = |word: &str| json!({"hand_back": word, "chain": chain});
        // One on its way, or one Orbit still waits for. Unreadable counts as open.
        if !matches!(
            crate::gas_route::pending_route_to(&ctx, chain_id, operator),
            Ok(None)
        ) {
            return Ok(says("transfer_open"));
        }
        let machine = self.plan_safe(&chain).map(|s| s.0);
        let need = self
            .with_chosen_connections(crate::heap_future::on_heap(|| {
                self.setup_need_with_ceiling(&chain, operator, machine.as_deref())
            }))
            .await
            .map(|n| n.need);
        match need {
            None => return Ok(says("wallet_unread")),
            Some(need) if need.is_zero() => {
                by_hand::lift_now(&ctx, &chain, Lift::Arrived).await;
                return Ok(says("enough_there"));
            }
            Some(_) => {}
        }
        let mut out = match self.approved_hand_back(&chain).await? {
            Some(plan) => plan,
            None => self
                .funding_plan_read_for(GetFundingPlanArgs::default(), Some(&chain))
                .await
                .map_err(|e| {
                    if e.message == fp::PLAN_BUSY {
                        refused(e.message, "plan_busy", true)
                    } else {
                        e
                    }
                })?,
        };
        super::plan_relay_word::note(&ctx, &mut out);
        out["hand_back"] = json!("plan");
        if by_hand::earlier_may_still_arrive(&ctx, &chain) {
            out["may_still_arrive"] = json!(true);
        }
        Ok(out)
    }

    /// The owner already approved the plan that hands `chain` back, but Orbit stopped before the
    /// hold ended: it ends now, and nothing is approved a second time.
    async fn approved_hand_back(&self, chain: &str) -> Result<Option<Value>, PlanRefused> {
        let ctx = self.pipeline();
        let Hold::Held {
            handed_back: Some(digest),
        } = by_hand::current(&ctx, chain)
        else {
            return Ok(None);
        };
        let at = chrono::Utc::now().timestamp();
        let plan = fp::load(&self.settings().state_dir(), &self.funding_plan_key()?)?
            .filter(|r| r.digest == digest && r.status(at) == fp::Status::Active);
        let Some(plan) = plan else {
            return Ok(None);
        };
        by_hand::lift_now(&ctx, chain, Lift::Approved(digest)).await;
        Ok(Some(fp::public(&plan, at)))
    }
}
