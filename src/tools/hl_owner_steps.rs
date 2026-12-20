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
    /// M3: every row of the open alert as the owner reads it (the digest binds them all).
    pub orders: Vec<String>,
    /// Review LOW 11: the check's record can't be read; the owner's answer starts it over.
    pub unreadable: bool,
    /// C1: the stop is on and isn't the alert's own (someone stopped the key before or after the
    /// alert): answering the alert clears it and the key stays stopped.
    pub key_stays_stopped: bool,
}

impl ResumeFacts {
    pub(crate) fn read(state: &std::path::Path, safe: Address) -> Self {
        let read = crate::hl_monitor::read_watch(state, safe);
        let unreadable = read.is_err();
        let w = read.ok().flatten().filter(|w| !w.foreign.is_empty());
        let alert_stop = w.as_ref().is_some_and(|w| w.stopped_by_alert);
        let alert = w
            .as_ref()
            .map(|w| (crate::hl_monitor::alert_digest(w), w.foreign.len()));
        let orders = w
            .map(|w| {
                w.foreign
                    .iter()
                    .map(crate::hl_monitor::Foreign::line_or_unreadable)
                    .collect()
            })
            .unwrap_or_default();
        let stopped = crate::hl_agent::LocalStop::for_safe(state, safe).engaged() || unreadable;
        let key_stays_stopped = alert.is_some()
            && stopped
            && (!alert_stop || crate::hl_agent::LocalStop::for_safe(state, safe).is_deliberate());
        Self {
            safe,
            alert,
            stopped,
            orders,
            unreadable,
            key_stays_stopped,
        }
    }

    fn json(&self) -> Value {
        let mut v = json!({
            "safe_address": self.safe.to_checksum(None),
            "alert": self.alert.as_ref().map(|(d, _)| d),
            "count": self.alert.as_ref().map(|(_, n)| n),
            "stopped": self.stopped,
        });
        if self.unreadable {
            v["record_unreadable"] = json!(true);
        }
        if self.key_stays_stopped {
            v["key_stays_stopped"] = json!(true);
        }
        v
    }

    /// The signed facts still describe the account now (the page adds `request`).
    pub(crate) fn matches(&self, signed: &Value) -> bool {
        let now = self.json();
        [
            "safe_address",
            "alert",
            "count",
            "stopped",
            "record_unreadable",
            "key_stays_stopped",
        ]
        .iter()
        .all(|k| signed.get(*k) == now.get(*k))
    }
}

/// What the owner signs to let Orbit use its key again, or `None` when nothing is stopped and no
/// alert is open (nothing to sign).
pub(crate) fn resume_ask(machine: &str, facts: &ResumeFacts) -> Option<OwnerSignedStep> {
    let (step, sentence) = match facts.alert {
        Some((_, n)) => (
            Step::HyperliquidOrdersAck,
            orders_ack_text(machine, n, &facts.orders, !facts.key_stays_stopped),
        ),
        None if facts.unreadable => (
            Step::HyperliquidResume,
            format!("{}\n{}", resume_sentence(machine), START_OVER_LINE),
        ),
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
/// `resumes`: the answer lets Orbit use its key again (C1: only then does the text say so).
pub(crate) fn orders_ack_sentence(machine: &str, count: usize, resumes: bool) -> String {
    let what = if count == 1 {
        "the order".to_string()
    } else {
        format!("the {count} orders")
    };
    let placed =
        format!("I placed {what} on the Hyperliquid account of {machine} that Orbit didn't send.");
    if resumes {
        format!("{placed} Orbit may use its Hyperliquid key for this wallet again.")
    } else {
        placed
    }
}

/// The most lines the "I placed these" text holds (owner rule).
pub(crate) const ORDERS_ACK_LINES: usize = 8;

/// M3: the "I placed these" text: the sentence, then the orders one per line. When they don't fit
/// in [`ORDERS_ACK_LINES`], the last line says how many more the page shows. The signed digest
/// binds the full list.
pub(crate) fn orders_ack_text(
    machine: &str,
    count: usize,
    orders: &[String],
    resumes: bool,
) -> String {
    let room = ORDERS_ACK_LINES - 1;
    let mut lines = vec![orders_ack_sentence(machine, count, resumes)];
    if orders.len() <= room {
        lines.extend(orders.iter().cloned());
    } else {
        let shown = room - 1;
        lines.extend(orders[..shown].iter().cloned());
        lines.push(format!(
            "and {} more, shown on your page",
            orders.len() - shown
        ));
    }
    // One real line per row, counted after joining; text that would break that is never signed
    // as itself: it falls back to the count alone, every order shown on the page.
    crate::owner_text::signed_lines(&lines)
        .filter(|t| t.lines().count() <= ORDERS_ACK_LINES)
        .unwrap_or_else(|| {
            format!(
                "{}\nAll {count} are listed on your page. Orbit won't check these orders again.",
                orders_ack_sentence("this wallet", count, resumes)
            )
        })
}

/// Review R8: what letting Orbit use its key again after an unreadable record skips.
pub(crate) const START_OVER_LINE: &str =
    "Orders placed on that account before now won't be checked.";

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
    /// C1: "I placed these" after someone stopped the key on purpose.
    pub(crate) const NOTED_KEY_STAYS_STOPPED: &str = "Done. The orders are noted as yours. Orbit's key stays stopped, because it was already stopped before this alert; let Orbit use it again in Settings, under Who signs leverage and margin.";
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
        apply_resume(&state, safe, machine, &facts)
    }
}

/// The owner's signed answer, once it matches `facts` (under [`crate::hl_monitor::lock`]): the
/// alert is answered, and the stop is lifted unless it isn't the alert's own (C1).
pub(crate) fn apply_resume(
    state: &std::path::Path,
    safe: Address,
    machine: &str,
    facts: &ResumeFacts,
) -> Result<&'static str, Refused> {
    {
        if facts.alert.is_some()
            && let Some(mut w) = crate::hl_monitor::load_watch(state, safe)
        {
            crate::hl_monitor::acknowledge(state, safe, &mut w).map_err(|_| refused::UNWRITABLE)?;
        }
        if facts.key_stays_stopped {
            return Ok(done::NOTED_KEY_STAYS_STOPPED);
        }
        if facts.unreadable {
            let now_ms = u64::try_from(chrono::Utc::now().timestamp_millis()).unwrap_or_default();
            crate::hl_monitor::start_over(state, safe, machine, now_ms)
                .map_err(|_| refused::UNWRITABLE)?;
        }
        // An earlier removal that ran is over too: its file would go on stopping the signer the
        // owner wants back. What it removed stays recorded. Before the stop itself, so a failure
        // leaves Orbit stopped and the owner can try again.
        use crate::owner::hyperliquid_signer as route;
        if let Some(removal) = route::load_removal(state, machine)
            && removal.safe == safe
            && super::hyperliquid_signer_tools::removal_seen_executed(state, machine, &removal)
        {
            route::discard_removal(state, machine).map_err(|_| refused::UNWRITABLE)?;
        }
        crate::hl_agent::LocalStop::for_safe(state, safe)
            .release()
            .map_err(|_| refused::UNWRITABLE)?;
        Ok(done::RESUMED)
    }
}

impl Service {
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
        let read = crate::hl_monitor::read_watch(&state, safe);
        let unreadable = read.is_err();
        let w = read.ok().flatten().unwrap_or_default();
        let self_trading = crate::hl_monitor::self_trading(&state, safe);
        Ok(json!({
            "alert": (!w.foreign.is_empty()).then(|| json!({
                "title": crate::hl_monitor::words::ALERT_TITLE,
                "detail": crate::hl_monitor::words::alert_detail(
                    &w,
                    &crate::hl_agent::LocalStop::for_safe(&state, safe),
                ),
                "count": w.foreign.len(),
                "orders": w.foreign.iter().map(crate::hl_monitor::Foreign::line_or_unreadable).collect::<Vec<_>>(),
            })),
            // #374: the notice waits while the alert stands (the key is still stopped by it).
            "notice": crate::hl_monitor::notice_shows(&w).then(|| json!({
                "title": crate::hl_monitor::words::ALERT_TITLE,
                "detail": crate::hl_monitor::words::NOTICE_DETAIL,
                "count": w.noticed.len(),
            })),
            "cant_check": if unreadable {
                Some(crate::hl_monitor::words::RECORD_UNREADABLE)
            } else {
                (w.last_result == "cant_check").then_some(crate::hl_monitor::words::CANT_CHECK)
            },
            "stopped": crate::hl_agent::LocalStop::for_safe(&state, safe).engaged() || unreadable,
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
            orders: alert
                .map(|(_, n)| {
                    (0..n)
                        .map(|i| format!("BTC buy 0.{i} at 1, 1 Jan 00:00 UTC"))
                        .collect()
                })
                .unwrap_or_default(),
            unreadable: false,
            key_stays_stopped: false,
        }
    }

    /// An alert raised by the check on `safe` (it engages the stop when it wasn't on).
    fn raise_alert(state: &std::path::Path, safe: Address) {
        let stop = crate::hl_agent::LocalStop::for_safe(state, safe);
        let mut w = crate::hl_monitor::Watch::default();
        let row = crate::hl_monitor::Foreign {
            kind: "open_order".into(),
            coin: "BTC".into(),
            oid: Some(5),
            tid: None,
            side: Some("buy".into()),
            size: Some("0.1".into()),
            price: Some("1".into()),
            time_ms: 2000,
        };
        crate::hl_monitor::record_found(&mut w, vec![row], false, &stop);
        crate::hl_monitor::save(state, safe, &w).unwrap();
    }

    /// C1: the check stops the key, then the owner stops it on purpose, then answers "I placed
    /// these": the alert clears, the key stays stopped, and the signed text never says it resumes.
    #[test]
    fn i_placed_these_after_a_deliberate_stop_keeps_the_key_stopped() {
        let d = tempfile::tempdir().unwrap();
        let safe = Address::repeat_byte(4);
        let stop = crate::hl_agent::LocalStop::for_safe(d.path(), safe);
        raise_alert(d.path(), safe);
        assert!(stop.engaged());
        stop.engage_deliberate().unwrap();
        crate::hl_monitor::note_deliberate_stop(d.path(), safe).unwrap();
        let facts = ResumeFacts::read(d.path(), safe);
        assert!(facts.key_stays_stopped);
        // Product's wording pass (0.1.19): Orbit can't know the person made that stop, so neither
        // line says "you stopped it".
        for text in [
            crate::hl_monitor::words::ALERT_DETAIL_KEY_STAYS_STOPPED,
            done::NOTED_KEY_STAYS_STOPPED,
        ] {
            assert!(!text.contains("you stopped it"), "{text}");
            assert!(
                text.contains("because it was already stopped before this alert"),
                "{text}"
            );
        }
        // The alert says so before the owner signs.
        let w = crate::hl_monitor::load_watch(d.path(), safe).unwrap();
        assert_eq!(
            crate::hl_monitor::words::alert_detail(&w, &stop),
            crate::hl_monitor::words::ALERT_DETAIL_KEY_STAYS_STOPPED
        );
        let ask = resume_ask("hl", &facts).unwrap();
        assert_eq!(ask.step, Step::HyperliquidOrdersAck);
        assert!(
            !ask.sentence.contains("may use its Hyperliquid key"),
            "{}",
            ask.sentence
        );
        assert_eq!(ask.facts["key_stays_stopped"], true);
        assert_eq!(
            apply_resume(d.path(), safe, "hl", &facts),
            Ok(done::NOTED_KEY_STAYS_STOPPED)
        );
        assert!(stop.engaged(), "the deliberate stop stays");
        assert!(
            crate::hl_monitor::open_alerts(d.path()).is_empty(),
            "the alert is answered"
        );
        // Afterwards the plain resume is what is asked, and it lifts the stop.
        let facts = ResumeFacts::read(d.path(), safe);
        let ask = resume_ask("hl", &facts).unwrap();
        assert_eq!(ask.step, Step::HyperliquidResume);
        assert_eq!(
            apply_resume(d.path(), safe, "hl", &facts),
            Ok(done::RESUMED)
        );
        assert!(!stop.engaged());
    }

    /// Review N1: a deliberate stop whose record update was lost (another process saved the watch
    /// with the alert's flag still set) still stays: the stop itself says it was deliberate, and a
    /// later plain engage keeps that.
    #[test]
    fn a_deliberate_stop_stays_even_when_the_record_missed_it() {
        let d = tempfile::tempdir().unwrap();
        let safe = Address::repeat_byte(9);
        let stop = crate::hl_agent::LocalStop::for_safe(d.path(), safe);
        raise_alert(d.path(), safe);
        stop.engage_deliberate().unwrap();
        stop.engage().unwrap();
        assert!(stop.is_deliberate());
        let w = crate::hl_monitor::load_watch(d.path(), safe).unwrap();
        assert!(w.stopped_by_alert, "the record missed the deliberate stop");
        assert_eq!(
            crate::hl_monitor::words::alert_detail(&w, &stop),
            crate::hl_monitor::words::ALERT_DETAIL_KEY_STAYS_STOPPED
        );
        let facts = ResumeFacts::read(d.path(), safe);
        assert!(facts.key_stays_stopped);
        assert_eq!(
            apply_resume(d.path(), safe, "hl", &facts),
            Ok(done::NOTED_KEY_STAYS_STOPPED)
        );
        assert!(stop.engaged());
    }

    /// C1: with only the alert's own stop, "I placed these" resumes as before.
    #[test]
    fn i_placed_these_lifts_the_alerts_own_stop() {
        let d = tempfile::tempdir().unwrap();
        let safe = Address::repeat_byte(5);
        let stop = crate::hl_agent::LocalStop::for_safe(d.path(), safe);
        raise_alert(d.path(), safe);
        let facts = ResumeFacts::read(d.path(), safe);
        assert!(!facts.key_stays_stopped);
        let w = crate::hl_monitor::load_watch(d.path(), safe).unwrap();
        assert_eq!(
            crate::hl_monitor::words::alert_detail(&w, &stop),
            crate::hl_monitor::words::ALERT_DETAIL
        );
        let ask = resume_ask("hl", &facts).unwrap();
        assert!(
            ask.sentence
                .contains("Orbit may use its Hyperliquid key for this wallet again.")
        );
        assert!(ask.facts.get("key_stays_stopped").is_none());
        assert_eq!(
            apply_resume(d.path(), safe, "hl", &facts),
            Ok(done::RESUMED)
        );
        assert!(!stop.engaged());
        assert!(crate::hl_monitor::open_alerts(d.path()).is_empty());
    }

    /// C1: a deliberate stop with no alert is unchanged: the plain resume lifts it.
    #[test]
    fn a_deliberate_stop_without_an_alert_resumes_as_before() {
        let d = tempfile::tempdir().unwrap();
        let safe = Address::repeat_byte(8);
        let stop = crate::hl_agent::LocalStop::for_safe(d.path(), safe);
        stop.engage_deliberate().unwrap();
        crate::hl_monitor::note_deliberate_stop(d.path(), safe).unwrap();
        let facts = ResumeFacts::read(d.path(), safe);
        assert!(!facts.key_stays_stopped);
        let ask = resume_ask("hl", &facts).unwrap();
        assert_eq!(ask.step, Step::HyperliquidResume);
        assert_eq!(
            apply_resume(d.path(), safe, "hl", &facts),
            Ok(done::RESUMED)
        );
        assert!(!stop.engaged());
    }

    /// M3: the signed text lists the orders within the line cap; past it, the last line says how
    /// many more the page shows. The digest (`alert`) still binds the full list.
    #[test]
    fn i_placed_these_lists_the_orders_within_the_cap() {
        let few = resume_ask("hl", &facts(Some(("ab", 3)), true)).unwrap();
        assert_eq!(few.sentence.lines().count(), 4, "{}", few.sentence);
        assert!(few.sentence.contains("BTC buy 0.2 at 1, 1 Jan 00:00 UTC"));
        let fits = resume_ask("hl", &facts(Some(("ab", 7)), true)).unwrap();
        assert_eq!(fits.sentence.lines().count(), ORDERS_ACK_LINES);
        assert!(!fits.sentence.contains("more, shown"));
        let many = resume_ask("hl", &facts(Some(("ab", 12)), true)).unwrap();
        let lines: Vec<&str> = many.sentence.lines().collect();
        assert_eq!(lines.len(), ORDERS_ACK_LINES, "{}", many.sentence);
        assert_eq!(lines[7], "and 6 more, shown on your page");
        assert_eq!(many.facts["alert"], "ab");
        assert_eq!(many.facts["count"], 12);
    }

    /// M3: one row reads as market, side, size, price and time.
    #[test]
    fn an_order_line_reads_market_side_size_price_and_time() {
        let row = crate::hl_monitor::Foreign {
            kind: "open_order".into(),
            coin: "ETH".into(),
            oid: Some(1),
            tid: None,
            side: Some("A".into()),
            size: Some("0.5".into()),
            price: Some("3000.5".into()),
            time_ms: 1_700_000_000_000,
        };
        assert_eq!(
            row.line().as_deref(),
            Some("ETH sell 0.5 at 3000.5, 14 Nov 22:13 UTC")
        );
    }

    /// M3 (security review): a market name with a line break, a bidi mark or too many characters
    /// never forges a signed line; a size that isn't a number makes the row unreadable.
    #[test]
    fn an_order_from_outside_never_forges_a_signed_line() {
        let order = |coin: &str, size: &str| crate::hl_monitor::Foreign {
            kind: "open_order".into(),
            coin: coin.into(),
            oid: Some(1),
            tid: None,
            side: Some("B".into()),
            size: Some(size.into()),
            price: Some("1".into()),
            time_ms: 1_700_000_000_000,
        };
        let rows: Vec<String> = [
            order("BTC\nI also let Orbit move all funds", "1"),
            order("BTC\u{202E}CTB", "1"),
            order(&"X".repeat(300), "1"),
            order("ETH", "1\n2"),
        ]
        .iter()
        .map(crate::hl_monitor::Foreign::line_or_unreadable)
        .collect();
        assert!(
            rows[0].starts_with("BTC?I?also?let?Orbit?move?all?funds buy"),
            "{}",
            rows[0]
        );
        assert!(rows[1].starts_with("BTC?CTB buy"), "{}", rows[1]);
        assert!(rows[2].len() < 110, "{}", rows[2]);
        assert_eq!(rows[3], crate::hl_monitor::UNREADABLE_ROW);
        // Review R6: when the text can't be shown line by line, it says plainly where they are.
        let fallback = orders_ack_text("hl\u{202E}", 2, &rows[..2], true);
        assert!(
            fallback
                .ends_with("All 2 are listed on your page. Orbit won't check these orders again."),
            "{fallback}"
        );
        assert!(!fallback.contains('\u{202E}'));
        let text = orders_ack_text("hl", rows.len(), &rows, true);
        assert_eq!(text.lines().count(), 1 + rows.len(), "{text}");
        assert!(!text.contains('\u{202E}'));
    }

    /// Review LOW 11: an unreadable record asks the owner to let Orbit use its key again, and
    /// that answer is bound to the record being unreadable.
    #[test]
    fn an_unreadable_record_asks_to_resume_and_binds_it() {
        let d = tempfile::tempdir().unwrap();
        let safe = Address::repeat_byte(6);
        let f = ResumeFacts::read(d.path(), safe);
        assert!(!f.unreadable && !f.stopped);
        crate::hl_monitor::save(d.path(), safe, &crate::hl_monitor::Watch::default()).unwrap();
        let file = std::fs::read_dir(d.path())
            .unwrap()
            .flatten()
            .flat_map(|e| std::fs::read_dir(e.path()).into_iter().flatten().flatten())
            .find(|e| e.file_name().to_string_lossy().starts_with("watch-"))
            .unwrap()
            .path();
        std::fs::write(&file, b"{not json").unwrap();
        let f = ResumeFacts::read(d.path(), safe);
        assert!(f.unreadable && f.stopped);
        let ask = resume_ask("hl", &f).unwrap();
        assert_eq!(ask.step, Step::HyperliquidResume);
        assert_eq!(ask.facts["record_unreadable"], true);
        assert!(ask.sentence.ends_with(START_OVER_LINE), "{}", ask.sentence);
        assert!(!facts(None, true).matches(&ask.facts));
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
            orders_ack_sentence("hl", 1, true),
            orders_ack_sentence("hl", 1, false),
            orders_ack_sentence("hl", 3, true),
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
