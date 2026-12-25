# Operating Orbit — the honest model

Current guidance follows the installed build’s returned status. Dated examples
record earlier observations; they do not establish current fees, availability
or readiness. Read docs/BEHAVIOR-CHANGELOG.md after upgrades and
docs/owner-browser-access.md for browser choice and private backup.

## 1. Session lifetime — what runs when

The server is a **stdio process spawned by your host agent** (Claude Code,
Claude Desktop, any MCP client). It lives exactly as long as the host
holds the connection:

- **While connected:** the snapshot poller (every `poll_interval_s`), the
  event follower, budget reconciliation, the veto-window scheduler, and the
  owner page are all live.
- **After the MCP process exits:** its poller, owner page and veto-window
  scheduler stop. A separately started watchdog may continue; verify its own
  health. A `veto_window` review whose `resolve_after`
  passes while no host is connected executes on the **next** connected
  poll cycle — late, with a fresh quote and simulation, but late.
- **Reconnection heals reads:** event sync backfills from its per-machine
  checkpoint (`synced_through_block` in `get_history`), so history has no
  gaps — only the *actions* that needed a live server were deferred.
- A server whose stdio closes **exits** (and releases the owner-page port).
  If you ever find a stale one, that's a bug — report it, don't adopt it.

Consequence: **scheduled digests, veto windows, and gas monitoring are only
as reliable as your host connection.**

## Safe service authentication and recovery (next candidate)

The integrated candidate supports an optional private Safe service credential.
Configure `ORBIT_SAFE_SERVICE_TOKEN_FILE` with a user-owned regular file containing
only the token, mode `0600` or stricter, and `ORBIT_SAFE_SERVICE_ORIGIN` with its
exact HTTPS origin, such as `https://api.safe.global`. Set both or neither. Do not
put the token in chat, command arguments, or RPC configuration. A configured
`ORBIT_TX_SERVICE_URL` (the Safe API host: Orbit builds both the Queue Service,
`/queue/api/v1/...`, for proposals and delegates, and the Transaction Service's
Safe-details read, `/tx-service/{network}/api/v1/safes/{safe}/`, from it) must use
the same origin. These options apply to status
reads, delegate registration and proposal submission. Redirects are refused;
authentication failures never retry anonymously. Account quotas still apply.

Before any owner batch has been generated or reviewed, the explicit
`use_owner_export_for_setup` tool can switch initial setup to owner export while
preserving package choices and deployment receipts. It checks the chain and
absence of an active root. Once a reviewed batch or proposal exists, retain that
exact artifact, signatures and receipt; this pre-review switch refuses to replace
it. Exporting a batch does not execute it or establish on-chain completion.

## Owner Settings (next candidate)

The owner console provides Safe-scoped settings without changing permissions on
navigation. Safe owners and threshold are read from chain; proposer registrations
come separately from Safe service. A Safe-only service query omits global
registrations, so inspect each current owner explicitly when checking those.
Unknown or partial service coverage is not a confirmed absence of proposers.

RPC edits validate each endpoint's chain ID before an atomic save. Endpoint
summaries conceal credentials. A failed validation preserves the file; a successful
save reports that an Orbit restart is required. The active providers are unchanged
until then. Recovery export uses the existing private authenticated download and
requires a truthful saved-backup acknowledgement.

Risk limits show the active signed mandate. Edits produce a proposal; the owner
reviews and signs its exact message in Approvals before activation. Feed and
swapper edits instead use a Safe configuration transaction: validate a draft,
review its before/after values and permission effects, simulate and download the
Tx Builder file, execute it in the Safe, then check the on-chain configuration.
Download and simulation are not execution. Saved reviews survive restarts and are
bound to the chain, Safe, module and prior state. Cancel prevents another export;
it cannot revoke a transaction already downloaded or signed.

Feed routes can expand permitted tokens. Verify the denomination of each
Chainlink-compatible leg. Freshness tolerances are shared by all routes using an
aggregator; the displayed candidate inventory is bounded and may omit unindexed
custom routes. Removing a route does not withdraw positions. Swapper approval and
execution targets come from a fresh supported adapter quote. The local adapter
mapping is a separate explicit save after the targets are verified active, and
requires a restart; changing that mapping never registers a router on chain.

The normal Packages install action does not bypass audit refusals or purchase a
missing credential without a quote ceremony. Known unpaid access returns through
Subscription to the intended package; unavailable access blocks collection.
Current issuer grants and retained paid access are distinguished from evidence
that a new payment settled. The install endpoint rechecks access before persisting.

Old signed subscription packages whose accounting action compiles to zero commands
require a new qualified package and an owner-approved root. A binary update cannot
rewrite that signed source. The candidate zero-value accounting action must still
pass the normal WALLED checks; no policy or on-chain enforcement mode is relaxed.

## Known limitation: a stuck nonce blocks the operator (0.5.0)

Orbit now sets the operator's nonce explicitly (it must, so a crash between
broadcast and the ledger write is decidable — see `never_broadcast`). It does
**not** yet ship replacement or cancellation.

So if a transaction at nonce N is underpriced and sits in the mempool, every
later action from that operator queues behind it and there is no in-Orbit remedy.
Symptoms: sends succeed but nothing mines; `list_incomplete_operations` shows
rows saying "nonce N WAS consumed … can't show that it was this one", or growing
`pending` counts.

Until replacement ships, clear it externally — resend at nonce N from the same
key with a higher gas price (any wallet that lets you set the nonce), or wait
for the mempool to evict it. Owning the nonce is what makes a proper
replace/cancel possible; it is deliberately not in 0.5.0's scope.


## 2. 24/7 operation

24/7 = a persistent host session, not a daemonized server. The server is
deliberately host-spawned; run the *host* continuously (a Mac mini running
a dedicated always-on Mac is the reference setup).

macOS keepalive guidance for a dedicated Mac host:

- Run the host under a **LaunchAgent** (`~/Library/LaunchAgents/`, loaded
  at *login*), with `KeepAlive` + `RunAtLoad` so it restarts on crash.
- **Credential availability depends on configuration.** A login-Keychain
  signer may remain locked before login. Headless keystore creation instead
  supports a private passphrase file. Verify the configured signer under the
  actual process account; do not require automatic login or a system-security
  change as a universal setup prerequisite. Choose process supervision and
  credential access deliberately, then verify startup after a reboot.
- After macOS updates/reboots, verify: host up, `health_check` green,
  `signer ready` in the server's stderr log.

## 3. Configuration: one file, hot reload

- The server reads exactly **`~/.config/orbit/config.toml`**
  (or `$XDG_CONFIG_HOME/…`). A `config.toml` in a repo/CWD is not read —
  the server **warns loudly at startup** when a divergent copy exists
  (symlink them if you want a repo mirror; the warning stays quiet for
  symlinks and identical content).
- After editing, call the **`refresh_state`** tool: it re-validates the
  config (a bad edit keeps the previous state and says so), re-checks every
  `rootfile_pin`, reloads rootfiles/providers/swapper mappings, verifies
  configured swapper ids on-chain, and reports exactly what changed.
- A running server also notices a changed file by itself (#274): every
  `mcp.poll_interval_s` it compares the file's digest with the one it loaded
  and runs the same reload. A file that does not load is tried once and not
  again until it changes. `health_check.config` says whether what is loaded
  matches the file, and `health_check.blocking` has a `config` entry when it
  does not load or a restart-only section changed. The check waits while
  a setup step, a send or a config write is running; a reload that reads a
  slow or unreachable new endpoint holds sends until that read's own
  timeout. A file that does not load is reported by line and column and a fixed sentence (not valid TOML, or the field path that doesn't load), never the text of the line.
- Operator `[signer]` changes can refresh live. `[owner]`, `[tenderly]` and
  storage paths (`position_index_db`, `audit_log`) still require a restart.
  Follow the actual `refresh_state` result and `requires_restart`; a failed
  refresh is not a successful signer change.

## 4. Fork readiness (write builds)

`health_check` reports, per chain, whether a simulation gets a fork
(`fork_readiness`); `[fork] probe = "off"` skips it. The answer is the last
thing Orbit saw the fork do, from a simulation or from this check, with when
(#208):

- a fork already up whose last use worked is reported as it is; no simulator
  is started;
- otherwise a result younger than `[mcp] poll_interval_s` is reported as it is;
- otherwise the check gets the fork exactly as a simulation does (the same
  spawn-or-reset, from the same source, under the same `[fork] timeout_ms` and
  `retries`). It runs at most once per poll interval. If it is still running
  when `health_check` must answer (its own 20 s deadline), it carries on and
  its result is the next call's answer.

| Field | Meaning |
|---|---|
| `status: "pass"` | the fork started, re-anchored or ran a simulation |
| `status: "fail"` + `error`, `cause`, `cause_note` | it did not, so a simulation on this chain could not use the fork either. `error` is the fork's own reason (endpoint reduced to scheme and host); `cause_note` says it in plain words |
| `status: "not_checked"` + `note` | no result yet: the fork was in use, the network could not be reached, or the first check was still running. Not a failure |
| `status: "off"` | probing disabled by config |
| `checked_at`, `age_s`, `cached` | when the result was seen, how old it is, and whether it was already known before this call |

The probe exists because the E2E discovered fork rot only by failing a
write, and that remains worth avoiding: a genuinely broken fork backend is
still not something to find out about by writing. It is a report, not a
gate: nothing in the binary refuses a write on it.

## 5. Signer: keystore + keychain

- The operator key lives in an encrypted keystore (`create_operator_keystore`
  over MCP, or `orbit-mcp keystore-create` in the owner's own terminal; from a
  shell without a terminal the command refuses). Headless creation stores its generated
  passphrase privately beside the encrypted key; other configured signers may
  use Keychain or an environment source. Orbit's tools never show the
  passphrase. The passphrase file, the macOS Keychain and an environment
  variable protect it from other users only: any process running as the same
  OS user, the agent included, can read it.
  The user saves recovery privately through the authenticated owner page or
  their own terminal; see docs/owner-browser-access.md.
- An **address is not key material**: `operator_address` in the config lets
  read-only builds make operator-gated accounting reads. Only the keystore
  + passphrase can sign.
- Raw `private_key` signers are dev-mode only (`--dev`) — refused
  otherwise, by design.

### Key rotation runbook

Rotate on schedule or on any suspicion. Order matters — the machine is
never operator-less while unpaused:

1. **Pause** the module (guardian/owner, from the Safe). No operator
   actions can land while paused.
2. **Remove the old operator** — Safe transaction to the module
   (`removeOperator(<old>)`; confirm the exact selector against your module
   version — Orbit itself never calls owner functions).
3. **New keystore:** use a new private output directory with
   `orbit-mcp keystore-create --path <new-private-directory>` (existing keys
   are never overwritten), then verify the new operator address; update the Keychain entry
   (`security add-generic-password -s orbit-operator -a $USER -w`) and the
   `[signer].path` in the config.
4. **Refresh configuration** with `refresh_state` and confirm the returned
   signer state shows the new address. Resolve any failure before continuing;
   restart only if the result requires it.
5. **Add the new operator** — Safe transaction `addOperator(<new>)`;
   verify `isOperator(<new>)` → true, `isOperator(<old>)` → false.
6. **Fund gas** to the new operator EOA; sweep remaining gas from the old
   one if desired.
7. **Unpause.** Run one small simulate→execute to confirm the rail
   end-to-end.

## 6. Gas monitoring

The operator EOA pays native gas for its module calls. Read `health_check`
for measured operator/guardian balances, observation time and chain-specific
funding assessment. Unknown RPC results are not zero balances. Use current
estimates and returned requirements, not a historical fixed gas amount.
A separate manual balance check is also possible:

```bash
cast balance <OPERATOR> --rpc-url $RPC
```

Approved Gas Top Up amounts and minimum gas requirements are different facts.
ERC20 transfer permission does not establish native guardian gas. Reading status
does not authorize or start a spending daemon.

## 7. Threat model — three signature tiers, honestly

Full reasoning in `docs/mandate.md`; the operational summary:

| Tier | Held by | Gates | Honest failure mode |
|---|---|---|---|
| **Operator key** (keystore) | Orbit's host machine | every module action, *inside* the merkle whitelist + on-chain checks | host compromise = attacker operates the machine within the whitelist (see bleed math below) |
| **Owner token** (bearer, `~/.orbit/owner-token`) | same machine, readable by any process of the same OS user, the agent included | opening the owner page and its one-click steps that only protect (such as pausing). Before any Safe is set up, every page step | an agent with shell access can read it and take these steps. Once a Safe is set up, review approvals, loss-breaker reset, recovery backup download, plan approval, network and Safe service changes, setting a wallet aside and the other page steps that approve, loosen or release a secret also need the Safe owner's wallet signature (below). The on-chain limits the owner signed still hold |
| **Safe-owner EIP-191 signature** | the human's wallet (ideally another device) | mandate ACTIVATION + every Safe transaction (root rotation, operators, feeds, swappers) + the owner page and chat steps that approve, loosen or release a secret, once a Safe is set up | the security rail — the host never holds this key |

The MCP host's per-tool approval prompt is a convenience, not a security gate:
the host and its shell run as the same OS user, so Orbit cannot tell them
apart. Since 0.1.16 (DIA-3420), `orbit-mcp <tool>` from a shell refuses every
tool that signs, sends or makes keys (the `Broadcast` class in
`src/tools/annotations.rs`, plus `create_operator_keystore`) unless stdin and
stdout are both a terminal, and so do `orbit-mcp quick-setup`, which does
what `run_quick_setup` does, and `orbit-mcp keystore-create`, which does what
`create_operator_keystore` does. It does nothing, exits 2, and tells the caller to
use the MCP tool or to ask the owner to run the command in their own terminal.
Since 0.1.20 `orbit-mcp portal_link` also refuses, at a terminal too: only the
Orbit process that made a link can answer it, and this command ends right away.
Read and other local tools still run from the shell, and so does
`orbit-mcp hyperliquid-stop`: a brake only lowers risk. A program can fake a terminal,
so this is friction, not isolation; the boundaries are the on-chain limits and
the owner's signatures. Running Orbit as its own OS user is tracked in
DIA-3419.

`owner-serve` prints one URL to the server's **stderr** at startup, for the
human operator, and **which one depends on what is waiting**:

- **A mandate is awaiting signature** → `/proposed_mandate`, **with no
  token**. Signing is gated by the Safe owner's EIP-191 signature, never by a
  token, so this link discloses nothing and an agent may hand it to you in
  chat.
- **Nothing is awaiting signature** → the console index `/`, **with a token**
  (and only when the server is bound to localhost — a non-localhost bind gets
  the bare `/`). The console cannot render without one. This link is for the
  human at the terminal and **must not be pasted into a transcript**.

`orbit-mcp owner-url` always prints the tokened link, whatever is waiting. No
owner URL appears on the MCP surface at all. Printing to stderr does not
weaken tier 2 — same-host readability is already the honest assumption.

### Signing a mandate

There are two pages that can take your signature, and **the one to use is
the tokenless one**. Both show the same terms and take the same signature;
they differ only in how you get to them and which wallets they can reach.

#### The normal path — `/proposed_mandate` (no token)

Run `orbit-mcp owner-serve`. With a mandate awaiting signature it prints a URL
ending in `/proposed_mandate`, and **that link carries no bearer token** —
which is why it is the one an agent may hand you in chat: mandate signing is
gated by the Safe owner's EIP-191 signature, never by a token, so the link
discloses nothing that matters. (With nothing awaiting signature it prints the
tokened console index instead, as does `orbit-mcp owner-url` at any time; that
one is for review approvals and must not be pasted into a transcript.)

The page shows the mandate **in plain terms** — caps, review thresholds,
cadence, circuit breaker, staleness, and for a G1 document its global caps
and each per-chain overlay — next to the exact EIP-191 message, then:

1. **Sign with browser wallet** — uses the wallet extension installed in
   that browser (MetaMask, Rabby, …).
2. Or **paste a signature** — sign the exact message shown with any external
   tool (hardware wallet, CLI, or Orbit's signing page) and paste the
   65-byte hex. A contract signer (EIP-1271) can also give its address.

Those rows are rendered **server-side**, from the same mandate types the
policy engine enforces (`src/owner/rows.rs`) — so what you read is what will
be enforced, and a term the renderer cannot explain shows an error instead
of a confident-looking partial list. Do not sign a proposal whose terms the
page could not render.

#### Signing from a phone — the tokened page (`orbit-mcp owner-url`)

The tokenless page reaches only wallets injected into that browser. For a
**phone** or any WalletConnect wallet, open the *tokened* owner page
instead — same proposals, same rows, same signature, plus RainbowKit:

1. **Connect** — RainbowKit lists your installed browser wallets
   (MetaMask, Rabby, Frame… via EIP-6963) automatically. With a project id
   set, a WalletConnect **QR** appears for mobile wallets too.
2. **Pre-sign check** — the page shows the connected address and, if it is
   *not* a Safe owner, disables signing with a warning (so you don't waste a
   signature from the wrong account). This is a convenience check; the
   authoritative verification is server-side (below).
3. **Sign** — your wallet pops the signing prompt; approve it. The signature
   is submitted automatically and the result is shown unambiguously
   (activated / already-active / superseded / expired), with the resulting
   `policy.active` + `mandate_version`.

Because that URL carries a bearer token, **get it yourself with `orbit-mcp
owner-url` and do not paste it into a chat with the agent.**

Both **mandate activation and revision** use this same flow — a revision is
just a newer proposal. **Action reviews are NOT signed here**: those
(veto_window / explicit_approval) are the token-gated comfort rail you
resolve in chat with the agent, never a wallet signature. **Rolling back a
G1 (global) mandate** also lives on the tokened page only, and needs the
same Safe-owner signature activation does — it is a loosening.

**WalletConnect project id** (`[owner] wc_project_id`) is OPTIONAL and
**public** (a client id, not a secret; per-project rate-limited — get a free
one at the WalletConnect/Reown dashboard). Unset: browser-extension wallets
still work; the QR/mobile path is off with an inline note. Set: QR + mobile
deep-links enabled.

**Advanced / air-gapped:** the page keeps a paste-a-signature fallback —
sign the exact message with any external tool (hardware wallet, CLI,
or Orbit's signing page) and paste the 65-byte hex. This covers wallets not
in the in-page connector set; hardware wallets are otherwise reachable
*through* the page via MetaMask/Rabby+Ledger or Ledger Live over
WalletConnect.

**Security note:** the page's pre-sign owner check is UX only. The boundary
is unchanged — the endpoint recovers the signer with `ecrecover` and requires
it to be in the Safe's `getOwners()` (EIP-1271 for contract owners). A
missing, malformed, or foreign-signer signature is rejected and never
activates. The signature the in-page wallet produces is an ordinary EIP-191
`personal_sign` — byte-identical to the signing-page path — so nothing about the
server verification changed.

### What the on-chain params actually bound (and what they don't)

A compromised operator key bypasses everything Orbit-side — mandate, review
rail, policy engine all live in a process the attacker now controls. What
still binds it on-chain:

- the **on-chain permissions**: management instructions are merkle-gated;
  approved transfer and bridge permissions have their own recipient/route
  checks. Inspect actual active permissions; do not assume every authorized
  receiver is the Safe or that approved transfers cannot leave it.
- **loss-bps caps** per action class (`maxSwapLossBps`,
  `maxPositionIncrease/DecreaseLossBps`) — enforced by the chain in WALLED
  mode.
- the **instruction cooldown** (`instrCooldownDuration`).

The caps bound **per-action** loss. They do **not** bound cumulative loss,
and no practical cooldown setting makes them do so:

```
actions/day = 86 400 / cooldown
worst-case remaining after one day ≈ (1 − max_loss_bps/10 000) ^ actions/day
```

| cooldown | actions/day | remaining after a day (2% cap) |
|---|---|---|
| 6 s (our base machine) | 14 400 | ≈ 0 |
| 60 s | 1 440 | ≈ 0 |
| 1 h | 24 | ≈ 62 % → **−38 %/day** |
| 6 h | 4 | ≈ 92 % → −8 %/day |

Even an hour-long cooldown — already hostile to any real strategy — leaves a
38 %/day bleed available. **The cooldown is a spam brake, not a loss bound.**
So machines run *short* cooldowns (60 s is the intended posture: strategy
freedom, gas-runaway brake) with *tight* per-action caps, and cumulative
defense moves where it belongs: to **detection**.

## 8. Cumulative-loss defense — the compensating controls

1. **Loss circuit breaker (agent's own actions).** Orbit records each
   executed action's realized loss against what the chain would have allowed,
   and evaluates a rolling window (`window_cooldown_multiple ×
   instrCooldownDuration`, default 20×). Three bleeding actions (each ≥
   `bleed_threshold` of its allowance) or a cumulative window loss ≥
   `max_window_loss_bps_of_nav` **trips** it: increases and outbound swaps are
   denied, exits into the accounting currency stay allowed. It auto-clears
   when the window slides clean; a re-trip within 24 h escalates to an
   owner-page-only reset. Params: mandate `[circuit_breaker]`; state and trip
   evidence: `get_portfolio.policy.derived.breaker`, `BreakerTripped` /
   `BreakerReset` events. **Covers the aligned-but-bleeding agent. Does NOT
   cover a leaked key** — it lives in the same process the key does.
2. **Watchdog (any operator, including a leaked key).** See §9.
3. **Guardian pause.** The instant response tool, human-driven.
4. **removeOperator runbook.** The durable fix — §5's rotation procedure.

Operational conclusions, in order: (1) operator-key hygiene and host security
remain the primary control — no on-chain parameter binds a stolen key's
cumulative bleed; (2) run the watchdog, ideally on a second host; (3) keep a
guardian reachable and rehearse the pause (the rotation runbook doubles as
the drill).

## 9. The watchdog (`orbit-watchdog`)

A separate binary, a separate key, ideally a separate host. It follows the
module's events, runs the **same** detection core as Orbit's breaker, and
calls `pause()` with a **guardian** key when losses trip.

```bash
orbit-watchdog --config ~/.config/orbit/watchdog.toml
```

Follow `get_onboarding_status.protection` and `prepare_watchdog`: a separate
guardian key, native gas and owner-approved registration are required. Orbit
can start a separate user process and requires a recent healthy cycle. Config
or process existence alone is not readiness. This setup does not arrange
automatic restart after host reboot. At
startup it logs `is_guardian=true/false` — `false` means it can detect but
not pause.

**What it defends:** a leaked/compromised operator key, a runaway agent, a
broken strategy, an Orbit that is misconfigured or simply dead. It shares no
process, no key, and no config with Orbit — deliberately, because it must
work precisely when Orbit cannot be trusted.

**What it cannot do — honestly:**

- It **reacts**, it does not prevent: by construction it acts only after
  enough losses accumulate within one detection window. Sizing the window and
  thresholds is choosing how much loss you'll accept before the freeze.
- Its loss estimate is **oracle-priced value deltas from chain data alone**.
  It sees `Swap(in, out)` and consecutive `PositionManaged` values plus the
  Safe's ERC-20 flows in that transaction, netted per token — never the
  simulation context Orbit has. A position's first sighting has no baseline
  and is checked against its own new value. A flow it cannot price (no feed
  route, a zero price, unreadable decimals, a transfer with no amount) is
  never guessed and never counted as zero: the action is recorded as not
  valued, shown in `health_check`, the network is reported unfinished while
  it is in the detection window, and the watchdog keeps checking what comes
  after it. Such an action counts toward a pause like a losing one: enough of
  them in the window pause the Safe. A swap whose output has no price counts
  its whole priced input as the loss. It prices only what the check uses
  (what comes in matters only for a withdrawal), at the transaction's own
  block when the RPC still serves it, otherwise at the latest block (marked
  "priced late"; a normal check, not a strike). The one flow it leaves out
  is a vault share or receipt token that a deposit or withdrawal sent to the
  module, and that succeeded, declares as its position (and not as a token
  it moves), priced or not: the module has checked that declaration against
  the owner-approved permissions, and that token is the position's value
  itself. Only the module's operators can send that call, so a node that no
  longer keeps the block before it does not take this away.
- An RPC that does not answer (a rate limit, a timeout, no connection, or a
  node that no longer keeps that block) never counts toward a pause. This is
  a deliberate trade: otherwise a flaky RPC could pause your Safe. Each
  action it could not read waits on its own and is checked once the RPC
  answers. Meanwhile it is counted in `health_check`, the network is
  reported unfinished (so `verify_setup` shows `watchdog_live` as missing
  for it), and the watchdog keeps checking later blocks. After a few poll
  intervals without an answer, every poll alerts you, in `health_check` and
  on your webhook (`"event": "protection_not_confirmed"`): "Orbit can't
  check this network right now; protection is not confirmed". Check or
  change the RPC.
- Some network connections answer a question about a past block with
  today's values (both HyperEVM RPCs Orbit suggests do). Orbit checks every
  connection in the list, fallbacks included, and uses past-block answers
  only when each one is known to give them; if one does not, or cannot be
  checked right now, none are used. `health_check` then says "This network
  connection can't read older balances, so Orbit relies on your Safe's module
  for some checks, and others wait until they can be made. Older activity is
  checked separately." The two are different abilities: reading a balance as
  it was at an old block (needed by the loss check) and reading old activity
  (logs); a list can pass one and fail the other.
- On such a connection Orbit does not measure a deposit or withdrawal
  itself. It relies on your Safe's module, which checks each one inside the
  transaction: it compares how the position's value changed with how much
  the tokens the instruction declares as affected moved in or out of the
  Safe, and refuses the transaction if the loss is above your loss limit.
  That check covers the declared tokens only. So Orbit still reads the
  transaction's own record: any other token that left the Safe is counted
  as a loss at today's price, and something that left without an amount
  (an NFT) or without a price is never counted as zero. Native coin leaving
  the Safe can't be seen on such a connection. Orbit records the action as
  "Checked by your Safe's module on chain; Orbit couldn't measure it
  independently on this network connection." (no hold; only what Orbit
  counted itself goes toward a pause) when the transaction succeeded, it
  was Orbit's own position change sent straight to the module, the module's
  record of it says it checked the change, and the module's loss limits can
  be read and are below 100%. Each such action is bounded by your module's
  limit, but on this connection Orbit can't add up small losses across
  actions, and `health_check` says so. A loss limit of 100% or more limits
  nothing: then adding to that position waits, as it does when any of the
  conditions is not met, until a check succeeds, a withdrawal from it, or
  you lift the hold, and `health_check` and your owner settings say "Your
  loss limit for deposits is 100% or more, so your module doesn't limit
  losses on it." The watchdog follows the same rule, through the same code,
  for actions it sees. One the module did not check is never compared with
  the last value seen at today's prices (prices and interest move in
  between, which could hide a loss or invent one): it waits, unmeasured,
  and the network is reported unfinished until it can be checked. The
  last value seen is still used for a position change Orbit never sends
  (an unusual shape), and then never credits a rise since that sighting.
- Orbit only treats the RPC as "not answering" when it is plainly the
  RPC's own trouble: no connection, a timeout, the RPC saying it is busy or
  over its limit, or the RPC no longer keeping that point in history. What a
  contract says never counts as that. Any other failure is treated as an
  answer: the action cannot be valued and counts toward a pause. If the
  watchdog pauses your Safe because actions "could not be valued" while
  nothing was lost, your RPC may report its trouble in an unusual way: try
  another RPC, or one of the RPCs Orbit suggests.
- It **does not see the native coin** (ETH, HYPE…): a native transfer leaves
  no `Transfer` log, so native coin leaving the Safe is not in its estimate.
  Orbit's own check at the time of each action does compare the Safe's native
  balance.
- Deposits or withdrawals it could not check exactly (waiting to be read
  again, or checked against the last value seen) are counted per Safe in
  `health_check` → `reliability.loss_check`, next to the ones Orbit itself
  has not yet checked, until they are measured or leave the window.
- When the RPC rate-limits a log read and says how long to wait, it reads no
  more logs until then and asks for the same range again after; it adds no
  delay of its own. What it has already read is judged, and a pause sent, at
  once: a wait never delays a pause, and never holds up another Safe.
- It **cannot compute NAV** (that needs the full rootfile/accounting
  machinery). Its cumulative trigger therefore takes an **absolute**
  `max_window_loss` in accounting-currency units, not the mandate's
  bps-of-NAV. Set it deliberately; omit it to arm only the strikes trigger.
- **The Safe can always unpause** (`unpause()` is Safe-only) — a false
  positive costs a Safe transaction, not access to your funds.
- A pause is not a rollback. Losses already realized stay realized.

**Where the guardian key lives (DIA-3421).** By default Orbit keeps it on
this computer: setup creates it with the agent's key, adds no step, and the
setup review says "Kept on: This computer". **On this computer the guardian
does not hold against a program running as you.** Any program running as the
same user, an agent with shell access included, can read the guardian key and
its passphrase, or stop the watchdog. It still covers a wedged Orbit and a
runaway strategy, but not that program, and not a compromised machine.

Keeping it on another device is an optional choice: Settings → Wallets →
Protection wallet → "Keep it on another device" on the owner page, or the
agent's `configure_guardian` with the address the owner gives from that
device. Once a Safe is set up, either move (and moving it back with "Keep it
on this computer") is confirmed with the owner's wallet. Orbit refuses the
zero address, the Safe itself and any wallet Orbit uses or keeps here, and
keeps no key for the address it records. The watchdog has to run on that device, and the Safe's
module has to list the new guardian: the owner approves `addGuardian` in the
Safe app (`get_onboarding_status` shows it as `guardian_authorized` until
then). The recovery backup holds only the keys on this computer, so with the
guardian elsewhere it holds the agent's key alone. Config template with every
knob: `packaging/watchdog.example.toml`.

## 10. Known operational gaps (deliberate, tracked)

- No operator-gas watchdog (fold into digests, §6). The loss watchdog (§9)
  does not monitor gas.
- No standalone daemon mode for the *Orbit* — host-spawned by design (§1).
  The loss watchdog is the one long-running process, and it is deliberately
  separate.
- Owner token is same-host readable (tier 2 honesty above); OS-level
  separation (different user / device / passkey gate) is future work. A
  coming release is planned to also require the Safe owner's wallet
  signature for the owner-only actions.
- The watchdog is single-instance and stateless across restarts: it anchors
  its cursor at the current block on start, so losses realized while it was
  down are outside its window.

## 11. Marketplace packages (K1/K3/K4)

- **Trust root.** The catalog host is untrusted; every manifest is verified
  (EIP-191 over the JCS-canonical manifest, domain
  `makina-package-manifest/3/manifest`) against `curator.pubkey`. Optional
  `[packages.trusted_curators]` pins a curator id to a key so a host cannot
  substitute both manifest and self-asserted key.
- **Local registry.** `~/.orbit/packages/<machine>.json` — the only
  new write path of the package epic; a verified manifest snapshot (with the
  parsed `subscription` block, stored for the future M2 payment keeper) plus
  version pin and per-subscriber feed API key. Catalog updates are surfaced
  (`update_available`), never auto-adopted: adopting a version = Safe-app
  re-composition + owner-signed root + re-install.
- **Provenance.** Feed-derived policy resolves per position through the
  governing packages: scoped severity, per-package staleness, and
  most-conservative-wins on overlaps (max severity, oldest age, min exit
  capacity, AND of deposit_open). A package governs ONLY the positions it
  declares: a rootfile position no package covers is ungoverned and gets no
  feed opinion at all. Content-only packages are exempt from feed-staleness
  (their staleness lives in the on-chain oracle routes); ungoverned
  (user-added) positions keep the no-feed semantics.
- **Declared requirements.** `verify_setup` runs each installed package's
  `runtime_requirements[]` (+ departing bridges') as generic eth_calls;
  `missing` renders the manifest's exact `set` call (Tx-Builder calldata for
  safe-owner fixes). RPC failure remains `unverified`, never `missing`. The
  execute-time preflight gate consults the same declarations. Inference-based
  checks stay on as the safety net; inferred-but-undeclared needs surface as
  `package_warnings` (report to the curator).
- **Use current capabilities.** `compose_root` performs local composition.
  Signed catalog access and subscription flows are available through their
  tools. Credential acquisition and USDC subscription collection are separate:
  use the supported current quote and explicit spend consent, then reconcile
  pending payments instead of collecting twice. Historical roadmap entries
  are not runtime capability checks.
- **Feed health.** `health_check.feeds` lists each installed feed per Safe:
  its age, the package's own poll settings, the curator's freshness limit,
  the mandate's L2 tier, and whether this process is polling it (`running`,
  `dead`, `not_this_process`). A dead poller is restarted, at most once per
  the package's poll interval, and only when `health_check` runs. `usable_here`
  says whether this process has fresh data of its own; a dead poller's data is
  never usable here, and is stale once older than the poll interval. Writes
  fetch a feed older than its poll interval themselves, at most once per
  interval.
- A feed the curator refused is held (#232). After HTTP 402 its feed
  requests pause for 1 h, then 2 h, 4 h, at most 6 h; a payment that newly
  reads as collected or active, a billing read that shows the plan current
  (paid and not yet due) or granted and covering it, or a reinstall lifts the
  pause at once; a plan that is due does not. After HTTP 401 they back off
  from 1 min, doubling, to at most 1 h; a different key lifts it (the
  poller re-reads the key on file while held). `/v1/status` is never held.
  The row then carries `feed_requests` (`state`, `reason`, `note`,
  `refused_in_a_row`, `next_try_at`, `next_try_in_s`). Holds persist in
  `<state dir>/feed-holds.json` (0600), so a restart waits out the same
  window. A stored next try is never trusted past now plus the reason's
  longest wait (6 h or 1 h), so a wrong clock or a bad file cannot pause a
  feed for longer; an unreadable file starts empty. A collected payment or a
  reinstall also restarts the count, so the next refusal waits 1 h again.


## 11b. Behavior changelog (for host agents)

`docs/BEHAVIOR-CHANGELOG.md` records SEMANTIC behavior changes per release —
the things an agent's self-authored notes silently get wrong after an upgrade
(observed live: an agent's references still treated `deposit_open:false` as a
binding deny two releases after it became advisory). Host agents should read
it after every upgrade; release notes should link it.

## 12. Module migration (version upgrades)

- **Funds never move.** Assets live in the Safe; the module is config +
  permissions. Migration = `disableModule`/`enableModule` + config
  replication, generated by Orbit as Safe Tx-Builder batch JSON and signed
  ONLY by the owner. Tools: `export_module_state` → `generate_migration` →
  (owner signs) → `complete_migration`.
- **Staged by default.** Batch A enables + configures the new module while
  the old stays active (a Safe can run two modules); batch B disables the
  old one and runs only after `verify_setup` passes against the new module.
  Rollback = don't run batch B. `single` mode exists for one-shot cutovers.
- **Diff-based + idempotent.** Both modules are read; only the delta is
  emitted (factory `initialize` values are respected). Re-running after a
  partial application emits only what's still missing; a fully-applied
  migration reports `nothing_to_do`.
- **Root portability is checked.** A root may embed the old module address.
  Pass a reviewed `new_root`, or use the supported `carry_root` path with its
  portability/valuation evidence (below). Do not present an unproven root as ready.
- **Honest export gaps** (recorded in the snapshot): feed-route staleness
  thresholds are unreadable on-chain (recovered from installed packages'
  declared set-calls, else defaulted + flagged `default_unverified` — confirm
  before signing); bridge recipients/loss caps have no events or enumerators
  (candidates from config + packages, point-verified with getters).
- **Rails:** generation refuses while a bridge transfer is in flight (the
  destination listener and NAV credit are keyed to the current config) and
  when the new module has no code on the machine's chain. Pause/suspension
  state does not carry (provider relationship is per-module). Mandate/policy
  state is machine-keyed and carries in Orbit — but resume execution only
  after health_check + verify_setup pass on the new module.
- **The watchdog has its own config**: re-point `[safes.<m>].module`
  in watchdog.toml and restart it; its event cursor resets to the new module.
- **Universal owner-tx rule:** every Tx-Builder artifact Orbit produces —
  migration batches, verify_setup/package fixes, future producers — is built
  through the single `owner_tx` pipeline and simulated before delivery; an
  architectural guard (batch type constructible only there + a source-scan
  test) keeps new producers from bypassing it. A verify_setup fix must FIX
  ITSELF on the fork (its own check re-passes) or it is refused.
- **Root portability (`carry_root`):** when the rootfile's instruction data
  embeds no module address (detected automatically; the 2026-07-22 live
  migration found only the Safe + vault addresses), the old module's root can
  be carried unchanged — read LIVE at generation, and emitted only when the
  fork proof passes (accountForPosition for every position + root check
  against the new module). Proof failure = "not portable to this module
  version" → re-transpile. Fork unavailable = carry blocked (an unproven
  carried root is a guess).
- **Simulated before delivery (write builds).** Every generated batch is
  executed on a warm anvil fork AS the Safe (impersonated), in order, exactly
  as the Tx-Builder multisend would: a revert fails generation naming the
  call with the decoded reason (ordering is validated empirically, not
  trusted); the post-state is then proven — verify_setup's checks against the
  forked chain plus an `accountForPosition` valuation probe per position. A
  fork INFRA failure reports "NOT verified" (honest either way, per the rc.7
  discipline). Read-only builds cannot simulate and say so.
- **Functionally-incomplete batches are refused at generation** (the
  2026-07-22 batch-A incident, kept as a permanent regression test):
  requirements are computed from rootfile+packages+config independently of
  the export snapshot, so an export gap surfaces loudly instead of shrinking
  the batch. Dropping a carried operator/guardian needs an explicit
  `drop:["operator:0x…"]` acknowledgment; `allow_incomplete=true` downgrades
  refusal to BLOCKING warnings.
- Snapshots + batches live under `~/.orbit/migrations/`
  (timestamped archives kept for rollback reference; config.toml edits are
  backed up as `config.toml.bak-<ts>`).

## 13. Repair a damaged position database

Orbit keeps its records in `positions.db`, at `[mcp] position_index_db`. `orbit-mcp doctor` runs SQLite's own integrity check on it. The first start of each new Orbit build runs the same check, and `health_check` reports any damage under `blocking` until it is repaired. Each of them names the damaged table. Nothing is changed or deleted automatically.

**If the only table named is `snapshots`** (the saved portfolio history):
1. Stop Orbit: the MCP host's server and `owner-serve`.
2. Run `orbit-mcp repair-database`. It refuses while Orbit is running.
3. Start Orbit again and run `orbit-mcp doctor` to confirm the check passes.

What the repair does: it builds a new file beside the old one. It copies the schema from `sqlite_master`, the rows of every table except `snapshots` (which is created again, empty), then `sqlite_sequence`, the indexes, triggers and views, and `user_version`. Before the swap, the new file must pass the integrity check and hold as many rows as the old one in every copied table. The damaged file is kept as `positions.db.damaged-<time>`, with its `-wal` and `-shm` files, and is never deleted. Executions, events, policy spend and reservations, operations and attempts, pending confirmations, the mandate tables, breaker trips, bleed observations and bridge absence are copied exactly. The portfolio history before the repair is gone; Orbit takes a new reading on its next poll, and `get_history` says where kept history starts.

**Giving back unused space.** Thinning old readings leaves unused space inside the file; SQLite reuses it, but the file doesn't shrink by itself. `orbit-mcp doctor` always shows the file's size and its unused space. `health_check` (`position_database`) and the owner's messages mention it only when the unused space is larger than the space in use. To reclaim it, stop Orbit and run `orbit-mcp repair-database --compact`. It is the same rebuild with every table, `snapshots` included, the same integrity check and row-count comparison, and the same refusal while Orbit runs. The old file is kept as `positions.db.before-compact-<time>`; delete it once Orbit runs well to free the space. Orbit never compacts by itself at startup, because that would slow the MCP host's loading (#253).

**If any other table is named, or the check can't tell which part is damaged:** the repair changes nothing. Keep a copy of the file (with its `-wal` and `-shm` files) and ask for help with it.

### How often Orbit checks your accounts (RPC usage mode)

Orbit's own background polling (refreshing the portfolio value, catching up on history, the status behind health) runs at one of three paces, the owner's choice of 7 November 2026: `low` every 300 seconds, `medium` every 60 seconds (the default, and the pace before this setting existed), `high` every 20 seconds. Low is for free connection plans whose request allowance runs out; high is for paid plans that would rather have fresher numbers.

Set it from chat with `set_rpc_usage_mode` (`mode`: `low`, `medium` or `high`; the owner console has the same action). It takes one call, needs no confirmation in either direction, applies at once, is remembered across restarts, and is audited as `agent_on_owner_word`. Or set `[mcp] rpc_usage_mode = "low"` in config.toml; a choice made in chat wins over config.toml. `health_check` and `get_onboarding_status` show it as `rpc_usage`, in plain words ("Orbit checks your accounts less often to save your connection's free allowance."). If a connection answers a background check with 429 (too many requests), `rpc_usage.suggestion` offers low mode; Orbit never changes the mode by itself.

An explicit `[mcp] poll_interval_s` (present in config.toml, even at 60) wins over the mode, and `rpc_usage.poll_interval_overrides_mode` says so.

What the mode does not change: the watchdog keeps its own speed in every mode, the background check on the second connection and the reconciliation of unsettled sends stay on the base `poll_interval_s` pace (60 seconds by default) in every mode, and nothing before an action waits for the slower pace (the check on the second connection before a send, the pre-send simulation, the loss and breaker checks). A saved reading still counts as out of date after three base poll intervals (180 seconds by default) in every mode, and is read again before it is relied on. When a background refresh fails, the wait before the next try is at least the mode's pace and doubles with repeated failures up to 15 minutes, so in low mode a failing connection can go 300 to 900 seconds between tries. This is background only; reads before an action are not delayed. Other background loops that do not run on `poll_interval_s` (the 5-second bridge and review loops, the 6-hourly renewal check) are not changed by the mode.

### How long portfolio history is kept

`[mcp] snapshot_retention_days` keeps every portfolio reading for that many days. Once a day, Orbit thins older readings to the last one of each UTC day, so `snapshots` stops growing without bound. It does so in small steps, each its own short transaction, so nothing else waits behind it. `0` keeps only one reading a day, even for today. The default is 30 days, a product default the owner chose (it doesn't come from any protocol). `snapshot_retention_days = "off"` keeps every reading. The same choice can be made from chat with `set_history_retention` (`days`, `keep_everything`, or `use_config` to follow config.toml again); a choice made in chat wins over config.toml. Only past portfolio readings are thinned. `get_history` reports `history_starts_unix`/`history_starts_at` and `one_reading_a_day_before_unix`, so a shorter or thinned history isn't read as a loss or a gap. The day-to-day guide is `skills/orbit-operations`.
