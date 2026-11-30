//! A simulation receipt is valid for the same 40 s wall-clock window on every chain. The
//! library's block-based lifetime is set to an unreachable backstop; this window is the rule.
//! Issue time is the in-process stamp, or, for a receipt another Orbit process issued, the
//! receipt file's modification time.
use std::{
    collections::HashMap,
    path::Path,
    sync::{Mutex, OnceLock},
};

use crate::writes::SimReceipt;

pub const WINDOW_S: i64 = 40;
pub const BLOCK_TTL_BACKSTOP: u64 = u64::MAX / 4;

fn issued() -> &'static Mutex<HashMap<String, i64>> {
    static ISSUED: OnceLock<Mutex<HashMap<String, i64>>> = OnceLock::new();
    ISSUED.get_or_init(Default::default)
}

pub fn stamp(id: &str, now: i64) {
    let mut map = issued()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    map.retain(|_, t| now - *t <= 600);
    map.insert(id.to_string(), now);
}

fn well_formed(id: &str) -> bool {
    id.strip_prefix("sim_")
        .is_some_and(|h| h.len() == 64 && h.bytes().all(|b| b.is_ascii_hexdigit()))
}

pub fn issued_unix(state_dir: &Path, id: &str) -> Option<i64> {
    if let Some(t) = issued()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .get(id)
    {
        return Some(*t);
    }
    if !well_formed(id) {
        return None;
    }
    let modified = std::fs::metadata(state_dir.join("sim-receipts").join(id))
        .ok()?
        .modified()
        .ok()?;
    Some(
        modified
            .duration_since(std::time::UNIX_EPOCH)
            .ok()?
            .as_secs() as i64,
    )
}

pub fn check(state_dir: &Path, id: &str, now: i64) -> crate::Result<()> {
    match issued_unix(state_dir, id) {
        None => Err(crate::Error::SimulationRequired),
        // A stamp from the future (a clock stepped back, a skewed file time)
        // is not trusted as fresh: it costs one re-simulation.
        Some(t) if now < t || now - t > WINDOW_S => Err(crate::Error::SimulationExpired {
            age_s: now - t,
            window_s: WINDOW_S,
        }),
        Some(_) => Ok(()),
    }
}

pub fn serialize_receipt<S: serde::Serializer>(r: &SimReceipt, s: S) -> Result<S::Ok, S::Error> {
    use serde::ser::SerializeStruct;
    let mut st = s.serialize_struct("SimReceipt", 3)?;
    st.serialize_field("id", &r.id)?;
    st.serialize_field("issued_block", &r.issued_block)?;
    st.serialize_field("valid_for_s", &WINDOW_S)?;
    st.end()
}

#[cfg(test)]
mod tests {
    use super::*;

    const ID: &str = "sim_aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";

    /// HyperEVM makes ~1 block a second, so 25 s is ~25 blocks: the window is wall-clock, not
    /// block-based.
    #[test]
    fn a_receipt_25_seconds_old_is_fresh_whatever_the_block_count() {
        let dir = tempfile::tempdir().unwrap();
        // Anchored on the real clock: the shared stamp map prunes entries
        // older than 600 s whenever any other test stamps.
        let t0 = chrono::Utc::now().timestamp();
        stamp(ID, t0);
        check(dir.path(), ID, t0 + 25).unwrap();
        check(dir.path(), ID, t0 + 40).unwrap();
        assert!(matches!(
            check(dir.path(), ID, t0 + 41),
            Err(crate::Error::SimulationExpired {
                age_s: 41,
                window_s: 40
            })
        ));
    }

    #[test]
    fn a_receipt_written_by_another_process_ages_from_its_file() {
        let dir = tempfile::tempdir().unwrap();
        let other = "sim_bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
        std::fs::create_dir_all(dir.path().join("sim-receipts")).unwrap();
        std::fs::write(dir.path().join("sim-receipts").join(other), "x 1").unwrap();
        let written = issued_unix(dir.path(), other).expect("file time");
        check(dir.path(), other, written + 10).unwrap();
        assert!(check(dir.path(), other, written + 41).is_err());
    }

    /// A stamp from the future (a clock stepped back, a skewed
    /// file time) is not fresh; it costs one re-simulation.
    #[test]
    fn a_receipt_stamped_in_the_future_is_expired() {
        let dir = tempfile::tempdir().unwrap();
        let id = "sim_dddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddd";
        let t0 = chrono::Utc::now().timestamp();
        stamp(id, t0 + 5);
        assert!(matches!(
            check(dir.path(), id, t0),
            Err(crate::Error::SimulationExpired { .. })
        ));
    }

    #[test]
    fn an_unknown_receipt_is_never_fresh() {
        let dir = tempfile::tempdir().unwrap();
        let unknown = "sim_cccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccc";
        assert!(matches!(
            check(dir.path(), unknown, 1),
            Err(crate::Error::SimulationRequired)
        ));
        assert!(issued_unix(dir.path(), "../../etc/passwd").is_none());
    }

    #[test]
    fn the_receipt_shows_its_window_not_a_block_deadline() {
        #[derive(serde::Serialize)]
        struct W {
            #[serde(serialize_with = "serialize_receipt")]
            r: crate::writes::SimReceipt,
        }
        let v = serde_json::to_value(W {
            r: crate::writes::SimReceipt {
                id: "sim_x".into(),
                issued_block: 10,
                expires_block: 30,
            },
        })
        .unwrap();
        assert_eq!(
            v["r"],
            serde_json::json!({"id": "sim_x", "issued_block": 10, "valid_for_s": 40})
        );
    }
}
