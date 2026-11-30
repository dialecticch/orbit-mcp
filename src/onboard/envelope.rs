//! Envelope around the rail: a transcription of `envelope.json`, tagged `outcome`
//! (never `kind`, which is the rail's status vocabulary).

use serde::{Deserialize, Serialize};

use super::driver_api::{Actor, Rail};

/// The endpoint's path, declared in `envelope.json` and asserted against it.
///
/// Contract, not configuration: two outcomes are statements about reaching Orbit,
/// which only mean something if there is exactly one right place to ask.
pub const PATH: &str = "/api/onboarding/rail";

/// The endpoint's answer: seven outcomes, one closed vocabulary, one render switch.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "outcome", rename_all = "snake_case")]
pub enum Envelope {
    /// Here is the rail.
    Rail { chain: String, rail: Rail },
    /// `StepVerdict::NotDone` at this layer: looked on this chain and nothing has
    /// begun. An empty rail is refused one layer down, so "nothing yet" is said here.
    NotStarted { chain: String, why: String },
    /// `StepVerdict::Unknown` at this layer: could not get far enough to build a
    /// rail, so try again. Reserved for what precedes a rail (a config that will not
    /// parse); an RPC timeout, a silent tx-service or an unreadable receipt are
    /// absorbed per stage and a rail still builds.
    CouldNotObserve {
        chain: String,
        why: String,
        actor: Actor,
    },
    /// There is no such chain here: asking again never helps.
    ///
    /// Distinct from [`Envelope::CouldNotObserve`] by retry semantics, which `actor`
    /// does not carry. Mirrors `ChainSays::NotAddressable`.
    NotAddressable {
        chain: String,
        why: String,
        actor: Actor,
    },
    /// Orbit built a rail and its own pre-emit check refused it. Without this outcome
    /// the consumer would read a non-200 as [`Envelope::Unreachable`] and an Orbit
    /// defect would read as "Orbit is not running".
    InvalidRail {
        chain: String,
        why: String,
        actor: Actor,
    },
    /// Nothing answered. **Consumer-only** — see [`Envelope::from_wire`].
    Unreachable {
        chain: String,
        why: String,
        actor: Actor,
    },
    /// Something answered and it was not a driver envelope. **Consumer-only.**
    ///
    /// Envelope-only: a machine cannot verdict its own unreadable output, so this
    /// has no wire form and no `StepVerdict` analogue.
    Malformed {
        chain: String,
        why: String,
        actor: Actor,
    },
}

/// Scoped transport metadata wraps the original closed envelope vocabulary.
/// The flattened wire form preserves the endpoint shape while both parsers
/// validate the identity separately from the inner rail/outcome contract.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ScopedEnvelope {
    #[serde(flatten)]
    pub envelope: Envelope,
    pub setup_scope: super::setup_scope::Identity,
}
impl ScopedEnvelope {
    pub fn new(
        envelope: Envelope,
        setup_scope: super::setup_scope::Identity,
    ) -> Result<Self, String> {
        envelope.validate()?;
        if envelope.is_consumer_only()
            || envelope.chain() != setup_scope.chain
            || setup_scope.chain_id == 0
        {
            return Err("Setup scope does not identify this endpoint envelope".into());
        }
        Ok(Self {
            envelope,
            setup_scope,
        })
    }

    pub fn from_wire(value: &serde_json::Value) -> Result<Self, String> {
        let mut inner = value
            .as_object()
            .ok_or("A scoped envelope must be an object")?
            .clone();
        let raw = inner
            .remove("setup_scope")
            .ok_or("Setup scope is required")?;
        let identity: super::setup_scope::Identity =
            serde_json::from_value(raw.clone()).map_err(|e| e.to_string())?;
        // Refuse metadata fields serde would discard, just as Envelope::parse
        // does for the inner outcome. No blanket unknown-field allowance.
        let kept = serde_json::to_value(&identity).map_err(|e| e.to_string())?;
        if raw
            .as_object()
            .ok_or("Setup scope must be an object")?
            .keys()
            .any(|key| kept.get(key).is_none())
        {
            return Err("Setup scope carries an unknown field".into());
        }
        Self::new(
            Envelope::from_wire(&serde_json::Value::Object(inner))?,
            identity,
        )
    }
}

impl Envelope {
    /// The wire token, so the outcome vocabulary is derived from serde.
    pub fn outcome(&self) -> &'static str {
        match self {
            Envelope::Rail { .. } => "rail",
            Envelope::NotStarted { .. } => "not_started",
            Envelope::CouldNotObserve { .. } => "could_not_observe",
            Envelope::NotAddressable { .. } => "not_addressable",
            Envelope::InvalidRail { .. } => "invalid_rail",
            Envelope::Unreachable { .. } => "unreachable",
            Envelope::Malformed { .. } => "malformed",
        }
    }

    /// Outcomes a thing cannot truthfully say about itself: a server that answers is
    /// not unreachable, and a machine cannot verdict its own unreadable output.
    pub fn is_consumer_only(&self) -> bool {
        matches!(
            self,
            Envelope::Unreachable { .. } | Envelope::Malformed { .. }
        )
    }

    pub fn chain(&self) -> &str {
        match self {
            Envelope::Rail { chain, .. }
            | Envelope::NotStarted { chain, .. }
            | Envelope::CouldNotObserve { chain, .. }
            | Envelope::NotAddressable { chain, .. }
            | Envelope::InvalidRail { chain, .. }
            | Envelope::Unreachable { chain, .. }
            | Envelope::Malformed { chain, .. } => chain,
        }
    }

    /// Parse a document into an envelope, refusing everything the contract says
    /// every surface must refuse.
    ///
    /// Beyond serde: a blank `why`, a `rail` that fails [`Rail::validate`], and an
    /// extra key (e.g. `rail` beside `not_started`), which `#[serde(tag = ...)]`
    /// silently drops. The last is caught by re-serializing the parsed value: any
    /// input key absent from the output was ignored, and is refused.
    pub fn parse(v: &serde_json::Value) -> Result<Self, String> {
        let obj = v
            .as_object()
            .ok_or_else(|| "an envelope is a JSON object".to_string())?;

        let e: Envelope = serde_json::from_value(v.clone()).map_err(|err| err.to_string())?;

        // Keys serde accepted and then dropped, derived by round-tripping.
        let back = serde_json::to_value(&e).map_err(|err| err.to_string())?;
        let kept = back
            .as_object()
            .expect("an envelope serializes to an object");
        for key in obj.keys() {
            if !kept.contains_key(key) {
                return Err(format!(
                    "outcome `{}` carries a `{key}` field it has no meaning for. Two statements \
                     about one fact is what lets a consumer pick the wrong one — the tag has \
                     already said whether there is a rail.",
                    e.outcome()
                ));
            }
        }

        e.validate()?;
        Ok(e)
    }

    /// Parse a document that arrived from the endpoint.
    ///
    /// Everything [`Envelope::parse`] refuses, plus a consumer-only outcome on the
    /// wire: that document is byte-identical to a valid synthesized one, so only
    /// provenance can refuse it.
    pub fn from_wire(v: &serde_json::Value) -> Result<Self, String> {
        let e = Self::parse(v)?;
        if e.is_consumer_only() {
            return Err(format!(
                "outcome `{}` arrived over the wire, and it is a statement no answering server \
                 can truthfully make about itself",
                e.outcome()
            ));
        }
        Ok(e)
    }

    /// Value rules the types cannot express.
    pub fn validate(&self) -> Result<(), String> {
        let empty = |field: &str, v: &str| -> Result<(), String> {
            if v.trim().is_empty() {
                return Err(format!(
                    "outcome `{}` carries an empty `{field}` — a mandatory fact that is present \
                     and blank is as useless to a reader as one that is missing",
                    self.outcome()
                ));
            }
            Ok(())
        };
        // On every outcome, errors included: "I could not look" must say where.
        empty("chain", self.chain())?;
        match self {
            Envelope::Rail { rail, .. } => rail.validate()?,
            Envelope::NotStarted { why, .. }
            | Envelope::CouldNotObserve { why, .. }
            | Envelope::NotAddressable { why, .. }
            | Envelope::InvalidRail { why, .. }
            | Envelope::Unreachable { why, .. }
            | Envelope::Malformed { why, .. } => empty("why", why)?,
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const CONTRACT_HEAD: &str = "430adc3";

    fn contract(name: &str) -> serde_json::Value {
        let p = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("testdata/wizard-driver-contract")
            .join(name);
        let raw = std::fs::read_to_string(&p).unwrap_or_else(|e| {
            panic!("{name} must be vendored (head {CONTRACT_HEAD}): {e}");
        });
        serde_json::from_str(&raw).unwrap_or_else(|e| panic!("{name} is JSON: {e}"))
    }

    /// Resolve `$rail_from: "<block>/<name>"` into an inline `rail`; the envelope
    /// names a rail in `samples.json` rather than restating it, and any payload
    /// there embeds verbatim.
    fn resolve(payload: &serde_json::Value) -> serde_json::Value {
        let mut p = payload.clone();
        let obj = p.as_object_mut().expect("a payload is an object");
        if let Some(reference) = obj.remove("$rail_from") {
            let r = reference.as_str().expect("$rail_from is a string");
            let (block, name) = r
                .split_once('/')
                .unwrap_or_else(|| panic!("`{r}` is not `<block>/<name>`"));
            let s = contract("samples.json");
            let rail = s[block][name]["payload"].clone();
            assert!(
                !rail.is_null(),
                "`{r}` does not resolve against samples.json — the envelope references a rail \
                 that is not there"
            );
            obj.insert("rail".into(), rail);
        }
        p
    }

    /// Every envelope sample round-trips byte-comparably: the types accept the
    /// contract and do not drop or rename a field on the way out.
    #[test]
    fn every_envelope_sample_round_trips() {
        let e = contract("envelope.json");
        let cases = e["samples"].as_object().expect("samples object");
        assert!(!cases.is_empty(), "no samples — this test asserted nothing");
        for (name, case) in cases {
            let payload = resolve(&case["payload"]);
            let env = Envelope::parse(&payload)
                .unwrap_or_else(|err| panic!("sample `{name}` must parse: {err}"));
            let back = serde_json::to_value(&env).expect("re-serializes");
            assert_eq!(
                back, payload,
                "sample `{name}` changed shape through the types"
            );
        }
    }

    #[test]
    fn scoped_wire_preserves_contract_and_rejects_extra_or_mismatched_fields() {
        let contract = contract("envelope.json");
        for case in contract["samples"].as_object().unwrap().values() {
            let inner = resolve(&case["payload"]);
            let Ok(envelope) = Envelope::from_wire(&inner) else {
                continue;
            };
            let identity: super::super::setup_scope::Identity =
                serde_json::from_value(serde_json::json!({
                    "chain": envelope.chain(), "chain_id": 1,
                    "safe": "destination", "address": alloy::primitives::Address::repeat_byte(1)
                }))
                .unwrap();
            let scoped = ScopedEnvelope::new(envelope, identity).unwrap();
            let wire = serde_json::to_value(&scoped).unwrap();
            assert_eq!(ScopedEnvelope::from_wire(&wire).unwrap(), scoped);
            assert!(
                Envelope::from_wire(&wire).is_err(),
                "bare envelope remains closed"
            );
            for mutate in [
                "extra",
                "scope_extra",
                "chain",
                "missing",
                "invalid_address",
                "consumer",
            ] {
                let mut bad = wire.clone();
                match mutate {
                    "extra" => bad["unexpected"] = true.into(),
                    "scope_extra" => bad["setup_scope"]["unexpected"] = true.into(),
                    "chain" => bad["setup_scope"]["chain"] = "other".into(),
                    "missing" => {
                        bad.as_object_mut().unwrap().remove("setup_scope");
                    }
                    "invalid_address" => bad["setup_scope"]["address"] = "bad".into(),
                    "consumer" => bad["outcome"] = "unreachable".into(),
                    _ => unreachable!(),
                }
                assert!(ScopedEnvelope::from_wire(&bad).is_err(), "{mutate}");
            }
        }
    }

    /// The outcome vocabulary agrees three ways: these variants, the file's
    /// `emitted_by` declaration, and what the samples exercise.
    ///
    /// The union of `emitted_by`'s two lists is the file's enumeration.
    #[test]
    fn the_outcome_vocabulary_agrees_three_ways() {
        let e = contract("envelope.json");
        let mut declared: Vec<String> = ["endpoint", "consumer_only"]
            .iter()
            .flat_map(|k| {
                e["emitted_by"][k]
                    .as_array()
                    .unwrap_or_else(|| panic!("`emitted_by.{k}` is a list"))
                    .iter()
                    .map(|v| v.as_str().expect("a token is a string").to_string())
            })
            .collect();

        let mut exercised: Vec<String> = e["samples"]
            .as_object()
            .expect("samples object")
            .values()
            .map(|c| {
                c["payload"]["outcome"]
                    .as_str()
                    .expect("outcome")
                    .to_string()
            })
            .collect();

        // What these types can produce, compared against the file in both directions.
        let mut mine: Vec<String> = MINE.iter().map(|s| s.to_string()).collect();

        for v in [&mut declared, &mut exercised, &mut mine] {
            v.sort();
            v.dedup();
        }
        assert_eq!(
            declared, exercised,
            "the file DECLARES {declared:?} but its samples EXERCISE {exercised:?} — a \
             declared-but-unexercised outcome is how `actor: kit` stayed invisible one file over"
        );
        assert_eq!(
            mine, declared,
            "this module produces {mine:?} but the contract declares {declared:?}"
        );
    }

    /// The outcomes this module has variants for; compared against the file.
    const MINE: [&str; 7] = [
        "rail",
        "not_started",
        "could_not_observe",
        "not_addressable",
        "invalid_rail",
        "unreachable",
        "malformed",
    ];

    /// `is_consumer_only` agrees with the file's split, in both directions; it is the
    /// predicate `from_wire` refuses on.
    #[test]
    fn the_consumer_only_split_matches_the_file() {
        let e = contract("envelope.json");
        for (key, expected) in [("endpoint", false), ("consumer_only", true)] {
            let list = e["emitted_by"][key].as_array().expect("a list");
            assert!(!list.is_empty(), "`{key}` is empty — nothing asserted");
            for token in list {
                let token = token.as_str().expect("a token is a string");
                let built = sample_with_outcome(&e, token).unwrap_or_else(|| {
                    panic!("no sample exercises `{token}`, so this side is unchecked")
                });
                assert_eq!(
                    built.is_consumer_only(),
                    expected,
                    "`{token}` is declared under `{key}` and this module disagrees"
                );
            }
        }
    }

    fn sample_with_outcome(e: &serde_json::Value, outcome: &str) -> Option<Envelope> {
        e["samples"].as_object()?.values().find_map(|c| {
            (c["payload"]["outcome"].as_str()? == outcome)
                .then(|| Envelope::parse(&resolve(&c["payload"])).ok())
                .flatten()
        })
    }

    /// Every refusal is refused, by the types, `parse` or `from_wire`, with no
    /// classification of which case is which.
    #[test]
    fn every_contract_refusal_is_refused() {
        let e = contract("envelope.json");
        let refusals = e["must_be_refused"].as_object().expect("object");
        let mut checked = 0;
        for (name, case) in refusals {
            if name.starts_with('$') {
                continue;
            }
            let Some(payload) = case.get("payload") else {
                continue;
            };
            let payload = resolve(payload);
            assert!(
                Envelope::from_wire(&payload).is_err(),
                "`{name}` was accepted, so the endpoint could emit — or a consumer could \
                 believe — a document the contract says every surface must refuse"
            );
            checked += 1;
        }
        assert!(
            checked >= 8,
            "only {checked} refusals examined; the file carries at least 8"
        );
    }

    /// The refusals serde cannot catch are caught by the gate meant to see them.
    ///
    /// `not_started_carrying_a_rail`: `#[serde(tag = ...)]` ignores
    /// `deny_unknown_fields`, so an extra `rail` key beside `not_started` is dropped
    /// before any typed value exists; only the derived-key check catches it.
    #[test]
    fn the_refusals_serde_cannot_see_are_caught_by_the_gate_that_can() {
        let e = contract("envelope.json");
        for name in [
            // Deserializes fine; the dropped key is the defect.
            "not_started_carrying_a_rail",
            // Present-and-blank: serde sees a String and is satisfied.
            "could_not_observe_with_a_blank_why",
            // Parses; the rail inside it violates the contract.
            "rail_outcome_carrying_a_refused_rail",
        ] {
            let payload = resolve(&e["must_be_refused"][name]["payload"]);
            assert!(
                serde_json::from_value::<Envelope>(payload.clone()).is_ok(),
                "`{name}` is supposed to DESERIALIZE cleanly — if serde now rejects it, this \
                 test's premise moved and the gate below may no longer be what catches it"
            );
            assert!(
                Envelope::parse(&payload).is_err(),
                "`{name}` deserialized and passed `parse` — the gate that has to catch it has a \
                 hole"
            );
        }
    }

    /// Non-vacuity: every valid sample passes both gates.
    #[test]
    fn every_valid_sample_passes() {
        let e = contract("envelope.json");
        for (name, case) in e["samples"].as_object().expect("samples") {
            let payload = resolve(&case["payload"]);
            Envelope::parse(&payload)
                .unwrap_or_else(|err| panic!("valid sample `{name}` must parse: {err}"));
        }
    }

    /// The refusal that is about provenance, not shape.
    ///
    /// `consumer_only_outcome_on_the_wire` is byte-identical to the
    /// `unreachable_nothing_answered` sample: `parse` accepts it (a consumer
    /// synthesizes exactly this) and `from_wire` refuses it.
    #[test]
    fn the_same_bytes_are_valid_synthesized_and_refused_on_the_wire() {
        let e = contract("envelope.json");
        let refused = &e["must_be_refused"]["consumer_only_outcome_on_the_wire"]["payload"];
        let sample = &e["samples"]["unreachable_nothing_answered"]["payload"];
        assert_eq!(
            refused, sample,
            "these two are supposed to be the SAME bytes; if they have diverged, this test is \
             no longer measuring provenance"
        );
        assert!(
            Envelope::parse(refused).is_ok(),
            "a consumer must be able to synthesize this — refusing it by shape would delete the \
             outcome rather than police where it came from"
        );
        assert!(Envelope::from_wire(refused).is_err());
    }

    /// The declared constant actors are true of the samples, and exercised.
    ///
    /// `actor_by_outcome` names four outcomes whose actor is a constant and one
    /// (`malformed`) whose actor is `null`, meaning measured; a `null` entry must be
    /// exercised more than once.
    #[test]
    fn the_declared_actor_mapping_holds_and_the_measured_one_actually_varies() {
        let e = contract("envelope.json");
        let map = e["actor_by_outcome"].as_object().expect("actor_by_outcome");
        let mut checked = 0;
        for (outcome, expected) in map {
            if outcome.starts_with('$') {
                continue;
            }
            let actors: Vec<&str> = e["samples"]
                .as_object()
                .expect("samples")
                .values()
                .filter(|c| c["payload"]["outcome"].as_str() == Some(outcome.as_str()))
                .filter_map(|c| c["payload"]["actor"].as_str())
                .collect();
            assert!(
                !actors.is_empty(),
                "`{outcome}` is in actor_by_outcome but no sample exercises its actor"
            );
            match expected.as_str() {
                Some(want) => assert!(
                    actors.iter().all(|a| *a == want),
                    "`{outcome}` is declared constant `{want}` and the samples carry {actors:?}"
                ),
                None => {
                    let distinct: std::collections::BTreeSet<_> = actors.iter().collect();
                    assert!(
                        distinct.len() > 1,
                        "`{outcome}` declares its actor MEASURED (null) but every sample carries \
                         {actors:?} — a measured field exercised once proves nothing about \
                         varying, which is the whole claim `null` makes"
                    );
                }
            }
            checked += 1;
        }
        assert!(checked >= 5, "only {checked} outcomes checked");
    }

    /// The endpoint block declares the path as contract, and this module's
    /// consumers agree with it.
    #[test]
    fn the_declared_path_is_the_one_this_build_will_serve() {
        let e = contract("envelope.json");
        assert_eq!(e["endpoint"]["method"].as_str(), Some("GET"));
        assert_eq!(
            e["endpoint"]["path"].as_str(),
            Some(super::PATH),
            "the route this build serves and the path the contract declares have diverged — \
             which makes `unreachable` and `malformed` stop distinguishing anything, since both \
             become 'or you asked the wrong door'"
        );
        assert_eq!(e["endpoint"]["success_status"].as_u64(), Some(200));
    }
}
