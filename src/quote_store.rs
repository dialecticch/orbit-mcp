//! This product's TTL'd quote store (stateful, so it stays here; the quote
//! types and adapters live in `makinax::ext`).

use std::{collections::HashMap, sync::Mutex, time::Instant};

use alloy::primitives::keccak256;

use crate::error::{Error, Result};
use crate::quotes::Quote;

pub struct StoredQuote {
    pub machine: String,
    pub quote: Quote,
}

/// TTL'd quote store. NOT single-use: simulate and execute within the TTL
/// resolve the SAME materialized order (identical calldata ⇒ same call_key ⇒
/// the sim receipt matches). Expiry is the only invalidation.
pub struct QuoteStore {
    ttl_s: u64,
    by_id: Mutex<HashMap<String, (StoredQuote, Instant)>>,
}

impl QuoteStore {
    pub fn new(ttl_s: u64) -> Self {
        Self {
            ttl_s,
            by_id: Mutex::new(HashMap::new()),
        }
    }

    pub fn put(&self, machine: &str, quote: Quote) -> String {
        let mut seed = Vec::new();
        seed.extend_from_slice(machine.as_bytes());
        seed.extend_from_slice(quote.adapter.as_bytes());
        seed.extend_from_slice(quote.input_token.as_slice());
        seed.extend_from_slice(quote.output_token.as_slice());
        seed.extend_from_slice(&quote.input_amount.to_be_bytes::<32>());
        seed.extend_from_slice(&quote.data);
        let id = format!("q_{:x}", keccak256(&seed));
        let mut m = self.by_id.lock().unwrap();
        // GC expired entries opportunistically.
        let ttl = std::time::Duration::from_secs(self.ttl_s);
        m.retain(|_, (_, t)| t.elapsed() < ttl);
        m.insert(
            id.clone(),
            (
                StoredQuote {
                    machine: machine.to_string(),
                    quote,
                },
                Instant::now(),
            ),
        );
        id
    }

    pub fn get_fresh(&self, id: &str, machine: &str) -> Result<Quote> {
        let m = self.by_id.lock().unwrap();
        let (stored, at) = m
            .get(id)
            .ok_or_else(|| Error::QuoteNotFound(id.to_string()))?;
        if stored.machine != machine {
            return Err(Error::QuoteNotFound(id.to_string()));
        }
        let age = at.elapsed().as_secs();
        if age >= self.ttl_s {
            return Err(Error::QuoteStale {
                age_s: age,
                ttl_s: self.ttl_s,
            });
        }
        Ok(stored.quote.clone())
    }

    /// The stored quote regardless of age — ONLY for extracting re-quote
    /// parameters (never for executing stale calldata).
    pub fn get_even_if_stale(&self, id: &str, machine: &str) -> Result<Quote> {
        let m = self.by_id.lock().unwrap();
        let (stored, _) = m
            .get(id)
            .ok_or_else(|| Error::QuoteNotFound(id.to_string()))?;
        if stored.machine != machine {
            return Err(Error::QuoteNotFound(id.to_string()));
        }
        Ok(stored.quote.clone())
    }

    /// The stored quote whose router calldata is `data`, whatever its age; only for
    /// stating what a refused order was expected to return (never for executing).
    pub fn find_by_calldata(&self, machine: &str, data: &[u8]) -> Option<Quote> {
        let m = self.by_id.lock().ok()?;
        m.values()
            .find(|(s, _)| s.machine == machine && s.quote.data.as_ref() == data)
            .map(|(s, _)| s.quote.clone())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::quotes::min_out_for;
    use alloy::primitives::{Address, Bytes, U256};

    fn q(adapter: &'static str, out: u64) -> Quote {
        Quote {
            slippage_bps: 50,
            adapter,
            input_token: Address::repeat_byte(1),
            output_token: Address::repeat_byte(2),
            input_amount: U256::from(100u64),
            expected_out: U256::from(out),
            min_out: min_out_for(U256::from(out), 50),
            data: Bytes::from(vec![1, 2]),
            execution_target: Address::repeat_byte(3),
            approval_target: Address::repeat_byte(3),
            price_impact_pct: None,
            valid_hint_s: 30,
        }
    }

    #[test]
    fn store_ttl_and_lookup_rules() {
        let s = QuoteStore::new(1);
        let id = s.put("m1", q("kyber", 100));
        // fresh + repeatable (NOT single-use)
        assert!(s.get_fresh(&id, "m1").is_ok());
        assert!(s.get_fresh(&id, "m1").is_ok());
        // wrong machine → not found (no oracle for other machines' quotes)
        assert!(matches!(
            s.get_fresh(&id, "m2"),
            Err(Error::QuoteNotFound(_))
        ));
        // unknown id
        assert!(matches!(
            s.get_fresh("q_nope", "m1"),
            Err(Error::QuoteNotFound(_))
        ));
        // expiry
        std::thread::sleep(std::time::Duration::from_millis(1100));
        assert!(matches!(
            s.get_fresh(&id, "m1"),
            Err(Error::QuoteStale { .. })
        ));
    }
}
