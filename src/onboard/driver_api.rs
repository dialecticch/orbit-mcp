//! Wizard driver payload: a transcription of `samples.json` shared by the SPA
//! adapter, the endpoint tests and the text rail. Serialization only.

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// Who must act. A closed set, because `distinguishable` is defined over enum
/// values and needs a finite N.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Actor {
    /// The reader themselves. Wherever this renders, the output addresses them in
    /// the second person, asserted against the stage's own fragment.
    User,
    /// The counterparty side: whose move can change the answer, not "the curator's
    /// service". For a stall only the counterparty side can clear, such as the Safe
    /// transaction service not having indexed a Safe.
    Curator,
    /// Orbit itself: the "this is our bug" class.
    ///
    /// The wire token is `kit` (what `rail.rs`'s `parse_actor` and the SPA's
    /// `types.ts` accept), pinned here independent of the product name.
    #[serde(rename = "kit")]
    Orbit,
}

impl Actor {
    pub fn from_wire(s: &str) -> Option<Self> {
        match s {
            "kit" => Some(Self::Orbit),
            "user" => Some(Self::User),
            "curator" => Some(Self::Curator),
            _ => None,
        }
    }

    /// Named in the second person where it is the reader, third where it is not.
    pub(crate) fn said_aloud(self) -> &'static str {
        match self {
            Self::Orbit => "Orbit",
            Self::User => "you",
            Self::Curator => "the curator",
        }
    }

    /// The whole possessive for "whose move it is", including the `'s` ("your", not
    /// "you's").
    pub(crate) fn said_aloud_possessive(self) -> &'static str {
        match self {
            Self::Orbit => "Orbit's",
            Self::User => "your",
            Self::Curator => "the curator's",
        }
    }
}

/// Whether the step can proceed unattended.
///
/// Computed by the machine, not the browser: it depends on whether the operator is
/// the Safe's sole owner.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Authority {
    Auto,
    NeedsOwnerSignature,
}

/// Where a stage's evidence came from.
///
/// Tagged on `source` and flattened into [`Receipt`], so `unverified` carries its
/// `why` as a sibling field. A receipt with no provenance is refused: the same fact
/// means different things depending on its source.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "source", rename_all = "snake_case")]
pub enum Provenance {
    VerifiedOnChain,
    FromDiskReceipt,
    /// We could not check; not [`Status::Contradicted`] ("we checked and got two
    /// different answers").
    Unverified {
        why: String,
    },
}

/// A stage's evidence: where it came from, plus free-form facts.
///
/// `detail` is rendered as-is: the wizard never re-words the machine's facts.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Receipt {
    #[serde(flatten)]
    pub source: Provenance,
    #[serde(default)]
    pub detail: BTreeMap<String, String>,
}

/// What a stage is doing. Each kind carries the facts a rendering must show.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Status {
    /// Not started, queued.
    Pending,
    /// Running now, unattended.
    ///
    /// Not observable mid-run.
    Active,
    /// Stopped for a human.
    Waiting {
        on: String,
        actor: Actor,
    },
    Done,
    /// Could not run. A skip must never read as work that happened.
    Skipped {
        reason: String,
    },
    /// Terminal for now. `actor` is mandatory: "failed" without one sends everyone
    /// to read logs.
    Failed {
        reason: String,
        actor: Actor,
    },
    /// We could not check. Mirrors `StepVerdict::Unknown` and shares its token with
    /// the envelope's `could_not_observe` outcome (the envelope tags on `outcome`,
    /// a stage on `kind`).
    ///
    /// Not [`Status::Pending`] (not started) and not [`Status::Failed`] (something
    /// ended badly): nothing was seen, and the reader's move is to restore
    /// visibility and look again. Both fields are mandatory.
    CouldNotObserve {
        why: String,
        actor: Actor,
        /// Present only when the Safe transaction service is what did not answer:
        /// `rate_limited`, `monthly_quota`, `unreachable` or `service_error` (see
        /// `service_reads::service_fault_code`). A screen keys on this, never on `why`.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        code: Option<String>,
    },
    /// The disk receipt and the chain disagree: we checked and got two different
    /// answers. Like `StepVerdict::Contradicted`, it never advances.
    Contradicted {
        receipt_says: String,
        chain_says: String,
    },
}

/// One row of the rail.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Stage {
    pub id: String,
    pub label: String,
    pub status: Status,
    pub authority: Authority,
    /// `None` renders as `null`, not as an absent key.
    pub receipt: Option<Receipt>,
}

/// The whole rail.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Rail {
    pub stages: Vec<Stage>,
    /// The machine's, never `stages.every(done)`: a rail can be complete with a
    /// skipped stage.
    pub complete: bool,
    /// The machine's choice, not a cursor the UI keeps. Not required to be an
    /// [`Status::Active`] stage: it frequently names a `waiting` or `pending` one.
    pub current_stage_id: Option<String>,
    /// How a credential can be paid for, from the module that does the paying
    /// ([`crate::curator_mint::payment_modes`]).
    pub payment_modes: Vec<crate::curator_mint::PaymentMode>,
    /// The agent's own wallet, which the funding stop asks the user to send money to.
    ///
    /// One source: the funding instruction does not restate the address; the
    /// sentence says what to do and this says where. `None` where there is no
    /// operator key (a read-only build, or no keystore yet), never an empty string.
    ///
    /// A `String`, not an `Address`, because the samples carry EIP-55 checksummed
    /// addresses; the shape is enforced by [`Rail::validate`].
    pub operator: Option<String>,

    /// The deposit address: the Safe itself, once the rail is complete.
    ///
    /// `None` on every incomplete rail (mid-run the operator may still be its sole
    /// owner). A validated string like `operator`, shape-checked in [`Rail::validate`].
    #[serde(default)]
    pub safe: Option<String>,

    /// The recorded tier ("free" | "basic" | "pro"), verbatim from the
    /// collect-inputs receipt; `None` when never asked. Value-checked in
    /// [`Rail::validate`] against the set the record boundary accepts.
    #[serde(default)]
    pub tier: Option<String>,

    /// The first-swap line's three states. `None` means this build does not probe
    /// swaps (quote adapters are write-gated), shown as "not checked in this build",
    /// never as "cannot swap". `Some` is a real measurement.
    #[serde(default)]
    pub first_swap: Option<FirstSwap>,
}

/// The first-swap measurement, where one was made.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(tag = "state", rename_all = "snake_case", deny_unknown_fields)]
pub enum FirstSwap {
    /// A swap can be quoted right now.
    Available,
    /// A probe is in flight; the next poll carries its answer.
    Checking,
    /// Quoting failed right now, with the prober's own reason: a retryable fact
    /// about the market, not a verdict about Orbit.
    Unavailable { why: String },
}

impl FirstSwap {
    /// The status an agent reads. `why` is a plain reason it may repeat; the
    /// prober's own words are kept in `detail` for the agent only, credentials masked.
    pub fn for_status(&self) -> serde_json::Value {
        match self {
            Self::Unavailable { why } => {
                // "usually works again shortly" only where it is true: a market or quote failure.
                let plain = if why.contains("no quote adapters are configured") {
                    "Swaps aren't set up on this Orbit yet."
                } else if why.contains("module address")
                    || why.contains("no known chain id")
                    || why.contains("no canonical probe pair")
                {
                    "Orbit can't prepare a swap for this Safe yet."
                } else if why.contains("adapters failed") || why.contains("quote") {
                    "No swap price is available right now. It usually works again shortly."
                } else {
                    "No swap price is available right now."
                };
                serde_json::json!({
                    "state": "unavailable",
                    "why": plain,
                    "detail": crate::redact::url(why),
                })
            }
            other => serde_json::to_value(other).unwrap_or_default(),
        }
    }
}

impl Rail {
    /// Refuse a rail the contract says every surface must refuse.
    ///
    /// Covers the value violations that deserialize fine: an empty `skipped` reason,
    /// an empty `stages`, and a `current_stage_id` naming no stage. A mandatory fact
    /// that is present and empty is as useless as a missing one. Callers invoke it
    /// before emitting.
    pub fn validate(&self) -> Result<(), String> {
        if self.stages.is_empty() {
            return Err(
                "an empty rail renders as a finished-looking page for a setup that has not \
                 started"
                    .into(),
            );
        }
        if self.payment_modes.is_empty() {
            return Err(
                "the rail states no `payment_modes` — a mandatory fact that is present and empty \
                 is as useless to a reader as one that is missing, and the wizard would have to \
                 guess how the credential is paid for"
                    .into(),
            );
        }

        if let Some(op) = &self.operator {
            let full = op.len() == 42
                && op.starts_with("0x")
                && op[2..].bytes().all(|b| b.is_ascii_hexdigit());
            if !full {
                return Err(format!(
                    "the rail names operator `{op}`, which is not a full 42-character 0x address \
                     — the funding stop sends money there, and a repaired or truncated wallet \
                     rendered confidently is the most expensive mistake this surface can make"
                ));
            }
        }
        if let Some(sf) = &self.safe {
            let full = sf.len() == 42
                && sf.starts_with("0x")
                && sf[2..].bytes().all(|b| b.is_ascii_hexdigit());
            if !full {
                return Err(format!(
                    "the rail names safe `{sf}`, which is not a full 42-character 0x address — the completion screen names this as the DEPOSIT address, and a repaired or truncated address rendered confidently is the most expensive mistake this surface can make"
                ));
            }
        }
        // The deposit address is a completion fact: naming it early invites funds
        // before the Safe is the user's.
        if self.safe.is_some() && !self.complete {
            return Err(
                "the rail names a safe but is not complete — the deposit address is a completion fact, and naming it early invites funds before the Safe is the user's"
                    .to_string(),
            );
        }
        if let Some(t) = &self.tier
            && !matches!(t.as_str(), "free" | "basic" | "pro")
        {
            return Err(format!(
                "the rail carries tier `{t}`, which the record boundary would never have accepted — the wire must not invent a spelling the tools refuse"
            ));
        }
        if let Some(FirstSwap::Unavailable { why }) = &self.first_swap
            && why.trim().is_empty()
        {
            return Err(
                "first_swap is `unavailable` with an empty `why` — a mandatory fact that is present and blank is as useless to a reader as one that is missing"
                    .to_string(),
            );
        }
        // A funding stop on a rail that does not name the operator would render a gap
        // where the address belongs.
        if self.operator.is_none()
            && self
                .stages
                .iter()
                .any(|st| st.id == "operator_ready" && matches!(st.status, Status::Waiting { .. }))
        {
            return Err(
                "the rail stops the user to fund the operator but names no operator — the \
                 funding screen would ask for money without saying where to send it"
                    .to_string(),
            );
        }
        for s in &self.stages {
            let empty = |field: &str, v: &str| -> Result<(), String> {
                if v.trim().is_empty() {
                    return Err(format!(
                        "stage `{}` carries an empty `{field}` — a mandatory fact that is present \
                         and blank is as useless to a reader as one that is missing",
                        s.id
                    ));
                }
                Ok(())
            };
            match &s.status {
                Status::Skipped { reason } => empty("reason", reason)?,
                Status::Failed { reason, .. } => empty("reason", reason)?,
                Status::Waiting { on, .. } => empty("on", on)?,
                // The prose field is `why`, not `reason`.
                Status::CouldNotObserve { why, .. } => empty("why", why)?,
                Status::Contradicted {
                    receipt_says,
                    chain_says,
                } => {
                    // Both sides, or a contradiction collapses into `unverified`.
                    empty("receipt_says", receipt_says)?;
                    empty("chain_says", chain_says)?;
                }
                Status::Pending | Status::Active | Status::Done => {}
            }
            if let Some(r) = &s.receipt
                && let Provenance::Unverified { why } = &r.source
            {
                empty("why", why)?;
            }
        }
        if let Some(cur) = &self.current_stage_id
            && !self.stages.iter().any(|s| &s.id == cur)
        {
            return Err(format!(
                "`current_stage_id` is `{cur}`, which is not a stage in this rail — the machine \
                 and its own stage list disagreeing, and the wizard will not pick a side"
            ));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The contract file head this module transcribes, read from the repo copy so
    /// the suite is hermetic.
    const CONTRACT_HEAD: &str = "430adc3";

    fn samples() -> serde_json::Value {
        let p = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("testdata/wizard-driver-contract/samples.json");
        let raw = std::fs::read_to_string(&p).unwrap_or_else(|e| {
            panic!(
                "the contract artifact must be vendored at {} (head {CONTRACT_HEAD}): {e}",
                p.display()
            )
        });
        serde_json::from_str(&raw).expect("the contract artifact is JSON")
    }

    /// Every sample payload round-trips through these types, byte-comparably: the
    /// types accept the contract and do not drop or rename a field on the way out.
    #[test]
    fn every_sample_payload_round_trips_through_the_typed_rail() {
        let s = samples();
        let cases = s["samples"].as_object().expect("samples object");
        assert!(!cases.is_empty(), "no samples — this test asserted nothing");

        for (name, case) in cases {
            let payload = &case["payload"];
            let rail: Rail = serde_json::from_value(payload.clone())
                .unwrap_or_else(|e| panic!("sample `{name}` does not fit the typed rail: {e}"));
            let back = serde_json::to_value(&rail)
                .unwrap_or_else(|e| panic!("sample `{name}` did not re-serialize: {e}"));
            assert_eq!(
                &back, payload,
                "sample `{name}` changed shape through the types — a field was renamed, dropped, \
                 or defaulted on the way out"
            );
        }
    }

    /// Every status kind the contract declares has a case here, and an unmapped
    /// kind is a panic, not a skipped iteration.
    ///
    /// The kind list is derived from the file, never enumerated locally.
    #[test]
    fn the_kind_list_comes_from_the_file_and_an_unmapped_kind_panics() {
        let s = samples();
        let mut kinds: Vec<String> = Vec::new();
        collect_kinds(&s["samples"], &mut kinds);
        kinds.sort();
        kinds.dedup();
        assert!(
            !kinds.is_empty(),
            "no kinds found in the samples — the scan moved and this test stopped watching"
        );

        for kind in &kinds {
            // A `continue` here would be a check that cannot fail.
            let probe = serde_json::json!({ "kind": kind });
            let parsed: Result<Status, _> = serde_json::from_value(probe.clone());
            if parsed.is_err() {
                // Kinds carrying mandatory fields cannot be built from the tag
                // alone, so a bare-tag failure is expected for those; what must
                // NOT happen is a kind this module has no variant for at all.
                assert!(
                    KNOWN_KINDS.contains(&kind.as_str()),
                    "the contract declares status kind `{kind}` and this module has no variant \
                     for it. This is a PANIC and not a skip, per the contract's \
                     `required_facts.anchored.$unmapped_kind`: the contract moved and the \
                     renderer has not."
                );
            }
        }

        // The two lists must agree in BOTH directions: a kind here that the
        // contract dropped is just as much a drift as one it added.
        for known in KNOWN_KINDS {
            assert!(
                kinds.iter().any(|k| k == known),
                "this module maps `{known}`, which the contract no longer declares"
            );
        }
    }

    /// `code` rides beside `why` only when the Safe service is what did not answer;
    /// otherwise the key is absent.
    #[test]
    fn could_not_observe_carries_a_service_code_only_when_there_is_one() {
        let typed = serde_json::to_value(Status::CouldNotObserve {
            why: crate::onboard::service_reads::RATE_LIMIT_REASON.into(),
            actor: Actor::Curator,
            code: crate::onboard::service_reads::service_fault_code(
                crate::onboard::service_reads::RATE_LIMIT_REASON,
            )
            .map(str::to_string),
        })
        .unwrap();
        assert_eq!(typed["kind"], "could_not_observe");
        assert_eq!(typed["code"], "rate_limited");
        let untyped = serde_json::to_value(Status::CouldNotObserve {
            why: "the receipt for Proposer could not be read".into(),
            actor: Actor::User,
            code: None,
        })
        .unwrap();
        assert!(untyped.get("code").is_none(), "{untyped}");
    }

    /// The kinds this module has variants for; compared against the file, never its source.
    const KNOWN_KINDS: [&str; 8] = [
        "pending",
        "active",
        "waiting",
        "done",
        "skipped",
        "failed",
        "contradicted",
        "could_not_observe",
    ];

    fn collect_kinds(v: &serde_json::Value, out: &mut Vec<String>) {
        match v {
            serde_json::Value::Object(m) => {
                if let Some(serde_json::Value::String(k)) = m.get("kind") {
                    out.push(k.clone());
                }
                for x in m.values() {
                    collect_kinds(x, out);
                }
            }
            serde_json::Value::Array(a) => {
                for x in a {
                    collect_kinds(x, out);
                }
            }
            _ => {}
        }
    }

    /// Every closed vocabulary agrees three ways: this module's enums, the file's
    /// declaration, and the values the samples exercise. The declaration is checked
    /// against the exercised data in both directions.
    #[test]
    fn the_closed_vocabularies_agree_three_ways() {
        let s = samples();
        let vocab = &s["vocabularies"];

        // What this module can produce, written out because Rust has no reflection
        // over enum variants; compared against the file in both directions.
        let mine: [(&str, Vec<String>); 3] = [
            (
                "actor",
                vec![Actor::User, Actor::Curator, Actor::Orbit]
                    .into_iter()
                    .map(|a| {
                        serde_json::to_value(a)
                            .unwrap()
                            .as_str()
                            .unwrap()
                            .to_string()
                    })
                    .collect(),
            ),
            (
                "authority",
                vec![Authority::Auto, Authority::NeedsOwnerSignature]
                    .into_iter()
                    .map(|a| {
                        serde_json::to_value(a)
                            .unwrap()
                            .as_str()
                            .unwrap()
                            .to_string()
                    })
                    .collect(),
            ),
            (
                "receipt_source",
                ["verified_on_chain", "from_disk_receipt", "unverified"]
                    .iter()
                    .map(|s| s.to_string())
                    .collect(),
            ),
        ];

        for (key, mut ours) in mine {
            let mut declared: Vec<String> = vocab[key]
                .as_array()
                .unwrap_or_else(|| panic!("the file declares no `{key}` vocabulary"))
                .iter()
                .map(|v| v.as_str().expect("a token is a string").to_string())
                .collect();
            let mut exercised = exercised_values(&s["samples"], key);

            ours.sort();
            declared.sort();
            exercised.sort();
            exercised.dedup();

            assert_eq!(
                declared, exercised,
                "`{key}`: the file DECLARES {declared:?} but its samples EXERCISE {exercised:?} — \
                 a declared-but-unexercised token is how `kit` stayed invisible, and an \
                 exercised-but-undeclared one is the same gap re-opening"
            );
            assert_eq!(
                ours, declared,
                "`{key}`: this module can produce {ours:?} but the contract declares {declared:?} \
                 — the payload type has drifted from the vocabulary"
            );
        }
    }

    /// The vendored `envelope.json` is coherent: the union of who-can-emit-what
    /// (its `emitted_by` block) equals the outcomes its samples exercise, in both
    /// directions. The scan reads `samples` only; `must_be_refused` carries outcomes
    /// that must never be legal.
    #[test]
    fn the_vendored_envelope_declares_exactly_the_outcomes_it_exercises() {
        let p = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("testdata/wizard-driver-contract/envelope.json");
        let raw = std::fs::read_to_string(&p).unwrap_or_else(|e| {
            panic!(
                "the envelope must be vendored at {} (head {CONTRACT_HEAD}): {e}",
                p.display()
            )
        });
        let e: serde_json::Value = serde_json::from_str(&raw).expect("the envelope is JSON");

        let mut declared: Vec<String> = ["endpoint", "consumer_only"]
            .iter()
            .flat_map(|k| {
                e["emitted_by"][k]
                    .as_array()
                    .unwrap_or_else(|| panic!("`emitted_by.{k}` is a list"))
                    .iter()
                    .map(|v| v.as_str().expect("an outcome is a string").to_string())
            })
            .collect();

        let mut exercised: Vec<String> = e["samples"]
            .as_object()
            .expect("samples object")
            .values()
            .map(|c| {
                c["payload"]["outcome"]
                    .as_str()
                    .expect("every sample payload carries an outcome")
                    .to_string()
            })
            .collect();
        assert!(
            !exercised.is_empty(),
            "no envelope samples — this test asserted nothing"
        );

        declared.sort();
        declared.dedup();
        exercised.sort();
        exercised.dedup();
        assert_eq!(
            declared, exercised,
            "the envelope DECLARES {declared:?} but its samples EXERCISE {exercised:?}"
        );
    }

    /// A `constant` actor declaration is checked against the data, both ways.
    ///
    /// `required_facts.anchored.constant` declares `status.waiting.actor` to be
    /// always `user`, which exempts that entry from the `$bidirectional` negative
    /// half. The exemption is honest only while the declaration is true: no sample
    /// contradicts a constant, and every constant is exercised.
    #[test]
    fn a_declared_constant_actor_is_true_of_the_samples_and_exercised() {
        let s = samples();
        let consts = s["required_facts"]["anchored"]["constant"]
            .as_object()
            .expect("the anchored block declares a `constant` map");
        assert!(
            !consts.is_empty(),
            "no constants declared — this test asserted nothing"
        );

        for (key, expected) in consts {
            // `status.<kind>.actor`, resolved by shape so a differently-shaped key
            // fails loudly.
            let parts: Vec<&str> = key.split('.').collect();
            assert!(
                matches!(parts.as_slice(), ["status", _, "actor"]),
                "`{key}` is not a shape this test understands; it is not being checked, and a \
                 constant nobody checks is an exemption bought with nothing"
            );
            let kind = parts[1];
            let expected = expected.as_str().expect("a constant token is a string");

            let mut seen = 0;
            for st in statuses_of_kind(&s["samples"], kind) {
                let actual = st
                    .get("actor")
                    .and_then(|a| a.as_str())
                    .unwrap_or_else(|| panic!("a `{kind}` stage carries no actor at all"));
                assert_eq!(
                    actual, expected,
                    "`{key}` is declared constant `{expected}` and a sample carries `{actual}`. \
                     That declaration is what exempts this kind from the anchored rule's negative \
                     half, so a false constant removes the only check on it."
                );
                seen += 1;
            }
            assert!(
                seen > 0,
                "`{key}` is declared constant but no sample exercises a `{kind}` stage — a \
                 constant over data that does not exist exempts a check from running and proves \
                 nothing in return"
            );
        }
    }

    /// Every `status` object of a given kind, anywhere in `v`.
    fn statuses_of_kind<'a>(
        v: &'a serde_json::Value,
        kind: &str,
    ) -> Vec<&'a serde_json::Map<String, serde_json::Value>> {
        let mut out = Vec::new();
        fn walk<'a>(
            v: &'a serde_json::Value,
            kind: &str,
            out: &mut Vec<&'a serde_json::Map<String, serde_json::Value>>,
        ) {
            match v {
                serde_json::Value::Object(m) => {
                    if let Some(serde_json::Value::Object(st)) = m.get("status")
                        && st.get("kind").and_then(|k| k.as_str()) == Some(kind)
                    {
                        out.push(st);
                    }
                    for x in m.values() {
                        walk(x, kind, out);
                    }
                }
                serde_json::Value::Array(a) => {
                    for x in a {
                        walk(x, kind, out);
                    }
                }
                _ => {}
            }
        }
        walk(v, kind, &mut out);
        out
    }

    /// Collect every value of `field` appearing anywhere in the samples.
    ///
    /// `receipt_source` is spelled `source` on the wire, so the mapping is explicit.
    fn exercised_values(v: &serde_json::Value, vocab_key: &str) -> Vec<String> {
        let field = match vocab_key {
            "receipt_source" => "source",
            other => other,
        };
        let mut out = Vec::new();
        fn walk(v: &serde_json::Value, field: &str, out: &mut Vec<String>) {
            match v {
                serde_json::Value::Object(m) => {
                    if let Some(serde_json::Value::String(s)) = m.get(field) {
                        out.push(s.clone());
                    }
                    for x in m.values() {
                        walk(x, field, out);
                    }
                }
                serde_json::Value::Array(a) => {
                    for x in a {
                        walk(x, field, out);
                    }
                }
                _ => {}
            }
        }
        walk(v, field, &mut out);
        out
    }

    /// The payloads the contract says a surface must refuse are refused here.
    ///
    /// A payload missing a mandatory fact cannot be constructed through these types.
    #[test]
    fn the_contract_refusals_do_not_deserialize() {
        let s = samples();
        let refusals = s["must_be_refused"]
            .as_object()
            .expect("must_be_refused object");
        let mut checked = 0;
        for (name, case) in refusals {
            if name.starts_with('$') {
                continue; // metadata, by the file's own convention
            }
            let Some(payload) = case.get("payload") else {
                continue;
            };
            // Refused by the types or by `validate`; no list of which case is which.
            let refused = match serde_json::from_value::<Rail>(payload.clone()) {
                Err(_) => true,
                Ok(rail) => rail.validate().is_err(),
            };
            assert!(
                refused,
                "`{name}` was accepted by BOTH the types and `validate`, so the endpoint could \
                 emit a payload the contract says every surface must refuse"
            );
            checked += 1;
        }
        assert!(
            checked >= 11,
            "only {checked} refusal cases were examined; the file carries at least 11, so the \
             scan is missing some"
        );
    }

    /// The producer refuses what the consumer refuses: an empty `payment_modes` is
    /// an `InvalidRail` carrying `Actor::Orbit`, not a UI throw.
    #[test]
    fn a_rail_stating_no_payment_modes_is_refused_by_the_producer() {
        let mut rail: Rail =
            serde_json::from_value(samples()["samples"]["every_status_class"]["payload"].clone())
                .expect("the sample is a valid rail");
        assert!(rail.validate().is_ok(), "the unmodified sample must pass");

        rail.payment_modes.clear();
        let err = rail
            .validate()
            .expect_err("an empty payment_modes must be refused producer-side");
        assert!(
            err.contains("payment_modes"),
            "the refusal must name the field: {err}"
        );
    }

    /// Non-vacuity: every valid sample passes both gates.
    #[test]
    fn every_valid_sample_passes_both_gates() {
        let s = samples();
        let cases = s["samples"].as_object().expect("samples object");
        for (name, case) in cases {
            let rail: Rail = serde_json::from_value(case["payload"].clone())
                .unwrap_or_else(|e| panic!("valid sample `{name}` must deserialize: {e}"));
            rail.validate()
                .unwrap_or_else(|e| panic!("valid sample `{name}` must pass validate: {e}"));
        }
    }

    /// The three value violations are caught by `validate` specifically, not only by
    /// the type system.
    #[test]
    fn the_value_violations_are_caught_by_validate_not_by_serde() {
        let s = samples();
        for name in [
            "skip_without_reason",
            "empty_rail",
            "current_stage_not_in_rail",
            "funding_stop_without_a_wallet",
            // `why` present and empty: serde accepts a String, only `validate` rejects it.
            "could_not_observe_stage_without_a_why",
        ] {
            let payload = s["must_be_refused"][name]["payload"].clone();
            let rail: Rail = serde_json::from_value(payload).unwrap_or_else(|e| {
                panic!(
                    "`{name}` is a VALUE violation, so it must deserialize cleanly — if serde now \
                     rejects it, this test's premise moved: {e}"
                )
            });
            assert!(
                rail.validate().is_err(),
                "`{name}` deserialized and passed validate — the value-level gate has a hole"
            );
        }
    }
}

#[cfg(test)]
mod first_swap_words_tests {
    use super::*;

    /// The reason an agent may repeat is plain; the adapter's own error, with its
    /// request URL, is kept apart for the agent.
    #[test]
    fn a_failed_quote_is_said_plainly_and_the_raw_error_stays_apart() {
        let raw = "rpc: all quote adapters failed — kyber: error sending request for url (https://aggregator-api.kyberswap.com/api/v1/routes)";
        let v = FirstSwap::Unavailable { why: raw.into() }.for_status();
        assert_eq!(v["state"], "unavailable");
        let why = v["why"].as_str().unwrap();
        for technical in ["http", "kyber", "rpc", "RPC", "adapter", "url"] {
            assert!(!why.contains(technical), "{technical}: {why}");
        }
        assert!(v["detail"].as_str().unwrap().contains("kyber"));
        let gap = FirstSwap::Unavailable {
            why: "no quote adapters are configured on Orbit — add a `swappers` entry".into(),
        }
        .for_status();
        assert!(
            gap["why"].as_str().unwrap().contains("aren't set up"),
            "{gap}"
        );
        // "usually works again shortly" only for a market or quote failure.
        let permanent = FirstSwap::Unavailable {
            why: "no canonical probe pair for chain id 4663".into(),
        }
        .for_status();
        assert!(
            !permanent["why"].as_str().unwrap().contains("shortly"),
            "{permanent}"
        );
        let other = FirstSwap::Unavailable {
            why: "something else".into(),
        }
        .for_status();
        assert!(
            !other["why"].as_str().unwrap().contains("shortly"),
            "{other}"
        );
        assert!(v["why"].as_str().unwrap().contains("shortly"), "{v}");
        assert_eq!(FirstSwap::Available.for_status()["state"], "available");
    }
}
