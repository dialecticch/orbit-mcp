# Dialectic Orbit (`orbit-mcp`)

Dialectic Orbit is an MCP server for agentic DeFi: your AI agent uses DeFi from a Safe wallet you own, inside limits you sign.

[![Release](https://img.shields.io/static/v1?label=release&message=0.1.19-rc.2&color=3b4a5a)](https://github.com/dialecticch/homebrew-orbit/releases)
[![License: BSL 1.1](https://img.shields.io/badge/license-BSL%201.1-3b4a5a)](LICENSE)
[![Platforms: macOS arm64, Linux x86_64](https://img.shields.io/badge/platforms-macOS%20arm64%20%7C%20Linux%20x86__64-3b4a5a)](docs/INSTALL.md)
[![Docs](https://img.shields.io/badge/docs-docs.orbit.dialectic.com-3b4a5a)](https://docs.orbit.dialectic.com/latest/)

| Start here | |
|---|---|
| You use Orbit through your agent | [For people](https://docs.orbit.dialectic.com/latest/start/for-people/) |
| You are an agent running Orbit | [For agents](https://docs.orbit.dialectic.com/latest/start/for-agents/) |
| You want to read or build the code | [For developers](https://docs.orbit.dialectic.com/latest/start/for-developers/) |
| You want the big picture | [How Orbit works](https://docs.orbit.dialectic.com/latest/concepts/how-orbit-works/) |
| You want every MCP tool | [Tools reference](https://docs.orbit.dialectic.com/latest/reference/tools/) |

## How it fits together

- **Your agent** (for example Claude Code) talks with you and calls Orbit's
  tools. It never holds the Safe owners' keys, so it cannot sign for them.
- **Orbit** (`orbit-mcp`) runs on your computer. It checks every action
  against the amounts and other limits you signed, asks you first where your
  rules say so, tries it on a test copy of the chain, and only then sends it.
- **The owner page** is a private page in your browser, served by Orbit
  itself. You review, approve and sign there.
- **The Safe** holds the money. Its makinaX module lets Orbit run only the
  actions the owners approved, and the chain enforces that. Amounts and other
  limits are checked by Orbit before anything is sent.

## Quickstart

You need a Mac with Apple Silicon and [Homebrew](https://brew.sh). For Linux,
the reporting-only build and other releases, see [docs/INSTALL.md](docs/INSTALL.md).

```sh
brew tap dialecticch/orbit
brew trust --formula dialecticch/orbit/orbit-mcp   # skip this line on older Homebrew without trust
brew install dialecticch/orbit/orbit-mcp
orbit-mcp --version                                # shows the version and [read-write]
claude mcp add --scope user orbit -- orbit-mcp     # register Orbit in Claude Code, once
```

Then start your agent and say "Set up Dialectic Orbit". It checks that Orbit
works and walks you through setup, in your browser or in the chat. From a
terminal, `orbit-mcp onboard` shows where you are and what comes next.

Or paste this into your agent (Claude Code, or any agent that can run commands
and add MCP servers):

> Install Dialectic Orbit: run `brew install dialecticch/orbit/orbit-mcp`, register `orbit-mcp` as an MCP server in this agent, confirm `orbit-mcp --version`, run `orbit-mcp init`, confirm the server's health check, then start the Orbit onboarding.

**Updating.** Run `brew update` and `brew upgrade orbit-mcp`, then restart your
agent so it uses the new version.

Tap trust, the owner page link, remote hosts and hand-written configs:
[docs/INSTALL.md](docs/INSTALL.md) and the docs site's
[Setup and networks](https://docs.orbit.dialectic.com/latest/using/setup-and-networks/).

**Help.** Open an issue in the source repository. Include the
steps, a screenshot and the output of `orbit-mcp --version`. Report security
problems privately, as [SECURITY.md](SECURITY.md) describes. Never share keys,
seed phrases or Safe owner keys; nobody will ask for them.

## What Orbit is

An MCP server that gives AI agents **governed** access to
[makinaX](https://makina.finance) machines — a Gnosis Safe holding the
funds plus a **makinaX module** (deployed contract name: `MakinaXModule`)
enforcing a curator-defined, merkle-gated
DeFi strategy. **Custody and permissions:** Safe owners control the module's
authority. Approved instructions can deploy assets into protocols, and optional
transfer or bridge permissions can move assets to approved destinations. Verify
the actual call targets, recipients and accounting for each permission; do not
assume every token remains at the Safe address. The agent's operator key acts
within the applicable on-chain permissions and user-signed mandate, and cannot
approve its own above-threshold actions. Two build variants: **read-only**
(reporting; signing code compiled out, not disabled) and **read-write**
(simulate-first execution under mandate + human review rails).

## What this is NOT

- **Not a custodian.** The server holds an *operator* key for authorized
  actions. Safe authority comes from owner-approved module permissions;
  approved destinations depend on those permissions. The operator also needs
  its own funds for gas and any explicitly authorized credential payment.
- **Not a strategy.** Strategies come from curator rootfiles; Orbit
  verifies, reports, simulates, and executes them under your mandate.
- **Not autonomous finance.** Every execution is simulate-first, policy-
  checked, capped, and — above your thresholds — routed through a human
  review rail the agent's tools cannot bypass.
- **Local runtime.** Config, the SQLite ledger and audit log are stored on
  Orbit's host. Enabled operations also contact external services: configured
  RPCs, curator catalogs/feeds/billing, Safe transaction services, swap quote
  providers, bridge services and release/source repositories as applicable.
  A local runtime does not mean its operations are offline.

## Architecture

```
 curator                        user (Safe owner)                 host agent
    │                                 │                               │
    │ rootfile ──transpile──► merkle  │ signs mandate activation      │ MCP (stdio)
    │            whitelist      root  │ (EIP-191) + all Safe txs      │
    ▼                            │    ▼                               ▼
 strategy                       Safe ◄──────────────────── orbit-mcp
 (instructions)                  │ enableModule                │ operator key (keystore)
                                 ▼                             │ mandate + policy engine
                          makinaX module  ◄───────────────────┘ simulate-first pipeline
                  root check · loss-bps caps · cooldown
                  operating mode (OPEN/FENCED/WALLED) · guardian pause
```

Defense tiers, innermost first:

1. **On-chain**: the merkle whitelist (nothing outside it can execute, ever;
   receivers pinned to the Safe) and the guardian pause in every mode. FENCED
   adds the swap and bridge checks: loss-bps caps (bridge caps per bridge ID),
   the swap and bridge cooldowns, and the bridge recipient list. WALLED adds
   the position checks: increase/decrease loss bps, the instruction cooldown,
   and mandatory accounting. OPEN has none of these.
2. **Mandate** (`mandate.toml`, user-owned): per-tx/daily caps, cadence,
   staleness tiers, scope — enforced by Orbit's policy engine at simulate
   AND execute time. No mandate ⇒ no writes. Every result carries
   `policy_is_primary` (see below) so you always know which tier is the
   binding one.
3. **Review rail**: above-threshold actions become pending reviews —
   `veto_window` (auto-executes after a window unless objected) or
   `explicit_approval` (never executes unrecorded). Outcomes require a
   verbatim, immutably-logged attestation of the user's reply; the owner
   page (localhost, bearer token, no MCP path) is the direct approval
   surface. Full lifecycle observable via `get_confirmation`.
4. **Curator data feed** (optional): a signed,
   polled feed of per-position facts and a **binding risk_status** — `caution`
   stops increases, `exit`/`blacklist` mean exit-only, `deposit_open: false`
   is ADVISORY (it warns, it never denies — see
   `feed_capacity_closed_warns_but_never_denies`), and the curator's 24h
   exit-capacity estimate caps how large a position may grow. Nothing the
   curator publishes can block an exit.
5. **Loss circuit breaker**: on-chain caps bound *per-action* loss only — no
   practical cooldown bounds cumulative loss. So Orbit measures every
   executed action's realized loss against what the chain would have allowed
   and trips on a rolling window (strikes, or cumulative loss vs NAV): while
   tripped, increases and outbound swaps are denied, exits stay open.
   Re-trips escalate to an owner-only reset. See `[circuit_breaker]` in
   [docs/mandate.md](docs/mandate.md).
6. **Signature ceremonies**: mandate ACTIVATION requires an EIP-191
   signature from a Safe *owner* (EIP-1271 supported) — a key the host never
   holds. Same for every Safe transaction (root rotation, operators, feeds).
7. **Watchdog** (`orbit-watchdog`): a separate binary, separate
   guardian key, ideally a separate host. It follows the module's events,
   runs the same detection core, and **pauses the module** when losses trip
   — covering what nothing above can: a leaked operator key, a runaway
   agent, or an Orbit that is compromised or dead. On the same host, an
   agent with shell access can stop it.
   [docs/operations.md §9](docs/operations.md).

Security model in one paragraph + what the on-chain params actually bound:
[docs/mandate.md](docs/mandate.md) (threat model) and
[docs/operations.md](docs/operations.md) (three signature tiers, worked
example on real machine parameters).

## Honest requirements

- **RPC quality matters.** Reads work on free endpoints. Event backfill
  wants archive access (or pin `deploy_block`). Write builds spawn anvil
  forks whose cold-start burst free tiers rate-limit and some keyed
  gateways 408 — `health_check`'s `fork_readiness` probe reports that, on its
  own tight budget. A `fail` is not a prediction that a write fails: a slow
  public RPC fails the probe and simulates fine. Details: [docs/operations.md](docs/operations.md).
- **Writes need a compatible fork backend**, a keystore signer, and a
  mandate. Ethereum and HyperEVM use Foundry (`anvil`); Base uses Base Anvil
  with native B20 support (see the simulation setup below). Mainnet execution is authorized by an active owner-signed mandate
  AND a non-dev signer — no config flag; a soft `set_execution_paused` control
  halts without revoking the mandate.
- **Choose a matching release artifact.** macOS arm64 installs with Homebrew.
  Linux x86_64 installs from the release page (glibc 2.39 or newer; see the
  tap README's Platforms section); its write tarball bundles Base Anvil and a
  pinned stock anvil, so Foundry is not needed there.
- Swap quotes come from Kyber (keyless).
- The watchdog needs its own guardian key (registered via the Safe) and a
  little gas — `pause()` is a transaction.

## Evidence

The rails were exercised end-to-end against a real machine with real funds —
discovery, mandate ceremony, deposits, exits, the full swapper runbook,
above-threshold review, a dropped broadcast and its reconciliation. Every
friction that run found is either fixed (and pinned in
[`tests/e2e_findings.rs`](tests/e2e_findings.rs)) or documented where you'll
hit it.

## Config reference

A fully commented template covering every option (signer variants, write
gates, owner endpoint, swappers, fork tuning, Tenderly) ships as
[example.config.toml](example.config.toml) — copy it to
`~/.config/orbit/config.toml` and edit. The per-Safe unit is a **safe**
(`[safes.<name>]`, tool arg `safe`, `list_safes`); the legacy `[machines.*]`
spelling, `machine` tool args and retired config keys (e.g. `data_feed`) are
**hard refusals**, each printing its exact remediation. The essentials:

| Key | Default | Meaning |
|-----|---------|---------|
| `[rpc_urls.<chain>]` | — | HTTP RPC endpoint per chain (required per machine chain) |
| `[safes.<name>].chain` | — | Chain key into `rpc_urls` |
| `[safes.<name>].safe` | — | Safe address holding funds |
| `[safes.<name>].module` | — | makinaX module address |
| `[modules].source` | `orbit_provider` | Where NEW wallets' modules are created: `orbit_provider` (Orbit's module provider on every network where it is available, Makina's factory elsewhere) or `makina` (Makina's factory everywhere). `[modules.networks.<chain>].source` sets one network apart. A wallet that has a module keeps it |
| `[safes.<name>].rootfile` | — | `local:<path>` to the curator rootfile TOML |
| `[safes.<name>].rootfile_pin` | — | Expected merkle root; boot refuses on mismatch |
| `[safes.<name>].operator_address` | signer address | `from` for accounting/valuation eth_calls (operator-gated on-chain). Required on read-only builds when the module gates reads; an address is not key material |
| `[safes.<name>].default_context` | `false` | Sticky default machine for tool calls |
| `[safes.<name>].tracked_positions.<id>` | — | **Fallback only** — positions without an ACCOUNTING instruction (legal in OPEN/FENCED), valued as a receipt-token Safe balance. Ignored (with a warning) for any id that has an accounting instruction |
| `[mcp].poll_interval_s` | `60` | Background snapshot poll cadence |
| `[mcp].position_index_db` | `~/.orbit/positions.db` | SQLite snapshot ledger |
| `[owner_targets].enabled` | `false` | Owner-added transfer targets: the console field, `add_owner_target`, and compose's third source. Off = the store is inert |

Env overrides use the `ORBIT__` prefix with `__` as separator, e.g.
`ORBIT__MCP__POLL_INTERVAL_S=30`.

**`policy_is_primary`** (returned in every policy block and portfolio doc)
is load-bearing: `true` outside WALLED mode, meaning the module runs no
position value checks (FENCED still caps swaps and bridges on chain) and Orbit's
mandate/policy engine is the *primary* guardrail — treat its caps as the real protection. In
WALLED mode it is `false`: the chain enforces the loss matrix and the policy
engine is a second, softer layer. This is why a mandate is mandatory outside
WALLED.

**One config file.** The server reads exactly
`~/.config/orbit/config.toml` (or `$XDG_CONFIG_HOME/…`) — a
`config.toml` in the working directory is ignored, and startup warns loudly
when a divergent local copy exists (symlink it if you want a repo mirror).
After editing the config or rotating a rootfile, call the **`refresh_state`**
tool instead of restarting: it re-validates the config (a bad edit keeps the
previous state and says so), re-checks every `rootfile_pin`, reloads swapper
mappings, and reports what changed. Operator `[signer]` changes can refresh
live; `[owner]` and `[tenderly]` changes require a restart. Follow the returned
refresh result instead of assuming every change succeeded.

**Read-only builds refuse key material**: a `[signer]` section (other than
`type = "unsigned"`), a `[tenderly]` section, or `mcp.mode = "read-write"`
aborts startup with an explanatory error.

## Tools

### `get_portfolio` — `{safe?, fresh?, tokens?}`

One compact JSON doc per Safe (`safe: "*"` = all). Served from the
background snapshot (`data_age_seconds` says how old); `fresh: true` forces an
immediate on-chain read.

The owner portfolio uses the same read service. See the [portfolio read model](docs/portfolio-read-model.md) for balance values, quantities and verified collateral/debt linkage.

```json
{
  "machine": "base-usdc-yield", "chain": "base",
  "as_of": "2026-07-07T10:41:00Z", "block": 24123456, "data_age_seconds": 42,
  "nav": {"amount": "81234.12", "currency": "USDC"},
  "idle_balances": [{"token": "USDC", "amount": "12000.00", "registered_in": "both"}],
  "positions": [{
    "position_id": "1", "label": "aave_v3.account.USDC",
    "description": "aave_v3 account (USDC)", "value": "34210.55",
    "valuation_source": "accounting_instruction",
    "is_debt": false, "group_id": "0", "last_accounted_block": 24123456
  }],
  "guardrails": {
    "operating_mode": "WALLED", "paused": false, "suspended": false,
    "max_swap_loss_bps": 200, "max_pos_increase_loss_bps": 100,
    "max_pos_decrease_loss_bps": 100, "instr_cooldown_s": 6,
    "root": "0x8b09…", "root_matches_local_rootfile": true
  },
  "warnings": []
}
```

Every position carries a `valuation_source` — how the number was produced is
never left to inference:

- `"accounting_instruction"` — `eth_call` on `accountForPositionBatch`, the
  same code path the chain uses to enforce guardrails, so reported values
  cannot drift from enforcement. This is the canonical path, used for every
  position whose accounting instruction exists in the rootfile (a
  `tracked_positions` entry for such an id is ignored, with a warning).
- `"receipt_token_balance"` — fallback for positions with no accounting
  instruction, declared under `tracked_positions`: the receipt token's Safe
  balance, priced into the accounting currency via the module's oracle.
- `"unpriced"` — same fallback, but the oracle has no feed route: reported in
  token units with a `"unit"` field and excluded from NAV (with a warning —
  prices are never assumed).

The balance scan covers the union of rootfile tokens and oracle-feed-registered
tokens (enumerated from `FeedRouteRegistered`/`FeedRouteCleared` events — the
on-chain mapping has no enumeration getter). Each balance carries
`registered_in`: `"rootfile"` | `"feed_only"` | `"both"` — `feed_only` means no
instructions exist for the token, so swapping it into the accounting currency
is its only available action. Priced balances count into NAV; unpriceable ones
are listed and warned, never assumed.

`operating_mode` is `"OPEN"`, `"FENCED"`, or `"WALLED"` from the module's
`operatingMode()` (older deployments: derived from `lockdownMode()`).
Accounting is mode-agnostic — `get_portfolio` behaves identically in every
mode. `accountingCurrency = address(0)` means the OracleRegistry reference
currency and is reported as `"USD (oracle reference)"`, never as the zero
address.

### `get_history` — `{safe?, from?, to?, resolution?, view?}`

NAV + per-position value series from the snapshot ledger, `daily` (default) or
`hourly` — reporting-grade PnL, **not tax-grade accounting**. Points taken
under degraded valuation carry `partial: true` + the warnings (no phantom
drawdowns). `view: "events"` returns the event ledger (chain events + review
lifecycle + budget reconciliation), and every response carries
`synced_through_block` so a missing event is distinguishable from a
not-yet-synced one.

### Others (read)

`get_balances` (Safe token balances, `fresh?`), `get_position_value`,
`get_oracle_price`, `list_actions`, `preview_action`, `list_safes`,
`health_check` (build, signer, per-machine root match, fork readiness),
`get_confirmation` (full review lifecycle by id), `get_market_context`
(curator data feeds: APR with methodology, capacity, exit capacity, binding risk_status + advisory risk_score —
one block per governing package on package machines),
`refresh_state` (hot-reload), `get_context`/`set_context`, `reset_index`,
`configure_safe` (an EXISTING Safe into the config: probes per chain,
module identification by enumeration, `[safes.<chain>-safe]` blocks written
after a backup — or `orbit-mcp init`'s placeholder replaced — then reload;
`apply_config=false` reports only), `record_quick_setup_inputs` (Option 1's
signers + threshold per chain, as the receipt the runner reads),
`list_operations` / `list_incomplete_operations` (the attempt ledger, closed
rows included / excluded, each with a `disposition`), `list_executions` (the
broadcast-execution ledger, newest first: sim receipt id, the mandate
verdict recorded at execution time, the review it resolved through, tx /
status / gas / block),
and the module-migration set — `export_module_state` (snapshot the current
module's config; events cross-checked with getters), `generate_migration`
(diff-based, dependency-ordered Safe Tx-Builder batches, staged by default,
root never auto-copied), `complete_migration` (Orbit-side cutover + readiness).
Funds never move: the module is config + permissions; the owner signs
everything. See docs/operations.md §12.

### Marketplace packages (read + local state)

`list_packages` / `get_package` browse a configured catalog
(`[packages].catalog_url`) of curator-signed strategy packages; every
manifest's EIP-191 signature over its JCS-canonical body is verified against
`curator.pubkey` at fetch time — the catalog host is untrusted, and tampered
or wrong-signer manifests are refused with a typed error.
`get_billing_status` reads the curator's `billing_status` for a safe with the
safe's `dlk_` key and passes every layer through AS THE CURATOR REPORTS IT
(mode, effective tier paid-vs-granted, current/due/lapsed, dates, terms; no
date later than the end of the paid period),
adding only provenance: which curator/endpoint, where the key came from, and
`key_scope` — whether that key is verified as THIS safe's (today the store is
per curator, and the answer says so rather than presenting one safe's
entitlement as another's; `safe_binding` compares the curator's own `safe`
with this one and states a mismatch verbatim). No key registered → says so.
`install_package` / `remove_package` maintain the local per-machine registry
(`~/.orbit/packages/`) — install verifies, snapshots the manifest,
cross-checks position ids against the on-chain-rooted rootfile, and starts
the package's feed poller. A missing feed credential may require a payment:
show the supported current quote and obtain explicit spend consent first;
do not offer an obsolete USDC credential alternative. Existing credentials
are entered privately with
`orbit-mcp register-api-key --curator <name> --safe <your Safe address>`; never pass secret keys
through chat tool arguments. Orbit composes locally with `compose_root`;
owners review and execute the resulting permission update. Installed packages drive:
per-position provenance (each position's risk_status/staleness/capacity come
from ITS governing package's feed; overlaps merge most-conservative-wins),
`verify_setup` checking each package's DECLARED `runtime_requirements[]`
(with the manifest's exact fix call rendered, Tx-Builder-ready), and mandate
interviews seeded from `recommended_mandate` (NAV-scaled, user decides).
Content-only packages (no feed, no positions) are exempt from feed-staleness
by design. Machines without packages behave exactly as before.

### Owner-added transfer targets (local state, feature-flagged)

`list_owner_targets` / `add_owner_target` / `remove_owner_target` record
extra transfer recipients — another Safe, a CEX deposit address — as the
THIRD source `compose_root` composes from (beside packages and the current
root). Off by default: `[owner_targets] enabled = true` turns it on. A
target is a full checksum-case address plus a label and, for ERC20, the
token; each becomes ONE fixed-recipient egress leaf (`owner:<label>`) in
the root the OWNER signs — nothing is live before that signature, and a
composition that would silently drop a recorded target is refused. Every
transfer through such a leaf is governed as an INCREASE (per-tx cap,
review threshold, daily budget, pause) plus a per-recipient cap the
mandate must name (`caps.per_target`, optional `caps.per_target_daily`) —
a recipient with no entry is refused at execution, fail closed. The batch
review (`review` on `compose_root` / `generate_onboarding_batch`) lists them
under **MONEY LEAVING THE SAFE — targets you added**, address in full, cap
beside each. Native (ETH) targets are refused in this build.

## Execution (read-write build only)

The default-features build adds the write pipeline. `execute_action` requires
a fresh simulation receipt for its call. Setup, credential acquisition and
owner-signature submission have their own documented authorization paths;
do not infer permission to spend from successful setup or installation alone.

**Operator key custody is headless.** `create_operator_keystore {role?}`, called
through the MCP connection, generates the passphrase on the host, writes the encrypted keystore and the passphrase 0600
under the state dir, wires `[signer]` (operator only), and answers with the
PUBLIC address and the paths — never the passphrase, which must never be asked
for or pasted in chat. Operator creation also creates a missing guardian and
attempts a live configuration refresh; follow the returned refresh result.
Save recovery privately before deployment. Operator/guardian registration is
included in the reviewed onboarding owner batch. Fund the operator with the
returned native gas requirement. An existing keystore is never overwritten.
A person at their own terminal can run `orbit-mcp keystore-create` instead (the
same function); from a shell without a terminal it refuses and creates nothing.

```
simulate_action ──> sim_receipt (valid 40 s)       ──> execute_action
   anvil fork / tenderly facts sim                     signs + broadcasts
```

- **`simulate_action`** `{safe?, call, backend?, from?}` — `call.kind` includes
  `manage_position` | `harvest` | `swap` | `raw` | `bridge`; supported bridge
  routes remain subject to the current tool's checks. Returns expected
  `(value, change)`, gas, balance diffs (flow evidence), the policy verdict,
  and on failure a **decoded revert**: machine code, explanation,
  remediation. Weiroll `ExecutionFailed` decodes to which command, which
  target, and the inner reason; failing ERC-4626 targets get advisory
  `maxDeposit`/`maxWithdraw`/`maxRedeem` probes ("vault deposits closed").
- **`execute_action`** `{safe?, call, sim_receipt, idempotency_key,
  initiator?, target?}` — the receipt is checked BEFORE any fork work
  (typed `simulation_required`/`simulation_stale`; a doomed execute costs
  nothing). Duplicate idempotency keys return the original result. Writes
  the execution ledger (with the authorizing policy verdict), and a
  broadcast that never mines resolves to `dropped`/`lost` with the budget
  charge released and an explicit retry remediation — never a black box.
  `target: "live"` is authorized by an active owner-signed mandate AND a
  non-dev signer (and requires execution not paused — `set_execution_paused`);
  target defaults to "live". target "fork" is a practice run on a test copy,
  only in developer mode (--dev); it never touches budgets, reviews, breaker,
  NAV or the ledger, and its result says "Practice run on a test copy; no
  money moved." "mainnet"/"dev" remain accepted aliases.

**Custody defaults**: create an encrypted keystore with
`create_operator_keystore`, or `orbit-mcp keystore-create` in your own terminal
(passphrase via macOS Keychain or env var), or use GCP KMS (`type = "gcp"`). A raw `private_key` env signer is
refused unless the server runs with `--dev`. Every signature request is
audited before signing.

**Execute-time facts sims**: before ANY execution (and on review
approvals), the pipeline re-derives flow evidence — the Safe's per-token
balance deltas — and re-evaluates policy on it. Backend order: **warm anvil
fork** (the default; works with nothing but an RPC URL; one process per
chain, re-anchored per sim; tune via `[fork]`), then **Tenderly** as an
optional accelerator when `[tenderly]` is configured. `health_check`
reports `facts_backend`, `fork_readiness` (active probe), the resolved
`anvil_path`, and fork lifecycle stats (including the fallback count).

Write packages include a pinned [Base Anvil](https://github.com/base/base-anvil/tree/base-anvil-fork/docs/base.md)
in `share/base-anvil` to execute native B20 tokens. Homebrew, self-update and
the contributor installer expose it as `orbit-base-anvil` beside Orbit,
separately from stock Foundry. Its source commit and checksums ship in
`share/base-anvil/BUILD-INFO`. Orbit also discovers the shared payload directly
when upgrading through an older updater.
Set `[fork] base_anvil_path` to override it with a matching release's raw
`anvil` binary; Orbit adds `--base` for raw binaries. Without a bundled binary,
Orbit also finds the official `base-anvil` wrapper. Ethereum and HyperEVM continue
using `fork.anvil_path` or stock `anvil`. The Base v1.1.1 build was tested at Base <!-- docs-lint: allow (base-anvil build version, not Orbit's) -->
block 51122083; choose a build matching your target chain release. A missing or
incompatible Base backend is a simulation infrastructure error, never a passed
simulation or proof of an invalid token.

The fork is the flakiest dependency in the system, so simulation is
**self-healing**: when the fork backend hits an *infrastructure* failure
(rpc_error, "failed to get storage", 429, spawn/timeout), the sim
automatically falls back to the next-best-available backend — Tenderly if
configured, else `eth_call` — rather than dropping the action (`[fork]
sim_fallback`, default on). A **genuine on-chain revert is never masked**:
only failures where the fork could not *evaluate* the tx fall back, and the
reduced fidelity is flagged on the result (`sim_backend_fallback_from`,
`fidelity_note`). Execution is untouched; set `sim_fallback = false` for
strict fork-only.

**Mandate, policy, reviews**: every machine needs a user-owned
`mandate.toml` (no mandate ⇒ no writes, in every mode). Above-threshold
actions become pending reviews (`veto_window` auto-executes at
`resolve_after` with a fresh quote+sim unless objected; `explicit_approval`
waits). The agent relays reviews and may record the user's genuine, quoted
reply via `record_review_outcome` (attestation mandatory + immutably
logged). A "yes" relayed from chat is a request, not an approval: nothing runs
until the owner signs for that review with their wallet, through the signing
link it returns or on the owner page. An objection cancels at once. The
authenticated owner page supports owner review. Obtain its
configured local URL privately; do not copy its bearer into chat or logs.
Mandate activation requires a Safe-owner EIP-191 signature over the presented
message and decoded terms. Use the wallet-connected owner page or the supported
headless present/submit signature tools; an agent cannot sign for the owner.
Full semantics: [docs/mandate.md](docs/mandate.md),
[docs/operations.md](docs/operations.md).

**Owner console**: the same page is also where an owner can drive Orbit
directly — setup, packages, transfer targets, the operator key, the mandate
proposal, quick setup and the onboarding batch. Workspace operations use authenticated
`POST /api/console/<action>` endpoints backed by the same service methods as
MCP and CLI. Human backup delivery and owner-signature ceremonies have
separate authenticated routes. An agent may relay a genuine review decision
through the supported review tool; it cannot fabricate that decision or a
Safe-owner signature.

**Swaps**: `get_swap_quote` (Kyber, keyless) →
`simulate_action` → `execute_action`, promptly within the returned
`expires_in_s` (configured lifetime); an
expiry between sim and execute auto-re-quotes ONCE (recorded, never
silent), and `minOutputAmount` stays the on-chain backstop. A DCA hop
(swap + redeposit) charges the daily budget twice — see docs/mandate.md.
Swapper registration is a one-time Safe call per aggregator:
[docs/swapper-runbook.md](docs/swapper-runbook.md) (the typed errors carry
the paste-ready call).

**Event ledger**: module events (`PositionManaged`, `Swap`, root changes,
pause/suspend, operator changes) are backfilled from the deploy block and
followed each poll; actions Orbit didn't initiate are recorded with
initiator `external`.

## Skills

Installable host-agent skills live in [`skills/`](skills/) — pointers at the
binary, not a second procedure:
[portfolio + execution](skills/orbit-portfolio/SKILL.md) ·
[onboarding](skills/orbit-onboarding/SKILL.md) ·
[billing](skills/orbit-billing/SKILL.md) ·
[upgrade](skills/orbit-upgrade/SKILL.md) ·
[operations](skills/orbit-operations/SKILL.md) ·
[rootfile verification](skills/orbit-verify/SKILL.md).

Knowledge skills (concepts and how to read live values; execution stays in the
portfolio skill):
[portfolio construction](skills/orbit-portfolio-construction/SKILL.md) ·
[funding the Safe](skills/orbit-funding-the-safe/SKILL.md) ·
[capital efficiency](skills/orbit-capital-efficiency/SKILL.md) ·
[async vaults](skills/orbit-async-vaults/SKILL.md) ·
[onchain lending](skills/orbit-onchain-lending/SKILL.md) ·
[Hyperliquid perps](skills/orbit-hyperliquid-perps/SKILL.md).

## Operations, development, license

Running it for real (session lifetime, 24/7 hosting, key rotation, gas,
threat model): [docs/operations.md](docs/operations.md). CI runs both build
variants, the read-only binary assertion, and the findings regression
suite; releases ship prebuilt macOS arm64 and Linux x86_64 binaries with checksums
([packaging/homebrew](packaging/homebrew/README.md)). Install from source:
`scripts/install.sh` (atomic install to `~/.orbit/bin/`, the binary dir, which lives under the state dir `~/.orbit/`; support bundles leave `bin/` and `share/` out).
License: [Business Source License 1.1](LICENSE) (Licensor Dialectic Atelier AG; it changes to Apache 2.0 on the Change Date stated in the file). Earlier releases were published under the MIT License. Third-party components and their licenses are listed in [NOTICE](NOTICE).

## Contributors / building from source

Source builds are for development only — a running host upgrades with
`orbit-mcp self-update` (prebuilt, checksum-verified, atomic; no
`target/` accumulation). If you are hacking on Orbit itself:

```bash
git clone <your checkout of this repository> && cd <checkout>
cargo install --path .                          # write build
cargo install --path . --no-default-features    # read-only
```

(Most users install prebuilt binaries via Homebrew or `self-update`; see the
quickstart above.)

`orbit-mcp doctor --disk [--clean]` finds (and with `--clean` removes)
stale cargo build caches on a host; it never touches keys, config,
registries or migrations.
