//! Brings a running Orbit in line with package installs and removals made by
//! another process.
//!
//! On each config-watcher tick `sync_installed_packages` reads the package
//! records on disk (the one source every process shares): it rebuilds provenance
//! when they changed, stops and awaits pollers of removed packages and drops
//! their feed cache entries, replaces pollers of re-installed packages, and (in
//! the acting process) starts pollers for installed feed packages that have
//! none. Once any Safe has package records the policy's severity source is the
//! curator source.
//!
//! Order: pollers stopped and awaited, cache dropped, then provenance rebuilt,
//! so no step reads a removed package's stale cache against its new claim. The
//! role, settings and installed list are read under the poller map's lock, so a
//! sync never races an install, a removal, `record_role` or `apply_refresh`.
//! A sync during a send only makes that send stricter.

use super::Service;
use std::collections::{BTreeMap, BTreeSet};

/// What one sync changed in this process.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub(crate) struct PackageSync {
    /// Provenance was rebuilt from the records on disk.
    pub provenance_rebuilt: bool,
    /// Pollers stopped: their package is no longer installed.
    pub stopped: Vec<(String, String)>,
    /// Pollers started: an installed feed package had none here.
    pub started: Vec<(String, String)>,
    /// Pollers replaced: the package was installed again elsewhere (a new
    /// version or a re-install), so the old poller's manifest is stale.
    pub restarted: Vec<(String, String)>,
    /// Feed cache entries dropped: their package is no longer installed.
    pub dropped: Vec<(String, String)>,
}

impl Service {
    /// The installed packages of every configured Safe whose records read.
    /// A Safe whose records do not read is left out, so nothing is stopped
    /// or dropped on a read failure.
    fn installed_on_disk(
        &self,
        settings: &crate::settings::Settings,
    ) -> BTreeMap<String, Vec<crate::packages::registry::InstalledPackage>> {
        settings
            .machines
            .keys()
            .filter_map(|name| Some((name.clone(), self.inner.packages.list(name).ok()?)))
            .collect()
    }

    /// What the package records say, for change detection only: each Safe's
    /// installed and removed packages, with when each was installed or
    /// removed, so a reinstall also counts as a change.
    fn package_records_seen(&self, settings: &crate::settings::Settings) -> String {
        let mut seen = String::new();
        for name in settings.machines.keys() {
            seen.push_str(name);
            match self.inner.packages.list(name) {
                Ok(list) => {
                    for p in list {
                        seen.push_str(&format!(
                            "|i:{}@{}:{}",
                            p.package_id, p.version, p.installed_at_unix
                        ));
                    }
                }
                Err(_) => seen.push_str("|i:unreadable"),
            }
            match self.inner.packages.retired(name) {
                Ok(list) => {
                    for r in list {
                        seen.push_str(&format!(
                            "|r:{}@{}:{}",
                            r.package.package_id, r.package.version, r.removed_at_unix
                        ));
                    }
                }
                Err(_) => seen.push_str("|r:unreadable"),
            }
            seen.push('\n');
        }
        seen
    }

    /// Brings this process's feed pollers, feed cache, provenance and severity
    /// source in line with the package records on disk.
    ///
    /// Order: stop the pollers of removed packages and wait for them, drop their
    /// cache, and only then rebuild provenance. In between, the old provenance
    /// still reads the removed package as installed with no cached data, which
    /// holds increases; it never reads its claim as lifted by a stale cache.
    pub(crate) async fn sync_installed_packages(&self) -> PackageSync {
        let mut out = PackageSync::default();
        let mut to_await = Vec::new();
        let (settings, read) = {
            let mut map = self.inner.feed_pollers.lock().unwrap();
            // The role, the settings and the records are all read under the lock
            // that `record_role` and `apply_refresh` take to stop pollers.
            let settings = self.settings();
            let acting = self.should_run_feed_pollers();
            let installed = self.installed_on_disk(&settings);
            let builds: BTreeMap<(String, String), (String, i64)> = installed
                .iter()
                .flat_map(|(m, l)| {
                    l.iter().map(move |p| {
                        (
                            (m.clone(), p.package_id.clone()),
                            (p.version.clone(), p.installed_at_unix),
                        )
                    })
                })
                .collect();
            let before = self
                .inner
                .config_watch
                .lock()
                .unwrap()
                .package_builds
                .replace(builds.clone());
            let is_installed = |m: &str, p: &str| {
                installed
                    .get(m)
                    .map(|l| l.iter().any(|i| i.package_id == p))
            };
            let stale: Vec<(String, String)> = map
                .keys()
                .filter(|(m, p)| is_installed(m, p) == Some(false))
                .cloned()
                .collect();
            for key in stale {
                if let Some(h) = map.remove(&key) {
                    h.abort();
                    to_await.push(h);
                    out.stopped.push(key);
                }
            }
            if acting {
                for (name, list) in &installed {
                    let Some(m) = settings.machines.get(name) else {
                        continue;
                    };
                    let Some(chain_id) = crate::chain::chain_id_for(&m.chain) else {
                        continue;
                    };
                    for pkg in list {
                        let key = (name.clone(), pkg.package_id.clone());
                        // Installed again (a new version, or the same one) since the
                        // last sync: the running poller was built from the old manifest.
                        let reinstalled = before
                            .as_ref()
                            .and_then(|b| b.get(&key))
                            .is_some_and(|b| Some(b) != builds.get(&key));
                        if map.contains_key(&key) && !reinstalled {
                            continue;
                        }
                        if reinstalled && let Some(old) = map.remove(&key) {
                            old.abort();
                            to_await.push(old);
                        }
                        if let Some((key, handle)) = super::spawn_package_poller(
                            name,
                            chain_id,
                            pkg,
                            &self.inner.feed,
                            &self.inner.credentials,
                            m.safe,
                        ) {
                            map.insert(key.clone(), handle);
                            if reinstalled {
                                out.restarted.push(key);
                            } else {
                                out.started.push(key);
                            }
                        } else if reinstalled {
                            // The new version serves no feed here.
                            out.stopped.push(key);
                        }
                    }
                }
            }
            let read = installed
                .into_iter()
                .map(|(m, l)| (m, l.into_iter().map(|p| p.package_id).collect()))
                .collect::<BTreeMap<String, BTreeSet<String>>>();
            (settings, read)
        };
        // Stopped pollers write nothing after this.
        for h in to_await {
            let _ = h.await;
        }
        // As an in-process install does: the new version's feed is fetched
        // on the next write instead of waiting out an earlier back-off.
        for (m, p) in &out.restarted {
            self.clear_feed_refetch_backoff(m, p);
        }

        let candidates: Vec<(String, String)> = self
            .inner
            .feed
            .feed_keys()
            .into_iter()
            .filter(|(m, p)| read.get(m).is_some_and(|ids| !ids.contains(p)))
            .collect();
        if !candidates.is_empty() {
            // Re-read: an install in this process may have landed since.
            let now = self.installed_on_disk(&settings);
            for (m, p) in candidates {
                if now
                    .get(&m)
                    .is_some_and(|l| !l.iter().any(|i| i.package_id == p))
                {
                    self.inner.feed.remove(&m, &p);
                    out.dropped.push((m, p));
                }
            }
        }

        let seen = self.package_records_seen(&settings);
        let changed = {
            let mut state = self.inner.config_watch.lock().unwrap();
            let changed = state.packages_seen.as_deref() != Some(seen.as_str());
            state.packages_seen = Some(seen);
            changed
        };
        if changed {
            self.rebuild_provenance();
            out.provenance_rebuilt = true;
            // Once any Safe has package records, installed or removed, the policy
            // reads the curator source that applies the removed packages' holds.
            #[cfg(feature = "write")]
            if super::curator_records_present(&settings, &self.inner.packages) {
                self.use_curator_severity();
            }
        }

        if !(out.stopped.is_empty()
            && out.started.is_empty()
            && out.restarted.is_empty()
            && out.dropped.is_empty())
        {
            tracing::info!(
                stopped = ?out.stopped,
                started = ?out.started,
                restarted = ?out.restarted,
                dropped = ?out.dropped,
                "package records changed outside this Orbit; feed pollers and cache follow them"
            );
        }
        out
    }

    /// The policy's severity source becomes the curator source
    /// (provenance-scoped, with removed packages' holds), as startup and
    /// `apply_refresh` choose when package records exist.
    #[cfg(feature = "write")]
    pub(crate) fn use_curator_severity(&self) {
        let scoped = crate::feed::ScopedFeedSources::new(
            self.inner.feed.clone(),
            self.inner.provenance.clone(),
        );
        self.inner.pipeline.write().unwrap().severity = std::sync::Arc::new(scoped);
    }
}
