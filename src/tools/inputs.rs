//! What an agent may type at the tool boundary.
//!
//! - **Tokens.** A token argument takes an address, or a symbol that names
//!   exactly one token this Safe uses on that network (Orbit's own list for
//!   the network, plus the tokens in the Safe's installed instructions).
//!   Anything else is refused with the candidates listed. Orbit never guesses
//!   and never consults an outside token list.
//! - **Amounts.** `amount` is in token units ("50" is 50 USDC) and `amount_raw` is in base
//!   units ("50000000" is 50 USDC). Never both. Older fields keep their exact meaning.
//! - **Every gap at once.** When a call cannot be read, the refusal names
//!   every missing and every unknown field, from the same schema the tool
//!   publishes, instead of the first one the parser tripped on.
// The amount and symbol helpers serve the write tools; the read-only build
// keeps the shared error shape and leaves these unused.
#![cfg_attr(not(feature = "write"), allow(dead_code))]

use alloy::primitives::{Address, U256};
use serde_json::{Map, Value};

/// One token a symbol may stand for. `symbol` is None when its name could
/// not be read, which makes any symbol lookup on that network refuse: an
/// unread name could be the same symbol.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct TokenChoice {
    pub address: Address,
    pub symbol: Option<String>,
    /// The contract calls itself by a symbol Orbit knows at another address.
    pub lookalike: bool,
    /// Plain aliases Orbit's listing pins to this address only.
    pub aliases: &'static [&'static str],
}

/// An amount as the caller gave it, before decimals are known.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Amount {
    /// Token units: "50" is 50 tokens.
    Units(String),
    /// Base units: the integer the contract sees.
    Raw(String),
}

/// Pick the one amount the caller gave. `legacy` names the older fields that were also given;
/// any of them beside `amount` or `amount_raw` is refused, so no call carries two amounts.
pub(crate) fn one_amount(
    (units_field, amount): (&str, Option<&str>),
    (raw_field, amount_raw): (&str, Option<&str>),
    legacy: &[&str],
) -> Result<Option<Amount>, String> {
    let given = |v: Option<&str>| {
        v.map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
    };
    let (units, raw) = (given(amount), given(amount_raw));
    if units.is_some() && raw.is_some() {
        return Err(format!(
            "Give the amount once: `{units_field}` in token units (\"50\" is 50 USDC) or \
             `{raw_field}` in base units, not both."
        ));
    }
    let picked = match (units, raw) {
        (Some(u), None) => Some(Amount::Units(u)),
        (None, Some(r)) => Some(Amount::Raw(r)),
        _ => None,
    };
    if picked.is_some() && !legacy.is_empty() {
        let older: Vec<String> = legacy.iter().map(|f| format!("`{f}`")).collect();
        return Err(format!(
            "Give the amount once: use `{units_field}` or `{raw_field}` and leave out {}.",
            older.join(" and ")
        ));
    }
    Ok(picked)
}

impl Amount {
    /// The base-unit integer. `decimals` is the token's own, read from the
    /// chain; without it a token-unit amount cannot be converted.
    pub(crate) fn to_raw(
        &self,
        decimals: Option<u8>,
        token: &str,
        raw_field: &str,
    ) -> Result<U256, String> {
        match self {
            Amount::Raw(r) => base_units(r),
            Amount::Units(u) => match decimals {
                Some(d) => units_to_raw(u, d, token),
                None => Err(format!(
                    "Orbit couldn't read how many decimals {token} has just now, so it can't \
                     turn {u} into an exact amount. Try again, or give `{raw_field}` in base \
                     units."
                )),
            },
        }
    }
}

const TOO_LARGE: &str = "That amount is too large for a token amount.";

/// "50" → 50 × 10^decimals. Plain digits with at most one point; no sign,
/// no exponent, no thousands separators, and no more decimals than the token
/// has (refused, never rounded).
pub(crate) fn units_to_raw(text: &str, decimals: u8, token: &str) -> Result<U256, String> {
    let s = text.trim();
    let plain = || {
        format!(
            "`{s}` isn't an amount Orbit can read. Write it with digits and at most one point, \
             like 50 or 0.05, without commas, spaces or signs."
        )
    };
    let (whole, frac) = match s.split_once('.') {
        Some((w, f)) => (w, f),
        None => (s, ""),
    };
    let digits = |p: &str| p.bytes().all(|b| b.is_ascii_digit());
    if s.is_empty()
        || (whole.is_empty() && frac.is_empty())
        || (s.contains('.') && frac.is_empty())
        || !digits(whole)
        || !digits(frac)
    {
        return Err(plain());
    }
    if frac.len() > usize::from(decimals) {
        return Err(format!(
            "{token} has {decimals} decimals, so `{s}` is more precise than the token allows. \
             Use at most {decimals} digits after the point."
        ));
    }
    let scaled = format!("{whole}{frac:0<width$}", width = usize::from(decimals));
    let scaled = scaled.trim_start_matches('0');
    if scaled.is_empty() {
        return Ok(U256::ZERO);
    }
    scaled.parse::<U256>().map_err(|_| TOO_LARGE.to_string())
}

/// A base-unit integer: digits only.
pub(crate) fn base_units(text: &str) -> Result<U256, String> {
    let s = text.trim();
    if s.is_empty() || !s.bytes().all(|b| b.is_ascii_digit()) {
        return Err(format!(
            "`{s}` isn't a base-unit amount: base units are whole digits only (50 USDC is \
             \"50000000\")."
        ));
    }
    s.parse::<U256>().map_err(|_| TOO_LARGE.to_string())
}

/// Is this argument meant as an address? Anything starting with 0x is, and
/// must then parse as one.
pub(crate) fn as_address(text: &str) -> Option<Result<Address, String>> {
    let s = text.trim();
    if !(s.starts_with("0x") || s.starts_with("0X")) {
        return None;
    }
    Some(
        s.parse::<Address>()
            .map_err(|_| format!("`{s}` isn't a valid token address.")),
    )
}

/// The tokens a Safe can name by symbol beyond its instructions, only with trusted provenance:
/// a held token its reading records as registered (`rootfile`, `feed_only` or `both`, never
/// `discovered`: anyone can send a token to a Safe) and whose symbol it read, and every asset an
/// installed, signed package's price feed declares on this chain. The first list is the held
/// ones, left out when their name can't be read; the second the priced ones.
pub(crate) fn trusted_named_tokens<'a>(
    balances_json: Option<&str>,
    manifests: impl IntoIterator<Item = &'a crate::packages::PackageManifest>,
    chain_id: Option<u64>,
) -> (Vec<Address>, Vec<Address>) {
    let held: Vec<Address> = balances_json
        .and_then(|j| serde_json::from_str::<Vec<serde_json::Value>>(j).ok())
        .unwrap_or_default()
        .iter()
        .filter(|row| {
            matches!(
                row["registered_in"].as_str(),
                Some("rootfile" | "feed_only" | "both")
            ) && row["symbol"].as_str().is_some_and(|s| !s.trim().is_empty())
        })
        .filter_map(|row| row["address"].as_str()?.parse().ok())
        .collect();
    let mut priced = Vec::new();
    if let Some(id) = chain_id {
        for m in manifests {
            if let Some(feed) = m.chain_section(id).and_then(|c| c.feed.as_ref()) {
                priced.extend(
                    feed.tokens
                        .iter()
                        .filter_map(|t| t.trim().parse::<Address>().ok()),
                );
            }
        }
    }
    (held, priced)
}

/// The names of `tokens`, read by `read` (#249). The tokens that gave no name are read once more,
/// and only those, after the short pause the reference reads use
/// ([`crate::onboard::reference_rpc::READ_RETRY_PAUSE`]); each read is a fresh one with its own
/// bound, never a kept answer. A token still unnamed after that stays unnamed, so the lookup
/// refuses exactly as before.
pub(crate) async fn names_read_twice<N, Fut>(
    tokens: &[Address],
    read: impl Fn(Vec<Address>) -> Fut,
) -> std::collections::BTreeMap<Address, N>
where
    Fut: std::future::Future<Output = std::collections::BTreeMap<Address, N>>,
{
    let mut names = read(tokens.to_vec()).await;
    let unread: Vec<Address> = tokens
        .iter()
        .copied()
        .filter(|a| !names.contains_key(a))
        .collect();
    if !unread.is_empty() {
        tokio::time::sleep(crate::onboard::reference_rpc::READ_RETRY_PAUSE).await;
        names.extend(read(unread).await);
    }
    names
}

/// What a refusal adds about tokens that arrived on their own.
pub(crate) const DISCOVERED_BY_ADDRESS: &str = "A token that arrived in the Safe without being part of its packages can be used only by its address.";

/// The one token `symbol` names among `choices` on `network`.
pub(crate) fn pick_token(
    symbol: &str,
    network: &str,
    choices: &[TokenChoice],
) -> Result<Address, String> {
    let wanted = symbol.trim();
    let use_address = "Use the token's address instead.";
    if choices.iter().any(|c| c.symbol.is_none()) {
        return Err(format!(
            "Orbit couldn't read the name of every token this Safe uses on {network} just now, \
             so it can't be sure which token `{wanted}` is. {use_address}"
        ));
    }
    let mut seen: Vec<&TokenChoice> = Vec::new();
    for c in choices {
        if !seen.iter().any(|s| s.address == c.address) {
            seen.push(c);
        }
    }
    // Case-insensitive, so a case variant of a known symbol is a second
    // candidate rather than a silent exact match. A listed alias (`USDT0`)
    // answers only for the pinned address that carries it.
    let matches: Vec<&&TokenChoice> = seen
        .iter()
        .filter(|c| {
            c.symbol
                .as_deref()
                .is_some_and(|s| s.eq_ignore_ascii_case(wanted))
                || c.aliases.iter().any(|a| a.eq_ignore_ascii_case(wanted))
        })
        .collect();
    if let [one] = matches.as_slice()
        && one.lookalike
    {
        return Err(format!(
            "The only token this Safe uses on {network} that answers to `{wanted}` is {} at {}, \
             and it is not the {} Orbit knows. Orbit won't pick it by name. {use_address}",
            one.symbol.as_deref().unwrap_or(wanted),
            one.address.to_checksum(None),
            wanted.to_ascii_uppercase(),
        ));
    }
    match matches.as_slice() {
        [one] => Ok(one.address),
        [] if seen.is_empty() => Err(format!(
            "Orbit doesn't know any of this Safe's tokens on {network} by name. {use_address}"
        )),
        [] => {
            let mut names: Vec<&str> = seen.iter().filter_map(|c| c.symbol.as_deref()).collect();
            names.sort_unstable();
            names.dedup();
            Err(format!(
                "`{wanted}` isn't one of this Safe's tokens on {network}. Its tokens are {}. \
                 Use one of these, or the token's address. {DISCOVERED_BY_ADDRESS}",
                names.join(", ")
            ))
        }
        many => {
            let listed: Vec<String> = many
                .iter()
                .map(|c| {
                    format!(
                        "{} at {}",
                        c.symbol.as_deref().unwrap_or(wanted),
                        c.address.to_checksum(None)
                    )
                })
                .collect();
            Err(format!(
                "`{wanted}` names more than one token this Safe uses on {network}: {}. Use the \
                 address of the one you mean.",
                listed.join("; ")
            ))
        }
    }
}

/// Every field the call is missing and every field it does not take.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Gaps {
    pub missing: Vec<String>,
    pub unknown: Vec<String>,
    /// For an unknown field that is another id of the same flow: the id this tool takes, and where
    /// it comes from (#69). Never a rename: the call is still refused.
    pub wanted_from: Vec<WantedId>,
    /// Unknown fields that belong elsewhere. Never moved: the call is still refused.
    pub misplaced: Vec<Misplaced>,
}

/// An unknown field that this call takes in exactly one other place.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Misplaced {
    /// Its path as given.
    pub given: String,
    /// The object it belongs in, "" for the top level.
    pub home: String,
    /// It also stands there already. The two are never compared: the inner one has to go.
    pub also_there: bool,
}

/// What `execute_action` takes next to `call`, for a tool that doesn't take it at all.
const BESIDE_CALL_WHEN_SENDING: &[&str] = &["sim_receipt", "idempotency_key"];

/// One id this tool takes, named because the call passed a different id of the same flow.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct WantedId {
    pub given: String,
    pub wanted: &'static str,
    pub tool: &'static str,
    pub path: &'static str,
}

/// The ids an agent mixes up, each with the one tool whose answer gives it (#69). An entry is
/// used only when this tool's schema takes `wanted`, and each tool and path is pinned by a test
/// on that tool's answer.
const OTHER_IDS: &[(&str, &[&str], &str, &str)] = &[(
    "review_id",
    &["checkout_id", "operation_id"],
    "prepare_subscription_approval",
    "review.id",
)];

fn wanted_from(schema: &Value, unknown: &[String]) -> Vec<WantedId> {
    let props = deref(schema, schema).get("properties");
    let mut out = Vec::new();
    for given in unknown {
        for (wanted, others, tool, path) in OTHER_IDS {
            if others.contains(&given.as_str()) && props.and_then(|p| p.get(*wanted)).is_some() {
                out.push(WantedId {
                    given: given.clone(),
                    wanted,
                    tool,
                    path,
                });
            }
        }
    }
    out
}

impl Gaps {
    fn is_empty(&self) -> bool {
        self.missing.is_empty() && self.unknown.is_empty()
    }
}

/// Walk the published schema against the raw arguments.
pub(crate) fn gaps(schema: &Value, args: &Value) -> Gaps {
    let mut out = Gaps::default();
    walk(schema, schema, args, "", &mut out, 0);
    out.missing.sort();
    out.missing.dedup();
    out.unknown.sort();
    out.unknown.dedup();
    out.wanted_from = wanted_from(schema, &out.unknown);
    for given in &out.unknown {
        let key = given.rsplit('.').next().unwrap_or(given);
        let mut homes = Vec::new();
        find_homes(schema, schema, args, "", key, &mut homes, 0);
        homes.sort();
        homes.dedup();
        if let [home] = homes.as_slice() {
            let there = joined(home, key);
            out.misplaced.push(Misplaced {
                given: given.clone(),
                home: home.clone(),
                also_there: args
                    .pointer(&format!("/{}", there.replace('.', "/")))
                    .is_some(),
            });
        }
    }
    out
}

/// The objects in `value` whose schema takes `key`, by path.
fn find_homes(
    root: &Value,
    node: &Value,
    value: &Value,
    path: &str,
    key: &str,
    out: &mut Vec<String>,
    depth: u8,
) {
    if depth > 32 {
        return;
    }
    let node = deref(root, node);
    if let Some(all) = node.get("allOf").and_then(Value::as_array) {
        for sub in all {
            find_homes(root, sub, value, path, key, out, depth + 1);
        }
    }
    for branch in ["oneOf", "anyOf"] {
        if let Some(chosen) = branch_for(root, node, branch, value) {
            find_homes(root, chosen, value, path, key, out, depth + 1);
        }
    }
    let (Some(obj), Some(props)) = (
        value.as_object(),
        node.get("properties").and_then(Value::as_object),
    ) else {
        return;
    };
    if props.contains_key(key) {
        out.push(path.to_string());
    }
    for (k, v) in obj {
        if let Some(sub) = props.get(k) {
            find_homes(root, sub, v, &joined(path, k), key, out, depth + 1);
        }
    }
}

/// The one branch of `node`'s `oneOf`/`anyOf` that `value` is meant for: the one its tag names, or
/// the only one there is.
fn branch_for<'a>(root: &'a Value, node: &'a Value, key: &str, value: &Value) -> Option<&'a Value> {
    let branches = node.get(key).and_then(Value::as_array)?;
    if value.is_null() {
        return None;
    }
    let real: Vec<&Value> = branches
        .iter()
        .map(|b| deref(root, b))
        .filter(|b| b.get("type").and_then(Value::as_str) != Some("null"))
        .collect();
    let tagged: Vec<&&Value> = real
        .iter()
        .filter(|b| pinned(root, b).is_some_and(|(k, v)| value.get(k).is_some_and(|got| got == v)))
        .collect();
    match (tagged.as_slice(), real.as_slice()) {
        ([one], _) => Some(**one),
        ([], [only]) if pinned(root, only).is_none() => Some(*only),
        _ => None,
    }
}

/// A tool's `call`. A field no kind of call takes is refused, never ignored: an ignored `safe`
/// would leave the call on the default Safe. The words come from [`name_every_gap`].
#[cfg(feature = "write")]
pub(crate) fn whole_call<'de, D>(d: D) -> Result<crate::writes::CallSpec, D::Error>
where
    D: serde::Deserializer<'de>,
{
    use serde::{Deserialize, de::Error};
    static SCHEMA: std::sync::LazyLock<Value> =
        std::sync::LazyLock::new(|| schemars::schema_for!(crate::writes::CallSpec).to_value());
    let given = Value::deserialize(d)?;
    let call = serde_json::from_value(given.clone()).map_err(D::Error::custom)?;
    match gaps(&SCHEMA, &given).unknown.first() {
        Some(field) => Err(D::Error::custom(format!("unknown field `{field}`"))),
        None => Ok(call),
    }
}

/// Follow a local `$ref` (`#/$defs/X` or `#/definitions/X`).
fn deref<'a>(root: &'a Value, node: &'a Value) -> &'a Value {
    let mut node = node;
    for _ in 0..16 {
        let Some(r) = node.get("$ref").and_then(Value::as_str) else {
            return node;
        };
        let Some(path) = r.strip_prefix('#') else {
            return node;
        };
        match root.pointer(path) {
            Some(next) => node = next,
            None => return node,
        }
    }
    node
}

fn joined(path: &str, key: &str) -> String {
    if path.is_empty() {
        key.to_string()
    } else {
        format!("{path}.{key}")
    }
}

/// A branch's discriminator: a property pinned to one value.
fn pinned<'a>(root: &'a Value, branch: &'a Value) -> Option<(&'a str, &'a Value)> {
    let props = branch.get("properties")?.as_object()?;
    props.iter().find_map(|(k, p)| {
        let p = deref(root, p);
        let v = p
            .get("const")
            .or_else(|| match p.get("enum")?.as_array()?.as_slice() {
                [only] => Some(only),
                _ => None,
            })?;
        Some((k.as_str(), v))
    })
}

fn walk(root: &Value, node: &Value, value: &Value, path: &str, out: &mut Gaps, depth: u8) {
    if depth > 32 {
        return;
    }
    let node = deref(root, node);
    if let Some(all) = node.get("allOf").and_then(Value::as_array) {
        for sub in all {
            walk(root, sub, value, path, out, depth + 1);
        }
    }
    for key in ["oneOf", "anyOf"] {
        if let Some(branch) = branch_for(root, node, key, value) {
            walk(root, branch, value, path, out, depth + 1);
        }
    }
    if let (Some(items), Some(of)) = (value.as_array(), node.get("items")) {
        for (i, item) in items.iter().enumerate() {
            walk(
                root,
                of,
                item,
                &joined(path, &i.to_string()),
                out,
                depth + 1,
            );
        }
    }
    let Some(obj) = value.as_object() else {
        return;
    };
    let props = node.get("properties").and_then(Value::as_object);
    if let Some(required) = node.get("required").and_then(Value::as_array) {
        for r in required.iter().filter_map(Value::as_str) {
            if !obj.contains_key(r) {
                out.missing.push(joined(path, r));
            }
        }
    }
    let closed = ["additionalProperties", "unevaluatedProperties"]
        .iter()
        .any(|k| node.get(*k) == Some(&Value::Bool(false)));
    if closed {
        for k in obj.keys() {
            if !props.is_some_and(|p| p.contains_key(k)) {
                out.unknown.push(joined(path, k));
            }
        }
    }
    if let Some(props) = props {
        for (k, v) in obj {
            if let Some(sub) = props.get(k) {
                walk(root, sub, v, &joined(path, k), out, depth + 1);
            }
        }
    }
}

fn ticked(names: &[String]) -> String {
    let t: Vec<String> = names.iter().map(|n| format!("`{n}`")).collect();
    match t.as_slice() {
        [] => String::new(),
        [one] => one.clone(),
        [init @ .., last] => format!("{} and {last}", init.join(", ")),
    }
}

/// The parser's own refusal (rmcp's `Parameters` extraction).
const PARSE_FAILED: &str = "failed to deserialize parameters";

/// The refusal for a call that could not be read: every gap in one answer.
/// It replaces only the parser's own refusal, and only when the schema finds
/// a gap, so a call the parser accepts is never touched.
pub(crate) fn name_every_gap(
    outcome: Result<rmcp::model::CallToolResult, rmcp::ErrorData>,
    schema: Option<&Map<String, Value>>,
    args: Option<&Map<String, Value>>,
) -> Result<rmcp::model::CallToolResult, rmcp::ErrorData> {
    let err = match outcome {
        Err(e) if e.message.starts_with(PARSE_FAILED) => e,
        other => return other,
    };
    let Some(schema) = schema else {
        return Err(err);
    };
    let schema = Value::Object(schema.clone());
    let args = Value::Object(args.cloned().unwrap_or_default());
    let found = gaps(&schema, &args);
    if found.is_empty() {
        // Never the parser's own words.
        return Err(super::parse_refusal::unreadable_value(&err.message));
    }
    Err(gap_refusal(&found))
}

/// The "every gap at once" refusal for gaps already found.
pub(crate) fn gap_refusal(found: &Gaps) -> rmcp::ErrorData {
    let mut parts = vec!["Nothing was done.".to_string()];
    if !found.missing.is_empty() {
        parts.push(format!("This call is missing {}.", ticked(&found.missing)));
    }
    if !found.unknown.is_empty() {
        parts.push(format!(
            "It doesn't take {}; check the spelling against the tool's fields.",
            ticked(&found.unknown)
        ));
    }
    for m in &found.misplaced {
        let key = m.given.rsplit('.').next().unwrap_or(&m.given);
        parts.push(match (m.home.as_str(), m.given.split_once('.')) {
            ("", Some((outer, _))) if m.also_there => format!(
                "Take `{key}` out of `{outer}`: it is already given next to it, and only that one counts."
            ),
            ("", Some((outer, _))) => format!("`{key}` goes next to `{outer}`, not inside it."),
            (home, _) => format!("`{key}` goes inside `{home}`."),
        });
    }
    for given in &found.unknown {
        if let Some(key) = given.strip_prefix("call.")
            && BESIDE_CALL_WHEN_SENDING.contains(&key)
            && !found.misplaced.iter().any(|m| m.given == *given)
        {
            parts.push(format!(
                "Leave `{key}` out here: only execute_action takes it, next to `call`."
            ));
        }
    }
    for w in &found.wanted_from {
        parts.push(format!(
            "This tool takes `{}`, the id {} returned as `{}`; `{}` is a different id.",
            w.wanted, w.tool, w.path, w.given
        ));
    }
    let mut data = serde_json::json!({
        "code": "missing_or_unknown_fields",
        "missing": found.missing,
        "unknown": found.unknown,
    });
    if !found.misplaced.is_empty() {
        data["belongs_at"] = found
            .misplaced
            .iter()
            .map(|m| {
                let key = m.given.rsplit('.').next().unwrap_or(&m.given);
                (m.given.clone(), Value::String(joined(&m.home, key)))
            })
            .collect::<Map<String, Value>>()
            .into();
    }
    if !found.wanted_from.is_empty() {
        data["wanted_from"] = found
            .wanted_from
            .iter()
            .map(|w| {
                (
                    w.wanted.to_string(),
                    Value::String(format!("{}: {}", w.tool, w.path)),
                )
            })
            .collect::<Map<String, Value>>()
            .into();
    }
    rmcp::ErrorData::invalid_params(parts.join(" "), Some(data))
}

/// What a person types as `amount` is what the words say the Safe moves, at the token's own
/// decimals.
#[cfg(all(test, feature = "write"))]
mod words_agree {
    use super::*;
    use crate::writes::{
        build::CallSpec,
        in_words::{Core, Worth, assemble, render},
        simulate::{BalanceDiff, SimulationResult},
    };

    const USDC: &str = "0x833589fCD6eDb6E08f4c7C32D4f71b54bdA02913";
    const WETH: &str = "0x4200000000000000000000000000000000000006";
    const STRK: &str = "0x2222222222222222222222222222222222222222";

    fn symbol_of(token: Address) -> (Option<String>, Option<u8>) {
        match token.to_checksum(None).as_str() {
            USDC => (Some("USDC".into()), Some(6)),
            WETH => (Some("WETH".into()), Some(18)),
            STRK => (Some("STRK".into()), Some(18)),
            _ => (None, None),
        }
    }

    /// The simulation of a call that sends `raw` of `token` out of the Safe.
    fn sent(token: &str, raw: U256) -> SimulationResult {
        let mut r = crate::writes::simulate::from_neutral(
            "base",
            Address::ZERO,
            makinax::ext::SimulationResult {
                sim_receipt: crate::writes::receipts::SimReceipt {
                    id: "sr".into(),
                    issued_block: 1,
                    expires_block: 2,
                },
                success: true,
                operating_mode: "WALLED".into(),
                block: 1,
                backend: "fork".into(),
                gas_estimate: None,
                gas_budget: None,
                expected: None,
                balance_diffs: vec![],
                error: None,
                fork_state: None,
                fork_state_note: None,
                sim_backend_fallback_from: None,
                fidelity_note: None,
                call: makinax::ext::CallEcho {
                    from: "0x01".into(),
                    to: "0x02".into(),
                    data: "0x".into(),
                    value: "0".into(),
                },
                logs: vec![],
            },
        );
        r.balance_diffs = vec![BalanceDiff {
            token: token.into(),
            before: None,
            after: None,
            delta: format!("-{raw}"),
        }];
        r
    }

    /// Type `typed` as `amount` for `token`, send exactly what it parses to,
    /// and read the words back.
    fn words_for(typed: &str, token: &str) -> (U256, String) {
        let (symbol, decimals) = symbol_of(token.parse().unwrap());
        let raw = Amount::Units(typed.into())
            .to_raw(decimals, symbol.as_deref().unwrap(), "amount_raw")
            .unwrap();
        let call = CallSpec::Raw {
            to: token.into(),
            data: "0x".into(),
            value: None,
        };
        let e = assemble(
            &call,
            "base",
            &sent(token, raw),
            symbol_of,
            |_, _| Worth::NotPriced,
            Core::Absent,
        );
        (raw, render(&e).in_words)
    }

    #[test]
    fn fifty_typed_is_fifty_in_the_call_and_in_the_words() {
        let (raw, words) = words_for("50", USDC);
        assert_eq!(raw, U256::from(50_000_000u64));
        assert!(words.contains(" 50 USDC"), "{words}");
    }

    #[test]
    fn fifty_strk_never_reads_as_five_hundred() {
        let (raw50, w50) = words_for("50", STRK);
        let (raw500, w500) = words_for("500", STRK);
        assert_eq!(raw500, raw50 * U256::from(10u64));
        assert_eq!(
            raw50,
            U256::from(50u64) * U256::from(10u64).pow(U256::from(18u64))
        );
        assert!(w50.contains(" 50 STRK") && !w50.contains("500"), "{w50}");
        assert!(w500.contains(" 500 STRK"), "{w500}");
    }

    #[test]
    fn six_and_eighteen_decimals_agree_with_the_words() {
        let (raw, words) = words_for("0.05", WETH);
        assert_eq!(raw, U256::from(50_000_000_000_000_000u64));
        assert!(words.contains(" 0.05 WETH"), "{words}");
        let (raw, words) = words_for("1234.5", USDC);
        assert_eq!(raw, U256::from(1_234_500_000u64));
        assert!(words.contains(" 1,234.5 USDC"), "{words}");
    }

    /// Base units typed as `amount` are read as tokens, and the words show the magnitude plainly.
    #[test]
    fn base_units_typed_as_amount_read_as_fifty_million() {
        let (_, words) = words_for("50000000", USDC);
        assert!(words.contains(" 50,000,000 USDC"), "{words}");
    }
}

/// A bridge order's amounts, settled under the one rule into the two
/// base-unit fields every later step reads. `send` and `arrive` are the
/// input and output tokens' (name, decimals); decimals are read from each
/// token's own chain.
#[cfg(feature = "write")]
pub(crate) fn settle_bridge_amounts(
    order: crate::writes::build::BridgeOrderArgs,
    send: (&str, Option<u8>),
    arrive: (&str, Option<u8>),
) -> Result<crate::writes::build::BridgeOrderArgs, String> {
    let mut order = order;
    let amounts = std::mem::take(&mut order.amounts);
    let given = |legacy: &str, name: &'static str| -> Vec<&'static str> {
        if legacy.trim().is_empty() {
            vec![]
        } else {
            vec![name]
        }
    };
    let input = one_amount(
        ("amount", amounts.amount.as_deref()),
        ("amount_raw", amounts.amount_raw.as_deref()),
        &given(&order.input_amount, "input_amount"),
    )?;
    let floor = one_amount(
        ("min_output", amounts.min_output.as_deref()),
        ("min_output_raw", amounts.min_output_raw.as_deref()),
        &given(&order.min_output_amount, "min_output_amount"),
    )?;
    let mut missing = Vec::new();
    match input {
        Some(a) => order.input_amount = a.to_raw(send.1, send.0, "amount_raw")?.to_string(),
        None if order.input_amount.trim().is_empty() => missing.push(
            "how much to send: `amount` in token units (\"50\" is 50 USDC) or `amount_raw` in \
             base units",
        ),
        None => {}
    }
    match floor {
        Some(a) => {
            order.min_output_amount = a.to_raw(arrive.1, arrive.0, "min_output_raw")?.to_string()
        }
        None if order.min_output_amount.trim().is_empty() => missing.push(
            "the least that must arrive: `min_output` in token units or `min_output_raw` in \
             base units",
        ),
        None => {}
    }
    if !missing.is_empty() {
        return Err(format!("This bridge needs {}.", missing.join(", and ")));
    }
    Ok(order)
}

#[cfg(all(test, feature = "write"))]
mod bridge_amounts {
    use super::*;
    use crate::writes::build::{BridgeAmounts, BridgeOrderArgs};

    fn order(
        input_amount: &str,
        min_output_amount: &str,
        amounts: BridgeAmounts,
    ) -> BridgeOrderArgs {
        BridgeOrderArgs {
            bridge_id: 3,
            dest_chain: "mainnet".into(),
            recipient: None,
            input_token: "0x833589fCD6eDb6E08f4c7C32D4f71b54bdA02913".into(),
            output_token: "0xA0b86991c6218b36c1d19D4a2e9Eb0cE3606eB48".into(),
            input_amount: input_amount.into(),
            min_output_amount: min_output_amount.into(),
            amounts,
            fill_deadline_offset_s: None,
            cctp_finality: None,
        }
    }

    const USDC6: (&str, Option<u8>) = ("USDC", Some(6));

    #[test]
    fn the_older_fields_keep_their_exact_meaning() {
        let o = settle_bridge_amounts(
            order("6000000", "5990000", Default::default()),
            USDC6,
            USDC6,
        )
        .unwrap();
        assert_eq!(
            (o.input_amount.as_str(), o.min_output_amount.as_str()),
            ("6000000", "5990000")
        );
    }

    #[test]
    fn token_units_become_base_units_at_each_tokens_decimals() {
        let amounts = BridgeAmounts {
            amount: Some("50".into()),
            min_output: Some("49.5".into()),
            ..Default::default()
        };
        let o = settle_bridge_amounts(order("", "", amounts), USDC6, ("USDC", Some(18))).unwrap();
        assert_eq!(o.input_amount, "50000000");
        assert_eq!(o.min_output_amount, "49500000000000000000");
        assert!(o.amounts.is_empty());
        // Settled, it serializes exactly as the older shape did, so the
        // receipt a simulation binds is the one execution presents.
        let v = serde_json::to_value(&o).unwrap();
        for k in ["amount", "amount_raw", "min_output", "min_output_raw"] {
            assert!(v.get(k).is_none(), "{k} in {v}");
        }
    }

    #[test]
    fn base_units_pass_through() {
        let amounts = BridgeAmounts {
            amount_raw: Some("50000000".into()),
            min_output_raw: Some("50000000".into()),
            ..Default::default()
        };
        let o =
            settle_bridge_amounts(order("", "", amounts), ("USDC", None), ("USDC", None)).unwrap();
        assert_eq!(
            (o.input_amount.as_str(), o.min_output_amount.as_str()),
            ("50000000", "50000000")
        );
    }

    #[test]
    fn an_amount_given_twice_is_refused() {
        let amounts = BridgeAmounts {
            amount: Some("50".into()),
            min_output: Some("50".into()),
            ..Default::default()
        };
        let e = settle_bridge_amounts(order("50000000", "", amounts), USDC6, USDC6).unwrap_err();
        assert!(e.contains("`input_amount`"), "{e}");
        let amounts = BridgeAmounts {
            amount: Some("50".into()),
            min_output: Some("50".into()),
            min_output_raw: Some("50000000".into()),
            ..Default::default()
        };
        let e = settle_bridge_amounts(order("", "", amounts), USDC6, USDC6).unwrap_err();
        assert!(e.contains("`min_output_raw`"), "{e}");
    }

    #[test]
    fn a_missing_amount_names_both_ways_to_give_it() {
        let e = settle_bridge_amounts(order("", "", Default::default()), USDC6, USDC6).unwrap_err();
        assert!(e.contains("`amount`") && e.contains("`amount_raw`"), "{e}");
        assert!(
            e.contains("`min_output`") && e.contains("`min_output_raw`"),
            "{e}"
        );
    }

    #[test]
    fn unread_decimals_refuse_a_token_amount() {
        let amounts = BridgeAmounts {
            amount: Some("50".into()),
            min_output_raw: Some("1".into()),
            ..Default::default()
        };
        let e = settle_bridge_amounts(order("", "", amounts), ("USDC", None), USDC6).unwrap_err();
        assert!(e.contains("amount_raw"), "{e}");
    }

    #[test]
    fn the_published_schema_offers_the_new_fields_and_needs_no_old_one() {
        let schema = serde_json::to_value(schemars::schema_for!(BridgeOrderArgs)).unwrap();
        let props = schema["properties"].as_object().unwrap();
        for k in [
            "amount",
            "amount_raw",
            "min_output",
            "min_output_raw",
            "input_amount",
        ] {
            assert!(props.contains_key(k), "{k}");
        }
        let required: Vec<&str> = schema["required"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|v| v.as_str())
            .collect();
        assert!(!required.contains(&"input_amount") && !required.contains(&"min_output_amount"));
    }
}

/// The Service side: the token set a symbol is looked up in, token
/// decimals, and the settled call.
#[cfg(feature = "write")]
mod service {
    use super::*;
    use crate::{tools::Service, writes::build::CallSpec};
    use rmcp::ErrorData as McpError;

    /// Each chain read is bounded; a silent endpoint refuses, never hangs.
    const READ_WITHIN: std::time::Duration = std::time::Duration::from_secs(5);

    fn refuse(why: String) -> McpError {
        McpError::invalid_params(crate::redact::scrub(&why), None)
    }

    impl Service {
        /// The tokens a symbol may name on `chain`: Orbit's own list for
        /// the network, plus every token in the installed instructions of
        /// `safes` (curator-signed, owner-approved). No outside list.
        pub(crate) async fn token_choices(
            &self,
            chain: &str,
            safes: &[String],
        ) -> Vec<TokenChoice> {
            let mut tokens = std::collections::BTreeSet::new();
            // Held tokens are named only when their name can be read.
            let mut held_only = std::collections::BTreeSet::new();
            if let Some(id) = crate::chain::chain_id_for(chain) {
                tokens.extend(
                    crate::erc20_allowlist::known_tokens(id)
                        .into_iter()
                        .map(|(a, _)| a),
                );
            }
            let libraries = self.libraries();
            let settings = self.settings();
            for safe in safes {
                if settings.machines.get(safe).is_none_or(|m| m.chain != chain) {
                    continue;
                }
                if let Some(lib) = libraries.get(safe) {
                    for a in lib.iter() {
                        tokens.extend(a.instruction.affected_tokens.iter().copied());
                        tokens.extend(a.instruction.position_tokens.iter().copied());
                    }
                }
                // Every token the Safe holds and every asset its installed packages' price feeds declare.
                let held = self
                    .pipeline()
                    .indexer
                    .lock()
                    .map_err(|_| ())
                    .and_then(|s| s.latest_snapshot(safe).map_err(|_| ()))
                    .ok()
                    .flatten()
                    .map(|row| row.balances_json);
                let installed = self.inner.packages.list(safe).unwrap_or_default();
                let (held, priced) = trusted_named_tokens(
                    held.as_deref(),
                    installed.iter().map(|p| &p.manifest),
                    crate::chain::chain_id_for(chain),
                );
                tokens.extend(priced);
                for a in held {
                    if !tokens.contains(&a) {
                        held_only.insert(a);
                    }
                }
            }
            tokens.extend(held_only.iter().copied());
            tokens.remove(&Address::ZERO);
            let listed: Vec<Address> = tokens.iter().copied().collect();
            let names = names_read_twice(&listed, |some| self.token_names(chain, some)).await;
            tokens
                .into_iter()
                .filter(|a| !held_only.contains(a) || names.contains_key(a))
                .map(|address| TokenChoice {
                    aliases: crate::chain::chain_id_for(chain)
                        .and_then(|id| crate::tools::erc20_tools::listed_alias(id, address))
                        .map_or(&[][..], |(_, aliases)| aliases),
                    address,
                    symbol: names.get(&address).map(|n| n.symbol.clone()),
                    lookalike: names
                        .get(&address)
                        .is_some_and(|n| n.lookalike_of.is_some()),
                })
                .collect()
        }

        /// The Safes configured on `chain`.
        pub(crate) fn safes_on(&self, chain: &str) -> Vec<String> {
            self.settings()
                .machines
                .iter()
                .filter(|(_, m)| m.chain == chain)
                .map(|(name, _)| name.clone())
                .collect()
        }

        /// A token argument: an address as given, or the one token its
        /// symbol names among `safes`' tokens on `chain`.
        pub(crate) async fn token_arg(
            &self,
            text: &str,
            chain: &str,
            safes: &[String],
        ) -> Result<Address, String> {
            self.token_arg_with(text, chain, safes, &mut None).await
        }

        /// [`Self::token_arg`] for several arguments of one call (RPC-load
        /// R4): the list of choices is read once, by the first argument that
        /// is a symbol, and `choices` keeps it for the next one.
        pub(crate) async fn token_arg_with(
            &self,
            text: &str,
            chain: &str,
            safes: &[String],
            choices: &mut Option<Vec<TokenChoice>>,
        ) -> Result<Address, String> {
            if let Some(address) = as_address(text) {
                return address;
            }
            if choices.is_none() {
                *choices = Some(self.token_choices(chain, safes).await);
            }
            let choices = choices.as_deref().unwrap_or_default();
            pick_token(text, &crate::kit_chain::display_name(chain), choices)
        }

        /// A token's decimals, read from its own chain within 5 s.
        pub(crate) async fn token_decimals(&self, chain: &str, token: Address) -> Option<u8> {
            let providers = self.providers();
            let provider = providers.get(chain).ok()?;
            let erc = crate::chain::module::IERC20::new(token, provider);
            tokio::time::timeout(READ_WITHIN, erc.decimals().call())
                .await
                .ok()?
                .ok()
        }

        /// A name for a token in a refusal: its symbol, or "this token".
        async fn token_word(&self, chain: &str, token: Address) -> String {
            self.token_name(chain, token)
                .await
                .map(|n| n.symbol)
                .unwrap_or_else(|| "this token".into())
        }

        /// The call as every later step reads it. A bridge's symbols become addresses and its
        /// amounts base units; an address or an older amount field stays as given. Other kinds
        /// pass through. Simulate and execute both settle, so the receipt binds the same call.
        pub(crate) async fn settled_call(
            &self,
            machine: &str,
            call: CallSpec,
        ) -> Result<CallSpec, McpError> {
            let CallSpec::Bridge { mut order } = call else {
                return Ok(call);
            };
            let source = self.machine_cfg(machine)?.chain;
            let dest = order.dest_chain.clone();
            if as_address(&order.input_token).is_none() {
                let a = self
                    .token_arg(&order.input_token, &source, &[machine.to_string()])
                    .await
                    .map_err(refuse)?;
                order.input_token = a.to_checksum(None);
            }
            if as_address(&order.output_token).is_none() {
                let a = self
                    .token_arg(&order.output_token, &dest, &self.safes_on(&dest))
                    .await
                    .map_err(refuse)?;
                order.output_token = a.to_checksum(None);
            }
            if order.amounts.is_empty() {
                return settle_bridge_amounts(order, ("", None), ("", None))
                    .map(|order| CallSpec::Bridge { order })
                    .map_err(refuse);
            }
            let input = as_address(&order.input_token).and_then(Result::ok);
            let output = as_address(&order.output_token).and_then(Result::ok);
            let needs =
                |units: &Option<String>| units.as_deref().is_some_and(|u| !u.trim().is_empty());
            let send = match input {
                Some(t) if needs(&order.amounts.amount) => (
                    self.token_word(&source, t).await,
                    self.token_decimals(&source, t).await,
                ),
                _ => ("this token".to_string(), None),
            };
            let arrive = match output {
                Some(t) if needs(&order.amounts.min_output) => (
                    self.token_word(&dest, t).await,
                    self.token_decimals(&dest, t).await,
                ),
                _ => ("this token".to_string(), None),
            };
            settle_bridge_amounts(order, (&send.0, send.1), (&arrive.0, arrive.1))
                .map(|order| CallSpec::Bridge { order })
                .map_err(refuse)
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        use crate::tools::tests::offline_service;
        use crate::writes::build::{BridgeAmounts, BridgeOrderArgs};

        const BASE_USDC: &str = "0x833589fCD6eDb6E08f4c7C32D4f71b54bdA02913";

        #[tokio::test]
        async fn a_symbol_resolves_from_orbits_list_for_the_network() {
            let dir = tempfile::tempdir().unwrap();
            let svc = offline_service(dir.path()).await;
            let a = svc.token_arg("USDC", "base", &[]).await.unwrap();
            assert_eq!(a, BASE_USDC.parse::<Address>().unwrap());
            let e = svc.token_arg("STRK", "base", &[]).await.unwrap_err();
            assert!(e.contains("USDC") && e.contains("WETH"), "{e}");
        }

        /// The Safe's own instructions name tokens Orbit can't read offline:
        /// a symbol then refuses rather than guessing among the readable ones.
        #[tokio::test]
        async fn the_safes_tokens_count_and_an_unread_one_refuses() {
            let dir = tempfile::tempdir().unwrap();
            let svc = offline_service(dir.path()).await;
            let choices = svc.token_choices("mainnet", &["demo".to_string()]).await;
            assert!(choices.len() > 2, "{choices:?}");
            let e = svc
                .token_arg("USDC", "mainnet", &["demo".to_string()])
                .await
                .unwrap_err();
            assert!(e.contains("address"), "{e}");
            // An address is never looked up.
            let a = svc
                .token_arg(BASE_USDC, "mainnet", &["demo".to_string()])
                .await
                .unwrap();
            assert_eq!(a, BASE_USDC.parse::<Address>().unwrap());
        }

        fn bridge(input_token: &str, amounts: BridgeAmounts, input_amount: &str) -> CallSpec {
            CallSpec::Bridge {
                order: BridgeOrderArgs {
                    bridge_id: 3,
                    dest_chain: "base".into(),
                    recipient: None,
                    input_token: input_token.into(),
                    output_token: "USDC".into(),
                    input_amount: input_amount.into(),
                    min_output_amount: "6000000".into(),
                    amounts,
                    fill_deadline_offset_s: None,
                    cctp_finality: None,
                },
            }
        }

        #[tokio::test]
        async fn a_bridge_settles_symbols_and_keeps_older_fields() {
            let dir = tempfile::tempdir().unwrap();
            let svc = offline_service(dir.path()).await;
            let mainnet_usdc = "0xa0b86991c6218b36c1d19d4a2e9eb0ce3606eb48";
            let call = svc
                .settled_call("demo", bridge(mainnet_usdc, Default::default(), "6000000"))
                .await
                .unwrap();
            let CallSpec::Bridge { order } = call else {
                panic!()
            };
            // The address stays byte-for-byte; the destination symbol
            // resolves on the destination's list.
            assert_eq!(order.input_token, mainnet_usdc);
            assert_eq!(order.output_token, BASE_USDC);
            assert_eq!(order.input_amount, "6000000");
        }

        #[tokio::test]
        async fn a_token_amount_whose_decimals_cant_be_read_is_refused() {
            let dir = tempfile::tempdir().unwrap();
            let svc = offline_service(dir.path()).await;
            let amounts = BridgeAmounts {
                amount: Some("6".into()),
                ..Default::default()
            };
            let e = svc
                .settled_call(
                    "demo",
                    bridge("0xa0b86991c6218b36c1d19d4a2e9eb0ce3606eb48", amounts, ""),
                )
                .await
                .unwrap_err();
            assert!(e.message.contains("amount_raw"), "{}", e.message);
        }
    }
}

/// get_swap_quote's amount: the `amount`/`amount_raw` fields beside the older three.
#[cfg(all(test, feature = "write"))]
mod swap_amounts {
    use crate::tools::write_tools::{SwapAmountArgs, swap_amount};
    use alloy::primitives::U256;

    fn args<'a>(
        amount: Option<&'a str>,
        amount_raw: Option<&'a str>,
        input_amount: Option<&'a str>,
        input_amount_raw: Option<&'a str>,
        input_amount_human: Option<&'a str>,
    ) -> SwapAmountArgs<'a> {
        SwapAmountArgs {
            amount,
            amount_raw,
            input_amount,
            input_amount_raw,
            input_amount_human,
        }
    }

    #[test]
    fn amount_is_token_units_on_a_swap() {
        let a = swap_amount(args(Some("50"), None, None, None, None), Some(6), "USDC").unwrap();
        assert_eq!(a, U256::from(50_000_000u64));
        let a = swap_amount(args(None, Some("50000000"), None, None, None), None, "USDC").unwrap();
        assert_eq!(a, U256::from(50_000_000u64));
    }

    /// The older fields keep their exact meaning, and the guard that refuses a human-looking
    /// `input_amount` still fires.
    #[test]
    fn the_older_fields_mean_what_they_meant() {
        let a = swap_amount(
            args(None, None, Some("6000000"), None, None),
            Some(6),
            "USDC",
        )
        .unwrap();
        assert_eq!(a, U256::from(6_000_000u64));
        let a = swap_amount(
            args(None, None, None, Some("6000000"), None),
            Some(6),
            "USDC",
        )
        .unwrap();
        assert_eq!(a, U256::from(6_000_000u64));
        let a = swap_amount(args(None, None, None, None, Some("6")), Some(6), "USDC").unwrap();
        assert_eq!(a, U256::from(6_000_000u64));
        let e = swap_amount(args(None, None, Some("6"), None, None), Some(6), "USDC").unwrap_err();
        assert!(e.contains("looks like a human amount"), "{e}");
    }

    #[test]
    fn a_new_and_an_older_amount_together_are_refused() {
        let e = swap_amount(
            args(Some("6"), None, None, Some("6000000"), None),
            Some(6),
            "USDC",
        )
        .unwrap_err();
        assert!(e.contains("`input_amount_raw`"), "{e}");
        let e = swap_amount(
            args(Some("6"), Some("6000000"), None, None, None),
            Some(6),
            "USDC",
        )
        .unwrap_err();
        assert!(e.contains("not both"), "{e}");
    }

    /// "max" is the whole balance read at quote time with nothing held back; zero and same-token
    /// are plain refusals.
    #[test]
    fn max_zero_and_same_token_are_answered_plainly() {
        use crate::tools::write_tools::{
            is_max_amount, max_amount, same_token_refusal, zero_amount_refusal,
        };
        assert!(is_max_amount(Some(" MAX ")) && !is_max_amount(Some("5")));
        assert!(!is_max_amount(None));
        let held = U256::from(18_000_123_456_789u64);
        assert_eq!(max_amount(Some(held), "WETH", false).unwrap(), held);
        let e = max_amount(None, "WETH", false).unwrap_err();
        assert!(
            e.contains("couldn't read") && e.contains("Nothing was quoted"),
            "{e}"
        );
        let e = max_amount(Some(U256::ZERO), "WETH", false).unwrap_err();
        assert!(e.contains("holds no WETH"), "{e}");
        assert!(
            max_amount(Some(held), "WETH", true)
                .unwrap_err()
                .contains("not both")
        );
        assert!(zero_amount_refusal("USDC").contains("is 0"));
        assert!(same_token_refusal("USDC").contains("two different tokens"));
        // "max" is not a number anywhere else.
        assert!(swap_amount(args(Some("max"), None, None, None, None), Some(6), "USDC").is_err());
    }

    #[test]
    fn no_amount_says_how_to_give_one() {
        let e = swap_amount(args(None, None, None, None, None), Some(6), "USDC").unwrap_err();
        assert!(e.contains("`amount`") && e.contains("`amount_raw`"), "{e}");
    }
}

/// The server answers an unreadable call with every gap, end to end.
#[cfg(all(test, feature = "write"))]
mod through_the_server {
    use crate::tools::tests::offline_service;

    #[tokio::test]
    async fn every_gap_comes_back_in_one_answer() {
        let dir = tempfile::tempdir().unwrap();
        let settings = offline_service(dir.path()).await.settings();
        let e = crate::cli::call_tool(
            settings,
            "get_swap_quote",
            serde_json::json!({"safe": "demo", "amont": "5"}),
        )
        .await
        .unwrap_err();
        for name in ["`input_token`", "`output_token`", "`amont`"] {
            assert!(e.contains(name), "{name}: {e}");
        }
        assert!(!e.contains("deserialize"), "{e}");
    }

    #[test]
    fn the_cli_keeps_amounts_as_text() {
        let v = crate::cli::parse_args(&[
            "--amount".into(),
            "50".into(),
            "--amount_raw".into(),
            "50000000".into(),
        ])
        .unwrap();
        assert_eq!(v["amount"], "50");
        assert_eq!(v["amount_raw"], "50000000");
    }
}

/// On Hyperliquid margin, `usdc` is already token units, and `amount` names the same field.
#[cfg(all(test, feature = "write"))]
mod margin_amount {
    use crate::hl_exchange::AccountAction;

    #[test]
    fn amount_is_the_margin_in_usdc_token_units() {
        for action in ["add_isolated_margin", "remove_isolated_margin"] {
            let by_amount: AccountAction = serde_json::from_value(
                serde_json::json!({"action": action, "asset": 3, "amount": "50"}),
            )
            .unwrap();
            let by_usdc: AccountAction = serde_json::from_value(
                serde_json::json!({"action": action, "asset": 3, "usdc": "50"}),
            )
            .unwrap();
            assert_eq!(by_amount, by_usdc);
        }
        let a: AccountAction = serde_json::from_value(
            serde_json::json!({"action": "add_isolated_margin", "asset": 3, "amount": "50"}),
        )
        .unwrap();
        assert_eq!(
            a.card("ETH", "Isolated 5×", None).headline,
            "Add 50 USDC of margin to ETH."
        );
    }
}

#[cfg(test)]
#[path = "held_symbols_tests.rs"]
mod held_symbols_tests;

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const USDC: &str = "0x833589fCD6eDb6E08f4c7C32D4f71b54bdA02913";
    const WETH: &str = "0x4200000000000000000000000000000000000006";
    const FAKE_USDC: &str = "0x1111111111111111111111111111111111111111";

    fn choice(a: &str, s: Option<&str>) -> TokenChoice {
        TokenChoice {
            address: a.parse().unwrap(),
            symbol: s.map(str::to_string),
            lookalike: false,
            aliases: &[],
        }
    }

    /// A contract that calls itself by a known token's symbol at another
    /// address (`erc20_tools::contract_name`'s flag).
    fn lookalike(a: &str, s: &str) -> TokenChoice {
        TokenChoice {
            lookalike: true,
            ..choice(a, Some(s))
        }
    }

    /// "usdc" beside the real USDC is two candidates, not the lowercase one.
    #[test]
    fn a_case_variant_beside_the_real_token_refuses_with_both_listed() {
        let choices = [choice(USDC, Some("USDC")), lookalike(FAKE_USDC, "usdc")];
        for typed in ["usdc", "USDC", "Usdc"] {
            let e = pick_token(typed, "Base", &choices).unwrap_err();
            assert!(e.contains(USDC) && e.contains(FAKE_USDC), "{typed}: {e}");
        }
    }

    /// A lookalike is never picked, even as the only match.
    #[test]
    fn a_lookalike_alone_is_refused_not_picked() {
        let choices = [lookalike(FAKE_USDC, "usdc"), choice(WETH, Some("WETH"))];
        let e = pick_token("usdc", "Base", &choices).unwrap_err();
        assert!(e.contains(FAKE_USDC) && e.contains("address"), "{e}");
    }

    #[test]
    fn plain_usdc_still_resolves_in_any_case() {
        let choices = [choice(USDC, Some("USDC")), choice(WETH, Some("WETH"))];
        for typed in ["USDC", "usdc", " Usdc "] {
            assert_eq!(
                pick_token(typed, "Base", &choices).unwrap(),
                USDC.parse::<Address>().unwrap()
            );
        }
    }

    // ---- amounts ---------------------------------------------------------

    #[test]
    fn amount_is_token_units_and_amount_raw_is_base_units() {
        assert_eq!(
            one_amount(("amount", Some("50")), ("amount_raw", None), &[]).unwrap(),
            Some(Amount::Units("50".into()))
        );
        assert_eq!(
            one_amount(("amount", None), ("amount_raw", Some("50000000")), &[]).unwrap(),
            Some(Amount::Raw("50000000".into()))
        );
        assert_eq!(
            one_amount(("amount", None), ("amount_raw", None), &[]).unwrap(),
            None
        );
        let usdc = Amount::Units("50".into())
            .to_raw(Some(6), "USDC", "amount_raw")
            .unwrap();
        assert_eq!(usdc, U256::from(50_000_000u64));
        let raw = Amount::Raw("50000000".into())
            .to_raw(None, "USDC", "amount_raw")
            .unwrap();
        assert_eq!(raw, U256::from(50_000_000u64));
    }

    #[test]
    fn two_amounts_are_refused_naming_both() {
        let e = one_amount(
            ("amount", Some("50")),
            ("amount_raw", Some("50000000")),
            &[],
        )
        .unwrap_err();
        assert!(e.contains("`amount`") && e.contains("`amount_raw`"), "{e}");
        let e = one_amount(
            ("amount", Some("50")),
            ("amount_raw", None),
            &["input_amount_raw"],
        )
        .unwrap_err();
        assert!(e.contains("`input_amount_raw`"), "{e}");
    }

    #[test]
    fn decimals_are_the_tokens_own() {
        assert_eq!(
            units_to_raw("50", 6, "USDC").unwrap(),
            U256::from(50_000_000u64)
        );
        assert_eq!(
            units_to_raw("0.05", 18, "WETH").unwrap(),
            U256::from(50_000_000_000_000_000u64)
        );
        assert_eq!(
            units_to_raw("500", 18, "STRK").unwrap(),
            U256::from(500u64) * U256::from(10u64).pow(U256::from(18u64))
        );
        assert_eq!(
            units_to_raw(".5", 6, "USDC").unwrap(),
            U256::from(500_000u64)
        );
        assert_eq!(units_to_raw(" 7 ", 0, "X").unwrap(), U256::from(7u64));
    }

    #[test]
    fn a_token_amount_without_decimals_is_refused_not_guessed() {
        let e = Amount::Units("50".into())
            .to_raw(None, "USDC", "amount_raw")
            .unwrap_err();
        assert!(e.contains("amount_raw"), "{e}");
    }

    #[test]
    fn malformed_amounts_are_refused_in_plain_words() {
        for bad in [
            "", "-5", "+5", "1e6", "1,000", "1 000", "5.", "1.2.3", "abc", "0x10", "½",
        ] {
            let e = units_to_raw(bad, 6, "USDC").unwrap_err();
            assert!(!e.is_empty() && !e.contains("ParseError"), "{bad}: {e}");
        }
        let e = units_to_raw("0.0000001", 6, "USDC").unwrap_err();
        assert!(e.contains("6"), "{e}");
        for bad in ["", "5.0", "-1", "1e6", "50,000"] {
            assert!(base_units(bad).is_err(), "{bad}");
        }
        assert_eq!(base_units("6000000").unwrap(), U256::from(6_000_000u64));
    }

    #[test]
    fn an_amount_too_large_for_the_chain_is_refused() {
        let huge = "9".repeat(90);
        assert!(units_to_raw(&huge, 18, "WETH").is_err());
        assert!(base_units(&huge).is_err());
    }

    // ---- tokens ----------------------------------------------------------

    #[test]
    fn an_address_stays_an_address() {
        assert_eq!(
            as_address(USDC).unwrap().unwrap(),
            USDC.parse::<Address>().unwrap()
        );
        assert!(as_address("0xnope").unwrap().is_err());
        assert!(as_address("USDC").is_none());
    }

    #[test]
    fn a_symbol_naming_exactly_one_token_resolves() {
        let choices = [choice(USDC, Some("USDC")), choice(WETH, Some("WETH"))];
        assert_eq!(
            pick_token(" WETH ", "Base", &choices).unwrap(),
            WETH.parse::<Address>().unwrap()
        );
        // The same token named twice (Orbit's list and the Safe's
        // instructions) is still one token.
        let twice = [choice(USDC, Some("USDC")), choice(USDC, Some("USDC"))];
        assert_eq!(
            pick_token("USDC", "Base", &twice).unwrap(),
            USDC.parse::<Address>().unwrap()
        );
    }

    #[test]
    fn two_tokens_with_one_symbol_are_refused_with_both_listed() {
        let choices = [choice(USDC, Some("USDC")), choice(FAKE_USDC, Some("USDC"))];
        let e = pick_token("USDC", "Base", &choices).unwrap_err();
        assert!(e.contains(USDC) && e.contains(FAKE_USDC), "{e}");
        assert!(e.contains("address"), "{e}");
    }

    #[test]
    fn an_unknown_symbol_lists_the_safes_tokens() {
        let choices = [choice(USDC, Some("USDC")), choice(WETH, Some("WETH"))];
        let e = pick_token("STRK", "Base", &choices).unwrap_err();
        assert!(
            e.contains("STRK") && e.contains("USDC") && e.contains("WETH"),
            "{e}"
        );
        assert!(e.contains("isn't one of this Safe's tokens on Base"), "{e}");
    }

    #[test]
    fn an_unread_name_makes_the_lookup_refuse_rather_than_guess() {
        let choices = [choice(USDC, Some("USDC")), choice(FAKE_USDC, None)];
        let e = pick_token("USDC", "Base", &choices).unwrap_err();
        assert!(e.contains("address"), "{e}");
    }

    /// A mainnet Safe holding USD Yield positions has tokens whose real symbols are long and carry
    /// plain punctuation (every candidate here has `symbol: Some(..)`). Once nothing is unread,
    /// picking one by name resolves instead of refusing the whole Safe.
    #[test]
    fn the_usd_yield_safes_long_punctuated_symbols_resolve() {
        let sky_savings = Address::repeat_byte(0x51).to_checksum(None);
        let og_usdc = Address::repeat_byte(0x52).to_checksum(None);
        let pt_susde = Address::repeat_byte(0x53).to_checksum(None);
        let choices = [
            choice(USDC, Some("USDC")),
            choice(&sky_savings, Some("skyMoneyUsdtSavings")),
            choice(&og_usdc, Some("ymvOG-USDC")),
            choice(&pt_susde, Some("PT-sUSDE-27NOV2025")),
        ];
        assert_eq!(
            pick_token("skyMoneyUsdtSavings", "Ethereum", &choices).unwrap(),
            sky_savings.parse::<Address>().unwrap()
        );
        assert_eq!(
            pick_token("ymvOG-USDC", "Ethereum", &choices).unwrap(),
            og_usdc.parse::<Address>().unwrap()
        );
        assert_eq!(
            pick_token("PT-sUSDE-27NOV2025", "Ethereum", &choices).unwrap(),
            pt_susde.parse::<Address>().unwrap()
        );
        assert_eq!(
            pick_token("USDC", "Ethereum", &choices).unwrap(),
            USDC.parse::<Address>().unwrap()
        );
    }

    #[test]
    fn no_tokens_at_all_says_so() {
        let e = pick_token("USDC", "Base", &[]).unwrap_err();
        assert!(e.contains("address"), "{e}");
    }

    // ---- every gap at once -------------------------------------------------

    #[derive(serde::Deserialize, schemars::JsonSchema)]
    #[serde(deny_unknown_fields)]
    #[allow(dead_code)]
    struct Inner {
        dest_chain: String,
        input_token: String,
        #[serde(default)]
        recipient: Option<String>,
    }

    #[derive(serde::Deserialize, schemars::JsonSchema)]
    #[serde(tag = "kind", rename_all = "snake_case")]
    #[allow(dead_code)]
    enum Spec {
        Bridge { order: Inner },
        Raw { to: String, data: String },
    }

    #[derive(serde::Deserialize, schemars::JsonSchema)]
    #[serde(deny_unknown_fields)]
    #[allow(dead_code)]
    struct Args {
        #[serde(rename = "safe")]
        machine: Option<String>,
        input_token: String,
        output_token: String,
        call: Option<Spec>,
    }

    fn schema() -> Value {
        serde_json::to_value(rmcp::handler::server::tool::schema_for_type::<Args>()).unwrap()
    }

    #[test]
    fn another_id_of_the_flow_names_the_id_this_tool_takes() {
        let schema = json!({"type": "object", "additionalProperties": false,
            "properties": {"scope": {"type": "object"}, "review_id": {"type": "string"}},
            "required": ["scope", "review_id"]});
        for given in ["checkout_id", "operation_id"] {
            let found = gaps(&schema, &json!({"scope": {}, given: "0x01"}));
            let e = gap_refusal(&found);
            assert_eq!(
                e.message,
                format!(
                    "Nothing was done. This call is missing `review_id`. It doesn't take `{given}`; check the spelling against the tool's fields. This tool takes `review_id`, the id prepare_subscription_approval returned as `review.id`; `{given}` is a different id."
                )
            );
            let data = e.data.unwrap();
            assert_eq!(
                data["wanted_from"],
                json!({"review_id": "prepare_subscription_approval: review.id"})
            );
            assert!(data.get("use_instead").is_none());
        }
    }

    #[test]
    fn no_id_hint_where_this_tool_does_not_take_the_id() {
        // A tool without `review_id`, and a spelling slip, get the refusal as before.
        let schema = json!({"type": "object", "additionalProperties": false,
            "properties": {"operation_id": {"type": "string"}}, "required": ["operation_id"]});
        let found = gaps(&schema, &json!({"operation_id": "x", "review_id": "y"}));
        assert!(found.wanted_from.is_empty());
        let e = gap_refusal(&found);
        assert!(!e.message.contains("different id"));
        assert!(e.data.unwrap().get("wanted_from").is_none());
        // safe/scope never get a hint (Product, 20 Dec).
        let schema = json!({"type": "object", "additionalProperties": false,
            "properties": {"scope": {"type": "object"}}, "required": ["scope"]});
        assert!(
            gaps(&schema, &json!({"safe": "main"}))
                .wanted_from
                .is_empty()
        );
    }

    #[test]
    fn every_missing_and_unknown_field_is_named_at_once() {
        let g = gaps(&schema(), &json!({"machine": "x", "amont": "5"}));
        assert_eq!(g.missing, vec!["input_token", "output_token"]);
        assert_eq!(g.unknown, vec!["amont", "machine"]);
    }

    #[test]
    fn nested_and_tagged_fields_are_followed() {
        let g = gaps(
            &schema(),
            &json!({"input_token": "a", "output_token": "b",
                    "call": {"kind": "bridge", "order": {"inputtoken": "USDC"}}}),
        );
        assert_eq!(
            g.missing,
            vec!["call.order.dest_chain", "call.order.input_token"]
        );
        assert_eq!(g.unknown, vec!["call.order.inputtoken"]);
        let g = gaps(
            &schema(),
            &json!({"input_token": "a", "output_token": "b", "call": {"kind": "raw"}}),
        );
        assert_eq!(g.missing, vec!["call.data", "call.to"]);
    }

    #[test]
    fn a_complete_call_has_no_gaps() {
        let g = gaps(
            &schema(),
            &json!({"safe": "s", "input_token": "a", "output_token": "b",
                    "call": {"kind": "bridge", "order": {"dest_chain": "mainnet", "input_token": "USDC"}}}),
        );
        assert_eq!(g, Gaps::default());
    }

    /// The two tools that take a `call`, each through its own arguments, as a real request is read.
    #[cfg(feature = "write")]
    fn read_by(tool: &str, call: &Value, beside: &Value) -> Result<(), rmcp::ErrorData> {
        use crate::tools::write_tools::{ExecuteActionArgs, SimulateActionArgs};
        use rmcp::handler::server::tool::{parse_json_object, schema_for_type};
        let mut args = json!({"call": call});
        if tool == "execute_action" {
            args["sim_receipt"] = json!("r");
            args["idempotency_key"] = json!("k");
        }
        let args = args.as_object_mut().unwrap();
        args.extend(beside.as_object().unwrap().clone());
        let (read, schema) = match tool {
            "simulate_action" => (
                parse_json_object::<SimulateActionArgs>(args.clone()).map(|_| ()),
                schema_for_type::<SimulateActionArgs>(),
            ),
            "execute_action" => (
                parse_json_object::<ExecuteActionArgs>(args.clone()).map(|_| ()),
                schema_for_type::<ExecuteActionArgs>(),
            ),
            other => panic!("{other} takes a call: add it here"),
        };
        read.map_err(|e| name_every_gap(Err(e), Some(&schema), Some(args)).unwrap_err())
    }

    /// Every tool that takes a `call`, from the published list, so a new one can't be forgotten.
    #[cfg(feature = "write")]
    fn tools_with_a_call() -> Vec<String> {
        crate::tools::Service::published_tools()
            .into_iter()
            .filter(|t| {
                let schema = Value::Object((*t.input_schema).clone());
                schema.pointer("/properties/call").is_some()
            })
            .map(|t| t.name.to_string())
            .collect()
    }

    /// A Safe named inside the call was ignored, and the default Safe was used.
    #[cfg(feature = "write")]
    #[test]
    fn a_field_in_the_wrong_place_is_refused_with_the_right_one() {
        let tools = tools_with_a_call();
        assert!(tools.len() >= 2, "{tools:?}");
        let manage = json!({"kind": "manage_position", "mgmt_action": "a.b.C"});
        let bridge = json!({"bridge_id": 3, "dest_chain": "base", "input_token": "USDC",
            "output_token": "USDC", "amount": "5", "min_output": "5"});
        for tool in &tools {
            let refused = |call: &Value, beside: &Value| read_by(tool, call, beside).unwrap_err();
            let mut call = manage.clone();
            call["safe"] = json!("other");
            // Also when the right place names a Safe too, the same or another: never weighed up.
            for (beside, says) in [
                (json!({}), "`safe` goes next to `call`, not inside it."),
                (
                    json!({"safe": "other"}),
                    "Take `safe` out of `call`: it is already given next to it, and only that one counts.",
                ),
                (
                    json!({"safe": "main"}),
                    "Take `safe` out of `call`: it is already given next to it, and only that one counts.",
                ),
            ] {
                let e = refused(&call, &beside);
                assert_eq!(
                    e.message,
                    format!(
                        "Nothing was done. It doesn't take `call.safe`; check the spelling against the tool's fields. {says}"
                    )
                );
                let data = e.data.unwrap();
                assert_eq!(data["unknown"], json!(["call.safe"]));
                assert_eq!(data["belongs_at"], json!({"call.safe": "safe"}));
            }
            let mut order = bridge.clone();
            order["safe"] = json!("other");
            let e = refused(&json!({"kind": "bridge", "order": order}), &json!({}));
            assert!(e.message.contains("`safe` goes next to `call`"), "{e:?}");
            let e = refused(
                &json!({"kind": "bridge", "order": bridge, "amount": "5"}),
                &json!({}),
            );
            assert!(
                e.message.contains("`amount` goes inside `call.order`"),
                "{e:?}"
            );
            let e = refused(&manage, &json!({"mgmt_params": {}}));
            assert!(
                e.message.contains("`mgmt_params` goes inside `call`"),
                "{e:?}"
            );
            let mut call = manage.clone();
            call["target"] = json!("live");
            let e = refused(&call, &json!({}));
            assert!(e.message.contains("`target` goes next to `call`"), "{e:?}");
            for key in BESIDE_CALL_WHEN_SENDING {
                let mut call = manage.clone();
                call[*key] = json!("x");
                let e = refused(&call, &json!({}));
                let says = match tool.as_str() {
                    // The test's own request already has both.
                    "execute_action" => format!("Take `{key}` out of `call`"),
                    _ => format!("Leave `{key}` out here: only execute_action takes it"),
                };
                assert!(e.message.contains(&says), "{e:?}");
            }
            // Inside a swap's order, and inside a harvest's.
            let mut order = json!({"swapper_id": 1, "input_token": "0x", "output_token": "0x",
                "input_amount": "1", "min_output_amount": "1", "data": "0x"});
            order["deadline"] = json!(1);
            let e = refused(&json!({"kind": "swap", "order": order}), &json!({}));
            assert!(e.message.contains("`call.order.deadline`"), "{e:?}");
            let e = refused(
                &json!({"kind": "harvest", "action": "a.b.C", "swap_orders": [order]}),
                &json!({}),
            );
            assert!(e.message.contains("`call.swap_orders.0.deadline`"), "{e:?}");
            // A field Orbit doesn't know anywhere is named, without a guess.
            let e = refused(
                &json!({"kind": "raw", "to": "0x", "data": "0x", "gas_limit": 1}),
                &json!({}),
            );
            assert!(e.message.contains("`call.gas_limit`"), "{e:?}");
            assert!(!e.message.contains("goes"), "{e:?}");
        }
    }

    /// A call saved by an earlier version may carry such a field: saved calls are read as before.
    #[cfg(feature = "write")]
    #[test]
    fn a_saved_call_with_an_extra_field_still_reads() {
        for saved in [
            r#"{"kind": "manage_position", "mgmt_action": "a.b.C", "safe": "other"}"#,
            r#"{"kind": "bridge", "extra": 1, "order": {"bridge_id": 3, "dest_chain": "base",
                "input_token": "USDC", "output_token": "USDC", "extra": 1}}"#,
        ] {
            serde_json::from_str::<crate::writes::CallSpec>(saved).unwrap();
        }
    }

    /// Every `"call": {…}` written out in the docs and skills holds only fields the tools take.
    /// The short form in the orbit-portfolio skill isn't JSON, so this doesn't read it.
    #[cfg(feature = "write")]
    #[test]
    fn every_written_example_of_a_call_is_taken() {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
        let mut dirs = vec![root.join("docs"), root.join("skills")];
        let mut files = vec![root.join("README.md")];
        while let Some(dir) = dirs.pop() {
            for entry in std::fs::read_dir(dir).unwrap() {
                let path = entry.unwrap().path();
                if path.is_dir() {
                    dirs.push(path);
                } else if path.extension().is_some_and(|e| e == "md") {
                    files.push(path);
                }
            }
        }
        let schema = schemars::schema_for!(crate::writes::CallSpec).to_value();
        let mut found = 0;
        for file in files {
            // The examples carry comments: `# …` to the end of a line, and `/* … */`.
            let mut text = String::new();
            for line in std::fs::read_to_string(&file).unwrap().lines() {
                let line = line.split_once(" #").map_or(line, |(code, _)| code);
                text.push_str(&match (line.split_once("/*"), line.split_once("*/")) {
                    (Some((before, _)), Some((_, after))) => format!("{before}{after}"),
                    _ => line.to_string(),
                });
                text.push('\n');
            }
            for (at, key) in text.match_indices("\"call\": {") {
                let object = &text[at + key.len() - 1..];
                let call = serde_json::Deserializer::from_str(object)
                    .into_iter::<Value>()
                    .next()
                    .unwrap()
                    .unwrap_or_else(|e| panic!("{}: {e}", file.display()));
                let unknown = gaps(&schema, &call).unknown;
                assert!(unknown.is_empty(), "{}: {unknown:?}", file.display());
                found += 1;
            }
        }
        assert!(found >= 2, "{found}");
    }

    /// Every kind of call still reads, with all the fields it has.
    #[cfg(feature = "write")]
    #[test]
    fn a_whole_call_reads_as_before() {
        let order = json!({"swapper_id": 1, "input_token": "0x", "output_token": "0x",
            "input_amount": "1", "min_output_amount": "1", "data": "0x"});
        for tool in &tools_with_a_call() {
            for call in [
                json!({"kind": "manage_position", "mgmt_action": "a.b.C",
                    "mgmt_params": {"amount_to_deposit": "1", "safe": "0x"},
                    "acct_action": "a.b.D", "acct_params": {}}),
                json!({"kind": "harvest", "action": "a.b.C", "params": {"x": "1"},
                    "swap_orders": [order]}),
                json!({"kind": "swap", "quote_id": "q"}),
                json!({"kind": "swap", "quote_id": null, "order": order}),
                json!({"kind": "raw", "to": "0x", "data": "0x", "value": "0"}),
                json!({"kind": "bridge", "order": {"bridge_id": 3, "dest_chain": "base",
                    "recipient": null, "input_token": "USDC", "output_token": "USDC",
                    "input_amount": "1", "min_output_amount": "1",
                    "fill_deadline_offset_s": 1, "cctp_finality": "fast"}}),
                json!({"kind": "bridge", "order": {"bridge_id": 3, "dest_chain": "base",
                    "input_token": "USDC", "output_token": "USDC", "amount": "1",
                    "amount_raw": "1", "min_output": "1", "min_output_raw": "1"}}),
            ] {
                read_by(tool, &call, &json!({"safe": "main"}))
                    .unwrap_or_else(|e| panic!("{call}: {e:?}"));
                // What Orbit writes for this call reads too.
                let written: crate::writes::CallSpec = serde_json::from_value(call).unwrap();
                let written = serde_json::to_value(written).unwrap();
                read_by(tool, &written, &json!({})).unwrap_or_else(|e| panic!("{written}: {e:?}"));
            }
        }
    }

    fn parse_failure() -> Result<rmcp::model::CallToolResult, rmcp::ErrorData> {
        Err(rmcp::ErrorData::invalid_params(
            "failed to deserialize parameters: unknown field `amont`",
            None,
        ))
    }

    #[test]
    fn the_parsers_refusal_becomes_one_list() {
        let schema = schema();
        let args = json!({"amont": "5"});
        let out =
            name_every_gap(parse_failure(), schema.as_object(), args.as_object()).unwrap_err();
        let m = out.message.to_string();
        assert!(
            m.contains("`input_token`") && m.contains("`output_token`"),
            "{m}"
        );
        assert!(m.contains("`amont`"), "{m}");
        assert!(!m.contains("deserialize"), "{m}");
        let data = out.data.expect("data");
        assert_eq!(data["missing"], json!(["input_token", "output_token"]));
        assert_eq!(data["unknown"], json!(["amont"]));
    }

    #[test]
    fn anything_else_passes_through_untouched() {
        let schema = schema();
        let args = json!({"amont": "5"});
        // A handler's own refusal is not the parser's.
        let own = Err(rmcp::ErrorData::invalid_params("input_token: bad", None));
        let out = name_every_gap(own, schema.as_object(), args.as_object()).unwrap_err();
        assert_eq!(out.message, "input_token: bad");
        // A parser refusal the schema can't explain is said plainly,
        let fine = json!({"input_token": "a", "output_token": "b"});
        let out =
            name_every_gap(parse_failure(), schema.as_object(), fine.as_object()).unwrap_err();
        assert!(!out.message.contains("deserialize"), "{}", out.message);
        // Success is success.
        let ok = Ok(rmcp::model::CallToolResult::success(vec![]));
        assert!(name_every_gap(ok, schema.as_object(), args.as_object()).is_ok());
    }
}
