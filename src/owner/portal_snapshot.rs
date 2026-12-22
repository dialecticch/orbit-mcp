//! The portal snapshot's parts, gathered from the owner page's own named reads
//! (relay-protocol-v1 §4.3), for the Safes the paired owner controls now.
//!
//! Per Safe (only the Safes `owned` names): protection and the wallets the page
//! reads on chain, rules, on-chain pause, pending checkouts, the Hyperliquid
//! account. Install-wide, as the owner page shows them: agent state and limits,
//! Needs-you titles, Activity (last 7 days, at most 50 sent).
//! `holdings` is everything those Safes hold ([`super::portal_holdings`]). `orbit_valued` stays
//! empty: an older page adds up whatever is in it and knows no loans.

use serde_json::{Value, json};

use super::overview::{PlanRead, WalletReads};
use super::{agent_state, onchain_pause, pending_changes, portal_routes};
use crate::portal::snapshot::{NeedLine, OnchainPause, Parts, PauseReceipt, Titled, Wallet};
use crate::tools::Service;

const DAY: i64 = 86_400;

/// Needs-you lines: one per title, with how many items carry it.
fn need_lines<'a>(titles: impl IntoIterator<Item = &'a str>) -> Vec<NeedLine> {
    let mut out: Vec<NeedLine> = Vec::new();
    for t in titles {
        match out.iter_mut().find(|l| l.title == t) {
            Some(l) => l.count += 1,
            None => out.push(NeedLine {
                title: t.to_owned(),
                count: 1,
            }),
        }
    }
    out
}

/// Which rows a pairing may see (Security P4 follow-up). With every configured
/// Safe owned, everything. Otherwise: a row that names a Safe only if it names
/// an owned one; a row that names only a network only if no other owner's Safe
/// is on it; a row that names neither (agent paused or resumed, limits) always.
pub(crate) struct Scope {
    all: bool,
    owned: Vec<String>,
    foreign_networks: std::collections::BTreeSet<String>,
}

fn net(n: &str) -> String {
    crate::kit_chain::canonicalize(n).to_string()
}

impl Scope {
    /// `safes`: every configured Safe as (name, address, network).
    pub(crate) fn new(safes: &[(String, String, String)], owned: &[String]) -> Self {
        let mine = |n: &str| owned.iter().any(|o| o == n);
        let mut ids = Vec::new();
        for (name, addr, _) in safes.iter().filter(|(n, _, _)| mine(n)) {
            ids.push(name.clone());
            ids.push(addr.to_ascii_lowercase());
        }
        Self {
            all: safes.iter().all(|(n, _, _)| mine(n)),
            owned: ids,
            foreign_networks: safes
                .iter()
                .filter(|(n, _, _)| !mine(n))
                .map(|(_, _, c)| net(c))
                .collect(),
        }
    }

    fn sees(&self, safes: &[&str], network: Option<&str>) -> bool {
        if self.all {
            return true;
        }
        if !safes.is_empty() {
            return safes
                .iter()
                .any(|s| self.owned.iter().any(|o| o.eq_ignore_ascii_case(s)));
        }
        match network {
            Some(n) => !self.foreign_networks.contains(&net(n)),
            None => true,
        }
    }

    pub(crate) fn sees_entry(&self, e: &super::activity_feed::Entry) -> bool {
        self.sees(&named_safes(&e.technical, &[]), e.network.as_deref())
    }

    pub(crate) fn sees_need(&self, n: &super::needs_you::NeedItem) -> bool {
        let own = [n.open_safe.as_deref(), n.reset_safe.as_deref()];
        self.sees(&named_safes(&n.technical, &own), n.network.as_deref())
    }

    /// An earlier address belongs to no wallet here, so its network decides, as for its item.
    pub(crate) fn sees_unread(&self, u: &super::needs_sources::Unread) -> bool {
        let own = [u.safe.as_str()];
        let named = if u.safe.is_empty() { &[][..] } else { &own };
        self.sees(named, Some(&u.chain))
    }
}

/// The Safes a row names, by name or address.
fn named_safes<'a>(technical: &'a Value, extra: &[Option<&'a str>]) -> Vec<&'a str> {
    let mut out: Vec<&str> = extra.iter().flatten().copied().collect();
    for k in ["safe", "machine", "payer_safe", "safe_address"] {
        if let Some(s) = technical.get(k).and_then(Value::as_str) {
            out.push(s);
        }
    }
    out
}

/// The parts for one pairing whose owner controls the Safes named in `owned`.
pub(crate) async fn parts(
    service: &Service,
    owned: &[String],
    pause_receipts: Vec<PauseReceipt>,
) -> Parts {
    let reads = portal_routes::overview_reads(service);
    parts_from(service, owned, pause_receipts, reads).await
}

/// [`parts`], from these wallet and plan reads.
pub(super) async fn parts_from(
    service: &Service,
    owned: &[String],
    pause_receipts: Vec<PauseReceipt>,
    reads: impl std::future::Future<Output = (WalletReads, Option<PlanRead>)>,
) -> Parts {
    let ctx = service.pipeline();
    let settings = service.settings();
    let now = chrono::Utc::now().timestamp();
    let ours = |name: &str| owned.iter().any(|o| o == name);

    let all_safes: Vec<(String, String, String)> = settings
        .machines
        .iter()
        .filter(|(_, c)| !c.safe.is_zero())
        .map(|(n, c)| (n.clone(), c.safe.to_checksum(None), c.chain.clone()))
        .collect();
    let scope = Scope::new(&all_safes, owned);
    let list = portal_routes::needs(&ctx, now).await.ok();
    let reviews = list.as_ref().map_or(&[][..], |l| &l.items);
    let (mut activity, _) =
        portal_routes::timeline(service, reviews, now - 7 * DAY, now, false).await;
    activity.retain(|e| scope.sees_entry(e));
    // The same overview Orbit's own page shows, for this owner's wallets.
    let (reads, plan) = reads.await;
    let reads = reads.only(ours);
    let plan = plan.filter(|p| ours(&p.safe));
    let list = list.map(|mut l| {
        l.items.retain(|n| scope.sees_need(n));
        l.unread.retain(|u| scope.sees_unread(u));
        l
    });
    let shown = super::overview::overview(list, &reads, plan.as_ref(), now);
    let state = agent_state::read_state(&ctx.indexer, ctx.settings.mcp.execution_paused);
    let home = json!({
        "agent": {
            "state": state,
            "actions_today": agent_state::actions_today(&ctx, now),
            "limits": agent_state::limits(&ctx),
        },
    });

    let rules = owned
        .iter()
        .filter_map(|m| service.owner_rules(m).ok().map(|v| (m.clone(), v)))
        .collect();

    let mut onchain_pause = Vec::new();
    for (name, cfg) in onchain_pause::targets(&ctx) {
        if !ours(&name) {
            continue;
        }
        let Some(chain) = crate::chain::chain_id_for(&cfg.chain) else {
            continue;
        };
        // An unread pause is left out, never shown as running.
        if let Some(paused) = onchain_pause::paused(&ctx, &cfg).await {
            onchain_pause.push(OnchainPause {
                chain,
                paused,
                read_at: now.max(0) as u64,
            });
        }
    }

    let pending =
        pending_changes::read(&ctx, now, |f| service.checkout_local_proposal_status(f)).ok();
    let mut pending_titles = Vec::new();
    if let Some(p) = &pending {
        pending_titles.extend(p.mandate.iter().map(|_| Titled {
            title: "Change your Orbit limits".into(),
        }));
        pending_titles.extend(
            p.checkouts
                .iter()
                .filter(|c| ours(&c.safe))
                .map(|c| Titled {
                    title: format!(
                        "Finish approving your changes on {}",
                        onchain_pause::network_name(&c.network)
                    ),
                }),
        );
    }

    let protection = reads
        .protection
        .into_iter()
        .filter_map(|e| {
            let name = e["safe"].as_str()?.to_owned();
            let cfg = settings.machines.get(&name)?;
            Some(Wallet {
                chain: crate::chain::chain_id_for(&cfg.chain)?,
                safe: cfg.safe.to_checksum(None),
                module: (!cfg.module.is_zero()).then(|| cfg.module.to_checksum(None)),
                not_confirmed: crate::onboard::connected_safe::not_confirmed(&settings, &name),
                name,
                status: e,
            })
        })
        .collect();

    // Orbit trades Hyperliquid for the HyperEVM Safe's own address.
    let hyperliquid_account = owned.iter().find_map(|m| {
        let cfg = settings.machines.get(m)?;
        (crate::chain::chain_id_for(&cfg.chain) == Some(crate::portal::HYPEREVM_CHAIN_ID))
            .then(|| cfg.safe.to_checksum(None))
    });

    let holdings = super::portal_holdings::gather(service, owned, now).await;

    Parts {
        orbit_version: env!("CARGO_PKG_VERSION").to_owned(),
        hyperliquid_account,
        home,
        needs_you: need_lines(shown.needs.iter().flatten().map(|i| i.title.as_str())),
        overview: Some(shown.part(crate::terms::overview_state(&ctx.settings))),
        activity,
        rules,
        paused: state == agent_state::AgentState::Paused,
        onchain_pause,
        pending_changes: pending_titles,
        orbit_valued: Vec::<Value>::new(),
        holdings: Some(holdings),
        protection,
        pause_receipts,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(technical: Value, network: Option<&str>) -> super::super::activity_feed::Entry {
        super::super::activity_feed::Entry {
            id: "x".into(),
            time: 1,
            category: "done",
            kind: "swap",
            title: "t".into(),
            line: "l".into(),
            network: network.map(str::to_string),
            review_id: None,
            dismiss_id: None,
            technical,
        }
    }

    /// Two Safes, two owners: each sees only its own Safe's rows, plus rows
    /// that name no Safe and no other owner's network.
    #[test]
    fn an_owner_of_one_safe_never_sees_the_other_safes_rows() {
        let a_addr = format!("0x{}", "aA".repeat(20));
        let safes = vec![
            ("alpha".to_string(), a_addr.clone(), "base".to_string()),
            (
                "beta".to_string(),
                format!("0x{}", "bb".repeat(20)),
                "arbitrum".to_string(),
            ),
        ];
        let a = Scope::new(&safes, &["alpha".into()]);
        let b = Scope::new(&safes, &["beta".into()]);
        let both = Scope::new(&safes, &["alpha".into(), "beta".into()]);
        let alpha_trade = entry(json!({"safe": "alpha"}), Some("base"));
        let beta_trade = entry(json!({"machine": "beta"}), Some("arbitrum"));
        let by_address = entry(json!({"safe_address": a_addr.to_lowercase()}), None);
        let beta_network_only = entry(json!({}), Some("arbitrum"));
        let install_wide = entry(json!({"what": "agent paused"}), None);
        assert!(a.sees_entry(&alpha_trade) && !b.sees_entry(&alpha_trade));
        assert!(!a.sees_entry(&beta_trade) && b.sees_entry(&beta_trade));
        assert!(a.sees_entry(&by_address) && !b.sees_entry(&by_address));
        assert!(!a.sees_entry(&beta_network_only) && b.sees_entry(&beta_network_only));
        assert!(a.sees_entry(&install_wide) && b.sees_entry(&install_wide));
        // The normal case: one owner of every Safe sees everything.
        for e in [
            &alpha_trade,
            &beta_trade,
            &by_address,
            &beta_network_only,
            &install_wide,
        ] {
            assert!(both.sees_entry(e));
        }
        // A network both owners share, named without a Safe, goes to neither.
        let shared = vec![
            ("alpha".to_string(), a_addr, "base".to_string()),
            (
                "beta".to_string(),
                format!("0x{}", "bb".repeat(20)),
                "base".to_string(),
            ),
        ];
        let a2 = Scope::new(&shared, &["alpha".into()]);
        assert!(!a2.sees_entry(&entry(json!({}), Some("base"))));
        assert!(a2.sees_entry(&entry(json!({"safe": "alpha"}), Some("base"))));
    }

    #[test]
    fn needs_you_lines_count_items_by_title() {
        let lines = need_lines(["Approve a swap", "Approve a swap", "Add fees"]);
        assert_eq!(
            lines,
            vec![
                NeedLine {
                    title: "Approve a swap".into(),
                    count: 2
                },
                NeedLine {
                    title: "Add fees".into(),
                    count: 1
                },
            ]
        );
    }
}
