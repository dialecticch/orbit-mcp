//! Package access for one Safe, for native MCP and the owner page.
//!
//! The access key is free. `get_credential_quote` only reads whether one is held;
//! `acquire_credential` mints it silently (one operator-signed request, nothing paid,
//! no transaction).
use super::Service;
use crate::watchdog_settings::Identity;
use alloy::primitives::B256;
use rmcp::{
    ErrorData as McpError,
    handler::server::wrapper::Parameters,
    model::{CallToolResult, Content},
    tool, tool_router,
};
use serde::Deserialize;
type Result<T> = std::result::Result<T, String>;

#[derive(Debug, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct AcquireArgs {
    pub identity: Identity,
    /// Accepted from older callers and ignored: there is no price to review.
    #[allow(dead_code)]
    #[serde(default)]
    #[schemars(with = "Option<crate::tools::arg_schema::Bytes32>")]
    pub revision: Option<B256>,
}

/// The `next` once a key is held.
const AVAILABLE_NEXT: &str = "Load the authenticated catalog or install the selected package. Do not get another access key.";
/// Said to the agent when the key is set up silently.
const READY_NEXT: &str = "Call acquire_credential with this safe now: it sets up the free access key by itself (nothing is paid, nothing to approve, no question for the owner). Then continue setup. If it answers refused, relay its owner_words as written and wait; do not retry on your own.";
/// `refusal` on a refused answer whose registration the service refused for good.
pub(crate) const REFUSAL_FINAL: &str = "final";
/// `refusal` on a refused answer the service can lift later (the wallet's agent isn't accepted yet).
pub(crate) const REFUSAL_NOT_YET: &str = "not_yet";
/// The registration was refused: a stop.
pub(crate) const FINAL_NEXT: &str = "Relay owner_words as written and stop. Do not retry: trying again will not change this. Nothing was charged.";
/// The wallet's agent isn't accepted yet: wait, and try when the owner says so.
pub(crate) const NOT_YET_NEXT: &str = "Relay owner_words as written and wait. Do not retry on your own; call acquire_credential again when the owner says to try again. Nothing was charged.";
/// Any other refusal.
const RELAY_NEXT: &str = "Relay owner_words as written. Nothing was charged.";
const WAITING_NEXT: &str =
    "Relay owner_words; call acquire_credential again in a minute. Nothing was charged.";
const UPDATE_NEXT: &str = "Relay owner_words to the owner: Orbit needs an update before it can get its access key. Nothing was charged.";

#[tool_router(router=credential_tool_router,vis="pub(crate)")]
impl Service {
    #[tool(
        description = "READ. Whether this Safe holds its package-access key. The key is free: no price, no payment, nothing to approve. status already_available | ready (call acquire_credential, which sets it up by itself) | refused or country_not_supported (the last request was refused and trying again will not change it: relay owner_words and stop) | unavailable_on_chain | legacy_unscoped_unsupported. Name the Safe with safe; expected_safe and expected_chain_id are optional checks."
    )]
    pub(crate) async fn get_credential_quote(
        &self,
        Parameters(identity): Parameters<Identity>,
    ) -> std::result::Result<CallToolResult, McpError> {
        let value = self
            .credential_quote(identity)
            .await
            .map_err(|e| McpError::invalid_params(crate::redact::scrub(&e), None))?;
        Ok(CallToolResult::success(vec![Content::text(
            value.to_string(),
        )]))
    }
    #[tool(
        description = "SIGNS A REQUEST, NO PAYMENT, NO TRANSACTION. Sets up this Safe's free package-access key: the operator signs one request and the key is stored privately. Nothing to show the owner or approve. Answers status complete (owner_words says the key is ready; key_state provisional or confirmed) | already_available | refused or update_needed (relay owner_words and follow next; do not retry on your own) | waiting (try again later). Name the Safe with safe; revision is ignored."
    )]
    pub(crate) async fn acquire_credential(
        &self,
        Parameters(args): Parameters<AcquireArgs>,
    ) -> std::result::Result<CallToolResult, McpError> {
        let value = self
            .credential_acquire(args)
            .await
            .map_err(|e| McpError::invalid_params(crate::redact::scrub(&e), None))?;
        if let Some(err) = residence_error(&value) {
            return Err(err);
        }
        Ok(CallToolResult::success(vec![Content::text(
            value.to_string(),
        )]))
    }
}

/// A residence answer as the error the agent and the owner page branch on:
/// `data.code` (`residence_check_needed` | `residence_check_pending`),
/// `data.link`, `data.owner_words` and `data.next`.
pub(crate) fn residence_error(answer: &serde_json::Value) -> Option<McpError> {
    let code = answer["status"].as_str()?;
    if code != crate::residence::NEEDED && code != crate::residence::PENDING {
        return None;
    }
    let words = answer["owner_words"]
        .as_str()
        .unwrap_or_default()
        .to_string();
    let mut data = serde_json::json!({});
    for field in ["code", "link", "owner_words", "next", "identity"] {
        data[field] = answer[field].clone();
    }
    Some(McpError::invalid_request(words, Some(data)))
}

/// What the checks before any mint found.
enum Precheck {
    Answer(serde_json::Value),
    Mint(Box<crate::settings::MachineConfig>),
}

impl Service {
    fn credential_precheck(&self, identity: &Identity) -> Result<Precheck> {
        let ctx = self.pipeline();
        let cfg = ctx
            .cfg(&identity.safe)
            .map_err(|_| "Choose a configured Safe for this credential")?;
        if cfg.safe.is_zero()
            || cfg.safe != identity.expected_safe
            || crate::chain::chain_id_for(&cfg.chain) != Some(identity.expected_chain_id)
        {
            return Err("Credential Safe identity mismatch".into());
        }
        let store = &self.inner.credentials;
        if matches!(
            store.read_for_safe("dialectic", cfg.safe),
            crate::credentials::CredentialRead::LegacyUnscoped
        ) {
            return Ok(Precheck::Answer(serde_json::json!({
                "identity": identity,
                "status": "legacy_unscoped_unsupported",
                "credential_available": false,
                "reason": crate::credentials::LEGACY_UNSCOPED_NOTICE,
                "next": "Have the user register a scoped key privately; do not reuse the old key.",
            })));
        }
        if store.key_for_safe("dialectic", cfg.safe).is_some() {
            self.spawn_terms_flush();
            return Ok(Precheck::Answer(serde_json::json!({
                "identity": identity,
                "status": "already_available",
                "credential_available": true,
                "free": true,
                "owner_words": crate::curator_mint::CONFIRMED_WORDS,
                "next": AVAILABLE_NEXT,
            })));
        }
        if let Some(reason) = crate::credentials::unavailable_on_chain_notice(&cfg.chain) {
            return Ok(Precheck::Answer(serde_json::json!({
                "identity": identity,
                "status": "unavailable_on_chain",
                "credential_available": false,
                "safe_chain": cfg.chain,
                "issuance_chain": "base",
                "reason": reason,
                "next": "No access key is available on this network in this release. Nothing was requested or paid.",
            })));
        }
        Ok(Precheck::Mint(Box::new(cfg.clone())))
    }

    /// `get_credential_quote`: read only. There is no price.
    pub(crate) async fn credential_quote(&self, identity: Identity) -> Result<serde_json::Value> {
        Ok(match self.credential_precheck(&identity)? {
            Precheck::Answer(v) => v,
            // The last request for this Safe was refused: the same answer and the
            // same stop, not an invitation to ask again.
            Precheck::Mint(cfg) if self.remembered_key_refusal(cfg.safe).is_some() => {
                self.remembered_key_refusal(cfg.safe).unwrap_or_default()
            }
            Precheck::Mint(_) => serde_json::json!({
                "identity": identity,
                "status": "ready",
                "credential_available": false,
                "free": true,
                "next": READY_NEXT,
            }),
        })
    }

    /// `acquire_credential`: mint the free key now.
    pub(crate) async fn credential_acquire(&self, args: AcquireArgs) -> Result<serde_json::Value> {
        let identity = args.identity;
        let cfg = match self.credential_precheck(&identity)? {
            Precheck::Answer(v) => return Ok(v),
            Precheck::Mint(cfg) => cfg,
        };
        let report = self
            .mint_dialectic_catalog_key(&cfg, identity.expected_chain_id, "package access")
            .await;
        let answer = self.access_answer(&identity, &report, cfg.safe);
        self.note_key_answer(cfg.safe, &answer);
        Ok(answer)
    }

    /// Keep a key request's answer for this Safe when it is a stop ([`is_key_stop`]),
    /// or forget the last one when this answer is anything else.
    pub(crate) fn note_key_answer(
        &self,
        safe: alloy::primitives::Address,
        answer: &serde_json::Value,
    ) {
        let mut kept = self
            .inner
            .key_refusals
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if is_key_stop(answer) {
            kept.insert(safe, answer.clone());
        } else {
            kept.remove(&safe);
        }
    }

    /// The answer of the last refused key request for `safe` in this process,
    /// while the Safe still holds no key.
    pub(crate) fn remembered_key_refusal(
        &self,
        safe: alloy::primitives::Address,
    ) -> Option<serde_json::Value> {
        if self
            .inner
            .credentials
            .key_for_safe("dialectic", safe)
            .is_some()
        {
            return None;
        }
        self.inner
            .key_refusals
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&safe)
            .cloned()
    }

    /// Post a queued Terms acceptance in the background, with the
    /// first key this install holds. Never waited for; never blocks setup.
    pub(crate) fn spawn_terms_flush(&self) {
        let settings = self.settings();
        if crate::terms::load(&settings.state_dir()).is_none_or(|a| !a.waits_to_be_sent()) {
            return;
        }
        let safes: Vec<_> = settings
            .machines
            .values()
            .map(|m| m.safe)
            .filter(|s| !s.is_zero())
            .collect();
        let Ok(rt) = tokio::runtime::Handle::try_current() else {
            return;
        };
        rt.spawn(async move {
            let store = crate::credentials::CredentialStore::new(settings.credentials_dir());
            for safe in safes {
                if crate::terms::flush_for(&settings, &store, "dialectic", safe).await
                    != crate::terms::Flush::NotYet
                {
                    break;
                }
            }
        });
    }

    /// The page's and agent's answer after a mint attempt.
    fn access_answer(
        &self,
        identity: &Identity,
        report: &crate::install_mint::Report,
        safe: alloy::primitives::Address,
    ) -> serde_json::Value {
        access_answer(
            identity,
            report,
            self.inner
                .credentials
                .key_for_safe("dialectic", safe)
                .is_some(),
        )
        .inspect(|_| self.spawn_terms_flush())
        .unwrap_or_else(|v| v)
    }
}

/// Whether a key answer is a stop that trying again will not change: the
/// registration itself was refused, or the country isn't supported. Only these
/// are remembered; a wait, a rate limit or a wallet the service doesn't accept
/// yet is not.
pub(crate) fn is_key_stop(answer: &serde_json::Value) -> bool {
    answer["credential_available"] != true
        && (answer["status"] == crate::access_code::COUNTRY_NOT_SUPPORTED_CODE
            || answer["refusal"] == REFUSAL_FINAL)
}

/// `Ok` when the key is held now (complete), `Err` with the plain refusal.
pub(crate) fn access_answer(
    identity: &Identity,
    report: &crate::install_mint::Report,
    held: bool,
) -> std::result::Result<serde_json::Value, serde_json::Value> {
    if held {
        let state = report
            .minted()
            .map(|m| m.key_state)
            .unwrap_or(crate::curator_mint::KeyState::Unstated);
        return Ok(serde_json::json!({
            "identity": identity,
            "status": "complete",
            "credential_available": true,
            "free": true,
            "key_state": state.kind(),
            "owner_words": state.owner_words(),
            "next": AVAILABLE_NEXT,
        }));
    }
    let note = report.owner_words().to_string();
    if let Some(check) = report.residence_check() {
        let mut answer = check.data();
        answer["identity"] = serde_json::json!(identity);
        answer["status"] = serde_json::json!(check.code);
        answer["credential_available"] = serde_json::json!(false);
        answer["free"] = serde_json::json!(true);
        answer["reason"] = answer["owner_words"].clone();
        return Err(answer);
    }
    if let (Some(code), Some(next)) = (report.code(), report.next()) {
        return Err(serde_json::json!({
            "identity": identity,
            "status": code,
            "credential_available": false,
            "free": true,
            "owner_words": note,
            "reason": note,
            "next": next,
        }));
    }
    use crate::install_mint::Kind;
    // By the kind of the service's answer, never by its words.
    let (status, refusal, next) = match report.kind() {
        Kind::UpdateNeeded => ("update_needed", None, UPDATE_NEXT),
        Kind::Wait => ("waiting", None, WAITING_NEXT),
        Kind::Final => ("refused", Some(REFUSAL_FINAL), FINAL_NEXT),
        Kind::NotYet => ("refused", Some(REFUSAL_NOT_YET), NOT_YET_NEXT),
        Kind::Hold | Kind::Other => ("refused", None, RELAY_NEXT),
    };
    let mut answer = serde_json::json!({
        "identity": identity,
        "status": status,
        "credential_available": false,
        "free": true,
        "owner_words": note,
        "reason": note,
        "next": next,
    });
    if let Some(refusal) = refusal {
        answer["refusal"] = serde_json::json!(refusal);
    }
    Err(answer)
}

#[cfg(test)]
#[path = "credential_tools_tests.rs"]
mod tests;

#[path = "credential_setup_step.rs"]
pub(crate) mod credential_setup_step;
