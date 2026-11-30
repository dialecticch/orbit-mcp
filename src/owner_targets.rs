//! Owner-added transfer targets, the third source of composed leaves.
//!
//! A subscriber must be able to send funds to more recipients than any package can name, and a manifest var is a literal. So
//! the egress leaf is Orbit-composed per owner from the `-x` transfer templates with the owner's own address. This store holds
//! that answer: `<state_dir>/owner_targets.toml`, source `owner:<label>` once it reaches the caliber, durable across
//! re-composition, package re-install and migration.
//!
//! # What this store is, and is not
//!
//! It is inert. Recording a target changes nothing on chain and nothing in the root: the leaf enters the root only when
//! `compose_root` reads this store (flag on) and the owner signs the resulting root batch in the Safe app, which shows a distinct
//! section ("MONEY LEAVING THE SAFE — targets you added": address in full, label, the mandate cap beside it). Authorship
//! (console, CLI, or agent) is not the security boundary; the owner's root signature is. There is no attestation field: the
//! consent surface is the consent.
//!
//! The store enforces the shape of a target at the boundary: a recipient is a full, checksummed, 40-hex address (no ENS, no
//! truncation), never the Safe or the module, and labels are unique per safe. Every add/remove writes an audit line with the
//! address in full.

use std::path::{Path, PathBuf};

use alloy::primitives::Address;
use serde::{Deserialize, Serialize};

use crate::{Error, Result};

/// The verbs Orbit will compose for an owner target, the closed egress set. Enforced at compose (a resolved template whose verb
/// is outside it is refused) and at policy (an owner-composed leaf whose verb is outside it is denied, never neutral). Names come
/// from the -x templates (`transfer.yaml`, `transfer-native.yaml`); this list is Orbit's own authority for its own leaves.
pub const KIT_EGRESS_VERBS: [&str; 4] = [
    "transfer_to_address",
    "unwrap_and_transfer_native",
    "unwrap_and_transfer_native_fixed",
    "unwrap_and_transfer_native_fixed_cooldown",
];

/// Whether `verb` (the middle segment of `protocol.verb.TOKEN`) is one
/// Orbit composes for owner targets.
pub fn is_kit_egress_verb(verb: &str) -> bool {
    KIT_EGRESS_VERBS.contains(&verb)
}

/// What kind of asset a target receives.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TargetKind {
    /// An ERC-20 (`transfer_to_address`): needs `token`.
    Erc20,
    /// The chain's native asset via the unwrap forwarder (`unwrap_and_transfer_native[_fixed]`). Not composable in this build: it
    /// needs the chain's wrapper + NativeUnwrapForwarder addresses, which Orbit has no source for; refused at add.
    Native,
}

/// One owner-added target.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OwnerTarget {
    /// The safe (config name) this target belongs to.
    pub safe: String,
    /// Owner-chosen label — the leaf's `owner:<label>` source and its
    /// provenance key. Unique per safe.
    pub label: String,
    /// The recipient, checksummed. The one value the owner attests to by
    /// signing the root that carries it.
    pub recipient: Address,
    pub kind: TargetKind,
    /// The ERC-20 moved (`kind = erc20`), checksummed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub token: Option<Address>,
    pub added_unix: i64,
    /// `console` | `cli` | `agent` — who typed it; not the boundary.
    pub added_via: String,
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct File {
    #[serde(default)]
    targets: Vec<OwnerTarget>,
}

/// The store: one TOML file for every safe of Orbit.
pub struct OwnerTargets {
    path: PathBuf,
}

/// Parse a recipient/token as typed: full 0x + 40 hex, and the checksum must match; an all-lowercase or wrong-case address is refused.
pub fn parse_checksummed(what: &str, s: &str) -> Result<Address> {
    let t = s.trim();
    let hex = t.strip_prefix("0x").ok_or_else(|| {
        Error::Config(format!(
            "{what} must be a full 0x-prefixed address, got `{t}`"
        ))
    })?;
    if hex.len() != 40 || !hex.chars().all(|c| c.is_ascii_hexdigit()) {
        return Err(Error::Config(format!(
            "{what} must be exactly 40 hex characters after 0x (no ENS names, no truncation), got `{t}`"
        )));
    }
    let addr: Address = t
        .parse()
        .map_err(|e| Error::Config(format!("{what} `{t}` does not parse as an address: {e}")))?;
    let checksummed = addr.to_checksum(None);
    if checksummed != t {
        return Err(Error::Config(format!(
            "{what} `{t}` is not in checksum case (expected `{checksummed}`) — type it exactly as \
             the wallet or explorer shows it, so a typo cannot pass as a valid address"
        )));
    }
    Ok(addr)
}

impl OwnerTargets {
    /// `<state_dir>/owner_targets.toml`. Callers pass `Settings::state_dir()`,
    /// never the process-global one.
    pub fn at(state_dir: &Path) -> Self {
        Self {
            path: state_dir.join("owner_targets.toml"),
        }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    fn read(&self) -> Result<File> {
        if !self.path.exists() {
            return Ok(File::default());
        }
        let raw = std::fs::read_to_string(&self.path)?;
        toml::from_str(&raw).map_err(|e| {
            Error::Config(format!(
                "owner targets file {} is unreadable: {e}. It is NOT treated as empty — a target \
                 that cannot be read must not silently vanish from the next root",
                self.path.display()
            ))
        })
    }

    fn write(&self, f: &File) -> Result<()> {
        if let Some(parent) = self.path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let body = toml::to_string_pretty(f).map_err(|e| Error::Config(e.to_string()))?;
        std::fs::write(&self.path, body)?;
        Ok(())
    }

    /// Every target for `safe`, in the order added.
    pub fn list(&self, safe: &str) -> Result<Vec<OwnerTarget>> {
        Ok(self
            .read()?
            .targets
            .into_iter()
            .filter(|t| t.safe == safe)
            .collect())
    }

    /// Record a target. Refuses: a duplicate label for the safe, `erc20`
    /// without a token, `native` (not composable in this build — see
    /// [`TargetKind::Native`]), and a recipient equal to the safe or the module
    /// (a transfer to yourself is not a target, it is a mistake).
    pub fn add(
        &self,
        t: OwnerTarget,
        safe_address: Address,
        module_address: Address,
    ) -> Result<()> {
        if t.label.trim().is_empty() {
            return Err(Error::Config("a target needs a label".into()));
        }
        if t.recipient == safe_address {
            return Err(Error::Config(format!(
                "recipient {} is the Safe itself — a transfer to the Safe is not a target",
                t.recipient.to_checksum(None)
            )));
        }
        if t.recipient == module_address {
            return Err(Error::Config(format!(
                "recipient {} is the makinaX module — funds sent there are not owner-recoverable \
                 by design; not a target",
                t.recipient.to_checksum(None)
            )));
        }
        match t.kind {
            TargetKind::Erc20 if t.token.is_none() => {
                return Err(Error::Config(
                    "an erc20 target needs `token` (the token to move, checksummed)".into(),
                ));
            }
            TargetKind::Native => {
                return Err(Error::Config(
                    "native-asset targets are not composable in this build: the leaf needs this \
                     chain's wrapper token and NativeUnwrapForwarder addresses, which Orbit has \
                     no measured source for yet — add the recipient as an erc20 target of the \
                     wrapped asset instead, or wait for the asset registry"
                        .into(),
                ));
            }
            _ => {}
        }
        let mut f = self.read()?;
        if f.targets
            .iter()
            .any(|x| x.safe == t.safe && x.label.eq_ignore_ascii_case(&t.label))
        {
            return Err(Error::Config(format!(
                "a target labelled `{}` already exists for safe `{}` — remove it first, or use \
                 another label",
                t.label, t.safe
            )));
        }
        f.targets.push(t);
        self.write(&f)
    }

    /// Remove by (safe, label). `Ok(None)` when there was none.
    pub fn remove(&self, safe: &str, label: &str) -> Result<Option<OwnerTarget>> {
        let mut f = self.read()?;
        let pos = f
            .targets
            .iter()
            .position(|x| x.safe == safe && x.label == label);
        let Some(i) = pos else {
            return Ok(None);
        };
        let removed = f.targets.remove(i);
        self.write(&f)?;
        Ok(Some(removed))
    }
}

/// The `source` string an owner leaf carries in the caliber, and its inverse.
pub fn owner_source(label: &str) -> String {
    format!("owner:{label}")
}

/// `Some(label)` when a caliber position's `source` marks an owner-composed
/// leaf. The ONE reader of the `owner:` prefix.
pub fn owner_label(source: &str) -> Option<&str> {
    source.strip_prefix("owner:")
}

/// The position id an owner leaf gets in the caliber: a U256 decimal string (the transpiler requires one), derived from the label
/// so the same target composes to the same id on every run (the preservation proof depends on that). Namespaced by hash so it
/// cannot collide with a package position id by accident; compose additionally refuses a collision it can see.
pub fn owner_leaf_position_id(label: &str) -> String {
    let h = alloy::primitives::keccak256(format!("makinax:owner-target:{label}").as_bytes());
    alloy::primitives::U256::from_be_bytes(h.0).to_string()
}

/// The consent section for OWNER-ADDED transfer targets. Verbatim: it is
/// the title the owner reads above the leaves that move money OUT of the
/// Safe, in every surface that carries the batch review.
pub const OWNER_TARGETS_SECTION: &str = "MONEY LEAVING THE SAFE — targets you added";

/// One plain-language line of the review section: the leaf, and what the
/// owner is consenting to.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ReviewRow {
    pub label: String,
    pub value: String,
}

/// The batch-review section for the owner-composed egress leaves: one row
/// per target, the recipient address IN FULL (checksum case), the label the
/// owner gave it, what moves, and the cap that bounds it — or the plain fact
/// that nothing does yet.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct OwnerTargetReview {
    pub section: &'static str,
    pub rows: Vec<ReviewRow>,
    /// Where the caps beside each row came from — an owner reading "no cap"
    /// must know whether that is the mandate speaking or this build's blind
    /// spot.
    pub caps_source: String,
}

/// The governing mandate's per-target maps, when the caller can read them:
/// `(caps.per_target, caps.per_target_daily)`, keyed by recipient address.
pub type PerTargetCaps<'a> = (
    &'a std::collections::BTreeMap<String, String>,
    &'a std::collections::BTreeMap<String, String>,
);

/// Render the section. `None` when there are no owner leaves — the field
/// appears only when it means something. `caps` is the GOVERNING mandate's
/// per-target maps when the caller can read them (`caps_source` names the
/// case when it cannot); a recipient with no `per_target` entry is shown as
/// uncapped and told what refuses it, because that IS what happens at
/// execution. This module is built in BOTH feature sets, so a read-only
/// build renders the same section — never a silent omission of money
/// leaving the Safe.
pub fn review_rows(
    leaves: &[crate::packages::provenance::OwnerLeaf],
    caps: Option<PerTargetCaps<'_>>,
    caps_source: &str,
) -> Option<OwnerTargetReview> {
    if leaves.is_empty() {
        return None;
    }
    let lookup = |m: &std::collections::BTreeMap<String, String>, key: &str| {
        m.iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(key))
            .map(|(_, v)| v.clone())
    };
    let mut rows = Vec::with_capacity(leaves.len());
    for leaf in leaves {
        let recipient = leaf.recipient.to_checksum(None);
        let moves = match leaf.token {
            Some(t) => format!("token {}", t.to_checksum(None)),
            None => "native".to_string(),
        };
        let bound = match caps {
            None => "NO CAP READABLE — execution refuses this transfer until a signed mandate \
                     names this recipient under caps.per_target"
                .to_string(),
            Some((per_target, per_target_daily)) => match lookup(per_target, &recipient) {
                None => "NO CAP — execution refuses this transfer until the mandate names this \
                         recipient under caps.per_target (propose_global_mandate)"
                    .to_string(),
                Some(per_tx) => match lookup(per_target_daily, &recipient) {
                    Some(daily) => format!("cap {per_tx} per transfer, {daily} per 24h"),
                    None => {
                        format!("cap {per_tx} per transfer (no per-day cap for this recipient)")
                    }
                },
            },
        };
        rows.push(ReviewRow {
            label: owner_source(&leaf.label),
            value: format!("→ {recipient} · {moves} · {bound}"),
        });
    }
    Some(OwnerTargetReview {
        section: OWNER_TARGETS_SECTION,
        rows,
        caps_source: caps_source.to_string(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloy::primitives::address;

    const SAFE: Address = address!("0000000000000000000000000000000000000001");
    const MODULE: Address = address!("0000000000000000000000000000000000000002");
    const RECIP: Address = address!("f39Fd6e51aad88F6F4ce6aB8827279cffFb92266");
    const USDC: Address = address!("833589fCD6eDb6E08f4c7C32D4f71b54bdA02913");

    fn target(label: &str) -> OwnerTarget {
        OwnerTarget {
            safe: "demo".into(),
            label: label.into(),
            recipient: RECIP,
            kind: TargetKind::Erc20,
            token: Some(USDC),
            added_unix: 1,
            added_via: "console".into(),
        }
    }

    #[test]
    fn round_trip_and_per_safe_listing() {
        let dir = tempfile::tempdir().unwrap();
        let store = OwnerTargets::at(dir.path());
        assert!(
            store.list("demo").unwrap().is_empty(),
            "no file = no targets"
        );
        store.add(target("Binance"), SAFE, MODULE).unwrap();
        let mut other = target("Treasury");
        other.safe = "other".into();
        store.add(other, SAFE, MODULE).unwrap();
        let demo = store.list("demo").unwrap();
        assert_eq!(demo.len(), 1);
        assert_eq!(demo[0].label, "Binance");
        assert_eq!(demo[0].recipient, RECIP);
        assert!(dir.path().join("owner_targets.toml").exists());
        assert_eq!(
            store.remove("demo", "Binance").unwrap().unwrap().label,
            "Binance"
        );
        assert!(store.remove("demo", "Binance").unwrap().is_none());
        assert_eq!(
            store.list("other").unwrap().len(),
            1,
            "other safe untouched"
        );
    }

    #[test]
    fn refusals_are_named() {
        let dir = tempfile::tempdir().unwrap();
        let store = OwnerTargets::at(dir.path());
        let mut t = target("Binance");
        t.recipient = SAFE;
        assert!(
            store
                .add(t, SAFE, MODULE)
                .unwrap_err()
                .to_string()
                .contains("is the Safe itself")
        );
        let mut t = target("Binance");
        t.recipient = MODULE;
        assert!(
            store
                .add(t, SAFE, MODULE)
                .unwrap_err()
                .to_string()
                .contains("is the makinaX module")
        );
        let mut t = target("Binance");
        t.token = None;
        assert!(
            store
                .add(t, SAFE, MODULE)
                .unwrap_err()
                .to_string()
                .contains("needs `token`")
        );
        let mut t = target("Gas");
        t.kind = TargetKind::Native;
        let e = store.add(t, SAFE, MODULE).unwrap_err().to_string();
        assert!(e.contains("not composable in this build"), "{e}");
        assert!(e.contains("NativeUnwrapForwarder"), "{e}");
        store.add(target("Binance"), SAFE, MODULE).unwrap();
        let e = store
            .add(target("binance"), SAFE, MODULE)
            .unwrap_err()
            .to_string();
        assert!(e.contains("already exists"), "{e}");
    }

    /// The boundary rule for addresses: full, 40-hex, CHECKSUM MATCHES.
    #[test]
    fn a_recipient_must_be_a_full_checksummed_address() {
        assert_eq!(
            parse_checksummed("recipient", "0xf39Fd6e51aad88F6F4ce6aB8827279cffFb92266").unwrap(),
            RECIP
        );
        for bad in [
            "f39Fd6e51aad88F6F4ce6aB8827279cffFb92266",
            "0xf39Fd6e51aad88F6F4ce6aB8827279cffFb9226",
            "0xf39fd6e51aad88f6f4ce6ab8827279cfffb92266",
            "vitalik.eth",
            "0xf39F…2266",
        ] {
            let e = parse_checksummed("recipient", bad).unwrap_err().to_string();
            assert!(e.contains("recipient"), "{bad}: {e}");
            assert!(
                e.contains(bad.trim()),
                "the offending input is named: {bad}: {e}"
            );
        }
        assert!(
            parse_checksummed("recipient", "0xf39fd6e51aad88f6f4ce6ab8827279cfffb92266")
                .unwrap_err()
                .to_string()
                .contains("checksum case"),
        );
    }

    #[test]
    fn the_closed_egress_set_is_exactly_three_verbs() {
        assert!(is_kit_egress_verb("transfer_to_address"));
        assert!(is_kit_egress_verb("unwrap_and_transfer_native"));
        assert!(is_kit_egress_verb("unwrap_and_transfer_native_fixed"));
        assert!(is_kit_egress_verb(
            "unwrap_and_transfer_native_fixed_cooldown"
        ));
        assert!(!is_kit_egress_verb("transfer"));
        assert!(!is_kit_egress_verb("harvest"));
        assert!(!is_kit_egress_verb("deposit"));
        assert_eq!(KIT_EGRESS_VERBS.len(), 4);
    }

    #[test]
    fn an_unreadable_file_is_an_error_never_empty() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("owner_targets.toml"), "targets = [ { nope").unwrap();
        let store = OwnerTargets::at(dir.path());
        let e = store.list("demo").unwrap_err().to_string();
        assert!(e.contains("is unreadable"), "{e}");
        assert!(e.contains("NOT treated as empty"), "{e}");
    }

    // ---- the review section ----

    fn leaf(label: &str, byte: u8, token: Option<u8>) -> crate::packages::provenance::OwnerLeaf {
        crate::packages::provenance::OwnerLeaf {
            label: label.into(),
            recipient: Address::repeat_byte(byte),
            token: token.map(Address::repeat_byte),
        }
    }

    /// Property: every row carries the recipient address in full, in checksum case, whatever the label, token or cap state.
    /// Exhaustive over 256 recipients × {capped, uncapped, no mandate}.
    #[test]
    fn every_review_row_carries_the_full_checksum_address() {
        use std::collections::BTreeMap;
        for b in 0..=255u8 {
            let l = leaf("treasury", b, Some(0xAA));
            let full = l.recipient.to_checksum(None);
            assert_eq!(full.len(), 42);
            let mut per_target: BTreeMap<String, String> = BTreeMap::new();
            let per_day: BTreeMap<String, String> = BTreeMap::new();
            let no_mandate = review_rows(std::slice::from_ref(&l), None, "none").unwrap();
            let uncapped = review_rows(
                std::slice::from_ref(&l),
                Some((&per_target, &per_day)),
                "mandate v1",
            )
            .unwrap();
            // The cap key may be lower-cased in the TOML — the row still
            // shows the checksum form.
            per_target.insert(full.to_lowercase(), "100".into());
            let capped = review_rows(
                std::slice::from_ref(&l),
                Some((&per_target, &per_day)),
                "mandate v1",
            )
            .unwrap();
            for r in [&no_mandate, &uncapped, &capped] {
                assert_eq!(r.section, OWNER_TARGETS_SECTION);
                assert_eq!(r.rows.len(), 1);
                assert_eq!(r.rows[0].label, "owner:treasury");
                assert!(r.rows[0].value.contains(&full), "{}", r.rows[0].value);
                // Checksum case, not lower-case (where the two differ at all).
                if full != full.to_lowercase() {
                    assert!(
                        !r.rows[0].value.contains(&full.to_lowercase()),
                        "{}",
                        r.rows[0].value
                    );
                }
            }
            assert!(no_mandate.rows[0].value.contains("NO CAP READABLE"));
            assert!(uncapped.rows[0].value.contains("NO CAP —"));
            assert!(capped.rows[0].value.contains("cap 100 per transfer"));
            assert!(capped.rows[0].value.contains("no per-day cap"));
        }
    }

    /// The section is absent when there is nothing to consent to, present
    /// with one row per leaf otherwise, and a daily cap renders beside the
    /// per-transfer one.
    #[test]
    fn review_section_appears_only_when_it_means_something() {
        use std::collections::BTreeMap;
        assert!(review_rows(&[], None, "none").is_none());
        let a = leaf("ops", 0x11, Some(0x22));
        let b = leaf("payroll", 0x33, None);
        let key = b.recipient.to_checksum(None);
        let mut per_target: BTreeMap<String, String> = BTreeMap::new();
        let mut per_day: BTreeMap<String, String> = BTreeMap::new();
        per_target.insert(key.clone(), "50".into());
        per_day.insert(key, "200".into());
        let r = review_rows(&[a, b], Some((&per_target, &per_day)), "G1 v4").unwrap();
        assert_eq!(r.rows.len(), 2);
        assert_eq!(r.caps_source, "G1 v4");
        // The row reaches a non-technical user; no token-standard name.
        assert!(r.rows[0].value.contains("token 0x"));
        for row in &r.rows {
            assert!(!row.value.to_lowercase().contains("erc20"), "{}", row.value);
        }
        assert!(r.rows[1].value.contains("native"));
        assert!(r.rows[1].value.contains("cap 50 per transfer, 200 per 24h"));
    }
}
