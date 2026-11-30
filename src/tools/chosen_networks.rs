//! A network chosen for this setup with no configured connection is read
//! through Orbit's default public connection while the spending plan and the
//! one gas figure on Base are priced. Reads only: every send signs through the
//! configured connection.
use super::Service;

tokio::task_local! {
    /// While a plan or the one gas figure is priced, the connections to read
    /// through: the configured ones plus Orbit's default public one for a chosen
    /// network with none configured. Only reads see it ([`Service::pipeline`]
    /// and [`Service::providers`] within the scope); sends use the configured
    /// connection only.
    pub(crate) static PRICING: crate::chain::Providers;
}

/// The chosen networks without a configured connection, each with Orbit's
/// default public connection for it (networks without one are left out).
///
/// In a test-only `acceptance-fixtures` build, the default is the local fork
/// Orbit's reference connections point at
/// ([`crate::acceptance_fixtures::reference_override`]), never the real
/// network. An override that isn't all loopback leaves the network out. A
/// release build has no override and keeps the public default.
pub(crate) fn default_connections(
    configured: &crate::settings::Settings,
    chosen: &[String],
) -> Vec<(String, Vec<String>)> {
    default_connections_with(
        configured,
        chosen,
        crate::acceptance_fixtures::reference_override,
    )
}

/// [`default_connections`] with the fixture override passed in (tests).
fn default_connections_with(
    configured: &crate::settings::Settings,
    chosen: &[String],
    fixture_override: impl Fn(&str) -> Option<Vec<String>>,
) -> Vec<(String, Vec<String>)> {
    chosen
        .iter()
        .filter(|c| !configured.rpc_urls.contains_key(c.as_str()))
        .filter_map(|c| {
            let urls: Vec<String> = fixture_override(&crate::kit_chain::canonicalize(c))
                .unwrap_or_else(|| {
                    crate::kit_chain::public_rpcs_for(c)
                        .into_iter()
                        .map(str::to_string)
                        .collect()
                });
            (!urls.is_empty()).then(|| (c.clone(), urls))
        })
        .collect()
}

impl Service {
    /// Run `fut` reading every chosen network, the ones without a configured
    /// connection through Orbit's default public connection. With none such (or
    /// a list that can't be built), `fut` runs as is.
    pub(crate) async fn with_chosen_connections<F: std::future::Future>(
        &self,
        fut: F,
    ) -> F::Output {
        if PRICING.try_with(|_| ()).is_ok() {
            return fut.await;
        }
        let settings = self.settings();
        let chosen = crate::onboard::funding_plan::chosen_networks(&settings.state_dir())
            .unwrap_or_default();
        let extra = default_connections(&settings, &chosen);
        if extra.is_empty() {
            return fut.await;
        }
        let built = crate::chain::Providers::from_endpoint_maps(
            settings
                .rpc_urls
                .iter()
                .map(|(c, e)| (c.clone(), e.list()))
                .chain(extra),
            settings
                .dev_rpc_urls
                .iter()
                .map(|(c, u)| (c.clone(), vec![u.clone()])),
        )
        .await;
        match built {
            Ok(providers) => PRICING.scope(providers, fut).await,
            Err(_) => fut.await,
        }
    }
}

#[cfg(test)]
#[path = "chosen_networks_tests.rs"]
mod tests;
