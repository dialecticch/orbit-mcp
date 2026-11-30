//! A new network's Safe gets the owners and threshold the source Safe has now, read through
//! Orbit's reference connections (never the connection the agent can change). The saved copy
//! from setup is used only when it agrees with the chain (its order keeps the same Safe
//! address). When the chain cannot be read, or a recorded owner set disagrees with it, there is
//! no copy: the caller falls back to the owner reviewing the saved wallets.
use super::add_chain_context::Source;
use alloy::primitives::Address;

/// Where the copied owners came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Provenance {
    /// The saved setup answers, which the chain confirmed just now.
    SavedMatchesChain,
    /// Read from the chain just now (no saved copy, or it differed).
    Chain,
}

/// The source Safe's current owners and threshold.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Copied {
    pub owners: Vec<Address>,
    pub threshold: u64,
    pub provenance: Provenance,
}

impl Copied {
    /// The block an add-network answer carries.
    pub fn view(&self, source: &Source) -> serde_json::Value {
        serde_json::json!({
            "from_safe": source.machine,
            "from_chain": source.chain,
            "owners": self.owners.iter().map(|a| a.to_checksum(None)).collect::<Vec<_>>(),
            "threshold": self.threshold,
            "read_from_chain": true,
            "provenance": self.provenance,
        })
    }
}

/// Order-independent equality of two owner sets.
fn same_set(a: &[Address], b: &[Address]) -> bool {
    let mut a = a.to_vec();
    let mut b = b.to_vec();
    a.sort();
    b.sort();
    a == b
}

/// Decide the copy from what was read. Pure, so every case is testable.
/// `pinned`: the trusted owner record for the source Safe, if any; when one
/// exists the chain must agree with it, or there is no copy.
pub fn decide(
    source: &Source,
    pinned: Result<Option<super::owner_pin::OwnerPin>, String>,
    live: Result<(Vec<Address>, u64), String>,
) -> Result<Copied, String> {
    let (live_owners, live_threshold) = live?;
    let pinned = pinned?;
    if let Some(pin) = &pinned
        && !pin.matches(&live_owners, live_threshold)
    {
        return Err(
            "The wallets that control the source Safe on the network are not the ones Orbit has on record".into(),
        );
    }
    if live_owners.is_empty() || live_threshold == 0 || live_threshold > live_owners.len() as u64 {
        return Err("The wallets that control the source Safe could not be read".into());
    }
    let saved: Vec<Address> = source
        .owners
        .iter()
        .filter_map(|a| a.parse().ok())
        .collect();
    if saved.len() == source.owners.len()
        && !saved.is_empty()
        && source.threshold == Some(live_threshold)
        && same_set(&saved, &live_owners)
    {
        return Ok(Copied {
            owners: saved,
            threshold: live_threshold,
            provenance: Provenance::SavedMatchesChain,
        });
    }
    Ok(Copied {
        owners: live_owners,
        threshold: live_threshold,
        provenance: Provenance::Chain,
    })
}

/// One set of raw chain reads serves an add-network for this long (status polls,
/// record_rpc_profile), so reads are not repeated and the answer does not flip. Only the RAW
/// reads are cached: the trust decision ([`decide`] against the owner pin) runs on every call,
/// and the checks that let the owner skip a review use [`read_fresh`].
pub const CACHE_TTL: std::time::Duration = std::time::Duration::from_secs(60);

/// The whole read is bounded by this.
pub const READ_DEADLINE: std::time::Duration = std::time::Duration::from_secs(15);

/// The cache key: the state directory, the source Safe, the pin (its
/// wallets and threshold, or none) and the saved owners and threshold, so a
/// changed record never reuses reads made under another.
type CacheKey = (
    std::path::PathBuf,
    u64,
    Address,
    Option<(Vec<Address>, u64)>,
    (Vec<String>, Option<u64>),
);
type RawRead = Result<(Vec<Address>, u64), String>;
type Cache = std::collections::HashMap<CacheKey, (std::time::Instant, RawRead)>;

fn cache() -> &'static std::sync::Mutex<Cache> {
    static CACHE: std::sync::OnceLock<std::sync::Mutex<Cache>> = std::sync::OnceLock::new();
    CACHE.get_or_init(Default::default)
}

/// Forget this state directory's cached reads (tests that change the
/// references mid-test).
#[cfg(test)]
pub fn forget_cached(state_dir: &std::path::Path) {
    cache()
        .lock()
        .unwrap()
        .retain(|(dir, ..), _| dir != state_dir);
}

/// The copy for display and the chat rail: raw reads reused for
/// [`CACHE_TTL`], the trust decision made now.
pub async fn read(state_dir: &std::path::Path, source: &Source) -> Result<Copied, String> {
    read_with(state_dir, source, true).await
}

/// The copy from fresh reads: for the checks that let the owner skip a
/// review (the recorded-inputs comparison, the context's review flag).
pub async fn read_fresh(state_dir: &std::path::Path, source: &Source) -> Result<Copied, String> {
    read_with(state_dir, source, false).await
}

/// Read the source Safe's current owners through the reference connections:
/// one reference must agree with a recorded owner set, two must agree with
/// each other when there is none (fewer answers fail closed). Any failure
/// is `Err`, and the caller falls back to the owner's review.
async fn read_with(
    state_dir: &std::path::Path,
    source: &Source,
    cached: bool,
) -> Result<Copied, String> {
    use super::owner_pin;
    let pinned = owner_pin::trusted(
        state_dir,
        &owner_pin::quick_setup_chain_key(&source.chain),
        source.chain_id,
        source.safe,
    );
    let pin_key = match &pinned {
        Ok(Some(pin)) => Some((pin.owners.clone(), pin.threshold)),
        _ => None,
    };
    let min_agree = if matches!(pinned, Ok(Some(_))) { 1 } else { 2 };
    let key: CacheKey = (
        state_dir.to_path_buf(),
        source.chain_id,
        source.safe,
        pin_key,
        (source.owners.clone(), source.threshold),
    );
    let hit = if cached {
        cache()
            .lock()
            .unwrap()
            .get(&key)
            .filter(|(at, _)| at.elapsed() < CACHE_TTL)
            .map(|(_, raw)| raw.clone())
    } else {
        None
    };
    let live = match hit {
        Some(raw) => raw,
        None => {
            let raw = super::reference_rpc::agreed_owner_set_quick(
                &source.chain,
                source.safe,
                min_agree,
                READ_DEADLINE,
            )
            .await;
            cache()
                .lock()
                .unwrap()
                .insert(key, (std::time::Instant::now(), raw.clone()));
            raw
        }
    };
    decide(source, pinned, live)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::onboard::owner_pin::{OwnerPin, PinSource};

    const SAFE: Address = Address::repeat_byte(0x5a);
    const A: Address = Address::repeat_byte(0xa1);
    const B: Address = Address::repeat_byte(0xb2);
    const C: Address = Address::repeat_byte(0xc3);

    fn source(owners: &[Address], threshold: Option<u64>) -> Source {
        Source {
            machine: "base-safe".into(),
            chain: "base".into(),
            chain_id: 8453,
            safe: SAFE,
            module: None,
            owners: owners.iter().map(|a| a.to_checksum(None)).collect(),
            threshold,
            owner_provenance: "saved_receipt",
            current_verified: false,
            deployment_receipt_matches: true,
        }
    }

    #[test]
    fn the_saved_copy_is_used_only_when_the_chain_agrees() {
        // Same set and threshold, chain order differs: the saved order stays.
        let copied = decide(&source(&[B, A], Some(1)), Ok(None), Ok((vec![A, B], 1))).unwrap();
        assert_eq!(copied.owners, vec![B, A]);
        assert_eq!(copied.provenance, Provenance::SavedMatchesChain);
        // The chain moved on: the chain wins.
        let copied = decide(&source(&[A, B], Some(1)), Ok(None), Ok((vec![A, C], 2))).unwrap();
        assert_eq!(copied.owners, vec![A, C]);
        assert_eq!(copied.threshold, 2);
        assert_eq!(copied.provenance, Provenance::Chain);
        // No saved copy: the chain.
        let copied = decide(&source(&[], None), Ok(None), Ok((vec![A], 1))).unwrap();
        assert_eq!(copied.provenance, Provenance::Chain);
    }

    #[test]
    fn an_unread_chain_or_a_disagreeing_record_is_no_copy() {
        assert!(decide(&source(&[A], Some(1)), Ok(None), Err("down".into())).is_err());
        let pin = OwnerPin::new(8453, SAFE, &[A], 1, PinSource::SetupBatch).unwrap();
        assert!(
            decide(
                &source(&[A], Some(1)),
                Ok(Some(pin.clone())),
                Ok((vec![C], 1))
            )
            .is_err()
        );
        assert!(
            decide(
                &source(&[A], Some(1)),
                Err("unreadable".into()),
                Ok((vec![A], 1))
            )
            .is_err()
        );
        assert!(decide(&source(&[A], Some(1)), Ok(Some(pin)), Ok((vec![A], 1))).is_ok());
        assert!(decide(&source(&[A], Some(1)), Ok(None), Ok((vec![A], 2))).is_err());
    }

    /// Through the reference stubs: two agreeing references copy; none fail
    /// closed.
    #[tokio::test]
    async fn the_read_goes_through_the_references() {
        use crate::onboard::rpc_stub_tests_support as rpc;
        let dir = tempfile::tempdir().unwrap();
        crate::onboard::reference_rpc::set_test_references(vec![]);
        assert!(
            read_fresh(dir.path(), &source(&[A], Some(1)))
                .await
                .is_err()
        );
        let mut urls = Vec::new();
        for _ in 0..2 {
            let stub = rpc::state(16, 0x11);
            stub.lock().unwrap().owners.insert(SAFE, (vec![A, B], 2));
            urls.push(rpc::serve(stub).await);
        }
        crate::onboard::reference_rpc::set_test_references(urls);
        let copied = read(dir.path(), &source(&[B, A], Some(2))).await.unwrap();
        assert_eq!(copied.owners, vec![B, A]);
        assert_eq!(copied.threshold, 2);
        // The next read within the TTL reuses the raw reads, even
        // with every reference gone: the answer does not flip. A fresh read
        // does not reuse them.
        crate::onboard::reference_rpc::set_test_references(vec![]);
        assert_eq!(
            read(dir.path(), &source(&[B, A], Some(2))).await.unwrap(),
            copied
        );
        assert!(
            read_fresh(dir.path(), &source(&[B, A], Some(2)))
                .await
                .is_err()
        );
        // The trust decision is made again on every call: a pin recorded
        // after the reads were cached, which the chain does not match,
        // refuses the copy.
        crate::onboard::owner_pin::save_first(
            dir.path(),
            "base",
            &OwnerPin::new(8453, SAFE, &[C], 1, PinSource::SetupBatch).unwrap(),
        )
        .unwrap();
        assert!(read(dir.path(), &source(&[B, A], Some(2))).await.is_err());
    }

    /// Every reachable reference is asked and must agree, and with no pin one answer is too few.
    #[tokio::test]
    async fn every_reference_must_agree_and_one_is_too_few_without_a_pin() {
        use crate::onboard::rpc_stub_tests_support as rpc;
        async fn serve(owners: Vec<Address>) -> String {
            let stub = rpc::state(16, 0x11);
            stub.lock().unwrap().owners.insert(SAFE, (owners, 1));
            rpc::serve(stub).await
        }
        let dir = tempfile::tempdir().unwrap();
        crate::onboard::reference_rpc::set_test_references(vec![
            serve(vec![A]).await,
            serve(vec![A]).await,
            serve(vec![C]).await,
        ]);
        assert!(
            read_fresh(dir.path(), &source(&[A], Some(1)))
                .await
                .is_err(),
            "a disagreeing third reference"
        );
        crate::onboard::reference_rpc::set_test_references(vec![serve(vec![A]).await]);
        assert!(
            read_fresh(dir.path(), &source(&[A], Some(1)))
                .await
                .is_err(),
            "one answer, no pin"
        );
        crate::onboard::reference_rpc::set_test_references(vec![
            serve(vec![A]).await,
            "http://127.0.0.1:1".into(),
        ]);
        assert!(
            read_fresh(dir.path(), &source(&[A], Some(1)))
                .await
                .is_err(),
            "one of two answered, no pin"
        );
        crate::onboard::reference_rpc::set_test_references(vec![
            serve(vec![A]).await,
            serve(vec![A]).await,
        ]);
        assert!(read_fresh(dir.path(), &source(&[A], Some(1))).await.is_ok());
    }
}
