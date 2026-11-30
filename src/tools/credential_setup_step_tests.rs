use super::*;

#[test]
fn owner_amounts_round_up_to_three_digits() {
    assert_eq!(plain_eth(&json!("2000000000000000")).unwrap(), "0.002");
    assert_eq!(plain_eth(&json!("1000000000000000000")).unwrap(), "1");
    assert_eq!(plain_eth(&json!("0")).unwrap(), "0");
    assert_eq!(plain_eth(&json!("110823412345678")).unwrap(), "0.000111");
}

/// A stopped step never asks the owner to approve or pay anything;
/// it relays the plain reason and names the next move.
#[test]
fn a_stopped_access_step_never_asks_for_a_payment() {
    for status in [
        "update_needed",
        "waiting",
        "refused",
        "country_not_supported",
    ] {
        let step = json!({"status": status, "reason": "Plain words. Nothing was charged."});
        let next = credential_next(&step);
        assert!(next.contains("Plain words."), "{next}");
        for gone in [
            "approve",
            "price",
            "WETH",
            "quote",
            "payment",
            "get_credential_quote",
        ] {
            assert!(!next.contains(gone), "{status}: {next}");
        }
    }
    assert!(
        credential_next(&json!({"status": "update_needed", "reason": "x"})).contains("updated")
    );
    let country = credential_next(&json!({
        "status": "country_not_supported",
        "reason": crate::access_code::COUNTRY_NOT_SUPPORTED,
    }));
    assert!(
        country.contains(crate::access_code::COUNTRY_NOT_SUPPORTED) && country.contains("and stop"),
        "{country}"
    );
    assert!(!country.contains("again in a minute"), "{country}");
}
