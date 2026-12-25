//! Protection approved with the setup, held up by an earlier top-up of the protection wallet that
//! may still arrive: Orbit looks again by itself until that is decided, for at most a day.
//!
//! The saved note gives no permission. It only says "look again": whether anything is sent is
//! decided each time by the unused setup approval, through the same start as right after the setup
//! ([`Service::enable_protection_under_setup_consent`]). Without a note nothing is read from the
//! network.
use super::*;

/// The pause between two looks, and how long Orbit goes on by itself.
const LOOK_EVERY_S: i64 = 300;
const LOOK_FOR_S: i64 = 24 * 3600;
/// What the person reads meanwhile. True only while Orbit goes on by itself.
pub(super) const WAITING_WORDS: &str = "Protection isn't on yet. Orbit is waiting for an earlier top-up of your protection wallet to settle and then goes on by itself.";
/// The agent's step meanwhile.
pub(super) const WAITING_NEXT: &str = "Orbit is waiting for an earlier top-up of the protection wallet (see waiting_for_top_up) and turns protection on by itself, as approved with the setup. Tell the user owner_words. Don't call enable_guardian_protection and don't ask for an approval; read get_protection_plan again after next_check_at.";

/// Written after a refusal with nothing signed, under the enable.lock of that attempt.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub(super) struct TopUpWait {
    /// The setup batch whose approval is meant, and what it was given for.
    digest: B256,
    safe: Address,
    chain_id: u64,
    guardian: Address,
    operator: Address,
    /// The earlier top-ups that were open.
    top_ups: Vec<String>,
    since: i64,
    next_at: i64,
}
/// What is known of the top-ups Orbit waited for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Waited {
    /// It didn't wait, or none of them arrived.
    Nothing,
    /// One arrived: the setup approval covered that one, so it pays no second.
    Arrived,
    /// The note or a row can't be read: nothing may be sent, and nothing is decided.
    Unread,
}
pub(super) fn wait_path(state: &Path, machine: &str) -> PathBuf {
    disclosure_dir(state, machine).join("waits-for-top-up.json")
}
/// `None`: there is no note. `Some(None)`: there is one that can't be read.
fn read(state: &Path, machine: &str) -> Option<Option<TopUpWait>> {
    let path = wait_path(state, machine);
    if matches!(std::fs::symlink_metadata(&path), Err(e) if e.kind() == std::io::ErrorKind::NotFound)
    {
        return None;
    }
    let bytes = std::fs::read(path).ok();
    Some(bytes.and_then(|b| serde_json::from_slice(&b).ok()))
}
fn write(state: &Path, machine: &str, wait: &TopUpWait) -> bool {
    serde_json::to_vec(wait)
        .is_ok_and(|b| crate::perms::write_private(&wait_path(state, machine), &b).is_ok())
}
/// The earlier top-ups of this Safe that may still arrive; `None` when Orbit's records can't be read.
pub(super) fn open_top_ups(ctx: &PipelineCtx, identity: &Identity) -> Option<Vec<String>> {
    let cfg = ctx.settings.machines.get(&identity.safe)?;
    let state = ctx.settings.state_dir();
    let payer = writes::earlier_top_up::Payer {
        state: &state,
        machine: &identity.safe,
        safe: cfg.safe,
        chain: &cfg.chain,
        operator: ctx.operator?,
    };
    let open = writes::earlier_top_up::open(&ctx.indexer, &payer, "").ok()?;
    Some(open.into_iter().map(|(row, _)| row.id).collect())
}

impl Service {
    /// The note as it would be written now for the setup batch `digest`.
    fn new_wait(&self, machine: &str, digest: B256, now: i64) -> Option<TopUpWait> {
        let ctx = self.pipeline();
        let cfg = ctx.settings.machines.get(machine)?;
        let guardian = crate::settings::guardian_address_for(cfg, &ctx.settings.state_dir())?;
        Some(TopUpWait {
            digest,
            safe: cfg.safe,
            chain_id: crate::chain::chain_id_for(&cfg.chain)?,
            guardian: guardian.address,
            operator: ctx.operator?,
            top_ups: vec![],
            since: now,
            next_at: now + LOOK_EVERY_S,
        })
    }
    /// The saved note, only while it names exactly this batch, Safe, network and both wallets.
    pub(super) fn top_up_wait(&self, machine: &str, digest: B256) -> Option<TopUpWait> {
        let wait = read(&self.settings().state_dir(), machine)??;
        let same = self.new_wait(machine, digest, 0).is_some_and(|now| {
            (
                now.digest,
                now.safe,
                now.chain_id,
                now.guardian,
                now.operator,
            ) == (
                wait.digest,
                wait.safe,
                wait.chain_id,
                wait.guardian,
                wait.operator,
            )
        });
        same.then_some(wait)
    }
    /// Notes that Orbit looks again. A wait that goes on keeps its beginning.
    pub(super) fn wait_for_top_up(&self, machine: &str, digest: B256, top_ups: Vec<String>) {
        let now = chrono::Utc::now().timestamp();
        let Some(mut wait) = self.new_wait(machine, digest, now) else {
            return;
        };
        wait.top_ups = top_ups;
        if let Some(earlier) = self.top_up_wait(machine, digest) {
            wait.since = earlier.since;
            wait.top_ups.extend(earlier.top_ups);
            wait.top_ups.sort_unstable();
            wait.top_ups.dedup();
        }
        write(&self.settings().state_dir(), machine, &wait);
    }
    /// How the top-ups Orbit waited for stand, whoever saw them. Only [`Waited::Nothing`] leaves
    /// the setup approval free to pay.
    pub(super) fn waited_top_ups(&self, machine: &str, digest: B256) -> Waited {
        use crate::reliability::status::{EXECUTED, EXECUTED_ATTESTED};
        let wait = match read(&self.settings().state_dir(), machine) {
            None => return Waited::Nothing,
            Some(Some(other)) if other.digest != digest => return Waited::Nothing,
            Some(_) => self.top_up_wait(machine, digest),
        };
        let Some(wait) = wait else {
            return Waited::Unread;
        };
        let ctx = self.pipeline();
        let Ok(store) = ctx.indexer.lock() else {
            return Waited::Unread;
        };
        let mut all = Waited::Nothing;
        for id in &wait.top_ups {
            match store.get_operation(id) {
                Ok(Some(row)) if [EXECUTED, EXECUTED_ATTESTED].contains(&row.status.as_str()) => {
                    return Waited::Arrived;
                }
                Ok(Some(_)) => {}
                _ => all = Waited::Unread,
            }
        }
        all
    }
    /// Whether a payment under the setup approval may still go out after Orbit waited: not once a
    /// person turned protection off, nor once a top-up it waited for arrived. Asked again right
    /// before it is signed and sent.
    pub(super) fn wait_may_send(&self, machine: &str) -> bool {
        let state = self.settings().state_dir();
        if read(&state, machine).is_none() {
            return true;
        }
        crate::watchdog_autostart::turned_off(&state).is_none()
            && self
                .executed_first_setup_digest(machine)
                .is_some_and(|d| self.waited_top_ups(machine, d) == Waited::Nothing)
    }
    fn sends_paused(&self) -> bool {
        let ctx = self.pipeline();
        let default = ctx.settings.mcp.execution_paused;
        ctx.indexer.lock().map_or(true, |store| {
            store.execution_paused(default).unwrap_or(true)
        })
    }
    /// Ends the wait and leaves protection to the person. The approval isn't used by that; it just
    /// turns nothing on by itself any more.
    fn hand_wait_to_the_person(&self, machine: &str, digest: B256) {
        if self.record_setup_attempts_gave_up(machine, digest) || !self.setup_consent_open(machine)
        {
            self.end_top_up_wait(machine);
        }
    }
    fn end_top_up_wait(&self, machine: &str) {
        let _ = std::fs::remove_file(wait_path(&self.settings().state_dir(), machine));
    }

    /// One pass over the saved notes, in the acting process. Returns the attempts it made.
    pub(super) async fn top_up_waits_once(&self, now: i64) -> usize {
        let settings = self.settings();
        let state = settings.state_dir();
        let mut attempts = 0;
        for machine in settings.machines.keys() {
            let Some(saved) = read(&state, machine) else {
                continue;
            };
            if !self.renewal_check_may_act() {
                return attempts;
            }
            let Some(digest) = self.executed_first_setup_digest(machine) else {
                // The batch can't be read now: nothing is sent, and the note still remembers which
                // top-ups were open.
                if let Some(wait) = saved.filter(|w| now - w.since >= LOOK_FOR_S) {
                    self.hand_wait_to_the_person(machine, wait.digest);
                }
                continue;
            };
            if saved.is_some_and(|w| w.digest != digest) {
                self.end_top_up_wait(machine);
                continue;
            }
            attempts += usize::from(self.top_up_wait_round(machine, digest, now).await);
        }
        attempts
    }
    async fn top_up_wait_round(&self, machine: &str, digest: B256, now: i64) -> bool {
        let state = self.settings().state_dir();
        if !self.setup_consent_open(machine) {
            self.end_top_up_wait(machine);
            return false;
        }
        let over = |wait: &TopUpWait| now - wait.since >= LOOK_FOR_S;
        let Some(wait) = self.top_up_wait(machine, digest).filter(|w| !over(w)) else {
            self.hand_wait_to_the_person(machine, digest);
            return false;
        };
        if crate::watchdog_autostart::turned_off(&state).is_some() {
            self.hand_wait_to_the_person(machine, digest);
            return false;
        }
        // A next look further away than one pause comes from a clock that was set back since.
        let not_due = now < wait.next_at && wait.next_at <= now + LOOK_EVERY_S;
        if not_due || self.sends_paused() {
            return false;
        }
        {
            let Some(_enable) = enable_lock_soon(&state).await else {
                return false;
            };
            // Counted before the attempt, so one that is cut short isn't repeated at once.
            let Some(mut wait) = self.top_up_wait(machine, digest) else {
                return false;
            };
            wait.next_at = now + LOOK_EVERY_S;
            if !write(&state, machine, &wait) {
                return false;
            }
        }
        let answer = self.enable_protection_under_setup_consent(machine).await;
        let goes_on = match &answer {
            // A read failed or another request held the lock: nothing was decided.
            None => self.setup_consent_open(machine),
            Some(a) => {
                a["waits_for_top_up"] == true
                    || a["reason"].as_str().is_some_and(|r| r.starts_with(BUSY))
            }
        };
        if !goes_on {
            self.end_top_up_wait(machine);
        }
        true
    }

    /// The plan while Orbit goes on by itself: complete as always, but nothing to approve or to turn
    /// on, and nothing that reads as a refusal.
    pub(super) fn with_top_up_wait(&self, identity: &Identity, mut v: Value) -> Value {
        v["waiting_for_top_up"] = Value::Null;
        let Some(next_at) = self.shown_top_up_wait(identity, &v) else {
            return v;
        };
        v["waiting_for_top_up"] = json!({"owner_words": WAITING_WORDS, "next_check_at": next_at});
        v["available"] = json!(false);
        v["lastEnable"] = json!("none");
        v["next"] = json!(WAITING_NEXT);
        for field in ["refusal", "already_approved_by", "earlier_top_up"] {
            v[field] = Value::Null;
        }
        v
    }
    fn shown_top_up_wait(&self, identity: &Identity, v: &Value) -> Option<i64> {
        let machine = &identity.safe;
        let digest = self.executed_first_setup_digest(machine)?;
        let wait = self.top_up_wait(machine, digest)?;
        let goes_on = v["available"] == true
            && v["route"] == "operator_native"
            && self.setup_consent_open(machine)
            && self.waited_top_ups(machine, digest) == Waited::Nothing
            && chrono::Utc::now().timestamp() - wait.since < LOOK_FOR_S
            && crate::watchdog_autostart::turned_off(&self.settings().state_dir()).is_none()
            && !self.sends_paused()
            && !self.protection_watching(identity);
        goes_on.then_some(wait.next_at)
    }
}
