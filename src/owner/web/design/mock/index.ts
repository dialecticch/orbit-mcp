// DESIGN HARNESS mock API — development only, loaded by design/plugin.ts through
// Vite's SSR loader (Node side). Never imported by the page, never in dist/.
//
// Answers every /api call the real App makes:
//   1. scenario-specific handlers below (home, agent, portfolio, billing, …);
//   2. otherwise the anonymized staging replay (replay.json), re-pointed at the
//      Safe the request names, so deep Settings panels show real shapes;
//   3. otherwise a plain "not simulated" refusal, listed in the dev panel.
import replay from "./replay.json";
import { SAFES, CHAIN_IDS, CHAIN_LABEL, REPLAY_SAFE, REPLAY_MODULE, OPERATOR, GUARDIAN, fakeHash, listSafes, type FakeSafe } from "./ids";
import { globalPortfolio, hlPerpsCore, safeSnapshot } from "./portfolio";
import { buildScenarios, LIMITS, proposal, type World } from "./scenarios";
import * as v015 from "./contracts";
import * as setup from "./setup";

export interface Req { method: string; path: string; query: URLSearchParams; body: any; scenario: string }
export interface Res { status: number; body: unknown; delayMs?: number; unmodeled?: boolean }

const WORLDS = buildScenarios();
export const SCENARIOS = WORLDS.map((w) => ({ id: w.id, label: w.label, entry: w.entry ?? null }));
export const DEFAULT_SCENARIO = "healthy";

/** In-memory owner actions (Pause, dismiss, decide, reject a proposal) per scenario; reset when the mock reloads. */
const memory = new Map<string, { paused?: boolean; dismissed: Set<string>; decided: Set<string>; rejected: Set<string>; onchain?: Record<string, string>; rechecks?: Record<string, number> }>();
function mem(id: string) {
  if (!memory.has(id)) memory.set(id, { dismissed: new Set(), decided: new Set(), rejected: new Set(), onchain: {} });
  return memory.get(id)!;
}
/** The world's mandate proposals still waiting (a rejected one is gone for the session). */
const proposalsOf = (w: World) => w.proposals.filter((p) => !mem(w.id).rejected.has(p.id));

const now = () => Math.floor(Date.now() / 1000);
const ok = (body: unknown): Res => ({ status: 200, body });
const clone = <T>(v: T): T => JSON.parse(JSON.stringify(v));
const R = replay as Record<string, any>;
// The replay predates the catalog retiring dialectic/tokenized-stocks (every version "deprecated"; orbit-free covers its
// stock vaults). Orbit leaves a retired package out of list_packages, so the catalog answers here do too.
const RETIRED = ["dialectic/tokenized-stocks"];
(function dropRetired(v: any): void {
  if (Array.isArray(v)) { v.forEach(dropRetired); return; }
  if (!v || typeof v !== "object") return;
  if (Array.isArray(v.packages) && v.packages.some((p: any) => p && "access_min_tier" in p))
    v.packages = v.packages.filter((p: any) => !RETIRED.includes(p?.package_id));
  Object.values(v).forEach(dropRetired);
})(R);
const rp = (key: string) => clone(R[key]);
const rpPrefix = (prefix: string) => clone(R[Object.keys(R).find((k) => k.startsWith(prefix))!]);

// ---------------------------------------------------------------- replay ----
type Entry = { method: string; path: string; query: Record<string, string>; body: string; value: unknown };
const ENTRIES: Entry[] = Object.entries(R).map(([k, value]) => {
  const [method, url, ...rest] = k.split(" ");
  const u = new URL(url, "http://x");
  return { method, path: u.pathname, query: Object.fromEntries(u.searchParams), body: rest.join(" ").trim(), value };
});
function safeFor(text: string, w: World): FakeSafe | undefined {
  const all = [...w.safes, ...SAFES];
  return all.find((s) => text.includes(s.name) || text.toLowerCase().includes(s.safe.toLowerCase()));
}
/** Request text (path, query, body) re-pointed at the replay's own Safe. */
function toReplay(text: string, s: FakeSafe | undefined) {
  if (!s) return text;
  return text.split(s.name).join("base-safe").replace(new RegExp(s.safe, "gi"), REPLAY_SAFE).replace(new RegExp(s.module, "gi"), REPLAY_MODULE)
    .replace(new RegExp(`"chain":"${s.chain}"`, "g"), '"chain":"base"').replace(new RegExp(`(chain_id"?[:=])${CHAIN_IDS[s.chain]}\\b`, "g"), "$18453");
}
/** Replay answer re-pointed at the Safe that was asked about. */
function fromReplay(value: unknown, s: FakeSafe | undefined) {
  const target = s ?? SAFES[0];
  let t = JSON.stringify(value).split(REPLAY_SAFE).join(target.safe).split(REPLAY_MODULE).join(target.module);
  if (target.name !== "base-safe") {
    t = t.split("base-safe").join(target.name).replace(/"chain":"base"/g, `"chain":"${target.chain}"`)
      .replace(/("(?:expected_)?chain_id":)8453\b/g, `$1${CHAIN_IDS[target.chain]}`);
  }
  return JSON.parse(t);
}
function sortKeys(v: any): any {
  if (Array.isArray(v)) return v.map(sortKeys);
  if (v && typeof v === "object") return Object.fromEntries(Object.keys(v).sort().map((k) => [k, sortKeys(v[k])]));
  return v;
}
function replayAnswer(req: Req, w: World): Res | null {
  const bodyText = req.body ? JSON.stringify(req.body) : "";
  const s = safeFor(req.path + "?" + req.query.toString() + bodyText, w);
  const path = toReplay(req.path, s), body = toReplay(bodyText, s);
  const q: Record<string, string> = {};
  for (const [k, v] of req.query) q[k] = toReplay(v, s);
  const same = ENTRIES.filter((e) => e.method === req.method && e.path === path);
  if (!same.length) return null;
  const canon = (o: string) => { try { return JSON.stringify(sortKeys(JSON.parse(o))); } catch { return o; } };
  const exact = same.find((e) => canon(e.body) === canon(body) && JSON.stringify(sortKeys(e.query)) === JSON.stringify(sortKeys(q)));
  return ok(fromReplay((exact ?? same[0]).value, s));
}

// --------------------------------------------------------------- answers ----
const iso = (u: number) => new Date(u * 1000).toISOString().replace(/\.\d+Z$/, "Z");
const LABEL: Record<string, string> = { base: "Base", mainnet: "Ethereum", hyperevm: "HyperEVM" };
function scopeOf(name: string | null | undefined, w: World) {
  return w.safes.find((s) => s.name === name) ?? w.safes[0] ?? SAFES[0];
}
function agentState(w: World) {
  const m = mem(w.id);
  const paused = m.paused ?? w.agent === "paused";
  return { state: paused ? "paused" : "running", actions_today: { used: w.actionsToday, limit: LIMITS.actions_per_day }, limits: { ...LIMITS } };
}
function needs(w: World) {
  const m = mem(w.id);
  // B6: a `checkout_pending` notice per Safe with an unfinished checkout (the sample Base draft).
  const all = w.v015?.checkouts ? [...w.needs, v015.checkoutPendingNotice(undefined, !!w.v015.proposed)] : w.needs;
  return all.filter((n) => !m.dismissed.has(n.id) && !(n.review && m.decided.has(n.review.id)) && !(n.proposal_id && m.rejected.has(n.proposal_id)));
}
/** B2: every position row carries `package_ids` (contracts.ts POSITION_PACKAGES). */
function withPackageIds<T extends { positions?: any[] }>(snap: T): T {
  if (Array.isArray(snap.positions)) snap.positions = snap.positions.map((p) => ({ ...p, package_ids: v015.POSITION_PACKAGES[p.position_id] ?? [] }));
  return snap;
}
function portfolio(w: World) {
  if (!w.books.length) return { core_accounts: [], safes: [], global: { nav: { amount: "0.00" }, summary: [], warnings: [] } };
  const g = globalPortfolio(w.books, { failSafe: w.failSafe });
  if (w.hlPerps) { const h = w.safes.find((x) => x.chain === "hyperevm"); if (h) (g as { core_accounts: unknown[] }).core_accounts = [hlPerpsCore(h.name, h.safe)]; }
  // Sample: a stale Safe keeps its last good value, with when it was read.
  const read = (s: any) => s.safe === w.staleSafe ? { ...s, as_of: new Date((now() - 2 * 3600) * 1000).toISOString(), read: { status: "stale", observed_at: now() - 2 * 3600, reason: "rpc_timeout" } } : s;
  // Sample, plus a `role` Orbit doesn't send yet: the small wallets that pay network fees.
  const gas_wallets = [...new Set(w.books.map((b) => b.safe.chain))].flatMap((chain) => {
    const sym = chain === "hyperevm" ? "HYPE" : "ETH";
    return [{ chain, native: { symbol: sym, amount: sym === "HYPE" ? "0.42" : "0.0041" }, role: "agent" }, { chain, native: { symbol: sym, amount: sym === "HYPE" ? "0.18" : "0.0018" }, role: "protection" }];
  });
  return { ...g, safes: g.safes.map((s: any) => withPackageIds(read(s))), gas_wallets };
}
/** Sample: the total over time for every wallet, `points` from `from` at the asked resolution. */
function allHistory(w: World, body: any) {
  const books = body?.safe && body.safe !== "*" ? w.books.filter((b) => b.safe.name === body.safe) : w.books;
  const all = w.books.reduce((a, x) => a + safeSnapshot(x, new Date().toISOString())._cents, 0) / 100;
  const total = books.reduce((a, x) => a + safeSnapshot(x, new Date().toISOString())._cents, 0) / 100;
  const share = all ? total / all : 0;
  const step = body?.resolution === "daily" ? 86400 : 3600, t = now();
  const from = Math.max(Number(body?.from) || 0, t - 90 * 86400);
  const n = Math.floor((t - from) / step);
  // A gentle climb with small dips, ending at today's total; up $612.40 since yesterday.
  const at = (ago: number) => total - share * (612.4 * Math.min(ago, 86400) / 86400 + (ago > 86400 ? (ago - 86400) / 86400 * 180 : 0) - Math.sin(ago / 20000) * 140);
  const points = Array.from({ length: n + 1 }, (_, i) => { const ago = (n - i) * step; return { at: t - ago, total: Math.max(0, at(ago)).toFixed(2), evm: null, core: null, in_flight: "0.00", partial: false }; });
  return { scope: "all", resolution: body?.resolution ?? "hourly", points, since_yesterday: { change: (612.4 * share).toFixed(2), from_at: t - 86400, partial: false } };
}
function billingStatus(w: World, safe: FakeSafe) {
  if (w.plan === "lapsed") return fromReplay(rp('POST /api/console/get_billing_status {"safe":"base-safe"}'), safe);
  const t = now(), pro = w.plan === "pro", granted = !!w.grantedBasic;
  const nextDue = t + 21 * 86400, last = t - 7 * 86400;
  const line = pro ? "You’re on Pro. It renews automatically." : granted ? "You’re on Basic." : "You’re on the free plan.";
  return {
    safe: safe.name, safe_source: "explicit", safe_address: safe.safe, observed_at: new Date().toISOString(), status_line: line,
    curators: [{
      curator: "dialectic", package_id: "dialectic/basic-ops-subscribe", endpoint: "https://curator.example.invalid/", read: "reported",
      key_source: "curator_store", package_access: { status: "verified", rank: pro ? 2 : granted ? 1 : 0 }, safe_binding: { matches: true, curator_says: safe.safe },
      status_line: line,
      ...(pro ? { renewal_funds: { status: "enough", balance: "6240.18", amount: "200.00", next_payment_due: nextDue } } : {}),
      billing: {
        subscriber: `self-registered:${safe.safe}`, mode: "onchain", payment_judging: true, safe: safe.safe, indexed_as_of: iso(t - 120),
        effective_tier: pro ? { id: "pro", rank: 2, paid_rank: 2, granted_rank: 0 } : granted ? { id: "basic", rank: 1, paid_rank: null, granted_rank: 1, grant_source: "access_code" } : { id: "free", rank: 0, paid_rank: null, granted_rank: 0 },
        layers: pro ? [{ tier: "pro", rank: 2, state: "current", entitled: true, last_payment_at: iso(last), next_payment_due: iso(nextDue),
          paid_terms: { amount: "200.00", chain_id: 8453, currency: "0xfa4e70c001000000000000000000000000000000", period_s: 2592000, receiver: "0xfa4e0c0a7a700000000000000000000000000000" } }] : [],
      },
    }],
  };
}
function billingRead(w: World) {
  const t = now();
  if (w.plan === "lapsed") {
    return { ...rp("GET /api/owner/billing?safe=base-safe "), next_payment_due: iso(t - 4 * 86400),
      notices: [{ title: "Your plan needs you", detail: "Your Pro plan ended 2 days ago. Renew to give your agent its paid packages back. Your agent can show you the price." }] };
  }
  // A plan granted by an access code, as rules_read::billing words it (the grant names its tier).
  if (w.grantedBasic) return { plan: "Basic", state: "granted", state_words: "From your access code", next_payment_due: null, auto_renew: { on: false, words: "Off: you approve each renewal." },
    status_line: w.lapsedPro ? "Your paid plan has ended. Renew to get paid access back." : "You’re on Basic.", notices: [], ...(w.lapsedPro ? { ended_paid_tier: "pro" } : {}) };
  if (w.plan === "free") return { plan: "Free", state: "free", state_words: "Free", next_payment_due: null, auto_renew: { on: false, words: "Off: nothing to renew." }, status_line: "You’re on the free plan.", notices: [] };
  return { plan: "Pro", state: "active", state_words: "Active", next_payment_due: iso(t + 21 * 86400),
    auto_renew: { on: true, words: "On: renews from your Base Safe, within your limits." }, status_line: "You’re on Pro. It renews automatically.", notices: [] };
}
function planLayout(w: World, safe: FakeSafe) {
  if (w.plan !== "pro") return { ...rp("GET /api/owner/plan-layout?safe=base-safe "), safe: safe.name,
    upgrade: { tier: "pro", words: "Pro", note: null, adds: [{ package_id: "dialectic/yield-rotator", name: "Yield Rotator", curator: "dialectic", min_tier: "pro" }, { package_id: "dialectic/perp-hedger", name: "Perp Hedger", curator: "dialectic", min_tier: "pro" }] } };
  return { safe: safe.name, current_tier: "pro", current_words: "Pro", style: "Balanced", style_needed: false, layout_move: null, upgrade: null, smaller_plan: null };
}
function rules(w: World, safe: FakeSafe) {
  return {
    safe: safe.name, network: LABEL[safe.chain] ?? safe.chain, style: w.plan === "pro" ? "Balanced" : null, limits: { ...LIMITS }, wait_between_trades: "30 seconds",
    uses: safe.chain === "hyperevm"
      ? [{ name: "Starter Kit", purpose: "Prices" }, { name: "Perp Hedger", purpose: "Hedging" }]
      : [{ name: "Starter Kit", purpose: "Prices" }, { name: "Yield Rotator", purpose: "Lending" }, { name: "Subscription Payment Rail", purpose: null }],
    perp_markets: safe.chain === "hyperevm" ? { state: "chosen", markets: ["BTC", "ETH", "HYPE"] } : { state: "none", markets: [] },
    transfer_destinations: { enabled: true, labels: ["Cold wallet (Ledger)"] },
    pending: proposalsOf(w).length ? { count: 1, lines: ["Raise the per-action limit to $7,500.00"] } : { count: 0, lines: [] },
  };
}
/** On-chain pause per Safe for this session: running, paused, or a lift waiting in the Safe app. */
function onchain(w: World) {
  const m = mem(w.id), at = (s: { name: string }) => m.onchain?.[s.name] ?? (w.id === "paused" && w.safes[0]?.name === s.name ? "paused" : "running");
  const sentence: Record<string, (n: string) => string> = {
    running: (n) => `${n}: running.`,
    paused: (n) => `${n}: paused on-chain. Only you can lift it.`,
    waiting_for_you: (n) => `${n}: approve the lift in your Safe app. It’s waiting under Needs you.`,
  };
  return { networks: w.safes.map((s) => ({ safe: s.name, network: s.chain, state: at(s), sentence: sentence[at(s)](LABEL[s.chain]) })) };
}
function setOnchainMock(w: World, action: string) {
  const m = mem(w.id); m.onchain ??= {};
  const before = onchain(w).networks;
  for (const l of before) m.onchain[l.safe] = action === "pause" ? "paused" : l.state === "paused" ? "waiting_for_you" : l.state;
  if (action === "pause") return { networks: w.safes.map((s) => ({ safe: s.name, network: s.chain, state: "sent", sentence: `${LABEL[s.chain]}: the pause was sent by your protection key. No signature needed.` })) };
  return onchain(w);
}
/** Networks still paused by Orbit's network check this session (each lifts on its second "Check again"). */
const stillPaused = (w: World) => (w.networkPaused ?? []).filter((c) => (mem(w.id).rechecks?.[c] ?? 0) < 2);
/** `health_check`: the replay's answer, with one `network_check` blocking entry per paused network. */
function health(w: World) {
  const h = rp("POST /api/console/health_check {}");
  h.blocking = [...(h.blocking ?? []), ...stillPaused(w).map((chain) => ({
    what: "network_check", chain, status: "blocking",
    consequence: "Actions on this network are paused: your network connection shows a different balance for your Safe. Orbit checks again on its next reading and resumes by itself when they agree. Changing to a network connection from a provider you trust also helps.",
    remedy: "Nothing was sent. Your network connection disagreed with Orbit's reference connections. Run recheck_network_pause to check it again now; it lifts by itself once every value agrees. If it keeps disagreeing, change to a network connection from a provider you trust, then simulate again.",
  }))];
  if (w.transfers) h.reliability = { ...(h.reliability ?? {}), bridge_transfers: w.transfers };
  return h;
}
/** `recheck_network_pause(chain?)`: the first check still disagrees, the second lifts (both answers are worth seeing). */
function recheck(w: World, chain?: string) {
  const m = mem(w.id); m.rechecks ??= {};
  const rows = stillPaused(w).filter((c) => !chain || c === chain).flatMap((c) => {
    m.rechecks![c] = (m.rechecks![c] ?? 0) + 1;
    const lifted = m.rechecks![c] >= 2;
    return w.safes.filter((s) => s.chain === c).map((s) => ({ safe: s.name, chain: c, lifted, values_cleared: lifted ? 1 : 0, values_left: lifted ? 0 : 1, could_not_check: 0 }));
  });
  const paused = rows.some((r) => !r.lifted);
  return { rechecked: rows, still_paused: paused,
    next: paused ? "A value still disagrees or could not be read. Run this again in a moment; if it keeps disagreeing, use a network connection from a provider you trust."
      : "Nothing on these networks is paused now; simulate the action again." };
}
function pending(w: World) {
  const m = mem(w.id);
  return { confirmations: w.confirmations.filter((c) => !m.decided.has(c.id)), proposals: proposalsOf(w), breaker_trips: [], breaker_holds: w.breakerHolds };
}
function config() {
  const c = rp("GET /api/config ");
  c.onboarding_chain = "base";
  c.wc_project_id = null;
  return c;
}
function watchdog(w: World, safe: FakeSafe) {
  const v = fromReplay(rpPrefix("GET /api/settings/watchdog"), safe);
  v.covered_safes = w.safes.map((s) => ({ chain: s.chain, module: s.module, name: s.name, safe: s.safe }));
  // The guardian the watchdog funds is the same one the Safe settings name (the replay's own guardian is re-pointed there).
  if (v.scope) v.scope.guardian = GUARDIAN;
  // The protect replay: once protection has turned on, the watchdog reports a healthy cycle.
  if (w.watchdog === "live" || (w.setupStep && setup.resolveSetupStep(w.setupStep) === "done")) {
    Object.assign(v, { process: "live", healthy: true, cycle_healthy: true, application: "applied", applied_revision: v.desired_revision,
      next: "Protection is running for every covered wallet.", restart: { available: false, reason: "Already running." } });
    if (v.cycle) v.cycle = { ...v.cycle, healthy: true, observed_unix: now() - 40, error: null };
  }
  return v;
}
function globalMandate(w: World) {
  const g = fromReplay(rp("GET /api/global-mandate "), SAFES[0]);
  const names = w.safes.map((s) => s.name);
  g.safes = names;
  g.coverage = { ...g.coverage, status: "covered", uncovered_safes: [],
    safes: w.safes.map((s) => ({ address: s.safe, chain: s.chain, chain_id: CHAIN_IDS[s.chain], safe: s.name, status: "covered" })) };
  g.caps = { ...g.caps, per_tx: LIMITS.per_action, daily_deployment: LIMITS.per_day };
  g.rows = (g.rows ?? []).map((r: any) => r.label === "Governs" || r.label === "Covers your wallets on" ? { ...r, label: "Covers your wallets on", value: w.safes.map((s) => CHAIN_LABEL[s.chain] ?? s.chain).join(", ") }
    : r.label === "Per-action cap" ? { ...r, value: "$5,000.00" } : /^Daily deployment/.test(r.label) ? { ...r, value: "$15,000.00" } : r);
  g.deactivation_message_to_sign = `makinaX GLOBAL mandate DEACTIVATION\nsafes: ${names.join(",")}\nmandate_keccak: ${fakeHash(0x776)}`;
  return g;
}
function onboardingStatus(w: World, safe: FakeSafe | undefined) {
  const st = fromReplay(rp('POST /api/console/get_onboarding_status {"safe":"base-safe"}'), safe ?? SAFES[0]);
  if (w.setupStep && w.addFrom) return setup.addChainStatus(setup.setupStatus(setup.resolveSetupStep(w.setupStep), st), w.addFrom, setup.resolveSetupStep(w.setupStep));
  if (w.setupStep) return setup.setupStatus(setup.resolveSetupStep(w.setupStep), st);
  if (w.onboarding === "new") {
    const { batch_prerequisites: _bp, ...rest } = st;
    return { ...rest, safe: null, safe_note: "No Safe is set up yet.", initial_setup: true, initial_chain: null, initial_chain_can_change: true, initial_corridor: true,
      onboarding_surface: "wizard", ready: false, disposition: "incomplete", quick_setup: {}, stages: [], add_chain_in_progress: [] };
  }
  if (w.onboarding === "mid") {
    const bp = { ...st.batch_prerequisites, execution_confirmed: false, local_root_active: false, packages_ready: true, can_generate: true,
      handoff: { state: "confirmed", tx_hash: fakeHash(0x901), observed_at_unix: now() - 1800, operator_is_owner: false, human_owner_count: 1 },
      next: "Sign your agent’s limits, then approve the setup batch in your Safe app." };
    return { ...st, initial_setup: true, initial_chain: "base", initial_chain_can_change: false, onboarding_surface: "wizard", ready: false, disposition: "incomplete",
      current: "mandate_signed", current_stage_id: "mandate_signed", batch_prerequisites: bp, recovery_backup: { required: true, saved_by_user: true } };
  }
  if (st.protection) {
    st.protection = w.watchdog === "live"
      ? { ...st.protection, ready: true, status: "running", reason: "Protection is running." }
      : { ...st.protection, ready: false, status: "stopped", reason: "The watchdog isn’t running, so nothing is watching this Safe for a sudden loss." };
  }
  return st;
}
function rail(w: World, chain: string) {
  if (w.setupStep) return setup.withSource(setup.setupRail(setup.resolveSetupStep(w.setupStep), chain), w.addFrom);
  if (w.onboarding === "new") return { chain, outcome: "not_started", why: "Nothing has been set up on this network yet." };
  const v = fromReplay(rpPrefix("GET /api/onboarding/rail"), w.safes[0]);
  if (w.onboarding === "mid") {
    v.rail.complete = false;
    v.rail.safe = null; // the contract: a rail names its Safe only once it is complete
    v.rail.current_stage_id = "mandate_signed";
    for (const s of v.rail.stages) {
      if (s.id === "mandate_signed") { s.status = { kind: "waiting", on: "sign your agent’s limits in your wallet", actor: "user" }; s.receipt = null; }
      if (s.id === "batch_proposed") { s.status = { kind: "pending" }; s.receipt = null; }
    }
  }
  return v;
}
function lastRun(w: World) {
  if (w.setupStep) return setup.withSource(setup.setupLastRun(setup.resolveSetupStep(w.setupStep)), w.addFrom);
  if (w.onboarding === "new") return { chain: "base", exists: false, complete: false, lines: [] };
  const v = fromReplay(rpPrefix("GET /api/onboarding/last-run"), w.safes[0]);
  if (w.onboarding === "mid") Object.assign(v, { at_unix: now() - 1500, reached: "ownership_transferred", stopped_state: "mandate_signed", stopped: "sign your agent’s limits in your wallet", lines: ["Sign your agent’s limits in your wallet. Nothing moves until you sign."] });
  else Object.assign(v, { complete: true, reached: "batch_proposed", stopped: null, stopped_state: null, lines: [] });
  return v;
}
function timeline(w: World, q: URLSearchParams) {
  const days = Number(q.get("days") ?? 7), to = Number(q.get("before") ?? now() + 60), from = to - days * 86400;
  const m = mem(w.id);
  // B4: payment rows carry amount, token and payer; B6: a `waiting` entry for the Base batch in the Safe app.
  const rows = [...(w.v015?.proposed ? [v015.checkoutWaitingEntry()] : []), ...w.activity]
    .map((e) => e.category === "payment" ? { ...e, technical: { ...e.technical, ...v015.paymentTechnical("pro") } } : e);
  const entries = rows.filter((e) => e.time < to && e.time >= from && !(e.dismiss_id && m.dismissed.has(e.dismiss_id)));
  return { entries, from, to, complete: !w.activity.some((e) => e.time < from) };
}
function home(w: World) {
  // Sample: protection per network. A Safe with a protection card reads off.
  const off = new Set(needs(w).filter((n: any) => typeof n.id === "string" && n.id.startsWith("protection:")).map((n: any) => n.id.slice(11)));
  const protection = { networks: w.safes.map((s) => ({ safe: s.name, chain: s.chain, state: off.has(s.name) ? "off" : "on" })) };
  return { agent: agentState(w), needs_you: needs(w), portfolio: portfolio(w), activity: timeline(w, new URLSearchParams()).entries.slice(0, 6), protection };
}
function owners() {
  return { machine: "base-safe", safe: SAFES[0].safe, owners: ["0xfa4e0a11ce000000000000000000000000000001", "0xfa4e0b0b00000000000000000000000000000002"], threshold: 1,
    who_signs: "One signature from an approval key that controls every wallet the limits cover." };
}

/** The world's v0.1.5 pending changes; a rejected sample proposal drops out of the tray (B7, B11). */
const v015Of = (w: World) => {
  const v = w.v015 ?? { mandate: false, checkouts: false };
  return mem(w.id).rejected.has(v015.SAMPLE.proposalId) ? { ...v, mandate: false } : v;
};
/** The sample Base checkout's Safe in a world that has it (contracts.ts sampleCheckoutDraft). */
const sampleBase = (w: World, safeName: string | undefined) => !!w.v015?.checkouts && safeName === "base-safe";
const pendingNow = (w: World) => v015.pendingChanges(v015Of(w));

// ---------------------------------------------------------------- router ----
/** In the error scenario these still answer, so the page shell renders its error states. */
// (A 5xx on the boot rail read blanks the whole page with "Could not load page config", so it stays up too.)
const READ_ALWAYS = new Set(["/api/config", "/api/console/list_safes", "/api/pending", "/api/onboarding/rail"]);

// ---- mandate interview (propose_global_mandate with no answers) ----
// Field keys and order follow MandatePanel's mandateNames; baselines match scenarios.LIMITS.
const OWNER_PROPOSAL_ID = "prop-owner-design";
function mandateInterview(w: World) {
  const f = (field: string, baseline: string | null, accepts = "") => ({ field: `global.${field}`, question: field, accepts, baseline, rationale: "", decided: true });
  const fields = [
    f("caps.per_tx", LIMITS.per_action), f("caps.daily_deployment", LIMITS.per_day), f("caps.per_token", "none"),
    f("caps.per_target", "none"), f("caps.per_target_daily", "none"),
    f("caps.max_position_concentration_pct", "50"), f("caps.max_protocol_concentration_pct", "70"),
    f("caps.max_group_leverage", "3"), f("caps.max_perp_leverage", "5"), f("caps.exit_capacity_pct", "25"),
    f("cadence.max_actions_per_hour", "12"), f("cadence.max_actions_per_day", String(LIMITS.actions_per_day)),
    f("review.mode", "explicit_approval"), f("review.above_per_tx", LIMITS.ask_above), f("review.above_daily", "none"),
    f("review.window_s", "3600"), f("review.quiet_hours", "22:00-07:00"), f("review.expiry_multiplier", "3"),
    f("scope.allow_debt_positions", "yes"), f("scope.denied_position_ids", "none"),
    f("staleness.l1_after_s", "3600"), f("staleness.l2_after_s", "14400"), f("staleness.require_market_data", "yes"),
    f("circuit_breaker.enabled", "yes"), f("circuit_breaker.max_window_loss_bps_of_nav", "300"), f("circuit_breaker.max_bleeding_actions", "5"),
    f("auto_renew", w.plan === "pro" ? "pro up to 200.00" : "none"),
  ];
  return { base_fingerprint: fakeHash(0x777), stage: "revision", safes: w.safes.map((s) => s.name), fields, undecided: [], next: "", note: "", scope_correction: null };
}

export async function handle(req: Req): Promise<Res> {
  const w = WORLDS.find((x) => x.id === req.scenario) ?? WORLDS[0];
  const res = await route(req, w);
  const delayMs = w.delayMs ?? 120;
  return { ...res, delayMs: req.path === "/api/pending" ? Math.min(delayMs, 300) : delayMs };
}

async function route(req: Req, w: World): Promise<Res> {
  const { method, path, query, body } = req;
  if (path === "/livez") return ok({ ok: true, services: [], unix: now() });
  if (w.expired) return { status: 401, body: { error: "unauthorized" } };
  if (w.failReads && !READ_ALWAYS.has(path)) return { status: 503, body: { error: "Orbit couldn’t reach the network just now. Nothing was changed." } };

  const tool = /^\/api\/console\/([a-z0-9_]+)$/.exec(path)?.[1];
  const safeName: string | undefined = body?.safe ?? query.get("safe") ?? undefined;
  const scoped = safeName && safeName !== "*" ? scopeOf(safeName, w) : undefined;
  if (w.rc5 && method === "POST") { const r = rc5Route(w, path, tool, body); if (r) return r; }

  if (method === "GET" && w.setupStep) {
    const answer = setup.withSource(setup.setupGet(setup.resolveSetupStep(w.setupStep), path, query), w.addFrom);
    if (answer !== null) return ok(answer);
  }
  if (method === "GET") {
    switch (path) {
      case "/api/config": return ok(config());
      case "/api/pending": return ok(pending(w));
      case "/api/owner/agent": return ok(agentState(w));
      case "/api/owner/agent/onchain": return ok(onchain(w));
      case "/api/owner/home": return ok(home(w));
      case "/api/owner/needs-you": return ok({ items: needs(w) });
      case "/api/owner/activity": return ok(timeline(w, query));
      case "/api/owner/rules": return ok(rules(w, scopeOf(query.get("safe"), w)));
      case "/api/owner/billing": return ok(billingRead(w));
      case "/api/owner/plan-layout": return ok(planLayout(w, scopeOf(query.get("safe"), w)));
      case "/api/settings/watchdog": return ok(watchdog(w, scopeOf(query.get("safe"), w)));
      case "/api/onboarding/rail": return ok(rail(w, query.get("chain") ?? "base"));
      case "/api/onboarding/last-run": return ok(lastRun(w));
      case "/api/self-update": return ok({ version: "0.1.5-design" });
      case "/api/global-mandate": return ok(globalMandate(w));
      case "/api/owner/pending-changes": return ok(pendingNow(w)); // B7
    }
    const prop = /^\/api\/proposals\/([^/]+)(\/owners)?$/.exec(path);
    if (prop) {
      // v0.1.5: the B7 tray's mandate proposal resolves in every world that lists it.
      if (mem(w.id).rejected.has(decodeURIComponent(prop[1]))) return { status: 404, body: { error: "This request is no longer waiting." } };
      const p = proposalsOf(w).find((x) => x.id === decodeURIComponent(prop[1]))
        ?? (w.v015?.mandate && decodeURIComponent(prop[1]) === v015.SAMPLE.proposalId ? proposal() : undefined)
        ?? (decodeURIComponent(prop[1]) === OWNER_PROPOSAL_ID ? proposal() : undefined);
      if (!p) return { status: 404, body: { error: "This request is no longer waiting." } };
      return ok(prop[2] ? owners() : { proposal: p });
    }
  }

  if (method === "POST" && tool === "get_add_chain_context" && w.addFrom && w.setupStep) return ok(setup.addChainContext(setup.resolveSetupStep(w.setupStep), w.addFrom, body));
  if (method === "POST" && tool && w.setupStep) {
    const answer = setup.setupTool(setup.resolveSetupStep(w.setupStep), tool, !!w.addFrom, body as { chains?: string[] } | null);
    if (answer !== null) return ok(answer);
    // Preparing packages runs on this computer and takes a while; the mock keeps it running so the list can be seen.
    if (tool === "run_quick_setup" && setup.resolveSetupStep(w.setupStep) === "prepare") return { ...ok({ ran: [] }), delayMs: 10 * 60 * 1000 } as Res;
  }
  if (method === "POST" && tool) {
    switch (tool) {
      case "list_safes": return ok(listSafes(w.safes));
      case "health_check": if (w.networkPaused || w.transfers) return ok(health(w)); break;
      case "recheck_network_pause": return ok(recheck(w, typeof body?.chain === "string" ? body.chain : undefined));
      case "get_portfolio": {
        if (!body?.safe || body.safe === "*") return ok(portfolio(w));
        const b = w.books.find((x) => x.safe.name === body.safe);
        if (b) { const { _cents, ...s } = safeSnapshot(b, new Date().toISOString()); return ok(withPackageIds(s)); }
        break;
      }
      case "get_billing_status": if (scoped) return ok(billingStatus(w, scoped)); break;
      case "get_onboarding_status": return ok(onboardingStatus(w, scoped));
      case "list_executions": return ok({ count: 0, executions: [], limit: 50, next_cursor: null, since_unix: now() - 7 * 86400, truncated: false, safe_filter: null });
      case "list_operations": return ok({ count: 0, operations: [], limit: 50, next_cursor: null, since_unix: now() - 7 * 86400, truncated: false });
      // ---- v0.1.5 reads not built yet (contracts.ts) ----
      case "get_pending_changes": case "get_plans": case "get_change_plan":
        // As a 0.1.4 Orbit answers an action it doesn't have (console_dispatch: unknown action -> 404).
        if (w.noV015) return { status: 404, body: { error: "unknown console action" } };
        if (tool === "get_plans") return ok(v015.plans(w.safes.length ? w.plan : null, w.grantedBasic ? (w.lapsedPro ? "basic-lapsed-pro" : "basic") : null)); // B8
        if (tool === "get_change_plan") return ok(v015.changePlan(v015Of(w))); // B11
        return ok(pendingNow(w)); // B7
      // The mandate edit path (exists in Orbit): no answers = the field list with baselines; answers = a proposal.
      // F11 "since yesterday": hourly NAV per Safe for the last 30 hours (get_history exists in Orbit).
      // The whole portfolio is up about $612 since yesterday, split across Safes by size. Events view stays unmodeled.
      case "get_history": {
        if (body?.view === "events" || w.failReads) break;
        // The page asks with `from` (its chart ranges): answer in the 1.4 shape, for every wallet (`safe: "*"`) or one.
        if (body?.safe === "*" || body?.from !== undefined) { if (w.noHistory || !w.books.length) return { status: 404, body: { error: "no history yet" } }; return ok(allHistory(w, body)); }
        const b = w.books.find((x) => x.safe.name === body?.safe);
        if (!b || w.noHistory) break;
        const all = w.books.reduce((a, x) => a + safeSnapshot(x, new Date().toISOString())._cents, 0);
        const navNow = safeSnapshot(b, new Date().toISOString())._cents;
        const delta = all ? Math.round(61240 * navNow / all) : 0;
        const series = Array.from({ length: 31 }, (_, i) => {
          const ago = (30 - i) * 3600;
          const cents = navNow - Math.round(delta * Math.min(ago, 86400) / 86400);
          return { ts: new Date((now() - ago) * 1000).toISOString(), nav: (cents / 100).toFixed(2), partial: false };
        });
        return ok({ safe: b.safe.name, resolution: "hourly", series });
      }
      case "propose_global_mandate": {
        // B9: with based_on_proposal, the interview's baselines are the agent proposal's own values, and the
        // submit replaces it (superseded_proposal). Without it, nothing was replaced.
        const basedOn = typeof body?.based_on_proposal === "string" ? body.based_on_proposal : null;
        if (body?.answers) return ok({ stage: "proposed", proposal_id: OWNER_PROPOSAL_ID, safes: w.safes.map((s) => s.name), proposed_version: 2, owner_values: body.answers, superseded_proposal: basedOn });
        const iv = mandateInterview(w);
        if (!basedOn) return ok(iv);
        const agent: Record<string, string> = { "global.caps.per_tx": "7500", "global.cadence.max_actions_per_hour": "20" };
        return ok({ ...iv, base_fingerprint: fakeHash(0x778), fields: iv.fields.map((f) => f.field in agent ? { ...f, baseline: agent[f.field] } : f) });
      }
      // The sample Base checkout (contracts.ts): its draft, and once prepared (needs-you) its review,
      // status (B5) and Safe-app proposal. Signing has the draft only: nothing prepared or sent yet.
      // Any other Safe or review id keeps the replay answer.
      case "get_checkout_draft": if (sampleBase(w, safeName)) return ok(v015.sampleCheckoutDraft()); break;
      case "get_checkout_review":
        if (sampleBase(w, safeName) && (!body?.id || body.id === v015.SAMPLE.base.reviewId)) return ok(v015.checkoutReviewRead(!!w.v015?.proposed));
        break;
      case "get_checkout_status": // B5
        if (w.settling !== undefined && body?.id === v015.SAMPLE.base.reviewId)
          return ok({ ...v015.checkoutStatus({ have: 2, need: 2 }), execution_status: "confirmed", run_state: "settling",
            settling_note: "Your change ran; Orbit is waiting a minute or two for the network to settle it.", settling_reason: w.settling });
        if (w.v015?.proposed && body?.id === v015.SAMPLE.base.reviewId) return ok(v015.checkoutStatus({ have: 1, need: 2 }));
        break;
      case "get_checkout_proposal":
        if (w.v015?.proposed && body?.id === v015.SAMPLE.base.reviewId) return ok(v015.checkoutProposal());
        break;
    }
  }

  // B10: typed refusals arrive as HTTP 400 with `{error, code, data}`; the page keys on data.code.
  // D3: removing a package whose positions still hold value needs `confirm_positions_with_value`.
  // F6: an update that changes a kept position needs `confirm_changed_positions` (the backend
  // refuses at prepare_checkout; the mock refuses at the draft so the tray can show it).
  if (method === "POST" && tool === "update_checkout_draft") {
    const intent = body?.change?.intent;
    const refuse = (error: string, data: { code: string }): Res => ({ status: 400, body: { error, code: -32602, data } });
    // A confirmation covers the listed position ids; Orbit asks again unless it covers every current one.
    const covers = (list: unknown, ids: string[]) => Array.isArray(list) && ids.every((id) => list.includes(id));
    if (Array.isArray(intent?.remove_package_ids) && intent.remove_package_ids.length && !covers(intent.confirm_positions_with_value, v015.samplePositionsHoldValue.positions.map((p) => p.position_id))) {
      return refuse("Some of these positions still hold value. Close them first, or confirm you’ll handle them yourself.", v015.samplePositionsHoldValue);
    }
    if (intent?.update === true && !covers(intent.confirm_changed_positions, v015.samplePositionsChanged.changed.map((c) => c.position_id))) {
      return refuse("This update changes a position you already have. Look at the change, then confirm it.", v015.samplePositionsChanged);
    }
  }

  // Owner actions the design preview simulates (in memory, per scenario).
  if (method === "POST") {
    if (path === "/api/onboarding/funding-plan/approve" && w.addFrom) return ok(setup.approveAddNetworkPlan());
    if (path === "/api/owner/agent") { mem(w.id).paused = !!body?.paused; return ok({ state: body?.paused ? "paused" : "running" }); }
    if (path === "/api/owner/agent/onchain") return ok(setOnchainMock(w, String(body?.action)));
    if (tool === "record_onboarding_surface") return ok({ recorded: true, surface: body?.surface ?? "wizard", chain: body?.chain ?? null });
    if (path === "/api/owner/activity/dismiss") { mem(w.id).dismissed.add(String(body?.id)); return ok({ cleared: true }); }
    // Reject a mandate proposal: it leaves this world's pending list, Needs you and the tray for the session.
    const reject = /^\/api\/proposals\/([^/]+)\/reject$/.exec(path);
    if (reject) {
      const pid = decodeURIComponent(reject[1]);
      const known = proposalsOf(w).some((p) => p.id === pid) || (v015Of(w).mandate && pid === v015.SAMPLE.proposalId) || pid === OWNER_PROPOSAL_ID;
      if (!known) return ok({ rejected: false, outcome: "not_pending", proposal_id: pid });
      mem(w.id).rejected.add(pid);
      return ok({ rejected: true, outcome: "rejected", proposal_id: pid });
    }
    const decide = /^\/api\/confirmations\/([^/]+)\/(approve|reject)$/.exec(path);
    if (decide) { mem(w.id).decided.add(decodeURIComponent(decide[1])); return ok({ decided: decide[2], id: decide[1] }); }
    const reset = /^\/api\/breaker\/([^/]+)\/reset$/.exec(path);
    if (reset) { mem(w.id).dismissed.add(`breaker:${decodeURIComponent(reset[1])}`); return ok({ reset: true }); }
  }

  // Everything else: the anonymized staging replay, re-pointed at this Safe.
  if (method === "GET" || tool) {
    const r = replayAnswer(req, w);
    if (r) {
      if (path.startsWith("/api/settings/safe/") && r.body && typeof r.body === "object") {
        const v = r.body as any;
        if (v.onchain?.operator) v.onchain.operator.address = OPERATOR;
        if (v.onchain?.guardian) v.onchain.guardian.address = GUARDIAN;
      }
      return r;
    }
  }
  return { status: 409, unmodeled: true, body: { error: "This step isn’t simulated in the design preview. Nothing was sent.", data: { code: "design_preview_not_simulated" } } };
}

// ---- Owner flows: answers shaped as Orbit's routes give them (api.ts types). State lives per page load. ----
type Rc5 = { __rc5GasAt?: number; __rc5CodeOk?: boolean; __rc5Approved?: boolean; __rc5Changed?: number };
const RC5_SAFE = "0x5f3c7C7e2a1d1b2b9E1e4a3c8D6f0b2a7c9e1d44", RC5_OWNER = "0x8a1C2b3D4e5F60718293a4B5c6D7e8F901234567";
function rc5Question() {
  const exp = now() + 900, plan = setup.addNetworkPlan("hyperevm");
  return { status: "needs_owner_signature", changed: false,
    message_to_sign: `Orbit setup approval: spending plan and limits\nSafe ${RC5_SAFE} on Base (8453) and HyperEVM (999, not created yet)\nGas for your agent on HyperEVM: up to 0.0007 ETH\nLimits v2: unchanged, adding your HyperEVM Safe, counted in US dollars; a Safe not created yet is covered only if created at exactly the address shown. Plan valid until tomorrow; limits stay until you sign new ones.\nCheck code: 0x7a3f9c21/4`,
    limits_change: "Limits v2: unchanged, adding your HyperEVM Safe, counted in US dollars", limits_currency: "usd-reference",
    mandate: [{ label: "Per action", value: "Up to $5,000" }, { label: "Per day", value: "Up to $15,000 in total" }, { label: "Actions per day", value: "Up to 60" }, { label: "Ask you first", value: "Above $2,500" }],
    currency_by_safe: [], who_signs: "One wallet that controls every Safe in the message signs, including a Safe not created yet. Your agent’s own wallet never counts.",
    check_code_parts: { plan_digest: plan.digest, plan_expires_at: plan.expires_at, proposal_id: "prop-setup-limits", mandate_keccak: "0x" + "e7".repeat(32), check_code: "0x7a3f9c21",
      safes: [{ network: "base", chain_id: 8453, address: RC5_SAFE, not_created_yet: false }, { network: "hyperevm", chain_id: 999, address: RC5_SAFE, not_created_yet: true, owners: [RC5_OWNER], threshold: 1 }] },
    plan, proposal_id: "prop-setup-limits", limits_version: 2, confirm: "ref-design", expires_at: exp, valid_for_s: 900 };
}
function rc5Route(w: World, path: string, tool: string | undefined, body: any): Res | null {
  const g = globalThis as Rc5;
  if (w.rc5 === "onesig") {
    if (path === "/api/onboarding/setup-approval/question") return ok(rc5Question());
    if (path === "/api/onboarding/setup-approval/approve") { g.__rc5Approved = true; setup.approveAddNetworkPlan();
      return ok({ status: "approved", owner_sentence: "Your spending plan is approved and your limits are active.", signed_by: RC5_OWNER, limits: {}, plan: setup.addNetworkPlan(), next: "" }); }
  }
  if (w.rc5 === "gas" || w.rc5 === "gas-stopped" || w.rc5 === "gas-changed") {
    // A finished job is forgotten after 30 s, so the scenario can be walked again.
    if (g.__rc5GasAt && Date.now() - g.__rc5GasAt > 30_000) g.__rc5GasAt = undefined;
    const started = g.__rc5GasAt, t = started ? (Date.now() - started) / 1000 : -1;
    if (tool === "get_funding_plan" && !(t > 12)) return { status: 409, body: { error: "Your agent’s Base wallet is short on gas for this.", data: { code: "source_gas_short", retry: false, options: ["other_address", "orbit_wallet"] } } };
    const bigger = w.rc5 === "gas-changed" && !!g.__rc5Changed;
    if (tool === "get_add_network_gas_check") return ok({ chain: body?.chain ?? "hyperevm", operator: RC5_OWNER, revision: "0x" + "c".repeat(64), base_balance_wei: "100000000000000", needed_wei: "800000000000000",
      shortfall_wei: t > 12 ? "0" : "700000000000000", shortfall_native: "0.0007 ETH", approx_usd: null, refusal_code: "source_gas_short",
      gas_top_up: { installed: true, amount_per_call_wei: "400000000000000", safe_wrapped_native_wei: "0", swappable_from: ["USDC"], calls_needed: bigger ? 3 : 2, total_wei: bigger ? "1200000000000000" : "800000000000000", wait_seconds: 0, can_orbit_wallet_pay: true },
      options: ["orbit_wallet", "send_yourself"] });
    if (path === "/api/onboarding/base-gas-top-up/confirm") {
      // The amount moved once since it was read: Orbit refuses, the page reads it again (a bigger amount) and waits.
      if (w.rc5 === "gas-changed" && (!g.__rc5Changed || Date.now() - g.__rc5Changed > 30_000)) { g.__rc5Changed = Date.now(); return { status: 409, body: { error: "The amount changed since you saw it. Check the new amount and confirm again.", data: { code: "changed", retry: true } } }; }
      g.__rc5GasAt = Date.now(); return ok({ accepted: true, job: "design-job" });
    }
    if (tool === "get_base_gas_top_up_status") {
      if (!started) return ok({ state: "none" });
      if (w.rc5 === "gas-stopped" && t >= 3) return ok({ job: "design-job", chain: "hyperevm", revision: "0x" + "c".repeat(64), state: "stopped", calls_done: 0, calls_total: 2, next_call_at: null, base_balance_wei: null, shortfall_wei: null, stopped: "Orbit couldn’t swap for the gas, so it stopped. Nothing else was sent. Try again in a moment." });
      const state = t < 3 ? "swapping" : t < 12 ? "topping_up" : "done";
      return ok({ job: "design-job", chain: "hyperevm", revision: "0x" + "c".repeat(64), state, calls_done: t < 7 ? 0 : t < 12 ? 1 : 2, calls_total: 2, next_call_at: null, base_balance_wei: null, shortfall_wei: state === "done" ? "0" : null, stopped: null });
    }
  }
  if (w.rc5 === "code") {
    if (tool === "get_onboarding_status") { const base = onboardingStatus(w, undefined) as Record<string, unknown>; return ok({ ...base, access_code: { needed: !g.__rc5CodeOk, masked: g.__rc5CodeOk ? "ORB-…5678" : null } }); }
    if (path === "/api/owner/access-code") {
      const code = String(body?.code ?? "").trim().toUpperCase();
      if (/^ORB-[A-Z0-9]{4}-[A-Z0-9]{4}$/.test(code)) { g.__rc5CodeOk = true; return ok({ state: "accepted", message: "Thanks. Your access code is saved." }); }
      return ok({ state: "invalid", message: "That code didn’t work. Check it and try again." });
    }
  }
  return null;
}
