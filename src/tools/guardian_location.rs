//! DIA-3421 / DIA-3547: where a Safe's guardian (the owner page's "protection wallet") is kept.
//!
//! Owner decision (11 Dec, Q2): it stays on this computer by default, created with the agent's
//! wallet in setup, with no added step. Keeping it on another device is an optional choice: Orbit
//! records that device's address as `[safes.<name>].guardian_address` and holds no key for it.
//! Going back to this computer removes that line (and creates the local key if there is none).
//!
//! Either move changes who can pause the agent, so once a Safe is set up it is the owner's step,
//! signed by a wallet that controls that Safe: chat through `configure_guardian`, the page through
//! `POST /api/settings/guardian/{machine}`. Both build the same question ([`guardian_location_ask`])
//! and run the same change ([`Service::move_guardian`]).

use super::Service;
use super::owner_chat_steps::{NOT_ITS_OWNER, OwnerSignedStep};
use crate::chat_confirm::{Refused, Step};
use crate::safety::audit_log::AuditOutcome;
use crate::settings::GuardianKept;
use alloy::primitives::Address;
use serde_json::{Value, json};

/// Where the owner asks for the guardian to be kept.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum GuardianMove {
    ThisComputer,
    AnotherDevice(Address),
}

impl GuardianMove {
    /// The page's request: `{"kept_on":"this_computer"}` or
    /// `{"kept_on":"another_device","guardian_address":"0x…"}`. Anything else is unreadable.
    pub(crate) fn from_body(body: &Value) -> Option<Self> {
        let obj = body.as_object()?;
        if obj
            .keys()
            .any(|k| k != "kept_on" && k != "guardian_address")
        {
            return None;
        }
        match obj.get("kept_on")?.as_str()? {
            "this_computer" if !obj.contains_key("guardian_address") => Some(Self::ThisComputer),
            "another_device" => obj
                .get("guardian_address")?
                .as_str()?
                .trim()
                .parse()
                .ok()
                .map(Self::AnotherDevice),
            _ => None,
        }
    }

    pub(crate) fn kept_on(self) -> GuardianKept {
        match self {
            Self::ThisComputer => GuardianKept::ThisComputer,
            Self::AnotherDevice(_) => GuardianKept::AnotherDevice,
        }
    }
}

/// What allowed a move to run, as the owner-signature gate decided it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Approval {
    /// No Safe was ever set up here, so there is no owner wallet to ask.
    NoOwnerYet,
    /// The gate found nothing to change: the move may write nothing.
    NoChange,
    /// The owner signed for a move from this declared address (`None`: none declared).
    Signed { declared_now: Option<Address> },
}

impl Approval {
    /// The page gate's decision for this request. A handler reached without one writes nothing.
    pub(crate) fn from_gate(gate: Option<&crate::owner::owner_signed::Gate>) -> Self {
        use crate::owner::owner_signed::Gate;
        match gate {
            Some(Gate::NoOwnerYet) => Self::NoOwnerYet,
            Some(Gate::Signed { facts }) => Self::Signed {
                declared_now: facts
                    .get("declared_now")
                    .and_then(Value::as_str)
                    .and_then(|a| a.parse().ok()),
            },
            Some(Gate::Waived | Gate::NotNeeded) | None => Self::NoChange,
        }
    }
}

/// The owner's words for each refusal. Nothing is ever changed when one is returned.
pub(crate) mod refused {
    use crate::chat_confirm::Refused;
    pub(crate) const ZERO: Refused = Refused {
        code: "guardian_zero",
        message: "That isn't a wallet address. Nothing was saved. Enter the address of the wallet on your other device.",
    };
    pub(crate) const IS_SAFE: Refused = Refused {
        code: "guardian_is_safe",
        message: "That's the address of the wallet you're protecting, not a protection wallet. Nothing was saved. Enter the address of the wallet on your other device.",
    };
    pub(crate) const IS_ORBITS: Refused = Refused {
        code: "guardian_is_orbits",
        message: "That's a wallet Orbit itself uses or keeps on this computer, so it isn't on another device. Nothing was saved. Enter the address of the wallet on your other device.",
    };
    pub(crate) const HELD_UNREADABLE: Refused = Refused {
        code: "held_unreadable",
        message: "Orbit couldn't read the list of wallets it keeps on this computer, so it can't check this address. Nothing was saved. Try again.",
    };
    pub(crate) const UNKNOWN_SAFE: Refused = Refused {
        code: "safe_not_found",
        message: "Orbit can't find this wallet in its settings. Nothing was saved. Reload the page and try again.",
    };
    pub(crate) const NOT_SAVED: Refused = Refused {
        code: "guardian_not_saved",
        message: "Orbit couldn't save this change. Nothing was changed. Reload the page and try again.",
    };
    /// The state changed between the decision about a signature and the change itself.
    pub(crate) const CHANGED: Refused = Refused {
        code: "confirmation_changed",
        message: "Something changed since you asked, so this wasn't done. Nothing was changed. Try again.",
    };
    pub(crate) const KEY_NOT_CREATED: Refused = Refused {
        code: "guardian_key_not_created",
        message: "Orbit couldn't create a protection wallet on this computer. Nothing was changed. Try again.",
    };
}

/// The move is saved but its Safe approval couldn't be put in Pending changes.
pub(crate) const STAGING_FAILED: &str = "The move isn't in effect yet, and Orbit couldn't add it to Pending changes just now. Make the same choice again in a moment.";

/// The signed sentences (owner rule: short, plain, at most a few lines).
pub(crate) fn guardian_location_sentence(machine: &str, to: GuardianMove) -> String {
    match to {
        GuardianMove::AnotherDevice(address) => format!(
            "Keep the protection wallet for \"{machine}\" on another device: {}. Orbit on this computer can then no longer pause your agent.",
            address.to_checksum(None)
        ),
        GuardianMove::ThisComputer => format!(
            "Keep the protection wallet for \"{machine}\" on this computer again. Any program running as you on this computer could then use it."
        ),
    }
}

/// The owner's question for moving `machine`'s guardian: bound to the Safe, the address declared
/// now and the requested place, so an answer never fits another move.
pub(crate) fn guardian_location_ask(
    machine: &str,
    declared_now: Option<Address>,
    to: GuardianMove,
) -> OwnerSignedStep {
    OwnerSignedStep {
        step: Step::GuardianLocation,
        safes: vec![machine.to_string()],
        facts: json!({
            "kept_on": to.kept_on().as_str(),
            "guardian_address": match to {
                GuardianMove::AnotherDevice(a) => Some(a.to_checksum(None)),
                GuardianMove::ThisComputer => None,
            },
            "declared_now": declared_now.map(|a| a.to_checksum(None)),
        }),
        sentence: guardian_location_sentence(machine, to),
        call_again: "configure_guardian with the same arguments plus confirm and signature",
        no_common_owner: NOT_ITS_OWNER,
        via_reference: false,
    }
}

/// What a move would do, checked before anyone is asked to sign.
pub(crate) struct Checked {
    /// The address the config declares now (`None`: the guardian is on this computer).
    pub declared_now: Option<Address>,
    /// False when the guardian is already kept where asked: nothing to sign, nothing to write.
    pub changes: bool,
}

impl Service {
    /// Refuse a move that can't be right; say whether it changes anything.
    pub(crate) fn check_guardian_move(
        &self,
        machine: &str,
        to: GuardianMove,
    ) -> Result<Checked, Refused> {
        let settings = self.settings();
        let cfg = settings
            .machines
            .get(machine)
            .ok_or(refused::UNKNOWN_SAFE)?;
        let state = settings.state_dir();
        let declared_now = cfg.guardian_address.filter(|a| !a.is_zero());
        let local = crate::settings::keystore_recorded_address(
            &crate::settings::guardian_keystore_path(&state),
        );
        let kept = crate::settings::guardian_kept(cfg, &state);
        match to {
            GuardianMove::ThisComputer => Ok(Checked {
                declared_now,
                // A declaration that names the local key is still this computer, but the line goes
                // so the config says what the owner chose.
                changes: declared_now.is_some() || local.is_none(),
            }),
            GuardianMove::AnotherDevice(address) => {
                if address.is_zero() {
                    return Err(refused::ZERO);
                }
                if address == cfg.safe {
                    return Err(refused::IS_SAFE);
                }
                if declared_now == Some(address) && kept == Some(GuardianKept::AnotherDevice) {
                    return Ok(Checked {
                        declared_now,
                        changes: false,
                    });
                }
                let held = crate::held_addresses::HeldAddresses::collect(
                    &settings,
                    self.signer_operator(),
                )
                .map_err(|_| refused::HELD_UNREADABLE)?;
                if held.contains(address) || local == Some(address) {
                    return Err(refused::IS_ORBITS);
                }
                Ok(Checked {
                    declared_now,
                    changes: true,
                })
            }
        }
    }

    /// Make the move: write or remove `guardian_address` for `machine`, creating the local guardian
    /// key first when going back to this computer without one, then reload the settings. The
    /// caller has already had the owner's signature when one is needed.
    pub(crate) async fn move_guardian(
        &self,
        machine: &str,
        to: GuardianMove,
        approval: Approval,
    ) -> Result<Value, Refused> {
        // Check and write under one lock, against what the gate decided: a change that appeared
        // after a "no signature needed" decision, or a different starting point than the one the
        // owner signed for, is refused, never written.
        let config_write = self.config_write_guard().await;
        let checked = self.check_guardian_move(machine, to)?;
        match approval {
            Approval::NoOwnerYet => {}
            Approval::NoChange if checked.changes => return Err(refused::CHANGED),
            Approval::NoChange => {}
            Approval::Signed { declared_now } if checked.declared_now != declared_now => {
                return Err(refused::CHANGED);
            }
            Approval::Signed { .. } => {}
        }
        let settings = self.settings();
        if !checked.changes {
            drop(config_write);
            // A move the owner already signed for that the Safe hasn't approved yet is put back in
            // Pending changes (an item taken out, an expired review); nothing new is decided here.
            let safe_change = self.restage_guardian_move(machine).await;
            let mut done = answer(machine, to, false, None, json!(null));
            if let Some(change) = safe_change {
                if change["staged"] == true {
                    done["tell_the_user"] = json!(format!(
                        "Your protection wallet is already kept there. {}",
                        crate::guardian_move::NOT_IN_EFFECT
                    ));
                }
                done["safe_change"] = change;
            }
            return Ok(done);
        }
        let guardian_before = settings
            .machines
            .get(machine)
            .and_then(|cfg| crate::settings::guardian_address_for(cfg, &settings.state_dir()))
            .map(|g| g.address);
        let mut created = None;
        if to == GuardianMove::ThisComputer
            && crate::settings::keystore_recorded_address(&crate::settings::guardian_keystore_path(
                &settings.state_dir(),
            ))
            .is_none()
        {
            use crate::keystore_wizard as kw;
            let p = kw::parse_role(Some("guardian"))
                .map_err(|_| refused::KEY_NOT_CREATED)
                .and_then(|role| {
                    kw::provision(
                        &settings.state_dir().join("keystore"),
                        role,
                        None,
                        &settings.config_path(),
                        chrono::Utc::now().timestamp(),
                    )
                    .map_err(|_| refused::KEY_NOT_CREATED)
                })?;
            created = Some(p.address);
        }
        let new = match to {
            GuardianMove::AnotherDevice(a) => Some(a),
            GuardianMove::ThisComputer => None,
        };
        let backup = if checked.declared_now.is_some() || new.is_some() {
            Some(
                crate::safe_config::set_guardian_address(
                    &settings.config_path(),
                    machine,
                    checked.declared_now,
                    new,
                )
                .map_err(|_| refused::NOT_SAVED)?,
            )
        } else {
            None
        };
        self.pipeline().audit.record(
            "configure_guardian",
            machine,
            "local",
            AuditOutcome::PolicyEvaluated,
            &json!({
                "kept_on": to.kept_on().as_str(),
                "guardian_address": new.map(|a| a.to_checksum(None)),
                "replaced": checked.declared_now.map(|a| a.to_checksum(None)),
                "created_here": created.map(|a| a.to_checksum(None)),
                "backup": backup,
            })
            .to_string(),
            None,
            None,
            None,
            None,
        );
        let refresh = self.apply_refresh().await;
        drop(config_write);
        let safe_change = self.stage_guardian_move(machine, guardian_before).await;
        let mut done = answer(machine, to, true, created, refresh);
        done["safe_change"] = safe_change;
        if done["safe_change"]["needed"] == true {
            let first = match to {
                GuardianMove::AnotherDevice(_) => {
                    "Saved. Your protection wallet is now the one on your other device, and Orbit keeps no key for it. Keep protection running on that device."
                }
                GuardianMove::ThisComputer => {
                    "Saved. Your protection wallet is kept on this computer again."
                }
            };
            let then = if done["safe_change"]["staged"] == true {
                crate::guardian_move::NOT_IN_EFFECT
            } else {
                STAGING_FAILED
            };
            done["tell_the_user"] = json!(format!("{first} {then}"));
            done["next"] = json!(if done["safe_change"]["staged"] == true {
                "The Safe's module must agree: the change (addGuardian for the new guardian, removeGuardian for the old one while the module lists it) is in Pending changes for one approval in the Safe app. Until get_onboarding_status shows guardian_move.in_effect true the move is not in effect; never say the old guardian was removed while guardian_move.old_guardian_still_authorized is true."
            } else {
                "Saved, but the Safe change could not be put in Pending changes (safe_change.error). Call configure_guardian again with the same arguments to retry (no signature: nothing changes in Orbit's settings). Until get_onboarding_status shows guardian_move.in_effect true the move is not in effect."
            });
        } else if done["safe_change"]["staged"] == false && done["safe_change"].get("why").is_none()
        {
            // The module already lists only the guardian Orbit names now.
            done["tell_the_user"] = json!(match to {
                GuardianMove::AnotherDevice(_) => {
                    "Saved. Your protection wallet is now the one on your other device, and Orbit keeps no key for it. Keep protection running on that device."
                }
                GuardianMove::ThisComputer => {
                    "Saved. Your protection wallet is kept on this computer again."
                }
            });
            done["next"] = json!(
                "Nothing for the Safe to approve: its module already lists only this guardian."
            );
        }
        Ok(done)
    }

    /// After a move on a Safe whose module exists, stage the change the Safe must approve as
    /// module-settings reviews in its Pending changes: add the guardian Orbit names now, and
    /// remove the one it named before while the module still lists it. One approval in the Safe
    /// app runs both. Earlier guardian items are replaced, so moving back undoes a pending move.
    /// Before setup the onboarding batch adds the guardian instead, and nothing is staged here.
    async fn stage_guardian_move(&self, machine: &str, from: Option<Address>) -> Value {
        let settings = self.settings();
        let Some(cfg) = settings.machines.get(machine).cloned() else {
            return json!({"needed": false});
        };
        if cfg.module.is_zero() || cfg.safe.is_zero() {
            return json!({"needed": false, "why": "no module yet: the setup batch adds the guardian"});
        }
        let Some(to) =
            crate::settings::guardian_address_for(&cfg, &settings.state_dir()).map(|g| g.address)
        else {
            return json!({"needed": false});
        };
        // A module not created yet: the setup batch adds the guardian Orbit names when it runs.
        if let Ok(provider) = self.providers().get(&cfg.chain) {
            use alloy::providers::Provider;
            let code = tokio::time::timeout(
                std::time::Duration::from_secs(10),
                provider.get_code_at(cfg.module),
            )
            .await;
            if let Ok(Ok(code)) = code
                && code.is_empty()
            {
                return json!({"needed": false, "why": "no module yet: the setup batch adds the guardian"});
            }
        }
        let prior = crate::guardian_move::read(&settings.state_dir(), machine, &cfg);
        let record = crate::guardian_move::MoveRecord {
            safe: cfg.safe,
            module: cfg.module,
            previous: crate::guardian_move::previous_for(prior.as_ref(), from, to),
            to,
            at_unix: chrono::Utc::now().timestamp(),
        };
        if let Err(e) = crate::guardian_move::record(&settings.state_dir(), machine, &record) {
            return json!({"needed": true, "staged": false, "error": e});
        }
        self.stage_recorded(machine, &cfg, &record).await
    }

    /// Stage the recorded move again when there is one for this Safe; `None` without a record.
    async fn restage_guardian_move(&self, machine: &str) -> Option<Value> {
        let settings = self.settings();
        let cfg = settings.machines.get(machine).cloned()?;
        let record = crate::guardian_move::read(&settings.state_dir(), machine, &cfg)?;
        let now = crate::settings::guardian_address_for(&cfg, &settings.state_dir())?.address;
        (now == record.to).then_some(())?;
        Some(self.stage_recorded(machine, &cfg, &record).await)
    }

    async fn stage_recorded(
        &self,
        machine: &str,
        cfg: &crate::settings::MachineConfig,
        record: &crate::guardian_move::MoveRecord,
    ) -> Value {
        stage_guardian_change(&self.pipeline(), machine, cfg, record).await
    }
}

/// Put the Safe change for `record` in `machine`'s Pending changes, replacing earlier guardian
/// items: `addGuardian` for the new guardian and `removeGuardian` for the old one, each only
/// when the module doesn't already say so. One approval in the Safe app runs both.
pub(crate) async fn stage_guardian_change(
    ctx: &crate::pipeline::PipelineCtx,
    machine: &str,
    cfg: &crate::settings::MachineConfig,
    record: &crate::guardian_move::MoveRecord,
) -> Value {
    use crate::owner::checkout_drafts::{self as drafts, Intent, Scope};
    use crate::owner::module_settings::{self as ms, Edit};
    let Some(chain_id) = crate::chain::chain_id_for(&cfg.chain) else {
        return json!({"needed": true, "staged": false, "error": "Network identity is unavailable"});
    };
    let scope = Scope {
        safe: machine.to_string(),
        expected_safe: cfg.safe,
        expected_chain_id: chain_id,
        module: cfg.module,
    };
    let _send = ctx.send_lock.lock().await;
    let mut draft = match drafts::load(ctx, &scope) {
        Ok(d) => d,
        Err(e) => return json!({"needed": true, "staged": false, "error": e.to_string()}),
    };
    // Earlier guardian items go: the record is the owner's latest choice.
    let earlier: Vec<(String, String, Address, bool)> = draft
        .items
        .iter()
        .filter_map(|item| match &item.intent {
            Intent::ModuleControl { review_id } => {
                match ms::load_for_checkout(ctx, machine, review_id).ok()?.edit {
                    Edit::SetGuardian {
                        guardian,
                        authorized,
                    } => Some((item.id.clone(), review_id.clone(), guardian, authorized)),
                    _ => None,
                }
            }
            _ => None,
        })
        .collect();
    for (id, ..) in &earlier {
        match drafts::remove(ctx, &scope, draft.revision, id) {
            Ok(d) => draft = d,
            Err(e) => return json!({"needed": true, "staged": false, "error": e.to_string()}),
        }
    }
    let mut wanted = vec![(record.to, true)];
    wanted.extend(
        record
            .previous
            .iter()
            .filter(|old| **old != record.to)
            .map(|old| (*old, false)),
    );
    let mut staged = Vec::new();
    for (guardian, authorized) in wanted {
        let edit = Edit::SetGuardian {
            guardian,
            authorized,
        };
        let prepared = match ms::prepare(ctx, machine, edit, ms::Selection::default(), None).await {
            Ok(review) => Ok(review.id),
            // The same review made within the same second as one just taken out: put it back.
            Err(e) if e.sentence == "Review already exists; reopen the existing review" => earlier
                .iter()
                .find(|(_, _, g, a)| *g == guardian && *a == authorized)
                .map(|(_, review_id, ..)| review_id.clone())
                .ok_or(e),
            Err(e) => Err(e),
        };
        match prepared {
            Ok(review_id) => match drafts::add(
                ctx,
                &scope,
                draft.revision,
                Intent::ModuleControl { review_id },
            ) {
                Ok(d) => {
                    draft = d;
                    staged.push(json!({
                        "call": if authorized { "addGuardian" } else { "removeGuardian" },
                        "guardian": guardian.to_checksum(None),
                    }));
                }
                Err(e) => {
                    return json!({"needed": true, "staged": false, "error": e.to_string()});
                }
            },
            // Already as wanted on chain: nothing to approve for this one.
            Err(e) if e.sentence == "These settings are already active" => {}
            Err(e) => {
                return json!({"needed": true, "staged": false, "error": e.sentence, "retry": e.retry});
            }
        }
    }
    json!({
        "needed": !staged.is_empty(),
        "staged": !staged.is_empty(),
        "calls": staged,
        "where": "Pending changes",
    })
}

fn answer(
    machine: &str,
    to: GuardianMove,
    changed: bool,
    created: Option<Address>,
    refresh: Value,
) -> Value {
    let tell_the_user = match (to, changed) {
        (_, false) => "Nothing to change: your protection wallet is already kept there.",
        (GuardianMove::AnotherDevice(_), true) => {
            "Saved. Your protection wallet is now the one on your other device, and Orbit keeps no key for it. Keep protection running on that device. It can pause your agent once your wallet has approved it in the Safe app."
        }
        (GuardianMove::ThisComputer, true) => {
            "Saved. Your protection wallet is kept on this computer again. It can pause your agent once your wallet has approved it in the Safe app."
        }
    };
    json!({
        "safe": machine,
        "kept_on": to.kept_on().as_str(),
        "guardian_address": match to {
            GuardianMove::AnotherDevice(a) => Some(a.to_checksum(None)),
            GuardianMove::ThisComputer => None,
        },
        "changed": changed,
        "created_on_this_computer": created.map(|a| a.to_checksum(None)),
        "refresh": refresh,
        "tell_the_user": tell_the_user,
        "next": if changed {
            "Read get_onboarding_status for this Safe. Until the Safe's module lists this guardian (its guardian_authorized check), the setup batch includes addGuardian for the owner to approve in the Safe app. A guardian kept on another device needs its watchdog run there."
        } else {
            "Nothing changed."
        },
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_page_request_names_one_place_and_nothing_else() {
        let a = Address::repeat_byte(0x77);
        assert_eq!(
            GuardianMove::from_body(&json!({"kept_on": "this_computer"})),
            Some(GuardianMove::ThisComputer)
        );
        assert_eq!(
            GuardianMove::from_body(
                &json!({"kept_on": "another_device", "guardian_address": format!("{a:?}")})
            ),
            Some(GuardianMove::AnotherDevice(a))
        );
        for bad in [
            json!({}),
            json!(null),
            json!({"kept_on": "another_device"}),
            json!({"kept_on": "another_device", "guardian_address": "not an address"}),
            json!({"kept_on": "this_computer", "guardian_address": format!("{a:?}")}),
            json!({"kept_on": "elsewhere"}),
            json!({"kept_on": "this_computer", "extra": 1}),
        ] {
            assert_eq!(GuardianMove::from_body(&bad), None, "{bad}");
        }
    }

    #[test]
    fn the_owner_texts_are_short_plain_and_say_what_to_do() {
        let a = Address::repeat_byte(0x77);
        for to in [GuardianMove::ThisComputer, GuardianMove::AnotherDevice(a)] {
            let s = guardian_location_sentence("north", to);
            assert!(s.lines().count() <= 6, "{s}");
            assert!(!s.contains('_'), "{s}");
            let t = answer("north", to, true, None, json!(null))["tell_the_user"]
                .as_str()
                .unwrap()
                .to_string();
            assert!(!t.contains('_') && !t.contains("guardian"), "{t}");
        }
        for r in [
            refused::ZERO,
            refused::IS_SAFE,
            refused::IS_ORBITS,
            refused::HELD_UNREADABLE,
            refused::UNKNOWN_SAFE,
            refused::NOT_SAVED,
            refused::KEY_NOT_CREATED,
            refused::CHANGED,
        ] {
            assert!(r.message.contains("Nothing was"), "{}", r.message);
            assert!(!r.message.contains('_'), "{}", r.message);
        }
    }
}
