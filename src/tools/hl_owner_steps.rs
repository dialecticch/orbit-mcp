//! DIA-3417 / DIA-3544: the owner's answers about Orbit's Hyperliquid key, each signed by the
//! Safe's owner wallet (class A), from chat or the owner page:
//!
//! - "I placed these" clears the alert about orders Orbit didn't send and lets Orbit use its key
//!   again ([`Step::HyperliquidOrdersAck`]);
//! - with no alert, letting Orbit use its stopped key again ([`Step::HyperliquidResume`]);
//! - "I also trade this account myself" turns the alert into a notice
//!   ([`Step::HyperliquidSelfTrading`]); turning it off needs no signature (it protects more).
//!
//! Stopping Orbit's key stays one call: it only lowers risk.

use super::Service;
use super::owner_chat_steps::{NOT_ITS_OWNER, OwnerSignedStep};
use crate::chat_confirm::{Refused, Step};
use alloy::primitives::Address;
use serde_json::{Value, json};

/// The owner's words for each refusal. Nothing is changed when one is returned.
pub(crate) mod refused {
    use crate::chat_confirm::Refused;
    pub(crate) const NOT_HYPEREVM: Refused = Refused {
        code: "not_a_hyperliquid_wallet",
        message: "This wallet isn't on HyperEVM, so it has no Hyperliquid account. Nothing was changed.",
    };
    pub(crate) const CHANGED: Refused = Refused {
        code: "confirmation_changed",
        message: "Something changed on your Hyperliquid account since you were asked. Nothing was changed. Please look again and confirm.",
    };
    pub(crate) const UNWRITABLE: Refused = Refused {
        code: "record_unwritable",
        message: "Orbit couldn't save this on this computer. Nothing was changed.",
    };
    pub(crate) const NO_SIGNATURE: Refused = Refused {
        code: "owner_signature_required",
        message: "This needs your wallet's approval. Nothing was changed.",
    };
}

/// What letting Orbit use its key again is about, read now.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ResumeFacts {
    pub safe: Address,
    /// The open alert's digest and its number of rows.
    pub alert: Option<(String, usize)>,
    /// The stop on Orbit's key is on.
    pub stopped: bool,
}

impl ResumeFacts {
    pub(crate) fn read(state: &std::path::Path, safe: Address) -> Self {
        let alert = crate::hl_monitor::load_watch(state, safe)
            .filter(|w| !w.foreign.is_empty())
            .map(|w| (crate::hl_monitor::alert_digest(&w), w.foreign.len()));
        let stopped = crate::hl_agent::LocalStop::for_safe(state, safe).engaged();
        Self {
            safe,
            alert,
            stopped,
        }
    }

    fn json(&self) -> Value {
        json!({
            "safe_address": self.safe.to_checksum(None),
            "alert": self.alert.as_ref().map(|(d, _)| d),
            "count": self.alert.as_ref().map(|(_, n)| n),
            "stopped": self.stopped,
        })
    }

    /// The signed facts still describe the account now (the page adds `request`).
    pub(crate) fn matches(&self, signed: &Value) -> bool {
        let now = self.json();
        ["safe_address", "alert", "count", "stopped"]
            .iter()
            .all(|k| signed.get(*k) == now.get(*k))
    }
}

/// What the owner signs to let Orbit use its key again, or `None` when nothing is stopped and no
/// alert is open (nothing to sign).
pub(crate) fn resume_ask(machine: &str, facts: &ResumeFacts) -> Option<OwnerSignedStep> {
    let (step, sentence) = match facts.alert {
        Some((_, n)) => (Step::HyperliquidOrdersAck, orders_ack_sentence(machine, n)),
        None if facts.stopped => (Step::HyperliquidResume, resume_sentence(machine)),
        None => return None,
    };
    Some(OwnerSignedStep {
        step,
        safes: vec![machine.to_string()],
        facts: facts.json(),
        sentence,
        call_again: "set_hyperliquid_agent_stopped with the same arguments plus confirm and signature",
        no_common_owner: NOT_ITS_OWNER,
        via_reference: false,
    })
}

/// "I also trade this account myself", on. Off needs no signature.
pub(crate) fn self_trading_ask(machine: &str, safe: Address) -> OwnerSignedStep {
    OwnerSignedStep {
        step: Step::HyperliquidSelfTrading,
        safes: vec![machine.to_string()],
        facts: json!({"safe_address": safe.to_checksum(None), "on": true}),
        sentence: self_trading_sentence(machine),
        call_again: "the owner page",
        no_common_owner: NOT_ITS_OWNER,
        via_reference: false,
    }
}

/// The signed texts (owner rule: at most 6 lines; the Safe is the owner's "wallet").
pub(crate) fn orders_ack_sentence(machine: &str, count: usize) -> String {
    let what = if count == 1 {
        "the order".to_string()
    } else {
        format!("the {count} orders")
    };
    format!(
        "I placed {what} on the Hyperliquid account of {machine} that Orbit didn't send. Orbit may use its Hyperliquid key for this wallet again."
    )
}

pub(crate) fn resume_sentence(machine: &str) -> String {
    format!("Let Orbit use its Hyperliquid key for {machine} again.")
}

pub(crate) fn self_trading_sentence(machine: &str) -> String {
    format!(
        "I also trade the Hyperliquid account of {machine} myself. When it shows orders Orbit didn't send, show me a notice and keep Orbit's key working."
    )
}

/// The owner's words after each answer.
pub(crate) mod done {
    pub(crate) const RESUMED: &str = "Done. Orbit uses its Hyperliquid key for this wallet again.";
    pub(crate) const NOTHING_STOPPED: &str =
        "Orbit already uses its Hyperliquid key for this wallet. Nothing was changed.";
    pub(crate) const NOTICE_SEEN: &str = "Got it.";
}

impl Service {
    /// The configured HyperEVM Safe named `machine`.
    pub(crate) fn hl_safe(&self, machine: &str) -> Result<Address, Refused> {
        let settings = self.settings();
        let cfg = settings
            .machines
            .get(machine)
            .ok_or(crate::chat_confirm::UNKNOWN)?;
        if crate::chain::chain_id_for(&cfg.chain) != Some(crate::watchdog_hyperliquid::CHAIN_ID) {
            return Err(refused::NOT_HYPEREVM);
        }
        Ok(cfg.safe)
    }

    /// The owner page's question for `POST /api/hyperliquid/{machine}/resume`.
    pub(crate) fn hl_resume_page_ask(
        &self,
        machine: &str,
    ) -> Result<Option<OwnerSignedStep>, Refused> {
        let safe = self.hl_safe(machine)?;
        Ok(resume_ask(
            machine,
            &ResumeFacts::read(&self.settings().state_dir(), safe),
        ))
    }

    /// Let Orbit use its key again, after the owner signed `signed` (`None`: the gate found
    /// nothing to sign). Checked again and written under the monitor's lock, so an alert found
    /// after the owner was asked is never cleared by an answer about another one.
    pub(crate) fn hl_resume_apply(
        &self,
        machine: &str,
        signed: Option<&Value>,
    ) -> Result<&'static str, Refused> {
        let safe = self.hl_safe(machine)?;
        let state = self.settings().state_dir();
        let _l = crate::hl_monitor::lock();
        let facts = ResumeFacts::read(&state, safe);
        let Some(signed) = signed else {
            return match resume_ask(machine, &facts) {
                None => Ok(done::NOTHING_STOPPED),
                Some(_) => Err(refused::CHANGED),
            };
        };
        if !facts.matches(signed) {
            return Err(refused::CHANGED);
        }
        if facts.alert.is_some()
            && let Some(mut w) = crate::hl_monitor::load_watch(&state, safe)
        {
            let now_ms = u64::try_from(chrono::Utc::now().timestamp_millis()).unwrap_or(0);
            crate::hl_monitor::acknowledge(&state, safe, &mut w, now_ms)
                .map_err(|_| refused::UNWRITABLE)?;
        }
        crate::hl_agent::LocalStop::for_safe(&state, safe)
            .release()
            .map_err(|_| refused::UNWRITABLE)?;
        Ok(done::RESUMED)
    }

    /// Turn "I also trade this account myself" on (`signed`: the facts the owner signed; `by`: who,
    /// when known) or off (no signature: it protects more).
    pub(crate) fn hl_self_trading_apply(
        &self,
        machine: &str,
        on: bool,
        signed: Option<&Value>,
        by: Option<Address>,
    ) -> Result<&'static str, Refused> {
        let safe = self.hl_safe(machine)?;
        let state = self.settings().state_dir();
        let now = chrono::Utc::now().timestamp();
        let _l = crate::hl_monitor::lock();
        if on {
            let signed = signed.ok_or(refused::NO_SIGNATURE)?;
            let ask = self_trading_ask(machine, safe);
            if signed.get("safe_address") != ask.facts.get("safe_address")
                || signed.get("on") != Some(&Value::Bool(true))
            {
                return Err(refused::CHANGED);
            }
        }
        crate::hl_monitor::set_self_trading(&state, safe, on, by, now)
            .map_err(|_| refused::UNWRITABLE)?;
        Ok(if on {
            crate::hl_monitor::words::SELF_TRADING_ON
        } else {
            crate::hl_monitor::words::SELF_TRADING_OFF
        })
    }

    /// The owner saw the notice (one click): it goes away. An open alert is never touched.
    pub(crate) fn hl_notice_seen(&self, machine: &str) -> Result<&'static str, Refused> {
        let safe = self.hl_safe(machine)?;
        let state = self.settings().state_dir();
        let _l = crate::hl_monitor::lock();
        if let Some(mut w) = crate::hl_monitor::load_watch(&state, safe) {
            crate::hl_monitor::dismiss_notice(&state, safe, &mut w)
                .map_err(|_| refused::UNWRITABLE)?;
        }
        Ok(done::NOTICE_SEEN)
    }

    /// For the owner page's Hyperliquid panel: the check's state for this wallet.
    pub(crate) fn hl_watch_view(&self, machine: &str) -> Result<Value, Refused> {
        let safe = self.hl_safe(machine)?;
        let state = self.settings().state_dir();
        let w = crate::hl_monitor::load_watch(&state, safe).unwrap_or_default();
        let self_trading = crate::hl_monitor::self_trading(&state, safe);
        Ok(json!({
            "alert": (!w.foreign.is_empty()).then(|| json!({
                "title": crate::hl_monitor::words::ALERT_TITLE,
                "detail": crate::hl_monitor::words::ALERT_DETAIL,
                "count": w.foreign.len(),
            })),
            "notice": (!w.noticed.is_empty()).then(|| json!({
                "title": crate::hl_monitor::words::ALERT_TITLE,
                "detail": crate::hl_monitor::words::NOTICE_DETAIL,
                "count": w.noticed.len(),
            })),
            "cant_check": (w.last_result == "cant_check")
                .then_some(crate::hl_monitor::words::CANT_CHECK),
            "stopped": crate::hl_agent::LocalStop::for_safe(&state, safe).engaged(),
            "self_trading": self_trading,
            "self_trading_words": if self_trading {
                crate::hl_monitor::words::SELF_TRADING_ON
            } else {
                crate::hl_monitor::words::SELF_TRADING_OFF
            },
            "switch": w.operator_is_agent.then_some(crate::hl_key::SWITCH_LINE),
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn facts(alert: Option<(&str, usize)>, stopped: bool) -> ResumeFacts {
        ResumeFacts {
            safe: Address::repeat_byte(7),
            alert: alert.map(|(d, n)| (d.to_string(), n)),
            stopped,
        }
    }

    #[test]
    fn nothing_stopped_asks_nothing() {
        assert!(resume_ask("hl", &facts(None, false)).is_none());
    }

    #[test]
    fn an_alert_asks_i_placed_these() {
        let ask = resume_ask("hl", &facts(Some(("ab", 2)), true)).unwrap();
        assert_eq!(ask.step, Step::HyperliquidOrdersAck);
        assert!(ask.sentence.contains("the 2 orders"), "{}", ask.sentence);
        assert_eq!(ask.safes, vec!["hl".to_string()]);
    }

    #[test]
    fn a_stop_alone_asks_to_resume() {
        let ask = resume_ask("hl", &facts(None, true)).unwrap();
        assert_eq!(ask.step, Step::HyperliquidResume);
    }

    #[test]
    fn an_answer_about_another_alert_does_not_match() {
        let asked = resume_ask("hl", &facts(Some(("ab", 1)), true)).unwrap();
        let mut signed = asked.facts.clone();
        signed["request"] = json!("page");
        assert!(facts(Some(("ab", 1)), true).matches(&signed));
        assert!(!facts(Some(("cd", 1)), true).matches(&signed));
        assert!(!facts(Some(("ab", 2)), true).matches(&signed));
        assert!(!facts(None, true).matches(&signed));
    }

    #[test]
    fn signed_sentences_are_short_and_say_wallet_not_safe() {
        for s in [
            orders_ack_sentence("hl", 1),
            orders_ack_sentence("hl", 3),
            resume_sentence("hl"),
            self_trading_sentence("hl"),
        ] {
            assert!(s.len() < 300, "{s}");
            assert!(
                !s.split(|c: char| !c.is_alphanumeric()).any(|w| w == "Safe"),
                "{s}"
            );
        }
    }
}
