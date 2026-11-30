//! The watchdog's total-loss limit, from the signed mandate.
//!
//! The watchdog pauses the module when losses inside its window add up to
//! `max_window_loss` (an absolute amount in each Safe's accounting currency).
//! Orbit never writes a number of its own there. The one source is the
//! signed mandate: its daily limit (`global.caps.daily_deployment`),
//! which is an absolute amount, covers every Safe the mandate governs and does
//! not drift as balances change. A document Orbit cannot read, one nobody
//! signed, one that does not govern every watched Safe, or one whose loss
//! brake is off gives no limit, and `verify_setup` says so.

/// Why no total-loss limit was written, in plain words.
pub const NO_SIGNED_LIMITS: &str =
    "No limits you signed cover this Safe yet, so the watchdog has no total-loss limit.";
pub const LIMITS_UNREADABLE: &str =
    "Orbit couldn't read the limits you signed, so the watchdog has no total-loss limit.";
pub const CURRENCY_UNREAD: &str = "Orbit couldn't confirm which currency each of your Safes counts in, so the watchdog has no total-loss limit.";
pub const CURRENCY_MIXED: &str = "Your Safes count in different currencies and Orbit converts none, so the watchdog has no total-loss limit.";
pub const LIMIT_TOO_PRECISE: &str = "The limit you signed has more decimal places than your Safe's currency can hold, so the watchdog has no total-loss limit.";
pub const BRAKE_OFF: &str =
    "The limits you signed turn the loss brake off, so the watchdog has no total-loss limit.";

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WindowLoss {
    /// The amount, as the signed decimal string.
    Set(String),
    NotSet(&'static str),
}

impl WindowLoss {
    pub fn amount(&self) -> Option<&str> {
        match self {
            WindowLoss::Set(a) => Some(a),
            WindowLoss::NotSet(_) => None,
        }
    }
}

/// The signed daily limit and the Safes the signed document governs, or why
/// there is none.
fn signed_limit(
    settings: &crate::settings::Settings,
    safes: &[&str],
) -> Result<(String, Vec<String>), &'static str> {
    let path = crate::policy::registry::default_global_mandate_path_in(&settings.state_dir());
    let raw = match std::fs::read_to_string(&path) {
        Ok(raw) => raw,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Err(NO_SIGNED_LIMITS),
        Err(_) => return Err(LIMITS_UNREADABLE),
    };
    let Ok(m) = crate::policy::global::parse_global(&raw)
        .and_then(|m| crate::policy::global::validate_global(&m).map(|_| m))
    else {
        return Err(LIMITS_UNREADABLE);
    };
    // The registry's canonical view, so the brake and the policy engine agree
    // on which Safes the signed limits govern. A signed spelling that matches
    // one configured key reads as that key; every comparison after it is exact
    // (`g1_runtime::names_safe`).
    let m = crate::policy::registry::canonical_view_in(&m, settings);
    if m.mandate.activated_by.is_none()
        || safes.is_empty()
        || !safes
            .iter()
            .all(|s| crate::policy::g1_runtime::names_safe(&m, s))
    {
        return Err(NO_SIGNED_LIMITS);
    }
    if m.global.circuit_breaker_enabled == Some(false) {
        return Err(BRAKE_OFF);
    }
    let cap = m.global.caps.daily_deployment.trim().to_string();
    // The watchdog's own validation: a positive plain decimal.
    let parts: Vec<_> = cap.split('.').collect();
    let decimal = !cap.is_empty()
        && cap.len() <= 80
        && parts.len() <= 2
        && parts
            .iter()
            .all(|p| !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit()))
        && cap.bytes().any(|b| matches!(b, b'1'..=b'9'));
    if decimal {
        Ok((cap, m.mandate.safes.clone()))
    } else {
        Err(LIMITS_UNREADABLE)
    }
}

/// The signed limit for a watchdog covering `safes` (config names), before
/// the currency check. Use [`window_loss_checked`] for anything written.
pub fn window_loss(settings: &crate::settings::Settings, safes: &[&str]) -> WindowLoss {
    match signed_limit(settings, safes) {
        Ok((cap, _)) => WindowLoss::Set(cap),
        Err(why) => WindowLoss::NotSet(why),
    }
}

/// The unit rule, the policy engine's own (`portfolio::exposure::roll_up`):
/// the signed global limit is in the currency every governed Safe shares,
/// and Orbit converts none and guesses none. One currency read for every
/// governed Safe and all the same: the limit applies as signed. Any read
/// missing, or two currencies: no limit (fail closed), said plainly.
///
/// The watchdog parses the limit at each Safe's currency decimals, and
/// refuses every poll on a value with more fractional digits than that. A
/// limit that does not fit every governed Safe's decimals exactly is never
/// written: no limit, said plainly.
pub fn same_currency(amount: String, currencies: &[Option<(String, u8)>]) -> WindowLoss {
    if currencies.is_empty() || currencies.iter().any(Option::is_none) {
        return WindowLoss::NotSet(CURRENCY_UNREAD);
    }
    let distinct: std::collections::BTreeSet<&str> = currencies
        .iter()
        .flatten()
        .map(|(symbol, _)| symbol.as_str())
        .collect();
    if distinct.len() != 1 {
        return WindowLoss::NotSet(CURRENCY_MIXED);
    }
    let fraction = amount.split_once('.').map_or(0, |(_, f)| f.len());
    let fits = currencies
        .iter()
        .flatten()
        .all(|(_, decimals)| fraction <= usize::from(*decimals));
    if fits {
        WindowLoss::Set(amount)
    } else {
        WindowLoss::NotSet(LIMIT_TOO_PRECISE)
    }
}

/// How long one currency read may take before it counts as unread.
const READ_DEADLINE: std::time::Duration = std::time::Duration::from_secs(15);

/// A Safe's accounting currency as the portfolio names it, with its
/// decimals: the oracle reference label (18) for address(0), else the
/// token's symbol and decimals. `None` when either could not be read in
/// time: never a guess.
async fn currency_of(
    providers: &crate::chain::Providers,
    cfg: &crate::settings::MachineConfig,
) -> Option<(String, u8)> {
    let provider = providers.get(&cfg.chain).ok()?;
    let read = async {
        let token = crate::chain::module::IMakinaXModule::new(cfg.module, &provider)
            .accountingCurrency()
            .call()
            .await
            .ok()?;
        if token.is_zero() {
            return Some((
                crate::portfolio::ORACLE_REFERENCE_CURRENCY.to_string(),
                crate::portfolio::ORACLE_REFERENCE_DECIMALS,
            ));
        }
        let erc20 = crate::chain::module::IERC20::new(token, &provider);
        let symbol = erc20
            .symbol()
            .call()
            .await
            .ok()
            .filter(|s| !s.trim().is_empty())?;
        let decimals = erc20.decimals().call().await.ok()?;
        Some((symbol, decimals))
    };
    tokio::time::timeout(READ_DEADLINE, read)
        .await
        .ok()
        .flatten()
}

/// The limit the watchdog may be given for `watched`: the signed daily limit,
/// only when every Safe the signed document governs counts in one currency.
pub async fn window_loss_checked(
    settings: &crate::settings::Settings,
    providers: &crate::chain::Providers,
    watched: &[&str],
) -> WindowLoss {
    let (cap, governed) = match signed_limit(settings, watched) {
        Ok(found) => found,
        Err(why) => return WindowLoss::NotSet(why),
    };
    let mut currencies = Vec::with_capacity(governed.len());
    for safe in &governed {
        currencies.push(match settings.machines.get(safe) {
            Some(cfg) => currency_of(providers, cfg).await,
            None => None,
        });
    }
    same_currency(cap, &currencies)
}

/// What the running watchdog's saved configuration holds, for
/// `verify_setup`: the configured limit, or why there is none.
pub async fn report(
    settings: &crate::settings::Settings,
    providers: &crate::chain::Providers,
    machine: &str,
) -> serde_json::Value {
    let state = settings.state_dir();
    let state = state.as_path();
    let from_mandate = window_loss_checked(settings, providers, &[machine]).await;
    let file = crate::watchdog_runtime::directory(state).join("watchdog.toml");
    // Read-class, both builds: only the one key is looked at.
    let saved = match std::fs::read_to_string(&file) {
        Ok(text) => toml::from_str::<toml::Value>(&text)
            .map(|doc| {
                doc.get("max_window_loss")
                    .and_then(toml::Value::as_str)
                    .map(str::to_string)
            })
            .map_err(|_| ()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            return serde_json::json!({
                "total_loss_limit": "not_set",
                "detail": "The watchdog isn't set up yet.",
                "from_signed_limits": from_mandate.amount(),
            });
        }
        Err(_) => Err(()),
    };
    match saved {
        Ok(Some(amount)) => serde_json::json!({
            "total_loss_limit": "set",
            "amount": amount,
            "from_signed_limits": from_mandate.amount(),
        }),
        Ok(None) => serde_json::json!({
            "total_loss_limit": "not_set",
            "detail": match &from_mandate {
                WindowLoss::Set(_) => "The watchdog has no total-loss limit. You can set your signed daily limit as its absolute loss limit: ask your agent, or use the owner page, under Watchdog.",
                WindowLoss::NotSet(why) => why,
            },
            "from_signed_limits": from_mandate.amount(),
        }),
        Err(()) => serde_json::json!({
            "total_loss_limit": "unknown",
            "detail": "Orbit couldn't read the watchdog's settings.",
            "from_signed_limits": from_mandate.amount(),
        }),
    }
}

#[cfg(test)]
#[path = "containment_tests.rs"]
mod tests;
