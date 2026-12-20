//! Where Orbit's relay and pass key come from. No pass key is stored: Orbit
//! asks curator for a short-lived pass (`POST /v1/relay-pass`) with the
//! curator key it already holds, only when a link is built.

use super::Client;
use super::returns::Setup;
use super::transport::RelayHttp;
use crate::credentials::StoredCredential;
#[cfg(any(not(feature = "acceptance-fixtures"), test))]
use crate::packages::catalog::DIALECTIC_RELAY_ENDPOINT;
use crate::packages::catalog::feed_origin;

/// The relay base URL: the production relay, or a loopback relay named by
/// `ORBIT_TEST_RELAY_URL` (staging is reached through a loopback port
/// forward, like the feed). A non-loopback override is ignored.
pub fn relay_endpoint() -> String {
    match std::env::var("ORBIT_TEST_RELAY_URL") {
        Ok(url) if crate::onboard::rpc_choice::is_loopback_rpc(&url) => {
            url.trim_end_matches('/').to_string()
        }
        // A unit test or a test build (acceptance-fixtures) never reaches the live relay unless
        // it opts in: it gets the loopback discard port, which refuses every connection.
        #[cfg(any(test, feature = "acceptance-fixtures"))]
        _ => TEST_NO_RELAY.into(),
        #[cfg(not(any(test, feature = "acceptance-fixtures")))]
        _ => DIALECTIC_RELAY_ENDPOINT.into(),
    }
}

/// Tests and test builds only: where the relay is when none was named.
#[cfg(any(test, feature = "acceptance-fixtures"))]
pub const TEST_NO_RELAY: &str = "http://127.0.0.1:9";

/// The relay setup for this install, or `None` (paste only): no curator
/// key, a key whose origin would not let it go to the pass endpoint, or a
/// relay or curator URL the client refuses.
pub fn live_setup(cred: Option<&StoredCredential>) -> Option<Setup<RelayHttp>> {
    let cred = cred?;
    let key = cred.api_key.trim();
    let validated = cred.validated_against.as_deref()?;
    if key.is_empty() {
        return None;
    }
    let curator = feed_origin(validated);
    if !crate::key_scope::key_may_go_to(&format!("{curator}/v1/relay-pass"), validated) {
        return None;
    }
    let relay = relay_endpoint();
    let local = crate::onboard::rpc_choice::is_loopback_rpc(&relay)
        || crate::onboard::rpc_choice::is_loopback_rpc(&curator);
    let transport = if local {
        RelayHttp::new_for_local_tests()
    } else {
        RelayHttp::new()
    }
    .ok()?;
    let client = Client::new(transport, relay, curator).ok()?;
    Some(Setup::new(client, key.to_string()))
}

/// A short fingerprint of the key a setup was built for, so a changed key
/// builds a new setup. Not the key itself.
pub fn key_fingerprint(cred: Option<&StoredCredential>) -> Option<String> {
    use sha2::{Digest, Sha256};
    let cred = cred?;
    let mut h = Sha256::new();
    h.update(cred.api_key.trim().as_bytes());
    h.update([0]);
    h.update(cred.validated_against.as_deref().unwrap_or("").as_bytes());
    Some(hex::encode(&h.finalize()[..8]))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::packages::catalog::DIALECTIC_FEED_ENDPOINT;

    fn cred(validated: Option<&str>, key: &str) -> StoredCredential {
        serde_json::from_value(serde_json::json!({
            "curator": "dialectic",
            "api_key": key,
            "registered_at_unix": 1,
            "validated_against": validated,
        }))
        .unwrap()
    }

    #[test]
    fn default_endpoint_in_tests_is_the_discard_port() {
        // ORBIT_TEST_RELAY_URL is not set in the unit test run.
        if std::env::var("ORBIT_TEST_RELAY_URL").is_err() {
            assert_eq!(relay_endpoint(), TEST_NO_RELAY);
        }
        assert!(DIALECTIC_RELAY_ENDPOINT.starts_with("https://"));
    }

    #[test]
    fn no_key_means_paste_only() {
        assert!(live_setup(None).is_none());
        assert!(live_setup(Some(&cred(Some(DIALECTIC_FEED_ENDPOINT), "  "))).is_none());
        // A key with no record of where it was accepted goes nowhere new.
        assert!(live_setup(Some(&cred(None, "k"))).is_none());
    }

    #[test]
    fn key_only_goes_to_its_own_curator_over_https_or_loopback() {
        assert!(live_setup(Some(&cred(Some(DIALECTIC_FEED_ENDPOINT), "k"))).is_some());
        assert!(
            live_setup(Some(&cred(
                Some("https://feed.dialectic.com/v1/register"),
                "k"
            )))
            .is_some()
        );
        assert!(live_setup(Some(&cred(Some("http://127.0.0.1:8080"), "k"))).is_some());
        assert!(live_setup(Some(&cred(Some("http://curator.example"), "k"))).is_none());
    }

    #[test]
    fn fingerprint_changes_with_the_key_and_hides_it() {
        let a = key_fingerprint(Some(&cred(Some(DIALECTIC_FEED_ENDPOINT), "key-a"))).unwrap();
        let b = key_fingerprint(Some(&cred(Some(DIALECTIC_FEED_ENDPOINT), "key-b"))).unwrap();
        assert_ne!(a, b);
        assert!(!a.contains("key"));
        assert_eq!(key_fingerprint(None), None);
    }

    #[tokio::test]
    async fn nothing_listening_means_the_plain_link_quickly() {
        // Curator and relay both unreachable: no pass, no mailbox, the link
        // goes out as it was and the owner pastes.
        let c = cred(Some("http://127.0.0.1:9"), "dlk_test_only");
        let setup = live_setup(Some(&c)).expect("loopback is allowed");
        let dir = tempfile::tempdir().unwrap();
        let link = "https://orbit.test/sign#v=1&kind=message&text=VGhpcyBpcyBhIHRlc3QgbWVzc2FnZSwgbG9uZ2VyIHRoYW4gMzIgYnl0ZXM";
        let started = std::time::Instant::now();
        let now = 1_800_000_000;
        let got =
            crate::relay::returns::attach(Some(&setup), dir.path(), "ref", link, now + 600, now)
                .await;
        assert_eq!(got, link);
        assert!(started.elapsed() < std::time::Duration::from_secs(5));
        assert!(!crate::relay::returns::any_open(dir.path()));
    }
}
