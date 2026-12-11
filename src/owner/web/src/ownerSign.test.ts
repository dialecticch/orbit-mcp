// DIA-3418: the page's one fetch wrapper. A request refused for the owner's wallet is repeated once,
// exactly as sent, with the owner's answer; nothing else is ever turned into a confirmation.
import {readFileSync} from 'node:fs';
import {afterEach, expect, it, vi} from 'vitest';

afterEach(() => {
  vi.unstubAllGlobals();
  vi.resetModules();
});

const ORIGIN = 'http://localhost:1234';

/** A page whose server answers `answers` in order, recording each request. */
async function page(answers: {status: number; body: unknown}[]) {
  const seen: {url: string; init?: RequestInit}[] = [];
  const fetchMock = vi.fn(async (url: string, init?: RequestInit) => {
    seen.push({url, init});
    const a = answers.shift() ?? {status: 500, body: {}};
    return new Response(JSON.stringify(a.body), {status: a.status});
  });
  vi.stubGlobal('location', {href: `${ORIGIN}/`, origin: ORIGIN});
  vi.stubGlobal('sessionStorage', {getItem: () => null, setItem: () => {}});
  vi.stubGlobal('history', {state: null, replaceState: () => {}});
  vi.stubGlobal('fetch', fetchMock);
  vi.stubGlobal('window', {location: {href: `${ORIGIN}/`, origin: ORIGIN}, fetch: fetchMock});
  const m = await import('./ownerSign');
  return {m, seen};
}

const REQUIRED = {status: 403, body: {code: 'owner_signature_required', error: 'Confirm this with your wallet to continue. Nothing was changed.'}};

it('repeats exactly the refused request once, with the owner’s answer', async () => {
  const {m, seen} = await page([REQUIRED, {status: 200, body: {reset: true}}]);
  const asked: {path: string; body: string}[] = [];
  m.onOwnerSign((r) => {
    asked.push({path: r.path, body: r.body});
    r.resolve('PROOF');
  });
  const res = await m.ownerSignFetch('/api/breaker/demo/reset', {method: 'POST', body: '{"a":1}', headers: {Authorization: 'Bearer t'}});
  expect(res.status).toBe(200);
  expect(asked).toEqual([{path: '/api/breaker/demo/reset', body: '{"a":1}'}]);
  expect(seen).toHaveLength(2);
  expect(seen[1].url).toBe('/api/breaker/demo/reset');
  expect(seen[1].init?.body).toBe('{"a":1}');
  const headers = new Headers(seen[1].init?.headers);
  expect(headers.get(m.OWNER_SIGNATURE_HEADER)).toBe('PROOF');
  expect(headers.get('Authorization')).toBe('Bearer t');
});

it('a request sent without a body is confirmed for an empty body', async () => {
  const {m} = await page([REQUIRED, {status: 200, body: {}}]);
  const bodies: string[] = [];
  m.onOwnerSign((r) => {
    bodies.push(r.body);
    r.resolve('PROOF');
  });
  expect((await m.ownerSignFetch('/api/confirmations/r1/approve', {method: 'POST'})).status).toBe(200);
  expect(bodies).toEqual(['']);
});

it('a cancelled confirmation sends nothing more and keeps the refusal', async () => {
  const {m, seen} = await page([REQUIRED]);
  m.onOwnerSign((r) => r.resolve(null));
  const res = await m.ownerSignFetch('/api/recovery/download', {method: 'POST', body: '{}'});
  expect(res.status).toBe(403);
  expect((await res.json()).code).toBe('owner_signature_required');
  expect(seen).toHaveLength(1);
});

it('other refusals, other sites and reads are never turned into a confirmation', async () => {
  const {m, seen} = await page([
    {status: 403, body: {error: 'This page only answers requests that come from itself.'}},
    REQUIRED,
    REQUIRED,
  ]);
  const listener = vi.fn();
  m.onOwnerSign(listener);
  expect((await m.ownerSignFetch('/api/settings/rpcs', {method: 'POST', body: '{}'})).status).toBe(403);
  expect((await m.ownerSignFetch('https://elsewhere.example/api/x', {method: 'POST', body: '{}'})).status).toBe(403);
  expect((await m.ownerSignFetch('/api/pending')).status).toBe(403);
  expect(listener).not.toHaveBeenCalled();
  expect(seen).toHaveLength(3);
});

it('the answer carries the confirmation, the signature and an optional contract wallet', async () => {
  const {m} = await page([]);
  const decode = (s: string) => JSON.parse(atob(s.replace(/-/g, '+').replace(/_/g, '/')));
  const plain = m.ownerProof({confirm: 'c1'}, ' 0xabc ');
  expect(plain).not.toMatch(/[+/=]/);
  expect(decode(plain)).toEqual({confirm: 'c1', signature: '0xabc'});
  expect(decode(m.ownerProof({confirm: 'c1'}, '0xabc', ' 0xdef '))).toEqual({confirm: 'c1', signature: '0xabc', signer_address: '0xdef'});
});

it('asks Orbit for the question with the exact body text', async () => {
  const q = {sentence: 'S', message_to_sign: 'M', signing_link: 'https://sign.example/#x', confirm: 'c1', expires_at: 9e9};
  const {m, seen} = await page([{status: 200, body: q}, {status: 409, body: {error: 'Nothing to confirm.'}}]);
  expect(await m.beginOwnerSign('/api/recovery/download', '{"a":1}')).toEqual(q);
  expect(seen[0].url).toBe(m.OWNER_SIGN_BEGIN);
  expect(JSON.parse(String(seen[0].init?.body))).toEqual({path: '/api/recovery/download', body: '{"a":1}'});
  await expect(m.beginOwnerSign('/api/recovery/download', '{}')).rejects.toThrow('Nothing to confirm.');
});

it('the confirm card signs with the wallet and nothing else', () => {
  const src = readFileSync(new URL('./components/OwnerSignDialog.tsx', import.meta.url), 'utf8');
  expect(src).not.toMatch(/passkey|webauthn|credentials\.(get|create)/i);
  expect(src).toContain('signMessageAsync({message:q.message_to_sign})');
  expect(src).toContain('signing_link');
});
