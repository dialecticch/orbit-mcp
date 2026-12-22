// The one way this page reaches Orbit. Every request goes through here, so how it travels can change in one place.
import {READ_TOOLS} from './sharedReads';

export type Transport = (path: string, init?: RequestInit) => Promise<Response>;
// Looked up at each call: the page wraps its own fetch at start (forgetReadsOnEveryWrite).
const direct: Transport = (path, init) => globalThis.fetch(path, init);
let transport: Transport = direct;
/** Send every request another way; null goes back to the page's own. */
export function setTransport(next: Transport | null): void {transport = next ?? direct;}
export const callOrbit: Transport = (path, init) => transport(path, init);

/** A read Orbit didn't answer in time. Nothing was changed: only reads have a limit. */
export class OrbitSilent extends Error {
 constructor() {super('Orbit didn’t answer in time.');this.name = 'OrbitSilent';}
}
const READ_LIMIT_MS = 15_000;
/** Reads that ask several networks, or Orbit's slowest ones. The last two are never shared or kept (READ_TOOLS), only limited. */
const SLOW_READS: Readonly<Record<string, number>> = {get_onboarding_status: 45_000, get_portfolio: 30_000, get_setup_funding_balances: 45_000, get_reviewed_batch_status: 45_000};
/** How long a request may take; undefined for anything that isn't a read, which may have gone through. */
export function readLimitMs(path: string, method: string): number | undefined {
 if (method.toUpperCase() === 'GET') return READ_LIMIT_MS;
 const tool = /^\/api\/console\/([a-z0-9_]+)$/.exec(path)?.[1];
 return tool && (tool in READ_TOOLS || tool in SLOW_READS) ? SLOW_READS[tool] ?? READ_LIMIT_MS : undefined;
}

/** One request with its whole answer. `limitMs` covers the answer's end, not just its start. */
export async function askOrbit(path: string, init?: RequestInit, limitMs?: number): Promise<{res: Response; text: string}> {
 const whole = async (signal?: AbortSignal) => {
  const res = await callOrbit(path, signal ? {...init, signal} : init);
  return {res, text: await res.text()};
 };
 if (limitMs === undefined) return whole();
 const stop = new AbortController(), caller = init?.signal, leave = () => stop.abort(caller!.reason);
 if (caller?.aborted) leave(); else caller?.addEventListener('abort', leave);
 const timer = setTimeout(() => stop.abort(new OrbitSilent()), limitMs);
 const ended = new Promise<never>((_ok, no) => {
  if (stop.signal.aborted) no(stop.signal.reason); else stop.signal.addEventListener('abort', () => no(stop.signal.reason));
 });
 try {return await Promise.race([whole(stop.signal), ended]);}
 finally {clearTimeout(timer);caller?.removeEventListener('abort', leave);}
}
