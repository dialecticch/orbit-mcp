//! Review-rail mechanics: quiet-hours parsing and veto-deadline arithmetic.
//!
//! Pure functions with injectable local-time offsets so the clock logic is
//! unit-testable. The veto-window clock PAUSES during quiet hours: time spent
//! inside the quiet range does not count against the window.

use crate::error::{Error, Result};

/// "HH:MM-HH:MM" → (start_minute_of_day, end_minute_of_day). The range may
/// wrap midnight (e.g. 23:00-07:00).
pub fn parse_quiet_hours(s: &str) -> Result<(u32, u32)> {
    let (a, b) = s
        .split_once('-')
        .ok_or_else(|| Error::Config(format!("quiet_hours `{s}`: expected \"HH:MM-HH:MM\"")))?;
    Ok((parse_hhmm(a.trim())?, parse_hhmm(b.trim())?))
}

fn parse_hhmm(s: &str) -> Result<u32> {
    let (h, m) = s
        .split_once(':')
        .ok_or_else(|| Error::Config(format!("time `{s}`: expected HH:MM")))?;
    let h: u32 = h
        .parse()
        .map_err(|_| Error::Config(format!("bad hour in `{s}`")))?;
    let m: u32 = m
        .parse()
        .map_err(|_| Error::Config(format!("bad minute in `{s}`")))?;
    if h > 23 || m > 59 {
        return Err(Error::Config(format!("time `{s}` out of range")));
    }
    Ok(h * 60 + m)
}

fn in_quiet(minute_of_day: u32, (start, end): (u32, u32)) -> bool {
    if start <= end {
        minute_of_day >= start && minute_of_day < end
    } else {
        // wraps midnight
        minute_of_day >= start || minute_of_day < end
    }
}

/// The unix time at which a veto window opened at `start_unix` resolves,
/// counting only non-quiet minutes against `window_s`. `tz_offset_s` is the
/// local UTC offset (e.g. +7200 for CEST), injectable for tests;
/// callers use the host's local offset.
///
/// Minute-granular walk: window_s is hours-scale, quiet ranges are
/// minute-scale, so O(minutes) is plenty and obviously correct.
pub fn resolve_after(
    start_unix: i64,
    window_s: u64,
    quiet_hours: Option<&str>,
    tz_offset_s: i64,
) -> i64 {
    let Some(q) = quiet_hours.and_then(|s| parse_quiet_hours(s).ok()) else {
        return start_unix + window_s as i64;
    };
    let mut remaining = window_s as i64;
    let mut t = start_unix;
    // Align to the next minute boundary, charging the partial minute.
    let partial = 60 - (t.rem_euclid(60));
    if partial < 60 {
        remaining -= partial;
        t += partial;
    }
    while remaining > 0 {
        let local = t + tz_offset_s;
        let minute_of_day = ((local.rem_euclid(86_400)) / 60) as u32;
        if !in_quiet(minute_of_day, q) {
            remaining -= 60;
        }
        t += 60;
    }
    t
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quiet_hours_parse_and_wrap() {
        assert_eq!(parse_quiet_hours("23:00-07:00").unwrap(), (23 * 60, 7 * 60));
        assert_eq!(
            parse_quiet_hours("09:30-10:00").unwrap(),
            (9 * 60 + 30, 10 * 60)
        );
        assert!(parse_quiet_hours("25:00-07:00").is_err());
        assert!(parse_quiet_hours("23:00").is_err());
        // wrap check
        assert!(in_quiet(23 * 60 + 30, (23 * 60, 7 * 60)));
        assert!(in_quiet(3 * 60, (23 * 60, 7 * 60)));
        assert!(!in_quiet(12 * 60, (23 * 60, 7 * 60)));
    }

    #[test]
    fn no_quiet_hours_is_plain_addition() {
        assert_eq!(resolve_after(1_000, 14_400, None, 0), 1_000 + 14_400);
    }

    /// The clock PAUSES during quiet hours: a 4h window opened 2h before
    /// quiet start resolves 2h after quiet end, not inside the night.
    #[test]
    fn quiet_hours_pause_the_clock() {
        // t=0 is 21:00 UTC local (tz 0): choose start so local time is 21:00.
        let start = 21 * 3_600; // 21:00 on day 0 (unix epoch day)
        let deadline = resolve_after(start, 4 * 3_600, Some("23:00-07:00"), 0);
        // 2h run (21:00→23:00), 8h pause (23:00→07:00), 2h run (07:00→09:00).
        assert_eq!(deadline, 33 * 3_600); // 09:00 next day
        // A window entirely outside quiet hours is unaffected.
        let noon = 12 * 3_600;
        assert_eq!(
            resolve_after(noon, 3_600, Some("23:00-07:00"), 0),
            noon + 3_600
        );
        // Timezone offset shifts the quiet range: same wall-clock quiet hours
        // in UTC+2 pause a window that UTC would not.
        let start_utc21_local23 = 21 * 3_600; // local = 23:00 at +2h
        let d = resolve_after(start_utc21_local23, 3_600, Some("23:00-07:00"), 7_200);
        // entire window falls in quiet: runs 05:00-06:00 UTC (07:00 local)
        assert_eq!(d, 30 * 3_600);
    }
}
