// One copy of each read at a time. Several parts of a page can ask Orbit the same slow question at once, and every copy takes
// one of the browser's few connections. Here:
// - a read already on its way is shared: a second caller waits for the same answer;
// - a few slow reads that rarely change are kept for a short while, so moving between pages doesn't ask again;
// - anything the page sends that isn't a read (a write, an approval, a check) forgets every kept answer, so the
//   page never shows what was true before the owner acted.
// A failed read is never kept: the next caller (a "Try again") asks again.

const inflight = new Map<string, Promise<unknown>>();
const kept = new Map<string, { at: number; value: unknown }>();
let generation = 0;

/** A copy, so one caller changing its answer never changes another's. */
const copy = <T>(v: T): T => (v === null || typeof v !== 'object' ? v : structuredClone(v));

/**
 * `load`'s answer for `key`, shared with any caller already waiting for it; kept `keepMs` after it arrives.
 * `fresh`: never answered from a kept copy (a setup step that waits for progress made outside this page, e.g. in
 * the Safe app or in chat), though it still shares a read already on its way and refreshes the kept copy.
 */
export function sharedRead<T>(key: string, load: () => Promise<T>, keepMs = 0, now: () => number = Date.now, fresh = false): Promise<T> {
  const k = kept.get(key);
  if (!fresh && k && now() - k.at < keepMs) return Promise.resolve(copy(k.value as T));
  const going = inflight.get(key) as Promise<T> | undefined;
  if (going) return going.then(copy);
  const gen = generation;
  const p = load().then(v => {
    if (gen === generation && keepMs > 0) kept.set(key, { at: now(), value: v });
    return v;
  });
  inflight.set(key, p);
  const clear = () => { if (inflight.get(key) === p) inflight.delete(key); };
  p.then(clear, clear);
  return p.then(copy);
}

/** Forget every kept and shared answer: the page just sent something that may change what Orbit says. */
export function forgetReads(): void {
  generation++;
  kept.clear();
  inflight.clear();
}

/**
 * Console tools that only read. Only these are shared; every other tool forgets kept answers before and after.
 * The number is how long an answer is kept (ms); 0 shares only while it is on its way.
 */
export const READ_TOOLS: Readonly<Record<string, number>> = {
  get_onboarding_status: 15_000,
  list_safes: 15_000,
  get_billing_status: 15_000,
  get_plans: 30_000,
  list_packages: 60_000,
  get_package: 60_000,
  health_check: 0,
  get_portfolio: 0,
  get_history: 0,
  list_operations: 0,
  list_executions: 0,
  get_watchdog_settings: 0,
  get_pending_changes: 0,
  get_change_plan: 0,
  get_checkout_draft: 0,
  get_checkout_review: 0,
  get_checkout_status: 0,
  get_checkout_proposal: 0,
};

/**
 * Owner GET paths kept for a while (ms); every other GET is shared only while it is on its way. Module settings
 * are not kept: they change when the owner executes in the Safe app, which this page doesn't see.
 */
export function keepForPath(path: string): number {
  if (path === '/api/owner/home') return 10_000;
  return 0;
}

/**
 * Whether a request leaves Orbit's answers as they were: a GET, a POST to a read console tool, or anything not sent
 * to Orbit's own `/api/` (the wallet library's calls to network nodes are POSTs too, and change nothing here).
 */
export function onlyReads(url: string, method: string): boolean {
  if (method.toUpperCase() === 'GET' || method.toUpperCase() === 'HEAD') return true;
  const here = typeof location !== 'undefined' ? location.href : 'http://orbit.invalid/';
  let path = '';
  try { const u = new URL(url, here); if (u.origin === new URL(here).origin) path = u.pathname + u.search; } catch { /* not a URL: not Orbit's */ }
  if (!path.startsWith('/api/')) return true;
  const m = /^\/api\/console\/([a-z0-9_]+)(?:[?#]|$)/.exec(path);
  return !!m && m[1] in READ_TOOLS;
}

/**
 * Once, at start: every request the page sends that isn't a read (wherever it is sent from, including the setup
 * wizard's own calls) forgets kept answers before it goes and again when it ends, so no page shows an answer
 * from before the owner acted.
 */
export function forgetReadsOnEveryWrite(target: { fetch: typeof fetch } = globalThis): void {
  const original = target.fetch;
  if ((original as { __forgetsReads?: boolean }).__forgetsReads) return;
  const wrapped = ((input: RequestInfo | URL, init?: RequestInit) => {
    const url = typeof input === 'string' ? input : input instanceof URL ? input.href : input.url;
    const method = init?.method ?? (typeof input === 'object' && 'method' in input ? input.method : 'GET');
    if (onlyReads(url, method)) return original.call(target, input, init);
    forgetReads();
    return original.call(target, input, init).finally(forgetReads);
  }) as typeof fetch & { __forgetsReads?: boolean };
  wrapped.__forgetsReads = true;
  target.fetch = wrapped;
}
