//! The hourly Hyperliquid Core reading behind `get_history`: one stored USD
//! total per HyperEVM wallet, so the value series counts Core next to EVM.

use super::Service;
use super::value_history::{ValueParts, core_for, value_parts};
use crate::indexer::{CorePoint, SnapshotRow};

/// How often the watch looks; a reading is taken only when the last is older
/// than [`READING_AGE_S`], so at most one an hour per wallet.
const LOOK_EVERY_S: u64 = 600;
/// A wallet's last reading older than this gets a new one.
pub(crate) const READING_AGE_S: i64 = 55 * 60;
/// One Core read is held to this.
const READ_LIMIT_S: u64 = 20;

impl Service {
    /// For the life of the process: every HyperEVM wallet gets one Core
    /// reading an hour, stored next to its snapshots.
    pub fn spawn_core_history_watch(&self) {
        let Ok(handle) = tokio::runtime::Handle::try_current() else {
            return;
        };
        let svc = self.clone();
        handle.spawn(async move {
            loop {
                svc.core_history_once().await;
                tokio::time::sleep(std::time::Duration::from_secs(LOOK_EVERY_S)).await;
            }
        });
    }

    /// One pass: a reading for every HyperEVM wallet whose last one is due.
    pub(crate) async fn core_history_once(&self) -> usize {
        let settings = self.settings();
        let now = chrono::Utc::now().timestamp();
        let mut taken = 0;
        // A paired page shows the last reading this Orbit holds in memory, so after a start there
        // is one more reading per wallet, only while a page is paired.
        #[cfg(not(feature = "write"))]
        let paired = false;
        #[cfg(feature = "write")]
        let paired =
            crate::owner::portal_pairings::list(&settings.state_dir()).is_ok_and(|l| !l.is_empty());
        for (machine, cfg) in &settings.machines {
            if crate::chain::chain_id_for(&cfg.chain) != Some(999) || cfg.safe.is_zero() {
                continue;
            }
            let last = self
                .inner
                .indexer
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .latest_core_point_unix(machine);
            let page_waits =
                paired && crate::reads::hypercore_holdings::last_reading(cfg.safe).is_none();
            match last {
                Ok(Some(at)) if now - at < READING_AGE_S && !page_waits => continue,
                Ok(_) => {}
                Err(e) => {
                    tracing::warn!(machine = %machine, error = %e, "Core reading skipped");
                    continue;
                }
            }
            let scopes = self
                .core_accounts_for(machine, cfg, std::time::Duration::from_secs(READ_LIMIT_S))
                .await;
            let (usd, partial) = crate::reads::hypercore::counted_core_usd(&scopes);
            let point = CorePoint {
                ts_unix: chrono::Utc::now().timestamp(),
                usd: usd.map(|v| v.to_raw_string()),
                partial,
                spot_is_all: crate::reads::hypercore::spot_is_all(&scopes),
            };
            let stored = self
                .inner
                .indexer
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .insert_core_point(machine, &point);
            match stored {
                Ok(()) => taken += 1,
                Err(e) => tracing::warn!(machine = %machine, error = %e, "Core reading not stored"),
            }
        }
        taken
    }

    /// One wallet's snapshots over `[from, to]`, the last per bucket, with
    /// their value parts. With `same_currency`, a wallet whose EVM value is
    /// not in USD gives no EVM value or total, so wallets can be added up.
    pub(crate) fn wallet_value_parts(
        &self,
        machine: &str,
        cfg: &crate::settings::MachineConfig,
        range: (i64, i64),
        bucket_s: i64,
        same_currency: bool,
    ) -> eyre::Result<(Vec<SnapshotRow>, Vec<ValueParts>)> {
        let has_core = crate::chain::chain_id_for(&cfg.chain) == Some(999) && !cfg.safe.is_zero();
        let (rows, core, recounted) = {
            let guard = self
                .inner
                .indexer
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            let rows = guard.snapshots_between(machine, range.0, range.1)?;
            let (core, recounted) = if has_core {
                (
                    guard.core_points(machine, range.0 - 86_400, range.1 + 3_600)?,
                    guard.first_recorded_spot_is_all(machine)? == Some(true),
                )
            } else {
                (Vec::new(), false)
            };
            (rows, core, recounted)
        };
        let sampled = super::bucket_last(rows, bucket_s);
        let parts = sampled
            .iter()
            .map(|r| {
                let usd = crate::portfolio::snapshot_currency(r, cfg, r.block)
                    .is_some_and(|c| c.is_zero());
                let point = core_for(&core, r.ts_unix, bucket_s);
                let mut p = value_parts(r, has_core, usd, point);
                p.old_count = recounted && point.is_some_and(|c| c.spot_is_all.is_none());
                if same_currency && !usd {
                    p.evm = None;
                    p.total = None;
                    p.partial = true;
                }
                p
            })
            .collect();
        Ok((sampled, parts))
    }
}
