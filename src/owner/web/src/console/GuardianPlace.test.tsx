import {afterEach, describe, expect, it, vi} from 'vitest';
import {renderToStaticMarkup} from 'react-dom/server';
import {GuardianPlace, GUARDIAN_ELSEWHERE, GUARDIAN_HERE, GUARDIAN_WHY, GUARDIAN_NOT_SAVED} from './GuardianPlace';
import {saveGuardianPlace} from '../api';

afterEach(() => vi.unstubAllGlobals());
describe('DIA-3421: where the protection wallet is kept', () => {
  it('says this computer by default, with one optional move and nothing else to do', () => {
    const html = renderToStaticMarkup(<GuardianPlace machine="north" kept="this_computer" onDone={() => {}}/>);
    expect(html).toContain(GUARDIAN_HERE);
    expect(html).toContain('Keep it on another device');
    // The form opens only when asked: nothing more on screen by default.
    expect(html).not.toContain('<input');
    expect(html).not.toContain(GUARDIAN_WHY);
  });
  it('says another device and offers the way back', () => {
    const html = renderToStaticMarkup(<GuardianPlace machine="north" kept="another_device" onDone={() => {}}/>);
    expect(html).toContain(GUARDIAN_ELSEWHERE);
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
  it('keeps the owner texts plain', () => {
    for (const text of [GUARDIAN_HERE, GUARDIAN_ELSEWHERE, GUARDIAN_WHY, GUARDIAN_NOT_SAVED]) {
      expect(text).not.toMatch(/guardian|_|key|Safe/);
    }
  });
});
