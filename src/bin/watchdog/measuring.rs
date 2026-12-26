//! Which connections one deposit or withdrawal is measured on, and what happens when none can.
//!
//! What a connection doesn't answer says nothing about the others: the whole measurement then runs
//! on one that has just shown that it serves the state before the transaction. If none does and that
//! can change, the action waits. After [`REMEASURE_TRIES`] looks the module's own check goes on
//! record, and the action stays on a list here for up to a day. Once a connection can measure it,
//! its loss replaces that record, at the time the action happened.
use alloy::primitives::B256;
use orbit_mcp::chain::block_tags::{
    CHECKED_ON_CHAIN, MEASURING, Past, alone, one_ignores, past_in, transaction_in,
};

use super::*;

/// So many stay open. For another one there's no room: it goes on record as not measured.
const MOST: usize = 100;
/// How long one stays open.
const WAITING_S: i64 = 86_400;
/// The longest pause between two looks at one of them.
const SLOWEST_S: i64 = 300;
/// So many are asked about in one round, and for so long.
const IN_ONE_ROUND: usize = 4;
const ROUND_AT_MOST: std::time::Duration = std::time::Duration::from_secs(12);
/// So many losses from before the look-back stay for them.
const OLDER_LOSSES: usize = 500;

/// An action on record with the module's own check only.
#[derive(Clone, serde::Serialize, serde::Deserialize)]
pub(super) struct Open {
    pub transaction_hash: B256,
    pub position_id: U256,
    pub block: u64,
    /// When its block was made. Its loss counts from then.
    pub ts_unix: i64,
    pub value_new: U256,
    /// The position's value after an earlier action in the same block.
    #[serde(default)]
    pub earlier: Option<U256>,
    #[serde(default)]
    pub looks: u32,
    #[serde(default)]
    pub next_unix: i64,
}

/// Actions that stay with the module's own check for good.
#[derive(Clone, Copy, serde::Serialize, serde::Deserialize)]
pub(super) struct GivenUp {
    pub count: u32,
    pub last_unix: i64,
}

/// One deposit or withdrawal to be measured.
pub(super) struct Move<'a> {
    pub tx: &'a str,
    pub hash: B256,
    pub block: u64,
    pub position: U256,
    pub value_new: U256,
    pub last_seen: Option<U256>,
    /// The position's value after an earlier action in the same block.
    pub earlier: Option<U256>,
    /// The time its loss is put on record with.
    pub stamp: i64,
}

/// What came of it.
pub(super) enum Measured {
    /// On record. Whether it has to be shown.
    Done { flagged: bool },
    /// Only its prices are missing: it waits with this.
    Prices(Retry),
    /// A read got no answer.
    Unanswered(String),
    /// No connection serves the state before it.
    Unserved(String),
}

/// What this round's connections say about the state before the action.
pub(super) async fn past_of(m: &MachineEntry, st: &MachineState, hash: B256, block: u64) -> Past {
    use alloy::consensus::Transaction as _;
    let tx = match transaction_in(&st.rpc_endpoints, hash).await {
        Ok(Some(tx)) if tx.block_number == Some(block) => tx,
        // In another block: that's judged where it's read.
        Ok(Some(tx)) if tx.block_number.is_some() => {
            return if st.no_history { Past::None } else { Past::All };
        }
        // Not served yet, or no answer.
        Ok(_) | Err(_) => return Past::Open,
    };
    let Some(before) = block.checked_sub(1) else {
        return Past::None;
    };
    let (sender, nonce) = (tx.inner.signer(), tx.nonce());
    past_in(&m.chain, &st.rpc_endpoints, sender, nonce, before).await
}

/// Measures it on the connections in `past`.
pub(super) async fn measure<P: Provider<alloy::network::Ethereum>>(
    provider: &P,
    m: &MachineEntry,
    name: &str,
    st: &mut MachineState,
    mv: &Move<'_>,
    past: &Past,
) -> eyre::Result<Measured> {
    let listed = st.no_history;
    // Swaps later in this round go by it.
    let ignores = one_ignores(&m.chain, &st.rpc_endpoints);
    let done = match past {
        Past::All => {
            st.no_history = false;
            on(provider, m, name, st, mv, true).await
        }
        Past::None => {
            st.no_history = true;
            on(provider, m, name, st, mv, true).await
        }
        Past::Some(fit) => {
            st.no_history = false;
            on_one_of(fit, m, name, st, mv).await
        }
        Past::Open => Ok(Measured::Unserved(
            "no network connection could show the state before it".into(),
        )),
    };
    st.no_history = listed || ignores || *past == Past::None;
    done
}

/// One connection after the other, each for the whole measurement: no number comes from another.
async fn on_one_of(
    fit: &[String],
    m: &MachineEntry,
    name: &str,
    st: &mut MachineState,
    mv: &Move<'_>,
) -> eyre::Result<Measured> {
    for endpoint in fit {
        let Ok(one) = alone(endpoint) else {
            continue;
        };
        // What it puts on record comes last and at once, so nothing is left half done.
        let measuring = on(&one, m, name, st, mv, false);
        match tokio::time::timeout(MEASURING, measuring).await {
            Err(_) | Ok(Ok(Measured::Unanswered(_) | Measured::Unserved(_))) => {}
            Ok(done) => return done,
        }
    }
    Ok(Measured::Unserved(
        "no network connection finished measuring it".into(),
    ))
}

/// `late`: whether prices of today will do where the block's own aren't served.
async fn on<P: Provider<alloy::network::Ethereum>>(
    provider: &P,
    m: &MachineEntry,
    name: &str,
    st: &mut MachineState,
    mv: &Move<'_>,
    late: bool,
) -> eyre::Result<Measured> {
    let pid = mv.position.to_string();
    let before = read_before(
        provider,
        m.module,
        mv.hash,
        mv.block,
        mv.position,
        mv.earlier,
        st.no_history,
    )
    .await;
    match before {
        Err(e) => Ok(Measured::Unanswered(e.to_string())),
        Ok(Before::Unreadable(reason)) => Ok(Measured::Unserved(reason)),
        Ok(Before::Exact(prev, position_tokens, is_debt, issuers)) => {
            let valuing = Valuing::Exact {
                prev,
                new: mv.value_new,
                is_debt,
            };
            let loss = estimate_manage_priced(
                provider,
                m,
                st,
                mv.tx,
                &position_tokens,
                &issuers,
                mv.stamp,
                mv.block,
                valuing,
            )
            .await;
            match loss {
                Ok((_, true)) if !late => Ok(Measured::Unserved(
                    "it doesn't serve the prices of the block".into(),
                )),
                Ok((o, late)) => {
                    st.position_debt.insert(pid, is_debt);
                    tracing::info!(machine = %name, ref_id = %o.ref_id, kind = %o.kind, loss = %o.realized_loss_raw, allowed = %o.max_allowed_loss_raw, "manage observed");
                    record(st, o, late);
                    Ok(Measured::Done { flagged: false })
                }
                Err(Unvalued::Unanswered(why)) => {
                    st.position_debt.insert(pid, is_debt);
                    Ok(Measured::Unanswered(why))
                }
                Err(Unvalued::Cannot(why)) => {
                    st.position_debt.insert(pid, is_debt);
                    tracing::error!(machine = %name, ref_id = %mv.tx, reason = %orbit_mcp::redact::scrub(&why), "deposit or withdrawal could not be valued; recorded and moving on");
                    st.observations.push(unvalued(mv.tx, mv.stamp));
                    Ok(Measured::Done { flagged: true })
                }
            }
        }
        Ok(Before::Anomalous(reason)) => {
            let moved = vec![seen_move(st, &pid, mv.last_seen, mv.value_new)];
            let done = record_conservative(
                provider,
                m,
                name,
                st,
                mv.tx,
                mv.stamp,
                mv.block,
                ANOMALOUS,
                Valuing::Conservative(&moved),
                mv.last_seen.is_some(),
                &[],
                &reason,
            )
            .await?;
            Ok(if done {
                Measured::Done { flagged: true }
            } else {
                Measured::Prices(Retry::Conservative {
                    kind: ANOMALOUS.into(),
                    exempt: Vec::new(),
                    reason,
                    moves: moved,
                })
            })
        }
    }
}

/// The module's own check is on record for it: it stays open. Without room it's given up at once,
/// and no older one makes way.
pub(super) fn keep_open(st: &mut MachineState, p: &PendingMeasure, now: i64) {
    if st.open.len() >= MOST {
        given_up(st, now);
        return;
    }
    st.open.push(Open {
        transaction_hash: p.transaction_hash,
        position_id: p.position_id,
        block: p.block,
        ts_unix: p.ts_unix,
        value_new: p.value_new,
        earlier: p.earlier,
        looks: 0,
        next_unix: now,
    });
}

fn given_up(st: &mut MachineState, now: i64) {
    let so_far = st.given_up.map_or(0, |g| g.count);
    st.given_up = Some(GivenUp {
        count: so_far.saturating_add(1),
        last_unix: now,
    });
}

/// How long until the next look: longer each time, because some connections are paid per question.
fn pause_s(looks: u32) -> i64 {
    15_i64
        .saturating_mul(1 << looks.min(10))
        .clamp(15, SLOWEST_S)
}

fn due(p: &Open, now: i64) -> bool {
    // A time further ahead than any pause comes from a clock that was wrong.
    p.next_unix <= now || p.next_unix > now + SLOWEST_S
}

/// One look at those that are open and due. Whether they are enough for a pause is judged in the
/// time around each one.
pub(super) async fn round<P: Provider<alloy::network::Ethereum>>(
    provider: &P,
    m: &MachineEntry,
    name: &str,
    st: &mut MachineState,
    rules: &bleed::CircuitBreaker,
) {
    let now = chrono::Utc::now().timestamp();
    let ends = std::time::Instant::now() + ROUND_AT_MOST;
    let mut looks = 0;
    let mut waits = Vec::new();
    for mut p in std::mem::take(&mut st.open) {
        if p.ts_unix <= now - WAITING_S {
            given_up(st, now);
            continue;
        }
        let stop = looks >= IN_ONE_ROUND || std::time::Instant::now() >= ends;
        if stop || st.pending_trip.is_some() || !due(&p, now) {
            waits.push(p);
            continue;
        }
        looks += 1;
        // On a copy, so that a look that takes too long changes nothing.
        let mut then = st.clone();
        let look = async {
            let past = past_of(m, &then, p.transaction_hash, p.block).await;
            let past = one_by_one(past, &then.rpc_endpoints, p.looks);
            let done = matches!(past, Past::Some(_))
                && measured_late(provider, m, name, &mut then, &p, &past).await;
            (past, done)
        };
        let left = ends.saturating_duration_since(std::time::Instant::now());
        let look = tokio::time::timeout(left, look).await;
        match look.unwrap_or((Past::Open, false)) {
            // Every connection says clearly that it can't: the module's check stands.
            (Past::None, _) => given_up(st, now),
            (_, true) => {
                *st = then;
                if st.pending_trip.is_none() {
                    st.pending_trip = around(st, p.ts_unix, now, rules);
                }
            }
            _ => {
                later(&mut p, now);
                waits.push(p);
            }
        }
    }
    // Longest ago first, so that a few that fail can't hold up the others.
    waits.sort_by_key(|p| p.next_unix);
    st.open = waits;
    let past_all = now - WAITING_S;
    st.given_up = st.given_up.filter(|g| g.last_unix > past_all);
}

/// The connections to measure it on, each time another one first: one that takes all the time isn't in
/// front of the others the next time.
fn one_by_one(past: Past, all: &[String], looks: u32) -> Past {
    let mut fit = match past {
        Past::All => all.to_vec(),
        Past::Some(fit) => fit,
        other => return other,
    };
    let turn = usize::try_from(looks).unwrap_or(0) % fit.len().max(1);
    fit.rotate_left(turn);
    Past::Some(fit)
}

fn later(p: &mut Open, now: i64) {
    p.next_unix = now + pause_s(p.looks);
    p.looks = p.looks.saturating_add(1);
}

/// Whether it's measured now. The new record takes the place of the module's check: they are never
/// added up, and the larger loss stays.
async fn measured_late<P: Provider<alloy::network::Ethereum>>(
    provider: &P,
    m: &MachineEntry,
    name: &str,
    st: &mut MachineState,
    p: &Open,
    past: &Past,
) -> bool {
    let tx = format!("{:?}", p.transaction_hash);
    let earlier_record = st
        .observations
        .iter()
        .position(|o| o.ref_id == tx && o.kind == CHECKED_ON_CHAIN)
        .map(|i| (i, st.observations.remove(i)));
    let mv = Move {
        tx: &tx,
        hash: p.transaction_hash,
        block: p.block,
        position: p.position_id,
        value_new: p.value_new,
        last_seen: None,
        earlier: p.earlier,
        stamp: p.ts_unix,
    };
    let before = st.observations.len();
    let done = measure(provider, m, name, st, &mv, past).await;
    if !matches!(done, Ok(Measured::Done { .. })) {
        if let Some((i, o)) = earlier_record {
            st.observations.insert(i, o);
        }
        return false;
    }
    if let (Some((_, checked)), Some(new)) = (earlier_record, st.observations.get_mut(before)) {
        replace(&checked, new);
    }
    true
}

/// What the module's check had found beside the position was a losing move already, and stays one.
fn replace(checked: &Observation, new: &mut Observation) {
    if checked.realized_loss_raw.is_zero() || new.kind == UNVALUED {
        return;
    }
    new.realized_loss_raw = new.realized_loss_raw.max(checked.realized_loss_raw);
    new.max_allowed_loss_raw = new.realized_loss_raw;
}

/// Whether the losses around `own_unix` were enough for a pause, each at its own time. A look-back
/// ends at each loss after it that it still reaches.
fn around(
    st: &MachineState,
    own_unix: i64,
    now: i64,
    rules: &bleed::CircuitBreaker,
) -> Option<bleed::TripEvidence> {
    let reach = i64::try_from(rules.window_s(st.cooldown_s)).unwrap_or(i64::MAX);
    let own = |o: &Observation| o.ts_unix.min(now);
    let mut ends: Vec<i64> = st
        .observations
        .iter()
        .map(own)
        .filter(|t| *t >= own_unix && *t < own_unix.saturating_add(reach))
        .collect();
    ends.sort_unstable();
    ends.dedup();
    ends.into_iter().find_map(|end| {
        let mut then = st.clone();
        then.pending_trip = None;
        then.observations.retain(|o| own(o) <= end);
        for o in &mut then.observations {
            o.ts_unix = own(o);
        }
        then.hl.losses.retain(|l| l.ts_unix <= end);
        match detection(&then, end, rules) {
            BleedState::Tripped { evidence } => Some(evidence),
            _ => None,
        }
    })
}

/// Drops the losses that nothing reaches any more. For those that are open, the ones around them
/// stay longer.
pub(super) fn forget(st: &mut MachineState, now: i64, window_s: i64) {
    let recent = now - window_s - 60;
    let oldest = st.open.iter().map(|p| p.ts_unix).min();
    let needed = oldest.map_or(recent, |t| recent.min(t.saturating_sub(window_s)));
    st.observations.retain(|o| o.ts_unix > needed);
    let older = st
        .observations
        .iter()
        .filter(|o| o.ts_unix <= recent)
        .count();
    let mut too_many = older.saturating_sub(OLDER_LOSSES);
    st.observations.retain(|o| {
        let goes = too_many > 0 && o.ts_unix <= recent;
        too_many -= usize::from(goes);
        !goes
    });
}

/// For the status.
pub(super) fn notices(st: &MachineState) -> Vec<String> {
    let mut parts = Vec::new();
    let open = st.open.len();
    if open > 0 {
        parts.push(format!(
            "{open} deposit or withdrawal action(s) were checked by your Safe's module; Orbit measures them itself as soon as a network connection allows it"
        ));
    }
    if let Some(g) = &st.given_up {
        parts.push(format!(
            "{} deposit or withdrawal action(s) were checked only by your Safe's module; Orbit couldn't measure them itself",
            g.count
        ));
    }
    parts
}
