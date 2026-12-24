# Owner-page onboarding, end to end

A real browser on the real owner page, served by the real `orbit-mcp`, on test
copies of Base, Ethereum and HyperEVM, with a test wallet. It catches the
onboarding faults owners hit before a release does.

What runs in each flow (`src/world.ts`):

- **Forks**: the pinned Base Anvil (`scripts/stage-base-anvil.sh`), `--base`
  for Base, plain for Ethereum and HyperEVM, forked from the RPC in
  `ORBIT_E2E_RPC_<CHAIN>` (optionally at `ORBIT_E2E_BLOCK_<CHAIN>`). Each
  fork mines an empty block every 15 s, so its latest block stays recent as
  a live chain's does (Orbit won't judge a Safe's owners from an old head).
  Each fork asks its upstream with a bounded timeout and few retries, so a busy
  upstream fails a read rather than hanging Orbit's own fork on top of it; a
  fork that stops answering (or exits) ends the flow at once as an
  environment fault naming its anvil, not as an owner-page timeout.
  Forks are separate chains, so gas Orbit moves from Base to a new network
  under the "Add <network>" fees never lands; the harness gives the agent's
  wallet that gas on the new network's fork instead.
- **Around each fork** (`src/upstream.ts`): requests reach it one at a time,
  so runs are steady and repeatable (they don't show how Orbit does with
  requests reaching a chain at the same time). It reads its upstream
  through a proxy that asks each state read once, keeps few requests open and
  tries refused ones again. The reads that at least two earlier runs needed are
  loaded before the chain starts, always at the run's own block; which reads
  those are (never their answers) is kept in `.cache/known-reads`, or in
  `ORBIT_E2E_KNOWN_READS`. A run's new wallets are read from the upstream.
- **Fault relay** (`src/faults.ts`): Orbit reaches each fork only through a
  loopback relay that can answer 429 or drop requests at a set, seeded rate,
  for every request, some methods (`only`) or chosen calls (`match`).
  Orbit's reference reads go through it too.
- **Fixture curator** (`tests/fixtures/curator/serve.py`): the published
  packages re-signed with a test key, billing states, the access code
  `ORB-FIXTURE-E2E` and (with `--mint`) a package-access key.
- **Orbit**: `orbit-mcp` as an agent app runs it (MCP over stdio,
  `src/mcp.ts`), with a disposable HOME, config and state dir, no Safe
  Transaction Service, and the `orbit-watchdog` beside it. It is an
  `acceptance-fixtures` TEST build, which lets Orbit's reference reads go to the
  forks (`ORBIT_TEST_REFERENCE_RPCS`) and take paid access from the loopback
  curator. Release builds can't.
- **Test wallet** (`src/wallet.ts`): an EIP-6963 wallet in Chromium backed by
  Anvil's dev account #0. It signs in Node (the key never enters the page),
  typed data with the domain types the page sends (the Safe Queue Service's
  proposer approval has a `safe` domain field), and sends to the fork of its
  current network.

**RPC secrets.** The `ORBIT_E2E_RPC_*` URLs may carry a provider key, and the
nightly artifacts of this public repo are public. Each fork forks from a
loopback proxy in the test process (`upstreamProxy` in `src/faults.ts`), so
anvil's command line and log, Orbit, the page and the wallet only ever see
`http://127.0.0.1:<port>`. Every string the harness writes (errors, findings,
annotations, attachments) also goes through `scrub` (`src/scrub.ts`, unit test
in `tests/unit`), which replaces the variables' values and any non-loopback URL
with `<rpc>`. In CI the suite writes no trace, screenshot or HTML report, and
the nightly job uploads only those scrubbed `.txt` files, for 7 days, after
`scripts/e2e-leak-gate.py` has searched everything the run left (zips and the
report's base64 payload decoded; each value as written, URL-encoded and
JSON-escaped). `scripts/e2e-leak-gate-selftest.sh` proves the gate catches a
planted value in each of those places; the job runs it first.

Every process a flow starts is stopped by its pid when the flow ends (the
watchdog by the pid its runtime file records). `ORBIT_E2E_KEEP=1` keeps the
flow's directory (logs, state) for a look afterwards.

## Run it

```sh
ORBIT_E2E_RPC_BASE=<archive RPC for Base> \
ORBIT_E2E_RPC_MAINNET=<archive RPC for Ethereum> \
  scripts/e2e-onboarding.sh            # all flows
  scripts/e2e-onboarding.sh -g "first setup"
```

A flow whose network has no RPC variable is skipped and says which one.
HyperEVM defaults to its keyless public endpoint. The script builds
`orbit-mcp` and `orbit-watchdog` with `--features acceptance-fixtures` (or uses
`ORBIT_E2E_BINARY`), stages the pinned Base Anvil and Playwright's Chromium
into `e2e/.cache`, and installs this package with pnpm (`corepack pnpm` if pnpm
is not installed). Nothing global is installed.

Locally the report is in `e2e/playwright-report`, and a failed flow keeps its
trace and screenshot in `e2e/test-results` (`pnpm exec playwright show-trace …`).
The nightly job `owner-page-e2e` in `.github/workflows/nightly-acceptance.yml`
runs the same script with `CI` set (no trace, screenshot or HTML report) and
uploads each flow's scrubbed text files on failure.

Fault rate for the resilience flow: `ORBIT_E2E_FAULT_429` (default 0.1),
`ORBIT_E2E_FAULT_DROP` (default 0.02), `ORBIT_E2E_FAULT_SEED` (default 1).

## The flows

| File | What the owner does | What must hold |
|---|---|---|
| `a-first-setup` | access code, wallet, own connection, package choice with Gas Top Up, agent wallet and backup, gas send, limits and signature, setup approval from the wallet | the Safe on the fork is the owner's, the module is on, Gas Top Up installed, Orbit reports protection on, and the page says ready |
| `b-agent-started` | the agent records the code (with the Terms), the surface, its wallet and the owner's inputs by tool calls; the owner finishes on the page | the page starts where the agent left off and never asks for the code again, offers the backup, and reaches ready |
| `c-add-network` | after a Base setup, Settings → Add a network: Ethereum, then HyperEVM (its packages and a confirm), the “Add <network>” fee approval or gas sent from the wallet | no connection asked for (Orbit has one for each fork); each Safe at the Base Safe's address, the owner's, module on, protection on |
| `d-pro-plan` | Billing → Change plan → Pro, no automatic renewal, start the payment | the page says the plan is activating; once the curator reports Pro current and the agent runs `check_now`, Billing reads Pro |
| `e-resilience` | flow (a) while Orbit's connection answers 429s and drops requests; the owner presses the page's own "Check again" when offered. Forced on top: the limits check loses its owner read once, and composing the setup loses its connection once | the wallet signs the limits once (the page sends the same signature again); preparation gets past the fault with no press; every step completes and the page says ready; no loop, no step back, plain sentences only |
| `e-resilience` (persistent) | composing the setup keeps losing its connection, then it comes back | the page prepares again by itself a few times, then says “Orbit couldn’t reach the network just now. Nothing was sent.” with Try again, which then prepares the setup |
| `f-protection-plan` | flow (a) up to the setup approval from the wallet; then the network's fees rise past the approved ceiling (the relay multiplies its fee answers); once the screen is shown, fees come back and the owner presses Turn on protection | Orbit does not turn protection on under the setup approval and the page shows “Turn on protection.” saying fees moved and nothing was sent; after the press Orbit reports protection on and the page says ready |

The fixture curator moves no money, so flow (d) checks what the page and Orbit
say once the curator reports the payment, not a transfer on the fork.

Every flow also runs the generic checks (`src/watch.ts`) on every screen it
sees: no technical text (JSON, HTTP codes or bodies, stack or source text,
internal identifiers, hashes), no console error, no step going back without a
user action, no screen loop. Each flow attaches the screens it saw and Orbit's
API refusals to the report.

A flow that meets a product fault ends with `test.fixme(<fault seen>, <symptom>)`
at the point it is seen, after everything before it has been checked: it is
reported as skipped, with the symptom in the report (and in
`test-results/<flow>/annotations.txt`). The check is live, so a flow passes on
its own once the fault is fixed; a different failure fails the flow. Faults
an owner can get past (download the backup again) are collected in
`owner.faults` and named the same way at the end.

## Add a flow

1. A new `tests/<letter>-<name>.spec.ts` importing `test, expect` from
   `../src/fixtures.js`; `test.use({ chains: [...], billing: '...' })` picks
   the forks and the curator's billing state.
2. Drive the page with `owner` (`src/owner.ts`): one method per thing a person
   does, found by the words on screen. Add a method there for a new step.
3. Use `world.orbit.mcp.call(tool, args)` for the agent's side, and
   `world.forks.<chain>.relay.set({...})` for faults.
4. Assert the end state from the fork and Orbit's own files (`src/chain.ts`),
   not from the page alone.
