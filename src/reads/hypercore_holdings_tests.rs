use super::super::hypercore::hypercore_nav_determinism_tests::read;
use super::*;

fn core() -> ManagedCore {
    let mut c = read("5.824019", "1.58772909715");
    c.issues.clear();
    c
}

fn total(r: &HlReading) -> Signed {
    Signed::sum(r.rows.iter().filter(|r| r.counted).filter_map(|r| r.value))
}

/// The rows add up to exactly what the totals count for the same reading.
#[test]
fn the_rows_sum_to_the_value_the_totals_count() {
    let c = core();
    let r = reading(&c, 2_000);
    let sleeves = core_sleeves(std::slice::from_ref(&c), 2_000);
    assert!(!r.partial && !sleeves.partial);
    assert_eq!(total(&r), Signed::sum([sleeves.spot, sleeves.perps]));
    assert_eq!(r.rows.len(), 3, "{:?}", r.rows);
    assert!(r.rows.iter().all(|r| !r.last_known && r.at_unix == 1));
}

/// On a unified account the same USDC is spot and equity: only the reading's own flag counts.
#[test]
fn a_row_the_reading_does_not_count_is_shown_and_not_counted() {
    let mut c = core();
    c.accounts[0].spot.rows[0].counts_toward_nav = false;
    let r = reading(&c, 2_000);
    let usdc = r.rows.iter().find(|r| r.asset == "USDC").unwrap();
    assert!(!usdc.counted && usdc.value.is_some());
    let sleeves = core_sleeves(std::slice::from_ref(&c), 2_000);
    assert_eq!(total(&r), Signed::sum([sleeves.spot, sleeves.perps]));
}

/// Half a reading is no reading: an account is in the rows or named as not read, never both.
#[test]
fn an_account_with_an_unread_half_is_named_and_has_no_rows() {
    for spot in [true, false] {
        let mut c = core();
        if spot {
            c.accounts[0].spot.source = "unavailable";
        } else {
            c.accounts[0].native_perps.positions.source = "unavailable";
        }
        let r = reading(&c, 2_000);
        assert!(r.rows.is_empty(), "{:?}", r.rows);
        assert_eq!(r.not_read, vec![c.accounts[0].account.address().to_owned()]);
        assert!(r.partial);
    }
}

/// An empty account still has its equity row, so the page doesn't take it for unread.
#[test]
fn an_empty_account_keeps_its_equity_row_at_zero() {
    let mut c = core();
    c.accounts[0].spot.rows.clear();
    c.accounts[0].native_perps.reported_equity_usd = None;
    let r = reading(&c, 2_000);
    assert_eq!(r.rows.len(), 1);
    assert_eq!(r.rows[0].item, HlItem::Equity { dex: 0 });
    assert_eq!(r.rows[0].value, Some(Signed::ZERO));
    c.accounts[0].native_perps.reported_equity_usd = Some("-3.5".into());
    let r = reading(&c, 2_000);
    assert_eq!(r.rows[0].value.unwrap().humanize(18), "-3.50");
}
