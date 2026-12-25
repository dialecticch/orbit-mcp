//! Owner-page steps that also work from chat.
//!
//! Class A (loosening) steps run only on an owner's EIP-191 signature over a message naming the step, Safe, network, facts, nonce and expiry; the agent's own key never counts. Class B (neutral or tightening) steps run on the owner's relayed word.

use super::Service;
use crate::chat_confirm::{self, Refused, Step};
use crate::safety::audit_log::AuditOutcome;
use rmcp::{
    ErrorData as McpError,
    model::{CallToolResult, Content},
};
use serde_json::{Value, json};

const NOTHING_TO_CLEAR: &str = "Orbit isn't stopped by its loss breaker on this Safe, so there is nothing to clear. Nothing was changed.";

pub(crate) const SIGNATURE_REQUIRED: Refused = Refused {
    code: "owner_signature_required",
    message: "This step needs the owner's signature from their own wallet, not only a reply in chat. Nothing was changed. Ask again for the signing link to give them.",
};
/// The question went out with a signing page that sends the answer back, and
/// no answer has come back yet.
const SIGNATURE_NOT_BACK: Refused = Refused {
    code: "owner_signature_not_back_yet",
    message: "The owner's approval hasn't come back from the signing page yet. Nothing was changed. Ask them to finish on the page, or to paste the signature here.",
};
const SIGNATURE_UNREADABLE: Refused = Refused {
    code: "owner_signature_unreadable",
    message: "That signature couldn't be read. Nothing was changed. Ask the owner to copy the whole signature again.",
};
pub(crate) const SIGNATURE_INVALID: Refused = Refused {
    code: "owner_signature_invalid",
    message: "That signature isn't from a wallet that controls this Safe, or it was made for a different message. Nothing was changed.",
};
const AGENT_SIGNATURE: Refused = Refused {
    code: "operator_signature",
    message: "That signature is from your agent's own wallet, which never counts as the owner's. Nothing was changed.",
};
/// The list of wallets Orbit keeps here couldn't be read.
const HELD_UNREADABLE: Refused = Refused {
    code: "held_unreadable",
    message: "Orbit couldn't read the list of wallets it keeps on this computer, so it can't tell this signature isn't your agent's own. Nothing was changed. Try again, or ask for help.",
};
const OWNERS_UNREADABLE: Refused = Refused {
    code: "owners_unreadable",
    message: "Orbit couldn't check who controls this Safe right now. Nothing was changed. Try again in a moment.",
};
/// A per-Safe step whose Safe has no single owner wallet (cannot happen
/// for one Safe; kept for the shape).
pub(crate) const NOT_ITS_OWNER: Refused = SIGNATURE_INVALID;
/// Going back is host-wide, so one wallet must control every configured
/// Safe.
pub(crate) const VERSION_BACK_NO_COMMON_OWNER: Refused = Refused {
    code: "no_common_owner",
    message: "Going back to an earlier Orbit version needs one wallet that controls every Safe set up here, and no single wallet does. Nothing was changed. The owner can go back in a terminal on this computer with orbit-mcp self-update --tag <version> (or --rollback), or on the owner page.",
};
/// A multi-Safe step with no one wallet controlling every Safe it affects.
pub(crate) const NO_COMMON_OWNER: Refused = Refused {
    code: "no_common_owner",
    message: "This change needs one wallet that controls every Safe it affects, and no single wallet does. Nothing was changed. The owner can make it on the owner page.",
};
pub(crate) const NO_SAFE: Refused = Refused {
    code: "no_owner_safe",
    message: "Orbit has no Safe set up here whose owner could sign for this. Nothing was changed. The owner can do it on the owner page or in a terminal on this computer.",
};

/// One class-A step: what the owner signs for.
pub(crate) struct OwnerSignedStep {
    pub step: Step,
    /// The configured Safes the signer must control, ALL of them. One Safe
    /// for a per-Safe step; every configured Safe for a host-wide one (the
    /// Orbit version).
    pub safes: Vec<String>,
    /// The step's own facts (trip and holds; target and running version).
    pub facts: Value,
    /// The plain sentence the owner reads, first in the message.
    pub sentence: String,
    /// What the agent calls again, with which fields.
    pub call_again: &'static str,
    /// What to say when no one wallet controls every Safe in `safes`.
    pub no_common_owner: Refused,
    /// Read the Safes' owners through Orbit's compiled-in reference
    /// connections instead of the configured one: for a step that replaces
    /// the configured connection, which may be the broken part.
    pub via_reference: bool,
}

/// The owner's answer to a class-A step, as the tool received it.
pub(crate) struct OwnerAnswer<'a> {
    pub confirm: Option<&'a str>,
    pub signature: Option<&'a str>,
    pub signer_address: Option<&'a str>,
}

impl OwnerAnswer<'_> {
    /// The first call: nothing of an answer yet.
    pub(crate) fn is_empty(&self) -> bool {
        self.confirm.is_none() && self.signature.is_none()
    }
}

#[path = "owner_page_steps.rs"]
pub(crate) mod page;

pub(crate) fn refusal(r: Refused) -> McpError {
    McpError::invalid_params(r.message, Some(json!({"code": r.code})))
}

/// One configured Safe as the signed message names it.
pub(crate) struct Named {
    name: String,
    cfg: crate::settings::MachineConfig,
}

fn safe_list(named: &[Named]) -> Value {
    Value::Array(
        named
            .iter()
            .map(|n| {
                json!({
                    "safe": n.name,
                    "safe_address": n.cfg.safe.to_checksum(None),
                    "chain": n.cfg.chain,
                    "chain_id": crate::chain::chain_id_for(&n.cfg.chain),
                })
            })
            .collect(),
    )
}

/// The digest of the Safe list, bound into the signed message: a Safe added,
/// removed or moved after the question makes the answer refuse.
fn safes_digest(named: &[Named]) -> String {
    let canonical = serde_jcs::to_vec(&safe_list(named)).unwrap_or_default();
    format!(
        "{:x}",
        alloy::primitives::keccak256([b"orbit-owner-safes/1\n".as_slice(), &canonical].concat())
    )
}

impl OwnerSignedStep {
    fn binding(&self, named: &[Named]) -> Value {
        json!({
            "safes": safe_list(named),
            "safes_digest": safes_digest(named),
            "facts": self.facts,
        })
    }

    /// The exact text signed. Rebuilt from the staged question at check
    /// time, never taken from the paste.
    fn message(&self, named: &[Named], staged: &chat_confirm::Staged) -> String {
        let until = chrono::DateTime::from_timestamp(staged.expires_at, 0)
            .map(|d| d.to_rfc3339_opts(chrono::SecondsFormat::Secs, true))
            .unwrap_or_default();
        // The spending plan is signed as a short text: the Safe, one line per
        // network, the expiry, and one "Check code" (the plan digest and the nonce).
        if self.step == Step::FundingPlanApproval
            && let (Some(digest), [n]) = (self.facts["plan_digest"].as_str(), named)
        {
            let until = chrono::DateTime::from_timestamp(staged.expires_at, 0)
                .map(|d| d.format("%-d %b %Y, %H:%M UTC").to_string())
                .unwrap_or_default();
            return format!(
                "Orbit spending plan for Safe {} on {}\n{}\nValid until {until}\nCheck code: {digest}/{}",
                n.cfg.safe.to_checksum(None),
                crate::kit_chain::display_name(&n.cfg.chain),
                self.sentence,
                staged.nonce,
            );
        }
        let facts = serde_jcs::to_string(&self.facts).unwrap_or_default();
        let safes: Vec<String> = named
            .iter()
            .map(|n| {
                format!(
                    "{} ({}) on {} ({})",
                    n.name,
                    n.cfg.safe.to_checksum(None),
                    n.cfg.chain,
                    crate::chain::chain_id_for(&n.cfg.chain).unwrap_or_default()
                )
            })
            .collect();
        format!(
            "Orbit owner approval\n\n{}\n\nStep: {}\nSafe: {}\nSafes digest: {}\nDetails: {facts}\nNonce: {}\nValid until: {until}",
            self.sentence,
            self.step.name(),
            safes.join("; "),
            safes_digest(named),
            staged.nonce,
        )
    }
}

/// A Safe's owners read from Orbit's reference connections: the recorded
/// owners once a reference agrees with them, or, with no record yet, what
/// two agreeing references report (the rule a first record follows).
async fn reference_owners(
    settings: &crate::settings::Settings,
    n: &Named,
) -> Result<Vec<alloy::primitives::Address>, Refused> {
    use crate::onboard::owner_pin;
    let chain_id = crate::chain::chain_id_for(&n.cfg.chain).ok_or(OWNERS_UNREADABLE)?;
    let pin = owner_pin::trusted(
        &settings.state_dir(),
        &owner_pin::quick_setup_chain_key(&n.cfg.chain),
        chain_id,
        n.cfg.safe,
    );
    let recorded = matches!(pin, Ok(Some(_)));
    let (live, threshold) = crate::onboard::reference_rpc::agreed_owner_set(
        &n.cfg.chain,
        n.cfg.safe,
        if recorded { 1 } else { 2 },
    )
    .await
    .map_err(|_| OWNERS_UNREADABLE)?;
    if recorded {
        owner_pin::judge(pin, &live, threshold).map_err(|_| OWNERS_UNREADABLE)
    } else {
        Ok(live)
    }
}

/// The most [`Service::portal_unconfirmed`] takes.
const LINK_CHECK_LIMIT: std::time::Duration = std::time::Duration::from_secs(45);

/// Why the owners of a wallet can't be confirmed for a browser connection now.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Unconfirmed {
    /// The settled block doesn't have the wallet yet; how old that block is.
    TooNew {
        settled_age_s: Option<u64>,
    },
    Unread,
}

/// [`reference_owners`], for the browser connection only (its sign-in, its report and its pause).
/// A wallet this Orbit set up itself, and that the settled block doesn't have yet, is read at a
/// recent block instead; the owners and approvals there must be exactly the recorded ones.
async fn browser_owners(
    settings: &crate::settings::Settings,
    n: &Named,
) -> Result<Vec<alloy::primitives::Address>, Unconfirmed> {
    use crate::onboard::owner_pin::{self, PinSource};
    use crate::onboard::reference_rpc::{NewWallet, new_wallet_owners};
    if let Ok(owners) = reference_owners(settings, n).await {
        return Ok(owners);
    }
    let NewWallet::New {
        owners,
        settled_age_s,
    } = new_wallet_owners(&n.cfg.chain, n.cfg.safe).await
    else {
        return Err(Unconfirmed::Unread);
    };
    let too_new = Unconfirmed::TooNew { settled_age_s };
    let chain_id = crate::chain::chain_id_for(&n.cfg.chain).ok_or(Unconfirmed::Unread)?;
    let pin = owner_pin::trusted(
        &settings.state_dir(),
        &owner_pin::quick_setup_chain_key(&n.cfg.chain),
        chain_id,
        n.cfg.safe,
    );
    let set_up_here = matches!(
        &pin,
        Ok(Some(p)) if matches!(p.source, PinSource::SetupBatch | PinSource::QuickSetupReceipt)
    );
    let Some((live, threshold)) = owners.filter(|_| set_up_here) else {
        return Err(too_new);
    };
    owner_pin::judge(pin, &live, threshold).map_err(|_| too_new)
}

/// The configured Safes (with an address), sorted by name.
pub(crate) fn configured_safes(settings: &crate::settings::Settings) -> Vec<String> {
    let mut names: Vec<String> = settings
        .machines
        .iter()
        .filter(|(_, c)| !c.safe.is_zero())
        .map(|(n, _)| n.clone())
        .collect();
    names.sort();
    names
}

impl Service {
    fn named_safes(&self, safes: &[String]) -> Result<Vec<Named>, Refused> {
        let settings = self.settings();
        if safes.is_empty() {
            return Err(NO_SAFE);
        }
        safes
            .iter()
            .map(|name| {
                settings
                    .machines
                    .get(name)
                    .filter(|c| !c.safe.is_zero())
                    .map(|cfg| Named {
                        name: name.clone(),
                        cfg: cfg.clone(),
                    })
                    .ok_or(NO_SAFE)
            })
            .collect()
    }

    /// The one list of wallets Orbit keeps here or has set up as an agent or
    /// guardian role (`HeldAddresses::collect`). Unreadable: fail closed.
    pub(crate) fn held_here(&self) -> Result<crate::held_addresses::HeldAddresses, Refused> {
        crate::held_addresses::HeldAddresses::collect(&self.settings(), self.signer_operator())
            .map_err(|_| HELD_UNREADABLE)
    }

    /// Who signed a portal login, if it is an owner of a Safe set up here, read
    /// now through Orbit's reference connections (Security P3 rule (e)). A
    /// wallet Orbit keeps here never counts. `owners_unread` when no Safe's
    /// owners could be read and no Safe matched.
    pub(crate) async fn portal_owner(
        &self,
        message: &str,
        signature: &[u8],
        hint: Option<alloy::primitives::Address>,
    ) -> Result<alloy::primitives::Address, crate::portal::pairing::Refusal> {
        use crate::portal::pairing::Refusal;
        let settings = self.settings();
        let named = self
            .named_safes(&configured_safes(&settings))
            .map_err(|_| Refusal::NotOwner)?;
        let mut unread = false;
        for n in &named {
            let Ok(owners) = browser_owners(&settings, n).await else {
                unread = true;
                continue;
            };
            let Some(p) = crate::onboard::reference_rpc::reference_provider(&n.cfg.chain).await
            else {
                unread = true;
                continue;
            };
            match crate::owner::verify_signature_bounded(
                &p,
                &n.cfg.chain,
                &owners,
                message,
                signature,
                hint,
                "the Orbit portal login",
            )
            .await
            {
                Ok(a) => {
                    let held = self.held_here().map_err(|_| Refusal::OwnersUnread)?;
                    return if held.contains(a) {
                        Err(Refusal::NotOwner)
                    } else {
                        Ok(a)
                    };
                }
                Err(crate::Error::Rpc(_)) => unread = true,
                Err(_) => {}
            }
        }
        if unread {
            return Err(Refusal::OwnersUnread);
        }
        let readable = hint.is_some()
            || alloy::primitives::Signature::try_from(signature)
                .ok()
                .and_then(|s| s.recover_address_from_msg(message.as_bytes()).ok())
                .is_some();
        Err(if readable {
            Refusal::NotOwner
        } else {
            Refusal::BadSignature
        })
    }

    /// The configured Safes `owner` controls now, read through Orbit's
    /// reference connections. `Err` when some Safe's owners couldn't be read and
    /// none of the readable ones is the owner's: the caller then waits, and never
    /// ends a pairing on a failed read.
    pub(crate) async fn portal_owned_safes(
        &self,
        owner: alloy::primitives::Address,
    ) -> Result<Vec<String>, ()> {
        let settings = self.settings();
        let Ok(named) = self.named_safes(&configured_safes(&settings)) else {
            return Ok(Vec::new());
        };
        let (mut owned, mut unread) = (Vec::new(), false);
        for n in &named {
            match browser_owners(&settings, n).await {
                Ok(o) if o.contains(&owner) => owned.push(n.name.clone()),
                Ok(_) => {}
                Err(_) => unread = true,
            }
        }
        if owned.is_empty() && unread {
            return Err(());
        }
        Ok(owned)
    }

    /// Why a browser couldn't be connected now, read before a link is made. `None`: at least one
    /// wallet set up here can be confirmed, or none is set up.
    pub(crate) async fn portal_unconfirmed(&self) -> Option<Unconfirmed> {
        let settings = self.settings();
        let named = self.named_safes(&configured_safes(&settings)).ok()?;
        let read = async {
            let mut why = Unconfirmed::Unread;
            for n in &named {
                match browser_owners(&settings, n).await {
                    Ok(_) => return None,
                    Err(e @ Unconfirmed::TooNew { .. }) => why = e,
                    Err(Unconfirmed::Unread) => {}
                }
            }
            Some(why)
        };
        tokio::time::timeout(LINK_CHECK_LIMIT, read)
            .await
            .unwrap_or(Some(Unconfirmed::Unread))
    }

    /// The owners recorded for each Safe, after the live chain agreed.
    async fn owners_of(
        &self,
        named: &[Named],
        via_reference: bool,
    ) -> Result<Vec<Vec<alloy::primitives::Address>>, Refused> {
        let ctx = self.pipeline();
        let mut all = Vec::with_capacity(named.len());
        for n in named {
            if via_reference {
                all.push(reference_owners(&self.settings(), n).await?);
                continue;
            }
            all.push(
                crate::owner::owner_pin_gate::pinned_owners(
                    &ctx,
                    &n.name,
                    crate::owner::owner_read_bound(),
                )
                .await
                .map_err(|_| OWNERS_UNREADABLE)?,
            );
        }
        Ok(all)
    }

    /// First call of a class-A step: stage the question and hand back the
    /// signing link. Nothing changes. Refuses up front when no one wallet
    /// controls every Safe the step needs.
    pub(crate) async fn ask_owner_signature(
        &self,
        ask: &OwnerSignedStep,
    ) -> Result<CallToolResult, Refused> {
        let (named, message, staged) = self.stage_owner_signature(ask).await?;
        let link = crate::signing_page::message_link(&message);
        // When a mailbox opens, the page can send the answer straight back;
        // otherwise (passes off, relay down, slow) the owner pastes as before.
        let plain = link.clone();
        let link = match self.relay_setup() {
            Some(setup) => tokio::time::timeout(
                super::relay_wake::ATTACH_BUDGET,
                crate::relay::returns::attach(
                    Some(&setup),
                    &self.settings().state_dir(),
                    &staged.reference,
                    &link,
                    u64::try_from(staged.expires_at).unwrap_or(0),
                    u64::try_from(now()).unwrap_or(0),
                ),
            )
            .await
            .unwrap_or(plain.clone()),
            None => plain.clone(),
        };
        let page_returns = link != plain;
        Ok(CallToolResult::success(vec![Content::text(
            json!({
                "status": "needs_owner_signature",
                "changed": false,
                "owner_sentence": ask.sentence,
                "message_to_sign": message,
                "signing_link": link,
                "tell_the_user": crate::signing_page::tell_the_user("approve this", &link),
                "paste_rule": crate::signing_page::PASTE_RULE,
                "who_signs": if named.len() > 1 {
                    "One wallet that controls every Safe named in the message signs. Your agent's own wallet never counts."
                } else {
                    "A wallet that controls this Safe signs. Your agent's own wallet never counts."
                },
                "confirm": staged.reference,
                "expires_at": staged.expires_at,
                "valid_for_s": chat_confirm::TTL_S,
                "next": if page_returns {
                    format!(
                        "Relay tell_the_user with signing_link complete, then wait. When the owner says they approved on the page, call {0} with confirm set to this reference only. If they paste a signature instead, call {0} with confirm set to this reference and signature set to what they pasted (signer_address only for a contract wallet). If they say no, do nothing: nothing was changed.",
                        ask.call_again
                    )
                } else {
                    format!(
                        "Relay tell_the_user with signing_link complete, then wait. Only when the owner pastes a signature back, call {} with confirm set to this reference and signature set to what they pasted (signer_address only for a contract wallet). If they say no, do nothing: nothing was changed.",
                        ask.call_again
                    )
                },
            })
            .to_string(),
        )]))
    }

    /// Stage a class-A question and build the exact message the owner signs. Nothing changes.
    /// Shared by chat and the owner page, so one verifier serves both.
    pub(crate) async fn stage_owner_signature(
        &self,
        ask: &OwnerSignedStep,
    ) -> Result<(Vec<Named>, String, chat_confirm::Staged), Refused> {
        let named = self.named_safes(&ask.safes)?;
        let owners = self.owners_of(&named, ask.via_reference).await?;
        let common = owners
            .first()
            .map(|first| {
                first
                    .iter()
                    .any(|o| owners.iter().all(|set| set.contains(o)))
            })
            .unwrap_or(false);
        if !common {
            return Err(ask.no_common_owner);
        }
        let staged = chat_confirm::stage(
            &self.settings().state_dir(),
            ask.step,
            ask.binding(&named),
            now(),
        )
        .map_err(|_| chat_confirm::UNREADABLE)?;
        let message = ask.message(&named, &staged);
        Ok((named, message, staged))
    }

    /// Second call of a class-A step: the owner's signature over exactly the
    /// staged question, from one wallet that controls EVERY Safe of the
    /// step, then the question is used up. Returns the signer. A bad
    /// signature leaves the question standing; a used, expired or changed
    /// one (the Safe list included) is refused.
    ///
    /// The reference alone redeems only an answer the signing page sent back
    /// through the relay, and that answer is checked exactly as a paste.
    pub(crate) async fn redeem_owner_signature(
        &self,
        ask: &OwnerSignedStep,
        answer: &OwnerAnswer<'_>,
    ) -> Result<alloy::primitives::Address, Refused> {
        let state = self.settings().state_dir();
        let Some(reference) = answer.confirm else {
            return Err(SIGNATURE_REQUIRED);
        };
        if answer.signature.is_some() {
            let signer = self.redeem_pasted(ask, answer).await?;
            // Answered by paste: the page's mailbox is not needed any more.
            let _ = crate::relay::returns::forget(&state, reference);
            return Ok(signer);
        }
        if !matches!(
            crate::relay::returns::status(&state, reference),
            Ok(Some(_))
        ) {
            return Err(SIGNATURE_REQUIRED);
        }
        self.relay_collect_now().await;
        let Ok(Some(mut back)) = crate::relay::returns::returned(&state, reference) else {
            return Err(SIGNATURE_NOT_BACK);
        };
        // Answers are checked oldest first; a refused one is dropped and the
        // next is checked, so an answer written first by someone else does
        // not end the return before the owner's own is looked at.
        let (outcome, receipt) = loop {
            let pasted = OwnerAnswer {
                confirm: Some(reference),
                signature: Some(&back.signature),
                signer_address: back.signer_address.as_deref(),
            };
            let outcome = self.redeem_pasted(ask, &pasted).await;
            match &outcome {
                Ok(_) => break (outcome, Some(crate::relay::client::Receipt::Received)),
                // Could not check it now: keep the answer for the next try.
                Err(r)
                    if r.code == OWNERS_UNREADABLE.code
                        || r.code == chat_confirm::UNREADABLE.code =>
                {
                    break (outcome, None);
                }
                Err(r) => {
                    let _ = crate::relay::returns::drop_answer(&state, reference, back.seq);
                    match crate::relay::returns::returned(&state, reference) {
                        Ok(Some(next)) => back = next,
                        _ => {
                            let code = r.code.to_owned();
                            break (outcome, Some(crate::relay::client::Receipt::Refused(code)));
                        }
                    }
                }
            }
        };
        if let Some(receipt) = receipt {
            match self.relay_setup() {
                Some(setup) => {
                    let _ = tokio::time::timeout(
                        super::relay_wake::INLINE_BUDGET,
                        crate::relay::returns::settle(
                            &setup,
                            &state,
                            reference,
                            &receipt,
                            super::relay_wake::unix_now(),
                        ),
                    )
                    .await;
                }
                None => {
                    let _ = crate::relay::returns::forget(&state, reference);
                }
            }
        }
        outcome
    }

    /// Check a signature for the staged question, pasted or sent back by the
    /// signing page alike.
    async fn redeem_pasted(
        &self,
        ask: &OwnerSignedStep,
        answer: &OwnerAnswer<'_>,
    ) -> Result<alloy::primitives::Address, Refused> {
        // The reference alone never redeems.
        let (Some(reference), Some(raw)) = (answer.confirm, answer.signature) else {
            return Err(SIGNATURE_REQUIRED);
        };
        let named = self.named_safes(&ask.safes)?;
        let state = self.settings().state_dir();
        let binding = ask.binding(&named);
        let at = now();
        let staged = chat_confirm::check(&state, ask.step, reference, &binding, at)?;
        let message = ask.message(&named, &staged);
        let sig =
            crate::onboard::paste::parse_pasted_signature(raw).map_err(|_| SIGNATURE_UNREADABLE)?;
        let signer_address = match answer.signer_address.map(str::parse) {
            None => None,
            Some(Ok(a)) => Some(a),
            Some(Err(_)) => return Err(SIGNATURE_UNREADABLE),
        };
        let owners = self.owners_of(&named, ask.via_reference).await?;
        let ctx = self.pipeline();
        let mut signer = None;
        for (i, (n, owners)) in named.iter().zip(&owners).enumerate() {
            let reference = if ask.via_reference {
                Some(
                    crate::onboard::reference_rpc::reference_provider(&n.cfg.chain)
                        .await
                        .ok_or(OWNERS_UNREADABLE)?,
                )
            } else {
                None
            };
            let provider = match &reference {
                Some(p) => p,
                None => ctx
                    .providers
                    .get(&n.cfg.chain)
                    .map_err(|_| OWNERS_UNREADABLE)?,
            };
            let verified = crate::owner::verify_signature_bounded(
                provider,
                &n.cfg.chain,
                owners,
                &message,
                &sig.0,
                signer_address,
                "an owner approval",
            )
            .await
            .map_err(|e| match e {
                crate::Error::Rpc(_) => OWNERS_UNREADABLE,
                _ if i == 0 => SIGNATURE_INVALID,
                _ => ask.no_common_owner,
            })?;
            if signer.is_some_and(|s| s != verified) {
                return Err(ask.no_common_owner);
            }
            signer = Some(verified);
        }
        let signer = signer.ok_or(NO_SAFE)?;
        // no wallet Orbit keeps here, or has set up as an agent or
        // guardian role, counts, loaded or not; unreadable fails closed.
        if self.held_here()?.contains(signer) {
            return Err(AGENT_SIGNATURE);
        }
        chat_confirm::redeem(&state, ask.step, reference, &binding, at)?;
        Ok(signer)
    }

    /// `POST /api/breaker/{machine}/reset` from chat (class A).
    pub(crate) async fn reset_loss_breaker(
        &self,
        safe: &str,
        answer: OwnerAnswer<'_>,
    ) -> Result<CallToolResult, McpError> {
        let ctx = self.pipeline();
        let audit = |by: &str, outcome: AuditOutcome, code: Option<&str>| {
            ctx.audit.record(
                "loss_breaker_reset",
                safe,
                "n/a",
                outcome,
                &json!({"by": by, "surface": "mcp", "code": code}).to_string(),
                answer.confirm,
                None,
                None,
                code,
            );
        };
        if !self.settings().machines.contains_key(safe) {
            audit("agent", AuditOutcome::Refused, Some("unknown_safe"));
            return Err(McpError::invalid_params(
                "There is no Safe by that name here. Nothing was changed.",
                Some(json!({"code": "unknown_safe"})),
            ));
        }
        let storage = |e: crate::Error| {
            audit("agent", AuditOutcome::Errored, Some("breaker_unreadable"));
            McpError::internal_error(crate::redact::scrub(&e.to_string()), None)
        };
        // What a reset would clear, exactly: the open trip and the identity
        // of every hold. The signed message binds them, and the clear below
        // compares them again inside its one transaction.
        let facts = crate::pipeline::breaker::reset_facts(&ctx.indexer, safe).map_err(storage)?;
        if facts.is_empty() {
            audit("agent", AuditOutcome::Refused, Some("nothing_to_reset"));
            return Err(McpError::invalid_params(
                NOTHING_TO_CLEAR,
                Some(json!({"code": "nothing_to_reset"})),
            ));
        }
        let ask = breaker_reset_ask(safe, &facts);
        if answer.is_empty() {
            return match self.ask_owner_signature(&ask).await {
                Ok(asked) => {
                    audit(
                        "agent",
                        AuditOutcome::Refused,
                        Some("needs_owner_signature"),
                    );
                    Ok(asked)
                }
                Err(r) => {
                    audit("agent", AuditOutcome::Refused, Some(r.code));
                    Err(refusal(r))
                }
            };
        }
        if let Err(r) = self.redeem_owner_signature(&ask, &answer).await {
            audit("agent", AuditOutcome::Refused, Some(r.code));
            return Err(refusal(r));
        }
        // Compare-and-clear: exactly the signed trip and holds, or nothing.
        let cleared =
            crate::pipeline::breaker::owner_reset_exact(&ctx.indexer, safe, &facts, now())
                .map_err(|e| {
                    audit(
                        "owner_signature",
                        AuditOutcome::Errored,
                        Some("reset_failed"),
                    );
                    McpError::internal_error(crate::redact::scrub(&e.to_string()), None)
                })?;
        if !cleared {
            audit(
                "owner_signature",
                AuditOutcome::Refused,
                Some("confirmation_changed"),
            );
            return Err(refusal(chat_confirm::CHANGED));
        }
        audit("owner_signature", AuditOutcome::PolicyEvaluated, None);
        Ok(CallToolResult::success(vec![Content::text(
            json!({
                "status": "reset",
                "safe": safe,
                "owner_sentence": "The loss breaker is cleared. Orbit may trade on this Safe again, within the limits you set.",
            })
            .to_string(),
        )]))
    }

    /// `POST /api/proposals/{id}/reject` from chat (class B: declining frees
    /// nothing, the active rules stay).
    pub(crate) async fn decline_mandate_proposal(
        &self,
        id: &str,
    ) -> Result<CallToolResult, McpError> {
        let ctx = self.pipeline();
        let _guard = ctx.send_lock.lock().await;
        let audit = |outcome: AuditOutcome, code: Option<&str>| {
            ctx.audit.record(
                "mandate_proposal_decline",
                "",
                "n/a",
                outcome,
                &json!({"by": "agent_on_owner_word", "surface": "mcp", "proposal_id": id, "code": code})
                    .to_string(),
                None,
                None,
                None,
                code,
            );
        };
        let status = ctx
            .indexer
            .lock()
            .unwrap()
            .reject_proposal(id, now())
            .map_err(|e| {
                audit(AuditOutcome::Errored, Some("proposal_unreadable"));
                McpError::internal_error(crate::redact::scrub(&e.to_string()), None)
            })?;
        match status.as_deref() {
            Some("rejected") => {
                audit(AuditOutcome::PolicyEvaluated, None);
                Ok(CallToolResult::success(vec![Content::text(
                    json!({
                        "declined": true,
                        "proposal_id": id,
                        "owner_sentence": "Declined. Nothing was signed, and the rules Orbit follows stay as they are.",
                    })
                    .to_string(),
                )]))
            }
            other => {
                audit(AuditOutcome::Refused, Some("proposal_not_pending"));
                Err(McpError::invalid_params(
                    "This proposal is no longer waiting for an answer, so nothing was changed.",
                    Some(
                        json!({"code": "proposal_not_pending", "outcome": other.unwrap_or("unknown")}),
                    ),
                ))
            }
        }
    }
}

impl Service {
    /// Run a class-A step's two calls: `Some(answer)` to return as is (the
    /// signing link), `None` once the owner's signature checked out, so the
    /// caller goes ahead. Every attempt is audited under `tool`.
    pub(crate) async fn owner_signed_gate(
        &self,
        tool: &str,
        ask: &OwnerSignedStep,
        answer: &OwnerAnswer<'_>,
    ) -> Result<Option<CallToolResult>, McpError> {
        Ok(self.owner_signed_gate_by(tool, ask, answer).await?.err())
    }

    /// [`Self::owner_signed_gate`], returning the verified owner on success
    /// (`Ok(Ok(owner))`) for callers that record who signed.
    pub(crate) async fn owner_signed_gate_by(
        &self,
        tool: &str,
        ask: &OwnerSignedStep,
        answer: &OwnerAnswer<'_>,
    ) -> Result<Result<alloy::primitives::Address, CallToolResult>, McpError> {
        let ctx = self.pipeline();
        let audit = |by: &str, outcome: AuditOutcome, code: Option<&str>| {
            ctx.audit.record(
                tool,
                &ask.safes.join(","),
                "n/a",
                outcome,
                &json!({"by": by, "surface": "mcp", "step": ask.step.name(), "code": code})
                    .to_string(),
                answer.confirm,
                None,
                None,
                code,
            );
        };
        if answer.is_empty() {
            return match self.ask_owner_signature(ask).await {
                Ok(asked) => {
                    audit(
                        "agent",
                        AuditOutcome::Refused,
                        Some("needs_owner_signature"),
                    );
                    Ok(Err(asked))
                }
                Err(r) => {
                    audit("agent", AuditOutcome::Refused, Some(r.code));
                    Err(refusal(r))
                }
            };
        }
        match self.redeem_owner_signature(ask, answer).await {
            Ok(owner) => {
                audit("owner_signature", AuditOutcome::PolicyEvaluated, None);
                Ok(Ok(owner))
            }
            Err(r) => {
                audit("agent", AuditOutcome::Refused, Some(r.code));
                Err(refusal(r))
            }
        }
    }

    /// `record_rpc_profile` on a network with a configured Safe: any change to
    /// its ordered `[rpc_urls]` list, an appended fallback included, needs the
    /// signature of one wallet that controls every Safe on the network, bound to
    /// digests of the list before and after.
    pub(crate) async fn rpc_change_owner_gate(
        &self,
        settings: &crate::settings::Settings,
        chain: &str,
        urls: &[String],
        args: &super::RecordRpcProfileArgs,
    ) -> Result<Option<CallToolResult>, McpError> {
        let safes = safes_on_chain(settings, chain);
        if safes.is_empty() {
            return Ok(None);
        }
        let before: Vec<String> = settings
            .rpc_urls
            .get(chain)
            .map(|v| v.list())
            .unwrap_or_default();
        // F3: connections no owner signature showed yet need the owner even when recorded
        // unchanged; that is how the owner approves them from chat.
        if !connection_change_needs_owner(&before, urls)
            && !crate::connections_approved::awaiting_owner(settings, chain)
        {
            return Ok(None);
        }
        #[cfg(test)]
        if crate::onboard::reference_rpc::adoption_check_skipped() {
            return Ok(None);
        }
        let baseline = crate::connections_approved::owner_baseline(settings, chain, &before);
        let ask = connection_change_ask(chain, safes, &before, urls, &baseline);
        let answer = OwnerAnswer {
            confirm: args.confirm.as_deref(),
            signature: args.signature.as_deref(),
            signer_address: args.signer_address.as_deref(),
        };
        self.owner_signed_gate("connection_change", &ask, &answer)
            .await
    }

    /// `apply_watchdog_settings` from chat. Tightening runs; a loosening needs
    /// the signature of one wallet that controls every Safe the watchdog
    /// covers, bound to the saved revision and the new settings.
    pub(crate) async fn watchdog_owner_gate(
        &self,
        edit: &crate::watchdog_settings::Edit,
    ) -> Result<Option<CallToolResult>, McpError> {
        let settings = self.settings();
        let Some((before, covered, revision)) =
            crate::watchdog_settings::current_with_revision(&settings)
                .map_err(|e| McpError::invalid_params(crate::redact::scrub(&e), None))?
        else {
            return Ok(None);
        };
        // The "not a loosening" decision holds only for these exact settings; `apply` refuses any
        // other revision, so binding it here leaves no gap between the check and the write.
        if edit.revision != revision {
            return Err(McpError::invalid_params(
                crate::tools::guardian_location::refused::CHANGED.message,
                None,
            ));
        }
        let loosened = crate::watchdog_settings::loosenings(&before, &edit.settings);
        if loosened.is_empty() {
            return Ok(None);
        }
        let ask = watchdog_loosening_ask(&settings, &before, covered, edit, loosened);
        let answer = OwnerAnswer {
            confirm: edit.confirm.as_deref(),
            signature: edit.signature.as_deref(),
            signer_address: edit.signer_address.as_deref(),
        };
        self.owner_signed_gate("watchdog_loosening", &ask, &answer)
            .await
    }
}

/// On a network with a configured Safe, any change to its connection list
/// needs the owner, an appended fallback included: a fallback can still answer
/// hedged or first reads. Only an unchanged list does not.
pub(crate) fn connection_change_needs_owner(before: &[String], after: &[String]) -> bool {
    before != after
}

/// A connection list as the owner reads it: each entry's place (primary or fallback), its host
/// alone (`/…` marking a port, path, query or fragment left out, user info dropped), and whether
/// it is new or unchanged against `before` (the approved list), so a substituted entry reads
/// "new" even where its host is hidden. A private host reads as
/// [`crate::connections_shown::hidden_address`]; plain http or ws to another computer says "not
/// encrypted". No scheme, so an entry can never equal (or quote) a configured address: the owner
/// page never has a reason to touch the text.
pub(crate) fn readable_connections(list: &[String], before: &[String]) -> Vec<String> {
    list.iter()
        .enumerate()
        .map(|(i, u)| {
            let place = if i == 0 {
                "primary".to_string()
            } else {
                format!("fallback {i}")
            };
            let status = if before.contains(u) {
                "unchanged"
            } else {
                "new"
            };
            let (shown, plain) = masked_origin(u);
            let notes = if plain {
                format!("{status}, not encrypted")
            } else {
                status.to_string()
            };
            format!("{place} {shown} ({notes})")
        })
        .collect()
}

/// The entry's shown form, and whether it is plain http or ws to another computer.
fn masked_origin(raw: &str) -> (String, bool) {
    const UNREADABLE: &str = "an address Orbit could not read";
    let Ok(u) = url::Url::parse(raw) else {
        return (UNREADABLE.into(), false);
    };
    let (Some(host), Some(host_str)) = (u.host(), u.host_str()) else {
        return (UNREADABLE.into(), false);
    };
    let plain = crate::connections_shown::not_encrypted(&u);
    // A host that can be the key, or names a private node, never shows: only its provider.
    if !crate::redact::host_shown_alone(host_str) {
        return (crate::connections_shown::hidden_address(&host), plain);
    }
    // Only the host; a port, path, query or fragment is masked, user info
    // dropped.
    let rest = if u.port().is_some()
        || !u.path().trim_matches('/').is_empty()
        || u.query().is_some()
        || u.fragment().is_some()
    {
        "/…"
    } else {
        ""
    };
    (format!("{host_str}{rest}"), plain)
}

fn list_digest(list: &[String]) -> String {
    let canonical = serde_jcs::to_vec(list).unwrap_or_default();
    format!(
        "{:x}",
        alloy::primitives::keccak256([b"orbit-connections/1\n".as_slice(), &canonical].concat())
    )
}

fn now() -> i64 {
    chrono::Utc::now().timestamp()
}

/// The loss-breaker reset of one Safe: exactly the open trip and holds in `facts`.
pub(crate) fn breaker_reset_ask(
    safe: &str,
    facts: &crate::pipeline::breaker::ResetFacts,
) -> OwnerSignedStep {
    OwnerSignedStep {
        step: Step::LossBreakerReset,
        safes: vec![safe.to_string()],
        facts: facts.signed(),
        sentence: format!(
            "Orbit stopped trading on your Safe \"{safe}\" after losses, or after actions it couldn't check for losses. Signing this clears that stop, so Orbit may trade there again within the limits you set."
        ),
        call_again: "set_execution_paused with the same reset_loss_breaker",
        no_common_owner: NOT_ITS_OWNER,
        via_reference: false,
    }
}

/// A change to the connection list of `chain`, signed by one wallet controlling every Safe in `safes`.
/// `before` is the list in effect (bound by digest); `baseline` the one the owner approved
/// ([`crate::connections_approved::owner_baseline`]), which each entry is marked new or unchanged
/// against.
pub(crate) fn connection_change_ask(
    chain: &str,
    safes: Vec<String>,
    before: &[String],
    after: &[String],
    baseline: &[String],
) -> OwnerSignedStep {
    // Each entry's place and host; port, path, query and anything after
    // them (where API keys live) masked. The digests still bind the exact lists.
    let readable = readable_connections(after, baseline);
    OwnerSignedStep {
        step: Step::ConnectionChange,
        safes,
        facts: json!({
            "chain": chain,
            "before": list_digest(before),
            "after": list_digest(after),
            "new_list": readable,
        }),
        sentence: format!(
            "Orbit will change the network connections it uses for your Safe on {}. The new list: {}. Signing this lets it go ahead.",
            crate::kit_chain::display_name(chain),
            readable.join("; ")
        ),
        call_again: "record_rpc_profile with the same request",
        no_common_owner: NO_COMMON_OWNER,
        via_reference: true,
    }
}

/// The configured Safes on `chain` (by chain id), sorted by name.
pub(crate) fn safes_on_chain(settings: &crate::settings::Settings, chain: &str) -> Vec<String> {
    let chain_id = crate::chain::chain_id_for(chain);
    configured_safes(settings)
        .into_iter()
        .filter(|n| {
            settings
                .machines
                .get(n)
                .is_some_and(|c| crate::chain::chain_id_for(&c.chain) == chain_id)
        })
        .collect()
}

/// A watchdog change that protects less, signed by one wallet controlling every Safe it covers.
pub(crate) fn watchdog_loosening_ask(
    settings: &crate::settings::Settings,
    before: &crate::watchdog_settings::LocalSettings,
    covered: Vec<String>,
    edit: &crate::watchdog_settings::Edit,
    loosened: Vec<&'static str>,
) -> OwnerSignedStep {
    let mut safes: Vec<String> = covered
        .into_iter()
        .filter(|n| configured_safes(settings).contains(n))
        .collect();
    if safes.is_empty() {
        safes.push(edit.identity.safe.clone());
    }
    OwnerSignedStep {
        step: Step::WatchdogLoosening,
        safes,
        facts: json!({
            "revision": edit.revision,
            "settings": edit.settings,
            "loosens": loosened,
        }),
        // The new and old figure of each change, so the owner signs the numbers themselves.
        sentence: format!(
            "Orbit's watchdog will protect less: {}. Signing this lets it go ahead.",
            crate::watchdog_settings::loosenings_with_figures(before, &edit.settings).join(", ")
        ),
        call_again: "apply_watchdog_settings with the same edit",
        no_common_owner: NO_COMMON_OWNER,
        via_reference: false,
    }
}

/// Clearing one failed attempt from the owner's Activity: the owner signs exactly this attempt.
pub(crate) fn clear_failed_operation_ask(
    settings: &crate::settings::Settings,
    row: &crate::indexer::store::OperationRow,
) -> OwnerSignedStep {
    let configured = settings.machines.contains_key(&row.machine);
    // Review R4: the reason can carry an RPC or revert message; it reaches the signed text only
    // through the shared check (`owner_text`).
    let what = row
        .reason
        .as_deref()
        .and_then(|r| crate::owner_text::shown_text(r, 120))
        .unwrap_or("it didn't go through")
        .to_string();
    let when = chrono::DateTime::from_timestamp(row.updated_unix, 0)
        .map(|d| d.format("%Y-%m-%d %H:%M UTC").to_string())
        .unwrap_or_default();
    OwnerSignedStep {
        step: Step::ClearFailedOperation,
        safes: if configured {
            vec![row.machine.clone()]
        } else {
            configured_safes(settings)
        },
        facts: json!({
            "operation_id": row.id,
            "status": row.status,
            "kind": row.kind,
            "updated_unix": row.updated_unix,
            "what_failed": what,
        }),
        sentence: format!(
            "Clear this attempt from your Activity: {} ({}), {when}: {what}. It stays in your history as cleared by you.",
            row.kind, row.status
        ),
        call_again: "clear_failed_operation with the same operation_id",
        no_common_owner: NO_COMMON_OWNER,
        via_reference: false,
    }
}

/// Setting aside exactly the agent wallets saved here, signed by one wallet controlling every Safe.
/// The agent wallets saved here, as the set-aside question names them (`role:address`).
pub(crate) fn set_aside_wallet_list(state_dir: &std::path::Path) -> Vec<String> {
    ["operator", "guardian"]
        .iter()
        .filter_map(|role| {
            crate::settings::keystore_recorded_address(
                &state_dir.join("keystore").join(format!("{role}.json")),
            )
            .map(|a| format!("{role}:{}", a.to_checksum(None)))
        })
        .collect()
}

pub(crate) fn set_aside_wallets_ask(settings: &crate::settings::Settings) -> OwnerSignedStep {
    let wallets = set_aside_wallet_list(&settings.state_dir());
    OwnerSignedStep {
        step: Step::SetAsideWallets,
        safes: configured_safes(settings),
        facts: json!({"wallets": wallets}),
        sentence: "Orbit will set aside the agent wallets saved on this computer that it cannot unlock and that were never used, so setup can start fresh.".into(),
        call_again: "owner_signed_step with step set_aside_wallets",
        no_common_owner: NO_COMMON_OWNER,
        via_reference: false,
    }
}

/// `owner_signed_step`: the owner-page steps that need a Safe owner's
/// signature, from chat.
#[derive(Debug, serde::Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct OwnerSignedStepArgs {
    /// confirm_safe_wallets | end_global_limits | set_aside_wallets |
    /// approve_review.
    pub step: String,
    /// confirm_safe_wallets: the configured Safe whose wallets changed.
    #[serde(default)]
    pub safe: Option<String>,
    /// approve_review: the pending review id (pc_…).
    #[serde(default)]
    pub pending_id: Option<String>,
    /// set_aside_wallets and approve_review: the `confirm` reference from the
    /// answer that gave the signing link.
    #[serde(default)]
    pub confirm: Option<String>,
    /// The signature the owner pasted back from the signing link.
    #[serde(default)]
    pub signature: Option<String>,
    /// Only for a contract-wallet owner (EIP-1271): its address.
    #[serde(default)]
    pub signer_address: Option<String>,
}

fn answer_json(v: Value) -> Result<CallToolResult, McpError> {
    Ok(CallToolResult::success(vec![Content::text(v.to_string())]))
}

/// A signature request whose message the step builds itself (the wallets
/// record, the rollback domain): the same signing link and paste rule.
fn with_signing_link(mut v: Value, message: &str, call_again: &str) -> Value {
    let link = crate::signing_page::message_link(message);
    v["status"] = json!("needs_owner_signature");
    v["changed"] = json!(false);
    v["message_to_sign"] = json!(message);
    v["signing_link"] = json!(link);
    v["tell_the_user"] = json!(crate::signing_page::tell_the_user("approve this", &link));
    v["paste_rule"] = json!(crate::signing_page::PASTE_RULE);
    v["next"] = json!(format!(
        "Relay tell_the_user with signing_link complete, then wait. Only when the owner pastes a signature back, call {call_again} with signature set to what they pasted (signer_address only for a contract wallet). If they say no, do nothing: nothing was changed."
    ));
    v
}

/// FF2: the Safe's display name, from chat (class B).
#[derive(Debug, serde::Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SetSafeNameArgs {
    /// The Safe, as named in Orbit.
    pub safe: String,
    /// The name the owner chose (at most 64 characters; empty clears it).
    pub display_name: String,
}

/// FF2: clear one failed attempt from the owner's Activity, from chat
/// (class B).
#[derive(Debug, serde::Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ClearFailedOperationArgs {
    /// The operation's id, as list_incomplete_operations names it.
    pub operation_id: String,
    /// The `confirm` reference from the answer that gave the signing link.
    #[serde(default)]
    pub confirm: Option<String>,
    /// The signature the owner pasted back from the signing link.
    #[serde(default)]
    pub signature: Option<String>,
    /// Only for a contract-wallet owner (EIP-1271): its address.
    #[serde(default)]
    pub signer_address: Option<String>,
}

#[rmcp::tool_router(router = owner_chat_tool_router, vis = "pub(crate)")]
impl Service {
    #[rmcp::tool(
        description = "OWNER STEP FROM CHAT (plain, on the owner's word). Give the Safe named by `safe` the display name the owner chose (`display_name`, at most 64 characters; empty clears it). Only how Orbit names it on the page and in chat changes; nothing on chain."
    )]
    pub(crate) async fn set_safe_name(
        &self,
        rmcp::handler::server::wrapper::Parameters(args): rmcp::handler::server::wrapper::Parameters<SetSafeNameArgs>,
    ) -> Result<CallToolResult, McpError> {
        let settings = self.settings();
        let cfg = settings
            .machines
            .get(&args.safe)
            .filter(|c| !c.safe.is_zero())
            .ok_or_else(|| refusal(NO_SAFE))?;
        let label = crate::safe_labels::set(&settings.state_dir(), cfg, &args.display_name)
            .map_err(|e| McpError::invalid_params(crate::redact::scrub(&e), None))?;
        self.pipeline().audit.record(
            "set_safe_name",
            &args.safe,
            "n/a",
            AuditOutcome::PolicyEvaluated,
            &json!({"by": "agent_on_owner_word", "surface": "mcp"}).to_string(),
            None,
            None,
            None,
            None,
        );
        answer_json(json!({"safe": args.safe, "display_name": label}))
    }

    #[rmcp::tool(
        description = "OWNER STEP FROM CHAT, signed by a Safe owner's own wallet (never the agent's). Clear one failed attempt (`operation_id`) from the owner's Activity, as the page's Clear does: only an attempt that can no longer run (refused, failed to simulate, never sent, reverted, expired). The first call changes nothing and answers status needs_owner_signature with signing_link and a one-time `confirm` reference; the message names the attempt, its status, kind, time and what failed. Paste signing_link in chat complete; only when the owner pastes a `signature` back, call again with the same operation_id plus confirm and signature. The attempt stays in Activity as cleared by the owner; anything still in flight or needing a check is refused."
    )]
    pub(crate) async fn clear_failed_operation(
        &self,
        rmcp::handler::server::wrapper::Parameters(args): rmcp::handler::server::wrapper::Parameters<ClearFailedOperationArgs>,
    ) -> Result<CallToolResult, McpError> {
        let ctx = self.pipeline();
        let not_clearable = || {
            McpError::invalid_params(
                "This can't be cleared: it may still be running, need a check, or it's already done. Nothing was changed.",
                Some(json!({"code": "not_clearable"})),
            )
        };
        let row = ctx
            .indexer
            .lock()
            .map_err(|_| McpError::internal_error("store lock", None))?
            .get_operation(&args.operation_id)
            .map_err(|e| McpError::internal_error(crate::redact::scrub(&e.to_string()), None))?
            .filter(|r| crate::reliability::settle::is_settleable(&r.status))
            .ok_or_else(not_clearable)?;
        // Class A: clearing hides a refusal from Activity and can free a plan
        // quote, so the owner signs exactly this attempt.
        let ask = clear_failed_operation_ask(&self.settings(), &row);
        let answer = OwnerAnswer {
            confirm: args.confirm.as_deref(),
            signature: args.signature.as_deref(),
            signer_address: args.signer_address.as_deref(),
        };
        if let Some(asked) = self
            .owner_signed_gate("clear_failed_operation", &ask, &answer)
            .await?
        {
            return Ok(asked);
        }
        let cleared = {
            let store = ctx
                .indexer
                .lock()
                .map_err(|_| McpError::internal_error("store lock", None))?;
            crate::reliability::settle::settle_one_if(&store, &row, chrono::Utc::now().timestamp())
                .map_err(|e| McpError::internal_error(crate::redact::scrub(&e.to_string()), None))?
        };
        if !cleared {
            return Err(not_clearable());
        }
        ctx.audit.record(
            "clear_failed_operation",
            &row.machine,
            "n/a",
            AuditOutcome::PolicyEvaluated,
            &json!({"operation_cleared": row.id, "by": "owner_signature", "surface": "mcp"})
                .to_string(),
            None,
            None,
            None,
            None,
        );
        answer_json(json!({"cleared": true, "operation_id": row.id}))
    }

    #[rmcp::tool(
        description = "OWNER STEP FROM CHAT, signed by a Safe owner's own wallet (never the agent's). step: confirm_safe_wallets (safe: record the wallets that now control that Safe, after the owner changed them in the Safe app), end_global_limits (remove the global limits and return each Safe to its own), set_aside_wallets (set aside agent wallets saved here that Orbit cannot unlock and that were never used, so setup starts fresh), approve_review (pending_id: approve one pending review item; the owner's yes relayed in chat never approves it on its own). The first call changes nothing and answers status needs_owner_signature with signing_link (and for set_aside_wallets and approve_review a one-time confirm reference). Paste signing_link in chat complete; only when the owner pastes a signature back, call again with the same step and arguments plus signature (and confirm when one was given). A reply in chat alone never runs it."
    )]
    pub(crate) async fn owner_signed_step(
        &self,
        rmcp::handler::server::wrapper::Parameters(args): rmcp::handler::server::wrapper::Parameters<OwnerSignedStepArgs>,
    ) -> Result<CallToolResult, McpError> {
        match args.step.as_str() {
            "confirm_safe_wallets" => self.confirm_safe_wallets_from_chat(&args).await,
            "end_global_limits" => self.end_global_limits_from_chat(&args).await,
            "set_aside_wallets" => self.set_aside_wallets_from_chat(&args).await,
            "approve_review" => self.approve_review_from_chat(&args).await,
            _ => Err(McpError::invalid_params(
                "step must be one of confirm_safe_wallets, end_global_limits, set_aside_wallets, approve_review.",
                Some(json!({"code": "unknown_step"})),
            )),
        }
    }
}

impl Service {
    fn chat_answer<'a>(args: &'a OwnerSignedStepArgs) -> OwnerAnswer<'a> {
        OwnerAnswer {
            confirm: args.confirm.as_deref(),
            signature: args.signature.as_deref(),
            signer_address: args.signer_address.as_deref(),
        }
    }

    /// `POST /api/settings/safe/{machine}/wallets/confirm` from chat: the
    /// same `confirm_from_owner_page` (its own signed wallets-record message,
    /// checked against the record or Orbit's reference connections), with
    /// the wallets read from the reference connections.
    async fn confirm_safe_wallets_from_chat(
        &self,
        args: &OwnerSignedStepArgs,
    ) -> Result<CallToolResult, McpError> {
        use crate::owner::owner_pin_gate::{
            ConfirmOutcome, ConfirmRequest, confirm_from_owner_page,
        };
        let safe = args.safe.as_deref().ok_or_else(|| {
            McpError::invalid_params(
                "Name the Safe whose wallets changed with safe.",
                Some(json!({"code": "safe_required"})),
            )
        })?;
        let cfg = self
            .settings()
            .machines
            .get(safe)
            .filter(|c| !c.safe.is_zero())
            .cloned()
            .ok_or_else(|| refusal(NO_SAFE))?;
        let (owners, threshold) =
            match crate::onboard::reference_rpc::agreed_owner_set(&cfg.chain, cfg.safe, 2).await {
                Ok(set) => set,
                Err(_) => crate::onboard::reference_rpc::agreed_owner_set(&cfg.chain, cfg.safe, 1)
                    .await
                    .map_err(|_| refusal(OWNERS_UNREADABLE))?,
            };
        let signer_address = match args.signer_address.as_deref().map(str::parse) {
            None => None,
            Some(Ok(a)) => Some(a),
            Some(Err(_)) => return Err(refusal(SIGNATURE_UNREADABLE)),
        };
        let request = ConfirmRequest {
            owners,
            threshold,
            signature: args.signature.clone(),
            signer_address,
            // The agent's own wallets never confirm wallets; unreadable fails
            // closed.
            refused_signers: Some(self.held_here().map_err(refusal)?),
        };
        let ctx = self.pipeline();
        let by = if args.signature.is_some() {
            "owner_signature"
        } else {
            "agent"
        };
        let audit = |outcome: AuditOutcome, code: Option<&str>| {
            ctx.audit.record(
                "safe_wallets_confirm",
                safe,
                "n/a",
                outcome,
                &json!({"by": by, "surface": "mcp", "code": code}).to_string(),
                None,
                None,
                None,
                code,
            );
        };
        match confirm_from_owner_page(&ctx, safe, &request).await {
            ConfirmOutcome::Done(v) => {
                audit(AuditOutcome::PolicyEvaluated, None);
                answer_json(v)
            }
            ConfirmOutcome::SignatureRequired(v) => {
                audit(AuditOutcome::Refused, Some("needs_owner_signature"));
                let message = v["message_to_sign"].as_str().unwrap_or_default().to_owned();
                answer_json(with_signing_link(
                    v,
                    &message,
                    "owner_signed_step with step confirm_safe_wallets and the same safe",
                ))
            }
            ConfirmOutcome::Refused(e) => {
                audit(AuditOutcome::Refused, Some("wallets_not_confirmed"));
                Err(McpError::invalid_params(
                    crate::redact::scrub(&e),
                    Some(json!({"code": "wallets_not_confirmed"})),
                ))
            }
        }
    }

    /// `POST /api/global-mandate/deactivate` from chat: the route's own
    /// core, so the same signature over the rollback domain is required and
    /// checked the same way (an owner of every governed Safe).
    async fn end_global_limits_from_chat(
        &self,
        args: &OwnerSignedStepArgs,
    ) -> Result<CallToolResult, McpError> {
        let ctx = self.pipeline();
        let response = crate::owner::global_mandate_deactivate_core(
            ctx,
            crate::owner::ActivationBody {
                signature: args.signature.clone(),
                signer_address: args.signer_address.clone(),
            },
        )
        .await;
        let ok = response.status().is_success();
        let bytes = axum::body::to_bytes(response.into_body(), 1 << 20)
            .await
            .map_err(|_| McpError::internal_error("The rollback answer could not be read", None))?;
        let v: Value = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
        if ok {
            return answer_json(v);
        }
        if v["error"] == "owner_signature_required"
            && let Some(message) = v["message_to_sign"].as_str().map(str::to_owned)
        {
            return answer_json(with_signing_link(
                json!({"owner_sentence": "Ending the global limits removes every limit across all your Safes and returns each Safe to its own limits. Signing this lets it go ahead."}),
                &message,
                "owner_signed_step with step end_global_limits",
            ));
        }
        Err(McpError::invalid_params(
            v["explanation"]
                .as_str()
                .or(v["error"].as_str())
                .map(crate::redact::scrub)
                .unwrap_or_else(|| "The global limits were not ended.".into()),
            Some(json!({"code": v["error"]})),
        ))
    }

    /// `POST /api/onboarding/set-aside-wallets` from chat (class A): one
    /// wallet that controls every configured Safe signs for exactly the
    /// agent wallets saved here.
    async fn set_aside_wallets_from_chat(
        &self,
        args: &OwnerSignedStepArgs,
    ) -> Result<CallToolResult, McpError> {
        let ask = set_aside_wallets_ask(&self.settings());
        if let Some(asked) = self
            .owner_signed_gate("set_aside_unused_wallets", &ask, &Self::chat_answer(args))
            .await?
        {
            return Ok(asked);
        }
        match self
            .set_aside_unused_wallets_as_signed(Some(&ask.facts))
            .await
        {
            Ok(v) => answer_json(v),
            Err(r) => Err(McpError::invalid_params(
                r.message,
                Some(json!({"code": r.code, "folder": r.folder})),
            )),
        }
    }

    /// `POST /api/confirmations/{id}/approve` from chat for a review above
    /// the signed limits (class A): an owner of that Safe signs for exactly
    /// this review (its id and the digest of its stored call).
    /// A review waiting for an answer, with the context it runs in: the
    /// live store first, then the practice ledger when one exists (a
    /// practice-target action queues its review there).
    fn pending_review(
        &self,
        id: &str,
    ) -> Result<
        (
            crate::pipeline::PipelineCtx,
            crate::indexer::PendingConfirmation,
        ),
        McpError,
    > {
        let find = |ctx: &crate::pipeline::PipelineCtx| {
            ctx.indexer
                .lock()
                .map_err(|_| McpError::internal_error("store lock", None))?
                .get_pending(id)
                .map(|p| p.filter(|p| p.status == "pending"))
                .map_err(|e| McpError::internal_error(crate::redact::scrub(&e.to_string()), None))
        };
        let live = self.pipeline();
        if let Some(p) = find(&live)? {
            return Ok((live, p));
        }
        let practice_exists =
            crate::indexer::separate_rehearsal_db_path(&live.settings.mcp.position_index_db)
                .is_ok_and(|p| p.exists())
                || live.rehearsal.opened().is_some();
        if practice_exists
            && let Ok(practice) = live.for_run(crate::writes::RunOn::Fork)
            && let Some(p) = find(&practice)?
        {
            return Ok((practice, p));
        }
        Err(McpError::invalid_params(
            "This review is no longer waiting for an answer, so nothing was changed.",
            Some(json!({"code": "review_not_pending"})),
        ))
    }

    /// DIA-3422: the owner's signature over one review, asked from chat. The owner reads the action
    /// itself, decoded on the server from the stored call (protocol, action, token and amount, where
    /// it goes, the limit it is above and by how much); the digest still binds it exactly.
    /// Completeness rule: every field shown, or no signature offered.
    pub(crate) fn chat_review_ask(
        ctx: &crate::pipeline::PipelineCtx,
        pending: &crate::indexer::PendingConfirmation,
    ) -> Result<OwnerSignedStep, McpError> {
        let chain = ctx
            .settings
            .machines
            .get(&pending.machine)
            .map(|m| m.chain.clone())
            .unwrap_or_default();
        let terms = crate::owner::needs_you::review_terms(
            pending,
            &chain,
            &crate::owner::needs_you::CtxLookup(ctx),
        )
        .map_err(|why| {
            McpError::invalid_params(why, Some(json!({"code": "action_not_fully_shown"})))
        })?;
        Ok(page::review_approval_ask(
            pending,
            terms,
            "owner_signed_step with step approve_review and the same pending_id",
        ))
    }

    async fn approve_review_from_chat(
        &self,
        args: &OwnerSignedStepArgs,
    ) -> Result<CallToolResult, McpError> {
        let id = args.pending_id.as_deref().ok_or_else(|| {
            McpError::invalid_params(
                "Name the review with pending_id.",
                Some(json!({"code": "pending_id_required"})),
            )
        })?;
        // The review lives where it was queued: the live store, or (for a
        // practice-target action) the practice ledger. It is approved and
        // run there, under that target's own store and rules.
        let (ctx, pending) = self.pending_review(id)?;
        let ask = Self::chat_review_ask(&ctx, &pending)?;
        let call_digest = crate::pipeline::agent_approval::call_digest(&pending.call_spec_json);
        if let Some(asked) = self
            .owner_signed_gate("review_outcome", &ask, &Self::chat_answer(args))
            .await?
        {
            return Ok(asked);
        }
        let resolution = crate::pipeline::ReviewResolution {
            source: "owner_signature".into(),
            outcome: "approved".into(),
            user_message_quote: None,
            channel: Some("chat, owner wallet signature".into()),
            timestamp: Some(chrono::Utc::now().to_rfc3339()),
            signed_call_digest: Some(call_digest),
        };
        let result = crate::pipeline::run_confirmed(&ctx, id, &resolution)
            .await
            .map_err(|e| McpError::invalid_params(crate::redact::scrub(&e.to_string()), None))?;
        answer_json(json!({"approved": true, "result": result}))
    }
}

#[cfg(test)]
#[path = "new_wallet_browser_tests.rs"]
mod new_wallet_browser_tests;
