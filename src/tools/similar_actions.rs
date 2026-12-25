//! Names in a wallet's catalog that are close to a name it doesn't have. They are only said to the
//! caller, who has to ask again with one of them: Orbit never picks one.
use std::collections::BTreeSet;

const AT_MOST: usize = 3;

fn words(name: &str) -> BTreeSet<String> {
    name.split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .map(str::to_lowercase)
        .collect()
}

/// Up to three names that share the protocol and at least half of the asked name's other words,
/// the closest first.
pub(crate) fn similar<'a>(asked: &str, catalog: impl Iterator<Item = &'a str>) -> Vec<&'a str> {
    let protocol = |name: &str| name.split('.').next().unwrap_or_default().to_lowercase();
    let first = protocol(asked);
    let rest = |name: &'a str| words(name.split_once('.').map_or("", |(_, rest)| rest));
    let wanted = words(asked.split_once('.').map_or("", |(_, rest)| rest));
    if wanted.is_empty() {
        return vec![];
    }
    let mut close: Vec<(usize, usize, &str)> = catalog
        .filter(|name| protocol(name) == first)
        .filter_map(|name| {
            let has = rest(name);
            let shared = wanted.intersection(&has).count();
            (shared * 2 >= wanted.len() && shared > 0).then(|| {
                let extra = has.len() - shared;
                (wanted.len() - shared, extra, name)
            })
        })
        .collect();
    close.sort_unstable();
    close.dedup();
    close.into_iter().take(AT_MOST).map(|(_, _, n)| n).collect()
}

#[cfg(test)]
mod tests {
    use super::similar;

    const CATALOG: [&str; 8] = [
        "hyperliquid.transfer_usdc_perp_to_spot.Hyperliquid USDC funding and withdrawal",
        "hyperliquid.transfer_usdc_spot_to_perp.Hyperliquid USDC funding and withdrawal",
        "hyperliquid.withdraw.HYPE",
        "aavev3.supply.USDC",
        "aavev3.withdraw.USDC",
        "aavev3.borrow.USDC",
        "aavev3.repay.USDC",
        "morpho.supply.USDC",
    ];

    fn found(asked: &str) -> Vec<&'static str> {
        similar(asked, CATALOG.into_iter())
    }

    /// The name with the right verb and the wrong ending comes first.
    #[test]
    fn a_wrong_ending_names_the_right_action_first() {
        let names = found("hyperliquid.transfer_usdc_perp_to_spot.USDC");
        assert_eq!(names[0], CATALOG[0]);
        assert!(!names.contains(&"hyperliquid.withdraw.HYPE"));
    }

    #[test]
    fn a_wrong_verb_names_at_most_three_of_the_same_protocol() {
        let names = found("aavev3.account.USDC");
        assert_eq!(names.len(), 3);
        assert!(names.iter().all(|n| n.starts_with("aavev3.")), "{names:?}");
    }

    #[test]
    fn nothing_close_names_nothing() {
        for asked in [
            "",
            "usdc",
            "aavev3",
            "aavev3.",
            "compound.supply.USDC",
            "aavev3.stake.ETH",
        ] {
            assert_eq!(found(asked), Vec::<&str>::new(), "{asked}");
        }
    }
}
