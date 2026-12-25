use super::*;
use crate::onboard::reference_reads::IMulticall3;
use alloy::{primitives::Bytes, providers::ProviderBuilder};

fn cfg(chain: &str) -> MachineConfig {
    let mut settings = crate::setup::requirements::tests_support::demo_settings(false);
    let mut cfg = settings.machines.pop_first().unwrap().1;
    cfg.chain = chain.into();
    cfg.safe = Address::repeat_byte(0x77);
    cfg
}

/// One batch answer; `None` is a read that failed.
fn answer(amounts: &[Option<u64>]) -> Bytes {
    let rows = amounts
        .iter()
        .map(|a| IMulticall3::Result3 {
            success: a.is_some(),
            returnData: a
                .map(|v| U256::from(v).to_be_bytes::<32>().to_vec())
                .unwrap_or_default()
                .into(),
        })
        .collect::<Vec<_>>();
    IMulticall3::aggregate3Call::abi_encode_returns(&rows).into()
}

async fn seen(chain: &str, reply: Option<Bytes>) -> Holds {
    let a = alloy::providers::mock::Asserter::new();
    match reply {
        Some(b) => a.push_success(&b),
        None => a.push_failure_msg("over rate limit"),
    }
    let p = ProviderBuilder::new().connect_mocked_client(a).erased();
    look(&p, &cfg(chain), 5).await.holds
}

/// "Nothing found" is only said when every balance was answered and is zero.
#[tokio::test]
async fn nothing_is_only_said_after_a_full_answer() {
    // Base: its own coin, USDC and WETH, in one request.
    for (amounts, holds) in [
        (vec![Some(0), Some(0), Some(0)], Holds::NothingFound),
        (vec![Some(1), Some(0), Some(0)], Holds::Something),
        (vec![Some(0), Some(0), Some(9)], Holds::Something),
        (vec![None, Some(9), None], Holds::Something),
        (vec![Some(0), None, Some(0)], Holds::Unknown),
        (vec![Some(0)], Holds::Unknown),
    ] {
        assert_eq!(
            seen("base", Some(answer(&amounts))).await,
            holds,
            "{amounts:?}"
        );
    }
    assert_eq!(seen("base", None).await, Holds::Unknown);
    assert_eq!(seen("base", Some(Bytes::new())).await, Holds::Unknown);
    // No token known there: an empty coin balance isn't the whole answer.
    let odd = seen("a-network-orbit-does-not-know", Some(answer(&[Some(0)])));
    assert_eq!(odd.await, Holds::Unknown);
}

#[test]
fn on_hyperevm_both_places_must_be_empty() {
    use Holds::{NothingFound, Something, Unknown};
    for (here, there, holds) in [
        (NothingFound, Some(false), NothingFound),
        (NothingFound, Some(true), Something),
        (Unknown, Some(true), Something),
        (NothingFound, None, Unknown),
        (Unknown, Some(false), Unknown),
    ] {
        assert_eq!(both(here, there), holds, "{here:?} {there:?}");
    }
}

/// Four looks a day, also when none is answered, and a new one for another wallet.
#[test]
fn a_wallet_is_looked_at_four_times_a_day() {
    let cfg = cfg("base");
    let mut last: Option<Look> = None;
    let mut looks = 0;
    for now in (0..24 * 3_600).step_by(60) {
        if due(last.as_ref(), &cfg, now) {
            looks += 1;
            last = Some(Look {
                chain: cfg.chain.clone(),
                safe: cfg.safe,
                at: now,
                holds: Holds::Unknown,
            });
        }
    }
    assert_eq!(looks, 4);
    let mut other = cfg.clone();
    other.safe = Address::repeat_byte(0x78);
    assert!(due(last.as_ref(), &other, 24 * 3_600 - 60));
    assert_eq!(
        LeftOut::not_set_up("old", None, &other, last.as_ref()).holds,
        Holds::Unknown
    );
}
