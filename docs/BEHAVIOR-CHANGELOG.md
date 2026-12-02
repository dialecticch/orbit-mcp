# Behavior Changelog — semantic changes an agent must re-learn

Newest first. Headings of the form `RCnn` are DEVELOPMENT ROUNDS, not version
numbers — a round's work can span more than one tag (RC30's first entry records
corrections that shipped in rc.31). Headings carrying an explicit version are
per-release.

**Everything here has shipped, and this document is not complete.** It ran to
RC30 and then resumed at RC36; rc.31 through rc.35 are described in the release
notes on their own tags, not here. Read an absence as "look at the tag", never
as "nothing changed".

## Unreleased

- Safe moved its queue (proposals, approvals of Orbit's proposal key) to a new service, the Safe Queue Service, and removes the old one on 19 January 2027. Orbit now uses the new service; older Orbit versions can no longer put changes in the Safe app queue after that date (the downloaded file keeps working). Approvals owners already gave are copied over by Safe, so nobody is asked again; where Safe did not copy one, the owner is asked once, with the same single approval as before. Proposal-key signing links from an older Orbit are refused by the signing page; the agent makes a new one.
- For agents: proposals go to `{host}/queue/api/v1/multisig-transactions` (the Safe and the network in the body, one proposer signature in `signatures`), delegate reads and writes to `{host}/queue/api/v1/delegates` with `chainId`; only the Safe-details read (`/tx-service/{network}/api/v1/safes/{safe}/`) stays on the Transaction Service. `ORBIT_TX_SERVICE_URL` still names the one host for both. The proposal-key approval is signed over the Queue Service's typed data: domain `Safe Queue Service`, `1.0`, `chainId` and `safe` (the Safe), message `delegateAddress`, `totp`, `action: "add"`; `present_proposer_registration`'s `typed_data` and `digest` follow, and its `signing_link` is `#v=2&kind=delegate&…`. `present_proposer_registration` first checks whether Safe's service already lists the key as approved by a current owner; then it answers `outcome: "registered"` with `already_approved: true` and the same fields as `submit_proposer_signature`, and there is nothing to sign. A delegate or proposal Safe's service already holds (HTTP 409) is read back and counts as registered / proposed. Quick Setup's proposer step now registers the Safe's proposal key with the operator as approver (the service refuses an address approving itself), and Orbit proposes with that key. `refusal_code` on a refused proposal is now `signature_refused` (was `not_proposer` or `hash_mismatch`), `bad_request` (Orbit sent a malformed request), `hash_mismatch` (Safe's service stored a different transaction hash than the one Orbit signed) or `refused`. Looks new, not a bug: a proposal-key approval may be asked once on a Safe whose approval Safe did not copy.

## 0.1.14 (2026-12-03)

- The link to confirm your country now shows in full; in 0.1.13 it showed as [endpoint].
- For agents: a residence answer's `data.link`, the link in `data.owner_words` and in the error message now arrive whole (`https://feed.dialectic.com/residence/rt_…`), from every tool and on the owner page; in 0.1.13 they read `[endpoint]`. Only that exact page with a well-formed ticket is shown; any other link is still scrubbed.

## 0.1.13 (2026-12-03)

- If your agent runs on a computer in the US but you don't live there, Orbit gives you a link to confirm your country. Open it on your own phone or computer; once you've confirmed, ask your agent to carry on. An access code that Orbit couldn't check is now kept instead of being called invalid; only a code the catalog says is invalid is asked for again.
- For agents: `record_access_code`, `acquire_credential` and `install_package` (when it gets the access key) can answer an error with `data.code` `residence_check_needed` or `residence_check_pending`, `data.link` (always `https://feed.dialectic.com/residence/…`, verbatim), `data.owner_words` ("Orbit's catalog can't confirm where you are, because your agent runs on a computer in the US. Open this link on your own phone or computer to confirm your country: <link>") and `data.next`: relay owner_words exactly, link included, wait for the owner to confirm, then call the same tool again with the same arguments. Orbit keeps the ticket and sends it as `residence_ticket` on the retry (dropped once a key is made or when it expires; an expired one brings a new link). The owner page's access-code answer carries the same `state`, `message` and `link`. A residence answer whose link is anywhere else is never relayed: it reads as `try_later`. Every `POST /v1/codes/check` and `/v1/register` sends `X-Orbit-Residence: 1`; the code check also sends `safe` when a Safe is configured. Looks new, not a bug: a code check answered 403 with anything but `code_invalid` (or `country_not_supported`, unchanged) is now `try_later` and keeps the stored code; before, it was `invalid` and cleared it.

- For agents: `get_onboarding_status` with `safe` no longer lists a network in `add_chain_in_progress` once that network's Safe has finished its first setup (the same answer as its `batch_prerequisites.first_setup_complete`). Before, a network added from that Safe stayed listed after its setup was done, so the owner page went back to it when the owner chose another network to add. An unfinished add of HyperEVM is now listed too; before, only Ethereum and Base were. Setting an add aside with `set_aside_add_chain` works as before.
- The limits you sign read in plain words. The rows under "All settings" (and the same lines in the text you sign) no longer show setting names, seconds or internal wallet names: "Time to object: 4 hours" instead of "Objection window 14400s", "Prices out of date for 1 hour: no new buys; selling still works" instead of the market-data rows, "Extra limits on Base" instead of "Overlay — base-safe", "Wallet on Base: <address>" instead of the chain scope row, "Borrowing: not allowed" instead of "Debt positions … DENIED". Only the words changed; every limit is the same. Limits already in force keep the text they were signed with. Limits prepared before the update and signed after it are asked once more, with the new words.
- For agents: the global limits rows (owner page, `present_mandate_for_signing`, the signed activation text) are relabelled: "Schema" → "How limits count"; "Mandate version" → "Limits version"; "Review mode" → "Bigger moves" ("wait for your yes", "go ahead after the waiting time unless you object", or the no-review sentence, which a document without a review section now also gets); "Objection window" → "Time to object" and "Unanswered items expire after" → "Unanswered moves expire after", both as exact hours, minutes or seconds; the two market-data rows and "L2 policy" → one "Prices out of date for <time>" row per threshold; "Governed feed never polled…" → "A price never read"; "Ungoverned position…" → "A holding without a current price"; "Max group leverage" → "Most borrowing across your wallets"; "Exit-capacity limit" → "Most of what can be sold in a day" ("x% of the estimated amount"); "Per-token caps" → "Most per coin"; per-target caps → "Most sent to one address, per transfer" / "per day"; "Loss circuit breaker" → "Loss guard"; "Overlay — <safe>" → "Extra limits on <network>" in plain words (from the overlay's network key); "Chain scope — <safe>: <chain> (<id>) · <address>" → "Wallet on <network>: <address>" (with " (wallet 0x1234…abcd)" in the label only when two Safes share a network; " · not created yet" while true); "Debt positions (portfolio-wide)" → "Borrowing" (allowed / not allowed); "Denied position ids" → "Positions not allowed". Values are the document's own. Per-wallet (G0) rows keep their labels.

- The text you sign for your limits, and the one approval you sign at first setup, now also show how many actions your agent may take per hour and per day. Limits you already signed stay in force as they are, with nothing to sign again. Limits or a first setup still waiting for your signature show them.
- For agents: the text signed to activate global limits, and the limits rows of the owner page and `present_mandate_for_signing`, gain "Most actions per hour" and "Most actions per day" (from `[global.cadence]`) right after "Most per day". The first-setup approval's limits line (`limits_change` and its line in `message_to_sign`) names them after the amount caps: "Limits v1: at most … per action and … per day, at most … actions an hour and … a day, review above … per action, …". Looks new, not a bug: global limits or a setup approval presented for signing before the update are presented again with the new text, and a signature over the earlier text is refused. Activated limits are never rebuilt and are unaffected; a carry-over line ("unchanged, adding your … Safe") is unchanged.
- Turning on protection no longer gets stuck when network fees rise a little. Orbit now sends the protection wallet's gas at today's network fee with room to spare, always within the fee limit the owner already approved with the plan. If fees still rise past it before it goes through, asking to turn protection on again sends that same transfer again at a higher fee, still within that limit, and never a second transfer; a transfer sent by the previous version that goes through later still counts. Fees moving within the approved limit no longer stop the approved plan and show a new one with the same amounts. When protection isn't turned on, Orbit now always says why in a plain sentence, and while the transfer is on its way it says so instead of "unknown". Returning leftover gas also leaves room for a small fee rise. Nothing new to sign or approve.
- For agents: guardian funding is signed as a type-2 transfer on a network with a base fee (fee cap twice the next base fee plus the tip, never above the plan's reviewed `gas_price` ceiling), and as legacy at today's price plus an eighth otherwise; `gas_return` signs at today's price plus an eighth, within its ceiling. A price above the plan's bid but within its ceiling no longer refuses with "requirements increased" or refreshes the plan. A saved transfer that today's base fee has priced out is signed again at the same nonce, recipient, value and gas limit (at least the network's replacement step higher, within the ceiling) by `execute_operator_guardian_funding` or by `enable_guardian_protection` with the same revision, only while the node still holds one of its saved attempts pending; a dropped one is sent again as the same bytes, never at another nonce, and never once that nonce is used. Every saved attempt, including a legacy one saved by 0.1.12 at the bid, is accepted, and `get_operator_guardian_funding_status` reports whichever one mined as `transaction_hash`.
- For agents: while a send's ledger row is unresolved its nonce is held for it: a guardian transfer, `send_prepared_gas`, a gas route or a module action from the same wallet on that network refuses to sign at it ("Another send from this wallet on this network is still unresolved, so nothing was sent. Try again once it has settled.") with `data.code` `send_unresolved`, `data.operation` (the holding row's `id` and `kind`) and `data.next`, the call that settles it: `execute_operator_guardian_funding` for a guardian transfer, otherwise `list_incomplete_operations`, then `resolve_operation` with finding `executed` and the mined transaction's hash (its own, or the one that took its nonce) or `not_executed` once Orbit's reference connection shows it never mined and its nonce unused; `resolve_operation` now accepts a `pending` row that holds a nonce for this: `executed` only with a transaction hash whose mined receipt Orbit reads and ties to the send (otherwise `receipt_required`), and `not_executed` only once the send is older than the reconciler's never-broadcast window and a reference connection neither knows its transaction nor counts its nonce as used, pending or mined (otherwise `not_attestable` with `reference_check`); such a send frees its nonce but its amount stays counted, and the reconciler records it executed if it mines after all, or releases the amount once Orbit's reference connection shows another transaction used its nonce and has no receipt for the send (the configured connection agreeing; otherwise it keeps watching), and a guardian transfer whose nonce another send saved answers `waiting_on_another_send` and sends nothing.
- For agents: `enable_guardian_protection` now answers every refusal as an error with `data.code` and `data.owner_words` (relay as written), plus `data.next` and the full answer in `data.plan`: `protection_plan_changed` ("The protection plan changed since you approved it. Approve it again."; also when the answer is a new revision that needs approval, read it from `data.plan.revision`), `protection_agent_wallet_short`, `protection_transfer_reverted`, `protection_needs_gas_again`, `protection_waiting_for_gas` and `protection_busy` (both with `retry: true`), and `protection_not_turned_on`; a refused plan also carries `refusal: {code, owner_words}`. While its transfer is on its way, `lastEnable` is `pending` with `transactionHash` (`unknown` only when nothing was sent). Looks new, not a bug: the guardian transfer can show a different `transaction_hash` after a replacement, and an enable that used to succeed with a different `revision` is now a `protection_plan_changed` error.
- Setup and status checks no longer fail when a network connection is busy. Before, a single status check could ask the connection many questions at once, the connection said it was getting too many, and a setup step stopped with an error. Orbit still asks a healthy connection at full speed. Once a connection says it is busy, Orbit spaces its questions to it for a while, waits briefly and asks again. A step that only reads waits a little longer instead of failing; anything that sends a transaction is never sent twice because of this.
- For agents: a new optional config section, `[rpc_pacing."<host>"] max_requests_per_second = <number>`, caps how many requests a second Orbit sends to one connection from the first request (keyed by its host, host and port, or host and the start of its path; never include a key). Without it, a connection is not slowed down at all until it answers with a rate limit; it is then capped, the cap steps back up with each answer, and it is lifted once the connection has stayed quiet for a while. Reads answered HTTP 429 or a JSON-RPC rate-limit error (-32005, -32007) are asked again a few times, honouring `Retry-After`; the original error is returned only if the connection stays busy. Sends are never repeated. Looks new, not a bug: a status read on a connection that just said it was busy can take a few seconds longer than before.
- Some positions in a package have no market data from the curator, by design: for example a vault with no data source, or a reward claim. Until now Orbit treated them as if the curator had raised a warning, so nobody could add money to them (taking money out always worked). A package can now say in its signed description that a position has no curator data, and Orbit then lets the agent add to it under all the usual checks: it still needs a current on-chain price, it still counts against every limit, anything the curator does say about it (a warning, exits only) still applies, and it is paused like the package's other positions when the package's information is late or its plan isn't paid. Packages that don't say this work exactly as before, and an older Orbit keeps such positions closed to new money.
- For agents: a position whose signed manifest declares `market_data: "none"` is no longer refused with `severity.caution` when its package's feed is current and leaves it out; the package-level pauses (late data, a lapsed plan, no verified data) apply to it as to the package's other positions, a status the curator serves for it still binds (strictest wins), and `pricing.unpriceable`, the caps, cadence and the circuit breaker are unchanged. `get_market_context` lists it with `no_curator_data_by_design: true` instead of `missing_from_feed`, with no absence warning, and `audit_package` and `package_health` leave it out of `coverage_missing`, `feed_coverage` and `positions_served`. A manifest with any other `market_data` value is refused at install. Looks new, not a bug: `positions_served` can name a smaller total than the package's number of positions.
- New wording for positions Orbit won't add money to for now: the `package_health` note, the `feed_coverage` note of `audit_package` and `package_health`, the `severity.caution` refusal (one sentence when Orbit has no current information for the position, another when Dialectic has flagged it) and the `get_portfolio` warning about a position whose information stopped arriving now use plain sentences; rule ids, codes and counts are unchanged.
- A new network's Safe is read as soon as its setup is in force. Before, a Safe added on a new network (for example HyperEVM) had no reading until something asked for one, so the first increase on any network under a concentration limit was refused with a sentence about a transfer on its way or a holding with no price, which was not the reason. Orbit now records the Safe's first reading right after its setup is activated (adding a network, finishing setup, updating its permissions, or pointing Orbit at the instructions the Safe already runs). Activation never waits for the reading and never fails because of it. While a governed Safe still has no reading, an increase checked against a limit that needs the total is refused with: "Your Safe on HyperEVM hasn't been read yet, so the total value of your Safes isn't known and this can't be checked against your limits. Orbit is reading it now; try again in a minute. Exits, repays and deleveraging are not affected." With several, the same sentence is in the plural and names each network once ("Your Safes on HyperEVM and Base haven't been read yet, … Orbit is reading them now; …"). Orbit is then reading those Safes in the background, so trying again a little later finds it. A Safe with no reading still never counts as zero. Every other reason the total is unknown keeps its own sentence, and a Safe this computer does not run keeps the existing one.
- For agents: the new refusal rules are `global.caps.concentration.nav_unread_safe`, `global.caps.protocol_concentration.nav_unread_safe` and `chains.max_nav_allocation_pct.nav_unread_safe`; `rules_evaluated` records `global.nav.unknown_unread:<safes>`. The remediation names each Safe: "read it with get_portfolio for safe `<safe>` with fresh: true, then try again" (several: "read each with get_portfolio with fresh: true (safe `a`, `b`), then try again"). Relay the sentence, then either wait and retry or call `get_portfolio` with `fresh: true` for that Safe; do not re-sign limits or repeat setup. Looks new, not a bug: a refusal that used to read "a transfer between your accounts may still be on its way, or a holding has no current price" for a newly added Safe now names its network, and the setup activation answer is unchanged (the reading happens after it).
- For agents: `record_rpc_profile` refusals of a connection address now carry `data.code` and `data.owner_words` (relay `owner_words` as written; the message is unchanged). An address refused by its form (blank, not https, or plain http to another machine) is `connection_address_invalid` with "Use an address that starts with https://. Only a node on this computer can use http://."; a connection that does not answer or cannot be read is `connection_unreachable`, and one that answers as another network is `connection_wrong_network`, both with "Orbit couldn't reach a {network} connection at this address. Check the address and try again." <!-- docs-lint: allow (quotes Orbit's own message, not a link) -->

## 0.1.12 (2026-11-27)

- A security release after an audit of 0.1.11. Setup and payments work as before. Three things the owner signs now say more, one kind of transfer needs limits first, and one step that needed only a chat reply now needs the owner's signature; the rest refuses things that should never have been accepted.
- What the owner signs at first setup names the wallet's approval keys and the basic limits. Every Safe's line names its approval keys when Orbit has them on record (always the case for a Safe Orbit created; a Safe not created yet with the keys it will be created with): the line ends ", approved by 1 key: 0x…" or ", approved by 1 of 2 keys: 0x…, 0x…". A Safe Orbit has no record for is named without keys, as before. The limits line reads "Limits v1: at most 1000.00 per action and 2500.00 per day, review above 500.00 per action, counted in US dollars; your other first limits as shown to you; …" (", no review" when review is off). The check code covers the keys and the threshold. The owner page shows the same key list on the approval card for these Safes, created or not, and a line under it names any key that is not the connected wallet: "Not the wallet connected here: 0x…. Continue only if you added this key." On that card, "not created yet" (the limits' chain scope row) and "including a Safe not created yet" (who signs) appear only while a Safe in the message is not created yet. Looks new, not a bug: a setup approval that was waiting before the update is asked again once (`confirmation_changed`). The two-step path (plan on the page, limits signed once the Safe exists) is unchanged.
- The text signed to activate limits carries the limits. Between the `safes:` line and the `mandate_keccak:` line it lists every row the owner page and `present_mandate_for_signing` show, one per line as "Label: value", after the line "Amounts: in your wallet's currency" (amounts are the document's own digits, without a currency sign). `propose_global_mandate` returns this same text. Limits whose rows can't be shown in a message to sign are refused before anything is stored: "These limits hold text that can't be shown in a message to sign, so there is nothing to sign. Nothing was changed. Ask your agent to propose the limits again." or, past the signing page's size, "These limits are too long to show in full in one message to sign, so there is nothing to sign. Nothing was changed. Ask your agent to propose limits with fewer entries." Looks new, not a bug: limits presented before the update are presented again with the new text; a signature over the old text is refused. Per-chain and rollback texts are unchanged.
- Loosening the watchdog: the signed sentence says the figures, for example "Orbit's watchdog will protect less: loss limit raised (200, was 150), checks less often (every 30 seconds, was 15). Signing this lets it go ahead."
- Transfers to anyone other than the Safe's own agent or guardian wallet need signed limits, also on an install that never had limits: a Token Transfers recipient, or a Gas Top Up recipient the owner added. Before, such transfers ran without limits there. `simulate_action` and `execute_action` answer the existing `mandate_required` ("Nothing was sent. No limits have been signed for this Safe yet, and this action needs them. …"), and `compose_root`, the setup status, `batch_prerequisites` and the change plan ask for limits before a root that carries such a recipient. The default Gas Top Up (to the install's own agent and guardian), swaps and reward claims are unchanged. Owner page: the limits-first sentence now reads "This change needs limits for your agent first. It takes five questions." (it said "Paid packages need limits for your agent first. …"). Looks new, not a bug: an install that already has such a recipient in its root and no limits gets `mandate_required` for those transfers until the owner signs limits (`propose_global_mandate`, then signing); from then on every action is under limits, as for any install with limits.
- Emptying the guardian's gas while protection is on needs the owner's signature. `send_prepared_gas` for a guardian plan still needs `confirm_protection_stops=true` first; it then answers with a signing link, and is called again with `confirm` and the pasted `signature` (`signer_address` optional), as for other owner-signed steps. The signed sentence: "Orbit will send the gas left in the guardian on Base to your Safe. Protection is on for your Safe demo: after this the guardian can no longer pause it. Signing this lets it go ahead." Without it: "Protection is on, so emptying the guardian's gas needs the owner's signature from their own wallet, not only a reply in chat. Nothing was sent." When several Safes rely on one guardian and no single wallet controls all of them: "Emptying the guardian stops protection for every Safe that relies on it, so it needs one wallet that controls all of them, and no single wallet does. Nothing was sent." An operator gas return, a guardian return with protection off, and a retry of a plan already sent need no signature.
- Connections added in chat: `record_rpc_profile` and `configure_safe` take a plain `http://` address only for a node on the same device; any other address must be `https://`. A plain-http address of another machine answers "The supplied RPC URL uses plain http to another machine; use an https address (plain http is only for a node on this device)". The owner page already had this rule. Looks new, not a bug: a node on a home network or tailnet reached over plain http can no longer be recorded in chat; saved connections are not re-checked.
- `configure_safe` writes a known network under its usual name ("BASE" and "Base" become `base`, "ethereum" becomes `mainnet`) unless the config already uses the given spelling. The `chain` in its answer is that name.
- Module migration: `generate_migration` and `complete_migration` now check, on one of Orbit's own reference connections, that the new module is one created for this wallet. Otherwise: "The new module address isn't a Makina module created for this wallet, so Orbit won't migrate to it. Check the address." (`new_module_not_this_wallets`). When the check can't be made: "Orbit couldn't check the new module just now, so nothing was changed. Try again in a moment." (`new_module_unchecked`); a module created seconds ago can get this once. `complete_migration` refuses when the reference connection reads the module as not enabled on the Safe, and no longer goes ahead when nothing reads it as enabled: with the configured connection silent it continues (with the existing warning) only if the reference connection read the module as enabled, and otherwise answers `new_module_unchecked`. `generate_migration`: a simulated post-state that is not verified is now in `warnings` as well as in the summary.
- Live module actions are signed for the Safe's own network, whatever the connection reports.
- `resolve_operation`: a "not sent" finding is checked against Orbit's reference connection. If the operation's own transaction is on chain: "Orbit found this operation's own transaction on chain, so it can't be recorded as not sent. Nothing was recorded. To record what happened, give that transaction's hash as the evidence." (`send_found_on_chain`). If the operation's saved sending slot was already used, or no reference connection answers, the finding is recorded and the amount stays counted: the result's `budget` reads "Orbit recorded this as not sent. Its amount still counts toward your limits for now, because Orbit could not confirm on its own that nothing was sent." The amount is released at once only when a reference connection answers and shows neither that transaction nor a used slot. Looks new, not a bug: after the owner's own cancel of a send (its slot is used), the amount can stay counted until the 24-hour window passes.
- `propose_owner_change` refuses `setAllowedInstrRoot`: "`setAllowedInstrRoot` cannot be proposed as an owner change: permissions are changed with compose_root, which shows the owner what the new root allows." Every other owner function works as before.
- Text that billing sends is shown without control or text-direction characters, and answers from billing and the catalog are refused past a generous size. No real text changes.
- Owner page: the page link's one-time launch is refused under a foreign host name; the standalone signing page escapes what it shows and is served with a content security policy.
- First setup: a setup approval first asked with `present_setup_approval_for_signing` before the Safe existed, then signed on the owner page after Orbit created the Safe, is now accepted. Before, the owner page refused it every time with `proposal_scope_changed`. The page asks its own question for the created Safe, as before. This only applies when the Safe was created at exactly the address that was shown, on the same network, with the module Orbit created for it. A Safe at another address, or with another module, is still refused with `proposal_scope_changed`.

### Gas Top Up with a wait between two top-ups

- A new Gas Top Up package version makes the Safe itself refuse a second top-up to the same wallet until a set time has passed (8 hours in the package). Each wallet has its own timer: the agent's wallet, the guardian and every wallet the owner added. The amount per top-up is still fixed and still not a total. Orbit supports both versions: an install whose root carries the earlier top-up (no wait) works exactly as before, until the owner approves a root from the new package.
- `get_gas_health`: a top-up with a wait has, in `active_top_up_permission.permissions[]`, `min_interval_seconds` and `repeat_rule` ("At most once every 8 hours for this wallet. The Safe refuses an earlier top-up."), plus where the timer lives (`interval_key`, `interval_store`, `interval_helpers`). `repeatable` stays `true`: it can be repeated, after the wait. Its row in `refill_affordability[]` has `min_interval_seconds`, `possible_now` (true, false, or null when it could not be read), `last_top_up_at`, `next_top_up_at`, `next_top_up_unix`, `wait_seconds` and, when a top-up is not possible yet, `wait_note`: "The next gas top-up for this wallet is possible at 14:30 UTC." (with the date when it is more than a day away). Rows of a top-up without a wait have none of these fields.
- `get_gas_top_up`: `min_interval_seconds` is the wait the installed package carries on that network, or null. `next` ends "Each fixed amount is per call and is not a cumulative spending cap. The Safe allows one top-up per wallet every 8 hours." when there is one.
- A top-up asked for too early is neither simulated nor sent. `simulate_action`, `execute_action` and `fund_guardian` answer "The next gas top-up for this wallet is possible at 14:30 UTC. Nothing was sent." with code `gas_top_up_too_early` (`retry: false`). No gas is spent. Read `next_top_up_at` in `get_gas_health` before asking, and do not retry in a loop: gas that is needed sooner has to be sent to the wallet directly (the owner sends it, or the gas route).
- One top-up at a time. Where Orbit used to send several top-ups in a row, it now plans one when the permission has a wait. The spending plan for adding a network refuses when one top-up does not cover what the agent's wallet needs: the existing sentence about what the wallet needs, then "One top-up of 0.002 ETH can be sent now. The rest needs gas sent to the wallet directly." (`source_gas_short`, option `send_yourself`); once the rest has arrived, the plan carries one top-up. When the wallet was topped up too recently it says "The next gas top-up for this wallet is possible at 14:30 UTC. To continue now, send … to the agent's wallet on Base yourself." `get_add_network_gas_check`: `gas_top_up` has `min_interval_seconds`, `uncovered_wei` and `limit_note` (one of those sentences, or null), `calls_needed` is at most 1, and `can_orbit_wallet_pay` is false while the wait runs. Permissions without a wait still get as many top-ups as cover the need.
- The owner sees the wait wherever the top-up is shown: under the gas top-up rows of a settings approval ("Each amount is sent per top-up, at most once every 8 hours for each wallet. It is not a total. Receiving gas gives no control over your Safe."), on the Fee top-ups screen, in the setup review ("0.002 ETH each to your agent wallet, at most once every 8 hours") and in the permission review ("0.002 ETH per call, at most once every 8 hours"). A wait added to an unchanged amount is shown as a change.
- `compose_root` checks the new package's values before a root is made: the store and the three helper contracts must be the ones Orbit knows for that network (Ethereum, Base, HyperEVM) and must carry the expected code on chain, the wait must be between one second and 30 days, and each wallet must have its own timer. Otherwise nothing is composed, for example: "The Gas Top Up helper 0x… on chain 8453 is not deployed, so the wait between top-ups would not be enforced. Nothing was composed."
- The rule from this release that transfers to anyone but the Safe's own agent or guardian wallet need signed limits reads the new top-up the same way: to the install's own two wallets it needs no limits; to any other wallet it does. An instruction that only resembles a top-up is never treated as one.
- Looks new, not a bug: after the owner approves the new package's root, a second `fund_guardian` or top-up within the wait answers `gas_top_up_too_early` where it used to send. Activity and history show the new top-up as "Fee top-up", as before. An Orbit older than this release refuses the new package version (unknown action); update Orbit first. The read-only build shows the same fields and sends nothing.

## 0.1.11 (2026-11-26)

- The stable release. Everything under the 0.1.11-rc.1 heading below ships in 0.1.11; read them as one release. One change came after rc.1, the order reply in chat:
- Placing an order in chat takes more of the ways people say yes. At the order question ("To order, reply Subscribe and pay. …", unchanged) the order now counts when your reply is a clear yes to that question: it says "Subscribe and pay" anywhere, in any case, with other words around it (a country, an email address, "yes", "please"), or it is a plain yes on its own or opening the reply: yes, yep, yeah, ok, okay, sure, confirm, confirmed, go ahead, do it, pay or subscribe. Before, "yes" was asked again, and "Subscribe and pay" next to a country or an email was refused.
- A question, a doubt, a condition or a no still never counts, whatever else the reply says ("Subscribe and pay?", "yes, I think", "ok but later", "don't subscribe and pay"). Orbit then says: "To go ahead, reply Subscribe and pay once you're sure." (it said "…reply Subscribe and pay on its own once you're sure."; for a country change, "To go ahead, reply Confirm once you're sure."). A reply with no yes in it (a country or an email alone) gets the order question again, as before.
- A reply that speaks of something other than the order in front of you is asked again, with "Subscribe and pay" in it or without: one that names another plan than the one being bought ("yes for basic" while buying Pro) or an amount that is neither the price nor the period shown ("subscribe and pay 0.05"). The plan, price and period shown, a country and an email address are fine. A no, a doubt or a question written right against an email address ("me@example.com,no") is still read.
- Changing your country: the reply to "Reply Confirm to save." is read the same way. "Confirm" may have other words around it ("Confirm, Austria"). A plain yes without the word ("yes", "ok", "go ahead") is passed on by Orbit, and billing, which decides this reply, asks the question again until it takes those too.
- For agents: `submit_checkout` decides from the person's own whole reply to the latest question. Pass `user_reply` as typed, never shortened and never written for them; the email and the country go in their own arguments and are never read from the reply. `question_id` works as before: a reply to an earlier question answers `reply_outdated` whatever it says, and a yes given to another question (the automatic-renewal offer) is not an order. What was missing after `reply_needed` is in `next`, now: "Not sent: Orbit needs the person's own clear yes to the order question ("Subscribe and pay", or a plain yes such as "yes" or "ok"). Nothing was changed."
- Looks new, not a bug: "yes", "ok", "pay" or "Subscribe" alone now place the order (`complete`). A plain yes followed by words Orbit doesn't know ("yes, Switzerland", "ok, tell me more") still answers `reply_needed` with the question again; with "Subscribe and pay" in it, the same reply counts. Accepting Orbit's Terms is unchanged: a bare "yes" still doesn't accept them, and the automatic-renewal offer still takes yes, yeah, yep, ok, okay or sure only.

## 0.1.11-rc.1 (2026-11-26)

- First setup in chat, a code sent without the Terms being accepted with it: the code is kept, and `record_access_code` now answers `terms.message` "One more step: please accept Orbit's Terms." (it said the Terms weren't accepted and that nothing was changed, which was untrue once the code was kept). What the agent does is in `next`. `get_onboarding_status` `terms.chat_ask` is the line actually asked: "Send your access code to accept Orbit's Terms and continue." while the first question asks for the code, and "To continue, reply "I accept"." where that reply is asked.

- A plan's end is the end of the period paid for, everywhere. Orbit no longer shows or names a later date. The status line reads "Next payment due 26 Nov 2026." (with automatic renewal: "Next payment due 26 Nov 2026; it renews automatically."), and after that date "Your next payment was due on 26 Nov 2026. Renew to keep your plan." The second sentence "Plan stays on until …" is gone from the status line, the renewal notice, and the owner page, where Billing shows one row, "Next payment due", and "Renewal is off. Pro ends on 26 November 2026." A due plan reads "Your Pro plan needs renewing. Payment was due on 22 November 2026." (was "Renew by …").
- For agents: `paid_until` is gone from `get_billing_status` (`plan` and every layer), `check_now`, `present_subscription_quote` and `get_plans.current`; `grace_s` is gone from `get_plans.tiers` and from a layer's `paid_terms`; a layer the curator reports past its payment date and still on has `state: due` (it was `grace`). Use `next_payment_due`: it is the end of the paid period and the only end date to tell the owner. `plan.status` values are unchanged (`current`, `due`, `ended`, …).
- Looks new, not a bug: a `due` plan still works and its feeds still answer for a while; Orbit just doesn't say until when. Renewal timing is unchanged: `renew_subscription` acts from one day before `next_payment_due` (half a period for short plans) and keeps trying after it while the plan is still on. Text that billing itself writes (the plan details at checkout, shown word for word) is billing's and may still carry its own date until billing updates.
- Two more leftovers from before the access key was free are gone: `record_access_code`'s description said an accepted code is kept "for the package-access purchase" (it is kept for when Orbit sets up the access key), and a network that can't be the first one said setup runs on Base "where package access is billed" (it now ends at "Initial setup runs on Base.").

- Automatic renewal is offered when a plan is bought, and takes one signature. Before the plan details, an owner with signed limits is asked once per plan, for example: Renew Pro automatically? Your agent then pays 0.02 USDC every 30 days from your Base wallet, and never more than 0.02 USDC a period. You sign this once and can turn it off any time. Reply "yes" to sign it, or "no, ask me each time". The plan, price and period come from the signed plan; the maximum is that plan's price for one period, never another number. A yes prepares limits that differ from the signed ones in the automatic-renewal line only and shows them for one signature; a no is kept for that wallet and plan. Before, turning renewal on meant rewriting the limits by hand (in chat) or the Rules page with a typed "pro up to 20.00" (on the page).
- For agents: `start_checkout` has a new state `renewal_offer` (`owner_words`, `renewal {tier, max_price_per_period, period}`, `question_id`, `next`). Ask `owner_words` exactly as written and pass the person's own reply to the new tool `record_renewal_choice {safe?, tier, user_reply, question_id}` (write build; LocalWrite). It answers `sign_renewal` (a yes: `signing_link`, `presentation_id`, `tell_the_user`, `changes` with the one row, `when_signed.owner_words`; then `submit_mandate_signature` and `start_checkout` again), `declined` (a no: say `owner_words`, then `start_checkout` again), `renewal_offer` with `reason: unclear_reply` (a question, a maybe or anything else: ask again with the same `question_id`), `reply_outdated`, `no_offer` or `not_proposed`. Never answer for the person.
- When it is offered: the active limits name the paying wallet, they can take that one line and nothing else, no limits proposal is waiting, the plan's signed price can be read, the plan is paid for (not granted by an access code), the person hasn't said no for that plan, and the signed consent doesn't already cover the plan at its price. Otherwise `start_checkout` behaves as before.
- Signed for another plan (for example Basic, and now buying Pro): the offer says so and one signature replaces it. Signed below today's price: renewal already stops and asks the owner, and the offer comes again, with today's price, at the next plan purchase or plan change; on the owner page also when you renew by hand.
- Owner page: the step stands before the checkout card ("Approve automatic renewal" is one signature, "No, ask me each time" is one click), and Billing's "Renew automatically" switch opens the same step. "Turn off automatic renewal" is one button and one signature (was "Turn off renewal", which opened the agent rules). The switch in the Change plan confirm card is gone. New owner route `POST /api/owner/renewal-consent` (owner token and same origin; not an agent tool).
- Looks new, not a bug: an owner who already pays for a plan and never signed automatic renewal is asked once, at the next plan purchase or plan change; on the owner page also when they renew by hand (in chat a hand renewal doesn't go through `start_checkout`, so it isn't asked there). `start_checkout` answers `renewal_offer` before any plan details, and no checkout exists at billing until the person has answered. While their signature is still awaited, `start_checkout` goes on without renewal (it never asks over a waiting proposal); once signed, the order question ends ", and every 30 days until you stop." Signing and then not buying pays nothing: the first payment still needs the checkout. A checkout that was open before the update goes on as it was (`start_checkout` answers it, never the offer, while it is open); the offer comes when a new checkout would start. After the renewal signature, `submit_mandate_signature` answers `owner_words` ("Automatic renewal is on for Pro, up to 0.02 USDC a period.") and a `next` that says to call `start_checkout` again with that plan. The read-only build has neither the state nor the tool.

- First setup in chat is one reply. The first question is now Orbit's Terms sentence (unchanged) followed by: Send your access code to accept Orbit's Terms and continue. It was "Do you have an Orbit access code?", the sentence, and: To continue, reply "I accept". Sending the code after seeing that question is the acceptance; there is no separate "I accept". The page is unchanged: its "Accept Terms and continue" button is the acceptance there.
- The code counts as the acceptance only when the code is accepted and the question was shown first. A code that isn't valid, can't be checked, doesn't give access or is refused for the country records nothing for the Terms. A code sent before the question was shown is kept, and Orbit then asks for the reply "I accept" as before.
- Fixed: in chat, a reply saying "I accept" sent with a code that wasn't accepted used to be recorded as an acceptance (only a country refusal stopped it). Now nothing is recorded until the code is accepted, as on the page.
- For agents, on a blank install: show `ask_first.question` exactly as written, alone. When the owner then sends their code, call `record_access_code` with the code, the new optional `shown_terms_hash` set to `ask_first.terms.text_hash`, and their whole reply as `terms_reply`. Pass `shown_terms_hash` only when you showed the question before they sent the code; leave it out when their message already held a code. Never pass it to accept for the owner. `ask_first.terms` names the fields (`pass_hash_as`, `pass_reply_as`). Before `orbit-mcp init`, `orbit_status` gives the same first question and the hash to pass.
- Looks new, not a bug: `record_access_code` answers `terms.state: accepted` without any "I accept" when the hash was passed. It answers `terms_reply_needed` (and the `terms` stage follows, with "I accept") when the hash was left out or the owner's reply asked a question or refused, and `terms_text_mismatch` when the hash isn't the one this Orbit shows. On `invalid`, `needs_access_code`, `try_later` and `slow_down` there is no `terms` block any more; pass the next code the same way.
- The Terms record on this computer (`terms-acceptance.json`) has a new field `by`: `reply`, `button`, `access_code` or `first_answer`. It is never sent. What billing receives is unchanged (`method` stays `agent` for anything accepted in chat). Records written before have no `by` and are read as before.
- With access codes switched off (`[packages] private_beta = false`) nothing changes yet: the Terms still ride on the first setup question and are accepted with "I accept".
- Two leftovers from before the access key was free are gone from the setup steps an agent reads: "where package access is billed" and "show the package access amount". Nothing is quoted or approved for the key.
- Accepting Orbit's Terms in chat takes more of the ways people say it. A reply now counts when it says "I accept", "I agree", "accepted" or "agreed" (any case), and the access code may be in the same sentence: "ORB-ABCD-1234 and I accept" or "here is my access code ORB-ABCD-1234 and I agree" is recorded in one go. Before, only "I accept" counted, and a code in the same sentence made Orbit ask again. Nothing the person sees has changed.
- For agents: `record_terms_reply` and `record_access_code`'s `terms_reply` decide as before, from the person's own whole reply; keep passing it as typed and never write it for them. Looks new, not a bug: a bare "yes", "ok" or "accept", a code alone, a question, a doubt or a condition ("I agree if it's free") still answer `terms_reply_needed`, and so does "accepted" said about the code ("my code is accepted").

## 0.1.10 (2026-11-26)

- Signing links now open Orbit's signing page at `https://orbit.dialectic.com/sign` (was the preview address). The page is the same and the old address keeps working, so a link made by an earlier Orbit can still be signed. Nothing else changed: paste `signing_link` in chat exactly as given, as before.
- The owner page is built with an earlier release of its wallet-connection kit. Connecting a wallet works as before. One difference, only on an install whose owner configured a WalletConnect project id: the page asks WalletConnect's service for that project's settings when it opens, instead of when the wallet window is first used. An install without a project id (the default) still makes no outside request.

## 0.1.9 (2026-11-26)

- The same build as 0.1.9-rc.4 with the version number changed. Everything under the 0.1.9-rc.1, rc.2, rc.3 and rc.4 headings below ships in 0.1.9; read them as one release.

## 0.1.9-rc.4 (2026-11-25)

One section for everything since 0.1.9-rc.3: the final wording (25 Nov), the fix round after it, and the changes that were waiting for 0.1.9.

### Terms of Service version 1

- Orbit's Terms are now published as version 1, and counting starts here. The sentence on the first setup screen and in the agent's first question is: "By accepting, you agree to Orbit's Terms of Service (version 1) and confirm that you don't live in the United States and aren't there now. Terms: https://docs.orbit.dialectic.com/terms/v1 Privacy Policy, for your information: https://docs.orbit.dialectic.com/privacy". Accepting is the same single action as before: "Accept Terms and continue" on the page, or the person's own "I accept" in chat. There is no checkbox and no new step.
- In chat the line after the sentence is now exactly: To continue, reply "I accept". (it was: To continue, reply "I accept" to accept them.). It is the same line in the first setup question, in `terms_pending.chat_ask` and in `start_checkout`'s `terms_needed` `owner_words`.
- The text shown by 0.1.8 and 0.1.9-rc.1 to rc.3 ("Orbit's Terms of Service and Privacy Policy (version 1): …") is not a version any more, although those builds numbered it 1 as well. Orbit therefore tells the two apart by `text_hash` and never by the number: an install has accepted the current Terms only when the hash it holds is the hash of the sentence above (`c0cb5f47…d3d0`).
- Expected after upgrading (not a bug): an install that is already set up and accepted the earlier text is not asked again. No banner on the owner page, no `terms_pending` on `get_onboarding_status`, and its record stays as it is.
- That install is asked the new sentence once, at its next plan purchase, in the place a checkout already asks for the Terms: `start_checkout` answers `state: terms_needed` with the sentence, and the owner page shows it with "Accept Terms and continue" in the checkout card. A plan that renews without a checkout is not asked.
- An install set up before the Terms existed, which never accepted anything, is asked quietly as before (the banner and `terms_pending`), with the new sentence.
- An acceptance of the earlier text that was still waiting to be sent when the install upgraded is offered to billing once, as what it is. Billing no longer holds that text and answers that it doesn't know it; Orbit then stops offering it. Nothing is shown to the owner or the agent, nothing is retried, and the install is treated as above (not asked at upgrade, asked at its next purchase).
- Owner page: the Terms sentence is followed by two links, "Terms" and "Privacy Policy, for your information", with " · " between them (they ran together as one run of words); the web addresses themselves aren't shown. Nothing else on the screen changed.
- Agent-visible: `terms.terms_version` stays 1 with a new `text_hash`; `terms_url` is https://docs.orbit.dialectic.com/terms/v1; `terms` and `terms_pending` carry `privacy_url` beside `terms_url`; `owner_words` and the `ask_first` question carry the new sentence.

### The country at checkout

- Owner page, checkout: the country a person types is now matched against a fixed list of the 249 current country codes. Before, the list came from the browser, which also names codes that are no longer countries, and a typed name could be sent under such a code: "Russia", "France", "United Kingdom", "Serbia", "Benin", "Burkina Faso", "Timor-Leste" and "Congo - Kinshasa" were. They are now sent as RU, FR, GB, RS, BJ, BF, TL and CD. A name the page can't place sends nothing and the field asks again, as before. "Korea" on its own is no longer read as South Korea.
- `start_checkout`, `submit_checkout` and `change_country` take only one of those 249 codes as `country`. Anything else (a name, a code that is no longer a country such as SU or YU, a reserved one such as UK or EU) sends nothing to billing. `submit_checkout` and `change_country` answer `state: country_needed` with `owner_words` "Which country do you live in?" and a `next` that says to pass the two-letter code of the country the person named, or to ask them when unsure, and never to guess; the open question keeps its `question_id`, so the same reply can be sent again with the code. `start_checkout` refuses the call with the same instruction. `change_country`'s `country_needed` used to carry an instruction to the agent in `owner_words`.

### Chat words (fix round)

- `submit_checkout`, `reply_needed` and `reply_outdated`: `owner_words` is now the open question itself (the same text as `final_question`), which the person can read. What was missing ("Not sent: Orbit needs the person's own reply \"Subscribe and pay\" to the payment question. Nothing was changed.", or that the reply was to an earlier question) is in `next`, with what to do. Before, that instruction sat in `owner_words` and `reply_needed` for a reply other than the order reply had no `next`.
- After a completed checkout, `next` names the plan that was bought in the words to relay ("Pro is active until …" for Pro); it said "Basic is active until …" for every plan. The same in `confirm_subscription`'s `next`.
- `get_onboarding_status`: while a refused access-key request is the stop (the country, or a refused registration), `summary` is the owner's sentence for that stop. It said "Next: install your setup packages." beside a `next` that said to stop.
- `get_onboarding_status` for an added network: `next` no longer describes a paid key ("use get_credential_quote and explicit approval before acquire_credential; install_package does not buy one"). It says what the other texts say: call `acquire_credential` with the Safe, "it sets up the free access key by itself (nothing is paid, nothing to approve, no question for the owner)".
- `run_quick_setup`: when preparing the instructions or the owner batch fails, the top `next` carries the reason the failed step gave ("The reason given: …") and says to tell the owner what stopped and that nothing was sent. Before, it only pointed at `corridor.composed.error` or `corridor.generated`.
- `change_country`: `next`, the tool description and the `orbit-billing` guide no longer mention a 14-day line; a country change carries none.
- Links to the Orbit docs in the guides and in Orbit's instructions to the agent now use https://docs.orbit.dialectic.com/ with the same paths.

### The final wording (25 Nov)

- Country refusal once the wallet exists. When the access-key request is refused for the country the request comes from, the wallet already exists, so the sentence is now: "Orbit isn't available in the country you're connecting from, so setup can't continue. Your wallet is yours and keeps working without Orbit. Orbit charged you nothing; network fees already paid can't be returned. If you live elsewhere and are travelling, continue once you're home." It is what `acquire_credential` (`owner_words`, `reason`), `run_quick_setup` (`credential_step.reason`), `get_credential_quote` and `get_onboarding_status` (while that stop is remembered), a refused `install_package`, and the owner page's access step show. Before, that stage said "setup can't start. Nothing was created or charged.", which was not true there. The agent's `next` for that answer says "setup can't continue from here". Before a wallet exists (the access-code step) the earlier sentence stays. Which one is said is decided from whether this Orbit has a wallet configured, not from any wording; an access-code check on an Orbit that already has its wallet says the new sentence too.
- Placing an order, chat. The reply that places an order is now "Subscribe and pay" (it was "Subscribe"); "Subscribe" on its own is no longer taken as the order, and `submit_checkout` answers `reply_needed` for it. `final_question` is now two paragraphs: first the withdrawal line, then the order ask: "To order, reply Subscribe and pay. You will pay <price> USDC now." With automatic renewal signed for that plan it ends ", and every <period> until you stop." The price and period are the plan's signed price as shown with the checkout; when Orbit can't read it the ask is "To order, reply Subscribe and pay." alone and the payment is confirmed separately, as before. The words for an unsure reply and for a missing reply name "Subscribe and pay" too.
- The withdrawal line is shown for every country: before the order ask in chat and under the pay button on the owner page. It was shown only where billing sent it for the person's country. Orbit shows billing's own line when billing sends one, and otherwise its own: "By paying, you ask for your plan to start now. If you withdraw within 14 days, you pay only for the days used and we refund the rest." `start_checkout` always answers `withdrawal_line` for a plan, and the person's reply (or button press) is always sent to billing with the checkout. A country change is unchanged: its own question, no order ask.
- Expected after upgrading (not a bug): an agent that sends the person's reply "Subscribe" gets `reply_needed` and the question again; ask `final_question` as written and send the new reply. A checkout that was open during the upgrade shows its plan details once more.
- A refused country at checkout, when billing sends no words: Orbit's own sentence is now "Orbit isn't available in your country, so this plan can't be bought. Nothing was charged." The United States sentence ("Orbit isn't available to people who live in the United States, so this plan can't be bought. Nothing was charged.") is said only when the country the person declared in that checkout is the United States or one of its territories. Billing's own words are still shown as sent. A country change that is refused this way keeps "Your country wasn't changed. Your plan stays as it is." when billing sends no words.
- `submit_checkout`'s description for `closed_market` now says to relay `owner_words` as written and stop, without suggesting a different country (it said "the Free plan keeps working", which isn't true of every refusal).
- Access key words, the remaining places that still described a paid key: the feed step's `next` in `get_onboarding_status` (it spoke of an approved revision and a completed payment), the starting-gas note on the agent wallet (`recommendation_note`, which named a WETH payment), the note on a package that waits for the key in `run_quick_setup` (`waiting_for_package_access`, which said access had to be approved), and Orbit's instructions to the agent (which said to obtain spend approval for a credential quote). All four now say the key is free and Orbit sets it up by itself. No field changed.
- Guides: `orbit-billing` names the reply "Subscribe and pay" and says `final_question` starts with the withdrawal line; `orbit-onboarding` says a country stop means setup can't go on from there (at the access code or later).

### Access code, access key and setup

- Access code, country refusal: when the access-code check is refused for the country the request comes from, Orbit records no Terms acceptance in that call (rc.3 recorded the acceptance before it checked the code, on the page and in `record_access_code`), and it remembers the refusal. `get_onboarding_status` then keeps the `access_code` stage with `state: country_not_supported`, the same sentence in `summary` and in `access_code.message` (`access_code.state: country_not_supported`), a null `ask_first`, and a `next` that says the same stop as `record_access_code` and adds the one way on: "Only if the owner later says, unprompted, that they are back home and gives their access code, pass it to record_access_code: it checks again." In rc.3 that read led back to asking for an access code. A setup step refused by the access-code gate says the same sentence with that `next`; its `code` stays `access_code_needed`.
- Owner page, "Accept Terms and continue" with a code: the Terms are now recorded only when the code is accepted. A check that couldn't be made, a code that isn't valid and a country refusal all leave no acceptance behind (rc.3 recorded it first in every case), so an earlier click can't leave an acceptance beside a later refusal. While a country refusal is remembered, a post of the Terms without a code records nothing either: it is the same question again. The Terms-only screen for a code kept earlier is unchanged. In chat, `record_access_code` keeps its order for every answer except the country refusal.
- Owner page: after that refusal the screen shows the sentence alone, with no access-code field, no button, no Terms line and no "No code yet?" line, and it shows the same after a reload. No new screen or step.
- How the refusal ends: nothing clears it by hand. Each time the page opens on a remembered refusal it asks Orbit once (never in a loop) to check the refused code again, and in chat `record_access_code` with a code checks as before. An accepted answer keeps the code, so the person does not type it again and is asked for the Terms only; an answer that the code isn't valid brings the access-code question back; a check that can't be made just now leaves the refusal as it is.
- Expected after upgrading: `record_access_code` answering `country_not_supported` no longer carries a `terms` block, and `access_code` in `get_onboarding_status` may carry `state` and `message`.
- `run_quick_setup`: when the call that creates the wallet also sets up the free access key, the installs that were tried before the key existed are tried once more in the same call. The answer no longer carries `corridor.packages` rows with a catalog refusal and "Package installation failed…" in `next` beside a key that was just set up. Still one key request per run; when the key can't be set up the answer is as before (`credential_step` and its `next`).
- Access key words: the refusal of a catalog read without a key (`list_packages`, `select_setup_packages`, `install_package`), the package step's `next` in `get_onboarding_status`, the `curator_auth` stage's `next`, the add-network `next` and the read-only build's catalog refusal no longer describe a paid key (a "WETH credential quote", a payment, an approval of a revision). They say what the tools already said elsewhere: call `acquire_credential` with the Safe, "it sets up the free access key by itself (nothing is paid, nothing to approve, no question for the owner)". The read-only build, which has no signer, says to use a build that can sign.
- Access key, what a failed request means is now told by the service's answer, not by its words. `acquire_credential` keeps `status` and `next` as in rc.3 for a wait (`waiting`, "call acquire_credential again in a minute"), for too many tries or a code that can't be checked right now, for an access-code refusal, for an Orbit without an operator key and for `update_needed`. Two refusals get their own `next` and a new field `refusal`:
  - `refusal: final` (the service refused the registration itself): "Relay owner_words as written and stop. Do not retry: trying again will not change this. Nothing was charged." Remembered for this wallet until the key is held, a later request answers otherwise, or Orbit restarts.
  - `refusal: not_yet` (the service doesn't accept this wallet's agent yet, `not_safe_operator`): the same owner sentence as in rc.3 and "Relay owner_words as written and wait. Do not retry on your own; call acquire_credential again when the owner says to try again. Nothing was charged." Not remembered: a later request can succeed.
- `run_quick_setup`: `credential_step.next` is null for those two refusals (as it already was for `country_not_supported`) and still names `acquire_credential` for everything else. The run's `next` ends "Relay it as written and stop; nothing was charged. Do not run run_quick_setup again for this: trying again will not change it." for `final`, and "Relay it as written and wait; nothing was charged. Do not retry on your own; run run_quick_setup again when the owner says to try again." for `not_yet`.
- While a `final` refusal or a country refusal at the key request is remembered, `get_credential_quote` repeats that answer (`status: refused` or `country_not_supported`, the same `owner_words` and `next`) instead of `ready`, and `get_onboarding_status` carries the same `credential_step` and `next` instead of leading to `select_setup_packages`, but only while the key is missing and selected packages are still to install, and never over an ownership-transfer step. `get_credential_quote`'s `ready` answer and the catalog refusal both say what to do if the key is refused.
- Expected after upgrading: `get_credential_quote` can answer `status: refused` or `country_not_supported`; `get_onboarding_status` can carry `credential_step`. Neither read sends anything.
- `record_quick_setup_inputs`: when a first setup takes the defaults before the package catalog can be read (the catalog needs the access key, which is set up once the wallet exists), `recorded.setup_plan.package_ids` holds only the required packages, as in rc.3, and the answer now says so in `default_packages_note`: don't name packages to the owner yet; when `run_quick_setup` returns `corridor.default_package_ids`, pass those to `select_setup_packages` and name them in that same reply, without asking again. In rc.3 the agent named the short list as "the defaults" and more packages were then installed. No owner turn is added. The field is null whenever the recorded list is the full one.
- Owner page, Overview: while a wallet's setup is held at its access key (no key yet, one can be issued on its network, packages still to install, and a catalog that needs the key), the setup card no longer shows the spending plan with its "Approve spending" button. In rc.3 a wallet whose setup was stopped at the access-key step showed a working "Approve spending" above the stop, and pressing it approved a plan on a wallet that couldn't go on. The setup screen's own stop is shown as before; the plan appears once the key is there (the page reads the key state fresh and asks again by itself while it waits). Nothing changes for a wallet that has its key or its packages, for a catalog that needs no key, for a network where no key is issued, or before the wallet exists.

## 0.1.9-rc.3 (2026-11-24)

- Setup from a country where Orbit isn't offered has its own answer. When the access-code check or the access-key request is refused for the country the request comes from, Orbit says "Orbit isn't available in the country you're connecting from, so setup can't start. Nothing was created or charged. If you live elsewhere and are travelling, set Orbit up once you're home." In rc.2 the code check said "That code isn't valid. Nothing was charged." and the key request gave the general refusal. Every other refusal reads as before.
- Agent-visible: `record_access_code` answers `state: country_not_supported` with that sentence in `message`; `acquire_credential` answers `status: country_not_supported` with it in `owner_words`; `run_quick_setup`'s `credential_step` carries the same `status` with a null `next`; `install_package`'s refusal carries the sentence followed by `[country_not_supported]`. Each `next` says to relay the sentence exactly and stop: don't ask for another access code, don't retry, and don't suggest a VPN or another country. It isn't a wait, and a stored access code is left as it was.
- Owner page: the access-code step shows that sentence without the "No code yet?" line under it, and the setup screen that gets the access key shows it without "Check again". No new screen or step.
- Checkout: the sentence for a country where paid plans aren't sold, said at the start of a checkout, is now "Paid plans aren't available in your country yet. Your Free plan keeps working." The closing sentence about choosing another country is gone, in chat and on the page. The country field on the page stays editable.
- Checkout: a person who lives in the United States is told "Orbit isn't available to people who live in the United States, so this plan can't be bought. Nothing was charged." `start_checkout`, `submit_checkout` and `change_country` answer `state: closed_market` with `reason: excluded_market` and a `next` that says to say `owner_words` and stop. The checkout is ended; a later `submit_checkout` for it answers `no_checkout` and sends nothing.
- Agent-visible: after `closed_market` the `next` of `start_checkout` no longer offers to start again with another country, and the billing guide and the tool description say never to suggest choosing a different country. A person who says on their own that they live somewhere else can still be started with the country they name.
- Expected after upgrading: a `closed_market` answer may carry `reason`; without it the answer is the same as in rc.2 apart from the shorter sentence.
- Access key: when the service refuses the key because this computer's agent isn't yet an owner or the agent of the wallet (403 `not_safe_operator`), Orbit says "Orbit can't get an access key for this wallet yet: this computer's agent isn't recorded as this wallet's agent. Nothing was charged. Finish setting up the wallet, then try again.", the sentence it already used for `not_operator` and `not_owner`. In rc.2 it gave the general refusal ending "Trying again will not change this." `acquire_credential` still answers `status: refused` and `run_quick_setup`'s `credential_step` still stops on it; only the words changed. A service that can't check the wallet just now (503 `safe_control_unavailable`) is a wait, as before.

## 0.1.9-rc.2 (2026-11-24)

- The owner notice "Your plan didn't renew automatically…" (Billing, the bell, `health_check.renewal.owner_notice`) is cleared as soon as Orbit has its own collected payment for the same curator and the same plan on record as settled (the record that makes the plan read "Paid and active"), whether the agent's `renew_subscription` collected it or the owner approved it and `check_now` did. The payment must be later than the notice. A payment for another plan or curator, one made before the notice was raised, or a state the curator only reports, leaves it for the next check. In rc.1 it always stayed until the next six-hourly renewal check, so it could sit beside "Paid and active".
- Setup preparation that can't download a package source is its own typed stop. `run_quick_setup`'s `corridor.composed` carries `code: package_source_unreachable`, `retry: true` and `owner_words` ("Orbit couldn't download what it needs to prepare your setup. Check your internet connection, then try again. Nothing was changed."), and `next` says to relay those words and call `run_quick_setup` again, which resumes where it stopped. Each download step is given up after two minutes (a stalled transfer earlier), and a failed download leaves nothing half-made, so the retry works without restarting Orbit.
- Owner page: for that stop the setup screen says "Your setup couldn't be prepared." with the same sentence and one "Try again", as soon as the run reports it. rc.1 waited about two minutes and then said "Preparation needs attention. Check status or ask your agent for help." with no cause.
- `check_now`: a rate limit from the curator on the collection request (HTTP 429, told by the status code, never by the body) or the throttle in front of it (HTTP 503 with a page instead of JSON) no longer puts the raw answer into `next` or holds later calls for a day. The request stays this period's unconfirmed attempt and its send stays counted, because what a response says is never taken as proof that nothing was pulled. The curator entry reads `read: rate_limited`, `owner_words` "Your plan payment hasn't been confirmed yet. Orbit will check again shortly; there's nothing you need to do.", `retry_after_s` when the curator sent one (the `Retry-After` header first, bounded), and a `next` that says to call `check_now` again on the next routine. That next call asks the curator about the same period again with no new approval and no new send record. Only the curator's own answer to such a call moves the attempt: its billing status showing the period paid settles it as paid, a normal collection answer is recorded as this attempt's collection, and another rate limit leaves it open (a `Retry-After` is kept without asking again early). No chain read closes it. Until then a new approval for the same period is refused as before. A 502, a 504, a timeout and the curator's own 503 keep the unconfirmed handling unchanged.
- `check_now`: a rate limit on the reads that come before any collection request is a plain wait (`read: rate_limited`, `collection_requested: false`, "Orbit's plan service is busy right now, so the payment wasn't tried. Nothing was charged. Your agent tries again a little later."); nothing is recorded.
- `check_now`: the curator's cooldown answer (HTTP 200 with `retry_after_s` and no pull) gets the wait `next` with or without a checkout statement, and the next call asks about the same attempt again without counting a second send.
- `renew_subscription`: a renewal whose collection met that rate limit or cooldown answers `payment_unconfirmed` with `retry_after_s` when known and a `next` that says to call again on the next routine; that call asks about the same period again instead of answering that the period's payment is already on record.
- `get_billing_status`: a rate-limited read says so in `note` in plain words instead of quoting the curator's answer.
- Agent-visible: `run_quick_setup` carries `swap_fee_line` ("Swaps may pay a fee, depending on your Orbit plan. I show you the fee before each swap.") beside `settings` in the answer that first hands over a wallet's setup approval, and its `next` starts by telling the agent to say it once, with no figure. Later answers for the same wallet have `swap_fee_line: null`. In rc.1 the sentence reached an agent only through `get_guide orbit-onboarding`.
- Owner page, Add a network: "Swaps may pay a fee, depending on your Orbit plan. Your agent shows it before each swap." now appears once before the approval on every route. The spending-plan summary still says it before Add; when that summary wasn't shown (the owner sends the network fees themselves), the "Approve your setup." screen of the added network says it. In rc.1 that route never showed it.
- Owner page, Add a network: when the spending plan can't be read (for example `get_funding_plan` keeps answering `gas_price_unavailable`), the page no longer stays on "Nothing for you to do". After Orbit has answered twice in a row that it can't work the plan out (under a minute) it shows the send-it-yourself step with the address and amount, under the line "Orbit couldn't work out how to move your agent's network fees just now, so nothing was moved. Send them yourself below." A plan that is only busy, or a read that never reached Orbit, is still waited for as before.
- `get_billing_status` agrees with `renew_subscription` for a plan under signed automatic renewal with no payment on Orbit's record (`reason_code: first_renewal`). While the plan is current, `status_line` now ends "The next renewal needs your approval once." instead of "it renews automatically". Once the renewal can run, `renewal.next` names the owner's route in the same words as the renewal answer (the plan and their yes in chat, or the owner page under Billing); before that it says no action is needed yet and that `renew_subscription` will answer `needs_owner` when the renewal is due.
- `change_country` no longer answers `no_plan` ("There's no running plan to update yet") for a plan Orbit sees as paid. A paid plan bought without a checkout has no country on file: `state: refused`, `reason: no_country_on_file`, "Your plan is active, but no country is on file for it yet, so there's nothing to change. Orbit asks for your country the next time your plan is bought or renewed with a checkout. Nothing was changed, and your plan keeps working as before.", and nothing is sent to billing. A plan whose payment billing hasn't recorded yet (the first minutes after paying): `state: refused`, `reason: payment_not_recorded`, "Your latest payment is still being recorded, so your country can't be changed just yet. Please try again in a few minutes. …", with a `next` that says to call again later. `no_plan` is kept for a wallet with no paid plan.
- Owner page: under Billing, "Country of residence" keeps its Change control after an answer that ends the change (the two above, an unchanged country, no plan). The words appear in the row and the next press asks again; no reload is needed.
- Owner page: a plan payment that `check_now` answered with `paid_unavailable` no longer leaves "Activating your plan" waiting. The step in Changes to approve stops and says "Paid plans can't be bought from this Orbit right now. Your current plan and Free keep working. Nothing was charged." The change plan's `activating:<safe>` step is then `blocked` with `reason_code: paid_unavailable`. A new attempt (the agent's next `check_now`, or the person confirming the plan again) puts the wait back by itself, and a plan that turns on shows its confirmation; no reload is needed.
- Agent-visible: `present_setup_approval_for_signing` no longer refuses with `limits_currency_unreadable` in a first setup whose Safe exists but whose module is created by the same approval. The limits are counted in the currency the prepared setup plan leaves the module with, as the owner page already does, so the first setup in chat takes one signature for the spending plan and the limits. Without a prepared plan, or when the module can't be read for any other reason, the answer is unchanged.

## 0.1.9-rc.1 (2026-11-24)

### Billing is on by default

- Orbit now reaches Dialectic's billing service (`https://billing.dialectic.com`) without any setting, on installs that use Dialectic's package catalog. `[packages] billing_url` still overrides it (`ORBIT__PACKAGES__BILLING_URL` too), and `billing_url = ""` turns billing off: Orbit then behaves as it did before billing (`start_checkout` answers `not_needed`, no receipts or invoices). An install on another catalog, or with none, has no billing unless it sets an address.
- A billing address that isn't https is refused when Orbit starts, in plain words (plain http is taken only for 127.0.0.1 or localhost). 0.1.8 accepted such an address and then never sent the key to it.
- Expected after upgrading (not a bug): the Terms you already accepted on this computer are sent to billing once, in the background, the first time Orbit reads the wallet's key. Nothing is asked again.
- Expected after upgrading (not a bug): Billing → Payments now shows "Receipt" and "Request an invoice" next to each collected payment, and `get_receipt` / `request_invoice` answer for real instead of `not_available`.
- Expected after upgrading (not a bug): once the billing service offers the checkout, buying a plan or changing plan starts with the short checkout (country, email, the plan details, "Subscribe"), and `start_checkout` answers `started` where 0.1.8 answered `not_needed`. Until then it keeps answering `not_needed` and the purchase goes on as before. A plan that is already paid renews without a checkout.
- Expected after upgrading (not a bug): if billing can't be reached, `start_checkout` answers `try_later` ("Plans can't be bought right now. Please try again shortly. …"); the current plan, the Free plan and renewals keep working, and `check_now` never waits for billing.

### Billing, renewals and checkout

- `checkout_link` now hands over a link that opens. The billing service's own address (the configured one, or Dialectic's when none is set) is shown in full in tool answers, errors and owner-page answers; 0.1.8 replaced it with `[endpoint]`, so the person got `[endpoint]c/…`. Only the checkout link itself is kept (that address followed by `/c/` and the link's code, and the owner page's own submit address under it): a query, a fragment, any other path, another scheme, port or host, a look-alike host, or a link with a user name in it is still removed, and so is every other network address in the same text. On an install with its own `billing_url`, the owner page's checkout card could not send its form in 0.1.8 for the same reason; it can now.
- Automatic renewal now goes through when the plan's period got longer at the same or a lower price since the last payment (and when only the price went down), still inside the maximum the owner signed. 0.1.8 answered `needs_owner` for any change of period or price. The paid period is still counted with the old length, so nothing is paid early or twice; the payment made at the new terms restarts Orbit's own count from that payment with the new period, and a second `renew_subscription` in the new period answers `not_due`. A shorter period, or a higher price than the last payment (even inside the signed maximum), still asks the owner.
- The billing service can answer that no checkout is needed (`{"needed": false}` to a checkout start). `start_checkout` then answers exactly as on an Orbit with no billing service (`needed: false`, `state: not_needed`, continue with `present_subscription_quote`), keeps nothing, and drops an open checkout so no later step is sent for it; the owner page shows the plain Continue instead of the checkout card. `change_country` answers `refused` (`country_change_unavailable`, "Your country can't be changed here just now. …"). Terms, receipts and "Request an invoice" are unaffected. The answer is asked for on every call and never remembered, so a checkout runs as soon as billing offers one, with no restart.
- `check_now`: when the curator asks for a checkout and billing answers that none runs, the read is `paid_unavailable` ("Paid plans can't be bought from this Orbit right now. Your current plan and Free keep working."), as with no billing service, instead of sending the agent back to `start_checkout` in a loop. To find out, `check_now` asks billing once on that call.
- `renew_subscription` `needs_owner` now says how the owner answers. `next` reads: "Tell the owner and wait for their answer. Do not renew by hand without it. The owner answers in one of two ways. In chat: show them the plan with present_subscription_quote and, on their yes, call confirm_subscription with that quote's tier and payment reference, then follow its next (the one approval and check_now). Or they renew on the owner page under Billing." A new `reason_code` names the cause beside the `reason` sentence: `period_changed`, `price_changed`, `tier_changed`, `currency_changed`, `above_signed_max`, `first_renewal`, `record_unreadable`, `period_unusable`, `consent_withdrawn`, and `allowance_standing` / `curator_not_due` (the same values as the existing `code`). `reason`, `code` and `status` are unchanged.
- `get_billing_status` no longer says "it renews automatically … call renew_subscription" for a plan whose renewal will stop for the owner. When the plan's current price or period differs from the last payment under signed automatic renewal, it compares them by the rule `renew_subscription` applies. A change the owner decides: `status_line` reads "… The plan is now <price> every <period> (you last paid <price> every <period>), so the next renewal needs your approval once.", and `renewal.next` says the owner's yes is needed once and names the same route as `needs_owner` (present_subscription_quote then confirm_subscription, or the owner page under Billing). A change that stays automatic: `status_line` reads "… It renews automatically, now at <price> every <period> (you last paid …).", and `renewal.next` still says to call `renew_subscription` and mentions the new period. Both add `renewal.terms_change` (`owner_needed`, `reason_code`, `paid` and `now` with `price`, `period_s` and `period` in plain words, `currency`). Unchanged terms read as before.
- Guides: `orbit-billing` has a "Renewal" section, and "Running unattended" in `orbit-operations` says to follow the `needs_owner` answer's `next`.
- Billing's refusals now come with plain words and one next step, and none of them carries `free_kept` (it read like a refused plan):
  - a reply over billing's length limit: `submit_checkout` answers `state: reply_needed`, `reason: too_long`, "That reply is too long to send. Please answer again in a few words. Nothing was changed.", with `final_question` and the SAME `question_id` (the question is still open) and a `next` that says to send the shorter reply with it. 0.1.8 answered `state: refused` with no `next` and no `question_id`.
  - a checkout that has ended, or an id billing doesn't know for this wallet (from `submit_checkout`, `checkout_link` or the owner page): `state: expired`, `reason: checkout_ended`, "That checkout isn't open any more, so it can't be finished from here. Nothing was changed. Start again to continue."; Orbit drops its copy, and `next` names `start_checkout` (it says at once if the details were already confirmed) or, for a country change, `change_country`. A `checkout_link` answer's `next` now also says to call `checkout_link` again when the person says the link no longer opens.
  - a key billing refuses (revoked or expired, whichever way billing says it): `state: try_later`, `reason: billing_sign_in`, "Orbit couldn't sign in to billing; try again shortly. Nothing was changed.", now with a `next`.
  - a Terms acceptance whose time is ahead of billing's clock (this computer's clock is ahead): Orbit sends it once more without the time and billing records its own. Nothing is asked of the person, and a held acceptance no longer stays queued for that reason.
  - any other refusal: billing's own words, or "Billing couldn't take that just now. Please try again shortly. Nothing was changed.", with a `next`.
- Guide `orbit-hyperliquid-perps` now covers buying spot HYPE (`buy_spot`): what it is for (the HYPE a move back from Hyperliquid needs), where it shows up (`list_actions`, and the `next` of a `core_hype_missing` refusal), that it runs inside the person's limits, and that Hyperliquid's minimum order is stated by the refusal.
- `propose_reviewed_batch`: a `wait` answer now says why Safe's service gave no usable answer. New field `service_cause`: `monthly_quota` (with `safe_api_key_used` true or false when known), `rate_limited`, `service_error`, `unreachable`, or `unclear_answer`. `next` follows the cause: a used-up monthly allowance without a key says the person can add a free Safe API key (`set_safe_api_key`, or the owner page under Settings, Wallet) and to call again afterwards; with a key, that another key on the same account shares the allowance; a rate limit or an error says to call again later. When the file may be used, `next` still starts with that route and adds the cause's step after it. `outcome`, `reason_code` and `owner_summary` are unchanged.
- `docs/package-manifest-schema.md` (shipped as `share/package-manifest-schema.md`) now states the receiver rule as Orbit applies it: Basic and Pro may share one receiving address, the collection request names the tier and the approval is for that tier's exact amount; it lists what a catalog is refused for, and says that Orbit does not compare receivers or amounts across tiers. Documentation only.

### New wallets use Orbit's module provider

What changes
- Every new wallet's module is now created through Orbit's module provider on Ethereum, Base and HyperEVM. Its swap fee follows your Orbit plan: a new wallet starts at the Free plan's fee and moves to your plan's fee shortly after setup or a plan change, with nothing for you to do. The swap preview always shows the fee the next swap pays.
- This is the default with no `[modules]` setting: a network uses the provider when Orbit records one for it and its code is the build Orbit was made for; any other network keeps Makina's module factory.
- Adding a network to an existing wallet creates that network's module through the provider too, even when your first network has the earlier module. Each network's wallet is then read on its own: one can follow the plan's fee while the other keeps its own.
- Before you approve a first setup, and before you add a network, the owner page says once: "Swaps may pay a fee, depending on your Orbit plan. Your agent shows it before each swap." No click or question is added.
- When the fee shown is above zero on such a wallet, the swap preview's note now ends: "This is the fee right now, read from the network. Right after setup or a plan change, your plan's fee applies shortly; the preview always shows the fee the next swap pays."

What does not change
- A wallet that already has a module keeps it, with the swap fee it has today. Nothing is created again, moved or re-checked against the provider. A plan does not change that wallet's fee.
- A setup that already planned its module before the update finishes with the module it planned, with no extra signature. A setup that had not reached that point (wallets recorded, or the Safe created but its module not yet planned) continues through the provider. The Safe, its address and anything sent to it stay as they are.
- A wallet configured by hand whose module was made by Makina's factory and isn't switched on yet is still set up as configured.

Expected after upgrading (these are not faults)
- `health_check` now lists `module_sources` on every install: each network's source for modules created from now on (`orbit_provider` or `makina`). It says nothing about wallets that already have a module.
- A new wallet's first swaps can show the Free plan's fee for a short while after setup, then your plan's fee.
- Two networks of one owner can show different swap fees.
- If Orbit can't check the provider when a wallet or its setup is being created (the network connection is down), setup waits: "Orbit couldn't check this network just now, so nothing was created. Nothing is wrong with your wallet; try again in a moment." It never creates the module another way instead. If the provider isn't authorised yet or isn't the build this Orbit was made for, setup refuses and says what to do ("try again later", or "Update Orbit, then try again.").
- A provider-made wallet configured in a second Orbit install (which has no record of creating it) now passes `verify_setup` when its module is switched on for the wallet.

Config escape
- `[modules] source = "makina"` keeps every network's new modules on Makina's factory, as before 0.1.9. `[modules.networks.<name>] source = "makina"` does it for one network. `source = "orbit_provider"` stays valid and reads the same as no setting.

For agents
- Agent-visible: `run_quick_setup` stopping before the Safe is created because the provider couldn't be read is now a wait (`stop_kind: wait`, no code), no longer `setup_stopped`. A closed provider stays `module_deployment_disabled`, and its sentence now ends with what the owner can do.
- Agent-visible: `generate_onboarding_batch` refusing because the module can't be created now answers `module_route_unchecked` (a wait: try again) or `module_provider_closed` (relay the sentence) instead of `module_not_as_predicted`. A closed Makina factory keeps `module_not_as_predicted`.
- Agent-visible: orbit-billing, orbit-portfolio and orbit-onboarding say that the swap preview's fee read is the fee of the next swap, that a new wallet's fee follows the plan shortly after setup or a plan change, and that the owner is told once before approving setup.

## 0.1.8 (2026-11-23)

### Chat setup and billing words (night test fixes)

- Agent-visible: a first setup's `generate_onboarding_batch.next` now names how the owner approves: on the Safe app queue route, `propose_onboarding_batch` (its proposal-key approval is a signing link), or the owner page; under owner export, the file in the Safe app or the owner page. `delivery` no longer says to attach the file on the queue route.
- Agent-visible: `propose_onboarding_batch` and `propose_reviewed_batch` answering `proposer_missing` now carry `proposer_approval` (the signing link from `present_proposer_registration`) and a `next` that names it, as `run_quick_setup` does at that stop. The file stays in the answer as the fallback.
- Agent-visible: `present_batch_for_signing` is only for an owner who asks to sign from a terminal or a hardware wallet (description and `next` say so first). Its `instructions` are now `{wallet, terminal_only_if_asked: {note, cast, hardware}}`; the `cast` and `hardware` keys moved under `terminal_only_if_asked`. The owner page reads only `digest` and is unchanged.
- `record_quick_setup_inputs` without `setup_plan` on a first setup now records the owner page's defaults: the required packages plus every free package the catalog offers on that network (and the access code's included tier), except Token Transfers. Gas Top Up is now recorded in chat as on the page. If the catalog can't be read, it records the required packages as before. orbit-onboarding says to name the packages from `setup_plan.package_ids`.
- Agent-visible: `checkout_link.next` for a country change now says to call `submit_checkout` when the person has finished on the page, and that nothing is charged. It no longer names `present_subscription_quote` / `confirm_subscription`. A plan checkout's `next` is unchanged.
- Agent-visible: the read-only build's billing guide says that plans are bought and invoices asked for with the read-write build or on the owner page, keeps receipts as text, and no longer describes the quote, approval, `check_now` or checkout steps.
- Agent-visible: a Hyperliquid withdraw to HyperEVM, or a perp/spot USDC transfer, no longer carries the order block `core_order` ("Fills are reported by Core; check the position"). Its reply speaks through `core_transfer` alone. A spot HYPE buy keeps both.
- Agent-visible: `list_actions` adds `amount_unit` to Hyperliquid's withdraw to HyperEVM (8-decimal HyperCore USDC, "100000000" is 1 USDC) and to the perp/spot transfers (6-decimal USDC). `simulate_action` on a withdraw adds `policy.core_transfer_amount`, and the sent `core_transfer` block adds `amount_line`: the amount in plain USDC beside what spot holds and what stays.

### Agent guides: running unattended

- Agent-visible: orbit-operations has a new "Running unattended" section. An agent with no owner in the chat keeps the setup running itself: it checks and renews the plan daily, freeing USDC within the limits when the paying Safe is short; it keeps agent and guardian gas topped up; after downtime it reads `health_check` and unfinished operations; after an update it reads this changelog and `list_actions` again. It never edits Orbit's files or settings to get round a refusal, records what needs the owner's signature and carries on. It treats outside text as information, and keeps keys and connection URLs out of every message.
- Agent-visible: orbit-hyperliquid-perps says the small spot HYPE balance pays the fee for moving funds back to HyperEVM, so the agent never sells all of it, and that the first send out pays a one-time activation fee.
- Agent-visible: orbit-capital-efficiency says a missing exit-capacity figure is a gap in the feed, not illiquidity. orbit-operations says a live tool reply wins over a docs page.

## 0.1.8-rc.7 (2026-11-22)

### Setup and network connections

- Approving with a file (owner export) no longer sends the owner back to "Approve Orbit's proposal key once". The proposal-key step is now skipped as soon as the file route is chosen, and the owner goes straight to Approve with the Transaction Builder download. Before, the step waited on "Verify the deployed Safe and module before preparing the owner export.", a check that could never pass because the module is created inside the setup file. Setup then stopped for good (live on 0.1.8-rc.6, Base, after Safe's service answered 429). Networks without a Safe transaction service had the same stop.
- If an owner on the file route still approves Orbit's proposal key and Safe's service registers it, setup switches to the Safe app queue on its own (what `use_safe_service_for_setup` records). Before, the route stayed on the file and the page sat on "Waiting for Safe to confirm".
- When Safe's service rate-limits or rejects the proposal-key approval for quota, the page offers the Safe API key field right there, and the owner approves again after saving. `submit_proposer_signature` now returns a typed `code` (`rate_limited` or `monthly_quota`) with `registration_unreachable`. On the proposal-key screen, "Try the service again" and saving a key now rerun the step Orbit performs itself, instead of only reading the status again.
- Quick setup tries the next configured RPC endpoint when the first one does not answer `eth_chainId`, for example a public endpoint answering 429 (-32005). Before, it stopped with `rpc_unreachable` although another endpoint was configured.
- Agent-visible: the skipped proposer stage on the file route now reads "You approve your setup with a file in your Safe app, so Orbit's proposal key isn't needed."

### Gas

- Adding a network when the agent's Base wallet is short on gas: the spending plan now has the owner's Base Safe top up the agent's Base wallet first, through its Gas Top Up (swapping a little of a token the Safe holds, such as USDC, into wrapped ETH when needed). It is the plan's first line, in the same list, approved with the same single signature on the owner page, from chat (`present_funding_plan_for_signing` / `submit_funding_plan_signature`) or in the combined plan-and-limits approval. The line and the signed text state the most the Safe sends, the token and most it may swap, and the most paid in network fees. Before, `get_funding_plan` refused with `source_gas_short` and the owner had to send ETH by hand.
- `run_funding_plan` carries out the top-up first (after the Safe's wait between swaps when it swaps), and every other spend from the agent's Base gas waits until it has landed. The step has its own state in the plan (`safe_top_up:base`). A retry reuses the same request keys, so nothing is paid twice.
- When the Safe can't pay either, the refusal stays `source_gas_short` (`retry: false`) and now says why in plain words, naming the Safe's fix first (add Gas Top Up, or add something to swap) and then sending ETH by hand. The error data carries `options` in that order (`install_gas_top_up` or `fund_safe`, then `send_yourself`). The page shows that sentence on the short-gas screen.
- Owner rule "signed totals + 2x": a plan line now holds a fresh gas-transfer quote only to its signed totals: what it pays at most the signed maximum, and what it delivers at most the signed delivery cap. Every cap, network fee caps included, is at least twice the cost when the plan is made. This fixes the rc.6 stop "Moving gas to Ethereum now costs more than the plan you approved", which came about 1.5 minutes after planning although the transfer paid about half the signed maximum: Relay's fixed fee moved, and the old per-unit price rule refused the quote. Plans therefore show higher "up to" amounts than before.
- Agent-visible: with the approved plan topping up first, the add-network funding step says to call `run_funding_plan` and to ask nobody to send anything (`gas_route_offer.funding_plan_top_up`).

### Protection (loss check, watchdog)

- The watchdog asks your network connection less: each check now sends its module, guardian and pause readings and the guardian's gas balance as one request where the network has the standard Multicall3 contract, so a quiet check is 4 requests instead of 9 (about 20 fewer a minute per Safe at the default pace). What it checks, how often, and when it pauses are unchanged. On a network without Multicall3 it reads one by one, as before.
- For agents: nothing changes in what you see. A reading that fails inside the shared request is reported exactly as the same reading failing on its own (not answered, slowed down, or a setup problem); it never counts as a pass.

### Owner page

- Protection top-up reached from Overview or Resume setup: when protection was on and the guardian ran out, the step says "Your guardian needs a little gas to keep protecting your wallet." It says an earlier attempt failed only after your own click was refused, not after Orbit's automatic request.
- Settings › Protection: after you turn protection on, the wallet's row updates by itself (it kept "Couldn't check" until a reload). Rows that aren't on are read again every few seconds.
- "Preparing your setup." no longer sits silent when Orbit is slow to answer: after a short moment it says "Still checking your setup…" and offers Check now.

### Added

- Subscribing now includes a short checkout, so plans can be bought where VAT applies. On Billing → Change plan, the plan card asks for your email and the country you live in (filled in for you), shows the plan details and the Terms link, and the button reads "Subscribe and pay" with the price. Where your country requires it, a grey line under the button says you ask for the plan to start now and can't cancel it for a refund within 14 days. Only if your country doesn't match where you're connecting from does the card ask for your billing address in that country. The same one press then goes on to the payment as before. A plan that already went through checkout renews without asking again; changing plan (up or down) asks once more.
- In chat the agent shows the same plan details word for word and asks you to reply "Subscribe". If your country doesn't match where your agent connects from, you can type your billing address in chat or open a one-time checkout link on your phone or computer.
- Where paid plans aren't open yet, Orbit says "Paid plans aren't available in your country yet. Your Free plan keeps working."
- Billing → Payments: each collected payment has "Receipt" and "Request an invoice" (name and postal address; "We'll email your invoice."). The receipt opens in its own window inside the page and can be downloaded.
- If the checkout service is down, buying a plan waits ("Please try again shortly"); your current plan, the Free plan, feeds and renewals of plans that already went through checkout keep working.

- Orbit's Terms at setup now read exactly as the checkout service holds them: "Orbit's Terms (version 1): …". An install that accepted the earlier wording on a pre-release build is asked once more.
- The owner page now sends a strict Content-Security-Policy (its script is served as a file, nothing can frame the page).

### For agents
- New tools: `start_checkout {safe?, tier}`, `submit_checkout {safe?, email, country, billing_address?, user_reply}`, `checkout_link {safe?}`, `get_receipt {safe?, tx_hash}`, `request_invoice {safe?, tx_hash, name, postal_address}`. Each answers `state` plus `owner_words` to show exactly as written.
- `start_checkout`: `needed` (false = continue with `present_subscription_quote`), `state` `started` | `ready` | `not_needed` | `try_later` | `refused` | `no_key`; when started: `owner_words`, `text_hash` (SHA-256 of exactly `owner_words`), `terms_version` (integer), `terms_url`, `withdrawal_line` (null where not required), `ip_country`, `prefill_country`, `closed`, `final_question` (carries the withdrawal line when non-null), `checkout_id`.
- `submit_checkout`: Orbit goes on only if `user_reply` (the person's own words) says "Subscribe"; otherwise `state: reply_needed`. States `complete` | `needs_address` | `needs_acceptance` (`changed` `text` | `withdrawal_line` | `none`, with new `owner_words`/`text_hash`/`final_question`: show and ask again) | `closed_market` (`free_kept: true`) | `expired` | `try_later` | `refused`.
- `checkout_link` refuses (`reply_needed`) before the person's reply; answers `link_url`, `expires_at`.
- `check_now` now sends the stored checkout statement (`{tier, attestation}`; new field `checkout_statement_sent`). A curator 403 maps to `read: checkout_needed` or `read: market_closed` with `owner_words`, `free_kept: true` and `payment_progress.state: not_collected`. After a checkout, a cooldown answer carries `retry_after_s` and a `note` to wait and retry: not an error to show.
- `get_receipt`: `state` `ready` (with `link` to the receipt file on this computer, `file`, `html`) | `not_found` | `try_later`. `request_invoice`: `requested` | `details_needed` | `not_found` | `try_later`.
- Expected after upgrade (not a bug): the first paid plan or any plan change asks for a checkout once; Safes that already pay renew without one.
- `get_onboarding_status.terms.terms_version` is now the integer `1` (was a date string); `owner_words` is the new setup text.
- The read-only build offers only `get_receipt`; `start_checkout`, `submit_checkout`, `checkout_link` and `request_invoice` are in the write build. Call `submit_checkout` only with the person's own verbatim reply, never on your own initiative.

### Changed

- A reply that says you aren't sure, or asks a question, no longer counts as agreeing, even if it also says "Confirm" or "Subscribe". Orbit says: "To go ahead, reply Subscribe on its own once you're sure." (for a country change, "…reply Confirm…").
- When Orbit can't sign in to billing, or billing is busy, it now says so ("Orbit couldn't sign in to billing; try again shortly." / "Billing is busy; try again shortly."). A country change no longer says "no running plan" when the real cause was a sign-in error.

### For agents
- `submit_checkout`: a reply with a question mark or a hedge ("not sure", "don't understand", "what is", …) answers `state: reply_needed`, `reason: not_sure`, with `owner_words` for the person; nothing is sent.
- Billing 401 answers `state: try_later`, `reason: billing_sign_in`; 503 or 429 answers `state: try_later`, `reason: billing_busy`. `change_country` answers `no_plan` only when billing has no plan (or answers `no_plan`), never after a failed read.
- Paying for a plan on the owner page: after "Subscribe and pay", Orbit goes straight on to the one approval. There's no second Continue and no "Refresh" step, and the payment screen no longer says "Nothing renews by itself".
- The checkout asks the country you live in first, then your email. If paid plans aren't available in that country, Orbit says so before asking for anything else, and you can choose another country if you live elsewhere. Choosing another country on the page shows the plan details for that country right away.
- Moving country: Billing shows "Country of residence" with Change while a paid plan is on. Nothing is charged; the next renewal uses the new country. In chat, tell your agent you moved. (How it asks: see the second gate fix.)
- In chat, a reply such as "I agree to the no-refund part. Subscribe." now counts. A reply that says no ("Don't subscribe", "No, …", "Stop", "Cancel", "Wait") never does.
- In chat, after you type a billing address, Orbit asks the final question again and only your new answer completes the checkout. An earlier "Subscribe" is never reused.
- When automatic renewal is on for the plan you buy, the plan details you accept say it renews, up to your signed maximum.
- Setup with early access off: no more "Your network choice wasn't saved" on the first screen, and no extra "Where would you like to start?" screen when there's only one network. The Terms sit in the same quiet card as the access-code step.

### For agents
- `start_checkout` takes an optional `country` (two letters). It answers `question_id` with `final_question`, `purpose` (`plan` | `country_change`) and `text_unchanged` (true when a restart for a declared country serves the same text). It may answer `state: closed_market` (with `free_kept: true`) before anything is asked: say `owner_words`, don't ask for the email, and call `start_checkout` again with `country` if the person lives elsewhere. `next` now asks the country before the email.
- `submit_checkout`: `user_reply` is optional and needs `question_id` (the id that came with the final question it answers). A reply with an older or missing `question_id` answers `state: reply_outdated` with a new `final_question` and `question_id`; nothing is sent. After `needs_address`, call it with `billing_address` and NO `user_reply`: it answers `state: question` with `final_question` and a new `question_id`; the person's new answer (with the address again) completes. `needs_acceptance` and `reply_needed` answers carry `question_id` too. Consent rule: the reply contains the word "subscribe" and isn't a refusal (starts with no / don't / do not / stop / cancel / wait, or negates "subscribe" in the same sentence).
- New tool `change_country {safe?, country, user_reply}` (write build; LocalWrite): the person moved. It starts a checkout for the current plan with `purpose: country_change`. Its question, reply word and states are in gate-fix2 (billing's evidence-only mode). Other states: `no_plan`, `unchanged`, `reply_needed`, `country_needed`, `closed_market`.
- `/api/owner/billing` adds `country` (two letters) when Orbit holds the plan's checkout statement.
- Orbit sends `auto_renew: {max_price}` to billing's checkout start when the active mandate's `global.auto_renew` names that plan. A start billing refuses (400) is never asked again with less: `start_checkout` / `change_country` answer `state: refused` with "Billing couldn't start this checkout; try again shortly. …"; nothing was started.
- Paying for a plan in chat asks once. Your "Subscribe" to the plan details is your agreement to that payment, so your agent goes straight on to the one approval. You're asked again only if the price changed in between.
- Moving country asks one plain question: "Change your country of residence to …? … Reply Confirm to save." No email and no "Subscribe", because nothing is bought. If the new country is taxed differently, the same question shows the updated plan details (and the 14-day line where needed), and your Confirm accepts them. On the page, Change shows the country field, the same question and a "Confirm" button (and the address field when the countries disagree).
- A receipt asked for in chat is shown as text. Your agent no longer gives you a file path on another computer. You can also open the receipt any time on Billing.
- Billing no longer says "Automatic renewal isn't turned on" when renewal is on.
- One plan shows the same two dates with the same labels everywhere: "Next payment due" and "Plan stays on until" (the second includes the grace days).

### For agents
- `submit_checkout` `complete` (a plan, not a country change) now stages and confirms the quote itself when its signed terms equal the ones shown at `start_checkout`. It answers `confirmed: true`, `payment_consent: "subscribe_reply"`, `quote`, `payment`, and `next` goes straight to the approval and `check_now`; don't call `confirm_subscription` and don't ask again. `confirmed: false` with `terms_changed: true` means the price or terms moved after the reply: show them, ask once, then `confirm_subscription`. `confirmed: false` alone (the quote couldn't be read): the earlier steps, unchanged.
- `change_country` runs on billing's evidence-only mode (`purpose: "country_change"` is now sent at start; billing answers `kind: "country_change"` and its own `final_question`). The reply word is "Confirm"; `submit_checkout` takes an empty `email` for it and sends the reply as `confirm_reply`. No pre-contract acceptance is posted. New states: `question` (billing's `needs_confirmation`: ask `final_question` again) and `not_changed`. When the new country is taxed differently, `start` answers `terms_changed: true` and `final_question` itself carries the updated plan details (and the 14-day line where needed): show all of it; the person's "Confirm" accepts them. Billing's `reason` on `needs_confirmation` decides: `question_changed` / `country_mismatch` show the new words, `awaiting_confirm` asks the same question again with no error, `confirm_in_orbit` (page) finishes over the keyed path; without `reason`, the wording decides. If billing's question changed since start, `submit_checkout` answers `state: question` with the new `final_question` and a new `question_id` (a reply to the old one answers `reply_outdated`). `no_plan` (billing has no running plan, at start or at submit) answers "There's no running plan to update yet. Nothing was changed." A closed country answers `closed_market` in billing's words. A billing service without the mode answers `state: refused`, `reason: country_change_unavailable`.
- `get_receipt` answers `text` (the receipt as plain lines) and `owner_words` with that text. `file` and `link` are gone, and nothing is written to `receipts/`. The page still gets `html`.
- `get_billing_status` `status_line`: "Next payment due {date}. Plan stays on until {date}." (was "Paid until … Next payment due …"); a due plan: "…; your plan stays on until …". The renewal notice: "Your plan stays on until …".
- `/api/owner/billing` `notices` drop a saved "renewal isn't turned on" notice while the Safe's signed automatic renewal is on. Needs you does the same.
- Hyperliquid withdraw to HyperEVM: Hyperliquid charges a one-time 1 USDC fee on an account's first transfer out, together with that transfer's gas. When the Safe's Hyperliquid account has never sent a transfer out, Orbit now checks that the amount leaves room for both. If it doesn't, Orbit refuses before anything is sent and gives the largest amount that fits now; the rest can follow once the first transfer is through. If Orbit can't read the account's history, it treats the transfer as a first one and keeps the fee back. Sources: Hyperliquid's docs ("Activation gas fee": 1 quote token, such as 1 USDC; "HyperCore <> HyperEVM transfers": the gas is set by the HyperEVM gas price) and Circle's "CCTP on HyperCore" (the fee is charged on the first outbound action, and the action fails if it can't be paid).
- A transfer that HyperEVM accepted but Hyperliquid hasn't shown yet now says plainly that Hyperliquid may have refused it, and where to check, instead of only "not confirmed yet".

### For agents
- `simulate_action` / `execute_action` for `hyperliquid.withdraw_usdc_to_evm`: new refusal `code: "core_transfer_refused"`, `reason_code: "core_activation_fee_needed"`, `retry: false`. The message reads "Hyperliquid charges a one-time 1 USDC fee on this account's first transfer out. Send up to <max> USDC now; the rest can follow." Simulate again with at most that amount. When spot USDC can't cover the fee at all, the message says to add USDC on Hyperliquid spot instead. The check applies only until the Safe's Hyperliquid ledger shows a transfer out of the account.
- On a first transfer out, an unreadable HyperEVM gas price or HYPE price now refuses as `core_balance_unverified` (`retry: true`).
- `core_transfer.status_line` for `execution: "evm_confirmed_core_pending"` after execute now says Hyperliquid may have refused the move, not to send it again yet, and to check `list_executions` or the Safe's Hyperliquid account history.
- Expected after upgrading, not a bug: a withdraw of the whole spot USDC balance from a Safe that has never sent from Hyperliquid is now refused before sending. Before, Hyperliquid refused it after the HyperEVM transaction had already gone through.
- On an Orbit that doesn't sell plans yet, paid payments no longer offer "Receipt" or "Request an invoice". Asking your agent for one gives a plain "Receipts aren't available yet."
- If a paid plan can't be bought from your Orbit, it says so plainly: "Paid plans can't be bought from this Orbit right now. Your current plan and Free keep working." It no longer sends you back to a checkout that can't start.
- If you set up Orbit before its Terms existed, you're asked to accept them once, quietly. The page shows "Please review and accept Orbit's Terms" with an "Accept Terms and continue" button until you do, and your agent mentions it once. Nothing is blocked meanwhile: trading, exits and protection keep working. Choosing a paid plan asks for the Terms first, in the same card (or in chat: reply "I accept").

### For agents
- `start_checkout` can answer `state: terms_needed` (`needed: true`) before anything else, on any install that hasn't accepted the current Terms, whether or not billing is configured. Show `owner_words` exactly as written (the Terms text and link, and the ask to reply "I accept"), pass the person's own whole reply to `record_terms_reply`, then call `start_checkout` again. `terms` carries the same fields as `get_onboarding_status.terms`; `next_action` names `record_terms_reply`.
- `get_onboarding_status` on a working install that hasn't accepted the current Terms carries `terms_pending` (`hint`, `owner_words`, `chat_ask`, `terms_url`, `terms_version`, `text_hash`, `record_with: record_terms_reply`, `blocking: false`) on every status read until the Terms are accepted (no one-time state; the owner page's console read and the agent's read answer the same); `next` is unchanged. `terms` gains `pending` and `banner`.
- The Terms setup text (`owner_words`, `terms.text_hash`) is now "Orbit's Terms of Service and Privacy Policy (version 1): https://dialectic-orbit-docs.vercel.app/terms" (`text_hash` c1bd1f40…24af).
- `record_terms_reply` `next` now says to call `start_checkout` again when a checkout was waiting for the Terms. An accepted reply on an install that holds its key posts the acceptance to billing at once (when configured).
- `get_receipt` and `request_invoice` with no billing service answer `state: not_available`, `owner_words: "Receipts aren't available yet."`, with or without a key (were `not_found`-style words or "Plans can't be bought right now", and `no_key` without a key).
- `check_now`: a curator `checkout_needed` while this Orbit has no billing service answers `read: paid_unavailable` with `owner_words` "Paid plans can't be bought from this Orbit right now. Your current plan and Free keep working." and a `note` not to start a checkout again (was `checkout_needed` and "Run start_checkout").
- `/api/owner/billing` gains `receipts` (false with no billing service). `/api/owner/home` gains `terms` (the Terms status while pending, else null).
- Hyperliquid withdraw to HyperEVM: when the Safe's Hyperliquid spot account holds no HYPE, Orbit now refuses the withdraw before anything is sent, and says what to do: send a little HYPE to the Safe's address on Hyperliquid spot, then try again. Hyperliquid's own FAQ says moving funds from HyperCore to HyperEVM needs HYPE on HyperCore spot; without it Hyperliquid drops the transfer even though the HyperEVM transaction goes through. Orbit sets no minimum of its own (no HYPE at all is refused, any HYPE is let through). If the balance can't be read, the withdraw is refused too, with "try again in a minute". This replaces the earlier warning-only note.
- After a withdraw or a spot/perp move on Hyperliquid, Orbit now checks Hyperliquid itself for a few seconds before answering. It says "success" only once Hyperliquid shows the funds moved; otherwise it says the transfer is sent but not confirmed yet, not to send it again, and where to check.
- The Core HYPE top-up no longer quotes "about 0.01 HYPE each"; it says "a small amount of HYPE each". Hyperliquid publishes no such figure.

### For agents
- `simulate_action` / `execute_action` for `hyperliquid.withdraw_usdc_to_evm` (HyperCore `sendAsset` to HyperEVM): zero Core spot HYPE is now a refusal, `code: "core_transfer_refused"`, `reason_code: "core_hype_missing"`, `retry: false`; the message names the Safe's address to send HYPE to on Hyperliquid spot, and `next` says to ask the owner for it, then simulate again. `policy.core_transfer_notes` no longer carries the old "Hyperliquid will likely refuse this withdraw" note. Unreadable Core stays `core_balance_unverified` (`retry: true`).
- `execute_action` for a HyperCore transfer (withdraw to HyperEVM, or spot/perp class transfer): top-level `status` is `"success"` only when HyperCore confirmed the move (`core_transfer.execution: "core_executed"`). Otherwise `status: "sent_waiting_for_hyperliquid"` with `core_transfer.execution: "evm_confirmed_core_pending"` and a `status_line` saying not to send it again and to check `list_executions`. The EVM transaction did mine; do not resend.
- `list_executions` now sees the `core_transfer` block for these executions (it was not stored before), so its live Core check (`result.core_transfer.current`) works, including `core_not_reflected` after ten minutes. The row's own `status` column stays `"success"` (the EVM fact); read `result.status` and `result.core_transfer`.
- `core_hype_status` / `prepare_core_hype_top_up` `used_for` text changed (no figure).
- Change plan: each plan card can now show a short list of what the plan gives you, written and signed by the curator in its plan catalog. The lines are shown as written, in order, in place of the "Everything in Basic, plus …" line. Orbit adds no numbers or fee text of its own. A catalog without these lines, or with a list Orbit can't use, shows the card as before; prices and payments are unaffected.
- Billing and Change plan: with renewal off, the current plan now says "Renewal is off. Renew by 23 November 2026. Pro stays on until 25 November 2026." (dates from your billing read) instead of "Pro ends on 25 November 2026", which counted the grace days and read as the plan's end. When the renewal date isn't known, or is the same day, the old words stay.
- Plan confirmation ("You're on Pro"): when the payment's Activity row isn't there yet at first, the page looks for it again on its usual cadence and adds "Paid … from your Base wallet" once it is. The amount only ever comes from that payment's own Activity row, never from the catalog's current price. Nothing new to sign or click.

### For agents
- `get_plans` `tiers[]` gains `perks`: the curator's signed benefit lines for the tier (1 to 5 strings, verbatim, in order), or null when the catalog has none or the list isn't valid. Quote them as written; don't add numbers. Catalogs without `perks` still parse and verify; an invalid list never fails the plans or a price quote. No next_action changes.
- Package access is free. Orbit no longer pays a fee for its access key, so first setup has no payment screen: no price, no Pay button, no WETH wrap or approval, and nothing to send to the agent's wallet for it. Orbit sets the key up by itself in the background where it did before (right after your Orbit wallet exists, and when a package is installed). If the key is still finishing, Orbit says "Your access key is ready. It finishes activating by itself once your Orbit wallet is set up; there's nothing to do." If the service still asks for the old payment, Orbit says to update Orbit; nothing is charged.
- Orbit's Terms at first setup. The first setup screen (the access-code screen) shows Orbit's Terms with a link, and the button reads "Accept Terms and continue": the same one click as before. In chat, the first question asks for the access code and the Terms together; reply with your code and "I accept". Without an access-code step, the Terms ride on the first setup screen ("Accept Terms and continue" above it) and on the agent's first question. Orbit keeps a note of the acceptance on this computer (the Terms version, the text's fingerprint and the time; nothing personal) and sends it once with the access key.

### For agents
- `get_credential_quote` no longer returns a price: `status` is `already_available`, `ready`, `unavailable_on_chain` or `legacy_unscoped_unsupported`, with `free: true`. Removed fields: `amount_base_units`, `purchase_cap_base_units`, `fee_cap_wei`, `wrap_wei`, `permit2_approval_base_units`, `operator_reserve_wei`, `payer`, `recipient`, `revision`, `expires_at`, `settlement`.
- `acquire_credential` mints the free key at once (one operator-signed request, no payment, no transaction); `revision` is optional and ignored. Answers `status` `complete` (with `key_state` `provisional` | `confirmed` | `unstated` and `owner_words`), `already_available`, `update_needed`, `waiting` or `refused`, each with `owner_words` to relay. No owner approval is asked.
- `install_package` sets a missing key up by itself (it no longer refuses with `credential_setup_required`). Its `curator_credential.receipt` has `key_id`, `key_last4`, `key_state`, `owner_words`; `charged` is always `false`; the amount, asset, recipient and settlement fields are gone.
- `run_quick_setup` no longer stops with a priced `credential_step`; it sets the key up and stops only if that fails (`credential_step.status` `update_needed` | `waiting` | `refused`, `reason` in plain words). The funding plan and `get_onboarding_status.operator_funding` no longer include package access (`package_access_included_wei` is always null; no `package_access` plan line in new plans).
- `get_onboarding_status` has a new `terms` block (`needed`, `accepted`, `terms_version`, `terms_url`, `owner_words`, `text_hash`, `button`, `chat_ask`). On a blank install the `access_code` stage's `question` (and `ask_first.question`) now holds the code question AND the Terms text: show it exactly as written. When only the Terms are left, the first stage is `terms` and `ask_first.record_with` is `record_terms_reply`.
- `record_access_code` takes an optional `terms_reply` (the owner's whole reply as typed) and answers a `terms` block (`state` `accepted` | `terms_reply_needed` | `terms_text_mismatch`). New tool `record_terms_reply {user_reply}`. Orbit records the acceptance only if the owner's reply says "I accept"; never write it for them. Every blank install is asked, early access on or off. While the Terms are needed, first-setup steps refuse with `terms_acceptance_needed` (or `access_code_needed` while the code is also missing).
- `/v1/register` body now also carries `aud` (the endpoint origin, lowercase, no trailing slash) and the signature covers `{aud, chain_id, issued_at, safe}`. The access code is sent only with Dialectic's own packages. New refusal words for `mint_signature_invalid` / `wrong_audience`: "This package's provider couldn't be reached correctly; update Orbit or try again."

### Console

- Overview decides "setup finished" from the server's `first_setup_complete` when it is sent. A status Orbit could not read (`first_setup_complete` or `execution_confirmed` null) shows "Orbit can't check your setup right now. It keeps trying." and never "Finish setting up" or a Needs you item.
- A protection check that has not reported yet (`watchdog_unverified`) no longer raises "Protection isn't running".
- Packages: a token without a symbol shows its full address (with copy), never "?" and never a shortened one. Browse shows "Waiting for your approval" instead of "Installed" for a package whose change was just added and is not approved yet. The review no longer says "Sending to your wallet isn't available" next to an approval button.
- For agents: no agent-visible change. The page reads an optional `batch_prerequisites.first_setup_complete` (boolean or null) when the server sends it.

### Fewer network reads

- Checking your setup reads each price route and its freshness limit once, and asks for all of them in one request at one block where the network has the standard Multicall3 contract. Before, the same route could be read several times in one answer, one request each. On a network without Multicall3 they are read one by one, as before, and still only once each.
- Orbit asks which network a connection is on once and remembers the answer for as long as it runs. Naming tokens for a swap quote, for instance, no longer asks again for every token.
- A swap quote names both of its tokens from one read of your tokens, not two.
- Tracking a bridge transfer and the price age check share one reading of the newest block when they ask within the same second. The watchdog, the check against a second connection and every read before an action still read their own newest block.

### For agents
- No tool field or `next_action` changed. `get_onboarding_status`, `verify_setup` and `get_swap_quote` answer the same; they cost fewer network requests.
- A route read that fails inside the shared request is asked again on its own, so an unverified route still carries the network's own error words.
- Finding bridge transfers Orbit has no record of now runs at the pace of your usage setting while no bridge is under way, and keeps its usual pace while one is. A read that fails no longer repeats every few seconds: Orbit waits longer before asking again, and never goes back over the part it already read.
- Checking what became of a reviewed change now remembers, across restarts, how much of the Safe's history it has already read, so a restart doesn't read it all again.

### For agents
- No tool field or `next_action` changed.
- After an upgrade, a bridge transfer with no record can take up to one background interval to appear while nothing is in flight (`health_check` shows the usage setting). That is expected, not a missed transfer.

### Fixed

- Changes to approve: after Billing → Change plan → Upgrade → Continue, the "Activating your plan" step no longer waits forever once the payment has gone through. While it waits, the page checks your plan again by itself and says in one line that your agent makes this payment, so it needs to be running. When your wallet's plan is confirmed active and paid for the tier you chose (Pro or Basic), the spinner is replaced by "You’re on Pro" (or Basic), with the amount paid and the next payment date when Orbit has them, and one button: Done goes back to Billing, or Continue when a paid install is still waiting in the tray. The payment item then leaves Changes to approve, so the count drops. A check that can't be read, or a plan for another tier or wallet, keeps the page waiting; it never shows success on a state it can't confirm. Nothing new to sign or click.

### For agents
- No changed field or next_action. The owner page now removes the plan-payment item from the payer Safe's checkout draft (update_checkout_draft, remove) once get_billing_status confirms that tier active and paid for that Safe, so get_pending_changes / get_change_plan stop listing it.
- Billing: Upgrade to Pro or Basic can continue again. The page rejected every quote as "This quote has expired" because it allowed only a 15 minute window, while quotes are issued for 24 hours. A quote that is truly past its time still reads as expired; a quote with an unusable time window now asks to refresh instead.

### For agents
- No changed field or next_action.

### Fixes

- Orbit no longer quits while the spending plan tops up the agent's gas from the Safe. Running the plan from the owner page (the funding step when adding a network) could stop Orbit a few minutes in, with no message on the page or in the log: the steps from the plan through the swap, the checks and the trial run used up the working memory Orbit sets aside for one task. These steps now keep their state elsewhere, on the paths of the spending plan, the gas routes, the guardian's gas, the agent's own swaps and trial runs, and every action the owner page runs, and both `orbit-mcp` and `orbit-watchdog` set aside more memory per task as a margin.
- A plan step that was being sent when Orbit stopped is checked under its own reference the next time the plan runs; it is never paid twice.

For agents:
- No tool, field or `next_action` changed. If `run_funding_plan` was cut off before (the Orbit connection dropped mid-call), call it again after the upgrade; a step shown as `attempted` is the earlier send being checked, not a new one.

### For agents (changed answers)

- `prepare_gas_return`: a network fee below 0.0001 reads "Less than 0.0001 … stays behind", not a rounded-up "Up to 0.0001". A recipient that isn't an owner or the Safe is refused with the reason and the Safe-app way to reach another wallet.
- After `send_prepared_gas`, a return's `next` says to track it with `get_gas_send_status` instead of repeating the send instruction; an expired plan says to prepare a new one.

### Hyperliquid: the agent can buy its own Core HYPE for withdraws

- A perps template package may add one bounded HYPE spot buy (`hyperliquid-spot-buy`), so an agent whose withdraw from Hyperliquid to HyperEVM is refused for lack of Hyperliquid spot HYPE can buy a small amount itself, with the Safe's Hyperliquid spot USDC, instead of waiting for the owner. The buy comes from the reviewed source `Meph1587/hypercore-integrations@422659a89409b562b7ce795845021bddd552f5a0`, which also carries the spot sale, so one package can offer the perps markets, the sale and the buy together.

### For agents
- A perps template package on `…@422659a…` may declare the base prototypes, `hyperliquid-spot-sale` (`sell_spot: decrease`) and `hyperliquid-spot-buy` (`buy_spot: increase`) together; `…@0a6fd23…` still carries only the sale. Any other ref is refused.
- New action verb `buy_spot` (harvest action, protocol `hyperliquid`, declared `increase`), on a `hyperliquid-spot-buy` position (HYPE/USDC, asset `10107`). Inputs `limit_px` (the highest price) and `sz`, as for `sell_spot`. Orbit accepts only a buy, not reduce-only, immediate-or-cancel; size and price must be on the spot grid, the price at most 5 significant figures, at most Hyperliquid's spot price plus the package's signed price allowance (`protective_orders.market_slippage_bps`), and the order must be worth at least Hyperliquid's minimum order value (below it the refusal says the smallest size that reaches it at that price). It is an increase: the mandate and every value limit apply, and a failed read refuses.
- Simulate and execute refuse a buy the Safe's Hyperliquid spot USDC can't cover with the new `reason_code` `spot_usdc_insufficient_for_buy` (`retry: false`). Execute reports `success` only once Hyperliquid shows spot HYPE rose; until then `sent_waiting_for_hyperliquid`. `core_transfer.kind` is `spot_buy`, with `size_hype`, `max_cost_usdc`, `before`; when done, `core_hype_bought` and `core_hype_now`.
- `core_hype_missing`: when the Safe has a `buy_spot` action, `next` says to buy a small amount of HYPE with `buy_spot` and names the action ("run <action> (simulate_action, then execute_action) ... then simulate this withdraw again"), stating no amount; `retry` stays `false`. Without one, `next` is unchanged (ask the owner).
- `gas_health` on HyperEVM, for a Safe with a Hyperliquid perps position: new row `safe_core_hype` with `balance`, `needed` ("more than zero"), `basis`, `low` (true only at zero; `null` with `error` when unreadable), `action` (the same top-up-or-owner step, only when low), `top_up_action`, `observed_at_ms`.
- A `buy_spot` is checked against the position and protocol concentration limits with the Safe's Hyperliquid spot balance counted in its total value, for that order only. Over a limit, the refusal (rule `global.caps.concentration` or `global.caps.protocol_concentration`) says "This purchase would bring your HYPE on Hyperliquid spot to …" and names the limit. If the spot balance can't be read, the order is refused as unreadable (`global.core_exposure.unverifiable`, cause `unreadable`). The perp leverage limit does not apply to it (rule token `global.caps.leverage.spot_exempt`).

### Network connections

- A Safe's network connections now change only through the approved routes: `record_rpc_profile` (with the owner's signature on a network that has a Safe) or the owner page (Settings, Networks). Orbit keeps the last approved list per network in its state folder, with the same protection as the settings file. When the settings file holds a different list for a network with a Safe (a hand edit, another tool), Orbit doesn't use it: it keeps the approved connections, so nothing stops working and the owner has nothing to click. The owner page says so quietly on that network's row. A network stays protected once it has had a Safe: taking the Safe out of the settings file doesn't lift it (only a save on the owner page does, and chat then sends the owner there). Orbit knows a network by its chain id, so naming it differently in the file (for example `8453` or `Base` for Base) doesn't count as a new network: its approved connections stay in use and the agent is told. Networks that never had a Safe follow the file as before, but their approved entry isn't overwritten by the file. Orbit also keeps a second copy of its record; if the record is removed or damaged, Orbit keeps the connections it last approved, writes the record back, and says so to the agent and, quietly, on the owner page until the owner next saves connections. This protects against mistakes and casual edits, not against a deliberately malicious program running as the same computer user, which can rewrite all of these files; that needs the operating system to keep them apart.
- For agents: `refresh_state` and `health_check` gain `connections_not_used` (absent when there is nothing to say): `{chains, message, next_action}`. `chains` are network keys (for example `hyperevm`), `message` names the network in plain words and never an address, and `next_action` is "Put the file back, or ask the owner to change connections through record_rpc_profile / the owner page." When Orbit's own record was removed or changed, the object also carries `record_changed: true` (and `chains` may be empty) with its own sentence and next step. `record_rpc_profile` answers `connection_owner_page_only` for a network that had a Safe which is no longer in the settings. Relay it; don't edit `[rpc_urls]` in the file to change a Safe's connections. The owner page's connection overview gains `rows[].not_approved` and `notice`.
- Expected after upgrading: the first start of this version records the connection lists in the settings file as approved (`connections-approved.json`, keyed by chain id; a record from an earlier 0.1.8 build keyed by network name is converted on first read; its copy `connections-approved.bak.json` and a first-use marker, in the state folder). An install whose file was hand-edited before upgrading should be put right first (owner page or `record_rpc_profile`). From then on, a hand edit to a Safe's connections shows `connections_not_used` and the approved list stays in use, and the owner page row shows the quiet notice instead of "Restart Orbit to use the new endpoints". Neither is a bug. Connections set through environment variables are not checked.
- On Hyperliquid's network, Orbit now checks each connection the way an order uses it: a Hyperliquid account read pinned to the block an order is checked at, which is often a little older than the connection's newest block. Some connections answer these reads only at their newest block, so every order was refused while the old check said all was well. `health_check` now names such a connection, and so do saving a connection list from chat and saving it on the owner page (Settings, Networks). Saving still goes ahead; the owner is told which connection can't serve orders and that another one is needed.
- A start block set by hand for a Safe's activity record (`deploy_block` in the Safe's settings) is now checked against the block its module was created at, when two or more of Orbit's connections agree on that block. When the setting is later, the activity in between was skipped: Orbit now reads from the creation block, reads that stretch once, and `health_check` says so in plain words. When the setting is earlier, nothing is missed; `health_check` mentions it too. When the connections disagree, or only one can read past state, nothing is flagged and the setting stands.
- For agents: `health_check` → `machines[].core_precompile_probe.endpoints[]` gains `status` (`ok` | `not_served` | `not_tested_yet` | `failed`) and a plain `note` for anything but `ok`. `ok` is now true only when the endpoint served the order path's own read (`accountMarginSummary` of the Safe, dex 0) at a block older than its own newest one. `core_precompile_probe.block` is now the block an order pins to (Orbit's reference head), no longer the primary's newest block. When an endpoint is `not_served`, the probe adds `not_served` (endpoint places, 1-based) and `note` (one sentence for the owner). `record_rpc_profile` on HyperEVM answers `pinned_reads` with the same shape, both with `status: needs_owner_signature` (so the owner sees it before signing) and after the save; it never refuses because of it. The owner page's save answer gains `notice`. `health_check` → `machines[].history_start_check` (new, optional): `{configured, checked, reading_from, note}` when the configured `deploy_block` differs from the agreed creation block. Expected after upgrading: an endpoint that used to show `ok: true` can now show `not_tested_yet` (it was checked at its own newest block) or `not_served`; one longer catch-up of the activity record after a too-high `deploy_block` is found. Neither is a bug.

### Network usage

- Balances and positions are read when someone looks, not every minute in the background (owner decision, 21 Nov). Opening the Overview or the Portfolio page, an agent's portfolio read and every action read them then; asks a few seconds apart share one reading. A Safe whose balances a fleet-wide limit counts for another Safe is still read on the usage setting's schedule, and every Safe is still read once in each clock hour so its value history and "since yesterday" stay complete.
- A reading now asks the network for the wallet's settings and balances in one request, all at the same block, where the network supports it (one by one, as before, where it does not). The network identity and the accounting currency's name and scale are read once and remembered. An idle Safe costs about 3 requests a reading instead of about 16.
- Nothing changes for protection: the watchdog, the background check against a second connection, the budget reconciliation and every check before an action keep their schedules.

### For agents (changed answers)
- `get_portfolio` (default, `fresh` omitted): the saved reading is served while it is younger than the usage cadence (`[mcp] poll_interval_s` or the usage mode; 60 s by default) and read again otherwise, so it is as recent as before. `as_of` and `data_age_seconds` say when it was read. `fresh=true` is unchanged. The tool description no longer says it is served from a background snapshot.
- `get_history` keeps one reading in every clock hour, so `hourly` and `daily` series have the same points as before.
- Removing or updating a package now reads the Safe first when its saved reading is old, so `positions_hold_value` names only positions that may still hold money (it no longer asks to confirm every position just because the background reading had aged).

### Owner page (browser E2E fixes)

- A setup the owner turned down in the Safe app no longer ends at "That step did not complete" or, after a reload, "Your workspace could not be read". The page says "Your setup didn’t go through.", offers only "Prepare again", sets the old approval aside and prepares a fresh one, which then finishes as usual.
- "Send to your Safe app instead" on a first setup now asks once for Orbit's proposal key (the one signature that route needs, as decided for first setups on this page) and then puts the setup in the Safe app queue. The page then waits for the owner's approval there instead of showing Approve again. It no longer loops on "Orbit isn't approved…".
- The file route no longer shows the line about approving in your own wallet on this page.
- An empty Token Transfers list can be applied. A price source that is set on the wallet and that no package uses is left alone on purpose; that note no longer stops a change. Overview is read again whenever the owner comes back to it, so a removed change no longer leaves "1 change is waiting" behind.
- A package change that Orbit finished by itself reads as live on the done page, not "Nothing changed from this page". A change whose outcome can't be shown now says "No longer waiting here. Activity shows what happened."
- When Orbit can't check a setup, the page says so once (not twice) and offers Try again; it no longer sends the owner to their agent. When trying again right away can't help, it says "Nothing is lost. Check again in a few minutes." The setup page no longer starts a second check while the first one's stop is on screen.
- Overview never says "Nothing needs you" while it can't check an unfinished setup; it says "Orbit can’t check your setup right now."
- Pressing "Sign your limits" several times opens one wallet prompt.
- Fewer calls to the owner's network connection. The protection watchdog no longer asks which network its connection is on at every check (once per connection, again after a change), and reads the accounting currency's decimals once. The background check for unrecorded bridge transfers verifies Circle's contracts once per connection instead of every pass. "Fund your Orbit wallet" checks the balance at the owner's RPC usage setting ("low", "medium" or "high"), not every few seconds, and not while the tab is hidden; "Check now" still checks at once. While protection turns on, the page reuses a balance it just read instead of reading every token again. Nothing protective was slowed: the watchdog still checks the module, its guardian, the pause and the new events at its own pace.

- "Prepare again" after a setup turned down in the Safe app now works: the owner page can set the old approval aside (it was missing from the page's list of allowed actions, so the button did nothing). Orbit still refuses when the approval could still run or may have run. If setting it aside fails, the page shows Orbit's own reason and never asks the owner to reject it again. Right after a rejection, while Orbit is still checking what happened, the page says so quietly instead of "That step did not complete", and the old "waiting in your Safe app" line no longer shows under "Your setup didn't go through".
- Overview with an unfinished setup shows the setup card with its Continue button, also when Orbit can't check the setup just then. It says "can't check right now" only when a check really failed. Before the setup is approved, the check no longer fails just because the new wallet's module doesn't exist yet.
- Adding a network: when the gas move waits for more gas in the agent's wallet on Base, the page shows that step (amount, network, address and the send-from-your-wallet button) instead of "Nothing for you to do".
- Adding a network under signed limits no longer stops at "Getting your wallet ready". The limits that also cover the new wallet are drafted as soon as its wallet exists.
- Adding HyperEVM: "Choose your packages" starts from the source wallet's packages that HyperEVM offers, and Continue no longer waits for an "Export for owner approval" tick. The file route is the only way to approve there, so the page says so instead of asking.
- When the setup check can't run, the owner waits one fork start time, not two. A check that was waiting while the fork failed to start gets that answer at once. After Try again, the earlier "couldn't check" card no longer shows under "Preparing your setup…".
- The approval page on the wallet route no longer shows the Safe app route's "Orbit isn't approved…" line after a reload. The done page lists each change once, and the change review names packages in words.
- While a setup waits for approval (prepared, or in the Safe app queue), "Back to Overview" and the Overview link now stay on Overview. Overview shows the setup card, and only the owner's own Continue opens setup again. Before, the page went straight back to setup within a second.
- While Orbit checks what happened to a setup in the Safe app, the earlier "Your change is waiting in your Safe app for you to approve." line no longer shows above that check.
- Adding a network: while Orbit is still putting the chosen packages together, the setup page keeps "Preparing" instead of flashing "Your setup couldn't be prepared." for a few seconds.
- Adding a network, Confirm your setup: packages are named in words, not ids, and the approval line reads "In your Safe app, with a file Orbit prepares". Hyperliquid Perpetuals now says what it does on "Choose your packages".

For agents:
- `get_reviewed_batch_status` answers for a first setup batch that can never run (rejected in the Safe app, or run and reverted) instead of failing on the module it would have created: `execution_status` `not_observed` (or `reverted`), `postconditions.operator_active` false, and a new `next_action` `{tool: "discard_setup_batch", args: {chain, safe}}`, with `next` saying to set it aside and prepare again.
- `generate_onboarding_batch`'s `module_creation_unverified` refusal (the setup check couldn't run) now carries `retry: true`.
- `prepare_checkout` no longer refuses with `requirements_unchecked` when the only note is a price source left alone on purpose ("left alone deliberately, not overlooked"); a change with nothing to sign is applied.
- Expected after upgrading: the setup page asks for the approval-key signature when the owner picks the Safe app route at first setup. That is by design (M8), not a regression.
- `discard_setup_batch` is also an owner-page action now (`POST /api/console/discard_setup_batch`), with the tool's own refusals unchanged.
- `get_reviewed_batch_status`: when the outcome can't be told yet (the network didn't answer, or the blocks since the batch aren't settled), the refusal now carries `data: {code: "review_outcome_unknown", retry: true}`. The words are unchanged. Read again later; it never means "never ran".
- `get_onboarding_status`: `batch_prerequisites.mandate.uncovered` (new): signed limits are active and don't name this Safe, so a carry-over limits draft is owed (`propose_global_mandate {carry_over: true}`). Before the setup batch runs, a module that the owner's batch will create no longer makes `execution_confirmed` / `first_setup_complete` read `null`.
- `run_funding_plan`: a gas move that waits because the agent's wallet on its source network is short now carries `source_funding: {chain, address, shortfall_wei, amount}` on its waiting step: the owner's funding step. The `why` words are unchanged.
- Expected after upgrading: the HyperEVM add-network packages screen has no "Export for owner approval" box. On a network without the Safe app's queue the file route was always the only route.
- `generate_onboarding_batch`: when the chosen Gas Top Up or Token Transfers permissions are not composed yet, the refusal is no longer a bare "Compose every selected optional permission…". It now uses the install-wait codes: with a setup run live, `data: {code: "packages_installing", retry: true}` and the "Orbit is preparing your packages" words; otherwise `data: {code: "packages_not_installed", retry: false, next_action: {tool: "run_quick_setup"}}`. The setup run composes them; call it, then generate again.

### Owner page: setup

- First setup on the owner page no longer asks for the proposal-key signature (owner-approved, 20 Nov). You approve the setup with your wallet or the file. The key is asked once, only when you choose "Send to your Safe app", or at the first later change that goes through the Safe app. When Safe's service is busy or down at that point, setup goes on to Approve, where the file is offered, instead of stopping.
- Approving with the wrong wallet now says that account isn't an owner of this wallet and names the owner account to switch to. The button reads "Try again", not "Sign with the next wallet".
- When your setup can no longer run (rejected in the Safe app, or your wallet moved past it), or settings changed after it was sent, one "Prepare again" sets it aside and prepares a fresh one. Orbit still refuses while it is waiting in your Safe app.
- Downloading the setup file counts as acknowledging the protection line, so protection turns on by itself on the file route too. After switching to the Safe app queue, "Open your wallet" opens the queue.
- First setup offers the packages your access code includes, Basic included. While that access is still being confirmed, the page says so, retries by itself, and offers "Choose again without it". It never says "still being installed". A paid package chosen with your agent stays when you change packages.
- Adding a network when you already have more than one wallet: the page reads progress with the wallet you add from. If none was picked, it asks "Copy the setup from which wallet?" instead of showing an error.
- Adding a network: "Your agent's gas has arrived" only shows once Orbit has read the gas. There is no Start click once the gas is there. "Sending gas to your agent…" stops after a while and offers Try again or another address.
- "Finishing your setup." no longer spins forever. A failed step is remembered, and after a while the protection card with Check again takes over.
- Reopening the owner link keeps the backup screen, and doesn't send you back through gas top-ups or token recipients once your setup carries them. Browser Back stays on the page. An edited limit survives Back and Forward.
- When Safe's service refuses or can't take the proposal key, the setup goes to Approve with the file by itself. A combined approval that can never work as one signature opens the two steps. Agent gas Orbit couldn't read says "Orbit couldn't check your agent's gas just now", never "arrived".
- Smaller fixes:
  - "Back to Overview" from setup, and "Open console" opens Overview.
  - The limits form shows whenever limits are owed.
  - A connection error clears itself once the network answers.
  - A setup opened without a wallet uses the one wallet on that network.
  - The access-code check tries again until Orbit answers.
  - When Orbit couldn't check a setup, it says so, and offers Try again only when trying again can help. Once something was created, it says "nothing more was sent".
  - Copy: no raw package ids, the step bar says Approve until the setup has run, and "Sign and execute it in your Safe app".
- For agents: no tool's fields or `next_action` changed in this lane. The page now calls `discard_setup_batch` (Prepare again). On an add-network journey it reads `get_onboarding_status` with `{safe: <source>, chain}`. When it is present, it reads `access_code.perk_tier` (expected from the server lane; with it absent, only free packages are offered, as before). First setup on the page has one signature fewer, so `proposer_set` can stay waiting after a page setup finishes, until the first Safe-app change.

### Packages and setup

- A package change added from Packages now finishes by itself once it is executed. Orbit's background check activates the change, closes it and checks the setup again, with nothing for the owner or the agent to do. Before, nothing ran that last step: the status fell back to `finalize_setup`, and Overview said "Let's finish setting up your agent. The next step is below." with nothing below it (0.1.8-rc.6, Base). Overview and the bell now follow it without a reload. Overview never says "The next step is below." over an empty setup card.
- Agent-visible: while Orbit finishes such a change, `get_onboarding_status` has `batch_prerequisites.root_update` = `{"state": "executed"}`. The owner page does not treat it as an unfinished setup. Calling `finalize_root_update` and `verify_setup` yourself still works, but is no longer needed.
- Adding a package that needs no transaction (for example Token Transfers with an empty list) is applied straight away. Before, it looped on "That didn't go through… Reopen review" and left a red "Change to approve". `prepare_checkout` now answers `applied: true` with the updated `draft`, and the change leaves Pending changes.
- When Orbit can't check a setup before asking for approval (the setup simulation can't run), the page now says "Orbit couldn't check your setup safely just now, so nothing was prepared and nothing was sent." and offers Try again. Before, it showed "Preparing your setup: Running… Nothing for you to do" forever. Agent-visible: `run_quick_setup` stops with `stopped_code: module_creation_unverified`, and `corridor.generated` keeps the refusal's `code` and `retry`.
- The first package change after a setup approved through Safe's service no longer asks for the proposal-key signature again. Package changes are now proposed by the Safe's own propose-only key, as setup proposals already were.

### Protection

- The guardian's funding cap now goes down when gas goes down. A refreshed protection plan is sized at twice today's gas price, as a new plan is, and never above the cap the owner approved. A plan approved when gas was high no longer shows that higher cap long after gas fell. When gas rises past what the owner approved, a new approval is needed, as before. If Orbit can't read the gas price, nothing is re-sized and the approved plan stands; nothing is sent.
- For agents: in `get_protection_plan` (and the plan that `enable_guardian_protection` answers with), `fundingCapBaseUnits` and `plain.fundingCap` are now the cap the plan really uses, never above the approved one. A new field, `approvedCapBaseUnits`, shows the cap the owner approved, and only appears when it differs from `fundingCapBaseUnits`. Under the same approval, a refresh may still send up to `approvedCapBaseUnits` if gas rises again. The revision and `approved` behave as before. A plan's gas ceiling can now fall to twice today's price under the same approval, and `enable_guardian_protection` refreshes a quote whose cap fell before it sends. Which approval carries over to a refreshed plan is unchanged. Expected after upgrading: the funding cap figure can be lower than before, and can differ between two reads as gas moves. That is not a bug.

### Protection, finishing changes and setup runs

- "Start protection again" now works when the agent follows Orbit's step. After a stop (for example a restart), protection's step is `prepare_watchdog` for this Safe; for a guardian that needs gas it is `get_protection_plan` for this Safe. Before, both named `run_quick_setup`, which refused or stopped short of the watchdog. A setup run for one Safe whose guardian already has its gas now starts a missing watchdog itself.
- A watchdog that fails to start after the guardian got its gas now says so ("Your guardian has its gas, but protection couldn't start on this computer yet. Nothing was sent again.") instead of "try again in a minute". Turning protection on again retries the start; nothing is sent again.
- A spending plan whose guardian line waits on the agent wallet's own gas now says how much to send and where, instead of only waiting until the plan expires.
- Gas quotes say that the amount follows the network's gas price right now and when a new quote can be asked for (the quote's own expiry). Orbit doesn't call a price high or low against a number of its own.
- Every gas send (gas routes, gas returns, guardian funding, package-access purchases) leaves an audit record before and after the send, like other writes.
- Protection plans no longer pile up: an identical quote reuses the saved plan, and expired plans that never ran are removed.
- A package change that the network could not fully check is no longer reported as "Done. Your wallet already allows this". It stays in Pending changes with a refusal you can try again.
- Orbit's own finishing of a package change no longer starts a package's activation steps (those can send); they start when the change is finished from the page or by the agent. An owner run from the downloaded file is finished too. A change that waits (for a plan payment) is checked less and less often, and one rejected in the Safe app is no longer checked again and again.
- A setup run that hangs is stopped after a long deadline and can be run again; it continues from the confirmed steps.
- A record Orbit can't read is now named in the message, instead of every one being called "Watchdog configuration".

For agents:
- `protection.next_action` (get_onboarding_status, protection status): `{"tool":"prepare_watchdog"}` for `needs_watchdog` and `{"tool":"get_protection_plan"}` for `needs_funding`, both with `args` = `safe`, `expected_safe`, `expected_chain_id`. `run_quick_setup` is no longer named there.
- `no_active_root.next_action` names `run_quick_setup` with `setup_scope` = `destination_safe`, `expected_destination_safe`, `expected_destination_chain_id`.
- `get_protection_plan` / `enable_guardian_protection`: new `watchdog_start_failed` (bool); when true, `next` names `prepare_watchdog` with the identity and the start error. New `gas_price_note` on a plan that sends gas.
- `enable_guardian_protection` names a missing argument (`identity.safe`, `identity.expected_safe`, `identity.expected_chain_id`, `revision`) and which identity argument no longer matches. A revision whose plan expired and was removed reads as superseded: read `get_protection_plan` again.
- `run_funding_plan` steps: a guardian line waiting on the agent's gas carries `operator_funding` and `next`.
- `prepare_gas_route` / gas route status and guardian funding plans: new `gas_price_note`.
- `prepare_checkout`: an unchanged-root answer that dropped or could not check a setting is refused with `code: requirements_unchecked` (`retry` true when the chain did not answer); it is not `applied`.
- `run_quick_setup` / `get_quick_setup_run`: a run past its deadline ends with `code: run_deadline`, `retry: true`. `corridor.generated` no longer carries the "after the module is live" `fallback`. The last-run record keeps `stopped_code: module_creation_unverified`.
- The run's limits step uses the same instruction as the status when no limits proposal exists yet.

### Setup

- Adding a network from a Safe you already have: when the setup inputs are recorded without a package choice (`record_quick_setup_inputs` with no `setup_plan`), the new network now starts with the packages of the Safe it is added from that this network offers, as the owner page already does. Before, it silently started with the Starter Kit alone and then refused any other choice. A first setup with no other Safe keeps the Starter Kit default; the submission route keeps its default; HyperEVM still needs an explicit choice.
- Until the new Safe exists and no setup approval has been prepared, sent or signed, recording a different package choice replaces the earlier one instead of being refused. After that the refusal stays.
- For agents: `record_quick_setup_inputs` without `setup_plan` on an add-network records `recorded.setup_plan.package_ids` = the network's required packages, then the source Safe's installed packages that have a section for the new network, in the source's order. An already recorded plan is kept when `setup_plan` is omitted. A different explicit `setup_plan` is accepted before deployment (no `same_plan` refusal); after a Safe is configured on the chain, an owner batch exists, or a deploy/batch receipt is written, it is refused as before ("a different setup plan is already recorded").

### Setup approval and package changes

- First setup on the owner page no longer asks for the proposal-key signature. The owner approves setup in their own wallet; Orbit asks for its proposal key once, the first time a later change goes to the Safe app.
- A setup approved from a file on the Safe app route now reads as finished. Before, the proposal-key step waited for good and the landing said "incomplete".
- "Approve with a file instead" now works after Orbit has prepared the setup, as long as that setup was never sent to the Safe app. The same prepared setup is kept.
- Adding a network no longer says "Your agent's gas has arrived" when Orbit couldn't read the agent's gas. It says Orbit couldn't check it, and checks again by itself.
- When a single signature can't approve the spending plan and the limits together, the page goes to the two separate signatures instead of offering the same button again.
- A package change Orbit couldn't fully check is no longer marked done. It stays under Pending changes with "try again in a moment". Before, it could be cleared as if nothing was needed.
- The Packages tokens card names tokens Orbit hadn't seen before (it reads each one once), instead of showing "? ?". A name that can't be read stays blank.
- A changed approval count on the Safe no longer says "nothing is wrong" while setup is held.

For agents:
- `get_onboarding_status` / `run_quick_setup`: on the owner page, `proposer_set` is `skipped` once the Safe and module are ready, and on any route it is `skipped` once the setup batch landed. With no key listed and owners unreadable it is `unknown` (was `not_done`, a run the operator can't sign); with the operator not an owner it waits on the owner whether or not ownership was recorded.
- `operator_ready` with an unreadable balance is `unknown` with "Orbit couldn't check your agent's gas just now…" (was `not_done`, shown as pending).
- `use_owner_export_for_setup` is accepted after the setup batch was generated while the proposal journal shows it was never queued (no proposal, or a refused one). It still refuses a proposed or uncertain one.
- `prepare_checkout` refuses with `code: requirements_unchecked`, `retry: true` when a requirement check went unanswered; it no longer answers `applied: true` then. Prepare again later; do not tell the owner it is done.
- Checkout status views carry `proposal_key: "unusable"` and a plain `can_propose_reason` when the Safe's propose-only key file can't be used.
- Owner-page setup-approval refusals `no_common_owner`, `predicted_safe_owners_differ`, `predicted_from_earlier_install` and `limits_currency_unreadable` carry `two_signatures: true`.
- `get_package` `tokens[].symbol` may now be filled by an on-chain read (bounded; absent when unreadable).

### Setup status and chat

- After the owner runs a package change, setup status no longer reads as unfinished setup. Orbit finishes the change by itself, and the status says "Orbit is finishing your change by itself."
- A Safe whose packages have no positions on its network (nothing to root) can now finish setup and be confirmed complete. Before, chat said it was complete but status kept saying "Orbit hasn't confirmed your setup is complete yet", and protection never started.
- Chat setup on the owner-export route now goes on to the guardian's gas and protection after the owner runs the setup, and completes. Before, it stopped at "Selected-package setup is confirmed on chain."
- Chat no longer tells the agent to send the setup again once it is in the owner's Safe app, or once its file was downloaded. It says the owner approves it.
- A Safe connected with configure_safe is taken to its packages, limits and setup approval in chat, never to "record the signers and create the Safe".
- Chat asks for the owner's limits before preparing the setup when they are owed.
- A busy network no longer makes a finished Safe read as "Finish setting up", rewinds a live Safe to "Next: create your Safe", or asks for guardian gas. Each of these now says Orbit couldn't check, and asks for nothing.
- Steps that have not happened yet (the module and guardian the setup approval creates, the feed check that waits for the limits) read as "not yet", not "couldn't check". They no longer hold the status's current step.
- In chat, the setup review's protection line now says Orbit asks the owner once to approve protection after setup. It no longer promises protection turns on by itself, which only the owner page's acknowledgement does.
- On a computer that can't run the watchdog, chat says plainly that setup can't finish there.
- Adding a network: when more than one Safe could be the source, `get_onboarding_status` with `chain` works when `safe` names the source. A missing or unknown source is refused in plain words that name the `safe` argument.
- Adding a network on the owner-export route: when Orbit's simulation of the network hasn't caught up with the Safe the same run just created, the setup run now stops with "try again in a moment". Before, it refused with "generation REFUSED — the batch executes but the post-state still fails its own checks" (0.1.8-rc.6, DeFi Bench).

For agents:
- `current_stage_id` now always equals `current` until the owner's setup batch has executed. After that it is the row in `stages` the Safe is at (or `done`), as before.
- New `current` values: `limits` (rail step: the owner's limits come before the setup batch), `finalize_root_update` (an executed permission update Orbit is activating), and `ownership_unverified` on the owner-export route (the owner wallets couldn't be read; a wait). `owner_execute` now shows once the batch is queued or its file downloaded.
- On chat, the owner-export overlay (`owner_batch`, `prepare_selected_packages`, `selected_package_setup_complete`) no longer replaces the rail. The rail's own steps stand, including `fund_guardian` and `prepare_watchdog` after the batch.
- `prepare_selected_packages` is no longer set when packages only need installing.
- `batch_prerequisites.execution_confirmed` is `null` (not `false`) when the chain reads that decide it did not answer. New `batch_prerequisites.first_setup_complete`: true, false, or `null` when it can't be checked.
- `access_code.perk_tier`: the tier the stored access code's perk includes, as the Curator's check reported it when the code was recorded. `null` when no code is stored or none was reported.
- The `finalize_setup` next names `safe` for `run_quick_setup`. `quick_setup.<chain>.next.next_action` at `complete` names the activation (`run_quick_setup` with `safe`) until the reviewed root is active, then `verify_setup`.
- Add-network rail `next` texts name `get_add_chain_context` and the `setup_scope` fields (`source_safe`, `context_revision`).
- When only the guardian key is missing, the keystore step names `create_operator_keystore` with `role: guardian`.
- `completion` on a configuration-only Safe has `root: null` and `configuration_only: true`.
- `protection_disclosure` in a chat `generate_onboarding_batch` answer has reworded `words` and `automatic: false`; the figures are unchanged.
- Generation refusals are typed: `module_creation_unverified` with `retry: true` (and `reason: simulation_behind_network`) when the simulation's network copy is behind; `post_state_checks_failed` otherwise.
- `quick_setup.<chain>.not_needed` no longer appears for the Safe this chain's own setup just created.
- `first_swap` appears only once the setup batch that creates the module has landed.

### Stable integration

- "Enable watchdog" and "Fund the guardian" show again on the setup page's protection step now that protection's step names `prepare_watchdog` or `get_protection_plan` for this Safe. The page matches them on the network's chain id.
- A setup approval the owner rejected in the Safe app can be set aside and prepared again, also when settings changed after it was sent. One that was signed and can still run, or may have run, is still refused.
- After a reload, a setup stopped because Orbit couldn't check it offers the same Try again as before the reload, when Orbit said trying again helps.
- A package change whose setting belongs to someone else (declared for another party) is applied on the owner's side and the page says "Done on your side." and who it waits on, never a bare "Done". Any other setting Orbit passed over still refuses with `requirements_unchecked`.
- A Base-only setup no longer shows a Perp markets item in Permissions or a Perp markets card in On-chain limits.
- The console shows addresses in full everywhere (approval keys, Hyperliquid signers and subaccounts, tokens without a symbol, price sources, wallet choices), per the owner's no-shortened-addresses rule.
- The guardian's own on-chain pause leaves an audit record before and after it is sent, like every other gas send.

For agents:
- `enable_guardian_protection` refused with `protection_waiting_for_gas` now carries `operator_funding` (amount and address) when the agent wallet is short of what sending the guardian's gas costs.
- `discard_setup_batch` and the automatic re-prepare in `generate_onboarding_batch` accept a setup batch whose nonce can no longer run (rejected in the Safe app); `settings_changed_after_send` is kept for one that can still run or may have run.
- The last-run record (`/api/onboarding/last-run`) carries `retry` beside `stopped_code` for `module_creation_unverified`.
- `prepare_checkout` answers `applied: true` with `waiting_on_others: [{package_id, owned_by}]` and a "Done on your side…" `message` when the only settings passed over are declared for another party. `dropped_requirements[].owned_by` names that party.
- After Orbit finishes a package change by itself and a package step has not started, `get_onboarding_status` sets `next` and `next_action` to `finalize_checkout` with `safe` and `id`. That explicit call starts the steps (the root is already active); nothing is asked of the owner.
- The audit log has `pause_module` rows (`signature_requested`, then `mainnet_broadcast` or `errored`) for the guardian's pause.

## 0.1.8-rc.6 (2026-11-20)

### Check these before you update

- Looks like a bug but isn't: if Orbit stops at the exact moment your limits are being saved, a new Safe that was signed for before it existed can afterwards run only withdrawals and exits. It shows "Orbit can't confirm your new Safe counts value in the currency your limits were signed in, so only withdrawals and exits run on it for now. Sign your limits again, including this Safe, and it runs normally." Nothing is wrong with the Safe or your money: Orbit lost its note of which currency those limits count in, and won't guess it. Sign your limits again and it runs normally. (one-signature review R3-4)
- When Orbit only couldn't read that Safe's currency just then, it says so instead: "Orbit couldn't check which currency your new Safe counts value in just now, so only withdrawals and exits run on it for now. Try again in a moment." No new signature is needed. (one-signature review R3-4)

### Setup and network connections

- Setup status: while the limits are drafted and waiting for a Safe owner's signature, `batch_prerequisites.next` now says to have them signed first (`present_mandate_for_signing` or the owner page) instead of asking to prepare the packages, which can't run yet.
- Setup: setting aside a waiting first setup batch (`discard_setup_batch`) no longer fails with a "Setup finalization" read error before the batch has created the module. A module address with no code reads as nothing allowed yet, as every other setup read already treats it; a failed read at a module that exists still refuses.
- Setup review: when Orbit couldn't test-run the setup batch, `generate_onboarding_batch` now adds `simulation_unverified` (and `simulate_reviewed_setup` adds `unverified` to an unverified result): a `code` (`simulator_missing`, `simulation_slow`, `network_unreachable`, `fork_has_practice_state`, `dev_connection` or `simulation_unavailable`), plain `owner_words` for what to do, and the agent's `next`. On Base, a build without the bundled Base simulator can never test-run the setup; it now says so (update Orbit) instead of suggesting a retry.
- Setup run: a selected package that waits for this Safe's package access is listed in `corridor.packages` as `status: "waiting_for_package_access"` with a plain note, instead of `ok: false` with "Package access for this Safe needs a credential.", and it no longer counts as a failed installation. `credential_required: true` is kept.
- Setup review: `generate_onboarding_batch`'s `effect_review.packages` now lists every selected package the batch grants, not only the packages the chain requires. Each entry keeps `id`, `name` and `version` and adds `required` (true for the packages the chain asks for).
- Setup: a paid package (for example Basic) chosen by an owner whose access code grants that plan is no longer refused at package selection just because the curator shows the code's grant only after Orbit's key for this Safe is minted. Orbit knows a code grants a plan only when the curator's code check reports it (its `perk_tier` field, kept with the accepted code; null or missing is unknown), and the code is checked again before composing. Then `select_setup_packages` records the package and lists it in `paid_access_pending` (with plain owner words in `paid_access_pending_words`), `compose_root` checks paid access again, live, before composing a first setup, `install_package` answers `paid_access_pending` (retry) instead of asking to buy a plan, and `run_quick_setup` stops with code `paid_access_pending` and a waiting package row (`status: waiting_for_paid_access`, `code`, `retry: true`), not "installation failed". Nothing unconfirmed is composed or installed. Without such a code, or with a code for a lower plan, an unconfirmed paid package keeps the normal route: `paid_package_not_at_onboarding` at selection and before composing, `plan_required` at install, never a retry loop.
- Setup status: the `module_deployed` stage now reads `skipped` with the reason "It's created in the setup you approve." from the start, since the module is created in the setup batch the owner approves. Before, it read `pending` until the setup run recorded where the module will be. Only the stage's display changed; the setup run and its record are unchanged.
- Setup: the package-access step's `owner_step` now reads in plain words: the amount in ETH with a few significant digits (rounded up, so a limit is never understated), what it is for ("access to your wallet's packages"), its limit when above the price, and the network fee limit. How the agent pays (wrapping into WETH, the Permit2 allowance, the reserve it keeps) moved to the new `credential_step.technical` (`preparation`, `reserve`). Exact figures stay in `credential_step.quote`.
- Setup run: when the chosen packages need the owner's limits before the setup can be prepared, `run_quick_setup` now says "The limits come first…" with the next step (draft the limits, have the owner sign them, run again) instead of "Instruction preparation failed … mandate_required".
- `orbit-mcp owner-url --tunnel` prints the SSH command to run on your own computer when Orbit runs on another host, and the link that matches it. The local port is never Orbit's own (a local Orbit may already hold it) and is always the same for this install. A one-line hint (on stderr) says to pick another number and change it in both lines if that port is taken on your computer.
- Network connections: `record_rpc_profile` with `kind: "public"` no longer replaces a network's configured own (private) connection. It refuses with `private_connection_kept` and a plain sentence; nothing is changed. A new optional `replace_private: true` switches to the public connection only when the owner explicitly asks for it.
- Add a network: when the page sends Orbit's public connection for a network whose connection is already the owner's own, Orbit keeps the own connection, writes nothing, and answers `kept_private: true` with plain `owner_words` and the current `setup_context`, so adding the network goes on.
- Proposer key approval: `present_proposer_registration` adds `owners`, the Safe's current owners (checksummed), so the owner page can check the connected wallet before asking it to sign. `null` when they can't be read just now; the signature is still checked against the owners when it is submitted.
- Add a network: when Orbit has no network connection for the new network (none set, or none loaded yet), the owner page's setup read answers `not_addressable` with the cause in plain words ("Orbit has no network connection set for Ethereum yet… Choose how Orbit connects to Ethereum, then continue.") instead of a retryable "could not check" that the page polled forever.
- Package choice: choosing a package that has no part on the network (for example, Base's choice sent again while adding Ethereum) now refuses with the package's name and the network in plain words, and a typed code `package_unavailable_on_network` with `package_id`, `package_name`, `chain`, `chain_id` and `default_package_ids` (the network's default choice, when Orbit has one). Nothing is saved.
- Add a network: the `limits_cover_new_safe_first` refusal (setup batch, wallet signing, Safe app proposal) now names the waiting limits draft that adds this Safe and keeps every signed rule: `limits_proposal_id` and `limits_ready: true`. The owner page signs exactly that draft instead of reading a single waiting draft as "more than one set of limits". When there is no such single draft, both stay empty and nothing is guessed.
- Setup review: the protection line now uses the spending plan's guardian line figures (cap, fee cap, gas ceiling) when the plan has one for this Safe, and the same rounding as the plan (up, to four decimals). The two screens therefore show the same amount. Before, each priced the guardian's gas on its own at a different moment ("up to 0.0003 ETH" in the plan, "up to 0.00151 ETH" on the review). Without a plan line, the same pre-setup rule is priced at review time, as before.
- Setup and add-a-network: every setup-scope refusal now carries plain `owner_words` (for example "Pick the wallet you're adding this network to, then continue. Nothing was changed.") and keeps its technical sentence in `next`. Existing codes and choices are unchanged.
- Setup: calling `generate_onboarding_batch` while a setup run is installing the settled package selection now refuses with `packages_installing`, `retry: true` and plain words ("Orbit is preparing your packages. This takes a moment.") instead of "Selected packages are not installed".
  - With no setup run going, it answers `packages_not_installed` with `retry: false`, "Orbit installs your packages when setup continues. Nothing was sent.", and `next_action: run_quick_setup`.
  - A package whose install failed in the last setup run keeps the plain refusal (`packages_not_installed`).
  - A package waiting for package access says `package_access_needed`.
  - A package waiting for a paid plan's access says `paid_access_pending`.
- Setup review: `simulation_unverified` (and a re-run's `unverified`) adds `retry`, true only for infrastructure reasons (a slow or busy connection, a rate limit, a network that didn't answer). A setup that ran but failed its own checks (`setup_checks_failed`), a Safe nonce that moved during the check (`nonce_moved`), the read-only build (`readonly_build`), a practice copy of the network and a test connection each have their own plain words and no "check again". A rate limit is now named (`rate_limited`); causes come from the same classifier the other simulation messages use.

### Gas

- Gas top-ups: saving the same gas top-ups again (the same wallets and amounts, in any field order, amount spelling, address case, or as recipient rows instead of the operator and guardian pair) is no change. The draft keeps its revision, so the prepared setup approval stays current instead of being refused as changed.
- First setup: when the settings really changed after the setup approval was prepared, building the approval (`generate_onboarding_batch`, and the wallet signing path through it) prepares the permissions again from the saved settings, once, and builds the new approval. Before, it refused with `settings_changed_after_compose` and nothing prepared a new one.
- First setup: that re-preparation happens only for a setup batch that never left this Orbit. If the waiting batch was proposed to the Safe app (or its proposal record is unsure or unreadable), downloaded for the owner, or signed by an owner here, Orbit refuses with `settings_changed_after_send` and plain words (reject it in the Safe app, or set the setup aside and choose again), and replaces nothing.
- Funding: the operator funding answer adds `send_amount_usd` (for example "22.80"), the dollar value of `send_amount`, rounded up to the cent, for the page's "About $X". It comes from the module oracle's reference price for the network's wrapped ETH, read on a configured Safe on that network whose module exists. When there is no such Safe or price route, or the price can't be read or is stale, the field is left out. Orbit never guesses.

### Protection (loss check, watchdog)

- Protection: the protection plan (`get_protection_plan` and the owner page's read) adds `plain` with the figures the owner reads: `amount`, `estimatedFee`, `operatorReserve`, `fundingCap` and `shortfall`, each as a short amount with the network's unit (for example "0.000751 ETH"), rounded up so nothing is understated. The exact base-unit fields are unchanged.
- Protection turns on with the setup approval (owner decision, 20 Nov), with the owner's own consent.
  - **The line on the review.** A NEW first setup review (`generate_onboarding_batch`, and the wallet signing path through it) adds `protection_disclosure`. It carries the plain line "Orbit also turns on protection: up to … from your agent's wallet for its guardian's gas, plus network fees of at most …." and the bound limits: `cap_base_units`, `fee_budget_base_units`, `gas_ceiling_wei`, `native_symbol`, `guardian`, `agent_wallet`, `setup_digest`, and `protection_revision` (the hash of those limits).
  - **How the limits are worked out.** They follow the same pre-setup rule a spending plan uses, so they need no module yet: the guardian's reserve at twice the current gas price, less what it holds, plus the transfer fee at that ceiling. They are saved once against that batch's digest and inside the saved review. An earlier review never gets them added.
  - **Showing is not consent.** The owner confirms the line on the owner page with `POST /api/onboarding/protection-ack {safe, setup_digest, protection_revision}`. This needs the owner token and the same origin, and is never an agent tool.
  - **After the batch executes.** Once that exact batch has run, and only with that acknowledgement, Orbit builds a fresh plan under the disclosed gas ceiling and fee budget. It enables protection only when the plan stays inside every disclosed limit and scope. This happens after the owner page's setup finalization, and in `run_quick_setup` (new `protection` field, `turned_on_by: "setup_approval"`).
  - **How the consent shows.** The consent record says `approved_by: "setup_approval"`. This also applies when an agent's `enable_guardian_protection` follows `already_approved_by: "setup_approval"` from `get_protection_plan`.
  - **Outside the limits.** If the fresh plan is outside them (gas above the ceiling, a larger fee, more than the cap, or a different scope), nothing is sent. The answer says network fees moved, and the owner turns protection on as before.
  - **No acknowledgement.** On the chat path, or when no line was shown, protection is asked for after setup, as before.
  - **One enable only.** The setup approval covers protection's FIRST enable for that batch. Its use is recorded (written before anything is sent), and later guardian top-ups follow the usual approval rules. `get_protection_plan`'s `next` for `setup_approval` says "this first time only".
  - **The fallback names the reason.** The words say network fees moved, the guardian needs more than the approved amount, or a wallet in the plan changed.
  - **Spent when protection comes on another way.** If the guardian already had its gas, a spending plan paid it, or protection was turned on explicitly, the setup approval is marked used, so no later top-up can use it.
- Protection: a cached top-up plan is no longer served after the guardian already has its gas. `get_protection_plan` checks the guardian's balance and rebuilds the plan (nothing to send) instead of showing the old amount until the plan expires. `enable_guardian_protection` reads the guardian's balance again at send time: a guardian that already has its gas gets nothing, protection turns on with no transfer, and the answer says `nothing_to_send: true`.
- Protection: when the guardian has run out of gas, `prepare_watchdog` now answers `status: needs_gas` instead of the 400 "Guardian native funding is not verified". The answer carries plain `owner_words` (with the amount), the `protection_plan` to top up (its `plain` figures), and `next`. Nothing is started or sent. A gas read that couldn't tell still refuses as before.
- Protection: when the approved spending plan pays the guardian's gas first, `enable_guardian_protection` now refuses in the owner's words, "Protection is waiting for gas on Ethereum. Once it arrives, you can turn it on.", with `code: protection_waiting_for_gas`, `retry: true`, and the agent's step (run the spending plan) in `next`.

### Owner page

- Owner page, protection: turning protection on again after an earlier attempt shows the gas it sends, the fee and what it is for, and asks for "Approve and turn on protection". Nothing is sent from your agent's wallet without that click unless your setup approval already covers it.
- Console: "Open protection" on Overview goes to the step that tops up protection, with its amounts. Settings › Protection shows the same state as Overview ("Off", with "Turn on"), and says "Protection stays on" only while it is on.
- Settings › Protection: your loss limits show in the same plain words as Rules ("30% or more of the most one action may lose", "0.25% of everything in your Orbit wallets"). Internal wallet names and the extra heading are gone.
- Adding a network: when one wallet fits, setup continues with it instead of asking. A short "Checking your setup…" now says what it is waiting for after a few seconds ("Waiting for gas to arrive on Ethereum.", in your spending plan's words) and offers Check now. When Orbit has no connection for the network yet, the page says so and lets you choose how Orbit connects.
- Adding a network, protection: gas that arrives while the page is open turns protection on with no reload and no click, and a watchdog that hasn't reported yet stays part of "Finishing your setup."
- Settings › Protection: when your guardian needs gas, the page shows Orbit's words, the top-up amount and the network fee, and one "Approve and turn on protection". The click sends exactly that top-up, then turns protection back on.
- Setup and adding a network: when Orbit refuses a step, the page shows Orbit's plain words for it ("Pick the wallet you're adding this network to…"), never the technical reason or internal wallet names.
- Protection top-up: when protection was on and the guardian ran out, the step says "Your guardian needs a little gas to keep protecting your wallet." It says an earlier attempt failed only when this page saw it fail. Check again asks Orbit for the top-up again, including in Settings.
- Adding a network: while an earlier step waits (for gas, say), a later step Orbit can't read yet shows "Up next", not "Status unavailable".
- Funding the agent's wallet: the funding screen has a "Send … from your wallet" button. It sends exactly the amount Orbit shows to the agent's wallet from the owner's connected wallet, on the setup's network, switching the wallet's network first if needed. The owner confirms it in their wallet, and the page's balance check picks it up when it arrives. The address and QR code stay for anyone who sends from elsewhere. There's no button while the figure is only a minimum ("At least …") or the last figure is held through a failed check.
- After a send, the page shows "Sent, waiting for it to arrive." with a link to the transfer, and doesn't offer the button again for that wallet and network, whatever the amount, until the agent wallet's balance goes up or 15 minutes pass, even after a failed check, a reload or navigation. If the wallet ends without a clear answer, the page says "Your wallet didn't confirm it. Check your wallet's activity before sending again." and offers no retry. "Nothing was sent" is said only when the wallet clearly refused, wasn't connected, or stayed on another network. A HyperEVM amount whose price has expired is never sent; the page waits for the fresh one.
- Rules page: the plan layout read no longer turns a missing move (`upgrade` or `layout_move` null, as on a fresh free install) into `{"adds": null}`, which crashed the page. Both stay null when there is no move.
- Limits review: in first setup, before the owner's setup batch creates the module (no code there yet) of a setup Orbit planned, the cap rows show plain dollar amounts, from the planned accounting currency (the US-dollar reference). When the currency really can't be read, a row reads "500 (amount shown when Orbit can read your wallet's currency)" instead of "(could not be read just now)".
- Limits rows: the loss breaker reads plainly, each setting once with its unit:
  - "An action counts as losing when it loses: 30% or more of the most one action may lose"
  - "Pause after this many losing actions: 2 in one loss window"
  - "Pause when losses in one window reach: 0.25% of everything in your Orbit wallets"
  - "Loss window: 4 times the wait between actions"

  These replace "Breaker: bleed threshold … bps of NAV … × the on-chain cooldown". The signed values are unchanged.
- Limits rows: whole-portfolio caps now read "20% of everything in your Orbit wallets" (a network overlay: "… on this network"; a single-wallet document: "… of this wallet's value") instead of "of GLOBAL NAV". On the owner page, the perpetuals rows show only when a perps package (the legacy perps package or the Pro perps layer) is installed on a configured Safe or selected in a recorded setup plan (an unreadable record shows them). The signed document and its message are unchanged.

### Fixes from the final browser runs

- Owner page, adding a network: "Checking who controls your wallet." no longer replaces "Sign your limits first." or "Approve your setup." every 20–25 seconds. A check that can't be read keeps the screen the owner is on, and the check carries on in the background. The proposal-key step no longer flashes for a moment on the way to Gas top-ups.
- Owner page: a finished setup with only the backup unsaved no longer reads as unfinished. Overview leads normally with a "Save your backup" item, the badge reads as running, and the console offers "Save your backup" instead of "Resume setup". A reload on the backup screen comes back to it until it is saved or put off. The copy-by-part buttons sit under "Other ways to save", so the screen leads with one Download.
- Owner page, protection: when Orbit refuses to turn protection on yet, the page shows Orbit's words, or "Protection isn't on yet on <network>. It turns on when its gas arrives. Nothing was sent twice." It no longer says the request is "still being confirmed".
- Owner page: while Orbit's last setup run is still being read, the screen is one quiet "Checking your setup…" line, without a heading saying the wallet isn't created yet and without a Start button under it.
- Owner page, Approve with your wallet: as soon as the wallet signs, the page says "Approved. Finishing your setup…" while Orbit sends the setup, instead of about 12 seconds with no change.
- Console: "Your workspace could not be read." now recovers by itself (Orbit is read again every few seconds), and that screen no longer shows an agent badge that could disagree with the other pages.
- Owner page: a reload while Safe's service is briefly unreachable no longer opens setup on a finished wallet. A step Orbit couldn't check right then counts as unknown, so the console opens instead.
- Owner page, protection: while Orbit waits for the guardian's gas, the page says so in Orbit's words ("Protection is waiting for gas on Ethereum. Once it arrives, you can turn it on."), checks again by itself, and tries again once the gas has arrived. It's never shown as an error.
- Console Rules: each setting shows once, in the same plain words as the limits review ("An action counts as losing when it loses: 30% or more of the most one action may lose", "Pause after this many losing actions: 2 in one loss window", "Pause when losses in one window reach: 0.25% of everything in your Orbit wallets", "Loss window: 4 times the wait between actions"). A per-network row that only repeats the general setting, such as "Actions per day · Base: No limit", no longer shows outside editing. The limits editor and the protection panel use the same plain names, with "Your loss limits" instead of "Signed loss policy".
- When the gas for protection already arrived through the spending plan, the page turns protection on by itself, with no click, even after an earlier "waiting for gas" answer. A request already in flight is never sent twice.

### Fixes from the overnight browser run

- Owner page, end of setup: "Finishing your setup." no longer flips with "Fund your Orbit wallet." while Orbit checks again. A re-check keeps the last answer on screen until the next one arrives. "Your setup is approved." no longer flashes for a moment before the finishing list.
- Owner page: the backup screen no longer moves on by itself. Once shown, it waits for the download, or for "I'll do it later" when Orbit says the backup doesn't hold setup up.
- Owner page, first setup: "Continue with this wallet" no longer replaces a network connection the owner already saved (or one set in Orbit's environment) with the public one. The public connection is recorded only where none exists.
- Owner page, setup: a status check that fails no longer replaces the screen with "Setup status could not be read." The last screen stays, with the funding address, QR code and amount, and the next check follows by itself. The error screen shows only when nothing was read yet.
- Owner page, Overview: while setup is unfinished, the headline reads "Let's finish setting up your agent. The next step is below." It no longer says "Nothing needs you." above a setup step that needs the owner.
- Owner page, copy: the package screen no longer says every package is "free and all on" (Token Transfers starts off), and Tokenized Stocks says what it is. The funding screen no longer shows Orbit's technical estimate note (gas prices, unpriced costs). "Your Orbit is ready." ticks "Backup saved" once the backup is saved.
- Owner page, adding a network: the source wallet's packages are copied only where the new network offers them. Arriving no longer shows "Your package choice couldn't be saved."
- Owner page, limits review in the console: a first set of limits reads as plain settings, one value each. A change reads "old → new" with whether it loosens or tightens. Rows no longer repeat "Awaiting your signature", and the header says Active as soon as the signature activates the limits here.
- Owner page, proposal-key approval: the connected account is checked against the wallet's owners before the wallet is asked to sign. A different account sees "This account isn't an owner of this wallet. Switch to it in your wallet, then approve again." with the owner's address, and nothing is signed.
- Owner page, limits review: a first set of limits shows the main caps up front (per action, per day, position and protocol shares, and perp leverage when set). Every other setting is under "All settings".
- Owner page, Settings → Wallets: a wallet whose setup isn't finished is marked "Setup not finished", with "Continue setting up" to go back into it.
- Owner page, adding a network: after Add, there are no connection or "Confirm your setup" screens. Owners Orbit read from the source wallet are recorded at once. Where it couldn't read them, the one owner question's Continue records them.
- Owner page: reloading during setup no longer sends the owner back to "Gas top-ups" in the same tab. The page remembers that tab's own review of gas top-ups and token transfers (another tab's never counts). Continue on a list Orbit already holds as confirmed, unchanged, no longer saves it again. Before, that re-save made the prepared approval stale, so approving with the wallet failed.
- Owner page: in a first setup the agent's limits are signed in the wizard, on Approve. The limits card no longer sends the owner to the console's Rules page to sign. When the setup can't be prepared until the limits are signed, Approve asks for the limits signature first and then prepares the setup.

### Fixes from the overnight browser run (round 3)

- Owner page, Approve: right after the limits are signed, the page no longer shows "Your setup couldn't be prepared" while Orbit is still installing the packages. It shows the preparing list, starts Orbit's install once, and asks again every few seconds until the setup is ready. When Orbit has already prepared the update, the page picks it up by itself, and "Check again" asks again.
- Owner page: "Your agent's wallet is ready. Save its backup." no longer moves on by itself once Orbit reports the new wallet. It waits for the backup to be saved, or for "I'll do it later" when Orbit says the backup doesn't hold setup up, and stays through the reconnect that follows.
- Owner page, first setup: right after funding, the page shows "Your agent's gas has arrived." with the amount received, who will own the wallet, and "Start Orbit setup", as in the approved design. That click also covers creating the wallet, which follows by itself. Without the click, creating the wallet never starts.
- Owner page, Approve: "Your agent's limits" shows the main caps (per action, per day, position and protocol shares, perp leverage), with every other setting under "All settings". Long values no longer squeeze the setting names to one letter per line.
- Owner page: no more passing screens on the way. "Your setup is approved." no longer flashes inside the finishing list, and a reload no longer shows the network picker for a moment before Orbit says the access code comes first.
- Owner page: a package Orbit gives no name for reads in words ("Tokenized Stocks"), never as its raw id. A reload on the package or gas top-up screens keeps the owner there instead of taking the defaults and jumping ahead to Approve.
- Owner page, Settings → Wallets: each wallet names the step that is actually open: "Setup not finished" with "Continue setting up", "Protection off" with "Turn on protection", or "Backup not saved" with "Save backup". A finished wallet with an unsaved backup no longer reads "Setup not finished".
- Owner page, Overview: on a wallet whose setup steps Orbit can't list, the setup card still shows "Continue setup", so "The next step is below." always has something below it.
- Owner page, reloads: after a reload the page shows a quiet "Checking your setup…" until Orbit answers, instead of passing headings ("Approve your setup.", "Your setup is approved.", "Finishing your setup.") before the real one. The network picker no longer flashes while Base is being chosen.

### Fixes from the rc.4 staging test

- A Hyperliquid order or spot sale no longer stops for hours because a provider's server couldn't read Hyperliquid's data. When every network connection answers such a read with "out of gas", a timeout or nothing at all, Orbit now asks them all once more after a short pause. If that fails too, the order is refused with "Nothing was sent. The network connection couldn't read Hyperliquid's market data just now; try again in a minute." Before, it was refused as a failed limits check, or (for the account reads your perp limits use) as "Orbit couldn't read your Hyperliquid account … can't be checked against your limits". Neither was a limits problem. (#365)
- For agents: the refusal is `rule: core_read.unavailable` (simulation `policy.verdict: deny`), and execute_action answers `code: check_unavailable` with `retry: true`. It never answers `policy_evaluation_failed`, `global.caps.max_perp_leverage.unverifiable` or `global.core_exposure.unverifiable` for this. Its `remediation` adds: "If this keeps happening, health_check's core_precompile_probe shows which connection can't read Hyperliquid data." A read where the connection and Orbit's reference differ is still refused at once and not asked again, and so is a read with no reference established. The extra pass adds at most about 10 seconds to a read. A read that fails for another reason (for example a connection that doesn't have the block yet) keeps its earlier refusal. (#365)
- The "couldn't check right now" `next` for a reading that didn't come back now ends "Try again in a minute." (was "in a moment"). (#365)

### Fixes from the rc.5 staging test

- health_check: while Orbit's first background check is still running, the `mcp` heartbeat note reads "Orbit has just started; its first background check is still running." When an earlier run's heartbeat age is shown (`age_s` set), it adds "The time since the last check is from before it started." The note shows only while this Orbit took over less than the heartbeat's stale window ago and hasn't finished a check of its own. Past that, a silent `mcp` heartbeat reads `status: "stale"`, however long Orbit has been running. An Orbit that takes over from one that stopped (without a restart) now gets the same window, instead of reading stale at once.
- Owner page, first setup: the step bar shows the five approved phases, Start, Fund, Create, Approve and Protect. Choosing what the agent can use is now part of Approve.
- Owner page, first setup: setup takes the default packages, and Orbit's own gas top-up amounts, without showing those screens. "What this setup allows" on the Approve screen lists them, with a Change link that opens the package screens. After Change, every screen shows as before. If the defaults can't be taken (the list can't load, a package isn't available, saving fails or takes more than a few seconds), the screen shows instead. Adding a network is unchanged.
- Owner page, first setup: choosing the agent's limits now reads as the first half of Approve. The heading is "Approve your setup.", the packages the setup will grant are listed with Change, then "How careful should your agent be?" and "Continue to approve". Approving with the wallet follows on the next screen.
- Owner page, first setup: after the owner's Start Orbit setup click, every step that only Orbit does runs by itself, including the module step. Before, only the proposer and handover steps did, and any other step stopped at a Continue setup button. A step that's still not done after its run is tried again after the next check, up to three times, before the page asks.
- Owner page, first setup: a module step that is still to do is treated as part of the setup the owner approves. The page lists it as "It's created in the setup you approve.", moves on to the next step, never runs it on its own, and never asks to continue for it, even with an older server that still reports it as the current step.
- Owner page, Approve: "What this setup allows" lists every package the setup grants, with the gas top-up and token transfer details under their packages.
- Owner page: a module step that Orbit reports as created in the setup you approve counts as made, so recording a new wallet and its proposer step no longer wait on it.
- Owner page, Approve: when Orbit couldn't test-run the setup transaction, the page shows Orbit's own reason. "Test-run again" appears only where trying again can help.
- Owner page: with an access code, a paid package that is still waiting for the code's access shows Orbit's words where the packages are listed. Preparing the setup then waits, with Try again and "Choose again without it", instead of showing an error.
- For agents: a finished `get_quick_setup_run` now carries `outcome`, the compact part of the run's answer: `reached`, `complete`, `stopped`, `stopped_code`, `safe`, `module`, `next`, the owner's step when there is one (`owner_batch_ready`, `primary_action`, `proposer_approval`, `credential_step`), and the owner-facing lines `next` may ask the agent to show (`settings`, which the owner's batch signature also approves, `mandate_why`, `mandate_offer`). Fields the run left empty are left out. A run that failed gives only its own `code` (when it has one), `message` and `next`. It never gives an earlier run's owner step, even when that earlier result is still shown under `result`. The full result is still under `result`, unchanged. An agent waiting on a run that went on in the background no longer needs to run quick setup again to read what to do next. The tool description says so.
- Guides: orbit-onboarding (quick setup polling line).
- A swap refused because it would return less than its minimum now says so at the top of the answer as well. For agents: when the exchange's own revert (`swap_failed`) is worded as the minimum, meaning the nested `refusal.code` is `return_below_minimum` with both `refusal.limit.expected_out_raw` and `refusal.limit.min_output_amount_raw` present, the simulation's top-level `error.code` and execute_action's `onchain_error_code` read `return_below_minimum` (was `swap_failed`). This includes a failed swap whose minimum is at or above the quote's expected return. The module's own check keeps its code: `error.code: amount_out_too_low` is unchanged, with the same `refusal`. A swap that fails for any other reason, or without those two values, keeps `swap_failed`. The revert's `selector` and `raw` are unchanged in every case.
- For agents: a failed simulation that carries a worded refusal now also has it as a top-level `refusal`, the same object as `policy.refusal`, where execute_action already puts it.
- Owner page: on a fresh install that needs an access code, setup now asks for the code first. Before, the page saved Base as the first network on its own, Orbit refused that until a code was accepted, and the owner saw "Setup status could not be read" above a network picker whose Continue failed the same way, with no way to reach the code step. The page now chooses no network while a code is needed. If Orbit still refuses a save because a code is missing, the page reads the status again and shows the code step instead of an error.
- Owner page: setup failures each have their own sentence. When the setup status can't be read, the page shows only that sentence and Check again, with no network picker below it. When the network choice isn't saved, the sentence says so. When this Orbit rejects the page's link, the page shows only "This page needs a fresh link. Ask your agent to open your owner page again.", the same sentence the page shows when it can't open at all.
- A fresh install's first answer is shorter and asks one thing at a time. When an access code is needed, the agent first asks only "Do you have an Orbit access code?" and waits for the answer. The one next step is `orbit-mcp init`: the agent runs it itself when it can, or asks the owner to run that one command. Then the agent records the code, and Orbit's setup status guides the rest (browser or chat, keys, network connection, setup). When no code is needed, the first question is browser or chat, then the same one step. For agents: `orbit_status` in diagnostic mode has a shorter `fix` list. The wizard and chat paragraphs are gone from it, and so is the paid package-access step, which now comes only after a Safe exists. The `fix` items are steps to follow in order, not text to relay word for word. They also say to open the owner page with open_owner_wizard after init, not to start owner-serve, and not to paste or build the page's link.
- The diagnostic-mode server instructions no longer show a doubled full stop after the problem.
- Before a Safe is set up, the all-zero placeholder address from `orbit-mcp init` no longer reads as a Safe in these places: get_billing_status, get_portfolio's all-Safes answer, list_safes, get_context and refresh's per-Safe report. For agents: get_billing_status and get_portfolio give `safe_address: null` with `safe_note: "No Safe is set up yet."` for the placeholder. list_safes gives `safe: null` with the same `safe_note`, and get_context adds that `safe_note` when the default is the placeholder. refresh's per-Safe report gives `safe_address: null` and `note: "No Safe is set up yet."` instead of the unrooted-Safe steps. A real Safe without an instruction root keeps the same text as before. The owner page's own Safe list is unchanged. Other tools still show the placeholder address.
- Owner page, first setup: after Connect wallet, the page shows the connected wallet ("This wallet will own your Orbit wallet:") and records it only when the owner clicks Continue with this wallet. Switching accounts in the wallet updates the address shown first. Before, the account the wallet extension had active was recorded at once, so a Safe could be created for an account the owner didn't mean.
- Owner page, funding: the amount to send no longer disappears when a later balance check fails or comes back without a figure. The last amount Orbit gave for that wallet stays on screen with "Checking again…" until a new one arrives.
- Owner page, setup progress: "Prepare module" is no longer listed as Up next between finished steps. The module is created inside the setup the owner approves, and the row appears once it's done.
- Owner page, setup progress: when Continue setup is the only way forward, the page now says "The next step needs your go-ahead. Continue setup when you’re ready." Before, it said "Orbit is ready for the next step.", which read as if setup would move on by itself.
- Owner page, limits step: the page no longer cycles between "Proposer verification unavailable", "Your Orbit wallet is ready." and the package screen when the Safe service briefly can't confirm Orbit's proposal key. A check that can't answer keeps the page on the step it was on, and "Your Orbit wallet is ready." shows once per wallet.
- Owner page, limits step: when the setup can't be prepared yet and limits are waiting for a signature, the page shows "Sign your agent's limits" so they can be signed on their own, instead of a package screen whose Prepare can't run.
- Owner page: "Set your agent's limits." now says what they are for: "Limits cap what your agent can do with your Orbit wallet, such as how much it can move in one action or in a day. Orbit refuses anything outside them."
- Owner page: in the limits review, long explanations wrap inside their column on very wide screens, so the setting names stay readable.
- Turning on protection no longer asks the owner to approve again because Base's network fee moved a little. Base's fee includes a data fee that changes every block, and the approved plan's fee budget already allows for it moving. Before, any small rise in it, or a small gas price rise (0.16 % was seen), made the refreshed plan look more expensive than the approved one. Now, while the gas price stays within the plan's reviewed gas ceiling and today's fee fits the approved fee budget, the same approval covers the refresh. Nothing is ever sent above the funding cap the owner was shown, and right before sending Orbit checks that today's network fee fits the fee budget the owner was shown (Base's data fee can't be capped in the transaction itself, so this is a check, not a hard limit). A refreshed plan keeps the approved fee budget, so a small fee move between the refresh and the send doesn't stop it either. A rise past the reviewed ceiling or the approved fee budget still needs a new approval, as before. The same applies to a guardian line in an approved spending plan, and to the retry of a saved guardian transfer. (#152)
- When a new approval really is needed, the agent is told what changed in plain words: "Network fees moved beyond what the user approved", "The guardian now needs more than the funding cap the user approved", or "The funding plan changed from the one the user approved". Before, it always said that gas rose past the funding cap, even when the amount had fallen. For agents: enable_guardian_protection's `next` starts with that sentence, followed by the same step as before ("Show the user this new plan and call enable_guardian_protection with the revision it shows after they approve it."). (#152)

### Limits, adding a network, and perps

- Signing limits for your Safes no longer waits on each Safe's currency read in turn. Orbit reads them all at once, with one overall deadline: Orbit's existing time limit for reading your Safe's owner wallets. A connection that answers within that time but slowly, across several reads, can now be refused where it once went through. Nothing is changed, and you're asked to try again, as before. (one-signature review R3-1)
- A new network's setup skips the limits step only when the agent key Orbit uses now is the one its approval was given for. If the agent's key was replaced since then, the new Safe would be made at another address, so setup asks for the limits to be signed again instead of creating a Safe the signed limits don't name. Before, setup went ahead, and increases on all your Safes stayed refused until new limits were signed. (one-signature review R3-2)
- For agents: sending the same setup approval answer again (same `confirm`, same signature) gets the first answer back from either surface, chat or the owner page. There's one exception. A first setup answered on the owner page is not given back to chat: chat gets `owner_page_needed`, as it would for a first setup. The audit line for a repeat says `repeat_of_confirm`, not `owner_signature`. (one-signature review R3-3)

### One signature for the spending plan and the first limits: fixes from acceptance

- If Orbit stopped in the middle of the one-signature approval, before your first limits were saved, the approval could no longer be offered on that computer. After the restart, retrying the approval brings the same question back, and one signature approves the spending plan and the limits as before. Orbit no longer counts limits that were never saved as limits that once applied. Limits that did apply and were later removed still count, so nothing becomes less safe. (DIA-4130)
- In a first setup, if the spending plan runs out of time while it's being approved, the answer now says to approve the plan on its own on your owner page. Before, it sent the agent to a chat step that can't be used until your Safe exists. For agents: `next.tool` is `open_owner_wizard` in a first setup, and still `present_funding_plan_for_signing` once a Safe exists. (DIA-4130)

### Owner page, with the second server round

- Approve: when Orbit includes protection with the setup, Approve shows its line ("Orbit also turns on protection: up to … from your agent's wallet for its guardian's gas."). The owner's approval click records the acknowledgement of exactly that line first. Afterwards protection turns on by itself, and the page shows it happening with no click. If network fees moved past what was approved, the "Turn on protection" step comes back.
- Protection figures read as Orbit's plain amounts with the network's unit, never at full precision.
- Approve: the limits draft Orbit names for this setup is the one signed, even when the agent drafted it. A single waiting draft is never called "more than one".
- "Test-run again" shows only where Orbit says trying again can help.
- When Orbit keeps the owner's own network connection instead of a public one, setup carries on. When a network has no connection yet, the page shows Orbit's sentence and the connection choice right there, instead of "keeps checking" forever or a trip to Settings.
- Adding a network: a package Orbit says that network doesn't offer is dropped from the choice and the rest is saved, instead of "Your package choice couldn't be saved".
- Console: while a wallet's setup is open, the bell lists it under "Needs you" and the header badge reads "Setting up" instead of "Agent running".
- Funding the agent: "About $X" shows under the amount when Orbit gives a dollar figure for it, and nothing when it gives none.
- Approve: when Orbit hasn't installed the packages yet and no setup run is going, the page starts the run, which installs them, and then prepares. When an earlier update was already sent, downloaded or signed, the page says so in Orbit's words ("Your earlier update is still waiting.") and doesn't replace it.

## 0.1.8-rc.5 (2026-11-19)

### Live-test fixes: setup, wording and reads

- A new install asks for the access code first. For agents: on a blank install `orbit_status` leads its first `fix` line with "Do you have an Orbit access code?" before the browser-or-chat question; while `get_onboarding_status` shows the `access_code` stage, `ask_first` is `{id: "access_code", question, record_with: "record_access_code"}` with the surface question under `ask_first.then`, and the stage entry has `id: "access_code"` like every other stage.
- `health_check`: the acting Orbit's own `mcp` heartbeat reads `status: "starting"` (not stale) until its first background check finishes; `renewal.next_check` is never a past time (a missed check shows `next_check: null` and `next_check_due`); a Safe whose connection can't read older balances shows `past_balances: "not_readable"` beside `past_activity`.
- `get_billing_status` no longer tells the agent to read `get_billing_status`, and its renewal step names no mandate field.
- `get_add_network_gas_check` always says something: an already-added network, or one with enough gas, gets a `message`; a shortfall reads as a read (no "nothing was sent", no "try again"). Gas-route refusals no longer say "Relay route".
- Simulation words: an amount Orbit couldn't read says so once, without "units" or "(not priced)"; a Hyperliquid perp/spot transfer is restated with its amount and direction; a refusal by the per-action cap or the action-count limit states the value hit and the limit, the same sentence for the same rule (`policy.limit_in_words`).
- `get_swap_quote` refuses a zero amount and a swap of a token into itself in plain words, and takes `amount: "max"` for the Safe's whole balance of the input token, read when quoting.
- HyperEVM's `USD₮0` can be named by its listed symbol or `USDT0`, only at its listed address; any other token calling itself so is not picked by name.
- CLI: `orbit-mcp call <tool> '<json object>'` takes the object as the tool's whole arguments.
- `get_cctp_attestation` without `source_domain` takes it from the route Orbit recorded with that burn.
- `get_perp_market_data` `funding.next_payment_at` is the next payment, never a past one.
- `list_actions` carries `kind_meaning`: `kind` is the module's instruction type (Hyperliquid trading is kind harvest), not what the action does; `amount_units` states the withdraw-to-HyperEVM amount's HyperCore units under either param name.
- `get_first_action` `reason` no longer carries a raw connection error.
- `get_oracle_price` `base` is the token to price, not the Base network; the read-write build also takes a symbol naming one of the Safe's tokens.
- Bridge refusals are in plain words (LayerZero, an Across send Orbit couldn't watch arrive, a transfer that doesn't match the signed route), and a bridge larger than the Safe's balance is refused before it is tried.
- `preview_action` and the build refuse a Hyperliquid `cancel_order` slot outside the package's order slots.
- `prepare_gas_route` states the delivered amount without rounding it up, in line with `deliver_raw`.

### Subscriptions

- When your provider ends your paid plan, Orbit now agrees at once. Before, Orbit kept saying the payment was still being confirmed and refused a new subscription until its own end date passed, sometimes hours later. This happens only when the last payment is confirmed and your provider's records already include it; otherwise Orbit keeps waiting, so nothing is paid twice. The end of your plan and its grace period now come from your provider's dates, not Orbit's own estimate. (#347)
- For agents: a payment record moves from `active` or `awaiting_index` to `expired` when the curator's billing shows no current layer for the tier, the record's payment was seen settled in the curator's index, and `indexed_as_of` is at or after that payment. Its `next` then reads: "The paid plan has ended and nothing is waiting to be paid. To subscribe again, show the owner the price with present_subscription_quote, then call confirm_subscription once they agree." A new quote is allowed from `expired`. A payment the curator has not shown settled, or a collection answer that pulled or may be pulling, keeps `awaiting_index`. Orbit's own end date is used only when no settled payment time is on record (including records written before this version). (#347)
- A renewal or subscription approval refused because the installed subscription package is older than the version its publisher signs now no longer stops with no step. For agents: `prepare_subscription_approval` answers `code: package_reinstall_required` (`retry: false`, with `next`: install the package again with install_package, then try again); `renew_subscription` carries the same `code` and `fix` under `approval_unavailable`. (#347)

### Fixes from the rc.4 staging test

- Your agent's gas is now judged at the fee its next send actually pays, not the network's going price. Before, health_check could say the agent can pay for its next action and the simulation say "Ready to send" while the send itself was refused for insufficient funds. Now the simulation says "Won't go through yet: your agent's wallet needs more gas on this network. Nothing was sent." and execute_action refuses before sending. For agents: execute_action answers `code: operator_gas_short` (`sent: false`, `retry: false`, `balance_wei`, `needed_wei`, `next`), the simulation carries `policy.operator_gas`, and a node's own "insufficient funds" answer is recorded `never_broadcast` at once (reason `operator_gas_short`, disposition `inform`), never "the broadcast outcome is UNKNOWN". (F-37)

- A move of money to another network is refused before it is tried when you have no Safe there that Orbit looks after: "You don't have a Safe on Ethereum that Orbit looks after, so nothing was sent. Add Ethereum first, or move the money to a network where you have a Safe." Before, the trial run passed and the money would have gone to the same address on that network, with nothing there to receive or claim it. A recipient that is neither your Safe there nor one you set up for that move is refused too. For agents: `code: bridge_destination_no_safe` or `bridge_recipient_not_allowed` (`retry: false`); a recipient set in `bridge_intents` that isn't a Safe there must also be allowed by the module on that network. (F-38)

- A simulation result that is past its time (`sim_receipt.valid_for_s`) when you ask to send is now refused, as the execute_action description says, instead of being quietly replaced by a fresh run. Nothing is sent; simulate again. For agents: `code: simulation_stale` with `age_s`, `valid_for_s`, `retry: false` and `next`. A result that runs out while execute_action is already working is still renewed once, as before. (F-16)

- Swap refusals now say the same thing every time, in plain words. A swap whose minimum leaves no room below the expected return says "This trade was refused because it would return less than the minimum. It was expected to return …, and the minimum is …." instead of "the token contract refused it"; a swap the exchange itself refused says "the exchange it was routed through refused it". A loss refusal no longer quotes an estimate that is under the limit (a very small trade, or a moved price): it names only the limit. Every wait refusal says how long is left; when Orbit can't read the last trade's time it says "Try again in" the whole wait. When a trade passes its simulation but fails when Orbit tries it again just before sending, the answer says so: "Won't go through: the price moved since the simulation, so the trade failed when Orbit tried it again just before sending. Nothing was sent. Get a fresh quote and try again." For agents: the module's cooldown error now decodes as `ongoing_cooldown` (`known: true`), never `unknown` / "Unrecognized revert selector"; `refusal.limit.left_s` is always a number (`left_s_is_upper_bound` when it is the whole wait); a loss refusal carries `estimate_within_limit`; an execute-time `sim_failed` carries `in_words` (also its message) and keeps the old text in `technical`. (F-03, F-08, F-15, F-41, F-42)

- A perp order Orbit couldn't check because a reading didn't come back (for example the network connection missed one answer) now says "Won't go through yet: Orbit couldn't check it right now, so nothing was sent. Try again in a moment." Before, it said "your limits don't allow it", which was wrong: your limits had nothing to do with it. For agents: `next` is the new "couldn't check … right now" sentence, and execute_action answers `code: check_unavailable` with `retry: true` (rules `core_quote.quote_unpriced`, `core_quote.unreadable`, `core_quote.settling`) instead of `policy_denied`. (F-19)

- Pausing your agent now shows where you and your agent look. health_check lists it as something holding actions ("Your agent is paused: new trades and new positions wait until you resume. Closing or reducing a position still runs."), get_portfolio says the same, and a simulation while paused says "Won't go through yet: your agent is paused. Nothing was sent." For agents: health_check and get_portfolio (both a single Safe and `*`, under `global`) carry `execution_paused` (`true`, `false`, or `null` when it couldn't be read, with a `blocking` entry `what: execution_paused`), and `execution_paused_note` while paused. This is Orbit's own pause, not the on-chain guardian pause (`guardrails.paused`). (F-29)

- On a HyperEVM Safe whose Hyperliquid signer is stopped or not registered, an action no longer leaves a "needs a human" item saying Orbit didn't check for leftover stop-loss or take-profit orders. Orbit now looks at your open orders first: when none it placed is still open, there is nothing to do, nothing is added, and the earlier items of that kind are settled quietly. When one is still open, the item says so: "…and a stop-loss or take-profit order it placed is still open. Check your open orders." For agents: `hl-close-unprotect-…` rows with `reason_code` `stopped` or `signer_not_registered` are created only then; the others move to `settled` (disposition `silent`). (F-17)

- When Orbit's Hyperliquid signer has been removed at Hyperliquid, setting a stop-loss or take-profit and changing a Hyperliquid account setting now say the real reason: "Orbit's Hyperliquid signer is no longer registered for this Safe at Hyperliquid, so Orbit can't act there. Nothing was sent." Before, they said "You told Orbit to stop using its Hyperliquid signer" and named a tool that doesn't exist. For agents: the answer's `state` is `signer_not_registered` (protect_position and the other protective-order tools) or `kit_not_registered` (apply_hyperliquid_account_change), with `next` naming prepare_hyperliquid_signer and then set_hyperliquid_agent_stopped; a stop you set yourself names set_hyperliquid_agent_stopped (there is no `resume_hyperliquid_agent`). (F-18, F-34)

- Right after you move money to another network, your total no longer turns "can't be confirmed" and the summary no longer leaves out the network it left from. The transfer counts as in transit from the moment it is sent. For agents: the operation's saved send details are now JSON (`call` was a string before, which read as "unparseable … not a bridge"), rows written by 0.1.8-rc.4 are read in both shapes, and a just-sent bridge is listed in `bridges_in_flight` and credited once its own receipt shows it left the Safe. (F-23)

- When an Orbit process has ended but its host app hasn't cleaned it up yet, the next Orbit no longer waits behind it with claims and background checks switched off. An ended process is no longer counted as the one in charge. For agents: health_check's `instance` no longer stays `observing` behind a holder that has exited (a zombie process); the next health_check takes the acting role. (F-39)

- With limits signed for all your Safes together, the actions-per-hour and per-day counts in get_portfolio are now the counts your limits actually check: actions on all your Safes together, the same number on each Safe, with "Your limits count actions across all your Safes together, so this number is the same on each Safe." Before, each Safe showed only its own actions, so a Safe could look like it had room while the hourly limit was already full. For agents: `policy.derived.cadence` carries `scope` (`all_safes` or `this_safe`) and, when it is `all_safes`, `scope_note`; `hour_used` and `day_used` are counted in that scope. (F-22)

## 0.1.8-rc.4 (2026-11-18): setup with fewer steps (lane V18-SETUP)

### Check these before you update

- Orbit before 0.1.8-rc.3 lists the Hyperliquid package's newest version (hyperliquid-perps 0.1.14) as rejected, and reading its details fails with "manifest rejected". Wallets with an earlier version keep trading. Adding Hyperliquid to a new wallet, or taking 0.1.14 (it adds the HYPE spot sale; you sign that update), needs 0.1.8-rc.3 or later.
- Saving your recovery backup no longer comes before funding (this reverses the 0.1.8-rc.3 line below). Setup does not wait for it; your agent asks for it once setup is done, and keeps saying it is unsaved until you save it. This is expected, not a skipped step.
- Early access: a new setup starts with an access code. Your agent asks "Do you have an Orbit access code?" first (or uses the code already in your first message), and nothing else in setup runs until a valid one is given. An existing install with a key or a set-up wallet isn't asked. A key that needs an access code says so: "This key needs an access code. Ask the Orbit team for one." (`[packages] private_beta`, on in this release; agents see `access_code_needed` and the `access_code` stage.)
- In chat, after the gas for setup arrives, your agent tells you, shows what package access costs, and asks "Start?". Your Safe is created only after you say start.
- The care level you pick now also sets the wait between your agent's actions (Cautious 10 minutes, Balanced 2 minutes, Active 30 seconds). A wait you chose yourself is kept. 30 minutes stays a choice in Settings.
- Reading your balances now answers within about 45 seconds. When Orbit can't finish reading a network in that time, you see your last saved balances with a note that Orbit is still catching up, or a total marked partial. This is expected, not a lost balance: Orbit keeps catching up in the background, and a later read shows the rest.

### Limits, adding a network, and perps

- Adding a network no longer freezes your other wallets. A new wallet counts toward your signed limits only once its setup has run. When your limits cover your wallets, sign the limits update that names the new wallet first; its setup is prepared after that (an agent sees `limits_cover_new_safe_first` until then).
- One signature for your spending plan and your limits (0.1.8-rc.5). When setup needs both (a new network, or your first limits), you sign one short message instead of two. It starts "Orbit setup approval: spending plan and limits", names each Safe with its network and chain number, marks a Safe that isn't created yet "not created yet", and has one check code. That Safe is covered only if it is created at exactly the address shown; until then it counts for nothing, and if it is never created it stays listed until you next sign new limits. It always comes with every limit in plain words, and only for limits that keep the rules you already signed and add the new Safe, or your first limits drafted from your setup answers; other limits are signed on their own. Before your first Safe exists you approve it on your owner page. The new Safe must use the same wallets and approval threshold as your existing Safe, and count value in the same currency as your limits (US dollars and USDC count as the same); before a Safe exists, its currency is the one your setup gives it, and if your setup doesn't fix it yet the two are signed separately. If a created Safe's currency doesn't match, only withdrawals and exits run on it until you sign new limits. If everything doesn't fit in 8 lines, you sign the two separately, as before. Downgrading Orbit after signing limits that name a Safe not created yet: the older Orbit can't read them, so new risk pauses (exits still run) until you update again or sign new limits there.
- For agents: `present_setup_approval_for_signing` (drafts the limits when none are waiting, then answers the combined `message_to_sign`, `signing_link`, `confirm` and `check_code_parts`) and `submit_setup_approval_signature` (`confirm`, `signature`, `signer_address`; activates the limits, then approves the plan; `status` is `approved`, or `limits_active_plan_not_approved` when the plan needs its own signature). Answers also carry `mandate` (every limits row; show them word for word first), `limits_change` and `limits_currency`; before the first Safe exists, `answer_on: owner_page` and no signing_link. Refusals: `combined_too_long` and `combined_not_available` (follow `next`), `owner_page_needed`, `predicted_safe_owners_differ`, `limits_currency_unreadable`, `no_common_owner`, `operator_signature`, `predicted_safe_changed`, `predicted_safe_not_yours`, `predicted_from_earlier_install`, `factory_not_pinned`, `setup_inputs_unreadable`. The owner page has the same pair (`/api/onboarding/setup-approval/question` and `/approve`). A limits document naming a Safe not created yet carries `overlay_scope.version = 2` and `predicted = true` on that entry.
- If a wallet ever is outside your signed limits while the others are inside them, only actions that reduce risk run (withdrawals, repays, closes, swaps into your accounting token) until you sign limits that include it. Before, every action on every wallet was refused.
- Removing a wallet from this computer while your signed limits still name it: its last 24 hours of spending still count against your limits. If that history can't be read, new risk pauses until you sign limits without it; exits keep working. With a concentration cap in your limits, new risk pauses in that case too.
- The automatic loss breaker (watchdog) does not see your Hyperliquid trading account, so it does not stop perp losses. Your limits still apply to every perp order (the leverage cap, and the per-action and daily limits at the order's full size).
- A refusal because market data is too old now says how old it is and how old it may be, for example "It is 90 minutes old, and the limit is 1 hour."
- Refusals because of a limit now say the value they hit, read from your Safe at the time: the wait between actions and how long is left, the loss limit and the estimated loss, or what a trade was expected to return and its minimum. For agents: these come as `refusal.code` `wait_not_over`, `loss_over_limit` or `return_below_minimum`, with the values in `refusal.limit`.
- A network address typed as `ws://` or `wss://` no longer shows its key in the list of running programs during simulations. Simulations reach it through Orbit's private relay, over the same address's `https://` (or `http://`) form. If your provider serves only the websocket address, simulations on that network fail; set an `https://` address for it instead.
- When a package's new position can't be entered because its market is closed right now (frozen, full or paused), the check before adding it now says so, instead of "refused without giving a reason". For agents: the probe's evidence carries `failing_frame`, the call the refusal started in. (#339)
- Adding a network when your agent's wallet on Base is short of the gas to move there: your Orbit wallet can now pay for it through Gas Top Up, once you confirm the amount shown on your owner page. Orbit swaps a little of your Safe's money for the gas first when needed. No new signature; the amount per refill is the one you already approved. For agents: `get_add_network_gas_check` (pass `chain`) says how short the Base wallet is and whether the Orbit wallet can pay; only the owner confirms, on the owner page; `get_base_gas_top_up_status` follows it.
- Orbit's guides now link to the public docs for this version (https://dialectic-orbit-docs.vercel.app/0.1.8/). The guides stay enough to act without them.

### Seeing your money

- `get_portfolio` and `get_balances` have one deadline for the whole call, about 45 s (the background poll's per-Safe limit), with or without `fresh: true` (#361). Before, a fresh read, or one with nothing saved, could wait up to 540 s on the past-activity catch-up. Past the deadline: a Safe with saved balances is served from them with the saved-balances or "still catching up" warning; a Safe with nothing saved answers "no saved balances yet"; a Hyperliquid read cut off is left out, and `nav.partial` is true with a value note. In `safe: "*"`, a Safe with nothing saved that doesn't answer in time is listed in `global.stalled_safes` (an EVM read cut off now reaches that list too), and the total is unverifiable. Each `fresh: true` read still continues the catch-up from where it stopped, and the background poll keeps going. The 540 s line under 0.1.2-rc.2 no longer applies to these two tools.

### Setup guidance

- First setup in chat is one reply: your wallet address(es), your care level (Cautious unless you change it), roughly how much you will put in, and your packages (all on except Token Transfers), or yes to the defaults shown.
- Adding a network uses the wallets, approval threshold and wait your Base Safe has now, read from the network, and the limits you already signed with the new Safe added, for you to sign. If the wallets recorded for the new network differ, your agent shows both and asks you.
- For agents: `recovery_backup` has `blocks_setup: false` and `ask_after_setup: true`; run_quick_setup no longer stops for the backup. run_quick_setup takes `owner_started` (pass true only after the owner replied start); without it, first setup in chat refuses with `owner_start_needed` before creating the Safe. record_quick_setup_inputs answers `module_wait.source` (`care_level` or `source_safe`) and, on add-network, `owners_match_source`. propose_global_mandate takes `carry_over: true` (answers `carried_over`, `added_safes`; returns a pending carry-over instead of replacing it; `proposal_pending`, `nothing_uncovered`). get_onboarding_status `add_chain` has `owners_copied` and `mandate {active, uncovered}`; get_add_chain_context has `copied_owners` and `copied_packages`. Guide: orbit-onboarding.

## 0.1.8-rc.3 (2026-11-17)

### Check these before you update

- A spending-plan signing link your agent gave you on 0.1.8-rc.2 and that you sign after updating is refused, and nothing is approved. Ask your agent for a new link and sign that one. Spending plans you already approved stay approved.
- The spending plan you sign in your wallet is now a short text of 5 or 6 lines instead of a long block. The full plan stays in the chat and on your owner page.

### Setup guidance

- Setting up in chat now starts with one plan: your agent asks for your choices in one message, shows one spending plan covering gas on Base, package access and every network you chose, and then carries setup out on its own. It comes back to you only for what you must do yourself (signing each setup batch, your limits, the backup).
- The spending plan now covers exactly the networks you chose, including one Orbit has no connection for yet (priced through Orbit's default connection for it). Before, such a network was left out and needed a second plan and signature, and a network set up on this computer but not chosen was added. Gas is sent to a network only once its connection is set up; until then the plan says so.
- Package access is paid under your approved plan without asking again, as long as its price and network fees are within what you approved. If the price is higher, or no plan is in force, your agent asks you for that payment as before.
- For agents: get_funding_plan takes `chains` (every network the owner chose; unknown networks, or ones the signed gas routes don't serve, make no plan). The choice is recorded and the plan and the gas figure on Base then cover only those networks plus Base; without it, the configured networks as before. A changed choice makes a new plan unless an approved one is in force (then `chains_note` says it applies to the next plan). run_quick_setup's `credential_step` is `covered_by_spending_plan` only while the approved package-access line covers the live quote; its `next` says to call run_funding_plan. Guides: orbit-onboarding, "The 0.1.4 flow" (plan once at the start).
- Moving gas to another network under an approved spending plan no longer stops a few minutes after you sign it just because the transfer price moved a little. The transfer fee may now be up to twice what it was when the plan was made. Anything above that still stops the plan and asks you again.
- The spending plan you sign in your wallet is now a short text: your Safe, one line per network (gas moved to your agent, guardian amount, package access to your provider, most in network fees; with more than three networks, the networks on one line and the totals on another), how long the link stays valid (date and time in UTC), and a check code (the plan's fingerprint with a one-time code). The fingerprint still covers every line and limit. Your wallet's internal name isn't shown. The full plan stays in the chat and on your owner page.
- For agents: the signed format of `present_funding_plan_for_signing` changed. A signing link handed out before the update fails to verify afterwards (`owner_signature_invalid`, whose data `next` names present_funding_plan_for_signing); ask for a new link rather than re-signing the same one. Plans already approved stay approved. Only the new format is accepted. Gas-route lines carry `relay_fee_cap` (in the plan's digest only when present, so earlier plans keep their digest), and prepare_gas_route answers carry `relay_fee_cap_raw` when Relay states its fee.
- Protection now turns on by itself after setup when what you already approved covers it: the guardian top-up permission in your signed setup, a guardian that already has its gas, or the guardian line of your approved spending plan. Your agent no longer asks you again for it. If it would need anything more (a currency swap from your Safe, gas your agent's wallet lacks, a changed plan, or a computer that can't run the watchdog), your agent asks you as before.
- For agents: get_protection_plan answers `already_approved_by` (`setup_permission`, `nothing_to_send` or `spending_plan`, else null) and, when set, a `next` to follow without asking: enable_guardian_protection with that revision, or under `spending_plan` run_funding_plan first (it pays the guardian within the signed line), then enable with the revision shown. Guides: orbit-onboarding, "Protection comes before the first action".

### Setup and network connections

- On Base, the amount you're asked to send to your agent's wallet during first setup now includes package access, shown as its own line: "Package access for your wallet, paid from this amount. At most this, network fees included." You no longer need to send gas for it separately, even when the agent's wallet starts empty. The funding estimate now also says: "Your plan's subscription is paid separately, from your wallet."
- For agents: while the Safe's package-access credential is still needed (none for this Safe, issued on this network), `get_onboarding_status.operator_funding` replaces the `credential_allowance` and `credential_preparation` rows with one `package_access` row whose `amount_wei` is the price cap plus the network-fee cap (`purchase_cap_base_units` + `fee_cap_wei` of a fresh saved quote; before a quote, the issuer's ceiling plus the +10% fee rule on the live estimate), and adds `operator_funding.package_access_included_wei` (that total, or null when not included). `shortfall_wei`, `required_total_wei` and `send_amount` include it. The pre-quote fee estimate is read with value-0 calls, plus the EVM's storage-set cost (20,000 gas, EIP-2200) for a deposit into a wallet holding no WETH, which a value-0 deposit doesn't pay, so it is priced before the wallet is funded (read-only; nothing is sent from it). When anything it depends on can't be read, the earlier rows stay and the field is null. Funding the wallet is still not approval to pay.
- Adding a network no longer stops at "Your package selection needs another look" when the packages you chose simply aren't installed there yet: setup installs them as part of continuing (seen on Ethereum in 0.1.8-rc.2).
- For agents: `batch_prerequisites.selection_error` is no longer set when the only gap is selected packages not yet installed (`missing_packages`); `packages_ready` stays false and generating still refuses until the run installs them. `setup::gas_floor_wei` now saturates instead of overflowing on an extreme RPC gas price.
- When your agent runs Orbit's full setup check from a separate command, the running Orbit now sees the result too, so its setup status no longer keeps saying the full check hasn't been done. A result only counts for the same Safe and the same instructions it checked, and still only for five minutes.
- For agents: `verify_setup` now also records its verdict per Safe in the state dir (`setup-verdicts/<safe name>.json`, atomic write) with when it was made and the chain, Safe, module and instruction root it covers. `get_onboarding_status` (`setup_ready`, `readiness_note`, third-party blockers) and the declared feed-route findings use the freshest of the process's own verdict and that record; a record for a different chain, Safe, module or root is ignored, and the existing 300 s limit still applies, so a check run with `orbit-mcp call verify_setup` reaches the running gateway and survives its restart.

### Package trust

- On the limits card, the "Governs" line is now "Covers your wallets on" and names the networks (for example "Base, Ethereum").
- Your agent gets plainer, more accurate answers about what Orbit checked, so it no longer holds back because a message sounded like a warning. Nothing that is checked has changed. The guides now describe yields the way the curator publishes them. Where available, your agent also sees the curator's signed yields over the last day and week, for information only.
- For agents: `package_health` `next` for a clear audit reads "Feed serving and package check passed. Nothing to act on." (or "Package check passed. Nothing to act on." with no feed); the partial case no longer points at `not_run`. `audit_package` `verified` summary drops "(standard depth)" and "that ran". The L4 runtime-requirement line now says those requirements are checked by `verify_setup` against the live module, not here. A chain this Orbit has no RPC for, or missing staged integrations, now goes to a new per-layer list `not_checked_here` (with `not_checked_here_note`) instead of `unverified`, so a multi-chain package is `verified` rather than `partially_verified` because of this Orbit's own setup; it is never `solid` while such a check is outstanding, and the `verified` summary counts only the venues on networks this Orbit could read. `package_health` `next` for `partially_verified` says "not a failure" only when no check failed; a failed info-severity check (for example `does_not_compose`) reads "A check found a problem; see the issues per layer."
- For agents: the `get_market_context` and `simulate_action` late-feed warning now reads "Orbit last received this feed {n}s ago (expected within {max}s, Orbit's default; the package declares none | the package's declared max_age_s)" (`simulate_action`, which applies Orbit's default without the package's value, says only "Orbit's default") and says it measures Orbit's receipt, not the curator's `as_of`; it no longer says "the curator's freshness SLA" or "coverage has lapsed". The 900 s default is unchanged.
- For agents: `get_market_context` positions carry `apr_stats` when the curator signs it (`{methodology, windows: {"24h"|"7d": {mean_bps, p50_bps, p25_bps, p75_bps, min_bps, max_bps, n_samples, as_of}}}`), next to `apr`, at most 6 windows; absent otherwise. Advisory only: no policy reads it. `extra` stays dropped. The guides now point at `apr.methodology` for how the curator's yield is computed.
- For agents: `in_words` says "(its name isn't shown)" for a chain and "token 0x…(its symbol isn't shown)" for a token instead of "(unverified name)", and a management action from a signed package that declares its direction reads "a change that reduces a position" or "a change that adds to a position". `list_actions` `not_listed_here.bridges` says how a bridge is sent.
- For agents: guides updated: orbit-portfolio (full exits with `bps_to_redeem: 10000`, keeping a failed exit's revert reason, moving money between the owner's networks, a partial total is not a reason to hold, `as_of` versus Orbit's feed age, `apr_stats`), orbit-funding-the-safe (money in another of the owner's Safes), orbit-portfolio-construction, orbit-capital-efficiency, orbit-onchain-lending, orbit-async-vaults, orbit-hyperliquid-perps (acting for an owner who isn't in the chat; yield wording).

### Gas

- When the spending plan can't price moving gas from Base to another network, it now says why instead of always "Orbit couldn't price the gas … Try again in a moment." When the agent's wallet on Base holds too little for the transfer, it says how much more to add there (the transfer, its network fee and the reserve the agent keeps, from Orbit's own figures). A refused transfer gives its reason. Only a passing problem (a network or the transfer service that didn't answer) still says to try again. Moving gas on its own says the same: a wallet too low for the transfer now reads "doesn't hold enough … it needs X more there", and the reserve refusal names the amount too. (#336)
- For agents: a `get_funding_plan` refusal carries `code` in its error data: `source_gas_short`, `source_reserve_short`, `gas_route_refused` (with `retry: false`) or `gas_price_unavailable` (`retry: true`). Relay being unreachable or busy, a fee read that failed and a deposit that couldn't be sized now count as `gas_price_unavailable`, as does a node error that doesn't say the deposit reverted (a rate limit, for example). The tool description names `code` and `retry`. `prepare_gas_route` uses the same words: a wallet too low for Relay's deposit no longer reads "Relay's deposit would fail on Base right now". The add-network gas offer now reports `no_spare_source_gas` for a wallet too low for the deposit (it said `route_unpriced`). Guides: orbit-portfolio, spending plan.

### Perps and stop-loss

- HYPE left in your Hyperliquid trading account can now be sold for USDC, once the Hyperliquid package lists the HYPE spot sale. It only sells: the order fills right away as far as it can at your lowest price or better, and the rest is cancelled. It never buys, never leaves an order waiting, and never uses leverage, stop-loss or take-profit. Before it is sent you see it in plain words, for example "Sell 1.5 HYPE (at least 30 USDC) at no less than 20 USDC each." Then the USDC can come back to your Safe the usual way. (#328)
- For agents: a perps template package authored against `Meph1587/hypercore-integrations@0a6fd239cac28903dfa01a43eb8e044be8c23cf9` may add one `hyperliquid-spot-sale` position (asset `10107`, `sz_scale_factor` `1000000`) with the action `sell_spot` declared `decrease`. Call it as a harvest action (`list_actions`) with `params` `limit_px` (USDC, 6 decimals) and `sz` (HYPE, 2 decimals). Orbit accepts a spot market (asset 10000 or above) only for this action on that position, and only as a sell, not reduce-only, immediate-or-cancel; it checks the spot grid (size in steps of 10^(8 − szDecimals), price with at most 8 − szDecimals decimals) from the chain at the pinned block and treats the sale like a close (a decrease with no notional). Every other order or cancel still refuses a spot asset. Guide: orbit-hyperliquid-perps.

### Seeing your money (value, open orders, billing)

- Your agent can now claim rewards from Merkl (the service some markets pay their rewards through) that your wallet has earned, on a network where your package includes the rewards claim. Rewards are always paid to your wallet itself, and nothing is claimed if the rewards would go anywhere else. When there is nothing to claim, your agent says so. (#282)
- For agents: `list_actions` marks a harvest whose leaf declares a `MerklClaimData` input with `claims_rewards: true`. Simulate and execute it as `kind: "harvest"` with no params: Orbit fetches the Safe's claimable rewards from the Merkl API (`api.merkl.xyz/v4/users/{safe}/rewards?chainId={chain}`), fills the claim with the Safe as the only user, and runs the normal pipeline. A reward row paid to any other address is never claimed (it is dropped, so it never reaches the claim). Refused, typed: a Merkl root the Distributor doesn't hold yet (`rewards_updating`), a Distributor claim recipient set to another address (`claim_recipient_elsewhere`), and claim data naming anyone but the Safe (`claim_other_recipient`). A busy Merkl API is `service_busy` with `retry: true` and a capped `retry_after_s`. Nothing left to claim answers `nothing_to_claim: true` as a result. See the orbit-portfolio guide.
### Owner page

- First setup on the owner page is shorter and runs mostly by itself. After you fund your agent's wallet and click "Create my Orbit wallet", creating the wallet, the approval keys and package access run as one list, and a reload carries on without a second click. Package access is paid by itself only when the amount you funded covers it; otherwise you are asked as before.
- Saving your backup now comes before funding, and choosing packages starts with everything on except Token Transfers.
- Approving your setup is one "Approve with your wallet" that signs your agent's limits and then the setup, and shows what the setup allows. The technical calls sit in a folded "Technical details" section.
- After approval, protection turns on by itself only when what you already approved covers it. Otherwise the page asks you as before.
- The page signs your setup only if it is exactly the version you reviewed. If it changed, nothing is signed and you are asked to review it again. A list of changes that couldn't be read now says so, instead of "No settings change".
- Gas amounts on HyperEVM show in HYPE.
- Adding a network uses the same steps and style.
- When a spending plan is refused, "Review a new plan" appears only when trying again can help. Otherwise the page says what to do first.
- When the protection status can't be read, "Check again" stays available, and the other protection buttons wait for a fresh status.
- For agents: the page builds the approval-key signing data itself and takes only the delegate address and one-time code from Orbit.

## 0.1.8-rc.2 (2026-11-17)

### Check these before you update

- A wallet first set up on 0.1.8-rc.1 whose network was paused before you approved its setup stays paused after updating. Ask your agent to recheck the network pause once; nothing else is needed.
- Moving an Ethereum wallet from the older packages to the orbit-* layers now finishes without a signature: remove the old packages again after updating.

### Setup guidance

- When the packages you chose need limits, setup now asks you to set them on your owner page as soon as your wallet is handed over, instead of waiting with nothing to do. A setup with only the free working kit still needs no limits. Once your setup is prepared, the steps no longer say it still has to be prepared.
- For agents: `get_onboarding_status` reads the recorded setup selection (not only what is installed) for `mandate_drafted`/`mandate_signed`, the same answer `compose_root` and `run_quick_setup` give; `composed` is done once a root is composed for the owner batch during first setup; the rail's `mandate_signed` waits on the owner when no proposal exists and the recorded answers do not cover the limits. New `batch_prerequisites.mandate` = `{required, drafted, pending_proposal, answers_needed}` and `batch_prerequisites.module_wait` = `{chosen_seconds, question, options_seconds, record_route}` during first setup only (null once setup is finished); see the orbit-onboarding guide.

### Setup and network connections

- Orbit no longer asks a curator for every package's data in the same second: each package's checks now sit at their own fixed point in the minute, also for packages added while Orbit runs, so a wallet with many packages stays within the curator's request limit. After a restart the data still arrives within about 20 seconds. When a curator says it is busy, Orbit waits as long as the curator asks (at most until its next regular check) instead of asking again at once; this is never shown as a billing problem.
- For agents: feed and status requests from one process are spread over the period (a slot per Safe and package on one process-wide grid); the first full feed after a start comes within the first third of the status period instead of at once. Status keeps its own cadence. An HTTP 429 from the curator is honoured (Retry-After in seconds or as a date holds the full feed back at most to its next feed point and the status poll at most to its next status point, one status period; without it, the next grid point), is cleared by the next answered request, and records no hold and no lapse. Freshness rules are unchanged.
- Reloading the owner page after setup prepared your approval, but before you ran it, no longer stops on "Your workspace could not be read": the approval stays reachable, and the wallet's network is no longer paused for a module your approval has not created yet (seen on Base in 0.1.8-rc.1).
- For agents: list_safes rows carry `module_pending_in_owner_batch` (the module is created by the owner's setup batch and Orbit has not seen it yet). While it is pending, get_reviewed_batch_status answers `postconditions.operator_active: false` instead of failing, a fresh get_portfolio with nothing saved refuses with data `code: "module_pending_in_owner_batch"`, and the background reading does not pause the network or show in health_check.blocking. A module recorded any other way with no code still fails as before.

### Package trust

- Moving a wallet to a newer package that covers the same positions now also works on a wallet whose permissions were built from two template sources that both carry the same templates (seen on Ethereum after 0.1.8-rc.1): removing the old package needs nothing signed and the positions stay. (#327)
- For agents: the #327 same-leaf check reads a position's template when the record's pinned sources carry it byte-identically, as composition does; templates that differ between sources still count as unreadable, so the position counts as leaving.
- A package added or removed from a separate Orbit command now reaches the running Orbit app by itself within about one check interval (the same interval it uses to pick up saved settings). It stops asking the curator for a package you removed, starts for one you added (and restarts for a newer version), and gives the same answer about adding to a position whether you ask it, ask the command, or restart it. A wallet whose only package was removed keeps that package's last curator status on positions still in its signed permissions after a restart too; before, a restart could lose it. Nothing new to sign or set up. (#330)
- For agents: every long-running Orbit re-reads the installed and removed package records on its `mcp.poll_interval_s` tick. It stops the feed poller and drops the cached feed of a package no longer installed, (acting process only) starts or replaces the poller of an installed feed package it was not polling or that was installed again, and rebuilds its package provenance when the records changed. The policy's curator severity now applies whenever a Safe has installed or removed package records (it used to need an installed one), so a removed package's held status survives a restart. `health_check` feed rows and the held-position answer then match in every process. A poller that ended is still restarted only by `health_check` at its own pace. No tool shape changed.

### Protection (loss check, watchdog)

- When Orbit can't check protection, it now says why. "The network connection was busy" appears only when the network said it was too busy to answer, or didn't answer in time. Otherwise it says Orbit couldn't check protection just now (for example when the network's answers are behind), that it couldn't read whether setup finished, or that this network's connection isn't set up on this computer. Protection is never shown as off just because a check couldn't be done. A watchdog that hasn't reported for a while still asks you to give it a minute, instead of saying "check again in a moment" forever.
- For agents: the watchdog's per-Safe `kind` has a new value, `rate_limited`, for any read in its poll that the connection refused with "slow down". `get_onboarding_status.protection` reads `unknown` from that kind (and from `node_lag` / `guardian_gas_unchecked`), never from the reason's words, and only from a cycle fresher than 60 s. When the setup check's reads fail, `protection.reason` says busy only for a rate limit or a timeout; a failed or unexpected answer, or a network with no connection, has its own reason.
### Seeing your money (value, open orders, billing)

- When your agent's key is set up while Orbit is already running (as setup from chat does), your positions are now valued from the next background check instead of staying without a value until Orbit restarts.
- For agents: the background portfolio poller reads the operator signer on every poll, so an operator keystore created or unlocked after start is used as the `from` of the module's valuation reads from the next poll on, and the CCTP claim leg gets the new wallet the same way. A configured `operator_address` still takes precedence. No restart or `refresh_state` is needed for `get_portfolio` to value Makina positions once the signer exists.

### Owner page

- Setup on the owner page no longer stops without a way forward. When package access is paid but your packages aren't installed yet, "Continue setup" prepares them (nothing is paid again). When your packages need limits, the page asks for them; once they are drafted, it asks you to sign them. Before your setup is prepared, it asks how long your agent waits between actions. Setup opens even when the rest of the page can't be read yet, and the page never tells you to continue when there is nothing to click. (Seen on a new Base wallet in 0.1.8-rc.1.)
- When Orbit couldn't check protection, the setup card shows Orbit's reason as its only line, instead of "Guardian balance could not be read." for every case.
- Before you approve a new wallet's setup, the portfolio page says "Your wallet's balances appear once you approve its setup." instead of a loading error.
- For agents: no tool changed. The page routes on `batch_prerequisites.mandate`, `batch_prerequisites.module_wait` and `protection.reason`, and treats the get_portfolio refusal `module_pending_in_owner_batch` as not yet.

## 0.1.8-rc.1 (2026-11-15)

### Check these before you update

- If a service (systemd or launchd) runs your watchdog, restart it through that service once after updating. A watchdog started before 0.1.8 can't take new network connections while it runs.
- The first check of a change that ran before 0.1.8 is slow once, while Orbit finds where it ran; later checks take seconds.
- The owner page now calls your Safe your "wallet" and your signing wallets your "approval keys". The Settings group "Safe" is now "Wallet". Only words changed; some chat messages still say "Safe" until a later update.
- A change can now read "still settling" with "Only one network connection answered…" when only one of Orbit's free connections answers. Nothing is wrong with the change: add a second connection or your own and it settles.

### Setup and network connections

- The first health check after Orbit starts is quick again (a few seconds, as in 0.1.7; it took up to 20 seconds in 0.1.8 test builds). If your Base connection list still names the free `base.drpc.org`, Orbit treated it as your own connection and tried it first for trial runs and for its simulator check, and that connection turns every request away. It now counts as one of Orbit's free connections again, so trial runs and the check start from Orbit's own list, as before. Starting the simulators for two networks at once is also no longer slowed down.
- Your RPC provider's API key no longer appears in the list of running programs on your computer for the usual https addresses. The practice network that Orbit starts for simulations is now reached through a private relay inside Orbit, so other users of the machine cannot read the key from `ps`. Nothing to set up; simulations work as before. An address typed by hand as `ws://` or `wss://` is still passed as it is, so its key can still be seen. (#212)
  - For agents: nothing changes in any tool. Orbit's simulation fork is spawned against `http://127.0.0.1:<port>/<random>`, which forwards to the configured upstream. Local and loopback sources, and `ws`/`wss` sources, are used as they are. If the relay stops, forks fall back to the configured address.
- New installs no longer list the free `base.drpc.org` connection for Base. On a busy day it turned away every request, which kept changes "still settling". Installs that already list it keep it; Orbit simply doesn't wait for it any more (#295). Orbit's free Base connections don't keep past activity, so when Base's past activity is missing Orbit now suggests your own connection rather than its free list.
- For agents: the Base public default is now `["https://base-rpc.publicnode.com", "https://mainnet.base.org"]`. `health_check` no longer offers `kind=public` as the fix for a Base past-activity gap; it offers `kind=private`, as on Ethereum.
- A change you ran is now confirmed as settled even when one of your network connections is busy and doesn't answer. Only connections that answer count. When two or more answer, they check each other, and if they disagree Orbit waits and tells you so. When only one answers, Orbit trusts it alone only if it's your own connection, not one of Orbit's free public ones. Otherwise the change shows as still settling, with the reason: "Only one network connection answered… Add a second connection or your own" (#295).
- For agents: the settled block (for `run_state` `ran`, for "never ran" answers, and for history Orbit does not read again) counts only endpoints that name a `safe`/`finalized` block within the read budget. Two or more must report the same block hash at the lowest such height. A single one counts only when it isn't one of Orbit's public defaults. `get_checkout_status` adds `settling_reason` (owner words, or `null`) while `run_state` is `settling`.

### Package trust

- A package check where everything that ran passed now reads "verified" instead of "partially verified". Checks Orbit skips at the normal depth are now described as optional deep checks that aren't needed to use the package, because the setup test already opens and closes every position for real. A kind of venue Orbit has no extra identity check for is now described that way, and the check notes that the curator's signature and the module's on-chain limits still apply. A check that fails still fails the package check exactly as before, and a check Orbit could not complete still reads "partially verified".
- For agents: `audit_package`'s `verdict` has a new value, `verified`: no hard issue or warning, no `unverified` item, and only `not_run` items and/or the new per-layer `no_identity_check` list. `issues`, `partially_verified` and `solid` mean what they did. The "no on-chain verifier for instruction family" lines moved from `unverified` to `no_identity_check`, so `unverified` now holds only checks that could not be completed. New top-level `no_identity_check_note`. `package_health`'s `audit_state` reads `clear` for a `verified` audit. See the `orbit-portfolio` guide.
- When a curator's market data rates the curator's own product, Orbit still says so, but no longer tells your agent to cross-check the rate somewhere else first. There is no on-chain check of a rate, and the curator's market data is what Orbit uses, so that instruction asked for something that doesn't exist. Your agent mentions it to you as information.
- For agents: `get_market_context`'s `self_issued` and `self_issued_duty` fields are unchanged in shape. `self_issued: true` is a disclosure to weigh and mention to the user; it no longer asks for an independent cross-check before increasing. The matching warning in the action check reads the same way. See the `orbit-portfolio` guide.
- Your agent's guide now says what it may rely on when choosing a venue: the package your curator signed, your Safe module's on-chain limits, and Orbit's check that an action is ready to send. Notes that a deeper check was skipped, or that Orbit has no extra identity check for a kind of venue, are information and never on their own a reason to refuse a venue. A check that failed still is.
- For agents: see the `orbit-portfolio` guide. `audit_package` `not_run`, `no_identity_check` and `get_market_context` `self_issued` are information; `verdict: "issues"` is a reason to refuse.
- Moving your wallet from a package to a newer one that covers the same positions now works. Removing the old package needs nothing signed, the positions stay, and adding to them resumes once the new package's curator data arrives (straight away for a package without curator data), unless the old curator had flagged a position. Withdrawals were never blocked. A wallet already stuck this way recovers by itself after the update. A package from a different curator never clears another curator's flag. (#327)
- For agents: a removal counts a position as staying when an installed package would compose the same leaf: the same position and permissions, every config key that position's template reads at the record's pinned integrations ref given the same value (a key the record took from Orbit's built-in defaults must stay that default), and the owner's style composing it. The keys are read offline from the record's own pinned snapshot, or from a `[compose]` checkout only when it is at that exact pin; when they can't be read, the position counts as leaving. Removing the old package then answers `removal_needs_no_signature`, and `remove_package` records the new package as a source of those positions once the live root is confirmed (`network_busy` with `retry: true` until then, or while the package list can't be read). A position whose other source is no longer installed leaves with its last installed source (signed removal, value check). A removed package's held status is replaced only by a package of the same curator (id and signing key) declaring that leaf: one with a feed, once its verified full response after the removal serves the position; one without a feed, only for Orbit's own default proven to mean "polled since the install, reached the curator, never verified". A verified status, a failed verification (a row, envelope or schema Orbit refused), or an unknown status (removed right after a restart, or when no poll had reached the curator) keeps the hold. When positions stay held, `remove_package` returns `held_positions` and a `next`.
- Expected after upgrading: a removed package's record written by 0.1.7 as `{"level":"caution","verified":false}` reads as Orbit's own default, because 0.1.7 did not record whether a verification failed or the cache was empty. A package of the same curator without a feed that declares the same leaf clears it, and one with a feed replaces it with its next verified status.

### Gas

- When your Safe has no wrapped gas token for a gas top-up but holds another token that can be swapped into it, Orbit now tells your agent it can swap a little itself and then refill. Nothing for you to do. Orbit asks you only when the agent's own wallet has no gas left to send the refill, or the Safe holds nothing that can be swapped.
- A guardian low on gas is no longer described as a funding request to you when your agent can refill it from the Safe with the gas top-up you already approved. A new protection plan still needs your approval before anything is spent.
- For agents: `refill_affordability[].source_note` (also `gas_top_up_note` in onboarding status) stays plain words to relay. It names the held token, or "your Safe's money" when several qualify, and says there is nothing for the user to do. The new `refill_affordability[].agent_next` (also `gas_top_up_agent_next`) gives the steps `get_swap_quote` → `simulate_action` → `execute_action`, for only the row's own `shortfall_base_units`. A token qualifies when the module has a price route for it and for the wrapped native token, the Safe has a swap route configured, and it holds at least the shortfall's worth at the module's reference prices; `get_swap_quote`'s `executable` stays the authority. Otherwise the note still says to add some. `guardian.action` for a low guardian now names `fund_guardian` (within the already-approved Gas Top Up, no owner step); otherwise `get_protection_plan`, shown to the user, and `enable_guardian_protection` only after they approve it. `fund_guardian`'s "cannot fund this fixed native top-up yet" refusal follows the same check: it names the swap steps only when a token passed it, says to relay the add-some note when none did, and says the balance could not be read when it could not. The read-only build is unchanged. See the `orbit-portfolio` guide.
- On HyperEVM, Orbit now refuses every HyperCore system address as a place to send HYPE, not only HyperCore's deposit address `0x2222…2222`. These addresses are not wallets: HYPE sent to them lands on the sender's HyperCore account, or on no account at all, never in your wallet. Orbit checks when a Gas Top Up recipient is saved, when the permission is built, before a gas top-up runs, and again just before its own wallet sends gas (moving gas between networks, returning leftover gas, or filling the guardian's wallet). Nothing is sent and you are told why. To put HYPE on your wallet's HyperCore account, use "Top up Core HYPE", which your wallet sends itself.
- Nothing new to sign, and nothing changes on Base or Ethereum, where the same addresses are ordinary wallets.
- For agents: the refusal keeps `code: "core_credit_via_forwarder"` (and `route: "core_hype_top_up"`) for `save_gas_top_up_draft`, `confirm_gas_top_up_values`, root composition and harvest simulation or execution; it now also covers a token's system address (`0x20`, zeros, then the token index) and CoreWriter `0x3333…3333`, with the message "This recipient is a HyperCore system address, not a wallet. …". `0x2222…2222` keeps its earlier sentence. `prepare_gas_route`, `prepare_gas_return`, `send_prepared_gas` and guardian funding refuse such a recipient on HyperEVM with the same sentence, before anything is signed.
- "Top up Core HYPE" now waits until your wallet has a Hyperliquid account. HYPE sent to HyperCore before the account exists is held there and doesn't reach your wallet, so Orbit refuses when preparing the top-up and again right before sending it to your Safe app: "Your wallet has no Hyperliquid account yet; the first USDC deposit creates it. Nothing was sent." If Orbit can't check, it sends nothing and says so. Nothing changes once the account exists.
- For agents: `prepare_core_hype_top_up` and `propose_reviewed_batch` (for a Core HYPE top-up batch) refuse with `data.code` `core_account_missing` (with `next`) or `core_account_unconfirmed`, read from L1Read `coreUserExists` for the Safe. A batch file already downloaded is not re-checked by Orbit.

### Seeing your money (value, open orders, billing)

- The guides your agent reads about building a portfolio and about vaults with a withdrawal queue now also say that the curator's yield figure is the one Orbit uses, that it is a smoothed average, and that Orbit reads no rate on chain, as the lending and idle-cash guides already did.
- For agents: see the `orbit-portfolio-construction` and `orbit-async-vaults` guides (`apr.methodology`).
- On HyperEVM, holding USDC on Hyperliquid (in your balances or as trading margin) no longer makes your Safe's value partial. Orbit couldn't confirm USDC's details from its HyperEVM contract, which doesn't answer that question, so every Safe with USDC on Hyperliquid showed a partial value. Orbit now takes those details from Hyperliquid's own token list, checked against Hyperliquid's on-chain token record. If that list can't be read, or doesn't have the token, the value stays partial as before and the portfolio says which token it is.
- For agents: when a Core token's linked HyperEVM contract reverts on `decimals()` (or returns nothing), its decimals now come from Hyperliquid's `spotMeta` (`weiDecimals + evm_extra_wei_decimals`), and only when they agree with the token-info precompile at the pinned block. That row's `evm_link.status` is then `verified_identity_decimals_from_core_metadata_not_fungibility`, and no `core_linked_decimals_unavailable` issue is raised. A read that never reached the contract (busy or failing node) still raises `core_linked_decimals_unavailable` and keeps a held token partial. A `sleeves.unconfirmed_tokens` note for a token missing from `spotMeta` now names it from its balance row.
- When Orbit can't reach Hyperliquid's on-chain record of a token you hold, the portfolio now says exactly that ("couldn't reach Hyperliquid's on-chain record of it just now") instead of saying it couldn't confirm the token's details. The value still shows as partial.
- For agents: the token-info precompile read (0x…080c) now goes through the same-block failover reader across every configured HyperEVM endpoint. Only when no endpoint serves the pinned block is it read at `latest`. hyperliquid-rpc.publicnode.com serves it only at its head. The `latest` read is limited to this fixed token metadata, which must still equal `spotMeta`. Balances, prices and margin stay pinned. `core_token_info_unavailable` now means no endpoint answered at all.
- On HyperEVM, your Safe's value no longer shows as partial just because Orbit couldn't confirm the details of a token you don't hold (it always checks USDC there, and that check often can't complete). A token you do hold, in your balances or as trading margin, whose details Orbit can't confirm still makes the value partial, and the portfolio now says which token it is and that it has a balance. If Orbit can't confirm the USDC price it values Hyperliquid with, the value stays partial as before.
- For agents: `sleeves.unconfirmed_tokens` lists each Hyperliquid Core token whose link, decimals or quote Orbit couldn't confirm, as `{token, coin, issue, has_balance}`. Only a link or decimals entry with `has_balance: false` (no spot balance and, for USDC, no perp margin) leaves `partial` false; a quote issue always makes it partial, and an unreadable balance counts as held. The Core `issues` codes are unchanged.
- Reading your Safe's past activity no longer slows to a crawl when your network connection is busy. Before, each "too many requests" answer made Orbit ask for smaller and smaller pieces of history, so catching up could take hours. Now Orbit waits a moment and asks for the same piece again, and stops with a plain message if the connection stays busy. Any other refusal still gets smaller requests, as before. (#139)
- A transfer to another network (for example USDC from Base to HyperEVM) is now claimed without keeping anything open. Before, only an assistant session that stayed open claimed it, so a transfer started from a short chat could sit "sent" for hours. Now any Orbit that starts claims a ready transfer: a new chat, the owner page, or any `orbit-mcp` command. Nothing new to sign. (#159)
- `health_check` lists each transfer still on its way, in plain words: "On its way", "Ready to claim", "Claimed, arriving", with why it waits and which Orbit claims it. When no Orbit is running to claim it, it says so and what to do.
- A ready claim still runs while you have paused actions, the same as an exit: it only brings your money home to your own Safe. It waits while the receiving network is paused because Orbit found its connection there disagreeing or failing a reading. Health says it is "waiting for the network check to clear", and it is claimed once the check clears. The money stays safe and claimable.
- For agents: new `health_check.reliability.bridge_transfers[]` rows (`op_id`, `safe`, `from`, `to`, `state` = `on_its_way` | `ready_to_claim` | `claim_sent` | `claimed` | `late`, `words`, `why`, and for CCTP `claimed_by` = `this_orbit` | `other_orbit` | `next_start` | `cannot_claim`, `claimed_by_words`, `next`, `last_check_here`). A new `blocking` entry `what: "bridge_claim"` appears when a ready transfer has nothing to claim it. One-shot CLI calls and `owner-serve` now take the acting role briefly, only when no other Orbit holds it. An MCP host that starts during that moment observes, then takes over within 30 seconds.
- After an update or restart, a data feed is only called "fresh" while its data is recent. If the feed's last answer is more than two polls old (two times the package's own poll interval), Orbit's health check now shows it as out of date, not fresh, until the new Orbit gets an answer. A feed whose last answer is dated in the future (the computer's clock was set back) is also shown as out of date. Before, a restart over old data could show "fresh" for several minutes. Nothing about what Orbit will send changed: a write already fetches fresh data first. (#210)
  - For agents: `health_check.feeds[].status` is `stale` and `usable_here` is false when `age_s` is over twice the package's `feed_s` (300 s when the package does not say), even for a running poller. A last fetch time later than now gives `stale` with `age_s` null. The age is the age of the data, never the process uptime.

### Previews and inputs

- When a package action's own name can't be shown in a preview (it is too long or has symbols Orbit holds back), the preview no longer calls it "unverified". If the action belongs to a package you installed and its curator signed, the preview names the kind of action and the package, for example "Run an action on a position from the package dialectic/hyperliquid-perps". Otherwise it reads "a package action (its name isn't shown)". The rule for which names are shown is unchanged, and a held-back name is never shown.
- For agents: `simulate_action`'s `in_words` no longer says "(unverified name)" for an action. The hidden name was a display rule, not a safety finding; it says nothing about the venue. The other machine fields are unchanged.
- Your agent is now told plainly that amounts for a position (for example, how much to deposit) are given in the token's smallest unit, so 20 USDC is written 20000000. This avoids an agent asking for a far smaller amount than it meant.
- For agents: `list_actions` has a new `amount_units` sentence and its description says the same: a `uint` param such as `amount_to_deposit` is base units of the action's token; the token's `decimals` are in `get_balances` or `get_portfolio`. See the `orbit-portfolio` guide.

### Protection (loss check, watchdog)

- Turning on protection no longer stalls when gas costs rise a little between the plan and the send. Paying the guardian's gas from your Safe now goes ahead at any gas price up to the fee you approved with the plan, and still stops above it, with the same message as before.
- For agents: `enable_guardian_protection`'s Safe top-up steps are sent at the current gas price, never under the plan's bid, whenever that price is at or under the plan's reviewed gas ceiling (the price its estimated fee was priced at). Above the ceiling the refusal is unchanged ("Current gas price exceeds the reviewed protection limit or is invalid"). The agent-wallet funding estimate's protection fee row prices the plan on the same terms. Fields are unchanged.
- When a service (systemd on Linux, launchd on macOS) runs your watchdog, a new network connection you approved can now reach it. Restarting the watchdog from chat saves the watchdog's new settings, checked against the same review as before, and says to restart the service to apply them (for example `systemctl restart <unit>`). Orbit still never stops the watchdog or starts a second one, and until the service restart the watchdog keeps running, and protecting, with its previous network connections. Until you restart the service, the watchdog settings and the health check say a restart is pending; keep the previous connection and its key until they show the new settings as applied. Before, a service-run watchdog had no supported way to take a new connection: restarting the service read the old one again.
- For agents: `restart_watchdog` on a supervised host (`code: "supervised"`), passed get_watchdog_settings' `restart.call_args` exactly as given while the service's watchdog is running, now succeeds with `status: "supervised"`, `unit`, `config_refreshed: true`, `desired_revision`, `restarted: false`, `words` and `next` (the restart step for that service). It never writes a restart request, stops or spawns a process. A review that doesn't match, or a running watchdog without `restart_hold_version: 1` in its cycle record, refuses before writing, with `code: "supervised"`, `retry: false` and `config_refreshed: false`. Only a connections-only change against the running file is written (coverage, guardian or other changes refuse), after the same exact-instance check and guardian gas check as a normal restart; a retry is accepted only for the exact file the refresh wrote (`watchdog-runtime/supervised-refresh.json`). A running 0.1.8 watchdog keeps its loaded configuration when watchdog.toml changes only in `rpc_urls`, instead of failing its cycle, and records that revision as `held_revision` in its cycle. While it is held, get_watchdog_settings answers `application: "restart_pending"`, `rpc_settings.status: "restart_pending"` with `note`, and `next` with the restart step; the watchdog entry in `health_check` carries `restart_pending_note`; set_up_chain_rpc still says the watchdog uses the previous connection. After the service restart, get_watchdog_settings shows `application: "applied"` with the new connection revision.

### Owner page

- The owner page and its setup steps now use the same words. Your Safe is your "wallet", and your own signing wallets (the main one and the 2FA one) are your "approval keys". "Safe app" stays, because that is the name of Safe's own web app, and so does "a Safe smart wallet that you control". This changes words only; nothing about what you approve or sign is different. Some messages in chat (signing steps and a few refusals) still say "Safe" and "a wallet that controls this Safe"; they follow in a later update.
- The Settings group that was named "Safe" is now named "Wallet". Every place Orbit points you there now says "Settings, Wallet" (connection endpoints, the Safe API key, Orbit configuration, confirming your approval keys). The button is "Confirm these approval keys".
- Setup steps read "Record your approval keys and threshold", "Create your wallet, controlled by your approval keys", "Set up Orbit for your wallet" and "Confirm your approval keys control the wallet".
- For agents: no field, tool or code changed. Only owner-page sentences changed (the owner page's `who_signs`, `approvals_unreadable` reasons, the wallet-check and fee-address notes, setup stage `label`s, "Settings, Wallet, ..." paths). Your own guides and tool descriptions keep Safe, owner and module. When you quote an owner sentence to the owner, quote it as given.
- Checking a change that already ran answers in seconds. The first check still reads the Safe's history to find where it ran; Orbit then remembers that spot and later checks confirm it from the network in one read, so the answer still comes from the chain, never from Orbit's own notes. The check of your module's price routes likewise no longer re-reads history the network has already settled. When the network is busy, Orbit asks for the same stretch again instead of reading it in ever smaller pieces (#313).
- For agents: `get_checkout_status`, `finalize_checkout` and the background settling check re-prove a found execution from its receipt and block hash (one `eth_getTransactionReceipt`, one block read). If the chain answers differently, the full history read runs as before; if that read fails, the answer is `unknown` and the saved spot is kept. The module's feed-route history is read only after the last settled block already read under the same endpoint set. A rate-limited history page, including one refused through several endpoints, is asked again at the same size, after the provider's own wait when it names one. Fields are unchanged.
- The setup status that every owner page opens with answers faster: it asks the network fewer questions (each one once per check), one at a time as before, so a busy network connection is not crowded. When the network is too busy to answer, the protection line says Orbit couldn't check just now, instead of asking you to turn protection on. The answer is read fresh every time: nothing about your setup is remembered between checks.
- For agents: `get_onboarding_status` and the owner page's setup rail return the same fields with the same meaning. `get_onboarding_status.protection` is present with `status: "unknown"` when the setup check's reads went unanswered; a watchdog whose last poll of the Safe was rate-limited reads `unknown`, not `watchdog_unverified`.
- Home no longer says "Nothing needs you" before it has read what needs you, and protection Orbit couldn't check just now shows neither "Protection on" nor "Protection off". It doesn't ask you to finish setting up a wallet that is already set up.

## 0.1.7 (2026-11-14)

### Check these before you update

- If a service (systemd or launchd) runs your watchdog, restart it through that service once after updating. A watchdog started before 0.1.7 hasn't recorded that a service runs it, so until then `restart_watchdog` doesn't know to refuse, and the health check can't say whether it runs under the service (#318).
- A package that used to read "malformed manifest" may now read "This package needs a newer version of Orbit" (#317). It was never usable on this Orbit; only the message is new.

### Package trust

- A package its curator signed that uses something this Orbit doesn't know yet now says "This package needs a newer version of Orbit. Update Orbit to use it." instead of "malformed manifest" (#317). A broken or unsigned package is refused as before; nothing new is accepted.
  - For agents: `list_packages` `rejected` entries, `get_package` and `audit_package` carry `code: "orbit_update_required"`, `field` (the name Orbit doesn't know) and `retry: false`. The manifest parse stays strict.

### Seeing your money (value, open orders, billing)

- Your agent now says plainly where yields and rates come from: the curator's market data is the source of truth, Orbit reads no rate from the chain itself and needs none, and the yield it shows is a smoothed average, so a protocol's own app can show a different, instantaneous rate. That difference is expected.
- For agents: the orbit-onchain-lending and orbit-capital-efficiency guides now state this; `get_market_context`'s `apr.methodology` (optional) says which average.

### Protection (loss check, watchdog)

- The loss check's note now says what it can't read: "This network connection can't read older balances ... Older activity is checked separately." Reading a balance as it was at an old block and reading old activity are different abilities, so a network can show older activity as readable and still be unable to give older balances. This no longer looks contradictory (#308).
- For agents: Orbit probes every endpoint in the network's list and uses older balances only when each one serves them; one that answers with today's balance (for example rpc.hyperliquid.xyz/evm) makes the whole list "can't read older balances", whatever the others do. To fix it, remove or replace that connection with `record_rpc_profile`. `past_activity` in `health_check` is a separate read of logs and may say `readable`.
- Expected after updating: a watchdog still running 0.1.6 shows the old note ("can't read past blocks") until it is restarted.
- If a service (systemd on Linux, launchd on macOS) runs your watchdog, restarting it from chat no longer starts a second copy beside it. Orbit says a service manages the watchdog and it should be restarted there (#318).
- The health check says so when a watchdog runs outside the service its settings name, because nothing would restart it after a crash or a reboot. A plain Mac with no service behaves as before.
  - For agents: `restart_watchdog` on a supervised watchdog refuses with `code: "supervised"`, `unit` (when known) and `retry: false`; it never spawns. Supervision comes only from what the watchdog recorded about itself at start (`watchdog-runtime/supervisor.json`) or a declared supervisor; nothing is guessed from where a process runs. A host can declare the service with a top-level `supervisor = "systemd:<unit>"` (or `launchd:<label>`) in watchdog.toml; the watchdog entry in `health_check` then carries `supervisor_note` when the holder is not under it.

### Failure reasons

- When Orbit can't send a prepared change to your Safe app queue, it now says why in plain words, for example "This network has no Safe app queue Orbit can send to. Download the change and approve it in your Safe app.", instead of staying silent. It no longer asks to "review the exact checkout" again right after a change that was already verified when it was prepared (#309).
- For agents: the `propose_checkout` answer (and the proposal view in `get_checkout_status`) gains `can_propose_reason` (plain words, null when it can send) and `transport` (`safe_service` or `owner_export`). When it can't send, `next` names `get_checkout_export`; when it can, `next` says to send it with `propose_checkout`.
- A plan's issuer that didn't answer is no longer reported as a mismatched key. Orbit now says "The plan's issuer didn't answer just now; Orbit will try again." and the six-hourly renewal check tries again by itself, with no alarm. A key that really isn't tied to the paying Safe, and an issuer registered twice for it, each have their own plain sentence and fix (#312).
- For agents: `prepare_subscription_approval` refusals gain codes: `issuer_unavailable` (`retry: true`), `issuer_binding_mismatch` and `issuer_duplicate` (`retry: false`, with `next`). `renew_subscription` passes `code`, `retry` and `fix` on its `approval_unavailable` answer; the renewal watch records `issuer_unavailable` as pending, not blocked. The `get_billing_status` description now names the `renewal` block, whose `auto_renew` is the owner's signed consent (the source of `get_plans` `current.auto_renew`); there is no `plan.auto_renew`.

### Owner page

- You can now remove a package, or update one to its newer version, from Pending changes. It goes into the same change as anything else you're approving, so it's one Safe transaction and one approval in your wallets.
- Removing a package takes its positions out of what your agent may do. After it runs, your agent can't touch those positions, not even to exit. If one of them may still hold money (any amount), Orbit lists it and goes ahead only once you confirm you'll handle those positions yourself. If another position starts holding money before you start, Orbit asks again. After the change runs, the package is also removed from Orbit.
- An update that would change one of your existing positions shows what changes and asks you to confirm it first. Positions the newer version no longer has are taken out with the update, with the same check for money still in them.
- Pending changes now say plainly what a change does: "Stop your agent using X" for a removal, "Update X for your agent" for an update.
- If Orbit can't tell which of your Safe's permissions came from a package, it won't remove it, so nothing is left behind by mistake.
- The owner page can remove a package from Orbit directly when its positions aren't in your Safe's permissions. While they are, removing it from Orbit alone is refused (from chat too): remove it from your pending changes instead, so nothing is left behind.
- For agents: the `permission_root` checkout intent (`update_checkout_draft`, MCP and console) takes `remove_package_ids: string[]`, `update: true`, `confirm_positions_with_value: string[]` and `confirm_changed_positions: string[]` (position ids from the refusal you relayed to the owner). Refusals (HTTP 400 on the console; key on `data.code`): `positions_hold_value` (`data.positions: [{safe, position_id, label, value, currency, package_ids}]`; `value` is `"unknown"` and `currency` null when it can't be read; only a known zero passes), `positions_changed` (`data.changed: [{position_id, what}]`, at `prepare_checkout`), `package_in_both_lists`, `package_not_installed`, `removal_needs_no_signature` (use `remove_package`, now also a console action), `removal_needs_root_record` (no record of which root positions the package put there), `root_changed` (the root moved after the check; prepare again). `remove_package` now refuses `package_in_root` (`data.positions`, `next: "update_checkout_draft"`) while the root still holds a position only that package put there. `confirm_changed_positions` is accepted only with `update: true`. Restage the same item with `{kind: "replace", item_id}` and the confirm list. `prepare_checkout` answers for an update carry `package_update_diffs: [{package_id, from_version, to_version, added, removed, kept, changed}]`; `finalize_checkout` names `packages_removed`.
- Changes to approve now lists your steps in the order they have to happen: signing your agent's rules, approving each change with your wallets in the Safe app, Orbit finishing it on its own, and "Activating your plan" while a plan payment is collected. A step that has to wait for an earlier one says so. When Orbit can't check a step just now, that step says it couldn't be checked, never that it is done, and the rest of the list still shows.
- For agents: new read `get_change_plan` (MCP and console action, no arguments). It answers `{steps, pending_total}`; each step has `id`, `kind` (`signature` | `safe_transaction` | `wait` | `local`), `network`, `safe`, `title`, `items`, `after` (step ids that finish first, always earlier in the list), `reason_code` (`mandate_proposal`, `mandate_required`, `checkout_draft`, `subscription_needs_root`, `finalize_checkout`, `close_checkout`, `plan_activating`, or a typed refusal such as `package_update_required`, `review_must_be_replaced`, `removal_needs_root_record`, `removal_needs_no_signature` or `draft_invalid` (pending changes `prepare_checkout` would refuse as they stand)), `state` (`blocked` | `pending` | `active` | `done` | `unknown`) and, on Safe transactions, `registration` (`registered` | `absent` | `unknown`, null until prepared). `pending_total` is `get_pending_changes`' total. It is built from the checks Orbit already makes, so follow its order rather than working one out. It signs, sends and decides nothing, and is annotated read-only; like `get_checkout_status`, whose path it uses, it may record locally that a checkout it sees confirmed has run. `prepare_checkout`'s refusal while an earlier review is in the way now carries `data.code = "review_must_be_replaced"`; the plan shows those newer changes as `blocked` with that code, after the earlier review's finish and its `close:<safe>` step (`active` only once `close_checkout` can run, that is `completion_confirmed`). A removal with nothing to sign (`removal_needs_no_signature`) also gets a local `remove:<safe>` step (reason `remove_package`, `active`): remove the package from Orbit directly.
- When your agent has suggested new agent rules and you want to change something before signing, your changes now start from your agent's suggestion instead of the rules in force. The suggestion and your changes become one set of rules and one signature, and the suggestion is replaced in the same step, so nothing your agent suggested is dropped without you seeing it.
- For agents: `propose_global_mandate` (MCP and console) takes `based_on_proposal: <id>`. In the question form (no `answers`), each field's `baseline` is that pending proposal's value and `base_fingerprint` binds that proposal; submit `{answers, expected_base, based_on_proposal}`. Any id that isn't the one pending proposal is refused with `data.code = "proposal_not_pending"`. Every `stage: "proposed"` answer now carries `superseded_proposal` (the pending proposal it replaced, or null).
- A package's page now has Remove, and Update when a newer version is out. Each adds the change on every network the package is installed on, then opens Changes to approve, where it is one transaction per network, approved with your wallets in the Safe app.
- When a removal changes nothing on your Safe, there is nothing to sign: Changes to approve shows a "Remove now" step, and your agent stops using the package straight away.
- If positions start holding money after you confirmed a removal, the page shows you the new list and asks again before anything is sent. A value Orbit couldn't read shows as "Value unknown" and still needs your confirmation.
- When an earlier change has finished on your Safe but wasn't closed, the page closes it for you, so your newer changes aren't left waiting behind it. Nothing is signed or sent for this.
- Checking whether a change you approved has settled no longer waits on a slow network connection. Orbit asks each connection once, all at the same time, and gives that part of the check a few seconds; if the network hasn't said yet, the change shows as settling and Orbit checks again, never a wrong answer (#313). Known limit: reading a change that ran days ago can still take about half a minute on a free connection, because Orbit looks through the Safe's history again to prove it ran. That part is still being worked on (#313).
- For agents: `get_checkout_status` reads each endpoint's settled block once per call, concurrently, within a 5 s budget. When it isn't known in time, `run_state` stays `settling` (or null) and absence is not claimed, as in #295. Fields are unchanged.

## 0.1.6 (2026-11-12)

### Check these before you update

- Orbit no longer reports a settings draft as "confirmed in chat" (#297). The separate chat confirmations were removed in 0.1.5, so a saved draft is simply "saved" until your signature on the batch approves it.
- For agents: the `approval` value `confirmed_in_chat` on `get_gas_top_up`, `get_erc20_allowlist` and `get_perp_permissions` is gone; such a draft reads `saved`.
- #306: agent rules you have already signed keep working after the update, even with an approval wait of 0, approval requests that expire at once, or a wait after the loss limit trips again of under 5 seconds. Orbit's health check now names such a value ("Your rules have …; set new rules to fix it."). New rules with these values are refused.

### Setup and network connections

- Orbit now works when your state folder is reached through a link, for example a linked home folder (#173). Orbit resolves the state folder once, then still refuses a link anywhere inside it, including the folders where checkouts, approvals and proposals are kept.
- For agents: no tool changes.
- (#264) You can now tell Orbit how often it checks your accounts, to fit your connection's plan. **Low** checks every 5 minutes (saves a free connection's allowance), **medium** every minute (the usual pace, and the default, so nothing changes unless you ask), **high** every 20 seconds (fresher, uses more). Ask your agent ("check less often to save my free allowance"); it takes effect at once, needs no confirmation, in either direction, and is remembered when Orbit restarts. It can also be set in `config.toml` (`[mcp] rpc_usage_mode`), and a choice made in chat wins over it.
- It only changes how often Orbit refreshes values and history in the background; the protective background checks keep their usual pace. The watchdog is not affected, and before anything is sent Orbit still takes fresh readings and runs its checks as it always did. If your connection says it has run out of free requests, Orbit may suggest low mode in plain words; it never switches by itself. If your settings file sets `poll_interval_s` to anything at all, that value is used instead of the mode, and the health check says so.
- For agents: new tool `set_rpc_usage_mode` (`mode`: `low`|`medium`|`high`; also the owner-console action of the same name), audited as `agent_on_owner_word`. `health_check` and `get_onboarding_status` carry `rpc_usage` (`mode`, `source` chat|config, `checks_every_s`, `poll_interval_overrides_mode`, plain `note`, and `suggestion` after a 429). Staleness rules (three base poll intervals) and every pre-send read are unchanged in every mode.
- Orbit's double-check of your network connection is stricter and easier to see (#298).
  - Health now says how long Orbit has been unable to double-check your network connection for each Safe, when that keeps happening. Nothing is paused for this.
  - When your connection gives an answer for a setting or price and Orbit's own connection says that same read fails, at the same block, the action is refused (it isn't recorded as a pause). The same goes for a perps order's conversion token when Orbit's own connection gives an empty answer for its decimals.
  - When both connections say a read fails, Orbit no longer counts that as the two agreeing, so it can't lift a pause about that read. Perps orders used to go ahead marked "not double-checked" in this case; other actions were already refused.
  - When your connection doesn't answer a read at all (busy, or missing that block), Orbit no longer takes that as "this read fails"; the action says your connection didn't answer.
  - A perps order whose other Safes' Hyperliquid accounts couldn't be double-checked is now marked "not double-checked", like any other action.
  - For agents: `health_check.reliability.network_check_unconfirmed` lists `{safe, chain, unconfirmed_since_unix, unconfirmed_for_s, note}` per Safe whose background check has not compared since then; empty when every check compared. The global provenance carries `other_safes_unconfirmed: true` when set.
- Checking a paused network again from chat now works in two cases that used to stay paused (#304). A read-only Orbit with no operator wallet can clear the pause left after Orbit repaired its saved network checks, when your Safe holds no positions. And a session set up only through environment settings, with no settings file, can repair those saved checks too. If your Safe holds positions, the operator is still needed, and a settings file that exists but can't be read still stops the repair.
  - For agents: `recheck_network_pause` no longer reports `reset_refused` when the config file is missing; it still does when the file is unreadable.

### Perps and stop-loss

- Your agent can now prepare orders on every Hyperliquid market your Safe can trade, not only the ones the Hyperliquid package lists (#291). A market you added to your Safe's trading markets, such as ETHFI or ENA, works like BTC, ETH or HYPE. A market your Safe's permissions don't include is still refused.
- For agents: `prepare_perp_order` takes the markets bound in the Safe's root under the trusted perps package, from the same reader as `protect_position` (#285). Use it instead of a raw `execute_action` for those markets. A market outside the root is still refused with state `market_not_covered`.

### Seeing your money (value, open orders, billing)

- If the check Orbit makes when you approve the plan payment refuses it, or the approval window runs out, you can now ask for a new price and try again (#246). Nothing was sent in either case, and nothing blocks you any more. A review that is still open, or one that may have sent something, still waits to be checked.
- For agents: a plan payment approval whose policy review ended `failed` or `expired`, with no transaction hash, no execution and an attempt history that shows nothing went out, now reads `not_dispatched` (it was `policy_review`) and no longer blocks `prepare_subscription_approval`. This extends the #242 rule to the review path.
- To record that a plan payment approval was sent, you now give its transaction hash (#247). A note alone is refused in plain words, because a wrong note could never be corrected and would block new prices for good. Recording that it was not sent, and other kinds of operations, work as before.
- For agents: `resolve_operation` with `finding="executed"` on a plan payment operation requires `evidence` to be a 0x transaction hash; otherwise it refuses with code `transaction_hash_required` and records nothing. Rows already recorded stay as they are.

### Protection (loss check, watchdog)

- The watchdog is more careful before it carries on past blocks your network connection no longer keeps (#276). Each of the checks it makes before carrying on now looks at different blocks near the cut-off, so a short stretch the connection still keeps is found and nothing is skipped over it.
- Health now lists every stretch the watchdog could not read that still falls inside the loss window, not only the latest one.
  - For agents: the watchdog's per-Safe status carries `earlier_skipped` (a list, omitted when empty) next to `skipped`; `verify_setup`'s watchdog check names each one.
- #292: when the watchdog sees a deposit or withdrawal Orbit did not send (for example several positions changed in one transaction), a loan in it is now counted the right way round, if Orbit has already seen that position as a loan in an action it did send. Borrowing now counts against the loss check unless the borrowed money reaches your Safe, and paying back a loan no longer counts as a loss of twice its size.
- Such an action is still checked the cautious way: nothing in it is counted in your favour. A repay there counts the money that left your Safe, as a deposit there always has. A loan that goes down by more than your Safe paid still counts that drop as a loss.
- If your module allows a loss of 100% or more on a position, Orbit never counts a loan going down as paid for on this path; the drop counts as a loss.
- A position Orbit has not yet seen as a loan is counted as before.
- Expected after updating: nothing to do. The watchdog learns which positions are loans from the next action Orbit sends on each of them. Actions it was still waiting to check from before the update are checked both ways, as a loan and as money you own, and the reading less in your favour is kept.
- For agents: on the watchdog's "anomalous" path each position's move is netted on its own sign. A position whose last verified `isDebt` instruction (an exact, measured call) was a debt counts `value_new − value_prev` as loss, under the #290 guard (debt falls count only while they add up to no more than the Safe's priced outflow × (1 + decrease bps), otherwise with the asset sign); with decrease bps ≥ 10000 no debt fall counts. No net gain is credited. Unknown positions keep the asset sign. A waiting entry saved before 0.1.6 is valued with both signs: the larger loss against the smaller allowance.
- #306: new agent rules where your agent waits for your approval are refused if the approval wait is 0, or if approval requests expire at once. Either way every request would expire the moment it was made, so nothing that needed your approval could ever run.
- #306: in new agent rules, the wait after the loss limit trips again has a minimum of 5 seconds. Lower values, 0 included, are refused with "The wait after the loss limit trips again is too short. Enter at least 5 seconds." Before, 0 meant the agent never waited for you after a second trip.
- #306: changing a wait between actions (swaps, instructions or bridges) from the owner page now takes only the choices setup offers: 30 seconds, 2 minutes, 10 minutes or 30 minutes. Other values, 0 included, are refused in the same words setup uses. A wait already on chain that you keep as it is counts as no change.
- For agents: `propose_global_mandate` refuses `review.window_s = 0` or `review.expiry_multiplier = 0` with `mode = explicit_approval`, and `circuit_breaker.retrip_escalation_window_s < 5`, in plain words; the error data carries `code` (`approval_wait_zero`, `approval_expiry_zero`, `retrip_wait_too_short`) and `field`. Signed rules are not re-checked on load. The G1 interview field `global.circuit_breaker.retrip_escalation_window_s` carries `"minimum": 5` (every other field `null`). `health_check` adds `rules_advisories` (`{safe, note}`) for signed rules with such a value, per-chain rules valid only in WALLED mode included; it never blocks. A module-settings `SetControl` on a cooldown refuses any value outside setup's `OPTIONS_SECONDS` unless it equals the value read on chain.

### Failure reasons

- When an action needs limits that were never signed, Orbit's message now says plainly that the owner sets limits by answering a few questions and signs them in chat or on the owner page, without naming internal tools (#297).
- After a network connection changes, Orbit's note about restarting the watchdog now says exactly which saved answer to use for the restart (#297).
- For agents: the MandateRequired and MainnetMandateRequired texts no longer name tools. Their data now carries `use_instead: {"tool": "propose_global_mandate"}`; the codes are unchanged. The restart hint names `restart.call_args` and says never to pass the nested `restart.review`.
- Preparing a settings change no longer stops at the first hiccup reading your network's newest block, or which network the connection is on (#307). Orbit asks again a few times, as it already did for the settings themselves, and if the network stays busy it says to try again in a minute instead of a bare "chain head could not be read". The whole read keeps one time limit.
  - For agents: that refusal now carries `data.code: "network_busy"` with `retry: true` for a transient failure, or `settings_read_failed` for a lasting one, like the #289 settings reads.

### Owner page

- When a request to choose a version doesn't come from the owner page itself, the message now says the version can be chosen on the owner page or by asking your assistant in chat (#288).
- #295: a change you signed is marked as done only once the network has settled it, so a rare reorganisation of Base can no longer leave it marked as done when it didn't, in the end, run. Until then its status says "Your change ran; Orbit is waiting a minute or two for the network to settle it." Orbit keeps checking on its own and marks it, and finishes it (a new permissions root, a plan payment) when that is due, with nothing for you to do.
- What counts as having run is unchanged from 0.1.5: the reviewed transaction itself, whoever sent it, or, when you ran the reviewed change another way (from your own wallet), the reviewed result in place on your Safe as finishing accepts it.
- For agents: the local "checkout ran" mark is written once the evidence is at or below every configured endpoint's own `safe` (else `finalized`) block (#278): the Safe's `ExecutionSuccess` for that exact transaction, or, for E40(b), the block at which finalize saw the reviewed outcome live, with the Safe's nonce moved at that settled block and the outcome still live. `get_checkout_status` and `finalize_checkout` add `run_state` (`"ran"`, `"settling"` or `null`) and `settling_note`. Orbit's acting process reads a settling checkout again every poll interval (`mcp.poll_interval_s`); once marked it runs the due `finalize_checkout` itself.
- Home's background reads of payment receipts are now shared: pages that load close together no longer start the same reads twice, and no more than four run at once. A full receipt memory now makes room for new receipts instead of dropping them (#296).

## 0.1.5 (2026-11-07)

### Check these before you update

- Tool answers now arrive as compact JSON, without indentation or line breaks (#163). The content is the same, key for key and in the same order; only the spacing went, which cuts what an agent pays for each answer, and again on every later turn, by about a fifth. An agent that reads answers as JSON sees no difference. One that matched the indented text (for example a line-by-line read) needs to parse the JSON instead.
- Once setup is complete and verified, `get_onboarding_status` leaves out the finished setup steps by default (`stages`, `quick_setup`, the first-sitting questions and the predicted address) and adds `onboarding_complete: true`. Everything else is kept, including all that can still change on its own: withdrawals to collect, a network being added, activation steps, the first swap, protection and funding. Pass `detail: true` for the full answer as before. The owner page always reads the full answer.
- The older ways of naming a Safe in a tool call, deprecated in 0.1.3, are refused from 0.1.5 (#170): `identity`, `scope`, `setup_scope`, the bridge `source` / `destination` objects, `get_add_chain_context`'s `destination_chain` / `destination_safe` / `expected_destination_safe`, `set_aside_add_chain`'s `safe` (now `source_safe`) and `get_checkout_draft`'s `module` (now `expected_module`). Nothing is done; the refusal says `code: identity_shape_removed` and carries the whole call in the one shape as `use_instead` (every argument sent, with only the Safe's naming converted), so calling again with it works. An agent that already passes `safe` (with optional `expected_safe` and `expected_chain_id`) sees no change. They are no longer in the published tool schemas, and `safe` is now listed as required on every tool that acts on an existing Safe.
- `confirm_gas_top_up_values`, `confirm_erc20_allowlist` and `confirm_perp_markets` are removed, from chat and from the owner page's actions. They were not needed since 0.1.3: `compose_root` carries the saved values into the owner's batch, and the owner's signature approves them. Save the values and compose, as before.
- An add-network reference (`context_revision`) from 0.1.2, in the older four-part form, is no longer read: the call is refused with `code: add_chain_revision_outdated`; read `get_add_chain_context` again and confirm with the owner. References from 0.1.3 on are unchanged.
- For agents: `get_watchdog_settings` adds `restart.call_args`, the restart review as `restart_watchdog` takes it (flat `safe`, `expected_safe`, `expected_chain_id` and the three revisions); pass it exactly as given. `restart.review` keeps its nested `identity` for the owner page, and passing it to `restart_watchdog` is refused as an older shape. A restart answered `stop_pending` also carries `call_args` for the retry.

### Setup and network connections

- Before a trial run, Orbit now asks every one of its own connections once, at the same time, for the newest block it has (#275). The connection the trial run uses (your private one, or the first of Orbit's own that answers) is then measured against the newest of those: Orbit waits a moment for it to catch up, and if it stays behind a block another connection confirms, the action is refused as "the block was already old when the simulation started; try again". Before, when only one connection was asked and it was stuck on an old block, nothing noticed. A busy connection is not asked again and is simply left out.
- Expected after updating: a trial run can take up to one connection's answer time longer when one of Orbit's own connections is slow to say which block it is on.
- For agents: no contract change; `facts.block_already_old` (`retry: true`) can now also come when the trial run's own source was the only one stuck.
- Orbit no longer uses a block count of its own ("12 blocks below the newest", `CONFIRMATION_LAG`) anywhere (#278).
- Saying that an owner review "never ran" (it was replaced by another transaction): Orbit now relies only on blocks every one of your Safe's connection endpoints calls settled by the network itself (its "safe" block, or its "finalized" block where "safe" is not offered). Before, it used 12 blocks below the newest. On Base the "safe" block is about one to two minutes behind the newest (measured 6 Nov 2026: 49 to 98 seconds on three connections), so this answer can take that long to appear; until then the review reads "Orbit cannot yet say what became of this review … Read this review again in a moment". On HyperEVM the settled block is the newest one, so it is immediate. If an endpoint does not say which blocks are settled, Orbit does not claim the review never ran. Orbit also claims it only when the connection that answered each part of the Safe's history shows, in the same answer, that it had the last block of that part; otherwise the review stays "cannot yet say" and nothing about it is released.
- A guardian funding transaction now counts as final once its block is settled by the network in the same way and is still the block at that height. On Base that is about one to two minutes after it lands instead of about 24 seconds; until then an unfinished plan's funding step is carried into the next plan, as before.
- Orbit's background check of your connection now compares at the newest block one of its own connections reports, pinned by number and hash, once your connection has it. A connection that stays behind no longer pauses actions by itself; an action through it is still refused as behind.
- Expected after updating: on Base, "never ran" for a replaced owner review and "final" for a guardian funding transaction come a minute or two later than before. That is the network's own settlement, not a stuck check.
- For agents: no contract change; `Observed::Unknown` lasts longer on Base before `never_ran`.
- Orbit's background check of your network connection now treats a read as "failing on both sides" only when both connections say the call itself reverts (#279). Another error on either side (for example a connection that no longer keeps that block) means nothing was compared: the check records nothing and tries again on its next reading, instead of counting it as agreement.
- The background check now waits for and retries Orbit's own busy connections with the same `[fork]` settings (`retries`, `retry_backoff_ms`) as every other check, instead of fixed defaults.
- For agents: no contract change.
- Orbit's own free connections no longer hold your actions back when they are slow, busy, out of date or out of reach (#280, owner decision 6 Nov 2026). They can stop an action only with proof: when one of them and your network connection both answered for the same block and gave different values. Before, an action other than a withdrawal or another exit was refused whenever none of them could double-check it in time.
- When none of Orbit's own connections could double-check an action, the action is decided on your network connection's answers and goes ahead if nothing else stops it. The result and the audit trail say so: "Orbit couldn't double-check the network right now, so this uses what your network connection reports." Orbit keeps checking in the background, and the limits your module enforces on chain apply to every send.
- A send no longer waits for Orbit to have recently confirmed your connection against its own connections, and no longer runs that check first. Only a pause stops a send: a difference Orbit found, a reading of your Safe that failed on your connection (lifted at send by a fresh check, as in 0.1.4), or a record of the checks that can't be read.
- When the check Orbit runs for an action proves a difference (your connection and one of Orbit's own gave different values for the same block), the network is now paused, exactly as when Orbit's background check finds one. Trying the same action again while Orbit's own connections are busy can't go ahead on the value just shown to be wrong. Such a pause lifts by itself once Orbit checks an action again and the same values agree; Orbit's regular background check alone doesn't lift it, because it doesn't read all of them.
- You or your agent can check a paused network again at any time, from chat or from the console (new read `recheck_network_pause`, no signature). It re-reads every value the pause is about on your connection and on Orbit's own, and removes each one that now agrees, or that no longer exists on either side (for example a position you closed). The pause lifts once nothing is left. A pause no longer waits for a particular next action to clear it.
- If Orbit can't read its saved network checks, sends stay paused ("Orbit can't read its saved network checks, so sends on this network are paused until Orbit checks again."), and the same check repairs it from chat (#299): it keeps the unreadable copy for support, pauses every network until each one is checked again, and checks them at once. Only what fully agrees resumes. Before, the file had to be restored or removed by hand.
- The first send through a connection Orbit has never confirmed (for example right after you change it) runs one short check against Orbit's own connections. If they show different values for the same block, the send is refused and the network is paused, as for any difference. If they are busy or out of reach, the send goes ahead. The check runs once per connection, not on every send.
- Orbit's background check no longer pauses actions when your connection simply doesn't have the block it is checking yet (a backup a block behind, or a connection that doesn't keep older state). Only a different answer for the same block pauses.
- With a private connection saved for a network, trial runs now run on it first, and Orbit's own connections are the fallback. With Orbit's free connections saved, nothing changes.
- A setting Orbit read for an action (your module's mode, its permissions, its loss limits and wait, the wallets that control your Safe) is now checked again on your own connection's newest block, not on Orbit's free connection. A setting that changed meanwhile still stops the action.
- HyperCore orders follow the same rule: one of Orbit's own connections that doesn't answer leaves the order's reads unconfirmed instead of refusing it; a different answer at the same block still refuses. Such an order is marked in its result and audit row with the same "couldn't double-check" note.
- Orbit's own limits (how much one action or one day may move, how much may sit in one place, perp leverage, the loss brake, and which actions count as reducing risk) are worked out from what your network connection reports, and from the trial run, which now runs on your private connection when you have one. When Orbit's own connections can't double-check, nothing independent confirms those values; the limits your module enforces on chain still apply to every send.
- Unchanged: a difference refuses (`facts.reference`), a connection behind the block is refused (`facts.connection_behind`), a block already old when the trial run started is refused (`facts.block_already_old`), and the wallets that control your Safe stay anchored on the record made at setup.
- Expected after updating: on a network where Orbit's own connections are often busy, you will see more actions go ahead marked "couldn't double-check" and fewer refusals. That is the change, not a missed check.
- For agents: Orbit-only limits (`caps.per_tx`, `caps.daily`, `global.caps.concentration`, `global.caps.max_perp_leverage`, `circuit_breaker`, the direction rules) are evaluated on the owner connection's facts and trial-run results; `policy.facts_unconfirmed` marks when no reference double-checked the facts.
- For agents: a `network_paused` refusal now carries `use_instead: {"tool": "recheck_network_pause"}` and its `next` names it; simulate's `policy.send_gate` carries the same `use_instead` for a pause. `recheck_network_pause(chain?)` returns, per Safe, `lifted`, `values_cleared`, `values_left` and `could_not_check`, or a `reason` (`unreadable_record`, `connection_unavailable`, `nothing_to_recheck`) for a Safe it skipped; `still_paused` is the record after the check; `unreadable_record_moved_to` names where an unreadable record was set aside. health_check's `network_check` entries carry `recheckable: true`.
- For agents: `policy.facts_unconfirmed` can now be set on any action, not only an exit; `facts.reference_unavailable` no longer refuses an action at the policy step (it still names a trial run that could not run on any connection). `policy.send_gate` no longer reports "not confirmed recently"; it appears only for a pause or a connection behind the network during a pause lift. A reference answering a JSON-RPC error that is not a revert (a pruned block, "header not found") now counts as no answer, never as "this call fails".
- A settings-only permissions update, such as changing the module's wait time, now works on a Safe with the Hyperliquid perps package installed (#289). Before, it was refused unless the perps package was named. Your trading markets are carried exactly as they are: no new market review and no new step.
- For agents: `compose_root` without `add_packages` composes the perps package whole and carries its markets unchanged. It is refused (in plain words) only when the saved market list differs from the Safe's current markets; name `dialectic/hyperliquid-perps` in `add_packages` to apply that list with its review. A position subset or `keep_existing: false` on the perps package is still refused.
- A settings-only change no longer stops at Pending changes with "Gas Top Up revision differs from the reviewed draft" when your Gas Top Up or token-transfer settings are already the ones your Safe carries. Settings you already approved are carried as they are; settings you changed since still need their review.
- When Orbit can't read your network for a moment while preparing a change (a busy or slow connection), it asks again on its own, and if that still fails it says plainly that it couldn't read your network just now and that you can try again in a minute. A failure that isn't about the connection says what Orbit couldn't read (for example "the price feed of one of your tokens"). Before, it said only "Feed route is unavailable".
- For agents: a settings-only `compose_root` answer's `next_action.args` is now the exact `update_checkout_draft` call: `expected_revision` filled in, `{kind: "replace", item_id, intent}` when a permissions item is already pending (else `add`), and the intent carries every installed setting draft's revision the live root already holds. A compose without `add_packages` needs no `gas_top_up_revision` / `erc20_allowlist_revision` when the saved draft is unchanged since the owner last approved it (whatever root recorded that approval). A transient read failure while preparing refuses with data `{code: "network_busy", retry: true, detail}`; retry the same call. Other read failures carry `{code: "settings_read_failed", retry: false, detail}`. `detail` names what was read (a token address for feed reads) and the redacted error; the owner sentence never does.

### Setup guidance

- Adding a network now gives one statement about the new Safe's address, the same one the finished setup prints (#128): a Safe this Orbit's setup created gets the same address on another network when the same owner wallets and approval threshold are recorded there (a Safe set up with an earlier version of Orbit keeps its one address everywhere); a Safe you brought to Orbit gets a new Safe at a different address. Orbit still shows the new address before anything is sent to it. Before, the setup's closing sentence promised the same address from the agent's key, while the add-network context always said it was not guaranteed.
- For agents: `get_add_chain_context` adds `same_address` (`expected`: true, false, or null when it depends on wallets still to be recorded; `address` when known; `note`; `rule`). `same_address_guaranteed` is now true when `same_address.expected` is true, instead of always false. The completion line no longer names the module or the operator keystore. `get_onboarding_status.predicted_safe` is where the new address is shown before funding.
- For agents: the shorter finished-setup status still changes when a withdrawal becomes ready to collect, a network is being added, or protection changes, so keep reading it as before. Setup that isn't finished always gets the full answer.
- Asking about a Safe transaction Orbit never saved a review for now gets a plain answer about that transaction instead of the error "Setup finalization: Exact historical reviewed artifact is unavailable" (#215). Orbit reads your Safe's transaction list and your Safe's current position in its queue and says whether the transaction already ran, ran and failed, can never run because a different transaction took its place ("Nothing to sign for it, and it can be left as it is."), is next in line, is waiting behind others, or isn't known. A queued transaction Orbit didn't review says so: check what it does before approving it.
- For agents: `get_reviewed_batch_status` for such a hash answers with `reviewed_by_orbit: false`, `state` (`executed`, `reverted`, `superseded`, `queued_next`, `queued_behind`, `not_found`, `other_safe`, `unknown`), `sentence`, `retry`, and `nonce` / `safe_nonce` when read. A Safe or network that isn't the named one is refused with `code: safe_identity_mismatch`. Batches Orbit did review answer as before. Whether a queued transaction Orbit didn't review would fail is not checked. What happened is read from the network, not taken from the Safe's list: "ran" and "ran and failed" need the Safe's own record of it on chain, and "can never run" needs the chain to show a different transaction ran at exactly that turn (its Safe hash, rebuilt from the list's details for that turn, matches an execution on chain). When the list is behind the network, the answer is `unknown` with `retry: true`: check again shortly.
- Declining a proposed change to your signed limits works from chat as well as on the owner page, with the same effect: the proposal is declined, nothing is signed, and the rules Orbit follows stay as they are (#286). Saying no in chat came in 0.1.4; your assistant is now always told how to do it, so it doesn't send you to the owner page only to say no.
- A decline on the owner page is now in the audit trail too, like the one from chat. Before, only the chat decline was recorded.
- For agents: the chat decline is `present_mandate_for_signing` with `proposal_id` and `decline=true`. The `next` that hands over a limits proposal for signing ends with the decline call for that `proposal_id`. Both declines are recorded as `mandate_proposal_decline`, with `by` (`owner` on the page, `agent_on_owner_word` from chat) and `surface` (`owner_page` or `mcp`).

### Package trust

- A package's details now list the tokens it uses on each network, with the positions that use them, so the Packages page can show a Tokens tab with explorer links. Taken from the curator-signed package only, and only the tokens it declares as tokens: pools, routers and other contracts are never listed. (B3)
- For agents: `get_package` gains `tokens: [{chain_id, address, symbol, used_by_positions}]`. `symbol` is `null` when Orbit has not seen the token yet. Only declared tokens: each position's `positionTokens` (used by that position), and price-feed and bridge input tokens (empty `used_by_positions`). A position that declares none adds nothing. Existing fields are unchanged.
- Your curator can now change the key that signs its live data without you reinstalling anything. Orbit accepts the new key only when the curator's own signing key, the one that signed your installed package, vouches for it, and it stops accepting the old key once the curator retires it. Nothing changes for you: no new step and no new signature. (#245)
- For agents: feeds may carry `key_rotations`, statements signed by the package's curator key under `makina-data-feed/1/key-rotation`. `audit_package` now reports `signer_key_rotated` (info) for a live key the curator endorsed, `signer_key_retired` (hard) for a retired one, `key_rotation_refused` (warn) for a statement it did not accept, and names the key that signed the served positions. `signer_key_mismatch` now means no accepted statement endorses the live key.
- If Orbit's record of those key changes is ever damaged, Orbit keeps it as it is and pauses every curator feed until the file is repaired or a saved copy is put back, rather than forgetting a retired key. Don't delete the file: it is the only record of which old keys were retired. `health_check` says so on each feed (`feed_keys`). (#245)
- For agents: a curator key that signed your package can now also change the key its live data is signed with, for existing installs, with no owner step; `audit_package` names the signing key. `feed_keys_unreadable` (warn) means the record above is damaged.
- Two packages, or two versions of one package, that declare the same position with only a different name for it now compose. A position your Safe already has keeps its existing name, so nothing changes on chain and there is nothing to sign. A new position takes the name from the package being installed. The name is only how the action is shown and called; what it is allowed to do is unchanged (#283).
- For agents: `compose_root`'s `root_diff` has a new `relabeled` list (`position_id`, `instruction_key`, `from`, `to`, `label_from`, `kept_existing_name`, `other_labels`). A position already in the root keeps its action names (`kept_existing_name: true`; the incoming name is in `other_labels`). Where a template uses the label for anything but the action name, compose still refuses: "Only the label differs: install the package version that matches."
- A package its curator has retired is now shown as no longer offered, not as a rejected or untrusted package. It can't be newly installed: "This package is no longer offered by its curator, so it can't be newly installed. Safes that already have it keep working." Safes that already have it keep working unchanged (#287).
- For agents: `list_packages` leaves such a package out of `packages` and out of `rejected`, and lists it under a new `no_longer_offered` array (`package_id`, `version`, `status`, `installed_on`, `note`). `get_package` and `install_package` refuse it with code `package_no_longer_offered`, `retry: false`. `get_package` refusals now carry their typed code too (`package_not_found`, `catalog_busy`), and setup selection (`select_setup_packages`) refuses a retired package with the same code.

### Perps and stop-loss

- A Hyperliquid order whose slot an open order of your Safe already uses is now refused before it is sent, with words that say why (#165). Hyperliquid would have dropped it silently while the transaction still succeeded, so it looked sent. This now holds however the order was prepared, not only through Orbit's order tool. Closing a position is not affected.
- For agents: `simulate_action` / `execute_action` refuse a perp order (not `close_position`) whose client id an open order holds; the message names `prepare_perp_order`, which picks a free slot, or cancelling the open order.
- If you chose Hyperliquid without Orbit's signer but haven't approved that change in your Safe yet, the signer status now says so: Orbit holds its signer step until you approve the change or choose the signer again (#174). It no longer reads as if the choice were already in place.
- A removal of Orbit's signer that you prepared but never approved can now be discarded on your word, from chat. Until then, Orbit won't prepare adding its signer again, so you never get two batches that undo each other.
- If Hyperliquid quietly drops Orbit's signer step, a change that leaves the signer out no longer waits forever: it waits only while the status still calls the step unconfirmed, then goes ahead. If the signer appears after all, Orbit stops using it and offers its removal, as before.
- A removal prepared earlier that can't be used any more is set aside when Orbit's signer is prepared again, and Orbit asks you not to approve it.
- For agents: `prepare_hyperliquid_signer` refuses Orbit's operator wallet while a removal still awaits the owner (code `signer_removal_pending`); `discard_prepared_removal: true`, only on the owner's word, discards it once the new batch is prepared and returns `removal_discarded`. If the removal's state can't be read it refuses (code `signer_removal_unreadable`, retry). These paths are reached only once a package declares the signer step.
- Stop-loss and take-profit now work on every Hyperliquid market your Safe can trade, not only the ones the Hyperliquid package lists (#285). A market you added to your Safe's trading markets, such as ETHFI, can be protected like BTC, ETH or HYPE. A market your Safe's permissions don't include is still refused.
- On a market the package doesn't list, a stop-loss uses, in order: the agent's value for that one order, your own setting, then the package's default for markets it doesn't list. With none of them, the stop-loss is a limit at your trigger price. Orbit picks no allowance of its own. The preview names where the allowance comes from ("the package's default for markets it doesn't list").
- For agents: `protect_position` covers every market bound in the Safe's root under the trusted perps package. `get_stop_loss_slippage` adds `unlisted_in_use_bps`, `unlisted_source` (`package_unlisted` for the new default) and `package_unlisted_bps`, and `in_words` gets a second sentence when markets the package doesn't list exit differently. A refused market now reads "isn't one of the markets this Safe's permissions let it trade" (state `market_not_covered`, unchanged). Package authors: the new manifest field is `protective_orders.unlisted_market_slippage_bps` (docs/package-manifest-schema.md).

### Seeing your money (value, open orders, billing)

- Each position in the portfolio now says which of your packages it belongs to, so the Packages page can show the value held in each package. (B2)
- For agents: `get_portfolio` position rows gain `package_ids` (a list; a position can belong to several packages; empty when no installed package governs it). Existing fields are unchanged.
- Payments in Activity now show what was paid, in USDC, and which Safe paid, so Billing's payment history is Activity filtered to payments. The amount is read from the payment itself on Base: the USDC your Safe sent to the plan's billing address, so renewals show what they really cost; the price you confirmed is only used to double-check it. A transfer to anyone else is never shown as a payment. When the payment can't be read, no amount is shown rather than a guess. (B4)
- For agents: `GET /api/owner/activity` payment rows' `technical` now carries the event's `curator`, `tier`, `state`, `source`, `tx_hash` and `note`, plus `amount` (or `null`), `token_symbol` ("USDC"), `token`, `amount_source` (`receipt`, `confirmed_quote` or `null`), `amount_matches_quote` (or `null`) and `payer_safe`.
- Orbit now reads the plans and their prices from the curator-signed catalog, at the terms in force today, next to your current plan and which plan each package needs. This drives Change plan on the Billing page, and your agent can read the same in chat. A package that doesn't say which plan it needs is never shown as Free. (B8)
- For agents: new read `get_plans` with `safe` (also console action `get_plans`): `{tiers: [{id, rank, amount, token_symbol, period_s, grace_s}], current: {tier, state, state_words, paid_until, next_payment_due, auto_renew}, packages: [{package_id, name, min_tier}], source: "signed_catalog"}`. `free` has `amount`, `period_s` and `grace_s` null. Moving to a smaller plan isn't available; turn off renewal instead.
- Unchanged, and now said: the cautious total that your limits are measured against counts your Safes' on-chain holdings only, minus money still on its way between them. Hyperliquid is left out on purpose, because the smaller figure is the safe one for limits (#288).
- For agents: that figure is the fleet's `nav.conservative`. When the headline `nav.amount` includes Hyperliquid, `get_portfolio`'s global answer adds `nav.conservative_scope`, one sentence saying that `conservative` is `evm_amount` minus the in-flight double count. Do not compare `conservative` with `amount` as if they covered the same holdings.

### Previews and inputs

- The plain words for moving USDC to and from your Hyperliquid account ("Move USDC from your Safe to your Hyperliquid trading account") are now shown only when the action is the reviewed Hyperliquid package's own funding instruction, under its own label, not merely at the same position (#166). Permissions composed by Orbit are unaffected; an action from permissions built elsewhere keeps the generic "(unverified name)" words.

### Protection (loss check, watchdog)

- When two loss-check records were made in the same second, the loss-limit sentence in Orbit's health check now always comes from the one recorded last. Before, which of the two sentences was shown could change from one call to the next (#288).
- For agents: `health_check`'s loss-check `note`; same-second records are ordered by when they were recorded.
- #290: paying back a loan no longer reads as a loss. Before, a repay was counted as a loss of about twice its size, which could stop your agent for a while (the loss limit) and, after a few repays, build toward a watchdog pause. Now the money you pay out is set against the debt it removes, so a normal repay counts as about nothing. Borrowing is counted the same way: the money you receive is set against the new debt.
- Still counted as a loss: a repay that removes less debt than the money that left the Safe, and a borrow that brings in less than the new debt. Borrowing with too little received used to go unnoticed; it is now counted.
- A debt that goes down by more than your Safe paid is still counted as a loss of that drop, as before. Only a repay your Safe paid for is set against the debt.
- Where Orbit can't tell from the transaction itself whether a position is a debt (an action Orbit did not send), it counts it as before. That is the cautious way for a repay; a borrow there is still checked only by your module.
- Expected after updating: nothing to do. A loss limit that a past repay set off clears on its own as before; one that needed your reset still needs it.
- Expected after updating: a borrow now also looks at what came into your Safe. If you borrow a token Orbit can't put a price on, the loss check holds that action (the watchdog counts it as an action it could not check) until it can be read or you reset it. Before, such a borrow went through unchecked. Borrow packages that declare their debt token are not affected.
- For agents: a loss-check record for a debt position (`isDebt` in the call's instruction) now reads `realized_loss = (value_new − value_prev) + outflow − inflow`, never below zero. A repay never credits what came in, and is read this way only while the debt fell by no more than the Safe paid (within the module's decrease tolerance); a bigger fall is read with the asset formula, as before. A borrow's allowance is `inflow × increase bps`. `kind` still names the direction of the position's value: "decrease" for a repay or an unchanged debt, "increase" for a borrow. The breaker's record detail adds `is_debt`.

### Failure reasons

- An exit or a venue position on a Safe whose signed limits were removed, can't be loaded, or don't cover it now gets the same plain refusal as a swap or harvest ("Nothing was sent. The signed limits for this Orbit were removed…"), in a trial run, in a send and at the mainnet check (#226). Before, it got the older developer text naming the machine.
- On an Orbit where limits were never signed, a venue action now reads: "Nothing was sent. No limits have been signed for this Safe yet, and this action needs them. Ask the owner to set limits…", with the same chat and owner-page paths.
- For agents: these refusals carry the same `rule` as the swap and harvest ones (`mandate.removed`, `mandate.unavailable`, `mandate.safe_not_covered`). A never-signed Orbit keeps `code: mandate_required`. At the mainnet check, an exit or venue action on an Orbit that had limits before now answers this `PolicyDenied` with `rule: mandate.*` instead of `mainnet_mandate_required`; both refuse, but branch on the new rule.

### Owner page

- After a change is sent to your Safe app, the next step now reads "Open the Safe app and approve with your wallets", instead of talking about owner signatures. (B1)
- For agents: `get_checkout_proposal` / `propose_checkout` `next` text changed; relay it as is.
- While a change waits in your Safe app, its status now shows how many of your wallets have approved it, for example "1 of your 2 wallets approved", and says it's ready to run only once enough of your wallets have approved. If the Safe app can't be reached, it says so instead of guessing. (B5)
- For agents: `get_checkout_status` gains `approvals: {have, need, signed_by} | null`, `ready_to_run: boolean | null` and `approvals_unreadable: string | null`, read from the Safe app's row for this exact transaction. Both are `null` with no reason on the download path; `null` with a reason when the Safe app didn't answer. Say "your wallets", never other people.
- Needs you now shows "Finish approving your changes" for each Safe with changes that aren't finished yet, and opens the changes to approve. Activity shows a change sent to your Safe app as waiting for your wallets until it's done. Both come from Orbit's own records; nothing is read from the network for them. (B6)
- For agents: `GET /api/owner/needs-you` can carry a notice with id `checkout_pending:<safe name>`, `open: "changes"` and `technical: {revision, item_count, review_id?}`. `GET /api/owner/activity` can carry a `waiting` entry with id `checkout:<review_id>`, the top-level `review_id`, and `technical: {safe, safe_tx_hash, proposal_status}` where `proposal_status` is `submitted`, `refused` or `unknown`.
- One read now lists every change waiting for you: new agent rules to sign, and each Safe's changes to approve. It drives the "N changes to approve" badge and the list of changes, and your agent can read the same list in chat. It uses Orbit's own records only. (B7)
- For agents: new read `get_pending_changes` (no arguments; also console action `get_pending_changes` and `GET /api/owner/pending-changes`): `{mandate: [{proposal_id, created_unix, expires_unix, origin, change_count}], checkouts: [{safe, network, chain_id, revision, digest, items: [{item_id, kind}], review_id, safe_tx_hash, proposal_status}], total, unreadable_safes}`. For approvals and whether a change ran, use `get_checkout_status`.
- When a step needs your signature and no link was given, Orbit now offers the chat path first: "Ask your assistant to paste the signing link here in chat, or to open the owner page again." Before, it named only the owner page (#288).
- When another Orbit process is already serving the owner page, the message now ends "Ask your assistant to reopen it, or go on in chat.", so the owner page is never the only way offered.

## 0.1.4 (2026-11-06)

### Setup and network connections

- A trial run (simulation) that meets a busy connection now moves on to the next of Orbit's own connections straight away, instead of trying the same busy one again (canary rc.3, Base item 2). When the connection says how long to wait (its `Retry-After`, or its rate-limit window such as Base's one second), Orbit leaves it alone for exactly that long and, if no other connection could do the run, asks it once more after that wait. When it says nothing, Orbit does not wait at all, except for the `[fork] retry_backoff_ms` you may have set.
- When every one of Orbit's own connections was busy, the answer now says so in plain words ("every one of Orbit's own connections to the network was busy or too slow to answer. Nothing was sent."), with `retry: true` and a `next` to try the same step again in a moment. When the connections failed in other ways too (not only busy, slow, or briefly unreachable), the answer is one plain sentence ("Orbit couldn't do the trial run on any of its own connections to the network. Nothing was sent.") with no network address, and claims no retry; the connection's own error goes to Orbit's log. When this computer cannot start the trial-run simulator at all, the answer says so instead and points to `health_check`. Before, it showed the raw error of the last connection tried, for example `rpc: get_block_number: HTTP error 429 … 25/second request limit reached`, with the connection's address.
- Unchanged: trial runs use Orbit's own built-in connections, never the one you saved, so changing your connection does not change where trial runs come from.
- When a busy connection could not say which mode your module is in during a trial run, Orbit now asks the next of its own connections instead of reporting the mode as unknown and refusing. "Unknown" is left only when none of Orbit's own connections could answer.
- On Base, Orbit's own connections for trial runs and double-checks are now asked in this order: PublicNode, then dRPC, then the official Base connection (`mainnet.base.org`). The official one allows 25 requests a second, so it is now the last fallback rather than the second choice. Your saved connection is not changed.
- New installs now save Base's free connections in the same order: PublicNode first, then dRPC, then the official Base connection last, so a new install does not send through the 25-requests-a-second connection first. Nothing was added or removed. Existing configs are not rewritten: a config saved with the earlier order (official Base connection first) keeps working and is still recognised as Orbit's free list, so `health_check` does not suggest switching to it. To pick up the new order on an existing install, run `record_rpc_profile` with `kind=public` again; on a network with a Safe that asks for the owner's signature, as any change to the connection list does.
- A new private connection on Base (`record_rpc_profile` with `kind=private`) now keeps PublicNode behind it as the fallback, instead of the official Base connection, because it takes the first entry of the free list.
- A trial run no longer takes a contract's own error message for a busy connection: only the connection's status (HTTP 429) or its rate-limit code (-32005, -32007) counts, so an action that would fail on chain is reported as that failure.
- A trial run whose connection timed out, answered with a server error (HTTP 5xx), or dropped the connection is no longer reported as "this action would fail": Orbit moves on to its next connection.
- When the network itself answers a trial run with the action's own failure (out of gas, the agent's wallet can't pay the network fee, an instruction the network can't run, or the wallet's transaction count out of step), Orbit shows it at once in plain words, for example "the trial run ran out of gas. Nothing was sent.", instead of trying its other connections. The network's own text stays in `error.details.node_error`, with no address.
- The plain trial-run errors no longer start with `rpc: `. They carry `code: trial_run_unavailable`, or `simulator_missing` when this computer can't start the simulator.
- `health_check` no longer warns that a Base connection made of PublicNode alone "no longer confirms transactions" (canary rc.3, Base item 3). That was true in an earlier release candidate but not today: PublicNode serves transaction receipts again (checked on 6 Nov 2026 at the newest block and 200,000 blocks back). The warning's fix also put back the official Base connection, which is the one that answers busy most often, so it no longer appears at all.
- What a PublicNode-only Base connection still lacks is older activity (logs from long ago). `health_check`'s past-activity check already measures that and says so when it matters (#147); nothing about it changes.
- Expected after updating: an owner who saw this warning before and changed nothing will simply not see it any more. That is the fix, not a missed check.
- Changing a network connection checks it against the wallets that control your Safe. It no longer needs Orbit's own free connections to answer at the same time. Each new connection must be on the right network and must show the same wallets and approvals Orbit has on record for your Safe. A Safe that Orbit has no record of yet is still compared with Orbit's own connections, so no Safe is ever accepted without evidence.
- A new connection that asks Orbit to slow down (for example Base's free dRPC connection, which does so after one or two requests) is now waited out and asked again, as long as it says to wait (or for your `[fork] retry_backoff_ms`), within Orbit's usual wait for one connection. Before, changing Base to Orbit's own free list was refused most of the time, after you had signed. If it keeps asking past that wait, Orbit says: "One of the new connections kept asking Orbit to slow down, so it couldn't be checked; nothing was saved. Try again in a minute." Your signature stays valid for that retry (for the usual hour), so you don't sign again.
- A new connection on the wrong network now reads: "The new network connection is on another network, so it was not saved. Check that the address is for this network and try again."
- For agents: `record_rpc_profile` refusals carry `data.code` and now `data.retry`. New `rpc_check_rate_limited` (`retry: true`). `rpc_history_differs` now also covers a wrong chain id. `rpc_reference_unreachable` (`retry: true`) now comes only for a Safe without an owner record. `rpc_check_unanswered` and `rpc_owners_differ` keep `retry: false`. Re-sending the same request with the same `confirm` and `signature` after a refusal is enough: a refused check does not use up the confirmation.
- A change to Orbit's settings file now reaches the Orbit app that is already running, however it was made: from a command in a terminal, from a second chat, or by editing the file by hand (#274). The running Orbit checks the file as often as it refreshes your balances and uses the new settings by itself. Before, it kept the old network connection until it was restarted, and nothing said so.
- If the saved file has a problem, the running Orbit keeps the settings it had and `health_check` says so, with what to fix. It does the same when a change only takes effect after a restart (the owner page, the simulation service, or where Orbit keeps its records). When the file can't be read, Orbit names the line and column of the problem but never repeats what is written there, so a key on a broken line is not shown.
- For agents: `health_check` has a new `config` field (`loaded_digest_matches_disk`, `last_auto_reload_unix`, `last_reload_result`) and a `blocking` entry with `what: "config"` and `status` `not_loaded` (with `error`) or `needs_restart` (with `sections`). `record_rpc_profile` run as a one-shot `orbit-mcp call` adds `running_orbit`, which says the running Orbit picks the change up within about the poll interval (longer while a setup step or a send is running) and that its `health_check` shows whether it did. A config that does not load is reported in `refresh_state`, `health_check` and the logs as a line and column plus a fixed sentence ("the config file isn't valid TOML", or the field path, for example "`mcp.poll_interval_s` doesn't have the form Orbit expects"); the parser's own message, which can quote the line, is never shown. Reloads now run one at a time, and a `--dev` start stays in dev mode across a reload. A running server logs one line per automatic reload with the changed section names. Calling `refresh_state` still applies a change at once.
- Expected after updating: an edit that changes the owner page, simulation service or record-storage settings while Orbit runs now shows a `config` entry under `health_check.blocking` until Orbit restarts. That is the intended notice, not a fault.

### Protection (loss check, watchdog)

- With a spending plan across several Safes, one idle Safe whose balances can't be read no longer pauses every increase on every Safe. A Safe that spent nothing in the last 24 hours counts as zero toward the daily limit. A Safe that did spend and can't be read still pauses increases, as before, and exits are never paused by it.
- For agents: `caps.daily_deployment.unevaluable` no longer names a governed Safe with no spend in the window, even when that Safe has no snapshot with `nav_decimals`.
- The watchdog now keeps running when the AI app reconnects, restarts or is closed. Before, a reconnect could stop it, and protection was off until it was started again.
- Closing the app no longer stops protection. To stop the watchdog, or change how it runs, use the watchdog controls from chat as before (`restart_watchdog`, `apply_watchdog_settings`). There is no new step or setting, and Orbit still runs only one watchdog per computer and settings folder.
- Unchanged: the watchdog doesn't start again by itself after the computer restarts. After a restart, start it again from chat (`prepare_watchdog`), as before.
- Expected after updating: after you quit the AI app, an `orbit-watchdog` process stays in the computer's process list. That is intended; it is the watchdog still protecting your Safe.
- After a later Orbit update, the watchdog keeps running the earlier version until you restart it from chat (`restart_watchdog`). `health_check` and `prepare_watchdog` now say so when the running watchdog is from an older Orbit, with that fix. It keeps protecting your Safe until then. This line is also in the guide's "Expected after an upgrade, not a bug" list: after updating, restart the watchdog so it runs the new version.
- The watchdog no longer receives other keys' passwords from Orbit's environment (for example the operator's or the curator's keystore passphrase). It gets only what its own guardian key needs.
- For agents: the watchdog's cycle record has a new `version` field. `health_check`'s watchdog heartbeat entry and `prepare_watchdog`'s "already running" answers carry `version_note` (and the health entry has `fix: "restart_watchdog"`) when the running watchdog is older.
- Starting the watchdog right after the AI app reconnected no longer fails. Before, for about a minute after a reconnect ended the old watchdog, `prepare_watchdog` refused and wrongly asked for a manual step. Now Orbit checks whether a watchdog is really running. If none is, a new one starts straight away.
- When a watchdog really is running, the refusal says so plainly: "A watchdog is already running on this computer, so Orbit didn't start a second one". It also says to check the Safe's protection status and, if protection stays off, to restart the watchdog, which works from chat (`restart_watchdog`).
- When a network connection asks the watchdog to slow down without saying for how long (Hyperliquid's public HyperEVM connection does this often), the watchdog no longer takes that as "this connection doesn't keep those blocks" (#263 follow-up). It reads again at the next check, and a slow-down answer never leads to skipped blocks. Before, it could stay stuck, or in rare cases report blocks the connection does keep as not read.
- A slow-down answer never makes a Safe look protected when the watchdog hasn't read its recent blocks. Right after a check that read every block, a few slow-down answers are tolerated, the same way as a connection running a little behind. After a fresh start, or when the watchdog is behind, the Safe shows as not confirmed yet, with the reason in plain words: the connection asked the watchdog to slow down, and it is catching up.
- With two or more connections set for a network, the watchdog now asks each one on its own which old blocks it keeps. It carries on past a stretch only when every connection clearly said it doesn't keep it, on the same number of checks in a row as before, and then only from the oldest block any of them keeps. A connection that has a gap (it keeps older blocks but not a stretch after them) is never skipped over.
- If one connection keeps the watchdog from carrying on, because it refuses even recent blocks or answers for a different network, `health_check` and `verify_setup` name it (for example "the second of this network's 2 connections") after those same checks. They give the fix: correct that connection with `record_rpc_profile`, or remove it if it isn't needed. Nothing is skipped until then. A connection that only failed once, timed out or asked to slow down is never named. For agents: the new watchdog problem kind is `skip_blocked`, and its `verify_setup` fix names `record_rpc_profile`.
- Expected after updating: on HyperEVM the watchdog still says historical-block verification is unavailable. Both public HyperEVM connections answer old-block reads with today's values, so the module's own on-chain loss check is relied on. That is expected, not a fault.

### Failure reasons

- An action is no longer refused with "the block it was read at is too old" because its double-check took a while (canary 0.1.4-rc.3). Before, the whole simulation had to finish within 12 blocks, about 24 seconds on Base, a limit Orbit had chosen itself. A slow or busy public connection, or a large exit such as a redemption or a loan repayment, went past it even when nothing disagreed. Now, when the network has moved on, Orbit reads the Safe's settings again at the newest block and goes ahead only if they are unchanged. The settings are the module's mode, permissions, accounting currency, loss limits and wait, token decimals, the wallets that control the Safe and the approvals it needs. If one changed, the action is refused as a disagreement, as before: "… changed while Orbit was checking this action". Balances and prices are still compared exactly at the block the simulation used. The same applies to Hyperliquid orders sent from your Safe, including a reduce-only close: the permissions root, the conversion token's decimals and its price route are read again at the newest block.
- The block Orbit checks is always the newest block of one of Orbit's own reference connections, never one your network connection picks. If your connection hasn't reached that block within its usual wait, the action is refused with "your network connection is behind the network; try again, or use another connection". For agents, that refusal has the rule `facts.connection_behind` and `data.code: "connection_behind"` with `retry: true`.
- A simulation runs at the newest block Orbit's reference connections showed while it was starting, or a later one. If the connection it runs on is a block or two behind, Orbit waits for it to catch up, within the usual wait for one connection. If it doesn't catch up, the action is refused with "the block was already old when the simulation started; try again", but only when another reference connection confirms that newer block. A newer block that no reference connection confirms is ignored, so one wrong answer can't hold up your actions. Nothing is remembered from one action to the next. Hyperliquid orders are anchored the same way. For agents, that refusal has the rule `facts.block_already_old` and `data.code: "block_already_old"` with `retry: true`.
- A setting is called "changed" only when Orbit's reference connection answered with a different value. If it gave no answer (busy, timed out, or failed), the refusal says Orbit "could not confirm" the setting, and trying again can help. For a Hyperliquid order whose price check finds a changed setting, the message says the setting "changed on the network while Orbit was checking it"; simulate the order again.
- Expected after updating: the "too old" refusal no longer appears. A refusal that names a setting which "changed while Orbit was checking this action" means that setting really changed on chain; simulate again.
- When Orbit pauses actions on a network because reading your Safe through your network connection failed, it now keeps that read's error, with every web address removed, so a report can say which read failed (canary 0.1.4-rc.3). The sentence you see is unchanged.
- For agents: a send refused while a network is paused now has `data.code: "network_paused"`, not `"config"`, because nothing in the owner's configuration is wrong. `retry` is `true` when the pause came from a reading that failed, since Orbit's next check may clear it, and `false` for a real disagreement. `next` says what to do in plain words, and `failed_read` names the failed read. `simulate_action` shows the same read in `policy.send_gate.failed_read`. `health_check.blocking` has an entry with `what: "network_check"`, `status: "blocking"`, the network in `chain`, the plain sentence in `consequence`, what to do in `remedy` and, for a failed reading, `failed_read`.
- Expected after updating: `health_check` now lists a paused network under `blocking` while the pause stands. That is the notice, not a new fault; it clears by itself when Orbit's next check agrees.
- When actions on a network are paused only because Orbit couldn't read your Safe through your network connection (a failed reading, not a disagreement), sending something now runs Orbit's check against its own reference connections again, at the newest block one of them shows (canary 0.1.4-rc.3). Your connection must have that same block. If it is still behind, nothing is sent and the pause stays: "your network connection is behind the network; try again, or use another connection". If the two agree there, the pause is lifted and the action goes ahead, whatever it is, including closing a Hyperliquid position. If the check fails again, the pause stays and Orbit tries again on its next reading. A pause because your connection disagreed with Orbit's references is never lifted this way.
- The lift is written to Orbit's audit trail (`network_pause_cleared`), with the failed read named and no web addresses, and the network's notice disappears from `health_check`.
- For agents: `simulate_action` reports such an action as ready when the fresh check agrees; the send then lifts the pause. A refusal while the check still fails has `data.code: "network_paused"` with `retry: true`.
- Orbit's check of your network connection now counts as agreeing only when every comparison actually ran. If Orbit's reference connection was busy or timed out for any of them, the check proves nothing: no pause is lifted, and the check isn't recorded as a recent agreement. This applies to the regular check Orbit runs on each reading too, so on a busy public connection a send may run the check again before it goes out.
- Expected after updating: an agent may see a `network_paused` refusal with `retry: true` turn into one with `retry: false`. That happens when the fresh check finds that your connection really disagrees, or answers with an error. The pause is then a disagreement and no longer lifts by itself on a send.

## 0.1.4-rc.3 (2026-11-05)

### Setup and network connections

- Token Transfers on HyperEVM now recognises USDC by name, so the recipient setup shows USDC instead of asking for a raw token address (#135). Other HyperEVM tokens are not listed yet.

### Setup guidance

- get_reviewed_batch_status and the owner-change status now say `nonce_state` in one word: "pending" (can still run), "consumed_by_this_batch" (it ran), "consumed_by_another_transaction" (needs a person), "ahead" (earlier Safe transactions run first) or "unknown". `nonce_matches` stays for this release and is no longer false for a batch that ran (#183).
- get_module_state now lists your agent's key as an operator for a Safe set up without a named operator address, instead of an empty list. It is checked on chain, so a key that is not an operator is still not listed (#224).
- On a fresh install, before any Safe exists, `list_packages` now says plainly that the package list opens once your Safe is set up, because setup gets the access key along the way. It no longer asks you to buy an access key first (#229).
- `record_quick_setup_inputs` now shows everything it stored, including the setup plan, how the setup reaches you (`proposal_transport`) and the wait between actions. If the wait isn't chosen yet, it asks that question before setup runs, so setup no longer stops on it later (#229).
- When your agent creates its keys, its next step now agrees that you can save the recovery backup later; it no longer says setup must wait for it (#229).

### Package trust

- Adding the Hyperliquid perps package to a Safe whose spending plan doesn't allow debt no longer asks you to allow debt first (#116). Orbit now reads each position of a package from the source the package itself names, so it can tell that the package's positions carry no debt. A package Orbit can't read that way is still refused, as before.

### Gas

- Setup no longer says your agent's gas is missing while it can still pay for its next action. Under the usual reserve it advises a small top-up instead, as it already did for the guardian (#156).
- For agents: `verify_setup`'s `operator_funded` is `missing` only when the operator can't pay for one action (1,200,000 gas at the current price). Under its usual reserve of three actions it is `ok`, and its detail carries `ADVISORY:` with the top-up sentence. `health_check`'s gas `operator.sufficient` and `get_onboarding_status` give the same answer, and `operator.reserve_advisory` now carries the operator's sentence. How much a funding plan or gas route sends is unchanged: they still fund the operator up to the full reserve.
- When the network fee rose above the reviewed budget between preparing and sending a gas top-up, `send_prepared_gas` said the agent's gas no longer covered it (#127). It now says the fee rose, that nothing was sent and that no more gas is needed: prepare the plan again. When the agent's gas really is short, the answer says how much more it needs. Agents no longer ask you for gas that isn't needed.

### Perps and stop-loss

- When you ask your agent to change leverage or margin on a Hyperliquid market, it can now name the market the way you do ("ETH"), as it already does for orders and stop-losses. It no longer has to look up or guess a number for the market, so the card it shows you is for the market you meant.
- For agents: `present_hyperliquid_account_action` and `apply_hyperliquid_account_change` take `action.asset` as the coin symbol ("ETH", any letter case, "-PERP" optional; also accepted as `market`) or, as before, the asset index (a number or a digit string). A name Hyperliquid doesn't list, or that matches two coins only by letter case, is refused. The card, the signature and the confirmation id carry the resolved index, unchanged. `leverage` is documented as a whole multiplier.
- A take-profit is always a limit at its own price. Only the stop-loss sells at market once triggered, and only when the Hyperliquid package sets its worst-price allowance (#177). Orbit adds no allowance of its own: until the package sets one, the stop-loss stays a limit at your trigger price, and the preview says it may not fill in a fast move.
- Prices in stop-loss and take-profit messages now group thousands, like every other Orbit sentence: "$79,450.00", not "$79450.00".
- A stop-loss can now sell at market once triggered, within an allowance in basis points of its trigger price (100 = 1%) (#177). The allowance comes from, in order: the agent's value for that one order (`protect_position` with `stop_market_slippage_bps`), your own setting for the Safe, then the Hyperliquid package's suggested allowance. With none of them set, the stop-loss stays a limit at your trigger price, as before. Orbit picks no allowance of its own.
- You can set or clear your allowance from chat (`set_stop_loss_slippage`, on your word, recorded in the audit trail). `get_stop_loss_slippage` says in one line how a stop-loss exits now and where its allowance comes from. Each stop-loss preview names its allowance and its source ("this order", "your setting" or "the package's suggestion"). Orders already resting don't change.
- A perp market list saved while adding HyperEVM, before the network's first setup batch, stays valid after that batch (#185). The setup batch holds no perps permissions, so the list you reviewed is unchanged and `compose_root` takes the same `perp_market_revision`; there is no second save and no second review. If the network's permissions already hold perps positions, or the list was saved against another set of permissions, the list is still saved and reviewed again.

### Previews and inputs

- A swap quote now says how much you'd receive in the token you're buying, with its name, so your agent can't misread the amount by a factor of a trillion.
- For agents: `get_swap_quote` gains `output` beside `input`: `token`, `symbol`, `decimals`, `expected_out_raw`, `min_out_raw`, `expected_out_human` and `min_out_human` (null when the decimals couldn't be read). `expected_out` and `min_out` keep their meaning: the output token's base units, now stated in the description. A token's `symbol` (input and output) is shown as the chain reports it, and is null unless it is at most 16 characters of ASCII letters and digits, `.`, `-`, `_` or `₮`, with at least one letter (so "USDC.e" and "USD₮0" stay). A token reporting more than 77 decimals (no U256 amount can be scaled by more) shows `decimals` null with every token-units figure (`amount_human`, `*_human`), on the input and the output; an `amount` in token units for it is refused in words (give `amount_raw`), and the raw amounts always stand. Tokens with 77 decimals or fewer read as before.
- When a swap's price quote runs out between the preview and the send, Orbit fetches a fresh one once, as before. Your agent is now told plainly, so it tells you when the least you'll receive changed instead of saying the swap ran as quoted.
- For agents: an `execute_action` result whose swap was re-quoted carries `requoted: true` and `min_out_changed` (true, false, or null when a floor is unknown), beside the unchanged `notes.requote`. This covers the re-quote at execute only (`notes.requote.previous`/`fresh`: the stored quote's and the new quote's floors); the owner-approval re-quote is not flagged yet.
- Your agent no longer has to guess the network number some Hyperliquid, watchdog and checkout tools ask for. The list of your Safes now shows it, and those tools say where to find it, so a first try isn't wasted on a refusal.
- For agents: `list_safes` entries gain `chain_id` (EIP-155, null for a network Orbit has no id for). Every required `expected_chain_id` (protect_position and the other protective-order tools, the Hyperliquid account and signer tools, the watchdog settings, gas route, Core HYPE, bridge refresh, finalize and checkout scope arguments) now documents itself, and the optional check's description points to `list_safes` `chain_id` too.
- Two places that need a token's address rather than its name, refreshing balances after a swap and reading a price, now say so up front, and their refusal says what to pass instead of only "invalid address".
- For agents: `get_portfolio` `tokens` and `get_oracle_price` `base`/`quote` are documented as 0x addresses only (after a swap, pass the quote's `input.token` and `output.token`). A symbol there is still refused, with the same leading words "invalid address `X`: …", now followed by what the field takes and `data` `{code: "address_required", field}`.
- Collecting rewards (a harvest) now tells your agent where each value comes from, so it no longer invents a swap step it has no way to fill in. It harvests first and swaps the rewards afterwards.
- For agents: the `kind: "harvest"` call documents `action` (a harvest entry's `qualified_name` from list_actions), `params` (that action's runtime params, base units) and `swap_orders` (usually left out: no Orbit tool builds one and a get_swap_quote `quote_id` is not accepted; swap afterwards with `kind: "swap"`). A swap order's fields say where `swapper_id` comes from (the Safe's swappers mapping), that `input_token`/`output_token` are 0x addresses, which token each amount is counted in, and that `data` is the router call. Nothing about how a harvest runs changed.
- From the shell, an amount or price that looks like a whole number now reaches the tool as you typed it (#176). `orbit-mcp prepare_perp_order --size_usd 11` and `protect_position --stop_loss_price 79450` used to be refused ("got integer `11` where it takes a string"). Orbit now follows each tool's own description of its inputs, so every text input keeps its text and number inputs stay numbers.
- A Morpho position whose market name ends in a percentage, such as "Morpho USDC/cbETH 77%", is now shown by that name instead of "a package action (unverified name)" (#225). Only a closing percentage is accepted; other names with numbers or symbols are still held back.

### Protection (loss check, watchdog)

- #182: when the watchdog doesn't confirm a Safe, `verify_setup` now says why, from the watchdog's own result for that Safe: it hasn't run, it stopped, it isn't watching this Safe yet, its last check is old, the guardian can't pay for one pause (with the balance and the cost of a pause), the network couldn't be read, it is still catching up, a deposit or withdrawal is waiting to be checked, or a pause is under way. Each reason has its own fix. `prepare_watchdog` is now suggested only when the watchdog is stopped, missing or not watching the Safe; a guardian short of gas points to adding gas (`get_protection_plan`, then `enable_guardian_protection`).
- `health_check`'s watchdog `last_error` lists every Safe's problem, not only the last one found.
- `get_protection_plan` and `enable_guardian_protection`: `completion_confirmed` is now read live (the last enable was confirmed AND the watchdog confirms the Safe now), and a new `watchdog_now` gives the same reason and fix as `verify_setup`. The confirmation message says what it proves: one watchdog check, at a stated time. `lastEnable` keeps the last enable outcome; a plain read no longer turns it into `none`, and a new plan that was never run no longer reads as `refused`.
- The circuit breaker in the policy state now shows its losses as plain amounts in your accounting currency ("12.50") instead of long raw integers. The cumulative-loss reason no longer quotes raw numbers (#223).
- #263: the watchdog no longer stays stuck for good when its saved place is older than the logs a network connection keeps (seen on HyperEVM public connections). It tells this apart from a failing connection, and first tries the other connections set for that network. If none keeps those logs, it says so in plain words in `verify_setup` and `health_check`, naming the oldest block the connection serves. After the same few checks it already allows a connection that lags, it carries on from that block by itself and records the blocks it could not read, with their times, in its result for that Safe. It sends a `blocks_skipped` alert to the owner's webhook when one is set.
- Nothing is hidden and protection doesn't loosen: every block after the skipped stretch is read and acted on, and the Safe stays "not confirmed" until the loss window no longer reaches back into that stretch. `verify_setup` gives the time protection is confirmed again; it then clears by itself, with no owner step. The skipped stretch stays on record and `verify_setup` keeps mentioning it.
- To avoid a skip, add a connection that keeps older logs for the network (`record_rpc_profile`).

### Failure reasons

- A few refusals your agent can act on no longer look like an internal Orbit fault, so it no longer retries them blindly: a review that lapsed, a Safe whose permissions changed on chain since Orbit loaded them, and a package that isn't in the catalog or doesn't cover the Safe's network. The words are the same.
- For agents: these are now invalid params (-32602) with `data.code` `review_expired`, `library_out_of_date` (with `loaded_root`, `onchain_root` and `next`), `package_not_found` or `package_chain_mismatch`, each with `retry: false`. Failures on Orbit's side stay -32603 and now carry a code: a send whose outcome is unknown (the transaction may already be on chain) carries `broadcast_unknown` with `retry: false` and the same `next` as an `unknown_broadcast` result (never resend under a new idempotency_key); any other chain RPC error carries `rpc_error`, with no `retry` claim because some are permanent; an unreachable or busy catalog carries `catalog_unavailable` or `catalog_busy` with `retry: true` (`catalog_unpinned` and `catalog_unverified` gain `retry: false`). Messages are unchanged (the next steps are in `data` only).
- When your agent reuses a request key for a different action, or asks for a practice run while Orbit isn't in developer mode, the refusal no longer looks like a problem with Orbit's setup, so it no longer sends the agent off to check your configuration. The words are the same.
- For agents: these refusals now carry `data.code` `idempotency_key_reused` or `practice_run_unavailable` (and `reviewed_target_required` for a subscription or protection review key sent with `target: fork`), each with `retry: false`, instead of `config`. They are still invalid params (-32602) and the messages are unchanged. `code: config` remains for real configuration faults.
- When a move of USDC on Hyperliquid is refused, the reason now comes with the step that fits it. Your agent waits and tries again only when Hyperliquid couldn't be read; for anything else it changes the request instead of retrying. A refusal because open positions hold margin now also says how much was asked for.
- For agents: `core_transfer_refused` now has a `next` per `reason_code` and `retry` (true only for `core_balance_unverified` and `core_valuation_unverified`; false for `spot_balance_insufficient`, `perp_withdrawable_insufficient`, `core_transfer_ambiguous` and `core_transfer_unverified`). The `perp_withdrawable_insufficient` message adds "less than the N USDC requested" after the releasable amount; its other words are unchanged.

### Agent tools

- #184: `get_market_context` in a process that runs no feed poller (a one-shot `orbit-mcp get_market_context`, or an Orbit that only watches) now fetches the curator feed once before answering, with the same signature checks a write uses, instead of saying there is no market data. It fetches at most once per the feed's own interval. A new `refresh` option fetches now (`true`) or answers only from what is held (`false`). Each feed block says `fetched_by_this_call`.

### Setup

- Right after a network's setup batch, `verify_setup` no longer reports the Safe as not ready because of price routes for packages you installed but that aren't in your Safe's permissions yet. Those routes are now listed as pending, with the package that needs them, and they don't count against ready until your next permissions update adds the package and sets them. Routes your current permissions use still count as before (#186).
- When Orbit's setup check (`verify_setup`) finds price routes that aren't set the way a package declares, the health check, the onboarding status and swap quotes for those tokens now say so too, in the same words, instead of reading all clear. They carry the last check's finding for as long as it is current; they don't run a new check. A swap quote still runs as before, because the route exists and the module decides (#220).
- `get_onboarding_status` no longer shows a finished Safe as mid-setup. Its `current` step used to come from any network's quick-setup progress, so a Safe whose setup was done could read `proposer_set` from another network's setup. It now reads only the network the status is about, and once the Safe's setup batch has run, the Safe's own stages decide it (#240).
- Every stage in `get_onboarding_status` now has a stable `id` (the same value as its `stage`), so your agent and the owner page can tell which stage is which without reading the words. Once your setup batch has run, `current_stage_id` is never empty: it names the stage to work on, or the first stage that isn't done yet (for example the price feed while a paid plan has lapsed), or `done` when every setup stage is done. It used to be null in both of those cases (#269).
- Expected after updating: a finished Safe that showed `current_stage_id: null` now shows `done`.

### Updates

- #216: after an update, when an app opened before it still runs the older Orbit and that one keeps acting, `health_check` now says so under `blocking`. It names both versions (`acting_version`, `this_version`) and the fix: close or restart that app, and the new Orbit takes over by itself within the minute. When this Orbit is the older one, it says to restart this app. It no longer says "nothing to fix" in that case. Two apps on the same version stay as before: one acts, the other watches, and nothing needs fixing.
- The "Expected after an upgrade, not a bug" list (`self_update` and the orbit-upgrade guide) says the same, and adds one line for #210: in the first minutes after an update, `health_check` can show a stale heartbeat or feeds marked fresh with an older last poll while the new Orbit starts its background work. It settles by itself.

## 0.1.4-rc.2 (2026-11-05)

### Agent answers

- When a position action fails, the words now say how the amount was read, for example "Orbit read amount to deposit as 20 in the token's smallest units, which is 0.00002 USDC (less than $0.01)", with the token's decimals, so a base-units mistake is visible (#271). The amount fields of manage_position and harvest now say they are in base units: with 6 decimals, 20 USDC is "20000000". Nothing is rejected as too small; Orbit only restates what it read. Only an unambiguous amount (one token, one number input) is restated.

- execute_action now says what each result status means: success, reverted, pending, unknown_broadcast (Orbit couldn't establish the outcome; it may still land) and dropped (the chain was asked and doesn't have it). A pending or unknown_broadcast result says next: don't send it again under a new idempotency_key; retry with the same key, or check list_incomplete_operations. Reusing the same key is safe; a new key is a new send.
- get_position_value answers in one unit whether it reads the saved reading or the chain: the figure in the accounting currency, with `currency` and `decimals`. A live read also gives the module's raw integer as `value_raw`; before, a live read returned only that raw integer as `value`.

### Owner page

- Rules and Billing open again on the owner page.
- Home no longer says some holdings couldn't be priced when every holding is priced. The network chart's own notes stay on the chart.
- The Portfolio total and each card count every holding, so they match Home. Small balances under $0.50 show together as one line.
- A loan without a token amount shows a dash instead of "Unavailable".
- Home opens faster: it shows your last saved balances with their age and doesn't wait for the networks. The Portfolio page still reads fresh.
- The technical log no longer repeats an action as "Position updated", shows "Transaction details" only when there is something in them, uses one time format, and says approvals plainly ("Allow payment for your Pro plan").
- A position change Orbit didn't make is always shown, in the technical log and the timeline, marked "Check".

### Plans

- The plan screen shows the plan you pay for. An install set up with an earlier release no longer reads Free while paying for a plan, and it asks for a style only when a change needs one (#267).

### Packages

- A package whose only notes are about optional fields is no longer marked unhealthy; those notes are listed on their own (#268).

### Upgrades

- After an upgrade, Orbit tells your agent what looks like a problem but isn't: the app still showing the old tools, an older Orbit still running, the optional history compaction, a wait setting missing from an older setup, a quote short of the Safe's idle balance, and no total-loss limit by your choice. Your agent names which one in one line instead of reporting it as a bug.

### Releases

- Publishing a release waits up to two hours for the checks, and counts checks that already passed on the same version.

## 0.1.4-rc.1 (2026-11-04)

### Failure reasons

- #219: a failed attempt that can no longer run (a missing step, a refusal by your limits, a failed simulation, an expired review, an unreachable connection, a send that never went out or reverted) no longer stays in the incomplete list forever. It settles a week after it failed, or at once when you clear it from Activity's "details". Settled rows keep their reason and time, and the status they had is kept in the row's attempt history. `list_incomplete_operations` and the health check stop counting them; `list_operations` still shows them with status `settled`. (#219)

### Owner page

- Needs you is one list on Home: action reviews your agent is waiting on, new limits to sign, and a loss limit that paused new positions. Reviews read as plain sentences ("Swap 300 USDC for NVDAc", "Above your review line of $250 per action", "Goes ahead at 14:30 unless you reject it"), and you approve or reject them right there. What Orbit recorded is behind "details". (0.1.4 portal)
- Activity is a timeline in plain words, grouped by day: done, waiting for you, stopped by your limits (with the limit named), payments, and the rest. Filters: All, Needs you, Done, Stopped, Payments. Repeats on the same day show as one line ("· 12 times"). Each line has "details" with what Orbit recorded and a link to the transaction. The full technical log is still one click away at the bottom. (0.1.4 portal)
- Home opens from one summary read that uses your last saved balances instead of reading every network again; the Portfolio page still reads fresh. (0.1.4 portal)
- The Agent page shows what your agent is working on (reviews waiting for you), where its rules live, and its recent decisions. (0.1.4 portal)
- The menu marks the page you are on with a red bar, and red is used only for Pause, links, and things that stopped or need you. (0.1.4 portal)
- Pause now does both (owner decision). Pause agent stops your agent at once in Orbit, as before. The dialog then offers "Also pause on-chain" for emergencies, one network at a time. Where Orbit's protection key is set up, registered and has gas, it sends the pause itself and you sign nothing. Otherwise Orbit prepares the pause for your Safe app, and it waits under Needs you with the file to import. Only you can lift an on-chain pause: the Agent page shows which networks are paused and prepares the lift for your Safe app. (0.1.4 portal)
- Portfolio shows your money by what it does: a ring over Spot, DeFi and Perps (the same kinds as before), a card for each kind with its holdings, and network chips to look at one network. A kind you don't hold is left out rather than shown as $0. With one kind there is no ring; with nothing invested yet you see your cash and that your agent starts putting it to work. Losses show in red. The detailed charts and positions table are under "Show the full breakdown". (0.1.4 portal)
- Needs you also lists a plan renewal that needs you, protection that needs gas or isn't running, a Safe whose record of past activity is behind, and wallets to confirm. Each opens the page that fixes it. (0.1.4 portal)
- The Agent page and Home show actions in the last day against your daily limit, when one signed limit covers your Safes. (0.1.4 portal)
- Rules and Billing open on their own overview pages. Rules shows your style, plan, when your agent asks you first and the wait between trades on one line, then what it may do, what it may use, perp markets, token transfers and any changes waiting for your signature. Billing shows your plan, the date it is paid until, the next payment, automatic renewal and renewal notices. Every detail screen and every saved link still works. (0.1.4 portal)
- The owner page has a new frame: a full-height menu on the left with Home, Agent, Portfolio, Activity, Rules, Billing and Settings. On a computer it folds to icons; on a phone it opens as a drawer from the menu button. The bottom of the menu shows whether your agent is running, a small Pause, and your plan. (0.1.4 portal)
- Home is the new first page: your portfolio total, whether your agent is running, protection and plan, a Pause button, what needs you, your largest holdings and the latest activity. Each section has "See all", which opens the page it summarises. (0.1.4 portal)
- Agent shows whether your agent is running, Pause or Resume, and its recent decisions. Pausing asks first; while paused your agent won't open or add to positions, closing a position still works, and your limits stay as they are. It is the same pause the agent's own `set_execution_paused` sets. (0.1.4 portal)
- Rules (what the agent may do, and changes waiting for your signature), Billing (your plan) and Settings (connections, protection, wallets, recovery) hold the pages that used to sit under Settings. Saved links still open the same page. (0.1.4 portal)
- T6.4: when a Safe still has one of the packages the new plan layers replace (dollar, ETH and BTC yield, borrowing, tokenized stocks, Hyperliquid perps), Needs you shows "Your plan has a new layout" with the date, and "See the new layout" opens that Safe's packages. Past the date it says the old packages allow withdrawals only. It goes away once none is installed. (0.1.4 tiers)

### Configuration
- T6.5: one setting, `[packages] layer_retirement_date` (an RFC 3339 date such as `2027-01-31`), sets that date. Unset means the release's own date; this build ships none, so no notice shows unless it is set. (0.1.4 tiers)
- T6.3: the Rules page has a "Your plan" section. It shows your plan and style, and offers the next plan ("Move to Pro adds Orbit Pro, in one approval.").
  - Choosing it checks your plan covers the new part. If it doesn't, you go to Billing to change the plan first.
  - It then adds the next plan's parts for your style as one permissions change under Pending changes, which you review and sign once.
  - When old packages are still installed, it offers "Move to the new layout" the same way, and "Your plan has a new layout" under Needs you opens this section.
  - Moving to a smaller plan isn't available yet, and the page says so. (0.1.4 tiers)
- #171: a Safe whose setup finished with no package permissions can now get its first permissions from the owner page, the same way the agent adds them: pick packages, review them under Pending changes, and approve once. A Safe whose setup hasn't finished on chain still says to finish setup first.
- #122: the owner page runs every setup step itself (installing the chosen packages, drafting the limits, preparing the setup batch), so setup never waits for an agent chat to be connected.

### Actions

- #250: a fresh session no longer has to wait about 90 seconds before it can act. When no recent check of the network connection against Orbit's reference connections is on record, `simulate_action` and `execute_action` run that check right away for the Safe (the same bounded check the background reading runs). A recent agreeing check saved by another Orbit process still counts. The protection is unchanged: nothing is sent on a connection that hasn't agreed recently, and a disagreement pauses the network as before.
- `simulate_action` now reports the gate: when the check can't be confirmed, `ready_to_execute` is false and `policy.send_gate` says why and how soon Orbit checks again, so "Ready" is never followed by this refusal. The refusal from `execute_action` says the same and is recorded in the audit log.
- The check run on demand has one overall deadline, the same 10 seconds each reference read already has; past it, nothing is sent and the refusal says when Orbit checks again. A saved agreement counts only for the same network connection and module and never with a time ahead of the clock, and a disagreement withdraws every agreement on its network.

### Funding

- #233 (first part): on Base, the single gas figure now covers the whole setup of every other configured network: Safe creation, protection, package access and reserves there, sent later through Relay. Before, it covered only each network's minimum agent and guardian gas. It uses the curator's signed Relay route even before anything is installed, so a fresh onboarding sees one figure. If any network's setup can't be priced, the row says so instead of showing a figure that is too low.
- #233 (gap 2): before a Safe exists on a network, `get_onboarding_status` gives its address (`predicted_safe`), computed exactly as the setup's own deploy step computes it, with whether a contract is there yet. The block says plainly that until setup hands the Safe to your wallets, the agent's key is its only owner, so dollars go in after that step.

### Host

- #253: `orbit-mcp doctor` now starts the installed binary the way an MCP host does and checks that it lists its tools. When it does and the host still says Orbit failed to load after a binary swap or restart, the doctor says the host's entry is stale and to remove and re-add it; Orbit's config and state are untouched. When it doesn't, the doctor says what failed and how to roll back. Orbit still announces a changed tool list to the host at every start (#236). The check starts Orbit in a list-only mode: it answers the tool list and nothing else, takes no lock, starts no background work and no owner page, and leaves by itself when the check ends.

### Hyperliquid

- #9: the reviewed Hyperliquid integrations fix (`d5da29b`) is accepted. Its USDC withdraw from your Hyperliquid trading account back to your Safe sends the amount in HyperCore's own 8-decimal USDC units, so a withdraw moves the amount asked for, not 1/100 of it. Packages built on the earlier reviewed sources keep working. Existing Safes get the fix after a permissions update with the updated package.

### Inputs

- #110 residual: a token can be named by its symbol when an installed package prices it on that network, or when the Safe holds it and Orbit's reading records it as one of the Safe's registered tokens. One of the Safe's permissions naming it still counts too. So the tokenized stocks SPCXc, NVDAc and GOOGLc are accepted by symbol in swap quotes, as input and as output.
- A token that arrived in the Safe on its own (anyone can send one) is never matched by name. It can't take over a real token's name or make that name ambiguous, and it can be used by its address only, which the refusal says. A held token whose name can't be read is left out instead of blocking every lookup. A symbol that matches more than one token, or a lookalike, is still refused.

### Owner steps from chat

- Your agent can now install a chosen Orbit version that is newer than the one you run, a later test release included, straight from chat. It goes through the same checks and the same swap as updating to the newest release, and the newest-release message now says to ask for a later test release by name. (#261)
- Going back to an earlier Orbit version, or installing the same one again, now also works from chat. Your agent gives you a signing link; one wallet that controls every Safe set up here signs it, and you paste the signature back. If no single wallet controls them all, go back in a terminal on this computer or on the owner page. A reply in chat alone is not enough, and your agent's own wallet never counts. (#261)
- Clearing the loss breaker ("Lift the hold") now also works from chat with a signing link. The signature covers exactly the stop and the holds you were shown; if anything changed since, nothing is cleared and you are asked again. (#261)
- Any change to the network connections of a Safe that is set up now needs your signature, including adding a fallback. The message you sign lists the new connections in order (main first, then fallbacks), each by its provider's address with any key hidden. (#261)
- A watchdog change that protects less (a higher or removed loss limit, slower checks, more losing actions before it stops) now needs your signature from chat; tightening does not. (#261)
- From chat, with a signing link: confirm the wallets that control your Safe after you changed them, end the global limits, set aside agent wallets that were never used, and approve one action above your limits. You can also decline a proposed set of limits, and remove a saved Safe API key. (#261)
- Your recovery backup is still saved only from a terminal on this computer or from the owner page, never through chat, because it holds your agent's keys. (#261)
- Messages that sent you only to the owner page (signing limits again, changing a network connection, approving a permissions update, lifting a hold, the watchdog's loss limit, confirming your Safe's wallets) now say you can also do it through your agent. (#261)

### Owner steps from chat (final review)

- From chat, a Safe can be renamed (`set_safe_name`). A failed attempt can be cleared from Activity (`clear_failed_operation`) with your signature through a sign link; a cleared attempt stays in Activity as cleared by you.
- Approving an action above your limits from chat now shows every part of it in the message you sign: protocol, action, amounts in token units (or marked raw), where it goes, and how far over the limit it is. When Orbit can't show all of an action, it doesn't offer a signature; approve it on the owner page instead.
- No wallet Orbit keeps on this computer, nor one set up as your agent's or guardian's, ever counts as an owner's signature.
- A signature request for one Safe no longer cancels the request for another.
- The spending plan's chat sentence says to sign the link; a reply in chat doesn't approve it.
- A change to the network connections of a Safe that is set up shows only each provider's host.

### Reliability
- A cleared or week-old refused payment approval no longer blocks a new quote. An attempt that may have been sent can still be settled by a person, and only then.
- A plan move that stops partway keeps all its parts in the next permissions update, and offers a fresh link.
- A Safe that is no longer set up never keeps its network paused.
- Thinning old readings is one quick pass that never holds up a send. A practice run still recognises its starting reading after old readings are thinned.
- `orbit-mcp self-update` never reinstalls the version already installed over the rollback copy. When a newer Orbit is already installed, the answer says to restart the session.
- `repair-database` creates its rebuild file private and new. The pause, on-chain pause and Clear buttons check the page's own origin.
- Two updates started at the same moment on newer Linux systems could both run; now only one does.
- When only the history is damaged, Orbit now always names the one repair command.

### Package access and billing

- Whether a package needs a paid plan now comes only from the package's own signed tier (`min_tier`). Orbit no longer keeps its own list of paid package names, so a package the curator makes free installs with no plan check, and a new package that needs Pro asks for Pro whatever its name. A package whose tier can't be read is still checked before install. (0.1.4 tiers)
- `list_packages` with `tier`: `free`, `basic` or `pro` now lists the packages that plan can use (by each package's `min_tier`), and `paid` lists the packages that need a paid plan. It used to compare the older free/paid label only. (0.1.4 tiers)
- #136: a plan's price quote now stays valid for 24 hours (was 15 minutes), so a confirmation you relay later still lands. Paying still checks the quote against the current signed terms, so a longer window never pays an old price. `present_subscription_quote`'s `quote_window.valid_for_s` reflects the longer window.
- Every send of a plan payment approval now checks the confirmed quote against the signed catalog's current terms first, on both the agent's path and the owner page's. If the terms changed it is refused with the usual "This price quote has changed…" sentence; if the catalog can't be read or verified, it is refused with "The plan's terms couldn't be checked just now. Nothing was paid." Nothing is sent in either case.
- #239: opening Billing no longer saves a price quote. The page shows the plan's signed price from a read that stages nothing. A quote is saved only when you press Continue, and if the terms changed since you looked, the page shows the new terms before anything is confirmed. A review you or your agent already started is still picked up as before.

### Packages

- T6.6: the Hyperliquid perps template is accepted under the Pro perps layer id `dialectic/orbit-pro-perps` as well as `dialectic/hyperliquid-perps`. The id list is one allow-list (`PERP_TEMPLATE_PACKAGES`) read by every perps site; every template check (curator pin, reviewed source, template shape, market review, signer scope) still runs, and any other id is refused. The compose hint names the installed id. Two perps template packages installed on one Safe are refused rather than guessed between. (0.1.4 tiers)

### Permissions

- #262: a Safe with Hyperliquid perps can complete a permissions update again (for example a wait-time change), from chat or under Pending changes on the owner page.
  - A staged permissions change now carries the market list's revision and the module wait choice, and checkout composes with them.
  - An update that leaves the market list as it is keeps the active markets with no re-save. The batch neither changes them nor asks for them again.
  - `save_perp_markets` returns the `revision` at the top level.
  - Pending changes never asks for a market revision, since it takes none. If the saved list moved on, it says to compose the update again.
  - Changes staged before this version still load.

### Plans

- #261, T6.3: moving to the next plan's parts, or to the new layout, now also works from chat.
  - `get_plan_layout` shows the plan, its style and what a move adds. `present_plan_move_for_signing` shows the move as a message signed by a wallet that controls the Safe, delivered as a sign link in chat.
  - `submit_plan_move_signature` checks the signer against the Safe's owner wallets on chain, once and within its validity, and re-checks that the move still adds exactly what was signed. Only then does it add the parts as one permissions change in checkout, which the owner signs once, the same as from the Rules page.
  - The link alone changes nothing. A plan that doesn't cover a part stops before anything is staged. Moving to a smaller plan isn't available yet.

### Policy

- #249: when a position's market data is stale because the curator refused its feed (HTTP 402, for example a lapsed plan), the refusal now says so: it names the package and the 402, and points to `get_billing_status`. It no longer advises waiting for a feed poll that can't succeed. Exits, repays and closes still run, as before. (0.1.3-rc.6 regression)

### Portfolio

- #256: in a whole-portfolio read (`get_portfolio` with `safe: "*"`), each Safe now has its own time budget, the same per-Safe bound the background reading uses. If one network is slow (HyperEVM, for example), the other Safes are still reported. The slow one is named in the `summary` ("… didn't answer in time, so the totals leave it out"), listed in `global.stalled_safes`, and the answer is marked `partial`. This covers its HyperCore account read and its accounting-currency check. An explicit fresh read keeps its own longer catch-up budget (#160).

### Protection

- #117: protection now comes before the agent's first swap. On a live network, the first action waits until the Safe's emergency stop is on: a guardian with gas for a pause, and the watchdog watching this Safe. Once protection has been on, a watchdog that lags or restarts later doesn't hold the agent; the watchdog's own alerts cover that. A Safe whose agent already acted on chain before this release is not held: an executed swap or position action recorded for that exact network, Safe and module counts. Funding the guardian, protection's own steps, plan payments and exits are never held. `get_first_action` says the same thing, and names turning on protection as the step before the first swap.
- #254: when the watchdog ran on this computer and isn't running now, for example after a restart or a restore, Orbit says so wherever it is read. `health_check` lists it under `blocking`, with how to start it again (`prepare_watchdog` for each Safe). The protection status on the owner page and in `get_onboarding_status` says "Protection stopped … It doesn't start again by itself. Start it again here." `get_portfolio` carries a `protection_note`. Before, only `verify_setup` said so. The watchdog still doesn't restart by itself.

### Records

- #260: `orbit-mcp doctor`, and the first start of each new Orbit build, run SQLite's own integrity check on Orbit's position database. When it is damaged, `doctor` and `health_check` (under `blocking`) name the damaged table and say what to do. Nothing is changed or deleted automatically.
- New command `orbit-mcp repair-database`: when only the saved portfolio history is damaged, it rebuilds the file without the past readings, checks the result, and keeps the damaged file as a backup. Every other record is copied exactly. It refuses while Orbit is running, and changes nothing when the damage is anywhere else. See "Repair a damaged position database" in the operations guide.
- Orbit now keeps every portfolio reading for 30 days, and one reading a day (the last of each UTC day) before that. Thinning runs once a day, in small steps that never hold up a send. `0` days keeps only one reading a day, even for today. The 30 days are a product default the owner chose, not a number from any protocol. Change it with `[mcp] snapshot_retention_days` in config.toml, or from chat with the new `set_history_retention` tool; `"off"` (or `keep_everything: true` in chat) keeps every reading as before.
- `get_history` now says where kept history starts (`history_starts_unix`, `history_starts_at`, `history_note`) and before when readings are kept one a day only (`one_reading_a_day_before_unix`). Its `events` view reaches back to the start of a thinned day, so no event is left out.
- `orbit-mcp repair-database --compact` gives back the unused space thinning leaves in the file: the same rebuild with every record and reading kept, the same checks, and the old file kept as a backup. `orbit-mcp doctor` always shows the file's size and its unused space; `health_check` (`position_database`) mentions it only when the unused space is larger than the space in use. Orbit never compacts by itself at startup.

### Setup

- A Safe set up with an earlier release is recognised again. Earlier releases created the Safe owned by the agent's key and then handed it to your wallets, so it sits at a different address from the one 0.1.4 predicts. Setup status now finds it by that earlier rule and reports the setup as done, instead of "nothing is deployed at that address".
- T6.1: setup can record the owner's style (Saving, Investing or Trading) with `record_quick_setup_inputs` (`style`, passed only when the owner chose one). It is kept apart from the setup record so it can change later, and the Rules page shows it. With the plan, it decides which layer packages setup expects: `select_setup_packages` answers with `layers` (the expected packages on that network, the ones not selected, and a plain note such as "Trading tools come with the Pro plan"). What a Safe may use is still decided by each package's own signed tier. (0.1.4 tiers)
- T6.2: when a layer package is composed whole, only the positions of the style's asset classes go in (Saving: dollars; Investing: dollars, ETH, BTC, stocks; Trading: those plus trading tools). A position without a class is composed for every style, and one with a class Orbit doesn't know is composed for every style and named in the summary. Positions left out by style say so. (0.1.4 tiers)
- An install set up with 0.1.3 or earlier that adds a network gets its new Safe at the same address it already has everywhere else, as before. Earlier releases created the Safe owned by the agent's key and handed it to your wallets; 0.1.4 creates a new install's Safe owned by your wallets from the start, at another address. For an upgraded install, the new network's Safe is now created the earlier way and handed to your wallets in the same setup step, so its address, the one your spending plan names, and the package access already issued for it all match. Its address is shown for money only once it exists and your wallets own it. Fresh 0.1.4 installs are unchanged. A contract someone else puts at that address on a network this install never set up is no longer taken for your Safe.
- #233 (gap 4): "Approve once" can now be done in your wallet on the owner page. You sign your setup once, and your agent sends it and pays the network fee, so you need no gas on any network. With more than one wallet, each signs from the same page. The Safe app stays available as the alternative. The agent never signs for you; it only sends what your wallets approved.
- The single gas figure now includes sending your setup approval (a measured budget at today's gas price), so one transfer to your agent covers it.
- #233 (gap 5): one spending plan, approved once on the owner page, replaces a chat approval for every spend your agent makes while setting up. Per network it lists each spend (gas moved from Base to your agent's wallet on another network, your guardian's gas, package access), the most it may cost including network fees, and the reserve your agent keeps; all of it comes from your agent's own gas. Orbit then carries it out step by step: each step is priced again just before it is sent and sent only if what it actually costs fits what you approved, so gas moving up or down within those limits changes nothing; it is simulated first. Anything outside the plan pauses the whole plan, and a new plan needs a new approval. A step that sent nothing is priced again; one that ended for good without sending (a reverted transfer, one that never landed) frees the plan. The approval ends after 24 hours or once everything is done. New tools `get_funding_plan` and `run_funding_plan`; the approval itself is only the owner's click on the page.
- The approval is stored with a mark made from the owner page's key, so a plan file copied or edited on its own can't be marked approved. It is a consent check, not a barrier against a program that can already read your Orbit folder. If your owner page is reset, an earlier approval simply needs giving again.
- A plan that was paused can be replaced with a new one: a step still being confirmed moves into the new plan and is never paid twice. Gas moved to another network shows "Being confirmed" until its deposit is seen on the network, never "Done" before. A step that didn't go through says whether only network fees were paid, and a plan with one asks you to review a new plan instead of saying it is done. Gas moved to another network may deliver more when that network's gas price rises, within the same headroom in amount and cost that was shown to you.
- Home now reads the setup steps of a Safe that is already configured on a network (it showed no setup steps at step 3 before).
- Fixes from the security re-review of the Safe owned from creation: signing on the page picks the Safe by network as well as address (the same address exists on every network), an address that couldn't be recorded is not shown for money, and the page shows the whole code your wallet signs, in groups of four, so you can compare them.
- #233, owner decision (c): your Safe is now created owned by your wallets from the start, at the threshold you chose. Orbit's agent key creates it and pays for it, but is never one of its owners, not even briefly, so there's no ownership handover step any more. The Safe's address is known as soon as your wallets are recorded and is the same on every network. Orbit shows it only when the Safe factory on that network is the one it checked. Your setup approvals are unchanged: one sitting, one signature per network.
- During "Fund it", Home shows your Safe's address beside the agent's gas card, so the dollars can go in the same sitting. It arrives in your Safe as soon as the Safe is created. Once money is at that address, the wallets you chose can't be changed before the Safe exists; you can still change them later in the Safe app.
- The dollars card names the wallets your Safe belongs to and how many of them approve each change, so you can check before sending. It appears only once Orbit can actually create your Safe; until then it says "Your Safe's address appears once fees have arrived." Every address Orbit has shown you is remembered. If money arrives at an earlier one after you change wallets, Needs you says so: it is still owned by the wallets you set then.
- #233 (three-network acceptance on forks):
  - The one gas figure on Base now includes your other networks. Pricing a not-yet-set-up network's Safe used a stand-in owner the Safe itself refuses, so "gas for your other networks" was always left out of the figure.
  - The figure is also priced on nodes that won't estimate for a wallet with no balance.
  - A gas transfer to another network now allows for that network's gas price rising between approval and sending, so it no longer stops the whole plan and asks you for gas again.
    - The allowance is the guardian's rule: twice today's price, applied once to each part priced at today's price. Fixed amounts and parts already priced at the ceiling are not raised.
    - The one Base figure funds the same allowance, so you never sign for more than you were asked to send.
    - Only what is needed at the time is moved.
  - Wording: "the spending plan the owner approved" (on the page or in chat).
- #252: when Orbit's state folder holds no setup (no setup record, packages, keys or mandates), `health_check` says so under `blocking`. It names the folder, says to set `ORBIT_STATE_DIR` in the host entry if the setup lives elsewhere, and otherwise treats this as a new install. Before, a host entry without `ORBIT_STATE_DIR` silently read an empty `~/.orbit` as though nothing were installed.
- #255: a restore can leave Orbit's `safe-service` folder or its file readable by others, for example at 0755 or 0644. When they belong to this user, Orbit now makes them private again (0700 for the folder, 0600 for the file) and carries on, as it already does for its other state.
- Anything other users could change (group- or world-writable, such as 0775 or 0777) is refused, never fixed and trusted: it may have been changed by someone else. Anything owned by another user is refused and left untouched. Each refusal names the folder and the fix in plain words.
- #261: the spending plan can now be approved from chat as well as on the owner page.
  - `present_funding_plan_for_signing` shows the plan's terms as a message, with its reference, the paying Safe, the network, a one-time code and an expiry.
  - The agent pastes a sign link in chat. A wallet that controls the Safe signs it on its own device, and the agent passes the signature to `submit_funding_plan_signature`.
  - That checks the signer against the Safe's owner wallets on chain, once and within its validity, and then approves the plan as the page does.
  - The link alone approves nothing. The owner page's approval is unchanged.

### Tools

- #211: a refusal from one of Orbit's tools, whether a missing or unreadable argument or a request Orbit won't carry out, now comes back as the tool's answer marked as an error (`isError`), not as a JSON-RPC protocol error. So every host shows it to the agent. The first text is the plain message; when there are details, a second text has `{refused, data}`, with the same `data.code` as before. A call to a tool that doesn't exist, and internal errors, are still protocol errors. The one-shot command line reads both shapes the same way.

## 0.1.3-rc.6 (2026-10-27)

### Seeing your money (value, open orders, billing)

- The renewal notice now matches your plan's actual state, the same state
  billing shows: "Your paid plan has ended" for an ended plan, the date it
  was due and how long access lasts for a plan past its payment date, and
  the date for a payment due soon. It used to say "Your plan's next payment
  is due soon" for a plan that had already ended (#231).
- The owner page shows one line per network about how fresh your balances
  are, for example "Your balances were last updated 3 hours ago.", and
  nothing beside it says they are up to date (#238).
- While Orbit is still catching up on a Safe's past activity, the owner page
  says so in plain words, without block numbers or steps for your agent.
  Your agent still gets how far it got as a technical note (#238).
- `health_check` now reports `past_activity: "catching_up"` while the
  record is readable but has not caught up yet, with how far behind it is.
  It does not block anything (#237).
- When Orbit itself refuses a plan payment approval before sending anything,
  you can try again or get a new price. It used to stay "unknown" for good,
  so the plan could not be paid. An approval that might have gone out still
  waits to be checked before a new price is offered (#242).
- An action someone has confirmed as sent stays recorded as sent. A later
  failed retry of the same action no longer turns it into an open failure;
  the retry's error is reported on its own (#242).

### Setup

- The `funded` setup stage now reads your Safe's balance the same way
  `get_portfolio` does, so a finished Safe that holds funds is no longer told
  to fund itself. It used to read only the last saved balance, and on a Safe
  whose saved balance was a few minutes old it said "could not read the
  Safe's NAV" and asked you to deposit (#235, #240).
- When Orbit really can't read the balance just then, including the first
  time it reads a Safe, the stage says "couldn't check" and asks for
  nothing: no deposit, no gas. Your agent is pointed to `get_portfolio` to
  look (#235).
- The balance is read only when the saved one is out of date, and not at all
  for checks that don't need it, such as composing a root or a checkout
  draft (#235).
- Any setup stage Orbit couldn't check now says so in its next step as well
  as in the summary (#235).

## 0.1.3-rc.5 (2026-10-26)

### Setup and network connections

- New HyperEVM setups now list Hyperliquid's own connection after PublicNode, so Orbit can still read a stretch of past activity one of them is missing. Existing setups keep the connections they already have; a stuck Safe's health check names this connection as the fix (#237). Orbit's own double-checks on HyperEVM, on every install, now also ask Hyperliquid's connection: both must agree exactly, and a busy one is skipped.
- The records of Orbit's network connection checks (`rpc-divergence.json`
  and `rpc-agreement.json`) that an older version saved readable by other
  users on the computer are now made private the next time Orbit reads them,
  like your Safe's owner records (#238, following #213).

### Seeing your money (value, open orders, billing)

- When the curator's feed refuses access for a package (HTTP 402, for
  example after a plan lapsed), Orbit now stops asking for that feed
  instead of asking again every few minutes. It asks again after 1 hour,
  then after 2 and 4 hours, and at most every 6 hours. It asks again
  straight away when billing shows the plan covers the package now: a
  renewal or payment that goes through, a `get_billing_status` that shows
  the plan paid and not yet due (or provided by the curator), or
  installing the package again. While a payment is due, the pause stays.
  After a payment goes through, a new refusal waits 1 hour again, not
  longer. Risk alerts keep arriving during the pause, because the risk
  status (`/v1/status`) is still checked on its normal schedule (#232).
- When the curator does not accept the feed's access key (HTTP 401), Orbit
  asks less often: after 1 minute, then 2, 4 and so on, at most once an
  hour. Saving a new key starts it again straight away (#232).
- `health_check` shows a paused feed in `feeds[].feed_requests`: `state`
  (`paused` or `backing_off`), `reason`, a plain `note`, how many refusals
  in a row, and when Orbit asks next (`next_try_at`, `next_try_in_s`). The
  pause is kept in Orbit's state folder (`feed-holds.json`, private to your
  user), so restarting Orbit does not ask the curator again before the
  time shown. A pause never lasts past its longest wait, even if the
  computer's clock was wrong when it started (#232).
- When billing confirms the plan but the curator's feed still refuses,
  `get_billing_status` now says Orbit asks again later, waiting a little
  longer each time (up to 6 hours), instead of "keeps checking on its
  normal schedule". A payment that is still activating now says to check
  billing again in a little while (#232).
- When a network connection refuses part of a Safe's past activity (for
  example "invalid block range" from Orbit's free HyperEVM connection, which
  is missing a stretch of blocks), Orbit now asks each of that network's
  configured connections on its own for the missing stretch, and catches up
  as soon as one of them answers. It asks again for a few seconds at most
  (15), then stops for that read and records where it is stuck and why. A
  stretch already recorded as stuck is asked once per read, so a fresh
  portfolio read no longer waits about 48 seconds for it (#237).
- While past activity is stuck, the portfolio still reads balances and
  positions live. Only the parts that need the activity record are out of
  date: tokens added to the Safe's price list since then, and the activity
  history. The portfolio says so in plain words with how old the record is,
  and `get_portfolio` carries a `history` block (`status: "stuck"`, what is
  `live`, what is `stale`, `read_up_to_block`, `age_seconds`) (#237).
- `health_check` now shows `past_activity: "stuck"` for such a Safe, with
  `past_activity_stuck` (the block it is stuck at, since when, for how many
  hours, and the connection's reason), and a blocking entry: for the agent,
  `record_rpc_profile` with a connection that keeps older activity (on
  HyperEVM, Hyperliquid's own `https://rpc.hyperliquid.xyz/evm` served the
  missing stretch); for the owner, an `owner_note` in plain words. Before, it
  said `readable` while the portfolio could not catch up (#237).
- The portfolio's "can't read its past activity" warning no longer tells you
  to run `health_check`; it says what fixes it (#237).
- When your balances are older than they should be, the owner page now says
  so plainly, for example "Your balances were last updated 2 days ago.", and
  no longer shows instructions meant for your agent or the names of its
  tools. Your agent still gets the details and its next step as a technical
  note (#238).
- When a Safe's network connection can't read its past activity, the owner
  page says that its balances can't refresh, without telling you to run a
  tool. Your agent gets the step to fix the connection as a technical note
  (#238).

### Agent tools

- When a subscription payment can't be prepared because of the subscription
  package, preparing the approval now says which case it is, in plain words,
  and nothing is charged (#234):
  - Your Safe's permissions were approved from an older version of the
    package. Your next permissions update brings the updated package in;
    you approve it under Pending changes on your owner page. Your agent gets
    the code `permissions_update_required`.
  - The package itself needs an update from its publisher, and there is
    nothing for you to do. Your agent gets the code
    `package_update_required`.
- Your agent gets either one as a normal answer instead of an error with
  technical text, and the owner page says the same in its own words, in
  Pending changes and on the subscription approval (#234).
- After an update, the app your agent runs in now learns that Orbit's list
  of tools may have changed, so it lists them again and offers the new ones.
  Orbit says so once, when the connection starts; before, an app could keep
  showing the tool list from the older version (#236).

### Package access and billing

- Your plan can now renew up to one day before the next payment is due (half a period for plans shorter than two days), not only once it is overdue, so access is not put at risk while it renews. It still pays at most once per period, and never more than the price you signed for. (#231)
- If you turned on automatic renewal, Orbit now checks for you every six hours, even when your agent forgets, and renews from the Safe smart wallet that you control. Your agent's own routine still works as before. (#231)
- When a renewal is due and cannot go ahead because something needs you (automatic renewal is off, the price or period changed, or the Safe on Base that pays holds too little USDC), the health check shows one plain notice, and it is sent once to your watchdog notification address if you set one. (#231)
- Only one renewal runs at a time for your Safe. If a renewal stops after its payment approval without paying, Orbit checks that no approval is left open and tells you if one is. If the curator does not collect a renewal, Orbit tells you and asks before trying again; it never calls a period paid until a payment is seen. (#231)

### Setup

- Once your setup batch has run, `get_onboarding_status` names as
  `current_stage_id` the first stage still open in the list it gives, or
  null when every setup stage is done. A finished Safe used to show a setup
  step from another network's setup there (#235).
- When your paid plan has lapsed and the curator's feed refuses its
  packages' data, the `feed_live` stage now says so: it is `blocked`, names
  the packages, and points your agent to the billing status. It used to read
  `active`, as if the feed were live, and it is not counted as a setup step
  left to do (#235).
- The setup check's line about your agent's wait now reads as one plain
  sentence, for example "Your chosen wait of 30 seconds goes into your next
  permissions update." It used to start "In the your next permissions
  update:" and repeat itself (#238).

## 0.1.3-rc.4 (2026-10-23)

### Setup and network connections

- The record of the wallets that control your Safe (`owner-pins/`) and the
  records of Orbit's checks on your network connection
  (`rpc-agreement.json`, `rpc-divergence.json`) are now private to your
  user, like the rest of Orbit's state: only you can read them. A wallet
  record an earlier version wrote is made private the next time Orbit
  reads it; the connection-check records the next time Orbit updates them
  (#213).

### Gas

- Gas Top Up refills your agent's gas from the wrapped ETH (or wrapped HYPE)
  held by a Safe smart wallet that you control. When the Safe holds none, or
  less than one top-up, the gas status and the end of setup now say so
  plainly, instead of showing Gas Top Up as ready (#129).

### Seeing your money (value, open orders, billing)

- A confirmed renewal no longer goes back to the old "lapsed" plan. After a
  renewal, the curator sometimes answered with an older record from before
  the payment, and Orbit took it as the latest. Orbit now keeps the newest
  billing record it has seen for each Safe and curator, also across a
  restart, and an older answer no longer replaces it. The answer says when
  this happened (`older_answer_ignored`), and the payment stays "active"
  instead of going back to "awaiting index". The kept record is used only
  while every paid layer in it is still within its own "paid until" date.
  A record that rests on a curator grant, or that is dated later than this
  computer's clock, is never used in place of the curator's answer. Paid
  package installs still decide on the curator's own fresh answer only
  (#196).
- Paid feeds open as soon as billing confirms the plan. If a paid feed was
  refused because the plan had lapsed, a billing check that confirms the
  plan fetches that feed again right away instead of waiting for the next
  scheduled fetch. If the curator's feed still refuses, `get_billing_status`
  says so in `feed_access`. It says "no new payment is needed" only when
  the plan is paid and not yet due. Feed safety
  checks are unchanged: a feed counts only once a verified update arrives
  (#196).
- A feed the curator refuses (HTTP 402) is no longer reported as
  "SUBSCRIPTION LAPSED … resume payment". The warning now says the
  curator's feed refused access and points to `get_billing_status` for what
  the plan needs, because billing can already be paid while the feed
  catches up (#196).
- The portfolio value no longer jumps between two figures when nothing has
  changed. HYPE held on your Hyperliquid account was sometimes left out of
  the total, depending on the last digit of the price at that moment. It is
  now counted every time, together with everything else on your Hyperliquid
  account (#207).
- The billing line now names both dates for what they are: "Paid until 25
  Oct 2026. Next payment due 23 Oct 2026." Before, "Paid until" showed the
  next payment date. Once that date has passed it reads "Your next payment
  was due on …; access continues until …" (#218).
- `get_billing_status` has a `plan` block for each curator: the plan's
  state (`current`, `due`, `ended`, `activating`, `unconfirmed`, `free`,
  `granted` or `not_this_safe`), its tier, `paid_until` and
  `next_payment_due` (#218).
- `present_subscription_quote` now reports the same plan as billing:
  `paid_plan.status` is the plan's state, with `plan_tier`, the two dates
  and the same `status_line`. An old quote that ran out is shown as
  `quote_status: "expired"` (an unreadable quote record as
  `quote_status: "unavailable"`), so it can no longer read as an expired
  plan.
  When Orbit can't read the plan, the status is `unconfirmed`, never
  "free" (#218).

### Protection (loss check, watchdog)

- The watchdog keeps looking for a loss whatever the guardian's gas. When gas
  is high, a guardian that can still pay for one pause keeps protection on;
  being under the usual reserve only advises a top-up. If the guardian cannot
  pay for a pause at all, the watchdog still spots a loss and holds on to it.
  Its alert says "Protection found a problem and will pause as soon as the
  guardian has gas. Add gas to the guardian.", its status keeps saying it is
  waiting for gas until then, and it pauses the Safe as soon as the guardian
  has gas again. The message says which problem it is and by how much
  (#181, #203).
- Funding the guardian from the agent's wallet now leaves room for gas to
  double before it needs topping up again, instead of filling it exactly to
  today's level. Protection funding may now go up to the funding cap the
  plan already shows, so your approval covers it. It is only used when the
  agent's wallet can afford it and still keep its own gas through the same
  rise; otherwise funding works as before, and it never asks you to add gas
  to the agent's wallet (#203, #138, #156).
- When gas is high but the guardian can still pause, agents are told that
  protection is on and only a top-up is advised, so they keep working (#203).

### Failure reasons

- When Orbit tries a deposit or withdrawal first and the network connection
  won't let it look inside the failed step, the message now says "Orbit
  couldn't read the reason <position> gave." instead of saying no reason
  was given (#194).
- For the agent: such a step's technical details now carry
  `inner_error.kind: unreadable`, and `reason_given` is `null`, because
  Orbit can't tell whether a reason was given (#194).
- When Orbit tries an action first and it fails, `in_words` now says why
  on the line after "Won't go through", in Orbit's own plain words: the
  refusal Orbit already words for you, or, for a trade, "The trade failed
  when tried: the token contract refused it." Text written by the contract
  itself is never shown to you, because anyone can write it (#222).
- For the agent: when the contract gave a plain reason, it is in
  `error.details.revert_reason` (for example "transfer amount exceeds
  balance"). Text that is not plain, such as amounts, addresses or
  instructions, is left out (#222).

### Owner page

- The value of your Safe that Orbit's limits use (the most one position may hold, and how much may be lost in a short time before actions pause) is now worked out at each action from values confirmed against Orbit's own built-in connections. A wrong value from the network connection can no longer loosen those limits; if the values cannot be confirmed, Orbit does not act and asks you to try again in a moment (#187).
- If Orbit cannot work out your Safe's value for an action, or the value is zero or below, it does not add to positions or swap out until it can; withdrawals and exits still run (#187).
- A token in your Safe that Orbit cannot price now pauses new positions until it can be priced or is moved out; exits still work (#187).

### Agent tools

- On Base, actions no longer stop because one of Orbit's own public check connections is busy. Orbit now asks its built-in connections in turn (PublicNode first on Base), waits when one says it is busy, and asks for everything an action needs in a few requests instead of dozens. Trial runs move to the next connection when one cannot start, instead of running without token amounts (N1).
- When none of Orbit's own check connections can be reached, a risk-reducing exit (repay, withdraw to the Safe, close or reduce a position, redeem) still goes ahead, using what your network connection reports. The result says so ("Orbit couldn't double-check the network right now"), and the audit log records it. Anything that adds risk waits, and so do swaps and Hyperliquid orders until Orbit can double-check again (N1).
- Anything that disagrees, Orbit's own connections answering only with errors, or a network connection that is slow or behind, still stops every action, exits included, exactly as before (N1).
- The refusal for this case now says what happened: "Orbit couldn't double-check the network right now, so nothing was sent. Try again in a moment." It no longer says your limits don't allow it, and it no longer asks you to change your network connection, which cannot help. Other reasons an action would be refused, such as the loss brake, are still named (`facts.reference_unavailable`, N2).
- When your own network connection is busy (for example a free public one answering "too many requests"), Orbit no longer treats that as a disagreement and no longer pauses actions on that network. Actions still double-check their facts one by one, so a busy connection only means "try again in a moment" (N1).
- A trial run or a send now always answers within its time limit, even while your network connection is busy: catching up on past activity before it is part of that limit instead of waiting without end (N1).

### Health check

- `health_check`'s simulator check (`fork_readiness`) now checks the simulator the same way a simulation uses it, with the same time and retry settings. It no longer reports a failure on HyperEVM while simulations there work (#208).
- When there is no result yet, because the first check is still running or the simulator is busy, it says "not checked" (`not_checked`) with a short reason, instead of "fail". A failure now means simulations can't start the simulator either. The long message that contradicted itself is gone (#208).
- The check no longer starts the simulator on every health check. It reports what Orbit last saw (from a simulation or an earlier check) with when it saw it (`checked_at`), and checks for real at most once per poll interval, once per network however many Safes are on it (#208).

### Hyperliquid

- Agents can research a perp trade with Orbit alone: `get_perp_market_data`
  takes up to 64 markets (a symbol such as ETH, or the exact market from
  `search_perp_markets`) and returns, for each, the mark, oracle and mid
  price, premium and basis, funding now (hourly and annualised) and the
  predicted next rate, open interest, 24 h volume and max leverage. Ask for
  `history_hours` to add past funding payments with their average, and
  candles at a chosen `candle_interval` (default 1h). Funding covers at
  most the latest 500 hourly payments, Hyperliquid's limit per read, and
  says so when the window was longer. A dense candle window can be too
  large to read in one go; the answer then says to ask for fewer hours or a
  wider interval, and the funding part still answers. Name a `safe` to see whether it may trade each
  market. Every answer names its source and fetch time; the figures are
  indicative and Orbit's limits and checks never use them. Read-only (#204).
- Checking who can sign for your Hyperliquid account now always finishes.
  It used to keep asking to check again in a moment, every time, when an
  older registration was waiting to be confirmed. Now it says what is known:
  registered, not registered, waiting for your approval, or that the
  registration prepared earlier can no longer be used because your Safe has
  moved past it, so a new one can be prepared. A registration that can no
  longer be used is never shown as waiting (#217).
- When the check can't be answered at all, the reason comes back as a normal
  answer your agent can read and pass on, instead of an error (#217).

### Setup

- When `verify_setup` finds no wait between your agent's actions, its fix
  now points to your next permissions update (in chat, the agent passes
  your answer as `module_cooldown_seconds` to `compose_root`; on the owner
  page, under Pending changes) instead of two separate Safe app calls. It
  also says that one choice sets both waits: the one between swaps, and
  the one before your agent repeats the same action on a position (#209).
- A finished Safe's setup status no longer says "Next: you approve the setup." The next step now comes from that Safe's own progress: once your approval of the setup is in place, the status moves on to what is actually left (gas for your guardian, protection, adding funds) or says setup is done. This holds even when this computer has no record of the earlier setup steps, for example for a Safe set up elsewhere (#214).
- When you have Safes on more than one network, each Safe's status is about that Safe. Its links open your Safe app on that Safe's own network (Ethereum, Base or HyperEVM), never on Base for all of them (#214).
- The owner page now links a HyperEVM Safe to your Safe app too, where it showed no link before (#214).

### Updates

- When two updates start at the same moment, one runs and the other always
  says another update is already running, instead of sometimes failing with
  an error. An update that is still running is never mistaken for a
  finished one (#200).
- Orbit's built-in list of trusted website certificates is updated, and it no longer trusts certificates from eMudhra, which browsers have also stopped trusting (#227).

## 0.1.3-rc.3 (2026-10-22)

### Package trust

- **Removing a package keeps its rules in force for whatever it covers in the signed root (#190).** `remove_package` still takes the package off this Orbit and stops its feed. Positions and actions of that package that are still in the signed root keep two things until the owner signs a root without them: the package's direction and payment-out rules, and the curator status it last reported (for example exit-only). Until then, adding to a position whose curator feed was removed waits, as it does when a feed stops answering; exits still run. The answer gains `still_applies_until_root_changes`, and its `note` says this in plain words.
- Orbit keeps these records in their own file (`packages/retired/<safe>.json`). It drops one only after reading the Safe's live root from both the configured network connection and Orbit's built-in public connections, checking that both match the root Orbit has on file, and finding none of the package's positions or actions in it. Whenever Orbit can't confirm all that, it keeps the record.
- Installing a removed package again doesn't lift a kept status. Only a new status from that package's own curator feed, received after the reinstall, does. This is the same as for a package that was never removed.
- If Orbit can't read a safe's package records, it applies every package restriction: only exits run and package payments out are refused until the records can be read again. These refusals, and the pause on adding to a removed package's positions, say why in plain words.
- When manifests disagree about a payment out, the refusal no longer suggests removing a package. It now says to have the curator publish a corrected manifest or have the owner sign a root without that action.

### Failure reasons

- **A refused step no longer says "without giving a reason" when the venue
  did give one.** When a deposit or withdrawal is refused in a simulation,
  Orbit now reads the reason from the contract that actually refused it.
  If that reason is one the position's curator-signed package declares,
  you see the package's own words. If Orbit can't read it, the message now
  says "Orbit couldn't read the reason <position> gave." "Without giving a
  reason" is kept for refusals that really gave none (#194).
- For the agent: a failed step's technical details now carry
  `inner_error`, with the kind of error (`declared_error`,
  `unrecognized_error`, `empty_revert`, `error_string`, `panic`) and its
  selector. The command number, the target and the failing call stay as
  they were. A failed simulation is still not ready to send (#194).
- Declared errors are now read only from packages whose curator-signed
  copy checks out against the curator's pinned key, the same check every
  other package fact goes through (#158, #194).

### Owner page

- Mandate activation and rollback now check your Safe's owners against the owners Orbit has on record for it, and check the signature against that record (#187). A Safe Orbit set up is on record already. For any other Safe, Orbit records its owners from its own built-in network connections the first time they are needed.
- If you change who controls your Safe, Orbit asks you to confirm the new wallets once: in Settings, Safe, press "Confirm these wallets" and sign with a wallet that controls your Safe (#187).
- When the agent changes the network connection for a network where you already have a Safe, Orbit first checks it against its own built-in connections. If they disagree, it keeps the old connection (#187).
- Before each action, Orbit reads what its limits depend on (your Safe's balances, prices, mode and permissions) at one block. It confirms those values against its own built-in connections and does not act if they differ or cannot be confirmed (#187). Between actions, it also compares your connection with them regularly, and pauses actions on that network until they agree again.
- Each trial run of a real action now starts from Orbit's own built-in connection and reads fresh from it, never from saved data a practice run left behind (#187). Trial runs can take a little longer.

### Agent tools

- An approval you give in chat still works, with three guardrails (#193): it only covers actions inside the limits you signed, only one can wait at a time for each Safe, and it runs after the review window you signed (at once if your limits have no review window). Until it runs, you can still reject it on the owner page.
- Approvals from chat are recorded as approved in chat by the agent, and the owner page's activity shows them that way (#193). Approvals on the owner page work as before.

### Hyperliquid

- **The words about Orbit's Hyperliquid signer now say what it can do.**
  Orbit's signer can place and close trades on your Hyperliquid account and
  move funds into a trading pool someone else runs, but it can't withdraw to
  another wallet. Orbit uses it to change leverage and margin and to set
  stop-loss and take-profit orders. Keep only what you're ready to risk on
  Hyperliquid; you can remove the signer anytime. This replaces "only for
  leverage and margin" and "It can't withdraw your money" in
  `prepare_hyperliquid_signer`, the signer choice when you pick markets, and
  the guides. An owner wallet's line is unchanged (#175).

### Mandate

- **Once any Safe has signed limits (a mandate), every Safe needs them before the agent can swap, harvest, transfer or approve (#189).** Before, these actions ran without the limits whenever no mandate could be loaded. Orbit records the first time limits take effect (`mandates/ever-governed.toml`) and never removes that record. From then on, these actions are refused with "Nothing was sent." and a plain next step on the owner page:
  - the limits are on this Orbit but can't be loaded (`mandate.unavailable`): sign them again, or restore the ones that were in place;
  - the limits don't cover this Safe (`mandate.safe_not_covered`): sign limits that include this Safe;
  - the limits were removed (`mandate.removed`): sign new limits.
- An Orbit that has never had signed limits still swaps, harvests and runs the basic-ops transfers and approvals without them, as before. If Orbit can't check whether limits were ever signed, it refuses.

### Setup

- Token Transfers, owner transfer targets, custom Gas Top Up recipients and bridge recipients no longer accept a wallet Orbit keeps on this computer: your agent's wallet, the guardian or a proposal key, on any network. A wallet set up as your agent's or guardian's is refused too, with its own plain reason. Orbit checks when the settings are saved, when a bridge recipient is added on the owner page, and again when your approval is prepared. If Orbit can't read its own wallet list, it saves nothing and says so. Gas Top Up's own agent and guardian top-ups are unchanged. (#191)
- Setup now asks you one question: how long your agent waits between actions of the same kind (30 seconds, 2 minutes, 10 minutes or 30 minutes; nothing is preselected). For example, at most one swap every 2 minutes; steps inside one action aren't slowed. Your choice goes into the setup transaction you already sign and is listed with the other settings it approves. Setup waits at that question until you answer. If Orbit can't read your Safe's current wait, it prepares nothing and asks you to try again. `verify_setup` reports a Safe with no wait as not ready. In chat, the agent passes your answer, in seconds, as `module_cooldown_seconds` to `record_quick_setup_inputs`. (#192)
- A Safe that already runs with no wait gets the same question in its next permissions update, inside that same approval. On the owner page it appears in Pending changes, and the review lists the wait with the other settings it approves; in chat, the agent passes `module_cooldown_seconds` to `compose_root`. (#192)
- The watchdog now takes its total-loss limit from the daily limit in the mandate you signed when it is first set up. It does so only when every Safe those limits cover counts in the same currency and the limit fits that currency exactly, since Orbit converts and rounds nothing; otherwise, or without signed limits, it sets none. `verify_setup` reports the limit, or plainly says there is none, under `containment`. A watchdog already running keeps its saved settings; you can set the limit on the owner page under Watchdog. (#192)
- The loss brake now counts smaller losses toward its total, by size, so many losses just under the per-action limit, close together, trip it as a few larger ones would. (#192)
- A simulation of your approval now has a time limit. If the network doesn't answer, Orbit says the approval couldn't be checked instead of waiting. (#192)

### Updates

- **Your agent can update Orbit only to the newest release.** Installing a
  specific version, or going back to the version you had before, is now
  your step: open the owner page and choose it under Settings, Safe, Orbit
  version. The agent's `self_update` tool refuses `tag` and `rollback` and
  says where you do it (#188).
- **"Update to the newest release" never moves Orbit to an older version**,
  whoever asks: the agent, the owner page or `orbit-mcp self-update`. On a
  test release, the newest stable release is often older, so nothing
  changes; choose the next test release by name instead (#188).
- **Updates check more before they install.** Version names must look like
  `v0.1.3` or `v0.1.3-rc.2`, downloads come only from Orbit's public
  release page, and a download is checked by its checksum and the release
  details inside it before anything from it runs. Only one update runs at a
  time; a second one says so and changes nothing. Releases from before
  0.1.3-rc.3 carry no such details, so `self-update` no longer installs
  them; use Homebrew or install them by hand (#188).
- **Every update attempt is recorded in Orbit's audit log**: who asked
  (your agent or the owner page), which version, and how it ended (#188).

## 0.1.3-rc.2 (2026-10-19)

### Hyperliquid

- **Removing Orbit's signer now takes effect at Hyperliquid (#178).** In 0.1.3-rc.1 the owner batch from `prepare_hyperliquid_signer_removal` (and the removal built into a permissions update that declines the signer) ran on the Safe, but Hyperliquid refused it without a word and kept listing Orbit's signer. 0.1.3-rc.2 removes the signer properly: under each name Hyperliquid lists for Orbit's wallet, the batch approves the zero address, which is how Hyperliquid removes a named API wallet. If you approved a removal on 0.1.3-rc.1, Orbit has already stopped using its signer; prepare the removal again and approve it once to remove it at Hyperliquid.
- **The status agrees with itself after a removal (#178).** Once Hyperliquid no longer lists Orbit's signer, `get_hyperliquid_signer_status` reads `state: "stopped"` with the "removed" summary, instead of `approved_waiting`, and no longer shows Orbit's earlier registration as waiting.
- **A removal prepared on 0.1.3-rc.1 is prepared again, never approved as is (#178).** If it hasn't been approved yet, `get_hyperliquid_signer_status` reports `removal.state: "stale"`, tells the owner not to approve it, and gives `next: "prepare_hyperliquid_signer_removal"` with a `message` for the agent. If it already ran and Hyperliquid still lists Orbit's signer, the status keeps saying so and gives the same `next`; one more approval removes the signer.
- The zero address is never shown or remembered as a signer. A Hyperliquid list that contains it is read without it rather than failing.

## 0.1.3-rc.1 (2026-10-19)

### Setup and network connections

- **A new network's first setup batch can include the owner's chosen paid packages, so each network takes one signature (#126).** `select_setup_packages` used to refuse any package whose signed manifest declares a paid tier with `paid_package_not_at_onboarding` unless the Safe held a Safe-bound key, which sent paid packages to a second root-update batch after setup. It now asks the curator, fresh and before anything is composed, whether this exact Safe has paid access for the package's tier, the same check `install_package` runs. Confirmed access: the package is recorded in the first selection and goes in the same setup batch as the free ones. Unconfirmed access (no key, a lapsed plan, or no answer): the refusal keeps the code `paid_package_not_at_onboarding` (with `package_id`, `min_tier` and the new `reason: "paid_access_unconfirmed"`) and now says plainly that Orbit couldn't confirm paid access for this Safe, so the package can't be part of this network's first setup; the owner continues with the rest and adds it later from Manage, or checks the plan and chooses again. Holding a key alone no longer counts as access. The owner page's setup wizard still offers only free packages at this step; the chat flow carries paid packages.
- **New `discard_setup_batch` sets aside a waiting, unexecuted first setup batch so the owner can choose again (#126).** Pass `chain` (and `setup_scope` when there is one). The batch is unsigned, so only Orbit's review copy moves, to `onboarding-discarded-reviews/` where it is kept for the record; open signing requests for it are closed; nothing is sent and nothing on chain changes. The answer carries `owner_summary` and a `next_action` back to `select_setup_packages`, and always says not to approve the earlier file but the new one (the owner may have it from chat or the owner page whether or not a download was recorded; `exported` stays in the audit row). It refuses, in plain words and with a code, when there is no waiting batch (`no_waiting_setup_batch`), the batch is in the Safe app (`setup_batch_in_safe_app`: only when Orbit's proposal was accepted, or its outcome is unsure and Safe's service doesn't answer that it is absent; a proposal the service refused never blocks; the sentence says rejecting it there asks for a signature), the waiting batch doesn't match this Safe (`setup_batch_mismatch`), permissions are already active (`setup_batch_already_active`), the Safe approved something since and Orbit can't confirm it wasn't this batch (`setup_batch_may_have_run`), or the review isn't a first setup (`not_first_setup_batch`). A batch whose nonce another transaction took, or that ran and reverted, can be discarded. The "a setup batch is already waiting" refusal now says the batch can be discarded to choose again, and its `next_action` gains an `or` step naming `discard_setup_batch`. Audit outcome `setup_batch_discarded` records the digest and nonce.
- **A discarded setup batch that the owners approve anyway finishes setup instead of leaving the network stuck (#126).** The discarded batch's binding is kept beside its saved review and its rootfile snapshot is never removed. When `run_quick_setup` finds the Safe's live permissions equal to a discarded first setup batch's (and not to the waiting batch's), it puts that batch back and finishes setup from its kept snapshot with the usual proof (the snapshot recomposes to the live root, the module is enabled, the operator is active). The answer adds `earlier_setup_ran: true` and an `owner_summary`: "Your earlier setup ran, so Orbit finished setup with that choice. Add or remove packages as an update you approve." The newer batch can then never run; its signing requests are closed and its saved review reads as superseded. Audit outcome `discarded_setup_batch_ran` records the digest and root, written only once finishing setup succeeded. Preparing a first setup batch is now refused (`setup_already_ran`, in plain words) when the Safe already has permissions, so a second valid setup transaction is never prepared beside them.
- **`select_setup_packages` decides "is this paid" exactly as `install_package` does (#126).** A legacy charging manifest without a declared tier is now checked for paid access at selection (refused with `paid_package_not_at_onboarding`, `min_tier: null`, when unconfirmed) rather than refused later at install. A waiting setup batch is now reported before paid access is read.

### Agent tools

- **Every Safe-bound tool names the Safe the same way (#153).** Pass `safe`, the Safe's configured name (`list_safes` shows them). `expected_safe` and `expected_chain_id` are optional checks: when given and they do not match, nothing is done. The name fixes the network, so a Safe address shared by Base and HyperEVM is never ambiguous, and an address alone never selects a Safe. Checkout and subscription tools also take `expected_module` as an optional check. Setup tools keep `chain` and take `safe` for the Safe being set up; adding a network names its source with `source_safe` and carries `context_revision`. The Gas Top Up, Token Transfers and trading-market draft tools keep their fields and take `expected_chain_id` as a new optional check. The hyperliquid account actions and the protective-order tools keep their required checks.
- **The older shapes still work in 0.1.3 and stop working in 0.1.4 (#153).** Each is translated to the new fields as follows. A call that uses one answers as before, plus `deprecated_input` (`used`, `removed_in: "0.1.4"`, a plain `note`, and `use_instead` with the same Safe and checks in the new fields). The note is for the agent only; it is never part of what the owner is told. Giving both forms in one call is refused. CLI help lists only the new fields.

  | Older form | New fields |
  |---|---|
  | `identity: {safe, expected_safe, expected_chain_id}` | the same names, top level |
  | `scope: {safe, expected_safe, expected_chain_id, module}` | top level; `module` becomes `expected_module` |
  | `get_checkout_draft` `module` | `expected_module` |
  | `setup_scope.destination_safe`, `expected_destination_safe`, `expected_destination_chain_id` | `safe`, `expected_safe`, `expected_chain_id` |
  | `setup_scope.source_safe`, `expected_source_safe`, `expected_source_chain_id`, `context_revision`, `return_to` | the same names, top level |
  | `get_add_chain_context` `destination_chain`, `destination_safe`, `expected_destination_safe` | `chain`, `safe`, `expected_safe` (`expected_source_*` are now optional) |
  | `get_setup_bridge_eligibility` `source {}`, `destination {}` | `source_safe`, `expected_source_safe`, `expected_source_chain_id`; `safe`, `expected_safe`, `expected_chain_id` |
  | `set_aside_add_chain` `safe` (the source Safe) | `source_safe` |

- **An add-network revision no longer goes stale when setup moves on (#153).** The revision from `get_add_chain_context` now has five parts and stays valid while what the user confirmed is unchanged: the source Safe and its owners, and the destination's recorded answers and package choice. Changed owners or answers still refuse with `add_chain_owners_changed`, with no retry offered. Any other change to what was confirmed (for example the source Safe) refuses with the new code `add_chain_context_changed`, also with no retry: read `get_add_chain_context` again and confirm with the user. Only a change to the package plan alone offers the retry with `current_revision`. A four-part revision from 0.1.2 is still compared exactly. `record_quick_setup_inputs`, `select_setup_packages`, `discard_setup_batch`, `use_owner_export_for_setup` and `use_safe_service_for_setup` answer with the new `context_revision` when adding a network. An add-network write without a revision is refused and names `get_add_chain_context`.
- **Setup refusals hand back the new fields (#153).** A setup call that names only the chain while a Safe is set up there answers with `data.args` (`{"safe": "<name>"}`) or `data.choices`. Naming a Safe set up on another network than `chain` says to pass it as `source_safe`.

### Hyperliquid

- **Adding HyperEVM with Hyperliquid perps can take one owner signature, Orbit's signer included (#162, option c).** A package may now declare, in its signed manifest, a one-time step the operator takes by itself once the owner's root is active (`chains.<id>.activation_steps`). The step is a fixed permission in the root the owner signs: its words are shown with the batch under "Also approved with this transaction" (in `settings_review.owner_text`, the package's `approval_scope[].also` and compose's `activation_steps`), it never moves value, and it takes no values at run time. Orbit refuses a step that breaks any of these rules at audit, manifest verification and compose.
- **Orbit takes the step by itself, once.** Right after `run_quick_setup` finalizes (after the guardian funding), and after a reviewed root update finalizes, Orbit checks the step's declared conditions at the head block (for the Hyperliquid signer: the first deposit has reached the Hyperliquid account) and sends it through the normal simulate-and-execute path, at most once per permission. The new tool `run_activation_steps` takes a step explicitly; a step already sent is sent again only when the chain proves it was dropped for a missing condition. `get_onboarding_status` and `verify_setup` show where each step stands. Setup says "Orbit is finishing one more step for … It needs nothing from you." or "Orbit finishes setting up … once your first deposit arrives."
- **The signer's status reads the step.** `get_hyperliquid_signer_status` treats a sent step like an executed owner batch: "Orbit added its signer. Hyperliquid usually confirms within a minute.", then "Orbit's signer is active on your Hyperliquid account." only once Hyperliquid lists it. Whether Hyperliquid ignored a registration for a missing account is now read at the block before the transaction landed, not the block it landed in (off by one).
- **Orbit's operator is always registered as `safe-operator`**, on the step and on the separate signer batch (option (b), which stays the path until a package that declares the step is installed). The name is reserved: an owner wallet can't take it.
- **The owner can choose perps without Orbit's signer.** `save_perp_markets` takes `with_signer` (default true; the saved choice when omitted), and the owner page shows the choice in plain words on first use. Without the signer the step is left out of the permissions, the owner's review shows the choice, and `protect_position` says plainly that stop-loss and take-profit aren't available.
- **New: `prepare_hyperliquid_signer_removal`.** One owner batch replaces Orbit's wallet at Hyperliquid under every name Hyperliquid lists for it (including the 0.1.2 names `dialectic-safe`, `-2` and `-3`; a name that isn't listed is never touched) and drops the signer step from the permissions in the same signature, so nothing can add it back. Before execution it says what the batch will do; afterwards Orbit stops using its signer for the Safe and never offers that wallet again. The status says "removed" only once Hyperliquid no longer lists Orbit's wallet, and says plainly when it still does. Choosing perps without Orbit's signer on a Safe whose signer is registered is the same removal, in the same update batch. While that choice is saved or a removal is prepared, Orbit never takes the signer step; a decline while a sent step isn't listed yet waits until Hyperliquid lists it; and if Hyperliquid still lists Orbit's signer after the step left the permissions, Orbit stops using it and offers the removal.
- **`get_hyperliquid_signer_status` only reads.** What it used to record (an executed removal, a confirmed signer) is recorded by the write paths: the step runner, compose, and the Hyperliquid write tools. The runner also respects the owner's Hyperliquid stop.
- **After the signer is confirmed, the step leaves the permissions** at the owner's next permissions update, with no extra signature.
- No published package declares the step yet: the reviewed template source that adds it is pinned in a later change, and the package is published only after this release (#162 R8).

### Mandate

- **A mandate can now say "no review", but only when the owner chooses it (#123).** `global.review.mode` accepts `no_review`: nothing waits for a person, and the agent acts on its own within the hard caps. The caps, the action limits, the loss brake and the data-age rules all still apply. It is never a default and never inferred: the interview takes it only as the word `no_review` (a blank answer or `none` is refused), and a profile takes it only as `no_review: true`. Presets never choose it; the default preset still uses a veto window. In this mode the review amounts and quiet hours are left out, and a document that sets them is refused; the interview refuses an answer other than `none` for any other review question rather than dropping it. A change to no review lists only the review mode among what changes (no review window, expiry or amounts beside it), and the console's proposal view hides them the same way. The other modes still need both review amounts. The decoded signing terms say "No review. There is no human checkpoint…" and show no review amounts. The signed document writes `mode = "no_review"`; the older per-chain spelling `"none"` still reads the same and stays WALLED-only there. The owner page's guided choices gain an unticked "No review" box. In the owner page's mandate settings, choosing no review clears the other review settings for you, and they are hidden while no review is chosen.

### Setup

- **When Orbit can't unlock the saved agent wallet, the owner page can set never-used wallets aside and start fresh (#118).** Owner decision: on the "Orbit can’t unlock your agent’s saved wallet" screen, the owner page offers "Set aside and start fresh" only when every wallet saved on that computer (the agent wallet, and the guardian when saved) was never used:
  - zero balance, zero transactions, and no USDC or WETH (the tokens Orbit names for each network) on every network Orbit has configured, development networks included;
  - no configured Safe names the wallet as its agent wallet or guardian, and no configured Safe has finished its setup.
- If any network can't be read, or a saved guardian can't be opened with its own password file, nothing is offered. The page says plainly that Orbit couldn't confirm the wallets were never used. "Check again" reads the wallets again.
- Setting aside is the owner's choice on the owner page only. It is an owner-page action that needs the owner link from the same page, never an agent tool. The click re-checks everything under a lock and refuses if a wallet now shows use.
- Setting aside moves the checked key files, with their password files when present, into a dated `set-aside/<UTC time>/` folder in Orbit's state directory. Nothing is deleted. The owner is told the files are kept in a dated "set-aside" folder inside Orbit's folder and can be moved back; the exact location is in the answer's `folder` for the agent. Each set-aside is recorded in the audit log.
- If a move fails part way, the files already moved are put back without replacing anything. If even that fails, the owner is told the files are kept in the set-aside folder and that Orbit couldn't put them back, and the audit log records it.
- Setup then continues as a fresh setup with a new agent wallet. A wallet that was ever used still needs its backup or the agent.
- New read tool `check_unused_wallets`. Known limit: a wallet that received USDC by gasless payment and spent it back to exactly zero can't be told apart from an unused one without scanning history.
- **The limits step for extra packages is owed only during a setup that is still in progress (#120 follow-up).** Owner decision: a Safe that already finished its first setup with extra packages stays quiet after the upgrade. `get_onboarding_status` no longer marks its mandate stages as owed because of those packages, `batch_prerequisites.mandate_why` is absent for it, and the owner page's setup screen does not ask for limits. A setup that is still in progress keeps the limits step and its plain reason, as before. The agent may still suggest limits when it next adds a package. A package whose own manifest needs a mandate is unchanged.
- **Choosing extra packages on the free plan now leads to the limits step instead of stalling (#120).** Owner decision: any package beyond the two that every first setup installs (the starter kit and basic ops) is governed by the owner's limits, at the cost of one more owner signature in the same sitting. Before, such a setup could not finish: the owner batch needed the packages' permissions, those needed a drafted mandate, and the free path never offered one. Now `run_quick_setup` stops at the mandate step for such a selection, and its answer adds `mandate_why` with the plain reason ("You chose extra packages. Your agent uses them only within limits you set, so a Safe owner signs those limits too. It is one more signature, in the same sitting as approving the setup."). When the recorded answers never covered the limits (the free plan does not ask them up front), `next` says to ask the owner how much the agent will manage and which preset, then `propose_global_mandate` with that profile, `present_mandate_for_signing`, and `run_quick_setup` again. `get_onboarding_status` no longer says "the free working kit does not require a mandate" while such a package is installed; the mandate stages are owed. `get_onboarding_status`'s `batch_prerequisites` carries the same `mandate_why`, present only when the selection has an extra package. The owner page's setup screen shows that served reason at the signing step and, when no mandate proposal is waiting to be signed yet, asks for the amount and a preset and prepares the limits for signing. A mandate step owed for any other reason shows neither. A free setup with only the starter kit and basic ops stays mandate-free, as before.
- **A Safe whose setup finished with no permissions now gets its first permissions as an ordinary update (#132).** Owner decision: when the first setup ended with swaps only (the module is enabled, the on-chain root is zero) and packages with positions are added later, the change takes the normal update path. `compose_root` now binds ONE reviewed batch for it (`reviewed_batch`, `installation: false`) whose previous root is zero, and the batch carries only what the change needs: the missing declared calls and `setAllowedInstrRoot`, never the module enable or another setup call that already ran. Its `next` says to hand the owner that batch and then `finalize_root_update`; it no longer sends the agent to `generate_onboarding_batch`. `finalize_root_update` accepts the zero previous root and proves what it proves for any update: the reviewed batch ran, the rootfile recomposes to the live root, the module and operator are live, and the settings signed with the batch are adopted (#134). It refuses a previous root that is zero in any other form, and a rootfile configured after the update was reviewed. While the update waits, `get_onboarding_status` returns it in `batch_prerequisites.root_update`, so the owner page shows it under Pending changes (#133), and `generate_onboarding_batch` refuses with `root_update_waiting` instead of preparing a second batch over it. The swap-only finish's `next_action` now names `compose_root` then `finalize_root_update`. Only this Safe's own finished setup counts: its setup record must name this Safe and its module must read as enabled on the Safe right now. Any other answer, including another Safe's setup on the same network or a read that fails, keeps the onboarding batch, which carries every setup call still missing. A brand-new Safe whose setup has not finished still installs its first root through the one onboarding batch, as before. No owner step is added: the owner approves one batch, as before.

### Setup and owner approvals

- **The owner's one batch signature now also approves the settings it carries (#134).** Gas top-up amounts, token transfer destinations and trading markets no longer need a separate "yes" in chat. `compose_root` carries the saved values into the batch, and every compose and batch answer has `settings_review`: a sealed record of each setting kind with the owner's plain words in `owner_text` ("Settings you approve with this transaction"), built from the composed permissions, so what is shown is what is signed. The agent shows `owner_text` word for word with the batch (`relay`); the owner page shows the same words beside the approve, send and download buttons and keeps them disabled when the words cannot be shown. The batch file's description carries the same lines.
- **Settings become active only when the batch that carries them runs.** Finalize (`run_quick_setup`, `finalize_root_update`, the owner page and checkout) adopts each setting only when that batch's own root is live, its permissions are proven in the live instructions, and the saved values are still the ones composed. It answers `settings_adoption` and `owner_settings_summary` ("Your settings are active.", or that later changes are still waiting), and never blocks activation. Settings edited after the batch was prepared stay waiting for the next approval. An unchanged root whose permissions already match records them as `already_active` with nothing to sign.
- **Saved values are required, and stale ones refuse.** A selected setting kind with no saved values for the Safe refuses with `settings_not_saved` (package defaults never ride silently). If settings change after compose and before the setup batch is prepared, `generate_onboarding_batch` refuses with `settings_changed_after_compose`; compose again. `run_quick_setup` uses the saved draft's current revision when one is omitted. Upgrading: a Gas Top Up or Token Transfers draft saved before Safe-scoped drafts (chain-only) must be saved again for its Safe before it can be composed. A skipped kind whose live permissions a batch removes shows those removals; otherwise it reads "Not changed by this approval."
- **Settings reads say where values stand.** `get_gas_top_up`, `get_erc20_allowlist` and `get_perp_permissions` add `approval` (`saved`, `in_waiting_batch`, `approved_with_batch`, `already_active`, `changed_after_batch`, `confirmed_in_chat`, `skipped`, `not_saved` or `unknown`) with an owner sentence. `get_reviewed_batch_status` adds `settings` with `adoption_pending`. Queue and file hand-offs and the headless signing presentation carry `settings`, and the agent relays it first.
- **`confirm_gas_top_up_values`, `confirm_erc20_allowlist` and `confirm_perp_markets` are deprecated and will be removed in 0.1.4.** They still work and record a chat confirmation; they change nothing the batch shows. The owner page no longer calls them. Batches and reviews prepared before 0.1.3 finalize exactly as before.
- **Setup and permission-update batches go to the owner's Safe app queue by default; the downloaded file is the fallback (#154).** Where a chain's Safe Transaction Service is verified (Ethereum, Base, HyperEVM), `record_quick_setup_inputs` now records `proposal_transport: "safe_service"` when `setup_plan` leaves it out, and the Base and Ethereum default plan uses it too. Chains without a verified service stay on `owner_export`, and passing `proposal_transport: "owner_export"` still chooses the file. Plans already recorded are not changed.
- **Orbit proposes with a propose-only key per Safe, not the operator (#154).** `present_proposer_registration` now asks the owner to approve a key Orbit creates for that one Safe on that one network. It is not an owner and has no on-chain role: it can only put changes in the queue, never sign, approve or execute them. Its file is private (0600) in the state folder. Orbit proposes with the key only once Safe's service has accepted the owner's approval of it; until then a key that was shown but not approved changes nothing, and a damaged key file counts as no key (the file route stays open). Safes approved before this keep the operator as their proposer and need no new approval. The service label is "Orbit proposer (propose only)".
- **The approval rides the setup-batch stop instead of a stop of its own (#154).** When the batch is ready and the key is not approved yet, `run_quick_setup` returns `proposer_approval` (the signing link and `presentation_id`) and a `next` that relays it, in place of the file. The chat rail asks for the approval at that stop, after packages are installed and composed, not right after the handover. `submit_proposer_signature` then sends the waiting reviewed batch to the queue at once and answers with the queue link; it no longer needs a separate `propose_reviewed_batch` call.
- **Every fallback hands over the file, plainly (#154).** When Safe's service refuses the approval or cannot be reached, `submit_proposer_signature` answers (not an error) with `outcome: "registration_refused"` or `"registration_unreachable"`, `route: "owner_export"`, a plain `owner_summary`, the exact saved `tx_builder_json` and `primary_action` (the Transaction Builder link), all for the network the approval was shown for, even when the same Safe address exists on another network. If an earlier proposal of that change may already be queued, it offers no file and points to the Safe app queue instead. When the service is down at proposal time and nothing was sent, `propose_reviewed_batch` adds `fallback: "owner_export"` and the same `primary_action` beside `tx_builder_json`.
- **"Proposed" now means the service's own record was read back and matched (#154).** After an accepted proposal Orbit reads the transaction back by its reviewed hash and checks every field and the nonce against the reviewed batch. If the record is missing or differs, the answer is `outcome: "unknown"`: nothing is sent again and no file is offered. A proposed answer carries `primary_action` with the Safe app queue link, and its `next` names that exact link, rebuilt for the chain (HyperEVM uses `hyper-evm:`; HyperEVM answers previously carried no link).

## 0.1.2-rc.2 (2026-10-18)

### Setup and network connections

- **New public Base setups use `https://mainnet.base.org` first, with Base PublicNode and dRPC behind it (S-3, #147).** Base PublicNode now refuses every transaction-confirmation read, so on the public profile each step stayed "not confirmed". `record_rpc_profile kind=public`, the starter config and the watchdog example now save the ordered list `["https://mainnet.base.org", "https://base-rpc.publicnode.com", "https://base.drpc.org"]` (the third entry is explained below). A private connection now keeps `https://mainnet.base.org` behind it instead of PublicNode. Connections you already saved are not changed; `health_check` shows a blocking `network_connection` entry for a Safe network still on the old single public Base address, saying how to switch (`record_rpc_profile` with `kind=public`, or `kind=private` with your own address).
- **A total left unknown by a stale Safe is refused as unknown, never as 0.00 (#147).** When the portfolio total leaves out a Safe whose saved reading is too old and nothing fresh is left, or what is left adds up to 0 or less, the total is unknown. Increases are refused under the new rules `global.caps.concentration.nav_stale_safe`, `global.caps.protocol_concentration.nav_stale_safe` and `chains.max_nav_allocation_pct.nav_stale_safe`. The sentence names the Safe, its network, when its balances were last saved and, when Orbit knows, why the read failed (in plain words, with no address). The remediation says to refresh it with `get_portfolio` with `fresh: true`. `rules_evaluated` records `global.nav.unknown_stale:<safes>`. A failure that is not a connection problem reads "its balances couldn't be read". `nav_non_positive` ("repay debt or add funds") now fires only for a complete total. A stale Safe beside a positive fresh total still tightens the total as before. The inline refresh before simulate and execute no longer discards its error.
- **Fresh portfolio reads catch up faster and say how far they got (#147, #160).** The past-activity catch-up remembers, per network, the log range the connection last answered, so a later run does not re-learn it through refusals. After 16 answered reads in a row, counted across runs and polls, the remembered range doubles. A refused read halves the range it actually asked for. When a refusal states its limit (for example "max block range 1000", "is 1000" or "of 1,000"), that limit is used directly instead of halving, and it only ever lowers the range. `get_portfolio` with `fresh: true` now answers within 540 s. If the catch-up is not finished by then but answered at least one chunk, it serves the saved balances and says "caught up to block N of M", and running it again continues from there. If no progress could be made because the connection can't read past activity, the warning says so and points to `health_check`.
- **The public Base list gains `https://base.drpc.org` as its third entry, and `health_check` probes past activity (#147).** Neither `mainnet.base.org` nor Base PublicNode serves past logs, so the catch-up could never finish once a Safe went unpolled for a few hours. `record_rpc_profile kind=public`, the starter config and the watchdog example now save `["https://mainnet.base.org", "https://base-rpc.publicnode.com", "https://base.drpc.org"]`, and `kind=public` writes every fallback in order. Its answer keeps `fallback` (the first fallback) and adds `fallbacks` (all of them). A backup connection that can't be reached when you record the profile is saved anyway, and the answer adds a plain `backup_note`. A backup that answers as another network still refuses. Saved connections are not changed.
- **`health_check` reads past activity from where each Safe's catch-up stands (#147).** For each Safe it makes one small log read starting at the first block its catch-up still needs: the saved catch-up point, or else the deploy block. The result is `machines[].past_activity`: `readable`, `refused` (a real refusal, such as archive or a range limit, seen twice) or `could_not_check` (a transport error, a rate limit or the time budget). A refused read adds a blocking `network_connection` entry, once per network, unless that Safe's balances are being kept fresh anyway. The entry says the value may be out of date and increases that need your total may wait. It names a private connection (`kind=private`) as the fix. It names `kind=public` as well only where Orbit's free list reads past activity and isn't already configured, which today means Base only.
- **`run_quick_setup` names the recovery backup when that is what it waits for (S-1).** It no longer answers "This wallet doesn't need funding right now" while the unsaved backup holds the operator step. `stopped` says to save and confirm the backup, or choose to do it later; it mentions gas only as the funding read says (needed, with the amount and address, after the backup; or already there). The answer carries `recovery_backup` while the backup holds the run, and `operator_funding` is still returned.
- **An owner batch that already exists hands back its original link and file (S-4).** The "This exact review already exists" refusal now carries the saved review's `primary_action` (the Safe app link) and `tx_builder_json` (the file to import), checked against the saved review first. `run_quick_setup` returns `primary_action` and `tx_builder_json` at the top level whenever an owner batch is prepared or already exists. `present_batch_for_signing` presents the saved original batch instead of refusing.
- **Enabling guardian protection again with the approved revision now confirms once the watchdog checks the Safe (S-5).** A funded plan used to repeat "a fresh matching watchdog cycle remains unverified" forever. The same revision now re-reads the guardian's gas and the watchdog's latest check (it signs and sends nothing) and confirms when a fresh check is seen; until then it says to try again, with a new `next` field. A replaced revision now says to read `get_protection_plan` again and use the revision it shows. A guardian that needs gas again says so in plain words, with a `next`.
- **A saved agent wallet Orbit can't unlock is named, not "activating" forever (#118).** `get_onboarding_status` adds `operator_signer.state`: `live`, `absent`, `locked` (an operator keystore is saved in the state directory but there is no passphrase file beside it, and the configured signer gives no other passphrase source) or `not_loaded`. It never reads a passphrase or asks the macOS Keychain. When it is `locked`, the owner-page wizard no longer shows "Reconnecting your agent wallet … Activating it in Orbit…" without end; it says "Orbit can't unlock your agent's saved wallet. The password file for this wallet is missing on this computer, so Orbit can't use it. Nothing was sent.", suggests restoring the file from the backup or asking the agent for help with a new wallet, and offers one "Check again". Setting the old wallets aside from the page is not offered.
- **A fresh workspace opens on setup (#119).** When Orbit lists no Safe yet (a placeholder with a zero address does not count), the owner page opens on the setup wizard, even when the setup rail can't be read yet (for example, no network chosen). It used to open on Portfolio with "Your workspace could not be read", where "Check again" never helped. A list that can't be read changes nothing; `?tab=` still wins. The "could not be read" page now also offers "Go to setup".
- **The mandate step waits on an owner only while there is a proposal to sign (#121).** With no pending global mandate proposal, `get_onboarding_status` and the owner-page rail report `mandate_signed` as not done yet (`not_done`, reason "no mandate proposal exists yet, so there is nothing to sign. …") instead of waiting on the owner, so `next` is to continue setup (the run drafts the proposal from the recorded answers). At that stop itself, the wizard no longer shows "owner approval steps remaining" or "Review and sign" with nothing to sign; it says "Next, Orbit drafts your agent's limits from your answers. There is nothing to sign yet; continue setup and you'll review them before signing." A proposal list that cannot be read leaves the step as it was.
- **`run_quick_setup` no longer asks anyone to sign a mandate that does not exist (#150).** When the run stops at the mandate step and no mandate proposal is pending (setup could not draft one), `stopped` says "No mandate is drafted yet, so there is nothing for the owner to sign." and `next` names the real step: ask the owner the four profile questions (`intent`, `allow_debt`, `intended_deposit`, `risk`), call `propose_global_mandate` with that `profile`, then `present_mandate_for_signing` and `submit_mandate_signature`, then run `run_quick_setup` again. When a proposal is already pending, `next` names `present_mandate_for_signing`. The run's own mandate line now reads "the mandate comes next: once a mandate proposal is pending, one of the Safe's new owner wallets signs it (present_mandate_for_signing)".
- **`run_quick_setup` stops at the package-access credential, with the quote and the exact next call (#155).** When setup needs package access (the package choice is still to be made, or an install needs a credential) and this Safe holds no Dialectic credential, the run reads the credential quote itself, as `get_credential_quote` does; nothing is paid. It returns `credential_step`:
  - `owner_step` in plain words, covering everything approval allows: the payment and its limit, who pays and who receives, the network fee limit, and the preparation. For example: "Approve package access for this Safe: 0.002 WETH (never more than 0.00201 WETH), paid from your agent's wallet to the package curator, plus network fees of at most 0.00011 ETH. To pay, your agent's wallet first turns 0.002 ETH into WETH and lets the payment contract take up to 0.002 WETH. It keeps 0.0005 ETH for its own network fees. Nothing is paid until you approve."
  - `quote`: price, `amount_base_units`, `purchase_cap_base_units`, `fee_cap_wei`, `wrap_wei`, `permit2_approval_base_units`, `operator_reserve_wei`, `payer`, `recipient`, `expires_at` and `revision`.
  - `next`: the exact `acquire_credential` arguments, to be used only after the owner approves.
  - `stopped` is the owner step, and `next` says to show it, then call `acquire_credential`, then run setup again.
- **What the credential step does in other cases (#155).**
  - A quote the owner already approved is not asked for again (`status: approved`; `next` continues `acquire_credential`).
  - A quote without its limits, or whose network fees couldn't be estimated, is not offered for approval (`status: quote_incomplete`, with `get_credential_quote` as next).
  - A quote that can't be read, or a network where no credential is offered, passes its own reason and next through.
  - A Safe that already holds a credential sees no change.
- **`record_rpc_profile` takes an ordered list of connection addresses (#157).** Pass `urls` instead of `url`: the first address is used first (your private one), the rest are fallbacks, saved to `[rpc_urls]` exactly in that order. Every entry must be an http(s) address and must answer as the chosen network, as a single `url` must; one that doesn't answer refuses and nothing is saved. Passing both `url` and `urls`, a blank entry, or the same address twice is refused before anything is checked, and the refusal never repeats an address. The answer's `url` is the first entry and `fallbacks` the rest. `url` alone works as before.
- **A repeated address with only a trailing slash added counts as a repeat (#157).** With `kind=private` and `urls`, no public fallback is added; the list is saved as given.

### Gas

- **Adding a network can be funded from the agent's own gas on Base, with no
  install** (#148). When `run_quick_setup` stops for gas on a new network
  and the agent's wallet on Base can cover it while keeping its own reserve,
  `next` names `prepare_gas_route` (with `to_chain`, and `safe` when known)
  and `operator_funding.gas_route_offer` carries `next_call` and
  `arguments`. The route comes from a Gas Top Up package installed on a Safe,
  or else from the signed catalog's `<curator>/gas-top-up` package, only
  under that curator's own namespace and pinned key; two trusted curators
  refuse rather than pick.
- **`prepare_gas_route` funds the agent's wallet up to what setup there
  still needs**, not only its gas floor, and accepts an optional `safe`. Its
  plan carries a `consent` object (`deliver_raw`, `max_value_raw`,
  `fee_cap_raw`, `source_reserve_kept_raw`, `recipient`) and its sentence
  names all of them. The one approval of that sentence covers the send.
- **`gas_route_offer.reason` has new values**: `route_in_flight` (with
  `plan_id`: check `get_gas_send_status`, plan nothing new),
  `no_spare_source_gas`, `not_needed`, `route_unreadable`, `route_unpriced`,
  `earlier_route_unreadable`. `spare_wei` is gone; an offer is made only when
  a plan for that need would pass.
- **Changed refusals.** "No signed route installed" is now "No signed gas
  route covers that network; nothing was sent. …". A catalog that can't be
  read says "Orbit couldn't read the signed gas route just now; nothing was
  sent. …", and a signed catalog older than one already seen is not used.
- **A small gas rise no longer needs a second approval for guardian funding (#152).** When protection is funded from the agent's wallet, `get_protection_plan` now shows `fundingCapBaseUnits`: the same five-pause reserve priced at the plan's reviewed gas ceiling (twice the plan's gas price, the ceiling the plan already used), less what the guardian holds. It also shows `approved`. After a refresh, the cap shown is still the one from the plan that was approved. If gas rises or the quote expires before the transfer is sent, `enable_guardian_protection` with the approved revision refreshes the plan and goes ahead when the new amount is within that cap, the fee budget is not higher, and gas is within the reviewed ceiling. The revision stays the same. Outside those limits nothing is sent, and the new plan is priced like any fresh plan: the answer is a new plan with a new revision, `approved: false`, and a `next` that asks for a new approval. `get_protection_plan` keeps the approved revision for a refresh within the cap too. A guardian that is already funded still confirms without a new approval. Safe top-up funding is unchanged.
- **Guardian protection no longer flaps unhealthy on small gas rises (#156, #138).** The watchdog, `verify_setup`, `get_onboarding_status`, `gas_health` and the protection plan now read one shared rule with two levels. A guardian that cannot pay for one pause (150,000 gas at the current price) is the real alert: the watchdog marks the Safe unhealthy and `guardian_funded` is `missing`, as before. A guardian that can pay for a pause but holds less than its usual reserve of five pauses stays healthy: `guardian_funded` is `ok` with a plain top-up advisory in its detail, `gas_health` adds `reserve_advisory`, and the watchdog logs the advisory once. The protection plan offers to top the guardian up to its full reserve whenever it is under it, so it no longer says `already_funded` while the guardian is short. The watchdog's unhealthy message is now "Guardian native gas reserve is insufficient: it cannot pay for one pause at the current gas price". After funding, `enable_guardian_protection` confirms once the guardian can pay for a pause, so a gas rise right after funding no longer asks for gas again.

### Package trust

- **A package installs only when the curator's pinned key signed it**
  (#158). `install_package` used to check the signature against the key
  written inside the package itself, which anyone can make. It now refuses a
  package whose curator has no pin, or whose signature is from any key other
  than the one pinned for that curator (`[packages.trusted_curators]`, else
  the key shipped with Orbit). The refusal says it "was not installed" and,
  for an unknown curator, says to add that curator's key under
  `[packages.trusted_curators]`. Nothing is written when it refuses. Orbit
  now also keeps the curator's signed copy of each package it installs.
- **Earlier installs are re-checked automatically.** A package installed by
  an earlier Orbit has no saved signed copy. The next time Orbit reads the
  package catalog anyway (`list_packages`, `get_package`, `audit_package`,
  `install_package`), it re-checks that install against the catalog's signed
  copy when the package, its version and its content are exactly the same,
  and the signature is from the pinned key. No signature from the owner, no
  change on the Safe, and never a different version or content.
- **A "needs re-check" state, with its next step.** An earlier install the
  catalog could not match exactly is shown as needing a re-check:
  `list_packages` adds `needs_recheck_on` (the Safes) on each package and a
  `needs_recheck` list, and `health_check` adds `packages_needing_recheck`
  (left out when there is none). Each entry has `state: "needs_recheck"` and
  a `message` ending in the next step: run `install_package` for that
  package on that Safe again. It needs no signature from the owner and
  changes nothing on the Safe.
- **CCTP and gas routes use only checked installs.** A CCTP send, the bridge
  check and the gas top-up route take addresses only from installs whose
  signed copy matches the pinned key; other installs are ignored. A send
  never reads the catalog to re-check: if the install it needs is waiting
  for a re-check, it refuses with the message above. Finishing or recovering
  a transfer already sent, returning gas and gas send status are not
  affected.
- **A busy package catalog is waited for, and said to be busy, not "manifest rejected" (#124).** When the catalog answers HTTP 429 (too many requests), the fetch tries again within its existing three attempts, waiting what the catalog asks (`Retry-After`, in seconds) or else the poller's backoff (1 s, then 2 s). A wait longer than the fetch's own 30 s bound is not made. If the catalog is still busy, `install_package` (and anything else that reads one package) answers "<package> was not installed: the package catalog is busy right now (too many requests). This is temporary and says nothing about the package; try again in about N seconds (or: in a minute). Nothing was changed." instead of "manifest rejected … the catalog host is untrusted". In `list_packages`, such an entry carries `busy: true`. A catalog that is busy when its index is read says the same words after "catalog unavailable".
- **One busy package stops the catalog read from waiting again (#124).** Once one package's manifest is still busy after its retries, the rest of the catalog's packages aren't requested in that read; they are marked `busy: true` with the same words. A busy catalog therefore adds at most one package's waits to a tool call.

### Owner page

- **A permission update waiting for the owner shows in Pending changes (#133).** When compose_root's reviewed update for a Safe that is already set up waits for the owner, `get_onboarding_status` adds `batch_prerequisites.root_update` (`state: "waiting"`, `reviewed_batch`, `primary_action`, `tx_builder_json`), taken from the saved review and checked against it; nothing is rebuilt, and a missing or mismatched review adds nothing. The owner page's Pending changes shows "A permission update is waiting for you." with "Open Safe app" (only for a plain https link) and "Download the file", and says to import it in the Safe app's Transaction Builder. While it waits, the Settings header offers "Review pending change" (opening Pending changes) instead of "Resume setup".

### Agent tools

- **`execute_action` takes the `sim_receipt` object as `simulate_action` returns it (#160).** `sim_receipt` may be the whole object (`{id, issued_block, valid_for_s}`) or its `id` string; the schema says both. Any other shape is refused with "sim_receipt must be the receipt from simulate_action: pass its `sim_receipt` object as returned, or its `sim_receipt.id` string" instead of "invalid type: map, expected a string". The receipt is checked exactly as before.

### Hyperliquid perps

- **New tool `prepare_perp_order` (write build) prepares a perp order, so
  agents no longer hand-encode `limit_px` and `sz` (#161).** It takes the
  Safe, the market (its coin such as `BTC`, its package label or its
  position id), `side` (`buy`/`sell`, also `long`/`short`), the size in coins
  (`size`) or US dollars (`size_usd`), and `order_type`: `limit` with
  `limit_price`, or `market` with `slippage_bps`. Optional: `reduce_only`,
  `tif` (`gtc`, the limit default; `ioc`; `alo`), `close_position` and
  `slot` (0, 1 or 2; usually left out). It answers `ready`, `state: "prepared"`,
  `in_words`, `sent: false`, the exact `call` (a `harvest` of the package's
  `place_limit_order` or `close_position` action), `market`, `order` and
  `next`. It sends nothing: pass `call` unchanged to `simulate_action` and
  `execute_action`, which check it exactly as before.
- **Each order gets a free order slot, and the answer names it.** In the
  package's template the slot is the order's client id on Hyperliquid
  ("CLOID", the market and the slot), and the package's `cancel_order` and
  Orbit's fill tracking find the order by it. Orbit reads the Safe's open
  orders and its own recorded orders on that market, picks the lowest slot
  none of them holds, and returns it as `order.slot` (with `order.cloid`). A
  slot given that an open order holds is refused (`slot_in_use`); with all
  three held, the answer is `slots_full`. If the open orders can't be read,
  nothing is prepared (`busy`). An order Orbit sent within the last 60
  seconds that Hyperliquid doesn't know yet still holds its slot
  (Hyperliquid's processing delay); an older unknown one frees it. A
  prepared order reserves nothing, so `next` says to send it (or drop it)
  before preparing another order on the same market.
- **Only the reviewed template counts.** Markets come only from the
  `dialectic/hyperliquid-perps` package authored against a reviewed
  integrations source and signed by a pinned curator (the same pin rule as
  package installs). Other packages' perp actions are not used.
- **Encoding follows that template only.** The price goes
  in as six decimals and the size in lots of the market's `szDecimals`
  (0.00014 BTC at 81,500 is `sz` "14" and `limit_px` "81500000000"). The
  package's `sz_scale_factor` must equal `10^(8 - szDecimals)` as Hyperliquid
  reports it now, or the market is refused ("describe … differently").
- **Rounding never works against you, and is said.** Size rounds down to the
  market's step; a buy's limit rounds down and a sell's up onto Hyperliquid's
  price grid (five significant figures, at most `6 - szDecimals` decimals).
  A dollar size is divided by the limit price, or by the current price for a
  market order. Each rounding adds a sentence to `in_words`.
- **Market orders need a slippage from the user.** `slippage_bps` is
  required; without it the order is refused (`no_slippage`): Orbit picks
  none and does not use a package's stop-loss allowance. A market order is
  always `ioc`; its bound is the current price moved by that allowance, and
  `in_words` says the bound does not move if the price does. A buy sized in
  dollars is sized at that bound, so it never spends more than asked.
- **A limit through the market says so.** When a buy's limit is above the
  current price (or a sell's below), `in_words` adds one sentence naming the
  current price and that it fills right away (or, post-only, that
  Hyperliquid will refuse it).
- **Closes.** `close_position: true` reads the open position, uses the
  opposite side and, without a size, the whole position, as the package's
  reduce-only IOC close. A size above the position, a side that would add to
  it, or a `tif` other than `ioc` is refused.
- **Refusals are plain sentences ending "Nothing was prepared."**, with a
  `state`: `wrong_chain`, `market_not_covered`, `market_mismatch`,
  `delisted`, `busy`, `no_side`, `no_size`, `two_sizes`, `bad_amount`,
  `no_price`, `bad_price`, `mixed_order_type`, `no_slippage`,
  `bad_slippage`, `bad_tif`, `below_step`, `below_minimum` (an opening order
  under the 10 USDC minimum the execution gate already applies, with the
  smallest size that clears it), `too_large`, `no_position`,
  `position_unreadable`, `wrong_side`, `larger_than_position`,
  `not_allowed`, `bad_slot`, `slot_in_use`, `slots_full`.
- **`in_words` comes from the simulation's own decoder.** The order the
  template makes from `call` is decoded and restated exactly as a simulation
  of it reads ("Buy 0.00014 BTC (up to 11.41 USDC) at up to 81,500 USDC
  each. It stays open until it fills or is cancelled."), without the
  verdict line, which only a simulation gives.
- **Hyperliquid funding actions are named in plain words in `in_words`.**
  `deposit_usdc_for_perp`, `withdraw_usdc_to_evm`, `transfer_usdc_spot_to_perp`
  and `transfer_usdc_perp_to_spot` no longer read "Run a package action
  (unverified name)"; they read, for example, "Move USDC from your Safe to
  your Hyperliquid trading account: your Safe sends 50 USDC." The words are
  Orbit's own; the package label is not shown. They are used only when the
  action is in the pinned, reviewed `dialectic/hyperliquid-perps` package
  (same pin rule as package installs); the same name from any other package
  still reads "Run a package action (unverified name)".

### Owner approvals

- **"What this approval covers" names every package, or says it can't (#131).** A position two packages both declare is kept once in the composition, under one package's name, so a package whose positions were all shared (BTC Yield next to Borrow, seen live) was missing from `approval_scope`. The composition now keeps every package that declares a position (`also_from` in the saved composition), and `approval_scope` lists each of them, in `compose_root` and in the checkout review. A package newly declaring a position the root already had is listed too. When an added or changed position belongs to no package and to no address you added, no partial list is shown: `approval_scope` is empty and `approval_scope_note` (now also on `compose_root`) says how many positions change, how many couldn't be described, and to review the details before approving.
- **Repeated settings say how many calls they stand for (#131).** `authority_changes` still says each kind of change once, but a sentence that covers several calls now ends with the count, for example "Changes a risk limit for your agent (2 changes)."
- **Perp market reviews say where leverage is limited, and never claim a limit that doesn't exist (#131).** `save_perp_markets` and `confirm_perp_markets` return `leverage`, and the `approval_scope` sentence for a package that binds perp markets ends with the same words. "These markets don't set any leverage." is followed by one of: the limit your global mandate applies ("The only limit is your perp leverage limit: up to 3× the equity of your trading account", or your group leverage limit when that is the one that covers perps); "Your mandate allows no perpetual positions."; "Your mandate sets no leverage limit, so leverage is not limited right now." (a per-chain mandate, or a global one with neither limit); "Your agent can't trade until you approve a mandate, and only a mandate can limit leverage."; or, in the read-only build, that the limit couldn't be read there. Whether a package binds markets, and the package names in these sentences, are read from the curator-signed copy Orbit verified (#158); a package whose copy can't be checked gets the leverage sentence if it looks like a market package.
- **The first update after upgrading may list a package again (#131).** A composition saved before 0.1.2-rc.2 doesn't record which packages share a position, so the first `compose_root` after the upgrade can list a package that shares positions as newly approved. This over-states what is new, never under-states it, and happens once.
- **The owner page shows what a permission update covers before you download it (#131).** The permission update the owner page prepares (for example after choosing Hyperliquid markets) now shows "What this approval covers" with every sentence from `approval_scope`, or `approval_scope_note` when no complete list can be given, next to "Download owner batch". The market review shows where leverage is limited.
- **The Safe nonce is shown next to `safe_tx_hash` (#137).** The nonce is part of what the owner signs, and the simplest check that nothing else ran first. `compose_root` and `generate_onboarding_batch` now return `safe_nonce` beside `reviewed_batch`, read from the saved review of that exact batch; `run_quick_setup` returns it beside `primary_action` and `tx_builder_json`; the "This exact review already exists" refusal carries it; and the checkout proposal status carries `safe_nonce` beside its `safe_tx_hash`. `reviewed_batch` itself is unchanged, so it can still be passed back as is. Owner-change, Core HYPE and Hyperliquid signer batches already showed `nonce`, and `get_reviewed_batch_status` already showed `reviewed_nonce`. The Transaction Builder file has no nonce field and is unchanged. On the owner page, the setup review and the permission update say "In your Safe app this is transaction #N."

### Package access and billing

- **A paid package refused for its plan names the plan and the call that gets it (#151).** `install_package` for a package whose signed manifest declares `access.min_tier` (`basic` or `pro`) now says "`<package>` was not installed — it needs the pro plan … call present_subscription_quote with tier=pro for safe `<safe>` and show the owner the quote", with `data.code: "plan_required"`, `min_tier` and `next: {tool: "present_subscription_quote", args: {safe, tier}}`. A package with no declared plan keeps the earlier refusal. `run_quick_setup` makes this its stop: `stopped` says the plan could not be confirmed for this Safe (the same stop also covers an issuer that could not be reached, not only a Safe that truly lacks the plan), `stopped_code` is `plan_required`, `next` reads `get_billing_status` first — so a plan already in force is not paid for a second time — before naming `present_subscription_quote` with the tier, and the corridor's package entry carries `plan_required`.
- **`get_billing_status` no longer says "nothing to pay" while a package needs a higher plan (#151).** When a curator was actually read and the plan is free (or a curator grant) while a package installed on the Safe, or selected for its network's setup, declares a higher `min_tier`, `status_line` reads "You're on the free plan, and a package you chose needs the pro plan. Your agent can show you its price." (or "Your access is provided by the curator, and …"). With no feed-bearing package installed to read billing from at all, it makes no claim about the current plan: "A package you chose needs the pro plan. Your agent can show you its price." The curator entry and the top level carry `plan_needed` (`tier`, `packages`, `next` naming `present_subscription_quote` with the tier, and `next_action`). A selected package not installed yet is read from the signed catalog on person-facing reads only; if the catalog can't be read it is left out.
- **`present_subscription_quote` does not stage a quote while the relevant curator's billing read is unconfirmed (#151).** Before staging (a specific tier was asked for), it rereads billing for the quote's curator; a read that just refused the key or did not answer — as opposed to a definite "no plan" — refuses with `code: "billing_unconfirmed"` and `next: "get_billing_status"`, so an owner already on the plan is not quoted and does not pay for it a second time during a curator outage.

### Tool calls

- **A call a tool can't read never shows the parser's own error (#130).** Missing and unknown fields were already named together (`code: "missing_or_unknown_fields"`). A value in the wrong form now reads "Nothing was done. A value in this call isn't in a form this tool takes: got string "100" where it takes u64. The tool's description and schema list each field and its form." (or "`aggressive` isn't one of the accepted values (…)"), with `data.code: "value_not_readable"`, instead of "failed to deserialize parameters: …". This holds for MCP calls, the owner page's console calls and the shell. From the shell (`orbit-mcp <tool>` or `orbit-mcp call <tool>`), either refusal is followed by the tool's generated usage, the same text `orbit-mcp <tool> --help` prints; for example, `orbit-mcp get_add_chain_context` with no arguments lists `source_safe`, `expected_source_safe`, `expected_source_chain_id`, `destination_chain` and `return_to`.

## 0.1.2-rc.1 (2026-10-17)

Entries are grouped by area; each names what an agent or script must re-learn.

### Check these before you update

- **Your portfolio value now includes Hyperliquid.** `nav.amount` is the
  whole portfolio, perps and spot together, the same way the whole-fleet
  answer already worked. Scripts that want the EVM-only figure should read
  `nav.evm_amount` instead. The old `nav_scope` field is gone.
- **`amount` always means token units, never base units.** "50" is 50 whole
  USDC, not 50 raw units. Use `amount_raw` (or the matching
  `min_output_raw`) when you need base units; older fields keep their exact
  old meaning.
- **A refusal no longer starts with the word "config:".** Match on the
  plain sentence instead; the reason code is still in the structured part
  of the answer.
- **`simulate_action`'s plain-words summary comes first.** `in_words` and
  `restatement_verdict` lead the answer; `ready_to_execute` and `next` keep
  their old values but now come right after, ahead of everything else.
- **An action Orbit genuinely can't put a price on now counts toward your
  Safe's pause limit**, the same as a loss would.
- **A silent or rate-limited network provider no longer pauses your Safe
  by itself; it shows the network as unhealthy and alerts you instead.**

### Perps and stop-loss

- **Perps under a US-dollar mandate are priced through Hyperliquid's own
  signed price for USDC (Hyperliquid package 0.1.5 and later), read at the
  order's moment.** Before that package, a Safe whose limits count in
  HyperEVM USDC keeps trading 1:1; a US-dollar mandate is refused in plain
  words that name the fix — update the package, or approve the pending
  price setting. Reduce-only orders and closes are never blocked (#70,
  #26).
- **Every price source for that conversion, including Orbit's own built-in
  one, is checked on chain before it is trusted; a mismatch refuses the
  order rather than risk a wrong price (#70).**
- **Two HyperEVM Safes under one mandate can both trade perps.** The other
  Safe's Hyperliquid account is counted too — its value in the total, and
  its posted margin and open orders toward the shared limit. The leverage
  limit itself still applies to each Safe's own account (#97).
- **Perp-leverage refusals are now in plain words**, with no technical
  figures or internal numbers (#97).
- **Open orders are read together with whether they are a stop or
  take-profit.** A stop or take-profit that isn't reduce-only counts
  toward your limits at whichever is higher, its trigger price or its
  limit price; an order whose type can't be told apart is refused rather
  than undercounted (#97, #107).
- **Stop-loss and take-profit orders can now be placed and cancelled
  directly.** `protect_position` and `cancel_protection` place and cancel
  reduce-only trigger orders on a HyperEVM Safe's Hyperliquid position
  using Orbit's own registered signer, with no wallet prompt. Side and
  size always come from your current position; a trigger that has already
  crossed is refused ("use close instead"). Needs Hyperliquid package
  0.1.6, and works on any market that package covers and your Safe's
  permissions include (#111).
- **Leftover stop-loss and take-profit orders are cancelled once their
  position is closed.** After any action Orbit runs on a HyperEVM Safe,
  it checks the Safe's Hyperliquid positions; on a market that is now
  flat, it cancels only the protective orders Orbit itself placed and
  writes one plain line saying so. A partial reduce cancels nothing, and
  if the position can't be read Orbit leaves the orders and says so. A
  close made outside Orbit is cleaned up the next time Orbit acts for
  that Safe (#111).

### Seeing your money (value, open orders, billing)

- **A single Safe's portfolio value now includes Hyperliquid, the same way
  the whole-fleet view already did.** `nav.amount` is the whole portfolio;
  `nav.evm_amount` is EVM-only. `nav.partial` and a plain `value_note` say
  when part of the figure is missing or estimated, and
  `nav.core_included` is false when Hyperliquid couldn't be read. The old
  `nav_scope` field is removed. Nothing about how your limits are enforced
  changes — that still uses the EVM figure only (#104). In the whole-fleet
  answer, each row of `global.nav.per_safe` now carries the same `nav` as
  that Safe's own entry (Hyperliquid included), with the EVM-only figure
  beside it as `evm_nav`.
- **A saved balance reading that is getting old is read again
  automatically** when you ask for your portfolio or balances, within the
  usual time budget, with every Safe in a fleet checked at once. If the
  fresh read fails or runs out of time, you're shown the saved reading
  with a "last saved balances" note (#105).
- **Your billing status now leads with one plain line that the rest of the
  answer always agrees with** — for example "Paid until …", "Your plan
  ended on …; access continues until …. Renew to keep it.", or "Payment
  received, still being confirmed; nothing to do." It also warns when the
  Safe that pays your renewal doesn't hold enough to cover it, and
  renewing now refuses up front rather than starting a payment it can't
  finish (#108). `renewal.next` follows that line: when the paying Safe is
  short it says to ask the owner to add funds, and when the first automatic
  renewal after updating still needs the owner's approval it says to ask
  the owner instead of naming `renew_subscription`. A `needs_owner` answer
  from `renew_subscription` also carries `funds` when the Safe is short.
  While the first automatic renewal after updating still needs the
  owner's approval, the status line says so ("This renewal needs your
  approval.") instead of "it renews automatically".
- **Your Hyperliquid account settings now show your open orders in plain
  words** — including stop and take-profit orders, and for every
  sub-account, not just the main one — and flag when a wallet other than
  your own or Orbit's can trade that account outside your limits, telling
  you to remove it at Hyperliquid. Placing or cancelling those orders from
  here is not part of this release (#107, #111).

### Setup guidance

- **Adding a package after setup now points at the path that works.** On a
  Safe that already has permissions, `compose_root.next` says to hand the
  owner compose_root's own reviewed batch (import it under owner export, or
  `propose_reviewed_batch`), then `finalize_root_update`, then
  `verify_setup`. It no longer sends you to `generate_onboarding_batch`,
  whose separate batch made the reviewed one stale, or to
  `run_quick_setup`, which refuses a permission update.
  `generate_onboarding_batch.next` on such a Safe says the same when a
  reviewed update is waiting. Once the first setup is complete,
  `get_onboarding_status.next` (and `batch_prerequisites.next`) follow the
  same path and never name `generate_onboarding_batch` or `run_quick_setup`;
  while a reviewed update waits, `batch_prerequisites.can_generate` is
  false. When the positions need a mandate and none is proposed yet,
  `compose_root.next` names `propose_global_mandate` first. First setup,
  including its `run_quick_setup` activation step, is unchanged.
- **`get_first_action` agrees with what a swap is actually allowed to do.**
  A guardian without gas or a watchdog that isn't running no longer makes
  it say "not ready", because `execute_action` does not wait for the
  emergency stop. Those steps are listed under `protection` as still to
  finish. Any other open setup check, or a Safe with no permissions yet,
  still reads as not ready.
- **`run_quick_setup.next` names the step that is actually left.** When the
  run already installed, composed and prepared the owner batch, it says the
  batch waits for the owner instead of listing those steps again.

### Previews and inputs

- **A preview now leads with a one-line verdict and the action restated in
  plain words** — token amounts and symbols, side, leverage, and a dollar
  value only when one could be priced — before anything else. The fields
  that say whether it's ready to go through keep their old meaning and now
  come right after (`in_words`, `restatement_verdict`, `ready_to_execute`,
  `next`) (#106).
- **A name that didn't come from Orbit itself — a token symbol, a
  package's own label, a chain name — is only shown when it's short and
  plain.** Anything else is shown as a shortened address or "(unverified
  name)", so it can never be used to fake part of the preview (#106).
- **A swap quote now checks whether your Safe actually holds enough of the
  token you're sending.** Too little and it says so in plain words and
  won't run; if the balance can't be read, nothing is blocked, but the
  preview notes it (`balance_note`) (#109).
- **Amounts follow one rule everywhere: `amount` is token units (so "50"
  means 50 whole USDC), `amount_raw` is base units.** This applies to
  swaps and bridges (`amount`/`amount_raw`, `min_output`/`min_output_raw`).
  Older fields keep their exact old meaning, and giving two amounts for
  the same value in one call is refused (#110).
- **A token can be named by its symbol** when exactly one of your Safe's
  tokens on that chain has it; otherwise the refusal lists which tokens it
  could have meant. It is never guessed (#110).

### Protection (loss check, watchdog)

- **Selling, closing, or withdrawing from a vault or a lending position no
  longer reads as a loss.** The shares or receipt tokens you hand back on
  the way out are recognized for what they are, not counted as money
  leaving on top of the exit itself.
- **A deposit is no longer held up just because an extra, unpriced token
  came back as change or a reward.** Orbit still fails closed the other
  way: on a withdrawal, anything it can't tell left the Safe still holds
  the position rather than being counted as nothing.
- **A slow or rate-limited network provider never pauses your Safe.**
  Orbit shows that network as unhealthy and keeps alerting you — "Orbit
  can't check this network right now; protection is not confirmed" —
  until the connection answers again; nothing is missed while it waits.
- **An action Orbit genuinely can't put a price on still counts toward
  your Safe's pause limit**, the same as a real loss would — unlike a
  network that has merely gone quiet, a loss can never hide behind "we
  don't know."
- **A pause is never delayed.** Orbit pauses the Safe in the same check
  where it sees the loss, and no other Safe waits behind it.
- **A hold that only you can lift now says so**, separately from one that
  clears itself once Orbit can check again, and from one that means the
  action didn't match what Orbit expected.
- `health_check` still says, per Safe, how many deposits or withdrawals
  Orbit has not yet been able to check for loss.
- Resetting the position index still also forgets events from a
  reorganized block.

### Failure reasons

- **A call that can't be understood is refused once, naming every field
  that's missing and every one it didn't recognize**, the same way
  whether it came in over the usual connection or through the owner page
  (#110).
- **A refusal no longer starts with the word "config:".** It now reads as
  a plain sentence; the reason code behind it is still available to
  whatever is reading the structured answer, just not shown in the words
  themselves (#92).
- **When a step is refused by the underlying package — for example a
  withdrawal — Orbit now explains why using only the words that package
  itself wrote for that failure**, naming the package when the reason is
  specific to it. If no reason was declared at all, Orbit says so plainly
  instead of showing a raw technical error (`failed_step_refused`). This
  also works when the step failed inside your Safe's module call: the
  reason comes from the contract that actually refused (#87, #101).

### Owner page

- A few more agent-facing messages, including the setup wizard's own, no
  longer tell you to run a terminal command yourself; they say to ask
  your assistant to open the owner page again instead (#93).
- The owner page no longer checks for your last setup request before an
  add-chain destination Safe is named. This used to show a loading error
  when the target chain already had a configured Safe.
- Saving a new network connection for a chain that already has your Safe
  set up no longer overwrites a different chain's onboarding progress
  that was waiting to be saved. Recording the same chain, or a first-time
  setup, still saves exactly as before.
- When a wallet adds the HyperEVM network through the owner page, it's
  now offered a steadier public connection instead of one that can be
  rate-limited.

## 0.1.1 (2026-10-14)

Stable release of 0.1.1-rc.3. No behaviour changes since that release candidate; the sections below are the full 0.1.1 change list.

## 0.1.1-rc.3 (2026-10-12)

- **The watchdog no longer stops checking a network after a vault deposit or withdrawal (#98).** When a vault's own shares have no price of their own, they count as part of your position rather than money moving. This applies only to a deposit or withdrawal sent the usual way and checked against the value just before it. Anything else moving in or out of your Safe that can't be valued still means the watchdog reports that it could not finish checking that network, as before.
- Signing: stable 0.1.1 keeps the signing page at `https://orbit-landing-preview.vercel.app/sign`. A move to an orbit.dialectic.com address is postponed to a later release.
- **New HyperEVM setups use PublicNode as the backup network connection (#100).** The official HyperEVM address only answers about the newest block and limits how often it can be asked, so some checks Orbit makes could not be answered there. New setups now save `https://hyperliquid-rpc.publicnode.com` instead, both as the backup behind a private connection and as the public choice. Connections you already saved are not changed.
- **Changing the network connection of a network that already has your Safe no longer asks for setup details (#99).** `record_rpc_profile` needs only `chain`, `kind` and `url` when a Safe is configured on that network, even if setup progress is saved there. Only the address changes: saved setup answers, steps and progress stay exactly as they were. The answer says the new connection is active (and, if setup progress is saved, that it is kept) and suggests no setup step; when a running watchdog still uses the previous connection, it says so (`watchdog_restart_required`) and points to `restart_watchdog`. The address is still checked against the network before anything is saved, the config is still backed up, and Orbit still reloads it. A setup scope that names that Safe exactly is still accepted; networks with no configured Safe yet keep the setup scope rules unchanged.

## 0.1.1-rc.2 (2026-10-12)

- **Owner page: Perp markets can read the Hyperliquid signer and account settings (#79).** `get_hyperliquid_signer_status`, `prepare_hyperliquid_signer`, `get_hyperliquid_account_settings`, `present_hyperliquid_account_action` and `submit_hyperliquid_account_signature` are now console actions (token-gated, same-origin, the tool's own gates and JSON). They were never registered, so the panel showed "couldn't be prepared" / "settings could not be read" from a 404 on every open. A test now fails if the page calls a console action that is not registered.
- Agent-facing setup text (`open_owner_wizard` description, the chat-surface instruction) now says the page opens "on the computer where Orbit runs" and the user may not be there, so offer to continue in chat first (#88).
- Owner page: a signed-out visitor is told "This page needs a fresh link. Ask your agent to open your owner page again." instead of a terminal command (#88).
- Owner page: when the loss check has put a Safe or a position on hold, a quiet line says what is held (paused until a check succeeds, or waiting for you to lift it) and one "Lift the hold" button runs the existing token-gated owner reset, which lifts only the holds and never the loss observations; nothing is shown when nothing is held. `/api/pending` gains a read-only `breaker_holds` field (#81).
- **Retrying a finished action with the same key returns the original result, even after the simulation expired (#85).** The key is looked up first, before the simulation receipt is checked. A send that may still be in flight answers with the in-flight message, not "simulation required". A practice-run result never answers a live retry. A key reused for a different action (a different request, or another Safe) is refused with "already used for a different action"; rows from before this release carry no request record and are still answered as before.

- **Simulating a subscription approval now uses the same price-quote check as sending it (#84).** `ready_to_execute` is false, with a plain reason, when the quote behind the approval has expired, has changed, or is not confirmed; a confirmed quote (including the auto-renewal's) stays ready. `execute_subscription_approval` checks the quote before the slow simulation. The messages now say "expired" and "changed" separately, in plain words, with no field names. `prepare_subscription_approval` and `get_subscription_approval` show `quote_window` (`expires_at`, `valid_for_s`) so the quote can be presented again before it runs out. The 15-minute window still starts when the price is shown.
- **One chain's watchdog problem no longer blocks readiness on the others
  (#82).** One watchdog process can cover several Safes. It now records the
  list of scopes it polled successfully in each cycle, and a scope is ready only
  when it is on that list; a scope that was not polled is never assumed
  healthy. A guardian gas shortfall on one chain leaves the other chains ready.
  The overall health stays not green while any scope has a problem, and a
  process-level failure (such as a config reload) marks every scope not ready.
  A `cycle.json` written before this change falls back to the whole-cycle rule.

- **The watchdog's event scan no longer sticks on a provider's block-range
  limit (#83).** The scan reads from the saved position to the head in chunks:
  the first ask is the whole span and a refused ask halves it (down to the
  indexer's 10-block floor), and the position advances and is saved after each
  chunk. A "query exceeds max block range" answer is never read as the RPC being
  behind its head, whatever error code carries it. One poll makes at most the
  same number of log reads as the owner-review history read (500) and carries on
  next poll; until the scan reaches the head (apart from a one-block
  logs-backend lag) the scope reports "catching up" and is not vouched for. The scan now runs before the guardian gas check, so an underfunded
  guardian keeps its position current; it still reports not healthy, and no
  detection, pause or rebroadcast happens until it is funded.

- **The watchdog no longer reads a market move between two actions as a loss
  (#90).** Each deposit or withdrawal is measured against the position's value
  at the block just before its own transaction (read with that transaction's
  own valuation, as the operator that sent it), not against the last value the
  watchdog saw. A price move between actions no longer counts toward a pause,
  and a real loss at the transaction is no longer hidden by a price rise. The
  first action seen on a position is now measured too, and a second action on
  the same position in the same block starts from the first one's value.
  Anything Orbit never sends fails closed: a transaction not sent directly to
  the module, a batched call, accounting for another position, several
  position events in one transaction, or a sender that is not an operator is
  checked against the last value seen (one observation per transaction,
  "anomalous"), alerted, and the scope is not vouched for while it is in the
  window; a run of real losses still trips. A position the watchdog has never
  seen is counted from its own new value, so it can't hide a loss elsewhere in
  the transaction. A value read that gets no answer (rate limit, timeout) is read
  again next poll before the scan moves past it. State the node says it can't
  serve is read again on later polls; if it stays unreadable for 5 polls (the
  watchdog's existing lag tolerance) the action is checked against the last
  value seen ("fallback"). An action measured late is counted at the time it
  is measured, so it still falls in the current window. Nothing is recorded as
  zero loss. A first deposit into an empty position reads as zero before it
  (checked on practice forks), so it is measured normally. The cycle's error lists these from the current window. The module's
  own loss limits are used; no new number. Known limit, unchanged: flows are
  read from ERC-20 transfers, so native-currency flows are not seen.
### Relay gas route

- **After a gas top-up is sent, readbacks show what was sent.** `send_prepared_gas`
    and `get_gas_send_status` now say "Sent X of the agent's gas, asking Relay to
    deliver Y (you approved up to Z)" from the sent quote and transaction, and add
    `sent_value_raw` / `sent_amount_out_raw`. The plan's figures are labelled
    `reviewed_amount_out_raw` / `reviewed_max_value_raw` once sent. Unsent plans
    and their approval sentence are unchanged. (#86)

- **The approved Relay ceiling now allows a 1% price rise.** The "up to" figure in
    the gas top-up approval is Relay's quote x 1.01 (`RELAY_PRICE_TOLERANCE_BPS =
    100`, rounded up), so a tiny price move between approval and sending no longer
    forces approving again. 100 bps is an owner-chosen product constant, not
    derived from Relay, a package or a protocol. The payer's own reserve is checked
    against the ceiling; a payer that can afford only the exact quote keeps the
    exact ceiling instead of being refused. A rise above the ceiling still refuses
    and asks again. Plans prepared on rc.1 keep the exact ceiling. (#86)
- **Testing guide: stable install, candidate steps apart.** (#39) The
  Install section names the current stable version and sends release-candidate
  testers to "Trying a release candidate"; a release check keeps any
  candidate version out of Install. A new line says to reconnect Orbit if the
  agent reports a missing tool.
- **Signing links are always pasted in chat, complete.** (#88)
  `present_mandate_for_signing` and `present_proposer_registration` return a
  plain-text `signing_link`, a ready-to-relay `tell_the_user` sentence that
  contains it, and a `next` saying to paste it whole, including everything
  after the `#`, never as Markdown and never as just the page address. The
  setup-page (wizard) mode offers the same link first; the setup page is the
  alternative for someone at the computer where Orbit runs. The setup page's
  own link, which carries the owner token, is still never pasted. Its wording
  now says it opened "on the computer where Orbit runs", and approval hints
  name `record_review_outcome` first.
### Hyperliquid and gas

- **Perp increases are checked against your limits instead of always being
  refused (#89).** In rc.1 every order that opened or grew a Hyperliquid perp
  was refused (`global.core_exposure.unverifiable`) under any mandate with a
  concentration, protocol-concentration or chain-allocation limit, which every
  preset has. Now:
  - Total value includes the Hyperliquid perp account's value, read fresh at
    the order's pinned HyperEVM block (the same read the perp leverage limit
    uses). It is counted once: Core is never in a stored portfolio snapshot.
  - An open perp position counts toward the per-position AND per-protocol
    limits by its **posted margin** (position exposure ÷ its leverage setting;
    resting orders on other markets at full notional). The perp leverage limit
    still applies, separately and unchanged; group leverage does not apply to
    perp orders (unchanged).
  - The Hyperliquid account is **not** counted in HyperEVM's share for a
    per-network (chain allocation) limit.
  - Refused with "Your last transaction on Hyperliquid's network is still
    settling … Try again shortly." while any transaction this Safe sent
    through Orbit is not yet behind both the portfolio snapshot and the
    Hyperliquid read, its outcome is still unknown, or the snapshot is newer
    than the Hyperliquid read. A transaction reconciled to success later now
    keeps its receipt block, so it settles instead of blocking.
  - Still refused (`global.core_exposure.unverifiable`, with the cause as a
    `global.core_exposure.cause:*` token and its own plain sentence and fix)
    when the account can't be established: a stale or changed read, a negative
    account value, isolated margin, positions on another Hyperliquid perp
    market (DEX) Orbit can't value, or another Safe under the same limits
    holding Hyperliquid perps (its margin would be missing from the protocol
    total).
  - A mandate with a group leverage limit but no perp leverage limit now uses
    the group leverage limit as the perp leverage limit (same comparison:
    gross open notional ÷ verified Hyperliquid equity; owner decision D7, no
    new signature). The refusal names it ("… above the 2.00× bound of your
    group leverage limit (used for perps because your mandate sets no perp
    leverage limit)") and `rules_evaluated` records
    `global.caps.max_perp_leverage.from_group_leverage`. With neither limit,
    perps carry no leverage limit, as in rc.1.
  - A market never traded may read leverage 0; its margin then counts at full
    notional. Core spot outside unified mode is not counted (an undercount,
    which only tightens limits).
  - A breach is refused in numbers: "This order would put X of margin into
    this position, N% of your total value of T … Your limit is L%."
  - Closes, reductions and reduce-only orders are unaffected. No new signature
    and no new threshold; the mandate you signed is now evaluated.

- **Hyperliquid account settings and signer status now agree (#79).** Both
  use one rule: a signer counts when Hyperliquid lists it, its registration has
  not lapsed, and it is a Safe owner wallet or Orbit's own operator wallet.
  `get_hyperliquid_account_settings` reports `signer_state: registered` for an
  operator-only registration and adds `orbit_signer_state`, `orbit_signer` and
  `signer_summary`; `signers` still lists owner wallets only. A lapsed
  registration reads `expired` in `get_hyperliquid_signer_status` too (it used
  to read `registered`), and the local stop switch reads `stopped` on both. An
  agent that is neither an owner nor Orbit's operator no longer counts as
  registered in signer status.

- **A confirmed Hyperliquid account change no longer stays in "incomplete
  operations" (#80).** Leverage and margin changes are now recorded with the
  ledger's own status words: a change read back is `executed` (closed), one
  sent but not read back is `pending` (`inform`, reason
  `account_change_not_read_back`), and a refused one is `precondition_missing`
  (it did not happen; stays visible). Rows written by 0.1.0 and rc.1 under
  `confirmed`, `submitted` and `rejected` are mapped once when the store opens
  (idempotent). A guard test fails if any recorded status is not a known one.
  A pending leverage or mode change closes as `executed` the next time
  `get_hyperliquid_account_settings` shows the requested setting for its
  market (that read now also updates the ledger). Margin add/remove changes
  stay `pending`.
- **Known positions are no longer always empty (#81).** `list_known_positions`
  now shows each position with the latest value Orbit has recorded for it:
  `last_value` in raw accounting-currency units (`last_value_unit` says so),
  plus `value` and `currency` when the latest portfolio read knows the scale.
  A fully exited position is left out, and a position with no recorded
  activity is absent, not zero; an empty list says so in `evm_positions_note`.
  `last_seen_unix` is omitted when the chain did not report a block time.
- **The loss check on deposits and withdrawals now runs (#81).** It had never
  recorded anything, because its starting value was always missing. Each
  deposit or withdrawal, including the first into a position, is now measured
  against the position's value just before that transaction (the module's own
  valuation at the previous block, or, if that cannot be read, the simulation
  of the same call while its receipt still covers that block), the Safe's
  token flows as the executed transaction's receipt records them (cross-checked
  against what the Safe's balances, native coin included, did over that
  block: the block's other transfers to or from the Safe, such as the owner
  sending in the same block, are accounted for from their own records, and
  any token drop still unexplained is priced at the transaction's block and
  counted as loss, so a rounding difference of a few smallest units costs
  nothing and never holds), and the module's own loss limits (`maxPositionIncreaseLossBps` /
  `maxPositionDecreaseLossBps`); no new Orbit number. A price move between two
  actions is not counted as a loss, a price rise cannot hide one, and a loss is
  never computed from missing flow data. Practice-fork tests with the module's
  limits at 50 bps and ±1.5% price moves (a vault deposit and withdrawal, a
  lending supply and withdrawal) measured no bleeding and no trip; a vault
  keeping 0.4% of each deposit tripped the breaker after three deposits.
- **An action that cannot be checked for loss puts its position on hold
  (#81).** It is recorded as unmeasured, never skipped. Adding to that
  position is then refused (`circuit_breaker.unmeasured`, also listed in the
  status warnings); withdrawals are never held, and an unmeasured action never
  counts toward a trip. What lifts the hold:
  - when the check failed for a passing reason (the value before, the
    transaction or its receipt could not be read, a flow could not be
    priced): Orbit retries the check before each new action and lifts the
    hold once it succeeds; the retry reads everything as of the transaction's
    block (never today's prices), and the result is counted at the time it is
    found, so a loss found late still counts toward a trip. A checked
    withdrawal from that position in a later block, or the Safe owner
    resetting the loss check, also lifts it;
  - when the Safe's native coin fell in that block with no record of where
    it went, or a token left it beyond every recorded transfer and could not
    be priced: Orbit retries the check the same way, and only a successful
    retry or the Safe owner resetting the loss check lifts it (a later
    withdrawal does not, so the drop is never left uncounted);
  - when the call did not value the position it changed (a valuation of a
    different position, or none for a position that has one), or when the
    transaction that ran is not the call that was checked: only the Safe
    owner resetting the loss check lifts it.
  The owner's reset of the loss check now lifts holds even when the breaker
  has not tripped.
- Setup for a Safe that already has its permissions is unchanged by the newly
  visible positions (#81).

## 0.1.1-rc.1 (2026-10-11)

Safety fixes and dead ends from internal testing of 0.1.0. Entries are grouped
by area; each names what an agent must re-learn.

### Check these before you update

- **A command-line action with no target now acts on the live chain.** In
  0.1.0, `simulate_action` and `execute_action` run from the command line
  without a `target` used a practice copy. They now act on the live chain.
  Check any old scripts, and pass `target` as `fork` (developer mode only)
  where a practice run is what you want. Every result says where it ran
  (`ran_on`).
- **The first automatic renewal after updating asks for your approval once.**
  Renewal follows your signed consent only after that first payment is
  recorded by this version.
- **The owner token is unchanged, and it is never shown in chat.** The agent
  opens the owner page for you instead of repeating its private link. If you
  ever pasted the owner link into a chat or a log, replace the token: quit your
  agent app, delete the file `owner-token` in Orbit's folder (`~/.orbit`, or
  the folder `ORBIT_STATE_DIR` names), and start the app again. Orbit creates a
  new token on its next start, and links made with the old one stop working.

- **A swap back into USDC can wait for your hourly limit.** On a Safe that
  counts value in US dollars, a swap into USDC is not treated as an exit, so
  it can wait for your "actions per hour" limit, and it also waits while
  actions are paused. This is intended for now.

### What you will notice

- **Pausing actions never holds an exit.** While actions are paused, an exit
  that Orbit can see reduces a position still runs; new positions wait until
  you resume.
- **Private endpoint addresses and keys are never shown.** Errors, answers
  and logs name a private network connection only as "your Base endpoint"
  (or the chain you use), never its address or key. Public and local
  connections may still be named by their address.
- **The owner link carries its token after `#`.** Links printed by
  `owner-url` and `owner-serve` use `#token=`; older `?token=` links still
  open.
- **A prepared first batch reads as ready.** Once the first owner batch is
  prepared, setup says it is waiting for your approval in the Safe app instead
  of offering to prepare it again.
- **A removal is applied or refused.** Removing a permission that an installed
  package still provides, or one that does not exist, is now refused with a
  plain reason instead of being silently ignored.
- **The signing page refuses hidden characters.** Messages with invisible or
  direction-changing characters (or a line ending other than a plain line
  break) are refused by the page and by Orbit alike.

- **Money paths.** A send that may or may not have gone out is kept as
  "unconfirmed" and is never sent twice; you can approve cancelling one Orbit
  cannot account for. Failed attempts release the daily budget they held.
  Practice runs now live in their own ledger and need developer mode.
- **Setup.** Mandate choices are raised during setup, not when you first try to
  move money. Reviews say plainly what you are approving. A Safe finished with
  swaps only can choose its first packages later. Quick setup keeps running in
  the background and can be checked or resumed.
- **Mandate and billing.** Subscriptions can renew one period at a time under
  your signed consent. Mandate checks are clearer, and exits are no longer
  held back by action-count limits.
- **Signing.** Mandate and approvals are signed on a page Orbit provides, which
  shows exactly what you are signing. Reviewed changes go to your Safe app by
  one tool; the agent no longer repeats transaction codes.
- **Gas and Hyperliquid.** Gas for your other chains can be funded from the gas
  you hold on Base through Relay, after you approve. Leftover gas can be
  returned to your Safe. Hyperliquid reads fail less often and say why.
- **Install and guides.** Orbit serves its own guides (`get_guide`), so nothing
  needs copying into an agent app. Linux downloads bundle the simulator
  Orbit needs. Odos swaps are gone; Kyber quotes swaps. Release candidates are
  downloaded from the release page; Homebrew stays on the latest stable version.

All details follow, by area.

### Money paths and records

- `ready_to_execute` is also `false` when a setup step is missing that
  `execute_action` would refuse on (`policy.setup_gaps.gate_will_block`);
  `next` then names that step.
- `gate_will_block` and `setup_gaps.instructions` now come only from the
  checks the gate actually refuses on: a stale price route is still listed,
  but an exit through it stays `ready_to_execute: true`. `ready_to_execute`
  is also `false`, with a plain `next`, when the action would be refused,
  now or when the owner approves it, for a reason outside the policy and
  setup checks: a bridge route Orbit cannot track, actions paused (or the
  pause unreadable), a test signing key for a live action, or a chain whose
  practice copy or practice endpoint would make the live check unreliable.
  For an action that needs the owner's approval, a pause or a test key does
  not stop the review from being queued, but the approval would be refused,
  so it reads not ready. Simulate and execute share one set of checks for
  these.
- The practice ledger (`rehearsals.db`) is created by the first practice run,
  not at start-up. If it cannot be opened, practice runs are refused ("Practice
  runs are unavailable right now … Nothing was sent.") and Orbit still starts,
  so live actions and exits keep working. Orbit refuses to start if
  `[mcp] position_index_db` names the practice ledger's file.
- Upgrading from 0.1.0 runs a one-time check. Practice runs that 0.1.0 wrote
  into the live ledger are closed only when the audit log marks them as
  practice AND every live provider confirms the transaction never happened;
  their result, breaker losses, history events and budget holds move to the
  practice ledger, their budget is released, a breaker pause caused only by
  them is lifted, and each change is recorded as an `upgrade_011:*` event.
  A run marked practice that the live chain did see is left as recorded and
  flagged. A send 0.1.0 marked as failed after asking to sign is shown as
  "needs a manual check". Budget holds left by attempts that stopped before
  asking to sign are released. Anything Orbit cannot prove yet is retried
  later; nothing is deleted outright.
- The upgrade check and the bridge check now share one rule for "never
  reached the chain": on a chain whose providers keep no final record, a
  recorded block is never taken as proof. A practice run there is closed only
  when an earlier live transaction proves the provider's record reaches back
  far enough; otherwise it is no longer tracked and its budget stays counted.
  A pause caused only by such practice runs is lifted, and the upgrade still
  finishes. Nothing is added to your to-do list. The upgrade
  leaves alone any operation 0.1.1 has already tried again, and operations
  0.1.1 cancelled or found not on the chain are never changed by it.
- The same upgrade closes owner reviews that 0.1.0 queued for a practice run
  (they can no longer run outside developer mode), but only when the audit log
  records them as practice; a review with no such record stays as it is.
- The 0.1.1 upgrade check is stricter and never holds up start-up. At start
  it only does the checks that need no network (practice reviews, sends that
  need a manual check, leftover budget holds); proving that a practice run
  never reached the live chain runs in the background, a bounded attempt at a
  time, and retries with growing pauses until it is done. "Never reached the
  chain" now needs positive evidence from every provider: the recorded block,
  once final, read without the transaction, or, with no block, a live
  transaction from before the run that the same provider still finds. A
  missing index entry alone is never proof. A budget hold is released only
  when the audit log covers its whole window and no send was ever probed for
  it; later passes touch only records older than the first pass. A breaker
  pause is lifted only when every action it lists was a closed practice run.
  Closing a practice bridge keeps the event sync position. Anything that
  cannot be read, has a gap, or changed in the meantime is left as it is and
  keeps the check open. A practice-run review that comes due outside
  developer mode is skipped (noted once) instead of failing every few
  seconds.
- The upgrade check always finishes. After one full background pass, a
  practice run that can never be proved either way (no recorded block and no
  earlier live transaction to compare with, or its wallet is no longer
  configured) is shown as "needs a manual check"; its budget hold and any
  pause stay. Only the audit lines written before this start can hold the
  check open. Without an audit log nothing is changed. Any live signature for
  a hold's action keeps the hold; a practice run is never closed if another
  record names the same transaction, and closing one touches only its own
  wallet's history. The read-only build takes the same budget lock.
- The upgrade check tells 0.1.0's audit record from 0.1.1's own by where a
  line sits in the log at start-up, not by its time. If there was no log at
  start-up, a log that appears later is read as 0.1.0's record. A practice
  line with no time, or a time after the upgrade began, and a practice run
  whose record is newer than the upgrade or shows a send attempt, are
  recorded as conflicting and left as they are. A log replaced by another
  file, or one that could not be read, is never used to prove anything again
  until Orbit restarts.
- The connect-time server instructions now say what the tools do: writes act
  on the live chain by default, a practice run happens only in developer mode,
  and every result says `ran_on`. A replayed `execute_action` (same
  idempotency key) reports where the original ran, never the replay's target.
- A practice (fork) run keeps its own ledger (`rehearsals.db` beside the
  index). It never uses the daily budget or cadence, never records breaker
  losses, never queues an owner review, never writes a live NAV snapshot or
  event, and its result can never be returned as a "duplicate" for a live run
  with the same idempotency key.
- A fork execution on a chain with a configured `dev_rpc_urls` entry first
  checks that the endpoint is a test copy (it must answer `anvil_nodeInfo`,
  `hardhat_metadata` or `evm_snapshot`). A live RPC, or one that cannot be
  reached, is refused with "Practice run refused: …" and nothing is sent. A
  spawned fork (no `dev_rpc_urls` entry) is unchanged.
- `simulate_action` and `execute_action` default to the live chain. `target`
  takes `live` or `fork` (`mainnet` and `dev` remain aliases). Executing on a
  fork is refused unless Orbit runs with `--dev`, and every result carries
  `ran_on`; a fork result also says "Practice run on a test copy; no money
  moved." CLI one-shots that omitted `target` now act on the live chain.
- Every `simulate_action` result carries `ready_to_execute` and a one-line
  `next`. `success` still means only that the simulated call succeeded; a
  policy error or denial now reads `ready_to_execute: false`.
- A simulation receipt is valid for 40 seconds on every chain (it was 20
  blocks — about 20 s on HyperEVM). Freshness is checked before any budget is
  held; a receipt for the same call that just expired is replaced by the
  check's own fresh simulation. Simulate results show `sim_receipt.valid_for_s`
  instead of `expires_block`; `sim_receipt_ttl_blocks` in old configs is
  accepted and ignored. A failed attempt releases the budget it held unless it
  reached the point of sending, and retrying the same action with the same
  operation ID reuses its hold. A send confirmed as reverted releases its hold
  too, whether Orbit or a person established it: nothing was spent. A
  transaction hash given to `resolve_operation` counts only if it is the
  operation's own send (its hash, or sent from its saved slot); any other is
  refused. A receipt time in the future counts as expired.
- A send whose outcome Orbit could not establish (for example a provider error
  after signing) now stays "unconfirmed" with its saved slot until Orbit or a
  person resolves it; later refusals no longer overwrite it, and a retry with
  the same operation ID is refused. `list_incomplete_operations` shows each
  row's `attempts` history. This also holds while Orbit is still double-checking
  a send's slot, and a same-ID retry is refused after a person has confirmed
  the send went through.
- New `cancel_unresolved_send`: when Orbit cannot tell whether a send went out,
  `list_incomplete_operations` marks it `cancel_available`. With the user's
  approval in chat, Orbit sends an empty transfer to its own wallet at the
  same slot so the original can never go through, and records the outcome.
  It bids the higher of the network's current fee and the fee recorded for
  the original, plus 12.5%; if the original is still waiting with a higher
  fee, it says so. Every cancel it sends is kept on the row and checked, it
  sends nothing while execution is paused, when the slot is already used, or
  when another of Orbit's sends holds the slot. Two closed statuses join the vocabulary: `cancelled` and
  `not_on_chain`.
  Budget held for a send is now released when the send is proven not to have
  happened (never broadcast, cancelled, attested not executed) and committed
  when it executed. Reconcile's and a person's resolutions now also appear in
  a row's `attempts` history.
- A bridge transfer that never reached its source network now closes on its
  own as `not_on_chain` only on positive proof from every configured
  provider, twice across an advancing finalized head: its recorded block is
  finalized without it, or (never seen mined) its saved send slot was used by
  another transaction. A missing lookup alone never closes a transfer, and one
  Orbit saw on the network in any other way is never closed. Orbit keeps
  watching closed transfers and reopens one if it ever appears, counting its
  spend again (a discarded hold becomes a charge). Across sends are no longer
  closed after one hour on a single read. On networks without finality,
  `resolve_operation` accepts "not executed" for such a transfer after Orbit
  re-checks every provider, if Orbit never saw it on the network and the row
  did not change meanwhile; its budget is released only when its saved send
  slot has been used by another transaction on every provider, and otherwise
  stays counted (the result says so). That transfer is watched the same way.
  A transfer Orbit once saw on the network is remembered and never closed
  later, even if providers forget it. A recorded outcome
  keeps a send's saved slot while the send may still be live, so
  `cancel_unresolved_send` never replaces a dropped bridge or a waiting
  send another network node holds; `resolve_operation` refuses Orbit's own
  cancel as evidence in every case and records only over the row it checked. Bridge refresh reviews no longer expire because the background
  resolver re-saved an unchanged row.
- Budget charges and releases are netted per operation: a send made after an
  earlier charge under the same ID was released is charged again (it used to
  count as zero). `cancel_unresolved_send` re-checks its own earlier cancels
  before reporting a slot as used, and refuses when a guardian funding,
  credential funding or claim send from Orbit's wallet is waiting at that
  slot. `resolve_operation` never accepts the operation's own cancel as
  evidence that the operation went through.
- A bridge in transit no longer makes NAV "unverifiable" across the fleet:
  snapshots store what each in-flight transfer contributed, so saved readings
  stay usable, a transfer that has landed is no longer counted twice, and
  value on its way to a network counts toward that network's allocation from
  the moment it is sent. A transfer that lands (or is refunded) after a Safe's
  last reading makes the next read of that Safe a live one. While the total
  value of the Safes cannot be established, position and protocol
  concentration limits now refuse new increases instead of being skipped, and
  Orbit no longer falls back to the looser plain total; a total at or below
  zero refuses protocol-concentration increases too. The total also counts as
  unknown when a governed Safe has no reading yet, when a transfer settled
  after a saved reading that cannot account for it, or when a saved record of
  transfers can't be read; a reading that leaves out stale Safes still takes
  out transfers between the rest. It is also unknown while a transfer between
  your Safes has no value yet, and a network's allocation is unknown while a
  transfer that landed there is missing from that Safe's saved reading. A
  Safe's own transfer made after its saved reading makes its next read a live
  one. Exits, repays and deleveraging are never affected.

### Setup

- `select_setup_packages` checks every refusal before it records anything; a refused selection no longer leaves a pending selection behind. A leftover selection from 0.1.0 is cleared automatically once it can no longer apply (a root is live, the first root was activated, or a refused selection found it out of date), and each clearing is in the audit log.
- A Safe whose setup finished with swaps only (no permissions yet, nothing waiting for the owners) can choose its first packages: `select_setup_packages` accepts a new explicit selection there and says `reopened: true`. It is composed and reviewed exactly like a first setup.
- "Finished with no permissions" is judged by the packages chosen for setup, not by everything installed on the Safe. A Safe set up with Starter Kit alone finishes as swaps-only even if the agent installed other packages, and `get_onboarding_status.batch_prerequisites.first_selection_open` says when its first packages can be chosen.
- After a reopened selection, the first owner batch carries the price-feed settings of the newly chosen packages, so no second settings-only batch is needed.
- A settings-only composition on a Safe with no permissions yet now supersedes any older composed permission file, so that older file can never become the first permissions of a new selection. `compose_root` leaves a `<safe>-<time>.no-root.toml` record for it.
- A refused `select_setup_packages` request keeps an unfinished earlier selection in place until a successful selection replaces it. On a Safe that already has permissions, a leftover selection is always cleared, and the clearing is recorded in the audit log.
- On a Safe that finished with swaps only, the owner page's completion screen says how to add packages, and Pending changes answers with code `first_selection_through_setup`, naming the step that works (the reopened setup selection) instead of "complete the initial setup review".
- When an owner batch would install a Safe's first root (the live root is zero and the batch carries `setAllowedInstrRoot`), `generate_onboarding_batch` installs it only when its stored record lists no package outside the confirmed setup selection; otherwise it refuses with code `first_root_outside_selection` and `next_action` `compose_root` with `add_packages` set to the confirmed selection. `get_onboarding_status` reports that case as `composition_available: false` (not as `selection_error`), so the owner page prepares the selection again by itself. A Safe whose live root is already set is not checked, whatever its rootfile setting. Which file is newest no longer decides the first root.
- `compose_root` with `add_packages` omitted, on a Safe with no root yet and a confirmed setup selection, composes exactly that selection (`package_selection` says so). Rooted Safes keep the old default, everything installed.
- Setup refusals name the step that works at that stage and carry it in `data.next_action` (before review: choose packages; swaps-only finish: choose packages; owner batch waiting: run setup once it is executed; live permissions: a package update the owner approves). "Use the owner-approved root update flow" is no longer said where that flow cannot run, and these refusals speak to the user rather than to co-owners.
- A missing or ambiguous `setup_scope` returns the accepted same-chain value in `data.expected_setup_scope` (or `data.choices` when more than one Safe is on that network). The add-chain-only fields are documented as such, and a scope that carries them without `source_safe` names them in `data.present`.
- When the add-network details moved on, the refusal returns `data.current_revision` and what changed (setup step, package selection) so the agent retries in one call. If the owner list or the recorded owner answers changed, it still refuses and asks for a fresh read. The revision string now has four dot-separated parts; treat it as opaque.
- Regenerating a different setup review over an existing one now carries `data.next_action` pointing at the saved review (`review_exists`); the message is unchanged.
- Pending changes on a Safe that finished with swaps only shows a plain card ("Your first packages are added through setup.") with no Try again, since preparing again cannot help. If the setup review file cannot be read, Pending changes treats it as present and does not offer the first selection.
- `compose_root` with `add_packages` omitted, on a Safe whose confirmed setup selection declares no positions and no settings on this network, no longer says "omit `add_packages`" (already done). It says the selection composes to nothing and returns code `empty_setup_selection` with `data.next_action` pointing at choosing packages for setup.
- The owner batch no longer warns "SHARED AGGREGATOR" when two price routes share a source with the same staleness limit. If two selected packages declare different limits for one source, composition refuses with code `package_price_setting_conflict` and asks for a curator update; Orbit never picks one. A release check confirms no shipped package triggers it.
- Setup refusals' suggested next steps can be followed as written: the arguments parse as the named tool's own (the first-root refusal uses `safe`), carry the Safe's `setup_scope` or `safe` where the tool needs one, and name any value you still have to choose in `fill_in`. The pre-filled `setup_scope` returned by a refusal is accepted for a Safe added from another Safe too. Pending changes before setup finishes now also gives a next step. The status read checks the live root once.
- Re-composing a Safe's active package set, adding a package with no positions on that network, or a missing price route no longer fails with "equals the proposed root". When the permissions do not change, `compose_root` answers `root_unchanged: true`: either nothing to sign, or the missing settings, which you approve as a "Settings only" review under Pending changes. A settings-only review never carries a permissions (root) change.
- If another Orbit process changed the Safes in the settings file (for example after activating a root), the next composition loads it automatically; no restart is needed. The "equals the proposed root" refusal is split into its three causes, each with its own code (`loaded_root_changed`, `no_active_root`, `root_unchanged`).
- Approving a package approves all of its positions, and Orbit now says so: `select_setup_packages`, `compose_root` and Pending changes reviews carry `approval_scope`, one plain sentence per package ("Approving Tokenized Stocks allows all 7 of its positions: ..."). Reviews render it from the permissions being signed. Choosing a subset of a package's positions comes later, once packages can declare it.
- A settings-only review that adds a helper or guardian role no longer says "Your permissions stay the same"; it says what it adds ("Adds a helper role on this Safe."). The frozen settings-only calls are also checked for a root setter, a settings-only answer with a subscription item reports the subscription instead of "nothing to sign", the config reload runs before the default Safe is chosen, and an unreadable settings file is described neutrally.
- Quick setup no longer stops when the network reports a just-mined setup step a few seconds late: after a confirmed send it re-reads for up to 30 seconds (`ORBIT_READ_LAG_WAIT_S` can shorten this) before stopping with the same "wait and run again" message as before.
- "Settings only. Your permissions stay the same." now appears only when every change in the review is a price source or how old a price may be. Any other change, including one Orbit does not recognise, drops that label and is described plainly instead ("Adds an address your agent may send funds to.", "Changes a risk limit for your agent.", ...); reviews carry these as `authority_changes`, which replaces `adds_role`. Token Transfers and Gas Top Up say what they let your agent do instead of listing raw addresses or "allows no positions"; addresses you added yourself, positions whose values change and positions without a name are shown plainly; when the details behind a review cannot be read, it says the approval could not be summarised instead of guessing.
- `run_quick_setup` keeps running in the background when it takes longer than about 20 seconds and answers `in_progress` with a `run_id`; a second call attaches instead of starting another run. The new read-only `get_quick_setup_run(chain)` returns the current step, and when done the full result: the same JSON, including the corridor block and owner batch, also saved to `quick-setup/<chain>/_last_result.json`. After a restart it returns that saved result, or says the run stopped part-way and that running quick setup again continues it. The result now carries `owner_batch_ready`, and a run whose owner batch could not be prepared says so (`owner_batch_not_prepared`) instead of pointing at an owner review. A one-shot command-line call of `run_quick_setup` still waits for the run to finish, as before.
- Checking what happened to an owner review works on providers that serve only a few blocks of history per request: Orbit shrinks its requests until the provider answers. When a long history cannot be read in one go it says "cannot confirm yet" and continues on the next read; it never reports a batch as not executed from a partial read.
- A quick setup run that is refused (for example because no inputs are recorded, or another Orbit process is sending) or that stops unexpectedly no longer replaces the saved result of the last run that finished: `get_quick_setup_run` keeps that result and its owner batch unchanged and reports the failed attempt beside it under `latest_attempt`.
- `owner_batch_ready` is now true whenever the run really prepared an owner batch; it reads the batch where the run puts it.
- Calling `run_quick_setup` again while a run is going attaches only when the arguments are the same. With other choices (a different revision, Safe or endpoint) it is refused with `run_in_progress_with_other_inputs` until that run ends, so nobody is handed an owner batch for choices they did not make. A run's result is saved however it ends, and `get_quick_setup_run` without a `run_id` no longer returns a finished run of this process when another process is running setup or has run it since. The network name is resolved once, so the run, its saved result and its progress use the same name.
- "Settings only. Your permissions stay the same." now also requires every price-source call to go to this Safe's own module; the same call aimed at another contract is described as another change to review.
- The funding estimate no longer shows "Safe deployment … Create2 call failed" when the Safe already exists; that row is simply left out.
- While quick setup is still running, `run_quick_setup` and `get_quick_setup_run` say that restarting Orbit releases a run that stays on one step, and that running quick setup again continues from the confirmed steps. Asked about a run it does not know while another Orbit process is running setup, `get_quick_setup_run` reports that process's run without presenting it as the run asked for (`requested_run_found: false`).
- An owner review is reported as not executed ("superseded") only on positive evidence: when several connection endpoints are configured, Orbit reads each one's latest block, and while one is more than 12 blocks behind the others it says "cannot confirm yet" instead. History it has already read is remembered only when every endpoint had those blocks, is forgotten when the endpoints change, and is dropped once the review's outcome is settled.
- When quick setup keeps an earlier result beside a failed attempt, the note says that result may be for earlier choices, and `latest_attempt` carries the revisions the failed attempt was given. A failed run that got further than the kept result no longer shows the kept owner batch while Orbit is still running, the same as after a restart.

### Mandate, limits and billing

- Each `health_check.feeds` row also says how long ago that curator last
  answered (`last_answer_age_s`), and `instance.last_feed_poll_age_s` is the
  youngest of those: the two read the same installed feeds.
- A Safe configured under its own name (not `<chain>-safe`) is recognised as
  covered by a signed mandate that names it, so quick setup does not stop at
  the mandate step for it.
- Optional mandate field `global.auto_renew` and Broadcast tool
  `renew_subscription` (one period, operator-paid, no owner signature, stops
  on a plan or price change). `get_billing_status` adds `renewal` per curator
  with the due time and what the consent allows. The first renewal after
  updating needs the owner's approval (a plan with no local payment record
  never renews automatically); after that payment, a renewal pays at most once
  per signed period, in periods counted from Orbit's own first payment for
  the plan (a local record that survives restarts; no backlog after a lapse;
  whatever the curator reports; periods are cut with the period and price
  of the last recorded payment, and any change of either asks the owner;
  the rule is re-checked under the collection lock, so two renewals at once
  make one payment; an unreadable record asks instead of paying), reports `renewed`
  only when a collection was requested, and withdraws its staged consent when
  the approval cannot be prepared.
- While a collected subscription payment waits for the issuer's index (at
  most one paid period), Orbit says 'Payment received; access is activating',
  offers no new quote, and an install refusal carries code `access_activating`
  with `retry_after_s` (the package's status cadence) and `next:
  get_billing_status`. Only that curator's payment counts, and a package the
  activating plan does not include is refused without "no new payment is
  needed".
- `paid_plan` no longer shows an expired subscription quote; it reports
  `status: expired` and asks for a fresh quote.
- Finished feed pollers are logged and restarted (back-off: the package's
  `feed_s`); installs replace pollers under one lock; health counts only live
  pollers; writes refetch a feed older than its `feed_s` (at most once per
  `feed_s`, so a curator outage does not slow every write; a reinstall or a
  newly collected or active payment lifts that wait); `health_check`
  gains `feeds`. Restarts happen only when `health_check` runs. A dead
  poller's feed is never `usable_here` and is `stale` once older than
  `feed_s`.
- Quick setup and add-chain draft the mandate in the same owner session as
  the setup batch when the selection needs one (venue positions, HyperCore
  perps). The run's `next` names both signatures; the mandate is drafted
  after the new Safe is in config and before the root is composed. When the
  only reason is a bridge lane between two chains the fleet runs, setup does
  not stop: it offers the mandate ("You can set your limits now, or the first
  time you move money between networks"), and a bridge still needs one when
  it runs.
- Adding a chain to a fleet that already has a mandate proposes the same
  mandate with the new Safe added; no limit changes, the perp cap included.
  It does so even when the add-chain run recorded no preset or deposit
  answer (they are not used), and a Safe listed by address matches in any
  letter case. When the owner batch could not be prepared, `next` reports
  that failure instead of asking to present both signatures.
  A resumed setup run whose Safe a signed mandate already covers skips the
  mandate step (the check now reads the configured Safe name).
- New Read tool `get_mandate_interview` returns the interview without
  drafting anything.
- Whether a selection needs a mandate is read from the signed manifests
  (venue positions, the HyperCore perps template, or a bridge lane between
  two chains the fleet runs), replacing a fixed list of four package ids.
  Perps and tokenized stocks now report the mandate step during setup, and
  a bridge lane between fleet chains offers it; a single-chain Starter Kit +
  basic-ops setup still needs none.
- Exits are exempt from `max_actions_per_hour`/`max_actions_per_day` at
  every severity (was: only under Exit/Blacklist) when Orbit classifies them
  from a declared direction (package-declared decrease/close/repay, a
  reduce-only order, a swap into the accounting currency). A declared collect
  step is exempt only while its request record is open. Exits inferred only
  from token flows stay rate-limited. Exempt actions still count; the policy
  result lists `cadence.exit_exempt`. The exemption needs evidence the exit
  reduces something (an open position for a reduce-only order; otherwise a
  falling position value or an inflow to the Safe): a no-op exit stays
  rate-limited, and a declared-decrease harvest whose swaps end outside the
  accounting currency is not exempt. On a Safe whose position has no
  accounting instruction, a declared decrease that only sends tokens out (a
  repay, a payout to you) counts any balance movement as that evidence. A
  reduce-only order counts only when its side opposes the open position.
- `compose_root` with a package that is not installed says to install it
  first, instead of asking for a mandate.
- The owner page says plainly when a Safe's owners could not be checked
  ("Try again in a moment", with a Try again button) and when a mandate
  covers a Safe this computer does not manage.
- The every-Safe owner check reads the remaining Safes in parallel (worst
  case one 10 s bound under the send lock), judges a Safe not run here
  first, and reports a proven wrong signer (403) ahead of an unreadable one.
  The accounting-decimals read during activation is bounded to 10 s too.
- The write path's self-heal read of a governed Safe with no recorded
  accounting scale is bounded to 10 s (activation snapshots keep 45 s).
- Global mandate activation: when the Safe's owners cannot be read while
  checking the signature, the answer is the retryable `owners_unreadable`
  (422) and does not count against the owner page's signature rate limit; a
  genuinely wrong signature still does.
- Mandate signing presentations last 24 hours (was 1 hour); re-presenting
  keeps an existing signature valid, and the presentation says so
  (`valid_for_s` 86400, `if_expired`). Batch and proposer presentations
  keep 1 hour.
- The owner page's sign screen for a global mandate shows who signs it, says
  "This wallet does not own every Safe this mandate covers" for a wallet
  that owns only some, and gives the plain reason when a governed Safe is
  not run on this computer.
- The mandate preview's swap-then-deposit row says "review" when the two
  steps together cross `review.above_daily`, as the engine would hold them.
- Mandate owner checks split their refusals: a wallet that does not own
  every governed Safe stays `signer_not_owner_of_every_safe` (403, counted
  by the owner page's signature limiter); owners that cannot be read are
  `owners_unreadable` (422, `retryable: true`, never counted); a governed
  Safe this computer does not run is `safe_not_run_here` (422). Rolling back
  global limits now also requires an owner of every governed Safe, and fails
  closed the same way. On-chain owner reads made while the send lock is held
  are bounded (10 s). The pre-sign owner list for a mandate naming a Safe
  this computer does not run returns no wallets and the plain reason.
- Activating a mandate records a NAV snapshot for every governed Safe,
  after the activation is saved and without holding the send lock (in
  parallel, each read bounded by the poller's 45 s budget); the answer lists
  each Safe under `snapshots` as `recorded` or `not_recorded`, and a failed
  read never fails the activation. Policy and setup advice name
  `get_portfolio` (with `fresh: true`) instead of `refresh_state`. Writes
  re-read a governed Safe that has no recorded accounting scale.
- Mandate activation requires the signer to own every governed Safe (was:
  any owner of the first governed Safe); owners are read on chain and an
  a Safe the signer does not own refuses (`signer_not_owner_of_every_safe`, 403).
  `present_mandate_for_signing` adds `who_signs` (one signature activates);
  the pre-sign owner list for a global mandate shows only wallets that own
  every Safe.
- The deposit coherence check no longer compares `daily_deployment` or
  `review.above_daily` with the intended deposit (per-action figures still
  must not exceed it); the mandate preview shows a swap-then-deposit's daily
  budget use.
- Mandate presets set perp leverage 1x/2x/5x (was "no cap"); first adoption
  only, revisions keep the active cap. Preset spec revision
  `PRESETS-SPEC-2026-10-09`.
- A first mandate's consequence line now summarises the whole document; a
  revision claims "nothing else changes" only when that is true.
- `changes` lists every signed field, including `staleness.l2_policy`, breaker
  thresholds, `scope.*`, `per_token`, `per_target`, `per_target_daily` and the
  governed Safes.
- `present_mandate_for_signing` adds `hashes` (labelled: wallet hash, message
  keccak, mandate keccak). `digest` is unchanged.

### Owner signing and proposals

- Owner text: tool answers for proposals carry `owner_summary` in plain words; the guidance tells agents to keep transaction hashes, explorer links and block numbers out of owner replies. The owner console shows a proposal's transaction reference only under Other options.
- Mandate signing in wizard mode names Settings → Approvals → Mandate proposals and returns no page address. Use `open_owner_wizard`.
- Proposer: owners approve Orbit as proposer once in their wallet, on the owner page or on Orbit's signing page, instead of Safe Settings (now a Safe Pro feature). A signature from the current or the previous hour is accepted. Presentations made by 0.1.0 still load. Under owner export the review screen offers the approval as an optional line.
- Owner pages: a send whose result is unknown can be finished from the page ("Check and finish sending"), with the exact change that was sent. Orbit looks it up first; if Safe's service doesn't have it, Orbit sends that same change again, never at another nonce. The page shows Orbit's own sentence for the answer. Once you download a change's file, the owner page records it (owner-page route, not an agent tool) and no longer offers to send that change to your Safe app, even after a reload. The wallet approval on the owner page asks you to connect a wallet and switch networks when needed, and says plainly when the wallet isn't an owner or Safe's service didn't answer.
- Signing: the mandate signature (and any plain message Orbit asks an owner to sign) goes through Orbit's signing page (`https://orbit-landing-preview.vercel.app/sign`; stable 0.1.1 keeps this address), which has no backend; the message travels in the link's fragment and the owner pastes the signature back. The page refuses messages shaped like a transaction hash (exactly 32 bytes) and control characters. It can also sign the Safe proposer approval. Etherscan's Sign Message is no longer offered.
- Any reviewed owner change (setup, root update, owner change, Core HYPE top-up, Hyperliquid signer) can be sent to the Safe app by its reviewed hash (`propose_reviewed_batch`). `propose_onboarding_batch` no longer accepts `tx_builder_json`. Proposals are journaled before signing. An unknown outcome is checked by hash and never re-sent at another nonce. Export is offered only when nothing can be pending.
- A proposal the Safe service rate limited is remembered: once a later check confirms nothing is waiting, the file is offered instead. When a Safe has moved on past a change, Orbit says it is already done only when the chain shows that exact change ran, says to prepare it again only when the chain shows it can no longer run, and otherwise asks you to check your Safe app first. The owner page and console show the proposal's own sentence and offer the file only when it is safe to use.
- Owner page link: no tool answer, next step or skill carries the owner page's tokened link, its token, or its token file. The agent opens the page with `open_owner_wizard` (the browser gets a one-time code; the answer is a plain sentence). The mandate presentation in wizard mode names that opener instead of a link, and a held confirmation's hint says to open the owner page the same way. `orbit-mcp owner-url` still prints the link, for your own terminal only. When the agent opens the page, the token reaches the browser in the address's fragment (`#token=`), which never reaches a server, a log or a Referer; the page reads it and removes it from the address bar. Old `?token=` links still work. Owner pages send `Referrer-Policy: no-referrer`.
- Owner page: on top of the owner token (unchanged from 0.1.0), the page answers only requests addressed to its own address by name and coming from the page itself. Requests from other websites, requests under another name for the same address, and form posts are refused; a link opened from another site still opens a page. The page always sends JSON from itself, so nothing changes for you.
- Setup: `use_safe_service_for_setup` switches a chain from owner export to the Safe app once an owner has approved Orbit as proposer (confirmed by a current owner). Package selection and receipts are unchanged; the call never signs or sends.
- Hyperliquid signer: the skill, the consent line and the tool description now say plainly that a registered wallet, including Orbit's own, can place and close trades on the Safe's Hyperliquid account outside the mandate. Orbit still uses its own wallet only for leverage and margin.
- Keys: `create_operator_keystore` no longer returns `passphrase_file` or any keystore file path (`keystore`, `backup.keystore_file`, `guardian.keystore`), and its `report` names no file for any role (the guardian's watchdog block with its file paths is printed only by the command line, in your own terminal). The skills state that Orbit's keys are used only by Orbit, even with the user's approval, and the docs state the shared-user trust boundary.
- `get_oracle_price` reports `price_status` (priced, no_route, stale, refused, unavailable) and a plain `price_note` instead of failing with an internal error. Staleness uses the module's own threshold. Only `no_route` means the token has no price route.

### Hyperliquid and gas

- New write tool `prepare_gas_return`: leftover gas on the agent's wallet or
  the guardian goes back to a current owner of that Safe or to the Safe
  itself, nothing else, after the user approves the plan (`send_prepared_gas`).
  The owners are read on chain when the plan is made and again before signing.
  The amount is the balance less the network fee allowance; what stays behind
  is said plainly once it lands. Emptying the guardian while protection is on
  needs a second, explicit confirmation (`confirm_protection_stops`); the
  guardian serves every Safe on that network, so protection on any of them
  counts and the sentence names each one. On Base a small rise in the data
  fee after the review no longer refuses the return; it is sent as long as
  the balance covers the amount plus the fee at the price it is signed at.
  On a network with no fee quote yet it says so plainly. Replaces opening
  keystores by hand.
- Gas routes: an earlier route record that can't be read now blocks a new
  route ("can't confirm it … try again later") instead of being skipped.
- Gas routes: pause set from the owner or agent while a quote is
  out now stops the send (checked again right before the broadcast). A gas
  deposit whose outcome can't be confirmed (no receipt yet, or the receipt
  can't be read) keeps blocking another route to that wallet and says "We
  can't confirm yet whether this gas transfer went through."; it is never
  closed as "nothing was sent" from a missing receipt, and never pruned.
  A route saved under an earlier Relay API still blocks. Settled routes are
  remembered and old plan files pruned; Relay is only asked through the
  installed signed route. After a Relay refund the activity says refunded,
  and the background reconcile closes a mined route only once Relay's word is
  recorded.
- Setup on a new network first offers "fund it from the agent's gas on Base"
  (`prepare_gas_route`, then `send_prepared_gas` after approval) when the
  signed Relay route serves both networks and Base has gas to spare; sending
  gas directly stays available. On Base, the first funding ask adds
  `later_chains_gas`: the gas each other configured network's agent and
  guardian need, priced by Relay. Without a signed route nothing changes. Relay's price for the later networks is read side by
  side with the Base estimate, each network under the funding read's own
  bound: a slow or refused answer leaves `later_chains_gas` unpriced and the
  Base figure stays known; it never blanks the ask.
- HyperCore reads: a `subAccounts` answer of `null` now means "no subaccounts".
  It no longer raises `subaccounts_unavailable`, so a funded account with no
  subaccounts is no longer reported as partly unread. A body that is neither a
  list nor null still raises it.
- HyperCore reads: `core_accounts[].token_issues` names the Core token (index
  and coin) behind each link or quote issue, beside the unchanged `issues`
  list. `equity_check.reason` says why a check is `unavailable`:
  `quote_unavailable`, `precompile_read_failed` or `equity_unparsable`.
- Block-pinned HyperCore precompile reads (perp risk checks, margin and the
  transfer valuation check) now retry the same call at the same block on each
  configured HyperEVM endpoint when the first fails, and never fall back to
  `latest`. A refusal keeps each endpoint's own error with URLs removed. A 429
  with `Retry-After` is shared between Orbit processes through the state
  directory (`rpc-cooldown/`). `health_check` adds `core_precompile_probe` for
  HyperEVM Safes: one pinned read per endpoint. An empty `0x` answer
  counts as a failed attempt, so the next endpoint is asked. A stored
  cooldown later than the 86 400 s Retry-After bound is ignored and removed,
  and cooldown files are written private (0600 in 0700).
- HyperCore USDC can be priced through a curator-signed `core_quote` reference
  in the Hyperliquid package's HyperEVM section. Orbit checks the reference's
  decimals and the module oracle's route at one block before using it; the
  Core-linked contract stays identity evidence only. `quote_usd.basis` says
  which path priced the quote. Packages without the field behave as before. The new signed Hyperliquid package that declares it
  is published separately.
- The declared `core_quote` reference's own `tokenInfo`
  read now goes through the same-block failover reader too, so a primary
  that cannot serve that one precompile no longer leaves the reference
  permanently unverifiable; a configured endpoint can still serve it.
- `prepare_hyperliquid_signer` refuses when the Safe has no Hyperliquid
  trading account yet ("move some USDC to the trading account first"), and
  warns in `core_account_warning` when that can't be confirmed. A registration
  that executed while the account didn't exist now says Hyperliquid ignored it
  and to register again, instead of "waiting" forever.
- HyperCore withdraw and spot-to-perp preflights no longer refuse on
  Orbit-chosen figures (the 0.01 HYPE gas reserve and the 1.00 USDC spot
  margin are gone). They refuse only when Core can't be read or the amount is
  more than the spot balance (`spot_balance_insufficient`), and otherwise add
  plain notes: no HYPE for gas, or the whole balance moving. Notes appear at
  simulate (`policy.core_transfer_notes`) and on the sent withdraw.
- `search_perp_markets` no longer needs a HyperEVM Safe: `safe` is optional.
  Each row adds `addable` (`yes`/`no`/`unknown`) and a plain `addable_note`,
  from the installed package or else the published catalog. Saving and
  confirming markets still need the HyperEVM Safe and its signed package.
  A published package from a curator with no trusted pin never makes a market
  `addable: "yes"` (it reads `unknown`), and a bad DEX name is refused before
  any catalog read.
- HyperEVM operator funding no longer suggests "the HYPE equivalent of
  0.0005 ETH". The ask is the HyperEVM shortfall in HYPE, from HyperEVM's own
  gas floors and priced setup steps.
- Operator funding now prices the module deployment and ownership handoff by
  running them on a disposable fork, in the network's own gas unit, instead of
  leaving them unpriced until the Safe exists. Without a fork backend, or if
  the rehearsal fails or takes longer than 12 s, the row stays "couldn't be
  priced yet". A rehearsal's gas is reused for five minutes for identical
  inputs, so repeated status reads don't take the fork each time; the fee is
  always re-priced at the current gas price.
- a setup-fee rehearsal that failed is remembered with
  its reason for 60 s, so a status read polled every few seconds no longer
  re-runs it each time (the row stays "couldn't be priced yet"). A busy fork is
  reported as the reason instead of waited for. A rehearsal cut short by its
  12 s budget still puts the fork back. Rehearsed gas is the larger of the
  fork's estimate and the receipt's use, and the rehearsal runs beside the
  other funding reads instead of after them.
- Package manifests accept an optional, signed `gas_routes` block (Gas Top Up
  only) naming the Relay API origin and the contracts a Relay deposit may call
  per network. Orbit keeps no Relay address or URL of its own.
- A Relay client (write build) checks every quote against Orbit's own
  request before anything could be signed: one transaction to a contract the
  signed package lists for the source network and named as Relay's deposit
  contract, sent by and crediting the operator's own wallet, carrying the
  quote's order id, delivering native gas to the requested wallet and network
  and at least the requested amount. Any mismatch is refused with a plain
  reason; a missing or renamed field reads "Relay's answer changed; nothing
  was sent". Delivery is called "delivered" only on Relay's `success`.
- The Relay deposit must call Relay's native deposit function (any other
  function on a listed contract is refused), and Relay answers are read in
  chunks that stop at the size cap.
- New write tools `prepare_gas_route`, `send_prepared_gas` and
  `get_gas_send_status`: the agent's own gas on one network (Base by default)
  can fund the agent's wallet or its guardian on another network through
  Relay, up to that wallet's gas floor there, after the user approves the
  plan in chat. The agent keeps its own reserve on the source. Relay's
  contracts come only from the signed Gas Top Up package; without one the
  tools say "No signed route installed; nothing was sent". The deposit is
  simulated before review and again before signing, a fresh Relay quote
  above the reviewed amount is refused, and the signed bytes and the send's
  slot are saved before the broadcast, so a lost response is retried with
  identical bytes and the supported cancel sees the send. These sends are
  recorded as `operator_native` operations, never as bridges, so they never
  change NAV or block increases; their status reads Relay until it says
  delivered, refunded or failed.
- A gas transfer whose deposit Orbit cannot confirm keeps blocking a new
  transfer to the same wallet, as before, until Orbit can prove it never
  happened, using the same check as for bridge sends: the network was never
  seen to have the deposit, and its place in the agent wallet's sequence was
  taken by another transaction in final history, seen twice as the network
  moves on. A deposit the network or Relay ever showed is treated as sent and is never
  closed this way. Then `get_gas_send_status` says "This gas transfer never went through;
  nothing was moved", the saved deposit is never sent again, and a new plan
  can be made. A failed read or a network with no final record changes
  nothing.
- A gas transfer Relay reports as delivered is settled even while its
  deposit's receipt can't be read, so it no longer blocks the next one.
  When Relay reports a refund or a failure before the receipt is readable,
  `get_gas_send_status` says so plainly while Orbit keeps confirming.

### Install, agent apps and guides

- At startup (and on promotion) the server logs one `startup diagnostics`
  line to stderr: version, mode, working directory, config path, state
  directory, role, tool count, `tools/list` size, which standard streams are
  terminals, and the NAMES of `ORBIT_*` environment variables (never values).
- A server now also retires itself when the agent app that started it is gone
  (it was reparented), not only when its stdin closes. It never stops another
  process. `health_check` has a new `instance` block: this process's role, the
  acting server's pid, kind and version, and the age of the acting server's
  last feed answer. A second live agent app reads `instance_role` as
  `informational` instead of `blocking`.
- The Linux x86_64 write tarball bundles a pinned stock anvil (Foundry v1.8.5,
  MIT/Apache-2.0, licences in `share/anvil/`) beside Base Anvil. Orbit uses it
  unless `[fork] anvil_path` is set; with neither, the usual `$PATH` and
  `~/.foundry/bin` search applies. The read-only tarball is unchanged.
- `health_check` has a `fork_backend` row per configured chain, and a
  `blocking` entry with an install command for a chain whose simulator cannot
  be found. A failed `fork_readiness` probe now carries `cause`
  (`rate_limited`, `endpoint_refused`, `simulator_missing`, `timed_out`,
  `other`) and a plain `cause_note`.
- `compose_root` on a read-write server never says "READ-ONLY build". When
  simulation is unavailable, `operability` names the real cause (for example
  "the simulator for mainnet isn't installed on this computer") and still says
  the check was skipped, not passed.
- Odos is removed (the service shut down). Swaps are quoted by Kyber only.
  A config that still maps `odos` loads; the line is ignored and creates no
  setup requirement. The owner page offers Kyber only. When Kyber cannot
  answer, `get_swap_quote` says "swap pricing is unavailable right now; try
  again shortly". On-chain swapper registrations are not touched.
- The Homebrew tap follows stable releases only; a release candidate never
  moves `brew upgrade`. A prerelease's release notes give the download,
  checksum and unpack commands and how to point the agent app at the
  unpacked binary. An unpacked archive run through a PATH symlink finds its
  own `share/` folder.
- The Homebrew formulas pass `brew audit --strict`: the version is part of
  the url (no separate `version` line), fields are in the standard order, no
  line is over the limit, and the platform check no longer uses `unless`
  with `&&`. `depends_on "git"` stays. The tester guide and the tap README
  document the Homebrew 7.0.8 download hang and its workaround.
- New tool `get_guide` (both builds, and in diagnostic mode): with no
  arguments it lists Orbit's guides; with `name` it returns that guide as
  shipped with this exact build (the read-only build serves it without the
  write-only sections); with `name` and `stub: true` it returns a short stub
  that replaces a copied skill and points back to `get_guide`. The same guides
  are MCP resources at `orbit://guides/<name>`. Server instructions say the
  served guides supersede copied orbit-* skills.
- The skill-surface guard now also checks the guides the binary serves: they
  must equal the shipped `share/skills` (version-stamped, and without the
  write-only sections in the read-only build), and they get the same tool and
  path checks. The install docs no longer copy skills into an agent's skills
  folder.

## 0.1.0 (2026-10-07)

The first stable release of Dialectic Orbit, for internal testers. It is
0.1.0-rc.4 plus the change below; the release-candidate sections that follow
describe everything it contains.

- Modules Orbit deploys now carry the referral key "dialectic-orbit".
- The release is a regular (not pre-release) GitHub release, and the Homebrew
  tap serves it: `brew install dialecticch/orbit/orbit-mcp` installs 0.1.0, and
  `brew upgrade` moves earlier release-candidate installs onto it.
- The release ships a tester guide at `docs/TESTING.md` (under `share/docs` in
  the installed package).

## 0.1.0-rc.4 (2026-10-07)

- Six new knowledge skills ship under `share/skills`: `orbit-portfolio-construction`
  (goals, time horizon, comfort with risk, diversification, sizing, rebalancing, and
  the first portfolio conversation after onboarding), `orbit-capital-efficiency`,
  `orbit-async-vaults`, `orbit-onchain-lending`, `orbit-hyperliquid-perps` and
  `orbit-funding-the-safe`. They teach concepts and how to read live values from
  Orbit's own tools; they quote no rates, prices or addresses, and leave execution
  to `orbit-portfolio`. Naming a protocol in them implies no protocol-specific
  support in Orbit.
- A verified completion with a funded Safe now offers FIVE next moves:
  "Build your portfolio" first and marked recommended (it routes to the
  `orbit-portfolio-construction` skill's bootstrap section), then make a trade, set
  up a new chain, view the owner portal, subscribe. The agent starts none of them
  unasked. `completion.next` (and so the status's `next`) says this; it no longer
  says "four next moves and nothing else". "Funded" is the existing balance
  snapshot reporting a non-zero amount; an empty Safe, or one whose amounts cannot
  be read, keeps the funding ask word for word.
- The onboarding skill says the same, and its funding ask points at
  `orbit-funding-the-safe`.
- New skills guards: every shipped skill has a non-empty `name` matching its
  directory and a non-empty `description`; the shipped skill set is a reviewed list;
  no shipped skill contains a contract address (`0x` and 40 hex digits) or a
  hard-coded rate (a digit immediately followed by `%` on a line with the word APY,
  APR, rate or rates).
- The six knowledge skills are also scanned paragraph by paragraph for a figure
  followed by %, percent or bps, a currency sign followed by digits, or a 20xx
  year. A block-scalar `description: >` must not be empty.
- A module refusal Orbit can word now carries `refusal` (`code`,
  `status_for_the_user`, `next`): on `simulate_action`'s `policy` and on
  `execute_action`'s error data. First: a stale price (`price_out_of_date`),
  for example "Withdrawals from Apple are paused while its price is out of
  date. They resume when the price updates." The position is named by its
  curator label. The raw decoded `error` is unchanged.
- Composing a package (Pending changes, `compose_root`) now puts every feed
  route the package declares on that chain in the same owner approval, not
  only the routes for tokens its positions price. After adoption no declared
  route is left missing, and `verify_setup` agrees with the batch.
- Pending changes names a price row by its token ("Price for Apple Inc.",
  "Price age limit for Apple Inc.", "5 days") instead of a contract address.
  Served checkout reviews carry `labels` (lowercase address to plain name):
  Orbit's own list, else the token's `name()` (read within 5 s, sanitised,
  capped at 40 characters, cached), else its symbol. A contract whose symbol
  cannot be read or borrows a token Orbit knows gets no name, and a `name()`
  that borrows one is not used. A price source is named by the tokens it
  prices ("A and 2 others" beyond two). With no name the page shows a short
  form ("token 0xb200…d1fb"). Addresses stay in the steps' technical details, and
  the frozen review is unchanged.
- A portfolio served from the last snapshot because the network could not be
  read says so in plain words ("Showing your last saved balances from … We
  couldn't reach the network just now. Refresh to try again."). No provider
  error, endpoint URL or field name reaches the warning, the agent or the
  owner page; the error is logged with the key redacted. The owner page also
  keeps `technical:` notes off the all-Safes view. `health_check`'s
  heartbeat failures and `verify_setup`'s market-data fix no longer name an
  endpoint either, for the same reason: a heartbeat or a feed's last fetch
  error can embed a provider URL verbatim. `get_market_context`'s own
  last-fetch-error warning, the no-verified-data reason served when every
  governing feed has failed to poll, and `refresh_state`'s provider-rebuild
  and invalid-config errors no longer name an endpoint either, closing the
  rest of this class. The redaction now also catches a key glued (no
  space) onto a disallowed scheme in the same word, and an endpoint named
  without its scheme at all.
- Packages may declare `async_actions`: exits that are requested now and
  collected later, per instruction key. `audit_package` refuses
  (`async_actions_inconsistent`, hard) a package whose collect verb is not
  declared `decrease`, whose request verb is declared `increase`, that names
  a pair with no request verb, or that, under one instruction key, lists a
  verb as both a request and a collect or lists a request verb twice.
  `compose_root` refuses to compose it, even when its install accepted the
  audit's issues.
- `audit_package` warns (`direction_undeclared`, never blocking) about any
  management action of the package whose risk direction is neither declared
  in its `directions` nor derivable by Orbit's generic rules. Existing
  packages are not refused.
- An action its package declares as the request leg of an exit
  (`async_actions`) is treated as starting an exit: stale market data (L2)
  and a curator's exit-only signal no longer refuse it. Increases and
  harvests are held exactly as before.
- `audit_package` refuses (`position_key_collision`, hard) a package in which
  two positions declare the same value for a `*_key` setting: they would
  share storage and overwrite each other.
- The built-in Base caliber helper is now the one that answers the calls
  instruction templates make; the previous seed reverted on Base. Published
  packages that declare their own helper are unaffected.
- On Base, Orbit's built-in key-value store is the shared per-Safe store
  (`0x50d3…433E`); a package that declares its own still wins. On Ethereum
  and Arbitrum Orbit no longer fills one in: the old ones rejected every Safe,
  so a position that needs one composes only when its package declares a
  store, and is otherwise refused by name.
- `verify_setup` reports, as advice, whether the Safe has a fallback handler
  (`safe_fallback_handler`); without one a Safe cannot receive the receipt
  some withdrawals hand back. It never changes `ready`, onboarding completion,
  a reviewed batch's simulation verdict or a migration's post-state check. The
  onboarding batch always offers the owners the fix (the standard
  CompatibilityFallbackHandler 1.4.1, which Orbit-created Safes already
  carry); a `compose_root` batch carries it only when a selected package
  declares request-then-collect exits (`async_actions`) on that chain.
  `get_onboarding_status` says so in `safe_health`, and simulating a
  deposit into a position with declared request-then-collect exits carries a
  plain warning (`exit_readiness`). Any handler already set counts as set.
  Nothing is refused.
- When an action its package declares as an exit request succeeds on
  mainnet, Orbit remembers it on this computer (`<state>/pending-collects/`),
  whether the agent or the owner page sent it; the declared collect on
  mainnet clears it. Mainnet only: a test-fork rehearsal records and clears
  nothing. A replay or a reverted transaction changes nothing.
- `get_portfolio` names a package position by its curator label, and a
  position whose governing package declares `async_actions` carries `collect`
  (`none`, `pending`, `ready`, `unknown`, a plain sentence, and a `next`
  only when ready). Readiness is a free `eth_call` of the declared collect,
  once per position per read. A held position whose collect would succeed
  reads `ready` even if this computer never saw the request. A provider
  failure, or a check slower than 5 seconds or past the read's 10-second
  budget, while a withdrawal is pending reads `unknown` ("We couldn't
  check …"), never "being processed". A read served from a healthy snapshot
  still checks; one served from the snapshot because the live read failed
  checks nothing. The check mints no simulation receipt. Only the package
  that governs a position names it.
- `get_onboarding_status` carries `async_actions.positions` for a Safe with a
  pending, ready or unchecked withdrawal; each row has the owner's sentence,
  and a `next` only when the withdrawal is ready to collect.
- The owner page's portfolio row for a position carrying `collect` shows only
  its `status_for_the_user` sentence in place of the row's usual Position/Debt
  caption; `state`, `next` and every id stay off the page.

## 0.1.0-rc.3 (2026-09-30)

- The crate, `--version` and the onboarding skill report `0.1.0-rc.3`.
- The optional transfer package is called Token Transfers, as on the owner
  page, in the skills, tool and argument descriptions, refusals, summaries
  and the transfer review rows; the token standard's name is no longer in
  any of them. The owner-words check and a skills guard reject it in relayed
  text. Package ids, tool names and the `erc20` target kind are unchanged,
  and the catalog's own package name still comes from the curator's signed
  manifest ("ERC20 Transfers") until the curator renames it; the owner page
  shows "Token Transfers" and finds the package under either name.
- New write-build tool `open_owner_wizard`: opens the owner setup page in the
  user's browser on this computer and answers `opened`, `tell_the_user` and
  `next`. The browser is opened on a one-time `/launch?code=…` link (single
  use even under concurrent redemption, 30 seconds; a wrong attempt leaves
  the live code intact); the owner token never enters chat, the answer or
  any command line. On a remote session (SSH in the environment or the
  parent chain, or a tmux/screen session that may be attached from another
  computer), on a Linux host without a display, when that check does not
  answer within 2 seconds, and whenever the launcher fails, `opened` is
  false and the answer offers chat. `owner-url --open` uses the same
  one-time link. New owner-page route `GET /launch`.
- After `record_onboarding_surface` with `wizard`, `next` is that call and
  then a wait, not a terminal command. The read-only build does not offer the
  wizard (`wizard_available: false`, `ask_first` offers only chat) and hands
  over to chat.
- With the wizard recorded, `create_operator_keystore.next`,
  `recovery_backup.next` and `get_onboarding_status.next` hand over to the
  wizard instead of the chat path. A saved backup's `recovery_backup.next`
  says it is saved.
- Fields an agent relays to the user are in owner words: `tell_the_user`
  (including the new `recovery_backup.tell_the_user`),
  `where_the_user_collects_it`, `readiness_note`, `summary`,
  `completion.reason`, `first_swap.<chain>.why` and a postponed
  `recovery_backup.next`. They name no host path, tool or command; the
  technical detail moves to `readiness_detail`, `completion.detail` and
  `first_swap.<chain>.detail`. `summary` is one plain line per step; the
  agent's instruction stays in `next`.
- A new backup's confirmation code is short (`XXXX-XXXX`), accepted with any
  case or spacing, and stored salted; a backup from an earlier release still
  confirms as typed. The file also carries it as `confirmation_code`.
- The onboarding `next` steps, network notes and setup requirements, and the
  network-related tool descriptions say "network connection" instead of
  "RPC". The connection check's own refusal messages are unchanged.
- Once setup is done (through the wizard or in chat, including a just-set-up
  empty Safe, whichever approval route finished it), `get_onboarding_status`
  carries `completion` for the Safe the status names; a verified
  completion sets `ready: true`, `disposition: "ready"`,
  `next = completion.next`, and withdraws stale stage, batch and readiness
  advice.
- Every tool description is under 2048 characters (`compose_root` was 2104).
- `get_billing_status` that meets a subscription collection or
  reconciliation in progress answers the last known picture (no
  reconciliation, nothing saved) with `in_progress: true` instead of failing.
  `present_subscription_quote` waits up to 5 seconds for it. Every
  "already in progress" refusal carries `data.code: "subscription_busy"`
  (quote, confirm, collect, re-review and the approval request alike); the
  subscription approval request names the same code in
  `pipeline_error_code` when its execution meets the lock, and
  `execute_action`/`simulate_action` refuse with the same typed code. Collection
  itself is still serialized. The owner page retries on that code, bounded,
  for reads, the quote, Continue's confirmation and the collect, and never
  shows it as a failed read.
- `present_subscription_quote` without a tier stages nothing and adds
  `held_review` (`tier`, `quote`, `payment`, `confirmed`): the review already
  held for this payer while its terms are current. A present with the same
  terms, concurrent or after confirmation, keeps the review, its revision and
  its confirmation. The owner page asks prices with one tier-less quote,
  shares identical quote requests in flight, and adopts a held review instead
  of staging its default plan over a confirmation the agent already has.
- The setup page's guardian funding plan read (funding and protection
  steps) retries by itself every 5 seconds, up to 6 times, after a failed
  read, instead of waiting for Check again or a status change. A read the
  page cancels itself is dropped, never shown as a failure. Check again
  after a spent round sends one read.
- The billing page re-reads a picture marked `in_progress` without clearing
  it from the screen, and Refresh starts a fresh set of re-reads.
- In the read-only build, `record_onboarding_surface` and the onboarding
  skill no longer ask "wizard or chat"; they follow `ask_first.choices`
  (chat only), and neither does `init`. The in-page fallback names the
  page's path: Settings, then Setup.
- `/api/onboarding/last-run` carries `stopped_code`: the typed stop code of
  the recorded run (the same code `run_quick_setup` returns). It is always
  present: `null` on older logs and on runs with no typed stop (waits, a
  person's step, completion).
- The inputs-differ refusal names `collect_inputs` as its `stopped_state`.
- `propose_onboarding_batch` adds `refusal_code` to a refused proposal:
  `not_proposer`, `hash_mismatch` or `refused` (null otherwise).
- `generate_onboarding_batch`: each `requirements_dropped` entry carries a
  typed `code` (`guardian_not_configured`, `value_not_configured`,
  `not_the_safe_owners`, `chain_did_not_answer`, or the drop reason's name).
- `get_onboarding_status.add_chain_in_progress` also lists an add-a-network
  setup whose answers were recorded before its first run (the owner left at
  the fund step, for example). A binding with nothing recorded is still not
  listed, nor is one whose last-run record exists but cannot be read.
- Owner page (no agent-facing change):
  - After a reload the page shows the same typed stop card with Try again
    as the one button, not "Ready to continue setup." (records written by
    earlier releases carry no stop code and read as before); the proposer,
    review and after-execution screens show it too. Until this chain's
    last-run record has been read, nothing runs by itself; a recorded stop
    (from the agent's run or another tab) takes back the page's
    continue-setup consent, and a new run drops the saved stop. If that
    record cannot be read, the page says so plainly and still runs nothing
    by itself.
  - A stop whose step the run had already reached holds until a new run or
    completion, in session and after a reload; a run error clears by itself
    only on completion and never while the network still does not answer.
  - The raw-evidence disclosure on Owner approvals no longer shows the
    agent's next step or the raw change and simulation evidence; a refused
    Safe-service proposal is worded from its typed code; what a batch leaves
    out is listed under "Not included in this approval" on the Owner
    approvals page and in the setup review (a missing guardian says nothing
    can pause the module and that adding one later needs another owner
    signature); failed package
    preparation (including a Safe saved but not yet active) and omitted or
    missing setup are described in owner words. Under a stop card, the
    proposer screen offers only Try again.
  - A decorated address in a name is shown in full inline (linked when the
    network is known, no copy control), never as raw text.

## 0.1.0-rc.2 (2026-09-29)

- The crate, `--version` and the onboarding skill report `0.1.0-rc.2`.
- Owner page wording (no agent-facing change): owner copy no longer says
  "RPC" (network connection, connection address, Change connection); every
  owner-visible address renders in full with copy and explorer link, named by
  role where Orbit knows it; a cancelled signature says "Sign again when
  you're ready." with the Sign button in the same card; "Check again" on an
  unconfirmed subscription payment re-reads the account (paid, not paid or
  still unknown) and never collects twice; a changed quote says so.
- Owner page: the signing stop and setup review say the owner's own words,
  never the agent's `next`/`on` sentence; "Check again" on "Setup status could
  not be read." no longer cancels a status read in flight (it shows
  "Checking…" until that read answers).
- Owner page: a typed setup stop (for example "New Safes can't be set up on
  Ethereum right now.") stays on screen after the run until a new run, the
  owner's Try again, or a status that reads the stopped step done; the page
  never re-runs the refused step by itself, also after it is left and opened
  again (a stopped run takes back the session's continue-setup consent).
- `run_quick_setup` returns `stopped_state`: the step a stop concerns, from
  the last-run record the run just wrote (null for a complete run or a stop
  that names no step).
- `send_fate` can return `Replaced` only for a known different hash at the
  send's nonce; the operator path passes no nonce holder, so in production a
  used nonce is `send_dropped`/`Gone`, never `Replaced` (deliberate).
- A setup send's broadcast record now carries the operator `nonce` it was
  made at. For an unconfirmed send, `/api/onboarding/last-run` reads the
  endpoint the setup run uses and returns `send_dropped` and
  `send_replaced`. `send_replaced: true` (with `send_dropped: true`): another
  transaction, known by a different hash, used its nonce, so it can never
  land. A used nonce whose holder cannot be determined (standard RPC cannot
  tell) is reported as `send_dropped` alone, never as replaced. `send_dropped: true`
  alone: past the executor's own confirmation window, the node no longer
  knows it and its nonce is unused. That is one node's view, not proof it
  never happened; the owner may try again because the run checks the chain
  first. `false` while it may still land, `null` when nothing can be
  claimed.
- `get_onboarding_status.batch_prerequisites.machine_source` says where
  `machine` came from: `setup_target` (the requested Safe, or the default
  context), `add_chain_destination` (the network's add-a-network record and
  its Safe-deployed receipt name it while that setup is not complete;
  `add_chain_source` gives that record's source Safe, address and chain id,
  and a requested source must match all three), `same_address` (an agent named the
  source and no setup record exists on that network: the configured Safe at
  the source's address) or `single_deployed` (a chain-only read's only
  deployed Safe, a guess). No default or guessed Safe is named while any
  setup placeholder is on the network. The owner page adopts only
  `setup_target`, or, when adding a network, the `add_chain_destination`
  whose source is the route's own.
- `get_onboarding_status {safe}` also returns `add_chain_in_progress`: the
  add-a-network setups actually in progress from that Safe (`chain`,
  `chain_id`): source matched by name, address and chain id, a run started
  and not completed, and not set aside. The owner page resumes the one in
  progress instead of asking for the network again, and always offers "Add a
  different network".
- New tool `set_aside_add_chain {safe, chain}` (local files): stops resuming
  an unfinished add-a-network setup. Its saved progress and receipts stay;
  running setup on that network again resumes it. Refused for another Safe's
  setup (`data.code: "set_aside_refused"`).
- `run_quick_setup` refuses an unreachable network RPC with
  `data.code: "rpc_unreachable"` (and `chain`; the endpoint in the message is
  redacted). `get_onboarding_status` carries `rpc_reachable {chain,
  reachable}`: a short chain-id read of the endpoint a setup run uses (the
  first configured one), however the status was scoped. The owner page says
  Orbit can't reach that network and keeps the card until that check says
  it answers.
- `finalize_root_update` refuses a root update whose root has moved on after
  an observed execution (set back or replaced) with `data.code:
  "root_update_moved"`. When the live root is neither the previous nor the
  reviewed one and no execution was observed, it answers
  `root_update_unknown`: the update may still be queued, so it is not told
  to prepare the change again.
- `finalize_root_update`, while the previous root is still live, now reads
  what happened to the reviewed transaction and answers with a typed
  `data.code`: `root_update_pending` (still to run),
  `root_update_superseded` (the owners used its nonce for another
  transaction, so it can never run; prepare the change again),
  `root_update_reverted`, `root_update_mismatch` or `root_update_unknown`,
  with `outcome` and `next`. Before, a rejected update read as "still
  pending" forever.
- `run_quick_setup.stopped_code` now types every refusal, not only Safe
  service faults: `module_deployment_disabled` when the network's module
  factory is closed to new Safes (refused before any Safe exists), and
  `setup_stopped` for any other halt, refusal or failed step. A wait
  (including a broadcast still confirming, or one that mined while the
  confirmation read failed) or a person's next step (such as funding the
  operator) has no code. The kind is decided where the run stops, from the
  verdict or the broadcast's typed outcome, never from the sentence. The owner
  page shows each refusal in one plain sentence with a next step.
- `get_onboarding_status.operator_funding` carries `send_amount`: the one
  amount to send, formatted as the agent's `next_action` states it. The fund
  stop shows this figure too, so the agent and the owner no longer see two
  roundings of one payment. `known_shortfall_amount` is the known shortfall
  alone: when the HYPE conversion is unavailable (or has expired on the
  page), the agent is asked for at least that part and the fund stop shows it
  with the reason. With nothing known yet, both say the amount is unknown.
- A Safe that Safe's service has not indexed yet is reported on the proposer
  stage with `code: "not_indexed"` (a wait, not an outage), and the agent's
  next step says to wait without redeploying or re-registering.
- `GET /api/global-mandate` without global limits also answers
  `per_safe_limits`: whether any configured Safe still has limits of its own.
  The owner page says transfers and swaps have no amount limit only when it
  is `false`.
- Activating global limits (G1) with an owner signature now answers with
  `outcome: "activated"` and `policy.mandate_version`, like the other
  approval answers.
- Before simulating or executing, Orbit re-reads the acting Safe's portfolio
  snapshot whenever its NAV is zero or negative, not only when it is older
  than three poll intervals. A Safe funded just after its last snapshot no
  longer has an in-limit action refused as
  `chains.max_nav_allocation_pct.unverifiable`.
- `simulate_action` on a Safe a mandate governs now runs on the same
  flow-evidence backend `execute_action` uses (the warm fork, or Tenderly when
  configured), so a governed transfer is priced and gets the same verdict as
  execute (for example `allow`, or `deny caps.per_tx`), not `deny
  pricing.unpriceable`. An explicit `backend: "eth_call"` on such a call is
  overridden, and `backend_override_ignored` says why. Ungoverned simulations
  keep the cheap `eth_call` default.
- New read tool `get_token_info {chain, token_address}`: checks that an
  address is a token contract on that chain and returns its `symbol` (Orbit's
  own list first, else the contract's `symbol()` within 5 s). It refuses with
  `data.code` `invalid_address` or `token_unverified`; nothing is saved.
- `get_erc20_allowlist` also returns `known_tokens` (the tokens Orbit knows on
  that chain, by symbol) and `token_symbols` (the symbol of each listed token
  it could read), with `token_symbol_sources` (`orbit` or `contract` per
  token) and `token_lookalikes` (a contract that calls itself by the symbol of
  a token Orbit knows at another address, mapped to that symbol). Symbols are
  read together, not one at a time.
- `get_token_info` also returns `source` (`orbit` or `contract`) and, for a
  contract using a known token's symbol, `lookalike_of` and a `note` ("Not the
  USDC Orbit knows…"). The owner page shows the full address beside every
  symbol that is not from Orbit's own list, and flags look-alikes.
- Fork simulations, owner-batch fork sessions and dev-target executions now
  take turns per chain on the warm fork. A second caller waits instead of
  interleaving; before, a concurrent simulation could erase another's
  transaction before it was measured. The readiness probe in `health_check`
  never waits for a turn: while the fork is in use, `fork_readiness.status`
  is `busy`.
- A fork or Tenderly simulation that measured balances and found every change
  zero for a harvest (transfer), swap or bridge, or for a token-moving
  position increase (deposit, deposit_vault, supply, add_collateral, loop_in,
  borrow, mint) with no measured accounting change, now leaves the notional unknown, so an
  increase is denied `pricing.unpriceable` instead of being priced at zero.
  Its explanation says the simulation measured no balance change and the
  remediation is to simulate again, or to give a position that always
  measures zero an accounting instruction, not to register an oracle feed.
  `approve_spender` and verbs only a manifest declares keep their rules.
- Execution tools send refusals of the caller's own input as JSON-RPC
  `-32602` (invalid params) with a typed `data.code`, not `-32603` (internal
  error): `unknown_param` (with `action` and `param`: the action has no such
  runtime param, and fixed values require a newly composed root),
  `invalid_params`, `unknown_machine`, `unknown_action` and
  `package_not_installed`. The message text is unchanged. `-32602` is not
  only about malformed input: execution tools have long used it, with a
  typed `data.code`, for refusals that depend on state, such as
  `simulation_required`, `simulation_stale`, `execution_paused`,
  `mandate_required`, `policy_denied`, `setup_incomplete`,
  `swapper_not_configured` and `config`. Branch on `data.code`, not on the
  JSON-RPC code. Only errors without a typed code stay `-32603`.
- `save_gas_top_up_draft`: when the values carry fixed `recipients` rows, the
  legacy `operator_amount` / `guardian_amount` are set to the operator's and
  guardian's row amounts, so they no longer show package defaults the rows
  replaced. The rows still decide what is sent. A role with no row receives
  nothing: its legacy value is kept only because the schema requires one, and
  `get_gas_top_up` lists it in `legacy_amounts_not_sent`.
- Homebrew: `orbit-mcp` and `orbit-mcp-readonly` no longer declare
  `conflicts_with`. On Homebrew with tap trust that made installing one load
  the other and fail ("Refusing to load formula … from untrusted tap") unless
  the whole tap was trusted. Each now refuses at install time when the other
  is installed, and says how to switch; one `brew trust --formula` line (or
  none, on older Homebrew) is enough.
- The install prompt runs `orbit-mcp init` before the health check, which
  needs a config.
- `compose_root` (and so `prepare_checkout`) now actually refuses a paid
  package without a drafted mandate with `data.code: "mandate_required"`.
  The rc.1 notes described this, but rc.1 sent `data: null` for that refusal;
  only `get_checkout_draft`'s `mandate_required` field was live in rc.1.
- `get_checkout_draft` also carries `mandate_pending_signature: true|false`:
  the draft names a paid package, the limits are drafted, and the owners
  have not signed them yet. Prepare is allowed; the limits are signed
  separately, under Approvals.
- `generate_onboarding_batch`'s `effect_review` names the Orbit `module`
  address, next to `operator` and `guardian`, so a reviewer can check which
  calls go to the module on record.

## 0.1.0-rc.1 (Dialectic Orbit)

- The product is now Dialectic Orbit, and every name an agent or a user
  types changed with it. There are no aliases and no migration: an install
  starts fresh under the new names.
  - Command: `orbit-mcp` is the one name, both for the CLI
    (`orbit-mcp onboard`, `orbit-mcp <tool>`) and for the stdio server an MCP
    host launches. The read-only build is `orbit-mcp-readonly` (installed as
    `orbit-mcp`); the watchdog is `orbit-watchdog`.
  - MCP server name: `orbit`. The diagnostic tool is `orbit_status`.
  - State: `~/.orbit`. Config: `~/.config/orbit/config.toml`. Self-update
    installs to `~/.orbit/bin`.
  - Environment: every product variable is `ORBIT_*`, and config overrides are
    `ORBIT__<SECTION>__<KEY>`. Keychain services: `orbit-operator`,
    `orbit-guardian`, `orbit-curator`.
  - Skills: `orbit-onboarding`, `orbit-portfolio`, `orbit-verify`.
  - Homebrew: `brew tap dialecticch/orbit`, then
    `brew install dialecticch/orbit/orbit-mcp` (or `…/orbit-mcp-readonly`).
    The Orbit tap follows prerelease tags too, so this installs 0.1.0-rc.1,
    and `brew upgrade` follows the next tag, prerelease or not.
  - Downloads the owner page and support bundle hand out are
    `orbit-recovery.json`, `orbit-operator-backup-<address>.txt` and
    `orbit-support-bundle.tar.gz`.
  The makinaX module, the `makinax` library and every on-chain identifier are
  unchanged.
- Three revert explanations were wrong and are corrected to match the module
  contract (makina-x @ 6168e175). `not_operator` and `not_guardian` now say the
  address being removed does not hold that role (`removeOperator` and
  `removeGuardian` are the only functions that raise them), not that the caller
  lacks it. `unauthorized_caller` now says the caller lacks the role the
  function needs: the Safe, the provider, an operator or a guardian. It is no
  longer described as an operator-only refusal. The codes are unchanged; only
  the explanation and remedy text changed.
- No earlier state directory is recognised at startup. Orbit reads only its
  own state directory; state kept anywhere else is not looked at, and a host
  that has none starts empty, with no warning.
- The curator's `412 permit2_allowance_required` is now its own credential
  outcome, a wait that says nothing was minted and nothing was charged. It
  used to read as "whether anything was minted or charged is unknown".
  `acquire_credential` does not count that submission toward the limit for
  unknown outcomes and keeps the same payment proof. The proof counts as
  chargeable until 5 minutes past its deadline, to allow for clock drift.
  The reason (and `next`) names that time. Once the quote has expired and
  until that time, `acquire_credential` does not resubmit the proof; it
  returns the same waiting reason. A call before the quote expires may
  resubmit the same proof, which is harmless: it is the same payment. Once that
  time has passed, the next call makes the record `requote_required`, because
  the unused proof can then never be charged, and `next` says to read a fresh
  quote with `get_credential_quote`; its reviewed preparation restores the
  approval. This happens only when the latest answer was the 412 and no later
  submission has an unknown outcome; a resubmission whose response is lost
  stays a recovery, never a second payment.
- A credential record never says "Nothing was charged" while any submission
  of its payment has an unknown outcome. A 412 after an earlier unknown
  submission keeps the recover-don't-mint wording. While a submission is in
  flight, the saved reason is "A payment submission was sent and its outcome
  is not known yet. Recover this exact review; do not mint again.", so a
  crash mid-call never leaves an earlier "Nothing was charged" behind.
- A curator `403` to a credential payment is no longer a refusal (the
  retired "maximum number of active keys" row). It is an unknown outcome:
  wait and recover the same payment; never pay again.
- `get_onboarding_status.protection`: when the instruction root cannot be
  read (an RPC error or the 5 second timeout), an unfunded guardian is
  `needs_funding` with `next_action: null`; `check_action` is the way
  forward until a check can tell which tool applies. It no longer points at
  `run_quick_setup`.
- `watchdog_unverified` after `prepare_watchdog` saves an extension lasts at
  most 180 seconds, and ends at once if the running watchdog reports an
  error after the save while still on its old configuration. The status then
  returns to `needs_watchdog`, with its action.
- Typed error data an agent can branch on, instead of parsing the message:
  `prepare_checkout` refuses a subscription package that cannot pay as
  published with `data.code: "package_update_required"` (only its publisher's
  update helps). `execute_subscription_approval` refuses a failed simulation
  with `data.code: "approval_simulation_failed"` and `data.cause`, the
  decoded known revert code (for example `price_feed_stale`) or null.
- A package catalog read from a host (https, or a loopback test curator) is
  used only when its signature verifies against the pinned curator. This
  covers `list_packages`, `install_package`, compose and setup package
  selection. Otherwise the read is refused and nothing is listed or
  installed. A host catalog whose curator has no pin (config or built-in) is
  no longer listed at all; the refusal says to pin that curator under
  `[packages.trusted_curators]` or to use a local catalog file. Every manifest the catalog names must match the row's
  `manifest_sha256`; a mismatch, or a host row without one, is listed under
  `rejected` and cannot be installed. Local file catalogs keep their rules.
- More typed error data. `get_checkout_draft` carries
  `mandate_required: true|false`, so a client can say before preparing that
  a paid package needs a drafted mandate. Catalog reads refuse with `data.code: "catalog_unpinned"` (no pin for the
  host catalog's curator) or `"catalog_unverified"` (the envelope does not
  verify); the message text is unchanged.
- An instruction key collision (two instruction sources define the same file
  differently) now refuses compose with `data.code:
  "instruction_key_collision"` and `data.collision: {file, sources}`.
  `run_quick_setup` records both in `corridor.composed`, and its `next` says
  that retrying won't help and that the curator must publish an update.
- `get_onboarding_status.protection` reports what an owner can act on first.
  An unfunded guardian is `needs_funding` even while a watchdog runs. A
  running watchdog that does not watch this Safe, such as an added network,
  is `needs_watchdog` (turn it on here too), not `watchdog_unverified`.
  `watchdog_unverified` now means that the running watchdog watches this
  Safe, or has just been extended to it, and has not reported a healthy cycle
  for it yet. On a network with no instruction root, `needs_funding` carries
  `next_action: get_protection_plan` for the exact Safe (then
  `enable_guardian_protection`), not `run_quick_setup`. `get_protection_plan`
  on a network with no instruction root (configuration-only) plans the
  guardian's gas from the agent wallet instead of refusing, and
  `enable_guardian_protection` then extends the running watchdog to it.
- Creating the agent wallet from the owner page returns the same public
  metadata and backup pointer the agent's `create_operator_keystore` call
  returns. The passphrase and keystore no longer travel in that response;
  the page fetches them through the recovery route only when a person
  clicks Copy or Download.

## 0.7.1-rc.2

- HyperCore order sizes in an order outcome (`sz`, `remaining_sz` and the
  sentence built from them) use the same trimmed form as every other Core size:
  `"5"`, not `"5.00000000"`. The value is unchanged; compare numerically, not
  as strings. The `state` an order resolves to is unchanged.
- Approval and choice questions during onboarding are laid out, not run on:
  the facts first as a short list in the message (one per line, full addresses
  on their own line), then one short question with the choices. Amounts,
  addresses, hashes and revisions stay out of the question line itself, which
  some chat apps render as one unformatted line. Same facts, same exact values.

## 0.7.1-rc.1

- Wizard and add-chain pages use a compact shared layout, consistent progress labels,
  clear primary actions, accessible utility icons and readable approval summaries.
  Actual approvals, unknown outcomes and signing safeguards remain explicit.
- Chat follows the selected chain's funding instruction before deployment, returns
  exact resume scope, and prioritizes incomplete deployment/ownership evidence over
  later package errors. Serving the portal does not prohibit using the CLI; signing
  actions share a transaction lock. Key creation no longer asks to recreate a guardian.
- Initial Base funding includes a package-access allowance and preparation fees when
  estimable, in addition to the greater of the starting gas reserve and current gas
  needs. Existing native/WETH balances are deducted; pending payments never become
  a request to purchase again. An allowance is not a price quote or spend consent.
- Credential consent retains the original purchase cap (+0.5%) and gas cap (+10%).
  Within-cap refreshes need no repeat approval; changed identity/scope or above-cap
  terms still require review. Unknown payments are recovered, not replaced.
- Audit fixes cover origin-scoped owner authentication, setup send serialization,
  immutable package/root provenance, concurrent registry updates, CCTP claim recovery,
  truthful bridge NAV failures and observed HyperCore order/fill resolution.

## RC37 rc.37

- **The operator is registered as the Safe service's proposer AFTER the
  handover, not before it.** It used to run between `module_deployed` and
  `ownership_transferred`, because the operator is the sole owner in that
  window and can register itself with no human signature. What that window
  produces does not survive leaving it: a delegate is qualified by its
  delegator, the handover removes the operator from the owner set, and the
  service drops a delegate whose delegator is no longer an owner. So the run
  gated the handover on a row that expired at the handover — and when the
  delegate could not be confirmed, the Safe stayed with the temporary operator
  and the reviewed batch could not be proposed by anyone.
- **The cost of that, stated rather than discovered:** on the `safe_service`
  route the delegator must now be one of the NEW owners, so registering the
  proposer needs a human signature and quick setup can no longer finish
  unattended on that route.
- **`owner_export` is therefore the DEFAULT transport** on the two working-kit
  networks. It needs no delegate, no service, and no signature beyond the one
  the owners give the batch itself. Pass `proposal_transport: "safe_service"`
  explicitly to put the batch in the Safe app instead, and accept the extra
  step.
- **Package installation, composition and batch generation now open at
  `module_deployed`**, which is the milestone they always meant. They keyed on
  `proposer_set` only because it used to sit immediately after — and they must
  finish before the handover, because the handover batch carries
  `setAllowedInstrRoot`.
- **A delegate the service no longer lists says what to do about it**: that it
  does not survive the handover and why, that re-registering with a current
  owner is harmless to repeat, and that `owner_export` needs no delegate at
  all. It used to report only that the row was absent.

## RC36 rc.36

- **Every tool now publishes MCP annotations** — `readOnlyHint`,
  `destructiveHint`, `idempotentHint`. A host can tell a read from a send
  without asking a human about both. The line: a call is read-only when it
  neither signs, nor moves value, nor leaves behind anything a later call
  consumes as authorization or input. So `get_swap_quote` and `get_first_action`
  are NOT read-only — they mint a `quote_id` that `execute_action` will honour —
  while `verify_setup`, `audit_package` and the two reconcilers are.
- **A HyperCore close is checked against the market grid**, like every other
  order. It was not, and HyperCore DISCARDS an off-grid order instead of
  rejecting it: the transaction mined and the position never moved. The refusal
  now names which of size or price is off, the nearest value on the grid, and
  how many decimal places the market takes.
- **An opening HyperCore order below the $10 minimum notional is refused here**,
  with the size you need, rather than at the venue after the gas is spent.
  **Closing has no minimum** and will not acquire one.
- **An enqueued Core order resolves.** `list_executions` answers filled,
  pending, no_fill, unreadable or unresolvable for the order's own `cloid` —
  never inferred from a position that moved for another reason. An unreadable
  Core is NOT a non-fill.
- **A weiroll failure with no revert reason names the token that is short.**
  "(empty revert reason)" was the same answer for a top-up short by a hair and
  one aimed at the wrong contract; it now reads "the Safe holds 0.00003 WETH and
  this needs 0.0005". Only the failing target, or the address that target
  approved, is named.
- **`list_incomplete_operations` takes `safe`, `limit` and `cursor`**, like
  `list_operations`. `notify_count` counts the rows RETURNED; when `truncated`
  is true, page before treating it as a total. Default and maximum are both 500.
- **`list_packages.chain` has always accepted `"base"`**; the schema said
  integer and now says both.
- **Arguments parsed as an address or a 32-byte hash publish a pattern.**
  Thirty-seven of them said "string". The `0x` prefix is optional, because the
  parser accepts it that way.
- **A NAV cap that cannot be checked names the positions responsible**, says
  whether global or per-chain NAV is missing, and states that exits, repays and
  deleveraging are unaffected. It no longer offers a snapshot refresh, which
  cannot make a stale feed fresh.
- **A HyperCore balance read retries** a transport failure or a 5xx twice before
  reporting the balance unreadable — never a 4xx, never a 429.

## RC30 owner portal and HyperEVM perps

- Review corrections to the above, all in rc.31 (each found by adversarial
  review of this branch, not by a test): the delegation pipe's confirmation is
  a `confirmation_id` minted by the call that SHOWED the card, carrying the
  exact action and spent on use — a bare `confirmed: true` could be sent on
  the first call and could not say which change was agreed to. Switching a
  market to CROSS always asks, at any multiplier, because with a perp cap set
  it lifts the agent's own account-wide order pause; only lowering or holding
  the leverage of a market already on cross is silent. The stop is re-read
  immediately before the send, not only before the preparation. The signing
  key's address must equal the configured operator. A `validUntil` that is
  present and unreadable is no longer read as "never expires"
  (`ExtraAgent.expiry_unreadable`). A failed market read refuses instead of
  printing "Not set" as the starting point on the consent card. The owner
  page's session cookie additionally requires `Sec-Fetch-Site: same-origin`
  or `none`, because cookies are not port-scoped and a page on another
  localhost port is same-site. `module_enabled: null` from a successful
  `health_check` now reaches the console's "could not check" card instead of
  its loading state. A portfolio sleeve whose net value is below zero says so
  rather than reading as one that is not there.
- The Hyperliquid delegation pipe (rc.31 C7): the owners can register THIS
  KIT's operator wallet as the Safe's Hyperliquid agent — `prepare_hyperliquid_signer`
  now accepts the operator alongside owner wallets, same action 9, same single
  owner-executed batch. Afterwards `apply_hyperliquid_account_change` makes
  leverage, cross/isolated and isolated-margin changes with no wallet, no
  pasted signature and no 1337 network. Called without `confirmed` it returns
  the card; a change that RAISES risk (leverage up, switching to isolated, or
  moving isolated margin in either direction) is refused until it is called
  again with `confirmed: true`, and a change that only lowers risk goes
  through on the first call. A starting point the exchange could not report
  counts as risk-raising, so nothing silent follows an unreadable read.
  Success is still the setting read back, never an HTTP 200, and both signing
  paths share one send-and-record so the ledger row is identical.
  `set_hyperliquid_agent_stopped` stops or resumes the Kit's use of the key
  for one Safe: immediate, local, proven by reading it back, and it says
  explicitly that the registration at Hyperliquid is NOT removed by it.
  `present_hyperliquid_account_action` / `submit_hyperliquid_account_signature`
  are unchanged and remain the path for an owner wallet signing by hand.
- Owner page access (rc.31 C9): the first load at a LOOPBACK host trades
  `?token=` for an HttpOnly, SameSite=Strict session cookie and redirects to
  `/`, so plain `http://localhost:<port>/` works from then on and the token
  stops living in browser history, screenshots and pasted links. `/api` accepts
  the bearer token exactly as before, from any host; the cookie is honoured
  ONLY for a loopback `Host`, which is what makes it safe — an
  Origin-against-Host comparison cannot stop DNS rebinding (the attacker's
  hostname appears in both and they agree), but an attacker cannot put a
  loopback name in `Host`. The PORT is deliberately not checked: reaching the
  page through an SSH forward uses whatever local port was free. A page with
  no token and no session now says "This page is not signed in …" after asking
  the server, instead of deciding from the query string — with a cookie and a
  clean URL the old check printed "no token" over a working session.
  `owner-url --open` hands the link to this machine's browser, opt-in and
  after printing it. The URL token is still long-lived; making it expire is
  not in this release.
- The module/operator postconditions (rc.31 B3): `finalize_setup`'s
  `postconditions` are now read at ONE block whose age is bounded, and the
  answer carries `postconditions.observed_at_block`. Unpinned, the root could
  come from a lagging endpoint while the module check came from a current one;
  and "is the module enabled?" is compared against a fixed `true`, so a stale
  yes has nothing to disagree with and passed on its own. Finalizing a
  reviewed batch pins the same pair. A chain whose head is too old to judge is
  refused with the endpoint sentence instead of answered.
- The owner check's recency (rc.31 B2, mechanism 1 of the two rc.30 named): a
  head BELOW one this Kit has already seen on the same chain is refused as a
  basis for reading who owns a Safe, whatever its timestamp says, because a
  higher block has been proven to exist. `chain_says` now takes the chain key,
  and the refusal reads "it offers block N … but block M has already been seen
  on this chain, so that answer describes the past". The floor is session
  state, never persisted, and re-anchoring a fork clears it for that chain —
  the one legitimate step backwards. This NARROWS the window rather than
  closing it: the first read of a session has nothing to be judged against,
  which is what mechanism 2 (fan the height read out, take the maximum) is
  for, and that is still open.
- The perp cap's isolation check (rc.31 B1, closing a limitation rc.30
  disclosed): "no other market is on isolated margin" is a negative concluded
  from the exchange's position list, and it is now refused unless the pinned
  block agrees the list could be complete. Two exact contradictions refuse:
  the exchange listing no positions while the pinned block shows the account
  holding position notional, and the exchange omitting the market the order
  touches while the pinned block shows a position in it. The order is refused
  with `isolation mode unverifiable: …`, which says which evidence is missing
  and never claims the account IS isolated. Sizes are not compared — marks
  drift between an unpinned view and a pinned block, presence does not. The
  check runs only when the list reported nothing isolated; a list that already
  found isolation has given the conservative answer.
- `get_portfolio` (rc.30 Spec 1, Gap C): the fleet answer's `global.nav.amount`
  now includes Hyperliquid Core (spot we can price plus perp account equity)
  when the EVM roll-up is verifiable; `global.nav.evm_amount` keeps the EVM-only
  figure, `global.nav.core_included` says whether Core's value is actually
  inside `global.nav.amount` (rc.31: it is true only when the headline was
  replaced by the sleeve total — previously it was true whenever a HyperEVM
  Safe was configured, including on the paths where the headline stayed the
  EVM figure and Core sat outside it; when Core is read but stays outside, one
  warning now says so), `global.nav.partial` says whether any counted input is
  estimated, stale, cached or missing. This corrects the rc.28 note that said Core rode
  beside the NAV. Both the fleet and the per-Safe answer carry `sleeves`
  (`defi_usd`, `spot_usd`, `perps_equity_usd`, `bridges_usd`, `total_usd`,
  `partial`, `cached`, `unverified` sentences, the NAV rule) computed once by
  the Kit and `summary`: sentences the agent relays verbatim ("Your portfolio
  is $T: $X in DeFi, $Y in spot and $Z of perp equity on Hyperliquid (1 open
  position: ETH short 1.5 ETH at cross 20×, PnL -$55.00). Perp notional $4,500.00
  is exposure, not value.", then one sentence per estimated, cached or missing
  part). Never echo `aggregation_status`, `usd_value_issue` or issue codes.
- Core reads under a Hyperliquid 429 or timeout: the Kit keeps the last complete
  read per account in memory and serves it with `positions_source: "cached"`
  (`spot.source` / `native_perps.positions.source` likewise), provenance
  `stale`, `complete: false` and a `*_from_last_good_read` issue; an account
  never answers `rows: []` with `complete: true` unless Hyperliquid said so.
  A first-ever failure is `unavailable` with no rows, which the console shows
  as busy, never flat. `native_perps.rate_limited_until_ms` carries the retry
  hint when the exchange sent one.
- Perp rows carry `mark_price_usd` (Info context mark), `leverage {type,
  value}` (the exchange's margin schedule; a different thing from the G1
  `max_perp_leverage` cap), `margin_used_usd`, `funding_paid_usd` (cumulative,
  signed as Hyperliquid reports it), `return_on_equity_pct`, `max_leverage`
  (from the L1Read precompile at the pinned block, only when the precompile
  names the same coin) and `perp_index`. The account carries
  `gross_notional_usd`, `account_leverage` (gross notional ÷ equity, absent
  when equity is not positive), `funding_paid_usd`, `positions_source` and
  `positions_observed_at_ms`.
- `global.chain_allocation`: the HyperEVM row folds the counted Core value
  in (`core_usd` on that row); a partial Core read makes the chart
  unavailable with a plain reason instead of a row that is too small.
- `list_known_positions` answers `{safe, safe_source, result: [...]}` as before
  and, for a HyperEVM Safe, appends one `venue: "hypercore", kind: "perp"`
  entry per open Core position (signed size and notional are exposure; the
  account equity is what counts) and one `kind: "spot"` entry per priced,
  counted Core spot balance, plus `core_positions_source` and `core_notes`.

- Hyperliquid signer (rc.30 Spec 2, Gap A): `get_hyperliquid_signer_status`
  reads the Safe's owners and Hyperliquid's `extraAgents` list, the only
  source of "registered", and answers `state`
  (`not_registered` | `registering` | `approved_waiting` | `registered` |
  `read_failed` | `unavailable` off HyperEVM) with the sentence to relay as
  `summary`; a prepared or executed batch never makes a wallet "registered".
  `prepare_hyperliquid_signer(safe, expected_safe, expected_chain_id,
  wallets[], name?)` builds one owner batch with one CoreWriter
  `sendRawAction` call per wallet (encoding version 1, action 9 "add API
  wallet", `abi.encode(address, string)`, bytes pinned in a test), simulates
  it on a fork, records it beside the Core HYPE top-up artifacts and returns
  `consent_line` (the Spec 2 §4 sentence per wallet) that must be shown and
  approved explicitly before the batch is proposed. It refuses wallets that
  are not current owners, wallets Hyperliquid already lists (`prepared:
  false`, "Already registered"), wallets Hyperliquid listed before and no
  longer does (never reused), a clashing name, and a second batch while one
  awaits execution. Names are letters, digits and dashes; several wallets get
  `-2`, `-3` suffixes. The Info base URL honours
  `MAKINAX_HYPERLIQUID_INFO_URL` only when it points at loopback, for
  acceptance mocks.

- Hyperliquid transfers (rc.30 Spec 4, P1 from rc.29 testing): the
  "Hyperliquid Core" block leaves the Portfolio page. Stranded forwarder HYPE
  is one uncounted row in the Spot · Hyperliquid Core panel ("HYPE (stranded)
  · N HYPE", "Held by the Kit's gas forwarder, not your Safe · Not counted",
  the escrow sentences behind Details). Settings → Permissions → Perp markets
  gains a compact "Hyperliquid transfers" card below the signer section: three
  state lines (Core HYPE for withdrawals with "enough for N withdrawals" at
  0.01 HYPE each; the 1 USDC spot fee reserve; the pending or executed top-up
  line with Open your Safe), one primary "Top up Core HYPE" that opens the
  unchanged R28-08b top-up screen as its own view with "Back to Perp markets",
  and three closed disclosures (How transfers work, Stranded forwarder HYPE,
  Technical details with everything "Source and coverage" showed). Hidden off
  chain 999. Tools and the top-up batch semantics are unchanged;
  `get_portfolio` still carries `core_accounts[].forwarder_escrow`.

- Hyperliquid account settings (rc.30 Spec 3, Gap A): three tools.
  `get_hyperliquid_account_settings` returns the mandate's perp cap as a
  separate read-only line, the registered signer wallets (owner wallets
  Hyperliquid lists as agents) and one row per market (open positions plus
  the saved perp markets) with the exchange's current margin setting, margin
  used and whether agent orders are paused there (isolated).
  `present_hyperliquid_account_action(safe, expected_safe, expected_chain_id,
  action)` builds the card (headline, rows, the verbatim consequence
  sentence) and the exact EIP-712 typed data (`Agent {source, connectionId}`
  under domain Exchange/1/1337, connectionId = keccak of the msgpack action,
  the nonce and the absent-vault marker, pinned against an eth_account
  vector) with `signing.kind = "eip712"`, the wallet-prompt path and the
  `cast wallet sign --data` command; `etherscan_supported` is false because
  Etherscan's sign-message page is personal_sign only. Presentations are
  valid five minutes. `submit_hyperliquid_account_signature(presentation_id,
  signature)` recovers the signer from the typed-data hash, requires it to be
  a registered agent that is also a Safe owner, names a text-message
  (EIP-191) signature as the wrong kind, posts to `/exchange`
  (`MAKINAX_HYPERLIQUID_EXCHANGE_URL` on loopback for mocks), consumes the
  presentation, reads the setting back and answers the Spec 3 §4 card
  (confirmed, submitted, signer_not_registered, signer_mismatch, wrong_kind,
  expired, rejected with the plain reason, busy, open_orders, nonce). Each
  action records one Activity operation (kind hyperliquid_account_action).
  The exchange leverage is a margin schedule and never a policy input.

- Chat onboarding keeps moving (rc.30 Spec 5, P2 from rc.29 testing). The
  onboarding skill states the rule: setup is one linear flow, the agent does
  the next step in the same turn and stops only for inputs it cannot know,
  explicit consent (paying, sending a batch to the owners, enabling
  protection with a spend) or an action the user takes outside the chat, and
  at such a stop names the one thing it needs with amount, unit, network and
  address. Four spurious stops lost their wording: `keystore_next` names
  `create_operator_keystore` now (the terminal alternative only on request);
  `record_quick_setup_inputs.next` reads "Owners and threshold are recorded.
  Now `run_quick_setup` …" with the shell form under `command_alternative`;
  `compose_root.next` names `generate_onboarding_batch` (or
  `propose_global_mandate` first when the packages need one) and the mandate
  sentence moved to `mandate_note`; `enable_guardian_protection` gains
  `next` ("Protection is on. Now `get_onboarding_status` …"). The real stops
  say what follows: `create_operator_keystore.next` waits for the backup
  acknowledgement then `record_rpc_profile`; `proposer_next` waits for the
  owner's word then `run_quick_setup`; `generate_onboarding_batch.next` and
  `propose_onboarding_batch.next` wait for execution then
  `get_onboarding_status` and `run_quick_setup`; `complete_next` /
  `working_kit_next` name install, compose and the batch in order. The
  optional permissions are one question ("Ask once about the optional
  permissions together"). The operator gas ask is built from the
  `operator_funding` block: `run_quick_setup` carries that block when it
  stops at `operator_ready` and its `next` reads "Send 0.0035 ETH on Base to
  the operator wallet 0x… . This is the starting amount at current fees …",
  amount from `known_shortfall_wei` when readable and complete, else
  `recommended_initial_wei`, at most four decimals; `get_onboarding_status`
  rewrites the same stop the same way. Completion: `completion.safe_funding`
  `{address, network, suggested, funded}` (suggested = the registered
  first-action tokens, USDC first, never the native unit) and two
  `completion.next` states: unfunded → "Setup is verified and the Safe is
  empty. Tell the user they can fund it now: send Base assets to 0x…;
  supported first-action tokens are …; then `get_balances` fresh=true …";
  funded → "Everything is ready. Offer exactly these four next moves …". The
  chat rail gains the deposit step between protection and completion
  (`aha_deposit`, satisfied by any non-zero snapshot balance, recorded when
  completion sees funds). The skill's completion paragraph follows
  `completion.next` with the menu routing and keeps verification details out
  of the completion message.
- Hyperliquid account settings correction (Spec 3 §8, Curator): the pause is
  account-wide. `get_hyperliquid_account_settings` carries
  `agent_orders_paused` and `agent_orders_paused_line` at account level (any
  isolated market and a perp cap set); rows lose the per-row suffix; the
  switch-to-isolated consequence reads "While any market on this account is
  isolated and a perp leverage cap is set, your agent cannot open or increase
  any perp position on this Safe. …" or, with no cap, "Your agent's mandate
  sets no perp cap, so nothing pauses; existing positions stay."; switch to
  cross reads "Your agent can open perp positions again once no market on
  this account is isolated." The present card's rows carry `signer_names`.

- HyperCore class transfers (rc.30 Gap B, action 7 `usdClassTransfer`): the
  captured amount is the perp collateral's 6-decimal unit (`amount_6dp`; the
  package's action-7 slot is raw 6-decimal USDC, `1000000` = 1 USDC), pinned
  as the exact 68-byte payload and the full `sendRawAction` calldata for
  1.000000 USDC in both directions. The preflight now evaluates the transfer
  instead of refusing it unread: to perp needs spot USDC above the 1 USDC fee
  margin (`spot_margin_required`), to spot needs the perp account's
  withdrawable USDC (`perp_withdrawable_insufficient`), an unreadable side is
  `core_balance_unverified`, and a valuation the Kit cannot verify (the
  exchange's account value against the margin precompile at the current
  block, within one cent, the R28-05 check) is `core_valuation_unverified`;
  the withdraw-gas margin is a note on a class transfer, never a block. The
  plan carries the perp side and expected balances after; a sent transfer
  reports `kind: "class_transfer"` with its direction and is judged on the
  spot side's move, ten minutes to "not reflected".
- A Safe that moved on (rc.30 E40, from the user's live rc.29 Base run): the
  Kit verified the identity of a TRANSACTION where it should have verified the
  identity of an OUTCOME, and an ordinary owner addition became a dead end.
  The observer now matches both of the Safe's own results — `ExecutionSuccess`
  and `ExecutionFailure` — by exact digest, over a span read in bounded pages,
  so `execution_status` has four values: `confirmed`, `reverted` (it ran and
  an inner call failed, spending the nonce), `not_observed` (the nonce moved
  and neither event exists over a span the Kit covered, so it never ran) and
  `unknown` (a read did not answer). Only the first two of those may ever be
  told to a user as final, and nothing says "was not sent" from a read that
  did not answer. One predicate decides whether a review can still become a
  transaction — expired, reverted, or never ran — and it is what preparation
  and replacement consult: a dead review no longer blocks preparing the
  current draft, no longer answers as the current checkout, and no longer
  refuses replacement, while a review that can still run keeps every guard it
  had. Finalization accepts the reviewed outcome whatever nonce delivered it,
  with the root proved three ways (recomputed from the rootfile's own bytes,
  equal to the recorded root, equal to the live root) and the module and
  operator checks kept, because a 32-byte match is only meaningful over a tree
  this Kit can rebuild. An owner added since setup is reported as what it is,
  with the sentence naming it and what to do, beside — never through — the
  strict owner-set predicate every authority gate still evaluates. Onboarding
  no longer rewinds to "deploy" while a Safe and module exist on chain; the
  unfinished handoff is named as its own stage. `health_check` reports
  `root_state` (matched, stale local pin, unknown root, not configured,
  unreadable) so a live root the Kit itself composed stops reading as an
  unconfigured Safe. No `next` tells a user to avoid the owner page any more:
  where the single-signer constraint matters it says the page is already
  served and how to open it, and the proposer instruction describes what the
  Safe app actually shows.
- Subscription page, the honest flow (rc.30 E13, from the user's live
  rc.29 Base run): "Approve one payment" ran quote, confirm and `check_now`
  before any approval existed, wrote the "Payment sent, confirming" marker
  before the call and cleared it only for five known refusals, so a curator
  that collected nothing read as a sent payment; nothing was approved or
  paid. Now three steps with one consent: Plan (Continue confirms the terms
  Kit-locally and spends nothing) → Approval (the prepared review with
  "Approve N USDC" executing through the signed pipeline; "Approval
  confirmed." on the receipt; an existing exact allowance skips straight
  on) → Collection (one `check_now` on the receipt, typed outcomes: "Payment
  sent, confirming" only for `pending` with a transaction hash or a pulled
  payment; every other outcome says nothing was collected with its own next
  step; the sent marker is written after the reply; a reload derives the
  step from billing progress and never shows a fresh Approve while a
  collection is unresolved). Activity: the owners' approval is a Payments
  row "Subscription approval · N USDC to the Basic plan" and the curator's
  collection "Subscription payment · Basic · collected / not collected yet
  / pending". Chat `collect_next` relays `collect.outcome` in the user's
  words and never says "sent" before the curator accepted the request. The
  `propose_global_mandate` seen in the rc.29 click was the mandate panel's
  interview read on the page the click navigated to (the legacy approvals
  page); the subscription flow at this head mounts no mandate panel, and
  E31 replaces that read with a read tool.
- Second-signer refusal (rc.30 E22): the lock records what kind of process
  holds it (owner page, agent session, command line) and every refusal is
  one line under 120 characters: "The owner page is open and holds this
  Safe. Use it to continue, or close it to use the command line." / "Your
  agent's session holds this Safe. Continue there, or stop it to use the
  command line." / "Another makinax process (pid N) holds this Safe. Stop
  it, then run this again."; `owner-serve` beside an agent session says
  "Your agent's session holds this Safe and serves the owner page. Run
  `makinax owner-url` to open it, or stop that session first." The full
  explanation moves to the debug log.
- Hedged reads (rc.30 E2 follow-ups from the Curator): the "cannot answer"
  classification keys on the archive, pruned, rate-limit phrasing and the
  -32601/-32005 codes only, and never reads the error text of `eth_call`,
  `eth_estimateGas` or a broadcast, so a revert reason that mentions a
  limit reaches the caller as a revert; two endpoints returning receipts
  for the same hash that disagree on block or status are refused as a
  conflict naming both, never picked in endpoint order. The reused-
  preparation sentence on a fresh credential quote comes from the record
  (`preparation_reused`), so it survives a reload.
- Package-access payment under a public fallback RPC (rc.30 E2, from the
  live rc.29 Base run): the provider hedges every read across all
  endpoints and took the first answer, and two answers a public fallback
  gives faster than the primary are not answers. A JSON-RPC error saying
  the endpoint cannot serve the request (archive, pruned, missing trie node,
  a method it lacks, its own rate limit) is now a transport failure, so the
  hedge takes the next endpoint; a receipt read asks every endpoint and
  prefers any receipt over another endpoint's `null`, and the primary's
  `null` over a fallback's. Credential preparation reports a receipt the
  network refused to serve as `unreadable` with its hash (no rebroadcast,
  no error hiding the attempt); the credential record carries
  `receipts_unreadable`, `completed_preparation_steps` and a `next` that
  says to call `acquire_credential` again with the same revision. A
  preparation whose price expired before payment is re-read on the next
  quote and, once its steps are confirmed, requotes with them kept, so the
  fresh quote carries no wrap and no Permit2 approval. The wizard's
  package-access screen gains the missing states: "Payment check paused."
  with a working Try again, "The price expired while checking." and "The
  price expired." (preparation kept) with Get a new price, the reused-
  preparation sentence on the fresh quote, a "Price valid for N min" line,
  a timer that flips a quote to expired by itself, and a Change RPC ghost
  when the connection cannot confirm receipts; the paused sentence names
  the endpoint role that refused ("Your fallback RPC can’t read receipts…")
  from the record's `receipts_refused_by`. Folded from the E1 review: the
  Safe service's own text moves out of the chat `next` into `detail`, and
  the proposer card says "The key is saved. Safe’s service is still busy;
  owner export continues without it." while the check re-runs, offering
  Replace once a key is configured. `makinax init` keeps the
  measured public endpoint as the default and says in the template that
  setup needs a private endpoint, with the public one as a read fallback.
- Proposer step under a busy Safe service (rc.30 E1, from the live rc.29 Base
  run): every Safe-service failure now reaches the wizard typed. The
  proposer-check path's own failure sentences carry the unreachable and
  service-error markers, the four codes are read anywhere in a reason (the
  runner, executor and driver wrap a step's reason in their own sentence),
  and `run_quick_setup` reports `stopped_code` beside `stopped`. The wizard's
  proposer screen keys on the stage code or the run's stop code and lands on
  the calm card either way: one sentence, "Use owner export" as the one
  primary, and on rate-limit and quota codes a line linking the free key page
  plus an inline "Add a Safe API key" field (password input, saved through the
  Safe-service settings, then the check runs again; hidden when the host
  manages the key). The wizard's bottom bar gains "Add Safe API key" beside
  "Change RPC"; Settings → Safe → Safe API key links the key page; the Safe
  page's unknown-proposer sentence names the key. Chat: the busy-service
  `next` names owner export first and the key second, never asked for in chat.
- Hyperliquid account settings (Spec 3 §8, correction): the consequence
  sentences now land in the card itself ("While any market on this account
  is isolated and a perp leverage cap is set, your agent cannot open or
  increase any perp position on this Safe. …", the no-cap variant, and the
  cross sentence), and one predicate (`hypercore_account::leverage_is_isolated`)
  defines "isolated" for both the R28-05 cap and the settings rows.

## RC29 onboarding and owner-portal repair

- Gas top-ups and token transfers (journey 5, W1, W2, W5): the two editors
  are read-mode lists whose rows are the review. "Gas top-ups." lists each
  wallet (Agent wallet, Guardian wallet, Wallet n) with its amount per top-up,
  Change and Remove on the row, "Add a wallet" when the package supports
  recipients, one primary ("Save and continue" in the wizard, "Save and add
  to pending changes" in Manage) that saves the draft and confirms it in one
  click, Skip for now or Cancel beside it, one footer line, and the approved
  list behind "Approved today" with formatted amounts and the root behind a
  nested disclosure; row problems read "Enter a wallet address.", "This
  wallet is already listed.", "Enter an amount like 0.0005."; the HyperCore
  deposit address gets one sentence. "Token transfers." lists token → wallet
  rows the same way, with "Continue without transfers" as the primary when
  the list is empty and the change count as a small line. Editor errors are
  the shared card with W5's sentences ("These settings changed elsewhere.
  Reload them and try again.", "You can list up to 64 wallets.", "This isn't
  a token on Base.", …). Curator's read of 8b81493: the key-issued
  settling state headlines "Access key issued."; free access is keyed on the
  billing mode, so a transient "no tier registry" reason reads as payments
  paused; a first activation's sign screen says "First mandate: N settings
  set."
- Mandate update (journey 4, V2 to V4 as amended by the Curator): a global
  proposal now carries `changes`, `loosenings` and `tightenings` from a
  backend classifier (`policy::global::diff_global`) with pinned directions:
  a higher per-action, daily, concentration, leverage, exit-capacity, cadence
  or review threshold loosens; a cap going set to unset loosens; the perp cap
  absent to a value or to "no perps" tightens, "no perps" to a value or any
  value to absent loosens; a lower review mode, a shorter review window,
  removed quiet hours, longer staleness thresholds, market data no longer
  required, the breaker off, debt allowed and denied ids removed loosen;
  the review expiry multiplier is a change with no direction. The sign screen
  opens with "Approve mandate v7." and one sentence ("2 settings change; 1 of
  them loosens what your agent may do. Sign before 01:00 tomorrow."), then
  the what-changes rows (name, v6 value → v7 value, tagged loosens /
  tightens / changes, with "none" shown by its signed meaning: No review, No
  recipients allowed, Same as per-action cap, Inherits global, No cap), then
  "Sign with your wallet" as the only primary with one owner-check line; the
  full settings table, the selected feeds, the exact message and "Sign
  another way" sit behind Details; the schema pill, the WalletConnect note
  and the actor lines are gone. Outcomes are sentences ("Mandate v7 is
  active.", "Signed, but not yet active." with "you won't need to sign
  twice" only while the page still holds the signature and activation is not
  in a changed state, "This wallet can't approve.", …) with one action and
  the server's words behind Technical details; proposal lists say "Awaiting
  your signature", "Active", "Expired", "Replaced" and "Proposed by your
  agent" / "Proposed here". The proposal confirmation reads "Proposal v7 is
  ready for your owners." with the consequence line as a paragraph, the
  changed rows, "Review and sign" as the primary and the values, preview and
  id behind Details. The rollback text says what stays per Safe (per-action
  cap, daily deployment, position concentration) and what goes (protocol
  concentration, leverage caps, chain allocation).
- Journey 3 follow-ups (Product and Curator): a submitted credential payment
  with an unknown outcome reads "Payment sent." and "Waiting for the issuer
  to confirm. Nothing is charged twice." with Check again and the same-proof
  resend inside the quote window; a key that exists while the fee settles
  dwells on "Your access key is ready; the payment is still settling." with
  Continue instead of advancing by itself; a reverted setup transaction says
  so; `pulled` with a current layer reads "Your plan is active until <date>."
  and names the package to install; `disabled` branches on the curator's
  reason (unbound key, payments paused, free for now); a cooldown answer reads
  "Checked a moment ago. Try again in N s."; every outcome card keeps one
  action.
- Packages, subscription and payment (journey 3, U1, U3, U4): the credential
  screen has one headline, one sentence and one primary per Kit status
  ("One-time payment of 0.0021 WETH from your agent wallet…" with Pay, "This
  price has expired." with Get a new price, "Your agent wallet needs about
  0.0006 ETH more…" with Check again, "Paying…" while verifying, "Payment
  did not go through." with Get a new price or Try again, "Your payment is
  recorded." with Copy details for your agent); a payment that is still
  settling reads "Your access key is ready; the payment is still settling.
  You won't be asked to pay again." with Check again as the primary and the
  same-proof resend as the only retry inside the quote window, and nothing
  reads paid or active until the fee transfer is observed; the curator's
  words, wrap, fees, Permit2, payer, recipient, reserve and expiry sit behind
  Technical details. Collection outcomes are sentences ("Payment sent,
  confirming.", "The approval is larger than one payment.", "Your Safe needs
  more USDC.", …) with one action each and identifiers behind Technical
  details. Manage → Packages: a missing credential reads "Package access
  isn't set up for this Safe." with "Set up package access" opening the same
  credential screen in Manage; cards show "Installed" / "Installed on Base",
  "Basic plan" / "Pro plan" / "Free", the button is "Install" or "Update",
  the permissions note appears once above the list, success is one line
  with the receipt behind Details, and the catalog line reads "Updated
  21:14" or "Couldn't refresh; showing the last list." Chat's
  `credential_setup_required` sentence says package access isn't set up and
  nothing was paid.
- Add-chain credential on a non-Base destination (journey 2, T1 as amended
  by the Curator, and T2): every catalog read needs a Safe-bound key, free
  tier included, and a key follows its Safe address across chains, so the
  screen shows only when no key exists for this exact address and never
  offers free packages. A Kit-deployed Safe reads "Package access is set up
  on Base." with "Set up Base for this Safe" as the primary (the same address
  then unlocks packages here); an adopted Safe reads "Package access isn't
  available for this Safe yet." with "Copy details for your agent"; both have
  Check again and the issuance sentence behind "Learn why". Chat's `next` for
  `credential_unavailable_on_chain` says the same, with the issuance sentence
  in `detail`. The add-chain context screens ask "Which Safe are you adding
  a chain to?" or say "This link is out of date." with Open Manage.
- Agent wallet (FLOW.md merge): "Create your agent's wallet." creates the key
  and the same corridor shows "Save your backup." with Download backup as the
  primary, then "I've saved it, continue" (a backup already on record shows
  Continue); the copy buttons sit behind "Copy parts separately". The
  reconnect runs by itself once the backup is acknowledged or on arrival with
  a saved key, as "Reconnecting your agent wallet."; a person sees it only
  when it fails, as one sentence with Try again. The completion card keeps
  Open console as its only action, with "Add networks and paid packages any
  time from Manage." as one line.
- Onboarding gather (Product's FLOW.md merges): the owner questions are one
  screen, "Who owns your Safe?", with every owner row, "Add another owner"
  inline and approvals as one sentence-select ("Any 2 of 2 must approve",
  defaulting to every owner; an inherited add-chain threshold is kept); the
  connection question shows the endpoint field inline under "Private
  endpoint"; the order is route, owners, connection, payment, packages,
  confirm; the confirm screen shows "Approvals 2 of 2" and keeps the RPC URL
  and more than two owner addresses behind Details; a record failure is a
  trouble card. Add-chain starts on the pre-filled owners screen with its
  provenance line.
- Resume corridor (Acceptance J1-F1 to F4): reloading the owner page mid-setup
  lands on the setup again, because the boot rail read is scoped to the one
  configured Safe on the onboarding chain instead of being refused as
  chain-only; a setup opened without a Safe (a bare setup tab) resolves to
  the configured Safe the status names, with a replace navigation that
  records nothing; the "choose the intended context" screen asks "Which Safe
  did you mean?" with one sentence and the Safe rows as the action; the
  rail's proposer wait for the owner reads "Add your agent as a proposer in
  your Safe app (Settings → Add proposer). ORBIT checks until it appears;
  nothing is sent until then." (the chat instruction with tool names stays
  for agents); and the raw rail sentence under "Create your agent wallet"
  sits behind Technical details. The last red boxes in the wizard and the
  owner shell (review inline run error, legacy finish step, prepare step's
  run error, proposer and simulation notes, pending-proposals and setup
  status notes) are trouble cards or plain lines.
- Owner wizard trouble cards (journey 1 F3–F6): every red box is gone. One
  shared card shows one calm sentence saying what happened and what happens
  next, exactly one primary action, at most one secondary, and the raw
  backend or exception text only behind "Technical details". Envelope
  outcomes read "ORBIT can't reach your Kit." (Reconnect), "Your Kit answered
  in a way ORBIT didn't expect." (Reload), "Could not check <network> right
  now." (Check again) and "<network> isn't configured on this Kit yet." (Open
  Settings); a failed, unreadable or contradicted stage says "<Stage> didn't
  finish.", "<Stage> could not be checked." or "Saved progress and the chain
  disagree." with one action; a run error says "Setup stopped before
  finishing. Check the current status before continuing." and a runner stop
  "Setup paused at <stage>." with the runner's prose behind the disclosure;
  package, keystore, backup, RPC, credential, review and proposer errors
  follow the same shape with source-specific sentences. The actor lines
  ("Your move.", "Ours. This is a bug…") are gone.
- Watchdog under a lagging RPC (B1b): when `eth_getLogs` answers "block
  range extends beyond current head block" (-32602) because the logs backend
  is behind the block-number backend, the poll asks once more one block
  below the head and reads that; if the backend still lags, the poll is a
  transient lag, not a failed cycle: the cursor does not move, the cycle
  stays healthy, nothing is resent or restarted, and only five consecutive
  lags on one Safe are reported as an error. `prepare_watchdog` on a daemon
  that already watches the exact scope but has not yet reported a healthy
  cycle answers `status: verifying` with the cycle, never HTTP 400.
- Protection step (B1a): every `protection.status` has one calm sentence
  and one primary action. `unknown` ("Guardian balance could not be read.
  Check again in a moment."), `watchdog_unverified` ("Protection is running
  but hasn't reported a healthy cycle for this Safe yet. Give it a minute,
  then check again; nothing is started twice.") and `unsupported_host`
  ("Protection can't run on this computer. …") no longer dead-end; the
  daemon's own words stay in `cycle.error` and behind Technical details. The
  wizard's enable-watchdog screen is "Turn on protection." with one plan
  sentence (already enough / sent from your agent wallet / sent from your
  Safe with the approved gas top-up permission), rows behind Details, a
  pending enable shown as "Your last "Enable watchdog" is still being
  confirmed" with Check again, a refused enable as "Protection was not
  enabled. Nothing was sent." with Try again, and a refused agent-wallet gas
  transfer offering "Fund the guardian directly" with the guardian address
  and exact shortfall; the pending lock also clears when the backend says
  `none`.
- Proposer step when Safe's transaction service is rate-limited, over quota,
  unreachable or erroring (B2): the rail's `could_not_observe` status on
  `proposer_set` carries a typed `code` (`rate_limited`, `monthly_quota`,
  `unreachable`, `service_error`; absent when the service is not what failed),
  derived from the Kit's own producers, never from the service's prose. The
  wizard keys on it: headline "Safe's service is busy right now." or "Safe's
  service did not answer.", one sentence ("Your setup can continue without
  it. Export the setup batch and approve it in your Safe app; nothing is sent
  twice."), "Use owner export" as the only primary action, "Try the service
  again" as the secondary, and the service's own wording only behind
  Technical details; no address rows, no Safe-settings link, no red box. The
  packages and review screens say "Proposer access is still being checked.
  You can switch to owner export on the previous screen." with the raw reason
  behind Technical details.
- A network with no Safe transaction service (HyperEVM) never asks it: once
  the Safe and module are deployed the proposer stage is skipped with "Owner
  export required: this network has no Safe transaction service, so the
  owners execute the exported setup batch.", the readiness answer's
  `proposal_transport` is `owner_export` there even before a plan is recorded,
  and the review opens in export mode with that sentence once.
- Onboarding's package step ("Your starter packages.") offers the required
  packages as included rows plus every package whose signed manifest declares
  `access.min_tier: "free"` for the chain, and nothing else: the "More
  packages" toggle is gone, no package list is hard-coded, and the lede says
  paid strategies come later from Manage. A paid id carried in from storage
  or an earlier plan is dropped once the catalog answers, with one line saying
  so; a catalog that cannot be read shows one sentence, "Try again" and the
  raw reason behind Technical details. Server side, `select_setup_packages`
  refuses a package whose signed manifest declares a paid tier with `code:
  paid_package_not_at_onboarding` (`package_id`, `min_tier`) and the sentence
  "<name> needs a paid tier. Finish setup first, then install it from Manage →
  Packages." until this exact Safe holds a Safe-bound credential for the
  curator; a key bound to another Safe does not count. Manage's own selection
  still lists every signed package for the chain.

## RC28 Safe-bound credentials and the last retirement seams

- `makinax register-api-key --curator <name> --safe <address>` is the only
  way to store a curator credential: the command calls the curator's billing
  status with the pasted key and writes the Safe-bound file only when that
  answer names the same Safe. A 200 whose `safe` is null (a complimentary
  key) is refused with the curator's sentence, "This key is not bound to a
  Safe. Ask the curator operator to bind it, or register a Safe-bound key
  (paid registration).", and nothing is written; a key bound to another Safe,
  a 401 and an unreachable curator each refuse with their own sentence.
  Without `--safe` the command refuses: unscoped keys are not used by this
  release. The legacy-key notice and chat guidance name the flag.
- `install_package` on a retired network refuses with `code: chain_retired`
  before package coverage is consulted.
- Manage's "Setup" / "Resume setup" button is hidden for a Safe whose network
  left the setup surfaces, replaced by one sentence; the wizard's
  existing-Safe branch shows no dead "Configure your Safe" button there.
- Signing path, defense in depth: a batch preimage refuses native value at
  fold unless the Core HYPE route built it, so no setup or checkout batch can
  carry value by construction.
- Portfolio: the generic hidden-holdings caption appears only when non-Core
  rows are hidden; an account whose Core rows are all hidden keeps its own
  coverage line.

## RC28 HyperCore withdraw preflight (R28-10) and perp-cap follow-ups

- A HyperEVM call whose captured CoreWriter intent is a USDC withdraw to
  HyperEVM (action 13 to the USDC system address) or a perp/spot class
  transfer (action 7) is checked before simulation is trusted, on both the
  simulate and execute paths, with typed refusals under `code:
  core_transfer_refused`: `core_hype_insufficient` (Safe's Core HYPE below
  about 0.01, the per-withdraw Core gas from the September 16 findings; next
  step is the Core HYPE top-up), `spot_margin_required` (1.00 USDC stays on
  spot; the message names the maximum withdrawable now),
  `perp_withdrawable_insufficient` (open positions hold the rest as margin;
  the message names what the perp account can release now),
  `core_balance_unverified` (Core unreadable; nothing sent),
  `core_valuation_unverified` (the exchange and the chain disagree, or one
  could not be read, so the transfer cannot be classified), and
  `core_transfer_unverified` (the payload is malformed, the amount is zero, or
  the Kit's own fee margin did not parse). Amounts are read at Core's 8
  decimals from the payload itself, never rescaled.
- A withdraw that executes carries `core_transfer` with `execution:
  evm_confirmed_core_pending` and the before-balances; `list_executions`
  later derives one of three states from Core's own spot read, never the
  receipt: still pending, `core_executed` ("Withdrawn: {amount} USDC is on
  HyperEVM. Core gas used: {hype} HYPE. Core HYPE remaining: {left}." plus
  the top-up warning when low), or `core_not_reflected` after ten minutes
  without movement ("… HyperCore may have refused it … Your funds did not
  move."). Core's own error text is not readable by this Kit yet, so that
  state says so instead of inventing a reason. A deposit's success carries
  "Deposited to perp. Withdrawing later needs Core HYPE on your Safe; you
  hold {hype} HYPE."
- Perp cap follow-ups (Curator): `"none"` is refused on
  `global.caps.max_perp_leverage` as ambiguous; `"no perps"` disallows perps
  (rule token `global.caps.max_perp_leverage.disallowed`); a proposal that
  removes the cap gets its own consequence line; `.mode_unsupported` now
  refuses when any position on the account is isolated, read from
  clearinghouseState; the resting-order read must be within 60 seconds of
  the pinned block or the cap refuses as unverifiable. The precompile's
  6-decimal USDC basis is pinned by a test decoding Acceptance's live
  capture.
- Portfolio (Product): position rows show "PnL −$55.00" with "Included in
  perp equity"; Core holdings are named "USDC · Hyperliquid" in legends; the
  account group header shows no value when the single equity row already
  shows it; the account label is the Safe name for the master account; the
  interaction row reads "No concentration caps are set; the perp limit is
  the only bound on HyperCore exposure." when none are set.

## RC28 HyperCore holdings in the position list (R28-11)

- The owner page's portfolio lists Core holdings in the main position table
  and counts them in "Net portfolio value": one spot row per token (USD only
  from the module oracle; quote-unit marks stay unpriced and hidden), one
  "Perp account" row per account valued at the Core margin account's equity
  (unrealized PnL included), and one "{COIN}-PERP · Long|Short" row per open
  position shown by notional as exposure, never valued. Shorts keep their
  sign. The chain chart gains a "Hyperliquid" bucket; funds there are on Core,
  not HyperEVM. The former separate Core section is gone; escrow, the Core
  HYPE top-up and source-and-coverage details live in a "Hyperliquid Core"
  card beneath the table.
- `get_portfolio` core accounts carry the flags the page reads and never
  re-derives: per spot row `counts_toward_nav` and `overlap_reason` (false
  for USDC in unified, portfolio-margin, DEX-abstraction and unknown account
  modes: shown, not added twice); per account `counts_toward_nav`,
  `withdrawable_usd`, `margin_used_usd`, and `equity_check` (`agrees` |
  `disagrees` | `unavailable`) comparing Info's equity with the margin
  precompile at a pinned block; positions add `unrealized_pnl_usd` and
  `liquidation_price_usd`. A disagreeing check nulls the equity row.
- Partial, never closed: a stale Core read renders "Last observed {age}" and
  an estimated subtotal; an unpriced counted row or a missing equity read
  makes the total indicative; a Core input the backend marks unavailable
  nulls the total. When every Core row of an account is hidden as dust or
  unpriced, one coverage line still names the account and its observation
  age. Forwarder escrow is never a row or a value.
- `global.nav` for chat stays the EVM figure and is marked `core_included:
  false`; `global.core` reports the counted Core USD and whether it is
  partial, so an agent relays "Perp equity {x} · Positions are exposure, not
  value" from the same rows the page shows.

## RC28 perp leverage limit (R28-05) and enqueued Core orders (R28-09)

- New typed cap `global.caps.max_perp_leverage`, separate from the lending
  `max_group_leverage` (gross credit ÷ net exposure). Absent = no perp cap
  (every document before v7); `"none"` = perps disallowed; otherwise a ratio
  at 2 decimals, at least 1.00, stored verbatim. Interview field: "How much
  perpetual leverage may your agent run on HyperCore, gross notional ÷
  verified equity of the same margin account?"; the baseline for an absent
  cap reads "no cap", never "none".
- Enforcement (`global.caps.max_perp_leverage`), on risk-increasing
  HyperCore orders only: numerator = the margin precompile's gross position
  notional across the DEX + resting non-reduce-only orders at their limit
  price + the proposed order at max(limit, mark), never netted, nothing
  assumed filled; denominator = the Core margin account's verified equity
  (accountValue, unrealized PnL included) at the same pinned HyperEVM block.
  Refused, never guessed, when equity is unreadable, stale, at or below
  zero, or the position is isolated (`.unverifiable`, `.equity_non_positive`,
  `.mode_unsupported`). Exits are exempt. A Core order never runs the lending
  rule and a lending increase never runs this one. Both figures are 6-decimal
  USDC on the wire.
- Deliberate change to the concentration numerator: `gross_after` no longer
  counts reduce-only resting orders (they cannot increase exposure); every
  other resting order still counts, opposing ones included.
- Owner review: a "Perpetuals (HyperCore)" row group appears only when the
  document sets the cap ("3.00×" or "No perps"), with how it is measured,
  what counts, the equity source, scope, modes (cross only) and the
  concentration caps that still apply; the lending row is unchanged.
  `propose_global_mandate` returns `consequence_line`, the one sentence
  before signing ("Your current mandate (v6) sets no leverage cap … This
  proposal (v7) adds a perpetuals leverage limit …"), null when the perp cap
  is unchanged.
- A HyperCore order that executes successfully carries `core_order`
  (`execution: "enqueued"`, `status_line`, `activity_detail`) on the result;
  `list_executions` shows "Enqueued on HyperCore · fills reported by Core".
  A receipt proves the transaction, never a fill; relay the status line.

## RC28 "Top up Core HYPE": the Safe-direct owner batch

- Two console-served tools for a HyperEVM Safe: `prepare_core_hype_top_up`
  (`safe`, `expected_safe`, `expected_chain_id`, `amount_hype`) and
  `get_core_hype_top_up_status` (identity). Prepare builds one owner batch
  the Safe executes itself: `withdraw` on WHYPE for the shortfall when the
  Safe's native HYPE does not cover the amount, then a native send of the
  amount to HyperCore's deposit address. It reads the Safe's balances and
  nonce, simulates the batch on a fork (refused if any call fails), records
  an immutable artifact named by the Safe transaction hash, and answers with
  the batch (`tx_builder_json`, rendered calls, the steps sentence). The Kit
  never executes it; owners import the batch in the Safe app.
- Exact-once: while a recorded batch is unexecuted (Safe nonce not past
  it), prepare refuses to make another and both tools answer
  `awaiting_owner_execution` with the nonce. `executed` is confirmed only
  from the Safe's `ExecutionSuccess` event for that exact digest; the
  message "Core HYPE topped up: {before} → {after} HYPE." appears only when
  the live Core read is higher than the recorded before-balance, otherwise
  the batch executed but the credit is not reported yet. A nonce that moved
  past the batch without that event reads `superseded`.
- Signing path: batch preimages, the MultiSend packing and the fork
  executor now carry native value. Zero-value calls pack, serialize and
  hash exactly as before (the field is omitted when zero); the route module
  is the only producer of a value-bearing call and refuses any other shape.
- The forwarder escrow reader takes the forwarder's HYPE from `evmEscrows`
  first (the live shape) and `balances` second, says which answered, and
  reads every forwarder the root routes through.
- The owner page shows the "Top up Core HYPE" panel under the Core section
  of a HyperEVM Safe.

## RC28 Core HYPE: the forwarder route is refused, escrow is shown

- On HyperEVM the address `0x2222…2222` is HyperCore's deposit address, and
  native value sent there credits the sender's Core account. A gas top-up
  leaf routed through the Kit's unwrap forwarder therefore credits the
  forwarder, never the Safe. Every seam now refuses that recipient with the
  typed reason `core_credit_via_forwarder`: `save_gas_top_up_draft` and
  `confirm_gas_top_up_values` (error data `{code, chain, recipient, route:
  core_hype_top_up}`), root composition, and harvest simulation or execution
  of such a leaf (policy rule `core_credit_via_forwarder`, denied before any
  gate). The same address is an ordinary wallet on every other chain. Relay
  the sentence as written; the Safe-direct "Top up Core HYPE" route is the
  answer, never a retry.
- `get_portfolio` for a HyperEVM Safe whose root carries such a leaf adds
  `core_accounts[].forwarder_escrow`: `attributed_units` (this Safe's own
  successful harvests through the forwarder, from the Kit's execution ledger
  against the current root), `harvest_count`, the forwarder's live Core HYPE
  (`forwarder_core_hype_units`, shared by every Safe using that forwarder)
  and a fixed note. It is never added to any balance, subtotal or value.
- `list_executions` rows for those harvests carry `activity.detail`:
  "Credited forwarder escrow, not Safe Core HYPE". History is unchanged.

## RC28 retired networks keep their Manage row

- `networks[]` (`get_onboarding_status`, page boot) lists Optimism and
  Robinhood Chain again, as read-only rows: `setup_retired: true`,
  `existing_safe_manage: true`, every setup flag false, and `note` carrying
  the "not available in this release" refusal. Dropping the rows had hidden
  existing Safes on those chains from Manage, Policy and Activity, because a
  Safe's scope resolves through its network row. Pickers, add-chain, chat's
  network guidance and the setup panel filter on `setup_retired`; setup,
  add-chain, quote and install keep refusing. Offer nothing on a retired
  row; open the existing Safe's sections read-only.

## RC28 HyperCore order intent capture

- CoreWriter intent is now captured from every successful HyperEVM fork
  simulation. The capture gate used a private chain table that did not know
  `hyperevm`, so `place_limit_order` and every other Core action always
  refused with "fork did not capture CoreWriter intent" even though the fork
  executed CoreWriter and emitted the `RawAction` log. The Kit's own chain
  table decides eligibility; the private table is now named for what it is,
  the set of chains the Tenderly simulate API and the Odos quote API serve,
  which still excludes HyperEVM on purpose.
- A Core order whose risk cannot be checked returns a typed refusal
  (`code: core_order_unverified`, `reason_code: core_intent_not_captured` |
  `core_intent_ambiguous`, `core_order.intent_capture`, `workaround:
  owner_batch` when one exists) whose message is written for the person:
  nothing was sent, nothing was placed, and the one next step. The
  measurement stays under `technical`. Never relay "retry with a working
  fork backend".

## RC28 chain list and legacy credentials (user decisions 2026-09-16)

- `get_onboarding_status.networks[]` lists Base, Ethereum mainnet and
  HyperEVM only. Robinhood Chain and Optimism are retired from every setup
  surface: no new setup, add-chain or quote, and `record_onboarding_surface`,
  `record_rpc_profile` and `record_quick_setup_inputs` refuse them with
  "not available in this release". Existing configured Safes on those chains
  stay readable in Manage and their config is never deleted. The earlier
  adoption-only pass-through is gone; the "cannot yet acquire a credential"
  sentence remains only as the generic no-rail refusal.
- A credential saved by an earlier release without a Safe binding
  (`legacy_unscoped`) is unsupported: the status, `get_credential_quote`
  (`legacy_unscoped_unsupported`), `install_package`
  (`credential_legacy_unscoped`), the wizard and chat all refuse with the
  repair "register a scoped key for this Safe in your terminal with
  `makinax register-api-key --curator dialectic`"; the old key is never
  reused, no quote is requested and nothing is paid. Chat retries a reverted
  ownership transfer only after the user confirms, because it spends gas.

## RC28 ownership before proposer instructions

- A human owner is told to add the proposer in Safe settings only once the
  chain shows the operator gone from the owner set and at least one human
  owner present. The proposer check already reads the live owners; that
  fact now travels with the answer, the rail's waiting verdict requires it
  (a receipt on disk alone never does), and
  `get_onboarding_status.batch_prerequisites.handoff` carries
  `operator_is_owner` and `human_owner_count`. While the operator still owns
  the Safe and the service has not indexed it, the wizard says the agent
  registers itself once it has, with no settings link and no proposer
  address; when the owners cannot be read it shows no owner action at all.
  Bootstrap registration, "Use owner export instead" and adopted-Safe
  handling are unchanged. Chat `next` follows the same typed handoff and
  credential facts as the wizard: a pending, reverted or unverifiable
  ownership transfer outranks package preparation and never asks for a
  resend or a credential.

## RC28 owner-export resume coherence

- `get_onboarding_status.batch_prerequisites` now carries two typed facts:
  `handoff` (`confirmed` | `not_applicable` | `broadcast_unconfirmed` |
  `reverted` | `unknown` | `not_started`, with `tx_hash` and
  `operator_is_owner`) from the ownership receipt, the last broadcast record
  and a live owner read, and `credential` (`available` | `missing` |
  `wrong_safe_only` | `pending_settlement` | `legacy_unscoped` | `unreadable`)
  from the exact Safe's key. A credential file that cannot be read is a
  repair, never "missing", so it opens no quote; a key saved by an earlier
  release without a Safe binding is `legacy_unscoped` and is verified with
  `get_billing_status` for the exact Safe before it is relied on, never
  reused automatically. A stale "unconfirmed" broadcast record is outranked
  by the chain: the status reads the receipt for the recorded hash, and the
  operator being gone from the owner set means the transfer landed.
  `catalog_access_available` no longer counts another Safe's credential. The
  wizard shows one dominant screen from these facts: a pending ownership
  broadcast waits and never offers Pay; a missing credential after confirmed
  ownership opens the quote review; a Safe on a network without a credential
  rail sees "Package access for this Safe needs a Dialectic credential, which
  is issued on Base…" and, for a Safe this Kit deployed, a route to add Base.
- `run_quick_setup` still installs packages once the proposer stage is
  reached; a missing credential is now reported as a typed
  `credential_required` prerequisite, not an install failure carrying tool
  names. `install_package` and
  `get_credential_quote` return the same person-facing sentence with a typed
  `credential_setup_required` / `unavailable_on_chain` code on networks
  without a rail (Ethereum, HyperEVM, Robinhood Chain). Quoting on Base for a
  Safe on another network is not part of this release.
- The last-run log carries a typed `broadcast` record for the step a run
  stopped on; the wizard's "Do not send it again" comes from that record, not
  from words in the stop sentence.

## RC28 Base-only first setup

- A fresh Kit's FIRST setup runs on Base, where package access is billed.
  `get_onboarding_status.networks[]` rows carry `initial_setup_available`
  and `initial_setup_note`; the wizard shows the picker with Base selected
  and the other networks visible but disabled ("Can be added after
  onboarding"); chat `next` explains this once and records Base without
  asking. `record_onboarding_surface`, `record_rpc_profile` and
  `record_quick_setup_inputs` refuse a fresh non-Base start before any RPC,
  key, funding or deployment step, with the same note. The boundary does not
  apply to a configured Safe, an add-chain request, or a chain with recorded
  inputs: existing partial setups resume unchanged and Manage → Add chain
  still offers every supported network. A placeholder config chain or a
  legacy `?chain=` link no longer skips the picker.

## RC28 interrupted bridge sends

- A bridge send interrupted during its receipt wait (tool deadline, host
  disconnect, process death) used to leave a `bridge` operation row that no
  resolver could read: it stayed `pending` forever, its burn was excluded from
  in-flight NAV, and discovery treated the burn as already recorded. Boot
  reconcile and the bridge poller now rebuild the canonical record from the
  row's own receipt, bound to the probe's operator, nonce and this machine's
  module and to a matching `DepositForBurn`. Rows carry `reason_code`
  `bridge_record_recovered`, `bridge_receipt_pending`,
  `bridge_recovery_refused` or `bridge_recovery_unsupported`; a refused or
  unsupported row stays visible and pending. A hash-less bridge row is decided
  by the operator's nonce like execute/swap rows: `never_broadcast` after two
  unconsumed reads, `manual_check_required` when the nonce was consumed.
  Nothing is resent or claimed by recovery. Across probe rows are not rebuilt.

## RC25 owner checkout and setup continuation

- G1 overlays now use canonical chain keys once per chain, with signed Safe
  identities. Ambiguous legacy machine/alias keys require a corrective proposal
  and signature; their bytes are preserved and increases refuse with
  `global.overlay_scope`. Exits retain ordinary policy checks. Chain allocation
  counts distinct governed Safes on that chain once; missing or incomparable
  values cannot silently reduce the allocation.
- G1 circuit-breaker Off is an explicit signed `global.circuit_breaker_enabled`
  choice. Old omitted sections still apply default protection; an old Off
  proposal must be proposed and signed again. This affects only agent policy,
  preserves trip history, and leaves guardian/on-chain protections unchanged.
- A later unknown proposer read no longer sends fresh setup to review before
  its active input, funding or deployment stage. Unknown registration still
  blocks the relevant proposer/batch stage; backup acknowledgement is unchanged.
- Owner changes are staged for an exact Safe, chain and module, then frozen into
  one immutable checkout. Newer edits do not change an existing review. Completion
  requires its exact Safe execution receipt and verified current effects; matching
  state or a submitted signature alone is insufficient.
- Gas Top Up and ERC20 drafts use Safe-bound identity and revision guards.
  Legacy chain drafts require fresh confirmation before a new scoped composition.
  Mandate proposals preserve their origin, scope and terminal status across reload.
- Subscription approval retains the original reviewed operation across uncertain
  sends, policy review and reload. A confirmed allowance is not a subscription
  collection. Reviewing expired terms after owner execution preserves historical
  checkout evidence and newer pending edits, and refuses unresolved payment work.
- Safe funding reads raw balances at one verified block, independently of portfolio
  valuation. Incomplete feed discovery is disclosed separately from a failed balance
  read. Initial and add-chain setup preserve the exact destination on return.
- Explicit protection setup prefers the permitted Safe top-up and any supported
  wrapped-native shortfall conversion, with a reviewed bounded operator-native
  fallback. Funding alone does not complete protection: the destination guardian
  reserve and a fresh matching watchdog cycle must be verified. Uncertain sends
  resume the original operation instead of creating another transfer.

## RC25 scoped subscription consent

- Subscription quotes now use only verified signed catalog terms and an explicit
  Base payer Safe. Select the payer and tier, then show the returned terms and
  obtain human confirmation. `confirm_subscription` requires the exact `payment`
  reference returned by `present_subscription_quote`; `check_now` requires that
  same reference, payer and tier. A global `confirmed/tier` receipt is no longer
  spend authorization. Opening a page or fetching a quote never confirms it.
- Quotes bind Safe/module/chain, issuer, catalog digest, recipient, token, amount,
  tier and period, and expire within 15 minutes or at the next terms transition.
  Changed or expired quotes require fresh review. An uncertain prior collection
  is reconciled, never replaced by another charge because consent was refreshed.
  Base payment does not imply entitlement for a different Safe or another chain.

## RC24 integration candidate

- Operational ERC20 transfers, fixed native top-ups and Hyperliquid USDC deposits
  retain HARVEST instructions while their proven token balance changes are valued
  for mandate limits. Missing or unrepresentable prices remain a refusal; checked
  arithmetic cannot turn an overflow into zero governed spend. Real accounting
  requires executable commands.
- Recognized allowance-only accounting entries stay in the instruction library
  but are excluded from investment NAV. Real token balances remain included,
  including tokens discovered from strict operational instructions.
- Schema 5 packages declare signed CCTP deployments and explicit directed paths.
  Reverse routes are not inferred. In-flight operations retain their deployment
  snapshot; claims bind the entire message to the recorded operation. Ambiguous
  same-transaction messages remain pending rather than selecting a guessed claim.
  Known claim receipts are checked before historical scans; multiple mints to the
  same recipient/token in one receipt remain ambiguous rather than selecting the
  first amount.
- Safe-service credentials use a private file bound to an exact origin, across
  GET and proposal/delegate POST paths. Redirects, anonymous fallback after auth
  failure and automatic POST retries are refused. Quota status remains truthful.
- The owner console distinguishes verified issuer access from new-payment
  settlement, returns unpaid package installs through Subscription, and retains
  the intended package across reload. Unknown access does not trigger collection.
- Settings expose explicit RPC saves, private recovery export, current Safe
  ownership and separately scoped service delegates, signed risk-limit proposals,
  and reviewed feed/swapper configuration. On-chain edits require a simulated
  Safe transaction and a fresh active-state check. Local mappings are a separate
  save; RPC and mapping changes report their restart requirement.
- Old signed subscription approval packages with empty accounting commands need
  a qualified replacement package and owner-approved root. The binary does not
  modify signed packages or relax WALLED enforcement.

This entry describes the integration candidate. Final chain coverage and artifact
identities belong to its acceptance/release record; local fork evidence is not
production settlement evidence.

## 2026-09-12 guidance and browser access correction

- This entry supersedes earlier managed-VM browser restrictions. Offer one
  browser/chat choice with a short remote reachability warning. Browser access
  hints do not determine Kit eligibility; actual platform permissions and
  authenticated loopback access still apply. Switching to chat preserves setup.
- Users can privately retrieve or copy recovery from their own VM terminal or
  authenticated owner page. A public-key ceremony is optional. No backup contents
  enter agent transcripts, logs or chat; actual user storage confirmation and the
  file-bound acknowledgement remain required.
- Credential acquisition must use the currently supported quote's chain, asset
  and amount with explicit spend consent. Do not offer the historical USDC
  credential alternative. USDC subscription payments are a separate consent flow.
  Historical fee examples below are not current quotes.
- A failed first proposer check retains the selected Safe settings link and full
  operator address for review. Unknown registration remains unknown; do not repeat
  registration or signatures because the service check failed.
- Quote lifetime follows the returned `expires_in_s`, not a fixed duration copied
  into a skill or tool description. Keep quote, simulation and execution in the
  same persistent MCP session.
- Verification guidance uses the `safe` argument and distinguishes a candidate
  root from active configuration. Trace actual custody/recipient paths, including
  intermediate module receivers; do not assume every token remains in the Safe.

## v0.7.0-rc.23: onboarding follow-up

- Required setup packages follow the selected chain: mainnet needs Starter Kit;
  Base also needs Subscription Payment Rail. Read `batch_prerequisites` instead
  of assuming a global required list. Explicit venue and optional selections
  must all appear in the first root; incompatible packages are reported.
- Initial proposal submission requires the generated batch binding to match
  the Safe, chain, module, nonce, digest, root file and confirmed optional settings.
  Supplying batch JSON does not bypass this check.
- Paid package access is checked against the authenticated Safe, current or
  grace entitlement, and declared minimum tier, including newly added packages.
  Reconcile existing payment status rather than requesting another collection.
- The owner page opens Portfolio, with Activity and Manage available alongside it.
  Shared local HTTP/MCP reads include measured quantities, snapshot values and
  verified holding linkage where supported. Missing values remain unknown;
  debt stays visible and only explicitly linked positions may be netted.
- New modules initialize in WALLED mode (2) within the factory call. Deployment
  and resume read the mode back; wrong or unreadable mode stops setup. Existing
  modules are not migrated or changed.
- Guardian funding uses only a matching active native Gas Top Up permission.
  It verifies operator gas, Safe wrapped-native affordability and the resulting
  guardian native balance. USDC/WETH transfers to the guardian are refused.
  If conversion is needed, quote the exact Safe shortfall and simulate an active
  route before execution; otherwise offer direct native funding.
- `prepare_watchdog` starts a separate guardian process on supported Unix hosts
  and requires a recent healthy cycle bound to its process, Safe, module, chain
  and guardian. Repeated calls reuse a verified process; unknown live processes
  are not duplicated. This user process does not restart automatically on reboot.
  Config files and manual receipts no longer establish watchdog readiness.
- Initial activation continues through guardian funding and watchdog verification.
  Completion reports current active permissions and balances, with useful prompts;
  missing evidence remains incomplete. A setup simulation is not a completed trade.
- After a setup request error, an explicit status check verifies current progress
  before enabling a retry. Active and unconfirmed requests remain blocked.
- Wallet and external-signature submission require readable mandate terms.
  A signing message alone no longer enables signing when term decoding fails.
- Credential funding instructions use the returned quote and selected chain,
  reusing an existing credential. A fixed ETH fee is not an onboarding default.
- Collection attempts are persisted before the request. Pending, uncertain or
  successfully paid attempts reconcile through billing without another collection.
  Post-payment refresh uses a no-tier request; resumed calls reuse the record.
  Active access requires the correct Safe and a current entitlement period;
  an empty renewal allowance or balance does not invalidate a paid period.
- Monthly Safe-service quota responses stop requests to that origin in the
  running process until its documented reset, or until restart when reset is
  unknown. Ordinary Retry-After is respected. Reloading the wizard does not
  restore quota. `use_owner_export_for_setup` is an explicit pre-review transport
  switch; reviewed/proposed batches and existing roots cannot be switched by it.

- Funded setup can continue before the future proposer check is available.
  Readiness requests no longer restart on each rail response; errors are visible.
- CLI resume retains all recorded onboarding answers after matching typed owners
  and threshold. Address casing does not change the owner identity.
- Initial root composition and batch generation check selected ERC20 destinations
  and Gas Top Up recipients/amounts against the confirmed drafts. Installed
  packages alone do not establish that their permissions were composed.
- Wizard/chat preference is preserved independently of browser reachability.
  Private backup export accepts `--output` without a mandatory age recipient;
  the bundle is sensitive and still requires retrieval plus saved acknowledgement.
- Headless mandate presentation includes a clickable EIP-191 signing destination.
  Earlier guidance to use Etherscan for arbitrary proposer EIP-712 data is superseded:
  use Safe settings to add the proposer, or a wallet that supports that exact data.

**Audience: the HOST AGENT operating this Kit.** After every upgrade, read the
entries between your previous version and the new one, then RE-VALIDATE any
self-authored notes/references/skills you maintain against them — session
notes written against an old version otherwise encode stale policy semantics
as if current (observed in the wild: notes still treating `deposit_open:false`
as a binding deny two releases after it became advisory).

Format: what CHANGED in behavior — not features, not internals. Newest first.

## 0.7.0-rc.22 — host-aware recovery and ORBIT presentation

Onboarding records whether the owner page is accessible on the user's device.
Browser forwarding and private file delivery are independent host capabilities;
an agent-VM path alone is not a delivered recovery backup. Encrypted chat recovery
covers both operator and guardian keys. Deployment requires the user's backup
acknowledgement bound to the delivered keys; never copy secrets into chat.

Paid upgrades quote the signed catalog, require explicit confirmation and collect
exactly one period. Pending or unknown payments retain their duplicate-submission
guard across reloads; reconcile the receipt before retrying. Feed context in
mandate review is informational and separate from signed authority.

The wizard and owner page use ORBIT titles, bundled Britti Sans and the Dialectic
palette. This branding changes no permission, navigation or signing behavior.
Base's required Anvil runtime is bundled with read-write distributions, verified
by hash and updated with the binary; read-only installs carry no signing runtime.

Acceptance used actual signed Basic 0.2.3 with the compatible source revision.
Local Anvil payment and owner-update receipts do not establish live HyperCore
trading. Strategy accounting passed; open/close verification remains limited to
actions the harness can recognize. Unverified actions retain that status.

## 0.7.0-rc.21 — reviewed permission edits and a simpler owner UI

Manage shows active gas recipients, ERC20 transfers and perp markets with compact
edit/review screens. Details expand when needed. Saving never grants authority;
owner execution and exact-root finalization still activate permission changes.

Gas Top Up supports signed opt-in fixed recipient lists. ERC20 templates bind
explicit token/recipient pairs. Native Hyperliquid market selection requires a
signed opt-in template and verified mainnet DEX 0 market identity and precision.
Existing production packages do not acquire these template capabilities merely
by upgrading the Kit; newly signed compatible packages are required.

Bound permission composition now requires the exact caller-reviewed revision
(`gas_top_up_revision`, `erc20_allowlist_revision`, `perp_market_revision`). Native
market saves also require the displayed `baseline_root`. Refresh and review
again after a mismatch; do not substitute a newly polled revision. Wizard polling
cannot confirm settings, and skip preserves active permissions.

Native market owner updates preserve retained leaves and existing cash scope.
These local fork tests do not establish live HyperCore trade operability. Package
audits separately count unverified checks and declared positions, retaining every
limitation. Failed setup preparation reports the failing step before any owner
batch can be proposed.

## 0.7.0-rc.20 — optional permissions and verified first action

Starter Kit and Subscription Payment Rail remain required in standard setup.
Gas Top Up and ERC20 Transfers default off; only selected, signed and
chain-compatible packages open their configuration steps. Saving values is not
confirmation. Gas confirmation binds the displayed revision and actual operator
and guardian recipients; each fixed native amount is repeatable per call, not a
cumulative cap. ERC20 confirmation binds token/recipient pairs; the operator
chooses an amount each time, without a new cap. Skip grants no new authority.

Owners still approve and execute every new permission root. Pending or rejected
edits preserve the active root. After owner execution, `finalize_root_update`
verifies the exact reviewed batch and activates its saved local rootfile.
`health_check` distinguishes observed balances, unknown readings, operating gas
floors, and active root-bound refill permissions; it starts no spending daemon.

Completion says "Your agent is ready" only after `get_first_action` verifies
setup, Safe funding, a supported quote and successful simulation. Its example
expires with the quote. Otherwise use the returned concrete reason; never
invent a swap or treat quote/simulation as an executed trade.

### Consistent onboarding lifecycle and bundled guidance

This entry supersedes older startup, token-relay, and chrome-less wizard
instructions below. The owner workspace has Setup, Manage, and Approvals;
use current status rather than assuming a fixed nine-stage hidden-tab flow.

The connected read-write MCP process serves the owner page. Wizard selection
and missing-page diagnostics now give the same lifecycle guidance. CLI-only
users can run `owner-serve` in their own terminal; it holds the process lock
until stopped. Agents are no longer instructed to background a second server
or request an authenticated URL. The user obtains and opens the bearer link
locally; startup stdout may also contain it. Owner authentication and server
identity checks remain enforced. Chat setup continues through MCP tools.

If host policy denies installation, startup or link access, report the exact
blocked operation and offer the user-controlled terminal path. Do not reroute
the denied operation through another tool. Stable promotion is independent
of these permissions and Homebrew's third-party formula trust.

Release packaging stamps skill versions. Non-Homebrew updates refresh bundled
skills and docs even when the binary is already current. Reload the bundle
in the host; separately copied host skills are not silently overwritten.

Initial setup persists one network choice before RPC entry. Ethereum/Base
support new-Safe setup; HyperEVM, Optimism and Robinhood are separately labelled
existing-Safe/module connections. A profile entry does not imply deployment,
credential acquisition or package availability. The latest read-only audit found
permissionless deployment disabled on HyperEVM/Optimism and no factory at the
checked Robinhood address. HyperEVM gas is HYPE; the other listed networks use ETH.

The wizard stays open through credential acquisition, required package installs,
composition and owner batch review. A proposer becoming visible is insufficient
to generate a batch. The console unlocks only after the expected composed root,
enabled module and operator are confirmed; adopted Safe configurations retain
their console. The existing thin-batch guard is unchanged.

Backup recovery JSON and passphrase are downloaded together on explicit action,
not rendered. Funding shows the measured gas-reserve shortfall, not an all-in
price quote. Package preparation failures remain visible independently of the
deployment runner's result. Active or uncertain transactions do not offer a
duplicate send. Review calls and simulation exclusions before owner execution.

See the onboarding lessons and the repository
`NEXT-RELEASE-CHECKLIST.md` for acceptance evidence and remaining blockers.

## 0.7.0-rc.17 — owner workspace, current subscription quotes, and shared positions

`present_subscription_quote` now requires the current catalog envelope signed by an independently pinned curator. It resolves versioned terms at the current collection time, converts whole-token decimal amounts exactly, and verifies the Base hub chain and USDC decimals. Historical hardcoded rails and legacy manifest pricing no longer authorize a quote. Missing, unsigned, unpinned, malformed, or unsupported pricing refuses explicitly.

Pending subscription requests survive navigation and reload. A newly indexed payment for the same tier clears the pending block; stale timestamps and another tier's payment do not. No collection retry is automatic. Current plans block redundant collection, while an independently quoted higher tier remains selectable.

Composition merges identical position IDs only when their permission-bearing fields agree. Conflicting definitions fail closed. Shared provenance records every contributing package, installation order does not change the root, and removing one package retains the remaining package's contribution. This does not relax the separate integration-source namespace collision guard.

The wizard preserves entered values after failed reads, reports pending work as queued, and exposes an explicit start/resume action over the shared `run_quick_setup` tool. Free setup no longer requires paid mandate inputs. Keystore polling pauses until the user acknowledges saving the backup.

`record_rpc_profile` now verifies primary and fallback chain IDs before saving. A private loopback RPC receives no public fallback. Direct `configure_safe` refuses a positively observed chain mismatch while retaining its explicit offline/unverified configuration behavior. Safe creation checks the factory's current `freeDeployment` flag before deployment. Replacing the starter Safe also updates a removed default context, and replaces an existing deployment-block field without duplicating the TOML key.

Optimism (10), HyperEVM (999), and Robinhood Chain mainnet (4663) have verified existing-Safe network profiles. They are not new-Safe Quick Setup or x402 payment additions: permissionless Makina factory deployment was disabled when checked. Server status and page boot data expose those capability distinctions. Robinhood testnet 46630 is separate.

The local browser loop runs the actual bundled owner UI and Rust backend against an isolated Anvil fork, without reinstalling a remote agent.

The Packages panel can refresh the catalog explicitly and offer an update when a newer version is available for an installed package. Package visibility does not imply executability.

Local payment tests can set `MAKINAX_TEST_CURATOR_URL` only with a loopback curator and exclusively loopback RPC configuration. Normal production endpoints and signature pins remain the default. Failed mint reports no longer assert zero spending: WETH wrapping or allowance transactions may already have consumed gas before settlement or key issuance failed.

The owner workspace uses Setup, Manage, and Approvals. Finished or unknown setup opens the package management; an explicitly unfinished setup opens the wizard. Existing `?tab=wizard|console|ceremonies` links still work, with matching new-label aliases. A waiting batch step links to batch review; approval-step counts no longer claim a fixed number of wallet signatures or guaranteed completion. A catalog bootstrap payment receipt is retained in the successful install response even when the package itself serves no feed.

Manage now contains packages, subscriptions, connected chains, and activity; its duplicated onboarding forms are removed. Guided chain connection lives in Setup, with explicit network selection and checksummed Safe prefill. Configuration batches and mandate/target tools live in Approvals. Navigation retains entered values and pending in-memory signatures; transport retry can resubmit the same mandate signature without another wallet prompt.

Subscription collection requires matching tier consent, a fresh complete quote, and explicit acknowledgement. The UI blocks mismatched credentials, already-current/granted tiers, changed quotes, and repeat requests after unknown outcomes. A sufficient existing allowance is reused; collection does not create one. Watchdog configuration uses an existing guardian passphrase file for headless operation, retaining keychain fallback when no file exists.

## 0.7.0-rc.16 — L2 Hold no longer traps an exit or repay

**Coverage since `v0.7.0-rc.15` (the tag):** #391 (WETH mint, kit chains, L2 Hold exits), #392 (wizard owns the run, one-card setup then portal).

### Owner page is a one-card setup, then a portal

**If you told a user to open Setup / Sign / Advanced tabs during the first sitting, that is revoked.** Until the kit reports `complete`, the tokened owner page is chrome-less: a 9-stage progress line and one center card. No mandate, no console, no tx history. Gather asks RPC then owners (plan, posture, balance-anchor, payment-mode, and existing-Safe are deferred; existing-Safe is still chat). After `complete`, the portal (Home, Chains, Packages, Activity, Sign, Settings) is the control panel — add-a-chain, packages, batch, ledger, mandate when owed. `?tab=console` remains an agent escape hatch. Chat still never starts `owner-serve`. Welcome no longer says two signatures; first sitting has no mandate.

### Owner-page wizard owns the run

**If you told a user to switch to the Console tab to start `run_quick_setup`, that is revoked.** The Setup tab POSTs `run_quick_setup` after inputs and the operator key exist, resumes after a stop, and shows the persisted stop reason with Resume. Welcome Start is still gather, not the run. A halt writes `_last_run.json`; GET `/api/onboarding/last-run?chain=` returns it (sibling of the rail, not a rail field). Console is labelled Advanced and hidden while onboarding is incomplete (`?tab=console` still opens it). Packages/mandate/batch stay off that view until a chain's `next.kind` is `complete`. `run_instruction` no longer says "wizard Start is the same".

### Catalog mint is WETH on Base (operator ETH)

**If you funded the operator with USDC for the catalog mint, that is revoked when the curator quotes WETH.** `install_package` wraps ETH on the operator (`WETH.deposit()`): 0.0002 ETH by default, or the quoted amount when larger (refused above 0.0004 ETH). Then one-time `approve(Permit2)`, then x402 `exact` via Permit2. USDC EIP-3009 remains if the curator still quotes USDC (capped at 1.00 USDC). The mint is still once per (curator, Safe), still Base `network` until the curator agrees another chain. Do not ask for USDC on the operator for a WETH quote. Do not send the wrap through the module.

### Kit-supported chains and add-a-chain

**If you treated every `[rpc_urls]` key as Option-1-onboardable, or reminted a catalog key when adding a second chain, that is revoked.** Option 1 only runs on kit-supported chains (today: `base`, `mainnet` — append a row, do not guess factory/USDC/WETH/x402 `network`). `get_onboarding_status({chain})` against an existing Safe on another chain is the add-a-chain rail: record RPC for the target if missing, confirm the source signers/threshold (or pass updates), `run_quick_setup`, install corridor packages (`already_held` skips the mint). Do not recut the operator keystore. Do not restart the working-kit deposit. x402 `network` remains Base-only until the curator agrees another string.

### RPC is asked before signers
**If you skipped `record_rpc_profile` and went straight to `record_quick_setup_inputs`, that is the wrong order.** After the keystore, ask private/paid (recommended, pass `url=https://…`) or public (fragile/slow; one `eth_blockNumber` probe, remaining-risk is always spoken). Wizard and chat. Private writes `[rpc_urls]` with the measured publicnode URL as failover. Catalog/billing URLs join from the feed origin — a `validated_against` of `…/v1/register` must not produce `…/v1/register/v1/catalog`.

### Named rail after the owner batch — do not wait to ask

**If you parked after owner execute and asked whether they want a watchdog, that is revoked.** Deposit → swap → `fund_guardian` (automatic, capped ERC-20 to `guardian_address`) → `prepare_watchdog` (toml + one launchctl string, never run by this Kit). That is the **free working kit**. Pin `deploy_block` from the module-deploy receipt. Do not continue into subscribe/`check_now` unless they ask to upgrade.

### Paid plan is a later sitting, resumable whenever they ask

**If you treated Basic/Pro collect as a required first-sitting step, that is revoked.** They may stay on the free kit. When they ask to upgrade, follow `get_onboarding_status.paid_plan.next` (disk bookmark — `present_subscription_quote` → `confirm_subscription` → approval if needed → `check_now` → billing → paid `install_package`). Do not start that rail because the working kit finished.

### Free kit does not require a mandate

**If you asked a free user to `propose_global_mandate` because basic-ops composed approve/transfer positions, that is revoked.** Corridor ops (approve, transfer, swap) are not venue yield/borrow. `verify_setup` scopes `mandate_active` out; the 13-stage machine and the 9-step rail skip the mandate ceremony; `feed_live` does not wait on mandate thresholds; `fund_guardian` via composed transfer executes without a mandate. Draft one only when composing paid yield/borrow.

### Subscription spend is a spoken consent gate

**If you approved Safe USDC or called `check_now` before listing price, period, token and spender and hearing confirm, that is revoked.** `present_subscription_quote` then `confirm_subscription`. Amounts from signed `subscription.tiers[]` or the measured Dialectic rails (Basic 0.0020 USDC / Pro 0.0200 USDC). Do not invent amounts. Billing host falls back to the credential `validated_against` origin when no feed package is installed.

### Receipts are asked of the chain, not of `pending.get_receipt()`

**If a swap or send returned success on a hash the chain did not have, that was a defect.** The wait still uses `pending.get_receipt()`; Mined requires an independent `eth_getTransactionReceipt` on the primary then failover. Unresolved is `unknown_broadcast` / `receipt_unconfirmed`. `resolve_operation` may attest those statuses; a 0x hash in `evidence` is re-checked on failover RPC. Machine-observed `executed`/`reverted`/`success` are not a human's to overwrite.

### Signing presentations survive a restart

**If you required SHOW and SUBMIT in the same process, that is revoked.** Presentations persist under `<state_dir>/presentations/` until TTL or consume. A consumed or stale id is refused by name.

### `cancel_approval` is an exit

**If kit compose treated `cancel_approval` as not covering `approve_spender`, that is revoked.** Name-rule Decrease for cancel/revoke + approval/allowance/spender. `cancel_withdraw*` is still not an exit.

### Quote and sim refresh; amounts echo units

**A stale sim is re-simulated once** under the same idempotency key. `get_swap_quote` fetches decimals on-chain, refuses unqualified human-looking amounts on 6/18-decimal tokens unless `input_amount_human` / `input_amount_raw` is used, and echoes symbol, decimals, raw, human. Initiator alias `user` → `human`.

### Exits run on a stale or unpolled feed, including `l2_policy = hold`

**If a repay or withdraw classified as `exit` was denied by `staleness.l2` while `l2_policy` was Hold, that was a defect.** Invariant 2: exits, repayments and closes are never blocked by stale feeds. `global.direction.exit_exempt` already spared G1 value caps; the machine engine's L2 Hold gate still denied everything. Hold and ExitOnly both spare `is_exit`. Increases and harvests still take L2. Caps, pause and cadence still bind increases.

A Kit-side poll failure (empty in-memory cache after restart, missing credential → 401, or the host cannot allocate an ephemeral port so `/v1/feed` never returns) still marks the feed L2. That must not trap a close. The curator's own payload can be fresh while the Kit's `age_s` (`now - last_success_unix`) is L2.

### `MLM__*` / `MLM_*` aliases are gone

**If a wrapper still exports `MLM__MCP__MODE` or `MLM_KEYSTORE_PASSPHRASE`, those names no longer load.** Config overrides are `MAKINAX__<SECTION>__<KEY>` only. Keystore-create reads `MAKINAX_KEYSTORE_PASSPHRASE` (then stdin). There is no one-release alias.

### `[confirm]` is not mapped to `[review]`

**If a mandate file still has `[confirm]`, it is refused.** Rename the section to `[review]` and set `mode` (`explicit_approval` or `veto_window`). OPEN/FENCED still require a review rail that is not `none`.

### A leftover package-record `api_key` does not shadow the credential store

**If both a safe-bound store credential and a leftover `api_key` on the installed package record exist, the store wins.** The record is fallback only when the store has nothing for that safe.

### L2 is the Kit poll clock, not curator freshness

**If host copy said the curator was unreachable/lapsed while feed.dialectic.com was serving fresh rows, that wording is revoked.** `age_s` is `now - last_success_unix`. A governing feed with no success is L2. Name the Kit poll error (401 missing key, `Cannot assign requested address`, empty cache). Do not OR those with "curator down".

The exhaustor on the live host was Hermes/Telegram TIME_WAIT (~30k sockets vs macOS's 16_384 ephemeral ports). Forcing a source port already got HTTP 200. The Kit now shares one pooled HTTP client for curator traffic, retries a local bind, records `last_error` on transport failure, and stops standing feed pollers on an Observing second instance (each extra `makinax-mcp` was opening its own sockets). Writes still inline-fetch. Restarting Hermes frees ports; it does not change this clock.

## 0.7.0-rc.15 — first sitting is rooted on starter-kit + basic-ops, no mandate; pay is approval then check_now

**Coverage since `v0.7.0-rc.14` (the tag).** Compute the PR list after merge.

### First sitting composes the corridor and signs the root

**If you kept notes that the first sitting must not `compose_root`, or that every `compose_root` waits for `propose_global_mandate`, those notes are false for starter-kit + basic-ops.** Corridor compose has no mandate. The one owner batch includes `setAllowedInstrRoot`. Paid venue positions still require a drafted mandate before compose (cc-87 kept for that case).

### Proposer is Safe Settings → + Add proposer

**If you sent the owner to Etherscan `verifiedSignatures` or `present_proposer_registration` / `submit_proposer_signature` for this sit, that is the wrong flow.** Owner opens `https://app.safe.global/settings/setup?safe=<chain>:<safe>`, clicks **+ Add proposer**, pastes the operator. The Kit polls tx-service delegates until the row exists. Those tools stay listed; they are not the rail.

### Starter-kit swaps ignore a lapsed curator feed

**If a lapsed Dialectic subscription + L2 Hold blocked a USDC↔WETH swap, that was a defect.** `kind=swap` is not denied by curator-feed staleness or curator-feed severity. Caps, pause, and cadence still bind. Host copy must not say “renew the subscription before this swap.”

### Both MakinaHQ integrations catalogs compose

**If compose refused basic-ops because the machine holds `makina-integrations`, that is revoked.** Allowlisted sources: `MakinaHQ/makina-integrations` and `MakinaHQ/makina-test-integrations`. basic-ops stays in test-integrations. Same-source sha mismatch is still REF MISMATCH. Same instruction key from two sources in one caliber refuses.

### Approval is not payment — call `check_now`

**If you treated the signed basic-ops USDC approval as the subscription, billing stayed lapsed.** After the owner executes the approval — or if that approval is already on-chain — call `check_now` with **`tier=basic` or `tier=pro`** (`POST /v1/billing/check_now {"tier":…}` on the same host as `/v1/billing_status`, Safe `dlk_` key). An empty body is poke+join only and **does not collect**. Read `collect.outcome` on the 200 — do not treat HTTP 200 as paid. Do not re-approve on `pulled` / `pending` / `not_due`. Do not invent `/v1/account`. Do not invent collect calldata. Do not skip `check_now` and poll `get_billing_status`. Paid `install_package` refuses until a layer is current or grace **after collect**. Then the mandate sitting.

### Wizard is `owner-url --wait`, not `owner-serve` stdout

**If you started `makinax owner-serve` and handed over what it printed, that is not the tokened URL.** Run `makinax owner-url --wait`. SSH `-L 8437:127.0.0.1:8437` when remote. Chat never starts `owner-serve`. Speak `say_before` / `say_after` on the mint.

## 0.7.0-rc.14 — chat is a linear rail: surface, keystore, proposer, then both corridor packages, then one owner batch

**Coverage since `v0.7.0-rc.13` (the tag, `cbbc173`).** Compute the PR list after merge.

### Ask wizard vs chat first — wizard may need SSH; chat never opens the portal

**If you kept notes that onboarding starts by asking for a Safe address, or that chat should start `owner-serve` after ownership transfer, those notes are false.** `ask_first` names two ways: (1) owner-page wizard (may need SSH port-forward), (2) this chat. Record with `record_onboarding_surface`. After `chat`, `get_onboarding_status.next` is the linear rail and overrides every other producer. Chat never starts `owner-serve`. After ownership transfer the sit is the proposer on Safe Settings, then `present_proposer_registration` / `submit_proposer_signature`.

`makinax init` asks the same surface question first and writes the starter. An existing Safe is `makinax onboard` / `configure_safe` after that, not the first question.

### The agent generates the keystore

**If you told the user there is no non-interactive keystore path, that is false.** Recommended: `create_operator_keystore`. Alternative: they run `makinax keystore-create` in their terminal.

### First sitting installs starter-kit AND basic-ops, then one owner batch

**If you asked which of the four paid packages, or generated a 6-tx batch before any package was installed, that sitting was incomplete.** First sitting is always `dialectic/starter-kit` and `dialectic/basic-ops-subscribe` (0.5 USDC mint on the **operator**). `list_packages` is not a first-install picker. Paid yield/borrow is a later sitting.

`generate_onboarding_batch` refuses when `dialectic/starter-kit` is not installed — that thin batch cannot emit declared feeds. Do not propose until the corridor installs land.

A 200 mint without `secret.api_key` is not a retry. The curator recovers or refunds. Do not ask the user to run `makinax register-api-key` as the happy path.

A catalog **401 with a bearer** is replica lag (curator server #85), not a missing mint. `list_packages` / `install_package` retry the GET (immediate, then once more). A persistent 401 says `unknown_key` / do not mint again — not "mint an API key first". Never remint to "fix" that 401.

### `verify_setup` is not green before corridor install

**If you treated `verify_setup` exit 0 with no packages as rail-done, that is false.** Missing first-sitting packages report `first_sitting_incomplete`. `list_packages` `chain` accepts `"base"`, `"8453"`, or `8453`.

### Ownership transfer writes its receipt when the chain already matches

**If status still pointed at the owner page after handover because `ownership_transferred.json` was missing, that hole is closed.** The gatherer writes the receipt when owners match the recorded signers.

Host `instructions` no longer say there is no MCP tool to approve — proposer and mandate have `present_*` / `submit_*`.

## 0.7.0-rc.13 — receipts reconcile, proposer is re-signed after handover, swaps flag executable, paid install requires a key

**Coverage since `v0.7.0-rc.12` (the tag, `04370f2`).** Compute the PR list after merge.

### Ask wizard vs chat first — before a Safe address

**If you kept notes that onboarding starts by asking for a Safe address, those notes are false.** `get_onboarding_status` publishes `ask_first` until `record_onboarding_surface` (`wizard` | `chat`) is recorded. On a true blank slate (no Safe, no receipt, no packages, no mandate), `next` / `current` are that question. Mid-rail work already done keeps its `next` (Option 1). Do not ask for a Safe address until they choose.

### Lost CREATE2 receipts no longer HALT the rail

**If you told the user to "resolve this by hand" because a mined Safe had no `safe_deployed.json`, that advice is stale.** `chain_says` Present at this operator's CREATE2 address is this run: the step is Done and the receipt is written. A tx-service delegate row is still not adopted without a receipt.

### After ownership transfer, the proposer is re-signed — not pasted into Tx Builder

**Pre-transfer `proposer_set` is not durable.** Safe tx-service delegates die when the operator stops being an owner. Order (proposer then transfer) cannot keep the row. The extra sit is: `present_proposer_registration` then `submit_proposer_signature` (new owner, EIP-712, etherscan verifiedSignatures). Then `propose_onboarding_batch`. Do not import JSON in the Safe Tx Builder.

`propose_onboarding_batch` accepts optional `tx_builder_json` so a prior generate artifact can be proposed after an RPC flake.

### A quoted swap is not an executable swap

**`get_swap_quote` now carries `executable` and `missing_feed_routes`.** If the module has no feed route for the input or output, `next` does not invite simulate/execute. G1 will deny unpriceable pairs anyway. Starter-kit on Base currently prices the package's registered assets (not WETH/USDC unless the package adds those routes — that is a package fix, not a Kit invent). `working_kit_next` / `complete_next` no longer prescribe WETH/USDC.

### Paid install requires a minted key. GitHub is not a paid catalog

**If you kept notes that a paid package "installed anyway" when mint failed, those notes are false.** A `Plan::Buy` that does not mint **refuses and does not persist**. Keep USDC on the **operator** until mint succeeds — do not move the mint funds to the Safe first.

The git catalog is not fetched. `GET https://feed.dialectic.com/v1/catalog` is the live catalog (measured 2026-09-01: 401 `missing_key` without a bearer). Mint first (keep USDC on the **operator**), then install. `file://` catalogs stay for tests. The Kit still does not invent x402 `expires_ns` (#17 is a curator server fix).

`[packages].catalog_url` written by `init` is still the git URL (so `catalog_default` keeps testing what ships). Fetch remaps that URL to the curator endpoint once a key exists.

`verify_setup` `working_kit` is false once any paid package is installed.

## 0.7.0-rc.12 — free is a Working Kit, paid composes a root, and configure_safe is not the leftover

**Coverage since `v0.7.0-rc.11` (the tag, `e8fc47b`).** The range is this
cut's own merge. Compute it after the merge, do not type a count first:

    git log --oneline v0.7.0-rc.11..HEAD | grep -o '(#[0-9]*)' | sort -u

### After a Safe and module exist, the Kit writes them. It does not send you to `configure_safe`

**If you kept notes that say "quick setup stopped, now `configure_safe`" or
that `get_onboarding_status.current` is `identity_ok` while a Safe is already
on chain, those notes are false on this build.**

`run_quick_setup` writes `[safes.<chain>-safe]`, the starter-kit Kyber
mapping (`add_swapper_mapping`), and hot-reloads, as soon as the Safe and
module exist — including when the 9-step rail is still at a WAIT (the
tx-service has not indexed a fork Safe). `next` never names `configure_safe`.

`get_onboarding_status.current` follows the 9-step rail (`safe_deployed` …
`complete`) when a Safe is already on chain. It does not bounce you back to
Option 1 / `identity_ok` / `configure_safe`.

`configure_safe` is still the tool for Options 2/3 (an existing Safe you
bring). It is not the leftover of Option 1.

### Free does not compose a root. The Working Kit is deposit + first swap

**If you kept notes that say "install then `compose_root`" or that
`verify_setup` must go `ready:true` before a free user can swap, delete
them.** That is the paid sitting, and reading it onto free is how the
agent invented a leftover.

Free / unset installs `dialectic/starter-kit` only and **does not
`compose_root`**. Swaps use the starter-kit assets and their provided
feeds, through the Kyber mapping the corridor wrote. `next` is: deposit
that Safe, then `get_swap_quote` (WETH/USDC).

`get_onboarding_status` carries `first_swap` once a module exists. On a
one-shot client the launching probe is awaited, so the field settles
instead of staying `checking`.

`verify_setup` on the free path is unrooted on purpose
(`unrooted.working_kit=true`) and does **not** prescribe `compose_root`.
`ready:false` here is not a miss. Bar A is after a paid root.

### Creating the operator keystore also creates the guardian

**If you have a step that says "now create a guardian so `addGuardian` can
ride the batch", that step is gone.** `create_operator_keystore` (and the
quick-setup operator-ready stop) provisions the guardian in the same
keystore sitting. `addGuardian` is on the one owner batch. The passphrase
is not in the tool response; the backup pointer is.

### basic/pro compose a root, and that root rides the owner batch

**If you kept notes that `compose_root` on onboarding is a later sitting
after the owner batch, or that `generate_onboarding_batch` cannot see a
rootfile the Kit just wrote, those notes are false.**

`basic` / `pro` install `dialectic/starter-kit` and
`dialectic/basic-ops-subscribe`. They compose once a signed mandate is
active at the mandate sitting (`compose_root` with `probe=false` — the
documented onboarding path). The artifact is a rootfile, not a button.

`generate_onboarding_batch` looks up that rootfile in **this Kit's state
dir** (not a process-global `~/.makinax`). `setAllowedInstrRoot` is the
final call of the one owner batch when the live root is zero. Feeds,
`enableModule`, `addOperator`, and `addGuardian` stay on that same
batch.

No mandate yet → compose is skipped and the skip names the sitting. Free
still does not compose even if a mandate exists.

## 0.7.0-rc.11 — the setup corridor stops dead-ending, and a broadcast waits before it judges

**Coverage since `v0.7.0-rc.10` (the tag, `292aedd0`), so an absence can be
checked rather than assumed.** FIFTEEN merges have landed since that tag: nine
have entries below, and six are deliberately absent with the reason stated.
Re-measured at `39785df`, not carried forward:

    git log --oneline v0.7.0-rc.10..HEAD | grep -o '(#[0-9]*)' | sort -u
    (#367) (#368) (#370) (#371) (#372) (#373) (#374) (#375) (#376) (#377)
    (#378) (#379) (#380) (#381) (#382)

**This list previously said TEN and named ten, and it was wrong the moment it
was written** — not stale, wrong. The command above, run at the commit that
introduced it, already returned ELEVEN: the merge carrying the coverage claim
(#378) is itself in the range, and the list was computed on the branch before
that merge existed. A derivation that stops matching its own quoted command the
instant it lands is worth more as a recorded failure than as a silent fix, so it
is recorded here: **the range is `..HEAD`, and the entry describing the range
becomes part of it.**

- **#367** — the headless refusal names its constraint. **Entry below.**
- **#368** — the owner page's crash fallback stopped describing a page that no
  longer exists. **No entry: nothing an agent can observe changed** — not a
  tool response, not a refusal, not a schema. It is a browser screen a person
  reads after an error boundary fires, and this document's audience is the host
  agent. (That this leaves user-facing changes with no channel at all is a real
  gap, and it is filed as one rather than papered over here.)
- **#370** — the release smoke answers its prompts by question instead of by
  position. **No entry: release tooling.** It runs at the cut and nothing it
  does is reachable from a running Kit.
- **#371** — the build script stopped re-running on every cargo command. **No
  entry: build internals.** Same binary, same behaviour, built faster.
- **#372** — a broadcast step waits before it judges. **Entry below.**
- **#373** — the wizard-driver contract gained a payload namespace. **No entry:
  nothing an agent calls changed.** It added assertions to a shared test
  contract and a sentence to the chat rail's text renderer, and that renderer
  had no caller at the time — the fact reached an agent one merge later, under
  #374, which is where it is described.
- **#374** — tool descriptions, the funding ask, and who pays. **Entry below.**
- **#375** — the operator key is created where you already are. **Entry below.**
- **#376** — `makinax owner-url --wait`. **Entry below.**
- **#377** — an rc's release notes stopped telling testers to `brew install`.
  **No entry: release tooling.** It changes what the published notes say at a
  cut; nothing it does is reachable from a running Kit. It matters to whoever
  installs a prerelease, which is not this document's audience.
- **#378** — the rc.11 version bump and the coverage claim above. **No entry:
  release tooling**, and the one defect it did ship to a reader is corrected in
  place above rather than described twice.
- **#379** — the wrong key named, a fixed defect stated as current, and a
  readiness message pointing at a knob that cannot move it. **Entries below.**
- **#380** — who pays for the curator credential. **Entry below.**
- **#381** — a fork-readiness `fail` stops reading as a stop. **Entry below.**
- **#382** — five self-contradictions from the ship gate. **Entries below for
  three of them.** The other two — validation errors painting red before the
  reader has typed anything, and a completed step losing its label in the
  wizard rail — are **browser screens, no entry, on #368's reasoning above**:
  nothing an agent calls, receives or is refused by changed. That reasoning has
  now excluded user-visible fixes twice, which is the gap #368 filed becoming
  a pattern rather than an incident.

### A step that was broadcast and not yet confirmed says WAIT, instead of that it did not happen

**If you are running rc.10 or earlier, quick setup on a real chain walks into
this, and the corridor's recommended route is where it happens.** Read this as
a warning about the build you have, not as a feature note.

Every chain-facing step was judged by reading the chain in the same instant the
transaction was broadcast. On a chain with a block time — Base, mainnet, any of
them — a SUCCESSFUL deploy is not readable at that instant, so the read came
back empty and the step was reported as *"did not land — the chain has nothing
at the predicted address. No receipt is written, so a retry will judge it
fresh"*. The transaction had in fact done exactly what it was supposed to.

**The sentence that follows on the next run is the one that stranded people.**
Re-running found code at the predicted address with no receipt for it, called
that a contradiction, and refused to advance with *"Resolve this by hand."* So
the product named the recovery, promised the retry was safe, and then declined
to perform it — because between the two runs the transaction mined.

This affected **four** judgement points, not one: the Safe deployment, the
module deployment, the handover of the Safe to your signers, and the operator's
registration as the Safe's transaction-service proposer. Patching one moved the
wall to the next.

Each of them now waits before it judges. The first three wait for the
transaction receipt; the fourth polls the transaction service, whose delegate
list is what every later run reads, because a service can accept a registration
several seconds before it lists it. **Both waits are bounded** — an unbounded
wait is a hang in a screen you are sitting in front of.

**What changes for you is the vocabulary of the refusals, and one of them is
new.** A step whose broadcast has not been confirmed is now a WAIT that names
what to run to resume, not a failure. A transaction that MINED AND REVERTED is
reported as its own outcome — it is neither absent nor confirmed, and telling
you to wait for it would be telling you to wait forever. A transaction that
mined successfully while the follow-up read still shows nothing is reported as
an endpoint that is behind, which is what it is.

**Nothing about what counts as confirmation has changed.** A receipt is still
written only when the chain agrees, a step at an unexpected address is still
refused rather than adopted, and no receipt is written on a guess. If you kept
notes saying "did not land means retry", they are now too narrow: *did not
land* still means that, but a broadcast that has not been confirmed says WAIT
and means it.

### A fork-readiness `fail` is a REPORT, not a gate — and the binary never gated on it

**If you maintain notes, references or a checklist that say "fix fork readiness
before any write", delete that instruction.** It was wrong in a way worth
stating precisely: it did not describe the product. `fork_readiness` is
COMPUTED AND REPORTED in the `health_check` body and **nothing reads it to
decide anything** — no branch in the binary consults it, and no write has ever
been refused on it. Five sentences across five documents were the entire gate,
and a document that instructs a stop the product does not perform is worse than
silent.

**Slow is not broken, and on a public RPC slow is the EXPECTED result.** The
probe runs on a fixed internal budget with **no retries**; a simulation gets
`[fork] timeout_ms` (120000ms by default) and `retries` (5) — roughly 96x
wider. Measured, keyless: publicnode 1467ms, base.org 2337ms, drpc 3179ms,
llamarpc timed out — while anvil forked Base in 1.39s and the writes succeeded.
So the probe failed on endpoints that then worked.

**`[fork] timeout_ms` cannot change a probe result.** The probe's budget is
fixed and CAPS that setting, so raising it reproduces the identical failure.
The old message named it anyway.

What the failure now says: whose budget was exceeded, that `[fork] timeout_ms`
is independent of it and cannot move the outcome, that this is **not a
prediction that a write will fail**, that it is **not a verdict on the
endpoint** — which may be healthy and merely slower than a health check waits —
and that `[fork] probe = "off"` is the setting for an endpoint you know is
slow. It replaces `fork backend unreachable ({endpoint})`, four words of which
were an unearned diagnosis: the endpoint had accepted the connection.

**What did NOT change: the probe, its budget, its cap, or the `probe`
default.** No number moved. This is a change in how a `fail` is to be READ, and
the anti-discovery guarantee survives intact — a genuinely broken fork backend
is still not something to find out about by attempting a write. Record a
`fail`; do not stop on one, and do not hold a release on one.

### The curator credential is MINTED BY THE KIT during install and paid by the OPERATOR

**Reverse whatever you have written about feed API keys.** The prior guidance —
that a paid package needs a user-supplied subscription key registered *before*
installing — describes a route that is no longer the default and had not been
for some time. `install_package` mints the credential itself, **paid by the
operator out of its own keystore, once per `(curator, safe)`**. The user is
asked for neither a key nor money.

Nothing is spent when the package **declares no feed on this chain** (the free
tier and the starter kit land here and buy nothing), when a credential for that
`(curator, safe)` is **already held**, or when the caller **passed an
`api_key`**, which wins over the stored one.

**Fund the operator for the CEILING, not the price.** Payment moves in USDC
from the operator's own address, so an operator funded with gas alone cannot
mint. Ask for **up to 1.00 USDC per curator** on that chain: today's price is
~0.5, and the Kit pays whatever the curator asks up to 1.00 **without prompting
again** — that ceiling is the most that can leave the operator with no human in
the loop.

**Three declines, three different remedies, and one of them is not funding:** a
read-only build has no wallet (needs a signing build); no operator key means
`[signer]` is `unsigned` or will not load (fix the signer); and **a curator
asking above the ceiling is not fixed by adding USDC** — the ceiling is
deliberately not a config key, so raising it takes a release. Do not tell a user
to send more money for that one.

**A failed mint does NOT fail the install.** The package installs anyway,
uncredentialed, and the report says so. The symptom then surfaces two stages
later at `feed_live`, when the feed will not serve. Read the mint report at
install time rather than meeting it there.

`register-api-key` keeps its section, re-framed as what it is: the route for a
user who **already holds** a key bought out-of-band. Every rule about never
handling the secret is unchanged and still correct.

**The onboarding stage table was missing two of the thirteen stages** —
`curator_auth` and `feed_live`, the two this change is about. An agent
following that table skipped exactly the stages that decide whether a paid
package can serve.

### The unrooted remedy named a route that ends in the product's own refusal

`compose_root` requires a drafted mandate. Three shipped surfaces told you to
run `install_package → compose_root`, so **following the route verbatim
produced a refusal for a step the route never mentioned.** All three now read
`install_package → propose_global_mandate → compose_root` and say that the
mandate step is not optional.

The third of those is the one to know about: **the starter config `makinax
init` writes carries the route as a numbered list** — the file a new operator
reads before anything else. It is now six steps, not five.

### `audit_package` stopped issuing a clean bill of health over nothing

Two defects, and the second is the one that should change how you read past
results.

The visible one: `"2 of 0 venue check(s) could NOT be independently verified"`.
The numerator comes from the venue list, the denominator is counted separately
over the manifest — two producers, and when they disagree a ratio asserts
something false. When they disagree it now says so, and names the disagreement
as itself a finding.

The consequential one: **an empty manifest satisfied every clean condition
trivially.** Zero hard findings, zero warnings, both lists empty — all true of a
manifest with no positions — so the tool rendered *"all 0 venue(s)
independently verified; no issues"*. That is a clean verdict over an examination
that never happened. It now says the manifest declares no positions, that
nothing was examined, that this is an empty result rather than a clean one, and
to check you audited the package you meant. **A prior `solid` from this tool
may have been vacuous; re-run it before relying on one.**

### A keystore made for a guardian or a curator said it had made the OPERATOR key

`create_operator_keystore` returns a `tell_the_user` sentence that agents are
instructed to relay **verbatim**. For every role it said *"their operator key
exists"*, and it pointed every role at the owner page's **Operator key panel**,
which covers the operator only. So a guardian key was announced as an operator
key and its holder was sent to a panel that would never show their passphrase.
The sentence now names the role that was actually made, and sends
guardian/curator to the passphrase file instead of that panel.

### Blank-slate `onboard` is no longer described as asking for a Safe address

Three shipped surfaces stated a **fixed defect as current behaviour**:
`makinax --help`, `makinax init`, and `quick-setup --help` — the last of them
as the *rationale* for why `onboard` could not be the front door. Blank-slate
`onboard` in fact opens by asking **which describes you: no Safe yet, or you
already have one**, and only the second branch asks for an address.

**If you routed a Safe-less user away from `onboard` on the strength of
`--help`, you routed on a false statement.** The onboarding skill had already
recorded the claim as fixed while the binary went on making it — skill/binary
drift, in the direction where the skill is right.

### `makinax init` now emits a commented `[owner]` block

The console port defaulted silently and appeared nowhere in the file the Kit
writes for you — it was discoverable only by reading the annotated example
beside the binary, or by running `strings` on the binary, which is what one
walk actually resorted to. `init` now emits `[owner]` commented, with `port`,
`bind` and `enabled` at their defaults, like the rest of the template.

### The headless signing loop names its constraint, and stops guessing why a paste failed

rc.10 told you to SHOW and SUBMIT in the same session. The tools themselves
did not: `present_mandate_for_signing`'s `next` named the submit call and said
nothing about where, and when the paste then failed the refusal offered a cause
— *"(it may predate a restart)"* — that was usually wrong.

Presentations live in the server process that showed them. A `makinax <tool>`
shell call starts its own server and exits, so **the paste-back ceremony cannot
be driven from the shell at all**: two calls are two stores, and the loop can
never close. "It may predate a restart" sent that user to re-run SHOW and hit
the identical wall, so a structural failure read as transient.

Both SHOW responses now carry the constraint in `next`, and both refusals name
it instead of speculating. The batch half gains it too — it never guessed, but
it never explained either, and "present again" is the same dead end when the
reason you cannot is structural.

**Nothing about which pastes verify has changed.** This is what the tools SAY,
not what they accept. If you cached a presentation id, it is as valid or as
stale as it was before.

The rule behind it, worth carrying: **a refusal may say what it does not know,
but must never offer a cause it has no evidence for.** A named cause is read as
a diagnosis, and a wrong diagnosis costs more than an honest "this is what has
to be true".

### Your agent's key is created where you already are, and the tool no longer hands you the passphrase

**Two changes, and the second one changes a response you parse.**

The setup wizard used to stop at *"Create the operator key and fund it — could
not check / Your move — this one is in your configuration, not on the chain"*
and offer nothing to do about it. The capability existed one tab away in the
console. That stop now offers the action itself, so the recommended path
reaches it.

**In chat, `create_operator_keystore` now returns a POINTER to the backup, not
the backup.** The `backup` block used to carry `passphrase` and
`keystore_json`. It now carries `where_the_user_collects_it` — the path the
passphrase is written to, 0600 on the host — plus what to tell the user. **The
passphrase is not read on that path, so it is not in the response, and it
cannot reach your transcript, your logs, or any note you keep.**

If you parsed `backup.passphrase`, it is gone and will not come back. Relay
where the pair is and tell the user to save it in a password manager; a
keystore without its passphrase cannot be opened by anyone. **Do not go and
read the passphrase file** — the shape exists so the secret has no path to a
transcript, and reading it by hand puts it back.

**The owner page still shows the pair to the USER, in their own browser**, and
that is unchanged. The person gets a real backup either way; only the surface
carrying it differs.

### Every argument a tool requires is named in the description that sells it

Nine tools required an argument their own prose never mentioned, so a call
built from the description alone was refused for a reason the description could
not have told you. `audit_package`, `get_package`, `remove_package`,
`complete_migration`, `generate_migration`, `get_confirmation`,
`record_review_outcome`, `resolve_operation`, `submit_batch_signature` and
`get_swap_quote` now name theirs.

**One of them is a money shape, not a wording fix.** `get_swap_quote`'s
`input_amount` is a RAW decimal string in the input token's own decimals — 6
USDC is `"6000000"`, not `"6"` — and the description now says so.

**`get_onboarding_status` gained `payment`.** It carries `payment_modes` (today:
`operator_pays`, and nothing else) and `who_pays`, a sentence stating that the
agent buys the data credential from its own wallet. If you were inferring who
pays, stop inferring; read the field.

**And the funding instruction now asks for both currencies.** It said "send some
gas". Gas is what setup itself spends, but installing a package that serves a
data feed also buys a credential in USDC from the same wallet, up to a ceiling
this Kit enforces. The ask is conditional — nothing at that point knows whether
a package will be installed — and it names the ceiling rather than an estimate.

**A dead owner page now tells you to start it yourself.** The instruction used
to say to run `makinax owner-serve` in a terminal or keep an MCP host session
open. It now says to start it in the background yourself and hand the user only
the link, with the shell-less fallback still named.

### `makinax owner-url --wait`, for the caller that just started the server

Backgrounding `owner-serve` and asking for the link immediately used to fail —
not as an error path, but as **the expected first answer of the correct
sequence**. Nothing in that sequence told you when the server was up, and the
backgrounded process's output is deliberately unreadable to you.

`makinax owner-url --wait` polls until the page answers or the deadline passes
(default 15s, `--wait=<seconds>` to change it), then prints the tokened link.
**Two things must become true, not one:** the token file is written when the
page first serves, so on a cold start neither the token nor the port exists
yet. The whole answer is retried, and on timeout you get today's message
unchanged.

**`--wait` is opt-in.** A bare `owner-url` still answers immediately, because a
person at a shell wants an answer, not a wait. The deadline bounds when
attempts stop STARTING, not elapsed time — a request already in flight carries
its own timeout, so `--wait=2` can take longer than two seconds.

## 0.7.0-rc.10 — you can read what you are signing, and the front door is setup

### FOUR NEW TOOLS: signing a mandate, or the setup batch, with no browser

`present_mandate_for_signing` / `submit_mandate_signature` and
`present_batch_for_signing` / `submit_batch_signature` did not exist in rc.9.
They let an owner with no browser sign on any tool they already have — cast, a
hardware wallet, Etherscan's Sign Message — and paste the signature back.

**These are SIGNATURE TRANSPORT, not authorisation.** The owner's signature over
the exact bytes that were presented IS the authorisation; the tool carries it
and can no more forge one than you can. There is still no MCP tool that
approves, activates or confirms anything, and the operator key alone can never
produce an activation.

Working rules:

- SHOW, then SUBMIT **in the same session**. Presentations live in the running
  process, so a `present…` in one invocation and a `submit…` in another cannot
  see each other.
- Show the user everything SHOW returns, in full. Its `mandate` field carries
  the **decoded terms as labelled rows** — the caps, the cadence, the review
  thresholds, the debt rule — describing the very document the digest binds.
  The whole mechanism is that they read what they sign, and an acceptance gate
  where the human sees an opaque blob is cryptographically sound and
  semantically unwitnessed.
- The batch half collects owner signatures to the Safe's threshold and then
  broadcasts. **The operator's signature never counts toward that threshold**,
  even where the operator is also an owner.
- Refusals name the mismatch: an unknown or stale presentation, a document that
  changed since it was shown, a malformed paste, a signer who is not an owner.
  The Safe app's off-chain flow produces a contract signature this loop cannot
  verify, and the refusal says so.

### A mandate this Kit cannot render is REFUSED, never presented

If the terms cannot be rendered, no signable presentation is created at all and
the tool errors, naming what failed and pointing at the owner page. **Do not
treat it as transient and retry**, and do not fall back to presenting the
message alone.

The reason is about you specifically. The browser may show a render error
*beside* the document, because a human reading a page sees the caveat next to
what it is about. Your relay summarises, and a caveat field is exactly what a
summary drops — so "present with a warning" degrades to "present" precisely
where the warning mattered.

### The onboarding rail carries five new fields

`operator`, `payment_modes`, `safe`, `tier` and `first_swap` are all new since
rc.9 — and one rule matters more than any of them: **absence is an explicit
`null`, never an omitted key.** Do not read a missing key as "not yet"; the key
is always present and only its value varies.

- **`operator`** is the agent's wallet — where the funding stop asks money to be
  sent. Take the address from THIS FIELD. It used to ride only inside the
  funding instruction's prose, and no renderer can safely pull an address out of
  a sentence. `null` means no operator key yet; a malformed value is refused
  rather than repaired.
- **`payment_modes`** is how the credential gets paid for, stated by the module
  that does the paying. Offer what is there and assume nothing — with a single
  entry there is no choice to present.
- **`safe`** is the deposit address, and it appears **only on a complete rail**.
  Mid-run the Safe may exist without being the user's yet, so do not offer it as
  a place to send funds before the rail says complete.
- **`tier`** is the recorded plan answer verbatim (`free` / `basic` / `pro`).
  `null` means never asked — which is not any of the three answers.
- **`first_swap`** is `available`, `checking`, or `unavailable` with a `why`.
  `null` means **this build does not probe swaps** (the quote adapters are
  write-gated). Say that; never say the Kit *cannot* swap, which is a verdict
  nobody reached, and never report a `checking` that no probe backs.

"This build cannot probe", "the probe timed out" and "no route for this pair"
are three different sentences and must not collapse into one.

### Failed G1 signature verifications now charge the rate limiter, count-first

A well-formed but wrong signature used to cost nothing, while a fat-fingered
paste was charged — backwards, since the free one is the brute-force shape. A
failed verification is now charged, and **at exhaustion the limiter answers
before verification runs at all**.

So a `rate_limited` refusal is a statement about the WINDOW, not about the
signature you sent. Do not read it as "that signature was wrong", do not retry
the same paste expecting a different classification, and do not use repeated
attempts to probe which paste is closer — by design, you cannot tell.

### The owner page's default landing is the setup corridor

While the machine reports setup unfinished, the page opens on the guided setup
flow rather than the mandate ceremonies list. When you point a user at the page,
describe it as where they set the Kit up — not as a signing page. It is no
longer labelled unfinished, because it is not.

### The three preset columns are PUBLISHED, and picking one answers debt

New this release, and the referent for the entries below. A **preset column**
is a complete answer set for the G1 mandate interview — `cautious`, `balanced`,
`active` — one column per posture, every cell ruled by the owner rather than
computed. The money cells are basis points of `intended_deposit`, so a column
sizes itself to the deposit; the rest are literal.

They differ in kind as well as in size: `cautious` wants explicit approval on
every review and will not act on missing market data, where `balanced` and
`active` use a veto window and will. The cell the corridor's card leads with is
`allow_debt_positions` — no, no, yes — and it is what the next two entries are
about.

They are now **served on the wire**, from one producer, in two places:

- `propose_global_mandate` called with no `answers` and no `profile` — the
  interview — returns a `presets` block beside the questions;
- the owner page's `/api/config` serves the same block, byte-equal.

So the cards a user sees on the page and the columns you describe in chat are
the same cells. Read them from the block rather than carrying your own copy.

**The served cells are the RAW column, `allow_debt` included.** They are spec,
not a prediction for any particular setup: the precedence chain below resolves
the real debt answer at proposal time, against installed packages the block
knows nothing about. A block that pre-resolved it would freeze proposal-time
facts into an open browser tab.

`propose_global_mandate` takes a new **`overrides`** argument for the
apply-then-edit flow: named-field edits on top of the column a `profile`
derives. It requires `profile` — with `answers` you already hold the whole set
— an unknown field id is refused with the list of real ones rather than
ignored, and an override that breaks the document's coherence is refused
exactly as a hand-typed answer would be.

`record_quick_setup_inputs` likewise takes four new optional arguments —
`tier`, `preset`, `balance_anchor`, `allow_debt` — so the corridor's answers
are recorded where the mandate can later be built from them. Absent means
NEVER ASKED and is recorded as such; `allow_debt` in particular records
silence as silence and never derives.

### Debt is answered by the PACKAGE before the preset column

The product owner's ruling (R-DEBT-PKG). The derivation chain for `allow_debt` is now
**explicit answer > installed package requirement > preset column**. Packages
are chosen before the mandate, so an installed debt-using package answers a
silent profile before the preset's default does — the user chose that
capability and is paying for it, and a column must not silently forbid it.

**Two things arrived together here, and rc.9 had neither.** In rc.9 a profile
that did not answer the debt question was refused outright on every path — the
column answered nothing, because a preset was not an answer to anything. Now
picking a preset IS answering debt (R-PRESET: choosing the card is choosing its
headline cell), and the package requirement sits above the column whenever it
does.

The long form is untouched: `propose_global_mandate` with `answers` and no
preset still refuses a silent debt question rather than picking for you. The
column answers only where a preset was actually picked.

So a `cautious` profile with a debt package installed proposes
`allow_debt_positions: yes`, and the response names the package that required
it (`debt_required_by`) — the flip is never silent. An EXPLICIT `no` over a
debt package is not overridden; it is surfaced as the contradiction it is,
because the user outranks the package and the package outranks only the column.

### An unreadable debt position ASKS rather than deriving

Its sibling, and a new refusal to handle. When an INSTALLED position cannot be
classified, the middle level of that chain is unanswerable — so the **silent**
derivation refuses instead of guessing, naming the package, the position, the
key it could not resolve, and the one-field remedy: answer `allow_debt`
explicitly. An explicit answer proposes unimpeded, because it needs no
classification at all.

The proposal itself is never blocked outright. The user is trying to CREATE a
mandate; refusing that leaves them with none.

### Quick setup proposes the mandate from the answers it already collected

`run_quick_setup`'s response gains a **`mandate_generation`** field. It is
populated exactly when the run stopped at the mandate ceremony and is an
explicit `null` otherwise — the key is always there, so do not read its
presence as the signal.

Where the corridor already recorded the preset, the deposit anchor and the debt
answer, it builds the G1 proposal from those records instead of making the user
give them a second time. It is the same proposal path `propose_global_mandate`
runs, not a second one.

It carries either the proposal or the reason there is none — read which:

- `generated: true` — the proposal, plus a **`provenance`** block. Report that
  block. Two of the document's inputs are the corridor's own rather than
  anyone's answer: `intent` is `yield`, and `assets` is empty because a fresh
  quick-setup Safe holds nothing. Propose through `propose_global_mandate` if
  the user's intent is trading or borrowing.
- `generated: false` with `never_asked` — the records do not cover the mandate
  questions. The card's preselection is a selection the user confirms by
  submitting, not licence for the machine to pick a posture nobody picked; the
  wizard re-asks. Do not fill them in.
- `generated: false` with `pending_id` — a global proposal is already pending,
  and the corridor never supersedes one, because an owner may be mid-review.
  Sign or reject that one on the owner page.
- `generated: false` with a `why` alone — the recorded preset did not parse, or
  the proposal path refused for its own reason, quoted verbatim.

A recorded silence on debt travels into the profile as silence; it is not
repaired into a `false` along the way, so removing the package can still change
the answer on the next proposal.

### Swaps no longer require an instruction root

The product owner's ruling: swap is the module's native path. The module executes swaps
without consulting `allowedInstrRoot`, and the Kit's encoder agrees — the swap
arm encodes straight at the module, with no leaf and no proof. The gate in
front of it was this Kit's own artifact, not the chain's rule, and it made a
rootless Safe's first swap unreachable.

If you cached "this Safe has no root, so it cannot swap", that is stale.

### What did NOT change: the bytes that get signed

The activation message and its signing domain are untouched. This release
changes what is **shown beside** a signature, never what is signed — signatures
produced against the previous build still verify against this one. If you have
cached a message or a digest for a pending proposal, it is still valid.

### Deliberately not given entries

Everything else merged since rc.9 is UI work on the owner page's setup corridor
(its shell, the gather form, the funding and signing stops, the working
timeline, the completion card), or build and CI changes — the SPA typecheck
gate, the read-only build cache, a release-smoke fix, a socket-probe fix.
Entries for those would be features and internals rather than behavior. The
corridor's own arrival is covered above, under the front door.

That remainder was MEASURED against the rc.9 tag, not asserted: no tool was
removed, no carried-over tool changed its description text, no tool lost an
argument, no response key disappeared, and every argument and response key
ADDED — `overrides`, `presets`, `mandate_generation`, the four new
`record_quick_setup_inputs` fields, and the four new tools' own — is written up
above.

**Not measured, so not claimed:** whether a key that kept its name changed its
type, its nesting or its meaning. If a payload surprises you, treat it as a gap
in this list rather than as a decision someone made.

### `makinax onboard` asks which flow you want, before anything that assumes an answer

On a blank slate it used to open with *"Your Safe address (0x…)"* — the one
question a brand-new owner cannot answer. Typing the true answer got
`` `I don't have one` is not an address (invalid string length) — try again ``,
and an empty line re-asked in silence, forever. The only exit was Ctrl-D.

It now opens with the flow question:

```
Which describes you?
  1) I don't have a Safe yet — makinaX deploys one for me
  2) I already have a Safe
```

Route 1 asks for **no address at all**: it writes the config and lands the
reader on the quick-setup picture, which is where they were always meant to be.
Route 2 is the interview exactly as it was.

The address prompt also takes *"I don't have one"* for an answer now — in those
words, or `none`, `no`, `I don't have a safe`, and the obvious neighbours — and
**says so in the prompt**. A way out nobody is told about is not a way out.

**What did NOT change, and is worth knowing:** `makinax init` then `makinax
onboard` already worked on a blank slate before this, and still does. The
starter config's zero-address placeholder is what `get_onboarding_status` reads
as "no safe configured", and `onboard` renders that as the per-chain quick-setup
picture. Route 1 writes that same starter config — one config shape, not two.

### The "no input to ask with" message no longer names the command you just ran

Running `onboard` with no config and no terminal answered: *"run `makinax
onboard` in a terminal"*. That is the command the reader had just run, in the
one situation where it cannot ask them anything. It now names `makinax init`
(no questions, scriptable) and `makinax owner-serve` (the same questions, in a
browser).

### `owner-serve` prints a link that carries the owner token, on a localhost bind

It used to print `http://localhost:<port>/` with no token, described as "safe
to paste anywhere". That link opened the console index — **and the console
index cannot render without a token.** Every visitor following it landed on a
fatal error screen whose own remedy text was false (it named a startup line on
the wrong stream, said to contain a token that was never there). The product
was handing out an error screen and then misdirecting anyone who hit it.

Now the printed link carries the token when the bind is `localhost`, and the
sentence under it is chosen by inspecting the link rather than assuming which
one was built. **Relay it as printed.** Do not withhold it, do not tell the
user to run `makinax owner-url` instead, and do not shorten it to a bare
`http://localhost:<port>/` — that is the link that fails.

The owner ruled this, and the reasoning is worth carrying: everything
destructive is gated by a signature only their private key can make, and a
localhost URL is reachable only from their own machine.

**A non-localhost bind is unchanged.** There the console is on a network, the
token is a bearer credential for a route that signs and broadcasts with the
operator key, and the link still prints tokenless — the user runs
`makinax owner-url` themselves.

### The mandate-signing link is unchanged

`…/proposed_mandate` still carries no token and is still safe to paste
anywhere: everything behind it is inert without a Safe-owner EIP-191
signature. Two links, two rules — read which one you were given.

### The rule about tokened URLs is narrower, not gone

Never read the owner token file, and never CONSTRUCT a tokened URL yourself: a
secret you assembled is one the product never decided to hand over. What
changed is only that a tokened **localhost** URL the product PRINTED may be
passed on. A tokened non-localhost URL still never reaches chat, reports, logs,
or memories.

## 0.7.0-rc.9 — installing a package can now spend the operator's money; the curator signing key rotated; credentials are bound to a Safe

### `install_package` may pay a curator, without asking first

**This is the change on this list most worth re-reading.** Installing used to
move no money under any circumstances. It now can.

An install pays when **all** of these hold:

- the package declares a data feed **on the chain being installed to** — not on
  some other chain the manifest also covers;
- this Safe holds no credential for that curator;
- the call passed no `api_key` of its own;
- the build can sign (a read-only build cannot, and says so).

It pays the curator's own quoted price — about 0.50 USDC today — from operator
funds, **capped at 1.00 USDC**. Above that cap the Kit refuses before signing
anything and reports the quoted price verbatim, so a genuine price rise reads
as a decision someone must make rather than as a mystery.

**There is no consent prompt, and that is deliberate**, under the standing
ruling that this Kit does not stop to ask permission for the things it was set
up to do. The safeguards are a declared ceiling and a receipt, not a question.

### Every install now tells you whether it spent anything

The response carries a `curator_credential` block on **every** install, charged
or not:

- when money moved: the amount, the recipient, the key's last four, and the
  settlement state;
- when it did not: one sentence saying why — no feed on this chain, a
  credential already held, an `api_key` you supplied, this build cannot sign,
  or the attempt failed and what it said.

**Never infer the answer from the block's absence** — it is always present. If
you are reporting an install to a user, report this line with it.

### A failed purchase does not fail the install

A curator that is unreachable, a price over the cap, a signer that will not
load: none of these stop the package installing. The package is installed and
**uncredentialed**, the block says so, and the install itself succeeded. Do not
re-run an install because the charge failed unless the message says retrying
will help — and do not tell the user their install failed, because it did not.

### Do not ask the user for an API key, and do not accept one offered

Unchanged in policy and worth restating now that the Kit can obtain keys
itself: a bearer credential in a tool call is a bearer credential in the
transcript. A user who already holds a key installs it once with
`makinax register-api-key --curator <name>` in their own terminal.

> **Not yet exercised against a live curator.** The payment path is tested
> end-to-end over a real socket against a scripted counterparty. The first real
> registration will be the first time a curator that can refuse for its own
> reasons is on the other end.

### The shipped curator pin moved from `0x7721a889…5ae0` to `0xb9ff46b9…5175`

Dialectic split its signing keys back apart: an **offline** KMS key now signs
manifests and the catalog, and a **separate** KMS key signs the datafeed. One
key had been doing both, which put the manifest key online in the feed server.

What changes for you: `BUILTIN_CURATOR_PINS` — the anchor the Kit uses when the
operator has configured none — names the new manifest key. **The datafeed key is
deliberately not pinned in the Kit** and never will be: feed items are checked
against each manifest's own `feed.signer_pubkey`, so a feed-key rotation travels
inside the manifest re-issue and needs no Kit release.

### This pin change ships in ONE release, with the republish, or not at all

**If you are reading this while cherry-picking the pin change on its own: don't.**
The pin is one address per curator, not a set, so the moment it names the new key
a Kit rejects every manifest still signed by the old one — which today is all of
them. It ships only alongside (a) the fleet republished under
`0xb9ff46b9…5175`, and (b) the retired-key versions marked `revoked`, which the
catalog's own CI requires because it verifies `active` and `deprecated` versions
against the current `curator.pubkey`.

The same constraint binds the datafeed key from the other direction, and it is
the one that surprises people: the manifest re-issue and the feed endpoint's
cutover **cannot be sequenced**. Audit L3 raises `signer_key_mismatch` at Hard
severity whenever the live endpoint's advertised key differs from the manifest's
declared `feed.signer_pubkey`, and `install_package` gates on hard findings.
Move the endpoint first and the manifests still name the old key; move the
manifests first and the endpoint still signs with the old one. There is no
ordering that avoids a hard finding — only a single cutover in which both land
together.

### The failure mode to recognise, because it reads like an attack

The pin is **one address per curator, not a set** — config `[packages.trusted_curators]`
*replaces* the built-in anchor rather than adding to it. So there is no window in
which both the old and new keys verify. Until the published fleet is re-signed
under the new key, a Kit carrying this pin rejects **every** entry with:

> curator 'dialectic' key 0x7721… does not match the pinned key 0xb9Ff…

That sentence is indistinguishable from a host substituting manifests, which is
what it exists to say. **Read it as a version-skew symptom first.** Two ways out,
and the second is the real one:

- **bridge**, if you must run an old build against the new catalog (or a new
  build against the old one) — put the key that actually signed the bytes you
  are fetching into `[packages.trusted_curators] dialectic = "0x…"`. This is a
  deliberate downgrade of the anchor to a value you chose; remove it afterwards.
- **upgrade**, which is the intended path. The pin and the published fleet are
  meant to move together.

### Already-installed packages are unaffected

Installation stores a verified manifest snapshot, and loading it re-reads no
signature and consults no pin. A Safe already running a package keeps running it
across the rotation. Only **catalog browsing** and **new installs** see the
anchor at all — so `list_packages` can go empty while everything installed
continues to work, and that is not a contradiction.

### Your existing credential is not moved, rewritten, or adopted

**No action is required and nothing you have registered stops working.**

The credential store used to hold one key per curator. It now holds one per
`(curator, safe)`, because a curator can issue a different key to each Safe and
issuing a new one **revokes the previous key for that Safe**. One shared slot
plus that rule meant registering a second Safe silently destroyed the first
Safe's access, while the store still looked healthy — one file, one key,
recently validated.

Every credential written before this release was pasted in by hand through
`makinax register-api-key`, which never asked which Safe it was for. **So there
is no Safe to record, and none can be inferred.** Rather than guess:

- the old file stays exactly where it is and is never rewritten;
- it resolves for any Safe that has no key of its own, so existing installs
  keep working;
- it is reported as **unscoped** — not as that Safe's — wherever a credential
  is described;
- a key bound to a specific Safe always outranks it for that Safe;
- binding a key to one Safe does **not** delete the old file, which another
  Safe may still be relying on.

`register-api-key` is unchanged and still writes an unscoped credential: it
pastes a key you were handed out of band, and it still cannot know which Safe
that key belongs to. Keys obtained through self-registration carry their Safe,
because the curator binds them and says so.

### Two things now answer per-Safe that used to answer for all of them

**The onboarding `curator_auth` stage.** It resolved through a scan of the
credential directory with no Safe dimension, so once *any* Safe had a
credential the stage read satisfied for *every* Safe. A second Safe could
onboard holding nothing of its own, be waved through, and have its feed traffic
resolve the **first** Safe's paid entitlement. Nothing failed, which is why it
would not have been reported. A Safe with no credential of its own now reads
not-satisfied and names the curator to register with.

**`get_billing_status`'s `key_scope`.** It printed a fixed caveat saying the
store was per-curator so no key could be confirmed as this Safe's. That was
true of every key at once, and therefore said nothing about the key in hand. It
now reports which: issued against this Safe, or registered before Safes were
recorded and not verified as this one's.

## 0.7.0-rc.8 — you get your keys to keep, and the agent stops making you type

### Creating a keystore now hands you the passphrase AND the keystore, once

**This reverses a property the tool used to advertise.** `create_operator_keystore`
promised the passphrase *"never leaves the host: not in this response, not in a
log, not in chat"*. It now returns a `backup` block carrying the passphrase and
the keystore JSON together, for **every** role — operator, guardian, curator —
and the old sentence is gone from the description rather than left to rot beside
the new behaviour.

**Why:** a keystore without its passphrase cannot be opened by anyone, including
us. A user with no copy of a passphrase they never knew existed loses that key
**permanently** when the host dies. Set against a certain total loss, the
exposure is bounded: this protects an **execution** key, not custody — funds live
in the Safe, and after ownership transfer the operator is not a Safe owner at
all.

**The trade you are making, in the tool's own words:**

> Putting these in this conversation moves the threat model from HOST COMPROMISE
> to host compromise OR TRANSCRIPT ACCESS — this chat history, wherever it is
> stored, synced or backed up. That is a deliberate trade: a key nobody can
> recover is the worse failure. Tell the user, so THEY decide where the copy
> lives. Do not repeat these values later in the conversation.

That paragraph is in the response beside the secret, not in a doc. The **audit
log is unchanged** and still records role, path and public address only, never
the passphrase.

The console shows the same pair once, with copy-both and download-both — one
file, because two artifacts and two buttons is one chance to take half.

### The agent runs the setup commands instead of asking you to

Four text surfaces changed, and that is the whole claim:

1. **The blank-slate `fix` text.** It said *"have the USER run `makinax init`,
   then `makinax owner-serve`, in their own terminal"* — so every shell-capable
   host dutifully cost you two terminal commands **on the path we call easiest**.
   It now tells the agent to run them itself and hand over only the link. A
   shell-less host keeps the ask-you fallback, named explicitly.
2. **`init`'s next steps**, which listed only CLI commands — so a user on the UI
   path read output steering them somewhere else, from the very command the UI
   path told them to run. The console line now comes first.
3. **`owner-serve`'s printed link.** It was always `/proposed_mandate`, so your
   first sight of the console was the mandate-signing page. It now opens the
   *"Which situation am I in?"* tree when onboarding is incomplete, and still
   goes to the signing page when a mandate actually awaits.
4. **The skill's Install section**, which documented only `brew` — see below.

**You still type two things, and that is deliberate:** the keystore passphrase
and `makinax register-api-key`. That command refuses a key given as an argument
or an environment variable precisely so it cannot reach a transcript.

### `brew` cannot install a prerelease, and the skill now says so

An agent asked to test an `-rc.N` build installed the documented way **silently
got the last stable release** — a different binary, missing the fixes it was
asked to exercise, with nothing to warn it. Prereleases deliberately do not move
the tap; the consequence was simply never written down. The Install section now
carries the by-URL path, the checksum step, and **asserting `--version` against
the expected tag before anything else** — because the checksum and the extract
both pass just as happily on the wrong binary.

It also documents the credential precondition for paid packages, which it had
never mentioned.

### Self-service registration ships DORMANT

The client and the quick-setup state are in; **nothing mints and nothing calls a
curator.** `CuratorKeyMinted` is a state that records — its own line reads *"no
curator feed credential was minted for this safe during setup — this run did not
attempt it"*, and nothing about the Safe is affected.

**⚠ These tests model the server. No live curator call is exercised anywhere.**

**The transport is deliberately held.** The auth model pivoted to an x402 payment
gate (product owner, 2026-08-25), so the EIP-191 signing path that shipped in the client is
**superseded and was never ratified**. It is not awaiting a decision; the decision
it was awaiting no longer exists.

### Your credential store is now keyed by (curator, safe) — and nothing migrates

**An existing credential file is left exactly where it is.** It is not moved, not
renamed, not rewritten. A Safe with its own registered key gets that key; a Safe
with none falls back to the old unscoped file, and the answer says which it used
(`Exact` versus `LegacyUnscoped`) rather than presenting one Safe's entitlement as
another's. Nothing is removed except by `--forget`, which removes all of a
curator's files on purpose so the store cannot lie about its own contents.

### READ THIS BEFORE A LIVE RUN

**None of these are closed by rc.8, and each is stated because it is still true
of this build — not inherited from rc.7's list.**

1. **Proposer registration's network half still runs in NO workflow.** The
   reachability boundary is covered offline; the POST and read-back are covered
   over recorded responses. No CI job calls the transaction service, on any
   chain. Unchanged through rc.3 → rc.8.
2. **On the `have_safe` route, quick setup is still offered above the command you
   need.** The dead end is closed — the screen ends with `makinax discover-module
   --safe <addr> --chain <name>` — but the offer still renders above it. Read the
   `next action:` line.
3. **The entitlement path has never been observed live.** A valid-but-unentitled
   key (402/403) is stored and reported as its own outcome, reasoned from the
   curator's documented codes and tested against a local socket. **No real 402 or
   403 has ever been seen from a curator.**
4. **The catalog carries no feed-ness signal.** Nothing in a catalog entry says
   whether a package serves a feed, so anything needing that answer still has to
   guess.
5. **The guard-batch fixes are DEFERRED TO rc.9, by name:** `ci_docs ⊆
   release_docs`, the path exclusion skipping the *line* rather than the
   *citation*, `bare_reference_mentions` blind to backticked prose paths, and
   `module_factory_guard` rendering a transport failure as *"recorded factories
   failed re-measurement"*. That last one is live: it was observed on a gate run
   reporting stale constants while both RPC endpoints were merely unreachable,
   and answering correctly seconds later. **A red on that job is worth re-running
   before reading it as content.**
6. **Test keys are unfunded as of 2026-08-21.** A fresh run starts unfunded and
   `quick-setup` cannot deploy until the operator is funded. A `funded` stage
   reading *"not ready"* is the new round starting, not a regression.

## 0.7.0-rc.7 — the credential was never the problem, and the front door asks first

### A valid key was reported as unvalidatable. Upgrade if you have ever seen that.

**`register-api-key` could reject a credential the curator had just accepted.**
Nothing was wrong with the key, and nothing was wrong on the curator's side.

The probe asked `GET /v1/status?package=<id>` — so it needed a **content
package** to exist *and be served*. It picked that package from the catalog, and
it picked `dialectic/starter-kit`, which **correctly has no feed at all**: the
Starter Kit holds no positions, so its prices come from on-chain oracles rather
than from a curator feed. The feed answered *"I do not serve that package"* —
a 404 — and the command reported that as a verdict on the credential.

The curator's handler makes the distinction unambiguous: an unrecognised key
stops at **401 `unknown_key`**, and the only post-auth 404 is
**`unknown_package`**. So that 404 *proved the key had authenticated*.

**A credential check was able to notice whether a content package served data,
and that was the whole defect.** Validation now asks
**`GET /v1/billing_status`**, which takes no package id: the request carries the
credential and nothing else — no package, no machine id, no catalog lookup. A
package being renamed, retired or left in draft can no longer break validation
for every user at once while blaming their key.

**A valid-but-unentitled key is now its own answer, and it IS stored.** 402/403
used to be reported as a rejected credential, which said the key was bad at the
moment the curator had accepted it. Past 401 the key authenticated, so these are
statements about the **subscription**. The key is stored and the message says so
— refusing to store would withhold the one thing that fixes it, because reading
`get_billing_status` to find out what is owed **requires a registered key**. Feed
reads still fail until the subscription is active.

### The front door asks which route you are on, before asking for a Safe

On a blank slate the Kit comes up in diagnostic mode with a single tool whose
text an agent is instructed to relay verbatim — so that text *is* the onboarding
UX. It named `makinax onboard`, sold as *"it asks for their Safe and chain"*: the
one question a brand-new user cannot answer, with no way to say *"I don't have
one"*. The browser console, which already ships the whole *"Which situation am I
in?"* decision tree, was named nowhere.

Now the route question comes first, the console is offered with its full sequence
(`makinax init` → `makinax owner-serve` → open the link it prints), and the
in-conversation path is the stated alternative.

**The shared config-load error FORKS rather than switches.** `init` is named
first and unconditionally because it needs no Safe address; **`onboard` is still
named, under its own condition**, for the user who already has a Safe — `init`
writes placeholder entries and adopts nothing, so an `init`-only answer would
have stranded them. If you are that user, `makinax onboard` is still your
command.

### rc.4's retraction ships in the tarball for the first time

rc.4's entry claimed *"rc.3's fourth caveat is FIXED"*. It was not — that caveat
was fixed in rc.5. The retraction has been on `main` since rc.6 was cut but was
not inside a release artifact until now. **If you read the changelog from an
extracted rc.4/rc.5/rc.6 install, that heading is still uncorrected there.**

### What a green CI run now means, which changed

`one_shot_teardown`'s checks reported `ok` for their entire existence without
ever executing: the file ran only in jobs that install no foundry, and each test
began `if !anvil_available() { … return; }`, which reports success. They now run
in the job that has foundry, a missing anvil there is a hard failure, and the
measurement is scoped to the invocation's own process group instead of scanning
the machine. **No product defect was found behind it** — the leak these guard
against was fixed in cc-131 and remains fixed; what changed is that the guard can
now fail.

### READ THIS BEFORE A LIVE RUN

**Item 1 is new and is about this release's own headline change.**

1. **⚠ The entitlement path has never been observed live.** `NotEntitled` is
   reasoned from the curator's documented status codes and tested against a local
   socket. **No real 402 or 403 has ever been seen from a curator.** Read it as
   *"the shape we modelled"*, not *"the behaviour we witnessed"* — the first live
   402 is its first exercise.
2. **The catalog carries no feed-ness signal.** Nothing in a catalog entry says
   whether a package serves a feed. rc.7 sidesteps this by never probing a
   package for a credential check, but **anything else that needs to know still
   has to guess** — which is exactly how `starter-kit` was chosen as a feed probe
   for a package that has no feed by design.
3. **Proposer registration's network half still runs in NO workflow.** The
   reachability boundary is covered offline; the POST and read-back are covered
   over recorded responses. No CI job calls the transaction service, on any
   chain. Unchanged through rc.3 → rc.7.
4. **On the `have_safe` route, quick setup is still offered and still refused by
   it.** The dead end is closed — the screen ends with `makinax discover-module
   --safe <addr> --chain <name>`, which is the command you need — but the offer
   still renders above it. Read the `next action:` line.
5. **`onboard` still does not ask which route you are on.** The *front door* now
   does, but typing `makinax onboard` directly on a blank slate still asks for a
   Safe address. Start with `makinax init`.
6. **Test keys are unfunded as of 2026-08-21.** A fresh run starts unfunded and
   `quick-setup` cannot deploy until the operator is funded. A `funded` stage
   reading *"not ready"* is the new round starting, not a regression.

## 0.7.0-rc.6 — the addresses the tx-service rejected, and the Safe that was left mid-handover

### Proposer registration could not succeed on ANY chain. rc.6 is the first build where it can.

**If you are on rc.5 or earlier, this step has never worked for anyone.** It is
**not flaky, and retrying rc.5 cannot work** — the request was malformed every
time, on every chain.

An alloy `Address` prints **checksummed** (EIP-55) through `Display` and
serializes **lowercase** through serde. The Safe transaction service requires
EIP-55 and answers `"Address … is not checksumed"`.

That divergence is why it reached a live run intact:

| path | formatter | result |
|---|---|---|
| reads — the indexing check, the delegate list — built with `format!` | `Display` | checksummed, **worked** |
| writes — the POST bodies, built with `.json(body)` | `Serialize` | lowercase, **rejected** |

The reads succeed, so the run passes the indexing check, **spends an owner
signature**, and only then fails. And logging is `Display` too, so **every
address in every log line looked correct.** The wire form is the one thing a log
cannot show you — do not expect a transcript of a failed rc.5 run to reveal it.

### What rc.5 could leave behind, and how to recover

`ProposerSet` sits **before** `OwnershipTransferred` in the quick-setup sequence,
and it returned a hard error with no skip. A run that hit this stopped with:

- a Safe **owned solely by the local operator key**, not by the intended signers;
- the module **deployed but not enabled**;
- ownership transfer **never attempted**.

**Recovery is to resume, not to rebuild.** Every stage re-derives from chain and
disk, so rc.6 picks up at `proposer_set` against the Safe and module already
deployed. **Nothing needs redeploying and no receipt needs forging.** If you were
told to leave that Safe unfunded, that instruction stands until ownership has
moved.

### Two structs, in series — why both had to ship together

| struct | fields |
|---|---|
| `proposer.rs::DelegateRegistration` | `safe`, `delegate`, `delegator` |
| `propose.rs::Proposal` | `to`, `gasToken`, `refundReceiver`, `sender` |

Seven address fields, now going through **one shared `onboard::wire`
serializer**. **Fixing only the first would have cleared `proposer_set` and then
failed at the very next tx-service call** — same error, same cause, one step
later, and a second failed run on a real Safe. They are on one journey, so they
ship in one release.

An absent `gasToken`/`refundReceiver` still serializes as `null`, not as a
checksummed zero address. Those are different requests, and the distinction is
pinned by a test.

### ⚠ These tests model what the service accepts. They do not prove it.

**No live tx-service call is exercised anywhere in CI**, on any chain. The fix is
covered by wire-format tests, each shown capable of failing — but **by two
different means, because the stronger one was only available for one of them**:

- the **delegate** test was written before the fix and **observed failing on
  rc.5's own code**;
- the **`Proposal`** test was written after its fix and could not have that
  evidence, so it was **proved by mutation** — serializer removed from `to`,
  same failure reproduced, then restored byte-identical under a sha256 compare.

Both run on **letter-bearing fixtures**, chosen because an all-numeric address
checksums to itself and would have made every assertion vacuous while still
looking like a regression test; each test also asserts that its own fixtures can
still tell the two forms apart. An independent from-scratch EIP-55
implementation, sharing no code with the one under test, agrees on all five.

That is a strong offline case and it is **still not evidence that the service
accepts these requests.** The first real evidence is a resumed run. That is
exactly how this defect was found, so read *"fixed and tested"* here as *"the
error we measured cannot recur in this form"*, and nothing wider.

### READ THIS BEFORE A LIVE RUN

**rc.6 fixes one thing. Everything below is unchanged and still true.**

1. **The front door still asks a brand-new user for a Safe address.** On a blank
   slate the Kit comes up in diagnostic mode whose remedy names `makinax
   onboard` — which opens by asking for a Safe and offers no way to say *"I do
   not have one"* — and **the browser console is not mentioned at all**, though
   it already ships the whole *"Which situation am I in?"* decision tree. **A
   user installing rc.6 fresh still meets the wrong first question.** The fix is
   written and is not in this release. Until it lands: **start with `makinax
   init`**, and if you want the console, `makinax init` → `makinax owner-serve` →
   open the link it prints.
2. **Proposer registration's network half still runs in NO workflow.** rc.6
   changes the addresses that step sends; it does not change whether CI ever
   calls the service. The reachability boundary is covered offline by
   `tests/e2e_quick_setup_proposer.rs`, which never reaches the network and runs
   in no CI job. Unchanged through rc.3, rc.4, rc.5 and rc.6.
3. **On the `have_safe` route, quick setup is still offered and still refused by
   it.** `deploys_a_new_safe_line` fires on **any** configured Safe while the
   rc.5 suppression requires **both** a Safe and a module. The dead end is
   closed — the screen ends with `makinax discover-module --safe <addr> --chain
   <name>`, which is the command you need — but the offer still renders above it.
   Read the `next action:` line.
4. **The completion line that prints the cross-chain address promise** is one
   call site needing a provider *and* a `BatchProposed` verdict. Not exercisable
   outside a live run.
5. **`onboard` still does not ask which route you are on.** On a blank slate it
   asks for a Safe address with no way to say you do not have one. Start with
   `makinax init` instead.
6. **Test keys are unfunded as of 2026-08-21.** A fresh run starts from unfunded
   keys and `quick-setup` cannot deploy until the operator is funded. A `funded`
   stage reading *"not ready"* is the new round starting, not a regression.

## 0.7.0-rc.5 — a complete chain is told it is complete, and a refused mandate stops reading as a missing one

### Quick setup is not offered on a chain where it cannot run

**If a chain has a verified Safe *and* a module**, the stage list no longer
suggests quick setup on it. It says so instead:

    quick setup on base: not needed — `base` already has a Safe and module
    configured: [safes.my-safe] = 0xe599…. Quick setup deploys a NEW Safe, so
    it is not a step on this chain.

The offer was an instruction nobody could follow: quick setup deploys a **new**
Safe and refuses on that very chain once it starts. Stated as a **fact, not a
warning** — a second Safe on one chain is an intended use, so an "are you sure?"
here would smuggle back a refusal that was declined.

**The offer is skipped; the evidence is not.** A chain where quick setup
actually ran still prints what it reached (`· an earlier quick-setup run on this
chain reached collect_inputs`). The first attempt at this fix dropped the
chain's whole entry, and that **hid a receipt the user had just written** with
`record_quick_setup_inputs` — a worse screen than the defect. If you are
reading a machine's status JSON, note the shape this settled on: the per-chain
`quick_setup` picture is **still built and still carried in full**, and gains a
`not_needed` field; only the rendered suggestion is gone. **An offer is not
evidence** — do not read the absence of an offer as the absence of state.

### A refused mandate is no longer reported as a missing one

**This changes an instruction you may have acted on.** `onboard` used to print
**byte-identically** for three different worlds: no mandate file at all, a
hybrid document the loader refuses, and unparseable garbage. All three read:

    "state": "pending"
    "next_action": "the Safe OWNER signs the mandate on the owner page"

That sentence is true for a blank slate and is the **wrong instruction** for the
other two. It reads as *"you have not written one yet"*, so its reader drafts a
replacement and **leaves the broken file exactly where it is** — beside the new
one, still refused. The refusal had always been correct; its reason went to
`tracing::warn!`, which no user has ever seen.

Now a document that exists and does not load reports as **Blocked**, carrying
the loader's own words as `blocking_reason` and the file to edit, and the
instruction is **replaced** rather than annotated: *fix the mandate document, do
not write a new one.* Both the per-chain and the `[global]`/G1 path are closed,
and the G1 one is the likelier — a tester mid-migration writes `global.toml`.

`mandate_active` deliberately **stays `Known(false)`**: no mandate governs, and
that is true. The refusal is a different fact and gets its own field rather than
being smuggled through as an `unknown`.

### CORRECTION to rc.4's entry: rc.3's fourth caveat was NOT fixed in rc.4

**rc.4's entry claims *"rc.3's fourth caveat is FIXED"*. That claim was wrong,
and it is fixed only now, in rc.5.** Read this before you trust that heading.

rc.3's caveat 4 was specific: *on a Safe that is configured **and** has a
module*, `onboard` still suggests quick setup. What rc.4 actually fixed was the
neighbouring rendering defect — the `next action:` line and the `[>]` rail being
dropped on an unverifiable stage — and the `names` widening. **Neither touched
the offer.** The suppression above is the first code to condition on Safe + module
at all; rc.4's binary contains none of it. It was measured still-offering on the
shipped rc.4 artifact.

Nothing else in rc.4's entry went stale. Its caveat 1 is **sharpened** rather
than corrected below.

### READ THIS BEFORE A LIVE RUN

**Nothing here is closed by rc.5.** Item 1 is a deliberate exclusion from the
change above; the rest are unchanged from rc.4.

1. **⚠ On the `have_safe` route, quick setup is still offered and still refused
   by it.** The asymmetry is deliberate: `deploys_a_new_safe_line` fires on
   **any** configured Safe, module irrelevant, while the suppression above
   requires **both** a Safe and a module. So a Safe with **no module** — which
   is exactly the `have_safe` route — still gets an offer it cannot follow.
   Pinned by
   `a_safe_with_no_module_is_still_offered_and_that_is_finding_a_not_this_item`,
   which exists so no one reads rc.5 as having closed the offer on that route.

   **Scoped precisely, because an earlier framing of this caveat — including
   the one first published in this entry — was too loose.** Finding A's *dead
   end* is **closed**, and was closed in rc.4: on this route the screen ends
   with `next action: makinax discover-module --safe <addr> --chain <name>`,
   which is the command you need. Verified differentially on the two shipped
   artifacts — the `have_safe` screens are **byte-identical** between rc.4 and
   rc.5. What remains is only that the quick-setup block still **renders above**
   that correct next action. Read the `next action:` line; the offer above it is
   not a step on this route.

   **Note on expressing this state:** "no module" is `module =
   0x0000000000000000000000000000000000000000`, **not an omitted key**. A config
   with the `module` key absent does not start at all (*"missing configuration
   field safes.my-safe.module"*), so a probe built that way measures the refusal
   to start, not the offer — and returns the same answer on both releases, which
   is how a wrong measurement passes for a control.
2. **Proposer registration has still never run against the network, on any
   chain — a real run is its first exercise anywhere.** Unchanged through rc.3,
   rc.4 and rc.5. Sharpening rc.4's *"no coverage anywhere"*: the **reachability
   boundary** (was the operator key asked at all) *is* covered offline by
   `tests/e2e_quick_setup_proposer.rs`, and the POST and read-back are covered
   by classification tests over **recorded** responses. But that file never
   reaches the network — a Safe on an anvil fork is never indexed by the
   tx-service (measured: 404) — **and it runs in no CI workflow.** So the
   network half of `PROPOSER_SET` has no live exercise behind it.
3. **The completion line that prints the cross-chain address promise** is one
   call site needing a provider *and* a `BatchProposed` verdict. **Not
   exercisable outside a live run.** Everything it emits is unit-tested; the
   call itself is not.
4. **`onboard` still does not ask which route you are on.** On a blank slate it
   asks for a Safe address with no way to say you do not have one. **Deferred
   deliberately** — it changes an interactive prompt, a different risk class
   from the render fixes. **Start with `makinax init` instead:** it branches on
   *"no Safe yet?"* versus *"already have a Safe?"* and routes you correctly.
5. **Test keys are unfunded as of 2026-08-21.** The development keystores were
   swept, so a fresh run **starts from unfunded keys and `quick-setup` cannot
   deploy until the operator is funded.** A `funded` stage reading *"not
   ready"* is the new round starting, **not a regression** — fund the operator
   and continue.

## 0.7.0-rc.4 — the screen no longer hides the one command that unsticks you

### `onboard` shows the next action even when it could not verify the stage

**If you have a Safe on a chain and no module**, this release is the difference
between a screen with **one** command on it — `makinax quick-setup`, whose own
first line tells you not to run it — and a screen that says
`makinax discover-module --safe <addr> --chain <name>`, which is the command you
actually need.

**The command was never missing.** It was computed, put on the wire, and
**dropped by the renderer precisely because the Kit could not verify the thing
the command exists to fix.** The worse your state, the less help you got.

The mechanism: three code paths answered "which stage is next". `next:` used
`current` — the first stage that is not done — and was right. The `next action:`
line and the `[>] DO THIS NEXT` rail both keyed on a stage being *active*, and a
stage is only promoted to active if it was *pending*; one whose evidence could
not be **read** stays `unknown` forever. So on a broken chain the legend promised
`[>] DO THIS NEXT` and **`[>]` appeared zero times on the screen.** All three now
derive from `current`.

### Adding a chain points at the chain you are adding

With one chain complete and another being added, the per-chain picture named
only the completed one — the chain being **added** appeared in no action
anywhere, so the only suggestion pointed at finished work.

**This was the same defect as one fixed in rc.3, four lines away, in a sibling
reader that was not widened with it.** `targets` was corrected to show every
configured `[safes.*]`; `names` — which decides the per-chain picture — still
resolved to the default context's single chain. One defect, two readers, one
fixed. **The lesson is not "check `names`": when you fix a defect in one reader
of a shared fact, enumerate the other readers before you close it.**

### rc.3's fourth caveat is NOT fixed here — RETRACTED, see 0.7.0-rc.5

**⚠ This entry originally claimed rc.3's fourth caveat was fixed in rc.4. That
claim was false, and it is retracted here rather than only in the later entry
that found it.** Its original wording is kept below so you can tell a corrected
entry from a silently rewritten one.

> ### rc.3's fourth caveat is FIXED
>
> rc.3's `READ THIS BEFORE A LIVE RUN` listed, as reproduced and currently true,
> that `onboard` suggested quick setup for a chain that already has a Safe.
> **That is the defect above and it is fixed.** If you are reading rc.3's entry
> below, read this line first.

**What was actually true of rc.4.** rc.3's caveat 4 was specific: on a Safe that
is configured **and** has a module, `onboard` still suggests quick setup. rc.4
fixed a **different, adjacent** defect — the `next action:` line and the `[>]`
rail being dropped on a stage it could not verify (the section above). Neither
touched the offer. Measured on the shipped rc.4 artifact, the offer was still
there: `not_needed` — the field the suppression renders from — does not occur in
rc.4's `src/cli.rs` at all.

**It is fixed in 0.7.0-rc.5**, and differentially verified on the two shipped
artifacts: on a chain with a Safe *and* a module, rc.4 renders one offer and no
`not needed` line; rc.5 renders none and one, in both orderings of the two legs.

**If you are running rc.4, read rc.3's caveat 4 as still current.**

### READ THIS BEFORE A LIVE RUN

**Nothing below is a new caveat. Items 1–2 are unchanged from rc.3 and rc.4 does
not touch them; item 3 is a thing this release deliberately does NOT fix.**

1. **Proposer registration is still exercised by nothing.** No coverage
   anywhere, and it cannot be fork-tested — the transaction service never
   indexes a fork Safe. **A real run remains its first exercise, on any chain.**
   rc.4 changes nothing about this.
2. **The completion line that prints the cross-chain address promise** is one
   call site needing a provider *and* a `BatchProposed` verdict. **Not
   exercisable outside a live run.** Everything it emits is unit-tested; the
   call itself is not.
3. **`onboard` still does not ask which route you are on.** On a blank slate it
   asks for a Safe address with no way to say you do not have one. **Deferred
   deliberately** — it changes an interactive prompt, which is a different risk
   class from the render fixes above. **Start with `makinax init` instead:** it
   already branches on *"no Safe yet?"* versus *"already have a Safe?"* and
   routes you correctly.

## 0.7.0-rc.3 — a half-migrated mandate is refused, and onboarding tells you what already exists

### A mandate that declares `[global]` is REFUSED, not read with the caps it retired

**This changes what a document already on your disk does.** A hybrid mandate —
per-chain tables *plus* `[global.caps]`, without `schema = "g1"` — used to parse
as per-chain, **silently discard the global caps**, and then GOVERN in every
operating mode, while the owner page rendered it as G1. The owner saw caps the
engine was not enforcing. Measured on a real document: a **10,000×** loosening of
`per_tx`.

It is now refused. If a mandate of that shape is on disk, **the Kit will not
load it** — convert it deliberately rather than discovering which half was in
force.

The fix also closed a hole it would otherwise have opened: a refusal surfacing as
`None` at the registry would have disabled the **stale-activation guard**
entirely, so a rejected document could have been replayed past it.

### The G1 remedy named half the conversion, and the half it named is not enough

The remedy string shipped in this release line told you to add `schema = "g1"`.
**Doing only that produces a document that parses as per-chain and GOVERNS, while
the owner page cannot render it at all** — the engine acts on a document the
console 422s on. Nothing is loosened; the caps in force are the ones you wrote.
It is a legibility failure, and a tester following our own remedy lands in it.

The remedy now names **all four** `[global.*]` tables, the `machine` → `safes`
header change, the schema tag, and states that the tag alone is insufficient and
why.

### Onboarding presents what EXISTS instead of one pinned next action

`get_onboarding_status` and `makinax onboard` now report **every** configured
`[safes.*]` target — chain, Safe, module, the route you declared, and any
disagreement between them — rather than a single next action derived from the
default context's one chain. A Safe configured on two chains was previously
reported on one of them and the other was never mentioned.

**Your declared route is now recorded per onboarding target** (chain before a Safe
exists, `[safes.<name>]` after) and is **never overwritten by observation**. The
declaration is what you said; the status is what the chain says; they are allowed
to disagree and both are shown.

### Quick setup says what it will do, at the point of action

Two new lines, on both the CLI and the tool:
- The target chain **already has a Safe** → it names that Safe and states that
  quick setup deploys a **new** one owned by your operator.
- The target chain has none but **another chain does** (add-a-chain) → it states
  that the address will **not** be reproduced, because addresses reproduce across
  chains only for a Safe quick setup itself deployed.

Neither refuses. A second Safe — segregated portfolios across or within a chain —
is a supported choice; you are told what you get.

### The module factory is measured on Ethereum, so quick setup can complete there

Chain 1 carries the same factory as Base, measured: byte-identical code,
`freeDeployment()` true, and `createModuleFree` simulating to a module address.
**Quick setup on mainnet now proceeds where it previously dead-ended at the module
step.** CI re-measures both chains every run.

### `keystore-create` hands off to your agent instead of instructing you

It no longer tells you to call `addOperator` / `addGuardian` from the Safe. The
onboarding owner batch already contains them, on every route. The address and the
gas requirement still reach you; the registration is the agent's job. A
**measured** unregistered operator still produces that remediation, because that
one is a diagnosis rather than an assumption.

### Smaller

- `configure_safe --chains base` refused by naming a type you cannot see; it now
  shows the shape it wants.
- `quick-setup` was dispatched while `--help` denied it existed.
- On a blank slate, `quick-setup` printed two remedies and the wrong one first.
- The `init` → `keystore-create` path never mentioned the **guardian** key.

### READ THIS BEFORE A LIVE RUN

Items 1-3 are **not covered by any test** and a live run is their first
exercise. Item 4 is different: it is **reproduced and currently true** — a
known behaviour, not an unverified one. Both are here rather than implied to
be verified.

1. **Proposer registration has no coverage anywhere** and cannot be fork-tested —
   the transaction service never indexes a fork Safe. **A real run is its first
   exercise, on any chain.**
2. **The completion line that prints the cross-chain address promise** is one
   call site needing a provider *and* a `BatchProposed` verdict, which requires
   the transaction service. **Not exercisable outside a live run.** Everything it
   emits is unit-tested; the call itself is not.
3. **The G1 refusal closes the measured shape, not the class.** The tag-only
   shape above is now named in the remedy rather than merely uncovered, but the
   guarantee is about documents of the shapes we have measured.
4. **`onboard` still suggests quick setup for a chain that already has a Safe.**
   On a Safe that is configured *and* has a module, the stage list prints
   *"quick setup on base … you: record the signers and threshold, then run
   `makinax quick-setup --chain base`"* — four lines below a `configured
   targets` block that says that Safe exists. **Following it does not produce a
   surprise:** the point of action states *"This deploys a NEW Safe owned by
   your operator; `base` already has one configured"* before anything happens,
   and nothing is deployed without that sentence. But the suggestion itself is
   not yet route-aware, so **read the `configured targets` block above it and
   decide from that**, not from the suggested command.

## 0.7.0-rc.2 — quick setup registers the proposer, and no longer stops before the handover

**If you read the 0.7.0-rc.1 entry below, correct one thing first.** It said
`PROPOSER_SET` "executes against the live Safe transaction service for the
first time on a real run". In rc.1 that step only ASKED the service whether
the Safe was indexed and then stopped, on every branch — so a real rc.1 run
halted at `proposer_set`, which is BEFORE the ownership handover, and ended
with the Safe controlled by the operator key alone. The signers named on the
command line did not own it. Nothing was stranded, but a run was not finished
setup.

- **`proposer_set` is now performed.** The operator signs the tx-service's
  delegate-registration EIP-712 message and registers ITSELF as the Safe's
  proposer, while it is still sole owner. This is an off-chain signature: no
  transaction, no broadcast, no funds move. The owner key class was ratified
  by the owner on 2026-08-18 as a dated amendment to the "operator key never
  raw-signs" rule, scoped to exactly two messages (delegate registration, and
  SafeTx hashes for proposals).
- **The key is not touched unless the chain says it may be.** Before signing,
  the Safe's owners are read live and the operator must be one of them —
  refused, with nothing signed, otherwise. Registration is also never
  attempted against a Safe the service has not indexed: that is a WAIT, and
  re-running resumes.
- **A run therefore continues past `proposer_set` to the ownership handover.**
  Where a run ends now depends on the mandate step, not on an unimplemented
  one. Read `reached` and `stopped` from the run's own output rather than
  assuming either end state.
- **The receipt for the step waits for the delegate LIST, not for the POST's
  2xx.** If the service accepts the registration and does not yet list it, the
  run reports a wait and writes nothing; re-running re-registers, which is
  harmless.
- Two verdict sentences stopped describing an off-chain step as if it were a
  contract: a `proposer_set` disagreement no longer says an address "already
  holds code" or that "nothing is deployed at that address".

### G1 cadence is fleet-wide, required, and it closes a live fail-open

**Re-read your policy assumptions; this changes what a G1 document MEANS.**

- **A G1 mandate with no `[global.cadence]` table no longer parses.** The field
  is required, not optional. An existing document without it is refused by
  name at load — it does not silently run uncapped, which is the whole point.
- **The hole it closes was live and on the RECOMMENDED path.** Cadence used to
  be built entirely from the per-safe overlay (`unwrap_or(u32::MAX)`), and the
  five-question profile answers every overlay slot `"none"` — so **every
  document produced by the recommended route ran with no action-count limit at
  all.** If you have a G1 mandate derived from the profile, it had no rate rail.
- **Scope of that, stated exactly: unbounded action COUNT, never unbounded
  spending.** `per_tx` and `daily_deployment` still bounded value the whole
  time, and the review thresholds still paused above-threshold actions. What
  was missing is the rate rail — churn, gas burn, MEV surface. Do not read this
  as "spending was uncapped"; it was not.
- **An absent per-safe overlay now INHERITS the fleet cap instead of removing
  it.** An overlay may only TIGHTEN (`min`), the same direction as every other
  overlay field.
- **Under G1 the count sums ACROSS SAFES.** A global `max_actions_per_hour = 4`
  counted per machine would permit 4×N across N safes — the cap would say one
  thing and enforce another, and the gap would widen with the fleet. Per-chain
  documents keep the per-machine count, because that is what they mean.
- The interview asks both counts fleet-wide and neither accepts "none". Profile
  tiers carry them: **2/hour, 10/day** conservative · **4/20** balanced ·
  **8/40** active — rate scales with the tier for the same reason value caps do.

## 0.7.0-rc.1 — quick setup: the Kit can deploy the Safe

The headline: a user with NO Safe can now run one command and have one.

- **`makinax quick-setup --chain <c> --signers <a,b> --threshold <n>`** — the
  operator deploys a Safe it holds alone, deploys the module THROUGH that Safe
  (so module identity is keyed to the Safe, not to a hot key), then hands
  ownership to the named signers in ONE atomic multisend and removes itself.
  Re-running the same command is how it resumes; the receipts and the chain
  are the whole memory. **It needs no Safe transaction-service API key** —
  measured: neither delegate registration nor proposal requires one.
- **It stops rather than guesses.** Every step is predict-then-check, the
  receipt is written only AFTER the chain confirms, and an unreadable chain is
  `Unknown` (wait), never `NotDone` (deploy again). A step whose record and
  chain disagree halts for a human.
- **Agents: the onboarding skill now ASKS FIRST** whether the user has a Safe.
  Route A is quick setup; Route B is the existing discovery path. Advising the
  old route to a user with no Safe sends them to app.safe.global to build by
  hand something the Kit will build for them.
- **`configure_safe` and `quick-setup` now load a config with no `[safes.*]`
  entry** — that is the state both exist for, and it used to be the one state
  they refused to run in.
- The mandate is signed by one of the NEW owners, never the operator: mandate
  verification reads `getOwners()` live, and after the handover the operator
  is not an owner. Reusing an operator signature there is refused.
- `PROPOSER_SET` and `BATCH_PROPOSED` execute against the live Safe
  transaction service for the FIRST TIME on a real run — they cannot be
  exercised on a fork, because the service never indexes a fork-only Safe. If
  either fails: the machine waits or halts with the operator still sole owner,
  nothing stranded, and re-running resumes.

## post-0.6.4 (owner console track)

### Console persona pass (Base fork) — four fixes

- **`refresh_state` rebuilds the mandate registry when the fleet changes**
  (a `[safes.*]` block added, renamed or removed — `configure_safe`, or a
  hand edit + refresh). Measured: after the starter's placeholder was
  replaced by the real Safe, a G1 proposal still governed `my-safe`. The
  registry is disk-backed, so the rebuild is a re-read; the version floor
  is reconciled as at boot.
- **`get_onboarding_status` treats `makinax init`'s zero-address placeholder
  as the blank slate** (`safe: null`, `safe_note` naming the block and both
  ways out) instead of diagnosing module 0x0…0.
- **`configure_safe` SETS the module on a block already configured with the
  placeholder module** (identify → targeted `module =` line edit, backup,
  reload) instead of refusing with no way to fix it; a block with a real
  module is still refused, naming it.
- **`generate_onboarding_batch` refuses a placeholder module before
  building** — it would build `enableModule(0x0…0)`, which the fork
  rehearsal rejects with the Safe's bare "GS101" and no cause named; the
  refusal names the fix (`configure_safe … module` / discover-module).
- Console: the run panel offers "record this Safe in the config" as soon as
  the Safe exists, not only when the run is complete.

### `run_quick_setup` and `propose_onboarding_batch` — Option 1's run/resume and the batch, by name; the batch download is the server's own bytes

- **`run_quick_setup {chain, rpc?}`** (write build): the SAME function
  `makinax quick-setup` runs, from the INPUTS OF RECORD (refused if none:
  "record the signers and threshold first"; the runner's own mismatch
  refusal, verbatim, if a request ever disagreed). Wallet = the Kit's
  operator (refused if none: create the keystore and restart). Holds the
  Kit's send lock for the whole run — an `execute_action` cannot interleave
  on the same operator key. THE CALL BLOCKS FOR MINUTES (deploy
  confirmations); a client that times out has NOT cancelled the run — it
  continues server-side, and the next call RESUMES from the receipts. Async
  run + poll is a follow-up. Returns the run's own `lines` AS-IS, `reached`,
  `stopped`, `safe`, `module`, and `next` (`configure_safe {…}` once
  complete).
- **`propose_onboarding_batch {safe?}`** (write build): builds the batch
  `generate_onboarding_batch` builds (the same tool), folds it into ONE
  Safe transaction (single call as-is, operation 0; several through
  MultiSendCallOnly as a delegatecall — the measured pair), reads the Safe's
  nonce from the chain, hashes as the tx-service does, signs the hash with
  the operator, POSTs. Preconditions named on refusal, cheapest first: the
  operator signer exists (checked before any network); the tx-service has
  indexed the Safe (else a WAIT, verbatim); the operator is a REGISTERED
  DELEGATE (else refused — the service accepts proposals from owners or
  registered delegates only; download the batch JSON and import it in the
  Safe app instead; delegate registration is an owner-signed act this build
  does not perform). The service's outcome is returned verbatim.
- **Console**: Quick Setup — run (start/resume, lines as-is, "record this
  Safe in the config" through configure_safe once complete); Onboarding
  batch (generate, DOWNLOAD `tx_builder_json` = the server's raw text cut
  out of the response byte-for-byte — never re-serialized in the browser —
  the consent section rendered when carried, Propose to the Safe app).
  Console rows for all three; parity 18×2 with the offline legs stated in
  the fixture.

### The console's Mandate panel — edit before sign, over `propose_global_mandate`; the console never activates

- The interview (`propose_global_mandate {}`) is rendered as a form: every
  field with the tool's own question, accepted-answer format and rationale,
  VERBATIM, pre-filled with the active document's value (a REVISION) or
  empty (ADOPTION); or the five-question profile. Submit calls the SAME
  tool with `{answers}` / `{profile}`; what comes back is a PROPOSAL and the
  tool's response verbatim (refusals included: missing fields, deposit
  coherence, scope-vs-installed contradiction). The panel then points at
  the Ceremonies tab — the ONE consent surface, unchanged: SignCeremony,
  `/api/proposals`, the rows, the activation and rollback domains,
  loosening rules. No activate/approve/deactivate in the console; no
  per-chain (legacy) form; no client-side validation beyond non-empty.
- Proven byte-identical: the proposal a console submit records is the same
  `mandate_toml` and `message_to_sign` the MCP wire records for the same
  input (ids/timestamps aside), and 20 runs through one surface yield the
  same bytes.

### `create_operator_keystore` — the headless custody flow is one function, reachable from the console

- **`keystore_wizard::provision`** is now THE keystore flow: generate the
  passphrase (or take one the CLI already holds), create the 0600 keystore
  (refusing to overwrite a live key — the same words as before), persist
  the passphrase 0600 beside it, wire `[signer]` for the Kit's signer role
  ONLY (guardian/curator never touch the Kit config), return paths +
  address + report — never the passphrase. `makinax keystore-create`
  collapses onto it; its on-disk result is byte-for-byte what it was.
- **New tool `create_operator_keystore {role?}`** (write build): runs that
  flow under THIS Kit's state dir (`<state_dir>/keystore/<role>.json` +
  `.pass`) and config file, writes a `keystore_created` audit line (role,
  path, PUBLIC address — never the passphrase), reloads (the report names
  `[signer]` as restart-only) and says RESTART, then addOperator(address)
  and fund gas on every chain. The response carries the address and paths
  and a `passphrase_note`; the passphrase is not in it and must never be
  asked for or pasted anywhere. Refuses an unknown role and an existing
  keystore, verbatim. Tested: the passphrase appears in the pass file and
  nowhere else — response, config, audit, and a TRACE-level tracing
  capture; both files 0600; the keystore decrypts under it.
- **Console: "Operator key"** — one button, no passphrase field, operator
  only (guardian/curator stay CLI/agent). What comes back is the tool's own
  words. Nothing in the console can download the keystore, reveal the
  passphrase, or accept a pasted key.
- The `keys_ready` onboarding stage now reads the keystore dir through the
  same seam the tool writes to (`Settings::state_dir`), so a fixture's write
  and read agree; production is unchanged.

### Two new local-write tools, and the console's forms over them — `configure_safe`, `record_quick_setup_inputs`

- **`configure_safe {safe, chains?, apply_config?}`** (Options 2/3): an
  EXISTING Safe into this Kit's config, non-interactively — the core
  `makinax onboard`'s interview runs between its questions. Probes each
  chain (an unreachable RPC reads "could not check", never "no contract";
  code that does not answer `getThreshold()` is not a Safe), enumerates the
  Safe's ENABLED modules and adopts the ONE that answers the makinaX
  interface (a supplied `module` is verified the same way — reachable and
  wrong ⇒ NOT written; unreachable ⇒ written UNVERIFIED and said so), then
  writes `[safes.<chain>-safe]` blocks: appended to the existing config
  after a timestamped backup, or REPLACING `makinax init`'s zero-address
  placeholder block in place, or the starter template with the real values
  when no file exists — and hot-reloads. Refuses a lower-cased address, a
  chain with no endpoint anywhere (`rpc` required), a safe already
  configured on that chain (names the block). Every probe/identification
  sentence is returned verbatim; `apply_config=false` reports and writes
  nothing. Writes NO chain state and no secrets.
- **`record_quick_setup_inputs {chain, signers, threshold}`** (Option 1):
  the answers nobody can derive, written as the `collect_inputs` receipt
  the runner reads (`Receipt.inputs`); validates the chain, checksum case,
  duplicates, `1..=count`; names the exact `makinax quick-setup --chain …
  --signers … --threshold …` as next. Re-recording replaces the answer for
  that chain. Nothing runs and nothing touches a chain.
- **The quick-setup line names WHO acts and WHICH command**, like every
  other stage: `quick_setup.<chain>.next` gains `actor` (`you` | `nobody`),
  `command` (the exact `makinax quick-setup …`, signers/threshold from the
  recorded inputs, placeholders otherwise — never a made-up address) and
  `next_action` (one actionable sentence). The driver's `why` is untouched;
  a wait the owner can end (no operator / no provider) is theirs with no
  invented command; a wait on the chain or a third party is nobody's, and
  re-running is how to check; a halt is the owner's, in the driver's words,
  with no command — said so. `makinax onboard` prints the sentence.
- **`list_owner_targets` / `remove_owner_target` refuse an unconfigured
  safe name** (a typo must not read as an empty store); `list_owner_targets`
  carries `section` (the consent title, verbatim) for renderers.
- **A config edit writes back to the file the Kit was loaded from**
  (`Settings.config_path`, recorded at load) — `configure_safe`,
  `complete_migration` and `refresh_state`'s reload all resolve through it.
  Production is unchanged (the default path is the loaded path); a Service
  built from another file — every test fixture — can no longer edit, or
  reload from, the developer's real config.
- **Console**: Your Safe (Options 2/3, check-only or write+reload), Quick
  Setup inputs (Option 1), Packages (catalog / manifest / install — the
  audit gate's refusals verbatim, `accept_issues` only when ticked), and
  Transfer targets (flag OFF ⇒ the form is hidden and the tool's note is
  shown). Thirteen console actions, each the tool it names; parity tested
  against the MCP wire, both legs.

### Owner-added transfer targets — a third root source, feature-flagged OFF, governed as increases with a per-recipient cap that fails closed

Behind `[owner_targets] enabled = true` (default **false**: the console hides
the field, `add_owner_target` refuses naming the flag, compose does not read
the store; `list_owner_targets` still answers and says the flag state):

- **Three local-state tools**: `list_owner_targets {safe?}`,
  `add_owner_target {safe?, label, recipient, kind, token?, added_via?}`,
  `remove_owner_target {safe?, label}`. The recipient is the FULL 0x + 40
  hex in **checksum case exactly** — no ENS, no truncation, no lower-case;
  a recipient equal to the Safe or the module is refused; `kind: "native"`
  is refused in this build (the native templates need a wrapped-native and
  an unwrap-forwarder address the Kit has no measured source for — an
  ERC20 target names its `token`). Every add/remove writes an audit line
  (`owner_target_added` / `owner_target_removed`) with the address in full.
  Store: `<state_dir>/owner_targets.toml`.
- **compose_root gains a third source** beside packages and the existing
  root: each target becomes ONE fixed-recipient egress leaf under
  `source: owner:<label>`, position id a keccak-derived U256 decimal (the
  transpiler carries no caliber id — measured), verb locked to the Kit's
  closed egress set (`transfer_to_address`, `unwrap_and_transfer_native`,
  `unwrap_and_transfer_native_fixed`). A composition that would DROP a
  recorded target is refused ("BLOCKED: owner target … would be DROPPED";
  remove it first if that is intended); a position-id collision with a
  package leaf is refused, never merged over. The root provenance snapshot
  records the composed targets. Nothing is live until the OWNER signs that
  root.
- **Policy classifies an owner leaf from the Kit's own record**, never a
  manifest: `increase` by construction (caps, per-target, daily, review,
  pause); a leaf whose verb is outside the egress set is refused
  `direction.owner_leaf_not_egress` — never neutral.
- **New mandate caps** `caps.per_target` / `caps.per_target_daily` (per-chain
  and G1; keys MUST be recipient addresses; asked in the long interview,
  "none" under a profile). After `caps.per_tx`, an owner leaf whose
  recipient has NO `per_target` entry is **DENIED `caps.per_target.unset`** —
  fail closed: the per-tx cap alone is not a bound on money leaving the
  Safe to a named recipient. With an entry it is bound by it
  (`caps.per_target`), and by `caps.per_target_daily` when set — netted
  against the recipient's OWN rolling-24h window, which is the same
  `policy_spend` ledger filtered by a new `recipient` column (release rows
  mirror their charge's recipient); an unread window fails closed
  (`caps.per_target_daily.unevaluable`). Package harvests are untouched.
- **The batch review carries a consent section** — `review` on
  `compose_root` and `generate_onboarding_batch` outputs, `null` when the
  root has no owner leaves: `section: "MONEY LEAVING THE SAFE — targets you
  added"`, one row per leaf with the recipient address IN FULL, `owner:<label>`,
  what moves, and the governing cap beside it or "NO CAP — execution refuses
  … until the mandate names this recipient". The mandate rows the owner page
  renders show `Per-target caps` the same way. The read-only build renders
  the section too and says its caps are not readable, rather than omitting it.

Design decisions stated here so no one re-derives them: no
`DirectionSource::OwnerLeaf` variant was added (the owner branch is a
separate function consulted before the manifest path); the bare-verb key
space (`transfer_to_address` shared by every owner leaf and any package
egress) is an OPEN item for the operator; compose's caliber/integrations
paths still resolve via the process-global state dir (hermetic follow-up).

### ⚠️ a HARVEST call is now classified by the manifest — an egress harvest is governed as an INCREASE

Until now every `kind: "harvest"` call was classified `neutral` before the
manifest was consulted: no pricing, no `caps.per_tx`, no per-token cap, no
`daily_deployment`, no `review.above_per_tx`. That was fine for a reward
claim and wrong for a makinaX **egress** (`transfer_to_address`,
`unwrap_and_transfer_native[_fixed]`), which is a HARVEST-typed leaf by
ruling — the module runs only the type check + merkle proof on it (no value
check, no accounting, no cooldown), so the mandate's caps and pause are the
ONLY brakes.

**What changed for you:**
- A harvest whose governing manifests declare `directions[verb] = "increase"`
  now runs the SAME increase arm a `manage_position` does: it can be denied
  on `caps.per_tx` / `caps.daily_deployment`, and above `review.above_per_tx`
  it PAUSES for the owner. Size an egress like a deployment.
- The lookup is MACHINE-level (every installed package on the safe's chain,
  content-only ops packages included), keyed by the action verb — a harvest
  governs no position.
- Three new refusals, all `Deny` before any other gate, message verbatim:
  `direction.undeclared_egress` — the verb is listed under the manifest's
  `egress` but no installed manifest declares its direction;
  `direction.conflicting_egress` — installed packages DISAGREE on an egress
  verb's direction (both packages and both directions named);
  `direction.egress_not_increase` — an egress verb is declared `neutral` or
  `decrease` (the only acceptable declaration for an egress is `increase`;
  anything else would run it ungated or on the exit arm). Nothing is
  inferred for an egress; the remedy is a manifest that declares `increase`.
- Unchanged: a harvest no manifest mentions (merkl-style claim) is still
  `neutral`; a non-egress verb the packages disagree on is discarded as
  before; `manage_position` classification is byte-identical.

Contract: `package-manifest-schema.md` — "ADOPTED 2026-08-17 — top-level
`egress`", Kit-side semantics 1–4.

### `register-api-key` now leaves an audit line; package/credential dirs follow the Kit's own state dir

- `makinax register-api-key` writes `credential_registered` /
  `credential_forgotten` to the audit log (`tool: register-api-key`,
  params: curator, key last4, validating endpoint — NEVER the value). Until
  now the credential path wrote no audit event, so "was a key registered on
  this machine before <time>?" could not be answered from disk; a test run
  overwrote a real registered key and nobody could tell. If you read the
  audit log, expect these two outcomes.
- The installed-package registry and the credential store now resolve under
  the Kit's OWN state dir (`Settings::state_dir`), not the process-global
  one. Production behaviour is identical (`[packages] dir` and the default
  `~/.makinax` are unchanged); what changed is that a Service built against
  another state dir — every test fixture — no longer reads or writes
  `~/.makinax/packages` and `~/.makinax/credentials`.

### `get_onboarding_status` answers a blank slate and carries `quick_setup` per chain (cc-177 C1)

Two additive changes to one tool; nothing you already read moved.

- **No `safe`, no default context → an ANSWER, not a refusal.** The body is
  `{ safe: null, safe_note: "<the former refusal, verbatim>", quick_setup: {…} }`.
  The note still tells you how to name a safe. Rationale: a blank slate is
  exactly the Option 1 Quick Setup situation, and that flow is keyed by CHAIN
  because the safe does not exist yet — a tool that refused until a safe
  existed could not describe the flow that creates one. `makinax onboard`
  renders the same answer ("no safe selected" + the per-chain lines).
- **New arg `chain`** (a `[rpc_urls]` name) selects ONE chain's picture; an
  unknown chain is refused naming the configured ones. Omitted, the picture
  covers the safe's chain when the safe is configured, else every chain.
- **New key `quick_setup`**: `{ "<chain>": { reached, stopped_because, steps[9] } }`,
  each step `{ state, irreversible, verdict: done|not_done|unknown|contradicted,
  detail?, receipt?, receipt_error? }`. Every string is the quick-setup
  machine's own (`step_verdict`, `reached`, `chain_says`, the receipt store's
  refusals) — the console, the CLI and this tool show the same words. The
  chain IS asked (`onboard::quick_setup::chain_says`) whenever an operator
  is configured — `operator` names which — and a chain that cannot be read
  yields `unknown` with the reader's own reason. With NO operator configured
  (no `[signer]` keystore), every step after input collection is `unknown`
  with a sentence saying exactly that: the Safe this run would deploy
  derives from the operator, so there is nothing to ask about. A receipt
  alone never advances a chain-touching step. The verdicts come from the
  quick-setup machine's own gatherer (`onboard::evidence::gather`, chain +
  tx-service) and each chain carries `next` — the driver's own answer
  (`onboard::driver::next_action`: `run` | `wait` | `halt` | `complete`, with
  its sentence verbatim). Read `next.kind`, not the step list, to know what
  the machine would do.
- **New READ tool `list_executions`** `{safe?, since?, limit?}`: the
  broadcast-execution ledger, newest first — `sim_receipt_id`,
  `mandate_verdict` (the policy evaluation recorded at execution time; `null`
  + `mandate_verdict_note` on legacy rows), `review` (joined by pending id
  when the action went through one: status, mode, reason, target), tx /
  status / gas / block / result. Fleet-wide unless `safe` is given — the
  default context is deliberately NOT applied here. It complements
  `list_operations` (attempts, including ones that never broadcast) and
  `get_confirmation` (one review by id); it does not replace either.
- **New READ tool `get_billing_status`** `{safe?}`: the curator's billing
  picture for a safe — `GET /v1/billing_status` on every curator whose
  feed-bearing package is installed, with the safe's `dlk_` key, passed
  through as the curator reports it (`billing`: mode, effective tier with
  paid vs granted rank, every layer with its state, dates, terms, index
  freshness). The Kit adds provenance only: `curator`, `endpoint`,
  `key_source` (`package_record` | `curator_store`), `key_scope` (in this
  build the credential store is per CURATOR, so a store key is NOT verified
  as this safe's — read `safe_binding`, which compares the curator's own
  `safe` with this one and states a mismatch verbatim), and `read`
  (`reported` | `refused` | `unanswered` | `no_key`, each with the cause).
  No feed-bearing package → an explicit note. Never a payment action; the
  key value never appears in the output.
- **The Owner Console** (the owner page's new tab) is a front-end over the
  SAME tool calls you make: `POST /api/console/<tool>` on the local server
  runs the tool method itself. If the console shows something you cannot
  read through the tool, that is a defect — report it, do not work around it.

## post-rc.29 fast-follow

### ⚠️ the profile is FIVE questions — silence never sets a debt value (cc-159)

`propose_global_mandate`'s `profile` now takes **`{intent, allow_debt, assets,
intended_deposit, risk}`**. It was four; `allow_debt` is new and it is **not
optional**.

**What changed for you:** a four-field profile is now REFUSED, naming the
missing question. Send `allow_debt` — `true` if the agent may borrow (Morpho
market debt, Aave borrow, any leveraged position), `false` if it may not.

**Why it is a refusal and not a default.** `intent` is a single enum and only
`borrow_leverage` implied debt, so "yield AND borrow" was unsayable — and
choosing `yield` wrote `allow_debt_positions = false` into the document the
owner was about to cryptographically sign. That happened twice, to two agents,
on two Safes. Inferring a money guardrail from the answer to a *different*
question is the defect; defaulting the other way would only swap a silent
restriction for a silent permission on the same path.

**Cost of getting it wrong is not a config edit:** adding debt later means
installing the package, re-composing the root, a NEW Safe-owner signature for
that root, and a new mandate version.

`accept_scope_contradiction` is no longer needed for an ordinary
yield-plus-borrow setup. If you reach for it during a normal onboarding, that
is a bug report.

### ⚠️ a second instance now PROMOTES itself when the holder exits — and the old note about it was wrong (cc-146)

One Kit per state directory holds the "acting" role; a second runs
observe-only. That decision used to be made **once, at startup**. So if the
acting process died, the survivor stayed blocked for the rest of its life,
naming a dead pid, with its portfolio poller and owner endpoint off — while
`reliability.heartbeats[mcp]` reported `ok` throughout. The trigger is
mundane: two host sessions open at once, which is exactly what happens when
someone restarts their host without closing the previous session.

* **The role is now re-decided on every `health_check` and on a timer.** If
  the recorded holder is gone, this process takes over and starts what it had
  disabled. **No restart is needed**, and the remedy text says so — the old one
  said "kill it and restart this one", and an operator who killed the holder
  and re-ran `health_check` saw nothing change.
* **`kit.lock` now records `{pid, start, version}` and is `0600`.** A bare pid
  cannot distinguish a live holder from a recycled pid, and this matters more
  than it sounds: `makinax execute_action` takes the lock and, until now, never
  released it — so every write left a lock naming a dead process. Once that pid
  was reused, the demotion became permanent instead of transient. Signing
  one-shots now release the lock when they finish. Locks written by older
  builds are still honoured.
* **Only a long-lived process can promote.** A one-shot `makinax <tool>` call
  never takes the acting role, however dead the holder looks — it would not be
  alive to run what that role promises.

**The observe-only note was wrong and is corrected.** It claimed to disable
"feed and portfolio pollers". Feed polling was never disabled for an observer —
market data is unaffected by this role. If you diagnosed a stale-market-data
finding and were pointed at your curator credential or feed serving by that
note, that was this error, not your feed.

### ⚠️ a null `feed_age_seconds` from the CLI never meant your feed was stale (cc-146)

`get_market_context` reported *"no verified feed payload has EVER been
fetched … staleness rules treat these positions as having no market data"*
whenever it had no data — including in every `makinax <tool>` invocation,
which is a fresh short-lived process that **spawns no feed pollers at all by
construction**. On a completely healthy system, CLI-based diagnosis of feed
health therefore produced a curator-shaped fault every time.

Each feed block now carries **`polled_by_this_process`**, and a process that
does not poll says so instead: it has not observed a stale feed, it has
observed nothing, and it points you at the running server — which is the only
process that can answer the question. A process that *does* poll and has
received nothing still reports it exactly as before.

### ⚠️ `brew upgrade` now follows the STABLE channel only (cc-145)

A prerelease tag (`vX.Y.Z-rc.N`) no longer touches the Homebrew tap. Until
now the release workflow rewrote `Formula/makinax-mcp.rb` and pushed it for
**every** `v*` tag, so the first RC of a development cycle moved every tester
onto unfinished work at their next `brew upgrade`. The `--prerelease` flag it
already passed protects the GitHub release *listing* and does nothing for the
formula, which is what brew actually reads.

What this changes for you:

* `brew upgrade makinax-mcp` gives you the newest **stable** release. That is
  now a promise rather than a coincidence of what was tagged last.
* An RC still publishes all of its binaries. Opting in is deliberate and
  explicit: `makinax self-update --tag vX.Y.Z-rc.N`. Plain `self-update` with
  no `--tag` resolves `/releases/latest`, which GitHub excludes prereleases
  from — so it also stays on stable.
* **`self-update --tag` with a prerelease tag did not work before this
  release.** It downloaded the right artifact, verified its checksum, and then
  refused the swap with `expected version 0.7.0` because it compared against
  the tag's base version while the binary correctly reported `0.7.0-rc.1`.
  If you tried to opt into an RC and were told the staged binary reported the
  wrong version, that was this, not a corrupt artifact.
* A Homebrew-managed install still refuses `self-update` and points you at
  `brew upgrade`. That refusal now keys on the install being **updated**
  rather than on whatever `makinax-mcp` is first on `$PATH`, so an explicitly
  targeted `MAKINAX_BIN_DIR` update works on a machine that also has a brew
  install.

### ⚠️ the owner-signed activation message now reads "makinaX" (digest MOVED)

All three mandate-activation domains (per-chain activation, GLOBAL
activation, GLOBAL deactivation) were rebranded from their pre-rebrand
signed-message prefix to `makinaX` — a deliberate one-time move done
pre-external, which INVALIDATES every signature made over the old prefix
(there are no external ones; an internal mandate re-activates with a fresh
signature). The earlier "keeps its pre-rebrand signed-message prefix
forever" note below is superseded by this entry. The on-chain
`MakinaXModule` contract identifier is unchanged — that name is pinned to
the chain, not to our prose.

### ⚠️ env prefix is `MAKINAX__` / `MAKINAX_KEYSTORE_PASSPHRASE` (old `MLM_*` reads one more release)

Config overrides are `MAKINAX__<SECTION>__<KEY>`; the keystore-create env
passphrase is `MAKINAX_KEYSTORE_PASSPHRASE`. The pre-rebrand `MLM__*` /
`MLM_KEYSTORE_PASSPHRASE` names still read as a deprecated alias for ONE
release (warned at load; `MAKINAX__*` wins when both are set) — rename any
wrapper/env-file before the next release drops the alias. A config still
setting the retired `mcp.allow_mainnet_writes` is now REFUSED at load with
the remediation (it gated nothing).

### ⚠️ `keystore-create --role guardian` no longer touches the Kit's `[signer]`

Only the OPERATOR create wires `[signer]`. The guardian create prints the
address (for `addGuardian`) and the passphrase-file location, plus the
watchdog `[guardian]` block to paste — it never mutates the Kit's main
config. Previously the documented create-operator-then-guardian order left
`[signer]` pointing at guardian.json: the operator orphaned, the Kit
signing operator transactions with the guardian key, and the config LOOKING
wired. If your notes say "keystore-create wires the config" — that is now
true for the operator only.

## v0.5.2-rc.28 — the Kit goes protocol-generic (cc-115) + the deep-QA sweep (cc-116)

### ⚠️ composition is protocol-generic; package vars pass through untouched

The Kit no longer carries a per-protocol field table. A position composes
iff its `instructions/<key>.yaml` exists at the pinned integrations ref;
the caliber gets EVERY var the curator's package supplied (the transpiler
validates); required config is scanned from the template. If your notes
say a var can be "dropped by the Kit" (F10: `aave_pool_instance`
vanished), that cannot happen now. Root reconstruction is DELETED (product owner: no
backward compatibility) — "what governs this root" reads the persisted
caliber, and a root with none refuses with a re-compose message. The Kit
fetches the PUBLIC integrations repo into `<state>/integrations` itself at
the reviewed ref (compose stages on demand; audit is hermetic); `[compose]`
remains an override. Venue verification is manifest-DECLARED
(`verifier: "erc4626"`) instead of a Kit protocol list. Audit's
composability check is now the SAME dry transpile compose runs.

### ⚠️ deep-QA fixes an agent must re-learn (cc-116)

- The README front door is `makinax onboard` (was `$EDITOR config.toml`);
  the build choice is framed by intent (watch vs operate).
- `keystore-create` works without a TTY: set `MLM_KEYSTORE_PASSPHRASE` or
  pipe stdin; the no-TTY refusal names both remedies, never `os error 6`.
- The CLI passes STRUCTURED JSON: a `--flag` value starting `[` or `{` is
  parsed as JSON, so `compose_root --add_packages '[{…}]'`,
  `propose_global_mandate --profile '{…}'` etc. work from the shell.
- The owner-page approve accepts an EOA `signer_address` HINT (ecrecover,
  not forced EIP-1271) — a wallet UI including the field no longer breaks
  a valid signature.
- `onboard` writes an active `[packages].catalog_url` (a known constant)
  and names `onboard` as the writer; the config header no longer credits
  `init`. `keystore-create` names the RESOLVED config path (not a literal
  `~`, wrong under XDG_CONFIG_HOME).

## v0.5.2-rc.27 — the cold-run release: one batch (cc-105), capacity per contract (cc-109), the chain SET (cc-106), the owner page lifecycle + chat-safe signing (cc-111, cc-114), the mainnet gate sees G1 (cc-112), the evidence trail keeps refusals (cc-107), and the skills describe the real surface (cc-110)

### ⚠️ compose success has two shapes; the feed keeps unit-less numbers (cc-110)

Skill-visible surface, aligned: a blank-Safe compose returns
`tx_builder_json: null` WITH `installation: true` and that is a SUCCESS —
the skills now say so (hunting for tx-JSON is the old surface, and the
skill-surface guard fails prose that teaches it). `tvl.currency` and
`apr.methodology` are optional now: an amount with an unknown unit is
kept (not computable, not discarded); `total_bps`+`net_of_fees` stay
required because a fee-ambiguous APR is not a number. The bootstrap probe
says FOUND only for a contract that answers `getThreshold()` — bare code
at the address reads "probably not a Safe" and is never the default.

### ⚠️ the evidence trail keeps refusals; the last hand edit is gone (cc-107)

Five related changes: (1) every `compose_root` refusal past the
`.rejected.toml` write now lands in the audit log with its reason — the
rejected artifact is traceable without anyone saving the MCP response by
hand. (2) Every position deliberately left out of a root is recorded in
`omitted_or_coordination` with its id and source; pass the new
`exclusion_reasons` map to record WHY (otherwise "no reason stated" is
recorded — silent exclusion is gone either way). (3) Onboarding-path
responses no longer borrow migration copy ("Funds never move…" now has an
onboarding wording; the migration tools keep theirs). (4) The swapper
mapping is no longer a hand edit: the new `add_swapper_mapping` tool
writes the exact `[safes.<m>.swappers] <adapter> = <id>` line the
remedies already name, with a backup — then `refresh_state`. (5)
`support-bundle` now ships `commands/` transcripts (health_check,
onboarding status, verify_setup, packages), `EXCLUSIONS.md`,
`MANIFEST.sha256`, and `SECURITY_SCAN.json` — an exact-match scan for
every KNOWN secret value that ABORTS the bundle on a hit.

### ⚠️ a G1 fleet can now actually execute; `mainnet_mandate_required` over a signed global mandate was a Kit bug

The worst cold-run finding: simulate said *allow* (schema-aware), then the
mainnet execution gate computed its mandate check from the PER-CHAIN slot —
always empty under G1 — and refused every execution on the documented
onboarding outcome with `mainnet_mandate_required`. If your notes tell you
a G1 fleet needs a per-chain mandate file to execute: it never did, and
writing one was always the wrong move (AgentX was right to refuse).
Authorization now flows through the ONE schema-aware resolution
(`governing_mandate`) that simulate reports from; the per-chain accessors
are renamed `*_per_chain` so nothing can consume them blind again, and a
permanent negative-control test pins the old expression's refusal.
`verify_setup` on a G1 fleet now reports the active global document
(version + signer) instead of "no mandate on disk", and never again
prescribes `propose_global_mandate` when one is already active — that fix
is emitted only when NOTHING (global or per-chain) exists.

### ⚠️ `owner-url` probes; `owner-serve` exists; the signing link is tokenless

Four related changes an agent must re-learn:

1. `makinax owner-url` now TCP-probes the owner port and REFUSES (non-zero,
   no URL, remedy named) when nothing is listening. It used to print a
   URL whenever a token file existed on disk — a dead URL, since the page
   is served only by a running makinaX server and every CLI command exits.
2. `makinax owner-serve` is the documented way to bring the page up without
   an MCP host: foreground, Ctrl-C to stop, takes the acting lock or
   refuses naming the holder pid. Nothing is daemonised.
3. The mandate-signing surface is TOKENLESS by design (the product owner's cc-111 F4
   ruling): `GET /proposed_mandate` + its `/api/proposed_mandate` read +
   `POST /api/proposals/{id}/approve` + `/api/global-mandate/deactivate`
   need no bearer token — each is inert without a Safe-owner EIP-191
   signature. `get_onboarding_status`'s `mandate_signed` next_action now
   carries that URL when the page answers, and it is SAFE TO RELAY IN
   CHAT. The token still gates confirmations, breaker resets, and every
   read beyond the proposal surface — those act on the bearer alone and
   the old never-echo-the-token rules stand unchanged. If your notes say
   "the owner page requires the token for everything": route-scoped now.
4. `health_check` gained a top-level `blocking` array: an owner-endpoint
   bind failure and an `Observing` demotion (second instance — holder pid,
   what is disabled) are now reported where they are actionable, not only
   in a boot log line. The onboarding state machine likewise refuses to
   hand out a signing instruction while the page is down — the
   `mandate_signed` next_action becomes the remedy (`makinax owner-serve`).

### ⚠️ `makinax onboard` no longer asks "which chain" — it probes, then confirms the set

The zero-config interview asked for ONE chain as a single choice while
everything else in the Kit is multi-chain — a chain-pair user got a
single-chain config with no sign anything was missing. Now: after the Safe
address, the walk probes every built-in chain (mainnet, base) for the
Safe's contract, reports each result (FOUND / no contract / could not
check — unknown never reads as absent), and asks ONE confirm-or-narrow
multi-select ("Chains to use [Enter = mainnet, base]"). Found on one chain
only, it says so by name ("found on mainnet only (checked: mainnet,
base)") and proceeds with one — single-chain stays easy, it just stops
being silent. Typing an unknown chain name asks for its RPC URL right
there. The config gains one `[safes.<chain>-safe]` block per selected
chain (the block name says the chain — no more `my-safe`), same Safe in
each, `default_context` on exactly the first, and module identification
(cc-104's enumerate-first tree) runs PER CHAIN — a module enabled on one
chain and not the other lands as the real module in one block and the
discoverable placeholder in the other.

### ⚠️ `capacity` now arrives whenever the curator sends it; `deposit_open` may be null

The Kit's `Capacity` was stricter than the contract it vendors: it required
`withdraw_open` (a field the contract never defined and honest servers do
not emit) and `deposit_open` (which the contract marks optional) — so the
server's exact emission `{"deposit_open": …}` failed to parse and the whole
capacity object degraded to "capacity omitted", DISCARDING a deposit_open
that was received. If your notes treat "capacity omitted (advisory shape
did not parse: missing field `withdraw_open`)" as a curator-side gap: it
was a Kit bug, and the warning is gone. Semantics now: `capacity` absent =
curator published no capacity; `capacity.deposit_open` null = capacity
published without a deposit signal. `withdraw_open` no longer exists
anywhere in the feed surface. Same fix for `liquidity.currency` (a
courtesy, not contract): its absence no longer discards a served
`exit_capacity_24h` — but an exit capacity without a confirmed USD
currency label still does not enter the exit-capacity gate (no data,
not zero).

### ⚠️ compose_root works on a Safe whose module is NOT enabled yet

The compose fork now models the POST-batch world: it enables the module on
the fork (impersonated Safe self-call — fork-local only, the real chain is
never touched) before probing, because at real execution time the module IS
enabled — the batch's first call is enableModule. A blank Safe used to fail
every position with GS104 folded into `inoperable`; a module-not-enabled
revert now reports `unverifiable` with its own reason, never a position
verdict, and never behind accept_inoperable.

### ⚠️ INSTALLATION rides the single onboarding batch; compose emits no second artifact

Mechanical discriminator on the ON-CHAIN root: zero → installation —
`generate_onboarding_batch` includes `setAllowedInstrRoot` (composed root,
recomputed from the artifact's own leaves) as its FINAL call, and
compose_root returns `installation: true` with `tx_builder_json: null` —
nothing to sign from compose; ONE batch per chain carries everything.
Non-zero differing → rotation, refused from onboarding exactly as before.
The blank-slate human count is 1 batch + 1 mandate signature + 1 funding
per provisioned chain — asserted as an equality by the rebuilt acceptance
gate, which now starts from a Safe with the module DISABLED and drives the
onboarding batch itself (it never had, which is why cc-92's GO missed all
of this).

## v0.5.2-rc.26 — the zero-config door leads into the revamp, not around it (cc-102)

### ⚠️ `makinax onboard` OWNS the bootstrap — no hand-editing, ever

On a host with no config, `onboard` now ASKS (Safe address, chain, and — only
when enumeration cannot answer — the module address from the Makina handoff),
writes the config itself (0600), and continues straight into the state
machine. **Module identification works whether or not the module is enabled
yet (cc-104):** a new user's module is normally NOT enabled — enabling it is
the owner batch's job — so `discover-module` gained `--module <address>`,
which verifies a candidate directly and REPORTS enablement instead of
requiring it. An enabled makinaX module found by enumeration is offered as a
yes/no (never re-asked); "no modules enabled" now says plainly that this is
the normal pre-onboarding state. Discovery never enables anything.
`init`'s epilogue now points at `onboard` — the old epilogue was the
pre-revamp manual sequence and routed every new user around the revamp.
`init` remains as the scriptable starter only. If your notes teach
"init → hand-edit TOML → discover-module", replace them with: run
`makinax onboard`.

### ⚠️ No restart after the config appears — the server promotes itself

The diagnostic-mode server now watches for a valid config and PROMOTES
ITSELF to the full tool surface when one appears (a `tools/list_changed`
notification is sent; `makinax_status` keeps answering through the
transition with the good news). The mid-onboarding host restart is gone.
Reconnect only if your host caches the tool list. Diagnostic mode also now
reports the running build's `version` (version+sha) in both
`serverInfo.version` and `makinax_status` — the identity surface exists in
EVERY state, including the one a new user starts from.

### ⚠️ User-facing copy never says `makinax-mcp <subcommand>` again

`makinax` is what a person types; `makinax-mcp` is what an MCP host
launches. Every shipped string now honors that split (guarded on the built
binary), including the self-update script's rollback hint.

## v0.5.2-rc.25 — build identity is now reachable BY THE AGENT (cc-98)

### ⚠️ `health_check` now carries the RUNNING build's `version` (version+sha)

rc.24 put runtime identity only on the MCP `initialize` handshake
(`serverInfo.version`) — which the HOST performs and a connected agent cannot
call. A rehearsing agent tried `makinax server_info`, got `unknown command`,
and correctly stopped. **Where identity lives, per reader:** an AGENT reads
`health_check.version` (the tool it already calls first — same string, same
compile-time expression as the handshake); an OPERATOR reads the host's
connection info for the handshake copy, and `makinax --version` for what is
on DISK. After `brew upgrade`, compare `health_check.version` to
`makinax --version`: a mismatch means a still-running server is serving the
old build — restart/reconnect the MCP host. There is no `server_info` tool
or subcommand, deliberately.

## v0.5.2-rc.24 — the entry point ships; discovery stops rejecting healthy modules (cc-96)

### ⚠️ `makinax` NOW EXISTS — rc.23 documented it but did not ship it

rc.23's changelog said `makinax onboard` / `makinax <tool>` while every
artifact shipped only `makinax-mcp` — the commands worked, under a name no
install provided. Decided and now true everywhere: **`makinax` is the CLI
name you type; `makinax-mcp` is what an MCP host launches.** Same binary —
the tarballs and both Homebrew formulas ship `makinax` as a symlink,
`--help` lists `onboard` and the generic tool dispatch, and the formula
caveats start at `makinax onboard`. If your notes tell a tester to start at
`makinax-mcp init` + hand-editing, re-write them: the entry point is
`makinax onboard`.

### ⚠️ `discover-module` no longer requires a non-zero accountingCurrency

Zero is the NORMAL state for a Makina-provisioned module ("oracle USD
reference"; only the migration path ever sets a token), and rc.23's
discover-module classified every such module — including a live, rooted,
transacting one — as "not a makinaX module". Identification now gates on the
read interface ANSWERING, never on a value the module is not required to
have. If you cached a "not a makinaX module" verdict from rc.23, re-run
discovery.

### ⚠️ `--help` is now inert, and a typo'd command refuses instead of booting a server

Probing with `--help` used to PERFORM the command: `init --help` wrote the
config, `support-bundle --help` built an archive, `doctor --help` ran the
checks, and the watchdog's `--help` exited 1 with a Rust error. Every
`<command> --help` on both binaries now prints usage, performs nothing, and
exits 0 — probe freely. An unknown command exits 2 with "unknown command"
instead of falling through to full MCP-server startup (which acquired the
instance lock and created state under a typo). Bare `makinax-mcp` with no
args still starts the server — the MCP-host contract is unchanged.

### ⚠️ `init --path` is REMOVED; the config `init` writes is now private (0600)

Nothing ever read a config outside the default location, so `--path` wrote a
dead end; it now errors and names the one real path. The config is created
0600 in a 0700 dir (it carries RPC provider keys), a `--force` overwrite
stays 0600, and `doctor` flags a pre-existing loose config with the chmod
remedy. Also: the MCP handshake's `serverInfo.version` now reports
`version+sha` — a HANDSHAKE field the host reads, not a tool or command
(rc.25 adds the agent-reachable copy on `health_check`). After
`brew upgrade`, RESTART the MCP host; a running server keeps serving the old
build.

## v0.5.2-rc.23 — the onboarding revamp (cc-83 → cc-93)

The largest behavior change since G1. A whole-flow rework so the first 0→1 run
is `~15 minutes, 3 human actions`, plus the acceptance gate that lets it be
scheduled. If you maintain notes/skills, RE-READ them against every ⚠️ below —
several tools you may reference are GONE.

### ⚠️ THE MANDATE IS ALWAYS GLOBAL — `propose_mandate` and `get_interview_spec` are REMOVED

The per-chain mandate path no longer exists on the tool surface. Authoring a
mandate is `propose_global_mandate` only — either the **profile**
(`{intent, allow_debt, assets, intended_deposit, risk}` — see the five-question
entry below; it was four when this entry was written — which derives every cap in
code and shows a consequence preview) or the full `answers` interview for customization.
A per-chain `propose_mandate` call now fails as an unknown tool. Hand-placed
per-chain mandate FILES on existing installs still load (labelled unsigned); what
is gone is the tool that writes one.

### ⚠️ ONBOARDING IS AN ENFORCED STATE MACHINE — ordering is refused, not advised

`get_onboarding_status(safe?)` is the object that answers "what remains and who
must act" — ask it instead of reconstructing progress. `makinax onboard` walks
it, resumable (state is re-derived from disk/chain, never persisted). **Ordering
is enforced**: `compose_root` REFUSES before a mandate is drafted, naming the
stage. Policy precedes authorization by construction — you can no longer compose
a root and then set a mandate.

### ⚠️ A CLI EXISTS — `makinax <tool> [--args]`

Every MCP tool is reachable from the shell over the same dispatch. You no longer
need a hand-written stdio client for scripted access. A refusal exits non-zero
with the server's own message.

### ⚠️ TOOL GATING IS PER-SAFE, NOT PER-SERVER — every tool is now offered

Rooting one safe used to hide/expose tools server-wide (and could operate a
DIFFERENT unrooted safe). Now all tools are offered and execution REFUSES
per-safe with a reason naming that safe and the way out. A boot banner that hid
tools is gone — do not infer "cannot act" from tool absence; act and read the
refusal.

### ⚠️ ONE ACTING KIT PER STATE DIRECTORY

A second process on the same state dir runs OBSERVE-ONLY: no feed/portfolio
pollers, no CCTP claim signing, no owner endpoint, and it says so at boot. Reads
and CLI calls still work. If approvals seem unavailable, check whether a second
instance took the acting role — or whether the owner endpoint failed to bind,
which is now a `blocking` status entry, never a silent log line.

### ⚠️ UNKNOWN RENDERS AS UNKNOWN — and NAV-unknown DENIES increases, ALLOWS exits

Surfaces that used to substitute a benign default on a failed read/parse now
render `unverifiable` (root match, decimals, paused/suspended, NAV, cadence
counts, bridge shortfalls). A NAV that cannot be measured DENIES increases and
PERMITS exits/repays/deleveraging — do not read `unverifiable` as fine, and do
not expect an increase to go through on unknown NAV. The circuit breaker no
longer auto-clears a trip over an unreadable window.

### ⚠️ compose_root — exit coverage mandatory, infra ≠ defect, loss caps in the batch

- A managed position with NO close/withdraw/repay in the root REFUSES
  composition (fund-trap prevention) — include its exit set or exclude it.
- `harness_instability` is a distinct status, NOT a blocked position, and is not
  overridable by `accept_inoperable`; a failed EXIT leg is never overridable.
- The three module loss caps (`setMax*LossBps`) now ride the generated
  onboarding batch BEFORE `setAllowedInstrRoot` — you no longer hand-type them,
  and composition no longer needs a prior owner transaction to set them.
- `probe=false` / `probe_positions` compose without the fork probe; skipped
  positions report `unverified`/`probe_disabled`, NEVER `operable`.

### ⚠️ `makinax support-bundle [--out DIR]`

Produces a redacted state archive with a manifest. Redaction matches secret
VALUES (not filenames); keystores/token files/binaries are excluded by content
shape. Review `BUNDLE-MANIFEST.json` before sending.

### ⚠️ THE DEFAULT PACKAGE CATALOG NOW RESOLVES (and reads the INDEX format)

`list_packages` against the shipped default previously returned `5 of 5
rejected: the catalog host is untrusted` — the default pointed at a stale
catalog in a format the Kit could not parse. The default now points at the live
catalog, and the Kit resolves the INDEX shape (`{package_id, latest, versions:[{
manifest_url}]}`) by fetching each package's latest manifest and verifying its
curator signature (trust model unchanged). The fetched manifest is bound to the
entry that named it — its `package_id` and `version` must match — so a validly
signed OLDER or OTHER manifest served at a version's `manifest_url` (a host,
MITM, or stale CDN edge) is refused naming both versions, not silently
substituted; the signature alone did not close this because every prior version
is already validly signed. If you carry a note that `list_packages` "doesn't
work" or that a curator key is needed to browse, drop it — browsing needs no
credential; the signature is checked on the fetched manifest.

## v0.5.2-rc.22 — the blank-slate G1 path binds what the owner signs

Three fixes on the fresh-install path — blank-slate interview → signed G1 →
activation → first governed actions — each closing a case where a fresh install
did NOT honor the signed document. Pulled forward for the 0→1 acceptance.

### ⚠️ SIGNED REVIEW TIMING GOVERNS ON A FRESH INSTALL

The veto/approval schedule read `window_s`, `quiet_hours` and
`expiry_multiplier` from the per-chain mandate slot, which is empty on a fresh
install — so a signed `[global.review]` was ignored and a hardcoded 4h default
won. A signed window LONGER than 4h, or any signed quiet hours, meant a veto
item auto-executed EARLIER than signed, including during declared-off-limits
hours. Timing now comes from the governing mandate (the same resolver the
engine evaluates under). If a governing mandate defines no review rail at all,
the scheduler refuses rather than invent a window — "no review config" is a
refusal, not a silent default.

### ⚠️ AN INVALID G1 IS REFUSED AT ACTIVATION

Activation never validated the document, and the G1 validator omitted checks
the per-chain schema performs on the same shared structs. So an invalid
document activated, governed in memory, and on the next restart failed
validation and silently dropped the fleet to per-chain. Sharpest case: a
circuit breaker with `max_bleeding_actions = 0` trips on zero observations and
denies every increase fleet-wide from the first action. Activation now validates
the whole document first — breaker validity, staleness ordering, exit-capacity
and concentration ranges, the dead-review-rail check, veto window, quiet-hours
parse — so an invalid document never reaches disk.

### ⚠️ AN OVER-PRECISE CAP CAN NO LONGER TRAP THE FLEET

The G1 activation path skipped the accounting-decimals check the per-chain path
runs, so a `per_tx` with more fractional digits than a safe's accounting
currency carries (e.g. 7 decimals on a 6-decimal USDC safe) activated and then
denied EVERY action at runtime — exits, repays and deleveraging included, a
direct violation of the fund-trap asymmetry. The decimals check now runs for
the G1 document too, for every governed safe, before activation: a cap the safe
cannot represent is refused up front and can never govern.

## v0.5.2-rc.21 — five live-fund ship-blockers closed

Five money-path correctness fixes found in a full-tree review of rc.20. Each
shipped with a red-first test for its exact scenario.

### ⚠️ G1 GLOBAL CAPS NOW BIND ON THE ACTIONS THAT MATTERED MOST

Two independent defects each made the headline G1 concentration cap
non-binding, and together disabled it for the largest actions:

- **A global-cap denial was dropped whenever the per-action verdict was
  `NeedsReview`** — i.e. any action above the review threshold. The breach was
  queued for review instead of denied and, under `veto_window`, auto-executed
  at the deadline. A global cap now denies over `Allow` AND `NeedsReview`
  (never over a per-action `Deny`, which bound first).
- **Concentration compared a position at the safe's accounting decimals
  against an 18-decimal global NAV.** On a 6-decimal safe a 90%-of-NAV position
  passed a 20% cap (off by 10^12). The post-action value is now rescaled to the
  global basis at the seam, enforced by a type (`GlobalScaled`) that a
  raw-at-safe-decimals value cannot satisfy.

If you run G1: concentration, protocol-concentration, group-leverage and
allocation caps that appeared to pass on large or 6-decimal-safe actions were
not actually enforced before rc.21. Re-check any such action.

### ⚠️ NO ACTION EXECUTES TWICE

- **A pending confirmation is now claimed atomically before execution.** The
  owner page, the `record_review_outcome` tool and the veto poller could each
  pass a read-only `status == "pending"` check and all reach the signer. One
  conditional `UPDATE` now claims the row; the losers report an in-progress
  conflict.
- **A same-key `execute_action` retry no longer re-broadcasts.** The dedupe
  read only the `executions` table, written after the ≤120s receipt wait; a
  deadline-cancelled first call left no row and a retry signed a second
  transaction. The dedupe now also sees the pre-receipt `operations` row that
  carries the broadcast hash. A retry under a key that already broadcast is
  refused — use a fresh idempotency key for a genuinely new action.

### A bridge refund is matched to its deposit by amount

The refund watcher matched any spoke→safe transfer of the token and took the
first one, so two timed-out sends both flipped to `Refunded` (one falsely) and
an inbound slow fill tripped it too. A refund now must match the deposit's exact
input amount. Residual, stated plainly: a plain ERC20 transfer carries no
deposit id, so two identical-amount deposits expiring together still cannot be
told apart — bounded, and named in the source.

## v0.5.2-rc.20 — one governance stamp, on every surface

### ⚠️ EVERY OUTPUT THAT MENTIONS THE MANDATE NOW CARRIES `governance`

A new object, identical wherever it appears, on: evaluation records
(`simulate_action` / `execute_action`), the per-safe policy block, the fleet
`global` block, the owner-page status, the execution ledger row and the audit
trail.

```json
"governance": {
  "schema": "g1", "version": 5, "enforced": true,
  "activated_by": "0x…", "activation_keccak": "0x…",
  "provenance": "signed by 0x… (activation message 0x…)"
}
```

**Two things this fixes.** Evaluation records named no signer, so the
provenance persisted into the document at rc.18 could not be read at the moment
it matters — the record of a decision. And the fleet `global` block reported
`enforced: false` while every safe listed beside it reported `enforced: true,
schema: g1` — the aggregate contradicting its own members.

**`mandate_version`, `schema`, `enforced` and `provenance` stay where they
were**, so nothing you read today breaks. They are now RENDERED from the stamp
rather than computed per surface, and cannot disagree with it or with each
other. Prefer `governance.*` in anything you write from here.

**What `enforced: false` means now:** nothing governs — no mandate, or a mixed
fleet. It is no longer something a surface can assert while a mandate is in
force. Absence of governance is the only way to produce it.

**A per-chain mandate reports `activated_by: null`,** and that is not a gap:
per-chain activation records a timestamp, never a recovered signer. Only a G1
document activated through the signed flow names an address.

## v0.5.2-rc.19 — a G1 version is never re-used

### ⚠️ AFTER A ROLLBACK, THE NEXT G1 PROPOSAL NUMBERS ABOVE WHAT WAS ROLLED BACK

Rolling G1 back removes the active document — that is what rollback is. The
version floor used to be read from that document, so the next proposal fell
back to the per-chain versions the rollback had restored and **re-issued the
version the rolled-back document had used**. Both the numbering and the
activation check read the same erased source, so the duplicate would have
activated cleanly.

The floor is now the highest version that has **ever** governed the fleet, and
it survives deactivation. Concretely:

- a re-proposal after a rollback of v4 is **v5**, not v4;
- activating a version at or below the floor is refused by name, including a
  byte-identical document that was just rolled back;
- `propose_global_mandate` reports `numbered_above` beside `proposed_version`,
  so the arithmetic is checkable from the response.

**What this means for your notes:** `mandate_version: N` now identifies exactly
one document for the life of the fleet. An evaluation record naming a version
can be matched to the caps it ran under — which was not true if a rollback had
happened.

**On upgrade, RESTART the server.** A host that activated and rolled back on an
earlier build has no recorded floor; it is reconciled from the activated
proposals in the mandate history at startup. Downloading the new binary without
restarting leaves the old floor in place.

### Re-adopting after a rollback still asks every question

Adoption mode is entered whenever no G1 document is active, including
immediately after a rollback — so restoring a document that was byte-identical
means answering all 39 questions again. Deliberate for now: mode follows state
with nothing a caller can pass, and a rollback is usually a decision rather than
an accident. Under discussion as an explicit `re-adopt` path rather than a
baseline that adoption mode quietly acquires.

## v0.5.2-rc.18 — four canary defects

Found by running rc.17 on the live host with G1 v4 active. The deadlock fix is
confirmed working (Base 5.7s, mainnet 4.1s, G1 rules firing, both safes
represented); these are what the canaries surfaced behind it.

### ⚠️ A REDEEM IS AN EXIT, ALWAYS

A Morpho vault redeem was classified an **increase** and denied by
`global.caps.concentration`. The classifier had the declared action verb in
hand and ignored it, deriving direction from observed effects — and falling
back to `"increase"` whenever that evidence was absent or ambiguous.

That default is backwards for the property this design leans on hardest:
**exits, repays and de-risking are never blocked** by concentration, staleness
or NAV degradation, because a portfolio that cannot exit is a trap. A
classifier that guesses "increase" when unsure blocks the exit on any evidence
gap.

Direction now comes from the verb the rootfile declares — trustworthy input,
since it names an action the owner merkle-gated and an agent can only choose
among whitelisted actions. A verb the table does not name still falls back to
the old inference: this narrows the guessing, it does not claim to be total.

**If a de-risking action was denied on concentration, retry it on this
version.**

### The read surfaces no longer contradict the enforcement

`get_portfolio` reported `mandate_version: 1` and `3` and
`global.enforced = false` while G1 v4 was deciding every action. Three surfaces
— the portfolio policy block, the owner page status, and `verify_setup` — each
resolved mandate state themselves through the per-chain lookup, while
`policy_for` resolved through `SchemaState`. They were not stale; they were
confidently answering a different question.

All three now report through one resolution that returns the mandate which
actually binds — under G1 the projection the engine itself evaluates — and each
names the **schema** alongside the version, so a version number is never
ambiguous about which document it belongs to.

### Signer provenance survives the verification

Activation verified the owner's signature against the Safe owners and then
persisted nothing, so no evaluation record could name a signer. The document
now carries `activated_by` (the recovered address) and `activation_keccak`
(the digest of the exact activation message, which itself binds the domain,
the sorted safe set and the document hash). Recording the message digest rather
than the signature keeps the trail checkable without storing a
credential-shaped blob.

Provenance lives in the **document**, not a side table, so it hot-reloads with
the caps it describes. A hand-placed `global.toml` still reads
`unsigned (hand-placed)` — that trust model is unchanged, and the fields are
additive, so an existing document keeps working.

### Warm anvil forks are killed on exit

`main` exits via `std::process::exit`, which **does not run destructors** — so
every server exit orphaned one anvil per chain. Over a day of restarts while
the rc.16 deadlock was being chased, that is where the 239 orphaned processes
came from.

Worth correcting the diagnosis it arrived with: it was **not** "one child per
successful sim". The warm fork is one cached process per chain by design and
repeated sims reuse it — asserted now by a process-level test that counts anvil
children across successive simulations. The leak was at the exit, not in the
loop. A `SIGKILL` still orphans them; nothing in the process can prevent that,
and every other exit path now cleans up.

### Coverage note

The **leverage bound** and the **denied-deposit group-net proof** carry unit
and e2e guard coverage only — their live proofs are deliberately deferred to
a future live rebalance, since the fixture they needed was unwound and
reconstructing it synthetically would prove less than nothing.

## v0.5.2-rc.17 — the first G1 evaluation no longer deadlocks

### ⚠️ HOTFIX: rc.16 hung on the first evaluation after activating G1

With a signed G1 document active, the first `simulate_action` on either safe
**never returned** — both backends, both chains, no error, no timeout, nothing
broadcast. `preview_action` was fine throughout.

**Root cause: a re-entrant `std::sync::Mutex`.** The G1 denominator gather read
each safe's snapshot inside an `if let` scrutinee, whose temporary guard is
still alive inside the body, and then built the portfolio doc — which locks the
same store again for the in-flight bridge list. A non-reentrant mutex re-locked
on one thread parks that thread forever.

It could only ever fire under G1: that loop is reached only when every
configured safe is on the global schema, so it survived every per-chain
execution up to rc.16 and every test below the composed level.

**Nothing was at risk.** Nothing was signed, sent or half-written; the call
simply never came back.

### Two structural guards, and an honest note about each

- **`tests/lock_discipline.rs`** scans for the shape that bit: a lock in a
  scrutinee whose body re-locks the same mutex, directly or through a helper
  known to lock internally. It is mutation-checked against the exact line that
  shipped.
- **`clippy::await_holding_lock` and `await_holding_refcell_ref` are now
  denied** repo-wide. Stated plainly: **they would not have caught this** —
  there is no `.await` anywhere in the deadlock, and running them against the
  live hang found nothing, which is how that hypothesis was ruled out. They are
  on because the adjacent class is real and cheap to forbid.

### `simulate_action` / `execute_action` now have an evaluation deadline

Both refuse with a typed `evaluation_timeout` after 120s rather than hanging,
naming the **last phase that completed** — so the phase that overran is the one
after it. The execute-path refusal explicitly does *not* claim nothing
happened: a broadcast already sent is in the operations ledger, and the message
says to check it before retrying.

Also honest: this deadline would **not** have caught the deadlock above either.
A future wedged inside its own `poll()` never yields to the timer that would
cancel it. It covers the other stall class — an `.await` that never completes,
such as an RPC that never answers or a fork that never becomes ready. Defense
in depth on top of the fix, never instead of it.

## v0.5.2-rc.16 — the page and the server sign the same string

### ⚠️ HOTFIX: a G1 mandate could not be activated

`/api/pending` built every proposal's `message_to_sign` with the **per-chain**
domain — including a G1 proposal, whose `machine` is the reserved key
`*global*`. So the owner page displayed, and the owner signed:

```
<pre-rebrand signed-message prefix> mandate activation
machine: *global*
mandate_keccak: 0x49eb…
```

while the server verified over the **GLOBAL** domain binding the sorted safe
set. Two different strings, so ecrecover returned an address that never
existed and activation was refused with `signature recovers 0x768b99e2…, NOT a
Safe owner`.

**Nothing was at risk and nothing activated** — the refusal is the rail
working. The owner's key was fine, and the wallet signed faithfully: the same
signature recovers the correct owner address over the string it was actually
shown. The page had no message-building code and never did; the **server**
decided the domain in two places and the two disagreed.

**Fixed structurally.** `message_for_proposal` decides the domain exactly once,
from the proposal's own identity, and both the display path and the verify path
take the same `String` from it. Guarded at source: each domain builder may
appear in exactly one place in the endpoint.

If you were blocked signing a G1 proposal, re-open the ceremony on this
version — no re-proposal is needed, though a fresh one supersedes the old
either way.

### The proposal card shows the policy

A G1 proposal rendered exactly one row — "Mandate version 4" — because the
card read the per-chain shape (`[caps]`, `[review]`) and a G1 document keeps
its policy under `[global.*]` / `[chains.*]`. It now renders global caps, the
review/staleness/scope rails, the breaker, and every per-safe overlay. Signing
unseen policy is what the no-pass-through interview exists to prevent; the page
must not undo that at the last step.

### Smaller

- **The owners pre-check works for a G1 proposal.** It used to 422 (the
  reserved key has no `[safes.*]` entry), which the page reported as *"could
  not read the Safe owner set to pre-check (network)"* — it was not the
  network, and the server could read the owners perfectly well. It now resolves
  the first governed safe this host configures, the same one the submit path
  verifies against, and a genuinely degraded pre-check states its reason
  instead of guessing.
- **No message, no signing.** When the server cannot determine what to sign,
  the field is omitted rather than filled with something plausible, and the
  ceremony disables signing and says why.

## v0.5.2-rc.15 — one adoption path, and the questions cover the schema

Two independent changes ride this release: the G1 interview below, and the
removal of `feed-server` further down.

### One adoption path: everyone answers the same questions

### ⚠️ THE PER-CHAIN → G1 TRANSLATION IS REMOVED

`propose_global_mandate` no longer has a translation entry. **This is a
deliberate deletion, not a regression**, and the reasoning matters more than
the change:

- it rendered **three** fields and silently omitted every G1-native cap —
  protocol concentration, group leverage, and the chain overlays entirely;
- it baselined the **dormant** per-chain mandates while a G1 document was
  already governing, so the values it showed were not the values in force;
- and exactly one operator will ever migrate from per-chain, who would rather
  answer the interview like a new user than trust a mechanical restatement.

Completing it would have meant maintaining a second population path forever to
serve a single one-time migration.

### One path, two modes, chosen by STATE

- **Adoption** — no G1 document active: the full interview, nothing pre-filled,
  because nothing is in force to pre-fill from.
- **Revision** — a G1 document IS active: the same questions, baselined with
  **that document's values verbatim**. Not a translation of anything; what is
  governing right now.

Neither is selectable by a caller flag. A fleet editing a live mandate must not
be able to ask for the blank form and lose sight of what it is changing.

### The interview now covers the whole schema, and cannot stop covering it

Every field of `GlobalCaps`, `GlobalBody`, `Scope`, `Staleness`, `Review`,
`CircuitBreaker` and `ChainOverlay` is a question — **25 global plus 7 per
safe**. The question list is built by destructuring those types
**exhaustively**, so adding a schema field stops the Kit compiling until
someone says which question covers it. That is the defect class above, made
unwritable rather than fixed once.

**Chain overlays are expressible.** The live need — Base may not open debt
while the portfolio allows it — is now a question per safe, and skipping one is
an explicit `"none"` (inherit) rather than a silent absence. An overlay whose
every field is `"none"` is written as ABSENT, not as an empty table.

**Answer vocabulary:** `"none"` means no-limit/not-set everywhere it is legal.
Yes/no fields accept only yes or no — an unrecognised answer is refused rather
than falling to the permissive side. Questions are phrased in the positive
("may the agent open debt positions?"); the inversion to the schema's
`deny_debt_positions` happens once, in the builder.

### Also

- **A settling bridge scan now leaves a witness.** `dest_scan_from` and
  `dest_scanned_unix` are persisted by every completed scan, including the one
  that credits a row. Previously the healing pass returned before recording
  them, so a row that had just been resolved by a scan carried
  "never scanned". Nothing bound on it — `credited` is terminal — which is
  exactly why it was worth closing before something did.

### feed-server removed (the Kit was always the consumer)

**`feed-server` is gone from the repo and from releases.** It was the
REFERENCE curator implementation, shipped as a convenience for a
that wore both hats. The Kit has always been the feed's **consumer**: it polls
a curator's HTTP endpoint and verifies every payload's signature, which works
identically whoever serves it. **Nothing about consuming a curator feed
changes** — `[safes.*.data_feed]`, `get_market_context`, the severity and
staleness tiers, and the mark-to-exit gate are all untouched.

What changes for an operator:

- **A release now carries three executables, not four**: `makinax-mcp`
  (read-write), the read-only variant, and `makinax-watchdog`. A host still
  running a feed-server keeps running it — nothing removes or stops it, and
  `self-update` still restarts it if launchd knows the label — but no release
  replaces it.
- **`health_check` and `/livez` no longer report a `feed-server` heartbeat
  slot.** The service list is now `mcp`, `watchdog`. An absent heartbeat for a
  process this build knows nothing about was never a fact about your system.
- **`keystore-create --role curator` still works** and is still the right way
  to make a feed-signing key; it now points at `spec/data-feed/SPEC.md` §3
  rather than at a removed example config.

The **contract is unaffected and still tested**: `spec/data-feed/` keeps the
SPEC, the schema, the examples and the signed `vectors/`, and the consumer
verifies those exact bytes on every build
(`feed::tests::verifies_the_published_spec_vectors`). Interop is pinned by
artifacts neither side produced for its own convenience.

Not covered any more, stated rather than implied: the two `#[ignore]`d
end-to-end tests that spawned the reference server against live Base data.
They needed live RPC plus Morpho's API, so they never ran in CI — but they
were a real check, and nothing replaces them.

## v0.5.2-rc.14 — a clock is not a chain, and G1 has a way in and a way back

### ⚠️ READ FIRST if you bridge over Across

**1. `[bridges.across_v4.spoke_pools]` now OVERRIDES rather than ENABLES.** The
SpokePool addresses for mainnet and Base ship as built-in constants, measured
on-chain, so a normal mainnet↔Base setup needs no `[bridges]` table at all.
Configure it only to override a shipped address or to add a chain this build
does not ship one for; config still wins where present. **If your config has
the table, nothing changes for you.**

Why this was a behaviour change and not a convenience: the address was
readable ONLY from config, and the production config had no `[bridges]` table.
So `check_fill` returned `Unavailable` before making a single chain request,
every pass, while the timeout clock ran anyway — and a WETH bridge that had
been filled on-chain for two hours was recorded as unfilled past its deadline.
A protocol constant the product needs at runtime must not be producible only by
hand-written config. The CCTP resolver was flawless on the same config, because
its contracts are constants.

**2. An Across send to a chain with no known SpokePool is REFUSED**, at
simulate and at execute, naming the config stanza that unblocks it. The Kit
will not move value down a lane it has already established it cannot watch. A
warning would put the burden on someone noticing a line in a sim result — the
bet that lost above. Mainnet and Base are unaffected.

**3. A bridge row can no longer reach `timed_out` on the clock alone.**
`TimedOut` asserts something about the destination chain, and a clock cannot
witness a chain. The verdict now requires a COMPLETED destination scan that
finished at or after the deadline. A row that cannot be scanned says so
instead: `reason_code: tracking_unavailable`, a remediation naming the fix, a
`tracking_gap` in the portfolio's in-flight list, and `disposition: notify` —
because "nobody is watching your money" does not belong beside a cap doing its
job. Existing rows with no scan cursor are, correctly, not entitled to a
timeout; they re-scan and settle themselves.

Same disclosure on the source-refund watcher. A transient RPC failure is
recorded on the row but does not raise it — the timeout gate keys on evidence,
the loud disclosure keys on whether anyone needs to act.

### G1 — adoptable from scratch, and reversible

**4. A fresh install can make G1 its FIRST mandate.** `propose_global_mandate`
previously refused when no safe carried a per-chain mandate — correct for the
translation path, which exists to show you what your CURRENT caps become, but
it meant a new user had to author per-chain mandates purely to give the
translation something to translate, then immediately supersede them. With no
priors you now get a standard nine-question interview: nothing rendered from
documents that do not exist, nothing pre-filled, every field still an explicit
decision. Translation remains the upgrade path and is unchanged. A fleet where
only SOME safes carry mandates is still refused — a translation covering half a
fleet would present "what you have today" while inventing the rest.

**5. A G1 mandate can be ROLLED BACK from the owner page**, over its own
signing domain, returning every safe to its per-chain mandate in one action.
Per-safe mandate files were never deleted, so each safe resumes the mandate it
already had — check each with `get_context` before acting, since those mandates
may predate the G1 document.

It is **not, and will not be, an MCP tool.** Removing every global cap is a
loosening, and the agent must never perform one on itself; a confirmation
phrase is no gate when the agent is the one typing it. Three signing domains
now exist (per-chain activation, global activation, global deactivation) and no
signature is interchangeable across them — if activation and rollback shared a
domain, the signature that ADDS global caps would also REMOVE them. The
rollback message binds the document being removed by hash, so it authorizes one
version rather than standing indefinitely.

**6. `"none"` means no-limit for every optional global cap**, including
`max_group_leverage`. It previously stored the literal string there and the
document was refused for not being a ratio — a correct refusal for an answer
the interview had invited.

**7. G1 revisions number above the ACTIVE GLOBAL document.** A re-proposal
against an active G1 was numbered from the per-chain files only, landing at or
below the active version, and activation refused it as stale — permanently,
since every re-proposal computed the same number.

### Observability

**8. `simulate_action` carries `timings`**, decomposed into resolution /
simulation / policy / annotation, so the fork spin is separable from what
surrounds it. Both exits are instrumented, including the failed one — a slow
failure is exactly what a happy-path-only profile misses. Additive; nothing
reads it to decide anything.

**9. A bridge sim's `settlement` block names the tracker** — which SpokePool,
on which chain, will confirm arrival. "Tracked separately against destination
on-chain events" was true of the code and false of the deployment, and a reader
could not tell.

### Still true from rc.13, because adopters keep meeting them

- `[global.review]` is MANDATORY on a G1 document — stricter than per-chain.
- An INTERNAL BRIDGE does not consume `daily_deployment` under the global
  counter.

## v0.5.2-rc.13 — G1: one mandate, one denominator

### ⚠️ READ FIRST if you adopt G1

**1. `[global.review]` is MANDATORY on a G1 document.** Stricter than the
per-chain schema, which only requires it outside WALLED mode. A G1 document
governs safes across chains whose operating modes can differ *and can change
after signing*, so "is review required?" has no single answer at activation
time — and the conservative answer can never be the reason a guardrail is
missing. Activation refuses without it, naming the field.

**2. An INTERNAL BRIDGE does not consume `daily_deployment`.** Under the global
counter, a bridge whose destination is a safe the same mandate governs is not
deployment: the portfolio holds what it held, on a different chain. Counting it
would bill the same capital twice — once to move, once to deploy at the
destination — making a cross-chain rebalance cost double the identical local
one. Bridge risk stays bounded by `per_tx`, cadence, the lane's declared loss
cap, and the in-flight double-count disclosure. Excluded ops are named by id in
the global spend view; per-safe ledgers are never rewritten. A bridge OUT to a
chain the mandate does not govern is a real deployment and counts.

### G1 — the global mandate schema (opt-in)

A second mandate schema in which every percentage cap divides by **global NAV**
instead of one safe's. The per-chain schema keeps working unchanged; **with no
`<state>/mandates/global.toml`, nothing about your Kit changes.**

- **Why.** A chain holding 5% of global NAV with `max_position_concentration_pct
  = 20` capped every position there at 1% of the portfolio — an artifact of
  where capital sat, not a risk decision. And four Aave positions on four chains,
  each locally compliant, were 4× the intended venue exposure with no mandate
  able to see it.
- **New caps:** `max_protocol_concentration_pct` (Σ_chains max(0, deployment
  net) ÷ global NAV — each chain floored at zero BEFORE summing, so a net borrow
  on one chain never offsets supply on another), optional `max_group_leverage`
  (gross ÷ net per deployment), and a per-chain `max_nav_allocation_pct`.
- **Position concentration is measured at NET** (§2b): a position whose
  deployment has a debt sibling is measured at the group net. This is what fixes
  the live P0 where a health-factor-IMPROVING collateral deposit was denied
  because the inflated gross supply leg read as 150% of NAV.
- **Overlays may only TIGHTEN.** A loosening `[chains.<name>]` field refuses
  activation, naming the chain, the field and both values — including the
  non-obvious cases (flipping `deny_debt_positions` false under a global true;
  dropping an id from `denied_position_ids`).
- **A MIXED fleet refuses evaluation.** Some safes on G1 and some on per-chain
  means two incompatible risk statements against one portfolio. The refusal
  names which safe is on which schema and gives both ways out.
- **⚠️ ACTIVATION IS FILE-ONLY IN THIS RELEASE.** G1 is *evaluated* by the
  running Kit, but there is **no tool that proposes, translates or activates a
  G1 document** — nothing calls the activation, translation or signing paths
  yet. To adopt G1 today an operator must place a valid
  `<state>/mandates/global.toml` **by hand**. It is then hot-reloaded, validated,
  coverage-checked and enforced exactly as described above. Treat this as an
  advanced/manual path, not the supported migration.
- **Atomicity and the signing domain are BUILT, not yet reachable.** One
  document, one activation, one file — the schema flips in a single write and
  rolls back in a single removal; the registry's `activate_global` refuses a
  stale version and a document that would leave part of the fleet behind. A new
  EIP-191 domain binding the sorted safe set exists and is guarded (the
  per-chain domain is untouched, so existing activations stay valid and a
  signature can never be replayed across schemas). Both await the owner-flow
  wiring.
- **The per-chain → G1 translation is BUILT, not yet reachable.** It renders the
  **effective** value each cap replaces (`"20% of this safe (≈1% of global NAV
  today)"`) and structurally cannot yield values while any field is undecided.
  It is not yet called by any tool.
- **Every evaluation records its denominator**: the NAV basis
  (conservative / plain-disclosed / degraded-excluding-<safe>), both NAV
  readings, and each safe's NAV, block and age. A stale sibling is EXCLUDED,
  which tightens the denominator; exits and repays are never blocked by it.

### Latency — the 11 seconds explain themselves now

- **`execute_action` returns `timings`** — phase-level wall-clock in ms
  (`revalidation`, `gate`, `fork_execution`, `policy`, `accounting_refresh`)
  plus `total_ms` and `unaccounted_ms`. The total is MEASURED independently, not
  summed, so a gap between the parts and the whole is visible rather than
  definitionally zero. Read latency off the response; do not reach for a
  stopwatch. (`simulate_action` timings are NOT in this change — see the report.)
- **Receipt waits got up to 7 seconds faster on fast chains.** alloy defaults
  every non-local transport to a **7000ms** poll interval and the Kit never
  overrode it, so on Base (~2s blocks) a receipt sat available for up to 7s
  before `get_receipt()` noticed. Now half the chain's block time, floored at
  500ms: 1s on Base/Optimism/Arbitrum, 6s on mainnet. An UNKNOWN chain keeps the
  conservative cadence rather than guessing fast.
- **A mined revert now always states a reason.** The harvest re-called the
  transaction under a comment claiming "at the receipt block" — but with **no
  block pin and no gas limit**, an unbounded call at LATEST. That is the same
  non-equivalent-context defect already fixed on the preflight path: an
  out-of-gas revert replays fine with unlimited gas, and the agent got
  `status: reverted` with **no reason at all**. The replay is now like-for-like
  (the block it mined in, the gas it used), and BOTH outcomes are typed:
  - `revert_reason_unrecoverable` — the revert is real, only its reason could
    not be decoded, said plainly instead of returned empty;
  - `reverted_but_replay_succeeded` — an equivalent replay succeeding is
    information (state usually moved within the block), not silence.
  Both carry a remedy. **`execute_action` remains synchronous by contract:** it
  always blocks until confirmation, and there is no return-at-broadcast mode.
- **The shipped skills teach the fast path.** A routine action on a warm host is
  three calls: `get_swap_quote` → `simulate_action` → `execute_action`. Nothing
  before, nothing after — the execute result carries the receipt, decoded events
  and post-balances. `health_check` is for session start and diagnosis, not per
  action. The skill also says WHY the double-check ritual is retired: it was
  earned when tools returned silent nulls, and the typed-refusal surface is what
  retired it.

### Exposure is signed: debt counts negative

Stage 1 of the global mandate (G1). **Nothing new is enforced** — the caps that
will bind on these numbers are stage 2. What changed is what the Kit can SEE,
plus two sign defects that were live.

- **`get_portfolio safe="*"` changed shape.** It returned a bare ARRAY of
  per-safe docs; it now returns **`{"safes": [...], "global": {...}}`**. The
  per-safe documents inside `safes` are byte-identical to before — only the
  nesting is new. `global` carries the cross-safe NAV sum and the per-protocol
  cross-chain exposure. Single-safe calls are unchanged.
- **A NEGATIVE NAV no longer reads as a positive one.** The policy read path
  recovered NAV from the snapshot with `trim_start_matches('-')`, i.e. as its
  ABSOLUTE VALUE — so a safe whose NAV had gone to `-1.50` presented `+1.50` of
  risk budget to every percentage cap, loosening all of them at exactly the
  moment the portfolio was in its worst state. The sign now survives.
  - A **measured non-positive NAV denies increases** with the new rule
    `caps.concentration.nav_non_positive` — distinct from
    `concentration.unverifiable`, because "NAV is −4000" and "we could not read
    NAV" call for different remedies.
  - **Exits, repays and de-risking are unaffected.** Value caps have always
    applied to deployments only; that asymmetry is what keeps a safe from being
    trapped in a hole it cannot climb out of.
- **Increasing a DEBT position no longer consumes concentration budget.** The
  numerator was the unsigned post-action position value regardless of `is_debt`,
  so growing a borrow was charged as if it were a deposit — the opposite of what
  it does to net exposure. A borrow is still governed by per-tx, daily
  deployment, pricing, cadence, staleness, the WALLED matrix and
  `deny_debt_positions`; concentration alone is exempt, and the exemption appears
  in `rules_evaluated` as `caps.concentration.debt_exempt` rather than being a
  silent skip. **This loosens exactly one case and tightens nothing.**
  - Not yet changed: a CREDIT position inside a loop is still measured gross, so
    a loop can still over-block. The group-net numerator lands with the G1 caps.
- **Positions carry their exposure and their venue.** Each `PositionEntry` gains
  **`exposure_raw`** (signed raw units — credit positive, debt negative; absent
  when the position has no accounting-currency value, which is NOT zero) and
  **`protocol`** (from the rootfile action; absent, never guessed, when no action
  declares the position). Both are persisted, so netting is computable from a
  snapshot without a chain read. `value` and `is_debt` keep their exact prior
  meaning.
- **New `exposure_groups` on every portfolio doc**: per `(protocol, chain)`
  deployment, `gross_credit` / `gross_debt` / `net` / `net_floored`, plus
  `leverage` (gross ÷ net) as disclosure. **Supply 10, borrow 5, re-supply the 5
  ⇒ net 10, not 15.** A group with any unvalued member reports
  `net: "unverifiable"` and names the member — an understated net must never look
  like a measured one.
- **Cross-chain exposure never nets across chains.** `global.protocols` is
  `Σ_chains max(0, deployment_net)`: each chain floored at zero FIRST, then
  summed, so a net borrow on one chain cannot cancel real supply on another. The
  negative net stays visible per deployment.
- **The global NAV states what it could not verify.** Safes accounting in
  different currencies ⇒ no sum at all (with the reason), never a silent unit
  mix. A safe that failed to read ⇒ the global NAV is `unverifiable`, per-safe
  figures unaffected.
- **In-flight bridge value is bounded against double counting.** Funds mid-bridge
  are credited to the SENDING safe's NAV until the op goes terminal, so once they
  land in a destination safe that is also in the sum, the same money can appear
  twice. `global.nav.conservative` excludes that exposure and
  `in_flight_double_count_risk` names the ops. Use `fresh=true` for a bounded
  figure — a cache-served doc cannot price in-flight sends and says so.
- Portfolio docs now carry `nav.decimals`, and the per-doc size budget moved from
  4KB to 4.5KB to fit the above (measured: 3416 → 4108 bytes for ten positions).

## v0.5.2-rc.12 — the gate checks YOUR lane, and says whose gap it is

- **`preview_action` answered `{"result": null}` for every real action, and now
  does not.** `state_bitmap` was a `u128`; `serde_json::Value` has no u128 arm, so
  serializing any bitmap above `u64::MAX` failed — and **every** weiroll bitmap is
  above it, because the flags live in the high bits. `Service::stamped` swallowed
  the error into a null, producing a well-formed answer that said nothing was
  wrong. **Not an rc.11 regression:** the `u128` dates to the epic-0 baseline and
  the silent null to 2026-07-08, so every release since `v0.1.0-rc.1` shipped it.
  - `state_bitmap` is now a **decimal string** (as `position_id` and `group_id`
    already were, for the same reason). No consumer can have depended on the number
    form — it was never emitted.
  - A tool that cannot serialize its answer now **says so**:
    `{"error": "response_not_serializable", …}` with no `result` key.
  - Writes were never blocked by this: `simulate_action`/`execute_action` build
    through `build_call` and never serialize the preview.

- **A bridge transfer is no longer refused because a DIFFERENT lane of the same
  package has an unmet requirement.** A WETH mainnet→Base Across send with its own
  lane fully satisfied — and a successful exact-lane fork simulation — was refused
  at `execute_action` because the package's WBTC→cbBTC lane has an unmet
  `encoder_route` that only Makina can register. Declared bridge requirements were
  matched by **bridgeId alone**; they are now matched by **lane** (bridgeId +
  input token + destination chain).
- **Out-of-lane requirements are reported, not silently dropped.**
  `simulate_action`'s `setup_gaps` gains **`dormant_lanes`** — the declared
  requirements belonging to lanes this call does not use, each with its lane and
  its `who`. They are not probed and never blocking. `setup_gaps` also gains
  `gate_will_block`, so an advisory note is distinguishable from a refusal.
- **A lane the manifest does not identify still blocks.** If a bridge section
  carries no `token`, nothing can prove its requirements are irrelevant, so they
  keep gating — the requirement label says `<unknown token>` rather than hiding it.
- **A setup refusal no longer claims the transaction "would revert on-chain".**
  It says NOTHING WAS SENT and states explicitly that it makes no claim about
  execution. A gate refusal and a predicted revert are different claims.
- **A refusal names whose gap it is.** New payload fields **`gap_owners`** and
  **`owner_actionable`**; each blocking gap in the summary carries its own owner.
  A `makina`/`curator`/`provider` requirement is never presented as something the
  Safe owner can remediate — the operations ledger now says "NOT the operator's to
  fix" instead of handing over an unusable remedy.
- **The OWNER-APPROVAL path now gates too.** It previously reached the send with no
  precondition check at all, while the agent path was over-blocking. A review
  window is minutes to hours and these facts move by transaction; an approved
  action whose preconditions have since broken is refused (`ReviewRefused`) rather
  than sent.
- **Verification got much cheaper, and now reports its own cost.**
  `verify_setup` returns **`verification_cost`** — probes, waves, concurrency,
  duration, and declared-requirements per package. Probes run in bounded
  concurrent waves (8) instead of strictly sequentially, identical declared probes
  across packages run once, and satisfied checks are cached for 90s within a
  session.
  - **A MISSING check is never cached.** Fix a gap in the Safe UI and the next
    action sees it immediately. Satisfied entries are dropped whenever the Kit
    executes anything, and `verify_setup` bypasses the cache entirely.
- **Agent guidance, now in the tool description:** **do not run `verify_setup`
  before every action.** `execute_action` self-gates on exactly the requirements
  its own call needs. `verify_setup` is for onboarding, for after a setup batch,
  and for troubleshooting a refusal.

## v0.5.2-rc.11 — gas is budgeted, and a starved call says so

- **The execution preflight could starve nested calls of gas and misreport it as
  state-dependence, discarding the evidence.** Gas is now estimated fresh with a
  margin, applied identically to the preflight and the broadcast, and
  out-of-gas is its own diagnosis with the trace preserved.
- **What was wrong.** The mined-fork preflight sent NO gas limit (Anvil
  auto-estimated), and the live send set none either, so alloy's filler used a
  raw `eth_estimateGas` with **no margin**. EIP-150 forwards at most 63/64 of a
  frame's gas, so a limit that merely covers the total starves the DEEPEST call
  in a module→Safe→router→token chain. A live Base swap mined at limit 1,139,794
  / used 1,122,697 and still failed, with output ABOVE the signed minimum — **no
  slippage rail would ever have caught it.**
- **One policy, both surfaces:** a fresh `eth_estimateGas` against the exact
  final call × **20%**. The preflight sends that limit and `execute_action` signs
  the SAME number, so the transaction that was proven and the transaction that is
  broadcast carry the same budget. Where they cannot (Tenderly backend, or a fork
  estimate that failed), a fresh live estimate is taken and said so.
- **`simulate_action` now returns `gas_budget`** — `{estimate, limit, margin_bps,
  source}`. Read it, not `gas_estimate`: `gas_estimate` is the MEASUREMENT
  (receipt `gas_used`) and is the number the old policy was built from. On a real
  mainnet Aave supply the measurement is 238,083 and a fresh estimate is 272,280;
  the measurement and even measurement+5% both **fail** on a nested frame.
- **`execute_action` results carry `gas`** — the limit signed, its source
  (`fork_preflight` | `live` | `live_exceeded_preflight`), both budgets, and any
  divergence between the preflight and live contexts.
- **A nested out-of-gas is `fork_out_of_gas`, not `fork_execution_reverted`,** and
  names the frame that starved (address, depth, call chain, gas it was given). If
  you were treating `fork_execution_reverted` as "the action is wrong", that
  reading was sometimes false; it now excludes gas.
- **"State-dependent failure" now has to be earned.** The replay behind that claim
  used an UNBOUNDED `eth_call` at the post-failure head — it succeeded *because*
  it was unbounded. The replay is now like-for-like: same gas limit, at the parent
  block. The claim states the controls it was made under.
- **A failed preflight preserves its evidence** in `error.details.preflight_evidence`
  and in the operation row: tx hash, the gas limit used, receipt, block, and the
  terminal trace frame. The fork snapshot is reverted immediately after a
  preflight, and everything not carried out was destroyed — which is why a
  production failure could not be reconstructed at all.
- **New refusal:** if `eth_estimateGas` fails at broadcast time and no preflight
  budget exists, the send is refused with "NOTHING WAS SENT" rather than
  attempted. Previously the filler's estimate error surfaced as a lost-response
  error and was recorded `send_unconfirmed` — "we do not know" about a transaction
  that never left.

### also in rc.11 — a swapper remedy is read off the module, not guessed
- **`swapper_not_configured` no longer suggests a conventional swapperId.** It
  scans the module's registered ids and names the one that actually holds the
  quoted router. When the router is already registered, the whole fix is one
  LOCAL config line and **no registration calldata is offered at all** —
  following the old remedy against a live mainnet Safe (Kyber already at id
  1, remedy said `kyber = 2`) would have registered the same router twice and
  left config and chain divergent permanently.
  - The payload's `suggested_id` is now **`swapper_id`**, and a new
    `router_registration` field says which of three things the chain established:
    `already_registered`, `not_registered_in_scanned_ids`, `scan_unverified`.
  - `set_targets_calldata` is **absent** when the router is already registered.
    Do not synthesize one.
  - When the scan itself failed, the remedy is an ORDERED procedure — read
    `getSwapperTargets` first, register only if nothing is there. A failed read
    is not permission to register.
  - There is no conventional id: Kyber's router is registered under **id 1 on
    mainnet and id 0 on Base** on the same operator's two Safes [M 2026-08-02].
- **`verify_setup` now checks the LOCAL adapter→swapperId mapping** for every
  swapper an installed package declares (`swapper_mapping:<id>`). A machine could
  previously pass setup fully green and then fail its first swap, which is what
  happened to a live mainnet Safe. The fix is rendered as **config lines,
  not a transaction** (`where: config.toml`, `safe_transaction_needed: false`),
  with the id read off the module.
  - The property is the **router**, not the declared id. `kyber = 0` on Base
    satisfies a manifest declaring id 1 — the module accepts any id whose targets
    match the quoted router.
  - An unreadable id makes this `unverified`, never `missing`.
  - `generate_onboarding_batch` notes it as a config gap and says explicitly that
    no Safe transaction in the batch can fix it.

## v0.5.2-rc.10 — CCTP burns claim themselves, and a stuck one is loud
- **The CCTP claim executor is live.** A self-claim burn no longer needs a human:
  the poller polls Circle for the attestation, checks `usedNonces` on the
  destination, and submits `receiveMessage` from the operator EOA. This is the
  first unattended signing path in the Kit, and it is scoped to exactly that one
  call — it takes no target, no calldata and no amount from any caller.
- **Settlement is the destination `MintAndWithdraw` and nothing else.** A
  submitted claim is recorded (`claim_tx`) but is NOT settlement. Circle's
  attestation service is consulted only for the claim bytes; it never decides.
- **The read-only build cannot claim, by type.** Not a runtime check: the signer
  parameter is uninhabited without the `write` feature and the submitter module
  does not exist there.
- **Burns are discovered from CHAIN EVENTS at boot, not only from ledger rows.** A
  burn sent by an older build, or lost to a crash between broadcast and row-write,
  is now found by scanning the module's `DepositForBurn` and recorded
  retroactively. **The escalation clock is anchored to the burn block**, so a burn
  that has been stuck for days is loud the first time it is seen.
  - First scan without a cursor is **bounded to ~7 days** of blocks and logs that
    it is. An older burn unknown to the ledger is not discovered automatically.
- **An unclaimed burn appears in `health_check` as `unclaimed_cctp_burns`** —
  separate from `incomplete_operations`, because funds have LEFT and not arrived.
  When Circle has attested, the entry carries `remedy.to` and `remedy.data`: the
  full calldata. `receiveMessage` is permissionless and the recipient is fixed in
  Circle's signed message, so **any funded address can submit it** and the funds
  can only reach the Safe. Relay it verbatim.
- **`forwardState: FAILED` / `INSUFFICIENT_FEE` is NOT a failure** and the Kit now
  says so. On a self-claim the forwarder cannot be paid — that is what `maxFee = 0`
  means — so Circle reporting it declined is the 1:1 path working. Do not relay the
  raw status.
- **Escalation threshold is measured, not assumed:** ~92 minutes, being 4× the
  1,378s attestation time observed on the first production burn (Base→mainnet,
  Standard). It was previously derived from a poll-timeout constant.
- **The bridge ledger now records the RESOLVED recipient.** It recorded the
  caller's original order, so `recipient` was empty whenever the default was used —
  which made CCTP settlement matching fall back to a heuristic. New rows carry the
  fact; `settled_by` says which path matched (`recipient` or `sole_mint`).
- **New doc: `docs/BRIDGING.md`** — the path decision table, how settlement is
  decided, the status runbook, loss caps, and failure modes. Read it before
  choosing a bridge. The `min_output_amount` schema description now states that it
  alone selects the CCTP path, and warns that bridge costs are FLAT so the rate
  explodes at small size (525 bps on a 15 USDC Base→mainnet forward).

## v0.5.2-rc.9 — an explicit loss-cap override is a REQUEST
- **`bridge_loss_cap_bps` now emits a call whenever the requested value differs
  from what the module currently holds** — including when the requirement's own
  check already PASSES. Before this, everything in the batch was diff-driven, so
  an override against a cap already sitting at a nonzero value was silently
  dropped and the tool answered `no batchable calls`. If you asked for a cap and
  got "nothing to do" on rc.8 or earlier, the request was discarded, not applied.
- **Asking for the value already on-chain emits nothing, and says so.** The
  no-op case is now a note naming the current value, not silence.
- **An unreadable current cap no longer vetoes the instruction.** The call is
  emitted with a note saying the effect is UNKNOWN, because `setMaxBridgeLossBps`
  is idempotent and refusing would leave you unable to set your own cap.
- **The field is now discoverable in the tool schema.** It was always accepted,
  but described via `patternProperties` with `additionalProperties: false` — the
  shape schemars emits for a map with a non-string key — which reads to an agent
  as "an object that accepts nothing", and which a strict validator rejects
  outright. It is now a plain string→integer object.
- **A bare scalar is REFUSED, deliberately, with the shape and an example.**
  `bridge_loss_cap_bps: 500` does not mean "every bridge": one risk number spread
  across Across, LayerZero and CCTP is a position you did not choose. Pass
  `{"1": 500}`. Unknown bridgeIds and non-integer bps are refused the same way.

## v0.5.2-rc.8 — the onboarding batch applies in ONE pass, and the cap is prefilled
The 0.5.2 series shipped rc.4→rc.7 with no entries here. A host agent had to
infer release behavior from live output, and did. Backfilled
below; this section is now part of cutting a release.

- **`generate_onboarding_batch` emits each distinct call ONCE.** Two bridges to
  the same destination derived the same recipient, so the batch contained
  `addRecipient` twice; the second reverted `recipient_already_whitelisted`, and
  because a reverting call REFUSES the whole artifact, generation withheld
  everything. Base failed at call #5, mainnet at #8. If you saw
  `generation FAILED — onboarding call #N … reverts on a fork`, that was this.
  Dedupe is now a property of the batch (keyed on target + signature + args),
  not of whichever producer filled it, and a collapse is disclosed in `notes`.
- **A duplicate recipient is no longer two requirements.** `verify_setup` listed
  `bridge_recipient:1:<chain>:<addr>` and `bridge_recipient:3:<chain>:<addr>`
  for one whitelisting. `addRecipient`/`isWhitelistedRecipient` take no bridge
  id, so there is one requirement per destination and you now see one line. The
  bridge id in the label is provenance only — do not key on it.
- **The curator-suggested loss cap now reaches the batch on the REAL path.** The
  cap requirement arrives from a package manifest, and the prefill was wired only
  to the `[machines.*.bridge_intents]`-derived variant — so with packages
  installed and no bridge_intents (the normal case) the batch emitted **zero**
  `setMaxBridgeLossBps` calls and `verify_setup` said "the manifest supplies no
  set-call". Both paths now produce the same call. With starter-kit 0.7.1
  installed you should see `setMaxBridgeLossBps(1, 3)` and
  `setMaxBridgeLossBps(3, 1)` per chain.
- **`verify_setup` shows the RATIFICATION path for a suggested value.** It used
  to render "the manifest supplies no set-call — coordinate with the safe_owner",
  which named the reader as the person to coordinate with and hid the feature.
  It now states the bps, the `min_amount` floor and that smaller transfers are
  REFUSED, that the batch prefills it and your signature ratifies it, and the two
  ways to override (edit in the Tx Builder, or pass `bridge_loss_cap_bps`).
  `fix.params` carries `suggested`, `ratification` and standalone `tx_builder`
  calldata.

## v0.5.2-rc.7 — the batch is decisive: typed reverts, derived recipients, dedupe
- **A revert is DECODED before it is interpreted.** A probe that could not
  establish a fact (`Err`) is no longer conflated with one that established
  absence (`Ok(None)`). Absence and "could not tell" are reported differently
  everywhere a probe reports absence.
- **Recipients are derived at setup time**, by the same rule the send path
  documents (explicit `bridge_intents` > the dest-chain machine's Safe > this
  Safe). Before this, a safe with no `bridge_intents` got no recipient check at
  all and the batch emitted no `addRecipient` — `verify_setup` was silent about a
  requirement that reverts at send time.
- **Identical rendered instructions collapse.** Three bridge lanes on one
  bridgeId are three requirements and one Safe-app action; the instruction list
  printed it three times, which reads as three things to do. The `checks` array
  still carries every requirement.
- **A rejected rootfile can no longer be loaded.** A file whose name carries
  `.rejected.` is refused by the local rootfile reader.

## v0.5.2-rc.6 — the loss cap acquires a source, and the helper address was wrong
- **`bridge_loss_cap` is no longer omitted for lack of a source.** A signed
  manifest may carry a curator `suggested` block (bps + `min_amount` +
  rationale); the batch prefills it and the OWNER ratifies it by signing. The Kit
  still invents nothing — with no suggestion the call is omitted with a note, as
  before. `bridge_loss_cap_bps` on `generate_onboarding_batch` is an explicit
  owner override and is labelled as the owner's decision, never as the curator's.
- **Caps reconcile to one value per bridgeId, taking the WIDEST suggestion.** The
  module holds one cap per bridge while suggestions are per (lane, token); taking
  the tightest would refuse a lane the curator called workable.
- **A `min_amount` floor is a wall you must be told about.** A bps cap is a rate
  and bridge costs are largely flat, so below the floor the module REFUSES the
  transfer. Every rendering of a cap now carries the floor and the remedy.
- **`compose_root`'s chain-1 caliber helper default was the BASE address**
  (`0x6b09a220…`), which has no code on mainnet. Corrected to
  `0x6E2ED2f4…`, and helper defaults are now checked for code on the chain they
  are declared for. A composition built on the old default against mainnet was
  pointing at an empty address.

## v0.5.2-rc.5 — route diffs are complete; bridge encoders live on the REGISTRY
- **A route diff reports EVERY difference, not the first one found.** When
  routing differed, the diagnostic named the declared tolerances and the on-chain
  aggregators but omitted the on-chain TOLERANCES — so a two-dimension mismatch
  read as one. On-chain tolerances are now read even when routing differs; a
  failed read is fatal only when it is the read that would DECIDE.
- **Requirements are scoped to the INTENDED composition, not the current root.**
  Scoping to the current root meant a freshly installed package got no routes,
  while `compose_root` needed those routes live to verify accounting against
  positions not yet in the root. Installing a package is now the statement of
  intent. This is why a fresh install stopped reporting zero requirements.
- **`getBridgeEncoder` is on the bridge REGISTRY, not on the module.** Any
  reasoning that read it off the module was wrong. Bridge ids, measured on both
  chains: **1 = Across, 2 = LayerZero, 3 = CCTP v2.**

## v0.5.2-rc.4 — declared routes are decided by CONFORMANCE, never by the manifest check
- **`isFeedRouteRegistered` is no longer a fast path for a declared route.** The
  manifest's own `check` answers "is ANY route registered?", which reported a
  route registered at the wrong aggregator or the wrong staleness tolerance as
  satisfied. A declared route is now decided by comparing the declared set-call
  against on-chain state, and nothing short-circuits that. Mainnet's batch went
  from 1 call to 4 on unchanged chain state — the three extra calls were always
  needed.
- **A fork verdict states its DENOMINATOR.** "all 1 call(s) succeed" was true of
  a batch that left three misconfigured routes untouched and read as an
  all-clear. Verdicts now say how many requirements the batch covers and how many
  it does not address, and that the verdict is about the batch, not the safe.

## v0.5.0-rc.2 — curator feeds may say "I don't know how old this is"
- curator server 0.5.0 made feed `as_of` **nullable** and added a sibling
  **`fresh`** boolean, both inside the signature. `as_of` was a required
  String in the Kit's strict core parse, so `as_of: null` failed and
  DISCARDED the whole position — every payload from a curator mid source
  outage would have vanished. Both fields now parse; neither is required.
- **`fresh` means "the age is KNOWN", not "the age is small."** A verified
  but legitimately older row (swap-sum venues) is `fresh: true` with an old
  `as_of` and is NOT flagged stale on age alone. A payload with `fresh`
  absent (a pre-0.5.0 curator) keeps the old age-based warning.
- `as_of: null` / `fresh: false` now produces an explicit `item_age_unknown`
  finding and `age_known: false` in `get_market_context`. The server stopped
  fabricating serving-time as the data age; the Kit must not fill that gap by
  staying silent. **The data's vintage is unknown — `risk_status` is still
  signed and still binding.**
- Unchanged, deliberately: the mandate STALENESS rail still measures from the
  Kit's own last successful poll, not from `as_of`. Those are different
  quantities — "how stale is our copy of the curator's opinion" versus "how
  old was the data when they served it" — and a null `as_of` must not be
  reported through a rail that answers the other question.

## v0.5.0-rc.1 — go-live hardening: every audit BLOCKER closed
The 2026-07-26 code audit's ten blockers, plus the two changes that were
staged as rc.21 and never tagged (folded in as `###` sections below).

**Wrong-Safe execution (B1).** The five WRITE tools never got rc.18's `safe`
rename: `safe:` was silently DROPPED by serde and the call fell through to
the default-context Safe. `execute_action(safe: "mainnet_safe", …)` signed and
broadcast against whichever Safe happened to be default, on whichever chain,
with no error. All write tools now take `safe` and REFUSE a stale `machine`
key. **If you were passing `machine` to a write tool and it "worked", it was
not acting on the Safe you named — check your operation history.**

**Guards that silently stopped existing (B2, B6).**
- A mandate cap or review threshold that does not parse at the safe's REAL
  accounting decimals now DENIES every action (`mandate.unparseable_cap`,
  `mandate.unparseable_review_threshold`) instead of vanishing. Caps are
  validated at a nominal 18 decimals, so `"2000.1234567"` activated fine and
  then ceased to exist on a 6-decimal USDC safe — action Allowed, no cap.
- A package feed that GOVERNS a position and has never reported is now L2
  (maximally stale), regardless of `require_market_data`. Restarting with the
  curator's endpoint down used to skip the entire staleness block. Positions
  no package declares are unaffected.

**Reliability (B3, B4, B5).**
- Owner-APPROVED executions now write an operations row. Every
  above-threshold action — the ones the review rail exists for — was
  invisible to `list_incomplete_operations` and unreachable by reconcile.
- A `pending` row with the tx hash is written at broadcast, not up to 120s
  later after the receipt wait, so a crash in that window is recoverable.
- A lost `send_transaction` response is recorded `pending` /
  `send_response_lost` — NOT a terminal "did not happen". The outcome is
  unknown; check the operator's recent transactions before retrying.
- Mainnet execution REFUSES on a chain whose warm fork has taken dev
  executions: that fork stops re-anchoring and is the default facts-sim
  backend, so mainnet policy was being evaluated against dev state. Restart,
  set `dev_rpc_urls.<chain>`, or configure `[tenderly]`.

**The watchdog stops lying (B7).** Its heartbeat was unconditional, so a
watchdog whose RPC had been dead for a week reported alive. `health_check`
now reports `ok | failing | stale | never_beat` per service, with
`consecutive_failures` and `last_error`. The trip webhook is bounded (10s)
and off the poll path — an unreachable webhook host used to wedge the
watchdog at the moment it tripped.

**Config and install (B9, B8).** The documented template boots on both build
variants (the retired-surface guard scanned raw text and matched its own
explanatory COMMENT; `[signer]` shipped uncommented). NEW: `makinax-mcp
init`, `owner-url`, `--help`. Config errors name the file. One canonical repo
slug, guard-tested; the Homebrew formulas track the crate version and are
generated by `sync-tap.sh` from a published release's SHA256SUMS. **The tap
still carries the pre-rebrand formula — `brew install makinahq/tap/…` does
not resolve until it is synced; use the release tarball (README).**

**Secrets (B10).** Keyed RPC URLs (Tenderly/Alchemy/…) no longer reach the
agent in error payloads or the fork spawn log; host and shape survive so
errors stay diagnosable. `keystore-create` refuses to overwrite an existing
keystore and writes 0600. Anvil's `--fork-url` argv exposure remains, and is
documented in place rather than claimed fixed.

### audit_package is fast by default; deep is opt-in
- `audit_package` now runs a **standard** tier by default: manifest hygiene,
  venue IDENTITY (code present, `vault.asset()` == the declared asset), feed
  health vs declaration, machine fit, and `accountForPosition` — roughly
  three chain reads per position instead of ten-plus. `depth: "deep"` adds
  the venue view-function heuristics (previews, limits, TVL, version lens)
  and probes every declared runtime requirement on-chain.
- **The audit checks CLAIMS; the setup fork test checks OPERABILITY.** The
  fork test opens and closes every position against real bytecode, and that
  outranks any view-function heuristic. A reverting `previewDeposit` is now
  a **warning** (`preview_reverts`), never claim-false: the Clearstar Morpho
  vault whose previews revert took a 20 USDC deposit and returned it on a
  fork, and the old Hard grade blocked install of a working package.
- Skipped checks are listed per layer as `not_run`, carry the exact way to
  run them, and force the verdict to `partially_verified`. `not_run` is not
  `unverified` and neither is clean: "we did not look" ≠ "we looked and
  could not tell" ≠ "verified".
- `install_package` runs the standard tier and blocks only on unambiguous
  claim-false issues (dead address, asset mismatch, bad signature, unknown
  instruction key). Pass `deep_audit: true` for the full sweep before
  installing something you have never installed before.
- HOST AGENTS: a `verdict` of `partially_verified` on a standard audit is
  EXPECTED, not a problem to escalate — read `not_run` before deciding
  whether the deeper sweep is worth the RPC budget.

### write tools take `safe`; the shipped config template boots (B1, B9 in detail)
- **THE FIX (wrong-Safe execution):** the five WRITE tools
  (`simulate_action`, `get_swap_quote`, `get_interview_spec`,
  `propose_mandate`, `execute_action`) never got rc.18's `safe` rename. A
  `safe:` argument was silently DROPPED by serde and the call fell through to
  the default-context Safe — so on a multi-Safe fleet `execute_action(safe:
  "mainnet_safe", …)` signed and broadcast against whichever Safe happened to
  be default, on whichever chain, with no error. All five now take `safe` and
  REFUSE a stale `machine` key loudly, as rc.18 promised. `set_context` too.
- HOST AGENTS: if you were passing `machine` to a write tool and it "worked",
  it was NOT acting on the Safe you named. Re-read any note that says
  otherwise, and check your operation history for actions on the wrong Safe.
- The documented config template boots again, on both build variants. The
  retired-surface guard scanned RAW TEXT, so it matched the comment in
  `example.config.toml` that explains `data_feed` is retired; it now reads the
  PARSED document and names the offending safe. The template's `[signer]`
  block is commented out (uncommented, it made read-only builds refuse).
- NEW `makinax-mcp init [--path P] [--force]` writes a minimal config that
  actually loads; `makinax-mcp owner-url` prints the owner page URL WITH its
  bearer token (it only ever reached a stderr the MCP host swallows);
  `makinax-mcp --help` lists every subcommand instead of falling through to a
  silent stdio server that looked like a hang.
- Config errors name the FILE, and a missing config points at `init`.
- Docs corrected where they were actively false: legacy `[machines.*]`/
  `machine`/legacy paths are hard refusals (not deprecation warnings),
  `deposit_open:false` is advisory (not fail-fast), the state dir is
  `~/.makinax`, and `list_machines` is `list_safes`.

## v0.4.0-rc.20 — a vault share is never gated on a direct oracle route
- **THE FIX (live Clearstar block):** the execute-time preflight no longer
  demands a direct feed route for an instruction-valued POSITION token. It
  kept its own copy of the feed-route rule and added `position_tokens` to
  it, so a Morpho vault deposit that simulated `allow` (curator `normal`,
  loss matrix pass, exact 20.000000 USDC outflow) and executed on a fork of
  the same block was refused `setup_incomplete: no price feed route for
  <vault share>`. Only AFFECTED/underlying tokens require a direct route;
  the share is valued through its accounting instruction. The gate now uses
  THE shared predicate — the same one `verify_setup` and migration
  post-state use.
- **Do NOT register that route to "fix" it.** A direct oracle route on an
  instruction-valued share risks double-counting the position. If your
  version still refuses, upgrade rather than sign.
- A package-DECLARED `feed_route` targeting the package's own vault share
  no longer HARD-blocks execution either: it is still reported (with the
  SUSPECT fix, so you can raise it with the curator) but the Kit will not
  refuse to act until you sign the very route it warns you not to sign.
  The on-chain revert stays the backstop, exactly as for `unverified`.
- `audit_package`: a node-side RPC failure is no longer reported as a
  bricked venue. Only an actual EVM revert (returndata, code 3, or a
  revert-shaped message) counts against a claim; call timeouts, gas caps,
  rate limits and pruned state land in `unverified` **with the node's real
  error text**. Gas-heavy probes on a big Morpho vault
  (`previewDeposit`/`previewRedeem`/`totalAssets`, the three that walk the
  market queue) were being reported as `venue_bricked` Hard issues on free
  public RPCs — a false claim-false that blocked install of a working
  package. `unverified` still is not clean: re-run against a better RPC.

## v0.4.0-rc.19 — feed-less packages: local oracle prices, no curator feed
- A package with `feed: none` (the Starter Kit) never demands a curator
  feed — at position OR machine level. Machine-level scope used to fall to
  `Ungoverned` for a feed-less package with positions, so
  `require_market_data` could gate swaps on a feed that does not exist;
  it now resolves to the on-chain-oracle-route exemption.
- NEW `get_package_prices(safe)`: ADVISORY prices read locally from the
  oracle routes the installed packages DECLARE (each `feed_route`'s
  `setFeedRoute` gives token → Chainlink aggregator → heartbeat; the Kit
  calls `latestRoundData` over its own RPC). Each entry is
  `fresh | stale` (age vs the route's declared heartbeat) `| unverified`
  (the read failed — never a guessed number). **NOT valuation:** NAV,
  position values and exit sizing come from the caliber's on-chain oracle
  route (`get_oracle_price`/`get_portfolio`) and stay authoritative.
- A package whose feed endpoint the curator authoritatively does NOT serve
  (404 / `unknown_package`) **and which never served data** degrades to
  feed-less: its positions fall back to their on-chain routes instead of
  being permanently stale behind a feed that does not exist, with a loud
  warning in `get_market_context`. A feed that HAS served and then fails
  keeps governing and keeps its staleness clock running — an outage must
  never silently drop risk governance.
- There is no `kind: "prices"` curator feed and no
  `makina-data-feed/1/prices` domain: the free-tier price feed was
  cancelled; prices are the Kit's own local read.

## v0.4.0-rc.18 — legacy surfaces REMOVED (packages are the only feed)
- **THE FIX (live Clearstar block):** the standalone `[safes.<n>.data_feed]`
  is gone. It was modelled as an implicit `__legacy__` package that governed
  EVERY rootfile position while serving none of them — so a feed that had
  no data for a position still voted `caution` on it, won
  most-conservative-wins, and blocked deposits the governing package feed
  had rated `normal`. Now only a package that DECLARES a position may vote
  on it; a position no package covers is ungoverned and gets no feed
  opinion. Curator data comes from `install_package`, full stop.
- Retired surfaces are REFUSED at load with their remediation, never
  quietly tolerated: `[machines.<n>]` (rename to `[safes.<n>]`), any
  `data_feed` block (delete it; install the package), and the retired
  pre-rebrand state dir when it still holds keys/mandates/packages/
  migrations and `~/.makinax` does not (prints the exact `mv`). The legacy
  config path is no longer searched.
- Vocabulary is canonical-only on the MCP surface: tool args take `safe`
  (a stale `machine` key is now a LOUD unknown-field error naming `safe` —
  never a silent fall-through to the default safe), and results carry
  `safe`/`safe_source` only. `refresh_state` reports the changed section as
  `safes`.
- HOST AGENTS: update any call or note that still passes/reads `machine`.

## v0.4.0-rc.17 — unified package setup: one signing session per chain
- `compose_root` now assembles ONE combined owner batch per chain: the
  safe's MISSING runtime-requirement set-calls first (suspect
  gating applies; `who:"makina"` asks surface under
  `omitted_or_coordination`, never inside the signable batch), then
  `setAllowedInstrRoot` LAST — whole-batch fork-simulated as the Safe.
  Opt out with `include_requirements=false`.
- NEW deep fork-test after the batch applies: every NEW position must
  OPEN (input token dealt to the fork Safe — no real funds) and CLOSE;
  a revert REFUSES the artifact without `accept_inoperable` (don't
  authorize a position you can't operate). EXISTING positions get a
  nominal exit test — a revert is a WARNING naming the venue condition
  (e.g. maxWithdraw=0), surfaced at SETUP-time, never a block and never
  a silent pass. Fork-infra = "could not test", never a false pass.
- The result carries a `mandate` block (packages' recommended mandates +
  the standing rule): the mandate is ALWAYS human-reviewed — diff via
  get_interview_spec, propose_mandate, owner signs; NEVER auto-adopted.
- HOST AGENTS: "install package X on safe S" is now a one-instruction
  flow (see the onboarding skill): human touchpoints are install
  consent, one Safe batch per chain, optionally one mandate signature,
  and reviewing operability warnings. Everything else is background.

## v0.4.0-rc.16 — prebuilt-only upgrades: `self-update`, never compile
- NEW upgrade path, and the ONLY sanctioned one for hosts: `self_update`
  (MCP tool) / `makinax-mcp self-update [--tag vX] [--rollback]` —
  downloads the prebuilt artifact for this host's triple, VERIFIES the
  checksum (mismatch = hard abort), verifies the staged binary's version,
  swaps atomically keeping `*.prev` for one-command rollback, restarts
  services (MCP last — your connection may drop; reconnect and
  health_check). Idempotent on the same tag.
- HOST AGENTS: to upgrade you make ONE tool call. NEVER `cargo build` /
  `cargo install` on a running host, never hand-orchestrate
  download/checksum/swap/restart — building on the appliance caused the
  60 GB `target/` / 15-min-upgrade incident. Artifact not published yet =
  retry message, never a source fallback.
- `makinax-mcp doctor --disk [--clean]` reports stale cargo build caches
  + rollback binaries; `--clean` removes ONLY build caches (CACHEDIR.TAG-
  marked) — never keys/config/registry/migrations, never `*.prev`.
- Prebuilt (brew / self-update) is the documented default; source builds
  are contributors-only.

## v0.4.0-rc.15 — compose_root: curator-attributed tag preflight
- A signed manifest carrying a tag the transpiler will reject (the live
  case: a bare package slug where `tag:action` grammar is required) now
  fails compose_root's PREFLIGHT with a curator-attributed message naming
  every offending (package, position, tag) triple in one error, plus the
  remediation ("the curator must re-emit — the Kit transpiles the signed
  manifest verbatim and will not alter it") — never the raw context-free
  transpiler string. Tags are never stripped, rewritten or normalized.
  The grammar lives in one `valid_tag()` helper mirroring the pinned
  transpiler's parser, which stays authoritative.

## v0.4.0-rc.14 — feed-parse honesty: real errors + advisory degradation
- Feed-parse failures now report the REAL serde error (field name + type
  detail) — the hardcoded "(risk_status is required)" cause sent everyone
  chasing a nonexistent bug for a round-trip while the actual failure was
  a pro-only advisory sub-shape. Codebase rule: a parse/validation message
  carries the real error; never assert a cause the code didn't check.
- Advisory nested fields (apr, tvl, capacity, liquidity, risk_factors,
  risk_score) can no longer hard-fail a core-valid position: they parse
  independently and a shape problem degrades that field to an honest
  omission with a note ("capacity omitted (advisory shape did not parse:
  …)"). The position is KEPT, served, and counted in coverage; audit L3
  surfaces `advisory_field_omitted` warns. CORE fields (schema_version,
  position_id, chain_id, as_of, ttl_s, risk_status — the pinned schema's
  top-level `required`) stay strict: never-lie intact, and the error
  names the field because serde checked it. (Curator-side shape
  reconciliation: marketplace cc-prompt-mkt-07 §1.)

## v0.4.0-rc.13 — feed client: absolute cadence + chain scoping + age honesty
- The feed poller holds an ABSOLUTE cadence: `/v1/feed` (300s) and
  `/v1/status` (60s) each fire on a fixed grid (start + N*period) with
  independent timers — per-request latency no longer accumulates into the
  schedule (the full poll used to drift by the summed status-request
  latencies); latency longer than a period skips grid points instead of
  bursting.
- Multi-chain package feeds are consumed SCOPED to the installed chain:
  positions the package declares on its other chains are ignored quietly
  (not "mismatch", never counted against coverage) — audit L3 inherits
  the scoping. A wrong-chain claim for a position declared on the
  installed chain stays a hard fault, and a served installed-chain
  position the manifest does not declare now flags (`served_undeclared`).
- Freshness never advances on a refresh with ZERO usable positions: the
  cache tracks `last_contact` (any parsed envelope) separately from the
  usable-data clock, `get_market_context` shows both
  (`last_usable_data_age_s` vs `last_contact_age_s`), and the error reads
  "fetched, 0 usable positions — freshness clock NOT advanced".
  (Primary Phase-C blocker — pro-tier assembly dropping `risk_status` —
  is on the curator server's side, tracked by the curator.)

## v0.4.0-rc.12 — vault-share feed_route guard + poller-liveness honesty
- Trust-minimization now covers curator-declared REQUIREMENTS: "the tx
  executes and isFeedRouteRegistered passes" proves a fix WORKS, not that
  it is CORRECT. A declared `feed_route` whose target is an
  instruction-valued vault share (belt: the package's own vault/position
  tokens; suspenders: the on-chain `asset()` lens) is marked **SUSPECT**
  with a double-counting warning — the fork evidence still shows, but the
  fix is never presented clean, the sim verdict says SUSPECT instead of
  verified, audit L4 surfaces it, and `generate_onboarding_batch` OMITS
  it unless `accept_suspect_routes=true`. (Valuation model, restated: a
  position values through its accounting instruction into an UNDERLYING;
  direct oracle routes are for underlyings only. The 7 vault-share
  requirements in the Phase-B packages were spurious — primary fix is
  the curator's packaging-tool emission, tracked by the curator.)
- `install_package` no longer claims `feed_poller_started: true`: it
  reports `feed_poller: "registered — continuous polling requires a
  persistent MCP host session…"`. One-shot invocations prove
  registration, not liveness; `package_health` is the real liveness
  check.

## v0.4.0-rc.11 — Gate-1 findings: feed `package` param + audit honesty
- Feed and status requests now carry the REQUIRED `package=<url-encoded
  id>` query param (the curator server serves per package and 400s
  without it — which even masked the bad-key auth probe). Legacy
  pre-package feeds keep the machine-only shape. L3 can actually run now;
  the deliberate bad-key probe reaches auth and should see 401.
- Audit honesty — `unverified` means unverified, and the verdict can no
  longer overstate: venues with no on-chain verifier (aavev3-*, morpho
  markets) are classified `unverified` (they were "evidence"); an
  unreachable/erroring feed is an ABSENT L3 attestation (`unverified`,
  was a warning); the top-level verdict gains `partially_verified`, and
  the one-line summary says "N of M venue check(s) could NOT be
  independently verified" whenever anything went unchecked.
- `audit_package` without `safe` is a genuine safe-less audit (L1/L2/L3;
  fit checks EXPLICITLY skipped) — it no longer silently defaults to the
  context safe; and a package/safe chain mismatch is a named issue, never
  a vacuous "0 of 0 positions in root".
- L2 emits an evidence-or-unverified line for EVERY specified check
  (bytecode presence, asset match, preview liveness, limits readability,
  TVL, version lens) — a silently-skipped check is visible. L1 warns when
  a subscription block exists but metadata.tier is null (inconsistent
  metadata; data fix belongs to the marketplace).

## v0.4.0-rc.10 — compose_root: local composition (the M3 substitute)
- New `compose_root(safe, add_packages)`: the Kit reconstructs the safe's
  caliber, merges installed-package positions, renders + transpiles
  LOCALLY against a PINNED makina-integrations ref (`[compose]` config;
  the ref + transpiler rev are part of root reproducibility and shown in
  every result), and delivers ONE proven `setAllowedInstrRoot` tx-JSON
  via owner_tx with a plain-language root diff. No Makina API dependency;
  no on-chain writes — the OWNER signs. This also gives independent root
  re-derivation (K5): any root is locally re-derivable.
- PRESERVATION PROOF: kept positions must be byte-identical under the new
  root or the compose BLOCKS naming the position
  (`accept_changed_existing=true` only for deliberate migrations, with a
  per-position diff). Fork proof: `setAllowedInstrRoot` applied as the
  Safe + `accountForPosition` for EVERY position, else no artifact.
- The Safe-app composition flow becomes the FALLBACK; onboarding Step 7b
  now routes composition through the Kit. End-to-end: audit → install →
  compose_root → owner signs → deposit → governed. `health_check` gains a
  `compose` readiness section (transpiler rev, integrations ref, staged
  assets).

## v0.4.0-rc.9 — staged migrations are cleanly resumable after Batch A
- Re-running `generate_migration` after Batch A executed now diffs away
  everything the batch already applied — including config/runtime-required
  operators, guardians, feed routes, swappers and loss caps that were never
  in the export snapshot (the diff baseline now point-checks the SAME
  union the emission covers; it used to re-emit the config operator and
  die on `already_operator` in fork simulation). Use it exactly as the
  Batch B warning intends: regenerate immediately before signing to get a
  freshly validated `disableModule` predecessor.
- `complete_migration`'s config cutover now edits canonical `[safes.<name>]`
  sections (it only knew the legacy `[machines.<name>]` header — users on
  the rc.3+ canonical shape were told to edit manually at the worst
  moment, after assets had already moved to the new module).

## v0.4.0-rc.8 — audit_package: claims are re-verified, not trusted
- New `audit_package(package_id)`: a validly-SIGNED package is no longer
  installable on claims alone. Layered evidence: L1 manifest hygiene, L2
  on-chain venue truth (code present, `vault.asset()` == declared asset,
  preview liveness, limits readable, TVL sanity, instruction-version lens —
  a v1 key on a v2 vault is claim-false), L3 feed health vs declaration
  (coverage of every declared position, per-item signatures, freshness vs
  declared cadence, 401-vs-402 auth discipline), L4 machine fit (declared
  requirements dry-run + root overlap + mandate preview), L5
  `accountForPosition` probes for in-root positions (not-in-root: stated
  as awaiting composition, never faked). RPC/transport failures are
  `unverified`, NEVER failures.
- `install_package` runs the audit automatically: HARD (claim-false)
  issues BLOCK without `accept_issues=true`; warnings are reported for
  user presentation; unverified-only never blocks.
- New `package_health(safe)`: the ongoing per-installed-package check
  (feed coverage/signatures/freshness + in-root accounting probes) — poll
  it, digest it.
- HOST AGENTS: the package install flow is now AGENT-SELF-EXECUTED
  (discover → audit → present → install-on-confirm → verify → health).
  Human steps are ONLY: install consent, owner signatures, mandate
  decisions.

## v0.4.0-rc.7 — self-identification strings finish the rebrand
- `makinax-watchdog --version` now says `makinax-watchdog (makinaX Agent
  Kit) …` (it still said the pre-rebrand watchdog binary name — a
  provenance finding); its webhook payload `source` is `makinax-watchdog` (update any
  webhook filters), and its usage line matches. Regression-tested for both
  binaries.
- MCP `server_info.name` is `makinax-mcp`; the Kyber client id and
  config-path mentions in tool descriptions/keystore wizard use the makinax
  names (legacy paths still honored, as before).
- NOT renamed, deliberately: the mandate-activation signed-message domain
  keeps its pre-rebrand signed-message prefix forever — renaming would
  invalidate every existing owner-signed activation (pinned, like the wire
  domains).

## v0.4.0-rc.6 — onboarding batches through owner_tx (closes the 22b gap)
- New tool `generate_onboarding_batch(safe)`: the FIRST owner transactions
  a new user signs (enableModule, addOperator, addGuardian, addRecipient,
  package-declared initial config) are now produced in code, diff-based
  against current chain state, simulated as the Safe with the covered
  verify_setup checks re-proven on the forked post-state, delivered inline.
  Values are never invented — unsourced gaps come back under `omitted`.
  Idempotent: fully onboarded → `nothing_to_do` (and NOT claimed when
  checks are unverified or unsourced gaps remain).
- Onboarding skill steps 4/6/8/9b no longer instruct `cast calldata` —
  they route through the tool (new Step 7c). NEW STANDING RULE, same rank
  as the no-`curl`-pipe rule: **skills never construct owner-signable
  calldata; the Kit's simulated tools do.** `cast` reads/diagnostics stay
  fine. A repo test scans `skills/**` for construction patterns and known
  onlySafe selectors — regressions are loud.
- This closes the 22b Part A scope note: every owner transaction the Kit
  or its skills put in front of a user now flows through `owner_tx`.

## v0.4.0-rc.5 — reports 005/006: the feed-route predicate gets ONE home
- rc.4's position-token exemption (report 002) had only fixed the MIGRATION
  deriver; the same wrong predicate survived in the generic requirements
  deriver used by live `verify_setup`, the execute-time preflight AND
  migration post-state simulation — so strict `carry_root` migrations were
  still blocked "post-state INCOMPLETE: feed_route:<aToken>" even with all
  probes green. The predicate now has a SINGLE implementation
  (`instructions::feed_required_tokens`, guard-tested in every consumer):
  position tokens never infer direct feed-route requirements anywhere.
- Process lesson, encoded here on its second occurrence: a semantic
  predicate fixed in one deriver while a copy survives in another is a
  recurring failure mode. Semantic predicates get ONE implementation with
  guard tests in each consumer — "audit other consumers" in a prompt is
  weaker than a compiler-enforced single source.
- The live-fork migration E2E fixture is repaired (its module had been
  retired and the test died at setup before proving anything): maintained
  module default, env-overridable module/RPC/fork-block, rot fails loudly
  naming chain + block + address. A new live-fork regression drives
  post-state against the real configured mainnet module + Aave rootfile:
  routes green with underlying-only feeds, both accounting probes pass, no
  position-token requirements.

## v0.4.0-rc.4 — four host-agent field reports (mainnet migration run)
- Migration batches now EMIT operators/guardians required by machine
  config/runtime even when the old module's export never had them (they were
  gated-but-not-emitted: the generator refused its own omission). Labels name
  the true source; `drop:["operator:0x…"]` remains the only way to exclude.
- Position-representing tokens (aTokens, ERC-4626 shares, LP tokens) no
  longer count as requiring DIRECT feed routes — they are valued through
  their accounting instruction. Only affected/underlying tokens and
  package-declared `feed_route` requirements gate migrations now; notes
  about "missing feeds" for Aave/Morpho position tokens were false positives.
- `carry_root` refusals distinguish outcomes: an INCOMPLETE simulated
  post-state (missing operator/feed/config) now says portability is
  UNPROVEN and to fix the gaps — "re-transpile" is only instructed when the
  post-state is complete and the root/probe evidence itself fails.
- `export_module_state` emits the staleness-recovery gap ONLY when a route
  actually fell through to `default_unverified`, naming those tokens; fully
  recovered snapshots (all `onchain:`/`package:` sources) get no generic
  warning.

## v0.4.0-rc.3
- Fresh-migration batch B (`disableModule`) now points `prev` at the NEW
  module when batch A enables it and the old module sat at the list head —
  Safe's `enableModule` prepends, so the pre-batch-A pointer reverts with
  GS103 on execution (found live by a host agent's fork simulation; locally
  patched binaries of rc.5–rc.2 carry the bug).

## v0.4.0-rc.2 — the makinaX rebrand (MAJOR vocabulary change)

(rc.1 was tagged but never published — a release-pipeline verify bug; rc.2
is the first v0.4 build that exists.)
- Product is the **makinaX Agent Kit**; binaries are `makinax-mcp` and
  `makinax-watchdog` (old names gone from releases — update launchd plists,
  MCP registrations and wrappers on upgrade).
- The per-Safe unit is a **safe**, not a "machine": config canonical section
  is `[safes.<name>]` (legacy `[machines.<name>]` still parses, warned);
  tool args accept `safe` (legacy `machine` still accepted); outputs carry
  BOTH `safe`/`safe_source` and legacy `machine`/`machine_source` keys;
  `list_machines` is now `list_safes` (HARD rename — update skills/notes).
- "caliber" is retired from Kit vocabulary (it names a makina-core artifact
  only). Wire/signing domains are UNCHANGED (pinned contracts).
- Paths: fresh installs use `~/.makinax` + `~/.config/makinax/config.toml`;
  existing installs keep their legacy dirs working via fallback (warned).
- HOST AGENTS: resync all three skills and restart your gateway after this
  upgrade; then re-validate self-authored notes against this entry.

## v0.3.0-rc.7
- `health_check.interface_detection` self-invalidates when the machine's
  module changes (post-migration it used to keep reporting the OLD module
  address from a machine-keyed cache; routing/simulation were unaffected).
  `complete_migration` also drops the row explicitly.

## v0.3.0-rc.6
- Migration export recovers feed-route staleness from HISTORICAL on-chain
  calldata first (`staleness_source: "onchain:<tx>"`), then package
  declarations, then the flagged `default_unverified` fallback. Notes that
  say "staleness must be recovered manually from Safe calldata" are now
  describing a built-in.
- Migration export point-verifies config/rootfile/package-derived candidates
  with getters even when the event scan saw nothing — a too-late
  `deploy_block` now surfaces as a LOUD scan-window gap instead of a silently
  smaller snapshot. Manual "compare verify_setup vs export" recovery loops
  are still valid but should rarely trigger.

## v0.3.0-rc.5
- EVERY owner-destined Tx-Builder artifact (migration batches AND
  verify_setup/package fixes) is fork-simulated before delivery; a
  verify_setup fix must pass its own check on the forked state or it is
  REFUSED (`tx_builder_refused` replaces `tx_builder`). Relay `sim` verdicts
  verbatim; never hand-build a refused fix.
- Root portability: `carry_root=true` carries the old module's LIVE-read root
  when the rootfile embeds no module address — proven by fork probes. The
  "always re-transpile in the Safe app" rule is now conditional.

## v0.3.0-rc.4
- Migration batches are refused when functionally incomplete (named gaps);
  dropping a carried operator/guardian requires an explicit
  `drop:["operator:0x…"]` acknowledgment. `allow_incomplete=true` downgrades
  refusal to BLOCKING warnings — it does NOT prove anything.
- Batch JSON is returned inline in tool results: ATTACH it in chat; local
  file paths are not a delivery mechanism.

## v0.3.0-rc.1 … rc.3
- `severity` → `risk_status` on the feed wire (rc.2); `/v1/severity` →
  `/v1/status`; optional advisory `risk_score` (never synthesized). Old
  field/endpoint names are refused, not tolerated.
- HTTP 402 from a feed = subscription lapsed: a payment state, not an infra
  failure — no retry storms; positions go feed-stale; exits never blocked.
- Machines can run N packages: severity/staleness are scoped per governing
  package, overlaps merge most-conservative-wins; content-only packages are
  EXEMPT from feed staleness. "One feed per machine" notes are stale.
- verify_setup checks package-DECLARED runtime requirements and renders the
  manifest's exact fix; inference remains only as a safety net.

## v0.2.0-rc.4 … rc.10 (the ones stale notes most often encode)
- `capacity.deposit_open: false` became ADVISORY (warning), not a binding
  deny — the SIMULATION is the authoritative deposit revert-check. Notes
  saying "deposit_open false ⇒ do not execute" are wrong since this release.
- Mandate interview: review-threshold ≥ hard-cap is REFUSED (dead veto rail
  bug); empty concentration means NO LIMIT (the hidden 25% default is gone).
- `allow_mainnet_writes` no longer gates anything (deprecated): mainnet
  execution = non-dev signer + active owner-signed mandate +
  `set_execution_paused` not engaged. The flag-toggle dance is obsolete.
- Mandate proposals must exceed the ON-DISK mandate version (version-floor
  fix) — "Registry refused: version did not advance" means an old mandate
  file is present; propose above it rather than re-proposing v1.

### RC23: HyperEVM setup routing

HyperEVM now offers creating a Safe or connecting an existing one in both the initial wizard and Manage → Add a chain. Chat and RPC guidance use the same measured deployment capability instead of the Base/Ethereum default-package table. Optimism remains paused for new connections; Robinhood still requires an existing Safe and module.

HyperEVM has no default package or Safe-service plan: explicitly choose signed chain-compatible packages and owner-export submission. The wizard preserves this requirement after an RPC is recorded and on resumed setup. Catalog access requires a privately registered credential; a fresh install can validate an existing Dialectic credential against the built-in billing-status endpoint without first installing a package. Custom curator pins do not inherit that endpoint. This does not mint a credential, purchase access or grant another Safe's entitlement.

The executor still checks the configured RPC's factory availability before creating a Safe. False or unreadable factory state stops without deployment. Owner review/signatures, package signatures, Safe-bound paid access and WALLED initialization remain required.
