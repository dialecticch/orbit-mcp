//! One retirement date, and the notice it drives.
use super::*;

const DAY: i64 = 86_400;

fn at(date: &str) -> i64 {
    NaiveDate::parse_from_str(date, "%Y-%m-%d")
        .unwrap()
        .and_hms_opt(12, 0, 0)
        .unwrap()
        .and_utc()
        .timestamp()
}

#[test]
fn the_date_parses_as_a_date_or_a_date_time_and_nothing_else() {
    let d = NaiveDate::from_ymd_opt(2027, 1, 31).unwrap();
    assert_eq!(parse_date("2027-01-31"), Some(d));
    assert_eq!(parse_date(" 2027-01-31T00:00:00Z "), Some(d));
    assert_eq!(parse_date("2027-01-31T23:00:00+01:00"), Some(d));
    assert_eq!(parse_date("31/01/2027"), None);
    assert_eq!(parse_date(""), None);
    assert_eq!(date_words(d), "31 January 2027");
}

#[test]
fn unset_means_no_date_and_config_overrides() {
    let mut s: crate::settings::Settings = toml::from_str("").unwrap();
    assert_eq!(SHIPPED_RETIREMENT_DATE, None);
    assert_eq!(retirement_date(&s), None);
    s.packages.layer_retirement_date = Some("2027-01-31".into());
    assert_eq!(retirement_date(&s), NaiveDate::from_ymd_opt(2027, 1, 31));
    s.packages.layer_retirement_date = Some("soon".into());
    assert_eq!(retirement_date(&s), None, "unreadable is unset");
    let parsed: crate::settings::PackagesSection =
        toml::from_str("layer_retirement_date = \"2027-01-31\"\n").unwrap();
    assert_eq!(parsed.layer_retirement_date.as_deref(), Some("2027-01-31"));
}

#[cfg(feature = "write")]
#[test]
fn the_notice_shows_while_an_old_package_is_installed_and_words_the_date() {
    let date = NaiveDate::from_ymd_opt(2027, 1, 31).unwrap();
    let old = vec![
        "dialectic/starter-kit".to_string(),
        "dialectic/usd-yield".to_string(),
    ];
    let before = notice("base-main", "base", &old, date, at("2027-01-01")).unwrap();
    assert_eq!(before.title, "Your plan has a new layout");
    assert_eq!(before.open, Some("layout"));
    assert_eq!(before.open_safe.as_deref(), Some("base-main"));
    let words = before.detail.unwrap();
    assert!(words.contains("Move before 31 January 2027"), "{words}");
    assert!(words.contains("one approval on Base"), "{words}");
    // Past the date: withdrawals only, in plain words.
    let after = notice("base-main", "base", &old, date, at("2027-01-31") + DAY)
        .unwrap()
        .detail
        .unwrap();
    assert!(
        after.starts_with("Withdrawals only since 31 January 2027"),
        "{after}"
    );
    for w in [&words, &after] {
        assert!(!w.contains("dialectic/") && !w.contains("Exit") && !w.contains("curator"));
    }
    // Hidden after the move.
    let moved = vec![
        "dialectic/starter-kit".to_string(),
        "dialectic/orbit-basic".to_string(),
    ];
    assert!(notice("base-main", "base", &moved, date, at("2027-01-01")).is_none());
}

#[test]
fn the_layers_are_never_retired() {
    for id in crate::onboard::layers::LAYERS {
        assert!(!RETIRED_PACKAGES.contains(id), "{id}");
    }
}

#[cfg(feature = "write")]
#[test]
fn needs_you_lists_it_for_every_configured_safe() {
    const ROUTES: &str = include_str!("../owner/portal_routes.rs");
    assert!(ROUTES.contains("items.extend(needs_sources::layout_from_ctx(ctx, now));"));
    const SOURCES: &str = include_str!("../owner/needs_sources.rs");
    let at = SOURCES.find("pub fn layout_from_ctx(").unwrap();
    let body = &SOURCES[at..at + 900];
    assert!(body.contains("retirement_date(&ctx.settings)"));
    assert!(body.contains("layer_migration::notice(machine, &cfg.chain, &ids, date, now)"));
}

#[test]
fn the_date_counts_as_passed_from_its_own_day() {
    let d = NaiveDate::from_ymd_opt(2027, 1, 31).unwrap();
    assert!(!passed(d, at("2027-01-30")));
    assert!(passed(d, at("2027-01-31")));
    assert!(passed(d, at("2027-01-31") + DAY));
    assert_eq!(
        retired_installed(&["dialectic/borrow".into(), "dialectic/orbit-pro".into()]),
        ["dialectic/borrow"]
    );
}
