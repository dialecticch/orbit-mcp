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

/// [`save`] with where the value came from.
pub fn save_from(
    state: &Path,
    chain_id: u64,
    seconds: u64,
    source: WaitSource,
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
    load(state, chain_id)?;
    let bytes = std::fs::read(path(state, chain_id)).ok()?;
    let file: ChoiceFile = serde_json::from_slice(&bytes).ok()?;
    let recorded = std::fs::read(source_path(state, chain_id))
        .ok()
        .and_then(|b| serde_json::from_slice::<SourceFile>(&b).ok())
        .filter(|s| s.seconds == file.seconds && s.chosen_at == file.chosen_at);
    Some(recorded.map_or(WaitSource::Owner, |s| s.source))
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

/// The settings-review section for a batch that sets the waits.
pub fn settings_section(planned: &PlannedWaits) -> crate::settings_consent::Section {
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
        note: Some("You chose this wait. Your signature turns it on.".into()),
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
) -> Option<crate::Result<crate::settings_consent::Snapshot>> {
    let planned = match planned_waits(calls, module) {
        Ok(planned) => planned?,
        Err(why) => return Some(Err(crate::Error::InvalidParams(why.into()))),
    };
    Some(crate::settings_consent::with_section(
        None,
        root.unwrap_or_default(),
        settings_section(&planned),
    ))
}

/// [`settings_only_snapshot`] as the wire review. A seal failure or a batch
/// whose waits can't be read gives a review with no words, which the owner
/// page refuses (fail closed).
pub fn settings_only_review(
    calls: &[crate::owner_tx::OwnerCall],
    module: Address,
    root: Option<alloy::primitives::B256>,
) -> Option<serde_json::Value> {
    settings_only_snapshot(calls, module, root).map(|r| {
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
