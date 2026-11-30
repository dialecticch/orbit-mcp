//! The gate for every credential Orbit sends.
//!
//! A curator key is sent only to the origin (scheme, host, port) it was
//! accepted at, and never over plain `http://` except to a loopback address.
//! Every request that carries a key attaches it through [`authorize`] (or
//! decides with [`bearer_for`] first, to say plainly why nothing was sent):
//! catalog reads, manifest fetches, the feed poller, the audit's feed probe,
//! billing status and collection, key registration and the Safe service.
//!
//! A key's origin is recorded with it as a [`ScopedKey`]:
//! - a stored credential: the endpoint that accepted it (`validated_against`);
//! - a leftover package-record key, or a stored one from before validation
//!   was recorded: the feed endpoint the package's SIGNED manifest declares,
//!   and nothing when the manifest declares none;
//! - a key being registered: the endpoint it is being validated against.
//!
//! Redirects need nothing here: reqwest drops `Authorization` whenever a
//! redirect changes the host or port.

/// A key and the origin it may be sent to.
#[derive(Clone, PartialEq, Eq)]
pub struct ScopedKey {
    pub key: String,
    /// Where the key was accepted (any URL on that origin).
    pub origin: String,
}

impl ScopedKey {
    pub fn new(key: impl Into<String>, origin: impl Into<String>) -> Self {
        Self {
            key: key.into(),
            origin: origin.into(),
        }
    }
}

impl std::fmt::Debug for ScopedKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ScopedKey")
            .field("key", &"[redacted]")
            .field("origin", &self.origin)
            .finish()
    }
}

/// A request origin: scheme, host (lower-case, trailing dot removed) and port
/// (explicit or the scheme's default). `None` for anything that is not a
/// plain `http(s)` URL, and for a URL carrying userinfo
/// (`https://feed.dialectic.com@127.0.0.1/` names host 127.0.0.1, and is
/// refused rather than trusted).
pub fn request_origin(url: &str) -> Option<(String, String, u16)> {
    let u = reqwest::Url::parse(url.trim()).ok()?;
    if !matches!(u.scheme(), "http" | "https") || !u.username().is_empty() || u.password().is_some()
    {
        return None;
    }
    let host = u.host_str()?.trim_end_matches('.').to_ascii_lowercase();
    Some((u.scheme().to_string(), host, u.port_or_known_default()?))
}

pub(crate) fn is_loopback_host(host: &str) -> bool {
    host == "localhost"
        || host
            .trim_matches(['[', ']'])
            .parse::<std::net::IpAddr>()
            .is_ok_and(|ip| ip.is_loopback())
}

/// Whether a key accepted at `validated_against` may be sent to `target`:
/// the same origin (scheme, host, port), and never over plain `http://`
/// except to a loopback address. Anything unparseable, or with userinfo, is
/// refused.
pub fn key_may_go_to(target: &str, validated_against: &str) -> bool {
    match (request_origin(target), request_origin(validated_against)) {
        (Some(t), Some(v)) => t == v && (t.0 == "https" || is_loopback_host(&t.1)),
        _ => false,
    }
}

/// The key to attach to a request for `target`, or `None`: only a non-empty
/// key, only to its own origin, never in cleartext.
pub fn bearer_for<'a>(target: &str, key: &'a ScopedKey) -> Option<&'a str> {
    let k = key.key.trim();
    (!k.is_empty() && key_may_go_to(target, &key.origin)).then_some(k)
}

/// The last line of defence: a bearer goes on the wire only to an https URL
/// or a loopback address, whatever the caller decided.
pub fn wire_bearer<'a>(loc: &str, bearer: Option<&'a str>) -> Option<&'a str> {
    bearer.filter(|_| {
        request_origin(loc)
            .is_some_and(|(scheme, host, _)| scheme == "https" || is_loopback_host(&host))
    })
}

/// Attach `key` to a request for `url` when [`bearer_for`] allows it;
/// otherwise the request goes without one.
pub fn authorize(
    req: reqwest::RequestBuilder,
    url: &str,
    key: Option<&ScopedKey>,
) -> reqwest::RequestBuilder {
    match key.and_then(|k| wire_bearer(url, bearer_for(url, k))) {
        Some(b) => req.bearer_auth(b),
        None => req,
    }
}

/// The command that registers `curator`'s key for one Safe, in the form this
/// release accepts (`--safe` is required). `safe` is filled in when known,
/// otherwise the same placeholder [`crate::credentials::LEGACY_UNSCOPED_NOTICE`]
/// uses.
pub fn register_command(curator: &str, safe: Option<&str>) -> String {
    let safe = safe
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("<your Safe address>");
    format!("orbit-mcp register-api-key --curator {curator} --safe {safe}")
}

/// What a surface says when a stored key was withheld because it was issued
/// for a different address than `service`: nothing was sent, and the next
/// step.
fn key_withheld(service: &str, curator: &str, safe: Option<&str>) -> String {
    let cmd = register_command(curator, safe);
    format!(
        "The key stored for {curator} was issued for a different address than {service}, so it \
         was not sent and nothing was asked. Next step: register this Safe's key for {curator} \
         with `{cmd}` (the user types it into their own terminal)."
    )
}

/// What a billing surface says when the stored key belongs to another origin
/// than the billing endpoint: nothing was sent, and the next step.
pub fn key_not_for_this_endpoint(curator: &str, safe: Option<&str>) -> String {
    key_withheld("this billing service", curator, safe)
}

/// The same refusal for the data feed (the poller and the audit's probe):
/// a stored key was held back from this feed, so its answer says nothing
/// about that key.
pub fn key_not_for_this_feed(curator: &str, safe: Option<&str>) -> String {
    key_withheld("this data feed", curator, safe)
}

#[cfg(test)]
mod tests {
    use super::*;

    const FEED: &str = "https://feed.dialectic.com/v1/register";

    #[test]
    fn bearer_for_is_origin_exact_and_never_cleartext() {
        let k = ScopedKey::new("k", FEED);
        assert_eq!(
            bearer_for("https://feed.dialectic.com/v1/billing_status", &k),
            Some("k")
        );
        for other in [
            "https://billing.other-curator.example/v1/billing_status",
            "http://feed.dialectic.com/v1/billing_status",
            "https://feed.dialectic.com:8443/v1/billing_status",
            "https://feed.dialectic.com.evil/v1/billing_status",
            "https://feed.dialectic.com@127.0.0.1/v1/billing_status",
        ] {
            assert_eq!(bearer_for(other, &k), None, "{other}");
        }
        assert_eq!(bearer_for(FEED, &ScopedKey::new("  ", FEED)), None);
        // A key accepted over non-loopback http is never sent, even there.
        let plain = ScopedKey::new("k", "http://billing.example");
        assert_eq!(
            bearer_for("http://billing.example/v1/billing_status", &plain),
            None
        );
        // Loopback test curators work over http, on their own port only.
        let local = ScopedKey::new("k", "http://127.0.0.1:18481");
        assert_eq!(
            bearer_for("http://127.0.0.1:18481/v1/billing_status", &local),
            Some("k")
        );
        assert_eq!(
            bearer_for("http://127.0.0.1:18482/v1/billing_status", &local),
            None
        );
    }

    /// Every request that carries a key goes through this gate. A credential
    /// put on a request anywhere else in product code (see
    /// [`key_sending_sites`] for every form that counts) is a key that
    /// skipped the origin check; it fails here.
    #[test]
    fn no_request_attaches_a_key_outside_the_gate() {
        // (file, sites, why the site is gated)
        const GATED: &[(&str, usize, &str)] = &[
            ("src/key_scope.rs", 1, "authorize: bearer_for + wire_bearer"),
            (
                "src/packages/catalog.rs",
                1,
                "fetch_text_auth: a bearer chosen by catalog_request / manifest_bearer, \
                 re-checked by wire_bearer",
            ),
            (
                "src/terms.rs",
                1,
                "VAT D2: the Terms acceptance to the configured billing service, the one \
                 other origin the frozen interface sends the key to (billing introspects it \
                 by hash with the curator); wire_bearer keeps it to https or loopback",
            ),
            (
                "src/vat_checkout.rs",
                1,
                "VAT D3/D4: checkout, receipts and invoices with the configured billing \
                 service (frozen interface: billing introspects the key by hash with the \
                 curator); wire_bearer keeps it to https or loopback",
            ),
            (
                "src/onboard/service_reads.rs",
                2,
                "the Safe service token, attached only when bearer_for allows it: one site, \
                 counted twice (its HeaderValue is built from the token, then set as the \
                 AUTHORIZATION header)",
            ),
        ];
        fn walk(dir: &std::path::Path, out: &mut Vec<std::path::PathBuf>) {
            for e in std::fs::read_dir(dir).unwrap().flatten() {
                let p = e.path();
                if p.is_dir() {
                    walk(&p, out);
                } else if p.extension().is_some_and(|x| x == "rs") {
                    out.push(p);
                }
            }
        }
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
        let mut files = Vec::new();
        walk(&root.join("src"), &mut files);
        let mut found: std::collections::BTreeMap<String, usize> = Default::default();
        for f in files {
            let rel = f
                .strip_prefix(root)
                .unwrap()
                .to_string_lossy()
                .replace('\\', "/");
            let body = std::fs::read_to_string(&f).unwrap();
            let n = key_sending_sites(&body);
            if n > 0 {
                found.insert(rel, n);
            }
        }
        let expected: std::collections::BTreeMap<String, usize> =
            GATED.iter().map(|(f, n, _)| (f.to_string(), *n)).collect();
        assert_eq!(
            found, expected,
            "a request attaches a key outside the key_scope gate; route it through \
             key_scope::authorize / bearer_for"
        );
    }

    /// How many places in a Rust source's PRODUCT code (test items and
    /// comments excluded) put a credential on a request:
    /// - `.bearer_auth(`, `.basic_auth(`, the typed `AUTHORIZATION` /
    ///   `PROXY_AUTHORIZATION` header;
    /// - a header named `authorization`, `proxy-authorization`, `x-api-key` or
    ///   `api-key` in any case, through `.header(` or
    ///   `HeaderName::from_static(`;
    /// - `?api_key=` / `&api_key=` (also `api-key`, `access_token`) or
    ///   `apikey=` in a string, i.e. a key in a URL;
    /// - a reqwest `.query(` whose pairs name a key-like parameter;
    /// - a `HeaderMap` / `headers_mut()` `.insert(` or `.append(` with one of
    ///   those header names (as a string; `HeaderName::from_static` and the
    ///   typed constants are counted above);
    /// - a `HeaderValue` built from a key-like name (`key`, `token`,
    ///   `secret`, `bearer`, `credential`, `password`).
    fn key_sending_sites(src: &str) -> usize {
        let test = crate::rust_regions::rust_test_lines(src);
        let with_strings = crate::rust_regions::rust_code_lines(src, true);
        let bare_code = crate::rust_regions::rust_code_lines(src, false);
        let mut code = String::new();
        let mut no_strings = String::new();
        let mut strings = String::new();
        for (i, (w, b)) in with_strings.iter().zip(&bare_code).enumerate() {
            if test.get(i).copied().unwrap_or(false) {
                continue;
            }
            code.push_str(w);
            code.push('\n');
            no_strings.push_str(b);
            no_strings.push('\n');
            // A string literal's contents: kept in one view, blanked in the
            // other (both views have one char per source char).
            strings.extend(
                w.chars()
                    .zip(b.chars())
                    .map(|(wc, bc)| if wc != bc { wc } else { ' ' }),
            );
            strings.push('\n');
        }
        let is_ident = |c: char| c.is_ascii_alphanumeric() || c == '_';
        let whole_word = |text: &str, word: &str| {
            text.match_indices(word)
                .filter(|(at, _)| {
                    let before = text[..*at].chars().next_back();
                    let after = text[at + word.len()..].chars().next();
                    !before.is_some_and(is_ident) && !after.is_some_and(is_ident)
                })
                .count()
        };
        // Whitespace removed, so a call rustfmt wrapped is still one match.
        let bare: String = code.chars().filter(|c| !c.is_whitespace()).collect();
        let lower = bare.to_ascii_lowercase();
        let strings = strings.to_ascii_lowercase();

        let mut n = 0;
        for call in [".bearer_auth(", ".basic_auth("] {
            n += bare.matches(call).count();
        }
        n += whole_word(&no_strings, "AUTHORIZATION")
            + whole_word(&no_strings, "PROXY_AUTHORIZATION");
        // `.insert(` / `.append(` cover a `HeaderMap` (and `headers_mut()`).
        for via in [
            ".header(",
            "headername::from_static(",
            ".insert(",
            ".append(",
        ] {
            for name in [
                "authorization",
                "proxy-authorization",
                "x-api-key",
                "api-key",
            ] {
                n += lower.matches(&format!("{via}\"{name}\"")).count();
            }
        }
        for param in ["api_key=", "api-key=", "access_token="] {
            n += strings.matches(&format!("?{param}")).count();
            n += strings.matches(&format!("&{param}")).count();
        }
        n += strings.matches("apikey=").count();
        const KEY_PARAMS: &[&str] = &[
            "\"api_key\"",
            "\"apikey\"",
            "\"api-key\"",
            "\"key\"",
            "\"access_token\"",
            "\"token\"",
            "\"auth\"",
            "\"authorization\"",
            "\"x-api-key\"",
        ];
        // A call's argument, from just after `(` to its closing parenthesis.
        fn argument(rest: &str) -> &str {
            let mut depth = 1usize;
            let end = rest
                .char_indices()
                .find(|(_, c)| {
                    match c {
                        '(' => depth += 1,
                        ')' => depth -= 1,
                        _ => {}
                    }
                    depth == 0
                })
                .map_or(rest.len(), |(k, _)| k);
            &rest[..end]
        }
        for (at, _) in lower.match_indices(".query(") {
            let arg = argument(&lower[at + ".query(".len()..]);
            if KEY_PARAMS.iter().any(|p| arg.contains(p)) {
                n += 1;
            }
        }
        // A `HeaderValue` built from something key-like: an identifier naming
        // a key, token, secret, bearer, credential or password, or the word
        // `Bearer` in a literal.
        const KEY_LIKE: &[&str] = &["key", "token", "secret", "bearer", "credential", "password"];
        for ctor in [
            "headervalue::from_str(",
            "headervalue::from_bytes(",
            "headervalue::from_maybe_shared(",
            "headervalue::try_from(",
            "headervalue::from_static(",
        ] {
            for (at, _) in lower.match_indices(ctor) {
                let arg = argument(&lower[at + ctor.len()..]);
                let key_like = arg
                    .split(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
                    .any(|word| KEY_LIKE.iter().any(|k| word.contains(k)));
                if key_like {
                    n += 1;
                }
            }
        }
        n
    }

    /// Every way a credential can leave is counted, in product code
    /// only. Each planted site counts once; the same text in a test item or
    /// a comment counts nothing; requests that carry no key count nothing.
    #[test]
    fn every_way_a_key_can_leave_is_caught() {
        let sending = [
            "let r = req.bearer_auth(k);",
            "let r = req.basic_auth(\"user\", Some(k));",
            "let r = req.header(reqwest::header::AUTHORIZATION, v);",
            "let r = req.header(AUTHORIZATION, v);",
            "let r = req.header(PROXY_AUTHORIZATION, v);",
            "let r = req.header(\"Authorization\", format!(\"Bearer {k}\"));",
            "let r = req.header(\"authorization\", v);",
            "let r = req.header(\"X-API-KEY\", k);",
            "let r = req.header(\"x-api-key\", k);",
            "let r = req.header(\"Api-Key\", k);",
            "let r = req.header(\n        \"authorization\",\n        v,\n    );",
            "let r = req.header(HeaderName::from_static(\"x-api-key\"), k);",
            "let r = req.header(reqwest::header::HeaderName::from_static(\"authorization\"), k);",
            "let u = format!(\"{base}/v1/feed?api_key={k}\");",
            "let u = format!(\"{base}/v1/feed?package=p&api_key={k}\");",
            "let u = format!(\"{base}/v1/feed?APIKEY={k}\");",
            "let u = format!(\"{base}/v1/feed?package=p&apikey={k}\");",
            "let u = format!(\"{base}/v1/feed?access_token={k}\");",
            "let r = req.query(&[(\"api_key\", k)]);",
            "let r = req.query(&[(\"package\", p), (\"key\", k)]);",
            "let r = req.query(&[\n        (\"package\", p),\n        (\"token\", k),\n    ]);",
            "headers.insert(\"authorization\", v);",
            "headers.append(\"X-Api-Key\", v);",
            "req.headers_mut().insert(\"Api-Key\", v);",
            "headers.insert(\"Proxy-Authorization\", v);",
            "headers.insert(HeaderName::from_static(\"x-api-key\"), v);",
            "headers.append(reqwest::header::HeaderName::from_static(\"authorization\"), v);",
            "let v = HeaderValue::from_str(&format!(\"Bearer {k}\"));",
            "let v = HeaderValue::from_str(&api_key);",
            "let v = reqwest::header::HeaderValue::from_str(token.as_str());",
            "let v = HeaderValue::try_from(secret);",
            "let v = HeaderValue::from_bytes(\n        stored_credential.as_bytes(),\n    );",
        ];
        for site in sending {
            let product = format!("fn send() {{\n    {site}\n}}\n");
            assert_eq!(key_sending_sites(&product), 1, "not caught:\n{product}");
            let in_test = format!(
                "#[cfg(test)]\nmod t {{\n    const X: &[u8] = b\"{{not json\";\n    fn send() {{\n        {site}\n    }}\n}}\n"
            );
            assert_eq!(
                key_sending_sites(&in_test),
                0,
                "test code counted:\n{in_test}"
            );
            let commented = format!("fn send() {{\n    // {}\n}}\n", site.replace('\n', " "));
            assert_eq!(
                key_sending_sites(&commented),
                0,
                "a comment counted:\n{commented}"
            );
            // Product code after a test module whose braces sit in literals
            // and comments is still product code.
            let after = format!(
                "#[cfg(test)]\nmod t {{\n    const X: &[u8] = b\"{{not json\";\n    const R: &str = r#\"{{\"#;\n    const C: char = '{{';\n    // }}\n}}\nfn send() {{\n    {site}\n}}\n"
            );
            assert_eq!(
                key_sending_sites(&after),
                1,
                "hidden after a test module:\n{after}"
            );
        }
        for quiet in [
            "let r = req.query(&[(\"package\", p), (\"machine\", m)]);",
            "let r = req.header(\"content-type\", \"application/json\");",
            "let r = req.header(\"X-PAYMENT\", payment);",
            "let u = format!(\"{base}/v1/feed?package={p}&machine={m}\");",
            "let ok = url.query().is_none();",
            "let authorization_note = \"plain words\";",
            "headers.insert(\"content-type\", v);",
            "map.insert(\"package\".into(), v);",
            "let v = HeaderValue::from_static(\"application/json\");",
            "let v = HeaderValue::from_str(&client_name);",
        ] {
            let product = format!("fn quiet() {{\n    {quiet}\n}}\n");
            assert_eq!(key_sending_sites(&product), 0, "not a key:\n{product}");
        }
    }

    /// A Rust source's lines outside its test items (see
    /// `tests/support/rust_regions.rs`: braces are counted in code only).
    fn product_lines(src: &str) -> Vec<&str> {
        let test = crate::rust_regions::rust_test_lines(src);
        src.lines()
            .enumerate()
            .filter(|(i, _)| !test.get(*i).copied().unwrap_or(false))
            .map(|(_, l)| l)
            .collect()
    }

    #[test]
    fn product_lines_skip_only_the_test_items() {
        let src = "#[cfg(test)]\nmod a;\nfn keep1() {}\n#[cfg(test)]\nmod t {\n    fn x() { y() }\n}\nfn keep2() {}\n#[test]\nfn t2() {\n}\nfn keep3() {}\n";
        assert_eq!(
            product_lines(src),
            vec!["fn keep1() {}", "fn keep2() {}", "fn keep3() {}"]
        );
        // Braces in literals and comments do not move the region, so product
        // items after a test module holding `b"{not json"` are still product code.
        let src = "#[cfg(all(test, unix))]\nmod u {\n    fn y() {}\n}\n#[cfg(test)]\nmod t {\n    const B: &[u8] = b\"{not json\";\n    const R: &str = r#\"say \"{\" here\"#;\n    const C: char = '{';\n    // }\n    fn x() {}\n}\npub const NOTICE: &str = \"n\";\npub fn after() {}\n";
        assert_eq!(
            product_lines(src),
            vec!["pub const NOTICE: &str = \"n\";", "pub fn after() {}"]
        );
        let real = include_str!("credentials.rs");
        let product = product_lines(real);
        for item in [
            "pub const LEGACY_UNSCOPED_NOTICE",
            "pub fn unavailable_on_chain_notice",
        ] {
            assert!(
                product.iter().any(|l| l.starts_with(item)),
                "credentials.rs `{item}` is scanned as test code"
            );
        }
    }

    /// Both billing surfaces (status and check_now) decide with the gate
    /// before any request, and say so plainly when the key may not go.
    #[test]
    fn both_billing_surfaces_gate_the_key_before_sending() {
        let src = include_str!("tools/read_tools.rs");
        for (url_fn, surface) in [
            ("billing_status_url(endpoint)", "get_billing_status"),
            ("check_now_url(endpoint)", "check_now"),
        ] {
            let gate = format!("crate::key_scope::bearer_for(&crate::feed::billing::{url_fn}");
            let compact: String = src.split_whitespace().collect::<Vec<_>>().join(" ");
            let gate_compact: String = gate.split_whitespace().collect::<Vec<_>>().join(" ");
            assert!(
                compact.contains(&gate_compact.replace("( ", "(")),
                "{surface} no longer gates its key with bearer_for before sending"
            );
        }
        let bare: String = src.split_whitespace().collect();
        assert_eq!(
            bare.matches("crate::key_scope::key_not_for_this_endpoint(curator,Some(&safe_addr))")
                .count(),
            2,
            "both billing surfaces must give the plain refusal"
        );
        assert!(
            !src.contains("any_credential()"),
            "billing must never choose a key or host from any curator's credential"
        );
    }

    #[test]
    fn the_key_is_redacted_in_debug_output() {
        let k = ScopedKey::new("dlk_secret", FEED);
        assert!(!format!("{k:?}").contains("dlk_secret"));
    }

    #[test]
    fn the_refusal_is_plain_and_names_the_next_step() {
        let safe = "0x00000000000000000000000000000000000000a1";
        for m in [
            key_not_for_this_endpoint("acme", Some(safe)),
            key_not_for_this_feed("acme", Some(safe)),
            key_not_for_this_endpoint("acme", None),
            key_not_for_this_feed("acme", None),
        ] {
            assert!(m.contains("was not sent") && m.contains("Next step"));
            assert!(m.contains("register-api-key --curator acme --safe "), "{m}");
            for technical in ["HTTP", "401", "origin", "Err("] {
                assert!(!m.contains(technical), "technical `{technical}`: {m}");
            }
        }
        assert!(
            key_not_for_this_feed("acme", None).contains("--safe <your Safe address>"),
            "an unknown Safe uses the same placeholder as LEGACY_UNSCOPED_NOTICE"
        );
        assert!(
            crate::credentials::LEGACY_UNSCOPED_NOTICE
                .contains(&register_command("dialectic", None)),
            "the refusal and LEGACY_UNSCOPED_NOTICE must show the same command"
        );
    }

    /// The `orbit-mcp register-api-key …` commands a text suggests, as
    /// argv (after the subcommand), in the order they appear. Rust string
    /// continuations and comment markers are joined away first, so a command
    /// wrapped over lines is still one command. A placeholder value
    /// (`<name>`, `{curator}`, `0x<your Safe address>`) is one argument. The
    /// only mention that is not a suggestion is a prohibition: "do not run
    /// `orbit-mcp register-api-key`".
    fn register_suggestions(text: &str) -> Vec<Vec<String>> {
        // `\` + newline + indentation inside a Rust string is nothing.
        let mut joined = String::new();
        let mut lines = text.lines().peekable();
        while let Some(line) = lines.next() {
            let mut l = line.trim_start();
            for marker in ["///", "//!", "//", "#", ">", "*"] {
                if let Some(rest) = l.strip_prefix(marker) {
                    l = rest.trim_start();
                    break;
                }
            }
            match l.strip_suffix('\\') {
                Some(cont) => joined.push_str(cont),
                None => {
                    joined.push_str(l);
                    joined.push(' ');
                }
            }
            if lines.peek().is_none() {
                break;
            }
        }
        let joined = joined.replace("&lt;", "<").replace("&gt;", ">");
        const CMD: &str = "orbit-mcp register-api-key";
        let mut out = Vec::new();
        for (at, _) in joined.match_indices(CMD) {
            let before = joined[..at]
                .trim_end_matches(['`', '"', '\'', ' '])
                .to_ascii_lowercase();
            if before.ends_with("do not run") {
                continue;
            }
            let rest = &joined[at + CMD.len()..];
            // Whether the next char ends the command (end of a code span or
            // string) rather than separating arguments.
            if !rest.starts_with(char::is_whitespace) {
                out.push(Vec::new());
                continue;
            }
            const ENDS: &[char] = &['`', '"', '\'', ',', ';', ')', ']', '.', ':'];
            let mut argv = Vec::new();
            let mut toks = rest.split_whitespace();
            'cmd: while let Some(tok) = toks.next() {
                let flag = tok.trim_end_matches(ENDS);
                if !flag.starts_with("--") {
                    break;
                }
                let ended = flag.len() != tok.len();
                argv.push(flag.to_string());
                if ended {
                    break;
                }
                if matches!(flag, "--curator" | "--safe") {
                    let Some(first) = toks.next() else { break };
                    let mut value = first.to_string();
                    // `<your Safe address>` is one placeholder.
                    if value.contains('<') {
                        while !value.contains('>') {
                            let Some(more) = toks.next() else { break };
                            value.push(' ');
                            value.push_str(more);
                        }
                    }
                    let trimmed = value.trim_end_matches(ENDS);
                    let ended = trimmed.len() != value.len();
                    argv.push(trimmed.to_string());
                    if ended {
                        break 'cmd;
                    }
                }
            }
            out.push(argv);
        }
        out
    }

    /// Whether a suggested argv works: it parses with Orbit's own
    /// `register-api-key` parser (placeholders filled with an example) and
    /// binds a Safe with `--safe`; or it is `--forget` / `--help`, which
    /// need none.
    fn suggestion_works(argv: &[String]) -> Result<(), String> {
        use crate::credentials::{RegisterRequest, parse_register_args};
        let placeholder = |v: &str| v.contains('<') || v.contains('{');
        let mut filled = Vec::new();
        let mut flag = "";
        for a in argv {
            let v = match flag {
                "--curator" if placeholder(a) => "acme".to_string(),
                "--safe" if placeholder(a) => {
                    "0x00000000000000000000000000000000000000a1".to_string()
                }
                _ => a.clone(),
            };
            flag = if a.starts_with("--") { a.as_str() } else { "" };
            filled.push(v);
        }
        match parse_register_args(&filled, &[]) {
            Ok(RegisterRequest::Register { safe: Some(_), .. }) => Ok(()),
            Ok(RegisterRequest::Forget { .. }) => Ok(()),
            Ok(RegisterRequest::Help) if argv.iter().any(|a| a == "--help") => Ok(()),
            Ok(other) => Err(format!("parses as {other:?}, with no Safe")),
            Err(e) => Err(e),
        }
    }

    /// Every `orbit-mcp register-api-key` suggestion a person or an agent
    /// can read must be one that works: this release refuses to register a
    /// key without `--safe`. Product Rust (strings, tool descriptions and
    /// doc comments, test items excluded), the owner web sources, the
    /// shipped skills, README, docs and example config are all read.
    #[test]
    fn every_register_api_key_suggestion_parses_and_names_the_safe() {
        fn walk(dir: &std::path::Path, out: &mut Vec<std::path::PathBuf>) {
            let Ok(entries) = std::fs::read_dir(dir) else {
                return;
            };
            for e in entries.flatten() {
                let p = e.path();
                let name = p.file_name().unwrap_or_default().to_string_lossy();
                if p.is_dir() {
                    if !matches!(
                        name.as_ref(),
                        "node_modules" | "dist" | "fixtures" | "target"
                    ) {
                        walk(&p, out);
                    }
                } else {
                    out.push(p);
                }
            }
        }
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
        let mut files = Vec::new();
        for dir in ["src", "skills", "docs", "packaging"] {
            walk(&root.join(dir), &mut files);
        }
        files.push(root.join("README.md"));
        files.push(root.join("example.config.toml"));
        let mut bad = Vec::new();
        let mut seen = 0;
        for f in files {
            let rel = f
                .strip_prefix(root)
                .unwrap()
                .to_string_lossy()
                .replace('\\', "/");
            let ext = f
                .extension()
                .unwrap_or_default()
                .to_string_lossy()
                .to_string();
            if !matches!(
                ext.as_str(),
                "rs" | "md" | "ts" | "tsx" | "html" | "toml" | "rb" | "sh"
            ) || rel.contains(".test.")
            {
                continue;
            }
            let Ok(body) = std::fs::read_to_string(&f) else {
                continue;
            };
            let text = if ext == "rs" {
                let test = crate::rust_regions::rust_test_lines(&body);
                body.lines()
                    .enumerate()
                    .filter(|(i, _)| !test.get(*i).copied().unwrap_or(false))
                    .map(|(_, l)| l)
                    .collect::<Vec<_>>()
                    .join("\n")
            } else {
                body
            };
            for argv in register_suggestions(&text) {
                seen += 1;
                if let Err(why) = suggestion_works(&argv) {
                    bad.push(format!(
                        "{rel}: `orbit-mcp register-api-key {}`: {why}",
                        argv.join(" ")
                    ));
                }
            }
        }
        assert!(
            seen >= 10,
            "the scan found only {seen} suggestions; is it reading the tree?"
        );
        assert!(
            bad.is_empty(),
            "suggested commands this release refuses (add `--safe`):\n{}",
            bad.join("\n")
        );
    }

    /// The scanner itself: a bare suggestion fails, and every working form
    /// passes, however it is wrapped.
    #[test]
    fn a_bare_register_suggestion_is_caught() {
        let check = |text: &str| -> Vec<Result<(), String>> {
            register_suggestions(text)
                .iter()
                .map(|a| suggestion_works(a))
                .collect()
        };
        for bare in [
            "Register one with `orbit-mcp register-api-key --curator dialectic`.",
            "run `orbit-mcp register-api-key --curator {curator}` if you hold a key",
            "\"Register one with `orbit-mcp \\\n     register-api-key --curator {curator}` now\"",
            "/// locally with `orbit-mcp register-api-key --curator\n/// <name>`, which",
            "entered privately with `orbit-mcp register-api-key`; never",
            "through the private orbit-mcp register-api-key terminal prompt",
            "  orbit-mcp register-api-key --curator <name> [--forget]",
            "pipe it in: `orbit-mcp register-api-key --curator dialectic < keyfile`",
        ] {
            let got = check(bare);
            assert!(
                !got.is_empty() && got.iter().all(Result::is_err),
                "a bare suggestion passed: {bare:?} -> {got:?}"
            );
        }
        for good in [
            "with `orbit-mcp register-api-key --curator dialectic --safe <your Safe address>`, then",
            "with orbit-mcp register-api-key --curator dialectic --safe &lt;your Safe address&gt;, then",
            "`orbit-mcp register-api-key --curator {curator} --safe {safe}`",
            "orbit-mcp register-api-key --curator {curator} --safe 0x<your Safe address>\"",
            "\"`orbit-mcp \\\n     register-api-key --curator <name> --safe <your Safe address>`\"",
            "/// locally with `orbit-mcp register-api-key --curator <name>\n/// --safe <your Safe address>`, which",
            "USAGE  orbit-mcp register-api-key --curator <name> --safe <address> [--forget]",
            "`orbit-mcp register-api-key --curator dialectic --safe <your Safe address> < keyfile`",
            "  orbit-mcp register-api-key --curator dialectic --forget",
            "do not mint again, do not run `orbit-mcp register-api-key`",
            "`orbit-mcp register-api-key --curator acme --safe 0x00000000000000000000000000000000000000a1`",
        ] {
            let got = check(good);
            assert!(
                got.iter().all(Result::is_ok),
                "a working suggestion failed: {good:?} -> {got:?}"
            );
        }
    }

    /// The command the refusal suggests must be one Orbit's own
    /// `register-api-key` parser accepts, bound to the Safe (`--safe`),
    /// because this release refuses registration without it.
    #[test]
    fn the_suggested_command_parses_and_names_the_safe() {
        use crate::credentials::{RegisterRequest, parse_register_args};
        let safe: alloy::primitives::Address = "0x00000000000000000000000000000000000000a1"
            .parse()
            .unwrap();
        let shown = format!("{safe:?}");
        for m in [
            key_not_for_this_endpoint("acme", Some(&shown)),
            key_not_for_this_feed("acme", Some(&shown)),
        ] {
            let cmd = m
                .split('`')
                .find(|s| s.starts_with("orbit-mcp register-api-key "))
                .unwrap_or_else(|| panic!("no command in: {m}"));
            let argv: Vec<String> = cmd.split_whitespace().skip(2).map(str::to_string).collect();
            assert!(argv.iter().any(|a| a == "--safe"), "{cmd}");
            assert_eq!(
                parse_register_args(&argv, &[]),
                Ok(RegisterRequest::Register {
                    curator: "acme".into(),
                    safe: Some(safe),
                }),
                "{cmd}"
            );
        }
        // The placeholder form is the same command with the address to fill.
        let cmd = register_command("acme", None);
        assert!(cmd.ends_with("--safe <your Safe address>"), "{cmd}");
        let filled = cmd.replace("<your Safe address>", &shown);
        let argv: Vec<String> = filled
            .split_whitespace()
            .skip(2)
            .map(str::to_string)
            .collect();
        assert!(matches!(
            parse_register_args(&argv, &[]),
            Ok(RegisterRequest::Register { safe: Some(s), .. }) if s == safe
        ));
    }
}
