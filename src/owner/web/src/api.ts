// Only explicit API calls carry the bearer; it is never a host-wide cookie.
import {askOrbit, callOrbit, patientKey, patientRead, readLimitMs} from './transport';
import {captureOwnerToken} from './ownerSession';
import {READ_TOOLS,forgetReads,keepForPath,sharedRead} from './sharedReads';
export const TOKEN = captureOwnerToken();

/** A GET is shared (sharedReads.ts); anything else forgets kept reads before and after it. */
function api<T>(path: string, init?: RequestInit): Promise<T> {
  const method = (init?.method ?? 'GET').toUpperCase();
  if (method === 'GET') return sharedRead(`GET ${path}`, () => send<T>(path, init), keepForPath(path));
  forgetReads();
  return send<T>(path, init).finally(forgetReads);
}

async function send<T>(path: string, init?: RequestInit): Promise<T> {
  const patient = patientKey(path, init?.body);
  const ask = (signal?: AbortSignal) => askOrbit(path, {
    ...init,
    ...(signal ? { signal } : {}),
    headers: {
      ...(init?.headers ?? {}),
      Authorization: `Bearer ${TOKEN}`,
      // Every POST says JSON, with or without a body: the endpoint refuses any other POST (its
      // browser guard), so a bodiless button would fail.
      ...(init?.body || (init?.method ?? "GET").toUpperCase() === "POST"
        ? { "Content-Type": "application/json" }
        : {}),
    },
  }, readLimitMs(path, init?.method ?? 'GET'));
  const { res, text } = await (patient ? patientRead(patient, ask) : ask());
  const body = text ? JSON.parse(text) : {};
  if (!res.ok) {
    // The endpoint's error bodies are structured; surface them verbatim.
    const err = new Error(body.error || body.explanation || `HTTP ${res.status}`) as Error & {
      status: number;
      body: any;
    };
    err.status = res.status;
    err.body = body;
    throw err;
  }
  return body as T;
}

export interface BootConfig {
  networks?: NetworkCapability[];
  wc_project_id: string | null;
  page: string;
  /// Which chain Orbit is being set up on, decided SERVER-SIDE from the
  /// default-context machine (`owner::onboarding_chain`). `null` means Orbit
  /// could not name one, which the page says out loud rather than guessing.
  onboarding_chain: string | null;
  /// The served preset columns. `unknown` here on purpose:
  /// the wizard's own boundary (`wizard/presets.ts`) parses and refuses.
  presets: unknown;
}

export interface ProposalScope {safe:string;chain:string;chain_id:number|null;safe_address:string;module:string}
export interface Proposal {
  origin?:'owner_console'|'agent_mcp'|'unknown_legacy';
  scope?:ProposalScope[]|null;
  scope_current?:ProposalScope[]|null;
  scope_matches?:boolean|null;
  change_review?:{before:unknown;after:unknown;base_fingerprint:string;mandate_keccak:string};
  activation?:{state:string;retry_required:boolean};
  /** Informational proposal snapshot; not part of the signed mandate. */
  feed_review?: {
    machines: {
      safe: string;
      chain_id: number;
      tokens: string[];
      unavailable?: string;
      sources: {package_id:string;version:string;manifest_hash?:string;status:string;tokens:string[]}[];
    }[];
  };
  id: string;
  machine: string;
  mandate_toml: string;
  diff_json: string;
  created_unix: number;
  expires_unix: number;
  status: string;
  /**
   * The EXACT EIP-191 string the server will verify — sign this verbatim,
   * never rebuild it. Absent when the server could not determine it (see
   * `message_error`), in which case there is nothing safe to sign.
   */
  message_to_sign?: string;
  /** Why no message could be served. Present only when `message_to_sign` is not. */
  message_error?: string;
  /** "per_chain" | "g1" — which schema this proposal is, decided server-side. */
  schema?: string;
  /**
   * The plain-language terms, rendered SERVER-SIDE (`src/owner/rows.rs`) from
   * the policy engine's own mandate types, so they read the document the way
   * the engine that enforces it does.
   *
   * DISPLAY ONLY. The signature is over `message_to_sign`, which binds
   * keccak256(mandate_toml); nothing here feeds it.
   */
  rows?: { label: string; value: string }[];
  /** Why no rows could be rendered. Present only when `rows` is not. */
  rows_error?: string;
}

export interface Confirmation {
  id: string;
  machine: string;
  human: string;
  [k: string]: unknown;
}

export interface Pending {
  confirmations: Confirmation[];
  proposals: Proposal[];
  breaker_trips: unknown[];
  /** Positions on hold because an action on them could not be checked for loss. */
  breaker_holds?: { machine: string; positions: number; owner_only?: number }[];
}

export interface OwnersInfo {
  machine: string;
  safe: string;
  /** null = the Safe owner set could not be read on-chain (guard degrades). */
  owners: string[] | null;
  threshold?: number | null;
  note?: string;
  /** A global mandate: who can activate it (one signature, an owner of every Safe). */
  who_signs?: string;
}

/** Every distinct outcome the activate endpoint returns. */
export interface ApproveResult {
  approved: boolean;
  outcome?: string;
  error?: string;
  explanation?: string;
  /** True when Orbit couldn't check the signature just now (e.g. its owner read failed): the same signature may be sent again. */
  retryable?: boolean;
  message_to_sign?: string;
  policy?: { active?: boolean; mandate_version?: number; activated_at?: string };
}

/** The active G1 (global) mandate, and how to roll it back. */
export interface GlobalMandateInfo {
  coverage?: {status:"covered"|"partial"|"unknown";verification:"active_signed_scope"|"unknown";safes:{safe:string;chain:string;chain_id:number|null;address:string;status:"covered"|"uncovered"|"unknown"}[];uncovered_safes:string[]};
  active: boolean;
  schema: string;
  /** Without global limits: whether any Safe still has limits of its own. */
  per_safe_limits?: boolean;
  version?: number;
  safes?: string[];
  caps?: Record<string, unknown>;
  rows?: {label:string;value:string}[];
  activated_at?:string; activated_by?:string; source?:string;
  /** The EXACT EIP-191 string that rolls the fleet back — its OWN domain. */
  deactivation_message_to_sign?: string;
  explanation?: string;
  note?: string;
}

export interface DeactivateResult {
  deactivated: boolean;
  error?: string;
  explanation?: string;
  note?: string;
  rolled_back_version?: number;
  safes?: string[];
}

/**
 * The Owner Console: ONE route, `POST /api/console/<tool>`, whose
 * body is the tool's own JSON args and whose answer is the tool's own JSON —
 * the server runs the SAME `#[tool]` method the agent's MCP call runs. The
 * page renders what comes back and never rewords a refusal: on !ok the `api`
 * helper already throws the server's `error` string verbatim.
 */
/**
 * The typed data a console refusal carries (`{code, ...}` from the tool's
 * error), wherever the helper that threw put it. Surfaces read this, never
 * the message.
 */
export function refusalData(e: unknown): { code?: string; cause?: string | null; retry?: boolean } | null {
  const holder = e as { body?: { data?: unknown }; data?: unknown } | null;
  const data = holder?.body?.data ?? holder?.data;
  return data && typeof data === "object" ? (data as { code?: string; cause?: string | null; retry?: boolean }) : null;
}

/** `fresh`: a setup step waiting for progress made outside this page; never answered from a kept copy. */
export const consoleCall = <T>(tool: string, input: unknown = {}, opts?: { fresh?: boolean }): Promise<T> => {
  const body = JSON.stringify(input ?? {});
  const call = () => send<T>(`/api/console/${tool}`, { method: "POST", body });
  if (tool in READ_TOOLS) return sharedRead(`console ${tool} ${body}`, call, READ_TOOLS[tool], Date.now, !!opts?.fresh);
  forgetReads();
  return call().finally(forgetReads);
};

/**
 * The same call, but the answer as the RAW TEXT the server sent, plus the
 * parsed body. For a field the owner will SAVE AS A FILE (the Tx-Builder
 * batch), the bytes must be the server's own — re-serializing in the browser
 * would make the downloaded file a second producer of the batch.
 */
export async function consoleCallRaw(tool: string, input: unknown = {}): Promise<{ text: string; body: any }> {
  let res: Response, text: string, body: any;
  try {
    res = await callOrbit(`/api/console/${tool}`, {
      method: "POST",
      headers: { Authorization: `Bearer ${TOKEN}`, "Content-Type": "application/json" },
      body: JSON.stringify(input ?? {}),
    });
    text = await res.text();
    body = text ? JSON.parse(text) : {};
  } catch (e) {
    // No answer, or half of one: whether Orbit did it isn't known (see noAnswer).
    throw Object.assign(e instanceof Error ? e : new Error("Orbit didn’t answer."), { noAnswer: true });
  }
  if (!res.ok) {
    const err = new Error(body.error || body.explanation || `HTTP ${res.status}`) as Error & { status: number; data?: unknown };
    err.status = res.status;
    // Typed refusal data (e.g. {code:"credential_setup_required"}) so surfaces never match words.
    err.data = body.data;
    throw err;
  }
  return { text, body };
}

/**
 * Cut the VALUE of a top-level key out of a JSON text, byte-for-byte — a
 * brace/bracket matcher that respects strings and escapes. Returns null when
 * the key is absent or its value is not an object/array (a `null` batch is
 * "no batch", not an empty file).
 */
export function rawJsonField(text: string, key: string): string | null {
  const needle = `"${key}":`;
  const at = text.indexOf(needle);
  if (at < 0) return null;
  let i = at + needle.length;
  while (i < text.length && /\s/.test(text[i])) i++;
  const open = text[i];
  if (open !== "{" && open !== "[") return null;
  const close = open === "{" ? "}" : "]";
  let depth = 0;
  let inStr = false;
  for (let j = i; j < text.length; j++) {
    const c = text[j];
    if (inStr) {
      if (c === "\\") j++;
      else if (c === '"') inStr = false;
      continue;
    }
    if (c === '"') inStr = true;
    else if (c === open) depth++;
    else if (c === close) {
      depth--;
      if (depth === 0) return text.slice(i, j + 1);
    }
  }
  return null;
}

/** One quick-setup step as `get_onboarding_status` reports it (verbatim strings). */
export interface QuickSetupStep {
  state: string;
  irreversible: boolean;
  verdict: "done" | "not_done" | "unknown" | "contradicted" | "not_evaluated";
  detail?: string;
  receipt?: Record<string, unknown>;
  receipt_error?: string;
}

export interface QuickSetupChain {
  chain: string;
  operator?: string;
  reached: string;
  stopped_because?: string;
  /**
   * The driver's own answer (`onboard::driver::next_action`), verbatim — plus
   * WHO acts and WHICH command (the same shape every other stage carries).
   */
  next: {
    kind: "run" | "wait" | "halt" | "complete";
    state?: string;
    why?: string;
    actor: string;
    command?: string;
    next_action: string;
  };
  steps: QuickSetupStep[];
  not_needed?: string;
  factory_measured?: boolean;
}

/** `get_onboarding_status` — the stage machine plus `quick_setup` per chain. */
export interface NetworkCapability {
  coming_soon?: boolean;
  new_setup_available?: boolean;
  /** Initial setup runs on the first network only; others join through Add chain. */
  initial_setup_available?: boolean;
  initial_setup_note?: string | null;
  /** Left the setup surfaces; the row stays so an existing Safe on it can open Manage. */
  setup_retired?: boolean;
  existing_safe_manage?: boolean;
  native_symbol?: string;
  chain: string;
  chain_id: number;
  environment: string;
  quick_setup: boolean;
  requires_setup_plan?: boolean;
  proposal_transports?: ("safe_service" | "owner_export")[];
  setup_requirements?: string | null;
  existing_safe_config: boolean;
  note: string;
}

export interface BatchPrerequisites {
  /** The owner's reason for the limits step; present only when extra packages were chosen. */
  mandate_why?: string | null;
  /** A reviewed permission update waiting for the owner: its Safe app link and file. */
  root_update?: { state: 'waiting'; primary_action?: { url?: string | null } | null; tx_builder_json: unknown; reviewed_batch?: unknown;
    /** The prepare tool's own sentence for this update, bound to its reviewed batch; absent when it gave none (#367). */
    owner_sentence?: string | null }
    /** A later change the owner executed, which Orbit finishes by itself (not setup). */
    | { state: 'executed' };
  /** Where `machine` came from; only `setup_target` is the Safe being set up. */
  machine_source?: 'setup_target'|'add_chain_destination'|'same_address'|'single_deployed';
  /** The source the add-chain record names, with `add_chain_destination`. */
  add_chain_source?: {safe:string|null;address:string|null;chain_id:number|null}|null;
  credential_payment?: {settlement:string;notice?:string|null};
  required_package_ids?: string[];
  unsupported_packages?: string[];
  unselected_required_packages?: string[];
  package_selection_confirmed?: boolean;
  setup_plan?: {package_ids:string[];proposal_transport:"safe_service"|"owner_export"};
  /** With Hyperliquid Perpetuals in the plan: whether this wallet's market list must still be chosen. */
  perp_market_list?: 'not_yet'|'needed'|'answered'|'skipped';
  proposal_transport?: "safe_service" | "owner_export";
  safe_address: string;
  credential_saved: boolean;
  catalog_access_available?: boolean;
  /**
   * Whether limits stand between preparation and the owner batch. `answers_needed`: the owner still has
   * to answer the limits questions; `pending_proposal`: limits wait for the owner's signature. Null = couldn't be read.
   */
  /** `uncovered` — signed limits exist and don't name this wallet (add-network); the page drafts a carry-over. */
  mandate?: {required:boolean;drafted:boolean|null;pending_proposal:boolean|null;answers_needed:boolean|null;uncovered?:boolean|null};
  /** The owner's wait between the agent's actions; null `chosen_seconds` = not chosen yet (no default). */
  module_wait?: {chosen_seconds:number|null;question:string;options_seconds:number[];/** Whether the page can save the choice for this network; missing = yes. */can_save?:boolean};
  /** The credential fact for THIS Safe; another Safe's key only ever reads wrong_safe_only. */
  credential?: {state:'available'|'missing'|'wrong_safe_only'|'pending_settlement'|'legacy_unscoped'|'unreadable';scope?:'exact'|'legacy_unscoped'|null;checked_safe:string;curator:string;issuance_unavailable?:string|null;unreadable_reason?:string|null};
  /** Ownership handoff from receipts, the typed broadcast record and a live owner read. */
  handoff?: {state:'confirmed'|'not_applicable'|'broadcast_unconfirmed'|'reverted'|'unknown'|'not_started';tx_hash?:string|null;observed_at_unix?:number|null;operator_is_owner?:boolean|null;human_owner_count?:number|null};
  /** Null when the module or operator read failed; never read as "not executed". */
  execution_confirmed: boolean | null;
  /** The first setup finished (executed and activated); a later change being finished doesn't undo it. */
  first_setup_complete?: boolean | null;
  local_root_active?: boolean;
  /** Installed packages declare no positions here — no instruction root is the finished state. */
  configuration_only?: boolean;
  /** Setup finished with swaps only and the first packages can be chosen. */
  first_selection_open?: boolean;
  machine: string;
  chain: string;
  missing_packages: string[];
  packages_ready: boolean;
  composition_available: boolean;
  selection_error?: string | null;
  can_generate: boolean;
  /** The owner batch was already prepared and waits for approval in the Safe app; it is not generated again. */
  owner_batch_ready?: boolean;
  next: string;
}

export interface OnboardingAccess {
  owner_browser: "local" | "user_forward" | "unavailable" | "unknown";
  wizard_available: boolean;
  secure_file_download: boolean;
  source: string;
  reason: string;
}

export interface ProtectionStatus {
  ready: boolean;
  status: string;
  /** Orbit's one word for it, as in `ProtectionNetwork`; an older Orbit omits it. */
  state?: ProtectionNetwork["state"];
  /** The person turned it off on this computer: only their own press may turn it on again. */
  turned_off?: boolean;
  reason: string;
  chain: string;
  /** `sufficient`: Orbit's answer that the guardian can pay for one pause. `floor_base_units` is its full reserve; under it Orbit sends `reserve_advisory` and protection stays on. An older Orbit omits `sufficient`. */
  guardian?: { address: string | null; balance_base_units: string | null; floor_base_units: string | null; sufficient?: boolean; low?: boolean; reserve_advisory?: string | null };
  /** `prepare_watchdog` / `get_protection_plan` with `safe`, `expected_safe`, `expected_chain_id`; an older Orbit sends `run_quick_setup` with the chain. */
  next_action?: { tool: string; args: { chain?: string; safe?: string; expected_safe?: string; expected_chain_id?: number } } | null;
}

/** The Safe's address before it exists, owned by the owner's wallets from creation. */
export interface PredictedSafe { chain: string; address?: string; deployed?: boolean; owned_by?: string; owners?: string[]; threshold?: number | null; waiting_for_fees?: boolean; note?: string; unavailable?: string }
/** Whether setup waits for an access code, and the stored one masked ("ORB-…9QXM"), never in full. */
export interface AccessCodeStatus { needed: boolean; masked: string | null; /** (d) cross-lane: the paid tier the stored code includes (its perk), null when none or unknown. */ perk_tier?: string | null; /** Present only while the last code check was refused for the country: `country_not_supported` with Orbit's sentence. The page shows the sentence in place of the question. */ state?: "country_not_supported"; message?: string }
/** `POST /api/owner/access-code` with `AccessCodeRequest`; `message` is the plain sentence to show. */
export type AccessCodeState = "accepted" | "needs_access_code" | "invalid" | "try_later" | "slow_down" | "country_not_supported" | "residence_check_needed" | "residence_check_pending";
/** The Terms the first setup screen shows, verbatim; `text_hash` is the SHA-256 of `owner_words`. */
export interface TermsStatus { needed: boolean; accepted: boolean; /** Any install (working or blank) without an acceptance of these Terms. */ pending?: boolean; banner?: string; /** Billing's integer version. */ terms_version: number; terms_url: string; /** The Privacy Policy address, when the text carries one. */ privacy_url?: string; owner_words: string; text_hash: string; button: string }
/** `terms` is sent when the owner pressed "Accept Terms and continue"; `code` may be empty when only the Terms are left. */
export interface AccessCodeRequest { code: string; terms?: { terms_version: number; text_hash: string } }
/** `link` comes with the two residence states only: the curator's page where the owner confirms their country; `message` ends with it. */
export interface AccessCodeAnswer { state: AccessCodeState; message: string; link?: string }
/** A 401/403/400 from the route (or its browser guard) has no `state`; `message` is the plain sentence ("Refresh this page, then try again." for a token or origin problem). */
export interface AccessCodeRefusal { error: string; message: string }
export interface OnboardingStatus {
  /** Orbit can't confirm this wallet is the user's: nothing is finished or asked for on it. */
  ownership_not_confirmed?: boolean;
  /** The owner's RPC usage setting; `checks_every_s` is how often Orbit checks the accounts in the background. */
  rpc_usage?: {mode?: string; checks_every_s?: number} | null;
  /** Always present; while `needed`, the first stage is `access_code` and setup steps refuse with `access_code_needed`. */
  access_code?: AccessCodeStatus;
  /** Orbit's Terms; while `needed`, the first setup screen shows them with "Accept Terms and continue". */
  terms?: TermsStatus;
  predicted_safe?: PredictedSafe;
  /** On add-network, whether signed limits are active and whether they name a wallet on this network yet. */
  add_chain?: { owners_copied?: boolean; mandate?: { active?: boolean; uncovered?: boolean } | null } | null;
  setup_resume?: import('./wizard/envelope').SetupScopeIdentity | null;
  setup_resume_error?: string;
  protection?: ProtectionStatus;

  onboarding_surface?: "wizard" | "chat" | null;
  onboarding_access?: OnboardingAccess;
  /** blocks_setup:false means the backup never holds setup up; ask_after_setup:true asks for it once setup is done. */
  recovery_backup?: { required: boolean; saved_by_user: boolean; keys?: { role: string; address: string }[]; error?: string; blocks_setup?: boolean; ask_after_setup?: boolean };
  /** Whether Orbit can unlock the agent's saved wallet. */
  operator_signer?: { state: 'live' | 'absent' | 'locked' | 'not_loaded' };
  /** The package-access fee folded into first-setup funding; null when not included. The auto-pay cap. */
  operator_funding?: { package_access_included_wei?: string | null; /** The network's native gas unit, as Orbit names it (ETH, HYPE). */ asset?: string | null };
  initial_corridor?: boolean;
  batch_prerequisites?: BatchPrerequisites;
  initial_setup?: boolean;
  initial_chain?: string | null;
  /** A chain recorded before the Base-only boundary with nothing started; the picker shows again. */
  initial_chain_superseded?: string | null;
  initial_chain_can_change?: boolean;
  networks?: NetworkCapability[];
  /** null when no safe is selected (blank slate); `safe_note` then says why. */
  safe: string | null;
  safe_note?: string;
  quick_setup: Record<string, QuickSetupChain>;
  quick_setup_note?: string;
  stages?: {
    stage: string;
    label: string;
    state: string;
    actor: string;
    what: string;
    next_action?: string;
    blocking_reason?: string;
    contact?: string;
  }[];
  summary?: string;
  ready?: boolean;
  readiness_note?: string;
}

/** `list_operations` rows, as served (plus the server's `disposition`). */
export interface ActivityMetadata {
  safe_address?: string | null;
  protocol?: string | null;
  category?: "actions" | "operations" | "subscription_payments" | "safe_events" | "mandate_events" | null;
  kind: string | null;
  label: string | null;
  chain: string | null;
  transaction_url: string | null;
  source: "execution" | "operation" | "event" | "unknown";
}

export interface OperationRow {
  bridge_refresh?: {safe:string;expected_safe:string;expected_chain_id:number;operation_id:string;expected_revision:string}|null;
  activity?: ActivityMetadata;
  id: string;
  machine: string;
  kind: string;
  status: string;
  reason_code?: string | null;
  reason?: string | null;
  remediation?: string | null;
  tx_hash?: string | null;
  created_unix: number;
  updated_unix: number;
  disposition?: string;
}

export interface OperationsList {
  next_cursor?: string | null;
  coverage?: string;
  since_unix: number;
  status_filter?: string | null;
  limit: number;
  count: number;
  truncated: boolean;
  operations: OperationRow[];
}

/** `list_executions` rows, as served. */
export interface ExecutionRow {
  activity?: ActivityMetadata;
  idempotency_key: string;
  safe: string;
  initiator: string;
  sim_receipt_id: string;
  tx_hash?: string | null;
  status: string;
  gas_used?: number | null;
  block?: number | null;
  ts_unix: number;
  mandate_verdict: unknown;
  mandate_verdict_note?: string | null;
  review?: { pending_id: string; status: string; mode: string; reason: string; target: string } | null;
  result: unknown;
}

export interface ExecutionsList {
  next_cursor?: string | null;
  coverage?: string;
  since_unix: number;
  safe_filter?: string | null;
  limit: number;
  count: number;
  truncated: boolean;
  executions: ExecutionRow[];
  note?: string;
}

/** `get_billing_status`: one entry per curator, the curator's own picture under `billing`. */
export interface BillingCurator {
  curator: string;
  package_access?: {status: "verified" | "unknown"; rank?: number};
  payment_progress?: {state?: string; next?: string};
  package_id: string;
  endpoint: string;
  key_source?: "package_record" | "curator_store" | null;
  key_scope?: string | null;
  read: "reported" | "refused" | "unanswered" | "no_key";
  note?: string;
  http_status?: number;
  curator_says?: string;
  safe_binding?: { matches: boolean | null; curator_says?: string; note?: string };
  /** Orbit's one billing line for this curator; every other sentence agrees with it. */
  status_line?: string;
  /** The paying Safe's Base USDC against the curator's price for the next renewal. */
  renewal_funds?: { status: "short" | "enough" | "unchecked"; balance?: string; amount?: string; next_payment_due?: number; note?: string };
  /** The plan in one word (`current`, `due`, `ended`, …) with its tier and when its next payment is due (the end of
   *  the period paid for; Orbit sends no later date); rules_read's billing() words it. */
  plan?: { status?: string; tier?: string | null; next_payment_due?: string | null; ended_paid_tier?: string };
  /** A collected payment the issuer has not indexed yet. */
  access_activating?: boolean;
  access_note?: string;
  /** The curator's body, every layer as reported, without any date later than the end of the paid period. */
  billing?: {
    subscriber?: string;
    mode?: string;
    payment_judging?: boolean | null;
    safe?: string | null;
    indexed_as_of?: string | null;
    effective_tier?: { id?: string; rank?: number; paid_rank?: number | null; granted_rank?: number; grant_source?: string | null };
    layers?: {
      tier?: string;
      rank?: number;
      state?: string;
      entitled?: boolean;
      last_payment_at?: string | null;
      next_payment_due?: string | null;
      paid_terms?: Record<string, unknown>;
    }[];
    [k: string]: unknown;
  };
}

/** A subscription collection, review or reconciliation briefly
 * holds the lock; the server refuses with this typed code, and a read asks
 * again rather than reporting a failed read. */
export function subscriptionBusy(error: unknown): boolean {
  return (error as { data?: { code?: string } } | null)?.data?.code === "subscription_busy";
}
export async function retryWhileBusy<T>(call: () => Promise<T>, tries = 8, delayMs = 1000): Promise<T> {
  for (let attempt = 1; ; attempt++) {
    try { return await call(); }
    catch (error) {
      if (!subscriptionBusy(error) || attempt >= tries) throw error;
      await new Promise(resolve => setTimeout(resolve, delayMs));
    }
  }
}

export interface BillingStatus {
  /** A collection or reconciliation was in progress; this is the last known picture. */
  in_progress?: boolean;
  safe: string;
  safe_source: string;
  /** Null for the zero placeholder `orbit-mcp init` writes: no Safe yet. */
  safe_address: string | null;
  /** "No Safe is set up yet." beside a null `safe_address`. */
  safe_note?: string;
  curators: BillingCurator[];
  observed_at?: string;
  refresh_index?: boolean;
  payment_history_coverage?: string;
  note?: string;
  /** The one top-level billing line. */
  status_line?: string;
}

/** `get_history` with `view: "events"`. */
export interface EventsList {
  truncated?: boolean;
  next_cursor?: string | null;
  coverage?: string;
  order?: string;
  safe: string;
  from_unix: number;
  to_unix: number;
  synced_through_block?: number | null;
  count: number;
  events: { id?: string; activity?: ActivityMetadata; block: number; ts?: number | null; kind: string; initiator: string; tx_hash: string; payload: unknown }[];
}

export const getConfig = () => api<BootConfig>("/api/config");
export const getProposal = (id:string) => api<{proposal:Proposal}>(`/api/proposals/${encodeURIComponent(id)}`,{cache:"no-store"});
export const getPending = () => api<Pending>("/api/pending");
/** The owner's own lift of a loss-check hold: the existing token-gated reset. */
export const liftLossCheckHold = (machine: string) =>
  api<{ reset: boolean }>(`/api/breaker/${encodeURIComponent(machine)}/reset`, { method: "POST", body: "{}" });
/** POST /api/proposals/{id}/reject: decline a pending mandate proposal. Nothing was signed, so nothing changes. */
export const rejectProposal = (id: string) => api<{ rejected: boolean; outcome: string; proposal_id: string }>(`/api/proposals/${encodeURIComponent(id)}/reject`, { method: "POST", body: "{}" });
export const getOwners = (id: string) => api<OwnersInfo>(`/api/proposals/${id}/owners`);
export const getGlobalMandate = () => api<GlobalMandateInfo>("/api/global-mandate");

/**
 * Roll the fleet back to per-chain mandates. A LOOSENING — it removes every
 * global-NAV cap at once — so it needs a Safe-owner signature over its own
 * domain, exactly like activation. There is deliberately no agent-facing path
 * to this.
 */
export function deactivateGlobal(signature: string, signerAddress?: string) {
  const body: Record<string, string> = { signature };
  if (signerAddress) body.signer_address = signerAddress;
  return callOrbit("/api/global-mandate/deactivate", {
    method: "POST",
    headers: { Authorization: `Bearer ${TOKEN}`, "Content-Type": "application/json" },
    body: JSON.stringify(body),
  }).then(async (r) => (await r.json()) as DeactivateResult);
}

export function approve(id: string, signature: string, signerAddress?: string) {
  const body: Record<string, string> = { signature };
  if (signerAddress) body.signer_address = signerAddress;
  // 4xx bodies are meaningful outcomes, not just failures — return the body
  // for BOTH ok and !ok so the UI can render "already_approved" etc.
  return callOrbit(`/api/proposals/${id}/approve`, {
    method: "POST",
    headers: { Authorization: `Bearer ${TOKEN}`, "Content-Type": "application/json" },
    body: JSON.stringify(body),
  }).then(async (r) => (await r.json()) as ApproveResult);
}

export function quickSetupChains(status: OnboardingStatus | null): string[] {
  return Object.keys(status?.quick_setup ?? {}).filter((chain) =>
    status?.networks?.find((network) => network.chain === chain)?.quick_setup !== false);
}

export interface RpcSettingsRow { chain: string; chain_id: number | null; active_endpoints: string[]; saved_endpoints: string[]; activation_pending: boolean; editable: boolean; /** sf-conngate: the saved list was changed outside Orbit; the approved one stays in use. */ not_approved?: boolean; /** F3: no owner signature has shown these connections yet; saving them asks for the wallet. */ awaiting_owner?: boolean; /** From the last health read; null before the first. */ reachable: boolean | null }
export interface RpcSettingsOverview { revision: string; rows: RpcSettingsRow[]; environment_managed: boolean; /** sf-conngate: one quiet sentence when a row is `not_approved` (or, F3, `awaiting_owner`). */ notice?: string }
export const getRpcSettings = () => api<RpcSettingsOverview>('/api/settings/rpcs', {cache:'no-store'});
export interface Observation<T> { status: 'observed' | 'unknown'; value: T | null; reason: string | null }
export interface RoleWallet { address: string | null; registered: Observation<boolean>; native_balance_wei: Observation<string> }
export interface DelegatePage { status:'observed'|'unknown'; rows:{safe:string|null;delegate:string;delegator:string;label:string}[]; total:number|null; offset:number; next_offset:number|null; complete:boolean; reason:string|null }
export interface SafeSettings {
  machine:string; kit_version:string; chain:string; chain_id:number|null; safe:string; module:string;
  safe_url:string|null; explorer_url:string|null; settings_url:string|null; native_symbol:string|null; observed_at:string;
  onchain:{block:number|null;owners:Observation<string[]>;threshold:Observation<number>;module_enabled:Observation<boolean>;operator:RoleWallet;guardian:RoleWallet};
  watchdog?:Observation<boolean>;
  queried_delegator:string|null; proposers:DelegatePage; proposer_owner_check:'current_owners_verified'|'owner_membership_unknown';
  /** Whether the wallets shown are the ones Orbit has on record. */
  owners_record?:'confirmed'|'needs_confirmation'|'unknown';
  /** Connected, and Orbit can't confirm it is the user's: its address isn't shown to copy. */
  ownership_not_confirmed?:boolean;
  /** Where the protection wallet is kept (this computer by default); null when there is none. */
  guardian_kept?:GuardianKept|null;
  /** The last protection wallet move and whether the wallet's module has agreed to it; absent without one. */
  guardian_move?:GuardianMoveStatus;
}
export interface GuardianMoveStatus { in_effect:boolean|null; new_guardian:string; old_guardian_still_authorized:boolean|null; tell_the_user:string|null }
export type GuardianKept='this_computer'|'another_device';
export type GuardianPlace={kept_on:'this_computer'}|{kept_on:'another_device';guardian_address:string};
/** Keep the protection wallet on another device, or on this computer again. Once a wallet is set up the
 *  owner confirms it with their wallet (ownerSign.ts asks, then repeats this request). */
/** DIA-3417 / DIA-3544: the owner's answers about Orbit's Hyperliquid key. Resuming and turning "I also trade this account myself" on ask for the owner's wallet (the page's signing step); off and "Got it" are one click. */
export const hyperliquidResume=(machine:string)=>api<{ok:boolean;sentence:string}>(`/api/hyperliquid/${encodeURIComponent(machine)}/resume`,{method:'POST',cache:'no-store',body:'{}'});
export const hyperliquidSelfTrading=(machine:string,on:boolean)=>api<{ok:boolean;sentence:string}>(`/api/hyperliquid/${encodeURIComponent(machine)}/self-trading`,{method:'POST',cache:'no-store',body:JSON.stringify({on})});
export const hyperliquidNoticeSeen=(machine:string)=>api<{ok:boolean;sentence:string}>(`/api/hyperliquid/${encodeURIComponent(machine)}/notice-seen`,{method:'POST',cache:'no-store',body:'{}'});
export const saveGuardianPlace=(machine:string,place:GuardianPlace)=>api<{changed:boolean;kept_on:GuardianKept;tell_the_user:string;safe_change?:{needed:boolean;staged?:boolean}}>(`/api/settings/guardian/${encodeURIComponent(machine)}`,{method:'POST',cache:'no-store',body:JSON.stringify(place)});
export interface WalletsConfirmation { confirmed:boolean; signature_required?:boolean; message_to_sign?:string; explanation?:string; error?:string }
/** Confirm the wallets the page shows; a second call carries the signature when asked. */
export const confirmSafeWallets = (machine:string,owners:string[],threshold:number,signature?:string,signerAddress?:string) => api<WalletsConfirmation>(`/api/settings/safe/${encodeURIComponent(machine)}/wallets/confirm`,{method:'POST',body:JSON.stringify(signature?{owners,threshold,signature,...(signerAddress?{signer_address:signerAddress}:{})}:{owners,threshold})});
export const getSafeSettings = (machine:string,offset=0,delegator:string|null=null) => api<SafeSettings>(`/api/settings/safe/${encodeURIComponent(machine)}?offset=${offset}${delegator?'&delegator='+encodeURIComponent(delegator):''}`,{cache:'no-store'});
export const saveRpcSettings = (chain: string, endpoints: (string | {retain_index:number})[], revision: string) => api<{saved:boolean;reload_required:boolean;notice?:string}>('/api/settings/rpcs', {method:'POST',body:JSON.stringify({chain,endpoints,revision})});
export interface ModuleFeedRoute { registered:boolean;first:string;second:string }
export interface SwapperTargets { approval:string;execution:string }
export interface ModuleState { root:string;mode:number;accounting_currency:string;feeds:Record<string,ModuleFeedRoute>;feed_thresholds_seconds:Record<string,string>;swappers:Record<string,SwapperTargets> }
export interface ModuleSnapshot { machine:string;chain:string;chain_id:number;safe:string;module:string;block:number;inventory_complete:boolean;inventory_note:string;state:ModuleState }
export interface FeedLeg {feed:string;staleness_seconds:number}
export type ModuleEdit = {kind:'set_feed';token:string;first:FeedLeg;second:FeedLeg|null}|{kind:'remove_feed';token:string}|{kind:'set_swapper';id:number;adapter:string;input_token:string;output_token:string;input_amount_raw:string}|{kind:'remove_swapper';id:number};
export interface ModuleReview {id:string;created_at:number;edit:ModuleEdit;before:ModuleSnapshot;after:ModuleState;warnings:string[];affected_known_tokens:string[];feed_evidence?:{token_decimals:number;legs:{feed:string;description:string;decimals:number;answer_raw:string;updated_at:number}[]}|null}
export interface ModuleOverview {machine:string;safe_url?:string|null;snapshot:ModuleSnapshot|null;snapshot_error:string|null;read?:{status:'fresh'|'stale'|'unread';observed_at:number|null;reason:string|null};reviews:ModuleReview[];local_swappers:Record<string,number>;/** The token's own symbol per feed token, as Orbit read it; null when unreadable. */feed_symbols?:Record<string,string|null>}
/** One limit of a recipient row (`GET /api/owner/recipients`). `amount` is a plain decimal, null only with kind "none". */
export interface RecipientLimit {amount:string|null;unit:'accounting'|'native';kind:'enforced'|'general'|'none'}
export interface RecipientRow {address:string;label:string|null;role:'operator'|'guardian'|null;source:'transfer_destination'|'gas_top_up';token:string|null;symbol?:string|null;per_transfer:RecipientLimit;per_day:RecipientLimit|null;refused?:'no_cap'|'unreadable_cap'}
export interface Recipients {safe:string;network:string;general:{per_transfer:string|null;per_day:string|null;unit:'accounting'};recipients:RecipientRow[];gas_top_up:'confirmed'|'not_installed'|'unknown'}
export const getRecipients=(safe:string)=>api<Recipients>(`/api/owner/recipients?safe=${encodeURIComponent(safe)}`,{cache:'no-store'});
export const getModuleSettings=(safe:string)=>api<ModuleOverview>(`/api/settings/module/${encodeURIComponent(safe)}`,{cache:'no-store'});
export const moduleSettingsAction=<T>(safe:string,request:unknown)=>api<T>(`/api/settings/module/${encodeURIComponent(safe)}`,{method:'POST',body:JSON.stringify(request)});

export interface SafeServiceSettings { configured:boolean; source:'none'|'managed'|'environment'; editable:boolean; revision:string; origin:string|null; verification:'not_checked' }
export type SafeServiceEdit = {action:'set';revision:string;origin:string;api_key:string}|{action:'remove';revision:string};
/** The owner's own update step. The agent can only bring Orbit to the newest release. */
export interface OrbitVersion { version: string }
export type OrbitVersionChange = { tag: string } | { rollback: true };
export const getOrbitVersion=()=>api<OrbitVersion>('/api/self-update',{cache:'no-store'});
export const changeOrbitVersion=(change:OrbitVersionChange)=>api<{installed:boolean;note:string}>('/api/self-update',{method:'POST',cache:'no-store',body:JSON.stringify(change)});
export const getSafeServiceSettings=()=>api<SafeServiceSettings>('/api/settings/safe-service',{cache:'no-store'});
export const saveSafeServiceSettings=(edit:SafeServiceEdit)=>api<SafeServiceSettings>('/api/settings/safe-service',{method:'POST',cache:'no-store',body:JSON.stringify(edit)});

export interface WatchdogIdentity {safe:string;expected_safe:string;expected_chain_id:number}
export interface WatchdogLocalSettings {poll_interval_s:number;bleed_threshold:number;window_cooldown_multiple:number;max_bleeding_actions:number;max_window_loss:string|null}
export interface WatchdogSettings {
 identity:WatchdogIdentity;scope:{chain_id:number;safe:string;module:string;guardian:string};
 configured:boolean;scope_configured:boolean;desired_revision:string|null;applied_revision:string|null;
 application:'applied'|'unverified'|'not_configured';settings:WatchdogLocalSettings|null;
 process:'live'|'stopped'|'unknown';healthy:boolean;cycle_healthy?:boolean;
 cycle:{pid:number;process_start:string|null;config_digest:string;observed_unix:number;healthy:boolean;error:string|null}|null;
 covered_safes:Array<{name:string;chain:string;safe:string;module:string}>;
 /** Orbit's sentence when this wallet has had no completed check for too long although the watchdog runs; else null. */
 stuck?:string|null;
 /** What happens after this computer restarts. Only `note` is for the owner; `for_agent` is never shown. */
 after_restart?:{starts:string;note:string;command?:string|null;for_agent?:string|null};
 restart_on_host_reboot:boolean;continuity:string;policy_scope:string;next:string;
}
export const getWatchdogSettings=(identity:WatchdogIdentity)=>api<WatchdogSettings>(`/api/settings/watchdog?${new URLSearchParams({safe:identity.safe,expected_safe:identity.expected_safe,expected_chain_id:String(identity.expected_chain_id)})}`,{cache:'no-store'});
export const applyWatchdogSettings=(identity:WatchdogIdentity,revision:string,settings:WatchdogLocalSettings)=>api<WatchdogSettings>('/api/settings/watchdog',{method:'POST',cache:'no-store',body:JSON.stringify({identity,revision,settings})});

export interface ReviewedBatchIdentity {safe:string;expected_safe:string;expected_chain_id:number;safe_tx_hash:string}
/** Orbit's own comparison of the setup that is active now with the one signed after it. `same` null: it couldn't compare. */
export interface SetupsCompared {same:boolean|null;owner_words:string;active_review:ReviewedBatchIdentity|null;only_in_active?:string[];only_in_just_signed?:string[];permissions_differ?:boolean;calls_differ?:boolean}
export interface ReviewedSimulation {status:'verified'|'unverified'|'failed';safe?:string;safe_address?:string;chain_id?:number;safe_tx_hash?:string;historical?:boolean;block_number?:number|null;block_hash?:string|null;reason?:string|null;checks_passed?:number;checks_total?:number;scope?:string;checks?:unknown[]}
export interface ReviewedBatchStatus {safe:string;safe_address:string;module:string;chain:string;chain_id:number;safe_tx_hash:string;reviewed_nonce:number;nonce_matches?:boolean;simulation?:ReviewedSimulation|null;reviewed_root:string;execution_status:'pending'|'not_observed'|'confirmed'|'superseded';superseded?:boolean;execution:{transaction_hash:string;block_number:number;block_hash:string}|null;postconditions:{root_matches:boolean;module_enabled:boolean;operator_active:boolean};local_root_active:boolean;execution_postconditions_met:boolean;next:string;
 /** An earlier approval ran instead of this review, and setup isn't finished with it yet. */
 earlier_setup?:SetupsCompared|null;
 /** The owner already downloaded this change's file. */
 owner_exported?:boolean;
 /** The proposal engine's last answer for this change, kept server-side. */
 proposal_answer?:ProposalAnswer|null}
/** The proposal engine's answer: owner_summary is the owner's sentence; export_allowed alone says whether the file may be used. */
export interface ProposalAnswer {outcome:string;reason_code?:string;owner_summary?:string;export_allowed?:boolean;
 /** On a saved answer only: true while an attempt may be pending (unknown or proposed). */
 file_blocked?:boolean}
/** A saved answer is display text; the file is blocked only while an attempt may be pending. */
export const savedAnswer=(a:ProposalAnswer):ProposalAnswer=>({...a,export_allowed:a.file_blocked!==true});
export const getReviewedBatchStatus=(review:ReviewedBatchIdentity)=>consoleCall<ReviewedBatchStatus>('get_reviewed_batch_status',review);
/** The owner downloaded this change's file. An owner-page route, not an agent tool. */
export const recordOwnerExport=(review:{safe:string;safe_tx_hash:string})=>api<{recorded:boolean}>('/api/onboarding/exported',{method:'POST',body:JSON.stringify(review)});
/** Whether the agent is running or paused (owner-page route, not an agent tool). */
export type AgentRunState = "running" | "paused" | "unknown";
/** Actions in the last 24 hours against the signed daily limit, when there is one. */
export interface ActionsMeter { used: number; limit: number }
/** What the agent may do, from the signed limits (amounts in the accounting currency). */
export interface AgentLimits { per_action?: string | null; per_day?: string | null; ask_above?: string | null; loss_limit_pct?: string | null; actions_per_day?: number | null }
export const getAgentState = () => api<{ state: AgentRunState; actions_today?: ActionsMeter | null }>("/api/owner/agent");
/** The Rules page's read, in plain words (`src/owner/rules_read.rs`). */
export interface RulesRead {
  safe: string; network: string; style: string | null; limits: AgentLimits | null;
  wait_between_trades: string | null;
  uses: { name: string; purpose: string | null }[];
  perp_markets: { state: "none" | "skipped" | "draft" | "chosen"; markets: string[] };
  transfer_destinations: { enabled: boolean; labels: string[] };
  pending: { count: number | null; lines: string[] };
}
export const getRules = (safe: string) => api<RulesRead>(`/api/owner/rules?safe=${encodeURIComponent(safe)}`, { cache: "no-store" });
/** The Billing page's read, in plain words. */
export interface BillingRead {
  plan: string; state: string; state_words: string;
  /** When the next payment is due: the end of the period paid for, and the only end date the page shows. */
  next_payment_due: string | null;
  auto_renew: { on: boolean; words: string };
  status_line: string | null;
  notices: { title: string; detail: string | null }[];
  /** A paid plan that ended while a grant (an access code) keeps another tier on. */
  ended_paid_tier?: string | null;
  /** The country of residence on file for the paid plan (two letters), when Orbit holds it. */
  country?: string | null;
  /** False when this Orbit has no billing service, so payment rows offer no receipt or invoice. */
  receipts?: boolean;
  /** The last renewal payment the curator did not take, as data; the page owns the words and shows them as text. */
  last_collection?: { at?: unknown; outcome: string; amount?: string | null; balance?: string | null } | null;
  /** When the curator last took a payment for this plan; null when it never has. */
  last_payment_at?: string | null;
}
/** The plan layout for one Safe (upgrade only; a smaller plan isn't available yet). */
export interface LayerAdd { package_id: string; name: string; curator: string; min_tier: string; installed?: boolean }
export interface PlanLayout {
  safe: string; current_tier: string; current_words: string; style: string | null; style_needed: boolean;
  layout_move: { adds: LayerAdd[] } | null;
  upgrade: { tier: string; words: string; adds: LayerAdd[]; note: string | null } | null;
  smaller_plan: string | null;
}
export const getPlanLayout = (safe: string) => api<PlanLayout>(`/api/owner/plan-layout?safe=${encodeURIComponent(safe)}`, { cache: "no-store" });
export const getBillingRead = (safe: string) => api<BillingRead>(`/api/owner/billing?safe=${encodeURIComponent(safe)}`, { cache: "no-store" });
/** The owner's Pause and Resume: the same soft pause the agent's own control sets. */
export const setAgentPaused = (paused: boolean) =>
  api<{ state: AgentRunState }>("/api/owner/agent", { method: "POST", body: JSON.stringify({ paused }) });

/** One thing waiting for the owner, in plain words (`src/owner/needs_you.rs`). */
export interface NeedItem {
  id: string;
  kind: "review" | "signature" | "notice";
  title: string;
  detail?: string | null;
  /** A network key ("base"); shown as a small tag. */
  network?: string | null;
  since: number;
  review?: { id: string; mode: string; resolve_after?: number | null; expires_unix: number } | null;
  proposal_id?: string | null;
  reset_safe?: string | null;
  /** A change for the owner's Safe app (an on-chain pause or its lift). */
  batch?: { file_name: string; tx_builder_json: unknown; safe_app_url?: string | null } | null;
  /** Where the item's button goes. */
  open?: "billing" | "wallets" | "connections" | "protection" | "layout" | "hyperliquid" | null;
  open_safe?: string | null;
  /** Set by the page, never sent: the button for an item the page knows how to fix (homeModel `wholeList`). */
  page_action?: { label: string; to: unknown } | null;
  /** Orbit's own record, shown only behind "details". */
  technical?: unknown;
  /** Whether a signature request reached the owner's paired browser; absent when not known. */
  sign_return?: { state: "sent" | "received"; at_unix: number } | null;
  /** Only when two or more not-placed stop-losses for one market are shown: when this one was ordered, or for an older record when it ended. */
  title_at?: { kind: "ordered" | "ended"; at_unix: number } | null;
}
export type ActivityKind = "swap" | "bridge" | "perp" | "position" | "payment" | "wallet_change" | "other";
export type ActivityCategory2 = "done" | "waiting" | "stopped" | "failed" | "progress" | "payment" | "info";
/** One Activity line in plain words (`src/owner/activity_feed.rs`). */
export interface TimelineEntry {
  id: string;
  time: number;
  category: ActivityCategory2;
  /** What sort of thing it was, for filters, whatever the outcome. */
  kind?: ActivityKind;
  title: string;
  line: string;
  network?: string | null;
  review_id?: string | null;
  dismiss_id?: string | null;
  technical?: unknown;
}
export interface HomeSummary {
  agent: { state: AgentRunState; actions_today?: ActionsMeter | null; limits?: AgentLimits | null };
  needs_you: NeedItem[] | null;
  /** The background snapshot (`get_portfolio` with fresh=false), or null when it could not be read. */
  portfolio: unknown;
  activity: TimelineEntry[];
  /** Orbit's Terms while this install hasn't accepted them (the quiet banner); null once accepted. */
  terms?: TermsStatus | null;
  /** Present when `needs_you` is the whole list, the one the paired page gets too (setup, backup, protection and plan
   * items included). `not_read`: what Orbit couldn't check, so an empty list isn't "nothing". */
  overview?: { needs_read?: boolean; not_read?: unknown[] } | null;
  /** One protection status per wallet and network; absent on an Orbit without it. */
  protection?: { networks: ProtectionNetwork[] } | null;
}
/** How a chain read went: `stale` keeps the last good value beside it, `unread` has none. */
export interface ReadState { status: "fresh" | "stale" | "unread"; observed_at: number | null; reason?: string | null }
/** One wallet's protection on one network. The page never decides `action` itself. */
export interface ProtectionNetwork {
  safe: string; address?: string; chain: string;
  state: "on" | "catching_up" | "off" | "needs_restart" | "unknown";
  action?: "turn_on" | "add_fees" | "restart" | "check_again" | null;
  reason?: string | null;
  turned_off?: boolean;
  read?: ReadState | null;
}
export interface TimelinePage { entries: TimelineEntry[]; from: number; to: number; complete: boolean }
export const getHome = () => api<HomeSummary>("/api/owner/home");
export const getNeedsYou = () => api<{ items: NeedItem[] }>("/api/owner/needs-you");
export const getTimeline = (days = 7, before?: number) =>
  api<TimelinePage>(`/api/owner/activity?days=${days}${before ? `&before=${before}` : ""}`);
/** A browser the owner paired for signing (`src/owner/portal_pairings_route.rs`). */
export interface PortalPairing {
  id: string;
  owner: string;
  created_unix: number;
  expires_unix: number;
  last_used_unix?: number | null;
  expired: boolean;
}
export const getPortalPairings = () => api<{ pairings: PortalPairing[] }>("/api/owner/portal-pairings");
/** End one pairing: that browser sees nothing new and can no longer pause. */
export const endPortalPairing = (id: string) =>
  api<{ ended: boolean }>("/api/owner/portal-pairings", { method: "DELETE", body: JSON.stringify({ id }) });
/** Clear a failed attempt that can no longer run. */
export const clearOperation = (id: string) =>
  api<{ cleared: boolean }>("/api/owner/activity/dismiss", { method: "POST", body: JSON.stringify({ id }) });
/** Clear the failed attempts one Activity line shows, with one confirmation. */
export const clearOperations = (ids: string[]) =>
  ids.length === 1
    ? clearOperation(ids[0])
    : api<{ cleared: boolean }>("/api/owner/activity/dismiss", { method: "POST", body: JSON.stringify({ ids }) });
/** An action review, decided on the page (the same routes the chat's relay uses). */
export const decideReview = (id: string, decision: "approve" | "reject") =>
  api<Record<string, unknown>>(`/api/confirmations/${encodeURIComponent(id)}/${decision}`, { method: "POST" });
/** Restart a loss limit that paused new positions. */
export const resetLossLimit = (safe: string) =>
  api<Record<string, unknown>>(`/api/breaker/${encodeURIComponent(safe)}/reset`, { method: "POST" });
/** Pause: the optional on-chain step, per network. */
export interface OnchainLine { safe: string; network: string; state: "paused" | "running" | "sent" | "waiting_for_you" | "unknown"; sentence: string }
export const getOnchain = () => api<{ networks: OnchainLine[] }>("/api/owner/agent/onchain");
export const setOnchain = (action: "pause" | "resume") =>
  api<{ networks: OnchainLine[] }>("/api/owner/agent/onchain", { method: "POST", body: JSON.stringify({ action }) });
/** Stop for good: one view per network. Every sentence and button label comes from the server. */
export interface StopForGoodPart { state: string; sentence: string; buttons?: string[]; keys_left?: string | null }
export interface StopForGoodView {
  safe: string; network: string; network_name: string; state: string;
  sentence?: string; heading?: string; body?: string; line?: string; button?: string;
  close_first?: string | null; other_keys?: string | null; raw_action?: string | null;
  batch?: { file_name: string; tx_builder_json: unknown; safe_app_url?: string | null } | null;
  module?: StopForGoodPart; hyperliquid?: StopForGoodPart | null;
}
export const getStopForGood = () => api<{ networks: StopForGoodView[] }>("/api/owner/stop-for-good");
export const postStopForGood = (action: "prepare" | "check", safe: string, include_others = false) =>
  api<StopForGoodView>("/api/owner/stop-for-good", { method: "POST", body: JSON.stringify(action === "prepare" ? { action, safe, include_others } : { action, safe }) });

/**
 * Adding a network when the agent's Base wallet is
 * short of the gas to move there. Read with `getAddNetworkGasCheck(chain)`;
 * a shortfall of "0" means nothing is needed (`options` is then empty).
 * Wei amounts are decimal strings.
 */
export interface AddNetworkGasTopUp {
  /** A Gas Top Up permission to the agent's Base wallet is in the signed root. */
  installed: boolean;
  amount_per_call_wei: string | null;
  safe_wrapped_native_wei: string | null;
  /** Tokens the Safe holds that Orbit can swap into wrapped native, by display symbol. */
  swappable_from: string[];
  calls_needed: number | null;
  /** The amount the owner confirms: calls_needed × amount_per_call_wei. */
  total_wei: string | null;
  /** The module's swap wait when a swap is needed, else 0; null when unread. */
  wait_seconds: number | null;
  can_orbit_wallet_pay: boolean;
  /** With a Gas Top Up that waits between two sends: the wait, what one send leaves uncovered, and Orbit's sentence for it. */
  min_interval_seconds?: number;
  uncovered_wei?: string;
  limit_note?: string | null;
}
export interface AddNetworkGasCheck {
  chain: string;
  /** Agent wallet (same address on Base). */
  operator: string;
  /** Present only when the Orbit wallet can pay; sent back on confirm. */
  revision: string | null;
  base_balance_wei: string | null;
  needed_wei: string | null;
  shortfall_wei: string;
  /** e.g. "0.0004 ETH". */
  shortfall_native: string | null;
  /** Not priced yet: always null. */
  approx_usd: string | null;
  refusal_code: "source_reserve_short" | "source_gas_short" | null;
  /** The gas route's own sentence, when short. */
  message?: string;
  gas_top_up: AddNetworkGasTopUp | null;
  options: ("orbit_wallet" | "send_yourself")[];
}
export const getAddNetworkGasCheck = (chain: string) =>
  consoleCall<AddNetworkGasCheck>("get_add_network_gas_check", { chain }, { fresh: true });

/** The owner's confirm. 409 data.code: changed | running | unavailable | a gas-route code. */
export const BASE_GAS_TOP_UP_CONFIRM = "/api/onboarding/base-gas-top-up/confirm";
export const confirmBaseGasTopUp = (revision: string, amount_wei: string) =>
  api<{ accepted: true; job: string }>(BASE_GAS_TOP_UP_CONFIRM, {
    method: "POST",
    body: JSON.stringify({ revision, amount_wei }),
  });

export type BaseGasTopUpState = "none" | "swapping" | "topping_up" | "waiting" | "done" | "stopped";
export interface BaseGasTopUpStatus {
  state: BaseGasTopUpState;
  job?: string;
  chain?: string;
  revision?: string;
  calls_done?: number;
  calls_total?: number;
  next_call_at?: number | null;
  base_balance_wei?: string | null;
  shortfall_wei?: string | null;
  /** Plain words, shown as they are. */
  stopped?: string | null;
}
export const getBaseGasTopUpStatus = () =>
  consoleCall<BaseGasTopUpStatus>("get_base_gas_top_up_status", {}, { fresh: true });
/**
 * One owner signature for the spending plan AND the limits.
 * Contract (owner token AND same origin, like every setup approval):
 * 1. POST SETUP_APPROVAL_QUESTION with `{}` asks the one question (valid
 *    for `valid_for_s`, one use). 200: the exact text to sign, every limits
 *    row (`mandate`, show all of them), what the limits do (`limits_change`)
 *    and the parts its one check code binds (with a new Safe's wallets). 409: `two_signatures: true` means use the
 *    existing two steps instead (the plan's approval, then the limits').
 * 2. The owner signs `message_to_sign` byte for byte in their own wallet
 *    (personal_sign / EIP-191).
 * 3. POST SETUP_APPROVAL_APPROVE with `{confirm, signature, signer_address?}`
 *    (`signer_address` only for a contract wallet). 200: `approved`, or
 *    `limits_active_plan_not_approved` (the limits are on; the plan needs its
 *    own approval). 403: the signature isn't from a wallet that controls
 *    every Safe named, or is one Orbit keeps. 409: anything else; ask again.
 * The limits' rows are read as for any proposal (`/api/proposals/{id}`,
 * with `proposal_id` from the question).
 */
export const SETUP_APPROVAL_QUESTION = "/api/onboarding/setup-approval/question";
export const SETUP_APPROVAL_APPROVE = "/api/onboarding/setup-approval/approve";
/** One Safe the approval covers. `not_created_yet`: covered only once created at exactly `address`. `owners` and `threshold`, when present, are the approval keys the signed text names for it (a Safe not created yet: the keys it is created with; a Safe that exists: the keys Orbit has on record); show them. */
export interface SetupApprovalSafe { network: string; chain_id: number; address: string; not_created_yet: boolean; owners?: string[]; threshold?: number }
/** What the one check code binds, each part shown. `check_code` is the code in the text, before the "/". */
export interface SetupApprovalParts {
  plan_digest: string;
  plan_expires_at: number;
  proposal_id: string;
  mandate_keccak: string;
  safes: SetupApprovalSafe[];
  check_code: string;
}
export interface SetupApprovalQuestion {
  status: "needs_owner_signature";
  changed: false;
  /** At most 8 lines; sign it exactly as given. */
  message_to_sign: string;
  /** What the limits do, as the signed text says it: "Limits vN: unchanged, adding your HyperEVM Safe, counted in US dollars", or "Limits v1: at most … per action and … per day, at most … actions an hour and … a day, review above … per action, counted in …; your other first limits as shown to you". */
  limits_change: string;
  /** The currency the limits are counted in, bound into the question: usd-reference | usdc | token:<chain id>:<address> | unknown (first setup only). */
  limits_currency: string;
  /** Every limits row in plain words. Show them all before the owner signs. */
  mandate: { label: string; value: string }[];
  currency_by_safe: string[];
  who_signs: string;
  check_code_parts: SetupApprovalParts;
  /** The connections this signature approves, for networks it first covers: each entry's address without its path (scheme, host, a port that isn't the default; "(not encrypted)" for plain http/ws to another computer). `not_shown`: networks whose connections didn't fit or couldn't be read; the owner approves them with their wallet later. */
  connections?: { shown: { network: string; chain_id: number; addresses: string[]; line: string }[]; not_shown: string[] };
  /** The spending plan, in the same shape get_funding_plan answers (wizard/FundingPlanCard's FundingPlan). */
  plan: unknown;
  proposal_id: string;
  limits_version: number;
  /** Pass back with the signature. */
  confirm: string;
  expires_at: number;
  valid_for_s: number;
}
export type SetupApprovalRefusalCode =
  | "combined_too_long"
  | "combined_not_available"
  | "owner_page_needed"
  | "predicted_safe_owners_differ"
  | "limits_currency_unreadable"
  | "owner_signature_invalid"
  | "operator_signature"
  | "no_common_owner"
  | "confirmation_unknown"
  | "confirmation_expired"
  | "confirmation_changed"
  | "owners_unreadable"
  | "setup_inputs_unreadable"
  | "predicted_safe_changed"
  | "predicted_safe_not_yours"
  | "predicted_from_earlier_install"
  | "factory_not_pinned"
  | string;
/** A refusal body: a plain sentence for the owner, its code, and whether the two separate steps are the way on. */
export interface SetupApprovalRefusal { error: string; code: SetupApprovalRefusalCode; two_signatures: boolean }
export interface SetupApprovalAnswer { confirm: string; signature: string; signer_address?: string }
export type SetupApprovalResult =
  | { status: "approved"; owner_sentence: string; signed_by: string; limits: ApproveResult; plan: unknown; next: string }
  | { status: "limits_active_plan_not_approved"; owner_sentence: string; signed_by: string; limits: ApproveResult; next: { tool: string; args: Record<string, never> } };
/** Ask the one question. A 409 throws with `body` as SetupApprovalRefusal. */
export const askSetupApproval = () =>
  api<SetupApprovalQuestion>(SETUP_APPROVAL_QUESTION, { method: "POST", body: "{}" });
/** Answer it with the owner's signature. A 403/409 throws with `body` as SetupApprovalRefusal. */
export const answerSetupApproval = (answer: SetupApprovalAnswer) =>
  api<SetupApprovalResult>(SETUP_APPROVAL_APPROVE, { method: "POST", body: JSON.stringify(answer) });
