// Every request to Orbit goes through one place, and a read never waits forever.
import {readdirSync, readFileSync, statSync} from 'node:fs';
import {dirname, join, relative} from 'node:path';
import {fileURLToPath} from 'node:url';
import {afterEach, beforeEach, describe, expect, it, vi} from 'vitest';
import {askOrbit, callOrbit, OrbitSilent, PATIENT_CUT_MS, PATIENT_WAIT_MS, patientKey, patientRead, readLimitMs, setTransport} from './transport';

beforeEach(() => vi.useFakeTimers());
afterEach(() => {setTransport(null);vi.useRealTimers();vi.unstubAllGlobals();});
/** A request that only ends when it is given up. */
const silent = () => vi.fn((_path: string, init?: RequestInit) => new Promise<Response>((_ok, no) => {
 init?.signal?.addEventListener('abort', () => no(init.signal!.reason));
}));

describe('the one way to Orbit', () => {
 it('uses the page’s own fetch, looked up at each call, and another transport once one is set', async () => {
  const own = vi.fn(async () => new Response('{"from":"fetch"}')), relay = vi.fn(async () => new Response('{"from":"relay"}'));
  vi.stubGlobal('fetch', own);
  expect(await (await callOrbit('/api/pending')).json()).toEqual({from: 'fetch'});
  setTransport(relay);
  expect(await (await callOrbit('/api/pending', {method: 'GET'})).json()).toEqual({from: 'relay'});
  expect(own).toHaveBeenCalledTimes(1);expect(relay).toHaveBeenCalledWith('/api/pending', {method: 'GET'});
 });
 it('gives up a read after its limit and says so', async () => {
  const t = silent();setTransport(t);
  const answer = askOrbit('/api/owner/home', undefined, 15_000), failed = expect(answer).rejects.toBeInstanceOf(OrbitSilent);
  await vi.advanceTimersByTimeAsync(14_999);expect(t.mock.calls[0][1]!.signal!.aborted).toBe(false);
  await vi.advanceTimersByTimeAsync(1);await failed;
 });
 it('counts the limit until the whole answer is in, not just its start', async () => {
  setTransport(async (_p, init) => new Response(new ReadableStream({start(c) {init!.signal!.addEventListener('abort', () => c.error(init!.signal!.reason));}})));
  const answer = askOrbit('/api/owner/home', undefined, 15_000), failed = expect(answer).rejects.toBeInstanceOf(OrbitSilent);
  await vi.advanceTimersByTimeAsync(15_000);await failed;
 });
 it('never gives up a request without a limit: a write may have gone through', async () => {
  const t = silent();setTransport(t);void askOrbit('/api/proposals/1/approve', {method: 'POST'});
  await vi.advanceTimersByTimeAsync(600_000);expect(t.mock.calls[0][1]?.signal).toBeUndefined();
 });
 it('still ends when the caller leaves', async () => {
  setTransport(silent());const gone = new AbortController();
  const answer = askOrbit('/api/owner/home', {signal: gone.signal}, 15_000), failed = expect(answer).rejects.toThrow('left');
  gone.abort(new Error('left'));await failed;
 });
 it('limits reads only', () => {
  expect(readLimitMs('/api/owner/home', 'GET')).toBe(15_000);
  expect(readLimitMs('/api/console/list_safes', 'POST')).toBe(15_000);
  expect(readLimitMs('/api/console/get_onboarding_status', 'POST')).toBeGreaterThan(15_000);
  // Reads of the setup page that take up to 30 s: they end too, or a round of reads would never end.
  for (const tool of ['get_setup_funding_balances', 'get_reviewed_batch_status']) expect(readLimitMs(`/api/console/${tool}`, 'POST')).toBe(45_000);
  expect(readLimitMs('/api/console/run_quick_setup', 'POST')).toBeUndefined();
  expect(readLimitMs('/api/proposals/1/approve', 'POST')).toBeUndefined();
 });
});

describe('reads that may save something on the way', () => {
 const plan = '/api/console/get_protection_plan', funds = '/api/console/get_funding_plan';
 it('are the two plan reads, never one that asks for a new plan or hands the fees back, nor anything that sends', () => {
  expect(patientKey(plan, '{"safe":"a","expected_chain_id":1}')).toBe(patientKey(plan, {expected_chain_id: 1, safe: 'a'}));
  expect(patientKey(plan, '{"safe":"a"}')).not.toBe(patientKey(plan, '{"safe":"b"}'));
  expect(patientKey(funds, '{}')).toBeDefined();expect(patientKey(funds, '{"existing_only":true}')).toBeDefined();
  for (const body of ['{"refresh":true}', '{"chains":["base"],"refresh":true}', '{"hand_back":"base"}', '{"replace_waiting":"0xaa"}']) {
   expect(patientKey(funds, body)).toBeUndefined();expect(readLimitMs(funds, 'POST')).toBeUndefined();
  }
  for (const tool of ['run_funding_plan', 'enable_guardian_protection', 'prepare_watchdog', 'end_plan_gas_transfer', 'restart_watchdog', 'generate_onboarding_batch']) {
   expect(patientKey(`/api/console/${tool}`, '{}')).toBeUndefined();expect(readLimitMs(`/api/console/${tool}`, 'POST')).toBeUndefined();
  }
  expect(readLimitMs('/api/console/get_add_chain_context', 'POST')).toBe(60_000);
 });
 it('stop being waited for after a minute and are cut after three', async () => {
  let signal: AbortSignal | undefined;
  const answer = patientRead('one', s => {signal = s;return new Promise((_ok, no) => s.addEventListener('abort', () => no(s.reason)));}), said = expect(answer).rejects.toBeInstanceOf(OrbitSilent);
  let waiting = true;answer.catch(() => {waiting = false;});
  await vi.advanceTimersByTimeAsync(PATIENT_WAIT_MS - 1);expect(waiting).toBe(true);
  await vi.advanceTimersByTimeAsync(1);await said;expect(signal!.aborted).toBe(false);
  await vi.advanceTimersByTimeAsync(PATIENT_CUT_MS - PATIENT_WAIT_MS - 1);expect(signal!.aborted).toBe(false);
  await vi.advanceTimersByTimeAsync(1);expect(signal!.aborted).toBe(true);
 });
 it('run at most one more beside one that hangs; the next waits its turn', async () => {
  const asked: ((v: string) => void)[] = [], ask = () => new Promise<string>(ok => asked.push(ok)), shown: string[] = [];
  const read = () => {const p = patientRead('two', ask);p.then(v => shown.push(v), () => {});return p;};
  void read();await vi.advanceTimersByTimeAsync(PATIENT_WAIT_MS);
  void read();void read();await vi.advanceTimersByTimeAsync(1_000);expect(asked).toHaveLength(2);
  // Another wallet's read isn't held up.
  let other = false;void patientRead('three', async () => {other = true;});await vi.advanceTimersByTimeAsync(0);expect(other).toBe(true);
  // The second answers, then the first one, which nobody waits for any more: its late answer reaches nobody.
  asked[1]('newer');await vi.advanceTimersByTimeAsync(0);expect(asked).toHaveLength(3);
  asked[0]('late');await vi.advanceTimersByTimeAsync(0);expect(shown).toEqual(['newer']);
  asked[2]('newest');await vi.advanceTimersByTimeAsync(0);expect(shown).toEqual(['newer', 'newest']);
 });
 it('never ask later for someone who has stopped waiting', async () => {
  const asked: ((v: string) => void)[] = [], read = () => patientRead('four', () => new Promise<string>(ok => asked.push(ok)));
  read().catch(() => {});await vi.advanceTimersByTimeAsync(PATIENT_WAIT_MS);
  read().catch(() => {});read().catch(() => {});await vi.advanceTimersByTimeAsync(PATIENT_WAIT_MS);
  asked[0]('x');await vi.advanceTimersByTimeAsync(0);expect(asked).toHaveLength(2);
 });
});

it('no page code calls Orbit around it', () => {
 const src = dirname(fileURLToPath(import.meta.url)), files = (dir: string): string[] => readdirSync(dir).flatMap(f => {const p = join(dir, f);return statSync(p).isDirectory() ? files(p) : /\.tsx?$/.test(f) && !/\.test\./.test(f) ? [p] : [];});
 const around = files(src).filter(f => !['transport.ts', 'sharedReads.ts'].includes(relative(src, f)))
  .filter(f => /(^|[^.\w])fetch\(/m.test(readFileSync(f, 'utf8').replace(/\/\/.*$/gm, '')));
 expect(around.map(f => relative(src, f))).toEqual([]);
});
