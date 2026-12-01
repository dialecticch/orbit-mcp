//! Input check for `record_rpc_profile`'s ordered list of connection addresses (private
//! first, then public fallbacks).

use super::rpc_choice::{PLAIN_HTTP_REFUSED, is_https_rpc_url, is_plain_http_to_another_machine};

/// Why [`supplied`] refused: the message for the agent, which never repeats an
/// address, and whether an entry's form was the reason (blank, not http(s), or
/// plain http to another machine), as opposed to the list's shape (mixed with
/// `url`, or a repeat).
#[derive(Debug)]
pub struct Refusal {
    pub message: String,
    pub address_form: bool,
}

fn shape(message: String) -> Refusal {
    Refusal {
        message,
        address_form: false,
    }
}

fn form(message: String) -> Refusal {
    Refusal {
        message,
        address_form: true,
    }
}

/// The caller's `url` or `urls`, as the ordered list to save: `None` when
/// neither names an address (the measured defaults apply), `Err` with the
/// refusal when the two are mixed, an entry is blank, not an http(s)
/// address, or listed twice. The message never repeats an address.
pub fn supplied(url: Option<&str>, urls: &[String]) -> Result<Option<Vec<String>>, Refusal> {
    let url = url.map(str::trim).filter(|s| !s.is_empty());
    if urls.is_empty() {
        return match url {
            Some(u) => Ok(Some(vec![u.to_string()])),
            None => Ok(None),
        };
    }
    if url.is_some() {
        return Err(shape(
            "Pass either url (one address) or urls (an ordered list), not both; nothing was saved."
                .into(),
        ));
    }
    let mut out: Vec<String> = Vec::with_capacity(urls.len());
    for (i, raw) in urls.iter().enumerate() {
        let u = raw.trim();
        let n = i + 1;
        if u.is_empty() {
            return Err(form(format!("urls entry {n} is empty; nothing was saved.")));
        }
        if is_plain_http_to_another_machine(u) {
            return Err(form(format!(
                "urls entry {n} {PLAIN_HTTP_REFUSED}; nothing was saved."
            )));
        }
        if !is_https_rpc_url(u) {
            return Err(form(format!(
                "urls entry {n} is not an http(s) endpoint; nothing was saved."
            )));
        }
        // The same address with or without a trailing slash is a repeat.
        let same = |o: &String| o.trim_end_matches('/') == u.trim_end_matches('/');
        if out.iter().any(same) {
            return Err(shape(format!(
                "urls entry {n} repeats an earlier address; nothing was saved."
            )));
        }
        out.push(u.to_string());
    }
    Ok(Some(out))
}

#[cfg(test)]
mod tests {
    use super::supplied;

    /// An ordered list keeps its order; mixing, blanks, non-http(s) entries and repeats
    /// refuse without echoing an address.
    #[test]
    fn an_ordered_list_is_kept_in_order_and_checked_entry_by_entry() {
        let list = vec![
            " https://private.example/key ".to_string(),
            "https://public.example".to_string(),
        ];
        assert_eq!(
            supplied(None, &list).unwrap().unwrap(),
            ["https://private.example/key", "https://public.example"]
        );
        assert_eq!(
            supplied(Some(" https://one.example "), &[])
                .unwrap()
                .unwrap(),
            ["https://one.example"]
        );
        assert_eq!(supplied(Some("  "), &[]).unwrap(), None);
        // A node on this device may be plain http, as on the owner page.
        let local = vec![
            "http://127.0.0.1:8545".to_string(),
            "http://localhost:8546".to_string(),
        ];
        assert_eq!(supplied(None, &local).unwrap().unwrap(), local);
        assert!(
            supplied(Some("https://one.example"), &list)
                .unwrap_err()
                .message
                .contains("not both")
        );
        for (bad, why) in [
            (
                vec!["https://a.example".into(), " ".into()],
                "entry 2 is empty",
            ),
            (vec!["ftp://secret.example/key".into()], "entry 1 is not"),
            (
                vec![
                    "https://a.example/key".into(),
                    "http://secret.example:8545/key".into(),
                ],
                "entry 2 uses plain http to another machine",
            ),
            (
                vec![
                    "https://a.example/key".into(),
                    "https://a.example/key".into(),
                ],
                "entry 2 repeats",
            ),
            (
                vec![
                    "https://a.example/key".into(),
                    "https://a.example/key/".into(),
                ],
                "entry 2 repeats",
            ),
        ] {
            let refusal = supplied(None, &bad).unwrap_err();
            assert_eq!(refusal.address_form, !why.contains("repeats"), "{why}");
            let e = refusal.message;
            assert!(e.contains(why), "{e}");
            assert!(!e.contains("example"), "{e}");
        }
    }
}
