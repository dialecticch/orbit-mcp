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
export const READ_LIMIT_MS = 15_000;
/** The request got no answer at all, or only part of one: nothing Orbit said. */
export const noAnswer = (e: unknown): boolean => e instanceof OrbitSilent || (e as {noAnswer?: unknown} | null)?.noAnswer === true;
/** A request that may have gone through all the same: no answer, one that was cut off or can't be read, or a server failure with no
 *  code of Orbit's. Orbit's own time limit counts too, and any refusal that says the send may have gone out. For words, and for what the page offers next; it never makes the page send anything again. */
export function lostAnswer(e: unknown): boolean {
 type Said = {code?: unknown; may_have_been_sent?: unknown} | null | undefined;
 const x = e as {status?: unknown; name?: unknown; data?: Said; body?: Said & {data?: Said}} | null;
 const said: Said[] = [x?.data, x?.body, x?.body?.data];
 if (said.some(s => s?.may_have_been_sent === true)) return true;
 // `false` is Orbit's proof that nothing went out; without the field its time limit proves nothing.
 if (said.some(s => s?.code === 'evaluation_timeout') && !said.some(s => s?.may_have_been_sent === false)) return true;
 if (typeof x?.status === 'number') return x.status >= 500 && !said.some(s => s?.code);
 return noAnswer(e) || e instanceof TypeError || e instanceof SyntaxError || x?.name === 'AbortError';
}
export const STEP_MAYBE = 'Orbit couldn’t confirm that step, so it may have gone through.';
export const STEP_UNCONFIRMED = `${STEP_MAYBE} Check again before you repeat it.`;
/** Reads that ask several networks, or Orbit's slowest ones. The last three are never shared or kept (READ_TOOLS), only limited. */
const SLOW_READS: Readonly<Record<string, number>> = {get_onboarding_status: 45_000, get_portfolio: 30_000, get_setup_funding_balances: 45_000, get_reviewed_batch_status: 45_000, get_add_chain_context: 60_000};
/** How long a request may take; undefined for anything that isn't a read, which may have gone through. */
export function readLimitMs(path: string, method: string): number | undefined {
 if (method.toUpperCase() === 'GET') return READ_LIMIT_MS;
 const tool = /^\/api\/console\/([a-z0-9_]+)$/.exec(path)?.[1];
 return tool && (tool in READ_TOOLS || tool in SLOW_READS) ? SLOW_READS[tool] ?? READ_LIMIT_MS : undefined;
}

/** Reads that may work something out and save it on the way. Cutting one early could make a slow connection start over each
 *  time, so the page only stops waiting at first and cuts the request much later. */
const PATIENT_READS = ['get_protection_plan', 'get_funding_plan'];
export const PATIENT_WAIT_MS = 60_000, PATIENT_CUT_MS = 180_000;
/** Which patient read this is, the same for the same tool and arguments; undefined for everything else, and for a request that
 *  changes something the person asked for (a new plan, or fees handed back), which has no limit. */
export function patientKey(path: string, body: unknown): string | undefined {
 const tool = PATIENT_READS.find(t => path === `/api/console/${t}`);
 if (!tool) return undefined;
 let args: unknown = body;
 if (typeof body === 'string') {try {args = JSON.parse(body);} catch {return undefined;}}
 if (!args || typeof args !== 'object' || 'refresh' in args || 'hand_back' in args || 'replace_waiting' in args) return undefined;
 return `${tool} ${JSON.stringify(Object.entries(args).sort(([a], [b]) => a < b ? -1 : 1))}`;
}
interface OpenRead {left: boolean; ended: Promise<unknown>}
const openReads = new Map<string, Set<OpenRead>>();
/** Asks, and stops waiting after `waitMs`; the request goes on until PATIENT_CUT_MS. While one the page stopped waiting for is
 *  open, one more runs beside it and any further one waits its turn, so they never fill the browser's few connections. An
 *  answer that comes after the wait reaches nobody, so it never takes the place of a newer one. */
export function patientRead<T>(key: string, ask: (signal: AbortSignal) => Promise<T>, waitMs = PATIENT_WAIT_MS): Promise<T> {
 let over = false, mine: OpenRead | undefined;
 const run = async () => {
  for (let open = openReads.get(key); open && open.size >= 2 && [...open].some(r => r.left); open = openReads.get(key)) {
   await Promise.race([...open].map(r => r.ended));
   if (over) throw new OrbitSilent();
  }
  const stop = new AbortController(), cut = setTimeout(() => stop.abort(new OrbitSilent()), PATIENT_CUT_MS);
  const answer = ask(stop.signal), open = openReads.get(key) ?? new Set<OpenRead>();
  const done = () => {clearTimeout(cut);open.delete(mine!);if (!open.size && openReads.get(key) === open) openReads.delete(key);};
  mine = {left: false, ended: answer.then(done, done)};
  open.add(mine);openReads.set(key, open);
  return answer;
 };
 return new Promise<T>((ok, no) => {
  const timer = setTimeout(() => {over = true;if (mine) mine.left = true;no(new OrbitSilent());}, waitMs);
  run().then(ok, no).finally(() => clearTimeout(timer));
 });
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
