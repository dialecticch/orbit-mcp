// DESIGN HARNESS mock: the scenarios. Each is a "world" the mock API answers from.
// Edit freely: the dev server reloads the page when this file changes.
import { SAFES, CHAIN_IDS, CHAIN_LABEL, fakeHash, type FakeSafe } from "./ids";
import { healthyBooks, type SafeBook } from "./portfolio";
import { SETUP_STEPS, setupHasSafe, setupLimitsProposal, type SetupStep } from "./setup";

export type Plan = "pro" | "lapsed" | "free";
export type Onboarding = null | "mid" | "new";

export interface World {
  id: string; label: string;
  safes: FakeSafe[];
  plan: Plan;
  agent: "running" | "paused";
  actionsToday: number;
  books: SafeBook[];
  needs: any[];
  activity: any[];
  proposals: any[];
  confirmations: any[];
  breakerHolds: any[];
  watchdog: "live" | "stopped";
  onboarding: Onboarding;
  /** One step of the setup journey (setup.ts): the wizard opens on that screen. */
  setupStep?: SetupStep;
  /** Add a network: the owner's existing wallet this setup starts from (the destination is Base, setup.ts). */
  addFrom?: FakeSafe;
  /** Where the scenario opens (a page address); the panel goes there on select. */
  entry?: string;
  /** Every API answer waits this long (slow-loading state). */
  delayMs?: number;
  /** Data reads answer 503 (error state); the shell's own boot reads still answer. */
  failReads?: boolean;
  /** A Hyperliquid account with a long and a short perp and open orders (stop-loss, take-profit, limit, one on a coin with no position). */
  hlPerps?: boolean;
  /** An Orbit without the 0.1.5 reads (B7, B8, B11): they answer 404 and the page uses its fallbacks. */
  noV015?: boolean;
  /** Networks whose live actions Orbit paused (connection disagreed); "Check again" lifts on the second try. */
  networkPaused?: string[];
  /** 0.1.8: `health_check.reliability.bridge_transfers` rows (money moving between networks). */
  transfers?: any[];
  /** 0.1.8: the sample Base change ran and is settling; this is Orbit's `settling_reason` (null = none given). */
  settling?: string | null;
  /** Every API call answers 401 (an old or expired owner link). */
  expired?: boolean;
  /** One Safe's portfolio read fails (partial portfolio). */
  failSafe?: string;
  /** Sample: this Safe's read failed, its last good value is counted (`read.status: "stale"`). */
  staleSafe?: string;
  /** No value history yet (this Orbit doesn't send the total's history): the chart and "since yesterday" stay hidden. */
  noHistory?: boolean;
  /**
   * v0.1.5 pending changes (contracts.ts, B5-B7, B11): the agent's mandate proposal and the
   * sample Base + HyperEVM checkout drafts; `proposed` = the Base batch is in the Safe app.
   */
  v015?: { mandate: boolean; checkouts: boolean; proposed?: boolean };
  /** Owner flows (index.ts rc5Route): one signature on Add, gas from the Orbit wallet, the access-code question. */
  rc5?: "onesig" | "gas" | "gas-stopped" | "gas-changed" | "code";
  /** Basic granted by an access code, with no paid layer (billing card and Home's plan line). */
  grantedBasic?: boolean;
  /** v018: with grantedBasic, a paid Pro that ended (ended_paid_tier). */
  lapsedPro?: boolean;
}

const H = 3600, D = 86400;
const EXPLORER: Record<string, string> = { base: "https://basescan.org", mainnet: "https://etherscan.io", hyperevm: "https://hyperevmscan.io" };
const now = () => Math.floor(Date.now() / 1000);

export const LIMITS = { actions_per_day: 60, ask_above: "2500.00", loss_limit_pct: "3", per_action: "5000.00", per_day: "15000.00" };

function healthyActivity() {
  const t = now();
  const e = (i: number, ago: number, category: string, title: string, line: string, network: string | null, extra: object = {}) =>
    ({ id: `execution:mock-${i}`, time: t - ago, category, title, line, network, review_id: null, dismiss_id: null,
       technical: { status: category === "failed" ? "reverted" : "success", transaction: network ? `${EXPLORER[network]}/tx/${fakeHash(0x500 + i)}` : null, safe: `${network ?? "base"}-safe`, requested_by: "agent" }, ...extra });
  return [
    e(1, 14 * 60, "done", "Swapped 1,500 USDC for 0.4386 WETH", "Done", "base"),
    e(2, 2 * H + 300, "done", "Supplied 2,000 USDC to Aave", "Done", "base"),
    e(3, 5 * H, "info", "Topped up gas: 0.004 ETH", "Done", "mainnet"),
    e(4, 9 * H, "done", "Swapped 40 HYPE for 1,532.10 USDC", "Done", "hyperevm"),
    e(5, 22 * H, "payment", "Paid for Pro", "Payment", "base"),
    e(6, 1 * D + 3 * H, "stopped", "Swap 9,000 USDC for WETH", "Stopped by your limits · above the $5,000.00 per-action limit", "base"),
    e(7, 1 * D + 6 * H, "done", "Borrowed 1,200 USDC on Morpho", "Done", "base"),
    e(8, 2 * D + 1 * H, "failed", "Swap 0.75 wstETH for USDC", "Didn’t go through · nothing moved", "mainnet"),
    e(9, 2 * D + 8 * H, "done", "Withdrew 1.10 WETH from Aave", "Done", "mainnet"),
    e(10, 3 * D + 2 * H, "info", "Your new limits are on", "Info", null),
    e(11, 4 * D + 4 * H, "done", "Swapped 3,000 USDC for 0.0308 cbBTC", "Done", "base"),
    e(12, 5 * D + 7 * H, "done", "Supplied 2.0 WETH to Aave", "Done", "mainnet"),
    e(13, 6 * D + 1 * H, "info", "What your agent may do was updated", "Info", "hyperevm"),
  ];
}

function renewalNotice() {
  return { id: "renewal:0", kind: "notice", title: "Your plan needs you", detail: "Your Pro plan ended 2 days ago. Renew to give your agent its paid packages back. Your agent can show you the price.",
    network: null, since: now() - 2 * D, review: null, proposal_id: null, reset_safe: null, batch: null, open: "billing", open_safe: null, technical: {} };
}

export function proposal() {
  const t = now();
  return {
    id: "prop-7f3a9c", origin: "agent_mcp", machine: "base-safe", status: "pending", schema: "g1",
    created_unix: t - 25 * 60, expires_unix: t + 2 * D,
    mandate_toml: "[global]\nper_tx = \"7500.00\"\ndaily_deployment = \"20000.00\"\n",
    // The shape the sign screen reads (src/mandate.ts Diff): one entry per changed field, with its direction.
    diff_json: JSON.stringify({ changes: [{ field: "caps.per_tx", from: "5000.00", to: "7500.00", loosening: true }, { field: "caps.daily_deployment", from: "15000.00", to: "20000.00", loosening: true }] }),
    message_to_sign: "makinaX GLOBAL mandate ACTIVATION\nsafes: base-safe,hyperevm-safe,mainnet-safe\nmandate_keccak: " + fakeHash(0x777),
    rows: [
      { label: "Covers your wallets on", value: "Base, Ethereum, HyperEVM" },
      { label: "Per-action cap", value: "$7,500.00 (was $5,000.00)" },
      { label: "Daily deployment", value: "$20,000.00 (was $15,000.00)" },
      { label: "Asks you first above", value: "$2,500.00" },
      { label: "Loss limit", value: "3% of your portfolio" },
    ],
    change_review: { before: { per_tx: "5000.00", daily_deployment: "15000.00", ask_above: "2500.00" }, after: { per_tx: "7500.00", daily_deployment: "20000.00", ask_above: "2500.00" }, base_fingerprint: fakeHash(0x778), mandate_keccak: fakeHash(0x777) },
    scope: SAFES.map((s) => ({ safe: s.name, chain: s.chain, chain_id: { base: 8453, mainnet: 1, hyperevm: 999 }[s.chain], safe_address: s.safe, module: s.module })),
    scope_matches: true,
  };
}

function base(id: string, label: string): World {
  return {
    id, label, safes: SAFES, plan: "pro", agent: "running", actionsToday: 14, books: healthyBooks(SAFES),
    needs: [], activity: healthyActivity(), proposals: [], confirmations: [], breakerHolds: [], watchdog: "live", onboarding: null,
  };
}

export function buildScenarios(): World[] {
  const healthy = base("healthy", "Healthy · 3 Safes · Pro");

  const lapsed = { ...base("lapsed", "Plan lapsed"), plan: "lapsed" as Plan, actionsToday: 0 };
  lapsed.needs = [renewalNotice()];
  lapsed.activity = [{ id: "event:lapse", time: now() - 2 * D, category: "info", title: "Your Pro plan ended", line: "Info", network: "base", review_id: null, dismiss_id: null, technical: {} }, ...lapsed.activity.slice(4)];

  const t = now();
  const needsYou = { ...base("needs-you", "Watchdog stopped · needs you"), watchdog: "stopped" as const, actionsToday: 31 };
  needsYou.confirmations = [{ id: "rev-41b2", machine: "base-safe", human: "Swap 3,200 USDC for WETH on Base", mode: "explicit_approval", created_unix: t - 6 * 60, expires_unix: t + 54 * 60, reason: "above_ask_threshold" }];
  needsYou.breakerHolds = [{ machine: "mainnet-safe", positions: 1, owner_only: 0 }];
  needsYou.needs = [
    { id: "review:rev-41b2", kind: "review", title: "Swap 3,200 USDC for WETH", detail: "It’s above the $2,500.00 you asked to approve first.", network: "base", since: t - 6 * 60,
      review: { id: "rev-41b2", mode: "explicit_approval", resolve_after: null, expires_unix: t + 54 * 60 }, proposal_id: null, reset_safe: null, batch: null, open: null, open_safe: null, technical: { review: "rev-41b2", safe: "base-safe" } },
    { id: "protection:base-safe", kind: "notice", title: "Protection stopped on Base", detail: "The watchdog that guards this Safe isn’t running. Your agent keeps to your limits, but nothing is watching for a sudden loss. Restart protection to be covered again.",
      network: "base", since: t - 3 * H, review: null, proposal_id: null, reset_safe: null, batch: null, open: "protection", open_safe: "base-safe", technical: { safe: "base-safe", process: "stopped" } },
    { id: "breaker:mainnet-safe", kind: "notice", title: "Your loss limit paused new positions", detail: "Closing positions still works. It restarts by itself when the losses age out, or you can restart it now.",
      network: "mainnet", since: t - 7 * H, review: null, proposal_id: null, reset_safe: "mainnet-safe", batch: null, open: null, open_safe: null, technical: { safe: "mainnet-safe", reason: "window loss 3.2% ≥ 3%", escalated: false } },
    { id: "wallets:hyperevm-safe", kind: "notice", title: `Confirm the approval keys that control your wallet on ${CHAIN_LABEL.hyperevm}`, detail: "They changed since you last confirmed them. Orbit checks them before it prepares anything for you to sign.",
      network: "hyperevm", since: t - 1 * D, review: null, proposal_id: null, reset_safe: null, batch: null, open: "wallets", open_safe: "hyperevm-safe", technical: {} },
  ];
  needsYou.activity = [
    { id: "op:waiting", time: t - 6 * 60, category: "waiting", title: "Swap 3,200 USDC for WETH", line: "Waiting for you · it’s above the $2,500.00 you asked to approve first", network: "base", review_id: "rev-41b2", dismiss_id: null, technical: {} },
    { id: "event:breaker", time: t - 7 * H, category: "stopped", title: "Your loss limit paused new positions", line: "Stopped by your limits", network: "mainnet", review_id: null, dismiss_id: null, technical: {} },
    { id: "op:failed-1", time: t - 8 * H, category: "failed", title: "Swap 2.1 wstETH for USDC", line: "Didn’t go through · nothing moved", network: "mainnet", review_id: null, dismiss_id: "op-failed-1", technical: { status: "never_broadcast" } },
    ...needsYou.activity.slice(0, 8),
  ];

  needsYou.v015 = { mandate: true, checkouts: true, proposed: true };

  const signing = { ...base("signing", "Pending signing request") };
  signing.v015 = { mandate: true, checkouts: true, proposed: false };
  signing.proposals = [proposal()];
  signing.needs = [{ id: "proposal:prop-7f3a9c", kind: "signature", title: "Approve your agent’s new limits", detail: "Waiting for your signature. Nothing changes until you sign.", network: null, since: t - 25 * 60,
    review: null, proposal_id: "prop-7f3a9c", reset_safe: null, batch: null, open: null, open_safe: null, technical: { proposal: "prop-7f3a9c", safe: "base-safe" } }];

  const mid = { ...base("onboarding", "Fresh install · mid-onboarding"), safes: [SAFES[0]], plan: "free" as Plan, onboarding: "mid" as Onboarding, actionsToday: 0 };
  mid.books = [{ safe: SAFES[0], idle: [{ token: "USDC", amount: "250.00", price: 1 }, { token: "ETH", amount: "0.0120", price: 3420 }], positions: [] }];
  mid.activity = [];

  const fresh = { ...base("new", "Brand-new install · no Safe yet"), safes: [], plan: "free" as Plan, onboarding: "new" as Onboarding, actionsToday: 0, books: [], activity: [] };

  const partial = { ...base("partial", "One network not answering"), failSafe: "hyperevm-safe" };
  const stale = { ...base("stale", "One network stale · last value counted"), staleSafe: "hyperevm-safe" };
  const noHistory = { ...base("no-history", "No value history yet"), noHistory: true };
  const paused = { ...base("paused", "Agent paused by you"), agent: "paused" as const, actionsToday: 0 };
  const slow = { ...base("slow", "Slow loading (3 s per call)"), delayMs: 3000 };
  const errors = { ...base("errors", "Errors · reads fail"), failReads: true };
  const expired = { ...base("expired", "Expired owner link (401)"), expired: true };
  const networkPaused = { ...base("network-paused", "Network check paused HyperEVM"), networkPaused: ["hyperevm"] };

  // 0.1.8: the sample Base change ran and settles; only one public connection answered (Orbit's owner sentence).
  const settling = { ...needsYou, id: "settling", label: "0.1.8 · change settling, one connection answered", v015: { mandate: false, checkouts: true, proposed: true },
    settling: "Only one network connection answered, so Orbit can’t confirm this on its own word. Add a second connection or your own: ask your agent, or use Settings, Wallet, Connection endpoints on the owner page." };
  // 0.1.8: two transfers on their way (Orbit's words from claim_pass.rs).
  const transfers = { ...base("transfers", "0.1.8 · money moving between networks"), transfers: [
    { op_id: "op-cctp-1", safe: "base-safe", from: "base", to: "ethereum", state: "ready_to_claim", words: "Ready to claim.",
      why: "Circle has confirmed it; Orbit claims it on the next check.", claimed_by: "this_orbit", claimed_by_words: "The open owner page claims it automatically.", next: null },
    { op_id: "op-cctp-2", safe: "hyperevm-safe", from: "hyperevm", to: "base", state: "on_its_way", words: "On its way.",
      why: "Waiting for Circle to confirm it. This usually takes a few minutes.", claimed_by: "this_orbit", claimed_by_words: "The open owner page claims it automatically.", next: null },
  ] };

  // The 0.1.4 backend: same world as "Changes waiting", but the new reads don't exist yet.
  const backend014 = { ...needsYou, id: "backend-014", label: "0.1.4 backend · new reads missing", noV015: true };

  // The setup journey, one step per scenario (setup.ts), in the order a new owner meets them.
  const setup = SETUP_STEPS.map(({ step, label }, i) => ({ ...fresh, id: `setup-${step}`, label: `Setup ${i + 1} · ${label}`, setupStep: step,
    safes: setupHasSafe(step) ? [SAFES[0]] : [], onboarding: (setupHasSafe(step) ? "mid" : "new") as Onboarding,
    // Protection is off until the owner turns it on in the protect step; once done, the watchdog runs.
    watchdog: (step === "done" ? "live" : "stopped") as "live" | "stopped",
    // The limits set on the limits step wait as a first global proposal; Approve signs them first.
    proposals: step === "approve" ? [setupLimitsProposal()] : [] }));

  // Add a network: the same journey from an existing Ethereum wallet, adding Base. Each step opens on its add-network page.
  // No backup step: the backup covers this computer's operator and guardian keys, the same on every network, so Orbit
  // already reports it saved or postponed from first setup (owner, 17 Nov).
  const source = SAFES[1];
  const addEntry = (step: SetupStep) => {
    const q = new URLSearchParams({ nav_v: "1", nav_page: "setup", nav_section: step === "network" ? "network" : "progress", nav_flow: "add-chain",
      nav_source_safe: source.name, nav_source_chain: source.chain, nav_source_chain_id: String(CHAIN_IDS[source.chain]), nav_source_address: source.safe,
      nav_return: "manage_networks", nav_back_page: "settings", nav_back_group: "safe", nav_back_item: "owners-networks",
      nav_back_safe: source.name, nav_back_chain: source.chain, nav_back_chain_id: String(CHAIN_IDS[source.chain]), nav_back_address: source.safe });
    if (step !== "network") { q.set("nav_destination_chain", "base"); q.set("nav_destination_chain_id", "8453"); }
    if (setupHasSafe(step)) { q.set("nav_destination_safe", SAFES[0].name); q.set("nav_destination_address", SAFES[0].safe); }
    return "?" + q.toString();
  };
  // No limits or wait steps on add-network: the signed limits and the wait are carried over (17 Nov).
  const ADD_STEPS = SETUP_STEPS.filter(({ step }) => !["details", "autorun", "creating", "proposer", "handover", "backup", "limits", "wait"].includes(step));
  const addnet = ADD_STEPS.map(({ step, label }, i) => ({ ...fresh, id: `addnet-${step}`, label: `Add network ${i + 1} · ${label}`, setupStep: step, addFrom: source,
    entry: addEntry(step), safes: setupHasSafe(step) ? [source, SAFES[0]] : [source], onboarding: "mid" as Onboarding,
    watchdog: (step === "done" ? "live" : "stopped") as "live" | "stopped",
    proposals: step === "approve" ? [setupLimitsProposal()] : [] }));

  // The newer owner flows, each on the screen where it starts.
  const pick = addnet.find((x) => x.id === "addnet-network")!;
  const firstStep = setup.find((x) => x.setupStep === "network") ?? setup[0];
  const rc5: World[] = [
    { ...pick, id: "rc5-onesig", label: "rc.5 · One signature on Add (pick HyperEVM, Add)", rc5: "onesig" },
    { ...pick, id: "rc5-gas", label: "rc.5 · Gas from the Orbit wallet (pick HyperEVM)", rc5: "gas" },
    { ...pick, id: "rc5-gas-stopped", label: "rc.5 · Gas top-up stops (pick HyperEVM, Send)", rc5: "gas-stopped" },
    { ...pick, id: "rc5-gas-changed", label: "rc.5 · Gas amount changed (pick HyperEVM, Send)", rc5: "gas-changed" },
    { ...firstStep, id: "rc5-code", label: "rc.5 · Access code first (try ORB-1234-5678)", rc5: "code" },
    { ...healthy, id: "hl-perps", label: "Hyperliquid perps with open orders", hlPerps: true },
    { ...healthy, id: "rc4-basic-code", label: "rc.4 · Basic from an access code", plan: "free" as Plan, grantedBasic: true },
    { ...healthy, id: "rc4-basic-code-lapsed-pro", label: "rc.4 · Pro ended, Basic from an access code", plan: "free" as Plan, grantedBasic: true, lapsedPro: true },
  ];
  return [healthy, needsYou, signing, lapsed, mid, fresh, paused, partial, stale, noHistory, slow, errors, expired, networkPaused, settling, transfers, backend014, ...setup, ...addnet, ...rc5];
}
