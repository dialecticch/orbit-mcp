import {afterEach, describe, expect, it, vi} from 'vitest';
import {renderToStaticMarkup} from 'react-dom/server';
import {OrbitVersionPanel, afterNoAnswer, confirmSentence, validVersionName} from './OrbitVersionPanel';
import {changeOrbitVersion, getOrbitVersion} from '../api';
import {SETTINGS_GROUPS} from './ownerNavigation';

afterEach(()=>vi.unstubAllGlobals());
describe('#188 Orbit version: the owner chooses a version or goes back',()=>{
  it('accepts only release names',()=>{
    for(const ok of ['v0.1.3','v0.1.3-rc.2','v10.0.0'])expect(validVersionName(ok)).toBe(true);
    for(const bad of ['0.1.3','v0.1','v0.1.3-beta','v0.1.3/../x','../../evil/repo/releases/download/v1',' v0.1.3','v0.1.3 ','v٣.1.3','v1234567890.0.0'])expect(validVersionName(bad)).toBe(false);
  });
  it('says plainly what happens before it happens',()=>{
    expect(confirmSentence({tag:'v0.1.2'})).toBe('Install Orbit v0.1.2? Orbit restarts, so this page may stop answering for a minute.');
    expect(confirmSentence({rollback:true})).toBe('Go back to the version you had before? Orbit restarts, so this page may stop answering for a minute.');
    const html=renderToStaticMarkup(<OrbitVersionPanel/>);
    expect(html).toContain('Orbit version');
    expect(html).toContain('Your agent keeps Orbit up to date with the newest release.');
    expect(html).toContain('Go back to the previous version');
  });
  it('never claims a restart it did not see (#188 review M9)',()=>{
    expect(afterNoAnswer('0.1.3-rc.3','0.1.2')).toBe('Orbit now runs 0.1.2.');
    expect(afterNoAnswer('0.1.3-rc.3','0.1.3-rc.3')).toBe('Orbit is still on 0.1.3-rc.3. The request may not have reached Orbit, so try again.');
    expect(afterNoAnswer('0.1.3-rc.3',null)).toBe('Orbit hasn’t answered yet. Refresh this page in a minute to see which version runs.');
    for(const s of [afterNoAnswer('a','a'),afterNoAnswer('a',null)])expect(s).not.toContain('restarting');
  });
  it('is a Settings item under Safe',()=>{
    const safe=SETTINGS_GROUPS.find(g=>g.id==='safe')!;
    expect(safe.items.map(i=>i.label)).toContain('Orbit version');
  });
  it('sends the owner token in uncached JSON to the one route',async()=>{
    const fetch=vi.fn(async()=>new Response(JSON.stringify({version:'0.1.3-rc.3',installed:true,note:''}),{status:200}));
    vi.stubGlobal('fetch',fetch);
    await getOrbitVersion();
    await changeOrbitVersion({tag:'v0.1.2'});
    await changeOrbitVersion({rollback:true});
    const calls=fetch.mock.calls as unknown as [string,RequestInit][];
    for(const [url,init] of calls){expect(url).toBe('/api/self-update');expect(init.cache).toBe('no-store');expect(init.headers).toHaveProperty('Authorization');}
    expect(calls[1][1].method).toBe('POST');
    expect(JSON.parse(calls[1][1].body as string)).toEqual({tag:'v0.1.2'});
    expect(JSON.parse(calls[2][1].body as string)).toEqual({rollback:true});
  });
});
