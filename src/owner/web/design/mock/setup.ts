// DESIGN HARNESS mock: the setup journey, one step per scenario (`?scenario=setup-<step>`), in the order a new owner
// meets them. Each step is the rail, the setup status and the few step-specific answers that put the real wizard on
// that screen. Nothing advances by itself: open the next step's scenario to move on.
import { SAFES, OPERATOR, GUARDIAN, fakeHash } from "./ids";

export type SetupStep =
  | "network" | "details" | "fund" | "backup" | "create" | "creating" | "autorun" | "proposer" | "handover"
  | "access" | "packages" | "gas" | "transfers" | "prepare" | "limits" | "wait" | "approve" | "protect" | "done";

export const SETUP_STEPS: { step: SetupStep; label: string }[] = [
  { step: "network", label: "Choose a network" },
  { step: "details", label: "Your Orbit wallet and owner address" },
  { step: "backup", label: "Save the backup" },
  { step: "fund", label: "Fund the operator wallet" },
  { step: "create", label: "Create your Orbit wallet" },
  { step: "creating", label: "Creating the wallet (runs by itself)" },
  { step: "proposer", label: "Proposer access (runs by itself)" },
  { step: "handover", label: "Confirm ownership (runs by itself)" },
  { step: "access", label: "Package access (paid by itself)" },
  { step: "autorun", label: "Whole run, live (replays on reload)" },
  { step: "packages", label: "Choose your packages" },
  { step: "gas", label: "Gas top-ups" },
  { step: "transfers", label: "Token transfers (only when chosen)" },
  { step: "prepare", label: "Prepare packages" },
  { step: "limits", label: "Agent limits" },
  { step: "wait", label: "Wait between actions" },
  { step: "approve", label: "Approve your setup" },
  { step: "protect", label: "Finishing: protection turns on by itself (replays on reload)" },
  { step: "done", label: "Done" },
];

const now = () => Math.floor(Date.now() / 1000);
const SAFE = SAFES[0];
const ORDER = ["collect_inputs", "operator_ready", "safe_deployed", "module_deployed", "proposer_set", "ownership_transferred", "mandate_signed", "batch_proposed"] as const;
type StageId = typeof ORDER[number];
const LABEL: Record<StageId, string> = {
  collect_inputs: "Record your approval keys and threshold", operator_ready: "Create the operator key and fund it",
  safe_deployed: "Create your wallet, controlled by your approval keys", module_deployed: "Set up Orbit for your wallet",
  proposer_set: "Register the operator as proposer", ownership_transferred: "Confirm your approval keys control the wallet",
  mandate_signed: "Sign the mandate", batch_proposed: "Execute the setup batch",
};
const AUTH: Partial<Record<StageId, string>> = { mandate_signed: "needs_owner_signature", batch_proposed: "needs_owner_signature" };
const PLAN = ["dialectic/starter-kit", "dialectic/basic-ops-subscribe", "dialectic/orbit-free"];

/** How far setup has got: every stage before `at` is done, `at` has `status`, the rest wait. */
interface StepState {
  at: StageId | null;
  status?: object;
  operator?: boolean;
  safe?: boolean;
  bp?: Record<string, unknown>;
  recovery?: { required: boolean; saved_by_user: boolean };
  railOutcome?: "rail" | "not_addressable";
  complete?: boolean;
  protection?: object;
}

const PENDING = { kind: "pending" };
const BEFORE_ACCESS: SetupStep[] = ["backup", "fund", "create", "creating", "proposer", "handover", "access", "autorun"];
const STATES: Record<Exclude<SetupStep, "network">, StepState> = {
  details: { at: null, railOutcome: "not_addressable" },
  fund: { at: "operator_ready", status: { kind: "waiting", on: "Fund native gas", actor: "user" }, operator: true, recovery: { required: true, saved_by_user: true } },
  // The operator key exists and its backup is ready; the owner saves it before sending it any funds.
  backup: { at: "operator_ready", status: { kind: "waiting", on: "Fund native gas", actor: "user" }, operator: true, recovery: { required: true, saved_by_user: false } },
  create: { at: "safe_deployed", status: PENDING, operator: true, bp: { handoff: { state: "not_started" } } },
  creating: { at: "safe_deployed", status: { kind: "active" }, operator: true, bp: { handoff: { state: "not_started" } } },
  autorun: { at: "safe_deployed", status: { kind: "active" }, operator: true, bp: { handoff: { state: "not_started" } } },
  // After "Create my Orbit wallet" these run by themselves (the click is remembered), so the owner only ever sees them running.
  proposer: { at: "proposer_set", status: { kind: "active" }, operator: true, safe: true, bp: { handoff: { state: "not_started" } } },
  handover: { at: "ownership_transferred", status: { kind: "active" }, operator: true, safe: true, bp: { handoff: { state: "not_started", operator_is_owner: true } } },
  access: { at: "mandate_signed", status: PENDING, operator: true, safe: true, bp: { credential: { state: "missing", scope: null, checked_safe: SAFE.safe, curator: "dialectic", issuance_unavailable: null }, credential_saved: false, catalog_access_available: false } },
  packages: { at: "mandate_signed", status: PENDING, operator: true, safe: true, bp: { package_selection_confirmed: false, setup_plan: null } },
  // Token Transfers was ticked (gas top-ups left off here, so this screen comes straight after the packages).
  transfers: { at: "mandate_signed", status: PENDING, operator: true, safe: true, bp: { setup_plan: { package_ids: [...PLAN, "dialectic/erc20-transfers"], proposal_transport: "safe_service" } } },
  gas: { at: "mandate_signed", status: PENDING, operator: true, safe: true, bp: { setup_plan: { package_ids: [...PLAN, "dialectic/gas-top-up"], proposal_transport: "safe_service" } } },
  prepare: { at: "mandate_signed", status: PENDING, operator: true, safe: true, bp: { packages_ready: false, missing_packages: PLAN } },
  limits: { at: "mandate_signed", status: { kind: "waiting", on: "Answer the limits questions", actor: "user" }, operator: true, safe: true,
    bp: { packages_ready: true, mandate: { required: true, drafted: false, pending_proposal: false, answers_needed: true },
      mandate_why: "Your setup includes packages that can move money, so your agent needs limits before it starts." } },
  wait: { at: "batch_proposed", status: PENDING, operator: true, safe: true, bp: { packages_ready: true, composition_available: true, can_generate: true, module_wait: { chosen_seconds: null, question: "How long should your agent wait between actions of the same kind?", options_seconds: [30, 120, 600, 1800] } } },
  // The setup approval is prepared and saved; it waits for the owner's signature in their wallet.
  // The limits are drafted (a pending global proposal) and the setup is prepared; both are signed here, limits first.
  approve: { at: "mandate_signed", status: { kind: "waiting", on: "Sign your agent's limits", actor: "user" }, operator: true, safe: true,
    bp: { packages_ready: true, composition_available: true, can_generate: true, owner_batch_ready: true,
      mandate: { required: true, drafted: true, pending_proposal: true, answers_needed: false } } },
  protect: { at: null, complete: true, operator: true, safe: true, bp: { execution_confirmed: true, local_root_active: true, packages_ready: true, composition_available: true, can_generate: true },
    protection: { ready: false, status: "needs_watchdog", reason: "The watchdog isn’t running yet, so nothing is watching this wallet for a sudden loss.", chain: "base",
      guardian: { address: GUARDIAN, balance_base_units: "0", floor_base_units: "4500000000000" }, next_action: { tool: "run_quick_setup", args: { chain: "base" } } } },
  done: { at: null, complete: true, operator: true, safe: true, bp: { execution_confirmed: true, local_root_active: true, packages_ready: true, composition_available: true, can_generate: true },
    protection: { ready: true, status: "healthy", reason: "Guardian native gas and watchdog cycle verified", chain: "base", guardian: { address: GUARDIAN, balance_base_units: "4500000000000", floor_base_units: "4500000000000" }, next_action: null } },
};

function stages(s: StepState) {
  const at = s.at ? ORDER.indexOf(s.at) : s.complete ? ORDER.length : -1;
  return ORDER.map((id, i) => ({
    id, label: LABEL[id], authority: AUTH[id] ?? "auto", receipt: null,
    // The module is always created inside the setup the owner approves, so Orbit reports it skipped from the start.
    status: id === "module_deployed" ? { kind: "skipped", reason: "It’s created in the setup you approve." } : i < at ? { kind: "done" }
      : i === at ? s.status ?? PENDING : PENDING,
  }));
}

/** The rail answer for a setup step (GET /api/onboarding/rail). */
export function setupRail(step: SetupStep, chain: string) {
  // 17 Nov: with Base the only first-setup network, the page records it without asking; Orbit then answers like the
  // next step (no inputs recorded yet), so the owner lands on Connect wallet.
  const s = step === "network" ? STATES.details : STATES[step];
  // The production rail carries its setup scope; the wallet's names only once it exists.
  const setup_scope = { chain, chain_id: 8453, safe: s?.safe ? SAFE.name : null, address: s?.safe ? SAFE.safe : null, module: s?.safe ? SAFE.module : null,
    source_safe: null, source_address: null, source_chain_id: null };
  if (!s) return { chain, outcome: "not_started", why: "Nothing has been set up on this network yet.", setup_scope };
  if (s.railOutcome === "not_addressable") return { chain, outcome: "not_addressable", why: "Record your approval keys first.", actor: "user", setup_scope };
  // protect / done: approved and active; the owner is still on the setup page (protection, then the completion card),
  // so the rail isn't reported finished yet. That also keeps the page's landing on setup instead of the console.
  const railComplete = !!s.complete && step !== "protect" && step !== "done";
  return { chain, outcome: "rail", setup_scope, rail: { complete: railComplete, current_stage_id: s.at, first_swap: { state: "available" },
    operator: s.operator ? OPERATOR : null, payment_modes: ["operator_pays"], safe: railComplete ? SAFE.safe : null, tier: null, stages: stages(s) } };
}

/** The setup status for a setup step (get_onboarding_status), built on the replayed one. */
export function setupStatus(step: SetupStep, base: any) {
  const { batch_prerequisites: replayBp, ...rest } = base;
  const common = { ...rest, initial_setup: true, initial_chain: step === "network" ? null : "base", initial_chain_can_change: step === "network" || step === "details",
    initial_corridor: true, onboarding_surface: "wizard", ready: false, disposition: "incomplete", add_chain_in_progress: [] };
  if (step === "network" || step === "details") return { ...common, safe: null, safe_note: "No wallet is set up yet.", quick_setup: {}, stages: [] };
  const s = STATES[step];
  const bp = {
    ...replayBp, machine: SAFE.name, machine_source: "setup_target", chain: "base", safe_address: s.safe ? SAFE.safe : "0x" + "0".repeat(40),
    execution_confirmed: false, local_root_active: false, configuration_only: false, owner_batch_ready: false,
    handoff: { state: "confirmed", tx_hash: fakeHash(0x901), observed_at_unix: now() - 1800, operator_is_owner: false, human_owner_count: 1 },
    credential: { state: "available", scope: "exact", checked_safe: SAFE.safe, curator: "dialectic", issuance_unavailable: null },
    credential_saved: true, catalog_access_available: true, package_selection_confirmed: true,
    setup_plan: { package_ids: PLAN, proposal_transport: "safe_service" }, proposal_transport: "safe_service",
    packages_ready: true, composition_available: false, can_generate: false, missing_packages: [], selection_error: null,
    mandate: { required: true, drafted: true, pending_proposal: false, answers_needed: false },
    module_wait: { chosen_seconds: 120, question: "How long should your agent wait between actions of the same kind?", options_seconds: [30, 120, 600, 1800] },
    // Before the run pays for package access, there's no access key and nothing chosen yet.
    ...(BEFORE_ACCESS.includes(step) ? { credential: { state: "missing", scope: null, checked_safe: s.safe ? SAFE.safe : null, curator: "dialectic", issuance_unavailable: null },
      credential_saved: false, catalog_access_available: false, package_selection_confirmed: false, packages_ready: false } : {}),
    ...s.bp,
  };
  // The agent wallet's gas: what it holds and what setup needs, as Orbit prices it (the fund step's estimate).
  const operator_funding = { chain: "base", address: OPERATOR, kind: "gas_reserve", asset: "ETH", status: "estimated",
    // The package-access fee (0.0002 + at most 0.00003 network fee) is part of the figure while access is still needed.
    balance_wei: step === "fund" ? "0" : "850000000000000", reserve_wei: "500000000000000", shortfall_wei: step === "fund" ? "730000000000000" : "0",
    required_total_wei: "730000000000000", send_amount: "0.00073", recommended_initial_wei: "500000000000000", recommendation_asset: "ETH",
    package_access_included_wei: "230000000000000",
    observed_at: new Date().toISOString(),
    components: [{ name: "setup", label: "Setting up your wallet", amount_wei: "380000000000000", note: "Creating the wallet and approving its setup." },
      { name: "reserve", label: "A first reserve", amount_wei: "120000000000000", note: "So your agent can act straight away." },
      { name: "package_access", label: "Package access", amount_wei: "230000000000000", note: "The one-time access key for the free tier packages, with its network fee." }] };
  return { ...common, operator_funding, current: s.at, current_stage_id: s.at, batch_prerequisites: bp,
    // The backup never holds setup up and is asked after it; the finished steps show it still unsaved.
    recovery_backup: { ...(s.recovery ?? (step === "protect" || step === "done" ? { required: true, saved_by_user: false } : { required: true, saved_by_user: true })), blocks_setup: false, ask_after_setup: true },
    ...(s.protection ? { protection: step === "protect" && (globalThis as { __orbitDesignProtectAt?: number }).__orbitDesignProtectAt
      ? { ...s.protection, ready: false, status: "watchdog_unverified", reason: "The watchdog is starting and hasn’t reported yet." } : s.protection } : {}) };
}

/** The last setup run for a setup step: none yet, so nothing reads as stopped. */
export function setupLastRun(step: SetupStep) {
  const s = step === "network" ? null : STATES[step];
  return { chain: "base", exists: false, complete: !!s?.complete, lines: [],
    setup_scope: { chain: "base", chain_id: 8453, safe: s?.safe ? SAFE.name : null, address: s?.safe ? SAFE.safe : null, module: s?.safe ? SAFE.module : null, source_safe: null, source_address: null, source_chain_id: null } };
}

/** Whether this step has the wallet already (list_safes names it). */
export const setupHasSafe = (step: SetupStep) => step !== "network" && !!STATES[step].safe;

/** The wallet's setup scope, as setup answers carry it. */
const scopeOf = (chain: string) => ({ chain, chain_id: 8453, safe: SAFE.name, address: SAFE.safe, module: SAFE.module, source_safe: null, source_address: null, source_chain_id: null });

/** Step-specific GET answers (paths outside the console); null = the usual mock answer. */
export function setupGet(step: SetupStep, path: string, query: URLSearchParams): unknown | null {
  // The saved setup approval once it's prepared (approve, protect, done); before that, none.
  if (path === "/api/onboarding/artifact") return { artifact: SAVED_STEPS.includes(step) ? setupArtifact() : null, setup_scope: scopeOf(query.get("chain") ?? "base") };
  // The backup file is ready to download and hasn't been saved yet.
  const askable = step === "backup" || step === "protect" || step === "done";
  if (path === "/api/recovery/status") return { can_acknowledge: askable, saved_by_user: !askable, delivery_revision: askable ? "b".repeat(64) : null,
    retryable: true, reason: null, downloaded_unix: null };
  return null;
}

/** Where a step opens: the setup page for the steps after the wallet is set up, or the page's own choice. */
export function setupEntry(step: SetupStep): string | null {
  if (step !== "protect" && step !== "done") return null;
  return `?nav_v=1&nav_page=setup&nav_safe=${SAFE.name}&nav_chain=base&nav_chain_id=8453&nav_address=${SAFE.safe}`;
}

/** Step-specific tool answers; null = the usual mock or replay answer. */
/** 17 Nov (add-network part 2): the spending plan for the network being added. The agent's Base wallet pays; one Add
 *  click approves it; each run moves the gas. State lives for the page load (reset by the design server). */
const NAMES: Record<string, string> = { base: "Base", mainnet: "Ethereum", hyperevm: "HyperEVM" };
type PlanState = { __orbitDesignPlanChain?: string; __orbitDesignPlanApproved?: boolean; __orbitDesignPlanRunAt?: number };
export function addNetworkPlan(chain?: string, approvedEarlier = false) {
  const g = globalThis as PlanState;
  if (chain) g.__orbitDesignPlanChain = chain;
  // The mock's add-network wallet is on Base; steps after the choice open with the plan already approved by the Add click.
  const c = g.__orbitDesignPlanChain ?? "base", approved = approvedEarlier || !!g.__orbitDesignPlanApproved, sent = !!g.__orbitDesignPlanRunAt;
  return { digest: "0x" + "d".repeat(64), status: approved ? "active" : "awaiting_approval", approved, expires_at: now() + 86400,
    networks: [{ chain: c, name: NAMES[c] ?? c, lines: [
      { id: "gas-1", kind: "gas_route", words: `Gas for your agent on ${NAMES[c] ?? c}: up to 0.0007 ETH, about $2.40`, state: sent ? { state: "sent" } : null },
      { id: "guardian-1", kind: "guardian", words: "Gas for your guardian: up to 0.0003 ETH", state: sent ? { state: "sent" } : null }] }],
    note: "Every spend stays within these amounts.", stopped: null };
}
export function approveAddNetworkPlan() { (globalThis as PlanState).__orbitDesignPlanApproved = true; return addNetworkPlan(); }

export function setupTool(step: SetupStep, tool: string, adding = false, body?: { chains?: string[] } | null): unknown | null {
  if (tool === "get_funding_plan" && adding) return addNetworkPlan(body?.chains?.[0], step !== "network");
  // The automatic package-access payment: a few seconds preparing, then complete.
  const g = globalThis as { __orbitDesignAcquiredAt?: number };
  if (tool === "acquire_credential" && (step === "access" || g.__orbitDesignAcquiredAt)) {
    g.__orbitDesignAcquiredAt ??= Date.now();
    const done = Date.now() - g.__orbitDesignAcquiredAt > 3000;
    return { ...(setupTool("access", "get_credential_quote") as object), status: done ? "complete" : "preparing", settlement: done ? "settled" : undefined, continue_automatically: !done };
  }
  // The details step saves its answers; in the mock they always save.
  if (tool === "record_rpc_profile" || tool === "record_quick_setup_inputs") return { recorded: true };
  // Overnight option (2): the default packages are taken without the screen; in the mock the choice always saves.
  if (tool === "select_setup_packages") return { selected: true };
  if (tool === "get_reviewed_batch_status" && SAVED_STEPS.includes(step)) return reviewedStatus(step);
  if (tool === "get_setup_funding_balances" && (step === "protect" || step === "done")) return fundingBalances();
  // 17 Nov: on an added network the approved spending plan pays the guardian. The page runs the plan once; the next
  // read shows the guardian funded and protection turns on by itself.
  const run = globalThis as { __orbitDesignPlanRunAt?: number };
  if (tool === "run_funding_plan" && adding) { run.__orbitDesignPlanRunAt ??= Date.now(); return addNetworkPlan(undefined, true); }
  if (tool === "get_protection_plan" && (step === "protect" || step === "done")) {
    const plan = protectionPlan(step);
    if (!adding || step === "done") return plan;
    return run.__orbitDesignPlanRunAt
      ? { ...plan, revision: "g2", lastEnableRevision: "g2", already_approved_by: "nothing_to_send", route: "already_funded", sourceAddress: OPERATOR, amountBaseUnits: "0" }
      : { ...plan, already_approved_by: "spending_plan", route: "operator_native", sourceAddress: OPERATOR };
  }
  if (tool === "enable_guardian_protection" && step === "protect") {
    // The page turned protection on by itself: the watchdog starts, reports after a few seconds, then setup completes.
    const g = globalThis as { __orbitDesignProtectAt?: number };
    g.__orbitDesignProtectAt ??= Date.now();
    const sent = adding && run.__orbitDesignPlanRunAt ? "g2" : "g1";
    return { ...protectionPlan(step), revision: sent, lastEnable: "pending", lastEnableRevision: sent };
  }
  if (tool === "simulate_reviewed_setup" && SAVED_STEPS.includes(step)) return { ...REVIEWED, safe_address: SAFE.safe, chain_id: 8453, status: "verified", historical: true, block_number: 21_000_000 };
  if (tool === "get_credential_quote" && step === "access") {
    return { identity: { safe: SAFE.name, expected_safe: SAFE.safe, expected_chain_id: 8453 }, revision: "q1", status: "quoted", approved: false,
      payer: OPERATOR, recipient: "0xfa4e00c0000000000000000000000000000000c0", amount_base_units: "200000000000000", purchase_cap_base_units: "200000000000000",
      settlement: "WETH", native_shortfall_wei: "0", known_native_shortfall_wei: "0", fee_budget_wei: "30000000000000", fee_cap_wei: "30000000000000", operator_reserve_wei: "50000000000000",
      expires_at: now() + 300, credential_available: false, continue_automatically: false, reason: null };
  }
  return null;
}

/** The live run, replayed on every page load: the wallet is created, the proposer registered and the wallet handed
 *  over, one step each 5 s, then package access opens and stays. Shows the self-running list and the "wallet is ready"
 *  moment between them. */
export function resolveSetupStep(step: SetupStep): SetupStep {
  // Protection on: about 5 s after the page turned it on, the watchdog reports healthy and setup is complete.
  if (step === "protect") {
    const at = (globalThis as { __orbitDesignProtectAt?: number }).__orbitDesignProtectAt;
    return at && Date.now() - at > 5000 ? "done" : step;
  }
  if (step !== "autorun") return step;
  const g = globalThis as { __orbitDesignRunStart?: number; __orbitDesignAcquiredAt?: number };
  const start = g.__orbitDesignRunStart ?? Date.now();
  const t = (Date.now() - start) / 1000;
  if (g.__orbitDesignAcquiredAt && Date.now() - g.__orbitDesignAcquiredAt > 6000) return "packages";
  return t < 5 ? "creating" : t < 10 ? "proposer" : t < 15 ? "handover" : "access";
}

// ── The saved setup approval (approve → protect → done) ─────────────────────────────────────────────────────────────
const SAVED_STEPS: SetupStep[] = ["approve", "protect", "done"];
/** The reviewed batch this setup approval is bound to. */
const REVIEWED = { safe: SAFE.name, expected_safe: SAFE.safe, expected_chain_id: 8453, safe_tx_hash: fakeHash(0xa77) };
const TOKENS = { usdc: "0x833589fcd6edb6e08f4c7c32d4f71b54bda02913" };
/** What the owner approves: the packages, the calls and what they allow, in the artifact's own shape. */
function setupArtifact() {
  const tx_builder_json = { version: "1.0", chainId: "8453", meta: { name: "Orbit setup", description: "Install your agent's packages and limits" },
    transactions: [
      { to: SAFE.safe, value: "0", data: "0x610b5925" + SAFE.module.slice(2).padStart(64, "0") },
      { to: SAFE.module, value: "0", data: "0x" + "ab".repeat(36) },
      { to: SAFE.module, value: "0", data: "0x" + "cd".repeat(36) },
    ] };
  const body = {
    reviewed_batch: REVIEWED, tx_builder_json, installs_root: true, nothing_to_root: false,
    primary_action: { label: "Approve in your wallet", url: `https://app.safe.global/transactions/queue?safe=base:${SAFE.safe}` },
    effect_review: {
      packages: [
        { id: "dialectic/starter-kit", name: "Starter Kit", version: "1.4.0" },
        { id: "dialectic/basic-ops-subscribe", name: "Subscription Payment Rail", version: "1.1.0" },
        { id: "dialectic/gas-top-up", name: "Gas Top Up", version: "1.0.2" },
        { id: "dialectic/orbit-free", name: "Orbit Free", version: "0.3.0" },
      ],
      calls: [
        { to: SAFE.safe, sig: "enableModule(address)", args: [SAFE.module], summary: "Turn on the Orbit module for this wallet." },
        { to: SAFE.module, sig: "setRoot(bytes32)", args: [fakeHash(0x2007)], summary: "Install the permissions for your chosen packages." },
        { to: SAFE.module, sig: "setOperator(address,bool)", args: [OPERATOR, "true"], summary: "Let your agent's operator key act within these permissions." },
      ],
      permissions: [
        { position_id: "swap", description: "Swap between the tokens your packages list", instruction_key: "swap", source: "dialectic/starter-kit", vars: { tokens: "USDC, WETH" } },
        { position_id: "gas", description: "Top up gas to your agent's own wallets", instruction_key: "gas_top_up", source: "dialectic/gas-top-up", vars: { max: "0.002 ETH" } },
      ],
      operator: OPERATOR, guardian: GUARDIAN, module: SAFE.module,
    },
  };
  return { identity: REVIEWED, json: JSON.stringify(tx_builder_json), body };
}
/** The reviewed batch's on-chain state: waiting for the owner's signature, or executed with the root active. */
function reviewedStatus(step: SetupStep) {
  const done = step !== "approve";
  return { safe: SAFE.name, safe_address: SAFE.safe, module: SAFE.module, chain: "base", chain_id: 8453, safe_tx_hash: REVIEWED.safe_tx_hash,
    reviewed_nonce: 3, nonce_matches: !done, simulation: null, reviewed_root: fakeHash(0x2007),
    execution_status: done ? "confirmed" : "pending",
    execution: done ? { transaction_hash: fakeHash(0xe8ec), block_number: 21_000_120, block_hash: fakeHash(0xb10c) } : null,
    postconditions: { root_matches: done, module_enabled: done, operator_active: done },
    local_root_active: done, execution_postconditions_met: done, owner_exported: false, proposal_answer: null,
    next: done ? "Your setup is active." : "Approve the setup in your wallet." };
}
/** The wallet's current balances, as the funding step reads them. */
function funded(): boolean {
  const at = (globalThis as { __orbitDesignProtectAt?: number }).__orbitDesignProtectAt;
  return at ? Date.now() - at > 13000 : true;
}
function fundingBalances() {
  const scope = { safe: SAFE.name, expected_safe: SAFE.safe, expected_chain_id: 8453, module: SAFE.module };
  return { scope, safe: SAFE.name, chain: "base", chain_id: 8453, safe_address: SAFE.safe, module: SAFE.module,
    block: 21_000_200, block_hash: fakeHash(0xb20c), observed_at: new Date().toISOString(), data_age_seconds: 0,
    // The owner's deposit lands about 8 s after protection turns on (the protect replay); the static done step shows it funded.
    balances: [{ address: TOKENS.usdc, symbol: "USDC", decimals: 6, ...(funded() ? { raw: "250000000", amount: "250" } : { raw: "0", amount: "0" }) }],
    feeds: [{ address: TOKENS.usdc, symbol: "USDC" }],
    balance_observation: { status: "observed", complete_for_requested_tokens: true, universe: "known_active_feeds_and_root_tokens" },
    feed_inventory: { complete: true, note: "All active feeds listed." } };
}
/** The guardian's funding plan: a little gas from the operator wallet, then the watchdog turns on. */
function protectionPlan(step: SetupStep) {
  const on = step === "done";
  return { scope: { safe: SAFE.name, chain: "base", chainId: 8453, address: SAFE.safe }, revision: "g1", available: true,
    reason: on ? "Your guardian already has enough gas." : "Your guardian needs a little gas to watch the wallet.",
    lastEnable: on ? "confirmed" : "none", lastEnableRevision: "g1",
    // v018: the server says why the guardian gas is already approved; the page auto-enables only on this field.
    already_approved_by: on ? "nothing_to_send" : "setup_permission",
    route: on ? "already_funded" : "safe_permission", sourceAddress: on ? OPERATOR : SAFE.safe, guardianAddress: GUARDIAN, nativeSymbol: "ETH",
    amountBaseUnits: on ? "0" : "4500000000000", operatorBalanceBaseUnits: "850000000000000", operatorReserveBaseUnits: "500000000000000",
    estimatedFeeBaseUnits: "30000000000", conversion: null };
}

/** The first limits, as Orbit drafts them from the limits step (Cautious, $5,000): a pending global proposal with the
 *  server's display rows and an exact message to sign. Fake hashes only. */
export function setupLimitsProposal() {
  const t = now();
  return {
    id: "prop-setup-limits", origin: "owner_console", machine: "*global*", status: "pending", schema: "g1",
    created_unix: t - 60, expires_unix: t + 2 * 86400,
    mandate_toml: "[global.caps]\nper_tx = \"500.00\"\ndaily_deployment = \"1250.00\"\n",
    diff_json: JSON.stringify({ changes: [{ field: "caps.per_tx", from: null, to: "500.00", loosening: true }, { field: "caps.daily_deployment", from: null, to: "1250.00", loosening: true }] }),
    message_to_sign: "makinaX GLOBAL mandate ACTIVATION\nsafes: " + SAFE.name + "\nmandate_keccak: " + fakeHash(0x5e7),
    rows: [
      { label: "Covers your wallets on", value: "Base" },
      { label: "Per-action cap", value: "$500.00" },
      { label: "Daily deployment", value: "$1,250.00" },
      { label: "Actions per day", value: "10" },
      { label: "Asks you first above", value: "$250.00" },
      { label: "Loss limit", value: "3% of your portfolio" },
    ],
    scope: [{ safe: SAFE.name, chain: "base", chain_id: 8453, safe_address: SAFE.safe, module: SAFE.module }],
    scope_matches: true,
  };
}

/** Add a network: the same setup status, marked as a network added from the owner's existing wallet. */
export function addChainStatus(status: any, source: { name: string; chain: string; safe: string }, step?: SetupStep) {
  // 17 Nov: under signed limits the new wallet isn't covered; the page's carry-over draft waits to be signed on Approve.
  const carried = status.batch_prerequisites?.mandate ? { mandate: { ...status.batch_prerequisites.mandate, uncovered: true, drafted: true, pending_proposal: true, answers_needed: false } } : {};
  const bp = status.batch_prerequisites ? { ...status.batch_prerequisites, ...carried, machine_source: "add_chain_destination",
    add_chain_source: { safe: source.name, address: source.safe, chain_id: source.chain === "mainnet" ? 1 : 8453 } } : status.batch_prerequisites;
  return { ...status, initial_setup: false, initial_chain: null, initial_chain_can_change: false, batch_prerequisites: bp,
    // At the network choice nothing is in progress yet, so the picker (with its spending plan) shows.
    add_chain_in_progress: step === "network" ? [] : [{ chain: "base", chain_id: 8453 }] };
}
/** get_add_chain_context for the add-network mock: the source as the route names it, Base as the destination. */
export function addChainContext(step: SetupStep, source: { name: string; chain: string; safe: string }, args: any) {
  const s = step === "network" ? null : STATES[step];
  const sourceId = source.chain === "mainnet" ? 1 : 8453;
  return { revision: "addnet-r1",
    source: { machine: source.name, chain: source.chain, chain_id: sourceId, safe: source.safe, owners: ["0x" + "4".repeat(40)], threshold: 1, owner_provenance: "source_safe", current_verified: true },
    destination: { chain: args?.chain ?? "base", chain_id: args?.expected_chain_id ?? 8453, machine: s?.safe ? SAFE.name : (args?.safe ?? null), safe: s?.safe ? SAFE.safe : (args?.expected_safe ?? null),
      resume_status: s ? "in_progress" : "none", current_verified: true },
    return_to: { page: args?.return_to ?? "manage_networks", source_machine: source.name, source_chain_id: sourceId, source_safe: source.safe },
    // The source wallet's owners, read on chain; the page records them without a review step.
    copied_owners: { from_safe: source.name, from_chain: source.chain, owners: ["0x" + "4".repeat(40)], threshold: 1, read_from_chain: true, provenance: "chain" },
    // The source wallet's installed packages, copied to the new network (no packages screen).
    copied_packages: ["dialectic/starter-kit", "dialectic/subscription-payment-rail", "dialectic/orbit-free", "dialectic/gas-top-up"],
    inheritance_requires_review: false };
}

/** Add a network: every setup scope the mock answers with names the source wallet it was added from. */
export function withSource<T>(answer: T, source?: { name: string; chain: string; safe: string }): T {
  if (!source || !answer || typeof answer !== "object") return answer;
  const a = answer as any;
  if (!a.setup_scope) return answer;
  return { ...a, setup_scope: { ...a.setup_scope, source_safe: source.name, source_address: source.safe, source_chain_id: source.chain === "mainnet" ? 1 : 8453 } };
}
