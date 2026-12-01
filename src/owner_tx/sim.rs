//! Root override of `makinax::ext::SafeForkSession` (fork execution of owner batches as the Safe). `ApplyFailure` reaches
//! callers through the re-export below; [`SafeForkSession`] is shadowed by a thin wrapper whose `acquire` keeps taking this
//! product's `&Settings` and its own [`ForkManager`](crate::writes::ForkManager), and whose fork-endpoint error is rendered by
//! this crate's own error type (e.g. the mainnet-on-dev refusal). Every session method reaches makinax's session through `Deref`.

use alloy::primitives::Address;

pub use makinax::ext::ApplyFailure;

use crate::{
    settings::Settings,
    writes::{ExecTarget, ForkManager},
};

/// The session holds its chain's fork turn from before its snapshot until it is torn down or dropped (see
/// `crate::writes::fork::ForkTurns`).
///
/// Every step that talks to the fork or its upstream has a deadline, the configured `[fork] timeout_ms`. An upstream that does
/// not answer is refused before a fork is spawned against it, and a spawn, attach or simulation that does not finish in time is
/// an infrastructure outcome ("NOT verified"), never a wait.
///
/// The session also takes its own checkpoint right after attaching. Teardown reverts to it and checks the answer: a revert that
/// fails or runs out of time marks the turn dirty, so the next user gets a fresh fork.
pub struct SafeForkSession(
    makinax::ext::SafeForkSession,
    crate::writes::fork::ForkTurn,
    std::time::Duration,
    String,
);

impl std::ops::Deref for SafeForkSession {
    type Target = makinax::ext::SafeForkSession;
    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

/// The fork budget: the configured `[fork] timeout_ms`.
pub fn deadline(settings: &Settings) -> std::time::Duration {
    std::time::Duration::from_millis(settings.makinax_config().fork.timeout_ms)
}

/// Whether the chain the fork would start from answers within `deadline`.
/// `Ok(())` when no upstream applies here (a dev endpoint or no source):
/// `fresh_endpoint` then gives its own exact answer.
async fn upstream_answers(
    settings: &Settings,
    chain: &str,
    deadline: std::time::Duration,
) -> Result<(), String> {
    use alloy::providers::{Provider, ProviderBuilder};
    let cfg = settings.makinax_config();
    if cfg.dev_rpc_urls.contains_key(chain) {
        return Ok(());
    }
    // The upstream a fork starts from: the explicit fork source, else the
    // chain's primary endpoint (the same choice the fork manager makes).
    let Some(source) = cfg.fork.source_rpc_urls.get(chain).cloned().or_else(|| {
        cfg.rpc_urls
            .get(chain)
            .and_then(|e| e.primary())
            .map(String::from)
    }) else {
        return Ok(());
    };
    let Ok(url) = source.parse() else {
        return Err("fork endpoint: the network address for this chain is not usable".into());
    };
    let provider = ProviderBuilder::new().connect_client(crate::chain::pacing::client(url));
    match tokio::time::timeout(deadline, provider.get_chain_id()).await {
        Ok(Ok(_)) => Ok(()),
        Ok(Err(_)) | Err(_) => Err(format!(
            "fork endpoint: the network for `{chain}` did not answer, so nothing was simulated"
        )),
    }
}

impl SafeForkSession {
    /// Acquire a fresh fork endpoint, snapshot it, impersonate + fund the
    /// Safe. `Err(String)` = infra (report NOT-verified upstream).
    pub async fn acquire(
        settings: &Settings,
        forks: &ForkManager,
        chain: &str,
        safe: Address,
    ) -> Result<Self, String> {
        let deadline = deadline(settings);
        // Waiting for another fork user's turn is intended and unbounded here;
        // every step after it is bounded.
        let asked = std::time::Instant::now();
        let turn = forks.exclusive(chain).await;
        // The fork was tried, and didn't start, while this caller waited: that attempt is this caller's answer too, not a second full
        // wait for the same fork.
        if let Some(why) = forks.start_failed_since(chain, asked) {
            return Err(why);
        }
        upstream_answers(settings, chain, deadline).await?;
        let attach = async {
            let url = forks
                // Owner batches are signed against the LIVE chain, so simulating
                // them on a dev target would be the worst kind of fiction.
                .fresh_endpoint(chain, settings, ExecTarget::Mainnet)
                .await
                .map_err(|e| format!("fork endpoint: {e}"))?;
            makinax::ext::SafeForkSession::attach(url, safe).await
        };
        let mut turn = turn;
        let session = match tokio::time::timeout(deadline, attach).await {
            Ok(Ok(session)) => {
                forks.clear_start_failure(chain);
                session
            }
            Ok(Err(e)) => {
                crate::writes::fork::mark_dirty(&mut turn);
                forks.note_start_failure(chain, &e);
                return Err(e);
            }
            Err(_) => {
                crate::writes::fork::mark_dirty(&mut turn);
                let why = format!(
                    "fork endpoint: the simulation for `{chain}` did not start within {} s, so nothing was simulated",
                    deadline.as_secs()
                );
                forks.note_start_failure(chain, &why);
                return Err(why);
            }
        };
        Self::guarded(session, turn, deadline).await
    }

    /// Take the session's own restore point; without one the session is
    /// refused and the fork is left for a fresh start.
    async fn guarded(
        session: makinax::ext::SafeForkSession,
        mut turn: crate::writes::fork::ForkTurn,
        deadline: std::time::Duration,
    ) -> Result<Self, String> {
        match tokio::time::timeout(deadline, session.checkpoint()).await {
            Ok(Ok(checkpoint)) => Ok(Self(session, turn, deadline, checkpoint)),
            _ => {
                let _ = tokio::time::timeout(deadline, session.teardown()).await;
                crate::writes::fork::mark_dirty(&mut turn);
                Err("fork endpoint: the simulation could not set its restore point, so nothing was simulated".into())
            }
        }
    }

    /// [`makinax::ext::SafeForkSession::apply`], bounded by the fork budget.
    pub async fn apply(
        &self,
        batch: &crate::owner_tx::TxBuilderBatch,
        offset: usize,
    ) -> Result<usize, ApplyFailure> {
        tokio::time::timeout(self.2, self.0.apply(batch, offset))
            .await
            .unwrap_or_else(|_| Err(timed_out(self.2)))
    }

    /// [`makinax::ext::SafeForkSession::apply_single`], bounded the same way.
    pub async fn apply_single(&self, to: &str, data_hex: &str) -> Result<(), ApplyFailure> {
        tokio::time::timeout(self.2, self.0.apply_single(to, data_hex))
            .await
            .unwrap_or_else(|_| Err(timed_out(self.2)))
    }

    /// Revert to the session's restore point and check that it took, then
    /// makinax's teardown (outer snapshot, stop impersonating), each bounded.
    /// Anything that fails or runs out of time marks the turn dirty, so the
    /// next user starts from a fresh fork. Then the turn is given back.
    pub async fn teardown(self) {
        let Self(session, mut turn, deadline, checkpoint) = self;
        let reverted = matches!(
            tokio::time::timeout(deadline, revert(session.url(), &checkpoint)).await,
            Ok(true)
        );
        let torn = tokio::time::timeout(deadline, session.teardown())
            .await
            .is_ok();
        if !(reverted && torn) {
            crate::writes::fork::mark_dirty(&mut turn);
        }
        drop(turn);
    }
}

/// `evm_revert` to `checkpoint`: `true` only when the fork says it reverted.
async fn revert(url: &str, checkpoint: &str) -> bool {
    use alloy::providers::{Provider, ProviderBuilder};
    let Ok(url) = url.parse() else {
        return false;
    };
    ProviderBuilder::new()
        .connect_client(crate::chain::pacing::client(url))
        .raw_request::<_, bool>("evm_revert".into(), (checkpoint.to_string(),))
        .await
        .unwrap_or(false)
}

fn timed_out(deadline: std::time::Duration) -> ApplyFailure {
    ApplyFailure::Infra(format!(
        "the simulation did not finish within {} s",
        deadline.as_secs()
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn short_fork(rpc: &str) -> Settings {
        toml::from_str(&format!(
            "[rpc_urls]\nbase = \"{rpc}\"\n[fork]\ntimeout_ms = 2000\n"
        ))
        .unwrap()
    }

    /// A network that never answers is refused before any fork is spawned, well inside the fork budget.
    #[tokio::test]
    async fn a_silent_network_is_refused_without_spawning_a_fork() {
        let s = short_fork("http://127.0.0.1:1");
        let started = std::time::Instant::now();
        let forks = ForkManager::new();
        let run = SafeForkSession::acquire(&s, &forks, "base", Address::ZERO);
        let err = match tokio::time::timeout(std::time::Duration::from_secs(30), run)
            .await
            .expect("acquire must not wait past its budget")
        {
            Err(e) => e,
            Ok(_) => panic!("no session against a silent network"),
        };
        assert!(err.contains("did not answer"), "{err}");
        assert!(started.elapsed() < std::time::Duration::from_secs(10));
    }

    /// A network that answers once and then stops cannot hold the caller past the fork budget.
    #[tokio::test]
    async fn a_network_that_answers_once_then_stops_is_bounded() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            // One answer, then the listener is gone.
            if let Ok((mut sock, _)) = listener.accept().await {
                let mut buf = [0u8; 4096];
                let _ = sock.read(&mut buf).await;
                let body = r#"{"jsonrpc":"2.0","id":0,"result":"0x2105"}"#;
                let reply = format!(
                    "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = sock.write_all(reply.as_bytes()).await;
            }
        });
        let s = short_fork(&format!("http://{addr}"));
        let started = std::time::Instant::now();
        let forks = ForkManager::new();
        let run = SafeForkSession::acquire(&s, &forks, "base", Address::ZERO);
        let result = tokio::time::timeout(std::time::Duration::from_secs(60), run)
            .await
            .expect("acquire must end within its budget");
        assert!(result.is_err(), "no session once the network stopped");
        assert!(started.elapsed() < std::time::Duration::from_secs(60));
    }

    /// A minimal JSON-RPC fork stand-in: `evm_snapshot` answers "0x1",
    /// `evm_revert` answers `reverts` (`None`: never answers), anything else
    /// `true`.
    async fn fake_fork(reverts: Option<bool>) -> String {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            while let Ok((mut sock, _)) = listener.accept().await {
                tokio::spawn(async move {
                    let mut buf = Vec::new();
                    let mut chunk = [0u8; 4096];
                    loop {
                        let Ok(n) = sock.read(&mut chunk).await else {
                            return;
                        };
                        if n == 0 {
                            return;
                        }
                        buf.extend_from_slice(&chunk[..n]);
                        let text = String::from_utf8_lossy(&buf).to_string();
                        let Some((head, body)) = text.split_once("\r\n\r\n") else {
                            continue;
                        };
                        let len = head
                            .lines()
                            .find_map(|l| {
                                l.to_ascii_lowercase()
                                    .strip_prefix("content-length:")
                                    .map(|v| v.trim().parse::<usize>().unwrap_or(0))
                            })
                            .unwrap_or(0);
                        if body.len() < len {
                            continue;
                        }
                        let req: serde_json::Value =
                            serde_json::from_str(&body[..len]).unwrap_or_default();
                        let result = match (req["method"].as_str(), reverts) {
                            (Some("evm_snapshot"), _) => serde_json::json!("0x1"),
                            // Never answers: the caller's deadline decides.
                            (Some("evm_revert"), None) => {
                                tokio::time::sleep(std::time::Duration::from_secs(3600)).await;
                                return;
                            }
                            (Some("evm_revert"), Some(r)) => serde_json::json!(r),
                            _ => serde_json::json!(true),
                        };
                        let out =
                            serde_json::json!({"jsonrpc":"2.0","id":req["id"],"result":result})
                                .to_string();
                        let reply = format!(
                            "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{out}",
                            out.len()
                        );
                        let _ = sock.write_all(reply.as_bytes()).await;
                        return;
                    }
                });
            }
        });
        format!("http://{addr}")
    }

    /// A revert that does not take marks the turn dirty, and the next turn starts from a fresh fork, never the dirty one. A clean
    /// teardown hands the fork on as it was.
    #[tokio::test]
    async fn a_failed_revert_never_hands_the_fork_on() {
        let deadline = std::time::Duration::from_secs(5);
        for (reverts, resets) in [(true, 0), (false, 1)] {
            let forks = ForkManager::new();
            let url = fake_fork(Some(reverts)).await;
            let turn = forks.exclusive("chain").await;
            let session = makinax::ext::SafeForkSession::attach(url, Address::ZERO)
                .await
                .unwrap();
            let session = SafeForkSession::guarded(session, turn, deadline)
                .await
                .unwrap();
            session.teardown().await;
            let next = forks.exclusive("chain").await;
            assert!(!*next, "the next turn never starts dirty");
            assert_eq!(forks.dirty_resets(), resets, "reverts={reverts}");
        }
    }

    /// A teardown whose revert runs out of time counts as failed: the next turn starts from a fresh fork.
    #[tokio::test]
    async fn a_teardown_that_times_out_leaves_a_fresh_fork_next() {
        let forks = ForkManager::new();
        let url = fake_fork(None).await;
        let turn = forks.exclusive("chain").await;
        let session = makinax::ext::SafeForkSession::attach(url, Address::ZERO)
            .await
            .unwrap();
        let session =
            SafeForkSession::guarded(session, turn, std::time::Duration::from_millis(300))
                .await
                .unwrap();
        let started = std::time::Instant::now();
        session.teardown().await;
        assert!(
            started.elapsed() < std::time::Duration::from_secs(5),
            "bounded"
        );
        let next = forks.exclusive("chain").await;
        assert!(!*next);
        assert_eq!(forks.dirty_resets(), 1);
    }

    /// Two setup checks asking for the same fork that never started do not wait for both timeouts in a row: a session that was
    /// waiting while the fork failed to start answers with that failure at once.
    #[tokio::test]
    async fn a_session_waiting_while_the_fork_failed_to_start_answers_at_once() {
        let s: Settings = toml::from_str("").unwrap();
        let forks = ForkManager::new();
        let held = forks.exclusive("failed-start-chain").await;
        let run = SafeForkSession::acquire(&s, &forks, "failed-start-chain", Address::ZERO);
        tokio::pin!(run);
        assert!(
            tokio::time::timeout(std::time::Duration::from_millis(200), &mut run)
                .await
                .is_err()
        );
        let why = "fork endpoint: the simulation for `failed-start-chain` did not start within 120 s, so nothing was simulated";
        forks.note_start_failure("failed-start-chain", why);
        drop(held);
        let answer = tokio::time::timeout(std::time::Duration::from_secs(2), run)
            .await
            .expect("answers at once, not after a second wait");
        assert_eq!(answer.err().as_deref(), Some(why));
    }

    /// An owner-batch fork session takes the chain's fork turn before it snapshots, like every other fork user.
    #[tokio::test]
    async fn a_session_waits_its_turn_on_the_chain() {
        let s: Settings = toml::from_str("").unwrap();
        let forks = ForkManager::new();
        let held = forks.exclusive("serial-session-chain").await;
        let run = SafeForkSession::acquire(&s, &forks, "serial-session-chain", Address::ZERO);
        tokio::pin!(run);
        assert!(
            tokio::time::timeout(std::time::Duration::from_millis(400), &mut run)
                .await
                .is_err(),
            "the session started while another fork user held the chain"
        );
        drop(held);
        let _ = tokio::time::timeout(std::time::Duration::from_secs(30), run)
            .await
            .expect("the session starts once the chain is released");
    }

    /// The infra string a producer reports as "NOT verified" keeps this product's exact wording for a mainnet-on-dev refusal
    /// (`fork endpoint: {e}` over this crate's own `Error::Config`).
    #[tokio::test]
    async fn acquire_on_a_dev_endpoint_keeps_the_exact_refusal_text() {
        let s: Settings = toml::from_str(
            r#"
[dev_rpc_urls]
base = "http://127.0.0.1:1/dev"
"#,
        )
        .unwrap();
        let err =
            match SafeForkSession::acquire(&s, &ForkManager::new(), "base", Address::ZERO).await {
                Err(e) => e,
                Ok(_) => panic!("a mainnet-targeted session must never attach to a dev endpoint"),
            };
        assert_eq!(
            err,
            "fork endpoint: refusing to run a MAINNET-targeted simulation on chain `base`'s dev endpoint: `dev_rpc_urls.base` is configured and every facts sim resolves to it, so the answer would describe dev state while the transaction goes to the live chain. Remove `dev_rpc_urls.base` for mainnet operation, or configure [tenderly] as the facts-sim backend."
        );
    }
}
