//! Catalog consumption. A JSON catalog (`schema_version` major 1) served from
//! an `http(s)://` URL or a local file path, with entries in either of two shapes:
//!   - INLINE: the entry IS a full manifest (local/test catalogs);
//!   - INDEX: `{package_id, latest, versions:[{manifest_url, …}]}`, the format
//!     the published Dialectic catalog uses; the latest version's manifest is
//!     fetched from `manifest_url`.
//!
//! The catalog host is UNTRUSTED: every resolved manifest is verified against
//! its curator signature at fetch time; entries that fail resolution or
//! verification are surfaced as `rejected`, never usable.

use std::collections::BTreeMap;

use alloy::primitives::Address;
use serde::Serialize;

#[cfg(test)]
use super::verify_manifest;
use super::{PackageManifest, verify_manifest_trusted};
use crate::{Error, Result};

pub const SUPPORTED_CATALOG_MAJOR: &str = "1";

/// Public git hosts are not a catalog source: Orbit fetches
/// `GET {feed}/v1/catalog` with a minted bearer instead.
pub fn is_git_hosted_catalog(url: &str) -> bool {
    let u = url.to_ascii_lowercase();
    u.contains("raw.githubusercontent.com") || u.contains("github.com/")
}

/// Live Dialectic feed host, the origin the published manifests declare.
pub const DIALECTIC_FEED_ENDPOINT: &str = "https://feed.dialectic.com";

/// The production signature-return relay (relay-protocol-v1 §1). It holds
/// only sealed answers; Orbit checks each one exactly as a pasted signature.
pub const DIALECTIC_RELAY_ENDPOINT: &str = "https://relay.orbit.dialectic.com";

/// The default package catalog, which `init` and `onboard` write: the
/// Dialectic feed's catalog, `{feed}/v1/catalog`. It is read with the minted
/// access key (see [`needs_feed_key`]); `tests/catalog_default.rs` fetches it.
pub fn default_catalog_url() -> String {
    catalog_url_from_feed_endpoint(DIALECTIC_FEED_ENDPOINT)
}

/// The curator whose access key reads the Dialectic feed's catalog.
pub const FEED_CURATOR: &str = "dialectic";

use crate::key_scope::wire_bearer;
pub use crate::key_scope::{key_may_go_to, request_origin};

/// Whether `url` is the Dialectic feed's own catalog, by its PARSED form: host
/// `feed.dialectic.com` in any case with any trailing dot, the scheme's default
/// port, no userinfo, and path `/v1/catalog` (any case, trailing slashes, any
/// query or fragment). `http://` counts so a cleartext spelling is refused (or
/// read over https from the key's own origin), never read anonymously.
pub fn is_dialectic_feed_catalog(url: &str) -> bool {
    let Ok(u) = reqwest::Url::parse(url.trim()) else {
        return false;
    };
    let feed_host = reqwest::Url::parse(DIALECTIC_FEED_ENDPOINT)
        .ok()
        .and_then(|f| f.host_str().map(str::to_string))
        .unwrap_or_default();
    matches!(u.scheme(), "http" | "https")
        && u.username().is_empty()
        && u.password().is_none()
        && u.port().is_none()
        && u.host_str()
            .is_some_and(|h| h.trim_end_matches('.').eq_ignore_ascii_case(&feed_host))
        && u.path()
            .trim_end_matches('/')
            .eq_ignore_ascii_case("/v1/catalog")
}

/// Whether reading `url` needs the minted feed access key: the Dialectic
/// feed's catalog itself, or a git-hosted catalog, which is redirected to the
/// feed. Without a key such a catalog is refused, never read anonymously.
pub fn needs_feed_key(url: &str) -> bool {
    is_git_hosted_catalog(url) || is_dialectic_feed_catalog(url)
}

/// A test build's (acceptance-fixtures) curator without a loopback `ORBIT_TEST_CURATOR_URL`: a
/// closed port on this computer.
#[cfg(feature = "acceptance-fixtures")]
pub const FIXTURES_NO_CURATOR: &str = "http://127.0.0.1:9";

/// Explicit local test override; a live RPC or remote curator makes it a refusal.
pub fn local_test_catalog_endpoint(
    override_url: Option<&str>,
    rpc_urls: &[String],
) -> std::result::Result<String, String> {
    let Some(endpoint) = override_url else {
        // A test build (acceptance-fixtures) never mints at, or checks with, the live feed: with
        // no loopback curator named it gets a port that refuses every connection.
        #[cfg(feature = "acceptance-fixtures")]
        return Ok(FIXTURES_NO_CURATOR.into());
        #[cfg(not(feature = "acceptance-fixtures"))]
        return Ok(DIALECTIC_FEED_ENDPOINT.into());
    };
    if !crate::onboard::rpc_choice::is_loopback_rpc(endpoint)
        || rpc_urls.is_empty()
        || rpc_urls
            .iter()
            .any(|url| !crate::onboard::rpc_choice::is_loopback_rpc(url))
    {
        return Err("ORBIT_TEST_CURATOR_URL requires a loopback curator and exclusively loopback RPCs; no payment attempted".into());
    }
    Ok(endpoint.trim_end_matches('/').to_string())
}

#[cfg(test)]
mod local_endpoint_tests {
    use super::*;
    #[test]
    fn local_payment_override_refuses_live_rpc_or_remote_curator() {
        let local = vec!["http://127.0.0.1:8545".into()];
        // A normal build mints at and checks with the feed (unchanged); a test build gets a closed
        // local port.
        #[cfg(not(feature = "acceptance-fixtures"))]
        assert_eq!(
            local_test_catalog_endpoint(None, &[]).unwrap(),
            DIALECTIC_FEED_ENDPOINT
        );
        #[cfg(feature = "acceptance-fixtures")]
        assert_eq!(
            local_test_catalog_endpoint(None, &[]).unwrap(),
            FIXTURES_NO_CURATOR
        );
        // A non-loopback curator is refused, not followed, in every build.
        assert!(local_test_catalog_endpoint(Some("https://curator.example.org"), &local).is_err());
        assert_eq!(
            local_test_catalog_endpoint(Some("http://127.0.0.1:18481/"), &local).unwrap(),
            "http://127.0.0.1:18481"
        );
        assert!(local_test_catalog_endpoint(Some("https://feed.example"), &local).is_err());
        assert!(local_test_catalog_endpoint(Some("http://127.0.0.1:18481"), &[]).is_err());
        assert!(
            local_test_catalog_endpoint(
                Some("http://127.0.0.1:18481"),
                &[local[0].clone(), "https://base-rpc.publicnode.com".into()]
            )
            .is_err()
        );
    }
}

/// Known feed path leaves, longest first. A minted key's `validated_against`
/// is `https://feed.dialectic.com/v1/register`; every known leaf is stripped
/// before joining the catalog path.
const FEED_LEAVES: &[&str] = &[
    "/v1/billing/check_now",
    "/v1/billing_status",
    "/v1/register",
    "/v1/catalog",
    "/catalog",
    "/v1",
];

/// Origin of a feed endpoint, with known leaves stripped.
///
/// `https://feed.dialectic.com/v1/register` and
/// `https://feed.dialectic.com/v1` both become
/// `https://feed.dialectic.com`.
pub fn feed_origin(endpoint: &str) -> String {
    let mut e = endpoint.trim().trim_end_matches('/').to_string();
    loop {
        let mut stripped = false;
        for leaf in FEED_LEAVES {
            if let Some(rest) = e.strip_suffix(*leaf) {
                e = rest.trim_end_matches('/').to_string();
                stripped = true;
                break;
            }
        }
        if !stripped {
            break;
        }
    }
    e
}

/// `{endpoint}` / any known feed leaf → `{origin}/v1/catalog`.
pub fn catalog_url_from_feed_endpoint(endpoint: &str) -> String {
    format!("{}/v1/catalog", feed_origin(endpoint))
}

/// Whether `register-api-key` may read `url` before the key it is registering
/// exists. The feed's catalog (or a git URL redirected to it) needs that very
/// key, so reading it anonymously could only fail; any other catalog is read.
pub fn readable_before_key(url: &str) -> bool {
    !needs_feed_key(url)
}

/// Whether `install_package` must first obtain a feed access key (and so
/// offer the reviewed credential purchase, or refuse): the catalog needs the
/// key, none is stored, and the caller supplied none. A loopback or another
/// curator's catalog never triggers it.
pub fn install_needs_key_purchase(
    catalog_url: &str,
    stored_key: bool,
    caller_supplied_key: bool,
) -> bool {
    needs_feed_key(catalog_url) && !stored_key && !caller_supplied_key
}

/// What a network check says when no access key is stored. Plain words and
/// a next step; such a check never buys a key.
pub const NO_STORED_CATALOG_KEY: &str = "No Dialectic access key is stored on this machine, so \
     the package catalog cannot be read. Nothing was bought. Next step: register your key with \
     `orbit-mcp register-api-key --curator dialectic --safe <your Safe address>` (or point \
     ORBIT_STATE_DIR at a state \
     folder that has one), then run this check again.";

/// Where a catalog read goes, and the key it may carry.
///
/// `stored` is the [`FEED_CURATOR`]'s stored key and the endpoint it was
/// accepted at; `supplied` is a key the caller passed. A supplied key is a
/// Dialectic key too, so it follows the same rule, at the stored key's origin
/// or else the feed's.
///
/// - A catalog that [`needs_feed_key`] is read at the key's own origin
///   ([`effective_catalog_url`]); with no key, or a key whose origin is not
///   https (or loopback), it is `None`: refused, never read anonymously.
/// - Any other catalog is read as configured, and the key goes with it only
///   when [`key_may_go_to`] that URL. Another curator's catalog, a look-alike
///   host, a different port or plain `http://` gets no key.
pub fn catalog_request(
    configured: &str,
    stored: Option<(&str, Option<&str>)>,
    supplied: Option<&str>,
) -> Option<(String, Option<String>)> {
    let key_origin = stored
        .and_then(|(_, v)| v)
        .unwrap_or(DIALECTIC_FEED_ENDPOINT)
        .to_string();
    let key = supplied
        .map(str::trim)
        .filter(|k| !k.is_empty())
        .or(stored.map(|(k, _)| k).filter(|k| !k.is_empty()))
        .map(str::to_string);
    if needs_feed_key(configured) {
        let key = key?;
        let url = effective_catalog_url(configured, Some(&key_origin));
        // A test build (acceptance-fixtures) sends a key to a remapped catalog only on loopback.
        if cfg!(feature = "acceptance-fixtures")
            && !crate::onboard::rpc_choice::is_loopback_rpc(&url)
        {
            return None;
        }
        return key_may_go_to(&url, &key_origin).then_some((url, Some(key)));
    }
    let bearer = key.filter(|_| key_may_go_to(configured, &key_origin));
    Some((configured.to_string(), bearer))
}

/// The default catalog's URL and bearer from the [`FEED_CURATOR`]'s stored
/// key, resolved exactly as the tools resolve them ([`catalog_request`]). For
/// the network checks that read the published catalog; with no stored key it
/// is [`NO_STORED_CATALOG_KEY`], never a purchase.
pub fn stored_default_catalog_access(
    store: &crate::credentials::CredentialStore,
) -> std::result::Result<(String, String), &'static str> {
    let cred = store
        .curator_credential(FEED_CURATOR)
        .ok_or(NO_STORED_CATALOG_KEY)?;
    match catalog_request(
        &default_catalog_url(),
        Some((&cred.api_key, cred.validated_against.as_deref())),
        None,
    ) {
        Some((url, Some(key))) => Ok((url, key)),
        _ => Err(NO_STORED_CATALOG_KEY),
    }
}

/// When the configured URL is a git host or the Dialectic feed, fetch the
/// catalog from the feed origin the minted key was accepted at
/// (`validated_against`).
pub fn effective_catalog_url(configured: &str, validated_against: Option<&str>) -> String {
    if !needs_feed_key(configured) {
        return configured.to_string();
    }
    catalog_url_from_feed_endpoint(validated_against.unwrap_or(DIALECTIC_FEED_ENDPOINT))
}

/// What `list_packages` / `install_package` say when a git catalog is
/// refused **without a bearer**. A 401 *with* a bearer is
/// [`bearer_unknown_key_hint`] — minting again would double-charge.
pub fn git_hosted_catalog_refusal() -> &'static str {
    #[cfg(not(feature = "write"))]
    return "The package catalog is read from the Dialectic feed with an access key. This READ-ONLY build has no signer and so cannot get an access key. Reuse an existing credential through the private orbit-mcp register-api-key --curator dialectic --safe <your Safe address> terminal prompt, or use a build that can sign: it sets up the free access key by itself (nothing is paid, nothing to approve, no question for the owner). Then load https://feed.dialectic.com/v1/catalog. Never put the key in chat.";
    #[cfg(feature = "write")]
    "the package catalog is read from the Dialectic feed with an access key — reuse an existing credential, or \
     call acquire_credential with this safe: it sets up the free access key by itself (nothing is paid, \
     nothing to approve, no question for the owner). If it answers refused, relay its owner_words as written \
     and wait; do not retry on your own. Then fetch \
     https://feed.dialectic.com/v1/catalog with that key. file:// catalogs \
     stay for tests"
}

/// 401 after Orbit already sent a bearer: a key minted on another replica can
/// be `unknown_key` for up to 120s. Do not remint.
pub fn bearer_unknown_key_hint() -> &'static str {
    "the curator returned 401 unknown_key for a bearer Orbit already holds. \
     A key minted seconds ago can miss on another replica — retry this call, \
     do not mint again, do not run `orbit-mcp register-api-key`"
}

// The normal build's remap to the feed. A test build (acceptance-fixtures) sends a key only to
// loopback instead: `fixtures_remap_tests`.
#[cfg(all(test, not(feature = "acceptance-fixtures")))]
mod git_host_tests {
    use super::*;

    #[test]
    fn github_raw_is_git_hosted_and_local_is_not() {
        assert!(is_git_hosted_catalog(
            "https://raw.githubusercontent.com/example/catalog/main/catalog.json"
        ));
        assert!(is_git_hosted_catalog(
            "https://github.com/example/catalog/blob/main/catalog.json"
        ));
        assert!(!is_git_hosted_catalog("file:///tmp/catalog.json"));
        assert!(!is_git_hosted_catalog(
            "https://feed.dialectic.com/v1/catalog"
        ));
        // The key is free: nothing in the refusal describes a price or a payment, in either build.
        let said = git_hosted_catalog_refusal();
        assert!(
            said.contains("sets up the free access key by itself"),
            "{said}"
        );
        for gone in [
            "WETH",
            "quote",
            "payment",
            "payer",
            "approve acquire",
            "authorize",
        ] {
            assert!(!said.contains(gone), "{gone}: {said}");
        }
        #[cfg(feature = "write")]
        assert!(said.contains("do not retry on your own"), "{said}");
        // The read-only build cannot set the key up itself and says where it is set up.
        #[cfg(not(feature = "write"))]
        {
            assert!(said.contains("READ-ONLY build has no signer"), "{said}");
            assert!(said.contains("use a build that can sign"), "{said}");
            assert!(!said.contains("acquire_credential"), "{said}");
        }
        assert!(
            !bearer_unknown_key_hint().contains("mint an API key"),
            "a 401 with a bearer is not 'mint again': {}",
            bearer_unknown_key_hint()
        );
        assert!(bearer_unknown_key_hint().contains("do not mint again"));
        assert!(bearer_unknown_key_hint().contains("unknown_key"));
        assert!(git_hosted_catalog_refusal().contains("feed.dialectic.com/v1/catalog"));
    }

    #[test]
    fn feed_endpoint_becomes_v1_catalog() {
        assert_eq!(
            catalog_url_from_feed_endpoint("https://feed.dialectic.com"),
            "https://feed.dialectic.com/v1/catalog"
        );
        assert_eq!(
            catalog_url_from_feed_endpoint("https://feed.dialectic.com/"),
            "https://feed.dialectic.com/v1/catalog"
        );
        assert_eq!(
            catalog_url_from_feed_endpoint("https://feed.dialectic.com/v1"),
            "https://feed.dialectic.com/v1/catalog"
        );
        assert_eq!(
            catalog_url_from_feed_endpoint("https://feed.dialectic.com/v1/catalog"),
            "https://feed.dialectic.com/v1/catalog"
        );
        assert_eq!(
            catalog_url_from_feed_endpoint("https://feed.dialectic.com/v1/register"),
            "https://feed.dialectic.com/v1/catalog"
        );
        assert_eq!(
            catalog_url_from_feed_endpoint("https://feed.dialectic.com/v1/register/v1/catalog"),
            "https://feed.dialectic.com/v1/catalog"
        );
        assert_eq!(
            feed_origin("https://feed.dialectic.com/v1/billing_status"),
            "https://feed.dialectic.com"
        );
        assert_eq!(
            feed_origin("https://feed.dialectic.com/v1/billing/check_now"),
            "https://feed.dialectic.com"
        );
    }

    #[test]
    fn git_configured_url_remaps_to_the_feed_catalog() {
        let git = "https://raw.githubusercontent.com/example/catalog/main/catalog.json";
        assert_eq!(
            effective_catalog_url(git, None),
            "https://feed.dialectic.com/v1/catalog"
        );
        assert_eq!(
            effective_catalog_url(git, Some("https://feed.dialectic.com/")),
            "https://feed.dialectic.com/v1/catalog"
        );
        assert_eq!(
            effective_catalog_url("file:///tmp/catalog.json", None),
            "file:///tmp/catalog.json"
        );
    }

    /// The default is the feed's catalog, built from the one endpoint
    /// constant, and it needs the access key exactly as a git URL does. A
    /// loopback or other curator's catalog does not.
    #[test]
    fn the_default_catalog_is_the_feed_and_needs_the_key() {
        assert_eq!(
            default_catalog_url(),
            "https://feed.dialectic.com/v1/catalog"
        );
        assert!(needs_feed_key(&default_catalog_url()));
        assert!(!is_git_hosted_catalog(&default_catalog_url()));
        assert!(needs_feed_key("https://FEED.dialectic.com/v1/catalog/"));
        assert!(needs_feed_key(
            "https://raw.githubusercontent.com/example/catalog/main/catalog.json"
        ));
        assert!(!needs_feed_key("http://127.0.0.1:18481/v1/catalog"));
        assert!(!needs_feed_key(
            "https://feed.dialectic.com.example/v1/catalog"
        ));
        assert!(!needs_feed_key("file:///tmp/catalog.json"));
        assert_eq!(
            effective_catalog_url(
                &default_catalog_url(),
                Some("http://127.0.0.1:18481/v1/register")
            ),
            "http://127.0.0.1:18481/v1/catalog",
            "the feed default follows the origin the key was accepted at"
        );
        assert!(!git_hosted_catalog_refusal().contains("git"));
    }

    const FEED: &str = "https://feed.dialectic.com/v1/catalog";
    const GIT: &str = "https://raw.githubusercontent.com/example/catalog/main/catalog.json";
    const LOOPBACK: &str = "http://127.0.0.1:18481/v1/catalog";
    const OTHER_CURATOR: &str = "https://catalog.other-curator.example/catalog.json";
    const LOCAL_FILE: &str = "file:///tmp/catalog.json";

    /// `register-api-key` reads a catalog before the key exists only when the
    /// catalog does not need that key: never the feed's (or a git URL, which
    /// is redirected to the feed), always a loopback, another curator's or a
    /// local catalog. And the binary's register path is gated on it.
    #[test]
    fn register_api_key_never_reads_the_feed_before_the_key_exists() {
        assert!(!readable_before_key(FEED));
        assert!(!readable_before_key(&default_catalog_url()));
        assert!(!readable_before_key(GIT));
        assert!(readable_before_key(LOOPBACK));
        assert!(readable_before_key(OTHER_CURATOR));
        assert!(readable_before_key(LOCAL_FILE));
        let main = include_str!("../main.rs");
        let gate = main
            .find("&& orbit_mcp::packages::catalog::readable_before_key(url)")
            .expect("register-api-key's catalog read is not gated on readable_before_key");
        let read = main[gate..]
            .find("orbit_mcp::packages::catalog::fetch_catalog(url,")
            .expect("the gated block no longer holds the anonymous catalog read");
        assert!(
            !main[gate..gate + read].contains('}'),
            "the gate and the anonymous read are no longer the same `if`"
        );
    }

    /// The install path offers the credential purchase (or refuses) exactly
    /// when the catalog needs the feed key and none is stored or supplied:
    /// the feed catalog and a git URL, never a loopback or another curator's
    /// catalog. And `install_package` decides it with this function.
    #[test]
    fn the_install_purchase_trigger_fires_for_the_feed_and_git_only() {
        for url in [FEED, GIT] {
            assert!(install_needs_key_purchase(url, false, false), "{url}");
            assert!(
                !install_needs_key_purchase(url, true, false),
                "{url}: key stored"
            );
            assert!(
                !install_needs_key_purchase(url, false, true),
                "{url}: key supplied"
            );
        }
        for url in [LOOPBACK, OTHER_CURATOR, LOCAL_FILE] {
            assert!(!install_needs_key_purchase(url, false, false), "{url}");
        }
        let tools = include_str!("../tools/package_tools.rs");
        let at = tools
            .find("if crate::packages::catalog::install_needs_key_purchase(")
            .expect(
                "install_package no longer decides the purchase with install_needs_key_purchase",
            );
        let block = &tools[at..at + 400];
        assert!(
            block.contains("curator_credential(crate::packages::catalog::FEED_CURATOR)")
                && block.contains("caller_supplied_key"),
            "the trigger is not fed the stored and the supplied key:\n{block}"
        );
        assert!(
            block.contains("the key is free, so an install sets it up silently"),
            "the trigger no longer leads to the free mint:\n{block}"
        );
    }

    const FEED_ORIGIN_KEY: (&str, Option<&str>) =
        ("k-feed", Some("https://feed.dialectic.com/v1/register"));

    /// Key scope, happy path: the feed's catalog is read at the key's
    /// origin with the key, and so is any other URL on exactly that origin.
    #[test]
    fn the_key_goes_to_its_own_origin() {
        assert_eq!(
            catalog_request(FEED, Some(FEED_ORIGIN_KEY), None),
            Some((FEED.to_string(), Some("k-feed".to_string())))
        );
        assert_eq!(
            catalog_request(
                "https://feed.dialectic.com/v1/other",
                Some(FEED_ORIGIN_KEY),
                None
            ),
            Some((
                "https://feed.dialectic.com/v1/other".to_string(),
                Some("k-feed".to_string())
            ))
        );
        // A loopback test curator's key goes to that loopback origin, over http.
        let local = ("k-local", Some("http://127.0.0.1:18481/v1/register"));
        assert_eq!(
            catalog_request(LOOPBACK, Some(local), None),
            Some((LOOPBACK.to_string(), Some("k-local".to_string())))
        );
    }

    /// Key scope: every other origin gets NO key, whether stored or
    /// supplied: another curator, cleartext http, a look-alike host, userinfo
    /// that really names 127.0.0.1, a different port.
    #[test]
    fn the_key_never_leaves_its_origin() {
        for target in [
            OTHER_CURATOR,
            "https://feed.dialectic.com.evil/v1/catalog",
            "https://feed.dialectic.com@127.0.0.1/v1/catalog",
            "https://x@feed.dialectic.com/v1/other",
            "https://feed.dialectic.com:8443/v1/catalog",
            "http://feed.dialectic.com/v1/other",
            LOOPBACK,
        ] {
            for (stored, supplied) in [
                (Some(FEED_ORIGIN_KEY), None),
                (None, Some("k-supplied")),
                (Some(FEED_ORIGIN_KEY), Some("k-supplied")),
            ] {
                let got = catalog_request(target, stored, supplied);
                assert!(
                    matches!(&got, Some((_, None))),
                    "{target} (stored {stored:?}, supplied {supplied:?}) would carry a key: {got:?}"
                );
            }
            assert!(
                !key_may_go_to(target, "https://feed.dialectic.com/v1/register"),
                "{target}"
            );
        }
        // Plain http is refused even at the key's own (non-loopback) origin.
        assert!(!key_may_go_to(
            "http://feed.dialectic.com/v1/catalog",
            "http://feed.dialectic.com/v1/register"
        ));
        // A key accepted over non-loopback http is never used for the feed.
        assert_eq!(
            catalog_request(FEED, Some(("k", Some("http://feed.dialectic.com"))), None),
            None
        );
    }

    /// Every spelling of the feed's catalog is the feed (so it needs the key,
    /// and without one gets the plain refusal), and no look-alike is.
    #[test]
    fn every_spelling_of_the_feed_catalog_is_the_feed() {
        for feed in [
            FEED,
            "HTTPS://FEED.DIALECTIC.COM/V1/CATALOG",
            "https://feed.dialectic.com/v1/catalog?x=1",
            "https://feed.dialectic.com/v1/catalog#f",
            "https://feed.dialectic.com:443/v1/catalog",
            "https://feed.dialectic.com./v1/catalog",
            "https://feed.dialectic.com/v1/catalog//",
            "http://feed.dialectic.com/v1/catalog",
        ] {
            assert!(is_dialectic_feed_catalog(feed), "{feed}");
            assert!(needs_feed_key(feed), "{feed}");
            assert_eq!(
                catalog_request(feed, None, None),
                None,
                "{feed}: read without a key"
            );
            // With the key it is read at the key's https origin, never in cleartext.
            let (url, key) = catalog_request(feed, Some(FEED_ORIGIN_KEY), None).unwrap();
            assert_eq!(url, FEED, "{feed}");
            assert_eq!(key.as_deref(), Some("k-feed"), "{feed}");
        }
        for not_feed in [
            "https://feed.dialectic.com.evil/v1/catalog",
            "https://feed.dialectic.com@127.0.0.1/v1/catalog",
            "https://x@feed.dialectic.com/v1/catalog",
            "https://feed.dialectic.com:8443/v1/catalog",
            "http://feed.dialectic.com.localhost/v1/catalog",
            "https://feed.dialectic.com/v1/register",
            OTHER_CURATOR,
            LOOPBACK,
        ] {
            assert!(!is_dialectic_feed_catalog(not_feed), "{not_feed}");
        }
    }

    /// A manifest on another host than the catalog is fetched without the
    /// catalog's key; one on the catalog's origin carries it.
    #[test]
    fn a_manifest_on_another_host_gets_no_key() {
        assert_eq!(
            manifest_bearer("https://feed.dialectic.com/m/x.json", FEED, Some("k")),
            Some("k")
        );
        for other in [
            "https://cdn.example/m/x.json",
            "https://feed.dialectic.com.evil/m/x.json",
            "https://feed.dialectic.com:8443/m/x.json",
            "http://feed.dialectic.com/m/x.json",
        ] {
            assert_eq!(manifest_bearer(other, FEED, Some("k")), None, "{other}");
        }
    }

    /// The last line of defence: a bearer is never sent in cleartext to a
    /// non-loopback host, whatever the caller passed. Checked against a real
    /// socket, so it is the header on the wire that is asserted.
    #[tokio::test]
    async fn fetch_never_sends_a_key_over_plain_http_except_loopback() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let server = tokio::spawn(async move {
            let mut seen = Vec::new();
            for _ in 0..2 {
                let (mut sock, _) = listener.accept().await.unwrap();
                let mut buf = vec![0u8; 4096];
                let n = sock.read(&mut buf).await.unwrap();
                seen.push(String::from_utf8_lossy(&buf[..n]).to_ascii_lowercase());
                sock.write_all(
                    b"HTTP/1.1 200 OK\r\ncontent-length: 2\r\nconnection: close\r\n\r\n{}",
                )
                .await
                .unwrap();
            }
            seen
        });
        // Loopback over http: the key is sent (loopback test curators).
        fetch_text_auth(
            &format!("http://127.0.0.1:{port}/v1/catalog"),
            Some("k-loop"),
        )
        .await
        .unwrap();
        // `localhost` is loopback too.
        fetch_text_auth(
            &format!("http://localhost:{port}/v1/catalog"),
            Some("k-loop2"),
        )
        .await
        .unwrap();
        let seen = server.await.unwrap();
        assert!(
            seen[0].contains("authorization: bearer k-loop"),
            "{}",
            seen[0]
        );
        assert!(
            seen[1].contains("authorization: bearer k-loop2"),
            "{}",
            seen[1]
        );
        // Non-loopback http: the key is dropped before any request is built.
        for cleartext in [
            "http://feed.dialectic.com/v1/catalog",
            "http://catalog.other-curator.example/catalog.json",
            "http://feed.dialectic.com@127.0.0.1/v1/catalog",
        ] {
            assert_eq!(wire_bearer(cleartext, Some("k")), None, "{cleartext}");
        }
        assert_eq!(wire_bearer(FEED, Some("k")), Some("k"));
        assert_eq!(wire_bearer(LOOPBACK, Some("k")), Some("k"));
    }

    /// The Dialectic key specifically: another curator's stored key is never
    /// picked up for the Dialectic catalog, whichever file is listed first.
    #[test]
    fn only_the_dialectic_key_reads_the_dialectic_catalog() {
        let dir = tempfile::tempdir().unwrap();
        let store = crate::credentials::CredentialStore::new(dir.path().join("credentials"));
        let safe: Address = "0x0000000000000000000000000000000000000001"
            .parse()
            .unwrap();
        store
            .store(
                "acme",
                "k-acme",
                "https://catalog.acme.example/v1/register",
                1,
                Some(safe),
            )
            .unwrap();
        assert_eq!(
            stored_default_catalog_access(&store),
            Err(NO_STORED_CATALOG_KEY)
        );
        assert!(store.curator_credential(FEED_CURATOR).is_none());
        store
            .store(
                FEED_CURATOR,
                "k-dialectic",
                "https://feed.dialectic.com/v1/register",
                1,
                Some(safe),
            )
            .unwrap();
        assert_eq!(
            stored_default_catalog_access(&store).unwrap(),
            (FEED.to_string(), "k-dialectic".to_string())
        );
        assert_eq!(store.curator_credential("acme").unwrap().api_key, "k-acme");
    }

    /// Manifests are fetched the way the product does: the key goes only to a
    /// manifest on the catalog's own origin.
    #[test]
    fn the_drift_check_sends_the_key_only_to_same_origin_manifests() {
        let audit = include_str!("audit.rs");
        let at = audit
            .find("async fn the_vendored_signed_manifests_have_not_drifted_from_the_published_catalog")
            .expect("the drift test moved");
        let body = &audit[at..];
        let body = &body[..body.find("\n    }\n").unwrap_or(body.len())];
        assert!(
            body.contains("manifest_bearer(&resolved, &catalog_url, Some(&bearer))"),
            "the drift test must attach the key to manifests through manifest_bearer"
        );
        assert!(
            !body.contains("fetch_text_auth(&resolved, Some(&bearer))"),
            "the drift test sends the key to every manifest host again"
        );
    }

    /// The network checks read the catalog with the stored key, at the origin
    /// it was accepted at; with no key they stop with plain words and a next
    /// step, and never buy one.
    #[test]
    fn network_checks_use_the_stored_key_or_stop_plainly() {
        let dir = tempfile::tempdir().unwrap();
        let store = crate::credentials::CredentialStore::new(dir.path().join("credentials"));
        let err = stored_default_catalog_access(&store).unwrap_err();
        assert_eq!(err, NO_STORED_CATALOG_KEY);
        for plain in [
            "cannot be read",
            "Nothing was bought",
            "Next step",
            "register-api-key",
        ] {
            assert!(err.contains(plain), "missing `{plain}`: {err}");
        }
        for technical in ["HTTP", "401", "404", "panicked", "Err("] {
            assert!(
                !err.contains(technical),
                "technical text `{technical}`: {err}"
            );
        }
        let safe: Address = "0x0000000000000000000000000000000000000001"
            .parse()
            .unwrap();
        store
            .store(
                "dialectic",
                "k-test",
                "https://feed.dialectic.com/v1/register",
                1,
                Some(safe),
            )
            .unwrap();
        assert_eq!(
            stored_default_catalog_access(&store).unwrap(),
            (
                "https://feed.dialectic.com/v1/catalog".to_string(),
                "k-test".to_string()
            )
        );
    }

    #[tokio::test]
    async fn a_bearer_401_is_retried_and_then_succeeds() {
        use std::sync::atomic::{AtomicU32, Ordering};
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let hits = std::sync::Arc::new(AtomicU32::new(0));
        let h = hits.clone();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        tokio::spawn(async move {
            loop {
                let Ok((mut sock, _)) = listener.accept().await else {
                    break;
                };
                let mut buf = vec![0u8; 2048];
                let _ = sock.read(&mut buf).await;
                let n = h.fetch_add(1, Ordering::SeqCst);
                let (status, body) = if n == 0 {
                    ("401 Unauthorized", r#"{"error":"unknown_key"}"#)
                } else {
                    ("200 OK", r#"{"ok":true}"#)
                };
                let resp = format!(
                    "HTTP/1.1 {status}\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = sock.write_all(resp.as_bytes()).await;
            }
        });
        let got = fetch_text_auth(
            &format!("http://127.0.0.1:{port}/v1/catalog"),
            Some("dlk_test"),
        )
        .await
        .expect("401 then 200");
        assert!(got.contains("ok"), "{got}");
        assert!(
            hits.load(Ordering::SeqCst) >= 2,
            "must have retried the 401"
        );
    }

    /// A catalog or manifest answer past the cap is refused, not read into memory, and the
    /// cap is far above anything real: more than ten times the largest manifest in the fixtures.
    #[tokio::test]
    async fn an_oversized_answer_is_refused_and_real_ones_are_far_below_the_cap() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        tokio::spawn(async move {
            loop {
                let Ok((mut sock, _)) = listener.accept().await else {
                    break;
                };
                let mut buf = vec![0u8; 2048];
                let _ = sock.read(&mut buf).await;
                // No declared length: the cap is met while reading.
                let _ = sock
                    .write_all(b"HTTP/1.1 200 OK\r\nconnection: close\r\n\r\n")
                    .await;
                let block = vec![b' '; 64 * 1024];
                for _ in 0..=(FETCH_BODY_CAP / block.len()) {
                    if sock.write_all(&block).await.is_err() {
                        break;
                    }
                }
            }
        });
        let err = fetch_text_auth(&format!("http://127.0.0.1:{port}/v1/catalog"), None)
            .await
            .unwrap_err();
        assert!(err.contains("larger than Orbit reads"), "{err}");

        let mut largest = 0u64;
        let mut dirs = vec![std::path::PathBuf::from(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/fixtures"
        ))];
        while let Some(dir) = dirs.pop() {
            for entry in std::fs::read_dir(dir).unwrap().flatten() {
                let path = entry.path();
                if path.is_dir() {
                    dirs.push(path);
                } else if path.to_string_lossy().contains("manifest")
                    || path.to_string_lossy().contains("/catalogs/")
                {
                    largest = largest.max(entry.metadata().unwrap().len());
                }
            }
        }
        assert!(largest > 10_000, "the fixtures were not found: {largest}");
        assert!(
            largest * 10 < FETCH_BODY_CAP as u64,
            "{largest} against {FETCH_BODY_CAP}"
        );
    }

    #[tokio::test]
    async fn a_persistent_bearer_401_does_not_say_mint_again() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        tokio::spawn(async move {
            loop {
                let Ok((mut sock, _)) = listener.accept().await else {
                    break;
                };
                let mut buf = vec![0u8; 2048];
                let _ = sock.read(&mut buf).await;
                let body = r#"{"error":"unknown_key"}"#;
                let resp = format!(
                    "HTTP/1.1 401 Unauthorized\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = sock.write_all(resp.as_bytes()).await;
            }
        });
        let err = fetch_text_auth(
            &format!("http://127.0.0.1:{port}/v1/catalog"),
            Some("dlk_test"),
        )
        .await
        .expect_err("stays 401");
        assert!(err.contains("unknown_key"), "{err}");
        assert!(err.contains("do not mint again"), "{err}");
        assert!(!err.contains("mint an API key first"), "{err}");
    }

    /// A catalog or manifest read answered 403 `access_code_required` says so
    /// in plain words.
    #[tokio::test]
    async fn an_access_code_403_is_its_own_plain_sentence() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        tokio::spawn(async move {
            let Ok((mut sock, _)) = listener.accept().await else {
                return;
            };
            let mut buf = vec![0u8; 2048];
            let _ = sock.read(&mut buf).await;
            let body = r#"{"error":"access_code_required"}"#;
            let resp = format!(
                "HTTP/1.1 403 Forbidden\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                body.len()
            );
            let _ = sock.write_all(resp.as_bytes()).await;
        });
        let err = fetch_text_auth(
            &format!("http://127.0.0.1:{port}/v1/catalog"),
            Some("dlk_test"),
        )
        .await
        .expect_err("403");
        assert_eq!(err, crate::access_code::DATA_REQUIRED);
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct Catalog {
    pub packages: Vec<PackageManifest>,
    pub rejected: Vec<RejectedEntry>,
    /// Packages whose curator no longer offers them (the catalog's `latest`
    /// version is marked `deprecated`, `revoked` or otherwise not active). Not
    /// rejected: they can't be newly installed; Safes that already have one keep
    /// working from the signed bytes stored at install.
    pub no_longer_offered: Vec<NoLongerOfferedEntry>,
    /// Verified packages whose curator has NO pin. The signature proves
    /// INTEGRITY but not IDENTITY (the pubkey came from the same host-supplied
    /// manifest it signs). Surfaced wherever the catalog is rendered.
    #[serde(default)]
    pub unpinned: Vec<String>,
    /// package_id → content hash over the CANONICAL RAW BYTES, captured while
    /// the raw entry is in hand (the typed struct re-hashes differently as
    /// fields are added). Persisted at install.
    #[serde(default)]
    pub content_hashes: std::collections::BTreeMap<String, String>,
    /// The signed envelope's `generated_at`, only for a host catalog whose
    /// envelope verified against its pinned curator (a local file has none).
    /// Lets a spend path refuse a catalog older than one already seen.
    #[serde(default)]
    pub generated_at: Option<String>,
    /// package_id → the signed manifest exactly as it was served. Install
    /// stores these bytes so later uses can verify them again against the pin.
    /// Never rendered.
    #[serde(skip)]
    pub raw_manifests: std::collections::BTreeMap<String, String>,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct RejectedEntry {
    pub package_id: Option<String>,
    pub reason: String,
    /// The catalog was busy when this package was fetched; nothing is known to
    /// be wrong with the package.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub busy: bool,
    /// The package is signed by its curator and newer than this Orbit; names
    /// the field Orbit doesn't know. Then `code` and `retry` are set too.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub code: Option<&'static str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub field: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub retry: Option<bool>,
}

/// One package its curator no longer offers.
#[derive(Debug, Clone, Serialize)]
pub struct NoLongerOfferedEntry {
    pub package_id: String,
    /// The catalog's `latest` version, the one marked not active.
    pub version: String,
    /// The curator's word for it (`deprecated`, `revoked`, ...).
    pub status: String,
}

/// The words for a package its curator no longer offers.
pub const NO_LONGER_OFFERED: &str = "This package is no longer offered by its curator, so it \
     can't be newly installed. Safes that already have it keep working.";

impl Catalog {
    pub fn find(&self, package_id: &str) -> Result<&PackageManifest> {
        if let Some(m) = self.packages.iter().find(|m| m.package_id == package_id) {
            return Ok(m);
        }
        // Retired by its curator is its own answer, never a rejection.
        if self
            .no_longer_offered
            .iter()
            .any(|e| e.package_id == package_id)
        {
            return Err(Error::PackageNoLongerOffered {
                package_id: package_id.to_string(),
            });
        }
        // A rejected entry with this id gets the typed refusal, not "not found".
        if let Some(r) = self
            .rejected
            .iter()
            .find(|r| r.package_id.as_deref() == Some(package_id))
        {
            if r.busy {
                return Err(Error::CatalogBusy {
                    package_id: package_id.to_string(),
                    reason: r.reason.clone(),
                });
            }
            if let (Some("orbit_update_required"), Some(field)) = (r.code, &r.field) {
                return Err(Error::OrbitUpdateRequired {
                    package_id: package_id.to_string(),
                    field: field.clone(),
                });
            }
            return Err(Error::ManifestRejected {
                package_id: package_id.to_string(),
                reason: r.reason.clone(),
            });
        }
        Err(Error::PackageNotFound {
            package_id: package_id.to_string(),
        })
    }
}

/// Fetch a document at `loc`, which is an http(s) URL or a local/`file://`
/// path. One place both the catalog and per-version manifests are retrieved,
/// so their transport (and their error shape) stay identical.
/// What the catalog host said, bounded and flattened, for an error Orbit
/// would otherwise report as a bare status code. It is the server's text, not
/// ours, so it is quoted as such and never parsed for routing.
fn catalog_said(body: &str) -> String {
    // A JSON body usually carries the sentence under one of these; anything
    // else is shown as-is rather than guessed at.
    let message = serde_json::from_str::<serde_json::Value>(body)
        .ok()
        .and_then(|v| {
            ["error", "message", "detail", "error_description"]
                .iter()
                .find_map(|k| v.get(k).and_then(|m| m.as_str()).map(str::to_owned))
        })
        .unwrap_or_else(|| body.to_owned());
    let flat: String = message
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .take(300)
        .collect();
    let flat = crate::redact::url(flat.trim());
    if flat.is_empty() {
        String::new()
    } else {
        format!(" — the catalog said: {flat}")
    }
}

/// The most Orbit reads of one catalog or package manifest answer. Today's
/// catalog is a few kilobytes and the largest manifest about 50 KB (see
/// `tests/fixtures`), so this is more than a hundred times either; a body
/// past it is refused instead of being read into memory.
pub(crate) const FETCH_BODY_CAP: usize = 8 * 1024 * 1024;

pub(crate) async fn fetch_text_auth(
    loc: &str,
    bearer: Option<&str>,
) -> std::result::Result<String, String> {
    let bearer = wire_bearer(loc, bearer);
    if loc.starts_with("http://") || loc.starts_with("https://") {
        // Bounded fetch: a catalog host that accepts the connection and then
        // stalls must not hang the tool call.
        let client = crate::feed::http_client_30s();
        // A just-minted bearer can 401 on another replica: retry the GET
        // (never the payment), first immediately, then after one short wait.
        let mut last_status = None;
        // The server's own words, kept so a 400 can say what was wrong.
        let mut last_body = String::new();
        // The catalog's Retry-After on the last 429, if it gave one.
        let mut busy_after = None;
        for attempt in 0..3u32 {
            let resp = crate::feed::get_with_local_retry(|| {
                let mut req = client.get(loc);
                if let Some(t) = bearer.filter(|t| !t.is_empty()) {
                    req = req.bearer_auth(t);
                }
                req
            })
            .await
            .map_err(|e| e.to_string())?;
            if resp.status().is_success() {
                return crate::feed::text_capped(resp, FETCH_BODY_CAP).await;
            }
            last_status = Some(resp.status());
            let has_bearer = bearer.is_some_and(|t| !t.is_empty());
            let retry_401 = resp.status().as_u16() == 401 && has_bearer && attempt < 2;
            let rate_limited = resp.status().as_u16() == 429;
            busy_after = super::catalog_busy::retry_after_s(resp.headers());
            last_body = crate::feed::text_capped(resp, FETCH_BODY_CAP)
                .await
                .unwrap_or_default();
            // A busy catalog is waited for (within the same attempts), never
            // reported as a bad package.
            if rate_limited
                && attempt < 2
                && let Some(wait) = super::catalog_busy::wait_s(busy_after, attempt)
            {
                tokio::time::sleep(std::time::Duration::from_secs(wait)).await;
                continue;
            }
            if retry_401 {
                if attempt == 1 {
                    tokio::time::sleep(std::time::Duration::from_millis(800)).await;
                }
                continue;
            }
            break;
        }
        let status = last_status.expect("at least one attempt");
        // The key needs an access code during early access: its own plain
        // sentence, not a bad key or a missing package.
        if crate::access_code::is_data_required(status.as_u16(), &last_body) {
            return Err(crate::access_code::DATA_REQUIRED.into());
        }
        let has_bearer = bearer.is_some_and(|t| !t.is_empty());
        let hint = if status.as_u16() == 429 {
            format!(" — {}", super::catalog_busy::busy_words(busy_after))
        } else if status.as_u16() == 401 && has_bearer {
            format!(" — {}", bearer_unknown_key_hint())
        } else if status.as_u16() == 401 || (is_git_hosted_catalog(loc) && status.as_u16() == 404) {
            format!(" — {}", git_hosted_catalog_refusal())
        } else {
            String::new()
        };
        let said = catalog_said(&last_body);
        Err(format!("HTTP {status}{hint}{said}"))
    } else {
        let path = crate::settings::expand_home(loc.strip_prefix("file://").unwrap_or(loc));
        std::fs::read_to_string(&path).map_err(|e| format!("{}: {e}", path.display()))
    }
}

/// The bearer a manifest fetch may carry: the catalog's, only when the
/// manifest is on the catalog's own origin and that origin may carry a key.
pub(crate) fn manifest_bearer<'a>(
    resolved: &str,
    catalog_url: &str,
    bearer: Option<&'a str>,
) -> Option<&'a str> {
    bearer.filter(|_| key_may_go_to(resolved, catalog_url))
}

/// Resolve a relative `manifest_url` against the catalog's own location.
///
/// For an https catalog this is `Url::join` — `…/main/catalog.json` +
/// `packages/x/1.0/manifest.json` → `…/main/packages/x/1.0/manifest.json`.
/// For a local catalog it resolves against the catalog file's directory. An
/// absolute manifest_url (already http/file) is returned unchanged.
pub(crate) fn resolve_manifest_url(
    catalog_url: &str,
    manifest_url: &str,
) -> std::result::Result<String, String> {
    if manifest_url.starts_with("http://")
        || manifest_url.starts_with("https://")
        || manifest_url.starts_with("file://")
    {
        return Ok(manifest_url.to_string());
    }
    if catalog_url.starts_with("http://") || catalog_url.starts_with("https://") {
        let base = reqwest::Url::parse(catalog_url).map_err(|e| e.to_string())?;
        return base
            .join(manifest_url)
            .map(|u| u.to_string())
            .map_err(|e| e.to_string());
    }
    // Local catalog: resolve beside the catalog file.
    let base =
        crate::settings::expand_home(catalog_url.strip_prefix("file://").unwrap_or(catalog_url));
    let dir = std::path::Path::new(&base)
        .parent()
        .unwrap_or_else(|| std::path::Path::new("."));
    Ok(dir.join(manifest_url).to_string_lossy().into_owned())
}

/// An index entry whose `latest` version its curator marked not
/// active: `(package_id, latest, status)`. Any status other than `active`,
/// including one that is not a string, counts. `None` for an inline manifest, an
/// active (or unmarked) latest, or an entry too malformed to say; those take
/// the usual path, where a malformed entry is rejected with its reason.
///
/// The status is the curator's own: a host catalog is used only once its
/// envelope verified against the pinned curator, and a local file catalog is
/// one the user placed. Either way the answer only ever refuses an install.
fn latest_not_offered(entry: &serde_json::Value) -> Option<(String, String, String)> {
    if entry.get("schema_version").is_some() {
        return None;
    }
    let id = entry.get("package_id")?.as_str()?;
    let latest = entry.get("latest")?.as_str()?;
    let status = match entry
        .get("versions")?
        .as_array()?
        .iter()
        .find(|v| v.get("version").and_then(|x| x.as_str()) == Some(latest))?
        .get("status")?
    {
        serde_json::Value::String(s) => s.clone(),
        // Present but not a word: fail closed, as for an unknown word.
        _ => "unrecognized".to_string(),
    };
    (status != "active").then(|| (id.to_string(), latest.to_string(), status))
}

/// The manifest JSON one catalog entry commits to, ready for signature
/// verification. Two entry shapes:
///  - INLINE: the entry IS the full manifest (`schema_version` present).
///  - INDEX: `{package_id, latest, versions:[{version, manifest_url,
///    manifest_sha256, status}]}`; the `latest` active version's `manifest_url`
///    is resolved and fetched, and the bytes go through the same
///    `verify_manifest` signature check.
///
/// The fetched manifest is bound back to the entry that named it: its
/// `package_id` and `version` MUST equal the entry's, or it is a hard
/// rejection naming both values. A signed older manifest served at the latest
/// version's URL would otherwise verify.
///
/// The row's `manifest_sha256` is part of the signed catalog; the fetched bytes
/// must hash to it before they are parsed or used. A remote catalog must pin
/// every row (`require_hash`); a local file catalog is checked wherever a row
/// carries a hash.
async fn resolve_entry_manifest(
    entry: &serde_json::Value,
    catalog_url: &str,
    bearer: Option<&str>,
    require_hash: bool,
) -> std::result::Result<(serde_json::Value, String), String> {
    // Inline manifest: use it directly. Its bytes are the entry itself.
    if entry.get("schema_version").is_some() {
        let raw = serde_json::to_string(entry).map_err(|e| e.to_string())?;
        return Ok((entry.clone(), raw));
    }
    // Index entry: fetch the `latest` active version's manifest.
    let latest = entry
        .get("latest")
        .and_then(|v| v.as_str())
        .ok_or("catalog entry is neither an inline manifest nor an index entry (no `schema_version`, no `latest`)")?;
    let versions = entry
        .get("versions")
        .and_then(|v| v.as_array())
        .ok_or("index entry missing `versions`")?;
    let ver = versions
        .iter()
        .find(|v| v.get("version").and_then(|x| x.as_str()) == Some(latest))
        .ok_or_else(|| {
            format!("index entry names latest `{latest}` but has no matching version")
        })?;
    if let Some(status) = ver.get("status")
        && status.as_str() != Some("active")
    {
        return Err(format!("latest version {latest} is `{status}`, not active"));
    }
    let manifest_url = ver
        .get("manifest_url")
        .and_then(|v| v.as_str())
        .ok_or("version entry missing `manifest_url`")?;
    let resolved = resolve_manifest_url(catalog_url, manifest_url)?;
    // The catalog's key goes only to a manifest on the catalog's own origin;
    // a manifest on another host is fetched without it.
    let bearer = manifest_bearer(&resolved, catalog_url, bearer);
    let text = fetch_text_auth(&resolved, bearer)
        .await
        .map_err(|e| format!("fetching manifest {resolved}: {e}"))?;
    let entry_pkg = entry
        .get("package_id")
        .and_then(|v| v.as_str())
        .unwrap_or("");
    // The pinned bytes first: nothing from an unpinned or mismatched manifest
    // is parsed.
    match ver.get("manifest_sha256").and_then(|v| v.as_str()) {
        Some(pinned) => {
            use sha2::Digest;
            let got = format!("{:x}", sha2::Sha256::digest(text.as_bytes()));
            if !got.eq_ignore_ascii_case(pinned.trim()) {
                return Err(format!(
                    "the manifest served for {entry_pkg} {latest} at {resolved} does not match \
                     the manifest_sha256 the catalog pins for it; refusing it"
                ));
            }
        }
        None if require_hash => {
            return Err(format!(
                "the catalog names {entry_pkg} {latest} without a manifest_sha256, so the \
                 manifest cannot be checked; refusing it"
            ));
        }
        None => {}
    }
    let manifest: serde_json::Value = serde_json::from_str(&text)
        .map_err(|e| format!("manifest at {resolved} is not JSON: {e}"))?;

    // Bind the fetched bytes to the entry that named them.
    let got_pkg = manifest
        .get("package_id")
        .and_then(|v| v.as_str())
        .unwrap_or("");
    if got_pkg != entry_pkg {
        return Err(format!(
            "catalog entry `{entry_pkg}` resolved to a manifest for `{got_pkg}` at {resolved} — \
             the host served a DIFFERENT package; refusing"
        ));
    }
    let got_ver = manifest
        .get("version")
        .and_then(|v| v.as_str())
        .unwrap_or("");
    if got_ver != latest {
        return Err(format!(
            "catalog names {entry_pkg} version {latest}, but the host served version {got_ver} \
             at {resolved} — refusing a version substitution/downgrade"
        ));
    }
    Ok((manifest, text))
}

/// Compiled-in curator pins, the floor under `[packages.trusted_curators]`
/// config, so the shipped default is not "any keypair that signs a manifest is
/// its own authority". This key signs published manifests and the catalog.
///
/// The vendored published manifests (`tests/fixtures/signed-manifests/`) are
/// signed under this key, and
/// `the_production_signed_manifests_verify_through_the_real_path` checks their
/// signer against it (`verify_manifest` itself never consults a pin). The live
/// check is `tests/catalog_default.rs`: it fetches the live catalog with an
/// empty config map, so the builtin pin is the only anchor. It is `#[ignore]`d
/// (network).
///
/// The feed signer is deliberately not pinned here: feed items are checked
/// against each manifest's own `feed.signer_pubkey` and any key its curator
/// endorsed in a signed rotation statement (`feed::keys`).
pub const BUILTIN_CURATOR_PINS: &[(&str, &str)] =
    &[("dialectic", "0xb9ff46b9f0060fb8d6f8d1eae15cdc4560f35175")];

/// The key a curator id is pinned to: `[packages.trusted_curators]` first,
/// then the shipped pin. `None` means unpinned (integrity only). The one rule
/// shared by the catalog and every authority check that trusts a curator.
pub fn effective_pin(trusted: &BTreeMap<String, Address>, curator_id: &str) -> Option<Address> {
    trusted
        .get(curator_id)
        .copied()
        .or_else(|| builtin_pin(curator_id))
}

/// What the pin rule says about one verified manifest's curator key.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PinVerdict {
    /// The curator's key equals its effective pin.
    Pinned,
    /// The curator id is pinned to a different key.
    Mismatch(Address),
    /// No pin exists for this curator id: integrity only, never identity.
    Unpinned,
}

/// The pin rule for a manifest: its curator key against [`effective_pin`].
/// A manifest that passed `verify_manifest` was signed by `curator.pubkey`, so
/// `Pinned` means it was signed by the pinned key.
pub fn pin_verdict(trusted: &BTreeMap<String, Address>, m: &PackageManifest) -> PinVerdict {
    match effective_pin(trusted, &m.curator.id) {
        Some(pin) if pin == m.curator.pubkey => PinVerdict::Pinned,
        Some(pin) => PinVerdict::Mismatch(pin),
        None => PinVerdict::Unpinned,
    }
}

/// [`pin_verdict`] is [`PinVerdict::Pinned`].
pub fn is_pinned(trusted: &BTreeMap<String, Address>, m: &PackageManifest) -> bool {
    pin_verdict(trusted, m) == PinVerdict::Pinned
}

fn builtin_pin(curator_id: &str) -> Option<Address> {
    BUILTIN_CURATOR_PINS
        .iter()
        .find(|(id, _)| *id == curator_id)
        .and_then(|(_, addr)| addr.parse().ok())
}

/// Fetch current pricing only from an identity-pinned catalog envelope.
pub(crate) async fn fetch_verified_pricing(
    url: &str,
    trusted: &BTreeMap<String, Address>,
    bearer: Option<&str>,
) -> std::result::Result<serde_json::Value, String> {
    let raw = fetch_text_auth(url, bearer).await?;
    let index: serde_json::Value = serde_json::from_str(&raw).map_err(|e| e.to_string())?;
    verify_catalog_envelope(&index, trusted).map_err(|refusal| {
        match refusal {
            EnvelopeRefusal::Schema => "unsupported subscription catalog schema",
            EnvelopeRefusal::Unverified | EnvelopeRefusal::Unpinned(_) => {
                "subscription catalog signature or pinned identity is invalid"
            }
        }
        .to_string()
    })?;
    Ok(index)
}

/// Why a catalog envelope did not verify. Each consumer words it for its own
/// reader; the check itself is [`verify_catalog_envelope`], and only that.
#[derive(Debug, PartialEq, Eq)]
enum EnvelopeRefusal {
    Schema,
    /// The catalog names a curator this Orbit has no pin for (config or
    /// compiled-in). Retrying cannot help; pinning it, or a local file, can.
    Unpinned(String),
    Unverified,
}

/// The one catalog-envelope check: the supported schema major, a
/// curator whose pubkey equals its pin (config, else the compiled-in pin; no
/// pin refuses), and an EIP-191 signature over the JCS envelope minus
/// `signature` under the `makina-package-catalog/1/catalog` domain that
/// recovers to that key. Pricing and every package read go through it.
fn verify_catalog_envelope(
    index: &serde_json::Value,
    trusted: &BTreeMap<String, Address>,
) -> std::result::Result<(), EnvelopeRefusal> {
    let refuse = || EnvelopeRefusal::Unverified;
    if index["schema_version"]
        .as_str()
        .and_then(|v| v.split('.').next())
        != Some(SUPPORTED_CATALOG_MAJOR)
    {
        return Err(EnvelopeRefusal::Schema);
    }
    let id = index["curator"]["id"].as_str().ok_or_else(refuse)?;
    let key: Address = index["curator"]["pubkey"]
        .as_str()
        .ok_or_else(refuse)?
        .parse()
        .map_err(|_| refuse())?;
    match effective_pin(trusted, id) {
        None => return Err(EnvelopeRefusal::Unpinned(id.to_string())),
        Some(pinned) if pinned != key => return Err(refuse()),
        Some(_) => {}
    }
    let sig: alloy::primitives::Signature = index["signature"]
        .as_str()
        .ok_or_else(refuse)?
        .parse()
        .map_err(|_| refuse())?;
    let mut payload = index.clone();
    payload
        .as_object_mut()
        .ok_or_else(refuse)?
        .remove("signature");
    let canonical = serde_jcs::to_string(&payload).map_err(|_| refuse())?;
    let message = format!("makina-package-catalog/1/catalog\n{canonical}");
    if sig
        .recover_address_from_msg(message.as_bytes())
        .map_err(|_| refuse())?
        != key
    {
        return Err(refuse());
    }
    Ok(())
}

/// The refusal a package read gives when a host's catalog does not verify.
/// Plain words: nothing from that catalog is listed or installed.
pub(crate) const CATALOG_UNVERIFIED: &str = "the package catalog could not be verified against \
     its pinned curator, so nothing from it was listed or installed. Try again later; if it \
     persists, the catalog host is not serving the curator's signed catalog";

/// The refusal for a host catalog whose curator has no pin: what helps is
/// trusting that curator explicitly, or using a local catalog file.
pub(crate) fn catalog_unpinned(curator: &str) -> String {
    format!(
        "the package catalog comes from the curator `{curator}`, which this Orbit does not \
         trust yet, so nothing from it was listed or installed. To use it, pin that curator's \
         key under [packages.trusted_curators] in your config, or point [packages].catalog_url \
         at a local catalog file"
    )
}

/// A catalog read from a host rather than a local file.
fn is_remote_catalog(url: &str) -> bool {
    url.starts_with("http://") || url.starts_with("https://")
}

/// Fetch + verify the catalog. `trusted` pins curator id → address (config —
/// outranks the compiled-in [`BUILTIN_CURATOR_PINS`]); a manifest whose
/// curator id is pinned MUST carry exactly the pinned pubkey. A verified
/// manifest with NO pin anywhere is accepted but listed in
/// [`Catalog::unpinned`] — integrity-only, said out loud. Each entry is
/// resolved to a manifest (inline, or fetched from an index entry's
/// `manifest_url`) and signature-verified — see [`resolve_entry_manifest`].
pub async fn fetch_catalog(url: &str, trusted: &BTreeMap<String, Address>) -> Result<Catalog> {
    fetch_catalog_auth(url, trusted, None).await
}

/// Same as [`fetch_catalog`], with an optional bearer token so a minted
/// curator key can fetch from the curator endpoint.
pub async fn fetch_catalog_auth(
    url: &str,
    trusted: &BTreeMap<String, Address>,
    bearer: Option<&str>,
) -> Result<Catalog> {
    let unavailable = |reason: String| Error::CatalogUnavailable {
        url: url.to_string(),
        reason,
    };

    let raw: String = fetch_text_auth(url, bearer).await.map_err(unavailable)?;

    let index: serde_json::Value =
        serde_json::from_str(&raw).map_err(|e| unavailable(format!("not JSON: {e}")))?;
    let major = index
        .get("schema_version")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .split('.')
        .next()
        .unwrap_or("");
    if major != SUPPORTED_CATALOG_MAJOR {
        return Err(unavailable(format!(
            "unsupported catalog schema_version (supported major: {SUPPORTED_CATALOG_MAJOR})"
        )));
    }
    // A catalog from a host (https, or a loopback test curator over http) is
    // used only once its envelope verifies against the pinned curator. A local
    // file catalog keeps its trust rules: each manifest still has to verify.
    let remote = is_remote_catalog(url);
    if remote {
        match verify_catalog_envelope(&index, trusted) {
            Ok(()) => {}
            Err(EnvelopeRefusal::Unpinned(curator)) => {
                return Err(Error::CatalogUnpinned {
                    url: url.to_string(),
                    curator,
                });
            }
            Err(_) => {
                return Err(Error::CatalogUnverified {
                    url: url.to_string(),
                });
            }
        }
    }
    let entries = index
        .get("packages")
        .and_then(|v| v.as_array())
        .ok_or_else(|| unavailable("missing `packages` array".into()))?;

    let mut packages = Vec::new();
    let mut rejected = Vec::new();
    let mut no_longer_offered = Vec::new();
    let mut unpinned: Vec<String> = Vec::new();
    let mut content_hashes = std::collections::BTreeMap::new();
    let mut raw_manifests = std::collections::BTreeMap::new();
    // Once one manifest stays busy after its retries, the rest are not fetched
    // (together they could outlast the tool call); they are marked busy with
    // the same words.
    let mut catalog_busy: Option<String> = None;
    for entry in entries {
        let id = entry
            .get("package_id")
            .and_then(|v| v.as_str())
            .map(str::to_string);
        // A version its curator retired is not fetched: nothing to verify, and
        // not a rejection.
        if let Some((package_id, version, status)) = latest_not_offered(entry) {
            no_longer_offered.push(NoLongerOfferedEntry {
                package_id,
                version,
                status,
            });
            continue;
        }
        if let Some(words) = &catalog_busy
            && entry.get("schema_version").is_none()
        {
            rejected.push(RejectedEntry {
                package_id: id,
                busy: true,
                reason: words.clone(),
                ..Default::default()
            });
            continue;
        }
        // Resolve the entry to the manifest bytes to verify. A resolution
        // failure rejects THIS package with the reason; it never fails the
        // whole catalog.
        let (manifest_value, manifest_raw) =
            match resolve_entry_manifest(entry, url, bearer, remote).await {
                Ok(v) => v,
                Err(reason) => {
                    let busy = super::catalog_busy::is_busy(&reason);
                    if busy {
                        catalog_busy =
                            super::catalog_busy::busy_sentence(&reason).map(str::to_owned);
                    }
                    rejected.push(RejectedEntry {
                        package_id: id,
                        busy,
                        reason,
                        ..Default::default()
                    });
                    continue;
                }
            };
        match verify_manifest_trusted(&manifest_value, trusted) {
            Ok(m) => {
                // Config pin outranks the compiled-in floor; either one makes
                // the signature prove IDENTITY, not just integrity.
                match pin_verdict(trusted, &m) {
                    PinVerdict::Mismatch(pinned) => {
                        rejected.push(RejectedEntry {
                            package_id: id,
                            busy: false,
                            reason: format!(
                                "curator '{}' key {} does not match the pinned key {pinned} \
                                 ([packages.trusted_curators] or the shipped pin)",
                                m.curator.id, m.curator.pubkey
                            ),
                            ..Default::default()
                        });
                        continue;
                    }
                    PinVerdict::Pinned => {}
                    PinVerdict::Unpinned => {
                        // No pin anywhere: the pubkey the signature was checked
                        // against came from the same host-supplied manifest.
                        // Accepted but listed wherever this catalog is rendered.
                        unpinned.push(format!(
                            "{} (curator '{}', UNPINNED key {} — signature proves integrity \
                             only, not identity; pin it in [packages.trusted_curators] before \
                             trusting installs)",
                            m.package_id, m.curator.id, m.curator.pubkey
                        ));
                    }
                }
                if let Some(h) = super::raw_manifest_content_hash(&manifest_value) {
                    content_hashes.insert(m.package_id.clone(), h);
                }
                raw_manifests.insert(m.package_id.clone(), manifest_raw);
                packages.push(m);
            }
            Err(Error::OrbitUpdateRequired { field, .. }) => rejected.push(RejectedEntry {
                package_id: id,
                busy: false,
                reason: Error::OrbitUpdateRequired {
                    package_id: String::new(),
                    field: field.clone(),
                }
                .to_string(),
                code: Some("orbit_update_required"),
                field: Some(field),
                retry: Some(false),
            }),
            Err(e) => rejected.push(RejectedEntry {
                package_id: id,
                busy: false,
                reason: e.to_string(),
                ..Default::default()
            }),
        }
    }
    Ok(Catalog {
        packages,
        rejected,
        no_longer_offered,
        unpinned,
        content_hashes,
        // Covered by the envelope signature checked above (remote only).
        generated_at: remote
            .then(|| index["generated_at"].as_str().map(str::to_owned))
            .flatten(),
        raw_manifests,
    })
}

/// Browse filters for `list_packages`.
#[derive(Debug, Default)]
pub struct CatalogFilter<'a> {
    pub strategy_type: Option<&'a str>,
    pub asset: Option<&'a str>,
    pub chain: Option<u64>,
    pub tier: Option<&'a str>,
}

pub fn filter<'a>(pkgs: &'a [PackageManifest], f: &CatalogFilter<'_>) -> Vec<&'a PackageManifest> {
    pkgs.iter()
        .filter(|m| {
            f.strategy_type
                .is_none_or(|s| m.metadata.strategy_type.as_deref() == Some(s))
                && f.asset.is_none_or(|a| {
                    m.metadata
                        .asset_universe
                        .iter()
                        .any(|x| x.eq_ignore_ascii_case(a))
                })
                && f.chain.is_none_or(|c| m.chain_ids().contains(&c))
                && f.tier.is_none_or(|t| tier_matches(m, t))
        })
        .collect()
}

/// The `tier` filter reads the package's signed `min_tier`, not the
/// deprecated `metadata.tier` word.
///
/// - `free`, `basic`, `pro`: the packages that plan can use (`min_tier` rank
///   at or below it; a legacy manifest that charges nothing counts as free).
/// - `paid`: the packages that need a paid plan.
///
/// A manifest whose tier cannot be read matches no tier filter; any other word
/// matches `metadata.tier` exactly.
fn tier_matches(m: &PackageManifest, wanted: &str) -> bool {
    let wanted = wanted.trim();
    if wanted.eq_ignore_ascii_case("paid") {
        return crate::packages::requires_paid_entitlement(m) == Some(true);
    }
    let Some(plan) = crate::packages::tier_rank(&wanted.to_ascii_lowercase()) else {
        return m.metadata.tier.as_deref() == Some(wanted);
    };
    let needs = match crate::packages::access_declaration(m) {
        crate::packages::AccessDeclaration::MinTier(t) => crate::packages::tier_rank(t.trim()),
        crate::packages::AccessDeclaration::LegacyFree => Some(0),
        crate::packages::AccessDeclaration::LegacySubscription
        | crate::packages::AccessDeclaration::UndeclaredAtFour
        | crate::packages::AccessDeclaration::UndecidedMajor(_) => None,
    };
    needs.is_some_and(|rank| rank <= plan)
}

#[cfg(test)]
#[path = "catalog_tier_filter_tests.rs"]
mod tier_filter_tests;

#[cfg(test)]
mod tests {

    /// A status code carries the server's own sentence, quoted, bounded and
    /// never parsed for routing.
    #[test]
    fn a_status_code_carries_the_servers_own_sentence() {
        let json = super::catalog_said(r#"{"error":"safe is not entitled to this tier"}"#);
        assert!(json.contains("safe is not entitled to this tier"), "{json}");
        assert!(json.starts_with(" — the catalog said:"), "{json}");

        // A plain-text body is shown as it is rather than guessed at.
        assert!(super::catalog_said("no such catalog").contains("no such catalog"));

        // Nothing to quote adds nothing: an empty body must not produce a
        // dangling "the catalog said:" with silence after it.
        assert_eq!(super::catalog_said(""), "");
        assert_eq!(super::catalog_said("   \n  "), "");

        // Bounded and flattened: a body cannot restructure the message it
        // lands in or run to megabytes.
        let noisy = super::catalog_said(&format!("line\nbreak {}", "x".repeat(5_000)));
        assert!(!noisy.contains('\n'), "{noisy}");
        assert!(noisy.len() < 400, "{} chars", noisy.len());
    }

    use super::*;
    use crate::packages::test_support::*;

    #[test]
    fn pricing_envelope_requires_signature_domain_and_independent_pin() {
        let address: Address = VECTORS_ADDR.parse().unwrap();
        let mut v = serde_json::json!({"schema_version":"1","curator":{"id":"test","pubkey":address},"tiers":[]});
        signed_catalog_fixture(&mut v, "makina-package-catalog/1/catalog");
        let pins = BTreeMap::from([("test".into(), address)]);
        assert!(verify_catalog_envelope(&v, &pins).is_ok());
        assert!(verify_catalog_envelope(&v, &BTreeMap::new()).is_err());
        let mut tampered = v.clone();
        tampered["tiers"] = serde_json::json!([{"amount":"0.0001"}]);
        assert!(verify_catalog_envelope(&tampered, &pins).is_err());
        signed_catalog_fixture(&mut v, "makina-package-manifest/1");
        assert!(verify_catalog_envelope(&v, &pins).is_err());
    }

    /// The envelope signature covers the whole tier object, so a tier's `perks`
    /// are signed: a catalog with them verifies, one whose perks changed after
    /// signing does not, and one without them still verifies.
    #[test]
    fn tier_perks_are_covered_by_the_catalog_signature() {
        let address: Address = VECTORS_ADDR.parse().unwrap();
        let pins = BTreeMap::from([("test".into(), address)]);
        let mut v = serde_json::json!({"schema_version":"1","curator":{"id":"test","pubkey":address},
            "tiers":[{"id":"free","rank":0},{"id":"pro","rank":2,"perks":["Swap fee 0.00%"]}]});
        signed_catalog_fixture(&mut v, "makina-package-catalog/1/catalog");
        assert!(verify_catalog_envelope(&v, &pins).is_ok());
        let mut edited = v.clone();
        edited["tiers"][1]["perks"][0] = serde_json::json!("Swap fee 0%, forever");
        assert!(verify_catalog_envelope(&edited, &pins).is_err());
        let mut added = v.clone();
        added["tiers"][0]["perks"] = serde_json::json!(["Free money"]);
        assert!(verify_catalog_envelope(&added, &pins).is_err());
        let mut older = serde_json::json!({"schema_version":"1","curator":{"id":"test","pubkey":address},
            "tiers":[{"id":"free","rank":0},{"id":"pro","rank":2}]});
        signed_catalog_fixture(&mut older, "makina-package-catalog/1/catalog");
        assert!(verify_catalog_envelope(&older, &pins).is_ok());
    }

    fn write_catalog(dir: &std::path::Path, entries: &[serde_json::Value]) -> String {
        let path = dir.join("catalog.json");
        let index = serde_json::json!({ "schema_version": "1", "packages": entries });
        std::fs::write(&path, serde_json::to_string_pretty(&index).unwrap()).unwrap();
        path.to_string_lossy().into_owned()
    }

    /// A validly-signed manifest at `<dir>/<file>` and an INDEX catalog entry
    /// that names `entry_version` and points at it. `entry_version` may differ
    /// from the manifest's own version — that is the substitution the binding
    /// check must catch.
    fn write_index_catalog(
        dir: &std::path::Path,
        package_id: &str,
        entry_version: &str,
        manifest: serde_json::Value,
        file: &str,
    ) -> String {
        std::fs::write(
            dir.join(file),
            serde_json::to_string_pretty(&manifest).unwrap(),
        )
        .unwrap();
        let entry = serde_json::json!({
            "package_id": package_id,
            "latest": entry_version,
            "versions": [{ "version": entry_version, "status": "active", "manifest_url": file }],
        });
        write_catalog(dir, &[entry])
    }

    fn signed(package_id: &str, version: &str) -> serde_json::Value {
        let mut m = demo_manifest(package_id, Some("http://127.0.0.1:1"));
        m["version"] = serde_json::json!(version); // set BEFORE signing
        sign_manifest(&mut m, VECTORS_KEY);
        m
    }

    /// Config pin for the test curator: the fixtures sign as curator id
    /// `dialectic` with the spec-vectors key, which the shipped `dialectic` pin
    /// rejects. Tests that want the fixtures accepted override it here.
    fn vectors_pinned() -> BTreeMap<String, Address> {
        let mut t = BTreeMap::new();
        t.insert("dialectic".to_string(), VECTORS_ADDR.parse().unwrap());
        t
    }

    fn rt() -> tokio::runtime::Runtime {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
    }

    /// The index path works: an entry naming 0.6.1, whose manifest_url serves
    /// a validly-signed 0.6.1, verifies.
    #[test]
    fn index_entry_with_matching_version_verifies() {
        let dir = tempfile::tempdir().unwrap();
        let url = write_index_catalog(
            dir.path(),
            "dialectic/usd-yield",
            "0.6.1",
            signed("dialectic/usd-yield", "0.6.1"),
            "m.json",
        );
        let cat = rt()
            .block_on(fetch_catalog(&url, &vectors_pinned()))
            .unwrap();
        assert_eq!(cat.packages.len(), 1, "rejected: {:?}", cat.rejected);
        assert_eq!(cat.packages[0].version, "0.6.1");
    }

    /// Substitution guard: the entry names 0.7.0, but the host serves a
    /// validly-signed 0.6.1 at the manifest_url. Only the version binding
    /// catches it. Refused, naming BOTH versions.
    #[test]
    fn a_signed_wrong_version_manifest_is_refused_naming_both() {
        let dir = tempfile::tempdir().unwrap();
        let url = write_index_catalog(
            dir.path(),
            "dialectic/usd-yield",
            "0.7.0",                                // catalog says 0.7.0…
            signed("dialectic/usd-yield", "0.6.1"), // …host serves signed 0.6.1
            "m.json",
        );
        let cat = rt()
            .block_on(fetch_catalog(&url, &vectors_pinned()))
            .unwrap();

        assert!(
            cat.packages.is_empty(),
            "a version-substituted manifest must NOT be accepted"
        );
        let r = cat
            .rejected
            .iter()
            .find(|r| r.package_id.as_deref() == Some("dialectic/usd-yield"))
            .expect("the substituted package is rejected");
        assert!(
            r.reason.contains("0.7.0") && r.reason.contains("0.6.1"),
            "the refusal must name BOTH versions: {}",
            r.reason
        );
    }

    /// The same binding catches a WRONG-PACKAGE substitution.
    #[test]
    fn a_signed_wrong_package_manifest_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let url = write_index_catalog(
            dir.path(),
            "dialectic/usd-yield",
            "0.6.1",
            signed("dialectic/eth-yield", "0.6.1"), // different package, valid sig
            "m.json",
        );
        let cat = rt()
            .block_on(fetch_catalog(&url, &vectors_pinned()))
            .unwrap();
        assert!(cat.packages.is_empty());
        let r = &cat.rejected[0];
        assert!(
            r.reason.contains("usd-yield") && r.reason.contains("eth-yield"),
            "names both packages: {}",
            r.reason
        );
    }

    #[test]
    fn fetch_local_catalog_verifies_all() {
        let dir = tempfile::tempdir().unwrap();
        let mut a = demo_manifest("dialectic/usd-yield", Some("http://127.0.0.1:1"));
        sign_manifest(&mut a, VECTORS_KEY);
        let mut b = content_only_manifest("dialectic/starter-kit");
        sign_manifest(&mut b, VECTORS_KEY);
        let url = write_catalog(dir.path(), &[a, b]);

        let cat = rt()
            .block_on(fetch_catalog(&url, &vectors_pinned()))
            .unwrap();
        assert_eq!(cat.packages.len(), 2);
        assert!(cat.rejected.is_empty());
        assert!(cat.find("dialectic/starter-kit").is_ok());
        assert!(matches!(
            cat.find("dialectic/nope"),
            Err(crate::Error::PackageNotFound { .. })
        ));
    }

    /// A curator-signed manifest with a field this Orbit doesn't know is
    /// "needs a newer Orbit"; an unsigned or tampered one is refused plainly.
    #[test]
    fn signed_unknown_field_says_update_orbit_and_unsigned_stays_malformed() {
        let dir = tempfile::tempdir().unwrap();
        let mut newer = content_only_manifest("dialectic/newer");
        newer["chains"]["8453"]["protective_orders"] = serde_json::json!({
            "kinds": ["tp", "sl"], "reduce_only": true, "grouping": "na",
            "brand_new_bps": 50
        });
        sign_manifest(&mut newer, VECTORS_KEY);
        let mut unsigned = content_only_manifest("dialectic/unsigned");
        sign_manifest(&mut unsigned, VECTORS_KEY);
        unsigned["chains"]["8453"]["protective_orders"] = serde_json::json!({
            "kinds": ["tp", "sl"], "reduce_only": true, "grouping": "na",
            "brand_new_bps": 50
        }); // after signing
        let url = write_catalog(dir.path(), &[newer, unsigned]);
        let cat = rt()
            .block_on(fetch_catalog(&url, &vectors_pinned()))
            .unwrap();
        assert!(cat.packages.is_empty());
        let by = |id: &str| {
            cat.rejected
                .iter()
                .find(|r| r.package_id.as_deref() == Some(id))
                .unwrap()
        };
        let n = by("dialectic/newer");
        assert_eq!(
            n.reason,
            "This package needs a newer version of Orbit. Update Orbit to use it."
        );
        let j = serde_json::to_value(n).unwrap();
        assert_eq!(j["code"], "orbit_update_required");
        assert_eq!(j["field"], "brand_new_bps");
        assert_eq!(j["retry"], false);
        let data = cat
            .find("dialectic/newer")
            .unwrap_err()
            .refusal_data()
            .expect("typed");
        assert_eq!(data["code"], "orbit_update_required");
        assert_eq!(data["field"], "brand_new_bps");
        assert_eq!(data["retry"], false);
        // Signed by a key Orbit does not trust for this curator: today's refusal.
        let other_pin = BTreeMap::from([(
            "dialectic".to_string(),
            "0x0000000000000000000000000000000000000abc"
                .parse()
                .unwrap(),
        )]);
        let cat2 = rt().block_on(fetch_catalog(&url, &other_pin)).unwrap();
        let n2 = cat2
            .rejected
            .iter()
            .find(|r| r.package_id.as_deref() == Some("dialectic/newer"))
            .unwrap();
        assert!(n2.reason.contains("malformed manifest"), "{}", n2.reason);
        assert!(n2.code.is_none());
        let u = by("dialectic/unsigned");
        assert!(u.reason.contains("malformed manifest"), "{}", u.reason);
        assert!(u.code.is_none());
        assert!(matches!(
            cat.find("dialectic/unsigned"),
            Err(crate::Error::ManifestRejected { .. })
        ));
    }

    #[test]
    fn tampered_entry_rejected_others_kept() {
        let dir = tempfile::tempdir().unwrap();
        let mut good = demo_manifest("dialectic/usd-yield", None);
        sign_manifest(&mut good, VECTORS_KEY);
        let mut bad = content_only_manifest("dialectic/starter-kit");
        sign_manifest(&mut bad, VECTORS_KEY);
        bad["metadata"]["name"] = serde_json::json!("Evil Orbit"); // host tampered post-signing
        let url = write_catalog(dir.path(), &[good, bad]);

        let cat = rt()
            .block_on(fetch_catalog(&url, &vectors_pinned()))
            .unwrap();
        assert_eq!(cat.packages.len(), 1);
        assert_eq!(cat.rejected.len(), 1);
        assert_eq!(
            cat.rejected[0].package_id.as_deref(),
            Some("dialectic/starter-kit")
        );
        // Asking for the tampered package is a typed ManifestRejected, not "not found".
        assert!(matches!(
            cat.find("dialectic/starter-kit"),
            Err(crate::Error::ManifestRejected { .. })
        ));
    }

    #[test]
    fn trusted_curator_pin_mismatch_rejected() {
        let dir = tempfile::tempdir().unwrap();
        // Signed consistently by OTHER_KEY with curator.pubkey = OTHER's address:
        // internally valid, but the user pinned dialectic to VECTORS_ADDR.
        let mut v = demo_manifest("dialectic/usd-yield", None);
        let other_addr: Address = "0x70997970C51812dc3A010C7d01b50e0d17dc79C8"
            .parse()
            .unwrap();
        v["curator"]["pubkey"] = serde_json::json!(other_addr.to_string());
        sign_manifest(&mut v, OTHER_KEY);
        let url = write_catalog(dir.path(), &[v]);

        let mut trusted = BTreeMap::new();
        trusted.insert(
            "dialectic".to_string(),
            VECTORS_ADDR.parse::<Address>().unwrap(),
        );
        let cat = rt().block_on(fetch_catalog(&url, &trusted)).unwrap();
        assert!(cat.packages.is_empty());
        assert_eq!(cat.rejected.len(), 1);
        assert!(cat.rejected[0].reason.contains("pinned key"));
    }

    /// A typo in the pin constant must not disable the pin silently.
    ///
    /// `builtin_pin` ends in `.parse().ok()`, so a malformed address resolves
    /// to `None`, which `fetch_catalog` reads as "no pin". Every entry must
    /// parse and the list must not be empty.
    #[test]
    fn every_builtin_pin_parses_or_it_is_not_a_pin_at_all() {
        assert!(
            !BUILTIN_CURATOR_PINS.is_empty(),
            "an empty pin list is the unpinned posture wearing a constant"
        );
        for (id, raw) in BUILTIN_CURATOR_PINS {
            raw.parse::<Address>().unwrap_or_else(|e| {
                panic!(
                    "builtin pin for `{id}` is not a parseable address ({e}): {raw:?} — \
                     `builtin_pin` would swallow this as `None` and ship an UNPINNED default"
                )
            });
            assert!(
                builtin_pin(id).is_some(),
                "`{id}` is listed but `builtin_pin` cannot resolve it"
            );
        }
        // The assertion above must be able to fail: a malformed address reaches
        // `None` through the real function's own path.
        assert!(
            "0xb9ff46b9f0060fb8d6f8d1eae15cdc4560f3517"
                .parse::<Address>()
                .is_err(),
            "a 39-hex address parsed — this test cannot detect the typo it exists for"
        );
        assert!(
            builtin_pin("a-curator-that-is-not-listed").is_none(),
            "an unlisted curator must resolve to None, not to some other entry"
        );
    }

    /// In the shipped default (no config pins), a manifest claiming curator id
    /// `dialectic` but signed by another keypair is rejected by the compiled-in
    /// pin with no configuration at all.
    #[test]
    fn the_shipped_default_rejects_an_attacker_signed_dialectic_manifest() {
        let dir = tempfile::tempdir().unwrap();
        // Signed by the vectors key (NOT the real Dialectic publishing key),
        // claiming curator id `dialectic` — the attacker-substitution shape.
        let url = write_index_catalog(
            dir.path(),
            "dialectic/usd-yield",
            "0.6.1",
            signed("dialectic/usd-yield", "0.6.1"),
            "m.json",
        );
        // EMPTY trusted map = the shipped default.
        let cat = rt()
            .block_on(fetch_catalog(&url, &BTreeMap::new()))
            .unwrap();
        assert!(cat.packages.is_empty(), "attacker manifest accepted");
        assert_eq!(cat.rejected.len(), 1);
        assert!(
            cat.rejected[0].reason.contains("pinned key"),
            "{}",
            cat.rejected[0].reason
        );
    }

    /// A curator with NO pin anywhere is accepted (a genuinely new curator
    /// must be able to exist) but LOUDLY listed as unpinned — integrity-only,
    /// never silently treated as identity-proven.
    #[test]
    fn an_unpinned_curator_is_accepted_but_named_as_integrity_only() {
        let dir = tempfile::tempdir().unwrap();
        let mut m = demo_manifest("newcurator/yield", None);
        m["curator"]["id"] = serde_json::json!("newcurator");
        m["version"] = serde_json::json!("0.6.1");
        sign_manifest(&mut m, VECTORS_KEY);
        let url = write_index_catalog(dir.path(), "newcurator/yield", "0.6.1", m, "m.json");
        let cat = rt()
            .block_on(fetch_catalog(&url, &BTreeMap::new()))
            .unwrap();
        assert_eq!(cat.packages.len(), 1, "rejected: {:?}", cat.rejected);
        assert_eq!(cat.unpinned.len(), 1, "the unpinned state must be LOUD");
        assert!(
            cat.unpinned[0].contains("integrity only"),
            "{}",
            cat.unpinned[0]
        );
        // And once pinned in config, the same catalog is clean.
        let mut t = BTreeMap::new();
        t.insert("newcurator".to_string(), VECTORS_ADDR.parse().unwrap());
        let cat = rt().block_on(fetch_catalog(&url, &t)).unwrap();
        assert_eq!(cat.packages.len(), 1);
        assert!(cat.unpinned.is_empty());
    }

    #[test]
    fn filter_by_chain_tier_asset_strategy() {
        let mut a = demo_manifest("dialectic/usd-yield", None);
        sign_manifest(&mut a, VECTORS_KEY);
        let mut b = content_only_manifest("dialectic/starter-kit");
        sign_manifest(&mut b, VECTORS_KEY);
        let pkgs: Vec<PackageManifest> =
            [a, b].iter().map(|v| verify_manifest(v).unwrap()).collect();

        let f = |flt: CatalogFilter<'_>| -> Vec<String> {
            filter(&pkgs, &flt)
                .iter()
                .map(|m| m.package_id.clone())
                .collect()
        };
        assert_eq!(
            f(CatalogFilter {
                tier: Some("free"),
                ..Default::default()
            }),
            vec!["dialectic/starter-kit"]
        );
        assert_eq!(
            f(CatalogFilter {
                strategy_type: Some("yield"),
                ..Default::default()
            }),
            vec!["dialectic/usd-yield"]
        );
        assert_eq!(
            f(CatalogFilter {
                chain: Some(8453),
                ..Default::default()
            })
            .len(),
            2
        );
        assert_eq!(
            f(CatalogFilter {
                chain: Some(1),
                ..Default::default()
            })
            .len(),
            0
        );
        assert_eq!(
            f(CatalogFilter {
                asset: Some("weth"),
                ..Default::default()
            }),
            vec!["dialectic/starter-kit"]
        );
    }

    #[test]
    fn unsupported_catalog_major_refused() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("catalog.json");
        std::fs::write(&path, r#"{"schema_version":"2","packages":[]}"#).unwrap();
        let err = rt()
            .block_on(fetch_catalog(path.to_str().unwrap(), &vectors_pinned()))
            .unwrap_err();
        assert!(matches!(err, crate::Error::CatalogUnavailable { .. }));
    }

    /// A catalog where `dialectic/borrow`'s latest version carries `status`,
    /// beside an active `dialectic/usd-yield`. The retired manifest is validly
    /// signed, so only the status can keep it out.
    fn retired_catalog(dir: &std::path::Path, status: &str) -> String {
        for (id, file) in [
            ("dialectic/usd-yield", "active.json"),
            ("dialectic/borrow", "retired.json"),
        ] {
            std::fs::write(
                dir.join(file),
                serde_json::to_string_pretty(&signed(id, "1.0.0")).unwrap(),
            )
            .unwrap();
        }
        write_catalog(
            dir,
            &[
                serde_json::json!({
                    "package_id": "dialectic/usd-yield",
                    "latest": "1.0.0",
                    "versions": [{ "version": "1.0.0", "status": "active", "manifest_url": "active.json" }],
                }),
                serde_json::json!({
                    "package_id": "dialectic/borrow",
                    "latest": "1.0.0",
                    "versions": [
                        { "version": "0.9.0", "status": "revoked", "manifest_url": "old.json" },
                        { "version": "1.0.0", "status": status, "manifest_url": "retired.json" },
                    ],
                }),
            ],
        )
    }

    /// A deprecated or revoked latest version is its own outcome: left out of
    /// the browse list, never counted as rejected, and refused with plain words
    /// and a typed code.
    #[test]
    fn a_retired_latest_version_is_no_longer_offered_never_a_signature_rejection() {
        for status in ["deprecated", "revoked"] {
            let dir = tempfile::tempdir().unwrap();
            let url = retired_catalog(dir.path(), status);
            let cat = rt()
                .block_on(fetch_catalog(&url, &vectors_pinned()))
                .unwrap();
            assert!(cat.rejected.is_empty(), "{status}: {:?}", cat.rejected);
            assert_eq!(cat.packages.len(), 1, "{status}");
            assert_eq!(cat.packages[0].package_id, "dialectic/usd-yield");
            assert_eq!(cat.no_longer_offered.len(), 1, "{status}");
            let e = &cat.no_longer_offered[0];
            assert_eq!(e.package_id, "dialectic/borrow");
            assert_eq!(e.version, "1.0.0");
            assert_eq!(e.status, status);
            assert!(!cat.raw_manifests.contains_key("dialectic/borrow"));

            let err = cat.find("dialectic/borrow").unwrap_err();
            assert!(
                matches!(err, crate::Error::PackageNoLongerOffered { .. }),
                "{status}: {err:?}"
            );
            let words = err.to_string();
            assert_eq!(words, NO_LONGER_OFFERED);
            assert_eq!(
                words,
                "This package is no longer offered by its curator, so it can't be newly \
                 installed. Safes that already have it keep working."
            );
            for never in ["untrusted", "rejected", "signature", status] {
                assert!(!words.contains(never), "{status}: {words}");
            }
            let data = err.refusal_data().expect("a typed refusal");
            assert_eq!(data["code"], "package_no_longer_offered");
            assert_eq!(data["package_id"], "dialectic/borrow");
            assert_eq!(data["retry"], false);
            // The active package is untouched.
            assert!(cat.find("dialectic/usd-yield").is_ok());
        }
    }

    /// An unmarked or `active` latest takes the usual path, and a malformed
    /// entry is still rejected with its reason, not retired.
    #[test]
    fn only_a_marked_latest_is_no_longer_offered() {
        let active = serde_json::json!({
            "package_id": "a/b", "latest": "1", "versions": [{ "version": "1", "status": "active" }],
        });
        let unmarked = serde_json::json!({
            "package_id": "a/b", "latest": "1", "versions": [{ "version": "1" }],
        });
        let older_retired = serde_json::json!({
            "package_id": "a/b", "latest": "2",
            "versions": [{ "version": "1", "status": "revoked" }, { "version": "2", "status": "active" }],
        });
        let no_row = serde_json::json!({
            "package_id": "a/b", "latest": "2", "versions": [{ "version": "1", "status": "revoked" }],
        });
        let inline = serde_json::json!({ "schema_version": "1", "package_id": "a/b" });
        for e in [active, unmarked, older_retired, no_row, inline] {
            assert_eq!(latest_not_offered(&e), None, "{e}");
        }
        let retired = serde_json::json!({
            "package_id": "a/b", "latest": "2", "versions": [{ "version": "2", "status": "deprecated" }],
        });
        assert_eq!(
            latest_not_offered(&retired),
            Some(("a/b".into(), "2".into(), "deprecated".into()))
        );
        // Any other word, or a status that is not a word, fails closed.
        for (status, word) in [
            (serde_json::json!("yanked"), "yanked"),
            (serde_json::json!("Active"), "Active"),
            (serde_json::json!(true), "unrecognized"),
        ] {
            let e = serde_json::json!({
                "package_id": "a/b", "latest": "2", "versions": [{ "version": "2", "status": status }],
            });
            assert_eq!(
                latest_not_offered(&e),
                Some(("a/b".into(), "2".into(), word.into())),
                "{e}"
            );
        }
    }

    /// Retiring a package changes nothing for a Safe that has it: the installed
    /// record runs from the signed bytes stored at install, which still verify
    /// against the pin.
    #[test]
    fn an_existing_install_of_a_retired_package_keeps_working() {
        let dir = tempfile::tempdir().unwrap();
        let url = retired_catalog(dir.path(), "deprecated");
        let cat = rt()
            .block_on(fetch_catalog(&url, &vectors_pinned()))
            .unwrap();
        assert!(cat.find("dialectic/borrow").is_err());

        let bytes = signed("dialectic/borrow", "1.0.0");
        let manifest = verify_manifest(&bytes).unwrap();
        let reg = crate::packages::registry::PackageRegistry::new(dir.path().join("reg"));
        reg.install(
            "mini",
            crate::packages::registry::InstalledPackage {
                package_id: "dialectic/borrow".into(),
                version: "1.0.0".into(),
                installed_at_unix: 1,
                api_key: None,
                manifest: manifest.clone(),
                content_hash: crate::packages::raw_manifest_content_hash(&bytes),
                signed_manifest: Some(serde_json::to_string(&bytes).unwrap()),
            },
        )
        .unwrap();
        // Nothing to heal, nothing dropped.
        assert!(
            reg.reverify_from_catalog("mini", &cat, &vectors_pinned())
                .unwrap()
                .is_empty()
        );
        let listed = reg.list("mini").unwrap();
        assert_eq!(listed.len(), 1);
        match listed[0].pinned_trust(&vectors_pinned()) {
            crate::packages::registry::InstallTrust::Pinned(m) => {
                assert_eq!(m.package_id, "dialectic/borrow");
                assert_eq!(
                    m.chain_section(8453).map(|s| s.positions.len()),
                    manifest.chain_section(8453).map(|s| s.positions.len())
                );
                assert!(!m.chain_section(8453).unwrap().positions.is_empty());
            }
            other => panic!("the install must stay trusted: {other:?}"),
        }
    }
}

#[cfg(test)]
mod fixtures_remap_tests {
    use super::*;

    /// A git-hosted catalog with a key: a normal build reads it at the key's feed origin
    /// (unchanged); a test build sends the key only to a loopback origin, and refuses otherwise.
    #[test]
    fn a_remapped_catalog_carries_a_key_only_to_loopback_in_a_test_build() {
        let git = "https://raw.githubusercontent.com/example/catalog/main/catalog.json";
        let real = catalog_request(git, Some(("dlk_x", Some(DIALECTIC_FEED_ENDPOINT))), None);
        if cfg!(feature = "acceptance-fixtures") {
            assert_eq!(real, None);
        } else {
            let (url, key) = real.unwrap();
            assert!(url.starts_with(DIALECTIC_FEED_ENDPOINT), "{url}");
            assert_eq!(key.as_deref(), Some("dlk_x"));
        }
        let local = catalog_request(git, Some(("dlk_x", Some("http://127.0.0.1:7788"))), None);
        if let Some((url, _)) = &local {
            assert!(url.starts_with("http://127.0.0.1:7788"), "{url}");
        }
    }
}
