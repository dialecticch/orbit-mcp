import {callOrbit} from '../transport';
import {chainName} from '../console/ChainIcon';
// The endpoint's answer: turns a transport into one of seven outcomes.
//
// This module has its own fetch instead of the console's `api()` helper, which throws on any non-200 and JSON-parses the
// body; that would collapse "Orbit is not running" and "something that is not Orbit answered" into one error.
//
// `unreachable` and `malformed` are consumer-only: if either arrives over the wire it is refused, on provenance rather
// than shape, so a reachable server cannot suppress a real rail by claiming the reader's connection is down.

import { parseWizardState } from "./adapter";
import type { Actor, WizardState } from "./types";

/// The contract's endpoint path. Asserted equal to `envelope.json`'s `endpoint.path` by the contract suite.
export const RAIL_PATH = "/api/onboarding/rail";

export type Envelope =
  | { outcome: "rail"; chain: string; rail: WizardState }
  | { outcome: "not_started"; chain: string; why: string }
  | { outcome: "could_not_observe"; chain: string; why: string; actor: Actor }
  | { outcome: "not_addressable"; chain: string; why: string; actor: Actor }
  | { outcome: "invalid_rail"; chain: string; why: string; actor: Actor }
  | { outcome: "unreachable"; chain: string; why: string; actor: Actor }
  | { outcome: "malformed"; chain: string; why: string; actor: Actor };

const ACTORS = ["kit", "user", "curator"];
/// Consumer-only: outcomes a thing cannot truthfully say about itself.
const CONSUMER_ONLY = ["unreachable", "malformed"];
const WITH_ACTOR = ["could_not_observe", "not_addressable", "invalid_rail", "unreachable", "malformed"];

function refuse(what: string): never {
  throw new Error(
    `onboarding envelope: ${what}. The wizard refuses an answer it cannot describe honestly — ` +
      `guessing here would put a confident wrong thing in front of someone who has no rail to ` +
      `check it against.`,
  );
}

function str(v: unknown): string | null {
  return typeof v === "string" && v.length > 0 ? v : null;
}

/// Parse one envelope.
///
/// `fromWire` is the provenance half: the same bytes are valid from this side and banned from the endpoint.
export function parseEnvelope(payload: unknown, fromWire: boolean): Envelope {
  const p = (payload ?? {}) as Record<string, unknown>;
  const outcome = str(p.outcome);
  if (!outcome) refuse("arrived with no `outcome` — the tag is what says which of the seven this is");

  // An answer that does not say what it is about can only be checked against what the caller believed.
  const chain = str(p.chain);
  if (!chain) refuse(`\`${outcome}\` carries no \`chain\` — an answer that does not say what it is about`);

  if (fromWire && CONSUMER_ONLY.includes(outcome)) {
    refuse(
      `\`${outcome}\` arrived OVER THE WIRE, and it is a thing a server cannot truthfully say ` +
        `about itself — a reachable thing claiming to be unreachable would let any intervening ` +
        `server suppress a real rail`,
    );
  }

  if (outcome === "rail") {
    if (p.rail === undefined || p.rail === null) {
      refuse("`rail` says a rail exists and carries none — a rail built from nothing is not a rail");
    }
    // The rail goes through the same boundary as ever, so every refusal one layer down stays a refusal inside an envelope.
    return { outcome: "rail", chain, rail: parseWizardState(p.rail) };
  }
  if (p.rail !== undefined) {
    refuse(
      `\`${outcome}\` carries a rail — the tag already said whether one exists, and two ` +
        `statements about one fact is how a consumer picks the wrong one`,
    );
  }

  const why = str(p.why);
  if (!why) refuse(`\`${outcome}\` has no \`why\` — an outcome with nothing to read is a dead end`);

  if (!WITH_ACTOR.includes(outcome)) {
    if (outcome !== "not_started") refuse(`carries an unknown outcome \`${outcome}\``);
    return { outcome: "not_started", chain, why };
  }
  const actor = str(p.actor);
  if (!actor || !ACTORS.includes(actor)) {
    refuse(`\`${outcome}\` carries actor \`${String(p.actor)}\`, which is not one of ${ACTORS.join(" | ")}`);
  }
  return { outcome, chain, why, actor } as Envelope;
}

/// Ask Orbit for the rail, and turn every way that can fail into one of the same seven answers.
export type SetupScopeIdentity = {
  chain: string; chain_id: number; safe?: string | null; address?: string | null;
  module?: string | null; source_safe?: string | null; source_address?: string | null;
  source_chain_id?: number | null;
};
/** The scope is transport metadata; the inner envelope keeps its closed vocabulary. */
export function parseScopedEnvelope(payload: unknown): {envelope: Envelope; setup_scope: SetupScopeIdentity} {
  if (!payload || typeof payload !== 'object' || Array.isArray(payload)) refuse('a scoped envelope must be an object');
  const {setup_scope, ...inner} = payload as Record<string, unknown>;
  if (!setup_scope || typeof setup_scope !== 'object' || Array.isArray(setup_scope)) refuse('setup_scope is required');
  const scope = setup_scope as Record<string, unknown>;
  const fields = ['chain','chain_id','safe','address','module','source_safe','source_address','source_chain_id'];
  if (Object.keys(scope).some(key=>!fields.includes(key))) refuse('setup_scope carries an unknown field');
  if (!str(scope.chain) || !Number.isSafeInteger(scope.chain_id) || Number(scope.chain_id)<=0) refuse('setup_scope network identity is invalid');
  for (const key of ['safe','source_safe']) if (scope[key]!=null && !str(scope[key])) refuse(`setup_scope ${key} is invalid`);
  for (const key of ['address','module','source_address']) if (scope[key]!=null && (typeof scope[key]!=='string' || !/^0x[0-9a-fA-F]{40}$/.test(scope[key] as string))) refuse(`setup_scope ${key} is invalid`);
  if (scope.source_chain_id!=null && (!Number.isSafeInteger(scope.source_chain_id) || Number(scope.source_chain_id)<=0)) refuse('setup_scope source chain is invalid');
  const envelope = parseEnvelope(inner,true);
  if (Object.keys(inner).some(key=>!Object.prototype.hasOwnProperty.call(envelope,key))) refuse('scoped envelope carries an unknown outcome field');
  if (scope.chain!==envelope.chain) refuse('setup_scope differs from the envelope network');
  return {envelope,setup_scope:scope as SetupScopeIdentity};
}

/** Preserve validated deployment scope through both production rail transports. */
export function scopedRail(value: ReturnType<typeof parseScopedEnvelope>): Envelope {
  return value.envelope.outcome==='rail'
    ? {...value.envelope,rail:{...value.envelope.rail,setupScope:value.setup_scope}}
    : value.envelope;
}

export async function fetchRail(chain: string, token: string, signal?: AbortSignal): Promise<Envelope> {
  const url = `${RAIL_PATH}?chain=${encodeURIComponent(chain)}`;
  let res: Response;
  let body: string;
  try {
    res = await callOrbit(url, { headers: { Authorization: `Bearer ${token}` }, signal });
    body = await res.text();
  } catch (e) {
    // Nothing answered; only the reader can start Orbit.
    return {
      outcome: "unreachable",
      chain,
      why: `no answer from Orbit at ${url} (${(e as Error).message}) — the server is not running, or not on this port`,
      actor: "user",
    };
  }
  if (res.status !== 200) {
    // Any status but 200 means something else answered, including 404 for a moved path.
    return {
      outcome: "unreachable",
      chain,
      why: `Orbit answered HTTP ${res.status} at ${url} — nothing at the contract's door`,
      actor: "user",
    };
  }
  // The actor is measured from the body: HTML at an /api/ path grounds `user` (whatever answered is not Orbit); JSON that is
  // not an envelope grounds `kit`.
  const looksLikeHtml = /^\s*</.test(body);
  const malformed = (why: string, actor: Actor): Envelope => ({ outcome: "malformed", chain, why, actor });
  let json: unknown;
  try {
    json = JSON.parse(body);
  } catch {
    return looksLikeHtml
      ? malformed(
          `the response at ${RAIL_PATH} was HTTP 200 with an HTML body — no Orbit surface serves HTML at an /api/ path, so something other than Orbit answered here`,
          "user",
        )
      : malformed(`the response at ${RAIL_PATH} was HTTP 200 and its body is not JSON`, "kit");
  }
  try {
    const envelope = json && typeof json==='object' && Object.prototype.hasOwnProperty.call(json,'setup_scope')
      ? scopedRail(parseScopedEnvelope(json)) : parseEnvelope(json, true);
    if (envelope.chain !== chain) {
      return malformed(`Orbit answered for ${chainName(envelope.chain)}, but this page asked for ${chainName(chain)}`, "kit");
    }
    return envelope;
  } catch (e) {
    return malformed(
      `the response at ${RAIL_PATH} was HTTP 200 with a JSON body that is not a driver envelope: ${(e as Error).message}`,
      "kit",
    );
  }
}

/// Record the answers only a person can give.
///
/// `POST /api/console/<tool>` runs the same `#[tool]` method as an agent's MCP call, so a refusal is word-identical; the
/// re-read that follows goes back through `fetchRail`. Uses its own fetch because the console's `api()` module reads
/// `location.search` at import time, which makes importers unloadable outside a browser.
/// The gather answers the wire can carry beside the Safe shape; optional members are the never-asked states.
export interface RecordableInputs {
  packageIds?: string[];
  proposalTransport?: "safe_service" | "owner_export";
  signers: string[];
  threshold: number;
  tier?: string;
  preset?: string;
  balanceAnchor?: string;
}

/// The POST body, as a pure function. An answer never given is absent from the bytes (not `null`, not `""`), which the
/// receipt reads as never-asked. `allow_debt` has no member: this form never asks it, so the type enforces silence.
export function recordBody(chain: string, inputs: RecordableInputs): Record<string, unknown> {
  const body: Record<string, unknown> = {
    chain,
    signers: inputs.signers,
    threshold: inputs.threshold,
  };
  if (inputs.packageIds) body.setup_plan = {package_ids:inputs.packageIds, proposal_transport:inputs.proposalTransport ?? "safe_service"};
  if (inputs.tier !== undefined && inputs.tier !== "") body.tier = inputs.tier;
  if (inputs.preset !== undefined && inputs.preset !== "") body.preset = inputs.preset;
  if (inputs.balanceAnchor !== undefined && inputs.balanceAnchor !== "") {
    body.balance_anchor = inputs.balanceAnchor;
  }
  return body;
}

export async function recordRpcProfile(
  chain: string,
  profile: { kind: "private" | "public"; url?: string },
  token: string,
): Promise<void> {
  const body: Record<string, unknown> = { kind: profile.kind, chain };
  if (profile.url) body.url = profile.url;
  const res = await callOrbit("/api/console/record_rpc_profile", {
    method: "POST",
    headers: { Authorization: `Bearer ${token}`, "Content-Type": "application/json" },
    body: JSON.stringify(body),
  });
  const text = await res.text();
  if (!res.ok) {
    let msg = `HTTP ${res.status}`;
    let parsed: { error?: string; explanation?: string; data?: unknown } | null = null;
    try {
      parsed = JSON.parse(text);
      msg = parsed?.error || parsed?.explanation || msg;
    } catch {
      /* a non-JSON body: the status is all there is to say */
    }
    // Orbit's refusal data (its code and owner_words) rides with the error, as on the scoped transport.
    throw Object.assign(new Error(msg), parsed?.data !== undefined ? { data: parsed.data, body: parsed } : {});
  }
}

export async function recordInputs(
  chain: string,
  inputs: RecordableInputs,
  token: string,
): Promise<void> {
  const res = await callOrbit("/api/console/record_quick_setup_inputs", {
    method: "POST",
    headers: { Authorization: `Bearer ${token}`, "Content-Type": "application/json" },
    body: JSON.stringify(recordBody(chain, inputs)),
  });
  const text = await res.text();
  if (!res.ok) {
    // The tool's own refusal, verbatim: the console route returns the same string the agent would read.
    let msg = `HTTP ${res.status}`;
    try {
      const body = JSON.parse(text);
      msg = body.error || body.explanation || msg;
    } catch {
      /* a non-JSON body: the status is all there is to say */
    }
    throw new Error(msg);
  }
}

export interface SetupReport {
  stopped?: string | null;
  /** The last step the run confirmed. */
  reached?: string | null;
  /** The step this stop concerns, when the run names one. */
  stopped_state?: string | null;
  /** The typed Safe-service fault behind `stopped`, when the stop was the service's. */
  stopped_code?: string | null;
  /** The last-run record's saved retry for `stopped_code` (a reload has no corridor). */
  retry?: boolean | null;
  next?: string;
  corridor?: { /** Generation's refusal code and whether retrying can help. */ generated?: { ok?: boolean; code?: string; retry?: boolean }; recorded?: boolean; why?: string; error?: string; packages?: { package_id?: string; ok?: boolean; /** E.g. paid_access_pending (a wait, no `ok`). */ code?: string; credential_required?: boolean; credential_unreadable?: boolean; error?: string; result?: unknown }[];
    composed?: { ok?: boolean; error?: string; result?: unknown;
      /** Typed cause of a refused composition, when Orbit names one. */
      code?: string; collision?: { file?: string; sources?: string[] };
      /** True when trying again can help (an untyped refusal: the connection failed). */
      retry?: boolean;
      /** The paid package still waiting for an access code's grant. */
      package_id?: string; data?: { package_id?: string } } };
}

/** A preparation stop the user cannot fix by trying again. The code picks the words; `detail` is only copied for the agent. */
export interface PreparationCause { code: string; detail: string }

/** The typed cause behind a failed preparation, read from the report's codes, never from its text. */
export function preparationCause(report: SetupReport): PreparationCause | null {
  const composed = report.corridor?.composed;
  if (composed?.ok !== false || composed.code !== "instruction_key_collision") return null;
  const file = composed.collision?.file, sources = composed.collision?.sources ?? [];
  const detail = file && sources.length === 2
    ? `Setup preparation stopped on an instruction key collision: \`${file}\` has different definitions in \`${sources[0]}\` and \`${sources[1]}\`. Orbit cannot combine them, so retrying will not help; the package's curator needs to publish an update whose instructions match.`
    : `Setup preparation stopped on an instruction key collision: ${composed.error ?? "no detail was given"}`;
  return { code: composed.code, detail };
}

/** A run that stopped on a refusal, in the user's words: one
 * sentence and one next step. Service faults belong to the proposer card, and
 * waits (no code) are not refusals, so both give null. */
/** When trying again right away can't help, the user's own next step (never "ask your agent"). */
export const UNCHECKED_LATER = "Nothing is lost. You can check again now.";
/** Stages before anything exists on chain; a run that reached a later one has created the wallet (or more). */
const NOTHING_CREATED_YET = ["access_code", "collect_inputs", "routing", "operator_ready"];
export function setupStop(report: SetupReport, network: string): { code: string; sentence: string; note: string; /** false: trying again can't help (Orbit said so, or didn't say); the page offers the plain next step. */ retry?: boolean } | null {
  switch (report.stopped_code) {
    case "module_deployment_disabled":
      return { code: report.stopped_code, sentence: `New wallets can’t be set up on ${network} right now. Nothing was created and nothing was spent.`, note: "Try again later. Your agent can see the details." };
    case "setup_stopped":
      return { code: report.stopped_code, sentence: "Setup stopped before finishing. Your agent can see why.", note: "Try again once it’s sorted out." };
    // Orbit checks every setup before it asks for an approval, and that check couldn't run. Nothing was prepared or sent.
    // The words follow the run record: once the run created something, only "nothing more" was sent; Try again is offered
    // only when Orbit's refusal says retrying can help (a lasting cause gets the plain next step).
    case "module_creation_unverified": {
      const created = !!report.reached && !NOTHING_CREATED_YET.includes(report.reached);
      const generated = report.corridor?.generated;
      const retry = generated?.code === "module_creation_unverified" ? generated.retry === true : report.retry === true;
      return { code: report.stopped_code, retry,
        sentence: created ? "Orbit couldn’t check your setup safely just now, so it wasn’t prepared. Your wallet is kept, and nothing more was sent." : "Orbit couldn’t check your setup safely just now, so nothing was prepared and nothing was sent.",
        note: retry ? "Try again in a moment." : UNCHECKED_LATER };
    }
    default:
      return null;
  }
}

/** Orbit's own sentences for a run that couldn't check the network before creating anything (NETWORK_UNCHECKED in
 * src/onboard/executor.rs, PROVIDER_UNCHECKED in src/chain/module_factory.rs). What follows them in a report is for the agent. */
export const ORBIT_WAIT_SENTENCES = [
  "Orbit couldn't check the network just now, so nothing was created. Try again in a moment.",
  "Orbit couldn't check this network just now, so nothing was created. Nothing is wrong with your wallet; try again in a moment.",
] as const;
/** The same wait where Orbit's own text is written for the agent (a step whose read got no answer). */
export const WAIT_UNREAD = "Orbit couldn’t reach the network just now. Nothing is lost.";
/** A run that ended without doing its step only because the network gave no answer: the sentence to show next to the button.
 * Null for every other stop without a code (a confirmation, a person's step, missing gas): those have their own screens. */
export function setupWait(report: Pick<SetupReport, "stopped" | "stopped_code" | "retry">): string | null {
  if (report.stopped_code || !report.stopped) return null;
  return ORBIT_WAIT_SENTENCES.find(s => report.stopped!.startsWith(s)) ?? (report.retry === true ? WAIT_UNREAD : null);
}
/** How long after a run a reloaded page still says "just now". */
export const SAVED_WAIT_MS = 10 * 60_000;

type RailStages = { complete?: boolean; stages: { id: string; status: { kind: string } }[] };

/** The stage a stopped run could not do: the run's own `stopped_state` when it names one, else the one after
 * `reached`; with neither, null, so the card holds. */
export function stopStage(report: SetupReport, rail: RailStages | null | undefined): string | null {
  if (report.stopped_state) return report.stopped_state;
  const ids = rail?.stages.map(s => s.id) ?? [];
  if (!report.reached) return null;
  const at = ids.indexOf(report.reached);
  return at < 0 ? null : ids[at + 1] ?? null;
}

/** A stop card clears only once the status reads that stage done
 * (or the whole rail complete). A stage change on its own, or a read that
 * could not see the rail, proves nothing. */
export function typedStopCleared(stage: string | null, rail: RailStages | null | undefined): boolean {
  if (!rail) return false;
  if (rail.complete) return true;
  const st = stage ? rail.stages.find(s => s.id === stage) : undefined;
  return !!st && (st.status.kind === "done" || st.status.kind === "skipped");
}

// The runner can stop normally while the post-run package work fails. Keep
// those results visible; the deployment report alone does not describe setup.
/** What the user reads when package work fails.
 * The tool's own words (why, error, result) stay with the agent. */
export const PREPARATION_COPY = {
  save_safe: "Your deployed wallet could not be saved to Orbit. Resume setup; it will not be deployed again.",
  activate_safe: "Your deployed wallet is saved but isn’t active in Orbit yet. Resume setup; it will not be deployed again.",
  packages: "Your packages could not be prepared. They are saved; try again in a moment.",
  instructions: "Your instructions could not be prepared. Your packages are saved; try again in a moment.",
  download: "Orbit couldn’t download what it needs to prepare your setup. Check your internet connection, then try again. Nothing was changed.",
} as const;
/** Orbit's code for a preparation that stopped because a package source couldn't be downloaded. */
export const SOURCE_UNREACHABLE = "package_source_unreachable";
export function preparationFailure(report: SetupReport): string | null {
  // Saved but not activated is its own case.
  if(report.corridor?.recorded===true && report.corridor.error) return PREPARATION_COPY.activate_safe;
  if(report.corridor?.error || (report.corridor?.recorded===false && report.corridor.why?.includes('could not be written'))) return PREPARATION_COPY.save_safe;
  // A download that didn't work is said as that, wherever in the run it stopped.
  if (report.corridor?.composed?.ok === false && report.corridor.composed.code === SOURCE_UNREACHABLE) return PREPARATION_COPY.download;
  if (report.corridor?.packages?.some(p => p.ok === false && p.code === SOURCE_UNREACHABLE)) return PREPARATION_COPY.download;
  // A missing credential is a typed prerequisite the dispatcher shows as its own step, not a failure line.
  const packages = report.corridor?.packages?.filter(p => p.ok === false && !p.credential_required && !p.credential_unreadable && p.code !== "paid_access_pending") ?? [];
  if (packages.length) return PREPARATION_COPY.packages;
  // A paid package waiting for an access code's grant is a short wait, said by paidAccessWait.
  if (report.corridor?.composed?.ok === false && report.corridor.composed.code === "paid_access_pending") return null;
  // Markets still to choose are the setup's own step (SetupMarkets), never a failure.
  if (report.corridor?.composed?.ok === false && report.corridor.composed.code === "perp_market_list_needed") return null;
  return report.corridor?.composed?.ok === false ? PREPARATION_COPY.instructions : null;
}

/** Orbit's code for bridge settings it couldn't check just now: temporary, so marked `retry` like a lost connection. */
export const BRIDGE_LANES_UNVERIFIED = "bridge_lanes_unverified";
/** Said once the page has tried a preparation that lost its connection a few times by itself. */
export const PREPARATION_NETWORK = "Orbit couldn’t reach the network just now. Nothing was sent.";
/** Preparation stopped only because the connection failed: while the setup was put together (Orbit marks that
 * untyped refusal `retry`, and so the bridge settings it couldn't check yet), or while a step was checked, so the run waited (Orbit marks the run `retry`, no code).
 * Running it again is safe and may well work. Read from the report's fields, never its text.
 * A failed install, a download, or any typed cause is not this. */
export function preparationRetryable(report: SetupReport): boolean {
  const failed = preparationFailure(report);
  if (failed === null) return report.retry === true && !report.stopped_code;
  if (failed !== PREPARATION_COPY.instructions) return false;
  const c = report.corridor?.composed;
  return c?.ok === false && (!c.code || c.code === BRIDGE_LANES_UNVERIFIED) && c.retry === true;
}

/** The network the run needs does not answer, in the user's words. */
export function connectionTrouble(code: string | null | undefined, network: string): { sentence: string; note: string } | null {
  return code === "rpc_unreachable"
    ? { sentence: `Orbit can’t reach ${network} right now, so nothing was sent.`, note: "Check this network’s connection in Settings, then check again." }
    : null;
}
/** A check keeps the card until the status's typed
 * reachability read of THIS network's run endpoint says it answers. Nothing
 * else (funding, another network) counts as an answer. */
export function connectionStillDown(code: string | null | undefined, status: object | null | undefined, chain: string): boolean {
  if (code !== "rpc_unreachable") return false;
  const reach = (status as { rpc_reachable?: { chain?: string; reachable?: boolean } } | null | undefined)?.rpc_reachable;
  return !(reach?.chain === chain && reach.reachable === true);
}

/** Said when the request that starts setup got no answer: Orbit may have started or not. */
export const START_LOST = "The connection dropped before Orbit could confirm that setup started.";
export const START_LOST_AGAIN = `${START_LOST} Press the button again.`;

export async function runSetup(chain: string, token: string, revisions: { gas_top_up_revision?: string; erc20_allowlist_revision?: string; perp_market_revision?: string; owner_started?: boolean } = {}): Promise<SetupReport> {
  let res: Response, body: any;
  try {
    res = await callOrbit("/api/console/run_quick_setup", {
      method: "POST",
      headers: { Authorization: `Bearer ${token}`, "Content-Type": "application/json" },
      body: JSON.stringify({ chain, ...revisions }),
    });
    body = await res.json();
  } catch (e) {
    // No answer, or half of one. It only chooses the sentence; nothing is sent again by itself.
    throw Object.assign(e instanceof Error ? e : new Error("Orbit didn’t answer."), { noAnswer: true });
  }
  if (!res.ok) throw Object.assign(new Error(body.error || body.explanation || `HTTP ${res.status}`), { data: body.data });
  return body;
}

/** How often the page tries again by itself while paid access is being confirmed. A page poll, not a limit. */
export const PAID_WAIT_RETRY_MS = 60_000;
/** The tier a paid package id names, for the wait's words. */
export const paidTierName = (id: string) => /orbit-basic$/.test(id) ? "Basic" : /orbit-pro$/.test(id) ? "Pro" : "paid package";
export const PAID_WAIT_WORDS = (tier: string) => `Your access code’s ${tier} access is still being confirmed. Orbit checks again by itself, or you can choose again without it. Nothing was sent.`;
/** A paid package an access code grants isn't granted yet. A wait the page retries,
 *  never a failure or a plan purchase. Read from composition, the install row, or the run's own stop code. Null otherwise. */
export function paidAccessWait(report: SetupReport): string | null {
  const c = report.corridor?.composed;
  const row = report.corridor?.packages?.find(p => p.code === "paid_access_pending");
  const composed = c?.ok === false && c.code === "paid_access_pending";
  if (!composed && !row && report.stopped_code !== "paid_access_pending") return null;
  const id = (composed ? c?.package_id ?? c?.data?.package_id : undefined) ?? row?.package_id ?? "";
  return PAID_WAIT_WORDS(paidTierName(id));
}

/** Why a saved setup batch wasn't test-run, in Orbit's words, and whether testing again can help.
 *  The latest re-run's reason wins over the one saved with the batch. Null when nothing needs saying. */
export interface SimulationUnverified { code: string; owner_words: string; next?: string; /** True only where trying again can help. */ retry?: boolean }
const NO_RETRY = ["simulator_missing", "dev_connection"];
export function simulationNote(body: { sim?: unknown; simulation_unverified?: SimulationUnverified | null } | null | undefined,
  latest: { status?: string; unverified?: SimulationUnverified | null } | null | undefined): { words: string | null; retry: boolean } | null {
  const unverified = latest && latest.status !== "verified" ? latest.unverified ?? null : null;
  const saved = typeof body?.sim === "string" && body.sim.startsWith("NOT verified");
  if (!latest && !saved) return null;
  if (latest?.status === "verified") return null;
  const why = unverified ?? body?.simulation_unverified ?? null;
  return { words: why?.owner_words ?? null, retry: typeof why?.retry === "boolean" ? why.retry : !why || !NO_RETRY.includes(why.code) };
}
