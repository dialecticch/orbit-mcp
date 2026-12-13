import {afterEach, describe, expect, it, vi} from 'vitest';
import {renderToStaticMarkup} from 'react-dom/server';
import {GuardianPlace, KEPT_ELSEWHERE_TEXT, KEPT_HERE_TEXT, KEPT_WHY_TEXT, KEPT_NOT_SAVED_TEXT} from './GuardianPlace';
import {saveGuardianPlace} from '../api';

afterEach(() => vi.unstubAllGlobals());
describe('DIA-3421: where the protection wallet is kept', () => {
  it('says this computer by default, with one optional move and nothing else to do', () => {
    const html = renderToStaticMarkup(<GuardianPlace machine="north" kept="this_computer" onDone={() => {}}/>);
    expect(html).toContain(KEPT_HERE_TEXT);
    expect(html).toContain('Keep it on another device');
    // The form opens only when asked: nothing more on screen by default.
    expect(html).not.toContain('<input');
    expect(html).not.toContain(KEPT_WHY_TEXT);
  });
  it('says another device and offers the way back', () => {
    const html = renderToStaticMarkup(<GuardianPlace machine="north" kept="another_device" onDone={() => {}}/>);
    expect(html).toContain(KEPT_ELSEWHERE_TEXT);
    expect(html).toContain('Keep it on this computer');
  });
  it('shows nothing when the wallet has no protection wallet', () => {
    expect(renderToStaticMarkup(<GuardianPlace machine="north" kept={null} onDone={() => {}}/>)).toBe('');
  });
  it('sends one uncached authenticated POST naming the place', async () => {
    const fetch = vi.fn(async () => new Response(JSON.stringify({changed: true, kept_on: 'another_device', tell_the_user: 'Saved.'}), {status: 200}));
    vi.stubGlobal('fetch', fetch);
    const address = '0x' + '7'.repeat(40);
    await saveGuardianPlace('north', {kept_on: 'another_device', guardian_address: address});
    await saveGuardianPlace('north', {kept_on: 'this_computer'});
    const calls = fetch.mock.calls as unknown as [string, RequestInit][];
    for (const [path, init] of calls) {
      expect(path).toBe('/api/settings/guardian/north');
      expect(init.method).toBe('POST');
      expect(init.cache).toBe('no-store');
      expect(init.headers).toHaveProperty('Authorization');
    }
    expect(JSON.parse(calls[0][1].body as string)).toEqual({kept_on: 'another_device', guardian_address: address});
    expect(JSON.parse(calls[1][1].body as string)).toEqual({kept_on: 'this_computer'});
  });
  it('says a move isn’t in effect until the wallet approves it, in the server’s words', () => {
    const text = 'The move isn’t in effect yet. Approve it in the Safe app. Until then, the previous protection wallet can still pause your agent.';
    const html = renderToStaticMarkup(<GuardianPlace machine="north" kept="another_device" onDone={() => {}}
      move={{in_effect: false, new_guardian: '0x' + '7'.repeat(40), old_guardian_still_authorized: true, tell_the_user: text}}/>);
    expect(html).toContain('The move isn’t in effect yet. Approve it in the Safe app.');
    expect(html).toContain('can still pause your agent');
    // In effect: nothing extra on screen.
    const done = renderToStaticMarkup(<GuardianPlace machine="north" kept="another_device" onDone={() => {}}
      move={{in_effect: true, new_guardian: '0x' + '7'.repeat(40), old_guardian_still_authorized: false, tell_the_user: null}}/>);
    expect(done).not.toContain('role="status"');
  });
  it('keeps the owner texts plain', () => {
    for (const text of [KEPT_HERE_TEXT, KEPT_ELSEWHERE_TEXT, KEPT_WHY_TEXT, KEPT_NOT_SAVED_TEXT]) {
      expect(text).not.toMatch(/guardian|_|key|Safe/);
    }
  });
});
