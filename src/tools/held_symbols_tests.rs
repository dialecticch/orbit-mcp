//! Only tokens with trusted provenance can be named by symbol: a held token
//! counts when registered (never `discovered`) and has a symbol; a package's
//! priced assets count. Discovered tokens are shown by address only.
use super::{
    DISCOVERED_BY_ADDRESS, TokenChoice, names_read_twice, pick_token, trusted_named_tokens,
};
use alloy::primitives::Address;

const USDC: &str = "0x833589fcd6edb6e08f4c7c32d4f71b54bda02913";
const SPCX: &str = "0x00000000000000000000000000000000000005c5";
const NVDA: &str = "0x00000000000000000000000000000000000000d1";
const GOOG: &str = "0x00000000000000000000000000000000000000a9";
const SPAM: &str = "0x000000000000000000000000000000000000dead";
const HELD: &str = "0x0000000000000000000000000000000000000b0b";

fn a(s: &str) -> Address {
    s.parse().unwrap()
}

fn stocks_manifest() -> crate::packages::PackageManifest {
    let mut raw = crate::packages::test_support::demo_manifest(
        "dialectic/tokenized-stocks",
        Some("https://feed.example"),
    );
    raw["chains"]["8453"]["feed"]["kind"] = "prices".into();
    raw["chains"]["8453"]["feed"]["tokens"] =
        serde_json::json!([SPCX, NVDA, GOOG, "not an address"]);
    crate::packages::test_support::sign_manifest(
        &mut raw,
        crate::packages::test_support::VECTORS_KEY,
    );
    crate::packages::verify_manifest(&raw).unwrap()
}

fn choice(address: &str, symbol: &str) -> TokenChoice {
    TokenChoice {
        address: a(address),
        symbol: Some(symbol.into()),
        lookalike: false,
        aliases: &[],
    }
}

#[test]
fn only_registered_held_tokens_with_a_symbol_are_named() {
    let balances = serde_json::json!([
        {"address": SPAM, "symbol": "USDC", "registered_in": "discovered"},
        {"address": HELD, "symbol": "WIDGET", "registered_in": "feed_only"},
        {"address": NVDA, "symbol": null, "registered_in": "rootfile"},
        {"address": GOOG, "symbol": "GOOGLc"}
    ])
    .to_string();
    let (held, _) = trusted_named_tokens(Some(&balances), [], Some(8453));
    // Discovered: never; no symbol: left out; no recorded provenance: left out.
    assert_eq!(held, vec![a(HELD)]);
}

#[test]
fn an_airdrop_with_a_real_tokens_symbol_changes_nothing() {
    let balances = serde_json::json!([
        {"address": SPAM, "symbol": "USDC", "registered_in": "discovered"}
    ])
    .to_string();
    let (held, priced) = trusted_named_tokens(Some(&balances), [], Some(8453));
    assert!(held.is_empty() && priced.is_empty());
    // The choices stay what the Safe's own tokens are: USDC is still one.
    let choices = [choice(USDC, "USDC")];
    assert_eq!(pick_token("USDC", "Base", &choices).unwrap(), a(USDC));
}

#[test]
fn an_airdrop_with_a_new_symbol_can_be_used_by_address_only() {
    let balances = serde_json::json!([
        {"address": SPAM, "symbol": "FREEMONEY", "registered_in": "discovered"}
    ])
    .to_string();
    let (held, _) = trusted_named_tokens(Some(&balances), [], Some(8453));
    assert!(held.is_empty());
    let e = pick_token("FREEMONEY", "Base", &[choice(USDC, "USDC")]).unwrap_err();
    assert!(e.contains(DISCOVERED_BY_ADDRESS), "{e}");
    assert!(e.contains("token's address"), "{e}");
}

#[test]
fn tokenized_stocks_resolve_through_their_package() {
    let m = stocks_manifest();
    let (_, priced) = trusted_named_tokens(None, [&m], Some(8453));
    assert_eq!(priced, vec![a(SPCX), a(NVDA), a(GOOG)]);
    let choices = [
        choice(USDC, "USDC"),
        choice(SPCX, "SPCXc"),
        choice(NVDA, "NVDAc"),
        choice(GOOG, "GOOGLc"),
    ];
    for (symbol, address) in [("SPCXc", SPCX), ("NVDAc", NVDA), ("GOOGLc", GOOG)] {
        assert_eq!(pick_token(symbol, "Base", &choices).unwrap(), a(address));
    }
    // Another network: nothing priced there.
    assert!(trusted_named_tokens(None, [&m], Some(1)).1.is_empty());
}

#[test]
fn token_choices_use_only_the_trusted_set_and_drop_unnamed_held_tokens() {
    const SRC: &str = include_str!("inputs.rs");
    let at = SRC.find("pub(crate) async fn token_choices(").unwrap();
    let body = &SRC[at..at + 3000];
    assert!(body.contains("trusted_named_tokens("));
    assert!(body.contains(".filter(|a| !held_only.contains(a) || names.contains_key(a))"));
    assert!(!SRC.contains("tokens_from_balances_json"));
}

/// HyperEVM's listed `USD₮0` answers to its symbol and to `USDT0` only at its
/// pinned address; a lookalike at another address is never resolved as it.
#[test]
fn a_listed_alias_answers_only_for_its_pinned_address() {
    let usdt0 = "0xb8ce59fc3717ada4c02eadf9682a9e934f625ebb";
    let usdc = "0xb88339cb7199b77e23db6e890353e22632ba630f";
    let pinned = TokenChoice {
        aliases: &["USDT0"],
        ..choice(usdt0, "USD₮0")
    };
    let choices = [choice(usdc, "USDC"), pinned.clone()];
    for wanted in ["USD₮0", "USDT0", "usdt0"] {
        assert_eq!(
            pick_token(wanted, "HyperEVM", &choices).unwrap(),
            a(usdt0),
            "{wanted}"
        );
    }
    assert!(pick_token("USDT", "HyperEVM", &choices).is_err());
    // A different address calling itself USDT0 (flagged by contract_name)
    // is never picked as the listed token.
    let fake = TokenChoice {
        lookalike: true,
        ..choice(HELD, "USDT0")
    };
    let e = pick_token("USDT0", "HyperEVM", &[choice(usdc, "USDC"), fake.clone()]).unwrap_err();
    assert!(e.contains("Orbit won't pick it by name"), "{e}");
    let e = pick_token("USDT0", "HyperEVM", &[pinned, fake]).unwrap_err();
    assert!(e.contains("more than one"), "{e}");
    // The same alias on a choice without the pin answers nothing.
    assert!(pick_token("USDT0", "HyperEVM", &[choice(HELD, "USD-X")]).is_err());
}

/// The choices as `token_choices` builds them from the names it could read.
fn from_names(
    tokens: &[Address],
    names: &std::collections::BTreeMap<Address, String>,
) -> Vec<TokenChoice> {
    tokens
        .iter()
        .map(|t| TokenChoice {
            address: *t,
            symbol: names.get(t).cloned(),
            lookalike: false,
            aliases: &[],
        })
        .collect()
}

/// A reader that leaves `fails[t]` reads of token `t` unanswered, then answers with its symbol,
/// and records every token it was asked for.
fn reader(
    symbols: &[(Address, &'static str)],
    fails: &[(Address, usize)],
) -> (
    impl Fn(Vec<Address>) -> std::future::Ready<std::collections::BTreeMap<Address, String>> + use<>,
    std::sync::Arc<std::sync::Mutex<Vec<Address>>>,
) {
    let asked = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let left: std::sync::Arc<std::sync::Mutex<std::collections::BTreeMap<Address, usize>>> =
        std::sync::Arc::new(std::sync::Mutex::new(fails.iter().copied().collect()));
    let symbols: std::collections::BTreeMap<Address, &'static str> =
        symbols.iter().copied().collect();
    let log = asked.clone();
    let read = move |some: Vec<Address>| {
        let mut out = std::collections::BTreeMap::new();
        for t in some {
            log.lock().unwrap().push(t);
            let mut left = left.lock().unwrap();
            let n = left.entry(t).or_default();
            if *n > 0 {
                *n -= 1;
            } else if let Some(s) = symbols.get(&t) {
                out.insert(t, (*s).to_string());
            }
        }
        std::future::ready(out)
    };
    (read, asked)
}

/// #249: a token name that fails once is read once more, and only that one; "USDC" then
/// resolves to its address as when every name answered the first time.
#[tokio::test(start_paused = true)]
async fn a_name_read_that_fails_once_is_read_again_and_the_symbol_resolves() {
    let tokens = [a(USDC), a(NVDA)];
    let (read, asked) = reader(&[(a(USDC), "USDC"), (a(NVDA), "NVDAon")], &[(a(NVDA), 1)]);
    let names = names_read_twice(&tokens, read).await;
    assert_eq!(names.len(), 2);
    assert_eq!(
        *asked.lock().unwrap(),
        vec![a(USDC), a(NVDA), a(NVDA)],
        "only the failed name is read again, once"
    );
    assert_eq!(
        pick_token("USDC", "Base", &from_names(&tokens, &names)).unwrap(),
        a(USDC)
    );
}

/// #249: a name that fails on both reads stays unread, and the lookup refuses with the same
/// words as before, which already point to the token's address.
#[tokio::test(start_paused = true)]
async fn a_name_read_that_fails_twice_refuses_as_before() {
    let tokens = [a(USDC), a(NVDA)];
    let (read, asked) = reader(&[(a(USDC), "USDC"), (a(NVDA), "NVDAon")], &[(a(NVDA), 5)]);
    let names = names_read_twice(&tokens, read).await;
    assert_eq!(
        asked
            .lock()
            .unwrap()
            .iter()
            .filter(|t| **t == a(NVDA))
            .count(),
        2,
        "one retry only"
    );
    let e = pick_token("USDC", "Base", &from_names(&tokens, &names)).unwrap_err();
    assert_eq!(
        e,
        "Orbit couldn't read the name of every token this Safe uses on Base just now, so it \
         can't be sure which token `USDC` is. Use the token's address instead."
    );
}

/// Every name read the first time: nothing is read again.
#[tokio::test(start_paused = true)]
async fn names_that_answer_are_not_read_again() {
    let tokens = [a(USDC), a(NVDA)];
    let (read, asked) = reader(&[(a(USDC), "USDC"), (a(NVDA), "NVDAon")], &[]);
    assert_eq!(names_read_twice(&tokens, read).await.len(), 2);
    assert_eq!(asked.lock().unwrap().len(), 2);
}

/// The four refusals agents met in one day (a quote, two prices and a bridge) all took this way:
/// "USDC" on a network where one other token's name failed once. Over a real connection to a
/// stand-in network: refused only when that name fails again.
#[cfg(feature = "write")]
#[tokio::test]
async fn usdc_is_found_by_name_when_another_name_failed_once() {
    use serde_json::{Value, json};
    use std::sync::{Arc, Mutex};
    for (failures, found) in [(1usize, true), (99, false)] {
        // The token whose name fails, and how often it was asked for.
        let failing = Arc::new(Mutex::new((None::<String>, 0usize)));
        let state = failing.clone();
        let reply = move |req: &Value| -> Value {
            let result = match req["method"].as_str().unwrap() {
                "eth_chainId" => json!("0x1"),
                "eth_getCode" => json!("0x6001"),
                "eth_call" => {
                    let to = req["params"][0]["to"].as_str().unwrap().to_lowercase();
                    let mut f = state.lock().unwrap();
                    if f.0.get_or_insert_with(|| to.clone()) == &to {
                        f.1 += 1;
                        if f.1 <= failures {
                            return json!({"jsonrpc": "2.0", "id": req["id"],
                                          "error": {"code": -32603, "message": "try later"}});
                        }
                    }
                    let name = format!("T{}", &to[to.len() - 6..]);
                    let bytes = alloy::sol_types::SolValue::abi_encode(&name);
                    json!(alloy::primitives::hex::encode_prefixed(bytes))
                }
                other => panic!("not expected: {other}"),
            };
            json!({"jsonrpc": "2.0", "id": req["id"], "result": result})
        };
        let app = axum::Router::new().fallback(move |axum::Json(body): axum::Json<Value>| {
            let answer = match body.as_array() {
                Some(many) => Value::Array(many.iter().map(&reply).collect()),
                None => reply(&body),
            };
            async move { axum::Json(answer) }
        });
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let dir = tempfile::tempdir().unwrap();
        let svc = crate::tools::tests::offline_service_with(dir.path(), |s| {
            let one = crate::settings::Endpoints::One(url);
            s.rpc_urls.insert("mainnet".into(), one);
        })
        .await;
        let got = svc.token_arg("USDC", "mainnet", &["demo".into()]).await;
        assert!(failing.lock().unwrap().1 >= 2, "asked again");
        match got {
            Ok(address) => {
                assert!(found);
                let known = crate::erc20_allowlist::known_tokens(1);
                assert!(known.contains(&(address, "USDC")), "{address}");
            }
            Err(e) => assert!(!found && e.contains("read the name of every token"), "{e}"),
        }
        server.abort();
    }
}
