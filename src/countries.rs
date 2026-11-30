//! The countries Orbit can send to billing: the 249 officially assigned
//! ISO 3166-1 alpha-2 codes, written out here. Nothing else is a country:
//! not a retired code (SU, ZR, FX, YU, TP …), not a reserved one (UK, EU),
//! not a name. A value that is not on this list is asked again, never
//! guessed and never sent.
//!
//! The owner page holds the same list in the same order
//! (`src/owner/web/src/console/countries.ts`); a test here reads that file
//! and fails when the two differ.

/// Every officially assigned ISO 3166-1 alpha-2 code, in alphabetical order.
#[rustfmt::skip]
pub const ASSIGNED: [&str; 249] = [
    "AD", "AE", "AF", "AG", "AI", "AL", "AM", "AO", "AQ", "AR", "AS", "AT", "AU", "AW", "AX", "AZ",
    "BA", "BB", "BD", "BE", "BF", "BG", "BH", "BI", "BJ", "BL", "BM", "BN", "BO", "BQ", "BR", "BS", "BT", "BV", "BW", "BY", "BZ",
    "CA", "CC", "CD", "CF", "CG", "CH", "CI", "CK", "CL", "CM", "CN", "CO", "CR", "CU", "CV", "CW", "CX", "CY", "CZ",
    "DE", "DJ", "DK", "DM", "DO", "DZ",
    "EC", "EE", "EG", "EH", "ER", "ES", "ET",
    "FI", "FJ", "FK", "FM", "FO", "FR",
    "GA", "GB", "GD", "GE", "GF", "GG", "GH", "GI", "GL", "GM", "GN", "GP", "GQ", "GR", "GS", "GT", "GU", "GW", "GY",
    "HK", "HM", "HN", "HR", "HT", "HU",
    "ID", "IE", "IL", "IM", "IN", "IO", "IQ", "IR", "IS", "IT",
    "JE", "JM", "JO", "JP",
    "KE", "KG", "KH", "KI", "KM", "KN", "KP", "KR", "KW", "KY", "KZ",
    "LA", "LB", "LC", "LI", "LK", "LR", "LS", "LT", "LU", "LV", "LY",
    "MA", "MC", "MD", "ME", "MF", "MG", "MH", "MK", "ML", "MM", "MN", "MO", "MP", "MQ", "MR", "MS", "MT", "MU", "MV", "MW", "MX", "MY", "MZ",
    "NA", "NC", "NE", "NF", "NG", "NI", "NL", "NO", "NP", "NR", "NU", "NZ",
    "OM",
    "PA", "PE", "PF", "PG", "PH", "PK", "PL", "PM", "PN", "PR", "PS", "PT", "PW", "PY",
    "QA",
    "RE", "RO", "RS", "RU", "RW",
    "SA", "SB", "SC", "SD", "SE", "SG", "SH", "SI", "SJ", "SK", "SL", "SM", "SN", "SO", "SR", "SS", "ST", "SV", "SX", "SY", "SZ",
    "TC", "TD", "TF", "TG", "TH", "TJ", "TK", "TL", "TM", "TN", "TO", "TR", "TT", "TV", "TW", "TZ",
    "UA", "UG", "UM", "US", "UY", "UZ",
    "VA", "VC", "VE", "VG", "VI", "VN", "VU",
    "WF", "WS",
    "YE", "YT",
    "ZA", "ZM", "ZW",
];

/// A two-letter country as typed ("de", " AT ") → "DE", only when it is an
/// assigned code; anything else `None`.
pub fn code(typed: &str) -> Option<String> {
    let c = typed.trim();
    if c.len() != 2 || !c.bytes().all(|b| b.is_ascii_alphabetic()) {
        return None;
    }
    let c = c.to_ascii_uppercase();
    ASSIGNED.binary_search(&c.as_str()).is_ok().then_some(c)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Codes that were countries once, are reserved, or never were one.
    const NOT_COUNTRIES: [&str; 26] = [
        "SU", "ZR", "FX", "UK", "DY", "HV", "YU", "TP", "AN", "CS", "DD", "BU", "NT", "ZZ", "EU",
        "EZ", "UN", "QO", "XA", "XB", "XK", "AC", "CP", "DG", "EA", "IC",
    ];

    #[test]
    fn the_list_is_the_249_assigned_codes_in_order() {
        assert_eq!(ASSIGNED.len(), 249);
        assert!(
            ASSIGNED.windows(2).all(|w| w[0] < w[1]),
            "sorted, no repeat"
        );
        assert!(
            ASSIGNED
                .iter()
                .all(|c| c.len() == 2 && c.bytes().all(|b| b.is_ascii_uppercase()))
        );
        for c in NOT_COUNTRIES {
            assert!(!ASSIGNED.contains(&c), "{c} is not an assigned code");
        }
        // The countries the eight wrongly sent names stand for, and every
        // code Orbit names elsewhere.
        for c in ["RU", "CD", "FR", "GB", "BJ", "BF", "RS", "TL"] {
            assert!(ASSIGNED.contains(&c), "{c}");
        }
        for c in crate::vat_checkout::US_AND_TERRITORIES {
            assert!(ASSIGNED.contains(&c), "{c}");
        }
    }

    #[test]
    fn no_retired_or_reserved_code_is_a_country() {
        for c in NOT_COUNTRIES {
            assert_eq!(code(c), None, "{c}");
            assert_eq!(code(&c.to_lowercase()), None, "{c}");
        }
        // Every pair of letters: a country only when it is on the list.
        let mut taken = 0;
        for a in b'A'..=b'Z' {
            for b in b'A'..=b'Z' {
                let pair = String::from_utf8(vec![a, b]).unwrap();
                match code(&pair) {
                    Some(c) => {
                        assert_eq!(c, pair);
                        assert!(ASSIGNED.contains(&c.as_str()));
                        taken += 1;
                    }
                    None => assert!(!ASSIGNED.contains(&pair.as_str())),
                }
            }
        }
        assert_eq!(taken, 249);
    }

    #[test]
    fn a_typed_code_is_read_exactly_and_a_name_is_not_guessed() {
        assert_eq!(code("de").as_deref(), Some("DE"));
        assert_eq!(code(" AT ").as_deref(), Some("AT"));
        assert_eq!(code("gb").as_deref(), Some("GB"));
        for typed in [
            "",
            "A",
            "AUT",
            "Austria",
            "Russia",
            "United Kingdom",
            "A1",
            "ÄT",
            "D E",
            "U.S.",
        ] {
            assert_eq!(code(typed), None, "{typed:?}");
        }
    }

    /// The owner page's list is this list: same codes, same order.
    #[test]
    fn the_owner_page_holds_the_same_list() {
        let ts = std::fs::read_to_string(
            std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("src/owner/web/src/console/countries.ts"),
        )
        .unwrap();
        let start = ts.find("ASSIGNED_CODES:readonly string[]=[").unwrap();
        let list = &ts[start..start + ts[start..].find("];").unwrap()];
        let page: Vec<&str> = list.split('\'').skip(1).step_by(2).collect();
        assert_eq!(page, ASSIGNED);
    }
}
