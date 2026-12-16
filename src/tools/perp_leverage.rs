//! The owner is told where leverage is limited. A market binding sets which
//! markets the agent may trade, never how much leverage it may use; only a
//! global mandate's limit does (the per-chain schema has no perp limit at all).
//! The sentence never claims a limit that does not exist.
use crate::tools::Service;

/// What Orbit knows about the leverage limit that would apply.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(not(feature = "write"), allow(dead_code))]
pub(crate) enum LeverageCap {
    /// The limit can't be read: a read-only build reads no mandate, and a
    /// Safe Orbit can't name can't be looked up.
    Unreadable,
    /// No mandate is active for this Safe: nothing trades yet.
    NoMandate,
    /// A mandate is active but sets no leverage limit (a per-chain mandate,
    /// or a global one with neither a perp nor a group limit).
    NotLimited,
    /// The global mandate's binding limit (`perp_leverage_source`): its raw
    /// value and how to name it.
    Limited { raw: String, named: &'static str },
}

const HEAD: &str = "These markets don't set any leverage.";

fn shown(v: &str) -> &str {
    let v = v.trim();
    if v.contains('.') {
        v.trim_end_matches('0').trim_end_matches('.')
    } else {
        v
    }
}

/// The plain sentence for `cap`.
pub(crate) fn leverage_sentence(cap: &LeverageCap) -> String {
    match cap {
        LeverageCap::Unreadable => format!(
            "{HEAD} Your mandate's leverage limit couldn't be read here, so check it before you approve."
        ),
        LeverageCap::NoMandate => format!(
            "{HEAD} Your agent can't trade until you approve a mandate, and only a mandate can limit leverage."
        ),
        LeverageCap::NotLimited => {
            format!(
                "{HEAD} Your mandate sets no leverage limit, so leverage is not limited right now."
            )
        }
        LeverageCap::Limited { raw, .. } if is_no_perps(raw) => {
            format!("{HEAD} Your mandate allows no perpetual positions.")
        }
        LeverageCap::Limited { raw, named } => format!(
            "{HEAD} The only limit is {}: up to {}× the equity of your trading account.",
            named.trim_end_matches(','),
            shown(raw)
        ),
    }
}

#[cfg(feature = "write")]
fn is_no_perps(raw: &str) -> bool {
    raw.trim()
        .eq_ignore_ascii_case(crate::policy::global::NO_PERPS)
}
#[cfg(not(feature = "write"))]
fn is_no_perps(_: &str) -> bool {
    // Never constructed: a read-only build reads no mandate.
    false
}

/// Without a global mandate. A per-chain mandate sets no leverage limit; a Safe
/// whose name can't be resolved is never called unmandated.
#[cfg_attr(not(feature = "write"), allow(dead_code))]
fn per_chain_cap(name: Option<String>, has_mandate: impl Fn(&str) -> bool) -> LeverageCap {
    match name {
        None => LeverageCap::Unreadable,
        Some(n) if has_mandate(&n) => LeverageCap::NotLimited,
        Some(_) => LeverageCap::NoMandate,
    }
}

impl Service {
    /// The leverage limit that applies to `machine` (a Safe name or address).
    pub(crate) fn perp_leverage_cap(&self, machine: Option<&str>) -> LeverageCap {
        #[cfg(feature = "write")]
        {
            let mandates = self.pipeline().mandates;
            if let Some(g) = mandates.active_global() {
                return match crate::policy::global_eval::perp_leverage_source(&g) {
                    Some((raw, named)) => LeverageCap::Limited {
                        raw: raw.to_string(),
                        named,
                    },
                    None => LeverageCap::NotLimited,
                };
            }
            let name =
                machine.and_then(|m| self.resolve_machine(Some(m.into())).ok().map(|(n, _)| n));
            per_chain_cap(name, |n| mandates.current_version_per_chain(n).is_some())
        }
        #[cfg(not(feature = "write"))]
        {
            let _ = machine;
            LeverageCap::Unreadable
        }
    }

    /// The owner's perp leverage limit for `machine` as the owner wrote it
    /// (e.g. "5"), for the order words; `None` when no number applies.
    #[cfg(feature = "write")]
    pub(crate) fn perp_limit_shown(&self, machine: &str) -> Option<String> {
        match self.perp_leverage_cap(Some(machine)) {
            LeverageCap::Limited { raw, .. } if !is_no_perps(&raw) => Some(shown(&raw).to_owned()),
            _ => None,
        }
    }

    /// [`leverage_sentence`] for `machine`.
    pub(crate) fn perp_leverage_sentence(&self, machine: Option<&str>) -> String {
        leverage_sentence(&self.perp_leverage_cap(machine))
    }

    /// Add the leverage sentence to every approval-scope entry for a package
    /// that binds perp markets, judged from pinned manifests. A record whose
    /// signed bytes can't be checked gets the sentence when it looks like a
    /// market package, so doubt shows the sentence, never hides it.
    pub(crate) fn note_perp_leverage(
        &self,
        scope: &mut [crate::compose::ApprovalScope],
        installed: &[crate::packages::registry::InstalledPackage],
        machine: &str,
    ) {
        let pinned = crate::packages::registry::PinnedInstalls::of(
            installed,
            &self.settings().packages.trusted_curators,
        );
        let mut sentence = None;
        for s in scope.iter_mut() {
            if needs_leverage_sentence(&s.package_id, &pinned) {
                let note =
                    sentence.get_or_insert_with(|| self.perp_leverage_sentence(Some(machine)));
                s.sentence = format!("{} {note}", s.sentence);
            }
        }
    }
}

/// Whether `package_id`'s approval sentence carries the leverage sentence.
pub(crate) fn needs_leverage_sentence(
    package_id: &str,
    pinned: &crate::packages::registry::PinnedInstalls,
) -> bool {
    if let Some(m) = pinned.manifests.iter().find(|m| m.package_id == package_id) {
        return super::binds_perp_markets(m);
    }
    // Not verified against its pin: the record's own claim, or the market
    // package's id, is enough to show it.
    crate::perp_markets::is_template_package(package_id)
        || pinned
            .needs_reverification
            .iter()
            .any(|p| p.package_id == package_id && super::binds_perp_markets(&p.manifest))
}

/// Package names for owner text, from pinned manifests only; anything else
/// is named by its package id.
pub(crate) fn pinned_names(
    installed: &[crate::packages::registry::InstalledPackage],
    trusted: &std::collections::BTreeMap<String, alloy::primitives::Address>,
) -> std::collections::BTreeMap<String, String> {
    crate::packages::registry::PinnedInstalls::of(installed, trusted)
        .manifests
        .into_iter()
        .map(|m| (m.package_id, m.metadata.name))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every case says plainly whether leverage is limited, and the limit comes
    /// from `perp_leverage_source`'s own naming.
    #[test]
    fn the_leverage_sentence_never_claims_a_limit_that_does_not_exist() {
        let limited = |raw: &str, named| LeverageCap::Limited {
            raw: raw.into(),
            named,
        };
        assert_eq!(
            leverage_sentence(&limited("3.00", "your perp leverage limit")),
            "These markets don't set any leverage. The only limit is your perp leverage limit: up to 3× the equity of your trading account."
        );
        assert_eq!(
            leverage_sentence(&limited(
                "2.5",
                "your group leverage limit, which also covers perps,"
            )),
            "These markets don't set any leverage. The only limit is your group leverage limit, which also covers perps: up to 2.5× the equity of your trading account."
        );
        #[cfg(feature = "write")]
        assert_eq!(
            leverage_sentence(&limited("no perps", "your perp leverage limit")),
            "These markets don't set any leverage. Your mandate allows no perpetual positions."
        );
        assert!(
            leverage_sentence(&LeverageCap::NotLimited)
                .contains("leverage is not limited right now")
        );
        assert!(
            leverage_sentence(&LeverageCap::NoMandate)
                .contains("can't trade until you approve a mandate")
        );
        assert!(leverage_sentence(&LeverageCap::Unreadable).contains("couldn't be read here"));
        for cap in [
            LeverageCap::NotLimited,
            LeverageCap::NoMandate,
            LeverageCap::Unreadable,
        ] {
            assert!(
                !leverage_sentence(&cap).contains("The only limit"),
                "{cap:?}"
            );
        }
    }

    /// A Safe Orbit can't name is never said to have no mandate.
    #[test]
    fn an_unresolved_safe_is_unreadable_not_unmandated() {
        assert_eq!(per_chain_cap(None, |_| false), LeverageCap::Unreadable);
        assert_eq!(per_chain_cap(None, |_| true), LeverageCap::Unreadable);
        assert_eq!(
            per_chain_cap(Some("base-safe".into()), |n| n == "base-safe"),
            LeverageCap::NotLimited
        );
        assert_eq!(
            per_chain_cap(Some("base-safe".into()), |_| false),
            LeverageCap::NoMandate
        );
    }

    /// The trigger comes from the pinned manifest; an unverifiable record that
    /// looks like a market package gets the sentence.
    #[test]
    fn the_trigger_reads_pinned_manifests_and_doubt_shows_the_sentence() {
        let mut empty = crate::packages::registry::PinnedInstalls::default();
        assert!(needs_leverage_sentence(super::super::PACKAGE, &empty));
        assert!(!needs_leverage_sentence("dialectic/usd-yield", &empty));
        let mut m: crate::packages::PackageManifest = serde_json::from_str(include_str!(
            "../../tests/fixtures/hyperliquid-markets/prototype.json"
        ))
        .unwrap();
        let id = m.package_id.clone();
        empty.manifests.push(m.clone());
        // Pinned and verified: its own template decides, not its id.
        assert!(
            !needs_leverage_sentence(&id, &empty),
            "legacy template, pinned"
        );
        m.metadata.permission_template = Some(crate::packages::PermissionTemplate {
            kind: crate::packages::PermissionTemplateKind::HyperliquidNativePerpsV1,
        });
        empty.manifests[0] = m;
        assert!(needs_leverage_sentence(&id, &empty));
    }
}
