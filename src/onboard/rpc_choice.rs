//! RPC profile for the first sitting: private/paid (recommended) or public.
//!
//! A public endpoint is a convenience, not a production feed: one `eth_blockNumber` probe,
//! then a remaining-risk note. Archive access is not retried.

use serde::{Deserialize, Serialize};

/// Private/paid (Alchemy, Infura, …) or the measured publicnode URL.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RpcKind {
    /// Recommended. Needs an HTTPS URL.
    Private,
    /// Fragile / slow. Rate limits; often no archive.
    Public,
}

impl RpcKind {
    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "private" | "paid" | "alchemy" | "infura" => Some(Self::Private),
            "public" | "publicnode" => Some(Self::Public),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Private => "private",
            Self::Public => "public",
        }
    }
}

/// What was recorded. `url` is the primary endpoint written to `[rpc_urls]`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RpcProfile {
    pub kind: RpcKind,
    pub chain: String,
    pub url: String,
    #[serde(default)]
    pub fallback: Option<String>,
    pub recorded_unix: i64,
}

/// `<state_dir>/onboarding-rpc.json`
pub fn path(state_dir: &std::path::Path) -> std::path::PathBuf {
    state_dir.join("onboarding-rpc.json")
}

pub fn load(state_dir: &std::path::Path) -> Option<RpcProfile> {
    let raw = std::fs::read_to_string(path(state_dir)).ok()?;
    serde_json::from_str(&raw).ok()
}

pub fn record(state_dir: &std::path::Path, profile: &RpcProfile) -> std::io::Result<()> {
    std::fs::write(path(state_dir), serde_json::to_vec_pretty(profile)?)
}

/// Whether `record_rpc_profile` may write `onboarding-rpc.json`. On an
/// already-configured network (`set_up_chain`) the file belongs to the first
/// sitting: leave it alone when it holds a different chain's profile.
pub fn should_record(state_dir: &std::path::Path, set_up_chain: bool, chain: &str) -> bool {
    !(set_up_chain && load(state_dir).is_some_and(|p| p.chain != chain))
}

/// Measured publicnode URLs from the supported-chain table. Unknown chains have none.
pub fn public_rpc_for(chain: &str) -> Option<&'static str> {
    crate::kit_chain::public_rpc_for(chain)
}

/// The ordered public list (primary first) a public profile writes.
pub fn public_rpcs_for(chain: &str) -> Vec<&'static str> {
    crate::kit_chain::public_rpcs_for(chain)
}

pub fn rpc_choice_next() -> &'static str {
    "Ask the user in plain words: \"Do you have a private network connection address (it starts with https://) from a provider like Alchemy or Infura? It's recommended; without one, Orbit uses a free public connection, which can be slow.\" Then record_rpc_profile with the explicitly selected chain (mainnet = Ethereum mainnet, ID 1; base = Base mainnet, ID 8453; not testnet): kind=private and \
     url=https://… when they give one (recommended), or kind=public (fragile, slow, rate-limited; often no archive / historical eth_getCode). \
     Then record_quick_setup_inputs. Do not skip this: a public \
     connection is how receipts and quotes stall. Say \"network connection\" to the user, never the abbreviation."
}

/// Loud remaining-risk copy after a public choice. Always spoken.
pub fn public_remaining_risk() -> &'static str {
    "PUBLIC connection remaining risk: rate limits apply; archive and historical \
     eth_getCode are often missing (module auto-discovery can fail — pin \
     deploy_block from the module-deploy receipt instead of scanning from \
     genesis); quotes, receipts, and logs may stall or return null. Prefer a \
     private/paid endpoint. Orbit probed eth_blockNumber once and will not \
     retry archive forever."
}

/// An address `record_rpc_profile` takes: `https://`, or `http://` only to
/// this device (a local node or fork). The same rule as the owner page's
/// connection settings (`owner::rpc_settings`), so chat and page agree.
pub fn is_https_rpc_url(url: &str) -> bool {
    let u = url.trim();
    let shaped = u.len() > 10 && !u.contains(' ');
    shaped && (u.starts_with("https://") || (u.starts_with("http://") && is_loopback_rpc(u)))
}

/// A well-formed `http://` address of another machine: refused in its own
/// words, since "not an http(s) endpoint" would be untrue of it.
pub fn is_plain_http_to_another_machine(url: &str) -> bool {
    let u = url.trim();
    u.starts_with("http://") && u.len() > 10 && !u.contains(' ') && !is_loopback_rpc(u)
}

/// Said instead of "not an http(s) endpoint" for [`is_plain_http_to_another_machine`].
pub const PLAIN_HTTP_REFUSED: &str = "uses plain http to another machine; use an https address (plain http is only for a node on this device)";

pub fn is_loopback_rpc(url: &str) -> bool {
    reqwest::Url::parse(url)
        .ok()
        .is_some_and(|u| match u.host_str() {
            Some(host) => {
                host.eq_ignore_ascii_case("localhost")
                    || host
                        .trim_matches(['[', ']'])
                        .parse::<std::net::IpAddr>()
                        .is_ok_and(|ip| ip.is_loopback())
            }
            None => false,
        })
}

pub fn validate_chain_answer(body: &serde_json::Value, expected: u64) -> Result<(), String> {
    let actual = body
        .get("result")
        .and_then(serde_json::Value::as_str)
        .and_then(|s| s.strip_prefix("0x"))
        .and_then(|s| u64::from_str_radix(s, 16).ok())
        .ok_or_else(|| {
            "RPC did not return a valid eth_chainId; config was not changed".to_string()
        })?;
    if actual != expected {
        return Err(format!(
            "RPC answered chain {actual}, expected {expected}; config was not changed"
        ));
    }
    Ok(())
}

/// Verify identity before persisting either a primary or failover endpoint.
pub async fn verify_chain(url: &str, expected: u64) -> Result<(), String> {
    crate::chain::pacing::wait_turn(url).await;
    let body: serde_json::Value = crate::feed::http_client_15s()
        .post(url)
        .timeout(std::time::Duration::from_secs(10))
        .json(&serde_json::json!({"jsonrpc":"2.0", "id":1, "method":"eth_chainId", "params":[]}))
        .send()
        .await
        .map_err(|e| format!("RPC identity check failed: {}", e.without_url()))?
        .error_for_status()
        .map_err(|e| format!("RPC identity check failed: {}", e.without_url()))?
        .json()
        .await
        .map_err(|e| {
            format!(
                "RPC identity response could not be read: {}",
                e.without_url()
            )
        })?;
    validate_chain_answer(&body, expected)
}

/// Whether a [`verify_chain`] error means the endpoint could not be reached
/// or read at all, as opposed to answering as another network.
pub fn is_unreachable_identity_error(e: &str) -> bool {
    e.starts_with("RPC identity check failed")
        || e.starts_with("RPC identity response could not be read")
}

/// Whether a [`verify_chain`] error means the endpoint answered as another network.
pub fn is_wrong_network_identity_error(e: &str) -> bool {
    e.starts_with("RPC answered chain ")
}

#[cfg(test)]
mod chain_identity_tests {
    use super::*;

    /// An unreachable backup is not a wrong network.
    #[tokio::test]
    async fn an_unreachable_endpoint_is_told_apart_from_a_wrong_network() {
        let e = verify_chain("http://127.0.0.1:1", 8453).await.unwrap_err();
        assert!(is_unreachable_identity_error(&e), "{e}");
        let wrong = validate_chain_answer(&serde_json::json!({"result": "0x1"}), 8453).unwrap_err();
        assert!(!is_unreachable_identity_error(&wrong), "{wrong}");
    }

    #[test]
    fn a_healthy_wrong_chain_is_refused() {
        assert!(validate_chain_answer(&serde_json::json!({"result":"0xa"}), 10).is_ok());
        assert!(
            validate_chain_answer(&serde_json::json!({"result":"0x1"}), 10)
                .unwrap_err()
                .contains("expected 10")
        );
        assert!(validate_chain_answer(&serde_json::json!({"result":"0xb626"}), 4663).is_err());
        assert!(validate_chain_answer(&serde_json::json!({"error":{"code":-32000}}), 10).is_err());
    }
}

/// One `eth_blockNumber` JSON-RPC probe. Never retried.
/// The answer reaches the agent, so it never names the endpoint, the transport error is
/// taken without its URL, and the provider's body (which can echo the request) is scrubbed.
pub async fn probe_block_number(url: &str) -> Result<String, String> {
    probe_block_number_raw(url)
        .await
        .map_err(|e| crate::redact::scrub(&e))
}

async fn probe_block_number_raw(url: &str) -> Result<String, String> {
    let http = crate::feed::http_client_15s();
    let resp = http
        .post(url)
        .json(&serde_json::json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "eth_blockNumber",
            "params": []
        }))
        .send()
        .await
        .map_err(|e| format!("eth_blockNumber did not answer: {}", e.without_url()))?;
    let status = resp.status();
    let body = resp
        .text()
        .await
        .map_err(|e| format!("eth_blockNumber body: {}", e.without_url()))?;
    if !status.is_success() {
        return Err(format!("eth_blockNumber answered HTTP {status}: {body}"));
    }
    let v: serde_json::Value = serde_json::from_str(&body)
        .map_err(|e| format!("eth_blockNumber answer was not JSON ({e}): {body}"))?;
    if let Some(err) = v.get("error") {
        return Err(format!("eth_blockNumber returned error: {err}"));
    }
    match v.get("result").and_then(|r| r.as_str()) {
        Some(hex) if hex.starts_with("0x") => Ok(hex.to_string()),
        other => Err(format!("eth_blockNumber had no hex result (got {other:?})")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn loopback_rpc_detection_does_not_trust_host_substrings() {
        for url in [
            "http://127.0.0.1:8545",
            "http://localhost:8545",
            "http://[::1]:8545",
        ] {
            assert!(is_loopback_rpc(url), "{url}");
        }
        for url in [
            "https://localhost.example",
            "https://example.com/127.0.0.1",
            "https://base-rpc.publicnode.com",
        ] {
            assert!(!is_loopback_rpc(url), "{url}");
        }
    }

    /// https anywhere; plain http only to this device. The host is parsed.
    #[test]
    fn plain_http_is_taken_only_for_this_device() {
        for ok in [
            "https://base-rpc.publicnode.com",
            "https://node.example/v2/key",
            " https://node.example/v2/key ",
            "http://127.0.0.1:8545",
            "http://localhost:8545",
            "http://[::1]:8545",
        ] {
            assert!(is_https_rpc_url(ok), "{ok}");
            assert!(!is_plain_http_to_another_machine(ok), "{ok}");
        }
        for remote in [
            "http://node.example:8545",
            "http://192.168.1.20:8545",
            "http://localhost.example:8545",
            "http://127.0.0.1.example:8545",
            "http://127.0.0.1@node.example:8545",
        ] {
            assert!(!is_https_rpc_url(remote), "{remote}");
            assert!(is_plain_http_to_another_machine(remote), "{remote}");
        }
        for not_an_address in ["ftp://node.example/key", "node.example", "https://", ""] {
            assert!(!is_https_rpc_url(not_an_address), "{not_an_address}");
            assert!(
                !is_plain_http_to_another_machine(not_an_address),
                "{not_an_address}"
            );
        }
    }

    #[test]
    fn aliases_parse() {
        assert_eq!(RpcKind::parse("private"), Some(RpcKind::Private));
        assert_eq!(RpcKind::parse("PAID"), Some(RpcKind::Private));
        assert_eq!(RpcKind::parse("alchemy"), Some(RpcKind::Private));
        assert_eq!(RpcKind::parse("infura"), Some(RpcKind::Private));
        assert_eq!(RpcKind::parse("public"), Some(RpcKind::Public));
        assert_eq!(RpcKind::parse("publicnode"), Some(RpcKind::Public));
        assert_eq!(RpcKind::parse("nope"), None);
    }

    #[test]
    fn public_urls_match_the_starter_config() {
        assert_eq!(
            public_rpc_for("base"),
            Some("https://base-rpc.publicnode.com")
        );
        assert_eq!(
            public_rpcs_for("base"),
            vec![
                "https://base-rpc.publicnode.com",
                "https://mainnet.base.org"
            ]
        );
        assert!(
            crate::host_ops::starter_config().contains(
                "base = [\"https://base-rpc.publicnode.com\", \"https://mainnet.base.org\"]"
            ),
            "the starter config writes the same ordered list"
        );
        assert_eq!(
            public_rpc_for("mainnet"),
            Some("https://ethereum-rpc.publicnode.com")
        );
        assert_eq!(public_rpc_for("unmeasured"), None);
    }

    #[test]
    fn round_trip_on_disk() {
        let dir = tempfile::tempdir().unwrap();
        assert!(load(dir.path()).is_none());
        let p = RpcProfile {
            kind: RpcKind::Public,
            chain: "base".into(),
            url: public_rpc_for("base").unwrap().into(),
            fallback: None,
            recorded_unix: 1,
        };
        record(dir.path(), &p).unwrap();
        assert_eq!(load(dir.path()).unwrap(), p);
    }

    #[test]
    fn next_names_the_tool_and_recommends_private() {
        let n = rpc_choice_next();
        assert!(n.contains("record_rpc_profile"), "{n}");
        assert!(n.contains("recommended"), "{n}");
        assert!(n.contains("private"), "{n}");
        assert!(n.contains("record_quick_setup_inputs"), "{n}");
        assert!(public_remaining_risk().contains("eth_blockNumber"),);
        assert!(public_remaining_risk().contains("deploy_block"),);
    }

    /// A failed probe names no part of the endpoint, even when the provider echoes the request.
    #[tokio::test]
    async fn a_failed_probe_names_no_part_of_the_endpoint() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        tokio::spawn(async move {
            let (mut sock, _) = listener.accept().await.unwrap();
            let mut buf = [0u8; 4096];
            let _ = sock.read(&mut buf).await;
            let body = "bad key ProbeKey0987654321xyz at /v2/ProbeKey0987654321xyz";
            let reply = format!(
                "HTTP/1.1 401 Unauthorized\r\ncontent-length: {}\r\n\r\n{body}",
                body.len()
            );
            let _ = sock.write_all(reply.as_bytes()).await;
        });
        let url = format!("http://127.0.0.1:{port}/v2/ProbeKey0987654321xyz");
        crate::redact::register_endpoint(&url, None);
        let err = probe_block_number(&url).await.unwrap_err();
        assert!(!err.contains("ProbeKey0987654321xyz"), "{err}");
        assert!(err.contains("401"), "{err}");
        // A refused connection, too.
        let dead = "http://127.0.0.1:9/v2/DeadKey1234567890abc";
        let err = probe_block_number(dead).await.unwrap_err();
        assert!(!err.contains("DeadKey1234567890abc"), "{err}");
    }
}

#[cfg(test)]
mod should_record_tests {
    use super::*;

    fn profile(chain: &str) -> RpcProfile {
        RpcProfile {
            kind: RpcKind::Public,
            chain: chain.into(),
            url: "https://example.invalid".into(),
            fallback: None,
            recorded_unix: 1,
        }
    }

    #[test]
    fn a_configured_chain_does_not_overwrite_another_chains_profile() {
        let dir = tempfile::tempdir().unwrap();
        record(dir.path(), &profile("mainnet")).unwrap();
        let before = std::fs::read(path(dir.path())).unwrap();
        assert!(!should_record(dir.path(), true, "hyperevm"));
        // the gate alone decides: nothing was written
        assert_eq!(std::fs::read(path(dir.path())).unwrap(), before);
        // same chain, first sitting, and an empty dir all still record
        assert!(should_record(dir.path(), true, "mainnet"));
        assert!(should_record(dir.path(), false, "hyperevm"));
        let empty = tempfile::tempdir().unwrap();
        assert!(should_record(empty.path(), true, "hyperevm"));
    }
}
