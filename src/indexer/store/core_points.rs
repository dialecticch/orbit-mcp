use super::*;

/// One hourly reading of a wallet's Hyperliquid Core value, in USD. `usd`
/// is `None` when Core could not be read at all; `partial` is set when
/// only part of it could be counted.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct CorePoint {
    pub ts_unix: i64,
    pub usd: Option<String>,
    pub partial: bool,
    /// Whether spot was the whole account when this was taken (unified and portfolio margin).
    /// `None` when that wasn't known, and on every reading of a release that counted such an
    /// account another way.
    pub spot_is_all: Option<bool>,
}

fn db(what: &'static str) -> impl Fn(rusqlite::Error) -> Error {
    move |e| {
        Error::Internal(eyre::eyre!(
            "{}",
            crate::redact::scrub(&format!("{what}: {e}"))
        ))
    }
}

impl IndexerStore {
    /// Records one Core reading. A second reading at the same second
    /// replaces the first.
    pub fn insert_core_point(&self, machine: &str, point: &CorePoint) -> Result<()> {
        self.own_history(machine)?;
        self.conn
            .execute(
                "INSERT OR REPLACE INTO core_points (machine, ts_unix, usd, partial, spot_is_all) \
                 VALUES (?1, ?2, ?3, ?4, ?5)",
                params![
                    machine,
                    point.ts_unix,
                    point.usd,
                    point.partial as i64,
                    point.spot_is_all
                ],
            )
            .map_err(db("insert core point"))?;
        Ok(())
    }

    /// Core readings in `[from_unix, to_unix]`, oldest first.
    pub fn core_points(
        &self,
        machine: &str,
        from_unix: i64,
        to_unix: i64,
    ) -> Result<Vec<CorePoint>> {
        self.own_history(machine)?;
        let mut stmt = self
            .conn
            .prepare_cached(
                "SELECT ts_unix, usd, partial, spot_is_all FROM core_points \
                 WHERE machine = ?1 AND ts_unix >= ?2 AND ts_unix <= ?3 \
                 ORDER BY ts_unix",
            )
            .map_err(db("core points"))?;
        let rows = stmt
            .query_map(params![machine, from_unix, to_unix], |r| {
                Ok(CorePoint {
                    ts_unix: r.get(0)?,
                    usd: r.get(1)?,
                    partial: r.get::<_, i64>(2)? != 0,
                    spot_is_all: r.get(3)?,
                })
            })
            .map_err(db("core points"))?;
        rows.collect::<std::result::Result<Vec<_>, _>>()
            .map_err(db("core points"))
    }

    /// Whether spot was the whole account in the first reading that recorded it; `None` before one.
    pub fn first_recorded_spot_is_all(&self, machine: &str) -> Result<Option<bool>> {
        self.own_history(machine)?;
        self.conn
            .query_row(
                "SELECT spot_is_all FROM core_points \
                 WHERE machine = ?1 AND spot_is_all IS NOT NULL ORDER BY ts_unix LIMIT 1",
                params![machine],
                |r| r.get(0),
            )
            .optional()
            .map_err(db("first recorded core point"))
    }

    /// When the newest Core reading for `machine` was taken, if any.
    pub fn latest_core_point_unix(&self, machine: &str) -> Result<Option<i64>> {
        self.own_history(machine)?;
        self.conn
            .query_row(
                "SELECT MAX(ts_unix) FROM core_points WHERE machine = ?1",
                params![machine],
                |r| r.get::<_, Option<i64>>(0),
            )
            .map_err(db("latest core point"))
    }

    /// Keeps only the last Core reading of each `bucket_s` bucket older
    /// than `before_unix`, the same rule the value snapshots are thinned
    /// with. Returns how many were removed.
    pub fn thin_core_points(
        &self,
        machine: &str,
        before_unix: i64,
        bucket_s: i64,
    ) -> Result<usize> {
        if bucket_s <= 0 {
            return Ok(0);
        }
        self.conn
            .execute(
                "DELETE FROM core_points WHERE machine = ?1 AND ts_unix < ?2 \
                 AND ts_unix NOT IN (SELECT MAX(ts_unix) FROM core_points \
                   WHERE machine = ?1 AND ts_unix < ?2 \
                   GROUP BY ts_unix / ?3)",
                params![machine, before_unix, bucket_s],
            )
            .map_err(db("thin core points"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn open_temp() -> (tempfile::TempDir, IndexerStore) {
        let dir = tempfile::tempdir().unwrap();
        let store = IndexerStore::open(&dir.path().join("t.db")).unwrap();
        (dir, store)
    }

    fn p(ts: i64, usd: Option<&str>, partial: bool) -> CorePoint {
        CorePoint {
            ts_unix: ts,
            usd: usd.map(str::to_string),
            partial,
            spot_is_all: None,
        }
    }

    #[test]
    fn the_first_recorded_account_kind_is_found_past_older_readings() {
        let (_d, s) = open_temp();
        s.insert_core_point("m", &p(100, Some("1"), false)).unwrap();
        assert_eq!(s.first_recorded_spot_is_all("m").unwrap(), None);
        for (ts, kind) in [(200, true), (300, false)] {
            let mut point = p(ts, Some("1"), false);
            point.spot_is_all = Some(kind);
            s.insert_core_point("m", &point).unwrap();
        }
        assert_eq!(s.first_recorded_spot_is_all("m").unwrap(), Some(true));
        let kinds: Vec<_> = s.core_points("m", 0, 1_000).unwrap();
        let kinds: Vec<_> = kinds.iter().map(|c| c.spot_is_all).collect();
        assert_eq!(kinds, [None, Some(true), Some(false)]);
    }

    #[test]
    fn insert_and_read_back_in_order() {
        let (_d, s) = open_temp();
        s.insert_core_point("m", &p(200, Some("2.5"), false))
            .unwrap();
        s.insert_core_point("m", &p(100, None, true)).unwrap();
        s.insert_core_point("other", &p(150, Some("9"), false))
            .unwrap();
        let got = s.core_points("m", 0, 1_000).unwrap();
        assert_eq!(got, vec![p(100, None, true), p(200, Some("2.5"), false)]);
        assert_eq!(s.latest_core_point_unix("m").unwrap(), Some(200));
        assert_eq!(s.latest_core_point_unix("none").unwrap(), None);
    }

    #[test]
    fn same_second_replaces() {
        let (_d, s) = open_temp();
        s.insert_core_point("m", &p(100, Some("1"), true)).unwrap();
        s.insert_core_point("m", &p(100, Some("2"), false)).unwrap();
        assert_eq!(
            s.core_points("m", 0, 1_000).unwrap(),
            vec![p(100, Some("2"), false)]
        );
    }

    #[test]
    fn thinning_keeps_last_per_day_before_cutoff_only() {
        let (_d, s) = open_temp();
        let day = 86_400;
        for ts in [
            10,
            3_600,
            7_200,
            day + 5,
            day + 9_000,
            2 * day + 1,
            2 * day + 2,
        ] {
            s.insert_core_point("m", &p(ts, Some("1"), false)).unwrap();
        }
        s.insert_core_point("x", &p(10, Some("1"), false)).unwrap();
        s.insert_core_point("x", &p(20, Some("1"), false)).unwrap();
        let removed = s.thin_core_points("m", 2 * day, day).unwrap();
        assert_eq!(removed, 3);
        let left: Vec<i64> = s
            .core_points("m", 0, 10 * day)
            .unwrap()
            .into_iter()
            .map(|c| c.ts_unix)
            .collect();
        assert_eq!(left, vec![7_200, day + 9_000, 2 * day + 1, 2 * day + 2]);
        assert_eq!(s.core_points("x", 0, 100).unwrap().len(), 2);
    }
}
