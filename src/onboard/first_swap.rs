//! Completion-screen first-swap probe: can a typical pair get a quote now?
//! Live quote only; the store is not in the signature so it cannot `put`.
//! Hung adapters become `unavailable` with the timeout named.

use super::driver_api::FirstSwap;

/// Canonical WETH, per chain id (mainnet WETH9 and Base's L2 predeploy). A chain
/// absent here yields the table-gap sentence, never a guessed address.
#[cfg(feature = "write")]
const WETH: &[(u64, &str)] = &[
    (1, "0xC02aaA39b223FE8D0A0e5C4F27eAD9083C756Cc2"),
    (8453, "0x4200000000000000000000000000000000000006"),
];

/// 0.01 WETH in wei: small enough to be quotable anywhere, large enough that
/// adapters do not refuse it as dust.
#[cfg(feature = "write")]
const PROBE_AMOUNT_WEI: u128 = 10_000_000_000_000_000;

/// How long an answer stays fresh; the cache keeps the 5s poll from hammering the
/// quote service.
#[cfg(feature = "write")]
pub const PROBE_TTL: std::time::Duration = std::time::Duration::from_secs(60);

/// The limbo bound: an in-flight probe older than this reads as `unavailable`
/// naming the timeout, and the next poll re-launches. Above `best_quote`'s own 10s
/// per-adapter timeout so a normal probe never trips it. Also the bound on a
/// permissions update's wait read, in both builds.
pub const PROBE_DEADLINE: std::time::Duration = std::time::Duration::from_secs(15);

/// Cap on a relayed adapter reason. Relaying it verbatim relies on the adapter
/// surface staying keyless: its errors name the chain, never a URL. The cap keeps a
/// pathological body from becoming the UI.
#[cfg(feature = "write")]
const REASON_CAP: usize = 300;

#[cfg(feature = "write")]
fn capped(why: String) -> String {
    if why.len() <= REASON_CAP {
        why
    } else {
        let mut cut = REASON_CAP;
        while !why.is_char_boundary(cut) {
            cut -= 1;
        }
        format!("{}…", &why[..cut])
    }
}

/// One live probe: the canonical pair through [`crate::quotes::best_quote`].
///
/// The signature is the store-untouched pin: adapters and a request in, a verdict
/// out, no [`crate::quotes::QuoteStore`], so this path cannot mint an entry ticket
/// for the swap gate.
#[cfg(feature = "write")]
pub async fn probe(
    adapters: &[std::sync::Arc<dyn crate::quotes::QuoteAdapter>],
    req: &crate::quotes::QuoteRequest<'_>,
) -> FirstSwap {
    match crate::quotes::best_quote(adapters, req).await {
        Ok(_) => FirstSwap::Available,
        Err(e) => FirstSwap::Unavailable {
            // The adapter surface's own words (market/RPC), capped: a retryable fact
            // about the market, never a verdict on Orbit.
            why: capped(e.to_string()),
        },
    }
}

/// The per-chain probe state. `Checking` is derived from it: it exists only while
/// an in-flight entry is under [`PROBE_DEADLINE`].
#[cfg(feature = "write")]
enum Slot {
    InFlight {
        since: std::time::Instant,
    },
    Answered {
        at: std::time::Instant,
        result: FirstSwap,
    },
}

/// The cache the rail endpoint reads through. One per Service.
#[cfg(feature = "write")]
#[derive(Default)]
pub struct ProbeCache {
    slots: std::sync::Mutex<std::collections::HashMap<String, Slot>>,
}

#[cfg(feature = "write")]
impl ProbeCache {
    /// The poll-side read: a fresh answer verbatim; an in-flight probe under deadline
    /// as `Checking`; a hung one as `Unavailable` naming the timeout (the slot is
    /// cleared so the next poll re-launches); a miss or stale answer marks in-flight
    /// and asks the caller to launch.
    ///
    /// Returns `(verdict, should_launch)`; the launch itself is the caller's.
    pub fn read(&self, chain: &str) -> (FirstSwap, bool) {
        let mut slots = self.slots.lock().unwrap();
        match slots.get(chain) {
            Some(Slot::Answered { at, result }) if at.elapsed() < PROBE_TTL => {
                (result.clone(), false)
            }
            Some(Slot::InFlight { since }) => {
                if since.elapsed() < PROBE_DEADLINE {
                    (FirstSwap::Checking, false)
                } else {
                    // A hung probe reads as unavailable with the timeout named, and the
                    // cleared slot makes the next poll re-probe.
                    slots.remove(chain);
                    (
                        FirstSwap::Unavailable {
                            why: format!(
                                "the swap-quote probe did not answer within {}s — the quote \
                                 services may be slow or unreachable right now; the next check \
                                 retries",
                                PROBE_DEADLINE.as_secs()
                            ),
                        },
                        false,
                    )
                }
            }
            _ => {
                slots.insert(
                    chain.to_string(),
                    Slot::InFlight {
                        since: std::time::Instant::now(),
                    },
                );
                (FirstSwap::Checking, true)
            }
        }
    }

    /// The probe task's write-back.
    pub fn record(&self, chain: &str, result: FirstSwap) {
        self.slots.lock().unwrap().insert(
            chain.to_string(),
            Slot::Answered {
                at: std::time::Instant::now(),
                result,
            },
        );
    }
}

/// The canonical probe pair for a chain, or the table-gap sentence.
#[cfg(feature = "write")]
pub fn probe_pair(
    chain_id: u64,
) -> Result<(alloy::primitives::Address, alloy::primitives::Address), FirstSwap> {
    let weth: alloy::primitives::Address = match WETH
        .iter()
        .find(|(c, _)| *c == chain_id)
        .and_then(|(_, a)| a.parse().ok())
    {
        Some(a) => a,
        None => {
            return Err(FirstSwap::Unavailable {
                why: format!(
                    "no canonical probe pair for chain id {chain_id} — Orbit does not know a \
                     typical swap to ask about here, which says nothing about whether swaps work"
                ),
            });
        }
    };
    match crate::chain::assets::usdc_for(chain_id) {
        Some(usdc) => Ok((weth, usdc)),
        None => Err(FirstSwap::Unavailable {
            why: format!(
                "no canonical probe pair for chain id {chain_id} — Orbit does not know a \
                 typical swap to ask about here, which says nothing about whether swaps work"
            ),
        }),
    }
}

/// The probe amount, exposed for the request builder.
#[cfg(feature = "write")]
pub fn probe_amount() -> alloy::primitives::U256 {
    alloy::primitives::U256::from(PROBE_AMOUNT_WEI)
}

/// Read-only build: this build does not probe swaps (quote adapters are
/// write-gated), and `None` is the spelling of that. Renderers show it as "not
/// checked in this build", never as "cannot swap" or a fake "checking".
#[cfg(not(feature = "write"))]
pub fn none_because_this_build_cannot_probe() -> Option<FirstSwap> {
    None
}

#[cfg(all(test, not(feature = "write")))]
mod read_only_pin {
    /// In the read-only build the producer's answer is `None`: it has no quote
    /// adapters to ask.
    #[test]
    fn the_read_only_build_answers_none_and_only_none() {
        assert!(super::none_because_this_build_cannot_probe().is_none());
    }
}

#[cfg(all(test, feature = "write"))]
mod tests {
    use super::*;

    #[test]
    fn the_probe_pair_is_the_canonical_table_and_gaps_are_named() {
        let (weth, usdc) = probe_pair(8453).expect("base has a pair");
        assert_eq!(
            format!("{weth:?}"),
            "0x4200000000000000000000000000000000000006"
        );
        // USDC comes from the CCTP table, shared with x402 recognition.
        assert_eq!(usdc, crate::chain::assets::usdc_for(8453).unwrap());
        // The table gap names itself and claims nothing about swaps.
        let Err(FirstSwap::Unavailable { why }) = probe_pair(424242) else {
            panic!("unknown chain must be the table-gap sentence");
        };
        assert!(why.contains("no canonical probe pair"));
        assert!(why.contains("says nothing about whether swaps work"));
    }

    #[test]
    fn checking_ends_without_success_and_the_next_tick_reprobes() {
        let cache = ProbeCache::default();
        // Miss: mark in-flight, ask the caller to launch.
        let (v, launch) = cache.read("base");
        assert_eq!(v, FirstSwap::Checking);
        assert!(launch);
        // Under deadline: still checking, no second launch (no task pile-up).
        let (v, launch) = cache.read("base");
        assert_eq!(v, FirstSwap::Checking);
        assert!(!launch);
        // Hang the probe past the deadline: unavailable naming the timeout…
        cache.slots.lock().unwrap().insert(
            "base".into(),
            Slot::InFlight {
                since: std::time::Instant::now()
                    - PROBE_DEADLINE
                    - std::time::Duration::from_secs(1),
            },
        );
        let (v, _) = cache.read("base");
        let FirstSwap::Unavailable { why } = v else {
            panic!("a hung probe must resolve, not check forever");
        };
        assert!(why.contains("did not answer within"));
        // …and the tick after re-probes rather than trusting a dead task.
        let (v, launch) = cache.read("base");
        assert_eq!(v, FirstSwap::Checking);
        assert!(launch);
    }

    #[test]
    fn answers_are_served_fresh_and_reprobed_stale() {
        let cache = ProbeCache::default();
        cache.record("base", FirstSwap::Available);
        let (v, launch) = cache.read("base");
        assert_eq!(v, FirstSwap::Available);
        assert!(!launch);
        // Age the answer past the TTL: the next read re-launches.
        cache.slots.lock().unwrap().insert(
            "base".into(),
            Slot::Answered {
                at: std::time::Instant::now() - PROBE_TTL - std::time::Duration::from_secs(1),
                result: FirstSwap::Available,
            },
        );
        let (v, launch) = cache.read("base");
        assert_eq!(v, FirstSwap::Checking);
        assert!(launch);
    }

    struct FailingAdapter;
    #[async_trait::async_trait]
    impl crate::quotes::QuoteAdapter for FailingAdapter {
        fn name(&self) -> &'static str {
            "failing"
        }
        async fn quote(
            &self,
            _req: &crate::quotes::QuoteRequest<'_>,
        ) -> makinax::ext::Result<crate::quotes::Quote> {
            Err(makinax::ext::Error::Rpc("the market is on fire".into()))
        }
    }

    #[tokio::test]
    async fn an_adapter_failure_is_unavailable_with_the_adapters_own_words() {
        let adapters: Vec<std::sync::Arc<dyn crate::quotes::QuoteAdapter>> =
            vec![std::sync::Arc::new(FailingAdapter)];
        let (weth, usdc) = probe_pair(8453).unwrap();
        let req = crate::quotes::QuoteRequest {
            chain: "base",
            input_token: weth,
            output_token: usdc,
            input_amount: probe_amount(),
            slippage_bps: 50,
            module: alloy::primitives::Address::ZERO,
        };
        let FirstSwap::Unavailable { why } = probe(&adapters, &req).await else {
            panic!("a failing adapter is a market reason, not availability");
        };
        assert!(why.contains("the market is on fire"), "verbatim: {why}");
    }

    #[test]
    fn relayed_reasons_are_capped() {
        let long = "x".repeat(1000);
        let c = capped(long);
        assert!(c.len() <= REASON_CAP + "…".len());
        assert!(c.ends_with('…'));
        assert_eq!(capped("short".into()), "short");
    }

    /// The display probe never writes the quote store: a stored quote is not
    /// single-use, so one minted by a display probe stays executable by anything
    /// holding its id until it expires. Held at source level.
    #[test]
    fn the_display_probe_never_mints_a_reusable_quote() {
        const SRC: &str = include_str!("first_swap.rs");
        // Positive control: the read this module is allowed to make. The needle is
        // assembled, because SRC is this whole file and a spelled-out needle would
        // find itself and pass over a module that no longer probes.
        let reads_an_adapter = concat!("quotes::best_", "quote(");
        assert!(
            SRC.contains(reads_an_adapter),
            "the probe no longer reads an adapter — this guard would then be watching nothing"
        );
        // Assembled for the same reason: the guard must not match itself.
        let mint = concat!(".", "put", "(");
        assert!(
            !SRC.contains(mint),
            "the first-swap probe must never mint into the quote store: a display probe's \
             quote is executable by whoever holds its id until it expires"
        );
    }
}
