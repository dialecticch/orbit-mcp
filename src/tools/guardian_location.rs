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
            return Ok(answer(machine, to, false, None, json!(null)));
        }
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
        Ok(answer(machine, to, true, created, refresh))
    }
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
