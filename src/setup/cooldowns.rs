//! The module's wait between actions of the same kind.
//!
//! A fresh module starts with no wait (`swapCooldownDuration` and
//! `instrCooldownDuration` are 0), so a key that leaks can repeat a guarded
//! action as fast as blocks allow. The wait comes from the care level the
//! owner picks: Cautious 10 minutes, Balanced 2 minutes, Active 30 seconds; a new
//! network copies the wait of the Safe it is added from. With neither, a
//! batch that would leave the wait off stops with one plain question until
//! the owner answers. 30 minutes stays a Settings choice. The value rides in the
//! setup or permissions-update batch the owner already signs, as the module's two
//! setter calls, and appears in that batch's settings review.
//!
//! The choice is recorded per network: from the setup inputs or
//! `compose_root` in chat, or from the owner page's setup step.

use alloy::primitives::Address;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

/// The waits offered, in seconds (30 seconds, 2, 10 and 30 minutes). The care level the owner picks sets one
/// ([`wait_for_care_level`]); 30 minutes is chosen in Settings only.
pub const OPTIONS_SECONDS: [u64; 4] = [30, 120, 600, 1800];

/// The wait a care level sets. Cautious 600 s, Balanced 120 s,
/// Active 30 s, each one of [`OPTIONS_SECONDS`].
pub fn wait_for_care_level(preset: crate::presets::RiskTier) -> u64 {
    use crate::presets::RiskTier;
    match preset {
        RiskTier::Cautious => 600,
        RiskTier::Balanced => 120,
        RiskTier::Active => 30,
    }
}

/// [`wait_for_care_level`] for a care level by name ("cautious",
/// "balanced", "active"; "conservative" is the old spelling). `None` for
/// anything else.
pub fn wait_for_care_level_name(name: &str) -> Option<u64> {
    let normalized = crate::onboard::quick_setup::normalize_preset(name)?;
    let tier: crate::presets::RiskTier =
        serde_json::from_value(serde_json::Value::String(normalized)).ok()?;
    Some(wait_for_care_level(tier))
}

/// The wait a new network copies from the source Safe's module,
/// read on chain: only when the two waits are equal and one of
/// [`OPTIONS_SECONDS`]. Anything else is `None`, and the owner is asked.
pub fn copyable_wait(swap: u64, instruction: u64) -> Option<u64> {
    (swap == instruction && OPTIONS_SECONDS.contains(&swap)).then_some(swap)
}

/// The owner page's route for recording the choice.
pub const ROUTE: &str = "/api/setup/module-cooldown";

/// The refusal code when a batch needs the owner's choice first.
pub const CHOICE_NEEDED: &str = "module_cooldown_choice_needed";

/// The plain question a batch stops on.
pub const QUESTION: &str = "How long should your agent wait between actions of the same kind? For example, at most one swap every 2 minutes. Steps inside one action aren't slowed. Choose 30 seconds, 2 minutes, 10 minutes or 30 minutes.";

/// The refusal code when a wait on a live module could not be read.
pub const UNREADABLE: &str = "module_cooldown_unreadable";

/// The plain refusal for an unread wait .
pub const UNREADABLE_SENTENCE: &str =
    "Orbit couldn't read this Safe's wait setting; nothing was prepared. Try again.";

/// The settings-review section title.
pub const TITLE: &str = "Wait between actions";

/// The two waits the module enforces.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CooldownKind {
    Swap,
    Instruction,
}

impl CooldownKind {
    pub const ALL: [CooldownKind; 2] = [CooldownKind::Swap, CooldownKind::Instruction];

    pub fn label(self) -> &'static str {
        match self {
            CooldownKind::Swap => "swap",
            CooldownKind::Instruction => "instruction",
        }
    }

    pub fn setter(self) -> &'static str {
        match self {
            CooldownKind::Swap => "setSwapCooldownDuration(uint256)",
            CooldownKind::Instruction => "setInstrCooldownDuration(uint256)",
        }
    }

    /// What the missing wait means, for `verify_setup`, in plain words.
    pub fn not_set(self) -> &'static str {
        match self {
            CooldownKind::Swap => {
                "Your agent has no wait between swaps yet, so it could repeat swaps without pause."
            }
            CooldownKind::Instruction => {
                "Your agent has no wait before repeating the same action yet, so it could repeat it without pause."
            }
        }
    }

    /// The setter's selector name, as a planned call's `sig` starts.
    pub fn is_setter(sig: &str) -> bool {
        Self::ALL.iter().any(|k| k.setter() == sig)
    }
}

/// Where a recorded wait came from An explicit choice wins: a
/// care level only replaces a wait that is unset or itself came from a care
/// level. A file without it (older builds) counts as the owner's choice.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WaitSource {
    /// Chosen as a number of seconds (chat or the owner page).
    Owner,
    /// Set by the care level.
    CareLevel,
    /// Copied from the Safe the network was added from.
    SourceSafe,
}

/// The choice file, readable by older builds; where the value came from lives
/// beside it in [`SourceFile`], which older builds never open.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct ChoiceFile {
    schema_version: u32,
    chain_id: u64,
    seconds: u64,
    chosen_at: i64,
}

/// Where a recorded choice came from. It speaks only for the choice it was
/// written with (same seconds and time): a choice an older build rewrote
/// later is the owner's.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct SourceFile {
    seconds: u64,
    chosen_at: i64,
    source: WaitSource,
    /// With [`WaitSource::SourceSafe`]: the Safe it was copied from.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    copied_from: Option<CopiedFrom>,
}

/// The Safe a wait was copied from, by the name and network it had then.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CopiedFrom {
    pub safe: String,
    pub chain: String,
}

fn path(state: &Path, chain_id: u64) -> PathBuf {
    state
        .join("module-cooldowns")
        .join(format!("{chain_id}.json"))
}

fn source_path(state: &Path, chain_id: u64) -> PathBuf {
    state
        .join("module-cooldowns")
        .join(format!("{chain_id}.source.json"))
}

/// Whether the page's request can save a wait for this network: the request itself asks here, and
/// the setup status serves the answer (`module_wait.can_save`).
pub fn can_save(chain_id: u64) -> bool {
    crate::kit_chain::network_by_id(chain_id).is_some()
}

/// Refuse anything but one of [`OPTIONS_SECONDS`].
pub fn validate(seconds: u64) -> Result<(), String> {
    if OPTIONS_SECONDS.contains(&seconds) {
        Ok(())
    } else {
        Err(format!(
            "Choose a wait of 30 seconds, 2 minutes, 10 minutes or 30 minutes (30, 120, 600 or 1800 seconds); {seconds} seconds isn't one of the choices."
        ))
    }
}

/// Record the owner's choice for a network. Re-recording replaces it.
pub fn save(state: &Path, chain_id: u64, seconds: u64) -> Result<(), String> {
    save_from(state, chain_id, seconds, WaitSource::Owner)
}

/// One choice is written at a time, and [`save_unless_chosen`] looks and writes in one step.
static SAVING: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// [`save`] with where the value came from.
pub fn save_from(
    state: &Path,
    chain_id: u64,
    seconds: u64,
    source: WaitSource,
) -> Result<(), String> {
    let _one = SAVING.lock().unwrap_or_else(|e| e.into_inner());
    write_choice(state, chain_id, seconds, source, None)
}

/// Saves a wait nobody typed in: a copied one only when none is saved, a care level's also over an
/// earlier care level's. `Ok(false)`: another one is there, and stays. `copied_from`: the Safe a
/// copied one is from; without it, it is a care level's.
pub fn save_unless_chosen(
    state: &Path,
    chain_id: u64,
    seconds: u64,
    copied_from: Option<CopiedFrom>,
) -> Result<bool, String> {
    let _one = SAVING.lock().unwrap_or_else(|e| e.into_inner());
    let free = match load_source(state, chain_id) {
        None => true,
        Some(WaitSource::CareLevel) => copied_from.is_none(),
        Some(_) => false,
    };
    if free {
        let source = match copied_from {
            Some(_) => WaitSource::SourceSafe,
            None => WaitSource::CareLevel,
        };
        write_choice(state, chain_id, seconds, source, copied_from)?;
    }
    Ok(free)
}

fn write_choice(
    state: &Path,
    chain_id: u64,
    seconds: u64,
    source: WaitSource,
    copied_from: Option<CopiedFrom>,
) -> Result<(), String> {
    validate(seconds)?;
    let file = path(state, chain_id);
    let parent = file.parent().expect("choice parent");
    std::fs::create_dir_all(parent).map_err(|_| "The choice couldn't be saved.".to_string())?;
    let chosen_at = chrono::Utc::now().timestamp();
    let body = ChoiceFile {
        schema_version: 2,
        chain_id,
        seconds,
        chosen_at,
    };
    // The source first: a choice without a matching source reads as the
    // owner's, which never lets a care level overwrite it.
    crate::perms::write_private(
        &source_path(state, chain_id),
        &serde_json::to_vec_pretty(&SourceFile {
            seconds,
            chosen_at,
            source,
            copied_from,
        })
        .map_err(|e| e.to_string())?,
    )
    .map_err(|_| "The choice couldn't be saved.".to_string())?;
    crate::perms::write_private(
        &file,
        &serde_json::to_vec_pretty(&body).map_err(|e| e.to_string())?,
    )
    .map_err(|_| "The choice couldn't be saved.".to_string())
}

/// The owner's choice for a network, in seconds. A damaged file, or one
/// holding a value that is not an offered choice, is no choice (the batch
/// then asks again); it is never read as a value.
pub fn load(state: &Path, chain_id: u64) -> Option<u64> {
    let bytes = std::fs::read(path(state, chain_id)).ok()?;
    let file: ChoiceFile = serde_json::from_slice(&bytes).ok()?;
    (file.schema_version == 2 && file.chain_id == chain_id && validate(file.seconds).is_ok())
        .then_some(file.seconds)
}

/// Where the recorded choice came from: `None` when there is no choice. A
/// choice with no source beside it, or one the source does not match
/// (written by an older build), is the owner's.
pub fn load_source(state: &Path, chain_id: u64) -> Option<WaitSource> {
    load_with_source(state, chain_id).map(|(_, source, _)| source)
}

/// The recorded choice, where it came from, and the Safe it was copied from.
pub fn load_with_source(
    state: &Path,
    chain_id: u64,
) -> Option<(u64, WaitSource, Option<CopiedFrom>)> {
    load(state, chain_id)?;
    let bytes = std::fs::read(path(state, chain_id)).ok()?;
    let file: ChoiceFile = serde_json::from_slice(&bytes).ok()?;
    let recorded = std::fs::read(source_path(state, chain_id))
        .ok()
        .and_then(|b| serde_json::from_slice::<SourceFile>(&b).ok())
        .filter(|s| s.seconds == file.seconds && s.chosen_at == file.chosen_at);
    let (source, copied_from) =
        recorded.map_or((WaitSource::Owner, None), |s| (s.source, s.copied_from));
    Some((file.seconds, source, copied_from))
}

/// Whether a care level may set the wait now. Only when no wait
/// is recorded, or the recorded one came from a care level.
pub fn care_level_may_set(state: &Path, chain_id: u64) -> bool {
    matches!(
        load_source(state, chain_id),
        None | Some(WaitSource::CareLevel)
    )
}

/// The choice for a configured Safe's network, in seconds.
pub fn chosen_seconds(state: &Path, chain: &str) -> Option<u64> {
    load(state, crate::chain::chain_id_for(chain)?)
}

/// A wait in plain words: "30 seconds", "1 minute", "2 minutes".
pub fn duration_words(seconds: u64) -> String {
    match seconds {
        s if s % 60 != 0 => format!("{s} seconds"),
        60 => "1 minute".to_string(),
        s => format!("{} minutes", s / 60),
    }
}

/// The owner's sentence when both waits are set to `seconds`.
pub fn sentence(seconds: u64) -> String {
    sentence_for(&PlannedWaits {
        swap: Some(seconds),
        instruction: Some(seconds),
    })
}

/// The owner's sentence for the waits a batch actually sets only the
/// ones it sets, each at the value it sets (shown = signed).
pub fn sentence_for(planned: &PlannedWaits) -> String {
    let swap = |s: u64| format!("At most one swap every {}", duration_words(s));
    let instruction = |s: u64| {
        format!(
            "the same action on the same position at most once every {}",
            duration_words(s)
        )
    };
    let what = match (planned.swap, planned.instruction) {
        (Some(a), Some(b)) => format!("{}, and {}", swap(a), instruction(b)),
        (Some(a), None) => swap(a),
        (None, Some(b)) => {
            let text = instruction(b);
            let mut c = text.chars();
            c.next()
                .map(|f| f.to_uppercase().collect::<String>() + c.as_str())
                .unwrap_or_default()
        }
        (None, None) => String::new(),
    };
    format!("{what}. Steps inside one action aren't slowed.")
}

/// The waits a batch sets, each with its own value.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PlannedWaits {
    pub swap: Option<u64>,
    pub instruction: Option<u64>,
}

/// Why a batch's waits could not be described: the review is then refused.
pub const WAITS_UNREADABLE: &str =
    "The waits in this approval couldn't be read, so they can't be shown. Nothing was prepared.";

/// The waits the batch's own setter calls to `module` set, read strictly:
/// `Ok(None)` when it sets none, `Err` when a setter appears more than once
/// or cannot be decoded (the review is refused rather than guessed).
pub fn planned_waits(
    calls: &[crate::owner_tx::OwnerCall],
    module: Address,
) -> Result<Option<PlannedWaits>, &'static str> {
    let value = |kind: CooldownKind| -> Result<Option<u64>, &'static str> {
        let mut setters = calls
            .iter()
            .filter(|c| c.to == module && c.sig == kind.setter());
        let Some(first) = setters.next() else {
            return Ok(None);
        };
        if setters.next().is_some() || first.args.len() != 1 {
            return Err(WAITS_UNREADABLE);
        }
        first.args[0]
            .parse::<u64>()
            .map(Some)
            .map_err(|_| WAITS_UNREADABLE)
    };
    let planned = PlannedWaits {
        swap: value(CooldownKind::Swap)?,
        instruction: value(CooldownKind::Instruction)?,
    };
    Ok((planned.swap.is_some() || planned.instruction.is_some()).then_some(planned))
}

fn sets_a_wait(call: &crate::owner_tx::OwnerCall, module: Address) -> bool {
    call.to == module
        && [CooldownKind::Swap, CooldownKind::Instruction]
            .iter()
            .any(|kind| call.sig == kind.setter())
}

/// For a review with no settings snapshot: a copied wait's line goes under the summary of the call
/// that sets it, so it is kept and sealed with the review in the form every build reads. Gives the call it changed.
pub fn keep_copied_line(
    state: &Path,
    chain_id: u64,
    module: Address,
    calls: &mut [crate::owner_tx::OwnerCall],
) -> Option<usize> {
    let planned = planned_waits(calls, module).ok()??;
    let line = Origin::of(state, Some(chain_id), &planned).copied_line?;
    let index = calls.iter().position(|c| sets_a_wait(c, module))?;
    calls[index].summary = format!("{}\n{line}", calls[index].summary);
    Some(index)
}

/// The settings-review section for a batch that sets the waits.
pub fn settings_section(
    planned: &PlannedWaits,
    origin: Origin,
) -> crate::settings_consent::Section {
    use crate::settings_consent::{Kind, Row, RowStatus, Section};
    Section {
        kind: Kind::ModuleCooldowns,
        title: TITLE.into(),
        rows: vec![Row {
            text: sentence_for(planned),
            status: RowStatus::Added,
            address: None,
            token: None,
            detail: None,
        }],
        // Two lines for a copied wait; the owner page shows the first one in plain view.
        note: Some(match origin.copied_line {
            Some(line) => format!("{line}\n{}", origin.note),
            None => origin.note.into(),
        }),
    }
}

/// Under the waits an approval sets: where they came from, sealed with the text the owner approves,
/// so a wait changed later can't change what an earlier approval says.
pub struct Origin {
    /// For a copied wait: from where, with the wait itself.
    pub copied_line: Option<String>,
    pub note: &'static str,
}

impl Origin {
    const UNKNOWN: Self = Self::copied(None);

    /// With the line that was kept when the approval was prepared, if there is one.
    const fn copied(copied_line: Option<String>) -> Self {
        Self {
            copied_line,
            note: "Your signature turns this on.",
        }
    }

    /// Where the waits a batch sets came from. Known only while the saved wait is the one the batch
    /// sets.
    pub fn of(state: &Path, chain_id: Option<u64>, planned: &PlannedWaits) -> Self {
        let set = [planned.swap, planned.instruction];
        let saved = chain_id
            .and_then(|id| load_with_source(state, id))
            .filter(|(seconds, ..)| set.iter().flatten().all(|s| s == seconds));
        match saved {
            None => Self::UNKNOWN,
            Some((seconds, WaitSource::SourceSafe, from)) => {
                let wallet = match from {
                    Some(from) => format!(
                        "your wallet on {}",
                        crate::kit_chain::display_name(&from.chain)
                    ),
                    None => "another wallet of yours".to_string(),
                };
                Self::copied(Some(format!(
                    "Wait between actions of the same kind: {}, copied from {wallet}.",
                    duration_words(seconds)
                )))
            }
            Some((_, WaitSource::Owner | WaitSource::CareLevel, _)) => Self {
                copied_line: None,
                note: "You chose this wait. Your signature turns it on.",
            },
        }
    }
}

/// The sealed settings snapshot of a batch that sets the waits but is
/// bound to no composed root (a settings-only update, or a configuration-only
/// first batch), built from the batch's own setter calls so what is shown is
/// what is signed. `None` when the batch sets no wait.
pub fn settings_only_snapshot(
    calls: &[crate::owner_tx::OwnerCall],
    module: Address,
    root: Option<alloy::primitives::B256>,
    origin: impl Fn(&PlannedWaits) -> Origin,
) -> Option<crate::Result<crate::settings_consent::Snapshot>> {
    let planned = match planned_waits(calls, module) {
        Ok(planned) => planned?,
        Err(why) => return Some(Err(crate::Error::InvalidParams(why.into()))),
    };
    Some(crate::settings_consent::with_section(
        None,
        root.unwrap_or_default(),
        settings_section(&planned, origin(&planned)),
    ))
}

/// [`settings_only_snapshot`] as the wire review. A seal failure or a batch
/// whose waits can't be read gives a review with no words, which the owner
/// page refuses (fail closed). A copied wait's line comes from the call itself: [`keep_copied_line`].
pub fn settings_only_review(
    calls: &[crate::owner_tx::OwnerCall],
    module: Address,
    root: Option<alloy::primitives::B256>,
) -> Option<serde_json::Value> {
    settings_only_snapshot(calls, module, root, |_| {
        Origin::copied(
            calls
                .iter()
                .filter(|c| sets_a_wait(c, module))
                .find_map(|c| c.summary.split_once('\n'))
                .map(|(_, line)| line.to_owned()),
        )
    })
    .map(|r| {
        r.map(|s| s.review())
            .unwrap_or_else(|_| serde_json::json!({"entries": [], "owner_text": null}))
    })
}

/// The refusal data a batch stops with: the question, the choices and where
/// to answer.
pub fn choice_needed_data(chain: &str) -> serde_json::Value {
    serde_json::json!({
        "code": CHOICE_NEEDED,
        "chain": chain,
        "options_seconds": OPTIONS_SECONDS,
        "question": QUESTION,
        "next_action": "Ask the user for their care level or a wait; pass preset (the care level sets the wait) or module_cooldown_seconds to record_quick_setup_inputs (setup), or module_cooldown_seconds to compose_root (permissions update). Don't choose for them.",
    })
}

/// Why one choice covers two waits, in plain words.
pub const BOTH_WAITS: &str = "One choice sets both of your agent's waits: the one between swaps, and the one before it repeats the same action on a position.";

/// Where the choice is answered: inside the next permissions update,
/// never as standalone calls.
pub const WHERE: &str = "your next permissions update";

/// `verify_setup`'s fix for a wait of 0. The wait is one question
/// answered inside the next permissions update (`compose_root` with
/// `module_cooldown_seconds`, or Pending changes on the owner page), and
/// that one answer sets both waits. Never two standalone owner calls.
pub fn verify_fix(kind: CooldownKind, chosen_seconds: Option<u64>, module: Address) -> super::Fix {
    let action = match chosen_seconds {
        Some(s) => format!(
            "Your chosen wait of {} goes into your next permissions update. {BOTH_WAITS} \
             Approve that update with your Safe, from chat or under Pending changes on your owner page.",
            duration_words(s)
        ),
        None => format!(
            "{QUESTION} {BOTH_WAITS} The answer goes into your next permissions update: \
             tell your agent, or choose it under Pending changes on your owner page."
        ),
    };
    super::Fix {
        owner: super::Fixer::SafeOwner,
        action,
        params: serde_json::json!({
            "wait": kind.label(),
            "covers": CooldownKind::ALL.map(CooldownKind::label),
            "chosen_seconds": chosen_seconds,
            "options_seconds": OPTIONS_SECONDS,
            "answer_with": "compose_root module_cooldown_seconds",
            "owner_page": "Pending changes",
            "module": format!("{module:?}"),
        }),
        where_: WHERE.into(),
    }
}

#[cfg(test)]
#[path = "cooldowns_tests.rs"]
mod tests;
