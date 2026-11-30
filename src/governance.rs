//! The one description of what governs a safe, and the only way it reaches a
//! serialized surface.
//!
//! A surface that can assemble this description out of loose fields can
//! assemble a wrong one, so governance is a value produced in exactly one place
//! (`pipeline::governing_mandate`); a surface's only choice is whether it has
//! one, never what it says.
//!
//! `enforced` is true by construction: a stamp exists only where a mandate
//! governs, so the signal is stamp-present versus stamp-absent.
//! [`GovernanceStamp::absent`] is the only thing that writes `enforced: false`.

use serde::{Deserialize, Serialize};

/// What governs a safe (or a fleet), as one value.
///
/// `Deserialize` as well as `Serialize`: the coherence guard reads these back
/// out of the surfaces' JSON and compares them.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct GovernanceStamp {
    /// `"g1"` or `"per_chain"`. A bare version cannot say which document it
    /// belongs to; both schemas number from 1.
    pub schema: String,
    /// The version that BINDS — under G1 the global document's, never the
    /// dormant per-chain file's.
    pub version: u64,
    /// Always `true`. See the module note.
    pub enforced: bool,
    /// The Safe owner whose signature activated the governing document.
    /// `None` for a hand-placed document and for the per-chain schema, whose
    /// activation provenance is a timestamp rather than a recovered address.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub activated_by: Option<String>,
    /// keccak of the exact activation message that was signed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub activation_keccak: Option<String>,
    /// The one-line human reading of the two fields above; never empty, and
    /// explicit about a hand-placed document being unattested.
    pub provenance: String,
}

/// The legacy keys each surface carries, rendered from the stamp. Named as one
/// set so the contract is a single list.
pub const ALIAS_KEYS: &[&str] = &["mandate_version", "schema", "enforced", "provenance"];

impl GovernanceStamp {
    /// Write this stamp into a surface's JSON object; the only way governance is
    /// serialized.
    ///
    /// Emits the whole stamp under `governance`, plus the four legacy keys at
    /// their historical paths, rendered from the stamp so they cannot disagree
    /// with it.
    pub fn embed(&self, into: &mut serde_json::Map<String, serde_json::Value>) {
        into.insert(
            "governance".into(),
            serde_json::to_value(self).unwrap_or(serde_json::Value::Null),
        );
        into.insert("mandate_version".into(), self.version.into());
        into.insert("schema".into(), self.schema.clone().into());
        into.insert("enforced".into(), self.enforced.into());
        into.insert("provenance".into(), self.provenance.clone().into());
    }

    /// What a surface writes when nothing governs: no mandate, or a mixed fleet
    /// whose halves disagree about the denominator.
    ///
    /// `enforced: false` appears here and nowhere else.
    pub fn absent(into: &mut serde_json::Map<String, serde_json::Value>) {
        into.insert("governance".into(), serde_json::Value::Null);
        into.insert("enforced".into(), false.into());
    }

    /// `Some(stamp).embed(..)` / `None -> absent(..)`, for the surfaces that carry
    /// an optional one.
    pub fn embed_opt(stamp: Option<&Self>, into: &mut serde_json::Map<String, serde_json::Value>) {
        match stamp {
            Some(s) => s.embed(into),
            None => Self::absent(into),
        }
    }

    /// A one-line rendering for surfaces whose shape is a sentence rather than
    /// an object (`verify_setup`'s check detail).
    pub fn summary(&self) -> String {
        format!("v{} ({}) — {}", self.version, self.schema, self.provenance)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn stamp() -> GovernanceStamp {
        GovernanceStamp {
            schema: "g1".into(),
            version: 5,
            enforced: true,
            activated_by: Some("0x5e58".into()),
            activation_keccak: Some("0x1fda".into()),
            provenance: "signed by 0x5e58 (activation message 0x1fda)".into(),
        }
    }

    /// The aliases are the stamp, restated.
    #[test]
    fn the_legacy_keys_are_rendered_from_the_stamp() {
        let s = stamp();
        let mut m = serde_json::Map::new();
        s.embed(&mut m);

        // Every alias the contract names is present; the set is a constant so a
        // key dropped from `embed` cannot go unnoticed.
        for k in ALIAS_KEYS {
            assert!(m.contains_key(*k), "`{k}` is in ALIAS_KEYS but not emitted");
        }
        assert_eq!(m["mandate_version"], serde_json::json!(5));
        assert_eq!(m["schema"], serde_json::json!("g1"));
        assert_eq!(m["enforced"], serde_json::json!(true));
        assert_eq!(m["provenance"], serde_json::json!(s.provenance));

        // The nested object round-trips to the same value, so either path reads
        // one fact.
        let back: GovernanceStamp = serde_json::from_value(m["governance"].clone()).unwrap();
        assert_eq!(back, s);
        assert_eq!(back.version, m["mandate_version"].as_u64().unwrap());
        assert_eq!(back.schema, m["schema"].as_str().unwrap());
    }

    /// The fleet-aggregate shape: `enforced: false` is reachable only through
    /// absence.
    #[test]
    fn not_enforced_is_the_absence_of_governance_and_nothing_else() {
        let mut governed = serde_json::Map::new();
        GovernanceStamp::embed_opt(Some(&stamp()), &mut governed);
        assert_eq!(governed["enforced"], serde_json::json!(true));
        assert!(governed["governance"].is_object());

        let mut ungoverned = serde_json::Map::new();
        GovernanceStamp::embed_opt(None, &mut ungoverned);
        assert_eq!(ungoverned["enforced"], serde_json::json!(false));
        assert!(ungoverned["governance"].is_null());
        // An absent stamp names no version and no signer.
        assert!(!ungoverned.contains_key("mandate_version"));
        assert!(!ungoverned.contains_key("provenance"));
    }

    /// A signed document's signer and digest survive into the serialized form.
    #[test]
    fn the_signer_and_the_digest_reach_the_wire() {
        let mut m = serde_json::Map::new();
        stamp().embed(&mut m);
        let g = &m["governance"];
        assert_eq!(g["activated_by"], serde_json::json!("0x5e58"));
        assert_eq!(g["activation_keccak"], serde_json::json!("0x1fda"));
    }

    /// A hand-placed document says so rather than omitting the question.
    #[test]
    fn an_unsigned_document_is_labelled_not_blank() {
        let s = GovernanceStamp {
            activated_by: None,
            activation_keccak: None,
            // The literal rather than `g1_runtime::UNSIGNED_PROVENANCE`: this module
            // is compiled in the read-only build too, where `policy` does not exist.
            // What is asserted is the label's shape.
            provenance: "unsigned (hand-placed) — the supported path is \
                         propose_global_mandate + owner signature"
                .to_string(),
            ..stamp()
        };
        let mut m = serde_json::Map::new();
        s.embed(&mut m);
        assert!(m["provenance"].as_str().unwrap().contains("unsigned"));
        assert!(m["governance"]["activated_by"].is_null());
        assert_eq!(
            m["enforced"],
            serde_json::json!(true),
            "unsigned still governs"
        );
    }
}

crate::produced_fact!(
    /// Does a mandate govern this safe? Only [`mandate_active`] can affirm it.
    ///
    /// It lives here because `pipeline` is write-gated while this fact is a
    /// `StageFacts` field in both builds.
    MandateActive,
    absent = "whether a mandate governs this safe was never resolved"
);

/// Is this safe governed, as a fact only this module can affirm?
///
/// Wraps the resolver together with the `"OPEN"` operating mode the question is
/// asked under and `.is_some()` as the reading of the result. Write builds only;
/// a read-only build has no policy engine and answers [`MandateActive::unknown`],
/// which gates as not-governed.
#[cfg(feature = "write")]
pub fn mandate_active(ctx: &crate::pipeline::PipelineCtx, machine: &str) -> MandateActive {
    MandateActive(crate::truth::Tri::Known(
        crate::pipeline::governing_mandate(ctx, machine, "OPEN").is_some(),
    ))
}
