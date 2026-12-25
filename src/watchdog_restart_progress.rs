//! How a requested restart stands, kept in a file, so Orbit finishes it by itself: also when the old
//! process stops late, or Orbit is restarted in between. Local files only; nobody is asked again.
//!
//! An open record is written only by a holder of the startup lock, or by the watchdog that just
//! reported: that one holds the runtime lock, which every start needs.
use super::*;

/// Between one failed start and the next.
const PAUSES_S: [i64; 3] = [15, 45, 120];
const STARTS: usize = PAUSES_S.len() + 1;
/// Longer than one start may take; a try that never came back is over then.
const START_S: i64 = 100;
/// For an agreement written in the last moment.
const GRACE_S: i64 = 5;

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
enum How {
    Done,
    TurnedOff,
    /// The old process never agreed to stop.
    StillRunning,
    EarlierSettings,
    NeedsGas,
    Off,
}
#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct End {
    how: How,
    at: i64,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Record {
    /// Its own copy: turning protection off replaces the request's file.
    request: Request,
    /// Starts tried, the last one on the earlier settings included.
    starts: usize,
    next_at: i64,
    ended: Option<End>,
}

fn file(state: &Path) -> PathBuf {
    path(state, "restart-progress.json")
}
fn before_file(state: &Path) -> PathBuf {
    path(state, "watchdog-before-restart.toml")
}

impl Record {
    fn gone(&self) -> bool {
        self.request.instance.gone()
    }
    /// The old process has agreed to stop, whoever asked it last.
    fn agreed(&self, state: &Path) -> bool {
        read::<Request>(&path(state, "restart-ack.json"))
            .ok()
            .flatten()
            .is_some_and(|ack| ack.instance == self.request.instance)
    }
    /// Orbit still has something to do. An agreement found after the time was up counts.
    fn open(&self, state: &Path) -> bool {
        match self.ended.map(|e| e.how) {
            None => true,
            Some(How::StillRunning) => self.agreed(state),
            Some(_) => false,
        }
    }
    fn end(&mut self, state: &Path, how: How, now: i64) -> Result<(), String> {
        self.ended = Some(End { how, at: now });
        write(&file(state), self)?;
        if how != How::StillRunning {
            let _ = std::fs::remove_file(before_file(state));
        }
        Ok(())
    }
    /// How it ended when another process runs on `digest`.
    fn how_with(&self, digest: &str) -> How {
        let r = &self.request;
        if r.before_revision != r.after_revision && digest == r.before_revision {
            How::EarlierSettings
        } else {
            How::Done
        }
    }
    fn args(&self) -> RestartArgs {
        RestartArgs {
            identity: self.request.identity.clone(),
            expected_revision: self.request.before_revision.clone(),
            expected_rpc_revision: self.request.rpc_revision.clone(),
            expected_instance_id: self.request.instance.instance_id.clone(),
        }
    }
}

/// Saved before the request itself, so a stop that was asked for is always known here.
pub(super) fn begin(state: &Path, request: &Request) -> Result<(), String> {
    write(
        &file(state),
        &Record {
            request: request.clone(),
            starts: 0,
            next_at: 0,
            ended: None,
        },
    )
}
/// Asked for again after it had ended without success: its starts count from the beginning.
pub(super) fn ask_again(state: &Path, request: &Request) -> Result<(), String> {
    match read::<Record>(&file(state))? {
        Some(r) if r.request.id == request.id && r.ended.is_none() => Ok(()),
        _ => begin(state, request),
    }
}
pub(super) fn request(state: &Path) -> Option<Request> {
    read::<Record>(&file(state))
        .ok()
        .flatten()
        .map(|r| r.request)
}
/// Whether Orbit is finishing a restart, so nothing else has to bring protection back.
pub fn is_open(state: &Path) -> bool {
    read::<Record>(&file(state))
        .ok()
        .flatten()
        .is_some_and(|r| r.open(state))
}

/// What to do now.
#[derive(Debug)]
pub enum Step {
    Nothing,
    /// Start on the reviewed settings; counted already.
    Start(Box<RestartArgs>),
    /// The one try on the settings it ran with before; counted already.
    Earlier,
}

/// Looks at the restart and claims the next step. The caller holds none of the watchdog's locks.
pub fn next(state: &Path, now: i64) -> Step {
    if !is_open(state) {
        return Step::Nothing;
    }
    // Turning off takes the same lock.
    let Ok(_startup) = runtime::StartupLock::acquire(state) else {
        return Step::Nothing;
    };
    claim(state, now).unwrap_or_else(|why| {
        tracing::warn!(reason = %crate::redact::scrub(&why), "a restart of protection could not go on");
        Step::Nothing
    })
}
fn claim(state: &Path, now: i64) -> Result<Step, String> {
    let Some(mut r) = read::<Record>(&file(state))?.filter(|r| r.open(state)) else {
        return Ok(Step::Nothing);
    };
    if !r.gone() {
        if now > r.request.expires_at + GRACE_S && !r.agreed(state) {
            r.end(state, How::StillRunning, now)?;
        }
        return Ok(Step::Nothing);
    }
    if crate::watchdog_autostart::turned_off(state).is_some() {
        r.end(state, How::TurnedOff, now)?;
        return Ok(Step::Nothing);
    }
    // A free lock means none runs. What the process list says is not enough: Orbit and the
    // watchdog may see different ones.
    let Ok(_runtime) = runtime::RuntimeLock::claim_for_start(state) else {
        return Ok(Step::Nothing);
    };
    if now < r.next_at {
        return Ok(Step::Nothing);
    }
    if r.starts > STARTS {
        r.end(state, How::Off, now)?;
        return Ok(Step::Nothing);
    }
    r.ended = None;
    r.starts += 1;
    r.next_at = now + START_S;
    write(&file(state), &r)?;
    Ok(if r.starts > STARTS {
        Step::Earlier
    } else {
        Step::Start(Box::new(r.args()))
    })
}

/// How a start ended that didn't bring a watchdog up.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Failed {
    /// Another try may work.
    Again,
    /// The reviewed settings don't fit any more, so only the earlier ones are left.
    Unfit,
    NeedsGas,
}
/// Notes it, unless a watchdog runs after all.
pub fn failed(state: &Path, args: &RestartArgs, why: Failed, now: i64) {
    let Ok(_startup) = runtime::StartupLock::acquire(state) else {
        return;
    };
    let Ok(_runtime) = runtime::RuntimeLock::claim_for_start(state) else {
        return;
    };
    let Ok(Some(mut r)) = read::<Record>(&file(state)) else {
        return;
    };
    if r.ended.is_some() || r.request.instance.instance_id != args.expected_instance_id {
        return;
    }
    let saved = match why {
        Failed::NeedsGas => r.end(state, How::NeedsGas, now),
        Failed::Unfit => {
            r.starts = STARTS;
            r.next_at = now;
            write(&file(state), &r)
        }
        Failed::Again => {
            let pause = r.starts.checked_sub(1).and_then(|n| PAUSES_S.get(n));
            r.next_at = now + pause.copied().unwrap_or(0);
            write(&file(state), &r)
        }
    };
    if let Err(why) = saved {
        tracing::warn!(reason = %why, "a failed start of protection was not noted");
    }
}

/// Protection was turned off by a person; the mark is saved already. The caller holds the startup
/// lock and nothing runs.
pub fn turned_off(state: &Path) -> Result<(), String> {
    match read::<Record>(&file(state)) {
        Ok(Some(mut r)) if r.open(state) || r.ended.map(|e| e.how) == Some(How::StillRunning) => {
            r.end(state, How::TurnedOff, chrono::Utc::now().timestamp())
        }
        _ => Ok(()),
    }
}

/// A watchdog has reported, whichever way it was started. Any but the one that was to stop ends the
/// restart, so an old one never comes back later.
pub(crate) fn reported(state: &Path, stamp: &crate::single_instance::ProcessStamp, digest: &str) {
    let Ok(Some(mut r)) = read::<Record>(&file(state)) else {
        return;
    };
    let old = &r.request.instance;
    if old.pid == stamp.pid && Some(&old.process_start) == stamp.start.as_ref() {
        return;
    }
    let how = r.how_with(digest);
    if matches!(r.ended, Some(e) if e.how == how || matches!(e.how, How::Done | How::TurnedOff)) {
        return;
    }
    if let Err(why) = r.end(state, how, chrono::Utc::now().timestamp()) {
        tracing::warn!(reason = %why, "the end of a restart was not noted");
    }
}

/// Keeps the settings the old process ran with. The caller holds both locks.
pub(super) fn keep_earlier(state: &Path, before: &[u8]) -> Result<(), String> {
    config::save(&before_file(state), before)
}
/// Puts them back when the reviewed ones were saved and never ran. The caller holds both locks.
pub fn put_back_earlier(state: &Path) -> Result<(), String> {
    let Some(r) = read::<Record>(&file(state))? else {
        return Ok(());
    };
    let current = config::read(&path(state, "watchdog.toml"))?;
    if r.request.before_revision == r.request.after_revision
        || runtime::digest(&current) != r.request.after_revision
        || runtime::load(state).is_none_or(|c| c.config_digest != r.request.before_revision)
    {
        return Ok(());
    }
    let before = config::read(&before_file(state))?;
    if runtime::digest(&before) != r.request.before_revision {
        return Err("The earlier protection settings changed on disk".into());
    }
    config::save_startup(&path(state, "watchdog.toml"), Some(&current), &before)
}

/// `restart.progress` of `get_watchdog_settings`: the same for every wallet the process covers.
pub fn status(state: &Path, now: i64) -> serde_json::Value {
    let r = match read::<Record>(&file(state)) {
        Ok(Some(r)) => r,
        Ok(None) => return serde_json::Value::Null,
        Err(_) => {
            return serde_json::json!({"state":"unknown",
                "words":"Orbit can't tell how the last restart of protection ended, so it starts nothing by itself."});
        }
    };
    let same = r.request.before_revision == r.request.after_revision;
    let mut value = if r.open(state) {
        if !r.gone() {
            if now <= r.request.expires_at + GRACE_S {
                serde_json::json!({"state":"waiting","until":r.request.expires_at,
                    "words":"The earlier protection process is finishing its current check. Orbit starts the new one after that."})
            } else if r.agreed(state) {
                serde_json::json!({"state":"waiting",
                    "words":"The earlier protection process is stopping, but slowly. Orbit starts the new one as soon as it has stopped."})
            } else {
                ended_words(How::StillRunning, same)
            }
        } else if crate::watchdog_autostart::turned_off(state).is_some() {
            ended_words(How::TurnedOff, same)
        } else if another_runs(state, &r.request.instance) {
            serde_json::json!({"state":"starting",
                "words":"The new protection process has started. Orbit waits for its first check."})
        } else {
            serde_json::json!({"state":"starting",
                "words":"Protection is off right now. Orbit is starting it again."})
        }
    } else {
        ended_words(r.ended.map_or(How::Off, |e| e.how), same)
    };
    value["instance_id"] = serde_json::json!(r.request.instance.instance_id);
    if !matches!(value["state"].as_str(), Some("waiting" | "starting")) {
        value["ended_at"] = serde_json::json!(r.ended.map_or(now, |e| e.at));
    }
    value
}
/// For health_check: a restart that ended without its new settings in force stays an open point until
/// protection is restarted or runs on them.
pub fn open_point(state: &Path) -> Option<String> {
    let value = status(state, chrono::Utc::now().timestamp());
    matches!(value["state"].as_str(), Some("not_finished" | "unknown"))
        .then(|| value["words"].as_str().map(str::to_owned))
        .flatten()
}
fn ended_words(how: How, same_settings: bool) -> serde_json::Value {
    let (state, why, words) = match how {
        How::Done if same_settings => ("done", None, "Protection was restarted."),
        How::Done => (
            "done",
            None,
            "Protection was restarted. The new settings are in force.",
        ),
        How::TurnedOff => (
            "turned_off",
            None,
            "Protection was turned off by a person, so Orbit didn't start it again.",
        ),
        How::StillRunning if same_settings => (
            "not_finished",
            Some("still_running"),
            "Protection wasn't restarted: the earlier process didn't stop in time. It is still running.",
        ),
        How::StillRunning => (
            "not_finished",
            Some("still_running"),
            "Protection wasn't restarted: the earlier process didn't stop in time. It is still running with its earlier settings; the new settings are not in force.",
        ),
        How::EarlierSettings => (
            "not_finished",
            Some("earlier_settings"),
            "Protection is running again, but with its earlier settings. The new settings are not in force.",
        ),
        How::NeedsGas => (
            "not_finished",
            Some("needs_gas"),
            "Protection is off: its wallet needs network fees before it can start again.",
        ),
        How::Off => (
            "not_finished",
            Some("off"),
            "Protection is off: Orbit couldn't start it again.",
        ),
    };
    let mut value = serde_json::json!({"state":state,"words":words});
    if let Some(why) = why {
        value["why"] = serde_json::json!(why);
    }
    value
}
