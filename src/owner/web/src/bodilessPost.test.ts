// A POST without a body still says JSON: the endpoint refuses any other POST, so a one-click button
// (approve a review, restart a loss limit, lift a hold) would otherwise always fail.
import {afterEach, expect, it, vi} from 'vitest';

afterEach(() => {
  vi.unstubAllGlobals();
  vi.resetModules();
});

async function api() {
  const seen: RequestInit[] = [];
  const fetchMock = vi.fn(async (_url: string, init?: RequestInit) => {
    seen.push(init ?? {});
    return new Response('{}', {status: 200});
  });
  vi.stubGlobal('location', {href: 'http://localhost:1234/', origin: 'http://localhost:1234'});
  vi.stubGlobal('sessionStorage', {getItem: () => null, setItem: () => {}});
  vi.stubGlobal('history', {state: null, replaceState: () => {}});
  vi.stubGlobal('fetch', fetchMock);
  return {m: await import('./api'), seen};
}

it('every POST declares a JSON body, with or without one', async () => {
  const {m, seen} = await api();
  await m.decideReview('r1', 'approve');
  await m.resetLossLimit('main');
  await m.liftLossCheckHold('main');
  await m.clearOperations(['a', 'b']);
  expect(seen).toHaveLength(4);
  for (const init of seen) expect(new Headers(init.headers).get('Content-Type')).toBe('application/json');
  expect(JSON.parse(String(seen[3].body))).toEqual({ids: ['a', 'b']});
});

it('a read sends no content type', async () => {
  const {m, seen} = await api();
  await m.getPending();
  expect(new Headers(seen[0].headers).get('Content-Type')).toBeNull();
});
