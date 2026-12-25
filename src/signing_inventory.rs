//! Inventory of every source file that can sign with an operator key.
//!
//! The scan is keyed on capabilities rather than call syntax: attaching a
//! wallet (`.wallet(`), raw or typed-data signing (`sign_hash`,
//! `sign_typed_data`, `sign_dynamic_typed_data`, `sign_message`, including
//! `_sync` variants), EIP-191 `personal_sign`, and a type that signs in a
//! wallet's place (an `impl` of `TxSigner`). Comments are stripped per line
//! before matching.
//!
//! A new entry is a decision, not necessarily a defect: it must say which key
//! signs and why it is allowed to.
//!
//! The predicate reads whole files, so `#[cfg(test)]` fixtures that sign with
//! anvil keys are listed and labelled fixture-signing. A file listed for
//! fixture-signing will not fail this test if it gains a production signing
//! path; the list enumerates files rather than counting them so a missing
//! file is visible.

#[test]
fn only_the_sanctioned_paths_can_sign() {
    let manifest_dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let mut found: Vec<String> = Vec::new();
    // The property is repo-wide: chain code in makinax carries the same
    // operator-key boundary, so it is walked (and prefixed) the same way.
    for (root, prefix) in [
        (manifest_dir.join("src"), ""),
        // makinax sources are read from cargo's checkout of the pinned rev.
        (crate::dep_sources::makinax_src(), "makinax/"),
        (crate::dep_sources::server_src(), "makinax-mcp/"),
    ] {
        let mut stack = vec![root.clone()];
        while let Some(dir) = stack.pop() {
            for entry in std::fs::read_dir(&dir).expect("readable src dir") {
                let path = entry.expect("dir entry").path();
                if path.is_dir() {
                    stack.push(path);
                } else if path.extension().is_some_and(|e| e == "rs")
                    && std::fs::read_to_string(&path)
                        .expect("readable source")
                        .lines()
                        .map(|l| l.split("//").next().unwrap_or(""))
                        .any(|code| {
                            code.contains(".wallet(")
                                || code.contains("sign_hash")
                                || code.contains("sign_typed_data")
                                || code.contains("sign_dynamic_typed_data")
                                || code.contains("sign_message")
                                // Constructing makinax's hooked Executor is a way to broadcast, so
                                // its caller is a signing path.
                                || code.contains("Executor::new(")
                                // A type that stands in for the wallet handles every signature.
                                || code.contains("TxSigner<")
                        })
                {
                    found.push(format!(
                        "{prefix}{}",
                        path.strip_prefix(&root)
                            .expect("under root")
                            .to_string_lossy()
                            .replace('\\', "/")
                    ));
                }
            }
        }
    }
    found.sort();
    assert_eq!(
        found,
        vec![
            // The guardian key, in its own process: pause() on a trip. A
            // different key with a different mandate — it cannot move funds.
            "bin/watchdog.rs".to_string(),
            // The operator key, `bridges/cctp_submit`: receiveMessage ONLY, to
            // Circle's code-verified transmitter. The only sanctioned claim
            // path. Not the inventory — this file is.
            "bridges/cctp_submit.rs".to_string(),
            // The operator key, `orbit-mcp quick-setup`: deploys the Safe and the
            // module while the operator is the Safe's sole owner. It controls only
            // the empty Safe it just created, and the run ends by handing that Safe
            // to the user's signers. It takes the same single-instance lock as every
            // other signing one-shot.
            "cli.rs".to_string(),
            // The operator key, `curator_mint::signed_body`: an EIP-191
            // `personal_sign` over "dialectic-register/1\n" + JCS({safe, chain_id,
            // issued_at}). It proves to the curator that the request comes from this
            // Safe's Orbit agent, so a key cannot be minted for someone else's Safe.
            // It signs a request, not value: no transfer, approval or transaction;
            // `issued_at` is fresh every attempt and the curator refuses a replay.
            "curator_mint.rs".to_string(),
            // Test module only: Anvil vector keys stand in for the curator's
            // manifest key, feed keys and a stranger, and sign rotation statements
            // and feed payloads. `feed/keys.rs` itself only recovers signatures.
            "feed/keys_tests.rs".to_string(),
            // ── Fixture-signing only ─────────────────────────────────────
            // Entries from here to `onboard/proposer.rs` match only inside
            // `#[cfg(test)]` modules: tests signing manifests, mandates, feed
            // payloads and owner activations with anvil keys. No operator key, no
            // production path. A production signing path added to one of these
            // files would not fail this test.
            "feed/mod.rs".to_string(),
            // ── Production: Hyperliquid agent signing ───────────────────
            // The operator key, through `build_hash_signer`, signs the EIP-712
            // `Agent` digest Hyperliquid expects from a registered API wallet, over
            // an `AccountAction` only (leverage, cross/isolated, isolated margin).
            // The Safe's owners register this key as the Safe's Hyperliquid agent by
            // executing an owner-reviewed batch; Orbit refuses to sign until
            // Hyperliquid's `extraAgents` lists the key and refuses again once the
            // registration lapses.
            // A Hyperliquid agent authority is exchange-side and not constrained by
            // the Safe module. The bound is in code: `AccountAction` cannot express
            // an order, `hl_agent::in_scope` re-checks the packed bytes before
            // signing, and a test makes adding a variant fail the build. This key is
            // in the recovery bundle, so a stolen bundle also exposes the
            // Hyperliquid account.
            "hl_agent.rs".to_string(),
            // Test-only: production code only recovers agent signatures over the
            // Hyperliquid typed data; the scan matches a fixture signer
            // (a PrivateKeySigner minting test vectors) in a test module.
            "hl_exchange.rs".to_string(),
            // The neutral makinaX MCP server's `execute_call` (read-write build
            // only): the configured signer, through makinax's Executor with
            // `AllowAll`, on an explicit user call. A separate binary with its own
            // config; it shares no key or process with this product.
            "makinax-mcp/tools/exec.rs".to_string(),
            // makinax's Executor: the one wallet-attached provider behind
            // module calls. It signs only after its caller's pre-send hook
            // allows; it has no hook-less constructor. Its only caller here
            // is `writes/execute.rs` (below), with the product's OrbitHook.
            "makinax/exec.rs".to_string(),
            // The operator key while a setup runs, from `cli.rs` or the setup tool: wraps the wallet and
            // signs with that same key. A call to the Safe factory is signed only once the run has
            // named the wallet it creates, and handed on only once hash and number are saved.
            // Any other transaction of the run is signed as before.
            "onboard/creation_sent.rs".to_string(),
            // Headless paste boundary: it parses and recovers pasted signatures and
            // never signs. The scan matches its test module's `sign_message`, which
            // generates vectors with the canonical Anvil #0 key.
            "onboard/paste.rs".to_string(),
            "onboard/proposer.rs".to_string(),
            // Fixture-signing only: random test keys sign the combined
            // setup-approval text to prove it never verifies as the plan, limits or
            // owner-approval text (and the reverse). All `#[cfg(test)]`.
            "onboard/setup_approval.rs".to_string(),
            // The operator key, `submit_batch_signature`: the outer transaction that carries a setup
            // the owners signed. It pays gas only: value 0, to the Safe, the approved calldata. Every
            // retry and replacement stays at the same number until that number is proven used.
            "onboard/setup_send.rs".to_string(),
            // Fixture-signing only (continued): owner activation signatures, the
            // owner page's served-text guard, package manifest signing, and the G1
            // interview's activate/deactivate vectors. All `#[cfg(test)]`.
            "owner/activation.rs".to_string(),
            "owner/mod.rs".to_string(),
            // Test module only: disposable Anvil vector keys sign as a Safe owner
            // (and as an attacker) to prove the recorded owner set decides.
            "owner/owner_pin_gate_tests.rs".to_string(),
            "packages/audit.rs".to_string(),
            "packages/mod.rs".to_string(),
            "policy/g1_interview.rs".to_string(),
            // Fixture signing only: the #[cfg(test)] scope-binding test creates
            // a fresh PrivateKeySigner::random() and signs its synthetic G1
            // activation message to prove identity tampering invalidates it.
            // No operator key, keystore read, provider wallet or broadcast.
            "policy/overlay_scope.rs".to_string(),
            // Test module only: a throwaway random key (PrivateKeySigner::random) signs the
            // pairing page's login text, so the portal's signature check is exercised.
            "portal/pairing_tests.rs".to_string(),
            // THIS FILE. The scan tokens live in the predicate, so the
            // walk matches this source. It does not attach a wallet and
            // does not produce a signature.
            "signing_inventory.rs".to_string(),
            // Test module only: a disposable test key added as an owner of the
            // forked Safe signs the owner-approval message, as the owner's wallet
            // would; the fork's operator keystore is a throwaway.
            "tools/approve_review_fork_tests.rs".to_string(),
            // Combined checkout and the generic reviewed-batch proposal
            // (`sign_and_post_reviewed`): the exact reviewed SafeTx digest, signed
            // only by a registered delegate the owners qualified (the Safe's
            // approved propose-only key, or the operator for an earlier-approved
            // Safe). The caller holds `send_lock`, and a durable unknown journal
            // precedes the signature. No execution.
            "tools/checkout_proposal.rs".to_string(),
            // Test module only: the Anvil vector owner key signs the
            // connection-change approval message, as the owner's wallet would.
            "tools/conngate_tests.rs".to_string(),
            // Test module only: the canonical Anvil #0/#1 vector keys sign the
            // owner-approval message, as an owner's wallet (and a stranger's) would,
            // against a local RPC stand-in.
            "tools/owner_chat_steps_tests.rs".to_string(),
            // Test module only: a disposable test owner key signs the delegate
            // approval, as the owner's wallet would, and sends it only to the test's
            // loopback double.
            "tools/queue_route_e2e_tests.rs".to_string(),
            // Test module only: the Anvil vector owner key signs the
            // connection-change approval message, as the owner's wallet would.
            "tools/rpc_adoption_tool_tests.rs".to_string(),
            // Test module only: signs a disposable feed payload with VECTORS_KEY.
            "tools/tests.rs".to_string(),
            // The operator key, `run_quick_setup`: the same function as
            // `orbit-mcp quick-setup`, reached from the console or agent. Inside the
            // server the coordination is the pipeline's send lock, held for the
            // whole run, rather than the CLI's process lock.
            // It also signs the two Safe tx-service delegate signatures: an EIP-712
            // delegate registration and a signature over each proposed SafeTx hash.
            // The signing handle is bound only in the arm where the tx-service has
            // confirmed the operator is a registered delegate. Owners still sign
            // before anything executes, no funds move on either signature, and a
            // proposal is a request, never an authorisation.
            "tools/write_tools.rs".to_string(),
            // The operator key, `writes::cancel`: an empty transfer (value 0, no
            // calldata) from the operator to itself at the saved nonce of a send
            // Orbit could not decide, so that send can never run. Repeated calls sign
            // escalating replacements at the same nonce, so at most one can mine.
            // Paid in operator gas; no Safe, module or user asset is touched and no
            // owner signature is involved. Offered only on a hash-less
            // `manual_check_required` live row with a saved slot, with the user's
            // approval, under both send locks, never while execution is paused or
            // over a slot the chain shows mined or another live send holds; every
            // signed hash is saved before its send.
            "writes/cancel.rs".to_string(),
            // The operator key, through the pipeline: module calls, which are
            // simulate-first, mandate-capped and approval-gated.
            // Module calls sign through `makinax::ext::Executor`, built here
            // (and only here) with the product's OrbitHook; `tests/send_path.rs`
            // pins that.
            "writes/execute.rs".to_string(),
            // Enable watchdog fallback: operator-owned native currency only, to the
            // exact configured guardian EOA on the same chain. A reviewed expiring
            // plan binds amount, fee budget and remaining operator reserve; exact
            // signed bytes and hash persist before send. No Safe asset authority,
            // arbitrary recipient or unbounded send.
            "writes/guardian_funding.rs".to_string(),
            // Fixture-signing only: test keys build saved guardian transfers (a
            // previous release's legacy one, one above the ceiling, one by another
            // key) to check what reconciliation accepts. No production path.
            "writes/guardian_funding_fee_tests.rs".to_string(),
            // The operator key, `operator_native::sign`: one legacy native
            // transaction from Orbit's own wallet to a Relay deposit contract the
            // installed Gas Top Up manifest lists for the source network. The user
            // approves one reviewed plan in chat; the delivered amount is at most
            // the recipient's gas-floor shortfall, the recipient is only this
            // operator or the configured guardian, the payer keeps its own gas
            // floor, and a fresh Relay quote is re-verified and refused above the
            // reviewed cap before signing. Exact signed bytes and the slot marker
            // persist before broadcast; retries resend identical bytes (at most
            // three). Dev mode and paused execution refuse. Ledger kind
            // `operator_native`, never `bridge`: no NAV effect.
            //
            // Leftover gas return (`writes::gas_return`) uses the same site: one
            // legacy native transfer, no calldata, from the operator key or the
            // watchdog's configured guardian key. The recipient is only a current
            // owner of that network's Safe (read on chain at prepare and again before
            // signing) or the Safe itself. The amount is the reviewed balance less the
            // fee allowance at the 2x price ceiling; emptying the guardian while the
            // module reports it needs a second explicit confirmation that protection
            // stops. Pause and dev mode are re-checked right before broadcast.
            "writes/operator_native.rs".to_string(),
            // Fixture-only ephemeral signer: fills a legacy envelope locally
            // to verify the exact protection fee cap and encoded size bound.
            // No broadcast or user key; production budget code cannot sign.
            "writes/protection_budget.rs".to_string(),
            // The operator key, for `writes/execute.rs` only: it stands in for the wallet of one
            // module call, passes that call to the wallet once, saves the hash on the operation
            // row and only then hands the signature on. No key of its own, no change to what is
            // signed, no send.
            "writes/signed_hash.rs".to_string(),
        ],
        "a signing capability appeared or vanished (`.wallet(`, `sign_hash(`, \
         `sign_typed_data(` or EIP-191 `personal_sign`, comments excluded). \
         The operator key's surface is module calls through the pipeline, \
         narrow deterministic tools (CCTP claim, catalog mint), and the two \
         off-chain delegate signatures the owner ratified on 2026-08-18. If \
         this is deliberate, say which key it uses and why it may sign — do \
         not just add it to the list. And if a file VANISHED from this list, \
         that is the more serious direction: the guard has stopped watching \
         something it was watching, which is how a truncation heuristic \
         silently dropped `onboard/proposer.rs` on 2026-08-25."
    );
}
